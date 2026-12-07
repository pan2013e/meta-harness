use std::{
    collections::HashMap,
    ffi::OsString,
    io,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex as SyncMutex, OnceLock, PoisonError, Weak},
    time::Duration,
};

use async_trait::async_trait;
use mh_core::process::{ProcessTreeGuard, prepare_isolated_command};
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStderr, ChildStdin, ChildStdout, Command},
    sync::Mutex,
};

use crate::{
    BlobId, RamTreeManifest, TreeSource, VfsError,
    source::{Batch, parse_tree},
};

pub fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

pub fn validate_remote_path(path: &str) -> Result<&str, VfsError> {
    if !path.starts_with('/')
        || path.chars().any(char::is_control)
        || path.split('/').any(|part| matches!(part, "." | ".."))
    {
        return Err(VfsError::Ssh(
            "Enter an absolute POSIX repository path.".into(),
        ));
    }
    let path = path.trim_end_matches('/');
    Ok(if path.is_empty() { "/" } else { path })
}

#[derive(Clone, Debug)]
pub struct SshEndpoint {
    program: PathBuf,
    prefix: Vec<OsString>,
    target: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RepositoryState {
    Missing,
    Empty,
    Ready,
}

impl RepositoryState {
    pub fn message(self) -> &'static str {
        match self {
            Self::Missing => {
                "The remote folder is not a Git repository. Initialize Git to open it."
            }
            Self::Empty => {
                "The remote Git repository has no commits. Create an initial commit to open it."
            }
            Self::Ready => "The remote Git repository is ready.",
        }
    }
}

#[derive(Debug, Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepositorySetup {
    Initialize,
    InitialCommit,
}

#[derive(Debug)]
pub struct RepositoryProbe {
    pub path: String,
    pub state: RepositoryState,
}

#[derive(Debug, serde::Serialize)]
pub struct RemoteFolderEntry {
    pub name: String,
    pub path: String,
}

#[derive(Debug, serde::Serialize)]
pub struct RemoteFolderListing {
    pub current: String,
    pub parent: Option<String>,
    pub entries: Vec<RemoteFolderEntry>,
    pub truncated: bool,
}

impl SshEndpoint {
    pub fn new(target: &str) -> Result<Self, VfsError> {
        Self::with_program(target, "ssh", Vec::new())
    }

    #[doc(hidden)]
    pub fn with_program(
        target: &str,
        program: impl AsRef<std::ffi::OsStr>,
        prefix: Vec<OsString>,
    ) -> Result<Self, VfsError> {
        let (user, host) = target
            .split_once('@')
            .map_or((None, target), |(user, host)| (Some(user), host));
        if host.is_empty()
            || host.starts_with('-')
            || !host
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-:[]%".contains(&byte))
            || user.is_some_and(|user| {
                user.is_empty()
                    || user.starts_with('-')
                    || !user
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
            })
        {
            return Err(VfsError::Ssh(
                "Enter an SSH hostname, alias, or user@host.".into(),
            ));
        }
        Ok(Self {
            program: which::which(program).map_err(|error| VfsError::Ssh(error.to_string()))?,
            prefix,
            target: target.into(),
        })
    }

    pub fn invocation(&self, script: &str, tty: bool) -> (PathBuf, Vec<OsString>) {
        let mut args = self.prefix.clone();
        args.extend(
            [
                if tty { "-tt" } else { "-T" },
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=15",
                "-o",
                "ServerAliveInterval=15",
                "-o",
                "ServerAliveCountMax=2",
                "-o",
                "StrictHostKeyChecking=yes",
                "-o",
                "ForwardAgent=no",
                "-o",
                "ClearAllForwardings=yes",
                "-o",
                "ForwardX11=no",
                "-o",
                "PermitLocalCommand=no",
                "-o",
                "EscapeChar=none",
                "--",
                &self.target,
                script,
            ]
            .into_iter()
            .map(OsString::from),
        );
        (self.program.clone(), args)
    }

    fn command(&self, script: &str) -> Command {
        let (program, args) = self.invocation(script, false);
        let mut command = Command::new(program);
        prepare_isolated_command(&mut command);
        command.args(args).kill_on_drop(true).stdout(Stdio::piped());
        command
    }

    async fn capture(&self, script: &str) -> Result<Vec<u8>, VfsError> {
        let mut child = self
            .command(script)
            .stdin(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()?;
        let _guard = ProcessTreeGuard::attach(&child);
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("Missing SSH stdout"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| io::Error::other("Missing SSH stderr"))?;
        let (status, stdout, stderr) = tokio::try_join!(
            child.wait(),
            read_bounded(stdout, 256 * 1024),
            read_bounded(stderr, CONTROL_STDERR_LIMIT),
        )?;
        if !status.success() {
            return Err(VfsError::Ssh(
                String::from_utf8_lossy(&stderr).trim().into(),
            ));
        }
        Ok(stdout)
    }

    pub async fn list_folders(&self, path: Option<&str>) -> Result<RemoteFolderListing, VfsError> {
        let directory = path
            .map(validate_remote_path)
            .transpose()?
            .map(quote)
            .unwrap_or_default();
        let script = format!(
            r#"
export LC_ALL=C
CDPATH=''
cd {directory} >/dev/null 2>&1 || {{
  printf 'The remote folder does not exist or cannot be accessed.\n' >&2
  exit 125
}}
current=$(pwd -P) || exit 125
printf '%s\000' "$current"
count=0
more=0
for entry in ./* ./.[!.]* ./..?*; do
  [ "$entry" != './.git' ] && [ -d "$entry" ] || continue
  if [ "$count" -ge 400 ]; then more=1; break; fi
  printf '%s\000' "${{entry#./}}"
  count=$((count+1))
done
printf '%s\000' "$more""#
        );
        let output = self.capture(&script).await?;
        let output = output.strip_suffix(&[0]).ok_or_else(|| {
            VfsError::Ssh("The SSH host did not return a directory listing.".into())
        })?;
        let mut fields = output.split(|&byte| byte == 0);
        let current = fields
            .next()
            .and_then(|root| std::str::from_utf8(root).ok())
            .ok_or_else(|| VfsError::Ssh("The remote folder path must be UTF-8.".into()))?;
        let current = validate_remote_path(current)?.to_owned();
        let truncated = match fields.next_back() {
            Some(b"1") => true,
            Some(b"0") => false,
            _ => {
                return Err(VfsError::Ssh(
                    "The SSH host returned an incomplete directory listing.".into(),
                ));
            }
        };
        let parent = if current == "/" {
            None
        } else {
            current.rsplit_once('/').map(|(parent, _)| {
                if parent.is_empty() {
                    "/".into()
                } else {
                    parent.into()
                }
            })
        };
        let mut entries: Vec<_> = fields
            .take(400)
            .filter_map(|entry| {
                let name = std::str::from_utf8(entry).ok()?;
                if name.is_empty()
                    || name.contains('/')
                    || matches!(name, "." | "..")
                    || name.chars().any(char::is_control)
                {
                    return None;
                }
                Some(RemoteFolderEntry {
                    name: name.into(),
                    path: format!("{}/{name}", current.trim_end_matches('/')),
                })
            })
            .collect();
        entries.sort_unstable_by(|left, right| left.name.cmp(&right.name));
        Ok(RemoteFolderListing {
            current,
            parent,
            entries,
            truncated,
        })
    }

    pub async fn probe_repository(&self, path: &str) -> Result<String, VfsError> {
        let result = self.inspect_repository(path, None).await?;
        if result.state != RepositoryState::Ready {
            return Err(VfsError::Ssh(result.state.message().into()));
        }
        Ok(result.path)
    }

    pub async fn inspect_repository(
        &self,
        path: &str,
        setup: Option<RepositorySetup>,
    ) -> Result<RepositoryProbe, VfsError> {
        let path = quote(validate_remote_path(path)?);
        let action = match setup {
            Some(RepositorySetup::Initialize) => "initialize",
            Some(RepositorySetup::InitialCommit) => "initial_commit",
            None => "inspect",
        };
        let script = format!(
            r#"
export LC_ALL=C
unset GIT_DIR GIT_COMMON_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_OBJECT_DIRECTORY GIT_ALTERNATE_OBJECT_DIRECTORIES
fail() {{ printf '%s\n' "$1" >&2; exit 125; }}
cd {path} 2>/dev/null || fail 'The remote folder does not exist or cannot be accessed.'
selected=$(pwd -P) || exit 125
command -v git >/dev/null || fail 'Git is not installed on the SSH host.'
repo_git() {{ git -c core.hooksPath=/dev/null -c core.fsmonitor=false "$@"; }}
if root=$(repo_git rev-parse --show-toplevel 2>&1); then
  root=$(cd "$root" && pwd -P) || exit 125
  state=ready
else
  case "$root" in
    *'not a git repository'*)
      if [ -e .git ] || [ -L .git ]; then
        fail 'Git could not read the existing repository metadata in this folder.'
      fi
      root=$selected
      state=missing ;;
    *'must be run in a work tree'*)
      fail 'Choose a working tree on the SSH host. Bare repositories cannot be opened as projects.' ;;
    *) fail "$root" ;;
  esac
fi
if [ "$state" != missing ]; then
  format=$(repo_git config --local --no-includes --get extensions.refStorage)
  case "$?" in
    0) [ "$format" = files ] || fail 'SSH worktrees require Git files ref storage.' ;;
    1) ;;
    *) exit 125 ;;
  esac
  if ! repo_git rev-parse --verify --quiet 'HEAD^{{commit}}' >/dev/null; then
    branch=$(repo_git symbolic-ref --quiet HEAD) || fail 'Git could not identify the current branch.'
    repo_git show-ref --verify --quiet "$branch"
    case "$?" in
      1) state=empty ;;
      *) fail 'The current Git branch is unreadable. Repair the repository on the SSH host.' ;;
    esac
  fi
fi
case '{action}':"$state" in
  initialize:missing)
    unset GIT_DEFAULT_REF_FORMAT
    repo_git -c init.defaultRefFormat=files init --template= --initial-branch=main >/dev/null || exit 125 ;;
  initial_commit:empty)
    prefix=$(repo_git rev-parse --show-prefix) || exit 125
    [ -z "$prefix" ] || fail 'Select the Git repository root before creating its initial commit.' ;;
  *) printf '%s\n%s\n' "$root" "$state"; exit 0 ;;
esac
branch=$(repo_git symbolic-ref --quiet HEAD) || fail 'Git could not identify the branch to initialize.'
tree=$(repo_git hash-object -w -t tree --stdin </dev/null) || exit 125
commit=$(repo_git -c user.name=Meta-Harness -c user.email=meta-harness@local -c commit.gpgSign=false \
  commit-tree "$tree" -m 'Initialize Meta-Harness workspace') || exit 125
repo_git update-ref "$branch" "$commit" '' || fail 'Git could not create the first commit. Test the connection again.'
printf '%s\nready\n' "$root""#
        );
        let output = self.capture(&script).await?;
        let result = std::str::from_utf8(&output)
            .map_err(|_| VfsError::Ssh("The repository path must be UTF-8.".into()))?
            .trim_end_matches(['\r', '\n']);
        let (root, state) = result.rsplit_once('\n').ok_or_else(|| {
            VfsError::Ssh("The SSH host did not report repository status.".into())
        })?;
        let state = match state {
            "missing" => RepositoryState::Missing,
            "empty" => RepositoryState::Empty,
            "ready" => RepositoryState::Ready,
            _ => {
                return Err(VfsError::Ssh(
                    "The SSH host reported an unknown repository status.".into(),
                ));
            }
        };
        Ok(RepositoryProbe {
            path: validate_remote_path(root.trim_end_matches('\r'))?.to_owned(),
            state,
        })
    }
}

async fn read_bounded(stream: impl AsyncRead + Unpin, max_bytes: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    stream
        .take(max_bytes as u64 + 1)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() > max_bytes {
        return Err(io::Error::other("The SSH command returned too much output"));
    }
    Ok(bytes)
}

pub fn git(path: &str) -> String {
    format!(
        "git -c core.hooksPath=/dev/null -c core.fsmonitor=false -C {}",
        quote(path)
    )
}

#[derive(Debug)]
pub struct SshOutput {
    pub code: i32,
    pub bytes: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl SshOutput {
    pub fn checked(self) -> Result<Vec<u8>, VfsError> {
        if self.code == 0 {
            Ok(self.bytes)
        } else {
            let diagnostics = if self.stderr.is_empty() {
                &self.bytes
            } else {
                &self.stderr
            };
            let tail = &diagnostics[diagnostics.len().saturating_sub(CONTROL_STDERR_LIMIT)..];
            Err(VfsError::Ssh(format!(
                "remote command exited with status {}: {}",
                self.code,
                String::from_utf8_lossy(tail).trim()
            )))
        }
    }
}

pub struct SshRemoteSource {
    endpoint: SshEndpoint,
    root: String,
    control: Mutex<Option<Control>>,
    batch: Mutex<Option<Batch>>,
    head_manifest: Mutex<Option<(String, Arc<RamTreeManifest>)>>,
    manifest_dir: Arc<PathBuf>,
}

type ManifestCaches = HashMap<PathBuf, Weak<PathBuf>>;
static MANIFEST_CACHES: OnceLock<SyncMutex<ManifestCaches>> = OnceLock::new();

fn manifest_caches() -> &'static SyncMutex<ManifestCaches> {
    MANIFEST_CACHES.get_or_init(SyncMutex::default)
}

impl SshRemoteSource {
    pub fn new(endpoint: SshEndpoint, root: &str, data_dir: &Path) -> Result<Self, VfsError> {
        let cache_path = mh_core::normalize_for_create(data_dir)?.join("cache/ssh-manifests");
        let mut caches = manifest_caches()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let manifest_dir = if let Some(cache) = caches.get(&cache_path).and_then(Weak::upgrade) {
            cache
        } else {
            mh_core::scoped_file::create_dir_all(&cache_path)?;
            let cache = Arc::new(cache_path.clone());
            caches.insert(cache_path, Arc::downgrade(&cache));
            cache
        };
        Ok(Self {
            endpoint,
            root: validate_remote_path(root)?.to_owned(),
            control: Mutex::default(),
            batch: Mutex::default(),
            head_manifest: Mutex::default(),
            manifest_dir,
        })
    }

    pub fn manifests_in_use(data_dir: &Path) -> Result<bool, VfsError> {
        let root = mh_core::normalize_for_create(data_dir)?.join("cache/ssh-manifests");
        let caches = manifest_caches()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        Ok(caches
            .get(&root)
            .is_some_and(|cache| cache.strong_count() > 0))
    }

    pub fn clear_manifests_if_unused(data_dir: &Path) -> Result<bool, VfsError> {
        let root = mh_core::normalize_for_create(data_dir)?.join("cache/ssh-manifests");
        let mut caches = manifest_caches()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if caches.get(&root).and_then(Weak::upgrade).is_some() {
            return Ok(false);
        }
        let canonical = match dunce::canonicalize(&root) {
            Ok(canonical) => canonical,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        if canonical != root {
            return Err(VfsError::InvalidPath(root.display().to_string()));
        }
        std::fs::remove_dir_all(&root)?;
        caches.remove(&root);
        Ok(true)
    }

    fn cache_manifest(&self, revision: &str, bytes: &[u8]) -> Result<RamTreeManifest, VfsError> {
        let manifest = parse_tree(bytes)?;
        mh_core::scoped_file::replace(&self.manifest_dir.join(revision), bytes)?;
        Ok(manifest)
    }

    fn new_batch(&self) -> Result<Batch, VfsError> {
        Batch::new(
            self.endpoint
                .command(&format!("exec {} cat-file --batch", git(&self.root))),
        )
    }

    pub fn endpoint(&self) -> &SshEndpoint {
        &self.endpoint
    }

    pub fn root(&self) -> &str {
        &self.root
    }

    pub async fn run(&self, script: &str) -> Result<SshOutput, VfsError> {
        self.run_with_limit(script, usize::MAX).await
    }

    /// Drain the complete framed response and keep only the requested stdout prefix.
    pub async fn run_prefix(
        &self,
        script: &str,
        limit: usize,
    ) -> Result<(SshOutput, bool), VfsError> {
        let mut output = self.run_with_limit(script, limit.saturating_add(2)).await?;
        let truncated = output.bytes.len() > limit;
        output.bytes.truncate(limit);
        Ok((output, truncated))
    }

    async fn run_with_limit(&self, script: &str, limit: usize) -> Result<SshOutput, VfsError> {
        let mut slot = self.control.lock().await;
        let mut control = if let Some(mut control) = slot.take()
            && control.child.try_wait()?.is_none()
        {
            control
        } else {
            Control::new(self.endpoint.command("exec sh"))?
        };
        // If the caller is cancelled, drop the framing state and child together.
        let output = tokio::time::timeout(
            Duration::from_secs(45),
            control.run(script, &self.endpoint.target, limit),
        )
        .await
        .map_err(|_| {
            VfsError::Ssh(
                "The SSH control command timed out before the host confirmed completion.".into(),
            )
        })??;
        *slot = Some(control);
        Ok(output)
    }
}

#[async_trait]
impl TreeSource for SshRemoteSource {
    async fn head_revision(&self) -> Result<String, VfsError> {
        let git = git(&self.root);
        let bytes = self.run(&format!(
            "revision=$({git} rev-parse --verify HEAD) && printf '%s\\n' \"$revision\" && {git} ls-tree -r -z --long \"$revision\""
        )).await?.checked()?;
        let boundary = bytes
            .iter()
            .position(|byte| *byte == b'\n')
            .ok_or_else(|| VfsError::Ssh("The remote HEAD response was incomplete.".into()))?;
        let (revision, tree) = (&bytes[..boundary], &bytes[boundary + 1..]);
        let id = BlobId::try_from(String::from_utf8_lossy(revision).into_owned())?;
        let revision: String = id.into();
        let manifest = self.cache_manifest(&revision, tree)?;
        *self.head_manifest.lock().await = Some((revision.clone(), Arc::new(manifest)));
        let mut batch = self.batch.lock().await;
        if batch.is_none() {
            *batch = Some(self.new_batch()?);
        }
        Ok(revision)
    }

    async fn load_manifest(&self, revision: &str) -> Result<RamTreeManifest, VfsError> {
        if let Some((head, manifest)) = self.head_manifest.lock().await.as_ref()
            && head == revision
        {
            return Ok((**manifest).clone());
        }
        let id = BlobId::try_from(revision.to_owned())?;
        use std::io::Read;
        if let Ok(mut file) = mh_core::scoped_file::open_read(&self.manifest_dir.join(id.as_str()))
        {
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes)?;
            return parse_tree(&bytes);
        }
        let git = git(&self.root);
        let bytes = self
            .run(&format!("{git} ls-tree -r -z --long {}", id.as_str()))
            .await?
            .checked()?;
        self.cache_manifest(id.as_str(), &bytes)
    }

    async fn fetch_blob(&self, oid: &BlobId) -> Result<Vec<u8>, VfsError> {
        let mut slot = self.batch.lock().await;
        let mut batch = if let Some(mut batch) = slot.take()
            && batch.running()?
        {
            batch
        } else {
            self.new_batch()?
        };
        let blob = batch.fetch(oid).await?;
        *slot = Some(batch);
        Ok(blob)
    }
}

struct Control {
    child: Child,
    _guard: ProcessTreeGuard,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    error: BufReader<ChildStderr>,
}

const CONTROL_STDERR_LIMIT: usize = 8 * 1024;

impl Control {
    fn new(mut command: Command) -> Result<Self, VfsError> {
        let mut child = command
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let guard = ProcessTreeGuard::attach(&child);
        Ok(Self {
            input: child
                .stdin
                .take()
                .ok_or_else(|| VfsError::Ssh("Missing SSH stdin.".into()))?,
            output: BufReader::new(
                child
                    .stdout
                    .take()
                    .ok_or_else(|| VfsError::Ssh("Missing SSH stdout.".into()))?,
            ),
            error: BufReader::new(
                child
                    .stderr
                    .take()
                    .ok_or_else(|| VfsError::Ssh("Missing SSH stderr.".into()))?,
            ),
            child,
            _guard: guard,
        })
    }

    async fn run(
        &mut self,
        script: &str,
        target: &str,
        limit: usize,
    ) -> Result<SshOutput, VfsError> {
        let marker = format!("mh-{}:", uuid::Uuid::new_v4().simple());
        let terminator = format!("\n{marker}\n");
        let request = format!(
            "(\n{script}\n) </dev/null\nprintf '\\n{marker}%s\\n' \"$?\"\nprintf '\\n{marker}\\n' >&2\n"
        );
        let write = async {
            self.input.write_all(request.as_bytes()).await?;
            self.input.flush().await
        };
        // Read both streams while sending the request. OpenSSH may emit
        // diagnostics or the command may fill either pipe before it exits.
        let (sent, output, error) = tokio::join!(
            write,
            Self::read_output(&mut self.output, marker.as_bytes(), limit),
            Self::read_error(&mut self.error, terminator.as_bytes()),
        );
        let (stderr, complete) = error?;
        if let (Ok(()), Some((code, bytes)), true) = (sent, output?, complete) {
            return Ok(SshOutput {
                code,
                bytes,
                stderr,
            });
        }
        let detail = String::from_utf8_lossy(&stderr);
        let detail = detail.trim();
        let summary = format!("The OpenSSH control channel to {target} closed");
        Err(VfsError::Ssh(if detail.is_empty() {
            format!("{summary}. Check the connection, host key, and authentication.")
        } else {
            format!("{summary}: {detail}")
        }))
    }

    async fn read_output(
        output: &mut (impl AsyncBufRead + Unpin),
        marker: &[u8],
        limit: usize,
    ) -> Result<Option<(i32, Vec<u8>)>, VfsError> {
        let mut bytes = Vec::new();
        let mut prefix = Vec::new();
        let mut frame_separator = false;
        let mut discarded = false;
        let mut capture = |bytes: &mut Vec<u8>, chunk: &[u8]| {
            let count = chunk.len().min(limit.saturating_sub(bytes.len()));
            bytes.extend_from_slice(&chunk[..count]);
            discarded |= count < chunk.len();
        };
        loop {
            prefix.clear();
            // A PID-independent status marker and its signed integer fit here.
            let count = (&mut *output)
                .take((marker.len() + 16) as u64)
                .read_until(b'\n', &mut prefix)
                .await?;
            if count == 0 {
                return Ok(None);
            }
            if let Some(code) = prefix.strip_prefix(marker) {
                if !frame_separator || !code.ends_with(b"\n") {
                    return Err(VfsError::Ssh("Incomplete SSH frame.".into()));
                }
                let code = String::from_utf8_lossy(code)
                    .trim()
                    .parse::<i32>()
                    .map_err(|_| VfsError::Ssh("Invalid SSH command status.".into()))?;
                if !discarded {
                    bytes.pop(); // Drop the newline written before the status marker.
                }
                return Ok(Some((code, bytes)));
            }
            capture(&mut bytes, &prefix);
            if !prefix.ends_with(b"\n") {
                // Git can emit an arbitrarily long line. Drain it without allocating it.
                loop {
                    let chunk = output.fill_buf().await?;
                    if chunk.is_empty() {
                        return Ok(None);
                    }
                    let newline = chunk.iter().position(|byte| *byte == b'\n');
                    let count = newline.map_or(chunk.len(), |index| index + 1);
                    capture(&mut bytes, &chunk[..count]);
                    output.consume(count);
                    if newline.is_some() {
                        break;
                    }
                }
            }
            frame_separator = true;
        }
    }

    async fn read_error(
        error: &mut (impl tokio::io::AsyncBufRead + Unpin),
        marker: &[u8],
    ) -> io::Result<(Vec<u8>, bool)> {
        let mut tail = Vec::new();
        loop {
            let chunk = error.fill_buf().await?;
            let count = chunk.len();
            if count == 0 {
                trim_stderr_tail(&mut tail, CONTROL_STDERR_LIMIT);
                return Ok((tail, false));
            }
            let previous = tail.len();
            let search = previous.saturating_sub(marker.len() - 1);
            tail.extend_from_slice(chunk);
            if let Some(found) = tail[search..]
                .windows(marker.len())
                .position(|part| part == marker)
            {
                let start = search + found;
                error.consume(start + marker.len() - previous);
                tail.truncate(start);
                trim_stderr_tail(&mut tail, CONTROL_STDERR_LIMIT);
                return Ok((tail, true));
            }
            error.consume(count);
            trim_stderr_tail(&mut tail, CONTROL_STDERR_LIMIT + marker.len() - 1);
        }
    }
}

fn trim_stderr_tail(bytes: &mut Vec<u8>, limit: usize) {
    let excess = bytes.len().saturating_sub(limit);
    bytes.drain(..excess);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mock_control(command: &str) -> Control {
        #[cfg(windows)]
        let shell = which::which("git")
            .unwrap()
            .ancestors()
            .skip(2)
            .map(|dir| dir.join("bin/sh.exe"))
            .find(|path| path.is_file())
            .unwrap();
        #[cfg(not(windows))]
        let shell = which::which("sh").unwrap();
        let mut child = Command::new(shell);
        prepare_isolated_command(&mut child);
        child
            .arg("-c")
            .arg(command)
            .kill_on_drop(true)
            .stdout(Stdio::piped());
        Control::new(child).unwrap()
    }

    #[tokio::test]
    async fn control_keeps_bounded_stderr_out_of_binary_stdout_across_commands() {
        let mut control = mock_control("exec sh");
        let output = control
            .run(
                "printf 'object\\000name'; printf '%012000d-tail' 0 >&2; exit 9",
                "offline",
                usize::MAX,
            )
            .await
            .unwrap();
        assert_eq!(output.code, 9);
        assert_eq!(output.bytes, b"object\0name");
        assert_eq!(output.stderr.len(), CONTROL_STDERR_LIMIT);
        assert!(output.stderr.ends_with(b"-tail"));
        assert!(output.checked().unwrap_err().to_string().ends_with("-tail"));
        let next = control
            .run("printf 'ready'", "offline", usize::MAX)
            .await
            .unwrap();
        assert_eq!(next.bytes, b"ready");
        assert!(next.stderr.is_empty());
    }

    #[tokio::test]
    async fn control_drains_large_lines_after_the_prefix_and_keeps_the_exit_status() {
        let mut control = mock_control("exec sh");
        let output = control
            .run("printf 'keep%080000d\\nrest'; exit 12", "offline", 4)
            .await
            .unwrap();
        assert_eq!(output.code, 12);
        assert_eq!(output.bytes, b"keep");
        let output = control.run("printf 'next\\n'", "offline", 6).await.unwrap();
        assert_eq!(output.code, 0);
        assert_eq!(output.bytes, b"next\n");
    }

    #[tokio::test]
    async fn control_reports_open_ssh_diagnostics_when_a_channel_cannot_open() {
        let mut control = mock_control("printf 'Host key verification failed.\\n' >&2; exit 255");
        let error = control
            .run(":", "test-host", usize::MAX)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("test-host"), "{error}");
        assert!(error.contains("Host key verification failed"), "{error}");
    }

    #[test]
    fn manifest_cache_is_preserved_until_the_last_source_drops() {
        let directory = tempfile::tempdir().unwrap();
        let endpoint =
            SshEndpoint::with_program("offline", std::env::current_exe().unwrap(), Vec::new())
                .unwrap();
        let first = SshRemoteSource::new(endpoint.clone(), "/", directory.path()).unwrap();
        let second = SshRemoteSource::new(endpoint, "/", directory.path()).unwrap();
        let manifest = first.manifest_dir.join("old-manifest");
        std::fs::write(&manifest, b"cached").unwrap();
        assert!(!SshRemoteSource::clear_manifests_if_unused(directory.path()).unwrap());
        drop(first);
        assert!(!SshRemoteSource::clear_manifests_if_unused(directory.path()).unwrap());
        assert!(manifest.is_file());
        drop(second);
        assert!(SshRemoteSource::clear_manifests_if_unused(directory.path()).unwrap());
        assert!(!manifest.exists());
    }

    #[test]
    fn ssh_requires_verified_host_keys_and_disallows_credentials_in_the_target() {
        let program = std::env::current_exe().unwrap();
        for target in [
            "-oProxyCommand=sh",
            "user:secret@host",
            "user@@host",
            "u@host/path",
            "u@hello world",
            "",
        ] {
            assert!(
                SshEndpoint::with_program(target, &program, Vec::new()).is_err(),
                "{target}"
            );
        }
        let endpoint = SshEndpoint::with_program("builder@host", &program, Vec::new()).unwrap();
        let (_, args) = endpoint.invocation("git status", false);
        for option in [
            "BatchMode=yes",
            "ConnectTimeout=15",
            "StrictHostKeyChecking=yes",
            "ForwardAgent=no",
        ] {
            assert!(args.iter().any(|value| value == option));
        }
        assert_eq!(
            &args[args.len() - 3..],
            ["--", "builder@host", "git status"].map(OsString::from)
        );
        assert!(validate_remote_path("/remote/../parent").is_err());
        assert!(validate_remote_path("repo").is_err());
        assert_eq!(
            validate_remote_path("/remote name/").unwrap(),
            "/remote name"
        );
    }
}

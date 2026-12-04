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
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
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
    Ok(if path == "/" {
        path
    } else {
        path.trim_end_matches('/')
    })
}

#[derive(Clone, Debug)]
pub struct SshEndpoint {
    program: PathBuf,
    prefix: Vec<OsString>,
    target: String,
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

    pub async fn probe_repository(&self, path: &str) -> Result<String, VfsError> {
        let path = validate_remote_path(path)?;
        let git = git(path);
        let script = format!(
            r#"
format=$({git} config --local --no-includes --get extensions.refStorage)
case "$?" in
  0) if [ "$format" != files ]; then
       printf 'SSH worktrees require Git files ref storage. Choose a repository using the files backend.\n' >&2
       exit 125
     fi ;;
  1) ;;
  *) exit 125 ;;
esac
{git} rev-parse --show-toplevel && {git} rev-parse --verify HEAD >/dev/null"#
        );
        let child = self
            .command(&script)
            .stdin(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()?;
        let _guard = ProcessTreeGuard::attach(&child);
        let output = child.wait_with_output().await?;
        if !output.status.success() {
            return Err(VfsError::Ssh(
                String::from_utf8_lossy(&output.stderr).trim().into(),
            ));
        }
        let root = std::str::from_utf8(&output.stdout)
            .map_err(|_| VfsError::Ssh("The repository path must be UTF-8.".into()))?
            .trim_end_matches(['\r', '\n']);
        Ok(validate_remote_path(root)?.to_owned())
    }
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
            control.run(script, &self.endpoint.target),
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

    async fn run(&mut self, script: &str, target: &str) -> Result<SshOutput, VfsError> {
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
            Self::read_output(&mut self.output, marker.as_bytes()),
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
        output: &mut BufReader<ChildStdout>,
        marker: &[u8],
    ) -> Result<Option<(i32, Vec<u8>)>, VfsError> {
        let mut bytes = Vec::new();
        let mut line = Vec::new();
        loop {
            if output.read_until(b'\n', &mut line).await? == 0 {
                return Ok(None);
            }
            if let Some(code) = line.strip_prefix(marker) {
                let code = String::from_utf8_lossy(code)
                    .trim()
                    .parse::<i32>()
                    .map_err(|_| VfsError::Ssh("Invalid SSH command status.".into()))?;
                if bytes.pop() != Some(b'\n') {
                    return Err(VfsError::Ssh("Incomplete SSH frame.".into()));
                }
                return Ok(Some((code, bytes)));
            }
            bytes.append(&mut line);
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
            )
            .await
            .unwrap();
        assert_eq!(output.code, 9);
        assert_eq!(output.bytes, b"object\0name");
        assert_eq!(output.stderr.len(), CONTROL_STDERR_LIMIT);
        assert!(output.stderr.ends_with(b"-tail"));
        assert!(output.checked().unwrap_err().to_string().ends_with("-tail"));
        let next = control.run("printf 'ready'", "offline").await.unwrap();
        assert_eq!(next.bytes, b"ready");
        assert!(next.stderr.is_empty());
    }

    #[tokio::test]
    async fn control_reports_open_ssh_diagnostics_when_a_channel_cannot_open() {
        let mut control = mock_control("printf 'Host key verification failed.\\n' >&2; exit 255");
        let error = control.run(":", "test-host").await.unwrap_err().to_string();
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

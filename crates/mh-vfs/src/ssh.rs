use std::{ffi::OsString, path::PathBuf, process::Stdio, sync::Arc, time::Duration};

use async_trait::async_trait;
use mh_core::process::{ProcessTreeGuard, prepare_isolated_command};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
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
        let script = format!(
            "{} rev-parse --show-toplevel && {} rev-parse --verify HEAD >/dev/null",
            git(path),
            git(path),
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
}

impl SshOutput {
    pub fn checked(self) -> Result<Vec<u8>, VfsError> {
        if self.code == 0 {
            Ok(self.bytes)
        } else {
            Err(VfsError::Ssh(format!(
                "remote command exited with status {}: {}",
                self.code,
                String::from_utf8_lossy(&self.bytes).trim()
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
    manifest_dir: PathBuf,
}

impl SshRemoteSource {
    pub fn new(
        endpoint: SshEndpoint,
        root: &str,
        data_dir: &std::path::Path,
    ) -> Result<Self, VfsError> {
        let manifest_dir = mh_core::normalize_for_create(data_dir)?.join("cache/ssh-manifests");
        mh_core::scoped_file::create_dir_all(&manifest_dir)?;
        Ok(Self {
            endpoint,
            root: validate_remote_path(root)?.to_owned(),
            control: Mutex::default(),
            batch: Mutex::default(),
            head_manifest: Mutex::default(),
            manifest_dir,
        })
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
        let output = tokio::time::timeout(Duration::from_secs(45), control.run(script))
            .await
            .map_err(|_| VfsError::Ssh("The SSH control command timed out.".into()))??;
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
}

impl Control {
    fn new(mut command: Command) -> Result<Self, VfsError> {
        let mut child = command
            .stdin(Stdio::piped())
            .stderr(Stdio::null())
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
            child,
            _guard: guard,
        })
    }

    async fn run(&mut self, script: &str) -> Result<SshOutput, VfsError> {
        let marker = format!("mh-{}:", uuid::Uuid::new_v4().simple());
        let request = format!("(\n{script}\n) </dev/null 2>&1\nprintf '\\n{marker}%s\\n' \"$?\"\n");
        self.input.write_all(request.as_bytes()).await?;
        self.input.flush().await?;
        let mut bytes = Vec::new();
        let mut line = Vec::new();
        loop {
            if self.output.read_until(b'\n', &mut line).await? == 0 {
                return Err(VfsError::Ssh("The SSH control channel closed.".into()));
            }
            if let Some(code) = line.strip_prefix(marker.as_bytes()) {
                let code = String::from_utf8_lossy(code)
                    .trim()
                    .parse::<i32>()
                    .map_err(|_| VfsError::Ssh("Invalid SSH command status.".into()))?;
                if bytes.pop() != Some(b'\n') {
                    return Err(VfsError::Ssh("Incomplete SSH frame.".into()));
                }
                return Ok(SshOutput { code, bytes });
            }
            bytes.append(&mut line);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

use std::{
    path::{Path, PathBuf},
    process::Stdio,
};

use async_trait::async_trait;
use mh_core::process::{ProcessTreeGuard, prepare_isolated_command};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::Mutex,
};

use crate::{BlobId, Entry, EntryKind, RamTreeManifest, RelPath, VfsError};

#[async_trait]
pub trait TreeSource: Send + Sync {
    async fn head_revision(&self) -> Result<String, VfsError>;
    async fn load_manifest(&self, revision: &str) -> Result<RamTreeManifest, VfsError>;
    async fn fetch_blob(&self, oid: &BlobId) -> Result<Vec<u8>, VfsError>;
}

pub struct LocalGitSource {
    repo: PathBuf,
    git: PathBuf,
    batch: Mutex<Option<Batch>>,
}

impl LocalGitSource {
    pub fn new(repo: &Path) -> Result<Self, VfsError> {
        Ok(Self {
            repo: dunce::canonicalize(repo)?,
            git: which::which("git").map_err(|error| VfsError::Git(error.to_string()))?,
            batch: Mutex::default(),
        })
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(&self.git);
        prepare_isolated_command(&mut command);
        command
            .kill_on_drop(true)
            .current_dir(&self.repo)
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "core.fsmonitor=false",
            ])
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    async fn output(&self, args: &[&str]) -> Result<Vec<u8>, VfsError> {
        let child = self.command(args).spawn()?;
        let _tree = ProcessTreeGuard::attach(&child);
        let result = child.wait_with_output().await?;
        if !result.status.success() {
            return Err(VfsError::Git(
                String::from_utf8_lossy(&result.stderr).trim().into(),
            ));
        }
        Ok(result.stdout)
    }
}

#[async_trait]
impl TreeSource for LocalGitSource {
    async fn head_revision(&self) -> Result<String, VfsError> {
        let response = self.output(&["rev-parse", "--verify", "HEAD"]).await?;
        let id = BlobId::try_from(String::from_utf8_lossy(&response).trim().to_owned())?;
        Ok(id.into())
    }

    async fn load_manifest(&self, revision: &str) -> Result<RamTreeManifest, VfsError> {
        let id = BlobId::try_from(revision.to_owned())?;
        let tree = self
            .output(&["ls-tree", "-r", "-z", "--long", id.as_str()])
            .await?;
        parse_tree(&tree)
    }

    async fn fetch_blob(&self, oid: &BlobId) -> Result<Vec<u8>, VfsError> {
        // An interrupted request drops the batch. Its unread reply cannot be
        // consumed by a later caller.
        let mut slot = self.batch.lock().await;
        let mut batch = if let Some(mut batch) = slot.take()
            && batch.child.try_wait()?.is_none()
        {
            batch
        } else {
            Batch::new(self.command(&["cat-file", "--batch"]))?
        };
        let entry = batch.fetch(oid).await?;
        *slot = Some(batch);
        Ok(entry)
    }
}

pub(crate) fn parse_tree(bytes: &[u8]) -> Result<RamTreeManifest, VfsError> {
    let mut entries = Vec::new();
    for record in bytes
        .split(|byte| *byte == 0)
        .filter(|record| !record.is_empty())
    {
        let tab = record
            .iter()
            .position(|byte| *byte == b'\t')
            .ok_or_else(|| VfsError::Git("Malformed Git tree record.".into()))?;
        let path = std::str::from_utf8(&record[tab + 1..])
            .map_err(|_| VfsError::Git("Virtual worktrees require UTF-8 Git paths.".into()))?;
        let header = String::from_utf8_lossy(&record[..tab]);
        let columns = header.split_whitespace().collect::<Vec<_>>();
        let [mode, kind, oid, size] = columns.as_slice() else {
            return Err(VfsError::Git("Malformed Git tree header.".into()));
        };
        let parsed_mode =
            u32::from_str_radix(mode, 8).map_err(|error| VfsError::Git(error.to_string()))?;
        let kind = match (*kind, parsed_mode) {
            ("blob", 0o120000) => EntryKind::Symlink,
            ("blob", 0o100644 | 0o100755) => EntryKind::File,
            ("commit", 0o160000) => EntryKind::Directory,
            _ => return Err(VfsError::Git(format!("Unsupported Git file mode {mode}."))),
        };
        let entry = if kind == EntryKind::Directory {
            Entry::directory(0o755)
        } else {
            Entry {
                kind,
                mode: if kind == EntryKind::Symlink {
                    0o777
                } else {
                    parsed_mode & 0o777
                },
                size: size
                    .parse::<u64>()
                    .map_err(|error| VfsError::Git(error.to_string()))?,
                blob: Some(BlobId::try_from(oid.to_string())?),
                seed_file: None,
                seed_link: None,
            }
        };
        entries.push((RelPath::try_from(path.to_owned())?, entry));
    }
    RamTreeManifest::new(entries)
}

pub(crate) struct Batch {
    child: Child,
    _tree: ProcessTreeGuard,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Batch {
    pub(crate) fn new(mut command: Command) -> Result<Self, VfsError> {
        let mut child = command
            .stdin(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let tree = ProcessTreeGuard::attach(&child);
        let input = child
            .stdin
            .take()
            .ok_or_else(|| VfsError::Git("Missing Git batch stdin.".into()))?;
        let output = child
            .stdout
            .take()
            .ok_or_else(|| VfsError::Git("Missing Git batch stdout.".into()))?;
        Ok(Self {
            child,
            _tree: tree,
            input,
            output: BufReader::new(output),
        })
    }

    pub(crate) fn running(&mut self) -> Result<bool, VfsError> {
        Ok(self.child.try_wait()?.is_none())
    }

    pub(crate) async fn fetch(&mut self, oid: &BlobId) -> Result<Vec<u8>, VfsError> {
        self.input.write_all(oid.as_str().as_bytes()).await?;
        self.input.write_all(b"\n").await?;
        self.input.flush().await?;
        read_blob_response(&mut self.output, oid).await
    }
}

pub(crate) async fn read_blob_response(
    output: &mut (impl AsyncBufReadExt + Unpin),
    oid: &BlobId,
) -> Result<Vec<u8>, VfsError> {
    let mut header = String::new();
    (&mut *output).take(128).read_line(&mut header).await?;
    let fields = header.split_ascii_whitespace().collect::<Vec<_>>();
    let [actual, "blob", len] = fields.as_slice() else {
        return Err(VfsError::Git(format!(
            "Git did not return blob {}.",
            oid.as_str()
        )));
    };
    if *actual != oid.as_str() || !header.ends_with('\n') {
        return Err(VfsError::Git(
            "Git batch returned an unexpected object.".into(),
        ));
    }
    let size = len
        .parse::<usize>()
        .map_err(|error| VfsError::Git(error.to_string()))?;
    let mut blob = Vec::new();
    blob.try_reserve_exact(size)
        .map_err(|error| VfsError::Git(error.to_string()))?;
    blob.resize(size, 0);
    output.read_exact(&mut blob).await?;
    if output.read_u8().await? != b'\n' {
        return Err(VfsError::Git(
            "Git batch returned a malformed blob terminator.".into(),
        ));
    }
    Ok(blob)
}

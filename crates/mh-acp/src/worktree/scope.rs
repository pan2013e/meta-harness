use super::{git_change, git_output, git_value, raw_git_path, run_git_with_author, workspace_git};
use crate::AcpError;
use mh_core::{EffectiveAccessScope, scoped_file};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Read},
    path::{Component, Path, PathBuf},
    sync::Arc,
};

type IndexEntries = BTreeMap<PathBuf, Vec<Vec<u8>>>;

mod overlay;

enum DiskFile {
    Missing,
    OpaqueDirectory,
    Directory,
    Regular(PathBuf, fs::Permissions),
    Link(PathBuf, bool),
    Mounted(overlay::FileSnapshot),
}

impl DiskFile {
    fn capture(path: &Path, backup: PathBuf) -> io::Result<Self> {
        let info = match fs::symlink_metadata(path) {
            Ok(info) => info,
            Err(error) if missing(&error) => return Ok(Self::Missing),
            Err(error) => return Err(error),
        };
        if is_link_dir(&info) {
            return Ok(Self::OpaqueDirectory);
        }
        if info.is_symlink() {
            return Ok(Self::Link(
                scoped_file::read_link(path)?,
                is_link_dir(&info),
            ));
        }
        if is_directory(&info) {
            return Ok(Self::Directory);
        }
        let source = scoped_file::open_read(path)?;
        let permissions = source.metadata()?.permissions();
        let mut saved = scoped_file::create_new(&backup)?;
        io::copy(&mut &source, &mut saved)?;
        Ok(Self::Regular(backup, permissions))
    }

    fn matches(&self, root: &Path, relative: &Path) -> io::Result<bool> {
        if matches!(self, Self::OpaqueDirectory) {
            return Ok(true);
        }
        if blocked_ancestor(root, relative)? {
            return Ok(matches!(self, Self::Missing));
        }
        let path = root.join(relative);
        let info = match fs::symlink_metadata(&path) {
            Ok(info) => info,
            Err(error) if missing(&error) => return Ok(matches!(self, Self::Missing)),
            Err(error) => return Err(error),
        };
        match self {
            Self::Missing => Ok(false),
            Self::Directory => Ok(is_directory(&info)),
            Self::Link(expected, directory) if info.is_symlink() => {
                Ok(*directory == is_link_dir(&info) && *expected == scoped_file::read_link(&path)?)
            }
            Self::Regular(saved, permissions) if info.is_file() => {
                let current = scoped_file::open_read(&path)?;
                let metadata = current.metadata()?;
                let expected = scoped_file::open_read(saved)?;
                if permissions != &metadata.permissions()
                    || metadata.len() != expected.metadata()?.len()
                {
                    return Ok(false);
                }
                same_file_bytes(current, expected, metadata.len())
            }
            _ => Ok(false),
        }
    }

    fn restore(&self, root: &Path, relative: &Path) -> io::Result<()> {
        let path = root.join(relative);
        match self {
            Self::Missing => remove_leaf(&path),
            Self::OpaqueDirectory => Ok(()),
            Self::Directory => {
                ensure_parent_directories(root, relative)?;
                match fs::symlink_metadata(&path) {
                    Ok(info) if is_directory(&info) => return Ok(()),
                    Ok(_) => remove_leaf(&path)?,
                    Err(error) if missing(&error) => {}
                    Err(error) => return Err(error),
                }
                scoped_file::create_dir(&path)
            }
            Self::Link(target, directory) => {
                prepare_leaf_restore(root, relative)?;
                #[cfg(unix)]
                {
                    let _ = directory;
                    scoped_file::symlink(target, &path)
                }
                #[cfg(windows)]
                {
                    scoped_file::symlink(target, &path, *directory)
                }
            }
            Self::Regular(saved, permissions) => {
                let mut source = scoped_file::open_read(saved)?;
                prepare_leaf_restore(root, relative)?;
                let mut dest = scoped_file::create_new(&path)?;
                io::copy(&mut source, &mut dest)?;
                dest.set_permissions(permissions.clone())
            }
            Self::Mounted(_) => Err(io::ErrorKind::InvalidInput.into()),
        }
    }

    fn validate_backup(&self) -> io::Result<()> {
        match self {
            Self::Regular(saved, _) => {
                scoped_file::open_read(saved)?;
            }
            Self::Mounted(file) => file.validate_backup()?,
            _ => {}
        }
        Ok(())
    }

    fn is_present(&self) -> bool {
        !matches!(self, Self::Missing)
    }

    fn is_leaf(&self) -> bool {
        match self {
            Self::Regular(..) | Self::Link(..) => true,
            Self::Mounted(file) => file.is_leaf(),
            _ => false,
        }
    }
}

fn same_file_bytes(
    mut current: fs::File,
    mut expected: fs::File,
    mut remaining: u64,
) -> io::Result<bool> {
    let (mut left, mut right) = ([0; 8192], [0; 8192]);
    while remaining > 0 {
        let length = remaining.min(left.len() as u64) as usize;
        expected.read_exact(&mut left[..length])?;
        current.read_exact(&mut right[..length])?;
        if left[..length] != right[..length] {
            return Ok(false);
        }
        remaining -= length as u64;
    }
    Ok(true)
}

fn is_link_dir(info: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
        };
        let flags = FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT;
        info.file_attributes() & flags == flags
    }
    #[cfg(not(windows))]
    {
        let _ = info;
        false
    }
}

fn is_directory(info: &fs::Metadata) -> bool {
    info.is_dir() && !is_link_dir(info)
}

fn missing(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

fn remove_leaf(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(info) if info.is_dir() || is_link_dir(&info) => scoped_file::remove_empty_dir(path),
        #[cfg(windows)]
        Ok(_) => scoped_file::remove_readonly_file(path),
        #[cfg(not(windows))]
        Ok(_) => scoped_file::remove_file(path),
        Err(error) if missing(&error) => Ok(()),
        Err(error) => Err(error),
    }
}

/// A restored path proves that these ancestors were directories before the turn.
/// Remove a new file or link that currently blocks access to the protected path.
fn path_parents(relative: &Path) -> impl Iterator<Item = &Path> {
    relative
        .ancestors()
        .skip(1)
        .take_while(|parent| !parent.as_os_str().is_empty())
}

fn workspace_parents(relative: &Path) -> impl Iterator<Item = &Path> {
    let mut parents = path_parents(relative).collect::<Vec<_>>();
    parents.reverse();
    parents.into_iter()
}

fn blocked_ancestor(root: &Path, relative: &Path) -> io::Result<bool> {
    for parent in workspace_parents(relative) {
        match fs::symlink_metadata(root.join(parent)) {
            Ok(info) if is_directory(&info) => {}
            Ok(_) => return Ok(true),
            Err(error) if missing(&error) => return Ok(true),
            Err(error) => return Err(error),
        }
    }
    Ok(false)
}

fn ensure_parent_directories(root: &Path, relative: &Path) -> io::Result<()> {
    for parent in workspace_parents(relative) {
        let parent = root.join(parent);
        match fs::symlink_metadata(&parent) {
            Ok(info) if is_directory(&info) => {}
            Ok(_) => {
                remove_leaf(&parent)?;
                scoped_file::create_dir(&parent)?;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                scoped_file::create_dir(&parent)?
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn prepare_leaf_restore(root: &Path, relative: &Path) -> io::Result<()> {
    ensure_parent_directories(root, relative)?;
    // This path was a leaf before the turn, so any replacement subtree is new.
    remove_replacement(&root.join(relative))
}

fn remove_replacement(path: &Path) -> io::Result<()> {
    if let Ok(info) = fs::symlink_metadata(path)
        && is_directory(&info)
    {
        for name in scoped_file::read_dir_names(path)? {
            remove_replacement(&path.join(name))?;
        }
    }
    remove_leaf(path)
}

fn remove_new(root: &Path, relative: &Path) -> io::Result<bool> {
    if blocked_ancestor(root, relative)? {
        return Ok(false);
    }
    let path = root.join(relative);
    match fs::symlink_metadata(&path) {
        Err(error) if missing(&error) => return Ok(false),
        Err(error) => return Err(error),
        Ok(_) => {}
    }
    match remove_leaf(&path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::DirectoryNotEmpty => Ok(false),
        Err(error) => Err(error),
    }
}

fn prepare_git_restore(root: &Path, relative: &Path, directory: bool) -> io::Result<()> {
    ensure_parent_directories(root, relative)?;
    let path = root.join(relative);
    if let Ok(info) = fs::symlink_metadata(&path)
        && (is_link_dir(&info) || is_directory(&info) != directory)
    {
        remove_replacement(&path)?;
    }
    Ok(())
}

fn project_content(path: &Path) -> bool {
    path.components().all(|part| {
        matches!(part, Component::Normal(name)
            if !name.eq_ignore_ascii_case(".git") && !name.eq_ignore_ascii_case(".meta-harness"))
    })
}

fn folder_paths(
    root: &Path,
    path: &Path,
    reserved: Option<&Path>,
    paths: &mut BTreeSet<PathBuf>,
) -> io::Result<()> {
    for name in scoped_file::read_dir_names(&root.join(path))? {
        let relative = path.join(name);
        if !project_content(&relative)
            || reserved.is_some_and(|reserved| relative.starts_with(reserved))
        {
            continue;
        }
        let child = root.join(&relative);
        let info = fs::symlink_metadata(&child)?;
        if is_link_dir(&info) {
            continue;
        }
        if is_directory(&info) {
            // Embedded repositories own their worktrees and Git metadata.
            if child.join(".git").symlink_metadata().is_ok() {
                continue;
            }
            folder_paths(root, &relative, reserved, paths)?;
        }
        paths.insert(relative);
    }
    Ok(())
}

struct GitScope {
    head: Option<String>,
    tree: String,
    dirty: bool,
    index: IndexEntries,
}

struct FileLayout {
    leaves: BTreeSet<PathBuf>,
    parents: BTreeSet<PathBuf>,
}

impl FileLayout {
    fn new<'a>(leaves: impl IntoIterator<Item = &'a PathBuf>) -> Self {
        let leaves = leaves.into_iter().cloned().collect::<BTreeSet<_>>();
        let parents = leaves
            .iter()
            .flat_map(|path| path_parents(path).map(Path::to_owned))
            .collect();
        Self { leaves, parents }
    }

    fn conflicts(&self, path: &Path) -> bool {
        self.parents.contains(path) || path_parents(path).any(|parent| self.leaves.contains(parent))
    }
}

/// The pre-turn index and working contents of paths outside the effective scope.
pub struct ScopedWorkspaceBaseline {
    git: Option<GitScope>,
    remote: bool,
    scratch_root: PathBuf,
    snapshot: Arc<DiskSnapshot>,
}

struct DiskSnapshot {
    files: BTreeMap<PathBuf, DiskFile>,
    _backup: Option<tempfile::TempDir>,
}

impl ScopedWorkspaceBaseline {
    pub fn initially_dirty(&self) -> bool {
        self.git.as_ref().is_some_and(|git| git.dirty)
    }

    pub fn clean_head(&self) -> Option<&str> {
        let git = self.git.as_ref()?;
        if self.remote || git.dirty || !git.index.is_empty() || !self.snapshot.files.is_empty() {
            return None;
        }
        git.head.as_deref()
    }

    pub async fn from_clean_verified_checkout(
        verified: &super::VerifiedCheckout,
        expected_head: &str,
        scratch: &Path,
    ) -> Result<Self, AcpError> {
        verified.require_managed_head()?;
        if verified.head() != expected_head {
            return Err(AcpError::Git(
                "The public checkout changed after the original scoped turn.".into(),
            ));
        }
        let scratch = scratch.to_owned();
        let scratch_root = tokio::task::spawn_blocking(move || private_temp_root(&scratch))
            .await
            .map_err(io::Error::other)??;
        Ok(Self {
            git: Some(GitScope {
                head: Some(expected_head.to_owned()),
                tree: expected_head.to_owned(),
                dirty: false,
                index: BTreeMap::new(),
            }),
            remote: false,
            scratch_root,
            snapshot: Arc::new(DiskSnapshot {
                files: BTreeMap::new(),
                _backup: None,
            }),
        })
    }

    pub async fn retain_recovery(&mut self) -> Result<Option<PathBuf>, AcpError> {
        if self.clean_head().is_some() {
            return Ok(None);
        }
        let snapshot = Arc::get_mut(&mut self.snapshot).ok_or_else(|| {
            AcpError::Git("Publish the rollback backup before sharing its snapshot.".into())
        })?;
        let paths = snapshot.files.iter().map(|(path, file)| serde_json::json!({
            "path": recovery_path(path),
            "entry": match file {
                DiskFile::Missing => serde_json::json!({ "kind": "missing" }),
                DiskFile::OpaqueDirectory => serde_json::json!({ "kind": "opaque_directory" }),
                DiskFile::Directory => serde_json::json!({ "kind": "directory" }),
                DiskFile::Link(target, is_directory) => serde_json::json!({
                    "kind": "symlink", "target": recovery_path(target), "directory": is_directory,
                }),
                DiskFile::Regular(saved, permissions) => {
                    #[cfg(unix)]
                    let mode = std::os::unix::fs::PermissionsExt::mode(permissions);
                    #[cfg(not(unix))]
                    let mode = if permissions.readonly() { 0o444 } else { 0o644 };
                    serde_json::json!({ "kind": "file", "saved": saved.file_name().and_then(|name| name.to_str()), "mode": mode })
                }
                DiskFile::Mounted(file) => file.recovery_entry(),
            }
        })).collect::<Vec<_>>();
        let git = self.git.as_ref().map(|git| {
            serde_json::json!({
                "head": git.head,
                "tree": git.tree,
                "initially_dirty": git.dirty,
                "index": git.index.iter().map(|(path, records)| serde_json::json!({
                    "path": recovery_path(path),
                    "stage_records_hex": records.iter().map(hex::encode).collect::<Vec<_>>(),
                })).collect::<Vec<_>>(),
            })
        });
        let bytes = serde_json::to_vec_pretty(&serde_json::json!({
            "version": 1, "git": git, "paths": paths,
        }))?;
        let root = self.scratch_root.clone();
        let backup = snapshot._backup.take();
        let (backup, manifest) = tokio::task::spawn_blocking(move || {
            let mut backup = match backup {
                Some(backup) => backup,
                None => tempfile::Builder::new()
                    .prefix("scope-backup-")
                    .tempdir_in(root)?,
            };
            // Keep the original files even if writing the manual manifest fails.
            backup.disable_cleanup(true);
            let manifest = backup.path().join("recovery.json");
            scoped_file::replace(&manifest, &bytes)?;
            Ok::<_, io::Error>((backup, manifest))
        })
        .await
        .map_err(io::Error::other)??;
        snapshot._backup = Some(backup);
        Ok(Some(manifest))
    }
}

fn recovery_path(path: &Path) -> serde_json::Value {
    serde_json::json!({ "text": path.to_string_lossy(), "encoded_hex": hex::encode(path.as_os_str().as_encoded_bytes()) })
}

fn checked(output: std::process::Output) -> Result<Vec<u8>, AcpError> {
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(AcpError::Git(
            String::from_utf8_lossy(&output.stderr).trim().into(),
        ))
    }
}

fn records(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    data.split(|&byte| byte == 0)
        .filter(|entry| !entry.is_empty())
}

async fn git_status(
    cwd: &Path,
    reserved: Option<&Path>,
    remote: bool,
) -> Result<BTreeSet<PathBuf>, AcpError> {
    let status = checked(
        scoped_git_files(
            cwd,
            &[
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=all",
                "--no-renames",
            ],
            reserved,
            remote,
        )
        .await?,
    )?;
    records(&status)
        .map(|entry| raw_git_path(entry.get(3..).ok_or_else(invalid_record)?))
        .filter(|path| path.as_ref().map_or(true, |path| project_content(path)))
        .collect()
}

async fn ignored_paths(cwd: &Path, reserved: Option<&Path>) -> Result<BTreeSet<PathBuf>, AcpError> {
    let output = checked(
        scoped_git_files(
            cwd,
            &[
                "ls-files",
                "-z",
                "--others",
                "--ignored",
                "--exclude-standard",
            ],
            reserved,
            false,
        )
        .await?,
    )?;
    records(&output)
        .map(raw_git_path)
        .filter(|path| path.as_ref().map_or(true, |path| project_content(path)))
        .collect()
}

async fn scoped_git_files(
    cwd: &Path,
    args: &[&str],
    reserved: Option<&Path>,
    remote: bool,
) -> Result<std::process::Output, AcpError> {
    if remote {
        return git_output(cwd, args).await;
    }
    let mut command = workspace_git(cwd, args);
    command.args([
        "--",
        ".",
        ":(exclude,top,icase).meta-harness",
        ":(exclude,glob,icase)**/.meta-harness",
        ":(exclude,glob,icase)**/.meta-harness/**",
    ]);
    if let Some(reserved) = reserved {
        let mut exclude = std::ffi::OsString::from(":(exclude,top,literal)");
        #[cfg(windows)]
        exclude.push(reserved.to_string_lossy().replace('\\', "/"));
        #[cfg(not(windows))]
        exclude.push(reserved);
        command.arg(exclude);
    }
    Ok(command.output().await?)
}

fn invalid_record() -> AcpError {
    AcpError::Git("Git returned an invalid workspace record.".into())
}

async fn git_entries(
    cwd: &Path,
    tree: Option<&str>,
    paths: &BTreeSet<PathBuf>,
    layout: Option<&FileLayout>,
) -> Result<IndexEntries, AcpError> {
    if paths.is_empty() {
        return Ok(BTreeMap::new());
    }
    let args = match tree {
        Some(tree) => vec!["ls-tree", "-r", "-z", tree],
        None => vec!["ls-files", "--stage", "-z"],
    };
    let data = checked(git_output(cwd, &args).await?)?;
    let mut entries = IndexEntries::new();
    for entry in records(&data) {
        let tab = entry
            .iter()
            .position(|&byte| byte == b'\t')
            .ok_or_else(invalid_record)?;
        let name = &entry[tab + 1..];
        let path = raw_git_path(name)?;
        if !paths.contains(&path) && !layout.is_some_and(|layout| layout.conflicts(&path)) {
            continue;
        }
        let record = if tree.is_some() {
            let mut fields = entry[..tab].split(|&byte| byte == b' ');
            let mode = fields.next().ok_or_else(invalid_record)?;
            let oid = fields.nth(1).ok_or_else(invalid_record)?;
            [mode, b" ", oid, b" 0\t", name].concat()
        } else {
            entry.to_vec()
        };
        entries.entry(path).or_default().push(record);
    }
    Ok(entries)
}

fn overlay_paths(cwd: &Path) -> BTreeSet<PathBuf> {
    crate::virtual_worktrees::workspace(cwd)
        .into_iter()
        .flat_map(|vfs| vfs.dirty_paths())
        .filter(|path| !path.is_root() && project_content(path.as_path()))
        .map(|path| path.as_path().to_owned())
        .collect()
}

async fn current_head(cwd: &Path) -> Result<Option<String>, AcpError> {
    let output = git_output(cwd, &["rev-parse", "--verify", "--quiet", "HEAD"]).await?;
    if output.status.code() == Some(1) {
        Ok(None)
    } else {
        Ok(Some(
            String::from_utf8_lossy(&checked(output)?).trim().into(),
        ))
    }
}

pub async fn capture_scoped_workspace(
    cwd: &Path,
    scope: &EffectiveAccessScope,
    scratch_root: &Path,
) -> Result<ScopedWorkspaceBaseline, AcpError> {
    super::verify_managed_head_if_owned(cwd).await?;
    let scratch_root = scratch_root.to_owned();
    let scratch_root = tokio::task::spawn_blocking(move || private_temp_root(&scratch_root))
        .await
        .map_err(io::Error::other)??;
    let reserved = private_relative(cwd, &scratch_root);
    let remote = crate::ssh_worktrees::lookup(cwd).is_some();
    let mut paths = overlay_paths(cwd);
    let git = if remote || cwd.join(".git").try_exists()? {
        paths.extend(git_status(cwd, reserved.as_deref(), remote).await?);
        let head = current_head(cwd).await?;
        let tree = match &head {
            Some(head) => head.clone(),
            None => git_value(cwd, &["hash-object", "-w", "-t", "tree", "--stdin"]).await?,
        };
        let dirty = !paths.is_empty();
        if !remote {
            paths.extend(ignored_paths(cwd, reserved.as_deref()).await?);
        }
        paths.retain(|path| scope.allows_write(path).is_err());
        let index = git_entries(cwd, None, &paths, Some(&FileLayout::new(&paths))).await?;
        Some(GitScope {
            head,
            tree,
            dirty,
            index,
        })
    } else {
        None
    };
    if let Some(reserved) = &reserved {
        paths.retain(|path| !path.starts_with(reserved));
    }
    let cwd = cwd.to_path_buf();
    let mounted = crate::virtual_worktrees::workspace(&cwd);
    let runtime = tokio::runtime::Handle::current();
    let scope = scope.clone();
    let folder = git.is_none();
    let backup_root = scratch_root.clone();
    let snapshot = tokio::task::spawn_blocking(move || {
        if folder {
            folder_paths(&cwd, Path::new(""), reserved.as_deref(), &mut paths)?;
            paths.retain(|path| scope.allows_write(path).is_err());
        }
        if paths.is_empty() {
            return Ok::<_, AcpError>(DiskSnapshot {
                files: BTreeMap::new(),
                _backup: None,
            });
        }
        let backup = tempfile::Builder::new()
            .prefix("scope-backup-")
            .tempdir_in(&backup_root)?;
        let files = paths
            .into_iter()
            .enumerate()
            .map(|(i, path)| {
                let stored = backup.path().join(i.to_string());
                let file = if let Some(mounted) = &mounted {
                    let relative = overlay::relative(&path)?;
                    runtime
                        .block_on(overlay::FileSnapshot::capture(mounted, &relative, stored))?
                        .map_or(DiskFile::Missing, DiskFile::Mounted)
                } else {
                    DiskFile::capture(&cwd.join(&path), stored)?
                };
                Ok((path, file))
            })
            .collect::<Result<BTreeMap<_, _>, AcpError>>()?;
        Ok(DiskSnapshot {
            files,
            _backup: Some(backup),
        })
    })
    .await
    .map_err(io::Error::other)??;
    Ok(ScopedWorkspaceBaseline {
        git,
        remote,
        scratch_root,
        snapshot: Arc::new(snapshot),
    })
}

fn private_relative(cwd: &Path, scratch_root: &Path) -> Option<PathBuf> {
    [scratch_root.parent(), Some(scratch_root)]
        .into_iter()
        .flatten()
        .find_map(|path| {
            path.strip_prefix(cwd)
                .ok()
                .filter(|relative| !relative.as_os_str().is_empty())
        })
        .map(Path::to_owned)
}

fn private_temp_root(root: &Path) -> io::Result<PathBuf> {
    let parent = root.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let name = root.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let root = mh_core::normalize_for_create(parent)
        .map_err(io::Error::other)?
        .join(name);
    scoped_file::create_dir_all(&root)?;
    Ok(root)
}

async fn changed_paths(cwd: &Path, from: &str, to: &str) -> Result<BTreeSet<PathBuf>, AcpError> {
    let output = checked(
        git_output(
            cwd,
            &["diff", "--name-only", "--no-renames", "-z", from, to, "--"],
        )
        .await?,
    )?;
    records(&output).map(raw_git_path).collect()
}

async fn is_ancestor(cwd: &Path, from: &str, to: &str) -> Result<bool, AcpError> {
    let output = git_output(cwd, &["merge-base", "--is-ancestor", from, to]).await?;
    if output.status.code() == Some(1) {
        return Ok(false);
    }
    checked(output)?;
    Ok(true)
}

async fn resolution_parents(
    cwd: &Path,
    start: &str,
    head: &str,
    recorded_integration: &str,
    integration_branch: &str,
    scope: &EffectiveAccessScope,
) -> Result<Option<(String, String)>, AcpError> {
    if !is_ancestor(cwd, recorded_integration, head).await? {
        return Ok(None);
    }
    let integration_head = git_value(cwd, &["rev-parse", "--verify", integration_branch]).await?;
    let range = format!("{start}..{head}");
    let merges = git_value(
        cwd,
        &[
            "rev-list",
            "--first-parent",
            "--merges",
            "--parents",
            &range,
        ],
    )
    .await?;
    for line in merges.lines() {
        let mut parents = line.split_ascii_whitespace().skip(1);
        let first = parents.next().ok_or_else(invalid_record)?;
        for incoming in parents {
            // The integration branch can advance while the executor is resolving
            // the conflict. Accept only parents that came from that branch.
            if incoming != recorded_integration
                && !(is_ancestor(cwd, recorded_integration, incoming).await?
                    && is_ancestor(cwd, incoming, &integration_head).await?)
            {
                continue;
            }
            let first = if is_ancestor(cwd, start, first).await?
                && changed_paths(cwd, start, first)
                    .await?
                    .iter()
                    .all(|path| scope.allows_write(path).is_ok())
            {
                first
            } else {
                start
            };
            return Ok(Some((first.to_owned(), incoming.to_owned())));
        }
    }
    Ok(None)
}

fn index_info(oid_len: usize, paths: &BTreeSet<PathBuf>, entries: &IndexEntries) -> Vec<u8> {
    let mut data = Vec::new();
    let delete = format!("0 {:0>oid_len$}\t", "");
    for path in paths {
        data.extend(delete.as_bytes());
        data.extend(path.as_os_str().as_encoded_bytes());
        data.push(0);
    }
    for path in paths {
        if let Some(records) = entries.get(path) {
            for record in records {
                data.extend(record);
                data.push(0);
            }
        }
    }
    data
}

async fn update_index(cwd: &Path, index: Option<&Path>, data: &[u8]) -> Result<(), AcpError> {
    let mut command = workspace_git(cwd, &["update-index", "-z", "--index-info"]);
    if let Some(index) = index {
        command.env("GIT_INDEX_FILE", dunce::simplified(index));
    }
    checked(super::git_command_with_stdin(command, data).await?)?;
    Ok(())
}

async fn repair_merge(
    cwd: &Path,
    scratch_root: &Path,
    previous: &str,
    head: &str,
    incoming: &str,
    repair: &[u8],
) -> Result<(), AcpError> {
    // Prepare the corrected merge using a private index. Keep both branches in its
    // parents while leaving unrelated staged and unstaged work in the live index.
    let scratch_root = scratch_root.to_owned();
    let scratch = tokio::task::spawn_blocking(move || {
        scoped_file::create_dir_all(&scratch_root)?;
        tempfile::Builder::new()
            .prefix("scope-merge-")
            .tempdir_in(scratch_root)
    })
    .await
    .map_err(io::Error::other)??;
    let index = scratch.path().join("index");
    checked(
        workspace_git(cwd, &["read-tree", head])
            .env("GIT_INDEX_FILE", &index)
            .output()
            .await?,
    )?;
    update_index(cwd, Some(&index), repair).await?;
    let tree = checked(
        workspace_git(cwd, &["write-tree"])
            .env("GIT_INDEX_FILE", &index)
            .output()
            .await?,
    )?;
    let tree = std::str::from_utf8(&tree).map_err(io::Error::other)?.trim();
    let message = git_value(cwd, &["log", "-1", "--format=%B", head]).await?;
    let (ok, commit, error) = run_git_with_author(
        cwd,
        &[
            "commit-tree",
            tree,
            "-p",
            previous,
            "-p",
            incoming,
            "-m",
            &message,
        ],
    )
    .await?;
    if !ok {
        return Err(AcpError::Git(error));
    }
    git_change(cwd, &["update-ref", "HEAD", &commit, head]).await
}

struct DiskChanges {
    paths: BTreeSet<PathBuf>,
    recase: BTreeSet<PathBuf>,
}

fn differing_disk(
    cwd: &Path,
    paths: &BTreeSet<PathBuf>,
    saved: &BTreeMap<PathBuf, DiskFile>,
    observed: &BTreeSet<PathBuf>,
) -> Result<DiskChanges, AcpError> {
    let recase = case_only_changes(cwd, observed, saved)?;
    let mut changed = recase.clone();
    for path in paths {
        if !saved
            .get(path)
            .unwrap_or(&DiskFile::Missing)
            .matches(cwd, path)?
        {
            changed.insert(path.clone());
        }
    }
    Ok(DiskChanges {
        paths: changed,
        recase,
    })
}

fn restore_saved(
    cwd: &Path,
    paths: &BTreeSet<PathBuf>,
    saved: &BTreeMap<PathBuf, DiskFile>,
    recase: &BTreeSet<PathBuf>,
) -> Result<BTreeSet<PathBuf>, AcpError> {
    // Remove new descendants before restoring any file that they replaced.
    let mut restored = BTreeSet::new();
    for path in paths
        .iter()
        .rev()
        .filter(|path| !saved.get(*path).is_some_and(DiskFile::is_present))
    {
        if remove_new(cwd, path)? {
            restored.insert(path.clone());
        }
    }
    for path in paths {
        if let Some(file) = saved.get(path).filter(|file| file.is_present()) {
            if recase.contains(path) {
                restore_parent_case(cwd, path)?;
            }
            file.restore(cwd, path)?;
            restored.insert(path.clone());
        }
    }
    Ok(restored)
}

#[cfg(any(windows, target_os = "macos"))]
fn restore_parent_case(cwd: &Path, path: &Path) -> io::Result<()> {
    for relative in workspace_parents(path) {
        let expected = cwd.join(relative);
        let parent = expected.parent().ok_or(io::ErrorKind::InvalidInput)?;
        let wanted = expected.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        let names = scoped_file::read_dir_names(parent)?;
        if names.iter().any(|name| name == wanted) {
            if fs::symlink_metadata(&expected).is_ok_and(|info| is_directory(&info)) {
                continue;
            }
            break;
        }
        let folded = wanted.to_string_lossy().to_lowercase();
        if let Some(name) = names
            .into_iter()
            .find(|name| name.to_string_lossy().to_lowercase() == folded)
            && fs::symlink_metadata(&expected).is_ok_and(|info| is_directory(&info))
        {
            // The original spelling resolves to the current directory on this
            // filesystem. Renaming retains siblings and nested repositories.
            let actual = parent.join(name);
            let temporary =
                parent.join(format!(".mh-scope-case-{}", uuid::Uuid::new_v4().simple()));
            scoped_file::rename(&actual, &temporary)?;
            if let Err(error) = scoped_file::rename(&temporary, &expected) {
                if let Err(recovery) = scoped_file::rename(&temporary, &actual) {
                    return Err(io::Error::other(format!(
                        "{error}. Could not restore the directory name ({recovery}). Its contents are in {}.",
                        temporary.display()
                    )));
                }
                return Err(error);
            }
        } else {
            break;
        }
    }
    Ok(())
}

#[cfg(not(any(windows, target_os = "macos")))]
fn restore_parent_case(_: &Path, _: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(any(windows, target_os = "macos"))]
fn case_only_changes(
    cwd: &Path,
    observed: &BTreeSet<PathBuf>,
    saved: &BTreeMap<PathBuf, DiskFile>,
) -> io::Result<BTreeSet<PathBuf>> {
    let folded = |path: &Path| path.to_string_lossy().replace('\\', "/").to_lowercase();
    let current = observed
        .iter()
        .filter(|path| !saved.contains_key(*path))
        .map(|path| folded(path))
        .collect::<BTreeSet<_>>();
    let mut changed = BTreeSet::new();
    for (path, file) in saved {
        if observed.contains(path) || !file.is_present() || !current.contains(&folded(path)) {
            continue;
        }
        let mut directory = cwd.to_owned();
        for name in path.iter() {
            let exact = match scoped_file::read_dir_names(&directory) {
                Ok(names) => names.iter().any(|actual| actual == name),
                Err(error) if missing(&error) || error.kind() == io::ErrorKind::InvalidInput => {
                    false
                }
                Err(error) => return Err(error),
            };
            if !exact {
                changed.insert(path.clone());
                break;
            }
            directory.push(name);
        }
    }
    Ok(changed)
}

#[cfg(not(any(windows, target_os = "macos")))]
fn case_only_changes(
    _: &Path,
    _: &BTreeSet<PathBuf>,
    _: &BTreeMap<PathBuf, DiskFile>,
) -> io::Result<BTreeSet<PathBuf>> {
    Ok(BTreeSet::new())
}

async fn differing_mounted_files(
    workspace: &mh_vfs::VirtualWorkspace,
    paths: &BTreeSet<PathBuf>,
    saved: &BTreeMap<PathBuf, DiskFile>,
) -> Result<BTreeSet<PathBuf>, AcpError> {
    let mut changed = BTreeSet::new();
    for path in paths {
        let expected = match saved.get(path) {
            Some(DiskFile::Mounted(file)) => Some(file),
            Some(DiskFile::Missing) | None => None,
            _ => {
                return Err(AcpError::Git(
                    "A scoped virtual checkout changed its backing type.".into(),
                ));
            }
        };
        if !overlay::FileSnapshot::matches(expected, workspace, &overlay::relative(path)?).await? {
            changed.insert(path.clone());
        }
    }
    Ok(changed)
}

async fn restore_mounted_files(
    workspace: &mh_vfs::VirtualWorkspace,
    paths: &BTreeSet<PathBuf>,
    saved: &BTreeMap<PathBuf, DiskFile>,
) -> Result<(), AcpError> {
    for path in paths
        .iter()
        .rev()
        .filter(|path| !saved.get(*path).is_some_and(DiskFile::is_present))
    {
        overlay::remove_new(workspace, &overlay::relative(path)?).await?;
    }
    for path in paths
        .iter()
        .filter(|path| saved.get(*path).is_some_and(DiskFile::is_present))
    {
        let path_in_mount = overlay::relative(path)?;
        match saved.get(path) {
            Some(DiskFile::Mounted(file)) => file.restore(workspace, &path_in_mount).await?,
            _ => {
                return Err(AcpError::Git(
                    "A scoped virtual checkout changed its backing type.".into(),
                ));
            }
        }
    }
    Ok(())
}

pub async fn revert_out_of_scope(
    cwd: &Path,
    baseline: &ScopedWorkspaceBaseline,
    scope: &EffectiveAccessScope,
    merge_target: Option<(&str, &str)>,
) -> Result<Vec<PathBuf>, AcpError> {
    super::verify_managed_head_if_owned(cwd).await?;
    let ScopedWorkspaceBaseline {
        git,
        remote,
        scratch_root,
        snapshot,
    } = baseline;
    let disk = &snapshot.files;
    let to_validate = Arc::clone(snapshot);
    tokio::task::spawn_blocking(move || {
        to_validate
            .files
            .values()
            .try_for_each(DiskFile::validate_backup)
    })
    .await
    .map_err(io::Error::other)??;
    let denied = |path: &PathBuf| scope.allows_write(path).is_err();
    let reserved = private_relative(cwd, scratch_root);
    let Some(git) = git else {
        let cwd = cwd.to_path_buf();
        let scope = scope.clone();
        let snapshot = Arc::clone(snapshot);
        return tokio::task::spawn_blocking(move || {
            let mut paths = BTreeSet::new();
            folder_paths(&cwd, Path::new(""), reserved.as_deref(), &mut paths)?;
            paths.retain(|path| scope.allows_write(path).is_err());
            let observed = paths.clone();
            let disk = &snapshot.files;
            paths.extend(disk.keys().cloned());
            let changed = differing_disk(&cwd, &paths, disk, &observed)?;
            let restored = restore_saved(&cwd, &changed.paths, disk, &changed.recase)?;
            Ok(restored.into_iter().collect())
        })
        .await
        .map_err(io::Error::other)?;
    };
    if *remote {
        let paths = overlay_paths(cwd)
            .into_iter()
            .filter(denied)
            .collect::<BTreeSet<_>>();
        return revert_overlay(cwd, disk, paths).await;
    }

    let head = current_head(cwd).await?;
    let head_tree = head.as_deref().unwrap_or(&git.tree);
    let mut observed = git_status(cwd, reserved.as_deref(), false).await?;
    observed.extend(overlay_paths(cwd));
    observed.extend(ignored_paths(cwd, reserved.as_deref()).await?);
    if let Some(reserved) = &reserved {
        observed.retain(|path| !path.starts_with(reserved));
    }
    let mut status = observed
        .iter()
        .filter(|path| denied(path))
        .cloned()
        .collect::<BTreeSet<_>>();
    let committed_paths = if head == git.head {
        BTreeSet::new()
    } else {
        changed_paths(cwd, &git.tree, head_tree).await?
    };
    let mut committed = committed_paths
        .iter()
        .filter(|path| denied(path))
        .cloned()
        .collect::<BTreeSet<_>>();
    let merge_parent = if let (Some((recorded, branch)), Some(previous), Some(head)) =
        (merge_target, git.head.as_deref(), head.as_deref())
        && head != previous
        && let Some((first, incoming)) =
            resolution_parents(cwd, previous, head, recorded, branch, scope).await?
    {
        let ancestor = git_value(cwd, &["merge-base", previous, &incoming]).await?;
        let inherited = changed_paths(cwd, &ancestor, &incoming)
            .await?
            .into_iter()
            .filter(denied)
            .collect::<BTreeSet<_>>();
        committed.extend(inherited.iter().cloned());
        Some((first, incoming, inherited))
    } else {
        None
    };
    let mut candidates: BTreeSet<_> = status.union(&committed).cloned().collect();
    candidates.extend(disk.keys().cloned());
    if candidates.is_empty() {
        return Ok(Vec::new());
    }

    let mut expected = git_entries(cwd, Some(&git.tree), &candidates, None).await?;
    if let Some((_, incoming, inherited)) = &merge_parent {
        let upstream = git_entries(cwd, Some(incoming), inherited, None).await?;
        for path in inherited {
            expected.remove(path);
        }
        expected.extend(upstream);
    }
    let saved_leaves = disk
        .iter()
        .filter(|(_, file)| file.is_leaf())
        .map(|(path, _)| path);
    let worktree_layout = FileLayout::new(
        saved_leaves
            .clone()
            .chain(expected.keys().filter(|path| !disk.contains_key(*path))),
    );
    committed.extend(
        committed_paths
            .into_iter()
            .filter(|path| worktree_layout.conflicts(path)),
    );
    status.extend(
        observed
            .iter()
            .filter(|path| worktree_layout.conflicts(path))
            .cloned(),
    );
    let committed_now = git_entries(cwd, Some(head_tree), &committed, None).await?;
    committed.retain(|path| expected.get(path) != committed_now.get(path));

    let mut index_expected = expected.clone();
    for path in disk.keys() {
        index_expected.remove(path);
    }
    index_expected.extend(
        git.index
            .iter()
            .filter(|(path, _)| disk.contains_key(*path) || worktree_layout.conflicts(path))
            .map(|(path, entries)| (path.clone(), entries.clone())),
    );
    let index_layout = FileLayout::new(index_expected.keys().chain(saved_leaves));
    let index_now = git_entries(cwd, None, &candidates, Some(&index_layout)).await?;
    let index_changed = candidates
        .iter()
        .chain(index_now.keys())
        .chain(index_expected.keys())
        .filter(|&path| index_expected.get(path) != index_now.get(path))
        .cloned()
        .collect::<BTreeSet<_>>();
    let dirty_before = disk.keys().cloned().collect::<BTreeSet<_>>();
    let mounted = crate::virtual_worktrees::workspace(cwd);
    let restore_disk = if let Some(workspace) = &mounted {
        DiskChanges {
            paths: differing_mounted_files(workspace, &dirty_before, disk).await?,
            recase: BTreeSet::new(),
        }
    } else {
        let cwd = cwd.to_path_buf();
        let snapshot = Arc::clone(snapshot);
        let selected = dirty_before.clone();
        tokio::task::spawn_blocking(move || {
            differing_disk(&cwd, &selected, &snapshot.files, &observed)
        })
        .await
        .map_err(io::Error::other)??
    };
    let mut blocked = &(&committed | &index_changed) | &restore_disk.paths;
    blocked.extend(status.difference(&dirty_before).cloned());
    if blocked.is_empty() {
        return Ok(Vec::new());
    }

    if !committed.is_empty()
        && let Some(head) = &head
    {
        match (&merge_parent, git.head.as_deref()) {
            (Some((first, incoming, _)), _) => {
                let repair = index_info(head.len(), &committed, &expected);
                repair_merge(cwd, scratch_root, first, head, incoming, &repair).await?;
            }
            (_, Some(previous)) => git_change(cwd, &["update-ref", "HEAD", previous, head]).await?,
            _ => git_change(cwd, &["update-ref", "-d", "HEAD", head]).await?,
        }
    }

    // Restore only the protected index entries. Pre-turn unstaged contents are
    // stored independently so an already staged edit remains staged verbatim.
    if !index_changed.is_empty() {
        let oid_len = head
            .as_ref()
            .or(git.head.as_ref())
            .map_or(git.tree.len(), String::len);
        update_index(
            cwd,
            None,
            &index_info(oid_len, &index_changed, &index_expected),
        )
        .await?;
    }
    let remove = blocked
        .iter()
        .rev()
        .filter(|path| !expected.contains_key(*path) && !dirty_before.contains(*path))
        .cloned()
        .collect::<Vec<_>>();
    if let Some(workspace) = &mounted {
        for path in &remove {
            overlay::remove_new(workspace, &overlay::relative(path)?).await?;
        }
    } else if !remove.is_empty() {
        let cwd = cwd.to_path_buf();
        tokio::task::spawn_blocking(move || {
            for path in remove {
                remove_new(&cwd, &path)?;
            }
            Ok::<_, io::Error>(())
        })
        .await
        .map_err(io::Error::other)??;
    }
    for path in blocked
        .difference(&dirty_before)
        .filter(|&path| expected.contains_key(path))
    {
        let directory = expected
            .get(path)
            .is_some_and(|records| records.iter().any(|record| record.starts_with(b"160000 ")));
        if let Some(workspace) = &mounted {
            overlay::prepare_git_restore(workspace, &overlay::relative(path)?, directory).await?;
        } else {
            let cwd = cwd.to_path_buf();
            let relative = path.clone();
            tokio::task::spawn_blocking(move || prepare_git_restore(&cwd, &relative, directory))
                .await
                .map_err(io::Error::other)??;
        }
        let source: &str = match &merge_parent {
            Some((_, incoming, inherited)) if inherited.contains(path) => incoming,
            _ => &git.tree,
        };
        let output = workspace_git(
            cwd,
            &[
                "--literal-pathspecs",
                "restore",
                "--worktree",
                "--source",
                source,
                "--",
            ],
        )
        .arg(path)
        .output()
        .await?;
        checked(output)?;
    }
    if let Some(workspace) = &mounted {
        restore_mounted_files(workspace, &restore_disk.paths, disk).await?;
    } else {
        let cwd = cwd.to_path_buf();
        let snapshot = Arc::clone(snapshot);
        tokio::task::spawn_blocking(move || {
            restore_saved(
                &cwd,
                &restore_disk.paths,
                &snapshot.files,
                &restore_disk.recase,
            )
        })
        .await
        .map_err(io::Error::other)??;
    }
    Ok(blocked.into_iter().collect())
}

pub async fn revert_out_of_scope_in_view(
    cwd: &Path,
    baseline: &ScopedWorkspaceBaseline,
    scope: &EffectiveAccessScope,
    merge_target: Option<(&str, &str)>,
    git_environment: &[(std::ffi::OsString, std::ffi::OsString)],
) -> Result<Vec<PathBuf>, AcpError> {
    super::WORKER_GIT_VIEW
        .scope(
            (cwd.to_owned(), git_environment.to_vec()),
            revert_out_of_scope(cwd, baseline, scope, merge_target),
        )
        .await
}

async fn revert_overlay(
    cwd: &Path,
    disk: &BTreeMap<PathBuf, DiskFile>,
    paths: BTreeSet<PathBuf>,
) -> Result<Vec<PathBuf>, AcpError> {
    let Some(workspace) = crate::virtual_worktrees::workspace(cwd) else {
        return Err(AcpError::Git(
            "The SSH workspace mount is unavailable.".into(),
        ));
    };
    let initial = disk.keys().cloned().collect::<BTreeSet<_>>();
    let new = paths.difference(&initial).cloned().collect::<BTreeSet<_>>();
    let restored = differing_mounted_files(&workspace, &initial, disk).await?;
    let discard = new
        .iter()
        .map(|path| overlay::relative(path))
        .collect::<Result<Vec<_>, _>>()?;
    workspace
        .discard_changes(&discard)
        .await
        .map_err(crate::virtual_worktrees::vfs_error)?;
    restore_mounted_files(&workspace, &restored, disk).await?;
    Ok(new.union(&restored).cloned().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn capture(
        cwd: &Path,
        scope: &EffectiveAccessScope,
    ) -> (tempfile::TempDir, ScopedWorkspaceBaseline) {
        let data = tempfile::tempdir().unwrap();
        let scratch = data.path().join("data/tmp");
        let snapshot = capture_scoped_workspace(cwd, scope, &scratch)
            .await
            .unwrap();
        (data, snapshot)
    }

    fn scope() -> EffectiveAccessScope {
        EffectiveAccessScope::resolve(
            &mh_core::AccessScopeSpec {
                writable_paths: vec!["allowed.txt".into()],
                ..Default::default()
            },
            &mh_core::AccessScopeSpec::default(),
        )
        .unwrap()
    }

    async fn commit(root: &Path, summary: &str) {
        git_change(root, &["add", "-A"]).await.unwrap();
        let (ok, _, error) = run_git_with_author(root, &["commit", "-m", summary])
            .await
            .unwrap();
        assert!(ok, "{error}");
    }

    #[tokio::test]
    async fn protects_ignored_files_without_snapshotting_server_data_or_marking_git_dirty() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        fs::write(
            root.join(".gitignore"),
            ".env*\ncache/\nserver-data/\n.meta-harness/\n",
        )
        .unwrap();
        super::super::init_git_repo(&root).await.unwrap();
        fs::write(root.join(".env"), "existing settings").unwrap();
        fs::create_dir(root.join("cache")).unwrap();
        fs::write(root.join("cache/local.txt"), "existing build").unwrap();
        fs::create_dir_all(root.join(".meta-harness/worktrees")).unwrap();
        fs::write(
            root.join(".meta-harness/worktrees/managed"),
            "workspace metadata",
        )
        .unwrap();
        fs::create_dir(root.join("server-data")).unwrap();
        fs::write(root.join("server-data/key"), "server state").unwrap();
        let scope = scope();
        let scratch = root.join("server-data/tmp");
        let before = capture_scoped_workspace(&root, &scope, &scratch)
            .await
            .unwrap();
        assert!(!before.initially_dirty());
        assert_eq!(
            before.snapshot.files.keys().cloned().collect::<Vec<_>>(),
            [".env", "cache/local.txt"].map(PathBuf::from)
        );
        assert_eq!(
            before.snapshot._backup.as_ref().unwrap().path().parent(),
            Some(scratch.as_path())
        );

        fs::write(root.join(".env"), "turn change").unwrap();
        fs::remove_file(root.join("cache/local.txt")).unwrap();
        fs::write(root.join(".env.new"), "new ignored file").unwrap();
        assert_eq!(
            revert_out_of_scope(&root, &before, &scope, None)
                .await
                .unwrap(),
            [".env", ".env.new", "cache/local.txt"].map(PathBuf::from)
        );
        assert_eq!(fs::read(root.join(".env")).unwrap(), b"existing settings");
        assert_eq!(
            fs::read(root.join("cache/local.txt")).unwrap(),
            b"existing build"
        );
        assert!(!root.join(".env.new").exists());
        assert_eq!(
            fs::read(root.join("server-data/key")).unwrap(),
            b"server state"
        );
        assert_eq!(
            fs::read(root.join(".meta-harness/worktrees/managed")).unwrap(),
            b"workspace metadata"
        );
    }

    #[tokio::test]
    async fn restores_both_git_path_collisions_without_touching_another_repository() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        fs::write(root.join(".gitignore"), "other-repo/\n").unwrap();
        fs::write(root.join("leaf.txt"), "tracked leaf").unwrap();
        fs::create_dir(root.join("folder")).unwrap();
        fs::write(root.join("folder/keep.txt"), "tracked child").unwrap();
        super::super::init_git_repo(&root).await.unwrap();
        fs::create_dir(root.join("other-repo")).unwrap();
        fs::write(root.join("other-repo/keep.txt"), "unrelated work").unwrap();
        super::super::init_git_repo(&root.join("other-repo"))
            .await
            .unwrap();

        let scope = EffectiveAccessScope::resolve(
            &Default::default(),
            &mh_core::AccessScopeSpec {
                read_only_paths: vec!["leaf.txt".into(), "folder/keep.txt".into()],
                ..Default::default()
            },
        )
        .unwrap();
        let (_data, before) = capture(&root, &scope).await;
        fs::remove_file(root.join("leaf.txt")).unwrap();
        fs::create_dir_all(root.join("leaf.txt/nested/.git/objects")).unwrap();
        fs::create_dir_all(root.join("leaf.txt/nested/empty")).unwrap();
        fs::write(
            root.join("leaf.txt/nested/.git/HEAD"),
            "new nested metadata",
        )
        .unwrap();
        fs::write(root.join("leaf.txt/new.txt"), "replacement").unwrap();
        fs::remove_file(root.join("folder/keep.txt")).unwrap();
        fs::remove_dir(root.join("folder")).unwrap();
        fs::write(root.join("folder"), "blocking file").unwrap();
        git_change(&root, &["add", "-A", "--", "leaf.txt", "folder"])
            .await
            .unwrap();

        let repaired = revert_out_of_scope(&root, &before, &scope, None)
            .await
            .unwrap();
        assert!(repaired.contains(&PathBuf::from("leaf.txt")));
        assert!(repaired.contains(&PathBuf::from("folder/keep.txt")));
        assert!(git_status(&root, None, false).await.unwrap().is_empty());
        assert_eq!(fs::read(root.join("leaf.txt")).unwrap(), b"tracked leaf");
        assert_eq!(
            fs::read(root.join("folder/keep.txt")).unwrap(),
            b"tracked child"
        );
        assert_eq!(
            fs::read(root.join("other-repo/keep.txt")).unwrap(),
            b"unrelated work"
        );
        assert!(root.join("other-repo/.git/HEAD").exists());
    }

    #[tokio::test]
    async fn a_substituted_saved_file_is_rejected_before_any_workspace_changes() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        fs::write(root.join("blocked.txt"), "before turn").unwrap();
        let scope = scope();
        let (_data, baseline) = capture(&root, &scope).await;
        let Some(DiskFile::Regular(saved, _)) =
            baseline.snapshot.files.get(Path::new("blocked.txt"))
        else {
            panic!("the protected file was not backed up");
        };
        fs::remove_file(saved).unwrap();
        let outside = tempfile::tempdir().unwrap();
        let outside_path = outside.path().join("external");
        fs::write(&outside_path, "outside").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside_path, saved).unwrap();
        #[cfg(windows)]
        junction::create(outside.path(), saved).unwrap();
        fs::write(root.join("blocked.txt"), "new turn contents").unwrap();
        fs::write(root.join("new.txt"), "also touched").unwrap();
        assert!(
            revert_out_of_scope(&root, &baseline, &scope, None)
                .await
                .is_err()
        );
        assert_eq!(
            fs::read(root.join("blocked.txt")).unwrap(),
            b"new turn contents"
        );
        assert_eq!(fs::read(root.join("new.txt")).unwrap(), b"also touched");
        assert_eq!(fs::read(&outside_path).unwrap(), b"outside");
        #[cfg(windows)]
        junction::delete(saved).unwrap();
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn restores_the_exact_name_of_a_case_only_untracked_rename() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        super::super::init_git_repo(&root).await.unwrap();
        fs::write(root.join("Draft.txt"), "user text").unwrap();
        fs::create_dir(root.join("DraftDir")).unwrap();
        fs::write(root.join("DraftDir/child.txt"), "directory contents").unwrap();
        let scope = scope();
        let (_data, baseline) = capture(&root, &scope).await;
        fs::rename(root.join("Draft.txt"), root.join("case-intermediate")).unwrap();
        fs::rename(root.join("case-intermediate"), root.join("draft.txt")).unwrap();
        fs::rename(root.join("DraftDir"), root.join("case-intermediate")).unwrap();
        fs::rename(root.join("case-intermediate"), root.join("draftdir")).unwrap();
        let blocked = revert_out_of_scope(&root, &baseline, &scope, None)
            .await
            .unwrap();
        assert_eq!(
            blocked,
            [
                "Draft.txt",
                "DraftDir/child.txt",
                "draft.txt",
                "draftdir/child.txt"
            ]
            .map(PathBuf::from)
        );
        let names = scoped_file::read_dir_names(&root).unwrap();
        assert!(names.iter().any(|name| name == "Draft.txt"));
        assert!(!names.iter().any(|name| name == "draft.txt"));
        assert!(names.iter().any(|name| name == "DraftDir"));
        assert!(!names.iter().any(|name| name == "draftdir"));
        assert_eq!(fs::read(root.join("Draft.txt")).unwrap(), b"user text");
        assert_eq!(
            fs::read(root.join("DraftDir/child.txt")).unwrap(),
            b"directory contents"
        );
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn skips_junctions_and_can_remove_a_new_readonly_file() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("external.txt"), "pre-turn outside").unwrap();
        junction::create(outside.path(), root.join("junction")).unwrap();
        let scope = scope();
        let (_data, baseline) = capture(&root, &scope).await;
        assert!(baseline.snapshot.files.is_empty());

        let denied = root.join("new-readonly");
        fs::write(&denied, "new blocked file").unwrap();
        let mut mode = fs::metadata(&denied).unwrap().permissions();
        mode.set_readonly(true);
        fs::set_permissions(&denied, mode).unwrap();
        fs::write(outside.path().join("external.txt"), "after turn outside").unwrap();
        assert_eq!(
            revert_out_of_scope(&root, &baseline, &scope, None)
                .await
                .unwrap(),
            [PathBuf::from("new-readonly")]
        );
        assert!(!denied.exists());
        assert_eq!(
            fs::read(outside.path().join("external.txt")).unwrap(),
            b"after turn outside"
        );
        assert!(junction::exists(root.join("junction")).unwrap());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    async fn real_mount_preserves_staged_unstaged_and_untracked_work_then_discards_clean_backing() {
        use super::super::{
            WorkspaceBackend, create_integration_with_backend, discard_new_integration_worktree,
        };
        use crate::virtual_worktrees::{VfsWorktreeOptions, probe_vfs_driver, workspace};
        if !probe_vfs_driver().available_for_test().unwrap() {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let temp_root = dunce::canonicalize(temp.path()).unwrap();
        let root = temp_root.join("repo");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("tracked.txt"), "original").unwrap();
        fs::write(root.join(".gitignore"), ".env\n").unwrap();
        super::super::init_git_repo(&root).await.unwrap();
        let options = VfsWorktreeOptions {
            data_dir: temp_root.join("data"),
            self_exe: which::which("git").unwrap(),
            monitor_url: "http://127.0.0.1:1".into(),
            secret: "fixture".into(),
            seed_dirs: Vec::new(),
        };
        let checkout = create_integration_with_backend(
            &root,
            "mounted-scope",
            WorkspaceBackend::Vfs(&options),
        )
        .await
        .unwrap();
        let cwd = &checkout.path;
        let view = workspace(cwd).unwrap();
        let tracked = overlay::relative(Path::new("tracked.txt")).unwrap();
        let untracked = overlay::relative(Path::new("untracked.txt")).unwrap();
        let added = overlay::relative(Path::new("added.txt")).unwrap();
        let ignored = overlay::relative(Path::new(".env")).unwrap();
        let large = vec![0x42; 2 * 1024 * 1024 + 1];
        assert_eq!(
            tokio::fs::read(cwd.join("tracked.txt")).await.unwrap(),
            b"original"
        );
        view.replace_file(&tracked, b"staged").await.unwrap();
        git_change(cwd, &["add", "tracked.txt"]).await.unwrap();
        view.replace_file(&tracked, b"unstaged").await.unwrap();
        view.create(&untracked, mh_vfs::EntryKind::File, 0o644, b"user")
            .await
            .unwrap();
        view.replace_file(&ignored, &large).await.unwrap();
        let scope = scope();
        let (_data, snapshot) = capture(cwd, &scope).await;

        view.replace_file(&tracked, b"turn change").await.unwrap();
        git_change(cwd, &["add", "tracked.txt"]).await.unwrap();
        view.remove(&untracked, false).await.unwrap();
        for name in [
            "untracked.txt",
            "untracked.txt/empty",
            "untracked.txt/empty/.git",
        ] {
            view.create(
                &overlay::relative(Path::new(name)).unwrap(),
                mh_vfs::EntryKind::Directory,
                0o755,
                &[],
            )
            .await
            .unwrap();
        }
        view.create(
            &overlay::relative(Path::new("untracked.txt/empty/.git/HEAD")).unwrap(),
            mh_vfs::EntryKind::File,
            0o644,
            b"replacement",
        )
        .await
        .unwrap();
        view.replace_file(&ignored, b"turn edit to ignored")
            .await
            .unwrap();
        view.create(&added, mh_vfs::EntryKind::File, 0o644, b"new blocked file")
            .await
            .unwrap();
        let blocked = revert_out_of_scope(cwd, &snapshot, &scope, None)
            .await
            .unwrap();
        for name in ["added.txt", "tracked.txt", "untracked.txt", ".env"] {
            assert!(blocked.contains(&PathBuf::from(name)));
        }
        assert_eq!(
            git_value(cwd, &["show", ":tracked.txt", "--"])
                .await
                .unwrap(),
            "staged"
        );
        assert_eq!(
            tokio::fs::read(cwd.join("tracked.txt")).await.unwrap(),
            b"unstaged"
        );
        assert_eq!(
            tokio::fs::read(cwd.join("untracked.txt")).await.unwrap(),
            b"user"
        );
        assert_eq!(tokio::fs::read(cwd.join(".env")).await.unwrap(), large);
        assert!(
            discard_new_integration_worktree(&root, &checkout)
                .await
                .is_err()
        );
        assert!(workspace(cwd).is_some());

        view.discard_changes(&[tracked, untracked, ignored])
            .await
            .unwrap();
        git_change(cwd, &["reset", "--quiet", "HEAD"])
            .await
            .unwrap();
        discard_new_integration_worktree(&root, &checkout)
            .await
            .unwrap();
        assert!(!cwd.exists());
        assert!(!cwd.parent().unwrap().exists());
        assert_eq!(
            tokio::fs::read(root.join("tracked.txt")).await.unwrap(),
            b"original"
        );
    }

    #[tokio::test]
    async fn restores_exact_dirty_index_and_working_files() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        fs::write(root.join("tracked.txt"), "head").unwrap();
        fs::write(root.join("allowed.txt"), "head").unwrap();
        fs::write(root.join("untouched.txt"), "head").unwrap();
        super::super::init_git_repo(&root).await.unwrap();
        let head = git_value(&root, &["rev-parse", "HEAD"]).await.unwrap();

        fs::write(root.join("tracked.txt"), "staged").unwrap();
        git_change(&root, &["add", "tracked.txt"]).await.unwrap();
        fs::write(root.join("tracked.txt"), "unstaged").unwrap();
        fs::write(root.join("untracked.txt"), "untracked").unwrap();
        fs::write(root.join("untouched.txt"), "untouched existing edit").unwrap();
        let scope = scope();
        let (_data, baseline) = capture(&root, &scope).await;
        assert!(baseline.initially_dirty());

        fs::write(root.join("tracked.txt"), "turn edit").unwrap();
        fs::write(root.join("new.txt"), "new").unwrap();
        fs::write(root.join("allowed.txt"), "allowed edit").unwrap();
        fs::remove_file(root.join("untracked.txt")).unwrap();
        git_change(&root, &["add", "tracked.txt", "new.txt", "allowed.txt"])
            .await
            .unwrap();
        let (ok, _, error) = run_git_with_author(&root, &["commit", "-m", "turn"])
            .await
            .unwrap();
        assert!(ok, "{error}");

        let blocked = revert_out_of_scope(&root, &baseline, &scope, None)
            .await
            .unwrap();
        assert_eq!(
            blocked,
            ["new.txt", "tracked.txt", "untracked.txt"].map(PathBuf::from)
        );
        assert_eq!(
            git_value(&root, &["rev-parse", "HEAD"]).await.unwrap(),
            head
        );
        assert_eq!(
            git_value(&root, &["show", ":tracked.txt"]).await.unwrap(),
            "staged"
        );
        assert_eq!(fs::read(root.join("tracked.txt")).unwrap(), b"unstaged");
        assert_eq!(fs::read(root.join("untracked.txt")).unwrap(), b"untracked");
        assert_eq!(
            fs::read(root.join("untouched.txt")).unwrap(),
            b"untouched existing edit"
        );
        assert_eq!(
            git_value(&root, &["show", ":allowed.txt"]).await.unwrap(),
            "allowed edit"
        );
        assert!(!root.join("new.txt").exists());
        assert_eq!(
            git_value(&root, &["ls-files", "--", "new.txt", "untracked.txt"])
                .await
                .unwrap(),
            ""
        );
        assert!(
            revert_out_of_scope(&root, &baseline, &scope, None)
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn guards_shared_folder_without_git() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        for name in ["replace.txt", "delete.txt", "keep.txt"] {
            fs::write(root.join(name), name).unwrap();
        }
        let scope = scope();
        let (_data, baseline) = capture(&root, &scope).await;
        fs::write(root.join("replace.txt"), "modified").unwrap();
        fs::remove_file(root.join("delete.txt")).unwrap();
        fs::write(root.join("added.txt"), "added").unwrap();
        fs::write(root.join("allowed.txt"), "allowed").unwrap();
        let blocked = revert_out_of_scope(&root, &baseline, &scope, None)
            .await
            .unwrap();
        assert_eq!(
            blocked,
            ["added.txt", "delete.txt", "replace.txt"].map(PathBuf::from)
        );
        for name in ["replace.txt", "delete.txt", "keep.txt"] {
            assert_eq!(fs::read(root.join(name)).unwrap(), name.as_bytes());
        }
        assert!(!root.join("added.txt").exists());
        assert_eq!(fs::read(root.join("allowed.txt")).unwrap(), b"allowed");
    }

    #[tokio::test]
    async fn preserves_incoming_merge_paths_and_rejects_changes_beyond_them() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        for name in [
            "allowed.txt",
            "protected.txt",
            "removed.txt",
            "unchanged.txt",
        ] {
            fs::write(root.join(name), "base").unwrap();
        }
        super::super::init_git_repo(&root).await.unwrap();
        git_change(&root, &["branch", "executor"]).await.unwrap();
        fs::write(root.join("allowed.txt"), "integration conflict").unwrap();
        fs::write(root.join("protected.txt"), "verbatim integration").unwrap();
        fs::remove_file(root.join("removed.txt")).unwrap();
        fs::write(root.join("incoming.txt"), "new integration path").unwrap();
        commit(&root, "integration").await;
        let recorded = git_value(&root, &["rev-parse", "HEAD"]).await.unwrap();
        let integration_branch = git_value(&root, &["symbolic-ref", "HEAD"]).await.unwrap();
        fs::write(root.join("advanced.txt"), "later integration change").unwrap();
        commit(&root, "advance integration").await;
        let integration = git_value(&root, &["rev-parse", "HEAD"]).await.unwrap();
        let merge_target = Some((recorded.as_str(), integration_branch.as_str()));

        git_change(&root, &["switch", "executor"]).await.unwrap();
        fs::write(root.join("allowed.txt"), "executor conflict").unwrap();
        commit(&root, "executor").await;
        let scope = scope();
        let (_data, baseline) = capture(&root, &scope).await;
        assert!(!baseline.initially_dirty());
        fs::write(root.join("allowed.txt"), "further executor edits").unwrap();
        commit(&root, "authorized commit before resolving conflict").await;
        let executor = git_value(&root, &["rev-parse", "HEAD"]).await.unwrap();
        let (clean, _, _) = run_git_with_author(&root, &["merge", "--no-edit", &integration])
            .await
            .unwrap();
        assert!(!clean);
        fs::write(root.join("allowed.txt"), "resolved").unwrap();
        commit(&root, "resolve conflict").await;
        let merge = git_value(&root, &["rev-parse", "HEAD"]).await.unwrap();
        assert!(
            revert_out_of_scope(&root, &baseline, &scope, merge_target)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            git_value(&root, &["rev-parse", "HEAD"]).await.unwrap(),
            merge
        );

        fs::write(root.join("protected.txt"), "base").unwrap();
        fs::write(root.join("unwanted.txt"), "outside scope").unwrap();
        fs::write(root.join("unchanged.txt"), "also outside scope").unwrap();
        commit(&root, "extra edits after resolving conflict").await;
        let blocked = revert_out_of_scope(&root, &baseline, &scope, merge_target)
            .await
            .unwrap();
        assert_eq!(
            blocked,
            ["protected.txt", "unchanged.txt", "unwanted.txt"].map(PathBuf::from)
        );
        assert_eq!(
            git_value(&root, &["show", "-s", "--format=%P", "HEAD"])
                .await
                .unwrap(),
            format!("{executor} {integration}")
        );
        assert_eq!(fs::read(root.join("allowed.txt")).unwrap(), b"resolved");
        assert_eq!(
            fs::read(root.join("protected.txt")).unwrap(),
            b"verbatim integration"
        );
        assert_eq!(fs::read(root.join("unchanged.txt")).unwrap(), b"base");
        assert_eq!(
            fs::read(root.join("incoming.txt")).unwrap(),
            b"new integration path"
        );
        assert_eq!(
            fs::read(root.join("advanced.txt")).unwrap(),
            b"later integration change"
        );
        assert!(!root.join("removed.txt").exists());
        assert!(!root.join("unwanted.txt").exists());
        assert!(git_status(&root, None, false).await.unwrap().is_empty());
    }
}

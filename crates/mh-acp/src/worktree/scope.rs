use super::{git_change, git_output, git_value, raw_git_path, run_git_with_author, workspace_git};
use crate::AcpError;
use mh_core::{EffectiveAccessScope, scoped_file};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Read},
    path::{Component, Path, PathBuf},
};

type IndexEntries = BTreeMap<PathBuf, Vec<Vec<u8>>>;

mod overlay;

enum DiskFile {
    Missing,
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
        if info.is_symlink() {
            return Ok(Self::Link(
                scoped_file::read_link(path)?,
                is_link_dir(&info),
            ));
        }
        if info.is_dir() {
            return Ok(Self::Directory);
        }
        let source = scoped_file::open_read(path)?;
        let permissions = source.metadata()?.permissions();
        let mut saved = fs::File::create_new(&backup)?;
        io::copy(&mut &source, &mut saved)?;
        Ok(Self::Regular(backup, permissions))
    }

    fn matches(&self, path: &Path) -> io::Result<bool> {
        let info = match fs::symlink_metadata(path) {
            Ok(info) => info,
            Err(error) if missing(&error) => return Ok(matches!(self, Self::Missing)),
            Err(error) => return Err(error),
        };
        match self {
            Self::Missing => Ok(false),
            Self::Directory => Ok(info.is_dir() && !info.is_symlink()),
            Self::Link(expected, directory) if info.is_symlink() => {
                Ok(*directory == is_link_dir(&info) && *expected == scoped_file::read_link(path)?)
            }
            Self::Regular(saved, permissions) if info.is_file() => {
                let current = scoped_file::open_read(path)?;
                let metadata = current.metadata()?;
                let expected = fs::File::open(saved)?;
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

    fn restore(&self, path: &Path) -> io::Result<()> {
        remove_leaf(path)?;
        match self {
            Self::Missing => Ok(()),
            Self::Directory => scoped_file::create_dir_all(path),
            Self::Link(target, directory) => {
                #[cfg(unix)]
                {
                    let _ = directory;
                    scoped_file::symlink(target, path)
                }
                #[cfg(windows)]
                {
                    scoped_file::symlink(target, path, *directory)
                }
            }
            Self::Regular(saved, permissions) => {
                let mut dest = scoped_file::create_new(path)?;
                io::copy(&mut fs::File::open(saved)?, &mut dest)?;
                dest.set_permissions(permissions.clone())
            }
            Self::Mounted(_) => Err(io::ErrorKind::InvalidInput.into()),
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
    return std::os::windows::fs::FileTypeExt::is_symlink_dir(&info.file_type());
    #[cfg(not(windows))]
    {
        let _ = info;
        false
    }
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
        Ok(_) => scoped_file::remove_file(path),
        Err(error) if missing(&error) => Ok(()),
        Err(error) => Err(error),
    }
}

fn project_content(path: &Path) -> bool {
    path.components().all(|part| {
        matches!(part, Component::Normal(name)
            if !name.eq_ignore_ascii_case(".git") && !name.eq_ignore_ascii_case(".meta-harness"))
    })
}

fn folder_paths(root: &Path, path: &Path, paths: &mut BTreeSet<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(root.join(path))? {
        let entry = entry?;
        let relative = path.join(entry.file_name());
        if !project_content(&relative) {
            continue;
        }
        if entry.file_type()?.is_dir() && !is_link_dir(&entry.metadata()?) {
            folder_paths(root, &relative, paths)?;
        } else {
            paths.insert(relative);
        }
    }
    Ok(())
}

struct GitScope {
    head: Option<String>,
    tree: String,
    dirty: bool,
    index: IndexEntries,
}

/// The pre-turn index and working contents of paths outside the effective scope.
pub struct ScopedWorkspaceBaseline {
    git: Option<GitScope>,
    remote: bool,
    disk: std::sync::Arc<BTreeMap<PathBuf, DiskFile>>,
    _backup: Option<tempfile::TempDir>,
}

impl ScopedWorkspaceBaseline {
    pub fn initially_dirty(&self) -> bool {
        self.git.as_ref().is_some_and(|git| git.dirty)
    }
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

async fn git_status(cwd: &Path) -> Result<BTreeSet<PathBuf>, AcpError> {
    let status = checked(
        git_output(
            cwd,
            &[
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=all",
                "--no-renames",
            ],
        )
        .await?,
    )?;
    records(&status)
        .map(|entry| raw_git_path(entry.get(3..).ok_or_else(invalid_record)?))
        .filter(|path| path.as_ref().map_or(true, |path| project_content(path)))
        .collect()
}

fn invalid_record() -> AcpError {
    AcpError::Git("Git returned an invalid workspace record.".into())
}

async fn git_entries(
    cwd: &Path,
    tree: Option<&str>,
    paths: &BTreeSet<PathBuf>,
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
        if !paths.contains(&path) {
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
) -> Result<ScopedWorkspaceBaseline, AcpError> {
    let remote = crate::ssh_worktrees::lookup(cwd).is_some();
    let mut paths = overlay_paths(cwd);
    let git = if remote || cwd.join(".git").try_exists()? {
        paths.extend(git_status(cwd).await?);
        let head = current_head(cwd).await?;
        let tree = match &head {
            Some(head) => head.clone(),
            None => git_value(cwd, &["hash-object", "-w", "-t", "tree", "--stdin"]).await?,
        };
        let dirty = !paths.is_empty();
        paths.retain(|path| scope.allows_write(path).is_err());
        let index = git_entries(cwd, None, &paths).await?;
        Some(GitScope {
            head,
            tree,
            dirty,
            index,
        })
    } else {
        None
    };
    let cwd = cwd.to_path_buf();
    let mounted = crate::virtual_worktrees::workspace(&cwd);
    let runtime = tokio::runtime::Handle::current();
    let scope = scope.clone();
    let folder = git.is_none();
    let (backup, disk) = tokio::task::spawn_blocking(move || {
        if folder {
            folder_paths(&cwd, Path::new(""), &mut paths)?;
            paths.retain(|path| scope.allows_write(path).is_err());
        }
        if paths.is_empty() {
            return Ok::<_, AcpError>((None, BTreeMap::new()));
        }
        let backup = tempfile::tempdir()?;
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
        Ok((Some(backup), files))
    })
    .await
    .map_err(io::Error::other)??;
    Ok(ScopedWorkspaceBaseline {
        git,
        remote,
        disk: std::sync::Arc::new(disk),
        _backup: backup,
    })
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
    previous: &str,
    head: &str,
    incoming: &str,
    repair: &[u8],
) -> Result<(), AcpError> {
    // Prepare the corrected merge using a private index. Keep both branches in its
    // parents while leaving unrelated staged and unstaged work in the live index.
    let scratch = tempfile::tempdir()?;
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

fn differing_disk(
    cwd: &Path,
    paths: &BTreeSet<PathBuf>,
    saved: &BTreeMap<PathBuf, DiskFile>,
) -> Result<BTreeSet<PathBuf>, AcpError> {
    let mut changed = BTreeSet::new();
    for path in paths {
        if !saved
            .get(path)
            .unwrap_or(&DiskFile::Missing)
            .matches(&cwd.join(path))?
        {
            changed.insert(path.clone());
        }
    }
    Ok(changed)
}

fn restore_saved(
    cwd: &Path,
    paths: &BTreeSet<PathBuf>,
    saved: &BTreeMap<PathBuf, DiskFile>,
) -> Result<(), AcpError> {
    // Remove new descendants before restoring any file that they replaced.
    for path in paths.iter().rev().filter(|path| !saved.contains_key(*path)) {
        remove_leaf(&cwd.join(path))?;
    }
    for path in paths {
        if let Some(file) = saved.get(path) {
            file.restore(&cwd.join(path))?;
        }
    }
    Ok(())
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
    for path in paths {
        let path_in_mount = overlay::relative(path)?;
        match saved.get(path) {
            Some(DiskFile::Mounted(file)) => file.restore(workspace, &path_in_mount).await?,
            Some(DiskFile::Missing) | None => overlay::remove(workspace, &path_in_mount).await?,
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
    let ScopedWorkspaceBaseline {
        git, remote, disk, ..
    } = baseline;
    let denied = |path: &PathBuf| scope.allows_write(path).is_err();
    let Some(git) = git else {
        let cwd = cwd.to_path_buf();
        let scope = scope.clone();
        let disk = std::sync::Arc::clone(disk);
        return tokio::task::spawn_blocking(move || {
            let mut paths = BTreeSet::new();
            folder_paths(&cwd, Path::new(""), &mut paths)?;
            paths.retain(|path| scope.allows_write(path).is_err());
            paths.extend(disk.keys().cloned());
            let changed = differing_disk(&cwd, &paths, &disk)?;
            restore_saved(&cwd, &changed, &disk)?;
            Ok(changed.into_iter().collect())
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
    let mut status = git_status(cwd).await?;
    status.extend(overlay_paths(cwd));
    status.retain(denied);
    let mut committed = if head == git.head {
        BTreeSet::new()
    } else {
        changed_paths(cwd, &git.tree, head_tree)
            .await?
            .into_iter()
            .filter(denied)
            .collect()
    };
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

    let mut expected = git_entries(cwd, Some(&git.tree), &candidates).await?;
    if let Some((_, incoming, inherited)) = &merge_parent {
        let upstream = git_entries(cwd, Some(incoming), inherited).await?;
        for path in inherited {
            expected.remove(path);
        }
        expected.extend(upstream);
    }
    let committed_now = git_entries(cwd, Some(head_tree), &committed).await?;
    committed.retain(|path| expected.get(path) != committed_now.get(path));

    let mut index_expected = expected.clone();
    for path in disk.keys() {
        index_expected.remove(path);
    }
    index_expected.extend(git.index.clone());
    let index_now = git_entries(cwd, None, &candidates).await?;
    let index_changed = candidates
        .iter()
        .filter(|&path| index_expected.get(path) != index_now.get(path))
        .cloned()
        .collect::<BTreeSet<_>>();
    let dirty_before = disk.keys().cloned().collect::<BTreeSet<_>>();
    let mounted = crate::virtual_worktrees::workspace(cwd);
    let restore_disk = if let Some(workspace) = &mounted {
        differing_mounted_files(workspace, &dirty_before, disk).await?
    } else {
        differing_disk(cwd, &dirty_before, disk)?
    };
    let mut blocked = &(&committed | &index_changed) | &restore_disk;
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
                repair_merge(cwd, first, head, incoming, &repair).await?;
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
    for path in blocked
        .iter()
        .rev()
        .filter(|path| !dirty_before.contains(*path))
    {
        if !expected.contains_key(path) {
            if let Some(workspace) = &mounted {
                overlay::remove(workspace, &overlay::relative(path)?).await?;
            } else {
                remove_leaf(&cwd.join(path))?;
            }
        }
    }
    for path in blocked
        .difference(&dirty_before)
        .filter(|&path| expected.contains_key(path))
    {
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
        restore_mounted_files(workspace, &restore_disk, disk).await?;
    } else {
        restore_saved(cwd, &restore_disk, disk)?;
    }
    Ok(blocked.into_iter().collect())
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
    let discard = new
        .iter()
        .map(|path| overlay::relative(path))
        .collect::<Result<Vec<_>, _>>()?;
    workspace
        .discard_changes(&discard)
        .await
        .map_err(crate::virtual_worktrees::vfs_error)?;
    let restored = differing_mounted_files(&workspace, &initial, disk).await?;
    restore_mounted_files(&workspace, &restored, disk).await?;
    Ok(new.union(&restored).cloned().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    async fn real_mount_preserves_staged_unstaged_and_untracked_work_then_discards_clean_backing() {
        use super::super::{
            WorkspaceBackend, create_integration_with_backend, discard_new_integration_worktree,
        };
        use crate::virtual_worktrees::{VfsWorktreeOptions, probe_vfs_driver, workspace};
        if !probe_vfs_driver().available {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let temp_root = dunce::canonicalize(temp.path()).unwrap();
        let root = temp_root.join("repo");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("tracked.txt"), "original").unwrap();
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
        let scope = scope();
        let snapshot = capture_scoped_workspace(cwd, &scope).await.unwrap();

        view.replace_file(&tracked, b"turn change").await.unwrap();
        git_change(cwd, &["add", "tracked.txt"]).await.unwrap();
        view.remove(&untracked, false).await.unwrap();
        view.create(&added, mh_vfs::EntryKind::File, 0o644, b"new blocked file")
            .await
            .unwrap();
        let blocked = revert_out_of_scope(cwd, &snapshot, &scope, None)
            .await
            .unwrap();
        assert_eq!(
            blocked,
            ["added.txt", "tracked.txt", "untracked.txt"].map(PathBuf::from)
        );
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
        assert!(
            discard_new_integration_worktree(&root, &checkout)
                .await
                .is_err()
        );
        assert!(workspace(cwd).is_some());

        view.discard_changes(&[tracked, untracked]).await.unwrap();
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
        let baseline = capture_scoped_workspace(&root, &scope).await.unwrap();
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
        let baseline = capture_scoped_workspace(&root, &scope).await.unwrap();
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
        let baseline = capture_scoped_workspace(&root, &scope).await.unwrap();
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
        assert!(git_status(&root).await.unwrap().is_empty());
    }
}

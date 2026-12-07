use std::{
    io,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use serde::Serialize;

use super::{checkout_git, metadata::managed_root, review::git_prefix, verify_managed_checkout};
use crate::{AcpError, virtual_worktrees};
use mh_vfs::{EntryKind, RelPath};

const MAX_DIRECTORY_ENTRIES: usize = 10_000;
const MAX_WALK_ENTRIES: usize = 30_000;

#[derive(Serialize)]
pub struct WorkspaceFileEntry {
    pub name: String,
    pub path: String,
    pub kind: &'static str,
    pub size: u64,
    pub modified_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_status: Option<char>,
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && !matches!(name, "." | "..")
        && !name.eq_ignore_ascii_case(".git")
        && !name.eq_ignore_ascii_case(".meta-harness")
        && !name.contains(['\\', ':'])
        && !name.chars().any(char::is_control)
}

pub(crate) fn valid_path(path: &str) -> bool {
    path.is_empty() || path.split('/').all(valid_name)
}

fn entry(
    directory: &str,
    name: &str,
    folder: bool,
    size: u64,
    modified: Option<SystemTime>,
) -> WorkspaceFileEntry {
    WorkspaceFileEntry {
        name: name.to_owned(),
        path: if directory.is_empty() {
            name.to_owned()
        } else {
            format!("{directory}/{name}")
        },
        kind: if folder { "dir" } else { "file" },
        size,
        git_status: None,
        modified_ms: modified
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .and_then(|duration| duration.as_millis().try_into().ok()),
    }
}

pub fn workspace_directory(
    root: &Path,
    relative: &str,
) -> Result<Vec<WorkspaceFileEntry>, AcpError> {
    if !valid_path(relative) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Choose a relative workspace directory.",
        )
        .into());
    }
    let mut entries = Vec::new();
    if let Some(workspace) = virtual_worktrees::workspace(root) {
        let directory = if relative.is_empty() {
            RelPath::root()
        } else {
            RelPath::try_from(relative.to_owned()).map_err(virtual_worktrees::vfs_error)?
        };
        for path in workspace
            .readdir(&directory)
            .map_err(virtual_worktrees::vfs_error)?
            .into_iter()
            .take(MAX_DIRECTORY_ENTRIES)
        {
            if !valid_name(path.name()) {
                continue;
            }
            let info = match workspace.lookup(&path) {
                Ok(info) => info,
                Err(mh_vfs::VfsError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
                    continue;
                }
                Err(error) => return Err(virtual_worktrees::vfs_error(error)),
            };
            if matches!(info.kind, EntryKind::File | EntryKind::Directory) {
                entries.push(entry(
                    relative,
                    path.name(),
                    info.kind == EntryKind::Directory,
                    info.size,
                    Some(info.modified()),
                ));
            }
        }
    } else {
        let root = dunce::canonicalize(root)?;
        for (name, info) in
            mh_core::scoped_file::read_dir_entries(&root.join(relative), MAX_DIRECTORY_ENTRIES)?
        {
            let Some(name) = name.to_str().filter(|name| valid_name(name)) else {
                continue;
            };
            if info.is_symlink() || !(info.is_file() || info.is_dir()) {
                continue;
            }
            entries.push(entry(
                relative,
                name,
                info.is_dir(),
                info.len(),
                info.modified().ok().map(|time| time.into_std()),
            ));
        }
    }
    entries.sort_unstable_by(|left, right| {
        left.kind
            .cmp(right.kind)
            .then_with(|| left.name.cmp(&right.name))
    });
    Ok(entries)
}

pub async fn add_workspace_tree_status(
    repo: &Path,
    root: &Path,
    relative: &str,
    entries: &mut [WorkspaceFileEntry],
) -> Result<(), AcpError> {
    if entries.is_empty()
        || !valid_path(relative)
        || managed_root(root).is_none()
        || crate::ssh_worktrees::is_remote(repo)
    {
        return Ok(());
    }
    let verified = verify_managed_checkout(repo, root).await?;
    let mut args = vec![
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=normal",
        "--",
    ];
    if !relative.is_empty() {
        args.push(relative);
    }
    let mut command = checkout_git(verified.checkout(), Some(&verified), &[], &args);
    command
        .env("GIT_LITERAL_PATHSPECS", "1")
        .env("GIT_OPTIONAL_LOCKS", "0");
    let (changes, _) = git_prefix(command, 2 * 1024 * 1024).await?;
    let prefix = if relative.is_empty() {
        String::new()
    } else {
        format!("{relative}/")
    };
    let mut status = std::collections::HashMap::new();
    let mut records = changes.split_terminator('\0');
    while let Some(record) = records.next() {
        let (Some(code), Some(path)) = (record.get(..2), record.get(3..)) else {
            continue;
        };
        if code.contains(['R', 'C']) {
            records.next();
        }
        let Some(child) = path
            .strip_prefix(&prefix)
            .and_then(|tail| tail.split('/').next())
        else {
            continue;
        };
        let kind = if code == "??" {
            '?'
        } else if code.contains('D') {
            'D'
        } else if code.contains('A') {
            'A'
        } else {
            'M'
        };
        status
            .entry(child)
            .and_modify(|existing| {
                if *existing != kind {
                    *existing = 'M';
                }
            })
            .or_insert(kind);
    }
    for entry in entries {
        entry.git_status = status.get(entry.name.as_str()).copied();
    }
    Ok(())
}

pub async fn open_workspace_file(root: &Path, relative: &str) -> Result<std::fs::File, AcpError> {
    if relative.is_empty() || !valid_path(relative) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Choose a regular workspace file.",
        )
        .into());
    }
    if let Some(workspace) = virtual_worktrees::workspace(root) {
        let path = RelPath::try_from(relative.to_owned()).map_err(virtual_worktrees::vfs_error)?;
        return workspace
            .open_regular_file(&path)
            .await
            .map_err(virtual_worktrees::vfs_error);
    }
    let root = root.to_owned();
    let relative = relative.to_owned();
    Ok(tokio::task::spawn_blocking(move || {
        mh_core::scoped_file::open_read(&dunce::canonicalize(root)?.join(relative))
    })
    .await
    .map_err(io::Error::other)??)
}

pub async fn replace_workspace_file(
    root: &Path,
    relative: &str,
    content: Vec<u8>,
) -> Result<(), AcpError> {
    if relative.is_empty() || !valid_path(relative) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Choose a regular workspace file.",
        )
        .into());
    }
    if let Some(workspace) = virtual_worktrees::workspace(root) {
        let path = RelPath::try_from(relative.to_owned()).map_err(virtual_worktrees::vfs_error)?;
        workspace
            .replace_file(&path, &content)
            .await
            .map_err(virtual_worktrees::vfs_error)?;
    } else {
        let target = dunce::canonicalize(root)?.join(relative);
        tokio::task::spawn_blocking(move || {
            mh_core::scoped_file::replace_regular(&target, &content)
        })
        .await
        .map_err(io::Error::other)??;
    }
    Ok(())
}

#[derive(serde::Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case")]
pub enum WorkspaceFileOperation {
    NewFile,
    NewFolder,
    Rename { name: String },
    Delete { directory: bool },
}

pub async fn mutate_workspace_tree(
    root: &Path,
    path: &str,
    operation: WorkspaceFileOperation,
) -> Result<Option<String>, AcpError> {
    if path.is_empty() || !valid_path(path) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "Choose a workspace path.").into());
    }
    let destination = if let WorkspaceFileOperation::Rename { name } = &operation {
        if !valid_name(name) || name.contains('/') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Choose a single file or folder name.",
            )
            .into());
        }
        let renamed = match path.rsplit_once('/') {
            Some((parent, _)) => format!("{parent}/{name}"),
            None => name.clone(),
        };
        if renamed == path {
            return Ok(Some(renamed));
        }
        Some(renamed)
    } else {
        None
    };
    if let Some(workspace) = virtual_worktrees::workspace(root) {
        let rel = RelPath::try_from(path.to_owned()).map_err(virtual_worktrees::vfs_error)?;
        match operation {
            WorkspaceFileOperation::NewFile => {
                workspace
                    .create(&rel, EntryKind::File, 0o644, &[])
                    .await
                    .map_err(virtual_worktrees::vfs_error)?;
            }
            WorkspaceFileOperation::NewFolder => {
                workspace
                    .create(&rel, EntryKind::Directory, 0o755, &[])
                    .await
                    .map_err(virtual_worktrees::vfs_error)?;
            }
            WorkspaceFileOperation::Rename { .. } | WorkspaceFileOperation::Delete { .. } => {
                let info = workspace
                    .lookup(&rel)
                    .map_err(virtual_worktrees::vfs_error)?;
                if !matches!(info.kind, EntryKind::File | EntryKind::Directory) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "Choose a regular file or folder.",
                    )
                    .into());
                }
                if let Some(next) = &destination {
                    let next =
                        RelPath::try_from(next.clone()).map_err(virtual_worktrees::vfs_error)?;
                    workspace
                        .rename(&rel, &next, false)
                        .await
                        .map_err(virtual_worktrees::vfs_error)?;
                } else if let WorkspaceFileOperation::Delete { directory } = operation {
                    workspace
                        .remove(&rel, directory)
                        .await
                        .map_err(virtual_worktrees::vfs_error)?;
                }
            }
        }
    } else {
        let root = root.to_owned();
        let path = path.to_owned();
        let next = destination.clone();
        tokio::task::spawn_blocking(move || {
            use mh_core::scoped_file;
            let root = dunce::canonicalize(root)?;
            let target = root.join(path);
            match operation {
                WorkspaceFileOperation::NewFile => {
                    scoped_file::create_new_in_existing_directory(&target).map(drop)
                }
                WorkspaceFileOperation::NewFolder => scoped_file::create_dir(&target),
                WorkspaceFileOperation::Rename { .. } => scoped_file::rename_new(
                    &target,
                    &root.join(next.ok_or(io::ErrorKind::InvalidInput)?),
                ),
                WorkspaceFileOperation::Delete { directory } => {
                    let info = scoped_file::symlink_metadata(&target)?;
                    if directory && info.is_dir() {
                        scoped_file::remove_empty_dir(&target)
                    } else if !directory && info.is_file() {
                        scoped_file::remove_file(&target)
                    } else {
                        Err(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            "The file or folder has changed.",
                        ))
                    }
                }
            }
        })
        .await
        .map_err(io::Error::other)??;
    }
    Ok(destination)
}

pub async fn prepare_file_edit(
    repo: &Path,
    root: &Path,
    relative: &str,
) -> Result<Option<super::VerifiedCheckout>, AcpError> {
    if relative.is_empty() || !valid_path(relative) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Choose a regular workspace file.",
        )
        .into());
    }
    if crate::ssh_worktrees::is_remote(repo) {
        return Err(AcpError::Git(
            "Inline editing is available in local workspaces.".into(),
        ));
    }
    if managed_root(root).is_none() {
        return Ok(None);
    }
    let verified = verify_managed_checkout(repo, root).await?;
    verified.require_managed_head()?;
    let checkout = verified.checkout();
    let mut tracked = checkout_git(
        checkout,
        Some(&verified),
        &[],
        &["ls-files", "-z", "--", relative],
    );
    tracked.env("GIT_LITERAL_PATHSPECS", "1");
    let (_, has_index_entry) = git_prefix(tracked, 0).await?;
    if !has_index_entry {
        // Files added in the tree remain working-tree files until committed.
        return Ok(None);
    }
    let command = checkout_git(
        checkout,
        Some(&verified),
        &[],
        &["status", "--porcelain", "-z"],
    );
    let (_, dirty) = git_prefix(command, 0).await?;
    if verified.git_dir().join("MERGE_HEAD").exists() {
        return Err(AcpError::Git(
            "Finish the pending integration merge before editing a file.".into(),
        ));
    }
    // A file-tree operation may have left uncommitted changes. Allow a scoped
    // save without a checkpoint until the checkout is clean again.
    Ok((!dirty).then_some(verified))
}

pub async fn commit_file_edit(
    verified: &super::VerifiedCheckout,
    relative: &str,
) -> Result<String, AcpError> {
    let checkout = verified.checkout();
    let message = format!("chore(user): edit {relative}");
    let mut command = checkout_git(
        checkout,
        Some(verified),
        &["commit.gpgSign=false", "core.fsmonitor=false"],
        &[
            "commit",
            "--quiet",
            "--only",
            "--no-verify",
            "-m",
            &message,
            "--",
            relative,
        ],
    );
    command
        .env("GIT_LITERAL_PATHSPECS", "1")
        .env("GIT_AUTHOR_NAME", "Meta-Harness")
        .env("GIT_COMMITTER_NAME", "Meta-Harness")
        .env("GIT_AUTHOR_EMAIL", "meta-harness@localhost")
        .env("GIT_COMMITTER_EMAIL", "meta-harness@localhost");
    let result = super::wait_for_git(command, false).await?;
    if !result.status.success() {
        let detail = if result.stderr.is_empty() {
            &result.stdout
        } else {
            &result.stderr
        };
        let detail = String::from_utf8_lossy(detail);
        return Err(AcpError::Git(if detail.trim().is_empty() {
            format!("Git commit exited with {}.", result.status)
        } else {
            detail.trim().to_owned()
        }));
    }
    let (head, _) = git_prefix(
        checkout_git(checkout, Some(verified), &[], &["rev-parse", "HEAD"]),
        128,
    )
    .await?;
    let head = head.trim().to_owned();
    if let Some(workspace) = virtual_worktrees::workspace(checkout) {
        let file = RelPath::try_from(relative.to_owned()).map_err(virtual_worktrees::vfs_error)?;
        if let Err(error) =
            virtual_worktrees::advance_workspace(checkout, &workspace, &head, &[file]).await
        {
            tracing::warn!(%error, commit = %head, "The file checkpoint succeeded but the virtual workspace still requires a refresh");
        }
    }
    Ok(head)
}

pub async fn workspace_file_index(
    repo: &Path,
    root: &Path,
    query: &str,
    limit: usize,
) -> Result<Vec<String>, AcpError> {
    let query = query.to_lowercase();
    let mut matches = Vec::new();
    if managed_root(root).is_some() && !crate::ssh_worktrees::is_remote(repo) {
        let verified = verify_managed_checkout(repo, root).await?;
        let command = checkout_git(
            verified.checkout(),
            Some(&verified),
            &[],
            &[
                "ls-files",
                "--cached",
                "--others",
                "--exclude-standard",
                "-z",
            ],
        );
        let (mut output, truncated) = git_prefix(command, 8 * 1024 * 1024).await?;
        if truncated && !output.ends_with('\0') {
            output.truncate(output.rfind('\0').map_or(0, |end| end + 1));
        }
        matches.extend(
            output
                .split_terminator('\0')
                .filter(|path| {
                    valid_path(path) && !path.is_empty() && path.to_lowercase().contains(&query)
                })
                .map(str::to_owned),
        );
    } else {
        let root = root.to_owned();
        matches = tokio::task::spawn_blocking(move || {
            let mut stack = vec![String::new()];
            let mut inspected = 0usize;
            let mut matches = Vec::new();
            while let Some(directory) = stack.pop() {
                let entries = match workspace_directory(&root, &directory) {
                    Ok(entries) => entries,
                    Err(error) if !directory.is_empty() => {
                        tracing::debug!(%error, "Skipping an inaccessible workspace directory");
                        continue;
                    }
                    Err(error) => return Err(error),
                };
                for item in entries {
                    if inspected >= MAX_WALK_ENTRIES {
                        return Ok(matches);
                    }
                    inspected += 1;
                    if item.kind == "dir" {
                        stack.push(item.path);
                    } else if item.path.to_lowercase().contains(&query) {
                        matches.push(item.path);
                    }
                }
            }
            Ok::<_, AcpError>(matches)
        })
        .await
        .map_err(io::Error::other)??;
    }
    matches.sort_unstable();
    matches.dedup();
    matches.truncate(limit.clamp(1, 200));
    Ok(matches)
}

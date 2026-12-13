use std::{
    io,
    path::{Path, PathBuf},
};

use crate::{AcpError, ssh_worktrees, virtual_worktrees};

use super::{
    VerifiedCheckout, commit_worktree_if_dirty, git_change, git_command_with_stdin, metadata,
    recovery, run_git_with_author, session_worktree_dir, verify_managed_checkout, worker_git,
    workspace_git_with_config,
};

#[derive(Clone, Copy)]
pub enum CleanupIntent<'a> {
    Archive(&'a str),
    Delete,
    DeleteChat,
}

pub async fn cleanup_session_checkouts(
    repo: &Path,
    session: &str,
    data_dir: &Path,
    intent: CleanupIntent<'_>,
) -> Result<Vec<String>, AcpError> {
    if ssh_worktrees::is_remote(repo) {
        return ssh_worktrees::preserve_and_prune_checkouts(repo, session, None, data_dir, intent)
            .await;
    }
    if !super::inspect_repo(repo).await.is_git_repo {
        return Ok(Vec::new());
    }
    cleanup_local(repo, session, data_dir, None, intent).await
}

pub async fn cleanup_member_checkout(
    repo: &Path,
    session: &str,
    handle: &str,
    data_dir: &Path,
) -> Result<Vec<String>, AcpError> {
    let checkout = super::member_worktree_path(repo, session, handle);
    if ssh_worktrees::is_remote(repo) {
        return ssh_worktrees::preserve_and_prune_checkouts(
            repo,
            session,
            checkout.file_name(),
            data_dir,
            CleanupIntent::Delete,
        )
        .await;
    }
    if !super::inspect_repo(repo).await.is_git_repo {
        return Ok(Vec::new());
    }
    cleanup_local(
        repo,
        session,
        data_dir,
        Some(&checkout),
        CleanupIntent::Delete,
    )
    .await
}

async fn cleanup_local(
    repo: &Path,
    session: &str,
    data_dir: &Path,
    only: Option<&Path>,
    intent: CleanupIntent<'_>,
) -> Result<Vec<String>, AcpError> {
    // Resolve the repository supplied by the caller before constructing the
    // managed checkout suffix. On macOS its trusted parents can include /var.
    let anchor = repo.to_owned();
    let repo = tokio::task::spawn_blocking(move || {
        dunce::canonicalize(&anchor).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("Could not resolve repository {}: {error}", anchor.display()),
            )
        })
    })
    .await
    .map_err(io::Error::other)??;
    let repo = repo.as_path();
    let managed = recovery::recover_checkouts(repo, session, only).await?;
    let mut temporary_mounts = Vec::new();
    let result = async {
        let mut prepared = Vec::new();
        let mut locations = Vec::new();
        let mut retained_checkouts = false;
        for path in managed {
            if virtual_worktrees::workspace(&path).is_none() {
                match tokio::fs::symlink_metadata(&path).await {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        continue; // Recovery removed this absent registration.
                    }
                    Err(error) => return Err(error.into()),
                    Ok(_) => {}
                }
            }
            let verified = verify_managed_checkout(repo, &path).await?;
            let stages = worker_git::pending_stages(&verified, data_dir)?;
            if matches!(intent, CleanupIntent::Archive(_)) && !stages.is_empty() {
                // Keep the registered checkout, its index and its baseline for an explicit resume.
                retained_checkouts = true;
                locations.push(format!(
                    "Retained interrupted Git work for {}. Restore the chat to review it.",
                    path.display()
                ));
                continue;
            }
            if virtual_worktrees::workspace(&path).is_none()
                && let Some(marker) = virtual_worktrees::marker(&path)
                && tokio::fs::symlink_metadata(marker)
                    .await
                    .is_ok_and(|info| info.is_file())
            {
                virtual_worktrees::mount_for_recovery(repo, &verified, data_dir).await?;
                temporary_mounts.push(path.clone());
            }
            if super::worktree_has_merge(&path).await? || unfinished_operation(&verified).await? {
                return Err(AcpError::Git(format!(
                    "Finish the Git operation in {} before removing that checkout.",
                    path.display()
                )));
            }
            if let CleanupIntent::Archive(title) = intent
                && verified.is_managed_head()
            {
                commit_worktree_if_dirty(&path, "archive", title).await?;
            } else if let Some(location) = preserve_git_state(&verified, session).await? {
                locations.push(location);
            }
            if !matches!(intent, CleanupIntent::DeleteChat)
                && (!verified.is_managed_head() || matches!(intent, CleanupIntent::Delete))
                && let Some(location) = preserve_ignored(&verified, data_dir, session).await?
            {
                locations.push(location);
            }
            if !matches!(intent, CleanupIntent::DeleteChat)
                && virtual_worktrees::workspace(&path)
                    .is_some_and(|view| !view.dirty_paths().is_empty())
            {
                locations.push(preserve_upper(&path, data_dir, session, verified.head()).await?);
            }
            prepared.push((verify_managed_checkout(repo, &path).await?, stages));
        }
        for (original, stages) in &prepared {
            let path = original.checkout();
            let _lock = virtual_worktrees::lock_checkout(path).await?;
            let verified = verify_managed_checkout(repo, path).await?;
            if verified.head() != original.head()
                || verified.attached_ref() != original.attached_ref()
                || worker_git::pending_stages(&verified, data_dir)? != *stages
            {
                return Err(AcpError::Git(format!(
                    "Checkout {} changed during recovery. Retry cleanup.",
                    path.display()
                )));
            }
            if !matches!(intent, CleanupIntent::DeleteChat) {
                for stage in stages {
                    let saved =
                        worker_git::preserve_stage(stage, &verified, data_dir, session).await?;
                    locations.push(format!(
                        "Preserved interrupted Git work at {}.",
                        saved.display()
                    ));
                }
            }
            for stage in stages {
                worker_git::remove_retained_stage(stage, &verified)?;
            }
            virtual_worktrees::unmount(path).await?;
            let path_arg = dunce::simplified(path).to_string_lossy();
            git_change(repo, &["worktree", "remove", "--force", &path_arg]).await?;
            virtual_worktrees::discard_new_backing(path).await?;
        }
        if only.is_none() && !matches!(intent, CleanupIntent::Archive(_)) {
            worker_git::remove_session_handoff_refs(repo, session).await?;
        }
        if only.is_none()
            && !retained_checkouts
            && let Some(warning) = tidy_session_directory(repo, session).await?
        {
            locations.push(warning);
        }
        Ok(locations)
    }
    .await;
    finish_temporary_mounts(result, temporary_mounts, async |path| {
        if virtual_worktrees::workspace(&path).is_some() {
            virtual_worktrees::unmount(&path).await?;
        }
        Ok(())
    })
    .await
}

async fn finish_temporary_mounts<T>(
    result: Result<T, AcpError>,
    paths: Vec<PathBuf>,
    mut unmount: impl AsyncFnMut(PathBuf) -> Result<(), AcpError>,
) -> Result<T, AcpError> {
    let mut cleanup_error = None;
    for path in paths {
        if let Err(error) = unmount(path).await {
            tracing::warn!(%error, "Could not unmount temporary recovery checkout");
            cleanup_error.get_or_insert(error);
        }
    }
    result.and_then(|value| cleanup_error.map_or(Ok(value), Err))
}

pub async fn pending_worker_stage(
    verified: &VerifiedCheckout,
    data_dir: &Path,
) -> Result<bool, AcpError> {
    let verified = verified.clone();
    let data = data_dir.to_owned();
    tokio::task::spawn_blocking(move || worker_git::has_pending_stage(&verified, &data))
        .await
        .map_err(io::Error::other)?
}

pub(super) async fn unfinished_operation(verified: &VerifiedCheckout) -> Result<bool, AcpError> {
    let git_dir = verified.git_dir().to_owned();
    Ok(tokio::task::spawn_blocking(move || -> io::Result<bool> {
        for marker in [
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "rebase-merge",
            "rebase-apply",
            "sequencer",
            "BISECT_START",
        ] {
            match git_dir.join(marker).symlink_metadata() {
                Ok(_) => return Ok(true),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        Ok(false)
    })
    .await
    .map_err(io::Error::other)??)
}

fn recovery_git(path: &Path, args: &[&str]) -> tokio::process::Command {
    workspace_git_with_config(
        path,
        &["core.fsmonitor=false", "commit.gpgSign=false"],
        args,
    )
}

fn output_text(output: std::process::Output) -> Result<String, AcpError> {
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).trim().into())
    } else {
        Err(AcpError::Git(
            String::from_utf8_lossy(&output.stderr).trim().into(),
        ))
    }
}

async fn authored(path: &Path, args: &[&str]) -> Result<String, AcpError> {
    let (ok, out, err) = run_git_with_author(path, args).await?;
    if ok { Ok(out) } else { Err(AcpError::Git(err)) }
}

fn recovery_ref(session: &str, role: &str) -> String {
    format!(
        "refs/heads/mh-recovered/{}/{role}-{}",
        super::sanitize_ref_component(session),
        uuid::Uuid::new_v4().simple()
    )
}

async fn preserve_git_state(
    verified: &VerifiedCheckout,
    session: &str,
) -> Result<Option<String>, AcpError> {
    let path = verified.checkout();
    let untracked = recovery_git(path, &["ls-files", "--others", "--exclude-standard", "-z"])
        .output()
        .await?;
    if !untracked.status.success() {
        return Err(AcpError::Git(
            String::from_utf8_lossy(&untracked.stderr).trim().into(),
        ));
    }
    let stash = authored(
        path,
        &[
            "-c",
            "core.fsmonitor=false",
            "-c",
            "commit.gpgSign=false",
            "stash",
            "create",
            "Meta-Harness recovery",
        ],
    )
    .await?;
    if stash.is_empty() && untracked.stdout.is_empty() && verified.is_managed_head() {
        return Ok(None);
    }
    let mut saved = if stash.is_empty() {
        verified.head().to_owned()
    } else {
        stash.clone()
    };
    if !untracked.stdout.is_empty() {
        let dir = verified.git_dir().to_owned();
        let scratch = tokio::task::spawn_blocking(move || {
            tempfile::Builder::new()
                .prefix("mh-recovery-")
                .tempdir_in(dir)
        })
        .await
        .map_err(io::Error::other)??;
        let index = scratch.path().join("index");
        output_text(
            recovery_git(path, &["read-tree", "--empty"])
                .env("GIT_INDEX_FILE", &index)
                .output()
                .await?,
        )?;
        let mut add = recovery_git(
            path,
            &[
                "--literal-pathspecs",
                "add",
                "--pathspec-from-file=-",
                "--pathspec-file-nul",
            ],
        );
        add.env("GIT_INDEX_FILE", &index);
        output_text(git_command_with_stdin(add, &untracked.stdout).await?)?;
        let untracked_tree = output_text(
            recovery_git(path, &["write-tree"])
                .env("GIT_INDEX_FILE", &index)
                .output()
                .await?,
        )?;
        let untracked_commit = authored(
            path,
            &[
                "-c",
                "commit.gpgSign=false",
                "commit-tree",
                &untracked_tree,
                "-m",
                "Untracked recovery files",
            ],
        )
        .await?;
        let (tree, index_commit) = if stash.is_empty() {
            let tree = output_text(
                recovery_git(path, &["rev-parse", "HEAD^{tree}"])
                    .output()
                    .await?,
            )?;
            let commit = authored(
                path,
                &[
                    "-c",
                    "commit.gpgSign=false",
                    "commit-tree",
                    &tree,
                    "-p",
                    verified.head(),
                    "-m",
                    "Staged recovery files",
                ],
            )
            .await?;
            (tree, commit)
        } else {
            let treeish = format!("{stash}^{{tree}}");
            let saved_index = format!("{stash}^2");
            let tree = output_text(
                recovery_git(path, &["rev-parse", &treeish])
                    .output()
                    .await?,
            )?;
            let commit = output_text(
                recovery_git(path, &["rev-parse", &saved_index])
                    .output()
                    .await?,
            )?;
            (tree, commit)
        };
        saved = authored(
            path,
            &[
                "-c",
                "commit.gpgSign=false",
                "commit-tree",
                &tree,
                "-p",
                verified.head(),
                "-p",
                &index_commit,
                "-p",
                &untracked_commit,
                "-m",
                "Meta-Harness workspace recovery",
            ],
        )
        .await?;
    }
    let reference = recovery_ref(
        session,
        &metadata::role(path).ok_or_else(|| AcpError::Git("Missing checkout role.".into()))?,
    );
    git_change(path, &["update-ref", "--no-deref", &reference, &saved, ""]).await?;
    let instruction = if stash.is_empty() && untracked.stdout.is_empty() {
        format!("inspect {reference}")
    } else {
        format!(
            "at commit {}, run git stash apply --index {reference}",
            verified.head()
        )
    };
    Ok(Some(format!(
        "Preserved {} in {reference}; {instruction}.",
        path.display()
    )))
}

async fn preserve_ignored(
    verified: &VerifiedCheckout,
    data_dir: &Path,
    session: &str,
) -> Result<Option<String>, AcpError> {
    let path = verified.checkout();
    let output = recovery_git(
        path,
        &[
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "-z",
            "--",
            ".",
            ":(exclude,top,icase).meta-harness",
        ],
    )
    .output()
    .await?;
    if !output.status.success() {
        return Err(AcpError::Git(
            String::from_utf8_lossy(&output.stderr).trim().into(),
        ));
    }
    let files = output
        .stdout
        .split(|&byte| byte == 0)
        .filter(|value| !value.is_empty())
        .map(super::raw_git_path)
        .collect::<Result<Vec<_>, _>>()?;
    let view = virtual_worktrees::workspace(path);
    let regenerable = if verified.is_managed_head() && view.is_none() {
        mh_core::dependency_cache::seed_directory_suggestions(path)
    } else {
        Vec::new()
    };
    let files = files
        .into_iter()
        .filter(|file| {
            // An ignored directory itself can be a nested checkout. Preserve it
            // through the existing recovery path instead of treating it as build output.
            !regenerable
                .iter()
                .any(|directory| file != Path::new(directory) && file.starts_with(directory))
        })
        .collect::<Vec<_>>();
    if files.is_empty() {
        return Ok(None);
    }
    let data = data_dir.to_owned();
    let prefix = format!("{}-ignored-", super::sanitize_ref_component(session));
    let runtime = tokio::runtime::Handle::current();
    let path = path.to_owned();
    let saved = tokio::task::spawn_blocking(move || -> Result<PathBuf, AcpError> {
        let (backup, data) = recovery_storage(&data, &prefix)?;
        let mut manifest = Vec::new();
        for (id, file) in files.iter().enumerate() {
            let source = path.join(file);
            if source.starts_with(&data) {
                continue;
            }
            let item = if let Some(view) = &view {
                let raw = file.to_str().ok_or_else(|| AcpError::Git("A virtual recovery path is not UTF-8.".into()))?;
                let rel = mh_vfs::RelPath::try_from(raw.replace('\\', "/")).map_err(virtual_worktrees::vfs_error)?;
                let meta = view.lookup(&rel).map_err(virtual_worktrees::vfs_error)?;
                match meta.kind {
                    mh_vfs::EntryKind::File => {
                        let mut input = runtime.block_on(view.open_regular_file(&rel)).map_err(virtual_worktrees::vfs_error)?;
                        copy_private(&mut input, &backup.path().join(id.to_string()))?;
                        serde_json::json!({ "file": id.to_string(), "mode": meta.mode })
                    }
                    mh_vfs::EntryKind::Symlink => {
                        let target = runtime.block_on(view.readlink(&rel)).map_err(virtual_worktrees::vfs_error)?;
                        serde_json::json!({ "symlink_hex": hex::encode(target) })
                    }
                    mh_vfs::EntryKind::Directory => return Err(AcpError::Git("An ignored nested checkout must be moved before cleanup.".into())),
                }
            } else {
                let info = source.symlink_metadata()?;
                if info.is_symlink() {
                    let target = mh_core::scoped_file::read_link(&source)?;
                    serde_json::json!({ "symlink_hex": hex::encode(target.as_os_str().as_encoded_bytes()) })
                } else if info.is_file() {
                    let mut input = mh_core::scoped_file::open_read(&source)?;
                    copy_private(&mut input, &backup.path().join(id.to_string()))?;
                    #[cfg(unix)]
                    let mode = std::os::unix::fs::PermissionsExt::mode(&info.permissions());
                    #[cfg(not(unix))]
                    let mode = if info.permissions().readonly() { 0o444 } else { 0o644 };
                    serde_json::json!({ "file": id.to_string(), "mode": mode })
                } else {
                    return Err(AcpError::Git(format!("Could not preserve ignored directory or special file {}.", file.display())));
                }
            };
            manifest.push(serde_json::json!({ "path": file.to_string_lossy(), "path_hex": hex::encode(file.as_os_str().as_encoded_bytes()), "saved": item }));
        }
        let content = serde_json::to_vec_pretty(&serde_json::json!({ "checkout": path.to_string_lossy(), "files": manifest }))?;
        mh_core::scoped_file::replace(&backup.path().join("recovery.json"), &content)?;
        publish_recovery(backup).map_err(Into::into)
    }).await.map_err(io::Error::other)??;
    Ok(Some(format!(
        "Preserved ignored files outside Git at {}.",
        saved.display()
    )))
}

fn copy_private(input: &mut std::fs::File, target: &Path) -> io::Result<()> {
    let mut output = mh_core::scoped_file::create_new(target)?;
    io::copy(input, &mut output)?;
    output.sync_all()
}

pub(super) fn recovery_storage(
    data_dir: &Path,
    prefix: &str,
) -> io::Result<(tempfile::TempDir, PathBuf)> {
    let data = mh_core::normalize_for_create(data_dir)?;
    let root = data.join("workspace-recovery");
    mh_core::scoped_file::create_dir_all(&root).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!(
                "Could not open recovery storage {}: {error}",
                root.display()
            ),
        )
    })?;
    let backup = tempfile::Builder::new()
        .prefix(&format!(".{prefix}"))
        .tempdir_in(root)?;
    Ok((backup, data))
}

pub(super) fn publish_recovery(backup: tempfile::TempDir) -> io::Result<PathBuf> {
    let path = backup.path();
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix('.'))
        .ok_or_else(|| io::Error::other("Invalid recovery staging directory"))?;
    let published = path.with_file_name(name);
    if published.try_exists()? {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "Recovery bundle already exists",
        ));
    }
    // The manifest and payload become visible together after the final rename.
    mh_core::scoped_file::rename(path, &published)?;
    Ok(published)
}
async fn tidy_session_directory(repo: &Path, session: &str) -> Result<Option<String>, AcpError> {
    let parent = session_worktree_dir(repo, session);
    virtual_worktrees::ensure_native_mount_idle(&parent)?;
    if virtual_worktrees::any_mounted_under(&parent) {
        return Err(AcpError::Git(
            "A virtual checkout is still mounted in the session directory.".into(),
        ));
    }
    if let Some(mut entries) = match tokio::fs::read_dir(&parent).await {
        Ok(entries) => Some(entries),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    } {
        while let Some(entry) = entries.next_entry().await? {
            let kind = entry.file_type().await?;
            let name = entry.file_name();
            let path = entry.path();
            if kind.is_dir()
                && name
                    .to_str()
                    .is_some_and(|name| name.starts_with(".mh-vfs-checkout-"))
            {
                match mh_core::scoped_file::remove_empty_dir(&path) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::DirectoryNotEmpty => {}
                    Err(error) => return Err(error.into()),
                }
            } else if kind.is_file() && matches!(name.to_str(), Some(".DS_Store" | "Thumbs.db")) {
                mh_core::scoped_file::remove_file(&path)?;
            }
        }
        drop(entries);
        match mh_core::scoped_file::remove_empty_dir(&parent) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::DirectoryNotEmpty => {
                return Ok(Some(format!(
                    "Retained unrelated files under {}.",
                    parent.display()
                )));
            }
            Err(error) => {
                return Err(AcpError::Git(format!(
                    "Could not remove the session directory {}: {error}",
                    parent.display()
                )));
            }
        }
    }
    Ok(None)
}

pub(crate) async fn preserve_upper(
    path: &Path,
    data_dir: &Path,
    session: &str,
    head: &str,
) -> Result<String, AcpError> {
    let upper = virtual_worktrees::marker(path)
        .and_then(|marker| marker.parent().map(Path::to_owned))
        .ok_or_else(|| AcpError::Git("Missing virtual recovery backing.".into()))?;
    let path = path.to_owned();
    let data = data_dir.to_owned();
    let prefix = format!("{}-upper-", super::sanitize_ref_component(session));
    let head = head.to_owned();
    let saved = tokio::task::spawn_blocking(move || -> Result<PathBuf, AcpError> {
        let (backup, _) = recovery_storage(&data, &prefix)?;
        let state = upper.join("state.json");
        let copy = |source: &Path, target: &Path| -> io::Result<()> {
            let mut from = mh_core::scoped_file::open_read(source)?;
            let mut to = mh_core::scoped_file::create_new(target)?;
            io::copy(&mut from, &mut to)?;
            to.sync_all()
        };
        copy(&state, &backup.path().join("state.json"))?;
        for name in mh_core::scoped_file::read_dir_names(&upper.join("files"))? {
            let Some(id) = name.to_str() else {
                continue;
            };
            if id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                copy(
                    &upper.join("files").join(&name),
                    &backup.path().join("files").join(&name),
                )?;
            }
        }
        let manifest = serde_json::to_vec(
            &serde_json::json!({"checkout": path.to_string_lossy(), "head": head}),
        )?;
        mh_core::scoped_file::replace(&backup.path().join("recovery.json"), &manifest)?;
        publish_recovery(backup).map_err(Into::into)
    })
    .await
    .map_err(io::Error::other)??;
    Ok(format!(
        "Preserved the virtual checkout's remaining overlay at {}.",
        saved.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn temporary_mount_failures_still_try_each_mount_and_return_the_original_error() {
        let mounts = vec![PathBuf::from("first"), PathBuf::from("second")];
        let mut attempted = Vec::new();
        let result: Result<(), AcpError> = finish_temporary_mounts(
            Err(AcpError::Git("original".into())),
            mounts.clone(),
            async |path| {
                attempted.push(path);
                Err(AcpError::Git("unmount".into()))
            },
        )
        .await;
        assert_eq!(attempted, mounts);
        assert!(matches!(result, Err(AcpError::Git(message)) if message == "original"));
    }
    use crate::worktree::{
        WorkspaceBackend, create_integration_with_backend, ensure_member_worktree, git_value,
        init_git_repo, remove_session_git_refs,
    };
    use std::fs;

    #[tokio::test]
    async fn deleting_a_chat_preserves_tracked_changes_and_discards_ignored_files() {
        let fixture = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(fixture.path()).unwrap();
        let project = root.join("project");
        let data = root.join("data");
        fs::create_dir_all(&project).unwrap();
        fs::write(project.join(".gitignore"), "target/\nnotes.ignored\n").unwrap();
        fs::write(project.join("file.txt"), "tracked base").unwrap();
        init_git_repo(&project).await.unwrap();
        let checkout =
            crate::worktree::create_session_integration_worktree(&project, "delete-cache")
                .await
                .unwrap();
        fs::create_dir(checkout.path.join("target")).unwrap();
        fs::write(checkout.path.join("target/fixture"), "transient output").unwrap();
        fs::write(checkout.path.join("notes.ignored"), "ignored data").unwrap();
        fs::write(checkout.path.join("file.txt"), "tracked edit").unwrap();
        cleanup_session_checkouts(&project, "delete-cache", &data, CleanupIntent::DeleteChat)
            .await
            .unwrap();
        assert!(!checkout.path.exists());
        assert!(!data.join("workspace-recovery").exists());
        let saved = git_value(
            &project,
            &[
                "for-each-ref",
                "--format=%(refname)",
                "refs/heads/mh-recovered/delete-cache/",
            ],
        )
        .await
        .unwrap();
        assert_eq!(
            git_value(&project, &["show", &format!("{saved}:file.txt")])
                .await
                .unwrap(),
            "tracked edit"
        );
    }

    #[tokio::test]
    async fn switched_checkout_archive_retains_staged_unstaged_untracked_and_ignored_separately() {
        let temp = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(temp.path()).unwrap();
        let root = base.join("repo");
        let data = base.join("data");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("tracked.txt"), "original").unwrap();
        fs::write(root.join(".gitignore"), ".env\n").unwrap();
        init_git_repo(&root).await.unwrap();
        let checkout = create_integration_with_backend(
            &root,
            "switch-test",
            WorkspaceBackend::Native(Default::default()),
        )
        .await
        .unwrap();
        git_change(&checkout.path, &["switch", "-c", "temporary"])
            .await
            .unwrap();
        fs::write(checkout.path.join("tracked.txt"), "staged").unwrap();
        git_change(&checkout.path, &["add", "tracked.txt"])
            .await
            .unwrap();
        fs::write(checkout.path.join("tracked.txt"), "unstaged").unwrap();
        fs::write(checkout.path.join("draft.txt"), "untracked").unwrap();
        fs::write(checkout.path.join(".env"), "private value").unwrap();

        // macOS can hand the caller /var/... while Git records /private/var/...
        // in its worktree registry. Model the same trusted parent alias.
        #[cfg(unix)]
        let (cleanup_repo, cleanup_data) = {
            let alias = base.join("trusted-alias");
            std::os::unix::fs::symlink(&base, &alias).unwrap();
            (alias.join("repo"), alias.join("data"))
        };
        #[cfg(not(unix))]
        let (cleanup_repo, cleanup_data) = (root.clone(), data.clone());
        let warnings = cleanup_session_checkouts(
            &cleanup_repo,
            "switch-test",
            &cleanup_data,
            CleanupIntent::Archive("fixture"),
        )
        .await
        .unwrap();
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(!checkout.path.exists());
        assert!(!session_worktree_dir(&root, "switch-test").exists());
        let saved = git_value(
            &root,
            &[
                "for-each-ref",
                "--format=%(refname)",
                "refs/heads/mh-recovered/switch-test/",
            ],
        )
        .await
        .unwrap();
        let content = |name: &str| format!("{saved}{name}");
        assert_eq!(
            git_value(&root, &["show", &content("^2:tracked.txt")])
                .await
                .unwrap(),
            "staged"
        );
        assert_eq!(
            git_value(&root, &["show", &content(":tracked.txt")])
                .await
                .unwrap(),
            "unstaged"
        );
        assert_eq!(
            git_value(&root, &["show", &content("^3:draft.txt")])
                .await
                .unwrap(),
            "untracked"
        );
        assert!(
            git_value(&root, &["show", &content("^3:.env")])
                .await
                .is_err()
        );
        let ignored = fs::read_dir(data.join("workspace-recovery"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert_eq!(fs::read(ignored.join("0")).unwrap(), b"private value");
        assert_eq!(
            git_value(&root, &["rev-parse", "temporary"]).await.unwrap(),
            checkout.base_commit_sha
        );
        assert_eq!(
            git_value(&root, &["rev-parse", &checkout.branch])
                .await
                .unwrap(),
            checkout.base_commit_sha
        );
        remove_session_git_refs(&root, "switch-test").await.unwrap();
        assert!(
            git_value(&root, &["rev-parse", "--verify", &saved])
                .await
                .is_ok()
        );
    }

    #[cfg(unix)]
    #[test]
    fn recovery_storage_rejects_a_symlink_in_the_managed_suffix() {
        let temp = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(temp.path()).unwrap();
        let data = base.join("data");
        let outside = base.join("outside");
        let alias = base.join("trusted-alias");
        fs::create_dir(&data).unwrap();
        fs::create_dir(&outside).unwrap();
        std::os::unix::fs::symlink(&base, &alias).unwrap();
        std::os::unix::fs::symlink(&outside, data.join("workspace-recovery")).unwrap();

        let error = recovery_storage(&alias.join("data"), "fixture-").unwrap_err();
        assert!(
            error
                .to_string()
                .contains("Could not open recovery storage")
        );
        assert!(fs::read_dir(outside).unwrap().next().is_none());
    }

    #[tokio::test]
    async fn detached_checkout_delete_preserves_unanchored_commit() {
        let temp = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(temp.path()).unwrap();
        let root = base.join("repo");
        fs::create_dir(&root).unwrap();
        init_git_repo(&root).await.unwrap();
        let integration = create_integration_with_backend(
            &root,
            "detach-test",
            WorkspaceBackend::Native(Default::default()),
        )
        .await
        .unwrap();
        let executor = ensure_member_worktree(&root, "detach-test", &integration.branch, "codex")
            .await
            .unwrap();
        git_change(&executor.path, &["switch", "--detach"])
            .await
            .unwrap();
        fs::write(executor.path.join("new.txt"), "detached only").unwrap();
        git_change(&executor.path, &["add", "new.txt"])
            .await
            .unwrap();
        authored(&executor.path, &["commit", "-m", "Detached change"])
            .await
            .unwrap();
        let unanchored = git_value(&executor.path, &["rev-parse", "HEAD"])
            .await
            .unwrap();

        let warnings = cleanup_session_checkouts(
            &root,
            "detach-test",
            &base.join("data"),
            CleanupIntent::Delete,
        )
        .await
        .unwrap();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(!executor.path.exists());
        remove_session_git_refs(&root, "detach-test").await.unwrap();
        let saved = git_value(
            &root,
            &[
                "for-each-ref",
                "--format=%(objectname)",
                "refs/heads/mh-recovered/detach-test/",
            ],
        )
        .await
        .unwrap();
        assert_eq!(saved, unanchored);
    }

    #[tokio::test]
    async fn existing_registered_checkout_with_missing_pointer_is_left_in_place() {
        let temp = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(temp.path()).unwrap();
        let repo = base.join("repo");
        fs::create_dir(&repo).unwrap();
        init_git_repo(&repo).await.unwrap();
        let checkout = create_integration_with_backend(
            &repo,
            "lost-pointer",
            WorkspaceBackend::Native(Default::default()),
        )
        .await
        .unwrap();
        fs::remove_file(checkout.path.join(".git")).unwrap();
        fs::write(checkout.path.join("draft"), "unknown checkout work").unwrap();
        assert!(
            cleanup_session_checkouts(
                &repo,
                "lost-pointer",
                &base.join("data"),
                CleanupIntent::Delete
            )
            .await
            .is_err()
        );
        assert_eq!(
            fs::read(checkout.path.join("draft")).unwrap(),
            b"unknown checkout work"
        );
        assert!(
            git_value(&repo, &["rev-parse", "--verify", &checkout.branch])
                .await
                .is_ok()
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    async fn virtual_detached_archive_and_switched_delete_retain_their_state() {
        use crate::virtual_worktrees::{VfsWorktreeOptions, probe_vfs_driver};
        if !probe_vfs_driver().available_for_test().unwrap() {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let repo = root.join("project");
        let data = root.join("data");
        fs::create_dir(&repo).unwrap();
        fs::write(repo.join("file.txt"), "base").unwrap();
        init_git_repo(&repo).await.unwrap();
        let cfg = VfsWorktreeOptions {
            data_dir: data.clone(),
            self_exe: which::which("git").unwrap(),
            monitor_url: "http://127.0.0.1:1".into(),
            secret: "fixture".into(),
            seed_dirs: Vec::new(),
        };
        for (session, switch, intent) in [
            (
                "virtual-detached",
                vec!["switch", "--detach"],
                CleanupIntent::Archive("fixture"),
            ),
            (
                "virtual-switched",
                vec!["switch", "-c", "virtual-temporary"],
                CleanupIntent::DeleteChat,
            ),
        ] {
            let checkout =
                create_integration_with_backend(&repo, session, WorkspaceBackend::Vfs(&cfg))
                    .await
                    .unwrap();
            git_change(&checkout.path, &switch).await.unwrap();
            let view = virtual_worktrees::workspace(&checkout.path).unwrap();
            let file = mh_vfs::RelPath::try_from("file.txt".to_owned()).unwrap();
            view.replace_file(&file, b"virtual draft").await.unwrap();
            let bundles = data.join("workspace-recovery");
            let count_bundles = || fs::read_dir(&bundles).map_or(0, |entries| entries.count());
            let before = count_bundles();
            let warnings = cleanup_session_checkouts(&repo, session, &data, intent)
                .await
                .unwrap();
            assert!(!warnings.is_empty());
            assert!(!checkout.path.exists());
            if matches!(intent, CleanupIntent::DeleteChat) {
                assert_eq!(count_bundles(), before);
            }
            let prefix = format!("refs/heads/mh-recovered/{session}/");
            let saved = git_value(&repo, &["for-each-ref", "--format=%(refname)", &prefix])
                .await
                .unwrap();
            assert_eq!(
                git_value(&repo, &["show", &format!("{saved}:file.txt")])
                    .await
                    .unwrap(),
                "virtual draft"
            );
        }
    }
}

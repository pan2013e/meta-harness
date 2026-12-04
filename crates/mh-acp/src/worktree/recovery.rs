use std::{
    collections::BTreeSet,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use crate::AcpError;

use super::{git_change, git_output, git_value, sanitize_ref_component, session_worktree_dir};

const BACKUP_PREFIX: &str = ".mh-vfs-checkout-";
const POINTER_LIMIT: u64 = 16_384;

/// Recover app-owned checkout pointers and remove stale Git registrations by
/// exact path. A repository-wide Git prune could remove unrelated worktrees.
pub(super) async fn recover_checkouts(
    repo: &Path,
    session: &str,
    only: Option<&Path>,
) -> Result<BTreeSet<PathBuf>, AcpError> {
    let repo = repo.to_owned();
    let repo = tokio::task::spawn_blocking(move || dunce::canonicalize(repo))
        .await
        .map_err(io::Error::other)??;
    let session_dir = session_worktree_dir(&repo, session);
    if mh_core::normalize_for_create(&session_dir)? != session_dir {
        return Err(AcpError::Git(
            "The managed session directory changed on disk.".into(),
        ));
    }
    let only = only
        .map(|path| {
            path.file_name()
                .map(|name| session_dir.join(name))
                .ok_or_else(|| AcpError::Git("Missing managed checkout name.".into()))
        })
        .transpose()?;
    let output = git_output(&repo, &["worktree", "list", "--porcelain", "-z"]).await?;
    if !output.status.success() {
        return Err(AcpError::Git(
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ));
    }
    let branch_prefix = format!("refs/heads/mh/{}/", sanitize_ref_component(session));
    let mut managed = BTreeSet::new();
    let mut rows = output.stdout.split(|byte| *byte == 0);
    loop {
        let record: Vec<_> = rows
            .by_ref()
            .take_while(|field| !field.is_empty())
            .collect();
        if record.is_empty() {
            break;
        }
        let path = record.iter().find_map(|field| {
            std::str::from_utf8(field.strip_prefix(b"worktree ")?)
                .ok()
                .map(PathBuf::from)
        });
        let branch = record
            .iter()
            .find_map(|field| std::str::from_utf8(field.strip_prefix(b"branch ")?).ok());
        let head = record
            .iter()
            .find_map(|field| std::str::from_utf8(field.strip_prefix(b"HEAD ")?).ok());
        let (Some(path), Some(head)) = (path, head) else {
            continue;
        };
        if path.parent() != Some(session_dir.as_path())
            || only.as_ref().is_some_and(|only| only != &path)
            || super::metadata::role(&path).is_none()
            || !super::metadata::oid(head)
            || (branch.is_none() && !record.contains(&b"detached".as_slice()))
        {
            continue;
        }
        managed.insert(path.clone());
        let _lock = crate::virtual_worktrees::lock_checkout(&path).await?;
        if crate::virtual_worktrees::workspace(&path).is_some() {
            continue;
        }
        crate::virtual_worktrees::ensure_native_mount_idle(&path)?;
        if recover_backing(&repo, &session_dir, &path, head, branch, &branch_prefix).await? {
            continue;
        }
        match tokio::fs::symlink_metadata(&path).await {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                crate::virtual_worktrees::ensure_native_mount_idle(&path)?;
                if branch.is_none() || crate::virtual_worktrees::has_virtual_backing(&path) {
                    return Err(AcpError::Git(format!(
                        "Could not restore the backing pointer for {} at {head}; the checkout registration has been retained.",
                        path.display()
                    )));
                }
                let arg = dunce::simplified(&path).to_string_lossy();
                // Git removes the single matching registration and leaves its
                // branch intact. No live checkout is passed to this command.
                git_change(&repo, &["worktree", "remove", &arg]).await?;
            }
            Ok(_) => {}
            Err(error) => return Err(error.into()),
        }
    }
    if let Some(path) = &only
        && crate::virtual_worktrees::workspace(path).is_none()
    {
        crate::virtual_worktrees::ensure_native_mount_idle(path)?;
    }
    Ok(managed)
}

fn managed_branch(path: &Path, reference: &str, prefix: &str) -> bool {
    let Some(branch) = reference.strip_prefix(prefix) else {
        return false;
    };
    let role = match path.file_name().and_then(|name| name.to_str()) {
        Some("_integration") => "integration".to_owned(),
        Some(name) => {
            let Some(handle) = name.strip_prefix("_exec_") else {
                return false;
            };
            if handle.is_empty() || sanitize_ref_component(handle) != handle {
                return false;
            }
            format!("exec-{handle}")
        }
        None => return false,
    };
    branch == role || branch == format!("worktrees/{role}/head")
}

async fn recover_backing(
    repo: &Path,
    parent: &Path,
    path: &Path,
    listed_head: &str,
    branch: Option<&str>,
    branch_prefix: &str,
) -> Result<bool, AcpError> {
    let mut siblings = match tokio::fs::read_dir(parent).await {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    let mut candidates = Vec::new();
    while let Some(sibling) = siblings.next_entry().await? {
        if sibling
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with(BACKUP_PREFIX))
            && sibling.file_type().await?.is_dir()
        {
            candidates.push(sibling.path());
        }
    }
    if candidates.is_empty() {
        return Ok(false);
    }
    let common = git_value(
        repo,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .await?;
    let common_worktrees = dunce::canonicalize(PathBuf::from(common).join("worktrees"))?;
    let pointer = path.join(".git");
    let mut recovered = false;
    for backup in candidates {
        let backup_pointer = backup.join("git-pointer");
        let Ok(Some(saved)) = read_pointer(&backup_pointer).await else {
            continue;
        };
        let Some(directory) = saved.strip_prefix("gitdir: ").map(str::trim_end) else {
            continue;
        };
        let directory = path.join(directory);
        let Ok(metadata) = tokio::task::spawn_blocking(move || dunce::canonicalize(directory))
            .await
            .map_err(io::Error::other)?
        else {
            continue;
        };
        if metadata.parent() != Some(common_worktrees.as_path()) {
            continue;
        }
        let Ok(Some(common_pointer)) = read_pointer(&metadata.join("commondir")).await else {
            continue;
        };
        let candidate = metadata.join(common_pointer.trim_end());
        let Ok(recovered_common) =
            tokio::task::spawn_blocking(move || dunce::canonicalize(candidate))
                .await
                .map_err(io::Error::other)?
        else {
            continue;
        };
        if Some(recovered_common.as_path()) != common_worktrees.parent() {
            continue;
        }
        let Ok(Some(head)) = read_pointer(&metadata.join("HEAD")).await else {
            continue;
        };
        let raw = head.trim_end();
        if let Some(branch) = branch {
            let Some(reference) = raw.strip_prefix("ref: ") else {
                continue;
            };
            if reference != branch {
                if !managed_branch(path, reference, branch_prefix)
                    || !managed_branch(path, branch, branch_prefix)
                {
                    continue;
                }
                let forward = git_value(
                    repo,
                    &["symbolic-ref", "--quiet", "--no-recurse", reference],
                )
                .await
                .is_ok_and(|value| value == branch);
                let backward =
                    git_value(repo, &["symbolic-ref", "--quiet", "--no-recurse", branch])
                        .await
                        .is_ok_and(|value| value == reference);
                if !forward && !backward {
                    continue;
                }
            }
            if !git_value(repo, &["rev-parse", "--verify", branch])
                .await
                .is_ok_and(|oid| oid == listed_head)
            {
                continue;
            }
        } else if raw != listed_head {
            continue;
        }
        let Ok(Some(back)) = read_pointer(&metadata.join("gitdir")).await else {
            continue;
        };
        if mh_core::normalize_for_create(&metadata.join(back.trim_end()))? != pointer {
            continue;
        }
        if crate::virtual_worktrees::workspace(path).is_some() {
            return Ok(false);
        }
        crate::virtual_worktrees::ensure_native_mount_idle(path)?;
        let write_saved = match read_pointer(&pointer).await? {
            Some(current) if current == saved => false,
            Some(_) => continue,
            None => {
                ensure_empty_checkout(path).await?;
                true
            }
        };
        let pointer_for_task = pointer.clone();
        let marker = crate::virtual_worktrees::marker(path);
        let backup_pointer_for_task = backup_pointer.clone();
        let backup_for_task = backup.clone();
        let saved_for_task = write_saved.then(|| saved.clone());
        tokio::task::spawn_blocking(move || -> Result<(), AcpError> {
            if let Some(saved) = saved_for_task {
                let mut file = mh_core::scoped_file::create_new(&pointer_for_task)?;
                let result = file
                    .write_all(saved.as_bytes())
                    .and_then(|()| file.sync_all());
                drop(file);
                if let Err(error) = result {
                    if let Err(cleanup) = mh_core::scoped_file::remove_file(&pointer_for_task) {
                        tracing::warn!(
                            error = %cleanup,
                            path = %pointer_for_task.display(),
                            "failed to remove incomplete checkout pointer after write error"
                        );
                    }
                    return Err(error.into());
                }
            }
            if let Some(marker) = marker
                && let Some(upper) = marker.parent()
                && upper.is_dir()
                && !marker.is_file()
            {
                let mut marker = mh_core::scoped_file::create_new(&marker)?;
                marker.write_all(b"meta-harness-vfs-v1")?;
            }
            mh_core::scoped_file::remove_file(&backup_pointer_for_task)?;
            match mh_core::scoped_file::remove_empty_dir(&backup_for_task) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::DirectoryNotEmpty => {}
                Err(error) => return Err(error.into()),
            }
            Ok(())
        })
        .await
        .map_err(io::Error::other)??;
        recovered = true;
    }
    Ok(recovered)
}

async fn read_pointer(path: &Path) -> io::Result<Option<String>> {
    let path = path.to_owned();
    tokio::task::spawn_blocking(move || match mh_core::scoped_file::open_read(&path) {
        Ok(file) => {
            let mut text = String::new();
            file.take(POINTER_LIMIT + 1).read_to_string(&mut text)?;
            if text.len() as u64 > POINTER_LIMIT {
                return Err(io::ErrorKind::InvalidData.into());
            }
            Ok(Some(text))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    })
    .await
    .map_err(io::Error::other)?
}

async fn ensure_empty_checkout(path: &Path) -> Result<(), AcpError> {
    match mh_core::scoped_file::create_dir(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            if dunce::canonicalize(path)? == path
                && tokio::fs::read_dir(path)
                    .await?
                    .next_entry()
                    .await?
                    .is_none()
            {
                Ok(())
            } else {
                Err(AcpError::Git("The backing checkout contains other files. Preserve them before restoring the Git pointer.".into()))
            }
        }
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ensure_member_worktree, ensure_session_integration_worktree, init_git_repo,
        prune_session_worktree_checkouts,
    };

    async fn listed(repo: &Path, path: &Path) -> bool {
        let output = git_output(repo, &["worktree", "list", "--porcelain", "-z"])
            .await
            .unwrap();
        output
            .stdout
            .split(|byte| *byte == 0)
            .filter_map(|field| field.strip_prefix(b"worktree "))
            .any(|raw| Path::new(&String::from_utf8_lossy(raw).into_owned()) == path)
    }

    #[tokio::test]
    async fn recreation_and_pruning_remove_only_stale_session_worktree_metadata() {
        let temporary = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temporary.path()).unwrap();
        let repo = root.join("project");
        std::fs::create_dir(&repo).unwrap();
        std::fs::write(repo.join("original.txt"), "base").unwrap();
        init_git_repo(&repo).await.unwrap();
        let original = ensure_session_integration_worktree(&repo, "recover")
            .await
            .unwrap();
        let unrelated = ensure_session_integration_worktree(&repo, "another-session")
            .await
            .unwrap();
        let kept = root.join("saved-unrelated");
        std::fs::rename(&original.path, root.join("saved-first")).unwrap();
        std::fs::rename(&unrelated.path, &kept).unwrap();
        let recreated = ensure_session_integration_worktree(&repo, "recover")
            .await
            .unwrap();
        assert_eq!(recreated.path, original.path);
        assert_eq!(recreated.branch, original.branch);
        assert_eq!(
            std::fs::read(recreated.path.join("original.txt")).unwrap(),
            b"base"
        );
        assert!(listed(&repo, &unrelated.path).await);
        let executor = ensure_member_worktree(&repo, "recover", &recreated.branch, "claude")
            .await
            .unwrap();
        std::fs::rename(&executor.path, root.join("saved-executor")).unwrap();
        prune_session_worktree_checkouts(&repo, "recover")
            .await
            .unwrap();
        assert!(!listed(&repo, &executor.path).await);
        assert!(!listed(&repo, &recreated.path).await);
        assert!(listed(&repo, &unrelated.path).await);
        assert_eq!(std::fs::read(kept.join("original.txt")).unwrap(), b"base");
        assert!(
            git_value(&repo, &["rev-parse", "--verify", &executor.branch])
                .await
                .is_ok()
        );
    }

    #[tokio::test]
    async fn restored_pointer_recovers_only_its_own_verified_backup() {
        let temporary = tempfile::tempdir().unwrap();
        let repo = dunce::canonicalize(temporary.path()).unwrap();
        init_git_repo(&repo).await.unwrap();
        let checkout = ensure_session_integration_worktree(&repo, "recover")
            .await
            .unwrap();
        let flat = format!("refs/heads/{}", checkout.branch);
        let nested = "refs/heads/mh/recover/worktrees/integration/head";
        git_change(&repo, &["update-ref", nested, &checkout.base_commit_sha])
            .await
            .unwrap();
        git_change(&repo, &["symbolic-ref", &flat, nested])
            .await
            .unwrap();
        let parent = checkout.path.parent().unwrap();
        let pointer = checkout.path.join(".git");
        let contents = std::fs::read(&pointer).unwrap();
        let backup = parent.join(".mh-vfs-checkout-fixture");
        std::fs::create_dir(&backup).unwrap();
        std::fs::rename(&pointer, backup.join("git-pointer")).unwrap();
        std::fs::remove_dir(&checkout.path).unwrap();
        let marker = crate::virtual_worktrees::marker(&checkout.path).unwrap();
        std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
        let unrelated = parent.join(".mh-vfs-checkout-unrelated");
        std::fs::create_dir(&unrelated).unwrap();
        std::fs::write(unrelated.join("user-note"), "leave this file alone").unwrap();

        recover_checkouts(&repo, "recover", Some(&checkout.path))
            .await
            .unwrap();
        assert_eq!(std::fs::read(&pointer).unwrap(), contents);
        assert_eq!(
            git_value(&checkout.path, &["symbolic-ref", "HEAD"])
                .await
                .unwrap(),
            nested
        );
        assert!(marker.is_file());
        assert!(!backup.exists());
        assert_eq!(
            std::fs::read(unrelated.join("user-note")).unwrap(),
            b"leave this file alone"
        );
    }

    #[tokio::test]
    async fn detached_and_switched_backing_recovery_skip_malformed_sibling_pointers() {
        let temp = tempfile::tempdir().unwrap();
        let repo = dunce::canonicalize(temp.path()).unwrap();
        init_git_repo(&repo).await.unwrap();
        for (session, switch) in [
            ("detached-pointer", vec!["switch", "--detach"]),
            ("switched-pointer", vec!["switch", "-c", "foreign-backup"]),
        ] {
            let checkout = ensure_session_integration_worktree(&repo, session)
                .await
                .unwrap();
            git_change(&checkout.path, &switch).await.unwrap();
            let head = git_value(&checkout.path, &["rev-parse", "HEAD"])
                .await
                .unwrap();
            let parent = checkout.path.parent().unwrap();
            let bad = parent.join(".mh-vfs-checkout-aaa");
            let good = parent.join(".mh-vfs-checkout-good");
            std::fs::create_dir(&bad).unwrap();
            std::fs::write(bad.join("git-pointer"), [0xff, 0xfe]).unwrap();
            std::fs::create_dir(&good).unwrap();
            std::fs::rename(checkout.path.join(".git"), good.join("git-pointer")).unwrap();
            std::fs::remove_dir(&checkout.path).unwrap();
            recover_checkouts(&repo, session, Some(&checkout.path))
                .await
                .unwrap();
            let verified = super::super::verify_managed_checkout(&repo, &checkout.path)
                .await
                .unwrap();
            assert_eq!(verified.head(), head);
            assert!(!verified.is_managed_head());
            assert!(!good.exists());
            assert_eq!(
                std::fs::read(bad.join("git-pointer")).unwrap(),
                [0xff, 0xfe]
            );
        }
    }
}

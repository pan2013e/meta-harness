use super::{
    VerifiedCheckout, checkout_git, raw_git_path, verify_managed_checkout, wait_for_git,
    worker_git, worktree_has_merge,
};
use crate::AcpError;
use mh_core::{dependency_cache::BUILD_OUTPUT_DIRS, scoped_file};
use serde::Serialize;
use std::path::Path;

#[derive(Debug, Serialize)]
pub struct BuildOutput {
    pub directory: &'static str,
    pub bytes: u64,
}

/// Use the same set of Git-ignored paths for accounting and cleanup.
pub async fn list_build_outputs(checkout: &VerifiedCheckout) -> Result<Vec<BuildOutput>, AcpError> {
    let mut totals = std::collections::BTreeMap::<_, u64>::new();
    let mut command = checkout_git(
        checkout.checkout(),
        Some(checkout),
        &[],
        &[
            "--literal-pathspecs",
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "-z",
            "--",
        ],
    );
    command.args(BUILD_OUTPUT_DIRS);
    let output = wait_for_git(command, false).await?;
    if !output.status.success() {
        return Err(AcpError::Git(
            String::from_utf8_lossy(&output.stderr).trim().into(),
        ));
    }
    let root = checkout.checkout().to_owned();
    tokio::task::spawn_blocking(move || {
        for bytes in output
            .stdout
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
        {
            let path = raw_git_path(bytes)?;
            let Some(directory) = BUILD_OUTPUT_DIRS
                .iter()
                .copied()
                .find(|directory| path.starts_with(directory) && path != Path::new(directory))
            else {
                continue;
            };
            // A nested checkout can be returned as one directory by ls-files.
            // Count ordinary files only. Never follow aliases during accounting.
            let size = match scoped_file::symlink_metadata(&root.join(path)) {
                Ok(meta) if meta.is_file() => meta.len(),
                Ok(_) => continue,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
            };
            let total = totals.entry(directory).or_default();
            *total = total.saturating_add(size);
        }
        Ok(totals
            .into_iter()
            .map(|(directory, bytes)| BuildOutput { directory, bytes })
            .collect())
    })
    .await
    .map_err(std::io::Error::other)?
}

pub async fn clean_build_outputs(root: &Path, path: &Path, data: &Path) -> Result<(), AcpError> {
    let _lock = crate::virtual_worktrees::lock_checkout(path).await?;
    let verified = verify_managed_checkout(root, path).await?;
    if !verified.is_managed_head()
        || crate::virtual_worktrees::workspace(path).is_some()
        || crate::virtual_worktrees::marker(path).is_some_and(|marker| marker.exists())
        || worker_git::has_pending_stage(&verified, data)?
        || worktree_has_merge(path).await?
        || super::archive::unfinished_operation(&verified).await?
    {
        return Err(AcpError::Git(
            "Finish or recover this checkout before cleaning build outputs.".into(),
        ));
    }
    let mut command = checkout_git(
        verified.checkout(),
        Some(&verified),
        &[],
        &["--literal-pathspecs", "clean", "-f", "-d", "-X", "--"],
    );
    // Single force protects nested Git repositories. Require actual
    // directories so an ignored same-named file is left alone.
    let mut directories = Vec::new();
    for directory in BUILD_OUTPUT_DIRS {
        match scoped_file::open_directory(&verified.checkout().join(directory)) {
            Ok(_) => directories.push(directory),
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) => {}
            Err(error) => return Err(error.into()),
        }
    }
    if directories.is_empty() {
        return Ok(());
    }
    command.args(directories);
    let output = wait_for_git(command, false).await?;
    if output.status.success() {
        Ok(())
    } else {
        Err(AcpError::Git(
            String::from_utf8_lossy(&output.stderr).trim().into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worktree::{create_session_integration_worktree, git_change, init_git_repo};

    #[tokio::test]
    async fn only_ignored_build_outputs_in_the_managed_checkout_are_removed() {
        let fixture = tempfile::tempdir().unwrap();
        let root = mh_core::normalize_path(fixture.path()).unwrap();
        let project = root.join("project");
        std::fs::create_dir(&project).unwrap();
        std::fs::write(project.join(".gitignore"), "/target/\n/scratch/\n").unwrap();
        init_git_repo(&project).await.unwrap();
        std::fs::create_dir(project.join("target")).unwrap();
        std::fs::write(project.join("target/owner.txt"), "primary checkout").unwrap();
        let checkout = create_session_integration_worktree(&project, "outputs")
            .await
            .unwrap();
        for directory in ["target", "scratch", "build"] {
            std::fs::create_dir(checkout.path.join(directory)).unwrap();
        }
        std::fs::write(checkout.path.join("target/keep.txt"), "tracked").unwrap();
        git_change(&checkout.path, &["add", "-f", "target/keep.txt"])
            .await
            .unwrap();
        std::fs::write(checkout.path.join("target/cache"), "build output").unwrap();
        std::fs::write(checkout.path.join("scratch/draft"), "ignored draft").unwrap();
        std::fs::write(checkout.path.join("build/draft"), "untracked draft").unwrap();
        let verified = verify_managed_checkout(&project, &checkout.path)
            .await
            .unwrap();
        let outputs = list_build_outputs(&verified).await.unwrap();
        assert_eq!(outputs.len(), 1);
        assert_eq!(outputs[0].directory, "target");
        assert_eq!(outputs[0].bytes, 12);
        clean_build_outputs(&project, &checkout.path, &root.join("data"))
            .await
            .unwrap();
        assert!(list_build_outputs(&verified).await.unwrap().is_empty());
        for relative in ["target/keep.txt", "scratch/draft", "build/draft"] {
            assert!(checkout.path.join(relative).is_file(), "{relative}");
        }
        assert!(project.join("target/owner.txt").is_file());
    }
}

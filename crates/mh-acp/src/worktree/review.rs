use std::path::{Path, PathBuf};
use std::process::Stdio;

use serde::Serialize;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, copy, sink};
use tokio::process::Command;

use super::{SessionDiffReport, project_checkout, workspace_git, workspace_git_with_config};
use crate::AcpError;
use mh_core::DiffStat;

const MAX_DIFF_BYTES: usize = 256 * 1024;

#[derive(Debug, Serialize)]
pub struct SessionDiffSummary {
    pub integration_branch: String,
    pub ahead_commits: u32,
    pub diff_stat: DiffStat,
}

pub async fn get_session_diff_summary(
    project_root: &Path,
    worktree: &Path,
    base_branch: Option<&str>,
    base_commit: Option<&str>,
    integration_branch: &str,
) -> Result<SessionDiffSummary, AcpError> {
    if crate::ssh_worktrees::is_remote(project_root) {
        return crate::ssh_worktrees::review_diff(
            project_root,
            worktree,
            base_branch,
            base_commit,
            integration_branch,
            false,
        )
        .await
        .map(|report| SessionDiffSummary {
            integration_branch: report.integration_branch,
            ahead_commits: report.ahead_commits,
            diff_stat: report.diff_stat,
        });
    }
    let review = Review::open(project_root, worktree, base_branch, base_commit).await?;
    review.summary(integration_branch).await
}

pub async fn get_session_diff(
    project_root: &Path,
    worktree: &Path,
    base_branch: Option<&str>,
    base_commit: Option<&str>,
    integration_branch: &str,
) -> Result<SessionDiffReport, AcpError> {
    if crate::ssh_worktrees::is_remote(project_root) {
        return crate::ssh_worktrees::review_diff(
            project_root,
            worktree,
            base_branch,
            base_commit,
            integration_branch,
            true,
        )
        .await;
    }
    let review = Review::open(project_root, worktree, base_branch, base_commit).await?;
    let (summary, (unified_diff, truncated), checkout) = tokio::try_join!(
        review.summary(integration_branch),
        git_prefix(
            review.command(&["diff", "--no-color", &review.base, "--"]),
            MAX_DIFF_BYTES
        ),
        project_checkout(project_root, base_branch, &review.base),
    )?;
    Ok(SessionDiffReport {
        integration_branch: summary.integration_branch,
        base_branch: base_branch.unwrap_or(&review.base).to_owned(),
        base_commit_sha: review.base,
        project_checkout: checkout,
        ahead_commits: summary.ahead_commits,
        diff_stat: summary.diff_stat,
        unified_diff,
        truncated,
    })
}

struct Review<'a> {
    worktree: &'a Path,
    base: String,
    temporary: Option<TempDir>,
}

impl<'a> Review<'a> {
    async fn open(
        project_root: &Path,
        worktree: &'a Path,
        base_branch: Option<&str>,
        base_commit: Option<&str>,
    ) -> Result<Self, AcpError> {
        let base = match base_commit {
            Some(sha) => sha.to_owned(),
            None => git_text(workspace_git(
                project_root,
                &["rev-parse", "--verify", base_branch.unwrap_or("HEAD")],
            ))
            .await?
            .trim_end()
            .to_owned(),
        };
        let mut review = Self {
            worktree,
            base,
            temporary: None,
        };
        let (_, has_untracked) = git_prefix(
            review.command(&[
                "ls-files",
                "--others",
                "--exclude-standard",
                "--directory",
                "--no-empty-directory",
                "-z",
            ]),
            0,
        )
        .await?;
        if has_untracked {
            // Use an independent index so even currently untracked files participate in
            // Git's rename and binary detection. Intent-to-add needs no content blobs.
            let index_cmd =
                review.command(&["rev-parse", "--path-format=absolute", "--git-path", "index"]);
            let objects_cmd = review.command(&[
                "rev-parse",
                "--path-format=absolute",
                "--git-path",
                "objects",
            ]);
            let (index, objects) = tokio::try_join!(git_path(index_cmd), git_path(objects_cmd))?;
            let temp = tempfile::tempdir()?;
            let info = temp.path().join("objects/info");
            tokio::fs::create_dir_all(&info).await?;
            tokio::fs::write(info.join("alternates"), alternate_record(&objects)).await?;
            let copied = tokio::fs::copy(index, temp.path().join("index")).await;
            review.temporary = Some(temp);
            if let Err(error) = copied {
                if error.kind() != std::io::ErrorKind::NotFound {
                    return Err(error.into());
                }
                git_text(review.command(&["read-tree", "HEAD"])).await?;
            }
            // Read an existing split index, but never write sharedindex files into the repository.
            // Out-of-cone files need individual entries even if the real index
            // represents the surrounding directory with a single sparse entry.
            let add = ["add", "--intent-to-add", "--all"];
            let mut cmd = review.command(&add);
            cmd.args(["--sparse", "--", "."]);
            match git_text(cmd).await {
                Err(AcpError::Git(message))
                    if message.lines().next().is_some_and(|line| {
                        line.contains("unknown option") && line.contains("sparse")
                    }) =>
                {
                    // Git before 2.34 has no --sparse option and its add command already
                    // accepts out-of-cone paths.
                    let mut cmd = review.command(&add);
                    cmd.args(["--", "."]);
                    git_text(cmd).await?;
                }
                result => {
                    result?;
                }
            }
        }
        Ok(review)
    }

    fn command(&self, args: &[&str]) -> Command {
        let config: &[&str] = if self.temporary.is_some() {
            &["core.splitIndex=false", "index.sparse=false"]
        } else {
            &[]
        };
        let mut cmd = workspace_git_with_config(self.worktree, config, args);
        cmd.env("GIT_OPTIONAL_LOCKS", "0").env("LC_ALL", "C");
        if let Some(temp) = &self.temporary {
            cmd.env(
                "GIT_INDEX_FILE",
                dunce::simplified(&temp.path().join("index")),
            );
            cmd.env(
                "GIT_OBJECT_DIRECTORY",
                dunce::simplified(&temp.path().join("objects")),
            );
        }
        cmd
    }

    async fn summary(&self, integration_branch: &str) -> Result<SessionDiffSummary, AcpError> {
        let range = format!("{}..{integration_branch}", self.base);
        let (count, changes) = tokio::try_join!(
            git_text(self.command(&["rev-list", "--count", &range])),
            git_text(self.command(&["diff", "--no-color", "--shortstat", &self.base, "--"])),
        )?;
        let mut diff_stat = DiffStat::default();
        for field in changes.trim().split(',').filter(|field| !field.is_empty()) {
            let mut words = field.split_whitespace();
            let count = words
                .next()
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| AcpError::Git(format!("Invalid Git diff totals: {field}")))?;
            match words.next() {
                Some("file" | "files") => diff_stat.files_changed = count,
                Some("insertion(+)" | "insertions(+)") => diff_stat.insertions = count,
                Some("deletion(-)" | "deletions(-)") => diff_stat.deletions = count,
                _ => return Err(AcpError::Git(format!("Invalid Git diff totals: {field}"))),
            }
        }
        Ok(SessionDiffSummary {
            integration_branch: integration_branch.to_owned(),
            ahead_commits: count
                .trim()
                .parse()
                .map_err(|_| AcpError::Git("Invalid Git commit count".into()))?,
            diff_stat,
        })
    }
}

/// Git reads one path per line from objects/info/alternates and accepts C-style
/// quoted paths. Keep arbitrary Unix path bytes intact through both layers.
fn alternate_record(path: &Path) -> Vec<u8> {
    let bytes = path.as_os_str().as_encoded_bytes();
    let mut record = Vec::with_capacity(bytes.len() + 3);
    record.push(b'"');
    for &byte in bytes {
        match byte {
            b'"' | b'\\' => record.extend([b'\\', byte]),
            b'\n' => record.extend(*b"\\n"),
            b'\r' => record.extend(*b"\\r"),
            b'\t' => record.extend(*b"\\t"),
            _ => record.push(byte),
        }
    }
    record.extend(*b"\"\n");
    record
}

pub(super) async fn git_path(cmd: Command) -> Result<PathBuf, AcpError> {
    let (mut bytes, truncated) = git_prefix_bytes(cmd, 64 * 1024).await?;
    if truncated || bytes.pop() != Some(b'\n') {
        return Err(AcpError::Git("Invalid Git metadata path".into()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        Ok(std::ffi::OsString::from_vec(bytes).into())
    }
    #[cfg(windows)]
    {
        if bytes.last() == Some(&b'\r') {
            bytes.pop();
        }
        String::from_utf8(bytes)
            .map(PathBuf::from)
            .map_err(|_| AcpError::Git("Invalid UTF-8 in Git metadata path".into()))
    }
}

async fn git_text(cmd: Command) -> Result<String, AcpError> {
    let (text, truncated) = git_prefix(cmd, 64 * 1024).await?;
    if truncated {
        return Err(AcpError::Git(
            "Unexpectedly large Git metadata response".into(),
        ));
    }
    Ok(text)
}

// Stop Git as soon as it has emitted the requested prefix. Compute totals with a
// separate command so truncating a patch cannot affect file or line counts.
pub(super) async fn git_prefix(cmd: Command, limit: usize) -> Result<(String, bool), AcpError> {
    let (bytes, truncated) = git_prefix_bytes(cmd, limit).await?;
    let mut text = String::from_utf8_lossy(&bytes).into_owned();
    let cut = text.floor_char_boundary(limit.min(text.len()));
    let truncated = truncated || cut < text.len();
    text.truncate(cut);
    Ok((text, truncated))
}

async fn git_prefix_bytes(mut cmd: Command, limit: usize) -> Result<(Vec<u8>, bool), AcpError> {
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    // workspace_git already configured the worker signal scope.
    crate::platform::prepare_process_tree(&mut cmd);
    let mut child = cmd.spawn()?;
    let mut tree = crate::platform::ProcessTreeGuard::attach(&child);
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| AcpError::Git("Missing Git stdout".into()))?;
    let mut stderr = child
        .stderr
        .take()
        .ok_or_else(|| AcpError::Git("Missing Git stderr".into()))?;
    let read_output = async {
        let mut bytes = Vec::new();
        stdout
            .take((limit + 1) as u64)
            .read_to_end(&mut bytes)
            .await?;
        let truncated = bytes.len() > limit;
        if truncated {
            tree.kill_tree();
            let _ = child.start_kill();
            bytes.truncate(limit);
        }
        let status = child.wait().await?;
        Ok::<_, std::io::Error>((status, bytes, truncated))
    };
    let read_error = async {
        let mut detail = Vec::new();
        (&mut stderr).take(8192).read_to_end(&mut detail).await?;
        copy(&mut stderr, &mut sink()).await?;
        Ok::<_, std::io::Error>(detail)
    };
    let ((status, bytes, truncated), detail) = tokio::try_join!(read_output, read_error)?;
    if !truncated && !status.success() {
        return Err(AcpError::Git(
            String::from_utf8_lossy(&detail).trim().to_owned(),
        ));
    }
    Ok((bytes, truncated))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worktree::{
        ensure_session_integration_worktree, git_change, git_output, init_git_repo,
    };

    #[tokio::test]
    async fn review_includes_untracked_files_outside_a_sparse_index_cone() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        for name in ["included", "excluded"] {
            std::fs::create_dir(root.join(name)).unwrap();
            std::fs::write(root.join(name).join("tracked"), "original\n").unwrap();
        }
        init_git_repo(root).await.unwrap();
        git_change(
            root,
            &[
                "sparse-checkout",
                "set",
                "--cone",
                "--sparse-index",
                "included",
            ],
        )
        .await
        .unwrap();
        std::fs::create_dir_all(root.join("excluded")).unwrap();
        std::fs::write(root.join("excluded/new"), "one\ntwo\n").unwrap();
        let index = std::fs::read(root.join(".git/index")).unwrap();
        let report = get_session_diff(root, root, Some("main"), Some("HEAD"), "HEAD")
            .await
            .unwrap();
        assert_eq!(report.diff_stat.files_changed, 1);
        assert_eq!(report.diff_stat.insertions, 2);
        assert!(report.unified_diff.contains("b/excluded/new"));
        assert_eq!(std::fs::read(root.join(".git/index")).unwrap(), index);
        assert!(!root.join("excluded/tracked").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn review_preserves_unix_metadata_paths_in_alternate_object_records() {
        use std::os::unix::ffi::OsStrExt;
        let project = tempfile::tempdir().unwrap();
        // APFS requires valid UTF-8. Both fixtures exercise Git's line and quote
        // escaping, while the Linux fixture also exercises non-UTF-8 path bytes.
        #[cfg(target_os = "linux")]
        let name = std::ffi::OsStr::from_bytes(b"repo\n\xff\"\\");
        #[cfg(not(target_os = "linux"))]
        let name = std::ffi::OsStr::from_bytes("repo\n資料\"\\".as_bytes());
        let root = project.path().join(name);
        std::fs::create_dir(&root).unwrap();
        git_change(&root, &["init", "-b", "main"]).await.unwrap();
        git_change(
            &root,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@localhost",
                "commit",
                "--allow-empty",
                "-m",
                "base",
            ],
        )
        .await
        .unwrap();
        std::fs::write(root.join("untracked"), "new file\n").unwrap();
        let index = git_path(workspace_git(
            &root,
            &["rev-parse", "--path-format=absolute", "--git-path", "index"],
        ))
        .await
        .unwrap();
        assert_eq!(index, dunce::canonicalize(root.join(".git/index")).unwrap());
        let report = get_session_diff(&root, &root, Some("main"), Some("HEAD"), "HEAD")
            .await
            .unwrap();
        assert_eq!(report.diff_stat.insertions, 1);
        assert!(report.unified_diff.contains("+new file"));
    }

    #[tokio::test]
    async fn review_limits_the_patch_and_leaves_large_new_files_out_of_git_storage() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        init_git_repo(root).await.unwrap();
        let checkout = ensure_session_integration_worktree(root, "large")
            .await
            .unwrap();
        let worktree = &checkout.path;
        git_change(worktree, &["config", "core.splitIndex", "true"])
            .await
            .unwrap();
        git_change(worktree, &["update-index", "--split-index"])
            .await
            .unwrap();
        let git_dir = dunce::canonicalize(
            String::from_utf8(
                git_output(worktree, &["rev-parse", "--absolute-git-dir"])
                    .await
                    .unwrap()
                    .stdout,
            )
            .unwrap()
            .trim_end(),
        )
        .unwrap();
        let original_index = std::fs::read(git_dir.join("index")).unwrap();
        let shared_indexes = || {
            std::fs::read_dir(&git_dir)
                .unwrap()
                .flatten()
                .filter(|entry| {
                    entry
                        .file_name()
                        .to_string_lossy()
                        .starts_with("sharedindex.")
                })
                .count()
        };
        let original_shared = shared_indexes();
        std::fs::write(worktree.join("notes"), "élève notes\n".repeat(50_000)).unwrap();
        std::fs::write(worktree.join("binary"), [0u8; 4096]).unwrap();

        let report = get_session_diff(
            root,
            worktree,
            checkout.base_branch.as_deref(),
            Some(&checkout.base_commit_sha),
            &checkout.branch,
        )
        .await
        .unwrap();
        assert!(report.truncated);
        assert!(report.unified_diff.len() <= MAX_DIFF_BYTES);
        assert_eq!(report.diff_stat.files_changed, 2);
        assert_eq!(report.diff_stat.insertions, 50_000);
        let summary = get_session_diff_summary(
            root,
            worktree,
            checkout.base_branch.as_deref(),
            Some(&checkout.base_commit_sha),
            &checkout.branch,
        )
        .await
        .unwrap();
        assert_eq!(summary.diff_stat.insertions, report.diff_stat.insertions);
        assert_eq!(
            summary.diff_stat.files_changed,
            report.diff_stat.files_changed
        );
        assert_eq!(
            std::fs::read(git_dir.join("index")).unwrap(),
            original_index
        );
        assert_eq!(shared_indexes(), original_shared);
        let hash = git_text(workspace_git(worktree, &["hash-object", "notes"]))
            .await
            .unwrap();
        assert!(
            !git_output(worktree, &["cat-file", "-e", hash.trim_end()])
                .await
                .unwrap()
                .status
                .success()
        );
    }
}

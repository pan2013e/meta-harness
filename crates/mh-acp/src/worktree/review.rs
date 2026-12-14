use std::path::{Path, PathBuf};
use std::process::Stdio;

use serde::{Deserialize, Serialize};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, copy, sink};
use tokio::process::Command;

use super::{
    SessionDiffReport, VerifiedCheckout, checkout_git, metadata::managed_root, project_checkout,
    verify_managed_checkout, workspace_git,
};
use crate::AcpError;
use mh_core::DiffStat;

pub(crate) const MAX_DIFF_BYTES: usize = 256 * 1024;
pub(crate) const MAX_FILE_BYTES: usize = 2 * 1024 * 1024;
pub(crate) const MAX_MANIFEST_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChangedFile {
    pub path: String,
    pub old_path: Option<String>,
    pub status: char,
    pub additions: u32,
    pub deletions: u32,
    pub binary: bool,
    /// What this review saw on disk. Discarding the change needs it back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct FileDiff {
    pub path: String,
    pub old_path: Option<String>,
    pub binary: bool,
    pub truncated: bool,
    pub original_content: Option<String>,
    pub modified_content: Option<String>,
    pub unified_diff: String,
}

pub(crate) fn changed_files(names: &str, counts: &str) -> Vec<ChangedFile> {
    let mut stats = std::collections::HashMap::new();
    let mut records = counts.split_terminator('\0');
    while let Some(record) = records.next() {
        let mut fields = record.splitn(3, '\t');
        let (Some(add), Some(delete), Some(path)) = (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let path = if path.is_empty() {
            records.next();
            records.next().unwrap_or_default()
        } else {
            path
        };
        stats.insert(
            path,
            (
                add.parse().unwrap_or(0),
                delete.parse().unwrap_or(0),
                add == "-",
            ),
        );
    }
    let mut records = names.split_terminator('\0');
    let mut files = Vec::new();
    while let Some(status) = records.next().and_then(|status| status.chars().next()) {
        let Some(first) = records.next() else {
            break;
        };
        let (path, old_path) = if matches!(status, 'R' | 'C') {
            let Some(new) = records.next() else {
                break;
            };
            (new, Some(first.to_owned()))
        } else {
            (first, None)
        };
        let (additions, deletions, binary) = stats.get(path).copied().unwrap_or_default();
        files.push(ChangedFile {
            path: path.to_owned(),
            old_path,
            status,
            additions,
            deletions,
            binary,
            fingerprint: None,
        });
    }
    files
}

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

pub async fn get_committed_session_diff(
    project_root: &Path,
    worktree: &Path,
    base_branch: Option<&str>,
    base: &str,
    head: &str,
    integration_branch: &str,
) -> Result<SessionDiffReport, AcpError> {
    let review = Review::open_pinned(project_root, worktree, base, head).await?;
    review
        .report(project_root, base_branch, integration_branch)
        .await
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
    review
        .report(project_root, base_branch, integration_branch)
        .await
}

impl Review<'_> {
    async fn report(
        &self,
        project_root: &Path,
        base_branch: Option<&str>,
        integration_branch: &str,
    ) -> Result<SessionDiffReport, AcpError> {
        let review = self;
        let files = review.fingerprints(review.manifest().await?).await?;
        let (summary, (unified_diff, truncated), checkout) = tokio::try_join!(
            review.summary(integration_branch),
            git_prefix(review.diff_command(&["--no-color"], &[]), MAX_DIFF_BYTES),
            project_checkout(project_root, base_branch, &review.base),
        )?;
        Ok(SessionDiffReport {
            integration_branch: summary.integration_branch,
            base_branch: base_branch.unwrap_or(&review.base).to_owned(),
            base_commit_sha: review.base.clone(),
            project_checkout: checkout,
            ahead_commits: summary.ahead_commits,
            diff_stat: summary.diff_stat,
            unified_diff,
            truncated,
            files,
        })
    }
}

pub async fn get_file_diff(
    repo: &Path,
    root: &Path,
    base_branch: Option<&str>,
    base_commit: Option<&str>,
    integration: &str,
    path: &str,
) -> Result<FileDiff, AcpError> {
    if path.is_empty() || !super::files::valid_path(path) {
        return Err(AcpError::Git("Choose a relative workspace file.".into()));
    }
    if crate::ssh_worktrees::is_remote(repo) {
        return crate::ssh_worktrees::review_diff_file(
            repo,
            root,
            base_branch,
            base_commit,
            integration,
            path,
        )
        .await;
    }
    let review = Review::open(repo, root, base_branch, base_commit).await?;
    review.file(path).await
}

/// Serve a pinned review from immutable commit objects, even if a file is being edited.
pub async fn get_committed_file_diff(
    repo: &Path,
    root: &Path,
    base: &str,
    head: &str,
    path: &str,
) -> Result<FileDiff, AcpError> {
    if path.is_empty() || !super::files::valid_path(path) {
        return Err(AcpError::Git("Choose a relative workspace file.".into()));
    }
    let review = Review::open_pinned(repo, root, base, head).await?;
    review.file(path).await
}

impl Review<'_> {
    async fn file(&self, path: &str) -> Result<FileDiff, AcpError> {
        let review = self;
        let item = review
            .manifest()
            .await?
            .into_iter()
            .find(|entry| entry.path == path)
            .ok_or_else(|| AcpError::Git("The file is not in the current diff.".into()))?;
        let mut paths = vec![path];
        if let Some(old) = item.old_path.as_deref() {
            paths.push(old);
        }
        let mut command = review.diff_command(&["--no-color"], &paths);
        command.env("GIT_LITERAL_PATHSPECS", "1");
        let (unified_diff, mut truncated) = git_prefix(command, MAX_DIFF_BYTES).await?;
        let mut binary = item.binary;
        let mut original_content = None;
        let mut modified_content = None;
        if !binary && item.status != 'A' {
            let old = item.old_path.as_deref().unwrap_or(path);
            let mut command = review.command(&["ls-tree", "-z", &review.base, "--", old]);
            command.env("GIT_LITERAL_PATHSPECS", "1");
            let entry = git_text(command).await?;
            if regular_tree_entry(&entry) {
                let reference = format!("{}:{old}", review.base);
                let (bytes, clipped) =
                    git_prefix_bytes(review.command(&["show", &reference]), MAX_FILE_BYTES).await?;
                truncated |= clipped;
                original_content = text_content(bytes, clipped);
                binary |= original_content.is_none();
            }
        }
        if !binary && item.status != 'D' {
            let content = if let Some(head) = review.head {
                let mut command = review.command(&["ls-tree", "-z", head, "--", path]);
                command.env("GIT_LITERAL_PATHSPECS", "1");
                if regular_tree_entry(&git_text(command).await?) {
                    let reference = format!("{head}:{path}");
                    let (bytes, clipped) =
                        git_prefix_bytes(review.command(&["show", &reference]), MAX_FILE_BYTES)
                            .await?;
                    Some((text_content(bytes, clipped), clipped))
                } else {
                    None
                }
            } else {
                workspace_diff_content(review.worktree, path).await?
            };
            if let Some((text, clipped)) = content {
                truncated |= clipped;
                binary |= text.is_none();
                modified_content = text;
            }
        }
        Ok(FileDiff {
            path: item.path,
            old_path: item.old_path,
            binary,
            truncated,
            original_content,
            modified_content,
            unified_diff,
        })
    }
}

pub(crate) fn regular_tree_entry(entry: &str) -> bool {
    matches!(
        entry.split_ascii_whitespace().next(),
        Some("100644" | "100755")
    )
}

pub(crate) async fn workspace_diff_content(
    root: &Path,
    path: &str,
) -> Result<Option<(Option<String>, bool)>, AcpError> {
    let regular = if let Some(workspace) = crate::virtual_worktrees::workspace(root) {
        let relative = mh_vfs::RelPath::try_from(path.to_owned())
            .map_err(crate::virtual_worktrees::vfs_error)?;
        workspace
            .lookup(&relative)
            .map_err(crate::virtual_worktrees::vfs_error)?
            .kind
            == mh_vfs::EntryKind::File
    } else {
        let path = mh_core::normalize_path(root)?.join(path);
        mh_core::scoped_file::symlink_metadata(&path)?.is_file()
    };
    if !regular {
        return Ok(None);
    }
    let file = super::files::open_workspace_file(root, path).await?;
    let mut bytes = Vec::new();
    tokio::fs::File::from_std(file)
        .take((MAX_FILE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .await?;
    let clipped = bytes.len() > MAX_FILE_BYTES;
    bytes.truncate(MAX_FILE_BYTES);
    Ok(Some((text_content(bytes, clipped), clipped)))
}

pub(crate) fn text_content(bytes: Vec<u8>, truncated: bool) -> Option<String> {
    if bytes.contains(&0) {
        return None;
    }
    match String::from_utf8(bytes) {
        Ok(text) => Some(text),
        Err(error) if truncated && error.utf8_error().error_len().is_none() => {
            let length = error.utf8_error().valid_up_to();
            let mut bytes = error.into_bytes();
            bytes.truncate(length);
            String::from_utf8(bytes).ok()
        }
        Err(_) => None,
    }
}

/// The commit a live session review compares against.
pub(super) async fn session_base(
    project_root: &Path,
    base_branch: Option<&str>,
    base_commit: Option<&str>,
) -> Result<String, AcpError> {
    match base_commit {
        Some(sha) => Ok(sha.to_owned()),
        None => Ok(git_text(workspace_git(
            project_root,
            &["rev-parse", "--verify", base_branch.unwrap_or("HEAD")],
        ))
        .await?
        .trim_end()
        .to_owned()),
    }
}

struct Review<'a> {
    worktree: &'a Path,
    verified: Option<VerifiedCheckout>,
    base: String,
    head: Option<&'a str>,
    temporary: Option<TempDir>,
}

impl<'a> Review<'a> {
    async fn open_pinned(
        project: &Path,
        worktree: &'a Path,
        base: &str,
        head: &'a str,
    ) -> Result<Self, AcpError> {
        if ![base, head].into_iter().all(|sha| {
            matches!(sha.len(), 40 | 64) && sha.bytes().all(|byte| byte.is_ascii_hexdigit())
        }) {
            return Err(AcpError::Git("Choose valid review commits.".into()));
        }
        Ok(Self {
            worktree,
            verified: Some(verify_managed_checkout(project, worktree).await?),
            base: base.to_owned(),
            temporary: None,
            head: Some(head),
        })
    }

    async fn open(
        project_root: &Path,
        worktree: &'a Path,
        base_branch: Option<&str>,
        base_commit: Option<&str>,
    ) -> Result<Self, AcpError> {
        let verified = if managed_root(worktree).is_some() {
            Some(verify_managed_checkout(project_root, worktree).await?)
        } else {
            None
        };
        let base = session_base(project_root, base_branch, base_commit).await?;
        let mut review = Self {
            worktree,
            verified,
            base,
            head: None,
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
            let destination = temp.path().join("index");
            let copied = if let Some(verified) = &review.verified {
                if index != verified.git_dir().join("index")
                    || objects != verified.common_dir().join("objects")
                {
                    return Err(AcpError::Git(
                        "Unexpected managed Git index or object directory.".into(),
                    ));
                }
                tokio::task::spawn_blocking(move || {
                    let mut source = mh_core::scoped_file::open_read(&index)?;
                    let mut target = std::fs::File::create(destination)?;
                    std::io::copy(&mut source, &mut target)
                })
                .await
                .map_err(std::io::Error::other)?
            } else {
                tokio::fs::copy(index, destination).await
            };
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
        let directory = self
            .verified
            .as_ref()
            .map_or(self.worktree, VerifiedCheckout::checkout);
        let mut cmd = checkout_git(directory, self.verified.as_ref(), config, args);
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

    async fn fingerprints(&self, files: Vec<ChangedFile>) -> Result<Vec<ChangedFile>, AcpError> {
        let Some(verified) = &self.verified else {
            return Ok(files);
        };
        let head = self.head.unwrap_or(verified.head());
        let mut files = super::discard::add_fingerprints(verified, &self.base, head, files).await?;
        // A pinned review shows committed content. An edit on disk was not reviewed.
        if self.head.is_some()
            && super::clean_worktree_head(self.worktree)
                .await
                .ok()
                .as_deref()
                != Some(head)
        {
            for file in &mut files {
                file.fingerprint = None;
            }
        }
        Ok(files)
    }

    async fn manifest(&self) -> Result<Vec<ChangedFile>, AcpError> {
        let ((names, names_truncated), (counts, counts_truncated)) = tokio::try_join!(
            git_prefix(
                self.diff_command(&["--name-status", "-z"], &[]),
                MAX_MANIFEST_BYTES
            ),
            git_prefix(
                self.diff_command(&["--numstat", "-z"], &[]),
                MAX_MANIFEST_BYTES
            ),
        )?;
        if names_truncated || counts_truncated {
            return Err(AcpError::Git(
                "The changed-file manifest exceeds the review limit.".into(),
            ));
        }
        Ok(changed_files(&names, &counts))
    }

    fn diff_command(&self, options: &[&str], paths: &[&str]) -> Command {
        let mut args = vec!["diff"];
        args.extend(options.iter().copied());
        args.push(&self.base);
        args.extend(self.head);
        args.push("--");
        args.extend(paths.iter().copied());
        self.command(&args)
    }

    async fn summary(&self, integration_branch: &str) -> Result<SessionDiffSummary, AcpError> {
        let range = format!("{}..{}", self.base, self.head.unwrap_or(integration_branch));
        let (count, changes) = tokio::try_join!(
            git_text(self.command(&["rev-list", "--count", &range])),
            git_text(self.diff_command(&["--no-color", "--shortstat"], &[])),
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

pub(super) async fn git_prefix_bytes(
    mut cmd: Command,
    limit: usize,
) -> Result<(Vec<u8>, bool), AcpError> {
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

    #[test]
    fn changed_file_manifest_preserves_renames_and_binary_files() {
        let names = "A\0created.txt\0R100\0old.rs\0new.rs\0M\0image.png\0";
        let stats = "2\t0\tcreated.txt\0".to_owned() + "0\t0\t\0old.rs\0new.rs\0-\t-\timage.png\0";
        let files = changed_files(names, &stats);
        assert_eq!(files.len(), 3);
        assert_eq!(files[0].additions, 2);
        assert_eq!(files[1].old_path.as_deref(), Some("old.rs"));
        assert_eq!(files[1].path, "new.rs");
        assert!(files[2].binary);
    }

    #[tokio::test]
    async fn managed_review_explicitly_pins_the_verified_checkout_and_metadata() {
        let project = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(project.path()).unwrap();
        init_git_repo(&root).await.unwrap();
        let checkout = ensure_session_integration_worktree(&root, "review-boundary")
            .await
            .unwrap();
        let review = Review::open(&root, &checkout.path, None, Some(&checkout.base_commit_sha))
            .await
            .unwrap();
        let verified = review.verified.as_ref().unwrap();
        let command = review.command(&["diff", "HEAD"]);
        let args = command.as_std().get_args().collect::<Vec<_>>();
        for (option, path) in [
            ("--git-dir", verified.git_dir()),
            ("--work-tree", verified.checkout()),
        ] {
            assert!(args.windows(2).any(|pair| {
                pair[0] == option && pair[1] == dunce::simplified(path).as_os_str()
            }));
        }
    }

    #[tokio::test]
    async fn per_file_diff_returns_both_sides_for_each_change_kind() {
        let project = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(project.path()).unwrap();
        for (name, content) in [
            ("modified.txt", "old content"),
            ("old-name.txt", "renamed file"),
            ("removed.txt", "removed content"),
        ] {
            std::fs::write(root.join(name), content).unwrap();
        }
        init_git_repo(&root).await.unwrap();
        let checkout = ensure_session_integration_worktree(&root, "file-diff")
            .await
            .unwrap();
        std::fs::write(checkout.path.join("added.txt"), "new file").unwrap();
        std::fs::write(checkout.path.join("modified.txt"), "new content").unwrap();
        std::fs::write(checkout.path.join("bytes.bin"), [0, 42, 0]).unwrap();
        git_change(&checkout.path, &["mv", "old-name.txt", "renamed.txt"])
            .await
            .unwrap();
        git_change(&checkout.path, &["rm", "removed.txt"])
            .await
            .unwrap();

        for (name, prior, current, old_path) in [
            ("added.txt", None, Some("new file"), None),
            (
                "modified.txt",
                Some("old content"),
                Some("new content"),
                None,
            ),
            (
                "renamed.txt",
                Some("renamed file"),
                Some("renamed file"),
                Some("old-name.txt"),
            ),
            ("removed.txt", Some("removed content"), None, None),
            ("bytes.bin", None, None, None),
        ] {
            let file = get_file_diff(
                &root,
                &checkout.path,
                None,
                Some(&checkout.base_commit_sha),
                &checkout.branch,
                name,
            )
            .await
            .unwrap();
            assert_eq!(file.path, name);
            assert_eq!(file.old_path.as_deref(), old_path);
            assert_eq!(file.original_content.as_deref(), prior);
            assert_eq!(file.modified_content.as_deref(), current);
            assert_eq!(file.binary, name == "bytes.bin");
            assert!(!file.truncated);
        }
        assert!(
            get_file_diff(
                &root,
                &checkout.path,
                None,
                Some(&checkout.base_commit_sha),
                &checkout.branch,
                "../outside.txt"
            )
            .await
            .is_err()
        );
    }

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

    #[cfg(unix)]
    #[tokio::test]
    async fn per_file_review_shows_symlink_patch_without_reading_its_target() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        init_git_repo(root).await.unwrap();
        std::os::unix::fs::symlink("previous-target", root.join("link")).unwrap();
        git_change(root, &["add", "link"]).await.unwrap();
        git_change(
            root,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@localhost",
                "commit",
                "-m",
                "Add a link",
            ],
        )
        .await
        .unwrap();
        let checkout = ensure_session_integration_worktree(root, "links")
            .await
            .unwrap();
        std::fs::remove_file(checkout.path.join("link")).unwrap();
        std::os::unix::fs::symlink("next-target", checkout.path.join("link")).unwrap();
        let diff = get_file_diff(
            root,
            &checkout.path,
            Some("main"),
            Some("HEAD"),
            &checkout.branch,
            "link",
        )
        .await
        .unwrap();
        assert!(diff.unified_diff.contains("+next-target"));
        assert!(diff.unified_diff.contains("-previous-target"));
        assert!(!diff.binary);
        assert!(diff.original_content.is_none());
        assert!(diff.modified_content.is_none());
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
        assert_eq!(report.files.len(), 2);
        assert!(
            report
                .files
                .iter()
                .any(|file| file.path == "binary" && file.binary)
        );
        assert!(
            report
                .files
                .iter()
                .any(|file| file.path == "notes" && file.additions == 50_000)
        );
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

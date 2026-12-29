//! Discard one reviewed change from the integration checkout.
//!
//! A review hands out a fingerprint of each changed path, covering the file on
//! disk and what is staged for it. Discarding needs that fingerprint back, so
//! content the user has not reviewed is never replaced.
//!
//! Nothing here overwrites a file. The base version is prepared under a temporary
//! name, the reviewed file moves aside, and the base version takes the free name.
//! The commit is built from Git objects, so an edit that lands meanwhile is neither
//! committed nor lost. Git's index stays locked throughout and is replaced last.

mod checkout;

use std::{io, path::Path};

use checkout::{Checkout, Kind};
use mh_core::scoped_file;
use mh_vfs::RelPath;

use super::{
    PromotionIndex, VerifiedCheckout, checkout_git,
    files::valid_path,
    git_command_with_stdin,
    review::{self, ChangedFile, git_prefix},
    verify_managed_checkout,
};
use crate::{AcpError, virtual_worktrees};

#[derive(Debug, Clone, PartialEq, Eq)]
enum PathState {
    Absent,
    File {
        executable: bool,
        digest: String,
    },
    Symlink(String),
    /// A folder or special file has this name.
    Other,
    /// This parent is no longer a folder.
    Blocked(String),
}

/// Parent folders of a relative path, nearest the root first.
fn parents(relative: &str) -> impl DoubleEndedIterator<Item = &str> {
    relative.match_indices('/').map(|(end, _)| &relative[..end])
}

fn path_state(root: &Checkout, relative: &str) -> io::Result<PathState> {
    let metadata = |path: &str| match root.kind(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        result => result.map(Some),
    };
    for parent in parents(relative) {
        match metadata(parent)? {
            None => return Ok(PathState::Absent),
            Some(Kind::Directory) => {}
            Some(_) => return Ok(PathState::Blocked(parent.to_owned())),
        }
    }
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    match metadata(relative)? {
        None => Ok(PathState::Absent),
        Some(Kind::Symlink) => {
            let target = root.read_link(relative)?;
            hash.update(&target);
            Ok(PathState::Symlink(hex::encode(hash.finish())))
        }
        Some(Kind::File) => {
            let mut file = root.open_read(relative)?;
            #[cfg(unix)]
            let executable = {
                use std::os::unix::fs::PermissionsExt;
                file.metadata()?.permissions().mode() & 0o100 != 0
            };
            #[cfg(not(unix))]
            let executable = false;
            let mut buffer = vec![0; 64 * 1024];
            loop {
                match io::Read::read(&mut file, &mut buffer)? {
                    0 => break,
                    read => hash.update(&buffer[..read]),
                }
            }
            Ok(PathState::File {
                executable,
                digest: hex::encode(hash.finish()),
            })
        }
        Some(_) => Ok(PathState::Other),
    }
}

/// A path whose index entry differs from HEAD.
struct Staged {
    path: String,
    /// Modes, object IDs and status, as `git diff --raw` prints them.
    change: String,
}

impl Staged {
    /// Restoring a file also replaces index entries above or below its name.
    fn affects(&self, path: &str) -> bool {
        let below = |path: &str, folder: &str| {
            path.strip_prefix(folder)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        };
        below(&self.path, path) || below(path, &self.path)
    }

    fn status(&self) -> Option<char> {
        self.change.rsplit(' ').next()?.chars().next()
    }
}

async fn staged_changes(verified: &VerifiedCheckout, head: &str) -> Result<Vec<Staged>, AcpError> {
    let mut command = checkout_git(
        verified.checkout(),
        Some(verified),
        &["core.fsmonitor=false"],
        &[
            "diff",
            "--cached",
            "--raw",
            "--no-abbrev",
            "--no-renames",
            "-z",
            head,
            "--",
        ],
    );
    command.env("GIT_OPTIONAL_LOCKS", "0");
    let (output, truncated) = git_prefix(command, review::MAX_MANIFEST_BYTES).await?;
    if truncated {
        return Err(AcpError::Git("Too many files are staged.".into()));
    }
    let mut fields = output.split_terminator('\0');
    let mut staged = Vec::new();
    while let (Some(change), Some(path)) = (fields.next(), fields.next()) {
        staged.push(Staged {
            path: path.to_owned(),
            change: change.to_owned(),
        });
    }
    Ok(staged)
}

/// Git's diff can report the index version instead of the working file. Check
/// the flags even if nothing is staged (HEAD itself can differ from the base).
async fn reject_hidden_files(
    verified: &VerifiedCheckout,
    paths: &[&str],
    staged: &[Staged],
) -> Result<(), AcpError> {
    let mut command = checkout_git(
        verified.checkout(),
        Some(verified),
        &["core.fsmonitor=false"],
        &["ls-files", "-v", "-z", "--"],
    );
    // A staged file can also occupy an ancestor of a deleted path. An
    // index update that restores the child would evict that file.
    let ancestors = staged.iter().filter(|item| {
        paths
            .iter()
            .any(|path| parents(path).any(|parent| parent == item.path))
    });
    command
        .args(paths)
        .args(ancestors.map(|item| &item.path))
        .env("GIT_LITERAL_PATHSPECS", "1")
        .env("GIT_OPTIONAL_LOCKS", "0");
    let (entries, truncated) = git_prefix(command, review::MAX_MANIFEST_BYTES).await?;
    if truncated {
        return Err(AcpError::Git(
            "Too many index entries to safely discard this change.".into(),
        ));
    }
    for entry in entries.split_terminator('\0') {
        let Some((tag, path)) = entry.split_once(' ') else {
            return Err(AcpError::Git(
                "Could not verify the Git index flags.".into(),
            ));
        };
        // -v lowercases all tags with assume-unchanged, including S.
        let flag = match tag {
            "S" | "s" => "skip-worktree",
            _ if tag.starts_with(|ch: char| ch.is_ascii_lowercase()) => "assume-unchanged",
            _ => continue,
        };
        return Err(AcpError::Git(format!(
            "Git may be hiding edits to {path}. Clear the {flag} flag and review the file again before discarding."
        )));
    }
    Ok(())
}

/// A review shows the file on disk. Refuse to drop staged content that differs
/// from it, because the user has not seen that content.
async fn reject_hidden_staged_work(
    verified: &VerifiedCheckout,
    staged: &[Staged],
    paths: &[&str],
) -> Result<(), AcpError> {
    let staged: Vec<_> = staged
        .iter()
        // A staged deletion holds no content of its own.
        .filter(|staged| staged.status() != Some('D'))
        .filter(|staged| paths.iter().any(|path| staged.affects(path)))
        .collect();
    if staged.is_empty() {
        return Ok(());
    }
    let mut command = checkout_git(
        verified.checkout(),
        Some(verified),
        &["core.fsmonitor=false"],
        &["diff", "--name-only", "--no-renames", "-z", "--"],
    );
    command
        .args(staged.iter().map(|staged| &staged.path))
        .env("GIT_LITERAL_PATHSPECS", "1")
        .env("GIT_OPTIONAL_LOCKS", "0");
    let (unstaged, truncated) = git_prefix(command, review::MAX_MANIFEST_BYTES).await?;
    let hidden = staged.iter().find(|staged| {
        truncated
            || staged.status() == Some('U')
            || unstaged
                .split_terminator('\0')
                .any(|path| path == staged.path)
    });
    match hidden {
        None => Ok(()),
        Some(Staged { path, .. }) => Err(AcpError::Git(format!(
            "{path} has staged changes that differ from the file on disk. Commit or unstage them before discarding this change."
        ))),
    }
}

fn fingerprint(base: &str, head: &str, states: &[(&str, &PathState)], staged: &[Staged]) -> String {
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    for part in [base, head] {
        hash.update(part.as_bytes());
        hash.update(&[0]);
    }
    for (path, state) in states {
        // Workspace paths cannot contain NUL.
        hash.update(format!("{path}\0{state:?}\0").as_bytes());
        for Staged { path, change } in staged.iter().filter(|staged| staged.affects(path)) {
            hash.update(format!("{change}\0{path}\0").as_bytes());
        }
    }
    hex::encode(hash.finish())
}

/// Record what discarding each file would replace. Call this before reading the
/// patch, so a later edit makes the fingerprint stale rather than unseen.
pub(super) async fn add_fingerprints(
    verified: &VerifiedCheckout,
    base: &str,
    head: &str,
    mut files: Vec<ChangedFile>,
) -> Result<Vec<ChangedFile>, AcpError> {
    // Without a fingerprint a change can still be reviewed, but not discarded.
    let Ok(staged) = staged_changes(verified, head).await else {
        return Ok(files);
    };
    let root = verified.checkout().to_owned();
    let (base, head) = (base.to_owned(), head.to_owned());
    blocking(move || {
        let root = Checkout::open(root)?;
        for file in &mut files {
            let original = file.old_path.as_deref().filter(|_| file.status == 'R');
            let states = original
                .into_iter()
                .chain([file.path.as_str()])
                .map(|path| Ok((path, path_state(&root, path)?)))
                .collect::<io::Result<Vec<_>>>();
            file.fingerprint = states.ok().map(|states| {
                let states: Vec<_> = states.iter().map(|(path, state)| (*path, state)).collect();
                fingerprint(&base, &head, &states, &staged)
            });
        }
        Ok(files)
    })
    .await
}

#[derive(Debug)]
pub struct DiscardOutcome {
    pub commit: Option<(String, String)>,
    pub warning: Option<DiscardWarning>,
}

#[derive(Debug)]
pub struct DiscardWarning {
    pub path: String,
    pub message: String,
}

/// Restore a workspace file to the session base, or delete it if the base has no
/// such file, and commit the result when Git tracked the change.
///
/// Pass `renamed_from` when `relative` is the new name of a file that existed at
/// base. Both paths change in one commit. `expected` is the fingerprint from the
/// review being discarded.
pub async fn revert_workspace_file_to_base(
    repo: &Path,
    root: &Path,
    base_branch: Option<&str>,
    base_commit_sha: Option<&str>,
    relative: &str,
    renamed_from: Option<&str>,
    expected: &str,
) -> Result<DiscardOutcome, AcpError> {
    let renamed_from = renamed_from.filter(|original| *original != relative);
    let paths: Vec<&str> = renamed_from.into_iter().chain([relative]).collect();
    if paths
        .iter()
        .any(|path| path.is_empty() || !valid_path(path))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Choose a regular workspace file.",
        )
        .into());
    }
    if crate::ssh_worktrees::is_remote(repo) {
        return Err(AcpError::Git(
            "Reverting individual files is available in local workspaces.".into(),
        ));
    }
    let verified = verify_managed_checkout(repo, root).await?;
    verified.require_managed_head()?;
    if verified.git_dir().join("MERGE_HEAD").exists() {
        return Err(AcpError::Git(
            "Finish the pending integration merge before reverting a file.".into(),
        ));
    }
    let previous_head = verified.head().to_owned();
    let base = review::session_base(repo, base_branch, base_commit_sha).await?;
    let root = verified.checkout().to_owned();
    let checkout = blocking(move || Checkout::open(root)).await?;
    // Nobody can stage, commit or switch branches until this is dropped.
    let index = PromotionIndex::lock(verified.checkout(), Some(&verified)).await?;

    let mut states = Vec::new();
    for path in &paths {
        states.push((*path, state_of(&checkout, path).await?));
    }
    for (path, state) in &states {
        match state {
            PathState::Other => {
                return Err(AcpError::Git(format!(
                    "{path} is now a folder or special file. Move it before discarding this change."
                )));
            }
            PathState::Blocked(parent) => {
                return Err(AcpError::Git(format!(
                    "{parent} is no longer a folder. Move it before discarding this change."
                )));
            }
            _ => {}
        }
    }
    let current: Vec<_> = states.iter().map(|(path, state)| (*path, state)).collect();
    let staged = staged_changes(&verified, &previous_head).await?;
    if fingerprint(&base, &previous_head, &current, &staged) != expected {
        return Err(changed_since_review(relative));
    }
    reject_hidden_files(&verified, &paths, &staged).await?;
    reject_hidden_staged_work(&verified, &staged, &paths).await?;

    let mut restore = Vec::new();
    if let Some(original) = renamed_from {
        let BaseEntry::File { mode, object } = base_entry(&verified, &base, original).await? else {
            return Err(AcpError::Git(format!(
                "{original} was not a file in the session base. Refresh the changes and try again."
            )));
        };
        restore.push(BaseFile::new(original, mode, object));
    }
    let restore_current = match base_entry(&verified, &base, relative).await? {
        BaseEntry::File { mode, object } => {
            restore.push(BaseFile::new(relative, mode, object));
            true
        }
        // The base may have had a folder here. Only the reviewed file goes away.
        BaseEntry::Missing | BaseEntry::Folder => false,
        BaseEntry::Submodule => {
            return Err(AcpError::Git(format!(
                "{relative} was a submodule in the session base. Restore it with Git."
            )));
        }
    };

    let none = "0".repeat(previous_head.len());
    let changes: String = paths
        .iter()
        .map(|path| format!("0 {none}\t{path}\0"))
        .chain(
            restore
                .iter()
                .map(|file| format!("{} {}\t{}\0", file.mode, file.object, file.path)),
        )
        .collect();
    let (_, reviewed) = states.last().expect("the discarded path is always checked");

    let mut files = Files {
        root: checkout,
        created: Vec::new(),
        prepared: Vec::new(),
        installed: Vec::new(),
        aside: None,
    };
    let changed = async {
        for file in &restore {
            files.prepare(&verified, &base, file).await?;
        }
        let commit = commit_changes(&verified, &changes, relative).await?;
        let candidate = index.copy().await?;
        update_index(&verified, &candidate, &changes).await?;

        files.move_aside(relative, reviewed).await?;
        files.install().await?;
        if let Some(commit) = &commit {
            move_head(&verified, commit, &previous_head).await?;
        }
        if let Err(error) = index
            .publish(verified.checkout(), Some(&verified), candidate)
            .await
        {
            if let Some(commit) = &commit {
                move_head(&verified, &previous_head, commit).await?;
            }
            return Err(error);
        }
        Ok(commit)
    }
    .await;
    let commit = match changed {
        Ok(commit) => commit,
        Err(error) => {
            return Err(match files.undo().await {
                Ok(()) => error,
                // Where the user's work is matters more than Git's reason.
                Err(undo) => AcpError::Git(format!("{} {}", detail(undo), detail(error))),
            });
        }
    };
    drop(index);
    let warning = files.finish(!restore_current).await;
    let Some(head) = commit else {
        return Ok(DiscardOutcome {
            commit: None,
            warning,
        });
    };
    if let Some(workspace) = virtual_worktrees::workspace(verified.checkout()) {
        let advanced = async {
            let committed = committed_paths(&verified, &previous_head, &head).await?;
            virtual_worktrees::advance_workspace(verified.checkout(), &workspace, &head, &committed)
                .await
        };
        if let Err(error) = advanced.await {
            tracing::warn!(%error, commit = %head, "The file revert succeeded but the virtual workspace still requires a refresh");
        }
    }
    Ok(DiscardOutcome {
        commit: Some((head, previous_head)),
        warning,
    })
}

/// Run file operations off the async threads, which may be serving the mounted checkout.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> Result<T, AcpError> {
    Ok(tokio::task::spawn_blocking(work)
        .await
        .map_err(io::Error::other)??)
}

fn changed_since_review(relative: &str) -> AcpError {
    AcpError::Git(format!(
        "{relative} changed since you reviewed it. Review the latest changes before discarding."
    ))
}

async fn state_of(root: &Checkout, relative: &str) -> Result<PathState, AcpError> {
    let (root, relative) = (root.to_owned(), relative.to_owned());
    blocking(move || path_state(&root, &relative)).await
}

/// A file to bring back from the session base.
struct BaseFile {
    path: String,
    mode: String,
    object: String,
}

impl BaseFile {
    fn new(path: &str, mode: String, object: String) -> Self {
        Self {
            path: path.to_owned(),
            mode,
            object,
        }
    }
}

/// A file under a temporary name in its own folder.
#[derive(Clone)]
struct Held {
    path: String,
    temporary: String,
    state: PathState,
}

pub(super) fn is_recovery_path(path: &str) -> bool {
    path.rsplit('/')
        .next()
        .and_then(|name| name.strip_prefix(".mh-discard-"))
        .is_some_and(|id| {
            id.len() == 32
                && id
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        })
}

fn temporary_name(path: &str) -> String {
    let name = format!(".mh-discard-{}", uuid::Uuid::new_v4().simple());
    match path.rsplit_once('/') {
        Some((parent, _)) => format!("{parent}/{name}"),
        None => name,
    }
}

/// The file changes made so far, so that a failure can undo exactly those.
struct Files {
    root: Checkout,
    created: Vec<String>,
    prepared: Vec<Held>,
    installed: Vec<Held>,
    aside: Option<Held>,
}

impl Files {
    /// Write the base version beside its destination, as a checkout would.
    async fn prepare(
        &mut self,
        verified: &VerifiedCheckout,
        base: &str,
        file: &BaseFile,
    ) -> Result<(), AcpError> {
        let root = self.root.clone();
        for folder in parents(&file.path) {
            let dir = root.clone();
            let target = folder.to_owned();
            let created = blocking(move || match dir.create_dir(&target) {
                Ok(()) => Ok(true),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
                Err(error) => Err(error),
            })
            .await?;
            if created {
                // Nearest folder first, which is the order they can be removed in.
                self.created.insert(0, folder.to_owned());
            }
        }

        let temporary = temporary_name(&file.path);
        let held = Held {
            path: file.path.clone(),
            temporary: temporary.clone(),
            state: PathState::Absent,
        };
        let target = root.path.join(&temporary);
        let link = file.mode == "120000";
        #[cfg(unix)]
        if link {
            use std::os::unix::ffi::OsStringExt;
            let command = checkout_git(
                verified.checkout(),
                Some(verified),
                &[],
                &["cat-file", "blob", &file.object],
            );
            let (bytes, _) = review::git_prefix_bytes(command, 64 * 1024).await?;
            let destination = std::path::PathBuf::from(std::ffi::OsString::from_vec(bytes));
            blocking(move || {
                if destination.is_absolute() {
                    scoped_file::symlink_to_absolute_path(&destination, &target)
                } else {
                    scoped_file::symlink(&destination, &target)
                }
            })
            .await?;
            self.prepared.push(held);
            return self.record_prepared(temporary).await;
        }
        // Without core.symlinks, Git checks a link out as a file holding its target.
        let source = format!("{base}:{}", file.path);
        let arguments = if link {
            ["cat-file", "blob", file.object.as_str()]
        } else {
            ["cat-file", "--filters", source.as_str()]
        };
        let command = checkout_git(verified.checkout(), Some(verified), &[], &arguments);
        let write = async |output| {
            write_git_output(command, output).await.map_err(|error| {
                AcpError::Git(format!(
                    "Could not read {} from the session base: {error}",
                    file.path
                ))
            })
        };
        if let Some(view) = root.view {
            // Git needs a real output handle. Publish the anonymous file only after Git succeeds.
            use std::io::Seek;
            let mut staged = blocking(tempfile::tempfile).await?;
            write(staged.try_clone()?).await?;
            staged.rewind()?;
            view.create_file_from(&checkout::relative(&temporary)?, staged)
                .await
                .map_err(virtual_worktrees::workspace_io)?;
            self.prepared.push(held);
        } else {
            let output =
                blocking(move || scoped_file::create_new_in_existing_directory(&target)).await?;
            self.prepared.push(held);
            #[cfg(unix)]
            let output = if file.mode == "100755" {
                blocking(move || {
                    use std::os::unix::fs::PermissionsExt;
                    let mode = output.metadata()?.permissions().mode();
                    // Add execute wherever the umask allows reading.
                    output.set_permissions(std::fs::Permissions::from_mode(
                        mode | (mode & 0o444) >> 2,
                    ))?;
                    Ok(output)
                })
                .await?
            } else {
                output
            };
            write(output).await?;
        }
        self.record_prepared(temporary).await
    }

    async fn record_prepared(&mut self, temporary: String) -> Result<(), AcpError> {
        let state = state_of(&self.root, &temporary).await?;
        if let Some(held) = self.prepared.last_mut() {
            held.state = state;
        }
        Ok(())
    }

    /// Give the reviewed file a temporary name. This is the first change to a file
    /// the user can see, and it fails cleanly when the folder is read-only.
    async fn move_aside(&mut self, path: &str, reviewed: &PathState) -> Result<(), AcpError> {
        if *reviewed == PathState::Absent {
            return Ok(());
        }
        let held = Held {
            path: path.to_owned(),
            temporary: temporary_name(path),
            state: reviewed.clone(),
        };
        let root = self.root.clone();
        let temporary = held.temporary.clone();
        let name = path.to_owned();
        blocking(move || {
            virtual_worktrees::move_new_blocking(&root.path, &name, &temporary).map_err(|error| {
                io::Error::new(error.kind(), format!("Could not delete {name}: {error}"))
            })
        })
        .await?;
        let temporary = held.temporary.clone();
        self.aside = Some(held);
        // An edit may have landed after the fingerprint was checked.
        if state_of(&self.root, &temporary).await? == *reviewed {
            Ok(())
        } else {
            Err(changed_since_review(path))
        }
    }

    /// Move each prepared file to its destination, unless something is there.
    async fn install(&mut self) -> Result<(), AcpError> {
        while let Some(held) = self.prepared.last().cloned() {
            let root = self.root.clone();
            let temporary = held.temporary.clone();
            let path = held.path.clone();
            blocking(move || {
                virtual_worktrees::move_new_blocking(&root.path, &temporary, &path).map_err(|error| {
                    let detail = if error.kind() == io::ErrorKind::AlreadyExists {
                        format!("{path} exists again in this workspace. Move it before discarding this change.")
                    } else {
                        format!("Could not restore {path}: {error}")
                    };
                    io::Error::new(error.kind(), detail)
                })
            })
            .await?;
            self.prepared.pop();
            self.installed.push(held);
        }
        Ok(())
    }

    /// Put everything back, keeping any edit that landed in the meantime.
    async fn undo(self) -> Result<(), AcpError> {
        blocking(move || {
            let Self {
                root,
                created,
                prepared,
                installed,
                aside,
            } = self;
            let mut problems = Vec::new();
            for held in prepared {
                let _ = root.remove(&held.temporary, false);
            }
            for Held { path, state, .. } in installed {
                // Take the file off its name before checking it, so an edit cannot
                // land between the check and the deletion.
                let temporary = temporary_name(&path);
                match virtual_worktrees::move_new_blocking(&root.path, &path, &temporary) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                    Err(error) => {
                        problems.push(format!("{path} could not be removed again: {error}."));
                        continue;
                    }
                }
                let current = path_state(&root, &temporary);
                let undone = if matches!(&current, Ok(current) if *current == state) {
                    root.remove(&temporary, false)
                } else {
                    virtual_worktrees::move_new_blocking(&root.path, &temporary, &path)
                };
                if let Err(error) = undone {
                    problems.push(format!("A version of {path} is kept as {temporary}: {error}."));
                }
            }
            if let Some(Held { path, temporary, .. }) = aside {
                match virtual_worktrees::move_new_blocking(&root.path, &temporary, &path) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                        problems.push(format!(
                            "{path} was edited while it was being discarded. That edit is still in place, and the version you reviewed is kept as {temporary}."
                        ));
                    }
                    Err(error) => problems.push(format!(
                        "The version of {path} you reviewed is kept as {temporary}: {error}."
                    )),
                }
            }
            for folder in created {
                let _ = root.remove(&folder, true);
            }
            if problems.is_empty() {
                Ok(())
            } else {
                Err(io::Error::other(problems.join(" ")))
            }
        })
        .await
    }

    /// Delete the reviewed file, then the folders it leaves empty, as `git rm` does.
    async fn finish(self, removed: bool) -> Option<DiscardWarning> {
        let Held {
            path,
            temporary,
            state,
        } = self.aside?;
        let root = self.root;
        let recovery = temporary.clone();
        let result = blocking(move || {
            // A writer may still hold the old inode even after the rename.
            if path_state(&root, &temporary)? != state {
                return match virtual_worktrees::move_new_blocking(&root.path, &temporary, &path) {
                    Ok(()) => Ok(Some(DiscardWarning {
                        message: format!("An editor saved {path} during discard. Its edit is back at {path}."),
                        path,
                    })),
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(Some(DiscardWarning {
                        message: format!("An editor saved {path} during discard. Recover that edit from {temporary}."),
                        path: temporary,
                    })),
                    Err(error) => Err(error),
                };
            }
            root.remove(&temporary, false)?;
            for folder in parents(&path).rev().filter(|_| removed) {
                if root.remove(folder, true).is_err() {
                    break;
                }
            }
            Ok(None)
        }).await;
        // The commit has already succeeded. Report a cleanup problem separately.
        result.unwrap_or_else(|error| {
            Some(DiscardWarning {
                message: format!(
                    "Discard completed, but check {recovery} for unsaved work. {error}"
                ),
                path: recovery,
            })
        })
    }
}

/// Stream a Git command's output into a file.
async fn write_git_output(
    mut command: tokio::process::Command,
    output: std::fs::File,
) -> Result<(), AcpError> {
    command.stdout(output).stderr(std::process::Stdio::piped());
    crate::platform::prepare_process_tree(&mut command);
    let child = command.spawn()?;
    let _tree = crate::platform::ProcessTreeGuard::attach(&child);
    let result = child.wait_with_output().await?;
    if result.status.success() {
        return Ok(());
    }
    Err(AcpError::Git(git_failure(&result, "Git failed.")))
}

enum BaseEntry {
    Missing,
    File { mode: String, object: String },
    Folder,
    Submodule,
}

async fn base_entry(
    verified: &VerifiedCheckout,
    base: &str,
    relative: &str,
) -> Result<BaseEntry, AcpError> {
    let mut command = checkout_git(
        verified.checkout(),
        Some(verified),
        &[],
        &["ls-tree", "-z", base, "--", relative],
    );
    command.env("GIT_LITERAL_PATHSPECS", "1");
    let (entry, _) = git_prefix(command, 64 * 1024).await?;
    let mut fields = entry.split_ascii_whitespace();
    Ok(match (fields.next(), fields.nth(1)) {
        (Some("040000"), _) => BaseEntry::Folder,
        (Some("160000"), _) => BaseEntry::Submodule,
        (Some(mode), Some(object)) => BaseEntry::File {
            mode: mode.to_owned(),
            object: object.to_owned(),
        },
        _ => BaseEntry::Missing,
    })
}

async fn checked(
    command: tokio::process::Command,
    input: &str,
    fallback: &str,
) -> Result<String, AcpError> {
    let output = git_command_with_stdin(command, input.as_bytes()).await?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned());
    }
    Err(AcpError::Git(git_failure(&output, fallback)))
}

/// Run Git against a private index.
fn index_git(verified: &VerifiedCheckout, index: &Path, args: &[&str]) -> tokio::process::Command {
    let mut command = checkout_git(
        verified.checkout(),
        Some(verified),
        &[
            "core.fsmonitor=false",
            "core.splitIndex=false",
            "index.sparse=false",
        ],
        args,
    );
    command.env("GIT_INDEX_FILE", dunce::simplified(index));
    command
}

async fn update_index(
    verified: &VerifiedCheckout,
    index: &Path,
    changes: &str,
) -> Result<(), AcpError> {
    checked(
        index_git(verified, index, &["update-index", "-z", "--index-info"]),
        changes,
        "Could not update the Git index.",
    )
    .await
    .map(drop)
}

/// Commit only these changes on top of HEAD, without reading the working files or
/// anything else that is staged. Returns `None` when HEAD already matches.
async fn commit_changes(
    verified: &VerifiedCheckout,
    changes: &str,
    relative: &str,
) -> Result<Option<String>, AcpError> {
    let scratch = tempfile::tempdir()?;
    let index = scratch.path().join("index");
    let head = verified.head();
    let failed = "Could not prepare the commit.";
    checked(
        index_git(verified, &index, &["read-tree", head]),
        "",
        failed,
    )
    .await?;
    update_index(verified, &index, changes).await?;
    let tree = checked(index_git(verified, &index, &["write-tree"]), "", failed).await?;
    let previous = format!("{head}^{{tree}}");
    if tree
        == checked(
            index_git(verified, &index, &["rev-parse", &previous]),
            "",
            failed,
        )
        .await?
    {
        return Ok(None);
    }
    let message = format!("chore(user): revert {relative}");
    let mut commit = index_git(
        verified,
        &index,
        &["commit-tree", &tree, "-p", head, "-m", &message],
    );
    commit
        .env("GIT_AUTHOR_NAME", "Meta-Harness")
        .env("GIT_COMMITTER_NAME", "Meta-Harness")
        .env("GIT_AUTHOR_EMAIL", "meta-harness@localhost")
        .env("GIT_COMMITTER_EMAIL", "meta-harness@localhost");
    checked(commit, "", failed).await.map(Some)
}

/// Move the checked-out branch, unless it already moved away from `old`.
async fn move_head(verified: &VerifiedCheckout, new: &str, old: &str) -> Result<(), AcpError> {
    let command = checkout_git(
        verified.checkout(),
        Some(verified),
        &[],
        &["update-ref", "-m", "Meta-Harness discard", "HEAD", new, old],
    );
    checked(command, "", "Could not update the branch.")
        .await
        .map(drop)
}

async fn committed_paths(
    verified: &VerifiedCheckout,
    old: &str,
    new: &str,
) -> Result<Vec<RelPath>, AcpError> {
    let command = checkout_git(
        verified.checkout(),
        Some(verified),
        &[],
        &[
            "diff-tree",
            "-r",
            "--name-only",
            "--no-renames",
            "-z",
            old,
            new,
        ],
    );
    let (paths, _) = git_prefix(command, review::MAX_MANIFEST_BYTES).await?;
    paths
        .split_terminator('\0')
        .map(|path| RelPath::try_from(path.to_owned()))
        .collect::<Result<_, _>>()
        .map_err(virtual_worktrees::vfs_error)
}

/// An error's own text, for use inside another error.
fn detail(error: AcpError) -> String {
    match error {
        AcpError::Git(detail) => detail,
        AcpError::Io(error) => error.to_string(),
        error => error.to_string(),
    }
}

fn git_failure(output: &std::process::Output, fallback: &str) -> String {
    let detail = String::from_utf8_lossy(if output.stderr.is_empty() {
        &output.stdout
    } else {
        &output.stderr
    });
    match detail.trim() {
        "" => fallback.to_owned(),
        detail => detail.to_owned(),
    }
}

#[cfg(test)]
mod tests;

use std::{
    collections::{BTreeSet, HashMap},
    fmt::Write as _,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, PoisonError},
};

use mh_vfs::{
    Entry, EntryKind, RelPath, TreeSource, VfsError, VirtualWorkspace,
    ssh::{SshEndpoint, SshOutput, SshRemoteSource, git, quote},
};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

pub use mh_vfs::ssh::{RemoteFolderListing, RepositoryProbe, RepositorySetup, RepositoryState};

use crate::{
    AcpError, IntegrationWorktree, MemberWorktree, sanitize_ref_component,
    virtual_worktrees::{self, vfs_error},
};

#[cfg(all(test, target_os = "linux"))]
mod loopback_tests;

#[derive(Clone)]
struct RemotePath {
    source: Arc<SshRemoteSource>,
    path: String,
}

impl RemotePath {
    async fn run(&self, script: &str) -> Result<SshOutput, AcpError> {
        self.source.run(script).await.map_err(vfs_error)
    }

    async fn git(&self, args: &[&str], author: bool) -> Result<SshOutput, AcpError> {
        let args = args
            .iter()
            .map(|arg| quote(arg))
            .collect::<Vec<_>>()
            .join(" ");
        let settings = if author {
            "-c user.name=Meta-Harness -c user.email=meta-harness@local -c commit.gpgSign=false"
        } else {
            ""
        };
        let git = git(&self.path);
        self.run(&format!(
            "LC_ALL=C {git} -c status.showUntrackedFiles=normal {settings} {args}"
        ))
        .await
    }
}

type Repositories = Mutex<HashMap<PathBuf, RemotePath>>;
type Worktrees = Mutex<HashMap<PathBuf, Arc<RemoteWorktree>>>;
static REPOSITORIES: OnceLock<Repositories> = OnceLock::new();
static WORKTREES: OnceLock<Worktrees> = OnceLock::new();

fn repositories() -> &'static Repositories {
    REPOSITORIES.get_or_init(Mutex::default)
}
fn worktrees() -> &'static Worktrees {
    WORKTREES.get_or_init(Mutex::default)
}

pub fn probe_endpoint(target: &str, fixture: &Path) -> Result<SshEndpoint, AcpError> {
    if cfg!(debug_assertions)
        && fixture
            .file_stem()
            .is_some_and(|name| name == "mh-test-fixture")
    {
        if let Some(program) = std::env::var_os("MH_SSH_BIN") {
            return SshEndpoint::with_program(target, program, Vec::new()).map_err(vfs_error);
        }
        return SshEndpoint::with_program(target, fixture, vec!["mock-ssh".into()])
            .map_err(vfs_error);
    }
    SshEndpoint::new(target).map_err(vfs_error)
}

pub async fn inspect_repository(
    target: &str,
    path: &str,
    fixture: &Path,
    setup: Option<RepositorySetup>,
) -> Result<RepositoryProbe, AcpError> {
    probe_endpoint(target, fixture)?
        .inspect_repository(path, setup)
        .await
        .map_err(vfs_error)
}

pub async fn list_folders(
    target: &str,
    path: Option<&str>,
    fixture: &Path,
) -> Result<RemoteFolderListing, AcpError> {
    probe_endpoint(target, fixture)?
        .list_folders(path)
        .await
        .map_err(vfs_error)
}

pub fn register(
    root: &Path,
    target: &str,
    path: &str,
    fixture: &Path,
    data: &Path,
) -> Result<(), AcpError> {
    let root = dunce::canonicalize(root)?;
    let mut repositories = repositories()
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if let std::collections::hash_map::Entry::Vacant(slot) = repositories.entry(root) {
        let source = SshRemoteSource::new(probe_endpoint(target, fixture)?, path, data)
            .map_err(vfs_error)?;
        slot.insert(RemotePath {
            source: Arc::new(source),
            path: path.to_owned(),
        });
    }
    Ok(())
}

fn repository(root: &Path) -> Option<RemotePath> {
    let root = dunce::canonicalize(root).ok()?;
    repositories()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&root)
        .cloned()
}

pub fn unregister(root: &Path) {
    let Ok(root) = dunce::canonicalize(root) else {
        return;
    };
    repositories()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&root);
}

pub fn has_checkout_under(root: &Path) -> bool {
    let Ok(root) = dunce::canonicalize(root) else {
        return false;
    };
    worktrees()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .keys()
        .any(|path| path.starts_with(&root))
}

pub fn manifest_cache_in_use(data_dir: &Path) -> Result<bool, AcpError> {
    SshRemoteSource::manifests_in_use(data_dir).map_err(vfs_error)
}

pub fn clear_manifest_cache(data_dir: &Path) -> Result<bool, AcpError> {
    SshRemoteSource::clear_manifests_if_unused(data_dir).map_err(vfs_error)
}

pub fn is_remote(path: &Path) -> bool {
    lookup(path).is_some() || repository(path).is_some()
}

pub fn lookup(path: &Path) -> Option<Arc<RemoteWorktree>> {
    let find = |path: &Path| {
        worktrees()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(path)
            .cloned()
    };
    find(path).or_else(|| find(&virtual_worktrees::registration_key(path)?))
}

fn remote(path: &Path) -> Option<RemotePath> {
    lookup(path)
        .map(|entry| entry.remote.clone())
        .or_else(|| repository(path))
}

pub(crate) async fn git_output(
    path: &Path,
    args: &[&str],
    author: bool,
) -> Result<Option<std::process::Output>, AcpError> {
    let Some(remote) = remote(path) else {
        return Ok(None);
    };
    let safe_args;
    let args = if args.first() == Some(&"diff") {
        safe_args = [
            vec!["diff", "--no-ext-diff", "--no-textconv"],
            args[1..].to_vec(),
        ]
        .concat();
        &safe_args
    } else {
        args
    };
    let SshOutput {
        code,
        bytes,
        stderr,
    } = remote.git(args, author).await?;
    #[cfg(unix)]
    use std::os::unix::process::ExitStatusExt;
    #[cfg(windows)]
    use std::os::windows::process::ExitStatusExt;
    #[cfg(unix)]
    let status = std::process::ExitStatus::from_raw(code << 8);
    #[cfg(windows)]
    let status = std::process::ExitStatus::from_raw(code as u32);
    Ok(Some(std::process::Output {
        status,
        stdout: bytes,
        stderr,
    }))
}

pub(crate) async fn push_project(path: &Path, args: &[&str]) -> Result<Option<String>, AcpError> {
    let Some(remote) = remote(path) else {
        return Ok(None);
    };
    let git = git(&remote.path);
    let args = args
        .iter()
        .map(|arg| quote(arg))
        .collect::<Vec<_>>()
        .join(" ");
    let ssh = quote(crate::worktree::PROJECT_PUSH_SSH_BATCH);
    let result = remote.run(&format!(
        "LC_ALL=C GIT_TERMINAL_PROMPT=0 GIT_ALLOW_PROTOCOL=https:http:ssh:file GIT_SSH_COMMAND={ssh} {git} {args}"
    )).await?;
    if result.code != 0 {
        return Err(AcpError::Git(
            String::from_utf8_lossy(&result.stderr).into_owned(),
        ));
    }
    Ok(Some(String::from_utf8_lossy(&result.bytes).into_owned()))
}

pub(crate) async fn project_checkout(
    root: &Path,
    expected: Option<&str>,
    baseline: &str,
) -> Result<crate::worktree::ProjectCheckout, AcpError> {
    let repo = registered_repository(root)?;
    let branch = repo
        .git(&["symbolic-ref", "--quiet", "--short", "HEAD"], false)
        .await?;
    let branch =
        (branch.code == 0).then(|| String::from_utf8_lossy(&branch.bytes).trim().to_owned());
    let head = repo.git(&["rev-parse", "--verify", "HEAD"], false).await?;
    let had_head = head.code == 0;
    let head_sha = had_head.then(|| String::from_utf8_lossy(&head.bytes).trim().to_owned());
    let git = git(&repo.path);
    let status = repo.run(&format!("for operation in MERGE_HEAD CHERRY_PICK_HEAD REVERT_HEAD rebase-apply rebase-merge sequencer BISECT_START; do operation=$({git} rev-parse --path-format=absolute --git-path \"$operation\") || exit 2; if [ -e \"$operation\" ]; then exit 3; fi; done\nGIT_OPTIONAL_LOCKS=0 {git} status --porcelain --untracked-files=normal")).await?;
    let blocked_reason = if expected.is_none() {
        Some("This session started on a detached HEAD and has no target branch.".into())
    } else if branch.as_deref() != expected {
        Some(format!(
            "Check out the session base branch '{}' on the SSH host before promoting.",
            expected.unwrap_or_default()
        ))
    } else if status.code == 3 {
        Some("Finish the Git operation in progress on the SSH host before promoting.".into())
    } else if !status.checked().map_err(vfs_error)?.is_empty() {
        Some("Commit or stash the remote primary checkout's changes before promoting.".into())
    } else if !had_head {
        Some("The remote primary checkout has no committed HEAD.".into())
    } else {
        let ancestor = repo
            .git(&["merge-base", "--is-ancestor", baseline, "HEAD"], false)
            .await?;
        match ancestor.code {
            0 => None,
            1 => Some("The target branch no longer contains the session baseline.".into()),
            _ => ancestor.checked().map(|_| None).map_err(vfs_error)?,
        }
    };
    Ok(crate::worktree::ProjectCheckout {
        branch,
        head_sha,
        blocked_reason,
    })
}

struct RemoteReview {
    target: RemotePath,
    baseline: String,
    integration: String,
    snapshot: String,
    _lock: Option<OwnedMutexGuard<()>>,
}

impl RemoteReview {
    async fn open(
        root: &Path,
        checkout: &Path,
        branch: Option<&str>,
        commit: Option<&str>,
        integration: &str,
    ) -> Result<Self, AcpError> {
        let mut target = registered_repository(root)?;
        let baseline = match commit {
            Some(commit) => commit.to_owned(),
            None => {
                crate::worktree::git_value(
                    root,
                    &["rev-parse", "--verify", branch.unwrap_or("HEAD")],
                )
                .await?
            }
        };
        let remote = lookup(checkout);
        let mut snapshot = String::new();
        let lock = if let Some(remote) = remote {
            let lock = remote.lock().await;
            if remote.has_local_edits() {
                target = remote.remote.clone();
                remote.sync_dirty().await?;
                let index = quote(&format!(
                    "{}/../.review-{}",
                    target.path,
                    uuid::Uuid::new_v4().simple()
                ));
                let git = git(&target.path);
                snapshot = format!(
                    "set -e\nexport GIT_INDEX_FILE={index}\ntrap 'rm -f \"$GIT_INDEX_FILE\"' EXIT\n{git} read-tree HEAD\n{git} add -A\n"
                );
            }
            Some(lock)
        } else {
            None
        };
        Ok(Self {
            target,
            baseline,
            integration: integration.into(),
            snapshot,
            _lock: lock,
        })
    }

    async fn read(&self, script: &str, limit: usize) -> Result<(Vec<u8>, bool), AcpError> {
        let (result, truncated) = self
            .target
            .source
            .run_prefix(script, limit)
            .await
            .map_err(vfs_error)?;
        Ok((result.checked().map_err(vfs_error)?, truncated))
    }

    async fn diff(
        &self,
        flags: &str,
        paths: &str,
        limit: usize,
    ) -> Result<(Vec<u8>, bool), AcpError> {
        let git = git(&self.target.path);
        let base = quote(&self.baseline);
        let range = if self.snapshot.is_empty() {
            format!("{base} {}", quote(&self.integration))
        } else {
            format!("--cached {base}")
        };
        let snapshot = &self.snapshot;
        self.read(
            &format!("{snapshot}GIT_LITERAL_PATHSPECS=1 {git} diff --no-ext-diff --no-textconv {flags} {range} -- {paths}"),
            limit,
        ).await
    }

    async fn statistics(&self) -> Result<String, AcpError> {
        use crate::worktree::review::MAX_MANIFEST_BYTES;
        let (bytes, truncated) = self.diff("--numstat -z", "", MAX_MANIFEST_BYTES).await?;
        if truncated {
            return Err(AcpError::Git(
                "The changed-file statistics exceed the review limit.".into(),
            ));
        }
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    async fn manifest(
        &self,
        nums: &str,
    ) -> Result<Vec<crate::worktree::review::ChangedFile>, AcpError> {
        use crate::worktree::review::{MAX_MANIFEST_BYTES, changed_files};
        let (bytes, truncated) = self
            .diff("--name-status -z", "", MAX_MANIFEST_BYTES)
            .await?;
        if truncated {
            return Err(AcpError::Git(
                "The changed-file manifest exceeds the review limit.".into(),
            ));
        }
        Ok(changed_files(&String::from_utf8_lossy(&bytes), nums))
    }

    async fn patch(&self, paths: &str) -> Result<(String, bool), AcpError> {
        use crate::worktree::review::MAX_DIFF_BYTES;
        let (bytes, truncated) = self.diff("--no-color", paths, MAX_DIFF_BYTES).await?;
        let mut patch = String::from_utf8_lossy(&bytes).into_owned();
        let truncated = truncated || patch.len() > MAX_DIFF_BYTES;
        patch.truncate(patch.floor_char_boundary(patch.len().min(MAX_DIFF_BYTES)));
        Ok((patch, truncated))
    }

    async fn file(
        &self,
        revision: &str,
        name: &str,
    ) -> Result<Option<(Option<String>, bool)>, AcpError> {
        use crate::worktree::review::{MAX_FILE_BYTES, regular_tree_entry, text_content};
        let git = git(&self.target.path);
        let (entry, clipped) = self
            .read(
                &format!(
                    "GIT_LITERAL_PATHSPECS=1 {git} ls-tree -z {} -- {}",
                    quote(revision),
                    quote(name)
                ),
                64 * 1024,
            )
            .await?;
        if clipped {
            return Err(AcpError::Git(
                "Unexpectedly large SSH tree response.".into(),
            ));
        }
        if !regular_tree_entry(&String::from_utf8_lossy(&entry)) {
            return Ok(None);
        }
        let (bytes, clipped) = self
            .read(
                &format!("{git} show {}", quote(&format!("{revision}:{name}"))),
                MAX_FILE_BYTES,
            )
            .await?;
        Ok(Some((text_content(bytes, clipped), clipped)))
    }
}

pub(crate) async fn review_diff(
    root: &Path,
    checkout: &Path,
    branch: Option<&str>,
    commit: Option<&str>,
    integration: &str,
    full: bool,
) -> Result<crate::SessionDiffReport, AcpError> {
    let review = RemoteReview::open(root, checkout, branch, commit, integration).await?;
    let range = format!("{}..{integration}", review.baseline);
    let count = crate::worktree::git_value(root, &["rev-list", "--count", &range])
        .await?
        .parse()
        .map_err(|_| AcpError::Git("Invalid remote Git commit count.".into()))?;
    let nums = review.statistics().await?;
    let (diff_stat, _) = crate::worktree::parse_numstat(&nums);
    let mut unified_diff = String::new();
    let mut files = Vec::new();
    let mut truncated = false;
    if full {
        files = review.manifest(&nums).await?;
        (unified_diff, truncated) = review.patch("").await?;
    }
    let project_checkout = project_checkout(root, branch, &review.baseline).await?;
    Ok(crate::SessionDiffReport {
        integration_branch: integration.into(),
        base_branch: branch.unwrap_or(&review.baseline).into(),
        base_commit_sha: review.baseline,
        project_checkout,
        ahead_commits: count,
        diff_stat,
        unified_diff,
        truncated,
        files,
    })
}

pub async fn commit_remote_file_edit(
    checkout: &Path,
    relative: &str,
    previous: &[u8],
    content: &[u8],
) -> Result<String, AcpError> {
    if relative.is_empty() || !crate::worktree::files::valid_path(relative) {
        return Err(AcpError::Git("Choose a regular workspace file.".into()));
    }
    let worktree =
        lookup(checkout).ok_or_else(|| AcpError::Git("The SSH checkout is unavailable.".into()))?;
    worktree.edit_file(relative, previous, content).await
}

pub(crate) async fn review_diff_file(
    root: &Path,
    checkout: &Path,
    branch: Option<&str>,
    commit: Option<&str>,
    integration: &str,
    path: &str,
) -> Result<crate::worktree::FileDiff, AcpError> {
    let review = RemoteReview::open(root, checkout, branch, commit, integration).await?;
    let nums = review.statistics().await?;
    let item = review
        .manifest(&nums)
        .await?
        .into_iter()
        .find(|entry| entry.path == path)
        .ok_or_else(|| AcpError::Git("The file is not in the current diff.".into()))?;
    let old = item.old_path.as_deref().unwrap_or(path);
    let paths = format!("{} {}", quote(path), quote(old));
    let (unified_diff, mut truncated) = review.patch(&paths).await?;
    let mut binary = item.binary;
    let mut content = [None, None];
    if !binary {
        for (index, revision, name) in [(0, review.baseline.as_str(), old), (1, integration, path)]
        {
            if (index == 0 && item.status == 'A') || (index == 1 && item.status == 'D') {
                continue;
            }
            let file = if index == 1 && !review.snapshot.is_empty() {
                crate::worktree::review::workspace_diff_content(checkout, name).await?
            } else {
                review.file(revision, name).await?
            };
            if let Some((text, clipped)) = file {
                truncated |= clipped;
                binary |= text.is_none();
                content[index] = text;
            }
        }
    }
    let [original_content, modified_content] = content;
    Ok(crate::worktree::FileDiff {
        path: item.path,
        old_path: item.old_path,
        binary,
        truncated,
        original_content,
        modified_content,
        unified_diff,
    })
}

pub(crate) async fn update_checkout(
    root: &Path,
    branch: &str,
    old: &str,
    candidate: &str,
    new_head: Option<&str>,
) -> Result<(), AcpError> {
    let repo =
        remote(root).ok_or_else(|| AcpError::Git("The SSH repository is unavailable.".into()))?;
    let git = git(&repo.path);
    let reference = quote(&format!("refs/heads/{branch}"));
    let old = quote(old);
    let candidate = quote(candidate);
    let scratch = format!("mh-{}", uuid::Uuid::new_v4().simple());
    let update = if let Some(new) = new_head {
        let new = quote(new);
        format!(
            "cp \"$index\" \"$scratch\"\nGIT_INDEX_FILE=\"$scratch\" {git} -c core.splitIndex=false read-tree -u -m {old} {candidate}\nif ! {git} update-ref -m 'Meta-Harness promotion' {reference} {new} {old}; then\n GIT_INDEX_FILE=\"$scratch\" {git} read-tree -u -m {candidate} {old}\n exit 1\nfi\nif ! mv -f \"$scratch\" \"$index\"; then\n {git} update-ref {reference} {old} {new}\n GIT_INDEX_FILE=\"$scratch\" {git} read-tree -u -m {candidate} {old}\n exit 1\nfi"
        )
    } else {
        format!(
            "{git} diff --no-ext-diff --no-textconv --binary {old} {candidate} -- > \"$scratch\"\nif [ -s \"$scratch\" ]; then {git} apply --check \"$scratch\" && {git} apply \"$scratch\"; fi"
        )
    };
    let script = format!(
        "set -e\nindex=$({git} rev-parse --path-format=absolute --git-path index)\nscratch=\"$index.{scratch}\"\n(umask 077; set -C; : > \"$index.lock\") || exit 1\ntrap 'rm -f \"$index.lock\" \"$scratch\"' EXIT\ntest \"$({git} symbolic-ref HEAD)\" = {reference} && test \"$({git} rev-parse HEAD)\" = {old} || {{ echo 'The SSH checkout changed after review.'; exit 1; }}\ntest -z \"$(GIT_OPTIONAL_LOCKS=0 {git} status --porcelain --untracked-files=normal)\" || {{ echo 'The SSH checkout has uncommitted changes.'; exit 1; }}\n{update}"
    );
    repo.run(&script).await?.checked().map_err(vfs_error)?;
    Ok(())
}

pub(crate) async fn merge_in_scratch_worktree(
    root: &Path,
    target: &str,
    source: &str,
) -> Result<String, AcpError> {
    let repo = registered_repository(root)?;
    let git = git(&repo.path);
    let scratch = format!(
        "{}/.meta-harness/worktrees/.promote-{}",
        repo.path,
        uuid::Uuid::new_v4().simple()
    );
    let cleanup = quote(&format!(
        "{git} worktree remove --force {}",
        quote(&scratch)
    ));
    let script = format!(
        "set -e\n{git} worktree add --quiet --detach {scratch} {target}\ntrap {cleanup} EXIT\n{git} -C {scratch} -c user.name=Meta-Harness -c user.email=meta-harness@local merge --no-commit --no-ff {source} >/dev/null 2>&1\n{git} -C {scratch} write-tree",
        scratch = quote(&scratch),
        target = quote(target),
        source = quote(source)
    );
    let tree = repo.run(&script).await?.checked().map_err(vfs_error)?;
    Ok(String::from_utf8_lossy(&tree).trim().into())
}

fn registered_repository(root: &Path) -> Result<RemotePath, AcpError> {
    repository(root).ok_or_else(|| AcpError::Git("The SSH repository is unavailable.".into()))
}

pub fn prepare_project_shell(root: &Path) -> Option<(String, RemoteCommand)> {
    let repo = repository(root)?;
    let path = repo.path.clone();
    let command = ProjectShellCleanup {
        pid: format!(
            "{}/.meta-harness/worktrees/.command-{}",
            path.trim_end_matches('/'),
            uuid::Uuid::new_v4().simple()
        ),
        repo,
    };
    let script = format!(
        "{}\n{}\nexec sh +m -i",
        command.enter_checkout(),
        track_remote_process(&command.pid)
    );
    let (program, args) = command.repo.source.endpoint().invocation(&script, true);
    Some((
        path,
        RemoteCommand {
            program,
            args: args
                .into_iter()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect(),
            cleanup: Some(CommandCleanup::Project(command)),
        },
    ))
}

pub async fn ensure_integration(
    root: &Path,
    session: &str,
    data: &Path,
) -> Result<IntegrationWorktree, AcpError> {
    let repo = registered_repository(root)?;
    let base = repo
        .git(&["symbolic-ref", "--quiet", "--short", "HEAD"], false)
        .await?;
    let base_branch =
        (base.code == 0).then(|| String::from_utf8_lossy(&base.bytes).trim().to_owned());
    let revision = repo.source.head_revision().await.map_err(vfs_error)?;
    let branch = format!("mh/{}/integration", sanitize_ref_component(session));
    let local = crate::worktree::integration_worktree_path(root, session);
    mount_checkout(
        &repo,
        &local,
        session,
        "_integration",
        &branch,
        &revision,
        data,
    )
    .await?;
    Ok(IntegrationWorktree {
        branch,
        path: local,
        base_branch,
        base_commit_sha: revision,
    })
}

pub async fn ensure_member(
    root: &Path,
    session: &str,
    base: &str,
    handle: &str,
    data: &Path,
) -> Result<MemberWorktree, AcpError> {
    let repo = registered_repository(root)?;
    let handle = sanitize_ref_component(handle);
    let name = format!("_exec_{handle}");
    let branch = format!("mh/{}/exec-{handle}", sanitize_ref_component(session));
    let local = crate::member_worktree_path(root, session, &handle);
    mount_checkout(&repo, &local, session, &name, &branch, base, data).await?;
    Ok(MemberWorktree {
        branch,
        path: local,
    })
}

async fn mount_checkout(
    repo: &RemotePath,
    local: &Path,
    session: &str,
    name: &str,
    branch: &str,
    base: &str,
    data: &Path,
) -> Result<(), AcpError> {
    if lookup(local).is_some() {
        return Ok(());
    }
    if mh_core::normalize_for_create(local)? != local {
        return Err(AcpError::Git(
            "The SSH workspace path changed on disk.".into(),
        ));
    }
    let managed = format!(
        "{}/.meta-harness/worktrees/{}",
        repo.path.trim_end_matches('/'),
        sanitize_ref_component(session)
    );
    let path = format!("{managed}/{name}");
    let git = git(&repo.path);
    let configure = format!(
        r#"set -e
cd {}
{}
if [ -e {sync_lock} ] || [ -L {sync_lock} ]; then
  printf 'The SSH checkout has unconfirmed synchronization. Retry after it finishes.\n' >&2
  exit 125
fi
exclude=$({git} rev-parse --path-format=absolute --git-path info/exclude)
info=${{exclude%/*}}
if [ ! -e "$info" ] && [ ! -L "$info" ]; then
  mkdir "$info" || [ -d "$info" ]
fi
if [ ! -d "$info" ] || [ -L "$info" ] || [ -L "$exclude" ] || {{ [ -e "$exclude" ] && [ ! -f "$exclude" ]; }}; then
  printf 'Expected a Git info directory and a regular exclude file.\n' >&2
  exit 125
fi
if [ ! -f "$exclude" ] || ! grep -Fqx '.meta-harness/' "$exclude"; then
  printf '\n.meta-harness/\n' >> "$exclude"
fi
if [ ! -L {path} ] && [ -f {dot_git} ]; then
  attached=$({direct_head})
  test "$attached" = {reference}
else
  if {git} show-ref --verify --quiet {reference}; then
    {git} worktree add --quiet {path} {branch}
  else
    {git} worktree add --quiet -b {branch} {path} {base}
  fi
fi
{git} -C {path} rev-parse --verify HEAD"#,
        quote(&repo.path),
        safe_directories(
            &format!(
                ".meta-harness/worktrees/{}",
                sanitize_ref_component(session)
            ),
            true
        ),
        path = quote(&path),
        dot_git = quote(&format!("{path}/.git")),
        sync_lock = quote(&format!("{path}.mh-sync-lock")),
        direct_head = direct_head(&path),
        reference = quote(&format!("refs/heads/{branch}")),
        branch = quote(branch),
        base = quote(base),
    );
    let output = repo.run(&configure).await?.checked().map_err(vfs_error)?;
    let revision = String::from_utf8_lossy(&output).trim().to_string();
    let parent = local
        .parent()
        .ok_or_else(|| AcpError::Git("Missing SSH workspace parent.".into()))?;
    let upper = parent.join(".vfs-upper").join(name);
    mh_core::scoped_file::create_dir_all(local)?;
    let workspace = Arc::new(
        VirtualWorkspace::open(repo.source.clone(), &revision, data, &upper)
            .await
            .map_err(vfs_error)?,
    );
    let local = dunce::canonicalize(local)?;
    virtual_worktrees::mount_ssh(&local, Arc::clone(&workspace)).await?;
    let remote = RemotePath {
        source: repo.source.clone(),
        path,
    };
    let checkout = Arc::new(RemoteWorktree {
        remote,
        branch: branch.to_owned(),
        workspace,
        commands: Arc::default(),
    });
    worktrees()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(local, checkout);
    Ok(())
}

pub struct RemoteWorktree {
    remote: RemotePath,
    branch: String,
    workspace: Arc<VirtualWorkspace>,
    commands: Arc<AsyncMutex<()>>,
}

fn safe_directories(path: &str, create: bool) -> String {
    let mut commands = String::new();
    let mut parent = String::new();
    for component in path.split('/').filter(|part| !part.is_empty()) {
        parent.push('/');
        parent.push_str(component);
        let parent = quote(&format!(".{}", parent));
        let lookup = if create {
            format!("(test -d {parent} || mkdir {parent})")
        } else {
            format!("test -d {parent}")
        };
        let _ = writeln!(commands, "test ! -L {parent} && {lookup} || exit 125");
    }
    commands
}

fn safe_delta(path: &RelPath) -> bool {
    !path.is_root()
        && !path.as_str().split('/').any(|name| {
            name.eq_ignore_ascii_case(".git") || name.eq_ignore_ascii_case(".meta-harness")
        })
}

// Read the direct HEAD rather than following a chain of symbolic branches.
// Linked checkouts on older Git also store it in a regular files-backend file.
// Parenthesize case patterns for Bash 3.2 when the caller uses $().
fn direct_head(path: &str) -> String {
    let git = git(path);
    format!(
        r#"
admin=$({git} rev-parse --absolute-git-dir) || exit 125
head="$admin/HEAD"
if [ -L "$head" ] || [ ! -f "$head" ]; then
  printf 'The SSH checkout needs a regular HEAD file and Git files ref storage.\n' >&2
  exit 125
fi
value=$(cat "$head") || exit 125
case "$value" in
  ('ref: refs/'*) printf '%s\n' "${{value#ref: }}" ;;
  (*)
    case "$value" in (''|*[!0-9a-fA-F]*) exit 125 ;; esac
    [ "${{#value}}" -eq 40 ] || [ "${{#value}}" -eq 64 ] || exit 125
    ;;
esac"#
    )
}

fn reject_nested_untracked(git: &str) -> String {
    format!(
        r#"
(
  set -e
  admin=$({git} rev-parse --absolute-git-dir)
  nested=$(mktemp "$admin/mh-untracked-XXXXXXXX")
  trap 'rm -f -- "$nested"' EXIT
  {git} -c core.quotePath=true ls-files --others --exclude-standard > "$nested"
  {git} -c core.quotePath=true ls-files --others --ignored --exclude-standard >> "$nested"
  if grep -E '/"?$' "$nested" >/dev/null; then
    printf 'Move the untracked nested Git checkout out of this SSH worktree before archiving or deleting it.\n' >&2
    exit 125
  else
    test "$?" -eq 1
  fi
)"#
    )
}

// Keep an in-flight mutation visible on the SSH host even if the control
// channel closes before it can acknowledge completion.
fn sync_fence(path: &str, script: &str) -> String {
    sync_fence_for_shell_path(&quote(path), script)
}

fn sync_fence_for_shell_path(path: &str, script: &str) -> String {
    format!(
        r#"
(
checkout={path}
lock="$checkout.mh-sync-lock"
(umask 077; mkdir "$lock") 2>/dev/null || {{
  printf 'The SSH checkout has unconfirmed synchronization. Wait for the remote command to finish, then retry.\n' >&2
  exit 125
}}
trap 'rmdir -- "$lock"' EXIT
trap 'exit 125' HUP INT TERM
test -f "$checkout/.git" || exit 125
(
{script}
)
)"#
    )
}

// Compare staged state, tracked edits, and the bytes of untracked and ignored
// entries without storing a second copy of their contents on the SSH host.
fn checkout_fingerprint(path: &str) -> String {
    let git = git(path);
    format!(
        r#"
(
  set -e
  export GIT_OPTIONAL_LOCKS=0
  cd {path}
  admin=$({git} rev-parse --absolute-git-dir)
  scratch=$(mktemp -d "$admin/mh-fingerprint-XXXXXXXX")
  trap 'rm -f -- "$scratch/stream" "$scratch/digest" "$scratch/paths"; rmdir -- "$scratch"' EXIT
  if command -v sha256sum >/dev/null 2>&1; then
    hash_stream() {{ sha256sum; }}
  elif command -v shasum >/dev/null 2>&1; then
    hash_stream() {{ shasum -a 256; }}
  elif command -v sha256 >/dev/null 2>&1; then
    hash_stream() {{ sha256 -q; }}
  else
    printf 'A SHA-256 utility is required to verify the SSH checkout before removal.\n' >&2
    exit 125
  fi
  digest() {{
    mkfifo "$scratch/stream"
    hash_stream < "$scratch/stream" > "$scratch/digest" &
    reader=$!
    status=0
    "$@" > "$scratch/stream" || status=$?
    wait "$reader"
    test "$status" -eq 0 || exit "$status"
    read -r hash rest < "$scratch/digest"
    printf '%s\n' "$hash"
    rm -f -- "$scratch/stream" "$scratch/digest"
  }}
  staged=$(digest {git} ls-files --stage -z)
  unstaged=$(digest {git} diff --no-ext-diff --no-textconv --no-renames --binary --full-index --ignore-submodules=none --)
  {git} ls-files --others --exclude-standard -z > "$scratch/paths"
  {git} ls-files --others --ignored --exclude-standard -z >> "$scratch/paths"
  other=empty
  if [ -s "$scratch/paths" ]; then
    other=$(digest tar -cf - --no-recursion --null -T "$scratch/paths")
  fi
  printf '%s %s %s' "$staged" "$unstaged" "$other"
)"#,
        path = quote(path)
    )
}

fn require_checkout_fingerprint(path: &str, expected: &str) -> String {
    format!(
        r#"
fingerprint=$({command})
if [ "$fingerprint" != {expected} ]; then
  printf 'The SSH checkout files changed after preservation. Retry to preserve the current files before removal.\n' >&2
  exit 125
fi"#,
        command = checkout_fingerprint(path),
        expected = quote(expected),
    )
}

impl RemoteWorktree {
    pub(crate) async fn verify_managed_head(&self) -> Result<(), AcpError> {
        let head = self
            .remote
            .run(&direct_head(&self.remote.path))
            .await?
            .checked()
            .map_err(vfs_error)?;
        let expected = format!("refs/heads/{}", self.branch);
        if String::from_utf8_lossy(&head).trim() == expected {
            Ok(())
        } else {
            Err(AcpError::Git(format!(
                "Switch the SSH checkout back to {} before running a turn. Archive or delete can preserve off-branch work separately.",
                self.branch
            )))
        }
    }

    pub fn try_lock(&self) -> Result<OwnedMutexGuard<()>, AcpError> {
        Arc::clone(&self.commands).try_lock_owned().map_err(|_| {
            AcpError::Git(
                "The SSH worktree is running a command. Try again after it finishes.".into(),
            )
        })
    }
    async fn require_no_merge(&self) -> Result<(), AcpError> {
        let git = git(&self.remote.path);
        self.remote.run(&format!(
            r#"admin=$({git} rev-parse --absolute-git-dir) && [ ! -e "$admin/MERGE_HEAD" ] || {{ printf 'Finish the pending SSH merge before editing a file.\n' >&2; exit 125; }}"#
        )).await?.checked().map_err(vfs_error)?;
        Ok(())
    }

    async fn edit_file(
        &self,
        relative: &str,
        previous: &[u8],
        content: &[u8],
    ) -> Result<String, AcpError> {
        let _command = self.try_lock()?;
        let path = RelPath::try_from(relative.to_owned()).map_err(vfs_error)?;
        let reference = || async {
            let result = self.remote.git(&["rev-parse", "HEAD"], false).await?;
            Ok::<_, AcpError>(
                String::from_utf8_lossy(&result.checked().map_err(vfs_error)?)
                    .trim()
                    .to_owned(),
            )
        };
        self.verify_managed_head().await?;
        self.require_no_merge().await?;
        let head = reference().await?;
        let dirty = self
            .remote
            .git(&["status", "--porcelain", "-z"], false)
            .await?
            .checked()
            .map_err(vfs_error)?;
        if !dirty.is_empty() || self.has_local_edits() || head != self.workspace.revision() {
            return Err(AcpError::Git(
                "Finish pending SSH integration changes before editing a file.".into(),
            ));
        }
        self.remote
            .git(
                &[
                    "--literal-pathspecs",
                    "ls-files",
                    "--error-unmatch",
                    "--",
                    relative,
                ],
                false,
            )
            .await?
            .checked()
            .map_err(vfs_error)?;
        if self
            .workspace
            .read(&path, 0, previous.len() + 1)
            .await
            .map_err(vfs_error)?
            != previous
        {
            return Err(AcpError::Git(
                "The SSH workspace file changed before it could be saved.".into(),
            ));
        }
        self.workspace
            .replace_file(&path, content)
            .await
            .map_err(vfs_error)?;
        let result = async {
            self.sync_paths(vec![path.clone()]).await?;
            self.verify_managed_head().await?;
            self.require_no_merge().await?;
            let message = format!("chore(user): edit {relative}");
            self.remote
                .git(
                    &[
                        "--literal-pathspecs",
                        "commit",
                        "--quiet",
                        "--only",
                        "--no-verify",
                        "-m",
                        &message,
                        "--",
                        relative,
                    ],
                    true,
                )
                .await?
                .checked()
                .map_err(vfs_error)?;
            Ok::<_, AcpError>(())
        }
        .await;
        if let Err(error) = result {
            // A lost connection can obscure a successful remote commit. Check HEAD before rolling back.
            if reference().await.is_ok_and(|current| current == head)
                && self
                    .workspace
                    .read(&path, 0, content.len() + 1)
                    .await
                    .is_ok_and(|current| current == content)
            {
                let rollback = async {
                    self.workspace
                        .discard_changes(std::slice::from_ref(&path))
                        .await
                        .map_err(vfs_error)?;
                    self.sync_paths(vec![path.clone()]).await?;
                    Ok::<_, AcpError>(())
                }
                .await;
                if let Err(rollback_error) = rollback {
                    tracing::warn!(%rollback_error, %relative, "Could not restore the SSH file after an unsuccessful checkpoint");
                }
            }
            return Err(error);
        }
        let committed = reference().await?;
        if let Err(error) = self.workspace.advance(&committed, &[path]).await {
            tracing::warn!(%error, commit = %committed, "The SSH file checkpoint succeeded but the local overlay still requires a refresh");
        }
        Ok(committed)
    }

    pub(crate) fn has_local_edits(&self) -> bool {
        self.workspace.dirty_paths().iter().any(safe_delta)
    }

    pub(crate) async fn refresh_after_base_update(&self, revision: &str) -> Result<(), AcpError> {
        self.workspace
            .advance(revision, &[])
            .await
            .map_err(vfs_error)
    }

    pub(crate) async fn commit(
        &self,
        local: &Path,
        handle: &str,
        summary: &str,
    ) -> Result<Option<(String, mh_core::DiffStat, Vec<String>)>, AcpError> {
        let _command = self.try_lock()?;
        if crate::worktree::worktree_has_merge(local).await? {
            return Err(AcpError::Git(
                "Finish the SSH worktree's in-progress merge before saving edits.".into(),
            ));
        }
        let previous = crate::worktree::git_value(local, &["rev-parse", "HEAD"]).await?;
        let dirty = self.sync_dirty().await?;
        let git = git(&self.remote.path);
        for path in dirty.iter().filter(|path| {
            !self
                .workspace
                .lookup(path)
                .is_ok_and(|entry| entry.kind == EntryKind::Directory)
        }) {
            let name = quote(path.as_str());
            self.checked(&format!("if {git} --literal-pathspecs ls-files --error-unmatch -- {name} >/dev/null 2>&1; then\n {git} --literal-pathspecs add -A -- {name}\nelif {{ [ -f {name} ] || [ -L {name} ]; }} && ! {git} --literal-pathspecs check-ignore -q -- {name}; then\n {git} --literal-pathspecs add -- {name}\nfi")).await?;
        }
        let changed = self
            .remote
            .git(&["diff", "--cached", "--quiet", "--"], false)
            .await?;
        if changed.code == 0 {
            return Ok(None);
        }
        if changed.code != 1 {
            changed.checked().map_err(vfs_error)?;
        }
        let message = crate::worktree::turn_commit_message(handle, summary);
        self.remote
            .git(&["commit", "-m", &message], true)
            .await?
            .checked()
            .map_err(vfs_error)?;
        let head = crate::worktree::git_value(local, &["rev-parse", "HEAD"]).await?;
        self.workspace
            .advance(&head, &dirty)
            .await
            .map_err(vfs_error)?;
        let (stat, files) = crate::worktree::compute_numstat_between(local, &previous, &head).await;
        Ok(Some((head, stat, files)))
    }

    pub(crate) async fn lock(&self) -> OwnedMutexGuard<()> {
        Arc::clone(&self.commands).lock_owned().await
    }

    async fn checked(&self, script: &str) -> Result<Vec<u8>, AcpError> {
        self.remote
            .run(&format!(
                "cd {} || exit 125\n{script}",
                quote(&self.remote.path)
            ))
            .await?
            .checked()
            .map_err(vfs_error)
    }

    async fn sync_checked(&self, script: &str) -> Result<Vec<u8>, AcpError> {
        self.checked(&sync_fence(&self.remote.path, script)).await
    }

    fn local_entry(&self, path: &RelPath) -> Result<Option<Entry>, AcpError> {
        match self.workspace.lookup(path) {
            Ok(entry) => Ok(Some(entry)),
            Err(VfsError::Io(error))
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                Ok(None)
            }
            Err(error) => Err(vfs_error(error)),
        }
    }

    async fn mark_remote_absent(&self, path: &RelPath) -> Result<(), AcpError> {
        let tracked = self
            .remote
            .git(
                &["--literal-pathspecs", "ls-files", "-z", "--", path.as_str()],
                false,
            )
            .await?
            .checked()
            .map_err(vfs_error)?;
        if tracked.is_empty() {
            self.workspace
                .mark_synced(path, false)
                .await
                .map_err(vfs_error)?;
        }
        Ok(())
    }

    pub(crate) async fn sync_dirty(&self) -> Result<Vec<RelPath>, AcpError> {
        let paths = self
            .workspace
            .dirty_paths()
            .into_iter()
            .filter(safe_delta)
            .collect();
        self.sync_paths(paths).await
    }

    async fn sync_paths(&self, mut paths: Vec<RelPath>) -> Result<Vec<RelPath>, AcpError> {
        self.sync_checked(":").await?;
        // Remove children first so renames and directory replacements leave no stale entries.
        paths.sort_by_key(|path| std::cmp::Reverse(path.as_str().matches('/').count()));
        for path in &paths {
            if self.local_entry(path)?.is_some() {
                continue;
            }
            let parent = path.parent().unwrap_or_else(RelPath::root);
            let name = quote(&format!("./{}", path.as_str()));
            let guards = safe_directories(parent.as_str(), false);
            self.sync_checked(&format!("(\n{guards}\nif [ -d {name} ] && [ ! -L {name} ]; then rmdir {name}; else rm -f {name}; fi\n)\nstatus=$?; [ \"$status\" -eq 125 ] || exit \"$status\"")).await?;
            self.mark_remote_absent(path).await?;
        }
        paths.reverse();
        for path in &paths {
            let Some(entry) = self.local_entry(path)? else {
                continue;
            };
            let parent = path.parent().unwrap_or_else(RelPath::root);
            let name = quote(&format!("./{}", path.as_str()));
            let guards = safe_directories(parent.as_str(), true);
            if entry.kind == EntryKind::Directory {
                self.sync_checked(&format!("{guards}\nif [ -L {name} ] || [ ! -d {name} ]; then rm -f {name} && mkdir {name}; fi")).await?;
                self.workspace
                    .mark_synced(path, true)
                    .await
                    .map_err(vfs_error)?;
                continue;
            }
            let temporary = quote(&format!(
                "./{}.mh-{}",
                path.as_str(),
                uuid::Uuid::new_v4().simple()
            ));
            let cleanup = quote(&format!("rm -f {temporary}"));
            if entry.kind == EntryKind::Symlink {
                let data = self.workspace.readlink(path).await.map_err(vfs_error)?;
                let link = std::str::from_utf8(&data)
                    .map_err(|_| AcpError::Git("SSH symlink targets must be UTF-8.".into()))?;
                self.sync_checked(&format!("{guards}\ntrap {cleanup} EXIT\nln -s -- {} {temporary} && {{ [ ! -d {name} ] || [ -L {name} ] || rmdir {name}; }} && rm -f {name} && mv {temporary} {name}", quote(link))).await?;
            } else {
                self.sync_checked(&format!("{guards}\n(umask 077; set -C; : > {temporary})"))
                    .await?;
                let result = self
                    .write_file(path, &temporary, &name, &guards, entry.mode)
                    .await;
                if result.is_err() {
                    let _ = self
                        .sync_checked(&format!("{guards}\nrm -f {temporary}"))
                        .await;
                }
                result?;
            }
            self.workspace
                .mark_synced(path, true)
                .await
                .map_err(vfs_error)?;
        }
        Ok(paths)
    }

    async fn write_file(
        &self,
        path: &RelPath,
        temporary: &str,
        name: &str,
        guards: &str,
        mode: u32,
    ) -> Result<(), AcpError> {
        let mut offset = 0;
        loop {
            let data = self
                .workspace
                .read(path, offset, 8 * 1024)
                .await
                .map_err(vfs_error)?;
            if data.is_empty() {
                break;
            }
            offset += data.len() as u64;
            let mut octal = String::with_capacity(data.len() * 5);
            for byte in data {
                let _ = write!(octal, "\\0{byte:03o}");
            }
            self.sync_checked(&format!(
                "{guards}\ntest ! -L {temporary} && printf '%b' '{octal}' >> {temporary}"
            ))
            .await?;
        }
        self.sync_checked(&format!("{guards}\ntest ! -L {temporary} && chmod {:o} {temporary} && {{ [ ! -d {name} ] || [ -L {name} ] || rmdir {name}; }} && rm -f {name} && mv {temporary} {name}", mode & 0o777)).await?;
        Ok(())
    }

    async fn head(&self) -> Result<String, AcpError> {
        let output = self
            .remote
            .git(&["rev-parse", "--verify", "HEAD"], false)
            .await?
            .checked()
            .map_err(vfs_error)?;
        Ok(String::from_utf8_lossy(&output).trim().to_owned())
    }

    async fn pull_changes(&self, interactive_cursor: Option<&str>) -> Result<(), AcpError> {
        let local_changes = if let Some(cursor) = interactive_cursor {
            self.workspace.changes_since(cursor).ok_or_else(|| AcpError::Git(
                "Too many local edits occurred while the SSH shell was open to synchronize safely.".into()
            ))?
        } else {
            Vec::new()
        };
        let locally_changed = |path: &RelPath| {
            local_changes
                .iter()
                .any(|changed| path.is_at_or_under(changed) || changed.is_at_or_under(path))
        };
        // A discrete command may already have advanced the mounted workspace
        // while an interactive shell was open. Read against its current revision.
        let previous = self.workspace.revision();
        let head = self.head().await?;
        let diff = self
            .remote
            .git(
                &[
                    "diff",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--no-renames",
                    "--name-only",
                    "-z",
                    &previous,
                    "--",
                ],
                false,
            )
            .await?
            .checked()
            .map_err(vfs_error)?;
        let untracked = self
            .remote
            .git(
                &["ls-files", "--others", "--exclude-standard", "-z", "--"],
                false,
            )
            .await?
            .checked()
            .map_err(vfs_error)?;
        let synced: BTreeSet<_> = self.workspace.synced_paths().into_iter().collect();
        let mut paths = [diff, untracked]
            .iter()
            .flat_map(|entries| entries.split(|byte| *byte == 0))
            .filter(|path| !path.is_empty())
            .map(|path| {
                let path = std::str::from_utf8(path)
                    .map_err(|_| AcpError::Git("SSH workspace paths must be UTF-8.".into()))?;
                RelPath::try_from(path.to_owned()).map_err(vfs_error)
            })
            .collect::<Result<BTreeSet<_>, _>>()?;
        paths.extend(synced.iter().cloned());
        let mut paths: Vec<_> = paths.into_iter().collect();
        // Process deletions below a replaced directory before installing its file.
        paths.sort_by_key(|path| std::cmp::Reverse(path.as_str().matches('/').count()));
        for path in paths.iter().filter(|path| safe_delta(path)) {
            if locally_changed(path) {
                tracing::debug!(
                    path = path.as_str(),
                    "Preserved a newer local edit during SSH shell synchronization"
                );
                continue;
            }
            let name = quote(&format!("./{}", path.as_str()));
            let parent = path.parent().unwrap_or_else(RelPath::root);
            let guards = safe_directories(parent.as_str(), false);
            let bytes = self.checked(&format!("(\n{guards}\nif [ -L {name} ]; then printf l; readlink {name}; elif [ -f {name} ]; then if [ -x {name} ]; then printf x; else printf f; fi; cat {name}; elif [ -d {name} ]; then printf d; fi\n)\nstatus=$?; [ \"$status\" -eq 125 ] || exit \"$status\"")).await?;
            self.apply_remote_file(path, &bytes).await?;
            if bytes.is_empty() {
                if synced.contains(path) {
                    self.mark_remote_absent(path).await?;
                }
            } else {
                self.workspace
                    .mark_synced(path, true)
                    .await
                    .map_err(vfs_error)?;
            }
        }
        if head != previous {
            if self.head().await? != head {
                return Err(AcpError::Git(
                    "The SSH checkout changed again while synchronizing.".into(),
                ));
            }
            let absorbed: Vec<_> = self
                .workspace
                .dirty_paths()
                .into_iter()
                .filter(|path| !locally_changed(path))
                .collect();
            self.workspace
                .advance(&head, &absorbed)
                .await
                .map_err(vfs_error)?;
        }
        Ok(())
    }

    async fn apply_remote_file(&self, path: &RelPath, bytes: &[u8]) -> Result<(), AcpError> {
        let existing = self.local_entry(path)?;
        let Some((&marker, contents)) = bytes.split_first() else {
            match existing.map(|entry| entry.kind) {
                Some(EntryKind::Directory) => self.remove_empty_tree(path).await?,
                Some(_) => self
                    .workspace
                    .remove(path, false)
                    .await
                    .map_err(vfs_error)?,
                None => {}
            }
            return Ok(());
        };
        let (kind, mode, contents) = match marker {
            b'l' => (
                EntryKind::Symlink,
                0o777,
                contents.strip_suffix(b"\n").unwrap_or(contents),
            ),
            b'x' => (EntryKind::File, 0o755, contents),
            b'f' => (EntryKind::File, 0o644, contents),
            b'd' => (EntryKind::Directory, 0o755, contents),
            _ => return Err(AcpError::Git("Invalid SSH worktree file response.".into())),
        };
        if let Some(existing) = existing {
            if existing.kind == EntryKind::Directory && kind == EntryKind::Directory {
                return Ok(());
            }
            if existing.kind == kind
                && existing.size == contents.len() as u64
                && existing.mode == mode
            {
                let matches = if kind == EntryKind::Symlink {
                    self.workspace.readlink(path).await.map_err(vfs_error)? == contents
                } else {
                    self.workspace
                        .read(path, 0, contents.len())
                        .await
                        .map_err(vfs_error)?
                        == contents
                };
                if matches {
                    return Ok(());
                }
            }
            if existing.kind == EntryKind::File && kind == EntryKind::File {
                self.workspace
                    .setattr(path, Some(mode), Some(0))
                    .await
                    .map_err(vfs_error)?;
                self.workspace
                    .write(path, 0, contents)
                    .await
                    .map_err(vfs_error)?;
                return Ok(());
            }
            if existing.kind == EntryKind::Directory {
                self.remove_empty_tree(path).await?;
            } else {
                self.workspace
                    .remove(path, false)
                    .await
                    .map_err(vfs_error)?;
            }
        }
        let mut parent = RelPath::root();
        for component in path
            .as_str()
            .split('/')
            .take(path.as_str().matches('/').count())
        {
            parent = parent.join(component).map_err(vfs_error)?;
            let existing = self.local_entry(&parent)?.map(|entry| entry.kind);
            if existing.is_some_and(|kind| kind != EntryKind::Directory) {
                self.workspace
                    .remove(&parent, false)
                    .await
                    .map_err(vfs_error)?;
            }
            if existing != Some(EntryKind::Directory) {
                self.workspace
                    .create(&parent, EntryKind::Directory, 0o755, &[])
                    .await
                    .map_err(vfs_error)?;
                self.workspace
                    .mark_synced(&parent, true)
                    .await
                    .map_err(vfs_error)?;
            }
        }
        self.workspace
            .create(path, kind, mode, contents)
            .await
            .map_err(vfs_error)?;
        Ok(())
    }

    async fn remove_empty_tree(&self, path: &RelPath) -> Result<(), AcpError> {
        let mut directories = Vec::new();
        let mut pending = vec![path.clone()];
        while let Some(directory) = pending.pop() {
            for child in self.workspace.readdir(&directory).map_err(vfs_error)? {
                if !safe_delta(&child)
                    || self
                        .local_entry(&child)?
                        .is_some_and(|entry| entry.kind != EntryKind::Directory)
                {
                    return Err(AcpError::Git(format!(
                        "The SSH command replaced {path:?}, but local files remain under it."
                    )));
                }
                pending.push(child);
            }
            directories.push(directory);
        }
        for directory in directories.iter().rev() {
            self.workspace
                .remove(directory, true)
                .await
                .map_err(vfs_error)?;
        }
        Ok(())
    }

    pub async fn prepare_command(
        self: &Arc<Self>,
        relative: &Path,
        script: &str,
        tty: bool,
    ) -> Result<RemoteCommand, AcpError> {
        let relative = relative
            .to_str()
            .ok_or_else(|| AcpError::Git("SSH command paths must be UTF-8.".into()))?
            .replace('\\', "/");
        let relative = RelPath::try_from(relative).map_err(vfs_error)?;
        let guard = self.lock().await;
        let interactive_cursor = tty.then(|| self.workspace.change_cursor());
        self.sync_dirty().await?;
        let pid = format!(
            "{}/../.command-{}",
            self.remote.path,
            uuid::Uuid::new_v4().simple()
        );
        let process_script = format!("{}\n{script}", track_remote_process(&pid));
        let dirs = safe_directories(relative.as_str(), false);
        let command = if tty {
            // OpenSSH allocates the remote controlling terminal and its session.
            process_script
        } else {
            discrete_command_script(&process_script)
        };
        let script = format!(
            "cd {} || exit 125\n{dirs}\ncd {} || exit 125\n{command}",
            quote(&self.remote.path),
            quote(&format!("./{}", relative.as_str()))
        );
        let (program, args) = self.remote.source.endpoint().invocation(&script, tty);
        Ok(RemoteCommand {
            program,
            args: args
                .into_iter()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect(),
            cleanup: Some(CommandCleanup::Worktree(WorktreeCommandCleanup {
                checkout: Arc::clone(self),
                interactive_cursor,
                pid,
                guard: (!tty).then_some(guard),
            })),
        })
    }

    /// Sync once before opening a Web Shell. Each discrete command can acquire
    /// the checkout reservation independently while the shell stays open.
    pub async fn prepare_interactive(
        self: &Arc<Self>,
        relative: &Path,
        script: &str,
    ) -> Result<RemoteCommand, AcpError> {
        self.prepare_command(relative, script, true).await
    }

    pub fn retry_interactive_preparation(self: &Arc<Self>) -> InteractiveCleanup {
        InteractiveCleanup(InteractiveCleanupKind::Worktree {
            checkout: Arc::clone(self),
            command: None,
        })
    }
}

fn discrete_command_script(script: &str) -> String {
    let script = quote(script);
    // The setsid child is not a process-group leader, so it can exec
    // without forking. The parent shell waits without needing a -w option.
    // Without setsid, reuse the session established by OpenSSH.
    format!(
        "if command -v setsid >/dev/null 2>&1 && setsid sh -c ':' >/dev/null 2>&1; then\n  setsid sh -c {script}\n  exit \"$?\"\nfi\nexec sh -c {script}"
    )
}

pub(crate) async fn diff_prefix(
    local: &Path,
    args: &[&str],
    limit: usize,
) -> Result<(String, bool), AcpError> {
    let output = git_output(local, args, false)
        .await?
        .ok_or_else(|| AcpError::Git("Missing SSH diff source.".into()))?;
    if !output.status.success() {
        return Err(AcpError::Git(
            String::from_utf8_lossy(&output.stderr).into_owned(),
        ));
    }
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    let truncated = text.len() > limit;
    text.truncate(text.floor_char_boundary(text.len().min(limit)));
    Ok((text, truncated))
}

pub(crate) async fn prune_checkouts(project: &Path, session: &str) -> Result<(), AcpError> {
    let repo = registered_repository(project)?;
    let project = dunce::canonicalize(project)?;
    let integration = crate::worktree::integration_worktree_path(&project, session);
    let parent = integration
        .parent()
        .ok_or_else(|| AcpError::Git("Missing session directory.".into()))?;
    let active = worktrees()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .keys()
        .filter(|path| path.parent() == Some(parent))
        .cloned()
        .collect::<Vec<_>>();
    let mut reservations = Vec::new();
    for path in &active {
        if let Some(worktree) = lookup(path) {
            reservations.push(worktree.try_lock()?);
            worktree
                .sync_checked(&reject_nested_untracked(&git(&worktree.remote.path)))
                .await?;
        }
    }
    for path in active {
        virtual_worktrees::unmount(&path).await?;
        worktrees()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&path);
    }
    virtual_worktrees::ensure_native_mount_idle(parent)?;
    let managed = format!(
        ".meta-harness/worktrees/{}",
        sanitize_ref_component(session)
    );
    let git = git(&repo.path);
    let cleanup = repo.run(&format!(
        r#"set -e
cd {root}
managed={managed}
for directory in .meta-harness .meta-harness/worktrees "$managed"; do
  if [ -L "$directory" ]; then printf 'Unexpected SSH checkout symlink: %s\n' "$directory" >&2; exit 125; fi
  [ -d "$directory" ] || exit 0
done
for path in "$managed"/_integration "$managed"/_exec_*; do
  if [ ! -L "$path" ] && [ -f "$path/.git" ]; then
    {remove_checkout}
  fi
done
for path in "$managed"/.command-* "$managed"/.review-*; do
  name=${{path##*/}}
  id=${{name#.*-}}
  case "$name" in .review-*.lock) id=${{id%.lock}};; esac
  [ "${{#id}}" -eq 32 ] || continue
  case "$id" in *[!0-9a-f]*) continue;; esac
  if [ -f "$path" ] || [ -L "$path" ]; then rm -f -- "$path"; fi
done
for path in "$managed"/* "$managed"/.[!.]* "$managed"/..?*; do
  if [ -e "$path" ] || [ -L "$path" ]; then
    printf 'Preserved unexpected content under %s\n' "$managed" >&2
    exit 0
  fi
done
rmdir "$managed"
"#,
        root = quote(&repo.path),
        managed = quote(&managed),
        remove_checkout = sync_fence_for_shell_path("\"$path\"", &format!("set -e\n{}\n{git} worktree remove --force \"$path\"", reject_nested_untracked("git -C \"$path\""))),
    )).await?;
    if cleanup.code == 0 && !cleanup.stderr.is_empty() {
        tracing::warn!(detail = %String::from_utf8_lossy(&cleanup.stderr).trim(), "SSH checkout cleanup");
    }
    cleanup.checked().map_err(vfs_error)?;
    prune_local_checkouts(parent).await?;
    Ok(())
}

pub(crate) async fn preserve_and_prune_checkouts(
    project: &Path,
    session: &str,
    only: Option<&std::ffi::OsStr>,
    data_dir: &Path,
    intent: crate::worktree::CleanupIntent<'_>,
) -> Result<Vec<String>, AcpError> {
    let deleting_chat = matches!(intent, crate::worktree::CleanupIntent::DeleteChat);
    let project = project.to_owned();
    let project = tokio::task::spawn_blocking(move || dunce::canonicalize(project))
        .await
        .map_err(std::io::Error::other)??;
    let repo = registered_repository(&project)?;
    let root = repo
        .git(&["rev-parse", "--show-toplevel"], false)
        .await?
        .checked()
        .map_err(vfs_error)?;
    let root = std::str::from_utf8(&root)
        .map_err(std::io::Error::other)?
        .trim_end();
    let sid = sanitize_ref_component(session);
    let remote_parent = format!(
        "{}/.meta-harness/worktrees/{sid}/",
        root.trim_end_matches('/')
    );
    let local = crate::worktree::integration_worktree_path(&project, session);
    let parent = local
        .parent()
        .ok_or_else(|| AcpError::Git("Missing local SSH checkout parent.".into()))?;
    let list = repo
        .git(&["worktree", "list", "--porcelain", "-z"], false)
        .await?
        .checked()
        .map_err(vfs_error)?;
    let mut fields = list.split(|byte| *byte == 0);
    let mut locations = Vec::new();
    let mut saved = Vec::new();
    let mut reservations = Vec::new();
    loop {
        let row = fields
            .by_ref()
            .take_while(|field| !field.is_empty())
            .collect::<Vec<_>>();
        if row.is_empty() {
            break;
        }
        let Some(path) = row
            .iter()
            .find_map(|field| std::str::from_utf8(field.strip_prefix(b"worktree ")?).ok())
        else {
            continue;
        };
        let Some(name) = path
            .strip_prefix(&remote_parent)
            .filter(|name| checkout_dir_name(name) && only.is_none_or(|only| only == *name))
        else {
            continue;
        };
        let head = row
            .iter()
            .find_map(|field| std::str::from_utf8(field.strip_prefix(b"HEAD ")?).ok())
            .filter(|head| {
                matches!(head.len(), 40 | 64) && head.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
            .ok_or_else(|| AcpError::Git("The SSH checkout has no verified HEAD.".into()))?;
        let attached = row
            .iter()
            .find_map(|field| std::str::from_utf8(field.strip_prefix(b"branch ")?).ok())
            .unwrap_or("");
        let role = if name == "_integration" {
            "integration".to_owned()
        } else {
            format!("exec-{}", &name[6..])
        };
        let checkout = parent.join(name);
        let expected = format!("refs/heads/mh/{sid}/{role}");
        let reference = format!(
            "refs/heads/mh-recovered/{sid}/{role}-{}",
            uuid::Uuid::new_v4().simple()
        );
        let archive =
            matches!(intent, crate::worktree::CleanupIntent::Archive(_)) && attached == expected;
        let active = lookup(&checkout);
        if let Some(active) = &active {
            reservations.push(active.try_lock()?);
            active.checked(&reject_nested_untracked(&git(path))).await?;
            if archive || deleting_chat {
                active.sync_dirty().await?;
            }
        }
        let result = repo.run(&sync_fence(path, &format!(r#"set -e
cwd={path}
test ! -L "$cwd" && test ! -L "$cwd/.git" && test -f "$cwd/.git"
common=$({root_git} rev-parse --path-format=absolute --git-common-dir)
admin=$({git} rev-parse --absolute-git-dir)
test "${{admin%/*}}" = "$common/worktrees"
for file in HEAD gitdir commondir; do
  test ! -L "$admin/$file" && test -f "$admin/$file"
done
test "$(cat "$admin/gitdir")" = "$cwd/.git"
case "$(cat "$admin/commondir")" in ../..|"$common") ;; *) exit 125;; esac
test "$({git} rev-parse HEAD)" = {head}
attached=$({direct_head})
test "$attached" = {attached}
for marker in MERGE_HEAD CHERRY_PICK_HEAD REVERT_HEAD rebase-apply rebase-merge sequencer; do
  if [ -e "$admin/$marker" ] || [ -L "$admin/$marker" ]; then
    printf 'Finish the Git operation before removing the SSH checkout.\n' >&2
    exit 125
  fi
done
{reject_nested}
if [ {archive} = yes ]; then
  {git} add -A
  if ! {git} diff --cached --quiet; then
    {git} -c user.name=Meta-Harness -c user.email=meta-harness@local -c commit.gpgSign=false commit -m 'Save SSH workspace before archive' >&2
  fi
else
  stash=$({git} -c user.name=Meta-Harness -c user.email=meta-harness@local -c commit.gpgSign=false stash create 'Meta-Harness recovery')
  scratch=$(mktemp -d "$admin/mh-recovery-XXXXXXXX")
  trap 'rm -f -- "$scratch/index" "$scratch/paths" "$scratch/ignored"; rmdir -- "$scratch"' EXIT
  {git} ls-files --others --ignored --exclude-standard -z -- . ':(exclude,top,icase).meta-harness' > "$scratch/ignored"
  if [ {preserve_ignored} = yes ] && [ -s "$scratch/ignored" ]; then
    umask 077
    owner=$(cd "$HOME" && pwd -P)
    root=$(cd {root} && pwd -P)
    test ! -L "$owner/.meta-harness"
    test ! -L "$owner/.meta-harness/recovery"
    mkdir -p -- "$owner/.meta-harness/recovery"
    recovery=$(cd "$owner/.meta-harness/recovery" && pwd -P)
    case "$recovery/" in "$root/"*) printf 'The SSH recovery directory is inside this repository.\n' >&2; exit 125;; esac
    private=$(mktemp -d "$recovery/session-XXXXXXXX")
    (cd "$cwd" && tar -cf "$private/ignored.tar" --no-recursion --null -T "$scratch/ignored")
    tar -tf "$private/ignored.tar" >/dev/null
    printf 'ignored %s\n' "$private/ignored.tar"
  fi
  {git} ls-files --others --exclude-standard -z > "$scratch/paths"
  if [ -s "$scratch/paths" ]; then
    export GIT_INDEX_FILE="$scratch/index"
    {git} read-tree --empty
    {git} --literal-pathspecs add --pathspec-from-file="$scratch/paths" --pathspec-file-nul
    untracked_tree=$({git} write-tree)
    unset GIT_INDEX_FILE
    untracked=$({git} -c user.name=Meta-Harness -c user.email=meta-harness@local -c commit.gpgSign=false commit-tree "$untracked_tree" -m 'Untracked recovery files')
    if [ -n "$stash" ]; then
      staged=$({git} rev-parse "$stash^2")
      tree=$({git} rev-parse "$stash^{{tree}}")
    else
      tree=$({git} rev-parse 'HEAD^{{tree}}')
      staged=$({git} -c user.name=Meta-Harness -c user.email=meta-harness@local -c commit.gpgSign=false commit-tree "$tree" -p HEAD -m 'Staged recovery files')
    fi
    stash=$({git} -c user.name=Meta-Harness -c user.email=meta-harness@local -c commit.gpgSign=false commit-tree "$tree" -p HEAD -p "$staged" -p "$untracked" -m 'Meta-Harness workspace recovery')
  fi
  if [ -n "$stash" ] || [ {attached} != {expected} ]; then
    {git} update-ref --no-deref {reference} "${{stash:-HEAD}}" ''
    if [ -n "$stash" ]; then printf 'stash\n'; else printf 'commit\n'; fi
  fi
fi
verified_head=$({git} rev-parse --verify HEAD)
fingerprint=$({fingerprint})
printf 'head %s\nfingerprint %s\n' "$verified_head" "$fingerprint""#,
            git = git(path), root_git = git(&repo.path), root = quote(root), path = quote(path), head = quote(head), attached = quote(attached),
            direct_head = direct_head(path), reject_nested = reject_nested_untracked(&git(path)),
            fingerprint = checkout_fingerprint(path),
            expected = quote(&expected), archive = if archive { "yes" } else { "no" }, reference = quote(&reference),
            preserve_ignored = if deleting_chat { "no" } else { "yes" },
        ))).await?.checked().map_err(vfs_error)?;
        let result = String::from_utf8_lossy(&result);
        let preserved_head = result
            .lines()
            .find_map(|line| line.strip_prefix("head "))
            .filter(|head| {
                matches!(head.len(), 40 | 64) && head.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
            .ok_or_else(|| {
                AcpError::Git(
                    "Could not confirm the SSH checkout HEAD after preserving work.".into(),
                )
            })?;
        let fingerprint = result
            .lines()
            .find_map(|line| line.strip_prefix("fingerprint "))
            .filter(|value| !value.is_empty())
            .ok_or_else(|| {
                AcpError::Git(
                    "Could not confirm the SSH checkout files after preserving work.".into(),
                )
            })?;
        for line in result.lines() {
            match line {
                "stash" => locations.push(format!("Preserved SSH checkout {name} in {reference}; at {head}, run git stash apply --index {reference} on the SSH host.")),
                "commit" => locations.push(format!("Preserved SSH checkout {name} in {reference} on the SSH host.")),
                line if line.starts_with("ignored ") => locations.push(format!("Preserved ignored SSH files outside Git at {}.", &line[8..])),
                _ => {}
            }
        }
        let has_overlay_state = virtual_worktrees::marker(&checkout)
            .and_then(|marker| marker.parent().map(|upper| upper.join("state.json")))
            .is_some_and(|state| state.is_file());
        // An inactive local SSH overlay can contain changes that have never reached the host.
        if has_overlay_state
            && (!deleting_chat
                || active.is_none() && virtual_worktrees::has_dirty_backing(&checkout)?)
        {
            let location =
                crate::worktree::preserve_upper(&checkout, data_dir, session, head).await?;
            locations.push(if deleting_chat {
                "Kept unsynced edits from the SSH checkout. Review them in Settings → Storage & data.".into()
            } else {
                location
            });
        }
        saved.push((
            checkout,
            path.to_owned(),
            attached.to_owned(),
            preserved_head.to_owned(),
            fingerprint.to_owned(),
        ));
    }
    for (checkout, remote, attached, preserved_head, fingerprint) in &saved {
        let checkout_git = git(remote);
        let root_git = git(&repo.path);
        let remove = format!(
            r#"set -e
direct=$({direct})
head=$({checkout_git} rev-parse --verify HEAD)
if [ "$direct" != {attached} ] || [ "$head" != {head} ]; then
  printf 'The SSH checkout changed after it was preserved. Retry to inspect its current work.\n' >&2
  exit 125
fi
{reject_nested}
{require_fingerprint}
{root_git} 'worktree' 'remove' '--force' {remote}"#,
            direct = direct_head(remote),
            attached = quote(attached),
            head = quote(preserved_head),
            reject_nested = reject_nested_untracked(&checkout_git),
            require_fingerprint = require_checkout_fingerprint(remote, fingerprint),
            remote = quote(remote),
        );
        virtual_worktrees::unmount(checkout).await?;
        worktrees()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(checkout);
        let result = match repo.run(&sync_fence(remote, &remove)).await {
            Ok(output) => output.checked().map_err(vfs_error),
            Err(error) => Err(error),
        };
        if let Err(error) = result {
            return Err(AcpError::Git(format!(
                "Could not remove the preserved SSH checkout: {error}\n{}",
                locations.join("\n")
            )));
        }
        virtual_worktrees::discard_new_backing(checkout).await?;
    }
    if only.is_none() {
        prune_local_checkouts(parent).await?;
    }
    Ok(locations)
}

fn checkout_dir_name(name: &str) -> bool {
    name == "_integration"
        || name
            .strip_prefix("_exec_")
            .is_some_and(|handle| !handle.is_empty() && sanitize_ref_component(handle) == handle)
}

async fn managed_children(path: &Path) -> Result<Option<tokio::fs::ReadDir>, AcpError> {
    match tokio::fs::symlink_metadata(path).await {
        Ok(info) if info.is_dir() && dunce::canonicalize(path)? == path => {
            Ok(Some(tokio::fs::read_dir(path).await?))
        }
        Ok(_) => {
            tracing::warn!(path = %path.display(), "Preserved unexpected SSH checkout entry");
            Ok(None)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn remove_empty_local_dir(path: &Path) -> Result<(), AcpError> {
    match mh_core::scoped_file::remove_empty_dir(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::DirectoryNotEmpty => {
            tracing::warn!(path = %path.display(), "Preserved unexpected SSH checkout contents");
            Ok(())
        }
        Err(error) => Err(error.into()),
    }
}

async fn prune_local_checkouts(parent: &Path) -> Result<(), AcpError> {
    let Some(mut entries) = managed_children(parent).await? else {
        return Ok(());
    };
    while let Some(entry) = entries.next_entry().await? {
        let name = entry.file_name();
        if name.to_str().is_some_and(checkout_dir_name)
            && managed_children(&entry.path()).await?.is_some()
        {
            remove_empty_local_dir(&entry.path())?;
        }
    }
    drop(entries);
    let upper = parent.join(".vfs-upper");
    if let Some(mut entries) = managed_children(&upper).await? {
        while let Some(entry) = entries.next_entry().await? {
            if entry.file_name().to_str().is_some_and(checkout_dir_name)
                && managed_children(&entry.path()).await?.is_some()
            {
                prune_local_upper(&entry.path()).await?;
            }
        }
        drop(entries);
        remove_empty_local_dir(&upper)?;
    }
    remove_empty_local_dir(parent)
}

async fn prune_local_upper(upper: &Path) -> Result<(), AcpError> {
    let files = upper.join("files");
    if let Some(mut entries) = managed_children(&files).await? {
        while let Some(entry) = entries.next_entry().await? {
            if entry.file_type().await?.is_file()
                && entry.file_name().to_str().is_some_and(|name| {
                    name.len() == 32 && name.bytes().all(|byte| byte.is_ascii_hexdigit())
                })
            {
                mh_core::scoped_file::remove_file(&entry.path())?;
            }
        }
        drop(entries);
        remove_empty_local_dir(&files)?;
    }
    let state = upper.join("state.json");
    match tokio::fs::symlink_metadata(&state).await {
        Ok(info) if info.is_file() => mh_core::scoped_file::remove_file(&state)?,
        Ok(_) => {
            tracing::warn!(path = %state.display(), "Preserved unexpected SSH overlay state entry")
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    remove_empty_local_dir(upper)
}

enum CommandCleanup {
    Worktree(WorktreeCommandCleanup),
    Project(ProjectShellCleanup),
}

impl CommandCleanup {
    async fn finish(self, cancel: bool) -> Result<(), AcpError> {
        match self {
            Self::Worktree(cleanup) => cleanup.finish(cancel).await,
            Self::Project(cleanup) => cleanup.finish(cancel).await,
        }
    }
}

struct WorktreeCommandCleanup {
    checkout: Arc<RemoteWorktree>,
    interactive_cursor: Option<String>,
    pid: String,
    guard: Option<OwnedMutexGuard<()>>,
}

impl WorktreeCommandCleanup {
    async fn finish(self, cancel: bool) -> Result<(), AcpError> {
        let _guard = match self.guard {
            Some(guard) => guard,
            None => self.checkout.lock().await,
        };
        finish_remote_command(
            &self.checkout,
            self.interactive_cursor.as_deref(),
            &self.pid,
            cancel,
        )
        .await
    }
}

#[derive(Clone)]
struct ProjectShellCleanup {
    repo: RemotePath,
    pid: String,
}

impl ProjectShellCleanup {
    fn enter_checkout(&self) -> String {
        format!(
            "cd {} || exit 125\n{}",
            quote(&self.repo.path),
            safe_directories(".meta-harness/worktrees", false)
        )
    }

    async fn finish(&self, cancel: bool) -> Result<(), AcpError> {
        let script = format!(
            "{}\n{}",
            self.enter_checkout(),
            stop_remote_process(&self.pid, cancel)
        );
        self.repo.run(&script).await?.checked().map_err(vfs_error)?;
        Ok(())
    }
}

fn track_remote_process(pid: &str) -> String {
    format!(
        "(umask 077; set -C; printf '%s\\n' \"$$\" > {}) || exit 125",
        quote(pid)
    )
}

async fn finish_remote_command(
    checkout: &RemoteWorktree,
    interactive_cursor: Option<&str>,
    pid: &str,
    cancel: bool,
) -> Result<(), AcpError> {
    checkout.sync_checked(":").await?;
    checkout.checked(&stop_remote_process(pid, cancel)).await?;
    checkout.pull_changes(interactive_cursor).await
}

fn stop_remote_process(pid: &str, cancel: bool) -> String {
    let pid = quote(pid);
    let stop = if cancel {
        "kill -TERM -\"$number\" 2>/dev/null || :; sleep 0.2; kill -KILL -\"$number\" 2>/dev/null || :"
    } else {
        "kill -TERM -\"$number\" 2>/dev/null || :"
    };
    format!(
        "if [ -f {pid} ]; then\n IFS= read -r number < {pid}\n case \"$number\" in ''|*[!0-9]*) exit 125;; esac\n if [ \"$number\" -gt 1 ]; then {stop}; fi\n rm -f {pid}\nfi"
    )
}

/// The remote operations needed to finish a stopped interactive shell.
pub struct InteractiveCleanup(InteractiveCleanupKind);

enum InteractiveCleanupKind {
    Worktree {
        checkout: Arc<RemoteWorktree>,
        command: Option<(String, String)>,
    },
    Project(ProjectShellCleanup),
}

impl InteractiveCleanup {
    pub async fn finish(&self) -> Result<(), AcpError> {
        match &self.0 {
            InteractiveCleanupKind::Worktree { checkout, command } => {
                let _guard = checkout.lock().await;
                if let Some((cursor, pid)) = command {
                    finish_remote_command(checkout, Some(cursor), pid, true).await
                } else {
                    checkout.sync_dirty().await.map(|_| ())
                }
            }
            InteractiveCleanupKind::Project(cleanup) => cleanup.finish(true).await,
        }
    }
}

pub struct RemoteCommand {
    pub program: PathBuf,
    pub args: Vec<String>,
    cleanup: Option<CommandCleanup>,
}

impl RemoteCommand {
    pub fn interactive_cleanup(&self) -> Option<InteractiveCleanup> {
        let cleanup = match self.cleanup.as_ref()? {
            CommandCleanup::Worktree(cleanup) => InteractiveCleanupKind::Worktree {
                checkout: Arc::clone(&cleanup.checkout),
                command: Some((cleanup.interactive_cursor.clone()?, cleanup.pid.clone())),
            },
            CommandCleanup::Project(cleanup) => InteractiveCleanupKind::Project(cleanup.clone()),
        };
        Some(InteractiveCleanup(cleanup))
    }

    pub async fn finish(mut self, cancel: bool) -> Result<(), AcpError> {
        if let Some(cleanup) = self.cleanup.take() {
            // Keep cancellation cleanup alive if its caller disconnects while it is running.
            tokio::spawn(cleanup.finish(cancel))
                .await
                .map_err(std::io::Error::other)??;
        }
        Ok(())
    }
}

pub fn terminal_script(
    command: &str,
    args: &[String],
    env: impl IntoIterator<Item = (String, String)>,
) -> Result<String, AcpError> {
    let mut script = String::new();
    for (name, value) in env {
        if name.is_empty()
            || name.as_bytes()[0].is_ascii_digit()
            || !name
                .bytes()
                .all(|byte| byte == b'_' || byte.is_ascii_alphanumeric())
            || value.contains('\0')
        {
            return Err(AcpError::Git(
                "Invalid SSH command environment entry.".into(),
            ));
        }
        let _ = writeln!(script, "export {name}={}", quote(&value));
    }
    if args.is_empty() {
        let _ = write!(script, "exec sh -c {}", quote(command));
    } else {
        if command.starts_with('-') {
            // Some POSIX shells interpret "exec --" as a command named "--".
            // Resolve the executable first, so it cannot be an exec option.
            let _ = writeln!(
                script,
                "program=$(command -v -- {}) || exit 127\ncase \"$program\" in -*) program=./$program;; esac",
                quote(command)
            );
            script.push_str("exec \"$program\"");
        } else {
            let _ = write!(script, "exec {}", quote(command));
        }
        for arg in args {
            let _ = write!(script, " {}", quote(arg));
        }
    }
    Ok(script)
}

impl Drop for RemoteCommand {
    fn drop(&mut self) {
        if let Some(cleanup) = self.cleanup.take()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            runtime.spawn(async move {
                if let Err(error) = cleanup.finish(true).await {
                    tracing::debug!(%error, "Could not clean up an SSH command");
                }
            });
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn shell(cwd: &Path, script: &str) -> std::process::Output {
        std::process::Command::new("sh")
            .current_dir(cwd)
            .args(["-ec", script])
            .output()
            .unwrap()
    }

    #[test]
    fn direct_ssh_head_preserves_an_alias_without_new_symbolic_ref_flags() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let output = shell(
            root,
            "git init -q -b main; git -c user.name=Fixture -c user.email=fixture@example.invalid commit -qm initial --allow-empty; git symbolic-ref refs/heads/alias refs/heads/main; git symbolic-ref HEAD refs/heads/alias",
        );
        assert!(output.status.success());
        let command = direct_head(root.to_str().unwrap());
        assert!(!command.contains("--no-recurse"));
        let command = format!("attached=$({command})\nprintf '%s\\n' \"$attached\"");
        assert_eq!(shell(root, &command).stdout, b"refs/heads/alias\n");
        assert!(shell(root, "git checkout --detach -q").status.success());
        let detached = shell(root, &command);
        assert!(detached.status.success());
        assert_eq!(detached.stdout, b"\n");
    }

    #[test]
    fn ssh_cleanup_guard_rejects_ignored_and_unignored_nested_repositories() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        assert!(
            shell(
                root,
                "git init -q; mkdir 'ordinary folder'; echo draft >'ordinary folder/file'"
            )
            .status
            .success()
        );
        let guard = reject_nested_untracked(&git(root.to_str().unwrap()));
        assert!(shell(root, &guard).status.success());
        assert!(shell(root, "git init -q 'nested workspace'; git -C 'nested workspace' -c user.name=Fixture -c user.email=fixture@example.invalid commit -qm unpushed --allow-empty").status.success());
        let rejected = shell(root, &guard);
        assert_eq!(rejected.status.code(), Some(125));
        assert!(
            String::from_utf8_lossy(&rejected.stderr).contains("untracked nested Git checkout")
        );
        assert!(
            shell(root, "printf 'nested workspace/\n' >> .git/info/exclude")
                .status
                .success()
        );
        assert_eq!(shell(root, &guard).status.code(), Some(125));
        assert_eq!(
            shell(root, "git -C 'nested workspace' log -1 --format=%s").stdout,
            b"unpushed\n"
        );
        assert!(shell(root, "git ls-files").stdout.is_empty());
    }

    #[test]
    fn ssh_cleanup_rechecks_files_even_when_branch_and_git_status_are_unchanged() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let setup = shell(
            root,
            "git init -q; printf draft >draft; printf ignored >ignored; printf 'ignored\n' >.git/info/exclude; printf tracked >tracked; git add tracked; git -c user.name=Fixture -c user.email=fixture@example.invalid commit -qm initial",
        );
        assert!(setup.status.success());
        let path = root.to_str().unwrap();
        let capture = || {
            let output = shell(root, &checkout_fingerprint(path));
            assert!(output.status.success(), "{:?}", output.stderr);
            String::from_utf8(output.stdout).unwrap()
        };
        let original = capture();
        let removal = format!(
            "{}\ntouch would-remove",
            require_checkout_fingerprint(path, &original)
        );
        assert!(
            shell(root, &require_checkout_fingerprint(path, &original))
                .status
                .success()
        );
        std::fs::write(root.join("draft"), "newer").unwrap();
        assert_eq!(shell(root, &removal).status.code(), Some(125));
        assert!(!root.join("would-remove").exists());
        let before_ignored = capture();
        std::fs::write(root.join("ignored"), "changed").unwrap();
        assert_eq!(
            shell(root, &require_checkout_fingerprint(path, &before_ignored))
                .status
                .code(),
            Some(125)
        );
        let before_track = capture();
        std::fs::write(root.join("tracked"), "changed").unwrap();
        assert_eq!(
            shell(root, &require_checkout_fingerprint(path, &before_track))
                .status
                .code(),
            Some(125)
        );
        let before_stage = capture();
        assert!(shell(root, "git add tracked").status.success());
        assert_eq!(
            shell(root, &require_checkout_fingerprint(path, &before_stage))
                .status
                .code(),
            Some(125)
        );
    }

    #[tokio::test]
    async fn ssh_sync_fence_refuses_removal_until_remote_mutation_finishes() {
        let temp = tempfile::tempdir().unwrap();
        let checkout = temp.path().join("checkout path");
        std::fs::create_dir(&checkout).unwrap();
        std::fs::write(checkout.join(".git"), "fixture").unwrap();
        let path = checkout.to_str().unwrap();
        let busy = sync_fence(
            path,
            "touch started; while [ ! -f release ]; do sleep 0.01; done; touch finished",
        );
        let mut child = tokio::process::Command::new("sh")
            .current_dir(temp.path())
            .args(["-ec", &busy])
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while !temp.path().join("started").is_file() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let attempt = shell(temp.path(), &sync_fence(path, "touch cleanup"));
        assert_eq!(attempt.status.code(), Some(125));
        assert!(!temp.path().join("cleanup").exists());
        std::fs::write(temp.path().join("release"), "").unwrap();
        assert!(child.wait().await.unwrap().success());
        assert!(temp.path().join("finished").is_file());
        assert!(
            shell(temp.path(), &sync_fence(path, "touch cleanup"))
                .status
                .success()
        );
    }

    #[test]
    fn discrete_command_preserves_exact_output_and_status_with_or_without_setsid() {
        let temp = tempfile::tempdir().unwrap();
        let sh = which::which("sh").unwrap();
        symlink(&sh, temp.path().join("sh")).unwrap();
        for setsid in [false, true] {
            if setsid {
                let program = temp.path().join("setsid");
                std::fs::write(&program, "#!/bin/sh\nexec \"$@\"\n").unwrap();
                std::fs::set_permissions(program, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            let output = std::process::Command::new(&sh)
                .arg("-c")
                .arg(discrete_command_script(
                    "printf 'payload\\000'; printf 'diagnostic' >&2; exit 7",
                ))
                .env("PATH", temp.path())
                .output()
                .unwrap();
            assert_eq!(output.status.code(), Some(7));
            assert_eq!(output.stdout, b"payload\0");
            assert_eq!(output.stderr, b"diagnostic");
        }
    }

    #[test]
    fn terminal_script_preserves_an_option_like_executable_and_literal_arguments() {
        let temp = tempfile::tempdir().unwrap();
        let program = temp.path().join("-tool");
        std::fs::write(&program, "#!/bin/sh\nprintf '%s' \"$1\"\n").unwrap();
        std::fs::set_permissions(program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let script = terminal_script(
            "-tool",
            &["literal ' argument".into()],
            [("PATH".into(), ".".into())],
        )
        .unwrap();
        let output = std::process::Command::new(which::which("sh").unwrap())
            .current_dir(temp.path())
            .arg("-c")
            .arg(script)
            .output()
            .unwrap();
        assert!(output.status.success(), "{:?}", output.stderr);
        assert_eq!(output.stdout, b"literal ' argument");
    }
}

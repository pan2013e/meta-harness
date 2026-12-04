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

pub async fn probe_repository(
    target: &str,
    path: &str,
    fixture: &Path,
) -> Result<String, AcpError> {
    probe_endpoint(target, fixture)?
        .probe_repository(path)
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

pub(crate) async fn review_diff(
    root: &Path,
    checkout: &Path,
    branch: Option<&str>,
    commit: Option<&str>,
    integration: &str,
    full: bool,
) -> Result<crate::SessionDiffReport, AcpError> {
    let repo = registered_repository(root)?;
    let reference = branch.unwrap_or("HEAD");
    let baseline = if let Some(commit) = commit {
        commit.to_owned()
    } else {
        crate::worktree::git_value(root, &["rev-parse", "--verify", reference]).await?
    };
    let range = format!("{baseline}..{integration}");
    let count = crate::worktree::git_value(root, &["rev-list", "--count", &range])
        .await?
        .parse()
        .map_err(|_| AcpError::Git("Invalid remote Git commit count.".into()))?;
    let mut target = repo.clone();
    let remote = lookup(checkout);
    let mut snapshot = String::new();
    let mut diff_range = vec![baseline.as_str(), integration];
    let _worktree = if let Some(remote) = &remote
        && remote.has_local_edits()
    {
        let guard = remote.lock().await;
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
        diff_range = vec!["--cached", baseline.as_str()];
        Some(guard)
    } else {
        None
    };
    let git = git(&target.path);
    let range = diff_range
        .iter()
        .map(|arg| quote(arg))
        .collect::<Vec<_>>()
        .join(" ");
    let nums = target
        .run(&format!(
            "{snapshot}{git} diff --no-ext-diff --no-textconv --numstat -z {range} --"
        ))
        .await?
        .checked()
        .map_err(vfs_error)?;
    let (diff_stat, _) = crate::worktree::parse_numstat(&String::from_utf8_lossy(&nums));
    let mut unified_diff = String::new();
    let mut truncated = false;
    if full {
        let bytes = target
            .run(&format!(
                "{snapshot}{git} diff --no-ext-diff --no-textconv --no-color {range} --"
            ))
            .await?
            .checked()
            .map_err(vfs_error)?;
        unified_diff = String::from_utf8_lossy(&bytes).into_owned();
        const LIMIT: usize = 256 * 1024;
        truncated = unified_diff.len() > LIMIT;
        unified_diff.truncate(unified_diff.floor_char_boundary(unified_diff.len().min(LIMIT)));
    }
    let project_checkout = project_checkout(root, branch, &baseline).await?;
    Ok(crate::SessionDiffReport {
        integration_branch: integration.into(),
        base_branch: branch.unwrap_or(&baseline).into(),
        base_commit_sha: baseline,
        project_checkout,
        ahead_commits: count,
        diff_stat,
        unified_diff,
        truncated,
    })
}

pub(crate) async fn update_checkout(
    root: &Path,
    branch: &str,
    old: &str,
    candidate: &str,
    new_head: Option<&str>,
) -> Result<(), AcpError> {
    let repo = registered_repository(root)?;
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
  test "$({git} -C {path} symbolic-ref --quiet HEAD)" = {reference}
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

impl RemoteWorktree {
    pub(crate) async fn verify_managed_head(&self) -> Result<(), AcpError> {
        let head = self
            .remote
            .git(&["symbolic-ref", "--quiet", "--no-recurse", "HEAD"], false)
            .await?;
        let expected = format!("refs/heads/{}", self.branch);
        if head.code == 0 && String::from_utf8_lossy(&head.bytes).trim() == expected {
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
    pub(crate) fn has_local_edits(&self) -> bool {
        self.workspace.dirty_paths().iter().any(safe_delta)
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
        let mut paths = self
            .workspace
            .dirty_paths()
            .into_iter()
            .filter(safe_delta)
            .collect::<Vec<_>>();
        // Remove children first so renames and directory replacements leave no stale entries.
        paths.sort_by_key(|path| std::cmp::Reverse(path.as_str().matches('/').count()));
        for path in &paths {
            if self.local_entry(path)?.is_some() {
                continue;
            }
            let parent = path.parent().unwrap_or_else(RelPath::root);
            let name = quote(&format!("./{}", path.as_str()));
            let guards = safe_directories(parent.as_str(), false);
            self.checked(&format!("(\n{guards}\nif [ -d {name} ] && [ ! -L {name} ]; then rmdir {name}; else rm -f {name}; fi\n)\nstatus=$?; [ \"$status\" -eq 125 ] || exit \"$status\"")).await?;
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
                self.checked(&format!("{guards}\nif [ -L {name} ] || [ ! -d {name} ]; then rm -f {name} && mkdir {name}; fi")).await?;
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
                self.checked(&format!("{guards}\ntrap {cleanup} EXIT\nln -s -- {} {temporary} && {{ [ ! -d {name} ] || [ -L {name} ] || rmdir {name}; }} && rm -f {name} && mv {temporary} {name}", quote(link))).await?;
            } else {
                self.checked(&format!("{guards}\n(umask 077; set -C; : > {temporary})"))
                    .await?;
                let result = self
                    .write_file(path, &temporary, &name, &guards, entry.mode)
                    .await;
                if result.is_err() {
                    let _ = self.checked(&format!("{guards}\nrm -f {temporary}")).await;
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
            self.checked(&format!(
                "{guards}\ntest ! -L {temporary} && printf '%b' '{octal}' >> {temporary}"
            ))
            .await?;
        }
        self.checked(&format!("{guards}\ntest ! -L {temporary} && chmod {:o} {temporary} && {{ [ ! -d {name} ] || [ -L {name} ] || rmdir {name}; }} && rm -f {name} && mv {temporary} {name}", mode & 0o777)).await?;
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
        let process_script = format!(
            "(umask 077; set -C; printf '%s\\n' \"$$\" > {pid}) || exit 125\n{script}",
            pid = quote(&pid)
        );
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
            cleanup: Some(CommandCleanup {
                checkout: Arc::clone(self),
                interactive_cursor,
                pid,
                guard: (!tty).then_some(guard),
            }),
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
    {git} worktree remove --force "$path"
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
        if archive && let Some(active) = lookup(&checkout) {
            let _guard = active.try_lock()?;
            active.sync_dirty().await?;
        }
        let result = repo.run(&format!(r#"set -e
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
test "$({git} symbolic-ref --quiet --no-recurse HEAD || :)" = {attached}
for marker in MERGE_HEAD CHERRY_PICK_HEAD REVERT_HEAD rebase-apply rebase-merge sequencer; do
  if [ -e "$admin/$marker" ] || [ -L "$admin/$marker" ]; then
    printf 'Finish the Git operation before removing the SSH checkout.\n' >&2
    exit 125
  fi
done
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
  if [ -s "$scratch/ignored" ]; then
    if grep -z '/$' "$scratch/ignored" >/dev/null; then
      printf 'Move the ignored nested checkout before removing this SSH worktree.\n' >&2
      exit 125
    fi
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
fi"#,
            git = git(path), root_git = git(&repo.path), root = quote(root), path = quote(path), head = quote(head), attached = quote(attached),
            expected = quote(&expected), archive = if archive { "yes" } else { "no" }, reference = quote(&reference),
        )).await?.checked().map_err(vfs_error)?;
        for line in String::from_utf8_lossy(&result).lines() {
            match line {
                "stash" => locations.push(format!("Preserved SSH checkout {name} in {reference}; at {head}, run git stash apply --index {reference} on the SSH host.")),
                "commit" => locations.push(format!("Preserved SSH checkout {name} in {reference} on the SSH host.")),
                line if line.starts_with("ignored ") => locations.push(format!("Preserved ignored SSH files outside Git at {}.", &line[8..])),
                _ => {}
            }
        }
        if virtual_worktrees::marker(&checkout)
            .and_then(|marker| marker.parent().map(|upper| upper.join("state.json")))
            .is_some_and(|state| state.is_file())
        {
            locations
                .push(crate::worktree::preserve_upper(&checkout, data_dir, session, head).await?);
        }
        saved.push((checkout, path.to_owned()));
    }
    for (checkout, remote) in &saved {
        virtual_worktrees::unmount(checkout).await?;
        worktrees()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(checkout);
        repo.git(&["worktree", "remove", "--force", remote], false)
            .await?
            .checked()
            .map_err(vfs_error)?;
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

struct CommandCleanup {
    checkout: Arc<RemoteWorktree>,
    interactive_cursor: Option<String>,
    pid: String,
    guard: Option<OwnedMutexGuard<()>>,
}

impl CommandCleanup {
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

async fn finish_remote_command(
    checkout: &RemoteWorktree,
    interactive_cursor: Option<&str>,
    pid: &str,
    cancel: bool,
) -> Result<(), AcpError> {
    let pid = quote(pid);
    let stop = if cancel {
        "kill -TERM -\"$number\" 2>/dev/null || :; sleep 0.2; kill -KILL -\"$number\" 2>/dev/null || :"
    } else {
        "kill -TERM -\"$number\" 2>/dev/null || :"
    };
    checkout.checked(&format!("if [ -f {pid} ]; then\n IFS= read -r number < {pid}\n case \"$number\" in ''|*[!0-9]*) exit 125;; esac\n if [ \"$number\" -gt 1 ]; then {stop}; fi\n rm -f {pid}\nfi")).await?;
    checkout.pull_changes(interactive_cursor).await
}

/// The remote operations needed to finish a stopped interactive shell.
pub struct InteractiveCleanup {
    checkout: Arc<RemoteWorktree>,
    cursor: String,
    pid: String,
}

impl InteractiveCleanup {
    pub async fn finish(&self) -> Result<(), AcpError> {
        let _guard = self.checkout.lock().await;
        finish_remote_command(&self.checkout, Some(&self.cursor), &self.pid, true).await
    }
}

pub struct RemoteCommand {
    pub program: PathBuf,
    pub args: Vec<String>,
    cleanup: Option<CommandCleanup>,
}

impl RemoteCommand {
    pub fn interactive_cleanup(&self) -> Option<InteractiveCleanup> {
        let cleanup = self.cleanup.as_ref()?;
        Some(InteractiveCleanup {
            checkout: Arc::clone(&cleanup.checkout),
            cursor: cleanup.interactive_cursor.clone()?,
            pid: cleanup.pid.clone(),
        })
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

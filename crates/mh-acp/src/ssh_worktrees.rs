use std::{
    collections::HashMap,
    fmt::Write as _,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, PoisonError},
};

use mh_vfs::{
    EntryKind, RelPath, TreeSource, VirtualWorkspace,
    ssh::{SshEndpoint, SshOutput, SshRemoteSource, git, quote},
};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

use crate::{
    AcpError, IntegrationWorktree, MemberWorktree, sanitize_ref_component,
    virtual_worktrees::{self, vfs_error},
};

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
    find(path).or_else(|| find(&dunce::canonicalize(path).ok()?))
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
    let SshOutput { code, bytes } = remote.git(args, author).await?;
    #[cfg(unix)]
    use std::os::unix::process::ExitStatusExt;
    #[cfg(windows)]
    use std::os::windows::process::ExitStatusExt;
    #[cfg(unix)]
    let status = std::process::ExitStatus::from_raw(code << 8);
    #[cfg(windows)]
    let status = std::process::ExitStatus::from_raw(code as u32);
    let (stdout, stderr) = if code == 0 || (code == 1 && args.first() == Some(&"merge-tree")) {
        (bytes, Vec::new())
    } else {
        (Vec::new(), bytes)
    };
    Ok(Some(std::process::Output {
        status,
        stdout,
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
            _ => {
                return Err(AcpError::Git(
                    String::from_utf8_lossy(&ancestor.bytes).trim().into(),
                ));
            }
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
        "set -e\ncd {}\n{} \nexclude=$({git} rev-parse --path-format=absolute --git-path info/exclude)\nif ! grep -Fqx '.meta-harness/' \"$exclude\" 2>/dev/null; then printf '\\n.meta-harness/\\n' >> \"$exclude\"; fi\nif [ ! -L {path} ] && [ -f {dot_git} ]; then\n  test \"$({git} -C {path} symbolic-ref --quiet HEAD)\" = {reference}\nelse\n  if {git} show-ref --verify --quiet {reference}; then\n    {git} worktree add --quiet {path} {branch}\n  else\n    {git} worktree add --quiet -b {branch} {path} {base}\n  fi\nfi\n{git} -C {path} rev-parse --verify HEAD",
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

    pub(crate) async fn revert_out_of_scope(
        &self,
        scope: &mh_core::EffectiveAccessScope,
    ) -> Result<Vec<PathBuf>, AcpError> {
        let blocked = self
            .workspace
            .dirty_paths()
            .into_iter()
            .filter(|path| scope.allows_write(path.as_path()).is_err())
            .collect::<Vec<_>>();
        self.workspace
            .discard_changes(&blocked)
            .await
            .map_err(vfs_error)?;
        Ok(blocked
            .into_iter()
            .map(|path| path.as_path().to_owned())
            .collect())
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
            if self.workspace.lookup(path).is_ok() {
                continue;
            }
            let parent = path.parent().unwrap_or_else(RelPath::root);
            let name = quote(&format!("./{}", path.as_str()));
            let guards = safe_directories(parent.as_str(), false);
            self.checked(&format!("(\n{guards}\nif [ -d {name} ] && [ ! -L {name} ]; then rmdir {name}; else rm -f {name}; fi\n)\nstatus=$?; [ \"$status\" -eq 125 ] || exit \"$status\"")).await?;
        }
        paths.reverse();
        for path in &paths {
            let Ok(entry) = self.workspace.lookup(path) else {
                continue;
            };
            let parent = path.parent().unwrap_or_else(RelPath::root);
            let name = quote(&format!("./{}", path.as_str()));
            let guards = safe_directories(parent.as_str(), true);
            if entry.kind == EntryKind::Directory {
                self.checked(&format!("{guards}\nif [ -L {name} ] || [ ! -d {name} ]; then rm -f {name} && mkdir {name}; fi")).await?;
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
                // Prefix relative targets beginning with '-' without changing their meaning.
                let link = if link.starts_with('-') {
                    format!("./{link}")
                } else {
                    link.to_owned()
                };
                self.checked(&format!("{guards}\ntrap {cleanup} EXIT\nln -s {} {temporary} && {{ [ ! -d {name} ] || [ -L {name} ] || rmdir {name}; }} && rm -f {name} && mv {temporary} {name}", quote(&link))).await?;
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
                .read(path, offset, 64 * 1024)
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

    async fn pull_tracked(&self, previous: &str) -> Result<(), AcpError> {
        let head = self
            .remote
            .git(&["rev-parse", "--verify", "HEAD"], false)
            .await?
            .checked()
            .map_err(vfs_error)?;
        let head = String::from_utf8_lossy(&head).trim().to_owned();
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
                    previous,
                    "--",
                ],
                false,
            )
            .await?
            .checked()
            .map_err(vfs_error)?;
        let paths = diff
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
            .map(|path| {
                let path = std::str::from_utf8(path)
                    .map_err(|_| AcpError::Git("SSH workspace paths must be UTF-8.".into()))?;
                RelPath::try_from(path.to_owned()).map_err(vfs_error)
            })
            .collect::<Result<Vec<_>, _>>()?;
        for path in paths.iter().filter(|path| safe_delta(path)) {
            let name = quote(&format!("./{}", path.as_str()));
            let parent = path.parent().unwrap_or_else(RelPath::root);
            let guards = safe_directories(parent.as_str(), false);
            let bytes = self.checked(&format!("(\n{guards}\nif [ -L {name} ]; then printf l; readlink {name}; elif [ -f {name} ]; then if [ -x {name} ]; then printf x; else printf f; fi; cat {name}; fi\n)\nstatus=$?; [ \"$status\" -eq 125 ] || exit \"$status\"")).await?;
            self.apply_remote_file(path, &bytes).await?;
        }
        if head != previous {
            self.workspace
                .advance(&head, &self.workspace.dirty_paths())
                .await
                .map_err(vfs_error)?;
        }
        Ok(())
    }

    async fn apply_remote_file(&self, path: &RelPath, bytes: &[u8]) -> Result<(), AcpError> {
        let existing = self.workspace.lookup(path).ok();
        let Some((&marker, contents)) = bytes.split_first() else {
            if let Some(existing) = existing
                && existing.kind != EntryKind::Directory
            {
                self.workspace
                    .remove(path, false)
                    .await
                    .map_err(vfs_error)?;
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
            _ => return Err(AcpError::Git("Invalid SSH worktree file response.".into())),
        };
        if let Some(existing) = existing {
            if existing.kind == EntryKind::Directory {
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
            self.workspace
                .remove(path, false)
                .await
                .map_err(vfs_error)?;
        }
        let mut parent = RelPath::root();
        for component in path
            .as_str()
            .split('/')
            .take(path.as_str().matches('/').count())
        {
            parent = parent.join(component).map_err(vfs_error)?;
            if self.workspace.lookup(&parent).is_err() {
                self.workspace
                    .create(&parent, EntryKind::Directory, 0o755, &[])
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
        self.sync_dirty().await?;
        let previous = self
            .remote
            .git(&["rev-parse", "--verify", "HEAD"], false)
            .await?
            .checked()
            .map_err(vfs_error)?;
        let previous = String::from_utf8_lossy(&previous).trim().to_owned();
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
        let setsid = !tty
            && self
                .checked("command -v setsid >/dev/null 2>&1")
                .await
                .is_ok();
        let command = if !setsid {
            // OpenSSH allocates the remote controlling terminal and its session.
            process_script
        } else {
            format!("exec setsid -w sh -c {}", quote(&process_script))
        };
        let script = format!(
            "cd {} || exit 125\n{dirs}\ncd {} || exit 125\n{command}",
            quote(&self.remote.path),
            quote(&format!("./{}", relative.as_str()))
        );
        let (program, args) = self.remote.source.endpoint().invocation(&script, !setsid);
        Ok(RemoteCommand {
            program,
            args: args
                .into_iter()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect(),
            cleanup: Some(CommandCleanup {
                checkout: Arc::clone(self),
                previous,
                pid,
                _guard: guard,
            }),
        })
    }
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
    let integration = crate::worktree::integration_worktree_path(project, session);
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
    let managed = format!(
        "{}/.meta-harness/worktrees/{}",
        repo.path.trim_end_matches('/'),
        sanitize_ref_component(session)
    );
    let git = git(&repo.path);
    repo.run(&format!("set -e\nif [ -d {managed} ] && [ ! -L {managed} ]; then\n  for path in {managed}/_integration {managed}/_exec_*; do\n    if [ ! -L \"$path\" ] && [ -f \"$path/.git\" ]; then {git} worktree remove --force \"$path\"; fi\n  done\n  rmdir {managed}\nfi", managed = quote(&managed))).await?.checked().map_err(vfs_error)?;
    repo.git(&["worktree", "prune"], false)
        .await?
        .checked()
        .map_err(vfs_error)?;
    Ok(())
}

struct CommandCleanup {
    checkout: Arc<RemoteWorktree>,
    previous: String,
    pid: String,
    _guard: OwnedMutexGuard<()>,
}

impl CommandCleanup {
    async fn finish(self, cancel: bool) -> Result<(), AcpError> {
        let pid = quote(&self.pid);
        let stop = if cancel {
            "kill -TERM -\"$number\" 2>/dev/null || :; sleep 0.2; kill -KILL -\"$number\" 2>/dev/null || :"
        } else {
            "kill -TERM -\"$number\" 2>/dev/null || :"
        };
        self.checkout.checked(&format!("if [ -f {pid} ]; then\n IFS= read -r number < {pid}\n case \"$number\" in ''|*[!0-9]*) exit 125;; esac\n if [ \"$number\" -gt 1 ]; then {stop}; fi\n rm -f {pid}\nfi")).await?;
        self.checkout.pull_tracked(&self.previous).await
    }
}

pub struct RemoteCommand {
    pub program: PathBuf,
    pub args: Vec<String>,
    cleanup: Option<CommandCleanup>,
}

impl RemoteCommand {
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

pub(crate) fn terminal_script(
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
        let _ = write!(script, "exec {}", quote(command));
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

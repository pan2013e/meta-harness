use std::{
    fs::{self, File},
    io,
    io::Read,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex as SyncMutex,
        atomic::{AtomicU64, Ordering},
    },
};

use mh_acp::{AgentGitHubGrant, FsIsolationPolicy, SharedToolCache};
use mh_core::{EffectiveAccessScope, scoped_file};
use serde::Serialize;
use tokio::sync::Mutex;

use crate::{SwitchEngine, SwitchError, TurnPurpose};

#[derive(Debug, Clone, Copy, Serialize)]
pub struct AgentGitHubAccessState {
    pub available: bool,
    pub enabled: bool,
    pub revocation_pending: bool,
}

pub(crate) struct AgentGitHubAccess {
    mutation: Arc<Mutex<()>>,
    next_generation: AtomicU64,
    cache_epoch: uuid::Uuid,
    cache_lease: Arc<SyncMutex<Option<File>>>,
}

impl AgentGitHubAccess {
    pub(crate) fn new() -> Self {
        Self {
            mutation: Arc::new(Mutex::new(())),
            next_generation: AtomicU64::new(2),
            cache_epoch: uuid::Uuid::new_v4(),
            cache_lease: Arc::new(SyncMutex::new(None)),
        }
    }
}

impl SwitchEngine {
    pub async fn load_agent_github_access(&self) -> Result<(), SwitchError> {
        if cfg!(target_os = "linux") && self.remote_project_root.is_some() {
            let _mutation = self.agent_github.mutation.lock().await;
            let data = self.app_paths.data_dir.clone();
            match tokio::task::spawn_blocking(move || read_enabled(&preference(&data)?))
                .await
                .map_err(io::Error::other)?
            {
                Ok(enabled) => self
                    .supervisor
                    .initialize_agent_github_generation(u64::from(enabled)),
                Err(error) => {
                    tracing::warn!(%error, "Could not load the agent GitHub access preference")
                }
            }
        }
        Ok(())
    }

    pub async fn agent_github_access(&self) -> AgentGitHubAccessState {
        let available = cfg!(target_os = "linux") && self.remote_project_root.is_some();
        AgentGitHubAccessState {
            available,
            enabled: available && self.supervisor.agent_github_generation().is_some(),
            revocation_pending: available
                && self.supervisor.agent_github_revocation_pending().await,
        }
    }

    pub async fn set_agent_github_access(
        self: &Arc<Self>,
        enabled: bool,
    ) -> Result<AgentGitHubAccessState, SwitchError> {
        let engine = Arc::clone(self);
        // Complete the permission change even if the HTTP client disconnects.
        tokio::spawn(async move { engine.update_agent_github_access(enabled).await })
            .await
            .map_err(io::Error::other)?
    }

    async fn update_agent_github_access(
        &self,
        enabled: bool,
    ) -> Result<AgentGitHubAccessState, SwitchError> {
        let _mutation = self.agent_github.mutation.lock().await;
        let current = self.agent_github_access().await;
        if !current.available {
            return Err(SwitchError::Validation(
                "Agent GitHub access is available only in the Linux container.".into(),
            ));
        }
        if enabled && current.revocation_pending {
            return Err(SwitchError::Validation(
                "Wait for the previous GitHub worker scopes to exit.".into(),
            ));
        }
        if enabled != current.enabled {
            let data = self.app_paths.data_dir.clone();
            tokio::task::spawn_blocking(move || {
                scoped_file::replace(
                    &preference(&data)?,
                    if enabled { b"true\n" } else { b"false\n" },
                )
            })
            .await
            .map_err(io::Error::other)??;
            let generation = if enabled {
                self.agent_github
                    .next_generation
                    .fetch_add(1, Ordering::Relaxed)
            } else {
                0
            };
            let affected = self
                .supervisor
                .update_agent_github_generation(generation)
                .await;
            self.cancel_github_turns(affected).await;
        }
        if !enabled {
            self.supervisor.wait_for_agent_github_revocation().await;
        }
        Ok(self.agent_github_access().await)
    }

    pub(crate) async fn configure_agent_development(
        &self,
        policy: Option<&mut FsIsolationPolicy>,
        session: &str,
        member: &str,
        purpose: &TurnPurpose,
        access: &EffectiveAccessScope,
    ) -> Result<(), SwitchError> {
        let Some(policy) =
            policy.filter(|policy| !mh_acp::ssh_worktrees::is_remote(&policy.workspace_root))
        else {
            return Ok(());
        };
        let write_tools = !policy.read_only_workspace
            && matches!(
                purpose,
                TurnPurpose::Normal | TurnPurpose::AgentDispatch | TurnPurpose::OrchestratorTriage
            );
        let project = self
            .store
            .get_session(session)
            .ok()
            .and_then(|chat| chat.project_id)
            .and_then(|id| self.store.get_project(&id).ok())
            .filter(|project| project.kind == mh_core::ProjectKind::Local);
        let settings = project.as_ref().map(|project| project.cache_settings);
        let project_cache = match settings.map(|settings| settings.scope) {
            Some(mh_core::CacheScope::Project) => project.map(|project| project.id),
            Some(mh_core::CacheScope::Global) => Some("global".into()),
            _ => None,
        };
        if !write_tools && project_cache.is_none() {
            return Ok(());
        }
        let data = self.app_paths.data_dir.clone();
        let _cache_mutation = Arc::clone(&self.agent_github.mutation).lock_owned().await;
        let namespace = self.agent_github.cache_epoch;
        let lease = Arc::clone(&self.agent_github.cache_lease);
        let generation = (write_tools && !access.has_restrictions())
            .then(|| self.supervisor.agent_github_generation())
            .flatten();
        let session = session.to_owned();
        let member = member.to_owned();
        let (github, cache, shared) = tokio::task::spawn_blocking(move || {
            let data = mh_core::normalize_for_create(&data)?;
            let github = generation
                .and_then(|generation| AgentGitHubGrant::for_container_home(generation, &data));
            let valid = |value: &str| {
                !value.is_empty()
                    && value
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
            };
            if !valid(&session) || !valid(&member) {
                return Err(io::Error::other("Invalid worker cache path"));
            }
            let instance = data.join("worker-caches").join(namespace.to_string());
            {
                let mut lease = lease
                    .lock()
                    .map_err(|_| io::Error::other("Worker cache owner lock is unavailable"))?;
                if lease.is_none() {
                    scoped_file::create_dir_all(&instance)?;
                    let lock = scoped_file::open_private_lock_file(&instance.join("owner-lock"))?;
                    lock.lock()?;
                    *lease = Some(lock);
                }
            }
            let mut group = github.as_ref().map_or_else(
                || "standard".into(),
                |grant| format!("github-{}", grant.generation),
            );
            if let Some(key) = &project_cache {
                if !valid(key) {
                    return Err(io::Error::other("Invalid project cache scope"));
                }
                group = format!("{group}-shared-{key}");
                if settings.is_some_and(|settings| settings.allow_unverified) {
                    group.push_str("-opt-in");
                }
            }
            let cache = instance.join(session).join(member).join(group);
            let shared_lock = project_cache
                .as_ref()
                .map(|_| mh_core::dependency_cache::open_shared_cache_lock(&data))
                .transpose()?;
            if let Some(lock) = &shared_lock {
                lock.try_lock_shared().map_err(io::Error::from)?;
            }
            let shared = project_cache
                .map(|key| {
                    if !valid(&key) {
                        return Err(io::Error::other("Invalid shared cache project ID"));
                    }
                    let dir = data.join("worker-caches/shared").join(&key);
                    scoped_file::create_dir_all(&dir)?;
                    let last_used = data.join("worker-caches/last-used");
                    scoped_file::create_dir_all(&last_used)?;
                    scoped_file::open_private_lock_file(&last_used.join(&key))?
                        .set_modified(std::time::SystemTime::now())?;
                    for name in ["registry", "git"] {
                        scoped_file::create_dir_all(&dir.join("cargo").join(name))?;
                    }
                    let settings = settings.unwrap_or_default();
                    if write_tools && settings.compiled_outputs {
                        for directory in mh_core::dependency_cache::COMPILED_CACHE_DIRS {
                            scoped_file::create_dir_all(&dir.join(directory))?;
                        }
                    }
                    for entry in mh_core::dependency_cache::DEPENDENCY_CACHES {
                        if !entry.lockfiles.is_empty() || settings.allow_unverified {
                            scoped_file::create_dir_all(&dir.join(entry.directory))?;
                        }
                    }
                    if settings.allow_unverified {
                        for directory in mh_core::dependency_cache::UNVERIFIED_JVM_CACHE_DIRS {
                            scoped_file::create_dir_all(&dir.join(directory))?;
                        }
                    }
                    Ok::<_, io::Error>(SharedToolCache {
                        root: dir,
                        unverified: settings.allow_unverified,
                        compiled: write_tools && settings.compiled_outputs,
                    })
                })
                .transpose()?;
            let cache = write_tools.then_some(cache);
            if let Some(cache) = &cache {
                scoped_file::create_dir_all(&cache.join("cargo"))?;
                scoped_file::create_dir_all(&cache.join("npm"))?;
                if shared.as_ref().is_some_and(|shared| shared.compiled) {
                    scoped_file::create_dir_all(&cache.join("sccache"))?;
                }
                #[cfg(unix)]
                if let Some(shared) = &shared {
                    mh_core::dependency_cache::connect_cargo_cache(
                        &cache.join("cargo"),
                        &shared.root.join("cargo"),
                    )?;
                    if shared.unverified {
                        mh_core::dependency_cache::connect_jvm_cache(cache, &shared.root)?;
                    }
                }
            }
            Ok::<_, io::Error>((github, cache, shared))
        })
        .await
        .map_err(io::Error::other)??;
        policy.github = github;
        policy.tool_cache = cache;
        policy.shared_tool_cache = shared;
        Ok(())
    }

    pub async fn remove_session_tool_cache(&self, session: &str) -> Result<(), SwitchError> {
        if session.is_empty()
            || !session
                .bytes()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == b'_')
            || self.supervisor.session_has_worker_scope(session)
        {
            return Ok(());
        }
        let root = mh_core::normalize_for_create(&self.app_paths.data_dir)?
            .join("worker-caches")
            .join(self.agent_github.cache_epoch.to_string())
            .join(session);
        let lease = Arc::clone(&self.agent_github.mutation).lock_owned().await;
        run_cache_prune(lease, move || remove_cache_entry(&root)).await
    }

    pub async fn prune_archived_session_tool_caches(&self) -> Result<(), SwitchError> {
        if !cfg!(target_os = "linux") || self.remote_project_root.is_none() {
            return Ok(());
        }
        let cutoff = chrono::Utc::now().timestamp_millis() - 7 * 86_400_000;
        for session in self.store.list_all_sessions(true)? {
            if session.archived_at.is_some_and(|at| at <= cutoff) {
                let runtime = match self.runtime(&session.id).await {
                    Ok(runtime) => runtime,
                    Err(SwitchError::Cancelled | SwitchError::NotFound(_)) => continue,
                    Err(error) => return Err(error),
                };
                let _lifecycle = runtime.lifecycle_lock.lock().await;
                if self
                    .store
                    .get_session(&session.id)
                    .is_ok_and(|current| current.archived_at.is_some_and(|at| at <= cutoff))
                {
                    self.remove_session_tool_cache(&session.id).await?;
                }
            }
        }
        Ok(())
    }

    pub async fn clean_shared_dependency_caches(&self) -> Result<(), SwitchError> {
        // A detached worker can still have a package manager using the cache.
        // Hold the same gate the runtime takes while assigning new cache roots.
        let gate = Arc::clone(&self.agent_github.mutation).lock_owned().await;
        let sessions = self.store.list_all_sessions(true)?;
        for session in &sessions {
            self.ensure_cache_cleanup_idle(session).await?;
        }
        for session in &sessions {
            let runtime = self.get_runtime(&session.id).await;
            for member in self.store.list_members(&session.id)? {
                if !self
                    .supervisor
                    .has_member_client(&session.id, &member.handle)
                    .await
                {
                    continue;
                }
                let label = || {
                    SwitchError::Validation(format!(
                        "Wait for @{} in “{}” to finish before cleaning shared caches.",
                        member.handle, session.title
                    ))
                };
                // An idle client can be reused by a turn that is still starting.
                // Hold its turn reservation until hibernation finishes.
                let lock = if let Some(runtime) = &runtime {
                    let mut members = runtime.member_locks.lock().await;
                    Arc::clone(members.entry(member.handle.clone()).or_default())
                } else {
                    return Err(label());
                };
                let _idle = lock.try_lock().map_err(|_| label())?;
                self.supervisor
                    .hibernate_member(&session.id, &member.handle)
                    .await;
                if self
                    .supervisor
                    .has_member_client(&session.id, &member.handle)
                    .await
                {
                    return Err(label());
                }
            }
            self.ensure_cache_cleanup_idle(session).await?;
        }
        let data = mh_core::normalize_for_create(&self.app_paths.data_dir)?;
        run_cache_prune(gate, move || {
            let lock = mh_core::dependency_cache::open_shared_cache_lock(&data)?;
            match lock.try_lock() {
                Ok(()) => {}
                Err(std::fs::TryLockError::WouldBlock) => {
                    return Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        "A running agent or background service is still using the cache.",
                    ));
                }
                Err(error) => return Err(error.into()),
            }
            let root = data.join("worker-caches/shared");
            for scope in cache_entries(&root)? {
                clear_cache_scope(&scope)?;
            }
            Ok(())
        })
        .await
    }

    async fn ensure_cache_cleanup_idle(
        &self,
        session: &mh_core::Session,
    ) -> Result<(), SwitchError> {
        if self
            .get_member_statuses(&session.id)
            .await
            .values()
            .any(|(_, turn)| turn.is_some())
        {
            return Err(SwitchError::Validation(format!(
                "Wait for active turns in “{}” to finish before cleaning shared caches.",
                session.title
            )));
        }
        if self.has_open_workspace_shell(&session.id) {
            return Err(SwitchError::Validation(format!(
                "Close the workspace shell in “{}” before cleaning shared caches.",
                session.title
            )));
        }
        Ok(())
    }

    pub async fn evict_old_shared_dependency_caches(&self) -> Result<(), SwitchError> {
        if !cfg!(target_os = "linux") || self.remote_project_root.is_none() {
            return Ok(());
        }
        let gib = self
            .config
            .read()
            .await
            .server
            .shared_dependency_cache_max_gib;
        if gib == 0 {
            return Ok(());
        }
        let data = mh_core::normalize_for_create(&self.app_paths.data_dir)?;
        let mutation = Arc::clone(&self.agent_github.mutation).lock_owned().await;
        run_cache_prune(mutation, move || {
            let lock = mh_core::dependency_cache::open_shared_cache_lock(&data)?;
            match lock.try_lock() {
                Ok(()) => evict_cache_scopes(&data, u64::from(gib) << 30),
                Err(std::fs::TryLockError::WouldBlock) => Ok(()),
                Err(error) => Err(error.into()),
            }
        })
        .await
    }

    pub fn shared_dependency_cache_usage(
        &self,
    ) -> io::Result<std::collections::BTreeMap<String, u64>> {
        let data = mh_core::normalize_for_create(&self.app_paths.data_dir)?;
        let mut totals = std::collections::BTreeMap::<String, u64>::new();
        for scope in cache_entries(&data.join("worker-caches/shared"))? {
            if !directory_exists(&scope)? {
                continue;
            }
            for cache in cache_entries(&scope)? {
                if !directory_exists(&cache)? {
                    continue;
                }
                let bytes = cache_bytes(&cache)?;
                if bytes > 0
                    && let Some(name) = cache.file_name().and_then(|name| name.to_str())
                {
                    let total = totals.entry(name.to_owned()).or_default();
                    *total = total.saturating_add(bytes);
                }
            }
        }
        Ok(totals)
    }

    pub async fn shared_dependency_cache_cap(&self) -> Option<u32> {
        if cfg!(target_os = "linux") && self.remote_project_root.is_some() {
            Some(
                self.config
                    .read()
                    .await
                    .server
                    .shared_dependency_cache_max_gib,
            )
        } else {
            None
        }
    }

    pub fn agent_tool_cache_usage(&self, revocation_pending: bool) -> io::Result<(u64, u64)> {
        if !cfg!(target_os = "linux") || self.remote_project_root.is_none() {
            return Ok((0, 0));
        }
        let root = mh_core::normalize_for_create(&self.app_paths.data_dir)?.join("worker-caches");
        let total = cache_bytes(&root)?;
        let mut reclaimable = 0u64;
        visit_stale_tool_caches(
            &root,
            self.agent_github.cache_epoch,
            revocation_pending,
            self.supervisor.agent_github_generation(),
            |path| {
                reclaimable = reclaimable.saturating_add(cache_bytes(&path)?);
                Ok(())
            },
        )?;
        Ok((total, reclaimable.min(total)))
    }

    pub async fn clear_stale_agent_tool_caches(&self) -> Result<(), SwitchError> {
        if !cfg!(target_os = "linux") || self.remote_project_root.is_none() {
            return Ok(());
        }
        let mutation = Arc::clone(&self.agent_github.mutation).lock_owned().await;
        let namespaces = self.app_paths.data_dir.clone();
        let current = self.agent_github.cache_epoch;
        let pending = self.supervisor.agent_github_revocation_pending().await;
        let active = self.supervisor.agent_github_generation();
        run_cache_prune(mutation, move || {
            let root = mh_core::normalize_for_create(&namespaces)?.join("worker-caches");
            prune_tool_caches(&root, current, pending, active)
        })
        .await
    }
}

fn remove_cache_entry(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => {
            #[cfg(target_os = "linux")]
            {
                let mut directories = vec![path.to_owned()];
                while let Some(directory) = directories.pop() {
                    scoped_file::make_directory_owner_writable(&directory)?;
                    for entry in cache_entries(&directory)? {
                        if fs::symlink_metadata(&entry)?.is_dir() {
                            directories.push(entry);
                        }
                    }
                }
            }
            fs::remove_dir_all(path)
        }
        Ok(_) => fs::remove_file(path),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn clear_cache_scope(scope: &Path) -> io::Result<()> {
    for entry in cache_entries(scope)? {
        if entry.ends_with("cargo") && fs::symlink_metadata(&entry)?.is_dir() {
            // Private Cargo homes keep hard links to these lock files.
            for name in ["registry", "git"] {
                remove_cache_entry(&entry.join(name))?;
            }
        } else {
            remove_cache_entry(&entry)?;
        }
    }
    Ok(())
}

fn evict_cache_scopes(data: &Path, limit: u64) -> io::Result<()> {
    let mut scopes = Vec::new();
    let mut total = 0u64;
    for path in cache_entries(&data.join("worker-caches/shared"))? {
        let Some(key) = path.file_name() else {
            continue;
        };
        let size = cache_bytes(&path)?;
        if size == 0 {
            continue;
        }
        let marker = data.join("worker-caches/last-used").join(key);
        let used = scoped_file::open_read(&marker)
            .and_then(|file| file.metadata())
            .and_then(|info| info.modified())
            .unwrap_or(std::time::UNIX_EPOCH);
        total = total.saturating_add(size);
        scopes.push((used, path, size));
    }
    scopes.sort_unstable();
    for (_, path, size) in scopes {
        if total <= limit {
            break;
        }
        clear_cache_scope(&path)?;
        total = total.saturating_sub(size);
    }
    Ok(())
}

async fn run_cache_prune(
    mutation: tokio::sync::OwnedMutexGuard<()>,
    prune: impl FnOnce() -> io::Result<()> + Send + 'static,
) -> Result<(), SwitchError> {
    tokio::task::spawn_blocking(move || {
        // The blocking operation owns the gate even if its HTTP waiter exits.
        let _mutation = mutation;
        prune()
    })
    .await
    .map_err(io::Error::other)??;
    Ok(())
}

fn cache_entries(root: &Path) -> io::Result<Vec<PathBuf>> {
    match scoped_file::read_dir_names(root) {
        Ok(entries) => Ok(entries.into_iter().map(|name| root.join(name)).collect()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

fn directory_exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(metadata.is_dir()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn cache_bytes(root: &Path) -> io::Result<u64> {
    let mut total = 0u64;
    for entry in cache_entries(root)? {
        let metadata = match fs::symlink_metadata(&entry) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        if metadata.is_file() {
            total = total.saturating_add(metadata.len());
        } else if metadata.is_dir() {
            total = total.saturating_add(cache_bytes(&entry)?);
        }
    }
    Ok(total)
}

fn prune_tool_caches(
    root: &Path,
    current: uuid::Uuid,
    pending: bool,
    active: Option<u64>,
) -> io::Result<()> {
    visit_stale_tool_caches(root, current, pending, active, |path| {
        remove_cache_entry(&path)
    })
}

fn visit_stale_tool_caches(
    root: &Path,
    current: uuid::Uuid,
    pending: bool,
    active: Option<u64>,
    mut visit: impl FnMut(PathBuf) -> io::Result<()>,
) -> io::Result<()> {
    for instance in cache_entries(root)? {
        let Some(id) = instance
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| uuid::Uuid::parse_str(name).ok())
        else {
            continue;
        };
        let marker = instance.join("owner-lock");
        if scoped_file::open_read(&marker).is_err() {
            continue;
        }
        if id == current {
            if !pending {
                visit_revoked_github_caches(&instance, active, &mut visit)?;
            }
        } else {
            // A different backend may still be using the same app data directory.
            let lease = scoped_file::open_private_lock_file(&marker)?;
            if lease.try_lock().is_ok() {
                visit(instance)?;
            }
        }
    }
    Ok(())
}

fn visit_revoked_github_caches(
    instance: &Path,
    active: Option<u64>,
    visit: &mut impl FnMut(PathBuf) -> io::Result<()>,
) -> io::Result<()> {
    for session in cache_entries(instance)?
        .into_iter()
        .filter(|path| scoped_file::open_directory(path).is_ok())
    {
        for member in cache_entries(&session)?
            .into_iter()
            .filter(|path| scoped_file::open_directory(path).is_ok())
        {
            for cache in cache_entries(&member)? {
                let generation = cache
                    .file_name()
                    .and_then(|name| name.to_str())
                    .and_then(|name| name.strip_prefix("github-"))
                    .and_then(|name| name.split('-').next()?.parse::<u64>().ok());
                if generation.is_some()
                    && generation != active
                    && scoped_file::open_directory(&cache).is_ok()
                {
                    visit(cache)?;
                }
            }
        }
    }
    Ok(())
}

fn preference(data: &Path) -> io::Result<PathBuf> {
    Ok(mh_core::normalize_for_create(data)?.join("agent-github-access"))
}

fn read_enabled(path: &Path) -> io::Result<bool> {
    let mut value = String::new();
    match scoped_file::open_read(path) {
        Ok(file) => {
            file.take(8).read_to_string(&mut value)?;
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    }
    match value.as_str() {
        "true\n" => Ok(true),
        "false\n" => Ok(false),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid GitHub access preference",
        )),
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use mh_core::{AccessScopeSpec, AppConfig, AppPaths};

    #[tokio::test]
    async fn cancelling_cache_cleanup_wait_keeps_the_mutation_lock() {
        let mutation = Arc::new(Mutex::new(()));
        let guard = Arc::clone(&mutation).lock_owned().await;
        let (started, ready) = tokio::sync::oneshot::channel();
        let (release, blocked) = std::sync::mpsc::channel();
        let waiter = tokio::spawn(run_cache_prune(guard, move || {
            started.send(()).unwrap();
            blocked.recv().unwrap();
            Ok(())
        }));
        ready.await.unwrap();
        waiter.abort();
        assert!(waiter.await.unwrap_err().is_cancelled());
        assert!(mutation.try_lock().is_err());
        release.send(()).unwrap();
        let _guard = tokio::time::timeout(std::time::Duration::from_secs(1), mutation.lock())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn orchestrator_triage_gets_development_access_for_writable_local_turns() {
        const FIXTURE_HOME: &str = "MH_TEST_ORCHESTRATOR_DEVELOPMENT_HOME";
        let Some(home) = std::env::var_os(FIXTURE_HOME).map(PathBuf::from) else {
            // Keep the fake GitHub CLI configuration in a separate process environment.
            let home = tempfile::tempdir().unwrap();
            let gh_config = home.path().join("gh");
            fs::create_dir(&gh_config).unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "agent_github::tests::orchestrator_triage_gets_development_access_for_writable_local_turns",
                ])
                .env(FIXTURE_HOME, home.path())
                .env("HOME", home.path())
                .env("GH_CONFIG_DIR", &gh_config)
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "{stdout}\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        };

        let fixture = tempfile::tempdir().unwrap();
        let workspace = fixture.path().join("workspace");
        let paths = AppPaths {
            config_dir: fixture.path().join("config"),
            data_dir: fixture.path().join("data"),
            workspaces_dir: workspace.clone(),
        };
        let engine = SwitchEngine::new_with_workspace_root(
            AppConfig::default(),
            mh_store::Store::open_in_memory().unwrap(),
            mh_acp::AcpSupervisor::new(300),
            Arc::new(mh_acp::QuotaTracker::new()),
            PathBuf::from("fixture"),
            String::new(),
            String::new(),
            paths.clone(),
            Some(workspace.clone()),
        );
        let triage = TurnPurpose::OrchestratorTriage;
        let consult = TurnPurpose::PeerConsult {
            caller: "reviewer".into(),
            deadline: tokio::time::Instant::now(),
        };
        let unrestricted = AccessScopeSpec::default();
        let read_only = AccessScopeSpec {
            read_only: true,
            ..Default::default()
        };
        let restricted = AccessScopeSpec {
            writable_paths: vec!["src/**".into()],
            ..Default::default()
        };
        for (purpose, scope, enabled, github, caches) in [
            (&triage, &unrestricted, false, false, true),
            (&triage, &unrestricted, true, true, true),
            (&triage, &read_only, true, false, false),
            (&triage, &restricted, true, false, true),
            (
                &TurnPurpose::MemoryCuration,
                &unrestricted,
                true,
                false,
                false,
            ),
            (&consult, &unrestricted, true, false, false),
        ] {
            assert_eq!(
                engine
                    .set_agent_github_access(enabled)
                    .await
                    .unwrap()
                    .enabled,
                enabled
            );
            let access = EffectiveAccessScope::resolve(scope, &unrestricted).unwrap();
            let mut policy = FsIsolationPolicy {
                read_only_workspace: access.read_only,
                workspace_root: workspace.clone(),
                workspace_boundaries: vec![workspace.clone()],
                writable_worktree: (!access.read_only).then(|| workspace.clone()),
                git_common_dir: None,
                harness_home: None,
                harness_scratch: None,
                allowed_profile_dir: None,
                ssh_config_dir: None,
                data_dir: paths.data_dir.clone(),
                worktree_git_dir: None,
                worker_git: None,
                github: None,
                tool_cache: None,
                shared_tool_cache: None,
            };
            engine
                .configure_agent_development(
                    Some(&mut policy),
                    "session",
                    "codex",
                    purpose,
                    &access,
                )
                .await
                .unwrap();
            assert_eq!(
                policy.github.map(|grant| grant.config),
                github.then(|| mh_core::normalize_path(&home.join("gh")).unwrap()),
                "{purpose:?}, {scope:?}, GitHub enabled: {enabled}"
            );
            assert_eq!(
                policy.tool_cache.is_some(),
                caches,
                "{purpose:?}, {scope:?}"
            );
            if let Some(cache) = policy.tool_cache {
                assert!(cache.join("cargo").is_dir());
                assert!(cache.join("npm").is_dir());
            }
        }
    }

    #[tokio::test]
    async fn github_opt_in_defaults_off_and_persists_for_the_deployment() {
        let fixture = tempfile::tempdir().unwrap();
        let paths = AppPaths {
            config_dir: fixture.path().join("config"),
            data_dir: fixture.path().join("data"),
            workspaces_dir: fixture.path().join("workspaces"),
        };
        let start = |remote| {
            SwitchEngine::new_with_workspace_root(
                AppConfig::default(),
                mh_store::Store::open_in_memory().unwrap(),
                mh_acp::AcpSupervisor::new(300),
                Arc::new(mh_acp::QuotaTracker::new()),
                PathBuf::from("fixture"),
                String::new(),
                String::new(),
                paths.clone(),
                remote,
            )
        };
        let local = start(None);
        assert!(!local.agent_github_access().await.available);
        assert!(local.set_agent_github_access(true).await.is_err());

        let remote = Some(fixture.path().join("workspace"));
        let first = start(remote.clone());
        let state = first.agent_github_access().await;
        assert!(state.available);
        assert!(!state.enabled);
        assert!(first.set_agent_github_access(true).await.unwrap().enabled);
        let restarted = start(remote.clone());
        restarted.load_agent_github_access().await.unwrap();
        assert!(restarted.agent_github_access().await.enabled);
        let off = restarted.set_agent_github_access(false).await.unwrap();
        assert!(!off.enabled && !off.revocation_pending);
        let again = start(remote);
        again.load_agent_github_access().await.unwrap();
        assert!(!again.agent_github_access().await.enabled);
    }

    #[test]
    fn cache_cleanup_preserves_live_namespaces_and_active_caches() {
        let temp = tempfile::tempdir().unwrap();
        let root = mh_core::normalize_path(temp.path()).unwrap();
        let current = uuid::Uuid::new_v4();
        let live = root.join(uuid::Uuid::new_v4().to_string());
        let stale = root.join(uuid::Uuid::new_v4().to_string());
        let unmarked = root.join(uuid::Uuid::new_v4().to_string());
        let current_path = root.join(current.to_string());
        for namespace in [&live, &stale, &current_path] {
            fs::create_dir_all(namespace).unwrap();
            scoped_file::create_private_file(&namespace.join("owner-lock")).unwrap();
            fs::write(namespace.join("fixture"), "hello").unwrap();
        }
        fs::create_dir_all(&unmarked).unwrap();
        let lease = scoped_file::open_private_lock_file(&live.join("owner-lock")).unwrap();
        lease.lock().unwrap();
        let member = current_path.join("session/member");
        let active = member.join("github-2");
        let revoked = member.join("github-1");
        let standard = member.join("standard");
        for cache in [&active, &revoked, &standard] {
            fs::create_dir_all(cache).unwrap();
            fs::write(cache.join("test"), "hello").unwrap();
        }
        assert_eq!(cache_bytes(&root).unwrap(), 30);
        prune_tool_caches(&root, current, true, Some(2)).unwrap();
        assert!(!stale.exists());
        assert!(revoked.is_dir());
        assert!(unmarked.is_dir());
        prune_tool_caches(&root, current, false, Some(2)).unwrap();
        assert!(!revoked.exists());
        assert!(live.is_dir());
        assert!(active.is_dir());
        assert!(standard.is_dir());
        assert_eq!(cache_bytes(&root).unwrap(), 20);
    }

    #[cfg(unix)]
    #[test]
    fn cargo_homes_share_downloads_and_package_locks_with_private_credentials() {
        let fixture = tempfile::tempdir().unwrap();
        let root = mh_core::normalize_path(fixture.path()).unwrap();
        let shared = root.join("shared");
        let first = root.join("first");
        let second = root.join("second");
        for directory in [
            &first,
            &second,
            &shared.join("registry"),
            &shared.join("git"),
        ] {
            fs::create_dir_all(directory).unwrap();
        }
        use mh_core::dependency_cache::connect_cargo_cache;
        connect_cargo_cache(&first, &shared).unwrap();
        connect_cargo_cache(&second, &shared).unwrap();
        connect_cargo_cache(&first, &shared).unwrap();
        fs::write(first.join("registry/download"), "cached crate").unwrap();
        assert_eq!(
            fs::read_to_string(second.join("registry/download")).unwrap(),
            "cached crate"
        );
        fs::write(
            first.join("credentials.toml"),
            "first member's configuration",
        )
        .unwrap();
        assert!(!second.join("credentials.toml").exists());
        assert!(!shared.join("credentials.toml").exists());
        let lease = scoped_file::open_private_lock_file(&first.join(".package-cache")).unwrap();
        let competing =
            scoped_file::open_private_lock_file(&second.join(".package-cache")).unwrap();
        lease.try_lock().unwrap();
        assert!(matches!(
            competing.try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        ));
    }

    #[test]
    fn shared_cache_eviction_keeps_recent_scopes_and_cargo_locks() {
        let fixture = tempfile::tempdir().unwrap();
        let data = mh_core::normalize_path(fixture.path()).unwrap();
        let older = data.join("worker-caches/shared/older");
        let newer = data.join("worker-caches/shared/newer");
        let markers = data.join("worker-caches/last-used");
        for directory in [&older.join("cargo/registry"), &newer.join("npm"), &markers] {
            fs::create_dir_all(directory).unwrap();
        }
        let lockfile = older.join("cargo/.package-cache");
        fs::write(&lockfile, []).unwrap();
        fs::write(older.join("cargo/registry/tarball"), [0; 100]).unwrap();
        fs::write(newer.join("npm/tarball"), [0; 20]).unwrap();
        scoped_file::open_private_lock_file(&markers.join("newer")).unwrap();
        evict_cache_scopes(&data, 20).unwrap();
        assert!(!older.join("cargo/registry/tarball").exists());
        assert!(lockfile.is_file());
        assert!(newer.join("npm/tarball").is_file());
    }

    #[tokio::test]
    async fn private_caches_expire_after_archive_grace_and_are_removed_on_delete() {
        use mh_core::{IsolationMode, PermissionPolicy};
        use mh_store::{CreateSessionParams, PatchSessionParams};

        let fixture = tempfile::tempdir().unwrap();
        let root = mh_core::normalize_path(fixture.path()).unwrap();
        let paths = AppPaths {
            config_dir: root.join("config"),
            data_dir: root.join("data"),
            workspaces_dir: root.join("workspaces"),
        };
        let engine = SwitchEngine::new_with_workspace_root(
            AppConfig::default(),
            mh_store::Store::open_in_memory().unwrap(),
            mh_acp::AcpSupervisor::new(300),
            Arc::new(mh_acp::QuotaTracker::new()),
            PathBuf::from("fixture"),
            String::new(),
            String::new(),
            paths.clone(),
            Some(root.join("workspace")),
        );
        let caches = paths
            .data_dir
            .join("worker-caches")
            .join(engine.agent_github.cache_epoch.to_string());
        let now = chrono::Utc::now().timestamp_millis();
        for (id, archived_at) in [
            ("expired", Some(now - 8 * 86_400_000)),
            ("recent", Some(now - 86_400_000)),
            ("active", None),
        ] {
            engine
                .store
                .create_session(CreateSessionParams {
                    id: Some(id.into()),
                    project_id: None,
                    title: id.into(),
                    base_branch: None,
                    base_commit_sha: None,
                    integration_branch: None,
                    integration_wt_path: None,
                    isolation_mode: IsolationMode::SharedCwd,
                    orchestrator_member: None,
                    confirm_before_dispatch: false,
                    max_hops: 6,
                    permission_policy: PermissionPolicy::ApproveForMe,
                })
                .unwrap();
            if let Some(archived_at) = archived_at {
                engine
                    .store
                    .patch_session(
                        id,
                        PatchSessionParams {
                            archived_at: Some(Some(archived_at)),
                            ..Default::default()
                        },
                    )
                    .unwrap();
            }
            let cache = caches.join(id).join("member/standard");
            fs::create_dir_all(&cache).unwrap();
            fs::write(cache.join("package"), b"fixture").unwrap();
        }
        let cache_root = paths.data_dir.join("worker-caches");
        assert_eq!(cache_bytes(&cache_root).unwrap(), 21);
        engine.prune_archived_session_tool_caches().await.unwrap();
        assert!(!caches.join("expired").exists());
        assert!(caches.join("recent").exists());
        assert_eq!(cache_bytes(&cache_root).unwrap(), 14);
        engine.remove_session_tool_cache("active").await.unwrap();
        assert!(!caches.join("active").exists());
        assert_eq!(cache_bytes(&cache_root).unwrap(), 7);
    }
}

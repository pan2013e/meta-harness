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

use mh_acp::{AgentGitHubGrant, FsIsolationPolicy};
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
        let Some(policy) = policy.filter(|policy| {
            !policy.read_only_workspace && !mh_acp::ssh_worktrees::is_remote(&policy.workspace_root)
        }) else {
            return Ok(());
        };
        if !matches!(
            purpose,
            TurnPurpose::Normal | TurnPurpose::AgentDispatch | TurnPurpose::OrchestratorTriage
        ) {
            return Ok(());
        }
        let data = self.app_paths.data_dir.clone();
        let namespace = self.agent_github.cache_epoch;
        let lease = Arc::clone(&self.agent_github.cache_lease);
        let generation = (!access.has_restrictions())
            .then(|| self.supervisor.agent_github_generation())
            .flatten();
        let session = session.to_owned();
        let member = member.to_owned();
        let (github, cache) = tokio::task::spawn_blocking(move || {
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
            let group = github.as_ref().map_or_else(
                || "standard".into(),
                |grant| format!("github-{}", grant.generation),
            );
            let cache = instance.join(session).join(member).join(group);
            scoped_file::create_dir_all(&cache.join("cargo"))?;
            scoped_file::create_dir_all(&cache.join("npm"))?;
            Ok::<_, io::Error>((github, cache))
        })
        .await
        .map_err(io::Error::other)??;
        policy.github = github;
        policy.tool_cache = Some(cache);
        Ok(())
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
        fs::remove_dir_all(path)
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
                    .and_then(|name| name.parse::<u64>().ok());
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
}

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Filesystem permissions applied to an ACP worker and its brokered terminals.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FsIsolationPolicy {
    pub read_only_workspace: bool,
    pub workspace_root: PathBuf,
    #[serde(default)]
    pub workspace_boundaries: Vec<PathBuf>,
    pub writable_worktree: Option<PathBuf>,
    pub git_common_dir: Option<PathBuf>,
    pub allowed_profile_dir: Option<PathBuf>,
    #[serde(default)]
    pub ssh_config_dir: Option<PathBuf>,
    pub data_dir: PathBuf,
    pub worktree_git_dir: Option<PathBuf>,
    #[serde(default)]
    pub worker_git: Option<crate::worktree::worker_git::WorkerGitPolicy>,
}

impl FsIsolationPolicy {
    pub(crate) fn allows_broker_read(
        &self,
        target: &Path,
        member: &Path,
        skill: Option<&Path>,
    ) -> bool {
        let Ok(data_dir) = mh_core::normalize_for_create(&self.data_dir) else {
            return false;
        };
        if self.protects_broker_path(target) || contains(&data_dir.join("tmp"), target) {
            return false;
        }
        let in_data = contains(&data_dir, target);
        let explicit = skill.is_some_and(|root| {
            contains(root, target) && (!in_data || contains(&data_dir.join("skills"), root))
        }) || self
            .allowed_profile_dir
            .as_deref()
            .is_some_and(|root| contains(root, target) && !contains(root, &data_dir));
        if in_data {
            return explicit;
        }
        let worktrees = self.workspace_root.join(".meta-harness/worktrees");
        if contains(&worktrees, target) {
            return contains(&worktrees, member) && contains(member, target);
        }
        if contains(member, target) || contains(&self.workspace_root, target) {
            return true;
        }
        explicit
            && !self
                .workspace_boundaries
                .iter()
                .any(|boundary| contains(boundary, target))
    }

    pub(crate) fn allows_broker_write(&self, target: &Path) -> bool {
        !self.read_only_workspace
            && !self.protects_broker_path(target)
            && !contains(&self.data_dir, target)
            && self.writable_worktree.as_deref().is_some_and(|root| {
                contains(root, target) && !contains(&root.join(".meta-harness/worktrees"), target)
            })
    }

    fn protects_broker_path(&self, target: &Path) -> bool {
        target.components().any(|part| {
            part.as_os_str()
                .to_str()
                .is_some_and(|name| name.eq_ignore_ascii_case(".git"))
        }) || [
            self.git_common_dir.as_deref(),
            self.worktree_git_dir.as_deref(),
            self.ssh_config_dir.as_deref(),
        ]
        .into_iter()
        .flatten()
        .any(|root| contains(root, target))
            || dirs::home_dir().is_some_and(|home| contains(&home.join(".ssh"), target))
            || contains(&self.workspace_root.join(".git"), target)
            || self
                .writable_worktree
                .as_ref()
                .is_some_and(|root| contains(&root.join(".git"), target))
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn for_ssh_transport(&self) -> Self {
        let mut policy = self.clone();
        policy.read_only_workspace = true;
        policy.allowed_profile_dir = None;
        policy.worker_git = None;
        policy.ssh_config_dir = dirs::home_dir()
            .and_then(|home| mh_core::normalize_path(&home).ok())
            .map(|home| home.join(".ssh"))
            .filter(|ssh| std::fs::symlink_metadata(ssh).is_ok_and(|info| info.is_dir()));
        policy
    }
}

fn contains(root: &Path, target: &Path) -> bool {
    target.starts_with(root)
        || mh_core::normalize_for_create(root).is_ok_and(|path| target.starts_with(path))
}

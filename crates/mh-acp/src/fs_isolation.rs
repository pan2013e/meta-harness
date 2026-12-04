use serde::{Deserialize, Serialize};
use std::path::PathBuf;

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
    pub branch_refs_dir: Option<PathBuf>,
    #[serde(default)]
    pub branch_log_file: Option<PathBuf>,
}

impl FsIsolationPolicy {
    #[cfg(target_os = "linux")]
    pub(crate) fn for_ssh_transport(&self) -> Self {
        let mut policy = self.clone();
        policy.read_only_workspace = true;
        policy.allowed_profile_dir = None;
        policy.ssh_config_dir = dirs::home_dir()
            .and_then(|home| mh_core::normalize_path(&home).ok())
            .map(|home| home.join(".ssh"))
            .filter(|ssh| std::fs::symlink_metadata(ssh).is_ok_and(|info| info.is_dir()));
        policy
    }
}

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
    pub data_dir: PathBuf,
    pub worktree_git_dir: Option<PathBuf>,
    pub branch_refs_dir: Option<PathBuf>,
    #[serde(default)]
    pub branch_log_file: Option<PathBuf>,
}

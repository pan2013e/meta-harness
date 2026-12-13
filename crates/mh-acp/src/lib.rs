mod antigravity;
mod approval;
mod background_work;
pub mod broker;
pub mod client;
pub mod cow;
pub mod error;
mod fs_isolation;
pub mod maintenance;
pub mod mock_agent;
pub mod platform;
mod post_merge;
mod profile;
mod read_only_command;
pub use read_only_command::read_only_command_hint;
#[cfg(target_os = "linux")]
pub mod signal_scope;
#[cfg(target_os = "linux")]
pub mod worker_scope;
pub use profile::{
    adapter_network_and_identity_env, apply_adapter_command_env, profile_config_file,
    resume_profile_session, set_container_profile, store_profile_session,
};
pub mod protocol;
pub mod quota;
#[cfg(target_os = "linux")]
#[doc(hidden)]
pub mod scoped_git;
pub mod ssh_worktrees;
pub mod supervisor;
mod trajectory;
mod turn_activity;
pub mod virtual_worktrees;
mod worker_process;
pub mod worktree;

pub use antigravity::is_antigravity_model_error;
pub use broker::{BrokerCallbacks, MemberBrokerContext, PermissionResolution, WorkspaceBroker};
pub use client::{AcpClient, PromptTextOutput, TurnStreamListener};
pub use error::AcpError;
pub use fs_isolation::{
    AgentGitHubGrant, FsIsolationPolicy, SharedToolCache, github_config_directory,
};
pub use platform::{
    ProcessTreeGuard, default_shell, find_cli_binary, open_terminal_in_dir, open_url_in_browser,
    outbound_http_builder, outbound_http_builder_for, pick_folder_native, prepare_isolated_command,
    probe_executable, resolve_command,
};
pub use post_merge::run_post_merge_check;
pub use protocol::{McpEnvVar, McpServerSpec};
pub use quota::{AdapterProbeStatus, QuotaTracker, probe_installed_adapters};
pub use supervisor::{
    AcpSupervisor, ManagedMemberClient, MemberSpawnSpec, build_mcp_bridge_spec,
    builtin_adapter_catalog, resolve_adapter_command,
};
pub use trajectory::clean_worktree_display_path;
pub use turn_activity::{ActivityPause, TurnActivity};
pub use worktree::{
    IntegrationWorktree, MemberWorktree, MergeOutcome, PromoteResult, RepoStatus,
    SessionDiffReport, checkpoint_session_worktrees, commit_worktree_if_dirty,
    ensure_member_worktree, ensure_session_integration_worktree, get_head_sha, get_session_diff,
    get_session_diff_summary, init_git_repo, inspect_repo, integrate_member_turn,
    member_worktree_path, promote_session, prune_session_worktree_checkouts,
    prune_session_worktrees, reset_worktree_to_sha, sanitize_ref_component, sync_member_worktree,
};
pub mod native_import;

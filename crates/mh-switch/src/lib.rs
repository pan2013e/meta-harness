mod agent_github;
pub mod error;
mod fork;
mod git_checks;
pub mod mcp;
mod monitor;
pub mod orchestrator;
pub mod router;
pub mod skills;
mod status_page;
mod workspace;
pub use status_page::{status_mime, status_path};

pub use agent_github::AgentGitHubAccessState;
pub use error::SwitchError;
pub use mcp::{SwitchToolScope, execute_mcp_tool, list_switch_tools, list_switch_tools_for_scope};
pub use router::{SwitchEngine, TurnPurpose, UserMessageContext};
pub use skills::{
    BUILTIN_META_HARNESS_DOCS_FILES, BUILTIN_META_HARNESS_DOCS_ID, ensure_builtin_skills,
    list_skills_with_roots, project_skill_state_key, read_skill_file_from_summary,
    reset_builtin_skill,
};
mod questions;

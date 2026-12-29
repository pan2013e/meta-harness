use serde_json::Value;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum AcpError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("core error: {0}")]
    Core(#[from] mh_core::CoreError),
    #[error("command not found on PATH: {0}")]
    CommandNotFound(String),
    #[error("invalid harness profile: {0}")]
    InvalidProfile(String),
    #[error("The harness did not return a separate conversation for the fork.")]
    InvalidSessionFork,
    #[error("{0} does not support forking its ACP conversations.")]
    SessionForkUnsupported(String),
    #[error("git command failed: {0}")]
    Git(String),
    #[error("The private checkout is on {found}. Meta-Harness expects {expected}. {action}")]
    WorkerBranch {
        found: String,
        expected: String,
        action: String,
        can_restore: bool,
    },
    #[error("The integration branch does not contain the executor commit {0}.")]
    UnresolvedMerge(String),
    #[error("git merge conflict in files: {conflicting_files:?}")]
    GitConflict {
        conflicting_files: Vec<String>,
        diff_preview: String,
    },
    #[error("permission denied: {0}")]
    PermissionDenied(String),
    #[error(
        "Codex reported a bwrap sandbox startup failure (uid map permission denied) before cancelling this read-only turn."
    )]
    SandboxUnavailable,
    #[error("this harness does not accept image inputs")]
    ImageInputUnsupported,
    #[error(
        "The harness could not verify your sign-in. Retry when connected, or open Settings → Harnesses to sign in."
    )]
    AuthenticationRequired,
    #[error(
        "{adapter} returned an incompatible ACP initialize response ({reason}). Expected ACP v1. Check the CLI and ACP wrapper versions in Harnesses & Models."
    )]
    IncompatibleAdapter { adapter: String, reason: String },
    #[error("ACP RPC error ({code}): {message}")]
    Rpc {
        code: i64,
        message: String,
        data: Option<Value>,
    },
    #[error("rate limited: {0}")]
    RateLimited(String),
    #[error("{0}")]
    ModelUnavailable(String),
    #[error("Antigravity returned an ACP session without any model choices.")]
    ModelCatalogUnavailable,
    #[error("network connection interrupted: {0}")]
    Network(String),
    #[error("turn cancelled")]
    Cancelled,
    #[error("timeout: {0}")]
    Timeout(String),
    #[error("Background work exceeded its time limit. Later output is not recorded.")]
    BackgroundWorkTimedOut,
    #[error(
        "The continuation returned without confirming completion of the tracked background tasks."
    )]
    BackgroundWorkUnconfirmed,

    #[error("agent process exited unexpectedly: {0}")]
    ProcessExited(String),
}

impl AcpError {
    pub fn can_retry_startup(&self) -> bool {
        matches!(self, Self::Network(_) | Self::ModelCatalogUnavailable)
            || matches!(self, Self::Io(error) if matches!(error.kind(),
                std::io::ErrorKind::ConnectionAborted | std::io::ErrorKind::ConnectionReset
                | std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::TimedOut))
    }
}

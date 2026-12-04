#[derive(Debug, thiserror::Error)]
pub enum VfsError {
    #[error("virtual filesystem I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("virtual filesystem metadata: {0}")]
    Json(#[from] serde_json::Error),
    #[error("Git source: {0}")]
    Git(String),
    #[error("SSH workspace: {0}")]
    Ssh(String),
    #[error("invalid virtual workspace path: {0}")]
    InvalidPath(String),
    #[error("virtual workspace driver unavailable: {0}")]
    Unavailable(String),
}

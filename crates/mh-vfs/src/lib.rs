pub mod cache;
pub mod error;
pub mod fs;
#[cfg(target_os = "linux")]
mod linux;
pub mod manifest;
pub mod mount;
#[cfg(any(target_os = "macos", windows))]
mod native_fuse;
mod seed;
pub mod source;
pub mod ssh;
pub mod upper;

pub use cache::BlobCache;
pub use error::VfsError;
pub use fs::VirtualWorkspace;
pub use manifest::{BlobId, Entry, EntryKind, RamTreeManifest, RelPath};
pub use mount::{DriverStatus, MountedWorkspace, probe_vfs_driver};
pub use source::{LocalGitSource, TreeSource};

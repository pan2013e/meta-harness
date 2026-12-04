use serde::Serialize;
use std::{path::Path, sync::Arc};

use crate::{VfsError, VirtualWorkspace};

#[derive(Debug, Clone, Serialize)]
pub struct DriverStatus {
    pub driver: &'static str,
    pub available: bool,
    pub detail: &'static str,
}

impl DriverStatus {
    /// Converts an unavailable FUSE driver into a test failure on strict Linux runs.
    #[doc(hidden)]
    pub fn available_for_test(&self) -> Result<bool, VfsError> {
        let required = cfg!(target_os = "linux")
            && std::env::var_os("MH_REQUIRE_LINUX_FUSE").is_some_and(|value| value == "1");
        self.availability_with_requirement(required)
    }

    fn availability_with_requirement(&self, required: bool) -> Result<bool, VfsError> {
        if required && !self.available {
            return Err(VfsError::Unavailable(format!(
                "MH_REQUIRE_LINUX_FUSE=1 requires an accessible Linux FUSE driver. {}",
                self.detail
            )));
        }
        Ok(self.available)
    }
}

pub fn probe_vfs_driver() -> DriverStatus {
    #[cfg(target_os = "linux")]
    {
        let available = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/fuse")
            .is_ok()
            && (which::which("fusermount3").is_ok() || which::which("fusermount").is_ok());
        DriverStatus {
            driver: "fuse3",
            available,
            detail: if available {
                "A FUSE device and mount helper are available."
            } else {
                "Expose /dev/fuse and install fusermount3 to use virtual worktrees."
            },
        }
    }
    #[cfg(target_os = "macos")]
    {
        let found = native_library_candidate()
            .is_some_and(|library| crate::native_fuse::available(&library));
        DriverStatus {
            driver: "FUSE-T",
            available: found,
            detail: if found {
                "The FUSE-T runtime is available."
            } else {
                "Install FUSE-T to use virtual worktrees."
            },
        }
    }
    #[cfg(windows)]
    {
        let found = native_library_candidate()
            .is_some_and(|library| crate::native_fuse::available(&library));
        DriverStatus {
            driver: "WinFsp",
            available: found,
            detail: if found {
                "The WinFsp runtime is available."
            } else {
                "Install the WinFsp runtime for this architecture to use virtual worktrees."
            },
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        DriverStatus {
            driver: "none",
            available: false,
            detail: "This platform has no virtual worktree driver.",
        }
    }
}

/// Whether a native driver still owns a checkout in this path, including its
/// startup rollback.
pub fn native_mount_in_progress_under(path: &Path) -> bool {
    #[cfg(windows)]
    {
        crate::native_fuse::mount_in_progress_under(path)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        false
    }
}

#[cfg(any(target_os = "macos", windows))]
fn native_library_candidate() -> Option<std::path::PathBuf> {
    #[cfg(target_os = "macos")]
    let mut candidates = [
        "/usr/local/lib/libfuse-t.dylib",
        "/opt/homebrew/lib/libfuse-t.dylib",
    ]
    .into_iter()
    .map(std::path::PathBuf::from);
    #[cfg(windows)]
    let dll = winfsp_library(std::env::consts::ARCH)?;
    #[cfg(windows)]
    let mut candidates = ["ProgramFiles(x86)", "ProgramFiles"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(|base| std::path::PathBuf::from(base).join("WinFsp/bin").join(dll));
    candidates.find(|path| path.is_absolute() && path.is_file())
}

#[cfg(windows)]
fn winfsp_library(arch: &str) -> Option<&'static str> {
    match arch {
        "x86" => Some("winfsp-x86.dll"),
        "x86_64" => Some("winfsp-x64.dll"),
        "aarch64" => Some("winfsp-a64.dll"),
        _ => None,
    }
}

pub struct MountedWorkspace {
    pub workspace: Arc<VirtualWorkspace>,
    #[cfg(target_os = "linux")]
    session: Option<fuser::BackgroundSession>,
    #[cfg(any(target_os = "macos", windows))]
    native: Option<crate::native_fuse::NativeMount>,
}

impl MountedWorkspace {
    pub async fn mount(workspace: Arc<VirtualWorkspace>, target: &Path) -> Result<Self, VfsError> {
        Self::mount_at(workspace, target, false).await
    }

    /// Mount a checkout whose .git pointer is already stored in the overlay.
    pub async fn mount_git_worktree(
        workspace: Arc<VirtualWorkspace>,
        target: &Path,
    ) -> Result<Self, VfsError> {
        Self::mount_at(workspace, target, true).await
    }

    async fn mount_at(
        workspace: Arc<VirtualWorkspace>,
        target: &Path,
        git_worktree: bool,
    ) -> Result<Self, VfsError> {
        #[cfg(not(windows))]
        let _ = git_worktree;
        let status = probe_vfs_driver();
        if !status.available {
            return Err(VfsError::Unavailable(status.detail.into()));
        }
        #[cfg(target_os = "linux")]
        {
            let path = target.to_path_buf();
            let fs = crate::linux::LinuxFs::new(Arc::clone(&workspace));
            let session = tokio::task::spawn_blocking(move || {
                let mut config = fuser::Config::default();
                config.mount_options = vec![
                    fuser::MountOption::FSName("meta-harness".into()),
                    fuser::MountOption::DefaultPermissions,
                    fuser::MountOption::NoSuid,
                    fuser::MountOption::NoDev,
                ];
                fuser::spawn_mount2(fs, path, &config)
            })
            .await
            .map_err(std::io::Error::other)??;
            Ok(Self {
                workspace,
                session: Some(session),
            })
        }
        #[cfg(any(target_os = "macos", windows))]
        {
            let library = native_library_candidate()
                .ok_or_else(|| VfsError::Unavailable(status.detail.into()))?;
            let path = target.to_owned();
            let for_mount = Arc::clone(&workspace);
            let runtime = tokio::runtime::Handle::current();
            let native = tokio::task::spawn_blocking(move || {
                crate::native_fuse::NativeMount::start(
                    &library,
                    &path,
                    for_mount,
                    runtime,
                    git_worktree,
                )
            })
            .await
            .map_err(std::io::Error::other)??;
            Ok(Self {
                workspace,
                native: Some(native),
            })
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        {
            let _ = (workspace, target);
            Err(VfsError::Unavailable(status.detail.into()))
        }
    }

    pub async fn unmount(self) -> Result<(), VfsError> {
        #[cfg(target_os = "linux")]
        if let Some(session) = self.session {
            tokio::task::spawn_blocking(move || session.umount_and_join())
                .await
                .map_err(std::io::Error::other)??;
        }
        #[cfg(any(target_os = "macos", windows))]
        if let Some(native) = self.native {
            native.unmount().await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_fuse_requirement_rejects_an_unavailable_driver() {
        let unavailable = DriverStatus {
            driver: "fixture",
            available: false,
            detail: "The device could not be opened.",
        };
        assert!(!unavailable.availability_with_requirement(false).unwrap());
        assert!(matches!(
            unavailable.availability_with_requirement(true),
            Err(VfsError::Unavailable(message)) if message.contains(unavailable.detail)
        ));

        let available = DriverStatus {
            available: true,
            ..unavailable
        };
        assert!(available.availability_with_requirement(false).unwrap());
        assert!(available.availability_with_requirement(true).unwrap());
    }

    #[cfg(windows)]
    #[test]
    fn winfsp_library_follows_the_process_architecture() {
        assert_eq!(winfsp_library("x86"), Some("winfsp-x86.dll"));
        assert_eq!(winfsp_library("x86_64"), Some("winfsp-x64.dll"));
        assert_eq!(winfsp_library("aarch64"), Some("winfsp-a64.dll"));
        assert_eq!(winfsp_library("arm"), None);
    }
}

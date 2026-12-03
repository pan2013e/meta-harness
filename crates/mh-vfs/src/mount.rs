use serde::Serialize;
use std::{path::Path, sync::Arc};

use crate::{VfsError, VirtualWorkspace};

#[derive(Debug, Clone, Serialize)]
pub struct DriverStatus {
    pub driver: &'static str,
    pub available: bool,
    pub detail: &'static str,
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
                "The x64 WinFsp runtime is available."
            } else {
                "Install the x64 WinFsp runtime to use virtual worktrees."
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
    let mut candidates = ["ProgramFiles(x86)", "ProgramFiles"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(|base| std::path::PathBuf::from(base).join("WinFsp/bin/winfsp-x64.dll"));
    candidates.find(|path| path.is_absolute() && path.is_file())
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
                crate::native_fuse::NativeMount::start(&library, &path, for_mount, runtime)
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

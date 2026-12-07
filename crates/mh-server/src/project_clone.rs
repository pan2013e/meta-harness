use std::{
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

use axum::{Json, extract::State, http::StatusCode};
use mh_acp::{
    AcpError,
    worktree::{CloneOptions, clone_repository},
};
use mh_core::{expand_user_path, normalize_for_create, normalize_path, scoped_file};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    AppState,
    routes::{ApiResult, err_resp, register_project, workspace_path},
};

type ApiError = (StatusCode, Json<Value>);

#[derive(Deserialize)]
pub struct CloneProjectRequest {
    source: String,
    destination: String,
    github_repository: Option<String>,
}

pub async fn clone_project(
    State(state): State<AppState>,
    Json(request): Json<CloneProjectRequest>,
) -> ApiResult<Value> {
    let github_cli = if let Some(full_name) = &request.github_repository {
        require_picker_source(&request.source, full_name)?;
        let cli = state.github.executable().await.ok_or_else(|| {
            err_resp(
                StatusCode::CONFLICT,
                "Install GitHub CLI on the machine running Meta-Harness.",
            )
        })?;
        if cfg!(windows)
            && cli
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("ps1"))
        {
            return Err(err_resp(
                StatusCode::CONFLICT,
                "GitHub picker cloning needs gh.exe on PATH. Install the native GitHub CLI or enter a repository URL manually.",
            ));
        }
        Some(cli)
    } else {
        None
    };
    let (source, local) = clone_source(&request.source, state.auth.workspace_root.is_none())?;
    let allow_ssh = clone_ssh_allowed(&state);
    let destination = clone_path(&state, &request.destination)?;

    // Keep a submitted clone consistent if the picker closes or the browser reconnects.
    let project = tokio::spawn(async move {
        let mut target = {
            let _workspaces = state.switch.workspace_paths_lock.lock().await;
            CloneTarget::prepare(destination)?
        };
        clone_repository(
            &source,
            &target.checkout(),
            CloneOptions {
                branch: None,
                shallow: false,
                allow_local: local,
                allow_ssh,
                timeout: Duration::from_secs(600),
                github_cli: github_cli.as_deref(),
            },
        )
        .await
        .map_err(|error| match error {
            AcpError::Timeout(_) => err_resp(
                StatusCode::GATEWAY_TIMEOUT,
                "Cloning the repository timed out.",
            ),
            AcpError::CommandNotFound(_) => err_resp(
                StatusCode::BAD_REQUEST,
                "Git is required on the machine running Meta-Harness.",
            ),
            error => err_resp(StatusCode::BAD_REQUEST, error.to_string()),
        })?;
        let _workspaces = state.switch.workspace_paths_lock.lock().await;
        let destination = target.publish()?;
        register_project(&state, &destination, None, true).map_err(|(status, _)| {
            err_resp(
                status,
                format!(
                    "The repository was cloned to {}. Open that folder to add it to your projects.",
                    destination.display()
                ),
            )
        })
    })
    .await
    .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))??;

    Ok(Json(json!({"project": project})))
}

fn require_picker_source(source: &str, full_name: &str) -> Result<(), ApiError> {
    if crate::github::github_clone_url(full_name).is_some_and(|expected| source == expected) {
        return Ok(());
    }
    Err(err_resp(
        StatusCode::BAD_REQUEST,
        "The clone URL does not match the selected GitHub repository.",
    ))
}

fn clone_path(state: &AppState, raw: &str) -> Result<PathBuf, ApiError> {
    if raw.trim().is_empty() || raw.chars().any(char::is_control) {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            "Choose a destination folder.",
        ));
    }
    let root = state.auth.workspace_root.as_deref();
    let raw = root.map_or_else(|| expand_user_path(raw), |root| workspace_path(raw, root));
    if root.is_some() && !raw.is_absolute() {
        return Err(err_resp(
            StatusCode::FORBIDDEN,
            "Choose a destination in the shared workspace.",
        ));
    }
    let destination = normalize_for_create(&raw).map_err(folder_error)?;
    if root.is_some_and(|root| !destination.starts_with(root)) {
        return Err(err_resp(
            StatusCode::FORBIDDEN,
            "Choose a destination in the shared workspace.",
        ));
    }
    Ok(destination)
}

fn clone_source(source: &str, allow_local: bool) -> Result<(String, bool), ApiError> {
    let source = source.trim();
    let invalid = || {
        err_resp(
            StatusCode::BAD_REQUEST,
            "Enter an HTTPS or SSH Git URL without embedded credentials.",
        )
    };
    if source.is_empty()
        || source.starts_with('-')
        || source.len() > 4096
        || source.chars().any(char::is_control)
    {
        return Err(invalid());
    }
    if source.contains("://") {
        let url = reqwest::Url::parse(source).map_err(|_| invalid())?;
        if allow_local && url.scheme() == "file" {
            let path = url.to_file_path().map_err(|_| invalid())?;
            return local_source(&path);
        }
        if matches!(url.scheme(), "https" | "http" | "ssh")
            && url.host().is_some()
            && url.password().is_none()
            && (url.scheme() == "ssh" || url.username().is_empty())
            && url.query().is_none()
            && url.fragment().is_none()
        {
            return Ok((source.to_owned(), false));
        }
        return Err(invalid());
    }
    if allow_local {
        let path = expand_user_path(source);
        if path.is_dir() || path.is_absolute() || source.starts_with(['~', '.']) {
            return local_source(&path);
        }
    }
    if valid_scp_source(source) {
        return Ok((source.to_owned(), false));
    }
    Err(invalid())
}

pub(crate) fn clone_ssh_allowed(state: &AppState) -> bool {
    ssh_allowed_for_deployment(
        state.auth.workspace_root.is_some(),
        std::env::var_os("MH_ALLOW_REMOTE_SSH").as_deref(),
    )
}

fn ssh_allowed_for_deployment(remote: bool, opt_in: Option<&std::ffi::OsStr>) -> bool {
    !remote || opt_in == Some("1".as_ref())
}

pub(crate) fn valid_scp_source(source: &str) -> bool {
    let Some((authority, remote_path)) = source.split_once(':') else {
        return false;
    };
    let (user, host) = authority.split_once('@').unwrap_or(("git", authority));
    let name = |part: &str| {
        !part.is_empty()
            && !part.starts_with('-')
            && part
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
    };
    name(user)
        && name(host)
        && !remote_path.is_empty()
        && !remote_path.starts_with('\\')
        && !source.chars().any(char::is_control)
}

fn local_source(path: &Path) -> Result<(String, bool), ApiError> {
    let path = normalize_path(path).map_err(folder_error)?;
    if !path.is_dir() {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            "Choose a local Git repository folder.",
        ));
    }
    let source = dunce::simplified(&path).to_str().ok_or_else(|| {
        err_resp(
            StatusCode::BAD_REQUEST,
            "This repository path cannot be represented as text.",
        )
    })?;
    Ok((source.to_owned(), true))
}

struct CloneTarget {
    destination: PathBuf,
    created_directory: bool,
    stage: Option<tempfile::TempDir>,
}

impl CloneTarget {
    fn prepare(destination: PathBuf) -> Result<Self, ApiError> {
        let created_directory = match fs::symlink_metadata(&destination) {
            Ok(metadata) if metadata.is_dir() => false,
            Ok(_) => return Err(not_empty()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                scoped_file::create_dir(&destination).map_err(folder_error)?;
                true
            }
            Err(error) => return Err(folder_error(error)),
        };
        let mut target = Self {
            destination,
            created_directory,
            stage: None,
        };
        if fs::read_dir(&target.destination)
            .map_err(folder_error)?
            .next()
            .is_some()
        {
            return Err(not_empty());
        }
        // Keep the checkout and destination on the same filesystem, including mounted workspaces.
        let stage = tempfile::Builder::new()
            .prefix(".mh-clone-")
            .tempdir_in(&target.destination)
            .map_err(folder_error)?;
        if normalize_path(stage.path()).map_err(folder_error)?.parent()
            != Some(target.destination.as_path())
        {
            return Err(err_resp(
                StatusCode::CONFLICT,
                "The destination changed while preparing the clone.",
            ));
        }
        target.stage = Some(stage);
        Ok(target)
    }

    fn checkout(&self) -> PathBuf {
        self.stage
            .as_ref()
            .expect("a prepared clone has staging storage")
            .path()
            .join("repository")
    }

    fn publish(&mut self) -> Result<PathBuf, ApiError> {
        let stage_name = self
            .stage
            .as_ref()
            .and_then(|stage| stage.path().file_name());
        if normalize_path(&self.destination).map_err(folder_error)? != self.destination
            || fs::read_dir(&self.destination)
                .map_err(folder_error)?
                .any(|entry| {
                    !entry.is_ok_and(|entry| Some(entry.file_name().as_os_str()) == stage_name)
                })
        {
            return Err(not_empty());
        }
        let checkout = self.checkout();
        let mut entries: Vec<_> = fs::read_dir(&checkout)
            .map_err(folder_error)?
            .map(|entry| entry.map(|entry| entry.file_name()))
            .collect::<io::Result<_>>()
            .map_err(folder_error)?;
        // Publish the Git directory after the working files so readers only see a complete repo.
        entries.sort_by_key(|name| name == ".git");
        let mut moved: Vec<OsString> = Vec::new();
        for name in entries {
            if let Err(error) = move_new(&checkout.join(&name), &self.destination.join(&name)) {
                for previous in moved.iter().rev() {
                    if let Err(rollback) =
                        move_new(&self.destination.join(previous), &checkout.join(previous))
                    {
                        tracing::warn!(%rollback, path = %self.destination.display(), "Could not roll back a cloned file");
                    }
                }
                return Err(folder_error(error));
            }
            moved.push(name);
        }
        self.created_directory = false;
        Ok(self.destination.clone())
    }
}

impl Drop for CloneTarget {
    fn drop(&mut self) {
        drop(self.stage.take());
        if self.created_directory {
            let _ = fs::remove_dir(&self.destination);
        }
    }
}

fn not_empty() -> ApiError {
    err_resp(
        StatusCode::CONFLICT,
        "Clone into a new or empty folder. The destination contains existing files.",
    )
}

fn folder_error(error: io::Error) -> ApiError {
    match error.kind() {
        io::ErrorKind::AlreadyExists => not_empty(),
        io::ErrorKind::NotFound => err_resp(
            StatusCode::BAD_REQUEST,
            "Choose an existing parent folder for the clone.",
        ),
        io::ErrorKind::PermissionDenied => err_resp(
            StatusCode::FORBIDDEN,
            "Cannot write to the selected folder.",
        ),
        _ => err_resp(
            StatusCode::BAD_REQUEST,
            format!("Could not prepare the clone destination. {error}"),
        ),
    }
}

// A file appearing after the empty-folder check must never be replaced at publish time.
#[cfg(unix)]
fn move_new(from: &Path, to: &Path) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let from = CString::new(from.as_os_str().as_bytes())?;
    let to = CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: Both paths are live, nul-terminated buffers passed to the OS's exclusive rename.
    let result = unsafe {
        #[cfg(target_os = "linux")]
        {
            libc::renameat2(
                libc::AT_FDCWD,
                from.as_ptr(),
                libc::AT_FDCWD,
                to.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        }
        #[cfg(target_os = "macos")]
        {
            libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL)
        }
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(windows)]
fn move_new(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileW;
    let from: Vec<_> = from.as_os_str().encode_wide().chain([0]).collect();
    let to: Vec<_> = to.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: MoveFileW takes nul-terminated paths and fails if the destination already exists.
    if unsafe { MoveFileW(from.as_ptr(), to.as_ptr()) } != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn container_clone_requires_exact_ssh_opt_in() {
        assert!(ssh_allowed_for_deployment(false, None));
        assert!(ssh_allowed_for_deployment(true, Some("1".as_ref())));
        for flag in [None, Some("0".as_ref()), Some("true".as_ref())] {
            assert!(!ssh_allowed_for_deployment(true, flag));
        }
    }

    #[test]
    fn picker_clone_requires_the_canonical_url_for_the_selected_repository() {
        let valid = "https://github.com/acme-org/private_repo.git";
        assert!(require_picker_source(valid, "acme-org/private_repo").is_ok());
        for (source, full_name) in [
            (valid, "acme-org/other"),
            (valid, "acme-org/../private_repo"),
            (
                "https://github.com.example/acme-org/private_repo.git",
                "acme-org/private_repo",
            ),
            (
                "https://github.com/acme-org/private_repo.git?x=y",
                "acme-org/private_repo",
            ),
            (
                "git@github.com:acme-org/private_repo.git",
                "acme-org/private_repo",
            ),
        ] {
            assert_eq!(
                require_picker_source(source, full_name).unwrap_err().0,
                StatusCode::BAD_REQUEST
            );
        }
        assert_eq!(
            clone_source(valid, false).unwrap(),
            (valid.to_owned(), false)
        );
    }

    #[test]
    fn clone_publication_keeps_a_file_added_to_the_destination() {
        let temp = tempfile::tempdir().unwrap();
        let destination = normalize_path(temp.path()).unwrap();
        let mut target = CloneTarget::prepare(destination.clone()).unwrap();
        fs::create_dir(target.checkout()).unwrap();
        fs::write(target.checkout().join("README.md"), "from the repository").unwrap();
        fs::write(destination.join("README.md"), "from the user").unwrap();
        assert_eq!(target.publish().unwrap_err().0, StatusCode::CONFLICT);
        drop(target);
        assert_eq!(
            fs::read_to_string(destination.join("README.md")).unwrap(),
            "from the user"
        );
        assert_eq!(fs::read_dir(&destination).unwrap().count(), 1);
    }
}

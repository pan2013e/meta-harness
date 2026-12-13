use std::{
    ffi::OsStr,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
};

use axum::{
    Json,
    extract::{Path as AxumPath, State},
    http::StatusCode,
};
use mh_core::{WorkspaceRecoveryBundle, scoped_file};
use serde_json::{Value, json};

use crate::{
    AppState,
    routes::{ApiResult, err_resp, storage_link},
};

#[derive(Default)]
pub(crate) struct RecoveryInventory {
    pub bundles: Vec<WorkspaceRecoveryBundle>,
    pub incomplete: bool,
}

pub(crate) fn inventory(data: &Path) -> io::Result<RecoveryInventory> {
    let root = recovery_root(data)?;
    let entries = match scoped_file::read_dir_names(&root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Ok(RecoveryInventory::default());
        }
        Err(error) => return Err(error),
    };
    let mut inventory = RecoveryInventory::default();
    for name in entries {
        let Some(id) = name.to_str().filter(|id| valid_bundle_id(id)) else {
            continue;
        };
        let bundle = open_bundle(&root, id).and_then(|path| {
            Ok(WorkspaceRecoveryBundle {
                id: id.into(),
                path: dunce::simplified(&path).display().to_string(),
                bytes: size(&path)?,
            })
        });
        match bundle {
            Ok(bundle) => inventory.bundles.push(bundle),
            Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::InvalidInput) => {
            }
            Err(error) => {
                inventory.incomplete = true;
                tracing::warn!(%error, bundle_id = id, "Could not account for the recovery bundle");
            }
        }
    }
    inventory
        .bundles
        .sort_unstable_by(|left, right| left.id.cmp(&right.id));
    Ok(inventory)
}

fn size(path: &Path) -> io::Result<u64> {
    let mut bytes = 0u64;
    let mut directories = vec![path.to_owned()];
    while let Some(directory) = directories.pop() {
        for name in scoped_file::read_dir_names(&directory)? {
            let child = directory.join(name);
            let metadata = child.symlink_metadata()?;
            if storage_link(&metadata) {
                continue;
            }
            if metadata.is_dir() {
                directories.push(child);
            } else if metadata.is_file() {
                bytes = bytes.saturating_add(metadata.len());
            }
        }
    }
    Ok(bytes)
}

pub(crate) fn ignored_session(id: &str) -> Option<&str> {
    if !valid_bundle_id(id) {
        return None;
    }
    let (prefix, _) = id.rsplit_once('-')?;
    let session = prefix.strip_suffix("-ignored")?;
    session
        .strip_prefix("s_")
        .filter(|id| !id.is_empty())
        .map(|_| session)
}

pub(crate) fn discard_ignored(
    data: &Path,
    should_discard: impl Fn(&str) -> bool,
) -> io::Result<()> {
    let root = recovery_root(data)?;
    let entries = match scoped_file::read_dir_names(&root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let mut first_error = None;
    for name in &entries {
        let Some(id) = name.to_str() else { continue };
        if !ignored_session(id).is_some_and(&should_discard) {
            continue;
        }
        match open_bundle(&root, id).and_then(|path| {
            scoped_file::remove_marked_directory(&path, OsStr::new("recovery.json"))
        }) {
            Ok(()) => {}
            Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::InvalidInput) => {
            }
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }
    }
    first_error.map_or(Ok(()), Err)
}

pub(crate) async fn discard(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult<Value> {
    let data = state.switch.app_paths.data_dir.clone();
    let result = tokio::task::spawn_blocking(move || {
        let path = open_bundle(&recovery_root(&data)?, &id)?;
        scoped_file::remove_marked_directory(&path, OsStr::new("recovery.json"))
    })
    .await
    .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    result.map_err(|error| match error.kind() {
        ErrorKind::NotFound | ErrorKind::InvalidInput => {
            err_resp(StatusCode::NOT_FOUND, "Recovery bundle not found")
        }
        _ => err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    })?;
    Ok(Json(json!({ "discarded": true })))
}

fn recovery_root(data: &Path) -> io::Result<PathBuf> {
    Ok(mh_core::normalize_for_create(data)?.join("workspace-recovery"))
}

fn valid_bundle_id(id: &str) -> bool {
    id.len() <= 128
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        && id.rsplit_once('-').is_some_and(|(prefix, suffix)| {
            (prefix.ends_with("-ignored") || prefix.ends_with("-upper") || prefix.ends_with("-git"))
                && suffix.len() == 6
                && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
}

fn open_bundle(root: &Path, id: &str) -> io::Result<PathBuf> {
    if !valid_bundle_id(id) {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "Invalid recovery bundle ID",
        ));
    }
    let path = root.join(id);
    scoped_file::open_directory(&path)?;
    scoped_file::open_read(&path.join("recovery.json"))?;
    Ok(path)
}

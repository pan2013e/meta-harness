use std::{
    collections::{BTreeMap, HashMap},
    io::{Read, Write},
    path::{Path, PathBuf},
};

use base64::{Engine, engine::general_purpose::STANDARD};
use mh_core::{
    scoped_file,
    status_page::{StatusFile, StatusRevision},
};
use serde::Deserialize;

use crate::{SwitchEngine, SwitchError};

const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_FILES: usize = 256;
const MARKER: &str = ".meta-harness-status-page";

#[derive(Deserialize)]
pub(crate) struct PublishPage {
    pub summary: String,
    #[serde(default)]
    files: Vec<UploadFile>,
    #[serde(default)]
    remove_paths: Vec<String>,
    #[serde(default)]
    pub unchanged: bool,
}

#[derive(Deserialize)]
struct UploadFile {
    path: String,
    content: String,
    #[serde(default)]
    encoding: Encoding,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "lowercase")]
enum Encoding {
    #[default]
    Utf8,
    Base64,
}

pub(crate) struct DraftPage {
    pub revision: StatusRevision,
    pub path: tempfile::TempDir,
}

fn validation(message: &str) -> SwitchError {
    SwitchError::Validation(message.into())
}

pub fn status_path(path: &str) -> Result<&str, SwitchError> {
    if path.len() > 240
        || path.split('/').any(|part| {
            let base = part
                .split('.')
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase();
            part.is_empty()
                || part.starts_with('.')
                || part.ends_with('.')
                || !part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
                || matches!(base.as_str(), "con" | "prn" | "aux" | "nul")
                || ["com", "lpt"].iter().any(|prefix| {
                    base.strip_prefix(prefix).is_some_and(|number| {
                        number.len() == 1 && number.as_bytes()[0].is_ascii_digit()
                    })
                })
        })
    {
        return Err(validation("Use a relative, portable status-page path."));
    }
    Ok(path)
}

pub fn status_mime(path: &str) -> Option<&'static str> {
    let (_, extension) = path.rsplit_once('.')?;
    Some(match extension.to_ascii_lowercase().as_str() {
        "html" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "txt" => "text/plain; charset=utf-8",
        _ => return None,
    })
}

impl SwitchEngine {
    fn status_pages_root(&self) -> Result<PathBuf, SwitchError> {
        // The configured data directory can use an OS alias such as macOS /var.
        // Resolve that directory before opening any status-page paths without following links.
        Ok(mh_core::normalize_for_create(&self.app_paths.data_dir)?.join("status-pages"))
    }

    pub fn status_directory(&self, id: &str) -> Result<PathBuf, SwitchError> {
        if !id.strip_prefix("s_").is_some_and(|suffix| {
            !suffix.is_empty()
                && suffix
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        }) {
            return Err(validation("Invalid status-page session identifier."));
        }
        Ok(self.status_pages_root()?.join(id))
    }

    pub fn status_file(
        &self,
        id: &str,
        revision: &StatusRevision,
        path: &str,
    ) -> Result<Vec<u8>, SwitchError> {
        let path = status_path(path)?;
        let entry = revision
            .files
            .iter()
            .find(|file| file.path == path)
            .ok_or_else(|| SwitchError::NotFound("Status-page file not found.".into()))?;
        let file = scoped_file::open_read(
            &self
                .status_directory(id)?
                .join(format!("rev_{}", revision.revision))
                .join(path),
        )?;
        let mut data = Vec::new();
        file.take(entry.bytes.saturating_add(1))
            .read_to_end(&mut data)?;
        if data.len() as u64 != entry.bytes {
            return Err(validation("The status-page file has changed on disk."));
        }
        Ok(data)
    }

    pub(crate) fn draft_status_page(
        &self,
        id: &str,
        request: PublishPage,
        current: Option<&StatusRevision>,
    ) -> Result<DraftPage, SwitchError> {
        let summary = request.summary.trim();
        if summary.is_empty()
            || summary.chars().count() > 1000
            || request.files.len() > MAX_FILES
            || request.remove_paths.len() > MAX_FILES
        {
            return Err(validation(
                "Provide a summary of up to 1,000 characters and at most 256 files or removals.",
            ));
        }
        let mut files = BTreeMap::new();
        if let Some(current) = current {
            for entry in &current.files {
                files.insert(
                    entry.path.clone(),
                    self.status_file(id, current, &entry.path)?,
                );
            }
        }
        for path in request.remove_paths {
            files.remove(status_path(&path)?);
        }
        let mut supplied = std::collections::HashSet::new();
        let mut supplied_bytes = 0usize;
        for file in request.files {
            status_path(&file.path)?;
            let mime = status_mime(&file.path)
                .ok_or_else(|| validation("Unsupported status-page file type."))?;
            if !supplied.insert(file.path.clone()) {
                return Err(validation("A status-page path was supplied twice."));
            }
            let bytes = match file.encoding {
                Encoding::Utf8 => file.content.into_bytes(),
                Encoding::Base64 => STANDARD
                    .decode(file.content)
                    .map_err(|_| validation("Invalid base64 status-page file."))?,
            };
            supplied_bytes = supplied_bytes.saturating_add(bytes.len());
            if supplied_bytes > MAX_BYTES {
                return Err(validation("Status-page files exceed 2 MiB."));
            }
            if is_text(mime) && std::str::from_utf8(&bytes).is_err() {
                return Err(validation("Status-page text assets must be UTF-8."));
            }
            files.insert(file.path, bytes);
        }
        if files.len() > MAX_FILES || files.get("index.html").is_none_or(Vec::is_empty) {
            return Err(validation(
                "A status page must contain index.html and at most 256 files.",
            ));
        }
        let bytes: usize = files.values().map(Vec::len).sum();
        if bytes > MAX_BYTES {
            return Err(validation("The status page exceeds 2 MiB."));
        }
        let mut components = HashMap::new();
        for path in files.keys() {
            for (boundary, _) in path
                .match_indices('/')
                .chain(std::iter::once((path.len(), "")))
            {
                let part = &path[..boundary];
                let is_dir = boundary < path.len();
                if let Some(previous) = components.insert(part.to_ascii_lowercase(), (part, is_dir))
                    && previous != (part, is_dir)
                {
                    return Err(validation(
                        "Status-page paths collide on a case-insensitive filesystem.",
                    ));
                }
            }
        }
        let directory = self.status_pages_root()?;
        scoped_file::create_dir_all(&directory)?;
        let draft = tempfile::Builder::new()
            .prefix(".draft-")
            .tempdir_in(&directory)?;
        scoped_file::create_new(&draft.path().join(MARKER))?;
        let mut manifest = Vec::new();
        for (path, bytes) in &files {
            let mut output = scoped_file::create_new(&draft.path().join(path))?;
            output.write_all(bytes)?;
            output.sync_all()?;
            let binary = !is_text(status_mime(path).unwrap_or_default());
            manifest.push(StatusFile {
                path: path.clone(),
                bytes: bytes.len() as u64,
                binary,
            });
        }
        let revision = StatusRevision {
            revision: current.map_or(1, |current| current.revision + 1),
            summary: summary.to_owned(),
            created_at: chrono::Utc::now().timestamp_millis(),
            files: manifest,
            bytes: bytes as u64,
        };
        #[cfg(unix)]
        {
            for (path, is_dir) in components.into_values() {
                if is_dir {
                    scoped_file::sync_directory(&scoped_file::open_directory(
                        &draft.path().join(path),
                    )?)?;
                }
            }
            scoped_file::sync_directory(&scoped_file::open_directory(draft.path())?)?;
        }
        Ok(DraftPage {
            revision,
            path: draft,
        })
    }

    pub(crate) fn commit_status_page(
        &self,
        id: &str,
        draft: DraftPage,
    ) -> Result<(StatusRevision, Vec<u64>), SwitchError> {
        let root = self.status_directory(id)?;
        scoped_file::create_dir_all(&root)?;
        let dest = root.join(format!("rev_{}", draft.revision.revision));
        // A crash between the rename and SQLite commit leaves an unpublished snapshot.
        if dest.exists()
            && self
                .store
                .status_revision(id, Some(draft.revision.revision))?
                .is_none()
        {
            remove_snapshot(&dest)?;
        }
        scoped_file::rename_new(draft.path.path(), &dest)?;
        #[cfg(unix)]
        scoped_file::sync_directory(&scoped_file::open_directory(&root)?)?;
        match self.store.append_status_revision(id, &draft.revision) {
            Ok(expired) => Ok((draft.revision, expired)),
            Err(error) => {
                if let Err(cleanup) = remove_snapshot(&dest) {
                    tracing::warn!(%cleanup, "Could not discard unpublished status page");
                }
                Err(error.into())
            }
        }
    }

    pub(crate) fn cleanup_status_pages(&self, id: &str) -> Result<(), SwitchError> {
        let root = self.status_directory(id)?;
        let names = match scoped_file::read_dir_names(&root) {
            Ok(names) => names,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        for name in names {
            let name_text = name.to_string_lossy();
            if name_text.starts_with(".draft-")
                || name_text
                    .strip_prefix("rev_")
                    .is_some_and(|suffix| suffix.parse::<u64>().is_ok())
            {
                remove_snapshot(&root.join(name))?;
            }
        }
        scoped_file::remove_empty_dir(&root)?;
        Ok(())
    }

    pub(crate) fn prune_status_pages(&self, id: &str, expired: &[u64]) -> Result<(), SwitchError> {
        let root = self.status_directory(id)?;
        for revision in expired {
            remove_snapshot(&root.join(format!("rev_{revision}")))?;
        }
        Ok(())
    }

    pub(crate) fn reconcile_status_pages(&self) {
        if self.store.database_path().is_none_or(|database| {
            dunce::canonicalize(self.app_paths.db_path())
                .as_deref()
                .ok()
                != Some(database)
        }) {
            return;
        }
        let Ok(base) = self.status_pages_root() else {
            return;
        };
        let Ok(names) = scoped_file::read_dir_names(&base) else {
            return;
        };
        for name in names {
            let Some(id) = name.to_str() else { continue };
            if id.starts_with(".draft-") {
                if let Err(error) = remove_snapshot(&base.join(id)) {
                    tracing::warn!(%error, "Could not discard interrupted status-page draft");
                }
                continue;
            }
            let Ok(root) = self.status_directory(id) else {
                continue;
            };
            let Ok(children) = scoped_file::read_dir_names(&root) else {
                continue;
            };
            let Ok(retained) = self.store.status_revisions(id) else {
                continue;
            };
            for child in children {
                let name = child.to_string_lossy();
                let obsolete = name
                    .strip_prefix("rev_")
                    .and_then(|part| part.parse::<u64>().ok())
                    .is_some_and(|revision| !retained.iter().any(|item| item.revision == revision));
                if (obsolete || name.starts_with(".draft-"))
                    && let Err(error) = remove_snapshot(&root.join(child))
                {
                    tracing::warn!(%error, "Could not reconcile status-page files");
                }
            }
            if matches!(
                self.store.get_session(id),
                Err(mh_store::StoreError::NotFound(_))
            ) {
                let _ = scoped_file::remove_empty_dir(&root);
            }
        }
    }
}

fn remove_snapshot(path: &Path) -> std::io::Result<()> {
    match scoped_file::remove_marked_directory(path, MARKER.as_ref()) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn is_text(mime: &str) -> bool {
    mime.starts_with("text/")
        || matches!(
            mime,
            "image/svg+xml" | "application/json" | "application/javascript; charset=utf-8"
        )
}

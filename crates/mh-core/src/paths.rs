use std::path::{Component, Path, PathBuf};

/// Resolved platform-standard configuration, data, and standalone workspace directories for Meta-Harness.
#[derive(Debug, Clone)]
pub struct AppPaths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub workspaces_dir: PathBuf,
}

impl AppPaths {
    /// Resolves OS-appropriate directories on Windows (`%APPDATA%`/`%LOCALAPPDATA%`),
    /// macOS (`~/Library/Application Support`), and Linux (`$XDG_CONFIG_HOME`/`$XDG_DATA_HOME`),
    /// honoring `MH_CONFIG_DIR`, `MH_DATA_DIR`, and `MH_WORKSPACE_DIR` environment overrides.
    pub fn resolve() -> Self {
        let config_dir = std::env::var_os("MH_CONFIG_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                dirs::config_dir()
                    .unwrap_or_else(|| PathBuf::from("."))
                    .join("meta-harness")
            });

        let data_dir = std::env::var_os("MH_DATA_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                dirs::data_local_dir()
                    .or_else(dirs::data_dir)
                    .unwrap_or_else(|| PathBuf::from(".meta-harness"))
                    .join("meta-harness")
            });

        let workspaces_dir = std::env::var_os("MH_WORKSPACE_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                dirs::home_dir()
                    .unwrap_or_else(|| data_dir.clone())
                    .join(".meta-harness")
                    .join("workspaces")
            });

        Self {
            config_dir,
            data_dir,
            workspaces_dir,
        }
    }

    pub fn db_path(&self) -> PathBuf {
        self.data_dir.join("meta-harness.db")
    }

    pub fn skills_dir(&self) -> PathBuf {
        self.data_dir.join("skills")
    }

    /// Stable working directory for disposable adapter sessions.
    pub fn harness_scratch_dir(&self, adapter_id: &str) -> std::io::Result<PathBuf> {
        managed_harness_directory(&self.data_dir, "harness-scratch", adapter_id)
    }

    pub fn standalone_session_root(&self, session_id: &str) -> PathBuf {
        self.workspaces_dir.join(session_id)
    }
}

/// Creates a single adapter directory without following substitutions under the data root.
#[doc(hidden)]
pub fn managed_harness_directory(
    data_dir: &Path,
    category: &str,
    adapter_id: &str,
) -> std::io::Result<PathBuf> {
    use std::io::{Error, ErrorKind};
    if adapter_id.is_empty()
        || !adapter_id
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || b"-_".contains(&ch))
    {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "Invalid adapter directory name.",
        ));
    }
    if !matches!(category, "harness-scratch" | "harness-homes") {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "Invalid adapter directory type.",
        ));
    }
    let data = normalize_for_create(data_dir)?;
    let directory = data.join(category).join(adapter_id);
    if normalize_for_create(&directory)? != directory {
        return Err(Error::new(
            ErrorKind::PermissionDenied,
            "The adapter directory was redirected.",
        ));
    }
    std::fs::create_dir_all(&directory)?;
    if normalize_path(&directory)? != directory {
        return Err(Error::new(
            ErrorKind::PermissionDenied,
            "The adapter directory was redirected.",
        ));
    }
    Ok(directory)
}

/// Normalizes and expands user-supplied path strings across Windows, macOS, and Linux:
/// trims whitespace, strips matching surrounding single/double quotes (e.g. from Explorer "Copy as path"),
/// expands leading `~` to the user's home directory, and normalizes bare Windows drive specs like `C:` -> `C:\`.
pub fn expand_user_path(raw: &str) -> PathBuf {
    let mut s = raw.trim();
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
    {
        s = s[1..s.len() - 1].trim();
    }

    if s == "~"
        && let Some(home) = dirs::home_dir()
    {
        return dunce::simplified(&home).to_path_buf();
    }

    if let Some(rest) = s.strip_prefix("~/").or_else(|| s.strip_prefix("~\\"))
        && let Some(home) = dirs::home_dir()
    {
        let cleaned = rest.trim_start_matches(['/', '\\']);
        let joined = if cleaned.is_empty() {
            home
        } else {
            home.join(cleaned)
        };
        return dunce::simplified(&joined).to_path_buf();
    }

    #[cfg(windows)]
    if s.len() == 2 && s.as_bytes()[0].is_ascii_alphabetic() && s.as_bytes()[1] == b':' {
        return PathBuf::from(format!("{s}\\"));
    }

    PathBuf::from(s)
}

/// Canonicalizes an existing path without adding Windows verbatim `\\?\` prefixes
/// and resolving OS symlinks (such as `/var` -> `/private/var` on macOS).
pub fn normalize_path(path: &Path) -> std::io::Result<PathBuf> {
    dunce::canonicalize(path)
}

/// Normalizes a target path that may not yet exist on disk by canonicalizing its
/// deepest existing ancestor and lexically normalizing the remaining suffix.
pub fn normalize_for_create(path: &Path) -> std::io::Result<PathBuf> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => return dunce::canonicalize(path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let mut resolved = PathBuf::new();
    for component in abs.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            Component::Normal(name) => {
                resolved.push(name);
                match std::fs::symlink_metadata(&resolved) {
                    Ok(_) => resolved = dunce::canonicalize(&resolved)?,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
            }
            other => resolved.push(other.as_os_str()),
        }
    }
    Ok(dunce::simplified(&resolved).to_path_buf())
}

/// Checks whether `candidate` resolves strictly inside `root` (or equals `root`),
/// preventing `..` traversal and symlink escape on Windows, macOS, and Linux.
pub fn is_path_within(candidate: &Path, root: &Path) -> bool {
    let Ok(norm_root) = dunce::canonicalize(root) else {
        return false;
    };
    let Ok(norm_candidate) = normalize_for_create(candidate) else {
        return false;
    };

    // Canonical paths use on-disk component names, including on case-sensitive NTFS directories.
    norm_candidate.starts_with(&norm_root)
}

/// Accept only relative, portable directories and protect Git and workspace metadata.
pub fn normalize_cow_seed_dirs(dirs: &[String]) -> Result<Vec<String>, crate::CoreError> {
    let mut normalized = Vec::with_capacity(dirs.len());
    for dir in dirs {
        let path = dir.replace('\\', "/");
        if path.split('/').any(|part| {
            let stem = part.trim_end_matches(['.', ' ']);
            stem.is_empty()
                || part != stem
                || part.contains(':')
                || part.chars().any(char::is_control)
                || stem.eq_ignore_ascii_case(".git")
                || stem.eq_ignore_ascii_case(".meta-harness")
        }) {
            return Err(crate::CoreError::InvalidPath(format!(
                "CoW seed directory must be a normalized relative workspace path: {dir}"
            )));
        }
        if !normalized.contains(&path) {
            normalized.push(path);
        }
    }
    Ok(normalized)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_containment_allows_inside_and_blocks_traversal() {
        let tmp = std::env::temp_dir().join(format!("mh_path_test_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(tmp.join("sub")).unwrap();

        let inside_existing = tmp.join("sub");
        let inside_new = tmp.join("sub").join("new_dir").join("file.rs");
        let outside = tmp.join("sub").join("..").join("..").join("escape.txt");

        assert!(is_path_within(&inside_existing, &tmp));
        assert!(is_path_within(&inside_new, &tmp));
        assert!(!is_path_within(&outside, &tmp));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn expand_user_path_strips_quotes_and_expands_tilde() {
        let quoted = expand_user_path("  \"/tmp/demo\"  ");
        assert_eq!(quoted, PathBuf::from("/tmp/demo"));

        if let Some(home) = dirs::home_dir() {
            let expanded_home = expand_user_path("~");
            assert_eq!(expanded_home, dunce::simplified(&home));

            let sub = expand_user_path("~/projects/app");
            assert_eq!(sub, dunce::simplified(&home.join("projects/app")));
        }

        #[cfg(windows)]
        {
            assert_eq!(expand_user_path("C:"), PathBuf::from("C:\\"));
            assert_eq!(
                expand_user_path("\"C:\\Users\\demo\\repo\""),
                PathBuf::from("C:\\Users\\demo\\repo")
            );
        }
    }
}

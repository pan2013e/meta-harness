use std::{fs, io, path::Path};

pub(crate) fn remove_status_pages(data_dir: &Path) -> io::Result<()> {
    let root = mh_core::normalize_path(data_dir)?;
    let retired = root.join("status-pages");
    let metadata = match fs::symlink_metadata(&retired) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if !metadata.is_dir() || mh_core::normalize_path(&retired)? != retired {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "The retired status-pages directory is not a regular directory in the data root.",
        ));
    }
    fs::remove_dir_all(retired)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removes_only_the_retired_directory_and_accepts_a_retry() {
        let root = tempfile::tempdir().unwrap();
        let revision = root.path().join("status-pages/s_1/rev_1");
        fs::create_dir_all(&revision).unwrap();
        fs::write(revision.join("index.html"), "fixture").unwrap();
        fs::write(root.path().join("saved.db"), "preserve").unwrap();
        remove_status_pages(root.path()).unwrap();
        remove_status_pages(root.path()).unwrap();
        assert!(!root.path().join("status-pages").exists());
        assert_eq!(fs::read(root.path().join("saved.db")).unwrap(), b"preserve");
    }

    #[cfg(unix)]
    #[test]
    fn rejects_a_substituted_retired_directory() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let marker = outside.path().join("keep");
        fs::write(&marker, "outside").unwrap();
        std::os::unix::fs::symlink(outside.path(), root.path().join("status-pages")).unwrap();
        assert!(remove_status_pages(root.path()).is_err());
        assert!(marker.is_file());
    }
}

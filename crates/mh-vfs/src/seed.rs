use std::{collections::BTreeMap, fs, path::Path};

use crate::{Entry, EntryKind, RelPath, VfsError};

pub(crate) fn collect(
    project_root: &Path,
    relative_dirs: &[String],
) -> Result<BTreeMap<RelPath, Entry>, VfsError> {
    let root = dunce::canonicalize(project_root)?;
    let mut seeds = BTreeMap::new();
    let dirs = mh_core::normalize_cow_seed_dirs(relative_dirs)
        .map_err(|error| VfsError::InvalidPath(error.to_string()))?;
    let mut pending = dirs
        .iter()
        .map(|directory| root.join(directory))
        .collect::<Vec<_>>();
    while let Some(path) = pending.pop() {
        let Ok(relative) = path.strip_prefix(&root) else {
            continue;
        };
        let Some(name) = relative.to_str() else {
            continue;
        };
        let name = name.replace('\\', "/");
        if name.split('/').any(|part| {
            part.eq_ignore_ascii_case(".git") || part.eq_ignore_ascii_case(".meta-harness")
        }) {
            continue;
        }
        let Ok(relative) = RelPath::try_from(name) else {
            continue;
        };
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            continue;
        };
        let mut entry = Entry::directory(0o755);
        if let Ok(modified) = metadata.modified() {
            entry.times = crate::manifest::FileTimes::at(modified.into());
            if let Ok(accessed) = metadata.accessed() {
                entry.times.accessed = accessed.into();
            }
            #[cfg(unix)]
            {
                use crate::manifest::Timestamp;
                use std::os::unix::fs::MetadataExt;
                entry.times.changed = Timestamp {
                    seconds: metadata.ctime(),
                    nanos: u32::try_from(metadata.ctime_nsec()).unwrap_or_default(),
                };
            }
        }
        if metadata.is_symlink() {
            let Ok(target) = dunce::canonicalize(&path) else {
                continue;
            };
            if !target.starts_with(&root) {
                continue;
            }
            let target = fs::read_link(&path)?;
            if target.is_absolute() {
                continue;
            }
            let Some(target) = target.to_str() else {
                continue;
            };
            entry.kind = EntryKind::Symlink;
            entry.mode = 0o777;
            entry.size = target.len() as u64;
            entry.seed_link = Some(target.as_bytes().to_vec());
        } else {
            if dunce::canonicalize(&path)? != path {
                continue;
            }
            if metadata.is_dir() {
                for child in fs::read_dir(&path)? {
                    pending.push(child?.path());
                }
            } else if metadata.is_file() {
                entry.kind = EntryKind::File;
                entry.size = metadata.len();
                entry.seed_file = Some(path);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    entry.mode = metadata.permissions().mode() & 0o777;
                }
                #[cfg(not(unix))]
                {
                    entry.mode = if metadata.permissions().readonly() {
                        0o444
                    } else {
                        0o644
                    };
                }
            } else {
                continue;
            }
        }
        seeds.insert(relative, entry);
    }
    Ok(seeds)
}

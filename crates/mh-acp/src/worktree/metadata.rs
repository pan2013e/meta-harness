use std::{
    io::{self, BufRead, Read},
    path::{Component, Path, PathBuf},
};

use crate::{AcpError, virtual_worktrees};

use super::{git_command_with_stdin, git_value, sanitize_ref_component, workspace_git};

const MAX_METADATA: u64 = 64 * 1024;

#[derive(Debug, Clone)]
pub struct VerifiedCheckout {
    checkout: PathBuf,
    common_dir: PathBuf,
    git_dir: PathBuf,
    managed_ref: String,
    head: String,
    attached_ref: Option<String>,
    managed: bool,
}

impl VerifiedCheckout {
    pub fn checkout(&self) -> &Path {
        &self.checkout
    }
    pub fn common_dir(&self) -> &Path {
        &self.common_dir
    }
    pub fn git_dir(&self) -> &Path {
        &self.git_dir
    }
    pub fn managed_ref(&self) -> &str {
        &self.managed_ref
    }
    pub fn head(&self) -> &str {
        &self.head
    }
    pub fn attached_ref(&self) -> Option<&str> {
        self.attached_ref.as_deref()
    }
    pub fn is_managed_head(&self) -> bool {
        self.managed
    }

    pub fn has_isolated_worker_ref(&self) -> bool {
        // Verification already checked that the flat alias and nested direct ref agree.
        self.managed
            && self.attached_ref() == Some(self.managed_ref())
            && self.managed_ref.ends_with("/head")
    }

    pub fn require_managed_head(&self) -> Result<(), AcpError> {
        if self.managed {
            Ok(())
        } else {
            Err(AcpError::Git(format!(
                "The checkout is on {}. Switch it back to {} before running a turn. Archive or delete can preserve the current work separately.",
                self.attached_ref.as_deref().unwrap_or("a detached HEAD"),
                self.managed_ref
            )))
        }
    }
}

pub(super) fn role(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    if name == "_integration" {
        return Some("integration".into());
    }
    let handle = name.strip_prefix("_exec_")?;
    (!handle.is_empty() && sanitize_ref_component(handle) == handle)
        .then(|| format!("exec-{handle}"))
}

pub(super) fn managed_root(path: &Path) -> Option<&Path> {
    role(path)?;
    let session = path.parent()?;
    let id = session.file_name()?.to_str()?;
    if id.is_empty() || sanitize_ref_component(id) != id {
        return None;
    }
    let worktrees = session.parent()?;
    let metadata = worktrees.parent()?;
    if worktrees.file_name()? != "worktrees" || metadata.file_name()? != ".meta-harness" {
        return None;
    }
    metadata.parent()
}

fn invalid(message: &str) -> AcpError {
    AcpError::Git(format!(
        "Could not verify the managed Git checkout: {message}."
    ))
}

fn read_limited(mut file: std::fs::File) -> io::Result<String> {
    let mut text = String::new();
    (&mut file)
        .take(MAX_METADATA + 1)
        .read_to_string(&mut text)?;
    if text.len() as u64 > MAX_METADATA {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(text)
}

pub(super) fn regular_text(path: &Path) -> io::Result<String> {
    read_limited(mh_core::scoped_file::open_read(path)?)
}

fn normalize_relative(base: &Path, path: &str) -> PathBuf {
    let mut output = PathBuf::new();
    for part in base.join(path).components() {
        match part {
            Component::ParentDir => {
                output.pop();
            }
            Component::CurDir => {}
            _ => output.push(part.as_os_str()),
        }
    }
    output
}

pub(super) fn oid(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn branch_ref(name: &str) -> bool {
    name.starts_with("refs/heads/")
        && !name.ends_with('/')
        && !name.contains("//")
        && !name.contains("..")
        && !name.contains("@{")
        && !name
            .bytes()
            .any(|byte| byte.is_ascii_control() || b" ~^:?*[\\".contains(&byte))
        && Path::new(name)
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}

enum RefValue {
    Direct(String),
    Symbolic(String),
}

fn read_ref(common: &Path, reference: &str) -> Result<Option<RefValue>, AcpError> {
    if !branch_ref(reference) {
        return Err(invalid("invalid branch reference"));
    }
    match regular_text(&common.join(reference)) {
        Ok(text) => {
            let text = text.trim_end();
            if oid(text) {
                return Ok(Some(RefValue::Direct(text.into())));
            }
            if let Some(target) = text.strip_prefix("ref: ").filter(|name| branch_ref(name)) {
                return Ok(Some(RefValue::Symbolic(target.into())));
            }
            return Err(invalid("invalid loose ref"));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    match mh_core::scoped_file::open_read(&common.join("packed-refs")) {
        Ok(file) => {
            let mut buffer = io::BufReader::new(file);
            let mut line = Vec::new();
            loop {
                line.clear();
                if (&mut buffer)
                    .take(MAX_METADATA)
                    .read_until(b'\n', &mut line)?
                    == 0
                {
                    break;
                }
                if line.len() as u64 == MAX_METADATA {
                    return Err(invalid("oversized packed ref"));
                }
                let Some(space) = line.iter().position(|&byte| byte == b' ') else {
                    continue;
                };
                if line[space + 1..].trim_ascii_end() == reference.as_bytes() {
                    let revision = std::str::from_utf8(&line[..space]).map_err(io::Error::other)?;
                    if !oid(revision) {
                        return Err(invalid("invalid packed ref"));
                    }
                    return Ok(Some(RefValue::Direct(revision.into())));
                }
            }
            Ok(None)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn direct(reference: Option<RefValue>) -> Result<Option<String>, AcpError> {
    match reference {
        Some(RefValue::Direct(revision)) => Ok(Some(revision)),
        Some(RefValue::Symbolic(_)) => Err(invalid("a direct ref is required")),
        None => Ok(None),
    }
}

pub async fn verify_managed_checkout(
    repo: &Path,
    checkout: &Path,
) -> Result<VerifiedCheckout, AcpError> {
    let repo = repo.to_owned();
    let checkout = checkout.to_owned();
    let (repo, checkout) = tokio::task::spawn_blocking(move || {
        let repo = dunce::canonicalize(repo)?;
        let parent = checkout
            .parent()
            .ok_or_else(|| invalid("checkout parent missing"))?;
        let checkout = dunce::canonicalize(parent)?.join(
            checkout
                .file_name()
                .ok_or_else(|| invalid("checkout name missing"))?,
        );
        Ok::<_, AcpError>((repo, checkout))
    })
    .await
    .map_err(io::Error::other)??;
    if managed_root(&checkout) != Some(repo.as_path()) {
        return Err(invalid(
            "checkout is outside the expected managed directory",
        ));
    }
    let role = role(&checkout).ok_or_else(|| invalid("unknown checkout role"))?;
    let sid = checkout
        .parent()
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
        .ok_or_else(|| invalid("session name missing"))?;
    let flat = format!("refs/heads/mh/{sid}/{role}");
    let nested = format!("refs/heads/mh/{sid}/worktrees/{role}/head");
    let (_, common) = tokio::try_join!(
        super::require_files_ref_backend(&repo),
        git_value(
            &repo,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"]
        ),
    )?;
    let monitor = virtual_worktrees::monitor_hook(&checkout);
    let inactive_virtual = if let Some(marker) = virtual_worktrees::marker(&checkout) {
        tokio::fs::symlink_metadata(marker)
            .await
            .is_ok_and(|info| info.is_file())
    } else {
        false
    };
    let pointer = if let Some(workspace) = virtual_worktrees::workspace(&checkout) {
        let git =
            mh_vfs::RelPath::try_from(".git".to_owned()).map_err(virtual_worktrees::vfs_error)?;
        let file = workspace
            .open_regular_file(&git)
            .await
            .map_err(virtual_worktrees::vfs_error)?;
        tokio::task::spawn_blocking(move || read_limited(file))
            .await
            .map_err(io::Error::other)??
    } else {
        let path = checkout.join(".git");
        tokio::task::spawn_blocking(move || regular_text(&path))
            .await
            .map_err(io::Error::other)??
    };
    let result = tokio::task::spawn_blocking(move || {
        let common = dunce::canonicalize(common)?;
        inspect_metadata(checkout, common, pointer, flat, nested)
    })
    .await
    .map_err(io::Error::other)??;
    validate_config(
        &repo,
        result.git_dir(),
        monitor.as_ref().map(|(hook, _)| hook.as_str()),
        inactive_virtual,
    )
    .await?;
    Ok(result)
}

fn inspect_metadata(
    checkout: PathBuf,
    common: PathBuf,
    pointer: String,
    flat: String,
    nested: String,
) -> Result<VerifiedCheckout, AcpError> {
    let target = pointer
        .strip_prefix("gitdir: ")
        .map(str::trim_end)
        .ok_or_else(|| invalid("invalid .git pointer"))?;
    let candidate = normalize_relative(&checkout, target);
    if candidate.parent() != Some(common.join("worktrees").as_path())
        || dunce::canonicalize(&candidate)? != candidate
    {
        return Err(invalid(
            "Git metadata points outside the repository's linked worktrees",
        ));
    }
    let git_dir = candidate;
    let backlink = regular_text(&git_dir.join("gitdir"))?;
    if normalize_relative(&git_dir, backlink.trim_end()) != checkout.join(".git") {
        return Err(invalid("Git metadata does not point back to this checkout"));
    }
    let commondir = regular_text(&git_dir.join("commondir"))?;
    if normalize_relative(&git_dir, commondir.trim_end()) != common {
        return Err(invalid(
            "commondir does not identify the expected repository",
        ));
    }

    let flat_value = read_ref(&common, &flat)?;
    let managed_ref = match &flat_value {
        Some(RefValue::Symbolic(target)) if target == &nested => {
            direct(read_ref(&common, &nested)?)?
                .ok_or_else(|| invalid("missing managed backing ref"))?;
            nested.clone()
        }
        Some(RefValue::Symbolic(_)) => {
            return Err(invalid("the managed branch points to an unrelated ref"));
        }
        _ => flat.clone(),
    };
    let head = regular_text(&git_dir.join("HEAD"))?;
    let head = head.trim_end();
    let (revision, attached, managed) = if oid(head) {
        (head.to_owned(), None, false)
    } else {
        let reference = head
            .strip_prefix("ref: ")
            .filter(|name| branch_ref(name))
            .ok_or_else(|| invalid("invalid HEAD"))?;
        let target = if reference == flat && managed_ref == nested {
            &managed_ref
        } else {
            reference
        };
        let revision = direct(read_ref(&common, target)?)?
            .ok_or_else(|| invalid("HEAD has no direct revision"))?;
        (revision, Some(reference.to_owned()), target == managed_ref)
    };
    Ok(VerifiedCheckout {
        checkout,
        common_dir: common,
        git_dir,
        managed_ref,
        head: revision,
        attached_ref: attached,
        managed,
    })
}

async fn validate_config(
    repo: &Path,
    git_dir: &Path,
    hook: Option<&str>,
    inactive_virtual: bool,
) -> Result<(), AcpError> {
    let config_path = git_dir.join("config.worktree");
    let config = match tokio::task::spawn_blocking(move || regular_text(&config_path))
        .await
        .map_err(io::Error::other)?
    {
        Ok(config) => config,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let output = git_command_with_stdin(
        workspace_git(
            repo,
            &["config", "--no-includes", "--null", "--file", "-", "--list"],
        ),
        config.as_bytes(),
    )
    .await?;
    if !output.status.success() {
        return Err(invalid("invalid worktree configuration"));
    }
    for entry in output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|entry| !entry.is_empty())
    {
        let entry = std::str::from_utf8(entry).map_err(io::Error::other)?;
        let (name, value) = entry.split_once('\n').unwrap_or((entry, ""));
        match name {
            "core.fsmonitor" if hook == Some(value) => {}
            // The inactive checkout never executes its saved hook. Mounting
            // replaces it before publishing the active monitor registration.
            "core.fsmonitor" if hook.is_none() && inactive_virtual => {}
            "core.fsmonitor" if value == "false" => {}
            "fsmonitor.allowremote" if (hook.is_some() || inactive_virtual) && value == "true" => {}
            "core.sparsecheckout"
            | "core.sparsecheckoutcone"
            | "index.sparse"
            | "core.filemode"
            | "core.ignorecase"
            | "core.symlinks"
            | "core.trustctime"
            | "core.quotepath"
            | "user.useconfigonly"
                if matches!(value, "true" | "false") => {}
            "core.autocrlf" | "core.safecrlf"
                if matches!(value, "true" | "false" | "input" | "warn") => {}
            "core.eol" if matches!(value, "lf" | "crlf" | "native") => {}
            "core.checkstat" if matches!(value, "default" | "minimal") => {}
            "core.bare" if value == "false" => {}
            "user.name" | "user.email" => {}
            _ => {
                return Err(AcpError::Git(format!(
                    "Unsupported worktree-local setting {name}; automatic Git operation stopped."
                )));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worktree::{
        commit_worktree_if_dirty, create_session_integration_worktree, git_change, init_git_repo,
    };
    use std::fs;

    #[tokio::test]
    async fn host_commit_rejects_foreign_head_and_commondir_but_accepts_packed_refs() {
        let temp = tempfile::tempdir().unwrap();
        let dir = dunce::canonicalize(temp.path()).unwrap();
        let root = dir.join("repo");
        let other = dir.join("other");
        for path in [&root, &other] {
            fs::create_dir(path).unwrap();
            fs::write(path.join("initial"), "seed").unwrap();
            init_git_repo(path).await.unwrap();
        }
        let checkout = create_session_integration_worktree(&root, "metadata-check")
            .await
            .unwrap();
        git_change(&root, &["pack-refs", "--all", "--prune"])
            .await
            .unwrap();
        let verified = verify_managed_checkout(&root, &checkout.path)
            .await
            .unwrap();
        assert_eq!(verified.head(), checkout.base_commit_sha);
        let active = verified.git_dir().join("HEAD");
        let saved_head = fs::read(&active).unwrap();
        let root_ref = git_value(&root, &["symbolic-ref", "HEAD"]).await.unwrap();
        fs::write(&active, format!("ref: {root_ref}\n")).unwrap();
        fs::write(checkout.path.join("draft"), "preserve me").unwrap();
        assert!(
            commit_worktree_if_dirty(&checkout.path, "fixture", "unsafe")
                .await
                .is_err()
        );
        assert_eq!(
            git_value(&root, &["rev-parse", "HEAD"]).await.unwrap(),
            checkout.base_commit_sha
        );
        assert!(checkout.path.join("draft").exists());

        fs::write(&active, saved_head).unwrap();
        let foreign_head = git_value(&other, &["rev-parse", "HEAD"]).await.unwrap();
        fs::write(
            verified.git_dir().join("commondir"),
            other.join(".git").to_string_lossy().as_bytes(),
        )
        .unwrap();
        assert!(
            commit_worktree_if_dirty(&checkout.path, "fixture", "unsafe")
                .await
                .is_err()
        );
        assert_eq!(
            git_value(&other, &["rev-parse", "HEAD"]).await.unwrap(),
            foreign_head
        );
        assert!(checkout.path.join("draft").exists());
    }
}

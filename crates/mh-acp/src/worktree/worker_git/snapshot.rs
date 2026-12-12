use super::*;

pub(super) async fn public_snapshot(
    checkout: &VerifiedCheckout,
) -> Result<(Identity, tempfile::TempDir), AcpError> {
    let identity = Identity::new(checkout).await?;
    let temp = dunce::canonicalize(std::env::temp_dir())?;
    let scratch = tempfile::Builder::new()
        .prefix("public-git-snapshot-")
        .tempdir_in(temp)?;
    let git = scratch.path().join("git");
    init_repository(&identity, &git).await?;
    seed_refs(&identity, &git).await?;
    install_exclude(
        &git,
        optional_metadata(&identity.common.join("info/exclude"))?,
    )
    .await?;
    let index = index_snapshot(&identity.git_dir.join("index"))?;
    seed_index_and_merge(&identity.git_dir, &git, index.as_ref())?;
    Ok((identity, scratch))
}

pub(super) async fn materialize_snapshot(
    identity: &Identity,
    source: &Path,
    destination: &Path,
    inspect_other_branch: bool,
) -> Result<bool, AcpError> {
    // Give Git a broker-owned object view. Worker-controlled config,
    // alternates, replacements, and shallow boundaries must not affect
    // the traversal or validation of the reachable object graph.
    let stage_root = destination
        .parent()
        .ok_or_else(|| git_error("Missing snapshot stage directory."))?;
    let scratch = tempfile::Builder::new()
        .prefix("snapshot-objects-")
        .tempdir_in(stage_root)?;
    let scratch_git = scratch.path().join("git");
    init_repository(identity, &scratch_git).await?;
    let src = source.to_owned();
    let copied = scratch_git.clone();
    let requirements = identity.clone();
    let (head, managed, index, operation_roots, fetched) = blocking(move || {
        let head = off_branch::read_head(&requirements, &src)?;
        if !inspect_other_branch {
            head.require_managed(&requirements)?;
        }
        let managed = if head.is_managed(&requirements) {
            None
        } else {
            off_branch::read_branch_oid(&requirements, &src, &requirements.managed_ref)?
        };
        let index = index_snapshot(&src.join("index"))?;
        seed_index_and_merge(&src, &copied, index.as_ref())?;
        copy_object_storage(&requirements, &src.join("objects"), &copied.join("objects"))?;
        let operation_roots = operation_roots(&requirements, &src)?;
        let fetched = fetch_roots(&requirements, &src);
        if off_branch::read_head(&requirements, &src)? != head
            || (!head.is_managed(&requirements)
                && off_branch::read_branch_oid(&requirements, &src, &requirements.managed_ref)?
                    != managed)
            || index_snapshot(&src.join("index"))? != index
        {
            return Err(git_error(
                "The private Git branch or index changed during sealing.",
            ));
        }
        Ok((head, managed, index, operation_roots, fetched))
    })
    .await?;
    let mut roots = indexed_roots(identity, &scratch_git, &head.oid).await?;
    roots.push_str(&operation_roots);
    if let Some(oid) = &managed {
        roots.push_str(oid);
        roots.push('\n');
    }
    let pack = scratch.path().join("reachable.pack");
    pack_accepted_objects(identity, &scratch_git, &pack, &roots).await?;
    index_pack(
        view_command(
            identity,
            destination,
            &["index-pack", "--stdin", "--strict"],
        ),
        &pack,
    )
    .await?;

    let copied = scratch_git.clone();
    let dest = destination.to_owned();
    let index_modified = blocking(move || {
        seed_index_and_merge(&copied, &dest, index.as_ref())?;
        Ok(index.map(|index| index.modified))
    })
    .await?;
    if let Some(oid) = &managed {
        text(view_command(
            identity,
            destination,
            &["update-ref", &identity.managed_ref, oid],
        ))
        .await?;
    }
    off_branch::set_snapshot_head(identity, destination, &head).await?;
    if let Some(modified) = index_modified {
        text(view_command(
            identity,
            destination,
            &["update-index", "--no-split-index"],
        ))
        .await?;
        // Expanding a split index can rewrite it during materialization.
        let index = destination.join("index");
        blocking(move || Ok(scoped_file::open_write(&index)?.set_modified(modified)?)).await?;
    }
    if fetched.is_empty() {
        return Ok(false);
    }
    let objects = checked_output(
        git_command_with_stdin(
            view_command(
                identity,
                destination,
                &["cat-file", "--batch-check=%(objectname)"],
            ),
            fetched.as_bytes(),
        )
        .await?,
    )?;
    Ok(objects
        .split(|byte| *byte == b'\n')
        .any(|line| line.ends_with(b" missing")))
}

fn copy_object_storage(identity: &Identity, source: &Path, dest: &Path) -> Result<(), AcpError> {
    for name in scoped_file::read_dir_names(source)? {
        let Some(dir) = name.to_str() else { continue };
        if dir == "pack" {
            for name in scoped_file::read_dir_names(&source.join(dir))? {
                let Some(name) = name.to_str() else { continue };
                if let Some((hash, extension)) = name
                    .strip_prefix("pack-")
                    .and_then(|name| name.rsplit_once('.'))
                    && identity.is_oid(hash)
                    && matches!(extension, "pack" | "idx")
                {
                    copy_file(&source.join(dir).join(name), &dest.join(dir).join(name))?;
                }
            }
        } else if dir.len() == 2 && dir.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            for name in scoped_file::read_dir_names(&source.join(dir))? {
                if let Some(name) = name.to_str()
                    && identity.is_oid(&format!("{dir}{name}"))
                {
                    copy_file(&source.join(dir).join(name), &dest.join(dir).join(name))?;
                }
            }
        }
    }
    Ok(())
}

pub(super) fn operation_roots(identity: &Identity, source: &Path) -> Result<String, AcpError> {
    let mut roots = String::new();
    if !retained::operation_pending(source)? {
        return Ok(roots);
    }
    for marker in [
        "MERGE_HEAD",
        "ORIG_HEAD",
        "AUTO_MERGE",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
    ] {
        if let Some(bytes) = optional_metadata(&source.join(marker))? {
            for oid in std::str::from_utf8(&bytes)
                .map_err(io::Error::other)?
                .lines()
            {
                if identity.is_oid(oid) {
                    roots.push_str(oid);
                    roots.push('\n');
                }
            }
        }
    }
    Ok(roots)
}

fn fetch_roots(identity: &Identity, source: &Path) -> String {
    // FETCH_HEAD only supplies a diagnostic. A missing or unreadable file
    // cannot keep valid checkout work from publishing.
    let bytes = optional_metadata(&source.join("FETCH_HEAD"))
        .ok()
        .flatten()
        .unwrap_or_default();
    String::from_utf8_lossy(&bytes)
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .map(|(oid, _)| oid)
        .filter(|oid| identity.is_oid(oid))
        .map(|oid| format!("{oid}\n"))
        .collect()
}

pub(super) async fn indexed_roots(
    identity: &Identity,
    git: &Path,
    head: &str,
) -> Result<String, AcpError> {
    let staged = checked_output(
        view_command(identity, git, &["ls-files", "--stage", "-z"])
            .output()
            .await?,
    )?;
    publication_roots(identity, head, &staged)
}

fn copy_file(source: &Path, dest: &Path) -> io::Result<()> {
    let mut source = scoped_file::open_read(source)?;
    let mut dest = scoped_file::create_new(dest)?;
    io::copy(&mut source, &mut dest)?;
    Ok(())
}

pub(super) fn publication_roots(
    identity: &Identity,
    candidate: &str,
    staged: &[u8],
) -> Result<String, AcpError> {
    if !identity.is_oid(candidate) {
        return Err(git_error("Invalid worker commit."));
    }
    let mut roots = std::collections::BTreeSet::from([candidate]);
    for entry in staged
        .split(|byte| *byte == 0)
        .filter(|entry| !entry.is_empty())
    {
        let start = entry
            .split(|byte| *byte == b'\t')
            .next()
            .ok_or_else(|| git_error("Invalid staged Git object."))?;
        let header = std::str::from_utf8(start).map_err(io::Error::other)?;
        let mut parts = header.split(' ');
        let mode = parts
            .next()
            .ok_or_else(|| git_error("Invalid staged Git file mode."))?;
        let oid = parts
            .next()
            .filter(|oid| identity.is_oid(oid))
            .ok_or_else(|| git_error("Invalid staged Git object."))?;
        if mode != "160000" {
            roots.insert(oid);
        }
    }
    Ok(roots.into_iter().map(|oid| format!("{oid}\n")).collect())
}

pub(super) async fn pack_accepted_objects(
    identity: &Identity,
    git_dir: &Path,
    pack: &Path,
    roots: &str,
) -> Result<(), AcpError> {
    pack_objects(identity, git_dir, pack, roots, true).await
}

pub(super) async fn pack_objects(
    identity: &Identity,
    git_dir: &Path,
    pack: &Path,
    roots: &str,
    local: bool,
) -> Result<(), AcpError> {
    use tokio::io::AsyncWriteExt;
    let path = pack.to_path_buf();
    let file = blocking(move || Ok(scoped_file::create_new(&path)?)).await?;
    let mut command = view_command(identity, git_dir, &["pack-objects", "--stdout", "--revs"]);
    if local {
        command.arg("--local");
    }
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::from(file))
        .stderr(Stdio::piped());
    let mut child = command.spawn()?;
    let _tree = crate::platform::ProcessTreeGuard::attach(&child);
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| git_error("Git did not open its pack input."))?;
    let (output, ()) = tokio::try_join!(child.wait_with_output(), async move {
        stdin.write_all(roots.as_bytes()).await?;
        stdin.shutdown().await
    })?;
    checked_output(output)?;
    Ok(())
}

pub(super) async fn index_pack(mut command: Command, pack: &Path) -> Result<String, AcpError> {
    let path = pack.to_path_buf();
    let file = blocking(move || Ok(scoped_file::open_read(&path)?)).await?;
    command.stdin(Stdio::from(file));
    text(command).await
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::worktree::{
        create_session_integration_worktree, init_git_repo, verify_managed_checkout,
    };

    pub(in crate::worktree::worker_git) async fn shallow_fetch_unrelated(
        stage: &WorkerGitStage,
        root: &Path,
    ) -> String {
        let repo = root.join("unrelated");
        std::fs::create_dir(&repo).unwrap();
        init_git_repo(&repo).await.unwrap();
        let git = |args: &[&str]| {
            let mut command = trusted_git();
            command
                .current_dir(&repo)
                .args(["-c", "user.name=Fixture", "-c", "user.email=fixture@local"])
                .args(args);
            command
        };
        text(git(&["branch", "side"])).await.unwrap();
        text(git(&["commit", "--allow-empty", "-m", "First parent"]))
            .await
            .unwrap();
        text(git(&["checkout", "side"])).await.unwrap();
        text(git(&["commit", "--allow-empty", "-m", "Second parent"]))
            .await
            .unwrap();
        text(git(&["merge", "--no-ff", "-m", "Unrelated merge", "@{-1}"]))
            .await
            .unwrap();
        let foreign = text(git(&["rev-parse", "HEAD"])).await.unwrap();
        text(view_command(
            &stage.identity,
            &stage.root.join("private"),
            &[
                "-c",
                "fetch.unpackLimit=1",
                "fetch",
                "--depth=1",
                repo.to_str().unwrap(),
                "HEAD",
            ],
        ))
        .await
        .unwrap();
        assert!(stage.root.join("private/shallow").is_file());
        foreign
    }

    #[tokio::test]
    async fn shallow_project_can_seal_a_private_commit() {
        let fixture = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(fixture.path()).unwrap();
        let source = root.join("source");
        std::fs::create_dir(&source).unwrap();
        init_git_repo(&source).await.unwrap();
        let mut commit = trusted_git();
        commit.current_dir(&source).args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=t@local",
            "commit",
            "--allow-empty",
            "-m",
            "shallow tip",
        ]);
        text(commit).await.unwrap();
        let project = root.join("shallow");
        let mut clone = trusted_git();
        clone
            .args(["clone", "--no-local", "--depth=1"])
            .arg(&source)
            .arg(&project);
        text(clone).await.unwrap();
        let checkout = create_session_integration_worktree(&project, "shallow")
            .await
            .unwrap();
        let verified = verify_managed_checkout(&project, &checkout.path)
            .await
            .unwrap();
        assert!(verified.common_dir().join("shallow").is_file());
        let stage = WorkerGitStage::prepare(&verified, &root.join("data"), "turn_shallow", None)
            .await
            .unwrap();
        std::fs::write(checkout.path.join("note"), "edited").unwrap();
        let sealed = stage.seal().await.unwrap();
        sealed
            .checkpoint_if_dirty("codex", "Update note")
            .await
            .unwrap();
        sealed
            .prepare_publication(&verified)
            .await
            .unwrap()
            .publish(&verified)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn ignores_stale_orig_head_from_an_unrelated_shallow_reset() {
        let fixture = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(fixture.path()).unwrap();
        let repo = root.join("repo");
        std::fs::create_dir(&repo).unwrap();
        init_git_repo(&repo).await.unwrap();
        let checkout = create_session_integration_worktree(&repo, "stale-marker")
            .await
            .unwrap();
        let verified = verify_managed_checkout(&repo, &checkout.path)
            .await
            .unwrap();
        let stage = WorkerGitStage::prepare(&verified, &root.join("data"), "turn_reset", None)
            .await
            .unwrap();
        let unrelated = shallow_fetch_unrelated(&stage, &root).await;
        let private = stage.root.join("private");
        for target in ["FETCH_HEAD", "@{1}"] {
            text(view_command(
                &stage.identity,
                &private,
                &["reset", "--hard", target],
            ))
            .await
            .unwrap();
        }
        assert_eq!(
            text(view_command(
                &stage.identity,
                &private,
                &["rev-parse", "ORIG_HEAD"]
            ))
            .await
            .unwrap(),
            unrelated
        );
        assert_eq!(
            worker_head(&stage.identity, &private).unwrap(),
            verified.head()
        );
        let sealed = stage.seal().await.unwrap();
        assert!(sealed.ignored_fetched_history());
        sealed
            .prepare_publication(&verified)
            .await
            .unwrap()
            .publish(&verified)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn publishes_worker_commit_and_index_after_unrelated_shallow_fetch() {
        let fixture = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(fixture.path()).unwrap();
        let project = root.join("project");
        std::fs::create_dir(&project).unwrap();
        init_git_repo(&project).await.unwrap();
        let checkout = create_session_integration_worktree(&project, "shallow-fetch")
            .await
            .unwrap();
        let verified = verify_managed_checkout(&project, &checkout.path)
            .await
            .unwrap();
        let stage = WorkerGitStage::prepare(&verified, &root.join("data"), "turn_shallow", None)
            .await
            .unwrap();
        let foreign = shallow_fetch_unrelated(&stage, &root).await;
        let git_dir = stage.root.join("private");
        std::fs::write(checkout.path.join("committed"), "worker commit").unwrap();
        text(view_command(
            &stage.identity,
            &git_dir,
            &["add", "committed"],
        ))
        .await
        .unwrap();
        text(view_command(
            &stage.identity,
            &git_dir,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@local",
                "commit",
                "-m",
                "Worker commit",
            ],
        ))
        .await
        .unwrap();
        std::fs::write(checkout.path.join("staged"), "worker index").unwrap();
        text(view_command(&stage.identity, &git_dir, &["add", "staged"]))
            .await
            .unwrap();
        let sealed = stage.seal().await.unwrap();
        assert!(sealed.ignored_fetched_history());
        let publication = sealed.prepare_publication(&verified).await.unwrap();
        let commit = publication.candidate().to_owned();
        publication.publish(&verified).await.unwrap();
        assert_eq!(
            text(common_command(
                &stage.identity,
                &["show", &format!("{commit}:committed")]
            ))
            .await
            .unwrap(),
            "worker commit"
        );
        assert_eq!(
            text(crate::worktree::workspace_git(
                &checkout.path,
                &["show", ":staged"]
            ))
            .await
            .unwrap(),
            "worker index"
        );
        assert!(
            !common_command(&stage.identity, &["cat-file", "-e", &foreign])
                .status()
                .await
                .unwrap()
                .success()
        );
    }
}

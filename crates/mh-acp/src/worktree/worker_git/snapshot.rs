use super::*;

pub(super) async fn materialize_snapshot(
    identity: &Identity,
    source: &Path,
    destination: &Path,
    inspect_other_branch: bool,
) -> Result<(), AcpError> {
    let src = source.to_owned();
    let dest = destination.to_owned();
    let requirements = identity.clone();
    let (head, packs, index_modified) = blocking(move || {
        let head = off_branch::read_head(&requirements, &src)?;
        if !inspect_other_branch {
            head.require_managed(&requirements)?;
        }
        let index = index_snapshot(&src.join("index"))?;
        seed_index_and_merge(&src, &dest, index.as_ref())?;
        let packs = snapshot_objects(&requirements, &src, &dest)?;
        if off_branch::read_head(&requirements, &src)? != head
            || index_snapshot(&src.join("index"))? != index
        {
            return Err(git_error(
                "The private Git branch or index changed during sealing.",
            ));
        }
        Ok((head, packs, index.map(|index| index.modified)))
    })
    .await?;
    for pack in packs {
        index_pack(
            view_command(
                identity,
                destination,
                &["index-pack", "--stdin", "--strict", "--fix-thin"],
            ),
            &pack,
        )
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
    Ok(())
}

fn snapshot_objects(
    identity: &Identity,
    source: &Path,
    destination: &Path,
) -> Result<Vec<PathBuf>, AcpError> {
    let source = source.join("objects");
    let objects = destination.join("objects");
    let mut packs = Vec::new();
    for name in scoped_file::read_dir_names(&source)? {
        let Some(dir) = name.to_str() else { continue };
        if dir == "pack" {
            for pack in scoped_file::read_dir_names(&source.join(dir))? {
                if let Some(hash) = pack
                    .to_str()
                    .and_then(|name| name.strip_prefix("pack-"))
                    .and_then(|name| name.strip_suffix(".pack"))
                    && identity.is_oid(hash)
                {
                    let saved = destination.join("incoming").join(&pack);
                    copy_file(&source.join(dir).join(&pack), &saved)?;
                    packs.push(saved);
                }
            }
        } else if dir.len() == 2 && dir.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            for name in scoped_file::read_dir_names(&source.join(dir))? {
                if let Some(name) = name.to_str()
                    && identity.is_oid(&format!("{dir}{name}"))
                {
                    copy_file(&source.join(dir).join(name), &objects.join(dir).join(name))?;
                }
            }
        }
    }
    Ok(packs)
}

fn copy_file(source: &Path, dest: &Path) -> io::Result<()> {
    let mut source = scoped_file::open_read(source)?;
    let mut dest = scoped_file::create_new(dest)?;
    io::copy(&mut source, &mut dest)?;
    dest.sync_all()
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

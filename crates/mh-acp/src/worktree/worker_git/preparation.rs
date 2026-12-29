use super::*;

impl SealedWorkerGit {
    pub async fn prepare_publication(
        self,
        verified: &VerifiedCheckout,
    ) -> Result<PreparedWorkerGitPublication, AcpError> {
        self.prepare_with_cleanup(verified, None).await
    }

    pub(super) async fn prepare_with_cleanup(
        self,
        verified: &VerifiedCheckout,
        checkpoint_cleanup: Option<checkpoint::CheckpointCleanup>,
    ) -> Result<PreparedWorkerGitPublication, AcpError> {
        check_public_base(&self.stage.identity, verified)?;
        let identity = &self.stage.identity;
        worker_head(identity, &self.git_dir)?;
        let candidate = text(view_command(
            identity,
            &self.git_dir,
            &["rev-parse", "--verify", "HEAD^{commit}"],
        ))
        .await?;
        let index = self.git_dir.join("index");
        let index = blocking(move || Ok(optional_metadata(&index)?)).await?;
        if candidate == identity.base && index == self.stage.original_index {
            self.record_publication(&candidate, None).await?;
            return Ok(PreparedWorkerGitPublication {
                sealed: self,
                candidate,
                index: None,
                pack: None,
                validation: None,
                unaccepted_pin: UnacceptedPackPin(None),
                checkpoint_cleanup,
            });
        }
        if !self.contains_commit(&identity.base).await? {
            return Err(git_error(
                "The worker commit does not descend from the public checkout tip.",
            ));
        }
        let roots = indexed_roots(identity, &self.git_dir, &candidate).await?;
        let pack = self
            .stage
            .root
            .join(format!("publish-{}.pack", uuid::Uuid::new_v4().simple()));
        pack_accepted_objects(identity, &self.git_dir, &pack, &roots).await?;
        let pack_path = pack.clone();
        let empty_length = if identity.object_format == "sha256" {
            44
        } else {
            32
        };
        let has_objects = blocking(move || {
            Ok(scoped_file::open_read(&pack_path)?.metadata()?.len() > empty_length)
        })
        .await?;
        let validated = self.stage.root.join(format!(
            "validate-{}",
            &uuid::Uuid::new_v4().simple().to_string()[..16]
        ));
        init_repository(identity, &validated).await?;
        let pack_id = if has_objects {
            let output = index_pack(
                view_command(identity, &validated, &["index-pack", "--stdin", "--strict"]),
                &pack,
            )
            .await?;
            Some(indexed_pack_id(identity, &output)?.to_owned())
        } else {
            None
        };
        let found = checked_output(
            git_command_with_stdin(
                view_command(
                    identity,
                    &validated,
                    &["cat-file", "--batch-check=%(objecttype)"],
                ),
                roots.as_bytes(),
            )
            .await?,
        )?;
        let found = std::str::from_utf8(&found).map_err(io::Error::other)?;
        if found.lines().count() != roots.lines().count()
            || !found
                .lines()
                .all(|kind| matches!(kind, "blob" | "tree" | "commit" | "tag"))
        {
            return Err(git_error(
                "The verified Git pack does not contain every accepted object.",
            ));
        }
        checked_output(
            view_command(
                identity,
                &validated,
                &["rev-list", "--objects", "--missing=error", &candidate],
            )
            .stdout(Stdio::null())
            .output()
            .await?,
        )?;
        self.record_publication(&candidate, pack_id.clone()).await?;
        // A checkpoint guard releases its own pin before removing the stage.
        // A second release on the blocking pool can race that directory removal.
        // Choose one owner before index-pack, including on early return.
        let unaccepted_pin = UnacceptedPackPin(
            (checkpoint_cleanup.is_none() && pack_id.is_some()).then(|| self.stage.root.clone()),
        );
        if let Some(pack_id) = pack_id {
            let marker = format!("--keep={}", keep_marker(&self.stage.root)?);
            let output = index_pack(
                common_command(identity, &["index-pack", "--stdin", "--strict", &marker]),
                &pack,
            )
            .await?;
            if indexed_pack_id(identity, &output)? != pack_id {
                return Err(git_error("The published Git pack identity changed."));
            }
        }
        Ok(PreparedWorkerGitPublication {
            sealed: self,
            candidate,
            index,
            pack: Some(pack),
            validation: Some(validated),
            unaccepted_pin,
            checkpoint_cleanup,
        })
    }

    async fn record_publication(
        &self,
        candidate: &str,
        pack_id: Option<String>,
    ) -> Result<(), AcpError> {
        self.retain_for_resume().await?;
        let sealed = self
            .git_dir
            .file_name()
            .and_then(OsStr::to_str)
            .ok_or_else(|| git_error("Invalid sealed Git stage name."))?
            .to_owned();
        let journal = PublicationJournal {
            candidate: candidate.to_owned(),
            sealed,
            pack_id,
        };
        let path = self.stage.root.join("publication.json");
        blocking(move || Ok(scoped_file::replace(&path, &serde_json::to_vec(&journal)?)?)).await
    }
}

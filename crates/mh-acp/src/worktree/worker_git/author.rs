use super::*;

#[derive(Serialize, Deserialize)]
pub(super) struct GitAuthor {
    name: String,
    email: String,
}

impl GitAuthor {
    pub(super) async fn resolve(
        identity: &Identity,
        handle: &str,
        use_user: bool,
    ) -> Result<Self, AcpError> {
        valid_id(handle)?;
        let mut author = Self {
            name: format!("{handle} (Meta-Harness)"),
            email: format!("{handle}@meta-harness.local"),
        };
        if use_user {
            let mut command = common_command(identity, &["var", "GIT_AUTHOR_IDENT"]);
            // Explicit project opt-in enables the user's ordinary Git configuration.
            command
                .env_remove("GIT_CONFIG_GLOBAL")
                .env_remove("GIT_CONFIG_NOSYSTEM");
            let value = text(command).await?;
            let (name, rest) = value
                .rsplit_once(" <")
                .ok_or_else(|| git_error("The project Git author identity is invalid."))?;
            let (email, _) = rest
                .split_once("> ")
                .ok_or_else(|| git_error("The project Git author identity is invalid."))?;
            if name.is_empty() || email.is_empty() {
                return Err(git_error(
                    "Configure a Git user name and email for this project.",
                ));
            }
            author = Self {
                name: name.to_owned(),
                email: email.to_owned(),
            };
        }
        Ok(author)
    }

    pub(super) fn apply(&self, command: &mut Command) {
        command
            .env("GIT_AUTHOR_NAME", &self.name)
            .env("GIT_AUTHOR_EMAIL", &self.email);
    }

    pub(super) fn recorded(stage: &Path) -> Result<Option<Self>, AcpError> {
        optional_metadata(&stage.join("author.json"))?
            .map(|bytes| serde_json::from_slice(&bytes).map_err(Into::into))
            .transpose()
    }
}

impl WorkerGitStage {
    pub async fn configure_author(&self, handle: &str, use_user: bool) -> Result<(), AcpError> {
        let author = GitAuthor::resolve(&self.identity, handle, use_user).await?;
        let git = self.root.join("private");
        for (key, value) in [("user.name", &author.name), ("user.email", &author.email)] {
            text(view_command(
                &self.identity,
                &git,
                &["config", "--local", key, value],
            ))
            .await?;
        }
        for identity in ["GIT_AUTHOR_IDENT", "GIT_COMMITTER_IDENT"] {
            text(view_command(&self.identity, &git, &["var", identity])).await?;
        }
        let marker = self.root.join("author.json");
        blocking(move || {
            Ok(scoped_file::replace(
                &marker,
                &serde_json::to_vec(&author)?,
            )?)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worktree::{
        create_session_integration_worktree, init_git_repo, verify_managed_checkout,
    };

    #[tokio::test]
    async fn configures_agent_and_project_authors_for_private_commits_and_checkpoints() {
        let fixture = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(fixture.path()).unwrap();
        let repo = root.join("repo");
        std::fs::create_dir(&repo).unwrap();
        init_git_repo(&repo).await.unwrap();
        let workspace = create_session_integration_worktree(&repo, "author")
            .await
            .unwrap();
        let verified = verify_managed_checkout(&repo, &workspace.path)
            .await
            .unwrap();
        let stage = WorkerGitStage::prepare(&verified, &root.join("data"), "turn_author", None)
            .await
            .unwrap();
        let private = stage.root.join("private");
        stage.configure_author("codex", false).await.unwrap();
        let author = text(view_command(
            &stage.identity,
            &private,
            &["var", "GIT_AUTHOR_IDENT"],
        ))
        .await
        .unwrap();
        assert!(author.starts_with("codex (Meta-Harness) <codex@meta-harness.local>"));

        for (key, value) in [
            ("user.name", "Project Owner"),
            ("user.email", "owner@example.test"),
        ] {
            text(common_command(
                &stage.identity,
                &["config", "--local", key, value],
            ))
            .await
            .unwrap();
        }
        stage.configure_author("codex", true).await.unwrap();
        std::fs::write(workspace.path.join("draft"), "content").unwrap();
        let sealed = stage.seal().await.unwrap();
        sealed
            .checkpoint_if_dirty("codex", "Save draft")
            .await
            .unwrap();
        assert_eq!(
            text(view_command(
                &stage.identity,
                &sealed.git_dir,
                &["show", "-s", "--format=%an <%ae> | %cn", "HEAD"]
            ))
            .await
            .unwrap(),
            "Project Owner <owner@example.test> | Meta-Harness",
        );
    }
}

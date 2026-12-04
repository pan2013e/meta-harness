//! Private Git metadata and object staging for Linux container workers.
use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Output, Stdio},
};

use mh_core::scoped_file;
use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::AcpError;

use super::{VerifiedCheckout, git_command_with_stdin, turn_commit_message};

type GitEnvironment = Vec<(OsString, OsString)>;

const MAX_METADATA: u64 = 32 * 1024 * 1024;
const MERGE_FILES: &[&str] = &[
    "MERGE_HEAD",
    "MERGE_MODE",
    "MERGE_MSG",
    "ORIG_HEAD",
    "AUTO_MERGE",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerGitPolicy {
    git_dir: PathBuf,
    worktree: PathBuf,
    shared_objects: PathBuf,
    #[serde(default)]
    previous_stages: Vec<PathBuf>,
}

#[cfg(target_os = "linux")]
impl WorkerGitPolicy {
    pub(crate) fn git_dir(&self) -> &Path {
        &self.git_dir
    }

    pub(crate) fn environment(&self) -> GitEnvironment {
        git_environment(&self.git_dir, &self.worktree, &self.shared_objects)
    }

    pub(crate) fn stage_roots(&self) -> impl Iterator<Item = PathBuf> + '_ {
        self.git_dir
            .parent()
            .map(Path::to_owned)
            .into_iter()
            .chain(self.previous_stages.iter().cloned())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Identity {
    checkout: PathBuf,
    git_dir: PathBuf,
    common: PathBuf,
    managed_ref: String,
    base: String,
    object_format: String,
}

impl Identity {
    async fn new(verified: &VerifiedCheckout) -> Result<Self, AcpError> {
        verified.require_managed_head()?;
        let mut identity = Self {
            checkout: verified.checkout().to_owned(),
            git_dir: verified.git_dir().to_owned(),
            common: verified.common_dir().to_owned(),
            managed_ref: verified.managed_ref().into(),
            base: verified.head().into(),
            object_format: String::new(),
        };
        identity.object_format = text(common_command(
            &identity,
            &["rev-parse", "--show-object-format"],
        ))
        .await?;
        if !matches!(identity.object_format.as_str(), "sha1" | "sha256")
            || !identity.is_oid(&identity.base)
        {
            return Err(git_error(
                "The worker checkout has an invalid Git object format or HEAD.",
            ));
        }
        Ok(identity)
    }

    fn is_oid(&self, oid: &str) -> bool {
        let length = if self.object_format == "sha256" {
            64
        } else {
            40
        };
        oid.len() == length && oid.bytes().all(|byte| byte.is_ascii_hexdigit())
    }

    fn matches_checkout(&self, verified: &VerifiedCheckout) -> bool {
        self.checkout == verified.checkout()
            && self.git_dir == verified.git_dir()
            && self.common == verified.common_dir()
            && self.managed_ref == verified.managed_ref()
    }

    fn git_environment(&self, git_dir: &Path) -> GitEnvironment {
        git_environment(git_dir, &self.checkout, &self.common.join("objects"))
    }
}

pub struct WorkerGitStage {
    root: PathBuf,
    identity: Identity,
    original_index: Option<Vec<u8>>,
    previous_stages: Vec<PathBuf>,
}

pub struct SealedWorkerGit {
    stage: WorkerGitStage,
    git_dir: PathBuf,
    environment: GitEnvironment,
}

pub struct PreparedWorkerGitPublication {
    sealed: SealedWorkerGit,
    candidate: String,
    index: Option<Vec<u8>>,
    pack: PathBuf,
    validation: PathBuf,
    unaccepted_pin: UnacceptedPackPin,
}

struct UnacceptedPackPin(Option<PathBuf>);

impl Drop for UnacceptedPackPin {
    fn drop(&mut self) {
        let Some(root) = self.0.take() else { return };
        let release = move || {
            if let Err(error) = release_journal_keep(&root) {
                tracing::warn!(%error, "Could not release an unpublished Git pack pin");
            }
        };
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn_blocking(release);
        } else {
            release();
        }
    }
}

#[derive(Serialize, Deserialize)]
struct PublicationJournal {
    candidate: String,
    sealed: String,
    pack_id: Option<String>,
}

impl WorkerGitStage {
    pub async fn prepare(
        verified: &VerifiedCheckout,
        data_dir: &Path,
        turn_id: &str,
        resume_from: Option<&str>,
    ) -> Result<Self, AcpError> {
        Self::prepare_with_github_origin(verified, data_dir, turn_id, resume_from, false).await
    }

    pub async fn prepare_with_github_origin(
        verified: &VerifiedCheckout,
        data_dir: &Path,
        turn_id: &str,
        resume_from: Option<&str>,
        github_enabled: bool,
    ) -> Result<Self, AcpError> {
        let identity = Identity::new(verified).await?;
        let parent = checkout_stage_root(verified, data_dir)?;
        let root = parent.join(valid_id(turn_id)?);
        let resume = resume_from
            .map(valid_id)
            .transpose()?
            .map(|id| parent.join(id));
        let stage_identity = identity.clone();
        let stage_root = root.clone();
        let (original_index, resume, previous_stages) = blocking(move || {
            scoped_file::create_dir_all(&parent)?;
            let mut previous_stages = Vec::new();
            let previous = if let Some(path) = resume {
                let bytes = required_metadata(&path.join("identity.json"))?;
                let previous: Identity = serde_json::from_slice(&bytes)?;
                if !same_checkout(&previous, &stage_identity) {
                    return Err(git_error(
                        "The retained Git stage belongs to a different checkout.",
                    ));
                }
                previous_stages = prior_stage_paths(&path, &stage_identity)?;
                previous_stages.push(path.clone());
                if reconcile_partial_publication(&path, &previous, &stage_identity)? {
                    None
                } else if previous != stage_identity {
                    return Err(git_error(
                        "The retained Git stage has a different public base.",
                    ));
                } else {
                    let retained = optional_metadata(&path.join("retained"))?;
                    let git_dir = match retained {
                        Some(name) => {
                            let name = std::str::from_utf8(&name).map_err(io::Error::other)?;
                            let name = valid_id(name)?;
                            if !name.starts_with("sealed-") {
                                return Err(git_error("Invalid retained Git view."));
                            }
                            path.join(name)
                        }
                        None => path.join("private"),
                    };
                    Some(git_dir)
                }
            } else {
                None
            };
            scoped_file::create_dir(&stage_root)?;
            let original = optional_metadata(&stage_identity.git_dir.join("index"))?;
            scoped_file::replace(
                &stage_root.join("identity.json"),
                &serde_json::to_vec(&stage_identity)?,
            )?;
            if let Some(index) = &original {
                scoped_file::replace(&stage_root.join("original-index"), index)?;
            }
            let names = previous_stages
                .iter()
                .map(|path| {
                    path.file_name()
                        .and_then(OsStr::to_str)
                        .ok_or_else(|| git_error("Invalid prior Git stage directory."))
                })
                .collect::<Result<Vec<_>, _>>()?;
            scoped_file::replace(
                &stage_root.join("lineage.json"),
                &serde_json::to_vec(&names)?,
            )?;
            Ok((original, previous, previous_stages))
        })
        .await?;
        let stage = Self {
            root,
            identity,
            original_index,
            previous_stages,
        };
        let directory = stage.root.join("private");
        init_repository(&stage.identity, &directory).await?;
        seed_refs(&stage.identity, &directory).await?;
        if let Some(resume) = resume {
            materialize_snapshot(&stage.identity, &resume, &directory).await?;
        } else {
            let source = stage.identity.git_dir.clone();
            let destination = directory.clone();
            let initial = stage.original_index.clone();
            blocking(move || seed_index_and_merge(&source, &destination, initial.as_deref()))
                .await?;
        }
        // Keep the live worker's repository-specific identity without inheriting
        // its hooks, includes, alternates configuration, or index settings.
        for key in ["user.name", "user.email"] {
            let outcome = common_command(
                &stage.identity,
                &["config", "--local", "--no-includes", "--get", key],
            )
            .output()
            .await?;
            if outcome.status.success() {
                let value = String::from_utf8(outcome.stdout).map_err(io::Error::other)?;
                checked_output(
                    view_command(
                        &stage.identity,
                        &directory,
                        &[
                            "config",
                            "--local",
                            key,
                            value.trim_end_matches(['\r', '\n']),
                        ],
                    )
                    .output()
                    .await?,
                )?;
            } else if outcome.status.code() != Some(1) {
                checked_output(outcome)?;
            }
        }
        if github_enabled {
            seed_github_origin(&stage.identity, &directory).await?;
        }
        Ok(stage)
    }

    pub fn launch_policy(&self) -> WorkerGitPolicy {
        WorkerGitPolicy {
            git_dir: self.root.join("private"),
            worktree: self.identity.checkout.clone(),
            shared_objects: self.identity.common.join("objects"),
            previous_stages: self.previous_stages.clone(),
        }
    }

    pub fn retained_location(data_dir: &Path, turn_id: &str) -> Result<PathBuf, AcpError> {
        let root = mh_core::normalize_for_create(data_dir)?.join("worker-git");
        let id = valid_id(turn_id)?;
        for name in scoped_file::read_dir_names(&root)? {
            let stage = root.join(name).join(id);
            if optional_metadata(&stage.join("identity.json"))?.is_some() {
                return Ok(stage);
            }
        }
        Err(git_error("No retained Git stage matches this turn."))
    }

    pub async fn seal(&self) -> Result<SealedWorkerGit, AcpError> {
        let git_dir = self
            .root
            .join(format!("sealed-{}", uuid::Uuid::new_v4().simple()));
        init_repository(&self.identity, &git_dir).await?;
        seed_refs(&self.identity, &git_dir).await?;
        materialize_snapshot(&self.identity, &self.root.join("private"), &git_dir).await?;
        let environment = self.identity.git_environment(&git_dir);
        Ok(SealedWorkerGit {
            stage: Self {
                root: self.root.clone(),
                identity: self.identity.clone(),
                original_index: self.original_index.clone(),
                previous_stages: self.previous_stages.clone(),
            },
            git_dir,
            environment,
        })
    }
}

impl SealedWorkerGit {
    pub fn git_environment(&self) -> &[(OsString, OsString)] {
        &self.environment
    }

    pub async fn contains_commit(&self, expected: &str) -> Result<bool, AcpError> {
        if !self.stage.identity.is_oid(expected) {
            return Err(git_error("Invalid expected Git commit."));
        }
        let output = view_command(
            &self.stage.identity,
            &self.git_dir,
            &["merge-base", "--is-ancestor", expected, "HEAD"],
        )
        .output()
        .await?;
        if output.status.code() == Some(1) {
            return Ok(false);
        }
        checked_output(output)?;
        Ok(true)
    }

    pub async fn has_unfinished_merge(&self) -> Result<bool, AcpError> {
        let merge_head = self.git_dir.join("MERGE_HEAD");
        blocking(move || Ok(optional_metadata(&merge_head)?.is_some())).await
    }

    pub async fn checkpoint_if_dirty(&self, handle: &str, brief: &str) -> Result<(), AcpError> {
        let identity = &self.stage.identity;
        text(view_command(identity, &self.git_dir, &["add", "-A"])).await?;
        let diff = view_command(identity, &self.git_dir, &["diff", "--cached", "--quiet"])
            .output()
            .await?;
        if diff.status.success() {
            return Ok(());
        }
        if diff.status.code() != Some(1) {
            checked_output(diff)?;
        }
        let summary = turn_commit_message(handle, brief);
        let mut commit = view_command(
            identity,
            &self.git_dir,
            &["-c", "commit.gpgSign=false", "commit", "-m", &summary],
        );
        for key in ["GIT_AUTHOR_NAME", "GIT_COMMITTER_NAME"] {
            commit.env(key, "Meta-Harness");
        }
        for key in ["GIT_AUTHOR_EMAIL", "GIT_COMMITTER_EMAIL"] {
            commit.env(key, "meta-harness@localhost");
        }
        text(commit).await?;
        Ok(())
    }

    pub async fn retain_for_resume(&self) -> Result<(), AcpError> {
        let name = self
            .git_dir
            .file_name()
            .and_then(OsStr::to_str)
            .ok_or_else(|| git_error("Invalid sealed Git stage name."))?
            .to_owned();
        let marker = self.stage.root.join("retained");
        blocking(move || Ok(scoped_file::replace(&marker, name.as_bytes())?)).await
    }

    pub async fn prepare_publication(
        self,
        verified: &VerifiedCheckout,
    ) -> Result<PreparedWorkerGitPublication, AcpError> {
        check_public_base(&self.stage.identity, verified)?;
        let identity = &self.stage.identity;
        let candidate = text(view_command(
            identity,
            &self.git_dir,
            &["rev-parse", "--verify", "HEAD^{commit}"],
        ))
        .await?;
        if !self.contains_commit(&identity.base).await? {
            return Err(git_error(
                "The worker commit does not descend from the public checkout tip.",
            ));
        }
        let index = self.git_dir.join("index");
        let index = blocking(move || Ok(optional_metadata(&index)?)).await?;
        let staged = checked_output(
            view_command(identity, &self.git_dir, &["ls-files", "--stage", "-z"])
                .output()
                .await?,
        )?;
        let roots = publication_roots(identity, &candidate, &staged)?;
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
        let validated = self
            .stage
            .root
            .join(format!("validate-{}", uuid::Uuid::new_v4().simple()));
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
        self.retain_for_resume().await?;
        let sealed = self
            .git_dir
            .file_name()
            .and_then(OsStr::to_str)
            .ok_or_else(|| git_error("Invalid sealed Git stage name."))?
            .to_owned();
        let journal = PublicationJournal {
            candidate: candidate.clone(),
            sealed,
            pack_id: pack_id.clone(),
        };
        let path = self.stage.root.join("publication.json");
        blocking(move || Ok(scoped_file::replace(&path, &serde_json::to_vec(&journal)?)?)).await?;
        let unaccepted_pin = UnacceptedPackPin(pack_id.as_ref().map(|_| self.stage.root.clone()));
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
            pack,
            validation: validated,
            unaccepted_pin,
        })
    }
}

impl PreparedWorkerGitPublication {
    pub fn candidate(&self) -> &str {
        &self.candidate
    }

    pub async fn publish(mut self, verified: &VerifiedCheckout) -> Result<(), AcpError> {
        let identity = &self.sealed.stage.identity;
        check_public_base(identity, verified)?;
        let index_path = identity.git_dir.join("index");
        let git_dir = identity.git_dir.clone();
        let stage = self.sealed.stage.root.clone();
        let lock = blocking(move || IndexLock::acquire(&git_dir, &stage)).await?;
        let expected = self.sealed.stage.original_index.clone();
        let current_index = index_path.clone();
        blocking(move || {
            if optional_metadata(&current_index)? != expected {
                return Err(git_error(
                    "The public Git index changed during the worker turn.",
                ));
            }
            Ok(())
        })
        .await?;
        let transaction = format!(
            "start\noption no-deref\nupdate {} {} {}\ncommit\n",
            identity.managed_ref, self.candidate, identity.base
        );
        let command = common_command(identity, &["update-ref", "--stdin"]);
        // From this point the ref transaction could have run even if the
        // async caller is interrupted. Leave the pin under the durable journal.
        self.unaccepted_pin.0 = None;
        let outcome = git_command_with_stdin(command, transaction.as_bytes()).await?;
        if !outcome.status.success() {
            self.unaccepted_pin.0 = Some(self.sealed.stage.root.clone());
            checked_output(outcome)?;
        }
        let index_publication = self.sealed.stage.root.join("index-publication");
        let candidate = self.candidate;
        let index_candidate = candidate.clone();
        let installed = blocking(move || {
            // A staged-only result has no ref transition. Record that it passed
            // the publication gate before installing its public index.
            scoped_file::replace(&index_publication, index_candidate.as_bytes())?;
            if let Some(index) = self.index {
                scoped_file::replace(&index_path, &index)?;
            }
            Ok(lock)
        })
        .await;
        let _lock = match installed {
            Ok(lock) => lock,
            Err(error) => {
                if candidate != identity.base {
                    let rollback = format!(
                        "start\noption no-deref\nupdate {} {} {}\ncommit\n",
                        identity.managed_ref, identity.base, candidate
                    );
                    if let Err(rollback_error) = git_command_with_stdin(
                        common_command(identity, &["update-ref", "--stdin"]),
                        rollback.as_bytes(),
                    )
                    .await
                    .and_then(checked_output)
                    {
                        return Err(git_error(format!(
                            "{error}. The publication journal retains index recovery after ref rollback failed: {rollback_error}"
                        )));
                    }
                    self.unaccepted_pin.0 = Some(self.sealed.stage.root.clone());
                }
                return Err(error);
            }
        };
        if let Err(error) = blocking(move || {
            mark_lineage_published(
                &self.sealed.stage.root,
                &self.sealed.stage.identity,
                &candidate,
            )?;
            remove_file_if_present(&self.pack)?;
            remove_stage_dir(&self.validation)?;
            remove_stage_dir(&self.sealed.git_dir)?;
            Ok(())
        })
        .await
        {
            tracing::warn!(%error, "Published worker Git state, but staging cleanup is pending");
        }
        Ok(())
    }
}

struct IndexLock {
    path: PathBuf,
    marker: Vec<u8>,
    _file: File,
}

impl IndexLock {
    fn acquire(git_dir: &Path, stage: &Path) -> Result<Self, AcpError> {
        let marker = index_lock_marker(stage)?;
        let path = git_dir.join("index.lock");
        let temporary = git_dir.join(format!(".mh-index-{}", uuid::Uuid::new_v4().simple()));
        let mut file = scoped_file::create_new(&temporary)?;
        let result = (|| -> io::Result<()> {
            file.try_lock().map_err(io::Error::other)?;
            file.write_all(&marker)?;
            file.sync_all()?;
            // Publish the finished owner marker and acquire the actual Git lock
            // atomically. An interrupted write cannot leave an unmarked index.lock.
            scoped_file::hard_link(&temporary, &path)
        })();
        let _ = scoped_file::remove_file(&temporary);
        result?;
        Ok(Self {
            path,
            marker,
            _file: file,
        })
    }

    fn release_interrupted(git_dir: &Path, stage: &Path) -> Result<(), AcpError> {
        let path = git_dir.join("index.lock");
        let marker = index_lock_marker(stage)?;
        let file = match scoped_file::open_read(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        let mut contents = Vec::new();
        (&file)
            .take(marker.len() as u64 + 1)
            .read_to_end(&mut contents)?;
        if contents != marker {
            return Ok(());
        }
        // An executing publisher also holds this descriptor lock. Only an
        // interrupted generation with this journal's owner marker is reclaimable.
        file.try_lock().map_err(io::Error::other)?;
        remove_owned_index_lock(&path, &marker)?;
        Ok(())
    }
}

impl Drop for IndexLock {
    fn drop(&mut self) {
        let _ = remove_owned_index_lock(&self.path, &self.marker);
    }
}

fn index_lock_marker(stage: &Path) -> Result<Vec<u8>, AcpError> {
    Ok(format!("Meta-Harness index publication {}\n", keep_marker(stage)?).into_bytes())
}

fn remove_owned_index_lock(path: &Path, marker: &[u8]) -> io::Result<()> {
    let file = match scoped_file::open_read(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let mut contents = Vec::new();
    file.take(marker.len() as u64 + 1)
        .read_to_end(&mut contents)?;
    if contents == marker {
        scoped_file::remove_file(path)?;
    }
    Ok(())
}

fn same_checkout(previous: &Identity, current: &Identity) -> bool {
    previous.checkout == current.checkout
        && previous.git_dir == current.git_dir
        && previous.common == current.common
        && previous.managed_ref == current.managed_ref
        && previous.object_format == current.object_format
}

fn prior_stage_paths(stage: &Path, current: &Identity) -> Result<Vec<PathBuf>, AcpError> {
    let parent = stage
        .parent()
        .ok_or_else(|| git_error("Expected a managed Git stage directory."))?;
    let Some(bytes) = optional_metadata(&stage.join("lineage.json"))? else {
        return Ok(Vec::new());
    };
    let names: Vec<String> = serde_json::from_slice(&bytes)?;
    let mut paths = std::collections::BTreeSet::new();
    for name in names {
        let ancestor = parent.join(valid_id(&name)?);
        if ancestor == stage {
            return Err(git_error("A Git generation cannot consume itself."));
        }
        if let Some(bytes) = optional_metadata(&ancestor.join("identity.json"))? {
            let recorded: Identity = serde_json::from_slice(&bytes)?;
            if !same_checkout(&recorded, current) {
                return Err(git_error(
                    "A prior Git generation belongs to a different checkout.",
                ));
            }
            paths.insert(ancestor);
        }
    }
    Ok(paths.into_iter().collect())
}

fn mark_lineage_published(
    root: &Path,
    current: &Identity,
    candidate: &str,
) -> Result<(), AcpError> {
    for path in prior_stage_paths(root, current)?
        .into_iter()
        .chain(std::iter::once(root.to_owned()))
    {
        scoped_file::replace(&path.join("published"), candidate.as_bytes())?;
        if let Err(error) = release_journal_keep(&path) {
            tracing::warn!(%error, "Could not release a Git pack pin after publication");
        }
    }
    Ok(())
}

fn reconcile_partial_publication(
    root: &Path,
    previous: &Identity,
    current: &Identity,
) -> Result<bool, AcpError> {
    let Some(bytes) = optional_metadata(&root.join("publication.json"))? else {
        return Ok(false);
    };
    let journal: PublicationJournal = serde_json::from_slice(&bytes)?;
    IndexLock::release_interrupted(&current.git_dir, root)?;
    if journal.candidate != current.base {
        release_journal_keep(root)?;
        return Ok(false);
    }
    if previous.base == current.base
        && optional_metadata(&root.join("index-publication"))?.as_deref()
            != Some(current.base.as_bytes())
    {
        release_journal_keep(root)?;
        return Ok(false);
    }
    if optional_metadata(&root.join("published"))?.is_some() {
        mark_lineage_published(root, current, &current.base)?;
        return Ok(true);
    }
    let name = valid_id(&journal.sealed)?;
    if !name.starts_with("sealed-") {
        return Err(git_error("Invalid publication recovery view."));
    }
    let index = current.git_dir.join("index");
    let _lock = IndexLock::acquire(&current.git_dir, root)?;
    let expected = optional_metadata(&root.join("original-index"))?;
    let installed = optional_metadata(&index)?;
    let accepted = optional_metadata(&root.join(name).join("index"))?;
    if installed != accepted {
        if installed != expected {
            return Err(git_error(
                "The public index changed after an interrupted Git publication.",
            ));
        }
        if let Some(index_bytes) = accepted {
            scoped_file::replace(&index, &index_bytes)?;
        }
    }
    mark_lineage_published(root, current, &current.base)?;
    Ok(true)
}

pub async fn reconcile_retained_publication(
    verified: &VerifiedCheckout,
    data_dir: &Path,
    turn_id: &str,
) -> Result<bool, AcpError> {
    let current = Identity::new(verified).await?;
    let root = checkout_stage_root(verified, data_dir)?.join(valid_id(turn_id)?);
    blocking(move || {
        let previous: Identity =
            serde_json::from_slice(&required_metadata(&root.join("identity.json"))?)?;
        if !same_checkout(&previous, &current) {
            return Err(git_error(
                "The retained publication belongs to a different checkout.",
            ));
        }
        reconcile_partial_publication(&root, &previous, &current)
    })
    .await
}

fn indexed_pack_id<'a>(identity: &Identity, output: &'a str) -> Result<&'a str, AcpError> {
    output
        .split_once('\t')
        .map(|(_, oid)| oid)
        .filter(|oid| identity.is_oid(oid))
        .ok_or_else(|| git_error("Git did not return the validated pack ID."))
}

fn keep_marker(root: &Path) -> Result<String, AcpError> {
    let id = root
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or_else(|| git_error("Invalid Git stage directory."))?;
    Ok(format!("Meta-Harness worker publication {}", valid_id(id)?))
}

fn release_journal_keep(root: &Path) -> Result<(), AcpError> {
    let Some(journal) = optional_metadata(&root.join("publication.json"))? else {
        return Ok(());
    };
    let journal: PublicationJournal = serde_json::from_slice(&journal)?;
    let Some(pack_id) = journal.pack_id else {
        return Ok(());
    };
    let identity: Identity =
        serde_json::from_slice(&required_metadata(&root.join("identity.json"))?)?;
    if !identity.is_oid(&pack_id) {
        return Err(git_error("Invalid retained Git pack ID."));
    }
    let keep = identity
        .common
        .join("objects/pack")
        .join(format!("pack-{pack_id}.keep"));
    if optional_metadata(&keep)?.as_deref() == Some(format!("{}\n", keep_marker(root)?).as_bytes())
    {
        remove_file_if_present(&keep)?;
    }
    Ok(())
}

fn remove_file_if_present(path: &Path) -> io::Result<()> {
    match scoped_file::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn remove_stage_dir(path: &Path) -> io::Result<()> {
    if dunce::canonicalize(path)? != path {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Git staging directory changed.",
        ));
    }
    std::fs::remove_dir_all(path)
}

#[cfg(target_os = "linux")]
pub(crate) fn cleanup_inactive_stage(stage: &Path) -> Result<(), AcpError> {
    let completed = stage
        .file_name()
        .and_then(OsStr::to_str)
        .is_some_and(|name| name.starts_with("check-"))
        || optional_metadata(&stage.join("published"))?.is_some();
    if completed && stage.exists() {
        release_journal_keep(stage)?;
        remove_stage_dir(stage)?;
    }
    Ok(())
}

pub fn has_pending_stage(verified: &VerifiedCheckout, data_dir: &Path) -> Result<bool, AcpError> {
    let root = checkout_stage_root(verified, data_dir)?;
    let names = match scoped_file::read_dir_names(&root) {
        Ok(names) => names,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    for name in names {
        if name.to_str().is_some_and(|name| name.starts_with("check-")) {
            continue;
        }
        if optional_metadata(&root.join(name).join("published"))?.is_none() {
            return Ok(true);
        }
    }
    Ok(false)
}

fn checkout_stage_root(verified: &VerifiedCheckout, data: &Path) -> Result<PathBuf, AcpError> {
    let identity = ring::digest::digest(
        &ring::digest::SHA256,
        verified.git_dir().as_os_str().as_encoded_bytes(),
    );
    Ok(mh_core::normalize_for_create(data)?
        .join("worker-git")
        .join(hex::encode(identity)))
}

fn valid_id(id: &str) -> Result<&str, AcpError> {
    if id.is_empty()
        || id.len() > 120
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return Err(git_error("Invalid worker Git generation ID."));
    }
    Ok(id)
}

fn check_public_base(identity: &Identity, verified: &VerifiedCheckout) -> Result<(), AcpError> {
    verified.require_managed_head()?;
    if !identity.matches_checkout(verified) || identity.base != verified.head() {
        return Err(git_error(
            "The public checkout changed while the private Git stage was active.",
        ));
    }
    Ok(())
}

fn git_error(message: impl Into<String>) -> AcpError {
    AcpError::Git(message.into())
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, AcpError> + Send + 'static,
) -> Result<T, AcpError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(io::Error::other)?
}

fn optional_metadata(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let file = match scoped_file::open_read(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut bytes = Vec::new();
    file.take(MAX_METADATA + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_METADATA {
        return Err(io::Error::new(
            io::ErrorKind::FileTooLarge,
            "Git staging metadata exceeds the size limit.",
        ));
    }
    Ok(Some(bytes))
}

fn required_metadata(path: &Path) -> io::Result<Vec<u8>> {
    optional_metadata(path)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Git staging metadata is missing."))
}

fn git_environment(git_dir: &Path, worktree: &Path, shared: &Path) -> GitEnvironment {
    let alternate = format!(
        "\"{}\"",
        shared
            .to_string_lossy()
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
    );
    [
        ("GIT_DIR", git_dir.as_os_str().to_owned()),
        ("GIT_COMMON_DIR", git_dir.as_os_str().to_owned()),
        ("GIT_WORK_TREE", worktree.as_os_str().to_owned()),
        ("GIT_INDEX_FILE", git_dir.join("index").into_os_string()),
        (
            "GIT_OBJECT_DIRECTORY",
            git_dir.join("objects").into_os_string(),
        ),
        ("GIT_ALTERNATE_OBJECT_DIRECTORIES", alternate.into()),
    ]
    .into_iter()
    .map(|(key, value)| (key.into(), value))
    .collect()
}

fn trusted_git() -> Command {
    let mut command = crate::platform::background_command("git");
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("GIT_") {
            command.env_remove(name);
        }
    }
    command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "gc.auto=0",
            "-c",
            "maintenance.auto=false",
        ])
        .stdin(Stdio::null());
    crate::platform::prepare_isolated_command(&mut command);
    command
}

fn common_command(identity: &Identity, args: &[&str]) -> Command {
    let mut command = trusted_git();
    command
        .arg("--git-dir")
        .arg(&identity.common)
        .current_dir(&identity.checkout)
        .args(args);
    command
}

fn view_command(identity: &Identity, git_dir: &Path, args: &[&str]) -> Command {
    let mut command = trusted_git();
    command
        .current_dir(&identity.checkout)
        .envs(identity.git_environment(git_dir))
        .args(args);
    command
}

fn checked_output(output: Output) -> Result<Vec<u8>, AcpError> {
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(git_error(
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ))
    }
}

async fn text(mut command: Command) -> Result<String, AcpError> {
    let bytes = checked_output(command.output().await?)?;
    Ok(String::from_utf8(bytes)
        .map_err(io::Error::other)?
        .trim()
        .to_owned())
}

async fn init_repository(identity: &Identity, directory: &Path) -> Result<(), AcpError> {
    let dir = directory.to_owned();
    blocking(move || Ok(scoped_file::create_dir(&dir)?)).await?;
    let mut init = trusted_git();
    init.args([
        "init",
        "--bare",
        "--template=",
        &format!("--object-format={}", identity.object_format),
    ])
    .arg(directory);
    text(init).await?;
    text(view_command(
        identity,
        directory,
        &["config", "--local", "core.bare", "false"],
    ))
    .await?;
    text(view_command(
        identity,
        directory,
        &["config", "--local", "core.splitIndex", "false"],
    ))
    .await?;
    Ok(())
}

fn valid_github_origin(url: &str) -> bool {
    let Some((owner, repository)) = url
        .strip_prefix("https://github.com/")
        .and_then(|path| path.split_once('/'))
    else {
        return false;
    };
    let repository = repository.strip_suffix(".git").unwrap_or(repository);
    !owner.is_empty()
        && owner.len() <= 39
        && owner
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        && owner.as_bytes()[0].is_ascii_alphanumeric()
        && owner.as_bytes()[owner.len() - 1].is_ascii_alphanumeric()
        && !matches!(repository, "" | "." | "..")
        && repository.len() <= 100
        && repository
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

async fn seed_github_origin(identity: &Identity, directory: &Path) -> Result<(), AcpError> {
    let fetch = common_command(
        identity,
        &[
            "config",
            "--local",
            "--no-includes",
            "--null",
            "--get-all",
            "remote.origin.url",
        ],
    )
    .output()
    .await?;
    let url = fetch
        .stdout
        .strip_suffix(&[0])
        .and_then(|bytes| std::str::from_utf8(bytes).ok());
    let Some(url) = url.filter(|url| fetch.status.success() && valid_github_origin(url)) else {
        return Ok(());
    };
    let push = common_command(
        identity,
        &[
            "config",
            "--local",
            "--no-includes",
            "--null",
            "--get-all",
            "remote.origin.pushurl",
        ],
    )
    .output()
    .await?;
    let rewrite = common_command(
        identity,
        &[
            "config",
            "--local",
            "--no-includes",
            "--name-only",
            "--get-regexp",
            r"^(include\.path|includeif\..*\.path|url\..*\.pushinsteadof)$",
        ],
    )
    .output()
    .await?;
    let direct_push = rewrite.status.code() == Some(1)
        && (push.status.code() == Some(1)
            || (push.status.success() && push.stdout.strip_suffix(&[0]) == Some(url.as_bytes())));
    for (key, value) in [
        ("remote.origin.url", url),
        ("remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"),
        ("push.default", "nothing"),
    ] {
        text(view_command(
            identity,
            directory,
            &["config", "--local", key, value],
        ))
        .await?;
    }
    if !direct_push {
        // Keep fetch and repository discovery available without redirecting a
        // configured push destination to the fetch repository.
        text(view_command(
            identity,
            directory,
            &[
                "config",
                "--local",
                "remote.origin.pushurl",
                "file:///dev/null",
            ],
        ))
        .await?;
    }
    Ok(())
}

async fn seed_refs(identity: &Identity, directory: &Path) -> Result<(), AcpError> {
    let refs = text(common_command(
        identity,
        &[
            "for-each-ref",
            "--format=%(objectname) %(refname)",
            "refs/heads",
            "refs/tags",
            "refs/remotes",
        ],
    ))
    .await?;
    let mut transaction = String::from("start\n");
    for line in refs.lines() {
        let (oid, name) = line
            .split_once(' ')
            .ok_or_else(|| git_error("Invalid Git ref listing."))?;
        if !identity.is_oid(oid) || name.bytes().any(|byte| byte.is_ascii_whitespace()) {
            return Err(git_error("Invalid Git ref listing."));
        }
        transaction.push_str(&format!("update {name} {oid}\n"));
    }
    transaction.push_str("commit\n");
    checked_output(
        git_command_with_stdin(
            view_command(identity, directory, &["update-ref", "--stdin"]),
            transaction.as_bytes(),
        )
        .await?,
    )?;
    text(view_command(
        identity,
        directory,
        &["symbolic-ref", "HEAD", &identity.managed_ref],
    ))
    .await?;
    Ok(())
}

fn seed_index_and_merge(
    source: &Path,
    destination: &Path,
    index: Option<&[u8]>,
) -> Result<(), AcpError> {
    if let Some(index) = index {
        scoped_file::replace(&destination.join("index"), index)?;
    }
    for file in MERGE_FILES {
        if let Some(bytes) = optional_metadata(&source.join(file))? {
            scoped_file::replace(&destination.join(file), &bytes)?;
        }
    }
    for name in scoped_file::read_dir_names(source)? {
        if let Some(hash) = name
            .to_str()
            .and_then(|name| name.strip_prefix("sharedindex."))
            && matches!(hash.len(), 40 | 64)
            && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            scoped_file::replace(
                &destination.join(&name),
                &required_metadata(&source.join(name))?,
            )?;
        }
    }
    Ok(())
}

fn worker_head(identity: &Identity, source: &Path) -> Result<String, AcpError> {
    let head = required_metadata(&source.join("HEAD"))?;
    let expected = format!("ref: {}\n", identity.managed_ref);
    if head != expected.as_bytes() {
        return Err(git_error(
            "The private worker checkout is detached or on a different branch.",
        ));
    }
    let direct = optional_metadata(&source.join(&identity.managed_ref))?;
    let id = if let Some(direct) = direct {
        String::from_utf8(direct)
            .map_err(io::Error::other)?
            .trim()
            .to_owned()
    } else {
        let bytes = required_metadata(&source.join("packed-refs"))?;
        let packed = std::str::from_utf8(&bytes).map_err(io::Error::other)?;
        packed
            .lines()
            .filter_map(|line| line.split_once(' '))
            .find(|(_, name)| *name == identity.managed_ref)
            .map(|(oid, _)| oid.to_owned())
            .ok_or_else(|| git_error("Missing private managed branch."))?
    };
    if !identity.is_oid(&id) {
        return Err(git_error(
            "The worker branch does not point directly to a Git object.",
        ));
    }
    Ok(id)
}

async fn materialize_snapshot(
    identity: &Identity,
    source: &Path,
    destination: &Path,
) -> Result<(), AcpError> {
    let src = source.to_owned();
    let dest = destination.to_owned();
    let requirements = identity.clone();
    let (head, packs, has_index) = blocking(move || {
        let head = worker_head(&requirements, &src)?;
        let index = optional_metadata(&src.join("index"))?;
        seed_index_and_merge(&src, &dest, index.as_deref())?;
        let packs = snapshot_objects(&requirements, &src, &dest)?;
        if worker_head(&requirements, &src)? != head
            || optional_metadata(&src.join("index"))? != index
        {
            return Err(git_error(
                "The private Git branch or index changed during sealing.",
            ));
        }
        Ok((head, packs, index.is_some()))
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
    text(view_command(
        identity,
        destination,
        &["update-ref", &identity.managed_ref, &head],
    ))
    .await?;
    if has_index {
        text(view_command(
            identity,
            destination,
            &["update-index", "--no-split-index"],
        ))
        .await?;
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

fn publication_roots(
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

async fn pack_accepted_objects(
    identity: &Identity,
    git_dir: &Path,
    pack: &Path,
    roots: &str,
) -> Result<(), AcpError> {
    use tokio::io::AsyncWriteExt;
    let path = pack.to_path_buf();
    let file = blocking(move || Ok(scoped_file::create_new(&path)?)).await?;
    let mut command = view_command(
        identity,
        git_dir,
        &["pack-objects", "--stdout", "--revs", "--local"],
    );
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

async fn index_pack(mut command: Command, pack: &Path) -> Result<String, AcpError> {
    let path = pack.to_path_buf();
    let file = blocking(move || Ok(scoped_file::open_read(&path)?)).await?;
    command.stdin(Stdio::from(file));
    text(command).await
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    fn interrupted_publication(root: &Path) -> (PathBuf, Identity, Identity) {
        let git_dir = root.join("git");
        let stage = root.join("turn-interrupted");
        let sealed = stage.join("sealed-copy");
        let previous = Identity {
            checkout: root.join("checkout"),
            git_dir: git_dir.clone(),
            common: root.join("common"),
            managed_ref: "refs/heads/mh/session/worktrees/integration/head".into(),
            base: "a".repeat(40),
            object_format: "sha1".into(),
        };
        let current = Identity {
            base: "b".repeat(40),
            ..previous.clone()
        };
        for directory in [&git_dir, &stage, &sealed] {
            scoped_file::create_dir(directory).unwrap();
        }
        scoped_file::replace(&git_dir.join("index"), b"user index").unwrap();
        scoped_file::replace(&stage.join("original-index"), b"user index").unwrap();
        scoped_file::replace(&sealed.join("index"), b"accepted index").unwrap();
        let journal = PublicationJournal {
            candidate: current.base.clone(),
            sealed: "sealed-copy".into(),
            pack_id: None,
        };
        scoped_file::replace(
            &stage.join("publication.json"),
            &serde_json::to_vec(&journal).unwrap(),
        )
        .unwrap();
        (stage, previous, current)
    }

    #[test]
    fn interrupted_publication_repairs_the_index_after_the_ref_advanced() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let (stage, previous, current) = interrupted_publication(&root);
        let index_lock = current.git_dir.join("index.lock");
        scoped_file::replace(&index_lock, &index_lock_marker(&stage).unwrap()).unwrap();

        assert!(reconcile_partial_publication(&stage, &previous, &current).unwrap());
        assert_eq!(
            required_metadata(&current.git_dir.join("index")).unwrap(),
            b"accepted index"
        );
        assert_eq!(
            required_metadata(&stage.join("published")).unwrap(),
            current.base.as_bytes()
        );
        assert!(!index_lock.exists());
    }

    #[test]
    fn interrupted_publication_preserves_an_unrelated_or_active_index_lock() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let (stage, previous, current) = interrupted_publication(&root);
        let lock = IndexLock::acquire(&current.git_dir, &stage).unwrap();
        assert!(reconcile_partial_publication(&stage, &previous, &current).is_err());
        assert!(lock.path.exists());
        drop(lock);

        let index_lock = current.git_dir.join("index.lock");
        scoped_file::replace(&index_lock, b"unrelated Git lock").unwrap();
        assert!(reconcile_partial_publication(&stage, &previous, &current).is_err());
        assert_eq!(
            required_metadata(&index_lock).unwrap(),
            b"unrelated Git lock"
        );
        assert_eq!(
            required_metadata(&current.git_dir.join("index")).unwrap(),
            b"user index"
        );
    }

    #[test]
    fn interrupted_index_only_publication_requires_a_durable_authorization_marker() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let (stage, previous, _) = interrupted_publication(&root);
        let journal = PublicationJournal {
            candidate: previous.base.clone(),
            sealed: "sealed-copy".into(),
            pack_id: None,
        };
        scoped_file::replace(
            &stage.join("publication.json"),
            &serde_json::to_vec(&journal).unwrap(),
        )
        .unwrap();
        let index = previous.git_dir.join("index");
        let index_lock = previous.git_dir.join("index.lock");
        let marker = index_lock_marker(&stage).unwrap();
        scoped_file::replace(&index_lock, &marker).unwrap();
        assert!(!reconcile_partial_publication(&stage, &previous, &previous).unwrap());
        assert_eq!(required_metadata(&index).unwrap(), b"user index");
        assert!(!index_lock.exists());

        scoped_file::replace(&stage.join("index-publication"), previous.base.as_bytes()).unwrap();
        scoped_file::replace(&index_lock, b"unrelated Git lock").unwrap();
        assert!(reconcile_partial_publication(&stage, &previous, &previous).is_err());
        assert_eq!(
            required_metadata(&index_lock).unwrap(),
            b"unrelated Git lock"
        );
        assert_eq!(required_metadata(&index).unwrap(), b"user index");

        scoped_file::remove_file(&index_lock).unwrap();
        scoped_file::replace(&index, b"operator index").unwrap();
        scoped_file::replace(&index_lock, &marker).unwrap();
        assert!(reconcile_partial_publication(&stage, &previous, &previous).is_err());
        assert_eq!(required_metadata(&index).unwrap(), b"operator index");
        assert!(!index_lock.exists());

        scoped_file::replace(&index, b"user index").unwrap();
        scoped_file::replace(&index_lock, &marker).unwrap();
        assert!(reconcile_partial_publication(&stage, &previous, &previous).unwrap());
        assert_eq!(required_metadata(&index).unwrap(), b"accepted index");
        assert!(!index_lock.exists());
    }

    #[test]
    fn abandoning_an_unaccepted_publication_releases_only_its_pack_pin() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let (stage, previous, current) = interrupted_publication(&root);
        let pack_id = "c".repeat(40);
        let pack = previous.common.join("objects/pack");
        scoped_file::create_dir_all(&pack).unwrap();
        scoped_file::replace(
            &stage.join("identity.json"),
            &serde_json::to_vec(&previous).unwrap(),
        )
        .unwrap();
        let journal = PublicationJournal {
            candidate: current.base.clone(),
            sealed: "sealed-copy".into(),
            pack_id: Some(pack_id.clone()),
        };
        scoped_file::replace(
            &stage.join("publication.json"),
            &serde_json::to_vec(&journal).unwrap(),
        )
        .unwrap();
        let keep = pack.join(format!("pack-{pack_id}.keep"));
        let owner = format!("{}\n", keep_marker(&stage).unwrap());
        scoped_file::replace(&keep, owner.as_bytes()).unwrap();

        drop(UnacceptedPackPin(Some(stage.clone())));
        assert!(!keep.exists());

        scoped_file::replace(&keep, b"another publisher").unwrap();
        drop(UnacceptedPackPin(Some(stage.clone())));
        assert_eq!(required_metadata(&keep).unwrap(), b"another publisher");

        scoped_file::replace(&keep, owner.as_bytes()).unwrap();
        assert!(!reconcile_partial_publication(&stage, &previous, &previous).unwrap());
        assert!(!keep.exists());
        assert_eq!(
            required_metadata(&previous.git_dir.join("index")).unwrap(),
            b"user index"
        );
    }

    #[test]
    fn repairing_a_published_resume_completes_all_verified_predecessors() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let (stage, previous, current) = interrupted_publication(&root);
        let first = root.join("turn-first");
        let second = root.join("turn-second");
        for ancestor in [&first, &second] {
            scoped_file::create_dir(ancestor).unwrap();
            scoped_file::replace(
                &ancestor.join("identity.json"),
                &serde_json::to_vec(&previous).unwrap(),
            )
            .unwrap();
        }
        scoped_file::replace(&second.join("lineage.json"), br#"["turn-first"]"#).unwrap();
        let mut resumed = prior_stage_paths(&second, &previous).unwrap();
        resumed.push(second.clone());
        let names = resumed
            .iter()
            .map(|path| path.file_name().unwrap().to_str().unwrap())
            .collect::<Vec<_>>();
        scoped_file::replace(
            &stage.join("lineage.json"),
            &serde_json::to_vec(&names).unwrap(),
        )
        .unwrap();
        scoped_file::replace(
            &current.git_dir.join("index.lock"),
            &index_lock_marker(&stage).unwrap(),
        )
        .unwrap();

        assert!(reconcile_partial_publication(&stage, &previous, &current).unwrap());
        for generation in [&first, &second, &stage] {
            assert_eq!(
                required_metadata(&generation.join("published")).unwrap(),
                current.base.as_bytes()
            );
        }
        assert!(!current.git_dir.join("index.lock").exists());
    }
}

#[cfg(test)]
mod github_tests {
    use super::*;
    use crate::worktree::{
        create_session_integration_worktree, init_git_repo, verify_managed_checkout,
    };

    #[test]
    fn github_origin_accepts_only_standard_https_repository_urls() {
        assert!(valid_github_origin("https://github.com/Team/a.repo.git"));
        assert!(valid_github_origin("https://github.com/a/repository"));
        for url in [
            "git@github.com:owner/repo.git",
            "https://example.com/owner/repo.git",
            "https://user@example.com/owner/repo.git",
            "https://user:fixture@github.com/owner/repo.git",
            "https://github.com/owner/repo.git?query",
            "https://github.com/owner/repo.git#fragment",
            "https://github.com/owner/repo.git/second",
            "https://github.com/owner/..",
            "https://github.com/owner/repo\0https://github.com/owner/second",
        ] {
            assert!(!valid_github_origin(url), "{url}");
        }
    }

    #[tokio::test]
    async fn github_origin_is_private_and_blocks_an_overridden_push_target() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().join("project");
        let data = fixture.path().join("data");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("tracked"), b"fixture").unwrap();
        init_git_repo(&root).await.unwrap();
        let checkout = create_session_integration_worktree(&root, "github-origin")
            .await
            .unwrap();
        let verified = verify_managed_checkout(&root, &checkout.path)
            .await
            .unwrap();
        let identity = Identity::new(&verified).await.unwrap();
        let origin = "https://github.com/team/fixture.git";
        text(common_command(
            &identity,
            &["remote", "add", "origin", origin],
        ))
        .await
        .unwrap();

        let ordinary = WorkerGitStage::prepare(&verified, &data, "ordinary", None)
            .await
            .unwrap();
        let ordinary_remote = view_command(
            &identity,
            &ordinary.launch_policy().git_dir,
            &["remote", "get-url", "origin"],
        )
        .output()
        .await
        .unwrap();
        assert!(!ordinary_remote.status.success());

        let approved =
            WorkerGitStage::prepare_with_github_origin(&verified, &data, "github", None, true)
                .await
                .unwrap();
        let private = &approved.launch_policy().git_dir;
        assert_eq!(
            text(view_command(
                &identity,
                private,
                &["remote", "get-url", "origin"]
            ))
            .await
            .unwrap(),
            origin
        );
        assert_eq!(
            text(view_command(
                &identity,
                private,
                &["config", "--get", "remote.origin.fetch"]
            ))
            .await
            .unwrap(),
            "+refs/heads/*:refs/remotes/origin/*"
        );
        assert_eq!(
            text(view_command(
                &identity,
                private,
                &["config", "--get", "push.default"]
            ))
            .await
            .unwrap(),
            "nothing"
        );
        let tracked = view_command(
            &identity,
            private,
            &["config", "--get-regexp", "^branch\\."],
        )
        .output()
        .await
        .unwrap();
        assert_eq!(tracked.status.code(), Some(1));

        let distinct = "https://github.com/another-team/push-target.git";
        text(common_command(
            &identity,
            &["remote", "set-url", "--push", "origin", distinct],
        ))
        .await
        .unwrap();
        let approved =
            WorkerGitStage::prepare_with_github_origin(&verified, &data, "github-push", None, true)
                .await
                .unwrap();
        let private = &approved.launch_policy().git_dir;
        assert_eq!(
            text(view_command(
                &identity,
                private,
                &["remote", "get-url", "origin"]
            ))
            .await
            .unwrap(),
            origin
        );
        assert_eq!(
            text(view_command(
                &identity,
                private,
                &["remote", "get-url", "--push", "origin"]
            ))
            .await
            .unwrap(),
            "file:///dev/null"
        );
        assert_eq!(
            text(common_command(
                &identity,
                &["remote", "get-url", "--push", "origin"]
            ))
            .await
            .unwrap(),
            distinct
        );

        let sealed = approved.seal().await.unwrap();
        let sealed_remote =
            view_command(&identity, &sealed.git_dir, &["remote", "get-url", "origin"])
                .output()
                .await
                .unwrap();
        assert!(!sealed_remote.status.success());
    }
}

//! Private Git metadata and object staging for Linux container workers.
use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io::{self, BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Output, Stdio},
    time::SystemTime,
};

use mh_core::scoped_file;
use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::AcpError;

use super::{VerifiedCheckout, git_command_with_stdin, turn_commit_message};

mod retained;
pub use retained::{
    InterruptedGitStage, has_interrupted_stage, interrupted_branch_name, interrupted_stages,
    recover_interrupted_branch, save_interrupted_branch,
};
pub(super) use retained::{pending_stages, preserve_stage, remove_exported_stage};

type GitEnvironment = Vec<(OsString, OsString)>;

const MAX_METADATA: u64 = 32 * 1024 * 1024;
const MERGE_FILES: &[&str] = &[
    "MERGE_HEAD",
    "MERGE_MODE",
    "MERGE_MSG",
    "ORIG_HEAD",
    "AUTO_MERGE",
];

#[derive(PartialEq, Eq)]
struct IndexSnapshot {
    contents: Vec<u8>,
    modified: SystemTime,
}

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
    original_exclude: Option<Vec<u8>>,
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
    pack: Option<PathBuf>,
    validation: Option<PathBuf>,
    unaccepted_pin: UnacceptedPackPin,
}

pub struct AcceptedWorkerGitPublication(PreparedWorkerGitPublication);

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
        let (original_index, original_exclude, resume, previous_stages) = blocking(move || {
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
                    Some(retained::snapshot_path(&path)?)
                }
            } else {
                None
            };
            scoped_file::create_dir(&stage_root)?;
            let original = index_snapshot(&stage_identity.git_dir.join("index"))?;
            let exclude = optional_metadata(&stage_identity.common.join("info/exclude"))?;
            scoped_file::replace(
                &stage_root.join("identity.json"),
                &serde_json::to_vec(&stage_identity)?,
            )?;
            if let Some(index) = &original {
                scoped_file::replace(&stage_root.join("original-index"), &index.contents)?;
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
            Ok((original, exclude, previous, previous_stages))
        })
        .await?;
        let stage = Self {
            root,
            identity,
            original_index: original_index.as_ref().map(|index| index.contents.clone()),
            original_exclude,
            previous_stages,
        };
        let directory = stage.root.join("private");
        init_repository(&stage.identity, &directory).await?;
        seed_refs(&stage.identity, &directory).await?;
        install_exclude(&directory, stage.original_exclude.clone()).await?;
        if let Some(resume) = resume {
            materialize_snapshot(&stage.identity, &resume, &directory).await?;
        } else {
            let source = stage.identity.git_dir.clone();
            let destination = directory.clone();
            blocking(move || seed_index_and_merge(&source, &destination, original_index.as_ref()))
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
        // Keep the repository's original ignore policy when checkpointing the
        // sealed view. The live private area's metadata may have been edited.
        let common_exclude = self.identity.common.join("info/exclude");
        let actual = blocking(move || Ok(optional_metadata(&common_exclude)?)).await?;
        if actual != self.original_exclude {
            return Err(git_error(
                "The repository's local ignore rules changed during the worker turn. Retry after reviewing the checkout.",
            ));
        }
        install_exclude(&git_dir, self.original_exclude.clone()).await?;
        let environment = self.identity.git_environment(&git_dir);
        Ok(SealedWorkerGit {
            stage: Self {
                root: self.root.clone(),
                identity: self.identity.clone(),
                original_index: self.original_index.clone(),
                original_exclude: self.original_exclude.clone(),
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
            });
        }
        if !self.contains_commit(&identity.base).await? {
            return Err(git_error(
                "The worker commit does not descend from the public checkout tip.",
            ));
        }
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
        self.record_publication(&candidate, pack_id.clone()).await?;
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
            pack: Some(pack),
            validation: Some(validated),
            unaccepted_pin,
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

impl PreparedWorkerGitPublication {
    pub fn candidate(&self) -> &str {
        &self.candidate
    }

    /// Accept the prepared result while holding the caller's cancellation fence.
    /// No repository I/O runs until the accepted result is published.
    pub fn accept(self) -> AcceptedWorkerGitPublication {
        AcceptedWorkerGitPublication(self)
    }

    pub async fn publish(self, verified: &VerifiedCheckout) -> Result<(), AcpError> {
        self.accept().publish(verified).await
    }

    fn publish_blocking(mut self) -> Result<(), AcpError> {
        let identity = &self.sealed.stage.identity;
        let index_path = identity.git_dir.join("index");
        let stage = &self.sealed.stage.root;
        let index_lock = IndexLock::acquire(&identity.git_dir, stage)?;
        if optional_metadata(&index_path)? != self.sealed.stage.original_index {
            return Err(git_error(
                "The public Git index changed during the worker turn.",
            ));
        }

        if self.candidate != identity.base {
            let update = RefTransaction::prepare(
                identity,
                &format!(
                    "update {} {} {}\n",
                    identity.managed_ref, self.candidate, identity.base
                ),
            )?;
            // A failed acknowledgement can leave the commit outcome unknown.
            // The journal owns the pin from here through recovery.
            self.unaccepted_pin.0 = None;
            update.commit()?;
        }
        // The update transaction releases its ref lock at commit. Verify the
        // candidate again and hold a prepared Git transaction across the index
        // and markers. An intervening ref update leaves the journal for recovery.
        let reference = RefTransaction::verify(identity, &self.candidate)?;
        self.unaccepted_pin.0 = None;
        scoped_file::replace(&stage.join("index-publication"), self.candidate.as_bytes())?;
        if let Some(index) = self.index {
            scoped_file::replace(&index_path, &index)?;
        }
        let finished = mark_lineage_published(stage, identity, &self.candidate)?;
        drop(reference);
        drop(index_lock);
        release_lineage_pins(&finished);
        let cleanup = || -> Result<(), AcpError> {
            if let Some(pack) = self.pack {
                remove_file_if_present(&pack)?;
            }
            if let Some(validation) = self.validation {
                remove_stage_dir(&validation)?;
            }
            remove_stage_dir(&self.sealed.git_dir)?;
            Ok(())
        };
        if let Err(error) = cleanup() {
            tracing::warn!(%error, "Published worker Git state, but staging cleanup is pending");
        }
        Ok(())
    }
}

impl AcceptedWorkerGitPublication {
    pub async fn publish(self, verified: &VerifiedCheckout) -> Result<(), AcpError> {
        check_public_base(&self.0.sealed.stage.identity, verified)?;
        // Keep the ref and index locks paired even if the async caller goes away.
        blocking(move || self.0.publish_blocking()).await
    }
}

struct RefTransaction {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
}

impl RefTransaction {
    fn verify(identity: &Identity, expected: &str) -> Result<Self, AcpError> {
        Self::prepare(
            identity,
            &format!("verify {} {}\n", identity.managed_ref, expected),
        )
    }

    fn prepare(identity: &Identity, operation: &str) -> Result<Self, AcpError> {
        let mut child = common_command(identity, &["update-ref", "--stdin"])
            .into_std()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| git_error("Git did not open its ref transaction output."))?;
        let mut transaction = Self {
            stdin: child.stdin.take(),
            child,
            stdout: BufReader::new(stdout),
        };
        transaction.send(&format!("start\noption no-deref\n{operation}prepare\n"))?;
        transaction.ack(b"start: ok\n")?;
        transaction.ack(b"prepare: ok\n")?;
        // On Git versions that resolve a symbolic ref for OID comparison even
        // with no-deref, reject it explicitly while the direct ref is locked.
        let direct = common_command(
            identity,
            &[
                "symbolic-ref",
                "--quiet",
                "--no-recurse",
                &identity.managed_ref,
            ],
        )
        .into_std()
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
        if direct.code() != Some(1) {
            return Err(git_error(
                "The checkout's managed ref must remain direct during publication.",
            ));
        }
        Ok(transaction)
    }

    fn send(&mut self, input: &str) -> Result<(), AcpError> {
        self.stdin
            .as_mut()
            .ok_or_else(|| git_error("Git did not open its ref transaction input."))?
            .write_all(input.as_bytes())?;
        Ok(())
    }

    fn ack(&mut self, expected: &[u8]) -> Result<(), AcpError> {
        let mut line = Vec::new();
        (&mut self.stdout)
            .take(expected.len() as u64 + 1)
            .read_until(b'\n', &mut line)?;
        if line != expected {
            return Err(git_error(
                "The managed Git ref changed or could not be locked. Retry after reviewing the checkout.",
            ));
        }
        Ok(())
    }

    fn commit(mut self) -> Result<(), AcpError> {
        self.send("commit\n")?;
        self.ack(b"commit: ok\n")?;
        drop(self.stdin.take());
        if !self.child.wait()?.success() {
            return Err(git_error("Git did not confirm the managed ref update."));
        }
        Ok(())
    }
}

impl Drop for RefTransaction {
    fn drop(&mut self) {
        // EOF aborts a prepared transaction without committing it. Wait on
        // this blocking thread for Git to remove its own lock files.
        drop(self.stdin.take());
        let _ = self.child.wait();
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
) -> Result<Vec<PathBuf>, AcpError> {
    let mut paths = prior_stage_paths(root, current)?;
    paths.push(root.to_owned());
    for path in &paths {
        scoped_file::replace(&path.join("published"), candidate.as_bytes())?;
    }
    Ok(paths)
}

fn release_lineage_pins(paths: &[PathBuf]) {
    for path in paths {
        if let Err(error) = release_journal_keep(path) {
            tracing::warn!(%error, "Could not release a Git pack pin after publication");
        }
    }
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
        let _reference = RefTransaction::verify(current, &current.base)?;
        release_journal_keep(root)?;
        return Ok(false);
    }
    if previous.base == current.base
        && optional_metadata(&root.join("index-publication"))?.as_deref()
            != Some(current.base.as_bytes())
    {
        let _reference = RefTransaction::verify(current, &current.base)?;
        release_journal_keep(root)?;
        return Ok(false);
    }
    let index_lock = IndexLock::acquire(&current.git_dir, root)?;
    let reference = RefTransaction::verify(current, &journal.candidate)?;
    if optional_metadata(&root.join("published"))?.is_some() {
        let finished = mark_lineage_published(root, current, &journal.candidate)?;
        drop(reference);
        drop(index_lock);
        release_lineage_pins(&finished);
        return Ok(true);
    }
    let name = valid_id(&journal.sealed)?;
    if !name.starts_with("sealed-") {
        return Err(git_error("Invalid publication recovery view."));
    }
    let index = current.git_dir.join("index");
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
    let finished = mark_lineage_published(root, current, &journal.candidate)?;
    drop(reference);
    drop(index_lock);
    release_lineage_pins(&finished);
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
    if stage.exists() && (completed || retained::stage_is_empty(stage, None).unwrap_or(false)) {
        release_journal_keep(stage)?;
        remove_stage_dir(stage)?;
    }
    Ok(())
}

pub fn has_pending_stage(verified: &VerifiedCheckout, data_dir: &Path) -> Result<bool, AcpError> {
    Ok(!pending_stages(verified, data_dir)?.is_empty())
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

fn optional_metadata_file(path: &Path) -> io::Result<Option<File>> {
    match scoped_file::open_read(path) {
        Ok(file) => Ok(Some(file)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn read_metadata(file: File) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(MAX_METADATA + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_METADATA {
        return Err(io::Error::new(
            io::ErrorKind::FileTooLarge,
            "Git staging metadata exceeds the size limit.",
        ));
    }
    Ok(bytes)
}

fn optional_metadata(path: &Path) -> io::Result<Option<Vec<u8>>> {
    optional_metadata_file(path)?.map(read_metadata).transpose()
}

fn index_snapshot(path: &Path) -> io::Result<Option<IndexSnapshot>> {
    optional_metadata_file(path)?
        .map(|file| {
            let modified = file.metadata()?.modified()?;
            let contents = read_metadata(file)?;
            Ok(IndexSnapshot { contents, modified })
        })
        .transpose()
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

async fn install_exclude(directory: &Path, exclude: Option<Vec<u8>>) -> Result<(), AcpError> {
    if let Some(exclude) = exclude {
        let path = directory.join("info/exclude");
        blocking(move || Ok(scoped_file::replace(&path, &exclude)?)).await?;
    }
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
    let matches = |out: &Output| {
        out.status.success()
            && out
                .stdout
                .strip_suffix(b"\r\n")
                .or_else(|| out.stdout.strip_suffix(b"\n"))
                == Some(url.as_bytes())
    };
    // Ask Git about the effective destinations in the host checkout, where
    // includes and URL rewrites apply. Never import the rewritten value or
    // any configuration from those files into the private view.
    if !matches(&effective_origin(identity, false).await?) {
        return Ok(());
    }
    let direct_push = matches(&effective_origin(identity, true).await?);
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

async fn effective_origin(identity: &Identity, push: bool) -> Result<Output, AcpError> {
    let mut command = trusted_git();
    command
        .env_remove("GIT_CONFIG_GLOBAL")
        .env_remove("GIT_CONFIG_NOSYSTEM")
        .arg("--git-dir")
        .arg(&identity.git_dir)
        .current_dir(&identity.checkout)
        .args(["remote", "get-url", "--all"]);
    if push {
        command.arg("--push");
    }
    Ok(command.arg("origin").output().await?)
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
    index: Option<&IndexSnapshot>,
) -> Result<(), AcpError> {
    if let Some(index) = index {
        let path = destination.join("index");
        scoped_file::replace(&path, &index.contents)?;
        // Git rechecks matching stat entries whose mtime is at or after the
        // index mtime. Copying the index must preserve that cutoff.
        scoped_file::open_write(&path)?.set_modified(index.modified)?;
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
    let (head, packs, index_modified) = blocking(move || {
        let head = worker_head(&requirements, &src)?;
        let index = index_snapshot(&src.join("index"))?;
        seed_index_and_merge(&src, &dest, index.as_ref())?;
        let packs = snapshot_objects(&requirements, &src, &dest)?;
        if worker_head(&requirements, &src)? != head || index_snapshot(&src.join("index"))? != index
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
    text(view_command(
        identity,
        destination,
        &["update-ref", &identity.managed_ref, &head],
    ))
    .await?;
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
    pack_objects(identity, git_dir, pack, roots, true).await
}

async fn pack_objects(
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

async fn index_pack(mut command: Command, pack: &Path) -> Result<String, AcpError> {
    let path = pack.to_path_buf();
    let file = blocking(move || Ok(scoped_file::open_read(&path)?)).await?;
    command.stdin(Stdio::from(file));
    text(command).await
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    fn fixture_git(command: &mut std::process::Command) -> String {
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn point_ref(identity: &Identity, oid: &str) {
        fixture_git(
            &mut common_command(identity, &["update-ref", &identity.managed_ref, oid]).into_std(),
        );
    }

    fn interrupted_publication(root: &Path) -> (PathBuf, Identity, Identity) {
        let git_dir = root.join("git");
        let stage = root.join("turn-interrupted");
        let sealed = stage.join("sealed-copy");
        let mut previous = Identity {
            checkout: root.join("checkout"),
            git_dir: git_dir.clone(),
            common: root.join("common"),
            managed_ref: "refs/heads/mh/session/worktrees/integration/head".into(),
            base: String::new(),
            object_format: "sha1".into(),
        };
        for directory in [&git_dir, &stage, &sealed, &previous.checkout] {
            scoped_file::create_dir(directory).unwrap();
        }
        fixture_git(
            trusted_git()
                .args(["init", "--bare", "--quiet", "--object-format=sha1"])
                .arg(&previous.common)
                .as_std_mut(),
        );
        let tree = fixture_git(&mut common_command(&previous, &["write-tree"]).into_std());
        let commit = |message: &str| {
            fixture_git(
                &mut common_command(
                    &previous,
                    &[
                        "-c",
                        "user.name=Fixture",
                        "-c",
                        "user.email=fixture@example.invalid",
                        "commit-tree",
                        &tree,
                        "-m",
                        message,
                    ],
                )
                .into_std(),
            )
        };
        let current_base = commit("candidate");
        previous.base = commit("previous");
        let current = Identity {
            base: current_base,
            ..previous.clone()
        };
        point_ref(&current, &current.base);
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
    fn interrupted_publication_rejects_a_stale_ref_observation() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let (stage, previous, current) = interrupted_publication(&root);
        point_ref(&previous, &previous.base);
        assert!(reconcile_partial_publication(&stage, &previous, &current).is_err());
        assert_eq!(
            required_metadata(&current.git_dir.join("index")).unwrap(),
            b"user index"
        );
        assert!(!stage.join("published").exists());
        assert!(!current.git_dir.join("index.lock").exists());
    }

    #[test]
    fn prepared_ref_verification_blocks_a_concurrent_git_update() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let (_, previous, current) = interrupted_publication(&root);
        let guard = RefTransaction::verify(&current, &current.base).unwrap();
        let output = common_command(
            &current,
            &["update-ref", &current.managed_ref, &previous.base],
        )
        .into_std()
        .output()
        .unwrap();
        assert!(!output.status.success());
        drop(guard);
        point_ref(&previous, &previous.base);
        assert!(RefTransaction::verify(&current, &current.base).is_err());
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
        point_ref(&previous, &previous.base);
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
        point_ref(&previous, &previous.base);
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

    #[tokio::test]
    async fn reftable_is_refused_before_managed_checkout_creation() {
        let fixture = tempfile::tempdir().unwrap();
        let init = trusted_git()
            .args(["init", "--ref-format=reftable", "--quiet"])
            .arg(fixture.path())
            .output()
            .await
            .unwrap();
        // Older Git versions cannot create this format at all.
        if !init.status.success()
            && String::from_utf8_lossy(&init.stderr).contains("unknown option")
        {
            return;
        }
        assert!(
            init.status.success(),
            "{}",
            String::from_utf8_lossy(&init.stderr)
        );
        let result = create_session_integration_worktree(fixture.path(), "unsupported").await;
        assert!(
            matches!(result, Err(error) if error.to_string().contains("require Git's files ref backend"))
        );
        assert!(!fixture.path().join(".meta-harness").exists());
    }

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
    async fn private_and_sealed_views_preserve_repository_excludes() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().join("project");
        let data = fixture.path().join("data");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("tracked"), "before").unwrap();
        init_git_repo(&root).await.unwrap();
        let checkout = create_session_integration_worktree(&root, "exclude")
            .await
            .unwrap();
        let verified = verify_managed_checkout(&root, &checkout.path)
            .await
            .unwrap();
        let idle = WorkerGitStage::prepare(&verified, &data, "unchanged-exclude", None)
            .await
            .unwrap()
            .seal()
            .await
            .unwrap()
            .prepare_publication(&verified)
            .await
            .unwrap();
        assert!(idle.pack.is_none() && idle.validation.is_none());
        idle.publish(&verified).await.unwrap();
        scoped_file::replace(
            &verified.common_dir().join("info/exclude"),
            b"private.txt\n",
        )
        .unwrap();
        let stage = WorkerGitStage::prepare(&verified, &data, "exclude-test", None)
            .await
            .unwrap();
        std::fs::write(checkout.path.join("tracked"), "after").unwrap();
        std::fs::write(checkout.path.join("private.txt"), "ignored fixture").unwrap();
        let private = stage.launch_policy().git_dir;
        assert_eq!(
            text(view_command(
                &stage.identity,
                &private,
                &["check-ignore", "private.txt"]
            ))
            .await
            .unwrap(),
            "private.txt"
        );
        // Changing the private copy cannot change the sealed checkpoint's rules.
        scoped_file::replace(&private.join("info/exclude"), b"").unwrap();
        let sealed = stage.seal().await.unwrap();
        assert_eq!(
            text(view_command(
                &stage.identity,
                &sealed.git_dir,
                &["check-ignore", "private.txt"]
            ))
            .await
            .unwrap(),
            "private.txt"
        );
        sealed
            .checkpoint_if_dirty("fixture", "checkpoint")
            .await
            .unwrap();
        assert_eq!(
            text(view_command(
                &stage.identity,
                &sealed.git_dir,
                &["ls-tree", "HEAD", "--", "private.txt"]
            ))
            .await
            .unwrap(),
            ""
        );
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

        let include = verified.common_dir().join("fixture-remote-rewrite.inc");
        text(common_command(
            &identity,
            &["config", "--local", "--unset-all", "remote.origin.pushurl"],
        ))
        .await
        .unwrap();
        scoped_file::replace(
            &include,
            b"[url \"https://example.invalid/\"]\n\tpushInsteadOf = https://github.com/team/\n",
        )
        .unwrap();
        text(common_command(
            &identity,
            &[
                "config",
                "--local",
                "include.path",
                "fixture-remote-rewrite.inc",
            ],
        ))
        .await
        .unwrap();
        let push_rewrite = WorkerGitStage::prepare_with_github_origin(
            &verified,
            &data,
            "github-push-rewrite",
            None,
            true,
        )
        .await
        .unwrap();
        let private = push_rewrite.launch_policy().git_dir;
        assert_eq!(
            text(view_command(
                &identity,
                &private,
                &["remote", "get-url", "origin"]
            ))
            .await
            .unwrap(),
            origin
        );
        assert_eq!(
            text(view_command(
                &identity,
                &private,
                &["remote", "get-url", "--push", "origin"]
            ))
            .await
            .unwrap(),
            "file:///dev/null"
        );
        scoped_file::replace(
            &include,
            b"[url \"https://example.invalid/\"]\n\tinsteadOf = https://github.com/team/\n",
        )
        .unwrap();
        let rewritten = WorkerGitStage::prepare_with_github_origin(
            &verified,
            &data,
            "github-rewritten",
            None,
            true,
        )
        .await
        .unwrap();
        assert!(
            !view_command(
                &identity,
                &rewritten.launch_policy().git_dir,
                &["remote", "get-url", "origin"]
            )
            .output()
            .await
            .unwrap()
            .status
            .success()
        );
        text(common_command(
            &identity,
            &["config", "--local", "--unset", "include.path"],
        ))
        .await
        .unwrap();
        text(common_command(
            &identity,
            &[
                "config",
                "--local",
                "--add",
                "remote.origin.url",
                "https://github.com/team/second.git",
            ],
        ))
        .await
        .unwrap();
        let multiple = WorkerGitStage::prepare_with_github_origin(
            &verified,
            &data,
            "github-multiple",
            None,
            true,
        )
        .await
        .unwrap();
        assert!(
            !view_command(
                &identity,
                &multiple.launch_policy().git_dir,
                &["remote", "get-url", "origin"]
            )
            .output()
            .await
            .unwrap()
            .status
            .success()
        );
    }
}

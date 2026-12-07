use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use axum::{
    Json,
    extract::{Query, State},
    http::StatusCode,
};
use reqwest::{Client, Url};
use ring::digest::{self, SHA256};
use semver::Version;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;

use crate::{
    AppState,
    auth::Deployment,
    routes::{ApiResult, err_resp},
};

const REPOSITORY: &str = "pan2013e/meta-harness";
const RELEASES_URL: &str = "https://github.com/pan2013e/meta-harness/releases";
const LATEST_URL: &str = "https://api.github.com/repos/pan2013e/meta-harness/releases/latest";
const VERSION: &str = env!("CARGO_PKG_VERSION");
const MAX_DOWNLOAD_BYTES: u64 = 1024 * 1024 * 1024;
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(8 * 60);

#[cfg(any(test, target_os = "macos"))]
mod macos_update;

#[derive(Debug, thiserror::Error)]
pub enum ReleaseError {
    #[error(transparent)]
    Http(#[from] reqwest::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Version(#[from] semver::Error),
    #[error("{0}")]
    Invalid(String),
    #[error("{message}")]
    Context {
        message: String,
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
}

type Result<T> = std::result::Result<T, ReleaseError>;

fn with_context<E>(message: impl Into<String>) -> impl FnOnce(E) -> ReleaseError
where
    E: std::error::Error + Send + Sync + 'static,
{
    |error| ReleaseError::Context {
        message: message.into(),
        source: Box::new(error),
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactKind {
    Cli,
    Desktop,
    Container,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum UpdateStatus {
    Unsupported,
    NoRelease,
    Current,
    MissingAsset,
    Available,
}

#[derive(Debug, Serialize)]
pub struct UpdateCheck {
    status: UpdateStatus,
    latest_version: Option<String>,
    release_url: String,
}

#[derive(Deserialize)]
pub struct UpdateQuery {
    kind: ArtifactKind,
}

#[derive(Deserialize)]
struct GithubRelease {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<GithubAsset>,
}

#[derive(Deserialize)]
struct GithubAsset {
    name: String,
    size: u64,
    state: String,
    digest: Option<String>,
}

struct Asset {
    name: String,
    url: String,
    size: u64,
    digest: [u8; 32],
}

impl GithubAsset {
    fn verified(&self, tag: &str) -> Option<Asset> {
        if self.state != "uploaded"
            || !(1..=MAX_DOWNLOAD_BYTES).contains(&self.size)
            || !self
                .name
                .bytes()
                .all(|ch| ch.is_ascii_alphanumeric() || b".-_".contains(&ch))
        {
            return None;
        }
        let digest = hex::decode(self.digest.as_deref()?.strip_prefix("sha256:")?)
            .ok()?
            .try_into()
            .ok()?;
        Some(Asset {
            url: format!("{RELEASES_URL}/download/{tag}/{}", self.name),
            name: self.name.clone(),
            size: self.size,
            digest,
        })
    }
}

pub fn is_release_build() -> bool {
    option_env!("MH_RELEASE_BUILD") == Some("1") && !cfg!(debug_assertions)
}

pub async fn check_handler(
    State(state): State<AppState>,
    Query(query): Query<UpdateQuery>,
) -> ApiResult<UpdateCheck> {
    match (state.auth.deployment(), query.kind) {
        (Deployment::Container, ArtifactKind::Container) => {
            return Ok(Json(check_container().await.map_err(update_api_error)?));
        }
        (Deployment::Desktop, ArtifactKind::Desktop)
        | (Deployment::NativeCli, ArtifactKind::Cli) => {}
        _ => {
            return Err(err_resp(
                StatusCode::FORBIDDEN,
                "This update method belongs to another deployment mode.",
            ));
        }
    }
    let report = if is_release_build() {
        check(&github_client().map_err(update_api_error)?, query.kind)
            .await
            .map_err(update_api_error)?
            .0
    } else {
        unsupported_update()
    };
    Ok(Json(report))
}

fn update_api_error(error: ReleaseError) -> (StatusCode, Json<serde_json::Value>) {
    err_resp(StatusCode::BAD_GATEWAY, error.to_string())
}

fn github_client() -> Result<Client> {
    Ok(mh_acp::outbound_http_builder()
        .https_only(true)
        .connect_timeout(Duration::from_secs(10))
        .user_agent(concat!("meta-harness/", env!("CARGO_PKG_VERSION")))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            let allowed = matches!(
                attempt.url().host_str(),
                Some(
                    "github.com"
                        | "api.github.com"
                        | "release-assets.githubusercontent.com"
                        | "objects.githubusercontent.com"
                )
            );
            if allowed && attempt.url().scheme() == "https" && attempt.previous().len() < 5 {
                attempt.follow()
            } else {
                attempt.error("Unexpected GitHub release redirect")
            }
        }))
        .build()?)
}

fn artifact_name(kind: ArtifactKind, os: &str, arch: &str) -> Option<String> {
    let arch = match arch {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        _ => return None,
    };
    let (artifact, extension) = match (kind, os) {
        (ArtifactKind::Cli, "windows") => ("cli", ".exe"),
        (ArtifactKind::Cli, "macos" | "linux") => ("cli", ""),
        (ArtifactKind::Desktop, "windows") => ("desktop", ".appx"),
        (ArtifactKind::Desktop, "macos") => ("desktop", ".dmg"),
        _ => return None,
    };
    Some(format!("meta-harness-{artifact}-{os}-{arch}{extension}"))
}

fn unsupported_update() -> UpdateCheck {
    UpdateCheck {
        status: UpdateStatus::Unsupported,
        latest_version: None,
        release_url: RELEASES_URL.into(),
    }
}

async fn check(http: &Client, kind: ArtifactKind) -> Result<(UpdateCheck, Option<Asset>)> {
    let Some(filename) = artifact_name(kind, std::env::consts::OS, std::env::consts::ARCH) else {
        return Ok((unsupported_update(), None));
    };
    inspect_release(
        latest_release(http).await?.as_ref(),
        &Version::parse(VERSION)?,
        &filename,
    )
}

async fn latest_release(http: &Client) -> Result<Option<GithubRelease>> {
    let response = http
        .get(LATEST_URL)
        .header("Accept", "application/vnd.github+json")
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(with_context("Could not reach GitHub Releases"))?;
    let release = if response.status() == StatusCode::NOT_FOUND {
        None
    } else {
        Some(
            response
                .error_for_status()
                .map_err(with_context("GitHub release check failed"))?
                .json()
                .await
                .map_err(with_context("Could not read the GitHub release"))?,
        )
    };
    Ok(release)
}

fn stable_version(tag: &str) -> Result<Version> {
    tag.strip_prefix('v')
        .and_then(|v| Version::parse(v).ok())
        .filter(|v| v.pre.is_empty() && v.build.is_empty())
        .ok_or_else(|| ReleaseError::Invalid("Expected a stable release tag".into()))
}

async fn image_published(version: &Version) -> Result<bool> {
    // Only the fixed GHCR registry receives this anonymous, repository-scoped pull token.
    let http = mh_acp::outbound_http_builder()
        .https_only(true)
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    #[derive(Deserialize)]
    struct PullToken {
        token: String,
    }
    let token: PullToken = http
        .get("https://ghcr.io/token")
        .query(&[
            ("service", "ghcr.io"),
            ("scope", &format!("repository:{REPOSITORY}:pull")),
        ])
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let response = http.get(format!("https://ghcr.io/v2/{REPOSITORY}/manifests/{version}"))
        .bearer_auth(token.token)
        .header("Accept", "application/vnd.oci.image.index.v1+json, application/vnd.docker.distribution.manifest.list.v2+json")
        .send().await?;
    if response.status() == StatusCode::NOT_FOUND {
        return Ok(false);
    }
    let index: serde_json::Value = response.error_for_status()?.json().await?;
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "amd64",
        _ => return Ok(false),
    };
    Ok(index["manifests"].as_array().is_some_and(|manifests| {
        manifests
            .iter()
            .any(|m| m["platform"]["os"] == "linux" && m["platform"]["architecture"] == arch)
    }))
}

async fn check_container() -> Result<UpdateCheck> {
    let Some(release) = latest_release(&github_client()?)
        .await?
        .filter(|r| !r.draft && !r.prerelease)
    else {
        return Ok(UpdateCheck {
            status: UpdateStatus::NoRelease,
            ..unsupported_update()
        });
    };
    let latest = stable_version(&release.tag_name)?;
    let status = if latest <= Version::parse(VERSION)? {
        UpdateStatus::Current
    } else if image_published(&latest).await? {
        UpdateStatus::Available
    } else {
        UpdateStatus::MissingAsset
    };
    Ok(UpdateCheck {
        status,
        latest_version: Some(latest.to_string()),
        release_url: format!("{RELEASES_URL}/tag/{}", release.tag_name),
    })
}

fn inspect_release(
    release: Option<&GithubRelease>,
    current: &Version,
    filename: &str,
) -> Result<(UpdateCheck, Option<Asset>)> {
    let Some(release) = release.filter(|release| !release.draft && !release.prerelease) else {
        return Ok((
            UpdateCheck {
                status: UpdateStatus::NoRelease,
                ..unsupported_update()
            },
            None,
        ));
    };
    let version = stable_version(&release.tag_name)?;
    let release_url = format!("{RELEASES_URL}/tag/{}", release.tag_name);
    let asset = if &version > current {
        let bundle = filename
            .ends_with(".appx")
            .then(|| format!("{filename}bundle"));
        release
            .assets
            .iter()
            .filter(|asset| asset.name == filename || bundle.as_deref() == Some(&asset.name))
            .find_map(|asset| asset.verified(&release.tag_name))
    } else {
        None
    };
    let status = if &version <= current {
        UpdateStatus::Current
    } else if asset.is_some() {
        UpdateStatus::Available
    } else {
        UpdateStatus::MissingAsset
    };
    Ok((
        UpdateCheck {
            status,
            latest_version: Some(version.to_string()),
            release_url,
        },
        asset,
    ))
}

async fn download(
    http: &Client,
    asset: &Asset,
    destination: &Path,
    timeout: Duration,
) -> Result<()> {
    let mut response = http
        .get(Url::parse(&asset.url).map_err(with_context("Invalid release download URL"))?)
        .timeout(timeout)
        .send()
        .await
        .map_err(with_context("Could not download the release"))?
        .error_for_status()
        .map_err(with_context("GitHub rejected the release download"))?;
    if response
        .content_length()
        .is_some_and(|size| size != asset.size)
    {
        return Err(ReleaseError::Invalid(
            "Release download size did not match GitHub".into(),
        ));
    }
    let mut file = tokio::fs::File::create_new(destination).await?;
    let mut bytes = 0;
    let mut hash = digest::Context::new(&SHA256);
    while let Some(chunk) = response.chunk().await? {
        bytes += chunk.len() as u64;
        if bytes > asset.size {
            return Err(ReleaseError::Invalid(
                "Release download exceeded its declared size".into(),
            ));
        }
        hash.update(&chunk);
        file.write_all(&chunk).await?;
    }
    if bytes != asset.size || hash.finish().as_ref() != asset.digest {
        return Err(ReleaseError::Invalid(
            "Release download failed SHA-256 verification".into(),
        ));
    }
    file.sync_all().await?;
    Ok(())
}

pub async fn update_cli(check_only: bool) -> Result<()> {
    require_release_build()?;
    let http = github_client()?;
    let (report, asset) = check(&http, ArtifactKind::Cli).await?;
    let version = report.latest_version.as_deref().unwrap_or(VERSION);
    match report.status {
        UpdateStatus::Current => println!("Meta-Harness {VERSION} is up to date."),
        UpdateStatus::NoRelease => println!(
            "GitHub has no published release yet. {}",
            report.release_url
        ),
        UpdateStatus::Unsupported => {
            return Err(ReleaseError::Invalid(
                "Self-updates are unavailable on this platform.".into(),
            ));
        }
        UpdateStatus::MissingAsset => {
            return Err(ReleaseError::Invalid(format!(
                "Release {version} has no verified standalone binary for this platform. {}",
                report.release_url
            )));
        }
        UpdateStatus::Available if check_only => println!(
            "Meta-Harness {version} is available. Run `meta-harness update` to install it."
        ),
        UpdateStatus::Available => {
            let exe = dunce::canonicalize(std::env::current_exe()?)?;
            ensure_standalone_executable(&exe)?;
            let asset =
                asset.ok_or_else(|| ReleaseError::Invalid("Missing update download".into()))?;
            let install_dir = exe.parent().ok_or_else(|| {
                ReleaseError::Invalid("The executable has no installation directory".into())
            })?;
            let mut lock_name = exe
                .file_name()
                .ok_or_else(|| ReleaseError::Invalid("The executable has no filename".into()))?
                .to_os_string();
            lock_name.push(".update.lock");
            let lock = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(install_dir.join(lock_name))
                .map_err(with_context(
                    "Could not open the installation directory for updates",
                ))?;
            lock.try_lock()
                .map_err(with_context("Another update is in progress"))?;
            let staging = tempfile::Builder::new()
                .prefix(".meta-harness-update-")
                .tempdir_in(install_dir)?;
            println!("Downloading and verifying Meta-Harness {version}…");
            let binary = staging.path().join(&asset.name);
            download(&http, &asset, &binary, DOWNLOAD_TIMEOUT).await?;
            std::fs::set_permissions(&binary, std::fs::metadata(&exe)?.permissions())?;
            replace_installed_binary(&exe, &binary, staging)?;
            println!(
                "Updated to {version}. Quit and reopen any running Meta-Harness instance to use it."
            );
        }
    }
    Ok(())
}

#[cfg(not(windows))]
fn replace_installed_binary(exe: &Path, binary: &Path, _staging: tempfile::TempDir) -> Result<()> {
    std::fs::rename(binary, exe).map_err(with_context("Could not replace the installed executable"))
}

#[cfg(windows)]
fn replace_installed_binary(exe: &Path, binary: &Path, staging: tempfile::TempDir) -> Result<()> {
    let backup = staging.path().join("previous.exe");
    std::fs::rename(exe, &backup).map_err(with_context(
        "Could not move the installed executable. Close Meta-Harness and try again",
    ))?;
    if let Err(error) = std::fs::rename(binary, exe) {
        if let Err(rollback) = std::fs::rename(&backup, exe) {
            let saved = staging.keep().join("previous.exe");
            return Err(ReleaseError::Invalid(format!(
                "Could not install the update ({error}) or restore the previous executable ({rollback}). It was saved at {}",
                saved.display()
            )));
        }
        return Err(with_context(
            "Could not install the update. The previous executable was restored",
        )(error));
    }
    if let Err(error) = self_replace::self_delete_at(&backup) {
        let saved = staging.keep();
        eprintln!(
            "The update succeeded. Windows could not clean up the previous executable at {} ({error}).",
            saved.display()
        );
    }
    Ok(())
}

/// The desktop main process calls this with the version the user selected in About.
pub async fn stage_desktop_update(expected_version: &str) -> Result<PathBuf> {
    require_release_build()?;
    let http = github_client()?;
    let current = Version::parse(VERSION)?;
    let filename = artifact_name(
        ArtifactKind::Desktop,
        std::env::consts::OS,
        std::env::consts::ARCH,
    )
    .ok_or_else(|| {
        ReleaseError::Invalid("Desktop updates are unavailable on this platform.".into())
    })?;
    let release = latest_release(&http).await?;
    let (report, asset) = inspect_release(release.as_ref(), &current, &filename)?;
    if report.latest_version.as_deref() != Some(expected_version) {
        return Err(ReleaseError::Invalid(
            "The GitHub release changed. Check for updates again.".into(),
        ));
    }
    let asset = asset.ok_or_else(|| {
        ReleaseError::Invalid("A verified desktop installer is unavailable".into())
    })?;
    let staging = tempfile::Builder::new()
        .prefix("meta-harness-update-")
        .tempdir()?;
    // On macOS the system temporary directory can be rooted at the /var alias.
    // Resolve our own directory before passing the installer to scoped file APIs.
    let destination = mh_core::normalize_path(staging.path())?.join(&asset.name);
    #[cfg(target_os = "macos")]
    let staged = if filename == "meta-harness-desktop-macos-arm64.dmg"
        && let Some(release) = &release
    {
        macos_update::stage(&http, release, &current, &destination).await
    } else {
        false
    };
    #[cfg(not(target_os = "macos"))]
    let staged = false;
    if !staged {
        download(&http, &asset, &destination, DOWNLOAD_TIMEOUT).await?;
    }
    let _ = staging.keep();
    Ok(destination)
}

pub fn install_cli(bin_dir: Option<PathBuf>) -> Result<()> {
    require_release_build()?;
    let source = std::env::current_exe()?;
    ensure_standalone_executable(&source)?;
    let dest = install_path(bin_dir)?;
    let dir = dest
        .parent()
        .ok_or_else(|| ReleaseError::Invalid("Invalid installation directory".into()))?;
    std::fs::create_dir_all(dir)?;
    if dest.exists() && dunce::canonicalize(&source)? == dunce::canonicalize(&dest)? {
        println!("Meta-Harness is already installed at {}", dest.display());
        return Ok(());
    }
    let staged = tempfile::NamedTempFile::new_in(dir)?;
    std::fs::copy(&source, staged.path())?;
    staged.persist_noclobber(&dest).map_err(|error| {
        with_context(format!(
            "Could not install to {}. Use `meta-harness update` for an existing installation.",
            dest.display()
        ))(error)
    })?;
    println!("Installed Meta-Harness at {}", dest.display());
    if !std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path)
            .any(|entry| dunce::canonicalize(entry).ok() == dunce::canonicalize(dir).ok())
    }) {
        println!(
            "Add {} to PATH to run `meta-harness` by name.",
            dir.display()
        );
    }
    Ok(())
}

pub fn uninstall_cli(bin_dir: Option<PathBuf>) -> Result<()> {
    require_release_build()?;
    let exe = std::env::current_exe()?;
    ensure_standalone_executable(&exe)?;
    let installed = install_path(bin_dir)?;
    if dunce::canonicalize(&installed).ok().as_ref() != Some(&dunce::canonicalize(&exe)?) {
        return Err(ReleaseError::Invalid(format!(
            "Run `uninstall` from the installed executable at {}",
            installed.display()
        )));
    }
    self_replace::self_delete()
        .map_err(with_context("Could not remove the installed executable"))?;
    println!(
        "Removed Meta-Harness from {}. Sessions and settings were kept.",
        installed.display()
    );
    Ok(())
}

fn install_path(bin_dir: Option<PathBuf>) -> Result<PathBuf> {
    let default_bin = || {
        if cfg!(windows) {
            dirs::data_local_dir().map(|base| base.join("meta-harness-cli").join("bin"))
        } else {
            dirs::home_dir().map(|base| base.join(".local").join("bin"))
        }
    };
    let dir = bin_dir.or_else(default_bin).ok_or_else(|| {
        ReleaseError::Invalid(
            "Pass --bin-dir to choose a user-writable installation directory".into(),
        )
    })?;
    Ok(dir.join(if cfg!(windows) {
        "meta-harness.exe"
    } else {
        "meta-harness"
    }))
}

fn ensure_standalone_executable(exe: &Path) -> Result<()> {
    // The bundled Rust process is owned by the Electron installer.
    if exe.parent().and_then(Path::parent).is_some_and(|parent| {
        parent
            .file_name()
            .is_some_and(|part| part.eq_ignore_ascii_case("resources"))
            && parent.join("app.asar").is_file()
    }) {
        return Err(ReleaseError::Invalid(
            "Use Settings → About to update a desktop installation.".into(),
        ));
    }
    Ok(())
}

fn require_release_build() -> Result<()> {
    if !is_release_build() {
        return Err(ReleaseError::Invalid(
            "Run this command from a Meta-Harness release build.".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_selects_verified_assets_from_a_newer_stable_release() {
        let parse = |tag: &str, filename: &str, digest: Option<&str>| GithubRelease {
            tag_name: tag.into(),
            draft: false,
            prerelease: false,
            assets: vec![GithubAsset {
                name: filename.into(),
                size: 5,
                state: "uploaded".into(),
                digest: digest.map(str::to_string),
            }],
        };
        let name = artifact_name(ArtifactKind::Cli, "windows", "x86_64").unwrap();
        let mac = artifact_name(ArtifactKind::Desktop, "macos", "aarch64").unwrap();
        assert_eq!(mac, "meta-harness-desktop-macos-arm64.dmg");
        let good_digest = format!("sha256:{}", "ab".repeat(32));
        let current = Version::parse("0.5.9").unwrap();
        for (release, expected) in [
            (None, UpdateStatus::NoRelease),
            (
                Some(parse("v0.5.8", &name, Some(&good_digest))),
                UpdateStatus::Current,
            ),
            (
                Some(parse("v0.5.10", &name, None)),
                UpdateStatus::MissingAsset,
            ),
            (
                Some(parse("v0.5.10", &mac, Some(&good_digest))),
                UpdateStatus::MissingAsset,
            ),
            (
                Some(parse("v0.5.10", &name, Some("sha256:invalid"))),
                UpdateStatus::MissingAsset,
            ),
            (
                Some(parse("v0.5.10", &name, Some(&good_digest))),
                UpdateStatus::Available,
            ),
        ] {
            let (report, asset) = inspect_release(release.as_ref(), &current, &name).unwrap();
            assert_eq!(report.status, expected);
            assert_eq!(asset.is_some(), expected == UpdateStatus::Available);
        }
        assert!(
            inspect_release(
                Some(&parse("v0.6.0-beta.1", &name, Some(&good_digest))),
                &current,
                &name
            )
            .is_err()
        );
        let appx = artifact_name(ArtifactKind::Desktop, "windows", "x86_64").unwrap();
        let bundle = format!("{appx}bundle");
        let (report, asset) = inspect_release(
            Some(&parse("v0.5.10", &bundle, Some(&good_digest))),
            &current,
            &appx,
        )
        .unwrap();
        assert_eq!(report.status, UpdateStatus::Available);
        assert!(asset.unwrap().url.ends_with(&bundle));
    }

    #[test]
    fn failed_replacement_keeps_the_installed_binary() {
        let install_dir = tempfile::tempdir().unwrap();
        let staging = tempfile::tempdir_in(install_dir.path()).unwrap();
        let destination = install_dir.path().join("meta-harness.exe");
        std::fs::write(&destination, "previous release").unwrap();
        let missing_binary = staging.path().join("missing.exe");

        assert!(replace_installed_binary(&destination, &missing_binary, staging).is_err());
        assert_eq!(
            std::fs::read_to_string(destination).unwrap(),
            "previous release"
        );
    }
}

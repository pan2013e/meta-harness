use std::{
    collections::HashSet,
    io,
    path::{Path as FsPath, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};

use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{get, post},
};
use mh_acp::platform::{ProcessTreeGuard, prepare_isolated_command};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::{process::Command, sync::Mutex};

use crate::{
    AppState,
    routes::{ApiResult, err_resp},
};

const CATALOG: &str = "/etc/meta-harness/packages.json";
const BUNDLED_CATALOG: &str = "/usr/local/share/meta-harness/deployment/deploy/packages.json";
const PIXI: &str = "/usr/local/bin/pixi";
const PIXI_HOME: &str = "/home/node/.pixi";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Package {
    name: String,
    executable: String,
}

impl Package {
    fn bundled_binary(&self) -> bool {
        [&self.name, &self.executable].iter().any(|name| {
            matches!(
                name.as_str(),
                "meta-harness" | "codex" | "agy" | "claude" | "codex-acp" | "claude-agent-acp"
            )
        })
    }

    fn installed(&self) -> bool {
        PathBuf::from(PIXI_HOME)
            .join("bin")
            .join(&self.executable)
            .is_file()
    }
}

#[derive(Default)]
struct InstallJob {
    installing: Option<String>,
    error: Option<String>,
}

type Jobs = Arc<Mutex<InstallJob>>;
type ApiError = (StatusCode, Json<Value>);

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/settings/packages", get(status))
        .route("/api/settings/packages/{name}", post(install))
        .layer(Extension(Jobs::default()))
}

fn valid_id(value: &str) -> bool {
    value.len() <= 100
        && value.starts_with(|c: char| c.is_ascii_alphanumeric())
        && value.bytes().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'-' | b'_' | b'.')
        })
}

fn parse_catalog(raw: &[u8]) -> Option<Vec<Package>> {
    let packages: Vec<Package> = serde_json::from_slice(raw).ok()?;
    let mut names = HashSet::new();
    let mut commands = HashSet::new();
    for pkg in &packages {
        if !valid_id(&pkg.name)
            || !valid_id(&pkg.executable)
            || !names.insert(&pkg.name)
            || !commands.insert(&pkg.executable)
        {
            return None;
        }
    }
    Some(packages)
}

async fn catalog(state: &AppState) -> Result<Vec<Package>, ApiError> {
    if state.auth.workspace_root.is_none() {
        return Err(err_resp(
            StatusCode::FORBIDDEN,
            "Package installation requires the remote container.",
        ));
    }
    let explicit = std::env::var_os("MH_PACKAGE_ALLOWLIST").filter(|path| !path.is_empty());
    let path = explicit
        .as_deref()
        .map_or_else(|| FsPath::new(CATALOG), FsPath::new);
    let bundled = explicit.is_none().then_some(FsPath::new(BUNDLED_CATALOG));
    let raw = read_catalog(path, bundled).await.map_err(|error| {
        tracing::warn!(path = %path.display(), ?bundled, %error, "Could not read the package allowlist");
        err_resp(
            StatusCode::SERVICE_UNAVAILABLE,
            "Cannot read the package allowlist. Check the Docker allowlist mount.",
        )
    })?;
    parse_catalog(&raw).ok_or_else(|| {
        err_resp(
            StatusCode::SERVICE_UNAVAILABLE,
            "Invalid package allowlist. Check package names and executable names.",
        )
    })
}

async fn read_catalog(path: &FsPath, bundled: Option<&FsPath>) -> io::Result<Vec<u8>> {
    match (tokio::fs::read(path).await, bundled) {
        (Err(error), Some(bundled)) if error.kind() == io::ErrorKind::NotFound => {
            tokio::fs::read(bundled).await
        }
        (result, _) => result,
    }
}

async fn status(
    State(state): State<AppState>,
    Extension(jobs): Extension<Jobs>,
) -> ApiResult<Value> {
    let packages = catalog(&state)
        .await?
        .into_iter()
        .filter(|p| !p.bundled_binary())
        .map(|p| {
            json!({
                "name":p.name,"executable":p.executable,"installed":p.installed()
            })
        })
        .collect::<Vec<_>>();
    let job = jobs.lock().await;
    Ok(Json(
        json!({"packages":packages,"installing":job.installing,"error":job.error}),
    ))
}

async fn install(
    State(state): State<AppState>,
    Extension(jobs): Extension<Jobs>,
    Path(name): Path<String>,
) -> ApiResult<Value> {
    let pkg = catalog(&state)
        .await?
        .into_iter()
        .find(|p| p.name == name)
        .ok_or_else(|| {
            err_resp(
                StatusCode::NOT_FOUND,
                "Package is outside the configured allowlist.",
            )
        })?;
    if pkg.bundled_binary() {
        return Err(err_resp(
            StatusCode::FORBIDDEN,
            "This program is updated with the Docker image.",
        ));
    }
    {
        let mut job = jobs.lock().await;
        if job.installing.is_some() {
            return Err(err_resp(
                StatusCode::CONFLICT,
                "A package installation is in progress.",
            ));
        }
        job.error = None;
        if pkg.installed() {
            return Ok(Json(json!({"installed":true})));
        }
        job.installing = Some(name);
    }
    tokio::spawn(async move {
        let result = install_with_pixi(&pkg).await;
        let mut job = jobs.lock().await;
        job.error = result
            .err()
            .map(|e| format!("Could not install {}. {e}", pkg.name));
        job.installing = None;
    });
    Ok(Json(json!({"started":true})))
}

async fn install_with_pixi(pkg: &Package) -> Result<(), &'static str> {
    let binary = which::which(PIXI).map_err(|_| "Pixi is missing from the image.")?;
    let mut cmd = Command::new(binary);
    cmd.args([
        "global",
        "install",
        "--channel",
        "https://conda.anaconda.org/conda-forge",
        "--expose",
        &pkg.executable,
        &pkg.name,
    ])
    .current_dir("/home/node")
    .env("PIXI_HOME", PIXI_HOME)
    .stdin(Stdio::null())
    .kill_on_drop(true);
    prepare_isolated_command(&mut cmd);
    let mut child = cmd.spawn().map_err(|_| "Could not launch Pixi.")?;
    let _guard = ProcessTreeGuard::attach(&child);
    let status = tokio::time::timeout(Duration::from_secs(600), child.wait())
        .await
        .map_err(|_| "The install timed out.")?
        .map_err(|_| "Could not read the installer status.")?;
    if status.success() && pkg.installed() {
        Ok(())
    } else {
        Err("See the container log for Pixi diagnostics.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn missing_legacy_bind_uses_bundled_catalog_but_explicit_override_stays_required() {
        let root = tempfile::tempdir().unwrap();
        let mounted = root.path().join("packages.json");
        let bundle = root.path().join("bundled.json");
        let defaults = br#"[{"name":"fzf","executable":"fzf"}]"#;
        let custom = br#"[{"name":"jq","executable":"jq"}]"#;
        std::fs::write(&bundle, defaults).unwrap();

        assert_eq!(
            read_catalog(&mounted, Some(&bundle)).await.unwrap(),
            defaults
        );
        assert_eq!(
            read_catalog(&mounted, None).await.unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        std::fs::create_dir(&mounted).unwrap();
        assert!(read_catalog(&mounted, Some(&bundle)).await.is_err());
        std::fs::remove_dir(&mounted).unwrap();
        std::fs::write(&mounted, custom).unwrap();
        assert_eq!(read_catalog(&mounted, Some(&bundle)).await.unwrap(), custom);
    }

    #[test]
    fn catalog_accepts_only_literal_unique_packages_and_commands() {
        assert!(
            Package {
                name: "example".into(),
                executable: "agy".into()
            }
            .bundled_binary()
        );
        assert!(
            !Package {
                name: "fzf".into(),
                executable: "fzf".into()
            }
            .bundled_binary()
        );
        assert!(parse_catalog(br#"[{"name":"sqlite","executable":"sqlite3"}]"#).is_some());
        for name in [
            "-x",
            "../bin",
            "a/b",
            "a b",
            "a;id",
            "https://example.test",
            "",
            "pkg=5",
        ] {
            assert!(!valid_id(name));
        }
        assert!(
            parse_catalog(br#"[{"name":"a","executable":"cli"},{"name":"b","executable":"cli"}]"#)
                .is_none()
        );
    }
}

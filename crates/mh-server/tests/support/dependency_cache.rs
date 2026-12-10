use super::{Path, ScopedIo, WorkerScope, linux_scope_available};
use mh_acp::{FsIsolationPolicy, SharedToolCache};
use std::{fs, net::SocketAddr, path::PathBuf, time::Duration};
use tokio::io::AsyncReadExt;

const TOKEN: &str = "offline-npm-fixture-token";
const NODE_PACKAGE: &str = "mh-cache-fixture";

struct CacheFixture {
    _directory: tempfile::TempDir,
    data: PathBuf,
    project: PathBuf,
    shared: PathBuf,
}

impl CacheFixture {
    fn new(ecosystem: &str) -> Self {
        let directory = tempfile::tempdir_in(dirs::home_dir().unwrap()).unwrap();
        let root = dunce::canonicalize(directory.path()).unwrap();
        let data = root.join("data");
        let project = root.join("project");
        let shared = data.join("worker-caches/shared/proj_fixture");
        for path in [project.clone(), shared.join(ecosystem)] {
            fs::create_dir_all(path).unwrap();
        }
        Self {
            _directory: directory,
            data,
            project,
            shared,
        }
    }

    fn checkout(&self, worker: &str) -> (PathBuf, PathBuf) {
        let checkout = self.project.join(worker);
        let cache = self.data.join("worker-caches").join(worker);
        for path in [&checkout, &cache] {
            fs::create_dir_all(path).unwrap();
        }
        (checkout, cache)
    }

    async fn run(
        &self,
        tool_root: &Path,
        worker: (PathBuf, PathBuf),
        script: &str,
        args: &[String],
        env: &[(String, String)],
    ) -> String {
        let (checkout, cache) = worker;
        let scope = WorkerScope::start(Path::new(env!("CARGO_BIN_EXE_meta-harness"))).unwrap();
        let policy = FsIsolationPolicy {
            read_only_workspace: false,
            workspace_root: self.project.clone(),
            workspace_boundaries: vec![self.project.clone()],
            writable_worktree: Some(checkout.clone()),
            // Packaged executables already have read access through the system
            // grants. Grant a profile only for tools installed in the test home.
            allowed_profile_dir: (!tool_root.starts_with("/usr") && !tool_root.starts_with("/opt"))
                .then(|| tool_root.to_owned()),
            data_dir: self.data.clone(),
            git_common_dir: None,
            worktree_git_dir: None,
            harness_home: None,
            harness_scratch: None,
            ssh_config_dir: None,
            worker_git: None,
            github: None,
            tool_cache: Some(cache),
            shared_tool_cache: Some(SharedToolCache {
                root: self.shared.clone(),
                unverified: false,
                compiled: false,
            }),
        };
        let mut command = vec!["-ec".into(), script.into(), "cache-fixture".into()];
        command.extend_from_slice(args);
        let ScopedIo {
            mut child,
            mut stdout,
            mut stderr,
            ..
        } = scope
            .spawn_with_policy("/bin/sh".as_ref(), command, checkout, env, Some(&policy))
            .await
            .unwrap();
        let mut out = String::new();
        let mut errors = String::new();
        let (code, _, _) = tokio::time::timeout(Duration::from_secs(120), async {
            tokio::try_join!(
                child.wait(),
                stdout.read_to_string(&mut out),
                stderr.read_to_string(&mut errors),
            )
        })
        .await
        .expect("package manager timed out")
        .unwrap();
        assert_eq!(code, 0, "{script}\n{out}\n{errors}");
        out
    }
}

fn test_tool(name: &str) -> Option<PathBuf> {
    if !linux_scope_available() {
        return None;
    }
    match which::which(name) {
        Ok(path) => Some(dunce::canonicalize(path).unwrap()),
        Err(error) if std::env::var_os("MH_REQUIRE_DEPENDENCY_CACHE_TOOLS").is_some() => {
            panic!("The dependency cache tests require {name}: {error}")
        }
        Err(_) => None,
    }
}

fn bin_path(bin: &Path) -> (String, String) {
    let mut paths = vec![bin.to_owned()];
    paths.extend(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    ));
    (
        "PATH".into(),
        std::env::join_paths(paths).unwrap().into_string().unwrap(),
    )
}

async fn npm_registry(archive: Vec<u8>) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    use axum::{Json, Router, routing};
    use base64::{Engine, engine::general_purpose::STANDARD};
    use ring::digest::{SHA512, digest};
    use serde_json::json;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let metadata = json!({
        "name": NODE_PACKAGE,
        "dist-tags": { "latest": "1.0.0" },
        "versions": { "1.0.0": {
            "name": NODE_PACKAGE, "version": "1.0.0",
            "dist": {
                "tarball": format!("http://{addr}/fixture.tgz"),
                "integrity": format!("sha512-{}", STANDARD.encode(digest(&SHA512, &archive))),
            }
        }}
    });
    let app = Router::new()
        .route(
            "/-/v1/login",
            routing::post(move || async move {
                Json(json!({
                    "loginUrl": format!("http://{addr}/login"),
                    "doneUrl": format!("http://{addr}/token"),
                }))
            }),
        )
        .route(
            "/token",
            routing::get(|| async { Json(json!({ "token": TOKEN })) }),
        )
        .route("/fixture.tgz", routing::get(move || async move { archive }))
        .route(
            &format!("/{NODE_PACKAGE}"),
            routing::get(move || async move { Json(metadata) }),
        );
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (addr, task)
}

#[tokio::test]
async fn npm_cached_install_works_offline_and_login_stays_private() {
    let Some(node) = test_tool("node") else {
        return;
    };
    let Some(npm) = test_tool("npm") else { return };
    let fixture = CacheFixture::new("npm");
    let (first, home) = fixture.checkout("first");
    let (second, other_home) = fixture.checkout("second");
    let env = [bin_path(node.parent().unwrap())];
    let arg = npm.to_string_lossy().into_owned();
    let toolchain = node.parent().unwrap().parent().unwrap();
    let entry = first.join("package");
    fs::create_dir_all(&entry).unwrap();
    fs::write(
        entry.join("package.json"),
        format!(r#"{{"name":"{NODE_PACKAGE}","version":"1.0.0","main":"index.js"}}"#),
    )
    .unwrap();
    fs::write(entry.join("index.js"), "module.exports = 65;").unwrap();
    for checkout in [&first, &second] {
        fs::write(
            checkout.join("package.json"),
            r#"{"name":"workspace","version":"1.0.0"}"#,
        )
        .unwrap();
        fs::write(checkout.join("package-lock.json"), "{}").unwrap();
    }
    fixture
        .run(
            toolchain,
            (first.clone(), home.clone()),
            "tar -czf fixture.tgz package",
            &[],
            &[],
        )
        .await;
    let (registry, server) = npm_registry(fs::read(first.join("fixture.tgz")).unwrap()).await;
    let registry = format!("http://{registry}");
    fixture
        .run(
            toolchain,
            (first.clone(), home.clone()),
            r#"
                export npm_config_registry="$2/"
                node "$1" login --auth-type=web --no-browser >&2
                node "$1" install mh-cache-fixture@1.0.0 --save-exact --no-audit --ignore-scripts
                node -e 'if (require("mh-cache-fixture") !== 65) process.exit(1)'
            "#,
            &[arg.clone(), registry],
            &env,
        )
        .await;
    server.abort();
    server.await.unwrap_err();
    for name in ["package.json", "package-lock.json"] {
        fs::copy(first.join(name), second.join(name)).unwrap();
    }
    fixture
        .run(
            toolchain,
            (second.clone(), other_home.clone()),
            r#"
                node "$1" ci --offline --no-audit --ignore-scripts
                node -e 'if (require("mh-cache-fixture") !== 65) process.exit(1)'
            "#,
            &[arg],
            &env,
        )
        .await;
    assert!(
        fs::read_to_string(home.join("npmrc"))
            .unwrap()
            .contains(TOKEN)
    );
    assert!(!other_home.join("npmrc").exists());
    assert!(!fixture.shared.join("npm/npmrc").exists());
    assert!(fixture.shared.join("npm/_cacache").is_dir());
    assert!(
        fs::read_to_string(second.join("package-lock.json"))
            .unwrap()
            .contains("integrity")
    );
}

#[tokio::test]
async fn go_build_reuses_modules_in_a_second_worker_without_a_proxy() {
    let Some(go) = test_tool("go") else { return };
    let fixture = CacheFixture::new("go");
    let (first, first_cache) = fixture.checkout("first");
    let (second, second_cache) = fixture.checkout("second");
    let toolchain = go.parent().unwrap().parent().unwrap();
    let stdlib = dunce::canonicalize(toolchain.join("src")).unwrap();
    let toolchain = toolchain
        .ancestors()
        .find(|root| stdlib.starts_with(root))
        .unwrap();
    let env = [
        ("GOTOOLCHAIN".into(), "local".into()),
        ("GOSUMDB".into(), "off".into()),
        ("GOENV".into(), "off".into()),
        ("GO111MODULE".into(), "on".into()),
        ("CGO_ENABLED".into(), "0".into()),
    ];
    for path in [&first, &second] {
        fs::write(
            path.join("go.mod"),
            "module example.test/workspace\n\ngo 1.24\n\nrequire example.test/shared v1.0.0\n",
        )
        .unwrap();
        fs::write(path.join("go.sum"), "").unwrap();
        fs::write(
            path.join("main.go"),
            "package main\nimport \"example.test/shared\"\nfunc main() { println(shared.Value) }\n",
        )
        .unwrap();
    }
    let proxy = first.join("proxy");
    fs::create_dir_all(proxy.join("example.test/shared/@v")).unwrap();
    fixture
        .run(
            toolchain,
            (first.clone(), first_cache),
            r#"
                python3 - <<'PY'
import pathlib, zipfile
module = pathlib.Path('proxy/example.test/shared/@v')
manifest = 'module example.test/shared\n\ngo 1.24\n'
(module / 'v1.0.0.mod').write_text(manifest)
(module / 'v1.0.0.info').write_text('{"Version":"v1.0.0","Time":"2020-01-01T00:00:00Z"}')
with zipfile.ZipFile(module / 'v1.0.0.zip', 'w') as archive:
    archive.writestr('example.test/shared@v1.0.0/go.mod', manifest)
    archive.writestr('example.test/shared@v1.0.0/shared.go', 'package shared\nconst Value = 65\n')
PY
                export GOPROXY="file://$2"
                "$1" mod download
                "$1" build -mod=mod .
            "#,
            &[
                go.to_string_lossy().into_owned(),
                proxy.to_string_lossy().into_owned(),
            ],
            &env,
        )
        .await;
    fs::copy(first.join("go.sum"), second.join("go.sum")).unwrap();
    fixture
        .run(
            toolchain,
            (second.clone(), second_cache),
            r#"export GOPROXY=off; "$1" build -mod=readonly ."#,
            &[go.to_string_lossy().into_owned()],
            &env,
        )
        .await;
    assert!(second.join("workspace").is_file());
    assert!(
        fixture
            .shared
            .join("go/cache/download/example.test/shared/@v/v1.0.0.zip")
            .is_file()
    );
}

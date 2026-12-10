use super::*;

#[tokio::test]
async fn cargo_seed_reuses_dependency_artifacts_across_private_homes() {
    let Some(toolchain) = std::env::var_os("MH_TEST_REFLINK_CARGO") else {
        return;
    };
    use mh_core::dependency_cache::connect_cargo_cache;
    use std::process::Stdio;

    let fixture = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(fixture.path()).unwrap();
    let project = root.join("project");
    let dependency = root.join("dependency");
    let downloads = root.join("downloads");
    let source_home = root.join("first-home");
    let worker_home = root.join("second-home");
    for path in [
        project.join("src"),
        dependency.join("src"),
        downloads.join("registry"),
        downloads.join("git"),
        source_home.clone(),
        worker_home.clone(),
    ] {
        std::fs::create_dir_all(path).unwrap();
    }
    connect_cargo_cache(&source_home, &downloads).unwrap();
    connect_cargo_cache(&worker_home, &downloads).unwrap();
    init_git_repo(&dependency).await.unwrap();
    git_change(&dependency, &["config", "user.name", "Fixture"])
        .await
        .unwrap();
    git_change(&dependency, &["config", "user.email", "fixture@local"])
        .await
        .unwrap();
    std::fs::write(
        dependency.join("Cargo.toml"),
        "[package]\nname = \"seed-dependency\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .unwrap();
    std::fs::write(dependency.join("src/lib.rs"), "pub fn value() -> u8 { 1 }").unwrap();
    git_change(&dependency, &["add", "."]).await.unwrap();
    git_change(&dependency, &["commit", "-qm", "Add fixture dependency"])
        .await
        .unwrap();

    let source = reqwest::Url::from_file_path(&dependency).unwrap();
    init_git_repo(&project).await.unwrap();
    git_change(&project, &["config", "user.name", "Fixture"])
        .await
        .unwrap();
    git_change(&project, &["config", "user.email", "fixture@local"])
        .await
        .unwrap();
    std::fs::write(project.join(".gitignore"), "target/\n").unwrap();
    std::fs::write(
        project.join("Cargo.toml"),
        format!("[package]\nname = \"seed-workspace\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[dependencies]\nseed-dependency = {{ git = {:?} }}\n", source.as_str()),
    ).unwrap();
    std::fs::write(
        project.join("src/lib.rs"),
        "pub fn one() -> u8 { seed_dependency::value() }",
    )
    .unwrap();
    git_change(&project, &["add", "."]).await.unwrap();
    git_change(&project, &["commit", "-qm", "Add fixture workspace"])
        .await
        .unwrap();
    let integration = create_session_integration_worktree(&project, "seed")
        .await
        .unwrap();
    let cargo = Path::new(&toolchain);
    async fn build(cargo: &Path, home: &Path, worktree: &Path, args: &[&str]) -> String {
        let mut command = tokio::process::Command::new(cargo);
        command
            .current_dir(worktree)
            .env("CARGO_HOME", home)
            .env("CARGO_TARGET_DIR", worktree.join("target"))
            .env("CARGO_PROFILE_DEV_TRIM_PATHS", "all")
            .env("CARGO_NET_GIT_FETCH_WITH_CLI", "false")
            .env("RUSTC", cargo.with_file_name("rustc"))
            .env_remove("RUSTC_WRAPPER")
            .env_remove("RUSTFLAGS")
            .env_remove("CARGO_ENCODED_RUSTFLAGS")
            .args(["build", "--color", "never", "--verbose"])
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        crate::prepare_isolated_command(&mut command);
        let child = command.spawn().unwrap();
        let _process = crate::platform::ProcessTreeGuard::attach(&child);
        let output = child.wait_with_output().await.unwrap();
        let log = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(output.status.success(), "{log}");
        log
    }
    let first = build(cargo, &source_home, &integration.path, &[]).await;
    assert!(first.contains("Compiling seed-dependency"), "{first}");
    git_change(&integration.path, &["add", "Cargo.lock"])
        .await
        .unwrap();
    git_change(
        &integration.path,
        &["commit", "-qm", "Lock fixture dependency"],
    )
    .await
    .unwrap();
    let marker = integration.path.join("target/reflink-fixture");
    std::fs::write(&marker, "seeded").unwrap();
    let worktree = ensure_member_with_cow(
        &project,
        "seed",
        &integration.branch,
        "fixture",
        CowWorktreeOptions {
            enabled: true,
            seed_dirs: &["target".into()],
        },
    )
    .await
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(worktree.path.join("target/reflink-fixture")).unwrap(),
        "seeded"
    );
    std::fs::write(
        worktree.path.join("src/lib.rs"),
        "pub fn two() -> u8 { seed_dependency::value() + 1 }",
    )
    .unwrap();
    let second = build(
        cargo,
        &worker_home,
        &worktree.path,
        &["--locked", "--offline"],
    )
    .await;
    assert!(second.contains("Fresh seed-dependency"), "{second}");
    assert!(second.contains("Compiling seed-workspace"), "{second}");
}

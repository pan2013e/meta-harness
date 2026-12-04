use std::{
    ffi::OsString,
    fs::{self, File},
    net::{Ipv4Addr, TcpListener},
    path::{Path, PathBuf},
    process::{Output, Stdio},
    sync::Arc,
    time::Duration,
};

use mh_core::{
    PromoteMode,
    process::{ProcessTreeGuard, prepare_process_tree},
};
use tokio::{
    process::{Child, Command},
    time::{sleep, timeout},
};

use crate::{
    MergeOutcome, commit_worktree_if_dirty, get_session_diff, integrate_member_turn,
    prune_session_worktrees, virtual_worktrees,
    worktree::{integration_worktree_path, promote_reviewed_session},
};

use super::{
    RemotePath, SshEndpoint, SshRemoteSource, ensure_integration, ensure_member,
    has_checkout_under, quote, repositories, unregister,
};

const SESSION: &str = "real-openssh";
const MEMBER: &str = "fixture";
const STARTUP: Duration = Duration::from_secs(15);
const FIXTURE: Duration = Duration::from_secs(120);
const PATH: &str = "/usr/bin:/bin";

struct Tools {
    sshd: PathBuf,
    ssh: PathBuf,
    keygen: PathBuf,
}

impl Tools {
    fn find() -> Result<Self, &'static str> {
        // SAFETY: geteuid reads the current process identity and takes no arguments.
        if unsafe { libc::geteuid() } == 0 {
            return Err("run the loopback SSH fixture as a non-root user");
        }
        if Path::new("/etc/ssh/sshrc").exists() {
            return Err("the fixture requires a host without a system SSH session startup script");
        }
        Ok(Self {
            sshd: which::which("sshd")
                .or_else(|_| which::which("/usr/sbin/sshd"))
                .map_err(|_| "install the packaged OpenSSH server (sshd)")?,
            ssh: which::which("/usr/bin/ssh").map_err(|_| "install OpenSSH client (ssh)")?,
            keygen: which::which("/usr/bin/ssh-keygen")
                .map_err(|_| "install OpenSSH client (ssh-keygen)")?,
        })
    }

    fn sshd_command(&self, home: &Path) -> Command {
        let mut daemon = command(&self.sshd, home);
        // Also support an unpacked OpenSSH package with its matching libraries.
        if let Some(libraries) = std::env::var_os("MH_TEST_SSHD_LIBRARY_PATH") {
            daemon.env("LD_LIBRARY_PATH", libraries);
        }
        daemon
    }
}

fn command(program: impl AsRef<std::ffi::OsStr>, home: &Path) -> Command {
    let mut child = Command::new(program);
    prepare_process_tree(&mut child);
    child
        .env_clear()
        .env("HOME", home)
        .env("LC_ALL", "C")
        .env("PATH", PATH)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    child
}

async fn checked(mut command: Command) -> Output {
    let child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _guard = ProcessTreeGuard::attach(&child);
    let output = timeout(STARTUP, child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert!(
        output.status.success(),
        "{command:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

struct Sshd {
    child: Child,
    guard: ProcessTreeGuard,
    log: PathBuf,
    port: u16,
    username: String,
}

impl Sshd {
    async fn start(tools: &Tools, root: &Path, home: &Path) -> Self {
        for identity in ["host", "client"] {
            let mut keygen = command(&tools.keygen, home);
            keygen
                .args(["-q", "-t", "ed25519", "-N", "", "-f"])
                .arg(root.join(identity));
            checked(keygen).await;
        }
        let mut id = command("/usr/bin/id", home);
        id.arg("-un");
        let output = checked(id).await;
        let user = std::str::from_utf8(&output.stdout).unwrap().trim();
        assert!(
            !user.is_empty()
                && user
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
        );

        let reservation = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = reservation.local_addr().unwrap().port();
        let config = root.join("sshd_config");
        let mut content = format!(
            "AddressFamily inet\nListenAddress 127.0.0.1\nPort {port}\n\
             HostKey {root}/host\nPidFile {root}/sshd.pid\n\
             AuthorizedKeysFile {root}/client.pub\nStrictModes no\nUsePAM no\n\
             AllowUsers {user}\nPermitRootLogin no\nAuthenticationMethods publickey\n\
             PubkeyAuthentication yes\nPasswordAuthentication no\nKbdInteractiveAuthentication no\n\
             DisableForwarding yes\nPermitTTY no\nPermitUserRC no\nLogLevel VERBOSE\n\
             SetEnv HOME={home} XDG_CONFIG_HOME={home} PATH={PATH} LC_ALL=C \
             ENV=/dev/null BASH_ENV=/dev/null GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null\n",
            root = root.display(),
            home = home.display(),
        );
        // OpenSSH 9.8+ split the listener and session executables. Newer packages
        // can also have a separate authentication helper. Use helpers from the
        // same installation if present, including when the package is unpacked.
        let prefix = tools.sshd.parent().and_then(Path::parent).unwrap();
        for (setting, binary) in [
            ("SshdSessionPath", "sshd-session"),
            ("SshdAuthPath", "sshd-auth"),
        ] {
            let helper = prefix.join("lib/openssh").join(binary);
            if helper.is_file() {
                use std::fmt::Write;
                writeln!(content, "{setting} {}", helper.display()).unwrap();
            }
        }
        fs::write(&config, content).unwrap();
        let mut test = tools.sshd_command(home);
        test.args(["-t", "-f"]).arg(&config);
        checked(test).await;

        let log = root.join("sshd.log");
        let mut daemon = tools.sshd_command(home);
        daemon
            .args(["-D", "-e", "-f"])
            .arg(config)
            .stdout(Stdio::null())
            .stderr(File::create(&log).unwrap());
        drop(reservation);
        let child = daemon.spawn().unwrap();
        let guard = ProcessTreeGuard::attach(&child);
        let mut server = Self {
            child,
            guard,
            log,
            port,
            username: user.to_owned(),
        };
        let listening = format!("Server listening on 127.0.0.1 port {port}.");
        let ready = timeout(STARTUP, async {
            loop {
                if server.child.try_wait().unwrap().is_some() {
                    return false;
                }
                if server.diagnostics().contains(&listening) {
                    return true;
                }
                sleep(Duration::from_millis(25)).await;
            }
        })
        .await;
        assert!(
            matches!(ready, Ok(true)),
            "isolated sshd did not listen: {}",
            server.diagnostics()
        );
        server
    }

    fn diagnostics(&self) -> String {
        fs::read_to_string(&self.log).unwrap_or_default()
    }

    async fn stop(&mut self) {
        self.guard.kill_tree();
        timeout(STARTUP, self.child.wait()).await.unwrap().unwrap();
    }
}

fn endpoint(tools: &Tools, server: &Sshd, root: &Path, trust: &str) -> SshEndpoint {
    let config = root.join(format!("ssh_config_{trust}"));
    let known_hosts = root.join(format!("known_hosts_{trust}"));
    let saved_key = match trust {
        "trusted" => Some("host.pub"),
        "mismatched" => Some("client.pub"),
        _ => None,
    };
    let entry = saved_key.map_or_else(String::new, |key| {
        let public = fs::read_to_string(root.join(key)).unwrap();
        format!("[127.0.0.1]:{} {public}", server.port)
    });
    fs::write(&known_hosts, entry).unwrap();
    fs::write(
        &config,
        format!(
            "Host fixture\n HostName 127.0.0.1\n Port {}\n User {}\n\
         IdentityFile {}/client\n IdentitiesOnly yes\n IdentityAgent none\n\
         UserKnownHostsFile {}\n GlobalKnownHostsFile /dev/null\n\
         ControlMaster no\n UpdateHostKeys no\n CheckHostIP no\n",
            server.port,
            server.username,
            root.display(),
            known_hosts.display(),
        ),
    )
    .unwrap();
    SshEndpoint::with_program(
        "fixture",
        &tools.ssh,
        vec![OsString::from("-F"), config.into_os_string()],
    )
    .unwrap()
}

async fn git_fixture(repo: &Path, home: &Path, args: &[&str]) -> Vec<u8> {
    let mut git = command("/usr/bin/git", home);
    git.current_dir(repo)
        .args([
            "-c",
            "user.name=Loopback Fixture",
            "-c",
            "user.email=loopback@example.invalid",
            "-c",
            "commit.gpgSign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args);
    checked(git).await.stdout
}

fn fuse_mounted(path: &Path) -> bool {
    let mountinfo = fs::read_to_string("/proc/self/mountinfo").unwrap();
    mountinfo
        .lines()
        .filter_map(|line| line.split_once(" - "))
        .any(|(target, kind)| {
            target.split_whitespace().nth(4) == path.to_str() && kind.starts_with("fuse")
        })
}

async fn exercise_worktrees(project: &Path, repo: &Path, data: &Path, source: &SshRemoteSource) {
    let integration = ensure_integration(project, SESSION, data).await.unwrap();
    let member = ensure_member(project, SESSION, &integration.branch, MEMBER, data)
        .await
        .unwrap();
    assert!(fuse_mounted(&integration.path));
    assert!(fuse_mounted(&member.path));
    let exclude = tokio::fs::read_to_string(repo.join(".git/info/exclude"))
        .await
        .unwrap();
    assert_eq!(
        exclude
            .lines()
            .filter(|line| *line == ".meta-harness/")
            .count(),
        1
    );

    // Read distinct cold blobs using the real SSH cat-file batch channel.
    assert_eq!(
        tokio::fs::read(member.path.join("seed.txt")).await.unwrap(),
        b"fixture seed\n"
    );
    assert_eq!(
        tokio::fs::read(member.path.join("seed.bin")).await.unwrap(),
        b"\x00\x80\xff seed"
    );
    let payload = (0..=255u8).cycle().take(193 * 1024 + 7).collect::<Vec<_>>();
    tokio::fs::write(member.path.join("payload.bin"), &payload)
        .await
        .unwrap();
    tokio::fs::write(
        member.path.join("seed.txt"),
        b"fixture seed\nloopback SSH change\n",
    )
    .await
    .unwrap();

    let (member_commit, _, touched) =
        commit_worktree_if_dirty(&member.path, MEMBER, "Loopback transfer")
            .await
            .unwrap()
            .unwrap();
    assert!(touched.iter().any(|path| path == "payload.bin"));
    let show = format!(
        "{} show {}",
        mh_vfs::ssh::git(repo.to_str().unwrap()),
        quote(&format!("{member_commit}:payload.bin"))
    );
    assert_eq!(source.run(&show).await.unwrap().checked().unwrap(), payload);
    assert!(!repo.join("payload.bin").exists());

    let integrated = integrate_member_turn(
        &integration.path,
        &integration.branch,
        &member.path,
        &member.branch,
        MEMBER,
        "Loopback transfer",
        false,
    )
    .await
    .unwrap();
    assert!(
        matches!(integrated, MergeOutcome::Clean { merged_sha, .. } if merged_sha == member_commit)
    );
    assert_eq!(
        tokio::fs::read(integration.path.join("payload.bin"))
            .await
            .unwrap(),
        payload
    );
    let report = get_session_diff(
        project,
        &integration.path,
        integration.base_branch.as_deref(),
        Some(&integration.base_commit_sha),
        &integration.branch,
    )
    .await
    .unwrap();
    assert_eq!(report.ahead_commits, 1);
    assert_eq!(report.diff_stat.files_changed, 2);
    assert!(report.unified_diff.contains("+loopback SSH change"));
    assert!(report.project_checkout.blocked_reason.is_none());
    assert_eq!(
        report.project_checkout.head_sha.as_deref(),
        Some(integration.base_commit_sha.as_str())
    );
    assert!(!repo.join("payload.bin").exists());

    let promotion = promote_reviewed_session(
        project,
        integration.base_branch.as_deref().unwrap(),
        &integration.base_commit_sha,
        &integration.branch,
        PromoteMode::Merge,
        report.project_checkout.head_sha.as_deref(),
    )
    .await
    .unwrap();
    assert_eq!(
        promotion.new_head_sha.as_deref(),
        Some(member_commit.as_str())
    );
    let head = source
        .run(&format!(
            "{} rev-parse HEAD",
            mh_vfs::ssh::git(repo.to_str().unwrap())
        ))
        .await
        .unwrap()
        .checked()
        .unwrap();
    assert_eq!(std::str::from_utf8(&head).unwrap().trim(), member_commit);
    assert_eq!(
        tokio::fs::read(repo.join("payload.bin")).await.unwrap(),
        payload
    );
}

#[tokio::test]
async fn ssh_loopback_uses_real_openssh_and_fuse() {
    let required = std::env::var_os("MH_REQUIRE_LOOPBACK_SSH").is_some_and(|value| value == "1");
    let tools = match Tools::find() {
        Ok(tools) => tools,
        Err(missing) => {
            assert!(
                !required,
                "required loopback OpenSSH fixture unavailable: {missing}"
            );
            eprintln!("Optional loopback OpenSSH fixture unavailable: {missing}");
            return;
        }
    };
    if !virtual_worktrees::probe_vfs_driver()
        .available_for_test()
        .unwrap()
    {
        assert!(
            !required,
            "required loopback OpenSSH fixture needs the Linux FUSE driver"
        );
        eprintln!("Optional loopback OpenSSH fixture unavailable: Linux FUSE driver is not usable");
        return;
    }

    let temporary = tempfile::tempdir_in("/tmp").unwrap();
    let root = fs::canonicalize(temporary.path()).unwrap();
    let home = root.join("home");
    let data = root.join("data");
    let repo = root.join("remote 'repo'");
    let project = root.join("project");
    for path in [&home, &repo, &project] {
        fs::create_dir(path).unwrap();
    }
    git_fixture(
        &repo,
        &home,
        &["init", "--initial-branch=main", "--template="],
    )
    .await;
    fs::write(repo.join("seed.txt"), b"fixture seed\n").unwrap();
    fs::write(repo.join("seed.bin"), b"\x00\x80\xff seed").unwrap();
    git_fixture(&repo, &home, &["add", "--", "seed.txt", "seed.bin"]).await;
    git_fixture(&repo, &home, &["commit", "-m", "Isolated loopback fixture"]).await;
    assert!(!repo.join(".git/info").exists());

    let mut server = Sshd::start(&tools, &root, &home).await;
    let untrusted = endpoint(&tools, &server, &root, "untrusted");
    let mismatched = endpoint(&tools, &server, &root, "mismatched");
    let trusted = endpoint(&tools, &server, &root, "trusted");
    let repo_path = repo.to_str().unwrap().to_owned();
    let source = Arc::new(SshRemoteSource::new(trusted.clone(), &repo_path, &data).unwrap());
    assert!(
        repositories()
            .lock()
            .unwrap()
            .insert(
                project.clone(),
                RemotePath {
                    source: source.clone(),
                    path: repo_path.clone(),
                }
            )
            .is_none()
    );
    let mut exercise = tokio::spawn({
        let (project, data, repo, source) =
            (project.clone(), data.clone(), repo.clone(), source.clone());
        let home = home.clone();
        async move {
            let unknown = untrusted.probe_repository(&repo_path).await.unwrap_err();
            assert!(
                unknown.to_string().contains("Host key verification failed"),
                "{unknown}"
            );
            let wrong = SshRemoteSource::new(mismatched, &repo_path, &data).unwrap();
            let mismatch = wrong.run("true").await.unwrap_err();
            assert!(
                mismatch
                    .to_string()
                    .contains("Host key verification failed"),
                "{mismatch}"
            );
            assert_eq!(
                trusted.probe_repository(&repo_path).await.unwrap(),
                repo_path
            );

            let (_, args) = trusted.invocation("true", false);
            assert!(args.iter().any(|arg| arg == "BatchMode=yes"));
            assert!(args.iter().any(|arg| arg == "StrictHostKeyChecking=yes"));
            let first = source
                .run("printf '%s' \"$$\"")
                .await
                .unwrap()
                .checked()
                .unwrap();
            assert!(!first.is_empty() && first.iter().all(u8::is_ascii_digit));
            let second = source
                .run("printf '%s' \"$$\"")
                .await
                .unwrap()
                .checked()
                .unwrap();
            assert_eq!(
                first, second,
                "remote shell process was replaced between control requests"
            );
            let environment = source
                .run("printf '%s\n' \"$HOME\" \"$GIT_CONFIG_GLOBAL\" \"$GIT_CONFIG_NOSYSTEM\"")
                .await
                .unwrap()
                .checked()
                .unwrap();
            assert_eq!(
                environment,
                format!("{}\n/dev/null\n1\n", home.display()).as_bytes()
            );

            exercise_worktrees(&project, &repo, &data, &source).await;
        }
    });
    let result = timeout(FIXTURE, &mut exercise).await;
    if result.is_err() {
        exercise.abort();
        let _ = exercise.await;
    }
    let cleanup = timeout(FIXTURE, prune_session_worktrees(&project, SESSION)).await;
    if !matches!(cleanup, Ok(Ok(()))) {
        // Even if the remote checkout cannot be reached, release any local
        // mounts before the temporary fixture goes away.
        let _ = virtual_worktrees::unmount(&integration_worktree_path(&project, SESSION)).await;
        let _ = virtual_worktrees::unmount(&crate::member_worktree_path(&project, SESSION, MEMBER))
            .await;
    }
    unregister(&project);
    drop(source);
    let diagnostics = server.diagnostics();
    server.stop().await;

    assert!(
        matches!(result, Ok(Ok(()))),
        "loopback exercise failed: {result:?}\n{diagnostics}"
    );
    assert!(
        matches!(cleanup, Ok(Ok(()))),
        "loopback cleanup failed: {cleanup:?}\n{diagnostics}"
    );
    assert!(!has_checkout_under(&project));
    assert!(!fuse_mounted(&integration_worktree_path(&project, SESSION)));
    assert!(!fuse_mounted(&crate::member_worktree_path(
        &project, SESSION, MEMBER
    )));
    assert!(
        !repo
            .join(format!(".meta-harness/worktrees/{SESSION}"))
            .exists()
    );
    let registered = git_fixture(&repo, &home, &["worktree", "list", "--porcelain"]).await;
    assert_eq!(
        std::str::from_utf8(&registered)
            .unwrap()
            .lines()
            .filter(|line| line.starts_with("worktree "))
            .count(),
        1
    );
    assert!(
        git_fixture(
            &repo,
            &home,
            &["for-each-ref", &format!("refs/heads/mh/{SESSION}/")]
        )
        .await
        .is_empty()
    );
    assert_eq!(
        fs::metadata(root.join("known_hosts_untrusted"))
            .unwrap()
            .len(),
        0
    );
}

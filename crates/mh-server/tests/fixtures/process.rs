use clap::{Parser, Subcommand};

mod browser;

type FixtureResult = Result<(), Box<dyn std::error::Error>>;

fn invalid(message: impl Into<String>) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidInput, message.into())
}

#[derive(Parser)]
struct Fixture {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    BrowserServer,
    #[cfg(target_os = "linux")]
    WorkerScope,
    #[cfg(target_os = "linux")]
    #[command(hide = true)]
    PtyChild {
        #[arg(long)]
        guard_signals: bool,
        parent_pid: u32,
        #[arg(last = true, required = true)]
        arguments: Vec<std::ffi::OsString>,
    },
    MockAgent {
        #[arg(long)]
        no_fork: bool,
    },
    Conversations {
        #[command(subcommand)]
        operation: ConversationOperation,
    },
    McpBridge {
        #[arg(long)]
        url: String,
        #[arg(long)]
        session: String,
        #[arg(long)]
        caller: String,
    },
    VfsFsmonitor {
        #[arg(long)]
        url: String,
        #[arg(long)]
        mount: String,
        version: u8,
        since: String,
    },
}

#[derive(Subcommand)]
enum ConversationOperation {
    List {
        #[arg(long)]
        limit: usize,
    },
    Clean {
        #[arg(long)]
        yes: bool,
        ids: Vec<uuid::Uuid>,
    },
}

fn mock_conversation_operation(operation: ConversationOperation) -> FixtureResult {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .ok_or_else(|| invalid("missing CLI home"))?;
    let root = std::path::PathBuf::from(home).join(".gemini/fixture-conversations");
    if !root.join(".fixture").is_file() {
        return Err(invalid("missing isolated fixture").into());
    }
    match operation {
        ConversationOperation::List { limit: 0 } => {
            let ids: Vec<_> = std::fs::read_dir(root)?
                .flatten()
                .filter_map(|e| uuid::Uuid::parse_str(e.file_name().to_str()?).ok())
                .collect();
            println!("Saved conversations: {} (total 0 KB)", ids.len());
            for id in ids {
                println!("{id}  0 KB  fixture  idle");
            }
        }
        ConversationOperation::Clean { yes: true, ids } if !ids.is_empty() => {
            for id in ids {
                std::fs::remove_file(root.join(id.to_string()))?;
            }
        }
        _ => return Err(invalid("unexpected cleaner arguments").into()),
    }
    Ok(())
}

// Release packaging builds only `meta-harness`. CI uses this fixture for subprocess tests,
// including on hosted Windows runners whose process tokens are already elevated.
#[tokio::main]
async fn main() -> FixtureResult {
    let args = std::env::args_os().skip(1).collect::<Vec<_>>();
    if args.first().is_some_and(|arg| arg == "mock-ssh")
        || args.first().is_some_and(|arg| arg == "-T" || arg == "-tt")
    {
        return run_mock_ssh(&args).await;
    }
    match Fixture::parse().command {
        Commands::BrowserServer => browser::serve().await,
        #[cfg(target_os = "linux")]
        Commands::WorkerScope => {
            use std::os::unix::process::CommandExt;

            // Preserve the scope control socket and PID. Only this test process
            // supplies the ambient values, never the parent test runner.
            let mut command =
                std::process::Command::new(std::env::current_exe()?.with_file_name("meta-harness"));
            for (name, fallback) in [("PATH", "/usr/local/bin:/usr/bin:/bin"), ("HOME", "/tmp")] {
                if std::env::var_os(name).is_none_or(|value| value.is_empty()) {
                    command.env(name, fallback);
                }
            }
            Err(command
                .arg("worker-scope")
                .env("LANG", "C.UTF-8")
                .env("MH_TEST_AMBIENT_SECRET", "do-not-leak")
                .exec()
                .into())
        }
        #[cfg(target_os = "linux")]
        Commands::PtyChild {
            guard_signals,
            parent_pid,
            arguments,
        } => {
            if guard_signals {
                mh_acp::signal_scope::guard_current_process()?;
            }
            mh_server::pty::exec_pty_shell(parent_pid, &arguments).map_err(Into::into)
        }
        Commands::MockAgent { no_fork } => {
            mh_acp::mock_agent::run_mock_acp_agent_stdio(!no_fork).await;
            Ok(())
        }
        Commands::Conversations { operation } => mock_conversation_operation(operation),
        Commands::McpBridge {
            url,
            session,
            caller,
        } => Ok(mh_server::mcp_bridge::run_mcp_bridge(url, session, caller).await?),
        Commands::VfsFsmonitor {
            url,
            mount,
            version,
            since,
        } => mh_server::vfs_monitor::run(&url, &mount, version, &since)
            .await
            .map_err(Into::into),
    }
}

async fn run_mock_ssh(args: &[std::ffi::OsString]) -> FixtureResult {
    let boundary = args
        .iter()
        .position(|arg| arg == "--")
        .ok_or_else(|| invalid("Missing fixture SSH target"))?;
    let Some([target, script]) = args.get(boundary + 1..) else {
        return Err(invalid("Invalid fixture SSH invocation").into());
    };
    if target == "untrusted-fixture" {
        return Err(invalid("Host key verification failed.").into());
    }
    let target = target
        .to_str()
        .ok_or_else(|| invalid("Invalid SSH fixture host"))?;
    let script = script
        .to_str()
        .ok_or_else(|| invalid("Invalid SSH fixture script"))?;
    let script = if let Some(encoded) = target.strip_prefix("fixture-") {
        let directory = std::path::PathBuf::from(String::from_utf8(hex::decode(encoded)?)?);
        if !directory.join(".ssh-fixture").is_file() {
            return Err(invalid("Missing isolated SSH fixture").into());
        }
        if script == "exec sh" {
            let log = directory
                .join("ssh-control.log")
                .to_string_lossy()
                .replace('\\', "/");
            format!("tee -a '{}' | sh", log.replace('\'', "'\\''"))
        } else if script.ends_with("cat-file --batch") {
            let log = directory
                .join("ssh-blobs.log")
                .to_string_lossy()
                .replace('\\', "/");
            format!("tee -a '{}' | ({script})", log.replace('\'', "'\\''"))
        } else {
            script.to_owned()
        }
    } else {
        if target != "fixture" {
            return Err(invalid("Unexpected SSH fixture host").into());
        }
        script.to_owned()
    };
    let tty = args[..boundary].iter().any(|arg| arg == "-tt");
    let script = if tty && let Some(setup) = script.strip_suffix("exec sh +m -i") {
        format!("{setup}printf 'SSH_FIXTURE_READY\\n'\nexec sh +m -i")
    } else {
        script
    };
    #[cfg(windows)]
    let script = if script.contains("rev-parse --show-toplevel") {
        // The fake SSH host runs Git for Windows, but the remote repository
        // protocol returns a POSIX path.
        format!(
            r#"root=$(
{script}
) || exit "$?"
case "$root" in
  [A-Za-z]:/*) printf '/%s%s\n' "${{root%%:*}}" "${{root#*:}}";;
  *) printf '%s\n' "$root";;
esac"#
        )
    } else {
        script
    };
    #[cfg(windows)]
    let shell = {
        let git = which::which("git")?;
        git.ancestors()
            .skip(2)
            .map(|dir| dir.join("bin/sh.exe"))
            .find(|path| path.is_file())
            .ok_or_else(|| invalid("Git for Windows shell is unavailable"))?
    };
    #[cfg(not(windows))]
    let shell = which::which("sh")?;
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Reuse the local mock SSH process group. The invoked remote command
        // itself establishes a separate group, just as it does over real SSH.
        Err(std::process::Command::new(shell)
            .arg("-c")
            .arg(script)
            .exec()
            .into())
    }
    #[cfg(windows)]
    {
        let mut command = tokio::process::Command::new(shell);
        command.arg("-c").arg(script);
        // The SSH fixture already runs inside the Web Shell's ConPTY when
        // OpenSSH would request a remote terminal. Let the child inherit
        // that console instead of spawning it with CREATE_NO_WINDOW.
        if !tty {
            mh_acp::prepare_isolated_command(&mut command);
        }
        let mut child = command.spawn()?;
        let _guard = mh_acp::ProcessTreeGuard::attach(&child);
        let status = child.wait().await?;
        if !status.success() {
            return Err(std::io::Error::other(format!("Fixture SSH exited with {status}")).into());
        }
        Ok(())
    }
}

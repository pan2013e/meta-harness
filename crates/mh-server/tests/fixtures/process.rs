use clap::{Parser, Subcommand};

#[derive(Parser)]
struct Fixture {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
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

fn mock_conversation_operation(operation: ConversationOperation) -> anyhow::Result<()> {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .ok_or_else(|| anyhow::anyhow!("missing CLI home"))?;
    let root = std::path::PathBuf::from(home).join(".gemini/fixture-conversations");
    anyhow::ensure!(root.join(".fixture").is_file(), "missing isolated fixture");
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
        _ => anyhow::bail!("unexpected cleaner arguments"),
    }
    Ok(())
}

// Release packaging builds only `meta-harness`. CI uses this fixture for subprocess tests,
// including on hosted Windows runners whose process tokens are already elevated.
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    match Fixture::parse().command {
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
        } => mh_server::mcp_bridge::run_mcp_bridge(url, session, caller).await,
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

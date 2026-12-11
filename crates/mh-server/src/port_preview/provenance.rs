use std::net::SocketAddr;

use serde::Serialize;

use crate::AppState;

#[cfg(target_os = "linux")]
mod linux;

#[derive(Default, Serialize)]
#[serde(tag = "owner", rename_all = "snake_case")]
pub(super) enum Provenance {
    #[cfg(target_os = "linux")]
    Managed {
        member: Option<String>,
        checkout: String,
        commit: Option<String>,
        dirty: Option<bool>,
        differs_from_integration: bool,
    },
    #[cfg(target_os = "linux")]
    Outside {
        member: Option<String>,
        checkout: String,
        commit: Option<String>,
    },
    #[default]
    Unknown,
}

#[derive(Clone, Copy)]
pub(super) enum ProbeTarget {
    Connected(SocketAddr),
    Standalone(u16),
}

pub(super) async fn inspect(state: &AppState, session: &str, target: ProbeTarget) -> Provenance {
    #[cfg(target_os = "linux")]
    return tokio::time::timeout(
        std::time::Duration::from_millis(1_300),
        linux::inspect(state, session, target),
    )
    .await
    .unwrap_or_default();
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (state, session);
        match target {
            ProbeTarget::Connected(address) => {
                let _ = address;
            }
            ProbeTarget::Standalone(port) => {
                let _ = port;
            }
        }
        Provenance::Unknown
    }
}

impl Provenance {
    pub(super) fn label(&self) -> String {
        match self {
            #[cfg(target_os = "linux")]
            Self::Managed {
                member,
                checkout,
                commit,
                dirty,
                differs_from_integration,
            } => {
                let owner = member.as_ref().map_or_else(
                    || "Integration checkout".into(),
                    |member| format!("@{member}"),
                );
                let commit = commit
                    .as_deref()
                    .and_then(|id| id.get(..12))
                    .unwrap_or("unknown commit");
                let state = match dirty {
                    Some(true) => "uncommitted changes",
                    Some(false) => "clean",
                    None => "Git status unknown",
                };
                let warning = if *differs_from_integration {
                    " · Differs from integration checkout"
                } else {
                    ""
                };
                format!("Running · {owner} · {checkout} @ {commit} · {state}{warning}")
            }
            #[cfg(target_os = "linux")]
            Self::Outside {
                member,
                checkout,
                commit,
            } => {
                let owner = member
                    .as_ref()
                    .map_or_else(String::new, |member| format!("@{member} · "));
                let revision = commit
                    .as_deref()
                    .and_then(|id| id.get(..12))
                    .map_or_else(String::new, |id| format!(" @ {id}"));
                format!(
                    "Running · {owner}Outside managed checkout · {checkout}{revision} · May differ from the integration checkout"
                )
            }
            Self::Unknown => "Unknown owner".into(),
        }
    }
}

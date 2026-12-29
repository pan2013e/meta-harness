use mh_core::{Session, TrajectoryEventKind, WsEvent};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{SwitchEngine, SwitchError, router::ActiveMemberTurn};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadText {
    path: String,
    line: Option<u32>,
    limit: Option<u32>,
}

pub(super) async fn read(
    engine: &SwitchEngine,
    session: &Session,
    caller: &str,
    turn: &ActiveMemberTurn,
    args: Value,
) -> Result<Value, SwitchError> {
    // The role may have changed while the switch obtained the active token.
    if !engine.tool_scope(session, caller).await.workspace_read {
        return Err(SwitchError::Cancelled);
    }
    let request: ReadText = serde_json::from_value(args).map_err(|_| {
        SwitchError::Validation("Expected a path and optional line and limit.".into())
    })?;
    let line = request.line.unwrap_or(1);
    let limit = request.limit.unwrap_or(100);
    let path = request.path;
    // A native project can itself contain the configured application directories.
    let folded =
        |name: &std::path::Path| std::path::PathBuf::from(name.to_string_lossy().to_lowercase());
    let root = folded(&turn.workspace);
    let target = folded(&turn.workspace.join(&path));
    for private in [&engine.app_paths.config_dir, &engine.app_paths.data_dir] {
        let private = folded(private);
        if private.starts_with(&root) && target.starts_with(private) {
            return Err(SwitchError::Validation(
                "Private application files are unavailable.".into(),
            ));
        }
    }
    let result = tokio::select! {
        biased;
        _ = turn.ended() => return Err(SwitchError::Cancelled),
        result = engine.supervisor.read_workspace_text(&session.id, caller, &turn.turn_id, &path, line, limit) => result?,
    };
    engine
        .with_active_mcp_turn(&session.id, caller, turn, || {
            let event = json!({
                "toolCallId":format!("mh-workspace-read-{}", uuid::Uuid::new_v4()),
                "title":"Read workspace text","kind":"read","status":"completed",
                "rawInput":{"path":path,"line":line,"limit":limit},
                "rawOutput":{"line_count":result["line_count"],"next_line":result["next_line"]}
            });
            for event in engine.store.append_trajectory_events(
                &turn.turn_id,
                &[(TrajectoryEventKind::ToolCall, event)],
            )? {
                let _ = engine.events_tx.send(WsEvent::TrajectoryEvent {
                    session_id: session.id.clone(),
                    turn_id: turn.turn_id.clone(),
                    event,
                });
            }
            Ok(())
        })
        .await?;
    Ok(result)
}

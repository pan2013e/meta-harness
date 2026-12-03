use std::{
    io::Read,
    path::{Path, PathBuf},
};

use axum::{
    extract::{Path as AxumPath, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use mh_core::{ChatImage, IsolationMode, MAX_IMAGE_BYTES, TrajectoryEventKind, scoped_file};
use serde_json::Value;

use crate::{AppState, routes};

pub(crate) async fn get(
    State(state): State<AppState>,
    AxumPath((turn_id, event_id)): AxumPath<(String, i64)>,
) -> Result<Response, StatusCode> {
    let store = &state.switch.store;
    let turn = store
        .get_trajectory(&turn_id)
        .map_err(|_| StatusCode::NOT_FOUND)?;
    if turn.adapter_id != "codex" {
        return Err(StatusCode::NOT_FOUND);
    }
    let event = store
        .get_trajectory_event(&turn_id, event_id)
        .map_err(|_| StatusCode::NOT_FOUND)?;
    let path = viewed_path(event.event_kind, &event.payload).ok_or(StatusCode::NOT_FOUND)?;
    let session = store
        .get_session(&turn.session_id)
        .map_err(|_| StatusCode::NOT_FOUND)?;
    let repo = state
        .switch
        .resolve_session_repo_root(&session)
        .map_err(|_| StatusCode::NOT_FOUND)?;
    let integration = routes::active_session_workspace(&state, &session)
        .await
        .map_err(|(status, _)| status)?;
    let workspace = if session.isolation_mode == IsolationMode::WorktreePerMember
        && turn.worktree_branch != session.integration_branch
    {
        mh_acp::member_worktree_path(&repo, &session.id, &turn.member_handle)
    } else {
        integration
    };
    state
        .switch
        .validate_managed_path(&workspace)
        .map_err(|_| StatusCode::NOT_FOUND)?;
    let path = PathBuf::from(path);
    let native = state.auth.workspace_root.is_none();
    let image = tokio::task::spawn_blocking(move || read_image(&workspace, &path, native))
        .await
        .ok()
        .flatten()
        .ok_or(StatusCode::NOT_FOUND)?;
    Ok((
        [
            (header::CONTENT_TYPE, image.mime_type.as_str()),
            (header::CACHE_CONTROL, "private, no-store"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        image.bytes,
    )
        .into_response())
}

fn viewed_path(kind: TrajectoryEventKind, payload: &Value) -> Option<&str> {
    if kind != TrajectoryEventKind::ToolCall {
        return None;
    }
    let payload = if payload["subagent_update"]["event_kind"] == "tool_call" {
        &payload["subagent_update"]["payload"]
    } else {
        payload
    };
    let path = payload["rawInput"]["path"]
        .as_str()
        .filter(|path| !path.is_empty())?;
    let is_view = payload["name"] == "view_image"
        || payload["title"]
            .as_str()
            .and_then(|title| title.strip_prefix("View Image "))
            == Some(path);
    (is_view && payload["status"] == "completed").then_some(path)
}

fn read_image(workspace: &Path, path: &Path, native: bool) -> Option<ChatImage> {
    let scoped = dunce::canonicalize(workspace).ok()?;
    let candidate = dunce::canonicalize(scoped.join(path)).ok()?;
    let allowed = candidate.starts_with(&scoped) || (native && user_temp_contains(&candidate));
    if !allowed {
        return None;
    }
    let mime = routes::guess_mime(candidate.to_str()?);
    if !matches!(
        mime,
        "image/png" | "image/jpeg" | "image/gif" | "image/webp"
    ) {
        return None;
    }
    let mut bytes = Vec::new();
    scoped_file::open_read(&candidate)
        .ok()?
        .take((MAX_IMAGE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    ChatImage::from_bytes(mime.to_owned(), bytes).ok()
}

fn user_temp_contains(path: &Path) -> bool {
    // The native Codex adapter reports viewer output in the current user's
    // temporary directory. A shared system temp directory grants no access.
    let home = dirs::home_dir().and_then(|path| dunce::canonicalize(path).ok());
    let temp = dunce::canonicalize(std::env::temp_dir()).ok();
    matches!((home, temp), (Some(home), Some(temp))
        if temp != home && temp.starts_with(&home) && path.starts_with(&temp))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_completed_view_image_events_can_reference_a_raster_file() {
        let event = json!({
            "name": "view_image", "status": "completed",
            "rawInput": { "path": "draft.png" },
        });
        assert_eq!(
            viewed_path(TrajectoryEventKind::ToolCall, &event),
            Some("draft.png")
        );
        assert_eq!(viewed_path(TrajectoryEventKind::Terminal, &event), None);
        let fixture = tempfile::tempdir().unwrap();
        let workspace = fixture.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let png = b"\x89PNG\r\n\x1a\n";
        std::fs::write(workspace.join("draft.png"), png).unwrap();
        std::fs::write(fixture.path().join("outside.png"), png).unwrap();
        std::fs::write(workspace.join("invalid.png"), b"<html>").unwrap();
        assert_eq!(
            read_image(&workspace, Path::new("draft.png"), false)
                .unwrap()
                .bytes,
            png
        );
        assert!(read_image(&workspace, Path::new("../outside.png"), false).is_none());
        assert!(read_image(&workspace, Path::new("invalid.png"), false).is_none());
    }
}

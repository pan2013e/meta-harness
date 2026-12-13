use super::*;

#[derive(Deserialize)]
pub struct SaveWorkspaceFileRequest {
    content: String,
    expected_etag: Option<String>,
}

pub async fn save_workspace_file(
    State(state): State<AppState>,
    AxumPath((id, path)): AxumPath<(String, String)>,
    Json(body): Json<SaveWorkspaceFileRequest>,
) -> ApiResult<Value> {
    if body.content.len() > INLINE_EDIT_LIMIT {
        return Err(err_resp(
            StatusCode::PAYLOAD_TOO_LARGE,
            "This file exceeds the inline editor limit.",
        ));
    }
    if body.content.as_bytes().contains(&0) {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            "Save UTF-8 text in the inline editor.",
        ));
    }
    let Some(expected_etag) = body.expected_etag else {
        return Err(err_resp(
            StatusCode::PRECONDITION_REQUIRED,
            "Load this file before saving it and include its ETag.",
        ));
    };
    tokio::spawn(save_edit(state, id, path, body.content, expected_etag))
        .await
        .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
}

async fn save_edit(
    state: AppState,
    id: String,
    path: String,
    content: String,
    expected_etag: String,
) -> ApiResult<Value> {
    let runtime = state.switch.runtime(&id).await.map_err(map_switch_err)?;
    let _lifecycle = runtime.lifecycle_lock.lock().await;
    let busy = || {
        err_resp(
            StatusCode::CONFLICT,
            "Wait for this workspace’s active turns to finish.",
        )
    };
    let _shared = runtime.try_lock_shared_workspace().map_err(|_| busy())?;
    let _checkout = runtime
        .integration_checkout
        .try_write()
        .map_err(|_| busy())?;
    let _git = runtime.git_merge_lock.lock().await;
    let (session, root) = browser_workspace(&state, &id).await?;
    if session.side_chat_parent_id.is_some() {
        return Err(err_resp(
            StatusCode::FORBIDDEN,
            "Side chats use a read-only workspace.",
        ));
    }
    let previous = editable_file_text(&root, &path).await?;
    let current_etag = file_etag(previous.as_bytes());
    if expected_etag != current_etag {
        return Err((
            StatusCode::CONFLICT,
            Json(json!({
                "error": "This file changed since you opened it.", "current_etag": current_etag
            })),
        ));
    }
    if previous == content {
        return Ok(Json(json!({"etag": current_etag})));
    }
    let repo = state
        .switch
        .resolve_session_repo_root(&session)
        .map_err(map_switch_err)?;
    let etag = file_etag(content.as_bytes());
    let (commit, previous_head) = if mh_acp::ssh_worktrees::is_remote(&repo) {
        (
            Some(
                mh_acp::ssh_worktrees::commit_remote_file_edit(
                    &root,
                    &path,
                    previous.as_bytes(),
                    content.as_bytes(),
                )
                .await
                .map_err(|error| err_resp(StatusCode::CONFLICT, error.to_string()))?,
            ),
            None,
        )
    } else {
        let verified = mh_acp::worktree::prepare_file_edit(&repo, &root, &path)
            .await
            .map_err(|error| err_resp(StatusCode::CONFLICT, error.to_string()))?;
        let current = editable_file_text(&root, &path).await?;
        if current != previous {
            return Err((
                StatusCode::CONFLICT,
                Json(json!({
                    "error": "This file changed since you opened it.", "current_etag": file_etag(current.as_bytes())
                })),
            ));
        }
        mh_acp::worktree::replace_workspace_file(&root, &path, content.as_bytes().to_vec())
            .await
            .map_err(|error| err_resp(StatusCode::CONFLICT, error.to_string()))?;
        if let Some(verified) = verified {
            let head = match mh_acp::worktree::commit_file_edit(&verified, &path).await {
                Ok(head) => head,
                Err(error) => {
                    if editable_file_text(&root, &path)
                        .await
                        .is_ok_and(|text| text == content)
                    {
                        mh_acp::worktree::replace_workspace_file(
                            &root,
                            &path,
                            previous.into_bytes(),
                        )
                        .await
                        .map_err(|error| {
                            err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
                        })?;
                    }
                    return Err(err_resp(StatusCode::CONFLICT, error.to_string()));
                }
            };
            (Some(head), Some(verified.head().to_owned()))
        } else {
            (None, None)
        }
    };
    if let (Some(head), Some(branch)) = (commit.as_ref(), session.integration_branch.as_deref()) {
        if let Ok(report) = mh_acp::get_session_diff_summary(
            &repo,
            &root,
            session.base_branch.as_deref(),
            session.base_commit_sha.as_deref(),
            branch,
        )
        .await
        {
            let _ = state.switch.events_tx.send(WsEvent::GitBranchUpdated {
                session_id: id.clone(),
                integration_branch: branch.to_owned(),
                ahead_commits: report.ahead_commits,
                diff_stat: report.diff_stat,
            });
        }
        state
            .switch
            .after_integration_commit(
                &session,
                "user-edit",
                &root,
                branch,
                head.clone(),
                previous_head.as_deref(),
                "user",
            )
            .await;
    }
    Ok(Json(json!({"etag": etag, "commit": commit})))
}

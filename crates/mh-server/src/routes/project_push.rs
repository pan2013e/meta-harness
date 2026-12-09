use super::*;

pub async fn project_upstream_counts(
    State(state): State<AppState>,
    AxumPath(project_id): AxumPath<String>,
) -> ApiResult<Value> {
    let project = state
        .switch
        .store
        .get_project(&project_id)
        .map_err(|error| err_resp(StatusCode::NOT_FOUND, error.to_string()))?;
    if !project.is_git_repo || project.kind == mh_core::ProjectKind::Ssh {
        return Ok(Json(json!({ "upstream": null })));
    }
    let root = state
        .switch
        .project_workspace_root(&project)
        .map_err(map_switch_err)?;
    require_repository_root(&root).await?;
    let counts = mh_acp::worktree::upstream_counts(&root)
        .await
        .map_err(|error| err_resp(StatusCode::CONFLICT, error.to_string()))?;
    Ok(Json(
        json!({ "upstream": counts.map(|(ahead, behind)| json!({ "ahead": ahead, "behind": behind })) }),
    ))
}

#[derive(Deserialize)]
pub struct ProjectPushRequest {
    pub expected_branch: Option<String>,
    pub expected_head_sha: Option<String>,
}

pub async fn git_push_project(
    State(state): State<AppState>,
    AxumPath(project_id): AxumPath<String>,
    Json(request): Json<ProjectPushRequest>,
) -> ApiResult<Value> {
    // Let the push finish if its initiating browser disconnects.
    tokio::spawn(async move {
        let project = state
            .switch
            .store
            .get_project(&project_id)
            .map_err(|error| err_resp(StatusCode::NOT_FOUND, error.to_string()))?;
        if !project.is_git_repo {
            return Err(err_resp(
                StatusCode::BAD_REQUEST,
                "Push requires a Git project.",
            ));
        }
        let root = state
            .switch
            .project_workspace_root(&project)
            .map_err(map_switch_err)?;
        require_repository_root(&root).await?;
        let message = mh_acp::worktree::push_project_checkout(
            &root,
            state.auth.workspace_root.is_some(),
            request.expected_branch.as_deref(),
            request.expected_head_sha.as_deref(),
        )
        .await
        .map_err(|error| {
            let status = if matches!(error, mh_acp::AcpError::Timeout(_)) {
                StatusCode::GATEWAY_TIMEOUT
            } else {
                StatusCode::CONFLICT
            };
            err_resp(status, error.to_string())
        })?;
        Ok(Json(json!({ "message": message })))
    })
    .await
    .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
}

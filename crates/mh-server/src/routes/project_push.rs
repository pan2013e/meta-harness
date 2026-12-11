use super::*;
use std::{collections::HashMap, sync::Arc, time::Instant};

// Coalesce focus and visibility events without delaying the five-minute poll.
const UPSTREAM_REFRESH_COOLDOWN: Duration = Duration::from_secs(15);

#[derive(Clone, Default)]
pub(crate) struct UpstreamRefreshes(Arc<tokio::sync::Mutex<HashMap<String, Instant>>>);

impl UpstreamRefreshes {
    async fn should_refresh(&self, project: &str) -> bool {
        let mut attempts = self.0.lock().await;
        let now = Instant::now();
        attempts.retain(|_, started| now.duration_since(*started) < UPSTREAM_REFRESH_COOLDOWN);
        if attempts.contains_key(project) {
            return false;
        }
        attempts.insert(project.to_owned(), now);
        true
    }
}

pub async fn project_upstream_counts(
    State(state): State<AppState>,
    AxumPath(project_id): AxumPath<String>,
) -> ApiResult<Value> {
    read_upstream_counts(&state, &project_id, None).await
}

pub(crate) async fn refresh_project_upstream(
    State(state): State<AppState>,
    AxumPath(project_id): AxumPath<String>,
    axum::Extension(refreshes): axum::Extension<UpstreamRefreshes>,
) -> ApiResult<Value> {
    read_upstream_counts(&state, &project_id, Some(&refreshes)).await
}

async fn read_upstream_counts(
    state: &AppState,
    project_id: &str,
    refreshes: Option<&UpstreamRefreshes>,
) -> ApiResult<Value> {
    let project = state
        .switch
        .store
        .get_project(project_id)
        .map_err(|error| err_resp(StatusCode::NOT_FOUND, error.to_string()))?;
    if !project.is_git_repo || project.kind == mh_core::ProjectKind::Ssh {
        return Ok(Json(json!({ "upstream": null })));
    }
    let root = state
        .switch
        .project_workspace_root(&project)
        .map_err(map_switch_err)?;
    require_repository_root(&root).await?;
    if let Some(refreshes) = refreshes
        && refreshes.should_refresh(project_id).await
        && mh_acp::worktree::fetch_project_upstream(&root, state.auth.workspace_root.is_some())
            .await
            .is_err()
    {
        tracing::debug!(
            project_id,
            "Could not refresh upstream; showing local tracking counts"
        );
    }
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

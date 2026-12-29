pub mod auth;
mod chat_push;
pub mod diagnostics;
mod git_status;
pub mod github;
mod harness_config;
pub mod harness_jobs;
mod inbox;
mod job_push;
pub mod mcp_bridge;
mod native_import;
mod notices;
mod packages;
mod passkeys;
mod port_preview;
mod project_clone;
pub mod proxy_health;
pub mod pty;
pub mod release;
pub mod routes;
mod scheduled_job_runner;
mod scheduled_jobs;
mod session_versions;
mod turn_recovery;
pub use scheduled_job_runner::start_scheduler as start_scheduled_jobs;
mod service_latency;
mod settings;
mod sketchboard_plans;
mod skills;
mod storage_recovery;
mod trajectory_image;
mod web_preview;
mod whiteboards;
pub mod ws;

use std::sync::Arc;

use axum::{
    Router,
    extract::DefaultBodyLimit,
    middleware,
    routing::{delete, get, patch, post, put},
};
mod harness_conversations;
mod memory_suggestions;

use rust_embed::RustEmbed;

use mh_switch::SwitchEngine;

use auth::{AuthConfig, auth_status, create_auth_session, require_user_auth};

#[derive(RustEmbed)]
#[folder = "../../web/dist"]
pub struct WebAssets;
pub mod vfs_monitor;

#[derive(Clone)]
pub struct AppState {
    pub switch: Arc<SwitchEngine>,
    pub auth: AuthConfig,
    pub harness_jobs: harness_jobs::HarnessJobs,
    pub github: github::GithubIntegration,
    pub terminals: Arc<pty::PtySessions>,
}

pub fn build_router(state: AppState) -> Router {
    let inbox_reviews = inbox::review_cache::ReviewCache::default();
    let runtime_engine = Arc::downgrade(&state.switch);
    let workspace_engine = Arc::downgrade(&state.switch);
    let workspace_terminals = Arc::downgrade(&state.terminals);
    state.switch.set_open_shell_check({
        let terminals = workspace_terminals.clone();
        move |id| {
            terminals
                .upgrade()
                .is_some_and(|terminals| terminals.has_session_pty(id))
        }
    });
    if let Ok(runtime) = tokio::runtime::Handle::try_current() {
        runtime.spawn(ws::publish_session_activity(
            Arc::downgrade(&state.switch),
            state.switch.events_tx.subscribe(),
            inbox_reviews.clone(),
        ));
        runtime.spawn(async move {
            let interval = std::time::Duration::from_secs(5 * 60);
            let mut ticks =
                tokio::time::interval_at(tokio::time::Instant::now() + interval, interval);
            ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                ticks.tick().await;
                let Some(engine) = runtime_engine.upgrade() else {
                    break;
                };
                if engine.reap_idle_runtimes().await > 0 {
                    diagnostics::record(diagnostics::EventCode::IdleRuntimesReclaimed);
                }
            }
        });
        runtime.spawn(async move {
            let interval = std::time::Duration::from_secs(30 * 60);
            let start = tokio::time::Instant::now() + interval;
            let mut ticks = tokio::time::interval_at(start, interval);
            loop {
                ticks.tick().await;
                let (Some(engine), Some(terminals)) =
                    (workspace_engine.upgrade(), workspace_terminals.upgrade())
                else {
                    break;
                };
                if let Err(error) = engine
                    .dehydrate_idle_integrations(|id| terminals.has_session_pty(id))
                    .await
                {
                    diagnostics::record(diagnostics::EventCode::WorkspaceMaintenanceFailed);
                    tracing::warn!(%error, "Integration dehydration scan failed");
                }
                if let Err(error) = engine.prune_archived_session_tool_caches().await {
                    tracing::warn!(%error, "Archived session cache cleanup failed");
                }
                if let Err(error) = engine.evict_old_shared_dependency_caches().await {
                    tracing::warn!(%error, "Shared dependency cache cleanup failed");
                }
            }
        });
    }
    let public_and_authed_api = Router::new()
        .merge(packages::routes())
        .merge(github::routes())
        .route("/api/search", get(routes::search_messages))
        .route(
            "/api/import/sessions",
            get(native_import::list).post(native_import::import),
        )
        .route(
            "/api/import/sessions/{adapter}/{native_id}/preview",
            get(native_import::preview),
        )
        .route("/api/inbox", get(inbox::list))
        .route("/api/inbox/{session}/recap", get(inbox::recap))
        .route("/api/inbox/{session}/seen", put(inbox::seen))
        .route(
            "/api/inbox/{session}/review",
            put(inbox::review::mark_reviewed),
        )
        .route("/api/inbox/{session}/dismiss", post(inbox::dismiss))
        .route("/api/inbox/{session}/summarize", post(inbox::summarize))
        .route("/api/inbox/{session}/{request}", patch(inbox::mark))
        .route(
            "/api/import/sessions/upload",
            post(native_import::import_upload).layer(axum::extract::DefaultBodyLimit::max(
                mh_acp::native_import::MAX_TRANSCRIPT_BYTES,
            )),
        )
        .route(
            "/api/sessions/{id}/diff/file",
            get(routes::get_file_diff_handler),
        )
        .route(
            "/api/sessions/{id}/diff/revert",
            post(routes::revert_workspace_file),
        )
        .route(
            "/api/sessions/{id}/diff/commit",
            post(routes::commit_workspace_changes),
        )
        .route(
            "/api/sessions/{id}/tree",
            get(routes::list_workspace_directory).post(routes::mutate_workspace_tree),
        )
        .route(
            "/api/sessions/{id}/files-index",
            get(routes::workspace_files_index),
        )
        .route(
            "/api/sessions/{id}/ports/{port}/open",
            get(port_preview::open),
        )
        .route("/api/health", get(routes::health))
        .route(diagnostics::PATH, get(diagnostics::export))
        .route("/api/vfs/status", get(routes::vfs_status))
        .route(
            "/api/ping",
            axum::routing::head(
                |axum::extract::State(state): axum::extract::State<AppState>| async move {
                    if state.auth.desktop_child {
                        axum::http::StatusCode::FORBIDDEN
                    } else {
                        axum::http::StatusCode::NO_CONTENT
                    }
                },
            ),
        )
        .route("/api/licenses", get(notices::read))
        .route("/api/update", get(release::check_handler))
        .route(
            "/api/settings/service-latency",
            get(service_latency::measure),
        )
        .route(
            "/api/settings/proxy",
            get(proxy_health::status)
                .post(proxy_health::check)
                .put(proxy_health::update),
        )
        .route("/api/auth/status", get(auth_status))
        .route(
            "/api/job-push",
            get(job_push::status)
                .put(job_push::save)
                .delete(job_push::remove),
        )
        .route("/api/job-push/snooze", post(job_push::snooze))
        .route("/api/job-push/open", post(job_push::open_notice))
        .route("/api/job-push/test", post(job_push::test_push))
        .route("/api/chat-push/settings", patch(chat_push::settings))
        .route("/api/chat-push/notices/{notice}", get(chat_push::open))
        .route(
            "/api/chat-push/notices/{notice}/snooze",
            post(chat_push::snooze),
        )
        .route(
            "/api/auth/session",
            post(create_auth_session).layer(DefaultBodyLimit::max(8192)),
        )
        .route("/api/auth/logout", post(auth::logout))
        .route(
            "/api/auth/recovery/start",
            post(passkeys::recovery_start).layer(DefaultBodyLimit::max(8192)),
        )
        .route(
            "/api/auth/recovery/finish",
            post(passkeys::recovery_finish).layer(DefaultBodyLimit::max(128 * 1024)),
        )
        .route("/api/auth/verify/start", post(passkeys::verify_start))
        .route(
            "/api/auth/verify",
            post(passkeys::reauthenticate).layer(DefaultBodyLimit::max(128 * 1024)),
        )
        .route("/api/auth/devices", get(auth::list_devices))
        .route("/api/auth/devices/{id}", delete(auth::revoke_device))
        .route("/api/auth/passkeys", get(passkeys::list))
        .route(
            "/api/auth/passkeys/{id}/remove/start",
            post(passkeys::remove_start),
        )
        .route(
            "/api/auth/passkeys/{id}",
            delete(passkeys::remove).layer(DefaultBodyLimit::max(128 * 1024)),
        )
        .route(
            "/api/auth/passkey/register/start",
            post(passkeys::register_start),
        )
        .route(
            "/api/auth/passkey/register/finish",
            post(passkeys::register_finish).layer(DefaultBodyLimit::max(128 * 1024)),
        )
        .route("/api/auth/passkey/login/start", post(passkeys::login_start))
        .route(
            "/api/auth/passkey/login/finish",
            post(passkeys::login_finish).layer(DefaultBodyLimit::max(128 * 1024)),
        )
        .route("/api/fs/list", get(routes::list_fs))
        .route("/api/fs/mkdir", post(routes::create_fs_folder))
        .route("/api/fs/pick-folder", post(routes::pick_fs_folder))
        .route("/api/adapters", get(routes::list_adapters))
        .route(
            "/api/context/estimate",
            post(routes::estimate_draft_context),
        )
        .route("/api/adapters/probe", get(routes::probe_adapters))
        .route(
            "/api/settings",
            get(settings::export_settings).post(settings::import_settings),
        )
        .route(
            "/api/settings/notifications",
            get(settings::notification_preferences).put(settings::save_notification_preferences),
        )
        .route(
            "/api/settings/session-defaults",
            get(settings::session_defaults).put(settings::save_session_defaults),
        )
        .route(
            "/api/settings/background-tasks",
            get(settings::background_tasks).put(settings::save_background_tasks),
        )
        .route(
            "/api/skills",
            get(skills::list_skills).post(skills::create_custom_skill),
        )
        .route(
            "/api/skills/install-folder",
            post(skills::install_skill_from_folder),
        )
        .route(
            "/api/skills/install-git",
            post(skills::install_skill_from_git),
        )
        .route(
            "/api/skills/{id}",
            get(skills::get_skill_detail)
                .patch(skills::patch_skill)
                .delete(skills::delete_skill),
        )
        .route(
            "/api/skills/{id}/content",
            axum::routing::put(skills::update_skill_content),
        )
        .route("/api/skills/{id}/reset", post(skills::reset_skill_handler))
        .route(
            "/api/skills/{id}/git-update",
            post(skills::check_git_skill_update).put(skills::apply_git_skill_update),
        )
        .route("/api/personas", post(settings::save_persona))
        .route("/api/personas/{handle}", delete(settings::delete_persona))
        .route(
            "/api/sessions/{id}/personas/{handle}",
            post(settings::add_persona_to_session),
        )
        .route("/api/adapters/{id}/version", get(harness_jobs::version))
        .route(
            "/api/adapters/{id}/conversations/summary",
            get(harness_conversations::summary),
        )
        .route(
            "/api/adapters/{id}/conversations",
            get(harness_conversations::list),
        )
        .route(
            "/api/adapters/{id}/conversations/actions",
            post(harness_conversations::actions),
        )
        .route(
            "/api/adapters/{id}/conversations/retention",
            axum::routing::put(harness_conversations::retention),
        )
        .route(
            "/api/adapters/{id}/config",
            get(harness_config::read).put(harness_config::save),
        )
        .route(
            "/api/adapters/{id}/profile",
            patch(harness_jobs::select_profile),
        )
        .route(
            "/api/adapters/{id}/operation",
            get(harness_jobs::status)
                .post(harness_jobs::start)
                .delete(harness_jobs::cancel),
        )
        .route(
            "/api/adapters/{id}/operation/input",
            post(harness_jobs::input),
        )
        .route(
            "/api/adapters/{id}/defaults",
            patch(routes::update_adapter_defaults),
        )
        .route("/api/quotas", get(routes::list_quotas))
        .route(
            "/api/adapters/{id}/shared-usage",
            post(routes::shared_antigravity_usage),
        )
        .route("/api/quotas/refresh", post(routes::refresh_quotas))
        .route(
            "/api/adapters/{id}/quota",
            patch(routes::update_adapter_quota),
        )
        .route(
            "/api/projects",
            get(routes::list_projects).post(routes::create_project),
        )
        .route("/api/projects/clone", post(project_clone::clone_project))
        .route("/api/projects/ssh-check", post(routes::check_ssh_project))
        .route(
            "/api/projects/ssh-folders",
            post(routes::browse_ssh_project),
        )
        .route(
            "/api/projects/ssh-init",
            post(routes::initialize_ssh_project),
        )
        .route(
            "/api/projects/{id}/seed-suggestions",
            get(routes::project_seed_suggestions),
        )
        .route(
            "/api/projects/{id}",
            delete(routes::delete_project).patch(routes::patch_project),
        )
        .route(
            "/api/sessions/{id}/check-fix",
            post(routes::request_check_fix),
        )
        .route(
            "/api/projects/{id}/recent",
            delete(routes::forget_recent_project),
        )
        .route(
            "/api/projects/{id}/git-init",
            post(routes::git_init_project),
        )
        .route(
            "/api/projects/{id}/git-pull",
            post(routes::git_pull_project),
        )
        .route(
            "/api/projects/{id}/git-push",
            post(routes::git_push_project),
        )
        .route(
            "/api/projects/{id}/git-upstream",
            get(routes::project_upstream_counts)
                .post(routes::refresh_project_upstream)
                .layer(axum::Extension(routes::UpstreamRefreshes::default())),
        )
        .route(
            "/api/projects/{id}/sessions",
            get(routes::list_sessions).post(routes::create_session),
        )
        .route(
            "/api/projects/{id}/tree",
            get(routes::list_project_directory),
        )
        .route(
            "/api/projects/{id}/files-index",
            get(routes::project_files_index),
        )
        .route(
            "/api/projects/{id}/files/{*path}",
            get(routes::serve_project_file),
        )
        .route("/api/projects/{id}/memory", get(routes::get_project_memory))
        .route(
            "/api/projects/{id}/memory/suggestions",
            get(memory_suggestions::list),
        )
        .route(
            "/api/projects/{id}/memory/suggestions/{suggestion_id}",
            post(memory_suggestions::decide),
        )
        .route(
            "/api/projects/{id}/memory/facts",
            post(routes::create_project_fact),
        )
        .route(
            "/api/projects/{id}/memory/facts/{fact_id}",
            patch(routes::revise_project_fact).delete(routes::delete_project_fact),
        )
        .route(
            "/api/memory/jobs/{job_id}",
            patch(routes::patch_memory_job).delete(routes::delete_memory_job),
        )
        .route(
            "/api/projects/{id}/jobs",
            get(scheduled_jobs::list).post(scheduled_jobs::create),
        )
        .route(
            "/api/jobs/schedule-preview",
            post(scheduled_jobs::preview_schedule),
        )
        .route(
            "/api/projects/{id}/jobs/{job_id}",
            axum::routing::put(scheduled_jobs::update).delete(scheduled_jobs::delete),
        )
        .route(
            "/api/projects/{id}/jobs/{job_id}/runs",
            get(scheduled_jobs::history),
        )
        .route(
            "/api/projects/{id}/jobs/{job_id}/run",
            post(scheduled_jobs::run_now),
        )
        .route(
            "/api/projects/{id}/jobs/{job_id}/runs/{run_id}/cancel",
            post(scheduled_jobs::cancel_run),
        )
        .route(
            "/api/projects/{id}/jobs/{job_id}/runs/{run_id}/review",
            post(scheduled_jobs::reviewed),
        )
        .route(
            "/api/projects/{id}/whiteboards",
            get(whiteboards::list_project_whiteboards).post(whiteboards::create_project_whiteboard),
        )
        .route(
            "/api/sessions/{id}/sketchboard-plan/preview",
            post(sketchboard_plans::preview),
        )
        .route(
            "/api/sessions/{id}/sketchboard-plan",
            get(sketchboard_plans::latest).post(sketchboard_plans::start),
        )
        .route(
            "/api/sessions/{id}/sketchboard-plan/{run_id}",
            post(sketchboard_plans::control),
        )
        .route(
            "/api/sessions/{id}/whiteboards",
            get(whiteboards::list_session_whiteboards).post(whiteboards::create_session_whiteboard),
        )
        .route(
            "/api/whiteboards/{board_id}",
            get(whiteboards::get_whiteboard)
                .patch(whiteboards::patch_whiteboard)
                .delete(whiteboards::delete_whiteboard),
        )
        .route(
            "/api/whiteboards/{board_id}/mutate",
            post(whiteboards::mutate_whiteboard),
        )
        .route(
            "/api/whiteboards/{board_id}/revisions",
            get(whiteboards::list_whiteboard_revisions),
        )
        .route(
            "/api/whiteboards/{board_id}/restore",
            post(whiteboards::restore_whiteboard),
        )
        .route(
            "/api/whiteboards/{board_id}/export",
            get(whiteboards::export_whiteboard),
        )
        .route(
            "/api/whiteboards/{board_id}/nodes/{node_id}/promote-fact",
            post(whiteboards::promote_node_to_fact),
        )
        .route(
            "/api/sessions",
            get(routes::list_standalone_sessions).post(routes::create_standalone_session),
        )
        .route(
            "/api/sessions/{id}",
            get(routes::get_session)
                .patch(routes::patch_session)
                .delete(routes::delete_session),
        )
        .route(
            "/api/sessions/{id}/compact",
            post(routes::compact_session_handler),
        )
        .route("/api/sessions/{id}/versions", get(session_versions::list))
        .route(
            "/api/sessions/{id}/versions/{sha}/name",
            put(session_versions::name),
        )
        .route(
            "/api/sessions/{id}/versions/{sha}/copy",
            post(session_versions::copy),
        )
        .route(
            "/api/sessions/{id}/versions/{sha}/undo",
            get(session_versions::preview).post(session_versions::undo),
        )
        .route("/api/sessions/{id}/fork", post(routes::fork_session))
        .route(
            "/api/sessions/{id}/side-chats",
            get(routes::list_side_chats).post(routes::create_side_chat),
        )
        .route(
            "/api/sessions/{id}/member",
            patch(routes::switch_side_chat_member),
        )
        .route("/api/sessions/{id}/export", get(routes::export_session))
        .route(
            "/api/sessions/{id}/reference",
            get(routes::session_reference),
        )
        .route(
            "/api/sessions/{id}/pty",
            get(pty::session_pty_ws_handler).delete(pty::close_terminal),
        )
        .route("/api/storage", get(routes::get_storage_handler))
        .route(
            "/api/storage/build-outputs",
            get(routes::build_outputs::list).post(routes::build_outputs::clean),
        )
        .route(
            "/api/storage/dependency-caches",
            delete(routes::clean_dependency_caches),
        )
        .route(
            "/api/storage/recovery/{id}",
            delete(storage_recovery::discard),
        )
        .route(
            "/api/storage/cleanup",
            post(routes::cleanup_storage_handler),
        )
        .route(
            "/api/sessions/{id}/members",
            post(routes::upsert_session_member),
        )
        .route(
            "/api/sessions/{id}/members/{handle}",
            delete(routes::delete_session_member),
        )
        .route(
            "/api/sessions/{id}/members/{handle}/config",
            patch(routes::patch_member_config),
        )
        .route(
            "/api/sessions/{id}/context",
            get(routes::get_session_context_handler),
        )
        .route(
            "/api/sessions/{id}/messages",
            get(routes::list_messages).merge(
                post(routes::post_message)
                    .layer(DefaultBodyLimit::max(mh_core::MAX_CHAT_REQUEST_BYTES)),
            ),
        )
        .route(
            "/api/sessions/{id}/messages/{message_id}/attachments/{attachment_id}",
            get(routes::download_attachment),
        )
        .route(
            "/api/sessions/{id}/messages/{message_id}/images/{image_index}",
            get(routes::get_message_image),
        )
        .route("/api/sessions/{id}/cancel", post(routes::cancel_session))
        .route(
            "/api/sessions/{id}/checkpoint/{notice}",
            post(routes::interrupted_git::checkpoint),
        )
        .route(
            "/api/sessions/{id}/interrupted-git",
            get(routes::interrupted_git::list),
        )
        .route(
            "/api/sessions/{id}/interrupted-git/{turn}",
            post(routes::interrupted_git::recover),
        )
        .route(
            "/api/sessions/{id}/base-status",
            get(routes::session_base::status),
        )
        .route(
            "/api/sessions/{id}/update-from-base",
            post(routes::session_base::update),
        )
        .route(
            "/api/sessions/{id}/job-actions/{action_id}/decision",
            post(scheduled_jobs::decide_job_action),
        )
        .route(
            "/api/sessions/{id}/questions/{question_id}",
            post(routes::answer_question),
        )
        .route(
            "/api/sessions/{id}/messages/{message_id}/resume",
            post(routes::resume_turn),
        )
        .route(
            "/api/sessions/{session_id}/turn-recovery/{message_id}",
            get(turn_recovery::preview).post(turn_recovery::decide),
        )
        .route(
            "/api/sessions/{id}/chains/{chain_id}/continue",
            post(routes::continue_chain),
        )
        .route(
            "/api/sessions/{id}/dispatches/{dispatch_id}/confirm",
            post(routes::confirm_dispatch),
        )
        .route(
            "/api/sessions/{id}/dispatches/{dispatch_id}/cancel",
            post(routes::cancel_dispatch),
        )
        .route(
            "/api/sessions/{id}/permissions/{req_id}",
            post(routes::resolve_permission),
        )
        .route(
            "/api/sessions/{id}/permission-rules/{rule_id}",
            delete(routes::delete_permission_rule),
        )
        .route(
            "/api/sessions/{id}/diff",
            get(routes::get_session_diff_handler),
        )
        .route(
            "/api/sessions/{id}/files/{*path}",
            get(routes::serve_session_worktree_file).merge(
                axum::routing::put(routes::save_workspace_file)
                    .layer(DefaultBodyLimit::max(13 * 1024 * 1024)),
            ),
        )
        .route(
            "/api/sessions/{id}/run-command",
            post(routes::run_session_preview_command)
                .layer(axum::Extension(Arc::new(tokio::sync::Semaphore::new(8)))),
        )
        .route(
            "/api/sessions/{id}/open-terminal",
            post(routes::open_session_terminal),
        )
        .route(
            "/api/sessions/{id}/promote",
            post(routes::promote_session_handler),
        )
        .route("/api/trajectories", get(routes::list_trajectories))
        .route("/api/trajectories/{turn_id}", get(routes::get_trajectory))
        .route(
            "/api/trajectories/{turn_id}/events/{event_id}/image",
            get(trajectory_image::get),
        )
        .route("/api/ws", get(ws::ws_handler))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            require_user_auth,
        ));

    Router::new()
        .merge(public_and_authed_api)
        .route("/job-push-worker.js", get(job_push::worker))
        .route(
            "/port-preview/{port}/{grant}/",
            axum::routing::any(port_preview::forward),
        )
        .route(
            "/port-preview/{port}/{grant}/{*path}",
            axum::routing::any(port_preview::forward),
        )
        .route(
            "/preview/{session_id}/{grant}/{*path}",
            get(web_preview::read),
        )
        .fallback(routes::serve_embedded_spa)
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth::listener_scope,
        ))
        .layer(axum::Extension(inbox_reviews))
        .with_state(state)
        .layer(middleware::from_fn(auth::browser_response_headers))
}

pub fn build_bridge_router(state: AppState) -> Router {
    Router::new()
        .route(
            "/internal/mcp",
            post(routes::internal_mcp_handler)
                .layer(axum::extract::DefaultBodyLimit::max(4 * 1024 * 1024)),
        )
        .route("/internal/vfs/{mount}", post(vfs_monitor::query))
        .with_state(state)
}

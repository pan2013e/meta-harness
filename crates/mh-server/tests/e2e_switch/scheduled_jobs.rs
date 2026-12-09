use super::*;
use mh_core::job_schedule::{JobRunStatus, JobSchedule, ScheduledJobSettings, ScheduledJobTarget};

#[tokio::test]
async fn due_job_runs_in_an_isolated_session_and_waits_for_review() {
    let (base, engine, server, temp, _) = start_test_server_with_paths().await;
    let root = dunce::canonicalize(temp.path())
        .unwrap()
        .join("scheduled-repo");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("README.md"), "Scheduled fixture").unwrap();
    init_git_repo(&root).await.unwrap();
    let project = engine
        .store
        .upsert_project("Scheduled", root.to_str().unwrap(), true)
        .unwrap();
    let job = engine
        .store
        .save_scheduled_job(
            &project.id,
            None,
            ScheduledJobSettings {
                title: "Daily check".into(),
                instruction: "[MOCK:WRITE path=scheduled.txt content=job-work]".into(),
                schedule: JobSchedule {
                    cron: "* * * * *".into(),
                    time_zone: "UTC".into(),
                    catch_up_minutes: 360,
                },
                enabled: true,
                target: ScheduledJobTarget::Adapter {
                    adapter_id: "codex".into(),
                },
                approval_timeout_minutes: 480,
                quota_reserve_percent: Default::default(),
                fetch_and_fast_forward: false,
                draft_pull_request: false,
            },
            chrono::Utc::now() - chrono::TimeDelta::minutes(2),
        )
        .unwrap();
    let scheduler = mh_server::start_scheduled_jobs(
        AppState {
            switch: Arc::clone(&engine),
            auth: AuthConfig::for_listener("127.0.0.1:4410".parse().unwrap(), false, None).unwrap(),
            harness_jobs: Default::default(),
            github: Default::default(),
            terminals: Default::default(),
        },
        tokio_util::sync::CancellationToken::new(),
    );
    let run = tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            let runs = engine
                .store
                .scheduled_job_runs(&project.id, &job.id)
                .unwrap();
            if let Some(run) = runs
                .iter()
                .find(|run| run.status == JobRunStatus::NeedsReview)
            {
                break run.clone();
            }
            assert!(
                !runs.iter().any(|run| run.status == JobRunStatus::Failed),
                "{runs:?}"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();
    let session = engine
        .store
        .get_session(run.session_id.as_deref().unwrap())
        .unwrap();
    assert_eq!(
        session.permission_policy,
        mh_core::PermissionPolicy::Unattended
    );
    assert!(
        std::path::Path::new(session.integration_wt_path.as_deref().unwrap())
            .join("scheduled.txt")
            .is_file()
    );
    assert!(!root.join("scheduled.txt").exists());
    let http = reqwest::Client::new();
    let reviewed = http
        .post(format!(
            "{base}/api/projects/{}/jobs/{}/runs/{}/review",
            project.id, job.id, run.id
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(reviewed.status(), reqwest::StatusCode::NO_CONTENT);
    assert!(
        engine
            .store
            .scheduled_job_runs(&project.id, &job.id)
            .unwrap()
            .iter()
            .any(|item| item.id == run.id && item.status == JobRunStatus::Completed)
    );
    scheduler.abort();
    server.abort();
}

#[tokio::test]
async fn expired_job_approval_stops_the_turn_and_keeps_its_workspace() {
    let (_, engine, server, temp, _) = start_test_server_with_paths().await;
    let root = dunce::canonicalize(temp.path())
        .unwrap()
        .join("approval-fixture");
    std::fs::create_dir(&root).unwrap();
    init_git_repo(&root).await.unwrap();
    let project = engine
        .store
        .upsert_project("Approval fixture", root.to_str().unwrap(), true)
        .unwrap();
    let job = engine
        .store
        .save_scheduled_job(
            &project.id,
            None,
            ScheduledJobSettings {
                title: "Approval deadline".into(),
                instruction: "[MOCK:WRITE path=partial.txt content=partial] [MOCK:ASK_PERMISSION]"
                    .into(),
                schedule: JobSchedule {
                    cron: "* * * * *".into(),
                    time_zone: "UTC".into(),
                    catch_up_minutes: 360,
                },
                enabled: true,
                target: ScheduledJobTarget::Adapter {
                    adapter_id: "codex".into(),
                },
                approval_timeout_minutes: 0,
                quota_reserve_percent: Default::default(),
                fetch_and_fast_forward: false,
                draft_pull_request: false,
            },
            chrono::Utc::now() - chrono::TimeDelta::minutes(2),
        )
        .unwrap();
    let scheduler = mh_server::start_scheduled_jobs(
        AppState {
            switch: Arc::clone(&engine),
            auth: AuthConfig::for_listener("127.0.0.1:4410".parse().unwrap(), false, None).unwrap(),
            harness_jobs: Default::default(),
            github: Default::default(),
            terminals: Default::default(),
        },
        tokio_util::sync::CancellationToken::new(),
    );
    let run = tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            let runs = engine
                .store
                .scheduled_job_runs(&project.id, &job.id)
                .unwrap();
            if let Some(run) = runs.iter().find(|run| run.status == JobRunStatus::TimedOut) {
                break run.clone();
            }
            assert!(
                !runs.iter().any(|run| run.status == JobRunStatus::Failed
                    || run.status == JobRunStatus::NeedsReview),
                "{runs:?}"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();
    let sid = run.session_id.as_deref().unwrap();
    let member = engine.store.get_member(sid, "codex").unwrap();
    assert!(
        std::path::Path::new(member.worktree_path.as_deref().unwrap())
            .join("partial.txt")
            .is_file()
    );
    assert!(!root.join("partial.txt").exists());
    assert!(engine.list_pending_permissions(sid).await.is_empty());
    scheduler.abort();
    server.abort();
}

#[tokio::test]
async fn push_worker_is_public_but_subscription_api_requires_login() {
    let root = tempfile::tempdir().unwrap();
    let (base, _, _, server) = start_server_with_root(true, Some(root.path().to_path_buf())).await;
    let http = reqwest::Client::new();
    let worker = http
        .get(format!("{base}/job-push-worker.js"))
        .send()
        .await
        .unwrap();
    assert_eq!(worker.status(), reqwest::StatusCode::OK);
    assert!(
        worker.headers()["content-type"]
            .to_str()
            .unwrap()
            .contains("javascript")
    );
    assert!(worker.text().await.unwrap().contains("notificationclick"));
    let api = http
        .get(format!("{base}/api/job-push"))
        .send()
        .await
        .unwrap();
    assert_eq!(api.status(), reqwest::StatusCode::UNAUTHORIZED);
    server.abort();
}

#[tokio::test]
async fn owner_can_run_a_paused_job_and_cancel_its_active_turn() {
    let (base, engine, server, temp, _) = start_test_server_with_paths().await;
    let repo = dunce::canonicalize(temp.path()).unwrap().join("manual-job");
    std::fs::create_dir(&repo).unwrap();
    std::fs::write(repo.join("README.md"), "Manual job fixture").unwrap();
    init_git_repo(&repo).await.unwrap();
    let project = engine
        .store
        .upsert_project("Manual job", repo.to_str().unwrap(), true)
        .unwrap();
    let job = engine
        .store
        .save_scheduled_job(
            &project.id,
            None,
            ScheduledJobSettings {
                title: "Manual review".into(),
                instruction: "[MOCK:SLEEP ms=60000] [MOCK:WRITE path=manual.txt content=late]"
                    .into(),
                enabled: false,
                schedule: JobSchedule {
                    cron: "0 9 * * *".into(),
                    time_zone: "UTC".into(),
                    catch_up_minutes: 360,
                },
                target: ScheduledJobTarget::Adapter {
                    adapter_id: "codex".into(),
                },
                approval_timeout_minutes: 480,
                quota_reserve_percent: Default::default(),
                fetch_and_fast_forward: false,
                draft_pull_request: false,
            },
            chrono::Utc::now(),
        )
        .unwrap();

    let stop = tokio_util::sync::CancellationToken::new();
    let scheduler = mh_server::start_scheduled_jobs(
        AppState {
            switch: Arc::clone(&engine),
            auth: AuthConfig::for_listener("127.0.0.1:4410".parse().unwrap(), false, None).unwrap(),
            harness_jobs: Default::default(),
            github: Default::default(),
            terminals: Default::default(),
        },
        stop.clone(),
    );
    let http = reqwest::Client::new();
    let path = format!("{base}/api/projects/{}/jobs/{}", project.id, job.id);
    let response = http.post(format!("{path}/run")).send().await.unwrap();
    assert!(response.status().is_success());
    let run: mh_core::job_schedule::ScheduledJobRun = response.json().await.unwrap();
    assert_eq!(run.status, JobRunStatus::Queued);
    let duplicate = http.post(format!("{path}/run")).send().await.unwrap();
    assert_eq!(duplicate.status(), reqwest::StatusCode::CONFLICT);
    let sid = tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            let rows = engine
                .store
                .scheduled_job_runs(&project.id, &job.id)
                .unwrap();
            if let Some(sid) = rows
                .iter()
                .find(|row| row.id == run.id)
                .and_then(|row| row.session_id.as_ref())
                && engine
                    .get_member_statuses(sid)
                    .await
                    .get("codex")
                    .is_some_and(|(_, turn)| turn.is_some())
            {
                break sid.clone();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    let cancel = http
        .post(format!("{path}/runs/{}/cancel", run.id))
        .send()
        .await
        .unwrap();
    assert!(cancel.status().is_success());
    let cancelled: mh_core::job_schedule::ScheduledJobRun = cancel.json().await.unwrap();
    assert_eq!(cancelled.status, JobRunStatus::Cancelled);
    assert_eq!(cancelled.session_id.as_deref(), Some(sid.as_str()));
    stop.cancel();
    tokio::time::timeout(FIXTURE_TIMEOUT, scheduler)
        .await
        .unwrap()
        .unwrap();
    assert!(!repo.join("manual.txt").exists());
    let latest = engine
        .store
        .scheduled_jobs(&project.id)
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(latest.next_at, job.next_at);
    assert!(!latest.settings.enabled);
    assert_eq!(
        engine
            .store
            .scheduled_job_runs(&project.id, &job.id)
            .unwrap()[0]
            .status,
        JobRunStatus::Cancelled
    );
    server.abort();
}

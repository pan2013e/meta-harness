use std::{collections::HashMap, sync::Arc, time::Duration};

use mh_acp::{AcpSupervisor, QuotaTracker};
use mh_core::{AdapterConfig, AppConfig, AppPaths, SwitchConfig, WhiteboardAuthorKind};
use mh_server::{AppState, auth::AuthConfig, build_router};
use mh_store::{CreateWhiteboardParams, Store};
use mh_switch::SwitchEngine;
use reqwest::RequestBuilder;
use serde::Deserialize;
use serde_json::Value;
use tokio::net::TcpListener;

#[derive(Deserialize)]
struct Contract {
    create: Vec<Scenario>,
    patch: Vec<Scenario>,
    responses: HashMap<String, ExpectedResponse>,
}

#[derive(Deserialize)]
struct Scenario {
    name: String,
    request: Value,
    response: String,
}

#[derive(Deserialize)]
struct ExpectedResponse {
    session: Value,
    members: Option<Vec<Value>>,
}

fn contract() -> Contract {
    let source = include_str!("../../../web/src/types/sessionRestContract.fixture.ts");
    let json = source
        .split_once("export const sessionRestContract = ")
        .unwrap()
        .1
        .split_once(" satisfies ")
        .unwrap()
        .0;
    serde_json::from_str(json).unwrap()
}

fn substitute_board(payload: &mut Value, board_id: &str) {
    if payload.get("active_whiteboard_id").and_then(Value::as_str) == Some("fixture-board") {
        payload["active_whiteboard_id"] = Value::String(board_id.to_owned());
    }
}

fn assert_fields(actual: &Value, expected: &Value, case: &str) {
    for (name, value) in expected.as_object().unwrap() {
        assert_eq!(actual.get(name), Some(value), "{case}: {name}");
    }
}

async fn submit(http: RequestBuilder, payload: &Value, case: &str) -> Value {
    let response = http.json(payload).send().await.unwrap();
    let status = response.status();
    let body = response.text().await.unwrap();
    assert_eq!(status, reqwest::StatusCode::OK, "{case}: {body}");
    serde_json::from_str(&body).unwrap()
}

#[tokio::test]
async fn session_rest_requests_match_the_browser_contract() {
    let contract = contract();
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("project");
    std::fs::create_dir(&project_root).unwrap();
    let paths = AppPaths {
        config_dir: temp.path().join("config"),
        data_dir: temp.path().join("data"),
        workspaces_dir: temp.path().join("workspaces"),
    };
    let store = Store::open_in_memory().unwrap();
    let project = store
        .upsert_project("Contract project", project_root.to_str().unwrap(), false)
        .unwrap();
    let board_id = store
        .create_whiteboard(CreateWhiteboardParams {
            project_id: Some(project.id.clone()),
            session_id: None,
            title: "Contract board".into(),
            description: String::new(),
            is_default: true,
            actor_kind: WhiteboardAuthorKind::User,
            actor_id: "fixture".into(),
        })
        .unwrap()
        .summary
        .id;

    let executable = env!("CARGO_BIN_EXE_mh-test-fixture");
    let config = AppConfig {
        adapters: [(
            "fixture".into(),
            AdapterConfig {
                display_name: "Fixture Agent".into(),
                command: executable.into(),
                args: vec!["mock-agent".into()],
                ..AdapterConfig::default()
            },
        )]
        .into(),
        switch: SwitchConfig {
            max_agent_hops_per_user_turn: 9,
            default_permission_policy: "require_approval".into(),
            ..SwitchConfig::default()
        },
        ..AppConfig::default()
    };

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let state = AppState {
        switch: SwitchEngine::new_with_paths(
            config,
            store,
            AcpSupervisor::new(300),
            Arc::new(QuotaTracker::new()),
            executable.into(),
            String::new(),
            "fixture-token".into(),
            paths,
        ),
        auth: AuthConfig::for_listener(address, false, None).unwrap(),
        harness_jobs: Default::default(),
        github: Default::default(),
        terminals: Default::default(),
    };
    let server = tokio::spawn(async move { axum::serve(listener, build_router(state)).await });
    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let create_url = format!("http://{address}/api/projects/{}/sessions", project.id);
    let mut default_session_id = None;
    for case in contract.create {
        let expected = &contract.responses[&case.response];
        let created = submit(http.post(&create_url), &case.request, &case.name).await;
        assert_fields(&created["session"], &expected.session, &case.name);
        let actual_members = created["members"].as_array().unwrap();
        let expected_members = expected.members.as_ref().unwrap();
        assert_eq!(
            actual_members.len(),
            expected_members.len(),
            "{}",
            case.name
        );
        for (member, expected) in actual_members.iter().zip(expected_members) {
            assert_fields(member, expected, &case.name);
        }
        if case.response == "defaults" {
            default_session_id
                .get_or_insert_with(|| created["session"]["id"].as_str().unwrap().to_owned());
        }
    }

    let patch_url = format!(
        "http://{address}/api/sessions/{}",
        default_session_id.unwrap()
    );
    for mut case in contract.patch {
        let mut expected = contract.responses[&case.response].session.clone();
        substitute_board(&mut case.request, &board_id);
        substitute_board(&mut expected, &board_id);
        let patched = submit(http.patch(&patch_url), &case.request, &case.name).await;
        assert_fields(&patched["session"], &expected, &case.name);
    }
    server.abort();
}

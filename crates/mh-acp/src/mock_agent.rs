use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::Mutex;

#[derive(Default)]
struct State {
    cwd: Option<PathBuf>,
    mcp_server: Option<Value>,
    session_id: Option<String>,
    model: String,
    effort: String,
    cancel_requested: bool,
    legacy_task_running: bool,
}

/// Runs the deterministic offline Mock ACP Agent over stdio.
pub async fn run_mock_acp_agent_stdio(supports_fork: bool) {
    let stdin = tokio::io::stdin();
    let stdout = Arc::new(Mutex::new(tokio::io::stdout()));
    let state = Arc::new(Mutex::new(State {
        model: "mock-fast".into(),
        effort: "medium".into(),
        ..Default::default()
    }));
    let req_seq = Arc::new(AtomicI64::new(1000));
    let pending_client_calls = Arc::new(Mutex::new(HashMap::<
        i64,
        tokio::sync::oneshot::Sender<Value>,
    >::new()));

    let mut lines = BufReader::new(stdin).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };

        if msg.get("method").is_none() && msg.get("id").is_some() {
            if let Some(id) = msg.get("id").and_then(|v| v.as_i64())
                && let Some(tx) = pending_client_calls.lock().await.remove(&id)
            {
                let _ = tx.send(msg);
            }
            continue;
        }

        let id = msg.get("id").cloned();
        let method = msg
            .get("method")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let params = msg.get("params").cloned().unwrap_or(Value::Null);

        match method {
            "initialize" => {
                if let Some(marker) = std::env::var_os("MH_TEST_STALL_ACP_INITIALIZE") {
                    let _ = tokio::fs::write(marker, b"initializing").await;
                    continue;
                }
                if let Some(id) = id {
                    write_json(
                        &stdout,
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "protocolVersion": 1,
                                "agentInfo": { "name": "mock-acp-agent", "version": "0.1.0" },
                                "agentCapabilities": { "loadSession": true, "sessionCapabilities": if supports_fork {json!({"fork":{},"list":{},"archive":{}})} else {json!({"list":{},"archive":{}})}, "promptCapabilities": { "image": true } }
                            }
                        }),
                    )
                    .await;
                }
            }
            "session/list" | "thread/list" => {
                let listed = [
                    json!({"id":"fixture-external", "sessionId":"fixture-external", "title":"Outside fixture conversation", "size":524288}),
                ];
                if let Some(id) = id {
                    write_json(&stdout, json!({"jsonrpc":"2.0","id":id,"result":{"data": listed,"sessions":listed}})).await;
                }
            }
            "session/delete" | "thread/delete" | "session/archive" | "thread/archive"
            | "session/unarchive" | "thread/unarchive" => {
                let conversation = params["sessionId"]
                    .as_str()
                    .or_else(|| params["threadId"].as_str());
                if conversation.is_some()
                    && let Some(id) = id
                {
                    write_json(&stdout, json!({"jsonrpc":"2.0","id":id,"result":{}})).await;
                }
            }
            "session/new" | "session/load" | "session/fork" => {
                if let Some(dir) = std::env::var_os("MH_TEST_REQUIRE_NEW_TEMP_DIR")
                    && let Some(id) = &id
                    && let Err(error) = tokio::fs::create_dir(dir).await
                {
                    eprintln!("mock ACP could not create its new temporary directory: {error}");
                    write_json(
                        &stdout,
                        json!({"jsonrpc":"2.0", "id":id, "error":{
                            "code": -32603, "message": format!("Temporary directory unavailable: {error}")
                        }}),
                    )
                    .await;
                    continue;
                }
                let cwd = params
                    .get("cwd")
                    .and_then(|v| v.as_str())
                    .map(PathBuf::from);
                if let Some(folder) = &cwd
                    && let Some(id) = &id
                    && tokio::fs::remove_file(folder.join("mock-startup-disconnect-once"))
                        .await
                        .is_ok()
                {
                    write_json(
                        &stdout,
                        json!({"jsonrpc":"2.0", "id":id, "error":{
                            "code": -32001, "message": "connection refused during harness startup"
                        }}),
                    )
                    .await;
                    continue;
                }
                let mcp = params
                    .get("mcpServers")
                    .and_then(|v| v.as_array())
                    .and_then(|a| a.first())
                    .cloned();
                let sid = params
                    .get("sessionId")
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("mock_{}", uuid::Uuid::new_v4().simple()));
                let sid = if method == "session/fork" {
                    format!(
                        "fork_{}_{}",
                        &uuid::Uuid::new_v4().simple().to_string()[..8],
                        sid
                    )
                } else {
                    sid
                };
                {
                    let mut st = state.lock().await;
                    st.cwd = cwd;
                    st.mcp_server = mcp;
                    st.session_id = Some(sid.clone());
                }
                if let Some(id) = id {
                    let st = state.lock().await;
                    let config_options = if std::env::var("MH_TEST_OMIT_MODELS_FOR").as_deref()
                        == Ok(method)
                    {
                        json!([{ "id": "mode", "category": "mode", "currentValue": "default", "options": ["default"] }])
                    } else {
                        mock_config_options(&st.model, &st.effort)
                    };
                    write_json(
                        &stdout,
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "sessionId": sid,
                                "configOptions": config_options
                            }
                        }),
                    )
                    .await;
                }
            }
            "session/set_config_option" => {
                let cid = params
                    .get("configId")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default();
                let val = params
                    .get("value")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default();
                {
                    let mut st = state.lock().await;
                    if cid == "model" {
                        st.model = val.to_string();
                    } else if cid == "reasoning_effort" {
                        st.effort = val.to_string();
                    }
                }
                if let Some(id) = id {
                    let state = state.lock().await;
                    let result = if std::env::var_os("MH_TEST_EMPTY_SET_CONFIG_RESPONSE").is_some()
                    {
                        json!({})
                    } else {
                        json!({"configOptions": mock_config_options(&state.model, &state.effort)})
                    };
                    write_json(&stdout, json!({"jsonrpc":"2.0", "id":id, "result":result})).await;
                }
            }
            "session/cancel" => {
                state.lock().await.cancel_requested = true;
            }
            "session/prompt" => {
                let st_clone = Arc::clone(&state);
                let out_clone = Arc::clone(&stdout);
                let req_seq_clone = Arc::clone(&req_seq);
                let pending_clone = Arc::clone(&pending_client_calls);
                tokio::spawn(async move {
                    handle_prompt(
                        id,
                        params,
                        st_clone,
                        out_clone,
                        req_seq_clone,
                        pending_clone,
                    )
                    .await;
                });
            }
            _ => {
                if let Some(id) = id {
                    write_json(&stdout, json!({ "jsonrpc": "2.0", "id": id, "result": {} })).await;
                }
            }
        }
    }
}

fn mock_config_options(model: &str, effort: &str) -> Value {
    json!([
        {
            "id": "model", "category": "model", "name": "Model", "currentValue": model,
            "options": [
                { "value": "mock-fast", "name": "Mock Fast" },
                { "value": "mock-pro", "name": "Mock Pro" }
            ]
        },
        {
            "id": "reasoning_effort", "category": "thought_level", "name": "Reasoning Effort", "currentValue": effort,
            "options": [
                { "value": "low", "name": "Low" },
                { "value": "medium", "name": "Medium" },
                { "value": "high", "name": "High" }
            ]
        }
    ])
}

async fn handle_prompt(
    id: Option<Value>,
    params: Value,
    state: Arc<Mutex<State>>,
    stdout: Arc<Mutex<tokio::io::Stdout>>,
    req_seq: Arc<AtomicI64>,
    pending_calls: Arc<Mutex<HashMap<i64, tokio::sync::oneshot::Sender<Value>>>>,
) {
    let prompt_text = params
        .get("prompt")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();

    let (sid, cwd, mcp_spec, model, effort) = {
        let mut st = state.lock().await;
        st.cancel_requested = false;
        (
            st.session_id
                .clone()
                .unwrap_or_else(|| "mock_sess_1".into()),
            st.cwd.clone().unwrap_or_else(|| PathBuf::from(".")),
            st.mcp_server.clone(),
            st.model.clone(),
            st.effort.clone(),
        )
    };

    let task = strip_context_blocks(&prompt_text);
    if task.trim() == crate::background_work::CONTINUATION {
        let still_running = state.lock().await.legacy_task_running;
        let (status, text) = if still_running {
            (
                "running",
                "The continuation found the legacy task still running.",
            )
        } else {
            (
                "completed",
                "The continuation confirmed the legacy task finished.",
            )
        };
        for update in [
            json!({"sessionUpdate":"tool_call","toolCallId":"check-legacy","name":"TaskOutput",
                "rawInput":{"task_id":"fixture-background"},"status":"in_progress"}),
            json!({"sessionUpdate":"tool_call_update","toolCallId":"check-legacy","status":"completed",
                "rawOutput":{"status":status}}),
        ] {
            write_json(
                &stdout,
                json!({"jsonrpc":"2.0","method":"session/update",
                "params":{"sessionId":sid,"update":update}}),
            )
            .await;
        }
        emit_update(
            &stdout,
            &sid,
            "agent_message_chunk",
            json!({
                "type":"text","text":text
            }),
        )
        .await;
        if let Some(id) = id {
            write_json(
                &stdout,
                json!({"jsonrpc":"2.0","id":id,"result":{"stopReason":"end_turn"}}),
            )
            .await;
        }
        return;
    }
    if task.contains("[MOCK:BACKGROUND_SUBAGENT]") {
        mock_background_subagent(id, &sid, &stdout).await;
        return;
    }
    if let Some(ms) = extract_tag_attr(&task, "[MOCK:BACKGROUND", "ms")
        .and_then(|value| value.parse::<u64>().ok())
    {
        let legacy_mode = extract_tag_attr(&task, "[MOCK:BACKGROUND", "legacy");
        let legacy = matches!(legacy_mode.as_deref(), Some("true" | "running"));
        state.lock().await.legacy_task_running = legacy_mode.as_deref() == Some("running");
        let generic =
            extract_tag_attr(&task, "[MOCK:BACKGROUND", "generic").as_deref() == Some("true");
        mock_background_turn(
            id,
            &sid,
            ms,
            legacy,
            generic,
            &cwd,
            mcp_spec.as_ref(),
            &state,
            &stdout,
            &req_seq,
            &pending_calls,
        )
        .await;
        return;
    }

    let curation = task
        .trim()
        .strip_prefix("<memory_curation_request>")
        .and_then(|body| body.strip_suffix("</memory_curation_request>"));
    // The completed job's brief and reply are evidence for curation. Both can
    // contain mock commands that already ran in the original turn.
    let directive_text = if curation.is_some() && cwd.join("fixture-hold-curation").is_file() {
        r#"[MOCK:CURATE] [MOCK:PROGRESS text="Curator waiting"] [MOCK:SLEEP ms="60000"]"#
    } else if curation.is_some() {
        "[MOCK:CURATE]"
    } else {
        &task
    };

    if directive_text.contains("[MOCK:CODEX_TRANSPORT]") {
        emit_update(&stdout, &sid, "agent_message_chunk", json!({ "type": "text", "text":
            "Warning: Falling back from WebSockets to HTTPS transport. stream disconnected before completion: (os error 10061)"
        })).await;
        if let Some(id) = id {
            if directive_text.contains("[MOCK:NETWORK_UNRECOVERED]") {
                write_json(&stdout, json!({ "jsonrpc": "2.0", "id": id, "error": {
                    "code": -32001, "message": "stream disconnected before completion: connection refused"
                } })).await;
            } else {
                emit_update(
                    &stdout,
                    &sid,
                    "agent_message_chunk",
                    json!({ "type": "text", "text": "Connection restored." }),
                )
                .await;
                write_json(
                    &stdout,
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "end_turn" } }),
                )
                .await;
            }
        }
        return;
    }

    if directive_text.contains("[MOCK:AGY_MODEL_ERROR]")
        && !prompt_text.contains("Resume the interrupted task")
    {
        for text in [
            "\n⚠ failed to construct executor: unknown model key ",
            "MODEL_PLACEHOLDER_M534: model not found\n",
        ] {
            emit_update(
                &stdout,
                &sid,
                "agent_message_chunk",
                json!({ "type": "text", "text": text }),
            )
            .await;
        }
        if let Some(id) = id {
            write_json(
                &stdout,
                json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "end_turn" } }),
            )
            .await;
        }
        return;
    }

    let routing = directive_text.contains("<recipient_routing_request>");
    if routing || directive_text.contains("<session_title_request>") {
        let reply = if routing {
            let input = prompt_text
                .lines()
                .find_map(|line| serde_json::from_str::<Value>(line).ok());
            let recipient = input
                .as_ref()
                .and_then(|input| input.get("candidates")?.as_array()?.last())
                .and_then(Value::as_str);
            json!({ "recipients": recipient.into_iter().collect::<Vec<_>>() }).to_string()
        } else {
            let user_line = prompt_text
                .lines()
                .rev()
                .find(|line| !line.trim().is_empty() && !line.trim_start().starts_with('<'))
                .unwrap_or("Mock Session");
            let words: Vec<&str> = user_line.split_whitespace().take(4).collect();
            if words.is_empty() {
                "Mock Session Title".to_string()
            } else {
                words.join(" ")
            }
        };
        emit_update(
            &stdout,
            &sid,
            "agent_message_chunk",
            json!({ "type": "text", "text": reply }),
        )
        .await;
        if let Some(id) = id {
            write_json(
                &stdout,
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": { "stopReason": "end_turn" }
                }),
            )
            .await;
        }
        return;
    }

    if directive_text.contains("[MOCK:CHILD_UPDATE]") {
        let child_id = format!("{sid}-child");
        for (id, used, size) in [(&sid, 17_000, 475_000), (&child_id, 100, 2_000)] {
            write_json(
                &stdout,
                json!({"jsonrpc":"2.0", "method":"session/update", "params":{
                    "sessionId": id, "update":{"sessionUpdate":"usage_update", "used":used, "size":size}
                }}),
            )
            .await;
        }
        emit_update(
            &stdout,
            &child_id,
            "agent_message_chunk",
            json!({"type":"text","text":"Child-only content"}),
        )
        .await;
    }

    for (directive, tool_id, kind) in [
        ("[MOCK:READ_TOOL]", "mock-read", "read"),
        ("[MOCK:429_AFTER_EXECUTE]", "mock-execute", "execute"),
    ] {
        if directive_text.contains(directive) {
            write_json(
                &stdout,
                json!({
                    "jsonrpc": "2.0",
                    "method": "session/update",
                    "params": {
                        "sessionId": sid,
                        "update": {
                            "sessionUpdate": "tool_call", "toolCallId": tool_id,
                            "kind": kind, "status": "completed"
                        }
                    }
                }),
            )
            .await;
        }
    }

    if directive_text.contains("[MOCK:429]")
        || directive_text.contains("[MOCK:429_AFTER_EXECUTE]")
        || extract_tag_attr(directive_text, "[MOCK:429", "model").as_deref() == Some(model.as_str())
        || (directive_text.contains("<executor_conflict_resolution>")
            && cwd.join("fixture-rate-limit-resolution").is_file())
    {
        if let Some(id) = id {
            write_json(
                &stdout,
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": 429, "message": "429 rate limit exceeded on subscription" }
                }),
            )
            .await;
        }
        return;
    }

    if let Some(progress) = extract_tag_attr(directive_text, "[MOCK:PROGRESS", "text") {
        emit_update(
            &stdout,
            &sid,
            "agent_message_chunk",
            json!({ "type": "text", "text": progress }),
        )
        .await;
        emit_update(
            &stdout,
            &sid,
            "agent_thought_chunk",
            json!({ "type": "text", "text": "Continuing work" }),
        )
        .await;
    }

    if let Some(ms_str) = extract_tag_attr(directive_text, "[MOCK:SLEEP", "ms") {
        let ms: u64 = ms_str.parse().unwrap_or(2000);
        let gate =
            extract_tag_attr(directive_text, "[MOCK:SLEEP", "until").map(|path| cwd.join(path));
        let steps = (ms / 25).max(1);
        for _ in 0..steps {
            if gate.as_ref().is_some_and(|path| path.is_file()) {
                break;
            }
            if state.lock().await.cancel_requested {
                if let Some(id) = id {
                    write_json(
                        &stdout,
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": { "stopReason": "cancelled" }
                        }),
                    )
                    .await;
                }
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    emit_update(
        &stdout,
        &sid,
        "agent_thought_chunk",
        json!({ "type": "text", "text": format!("Mock planning on {model}:{effort}...") }),
    )
    .await;

    if let (Some(path), Some(content)) = (
        extract_tag_attr(directive_text, "[MOCK:WRITE", "path"),
        extract_tag_attr(directive_text, "[MOCK:WRITE", "content"),
    ) {
        let result = call_client(
            &stdout,
            &req_seq,
            &pending_calls,
            "fs/write_text_file",
            json!({
                "sessionId": sid,
                "path": path,
                "content": content.replace("\\n", "\n"),
            }),
        )
        .await;
        if let Some(error) = result.get("error") {
            emit_update(
                &stdout,
                &sid,
                "agent_thought_chunk",
                json!({"type":"text","text":format!("Mock filesystem write failed: {error}")}),
            )
            .await;
        }
    }

    if let Some(cmd_str) = extract_tag_attr(directive_text, "[MOCK:SH", "cmd") {
        let create_resp = call_client(
            &stdout,
            &req_seq,
            &pending_calls,
            "terminal/create",
            json!({ "sessionId": sid, "command": cmd_str }),
        )
        .await;
        if let Some(tid) = create_resp
            .get("result")
            .and_then(|r| r.get("terminalId"))
            .and_then(|v| v.as_str())
        {
            let _ = call_client(
                &stdout,
                &req_seq,
                &pending_calls,
                "terminal/wait_for_exit",
                json!({ "sessionId": sid, "terminalId": tid }),
            )
            .await;
            let _ = call_client(
                &stdout,
                &req_seq,
                &pending_calls,
                "terminal/release",
                json!({ "sessionId": sid, "terminalId": tid }),
            )
            .await;
        } else if let Some(error) = create_resp.get("error") {
            emit_update(
                &stdout,
                &sid,
                "agent_thought_chunk",
                json!({"type":"text","text":format!("Mock terminal launch failed: {error}")}),
            )
            .await;
        }
    }

    if let Some(conflict_path) = extract_tag_attr(directive_text, "[MOCK:RESOLVE_CONFLICT", "path")
    {
        let content = extract_tag_attr(directive_text, "[MOCK:RESOLVE_CONFLICT", "content")
            .unwrap_or_else(|| "resolved content\n".into())
            .replace("\\n", "\n");
        let full = cwd.join(&conflict_path);
        let _ = tokio::fs::write(&full, content).await;
        let _ = Command::new("git")
            .arg("-C")
            .arg(&cwd)
            .args(["add", "-A"])
            .status()
            .await;
        let _ = Command::new("git")
            .arg("-C")
            .arg(&cwd)
            .env("GIT_AUTHOR_NAME", "MockOrch")
            .env("GIT_COMMITTER_NAME", "MockOrch")
            .env("GIT_AUTHOR_EMAIL", "mock@local")
            .env("GIT_COMMITTER_EMAIL", "mock@local")
            .args(["commit", "-m", "chore: resolve conflict"])
            .status()
            .await;
    }

    let mut reply = format!("Completed on {model}:{effort}.");

    if cwd.join("fixture-ssh-resolution").is_file()
        && let Some((_, prompt)) =
            directive_text.split_once("<executor_conflict_resolution>Merge `")
        && let Some((branch, _)) = prompt.split_once('`')
    {
        let branch = mh_vfs::ssh::quote(branch);
        let git = "git -c user.name=Fixture -c user.email=fixture@local";
        let command = format!(
            "{git} merge --no-edit {branch} || {{ printf 'executor resolved' > conflict.txt && git add -- conflict.txt && {git} commit --no-edit; }}"
        );
        let terminal = call_client(
            &stdout,
            &req_seq,
            &pending_calls,
            "terminal/create",
            json!({"sessionId": sid, "command": command}),
        )
        .await;
        if let Some(id) = terminal["result"]["terminalId"].as_str() {
            let result = call_client(
                &stdout,
                &req_seq,
                &pending_calls,
                "terminal/wait_for_exit",
                json!({"sessionId": sid, "terminalId": id}),
            )
            .await;
            let _ = call_client(
                &stdout,
                &req_seq,
                &pending_calls,
                "terminal/release",
                json!({"sessionId": sid, "terminalId": id}),
            )
            .await;
            reply = format!(
                "SSH executor resolution exited with {}.",
                result["result"]["exitCode"]
            );
        }
    }

    if directive_text.contains("[MOCK:SCOPE_PROBE]") {
        let denied = call_client(
            &stdout,
            &req_seq,
            &pending_calls,
            "fs/write_text_file",
            json!({"sessionId":sid,"path":"crates/blocked.txt","content":"broker write"}),
        )
        .await;
        let allowed = call_client(
            &stdout,
            &req_seq,
            &pending_calls,
            "fs/write_text_file",
            json!({"sessionId":sid,"path":"web/allowed.txt","content":"compliant write"}),
        )
        .await;
        let _ = tokio::fs::write(cwd.join("crates/blocked.txt"), "simulated direct write").await;
        reply = format!(
            "Broker blocked: {}. Web write: {}.",
            denied.get("error").is_some(),
            allowed.get("error").is_none()
        );
    }

    if let Some(paths) = extract_tag_json(directive_text, "[MOCK:WRITE_BATCH", "args")
        .and_then(|args| args["paths"].as_array().cloned())
    {
        let mut written = Vec::new();
        for path in paths.iter().filter_map(Value::as_str) {
            let response = call_client(
                &stdout,
                &req_seq,
                &pending_calls,
                "fs/write_text_file",
                json!({"sessionId":sid,"path":path,"content":"fixture changed"}),
            )
            .await;
            if response.get("error").is_none() {
                written.push(path);
            }
        }
        reply = format!("Wrote {}", json!(written));
    }

    if let Ok(mode) = tokio::fs::read_to_string(cwd.join("fixture-resolution-mode")).await {
        let resolution = if mode.trim() == "executor"
            && let Some((_, instructions)) =
                directive_text.split_once("<executor_conflict_resolution>Merge `")
        {
            emit_update(
                &stdout,
                &sid,
                "agent_message_chunk",
                json!({"type":"text","text":"Mock executor is resolving the conflict."}),
            )
            .await;
            if let Some(folder) = cwd.parent() {
                let gate = folder.join("resolution.go");
                let _ = tokio::time::timeout(Duration::from_secs(90), async {
                    while !gate.is_file() {
                        if state.lock().await.cancel_requested {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(25)).await;
                    }
                })
                .await;
            }
            instructions
                .split_once('`')
                .map(|(branch, _)| (branch, "executor resolved"))
        } else if mode.trim() == "orchestrator"
            && directive_text.contains("<merge_conflict_escalation>")
        {
            directive_text
                .split_once("Merge commit `")
                .and_then(|(_, rest)| rest.split_once('`'))
                .map(|(commit, _)| (commit, "orchestrator resolved"))
        } else {
            None
        };
        if let Some((revision, resolution)) = resolution
            && !state.lock().await.cancel_requested
        {
            let _ =
                crate::worktree::run_git_with_author(&cwd, &["merge", "--no-edit", revision]).await;
            if crate::worktree::worktree_has_merge(&cwd)
                .await
                .unwrap_or(false)
            {
                let _ = tokio::fs::write(cwd.join("conflict.txt"), resolution).await;
                let _ = crate::worktree::run_git_with_author(&cwd, &["add", "--", "conflict.txt"])
                    .await;
                let _ = crate::worktree::run_git_with_author(&cwd, &["commit", "--no-edit"]).await;
            }
            reply = format!("Mock {resolution}.");
        }
    }

    if directive_text.contains("[MOCK:ASK_USER]") {
        let response = call_client(&stdout, &req_seq, &pending_calls, "elicitation/create", json!({
            "sessionId": sid, "mode":"form", "message":"Which strategy should I use?",
            "requestedSchema":{"type":"object","properties":{"strategy":{"type":"string", "enum":["Conservative", "Balanced"]}},"required":["strategy"]}
        })).await;
        reply = format!("Received user choice: {}", response["result"]);
    }

    if directive_text.contains("[MOCK:CODEX_REFUSAL]") {
        if directive_text.contains("[MOCK:BWRAP_FAILURE]") {
            write_json(&stdout, json!({
                "jsonrpc":"2.0", "method":"session/update",
                "params":{"sessionId":sid, "update":{
                    "sessionUpdate":"tool_call_update", "toolCallId":"sandbox",
                    "kind":"execute","status":"failed",
                    "rawOutput":{"exit_code":1},
                    "content":[{"type":"content","content":{"type":"text","text":"bwrap: setting up uid map: Permission denied"}}]
                }}
            })).await;
        }
        let mut options = vec![
            json!({"optionId":"cancel","kind":"reject_once"}),
            json!({"optionId":"allow_once","kind":"allow_once"}),
        ];
        if !directive_text.contains("[MOCK:CANCEL_ONLY]") {
            options.push(json!({"optionId":"decline","kind":"reject_once"}));
        }
        let response = call_client(
            &stdout,
            &req_seq,
            &pending_calls,
            "session/request_permission",
            json!({
                "sessionId":sid, "options":options,
                "toolCall":{"toolCallId":"permission-1","kind":"execute","title":"Unlisted command",
                    "rawInput":{"command":"unlisted-fixture-command"}}
            }),
        )
        .await;
        // codex-acp continues on decline. A protocol error or cancel ends the prompt.
        let choice = &response["result"]["outcome"]["optionId"];
        if choice == "allow_once" {
            if let Some(id) = id {
                write_json(
                    &stdout,
                    json!({"jsonrpc":"2.0","id":id,
                    "error":{"code":-32000,"message":"Unexpected permission grant"}}),
                )
                .await;
            }
            return;
        } else if choice == "decline" {
            reply = "Command declined, continuing without it".into();
        } else {
            if let Some(id) = id {
                write_json(
                    &stdout,
                    json!({"jsonrpc":"2.0","id":id,"result":{"stopReason":"cancelled"}}),
                )
                .await;
            }
            return;
        }
    }
    if directive_text.contains("[MOCK:ASK_PERMISSION]") {
        let response = call_client(&stdout, &req_seq, &pending_calls, "session/request_permission", json!({
            "sessionId": sid,
            "toolCall": {"toolCallId":"mock-approval","title":"Run the fixture action","kind":"execute"},
            "options":[{"optionId":"once","kind":"allow_once"},{"optionId":"reject","kind":"reject_once"}]
        })).await;
        reply = format!("Received permission decision: {}", response["result"]);
    }

    if let Some(tool) = extract_tag_attr(directive_text, "[MOCK:MCP", "tool") {
        let args_json = extract_tag_json(directive_text, "[MOCK:MCP", "args").unwrap_or(json!({}));
        if let Some(spec) = mcp_spec.as_ref() {
            let permission = extract_tag_attr(directive_text, "[MOCK:MCP", "permission");
            let allowed = if permission.as_deref() == Some("codex") {
                let server = spec["name"].as_str().unwrap_or_default();
                let call_id = format!("mock-mcp-{tool}");
                write_json(&stdout, json!({
                    "jsonrpc":"2.0","method":"session/update","params":{"sessionId":sid,
                        "update":{"sessionUpdate":"tool_call","toolCallId":call_id,
                            "kind":"execute","status":"in_progress","title":format!("{server}: {tool}"),
                            "_meta":{"is_mcp_tool_call":true},
                            "rawInput":{"server":server,"tool":tool,"arguments":args_json}}}
                })).await;
                let call_id = if directive_text.contains("[MOCK:UNMATCHED_ID]") {
                    "different-call"
                } else {
                    &call_id
                };
                let response = call_client(&stdout, &req_seq, &pending_calls, "session/request_permission", json!({
                    "sessionId":sid, "_meta":{"is_mcp_tool_approval":true},
                    "toolCall":{"toolCallId":call_id,"kind":"execute","status":"pending"},
                    "options":[{"optionId":"allow_once","kind":"allow_once"},{"optionId":"cancel","kind":"reject_once"}]
                })).await;
                response["result"]["outcome"]["optionId"] == "allow_once"
            } else if permission.as_deref() == Some("required") {
                let server = spec["name"].as_str().unwrap_or_default();
                let name = format!("mcp_{server}_{tool}");
                let response = call_client(
                    &stdout,
                    &req_seq,
                    &pending_calls,
                    "session/request_permission",
                    json!({
                        "sessionId": sid,
                        "toolCall": {
                            "name": name,
                            "kind": "other",
                            "title": format!("Run {name}"),
                            "rawInput": &args_json,
                        },
                        "options": [
                            {"optionId": "always", "kind": "allow_always"},
                            {"optionId": "once", "kind": "allow_once"},
                            {"optionId": "reject", "kind": "reject_once"}
                        ],
                    }),
                )
                .await;
                response["result"]["outcome"]["optionId"] == "once"
            } else {
                true
            };
            if allowed {
                let result = invoke_mcp_bridge(spec, &cwd, &tool, args_json.clone()).await;
                let server = spec["name"].as_str().unwrap_or_default();
                let failed = result
                    .as_ref()
                    .map_or(true, |value| value["isError"] == true);
                write_json(&stdout, json!({
                    "jsonrpc": "2.0",
                    "method": "session/update",
                    "params": {
                        "sessionId": sid,
                        "update": {
                            "sessionUpdate": "tool_call",
                            "toolCallId": format!("mock-mcp-{tool}"),
                            "title": format!("{server}: {tool}"),
                            "kind": "execute",
                            "status": if failed { "failed" } else { "completed" },
                            "rawInput": { "server": server, "tool": tool, "arguments": args_json },
                        }
                    }
                })).await;
                match result {
                    Ok(res) => reply = format!("MCP {tool} ok: {res}"),
                    Err(e) => reply = format!("MCP {tool} err: {e}"),
                }
            } else {
                reply = format!("MCP {tool} permission declined");
            }
        }
    }

    if directive_text.contains("[MOCK:ORCH_AUTO]")
        && let Some(spec) = mcp_spec.as_ref()
    {
        let quotas = invoke_mcp_bridge(spec, &cwd, "quota_get_status", json!({}))
            .await
            .unwrap_or(Value::Null);
        let target = pick_highest_headroom_member(&quotas, "codex");
        let (m, e) = if directive_text.to_ascii_lowercase().contains("typo") {
            ("mock-fast", "low")
        } else {
            ("mock-pro", "high")
        };
        let brief = extract_user_prompt_section(directive_text);
        let _ = invoke_mcp_bridge(
            spec,
            &cwd,
            "orchestrator_dispatch",
            json!({
                "rationale": format!("Selected @{target} with {m}:{e} based on headroom"),
                "dispatches": [{
                    "target": target,
                    "model": m,
                    "effort": e,
                    "task_brief": brief,
                    "mode": "parallel"
                }]
            }),
        )
        .await;
        reply = format!("Dispatched task to @{target} ({m}:{e}).");
    }

    if directive_text.contains("[MOCK:CURATE]")
        && let Some(spec) = mcp_spec.as_ref()
    {
        let header = curation
            .and_then(|body| body.trim_start().lines().next())
            .unwrap_or_default();
        let curated_member = header
            .strip_prefix("A job by @")
            .and_then(|s| s.split_whitespace().next())
            .unwrap_or("codex");
        let source_turn = header
            .rsplit_once("turn_id=")
            .and_then(|(_, rest)| rest.strip_suffix(") completed."));
        let _ = invoke_mcp_bridge(
            spec,
            &cwd,
            "memory_curate_job",
            json!({
                "member_handle": curated_member,
                "turn_id": source_turn,
                "task_brief": "Mock curated job",
                "curated_summary": format!("@{curated_member} completed module update cleanly"),
                "touched_modules": ["src/lib.rs"],
                "outcome": "completed"
            }),
        )
        .await;
        reply = "Curated episodic memory.".into();
    }

    if let Some(custom_reply) = extract_tag_attr(directive_text, "[MOCK:REPLY", "text") {
        reply = custom_reply;
    }
    if let Some(image) = params["prompt"]
        .as_array()
        .and_then(|blocks| blocks.iter().find(|block| block["type"] == "image"))
        && image["data"].as_str().is_some_and(|data| !data.is_empty())
    {
        reply = format!(
            "Received image ({})",
            image["mimeType"].as_str().unwrap_or_default()
        );
    }

    if directive_text.contains("[MOCK:STALE_TOOL]") {
        write_json(
            &stdout,
            json!({
                "jsonrpc":"2.0", "method":"session/update",
                "params": {"sessionId":sid, "update":{
                    "sessionUpdate":"tool_call", "toolCallId":"stale-tool",
                    "title":"Unfinished fixture tool", "kind":"execute", "status":"in_progress"
                }}
            }),
        )
        .await;
    }

    if directive_text.contains("[MOCK:STATUS_DURING_NARRATION]") {
        write_json(
            &stdout,
            json!({
                "jsonrpc":"2.0", "method":"session/update",
                "params": {"sessionId":sid, "update":{
                    "sessionUpdate":"tool_call", "toolCallId":"background",
                    "title":"Background test", "kind":"execute", "status":"in_progress"
                }}
            }),
        )
        .await;
        emit_update(
            &stdout,
            &sid,
            "agent_message_chunk",
            json!({
                "type":"text", "text":"The remaining checks cover the production"
            }),
        )
        .await;
        write_json(&stdout, json!({
            "jsonrpc":"2.0", "method":"session/update",
            "params": {"sessionId":sid, "update":{
                "sessionUpdate":"tool_call_update", "toolCallId":"background", "status":"completed"
            }}
        })).await;
        reply = " build and Rust behavior.".into();
    }
    emit_update(
        &stdout,
        &sid,
        "agent_message_chunk",
        json!({ "type": "text", "text": reply }),
    )
    .await;

    if let Some(id) = id {
        write_json(
            &stdout,
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": { "stopReason": "end_turn" }
            }),
        )
        .await;
    }
}

async fn mock_background_subagent(
    id: Option<Value>,
    sid: &str,
    stdout: &Arc<Mutex<tokio::io::Stdout>>,
) {
    write_json(
        stdout,
        json!({
            "jsonrpc": "2.0", "method": "session/update",
            "params": {"sessionId": sid, "update": {
                "sessionUpdate": "tool_call", "toolCallId": "fixture-subagent-parent",
                "name": "invoke_subagent", "title": "invoke_subagent", "kind": "execute",
                "status": "in_progress"
            }}
        }),
    )
    .await;
    emit_update(
        stdout,
        sid,
        "agent_message_chunk",
        json!({
            "type": "text", "text": "Subagent command started."
        }),
    )
    .await;
    if let Some(id) = id {
        write_json(
            stdout,
            json!({
                "jsonrpc": "2.0", "id": id, "result": {"stopReason": "end_turn"}
            }),
        )
        .await;
    }
    // The child links on its first frame only. Later frames arrive after
    // both the initial grace period and the first frame's quiet window.
    for (delay, text, linked) in [
        (500, "Child began working.", true),
        (1750, "Child is still working.", false),
        (1750, "Child finished after the reply.", false),
    ] {
        tokio::time::sleep(Duration::from_millis(delay)).await;
        let mut params = json!({"sessionId": "fixture-subagent-child", "update": {
            "sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}
        }});
        if linked {
            params["parentToolCallId"] = json!("fixture-subagent-parent");
        }
        write_json(
            stdout,
            json!({
                "jsonrpc": "2.0", "method": "session/update", "params": params,
            }),
        )
        .await;
    }
}

#[allow(clippy::too_many_arguments)]
async fn mock_background_turn(
    id: Option<Value>,
    sid: &str,
    ms: u64,
    legacy: bool,
    generic: bool,
    cwd: &Path,
    mcp_spec: Option<&Value>,
    state: &Mutex<State>,
    stdout: &Arc<Mutex<tokio::io::Stdout>>,
    req_seq: &Arc<AtomicI64>,
    pending_calls: &Arc<Mutex<HashMap<i64, tokio::sync::oneshot::Sender<Value>>>>,
) {
    let update = |body| {
        json!({
            "jsonrpc": "2.0", "method": "session/update",
            "params": {"sessionId": sid, "update": body},
        })
    };
    let _ = call_client(
        stdout,
        req_seq,
        pending_calls,
        "fs/write_text_file",
        json!({
            "sessionId":sid,"path":"background-start.txt","content":"initial work"
        }),
    )
    .await;
    if legacy {
        for item in [
            json!({"sessionUpdate":"tool_call","toolCallId":"legacy","name":"Bash",
                "rawInput":{"run_in_background":true},"status":"in_progress"}),
            json!({"sessionUpdate":"tool_call_update","toolCallId":"legacy","status":"completed",
                "rawOutput":{"backgroundTaskId":"fixture-background"}}),
        ] {
            write_json(stdout, update(item)).await;
        }
    } else if !generic {
        write_json(stdout, update(json!({
            "sessionUpdate":"async_task_spawned", "asyncTaskId":"fixture-background", "taskType":"local_bash"
        }))).await;
    }
    emit_update(
        stdout,
        sid,
        "agent_message_chunk",
        json!({
            "type":"text", "text":"Background command started."
        }),
    )
    .await;
    if let Some(id) = id {
        write_json(
            stdout,
            json!({"jsonrpc":"2.0", "id": id, "result":{"stopReason":"end_turn"}}),
        )
        .await;
    }
    if legacy {
        return;
    }
    if generic {
        tokio::time::sleep(Duration::from_millis(700)).await;
        write_json(
            stdout,
            update(json!({
                "sessionUpdate":"tool_call", "toolCallId":"generic", "kind":"execute",
                "title":"Fixture command"
            })),
        )
        .await;
    }
    tokio::time::sleep(Duration::from_millis(ms)).await;
    if state.lock().await.cancel_requested {
        return;
    }
    let write = call_client(
        stdout,
        req_seq,
        pending_calls,
        "fs/write_text_file",
        json!({
            "sessionId": sid, "path":"background.txt", "content":"background result"
        }),
    )
    .await;
    let mcp = if let Some(spec) = mcp_spec {
        invoke_mcp_bridge(
            spec,
            cwd,
            "chat_send_message",
            json!({
                "to": [], "content":"Background MCP posted this after the initial reply."
            }),
        )
        .await
        .is_ok_and(|value| value["isError"] != true)
    } else {
        false
    };
    let text = if mcp && write.get("error").is_none() {
        "Background command finished and the MCP call succeeded."
    } else {
        "Background fixture could not write or call MCP."
    };
    emit_update(
        stdout,
        sid,
        "agent_message_chunk",
        json!({"type":"text","text":text}),
    )
    .await;
    if generic {
        write_json(
            stdout,
            update(json!({
                "sessionUpdate":"tool_call_update", "toolCallId":"generic", "status":"completed"
            })),
        )
        .await;
    } else {
        write_json(stdout, update(json!({
        "sessionUpdate":"async_task_state_update", "asyncTaskId":"fixture-background", "state":"completed"
    }))).await;
    }
}

async fn invoke_mcp_bridge(
    spec: &Value,
    cwd: &Path,
    tool_name: &str,
    arguments: Value,
) -> Result<Value, String> {
    let command = spec
        .get("command")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "missing mcp command".to_string())?;
    let args: Vec<String> = spec
        .get("args")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();

    let mut cmd = Command::new(command);
    cmd.args(&args)
        .current_dir(cwd)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped());
    if let Some(envs) = spec.get("env").and_then(|v| v.as_array()) {
        for e in envs {
            if let (Some(k), Some(v)) = (
                e.get("name").and_then(|x| x.as_str()),
                e.get("value").and_then(|x| x.as_str()),
            ) {
                cmd.env(k, v);
            }
        }
    }

    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let mut c_in = child.stdin.take().ok_or("no mcp stdin")?;
    let c_out = child.stdout.take().ok_or("no mcp stdout")?;

    let req1 = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2024-11-05",
            "capabilities": {},
            "clientInfo": { "name": "mock-acp-agent", "version": "0.1.0" }
        }
    });
    let req2 = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {
            "name": tool_name,
            "arguments": arguments
        }
    });

    c_in.write_all(format!("{req1}\n{req2}\n").as_bytes())
        .await
        .map_err(|e| e.to_string())?;
    c_in.flush().await.map_err(|e| e.to_string())?;
    drop(c_in);

    let mut lines = BufReader::new(c_out).lines();
    let mut call_resp = Value::Null;
    while let Ok(Some(l)) = lines.next_line().await {
        if let Ok(v) = serde_json::from_str::<Value>(l.trim())
            && v.get("id").and_then(|x| x.as_i64()) == Some(2)
        {
            call_resp = v;
            break;
        }
    }
    let _ = child.kill().await;
    if let Some(err) = call_resp.get("error") {
        return Err(err.to_string());
    }
    call_resp
        .get("result")
        .filter(|result| result.is_object())
        .cloned()
        .ok_or_else(|| "MCP bridge closed without a tool result".to_string())
}

fn pick_highest_headroom_member(quotas: &Value, default_target: &str) -> String {
    let mut best_id = None;
    let mut best_pct = -1.0f64;
    let arr = quotas
        .get("content")
        .and_then(|c| c.as_array())
        .and_then(|a| a.first())
        .and_then(|t| t.get("text"))
        .and_then(|s| s.as_str())
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .unwrap_or_else(|| quotas.clone());

    if let Some(list) = arr.get("quotas").and_then(|q| q.as_array()) {
        for item in list {
            let pct = item
                .get("window_5h_remaining_pct")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            let limited = item.get("rate_limited_until").is_some_and(|v| !v.is_null());
            if !limited && pct > best_pct {
                best_pct = pct;
                best_id = item
                    .get("adapter_id")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
            }
        }
    }
    best_id.unwrap_or_else(|| default_target.to_string())
}

fn extract_user_prompt_section(text: &str) -> String {
    text.lines()
        .find(|l| !l.trim().is_empty() && !l.trim().starts_with('<'))
        .unwrap_or("execute requested task")
        .to_string()
}

async fn call_client(
    stdout: &Arc<Mutex<tokio::io::Stdout>>,
    req_seq: &Arc<AtomicI64>,
    pending: &Arc<Mutex<HashMap<i64, tokio::sync::oneshot::Sender<Value>>>>,
    method: &str,
    params: Value,
) -> Value {
    let id = req_seq.fetch_add(1, Ordering::Relaxed);
    let (tx, rx) = tokio::sync::oneshot::channel();
    pending.lock().await.insert(id, tx);
    write_json(
        stdout,
        json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        }),
    )
    .await;
    rx.await.unwrap_or(Value::Null)
}

async fn emit_update(
    stdout: &Arc<Mutex<tokio::io::Stdout>>,
    sid: &str,
    update_kind: &str,
    content: Value,
) {
    write_json(
        stdout,
        json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": sid,
                "update": {
                    "sessionUpdate": update_kind,
                    "content": content
                }
            }
        }),
    )
    .await;
}

async fn write_json(stdout: &Arc<Mutex<tokio::io::Stdout>>, val: Value) {
    let mut guard = stdout.lock().await;
    if let Ok(line) = serde_json::to_string(&val) {
        let _ = guard.write_all(line.as_bytes()).await;
        let _ = guard.write_all(b"\n").await;
        let _ = guard.flush().await;
    }
}

fn strip_context_blocks(raw: &str) -> String {
    let mut s = raw.to_string();
    for (open, close) in [
        ("<meta_harness_context>", "</meta_harness_context>"),
        ("<access_scope>", "</access_scope>"),
        ("<attached_files>", "</attached_files>"),
        ("<persona_instructions", "</persona_instructions>"),
        (
            "<session_compacted_summary>",
            "</session_compacted_summary>",
        ),
        ("<group_chat_updates", "</group_chat_updates>"),
        ("<available_skills", "</available_skills>"),
        ("<activated_skills", "</activated_skills>"),
        ("<orchestrator_telemetry>", "</orchestrator_telemetry>"),
        ("<interactive_questions>", "</interactive_questions>"),
        ("<slash_commands>", "</slash_commands>"),
    ] {
        while let Some(start) = s.find(open) {
            if let Some(end_rel) = s[start..].find(close) {
                s.replace_range(start..start + end_rel + close.len(), "");
            } else {
                break;
            }
        }
    }
    s
}

fn extract_tag_attr(text: &str, tag: &str, attr: &str) -> Option<String> {
    let (_, rest) = text.split_once(tag)?;
    let mut quoted = false;
    let end = rest.char_indices().find_map(|(index, ch)| match ch {
        '"' => {
            quoted = !quoted;
            None
        }
        ']' if !quoted => Some(index),
        _ => None,
    })?;
    let body = &rest[..end];

    let quoted_key = format!("{attr}=\"");
    if let Some(k_pos) = body.find(&quoted_key) {
        let rest = &body[k_pos + quoted_key.len()..];
        let q_end = rest.find('"')?;
        return Some(rest[..q_end].to_string());
    }

    let bare_key = format!("{attr}=");
    let k_pos = body.find(&bare_key)?;
    let rest = body[k_pos + bare_key.len()..].trim_start();
    let val: String = rest
        .chars()
        .take_while(|c| !c.is_whitespace() && *c != ']')
        .collect();
    if val.is_empty() { None } else { Some(val) }
}

fn extract_tag_json(text: &str, tag: &str, attr: &str) -> Option<Value> {
    let start = text.find(tag)?;
    let body = &text[start + tag.len()..];
    let key = format!("{attr}=");
    let k_pos = body.find(&key)?;
    if body[..k_pos].contains(']') {
        return None;
    }
    let rest = body[k_pos + key.len()..].trim_start();
    let mut values = serde_json::Deserializer::from_str(rest).into_iter::<Value>();
    let value = values.next()?.ok()?;
    rest[values.byte_offset()..]
        .trim_start()
        .starts_with(']')
        .then_some(value)
}

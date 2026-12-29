use serde_json::{Value, json};
use std::collections::HashMap;

use super::{AcpClient, AcpError, RequestPermissionParams};

fn codex_switch_call(update: &Value) -> Option<(&str, &str)> {
    let input = update.get("rawInput")?;
    let tool = input["tool"].as_str()?;
    let title = update["title"].as_str()?;
    let title_tool = title.strip_prefix("mcp.meta-harness-switch.").or_else(|| {
        // codex-acp 2.18 reports the server and tool separately in the title.
        if update["_meta"]["is_mcp_tool_call"] != true {
            return None;
        }
        title.strip_prefix("meta-harness-switch: ")
    })?;
    if update["kind"] != "execute"
        || input["server"] != "meta-harness-switch"
        || !input["arguments"].is_object()
        || title_tool != tool
    {
        return None;
    }
    Some((
        update["toolCallId"].as_str().filter(|id| !id.is_empty())?,
        tool,
    ))
}

/// Pending switch calls and refusal diagnostics expire with the prompt.
#[derive(Default)]
pub(super) struct TurnPermissions {
    switch_calls: HashMap<String, String>,
    sandbox_failed: bool,
    denied: Option<String>,
    pub(super) stopped: bool,
}

impl TurnPermissions {
    pub(super) fn observe(&mut self, kind: &str, update: &Value) {
        let finished = matches!(update["status"].as_str(), Some("completed" | "failed"));
        if let Some(id) = update["toolCallId"].as_str()
            && (kind == "tool_call" || finished)
        {
            self.switch_calls.remove(id);
            if !finished && let Some((id, tool)) = codex_switch_call(update) {
                self.switch_calls.insert(id.to_owned(), tool.to_owned());
            }
        }
        if update["status"] != "failed" {
            return;
        }
        let output = &update["rawOutput"];
        let meta = &update["_meta"];
        self.sandbox_failed |= [
            output.as_str(),
            output["stderr"].as_str(),
            meta["terminal_output"]["data"].as_str(),
            meta["terminal_output_delta"]["data"].as_str(),
        ]
        .into_iter()
        .flatten()
        .chain(
            update["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|block| block["content"]["text"].as_str()),
        )
        .any(|text| text.contains("bwrap: setting up uid map: Permission denied"));
    }

    pub(super) fn cancellation(self) -> AcpError {
        if self.stopped {
            return AcpError::Cancelled;
        }
        match self.denied {
            Some(reason) => AcpError::PermissionDenied(reason),
            None if self.sandbox_failed => AcpError::SandboxUnavailable,
            None => AcpError::Cancelled,
        }
    }
}

// Codex uses reject_once for both "decline" (continue) and "cancel" (end the turn).
// Never select an ambiguous ID, even if one occurrence looks like a refusal.
fn offers_decline(options: &[Value]) -> bool {
    let mut matches = options
        .iter()
        .filter(|opt| opt["optionId"] == "decline" || opt["id"] == "decline");
    matches
        .next()
        .is_some_and(|opt| opt["optionId"] == "decline" && opt["kind"] == "reject_once")
        && matches.next().is_none()
}

impl AcpClient {
    // Codex's ACP adapter sometimes sends only the call ID in a permission request.
    // Trust only a matching notification from this native session and this active turn.
    pub(super) async fn take_codex_switch_call(
        &self,
        params: &RequestPermissionParams,
    ) -> Option<String> {
        if !self.is_codex
            || params.tool_call["kind"] != "execute"
            || ["name", "title", "rawInput"]
                .iter()
                .any(|key| !params.tool_call[*key].is_null())
            || self.acp_session_id.read().await.as_deref() != Some(params.session_id.as_str())
        {
            return None;
        }
        let call_id = params.tool_call["toolCallId"].as_str()?;
        self.active_stream
            .lock()
            .await
            .as_mut()?
            .codex_permissions
            .switch_calls
            .remove(call_id)
    }

    pub(super) async fn request_permission(
        &self,
        params: RequestPermissionParams,
    ) -> Result<Value, AcpError> {
        let read_only_turn = if self.is_codex
            && self.acp_session_id.read().await.as_deref() == Some(params.session_id.as_str())
        {
            self.broker.active_read_only_turn().await
        } else {
            None
        };
        let decline = offers_decline(&params.options);
        let result = self.broker.handle_request_permission(params).await;
        let (Some(turn), Err(AcpError::PermissionDenied(reason))) = (read_only_turn, &result)
        else {
            return result;
        };
        let mut stream = self.active_stream.lock().await;
        let Some(active) = stream
            .as_mut()
            .filter(|s| s.turn_id == turn && !s.codex_permissions.stopped)
        else {
            return result;
        };
        if decline {
            return Ok(json!({"outcome":{"outcome":"selected","optionId":"decline"}}));
        }
        let sandbox = if active.codex_permissions.sandbox_failed {
            "Codex reported a bwrap sandbox startup failure (uid map permission denied). "
        } else {
            ""
        };
        active.codex_permissions.denied = Some(format!(
            "{sandbox}Read-only request denied. Codex offered no unambiguous decline option. {reason}"
        ));
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn correlates_codex_218_switch_calls_only_with_matching_mcp_metadata() {
        let call = json!({
            "kind":"execute", "toolCallId":"mcp-3", "title":"meta-harness-switch: skill_read",
            "_meta":{"is_mcp_tool_call":true},
            "rawInput":{"server":"meta-harness-switch","tool":"skill_read","arguments":{"name":"test"}}
        });
        assert_eq!(codex_switch_call(&call), Some(("mcp-3", "skill_read")));
        for (path, value) in [
            ("/_meta/is_mcp_tool_call", Value::Null),
            ("/title", json!("meta-harness-switch: skill_list")),
            ("/kind", json!("read")),
            ("/rawInput/server", json!("another-server")),
            ("/rawInput/arguments", json!("not an object")),
            ("/toolCallId", json!("")),
        ] {
            let mut invalid = call.clone();
            *invalid.pointer_mut(path).unwrap() = value;
            assert_eq!(codex_switch_call(&invalid), None, "{path}");
        }
    }

    #[test]
    fn correlates_structured_codex_switch_calls_without_matching_shell_requests() {
        let mut update = json!({
            "kind":"execute", "toolCallId":"exec-1", "title":"mcp.meta-harness-switch.peer_consult",
            "rawInput":{"server":"meta-harness-switch","tool":"peer_consult","arguments":{"target":"antigravity"}}
        });
        assert_eq!(codex_switch_call(&update), Some(("exec-1", "peer_consult")));
        update["rawInput"]["server"] = json!("different-server");
        assert_eq!(codex_switch_call(&update), None);
        update["rawInput"] = json!({"command":"git status"});
        assert_eq!(codex_switch_call(&update), None);
        update["rawInput"] =
            json!({"server":"meta-harness-switch","tool":"chat_send_message","arguments":{}});
        assert_eq!(codex_switch_call(&update), None);
    }

    #[test]
    fn completed_or_replaced_calls_cannot_authorize_a_later_request() {
        let mut turn = TurnPermissions::default();
        let call = json!({
            "kind":"execute","toolCallId":"1","title":"meta-harness-switch: skill_read",
            "_meta":{"is_mcp_tool_call":true},
            "rawInput":{"server":"meta-harness-switch","tool":"skill_read","arguments":{}}
        });
        for status in ["failed", "completed"] {
            turn.observe("tool_call", &call);
            assert_eq!(turn.switch_calls["1"], "skill_read");
            turn.observe(
                "tool_call_update",
                &json!({"toolCallId":"1", "status":status}),
            );
            assert!(turn.switch_calls.is_empty());
        }
        turn.observe("tool_call", &call);
        turn.observe(
            "tool_call",
            &json!({"kind":"execute","toolCallId":"1","rawInput":{"command":"pwd"}}),
        );
        assert!(turn.switch_calls.is_empty());
    }

    #[test]
    fn never_turns_a_refusal_into_a_grant_or_an_ambiguous_choice() {
        let decline = json!({"optionId":"decline","kind":"reject_once"});
        let cancel = json!({"optionId":"cancel","kind":"reject_once"});
        assert!(offers_decline(&[cancel.clone(), decline.clone()]));
        assert!(offers_decline(&[decline.clone(), cancel.clone()]));
        assert!(!offers_decline(&[cancel]));
        let grant = json!({"optionId":"decline","kind":"allow_once"});
        assert!(!offers_decline(std::slice::from_ref(&grant)));
        assert!(!offers_decline(&[decline, grant]));
    }

    #[test]
    fn failed_sandbox_and_stop_are_distinct_even_without_a_permission_request() {
        let mut failure = TurnPermissions::default();
        let mut update = json!({
            "status":"failed", "rawOutput":{"exit_code":1},
            "content":[{"type":"content","content":{"type":"text","text":"bwrap: setting up uid map: Permission denied"}}]
        });
        failure.observe("tool_call_update", &update);
        assert!(failure.cancellation().to_string().contains("bwrap"));
        let mut stopped = TurnPermissions {
            stopped: true,
            ..Default::default()
        };
        stopped.observe("tool_call_update", &update);
        assert!(matches!(stopped.cancellation(), AcpError::Cancelled));
        update["status"] = json!("completed");
        let mut unrelated = TurnPermissions::default();
        unrelated.observe("tool_call_update", &update);
        assert!(matches!(unrelated.cancellation(), AcpError::Cancelled));
    }

    #[test]
    fn stop_takes_priority_over_an_earlier_refusal() {
        let stopped = TurnPermissions {
            denied: Some("denied".into()),
            stopped: true,
            ..Default::default()
        };
        assert!(matches!(stopped.cancellation(), AcpError::Cancelled));
    }
}

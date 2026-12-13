use std::collections::{HashMap, HashSet};
use std::time::Duration;

use serde_json::Value;

const UNHINTED_GRACE: Duration = Duration::from_secs(2);

pub(crate) const CONTINUATION_AFTER: Duration = Duration::from_secs(45);
pub(crate) const CONTINUATION: &str = "Your background tasks may have finished. Check the status of those tasks with your task tools, report their results, and finish this turn. Do not launch new background work.";

#[derive(Default)]
pub(crate) struct BackgroundWork {
    tools: HashSet<String>,
    response_received: bool,
    late_update: bool,
    live: HashSet<String>,
    legacy: HashSet<String>,
    completed: HashSet<String>,
    calls: HashMap<String, BackgroundCall>,
}

enum BackgroundCall {
    Launch,
    Inspect(String),
}

impl BackgroundWork {
    pub fn outstanding(&self) -> bool {
        !self.tools.is_empty() || !self.live.is_empty() || !self.legacy.is_empty()
    }

    pub fn mark_response(&mut self) -> bool {
        self.tools.clear();
        !std::mem::replace(&mut self.response_received, true)
    }

    pub fn response_received(&self) -> bool {
        self.response_received
    }

    pub fn visible_wait(&self) -> bool {
        self.outstanding() || self.late_update
    }

    pub fn observe_late_update(&mut self) {
        self.late_update |= self.response_received;
    }

    pub fn legacy_only(&self) -> bool {
        !self.legacy.is_empty() && self.live.is_empty() && self.tools.is_empty()
    }

    pub fn quiet_period(&self, configured: Duration) -> Duration {
        if self.visible_wait() {
            configured
        } else {
            configured.min(UNHINTED_GRACE)
        }
    }

    pub fn can_finish(&self, continued: bool) -> bool {
        !self.outstanding() || (continued && self.legacy_only())
    }

    pub fn observe(&mut self, kind: &str, update: &Value, claude_legacy_hints: bool) {
        match kind {
            "async_task_spawned" | "async_task_progress" | "async_task_state_update" => {
                let Some(id) = update["asyncTaskId"].as_str().filter(|id| valid_id(id)) else {
                    return;
                };
                if terminal(update["state"].as_str()) {
                    self.complete(id);
                } else if !self.completed.contains(id)
                    && (kind == "async_task_spawned" || self.legacy.contains(id))
                {
                    self.legacy.remove(id);
                    self.live.insert(id.to_owned());
                }
            }
            "tool_call" | "tool_call_update" => {
                if self.response_received
                    && let Some(id) = update["toolCallId"].as_str()
                {
                    let status = update["status"].as_str();
                    if terminal(status) {
                        self.tools.remove(id);
                    } else if kind == "tool_call"
                        && matches!(status, None | Some("pending" | "in_progress" | "running"))
                    {
                        self.tools.insert(id.to_owned());
                    }
                }
                if claude_legacy_hints {
                    self.observe_tool(update);
                }
            }
            _ => {}
        }
    }

    fn observe_tool(&mut self, update: &Value) {
        let Some(call_id) = update["toolCallId"].as_str() else {
            return;
        };
        let input = &update["rawInput"];
        let output = &update["rawOutput"];
        let name = update["_meta"]["claudeCode"]["toolName"]
            .as_str()
            .or_else(|| update["name"].as_str())
            .or_else(|| update["title"].as_str());
        match name {
            Some("Monitor") => {
                self.calls
                    .insert(call_id.to_owned(), BackgroundCall::Launch);
            }
            Some("Bash" | "Agent" | "Task") if input["run_in_background"] == true => {
                self.calls
                    .insert(call_id.to_owned(), BackgroundCall::Launch);
            }
            Some("TaskOutput" | "TaskStop") => {
                if let Some(id) = input["task_id"].as_str().filter(|id| valid_id(id)) {
                    self.calls
                        .insert(call_id.to_owned(), BackgroundCall::Inspect(id.to_owned()));
                }
            }
            _ => {}
        }
        if !terminal(update["status"].as_str()) {
            return;
        }
        let call = self.calls.remove(call_id);
        if update["status"] != "completed" {
            return;
        }
        match call {
            Some(BackgroundCall::Launch) => {
                let id = ["backgroundTaskId", "taskId", "agentId"]
                    .iter()
                    .find_map(|key| output[key].as_str().filter(|id| valid_id(id)))
                    .or_else(|| legacy_task_id(output.as_str()?))
                    .or_else(|| {
                        update["content"]
                            .as_array()?
                            .iter()
                            .filter_map(|item| item["content"]["text"].as_str())
                            .find_map(legacy_task_id)
                    });
                if let Some(id) = id
                    && !self.live.contains(id)
                    && !self.completed.contains(id)
                {
                    self.legacy.insert(id.to_owned());
                }
            }
            Some(BackgroundCall::Inspect(id))
                if terminal(output["status"].as_str())
                    || terminal(output["task"]["status"].as_str())
                    || output
                        .as_str()
                        .is_some_and(|text| tool_output_completed(text, &id))
                    || update["content"].as_array().is_some_and(|items| {
                        items.iter().any(|item| {
                            item["content"]["text"]
                                .as_str()
                                .is_some_and(|text| tool_output_completed(text, &id))
                        })
                    }) =>
            {
                self.complete(&id);
            }
            _ => {}
        }
    }

    fn complete(&mut self, id: &str) {
        self.live.remove(id);
        self.legacy.remove(id);
        self.completed.insert(id.to_owned());
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn terminal(status: Option<&str>) -> bool {
    matches!(
        status,
        Some("completed" | "failed" | "stopped" | "cancelled" | "killed")
    )
}

fn legacy_task_id(text: &str) -> Option<&str> {
    text.lines().find_map(|line| {
        let rest = line
            .trim()
            .strip_prefix("Command running in background with ID: ")
            .or_else(|| line.trim().strip_prefix("agentId: "))?;
        let id = rest.split_whitespace().next()?.trim_end_matches('.');
        valid_id(id).then_some(id)
    })
}

fn tool_output_completed(text: &str, expected_id: &str) -> bool {
    // TaskOutput includes command stdout after the header. Only the header
    // reports task state, even if stdout contains the same tags.
    let header = text.split("<output>").next().unwrap_or_default();
    let mut id = None;
    let mut status = None;
    for line in header.lines().map(str::trim) {
        if let Some(value) = line
            .strip_prefix("<task_id>")
            .and_then(|line| line.strip_suffix("</task_id>"))
        {
            id = Some(value);
        }
        if let Some(value) = line
            .strip_prefix("<status>")
            .and_then(|line| line.strip_suffix("</status>"))
        {
            status = Some(value);
        }
    }
    id == Some(expected_id) && terminal(status)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn legacy_bash_result_is_superseded_by_structured_lifecycle() {
        let mut work = BackgroundWork::default();
        work.observe(
            "tool_call",
            &json!({
                "toolCallId":"call", "_meta":{"claudeCode":{"toolName":"Bash"}},
                "rawInput":{"run_in_background":true}, "status":"in_progress"
            }),
            true,
        );
        work.observe("tool_call_update", &json!({
            "toolCallId":"call","status":"completed",
            "content":[{"type":"content","content":{"type":"text","text":"Command running in background with ID: task1. Output is being written."}}]
        }), true);
        assert!(work.outstanding());
        assert!(work.legacy_only());
        work.observe("async_task_spawned", &json!({"asyncTaskId":"task1"}), true);
        assert!(work.outstanding());
        assert!(!work.legacy_only());
        work.observe(
            "async_task_state_update",
            &json!({"asyncTaskId":"task1","state":"completed"}),
            true,
        );
        assert!(!work.outstanding());
        work.observe("async_task_progress", &json!({"asyncTaskId":"task1"}), true);
        assert!(!work.outstanding());
    }

    #[test]
    fn only_task_output_header_can_confirm_legacy_completion() {
        let mut work = BackgroundWork::default();
        work.observe(
            "tool_call",
            &json!({
                "toolCallId":"launch", "name":"Agent",
                "rawInput":{"run_in_background":true}
            }),
            true,
        );
        work.observe(
            "tool_call_update",
            &json!({
                "toolCallId":"launch","status":"completed","rawOutput":{"agentId":"worker-1"}
            }),
            true,
        );
        assert!(work.legacy_only());
        for (call, status, remains) in [("first", "running", true), ("second", "completed", false)]
        {
            work.observe(
                "tool_call",
                &json!({
                    "toolCallId":call,"name":"TaskOutput","rawInput":{"task_id":"worker-1"}
                }),
                true,
            );
            work.observe("tool_call_update", &json!({
                "toolCallId":call,"status":"completed","rawOutput":
                    format!("<task_id>worker-1</task_id>\n<status>{status}</status>\n<output>\n<status>completed</status>\n</output>")
            }), true);
            assert_eq!(work.outstanding(), remains);
        }
    }

    #[test]
    fn stale_foreground_tools_do_not_extend_the_grace() {
        let mut work = BackgroundWork::default();
        let full_quiet = Duration::from_secs(20);
        work.observe(
            "tool_call",
            &json!({"toolCallId":"before","status":"pending"}),
            false,
        );
        assert!(work.mark_response());
        work.observe(
            "tool_call_update",
            &json!({"toolCallId":"before","status":"in_progress"}),
            false,
        );
        assert!(work.can_finish(false));
        assert_eq!(work.quiet_period(full_quiet), Duration::from_secs(2));
        assert_eq!(work.quiet_period(Duration::ZERO), Duration::ZERO);

        work.observe_late_update();
        work.observe(
            "tool_call",
            &json!({"toolCallId":"late","status":"in_progress"}),
            false,
        );
        assert!(!work.can_finish(false));
        assert_eq!(work.quiet_period(full_quiet), full_quiet);
        assert!(!work.legacy_only());
        work.observe(
            "tool_call_update",
            &json!({"toolCallId":"late","status":"completed"}),
            false,
        );
        assert!(work.can_finish(false));

        work.observe(
            "tool_call",
            &json!({"toolCallId":"resume","status":"in_progress"}),
            false,
        );
        assert!(!work.can_finish(false));
        assert!(!work.mark_response());
        assert!(work.can_finish(false));
    }

    #[test]
    fn a_completed_continuation_can_end_a_legacy_only_wait() {
        let mut work = BackgroundWork::default();
        work.legacy.insert("legacy-task".into());
        assert!(!work.can_finish(false));
        assert!(work.can_finish(true));
        work.observe(
            "async_task_spawned",
            &json!({"asyncTaskId":"another-task"}),
            false,
        );
        assert!(!work.can_finish(true));
    }

    #[test]
    fn late_tool_call_without_status_is_pending_until_completed() {
        let mut work = BackgroundWork::default();
        work.mark_response();
        work.observe("tool_call", &json!({"toolCallId":"late"}), false);
        assert!(work.outstanding());
        work.observe(
            "tool_call_update",
            &json!({"toolCallId":"late","status":"completed"}),
            false,
        );
        assert!(work.can_finish(false));
    }
}

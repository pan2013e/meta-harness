use std::io::{self, Write};

use serde_json::{Value, json};

use crate::{TrajectoryActivity, TrajectoryEvent, TrajectoryEventKind};

pub const MAX_TRAJECTORY_EVENT_BYTES: usize = 16 * 1024;
const PREVIEW_CHARS: usize = 160;
const MAX_RUNNING_TOOLS: usize = 32;

/// Small, transient summary derived from the same events as the full drawer.
#[derive(Default)]
pub struct TrajectoryActivityTracker {
    latest: Option<TrajectoryActivity>,
    running: Vec<(String, TrajectoryActivity)>,
    thought: Option<(&'static str, String)>,
}

impl TrajectoryActivityTracker {
    pub fn latest(&self) -> Option<&TrajectoryActivity> {
        self.running
            .last()
            .map(|(_, activity)| activity)
            .or(self.latest.as_ref())
    }

    pub fn observe(&mut self, kind: TrajectoryEventKind, payload: &Value) {
        if kind != TrajectoryEventKind::Thought {
            self.thought = None;
        }
        let field = |name: &str| payload[name].as_str();
        let (label, text) = match kind {
            TrajectoryEventKind::Thought => {
                let label = match field("kind") {
                    Some("network") => "Connection",
                    Some("narration") => "Progress note",
                    _ => "Thinking",
                };
                let Some(text) = field("text") else {
                    return;
                };
                let text = tail(text, 2 * PREVIEW_CHARS);
                let prior = self
                    .thought
                    .as_ref()
                    .filter(|(prior, _)| *prior == label && label != "Progress note")
                    .map_or("", |(_, previous)| previous.as_str());
                let joined = format!("{prior}{text}");
                let text = tail(&joined, 2 * PREVIEW_CHARS).to_owned();
                self.latest = activity(kind, label, &text, true).or(self.latest.take());
                self.thought = Some((label, text));
                return;
            }
            TrajectoryEventKind::ToolCall | TrajectoryEventKind::Terminal => {
                self.observe_tool(kind, payload);
                return;
            }
            TrajectoryEventKind::Diff => ("Edited", field("path")),
            TrajectoryEventKind::Skill => ("Loaded skill", field("skill_name")),
            TrajectoryEventKind::Error => ("Error", field("text").or_else(|| field("message"))),
            TrajectoryEventKind::Plan => ("Plan", field("text").or_else(|| field("summary"))),
        };
        if let Some(next) = text.and_then(|text| activity(kind, label, text, false)) {
            self.latest = Some(next);
        }
    }

    fn observe_tool(&mut self, kind: TrajectoryEventKind, payload: &Value) {
        let field = |name: &str| payload[name].as_str();
        let id = field("toolCallId")
            .or_else(|| field("tool_call_id"))
            .or_else(|| field("terminal_id"));
        let previous = id
            .and_then(|id| self.running.iter().position(|(running, _)| running == id))
            .map(|index| self.running.remove(index));
        let status = field("status");
        let active = matches!(status, Some("running" | "in_progress"))
            || (status.is_none() && previous.is_some() && payload["exit_code"].is_null());
        let label = if active { "Running" } else { "Tool" };
        let title = field("title")
            .or_else(|| field("command"))
            .or_else(|| field("name"));
        let text = title.or_else(|| {
            previous
                .as_ref()
                .map(|(_, activity)| activity.text.as_str())
        });
        if let Some(next) = text.and_then(|text| activity(kind, label, text, false)) {
            if active && let Some(id) = id.filter(|id| id.len() <= 512) {
                if self.running.len() >= MAX_RUNNING_TOOLS {
                    self.running.remove(0);
                }
                self.running.push((id.to_owned(), next.clone()));
            }
            if title.is_some()
                || self.latest.as_ref().is_none_or(|latest| {
                    previous
                        .as_ref()
                        .is_some_and(|(_, previous)| previous == latest)
                })
            {
                self.latest = Some(next);
            }
        }
    }
}

fn tail(value: &str, chars: usize) -> &str {
    value
        .char_indices()
        .rev()
        .nth(chars)
        .map_or(value, |(index, ch)| &value[index + ch.len_utf8()..])
}

fn activity(
    kind: TrajectoryEventKind,
    label: &str,
    text: &str,
    keep_tail: bool,
) -> Option<TrajectoryActivity> {
    let prefix = text
        .char_indices()
        .nth(2 * PREVIEW_CHARS)
        .map_or(text, |(index, _)| &text[..index]);
    let collapsed = prefix.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    let text = if keep_tail {
        tail(&collapsed, PREVIEW_CHARS).to_owned()
    } else {
        collapsed.chars().take(PREVIEW_CHARS).collect()
    };
    Some(TrajectoryActivity {
        kind,
        label: label.to_owned(),
        text,
    })
}

impl TrajectoryEvent {
    /// Bound detailed live events while leaving their persisted copy intact.
    pub fn bound_workspace_payload(mut self) -> Self {
        if serde_json::to_writer(ByteLimit(MAX_TRAJECTORY_EVENT_BYTES), &self.payload).is_ok() {
            return self;
        }
        let field = |name: &str, max| {
            self.payload[name]
                .as_str()
                .map(|text| text.chars().take(max).collect::<String>())
        };
        let input = &self.payload["rawInput"];
        let input_path = input["path"]
            .as_str()
            .map(|path| path.chars().take(512).collect::<String>());
        let question = input["question"]
            .as_str()
            .or_else(|| input["arguments"]["question"].as_str())
            .map(|text| text.chars().take(256).collect::<String>());
        let name = field("name", 96).or_else(|| {
            input["path"].as_str().and_then(|path| {
                (self.payload["title"].as_str()?.strip_prefix("View Image ") == Some(path))
                    .then(|| "view_image".to_owned())
            })
        });
        self.payload = json!({
            "truncated": true,
            "toolCallId": field("toolCallId", 160),
            "tool_call_id": field("tool_call_id", 160),
            "terminal_id": field("terminal_id", 160),
            "name": name,
            "title": field("title", 192),
            "command": field("command", 160),
            "kind": field("kind", 32),
            "status": field("status", 32),
            "text": field("text", 280),
            "path": field("path", 224),
            "skill_name": field("skill_name", 96),
            "output_tail": self.payload["output_delta"].as_str()
                .or_else(|| self.payload["output_tail"].as_str())
                .map(|output| tail(output, 256)),
            "exit_code": self.payload["exit_code"].as_i64(),
            "rawInput": { "path": input_path, "question": question },
        });
        self
    }
}

struct ByteLimit(usize);

impl Write for ByteLimit {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self
            .0
            .checked_sub(bytes.len())
            .ok_or(io::ErrorKind::FileTooLarge)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_uses_bounded_unicode_thought_and_prefers_active_tools() {
        let mut tracker = TrajectoryActivityTracker::default();
        let thought = TrajectoryEventKind::Thought;
        let tool = TrajectoryEventKind::ToolCall;
        tracker.observe(thought, &json!({"text":"Checking the "}));
        tracker.observe(thought, &json!({"text":"workspace   layout"}));
        assert_eq!(
            tracker.latest().unwrap().text,
            "Checking the workspace layout"
        );
        tracker.observe(
            tool,
            &json!({"toolCallId":"read","status":"in_progress","title":"Read files"}),
        );
        tracker.observe(
            thought,
            &json!({"text": format!("{} Results", "🦀".repeat(200))}),
        );
        assert_eq!(tracker.latest().unwrap().label, "Running");
        assert_eq!(tracker.latest().unwrap().text, "Read files");
        tracker.observe(tool, &json!({"toolCallId":"read","status":"completed"}));
        let latest = tracker.latest().unwrap();
        assert_eq!(latest.label, "Thinking");
        assert_eq!(latest.text.chars().count(), 160);
        assert!(latest.text.ends_with(" Results"));
    }

    #[test]
    fn oversized_live_payload_keeps_image_metadata_and_has_a_byte_limit() {
        let escaped = "\u{0001}".repeat(1_000);
        let payload = json!({
            "toolCallId": escaped, "tool_call_id": escaped, "terminal_id": escaped,
            "title": "View Image sample.png", "status": "completed", "command": escaped,
            "kind": escaped, "text": escaped, "path": escaped, "skill_name": escaped,
            "output_delta": escaped, "rawInput": {"path": "sample.png", "question": escaped},
        });
        let projected = TrajectoryEvent {
            id: 1,
            turn_id: "fixture".to_owned(),
            event_kind: TrajectoryEventKind::ToolCall,
            payload,
            created_at: 0,
        }
        .bound_workspace_payload();
        assert_eq!(projected.payload["name"], "view_image");
        assert_eq!(projected.payload["rawInput"]["path"], "sample.png");
        assert_eq!(projected.payload["truncated"], true);
        assert!(
            serde_json::to_vec(&projected.payload).unwrap().len() <= MAX_TRAJECTORY_EVENT_BYTES
        );
    }
}

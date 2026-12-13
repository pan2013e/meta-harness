//! Offline, read-only import of the local CLIs' human-readable transcripts.
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

use mh_core::native_import::{NativeContent, NativeEntry, NativeSession, NativeTranscript};
use mh_core::{AdapterConfig, TrajectoryEventKind, scoped_file};
use serde_json::{Value, json};

use crate::profile::profile_home;

pub const MAX_TRANSCRIPT_BYTES: usize = 64 * 1024 * 1024;

fn transcript_directories(
    adapter_id: &str,
) -> Option<(&'static str, &'static str, &'static [&'static str])> {
    match adapter_id {
        "codex" => Some(("CODEX_HOME", ".codex", &["sessions", "archived_sessions"])),
        "claude" => Some(("CLAUDE_CONFIG_DIR", ".claude", &["projects"])),
        "antigravity" => Some(("GEMINI_HOME", ".gemini", &["antigravity-cli/brain"])),
        _ => None,
    }
}

fn transcript_id<'a>(path: &'a Path, adapter_id: &str) -> &'a str {
    let filename = path
        .file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    match adapter_id {
        "codex" => filename
            .get(filename.len().saturating_sub(36)..)
            .unwrap_or_default(),
        "claude" => filename,
        _ => path
            .ancestors()
            .nth(3)
            .and_then(Path::file_name)
            .and_then(|name| name.to_str())
            .unwrap_or_default(),
    }
}

/// Read sizes without opening or parsing the provider's private transcripts.
pub fn managed_transcript_sizes(
    adapter_id: &str,
    profile: &Path,
    owned: &HashSet<String>,
) -> io::Result<HashMap<String, u64>> {
    let mut sizes = HashMap::new();
    let Some((_, _, directories)) = transcript_directories(adapter_id) else {
        return Ok(sizes);
    };
    for directory in directories {
        let mut files = Vec::new();
        collect_files(&profile.join(directory), adapter_id, 0, &mut files)?;
        for path in files {
            let id = transcript_id(&path, adapter_id);
            if uuid::Uuid::parse_str(id).is_ok() && owned.contains(id) {
                match scoped_file::symlink_metadata(&path) {
                    Ok(meta) if meta.is_file() => {
                        let size = sizes.entry(id.to_owned()).or_insert(0u64);
                        *size = (*size).max(meta.len());
                    }
                    Ok(_) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
            }
        }
    }
    Ok(sizes)
}

pub fn scan(
    adapter_id: &str,
    adapter: &AdapterConfig,
    query: &str,
) -> io::Result<Vec<NativeSession>> {
    let mut sessions = Vec::new();
    visit(adapter_id, adapter, None, |transcript| {
        let session = &transcript.session;
        if query.is_empty()
            || session.title.to_lowercase().contains(query)
            || session
                .cwd
                .as_ref()
                .is_some_and(|cwd| cwd.to_lowercase().contains(query))
            || transcript.entries.iter().any(|entry| match &entry.content {
                NativeContent::User(text) | NativeContent::Assistant(text) => {
                    text.to_lowercase().contains(query)
                }
                NativeContent::Step(..) => false,
            })
        {
            sessions.push(transcript.session);
        }
        true
    })?;
    sessions.sort_by_key(|session| std::cmp::Reverse(session.updated_at));
    let mut seen = std::collections::HashSet::new();
    sessions.retain(|session| seen.insert(session.native_id.clone()));
    Ok(sessions)
}

pub fn read(
    adapter_id: &str,
    adapter: &AdapterConfig,
    native_id: &str,
) -> io::Result<Option<NativeTranscript>> {
    if uuid::Uuid::parse_str(native_id).is_err() {
        return Ok(None);
    }
    let mut found = None;
    visit(adapter_id, adapter, Some(native_id), |transcript| {
        if transcript.session.native_id == native_id
            && found.as_ref().is_none_or(|previous: &NativeTranscript| {
                previous.session.updated_at < transcript.session.updated_at
            })
        {
            found = Some(transcript);
        }
        true
    })?;
    Ok(found)
}

fn visit(
    adapter_id: &str,
    adapter: &AdapterConfig,
    selected_id: Option<&str>,
    mut consume: impl FnMut(NativeTranscript) -> bool,
) -> io::Result<()> {
    let profile = adapter.profile_dir.as_deref();
    let home = |variable: &str, default: &str| {
        let configured = adapter
            .extra_env
            .get(variable)
            .map(Path::new)
            .filter(|path| !path.as_os_str().is_empty());
        profile_home(profile.or(configured), variable, default)
    };
    let Some((variable, default, directories)) = transcript_directories(adapter_id) else {
        return Ok(());
    };
    let Some(home) = home(variable, default) else {
        return Ok(());
    };
    let home = match dunce::canonicalize(home) {
        Ok(home) => home,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let mut names = std::collections::HashMap::new();
    let mut folders = std::collections::HashMap::new();
    match adapter_id {
        "codex" => {
            read_index(&home.join("session_index.jsonl"), |row| {
                if let (Some(id), Some(title)) = (row["id"].as_str(), row["thread_name"].as_str()) {
                    names.insert(id.to_owned(), title.to_owned());
                }
            })?;
        }
        "antigravity" => {
            read_index(&home.join("antigravity-cli/history.jsonl"), |row| {
                if let Some(id) = row["conversationId"].as_str()
                    && let Some(cwd) = row["workspace"]
                        .as_str()
                        .filter(|cwd| !cwd.trim().is_empty())
                {
                    folders
                        .entry(id.to_owned())
                        .or_insert_with(|| cwd.to_owned());
                }
            })?;
        }
        _ => {}
    }
    let mut candidates = Vec::new();
    for directory in directories {
        collect_files(&home.join(directory), adapter_id, 0, &mut candidates)?;
    }
    for path in candidates {
        let fallback = file_timestamp(&path);
        let candidate = transcript_id(&path, adapter_id);
        if selected_id.is_some_and(|id| id != candidate)
            || uuid::Uuid::parse_str(candidate).is_err()
        {
            continue;
        }
        let Some(mut transcript) = parse_file(&path, adapter_id, candidate, fallback)? else {
            continue;
        };
        let session = &mut transcript.session;
        session.size_bytes = std::fs::symlink_metadata(&path)
            .ok()
            .filter(|metadata| metadata.is_file())
            .map_or(0, |metadata| metadata.len());
        if let Some(title) = names
            .get(&session.native_id)
            .filter(|name| !name.trim().is_empty())
        {
            session.title.clone_from(title);
        }
        if session.cwd.is_none() {
            session.cwd = folders.get(&session.native_id).cloned();
        }
        if !consume(transcript) {
            break;
        }
    }
    Ok(())
}

fn file_timestamp(path: &Path) -> i64 {
    fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok()
        .map(|date| chrono::DateTime::<chrono::Utc>::from(date).timestamp_millis())
        .unwrap_or_default()
}

fn collect_files(
    root: &Path,
    adapter: &str,
    depth: usize,
    files: &mut Vec<PathBuf>,
) -> io::Result<()> {
    let entries = match scoped_file::read_dir_entries(root, usize::MAX) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    for (name, file_type) in entries {
        let path = root.join(name);
        if adapter == "antigravity" {
            if file_type.is_dir() {
                let logs = path.join(".system_generated/logs");
                let full = logs.join("transcript_full.jsonl");
                let short = logs.join("transcript.jsonl");
                if full.is_file() {
                    files.push(full);
                } else if short.is_file() {
                    files.push(short);
                }
            }
        } else if file_type.is_dir() && depth < if adapter == "claude" { 1 } else { 4 } {
            collect_files(&path, adapter, depth + 1, files)?;
        } else if file_type.is_file()
            && path
                .extension()
                .is_some_and(|extension| extension == "jsonl")
        {
            files.push(path);
        }
    }
    Ok(())
}

fn read_index(path: &Path, mut visit: impl FnMut(Value)) -> io::Result<()> {
    match scoped_file::open_read(path) {
        Ok(file) => {
            for line in BufReader::new(file.take(MAX_TRANSCRIPT_BYTES as u64)).lines() {
                if let Ok(row) = serde_json::from_str(&line?) {
                    visit(row);
                }
            }
            Ok(())
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn parse_file(
    path: &Path,
    adapter: &str,
    id: &str,
    fallback: i64,
) -> io::Result<Option<NativeTranscript>> {
    let file = match scoped_file::open_read(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if file.metadata()?.len() > MAX_TRANSCRIPT_BYTES as u64 {
        return Ok(None);
    }
    parse_records(
        BufReader::new(file.take(MAX_TRANSCRIPT_BYTES as u64 + 1)),
        adapter,
        id,
        fallback,
        false,
    )
}

pub fn parse_upload(
    bytes: &[u8],
    now: i64,
) -> io::Result<Option<(&'static str, NativeTranscript)>> {
    if bytes.len() > MAX_TRANSCRIPT_BYTES {
        return Ok(None);
    }
    let Some(adapter) = bytes.split(|byte| *byte == b'\n').find_map(|line| {
        let row: Value = serde_json::from_slice(line).ok()?;
        match row["type"].as_str()? {
            "session_meta" | "response_item" | "event_msg" if row["payload"].is_object() => {
                Some("codex")
            }
            "user" | "assistant"
                if row["isSidechain"].as_bool() != Some(true) && row["message"].is_object() =>
            {
                Some("claude")
            }
            "USER_INPUT" | "PLANNER_RESPONSE" if row["step_index"].is_number() => {
                Some("antigravity")
            }
            _ => None,
        }
    }) else {
        return Ok(None);
    };
    let id = uuid::Uuid::new_v4().to_string();
    let mut transcript = parse_records(bytes, adapter, &id, now, true)?;
    if let Some(record) = &mut transcript {
        record.session.size_bytes = bytes.len() as u64;
    }
    Ok(transcript.map(|transcript| (adapter, transcript)))
}

fn parse_records(
    reader: impl BufRead,
    adapter: &str,
    id: &str,
    fallback: i64,
    uploaded: bool,
) -> io::Result<Option<NativeTranscript>> {
    let mut parser = Parser::new(id);
    let mut claude_session = None;
    for line in reader.split(b'\n') {
        let Ok(row) = serde_json::from_slice::<Value>(&line?) else {
            continue;
        };
        let timestamp = time(&row["timestamp"])
            .or_else(|| time(&row["created_at"]))
            .unwrap_or(fallback);
        match adapter {
            "codex" => parser.codex(&row, timestamp),
            "claude" => {
                if uploaded
                    && row["isSidechain"].as_bool() != Some(true)
                    && let Some(session) = row["sessionId"].as_str()
                    && claude_session.is_none()
                {
                    claude_session = Some(session.to_owned());
                }
                let native_id = claude_session.as_deref().unwrap_or(id);
                parser.claude(&row, timestamp, native_id);
            }
            _ => parser.antigravity(&row, timestamp),
        }
    }
    Ok(parser.finish())
}

fn time(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| {
        chrono::DateTime::parse_from_rfc3339(value.as_str()?)
            .ok()
            .map(|date| date.timestamp_millis())
    })
}

fn text_blocks(value: &Value) -> String {
    if let Some(text) = value.as_str() {
        return text.to_owned();
    }
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|part| match part["type"].as_str() {
            Some("text" | "input_text" | "output_text" | "summary_text") => part["text"].as_str(),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

struct Parser {
    transcript: NativeTranscript,
    fallback_codex_messages: Vec<(usize, NativeEntry)>,
    codex_assistant_messages: usize,
    codex_user_events: bool,
    parsed_ids: std::collections::HashSet<String>,
}

impl Parser {
    fn new(id: &str) -> Self {
        Self {
            transcript: NativeTranscript {
                session: NativeSession {
                    native_id: id.to_owned(),
                    title: String::new(),
                    cwd: None,
                    updated_at: 0,
                    message_count: 0,
                    step_count: 0,
                    size_bytes: 0,
                    internal: false,
                },
                entries: Vec::new(),
            },
            fallback_codex_messages: Vec::new(),
            codex_assistant_messages: 0,
            codex_user_events: false,
            parsed_ids: Default::default(),
        }
    }

    fn push(&mut self, created_at: i64, content: NativeContent) {
        self.transcript.entries.push(NativeEntry {
            created_at,
            content,
        });
    }

    fn message(&mut self, at: i64, user: bool, text: String) {
        if !text.trim().is_empty() {
            self.push(
                at,
                if user {
                    NativeContent::User(text)
                } else {
                    NativeContent::Assistant(text)
                },
            );
        }
    }

    fn cwd(&mut self, value: &Value) {
        if self.transcript.session.cwd.is_none() {
            self.transcript.session.cwd = value
                .as_str()
                .filter(|cwd| !cwd.trim().is_empty())
                .map(str::to_owned);
        }
    }

    fn thought(&mut self, at: i64, text: String) {
        if !text.trim().is_empty() {
            self.push(
                at,
                NativeContent::Step(TrajectoryEventKind::Thought, json!({"text": text})),
            );
        }
    }

    fn tool(&mut self, at: i64, id: Option<&str>, name: &str, input: &Value) {
        let id = id
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("native-{}", self.transcript.entries.len()));
        self.push(
            at,
            NativeContent::Step(
                TrajectoryEventKind::ToolCall,
                json!({
                    "sessionUpdate": "tool_call",
                    "toolCallId": id,
                    "title": name,
                    "status": "completed",
                    "rawInput": input,
                }),
            ),
        );
    }

    fn tool_result(&mut self, at: i64, id: &str, output: &Value) {
        self.push(
            at,
            NativeContent::Step(
                TrajectoryEventKind::ToolCall,
                json!({
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": id,
                    "status": "completed",
                    "rawOutput": output,
                }),
            ),
        );
    }

    fn codex(&mut self, row: &Value, at: i64) {
        let payload = &row["payload"];
        let kind = payload["type"].as_str();
        match row["type"].as_str() {
            Some("session_meta") => {
                self.cwd(&payload["cwd"]);
                let source = &payload["source"];
                self.transcript.session.internal |= source["subagent"].as_str() == Some("review");
            }
            Some("turn_context") => self.cwd(&payload["cwd"]),
            Some("event_msg") => match kind {
                Some("user_message") => {
                    self.codex_user_events = true;
                    self.message(at, true, text_blocks(&payload["message"]));
                }
                Some("agent_message") => {
                    self.codex_fallback(at, false, text_blocks(&payload["message"]))
                }
                _ => {}
            },
            Some("response_item") => match kind {
                Some("message") => match payload["role"].as_str() {
                    Some("user") => {
                        let text = text_blocks(&payload["content"]);
                        if !text.starts_with("# AGENTS.md instructions")
                            && !text.starts_with("<environment_context>")
                        {
                            self.codex_fallback(at, true, text);
                        }
                    }
                    Some("assistant") => {
                        let text = text_blocks(&payload["content"]);
                        if !text.trim().is_empty() {
                            self.codex_assistant_messages += 1;
                            self.message(at, false, text);
                        }
                    }
                    _ => {}
                },
                Some("reasoning") => self.thought(at, text_blocks(&payload["summary"])),
                Some(
                    "function_call" | "custom_tool_call" | "web_search_call" | "local_shell_call",
                ) => {
                    let name = payload["name"].as_str().or(kind).unwrap_or("Tool");
                    let input = payload
                        .get("arguments")
                        .or_else(|| payload.get("input"))
                        .unwrap_or(&Value::Null);
                    let parsed = input
                        .as_str()
                        .and_then(|text| serde_json::from_str::<Value>(text).ok());
                    self.tool(
                        at,
                        payload["call_id"].as_str(),
                        name,
                        parsed.as_ref().unwrap_or(input),
                    );
                }
                Some("function_call_output" | "custom_tool_call_output") => {
                    if let Some(id) = payload["call_id"].as_str() {
                        self.tool_result(at, id, &payload["output"]);
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }

    fn codex_fallback(&mut self, created_at: i64, user: bool, text: String) {
        if !text.trim().is_empty() {
            let content = if user {
                NativeContent::User(text)
            } else {
                NativeContent::Assistant(text)
            };
            self.fallback_codex_messages.push((
                self.transcript.entries.len(),
                NativeEntry {
                    created_at,
                    content,
                },
            ));
        }
    }

    fn claude(&mut self, row: &Value, at: i64, native_id: &str) {
        if row["isSidechain"].as_bool() == Some(true)
            || row["sessionId"].as_str().is_some_and(|id| id != native_id)
            || row["uuid"]
                .as_str()
                .is_some_and(|id| !self.parsed_ids.insert(id.to_owned()))
        {
            return;
        }
        self.cwd(&row["cwd"]);
        match row["type"].as_str() {
            Some("custom-title") => {
                if let Some(title) = row["customTitle"].as_str() {
                    self.transcript.session.title = title.to_owned();
                }
            }
            Some(kind @ ("user" | "assistant")) => {
                let content = &row["message"]["content"];
                if let Some(text) = content.as_str() {
                    self.message(at, kind == "user", text.to_owned());
                }
                for block in content.as_array().into_iter().flatten() {
                    match block["type"].as_str() {
                        Some("text") => {
                            self.message(at, kind == "user", text_blocks(&block["text"]))
                        }
                        Some("thinking") => self.thought(at, text_blocks(&block["thinking"])),
                        Some("tool_use") => self.tool(
                            at,
                            block["id"].as_str(),
                            block["name"].as_str().unwrap_or("Tool"),
                            &block["input"],
                        ),
                        Some("tool_result") => {
                            if let Some(id) = block["tool_use_id"].as_str() {
                                self.tool_result(at, id, &block["content"]);
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    fn antigravity(&mut self, row: &Value, at: i64) {
        if !row["step_index"].is_number() {
            return;
        }
        self.cwd(&row["cwd"]);
        match row["type"].as_str() {
            Some("USER_INPUT") => {
                let text = row["content"].as_str().unwrap_or_default();
                let text = text
                    .split_once("<USER_REQUEST>")
                    .and_then(|(_, tail)| tail.split_once("</USER_REQUEST>"))
                    .map_or(text, |(body, _)| body.trim());
                self.message(at, true, text.to_owned());
            }
            Some("PLANNER_RESPONSE") => {
                self.thought(at, text_blocks(&row["thinking"]));
                for tool in row["tool_calls"].as_array().into_iter().flatten() {
                    self.tool(
                        at,
                        tool["id"].as_str(),
                        tool["name"].as_str().unwrap_or("Tool"),
                        &tool["args"],
                    );
                }
                self.message(at, false, text_blocks(&row["content"]));
            }
            _ => {}
        }
    }

    fn finish(mut self) -> Option<NativeTranscript> {
        let mut inserted = 0;
        for (index, entry) in self.fallback_codex_messages {
            let missing = match entry.content {
                NativeContent::User(_) => !self.codex_user_events,
                NativeContent::Assistant(_) => self.codex_assistant_messages == 0,
                NativeContent::Step(..) => false,
            };
            if missing {
                self.transcript.entries.insert(index + inserted, entry);
                inserted += 1;
            }
        }
        let session = &mut self.transcript.session;
        if let Some(first_prompt) =
            self.transcript
                .entries
                .iter()
                .find_map(|entry| match &entry.content {
                    NativeContent::User(text) => Some(text.trim_start()),
                    _ => None,
                })
        {
            let first_prompt = first_prompt.to_ascii_lowercase();
            session.internal |= [
                "<meta_harness_context>",
                "<session_title_request>",
                "guardian review",
                "approval reviewer",
            ]
            .iter()
            .any(|prefix| first_prompt.starts_with(prefix));
        }
        for entry in &self.transcript.entries {
            session.updated_at = session.updated_at.max(entry.created_at);
            match &entry.content {
                NativeContent::User(text) => {
                    if session.title.trim().is_empty() {
                        session.title = text
                            .lines()
                            .map(str::trim)
                            .find(|line| !line.is_empty())
                            .unwrap_or_default()
                            .chars()
                            .take(100)
                            .collect();
                    }
                    session.message_count += 1;
                }
                NativeContent::Assistant(_) => session.message_count += 1,
                NativeContent::Step(..) => session.step_count += 1,
            }
        }
        if session.title.trim().is_empty() {
            session.title = "Untitled session".into();
        }
        (session.message_count != 0).then_some(self.transcript)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_uploaded_harnesses_and_preserves_the_main_claude_session() {
        let examples = [
            (
                "codex",
                r#"{"type":"event_msg","payload":{"type":"user_message","message":"Review the change"}}"#,
            ),
            (
                "claude",
                concat!(
                    r#"{"type":"user","sessionId":"fork","isSidechain":true,"message":{"content":"Skip this"}}"#,
                    "\n",
                    r#"{"type":"user","sessionId":"original","message":{"content":"Review the change"}}"#,
                    "\n",
                    r#"{"type":"user","sessionId":"unrelated","message":{"content":"Skip this too"}}"#,
                ),
            ),
            (
                "antigravity",
                r#"{"type":"USER_INPUT","step_index":1,"content":"Review the change"}"#,
            ),
        ];
        for (expected, bytes) in examples {
            let (format, transcript) = parse_upload(bytes.as_bytes(), 123).unwrap().unwrap();
            assert_eq!(format, expected);
            assert_eq!(transcript.session.title, "Review the change");
            assert_eq!(transcript.session.message_count, 1);
        }
    }

    #[test]
    fn labels_internal_prompt_and_guardian_history() {
        for message in [
            "<meta_harness_context>\nInternal",
            "<session_title_request>\nTitle",
            "Guardian review",
        ] {
            let input =
                json!({"type":"event_msg","payload":{"type":"user_message","message":message}});
            let (_, transcript) = parse_upload(input.to_string().as_bytes(), 123)
                .unwrap()
                .unwrap();
            assert!(transcript.session.internal);
        }
    }

    #[test]
    fn reports_managed_sizes_without_parsing_or_reporting_unowned_transcripts() {
        let temp = tempfile::tempdir().unwrap();
        let root = mh_core::normalize_path(temp.path()).unwrap();
        let owned = "0040700a-1031-4c37-9b6c-340f295c9762";
        let outside = "0040700a-1031-4c37-9b6c-340f295c9763";
        let project = root.join("projects/checkout");
        fs::create_dir_all(&project).unwrap();
        fs::write(project.join(format!("{owned}.jsonl")), "five!").unwrap();
        fs::write(project.join(format!("{outside}.jsonl")), "outside").unwrap();
        let sizes = managed_transcript_sizes("claude", &root, &[owned.to_owned()].into()).unwrap();
        assert_eq!(sizes, [(owned.to_owned(), 5)].into());
    }

    #[test]
    fn codex_history_survives_alternate_and_unknown_records() {
        for row in [
            serde_json::json!({"type":"event_msg","payload":{"type":"user_message","message":"recover me"}}),
            serde_json::json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"recover me"}]}}),
        ] {
            let mut parser = Parser::new("fixture");
            parser.codex(
                &serde_json::json!({"type":"unknown","payload":{"future":true}}),
                1,
            );
            parser.codex(&row, 2);
            let transcript = parser.finish().unwrap();
            assert_eq!(transcript.session.message_count, 1);
            assert_eq!(transcript.session.title, "recover me");
        }
    }

    #[test]
    fn claude_separates_human_messages_from_tool_results() {
        let mut parser = Parser::new("fixture");
        for (at, row) in [
            (
                10,
                json!({"type":"user","cwd":"/project","message":{"content":"Read this file"}}),
            ),
            (
                20,
                json!({"type":"assistant","message":{"content":[{"type":"thinking","thinking":"Inspect the request"},{"type":"tool_use","id":"read-1","name":"Read","input":{"file_path":"hello.txt"}}]}}),
            ),
            (
                30,
                json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"read-1","content":"fixture contents"}]}}),
            ),
            (
                40,
                json!({"type":"assistant","uuid":"answer","message":{"content":[{"type":"text","text":"The file exists."}]}}),
            ),
            (
                50,
                json!({"type":"assistant","uuid":"answer","message":{"content":[{"type":"text","text":"Duplicate line"}]}}),
            ),
            (
                60,
                json!({"type":"assistant","isSidechain":true,"message":{"content":"Unrelated sidechain"}}),
            ),
        ] {
            parser.claude(&row, at, "fixture");
        }
        let transcript = parser.finish().unwrap();
        assert_eq!(transcript.session.title, "Read this file");
        assert_eq!(transcript.session.cwd.as_deref(), Some("/project"));
        assert_eq!(transcript.session.updated_at, 40);
        assert_eq!(transcript.session.message_count, 2);
        assert_eq!(transcript.session.step_count, 3);
        assert!(
            matches!(&transcript.entries[3].content, NativeContent::Step(TrajectoryEventKind::ToolCall, value) if value["toolCallId"] == "read-1")
        );
    }

    #[test]
    fn antigravity_reads_plaintext_cli_logs_and_workspace_history() {
        let temp = tempfile::tempdir().unwrap();
        let id = "0040700a-1031-4c37-9b6c-340f295c9762";
        let cli = temp.path().join("antigravity-cli");
        let logs = cli.join("brain").join(id).join(".system_generated/logs");
        fs::create_dir_all(&logs).unwrap();
        fs::write(
            cli.join("history.jsonl"),
            json!({"conversationId":id,"workspace":"/fixture/project"}).to_string(),
        )
        .unwrap();
        fs::write(logs.join("transcript.jsonl"), [
            json!({"step_index":0,"type":"USER_INPUT","created_at":"2026-12-08T10:00:00Z","content":"<USER_REQUEST>\nReview the integration\n</USER_REQUEST><ADDITIONAL_METADATA>hidden</ADDITIONAL_METADATA>"}),
            json!({"step_index":1,"type":"PLANNER_RESPONSE","created_at":"2026-12-08T10:01:00Z","thinking":"Use current information","content":"The checks are complete.","tool_calls":[{"name":"view_file","args":{"path":"README.md"}}]}),
        ].iter().map(Value::to_string).collect::<Vec<_>>().join("\n")).unwrap();
        let adapter = AdapterConfig {
            profile_dir: Some(temp.path().to_owned()),
            ..Default::default()
        };
        let results = scan("antigravity", &adapter, "checks").unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].native_id, id);
        assert_eq!(results[0].title, "Review the integration");
        assert_eq!(results[0].cwd.as_deref(), Some("/fixture/project"));
        let transcript = read("antigravity", &adapter, id).unwrap().unwrap();
        assert_eq!(transcript.session.step_count, 2);
        assert_eq!(transcript.session.message_count, 2);
        assert!(
            read("antigravity", &adapter, "../history")
                .unwrap()
                .is_none()
        );
    }
}

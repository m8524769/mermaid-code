//! Translation layer between ACP v1 protocol types and Mermaid Code's
//! `DriverEvent` / `HistoryMessage` types.
//!
//! This is the only module that depends on both `agent_client_protocol::v1::schema`
//! and `crate::agent`. `acp::connector` remains completely protocol-pure.

use std::collections::HashSet;

use agent_client_protocol::v1::schema::{
    ContentBlock, ContentChunk, PromptResponse, SessionUpdate, StopReason, ToolCall,
    ToolCallContent, ToolCallStatus, ToolCallUpdate, ToolKind, UsageUpdate,
};
use serde_json::Value;

use crate::agent::{DriverEvent, HistoryMessage};

/// Stateful per-session mapper that converts live ACP `SessionUpdate` streams
/// into Mermaid Code's cumulative `DriverEvent` stream.
#[derive(Default)]
pub struct AcpSessionMapper {
    current_msg_id: Option<String>,
    current_wire_msg_id: Option<String>,
    current_text: String,
    current_thinking: String,
    msg_seq: u64,
    emitted_tool_uses: HashSet<String>,
    emitted_tool_results: HashSet<String>,
}

impl AcpSessionMapper {
    pub fn new() -> Self {
        Self::default()
    }

    /// Maps a single live `SessionUpdate` into zero or more `DriverEvent`s.
    pub fn handle_update(&mut self, update: SessionUpdate) -> Vec<DriverEvent> {
        let mut events = Vec::new();
        match update {
            SessionUpdate::AgentMessageChunk(chunk) => {
                let text = extract_content_block_text(&chunk.content);
                if text.is_empty() {
                    return events;
                }
                let id = self.ensure_message_id(&chunk, &mut events);
                self.current_text.push_str(&text);
                events.push(DriverEvent::Message {
                    id,
                    text: self.current_text.clone(),
                    thinking: non_empty(&self.current_thinking),
                    is_streaming: true,
                });
            }
            SessionUpdate::AgentThoughtChunk(chunk) => {
                let thought = extract_content_block_text(&chunk.content);
                if thought.is_empty() {
                    return events;
                }
                let id = self.ensure_message_id(&chunk, &mut events);
                self.current_thinking.push_str(&thought);
                events.push(DriverEvent::Message {
                    id,
                    text: self.current_text.clone(),
                    thinking: Some(self.current_thinking.clone()),
                    is_streaming: true,
                });
            }
            SessionUpdate::ToolCall(tc) => {
                // Flush any streaming assistant message above the tool row so
                // reasoning/text renders before the tool it invokes.
                self.flush_message(&mut events);
                let tool_id = tc.tool_call_id.0.to_string();
                if self.emitted_tool_uses.insert(tool_id.clone()) {
                    events.push(DriverEvent::ToolUse {
                        id: tool_id.clone(),
                        name: tool_display_name(tc.kind, &tc.title),
                        input: normalize_tool_input(&tc.title, tc.raw_input.as_ref()),
                    });
                }
                if is_terminal_tool_status(tc.status)
                    && self.emitted_tool_results.insert(tool_id.clone())
                {
                    let content = extract_tool_result_text(&tc.content, tc.raw_output.as_ref());
                    events.push(DriverEvent::ToolResult {
                        tool_use_id: tool_id,
                        content,
                        is_error: tc.status == ToolCallStatus::Failed,
                    });
                }
            }
            SessionUpdate::ToolCallUpdate(tcu) => {
                let tool_id = tcu.tool_call_id.0.to_string();
                if self.emitted_tool_uses.insert(tool_id.clone()) {
                    self.flush_message(&mut events);
                    let title = tcu.fields.title.as_deref().unwrap_or("");
                    let kind = tcu.fields.kind.unwrap_or(ToolKind::Other);
                    events.push(DriverEvent::ToolUse {
                        id: tool_id.clone(),
                        name: tool_display_name(kind, title),
                        input: normalize_tool_input(title, tcu.fields.raw_input.as_ref()),
                    });
                }
                if let Some(status) = tcu.fields.status {
                    if is_terminal_tool_status(status)
                        && self.emitted_tool_results.insert(tool_id.clone())
                    {
                        let content = extract_tool_result_text(
                            tcu.fields.content.as_deref().unwrap_or(&[]),
                            tcu.fields.raw_output.as_ref(),
                        );
                        events.push(DriverEvent::ToolResult {
                            tool_use_id: tool_id,
                            content,
                            is_error: status == ToolCallStatus::Failed,
                        });
                    }
                }
            }
            SessionUpdate::UsageUpdate(u) => {
                if let Some(output_tokens) = extract_usage_update_output_tokens(&u) {
                    events.push(DriverEvent::Usage { output_tokens });
                }
            }
            _ => {}
        }
        events
    }

    /// Finalizes a completed turn from `session/prompt`'s response.
    pub fn finish_turn(&mut self, response: &PromptResponse) -> Vec<DriverEvent> {
        let mut events = Vec::new();
        self.flush_message(&mut events);
        if let Some(usage) = response.usage.as_ref() {
            if usage.output_tokens > 0 {
                events.push(DriverEvent::Usage {
                    output_tokens: usage.output_tokens,
                });
            }
        }
        let (is_error, error) = if response.stop_reason == StopReason::Refusal {
            (true, Some("Request was refused by the agent.".to_string()))
        } else {
            (false, None)
        };
        events.push(DriverEvent::Exit {
            is_error,
            cost_usd: None,
            error,
            // Persistent ACP process stays alive for follow-up turns.
            is_final: false,
        });
        events
    }

    /// Finalizes a failed turn (e.g. RPC error from `session/prompt`).
    pub fn finish_turn_error(&mut self, error: String) -> Vec<DriverEvent> {
        let mut events = Vec::new();
        self.flush_message(&mut events);
        events.push(DriverEvent::Exit {
            is_error: true,
            cost_usd: None,
            error: Some(error),
            is_final: false,
        });
        events
    }

    fn ensure_message_id(&mut self, chunk: &ContentChunk, events: &mut Vec<DriverEvent>) -> String {
        if let Some(mid) = chunk.message_id.as_ref().map(|m| m.0.as_ref()) {
            if self.current_wire_msg_id.as_deref() == Some(mid) {
                if let Some(existing) = self.current_msg_id.as_ref() {
                    return existing.clone();
                }
            }
            self.flush_message(events);
            self.msg_seq += 1;
            let row_id = format!("acp-msg-{}", self.msg_seq);
            self.current_wire_msg_id = Some(mid.to_string());
            self.current_msg_id = Some(row_id.clone());
            row_id
        } else if let Some(existing) = self.current_msg_id.as_ref() {
            existing.clone()
        } else {
            self.msg_seq += 1;
            let id = format!("acp-msg-{}", self.msg_seq);
            self.current_wire_msg_id = None;
            self.current_msg_id = Some(id.clone());
            id
        }
    }

    fn flush_message(&mut self, events: &mut Vec<DriverEvent>) {
        self.current_wire_msg_id = None;
        if let Some(id) = self.current_msg_id.take() {
            let text = std::mem::take(&mut self.current_text);
            let thinking = std::mem::take(&mut self.current_thinking);
            if !text.is_empty() || !thinking.is_empty() {
                events.push(DriverEvent::Message {
                    id,
                    text,
                    thinking: non_empty(&thinking),
                    is_streaming: false,
                });
            }
        }
    }
}

/// Converts a sequence of replayed `SessionUpdate`s from `session/load` into
/// `HistoryMessage` rows for the frontend transcript.
pub fn history_from_session_updates(updates: &[SessionUpdate]) -> Vec<HistoryMessage> {
    let mut messages: Vec<HistoryMessage> = Vec::new();
    let mut pending_user = String::new();
    let mut pending_assistant_id: Option<String> = None;
    let mut pending_assistant_text = String::new();
    let mut pending_assistant_thinking = String::new();
    let mut seen_tool_uses: HashSet<String> = HashSet::new();
    let mut seen_tool_results: HashSet<String> = HashSet::new();

    let flush_user = |pending_user: &mut String, messages: &mut Vec<HistoryMessage>| {
        let text = std::mem::take(pending_user);
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            messages.push(HistoryMessage {
                role: "user".into(),
                text: trimmed.to_string(),
                ..Default::default()
            });
        }
    };

    let flush_assistant = |id: &mut Option<String>,
                           text: &mut String,
                           thinking: &mut String,
                           messages: &mut Vec<HistoryMessage>| {
        *id = None;
        let t = std::mem::take(text);
        let th = std::mem::take(thinking);
        let t_trim = t.trim();
        let th_trim = th.trim();
        if !t_trim.is_empty() || !th_trim.is_empty() {
            messages.push(HistoryMessage {
                role: "assistant".into(),
                text: t_trim.to_string(),
                thinking: if th_trim.is_empty() {
                    None
                } else {
                    Some(th_trim.to_string())
                },
                ..Default::default()
            });
        }
    };

    for update in updates {
        match update {
            SessionUpdate::UserMessageChunk(chunk) => {
                flush_assistant(
                    &mut pending_assistant_id,
                    &mut pending_assistant_text,
                    &mut pending_assistant_thinking,
                    &mut messages,
                );
                pending_user.push_str(&extract_content_block_text(&chunk.content));
            }
            SessionUpdate::AgentMessageChunk(chunk) => {
                flush_user(&mut pending_user, &mut messages);
                if let Some(mid) = chunk.message_id.as_ref().map(|m| m.0.as_ref()) {
                    if pending_assistant_id.is_some()
                        && pending_assistant_id.as_deref() != Some(mid)
                    {
                        flush_assistant(
                            &mut pending_assistant_id,
                            &mut pending_assistant_text,
                            &mut pending_assistant_thinking,
                            &mut messages,
                        );
                    }
                    pending_assistant_id = Some(mid.to_string());
                }
                pending_assistant_text.push_str(&extract_content_block_text(&chunk.content));
            }
            SessionUpdate::AgentThoughtChunk(chunk) => {
                flush_user(&mut pending_user, &mut messages);
                if let Some(mid) = chunk.message_id.as_ref().map(|m| m.0.as_ref()) {
                    if pending_assistant_id.is_some()
                        && pending_assistant_id.as_deref() != Some(mid)
                    {
                        flush_assistant(
                            &mut pending_assistant_id,
                            &mut pending_assistant_text,
                            &mut pending_assistant_thinking,
                            &mut messages,
                        );
                    }
                    pending_assistant_id = Some(mid.to_string());
                }
                pending_assistant_thinking.push_str(&extract_content_block_text(&chunk.content));
            }
            SessionUpdate::ToolCall(tc) => {
                flush_user(&mut pending_user, &mut messages);
                flush_assistant(
                    &mut pending_assistant_id,
                    &mut pending_assistant_text,
                    &mut pending_assistant_thinking,
                    &mut messages,
                );
                push_history_tool_call(
                    tc,
                    &mut seen_tool_uses,
                    &mut seen_tool_results,
                    &mut messages,
                );
            }
            SessionUpdate::ToolCallUpdate(tcu) => {
                flush_user(&mut pending_user, &mut messages);
                flush_assistant(
                    &mut pending_assistant_id,
                    &mut pending_assistant_text,
                    &mut pending_assistant_thinking,
                    &mut messages,
                );
                push_history_tool_call_update(
                    tcu,
                    &mut seen_tool_uses,
                    &mut seen_tool_results,
                    &mut messages,
                );
            }
            _ => {}
        }
    }

    flush_user(&mut pending_user, &mut messages);
    flush_assistant(
        &mut pending_assistant_id,
        &mut pending_assistant_text,
        &mut pending_assistant_thinking,
        &mut messages,
    );

    messages
}

fn push_history_tool_call(
    tc: &ToolCall,
    seen_uses: &mut HashSet<String>,
    seen_results: &mut HashSet<String>,
    messages: &mut Vec<HistoryMessage>,
) {
    let id = tc.tool_call_id.0.to_string();
    if seen_uses.insert(id.clone()) {
        let input = normalize_tool_input(&tc.title, tc.raw_input.as_ref());
        let input_text = serde_json::to_string_pretty(&input).unwrap_or_default();
        messages.push(HistoryMessage {
            role: "tool_use".into(),
            text: input_text,
            tool_name: Some(tool_display_name(tc.kind, &tc.title)),
            tool_use_id: Some(id.clone()),
            ..Default::default()
        });
    }
    // `agy acp`'s `session/load` replays a single terminal `tool_call` carrying
    // both `status: completed|failed` and its `content`/`rawOutput` inline.
    // Only record a result for terminal statuses so partial `in_progress`
    // output cannot suppress a later `failed`/`completed` `tool_call_update`.
    if is_terminal_tool_status(tc.status) && seen_results.insert(id.clone()) {
        let content = extract_tool_result_text(&tc.content, tc.raw_output.as_ref());
        messages.push(HistoryMessage {
            role: "tool_result".into(),
            text: content,
            tool_use_id: Some(id),
            is_error: tc.status == ToolCallStatus::Failed,
            ..Default::default()
        });
    }
}

fn push_history_tool_call_update(
    tcu: &ToolCallUpdate,
    seen_uses: &mut HashSet<String>,
    seen_results: &mut HashSet<String>,
    messages: &mut Vec<HistoryMessage>,
) {
    let id = tcu.tool_call_id.0.to_string();
    if seen_uses.insert(id.clone()) {
        let title = tcu.fields.title.as_deref().unwrap_or("");
        let kind = tcu.fields.kind.unwrap_or(ToolKind::Other);
        let input = normalize_tool_input(title, tcu.fields.raw_input.as_ref());
        let input_text = serde_json::to_string_pretty(&input).unwrap_or_default();
        messages.push(HistoryMessage {
            role: "tool_use".into(),
            text: input_text,
            tool_name: Some(tool_display_name(kind, title)),
            tool_use_id: Some(id.clone()),
            ..Default::default()
        });
    }
    if let Some(status) = tcu.fields.status {
        if is_terminal_tool_status(status) && seen_results.insert(id.clone()) {
            let content = extract_tool_result_text(
                tcu.fields.content.as_deref().unwrap_or(&[]),
                tcu.fields.raw_output.as_ref(),
            );
            messages.push(HistoryMessage {
                role: "tool_result".into(),
                text: content,
                tool_use_id: Some(id),
                is_error: status == ToolCallStatus::Failed,
                ..Default::default()
            });
        }
    }
}

/// Formats an ACP permission request's tool call for `DriverEvent::PermissionRequest`.
pub fn format_permission_tool(tool_call: &ToolCallUpdate) -> (String, Value) {
    let title = tool_call.fields.title.as_deref().unwrap_or("");
    let kind = tool_call.fields.kind.unwrap_or(ToolKind::Other);
    let name = match kind {
        ToolKind::Execute => "Bash".to_string(),
        ToolKind::Edit | ToolKind::Move => "Edit".to_string(),
        ToolKind::Delete => "Delete".to_string(),
        ToolKind::Read => "Read".to_string(),
        ToolKind::Search => "Search".to_string(),
        ToolKind::Fetch => "Fetch".to_string(),
        _ if !title.is_empty() => title.to_string(),
        _ => "Tool".to_string(),
    };
    let input = normalize_tool_input(title, tool_call.fields.raw_input.as_ref());
    (name, input)
}

/// Maps ACP `ToolKind` to tokens recognized by `AgentPanel.svelte`'s `displayToolName`.
fn tool_display_name(kind: ToolKind, title: &str) -> String {
    match kind {
        ToolKind::Execute => "commandExecution".to_string(),
        ToolKind::Edit | ToolKind::Move => "fileChange/update".to_string(),
        ToolKind::Delete => "fileChange/delete".to_string(),
        ToolKind::Read => "Read".to_string(),
        ToolKind::Search => "Search".to_string(),
        ToolKind::Fetch => "Fetch".to_string(),
        ToolKind::Think => "Think".to_string(),
        _ => {
            if title.starts_with("mcp__") {
                title.to_string()
            } else if !title.is_empty() && title.len() <= 40 {
                title.to_string()
            } else {
                "Tool".to_string()
            }
        }
    }
}

/// Ensures `AgentPanel.svelte`'s `toolLabel()` can always extract a readable
/// one-line summary while preserving the full `raw_input` fields.
fn normalize_tool_input(title: &str, raw_input: Option<&Value>) -> Value {
    let mut obj = match raw_input {
        Some(Value::Object(map)) => map.clone(),
        Some(other) if !other.is_null() => {
            let mut m = serde_json::Map::new();
            m.insert("input".to_string(), other.clone());
            m
        }
        _ => serde_json::Map::new(),
    };

    const LABEL_KEYS: &[&str] = &[
        "file_path",
        "path",
        "skill",
        "description",
        "title",
        "command",
        "query",
        "url",
        "prompt",
    ];
    let has_label_key = LABEL_KEYS.iter().any(|k| {
        obj.get(*k)
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.is_empty())
    });

    if !has_label_key && !title.is_empty() {
        for fallback_key in ["title", "description"] {
            if !obj.contains_key(fallback_key) {
                obj.insert(fallback_key.to_string(), Value::String(title.to_string()));
                break;
            }
        }
    }
    Value::Object(obj)
}

fn is_terminal_tool_status(status: ToolCallStatus) -> bool {
    matches!(status, ToolCallStatus::Completed | ToolCallStatus::Failed)
}

fn extract_content_block_text(block: &ContentBlock) -> String {
    match block {
        ContentBlock::Text(t) => t.text.clone(),
        _ => String::new(),
    }
}

fn extract_tool_result_text(content: &[ToolCallContent], raw_output: Option<&Value>) -> String {
    let parts: Vec<String> = content
        .iter()
        .filter_map(|item| match item {
            ToolCallContent::Content(c) => {
                let text = extract_content_block_text(&c.content);
                if text.is_empty() {
                    None
                } else {
                    Some(text)
                }
            }
            ToolCallContent::Diff(d) => Some(format!("Updated {}", d.path.display())),
            _ => None,
        })
        .collect();
    if !parts.is_empty() {
        return parts.join("\n");
    }
    match raw_output {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Object(map)) => map
            .get("output")
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .unwrap_or_else(|| serde_json::to_string_pretty(map).unwrap_or_default()),
        Some(other) if !other.is_null() => other.to_string(),
        _ => String::new(),
    }
}

fn extract_usage_update_output_tokens(u: &UsageUpdate) -> Option<u64> {
    u.meta
        .as_ref()
        .and_then(|m| m.get("antigravity"))
        .and_then(|a| a.get("turnUsage"))
        .and_then(|t| t.get("outputTokens"))
        .and_then(|v| v.as_u64())
}

fn non_empty(s: &str) -> Option<String> {
    if s.is_empty() {
        None
    } else {
        Some(s.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_client_protocol::v1::schema::SessionNotification;

    #[test]
    fn maps_live_agy_tool_lifecycle_and_chunks() {
        let mut mapper = AcpSessionMapper::new();

        let tc: SessionNotification = serde_json::from_str(
            r#"{
                "sessionId": "s1",
                "update": {"sessionUpdate": "tool_call", "toolCallId": "call_1", "status": "in_progress", "kind": "execute", "title": "echo hi", "rawInput": {"CommandLine": "echo hi"}}
            }"#,
        )
        .unwrap();
        let ev1 = mapper.handle_update(tc.update);
        assert_eq!(ev1.len(), 1);
        assert!(
            matches!(&ev1[0], DriverEvent::ToolUse { id, name, .. } if id == "call_1" && name == "commandExecution")
        );

        // Intermediate pending / in_progress updates must NOT duplicate ToolUse or emit ToolResult
        let pending: SessionNotification = serde_json::from_str(
            r#"{
                "sessionId": "s1",
                "update": {"sessionUpdate": "tool_call_update", "toolCallId": "call_1", "status": "pending", "kind": "execute", "title": "echo hi"}
            }"#,
        )
        .unwrap();
        assert!(mapper.handle_update(pending.update).is_empty());

        // Terminal completed update emits ToolResult once
        let done: SessionNotification = serde_json::from_str(
            r#"{
                "sessionId": "s1",
                "update": {"sessionUpdate": "tool_call_update", "toolCallId": "call_1", "status": "completed", "kind": "execute", "title": "echo hi", "content": [{"type": "content", "content": {"type": "text", "text": "hi\n"}}]}
            }"#,
        )
        .unwrap();
        let ev_done = mapper.handle_update(done.update);
        assert_eq!(ev_done.len(), 1);
        assert!(
            matches!(&ev_done[0], DriverEvent::ToolResult { tool_use_id, content, is_error } if tool_use_id == "call_1" && content == "hi\n" && !is_error)
        );

        // Streaming text chunks accumulate under messageId
        let c1: SessionNotification = serde_json::from_str(
            r#"{"sessionId":"s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Hello "},"messageId":"step-5"}}"#,
        )
        .unwrap();
        let c2: SessionNotification = serde_json::from_str(
            r#"{"sessionId":"s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"world"},"messageId":"step-5"}}"#,
        )
        .unwrap();
        let _ = mapper.handle_update(c1.update);
        let ev_c2 = mapper.handle_update(c2.update);
        assert!(
            matches!(&ev_c2[0], DriverEvent::Message { id, text, is_streaming: true, .. } if id == "acp-msg-1" && text == "Hello world")
        );

        // Prompt finish flushes message (is_streaming: false), emits usage and Exit(is_final: false)
        let resp: PromptResponse = serde_json::from_str(
            r#"{"stopReason":"end_turn","usage":{"inputTokens":100,"outputTokens":42,"totalTokens":142}}"#,
        )
        .unwrap();
        let fin = mapper.finish_turn(&resp);
        assert!(
            matches!(&fin[0], DriverEvent::Message { id, is_streaming: false, .. } if id == "acp-msg-1")
        );
        assert!(matches!(&fin[1], DriverEvent::Usage { output_tokens: 42 }));
        assert!(matches!(
            &fin[2],
            DriverEvent::Exit {
                is_error: false,
                is_final: false,
                ..
            }
        ));
    }

    #[test]
    fn maps_session_load_replay_with_inline_completed_tool_call() {
        let raw_updates = [
            r#"{"sessionId":"s1","update":{"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"Run echo"}}}"#,
            r#"{"sessionId":"s1","update":{"sessionUpdate":"tool_call","toolCallId":"call_1","status":"completed","kind":"execute","title":"echo hi","rawInput":{"CommandLine":"echo hi"},"content":[{"type":"content","content":{"type":"text","text":"hi"}}]}}"#,
            r#"{"sessionId":"s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Done"},"messageId":"step-5"}}"#,
        ];
        let updates: Vec<SessionUpdate> = raw_updates
            .iter()
            .map(|s| {
                serde_json::from_str::<SessionNotification>(s)
                    .unwrap()
                    .update
            })
            .collect();

        let history = history_from_session_updates(&updates);
        assert_eq!(history.len(), 4);
        assert_eq!(history[0].role, "user");
        assert_eq!(history[0].text, "Run echo");
        assert_eq!(history[1].role, "tool_use");
        assert_eq!(history[1].tool_name.as_deref(), Some("commandExecution"));
        assert_eq!(history[2].role, "tool_result");
        assert_eq!(history[2].text, "hi");
        assert!(!history[2].is_error);
        assert_eq!(history[3].role, "assistant");
        assert_eq!(history[3].text, "Done");
    }

    #[test]
    fn splits_same_message_id_across_tool_calls_without_overwriting() {
        let mut mapper = AcpSessionMapper::new();
        let before: SessionNotification = serde_json::from_str(
            r#"{"sessionId":"s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Before tool"},"messageId":"m-1"}}"#,
        )
        .unwrap();
        let tool: SessionNotification = serde_json::from_str(
            r#"{"sessionId":"s1","update":{"sessionUpdate":"tool_call","toolCallId":"c1","status":"in_progress","kind":"execute","title":"ls"}}"#,
        )
        .unwrap();
        let after: SessionNotification = serde_json::from_str(
            r#"{"sessionId":"s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"After tool"},"messageId":"m-1"}}"#,
        )
        .unwrap();

        let ev_before = mapper.handle_update(before.update);
        assert!(
            matches!(&ev_before[0], DriverEvent::Message { id, text, .. } if id == "acp-msg-1" && text == "Before tool")
        );
        let _ = mapper.handle_update(tool.update);
        let ev_after = mapper.handle_update(after.update);
        assert!(
            matches!(&ev_after[0], DriverEvent::Message { id, text, .. } if id == "acp-msg-2" && text == "After tool")
        );
        // Even a wire messageId matching a generated row ID gets its own fresh row ID.
        let colliding: SessionNotification = serde_json::from_str(
            r#"{"sessionId":"s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Distinct"},"messageId":"acp-msg-2"}}"#,
        )
        .unwrap();
        let ev_colliding = mapper.handle_update(colliding.update);
        assert!(
            matches!(ev_colliding.last(), Some(DriverEvent::Message { id, text, .. }) if id == "acp-msg-3" && text == "Distinct")
        );
    }

    #[test]
    fn reports_refusal_as_error_and_cancelled_as_non_error() {
        let mut mapper = AcpSessionMapper::new();
        let refusal: PromptResponse = serde_json::from_str(r#"{"stopReason":"refusal"}"#).unwrap();
        let ev_refusal = mapper.finish_turn(&refusal);
        assert!(matches!(
            &ev_refusal[0],
            DriverEvent::Exit {
                is_error: true,
                error: Some(_),
                is_final: false,
                ..
            }
        ));

        let cancelled: PromptResponse =
            serde_json::from_str(r#"{"stopReason":"cancelled"}"#).unwrap();
        let ev_cancel = mapper.finish_turn(&cancelled);
        assert!(matches!(
            &ev_cancel[0],
            DriverEvent::Exit {
                is_error: false,
                error: None,
                is_final: false,
                ..
            }
        ));
    }

    #[test]
    fn partial_in_progress_replay_does_not_suppress_terminal_failure() {
        let raw_updates = [
            r#"{"sessionId":"s1","update":{"sessionUpdate":"tool_call","toolCallId":"call_1","status":"in_progress","kind":"execute","title":"run","content":[{"type":"content","content":{"type":"text","text":"partial"}}]}}"#,
            r#"{"sessionId":"s1","update":{"sessionUpdate":"tool_call_update","toolCallId":"call_1","status":"failed","content":[{"type":"content","content":{"type":"text","text":"boom"}}]}}"#,
        ];
        let updates: Vec<SessionUpdate> = raw_updates
            .iter()
            .map(|s| {
                serde_json::from_str::<SessionNotification>(s)
                    .unwrap()
                    .update
            })
            .collect();

        let history = history_from_session_updates(&updates);
        assert_eq!(history.len(), 2);
        assert_eq!(history[0].role, "tool_use");
        assert_eq!(history[1].role, "tool_result");
        assert_eq!(history[1].text, "boom");
        assert!(history[1].is_error);
    }

    #[test]
    fn normalize_tool_input_preserves_existing_structured_title() {
        let raw = serde_json::json!({"title": {"nested": 123}, "count": 2});
        let normalized = normalize_tool_input("Display Title", Some(&raw));
        assert_eq!(normalized["title"], serde_json::json!({"nested": 123}));
        assert_eq!(
            normalized["description"],
            serde_json::json!("Display Title")
        );
    }
}

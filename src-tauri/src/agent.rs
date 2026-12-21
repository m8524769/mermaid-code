use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use tauri::{AppHandle, Emitter, Manager};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, Mutex};

use crate::mcp::MCP_SERVER_PORT;
use crate::McpServerState;

// ── Unified event type ────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DriverEvent {
    Message { id: String, text: String, thinking: Option<String>, is_streaming: bool },
    ToolUse { id: String, name: String, input: Value },
    ToolResult { tool_use_id: String, content: String, is_error: bool },
    SessionReady { session_id: String },
    PermissionRequest { request_id: String, tool_name: String, tool_input: Value, requires_user_interaction: bool },
    Usage { output_tokens: u64 },
    Exit { is_error: bool, cost_usd: Option<f64>, error: Option<String>, is_final: bool },
}

// ── Driver trait ──────────────────────────────────────────────────────────────

/// Result of parsing one line from the agent's stdout: events for the frontend
/// plus any messages the driver needs to write back to the agent's stdin
/// (used by bidirectional protocols like Codex's JSON-RPC handshake).
#[derive(Default)]
pub struct DriverOutput {
    pub events: Vec<DriverEvent>,
    pub stdin_writes: Vec<String>,
    /// When set, the read loop emits these events under this run_id instead of
    /// its own. The persistent Codex process uses this to route events to the
    /// client run_id that currently owns the active thread.
    pub run_id: Option<String>,
}

impl DriverOutput {
    fn events(events: Vec<DriverEvent>) -> Self {
        Self { events, stdin_writes: vec![], run_id: None }
    }
}

pub trait AgentDriver: Send {
    /// Returns a configured Command ready to spawn, or None for HTTP-based drivers.
    /// Takes `&mut self` so drivers can capture spawn config (cwd, permission mode,
    /// resume id) for use during the protocol handshake in parse_line.
    fn spawn_command(&mut self, config: &SessionConfig) -> Option<Command>;
    /// Encodes a user turn as a stdin/HTTP payload. `session_id` is the known
    /// session/thread id for follow-up turns (None on the first turn). Returns
    /// None if multi-turn is unsupported.
    fn build_user_message(&mut self, _content: &str, _session_id: Option<&str>) -> Option<String> { None }
    /// Encodes an interrupt signal. Returns None if unsupported.
    fn build_interrupt(&self) -> Option<String> { None }
    fn parse_line(&mut self, line: &str) -> DriverOutput;
    /// Encodes a permission response payload. Returns None if unsupported.
    fn build_permission_response(&self, request_id: &str, approved: bool, tool_input: Option<&Value>, deny_message: Option<&str>) -> Option<String>;
    /// Encodes a set_permission_mode request. Returns None if unsupported.
    fn build_set_permission_mode(&self, _mode: &str) -> Option<String> { None }
    /// Downcast hook so callers can reach driver-specific methods (Codex).
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any;
}

fn make_driver(agent_type: &str) -> Option<Box<dyn AgentDriver>> {
    match agent_type {
        "claude-code" => Some(Box::new(ClaudeCodeDriver::new())),
        "codex" => Some(Box::new(CodexDriver::new())),
        _ => None,
    }
}

// ── ClaudeCodeDriver ──────────────────────────────────────────────────────────

pub struct ClaudeCodeDriver {
    // message id of the currently streaming assistant message
    current_msg_id: Option<String>,
    // msg_id → accumulated text for streaming messages
    streaming_text: HashMap<String, String>,
    // msg_ids processed via stream_event; skip buffered `assistant` for these
    streamed_ids: std::collections::HashSet<String>,
}

impl ClaudeCodeDriver {
    fn new() -> Self {
        Self {
            current_msg_id: None,
            streaming_text: HashMap::new(),
            streamed_ids: std::collections::HashSet::new(),
        }
    }
}

/// Extract a human-readable error message from a Claude Code `stream-json`
/// `result` event when `is_error` is true.
/// Claude Code reports errors in `errors` (array of strings, e.g. startup
/// failures like `resume_target_not_found`) or `result` (string, e.g. API/auth
/// errors), rather than a top-level `error` field.
fn extract_claude_result_error(val: &Value) -> Option<String> {
    if let Some(s) = val["error"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
        return Some(s.to_string());
    }
    if let Some(arr) = val["errors"].as_array() {
        let joined = arr
            .iter()
            .filter_map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()))
            .collect::<Vec<_>>()
            .join("\n");
        if !joined.is_empty() {
            return Some(joined);
        }
    }
    if let Some(s) = val["result"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
        return Some(s.to_string());
    }
    None
}

impl AgentDriver for ClaudeCodeDriver {
    fn spawn_command(&mut self, config: &SessionConfig) -> Option<Command> {
        let mut args = vec![
            "--output-format".to_string(),
            "stream-json".to_string(),
            "--input-format".to_string(),
            "stream-json".to_string(),
            "--verbose".to_string(),
            "--include-partial-messages".to_string(),
            "--permission-prompt-tool".to_string(),
            "stdio".to_string(),
        ];
        if let Some(ref p) = config.mcp_config_path {
            args.push("--mcp-config".to_string());
            args.push(p.to_string_lossy().to_string());
        }
        match config.permission_mode.as_deref() {
            Some(mode) if !mode.is_empty() => {
                args.push("--permission-mode".to_string());
                args.push(mode.to_string());
            }
            _ => {}
        }
        if let Some(id) = &config.resume_session_id {
            args.push("--resume".to_string());
            args.push(id.clone());
        }
        #[cfg(target_os = "windows")]
        let mut cmd = {
            const CREATE_NO_WINDOW: u32 = 0x08000000;
            let mut c = Command::new("cmd");
            c.args(["/c", "claude"]);
            c.args(&args);
            c.creation_flags(CREATE_NO_WINDOW);
            c
        };
        #[cfg(not(target_os = "windows"))]
        let mut cmd = {
            let mut c = Command::new("claude");
            c.args(&args);
            c
        };
        // Inject login shell env (PATH, API keys, custom base URLs, proxy settings)
        // so packaged .app bundles behave identically to terminal launches.
        apply_shell_env(&mut cmd, config.shell_env.as_ref());
        Some(cmd)
    }

    fn build_user_message(&mut self, content: &str, _session_id: Option<&str>) -> Option<String> {
        let msg = serde_json::json!({
            "type": "user",
            "message": {
                "role": "user",
                "content": [{ "type": "text", "text": content }]
            }
        });
        Some(serde_json::to_string(&msg).unwrap())
    }

    fn build_interrupt(&self) -> Option<String> {
        let msg = serde_json::json!({
            "type": "control_request",
            "request_id": uuid::Uuid::new_v4().to_string(),
            "request": { "subtype": "interrupt" }
        });
        Some(serde_json::to_string(&msg).unwrap())
    }

    fn parse_line(&mut self, line: &str) -> DriverOutput {
        let Ok(val) = serde_json::from_str::<Value>(line) else {
            return DriverOutput::default();
        };
        let mut events = vec![];
        match val["type"].as_str() {
            Some("system") if val["subtype"].as_str() == Some("init") => {
                if let Some(id) = val["session_id"].as_str() {
                    events.push(DriverEvent::SessionReady { session_id: id.to_string() });
                }
            }
            Some("control_request") => {
                if val["request"]["subtype"].as_str() == Some("can_use_tool") {
                    let req = &val["request"];
                    if let Some(request_id) = val["request_id"].as_str() {
                        events.push(DriverEvent::PermissionRequest {
                            request_id: request_id.to_string(),
                            tool_name: req["tool_name"].as_str().unwrap_or("").to_string(),
                            tool_input: req["input"].clone(),
                            // Protocol signal that this request needs the user to
                            // interact (e.g. AskUserQuestion) rather than just
                            // allow/deny; drives the question UI on the frontend.
                            requires_user_interaction: req["requires_user_interaction"]
                                .as_bool()
                                .unwrap_or(false),
                        });
                    }
                }
            }
            Some("stream_event") => {
                // The outer wrapper is { "type": "stream_event", "event": {...}, "message": {"id": ...} }
                let ev = &val["event"];
                match ev["type"].as_str() {
                    Some("message_start") => {
                        // message_start carries the message id for all subsequent deltas
                        if let Some(id) = ev["message"]["id"].as_str() {
                            self.current_msg_id = Some(id.to_string());
                            self.streamed_ids.insert(id.to_string());
                        }
                    }
                    Some("content_block_start") => {
                        // text block start — ensure accumulator exists
                        if let Some(ref id) = self.current_msg_id.clone() {
                            if ev["content_block"]["type"].as_str() == Some("text") {
                                self.streaming_text.entry(id.clone()).or_default();
                            }
                        }
                    }
                    Some("content_block_delta") => {
                        if ev["delta"]["type"].as_str() == Some("text_delta") {
                            let delta = ev["delta"]["text"].as_str().unwrap_or("");
                            if !delta.is_empty() {
                                if let Some(ref id) = self.current_msg_id.clone() {
                                    let acc = self.streaming_text.entry(id.clone()).or_default();
                                    acc.push_str(delta);
                                    events.push(DriverEvent::Message { id: id.clone(), text: acc.clone(), thinking: None, is_streaming: true });
                                }
                            }
                        }
                    }
                    Some("message_delta") => {
                        if let Some(tokens) = ev["usage"]["output_tokens"].as_u64() {
                            events.push(DriverEvent::Usage { output_tokens: tokens });
                        }
                    }
                    Some("message_stop") => {
                        self.current_msg_id = None;
                    }
                    _ => {}
                }
            }
            Some("assistant") => {
                let msg_id = val["message"]["id"].as_str().unwrap_or("").to_string();
                let mut text_parts: Vec<String> = vec![];
                let mut thinking: Option<String> = None;
                // Collect tool_use blocks instead of emitting inline: the message
                // (text/thinking) must be emitted *before* the tool rows so
                // reasoning renders above the tool it leads to. A thinking-only
                // turn isn't streamed (only text_delta is), so unlike streamed
                // text it has no early position reserved — emitting the tool
                // first would push the thinking block below it.
                let mut tool_uses: Vec<DriverEvent> = vec![];
                for block in val["message"]["content"].as_array().into_iter().flatten() {
                    match block["type"].as_str() {
                        Some("text") => {
                            let t = block["text"].as_str().unwrap_or("").trim().to_string();
                            if !t.is_empty() { text_parts.push(t); }
                        }
                        Some("thinking") if thinking.is_none() => {
                            let t = block["thinking"].as_str().unwrap_or("").trim().to_string();
                            if !t.is_empty() { thinking = Some(t); }
                        }
                        Some("tool_use") => tool_uses.push(DriverEvent::ToolUse {
                            id: block["id"].as_str().unwrap_or("").to_string(),
                            name: block["name"].as_str().unwrap_or("").to_string(),
                            input: block["input"].clone(),
                        }),
                        _ => {}
                    }
                }
                let text = text_parts.join("\n");
                if !text.is_empty() || thinking.is_some() {
                    let is_streaming = false;
                    // If this message was already streamed, mark complete and clean up
                    self.streaming_text.remove(&msg_id);
                    self.streamed_ids.remove(&msg_id);
                    // Emit even when text is empty: a "think, then call a tool"
                    // turn has a thinking block but no text block, and dropping
                    // it here is what hid reasoning from the panel.
                    events.push(DriverEvent::Message { id: msg_id, text, thinking, is_streaming });
                }
                events.extend(tool_uses);
            }
            Some("user") => {
                for block in val["message"]["content"].as_array().into_iter().flatten() {
                    if block["type"].as_str() == Some("tool_result") {
                        let content = match &block["content"] {
                            Value::String(s) => s.clone(),
                            Value::Array(arr) => arr
                                .first()
                                .and_then(|b| b["text"].as_str())
                                .unwrap_or("")
                                .to_string(),
                            _ => String::new(),
                        };
                        events.push(DriverEvent::ToolResult {
                            tool_use_id: block["tool_use_id"].as_str().unwrap_or("").to_string(),
                            content,
                            is_error: block["is_error"].as_bool().unwrap_or(false),
                        });
                    }
                }
            }
            Some("result") => {
                self.current_msg_id = None;
                self.streaming_text.clear();
                self.streamed_ids.clear();
                let is_error = val["is_error"].as_bool().unwrap_or(false);
                let error = if is_error {
                    extract_claude_result_error(&val)
                } else {
                    None
                };
                events.push(DriverEvent::Exit {
                    is_error,
                    cost_usd: val["total_cost_usd"].as_f64(),
                    error,
                    // Claude's exit event means the process is ending; is_final
                    // mirrors is_error so the read_loop can break on errors
                    // without needing to rewrite the event.
                    is_final: is_error,
                });
            }
            _ => {}
        }
        DriverOutput::events(events)
    }

    fn build_permission_response(&self, request_id: &str, approved: bool, tool_input: Option<&Value>, deny_message: Option<&str>) -> Option<String> {
        let inner = if approved {
            serde_json::json!({
                "behavior": "allow",
                "updatedInput": tool_input.unwrap_or(&Value::Object(Default::default())),
            })
        } else {
            let message = match deny_message {
                Some(reason) if !reason.trim().is_empty() => format!(
                    "The user doesn't want to proceed with this tool use. The tool use was rejected. To tell you how to proceed, the user said:\n{}",
                    reason.trim()
                ),
                _ => "The user doesn't want to proceed with this tool use. The tool use was rejected. STOP what you are doing and wait for the user to tell you how to proceed.".to_string(),
            };
            serde_json::json!({ "behavior": "deny", "message": message })
        };
        let msg = serde_json::json!({
            "type": "control_response",
            "response": {
                "subtype": "success",
                "request_id": request_id,
                "response": inner,
            }
        });
        Some(serde_json::to_string(&msg).unwrap())
    }

    fn build_set_permission_mode(&self, mode: &str) -> Option<String> {
        let msg = serde_json::json!({
            "type": "control_request",
            "request_id": uuid::Uuid::new_v4().to_string(),
            "request": { "subtype": "set_permission_mode", "mode": mode }
        });
        Some(serde_json::to_string(&msg).unwrap())
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
}

// ── CodexDriver ───────────────────────────────────────────────────────────────
// Drives `codex app-server --stdio`, a JSON-RPC-style protocol (no `jsonrpc`
// field, newline-delimited). Handshake: initialize → initialized → thread/start
// → turn/start. Follow-up turns and approval responses reuse the same instance,
// so thread/turn ids and the approval-id map stay consistent.

#[derive(PartialEq)]
enum CodexState {
    Uninitialized,
    Initializing,
    Ready, // handshake done; can start/resume threads
}

pub struct CodexDriver {
    state: CodexState,
    next_id: i64,
    // The currently-active conversation thread and the client run_id that owns it.
    active_thread_id: Option<String>,
    active_run_id: Option<String>,
    current_turn_id: Option<String>,
    // Set while a thread/start|resume is in flight (for the active run).
    permission_mode: Option<String>,
    pending_prompt: Option<String>,
    pending_run_id: Option<String>,
    // request id (int) we assigned to initialize / thread-start, to route responses
    init_id: Option<i64>,
    start_id: Option<i64>,
    // frontend request_id (itemId) → codex server request id (int)
    approval_ids: HashMap<String, i64>,
    // itemId → accumulated streaming text
    streaming: HashMap<String, String>,
    // management RPCs (thread/list, thread/archive): request id → response channel
    pending_rpc: HashMap<i64, tokio::sync::oneshot::Sender<Value>>,
}

impl CodexDriver {
    fn new() -> Self {
        Self {
            state: CodexState::Uninitialized,
            next_id: 1,
            active_thread_id: None,
            active_run_id: None,
            current_turn_id: None,
            permission_mode: None,
            pending_prompt: None,
            pending_run_id: None,
            init_id: None,
            start_id: None,
            approval_ids: HashMap::new(),
            streaming: HashMap::new(),
            pending_rpc: HashMap::new(),
        }
    }

    /// Register a management RPC: allocate an id + response channel. The caller
    /// builds the request with this id, sends it, and awaits the receiver.
    fn register_rpc(&mut self) -> (i64, tokio::sync::oneshot::Receiver<Value>) {
        let id = self.take_id();
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.pending_rpc.insert(id, tx);
        (id, rx)
    }

    fn take_id(&mut self) -> i64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn is_ready(&self) -> bool {
        self.state == CodexState::Ready
    }

    /// Kick off the one-time handshake (initialize). Sent at process spawn,
    /// before any thread exists.
    fn build_handshake(&mut self) -> String {
        let id = self.take_id();
        self.init_id = Some(id);
        self.state = CodexState::Initializing;
        serde_json::json!({
            "id": id,
            "method": "initialize",
            "params": {
                "clientInfo": { "name": "mermaid-code", "version": "1.0.0" },
                "capabilities": { "experimentalApi": true }
            }
        })
        .to_string()
    }

    /// Start (or resume) a thread on the persistent process and queue the first
    /// turn. `run_id` is the client run_id that will own this thread's events.
    /// Returns the thread/start|resume message to send, or None if not ready.
    fn start_thread(
        &mut self,
        run_id: &str,
        cwd: &str,
        resume_id: Option<&str>,
        permission_mode: Option<String>,
        prompt: &str,
    ) -> Option<String> {
        if self.state != CodexState::Ready {
            return None;
        }
        self.permission_mode = permission_mode;
        self.pending_prompt = Some(prompt.to_string());
        self.pending_run_id = Some(run_id.to_string());
        self.active_run_id = Some(run_id.to_string());
        let start_id = self.take_id();
        self.start_id = Some(start_id);
        let (policy, sandbox, reviewer) = self.permission_settings();
        let msg = if let Some(rid) = resume_id {
            serde_json::json!({
                "id": start_id,
                "method": "thread/resume",
                "params": {
                    "threadId": rid,
                    "cwd": cwd,
                    "approvalPolicy": policy,
                    "approvalsReviewer": reviewer,
                    "sandbox": sandbox
                }
            })
        } else {
            serde_json::json!({
                "id": start_id,
                "method": "thread/start",
                "params": {
                    "cwd": cwd,
                    "approvalPolicy": policy,
                    "approvalsReviewer": reviewer,
                    "sandbox": sandbox
                }
            })
        };
        Some(msg.to_string())
    }

    /// When switching away from the currently-active thread, unsubscribe it so
    /// codex can unload it. We hold one persistent connection and thread/resume
    /// is additive — without this, every session switch leaves the prior thread
    /// loaded in the codex process (visible via thread/loaded/list), accumulating
    /// memory/background tasks over an app session. No-op when there's no active
    /// thread or we're resuming the same one. The string id is ignored by the
    /// response router (it matches only numeric ids).
    fn build_unsubscribe_active(&self, next_resume_id: Option<&str>) -> Option<String> {
        let cur = self.active_thread_id.as_deref()?;
        if Some(cur) == next_resume_id {
            return None;
        }
        Some(
            serde_json::json!({
                "id": "unsubscribe",
                "method": "thread/unsubscribe",
                "params": { "threadId": cur }
            })
            .to_string(),
        )
    }
    /// Forget the active thread/run after it's been dropped (kill_agent_run).
    /// Leaves the persistent process handshaked and ready for the next thread.
    fn clear_active(&mut self) {
        self.active_thread_id = None;
        self.active_run_id = None;
        self.current_turn_id = None;
        self.pending_prompt = None;
        self.pending_run_id = None;
    }

    /// Map the UI permission mode to codex (approvalPolicy, sandbox, approvalsReviewer).
    /// Uses `on-request` throughout (`untrusted` is retired in Codex):
    /// - manual      → on-request + read-only       + user        (read-only sandbox, ask before edits/writes)
    /// - acceptEdits → on-request + workspace-write + user        (Codex "Ask for approval": edit workspace, ask outside/network)
    /// - plan        → on-request + read-only       + user        (read-only exploration)
    /// - auto        → on-request + workspace-write + auto_review (Codex "Approve for me" / Auto-review)
    fn permission_settings(&self) -> (&'static str, &'static str, &'static str) {
        match self.permission_mode.as_deref() {
            Some("auto") => ("on-request", "workspace-write", "auto_review"),
            Some("acceptEdits") => ("on-request", "workspace-write", "user"),
            Some("plan") => ("on-request", "read-only", "user"),
            _ => ("on-request", "read-only", "user"),
        }
    }

    fn turn_start_json(&self, thread_id: &str, prompt: &str) -> String {
        // Note: id here is not tracked; the turn is observed via notifications.
        serde_json::json!({
            "id": format!("turn-{}", thread_id),
            "method": "turn/start",
            "params": {
                "threadId": thread_id,
                "input": [{ "type": "text", "text": prompt }]
            }
        })
        .to_string()
    }
}

impl AgentDriver for CodexDriver {
    fn spawn_command(&mut self, config: &SessionConfig) -> Option<Command> {
        // The persistent process is spawned once; per-thread params (cwd,
        // permission mode, resume id) are supplied later via start_thread.
        #[cfg(target_os = "windows")]
        let mut cmd = {
            const CREATE_NO_WINDOW: u32 = 0x08000000;
            let mut c = Command::new("cmd");
            c.args(["/c", "codex", "app-server", "--stdio"]);
            c.creation_flags(CREATE_NO_WINDOW);
            c
        };
        #[cfg(not(target_os = "windows"))]
        let mut cmd = {
            let mut c = Command::new("codex");
            c.args(["app-server", "--stdio"]);
            c
        };
        apply_shell_env(&mut cmd, config.shell_env.as_ref());
        // Inject mermaid-code MCP server if MCP is running — codex accepts
        // per-run -c overrides in dotted TOML path=value format, no temp file needed.
        if let Some(ref mcp_path) = config.mcp_config_path {
            if let Ok(content) = std::fs::read_to_string(mcp_path) {
                if let Ok(json) = serde_json::from_str::<Value>(&content) {
                    let srv = &json["mcpServers"]["mermaid-code-mcp"];
                    if let (Some(url), Some(auth)) = (
                        srv["url"].as_str(),
                        srv["headers"]["Authorization"].as_str(),
                    ) {
                        let token = auth.strip_prefix("Bearer ").unwrap_or(auth);
                        cmd.args([
                            "-c", &format!("mcp_servers.mermaid-code-mcp.url={url:?}"),
                            "-c", &format!("mcp_servers.mermaid-code-mcp.http_headers.Authorization=\"Bearer {token}\""),
                        ]);
                    }
                }
            }
        }
        Some(cmd)
    }

    fn build_user_message(&mut self, content: &str, _session_id: Option<&str>) -> Option<String> {
        // Follow-up turn on the active thread (the persistent process is always
        // handshaked and has an active thread before this is called).
        let tid = self.active_thread_id.clone()?;
        Some(self.turn_start_json(&tid, content))
    }

    fn build_interrupt(&self) -> Option<String> {
        let tid = self.active_thread_id.as_ref()?;
        let turn = self.current_turn_id.as_ref()?;
        Some(
            serde_json::json!({
                "id": "interrupt",
                "method": "turn/interrupt",
                "params": { "threadId": tid, "turnId": turn }
            })
            .to_string(),
        )
    }

    fn parse_line(&mut self, line: &str) -> DriverOutput {
        let Ok(val) = serde_json::from_str::<Value>(line) else {
            return DriverOutput::default();
        };
        let mut out = DriverOutput::default();
        // Route this line's events to the run_id that owns the active thread.
        out.run_id = self.active_run_id.clone();

        let method = val["method"].as_str();
        let has_id = !val["id"].is_null();

        // ── Server→client request (approval) ──
        if let (Some(method), true) = (method, has_id) {
            if method == "item/commandExecution/requestApproval"
                || method == "item/fileChange/requestApproval"
            {
                let codex_id = val["id"].as_i64().unwrap_or(0);
                let p = &val["params"];
                let item_id = p["itemId"].as_str().unwrap_or("").to_string();
                self.approval_ids.insert(item_id.clone(), codex_id);
                let (tool_name, tool_input) = if method.contains("commandExecution") {
                    ("Bash".to_string(), serde_json::json!({ "command": p["command"].as_str().unwrap_or("") }))
                } else {
                    let path = p["changes"][0]["path"].as_str().unwrap_or("");
                    ("Edit".to_string(), serde_json::json!({ "file_path": path }))
                };
                out.events.push(DriverEvent::PermissionRequest {
                    request_id: item_id,
                    tool_name,
                    tool_input,
                    // Codex only has allow/deny approvals, never interactive questions.
                    requires_user_interaction: false,
                });
            }
            return out;
        }

        // ── Response to one of our requests ──
        if has_id && !val["result"].is_null() {
            let id = val["id"].as_i64();
            // Management RPC (thread/list, thread/archive) → route to its waiter.
            if let Some(rpc_id) = id {
                if let Some(tx) = self.pending_rpc.remove(&rpc_id) {
                    let _ = tx.send(val["result"].clone());
                    return DriverOutput::default();
                }
            }
            // initialize response → send `initialized`, become Ready (no auto
            // thread start; start_thread drives thread creation on demand).
            if id == self.init_id && self.state == CodexState::Initializing {
                self.init_id = None;
                self.state = CodexState::Ready;
                out.stdin_writes.push(serde_json::json!({ "method": "initialized" }).to_string());
                return out;
            }
            // thread/start|resume response → active thread ready; fire the queued turn.
            if id == self.start_id {
                self.start_id = None;
                if let Some(tid) = val["result"]["thread"]["id"].as_str() {
                    self.active_thread_id = Some(tid.to_string());
                    out.events.push(DriverEvent::SessionReady { session_id: tid.to_string() });
                    if let Some(prompt) = self.pending_prompt.take() {
                        out.stdin_writes.push(self.turn_start_json(tid, &prompt));
                    }
                }
                return out;
            }
            return out;
        }

        // ── Error response ──
        if has_id && !val["error"].is_null() {
            // If it's a pending management RPC, unblock its waiter with null.
            if let Some(rpc_id) = val["id"].as_i64() {
                if let Some(tx) = self.pending_rpc.remove(&rpc_id) {
                    let _ = tx.send(Value::Null);
                    return DriverOutput::default();
                }
            }
            let msg = val["error"]["message"].as_str().unwrap_or("Codex error").to_string();
            out.events.push(DriverEvent::Exit { is_error: true, cost_usd: None, error: Some(msg), is_final: false });
            return out;
        }

        // ── Notification ──
        let Some(method) = method else { return out; };
        let p = &val["params"];
        // Only surface events for the active thread (decision: single active
        // thread at a time; stale/background thread events are dropped).
        if let Some(tid) = p["threadId"].as_str() {
            if self.active_thread_id.as_deref() != Some(tid) {
                return DriverOutput::default();
            }
        }
        match method {
            "turn/started" => {
                if let Some(tid) = p["turn"]["id"].as_str() {
                    self.current_turn_id = Some(tid.to_string());
                }
            }
            "item/agentMessage/delta" => {
                let item_id = p["itemId"].as_str().unwrap_or("").to_string();
                let delta = p["delta"].as_str().unwrap_or("");
                let acc = self.streaming.entry(item_id.clone()).or_default();
                acc.push_str(delta);
                out.events.push(DriverEvent::Message {
                    id: item_id,
                    text: acc.clone(),
                    thinking: None,
                    is_streaming: true,
                });
            }
            "item/started" => {
                let item = &p["item"];
                let item_id = item["id"].as_str().unwrap_or("").to_string();
                match item["type"].as_str() {
                    Some("commandExecution") => {
                        out.events.push(DriverEvent::ToolUse {
                            id: item_id,
                            name: "commandExecution".to_string(),
                            input: serde_json::json!({ "command": item["command"].as_str().unwrap_or("") }),
                        });
                    }
                    Some("fileChange") => {
                        let change = &item["changes"][0];
                        let path = change["path"].as_str().unwrap_or("");
                        let kind = match change["kind"]["type"].as_str() {
                            Some("add") => "add",
                            Some("delete") => "delete",
                            _ => "update",
                        };
                        out.events.push(DriverEvent::ToolUse {
                            id: item_id,
                            name: format!("fileChange/{kind}"),
                            input: serde_json::json!({ "file_path": path }),
                        });
                    }
                    Some("mcpToolCall") => {
                        // Use Claude's `mcp__<server>__<tool>` convention so the
                        // frontend's displayToolName prettifies Codex MCP calls
                        // the same way ("Mermaid-code-mcp · list_diagrams") instead
                        // of showing a raw underscore-joined id. server/tool arrive
                        // as separate fields here, so there's no ambiguity.
                        let name = format!(
                            "mcp__{}__{}",
                            item["server"].as_str().unwrap_or("mcp"),
                            item["tool"].as_str().unwrap_or("tool")
                        );
                        out.events.push(DriverEvent::ToolUse {
                            id: item_id,
                            name,
                            input: item["arguments"].clone(),
                        });
                    }
                    Some("collabAgentToolCall") => {
                        // Only spawn/followup carry a task prompt; skip lifecycle ops.
                        let tool = item["tool"].as_str().unwrap_or("");
                        if matches!(tool, "spawnAgent" | "followupTask") {
                            out.events.push(DriverEvent::ToolUse {
                                id: item_id,
                                name: "collabAgentToolCall".to_string(),
                                input: serde_json::json!({ "prompt": item["prompt"].as_str().unwrap_or("") }),
                            });
                        }
                    }
                    _ => {}
                }
            }
            "item/completed" => {
                let item = &p["item"];
                let item_id = item["id"].as_str().unwrap_or("").to_string();
                match item["type"].as_str() {
                    Some("agentMessage") => {
                        let text = item["text"].as_str().unwrap_or("").to_string();
                        self.streaming.remove(&item_id);
                        out.events.push(DriverEvent::Message {
                            id: item_id,
                            text,
                            thinking: None,
                            is_streaming: false,
                        });
                    }
                    Some("commandExecution") => {
                        let output = item["aggregatedOutput"].as_str().unwrap_or("").to_string();
                        out.events.push(DriverEvent::ToolResult { tool_use_id: item_id, content: output, is_error: codex_item_is_error(item) });
                    }
                    Some("fileChange") => {
                        out.events.push(DriverEvent::ToolResult { tool_use_id: item_id, content: "File updated".to_string(), is_error: codex_item_is_error(item) });
                    }
                    Some("mcpToolCall") => {
                        // v2 item: success payload in `result.content[]`, failure in
                        // `error` (separate fields — not a Rust Result Ok/Err wrapper).
                        let content = item["result"]["content"][0]["text"].as_str()
                            .map(|s| s.to_string())
                            .or_else(|| item["error"]["message"].as_str().map(|s| s.to_string()))
                            .or_else(|| item["error"].as_str().map(|s| s.to_string()))
                            .unwrap_or_default();
                        out.events.push(DriverEvent::ToolResult { tool_use_id: item_id, content, is_error: codex_item_is_error(item) });
                    }
                    Some("collabAgentToolCall") => {
                        // Pairs with the item/started ToolUse; a spawn has no stdout,
                        // so surface the final status as the result.
                        let tool = item["tool"].as_str().unwrap_or("");
                        if matches!(tool, "spawnAgent" | "followupTask") {
                            let content = match item["status"].as_str().unwrap_or("") {
                                "completed" => "Completed",
                                "failed" => "Failed",
                                "interrupted" => "Interrupted",
                                _ => "In progress",
                            }.to_string();
                            out.events.push(DriverEvent::ToolResult { tool_use_id: item_id, content, is_error: codex_item_is_error(item) });
                        }
                    }
                    Some("reasoning") => {
                        // Only the plaintext `summary` is displayable; empty unless the
                        // session enabled reasoning summaries. Mirrors the history mapper.
                        let summary = item["summary"].as_array()
                            .map(|parts| parts.iter()
                                .filter_map(|s| s.as_str())
                                .map(|s| s.trim())
                                .filter(|s| !s.is_empty())
                                .collect::<Vec<_>>()
                                .join("\n"))
                            .unwrap_or_default();
                        if !summary.is_empty() {
                            out.events.push(DriverEvent::Message { id: item_id, text: String::new(), thinking: Some(summary), is_streaming: false });
                        }
                    }
                    _ => {}
                }
            }
            "thread/tokenUsage/updated" => {
                // `last` is the most-recent response's breakdown, matching the
                // frontend's per-turn live counter (reset to 0 on turn exit).
                if let Some(t) = p["tokenUsage"]["last"]["outputTokens"].as_u64() {
                    out.events.push(DriverEvent::Usage { output_tokens: t });
                }
            }
            "turn/completed" => {
                self.current_turn_id = None;
                match p["turn"]["status"].as_str() {
                    Some("failed") => {
                        let msg = p["turn"]["error"]["message"].as_str().unwrap_or("Turn failed").to_string();
                        out.events.push(DriverEvent::Exit { is_error: true, cost_usd: None, error: Some(msg), is_final: false });
                    }
                    _ => {
                        // completed or interrupted — turn is done, process stays alive
                        out.events.push(DriverEvent::Exit { is_error: false, cost_usd: None, error: None, is_final: false });
                    }
                }
            }
            _ => {}
        }
        out
    }

    fn build_permission_response(&self, request_id: &str, approved: bool, _tool_input: Option<&Value>, _deny_message: Option<&str>) -> Option<String> {
        let codex_id = self.approval_ids.get(request_id)?;
        Some(
            serde_json::json!({
                "id": codex_id,
                "result": { "decision": if approved { "accept" } else { "decline" } }
            })
            .to_string(),
        )
    }

    fn build_set_permission_mode(&self, mode: &str) -> Option<String> {
        let tid = self.active_thread_id.as_ref()?;
        // sandboxPolicy is an object (tagged union) on thread/settings/update,
        // unlike the kebab string used on thread/start.
        let (approval_policy, sandbox_policy, approvals_reviewer) = match mode {
            "auto"         => ("on-request", serde_json::json!({ "type": "workspaceWrite" }), "auto_review"),
            "acceptEdits"  => ("on-request", serde_json::json!({ "type": "workspaceWrite" }), "user"),
            "plan"         => ("on-request", serde_json::json!({ "type": "readOnly" }),       "user"),
            _              => ("on-request", serde_json::json!({ "type": "readOnly" }),       "user"),
        };
        Some(
            serde_json::json!({
                "id": "settings-update",
                "method": "thread/settings/update",
                "params": {
                    "threadId": tid,
                    "approvalPolicy": approval_policy,
                    "approvalsReviewer": approvals_reviewer,
                    "sandboxPolicy": sandbox_policy
                }
            })
            .to_string(),
        )
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
}

// ── Session config ────────────────────────────────────────────────────────────

pub type ShellEnv = HashMap<String, String>;

pub struct SessionConfig {
    pub prompt: String,
    pub mcp_config_path: Option<PathBuf>,
    pub resume_session_id: Option<String>,
    pub shell_env: Option<ShellEnv>,
    pub permission_mode: Option<String>,
}

// ── AgentManager ──────────────────────────────────────────────────────────────

pub struct AgentRun {
    pub run_id: String,
    pub agent_type: String,
    pub folder_path: String,
    pub session_id: Option<String>,
    pub stdin_tx: mpsc::Sender<String>,
    pub driver: std::sync::Arc<Mutex<Box<dyn AgentDriver>>>,
    #[allow(dead_code)] // drop triggers kill_rx in the read loop's select!
    pub kill_tx: tokio::sync::oneshot::Sender<()>,
}

/// The single persistent Codex `app-server` process. Started when Codex is
/// first used, alive until app exit. Handles all Codex conversations (each is a
/// thread) — new/resume reuse this process rather than spawning.
pub struct CodexHandle {
    pub stdin_tx: mpsc::Sender<String>,
    pub driver: std::sync::Arc<Mutex<Box<dyn AgentDriver>>>,
    /// Client run_ids routed to this process (one per session started here).
    pub run_ids: std::collections::HashSet<String>,
    #[allow(dead_code)]
    pub kill_tx: tokio::sync::oneshot::Sender<()>,
}

pub struct AgentManager {
    runs: HashMap<String, AgentRun>,
    /// Persistent Codex process (None until first Codex use / after crash).
    codex: Option<CodexHandle>,
    /// Serializes `ensure_codex_process` so two concurrent callers (e.g. the
    /// CLI-check effect and the session-list effect firing on the same agent
    /// switch) can't both pass the `codex.is_none()` check and spawn duplicate
    /// processes — the loser's handle would get dropped, and its read-loop
    /// cleanup would then wipe `codex = None`, breaking the survivor.
    codex_starting: std::sync::Arc<Mutex<()>>,
    /// Persistent ACP runtimes keyed by `agent_type`.
    pub acp_runtimes: HashMap<String, std::sync::Arc<crate::acp::AcpRuntime>>,
    /// Per-agent startup locks serializing concurrent ACP cold starts.
    acp_starting: HashMap<String, std::sync::Arc<Mutex<()>>>,
    /// ACP run IDs awaiting `ensure_acp_runtime` before handing off to `AcpRuntime::start_session`.
    /// Value is `true` once Stop / `kill_agent_run` requested cancellation during cold start.
    starting_acp_runs: HashMap<String, bool>,
    /// Environment captured from the user's login+interactive shell at startup
    /// on non-Windows (`None` until capture finishes; `Some(map)` once done so
    /// waiters wake immediately). Ensures packaged `.app` bundles inherit PATH,
    /// custom API keys/base URLs, and proxy settings from `.zshrc`/`.zprofile`.
    #[cfg(not(target_os = "windows"))]
    shell_env_tx: tokio::sync::watch::Sender<Option<ShellEnv>>,
    #[cfg(not(target_os = "windows"))]
    shell_env_rx: tokio::sync::watch::Receiver<Option<ShellEnv>>,
}

impl Default for AgentManager {
    fn default() -> Self {
        #[cfg(not(target_os = "windows"))]
        let (shell_env_tx, shell_env_rx) = tokio::sync::watch::channel(None);
        Self {
            runs: HashMap::new(),
            codex: None,
            codex_starting: std::sync::Arc::new(Mutex::new(())),
            acp_runtimes: HashMap::new(),
            acp_starting: HashMap::new(),
            starting_acp_runs: HashMap::new(),
            #[cfg(not(target_os = "windows"))]
            shell_env_tx,
            #[cfg(not(target_os = "windows"))]
            shell_env_rx,
        }
    }
}

#[cfg(not(target_os = "windows"))]
impl AgentManager {
    pub fn set_shell_env(&self, env: ShellEnv) {
        let _ = self.shell_env_tx.send(Some(env));
    }
}

enum ResolvedRun {
    /// Synchronous line-oriented native CLI driver (Claude Code, Codex).
    Native {
        driver: std::sync::Arc<Mutex<Box<dyn AgentDriver>>>,
        stdin_tx: mpsc::Sender<String>,
        session_id: Option<String>,
    },
    /// Async ACP client runtime (any native ACP CLI registered in `acp::acp_profile`).
    Acp(std::sync::Arc<crate::acp::AcpRuntime>),
}

/// Resolve a `run_id` to either a native stdio driver or an ACP runtime.
/// Releases the `AgentManagerState` lock before querying ACP runtimes.
async fn resolve_run(app: &AppHandle, run_id: &str) -> Option<ResolvedRun> {
    let acp_candidates = {
        let state = app.state::<AgentManagerState>();
        let mgr = state.0.lock().await;
        if let Some(run) = mgr.runs.get(run_id) {
            return Some(ResolvedRun::Native {
                driver: run.driver.clone(),
                stdin_tx: run.stdin_tx.clone(),
                session_id: run.session_id.clone(),
            });
        }
        if let Some(codex) = &mgr.codex {
            if codex.run_ids.contains(run_id) {
                return Some(ResolvedRun::Native {
                    driver: codex.driver.clone(),
                    stdin_tx: codex.stdin_tx.clone(),
                    session_id: None,
                });
            }
        }
        mgr.acp_runtimes
            .values()
            .cloned()
            .collect::<Vec<_>>()
    };
    for rt in acp_candidates {
        if rt.owns_run(run_id).await {
            return Some(ResolvedRun::Acp(rt));
        }
    }
    None
}

pub struct AgentManagerState(pub Mutex<AgentManager>);

// ── Tauri commands ────────────────────────────────────────────────────────────

/// Write a temp mcp.json for the running MCP server, or None if MCP isn't up.
async fn build_mcp_config(app: &AppHandle) -> Option<PathBuf> {
    tokio::net::TcpStream::connect(format!("127.0.0.1:{MCP_SERVER_PORT}")).await.ok()?;
    let token = {
        let mcp_state = app.state::<McpServerState>();
        let guard = mcp_state.0.lock().await;
        guard.as_ref()?.token.clone()
    };
    let data_dir = app.path().app_data_dir().ok()?;
    let run_dir = data_dir.join("agent-runs").join(uuid::Uuid::new_v4().to_string());
    tokio::fs::create_dir_all(&run_dir).await.ok()?;
    let path = run_dir.join("mcp.json");
    let mcp_json = serde_json::json!({
        "mcpServers": {
            "mermaid-code-mcp": {
                "type": "http",
                "url": format!("http://127.0.0.1:{MCP_SERVER_PORT}/mcp"),
                "headers": { "Authorization": format!("Bearer {token}") }
            }
        }
    });
    tokio::fs::write(&path, serde_json::to_string_pretty(&mcp_json).unwrap()).await.ok()?;
    Some(path)
}

/// Wait for the login shell environment captured at startup (up to 10s).
/// Wakes immediately once capture finishes (or fails) with zero polling delay.
async fn wait_shell_env(app: &AppHandle) -> Option<ShellEnv> {
    // Windows GUI apps natively inherit user/system environment variables.
    #[cfg(target_os = "windows")]
    {
        let _ = app;
        None
    }
    #[cfg(not(target_os = "windows"))]
    {
        let mut rx = {
            let state = app.state::<AgentManagerState>();
            let mgr = state.0.lock().await;
            mgr.shell_env_rx.clone()
        };
        if let Some(env) = rx.borrow().clone() {
            return if env.is_empty() { None } else { Some(env) };
        }
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            rx.wait_for(|v| v.is_some()),
        )
        .await;
        let env = rx.borrow().clone();
        env.filter(|e| !e.is_empty())
    }
}

/// Ensure the persistent Codex process exists and is handshaked (Ready).
/// Idempotent; blocks until the handshake completes (or times out).
async fn ensure_codex_process(app: &AppHandle) -> Result<(), String> {
    // Serialize concurrent starts: clone the startup lock (brief manager-lock
    // hold), then hold it for the whole check-and-spawn so a second caller waits
    // and then sees the process already exists instead of spawning a duplicate.
    let startup_lock = {
        let state = app.state::<AgentManagerState>();
        let mgr = state.0.lock().await;
        mgr.codex_starting.clone()
    };
    let _startup_guard = startup_lock.lock().await;

    let already = {
        let state = app.state::<AgentManagerState>();
        let mgr = state.0.lock().await;
        mgr.codex.is_some()
    };
    if already {
        return wait_codex_ready(app).await;
    }
    let mcp_config_path = build_mcp_config(app).await;
    let shell_env = wait_shell_env(app).await;

    let mut driver: Box<dyn AgentDriver> = Box::new(CodexDriver::new());
    let config = SessionConfig {
        prompt: String::new(),
        mcp_config_path,
        resume_session_id: None,
        shell_env,
        permission_mode: None,
    };
    let mut cmd = driver.spawn_command(&config).ok_or("Failed to build codex command")?;
    let mut child = cmd
        .stdout(std::process::Stdio::piped())
        .stdin(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("Failed to spawn codex: {e}"))?;

    // The mcp.json is only a carrier: spawn_command already read it and baked the
    // url/token into `-c` overrides, so the running codex never touches the file
    // (unlike Claude, which is handed it via --mcp-config for the process lifetime).
    // Delete it and its unique run dir now so these token files don't accumulate
    // across launches — the persistent process's read loop passes None, so nothing
    // else cleans it up.
    if let Some(ref p) = config.mcp_config_path {
        let _ = tokio::fs::remove_file(p).await;
        if let Some(dir) = p.parent() {
            let _ = tokio::fs::remove_dir(dir).await;
        }
    }

    let stdout = child.stdout.take().unwrap();
    let stdin = child.stdin.take().unwrap();
    let (stdin_tx, mut stdin_rx) = mpsc::channel::<String>(32);

    // Kick off the handshake (initialize).
    if let Some(codex) = driver.as_any_mut().downcast_mut::<CodexDriver>() {
        let _ = stdin_tx.send(codex.build_handshake()).await;
    }

    let driver = std::sync::Arc::new(Mutex::new(driver));

    // Pump stdin
    tokio::spawn(async move {
        let mut stdin = stdin;
        while let Some(msg) = stdin_rx.recv().await {
            let line = if msg.ends_with('\n') { msg } else { msg + "\n" };
            if stdin.write_all(line.as_bytes()).await.is_err() {
                break;
            }
        }
    });

    // read loop with a sentinel run_id (real events carry per-thread run_id via
    // DriverOutput.run_id). On exit, drop the handle so the next use re-spawns.
    let app2 = app.clone();
    let driver_for_loop = driver.clone();
    let stdin_tx_for_loop = stdin_tx.clone();
    let (kill_tx, kill_rx) = tokio::sync::oneshot::channel::<()>();

    {
        let mgr_state = app.state::<AgentManagerState>();
        let mut mgr = mgr_state.0.lock().await;
        mgr.codex = Some(CodexHandle {
            stdin_tx,
            driver,
            run_ids: std::collections::HashSet::new(),
            kill_tx,
        });
    }

    tokio::spawn(async move {
        tokio::select! {
            _ = read_loop(app2.clone(), "codex-persistent".to_string(), stdout, driver_for_loop, None, stdin_tx_for_loop) => {}
            _ = kill_rx => { child.kill().await.ok(); }
        }
        // Process ended (crash or shutdown): clear so it can be re-spawned.
        let mgr_state = app2.state::<AgentManagerState>();
        mgr_state.0.lock().await.codex = None;
    });

    wait_codex_ready(app).await
}

/// Poll until the persistent Codex driver finishes its handshake (Ready).
async fn wait_codex_ready(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<AgentManagerState>();
    for _ in 0..100 {
        let ready = {
            let mgr = state.0.lock().await;
            match &mgr.codex {
                Some(c) => {
                    let mut d = c.driver.lock().await;
                    d.as_any_mut()
                        .downcast_mut::<CodexDriver>()
                        .map(|cd| cd.is_ready())
                        .unwrap_or(false)
                }
                None => return Err("Codex process exited during startup".into()),
            }
        };
        if ready {
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    Err("Codex handshake timed out".into())
}

/// Ensure the persistent ACP runtime for `profile` exists and is initialized.
/// Idempotent and serialized so concurrent cold-start callers share one process.
async fn ensure_acp_runtime(
    app: &AppHandle,
    profile: crate::acp::AcpAgentProfile,
) -> Result<std::sync::Arc<crate::acp::AcpRuntime>, String> {
    let agent_key = profile.id;
    let startup_lock = {
        let state = app.state::<AgentManagerState>();
        let mut mgr = state.0.lock().await;
        mgr.acp_starting
            .entry(agent_key.to_string())
            .or_insert_with(|| std::sync::Arc::new(Mutex::new(())))
            .clone()
    };
    let _startup_guard = startup_lock.lock().await;

    {
        let state = app.state::<AgentManagerState>();
        let mgr = state.0.lock().await;
        if let Some(rt) = mgr.acp_runtimes.get(agent_key) {
            if rt.is_alive() {
                return Ok(rt.clone());
            }
        }
    }

    let shell_env = wait_shell_env(app).await;
    let rt = crate::acp::AcpRuntime::spawn(app.clone(), profile, shell_env).await?;
    {
        let state = app.state::<AgentManagerState>();
        let mut mgr = state.0.lock().await;
        mgr.acp_runtimes.insert(agent_key.to_string(), rt.clone());
    }
    Ok(rt)
}

#[derive(Deserialize)]
pub struct StartAgentParams {
    pub prompt: String,
    pub folder_path: String,
    pub agent_type: String,
    pub resume_session_id: Option<String>,
    pub permission_mode: Option<String>,
    // Client-supplied run id. The frontend generates it and registers its event
    // listener *before* invoking, so the persistent Codex process can't emit
    // session_ready before runOwner is set (a race that dropped the event).
    pub run_id: Option<String>,
}

#[derive(Serialize)]
pub struct RunSummary {
    pub run_id: String,
    pub agent_type: String,
    pub folder_path: String,
    pub session_id: Option<String>,
}

#[tauri::command]
pub async fn start_agent_session(
    app: AppHandle,
    params: StartAgentParams,
) -> Result<String, String> {
    // ── Native ACP CLIs: reuse the per-agent persistent ACP runtime ──
    if let Some(profile) = crate::acp::acp_profile(&params.agent_type) {
        let run_id = params
            .run_id
            .clone()
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        {
            let state = app.state::<AgentManagerState>();
            let mut mgr = state.0.lock().await;
            mgr.starting_acp_runs.insert(run_id.clone(), false);
        }
        let rt = match ensure_acp_runtime(&app, profile).await {
            Ok(rt) => rt,
            Err(e) => {
                let state = app.state::<AgentManagerState>();
                state.0.lock().await.starting_acp_runs.remove(&run_id);
                return Err(e);
            }
        };
        // Register in `rt` before clearing `starting_acp_runs` so Stop/`kill_run`
        // cannot miss the run during the handoff window.
        rt.begin_starting(&run_id, false).await;
        let cancelled_during_spawn = {
            let state = app.state::<AgentManagerState>();
            let mut mgr = state.0.lock().await;
            mgr.starting_acp_runs.remove(&run_id).unwrap_or(false)
        };
        if cancelled_during_spawn {
            rt.begin_starting(&run_id, true).await;
        }
        rt.start_session(
            app.clone(),
            run_id.clone(),
            params.folder_path,
            params.resume_session_id,
            params.permission_mode,
            params.prompt,
        )
        .await?;
        return Ok(run_id);
    }

    // ── Codex: reuse the persistent process (start/resume a thread on it) ──
    if params.agent_type == "codex" {
        ensure_codex_process(&app).await?;
        let run_id = params
            .run_id
            .clone()
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let state = app.state::<AgentManagerState>();
        let (stdin_tx, msgs) = {
            let mut mgr = state.0.lock().await;
            let handle = mgr.codex.as_mut().ok_or("Codex process not available")?;
            handle.run_ids.insert(run_id.clone());
            let stdin_tx = handle.stdin_tx.clone();
            let mut d = handle.driver.lock().await;
            let codex = d.as_any_mut().downcast_mut::<CodexDriver>()
                .ok_or("Codex driver missing")?;
            let mut msgs: Vec<String> = vec![];
            // Interrupt any in-flight turn before switching threads.
            if let Some(interrupt) = codex.build_interrupt() {
                msgs.push(interrupt);
            }
            // Unsubscribe the thread we're leaving so codex can unload it
            // (no-op when starting fresh or resuming the same thread).
            if let Some(unsub) = codex.build_unsubscribe_active(params.resume_session_id.as_deref()) {
                msgs.push(unsub);
            }
            let start = codex
                .start_thread(
                    &run_id,
                    &params.folder_path,
                    params.resume_session_id.as_deref(),
                    params.permission_mode.clone(),
                    &params.prompt,
                )
                .ok_or("Codex not ready")?;
            msgs.push(start);
            (stdin_tx, msgs)
        };
        for m in msgs {
            stdin_tx.send(m).await.map_err(|e| e.to_string())?;
        }
        return Ok(run_id);
    }

    // ── Claude Code (and other per-run agents): spawn a dedicated process ──
    // If MCP is already running, inject its config; otherwise start without MCP
    let mcp_config_path: Option<PathBuf> = async {
        // Verify MCP server is actually listening before passing config
        tokio::net::TcpStream::connect(format!("127.0.0.1:{MCP_SERVER_PORT}"))
            .await.ok()?;
        let token = {
            let mcp_state = app.state::<McpServerState>();
            let guard = mcp_state.0.lock().await;
            guard.as_ref()?.token.clone()
        };
        let data_dir = app.path().app_data_dir().ok()?;
        let run_dir = data_dir.join("agent-runs").join(uuid::Uuid::new_v4().to_string());
        tokio::fs::create_dir_all(&run_dir).await.ok()?;
        let path = run_dir.join("mcp.json");
        let mcp_json = serde_json::json!({
            "mcpServers": {
                "mermaid-code-mcp": {
                    "type": "http",
                    "url": format!("http://127.0.0.1:{MCP_SERVER_PORT}/mcp"),
                    "headers": { "Authorization": format!("Bearer {token}") }
                }
            }
        });
        tokio::fs::write(&path, serde_json::to_string_pretty(&mcp_json).unwrap()).await.ok()?;
        Some(path)
    }.await;

    let run_id = params
        .run_id
        .clone()
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());

    // Build the driver — a single shared instance used by both the read loop
    // (parse_line) and the command handlers (build_* methods), so protocol
    // state (Codex thread/turn ids, approval-id map) stays consistent.
    let agent_type = params.agent_type.as_str();
    let driver: Box<dyn AgentDriver> = make_driver(agent_type)
        .ok_or_else(|| format!("Unknown agent type: {}", params.agent_type))?;
    let driver = std::sync::Arc::new(Mutex::new(driver));

    let shell_env = wait_shell_env(&app).await;

    let config = SessionConfig {
        prompt: params.prompt,
        mcp_config_path: mcp_config_path.clone(),
        resume_session_id: params.resume_session_id,
        shell_env,
        permission_mode: params.permission_mode,
    };

    // Spawn process
    let mut cmd = driver
        .lock()
        .await
        .spawn_command(&config)
        .ok_or_else(|| format!("Agent type '{}' uses HTTP mode, not yet implemented", params.agent_type))?;
    let mut child = cmd
        .current_dir(&params.folder_path)
        .stdout(std::process::Stdio::piped())
        .stdin(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("Failed to spawn agent: {e}"))?;

    let stdout = child.stdout.take().unwrap();
    let stdin = child.stdin.take().unwrap();

    // Channel for sending control messages to stdin
    let (stdin_tx, mut stdin_rx) = mpsc::channel::<String>(32);

    // Send initial prompt message
    if let Some(initial) = driver.lock().await.build_user_message(&config.prompt, config.resume_session_id.as_deref()) {
        let _ = stdin_tx.send(initial).await;
    }

    // Pump stdin_rx → process stdin
    tokio::spawn(async move {
        let mut stdin = stdin;
        while let Some(msg) = stdin_rx.recv().await {
            let line = if msg.ends_with('\n') { msg } else { msg + "\n" };
            if stdin.write_all(line.as_bytes()).await.is_err() {
                break;
            }
        }
    });

    // Spawn read loop; child is moved in to keep the process alive
    let rid = run_id.clone();
    let app2 = app.clone();
    let stdin_tx_for_loop = stdin_tx.clone();
    let driver_for_loop = driver.clone();
    let (kill_tx, kill_rx) = tokio::sync::oneshot::channel::<()>();

    // Register run
    {
        let mgr_state = app.state::<AgentManagerState>();
        let mut mgr = mgr_state.0.lock().await;
        mgr.runs.insert(run_id.clone(), AgentRun {
            run_id: run_id.clone(),
            agent_type: params.agent_type,
            folder_path: params.folder_path,
            session_id: None,
            stdin_tx,
            driver,
            kill_tx,
        });
    }
    let mcp_path_for_kill = mcp_config_path.clone();
    tokio::spawn(async move {
        tokio::select! {
            _ = read_loop(app2.clone(), rid.clone(), stdout, driver_for_loop, mcp_config_path, stdin_tx_for_loop) => {}
            _ = kill_rx => {
                child.kill().await.ok();
                let _ = app2.emit("agent-event", serde_json::json!({
                    "run_id": &rid,
                    "event": DriverEvent::Exit { is_error: false, cost_usd: None, error: None, is_final: true },
                }));
                if let Some(ref p) = mcp_path_for_kill {
                    let _ = tokio::fs::remove_file(p).await;
                }
            }
        }
        let mgr_state = app2.state::<AgentManagerState>();
        mgr_state.0.lock().await.runs.remove(&rid);
    });

    Ok(run_id)
}

async fn read_loop(
    app: AppHandle,
    run_id: String,
    stdout: tokio::process::ChildStdout,
    driver: std::sync::Arc<Mutex<Box<dyn AgentDriver>>>,
    mcp_config_path: Option<PathBuf>,
    stdin_tx: mpsc::Sender<String>,
) {
    let mut lines = BufReader::new(stdout).lines();
    let mut in_turn = false;
    let mut had_any_output = false;
    let mut exited_via_error = false; // true when we break due to an error exit event

    'outer: while let Ok(Some(line)) = lines.next_line().await {
        let line = line.trim().to_string();
        if line.is_empty() { continue; }

        let output = driver.lock().await.parse_line(&line);
        // Pump any protocol replies the driver needs to send back to the agent
        for msg in output.stdin_writes {
            let _ = stdin_tx.send(msg).await;
        }

        // The persistent Codex process routes events to the client run_id that
        // owns the active thread; other drivers use this loop's run_id.
        let emit_run_id = output.run_id.clone().unwrap_or_else(|| run_id.clone());

        for event in output.events {
            had_any_output = true;
            in_turn = true;

            // Store session_id when Claude Code reports it
            if let DriverEvent::SessionReady { ref session_id } = event {
                let mgr_state = app.state::<AgentManagerState>();
                let mut mgr = mgr_state.0.lock().await;
                if let Some(run) = mgr.runs.get_mut(&run_id) {
                    run.session_id = Some(session_id.clone());
                }
            }

            // Let the driver control is_final directly — Claude sets it on
            // error exits (process ending), Codex keeps it false on turn
            // failures (process stays alive for the next turn).
            let event = match event {
                DriverEvent::Exit { is_error, cost_usd, error, is_final } => {
                    in_turn = false;
                    DriverEvent::Exit { is_error, cost_usd, error, is_final }
                }
                other => other,
            };

            let should_break = matches!(&event, DriverEvent::Exit { is_final: true, .. });
            let _ = app.emit("agent-event", serde_json::json!({
                "run_id": &emit_run_id,
                "event": &event,
            }));
            if should_break {
                exited_via_error = true;
                break 'outer;
            }
        }
    }

    // EOF: only emit a final exit if we didn't already emit one via the error-exit path
    if !exited_via_error {
        if in_turn || !had_any_output {
            let _ = app.emit("agent-event", serde_json::json!({
                "run_id": &run_id,
                "event": DriverEvent::Exit {
                    is_error: true,
                    cost_usd: None,
                    error: Some("Process exited unexpectedly".to_string()),
                    is_final: true,
                },
            }));
        } else {
            // Process exited cleanly between turns (stdin closed / app shutting down)
            let _ = app.emit("agent-event", serde_json::json!({
                "run_id": &run_id,
                "event": DriverEvent::Exit { is_error: false, cost_usd: None, error: None, is_final: true },
            }));
        }
    }

    if let Some(ref p) = mcp_config_path {
        let _ = tokio::fs::remove_file(p).await;
    }
}

/// Shell-ephemeral / interactive-session variables that must not be injected
/// into spawned agent processes.
#[cfg(any(not(target_os = "windows"), test))]
const IGNORED_SHELL_ENV_KEYS: &[&str] = &[
    "_",
    "SHLVL",
    "PWD",
    "OLDPWD",
    "PS1",
    "PROMPT",
    "TERM_SESSION_ID",
    "SHELL_SESSION_ID",
];

#[cfg(any(not(target_os = "windows"), test))]
fn is_valid_shell_env_key(key: &str) -> bool {
    !key.is_empty()
        && !IGNORED_SHELL_ENV_KEYS.contains(&key)
        && !key.starts_with("BASH_FUNC_")
        && !key.contains('\0')
        && !key.contains('=')
}

/// Parses `awk 'BEGIN { for (k in ENVIRON) ... }'` output delimited by unique
/// start/end markers and record separator (immune to `.zshrc` stdout noise
/// and multiline values).
#[cfg(any(not(target_os = "windows"), test))]
fn parse_captured_shell_env(
    stdout: &str,
    start_marker: &str,
    end_marker: &str,
    record_sep: &str,
) -> Option<ShellEnv> {
    let start_idx = stdout.find(start_marker)?;
    let after_start = &stdout[start_idx + start_marker.len()..];
    let end_idx = after_start.find(end_marker)?;
    let payload = &after_start[..end_idx];

    let mut env = ShellEnv::new();
    for entry in payload.split(record_sep) {
        if entry.is_empty() {
            continue;
        }
        let Some((key, value)) = entry.split_once('=') else {
            continue;
        };
        if !is_valid_shell_env_key(key) {
            continue;
        }
        env.insert(key.to_string(), value.to_string());
    }
    if env.is_empty() {
        None
    } else {
        Some(env)
    }
}

/// Computes which captured shell variables to inject into a spawned CLI:
/// - `PATH` is always applied (overrides macOS `launchd`'s minimal PATH).
/// - All other variables are only applied when absent from the current process
///   environment, so explicit overrides passed when launching from a terminal
///   are preserved.
fn resolve_shell_env_overrides(
    shell_env: &ShellEnv,
    process_has: impl Fn(&str) -> bool,
) -> Vec<(String, String)> {
    let mut overrides = Vec::new();
    for (key, value) in shell_env {
        if key == "PATH" {
            if !value.is_empty() {
                overrides.push((key.clone(), value.clone()));
            }
            continue;
        }
        if !process_has(key) {
            overrides.push((key.clone(), value.clone()));
        }
    }
    overrides
}

/// Injects captured login-shell environment variables into a child CLI command.
pub(crate) fn apply_shell_env(cmd: &mut Command, shell_env: Option<&ShellEnv>) {
    let Some(env) = shell_env else {
        return;
    };
    for (k, v) in resolve_shell_env_overrides(env, |key| std::env::var_os(key).is_some()) {
        cmd.env(k, v);
    }
}

/// Capture environment variables from the user's login+interactive shell.
/// Called once at startup on non-Windows; result cached in AgentManager.
#[cfg(not(target_os = "windows"))]
pub async fn capture_shell_env() -> Option<ShellEnv> {
    let default_shell = if cfg!(target_os = "macos") { "/bin/zsh" } else { "/bin/sh" };
    let shell = std::env::var("SHELL").unwrap_or_else(|_| default_shell.to_string());
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let start_marker = format!("__MC_ENV_START_{nonce}__");
    let end_marker = format!("__MC_ENV_END_{nonce}__");
    let record_sep = format!("__MC_ENV_SEP_{nonce}__");
    let script = format!(
        "command printf '%s' '{start_marker}'; command awk 'BEGIN {{ for (k in ENVIRON) printf \"%s=%s{record_sep}\", k, ENVIRON[k] }}'; command printf '%s' '{end_marker}'"
    );
    // `-l -i` = login + interactive, loads .zprofile + .zshrc (or bash/fish equivalents)
    let out = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        tokio::process::Command::new(&shell)
            .args(["-l", "-i", "-c", &script])
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .env("PS1", "")
            .env("PROMPT", "")
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    if !out.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    parse_captured_shell_env(&stdout, &start_marker, &end_marker, &record_sep)
}

fn sanitize_path(folder_path: &str) -> String {
    folder_path
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '-' })
        .collect()
}

// ── Codex session helpers ──────────────────────────────────────────────────────
// Codex sessions come from the persistent app-server: thread/list for the folder
// listing, thread/read for history, both returning a uniform ThreadItem stream.

/// A Codex tool item failed if its lifecycle status is `failed` or `declined`.
/// `interrupted` and a completed command with a nonzero exit are not errors —
/// Codex still marks those `completed`, and nonzero exits are often normal
/// (grep no-match, test, diff).
fn codex_item_is_error(item: &serde_json::Value) -> bool {
    matches!(item["status"].as_str(), Some("failed") | Some("declined"))
}

/// Map the `turns[].items[]` array from a `thread/read` response into history
/// rows. Each ThreadItem carries its own result, so items translate in order.
fn codex_history_from_turns(turns: &serde_json::Value) -> Vec<HistoryMessage> {
    let mut messages: Vec<HistoryMessage> = vec![];
    let Some(turns) = turns.as_array() else { return messages };
    for turn in turns {
        let Some(items) = turn["items"].as_array() else { continue };
        for item in items {
            let id = item["id"].as_str().unwrap_or("").to_string();
            match item["type"].as_str() {
                Some("userMessage") => {
                    // content is an array of input blocks; keep the text parts.
                    let text = item["content"].as_array()
                        .map(|blocks| blocks.iter()
                            .filter_map(|b| b["text"].as_str())
                            .collect::<Vec<_>>()
                            .join(""))
                        .unwrap_or_default();
                    let text = text.trim();
                    if !text.is_empty() && !is_injected_content(text) {
                        messages.push(HistoryMessage { role: "user".into(), text: text.to_string(), ..Default::default() });
                    }
                }
                Some("agentMessage") => {
                    let text = item["text"].as_str().unwrap_or("").trim().to_string();
                    if !text.is_empty() {
                        messages.push(HistoryMessage { role: "assistant".into(), text, ..Default::default() });
                    }
                }
                Some("reasoning") => {
                    // Only the plaintext `summary` is displayable; `content` is
                    // encrypted and stays empty unless the session enabled
                    // reasoning summaries (model_reasoning_summary). Skip when blank.
                    let summary = item["summary"].as_array()
                        .map(|parts| parts.iter()
                            .filter_map(|s| s.as_str())
                            .map(|s| s.trim())
                            .filter(|s| !s.is_empty())
                            .collect::<Vec<_>>()
                            .join("\n"))
                        .unwrap_or_default();
                    if !summary.is_empty() {
                        messages.push(HistoryMessage { role: "assistant".into(), thinking: Some(summary), ..Default::default() });
                    }
                }
                Some("mcpToolCall") => {
                    // mcp__<server>__<tool> so the frontend prettifies it the same
                    // way it does Claude's MCP calls.
                    let name = format!(
                        "mcp__{}__{}",
                        item["server"].as_str().unwrap_or("mcp"),
                        item["tool"].as_str().unwrap_or("tool")
                    );
                    let input = serde_json::to_string_pretty(&item["arguments"]).unwrap_or_default();
                    messages.push(HistoryMessage { role: "tool_use".into(), text: input, tool_name: Some(name), tool_use_id: Some(id.clone()), ..Default::default() });
                    // success → result.content[].text; failure → error.message/error.
                    let output = item["result"]["content"][0]["text"].as_str()
                        .map(|s| s.to_string())
                        .or_else(|| item["error"]["message"].as_str().map(|s| s.to_string()))
                        .or_else(|| item["error"].as_str().map(|s| s.to_string()))
                        .unwrap_or_default();
                    messages.push(HistoryMessage { role: "tool_result".into(), text: output, tool_use_id: Some(id), is_error: codex_item_is_error(item), ..Default::default() });
                }
                Some("commandExecution") => {
                    let command = item["command"].as_str().unwrap_or("");
                    let input = serde_json::json!({ "command": command }).to_string();
                    messages.push(HistoryMessage { role: "tool_use".into(), text: input, tool_name: Some("commandExecution".into()), tool_use_id: Some(id.clone()), ..Default::default() });
                    // aggregatedOutput is null for read-only commands.
                    let output = item["aggregatedOutput"].as_str().unwrap_or("").to_string();
                    messages.push(HistoryMessage { role: "tool_result".into(), text: output, tool_use_id: Some(id), is_error: codex_item_is_error(item), ..Default::default() });
                }
                Some("fileChange") => {
                    let change = &item["changes"][0];
                    let path = change["path"].as_str().unwrap_or("");
                    // add | delete | update; update also covers renames (move_path).
                    let kind = match change["kind"]["type"].as_str() {
                        Some("add") => "add",
                        Some("delete") => "delete",
                        _ => "update",
                    };
                    let input = serde_json::json!({ "file_path": path }).to_string();
                    messages.push(HistoryMessage { role: "tool_use".into(), text: input, tool_name: Some(format!("fileChange/{kind}")), tool_use_id: Some(id.clone()), ..Default::default() });
                    messages.push(HistoryMessage { role: "tool_result".into(), text: "File updated".into(), tool_use_id: Some(id), is_error: codex_item_is_error(item), ..Default::default() });
                }
                Some("collabAgentToolCall") => {
                    // Only the two operations that carry a task prompt are shown;
                    // lifecycle ops (wait/closeAgent/listAgents/…) are skipped as
                    // noise. The agent's task_name isn't on this item — it moved to
                    // the spawned thread's metadata — so the prompt is the label.
                    let tool = item["tool"].as_str().unwrap_or("");
                    if !matches!(tool, "spawnAgent" | "followupTask") { continue; }
                    let prompt = item["prompt"].as_str().unwrap_or("");
                    let input = serde_json::json!({ "prompt": prompt }).to_string();
                    messages.push(HistoryMessage { role: "tool_use".into(), text: input, tool_name: Some("collabAgentToolCall".into()), tool_use_id: Some(id.clone()), ..Default::default() });
                    // A spawn has no stdout; surface the final status as the result.
                    let status = match item["status"].as_str().unwrap_or("") {
                        "completed" => "Completed",
                        "failed" => "Failed",
                        "interrupted" => "Interrupted",
                        _ => "In progress",
                    };
                    messages.push(HistoryMessage { role: "tool_result".into(), text: status.into(), tool_use_id: Some(id), is_error: codex_item_is_error(item), ..Default::default() });
                }
                _ => {}
            }
        }
    }
    messages
}

fn validate_session_id(session_id: &str) -> Result<(), String> {
    // Session IDs must be UUIDs — reject anything that could cause path traversal
    if session_id.chars().all(|c| c.is_ascii_hexdigit() || c == '-') && !session_id.is_empty() {
        Ok(())
    } else {
        Err(format!("Invalid session_id: {session_id}"))
    }
}

#[derive(Serialize)]
pub struct SessionInfo {
    pub session_id: String,
    pub first_prompt: Option<String>,
}

#[tauri::command]
pub async fn list_folder_sessions(
    app: AppHandle,
    agent_type: String,
    folder_path: String,
) -> Result<Vec<SessionInfo>, String> {
    match agent_type.as_str() {
        "claude-code" => {
            let home = app.path().home_dir().map_err(|e| e.to_string())?;
            let key = sanitize_path(&folder_path);
            let dir = home.join(".claude").join("projects").join(key);
            let mut entries = match tokio::fs::read_dir(&dir).await {
                Ok(e) => e,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
                Err(e) => return Err(e.to_string()),
            };
            let mut sessions: Vec<(std::time::SystemTime, SessionInfo)> = vec![];
            while let Some(entry) = entries.next_entry().await.map_err(|e| e.to_string())? {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if let Some(id) = name.strip_suffix(".jsonl") {
                    let meta = entry.metadata().await;
                    if meta.as_ref().map(|m| m.is_file()).unwrap_or(false) {
                        let mtime = meta.ok()
                            .and_then(|m| m.modified().ok())
                            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                        let first_prompt = read_first_prompt(&entry.path()).await;
                        sessions.push((mtime, SessionInfo {
                            session_id: id.to_string(),
                            first_prompt,
                        }));
                    }
                }
            }
            // Most recently modified first
            sessions.sort_by(|a, b| b.0.cmp(&a.0));
            Ok(sessions.into_iter().map(|(_, s)| s).collect())
        }
        "codex" => {
            // Query the persistent process via thread/list (cwd-filtered, state-DB
            // backed). Falls back to an empty list if the process isn't ready.
            ensure_codex_process(&app).await?;
            let state = app.state::<AgentManagerState>();
            let (rx, req, tx) = {
                let mut mgr = state.0.lock().await;
                let handle = mgr.codex.as_mut().ok_or("Codex process not available")?;
                let stdin_tx = handle.stdin_tx.clone();
                let mut d = handle.driver.lock().await;
                let codex = d.as_any_mut().downcast_mut::<CodexDriver>().ok_or("Codex driver missing")?;
                let (id, rx) = codex.register_rpc();
                let req = serde_json::json!({
                    "id": id,
                    "method": "thread/list",
                    // sortKey=updated_at (desc is the default) puts the most
                    // recently active session on top, matching the Claude branch
                    // which sorts by rollout file mtime.
                    "params": {
                        "cwd": folder_path,
                        "sourceKinds": ["cli", "vscode", "appServer"],
                        "sortKey": "updated_at"
                    }
                }).to_string();
                (rx, req, stdin_tx)
            };
            tx.send(req).await.map_err(|e| e.to_string())?;
            let result = tokio::time::timeout(std::time::Duration::from_secs(10), rx)
                .await
                .map_err(|_| "thread/list timed out".to_string())?
                .map_err(|_| "thread/list channel closed".to_string())?;
            if result.is_null() {
                return Err("Codex thread/list failed".into());
            }
            let data = result["data"]
                .as_array()
                .ok_or_else(|| "Codex thread/list returned malformed response".to_string())?;
            let mut sessions = vec![];
            for t in data {
                let Some(id) = t["id"].as_str() else { continue };
                // Prefer the explicit thread name (set via thread/name/set);
                // fall back to the auto first-message preview.
                let label = t["name"].as_str()
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .or_else(|| t["preview"].as_str().map(|s| s.trim()).filter(|s| !s.is_empty()))
                    .map(|s| s.to_string());
                sessions.push(SessionInfo { session_id: id.to_string(), first_prompt: label });
            }
            Ok(sessions)
        }
        other => {
            if let Some(profile) = crate::acp::acp_profile(other) {
                let rt = ensure_acp_runtime(&app, profile).await?;
                rt.list_folder_sessions(&folder_path).await
            } else {
                Err(format!("Agent type '{agent_type}' does not support session listing"))
            }
        }
    }
}

fn is_injected_content(text: &str) -> bool {
    // Skip IDE context injections, task notifications, etc. — all start with a lowercase XML tag
    let t = text.trim_start();
    if t.starts_with('<') {
        let tag_end = t[1..].find(|c: char| !c.is_alphanumeric() && c != '-' && c != '_');
        if let Some(end) = tag_end {
            let tag = &t[1..end + 1];
            return !tag.is_empty() && tag.chars().next().map(|c| c.is_lowercase()).unwrap_or(false);
        }
    }
    false
}

fn extract_session_name(content: &serde_json::Value) -> Option<String> {
    if let Some(s) = content.as_str() {
        let t = s.trim().to_string();
        if !t.is_empty() && !is_injected_content(&t) {
            return Some(parse_command_display_text(&t).unwrap_or(t));
        }
        return None;
    }
    if let Some(arr) = content.as_array() {
        for block in arr {
            if block["type"].as_str() != Some("text") { continue; }
            let t = block["text"].as_str().unwrap_or("").trim();
            if t.is_empty() || is_injected_content(t) { continue; }
            let t = t.to_string();
            return Some(parse_command_display_text(&t).unwrap_or(t));
        }
    }
    None
}

fn extract_text(content: &serde_json::Value) -> Option<String> {
    const SYNTHETIC_PREFIXES: &[&str] = &[
        "<ide_opened_file>",
        "<ide_selection>",
        "<local-command-stdout>",
        "<local-command-stderr>",
        "<local-command-caveat>",
        "<task-notification>",
        "<ide-context>",
        "<user-prompt-submit-hook>",
        "<system-reminder>",
        "This session is being continued from a previous conversation that ran out of context. The summary below covers the earlier portion of the conversation.",
    ];
    let is_synthetic = |t: &str| SYNTHETIC_PREFIXES.iter().any(|p| t.starts_with(p));

    let text = if let Some(s) = content.as_str() {
        let t = s.trim().to_string();
        if is_synthetic(&t) { return None; }
        t
    } else if let Some(arr) = content.as_array() {
        arr.iter()
            .filter(|b| b["type"].as_str() == Some("text"))
            .filter_map(|b| b["text"].as_str())
            .map(|t| t.trim())
            .filter(|t| !t.is_empty() && !is_synthetic(t))
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        return None;
    };
    if text.is_empty() { None } else { Some(parse_command_display_text(&text).unwrap_or(text)) }
}

/// If `text` is purely Claude Code slash-command metadata XML
/// (e.g. `<command-name>mcp</command-name><command-args>...</command-args>`),
/// return the human-readable label (e.g. `/mcp`).  Returns None when the text
/// is NOT command metadata and should be used as-is.
fn parse_command_display_text(text: &str) -> Option<String> {
    let trimmed = text.trim();
    // Must contain a <command-name> tag
    if !trimmed.contains("<command-name>") { return None; }
    // Extract command-name
    let name = extract_xml_tag(trimmed, "command-name")?;
    let args = extract_xml_tag(trimmed, "command-args").unwrap_or_default();
    let skill_format = extract_xml_tag(trimmed, "skill-format").as_deref() == Some("true");
    let command_message = extract_xml_tag(trimmed, "command-message");
    if skill_format {
        return Some(format!("Skill({})", command_message.as_deref().unwrap_or(&name)));
    }
    let normalized = if name.starts_with('/') { name.clone() } else { format!("/{name}") };
    let args = args.trim().to_string();
    if args.is_empty() { Some(normalized) } else { Some(format!("{normalized} {args}")) }
}

fn extract_xml_tag(text: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = text.find(&open)? + open.len();
    let end = text[start..].find(&close)? + start;
    let value = text[start..end].trim().to_string();
    if value.is_empty() { None } else { Some(value) }
}

async fn read_first_prompt(path: &std::path::Path) -> Option<String> {
    use tokio::io::{AsyncBufReadExt, BufReader};

    let file = tokio::fs::File::open(path).await.ok()?;
    let mut lines = BufReader::new(file).lines();
    let mut ai_title: Option<String> = None;
    let mut first_prompt: Option<String> = None;
    let mut last_prompt_fallback: Option<String> = None;
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(val) = serde_json::from_str::<serde_json::Value>(&line) else { continue };
        match val["type"].as_str() {
            Some("ai-title") => {
                if let Some(t) = val["aiTitle"].as_str() {
                    let t = t.trim().to_string();
                    if !t.is_empty() { ai_title = Some(t); }
                }
            }
            Some("last-prompt") => {
                if first_prompt.is_none() && last_prompt_fallback.is_none() {
                    if let Some(t) = val["lastPrompt"].as_str() {
                        let t = t.trim().to_string();
                        if !t.is_empty() {
                            last_prompt_fallback = Some(parse_command_display_text(&t).unwrap_or(t));
                        }
                    }
                }
            }
            Some("user") if first_prompt.is_none()
                && val["message"]["role"].as_str() == Some("user")
                && val["origin"]["kind"].as_str() != Some("task-notification") =>
            {
                let content = &val["message"]["content"];
                if let Some(arr) = content.as_array() {
                    if arr.iter().any(|b| b["type"].as_str() == Some("tool_result")) { continue; }
                }
                if let Some(text) = extract_session_name(content) {
                    first_prompt = Some(text);
                }
            }
            _ => {}
        }
    }
    ai_title.or(first_prompt).or(last_prompt_fallback)
}

fn extract_selected_code(content: &serde_json::Value) -> Vec<SelectedCode> {
    fn parse_one(text: &str) -> Vec<SelectedCode> {
        let mut result = vec![];
        let mut search = text;
        while let Some(start) = search.find("<ide_selection>") {
            let rest = &search[start + "<ide_selection>".len()..];
            if let Some(end) = rest.find("</ide_selection>") {
                let inner = rest[..end].trim();
                // Format: "The user selected the lines {s} to {e} from {path}:\n{symbol}\n\n..."
                if let Some(rest) = inner.strip_prefix("The user selected the lines ") {
                    if let Some(from_pos) = rest.find(" from ") {
                        let range = &rest[..from_pos];
                        let after_from = &rest[from_pos + " from ".len()..];
                        // path ends at first '\n', symbol is the next line
                        let (file, symbol) = if let Some(nl) = after_from.find('\n') {
                            let file = after_from[..nl].trim_end_matches(':').trim().to_string();
                            let sym = after_from[nl + 1..].lines().next().unwrap_or("").trim().to_string();
                            let sym = if sym.is_empty() { None } else { Some(sym) };
                            (file, sym)
                        } else {
                            (after_from.trim_end_matches(':').trim().to_string(), None)
                        };
                        let (start_line, end_line) = if let Some(mid) = range.find(" to ") {
                            let s = range[..mid].trim().parse::<u32>().unwrap_or(0);
                            let e = range[mid + " to ".len()..].trim().parse::<u32>().unwrap_or(0);
                            (s, e)
                        } else { (0, 0) };
                        if !file.is_empty() {
                            result.push(SelectedCode { file, start_line, end_line, symbol });
                        }
                    }
                }
                search = &rest[end + "</ide_selection>".len()..];
            } else { break; }
        }
        result
    }

    if let Some(s) = content.as_str() {
        return parse_one(s.trim());
    }
    if let Some(arr) = content.as_array() {
        return arr.iter()
            .filter_map(|b| {
                if b["type"].as_str() != Some("text") { return None; }
                let t = b["text"].as_str()?.trim();
                if t.contains("<ide_selection>") { Some(parse_one(t)) } else { None }
            })
            .flatten()
            .collect();
    }
    vec![]
}

fn extract_opened_files(content: &serde_json::Value) -> Vec<String> {
    let re = |text: &str| -> Vec<String> {
        let mut files = vec![];
        let mut search = text;
        while let Some(start) = search.find("<ide_opened_file>") {
            let rest = &search[start + "<ide_opened_file>".len()..];
            if let Some(end) = rest.find("</ide_opened_file>") {
                let inner = &rest[..end];
                // "The user opened the file {path} in the IDE. This may or may not be related to the current task."
                if let Some(path_start) = inner.find("The user opened the file ") {
                    let after = &inner[path_start + "The user opened the file ".len()..];
                    // Path ends at " in the IDE"
                    let path = if let Some(end) = after.find(" in the IDE") {
                        after[..end].trim().to_string()
                    } else {
                        after.trim().to_string()
                    };
                    if !path.is_empty() { files.push(path); }
                }
                search = &rest[end + "</ide_opened_file>".len()..];
            } else {
                break;
            }
        }
        files
    };

    if let Some(s) = content.as_str() { return re(s); }
    if let Some(arr) = content.as_array() {
        return arr.iter()
            .filter(|b| b["type"].as_str() == Some("text"))
            .filter_map(|b| b["text"].as_str())
            .flat_map(|t| re(t))
            .collect();
    }
    vec![]
}

#[derive(Serialize)]
pub struct SelectedCode {
    pub file: String,
    pub start_line: u32,
    pub end_line: u32,
    pub symbol: Option<String>,
}

#[derive(Serialize, Default)]
pub struct HistoryMessage {
    pub role: String,
    pub text: String,
    pub thinking: Option<String>,
    pub tool_name: Option<String>,
    pub tool_use_id: Option<String>,
    pub opened_files: Vec<String>,
    pub selected_code: Vec<SelectedCode>,
    pub is_error: bool,
}

#[tauri::command]
pub async fn load_session_history(
    app: AppHandle,
    agent_type: String,
    folder_path: String,
    session_id: String,
) -> Result<Vec<HistoryMessage>, String> {
    match agent_type.as_str() {
        "claude-code" => {
            validate_session_id(&session_id)?;
            let home = app.path().home_dir().map_err(|e| e.to_string())?;
            let key = sanitize_path(&folder_path);
            let path = home
                .join(".claude")
                .join("projects")
                .join(key)
                .join(format!("{session_id}.jsonl"));

            use tokio::io::{AsyncBufReadExt, BufReader};
            let file = tokio::fs::File::open(&path).await.map_err(|e| e.to_string())?;
            let mut lines = BufReader::new(file).lines();
            let mut messages: Vec<HistoryMessage> = vec![];

            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(val) = serde_json::from_str::<serde_json::Value>(&line) else {
                    continue;
                };
                match val["type"].as_str() {
                    Some("user") => {
                        if val["message"]["role"].as_str() != Some("user") { continue; }
                        // Skip task-notification injections
                        if val["origin"]["kind"].as_str() == Some("task-notification") { continue; }
                        let content = &val["message"]["content"];
                        // Extract tool_result messages as separate history entries
                        if let Some(arr) = content.as_array() {
                            if arr.iter().any(|b| b["type"].as_str() == Some("tool_result")) {
                                for block in arr {
                                    if block["type"].as_str() != Some("tool_result") { continue; }
                                    let text = match &block["content"] {
                                        v if v.is_array() => v.as_array().unwrap()
                                            .iter()
                                            .filter_map(|b| b["text"].as_str())
                                            .collect::<Vec<_>>()
                                            .join("\n"),
                                        v if v.is_string() => v.as_str().unwrap_or("").to_string(),
                                        _ => continue,
                                    };
                                    messages.push(HistoryMessage {
                                        role: "tool_result".into(),
                                        text,
                                        tool_use_id: block["tool_use_id"].as_str().map(|s| s.to_string()),
                                        is_error: block["is_error"].as_bool().unwrap_or(false),
                                        ..Default::default()
                                    });
                                }
                                continue;
                            }
                        }
                        // Skip isMeta entries (harness-injected metadata)
                        if val["isMeta"].as_bool() == Some(true) { continue; }
                        let text = extract_text(content).unwrap_or_default();
                        let opened_files = extract_opened_files(content);
                        let selected_code = extract_selected_code(content);
                        if !text.is_empty() || !opened_files.is_empty() || !selected_code.is_empty() {
                            messages.push(HistoryMessage {
                                role: "user".into(),
                                text,
                                opened_files,
                                selected_code,
                                ..Default::default()
                            });
                        }
                    }
                    Some("assistant") => {
                        let mut parts = vec![];
                        let mut thinking: Option<String> = None;
                        if let Some(arr) = val["message"]["content"].as_array() {
                            for block in arr {
                                match block["type"].as_str() {
                                    Some("text") => {
                                        if let Some(t) = block["text"].as_str() {
                                            let t = t.trim();
                                            if !t.is_empty() { parts.push(t.to_string()); }
                                        }
                                    }
                                    Some("thinking") if thinking.is_none() => {
                                        if let Some(t) = block["thinking"].as_str() {
                                            let t = t.trim();
                                            if !t.is_empty() { thinking = Some(t.to_string()); }
                                        }
                                    }
                                    Some("tool_use") => {
                                        // Flush any accumulated text/thinking first
                                        if !parts.is_empty() || thinking.is_some() {
                                            messages.push(HistoryMessage {
                                                role: "assistant".into(),
                                                text: parts.join("\n"),
                                                thinking: thinking.take(),
                                                ..Default::default()
                                            });
                                            parts.clear();
                                        }
                                        let tool_name = block["name"].as_str().unwrap_or("").to_string();
                                        let tool_use_id = block["id"].as_str().map(|s| s.to_string());
                                        let input_text = serde_json::to_string_pretty(&block["input"])
                                            .unwrap_or_default();
                                        messages.push(HistoryMessage {
                                            role: "tool_use".into(),
                                            text: input_text,
                                            tool_name: Some(tool_name),
                                            tool_use_id,
                                            ..Default::default()
                                        });
                                    }
                                    _ => {}
                                }
                            }
                        }
                        if !parts.is_empty() || thinking.is_some() {
                            messages.push(HistoryMessage {
                                role: "assistant".into(),
                                text: parts.join("\n"),
                                thinking,
                                ..Default::default()
                            });
                        }
                    }
                    _ => {}
                }
            }
            Ok(messages)
        }
        "codex" => {
            validate_session_id(&session_id)?;
            // Read history via the persistent app-server; thread/read with
            // includeTurns returns the full turn/item stream in one response.
            ensure_codex_process(&app).await?;
            let state = app.state::<AgentManagerState>();
            let (rx, req, tx) = {
                let mut mgr = state.0.lock().await;
                let handle = mgr.codex.as_mut().ok_or("Codex process not available")?;
                let stdin_tx = handle.stdin_tx.clone();
                let mut d = handle.driver.lock().await;
                let codex = d.as_any_mut().downcast_mut::<CodexDriver>().ok_or("Codex driver missing")?;
                let (id, rx) = codex.register_rpc();
                let req = serde_json::json!({
                    "id": id,
                    "method": "thread/read",
                    "params": { "threadId": session_id, "includeTurns": true }
                }).to_string();
                (rx, req, stdin_tx)
            };
            tx.send(req).await.map_err(|e| e.to_string())?;
            let result = tokio::time::timeout(std::time::Duration::from_secs(20), rx)
                .await
                .map_err(|_| "thread/read timed out".to_string())?
                .map_err(|_| "thread/read channel closed".to_string())?;
            // An error response resolves the waiter with Null; treat a missing
            // thread as an empty history rather than an error.
            Ok(codex_history_from_turns(&result["thread"]["turns"]))
        }
        other => {
            if let Some(profile) = crate::acp::acp_profile(other) {
                validate_session_id(&session_id)?;
                let rt = ensure_acp_runtime(&app, profile).await?;
                rt.load_session_history(&folder_path, &session_id).await
            } else {
                Err(format!("Agent type '{agent_type}' does not support session history"))
            }
        }
    }
}

/// Warm up a persistent agent process when selected (Codex or any native ACP CLI).
#[tauri::command]
pub async fn ensure_agent_ready(app: AppHandle, agent_type: String) -> Result<(), String> {
    if agent_type == "codex" {
        ensure_codex_process(&app).await?;
    } else if let Some(profile) = crate::acp::acp_profile(&agent_type) {
        let _ = ensure_acp_runtime(&app, profile).await?;
    }
    Ok(())
}

#[tauri::command]
pub async fn check_agent_cli(app: AppHandle, agent_type: String) -> bool {
    let cmd_name = match agent_type.as_str() {
        "claude-code" => "claude",
        "codex" => "codex",
        other => match crate::acp::acp_profile(other) {
            Some(profile) => profile.command,
            None => return false,
        },
    };
    #[cfg(target_os = "windows")]
    {
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        tokio::process::Command::new("where")
            .arg(cmd_name)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .await
            .map(|o| o.status.success())
            .unwrap_or(false)
    }
    #[cfg(not(target_os = "windows"))]
    {
        // Wait for capture_shell_env() to finish (runs async at startup).
        let shell_env = wait_shell_env(&app).await;
        let mut cmd = tokio::process::Command::new("which");
        cmd.arg(cmd_name);
        if let Some(path) = shell_env.as_ref().and_then(|e| e.get("PATH")) {
            cmd.env("PATH", path);
        }
        cmd.output().await.map(|o| o.status.success()).unwrap_or(false)
    }
}

#[tauri::command]
pub async fn delete_session(
    app: AppHandle,
    agent_type: String,
    folder_path: String,
    session_id: String,
) -> Result<(), String> {
    match agent_type.as_str() {
        "claude-code" => {
            validate_session_id(&session_id)?;
            let home = app.path().home_dir().map_err(|e| e.to_string())?;
            let key = sanitize_path(&folder_path);
            let path = home
                .join(".claude")
                .join("projects")
                .join(key)
                .join(format!("{session_id}.jsonl"));
            tokio::fs::remove_file(&path).await.map_err(|e| e.to_string())
        }
        "codex" => {
            validate_session_id(&session_id)?;
            // Archive via the persistent process — moves the rollout to
            // archived_sessions AND updates codex's state DB (so it stays
            // consistent with codex CLI's own archive listing).
            ensure_codex_process(&app).await?;
            let state = app.state::<AgentManagerState>();
            let (rx, req, tx) = {
                let mut mgr = state.0.lock().await;
                let handle = mgr.codex.as_mut().ok_or("Codex process not available")?;
                let stdin_tx = handle.stdin_tx.clone();
                let mut d = handle.driver.lock().await;
                let codex = d.as_any_mut().downcast_mut::<CodexDriver>().ok_or("Codex driver missing")?;
                let (id, rx) = codex.register_rpc();
                let req = serde_json::json!({
                    "id": id,
                    "method": "thread/archive",
                    "params": { "threadId": session_id }
                }).to_string();
                (rx, req, stdin_tx)
            };
            tx.send(req).await.map_err(|e| e.to_string())?;
            let result = tokio::time::timeout(std::time::Duration::from_secs(10), rx)
                .await
                .map_err(|_| "thread/archive timed out".to_string())?
                .map_err(|_| "thread/archive channel closed".to_string())?;
            if result.is_null() {
                return Err("Codex failed to archive the session".into());
            }
            Ok(())
        }
        _ => Err(format!("Agent type '{agent_type}' does not support session deletion")),
    }
}

#[tauri::command]
pub async fn list_agent_runs(app: AppHandle) -> Vec<RunSummary> {
    let state = app.state::<AgentManagerState>();
    let mgr = state.0.lock().await;
    mgr.runs.values().map(|r| RunSummary {
        run_id: r.run_id.clone(),
        agent_type: r.agent_type.clone(),
        folder_path: r.folder_path.clone(),
        session_id: r.session_id.clone(),
    }).collect()
}

#[tauri::command]
pub async fn send_agent_message(
    app: AppHandle,
    run_id: String,
    content: String,
) -> Result<(), String> {
    {
        let state = app.state::<AgentManagerState>();
        let mut mgr = state.0.lock().await;
        if let Some(cancelled) = mgr.starting_acp_runs.get_mut(&run_id) {
            if content == "\x03" {
                *cancelled = true;
                return Ok(());
            }
            return Err("Session is still starting".to_string());
        }
    }
    match resolve_run(&app, &run_id).await.ok_or("Run not found")? {
        ResolvedRun::Native { driver, stdin_tx, session_id } => {
            let line = {
                let mut d = driver.lock().await;
                if content == "\x03" {
                    d.build_interrupt().ok_or("Driver does not support interrupt")?
                } else {
                    d.build_user_message(&content, session_id.as_deref())
                        .ok_or("Driver does not support multi-turn messages")?
                }
            };
            stdin_tx.send(line).await.map_err(|e| e.to_string())
        }
        ResolvedRun::Acp(rt) => rt.send_message(app, &run_id, &content).await,
    }
}

#[tauri::command]
pub async fn kill_agent_run(app: AppHandle, run_id: String) -> Result<(), String> {
    let state = app.state::<AgentManagerState>();
    let acp_runtimes = {
        let mut mgr = state.0.lock().await;
        if mgr.runs.remove(&run_id).is_some() {
            // Dropping AgentRun drops stdin_tx → stdin pump exits → process stdin EOF → kill_on_drop fires
            return Ok(());
        }
        // Codex: a logical session on the shared process — don't kill the process,
        // just drop the run mapping and interrupt any in-flight turn.
        if let Some(codex) = mgr.codex.as_mut() {
            if codex.run_ids.remove(&run_id) {
                // Interrupt the in-flight turn and unsubscribe the thread so codex
                // can unload it (mirrors the switch path); then forget it locally.
                let msgs = {
                    let mut d = codex.driver.lock().await;
                    let mut msgs: Vec<String> = vec![];
                    if let Some(interrupt) = d.build_interrupt() {
                        msgs.push(interrupt);
                    }
                    if let Some(cx) = d.as_any_mut().downcast_mut::<CodexDriver>() {
                        if let Some(unsub) = cx.build_unsubscribe_active(None) {
                            msgs.push(unsub);
                        }
                        cx.clear_active();
                    }
                    msgs
                };
                for msg in msgs {
                    let _ = codex.stdin_tx.send(msg).await;
                }
                return Ok(());
            }
        }
        if let Some(cancelled) = mgr.starting_acp_runs.get_mut(&run_id) {
            *cancelled = true;
            return Ok(());
        }
        mgr.acp_runtimes.values().cloned().collect::<Vec<_>>()
    };
    for rt in acp_runtimes {
        if rt.kill_run(&run_id).await {
            return Ok(());
        }
    }
    Err("Run not found".into())
}

#[tauri::command]
pub async fn respond_agent_permission(
    app: AppHandle,
    run_id: String,
    request_id: String,
    approved: bool,
    tool_input: Option<Value>,
    deny_message: Option<String>,
) -> Result<(), String> {
    match resolve_run(&app, &run_id).await.ok_or("Run not found")? {
        ResolvedRun::Native { driver, stdin_tx, .. } => {
            let line = driver
                .lock()
                .await
                .build_permission_response(&request_id, approved, tool_input.as_ref(), deny_message.as_deref())
                .ok_or("Driver does not support permission responses")?;
            stdin_tx.send(line).await.map_err(|e| e.to_string())
        }
        ResolvedRun::Acp(rt) => rt.respond_permission(&run_id, &request_id, approved).await,
    }
}

#[tauri::command]
pub async fn set_agent_permission_mode(
    app: AppHandle,
    run_id: String,
    mode: String,
) -> Result<(), String> {
    match resolve_run(&app, &run_id).await.ok_or("Run not found")? {
        ResolvedRun::Native { driver, stdin_tx, .. } => {
            let line = driver
                .lock()
                .await
                .build_set_permission_mode(&mode)
                .ok_or("Driver does not support permission mode switching")?;
            stdin_tx.send(line).await.map_err(|e| e.to_string())
        }
        ResolvedRun::Acp(rt) => rt.set_permission_mode(&run_id, &mode).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_shell_env_ignoring_rc_noise_and_ephemeral_keys() {
        let start = "__START__";
        let end = "__END__";
        let sep = "__SEP__";
        let stdout = format!(
            "Welcome to zsh!\nNow using node v22\n{start}\
             PATH=/opt/homebrew/bin:/usr/bin{sep}\
             CUSTOM_API_KEY=sk-test=123{sep}\
             CUSTOM_BASE_URL=https://proxy.example.com/v1{sep}\
             MULTILINE=line1\nline2{sep}\
             SHLVL=2{sep}\
             PWD=/tmp{sep}\
             _=awk{sep}\
             BASH_FUNC_foo%%=() {{ echo hi; }}{sep}\
             {end}\nbye\n"
        );

        let parsed = parse_captured_shell_env(&stdout, start, end, sep).unwrap();
        assert_eq!(parsed.get("PATH").map(String::as_str), Some("/opt/homebrew/bin:/usr/bin"));
        assert_eq!(parsed.get("CUSTOM_API_KEY").map(String::as_str), Some("sk-test=123"));
        assert_eq!(
            parsed.get("CUSTOM_BASE_URL").map(String::as_str),
            Some("https://proxy.example.com/v1")
        );
        assert_eq!(parsed.get("MULTILINE").map(String::as_str), Some("line1\nline2"));
        assert!(!parsed.contains_key("SHLVL"));
        assert!(!parsed.contains_key("PWD"));
        assert!(!parsed.contains_key("_"));
        assert!(!parsed.contains_key("BASH_FUNC_foo%%"));
    }

    #[test]
    fn resolves_shell_env_preserving_process_overrides() {
        let mut shell_env = ShellEnv::new();
        shell_env.insert("PATH".into(), "/opt/homebrew/bin:/usr/bin".into());
        shell_env.insert("CUSTOM_API_KEY".into(), "from-zshrc".into());
        shell_env.insert("CUSTOM_BASE_URL".into(), "https://proxy.example.com".into());

        // Simulate launching from a terminal that explicitly overrode CUSTOM_API_KEY
        // and had a minimal PATH.
        let overrides: HashMap<String, String> =
            resolve_shell_env_overrides(&shell_env, |k| matches!(k, "PATH" | "CUSTOM_API_KEY"))
                .into_iter()
                .collect();

        // PATH always updates from login shell
        assert_eq!(
            overrides.get("PATH").map(String::as_str),
            Some("/opt/homebrew/bin:/usr/bin")
        );
        // Existing process override is NOT clobbered
        assert!(!overrides.contains_key("CUSTOM_API_KEY"));
        // Missing shell variables ARE injected verbatim
        assert_eq!(
            overrides.get("CUSTOM_BASE_URL").map(String::as_str),
            Some("https://proxy.example.com")
        );
        assert_eq!(overrides.len(), 2);
    }

    #[test]
    fn claude_result_extracts_errors_array_and_result_message() {
        let mut driver = ClaudeCodeDriver::new();

        // Startup failure (e.g. stale --resume session ID): errors[] holds the message
        let out = driver.parse_line(
            r#"{"type":"result","subtype":"error_during_execution","is_error":true,"total_cost_usd":0,"errors":["No conversation found with session ID: 00000000-0000-0000-0000-000000000000"]}"#,
        );
        assert_eq!(out.events.len(), 1);
        match &out.events[0] {
            DriverEvent::Exit { is_error, cost_usd, error, is_final } => {
                assert!(*is_error);
                assert!(*is_final);
                assert_eq!(*cost_usd, Some(0.0));
                assert_eq!(
                    error.as_deref(),
                    Some("No conversation found with session ID: 00000000-0000-0000-0000-000000000000")
                );
            }
            other => panic!("expected Exit, got {other:?}"),
        }

        // API/auth failure: result string holds the message
        let out = driver.parse_line(
            r#"{"type":"result","subtype":"success","is_error":true,"total_cost_usd":0,"result":"API Error: 400 Model is unavailable."}"#,
        );
        match &out.events[0] {
            DriverEvent::Exit { is_error, error, is_final, .. } => {
                assert!(*is_error);
                assert!(*is_final);
                assert_eq!(error.as_deref(), Some("API Error: 400 Model is unavailable."));
            }
            other => panic!("expected Exit, got {other:?}"),
        }

        // Multiple errors joined with newline, blank entries skipped
        let out = driver.parse_line(
            r#"{"type":"result","is_error":true,"errors":["first error","  ","second error"]}"#,
        );
        match &out.events[0] {
            DriverEvent::Exit { error, .. } => {
                assert_eq!(error.as_deref(), Some("first error\nsecond error"));
            }
            other => panic!("expected Exit, got {other:?}"),
        }

        // Normal non-error result must never leak assistant text into error
        let out = driver.parse_line(
            r#"{"type":"result","subtype":"success","is_error":false,"total_cost_usd":0.01,"result":"Hi!"}"#,
        );
        match &out.events[0] {
            DriverEvent::Exit { is_error, cost_usd, error, is_final } => {
                assert!(!*is_error);
                assert!(!*is_final);
                assert_eq!(*cost_usd, Some(0.01));
                assert_eq!(*error, None);
            }
            other => panic!("expected Exit, got {other:?}"),
        }

        // Empty error fields fall back to None (frontend displays generic fallback)
        let out = driver.parse_line(
            r#"{"type":"result","is_error":true,"error":"  ","errors":[""],"result":""}"#,
        );
        match &out.events[0] {
            DriverEvent::Exit { is_error, error, .. } => {
                assert!(*is_error);
                assert_eq!(*error, None);
            }
            other => panic!("expected Exit, got {other:?}"),
        }
    }
}

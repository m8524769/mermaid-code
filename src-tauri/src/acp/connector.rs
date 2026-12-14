//! Protocol-pure ACP v1 client connector backed by `agent-client-protocol`.
//!
//! This module intentionally has zero dependency on `crate::agent`, `DriverEvent`,
//! or Tauri. It speaks only ACP v1 schema types and exposes an async client handle
//! over any `ConnectTo<Client>` transport (including `tokio::process` stdio pipes
//! and in-memory duplex streams for unit tests).

use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex,
};

use agent_client_protocol::v1::schema::{
    CancelNotification, CloseSessionRequest, CloseSessionResponse, InitializeRequest,
    InitializeResponse, ListSessionsRequest, ListSessionsResponse, LoadSessionRequest,
    LoadSessionResponse, Meta, NewSessionRequest, NewSessionResponse, PermissionOption,
    PromptRequest, PromptResponse, RequestPermissionOutcome, RequestPermissionRequest,
    RequestPermissionResponse, ResumeSessionRequest, ResumeSessionResponse, SessionId,
    SessionNotification, SessionUpdate, SetSessionModeRequest, SetSessionModeResponse,
    ToolCallUpdate,
};
use agent_client_protocol::{
    on_receive_notification, on_receive_request, v1, Agent, ByteStreams, Client, ConnectTo,
};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{mpsc, oneshot};
use tokio_util::compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt};

/// Errors returned by [`AcpConnector`].
#[derive(Debug, Clone)]
pub struct AcpError {
    pub code: Option<i32>,
    pub message: String,
    pub data: Option<serde_json::Value>,
}

impl AcpError {
    pub fn local(message: impl Into<String>) -> Self {
        Self {
            code: None,
            message: message.into(),
            data: None,
        }
    }
}

impl std::fmt::Display for AcpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(code) = self.code {
            write!(f, "ACP error ({code}): {}", self.message)
        } else {
            write!(f, "{}", self.message)
        }
    }
}

impl std::error::Error for AcpError {}

impl From<agent_client_protocol::Error> for AcpError {
    fn from(err: agent_client_protocol::Error) -> Self {
        Self {
            code: Some(i32::from(err.code)),
            message: err.message,
            data: err.data,
        }
    }
}

/// Protocol-level events emitted by an ACP agent over the connection.
#[derive(Debug)]
pub enum AcpEvent {
    SessionUpdate {
        session_id: SessionId,
        update: SessionUpdate,
    },
    PermissionRequest {
        /// Connector-assigned correlation key passed back to [`AcpConnector::respond_permission`].
        request_id: String,
        session_id: SessionId,
        tool_call: ToolCallUpdate,
        options: Vec<PermissionOption>,
        meta: Option<Meta>,
    },
    /// Delivered strictly in wire order after every `SessionUpdate` belonging
    /// to the same `session/prompt` turn when submitted via [`AcpConnector::submit_prompt`].
    PromptFinished {
        session_id: SessionId,
        result: Result<PromptResponse, AcpError>,
    },
    Disconnected {
        reason: String,
    },
}

type PermissionMap = Arc<Mutex<HashMap<String, v1::Responder<RequestPermissionResponse>>>>;
type LoadBufferMap = Arc<Mutex<HashMap<String, (u64, Vec<SessionUpdate>)>>>;

/// Guard that ensures a `load_buffers` entry is cleaned up if the future is
/// dropped before the `session/load` callback completes, without touching a
/// newer retry's entry for the same session.
struct LoadBufferGuard {
    buffers: LoadBufferMap,
    session_key: String,
    load_id: u64,
    active: bool,
}

impl LoadBufferGuard {
    fn disarm(&mut self) {
        self.active = false;
    }
}

impl Drop for LoadBufferGuard {
    fn drop(&mut self) {
        if self.active {
            if let Ok(mut map) = self.buffers.lock() {
                if map.get(&self.session_key).map(|(id, _)| *id) == Some(self.load_id) {
                    map.remove(&self.session_key);
                }
            }
        }
    }
}

/// Persistent ACP v1 client connection.
///
/// Dropping the connector signals the background connection task to close cleanly.
pub struct AcpConnector {
    conn: v1::ConnectionTo<Agent>,
    event_tx: mpsc::UnboundedSender<AcpEvent>,
    permissions: PermissionMap,
    load_buffers: LoadBufferMap,
    next_load_id: AtomicU64,
    shutdown_tx: Option<oneshot::Sender<()>>,
}

impl AcpConnector {
    /// Connects to an ACP v1 agent over a Tokio async stdin/stdout pair
    /// (such as `ChildStdin`/`ChildStdout` or `tokio::io::duplex` in tests).
    pub async fn connect_streams<W, R>(
        writer: W,
        reader: R,
    ) -> Result<(Self, mpsc::UnboundedReceiver<AcpEvent>), AcpError>
    where
        W: AsyncWrite + Unpin + Send + 'static,
        R: AsyncRead + Unpin + Send + 'static,
    {
        let transport = ByteStreams::new(writer.compat_write(), reader.compat());
        Self::connect(transport).await
    }

    /// Connects to an ACP v1 agent over any `ConnectTo<Client>` transport.
    pub async fn connect(
        transport: impl ConnectTo<Client> + 'static,
    ) -> Result<(Self, mpsc::UnboundedReceiver<AcpEvent>), AcpError> {
        let (event_tx, event_rx) = mpsc::unbounded_channel::<AcpEvent>();
        let permissions: PermissionMap = Arc::new(Mutex::new(HashMap::new()));
        let load_buffers: LoadBufferMap = Arc::new(Mutex::new(HashMap::new()));
        let next_perm_id = Arc::new(AtomicU64::new(1));

        let (conn_tx, conn_rx) = oneshot::channel::<v1::ConnectionTo<Agent>>();
        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();

        let notif_tx = event_tx.clone();
        let notif_buffers = Arc::clone(&load_buffers);

        let perm_tx = event_tx.clone();
        let perm_map = Arc::clone(&permissions);
        let perm_counter = Arc::clone(&next_perm_id);

        let close_tx = event_tx.clone();

        tokio::spawn(async move {
            let mut conn_tx = Some(conn_tx);
            let result = Client
                .v1()
                .name("mermaid-code-acp")
                .on_receive_notification(
                    async move |notification: SessionNotification, _cx| {
                        // If a `session/load` replay is in flight for this session,
                        // buffer notifications in arrival order until the load
                        // response callback drains them under the same dispatch
                        // ordering barrier.
                        let buffered = {
                            let mut map = notif_buffers.lock().unwrap();
                            if let Some((_, buf)) = map.get_mut(notification.session_id.0.as_ref())
                            {
                                buf.push(notification.update.clone());
                                true
                            } else {
                                false
                            }
                        };
                        if !buffered {
                            let _ = notif_tx.send(AcpEvent::SessionUpdate {
                                session_id: notification.session_id,
                                update: notification.update,
                            });
                        }
                        Ok(())
                    },
                    on_receive_notification!(),
                )
                .on_receive_request(
                    async move |request: RequestPermissionRequest, responder, _cx| {
                        let req_id =
                            format!("acp-perm-{}", perm_counter.fetch_add(1, Ordering::Relaxed));
                        {
                            let mut map = perm_map.lock().unwrap();
                            map.insert(req_id.clone(), responder);
                        }
                        let _ = perm_tx.send(AcpEvent::PermissionRequest {
                            request_id: req_id,
                            session_id: request.session_id,
                            tool_call: request.tool_call,
                            options: request.options,
                            meta: request.meta,
                        });
                        Ok(())
                    },
                    on_receive_request!(),
                )
                .connect_with(transport, async move |cx: v1::ConnectionTo<Agent>| {
                    if let Some(tx) = conn_tx.take() {
                        let _ = tx.send(cx.clone());
                    }
                    tokio::select! {
                        _ = shutdown_rx => {}
                        _ = cx.incoming_closed() => {}
                    }
                    Ok(())
                })
                .await;

            let reason = match result {
                Ok(()) => "closed".to_string(),
                Err(e) => e.to_string(),
            };
            let _ = close_tx.send(AcpEvent::Disconnected { reason });
        });

        let conn = conn_rx
            .await
            .map_err(|_| AcpError::local("ACP connection closed before ready"))?;

        Ok((
            Self {
                conn,
                event_tx,
                permissions,
                load_buffers,
                next_load_id: AtomicU64::new(1),
                shutdown_tx: Some(shutdown_tx),
            },
            event_rx,
        ))
    }

    /// Sends ACP `initialize`.
    pub async fn initialize(
        &self,
        request: InitializeRequest,
    ) -> Result<InitializeResponse, AcpError> {
        self.conn
            .send_request(request)
            .block_task()
            .await
            .map_err(AcpError::from)
    }

    /// Sends ACP `session/new`.
    pub async fn new_session(
        &self,
        request: NewSessionRequest,
    ) -> Result<NewSessionResponse, AcpError> {
        self.conn
            .send_request(request)
            .block_task()
            .await
            .map_err(AcpError::from)
    }

    /// Sends ACP `session/resume`.
    pub async fn resume_session(
        &self,
        request: ResumeSessionRequest,
    ) -> Result<ResumeSessionResponse, AcpError> {
        self.conn
            .send_request(request)
            .block_task()
            .await
            .map_err(AcpError::from)
    }

    /// Sends ACP `session/load` and collects all replayed `session/update`
    /// notifications emitted before the `session/load` response arrives.
    ///
    /// Uses `prepare_request(...).on_receiving_result(...)` so draining the
    /// replay buffer runs under the SDK's sequential dispatch ordering barrier:
    /// every replayed notification is guaranteed to be captured, and post-load
    /// notifications (such as `available_commands_update`) are forwarded normally.
    pub async fn load_session(
        &self,
        request: LoadSessionRequest,
    ) -> Result<(LoadSessionResponse, Vec<SessionUpdate>), AcpError> {
        let session_key = request.session_id.0.to_string();
        let load_id = self.next_load_id.fetch_add(1, Ordering::Relaxed);
        {
            let mut map = self.load_buffers.lock().unwrap();
            if map.contains_key(&session_key) {
                return Err(AcpError::local(format!(
                    "session/load already in flight for session {session_key}"
                )));
            }
            map.insert(session_key.clone(), (load_id, Vec::new()));
        }

        let mut guard = LoadBufferGuard {
            buffers: Arc::clone(&self.load_buffers),
            session_key: session_key.clone(),
            load_id,
            active: true,
        };

        let (done_tx, done_rx) =
            oneshot::channel::<Result<(LoadSessionResponse, Vec<SessionUpdate>), AcpError>>();
        let buffers = Arc::clone(&self.load_buffers);
        let key_for_cb = session_key.clone();

        self.conn
            .prepare_request(request)
            .on_receiving_result(async move |result| {
                let replayed = {
                    let mut map = buffers.lock().unwrap();
                    if map.get(&key_for_cb).map(|(id, _)| *id) == Some(load_id) {
                        map.remove(&key_for_cb)
                            .map(|(_, buf)| buf)
                            .unwrap_or_default()
                    } else {
                        Vec::new()
                    }
                };
                let outcome = result.map(|resp| (resp, replayed)).map_err(AcpError::from);
                let _ = done_tx.send(outcome);
                Ok(())
            })
            .map_err(AcpError::from)?;

        let result = done_rx
            .await
            .map_err(|_| AcpError::local("session/load response channel closed"))?;
        guard.disarm();
        result
    }

    /// Sends ACP `session/list`.
    pub async fn list_sessions(
        &self,
        request: ListSessionsRequest,
    ) -> Result<ListSessionsResponse, AcpError> {
        self.conn
            .send_request(request)
            .block_task()
            .await
            .map_err(AcpError::from)
    }

    /// Sends ACP `session/close`.
    pub async fn close_session(
        &self,
        request: CloseSessionRequest,
    ) -> Result<CloseSessionResponse, AcpError> {
        self.conn
            .send_request(request)
            .block_task()
            .await
            .map_err(AcpError::from)
    }

    /// Sends ACP `session/set_mode`.
    pub async fn set_session_mode(
        &self,
        request: SetSessionModeRequest,
    ) -> Result<SetSessionModeResponse, AcpError> {
        self.conn
            .send_request(request)
            .block_task()
            .await
            .map_err(AcpError::from)
    }

    /// Sends ACP `session/prompt` and resolves when the turn completes.
    pub async fn prompt(&self, request: PromptRequest) -> Result<PromptResponse, AcpError> {
        self.conn
            .send_request(request)
            .block_task()
            .await
            .map_err(AcpError::from)
    }

    /// Sends ACP `session/prompt` without blocking and delivers its completion
    /// as [`AcpEvent::PromptFinished`] on the shared event channel under the
    /// SDK's sequential dispatch ordering barrier.
    ///
    /// This guarantees every `SessionUpdate` streamed during the turn is queued
    /// strictly before `PromptFinished`.
    pub fn submit_prompt(&self, request: PromptRequest) -> Result<(), AcpError> {
        let session_id = request.session_id.clone();
        let event_tx = self.event_tx.clone();
        self.conn
            .prepare_request(request)
            .on_receiving_result(async move |result| {
                let _ = event_tx.send(AcpEvent::PromptFinished {
                    session_id,
                    result: result.map_err(AcpError::from),
                });
                Ok(())
            })
            .map_err(AcpError::from)?;
        Ok(())
    }

    /// Sends ACP `session/cancel` notification for an active turn.
    pub fn cancel(&self, session_id: impl Into<SessionId>) -> Result<(), AcpError> {
        self.conn
            .send_notification(CancelNotification::new(session_id))
            .map_err(AcpError::from)
    }

    /// Answers a pending `session/request_permission` request previously surfaced
    /// via [`AcpEvent::PermissionRequest`].
    pub fn respond_permission(
        &self,
        request_id: &str,
        outcome: RequestPermissionOutcome,
    ) -> Result<(), AcpError> {
        let responder = {
            let mut map = self.permissions.lock().unwrap();
            map.remove(request_id)
        }
        .ok_or_else(|| AcpError::local(format!("Unknown permission request: {request_id}")))?;
        responder
            .respond(RequestPermissionResponse::new(outcome))
            .map_err(AcpError::from)
    }

    /// Returns true once the underlying ACP connection has terminated.
    pub fn is_terminated(&self) -> bool {
        self.conn.termination().is_some()
    }
}

impl Drop for AcpConnector {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_client_protocol::schema::ProtocolVersion;
    use agent_client_protocol::v1::schema::{
        ClientCapabilities, ContentBlock, FileSystemCapabilities, HttpHeader, Implementation,
        McpServer, McpServerHttp, PermissionOptionKind, SelectedPermissionOutcome, StopReason,
        TextContent, ToolCallContent, ToolCallStatus, ToolKind,
    };
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    // ── Sanitized ACP v1 fixtures matching `agy 1.5.x` wire shapes ──

    const SAMPLE_SESSION_ID: &str = "00000000-0000-4000-8000-000000000001";

    const AGY_INITIALIZE_RESULT: &str = r#"{
        "protocolVersion": 1,
        "agentCapabilities": {
            "loadSession": true,
            "load_session": true,
            "promptCapabilities": {"image": true, "audio": false, "embeddedContext": true},
            "sessionCapabilities": {"resume": {}, "close": {}, "load": {}, "list": {}, "additionalDirectories": {}, "fork": {}},
            "session_capabilities": {"resume": {}, "close": {}, "load": {}, "list": {}, "additionalDirectories": {}, "fork": {}},
            "mcpCapabilities": {"http": true},
            "mcp_capabilities": {"http": true},
            "auth": {"logout": {}},
            "_meta": {"antigravity": {"tier": true, "systemPrompt": {"append": true}, "autoReview": true, "turnUsage": true}}
        },
        "agentInfo": {"name": "Antigravity ACP Server", "version": "1.5.30"},
        "authMethods": [
            {"id": "oauth-personal", "name": "Continue with Google", "description": "Log in with your Google account"}
        ]
    }"#;

    const AGY_NEW_SESSION_RESULT: &str = r#"{
        "sessionId": "00000000-0000-4000-8000-000000000001",
        "models": {
            "availableModels": [{"modelId": "example-model-high", "name": "Example Model (High)"}],
            "currentModelId": "example-model-high"
        },
        "modes": {
            "currentModeId": "default",
            "availableModes": [
                {"id": "default", "name": "Default", "description": "Ask before edits and commands, per your permission settings."},
                {"id": "accept-edits", "name": "Accept edits", "description": "Approve file edits in the workspace without asking."},
                {"id": "plan", "name": "Plan", "description": "Plan carefully before executing a task."}
            ]
        },
        "_meta": {"antigravity": {"tier": {"name": "Example Tier", "id": "example-tier"}}}
    }"#;

    const AGY_LIST_SESSIONS_RESULT: &str = r#"{
        "sessions": [
            {"sessionId": "00000000-0000-4000-8000-000000000001", "cwd": "/C:/Users/example/projects/demo", "title": "Sample Session", "updatedAt": "2026-01-02T10:00:00Z"},
            {"sessionId": "00000000-0000-4000-8000-000000000002", "cwd": "/C:/Users/example", "title": "Another Session", "updatedAt": "2026-01-01T10:00:00Z"}
        ]
    }"#;

    const AGY_UPDATE_AGENT_CHUNK: &str = r#"{
        "sessionId": "00000000-0000-4000-8000-000000000001",
        "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "OK"}, "messageId": "step-1"}
    }"#;

    const AGY_UPDATE_USER_CHUNK: &str = r#"{
        "sessionId": "00000000-0000-4000-8000-000000000001",
        "update": {"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": "Run the terminal command: echo hello"}}
    }"#;

    const AGY_UPDATE_USAGE: &str = r#"{
        "sessionId": "00000000-0000-4000-8000-000000000001",
        "update": {"sessionUpdate": "usage_update", "used": 13144, "size": 1048576, "_meta": {"antigravity": {"turnUsage": {"inputTokens": 13108, "outputTokens": 36, "cachedReadTokens": 0, "cachedWriteTokens": 0, "thoughtTokens": 34, "totalTokens": 13144}}}}
    }"#;

    const AGY_UPDATE_TOOL_CALL_LIVE: &str = r#"{
        "sessionId": "00000000-0000-4000-8000-000000000001",
        "update": {"sessionUpdate": "tool_call", "toolCallId": "call_example_1", "name": "run_command", "args": {"CommandLine": "echo hello", "WaitMsBeforeAsync": 5000, "toolSummary": "Echo sample string"}, "status": "in_progress", "kind": "execute", "title": "echo hello", "rawInput": {"CommandLine": "echo hello", "WaitMsBeforeAsync": 5000, "toolSummary": "Echo sample string"}}
    }"#;

    const AGY_UPDATE_TOOL_CALL_COMPLETED: &str = r#"{
        "sessionId": "00000000-0000-4000-8000-000000000001",
        "update": {"sessionUpdate": "tool_call_update", "toolCallId": "call_example_1", "name": "run_command", "args": {"CommandLine": "echo hello"}, "status": "completed", "kind": "execute", "title": "echo hello", "rawInput": {"CommandLine": "echo hello"}, "rawOutput": {"output": "Command exited with code 0.\n\nCommand output:\nhello\r\n", "exit_code": 0}, "content": [{"type": "content", "content": {"type": "text", "text": "Command exited with code 0.\n\nCommand output:\nhello\r\n"}}]}
    }"#;

    const AGY_UPDATE_TOOL_CALL_FAILED_DENIED: &str = r#"{
        "sessionId": "00000000-0000-4000-8000-000000000001",
        "update": {"sessionUpdate": "tool_call_update", "toolCallId": "call_example_2", "name": "run_command", "status": "failed", "kind": "execute", "title": "echo denied", "rawInput": {"CommandLine": "echo denied"}, "rawOutput": "permission check failed: user denied permission", "content": [{"type": "content", "content": {"type": "text", "text": "permission check failed: user denied permission"}}]}
    }"#;

    const AGY_UPDATE_TOOL_CALL_REPLAY: &str = r#"{
        "sessionId": "00000000-0000-4000-8000-000000000001",
        "update": {"sessionUpdate": "tool_call", "toolCallId": "call_example_1", "name": "run_command", "status": "completed", "kind": "execute", "title": "echo hello", "rawInput": {"CommandLine": "echo hello"}, "rawOutput": {"output": "hello\r\n", "exit_code": 0}, "content": [{"type": "content", "content": {"type": "text", "text": "hello\r\n"}}]}
    }"#;

    const AGY_UPDATE_MODE: &str = r#"{
        "sessionId": "00000000-0000-4000-8000-000000000001",
        "update": {"sessionUpdate": "current_mode_update", "currentModeId": "plan"}
    }"#;

    const AGY_UPDATE_INFO: &str = r#"{
        "sessionId": "00000000-0000-4000-8000-000000000001",
        "update": {"sessionUpdate": "session_info_update", "title": "Sample Session"}
    }"#;

    const AGY_UPDATE_COMMANDS: &str = r#"{
        "sessionId": "00000000-0000-4000-8000-000000000001",
        "update": {"sessionUpdate": "available_commands_update", "availableCommands": [{"name": "plan", "description": "Plan carefully"}]}
    }"#;

    const AGY_PERMISSION_PARAMS: &str = r#"{
        "sessionId": "00000000-0000-4000-8000-000000000001",
        "toolCall": {"sessionUpdate": "tool_call", "toolCallId": "call_example_1", "name": "run_command", "status": "pending", "kind": "execute", "title": "echo hello", "rawInput": {"CommandLine": "echo hello"}},
        "options": [{"optionId": "allow", "name": "Allow", "kind": "allow_once"}, {"optionId": "deny", "name": "Deny", "kind": "reject_once"}]
    }"#;

    const AGY_PROMPT_RESULT_END_TURN: &str = r#"{
        "stopReason": "end_turn",
        "usage": {"inputTokens": 13108, "outputTokens": 36, "cachedReadTokens": 0, "cachedWriteTokens": 0, "thoughtTokens": 34, "totalTokens": 13144}
    }"#;

    const AGY_PROMPT_RESULT_CANCELLED: &str = r#"{
        "stopReason": "cancelled",
        "usage": {"inputTokens": 2742, "outputTokens": 72, "cachedReadTokens": 10903, "cachedWriteTokens": 0, "thoughtTokens": 50, "totalTokens": 13717}
    }"#;

    #[test]
    fn deserializes_real_agy_1_5_30_fixtures() {
        let init: InitializeResponse = serde_json::from_str(AGY_INITIALIZE_RESULT).unwrap();
        assert_eq!(init.agent_info.as_ref().unwrap().version, "1.5.30");
        assert!(init.agent_capabilities.load_session);
        assert!(init.agent_capabilities.mcp_capabilities.http);

        let new_sess: NewSessionResponse = serde_json::from_str(AGY_NEW_SESSION_RESULT).unwrap();
        assert_eq!(new_sess.session_id.0.as_ref(), SAMPLE_SESSION_ID);
        let modes = new_sess.modes.unwrap();
        assert_eq!(modes.current_mode_id.0.as_ref(), "default");
        assert_eq!(modes.available_modes.len(), 3);

        let listed: ListSessionsResponse = serde_json::from_str(AGY_LIST_SESSIONS_RESULT).unwrap();
        assert_eq!(listed.sessions.len(), 2);

        // Agent message chunk preserves messageId
        let chunk: SessionNotification = serde_json::from_str(AGY_UPDATE_AGENT_CHUNK).unwrap();
        match chunk.update {
            SessionUpdate::AgentMessageChunk(c) => {
                assert_eq!(c.message_id.as_ref().map(|m| m.0.as_ref()), Some("step-1"));
                assert!(matches!(c.content, ContentBlock::Text(t) if t.text == "OK"));
            }
            other => panic!("unexpected update: {other:?}"),
        }

        // User message chunk
        let uchunk: SessionNotification = serde_json::from_str(AGY_UPDATE_USER_CHUNK).unwrap();
        assert!(matches!(uchunk.update, SessionUpdate::UserMessageChunk(_)));

        // Usage update preserves _meta.antigravity.turnUsage
        let usage: SessionNotification = serde_json::from_str(AGY_UPDATE_USAGE).unwrap();
        match usage.update {
            SessionUpdate::UsageUpdate(u) => {
                assert_eq!(u.used, 13144);
                assert_eq!(u.size, 1048576);
                let out_tokens = u
                    .meta
                    .as_ref()
                    .and_then(|m| m.get("antigravity"))
                    .and_then(|a| a.get("turnUsage"))
                    .and_then(|t| t.get("outputTokens"))
                    .and_then(|v| v.as_u64());
                assert_eq!(out_tokens, Some(36));
            }
            other => panic!("unexpected update: {other:?}"),
        }

        // Tool call (live)
        let tc: SessionNotification = serde_json::from_str(AGY_UPDATE_TOOL_CALL_LIVE).unwrap();
        match tc.update {
            SessionUpdate::ToolCall(t) => {
                assert_eq!(t.tool_call_id.0.as_ref(), "call_example_1");
                assert_eq!(t.status, ToolCallStatus::InProgress);
                assert_eq!(t.kind, ToolKind::Execute);
                assert_eq!(t.title, "echo hello");
                assert!(t.raw_input.is_some());
            }
            other => panic!("unexpected update: {other:?}"),
        }

        // Tool call update (completed with object rawOutput)
        let tcu_ok: SessionNotification =
            serde_json::from_str(AGY_UPDATE_TOOL_CALL_COMPLETED).unwrap();
        match tcu_ok.update {
            SessionUpdate::ToolCallUpdate(u) => {
                assert_eq!(u.fields.status, Some(ToolCallStatus::Completed));
                assert!(matches!(
                    u.fields.content.as_deref(),
                    Some([ToolCallContent::Content(_)])
                ));
            }
            other => panic!("unexpected update: {other:?}"),
        }

        // Tool call update (failed/denied with string rawOutput)
        let tcu_fail: SessionNotification =
            serde_json::from_str(AGY_UPDATE_TOOL_CALL_FAILED_DENIED).unwrap();
        match tcu_fail.update {
            SessionUpdate::ToolCallUpdate(u) => {
                assert_eq!(u.fields.status, Some(ToolCallStatus::Failed));
                assert!(u.fields.raw_output.is_some());
            }
            other => panic!("unexpected update: {other:?}"),
        }

        // Tool call (completed single-shot replay from session/load)
        let tc_replay: SessionNotification =
            serde_json::from_str(AGY_UPDATE_TOOL_CALL_REPLAY).unwrap();
        match tc_replay.update {
            SessionUpdate::ToolCall(t) => {
                assert_eq!(t.status, ToolCallStatus::Completed);
                assert_eq!(t.content.len(), 1);
            }
            other => panic!("unexpected update: {other:?}"),
        }

        // Mode / info / commands updates
        assert!(matches!(
            serde_json::from_str::<SessionNotification>(AGY_UPDATE_MODE)
                .unwrap()
                .update,
            SessionUpdate::CurrentModeUpdate(_)
        ));
        assert!(matches!(
            serde_json::from_str::<SessionNotification>(AGY_UPDATE_INFO)
                .unwrap()
                .update,
            SessionUpdate::SessionInfoUpdate(_)
        ));
        assert!(matches!(
            serde_json::from_str::<SessionNotification>(AGY_UPDATE_COMMANDS)
                .unwrap()
                .update,
            SessionUpdate::AvailableCommandsUpdate(_)
        ));

        // Permission request
        let perm: RequestPermissionRequest = serde_json::from_str(AGY_PERMISSION_PARAMS).unwrap();
        assert_eq!(perm.options.len(), 2);
        assert_eq!(perm.options[0].kind, PermissionOptionKind::AllowOnce);
        assert_eq!(perm.options[1].kind, PermissionOptionKind::RejectOnce);

        // Prompt responses (end_turn + cancelled + usage)
        let pr_ok: PromptResponse = serde_json::from_str(AGY_PROMPT_RESULT_END_TURN).unwrap();
        assert_eq!(pr_ok.stop_reason, StopReason::EndTurn);
        assert_eq!(pr_ok.usage.as_ref().map(|u| u.output_tokens), Some(36));

        let pr_cancel: PromptResponse = serde_json::from_str(AGY_PROMPT_RESULT_CANCELLED).unwrap();
        assert_eq!(pr_cancel.stop_reason, StopReason::Cancelled);
        assert_eq!(pr_cancel.usage.as_ref().map(|u| u.output_tokens), Some(72));
    }

    #[tokio::test]
    async fn connector_full_lifecycle_over_in_memory_stream() {
        // Two duplex pipes mimic child stdin (client -> agent) and child stdout (agent -> client)
        let (client_write, agent_read) = tokio::io::duplex(64 * 1024);
        let (agent_write, client_read) = tokio::io::duplex(64 * 1024);

        // Mock ACP agent speaking real `agy 1.5.30` wire frames (including string id "1" for permission)
        let mock_agent = tokio::spawn(async move {
            let mut lines = BufReader::new(agent_read).lines();
            let mut out = agent_write;

            async fn send(out: &mut tokio::io::DuplexStream, msg: &str) {
                let compact: serde_json::Value = serde_json::from_str(msg).unwrap();
                let line = format!("{}\n", serde_json::to_string(&compact).unwrap());
                out.write_all(line.as_bytes()).await.unwrap();
                out.flush().await.unwrap();
            }

            while let Ok(Some(line)) = lines.next_line().await {
                let v: serde_json::Value = serde_json::from_str(&line).unwrap();
                let method = v["method"].as_str().unwrap_or("");
                let id = &v["id"];

                match method {
                    "initialize" => {
                        let resp = serde_json::json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": serde_json::from_str::<serde_json::Value>(AGY_INITIALIZE_RESULT).unwrap()
                        });
                        send(&mut out, &resp.to_string()).await;
                    }
                    "session/new" => {
                        // Verify HTTP MCP server was serialized per ACP spec
                        assert_eq!(v["params"]["mcpServers"][0]["type"], "http");
                        assert_eq!(
                            v["params"]["mcpServers"][0]["headers"][0]["name"],
                            "Authorization"
                        );
                        let resp = serde_json::json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": serde_json::from_str::<serde_json::Value>(AGY_NEW_SESSION_RESULT).unwrap()
                        });
                        send(&mut out, &resp.to_string()).await;
                    }
                    "session/set_mode" => {
                        assert_eq!(v["params"]["modeId"], "plan");
                        let resp = serde_json::json!({ "jsonrpc": "2.0", "id": id, "result": {} });
                        send(&mut out, &resp.to_string()).await;
                        let notif = serde_json::json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": serde_json::from_str::<serde_json::Value>(AGY_UPDATE_MODE).unwrap()
                        });
                        send(&mut out, &notif.to_string()).await;
                    }
                    "session/prompt" => {
                        let prompt_id = id.clone();
                        // Emit tool_call -> request_permission (string ID "1"!) -> wait for client reply -> tool_call_update -> chunk -> prompt result
                        let n1 = serde_json::json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": serde_json::from_str::<serde_json::Value>(AGY_UPDATE_TOOL_CALL_LIVE).unwrap()
                        });
                        send(&mut out, &n1.to_string()).await;

                        let perm_req = serde_json::json!({
                            "jsonrpc": "2.0",
                            "id": "1",
                            "method": "session/request_permission",
                            "params": serde_json::from_str::<serde_json::Value>(AGY_PERMISSION_PARAMS).unwrap()
                        });
                        send(&mut out, &perm_req.to_string()).await;

                        // Read client's permission response and assert exact string id echo
                        let reply_line = lines.next_line().await.unwrap().unwrap();
                        let reply: serde_json::Value = serde_json::from_str(&reply_line).unwrap();
                        assert_eq!(reply["id"], "1");
                        assert_eq!(reply["result"]["outcome"]["outcome"], "selected");
                        assert_eq!(reply["result"]["outcome"]["optionId"], "allow");

                        let n2 = serde_json::json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": serde_json::from_str::<serde_json::Value>(AGY_UPDATE_TOOL_CALL_COMPLETED).unwrap()
                        });
                        send(&mut out, &n2.to_string()).await;

                        let n3 = serde_json::json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": serde_json::from_str::<serde_json::Value>(AGY_UPDATE_AGENT_CHUNK).unwrap()
                        });
                        send(&mut out, &n3.to_string()).await;

                        let resp = serde_json::json!({
                            "jsonrpc": "2.0",
                            "id": prompt_id,
                            "result": serde_json::from_str::<serde_json::Value>(AGY_PROMPT_RESULT_END_TURN).unwrap()
                        });
                        send(&mut out, &resp.to_string()).await;
                    }
                    "session/list" => {
                        let resp = serde_json::json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": serde_json::from_str::<serde_json::Value>(AGY_LIST_SESSIONS_RESULT).unwrap()
                        });
                        send(&mut out, &resp.to_string()).await;
                    }
                    "session/load" => {
                        // Replay 3 history updates BEFORE response, then 1 post-load update AFTER response
                        for raw in [
                            AGY_UPDATE_USER_CHUNK,
                            AGY_UPDATE_TOOL_CALL_REPLAY,
                            AGY_UPDATE_AGENT_CHUNK,
                        ] {
                            let n = serde_json::json!({
                                "jsonrpc": "2.0",
                                "method": "session/update",
                                "params": serde_json::from_str::<serde_json::Value>(raw).unwrap()
                            });
                            send(&mut out, &n.to_string()).await;
                        }
                        let resp = serde_json::json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": serde_json::from_str::<serde_json::Value>(AGY_NEW_SESSION_RESULT).unwrap()
                        });
                        send(&mut out, &resp.to_string()).await;

                        // Post-load notification should NOT leak into load_session()'s Vec<SessionUpdate>
                        let post = serde_json::json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": serde_json::from_str::<serde_json::Value>(AGY_UPDATE_COMMANDS).unwrap()
                        });
                        send(&mut out, &post.to_string()).await;
                    }
                    "session/close" => {
                        let resp = serde_json::json!({ "jsonrpc": "2.0", "id": id, "result": {} });
                        send(&mut out, &resp.to_string()).await;
                    }
                    _ => {}
                }
            }
        });

        let (connector, mut events) = AcpConnector::connect_streams(client_write, client_read)
            .await
            .unwrap();

        // 1. Initialize
        let init_req = InitializeRequest::new(ProtocolVersion::V1)
            .client_capabilities(
                ClientCapabilities::new()
                    .fs(FileSystemCapabilities::new()
                        .read_text_file(false)
                        .write_text_file(false))
                    .terminal(false),
            )
            .client_info(Implementation::new("mermaid-code", "0.9.8"));
        let init_resp = connector.initialize(init_req).await.unwrap();
        assert!(init_resp.agent_capabilities.mcp_capabilities.http);

        // 2. New session with HTTP MCP
        let mcp = McpServer::Http(
            McpServerHttp::new("mermaid-code-mcp", "http://127.0.0.1:37079/mcp")
                .headers(vec![HttpHeader::new("Authorization", "Bearer test-tok")]),
        );
        let new_resp = connector
            .new_session(
                NewSessionRequest::new("C:\\Users\\example\\projects\\demo").mcp_servers(vec![mcp]),
            )
            .await
            .unwrap();
        let sid = new_resp.session_id.clone();

        // 3. Set mode
        connector
            .set_session_mode(SetSessionModeRequest::new(sid.clone(), "plan"))
            .await
            .unwrap();

        // 4. Prompt with interactive permission approval (ordered via submit_prompt)
        connector
            .submit_prompt(PromptRequest::new(
                sid.clone(),
                vec![ContentBlock::Text(TextContent::new("echo hello"))],
            ))
            .unwrap();

        let mut seen_perm = false;
        let mut seen_chunk_before_finish = false;
        let prompt_resp = loop {
            match events.recv().await.unwrap() {
                AcpEvent::PermissionRequest {
                    request_id,
                    options,
                    ..
                } => {
                    let allow = options
                        .iter()
                        .find(|o| o.kind == PermissionOptionKind::AllowOnce)
                        .unwrap();
                    connector
                        .respond_permission(
                            &request_id,
                            RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(
                                allow.option_id.clone(),
                            )),
                        )
                        .unwrap();
                    seen_perm = true;
                }
                AcpEvent::SessionUpdate {
                    update: SessionUpdate::AgentMessageChunk(_),
                    ..
                } => {
                    seen_chunk_before_finish = true;
                }
                AcpEvent::PromptFinished { result, .. } => break result.unwrap(),
                _ => {}
            }
        };
        assert!(seen_perm);
        assert!(seen_chunk_before_finish);
        assert_eq!(prompt_resp.stop_reason, StopReason::EndTurn);
        assert_eq!(
            prompt_resp.usage.as_ref().map(|u| u.output_tokens),
            Some(36)
        );

        // 5. List sessions
        let listed = connector
            .list_sessions(ListSessionsRequest::new())
            .await
            .unwrap();
        assert_eq!(listed.sessions.len(), 2);

        // 6. Load session: exact 3 replayed updates, post-load update goes to event stream
        let (_load_resp, replayed) = connector
            .load_session(LoadSessionRequest::new(
                sid.clone(),
                "C:\\Users\\example\\projects\\demo",
            ))
            .await
            .unwrap();
        assert_eq!(replayed.len(), 3);
        assert!(matches!(replayed[0], SessionUpdate::UserMessageChunk(_)));
        assert!(matches!(replayed[1], SessionUpdate::ToolCall(_)));
        assert!(matches!(replayed[2], SessionUpdate::AgentMessageChunk(_)));

        let post_ev = tokio::time::timeout(std::time::Duration::from_secs(2), events.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            post_ev,
            AcpEvent::SessionUpdate {
                update: SessionUpdate::AvailableCommandsUpdate(_),
                ..
            }
        ));

        // 7. Close session
        connector
            .close_session(CloseSessionRequest::new(sid))
            .await
            .unwrap();

        drop(connector);
        let _ = mock_agent.await;
    }

    #[tokio::test]
    async fn timed_out_load_does_not_drain_retry_buffer() {
        let (client_write, agent_read) = tokio::io::duplex(64 * 1024);
        let (agent_write, client_read) = tokio::io::duplex(64 * 1024);

        let mock_agent = tokio::spawn(async move {
            let mut lines = BufReader::new(agent_read).lines();
            let mut out = agent_write;

            async fn send(out: &mut tokio::io::DuplexStream, msg: &str) {
                let compact: serde_json::Value = serde_json::from_str(msg).unwrap();
                let line = format!("{}\n", serde_json::to_string(&compact).unwrap());
                out.write_all(line.as_bytes()).await.unwrap();
                out.flush().await.unwrap();
            }

            let mut first_load_id: Option<serde_json::Value> = None;

            while let Ok(Some(line)) = lines.next_line().await {
                let v: serde_json::Value = serde_json::from_str(&line).unwrap();
                let method = v["method"].as_str().unwrap_or("");
                let id = v["id"].clone();

                if method == "session/load" {
                    if first_load_id.is_none() {
                        // Hold the first load's response until the client times out and retries.
                        first_load_id = Some(id);
                    } else {
                        // Deliver the stale first response BEFORE the second load's replay!
                        let stale_id = first_load_id.take().unwrap();
                        let stale_resp = serde_json::json!({
                            "jsonrpc": "2.0",
                            "id": stale_id,
                            "result": serde_json::from_str::<serde_json::Value>(AGY_NEW_SESSION_RESULT).unwrap()
                        });
                        send(&mut out, &stale_resp.to_string()).await;

                        let replay = serde_json::json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": serde_json::from_str::<serde_json::Value>(AGY_UPDATE_USER_CHUNK).unwrap()
                        });
                        send(&mut out, &replay.to_string()).await;

                        let second_resp = serde_json::json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": serde_json::from_str::<serde_json::Value>(AGY_NEW_SESSION_RESULT).unwrap()
                        });
                        send(&mut out, &second_resp.to_string()).await;
                    }
                }
            }
        });

        let (connector, _events) = AcpConnector::connect_streams(client_write, client_read)
            .await
            .unwrap();
        let sid = SessionId::new(SAMPLE_SESSION_ID);

        // First load times out; LoadBufferGuard cleans up its own entry.
        let first = tokio::time::timeout(
            std::time::Duration::from_millis(50),
            connector.load_session(LoadSessionRequest::new(sid.clone(), "/tmp/demo")),
        )
        .await;
        assert!(first.is_err());

        // Second load must NOT have its replay buffer drained by the stale first response.
        let (_resp, replayed) = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            connector.load_session(LoadSessionRequest::new(sid, "/tmp/demo")),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(replayed.len(), 1);
        assert!(matches!(replayed[0], SessionUpdate::UserMessageChunk(_)));

        drop(connector);
        let _ = mock_agent.await;
    }
}

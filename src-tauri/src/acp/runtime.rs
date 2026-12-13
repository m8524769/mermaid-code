//! Persistent ACP v1 client runtime shared across native ACP CLI agents.
//!
//! Agent-specific differences (binary name, launch args, permission mode IDs,
//! login hint) live in [`AcpAgentProfile`] so [`AcpRuntime`] and `agent.rs`
//! contain no per-agent hardcoding.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::schema::{
    ClientCapabilities, CloseSessionRequest, ContentBlock, FileSystemCapabilities, HttpHeader,
    Implementation, InitializeRequest, ListSessionsRequest, LoadSessionRequest, McpServer,
    McpServerHttp, NewSessionRequest, PermissionOption, PermissionOptionKind, PromptRequest,
    RequestPermissionOutcome, ResumeSessionRequest, SelectedPermissionOutcome, SessionId,
    SetSessionModeRequest, TextContent,
};
use tauri::{AppHandle, Emitter, Manager};
use tokio::process::Command;
use tokio::sync::Mutex;

use crate::acp::connector::{AcpConnector, AcpError, AcpEvent};
use crate::acp::mapping::{format_permission_tool, history_from_session_updates, AcpSessionMapper};
use crate::agent::{AgentManagerState, DriverEvent, HistoryMessage, SessionInfo};
use crate::mcp::MCP_SERVER_PORT;
use crate::McpServerState;

/// Configuration describing a native ACP CLI agent.
#[derive(Clone, Debug)]
pub struct AcpAgentProfile {
    pub id: &'static str,
    pub display_name: &'static str,
    pub command: &'static str,
    pub args: &'static [&'static str],
    pub login_hint: &'static str,
    pub mode_default: &'static str,
    pub mode_accept_edits: &'static str,
    pub mode_plan: &'static str,
}

impl AcpAgentProfile {
    /// Maps UI permission mode (`manual` / `acceptEdits` / `plan` / `auto`) to
    /// `(acp_mode_id, auto_approve_in_client)`.
    pub fn map_permission_mode(&self, mode: Option<&str>) -> (&'static str, bool) {
        match mode {
            Some("acceptEdits") => (self.mode_accept_edits, false),
            Some("plan") => (self.mode_plan, false),
            Some("auto") => (self.mode_default, true),
            _ => (self.mode_default, false),
        }
    }
}

/// Looks up the ACP agent profile for a given `agent_type`, or `None` if the
/// agent uses a non-ACP native driver.
pub fn acp_profile(agent_type: &str) -> Option<AcpAgentProfile> {
    match agent_type {
        "antigravity" => Some(AcpAgentProfile {
            id: "antigravity",
            display_name: "Antigravity",
            command: "agy",
            args: &["acp"],
            login_hint: "please run `agy` or `agy acp --login` in your terminal to sign in.",
            mode_default: "default",
            mode_accept_edits: "accept-edits",
            mode_plan: "plan",
        }),
        _ => None,
    }
}

#[derive(Clone)]
struct ActiveRun {
    session_id: String,
    auto_approve: bool,
}

struct PendingPermission {
    run_id: String,
    session_id: String,
    options: Vec<PermissionOption>,
}

#[derive(Default)]
struct RuntimeState {
    run_to_session: HashMap<String, ActiveRun>,
    session_to_run: HashMap<String, String>,
    /// Runs currently in `start_session` before `run_to_session` is populated.
    /// Value is `true` once Stop / `kill_run` has requested cancellation.
    starting_runs: HashMap<String, bool>,
    mappers: HashMap<String, AcpSessionMapper>,
    pending_permissions: HashMap<String, PendingPermission>,
}

type SessionOpMap = Arc<Mutex<HashMap<String, Arc<Mutex<()>>>>>;

async fn get_session_op_lock(map: &SessionOpMap, session_id: &str) -> Arc<Mutex<()>> {
    let mut guard = map.lock().await;
    // Prune idle entries that no task is holding or waiting on.
    guard.retain(|_, v| Arc::strong_count(v) > 1);
    guard
        .entry(session_id.to_string())
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

/// Persistent ACP CLI process handle shared across all sessions for one agent profile.
pub struct AcpRuntime {
    profile: AcpAgentProfile,
    connector: Arc<AcpConnector>,
    state: Arc<Mutex<RuntimeState>>,
    /// Per-session operation locks serializing `load_session_history`,
    /// `resume_session`, and deferred `close_session` for the same session ID.
    session_ops: SessionOpMap,
    #[allow(dead_code)] // keeps child alive until drop (`kill_on_drop(true)`)
    child: Arc<Mutex<tokio::process::Child>>,
}

impl AcpRuntime {
    /// Spawns the configured ACP CLI, connects [`AcpConnector`], runs
    /// `initialize`, and starts the single FIFO event-forwarding task.
    pub async fn spawn(
        app: AppHandle,
        profile: AcpAgentProfile,
        shell_path: Option<String>,
    ) -> Result<Arc<Self>, String> {
        let mut child = spawn_acp_process(&profile, shell_path.as_deref())?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| format!("Failed to capture {} stdin", profile.command))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| format!("Failed to capture {} stdout", profile.command))?;

        let (connector, mut events) = AcpConnector::connect_streams(stdin, stdout)
            .await
            .map_err(|e| format!("Failed to connect to {} ACP: {e}", profile.display_name))?;

        let init_req = InitializeRequest::new(ProtocolVersion::V1)
            .client_capabilities(
                ClientCapabilities::new()
                    .fs(FileSystemCapabilities::new()
                        .read_text_file(false)
                        .write_text_file(false))
                    .terminal(false),
            )
            .client_info(Implementation::new(
                "mermaid-code",
                env!("CARGO_PKG_VERSION"),
            ));

        tokio::time::timeout(Duration::from_secs(15), connector.initialize(init_req))
            .await
            .map_err(|_| format!("{} ACP initialize timed out", profile.display_name))?
            .map_err(|e| format_acp_error(&profile, "initialize", e))?;

        let connector = Arc::new(connector);
        let state = Arc::new(Mutex::new(RuntimeState::default()));
        let session_ops: SessionOpMap = Arc::new(Mutex::new(HashMap::new()));
        let child = Arc::new(Mutex::new(child));

        let runtime = Arc::new(Self {
            profile: profile.clone(),
            connector: Arc::clone(&connector),
            state: Arc::clone(&state),
            session_ops,
            child: Arc::clone(&child),
        });

        // Forward ACP events -> frontend `agent-event` in strict FIFO order.
        let app_ev = app.clone();
        let conn_ev = Arc::clone(&connector);
        let state_ev = Arc::clone(&state);
        let profile_ev = profile;
        tokio::spawn(async move {
            while let Some(ev) = events.recv().await {
                match ev {
                    AcpEvent::SessionUpdate { session_id, update } => {
                        let sid = session_id.0.as_ref();
                        let (run_id, driver_events) = {
                            let mut st = state_ev.lock().await;
                            let Some(run_id) = st.session_to_run.get(sid).cloned() else {
                                continue;
                            };
                            let mapper = st
                                .mappers
                                .entry(sid.to_string())
                                .or_insert_with(AcpSessionMapper::new);
                            (run_id, mapper.handle_update(update))
                        };
                        for event in driver_events {
                            emit_agent_event(&app_ev, &run_id, &event);
                        }
                    }
                    AcpEvent::PermissionRequest {
                        request_id,
                        session_id,
                        tool_call,
                        options,
                        ..
                    } => {
                        let sid = session_id.0.as_ref();
                        // Resolve ownership and register interactive pending requests
                        // under the same lock so `kill_run` cannot interleave.
                        let decision = {
                            let mut st = state_ev.lock().await;
                            match st.session_to_run.get(sid).and_then(|rid| {
                                st.run_to_session
                                    .get(rid)
                                    .map(|r| (rid.clone(), r.auto_approve))
                            }) {
                                Some((run_id, true)) => Some((run_id, true)),
                                Some((run_id, false)) => {
                                    st.pending_permissions.insert(
                                        request_id.clone(),
                                        PendingPermission {
                                            run_id: run_id.clone(),
                                            session_id: sid.to_string(),
                                            options: options.clone(),
                                        },
                                    );
                                    Some((run_id, false))
                                }
                                None => None,
                            }
                        };

                        match decision {
                            None => {
                                let _ = conn_ev.respond_permission(
                                    &request_id,
                                    RequestPermissionOutcome::Cancelled,
                                );
                            }
                            Some((_, true)) => {
                                let outcome = pick_permission_outcome(&options, true, true)
                                    .unwrap_or(RequestPermissionOutcome::Cancelled);
                                let _ = conn_ev.respond_permission(&request_id, outcome);
                            }
                            Some((run_id, false)) => {
                                let (tool_name, tool_input) = format_permission_tool(&tool_call);
                                emit_agent_event(
                                    &app_ev,
                                    &run_id,
                                    &DriverEvent::PermissionRequest {
                                        request_id,
                                        tool_name,
                                        tool_input,
                                        requires_user_interaction: false,
                                    },
                                );
                            }
                        }
                    }
                    AcpEvent::PromptFinished { session_id, result } => {
                        // Processed in strict FIFO order after all `SessionUpdate`s for this turn.
                        let sid = session_id.0.as_ref();
                        let (run_id, driver_events) = {
                            let mut st = state_ev.lock().await;
                            let Some(run_id) = st.session_to_run.get(sid).cloned() else {
                                continue;
                            };
                            let mapper = st
                                .mappers
                                .entry(sid.to_string())
                                .or_insert_with(AcpSessionMapper::new);
                            let evs = match result {
                                Ok(resp) => mapper.finish_turn(&resp),
                                Err(err) => mapper.finish_turn_error(format_acp_error(
                                    &profile_ev,
                                    "session/prompt",
                                    err,
                                )),
                            };
                            (run_id, evs)
                        };
                        for event in driver_events {
                            emit_agent_event(&app_ev, &run_id, &event);
                        }
                    }
                    AcpEvent::Disconnected { reason } => {
                        let active_runs: Vec<String> = {
                            let mut st = state_ev.lock().await;
                            st.session_to_run.clear();
                            st.starting_runs.clear();
                            st.mappers.clear();
                            st.pending_permissions.clear();
                            st.run_to_session.drain().map(|(rid, _)| rid).collect()
                        };
                        for rid in active_runs {
                            emit_agent_event(
                                &app_ev,
                                &rid,
                                &DriverEvent::Exit {
                                    is_error: true,
                                    cost_usd: None,
                                    error: Some(format!(
                                        "{} process exited: {reason}",
                                        profile_ev.display_name
                                    )),
                                    is_final: true,
                                },
                            );
                        }
                        let mgr_state = app_ev.state::<AgentManagerState>();
                        let mut mgr = mgr_state.0.lock().await;
                        mgr.acp_runtimes
                            .retain(|_, cur| !Arc::ptr_eq(&cur.connector, &conn_ev));
                        break;
                    }
                }
            }
        });

        Ok(runtime)
    }

    pub fn is_alive(&self) -> bool {
        !self.connector.is_terminated()
    }

    /// Best-effort synchronous process termination for `tauri::RunEvent::Exit`.
    pub fn shutdown_sync(&self) {
        if let Ok(mut child) = self.child.try_lock() {
            let _ = child.start_kill();
        }
    }

    pub async fn owns_run(&self, run_id: &str) -> bool {
        let st = self.state.lock().await;
        st.run_to_session.contains_key(run_id) || st.starting_runs.contains_key(run_id)
    }

    /// Pre-registers a run ID in `starting_runs` before handing off from
    /// `AgentManager` cold-start tracking so there is no gap for Stop/`kill_run`.
    pub async fn begin_starting(&self, run_id: &str, already_cancelled: bool) {
        let mut st = self.state.lock().await;
        let entry = st.starting_runs.entry(run_id.to_string()).or_insert(false);
        if already_cancelled {
            *entry = true;
        }
    }

    /// Starts a new session or resumes an existing one, applies the requested
    /// mode, emits `SessionReady`, and submits the initial `session/prompt` turn.
    pub async fn start_session(
        &self,
        app: AppHandle,
        run_id: String,
        folder_path: String,
        resume_session_id: Option<String>,
        permission_mode: Option<String>,
        prompt: String,
    ) -> Result<(), String> {
        {
            let mut st = self.state.lock().await;
            st.starting_runs.entry(run_id.clone()).or_insert(false);
        }

        let result = self
            .start_session_inner(
                app,
                &run_id,
                folder_path,
                resume_session_id,
                permission_mode,
                prompt,
            )
            .await;

        {
            let mut st = self.state.lock().await;
            st.starting_runs.remove(&run_id);
        }
        result
    }

    async fn start_session_inner(
        &self,
        app: AppHandle,
        run_id: &str,
        folder_path: String,
        resume_session_id: Option<String>,
        permission_mode: Option<String>,
        prompt: String,
    ) -> Result<(), String> {
        // Serialize resume against any in-flight history preview / deferred close
        // targeting the same session ID.
        let _session_guard = if let Some(ref rid) = resume_session_id {
            let op_lock = get_session_op_lock(&self.session_ops, rid).await;
            Some(op_lock.lock_owned().await)
        } else {
            None
        };

        if self.is_starting_cancelled(run_id).await {
            emit_cancelled_startup(&app, run_id);
            return Ok(());
        }

        let mcp_servers = build_http_mcp_servers(&app).await;
        let (acp_mode, auto_approve) = self.profile.map_permission_mode(permission_mode.as_deref());
        let is_resume = resume_session_id.is_some();

        let (session_id, current_mode) = if let Some(rid) = resume_session_id {
            let req = ResumeSessionRequest::new(rid.clone(), &folder_path).mcp_servers(mcp_servers);
            let resp =
                tokio::time::timeout(Duration::from_secs(20), self.connector.resume_session(req))
                    .await
                    .map_err(|_| format!("{} session/resume timed out", self.profile.display_name))?
                    .map_err(|e| format_acp_error(&self.profile, "session/resume", e))?;
            let mode = resp.modes.map(|m| m.current_mode_id.0.to_string());
            (rid, mode)
        } else {
            let req = NewSessionRequest::new(&folder_path).mcp_servers(mcp_servers);
            let resp =
                tokio::time::timeout(Duration::from_secs(20), self.connector.new_session(req))
                    .await
                    .map_err(|_| format!("{} session/new timed out", self.profile.display_name))?
                    .map_err(|e| format_acp_error(&self.profile, "session/new", e))?;
            let mode = resp.modes.map(|m| m.current_mode_id.0.to_string());
            (resp.session_id.0.to_string(), mode)
        };

        if self.is_starting_cancelled(run_id).await {
            self.close_session_best_effort(&session_id).await;
            emit_cancelled_startup(&app, run_id);
            return Ok(());
        }

        // Enforce requested permission mode before submitting the prompt.
        // Skip the RPC when the server already confirmed `current_mode_id == acp_mode`;
        // otherwise require explicit confirmation before continuing.
        let needs_set_mode = match current_mode.as_deref() {
            Some(cur) => cur != acp_mode,
            None => is_resume || acp_mode != self.profile.mode_default,
        };
        if needs_set_mode {
            let mode_res = tokio::time::timeout(
                Duration::from_secs(10),
                self.connector
                    .set_session_mode(SetSessionModeRequest::new(session_id.clone(), acp_mode)),
            )
            .await;
            let mode_err = match mode_res {
                Ok(Ok(_)) => None,
                Ok(Err(e)) => Some(format_acp_error(&self.profile, "session/set_mode", e)),
                Err(_) => Some(format!(
                    "{} session/set_mode timed out",
                    self.profile.display_name
                )),
            };
            if let Some(err) = mode_err {
                self.close_session_best_effort(&session_id).await;
                return Err(err);
            }
        }

        // Atomically check startup cancellation, queue the initial prompt, and
        // promote the run so Stop/`kill_run` can never interleave between
        // promotion and prompt submission.
        enum StartupOutcome {
            Started,
            Cancelled,
            PromptFailed(String),
        }

        let outcome = {
            let mut st = self.state.lock().await;
            if st.starting_runs.remove(run_id) == Some(true) {
                StartupOutcome::Cancelled
            } else {
                match self.submit_prompt_turn(session_id.clone(), prompt) {
                    Ok(()) => {
                        if let Some(prev_run) = st
                            .session_to_run
                            .insert(session_id.clone(), run_id.to_string())
                        {
                            if prev_run != run_id {
                                st.run_to_session.remove(&prev_run);
                            }
                        }
                        st.run_to_session.insert(
                            run_id.to_string(),
                            ActiveRun {
                                session_id: session_id.clone(),
                                auto_approve,
                            },
                        );
                        st.mappers
                            .insert(session_id.clone(), AcpSessionMapper::new());
                        emit_agent_event(
                            &app,
                            run_id,
                            &DriverEvent::SessionReady {
                                session_id: session_id.clone(),
                            },
                        );
                        StartupOutcome::Started
                    }
                    Err(err) => StartupOutcome::PromptFailed(err),
                }
            }
        };

        match outcome {
            StartupOutcome::Started => Ok(()),
            StartupOutcome::Cancelled => {
                self.close_session_best_effort(&session_id).await;
                emit_cancelled_startup(&app, run_id);
                Ok(())
            }
            StartupOutcome::PromptFailed(err) => {
                self.close_session_best_effort(&session_id).await;
                Err(err)
            }
        }
    }

    async fn is_starting_cancelled(&self, run_id: &str) -> bool {
        self.state
            .lock()
            .await
            .starting_runs
            .get(run_id)
            .copied()
            .unwrap_or(false)
    }

    async fn close_session_best_effort(&self, session_id: &str) {
        let _ = tokio::time::timeout(
            Duration::from_secs(3),
            self.connector
                .close_session(CloseSessionRequest::new(session_id.to_string())),
        )
        .await;
    }

    /// Sends a follow-up user turn or interrupts (`"\x03"`) an active run.
    pub async fn send_message(
        &self,
        _app: AppHandle,
        run_id: &str,
        content: &str,
    ) -> Result<(), String> {
        let session_id = {
            let mut st = self.state.lock().await;
            if let Some(active) = st.run_to_session.get(run_id) {
                active.session_id.clone()
            } else if let Some(cancelled) = st.starting_runs.get_mut(run_id) {
                if content == "\x03" {
                    *cancelled = true;
                    return Ok(());
                }
                return Err("Session is still starting".to_string());
            } else {
                return Err("Run not found".to_string());
            }
        };

        if content == "\x03" {
            self.connector
                .cancel(session_id)
                .map_err(|e| format_acp_error(&self.profile, "session/cancel", e))?;
            return Ok(());
        }

        self.submit_prompt_turn(session_id, content.to_string())?;
        Ok(())
    }

    /// Drops a logical run from this persistent process, cancelling any pending
    /// permissions / active turn and closing the session on the server.
    pub async fn kill_run(&self, run_id: &str) -> bool {
        let (removed, cancelled_perms) = {
            let mut st = self.state.lock().await;
            if let Some(cancelled) = st.starting_runs.get_mut(run_id) {
                *cancelled = true;
                return true;
            }
            let Some(active) = st.run_to_session.remove(run_id) else {
                return false;
            };
            if st
                .session_to_run
                .get(&active.session_id)
                .map(String::as_str)
                == Some(run_id)
            {
                st.session_to_run.remove(&active.session_id);
                st.mappers.remove(&active.session_id);
            }
            let perm_ids: Vec<String> = st
                .pending_permissions
                .iter()
                .filter(|(_, p)| p.run_id == run_id || p.session_id == active.session_id)
                .map(|(id, _)| id.clone())
                .collect();
            for pid in &perm_ids {
                st.pending_permissions.remove(pid);
            }
            (active.session_id, perm_ids)
        };

        for pid in cancelled_perms {
            let _ = self
                .connector
                .respond_permission(&pid, RequestPermissionOutcome::Cancelled);
        }

        let _ = self.connector.cancel(removed.clone());
        let conn = Arc::clone(&self.connector);
        let state = Arc::clone(&self.state);
        let session_ops = Arc::clone(&self.session_ops);
        tokio::spawn(async move {
            let op_lock = get_session_op_lock(&session_ops, &removed).await;
            let _guard = op_lock.lock().await;
            // Skip closing if a successor run has already resumed this session.
            let is_live = state.lock().await.session_to_run.contains_key(&removed);
            if !is_live {
                let _ = tokio::time::timeout(
                    Duration::from_secs(5),
                    conn.close_session(CloseSessionRequest::new(removed)),
                )
                .await;
            }
        });
        true
    }

    /// Answers a pending interactive permission request owned by `run_id`.
    pub async fn respond_permission(
        &self,
        run_id: &str,
        request_id: &str,
        approved: bool,
    ) -> Result<(), String> {
        let outcome = {
            let mut st = self.state.lock().await;
            let pending = st
                .pending_permissions
                .get(request_id)
                .ok_or_else(|| format!("Permission request not found: {request_id}"))?;
            if pending.run_id != run_id {
                return Err(format!(
                    "Permission request {request_id} does not belong to run {run_id}"
                ));
            }
            let outcome =
                pick_permission_outcome(&pending.options, approved, false).ok_or_else(|| {
                    format!(
                        "{} did not offer a single-use approval option for this request",
                        self.profile.display_name
                    )
                })?;
            st.pending_permissions.remove(request_id);
            outcome
        };

        self.connector
            .respond_permission(request_id, outcome)
            .map_err(|e| format_acp_error(&self.profile, "permission response", e))
    }

    /// Updates permission mode on an active session.
    /// Commits local `auto_approve` only after the remote mode change succeeds.
    pub async fn set_permission_mode(&self, run_id: &str, mode: &str) -> Result<(), String> {
        let (acp_mode, auto_approve) = self.profile.map_permission_mode(Some(mode));
        let session_id = {
            let st = self.state.lock().await;
            st.run_to_session
                .get(run_id)
                .map(|r| r.session_id.clone())
                .ok_or_else(|| "Run not found".to_string())?
        };

        tokio::time::timeout(
            Duration::from_secs(10),
            self.connector
                .set_session_mode(SetSessionModeRequest::new(session_id.clone(), acp_mode)),
        )
        .await
        .map_err(|_| format!("{} session/set_mode timed out", self.profile.display_name))?
        .map_err(|e| format_acp_error(&self.profile, "session/set_mode", e))?;

        let mut st = self.state.lock().await;
        if let Some(active) = st.run_to_session.get_mut(run_id) {
            if active.session_id == session_id {
                active.auto_approve = auto_approve;
            }
        }
        Ok(())
    }

    /// Lists sessions for `folder_path` with client-side path normalization,
    /// cursor pagination, and filtering (handles servers that ignore `cwd`
    /// filtering or emit URI-style `/C:/...` Windows paths).
    pub async fn list_folder_sessions(
        &self,
        folder_path: &str,
    ) -> Result<Vec<SessionInfo>, String> {
        const MAX_PAGES: usize = 20;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        let target = normalize_path_for_compare(folder_path);
        let mut cursor: Option<String> = None;
        let mut seen_cursors: HashSet<String> = HashSet::new();
        let mut seen_sessions: HashSet<String> = HashSet::new();
        let mut matched: Vec<(String, SessionInfo)> = Vec::new();

        for _ in 0..MAX_PAGES {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(format!(
                    "{} session/list timed out",
                    self.profile.display_name
                ));
            }
            let mut req = ListSessionsRequest::new().cwd(std::path::PathBuf::from(folder_path));
            if let Some(c) = cursor.take() {
                req = req.cursor(c);
            }
            let resp = tokio::time::timeout(remaining, self.connector.list_sessions(req))
                .await
                .map_err(|_| format!("{} session/list timed out", self.profile.display_name))?
                .map_err(|e| format_acp_error(&self.profile, "session/list", e))?;

            for s in resp.sessions {
                if normalize_path_for_compare(&s.cwd.to_string_lossy()) != target {
                    continue;
                }
                let sid = s.session_id.0.to_string();
                if !seen_sessions.insert(sid.clone()) {
                    continue;
                }
                let updated = s.updated_at.unwrap_or_default();
                let title = s
                    .title
                    .map(|t| t.trim().to_string())
                    .filter(|t| !t.is_empty());
                matched.push((
                    updated,
                    SessionInfo {
                        session_id: sid,
                        first_prompt: title,
                    },
                ));
            }

            match resp.next_cursor {
                Some(next) if !next.is_empty() && seen_cursors.insert(next.clone()) => {
                    cursor = Some(next);
                }
                _ => break,
            }
        }

        // Most recently updated first (ISO-8601 strings sort chronologically)
        matched.sort_by(|a, b| b.0.cmp(&a.0));
        Ok(matched.into_iter().map(|(_, info)| info).collect())
    }

    /// Loads transcript history via `session/load` replay and closes the
    /// previewed session synchronously unless it is attached to a live run.
    pub async fn load_session_history(
        &self,
        folder_path: &str,
        session_id: &str,
    ) -> Result<Vec<HistoryMessage>, String> {
        let op_lock = get_session_op_lock(&self.session_ops, session_id).await;
        let _session_guard = op_lock.lock().await;

        let req = LoadSessionRequest::new(SessionId::new(session_id), folder_path);
        let (_resp, updates) =
            tokio::time::timeout(Duration::from_secs(20), self.connector.load_session(req))
                .await
                .map_err(|_| format!("{} session/load timed out", self.profile.display_name))?
                .map_err(|e| format_acp_error(&self.profile, "session/load", e))?;

        let history = history_from_session_updates(&updates);

        // Close before returning (and under the per-session lock) so a rapid
        // follow-up `session/resume` on the same session can never race.
        let is_live = self
            .state
            .lock()
            .await
            .session_to_run
            .contains_key(session_id);
        if !is_live {
            self.close_session_best_effort(session_id).await;
        }

        Ok(history)
    }

    fn submit_prompt_turn(&self, session_id: String, prompt: String) -> Result<(), String> {
        let req = PromptRequest::new(
            session_id,
            vec![ContentBlock::Text(TextContent::new(prompt))],
        );
        self.connector
            .submit_prompt(req)
            .map_err(|e| format_acp_error(&self.profile, "session/prompt", e))
    }
}

/// Picks the appropriate ACP `RequestPermissionOutcome` by option `kind`.
///
/// Interactive single-request approval (`allow_broad_fallback == false`) only
/// selects `AllowOnce` and returns `None` rather than silently broadening to
/// `AllowAlways`. Denials select `RejectOnce` or fall back to `Cancelled`
/// (never silently remembering `RejectAlways`).
pub fn pick_permission_outcome(
    options: &[PermissionOption],
    approved: bool,
    allow_broad_fallback: bool,
) -> Option<RequestPermissionOutcome> {
    if approved {
        if let Some(opt) = options
            .iter()
            .find(|o| o.kind == PermissionOptionKind::AllowOnce)
        {
            return Some(RequestPermissionOutcome::Selected(
                SelectedPermissionOutcome::new(opt.option_id.clone()),
            ));
        }
        if allow_broad_fallback {
            if let Some(opt) = options
                .iter()
                .find(|o| o.kind == PermissionOptionKind::AllowAlways)
            {
                return Some(RequestPermissionOutcome::Selected(
                    SelectedPermissionOutcome::new(opt.option_id.clone()),
                ));
            }
        }
        None
    } else if let Some(opt) = options
        .iter()
        .find(|o| o.kind == PermissionOptionKind::RejectOnce)
    {
        Some(RequestPermissionOutcome::Selected(
            SelectedPermissionOutcome::new(opt.option_id.clone()),
        ))
    } else {
        Some(RequestPermissionOutcome::Cancelled)
    }
}

/// Normalizes local paths so Windows paths like `C:\Users\example\repo` and
/// URI-style `/C:/Users/example/repo` compare equal cleanly while preserving
/// native Unix path characters (including literal backslashes and whitespace).
pub fn normalize_path_for_compare(raw: &str) -> String {
    let trimmed = raw.trim();
    let bytes = trimmed.as_bytes();
    let is_windows_drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    let is_uri_windows_drive =
        bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b':';

    if is_windows_drive || is_uri_windows_drive {
        let mut s = trimmed.replace('\\', "/");
        if is_uri_windows_drive {
            s.remove(0);
        }
        // Keep drive root like `C:/` intact while stripping trailing slashes
        while s.len() > 3 && s.ends_with('/') {
            s.pop();
        }
        s.to_lowercase()
    } else {
        let mut s = raw.to_string();
        while s.len() > 1 && s.ends_with('/') {
            s.pop();
        }
        s
    }
}

fn emit_cancelled_startup(app: &AppHandle, run_id: &str) {
    emit_agent_event(
        app,
        run_id,
        &DriverEvent::Exit {
            is_error: false,
            cost_usd: None,
            error: None,
            is_final: true,
        },
    );
}

fn format_acp_error(profile: &AcpAgentProfile, op: &str, err: AcpError) -> String {
    let lower = err.message.to_lowercase();
    if lower.contains("auth") || lower.contains("login") || lower.contains("sign in") {
        format!("{} — {}", err.message, profile.login_hint)
    } else {
        format!("{} {op} failed: {err}", profile.display_name)
    }
}

fn emit_agent_event(app: &AppHandle, run_id: &str, event: &DriverEvent) {
    let _ = app.emit(
        "agent-event",
        serde_json::json!({
            "run_id": run_id,
            "event": event,
        }),
    );
}

async fn build_http_mcp_servers(app: &AppHandle) -> Vec<McpServer> {
    if tokio::net::TcpStream::connect(format!("127.0.0.1:{MCP_SERVER_PORT}"))
        .await
        .is_err()
    {
        return vec![];
    }
    let token = {
        let mcp_state = app.state::<McpServerState>();
        let guard = mcp_state.0.lock().await;
        match guard.as_ref() {
            Some(srv) => srv.token.clone(),
            None => return vec![],
        }
    };
    vec![McpServer::Http(
        McpServerHttp::new(
            "mermaid-code-mcp",
            format!("http://127.0.0.1:{MCP_SERVER_PORT}/mcp"),
        )
        .headers(vec![HttpHeader::new(
            "Authorization",
            format!("Bearer {token}"),
        )]),
    )]
}

fn spawn_acp_process(
    profile: &AcpAgentProfile,
    shell_path: Option<&str>,
) -> Result<tokio::process::Child, String> {
    #[cfg(target_os = "windows")]
    {
        let _ = shell_path;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        let direct = Command::new(profile.command)
            .args(profile.args)
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn();
        match direct {
            Ok(child) => Ok(child),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Command::new("cmd")
                .args(["/c", profile.command])
                .args(profile.args)
                .creation_flags(CREATE_NO_WINDOW)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .kill_on_drop(true)
                .spawn()
                .map_err(|e2| format!("Failed to spawn {}: {e2}", profile.command)),
            Err(e) => Err(format!("Failed to spawn {}: {e}", profile.command)),
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let mut cmd = Command::new(profile.command);
        cmd.args(profile.args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        if let Some(path) = shell_path {
            cmd.env("PATH", path);
        }
        cmd.spawn()
            .map_err(|e| format!("Failed to spawn {}: {e}", profile.command))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_uri_and_windows_paths() {
        assert_eq!(
            normalize_path_for_compare("/C:/Users/example/projects/demo"),
            normalize_path_for_compare(r"C:\Users\example\projects\demo\")
        );
        assert_eq!(
            normalize_path_for_compare("/c:/Users/Example/Repo/"),
            "c:/users/example/repo"
        );
        assert_eq!(
            normalize_path_for_compare("/Users/alice/projects/demo/"),
            "/Users/alice/projects/demo"
        );
        // Unix paths preserve literal backslashes and whitespace
        assert_ne!(
            normalize_path_for_compare(r"/tmp/work\notes"),
            normalize_path_for_compare("/tmp/work/notes")
        );
        assert_ne!(
            normalize_path_for_compare("/tmp/work"),
            normalize_path_for_compare("/tmp/work ")
        );
        assert_eq!(normalize_path_for_compare(r"C:\"), "c:/");
        assert_eq!(normalize_path_for_compare("/C:/"), "c:/");
    }

    #[test]
    fn maps_permission_modes_from_profile() {
        let profile = acp_profile("antigravity").unwrap();
        assert_eq!(
            profile.map_permission_mode(Some("manual")),
            ("default", false)
        );
        assert_eq!(profile.map_permission_mode(None), ("default", false));
        assert_eq!(
            profile.map_permission_mode(Some("acceptEdits")),
            ("accept-edits", false)
        );
        assert_eq!(profile.map_permission_mode(Some("plan")), ("plan", false));
        assert_eq!(profile.map_permission_mode(Some("auto")), ("default", true));
        assert!(acp_profile("claude-code").is_none());
        assert!(acp_profile("codex").is_none());
    }

    #[test]
    fn picks_allow_and_deny_permission_options_by_kind() {
        let options = vec![
            PermissionOption::new("allow", "Allow", PermissionOptionKind::AllowOnce),
            PermissionOption::new("deny", "Deny", PermissionOptionKind::RejectOnce),
        ];
        assert!(matches!(
            pick_permission_outcome(&options, true, false),
            Some(RequestPermissionOutcome::Selected(s)) if s.option_id.0.as_ref() == "allow"
        ));
        assert!(matches!(
            pick_permission_outcome(&options, false, false),
            Some(RequestPermissionOutcome::Selected(s)) if s.option_id.0.as_ref() == "deny"
        ));

        // Interactive approval must NOT silently broaden AllowOnce -> AllowAlways
        let always_only = vec![
            PermissionOption::new("always", "Always", PermissionOptionKind::AllowAlways),
            PermissionOption::new("never", "Never", PermissionOptionKind::RejectAlways),
        ];
        assert!(pick_permission_outcome(&always_only, true, false).is_none());
        // Auto mode explicitly opts in to AllowAlways fallback
        assert!(matches!(
            pick_permission_outcome(&always_only, true, true),
            Some(RequestPermissionOutcome::Selected(s)) if s.option_id.0.as_ref() == "always"
        ));
        // Interactive denial falls back to Cancelled instead of silently remembering RejectAlways
        assert!(matches!(
            pick_permission_outcome(&always_only, false, false),
            Some(RequestPermissionOutcome::Cancelled)
        ));
    }
}

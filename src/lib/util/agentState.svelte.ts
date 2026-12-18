// ── Types ──────────────────────────────────────────────────────────────────────

export interface SelectedCode {
  file: string;
  startLine: number;
  endLine: number;
  symbol?: string;
}

export interface AgentMessage {
  id: string;
  role: 'user' | 'assistant' | 'tool_use' | 'tool_result';
  text: string;
  thinking?: string;
  toolName?: string;
  toolUseId?: string;
  isStreaming?: boolean;
  openedFiles?: string[];
  selectedCode?: SelectedCode[];
  isError?: boolean;
}

export interface SessionEntry {
  sessionId: string;
  firstPrompt: string | null;
}

export interface PermissionRequest {
  requestId: string;
  toolName: string;
  toolInput: unknown;
  requiresUserInteraction: boolean;
}

interface AgentSlice {
  activeRunId: string | null;
  isProcessing: boolean;
  activeSessionId: string | null;
  messages: AgentMessage[];
  pendingPermission: PermissionRequest | null;
  outputTokens: number;
  lastCostUsd: number | null;
  errorMsg: string | null;
  // folderPath → session IDs loaded from Tauri
  folderSessions: Record<string, SessionEntry[]>;
  // True while loadSessions() is in flight (Codex cold start can take a few
  // seconds); drives the session-list loading spinner.
  sessionsLoading: boolean;
}

// ── State ──────────────────────────────────────────────────────────────────────

export const slices = $state<Record<string, AgentSlice>>({});

// run_id → agentId
const runOwner = new Map<string, string>();

function getSlice(agentId: string): AgentSlice {
  if (!slices[agentId]) {
    slices[agentId] = {
      activeRunId: null,
      isProcessing: false,
      activeSessionId: null,
      messages: [],
      pendingPermission: null,
      outputTokens: 0,
      lastCostUsd: null,
      errorMsg: null,
      folderSessions: {} as Record<string, SessionEntry[]>,
      sessionsLoading: false
    };
  }
  return slices[agentId];
}

// ── Mutations ──────────────────────────────────────────────────────────────────

// Preserve a thinking block once it's set for a message id. The live Claude
// stream splits one logical assistant message into a thinking-only event
// followed by text-only events that share the same id and carry no thinking
// (serialized as `null` from Rust's `None`). Replacing the message wholesale on
// id would let those later events wipe the reasoning, which is exactly what hid
// thinking from the live panel (history, which appends per line, was unaffected).
// A later event with its own non-empty thinking still wins. Exported for tests.
export function mergeMessage(prev: AgentMessage | undefined, next: AgentMessage): AgentMessage {
  if (prev && !next.thinking && prev.thinking) {
    return { ...next, thinking: prev.thinking };
  }
  return next;
}

/**
 * Returns true when a persisted `activeSessionId` can be safely discarded as
 * stale: session listing for the current `(agentId, folderPath)` has finished
 * successfully (`loadedSessions` is defined), no run is active for this
 * session, and the ID is absent from the authoritative list.
 */
export function isStaleSessionId(params: {
  activeSessionId: string | null;
  runId: string | null;
  isProcessing: boolean;
  sessionsLoading: boolean;
  loadedSessions: SessionEntry[] | undefined;
}): boolean {
  const { activeSessionId, runId, isProcessing, sessionsLoading, loadedSessions } = params;
  if (!activeSessionId) return false;
  if (runId || isProcessing) return false;
  if (sessionsLoading || loadedSessions === undefined) return false;
  return !loadedSessions.some((s) => s.sessionId === activeSessionId);
}

function upsertMessage(agentId: string, msg: AgentMessage) {
  const slice = getSlice(agentId);
  const idx = slice.messages.findIndex((m) => m.id === msg.id);
  slice.messages =
    idx >= 0
      ? slice.messages.with(idx, mergeMessage(slice.messages[idx], msg))
      : [...slice.messages, msg];
}

// ── Event dispatcher (driver-agnostic) ────────────────────────────────────────

interface RawEvent {
  kind: string;
  session_id?: string;
  id?: string;
  text?: string;
  thinking?: string;
  is_streaming?: boolean;
  is_final?: boolean;
  name?: string;
  input?: unknown;
  tool_use_id?: string;
  content?: string;
  request_id?: string;
  tool_name?: string;
  tool_input?: unknown;
  requires_user_interaction?: boolean;
  output_tokens?: number;
  is_error?: boolean;
  cost_usd?: number;
  error?: string;
}

function dispatch(agentId: string, e: RawEvent) {
  const slice = getSlice(agentId);

  switch (e.kind) {
    case 'session_ready': {
      if (e.session_id) slice.activeSessionId = e.session_id;
      break;
    }
    case 'message': {
      if (e.id !== undefined && e.text !== undefined) {
        upsertMessage(agentId, {
          id: e.id,
          role: 'assistant',
          text: e.text,
          thinking: e.thinking,
          isStreaming: e.is_streaming ?? false
        });
      }
      break;
    }
    case 'tool_use': {
      if (e.id) {
        upsertMessage(agentId, {
          id: e.id,
          role: 'tool_use',
          text: JSON.stringify(e.input, null, 2),
          toolName: e.name
        });
      }
      break;
    }
    case 'tool_result': {
      if (e.tool_use_id) {
        upsertMessage(agentId, {
          id: `result-${e.tool_use_id}`,
          role: 'tool_result',
          text: e.content ?? '',
          toolUseId: e.tool_use_id,
          isError: e.is_error ?? false
        });
      }
      break;
    }
    case 'permission_request': {
      if (e.request_id) {
        slice.pendingPermission = {
          requestId: e.request_id,
          toolName: e.tool_name ?? '',
          toolInput: e.tool_input,
          requiresUserInteraction: e.requires_user_interaction ?? false
        };
      }
      break;
    }
    case 'usage': {
      if (e.output_tokens !== undefined) {
        slice.outputTokens = e.output_tokens;
      }
      break;
    }
    case 'exit': {
      slice.messages = slice.messages.map((m) =>
        m.isStreaming ? { ...m, isStreaming: false } : m
      );
      slice.pendingPermission = null;
      if (e.cost_usd != null) slice.lastCostUsd = e.cost_usd;
      slice.outputTokens = 0;
      if (e.is_error) {
        slice.errorMsg = e.error ?? 'Agent exited with an error.';
      }
      slice.isProcessing = false;
      if (e.is_final) {
        slice.activeRunId = null;
      }
      break;
    }
  }
}

// ── Lifecycle ──────────────────────────────────────────────────────────────────

let _unlisten: (() => void) | null = null;

async function init() {
  if (_unlisten) return;
  const { listen } = await import('@tauri-apps/api/event');
  _unlisten = await listen<{ run_id: string; event: RawEvent }>('agent-event', ({ payload }) => {
    const agentId = runOwner.get(payload.run_id);
    if (!agentId) return;
    dispatch(agentId, payload.event);
  });
}

function registerRun(agentId: string, runId: string) {
  // Invalidate any in-flight history preview so a late reply cannot overwrite
  // or clear the live run's messages.
  historyLoadTokens.delete(agentId);
  runOwner.set(runId, agentId);
  const slice = getSlice(agentId);
  slice.activeRunId = runId;
  slice.isProcessing = true;
  slice.activeSessionId = null;
  slice.messages = [];
  slice.pendingPermission = null;
  slice.outputTokens = 0;
  slice.lastCostUsd = null;
  slice.errorMsg = null;
}

function unregisterRun(runId: string) {
  runOwner.delete(runId);
}

// agentId → number of loadSessions() calls in flight. Several effects fire on an
// agent switch and one of them may return before another that actually has the
// data; a shared boolean would let the fast one clear the spinner (and, if it
// returned empty, hide the list) while a slower call is still fetching. Counting
// keeps the spinner up until ALL in-flight loads finish, and every call still
// runs (so whichever one gets the rows populates the list).
const loadingCounts = new Map<string, number>();

async function loadSessions(agentId: string, folderPath: string) {
  const slice = getSlice(agentId);
  loadingCounts.set(agentId, (loadingCounts.get(agentId) ?? 0) + 1);
  slice.sessionsLoading = true;
  try {
    const { invoke } = await import('@tauri-apps/api/core');
    const ids: { session_id: string; first_prompt: string | null }[] = await invoke(
      'list_folder_sessions',
      { agentType: agentId, folderPath }
    );
    const existing = slice.folderSessions[folderPath] ?? [];
    // Merge: prefer in-memory firstPrompt over null from Tauri (timing / file-not-written-yet)
    const merged: SessionEntry[] = ids.map((s) => {
      const ex = existing.find((e) => e.sessionId === s.session_id);
      return { sessionId: s.session_id, firstPrompt: s.first_prompt ?? ex?.firstPrompt ?? null };
    });
    // Keep injected sessions that Tauri hasn't flushed to disk yet
    for (const ex of existing) {
      if (!merged.find((m) => m.sessionId === ex.sessionId)) {
        merged.unshift(ex);
      }
    }
    slice.folderSessions = { ...slice.folderSessions, [folderPath]: merged };
  } catch {
    // Agent type may not support session listing — leave existing cache
  } finally {
    const n = (loadingCounts.get(agentId) ?? 1) - 1;
    loadingCounts.set(agentId, n);
    if (n <= 0) slice.sessionsLoading = false;
  }
}

function clearMessages(agentId: string) {
  // Invalidate any in-flight history load so a late reply cannot repopulate
  // messages after the view was cleared (e.g. switching to "New session" or
  // auto-clearing a stale persisted session).
  historyLoadTokens.delete(agentId);
  if (slices[agentId]) {
    slices[agentId].messages = [];
    slices[agentId].outputTokens = 0;
    slices[agentId].lastCostUsd = null;
    slices[agentId].errorMsg = null;
  }
}

function injectSession(agentId: string, folderPath: string, entry: SessionEntry) {
  const slice = getSlice(agentId);
  const existing = slice.folderSessions[folderPath] ?? [];
  const prev = existing.find((s) => s.sessionId === entry.sessionId);
  const merged: SessionEntry = {
    sessionId: entry.sessionId,
    firstPrompt: entry.firstPrompt ?? prev?.firstPrompt ?? null
  };
  slice.folderSessions = {
    ...slice.folderSessions,
    [folderPath]: [merged, ...existing.filter((s) => s.sessionId !== entry.sessionId)]
  };
}

// agentId → token of the most recently requested history load; stale loads are discarded
const historyLoadTokens = new Map<string, string>();

async function loadSessionHistory(agentId: string, folderPath: string, sessionId: string) {
  const token = `${folderPath}::${sessionId}`;
  historyLoadTokens.set(agentId, token);
  try {
    const { invoke } = await import('@tauri-apps/api/core');
    const msgs: {
      role: string;
      text: string;
      thinking: string | null;
      tool_name: string | null;
      tool_use_id: string | null;
      opened_files: string[];
      selected_code: {
        file: string;
        start_line: number;
        end_line: number;
        symbol: string | null;
      }[];
      is_error: boolean;
    }[] = await invoke('load_session_history', {
      agentType: agentId,
      folderPath,
      sessionId
    });
    // Discard if a newer load was requested while we were awaiting
    if (historyLoadTokens.get(agentId) !== token) return;
    const slice = getSlice(agentId);
    slice.messages = msgs.map((m, i) => ({
      id: `history-${i}`,
      role: (['user', 'assistant', 'tool_use', 'tool_result'] as const).includes(
        m.role as 'user' | 'assistant' | 'tool_use' | 'tool_result'
      )
        ? (m.role as AgentMessage['role'])
        : ('assistant' as const),
      text: m.text,
      thinking: m.thinking ?? undefined,
      toolName: m.tool_name ?? undefined,
      toolUseId: m.tool_use_id ?? undefined,
      openedFiles: m.opened_files.length > 0 ? m.opened_files : undefined,
      selectedCode:
        m.selected_code.length > 0
          ? m.selected_code.map((s) => ({
              file: s.file,
              startLine: s.start_line,
              endLine: s.end_line,
              symbol: s.symbol ?? undefined
            }))
          : undefined,
      isError: m.is_error
    }));
  } catch {
    if (historyLoadTokens.get(agentId) === token) {
      getSlice(agentId).messages = [];
    }
  }
}

async function deleteSession(agentId: string, folderPath: string, sessionId: string) {
  const { invoke } = await import('@tauri-apps/api/core');
  await invoke('delete_session', { agentType: agentId, folderPath, sessionId });
  const slice = getSlice(agentId);
  const existing = slice.folderSessions[folderPath] ?? [];
  slice.folderSessions = {
    ...slice.folderSessions,
    [folderPath]: existing.filter((s) => s.sessionId !== sessionId)
  };
}

// ── Public API ─────────────────────────────────────────────────────────────────

export const agentState = {
  init,
  registerRun,
  unregisterRun,
  injectSession,
  loadSessions,
  loadSessionHistory,
  deleteSession,
  clearMessages,

  getSlice
};

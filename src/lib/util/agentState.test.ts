import { describe, expect, it, vi } from 'vitest';
import { agentState, isStaleSessionId, mergeMessage, type AgentMessage } from './agentState.svelte';

const invokeMock = vi.fn();
vi.mock('@tauri-apps/api/core', () => ({
  invoke: (...args: unknown[]) => invokeMock(...args)
}));

const msg = (over: Partial<AgentMessage>): AgentMessage => ({
  id: 'm1',
  role: 'assistant',
  text: '',
  ...over
});

describe('mergeMessage', () => {
  it('preserves existing thinking when the incoming message has none', () => {
    // Live Claude stream: a thinking-only assistant event, then text-only
    // events (same id, no thinking) that would otherwise clobber it on upsert.
    const prev = msg({ text: '', thinking: 'reasoning…' });
    const next = msg({ text: 'answer', thinking: undefined });
    const merged = mergeMessage(prev, next);
    expect(merged.thinking).toBe('reasoning…');
    expect(merged.text).toBe('answer');
  });

  it('treats null thinking (Rust None → JSON null) as absent and preserves prev', () => {
    const prev = msg({ thinking: 'reasoning…' });
    const next = msg({ text: 'answer', thinking: null as unknown as undefined });
    expect(mergeMessage(prev, next).thinking).toBe('reasoning…');
  });

  it('lets a new non-empty thinking replace the old one', () => {
    expect(mergeMessage(msg({ thinking: 'old' }), msg({ thinking: 'new' })).thinking).toBe('new');
  });

  it('does not invent thinking when neither side has it', () => {
    expect(mergeMessage(msg({}), msg({ text: 'hi' })).thinking).toBeUndefined();
  });

  it('returns the incoming message untouched when there is no previous one', () => {
    const next = msg({ text: 'hi' });
    expect(mergeMessage(undefined, next)).toBe(next);
  });
});

describe('isStaleSessionId', () => {
  const base = {
    activeSessionId: 'stale-id',
    runId: null,
    isProcessing: false,
    sessionsLoading: false,
    loadedSessions: [] as { sessionId: string; firstPrompt: string | null }[]
  };

  it('returns true when session listing succeeded and activeSessionId is absent', () => {
    expect(isStaleSessionId(base)).toBe(true);
    expect(
      isStaleSessionId({
        ...base,
        loadedSessions: [{ sessionId: 'other-id', firstPrompt: 'hello' }]
      })
    ).toBe(true);
  });

  it('returns false when activeSessionId exists in loadedSessions', () => {
    expect(
      isStaleSessionId({
        ...base,
        loadedSessions: [{ sessionId: 'stale-id', firstPrompt: 'hello' }]
      })
    ).toBe(false);
  });

  it('returns false when activeSessionId is already null', () => {
    expect(isStaleSessionId({ ...base, activeSessionId: null })).toBe(false);
  });

  it('returns false while session listing is still in flight or has not succeeded yet', () => {
    expect(isStaleSessionId({ ...base, sessionsLoading: true })).toBe(false);
    expect(isStaleSessionId({ ...base, loadedSessions: undefined })).toBe(false);
  });

  it('returns false while a run is active', () => {
    expect(isStaleSessionId({ ...base, runId: 'run-1' })).toBe(false);
    expect(isStaleSessionId({ ...base, isProcessing: true })).toBe(false);
  });
});

describe('clearMessages', () => {
  it('invalidates an in-flight loadSessionHistory so a late reply cannot restore old messages', async () => {
    let resolveHistory!: (value: unknown) => void;
    invokeMock.mockReturnValueOnce(
      new Promise((resolve) => {
        resolveHistory = resolve;
      })
    );

    const pending = agentState.loadSessionHistory('claude-code', '/charts', 'stale-session');
    agentState.clearMessages('claude-code');

    resolveHistory([
      {
        role: 'assistant',
        text: 'old transcript',
        thinking: null,
        tool_name: null,
        tool_use_id: null,
        opened_files: [],
        selected_code: [],
        is_error: false
      }
    ]);
    await pending;

    expect(agentState.getSlice('claude-code').messages).toEqual([]);
  });
});

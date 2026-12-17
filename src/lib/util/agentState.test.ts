import { describe, expect, it } from 'vitest';
import { isStaleSessionId, mergeMessage, type AgentMessage } from './agentState.svelte';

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
    liveSessionId: null,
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

  it('returns false while a run is active or matches the live session', () => {
    expect(isStaleSessionId({ ...base, runId: 'run-1' })).toBe(false);
    expect(isStaleSessionId({ ...base, isProcessing: true })).toBe(false);
    expect(isStaleSessionId({ ...base, liveSessionId: 'stale-id' })).toBe(false);
  });
});

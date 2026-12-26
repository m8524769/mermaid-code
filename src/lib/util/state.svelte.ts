import type { State, ValidatedState } from '#lib/types.js';
import { resolve } from '$app/paths';
import type { MermaidConfig } from 'mermaid';
import { untrack } from 'svelte';
import { env } from './env';
import { parse } from './mermaid';
import { readJSON, writeJSON } from './persist.svelte';
import { pakoSerde, serializeState } from './serde';
import { formatJSON } from './util';

export const defaultState: State = {
  code: '',
  grid: true,
  mermaid: '{}',
  panZoom: true,
  rough: false
};

const PREFS_STORE_KEY = 'mermaid-editor-prefs';
const LEGACY_CODE_STORE_KEY = 'codeStore';

type PersistedPrefs = Pick<State, 'mermaid' | 'rough' | 'grid'>;

const isRecord = (v: unknown): v is Record<string, unknown> =>
  v !== null && typeof v === 'object' && !Array.isArray(v);

const parsePrefs = (raw: Record<string, unknown>): PersistedPrefs => {
  let mermaid = defaultState.mermaid;
  if (typeof raw.mermaid === 'string' && raw.mermaid) {
    try {
      if (isRecord(JSON.parse(raw.mermaid))) {
        mermaid = raw.mermaid;
      }
    } catch {
      // Fall back to defaultState.mermaid on invalid JSON
    }
  }
  return {
    mermaid,
    rough: typeof raw.rough === 'boolean' ? raw.rough : defaultState.rough,
    grid: typeof raw.grid === 'boolean' ? raw.grid : defaultState.grid
  };
};

const writePrefs = (prefs: PersistedPrefs): void => {
  try {
    writeJSON(PREFS_STORE_KEY, prefs);
  } catch (error) {
    // Storage can be full; the diagram must still validate and render.
    console.error('Could not save editor preferences to localStorage', error);
  }
};

const loadInitialPrefs = (): PersistedPrefs => {
  const storedPrefs = readJSON<unknown>(PREFS_STORE_KEY, null);
  if (isRecord(storedPrefs)) {
    return parsePrefs(storedPrefs);
  }

  const legacyState = readJSON<unknown>(LEGACY_CODE_STORE_KEY, null);
  if (isRecord(legacyState)) {
    const prefs = parsePrefs(legacyState);
    // Remove the legacy key first so stale diagram code frees quota before writing.
    // Using a dedicated key also keeps older builds from reading a code-less `codeStore`.
    window.localStorage.removeItem(LEGACY_CODE_STORE_KEY);
    writePrefs(prefs);
    return prefs;
  }

  return { mermaid: defaultState.mermaid, rough: defaultState.rough, grid: defaultState.grid };
};

// The single mutable input state; only update() below may write to it.
let lastPersistedPrefs: PersistedPrefs = loadInitialPrefs();
const input = $state<State>({ ...defaultState, ...lastPersistedPrefs });

// inputState is shared externally when exporting via URL, History, etc.
// It is reactive for reads; the read-only type keeps writes inside this
// module, where update() persists and re-validates every change.
export const inputState: Readonly<State> = input;

const validatedStateOf = (state: State): ValidatedState => ({
  ...state,
  editorMode: state.editorMode ?? 'code',
  error: undefined
});

const initialState = $state.snapshot(input) as State;
// Only ever replaced wholesale, so raw (shallow) reactivity is enough.
let validatedCurrent = $state.raw<ValidatedState>(validatedStateOf(initialState));
let processingVersion = 0;

export interface RenderedSvgSnapshot {
  svg: SVGSVGElement;
  width: number;
  height: number;
}

// Snapshot of the rendered SVG taken right before svg-pan-zoom mutates the live DOM,
// so PNG/SVG exports don't need to toggle panZoom and trigger extra re-renders.
let renderedSvg: RenderedSvgSnapshot | null = null;

export const setRenderedSvg = (snapshot: RenderedSvgSnapshot | null): void => {
  renderedSvg = snapshot;
};

export const getRenderedSvg = (): RenderedSvgSnapshot | null => renderedSvg;

const processState = async (state: State) => {
  const processed = validatedStateOf(state);
  // No changes should be done to fields part of `state`.
  if (!state.code.trim()) {
    return processed;
  }
  try {
    const { diagramType } = await parse(state.code);
    processed.diagramType = diagramType;
    JSON.parse(state.mermaid || '{}');
  } catch (error) {
    processed.error = error as Error;
    console.error(error);
  }
  return processed;
};

const persistPrefs = (state: State): void => {
  if (
    state.mermaid === lastPersistedPrefs.mermaid &&
    state.rough === lastPersistedPrefs.rough &&
    state.grid === lastPersistedPrefs.grid
  ) {
    return;
  }
  lastPersistedPrefs = { mermaid: state.mermaid, rough: state.rough, grid: state.grid };
  writePrefs(lastPersistedPrefs);
};

// Persist editor preferences when they change and asynchronously re-validate
// the current input state, publishing the result to `validatedState`.
// Only called from update(), which suppresses dependency tracking.
const persistAndProcess = (): void => {
  const snapshot = $state.snapshot(input) as State;
  persistPrefs(snapshot);
  const version = ++processingVersion;
  void processState(snapshot).then((processed) => {
    if (version !== processingVersion) {
      return;
    }
    // pan/zoom are not validation outputs and may have been changed by
    // updateViewport while we were parsing. Take the live viewport rather than
    // this snapshot's, so a stale pan/zoom can't revert the viewport when the
    // next render restores it.
    const { pan, zoom } = $state.snapshot(input) as State;
    validatedCurrent = { ...processed, pan, zoom };
  });
};

// The single mutation gateway: every update function funnels its writes
// through here. The mutator runs untracked so effects that call an update
// function never subscribe to the input state it reads, and the trailing
// persist + re-validate cannot be forgotten by a new update function.
const update = (mutate: (state: State) => void): void => {
  untrack(() => {
    mutate(input);
    persistAndProcess();
  });
};

// All internal reads should be done via validatedState, but it should not be
// persisted/shared externally.
export const validatedState = {
  get current(): ValidatedState {
    return validatedCurrent;
  }
};

const urlsCurrent = $derived.by(() => {
  const state = $state.snapshot(input) as State;
  const { code } = state;
  const { domain, krokiRendererUrl } = env;
  const origin = domain ? `https://${domain}` : window.location.origin;
  // Read only by the Share dialog, so this pako serialization runs lazily —
  // when the dialog is open, not on every keystroke.
  const serialized = serializeState(state);
  return {
    kroki: krokiRendererUrl ? `${krokiRendererUrl}/mermaid/svg/${pakoSerde.serialize(code)}` : '',
    edit: `${origin}${resolve('/edit')}#${serialized}`
  };
});

export const urls = {
  get current() {
    return urlsCurrent;
  }
};

export const updateCodeStore = (newState: Partial<State>): void => {
  update((state) => {
    Object.assign(state, newState);
  });
};

// Update viewport (pan/zoom) in memory without re-validating or writing to
// localStorage. The diagram is unchanged, so there is nothing to re-parse, and
// per-tab viewports live in fileState rather than across restarts.
// validatedState is intentionally left untouched: nothing reads its pan/zoom
// until the next real update re-snapshots `input`, and a viewport change never
// triggers a re-render. Routing pan/zoom through update() instead would run
// mermaid's parse() on every (throttled) pan frame for no reason.
export const updateViewport = (pan: State['pan'], zoom: State['zoom']): void => {
  untrack(() => {
    input.pan = pan;
    input.zoom = zoom;
  });
};

export const updateCode = (
  code: string,
  {
    resetPanZoom = false,
    pan,
    zoom
  }: {
    resetPanZoom?: boolean;
    pan?: State['pan'];
    zoom?: State['zoom'];
  } = {}
): void => {
  update((state) => {
    if (resetPanZoom) {
      // Apply the target viewport (undefined => reset to fit) in the same
      // update as the code, so the diagram renders once with the correct
      // pan/zoom. Splitting code and pan/zoom into two updates makes View's
      // render guard skip the second (code unchanged), leaving it reset.
      state.pan = pan;
      state.zoom = zoom;
    }
    state.code = code;
  });
};

export const updateConfig = (config: string): void => {
  updateCodeStore({ mermaid: config });
};

export const toggleDarkTheme = (dark: boolean): void => {
  update((state) => {
    const config = JSON.parse(state.mermaid) as MermaidConfig;
    const lightToDark: Record<string, string> = {
      default: 'dark',
      classic: 'classic-dark',
      forest: 'dark',
      neutral: 'dark',
      base: 'dark',
      neo: 'neo-dark',
      redux: 'redux-dark',
      'redux-color': 'redux-dark-color'
    };
    const darkToLight: Record<string, string> = {
      dark: 'default',
      'classic-dark': 'classic',
      'neo-dark': 'neo',
      'redux-dark': 'redux',
      'redux-dark-color': 'redux-color'
    };
    const current = config.theme ?? 'default';
    if (dark && current in lightToDark) {
      config.theme = lightToDark[current] as MermaidConfig['theme'];
    } else if (!dark && current in darkToLight) {
      config.theme = darkToLight[current] as MermaidConfig['theme'];
    }
    state.mermaid = formatJSON(config);
  });
};

// Replaces the whole input state (e.g. when restoring a history entry),
// dropping keys the next state does not define.
export const replaceInputState = (next: State): void => {
  update((state) => {
    for (const key of Object.keys(state)) {
      if (!(key in next)) {
        // eslint-disable-next-line @typescript-eslint/no-dynamic-delete -- full-replace semantics
        delete (state as unknown as Record<string, unknown>)[key];
      }
    }
    Object.assign(state, next);
  });
};

export const verifyState = (): void => {
  update((state) => {
    if (!state.panZoom) {
      state.panZoom = true;
    }
  });
};

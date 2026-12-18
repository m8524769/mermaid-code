import {
  createLanguageService,
  encodeSemanticTokens,
  type DocumentSnapshot,
  type LanguageService,
  type LineSemanticToken
} from '@mermaid-js/language-service';
import {
  completionProvider,
  definitionProvider,
  foldingRangeProvider,
  hoverProvider,
  languageConfiguration,
  referenceProvider,
  renameProvider,
  SEMANTIC_TOKENS_LEGEND,
  snapshotOf,
  watchDiagnostics,
  watchHighlighters
} from '@mermaid-js/language-service-monaco';
import type * as Monaco from 'monaco-editor/editor';
import { activeScheme } from './editorThemes';

// Matches CSS colors used in Mermaid `style`/`classDef` statements: hex
// (#RGB / #RGBA / #RRGGBB / #RRGGBBAA) and rgb()/rgba(). Word-char lookarounds
// avoid matching word-adjacent `#abc`/`myrgb(...)`, invalid `#fffg`, or a
// 6-digit hex as a 3-digit one plus trailing chars.
const COLOR_REGEX =
  '(?<![A-Za-z0-9_])(?:#(?:[0-9a-fA-F]{8}|[0-9a-fA-F]{6}|[0-9a-fA-F]{4}|[0-9a-fA-F]{3})(?![A-Za-z0-9_])|rgba?\\([^)]*\\))';
const COLOR_GLOBAL_REGEX = new RegExp(COLOR_REGEX, 'gi');

// Parse a color literal into Monaco's IColor (channels in the 0..1 range).
const parseColor = (text: string): Monaco.languages.IColor | null => {
  if (text.startsWith('#')) {
    let hex = text.slice(1);
    if (hex.length === 3 || hex.length === 4) {
      hex = [...hex].map((c) => c + c).join('');
    }
    const red = parseInt(hex.slice(0, 2), 16) / 255;
    const green = parseInt(hex.slice(2, 4), 16) / 255;
    const blue = parseInt(hex.slice(4, 6), 16) / 255;
    const alpha = hex.length === 8 ? parseInt(hex.slice(6, 8), 16) / 255 : 1;
    return { red, green, blue, alpha };
  }
  const parts = text
    .slice(text.indexOf('(') + 1, text.lastIndexOf(')'))
    .split(',')
    .map((p) => p.trim());
  if (parts.length < 3 || parts.length > 4 || parts.some((p) => p === '')) {
    return null;
  }
  const [r, g, b, a] = parts;
  const red = Number(r) / 255;
  const green = Number(g) / 255;
  const blue = Number(b) / 255;
  const alpha = a === undefined ? 1 : Number(a);
  // Bail on percentages / malformed channels (e.g. `rgb(100%,0%,0%)`) rather
  // than handing Monaco an IColor with NaN channels, which breaks the swatch.
  if ([red, green, blue, alpha].some(Number.isNaN)) {
    return null;
  }
  return { red, green, blue, alpha };
};

// Format an IColor back to a hex string (adds the alpha byte only when < 1).
const colorToHex = ({ red, green, blue, alpha }: Monaco.languages.IColor): string => {
  const byte = (n: number) =>
    Math.round(n * 255)
      .toString(16)
      .padStart(2, '0');
  const base = `#${byte(red)}${byte(green)}${byte(blue)}`;
  return alpha < 1 ? `${base}${byte(alpha)}` : base;
};

// Upstream `@mermaid-js/diagram-flowchart` lexes CSS color values in `style`/`classDef`
// with top-level rules, splitting `#00ff00` into untokenized `#` + `00` (number) +
// `ff00` (variable) and `rgb(255, 0, 128)` across variable/operator/string.
// Merge valid color literals into single `string` tokens while leaving comments,
// macros/directives, and already-quoted strings untouched.
export const mergeColorSemanticTokens = (
  lines: readonly string[],
  tokens: readonly LineSemanticToken[]
): LineSemanticToken[] => {
  if (tokens.length === 0) {
    return [];
  }

  const byLine = new Map<number, LineSemanticToken[]>();
  for (const token of tokens) {
    let bucket = byLine.get(token.line);
    if (!bucket) {
      bucket = [];
      byLine.set(token.line, bucket);
    }
    bucket.push(token);
  }

  const out: LineSemanticToken[] = [];

  for (let lineIndex = 0; lineIndex < lines.length; lineIndex++) {
    const lineTokens = byLine.get(lineIndex);
    if (!lineTokens || lineTokens.length === 0) {
      continue;
    }
    const lineText = lines[lineIndex];
    COLOR_GLOBAL_REGEX.lastIndex = 0;

    const replacements: LineSemanticToken[] = [];
    const dropped = new Set<LineSemanticToken>();

    for (
      let match = COLOR_GLOBAL_REGEX.exec(lineText);
      match !== null;
      match = COLOR_GLOBAL_REGEX.exec(lineText)
    ) {
      if (!parseColor(match[0])) {
        continue;
      }
      const start = match.index;
      const end = start + match[0].length;
      const overlapping = lineTokens.filter(
        (t) => t.character < end && t.character + t.length > start
      );

      // Flowchart glues a statement-ending `;` into the preceding hex token
      // (e.g. `color:#fff;` -> `"fff;"` variable, `#333;` -> `"333;"` number).
      // Allow splitting off trailing `;` from variable/number tokens only.
      const isTrailingSemicolon = (t: LineSemanticToken) =>
        (t.type === 'variable' || t.type === 'number') &&
        t.character >= start &&
        t.character + t.length > end &&
        /^;+$/.test(lineText.slice(end, t.character + t.length));

      // Only merge tokens the language service actually emitted; leave untokenized
      // regions (e.g. YAML frontmatter), comments, macros/directives, already-clean
      // single string tokens, and partially straddling tokens untouched.
      if (
        overlapping.length === 0 ||
        (overlapping.length === 1 &&
          overlapping[0].type === 'string' &&
          overlapping[0].character === start &&
          overlapping[0].length === end - start) ||
        overlapping.some(
          (t) =>
            t.type === 'comment' ||
            t.type === 'macro' ||
            t.character < start ||
            (t.character + t.length > end && !isTrailingSemicolon(t))
        )
      ) {
        continue;
      }

      let trailingSemicolonLength = 0;
      for (const t of overlapping) {
        dropped.add(t);
        if (t.character + t.length > end) {
          trailingSemicolonLength = t.character + t.length - end;
        }
      }
      replacements.push({
        line: lineIndex,
        character: start,
        length: end - start,
        type: 'string',
        modifiers: []
      });
      if (trailingSemicolonLength > 0) {
        replacements.push({
          line: lineIndex,
          character: end,
          length: trailingSemicolonLength,
          type: 'operator',
          modifiers: []
        });
      }
    }

    if (replacements.length === 0) {
      out.push(...lineTokens);
      continue;
    }

    const merged = [...lineTokens.filter((t) => !dropped.has(t)), ...replacements];
    merged.sort((a, b) => a.character - b.character);
    out.push(...merged);
  }

  return out;
};

let themesDefined = false;

// Register the `mermaid`/`mermaid-dark` Monaco themes before editor creation.
export const defineMermaidThemes = (monacoEditor: typeof Monaco): void => {
  if (themesDefined) return;
  themesDefined = true;
  monacoEditor.editor.defineTheme('mermaid-dark', activeScheme.dark);
  monacoEditor.editor.defineTheme('mermaid', activeScheme.light);
};

// Make Monaco's cmd/ctrl+click "open link" work in the Tauri webview. Monaco's
// default opener uses window.open (a new window), which Tauri blocks, so links
// do nothing. Open the URL via the shell plugin instead.
// registerLinkOpener is global, so register it only once.
let linkOpenerRegistered = false;

// Register the Mermaid v13 language service in Monaco along with desktop extras:
// unified hex/rgb semantic token coloring, Tauri external link opening, inline
// color swatches/picker for `style`/`classDef`, and suppressing blank-document
// UNSUPPORTED_DIAGRAM markers.
export const registerMermaidLanguage = async (
  monacoEditor: typeof Monaco,
  languageId = 'mermaid'
): Promise<{ languageId: string; service: LanguageService; dispose(): void }> => {
  if (!linkOpenerRegistered) {
    linkOpenerRegistered = true;
    monacoEditor.editor.registerLinkOpener({
      async open(resource) {
        const url = resource.toString();
        if (!/^https?:\/\//i.test(url)) return false; // let Monaco handle non-http(s)
        const { open } = await import('@tauri-apps/plugin-shell');
        await open(url);
        return true;
      }
    });
  }

  const service = createLanguageService();
  await service.preload();

  const { languages } = monacoEditor;
  if (!languages.getLanguages().some((lang) => lang.id === languageId)) {
    languages.register({
      id: languageId,
      extensions: ['.mmd', '.mermaid'],
      aliases: ['Mermaid']
    });
  }

  // `@mermaid-js/language-service` emits UNSUPPORTED_DIAGRAM on blank text; suppress
  // those markers on empty/whitespace-only Mermaid models to match state.svelte.ts.
  // Defer the clear to a microtask: Monaco's MarkerService uses MicrotaskEmitter,
  // which clears `_queuedEvents` *after* notifying listeners, so a synchronous
  // `setModelMarkers` inside `onDidChangeMarkers` gets dropped before
  // MarkerDecorationsService sees the removal.
  const clearEmptyMarkers = (uris: readonly Monaco.Uri[]) => {
    for (const uri of uris) {
      const model = monacoEditor.editor.getModel(uri);
      if (!model || model.getLanguageId() !== languageId || model.getValue().trim() !== '') {
        continue;
      }
      if (monacoEditor.editor.getModelMarkers({ owner: languageId, resource: uri }).length > 0) {
        queueMicrotask(() => {
          if (
            !model.isDisposed() &&
            model.getLanguageId() === languageId &&
            model.getValue().trim() === '' &&
            monacoEditor.editor.getModelMarkers({ owner: languageId, resource: model.uri }).length >
              0
          ) {
            monacoEditor.editor.setModelMarkers(model, languageId, []);
          }
        });
      }
    }
  };

  const disposables: Monaco.IDisposable[] = [
    watchHighlighters(monacoEditor, service, languageId),
    languages.setLanguageConfiguration(languageId, languageConfiguration),
    languages.registerCompletionItemProvider(languageId, completionProvider(monacoEditor, service)),
    languages.registerHoverProvider(languageId, hoverProvider(service)),
    languages.registerDefinitionProvider(languageId, definitionProvider(service)),
    languages.registerReferenceProvider(languageId, referenceProvider(service)),
    languages.registerRenameProvider(languageId, renameProvider(service)),
    languages.registerFoldingRangeProvider(languageId, foldingRangeProvider(service)),
    languages.registerDocumentSemanticTokensProvider(languageId, {
      getLegend: () => SEMANTIC_TOKENS_LEGEND,
      provideDocumentSemanticTokens(model) {
        const tokens = snapshotOf(service, model).lineSemanticTokens();
        const merged = mergeColorSemanticTokens(model.getLinesContent(), tokens);
        return { data: Uint32Array.from(encodeSemanticTokens(merged)) };
      },
      releaseDocumentSemanticTokens() {}
    }),
    monacoEditor.editor.onDidChangeMarkers(clearEmptyMarkers),
    watchDiagnostics(monacoEditor, service, languageId),
    languages.registerColorProvider(languageId, {
      provideDocumentColors: (model) => {
        const matches = model.findMatches(COLOR_REGEX, false, true, false, null, false);
        const colors: Monaco.languages.IColorInformation[] = [];
        for (const { range } of matches) {
          const color = parseColor(model.getValueInRange(range));
          if (color) {
            colors.push({ range, color });
          }
        }
        return colors;
      },
      provideColorPresentations: (_model, colorInfo) => [{ label: colorToHex(colorInfo.color) }]
    })
  ];

  return {
    languageId,
    service,
    dispose() {
      for (const disposable of [...disposables].reverse()) {
        disposable.dispose();
      }
    }
  };
};

// Extract the display label range inside a single AST node span, if it has one.
const findLabelRange = (
  snapshot: DocumentSnapshot,
  astId: string,
  range: { start: number; end: number }
): { start: number; end: number } | undefined => {
  const { text } = snapshot;
  let hasMacro = false;

  for (const token of snapshot.semanticTokens()) {
    if (token.range.start < range.start) continue;
    if (token.range.end > range.end) break;

    if (token.type === 'macro') {
      if (snapshot.astAt(token.range.start)[0] === astId) {
        hasMacro = true;
      }
      continue;
    }
    if (token.type !== 'string') continue;

    const raw = text.slice(token.range.start, token.range.end);
    // Skip standalone quote tokens (e.g. stateDiagram's `"` around labels).
    if (raw === '"' || raw === "'") continue;
    // Strip syntactic leading `: ` on unquoted transition/message labels
    // (e.g. `s1 --> s2 : move`, `API->>Reg: Get diagram definition`), while
    // preserving literal leading colons in node or quoted labels (`A[": Warning"]`).
    const prevChar = text[token.range.start - 1];
    const isColonDelimitedMessage =
      (astId.startsWith('e:') || astId.startsWith('m:')) &&
      prevChar !== '"' &&
      prevChar !== "'" &&
      prevChar !== '|';
    const colonLead = isColonDelimitedMessage ? (/^:\s*/.exec(raw)?.[0].length ?? 0) : 0;
    const start = token.range.start + colonLead;
    if (token.range.end > start && snapshot.astAt(start)[0] === astId) {
      return { start, end: token.range.end };
    }
  }

  // Flowchart v11+ shape metadata `W@{ icon: "...", label: "My Worker" }` is
  // tokenized as `macro`; extract the `label` value when present.
  if (hasMacro) {
    const snippet = text.slice(range.start, range.end);
    const match =
      /(?:^|[{,\s])label\s*:\s*(?:"((?:[^"\\]|\\.)*)"|'((?:[^'\\]|\\.)*)'|([^,}\r\n]+))/.exec(
        snippet
      );
    if (match) {
      const quoted = match[1] ?? match[2];
      if (quoted !== undefined) {
        const end = range.start + match.index + match[0].length - 1;
        return { start: end - quoted.length, end };
      }
      const bare = match[3]?.trim();
      if (bare) {
        const colonPos = match[0].indexOf(':');
        const valueOffset = match[0].indexOf(bare, colonPos + 1);
        const start = range.start + match.index + valueOffset;
        return { start, end: start + bare.length };
      }
    }
  }

  return undefined;
};

// Resolve the best source range to select when jumping to a diagram element:
// prefer the element's own display label so typing replaces it in place,
// falling back to the full AST span when the element has no label.
export const resolveRevealRange = (
  snapshot: DocumentSnapshot,
  astId: string
): { start: number; end: number } | undefined => {
  const firstRange = snapshot.rangeOf(astId);
  if (!firstRange) return undefined;

  let bestLabel = findLabelRange(snapshot, astId, firstRange);

  // Mermaid renders a node with its last labelled definition (e.g. `A --> B`
  // followed by `B["Target"]`, or `C["First"]` overridden by `C["Second"]`),
  // while the drawn SVG keeps the first `n:<id>` AST id.
  if (astId.startsWith('n:') && !/@\d+$/.test(astId)) {
    for (let n = 2; ; n++) {
      const mentionId = `${astId}@${n}`;
      const mentionRange = snapshot.rangeOf(mentionId);
      if (!mentionRange) break;
      const mentionLabel = findLabelRange(snapshot, mentionId, mentionRange);
      if (mentionLabel) bestLabel = mentionLabel;
    }
  }

  return bestLabel ?? firstRange;
};

// Jump Monaco to the source span of a rendered Mermaid `data-ast` node.
// Selects single-line spans (preferring the element's label text) so the user
// can edit in place; multi-line fallbacks place the caret on the opening line.
export const revealAstNode = (
  editor: Monaco.editor.IStandaloneCodeEditor,
  service: LanguageService,
  astId: string
): void => {
  const model = editor.getModel();
  if (!model) return;
  const range = resolveRevealRange(snapshotOf(service, model), astId);
  if (!range) return;
  const start = model.getPositionAt(range.start);
  const end = model.getPositionAt(range.end);
  if (start.lineNumber === end.lineNumber) {
    const selection = {
      startLineNumber: start.lineNumber,
      startColumn: start.column,
      endLineNumber: end.lineNumber,
      endColumn: end.column
    };
    editor.setSelection(selection);
    editor.revealRangeInCenterIfOutsideViewport(selection);
  } else {
    editor.setPosition(start);
    editor.revealPositionInCenterIfOutsideViewport(start);
  }
  editor.focus();
};

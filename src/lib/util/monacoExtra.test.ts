import { createLanguageService } from '@mermaid-js/language-service';
import { describe, expect, it } from 'vitest';
import { mergeColorSemanticTokens, resolveRevealRange } from './monacoExtra';

const tokenize = async (code: string) => {
  const ls = createLanguageService();
  await ls.preload();
  const snap = ls.update('test.mmd', code);
  const lines = code.split('\n');
  const merged = mergeColorSemanticTokens(lines, snap.lineSemanticTokens());
  return merged.map((t) => ({
    line: t.line,
    text: lines[t.line].slice(t.character, t.character + t.length),
    type: t.type,
    character: t.character,
    length: t.length
  }));
};

describe('mergeColorSemanticTokens', () => {
  it('merges split hex and rgb color literals in flowchart style/classDef', async () => {
    const code = [
      'flowchart TD',
      '  A[Start] --> B[End]',
      '  style A fill:#ff0000,stroke:#00ff00,color:rgb(255, 0, 128)',
      '  classDef hi fill:#f9f,stroke:#333,color:RGB(10, 20, 30),stroke-width:2px'
    ].join('\n');

    const tokens = await tokenize(code);
    const line2 = tokens.filter((t) => t.line === 2);
    const line3 = tokens.filter((t) => t.line === 3);

    expect(line2.map((t) => [t.text, t.type])).toEqual([
      ['style', 'keyword'],
      ['A', 'node'],
      ['fill', 'variable'],
      ['#ff0000', 'string'],
      [',', 'operator'],
      ['stroke', 'variable'],
      ['#00ff00', 'string'],
      [',', 'operator'],
      ['color', 'variable'],
      ['rgb(255, 0, 128)', 'string']
    ]);

    expect(line3.map((t) => [t.text, t.type])).toEqual([
      ['classDef', 'keyword'],
      ['hi', 'class'],
      ['fill', 'variable'],
      ['#f9f', 'string'],
      [',', 'operator'],
      ['stroke', 'variable'],
      ['#333', 'string'],
      [',', 'operator'],
      ['color', 'variable'],
      ['RGB(10, 20, 30)', 'string'],
      [',', 'operator'],
      ['stroke-width', 'variable'],
      ['2', 'number'],
      ['px', 'variable']
    ]);
  });

  it('merges hex color literals followed by a statement-ending semicolon', async () => {
    const code = [
      'flowchart TD',
      '  classDef api fill:#4A90E2,stroke:#357ABD,color:#fff;',
      '  classDef num fill:#333;',
      '  classDef mixed fill:#00ff00;',
      '  A["#fff;"] --> B'
    ].join('\n');

    const tokens = await tokenize(code);
    expect(tokens.filter((t) => t.line === 1).map((t) => [t.text, t.type])).toEqual([
      ['classDef', 'keyword'],
      ['api', 'class'],
      ['fill', 'variable'],
      ['#4A90E2', 'string'],
      [',', 'operator'],
      ['stroke', 'variable'],
      ['#357ABD', 'string'],
      [',', 'operator'],
      ['color', 'variable'],
      ['#fff', 'string'],
      [';', 'operator']
    ]);
    expect(tokens.filter((t) => t.line === 2).map((t) => [t.text, t.type])).toEqual([
      ['classDef', 'keyword'],
      ['num', 'class'],
      ['fill', 'variable'],
      ['#333', 'string'],
      [';', 'operator']
    ]);
    expect(tokens.filter((t) => t.line === 3).map((t) => [t.text, t.type])).toEqual([
      ['classDef', 'keyword'],
      ['mixed', 'class'],
      ['fill', 'variable'],
      ['#00ff00', 'string'],
      [';', 'operator']
    ]);
    // Quoted label "#fff;" stays a single untouched string token
    expect(tokens.filter((t) => t.line === 4 && t.type === 'string').map((t) => t.text)).toEqual([
      '#fff;'
    ]);
  });

  it('leaves comments, quoted/label strings, directives, and YAML frontmatter untouched', async () => {
    const code = [
      '---',
      'title: Color #ff0000',
      '---',
      '%%{init: {"themeVariables": {"primaryColor": "#00ff00"}}}%%',
      'flowchart TD',
      '  %% color #ff0000 in comment',
      '  A["Issue #404 and rgb(1,2,3)"] --> B[Tag #abc]'
    ].join('\n');

    const tokens = await tokenize(code);
    // YAML frontmatter lines produce no semantic tokens and must not get injected color tokens
    expect(tokens.filter((t) => t.line <= 2)).toEqual([]);
    // Directive stays a single macro token on line 3
    expect(tokens.filter((t) => t.line === 3).map((t) => t.type)).toEqual(['macro']);
    // Comment stays a single comment token on line 5
    expect(tokens.filter((t) => t.line === 5).map((t) => t.type)).toEqual(['comment']);
    // Node labels remain single string tokens without splitting
    const line6Strings = tokens.filter((t) => t.line === 6 && t.type === 'string');
    expect(line6Strings.map((t) => t.text)).toEqual(['Issue #404 and rgb(1,2,3)', 'Tag #abc']);
  });

  it('merges hex prefix in erDiagram style and keeps tokens strictly ordered and non-overlapping', async () => {
    const code = ['erDiagram', '  style A fill:#00ff00,stroke:#ff0000'].join('\n');
    const tokens = await tokenize(code);
    const line1 = tokens.filter((t) => t.line === 1);

    expect(line1.some((t) => t.text === '#00ff00' && t.type === 'string')).toBe(true);
    expect(line1.some((t) => t.text === '#ff0000' && t.type === 'string')).toBe(true);

    for (let i = 1; i < line1.length; i++) {
      expect(line1[i].character).toBeGreaterThanOrEqual(
        line1[i - 1].character + line1[i - 1].length
      );
    }
  });

  it('ignores empty token streams, invalid hex words, and malformed rgb channel syntax', () => {
    expect(mergeColorSemanticTokens(['#ff0000'], [])).toEqual([]);
    const hexWordTokens = [
      { line: 0, character: 1, length: 4, type: 'variable' as const, modifiers: [] }
    ];
    expect(mergeColorSemanticTokens(['#fffg'], hexWordTokens)).toEqual(hexWordTokens);
    for (const invalid of ['rgb(100%,0%,0%)', 'rgb(,,)', 'rgb(1,2,3,4,5)']) {
      const innerLen = invalid.length - 5;
      const tokens = [
        { line: 0, character: 0, length: 3, type: 'variable' as const, modifiers: [] },
        { line: 0, character: 3, length: 1, type: 'operator' as const, modifiers: [] },
        { line: 0, character: 4, length: innerLen, type: 'string' as const, modifiers: [] },
        { line: 0, character: 4 + innerLen, length: 1, type: 'operator' as const, modifiers: [] }
      ];
      expect(mergeColorSemanticTokens([invalid], tokens)).toEqual(tokens);
    }
  });
});

describe('resolveRevealRange', () => {
  const revealText = async (code: string, astId: string) => {
    const ls = createLanguageService();
    await ls.preload();
    const snap = ls.update('reveal.mmd', code);
    const range = resolveRevealRange(snap, astId);
    return range ? code.slice(range.start, range.end) : undefined;
  };

  it('prefers display label text across flowchart nodes, edges, subgraphs, and shape metadata', async () => {
    const code = [
      'flowchart TD',
      '  subgraph SG["Backend Group"]',
      '    A["Start Node"] -->|Go Next| B["Target Node"]',
      '    W@{ icon: "fas:home", label: "My \\"Worker\\"" }',
      '  end',
      '  B --> C[Plain Label]',
      '  C --> D'
    ].join('\n');

    expect(await revealText(code, 's:SG')).toBe('Backend Group');
    expect(await revealText(code, 'n:A')).toBe('Start Node');
    expect(await revealText(code, 'n:B')).toBe('Target Node');
    expect(await revealText(code, 'e:A>B')).toBe('Go Next');
    expect(await revealText(code, 'n:W')).toBe('My \\"Worker\\"');
    expect(await revealText(code, 'n:C')).toBe('Plain Label');
    // Elements without labels fall back to the AST span itself.
    expect(await revealText(code, 'n:D')).toBe('D');
    expect(await revealText(code, 'e:C>D')).toBe('C --> D');
  });

  it('extracts labels cleanly for sequence, class, and state diagrams', async () => {
    const seq = 'sequenceDiagram\n  participant Alice as Alice Smith\n  Alice->>Bob: Hi';
    expect(await revealText(seq, 'p:Alice')).toBe('Alice Smith');
    expect(await revealText(seq, 'm:Alice>Bob')).toBe('Hi');

    const cls = 'classDiagram\n  class Animal["Living Thing"]';
    expect(await revealText(cls, 'n:Animal')).toBe('Living Thing');

    const st = 'stateDiagram-v2\n  state "Long State" as s1\n  s1 --> s2 : move';
    expect(await revealText(st, 'n:s1')).toBe('Long State');
    expect(await revealText(st, 'e:s1>s2')).toBe('move');
  });

  it('resolves labels defined on later node mentions without regressing bare or sequence symbols', async () => {
    const lateFc = [
      'flowchart TD',
      '  A --> B',
      '  A --> W',
      '  B["Target Node"]',
      '  W@{ icon: "fas:home", label: "Worker" }',
      '  C["First"] --> D',
      '  C["Second"]',
      '  E[": Warning"] -->|": Edge"| F'
    ].join('\n');
    expect(await revealText(lateFc, 'n:B')).toBe('Target Node');
    expect(await revealText(lateFc, 'n:W')).toBe('Worker');
    // Multiple labelled definitions: last label wins (matches Mermaid rendering).
    expect(await revealText(lateFc, 'n:C')).toBe('Second');
    // Literal leading colons inside quoted node/edge labels are preserved.
    expect(await revealText(lateFc, 'n:E')).toBe(': Warning');
    expect(await revealText(lateFc, 'e:E>F')).toBe(': Edge');

    const lateState = 'stateDiagram-v2\n  s1 --> s2\n  state "Second" as s2';
    expect(await revealText(lateState, 'n:s2')).toBe('Second');

    // Repeated bare nodes still jump to the first mention.
    const bareFc = 'flowchart TD\n  A --> B\n  B --> C';
    const ls = createLanguageService();
    await ls.preload();
    const snap = ls.update('bare.mmd', bareFc);
    expect(resolveRevealRange(snap, 'n:B')).toEqual(snap.rangeOf('n:B'));

    // Unaliased sequence participants must not pick up message strings.
    const seq = 'sequenceDiagram\n  Alice->>Bob: Hello\n  Bob->>Alice: World';
    expect(await revealText(seq, 'p:Alice')).toBe('Alice');
  });
});

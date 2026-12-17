import type * as Monaco from 'monaco-editor/editor';

// Color schemes for the Monaco `mermaid` editor, kept here so the palette can be
// tweaked or swapped independently. To add a scheme, extend `editorColorSchemes`
// and set MERMAID_EDITOR_SCHEME in `.env`.
export interface EditorColorScheme {
  dark: Monaco.editor.IStandaloneThemeData;
  light: Monaco.editor.IStandaloneThemeData;
}

// Token rules align with `@mermaid-js/language-service`'s semantic token legend
// (keyword, comment, string, number, operator, variable, enumMember, macro,
// function, node, subgraph, class) plus `annotation` from the first-paint
// Monarch grammars.
export const editorColorSchemes = {
  // GitHub Dark/Light Default palette.
  github: {
    dark: {
      base: 'vs-dark',
      inherit: true,
      colors: {},
      rules: [
        { token: 'keyword', foreground: 'ff7b72' },
        { token: 'comment', foreground: '8b949e' },
        { token: 'string', foreground: 'a5d6ff' },
        { token: 'number', foreground: '79c0ff' },
        { token: 'operator', foreground: 'ff7b72' },
        { token: 'variable', foreground: '79c0ff' },
        { token: 'enumMember', foreground: '79c0ff' },
        { token: 'macro', foreground: '8b949e' },
        { token: 'annotation', foreground: '8b949e' },
        { token: 'function', foreground: 'd2a8ff' },
        { token: 'node', foreground: '79c0ff' },
        { token: 'subgraph', foreground: 'd2a8ff' },
        { token: 'class', foreground: 'ffa657' }
      ]
    },
    light: {
      base: 'vs',
      inherit: true,
      colors: {},
      rules: [
        { token: 'keyword', foreground: 'cf222e' },
        { token: 'comment', foreground: '6e7781' },
        { token: 'string', foreground: '0a3069' },
        { token: 'number', foreground: '0550ae' },
        { token: 'operator', foreground: 'cf222e' },
        { token: 'variable', foreground: '0550ae' },
        { token: 'enumMember', foreground: '0550ae' },
        { token: 'macro', foreground: '6e7781' },
        { token: 'annotation', foreground: '6e7781' },
        { token: 'function', foreground: '8250df' },
        { token: 'node', foreground: '0550ae' },
        { token: 'subgraph', foreground: '8250df' },
        { token: 'class', foreground: '953800' }
      ]
    }
  },
  // VS Code Dark+/Light+ palette.
  vscode: {
    dark: {
      base: 'vs-dark',
      inherit: true,
      colors: {},
      rules: [
        { token: 'keyword', foreground: '569cd6' },
        { token: 'comment', foreground: '6a9955' },
        { token: 'string', foreground: 'ce9178' },
        { token: 'number', foreground: 'b5cea8' },
        { token: 'operator', foreground: 'd4d4d4' },
        { token: 'variable', foreground: '9cdcfe' },
        { token: 'enumMember', foreground: '4fc1ff' },
        { token: 'macro', foreground: 'dcdcaa' },
        { token: 'annotation', foreground: 'dcdcaa' },
        { token: 'function', foreground: 'dcdcaa' },
        { token: 'node', foreground: '9cdcfe' },
        { token: 'subgraph', foreground: '4ec9b0' },
        { token: 'class', foreground: '4ec9b0' }
      ]
    },
    light: {
      base: 'vs',
      inherit: true,
      colors: {},
      rules: [
        { token: 'keyword', foreground: '0000ff' },
        { token: 'comment', foreground: '008000' },
        { token: 'string', foreground: 'a31515' },
        { token: 'number', foreground: '098658' },
        { token: 'operator', foreground: '000000' },
        { token: 'variable', foreground: '001080' },
        { token: 'enumMember', foreground: '0070c1' },
        { token: 'macro', foreground: '795e26' },
        { token: 'annotation', foreground: '795e26' },
        { token: 'function', foreground: '795e26' },
        { token: 'node', foreground: '001080' },
        { token: 'subgraph', foreground: '267f99' },
        { token: 'class', foreground: '267f99' }
      ]
    }
  }
} satisfies Record<string, EditorColorScheme>;

// The scheme currently in use, selected at build time via the MERMAID_EDITOR_SCHEME
// env var (see .env). Falls back to vscode when unset or set to an unknown name.
export const activeScheme: EditorColorScheme =
  editorColorSchemes[import.meta.env.MERMAID_EDITOR_SCHEME as keyof typeof editorColorSchemes] ??
  editorColorSchemes.vscode;

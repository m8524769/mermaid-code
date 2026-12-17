import type { MarkerData } from '#lib/types.js';
import { MermaidError } from 'mermaid';

// Convert a 0-based character offset in `code` to Monaco's 1-based line/column.
const offsetToPosition = (code: string, rawOffset: number): { line: number; column: number } => {
  const offset = Math.max(0, Math.min(rawOffset, code.length));
  let line = 1;
  let lastLineStart = 0;
  for (let i = 0; i < offset; i++) {
    if (code.charCodeAt(i) === 10) {
      line++;
      lastLineStart = i + 1;
    }
  }
  return { line, column: offset - lastLineStart + 1 };
};

export const mermaidErrorToMarkers = (error: unknown, code: string): MarkerData[] => {
  if (!(error instanceof MermaidError)) {
    return [];
  }

  const markers: MarkerData[] = [];
  for (const diag of error.diagnostics) {
    if (!diag.range) continue;
    const start = offsetToPosition(code, diag.range.start);
    const end = offsetToPosition(code, Math.max(diag.range.end, diag.range.start));
    markers.push({
      severity: diag.severity === 'warning' ? 4 : 8,
      message: diag.message || error.shortMessage || error.message,
      startLineNumber: start.line,
      startColumn: start.column,
      endLineNumber: end.line,
      endColumn:
        end.line === start.line && end.column <= start.column ? start.column + 1 : end.column
    });
  }

  if (markers.length === 0 && error.line !== undefined) {
    const startColumn = error.column ?? 1;
    markers.push({
      severity: 8,
      message: error.shortMessage || error.message || 'Syntax error',
      startLineNumber: error.line,
      startColumn,
      endLineNumber: error.line,
      endColumn: startColumn + Math.max(1, error.length ?? 1)
    });
  }

  return markers;
};

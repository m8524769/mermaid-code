import { describe, expect, it } from 'vitest';
import { mermaidErrorToMarkers } from './errorHandling';
import { parse } from './mermaid';

describe('mermaidErrorToMarkers', () => {
  it('returns empty array for non-MermaidError values', () => {
    expect(mermaidErrorToMarkers(new Error('generic'), 'flowchart TD\n  A --> B')).toEqual([]);
    expect(mermaidErrorToMarkers('boom', '')).toEqual([]);
  });

  it('maps MermaidError diagnostics offsets to 1-based Monaco markers', async () => {
    const code = 'flowchart TD\n  A[unclosed\n  B --> C';
    let caught: unknown;
    try {
      await parse(code);
    } catch (error) {
      caught = error;
    }

    const markers = mermaidErrorToMarkers(caught, code);
    expect(markers.length).toBeGreaterThan(0);
    expect(markers[0]).toMatchObject({
      severity: 8,
      startLineNumber: 2,
      startColumn: 4
    });
    expect(markers[0].endColumn).toBeGreaterThan(markers[0].startColumn);
  });

  it('handles zero-width end-of-text syntax errors', async () => {
    const code = 'flowchart TD\n  A --> ';
    let caught: unknown;
    try {
      await parse(code);
    } catch (error) {
      caught = error;
    }

    const markers = mermaidErrorToMarkers(caught, code);
    expect(markers.length).toBeGreaterThan(0);
    expect(markers[0].startLineNumber).toBe(2);
    expect(markers[0].endColumn).toBeGreaterThan(markers[0].startColumn);
  });
});

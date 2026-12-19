import { describe, expect, it } from 'vitest';
import { getSampleDiagrams, renderAscii } from './mermaid';

describe('getSampleDiagrams', () => {
  const samples = getSampleDiagrams();

  it('should return at least one example per diagram', () => {
    expect(Object.keys(samples).length).toBeGreaterThan(0);
    for (const [, { name, examples }] of Object.entries(samples)) {
      expect(examples.length, `${name} should have at least one example`).toBeGreaterThan(0);
      for (const example of examples) {
        expect(example.title, `${name} has an example without a title`).toBeTruthy();
        expect(example.code, `${name} example "${example.title}" has no code`).toBeTruthy();
      }
    }
  });

  it('should list the default example first', () => {
    for (const [, { name, examples }] of Object.entries(samples)) {
      expect(examples[0].isDefault, `${name} should have its default example first`).toBe(true);
    }
  });
});

describe('renderAscii', () => {
  const sample = 'flowchart LR\n  A[Client] --> B[Server]';

  it('renders unicode box-drawing characters by default', async () => {
    const res = await renderAscii({}, sample, { charset: 'unicode', padding: 'compact' });
    expect(res.text).toContain('┌');
    expect(res.text).toContain('Client');
    expect(res.text).toContain('Server');
    expect(res.columns).toBeGreaterThan(0);
    expect(res.rows).toBe(3);
  });

  it('switches between ascii charset and roomy padding', async () => {
    const res = await renderAscii({}, sample, { charset: 'ascii', padding: 'roomy' });
    expect(res.text).toContain('+');
    expect(res.text).not.toContain('┌');
    expect(res.rows).toBeGreaterThan(3);
  });
});

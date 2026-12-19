import { diagramData } from '@mermaid-js/examples';
import mermaid from '@mermaid-js/mermaid-max';
import type { MermaidConfig, RenderResult, TextRenderResult } from 'mermaid';
import { canonicalDiagramId } from './diagramTypes';
import { ICON_PACKS } from './iconPacks';

// Register the bundled Iconify packs (see iconPacks.ts) with Mermaid for both
// icon shapes (`@{ icon: "pack:name" }`), architecture diagrams, and inline
// `fa:fa-*` labels (v13 embeds icons directly into SVGs, including exports).
// Bundled for offline use; each loader is lazy so Vite splits each pack out.
mermaid.registerIconPacks(
  ICON_PACKS.flatMap(({ prefixes, loader }) => prefixes.map((name) => ({ name, loader })))
);

export const render = (config: MermaidConfig, code: string, id: string): Promise<RenderResult> =>
  mermaid.render(id, code, { config });

export type AsciiCharset = 'unicode' | 'ascii';
export type AsciiPadding = 'compact' | 'roomy';

export const renderAscii = (
  config: MermaidConfig,
  code: string,
  options: { charset: AsciiCharset; padding: AsciiPadding }
): Promise<TextRenderResult> =>
  mermaid.render('ascii-preview', code, {
    format: 'ascii',
    config: {
      ...config,
      ascii: {
        ...config.ascii,
        charset: options.charset,
        padding: options.padding
      }
    }
  });

export const parse = (code: string) => mermaid.parse(code);

type DiagramDefinition = (typeof diagramData)[number];

export type SampleExample = DiagramDefinition['examples'][number];

const isValidDiagram = (diagram: DiagramDefinition): diagram is Required<DiagramDefinition> => {
  return Boolean(diagram.name && diagram.examples && diagram.examples.length > 0);
};

export const getSampleDiagrams = (): Record<
  string,
  { name: string; examples: SampleExample[] }
> => {
  const samples: Record<string, { name: string; examples: SampleExample[] }> = {};
  for (const diagram of diagramData.filter((d) => isValidDiagram(d))) {
    // The default example comes first, so it is loaded when clicking the
    // diagram name and shown at the top of the example dropdown.
    samples[canonicalDiagramId(diagram.id)] = {
      name: diagram.name.replace(/ (Diagram|Chart|Graph)/, ''),
      examples: [...diagram.examples].sort(
        (a, b) => Number(b.isDefault ?? false) - Number(a.isDefault ?? false)
      )
    };
  }
  return samples;
};

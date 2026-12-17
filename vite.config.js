import { fileURLToPath } from 'node:url';
import adapter from '@sveltejs/adapter-static';
import { vitePreprocess } from '@sveltejs/vite-plugin-svelte';
import tailwindcss from '@tailwindcss/vite';
import { sveltekit } from '@sveltejs/kit/vite';
import { paraglideVitePlugin } from '@inlang/paraglide-js';
import { FileSystemIconLoader } from 'unplugin-icons/loaders';
import Icons from 'unplugin-icons/vite';
import { defineConfig } from 'vite';
import devtoolsJson from 'vite-plugin-devtools-json';

/**
 * HMR creates state inconsistencies, so we always reload the page.
 * @type {import('vite').PluginOption} PluginOption
 */
const alwaysFullReload = {
  name: 'always-full-reload',
  handleHotUpdate({ server }) {
    server.ws.send({ type: 'full-reload' });
    return [];
  }
};

const mermaidConfigSchemaPath = fileURLToPath(
  new URL(
    './dist/generated/config-schema.gen.js',
    import.meta.resolve('@mermaid-js/language-service/package.json')
  )
);

export default defineConfig({
  plugins: [
    tailwindcss(),
    sveltekit({
      preprocess: [vitePreprocess()],
      adapter: adapter({ pages: 'dist', fallback: '404.html' })
    }),

    paraglideVitePlugin({
      project: './project.inlang',
      outdir: './src/lib/paraglide',
      emitTsDeclarations: true,
      // Tauri SPA: resolve locale from localStorage (persisted by setLocale),
      // fall back to the browser's preferred language, then the base locale.
      strategy: ['localStorage', 'preferredLanguage', 'baseLocale']
    }),
    Icons({
      compiler: 'svelte',
      customCollections: {
        custom: FileSystemIconLoader('./static/icons')
      }
    }),
    alwaysFullReload,
    devtoolsJson()
  ],
  envPrefix: 'MERMAID_',
  server: {
    port: 3000,
    host: true,
    watch: {
      // Cargo locks loaded DLLs on Windows; Tauri handles Rust rebuilds itself.
      ignored: ['**/src-tauri/target/**']
    }
  },
  preview: { port: 3000, host: true },
  build: { license: { fileName: 'third-party-licenses.md' } },
  resolve: {
    // Expose `@mermaid-js/language-service`'s bundled Mermaid v13 config schema
    // offline (shares its existing lazy chunk with the language service).
    alias: {
      'virtual:mermaid-config-schema': mermaidConfigSchemaPath
    },
    // Vitest otherwise resolves Svelte's server build, where $effect is a no-op.
    ...(process.env.VITEST ? { conditions: ['browser'] } : {})
  },
  test: {
    // Unit tests are pure logic; anything DOM-related belongs in E2E (tests/**).
    environment: 'node',
    // in-source testing
    includeSource: ['src/**/*.{js,ts,svelte}'],
    // Ignore E2E tests
    exclude: [
      'tests/**/*',
      '**/node_modules/**',
      '**/dist/**',
      '**/.{idea,git,cache,output,temp}/**',
      '**/{karma,rollup,webpack,vite,vitest,jest,ava,babel,nyc,cypress,tsup,build,eslint,prettier}.config.*'
    ],
    coverage: {
      exclude: ['src/mocks', '.svelte-kit', 'src/**/*.test.ts'],
      reporter: ['text', 'json', 'html', 'lcov']
    }
  }
});

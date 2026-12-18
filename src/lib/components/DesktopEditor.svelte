<script lang="ts">
  import { m } from '#lib/paraglide/messages.js';
  import type { EditorProps } from '#lib/types.js';
  import { inputState, updateCodeStore, validatedState } from '#lib/util/state.svelte.js';
  import { fileState } from '#lib/util/fileState.svelte.js';
  import { saveFileAs } from '#lib/util/fileSystem.js';
  import {
    defineMermaidThemes,
    registerMermaidLanguage,
    revealAstNode
  } from '#lib/util/monacoExtra.js';
  import type { LanguageService } from '@mermaid-js/language-service';
  import debounce from 'lodash-es/debounce';
  import { mode } from 'mode-watcher';
  import * as monaco from 'monaco-editor/editor';
  import 'monaco-editor/features/register.all';
  // Work around monaco-editor 0.57+'s features/register.all omitting documentSemanticTokens
  // (needed for Mermaid v13 semantic highlighting).
  import 'monaco-editor/editor/contrib/semanticTokens/browser/documentSemanticTokens';
  import { jsonDefaults } from 'monaco-editor/languages/features/json/register';
  import monacoEditorWorker from 'monaco-editor/editor/editor.worker?worker';
  import monacoJsonWorker from 'monaco-editor/languages/features/json/json.worker?worker';
  import { initVimMode, VimMode } from 'monaco-vim';
  import { onMount } from 'svelte';
  import ExclamationCircleIcon from '~icons/material-symbols/error-outline-rounded';
  import CheckIcon from '~icons/material-symbols/check-rounded';
  import CopyIcon from '~icons/material-symbols/content-copy-outline-rounded';

  const { onUpdate }: EditorProps = $props();
  const debouncedOnUpdate = debounce((text: string) => onUpdate(text), 100);

  let divElement: HTMLDivElement | undefined = $state();
  let editor: monaco.editor.IStandaloneCodeEditor | undefined;
  let mermaidService: LanguageService | undefined;
  let pendingRevealAstId: string | undefined;

  export const revealAst = (astId: string): void => {
    if (!editor || !mermaidService) return;
    if (validatedState.current.editorMode !== 'code' || editor.getModel() === jsonModel) {
      debouncedOnUpdate.flush();
      pendingRevealAstId = astId;
      updateCodeStore({ editorMode: 'code' });
      return;
    }
    revealAstNode(editor, mermaidService, astId);
  };

  let errorMessageCopied = $state(false);
  const copyErrorMessage = async () => {
    try {
      await navigator.clipboard.writeText(validatedState.current.error?.toString() ?? '');
      errorMessageCopied = true;
      setTimeout(() => (errorMessageCopied = false), 1000);
    } catch {
      // clipboard unavailable — ignore
    }
  };

  // Characters that can form Fira Code arrow/link ligatures in Mermaid
  // (--> -.-> ==> ->> --|> <--> ~~~ ...). Used to locate the ligature run
  // under the caret so it can be temporarily "un-ligated" while editing.
  const LIGATURE_CHARS = new Set(['-', '=', '<', '>', '.', '~', '|']);

  // Returns the range of the contiguous ligature-character run touching the
  // caret, or null when the caret isn't on such a run (or it's a single char
  // that can't ligate). Columns are Monaco's 1-based positions.
  const computeLigatureRange = (
    model: monaco.editor.ITextModel,
    position: monaco.Position
  ): monaco.Range | null => {
    const line = model.getLineContent(position.lineNumber);
    const isLig = (i: number) => i >= 0 && i < line.length && LIGATURE_CHARS.has(line[i]);
    const left = position.column - 2; // char left of caret (0-based)
    const right = position.column - 1; // char right of caret (0-based)
    if (!isLig(left) && !isLig(right)) return null;
    let start = isLig(right) ? right : left;
    let end = start;
    while (isLig(start - 1)) start--;
    while (isLig(end + 1)) end++;
    if (end - start + 1 < 2) return null; // a single char can't form a ligature
    return new monaco.Range(position.lineNumber, start + 1, position.lineNumber, end + 2);
  };

  // Monaco font stack: Fira Code (self-hosted, see app.css @font-face) with mono
  // fallbacks. On Chinese systems, add a Windows CJK UI font so editor CJK skips
  // the generic `monospace` (which Windows maps to SimSun/MingLiU serifs). Keyed
  // off the OS language, not the in-app UI toggle, so Japanese/Korean aren't
  // forced through a Chinese face.
  const osLang = navigator.language.toLowerCase();
  let cjkFallback = '';
  if (osLang.startsWith('zh')) {
    const traditional =
      osLang.includes('hant') ||
      osLang.startsWith('zh-tw') ||
      osLang.startsWith('zh-hk') ||
      osLang.startsWith('zh-mo');
    cjkFallback = traditional ? "'Microsoft JhengHei', " : "'Microsoft YaHei', ";
  }
  const editorFontFamily = `'Fira Code', ui-monospace, Menlo, Consolas, ${cjkFallback}monospace`;

  let editorOptions = {
    fixedOverflowWidgets: true,
    minimap: {
      enabled: false
    },
    overviewRulerLanes: 0,
    glyphMargin: false,
    lineNumbersMinChars: 4,
    fontFamily: editorFontFamily,
    fontLigatures: true,
    // Enable Mermaid language-service semantic highlighting. Default is
    // 'configuredByTheme'; forcing true keeps it on regardless of theme.
    'semanticHighlighting.enabled': true
  } satisfies monaco.editor.IStandaloneEditorConstructionOptions;
  let currentText = '';
  let isUpdatingFromState = false;
  let isTyping = false;
  let typingTimer: ReturnType<typeof setTimeout> | null = null;
  let showError = $state(false);

  const showErrorDebounced = debounce(() => {
    showError = true;
  }, 3000);

  $effect(() => {
    if (validatedState.current.error) {
      showErrorDebounced();
    } else {
      showErrorDebounced.cancel();
      showError = false;
    }
    return () => {
      showErrorDebounced.cancel();
    };
  });

  const VIM_MODE_KEY = 'mermaid-vim-mode';
  let vimEnabled = $state(localStorage.getItem(VIM_MODE_KEY) === 'true');
  let vimStatusBarElement: HTMLDivElement | undefined = $state();
  let vimAdapter: ReturnType<typeof initVimMode> | undefined;

  const applyVimMode = (enabled: boolean) => {
    if (!editor) return;
    if (enabled && !vimAdapter) {
      vimAdapter = initVimMode(editor, vimStatusBarElement);

      // Bridge vim yank to system clipboard by overriding the unnamed register
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      const Vim = (VimMode as any).Vim;
      if (Vim) {
        const clipboardRegister = {
          text: '',
          linewise: false,
          blockwise: false,
          setText(text: string, linewise: boolean, blockwise: boolean) {
            this.text = text;
            this.linewise = linewise ?? false;
            this.blockwise = blockwise ?? false;
            void navigator.clipboard.writeText(text);
          },
          pushText(text: string, linewise: boolean) {
            this.setText(text, linewise, false);
          },
          clear() {
            this.text = '';
          },
          toString() {
            return this.text;
          }
        };
        // Override unnamed register (") so y/d/c all write to system clipboard
        try {
          // eslint-disable-next-line @typescript-eslint/no-explicit-any
          const ctrl =
            (Vim as any).getVimGlobalState_?.()?.registerController ??
            (Vim as any).vimGlobalState?.registerController;
          if (ctrl) {
            ctrl.unnamedRegister = clipboardRegister;
            ctrl.registers['"'] = clipboardRegister;
          }
        } catch {
          /* ignore */
        }
        try {
          Vim.defineRegister('+', clipboardRegister);
        } catch {
          /* already defined */
        }
        try {
          Vim.defineRegister('*', clipboardRegister);
        } catch {
          /* already defined */
        }
        // H → ^ (first non-blank), L → $ (end of line)
        for (const m of ['normal', 'visual', 'operator']) {
          Vim.map('H', '^', m);
          Vim.map('L', '$', m);
        }
        Vim.map('jk', '<Esc>', 'insert');
      }
      (VimMode as any).Vim?.defineEx('write', 'w', () => {
        const activeTab = fileState.tabs.find((t) => t.id === fileState.activeTabId);
        if (activeTab && !activeTab.isDraft) {
          void fileState.saveTab(activeTab.id);
        } else {
          // Draft tab or no tab — trigger Save As
          const now = new Date();
          const pad = (n: number) => String(n).padStart(2, '0');
          const date = `${now.getFullYear()}-${pad(now.getMonth() + 1)}-${pad(now.getDate())}`;
          const time = `${pad(now.getHours())}.${pad(now.getMinutes())}.${pad(now.getSeconds())}`;
          const defaultName = `Diagram ${date} at ${time}.mmd`;
          void saveFileAs(inputState.code, defaultName).then((handle) => {
            if (handle) {
              fileState.clearDraft();
              void fileState.openFile(handle.path);
            }
          });
        }
      });
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      (VimMode as any).Vim?.defineEx('quit', 'q', () => {
        const activeTab = fileState.tabs.find((t) => t.id === fileState.activeTabId);
        if (activeTab && !activeTab.isDraft) {
          void fileState.closeTab(activeTab.id);
        } else if (!activeTab || activeTab.isDraft) {
          // On draft: close the window if no real tabs, otherwise do nothing
          const hasRealTabs = fileState.tabs.some((t) => !t.isDraft);
          if (!hasRealTabs) {
            void import('@tauri-apps/api/window').then(({ getCurrentWindow }) =>
              getCurrentWindow().close()
            );
          }
        }
      });
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      (VimMode as any).Vim?.defineEx('wq', 'wq', async () => {
        const activeTab = fileState.tabs.find((t) => t.id === fileState.activeTabId);
        if (activeTab && !activeTab.isDraft) {
          await fileState.saveTab(activeTab.id);
          void fileState.closeTab(activeTab.id);
        } else {
          // Draft tab — Save As then clear draft
          const now = new Date();
          const pad = (n: number) => String(n).padStart(2, '0');
          const date = `${now.getFullYear()}-${pad(now.getMonth() + 1)}-${pad(now.getDate())}`;
          const time = `${pad(now.getHours())}.${pad(now.getMinutes())}.${pad(now.getSeconds())}`;
          const defaultName = `Diagram ${date} at ${time}.mmd`;
          const handle = await saveFileAs(inputState.code, defaultName);
          if (handle) {
            fileState.clearDraft();
            void fileState.openFile(handle.path);
          }
        }
      });
    } else if (!enabled && vimAdapter) {
      vimAdapter.dispose();
      vimAdapter = undefined;
    }
    editor.updateOptions({ lineNumbers: enabled ? 'relative' : 'on' });
  };

  const toggleVimMode = () => {
    vimEnabled = !vimEnabled;
    localStorage.setItem(VIM_MODE_KEY, String(vimEnabled));
    applyVimMode(vimEnabled);
  };

  const applyEditorTheme = (currentMode: typeof mode.current) => {
    if (!editor) return;
    monaco.editor.setTheme(`mermaid${currentMode === 'dark' ? '-dark' : ''}`);
  };

  $effect(() => {
    applyEditorTheme(mode.current);
  });

  const jsonModel = monaco.editor.createModel(
    '',
    'json',
    monaco.Uri.parse('internal://config.json')
  );
  // Start models in plaintext while the Mermaid language service preloads;
  // upgraded to handle.languageId once registerMermaid() resolves.
  let mermaidLanguageId = 'plaintext';

  // Default mermaid model for draft mode (no active tab)
  const defaultMermaidModel = monaco.editor.createModel(
    '',
    mermaidLanguageId,
    monaco.Uri.parse('internal://mermaid.mmd')
  );
  // Per-tab models: each tab gets its own model so undo history is isolated
  const tabModels = new Map<string, monaco.editor.ITextModel>();

  const getOrCreateTabModel = (tabId: string, code: string): monaco.editor.ITextModel => {
    let model = tabModels.get(tabId);
    if (!model) {
      model = monaco.editor.createModel(code, mermaidLanguageId);
      tabModels.set(tabId, model);
    }
    return model;
  };

  const getMermaidModel = (): monaco.editor.ITextModel => {
    const activeTabId = fileState.activeTabId;
    if (activeTabId) {
      // Use the tab's actual code (not validatedState.current.code which may be stale during async processState)
      const tabCode =
        fileState.tabs.find((t) => t.id === activeTabId)?.code ?? validatedState.current.code;
      return getOrCreateTabModel(activeTabId, tabCode);
    }
    return defaultMermaidModel;
  };

  onMount(() => {
    self.MonacoEnvironment = {
      getWorker(_, label) {
        if (label === 'json') {
          return new monacoJsonWorker();
        }
        return new monacoEditorWorker();
      }
    };

    if (!divElement) {
      throw new Error('divEl is undefined');
    }

    defineMermaidThemes(monaco);
    editor = monaco.editor.create(divElement, editorOptions);

    let disposed = false;
    let languageRegistration: monaco.IDisposable | undefined;

    // Load the bundled Mermaid v13 JSON schema offline for the Config tab
    // (the remote mermaid.js.org schema URL returns 404 and is blocked by Tauri CSP).
    void import('virtual:mermaid-config-schema')
      .then(({ configSchema }) => {
        if (disposed) return;
        jsonDefaults.setDiagnosticsOptions({
          validate: true,
          enableSchemaRequest: false,
          schemas: [
            {
              fileMatch: ['config.json'],
              uri:
                typeof configSchema.$id === 'string'
                  ? configSchema.$id
                  : 'internal://mermaid-config.schema.json',
              schema: configSchema
            }
          ]
        });
      })
      .catch((error: unknown) => console.error('Failed to load Mermaid config schema', error));

    // Monaco measures glyph width at creation time. If Fira Code finishes
    // loading afterwards (FOUT), remeasure so the cursor/selection stay aligned.
    void document.fonts.ready.then(() => monaco.editor.remeasureFonts());

    // Temporarily disable ligatures on the arrow/link under the caret so its
    // individual characters are visible while editing. Monaco draws the caret
    // as an overlay on top of the ligature glyph, so without this the raw
    // characters (e.g. --> ) stay hidden. An inline decoration forces a span
    // boundary + `font-variant-ligatures: none` on just that run (see app.css).
    const ligatureDecorations = editor.createDecorationsCollection();
    let lastLigatureKey = '';
    const updateLigatureDecoration = () => {
      const model = editor?.getModel();
      const position = editor?.getPosition();
      const range =
        model &&
        position &&
        model.getLanguageId() === mermaidLanguageId &&
        mermaidLanguageId !== 'plaintext'
          ? computeLigatureRange(model, position)
          : null;
      const key = range ? range.toString() : '';
      if (key === lastLigatureKey) return; // avoid churn while moving within the same run
      lastLigatureKey = key;
      ligatureDecorations.set(
        range ? [{ range, options: { inlineClassName: 'monaco-no-ligatures' } }] : []
      );
    };

    // Keep the editor usable immediately while Mermaid language facets preload.
    void registerMermaidLanguage(monaco)
      .then((handle) => {
        if (disposed) {
          handle.dispose();
          return;
        }
        languageRegistration = handle;
        mermaidService = handle.service;
        mermaidLanguageId = handle.languageId;
        if (!defaultMermaidModel.isDisposed()) {
          monaco.editor.setModelLanguage(defaultMermaidModel, handle.languageId);
        }
        for (const model of tabModels.values()) {
          if (!model.isDisposed()) {
            monaco.editor.setModelLanguage(model, handle.languageId);
          }
        }
        updateLigatureDecoration();
      })
      .catch((error: unknown) => console.error('Failed to load Mermaid language support', error));
    editor.onDidChangeCursorPosition(updateLigatureDecoration);
    // Decorations are stored on the model, so clear ours while the outgoing
    // model is still attached (onWillChangeModel fires before detach) —
    // otherwise the run lingers un-ligated on that model and reappears when the
    // tab is switched back to. Then recompute for the newly attached model.
    editor.onWillChangeModel(() => {
      ligatureDecorations.clear();
      lastLigatureKey = '';
    });
    editor.onDidChangeModel(updateLigatureDecoration);

    editor.addAction({
      id: 'file-save',
      label: m.editor_save_file(),
      keybindings: [monaco.KeyMod.CtrlCmd | monaco.KeyCode.KeyS],
      run: () => {
        const activeTab = fileState.tabs.find((t) => t.id === fileState.activeTabId);
        if (activeTab?.isDraft) {
          void fileState.saveDraft();
        } else if (fileState.activeTabId) {
          void fileState.saveTab(fileState.activeTabId);
        }
      }
    });
    editor.addAction({
      id: 'file-save-as',
      label: m.editor_save_file_as(),
      keybindings: [monaco.KeyMod.CtrlCmd | monaco.KeyMod.Shift | monaco.KeyCode.KeyS],
      run: () => {
        const tab = fileState.tabs.find((t) => t.id === fileState.activeTabId);
        if (tab) void saveFileAs(tab.code, tab.name);
      }
    });
    editor.addAction({
      id: 'file-close-tab',
      label: m.close_tab(),
      keybindings: [monaco.KeyMod.CtrlCmd | monaco.KeyCode.KeyW],
      run: () => {
        if (fileState.activeTabId) void fileState.closeTab(fileState.activeTabId);
      }
    });
    editor.addAction({
      id: 'file-new',
      label: m.action_new_file(),
      keybindings: [monaco.KeyMod.CtrlCmd | monaco.KeyCode.KeyT],
      run: () => {
        if (fileState.rootPath) void fileState.createFile(fileState.rootPath);
      }
    });

    editor.onDidChangeModelContent(({ isFlush }) => {
      const newText = editor?.getValue();
      if (newText == null || currentText === newText || isFlush || isUpdatingFromState) {
        return;
      }
      currentText = newText;
      isTyping = true;
      if (typingTimer) clearTimeout(typingTimer);
      typingTimer = setTimeout(() => {
        isTyping = false;
      }, 300);
      debouncedOnUpdate(currentText);
    });

    applyEditorTheme(mode.current);

    const resizeObserver = new ResizeObserver((entries) => {
      editor?.layout({
        height: entries[0].contentRect.height,
        width: entries[0].contentRect.width
      });
    });

    if (divElement.parentElement) {
      resizeObserver.observe(divElement);
    }

    applyVimMode(vimEnabled);

    return () => {
      disposed = true;
      mermaidService = undefined;
      pendingRevealAstId = undefined;
      vimAdapter?.dispose();
      resizeObserver.disconnect();
      languageRegistration?.dispose();
      jsonModel.dispose();
      defaultMermaidModel.dispose();
      for (const model of tabModels.values()) model.dispose();
      tabModels.clear();
      editor?.dispose();
    };
  });

  $effect(() => {
    const { editorMode, code, mermaid } = validatedState.current;
    if (!editor) {
      return;
    }

    const model = editorMode === 'code' ? getMermaidModel() : jsonModel;

    const modelSwitched = editor.getModel()?.id !== model.id;
    if (modelSwitched) {
      editor.setModel(model);
    }

    // Update editor text if it's different
    const newText = editorMode === 'code' ? code : mermaid;
    if (modelSwitched) {
      if (model === jsonModel) {
        if (newText !== model.getValue()) {
          // jsonModel is always created empty; populate it on first switch to config mode
          model.setValue(newText);
        }
      } else {
        // A tab's model only stays in sync while it is the active model, so a
        // programmatic code change made from config mode (pin-to-code) never
        // reaches it. Resync from the tab's own code (validatedState.code lags
        // async validation). The !isTyping guard avoids clobbering unflushed
        // typing, where the model is ahead of tab.code instead.
        const tabCode = fileState.activeTabId
          ? (fileState.tabs.find((t) => t.id === fileState.activeTabId)?.code ?? newText)
          : newText;
        if (!isTyping && tabCode !== model.getValue()) {
          isUpdatingFromState = true;
          try {
            editor.pushUndoStop();
            editor.executeEdits('syncOnSwitch', [
              { range: model.getFullModelRange(), text: tabCode }
            ]);
            editor.pushUndoStop();
          } finally {
            isUpdatingFromState = false;
          }
        }
      }
      currentText = model.getValue();
    } else if (!isTyping && newText !== currentText && newText !== model.getValue()) {
      isUpdatingFromState = true;
      try {
        editor.setScrollTop(0);
        editor.pushUndoStop();
        editor.executeEdits('updateCode', [
          {
            range: model.getFullModelRange(),
            text: newText
          }
        ]);
        editor.pushUndoStop();
        currentText = newText;
      } finally {
        isUpdatingFromState = false;
      }
    }

    if (editorMode === 'code' && pendingRevealAstId && mermaidService && model !== jsonModel) {
      const astId = pendingRevealAstId;
      pendingRevealAstId = undefined;
      revealAstNode(editor, mermaidService, astId);
    }
  });
</script>

<div class="flex h-full grow flex-col overflow-hidden">
  <div class="relative min-h-0 flex-1">
    <!-- Fixed context menus mount beside .monaco-editor inside this container and inherit Monaco's theme variables from .monaco-component. -->
    <div bind:this={divElement} id="editor" class="monaco-component h-full w-full"></div>
  </div>
  {#if showError && validatedState.current.error instanceof Error}
    <div class="flex max-h-[40%] shrink-0 flex-col text-sm">
      <div class="flex shrink-0 items-center gap-2 bg-slate-900 p-2 text-white">
        <ExclamationCircleIcon class="size-5 shrink-0 text-destructive" aria-hidden="true" />
        <p>{m.error_syntax()}</p>
        <button
          type="button"
          class="ml-auto flex shrink-0 items-center rounded p-1 text-white/80 transition-colors hover:bg-white/10 hover:text-white"
          aria-label={m.copy_error_message()}
          title={m.copy_error_message()}
          onclick={copyErrorMessage}>
          {#if errorMessageCopied}
            <CheckIcon class="size-4" aria-hidden="true" />
          {:else}
            <CopyIcon class="size-4" aria-hidden="true" />
          {/if}
        </button>
      </div>
      <output
        class="max-h-40 min-h-0 overflow-auto bg-muted p-2 text-xs"
        name="mermaid-error"
        for="editor">
        <pre
          class="break-words whitespace-pre-wrap">{validatedState.current.error?.toString()}</pre>
      </output>
    </div>
  {/if}
  <div class="flex w-full shrink-0 items-center bg-muted/80 px-2 text-xs text-muted-foreground">
    <div bind:this={vimStatusBarElement} class="flex-1 font-mono"></div>
    <button
      class="ml-auto cursor-pointer px-1 py-0.5 select-none hover:text-foreground"
      onclick={toggleVimMode}
      title={m.toggle_vim()}>
      VIM {vimEnabled ? 'ON' : 'OFF'}
    </button>
  </div>
</div>

<script lang="ts">
  import Export from '#lib/components/Export.svelte';
  import { m } from '#lib/paraglide/messages.js';
  import Card from '#lib/components/Card/Card.svelte';
  import DiagramDocButton from '#lib/components/DiagramDocumentationButton.svelte';
  import Editor from '#lib/components/Editor.svelte';
  import FileSidebar from '#lib/components/FileSidebar.svelte';
  import FloatingToolbar from '#lib/components/FloatingToolbar.svelte';
  import AgentPanel from '#lib/components/Agent/AgentPanel.svelte';
  import Navbar from '#lib/components/Navbar.svelte';
  import TitleBar from '#lib/components/TitleBar.svelte';
  import PanZoomToolbar from '#lib/components/PanZoomToolbar.svelte';
  import Preset from '#lib/components/Preset.svelte';
  import Share from '#lib/components/Share.svelte';
  import SyncRoughToolbar from '#lib/components/SyncRoughToolbar.svelte';
  import TabBar from '#lib/components/TabBar.svelte';
  import { Button } from '#lib/components/ui/button/index.js';
  import * as Resizable from '#lib/components/ui/resizable/index.js';
  import VersionSecurityToolbar from '#lib/components/VersionSecurityToolbar.svelte';
  import View from '#lib/components/View.svelte';
  import type { EditorMode, Tab } from '#lib/types.js';
  import { fileState } from '#lib/util/fileState.svelte.js';
  import { saveFileAs } from '#lib/util/fileSystem.js';
  import { PanZoomState } from '#lib/util/panZoom.js';
  import { updateCodeStore, validatedState } from '#lib/util/state.svelte.js';
  import { initHandler } from '#lib/util/util.js';
  import { onMount } from 'svelte';
  import { fade } from 'svelte/transition';
  import CodeIcon from '~icons/custom/code';
  import FolderIcon from '~icons/material-symbols/folder-outline-rounded';
  import GearIcon from '~icons/material-symbols/settings-outline-rounded';
  import SidebarCloseIcon from '~icons/material-symbols/left-panel-close-rounded';
  import SidebarOpenIcon from '~icons/material-symbols/left-panel-open-outline-rounded';
  import ToggleEditorButton from '#lib/components/ToggleEditorButton.svelte';

  const panZoomState = new PanZoomState();

  const tabSelectHandler = (tab: Tab) => {
    const editorMode: EditorMode = tab.id === 'code' ? 'code' : 'config';
    updateCodeStore({ editorMode });
  };

  const editorTabs: Tab[] = $derived([
    {
      icon: CodeIcon,
      id: 'code',
      title: m.tab_code()
    },
    {
      icon: GearIcon,
      id: 'config',
      title: m.tab_config()
    }
  ]);

  let width = $state(0);
  let isDraggingOver = $state(false);
  let platform = $state<'windows' | 'macos' | 'linux' | ''>('');
  const isWindows = $derived(platform === 'windows');
  const isMac = $derived(platform === 'macos');
  const isLinux = $derived(platform === 'linux');
  let _unlistens: (() => void)[] = [];

  onMount(async () => {
    const { platform: getPlatform } = await import('@tauri-apps/plugin-os');
    platform = (await getPlatform()) as 'windows' | 'macos' | 'linux';
  });

  onMount(() => {
    return () => {
      _unlistens.forEach((u) => u());
      _unlistens = [];
    };
  });

  onMount(async () => {
    await initHandler();

    const { invoke } = await import('@tauri-apps/api/core');
    // Populate Open Recent submenu from persisted data on startup
    void invoke('update_recent', {
      folders: fileState.recentFolders,
      files: fileState.recentFiles
    });

    const { getCurrentWebview } = await import('@tauri-apps/api/webview');
    const { stat } = await import('@tauri-apps/plugin-fs');

    // Listen for files opened via "Open with" or second instance (single-instance plugin)
    const { listen } = await import('@tauri-apps/api/event');

    _unlistens.push(
      await listen<string[]>('open-files', async (event) => {
        for (const path of event.payload) {
          await fileState.openFile(path);
        }
      })
    );

    // MCP: preview diagram in Draft tab
    _unlistens.push(
      await listen<string>('mcp-preview', (event) => {
        fileState.setDraftCode(event.payload);
      })
    );

    // Native File menu events
    _unlistens.push(
      await listen<string>('menu', async (event) => {
        const id = event.payload;
        if (id.startsWith('open-recent-folder-')) {
          const idx = parseInt(id.split('-').at(-1)!, 10);
          const path = fileState.recentFolders[idx];
          if (path) {
            // Recents survive restarts but their fs scope grants don't — re-grant
            await invoke('allow_fs_paths', { paths: [path] }).catch(() => {});
            await fileState.openFolderByPath(path);
          }
          return;
        }
        if (id.startsWith('open-recent-file-')) {
          const idx = parseInt(id.split('-').at(-1)!, 10);
          const path = fileState.recentFiles[idx];
          if (path) {
            await invoke('allow_fs_paths', { paths: [path] }).catch(() => {});
            await fileState.openFile(path);
          }
          return;
        }
        switch (id) {
          case 'open-file': {
            const { openFile } = await import('#lib/util/fileSystem.js');
            const result = await openFile();
            if (result) await fileState.openFile(result.handle.path);
            break;
          }
          case 'open-folder':
            await fileState.openFolder();
            break;
          case 'save': {
            const activeTab = fileState.tabs.find((t) => t.id === fileState.activeTabId);
            if (activeTab?.isDraft) {
              await fileState.saveDraft();
            } else if (fileState.activeTabId) {
              await fileState.saveTab(fileState.activeTabId);
            }
            break;
          }
          case 'save-as': {
            const activeTab = fileState.tabs.find((t) => t.id === fileState.activeTabId);
            if (activeTab?.isDraft) {
              await fileState.saveDraft();
            } else if (activeTab) {
              const handle = await saveFileAs(activeTab.code, activeTab.name);
              if (handle) await fileState.openFile(handle.path);
            }
            break;
          }
          case 'close-tab':
            if (fileState.activeTabId) await fileState.closeTab(fileState.activeTabId);
            break;
          case 'toggle-explorer':
            isSidebarOpen = !isSidebarOpen;
            break;
          case 'toggle-editor':
            if (isEditorCollapsed) {
              editorPane?.expand();
            } else {
              editorPane?.collapse();
            }
            break;
          case 'toggle-presentation':
            await togglePresentationMode();
            break;
          case 'help-github':
          case 'help-issue':
          case 'help-changelog': {
            const urls: Record<string, string> = {
              'help-github': 'https://github.com/m8524769/mermaid-code',
              'help-issue': 'https://github.com/m8524769/mermaid-code/issues/new',
              'help-changelog': 'https://github.com/m8524769/mermaid-code/blob/HEAD/CHANGELOG.md'
            };
            const { open } = await import('@tauri-apps/plugin-shell');
            await open(urls[event.payload]);
            break;
          }
        }
      })
    );

    getCurrentWebview().onDragDropEvent(async (event) => {
      if (event.payload.type === 'over') {
        isDraggingOver = true;
      } else if (event.payload.type === 'drop') {
        isDraggingOver = false;
        // Dropped paths don't get the dialog plugin's automatic fs scope grant
        await invoke('allow_fs_paths', { paths: event.payload.paths }).catch(() => {});
        for (const path of event.payload.paths) {
          try {
            const info = await stat(path);
            if (info.isDirectory) {
              await fileState.openFolderByPath(path);
            } else {
              await fileState.openFile(path);
            }
          } catch {
            // ignore unreadable paths
          }
        }
      } else {
        isDraggingOver = false;
      }
    });
  });

  const SIDEBAR_KEY = 'mermaid-sidebar-open';
  const ONBOARDED_KEY = 'mermaid-onboarded';
  let isSidebarOpen = $state(localStorage.getItem(SIDEBAR_KEY) === 'true');
  let showSidebarHint = $state(false);
  let sidebarToggleEl: HTMLElement | undefined = $state();
  let hintRight = $state(0);
  let hintTop = $state(0);

  const updateHintPos = () => {
    if (!sidebarToggleEl) return;
    const r = sidebarToggleEl.getBoundingClientRect();
    hintRight = window.innerWidth - r.right + r.width / 2;
    hintTop = r.bottom + 8;
  };

  if (localStorage.getItem(ONBOARDED_KEY) === null) {
    setTimeout(() => {
      showSidebarHint = true;
    }, 3000);
  }

  $effect(() => {
    if (!showSidebarHint || !sidebarToggleEl) return;
    updateHintPos();
    window.addEventListener('resize', updateHintPos);
    return () => window.removeEventListener('resize', updateHintPos);
  });

  $effect(() => {
    localStorage.setItem(SIDEBAR_KEY, String(isSidebarOpen));
  });

  $effect(() => {
    if (isSidebarOpen && showSidebarHint) {
      showSidebarHint = false;
      localStorage.setItem(ONBOARDED_KEY, '1');
    }
  });

  let editorComponent: Editor | undefined;
  let editorPane: Resizable.Pane | undefined;
  let sidebarPane: Resizable.Pane | undefined;
  let agentPane: Resizable.Pane | undefined;
  let isPresentationMode = $state(false);
  let isEditorCollapsed = $state(false);
  let isAgentCollapsed = $state(false);

  const togglePresentationMode = async () => {
    const { getCurrentWindow } = await import('@tauri-apps/api/window');
    const win = getCurrentWindow();
    if (isPresentationMode) {
      isPresentationMode = false;
      await win.setFullscreen(false);
      setTimeout(() => panZoomState.reset(), 100);
    } else {
      isPresentationMode = true;
      isSidebarOpen = false;
      editorPane?.collapse();
      agentPane?.collapse();
      await win.setFullscreen(true);
      setTimeout(() => panZoomState.reset(), 100);
    }
  };

  // ESC key exits presentation mode (needed on Windows; macOS handles via polling)
  $effect(() => {
    if (!isPresentationMode) return;
    const handleKeydown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') void togglePresentationMode();
    };
    window.addEventListener('keydown', handleKeydown);
    return () => window.removeEventListener('keydown', handleKeydown);
  });

  // Poll to detect macOS native fullscreen exit (green button)
  $effect(() => {
    if (!isPresentationMode) return;
    const interval = setInterval(async () => {
      const { getCurrentWindow } = await import('@tauri-apps/api/window');
      const isFs = await getCurrentWindow().isFullscreen();
      if (!isFs) {
        isPresentationMode = false;
        editorPane?.expand();
      }
    }, 500);
    return () => clearInterval(interval);
  });

  $effect(() => {
    const editorSize = editorPane?.getSize() ?? 30;
    if (isSidebarOpen) {
      sidebarPane?.expand();
    } else {
      sidebarPane?.collapse();
    }
    editorPane?.resize(editorSize);
  });
</script>

<div class="relative flex h-full flex-col overflow-hidden">
  {#if (isWindows || isMac) && !isPresentationMode}
    <TitleBar
      sidebarOpen={isSidebarOpen}
      onToggleSidebar={() => (isSidebarOpen = !isSidebarOpen)}
      {platform} />
  {/if}
  {#if isDraggingOver}
    <div
      class="absolute inset-0 z-50 flex items-center justify-center bg-primary/10 backdrop-blur-[1px]"
      style="pointer-events:none">
      <div
        class="rounded-xl border-2 border-dashed border-muted-foreground bg-background/80 px-8 py-6 text-sm font-medium text-muted-foreground shadow-lg">
        {m.drop_to_open()}
      </div>
    </div>
  {/if}

  {#if !isPresentationMode}
    <Navbar>
      {#snippet fileActions()}
        {#if isLinux}
          <div class="relative inline-flex items-center" bind:this={sidebarToggleEl}>
            <button
              type="button"
              class={[
                'flex size-8 items-center justify-center rounded-md transition-colors hover:bg-muted focus-visible:ring-1 focus-visible:ring-ring focus-visible:outline-none',
                isSidebarOpen && 'bg-muted'
              ]}
              aria-pressed={isSidebarOpen}
              title={m.file_explorer()}
              aria-label={m.file_explorer()}
              onclick={() => (isSidebarOpen = !isSidebarOpen)}>
              <FolderIcon class="size-[18px]" />
            </button>
            {#if showSidebarHint}
              <div
                class="fixed z-50 translate-x-1/2 rounded-md bg-primary px-3 py-1.5 text-xs whitespace-nowrap text-primary-foreground shadow-md transition-opacity duration-500"
                style="top:{hintTop}px;right:{hintRight}px"
                in:fade={{ duration: 500 }}
                out:fade={{ duration: 300 }}>
                {m.open_file_explorer()}
                <div class="absolute -top-1 right-1/2 h-2 w-2 translate-x-1/2 rotate-45 bg-primary">
                </div>
              </div>
            {/if}
          </div>
        {/if}
      {/snippet}
      <div class="flex items-center gap-0.5">
        <Share />
        <Export />
      </div>
      <Button
        size="sm"
        variant="gradient"
        onclick={() => {
          if (isAgentCollapsed) agentPane?.expand();
          else agentPane?.collapse();
        }}
        title={m.chat_with_ai()}>
        {m.ask_ai()}
      </Button>
    </Navbar>
  {/if}

  <div class="flex flex-1 flex-col overflow-hidden" bind:clientWidth={width}>
    <div class="size-full">
      <Resizable.PaneGroup
        direction="horizontal"
        autoSaveId="liveEditor-v2"
        class={isPresentationMode ? 'p-0' : 'gap-4 p-2 pt-0 sm:gap-0 sm:p-6 sm:pt-0'}>
        <Resizable.Pane
          collapsible
          collapsedSize={0}
          minSize={12}
          defaultSize={18}
          class="hidden h-full flex-col sm:flex"
          bind:this={sidebarPane}>
          <FileSidebar />
        </Resizable.Pane>
        <Resizable.Handle class="hidden opacity-0 sm:block" />
        <Resizable.Pane
          bind:this={editorPane}
          defaultSize={30}
          minSize={15}
          collapsible
          collapsedSize={0}
          onCollapse={() => (isEditorCollapsed = true)}
          onExpand={() => (isEditorCollapsed = false)}>
          <div class="flex h-full flex-col">
            <TabBar standalone={!isSidebarOpen} />
            <div class="mt-2 flex min-h-0 flex-1 flex-col">
              <Card
                onselect={tabSelectHandler}
                isOpen
                tabs={editorTabs}
                activeTabID={validatedState.current.editorMode}
                isClosable={false}>
                {#snippet actions()}
                  <DiagramDocButton />
                {/snippet}
                <Editor bind:this={editorComponent} />
              </Card>

              <div class="mt-4 sm:mt-6">
                <Preset />
              </div>
            </div>
          </div>
        </Resizable.Pane>
        <Resizable.Handle class="hidden opacity-0 sm:block" />
        <Resizable.Pane minSize={15} class="relative flex h-full flex-1 flex-col overflow-hidden">
          <View
            {panZoomState}
            shouldShowGrid={validatedState.current.grid}
            onRevealAst={isPresentationMode || isEditorCollapsed
              ? undefined
              : (astId) => editorComponent?.revealAst(astId)} />
          {#if isPresentationMode}
            <div class="absolute top-4 left-4 hidden sm:top-6 sm:left-6 sm:block">
              <FloatingToolbar>
                <Button
                  variant="ghost"
                  size="icon"
                  title={isSidebarOpen ? m.hide_sidebar() : m.show_sidebar()}
                  aria-label={isSidebarOpen ? m.hide_sidebar() : m.show_sidebar()}
                  aria-pressed={isSidebarOpen}
                  onclick={() => (isSidebarOpen = !isSidebarOpen)}>
                  {#if isSidebarOpen}
                    <SidebarCloseIcon />
                  {:else}
                    <SidebarOpenIcon />
                  {/if}
                </Button>
              </FloatingToolbar>
            </div>
          {:else}
            <div class="absolute top-0 left-5 hidden md:block">
              <ToggleEditorButton
                collapsed={isEditorCollapsed}
                ontoggle={() =>
                  isEditorCollapsed ? editorPane?.expand() : editorPane?.collapse()} />
            </div>
          {/if}
          <div
            class={isPresentationMode
              ? 'absolute top-4 right-4 sm:top-6 sm:right-6'
              : 'absolute top-0 right-0'}>
            <PanZoomToolbar
              {panZoomState}
              onPresentationToggle={togglePresentationMode}
              {isPresentationMode} />
          </div>
          {#if !isPresentationMode}
            <div class="absolute right-0 bottom-0"><VersionSecurityToolbar /></div>
            <div class="absolute bottom-0 left-0 sm:left-5"><SyncRoughToolbar /></div>
          {/if}
        </Resizable.Pane>
        <Resizable.Handle class="ml-1 hidden opacity-0 sm:block" />
        <Resizable.Pane
          collapsible
          collapsedSize={0}
          minSize={20}
          defaultSize={30}
          class="hidden h-full grow flex-col sm:flex"
          onCollapse={() => (isAgentCollapsed = true)}
          onExpand={() => (isAgentCollapsed = false)}
          bind:this={agentPane}>
          <AgentPanel />
        </Resizable.Pane>
      </Resizable.PaneGroup>
    </div>
  </div>
</div>

<script lang="ts">
  import { m } from '#lib/paraglide/messages.js';
  import { fileState, autoSaveTick, IGNORED_DIRS } from '#lib/util/fileState.svelte.js';
  import { persisted } from '#lib/util/persist.svelte.js';
  import { mcpState } from '#lib/util/mcpState.svelte.js';
  import FileTree from '#lib/components/FileTree.svelte';
  import FileContextMenu from '#lib/components/FileContextMenu.svelte';
  import ThumbnailGrid from '#lib/components/ThumbnailGrid.svelte';
  import * as Popover from '#lib/components/ui/popover/index.js';
  import FolderOpenIcon from '~icons/material-symbols/folder-open-rounded';
  import AddIcon from '~icons/material-symbols/add-rounded';
  import FolderAddIcon from '~icons/material-symbols/create-new-folder-outline-rounded';
  import ViewListIcon from '~icons/material-symbols/view-list-rounded';
  import GridViewIcon from '~icons/material-symbols/grid-view-rounded';
  import FilterIcon from '~icons/material-symbols/filter-list-rounded';
  import CheckIcon from '~icons/material-symbols/check-rounded';
  import CloseIcon from '~icons/material-symbols/close-rounded';
  import { onMount } from 'svelte';

  const viewMode = persisted<'tree' | 'grid'>('mermaid-sidebar-view', 'grid');
  let renderContainer: HTMLDivElement | undefined = $state();
  let searchQuery = $state('');
  // Subfolder filter for the grid view (''=all); folders surfaced by ThumbnailGrid.
  let folderFilter = $state('');
  let availableFolders = $state<string[]>([]);
  let filterOpen = $state(false);

  // Display-only: pad '/' separators in a folder path for readability. Does not
  // change the stored folderFilter value used for matching.
  const prettyPath = (p: string) => p.replace(/\//g, ' / ');

  // Clear search + folder filter when folder changes
  $effect(() => {
    // eslint-disable-next-line @typescript-eslint/no-unused-expressions
    fileState.rootPath;
    searchQuery = '';
    folderFilter = '';
  });

  // Drop the folder filter only once folders are known and the selected one is
  // gone — guards against the brief empty window while the grid rescans on remount
  // (switching tree↔grid), which would otherwise clear a still-valid filter.
  $effect(() => {
    if (folderFilter && availableFolders.length > 0 && !availableFolders.includes(folderFilter)) {
      folderFilter = '';
    }
  });

  const pathLabel = $derived(
    fileState.rootPath
      ? (fileState.rootPath.split(/[/\\]/).filter(Boolean).pop() ?? fileState.rootPath)
      : null
  );

  onMount(() => {
    // Delay restore to after full component tree mount
    setTimeout(async () => {
      await fileState.regrantStartupScope();
      await fileState.restoreLastFolder();
      // After restoring last folder, open any files passed via "Open with" on startup
      const { invoke } = await import('@tauri-apps/api/core');
      const startupFiles = await invoke<string[]>('get_opened_files').catch(() => [] as string[]);
      for (const path of startupFiles) {
        await fileState.openFile(path);
      }
    }, 0);
  });

  function collectMmdFiles(nodes: typeof fileState.tree): { path: string; name: string }[] {
    return nodes.flatMap((n) => {
      if (n.isDir) return n.loaded && !IGNORED_DIRS.has(n.name) ? collectMmdFiles(n.children) : [];
      return n.name.endsWith('.mmd') || n.name.endsWith('.mermaid')
        ? [{ path: n.path, name: n.name }]
        : [];
    });
  }
  $effect(() => {
    if (!mcpState.enabled) return;
    const activeTabId = fileState.activeTabId;
    const rootPath = fileState.rootPath;
    void fileState.tree; // track tree changes

    const activeTab = fileState.tabs.find((t) => t.id === activeTabId);

    const context = {
      folder: rootPath ?? null,
      files: collectMmdFiles(fileState.tree),
      active_tab: activeTab
        ? {
            path: activeTab.isDraft ? null : activeTab.path,
            name: activeTab.name,
            is_draft: activeTab.isDraft ?? false
          }
        : null
    };
    void import('@tauri-apps/api/core').then(({ invoke }) =>
      invoke('update_mcp_context', { context }).catch(() => {})
    );
  });

  // Auto-save: re-runs whenever activeTabId or isDirty changes
  $effect(() => {
    return autoSaveTick();
  });
</script>

<div class="flex h-full flex-col overflow-hidden border-r">
  <div class="flex h-8 items-center gap-1 border-b px-2">
    <span
      class="min-w-0 flex-1 truncate text-xs font-semibold tracking-wide text-muted-foreground uppercase"
      title={fileState.rootPath ?? undefined}>
      {pathLabel ?? m.explorer_label()}
    </span>
    {#if fileState.rootPath}
      <button
        class={[
          'rounded p-0.5 text-muted-foreground hover:bg-muted hover:text-foreground',
          viewMode.value === 'tree' && 'bg-muted'
        ]}
        title={m.sidebar_tree_view()}
        onclick={() => (viewMode.value = 'tree')}>
        <ViewListIcon class="size-4" />
      </button>
      <button
        class={[
          'rounded p-0.5 text-muted-foreground hover:bg-muted hover:text-foreground',
          viewMode.value === 'grid' && 'bg-muted'
        ]}
        title={m.sidebar_grid_view()}
        onclick={() => (viewMode.value = 'grid')}>
        <GridViewIcon class="size-4" />
      </button>
      <div class="mx-0.5 h-3.5 w-px bg-border"></div>
      <button
        class="rounded p-0.5 text-muted-foreground hover:bg-muted hover:text-foreground"
        title={m.action_new_file()}
        onclick={() => fileState.createFile(fileState.rootPath!)}>
        <AddIcon class="size-4" />
      </button>
      <button
        class={[
          'rounded p-0.5',
          viewMode.value === 'grid'
            ? 'pointer-events-none text-muted-foreground/40'
            : 'text-muted-foreground hover:bg-muted hover:text-foreground'
        ]}
        title={viewMode.value === 'grid' ? m.new_folder_grid_disabled() : m.action_new_folder()}
        disabled={viewMode.value === 'grid'}
        onclick={() => fileState.createDir(fileState.rootPath!)}>
        <FolderAddIcon class="size-4" />
      </button>
    {/if}
    <button
      class="rounded p-0.5 text-muted-foreground hover:bg-muted hover:text-foreground"
      title={m.action_open_folder()}
      onclick={() => fileState.openFolder()}>
      <FolderOpenIcon class="size-4" />
    </button>
  </div>

  {#if fileState.rootPath}
    <div class="flex items-center gap-1 p-2 pb-1">
      <div
        class="flex h-6 min-w-0 flex-1 items-center rounded bg-muted/50 px-2 focus-within:ring-1 focus-within:ring-primary">
        <input
          class="min-w-0 flex-1 bg-transparent text-xs outline-none placeholder:text-muted-foreground/60"
          placeholder={m.sidebar_search_placeholder()}
          bind:value={searchQuery} />
        {#if searchQuery}
          <button
            class="ml-1 shrink-0 rounded p-0.5 text-muted-foreground hover:bg-background hover:text-foreground"
            title={m.sidebar_search_clear()}
            onclick={() => (searchQuery = '')}>
            <CloseIcon class="block size-3" />
          </button>
        {/if}
      </div>
      {#if viewMode.value === 'grid' && (availableFolders.length > 0 || folderFilter)}
        <Popover.Root bind:open={filterOpen}>
          <Popover.Trigger
            class={[
              'flex h-6 shrink-0 items-center rounded px-1 text-muted-foreground hover:bg-muted hover:text-foreground data-[state=open]:bg-muted',
              folderFilter && 'bg-muted text-foreground'
            ]}
            title={folderFilter
              ? `${m.sidebar_folder_filter()} (${prettyPath(folderFilter)})`
              : m.sidebar_folder_filter()}>
            <FilterIcon class="size-4 shrink-0" />
            {#if folderFilter}
              <span class="ml-1 max-w-20 truncate text-xs">{prettyPath(folderFilter)}</span>
            {/if}
          </Popover.Trigger>
          <Popover.Content align="end" class="max-h-64 w-56 overflow-y-auto p-1" sideOffset={4}>
            <button
              class="flex w-full items-center gap-1.5 rounded px-2 py-1 text-left text-xs hover:bg-muted"
              onclick={() => {
                folderFilter = '';
                filterOpen = false;
              }}>
              <span class="min-w-0 flex-1">{m.sidebar_folder_filter_all()}</span>
              {#if !folderFilter}
                <CheckIcon class="size-3.5 shrink-0 text-foreground" />
              {/if}
            </button>
            {#if availableFolders.length > 0}
              <div class="my-1 border-t border-muted"></div>
            {/if}
            {#each availableFolders as folder (folder)}
              <button
                class="flex w-full items-center gap-1.5 rounded px-2 py-1 text-left text-xs hover:bg-muted"
                onclick={() => {
                  folderFilter = folder;
                  filterOpen = false;
                }}
                title={prettyPath(folder)}>
                <span class="min-w-0 flex-1 truncate">{prettyPath(folder)}</span>
                {#if folderFilter === folder}
                  <CheckIcon class="size-3.5 shrink-0 text-foreground" />
                {/if}
              </button>
            {/each}
          </Popover.Content>
        </Popover.Root>
      {/if}
    </div>
  {/if}

  <div class="flex-1 overflow-x-hidden overflow-y-auto py-1">
    {#if !fileState.rootPath}
      <div class="flex flex-col items-center gap-3 px-4 py-8">
        <p class="text-center text-xs text-muted-foreground">
          {m.open_folder_prompt()}
        </p>
        <button
          class="flex items-center gap-2 rounded-md bg-primary px-3 py-1.5 text-xs text-primary-foreground transition-colors hover:bg-primary/70"
          onclick={() => fileState.openFolder()}>
          <FolderOpenIcon class="size-4" />
          {m.action_open_folder()}
        </button>
      </div>
    {:else}
      <FileContextMenu
        kind="root"
        path={fileState.rootPath}
        allowNewFolder={viewMode.value === 'tree'}
        triggerClass="min-h-full">
        {#if fileState.tree.length === 0}
          <p class="px-3 py-4 text-center text-xs text-muted-foreground">{m.folder_empty()}</p>
        {:else if viewMode.value === 'grid' && renderContainer}
          <ThumbnailGrid query={searchQuery} {folderFilter} bind:availableFolders />
        {:else}
          <div class="pr-2">
            <FileTree nodes={fileState.tree} query={searchQuery} />
          </div>
        {/if}
      </FileContextMenu>
    {/if}
  </div>

  {#if fileState.activeTabId}
    <div class="flex items-center justify-between border-t px-2 py-1 text-xs text-muted-foreground">
      <span>{m.sidebar_autosave()}</span>
      <button
        class={[
          'rounded px-1.5 py-0.5 text-xs',
          fileState.isAutoSave
            ? 'bg-primary text-primary-foreground'
            : 'bg-muted text-muted-foreground hover:bg-muted/80'
        ]}
        onclick={() => fileState.toggleAutoSave()}>
        {fileState.isAutoSave ? 'ON' : 'OFF'}
      </button>
    </div>
  {/if}

  <div
    bind:this={renderContainer}
    style="position:absolute;width:0;height:0;overflow:hidden;pointer-events:none;opacity:0"
    aria-hidden="true">
  </div>
</div>

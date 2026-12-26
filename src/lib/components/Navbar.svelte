<script lang="ts">
  import MainMenu from '#lib/components/MainMenu.svelte';
  import { Separator } from '#lib/components/ui/separator/index.js';
  import { updateState } from '#lib/util/updateState.svelte.js';
  import { fileState } from '#lib/util/fileState.svelte.js';
  import { m } from '#lib/paraglide/messages.js';
  import { type Snippet } from 'svelte';
  import MermaidIcon from '~icons/custom/mermaid';
  import { version as appVersion } from '../../../package.json';

  interface Props {
    fileActions?: Snippet;
    children: Snippet;
  }

  let { fileActions, children }: Props = $props();

  const activeFileName = $derived.by(() => {
    const tab = fileState.tabs.find((t) => t.id === fileState.activeTabId);
    if (!tab) return null;
    return tab.isDraft ? m.draft() : tab.name.replace(/\.(mmd|mermaid)$/i, '');
  });
</script>

<nav class="z-50 flex items-center gap-4 p-4 sm:p-6">
  <div class="mr-auto flex shrink-0 items-center gap-2">
    <MainMenu />
    <MermaidIcon class="size-6" />
    <div class="flex items-baseline gap-1.5">
      <span class="font-semibold whitespace-nowrap text-accent"> Mermaid Code </span>
      <span class="text-xs text-muted-foreground">v{appVersion}</span>
      {#if updateState.pendingVersion}
        {#if updateState.downloadProgress === null}
          <button
            class="text-xs text-accent hover:underline"
            title={m.update_available({ version: updateState.pendingVersion })}
            onclick={() => void updateState.download()}>
            ↑ v{updateState.pendingVersion}
          </button>
        {:else if updateState.downloadProgress === 101}
          <button
            class="text-xs text-accent hover:underline"
            title={m.update_ready({ version: updateState.pendingVersion })}
            onclick={() => void updateState.installDownloaded()}>
            ↑ v{updateState.pendingVersion} — {m.update_install_restart()}
          </button>
        {:else}
          <span class="text-xs text-muted-foreground">
            ↑ v{updateState.pendingVersion} ({updateState.downloadProgress}%)
          </span>
        {/if}
      {:else if updateState.isLatest}
        <span class="text-xs text-muted-foreground/60">{m.update_latest()}</span>
      {/if}
    </div>
  </div>
  <div id="menu" class="hidden min-w-0 flex-nowrap items-center gap-3 overflow-hidden md:flex">
    <div class="flex min-w-0 items-center gap-2.5">
      {#if activeFileName}
        <span
          class="max-w-md min-w-0 truncate text-sm text-muted-foreground"
          title={activeFileName}>
          {activeFileName}
        </span>
      {/if}
      {@render fileActions?.()}
    </div>
    <Separator orientation="vertical" />
    <div class="flex shrink-0 items-center gap-3">
      {@render children()}
    </div>
  </div>
</nav>

<script lang="ts">
  import * as Popover from '#lib/components/ui/popover/index.js';
  import { Separator } from '#lib/components/ui/separator/index.js';
  import { Switch } from '#lib/components/ui/switch/index.js';
  import { env } from '#lib/util/env.js';
  import { m } from '#lib/paraglide/messages.js';
  import { setAppLocale, getAppLocale } from '#lib/util/locale.svelte.js';
  import { cn } from '#lib/utils.js';
  import { mode, setMode } from 'mode-watcher';
  import type { Component } from 'svelte';
  import { onMount } from 'svelte';
  import McpIcon from '~icons/custom/mcp';
  import MermaidTailIcon from '~icons/custom/mermaid-tail';
  import BookIcon from '~icons/material-symbols/book-2-outline-rounded';
  import ContrastIcon from '~icons/material-symbols/contrast';
  import MenuIcon from '~icons/material-symbols/menu-rounded';
  import CommunityIcon from '~icons/material-symbols/person-play-outline-rounded';
  import TranslateIcon from '~icons/material-symbols/translate';

  import { mcpState } from '#lib/util/mcpState.svelte.js';

  const MCP_PORT = 37079;

  const toggleMcp = async () => {
    const { invoke } = await import('@tauri-apps/api/core');
    if (mcpState.enabled) {
      invoke('stop_mcp_server');
      mcpState.set(false);
    } else {
      await invoke<number>('start_mcp_server');
      mcpState.set(true);
    }
  };

  // Restore MCP server on mount if previously enabled (only once, not on every toggle)
  onMount(() => {
    if (mcpState.enabled) {
      void (async () => {
        const { invoke } = await import('@tauri-apps/api/core');
        await invoke<number>('start_mcp_server');
      })();
    }
  });

  interface ResourceLink {
    label: string;
    icon: Component<{ class?: string }>;
    href: string;
  }

  const resourceLinks: ResourceLink[] = $derived([
    {
      label: 'Mermaid.js',
      icon: MermaidTailIcon,
      href: env.docsUrl
    },
    {
      label: m.menu_documentation(),
      icon: BookIcon,
      href: `${env.docsUrl}/intro/`
    },
    {
      label: m.menu_community(),
      icon: CommunityIcon,
      href: 'https://discord.gg/sKeNQX4Wtj'
    }
  ]);

  const rowClass =
    'flex items-center gap-2.5 rounded-lg px-2.5 py-2 text-sm transition-colors hover:bg-muted';
</script>

<Popover.Root>
  <Popover.Trigger
    class="flex shrink-0 items-center rounded-md p-1 transition-colors hover:bg-muted data-[state=open]:bg-muted">
    <MenuIcon class="size-6" />
  </Popover.Trigger>
  <Popover.Content
    align="start"
    class="flex w-64 flex-col gap-0.5 rounded-xl p-1.5 shadow-lg"
    sideOffset={8}>
    {#each resourceLinks as item (item.label)}
      <!-- eslint-disable-next-line svelte/no-navigation-without-resolve -->
      <a href={item.href} target="_blank" rel="noreferrer noopener" class={rowClass}>
        <item.icon class="size-4 shrink-0 text-muted-foreground" />
        <span>{item.label}</span>
      </a>
    {/each}

    <Separator class="my-1" />

    <div class={cn(rowClass, 'justify-between')}>
      <span class="flex items-center gap-2.5">
        <ContrastIcon class="size-4 shrink-0 text-muted-foreground" />
        {m.menu_dark_mode()}
      </span>
      <Switch
        bind:checked={() => mode.current === 'dark', (dark) => setMode(dark ? 'dark' : 'light')} />
    </div>

    <div class={cn(rowClass, 'justify-between')}>
      <span class="flex items-center gap-2.5">
        <TranslateIcon class="size-4 shrink-0 text-muted-foreground" />
        {m.menu_language()}
      </span>
      <div class="flex overflow-hidden rounded-md border">
        <button
          class={cn(
            'px-2 py-0.5 text-xs transition-colors',
            getAppLocale() === 'en' ? 'bg-primary text-primary-foreground' : 'hover:bg-muted'
          )}
          onclick={() => setAppLocale('en')}>
          English
        </button>
        <button
          class={cn(
            'px-2 py-0.5 text-xs transition-colors',
            getAppLocale() === 'zh-CN' ? 'bg-primary text-primary-foreground' : 'hover:bg-muted'
          )}
          onclick={() => setAppLocale('zh-CN')}>
          中文
        </button>
      </div>
    </div>

    <div class={cn(rowClass, 'justify-between')}>
      <span class="flex items-center gap-2.5">
        <McpIcon class="size-4 shrink-0 text-muted-foreground" />
        <span>
          {m.menu_mcp_server()}
          {#if mcpState.enabled}
            <span class="ml-1 text-xs text-muted-foreground">:{MCP_PORT}</span>
          {/if}
        </span>
      </span>
      <Switch bind:checked={() => mcpState.enabled, () => void toggleMcp()} />
    </div>
  </Popover.Content>
</Popover.Root>

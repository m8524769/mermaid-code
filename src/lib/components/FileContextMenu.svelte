<script module lang="ts">
  import { platform } from '@tauri-apps/plugin-os';

  let cachedPlatform: 'macos' | 'windows' | 'linux' | null = null;

  const getPlatform = (): 'macos' | 'windows' | 'linux' => {
    if (cachedPlatform) return cachedPlatform;
    try {
      const os = platform();
      cachedPlatform = os === 'macos' || os === 'windows' ? os : 'linux';
    } catch {
      const ua = typeof navigator !== 'undefined' ? navigator.userAgent.toLowerCase() : '';
      cachedPlatform = ua.includes('mac') ? 'macos' : ua.includes('win') ? 'windows' : 'linux';
    }
    return cachedPlatform;
  };
</script>

<script lang="ts">
  import * as ContextMenu from '#lib/components/ui/context-menu/index.js';
  import { m } from '#lib/paraglide/messages.js';
  import { fileState } from '#lib/util/fileState.svelte.js';
  import { revealInFileManager } from '#lib/util/fileSystem.js';
  import { notify } from '#lib/util/notify.js';
  import { copyToClipboard } from '#lib/util/util.js';
  import { cn } from '#lib/utils.js';
  import type { Snippet } from 'svelte';
  import AddIcon from '~icons/material-symbols/add-rounded';
  import FolderAddIcon from '~icons/material-symbols/create-new-folder-outline-rounded';
  import EditIcon from '~icons/material-symbols/edit-outline-rounded';
  import DuplicateIcon from '~icons/material-symbols/file-copy-outline-rounded';
  import CopyIcon from '~icons/material-symbols/content-copy-outline-rounded';
  import RevealIcon from '~icons/material-symbols/folder-open-outline-rounded';
  import DeleteIcon from '~icons/material-symbols/delete-outline-rounded';

  interface Props {
    kind: 'file' | 'folder' | 'root';
    path: string;
    allowNewFolder?: boolean;
    triggerClass?: string;
    onRename?: () => void;
    children: Snippet;
  }

  let { kind, path, allowNewFolder = true, triggerClass, onRename, children }: Props = $props();

  let pendingRename = false;
  let suppressCloseAutoFocus = false;

  const canDuplicate = $derived(kind === 'file' && /\.(mmd|mermaid)$/i.test(path));

  const revealLabel = $derived.by(() => {
    const os = getPlatform();
    if (os === 'macos') return m.action_reveal_macos();
    if (os === 'windows') return m.action_reveal_windows();
    return m.action_reveal_linux();
  });

  const getRelativePath = (fullPath: string): string => {
    const root = fileState.rootPath;
    if (!root) return fullPath;
    const normRoot = root.replace(/[/\\]+$/, '');
    if (fullPath === normRoot) return '.';
    if (fullPath.startsWith(normRoot + '/') || fullPath.startsWith(normRoot + '\\')) {
      return fullPath.slice(normRoot.length + 1);
    }
    return fullPath;
  };

  const copyText = async (text: string) => {
    try {
      await copyToClipboard(text);
      notify(m.path_copied());
    } catch {
      notify(m.copy_failed());
    }
  };

  const handleReveal = async () => {
    try {
      await revealInFileManager(path);
    } catch {
      notify(m.reveal_failed());
    }
  };

  const triggerPendingRename = () => {
    if (!pendingRename) return;
    pendingRename = false;
    onRename?.();
  };

  const handleRenameSelect = () => {
    pendingRename = true;
    suppressCloseAutoFocus = true;
    // Fallback in case onOpenChangeComplete does not fire; runs after menu close & click settle.
    requestAnimationFrame(() => {
      requestAnimationFrame(triggerPendingRename);
    });
  };

  const handleCloseAutoFocus = (e: Event) => {
    if (suppressCloseAutoFocus) {
      e.preventDefault();
      suppressCloseAutoFocus = false;
    }
  };
</script>

<ContextMenu.Root
  onOpenChange={(isOpen) => {
    if (isOpen) {
      pendingRename = false;
      suppressCloseAutoFocus = false;
    }
  }}
  onOpenChangeComplete={(isOpen) => {
    if (!isOpen) triggerPendingRename();
  }}>
  <ContextMenu.Trigger class={cn('group/ctx outline-none', triggerClass)}>
    {#snippet child({ props })}
      <div
        {...props}
        onpointerdown={(e) => {
          if (
            kind === 'root' &&
            e.pointerType !== 'mouse' &&
            e.target instanceof Element &&
            e.target.closest('[data-context-menu-trigger]') !== e.currentTarget
          ) {
            return;
          }
          (props.onpointerdown as ((e: PointerEvent) => void) | undefined)?.(e);
        }}>
        {@render children()}
      </div>
    {/snippet}
  </ContextMenu.Trigger>

  <ContextMenu.Content onCloseAutoFocus={handleCloseAutoFocus}>
    {#if kind === 'folder' || kind === 'root'}
      <ContextMenu.Item onSelect={() => void fileState.createFile(path)}>
        <AddIcon class="size-4 shrink-0 text-muted-foreground" />
        <span>{m.action_new_file()}</span>
      </ContextMenu.Item>
      <ContextMenu.Item disabled={!allowNewFolder} onSelect={() => void fileState.createDir(path)}>
        <FolderAddIcon class="size-4 shrink-0 text-muted-foreground" />
        <span>{m.action_new_folder()}</span>
      </ContextMenu.Item>
      <ContextMenu.Separator />
    {/if}

    {#if (kind === 'file' || kind === 'folder') && (onRename || canDuplicate)}
      {#if onRename}
        <ContextMenu.Item onSelect={handleRenameSelect}>
          <EditIcon class="size-4 shrink-0 text-muted-foreground" />
          <span>{m.action_rename()}</span>
        </ContextMenu.Item>
      {/if}
      {#if canDuplicate}
        <ContextMenu.Item onSelect={() => void fileState.duplicateFile(path)}>
          <DuplicateIcon class="size-4 shrink-0 text-muted-foreground" />
          <span>{m.action_duplicate()}</span>
        </ContextMenu.Item>
      {/if}
      <ContextMenu.Separator />
    {/if}

    <ContextMenu.Item onSelect={() => void handleReveal()}>
      <RevealIcon class="size-4 shrink-0 text-muted-foreground" />
      <span>{revealLabel}</span>
    </ContextMenu.Item>
    <ContextMenu.Item onSelect={() => void copyText(path)}>
      <CopyIcon class="size-4 shrink-0 text-muted-foreground" />
      <span>{m.action_copy_path()}</span>
    </ContextMenu.Item>
    {#if kind !== 'root' && fileState.rootPath}
      <ContextMenu.Item onSelect={() => void copyText(getRelativePath(path))}>
        <CopyIcon class="size-4 shrink-0 text-muted-foreground" />
        <span>{m.action_copy_relative_path()}</span>
      </ContextMenu.Item>
    {/if}

    {#if kind === 'file' || kind === 'folder'}
      <ContextMenu.Separator />
      <ContextMenu.Item
        class="text-destructive data-[highlighted]:text-destructive"
        onSelect={() => void fileState.deleteNode(path, kind === 'folder')}>
        <DeleteIcon class="size-4 shrink-0" />
        <span>{m.action_delete()}</span>
      </ContextMenu.Item>
    {/if}
  </ContextMenu.Content>
</ContextMenu.Root>

<script lang="ts">
  import CopyButton from '#lib/components/CopyButton.svelte';
  import { Button, buttonVariants } from '#lib/components/ui/button/index.js';
  import { Input } from '#lib/components/ui/input/index.js';
  import * as Popover from '#lib/components/ui/popover/index.js';
  import { Separator } from '#lib/components/ui/separator/index.js';
  import * as ToggleGroup from '#lib/components/ui/toggle-group/index.js';
  import { m } from '#lib/paraglide/messages.js';
  import { customDownloadDir } from '#lib/util/downloadDir.svelte.js';
  import { fileState } from '#lib/util/fileState.svelte.js';
  import { confirmDialog, openFolderDialog, writeBinaryFile } from '#lib/util/fileSystem.js';
  import { getRenderedSvg } from '#lib/util/state.svelte.js';
  import { cn } from '#lib/utils.js';
  import { toBase64, toUint8Array } from 'js-base64';
  import { onMount } from 'svelte';
  import { toast } from 'svelte-sonner';
  import { slide } from 'svelte/transition';
  import DownloadIcon from '~icons/material-symbols/download';
  import FolderIcon from '~icons/material-symbols/folder-open-outline-rounded';
  import ChevronDownIcon from '~icons/material-symbols/keyboard-arrow-down-rounded';
  import ExportIcon from '~icons/material-symbols/output-rounded';
  import ResetIcon from '~icons/material-symbols/restart-alt';

  type Exporter = (
    context: CanvasRenderingContext2D,
    image: HTMLImageElement
  ) => () => void | Promise<void>;

  let open = $state(false);
  let pngSizeOpen = $state(false);

  $effect(() => {
    if (!open) pngSizeOpen = false;
  });

  const getExportFileName = (extension: string) => {
    const activeTab = fileState.tabs.find((t) => t.id === fileState.activeTabId);
    const stem = (activeTab?.name ?? 'mermaid-diagram').replace(/\.(mmd|mermaid)$/i, '');
    return `${stem}.${extension}`;
  };

  const getSvgElement = () => {
    const snapshot = getRenderedSvg();
    if (!snapshot) {
      throw new Error('svg not found');
    }
    const svgElement = snapshot.svg.cloneNode(true) as SVGSVGElement;
    svgElement.setAttribute('xmlns:xlink', 'http://www.w3.org/1999/xlink');
    return svgElement;
  };

  const getBase64SVG = (
    svg?: SVGSVGElement,
    width?: number,
    height?: number,
    forCanvas = false
  ): string => {
    if (svg) {
      // Prevents the SVG size of the interface from being changed
      svg = svg.cloneNode(true) as SVGSVGElement;
    }
    if (height) {
      svg?.setAttribute('height', `${height}px`);
    }
    if (width) {
      svg?.setAttribute('width', `${width}px`);
    }
    // Workaround https://stackoverflow.com/questions/28690643/firefox-error-rendering-an-svg-image-to-html5-canvas-with-drawimage

    if (!svg) {
      svg = getSvgElement();
    }

    if (forCanvas) {
      // Remove external hrefs from <a> tags to prevent canvas taint
      svg.querySelectorAll('a').forEach((a) => {
        a.removeAttribute('href');
        a.removeAttribute('xlink:href');
        a.removeAttribute('target');
      });
    }

    svg.style.backgroundColor = window
      .getComputedStyle(document.body)
      .getPropertyValue('--background');

    const svgString = svg.outerHTML
      .replaceAll('<br>', '<br/>')
      .replaceAll(/<img([^>]*)>/g, (m, g: string) => `<img ${g} />`)
      // outerHTML writes U+00A0 as &nbsp;, which XML does not define
      .replaceAll('&nbsp;', '&#160;');

    return toBase64(`<?xml version="1.0" encoding="UTF-8"?>\n${svgString}`);
  };

  // Save export bytes to the download directory (the user-chosen one, or the
  // resolved system download folder by default), prompting before overwriting
  // an existing file. Notifies on success; a cancelled overwrite is a no-op;
  // any failure surfaces an error toast (no silent fallback).
  const saveExport = async (filename: string, bytes: Uint8Array): Promise<void> => {
    try {
      const { downloadDir: sysDownloadDir, join } = await import('@tauri-apps/api/path');
      const { exists } = await import('@tauri-apps/plugin-fs');
      const dir = customDownloadDir.value || defaultDownloadDir || (await sysDownloadDir());
      const target = await join(dir, filename);
      if (await exists(target)) {
        const ok = await confirmDialog(m.export_overwrite_confirm({ name: filename }));
        if (!ok) return;
      }
      await writeBinaryFile(target, bytes);
      void notifyDownload(dir, target);
    } catch (error) {
      console.error('[Export] export failed', error);
      toast.error(m.export_save_failed({ name: filename }));
    }
  };

  const getClampedImageSize = () =>
    Math.min(10000, Math.max(3, Math.round(Number(imageSize) || 1080)));

  const exportImage = async (event: Event, exporter: Exporter) => {
    event.stopPropagation();
    event.preventDefault();

    const snapshot = getRenderedSvg();
    if (!snapshot) {
      throw new Error('svg not found');
    }

    const { svg, width: contentWidth, height: contentHeight } = snapshot;
    if (!contentWidth || !contentHeight) {
      throw new Error('svg has invalid dimensions');
    }

    const canvas = document.createElement('canvas');
    const targetSize = getClampedImageSize();
    if (imageSizeMode === 'width') {
      const ratio = contentHeight / contentWidth;
      canvas.width = targetSize;
      canvas.height = Math.max(1, Math.round(targetSize * ratio));
    } else if (imageSizeMode === 'height') {
      const ratio = contentWidth / contentHeight;
      canvas.width = Math.max(1, Math.round(targetSize * ratio));
      canvas.height = targetSize;
    } else {
      const multiplier = 2;
      canvas.width = contentWidth * multiplier;
      canvas.height = contentHeight * multiplier;
    }

    const context = canvas.getContext('2d');
    if (!context) {
      throw new Error('context not found');
    }

    context.fillStyle = window.getComputedStyle(document.body).getPropertyValue('--background');
    context.fillRect(0, 0, canvas.width, canvas.height);

    const image = new Image();
    await new Promise<void>((resolve, reject) => {
      image.addEventListener('load', () => resolve(), { once: true });
      image.addEventListener('error', () => reject(new Error('Failed to load SVG image')), {
        once: true
      });
      image.src = `data:image/svg+xml;base64,${getBase64SVG(svg, canvas.width, canvas.height, true)}`;
    });

    await exporter(context, image)();
  };

  const downloadImage: Exporter = (context, image) => {
    return () => {
      const { canvas } = context;
      context.drawImage(image, 0, 0, canvas.width, canvas.height);
      const dataUrl = canvas.toDataURL('image/png');
      void saveExport(getExportFileName('png'), toUint8Array(dataUrl.split(',')[1]));
    };
  };

  const isClipboardAvailable = (): boolean => {
    return Object.prototype.hasOwnProperty.call(window, 'ClipboardItem');
  };

  const clipboardCopy: Exporter = (context, image) => {
    return async () => {
      const { canvas } = context;
      context.drawImage(image, 0, 0, canvas.width, canvas.height);
      // Use custom Tauri command: canvas → base64 PNG (~100KB) → Rust decodes → arboard
      const base64 = canvas.toDataURL('image/png').split(',')[1];
      const { invoke } = await import('@tauri-apps/api/core');
      await invoke('copy_image_to_clipboard', { pngBase64: base64 });
    };
  };

  const onCopyClipboard = async (event?: Event) => {
    if (!event) {
      return;
    }
    try {
      await exportImage(event, clipboardCopy);
    } catch (error) {
      console.error('[Export] copy failed', error);
      toast.error(m.copy_failed());
    }
  };

  const notifyDownload = async (dir: string, filePath: string) => {
    const { revealItemInDir } = await import('@tauri-apps/plugin-opener');
    toast(m.exported_to({ dir }), {
      duration: 6000,
      action: { label: m.toast_view(), onClick: () => void revealItemInDir(filePath) }
    });
  };

  const onDownloadPNG = async (event: Event) => {
    open = false;
    try {
      await exportImage(event, downloadImage);
    } catch (error) {
      console.error('[Export] PNG export failed', error);
      toast.error(m.export_failed());
    }
  };

  const onDownloadSVG = async () => {
    open = false;
    try {
      const base64 = getBase64SVG();
      await saveExport(getExportFileName('svg'), toUint8Array(base64));
    } catch (error) {
      console.error('[Export] SVG export failed', error);
      toast.error(m.export_failed());
    }
  };

  const chooseDownloadDir = async () => {
    const dir = await openFolderDialog();
    if (dir) customDownloadDir.value = dir;
  };

  const resetDownloadDir = () => {
    customDownloadDir.value = null;
  };

  let imageSizeMode: 'auto' | 'width' | 'height' = $state('auto');
  let imageSize = $state(1080);

  const pngSizeSummary = $derived.by(() => {
    if (imageSizeMode === 'width') return `${m.export_size_width()} ${getClampedImageSize()}px`;
    if (imageSizeMode === 'height') return `${m.export_size_height()} ${getClampedImageSize()}px`;
    return m.export_size_auto();
  });

  // Resolve the real system download folder once, so the picker shows an actual
  // path by default instead of a generic placeholder. When a custom directory
  // is set it takes precedence.
  let defaultDownloadDir = $state('');
  onMount(async () => {
    try {
      const { downloadDir: sysDownloadDir } = await import('@tauri-apps/api/path');
      defaultDownloadDir = await sysDownloadDir();
    } catch (error) {
      // downloadDir() can reject on Linux when XDG user-dirs aren't configured.
      // Leave defaultDownloadDir empty; saveExport still resolves a target lazily.
      console.error('[Export] failed to resolve system download folder', error);
    }
  });
  const activeDownloadDir = $derived(customDownloadDir.value ?? defaultDownloadDir);
</script>

<Popover.Root bind:open>
  <Popover.Trigger
    class={cn(
      buttonVariants({ variant: 'ghost', size: 'sm' }),
      'gap-1.5 pr-1.5 pl-2.5 text-foreground hover:bg-muted hover:text-foreground data-[state=open]:bg-muted [&_svg]:size-4'
    )}>
    <ExportIcon />
    {m.export_title()}
    <ChevronDownIcon class={['-ml-1 transition-transform', open && 'rotate-180']} />
  </Popover.Trigger>
  <Popover.Content
    align="end"
    sideOffset={8}
    class="flex w-72 flex-col gap-1.5 rounded-xl p-2 shadow-lg">
    <div class="grid grid-cols-2 gap-1.5">
      <Button
        size="sm"
        class="w-full gap-1.5 [&_svg]:size-4"
        onclick={onDownloadPNG}
        data-testid="download-PNG">
        <DownloadIcon />
        PNG
      </Button>
      <Button
        size="sm"
        class="w-full gap-1.5 [&_svg]:size-4"
        onclick={onDownloadSVG}
        data-testid="download-SVG">
        <DownloadIcon />
        SVG
      </Button>
    </div>

    {#if isClipboardAvailable()}
      <CopyButton
        size="sm"
        class="w-full gap-1.5 [&_svg]:size-4"
        onclick={onCopyClipboard}
        label={m.export_copy_image()} />
    {/if}

    <Separator class="my-0.5" />

    <button
      type="button"
      class="flex h-8 w-full items-center justify-between rounded-lg px-2 text-xs transition-colors hover:bg-muted"
      aria-expanded={pngSizeOpen}
      onclick={() => (pngSizeOpen = !pngSizeOpen)}>
      <span class="text-muted-foreground">{m.export_png_size()}</span>
      <span class="flex items-center gap-0.5 font-medium">
        {pngSizeSummary}
        <ChevronDownIcon
          class={[
            'size-4 text-muted-foreground transition-transform',
            !pngSizeOpen && '-rotate-90'
          ]} />
      </span>
    </button>

    {#if pngSizeOpen}
      <div class="flex flex-col gap-2 pb-1" transition:slide={{ duration: 150 }}>
        <ToggleGroup.Root
          type="single"
          variant="outline"
          size="sm"
          class="grid w-full grid-cols-3"
          bind:value={
            () => imageSizeMode,
            (v) => {
              if (v) imageSizeMode = v as 'auto' | 'width' | 'height';
            }
          }>
          <ToggleGroup.Item value="auto" class="text-xs">{m.export_size_auto()}</ToggleGroup.Item>
          <ToggleGroup.Item value="width" class="text-xs">{m.export_size_width()}</ToggleGroup.Item>
          <ToggleGroup.Item value="height" class="text-xs">
            {m.export_size_height()}
          </ToggleGroup.Item>
        </ToggleGroup.Root>
        {#if imageSizeMode !== 'auto'}
          <div class="relative flex items-center">
            <Input
              type="number"
              min="3"
              max="10000"
              class="h-8 [appearance:textfield] pr-8 text-xs shadow-none [&::-webkit-inner-spin-button]:appearance-none [&::-webkit-outer-spin-button]:appearance-none"
              bind:value={imageSize} />
            <span
              class="pointer-events-none absolute right-2.5 text-xs text-muted-foreground select-none">
              px
            </span>
          </div>
        {/if}
      </div>
    {/if}

    <div class="flex items-center gap-2 pl-2">
      <span class="shrink-0 text-xs text-muted-foreground">{m.export_save_to()}</span>
      <Button
        variant="outline"
        size="sm"
        class="h-8 min-w-0 flex-1 justify-start gap-1.5 bg-transparent px-2 text-xs font-normal shadow-none hover:bg-muted hover:text-foreground [&_svg]:size-4"
        title={activeDownloadDir || m.export_choose_folder()}
        onclick={chooseDownloadDir}>
        <FolderIcon class="text-muted-foreground" />
        <span class="min-w-0 flex-1 truncate text-left">{activeDownloadDir}</span>
      </Button>
      {#if customDownloadDir.value}
        <Button
          variant="outline"
          size="icon"
          class="size-8 shrink-0 bg-transparent shadow-none hover:bg-muted hover:text-foreground [&_svg]:size-4"
          title={m.export_reset_folder()}
          onclick={resetDownloadDir}>
          <ResetIcon class="text-muted-foreground" />
        </Button>
      {/if}
    </div>
  </Popover.Content>
</Popover.Root>

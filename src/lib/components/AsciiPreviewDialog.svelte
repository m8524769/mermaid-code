<script lang="ts">
  import { Button } from '#lib/components/ui/button/index.js';
  import * as Dialog from '#lib/components/ui/dialog/index.js';
  import { Separator } from '#lib/components/ui/separator/index.js';
  import * as ToggleGroup from '#lib/components/ui/toggle-group/index.js';
  import { m } from '#lib/paraglide/messages.js';
  import { renderAscii, type AsciiCharset, type AsciiPadding } from '#lib/util/mermaid.js';
  import { validatedState } from '#lib/util/state.svelte.js';
  import { copyToClipboard } from '#lib/util/util.js';
  import type { MermaidConfig } from 'mermaid';
  import { toast } from 'svelte-sonner';
  import { scale } from 'svelte/transition';
  import TextDiagramIcon from '~icons/material-symbols/article-outline-rounded';
  import CheckIcon from '~icons/material-symbols/check-rounded';
  import CopyIcon from '~icons/material-symbols/content-copy-outline-rounded';

  let { open = $bindable(false) }: { open?: boolean } = $props();

  let charset: AsciiCharset = $state('unicode');
  let padding: AsciiPadding = $state('compact');
  let text = $state('');
  let errorMessage = $state('');
  let isRendering = $state(false);
  let copied = $state(false);
  let copyTimer: ReturnType<typeof setTimeout> | undefined;
  let renderSeq = 0;

  const clearCopied = () => {
    if (copyTimer) {
      clearTimeout(copyTimer);
      copyTimer = undefined;
    }
    copied = false;
  };

  const resetOutput = (message = '') => {
    text = '';
    errorMessage = message;
  };

  $effect(() => {
    if (!open) {
      renderSeq++;
      isRendering = false;
      resetOutput();
      clearCopied();
      return;
    }

    const { code, mermaid: configRaw, error } = validatedState.current;
    const currentCharset = charset;
    const currentPadding = padding;
    const seq = ++renderSeq;
    clearCopied();

    if (!code.trim()) {
      resetOutput(m.actions_ascii_empty());
      isRendering = false;
      return;
    }

    if (error !== undefined) {
      resetOutput(m.actions_ascii_failed());
      isRendering = false;
      return;
    }

    let parsedConfig: MermaidConfig;
    try {
      const raw: unknown = JSON.parse(configRaw || '{}');
      parsedConfig =
        raw && typeof raw === 'object' && !Array.isArray(raw) ? (raw as MermaidConfig) : {};
    } catch {
      parsedConfig = {};
    }

    isRendering = true;
    errorMessage = '';

    void renderAscii(parsedConfig, code, {
      charset: currentCharset,
      padding: currentPadding
    })
      .then((result) => {
        if (seq !== renderSeq) return;
        text = result.text;
        errorMessage = '';
      })
      .catch((err) => {
        if (seq !== renderSeq) return;
        console.error('[AsciiPreviewDialog] render failed', err);
        resetOutput(m.actions_ascii_failed());
      })
      .finally(() => {
        if (seq === renderSeq) {
          isRendering = false;
        }
      });
  });

  $effect(() => () => clearCopied());

  const handleCopy = async () => {
    if (!text) return;
    try {
      await copyToClipboard(text);
      clearCopied();
      copied = true;
      copyTimer = setTimeout(() => {
        copied = false;
        copyTimer = undefined;
      }, 1500);
    } catch {
      toast.error(m.copy_failed());
    }
  };
</script>

<Dialog.Root bind:open>
  <Dialog.Content class="flex max-h-[85vh] w-[90vw] max-w-4xl flex-col gap-3">
    <Dialog.Header>
      <Dialog.Title class="flex items-center gap-2 text-xl">
        <TextDiagramIcon class="size-5" />
        {m.actions_ascii_title()}
      </Dialog.Title>
    </Dialog.Header>

    <div class="flex flex-wrap items-center justify-between gap-2">
      <div class="flex flex-wrap items-center gap-2">
        <ToggleGroup.Root
          type="single"
          variant="outline"
          size="sm"
          bind:value={
            () => charset,
            (v) => {
              if (v) charset = v as AsciiCharset;
            }
          }>
          <ToggleGroup.Item value="unicode">{m.actions_ascii_charset_unicode()}</ToggleGroup.Item>
          <ToggleGroup.Item value="ascii">{m.actions_ascii_charset_ascii()}</ToggleGroup.Item>
        </ToggleGroup.Root>
        <Separator orientation="vertical" class="mx-0.5 h-5" />
        <ToggleGroup.Root
          type="single"
          variant="outline"
          size="sm"
          bind:value={
            () => padding,
            (v) => {
              if (v) padding = v as AsciiPadding;
            }
          }>
          <ToggleGroup.Item value="compact">{m.actions_ascii_padding_compact()}</ToggleGroup.Item>
          <ToggleGroup.Item value="roomy">{m.actions_ascii_padding_roomy()}</ToggleGroup.Item>
        </ToggleGroup.Root>
      </div>
      <Button
        size="sm"
        class="text-sm [&_svg]:size-5"
        disabled={!text || isRendering}
        onclick={handleCopy}
        data-testid="copy-ascii-text">
        <div class="grid">
          {#key copied}
            <span transition:scale class="col-start-1 row-start-1">
              {#if copied}
                <CheckIcon />
              {:else}
                <CopyIcon />
              {/if}
            </span>
          {/key}
        </div>
        {m.copy()}
      </Button>
    </div>

    <div class="min-h-48 flex-1 overflow-auto rounded-md border bg-muted/40 p-4">
      {#if isRendering && !text}
        <div class="flex h-40 items-center justify-center text-sm text-muted-foreground">…</div>
      {:else if errorMessage}
        <div
          class="flex h-40 items-center justify-center text-center text-sm text-muted-foreground">
          {errorMessage}
        </div>
      {:else}
        <pre class="w-max font-mono text-xs leading-tight whitespace-pre select-text">{text}</pre>
      {/if}
    </div>
  </Dialog.Content>
</Dialog.Root>

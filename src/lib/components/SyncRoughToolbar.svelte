<script lang="ts">
  import AsciiPreviewDialog from '#lib/components/AsciiPreviewDialog.svelte';
  import FloatingToolbar from '#lib/components/FloatingToolbar.svelte';
  import { Button } from '#lib/components/ui/button/index.js';
  import { Separator } from '#lib/components/ui/separator/index.js';
  import { Toggle } from '#lib/components/ui/toggle/index.js';
  import { m } from '#lib/paraglide/messages.js';
  import { defaultState, inputState, updateCodeStore } from '#lib/util/state.svelte.js';
  import TextDiagramIcon from '~icons/material-symbols/article-outline-rounded';
  import RoughIcon from '~icons/material-symbols/draw-outline-rounded';
  import BackgroundIcon from '~icons/material-symbols/grid-4x4-rounded';

  if (inputState.grid === undefined) {
    // Handle cases where old states were saved without grid option
    updateCodeStore({ grid: defaultState.grid });
  }

  let asciiOpen = $state(false);
</script>

<FloatingToolbar>
  <Toggle
    bind:pressed={() => inputState.rough, (rough) => updateCodeStore({ rough })}
    size="sm"
    class="size-8 px-0"
    title={m.sync_hand_drawn()}>
    <RoughIcon />
  </Toggle>
  <Toggle
    bind:pressed={() => inputState.grid ?? defaultState.grid, (grid) => updateCodeStore({ grid })}
    size="sm"
    class="size-8 px-0"
    title={m.sync_background_grid()}>
    <BackgroundIcon />
  </Toggle>
  <Separator orientation="vertical" />
  <Button
    variant="ghost"
    size="icon"
    title={m.actions_ascii_title()}
    onclick={() => (asciiOpen = true)}
    data-testid="preview-ascii">
    <TextDiagramIcon />
  </Button>
</FloatingToolbar>

<AsciiPreviewDialog bind:open={asciiOpen} />

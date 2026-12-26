<script lang="ts">
  import { Button, type ButtonSize } from '#lib/components/ui/button/index.js';
  import { notify } from '#lib/util/notify.js';
  import { m } from '#lib/paraglide/messages.js';
  import { scale } from 'svelte/transition';
  import CheckIcon from '~icons/material-symbols/check-rounded';
  import CopyIcon from '~icons/material-symbols/content-copy-outline-rounded';

  let {
    onclick,
    label = m.copy(),
    size = 'default',
    class: className = ''
  }: {
    onclick: (event?: Event) => Promise<unknown>;
    label?: string;
    size?: ButtonSize;
    class?: string;
  } = $props();

  let showCheckIcon = $state(false);
</script>

<Button
  {size}
  class={className}
  onclick={async (event) => {
    try {
      showCheckIcon = true;
      setTimeout(() => {
        showCheckIcon = false;
      }, 1000);
      await onclick(event);
    } catch {
      notify(m.copy_failed());
    }
  }}>
  <div class="grid">
    {#key showCheckIcon}
      <span transition:scale class="col-start-1 row-start-1">
        {#if showCheckIcon}
          <CheckIcon />
        {:else}
          <CopyIcon />
        {/if}
      </span>
    {/key}
  </div>
  {label}
</Button>

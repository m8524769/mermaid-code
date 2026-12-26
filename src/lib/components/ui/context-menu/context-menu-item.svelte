<script lang="ts">
  import { cn } from '#lib/utils.js';
  import { ContextMenu as ContextMenuPrimitive } from 'bits-ui';

  let {
    ref = $bindable(null),
    class: className,
    ...restProps
  }: ContextMenuPrimitive.ItemProps = $props();
</script>

<ContextMenuPrimitive.Item
  bind:ref
  class={cn(
    'relative flex cursor-default items-center gap-2 rounded-sm px-2 py-1.5 text-xs outline-none select-none data-[disabled]:pointer-events-none data-[disabled]:opacity-50 data-[highlighted]:bg-muted data-[highlighted]:text-foreground',
    className
  )}
  {...restProps} />

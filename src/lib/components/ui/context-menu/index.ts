import { ContextMenu as ContextMenuPrimitive } from 'bits-ui';
import Content from './context-menu-content.svelte';
import Item from './context-menu-item.svelte';
import Separator from './context-menu-separator.svelte';

const Root = ContextMenuPrimitive.Root;
const Trigger = ContextMenuPrimitive.Trigger;

export {
  Root,
  Trigger,
  Content,
  Item,
  Separator,
  //
  Root as ContextMenu,
  Trigger as ContextMenuTrigger,
  Content as ContextMenuContent,
  Item as ContextMenuItem,
  Separator as ContextMenuSeparator
};

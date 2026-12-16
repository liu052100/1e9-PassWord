<script lang="ts">
  import { tick } from "svelte";
  import Icon from "@1e9pw/ui-shared/components/Icon.svelte";
  import { menuKey, menuPosition } from "../lib/vaultList";

  interface Props {
    isIncoming: boolean;
    onShare?: () => void;
    onManageGroup?: () => void;
    onMemberInfo?: () => void;
  }

  let { isIncoming, onShare, onManageGroup, onMemberInfo }: Props = $props();
  let menu: HTMLDivElement;
  let anchor: HTMLElement | null = null;
  let open = $state(false);
  let instant = $state(false);

  export async function show(row: HTMLElement, x: number, y: number) {
    anchor = row;
    instant = false;
    open = true;
    await tick();
    if (!menu || !open) return;
    const pos = menuPosition(x, y, menu.offsetWidth, menu.offsetHeight, innerWidth, innerHeight);
    menu.style.left = pos.x + "px";
    menu.style.top = pos.y + "px";
    menu.querySelector<HTMLButtonElement>(".pw-menu-row")?.focus({ preventScroll: true });
  }

  export function close(restore = false) {
    if (!open) return;
    open = false;
    if (restore) anchor?.focus({ preventScroll: true });
  }

  function run(action?: () => void) {
    instant = true;
    close(true);
    action?.();
  }

  function keydown(event: KeyboardEvent) {
    const rows = Array.from(menu.querySelectorAll<HTMLButtonElement>(".pw-menu-row:enabled"));
    const index = rows.indexOf(document.activeElement as HTMLButtonElement);
    const action = menuKey(event.key, event.shiftKey, Math.max(index, 0), rows.length);
    if (action === undefined) {
      if (event.key === "Tab" || event.ctrlKey || event.metaKey) close(true);
      return;
    }
    event.preventDefault();
    if (action === "close") close(true);
    else if (action === "execute") (document.activeElement as HTMLButtonElement).click();
    else if (typeof action === "number") rows[action]?.focus();
  }
</script>

<svelte:window
  onpointerdown={(e) => { if (open && !menu.contains(e.target as Node)) close(); }}
  onblur={() => close()}
  onresize={() => close()}
/>

<div
  bind:this={menu}
  role="menu"
  aria-label="分组操作"
  data-testid="group-context-menu"
  tabindex="-1"
  class="pw-item-menu"
  class:is-open={open}
  class:instant
  inert={!open}
  onkeydown={keydown}
>
  {#if isIncoming}
    <button
      role="menuitem"
      tabindex="-1"
      class="pw-menu-row"
      data-testid="group-menu-member-info"
      onclick={() => run(onMemberInfo)}
    >
      <Icon name="share" size={16} />共享详情与退出…
    </button>
  {:else}
    <button
      role="menuitem"
      tabindex="-1"
      class="pw-menu-row"
      data-testid="group-menu-share"
      onclick={() => run(onShare)}
    >
      <Icon name="share" size={16} />共享…
    </button>
    <button
      role="menuitem"
      tabindex="-1"
      class="pw-menu-row"
      data-testid="group-menu-manage"
      onclick={() => run(onManageGroup)}
    >
      <Icon name="edit" size={16} />管理分组设置
    </button>
  {/if}
</div>

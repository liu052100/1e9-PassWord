<script lang="ts">
  import { tick } from "svelte";
  import Icon from "@1e9pw/ui-shared/components/Icon.svelte";
  import { menuKey, menuPosition } from "../lib/vaultList";

  interface Props {
    copySecret?: () => void;
    copyUsername?: () => void;
    copyRef: () => void;
    details: () => void;
    trash: () => void;
    trashDisabled?: boolean;
    trashReason?: string;
  }

  let { copySecret, copyUsername, copyRef, details, trash, trashDisabled = false, trashReason }: Props = $props();
  let menu: HTMLDivElement;
  let anchor: HTMLElement;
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

  function close(restore = false) {
    if (!open) return;
    open = false;
    if (restore) anchor.focus({ preventScroll: true });
  }

  function run(action: () => void) {
    instant = true;
    close(true);
    action();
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

<div bind:this={menu} role="menu" aria-label="条目操作" tabindex="-1"
  class="pw-item-menu" class:is-open={open} class:instant inert={!open} onkeydown={keydown}>
  <div class="pw-menu-quick" role="group" aria-label="快捷操作">
    <button role="menuitem" tabindex="-1" disabled={!copySecret} onclick={() => copySecret && run(copySecret)}>
      <Icon name="copy" size={18} />复制密钥
    </button>
    <button role="menuitem" tabindex="-1" aria-label="复制 pw:// 引用" onclick={() => run(copyRef)}>
      <Icon name="link" tone="current" size={18} />复制引用
    </button>
    <button role="menuitem" tabindex="-1" onclick={() => run(details)}>
      <Icon name="details" size={18} />打开详情
    </button>
  </div>
  <button role="menuitem" tabindex="-1" class="pw-menu-row" onclick={() => run(details)}>
    <Icon name="details" size={16} />打开详情 <span>Enter</span>
  </button>
  <button role="menuitem" tabindex="-1" class="pw-menu-row" disabled={!copySecret} onclick={() => copySecret && run(copySecret)}>
    <Icon name="copy" size={16} />复制密钥
  </button>
  {#if copyUsername}
    <button role="menuitem" tabindex="-1" class="pw-menu-row" onclick={() => copyUsername && run(copyUsername)}>
      <Icon name="user" size={16} />复制用户名
    </button>
  {/if}
  <button role="menuitem" tabindex="-1" class="pw-menu-row" onclick={() => run(copyRef)}>
    <Icon name="link" tone="current" size={16} />复制 pw:// 引用
  </button>
  <hr />
  <button
    role="menuitem"
    tabindex="-1"
    class="pw-menu-row pw-menu-danger"
    disabled={trashDisabled}
    title={trashDisabled ? trashReason : undefined}
    onclick={() => !trashDisabled && run(trash)}
  >
    <Icon name="trash" tone="current" size={16} />移入回收站
  </button>
</div>

<script lang="ts">
  import { onMount } from "svelte";
  import type { Window } from "@tauri-apps/api/window";

  let { window: native }: { window: Window } = $props();
  let maximized = $state(false);
  const maximizeLabel = $derived(maximized ? "还原" : "最大化");

  async function updateState() {
    maximized = await native.isMaximized();
  }

  onMount(() => { void updateState(); });
</script>

<svelte:window onresize={updateState} />

<div class="caption" data-tauri-drag-region="false">
  <button type="button" aria-label="最小化" title="最小化" onclick={() => native.minimize()}>
    <svg viewBox="0 0 12 12" aria-hidden="true"><path d="M1 6.5h10" /></svg>
  </button>
  <button type="button" aria-label={maximizeLabel} title={maximizeLabel} onclick={() => native.toggleMaximize()}>
    <svg viewBox="0 0 12 12" aria-hidden="true">
      {#if maximized}
        <path d="M3.5 3.5v-2h7v7h-2 M1.5 3.5h7v7h-7z" />
      {:else}
        <rect x="1.5" y="1.5" width="9" height="9" />
      {/if}
    </svg>
  </button>
  <button class="close" type="button" aria-label="关闭" title="关闭" onclick={() => native.close()}>
    <svg viewBox="0 0 12 12" aria-hidden="true"><path d="m1 1 10 10M11 1 1 11" /></svg>
  </button>
</div>

<style>
  .caption {
    display: flex;
    margin: 0 -12px 0 var(--pw-space-2);
  }
  button {
    display: grid;
    place-items: center;
    width: 46px;
    height: calc(var(--pw-topbar-height) - 1px);
    border: 0;
    background: transparent;
    color: var(--pw-ink);
  }
  svg { width: 12px; height: 12px; fill: none; stroke: currentColor; }
  button:hover { background: var(--pw-wash); }
  button:active { background: var(--pw-wash-strong); }
  button:focus-visible { outline: none; box-shadow: var(--pw-focus-ring); }
  .close:hover { background: #c42b1c; color: white; }
</style>

<script lang="ts">
  import { fade } from "svelte/transition";
  // 程序内确认框：不用 window.confirm（Tauri 的 WebView 里它可能直接返回 true，不弹框）。
  // 打开时焦点落在“取消”一侧，Tab 限制在框内，Esc 等于取消，关闭后还原焦点。
  // 背景 inert 和快捷键拦截由使用方（App）负责，和 HelloConfirmModal 一样。
  interface Props {
    open: boolean;
    title: string;
    message: string;
    confirmLabel?: string;
    cancelLabel?: string;
    /** 确认的是危险操作（放弃、删除）时用红色按钮 */
    danger?: boolean;
    onConfirm: () => void;
    onCancel: () => void;
  }

  let {
    open,
    title,
    message,
    confirmLabel = "确定",
    cancelLabel = "取消",
    danger = false,
    onConfirm,
    onCancel
  }: Props = $props();

  let closing = $state(false);

  function cancel() {
    closing = !window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    onCancel();
  }

  let dialogEl = $state<HTMLDivElement | null>(null);
  let cancelBtn = $state<HTMLButtonElement | null>(null);

  $effect(() => {
    if (!open) return;
    closing = false;
    const previous = document.activeElement as HTMLElement | null;
    queueMicrotask(() => cancelBtn?.focus());
    return () => {
      // 背景在框打开时是 inert，等它解除后再还原焦点
      setTimeout(() => previous?.focus?.(), 0);
    };
  });

  function handleKeydown(e: KeyboardEvent) {
    if (e.key === "Escape") {
      e.preventDefault();
      cancel();
      return;
    }
    if (e.key !== "Tab" || !dialogEl) return;
    const focusables = Array.from(dialogEl.querySelectorAll<HTMLElement>("button:not([disabled])"));
    if (focusables.length === 0) return;
    const first = focusables[0]!;
    const last = focusables[focusables.length - 1]!;
    const active = document.activeElement;
    if (e.shiftKey && (active === first || !dialogEl.contains(active))) {
      e.preventDefault();
      last.focus();
    } else if (!e.shiftKey && (active === last || !dialogEl.contains(active))) {
      e.preventDefault();
      first.focus();
    }
  }
</script>

{#if open}
  <div class="pw-hello-modal is-open" out:fade={{ duration: closing ? 120 : 0 }}>
    <div
      bind:this={dialogEl}
      class="pw-hello-dialog"
      role="alertdialog"
      aria-modal="true"
      aria-labelledby="pw-confirm-title"
      aria-describedby="pw-confirm-message"
      tabindex="-1"
      data-testid="confirm-modal"
      onkeydown={handleKeydown}
    >
      <h3 id="pw-confirm-title">{title}</h3>
      <p id="pw-confirm-message" class="pw-hello-reason">{message}</p>
      <div class="pw-hello-actions">
        <button
          bind:this={cancelBtn}
          type="button"
          class="pw-btn pw-btn--glass"
          data-testid="confirm-modal-cancel"
          onclick={cancel}
        >
          {cancelLabel}
        </button>
        <button
          type="button"
          class="pw-btn {danger ? 'pw-btn--danger' : 'pw-btn--primary'}"
          data-testid="confirm-modal-ok"
          onclick={onConfirm}
        >
          {confirmLabel}
        </button>
      </div>
    </div>
  </div>
{/if}

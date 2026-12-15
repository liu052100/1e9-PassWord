<script lang="ts">
  import { fade } from "svelte/transition";
  import { confirmMethodLabel } from "../utils";
  interface Props {
    open: boolean;
    actionReason: string;
    channelInfo?: string;
    remainingSecs?: number;
    onConfirm: () => void;
    onCancel: () => void;
  }

  let {
    open,
    actionReason,
    channelInfo = "desktop · 1e9-PassWord · 本机通道",
    remainingSecs = 60,
    onConfirm,
    onCancel
  }: Props = $props();

  let closing = $state(false);

  function cancel() {
    closing = !window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    onCancel();
  }

  let dialogEl = $state<HTMLDivElement | null>(null);
  let denyBtn = $state<HTMLButtonElement | null>(null);
  let secondsLeft = $state(60);
  // 截止时间（毫秒）。剩余秒数按截止时间算，不按定时器回调次数算：
  // 计时器被暂停、节流后恢复时，过期的请求立即按拒绝处理
  let deadline = 0;

  function expired() {
    return Date.now() >= deadline;
  }

  function handleConfirm() {
    if (expired()) {
      onCancel();
      return;
    }
    onConfirm();
  }

  // 打开时：焦点落在“拒绝”，开始倒计时；到期按拒绝处理。关闭或卸载时清理计时器并还原焦点。
  $effect(() => {
    if (!open) return;
    closing = false;
    const previous = document.activeElement as HTMLElement | null;
    deadline = Date.now() + remainingSecs * 1000;
    secondsLeft = remainingSecs;
    queueMicrotask(() => denyBtn?.focus());
    const timer = setInterval(() => {
      const left = Math.ceil((deadline - Date.now()) / 1000);
      secondsLeft = Math.max(0, left);
      if (left <= 0) {
        clearInterval(timer);
        onCancel();
      }
    }, 250);
    return () => {
      clearInterval(timer);
      // 背景在弹窗打开时是 inert，等它解除后再还原焦点
      setTimeout(() => previous?.focus?.(), 0);
    };
  });

  // 焦点限制在弹窗内；Esc 等同拒绝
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
      class="pw-hello-dialog pw-hello-dialog--high"
      role="dialog"
      aria-modal="true"
      aria-labelledby="pw-hello-title"
      tabindex="-1"
      onkeydown={handleKeydown}
    >
      <div class="pw-hello-badge">{confirmMethodLabel()} 本机确认</div>
      <h3 id="pw-hello-title">高敏感条目访问确认</h3>
      <p class="pw-hello-reason">{actionReason}</p>
      <p class="pw-hello-meta pw-tabular">
        请求渠道：<code class="pw-mono">{channelInfo}</code> ·
        <span data-testid="hello-countdown">{secondsLeft} 秒</span>无响应自动拒绝
      </p>
      <div class="pw-hello-actions">
        <button bind:this={denyBtn} type="button" class="pw-btn pw-btn--glass" onclick={cancel}>
          拒绝 (Denied)
        </button>
        <button type="button" class="pw-btn pw-btn--primary" onclick={handleConfirm}>
          确认放行
        </button>
      </div>
    </div>
  </div>
{/if}

<script lang="ts">
  import { createFramePage, type FrameReply } from "./framePage";
  import SaveFields from "./SaveFields.svelte";
  import type { SaveMode, SaveView } from "./router";

  const TEXT: Record<SaveMode, { title: string; hint: string; action: string; done: string }> = {
    new: { title: "保存到 1e9-PassWord？", hint: "", action: "保存", done: "已保存" },
    changed: {
      title: "更新已保存的密码？",
      hint: "这次用的密码和保存的不同。旧密码会留在历史版本里。",
      action: "更新密码",
      done: "密码已更新"
    },
    exists: {
      title: "更新已保存的密码？",
      hint: "这是高敏感条目，改过密码才需要更新，更新时要本机确认。",
      action: "更新密码",
      done: "密码已更新"
    },
    locked: { title: "保存到 1e9-PassWord？", hint: "密码库已锁定，解锁后才能保存。", action: "去解锁", done: "已保存" }
  };

  let view = $state<SaveView | null>(null);
  let title = $state("");
  let groupId = $state("");
  let busy = $state(false);
  let done = $state("");
  let message = $state("");
  let blocked = $state(false);
  let rootEl = $state<HTMLElement | null>(null);

  const page = createFramePage({ ready: () => void load() });
  const text = $derived(view ? TEXT[view.mode] : null);

  async function load() {
    const res = await page.ask<FrameReply & { view?: SaveView | null }>({ type: "pw:save-load" });
    if (busy || done) return;
    // 已经存过了，或这次登录过期了
    if (!res.ok || !res.view) return page.close();
    if (view?.mode !== res.view.mode) {
      groupId = res.view.groupId;
      message = "";
      if (view) page.guard.restart();
    }
    view = res.view;
  }

  async function act(run: () => Promise<void>) {
    if (busy || !page.guard.allows()) return;
    busy = true;
    message = "";
    try {
      await run();
    } finally {
      busy = false;
    }
  }

  const save = () =>
    act(async () => {
      const res = await page.ask<FrameReply>({ type: "pw:save-confirm", title, groupId });
      if (res.ok) {
        done = text!.done;
        setTimeout(page.close, 1600);
      } else {
        message = res.error ?? "没有保存成功，请重试";
      }
    });

  const leave = (type: "pw:save-dismiss" | "pw:save-never") =>
    act(async () => {
      await page.ask({ type });
      page.close();
    });

  $effect(() => {
    if (!rootEl) return;
    const ro = new ResizeObserver(() => view && page.resize(rootEl!.getBoundingClientRect().height));
    ro.observe(rootEl);
    return () => ro.disconnect();
  });

  $effect(() => (rootEl ? page.watch(rootEl, (b) => (blocked = b && view !== null)) : undefined));

  // 锁定时等用户解锁，解锁后换成能保存的样子
  $effect(() => {
    if (view?.mode !== "locked") return;
    const timer = setInterval(() => void load(), 1200);
    return () => clearInterval(timer);
  });
</script>

<svelte:window onmessage={page.onMessage} />

<form
  bind:this={rootEl}
  class="card"
  aria-label={text?.title}
  data-testid="save-card"
  data-mode={view?.mode}
  onsubmit={(e) => {
    e.preventDefault();
    if (e.isTrusted) void save();
  }}
>
  {#if done}
    <strong class="title" role="status" data-testid="save-heading">{done}</strong>
  {:else if view && text}
    <div>
      <strong class="title" data-testid="save-heading">{text.title}</strong>
      <p class="sub">{view.mode === "new" || view.mode === "locked" ? view.site : view.title}{view.username ? ` · ${view.username}` : ""}</p>
    </div>
    {#if view.mode === "new"}
      <SaveFields {view} bind:title bind:groupId />
    {/if}
    {#if message}
      <p class="hint hint--error" role="alert" data-testid="save-message">{message}</p>
    {:else if blocked}
      <p class="hint hint--warn" role="alert">被网页内容挡住了，已停用。请点浏览器工具栏里的图标保存。</p>
    {:else if text.hint}
      <p class="hint">{text.hint}</p>
    {/if}
    <div class="actions">
      {#if view.mode === "new" || view.mode === "locked"}
        <button
          type="button"
          class="pw-btn pw-btn--subtle never"
          data-testid="save-never"
          disabled={busy || blocked}
          onclick={(e) => e.isTrusted && void leave("pw:save-never")}
        >
          此网站不再提示
        </button>
      {/if}
      <button
        type="button"
        class="pw-btn pw-btn--glass pw-btn--sm"
        data-testid="save-dismiss"
        disabled={busy || blocked}
        onclick={(e) => e.isTrusted && void leave("pw:save-dismiss")}
      >
        暂不
      </button>
      <button type="submit" class="pw-btn pw-btn--primary pw-btn--sm" data-testid="save-confirm" disabled={busy || blocked}>
        {busy ? (view.mode === "exists" ? "等待本机确认…" : "请稍候…") : text.action}
      </button>
    </div>
  {/if}
</form>

<style>
  .card {
    box-sizing: border-box;
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 14px;
    background: var(--pw-surface-overlay);
    border: 1px solid var(--pw-line-strong);
    border-radius: 12px;
    box-shadow: inset 0 2px 0 var(--pw-primary);
    color: var(--pw-ink-1);
    font-family: var(--pw-font-mono);
    font-size: 14px;
    line-height: 1.5;
  }
  .title {
    display: block;
    font-weight: 600;
  }
  .sub,
  .hint {
    margin: 0;
    color: var(--pw-ink-2);
    font-size: 12px;
    overflow-wrap: anywhere;
  }
  .hint--error {
    color: var(--pw-danger-text);
  }
  .hint--warn {
    color: var(--pw-amber-text);
  }
  .actions {
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 8px;
  }
  .never {
    margin-right: auto;
    margin-left: -6px;
    color: var(--pw-ink-2);
  }
</style>

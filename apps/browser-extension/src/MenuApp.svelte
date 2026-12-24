<script lang="ts">
  import Icon from "@1e9pw/ui-shared/components/Icon.svelte";
  import { createFramePage } from "./framePage";
  import { canGenerate, type MenuItem, type MenuReply, type MenuView } from "./inlineMenu";

  let view = $state<MenuView | null>(null);
  let selected = $state(-1);
  let busy = $state<string | null>(null);
  let error = $state("");
  let wakeNote = $state("");
  let blocked = $state(false);
  let rootEl = $state<HTMLElement | null>(null);
  let rowsEl = $state<HTMLElement | null>(null);
  /** 窗口太矮放不下时，列表框实际有多高；列表自己缩短、里面滚动，保证整块都露在外面 */
  let room = $state(0);
  const ROWS_MAX = 250;

  const GENERATE = "generate";
  const UNLOCK = "unlock";

  const page = createFramePage({ ready: () => void load(), moved: (height) => (room = height) });
  const { guard, ask, close } = page;

  /** 一行一个可选项，键盘和鼠标共用同一份顺序。 */
  const rows = $derived.by((): { id: string; item?: MenuItem }[] => {
    if (!view || view.state === "offline") return [];
    if (view.state === "locked") return [{ id: UNLOCK }];
    return [
      ...(canGenerate(view.purpose) ? [{ id: GENERATE }] : []),
      ...view.items.map((item) => ({ id: item.item_id, item }))
    ];
  });

  const emptyText = $derived(
    view?.state === "list" && rows.length === 0
      ? view.purpose === "totp"
        ? `${view.host} 没有保存验证码`
        : `${view.host} 没有保存账号`
      : ""
  );

  async function load() {
    const res = await ask<MenuReply & { view?: MenuView }>({ type: "pw:menu-load" });
    if (!res.ok || !res.view) {
      error = res.error ?? "";
      view ??= { state: "offline" };
      return;
    }
    if (view?.state === "locked" && res.view.state !== "locked") {
      wakeNote = "";
      guard.restart();
      selected = document.hasFocus() ? 0 : -1;
    }
    view = res.view;
  }

  async function choose(id: string) {
    if (busy || !guard.allows()) return;
    error = "";
    busy = id;
    try {
      if (id === UNLOCK) {
        const res = await ask<MenuReply & { message?: string; manualHint?: string }>({ type: "pw:menu-unlock" });
        wakeNote = res.ok ? "已打开桌面程序，解锁后这里会显示账号" : (res.manualHint ?? res.error ?? "没能打开桌面程序");
        return;
      }
      const res =
        id === GENERATE
          ? await ask<MenuReply>({ type: "pw:menu-generate" })
          : await ask<MenuReply>({ type: "pw:menu-pick", itemId: id });
      // 填好后内容脚本会收起列表
      if (!res.ok) error = res.error ?? "填充失败";
    } finally {
      busy = null;
    }
  }

  function onKeydown(e: KeyboardEvent) {
    if (!e.isTrusted || e.isComposing) return;
    if (e.key === "Escape" || e.key === "Tab") {
      e.preventDefault();
      close();
      return;
    }
    if (rows.length === 0) return;
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      if (e.key === "ArrowUp" && selected <= 0) return close();
      selected = Math.min(rows.length - 1, selected + (e.key === "ArrowDown" ? 1 : -1));
      rootEl?.querySelector(`[data-index="${selected}"]`)?.scrollIntoView({ block: "nearest" });
    } else if (e.key === "Enter") {
      e.preventDefault();
      const row = rows[selected];
      if (row && !e.repeat) void choose(row.id);
    }
  }

  // 高度跟着内容走
  $effect(() => {
    if (!rootEl) return;
    const ro = new ResizeObserver(() => {
      if (!rootEl || !view) return;
      // 报没缩短时该有的高度，不然缩短后就再也长不回来
      const hidden = rowsEl ? Math.min(ROWS_MAX, rowsEl.scrollHeight) - rowsEl.clientHeight : 0;
      page.resize(rootEl.getBoundingClientRect().height + Math.max(0, hidden));
    });
    ro.observe(rootEl);
    return () => ro.disconnect();
  });

  $effect(() => (rootEl ? page.watch(rootEl, (b) => (blocked = b && view !== null)) : undefined));

  // 锁定时等用户解锁，解锁后自动换成账号列表
  $effect(() => {
    if (view?.state !== "locked") return;
    const timer = setInterval(() => void load(), 1200);
    return () => clearInterval(timer);
  });
</script>

<svelte:window
  onmessage={page.onMessage}
  onkeydown={onKeydown}
  onfocus={() => {
    if (selected < 0) selected = 0;
  }}
  onblur={() => (selected = -1)}
/>

<!-- 鼠标按下时不抢焦点：光标留在网页的输入框里 -->
<div
  bind:this={rootEl}
  class="menu"
  role="listbox"
  tabindex="-1"
  aria-label="1e9-PassWord 账号列表"
  data-testid="inline-menu"
  data-state={view?.state ?? "loading"}
  style:max-height={room ? `${room}px` : null}
  onmousedown={(e) => e.preventDefault()}
>
  {#if blocked}
    <p class="note note--warn" role="alert">列表被网页内容挡住了，已停用。请点浏览器工具栏里的图标填充。</p>
  {/if}

  {#if view?.state === "offline"}
    <p class="note" data-testid="inline-menu-note">连接不上 1e9-PassWord，请先打开桌面程序。</p>
  {:else if emptyText}
    <p class="note" data-testid="inline-menu-note">{emptyText}</p>
  {:else if rows.length > 0}
    <div class="rows" bind:this={rowsEl} style:max-height="{ROWS_MAX}px">
      {#each rows as row, i (row.id)}
        <button
          type="button"
          role="option"
          aria-selected={selected === i}
          tabindex="-1"
          class="row"
          class:is-selected={selected === i}
          class:is-high={row.item?.high}
          data-index={i}
          data-testid={row.item ? "inline-menu-item" : `inline-menu-${row.id}`}
          disabled={blocked || (busy !== null && busy !== row.id)}
          onclick={(e) => e.isTrusted && void choose(row.id)}
        >
          {#if row.item}
            <Icon template="login" size={18} highSensitive={row.item.high} />
            <span class="text">
              <span class="title">
                <span class="name">{row.item.title}</span>
                {#if row.item.high}<span class="pw-badge pw-badge--amber">高敏感</span>{/if}
                {#if row.item.site}<span class="pw-badge pw-badge--neutral">{row.item.site}</span>{/if}
              </span>
              <span class="sub">
                {#if busy === row.id}
                  {row.item.high ? "等待本机确认…" : "正在填充…"}
                {:else}
                  {row.item.username || "没有用户名"}
                {/if}
              </span>
            </span>
          {:else if row.id === GENERATE}
            <Icon name="dice" size={18} tone="orange" />
            <span class="text">
              <span class="title"><span class="name">使用强密码</span></span>
              <span class="sub">{busy === row.id ? "正在生成…" : "随机 20 位，提交后可保存"}</span>
            </span>
          {:else}
            <Icon name="lock" size={18} tone="yellow" />
            <span class="text">
              <span class="title"><span class="name">解锁 1e9-PassWord</span></span>
              <span class="sub">{wakeNote || "解锁后显示这个网站的账号"}</span>
            </span>
          {/if}
        </button>
      {/each}
    </div>
  {/if}

  {#if error}
    <p class="note note--error" role="alert" data-testid="inline-menu-error">{error}</p>
  {/if}
</div>

<style>
  .menu {
    box-sizing: border-box;
    display: flex;
    flex-direction: column;
    overflow: hidden;
    padding: 4px;
    background: var(--pw-surface-overlay);
    border: 1px solid var(--pw-line-strong);
    border-radius: 10px;
    color: var(--pw-ink-1);
    font-family: var(--pw-font-mono);
    font-size: 13px;
    line-height: 1.45;
    outline: none;
    user-select: none;
  }
  .rows {
    /* 最多露出五行半，看得出还能往下滚 */
    flex: 0 1 auto;
    min-height: 0;
    overflow-y: auto;
    scrollbar-width: thin;
  }
  .row {
    box-sizing: border-box;
    display: flex;
    align-items: center;
    gap: 10px;
    width: 100%;
    min-height: 44px;
    margin: 0;
    padding: 4px 8px;
    border: 0;
    border-radius: 6px;
    background: transparent;
    color: inherit;
    font: inherit;
    text-align: left;
    cursor: pointer;
  }
  .row:hover:not(:disabled) {
    background: var(--pw-surface-3);
  }
  .row.is-selected:not(:disabled) {
    background: var(--pw-primary-soft);
  }
  .row.is-high {
    box-shadow: inset 2px 0 0 var(--pw-amber);
  }
  .row:disabled {
    opacity: 0.5;
    cursor: default;
  }
  .text {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }
  .title {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    font-weight: 600;
  }
  .name {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .title :global(.pw-badge) {
    flex-shrink: 0;
    font-weight: 400;
  }
  .sub {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--pw-ink-2);
    font-size: 12px;
  }
  .note {
    flex-shrink: 0;
    margin: 0;
    padding: 8px;
    color: var(--pw-ink-2);
    font-size: 12px;
    overflow-wrap: anywhere;
  }
  .note--warn {
    color: var(--pw-amber-text);
  }
  .note--error {
    color: var(--pw-danger-text);
  }
</style>

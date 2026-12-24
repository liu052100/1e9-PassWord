<script lang="ts">
  import { onMount, tick } from "svelte";
  import { getCurrentWindow } from "@tauri-apps/api/window";
  import Icon from "@1e9pw/ui-shared/components/Icon.svelte";
  import HelloConfirmModal from "@1e9pw/ui-shared/components/HelloConfirmModal.svelte";
  import { extractHostname, usernameField, type ItemSummary } from "@1e9pw/ui-shared";
  import { createAppearance } from "./lib/appearance";
  import { recentItems } from "./lib/recent";
  import { AgentOfflineError, createDesktopBridge, type SecretCopySource } from "./lib/transport";

  type Screen = "loading" | "offline" | "setup" | "locked" | "ready";
  type Action = "password" | "username" | "totp" | "open";

  const SEARCH_LIMIT = 30;
  const RECENT_LIMIT = 6;
  /** 复制成功后停一下再收起，看得到结果 */
  const DONE_MS = 800;

  // 只有假 agent 的测试构建会用到；真程序的确认框由 agent 弹出
  let mockConfirm = $state<{ reason: string; resolve: (ok: boolean) => void } | null>(null);
  const bridge = createDesktopBridge(
    (info) => new Promise((resolve) => (mockConfirm = { reason: info.actionLabel, resolve }))
  );

  let screen = $state<Screen>("loading");
  let query = $state("");
  let items = $state<ItemSummary[]>([]);
  let selected = $state(0);
  let password = $state("");
  /** 正在做的事；有值时不收起、不接受别的操作 */
  let busy = $state("");
  let done = $state("");
  let error = $state("");
  let input = $state<HTMLInputElement | null>(null);
  let list = $state<HTMLElement | null>(null);

  const current = $derived(items[selected]);
  const secret = $derived(current?.fields.find((f) => f.kind === "password" || f.kind === "ssh_private_key"));
  const username = $derived(current ? usernameField(current.fields) : undefined);
  const actions = $derived(
    current
      ? [
          { id: "password" as Action, label: secret ? `复制${secret.label}` : "打开条目", keys: "Enter", on: true },
          { id: "username" as Action, label: "复制用户名", keys: "Shift+Enter", on: Boolean(username) },
          { id: "totp" as Action, label: "复制验证码", keys: "Ctrl+Enter", on: current.has_totp },
          { id: "open" as Action, label: "打开条目", keys: "Alt+Enter", on: Boolean(secret) }
        ].filter((a) => a.on)
      : []
  );

  const text = (e: unknown) => (e instanceof Error ? e.message : String(e));

  let appearance: ReturnType<typeof createAppearance> | undefined;
  function applyAppearance() {
    // 每次打开重读一遍，跟上主窗口里改过的主题和字体
    appearance?.destroy();
    appearance = createAppearance(
      document.documentElement,
      { getItem: (k) => localStorage.getItem(k), setItem: () => {} },
      (q) => window.matchMedia(q),
      bridge.isTauri ? getCurrentWindow() : undefined
    );
  }

  let doneTimer: ReturnType<typeof setTimeout> | undefined;
  // 每次弹出、收起都算新的一轮；上一轮没做完的事回来后不再动界面
  let round = 0;
  function reset() {
    clearTimeout(doneTimer);
    round += 1;
    seq += 1;
    query = password = busy = done = error = "";
    items = [];
    selected = 0;
  }

  async function open() {
    applyAppearance();
    reset();
    const mine = round;
    await load();
    await tick();
    if (mine === round) input?.focus();
  }

  function hide() {
    reset();
    void bridge.quick.hide();
  }

  async function load() {
    const mine = round;
    try {
      const st = await bridge.request({ type: "status" });
      if (mine !== round) return;
      if (st.type !== "status") throw new Error("message" in st ? st.message : "读不到后台程序的状态");
      screen = !st.initialized ? "setup" : st.locked ? "locked" : "ready";
      if (screen === "ready") await search();
    } catch (e: unknown) {
      if (mine !== round) return;
      screen = "offline";
      if (!(e instanceof AgentOfflineError)) error = text(e);
    }
  }

  // 只认最后一次输入的结果
  let seq = 0;
  async function search() {
    const mine = ++seq;
    const q = query.trim();
    error = "";
    try {
      const found = q ? await find(q) : await recent();
      if (mine !== seq) return;
      items = found;
      selected = 0;
    } catch (e: unknown) {
      if (mine === seq) error = text(e);
    }
  }

  async function find(q: string): Promise<ItemSummary[]> {
    const res = await bridge.request({ type: "search", query: q, limit: SEARCH_LIMIT });
    if (res.type === "items") return res.items;
    return refused(res);
  }

  async function recent(): Promise<ItemSummary[]> {
    const [all, log] = await Promise.all([
      bridge.request({ type: "list" }),
      bridge.request({ type: "log", limit: 200 })
    ]);
    if (all.type !== "items") return refused(all);
    return log.type === "log" ? recentItems(log.entries, all.items, RECENT_LIMIT) : [];
  }

  function refused(res: { type: string; code?: string; message?: string }): never {
    if (res.type === "error" && res.code === "locked") {
      screen = "locked";
      void tick().then(() => input?.focus());
    }
    throw new Error(res.message ?? "后台程序没有按预期回复");
  }

  async function unlock(e: SubmitEvent) {
    e.preventDefault();
    if (busy || !password) return;
    const mine = round;
    const typed = password;
    password = "";
    busy = "正在解锁…";
    error = "";
    try {
      const res = await bridge.request({ type: "unlock", password: typed });
      if (mine !== round) return;
      if (res.type === "error" || res.type === "denied") error = res.message;
      else await load();
    } catch (err: unknown) {
      if (mine === round) error = text(err);
    } finally {
      if (mine === round) busy = "";
    }
    await tick();
    if (mine === round) input?.focus();
  }

  async function startAgent() {
    if (busy) return;
    const mine = round;
    busy = "正在启动…";
    error = "";
    try {
      await bridge.startAgent();
      if (mine === round) await load();
    } catch (e: unknown) {
      if (mine === round) error = text(e);
    } finally {
      if (mine === round) busy = "";
    }
    await tick();
    if (mine === round) input?.focus();
  }

  function run(action: Action) {
    const item = current;
    if (!item || busy || done) return;
    if (action === "open" || (action === "password" && !secret)) {
      reset();
      void bridge.quick.openMain(item.id);
      return;
    }
    if (action === "totp") {
      if (item.has_totp) void copy(item, "验证码", { source: "totp", target: { item_id: item.id } });
      return;
    }
    const field = action === "password" ? secret : username;
    if (field) void copy(item, field.label, { source: "field", item_id: item.id, field_id: field.id });
  }

  async function copy(item: ItemSummary, label: string, source: SecretCopySource) {
    const mine = round;
    const high = item.sensitivity === "high";
    busy = high ? "等待本机确认…" : "正在复制…";
    error = "";
    try {
      if (high) await bridge.quick.confirming(true);
      const secs = await bridge.copySecret(source);
      if (mine !== round) return;
      done = `已复制${label}，${secs} 秒后清空剪贴板`;
      doneTimer = setTimeout(hide, DONE_MS);
    } catch (e: unknown) {
      if (mine !== round) return;
      error = text(e);
      // 确认框关掉后焦点不一定回来
      void bridge.quick.focus();
      input?.focus();
    } finally {
      if (mine === round) {
        busy = "";
        if (high) void bridge.quick.confirming(false);
      }
    }
  }

  function onKeydown(e: KeyboardEvent) {
    // 输入法正在选字时，回车和方向键归输入法；确认框处理过的 Esc 不再处理一遍
    if (e.isComposing || e.defaultPrevented || mockConfirm) return;
    if (e.key === "Escape") {
      e.preventDefault();
      if (busy) return;
      if (query && screen === "ready") {
        query = "";
        void search();
      } else hide();
      return;
    }
    if (screen !== "ready") return;
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      if (items.length === 0) return;
      const step = e.key === "ArrowDown" ? 1 : items.length - 1;
      selected = (selected + step) % items.length;
      void tick().then(() => list?.children[selected]?.scrollIntoView({ block: "nearest" }));
    } else if (e.key === "Enter" && !(e.target instanceof HTMLButtonElement)) {
      e.preventDefault();
      run(e.altKey ? "open" : e.ctrlKey ? "totp" : e.shiftKey ? "username" : "password");
    }
  }

  onMount(() => {
    const stops = [
      bridge.quick.onOpen(() => void open()),
      bridge.quick.onClose(reset),
      // 点到别处就收起；等本机确认时焦点会跑到确认框上，不能收
      bridge.quick.onBlur(() => {
        if (!busy) hide();
      })
    ];
    applyAppearance();
    void bridge.quick.ready();
    return () => {
      stops.forEach((stop) => stop());
      appearance?.destroy();
      clearTimeout(doneTimer);
    };
  });

  const subtitle = (item: ItemSummary) =>
    [item.urls.map((u) => extractHostname(u)).find(Boolean), item.group_name].filter(Boolean).join(" · ");
</script>

<svelte:window onkeydown={onKeydown} />

<main class="pw-app-stage quick" aria-label="快速搜索" inert={mockConfirm !== null}>
  {#if screen === "ready"}
    <label class="search">
      <Icon name="search" size={18} />
      <input
        bind:this={input}
        bind:value={query}
        oninput={() => void search()}
        type="text"
        role="combobox"
        aria-label="搜索密码库"
        aria-expanded={items.length > 0}
        aria-controls="quick-list"
        aria-activedescendant={current ? `quick-${selected}` : undefined}
        placeholder="搜索名称、网址或标签"
        autocomplete="off"
        spellcheck="false"
        data-testid="quick-input"
      />
    </label>

    <div class="body">
      {#if items.length > 0}
        {#if !query.trim()}<div class="caption">最近使用</div>{/if}
        <div class="rows" id="quick-list" role="listbox" aria-label="条目" bind:this={list}>
          {#each items as item, i (item.id)}
            <!-- 键盘由搜索框统一处理，行只接鼠标 -->
            <!-- svelte-ignore a11y_click_events_have_key_events -->
            <div
              id="quick-{i}"
              class="row"
              class:is-selected={i === selected}
              class:is-high={item.sensitivity === "high"}
              role="option"
              tabindex="-1"
              aria-selected={i === selected}
              data-testid="quick-row"
              onmousedown={(e) => e.preventDefault()}
              onclick={() => (selected = i)}
              ondblclick={() => {
                selected = i;
                run("password");
              }}
            >
              <Icon template={item.template} highSensitive={item.sensitivity === "high"} size={18} />
              <span class="main">
                <span class="title">{item.title}</span>
                <span class="sub">{subtitle(item)}</span>
              </span>
              {#if item.sensitivity === "high"}<span class="pw-badge pw-badge--amber">高敏感</span>{/if}
            </div>
          {/each}
        </div>
      {:else}
        <p class="empty">{query.trim() ? "没有找到条目" : "复制或填充过的条目会出现在这里"}</p>
      {/if}
    </div>

    <footer>
      {#if busy || done || error}
        <span class="status" class:is-error={error} class:is-done={done} role="status" data-testid="quick-status">
          {busy || done || error}
        </span>
      {:else}
        {#each actions as a (a.id)}
          <button type="button" tabindex="-1" onmousedown={(e) => e.preventDefault()} onclick={() => run(a.id)}>
            {a.label}<span class="pw-kbd">{a.keys}</span>
          </button>
        {/each}
      {/if}
    </footer>
  {:else if screen === "locked"}
    <form class="center" onsubmit={unlock}>
      <Icon name="lock" size={28} />
      <label for="quick-password">密码库已锁定，输入主密码解锁</label>
      <div class="pw-input-group" class:is-error={error}>
        <input
          id="quick-password"
          class="pw-input"
          type="password"
          autocomplete="off"
          bind:this={input}
          bind:value={password}
          disabled={busy !== ""}
        />
      </div>
      {#if error}<p class="error" role="alert">{error}</p>{/if}
      <button class="pw-btn pw-btn--primary" disabled={busy !== "" || !password}>{busy || "解锁"}</button>
    </form>
  {:else if screen === "offline"}
    <div class="center">
      <Icon name="plug" size={28} />
      <p>后台程序没有运行</p>
      {#if error}<p class="error" role="alert">{error}</p>{/if}
      <button type="button" class="pw-btn pw-btn--primary" disabled={busy !== ""} onclick={startAgent}>
        {busy || "启动后台程序"}
      </button>
    </div>
  {:else if screen === "setup"}
    <div class="center">
      <Icon name="logo" size={28} />
      <p>还没有建立密码库</p>
      <button type="button" class="pw-btn pw-btn--primary" onclick={() => void bridge.quick.openMain()}>
        打开主窗口设置
      </button>
    </div>
  {/if}
</main>

{#if mockConfirm}
  <HelloConfirmModal
    open
    actionReason={mockConfirm.reason}
    onConfirm={() => {
      mockConfirm?.resolve(true);
      mockConfirm = null;
    }}
    onCancel={() => {
      mockConfirm?.resolve(false);
      mockConfirm = null;
    }}
  />
{/if}

<style>
  .quick {
    box-sizing: border-box;
    display: flex;
    flex-direction: column;
    background: var(--pw-surface);
    color: var(--pw-ink);
    border: 1px solid var(--pw-line-strong);
    user-select: none;
  }
  .search {
    display: flex;
    align-items: center;
    gap: 12px;
    flex: none;
    height: 56px;
    padding: 0 18px;
    border-bottom: 1px solid var(--pw-line);
    color: var(--pw-ink-2);
  }
  .search input {
    flex: 1;
    min-width: 0;
    border: 0;
    outline: none;
    background: transparent;
    color: var(--pw-ink);
    font: inherit;
    font-size: 17px;
  }
  /* 小窗里焦点总在搜索框，不画焦点框 */
  .search input:focus-visible { outline: none !important; box-shadow: none !important; }
  .search input::placeholder { color: var(--pw-ink-3); }
  .body { flex: 1; min-height: 0; display: flex; flex-direction: column; padding: 6px; }
  .caption { flex: none; padding: 4px 12px; font-size: var(--pw-text-sm); color: var(--pw-ink-2); }
  .rows { flex: 1; min-height: 0; overflow-y: auto; }
  .row {
    display: flex;
    align-items: center;
    gap: 12px;
    height: 46px;
    padding: 0 12px;
    border-radius: var(--pw-radius-md);
    cursor: default;
  }
  .row:hover { background: var(--pw-wash); }
  .row.is-selected { background: var(--pw-selection); }
  .row.is-high { box-shadow: inset 2px 0 var(--pw-amber); }
  .main { display: flex; flex-direction: column; flex: 1; min-width: 0; line-height: 1.4; }
  .title { font-weight: 600; }
  .title, .sub { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .sub { font-size: var(--pw-text-sm); color: var(--pw-ink-2); }
  .empty { margin: auto; font-size: var(--pw-text-sm); color: var(--pw-ink-2); }
  footer {
    display: flex;
    align-items: center;
    flex: none;
    height: 42px;
    padding: 0 12px;
    border-top: 1px solid var(--pw-line);
    font-size: var(--pw-text-sm);
    color: var(--pw-ink-2);
    white-space: nowrap;
    overflow: hidden;
  }
  footer button {
    display: flex;
    align-items: center;
    gap: 6px;
    height: 28px;
    padding: 0 6px;
    border: 0;
    border-radius: var(--pw-radius-sm);
    background: transparent;
    color: inherit;
    font: inherit;
    cursor: pointer;
  }
  footer button:hover { background: var(--pw-wash); color: var(--pw-ink); }
  footer .pw-kbd { font-size: 11px; padding: 0 4px; }
  .status { padding: 0 6px; overflow: hidden; text-overflow: ellipsis; }
  .status.is-done { color: var(--pw-ai-text); }
  .status.is-error, .error { color: var(--pw-danger-text); }
  .center {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 12px;
    width: 320px;
    margin: auto;
    color: var(--pw-ink-2);
  }
  .center p { margin: 0; text-align: center; }
  .center .pw-input-group { width: 100%; }
  .error { font-size: var(--pw-text-sm); }
</style>

<script lang="ts">
  import Icon from "@1e9pw/ui-shared/components/Icon.svelte";
  import TotpRing from "@1e9pw/ui-shared/components/TotpRing.svelte";
  import Toast from "@1e9pw/ui-shared/components/Toast.svelte";
  import {
    createMockAgent,
    detectDesktopOs,
    extractHostname,
    formatTimeShort,
    usernameField,
    type FieldMeta,
    type FillCandidate,
    type ItemSummary,
    type Request,
    type Response,
    type StatusInfo,
    type TotpValue
  } from "@1e9pw/ui-shared";
  import { pageAllowsPassword } from "./formLogic";
  import type { SaveMode, SaveView } from "./router";
  import SaveFields from "./SaveFields.svelte";
  import { sendToTopFrameWithReinject } from "./tabFill";

  declare const __PW_EXT_MOCK__: boolean;

  // 独立预览兜底（只在测试构建里存在；正式构建不带任何假数据）
  const fallbackMock = __PW_EXT_MOCK__
    ? createMockAgent({ initialized: true, locked: false, channel: "browser" })
    : null;

  function isChromeExtensionEnv(): boolean {
    return typeof chrome !== "undefined" && Boolean(chrome.runtime?.id);
  }

  async function callAgent(request: Request): Promise<Response> {
    if (!isChromeExtensionEnv()) {
      if (!fallbackMock) throw new Error("请在浏览器扩展中打开");
      return fallbackMock.request(request, "browser");
    }
    return new Promise<Response>((resolve, reject) => {
      chrome.runtime.sendMessage({ type: "pw:agent-request", request }, (res) => {
        if (chrome.runtime.lastError) {
          reject(new Error(chrome.runtime.lastError.message));
          return;
        }
        if (!res?.ok) {
          reject(new Error(res?.error || "原生消息桥未响应"));
          return;
        }
        resolve(res.response as Response);
      });
    });
  }

  let targetTabId = $state<number | null>(null);
  // 当前标签页网址；取不到（chrome:// 等内置页、data:/file: 页面）时为空，不做任何匹配和填充
  let activeUrl = $state("");
  let status = $state<StatusInfo | null>(null);
  let nativeOfflineError = $state("");

  let searchQuery = $state("");
  let candidates = $state<FillCandidate[]>([]);
  let searchItems = $state<ItemSummary[]>([]);
  let totpByItem = $state<Record<string, TotpValue>>({});
  let selectedIdx = $state(0);
  let fillingItemId = $state<string | null>(null);

  // 待保存登录内联提示
  let pendingSave = $state<SaveView | null>(null);
  let saveTitle = $state("");
  let saveGroupId = $state("");
  /** 用户选过“此网站不再提示” */
  let neverSave = $state(false);
  /** 打开账号列表的快捷键；用户没设置就是空 */
  let shortcut = $state("");
  const PENDING_HEAD: Record<SaveMode, string> = {
    new: "刚提交的新登录",
    changed: "密码和已保存的不同",
    exists: "已保存过这个账号",
    locked: "刚提交的登录"
  };

  // 内联密码生成器面板
  const GEN_PRESETS = [16, 24, 32] as const;
  let generatorOpen = $state(false);
  let genLength = $state(24);
  let genUppercase = $state(true);
  let genDigits = $state(true);
  let genSymbols = $state(true);
  let genAvoidAmbiguous = $state(false);
  let generatedPw = $state("");

  // 锁定态唤起桌面端反馈
  let wakeMessage = $state("");
  let wakeManualHint = $state("");

  // Toast 提示
  let toastMsg = $state("");
  let toastVisible = $state(false);
  let toastCountdown = $state(0);
  let toastTimer: ReturnType<typeof setInterval> | null = null;
  let searchInputEl = $state<HTMLInputElement | null>(null);

  function showToast(msg: string, countdownSecs = 0) {
    if (toastTimer) clearInterval(toastTimer);
    toastMsg = msg;
    toastCountdown = countdownSecs;
    toastVisible = true;
    if (countdownSecs > 0) {
      toastTimer = setInterval(() => {
        if (toastCountdown <= 1) {
          if (toastTimer) clearInterval(toastTimer);
          toastCountdown = 0;
          toastMsg = "剪贴板已清空";
          setTimeout(() => (toastVisible = false), 1400);
        } else {
          toastCountdown -= 1;
        }
      }, 1000);
    } else {
      toastTimer = setInterval(() => {
        if (toastTimer) clearInterval(toastTimer);
        toastVisible = false;
      }, 2200);
    }
  }

  function httpUrlOrEmpty(u: string | null | undefined): string {
    if (!u) return "";
    try {
      const p = new URL(u);
      return p.protocol === "https:" || p.protocol === "http:" ? p.href : "";
    } catch {
      return "";
    }
  }

  async function resolveActiveTab(): Promise<{ tabId: number | null; url: string }> {
    // 网址参数只给测试构建用（弹窗页不对网页开放，正式构建也不认）
    const params = new URLSearchParams(__PW_EXT_MOCK__ ? window.location.search : "");
    const paramTabId = params.get("tabId") ? Number(params.get("tabId")) : null;
    const paramUrl = httpUrlOrEmpty(params.get("url"));

    if (!isChromeExtensionEnv()) {
      return { tabId: null, url: paramUrl };
    }

    let tabId = paramTabId;
    let tabUrl = paramUrl || "";

    if (tabId === null && chrome.tabs?.query) {
      const tabs = await chrome.tabs.query({ active: true, currentWindow: true });
      const active = tabs.find((t) => !t.url?.startsWith("chrome-extension://")) ?? tabs[0];
      if (active?.id !== undefined) {
        tabId = active.id;
        if (active.url && /^https?:/i.test(active.url)) {
          tabUrl = active.url;
        }
      }
    }

    // 只信浏览器给出的标签页网址，不再向页面里的内容脚本询问，也不再退回到写死的示例网址
    return { tabId, url: httpUrlOrEmpty(tabUrl) };
  }

  async function loadTotpsForCandidates(list: FillCandidate[]) {
    const next: Record<string, TotpValue> = {};
    await Promise.all(
      list
        // 高敏感条目的验证码每次都要本机确认，不在打开弹窗时自动读取（否则一开弹窗就弹框、每 30 秒再弹）
        .filter((c) => c.totp_field_id && c.sensitivity === "normal")
        .map(async (c) => {
          try {
            const res = await callAgent({
              type: "totp",
              target: { item_id: c.item_id, field_id: c.totp_field_id ?? undefined }
            });
            if (res.type === "totp") next[c.item_id] = res;
          } catch {
            // ignore
          }
        })
    );
    totpByItem = next;
  }

  async function bootstrapPopup() {
    nativeOfflineError = "";
    const params = new URLSearchParams(window.location.search);

    try {
      const tabInfo = await resolveActiveTab();
      targetTabId = tabInfo.tabId;
      activeUrl = tabInfo.url;

      if (isChromeExtensionEnv() && targetTabId !== null) {
        chrome.runtime.sendMessage(
          { type: "pw:get-pending-login", tabId: targetTabId },
          (res) => {
            if (!chrome.runtime.lastError && res?.ok && res.pending) {
              pendingSave = res.pending as SaveView;
              saveGroupId = pendingSave.groupId;
            }
          }
        );
        chrome.runtime.sendMessage({ type: "pw:site-prefs", url: activeUrl }, (res) => {
          neverSave = !chrome.runtime.lastError && res?.never === true;
        });
      }
      if (!isChromeExtensionEnv()) shortcut = "Alt+P";
      else shortcut = (await chrome.commands.getAll()).find((c) => c.name === "open-menu")?.shortcut ?? "";

      if (params.get("state") === "locked") {
        await callAgent({ type: "lock" });
      }

      const st = await callAgent({ type: "status" });
      if (st.type === "status") {
        status = st;
        if (!st.initialized || st.locked) return;
        if (!activeUrl) {
          candidates = [];
          queueMicrotask(() => searchInputEl?.focus());
          return;
        }

        const candsRes = await callAgent({ type: "fill_candidates", url: activeUrl });
        if (candsRes.type === "fill_candidates") {
          candidates = candsRes.candidates;
          selectedIdx = 0;
          await loadTotpsForCandidates(candsRes.candidates);
        }
        queueMicrotask(() => searchInputEl?.focus());
      }
    } catch (e: unknown) {
      nativeOfflineError = e instanceof Error ? e.message : String(e);
    }
  }

  $effect(() => {
    void bootstrapPopup();
  });

  // TOTP 秒级倒计时
  $effect(() => {
    const keys = Object.keys(totpByItem);
    if (keys.length === 0) return;
    const timer = setInterval(() => {
      let needReload = false;
      const updated: Record<string, TotpValue> = {};
      for (const [k, v] of Object.entries(totpByItem)) {
        if (v.remaining_secs <= 1) {
          needReload = true;
          updated[k] = v;
        } else {
          updated[k] = { ...v, remaining_secs: v.remaining_secs - 1 };
        }
      }
      totpByItem = updated;
      if (needReload) void loadTotpsForCandidates(candidates);
    }, 1000);
    return () => clearInterval(timer);
  });

  async function handleSearchInput() {
    selectedIdx = 0;
    const q = searchQuery.trim();
    if (!q) {
      searchItems = [];
      return;
    }
    const res = await callAgent({ type: "search", query: q, limit: 20 });
    if (res.type === "items") {
      searchItems = res.items;
    }
  }

  /** 弹窗查匹配时的页面来源；填充时目标文档必须仍是这个来源。 */
  function expectedOrigin(): string {
    try {
      return new URL(activeUrl).origin;
    } catch {
      return "";
    }
  }

  function tabMessagingDeps() {
    return {
      sendMessage: (tabId: number, message: unknown, options: { frameId: number }) =>
        chrome.tabs.sendMessage(tabId, message, options),
      executeScript: chrome.scripting?.executeScript
        ? (injection: { target: { tabId: number; frameIds: number[] }; files: string[] }) =>
            chrome.scripting.executeScript(injection)
        : undefined
    };
  }

  /** 返回 true = 已填；false = 没找到输入框；"blocked" = 因来源不符拒绝（已提示）。 */
  async function sendFillToTopFrame(
    payload: { username?: string | null; password?: string | null }
  ): Promise<boolean | "blocked"> {
    if (!isChromeExtensionEnv() || targetTabId === null) {
      showToast("已填充至当前页面主框架（跨域 iframe 已跳过）");
      return true;
    }
    const origin = expectedOrigin();
    if (!origin) return false;

    // 仅向顶层框架发消息；扩展重载后旧内容脚本失效时自动按 files: ["content.js"] 重注并重试
    const reply = await sendToTopFrameWithReinject<{ filled?: boolean; reason?: string }>(
      tabMessagingDeps(),
      targetTabId,
      { type: "pw:fill-credentials", expectedOrigin: origin, ...payload }
    );
    if (reply?.filled) return true;
    if (reply?.reason === "origin_mismatch") {
      showToast("页面已经跳转到别的网站，已取消填充");
      return "blocked";
    }
    return false;
  }

  async function sendTotpToTopFrame(code: string): Promise<boolean> {
    if (!isChromeExtensionEnv() || targetTabId === null) {
      showToast("验证码已填入主框架");
      return true;
    }
    const origin = expectedOrigin();
    if (!origin) return false;
    const reply = await sendToTopFrameWithReinject<{ filled?: boolean; reason?: string }>(
      tabMessagingDeps(),
      targetTabId,
      { type: "pw:fill-totp", code, expectedOrigin: origin }
    );
    if (reply?.filled) return true;
    if (reply?.reason === "origin_mismatch") {
      showToast("页面已经跳转到别的网站，已取消填充");
      return false;
    }
    return false;
  }

  /** 注册、改密码页：新密码和确认密码一起填，不动“当前密码”。 */
  async function handleUseGenerated() {
    await copyWithAutoClear(generatedPw, "随机密码");
    const origin = expectedOrigin();
    if (!isChromeExtensionEnv() || targetTabId === null || !origin) return;
    await sendToTopFrameWithReinject(tabMessagingDeps(), targetTabId, {
      type: "pw:fill-new-password",
      expectedOrigin: origin,
      password: generatedPw
    });
  }

  async function handleFetchTotp(cand: FillCandidate) {
    // 第 66 条：没有 totp_field_id 就是没配置验证码
    if (!cand.totp_field_id) return;
    try {
      const res = await callAgent({
        type: "totp",
        target: { item_id: cand.item_id, field_id: cand.totp_field_id ?? undefined }
      });
      if (res.type === "totp") totpByItem = { ...totpByItem, [cand.item_id]: res };
      else if (res.type === "denied" || res.type === "error") showToast(res.message);
    } catch (e: unknown) {
      showToast(e instanceof Error ? e.message : String(e));
    }
  }

  async function handleFillCandidate(cand: FillCandidate) {
    fillingItemId = cand.item_id;
    try {
      let password: string | null = null;
      if (cand.password_field_id) {
        // 防 http 降级：http 页面上只有条目明确存了同主机 http:// 网址才填密码
        if (!pageAllowsPassword(activeUrl, cand.http_ok)) {
          showToast("当前页面是未加密的 HTTP，而条目保存的是 HTTPS 网址，已拒绝填充（可能是降级攻击）");
          return;
        }
        const rev = await callAgent({
          type: "reveal",
          item_id: cand.item_id,
          field_ids: [cand.password_field_id],
          purpose: "fill"
        });
        if (rev.type === "denied") {
          showToast(rev.message || "已拒绝高敏感自动填充");
          return;
        }
        if (rev.type === "error") {
          showToast(rev.message);
          return;
        }
        if (rev.type === "revealed") {
          password = rev.fields[0]?.value ?? null;
        }
      }
      const ok = await sendFillToTopFrame({ username: cand.username ?? null, password });
      if (ok === "blocked") return;
      if (ok && password && targetTabId !== null && isChromeExtensionEnv()) {
        void chrome.runtime.sendMessage({
          type: "pw:remember-fill",
          tabId: targetTabId,
          url: activeUrl,
          itemId: cand.item_id,
          username: cand.username ?? "",
          password
        });
      }
      showToast(
        ok
          ? `已填充「${cand.title}」（跨域 iframe 已跳过）`
          : "当前页面未找到可填充的登录输入框"
      );
    } finally {
      fillingItemId = null;
    }
  }

  async function handleFillSearchItem(item: ItemSummary) {
    // 搜索结果只有在网址匹配当前页面（agent 的 fill_candidates 里有它）时才允许填充，
    // 否则等于绕过了网址匹配：用户在钓鱼页上搜一下就能把真网站的密码填进去
    const matched = candidates.find((c) => c.item_id === item.id);
    if (!matched) {
      showToast("这个条目的网址与当前页面不匹配，不能填充");
      return;
    }
    await handleFillCandidate(matched);
  }

  async function copyWithAutoClear(secretText: string, label: string) {
    if (!isChromeExtensionEnv()) {
      showToast(`已复制${label}`, 30);
      return;
    }
    // 交给后台的离屏文档写入并在 30 秒后清除：弹窗一关，弹窗里的定时器就没了
    const res = (await chrome.runtime.sendMessage({ type: "pw:copy-secret", text: secretText })) as
      | { ok?: boolean; clearAfterSecs?: number; error?: string }
      | undefined;
    if (res?.ok) {
      showToast(`已复制${label}`, res.clearAfterSecs ?? 30);
    } else {
      showToast(res?.error || "复制失败");
    }
  }

  /** 从条目里取一个字段复制；高敏感条目由后台弹本机确认。 */
  async function copyField(itemId: string, fieldId: string, label: string) {
    try {
      const res = await callAgent({ type: "reveal", item_id: itemId, field_ids: [fieldId], purpose: "copy" });
      if (res.type === "denied" || res.type === "error") return showToast(res.message);
      const value = res.type === "revealed" ? res.fields[0]?.value : "";
      if (value) await copyWithAutoClear(value, label);
      else showToast(`这个条目的${label}是空的`);
    } catch (e: unknown) {
      showToast(e instanceof Error ? e.message : String(e));
    }
  }

  const fieldIdsOf = (fields: FieldMeta[]) => ({
    user: usernameField(fields)?.id,
    pass: fields.find((f) => f.kind === "password")?.id
  });

  function handleAllowSave() {
    chrome.runtime.sendMessage({ type: "pw:allow-save", url: activeUrl }, (res) => {
      if (chrome.runtime.lastError || !res?.ok) return showToast("没有恢复成功，请重试");
      neverSave = false;
      showToast("已恢复，下次登录会提示保存");
    });
  }

  async function handleGeneratePassword() {
    const res = await callAgent({
      type: "generate_password",
      length: genLength,
      lowercase: true,
      uppercase: genUppercase,
      digits: genDigits,
      symbols: genSymbols,
      avoid_ambiguous: genAvoidAmbiguous
    });
    if (res.type === "password") {
      generatedPw = res.value;
    } else if (res.type === "error") {
      showToast(res.message);
    }
  }

  async function handleOpenGenerator() {
    generatorOpen = !generatorOpen;
    if (generatorOpen && !generatedPw) {
      await handleGeneratePassword();
    }
  }

  async function handleSelectPreset(length: number) {
    genLength = length;
    await handleGeneratePassword();
  }

  async function handleLockFromPopup() {
    const res = await callAgent({ type: "lock" });
    if (res.type === "ok" && status) {
      status = { ...status, locked: true };
    }
  }

  async function handleWakeDesktop() {
    wakeMessage = "";
    wakeManualHint = "";
    if (!isChromeExtensionEnv()) {
      wakeMessage = "已通过 pw native-host 请求唤起桌面端解锁窗口";
      return;
    }
    chrome.runtime.sendMessage({ type: "pw:wake-desktop" }, (res) => {
      if (res?.ok) {
        wakeMessage = res.message || "已唤起桌面程序，请输入主密码解锁";
      } else {
        wakeManualHint =
          res?.manualHint ||
          "未能自动唤起桌面程序，请手动打开 1e9-PassWord 桌面客户端输入主密码解锁。";
      }
    });
  }

  async function handleConfirmPendingSave() {
    if (!isChromeExtensionEnv() || targetTabId === null) return;
    chrome.runtime.sendMessage(
      { type: "pw:confirm-save-login", tabId: targetTabId, title: saveTitle, groupId: saveGroupId },
      async (res) => {
        if (res?.ok) {
          pendingSave = null;
          showToast("已加密保存到 1e9-PassWord");
          await bootstrapPopup();
        } else {
          showToast(res?.error || "保存失败");
        }
      }
    );
  }

  // 首屏键盘流：上下方向键切换条目，Enter 直接向主框架填充 (DESIGN.md §10.3)
  // 只在已解锁、且焦点在搜索框或列表区域（非按钮/滑块/勾选框）时接管；输入法组字时不接管。
  let listEl = $state<HTMLElement | null>(null);

  function keyboardFlowApplies(e: KeyboardEvent): boolean {
    if (isLockedOrOffline || e.isComposing || e.keyCode === 229) return false;
    if (e.altKey || e.ctrlKey || e.metaKey) return false;
    const target = e.target as HTMLElement | null;
    if (!target || target === document.body) return true;
    if (target === searchInputEl) return true;
    if (listEl && listEl.contains(target)) {
      return !target.closest("button, input, select, textarea, a, [role='switch']");
    }
    return false;
  }

  function handleKeydown(e: KeyboardEvent) {
    if (!keyboardFlowApplies(e)) return;
    const listLen = searchQuery.trim() ? searchItems.length : candidates.length;
    if (listLen === 0) return;
    if (e.key === "ArrowDown") {
      e.preventDefault();
      selectedIdx = (selectedIdx + 1) % listLen;
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      selectedIdx = (selectedIdx - 1 + listLen) % listLen;
    } else if (e.key === "Enter" && !generatorOpen) {
      e.preventDefault();
      if (searchQuery.trim()) {
        const it = searchItems[selectedIdx];
        if (it) void handleFillSearchItem(it);
      } else {
        const cand = candidates[selectedIdx];
        if (cand) void handleFillCandidate(cand);
      }
    }
  }

  const isLockedOrOffline = $derived(
    Boolean(nativeOfflineError) || !status || !status.initialized || status.locked
  );
  const currentHost = $derived(extractHostname(activeUrl) ?? "当前页面");

  // 选中项变化后滚动到可见区域
  $effect(() => {
    const idx = selectedIdx;
    void searchQuery;
    if (!listEl) return;
    const el = listEl.querySelector<HTMLElement>(`[data-selected="true"]`);
    if (el && idx >= 0) el.scrollIntoView({ block: "nearest" });
  });
</script>

<svelte:window onkeydown={handleKeydown} />

{#snippet copyRow(itemId: string, user: string | null | undefined, pass: string | null | undefined)}
  {#if user || pass}
    <div class="pw-mv3-item-extra copy-row" data-testid="popup-copy-row">
      {#if user}
        <button type="button" class="pw-btn pw-btn--glass pw-btn--sm" onclick={() => void copyField(itemId, user, "用户名")}>
          复制用户名
        </button>
      {/if}
      {#if pass}
        <button type="button" class="pw-btn pw-btn--glass pw-btn--sm" onclick={() => void copyField(itemId, pass, "密码")}>
          复制密码
        </button>
      {/if}
    </div>
  {/if}
{/snippet}

<section
  class="pw-mv3-popup {isLockedOrOffline ? 'pw-mv3-popup--locked' : ''}"
  data-testid="mv3-popup-root"
  aria-label="1e9-PassWord 浏览器扩展弹窗"
>
  <div class="pw-mv3-popup-body">
    {#if nativeOfflineError}
      <!-- 原生消息桥未连接提示 -->
      <div class="pw-mv3-head">
        <div class="pw-mv3-brand">
          <Icon name="logo" size={16} />
          <strong>1e9-PassWord</strong>
        </div>
        <span class="pw-badge pw-badge--amber">未连接本机代理</span>
      </div>
      <div class="pw-mv3-state">
        <div class="pw-mv3-state-icon">
          <Icon name="plug" size={22} />
        </div>
        <h2>未能连接本机原生消息主机</h2>
        <p>
          {nativeOfflineError}<br />
          请运行 <code class="pw-mono">{detectDesktopOs() === "windows" ? "native-host/register.ps1" : "native-host/register.sh"}</code> 注册 <code class="pw-mono">uno.1e9.pw</code>，并确认 <code class="pw-mono">pw agent</code> 正在运行。
        </p>
        <button type="button" class="pw-btn pw-btn--primary" style="width:100%" onclick={bootstrapPopup}>
          重试连接
        </button>
      </div>

    {:else if !status?.initialized || status.locked}
      <!-- 已锁定态：顶部 2px 琥珀线 + 居中提示 + 橙色唤起桌面程序解锁按钮 -->
      <div class="pw-mv3-head">
        <div class="pw-mv3-brand">
          <Icon name="logo" size={16} />
          <strong>1e9-PassWord</strong>
        </div>
        <span class="pw-badge pw-badge--amber">{status?.initialized ? "已锁定" : "待初始化"}</span>
      </div>

      <div class="pw-mv3-state">
        <div class="pw-mv3-state-icon">
          <Icon name="lock" size={22} tone="yellow" />
        </div>
        <div style="display:flex;flex-direction:column;gap:6px">
          <h2>请先解锁密码库</h2>
          <p>
            浏览器插件本身不保存任何密钥。<br />
            当前本机 <code class="pw-mono">pw agent</code> 处于锁定状态，解锁一次即可在关机前自动匹配填充 <strong>{currentHost}</strong>。
          </p>
        </div>

        <button
          type="button"
          data-testid="popup-wake-desktop-btn"
          class="pw-btn pw-btn--primary"
          style="width:100%"
          onclick={handleWakeDesktop}
        >
          唤起桌面程序解锁
        </button>

        {#if wakeMessage}
          <div class="pw-mv3-state-notice">
            {wakeMessage}
          </div>
        {/if}
        {#if wakeManualHint}
          <div
            data-testid="popup-wake-manual-hint"
            class="pw-mv3-state-notice pw-mv3-state-notice--amber"
          >
            {wakeManualHint}
          </div>
        {/if}

        <span class="pw-tabular" style="font-size:12px;color:var(--pw-ink-3)">
          {status?.mode === "sync" ? "同步模式" : "本地模式"} · 上次备份 {formatTimeShort(status?.last_backup_at)}
        </span>
      </div>

    {:else}
      <!-- 已解锁态：框架色顶栏 + 纸色搜索与匹配列表 + 内联密码生成器 + 框架色底栏 -->
      <div class="pw-mv3-head">
        <div class="pw-mv3-brand">
          <Icon name="logo" size={16} />
          <strong>1e9-PassWord</strong>
          <span class="pw-chip">
            <span class="pw-dot"></span>
            {status.mode === "sync" ? "同步模式" : "本地模式"}
          </span>
        </div>
        <button
          type="button"
          data-testid="popup-lock-btn"
          class="pw-btn pw-btn--ghost pw-btn--sm"
          onclick={handleLockFromPopup}
        >
          <Icon name="lock" size={13} />
          锁定
        </button>
      </div>

      <div class="pw-mv3-search-wrap">
        <div class="pw-mv3-search">
          <Icon name="search" size={14} />
          <input
            bind:this={searchInputEl}
            id="popup-search"
            data-testid="popup-search-input"
            type="search"
            bind:value={searchQuery}
            oninput={handleSearchInput}
            placeholder="搜索全部条目填充或复制…"
            aria-label="弹窗内搜索"
          />
        </div>
      </div>

      {#if pendingSave}
        <div data-testid="popup-pending-save-card" class="pw-mv3-pending" class:has-fields={pendingSave.mode === "new"}>
          <div style="min-width:0">
            <div style="font-size:12px;font-weight:600;color:var(--pw-primary-text)">{PENDING_HEAD[pendingSave.mode]}</div>
            <div class="pw-mv3-item-sub">
              {pendingSave.mode === "new" ? pendingSave.site : pendingSave.title}{pendingSave.username ? ` · ${pendingSave.username}` : ""}
            </div>
          </div>
          {#if pendingSave.mode === "new"}
            <div class="save-fields">
              <SaveFields view={pendingSave} bind:title={saveTitle} bind:groupId={saveGroupId} />
            </div>
          {/if}
          <button type="button" class="pw-btn pw-btn--primary pw-btn--sm" onclick={handleConfirmPendingSave}>
            {pendingSave.mode === "changed" || pendingSave.mode === "exists" ? "更新密码" : "保存"}
          </button>
        </div>
      {/if}

      <!-- 中间滚动列表区 -->
      <div bind:this={listEl} data-testid="popup-list" class="pw-mv3-list">
        {#if searchQuery.trim()}
          <div class="pw-mv3-section">
            <span>全库搜索结果</span>
            <span class="pw-badge pw-badge--primary pw-tabular">
              {searchItems.length} 项
            </span>
          </div>

          {#if searchItems.length === 0}
            <div class="pw-mv3-empty">
              未找到与「{searchQuery}」匹配的条目
            </div>
          {:else}
            {#each searchItems as item, idx (item.id)}
              <div
                data-testid="popup-search-item"
                role="presentation"
                onclick={() => (selectedIdx = idx)}
                data-selected={selectedIdx === idx ? "true" : undefined}
                class="pw-mv3-item {item.sensitivity === 'high' ? 'is-high' : ''} {selectedIdx === idx ? 'is-selected' : ''}"
              >
                <div class="pw-mv3-item-row">
                  <div class="pw-mv3-item-main">
                    <Icon template={item.template} size={18} highSensitive={item.sensitivity === "high"} />
                    <div class="pw-mv3-item-text">
                      <div class="pw-mv3-item-title">
                        <span>{item.title}</span>
                        {#if item.sensitivity === "high"}
                          <span class="pw-badge pw-badge--amber">高敏感</span>
                        {/if}
                        {#if item.ai_readable}
                          <span class="pw-badge pw-badge--ai" data-testid="popup-ai-badge">AI 可读</span>
                        {/if}
                      </div>
                      <div class="pw-mv3-item-sub">
                        {item.group_name}{item.urls[0] ? ` · ${extractHostname(item.urls[0])}` : ""}
                      </div>
                    </div>
                  </div>
                  <button
                    type="button"
                    class="pw-btn {item.sensitivity === 'high' ? 'pw-btn--amber' : 'pw-btn--primary'} pw-btn--sm"
                    disabled={fillingItemId === item.id}
                    onclick={() => handleFillSearchItem(item)}
                  >
                    {fillingItemId === item.id ? "确认中…" : "填充"}
                  </button>
                </div>
                {#if selectedIdx === idx}
                  {@const ids = fieldIdsOf(item.fields)}
                  {@render copyRow(item.id, ids.user, ids.pass)}
                {/if}
              </div>
            {/each}
          {/if}
        {:else}
          <div class="pw-mv3-section">
            <span>当前网站匹配 · {currentHost}</span>
            <span class="pw-badge pw-badge--ai pw-tabular">
              {candidates.length} 项
            </span>
          </div>

          {#if candidates.length === 0}
            <div class="pw-mv3-empty">
              暂无与 <strong>{currentHost}</strong> 匹配的登录项，可在上方搜索全部条目或下方生成新密码。
            </div>
          {:else}
            {#each candidates as cand, idx (cand.item_id)}
              <div
                data-testid="popup-candidate-card"
                role="presentation"
                onclick={() => (selectedIdx = idx)}
                data-match-kind={cand.match_kind}
                data-selected={selectedIdx === idx ? "true" : undefined}
                class="pw-mv3-item {cand.sensitivity === 'high' ? 'is-high' : ''} {selectedIdx === idx ? 'is-selected' : ''}"
              >
                <div class="pw-mv3-item-row">
                  <div class="pw-mv3-item-main">
                    <Icon template="login" size={18} highSensitive={cand.sensitivity === "high"} />
                    <div class="pw-mv3-item-text">
                      <div class="pw-mv3-item-title">
                        <span>{cand.title}</span>
                        {#if cand.sensitivity === "high"}
                          <span class="pw-badge pw-badge--amber">高敏感</span>
                        {/if}
                        {#if cand.match_kind === "registrable_domain"}
                          <span class="pw-badge pw-badge--neutral">同注册域名</span>
                        {:else if !cand.same_port && cand.site}
                          <span class="pw-badge pw-badge--neutral" data-testid="popup-other-port">{cand.site}</span>
                        {/if}
                      </div>
                      <div class="pw-mv3-item-sub">
                        {cand.username ?? "（无用户名字段）"}
                      </div>
                    </div>
                  </div>
                  <button
                    type="button"
                    data-testid="popup-fill-btn"
                    class="pw-btn {cand.sensitivity === 'high' ? 'pw-btn--amber' : 'pw-btn--primary'} pw-btn--sm"
                    disabled={fillingItemId === cand.item_id}
                    onclick={() => handleFillCandidate(cand)}
                  >
                    {fillingItemId === cand.item_id
                      ? cand.sensitivity === "high"
                        ? "等待本机确认…"
                        : "填充中…"
                      : "填充"}
                  </button>
                </div>

                {#if selectedIdx === idx}
                  {@render copyRow(cand.item_id, cand.username ? cand.username_field_id : null, cand.password_field_id)}
                {/if}
                {#if cand.totp_field_id && cand.sensitivity === "high" && !totpByItem[cand.item_id]}
                  <div class="pw-mv3-item-extra">
                    <button
                      type="button"
                      data-testid="popup-fetch-totp-btn"
                      class="pw-btn pw-btn--glass pw-btn--sm"
                      onclick={() => void handleFetchTotp(cand)}
                    >
                      获取验证码（需本机确认）
                    </button>
                  </div>
                {/if}
                {#if totpByItem[cand.item_id]}
                  {@const tv = totpByItem[cand.item_id]!}
                  <div class="pw-mv3-item-extra">
                    <div data-testid="popup-totp-bar" class="pw-mv3-totp-bar">
                      <div style="display:flex;align-items:center;gap:6px">
                        <span style="color:var(--pw-ink-2);font-size:12px">验证码</span>
                        <TotpRing code={tv.code} remainingSecs={tv.remaining_secs} period={tv.period} compact={true} />
                      </div>
                      <div style="display:flex;align-items:center;gap:5px">
                        <button
                          type="button"
                          data-testid="popup-fill-totp-btn"
                          class="pw-btn pw-btn--glass pw-btn--sm"
                          onclick={() => void sendTotpToTopFrame(tv.code)}
                        >
                          填码
                        </button>
                        <button
                          type="button"
                          data-testid="popup-copy-totp-btn"
                          class="pw-btn pw-btn--glass pw-btn--sm"
                          onclick={() => void copyWithAutoClear(tv.code, "验证码")}
                        >
                          复制
                        </button>
                      </div>
                    </div>
                  </div>
                {/if}
              </div>
            {/each}
          {/if}
        {/if}
      </div>

      <!-- 内联折叠密码生成面板 -->
      {#if generatorOpen}
        <div data-testid="popup-generator-panel" class="pw-mv3-gen">
          <div class="pw-mv3-gen-head">
            <span style="display:flex;align-items:center;gap:6px">
              <Icon name="dice" size={14} tone="orange" />
              随机强密码生成器
            </span>
            <span class="pw-mono pw-tabular" style="color:var(--pw-primary-text)">{genLength} 位</span>
          </div>

          <div class="pw-mv3-gen-output-row">
            <div data-testid="popup-generated-password" class="pw-mono pw-mv3-gen-output">
              {generatedPw}
            </div>
            <button
              type="button"
              class="pw-mv3-icon-btn"
              title="换一个密码"
              aria-label="换一个密码"
              onclick={handleGeneratePassword}
            >
              <Icon name="refresh" size={14} />
            </button>
          </div>

          <div class="pw-mv3-segmented" role="group" aria-label="常用长度">
            {#each GEN_PRESETS as preset (preset)}
              <button
                type="button"
                class="pw-mv3-seg-btn {genLength === preset ? 'is-active' : ''}"
                aria-pressed={genLength === preset}
                onclick={() => void handleSelectPreset(preset)}
              >
                {preset} 位
              </button>
            {/each}
          </div>

          <div class="pw-mv3-slider-row">
            <span>8</span>
            <input
              type="range"
              min="8"
              max="64"
              class="pw-mv3-slider"
              bind:value={genLength}
              oninput={handleGeneratePassword}
              aria-label="生成密码长度"
            />
            <span>64</span>
          </div>

          <div class="pw-mv3-gen-switches">
            <label class="pw-mv3-switch-row">
              <span>大写</span>
              <span class="pw-mv3-switch">
                <input type="checkbox" role="switch" bind:checked={genUppercase} onchange={handleGeneratePassword} />
                <span class="pw-mv3-switch-track"></span>
              </span>
            </label>
            <label class="pw-mv3-switch-row">
              <span>数字</span>
              <span class="pw-mv3-switch">
                <input type="checkbox" role="switch" bind:checked={genDigits} onchange={handleGeneratePassword} />
                <span class="pw-mv3-switch-track"></span>
              </span>
            </label>
            <label class="pw-mv3-switch-row">
              <span>符号</span>
              <span class="pw-mv3-switch">
                <input type="checkbox" role="switch" bind:checked={genSymbols} onchange={handleGeneratePassword} />
                <span class="pw-mv3-switch-track"></span>
              </span>
            </label>
            <label class="pw-mv3-switch-row">
              <span>易读</span>
              <span class="pw-mv3-switch">
                <input type="checkbox" role="switch" bind:checked={genAvoidAmbiguous} onchange={handleGeneratePassword} />
                <span class="pw-mv3-switch-track"></span>
              </span>
            </label>
          </div>

          <div style="display:flex;gap:6px">
            <button type="button" class="pw-btn pw-btn--glass pw-btn--sm" onclick={handleGeneratePassword}>
              换一个
            </button>
            <button
              type="button"
              class="pw-btn pw-btn--primary pw-btn--sm"
              style="flex:1"
              onclick={handleUseGenerated}
            >
              复制并填入页面
            </button>
          </div>
        </div>
      {/if}

      <!-- 底部固定工具栏 -->
      <div class="pw-mv3-foot">
        <button
          type="button"
          data-testid="popup-toggle-generator-btn"
          class="pw-btn pw-btn--glass pw-btn--sm"
          onclick={handleOpenGenerator}
        >
          <Icon name="dice" size={13} />
          {generatorOpen ? "收起生成器" : "生成随机密码"}
        </button>
        {#if neverSave}
          <button type="button" class="pw-btn pw-btn--subtle" data-testid="popup-allow-save" onclick={handleAllowSave}>
            此网站不提示保存 · 恢复
          </button>
        {:else if shortcut}
          <span data-testid="popup-shortcut">登录页按 {shortcut} 选账号</span>
        {/if}
      </div>
    {/if}
  </div>

  <Toast message={toastMsg} visible={toastVisible} countdownSecs={toastCountdown} />
</section>

<style>
  .copy-row {
    display: flex;
    gap: 6px;
  }
  .has-fields {
    flex-wrap: wrap;
  }
  .has-fields > .save-fields {
    order: 1;
    flex: 1 0 100%;
  }
</style>

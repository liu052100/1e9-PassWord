<script lang="ts">
  import { onDestroy, untrack } from "svelte";
  import Icon from "@1e9pw/ui-shared/components/Icon.svelte";
  import {
    detectDesktopOs,
    templateDisplayName,
    type ItemSummary,
    type McpHttpSettings,
    type Request,
    type Response,
    type StatusInfo,
    type Template
  } from "@1e9pw/ui-shared";
  import {
    buildHttpConfig,
    buildStdioConfig,
    httpTokenEnvSnippets,
    mcpCapabilities,
    mcpGuideClients,
    type McpGuideClientId,
    type ShellPlatform
  } from "../lib/accessGuide";
  import type {
    DesktopBridge,
    McpClientId,
    McpClientInfo,
    McpClientState,
    PwCliInfo
  } from "../lib/transport";
  import type { ChannelState } from "../lib/channelState.svelte";

  type AiTab = "connect" | "capabilities" | "permissions";
  type ConnectSubTab = "stdio" | "http";
  type PermState = "idle" | "loading" | "ready" | "error";

  interface Props {
    bridge: DesktopBridge;
    channel: ChannelState;
    status: StatusInfo | null;
    templates: Template[];
    refreshKey?: number;
    onToggleChannel: (which: "cli" | "mcp", box: HTMLInputElement) => Promise<void>;
    onRefreshGlobal: () => Promise<void>;
    onOpenMcpLogs: () => void;
    onOpenItem: (itemId: string) => void;
    askConfirm: (opts: {
      title: string;
      message: string;
      confirmLabel: string;
      cancelLabel?: string;
      danger?: boolean;
    }) => Promise<boolean>;
    onToast: (msg: string, countdownSecs?: number) => void;
  }

  let {
    bridge,
    channel,
    status,
    templates,
    refreshKey = 0,
    onToggleChannel,
    onRefreshGlobal,
    onOpenMcpLogs,
    onOpenItem,
    askConfirm,
    onToast
  }: Props = $props();

  let activeTab = $state<AiTab>("connect");
  let connectMode = $state<ConnectSubTab>("stdio");
  let stdioClient = $state<McpGuideClientId>("claude_code");
  let httpClient = $state<McpGuideClientId>("claude_code");

  // 本地 stdio：pw CLI 信息与客户端检测
  let cliInfo = $state<PwCliInfo | null>(null);
  let clients = $state<McpClientInfo[]>([]);
  let detectError = $state<string | null>(null);
  let detecting = $state(false);
  let installingId = $state<McpClientId | null>(null);
  let installResult = $state<{
    clientId: McpClientId;
    config_path: string;
    backup_path: string | null;
    method: "cli" | "file";
  } | null>(null);

  // HTTP 服务设置（带请求序号防乱序，只在进入 HTTP 子标签时拉取，离开或锁定时立即清空 Token）
  let httpSettings = $state<McpHttpSettings | null>(null);
  let httpPortInput = $state("7865");
  let httpPortDirty = $state(false);
  let httpPortError = $state<string | null>(null);
  let httpBusy = $state(false);
  let httpLoadError = $state<string | null>(null);
  let tokenRevealed = $state(false);
  let httpSeq = 0;

  // 权限列表（区分加载中 / 成功 / 失败，失败绝不展示“没有条目”）
  let permState = $state<PermState>("idle");
  let permError = $state<string | null>(null);
  let permItems = $state<ItemSummary[]>([]);
  let disablingItemId = $state<string | null>(null);
  let permSeq = 0;

  let destroyed = false;

  function currentShellPlatform(): ShellPlatform {
    if (typeof document !== "undefined") {
      const p = document.documentElement.getAttribute("data-platform");
      if (p === "windows" || p === "linux" || p === "macos") return p;
    }
    return detectDesktopOs();
  }

  function isOnHttpView(): boolean {
    return !destroyed && activeTab === "connect" && connectMode === "http";
  }

  function clearHttpTokenCache() {
    httpSeq++;
    tokenRevealed = false;
    httpSettings = null;
    httpLoadError = null;
    httpPortDirty = false;
    httpPortError = null;
  }

  onDestroy(() => {
    destroyed = true;
    clearHttpTokenCache();
  });

  const selectedClientInfo = $derived(
    stdioClient === "generic" ? null : (clients.find((c) => c.id === stdioClient) ?? null)
  );
  const stdioSnippet = $derived(
    buildStdioConfig(stdioClient, cliInfo?.path ?? null, currentShellPlatform())
  );
  const httpUrl = $derived(httpSettings?.url ?? `http://127.0.0.1:${httpSettings?.port ?? 7865}/mcp`);
  const httpSnippet = $derived(buildHttpConfig(httpClient, httpUrl));
  const httpClientMeta = $derived(
    mcpGuideClients.find((c) => c.id === httpClient) ?? mcpGuideClients[0]!
  );

  const aiReadableItems = $derived(permItems.filter((i) => i.ai_readable));
  const highSensitiveItems = $derived(permItems.filter((i) => i.sensitivity === "high"));

  const httpStatusBadge = $derived.by(() => {
    if (!httpSettings) return { text: "加载中", cls: "pw-badge--neutral" };
    if (httpSettings.running) return { text: "运行中", cls: "pw-badge--ai" };
    if (httpSettings.enabled && httpSettings.error) return { text: "启动失败", cls: "pw-badge--danger" };
    if (httpSettings.enabled && channel.settings && !channel.settings.mcp) {
      return { text: "已暂停（MCP 已关闭）", cls: "pw-badge--amber" };
    }
    return { text: "未启用", cls: "pw-badge--neutral" };
  });

  function clientStateBadge(state: McpClientState): { text: string; cls: string } {
    switch (state) {
      case "stdio":
        return { text: "已配置", cls: "pw-badge--ai" };
      case "not_configured":
        return { text: "未配置", cls: "pw-badge--neutral" };
      case "http":
        return { text: "已配置 HTTP", cls: "pw-badge--primary" };
      case "other":
        return { text: "其他配置", cls: "pw-badge--amber" };
      case "unreadable":
        return { text: "配置无法解析", cls: "pw-badge--danger" };
    }
  }

  async function loadStdioDetection() {
    detecting = true;
    detectError = null;
    try {
      const [info, list] = await Promise.all([bridge.pwCliInfo(), bridge.mcpClients()]);
      if (destroyed) return;
      cliInfo = info;
      clients = list;
    } catch (e: unknown) {
      if (!destroyed) detectError = e instanceof Error ? e.message : String(e);
    } finally {
      if (!destroyed) detecting = false;
    }
  }

  function applyHttpSettings(res: McpHttpSettings, keepDirtyPort: boolean) {
    if (!isOnHttpView()) return;
    httpSettings = res;
    if (!keepDirtyPort || !httpPortDirty) {
      httpPortInput = String(res.port);
      httpPortDirty = false;
    }
    if (!res.token) tokenRevealed = false;
  }

  async function loadHttpSettings(keepDirtyPort = false) {
    if (httpBusy || !isOnHttpView()) return;
    const mine = ++httpSeq;
    httpLoadError = null;
    try {
      const res = await bridge.request({ type: "mcp_http_config" });
      if (mine !== httpSeq || httpBusy || !isOnHttpView()) return;
      if (res.type === "mcp_http_settings") {
        applyHttpSettings(res, keepDirtyPort);
      } else if (res.type === "error" || res.type === "denied") {
        httpLoadError = res.message;
      }
    } catch (e: unknown) {
      if (mine !== httpSeq || httpBusy || !isOnHttpView()) return;
      httpLoadError = e instanceof Error ? e.message : String(e);
    }
  }

  type HttpWriteResult =
    | { kind: "busy" }
    | { kind: "applied"; settings: McpHttpSettings }
    | { kind: "rejected"; message: string }
    | { kind: "uncertain"; reason: string; settings: McpHttpSettings | null };

  /** 写入 HTTP 设置：递增序号作废在途查询；结果不确定时重新查询对齐 agent 状态 */
  async function writeHttpConfig(
    req: Extract<Request, { type: "mcp_http_config" }>,
    opts: { hideTokenFirst?: boolean; keepDirtyPort?: boolean } = {}
  ): Promise<HttpWriteResult> {
    if (httpBusy) return { kind: "busy" };
    httpBusy = true;
    httpSeq++;
    if (opts.hideTokenFirst) {
      tokenRevealed = false;
      if (httpSettings) httpSettings = { ...httpSettings, token: null };
    }
    try {
      let res: Response | null = null;
      let errMsg = "";
      try {
        res = await bridge.request(req);
      } catch (e: unknown) {
        errMsg = e instanceof Error ? e.message : String(e);
      }

      if (res && res.type === "mcp_http_settings") {
        applyHttpSettings(res, Boolean(opts.keepDirtyPort));
        httpLoadError = null;
        return { kind: "applied", settings: res };
      }

      // 出错或超时：重新查询一次以 agent 真实状态为准
      let checked: McpHttpSettings | null = null;
      try {
        const re = await bridge.request({ type: "mcp_http_config" });
        if (re.type === "mcp_http_settings") {
          checked = re;
          applyHttpSettings(re, Boolean(opts.keepDirtyPort));
        }
      } catch {
        // 复查也失败
      }

      if (res && (res.type === "error" || res.type === "denied")) {
        return { kind: "rejected", message: res.message };
      }
      return { kind: "uncertain", reason: errMsg || "未收到 agent 确认", settings: checked };
    } finally {
      httpSeq++;
      httpBusy = false;
    }
  }

  async function loadPermItems() {
    const mine = ++permSeq;
    permState = "loading";
    permError = null;
    try {
      const res = await bridge.request({ type: "list", trashed: false });
      if (mine !== permSeq || destroyed) return;
      if (res.type === "items") {
        permItems = res.items;
        permState = "ready";
      } else if (res.type === "error" || res.type === "denied") {
        permItems = [];
        permError = res.message;
        permState = "error";
      } else {
        permItems = [];
        permError = "读取条目列表失败";
        permState = "error";
      }
    } catch (e: unknown) {
      if (mine !== permSeq || destroyed) return;
      permItems = [];
      permError = e instanceof Error ? e.message : String(e);
      permState = "error";
    }
  }

  // 首次挂载只探测本地 stdio，不提前拉取 HTTP Token
  $effect(() => {
    untrack(() => void loadStdioDetection());
  });

  // 只在进入 HTTP 子标签时拉取 HTTP 配置和 Token；离开时立即清空缓存与显示状态
  $effect(() => {
    const onHttp = activeTab === "connect" && connectMode === "http";
    if (onHttp) {
      untrack(() => void loadHttpSettings(false));
    } else {
      untrack(() => clearHttpTokenCache());
    }
  });

  // 进入权限标签时加载权限列表
  $effect(() => {
    if (activeTab === "permissions") {
      untrack(() => void loadPermItems());
    }
  });

  // 监听 status.mcp_http 摘要变化，避免卡片和状态栏不一致
  $effect(() => {
    const summary = status?.mcp_http;
    if (!summary) return;
    if (activeTab !== "connect" || connectMode !== "http") return;
    const cur = untrack(() => httpSettings);
    const busy = untrack(() => httpBusy);
    if (!cur || busy) return;
    if (
      summary.enabled !== cur.enabled ||
      summary.running !== cur.running ||
      summary.port !== cur.port ||
      summary.allow_run !== cur.allow_run
    ) {
      untrack(() => void loadHttpSettings(true));
    }
  });

  // 密码库锁定时立即掩盖并清掉内存里的 Token
  $effect(() => {
    if (status?.locked) {
      tokenRevealed = false;
      if (httpSettings?.token) {
        httpSettings = { ...httpSettings, token: null };
      }
    }
  });

  let seenRefresh = untrack(() => refreshKey);
  $effect(() => {
    const k = refreshKey;
    if (k === seenRefresh) return;
    seenRefresh = k;
    untrack(() => {
      void loadStdioDetection();
      if (isOnHttpView()) void loadHttpSettings(true);
      if (activeTab === "permissions") void loadPermItems();
    });
  });

  async function copyPlainWithToast(text: string, label: string) {
    try {
      await bridge.copyPlain(text);
      onToast(`已复制${label}`);
    } catch (e: unknown) {
      onToast(`复制失败：${e instanceof Error ? e.message : String(e)}`);
    }
  }

  function handleBlockTokenCopy(e: ClipboardEvent) {
    e.preventDefault();
    onToast("请用复制按钮，复制后 30 秒自动清空");
  }

  async function handleMcpToggle(box: HTMLInputElement) {
    await onToggleChannel("mcp", box);
    if (isOnHttpView()) await loadHttpSettings(true);
  }

  async function handleInstallClient(client: McpClientInfo) {
    if (!cliInfo?.path) {
      onToast("未找到 pw 可执行文件，无法一键写入");
      return;
    }
    const ok = await askConfirm({
      title: `写入 ${client.name} 的 MCP 配置？`,
      message:
        client.id === "claude_code"
          ? `将通过 claude 命令写入用户级本地 stdio 配置（${client.config_path}，不产生备份文件）。若已存在本地 stdio 的 pw 项会被替换，失败时会尝试恢复原有配置。`
          : `将修改配置文件 ${client.config_path}，仅增改名为 pw 的本地 stdio 配置项，其他内容原样保留；若原文件存在，写入前会先在同目录自动备份。`,
      confirmLabel: "确认写入",
      cancelLabel: "取消"
    });
    if (!ok) return;

    installResult = null;
    installingId = client.id;
    try {
      const res = await bridge.mcpClientInstall(client.id);
      installResult = { clientId: client.id, ...res };
      const backupNote = res.backup_path
        ? `，已备份原文件至 ${res.backup_path}`
        : res.method === "cli"
          ? "（已通过 claude 命令写入）"
          : "（新建配置文件）";
      onToast(`已写入 ${res.config_path}${backupNote}`);
    } catch (e: unknown) {
      onToast(e instanceof Error ? e.message : String(e));
    } finally {
      installingId = null;
      await loadStdioDetection();
    }
  }

  async function handleToggleHttp(box: HTMLInputElement) {
    if (!httpSettings || httpBusy) return;
    const next = box.checked;
    box.checked = httpSettings.enabled;
    const result = await writeHttpConfig({ type: "mcp_http_config", enabled: next }, { keepDirtyPort: true });
    if (result.kind === "busy") return;
    if (result.kind === "rejected") {
      onToast(result.message);
      return;
    }
    if (result.kind === "uncertain") {
      onToast(`HTTP 服务设置未确认：${result.reason}`);
      return;
    }
    const res = result.settings;
    if (res.error) {
      onToast(`MCP HTTP 启动失败：${res.error}`);
    } else if (!res.enabled) {
      onToast("MCP HTTP 服务已关闭");
    } else if (res.running) {
      onToast(`MCP HTTP 服务已开启（127.0.0.1:${res.port}）`);
    } else if (channel.settings && !channel.settings.mcp) {
      onToast("已保存设置，但 MCP 总开关关闭，HTTP 服务不会运行");
    } else {
      onToast("已开启 HTTP 设置，服务当前未运行");
    }
    await onRefreshGlobal().catch(() => {});
  }

  async function handleToggleAllowRun(box: HTMLInputElement) {
    if (!httpSettings || httpBusy) return;
    const next = box.checked;
    box.checked = httpSettings.allow_run;

    if (next) {
      const ok = await askConfirm({
        title: "允许 HTTP 方式调用 run？",
        message:
          "HTTP 方式只靠 Token 认证。拿到 Token 的程序（比如沙箱里的 AI 读到了环境变量）就能借 run 以你的身份在本机运行任意命令。只有确定需要时再打开。",
        confirmLabel: "确认允许",
        cancelLabel: "取消",
        danger: true
      });
      if (!ok) return;
    }

    const result = await writeHttpConfig({ type: "mcp_http_config", allow_run: next }, { keepDirtyPort: true });
    if (result.kind === "busy") return;
    if (result.kind === "rejected") {
      onToast(result.message);
      return;
    }
    if (result.kind === "uncertain") {
      onToast(`HTTP run 设置未确认：${result.reason}`);
      return;
    }
    onToast(result.settings.allow_run ? "已允许 HTTP 方式调用 run" : "已关闭 HTTP 方式的 run");
    await onRefreshGlobal().catch(() => {});
  }

  function validatePort(raw: string): number | null {
    const trimmed = raw.trim();
    if (!/^\d+$/.test(trimmed)) return null;
    const n = Number(trimmed);
    if (!Number.isInteger(n) || n < 1024 || n > 65535) return null;
    return n;
  }

  async function handleSaveHttpPort() {
    if (httpBusy) return;
    const port = validatePort(httpPortInput);
    if (port === null) {
      httpPortError = "端口必须是 1024 到 65535 之间的整数";
      return;
    }
    httpPortError = null;
    const result = await writeHttpConfig({ type: "mcp_http_config", port }, { keepDirtyPort: false });
    if (result.kind === "busy") return;
    if (result.kind === "rejected") {
      onToast(result.message);
      return;
    }
    if (result.kind === "uncertain") {
      onToast(`保存端口未确认：${result.reason}`);
      return;
    }
    const res = result.settings;
    httpPortDirty = false;
    if (res.error) onToast(`端口已保存，但服务启动失败：${res.error}`);
    else onToast(`已保存监听端口 ${res.port}`);
    await onRefreshGlobal().catch(() => {});
  }

  async function handleCopyHttpToken() {
    if (!httpSettings?.token || status?.locked) return;
    try {
      const secs = await bridge.copySecretText(httpSettings.token);
      onToast("已复制 Bearer Token（不进系统剪贴板历史）", secs);
    } catch (e: unknown) {
      onToast(e instanceof Error ? e.message : String(e));
    }
  }

  async function handleRotateToken() {
    if (httpBusy) return;
    const ok = await askConfirm({
      title: "轮换 Bearer Token？",
      message:
        "轮换后会生成新的随机 Token，旧 Token 立即失效。使用环境变量的客户端（Claude Code、Codex、Cursor、Windsurf）需重新设置 PW_MCP_TOKEN 并重启；VS Code 需在 VS Code 中更新保存的 Token 输入值并重连。",
      confirmLabel: "确认轮换",
      cancelLabel: "取消",
      danger: true
    });
    if (!ok) return;

    const result = await writeHttpConfig(
      { type: "mcp_http_config", rotate_token: true },
      { hideTokenFirst: true, keepDirtyPort: true }
    );
    if (result.kind === "busy") return;
    if (result.kind === "rejected") {
      onToast(result.message);
      return;
    }
    if (result.kind === "uncertain") {
      onToast(`轮换 Token 未确认：${result.reason}`);
      return;
    }
    tokenRevealed = false;
    onToast("Bearer Token 已轮换，旧 Token 已立即失效");
  }

  async function handleDisableAiReadable(item: ItemSummary) {
    if (disablingItemId !== null) return;
    disablingItemId = item.id;
    try {
      const res = await bridge.request({
        type: "update_item",
        item_id: item.id,
        base_version: item.version,
        patch: { ai_readable: false }
      });
      if (res.type === "item_saved") {
        onToast(`已关闭「${item.title}」的 AI 可读`);
        await Promise.all([loadPermItems(), onRefreshGlobal()]);
      } else if (res.type === "error" || res.type === "denied") {
        onToast(res.message);
      }
    } catch (e: unknown) {
      onToast(e instanceof Error ? e.message : String(e));
    } finally {
      disablingItemId = null;
    }
  }

  function handleTablistKeydown<T extends string>(
    e: KeyboardEvent,
    list: readonly T[],
    current: T,
    select: (next: T) => void
  ) {
    const idx = list.indexOf(current);
    let nextIdx = -1;
    if (e.key === "ArrowRight") nextIdx = (idx + 1) % list.length;
    else if (e.key === "ArrowLeft") nextIdx = (idx - 1 + list.length) % list.length;
    else if (e.key === "Home") nextIdx = 0;
    else if (e.key === "End") nextIdx = list.length - 1;
    if (nextIdx < 0) return;
    e.preventDefault();
    select(list[nextIdx]!);
    const parent = (e.currentTarget as HTMLElement).parentElement;
    parent?.querySelectorAll<HTMLElement>('[role="tab"]')[nextIdx]?.focus();
  }

  const AI_TABS: { id: AiTab; label: string }[] = [
    { id: "connect", label: "接入方式" },
    { id: "capabilities", label: "能力" },
    { id: "permissions", label: "权限" }
  ];
  const CONNECT_SUBTABS: { id: ConnectSubTab; label: string }[] = [
    { id: "stdio", label: "本地 stdio" },
    { id: "http", label: "HTTP 服务" }
  ];
</script>

<!-- 顶部 MCP 总开关 -->
<h2 class="pw-card-title">AI 接入（MCP）</h2>
<div class="pw-card pw-settings-card">
  {#if channel.unknown}
    <div class="pw-banner pw-banner--amber" role="alert" data-testid="channel-unknown">
      状态未知：没能从 pw agent 读到当前开关状态，下面显示的是最后一次确认的值。可点顶部刷新重试。
    </div>
  {/if}
  {#if channel.settings}
    <div class="pw-setting-row">
      <div class="pw-ai-head-info">
        <Icon name="ai" size={16} />
        <div style="min-width:0">
          <div class="pw-setting-label">
            <span>MCP 服务（给 AI 智能体用）</span>
            <span
              class="pw-badge {channel.unknown ? 'pw-badge--amber' : channel.settings.mcp ? 'pw-badge--ai' : 'pw-badge--neutral'}"
              data-testid="channel-mcp-state"
            >
              {channel.unknown ? "状态未知" : channel.settings.mcp ? "已开启" : "已关闭"}
            </span>
          </div>
          <div class="pw-setting-description">
            只对这台电脑生效。关闭后正在运行的 pw mcp 与本机 HTTP 服务会随之退出、释放内存；重新打开后已开着的会话要重连 MCP。
          </div>
        </div>
      </div>
      <label class="pw-switch" aria-label="MCP 开关">
        <input
          type="checkbox"
          checked={channel.settings.mcp}
          disabled={channel.busy}
          onchange={(e) => void handleMcpToggle(e.currentTarget)}
        />
        <span class="pw-switch-track"></span>
      </label>
    </div>
  {/if}
</div>

<!-- 三个主标签：接入方式 / 能力 / 权限 -->
<div class="pw-tabs" role="tablist" aria-label="AI 接入标签">
  {#each AI_TABS as t (t.id)}
    <button
      type="button"
      role="tab"
      id="ai-tab-{t.id}"
      aria-controls="ai-panel-{t.id}"
      aria-selected={activeTab === t.id}
      tabindex={activeTab === t.id ? 0 : -1}
      class="pw-tab-btn"
      class:is-active={activeTab === t.id}
      data-testid="ai-tab-{t.id}"
      onclick={() => (activeTab = t.id)}
      onkeydown={(e) =>
        handleTablistKeydown(
          e,
          AI_TABS.map((x) => x.id),
          activeTab,
          (next) => (activeTab = next)
        )}
    >
      {t.label}
    </button>
  {/each}
</div>

<!-- 主标签面板 1：接入方式 -->
<div
  class="pw-ai-tabpanel"
  role="tabpanel"
  id="ai-panel-connect"
  aria-labelledby="ai-tab-connect"
  hidden={activeTab !== "connect"}
>
  {#if activeTab === "connect"}
    <div class="pw-subtabs-bar">
      <div class="pw-subtabs" role="tablist" aria-label="MCP 接入方式">
        {#each CONNECT_SUBTABS as st (st.id)}
          <button
            type="button"
            role="tab"
            id="mcp-subtab-{st.id}"
            aria-controls="mcp-subpanel-{st.id}"
            aria-selected={connectMode === st.id}
            tabindex={connectMode === st.id ? 0 : -1}
            class="pw-subtab-btn"
            class:is-active={connectMode === st.id}
            data-testid="mcp-subtab-{st.id}"
            onclick={() => (connectMode = st.id)}
            onkeydown={(e) =>
              handleTablistKeydown(
                e,
                CONNECT_SUBTABS.map((x) => x.id),
                connectMode,
                (next) => (connectMode = next)
              )}
          >
            {st.label}
          </button>
        {/each}
      </div>
      <button
        type="button"
        class="pw-btn pw-btn--quiet pw-btn--sm"
        data-testid="open-mcp-logs-btn"
        onclick={onOpenMcpLogs}
      >
        <Icon name="history" size={14} tone="current" />
        查看 MCP 调用记录
      </button>
    </div>

    <!-- 子标签面板 1A：本地 stdio -->
    <div
      class="pw-ai-tabpanel"
      role="tabpanel"
      id="mcp-subpanel-stdio"
      aria-labelledby="mcp-subtab-stdio"
      hidden={connectMode !== "stdio"}
    >
      {#if connectMode === "stdio"}
        <p class="pw-ai-note">
          推荐方式：AI 客户端在本机直接启动 <code class="pw-mono">pw mcp</code> 子进程，通过标准输入输出通信；不开端口，配置文件中不含任何凭据。
        </p>

        {#if detectError}
          <div class="pw-banner pw-banner--danger" role="alert">
            未能检测本机 pw 环境：{detectError}
          </div>
        {/if}

        <!-- 状态卡片 -->
        <div class="pw-stat-grid">
          <div class="pw-card pw-stat-card">
            <div class="pw-stat-label">MCP 开关</div>
            <div class="pw-stat-val">
              <span class="pw-badge {channel.unknown ? 'pw-badge--amber' : channel.settings?.mcp ? 'pw-badge--ai' : 'pw-badge--neutral'}">
                {channel.unknown ? "状态未知" : channel.settings?.mcp ? "已开启" : "已关闭"}
              </span>
            </div>
          </div>
          <div class="pw-card pw-stat-card">
            <div class="pw-stat-label">pw 版本</div>
            <div class="pw-stat-val pw-mono pw-tabular" data-testid="pw-cli-version">
              {cliInfo?.version ?? (detecting ? "检测中…" : "未检测到")}
            </div>
          </div>
          <div class="pw-card pw-stat-card">
            <div class="pw-stat-label">pw 路径</div>
            <div class="pw-stat-val pw-mono" data-testid="pw-cli-path">
              {cliInfo?.path ?? (detecting ? "检测中…" : "未找到可执行文件")}
            </div>
          </div>
          <div class="pw-card pw-stat-card">
            <div class="pw-stat-label">PATH 检测</div>
            <div class="pw-stat-val" data-testid="pw-cli-onpath">
              {#if cliInfo === null}
                <span class="pw-setting-description">{detecting ? "检测中…" : "未知"}</span>
              {:else if cliInfo.on_path}
                <span class="pw-badge pw-badge--ai">可直接找到 pw</span>
              {:else}
                <span class="pw-badge pw-badge--amber">不在 PATH 中（配置将使用绝对路径）</span>
              {/if}
            </div>
          </div>
        </div>

        <!-- 客户端配置卡片 -->
        <div class="pw-ai-section-head">
          <div>
            <h3 class="pw-card-title" style="margin:0">客户端配置（本地 stdio）</h3>
            <div class="pw-setting-description">
              优先使用 <code class="pw-mono">pw</code> 绝对路径；Claude Code 走 <code class="pw-mono">claude</code> 命令（不留备份），其他客户端修改文件前会自动备份原文件，只增改名为 <code class="pw-mono">pw</code> 的一项。
            </div>
          </div>
          <button
            type="button"
            class="pw-btn pw-btn--outline pw-btn--sm"
            disabled={detecting}
            onclick={() => void loadStdioDetection()}
          >
            <Icon name="refresh" size={13} />
            {detecting ? "检测中…" : "重新检测"}
          </button>
        </div>

        <div class="pw-client-tabs" role="tablist" aria-label="本地 stdio 客户端">
          {#each mcpGuideClients as c (c.id)}
            {@const detected = c.id === "generic" ? null : clients.find((x) => x.id === c.id)}
            <button
              type="button"
              role="tab"
              id="mcp-stdio-client-tab-{c.id}"
              aria-controls="mcp-stdio-client-panel"
              aria-selected={stdioClient === c.id}
              tabindex={stdioClient === c.id ? 0 : -1}
              class="pw-client-tab"
              class:is-active={stdioClient === c.id}
              data-testid="mcp-client-tab-{c.id}"
              onclick={() => (stdioClient = c.id)}
              onkeydown={(e) =>
                handleTablistKeydown(
                  e,
                  mcpGuideClients.map((x) => x.id),
                  stdioClient,
                  (next) => (stdioClient = next)
                )}
            >
              <span>{c.name}</span>
              {#if detected?.state === "stdio"}
                <span class="pw-dot" aria-hidden="true"></span>
              {:else if detected?.state === "unreadable"}
                <span class="pw-dot pw-dot--amber" aria-hidden="true"></span>
              {/if}
            </button>
          {/each}
        </div>

        <div
          class="pw-card pw-ai-client-card"
          role="tabpanel"
          id="mcp-stdio-client-panel"
          aria-labelledby="mcp-stdio-client-tab-{stdioClient}"
        >
          {#if selectedClientInfo}
            {@const badge = clientStateBadge(selectedClientInfo.state)}
            <div class="pw-ai-client-meta">
              <div style="min-width:0;flex:1">
                <div class="pw-setting-label" style="flex-wrap:wrap">
                  <strong>{selectedClientInfo.name}</strong>
                  <span class="pw-badge {badge.cls}" data-testid="mcp-client-state">{badge.text}</span>
                  {#if !selectedClientInfo.installed}
                    <span class="pw-badge pw-badge--neutral">未检测到配置目录</span>
                  {/if}
                </div>
                <div class="pw-setting-description pw-mono" style="margin-top:3px">
                  配置文件：{selectedClientInfo.config_path}
                </div>
                {#if selectedClientInfo.note}
                  <div class="pw-setting-description" style="margin-top:2px">{selectedClientInfo.note}</div>
                {/if}
              </div>
              {#if selectedClientInfo.writable}
                <button
                  type="button"
                  class="pw-btn pw-btn--primary pw-btn--sm"
                  data-testid="mcp-install-btn"
                  disabled={installingId !== null || !cliInfo?.path}
                  title={!cliInfo?.path ? "未找到 pw 可执行文件，无法一键写入" : undefined}
                  onclick={() => void handleInstallClient(selectedClientInfo)}
                >
                  {installingId === selectedClientInfo.id ? "写入中…" : "一键写入"}
                </button>
              {/if}
            </div>
            {#if installResult && installResult.clientId === selectedClientInfo.id}
              <div class="pw-banner pw-banner--ai" role="status" data-testid="mcp-install-result">
                已写入 <code class="pw-mono">{installResult.config_path}</code>{installResult.backup_path
                  ? `；原文件已备份至 ${installResult.backup_path}`
                  : installResult.method === "cli"
                    ? "（已通过 claude 命令完成配置）"
                    : "（已新建配置文件）"}。修改后请重启客户端或重新加载 MCP。
              </div>
            {/if}
          {:else}
            <div class="pw-setting-description">
              将下方 JSON 合并进任意支持 stdio 的 MCP 客户端配置文件中，重启客户端即可生效。
            </div>
          {/if}

          <div class="pw-code-block">
            <div class="pw-code-head">
              <span>{stdioSnippet.label.trim()}</span>
              <button
                type="button"
                class="pw-btn pw-btn--quiet pw-btn--sm"
                data-testid="mcp-stdio-copy-btn"
                aria-label="复制{stdioSnippet.label}"
                onclick={() => void copyPlainWithToast(stdioSnippet.text, stdioSnippet.label)}
              >
                <Icon name="copy" size={13} />
                复制
              </button>
            </div>
            <pre class="pw-code-pre pw-mono" data-testid="mcp-stdio-code">{stdioSnippet.text}</pre>
          </div>
        </div>
      {/if}
    </div>

    <!-- 子标签面板 1B：HTTP 服务 -->
    <div
      class="pw-ai-tabpanel"
      role="tabpanel"
      id="mcp-subpanel-http"
      aria-labelledby="mcp-subtab-http"
      hidden={connectMode !== "http"}
    >
      {#if connectMode === "http"}
        <div class="pw-banner pw-banner--neutral">
          仅监听 <code class="pw-mono">127.0.0.1</code>（本机回环地址），<strong>不提供远程访问</strong>。推荐优先使用「本地 stdio」（不开端口、无需 Token）；仅在客户端不方便启动本地进程时启用 HTTP 服务。
        </div>

        {#if httpLoadError}
          <div class="pw-banner pw-banner--danger" role="alert">{httpLoadError}</div>
        {/if}

        <div class="pw-card pw-settings-card">
          <div class="pw-setting-row">
            <div style="min-width:0;flex:1">
              <div class="pw-setting-label">
                <span>Streamable HTTP 服务</span>
                <span class="pw-badge {httpStatusBadge.cls}" data-testid="mcp-http-status">
                  {httpStatusBadge.text}
                </span>
              </div>
              <div class="pw-setting-description">
                默认关闭。开启后由 <code class="pw-mono">pw agent</code> 托管 <code class="pw-mono">pw mcp --http</code>，MCP 总开关关闭时随之停止。
              </div>
            </div>
            <div style="display:flex;align-items:center;gap:8px">
              <button
                type="button"
                class="pw-icon-btn"
                title="刷新 HTTP 服务状态"
                aria-label="刷新 HTTP 服务状态"
                data-testid="mcp-http-refresh-btn"
                disabled={httpBusy}
                onclick={() => void loadHttpSettings(true)}
              >
                <Icon name="refresh" size={14} />
              </button>
              <label class="pw-switch" aria-label="HTTP 服务开关">
                <input
                  type="checkbox"
                  data-testid="mcp-http-toggle"
                  checked={httpSettings?.enabled ?? false}
                  disabled={httpBusy || !httpSettings}
                  onchange={(e) => void handleToggleHttp(e.currentTarget)}
                />
                <span class="pw-switch-track"></span>
              </label>
            </div>
          </div>

          <!-- HTTP 方式允许 run 开关（默认关，打开需确认） -->
          <div class="pw-setting-row">
            <div style="min-width:0;flex:1">
              <div class="pw-setting-label">
                <span>HTTP 方式允许 run（带密钥运行命令）</span>
                <span
                  class="pw-badge {httpSettings?.allow_run ? 'pw-badge--amber' : 'pw-badge--neutral'}"
                  data-testid="mcp-http-allow-run-state"
                >
                  {httpSettings?.allow_run ? "已允许" : "默认关闭"}
                </span>
              </div>
              <div class="pw-setting-description">
                默认关闭，避免拿到 Token 的程序借 <code class="pw-mono">run</code> 以你的身份执行本机命令；只有确定需要时再打开。
              </div>
            </div>
            <label class="pw-switch" aria-label="HTTP 允许 run 开关">
              <input
                type="checkbox"
                data-testid="mcp-http-allow-run-toggle"
                checked={httpSettings?.allow_run ?? false}
                disabled={httpBusy || !httpSettings}
                onchange={(e) => void handleToggleAllowRun(e.currentTarget)}
              />
              <span class="pw-switch-track"></span>
            </label>
          </div>

          <!-- 监听配置 -->
          <div class="pw-http-listen-block">
            <div class="pw-http-listen-grid">
              <div>
                <span class="pw-label">监听地址（固定本机）</span>
                <div class="pw-input-group">
                  <input type="text" class="pw-input pw-mono" value="127.0.0.1" readonly aria-label="监听地址" />
                </div>
              </div>
              <div>
                <label class="pw-label" for="mcp-http-port">端口（1024–65535）</label>
                <div class="pw-input-group" aria-invalid={httpPortError ? "true" : undefined}>
                  <input
                    id="mcp-http-port"
                    type="text"
                    inputmode="numeric"
                    class="pw-input pw-mono pw-tabular"
                    data-testid="mcp-http-port-input"
                    bind:value={httpPortInput}
                    oninput={() => {
                      httpPortError = null;
                      httpPortDirty = true;
                    }}
                  />
                </div>
              </div>
              <div>
                <span class="pw-label">MCP 路径</span>
                <div class="pw-input-group">
                  <input type="text" class="pw-input pw-mono" value="/mcp" readonly aria-label="MCP 路径" />
                </div>
              </div>
              <div style="align-self:end">
                <button
                  type="button"
                  class="pw-btn pw-btn--primary"
                  data-testid="mcp-http-save-btn"
                  disabled={httpBusy || !httpSettings}
                  onclick={() => void handleSaveHttpPort()}
                >
                  保存
                </button>
              </div>
            </div>
            {#if httpPortError}
              <p class="pw-error-msg" role="alert" data-testid="mcp-http-port-error">{httpPortError}</p>
            {/if}
            {#if httpSettings?.error}
              <div class="pw-banner pw-banner--danger" role="alert" data-testid="mcp-http-error" style="margin-top:10px">
                {httpSettings.error}
              </div>
            {/if}
          </div>

          <!-- 服务地址与 Bearer Token -->
          <div class="pw-http-cred-block">
            <div>
              <span class="pw-label">服务地址</span>
              <div class="pw-http-field-row">
                <code class="pw-http-readonly pw-mono" data-testid="mcp-http-url">{httpUrl}</code>
                <button
                  type="button"
                  class="pw-btn pw-btn--outline pw-btn--sm"
                  data-testid="mcp-http-copy-url"
                  onclick={() => void copyPlainWithToast(httpUrl, " HTTP 服务地址")}
                >
                  <Icon name="copy" size={13} />
                  复制
                </button>
              </div>
            </div>

            <div class="pw-http-token-box" style="margin-top:12px" oncopy={handleBlockTokenCopy}>
              <div class="pw-http-token-head">
                <span class="pw-label" style="margin:0">Bearer Token</span>
                {#if httpSettings?.token && !status?.locked}
                  <button
                    type="button"
                    class="pw-btn pw-btn--outline pw-btn--sm"
                    data-testid="mcp-http-token-rotate"
                    disabled={httpBusy}
                    onclick={() => void handleRotateToken()}
                  >
                    <Icon name="refresh" size={13} />
                    轮换 Token
                  </button>
                {/if}
              </div>

              {#if status?.locked || !httpSettings?.token}
                <div class="pw-banner pw-banner--amber" data-testid="mcp-http-token-locked" style="margin-top:6px">
                  解锁后可查看 Token
                </div>
              {:else}
                <div class="pw-http-field-row" style="margin-top:6px">
                  <code
                    tabindex="-1"
                    class="pw-http-readonly pw-mono pw-token-no-select"
                    class:pw-revealed-text={tokenRevealed}
                    data-testid="mcp-http-token-display"
                    oncopy={handleBlockTokenCopy}
                  >
                    {tokenRevealed ? httpSettings.token : "••••••••••••••••••••••••••••••••"}
                  </code>
                  <button
                    type="button"
                    class="pw-btn pw-btn--outline pw-btn--sm"
                    data-testid="mcp-http-token-reveal"
                    onclick={() => (tokenRevealed = !tokenRevealed)}
                  >
                    <Icon name={tokenRevealed ? "eye_off" : "eye"} size={13} />
                    {tokenRevealed ? "隐藏" : "显示"}
                  </button>
                  <button
                    type="button"
                    class="pw-btn pw-btn--outline pw-btn--sm"
                    data-testid="mcp-http-token-copy"
                    onclick={() => void handleCopyHttpToken()}
                  >
                    <Icon name="copy" size={13} />
                    复制
                  </button>
                </div>
                <div class="pw-setting-description" style="margin-top:4px">
                  请使用右侧「复制」按钮（复制后 30 秒自动清空剪贴板、不进剪贴板历史），切勿将 Token 明文写入配置文件或命令历史。
                </div>
              {/if}
            </div>
          </div>
        </div>

        <!-- 各客户端 HTTP 配置 -->
        <h3 class="pw-card-title">客户端 HTTP 配置</h3>
        <div class="pw-setting-description">
          配置文件里不写 Token 明文：Claude Code、Codex、Cursor、Windsurf 从环境变量 <code class="pw-mono">PW_MCP_TOKEN</code> 读取，VS Code 首次连接时提示输入。
        </div>

        <div class="pw-client-tabs" role="tablist" aria-label="HTTP 客户端配置">
          {#each mcpGuideClients as c (c.id)}
            <button
              type="button"
              role="tab"
              id="mcp-http-client-tab-{c.id}"
              aria-controls="mcp-http-client-panel"
              aria-selected={httpClient === c.id}
              tabindex={httpClient === c.id ? 0 : -1}
              class="pw-client-tab"
              class:is-active={httpClient === c.id}
              data-testid="mcp-http-client-{c.id}"
              onclick={() => (httpClient = c.id)}
              onkeydown={(e) =>
                handleTablistKeydown(
                  e,
                  mcpGuideClients.map((x) => x.id),
                  httpClient,
                  (next) => (httpClient = next)
                )}
            >
              {c.name}
            </button>
          {/each}
        </div>

        <div
          class="pw-card pw-ai-client-card"
          role="tabpanel"
          id="mcp-http-client-panel"
          aria-labelledby="mcp-http-client-tab-{httpClient}"
        >
          <div class="pw-setting-description">{httpClientMeta.name}：{httpClientMeta.httpConfigHint}</div>
          {#if httpClient !== "vscode"}
            <div class="pw-env-hint">
              <div class="pw-setting-description">
                按下方命令以无回显方式把 Token 设成环境变量 <code class="pw-mono">PW_MCP_TOKEN</code>（不在命令行和历史里留明文，也不写进 shell 启动文件）：
              </div>
              <div class="pw-env-item">
                <div class="pw-env-row">
                  <span class="pw-badge pw-badge--neutral">PowerShell</span>
                  <code class="pw-mono">{httpTokenEnvSnippets.powershell}</code>
                  <button
                    type="button"
                    class="pw-btn pw-btn--quiet pw-btn--sm"
                    aria-label="复制 PowerShell 设置命令"
                    onclick={() => void copyPlainWithToast(httpTokenEnvSnippets.powershell, " PowerShell 设置命令")}
                  >
                    <Icon name="copy" size={12} />
                    复制
                  </button>
                </div>
                <div class="pw-setting-description">
                  保存在当前 Windows 用户的环境变量里，同一用户运行的程序都能读到；设好后重新打开 AI 客户端（轮换 Token 后需重设）。
                </div>
              </div>
              <div class="pw-env-item">
                <div class="pw-env-row">
                  <span class="pw-badge pw-badge--neutral">bash / zsh</span>
                  <code class="pw-mono">{httpTokenEnvSnippets.posix}</code>
                  <button
                    type="button"
                    class="pw-btn pw-btn--quiet pw-btn--sm"
                    aria-label="复制 bash/zsh 设置命令"
                    onclick={() => void copyPlainWithToast(httpTokenEnvSnippets.posix, " bash/zsh 设置命令")}
                  >
                    <Icon name="copy" size={12} />
                    复制
                  </button>
                </div>
                <div class="pw-setting-description">
                  只对当前终端有效，请从这个终端启动 AI 客户端。
                </div>
              </div>
            </div>
          {/if}
          <div class="pw-code-block">
            <div class="pw-code-head">
              <span>{httpSnippet.label.trim()}</span>
              <button
                type="button"
                class="pw-btn pw-btn--quiet pw-btn--sm"
                data-testid="mcp-http-copy-config"
                aria-label="复制{httpSnippet.label}"
                onclick={() => void copyPlainWithToast(httpSnippet.text, httpSnippet.label)}
              >
                <Icon name="copy" size={13} />
                复制
              </button>
            </div>
            <pre class="pw-code-pre pw-mono" data-testid="mcp-http-config-code">{httpSnippet.text}</pre>
          </div>
        </div>
      {/if}
    </div>
  {/if}
</div>

<!-- 主标签面板 2：能力 -->
<div
  class="pw-ai-tabpanel"
  role="tabpanel"
  id="ai-panel-capabilities"
  aria-labelledby="ai-tab-capabilities"
  hidden={activeTab !== "capabilities"}
>
  {#if activeTab === "capabilities"}
    <div class="pw-banner pw-banner--neutral">
      本地 stdio 与 HTTP 服务共用同一套 8 个 MCP 工具与权限策略（HTTP 方式默认不提供 <code class="pw-mono">run</code>）。AI <strong>不能删除条目</strong>，也不能修改敏感度和「AI 可读」开关。
    </div>

    <div class="pw-card pw-table-wrap">
      <table class="pw-data-table" data-testid="mcp-capabilities-table">
        <thead>
          <tr>
            <th scope="col">工具</th>
            <th scope="col">做什么</th>
            <th scope="col">返回明文</th>
            <th scope="col">限制</th>
          </tr>
        </thead>
        <tbody>
          {#each mcpCapabilities as cap (cap.name)}
            <tr>
              <td class="pw-mono pw-table-key">{cap.name}</td>
              <td>{cap.summary}</td>
              <td>
                <span class="pw-badge pw-badge--{cap.plaintextTone}">{cap.returnsPlaintext}</span>
              </td>
              <td class="pw-table-muted">{cap.limits}</td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
  {/if}
</div>

<!-- 主标签面板 3：权限 -->
<div
  class="pw-ai-tabpanel"
  role="tabpanel"
  id="ai-panel-permissions"
  aria-labelledby="ai-tab-permissions"
  hidden={activeTab !== "permissions"}
>
  {#if activeTab === "permissions"}
    <div class="pw-banner pw-banner--neutral" style="display:flex;justify-content:space-between;align-items:center;gap:12px;flex-wrap:wrap">
      <span>
        AI <strong>不能删除条目</strong>，也不能修改敏感度和「AI 可读」开关。默认所有条目对 AI 不可读明文；高敏感条目每次访问都需本机确认。
      </span>
      <button
        type="button"
        class="pw-btn pw-btn--outline pw-btn--sm"
        onclick={onOpenMcpLogs}
      >
        <Icon name="history" size={13} tone="current" />
        查看 MCP 调用记录
      </button>
    </div>

    {#if permState === "error"}
      <div class="pw-banner pw-banner--danger" role="alert" data-testid="perm-error" style="display:flex;justify-content:space-between;align-items:center;gap:12px;flex-wrap:wrap">
        <span>权限状态未知：{permError ?? "无法读取条目列表"}</span>
        <button
          type="button"
          class="pw-btn pw-btn--outline pw-btn--sm"
          data-testid="perm-retry-btn"
          onclick={() => void loadPermItems()}
        >
          重试
        </button>
      </div>
    {:else if permState === "loading" || permState === "idle"}
      <div class="pw-card">
        <div class="pw-setting-row">
          <span class="pw-setting-description">正在加载权限列表…</span>
        </div>
      </div>
    {:else}
      <h3 class="pw-card-title">已开启「AI 可读」的条目 · {aiReadableItems.length}</h3>
      <div class="pw-card pw-card-list">
        {#if aiReadableItems.length === 0}
          <div class="pw-setting-row">
            <span class="pw-setting-description">当前没有开启「AI 可读」的条目，AI 无法直接获取任何明文或验证码。</span>
          </div>
        {:else}
          {#each aiReadableItems as item (item.id)}
            <div
              class="pw-card pw-setting-row"
              class:pw-card--high={item.sensitivity === "high"}
              data-testid="perm-ai-item"
            >
              <div style="min-width:0;flex:1">
                <button
                  type="button"
                  class="pw-perm-item-link"
                  onclick={() => onOpenItem(item.id)}
                >
                  <Icon template={item.template} highSensitive={item.sensitivity === "high"} size={15} />
                  <span>{item.title}</span>
                </button>
                <div class="pw-perm-badges">
                  <span class="pw-badge pw-badge--neutral">{item.group_name}</span>
                  <span class="pw-badge pw-badge--neutral">{templateDisplayName(item.template, templates)}</span>
                  <span class="pw-badge pw-badge--ai">AI 可读</span>
                  {#if item.sensitivity === "high"}
                    <span class="pw-badge pw-badge--amber">高敏感</span>
                  {/if}
                </div>
              </div>
              <button
                type="button"
                class="pw-btn pw-btn--danger-outline pw-btn--sm"
                data-testid="disable-ai-readable-btn"
                aria-label="关闭 {item.title} 的 AI 可读"
                disabled={disablingItemId !== null}
                onclick={() => void handleDisableAiReadable(item)}
              >
                {disablingItemId === item.id ? "关闭中…" : "关闭 AI 可读"}
              </button>
            </div>
          {/each}
        {/if}
      </div>

      <h3 class="pw-card-title">高敏感条目（每次读取需本机确认）· {highSensitiveItems.length}</h3>
      <div class="pw-card pw-card-list">
        {#if highSensitiveItems.length === 0}
          <div class="pw-setting-row">
            <span class="pw-setting-description">当前没有高敏感条目。</span>
          </div>
        {:else}
          {#each highSensitiveItems as item (item.id)}
            <div class="pw-card pw-setting-row pw-card--high" data-testid="perm-high-item">
              <div style="min-width:0;flex:1">
                <button
                  type="button"
                  class="pw-perm-item-link"
                  onclick={() => onOpenItem(item.id)}
                >
                  <Icon template={item.template} highSensitive={true} size={15} />
                  <span>{item.title}</span>
                </button>
                <div class="pw-perm-badges">
                  <span class="pw-badge pw-badge--neutral">{item.group_name}</span>
                  <span class="pw-badge pw-badge--neutral">{templateDisplayName(item.template, templates)}</span>
                  <span class="pw-badge pw-badge--amber">高敏感 · 每次本机确认</span>
                  {#if item.ai_readable}
                    <span class="pw-badge pw-badge--ai">AI 可读</span>
                  {/if}
                </div>
              </div>
              <button
                type="button"
                class="pw-btn pw-btn--quiet pw-btn--sm"
                onclick={() => onOpenItem(item.id)}
              >
                查看详情
              </button>
            </div>
          {/each}
        {/if}
      </div>
    {/if}
  {/if}
</div>

<style>
  .pw-ai-tabpanel {
    display: flex;
    flex-direction: column;
    gap: var(--pw-space-3);
    min-width: 0;
  }
  .pw-ai-tabpanel[hidden] {
    display: none;
  }
  .pw-ai-head-info {
    display: flex;
    align-items: flex-start;
    gap: 10px;
    min-width: 0;
  }
  .pw-ai-note {
    margin: 0;
    font-size: var(--pw-text-sm);
    color: var(--pw-muted);
    line-height: 1.6;
  }
  .pw-ai-section-head {
    display: flex;
    align-items: flex-end;
    justify-content: space-between;
    gap: 12px;
    flex-wrap: wrap;
    margin-top: 4px;
  }
  .pw-ai-client-card {
    padding: 14px 16px;
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .pw-ai-client-meta {
    display: flex;
    align-items: flex-start;
    justify-content: space-between;
    gap: 12px;
    flex-wrap: wrap;
  }
  .pw-http-listen-block,
  .pw-http-cred-block {
    padding: 12px 16px;
  }
  .pw-http-listen-grid {
    display: grid;
    grid-template-columns: minmax(110px, 1fr) minmax(110px, 140px) minmax(90px, 120px) auto;
    gap: 10px;
    align-items: end;
  }
  .pw-http-field-row {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  .pw-http-readonly {
    flex: 1;
    min-width: 180px;
    padding: 6px 10px;
    border-radius: var(--pw-radius-md);
    background: var(--pw-wash);
    border: 1px solid var(--pw-line);
    color: var(--pw-ink);
    font-size: var(--pw-text-sm);
    overflow-x: auto;
    word-break: break-all;
  }
  .pw-token-no-select {
    user-select: none;
    -webkit-user-select: none;
  }
  .pw-http-token-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }
  .pw-env-hint {
    padding: 10px 12px;
    border-radius: var(--pw-radius-md);
    background: var(--pw-wash);
    border: 1px solid var(--pw-line);
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .pw-env-item {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .pw-env-row {
    display: flex;
    align-items: flex-start;
    gap: 8px;
    font-size: var(--pw-text-sm);
  }
  .pw-env-row > code {
    flex: 1;
    min-width: 0;
    overflow-wrap: anywhere;
    line-height: 1.5;
    padding-top: 2px;
  }
  .pw-env-row > .pw-badge {
    margin-top: 2px;
    flex: none;
  }
  .pw-env-row > button {
    flex: none;
  }
  .pw-perm-item-link {
    display: inline-flex;
    align-items: center;
    gap: 8px;
    padding: 2px 4px;
    margin: -2px -4px;
    border: none;
    border-radius: var(--pw-radius-sm);
    background: transparent;
    color: var(--pw-ink);
    font: inherit;
    font-weight: 600;
    text-align: left;
    cursor: pointer;
  }
  .pw-perm-item-link:hover {
    background: var(--pw-wash);
    color: var(--pw-primary-text);
  }
  .pw-perm-badges {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
    margin-top: 6px;
  }
  @media (max-width: 720px) {
    .pw-http-listen-grid {
      grid-template-columns: 1fr 1fr;
    }
  }
</style>

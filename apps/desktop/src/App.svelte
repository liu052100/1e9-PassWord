<script lang="ts">
  import { onDestroy, setContext } from "svelte";
  import { getCurrentWindow } from "@tauri-apps/api/window";
  import { createAppearance } from "./lib/appearance";
  import WindowControls from "./components/WindowControls.svelte";
  import Icon from "@1e9pw/ui-shared/components/Icon.svelte";
  import StatusBar from "@1e9pw/ui-shared/components/StatusBar.svelte";
  import Toast from "@1e9pw/ui-shared/components/Toast.svelte";
  import HelloConfirmModal from "@1e9pw/ui-shared/components/HelloConfirmModal.svelte";
  import ConfirmModal from "@1e9pw/ui-shared/components/ConfirmModal.svelte";
  import {
    buildPwReference,
    defaultEndpointLabel,
    formatBytes,
    formatTimeShort,
    templateDisplayName,
    translateErrorMessage,
    type GroupSummary,
    type HighSensitivityPromptInfo,
    type InitResult,
    type ItemSummary,
    type JoinState,
    type Mode,
    type SharedGroupStatus,
    type ShareGroup,
    type ShareJoinState,
    type StatusInfo,
    type Template
  } from "@1e9pw/ui-shared";
  import { AgentOfflineError, createDesktopBridge } from "./lib/transport";
  import { ChannelState } from "./lib/channelState.svelte";
  import {
    groupAccess,
    isGroupSharedOwned,
    LOCAL_ONLY_UPGRADE_HINT,
    shareRoleLabel
  } from "./lib/sharing";
  import { UPDATE_EDIT_BLOCKED_MSG } from "./lib/update";
  import { UpdateState } from "./lib/updateState.svelte";
  import { agentVersionMismatchText } from "./lib/versionCheck";
  import { LOG_LIMIT } from "./lib/limits";
  import { collapsed, columns, compareValues, loadSort, menuKey, rowIndex, toggleCollapsed, toggleSort } from "./lib/vaultList";
  import ItemMenu from "./components/ItemMenu.svelte";
  import GroupMenu from "./components/GroupMenu.svelte";
  import ShareGroupModal from "./components/ShareGroupModal.svelte";
  import ShareJoinModal from "./components/ShareJoinModal.svelte";
  import ShareMemberModal from "./components/ShareMemberModal.svelte";
  import EmergencyKitPrintSheet from "./components/EmergencyKitPrintSheet.svelte";
  import AgentOfflineView from "./views/AgentOfflineView.svelte";
  import SetupWizardView from "./views/SetupWizardView.svelte";
  import UnlockView from "./views/UnlockView.svelte";
  import DetailEditView from "./views/DetailEditView.svelte";
  import CheckupView from "./views/CheckupView.svelte";
  import ManagementPanel, { type AdminTab, type SettingsSection } from "./views/ManagementPanel.svelte";

  type ScreenMode = "offline" | "setup" | "unlock" | "vault";
  type VaultWorkspace = "list" | "detail" | "checkup" | AdminTab;

  // 高敏感确认模态框（供浏览器/测试假 agent 模拟 Windows Hello 交互）
  let helloModalOpen = $state(false);
  let helloReason = $state("");
  let helloChannel = $state("desktop · 1e9-PassWord");
  let helloResolver: ((ok: boolean) => void) | null = null;

  async function promptHighSensitivity(info: HighSensitivityPromptInfo): Promise<boolean> {
    // 已有程序内确认框开着：排队，等它关了再弹（两个框不叠在一起抢键盘）
    while (confirmState) {
      await new Promise<void>((resolve) => confirmClosedWaiters.push(resolve));
    }
    if (screen !== "vault") return false;
    helloReason = info.actionLabel;
    helloChannel = `${info.channel} · 1e9-PassWord`;
    helloModalOpen = true;
    return new Promise<boolean>((resolve) => {
      helloResolver = resolve;
    });
  }

  function resolveHelloModal(ok: boolean) {
    helloModalOpen = false;
    const fn = helloResolver;
    helloResolver = null;
    fn?.(ok);
  }

  const bridge = createDesktopBridge(promptHighSensitivity);
  const nativeWindow = bridge.isTauri ? getCurrentWindow() : undefined;
  const appearance = createAppearance(document.documentElement, {
    getItem: key => localStorage.getItem(key),
    setItem: (key, value) => localStorage.setItem(key, value)
  }, query => window.matchMedia(query), nativeWindow);
  setContext("appearance", appearance);
  onDestroy(appearance.destroy);
  // 本机接入开关状态放在这里，切换页面后写入中的状态不丢
  const channel = new ChannelState((req) => bridge.request(req));
  // 自动更新状态（启动 10 秒后与每 24 小时检查一次，跨页面保留结果和安装进度）
  const update = new UpdateState(bridge, undefined, () =>
    status?.mode === "sync" ? status.server_url ?? null : null
  );
  onDestroy(() => update.destroy());
  let requestedSettingsSection = $state<SettingsSection | null>(null);

  // Toast 提示条与 30s 剪贴板倒计时
  let toastMessage = $state("");
  let toastVisible = $state(false);
  let toastCountdown = $state(0);
  let toastTimer: ReturnType<typeof setInterval> | null = null;

  function showToast(msg: string, countdownSecs = 0) {
    if (toastTimer) clearInterval(toastTimer);
    toastMessage = msg;
    toastCountdown = countdownSecs;
    toastVisible = true;

    if (countdownSecs > 0) {
      toastTimer = setInterval(() => {
        if (toastCountdown <= 1) {
          if (toastTimer) clearInterval(toastTimer);
          toastCountdown = 0;
          toastMessage = "剪贴板已自动清除（未写入系统剪贴板历史）";
          setTimeout(() => (toastVisible = false), 1800);
        } else {
          toastCountdown -= 1;
        }
      }, 1000);
    } else {
      toastTimer = setInterval(() => {
        if (toastTimer) clearInterval(toastTimer);
        toastVisible = false;
      }, 2600);
    }
  }

  // 全局核心状态
  let pipePath = $state(defaultEndpointLabel());
  let screen = $state<ScreenMode>("vault");
  let agentOnline = $state(true);
  let agentStarting = $state(false);
  let offlineError = $state("");

  let status = $state<StatusInfo | null>(null);
  // 后台程序和桌面程序版本不一致（更新没装完、旧后台还在跑）时常驻提示，免得只看到“通道已关闭”
  const versionNotice = $derived(
    status ? agentVersionMismatchText(status.agent_version, update.currentVersion) : null
  );
  let groups = $state<GroupSummary[]>([]);
  let ownedShares = $state<Record<string, ShareGroup>>({});
  let activeJoins = $state<ShareJoinState[]>([]);
  let templates = $state<Template[]>([]);
  let templatesUserFile = $state<string | null>(null);
  let items = $state<ItemSummary[]>([]);
  let trashedCount = $state(0);
  let logCount = $state(0);
  // 首次拿到分组和模板之前不能新建（否则草稿没有默认分组、敏感度和字段）
  let vaultDataReady = $state(false);
  // 详情页有没有未保存的输入（新建草稿或编辑中）
  let draftDirty = $state(false);

  // 分组共享弹窗与右键菜单状态
  let shareModalGroupId = $state<string | null>(null);
  let memberModalGroupId = $state<string | null>(null);
  let joinModalOpen = $state(false);
  let groupMenu = $state<ReturnType<typeof GroupMenu>>();
  let contextGroupId = $state<string | null>(null);

  const sharedStatusesByGroup = $derived.by(() => {
    const map: Record<string, SharedGroupStatus> = {};
    for (const s of status?.shared_groups ?? []) map[s.group_id] = s;
    return map;
  });
  const shareModalGroup = $derived(groups.find((g) => g.id === shareModalGroupId) ?? null);
  const memberModalGroup = $derived(groups.find((g) => g.id === memberModalGroupId) ?? null);
  const contextGroup = $derived(groups.find((g) => g.id === contextGroupId) ?? null);
  const anyShareModalOpen = $derived(
    shareModalGroupId !== null || memberModalGroupId !== null || joinModalOpen
  );

  // 主工作区状态
  let workspace = $state<VaultWorkspace>("list");
  let activeGroupId = $state<string>("all");
  let activeTemplateFilter = $state<string>("all");
  let searchQuery = $state("");
  let selectedItemId = $state<string | null>(null);
  let detailItemId = $state<string | null>(null);
  // 从体检结果打开的条目，返回时回到体检页接着改下一个
  let detailBack = $state<"list" | "checkup">("list");
  // 上次体检发现的问题数，没查过就不显示
  let checkupCount = $state<number | null>(null);
  let newItemTemplateId = $state("login");
  let searchInputEl = $state<HTMLInputElement | null>(null);
  let listView = $state<"grid" | "list">("list");
  let compact = $state(collapsed("sidebar"));
  let typesClosed = $state(collapsed("templates"));
  let groupsClosed = $state(collapsed("groups"));
  let inspect = $state(true);
  let sort = $state(loadSort());
  let itemMenu = $state<ReturnType<typeof ItemMenu>>();
  const sortedItems = $derived.by(() => {
    const value = (item: ItemSummary) => sort.column === "template"
      ? templateDisplayName(item.template, templates) : item[sort.column];
    return [...items].sort((a, b) => compareValues(value(a), value(b), sort));
  });
  // 每次新建加一，让新建页重新初始化草稿（同一模板连续新建也能清空）
  let draftKey = $state(0);
  // 顶部刷新 / 快捷备份后加一，通知当前管理页重新读取它自己的数据
  let adminRefreshKey = $state(0);
  // 窄窗口（无右侧检视栏）断点：和 layout.css 的 @media (max-width: 1080px) 用同一个条件
  const NARROW_QUERY = "(max-width: 1080px)";

  // 可打印应急卡数据：只在打印时短暂放进页面，打印框关闭后立即清掉（额外密钥不常驻内存与 DOM）
  let printKit = $state<{
    accountId: string;
    secretKey: string;
    mode: Mode;
    serverUrl?: string | null;
  } | null>(null);

  async function refreshVaultData() {
    const [grpRes, tplRes, listRes, trashRes, logRes, joinsRes, shareListRes] = await Promise.all([
      bridge.request({ type: "list_groups" }),
      bridge.request({ type: "templates" }),
      searchQuery.trim()
        ? bridge.request({
            type: "search",
            query: searchQuery.trim(),
            group_id: activeGroupId === "all" ? undefined : activeGroupId
          })
        : bridge.request({
            type: "list",
            trashed: false,
            group_id: activeGroupId === "all" ? undefined : activeGroupId,
            template: activeTemplateFilter === "all" ? undefined : activeTemplateFilter
          }),
      bridge.request({ type: "list", trashed: true }),
      bridge.request({ type: "log", limit: LOG_LIMIT }),
      bridge.request({ type: "share_joins" }).catch(() => null),
      status?.mode === "sync" ? bridge.request({ type: "share_list" }).catch(() => null) : Promise.resolve(null)
    ]);

    if (grpRes.type === "groups") groups = grpRes.groups;
    if (tplRes.type === "templates") {
      templates = tplRes.templates;
      templatesUserFile = tplRes.user_file ?? null;
    }
    if (grpRes.type === "groups" && tplRes.type === "templates") vaultDataReady = true;
    if (listRes.type === "items") {
      items =
        activeTemplateFilter === "all"
          ? listRes.items
          : listRes.items.filter((i) => i.template === activeTemplateFilter);
      if (!selectedItemId || !items.some((x) => x.id === selectedItemId)) {
        selectedItemId = sortedItems[0]?.id ?? null;
      }
    }
    if (trashRes.type === "items") trashedCount = trashRes.items.length;
    if (logRes.type === "log") logCount = logRes.entries.length;
    if (joinsRes && joinsRes.type === "share_joins") {
      activeJoins = joinsRes.joins;
    }
    if (shareListRes && shareListRes.type === "share_list") {
      const nextMap: Record<string, ShareGroup> = {};
      for (const sg of shareListRes.groups) nextMap[sg.group_id] = sg;
      ownedShares = nextMap;
    } else if (status?.mode !== "sync") {
      ownedShares = {};
    }
  }

  async function bootstrap() {
    try {
      const info = await bridge.getDesktopInfo();
      pipePath = info.pipe_path;
      document.documentElement.setAttribute("data-platform", info.platform);
      appearance.setMaterial(info.material);

      const st = await bridge.request({ type: "status" });
      if (st.type === "status") {
        agentOnline = true;
        offlineError = "";
        status = st;
        if (!st.initialized) {
          screen = "setup";
          return;
        }
        if (st.locked) {
          screen = "unlock";
          return;
        }
        screen = "vault";
        await refreshVaultData();

        const params = new URLSearchParams(window.location.search);
        const directScene = params.get("scene");
        const directItem = params.get("item");
        if (directScene === "detail" || directItem) {
          const target = directItem ?? items[0]?.id ?? null;
          if (target) {
            detailItemId = target;
            workspace = "detail";
          }
        }
      }
    } catch (e: unknown) {
      if (e instanceof AgentOfflineError) {
        agentOnline = false;
        screen = "offline";
      } else {
        offlineError = e instanceof Error ? e.message : String(e);
        agentOnline = false;
        screen = "offline";
      }
    }
  }

  // 后台代理可能被重启、被命令行锁定或掉线，界面不能停在旧状态：
  // 定时和窗口重新获得焦点时核对一次，锁了就回解锁页并清掉已加载的列表。
  // 正在核对时再来的调用等同一次结果
  let syncing: Promise<void> | null = null;
  function syncAgentState(): Promise<void> {
    if (screen === "setup") return Promise.resolve();
    syncing ??= checkAgentState().finally(() => (syncing = null));
    return syncing;
  }
  async function checkAgentState() {
    try {
      const st = await bridge.request({ type: "status" });
      if (st.type !== "status") return;
      const wasOffline = screen === "offline";
      agentOnline = true;
      status = st;
      if (st.locked && screen === "vault") {
        dropPendingUi();
        items = [];
        selectedItemId = null;
        detailItemId = null;
        workspace = "list";
        screen = "unlock";
        showToast("密码库已在别处锁定，请重新解锁");
      } else if (wasOffline || (!st.initialized && screen !== "setup") || (!st.locked && screen === "unlock")) {
        await bootstrap();
      }
    } catch (e: unknown) {
      if (e instanceof AgentOfflineError && screen !== "offline") {
        dropPendingUi();
        agentOnline = false;
        screen = "offline";
      }
    }
  }

  $effect(() => {
    const timer = setInterval(() => void syncAgentState(), 3000);
    const onFocus = () => void syncAgentState();
    window.addEventListener("focus", onFocus);
    return () => {
      clearInterval(timer);
      window.removeEventListener("focus", onFocus);
    };
  });

  $effect(() => {
    void bootstrap();
  });

  // 快速搜索小窗里选了“打开条目”。主窗口可能一直藏着，先核对锁定状态再跳
  onDestroy(
    bridge.onOpenItem(async (id) => {
      if (screen !== "vault") await syncAgentState();
      if (screen === "vault" && !helloModalOpen && !confirmState && !anyShareModalOpen) openItemDetail(id);
    })
  );

  // 全局快捷键：Ctrl+K 搜索、Ctrl+N 新建、Ctrl+L 锁定
  function handleGlobalKeydown(e: KeyboardEvent) {
    // 确认框或共享弹窗打开时背景不响应快捷键；Esc 按栈顶顺序关闭
    if (helloModalOpen || confirmState || anyShareModalOpen) {
      if (e.key === "Escape" && !e.defaultPrevented) {
        e.preventDefault();
        if (confirmState) closeConfirm(false);
        else if (helloModalOpen) resolveHelloModal(false);
        else {
          shareModalGroupId = null;
          memberModalGroupId = null;
          joinModalOpen = false;
        }
      } else if (e.ctrlKey || e.metaKey || e.altKey) {
        e.preventDefault();
      }
      return;
    }
    if (!(e.ctrlKey || e.metaKey)) return;
    const key = e.key.toLowerCase();
    if (key === "b" && screen === "vault") {
      e.preventDefault();
      compact = toggleCollapsed("sidebar", compact);
    } else if (key === "k" && screen === "vault") {
      e.preventDefault();
      // 有未保存内容时只把焦点给搜索框，不离开编辑页
      if (!hasUnsavedDetail()) workspace = "list";
      queueMicrotask(() => searchInputEl?.focus());
    } else if (key === "n" && screen === "vault") {
      e.preventDefault();
      openCreateItem("login");
    } else if (key === "l" && screen === "vault") {
      e.preventDefault();
      requestLock();
    }
  }

  async function handleStartAgent() {
    agentStarting = true;
    offlineError = "";
    try {
      await bridge.startAgent();
      await bootstrap();
      showToast("后台代理 pw agent 已启动并建立本机连接");
    } catch (e: unknown) {
      offlineError = e instanceof Error ? e.message : String(e);
    } finally {
      agentStarting = false;
    }
  }

  async function handleUnlock(password: string): Promise<string | null> {
    try {
      const res = await bridge.request({ type: "unlock", password });
      if (res.type === "ok") {
        await bootstrap();
        showToast("主密码校验通过 · 密码库已解锁");
        return null;
      }
      if (res.type === "error") return res.message;
      return "解锁未通过";
    } catch (e: unknown) {
      return e instanceof Error ? e.message : String(e);
    }
  }

  // 手动锁定（按钮、Ctrl+L）：有未保存内容先确认“放弃并立即锁定”。外部锁定和掉线不走这里，立即清理。
  function requestLock() {
    if (!hasUnsavedDetail()) {
      void handleLockVault();
      return;
    }
    void askConfirm({
      title: "放弃未保存的内容并锁定？",
      message: `${discardMessage("锁定")}锁定后需要重新输入主密码。`,
      cancelLabel: "继续编辑",
      confirmLabel: "放弃并立即锁定",
      danger: true
    }).then((ok) => {
      if (ok && screen === "vault") void handleLockVault();
    });
  }

  async function handleLockVault() {
    // 锁定前先把还在等确认的高敏感请求按拒绝处理
    if (helloModalOpen) resolveHelloModal(false);
    const res = await bridge.request({ type: "lock" });
    if (res.type === "ok") {
      if (status) status = { ...status, locked: true };
      dropPendingUi();
      screen = "unlock";
      showToast("密码库已锁定，内存主密钥已擦除");
    }
  }

  async function handleInitSubmit(params: {
    password: string;
    mode: Mode;
    serverUrl: string;
    setupCode: string;
    deviceName: string;
  }): Promise<InitResult | null> {
    const res = await bridge.request({
      type: "init",
      password: params.password,
      device_name: params.deviceName || undefined,
      server:
        params.mode === "sync"
          ? { server_url: params.serverUrl, setup_code: params.setupCode }
          : undefined
    });
    if (res.type === "initialized") {
      return res;
    }
    if (res.type === "error") throw new Error(res.message);
    return null;
  }

  async function handleJoinSubmit(params: {
    serverUrl: string;
    secretKey: string;
    password: string;
    deviceName: string;
  }): Promise<JoinState | null> {
    const res = await bridge.request({
      type: "join",
      server_url: params.serverUrl,
      secret_key: params.secretKey,
      password: params.password,
      device_name: params.deviceName || undefined
    });
    if (res.type === "join_state") return res;
    if (res.type === "error") throw new Error(res.message);
    return null;
  }

  async function handlePollJoin(): Promise<JoinState | null> {
    const res = await bridge.request({ type: "join_status" });
    if (res.type === "join_state") return res;
    if (res.type === "error") throw new Error(res.message);
    return null;
  }

  function triggerPrintEmergencyKit(kit: {
    accountId: string;
    secretKey: string;
    mode: Mode;
    serverUrl?: string | null;
  }) {
    printKit = kit;
    showToast("已准备离线应急卡打印页面，可在系统打印对话框中另存为 PDF");
    setTimeout(() => {
      try {
        window.print();
      } catch {
        // 无头环境忽略 print 异常
      } finally {
        // window.print() 在打印框关闭后才返回；之后不再保留额外密钥
        printKit = null;
      }
    }, 60);
  }

  // 程序内确认框（放弃未保存内容、切换模板、锁定等）。不用 window.confirm：
  // Tauri 的 WebView 里它可能不弹框直接返回 true，内容会被静默丢掉。
  // 同一时间只有一个确认框；有确认框时迟到的模拟 Hello 确认排队，等它关了再出（两框互斥）。
  interface ConfirmOptions {
    title: string;
    message: string;
    confirmLabel: string;
    cancelLabel?: string;
    danger?: boolean;
  }
  let confirmState = $state<ConfirmOptions | null>(null);
  let confirmResolver: ((ok: boolean) => void) | null = null;
  let confirmClosedWaiters: (() => void)[] = [];

  function askConfirm(opts: ConfirmOptions): Promise<boolean> {
    if (confirmResolver) closeConfirm(false);
    confirmState = opts;
    return new Promise<boolean>((resolve) => {
      confirmResolver = resolve;
    });
  }

  function closeConfirm(ok: boolean) {
    const resolve = confirmResolver;
    confirmResolver = null;
    confirmState = null;
    resolve?.(ok);
    const waiters = confirmClosedWaiters;
    confirmClosedWaiters = [];
    // 等这一轮界面更新（包括确认后的跳转）完成再放出排队的 Hello 确认
    setTimeout(() => waiters.forEach((w) => w()), 0);
  }

  function hasUnsavedDetail() {
    return workspace === "detail" && draftDirty;
  }

  function discardMessage(what: string) {
    return detailItemId === null
      ? `新建条目里填的内容还没保存，${what}会丢掉这些内容。`
      : `正在编辑的修改还没保存，${what}会丢掉这些修改。`;
  }

  // 离开有未保存内容的详情页前先确认；确认放弃才执行，取消则原地不动
  function guardLeave(action: () => void | Promise<void>, what = "离开当前页面") {
    if (!hasUnsavedDetail()) {
      void action();
      return;
    }
    void askConfirm({
      title: "放弃未保存的内容？",
      message: discardMessage(what),
      cancelLabel: "继续编辑",
      confirmLabel: "放弃并离开",
      danger: true
    }).then((ok) => {
      if (!ok || screen !== "vault") return;
      draftDirty = false;
      void action();
    });
  }

  // 锁定 / 掉线时：取消待执行的导航、关掉确认框、清掉未保存标记，解锁页可以直接操作
  function dropPendingUi() {
    if (confirmResolver || confirmState) closeConfirm(false);
    if (helloModalOpen) resolveHelloModal(false);
    shareModalGroupId = null;
    memberModalGroupId = null;
    joinModalOpen = false;
    checkupCount = null;
    ownedShares = {};
    activeJoins = [];
    draftDirty = false;
  }

  // 保存成功：只有保存的还是当前这份草稿 / 当前条目时才切到已保存的条目；
  // 切换是立即的，之后的列表刷新不再改当前详情（避免旧刷新把用户带回上一个条目、冲掉新草稿）
  function handleItemSaved(savedId: string, origin: { itemId: string | null; draftKey: number }) {
    const stillHere =
      screen === "vault" &&
      workspace === "detail" &&
      detailItemId === origin.itemId &&
      (origin.itemId !== null || draftKey === origin.draftKey);
    if (stillHere) {
      draftDirty = false;
      selectedItemId = savedId;
      detailItemId = savedId;
    }
    void refreshVaultData().catch((e: unknown) =>
      showToast(`已保存，但刷新列表失败：${e instanceof Error ? e.message : String(e)}`)
    );
  }

  function goWorkspace(next: VaultWorkspace) {
    if (next === workspace) return;
    guardLeave(() => {
      workspace = next;
    });
  }

  /** 回上一级：从体检点进来的详情回体检页，其余回列表 */
  const goBack = () => goWorkspace(workspace === "detail" ? detailBack : "list");

  function openSettingsSection(section: SettingsSection) {
    guardLeave(() => {
      requestedSettingsSection = section;
      workspace = "settings";
    }, "查看更新");
  }

  function openItemDetail(id: string) {
    if (workspace === "detail" && detailItemId === id) return;
    guardLeave(() => {
      detailBack = workspace === "checkup" ? "checkup" : "list";
      selectedItemId = id;
      detailItemId = id;
      workspace = "detail";
    }, "打开别的条目");
  }

  function openCreateItem(tplId = "login") {
    if (update.editingBlocked) {
      showToast(UPDATE_EDIT_BLOCKED_MSG);
      return;
    }
    if (!vaultDataReady) return;
    // 已经在新建同一类条目：直接沿用当前草稿，不清空
    if (workspace === "detail" && detailItemId === null && tplId === newItemTemplateId && draftDirty) return;
    guardLeave(() => {
      newItemTemplateId = tplId;
      draftKey += 1;
      detailBack = "list";
      detailItemId = null;
      workspace = "detail";
    }, "新建条目");
  }

  function secretField(item: ItemSummary) {
    return item.fields.find((f) => f.kind === "password" || f.kind === "ssh_private_key");
  }

  async function copyField(item: ItemSummary, field = secretField(item)) {
    if (!field) return;
    try {
      const secs = await bridge.copySecret({
        source: "field",
        item_id: item.id,
        field_id: field.id
      });
      showToast(`已复制「${item.title}」${field.label}（不进系统剪贴板历史）`, secs);
    } catch (e: unknown) {
      showToast(e instanceof Error ? e.message : String(e));
    }
  }

  const selectedItem = $derived(items.find((i) => i.id === selectedItemId) ?? null);
  const totalActiveItems = $derived(groups.reduce((sum, g) => sum + g.item_count, 0));
  const currentGroupHeading = $derived(
    activeGroupId === "all"
      ? "全部条目"
      : (groups.find((g) => g.id === activeGroupId)?.name ?? "当前分组")
  );
  const selectedItemRef = $derived.by(() => {
    if (!selectedItem) return "";
    const f = secretField(selectedItem) ?? selectedItem.fields[0];
    if (!f) return `pw://${selectedItem.group_name}/${selectedItem.title}`;
    return buildPwReference(selectedItem.group_name, selectedItem.title, f.label, {
      groupId: selectedItem.group_id,
      itemId: selectedItem.id,
      fieldId: f.id
    });
  });

  const ADMIN_TITLES: Record<AdminTab | "checkup", string> = {
    checkup: "密码体检",
    trash: "回收站",
    groups: "分组管理",
    templates: "模板管理",
    devices: "设备",
    logs: "访问日志",
    settings: "设置"
  };

  const currentTemplateName = $derived(
    activeTemplateFilter === "all" ? null : templateDisplayName(activeTemplateFilter, templates)
  );
  const username = $derived(selectedItem?.fields.find((f) =>
    /^(用户名|账号|帐号|邮箱|username|user|login|email)$/i.test(f.label) || f.kind === "email"
  ));

  async function copyReference() {
    if (!selectedItemRef) return;
    try {
      await bridge.copyPlain(selectedItemRef);
      showToast("已复制 pw:// 引用供 .pw.toml 使用");
    } catch (e: unknown) {
      showToast(e instanceof Error ? e.message : String(e));
    }
  }

  async function trashItem(item: ItemSummary) {
    const ok = await askConfirm({
      title: "移入回收站？",
      message: `「${item.title}」将在回收站保留 30 天，期间可连同历史版本和附件恢复。`,
      confirmLabel: "移入回收站",
      danger: true
    });
    if (!ok || screen !== "vault") return;
    try {
      const res = await bridge.request({ type: "trash_item", item_id: item.id });
      if (res.type === "item_saved") {
        showToast("已移入回收站");
        await refreshVaultData();
      } else if (res.type === "error" || res.type === "denied") {
        showToast(res.message);
      }
    } catch (e: unknown) {
      showToast(e instanceof Error ? e.message : String(e));
    }
  }

  function showList(groupId: string, templateId: string = activeTemplateFilter) {
    guardLeave(async () => {
      workspace = "list";
      activeGroupId = groupId;
      activeTemplateFilter = templateId;
      await refreshVaultData();
    }, "切换到列表");
  }

  async function refreshStatus() {
    const st = await bridge.request({ type: "status" });
    if (st.type === "status") status = st;
  }

  // 顶部和设置页两个“立即备份”入口共用同一份反馈：备份大小以 agent 返回为准
  async function handleBackupNowQuick() {
    try {
      const res = await bridge.request({ type: "backup_now" });
      if (res.type === "backup_done") {
        await Promise.all([refreshStatus(), refreshLogCount()]);
        adminRefreshKey += 1;
        showToast(`已完成本地加密备份 (${formatBytes(res.bytes)})`);
      } else if (res.type === "error" || res.type === "denied") {
        showToast(res.message);
      }
    } catch (e: unknown) {
      showToast(e instanceof Error ? e.message : String(e));
    }
  }

  async function refreshLogCount() {
    const res = await bridge.request({ type: "log", limit: LOG_LIMIT });
    if (res.type === "log") logCount = res.entries.length;
  }

  async function handleTopRefresh() {
    try {
      await Promise.all([refreshVaultData(), refreshStatus()]);
    } catch (e: unknown) {
      showToast(`刷新失败：${e instanceof Error ? e.message : String(e)}`);
      return;
    }
    // 管理页（日志、设备、备份列表…）各自缓存了数据，一起重读；新建/编辑中的草稿不受影响
    if (workspace !== "list" && workspace !== "detail") adminRefreshKey += 1;
    showToast("已刷新");
  }

  // 只清筛选、不切页面：在新建 / 编辑页点也不会丢掉正在填的内容
  async function clearFilters() {
    activeGroupId = "all";
    activeTemplateFilter = "all";
    try {
      await refreshVaultData();
    } catch (e: unknown) {
      showToast(e instanceof Error ? e.message : String(e));
    }
  }

  const hasFilter = $derived(activeGroupId !== "all" || activeTemplateFilter !== "all");
  const filterLabel = $derived(
    [activeGroupId !== "all" ? currentGroupHeading : null, currentTemplateName].filter(Boolean).join(" · ")
  );
  const searchPlaceholder = $derived(
    hasFilter
      ? `在当前筛选范围内搜索（${filterLabel}）`
      : "搜索密码库（Ctrl+K）"
  );

  function isNarrowWindow() {
    return window.matchMedia?.(NARROW_QUERY).matches ?? window.innerWidth <= 1080;
  }

  function showMenu(row: HTMLElement, id: string, x: number, y: number) {
    selectedItemId = id;
    void itemMenu?.show(row, x, y);
  }

  function showGroupMenu(btn: HTMLElement, gid: string, x: number, y: number) {
    contextGroupId = gid;
    void groupMenu?.show(btn, x, y);
  }

  function accessForGroupId(gid: string) {
    const g = groups.find((x) => x.id === gid);
    return groupAccess(g, ownedShares[gid], sharedStatusesByGroup[gid]);
  }

  const activeGroup = $derived(activeGroupId === "all" ? undefined : groups.find((g) => g.id === activeGroupId));
  const activeGroupAccess = $derived(activeGroup ? accessForGroupId(activeGroup.id) : null);
  const activeGroupOwnedShare = $derived(activeGroup ? ownedShares[activeGroup.id] : undefined);
  const activeGroupSharedStatus = $derived(activeGroup ? sharedStatusesByGroup[activeGroup.id] : undefined);

  function rowKeydown(e: KeyboardEvent, index: number) {
    const row = e.currentTarget as HTMLElement;
    const id = sortedItems[index].id;
    if (menuKey(e.key, e.shiftKey) === "open") {
      e.preventDefault();
      const rect = row.getBoundingClientRect();
      showMenu(row, id, rect.left + 20, rect.bottom);
    } else if (e.target !== row) {
      return;
    } else if (e.key === "Enter") {
      e.preventDefault();
      openItemDetail(id);
    } else {
      const next = rowIndex(e.key, index, sortedItems.length);
      if (next === undefined) return;
      e.preventDefault();
      selectedItemId = sortedItems[next].id;
      row.parentElement?.querySelectorAll<HTMLElement>("[data-item-title]")[next]?.focus();
    }
  }
</script>

{#snippet itemActions(item: ItemSummary | null)}
  <button class="pw-icon-btn" title="复制密钥" aria-label="复制密钥" disabled={!item || !secretField(item)}
    onclick={() => item && copyField(item)}><Icon name="copy" /></button>
  <button class="pw-icon-btn" title="复制 pw:// 引用" aria-label="复制 pw:// 引用" disabled={!item}
    onclick={copyReference}><Icon name="link" tone="current" /></button>
  <button class="pw-icon-btn" title="打开详情" aria-label="打开详情" disabled={!item}
    onclick={() => item && openItemDetail(item.id)}><Icon name="details" /></button>
{/snippet}

{#snippet info(icon: string, label: string, value: string, style = "")}
  <dt><Icon name={icon} size={14} tone="current" />{label}</dt>
  <dd class={style}>{value}</dd>
{/snippet}


<svelte:window onkeydown={handleGlobalKeydown} />

<div class="pw-app-stage">
  <main class="pw-window-shell pw-window-shell--app pw-no-print" class:has-notice={versionNotice !== null} inert={helloModalOpen || confirmState !== null || anyShareModalOpen} aria-label="1e9-PassWord 桌面客户端主窗口">
    <!-- 顶部工具栏：左 程序标识 | 中 搜索整个密码库 | 右 新建 / 备份 / 锁定 -->
    <header class="pw-topbar" data-tauri-drag-region="deep">
      <div class="pw-topbar-left">
        <div class="pw-brand">
          <Icon name="logo" size={18} />
          <span>1e9-PassWord</span>
        </div>
        {#if screen === "vault"}
          <span class="pw-topbar-sep"></span>
          <button
            type="button"
            class="pw-icon-btn"
            title="返回列表"
            aria-label="返回列表"
            disabled={workspace === "list"}
            onclick={goBack}
          >
            <Icon name="arrow_left" size={15} />
          </button>
          <button
            type="button"
            class="pw-icon-btn"
            title="刷新"
            aria-label="刷新"
            onclick={handleTopRefresh}
          >
            <Icon name="refresh" />
          </button>
          <button type="button" class="pw-icon-btn" title="切换侧栏 (Ctrl+B)" aria-label="切换侧栏" aria-expanded={!compact}
            onclick={() => (compact = toggleCollapsed("sidebar", compact))}>
            <Icon name="sidebar" />
          </button>
        {/if}
      </div>

      {#if screen === "vault"}
        <label class="pw-topsearch" title={searchPlaceholder}>
          <Icon name="search" size={14} />
          <input
            bind:this={searchInputEl}
            data-testid="vault-search-input"
            type="search"
            bind:value={searchQuery}
            oninput={() => {
              // 编辑中输入搜索词不离开编辑页，只更新后台的列表
              if (!hasUnsavedDetail()) workspace = "list";
              void refreshVaultData();
            }}
            placeholder={searchPlaceholder}
            aria-label="搜索密码库"
          />
          {#if hasFilter}
            <button
              type="button"
              class="pw-chip pw-chip--accent pw-chip--btn"
              data-testid="clear-filter-btn"
              title="清空分组和类型筛选，搜索整个密码库"
              onclick={(e) => {
                e.preventDefault();
                void clearFilters();
              }}
            >
              <span class="pw-chip-text">{filterLabel}</span>
              <Icon name="close" size={10} />
            </button>
          {/if}
          <span class="pw-kbd pw-topsearch-kbd">Ctrl+K</span>
        </label>
      {:else}
        <div></div>
      {/if}

      <div class="pw-topbar-right">
        {#if screen === "vault"}
          <button
            type="button"
            class="pw-btn pw-btn--outline pw-btn--sm"
            data-testid="top-join-share-btn"
            title="粘贴邀请链接加入共享分组，或查看进行中的申请"
            onclick={() => (joinModalOpen = true)}
          >
            <Icon name="share" size={13} />
            加入共享
            {#if activeJoins.length > 0}
              <span class="pw-badge pw-badge--primary" style="padding:0 4px;line-height:1.3">{activeJoins.length}</span>
            {/if}
          </button>
          <button
            type="button"
            class="pw-btn pw-btn--primary pw-btn--sm"
            data-testid="new-item-btn"
            title={update.editingBlocked ? UPDATE_EDIT_BLOCKED_MSG : vaultDataReady ? "快捷键 Ctrl+N" : "正在读取分组和模板…"}
            disabled={!vaultDataReady || update.editingBlocked}
            onclick={() => openCreateItem("login")}
          >
            <Icon name="plus" size={13} />
            新建条目
          </button>
          <button
            type="button"
            class="pw-icon-btn"
            title="立即备份 (pw backup now)"
            aria-label="立即备份"
            data-testid="top-backup-btn"
            onclick={handleBackupNowQuick}
          >
            <Icon name="backup" tone="current" />
          </button>
          <button
            type="button"
            class="pw-icon-btn"
            aria-label="锁定 (Ctrl+L)"
            title="锁定 (Ctrl+L)"
            onclick={requestLock}
          >
            <Icon name="lock" />
          </button>
        {/if}
        {#if nativeWindow}
          <WindowControls window={nativeWindow} />
        {/if}
      </div>
    </header>

    {#if versionNotice}
      <div class="pw-banner pw-banner--amber pw-version-notice" role="alert" data-testid="agent-version-mismatch">
        {versionNotice}
      </div>
    {/if}

    {#if screen !== "vault"}
      <section class="pw-main pw-entry" aria-label="密码库">
        {#if screen === "offline"}
          <AgentOfflineView
            {pipePath}
            starting={agentStarting}
            errorMessage={offlineError}
            onStart={handleStartAgent}
            onRetry={bootstrap}
          />
        {:else if screen === "setup"}
          <div class="pw-main-scroll">
            <SetupWizardView
              onInitSubmit={handleInitSubmit}
              onJoinSubmit={handleJoinSubmit}
              onPollJoin={handlePollJoin}
              onCopySecretText={async (txt, label) => {
                try {
                  const secs = await bridge.copySecretText(txt);
                  showToast(`已复制${label}（不进系统剪贴板历史，${secs}s 后清空）`, secs);
                } catch (e: unknown) {
                  showToast(e instanceof Error ? e.message : String(e));
                }
              }}
              onPrintEmergencyKit={triggerPrintEmergencyKit}
              onFinishIntoVault={async () => {
                await bootstrap();
                showToast("密码库初始化就绪 · 本地自动加密备份已开启");
              }}
            />
          </div>
        {:else if screen === "unlock"}
          <UnlockView {status} onUnlock={handleUnlock} />
        {/if}
        <StatusBar
          {status}
          {agentOnline}
          pipeHint={pipePath}
          updateVersion={update.availableVersion}
        />
      </section>
    {:else}
      <div class="pw-body" class:is-compact={compact}>
        <!-- 左侧栏：全部条目 / 常用类型 / 分组 / 回收站·设备·日志·设置 -->
        <nav class="pw-sidebar" aria-label="密码库导航">
          <button
            type="button"
            title="全部条目"
            class="pw-side-home {workspace === 'list' && activeGroupId === 'all' && activeTemplateFilter === 'all' ? 'is-active' : ''}"
            onclick={() => showList("all", "all")}
          >
            <Icon name="all" size={15} />
            <span class="pw-tree-label">全部条目</span>
            <span class="pw-tree-count">{totalActiveItems}</span>
          </button>

          <div class="pw-side-scroll">
            <div class="pw-side-sep"></div>
            <button class="pw-side-title" aria-expanded={!typesClosed} onclick={() => (typesClosed = toggleCollapsed("templates", typesClosed))}>
              <Icon name={typesClosed ? "chevron_right" : "chevron_down"} size={14} />
              <Icon name="template" tone="current" />常用类型
            </button>
            {#if !typesClosed || compact}
              <div class="pw-fav-grid" role="group" aria-label="按模板筛选">
                {#each templates as t (t.id)}
                  <button
                    type="button"
                    aria-pressed={activeTemplateFilter === t.id}
                    class="pw-fav-tile {workspace === 'list' && activeTemplateFilter === t.id ? 'is-active' : ''}"
                    title={t.name}
                    onclick={() => showList(activeGroupId, activeTemplateFilter === t.id ? "all" : t.id)}
                  >
                    <Icon template={t.id} size={22} />
                    <span>{t.name}</span>
                  </button>
                {/each}
              </div>
            {/if}
            <div class="pw-side-sep"></div>
            <div class="pw-side-heading">
              <button class="pw-side-title" aria-expanded={!groupsClosed} onclick={() => (groupsClosed = toggleCollapsed("groups", groupsClosed))}>
                <Icon name={groupsClosed ? "chevron_right" : "chevron_down"} size={14} />
                <Icon name="group" tone="current" />分组
              </button>
              <button
                type="button"
                class="pw-icon-btn pw-icon-btn--xs"
                title="管理分组"
                aria-label="管理分组"
                onclick={() => goWorkspace("groups")}
              >
                <Icon name="plus" size={13} />
              </button>
            </div>
            {#if !groupsClosed || compact}
              {#each groups as g (g.id)}
                {@const gOwned = ownedShares[g.id]}
                {@const gStatus = sharedStatusesByGroup[g.id]}
                {@const gAcc = groupAccess(g, gOwned, gStatus)}
                {@const pendingCnt = gOwned?.pending.length ?? 0}
                <button
                  type="button"
                  data-testid="sidebar-group-{g.id}"
                  class="pw-tree-item {g.shared_from ? 'pw-tree-item--shared' : ''} {workspace === 'list' && activeGroupId === g.id ? 'is-active' : ''}"
                  title={g.shared_from
                    ? `${g.name} · 共享自 ${g.shared_from.owner_name}（${shareRoleLabel(g.shared_from.role)}${gAcc.isRotating ? " · 换钥匙冻结中" : ""}${gStatus?.error ? " · 同步出错" : ""}${gStatus?.local_only ? " · 仅存本机" : ""}）`
                    : gAcc.isOwnedShared
                      ? `${g.name}（已共享${gAcc.isRotating ? " · 换钥匙冻结中" : ""}${pendingCnt > 0 ? ` · ${pendingCnt} 条待批准` : ""}，右键打开共享管理）`
                      : g.default_sensitivity === "high"
                        ? `${g.name}（默认高敏感，右键打开共享）`
                        : `${g.name}（右键打开共享）`}
                  onclick={() => showList(g.id)}
                  oncontextmenu={(e) => {
                    e.preventDefault();
                    showGroupMenu(e.currentTarget, g.id, e.clientX, e.clientY);
                  }}
                  onkeydown={(e) => {
                    if (menuKey(e.key, e.shiftKey) === "open") {
                      e.preventDefault();
                      const rect = e.currentTarget.getBoundingClientRect();
                      showGroupMenu(e.currentTarget, g.id, rect.right - 8, rect.bottom);
                    }
                  }}
                >
                  <Icon
                    name={g.shared_from ? "folder_shared" : g.default_sensitivity === "high" ? "folder_high" : "folder"}
                    size={15}
                  />
                  {#if g.shared_from}
                    <span class="pw-tree-main">
                      <span class="pw-tree-label">{g.name}</span>
                      <span class="pw-tree-sub" data-testid="sidebar-shared-from-{g.id}">共享自 {g.shared_from.owner_name}</span>
                    </span>
                  {:else}
                    <span class="pw-tree-label">{g.name}</span>
                  {/if}
                  <span class="pw-tree-meta">
                    {#if gAcc.isOwnedShared}
                      <span title="已共享出去"><Icon name="share" size={12} /></span>
                    {/if}
                    {#if gStatus?.error}
                      <span class="pw-badge pw-badge--danger" style="padding:0 4px;line-height:1.4" data-testid="sidebar-error-badge-{g.id}">出错</span>
                    {:else if gAcc.isRotating}
                      <span class="pw-badge pw-badge--amber" style="padding:0 4px;line-height:1.4" data-testid="sidebar-rotating-badge-{g.id}">冻结</span>
                    {:else if g.shared_from?.role === "read"}
                      <span class="pw-badge pw-badge--neutral" style="padding:0 4px;line-height:1.4" data-testid="sidebar-ro-badge-{g.id}">只读</span>
                    {:else if g.shared_from?.role === "edit"}
                      <span class="pw-badge pw-badge--primary" style="padding:0 4px;line-height:1.4" data-testid="sidebar-edit-badge-{g.id}">可编</span>
                    {:else if pendingCnt > 0}
                      <span class="pw-badge pw-badge--amber" style="padding:0 4px;line-height:1.4" data-testid="sidebar-pending-badge-{g.id}">待批{pendingCnt}</span>
                    {:else if g.default_sensitivity === "high"}
                      <span class="pw-badge pw-badge--amber" style="padding:0 4px;line-height:1.4">高敏</span>
                    {/if}
                    <span class="pw-tree-count">{g.item_count}</span>
                  </span>
                </button>
              {/each}
            {/if}
          </div>
          <div class="pw-side-footer">
            <div class="pw-side-sep"></div>
            <button title="密码体检" type="button" class="pw-tree-item {workspace === 'checkup' ? 'is-active' : ''}" data-testid="nav-checkup" onclick={() => goWorkspace("checkup")}>
              <Icon name="shield" size={15} />
              <span class="pw-tree-label">密码体检</span>
              {#if checkupCount}<span class="pw-tree-count" title="上次体检发现的问题">{checkupCount}</span>{/if}
            </button>
            <button title="回收站" type="button" class="pw-tree-item {workspace === 'trash' ? 'is-active' : ''}" onclick={() => goWorkspace("trash")}>
              <Icon name="trash" size={15} />
              <span class="pw-tree-label">回收站</span>
              <span class="pw-tree-count">{trashedCount}</span>
            </button>
            <button title="模板" type="button" class="pw-tree-item {workspace === 'templates' ? 'is-active' : ''}" onclick={() => goWorkspace("templates")}>
              <Icon name="template" size={15} />
              <span class="pw-tree-label">模板</span>
              <span class="pw-tree-count">{templates.length}</span>
            </button>
            <button title="设备" type="button" class="pw-tree-item {workspace === 'devices' ? 'is-active' : ''}" onclick={() => goWorkspace("devices")}>
              <Icon name="device" size={15} />
              <span class="pw-tree-label">设备</span>
            </button>
            <button title="日志" type="button" class="pw-tree-item {workspace === 'logs' ? 'is-active' : ''}" onclick={() => goWorkspace("logs")}>
              <Icon name="log" size={15} />
              <span class="pw-tree-label">日志</span>
              <span class="pw-tree-count" data-testid="nav-log-count" title={`最近 ${LOG_LIMIT} 条之内的记录数`}>{logCount >= LOG_LIMIT ? `${LOG_LIMIT}+` : logCount}</span>
            </button>
            <button title="设置" type="button" class="pw-tree-item {workspace === 'settings' ? 'is-active' : ''}" data-testid="nav-settings" onclick={() => goWorkspace("settings")}>
              <Icon name="settings" size={15} />
              <span class="pw-tree-label">设置</span>
            </button>
          </div>
        </nav>

        <!-- 主区域：面包屑 + 内容 -->
        <section class="pw-main" aria-label="主区域">
          <div class="pw-context">
            <div class="pw-breadcrumb">
              <button
                type="button"
                class="pw-icon-btn"
                title="上一级"
                aria-label="上一级"
                onclick={() => {
                  if (workspace !== "list") goBack();
                  else void showList("all", "all");
                }}
              >
                <Icon name="arrow_up" size={14} />
              </button>
              <div class="pw-crumb-path">
                <span class="pw-crumb-sep"><Icon name="chevron_right" size={12} /></span>
                {#if workspace === "detail" && detailBack === "checkup"}
                  <button type="button" class="pw-crumb" onclick={goBack}>{ADMIN_TITLES.checkup}</button>
                  <span class="pw-crumb-sep"><Icon name="chevron_right" size={12} /></span>
                  <span class="pw-crumb is-current">
                    {items.find((i) => i.id === detailItemId)?.title ?? "条目详情"}
                  </span>
                {:else if workspace === "list" || workspace === "detail"}
                  <button
                    type="button"
                    class="pw-crumb {workspace === 'list' && activeGroupId === 'all' && !currentTemplateName ? 'is-current' : ''}"
                    onclick={() => showList("all", "all")}
                  >
                    全部条目
                  </button>
                  {#if activeGroupId !== "all"}
                    <span class="pw-crumb-sep"><Icon name="chevron_right" size={12} /></span>
                    <button
                      type="button"
                      class="pw-crumb {workspace === 'list' && !currentTemplateName ? 'is-current' : ''}"
                      onclick={() => showList(activeGroupId, "all")}
                    >
                      <Icon name="folder" size={13} />
                      {currentGroupHeading}
                    </button>
                  {/if}
                  {#if currentTemplateName && workspace === "list"}
                    <span class="pw-crumb-sep"><Icon name="chevron_right" size={12} /></span>
                    <span class="pw-crumb is-current">
                      <Icon template={activeTemplateFilter} size={13} />
                      {currentTemplateName}
                    </span>
                  {/if}
                  {#if workspace === "detail"}
                    <span class="pw-crumb-sep"><Icon name="chevron_right" size={12} /></span>
                    <span class="pw-crumb is-current">
                      {detailItemId ? (items.find((i) => i.id === detailItemId)?.title ?? "条目详情") : "新建条目"}
                    </span>
                  {/if}
                {:else}
                  <span class="pw-crumb is-current">{ADMIN_TITLES[workspace]}</span>
                {/if}
              </div>
            </div>
            {#if workspace === "list"}
              <div class="pw-breadcrumb-tools">
                {#if searchQuery.trim()}
                  <span class="pw-chip pw-chip--clip" title={searchQuery.trim()} data-testid="search-chip">
                    <span class="pw-chip-text">搜索：{searchQuery.trim()}</span>
                  </span>
                {/if}
                {@render itemActions(selectedItem)}
                <span class="pw-topbar-sep"></span>
                <div class="pw-segmented" role="group" aria-label="视图">
                  {#each ["list", "grid"] as view}
                    {@const label = view === "list" ? "列表视图" : "卡片视图"}
                    <button class="pw-segmented-btn" class:is-active={view === listView} data-testid={"view-" + view + "-btn"}
                      title={label} aria-label={label} aria-pressed={view === listView}
                      onclick={() => (listView = view === "list" ? "list" : "grid")}>
                      <Icon name={view + "_view"} />
                    </button>
                  {/each}
                </div>
                <button class="pw-icon-btn pw-inspector-toggle" title="切换检视栏" aria-label="切换检视栏"
                  aria-pressed={inspect} onclick={() => (inspect = !inspect)}><Icon name="inspector" /></button>
              </div>
            {/if}
          </div>

          {#if workspace === "detail"}
            <div class="pw-main-scroll">
              <DetailEditView
                {bridge}
                itemId={detailItemId}
                initialGroupId={activeGroupId === "all" ? null : activeGroupId}
                initialTemplateId={newItemTemplateId}
                {draftKey}
                editingBlocked={update.editingBlocked}
                bind:dirty={draftDirty}
                {groups}
                {ownedShares}
                sharedStatuses={sharedStatusesByGroup}
                {templates}
                onBack={() => goWorkspace(detailBack)}
                {askConfirm}
                onSaved={handleItemSaved}
                onTrashed={async () => {
                  workspace = detailBack;
                  await refreshVaultData();
                }}
                onToast={showToast}
              />
            </div>
          {:else if workspace === "list"}
            {#if activeGroup && activeGroupAccess && (activeGroupAccess.isIncoming || activeGroupAccess.isOwnedShared)}
              <div
                class="pw-banner {activeGroupSharedStatus?.error ? 'pw-banner--danger' : activeGroupAccess.isRotating || (activeGroupSharedStatus?.local_only && status?.mode === 'sync') ? 'pw-banner--amber' : 'pw-banner--neutral'} pw-group-banner"
                data-testid="active-group-share-banner"
              >
                <div style="display:flex;flex-direction:column;gap:2px;min-width:0;flex:1">
                  <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap">
                    <Icon name={activeGroup.shared_from ? "folder_shared" : "share"} size={14} />
                    {#if activeGroup.shared_from}
                      <strong>共享自 {activeGroup.shared_from.owner_name}</strong>
                      <span class="pw-badge {activeGroup.shared_from.role === 'edit' ? 'pw-badge--primary' : 'pw-badge--neutral'}">
                        {shareRoleLabel(activeGroup.shared_from.role)}
                      </span>
                    {:else}
                      <strong>已共享分组（{activeGroupOwnedShare?.members.filter((m) => m.status === "active").length ?? 0} 位成员）</strong>
                      {#if (activeGroupOwnedShare?.pending.length ?? 0) > 0}
                        <span class="pw-badge pw-badge--amber">{activeGroupOwnedShare!.pending.length} 条待批准申请</span>
                      {/if}
                    {/if}
                    {#if activeGroupAccess.isRotating}
                      <span class="pw-badge pw-badge--amber">换钥匙冻结中</span>
                    {/if}
                    {#if activeGroupSharedStatus?.error}
                      <span class="pw-badge pw-badge--danger">同步出错：{translateErrorMessage(activeGroupSharedStatus.error, "")}</span>
                    {/if}
                  </div>
                  {#if activeGroupSharedStatus?.local_only && status?.mode === "sync"}
                    <div style="font-size:var(--pw-text-xs)">{LOCAL_ONLY_UPGRADE_HINT}</div>
                  {/if}
                </div>
                {#if activeGroup.shared_from}
                  <button
                    type="button"
                    class="pw-btn pw-btn--outline pw-btn--sm"
                    data-testid="banner-member-share-btn"
                    onclick={() => (memberModalGroupId = activeGroup!.id)}
                  >
                    共享详情 / 退出
                  </button>
                {:else}
                  <button
                    type="button"
                    class="pw-btn pw-btn--outline pw-btn--sm"
                    data-testid="banner-owner-share-btn"
                    onclick={() => (shareModalGroupId = activeGroup!.id)}
                  >
                    管理共享…
                  </button>
                {/if}
              </div>
            {/if}
            <div class="pw-list-layout" class:with-inspector={inspect}>
              <div class="pw-main-scroll pw-items">
                {#if items.length === 0}
                  <div class="pw-empty">
                    <Icon name="folder" tone="current" size={32} />
                    <div>没有匹配当前筛选条件的条目。</div>
                    <button
                      class="pw-btn pw-btn--outline"
                      disabled={!vaultDataReady || update.editingBlocked}
                      title={update.editingBlocked ? UPDATE_EDIT_BLOCKED_MSG : undefined}
                      onclick={() => openCreateItem("login")}
                    >
                      <Icon name="plus" /> 新建条目 <span class="pw-kbd">Ctrl+N</span>
                    </button>
                  </div>
                {:else}
                  {#if listView === "list"}
                    <div class="pw-list-header" role="row">
                      {#each columns as [column, label]}
                        {@const active = sort.column === column}
                        <div role="columnheader" aria-sort={active ? sort.descending ? "descending" : "ascending" : undefined}>
                          <button onclick={() => (sort = toggleSort(sort, column))} aria-label={label}>
                            {label}
                            {#if active}<span aria-hidden="true">{sort.descending ? "↓" : "↑"}</span>{/if}
                          </button>
                        </div>
                      {/each}
                    </div>
                  {/if}
                  <div class={listView === "list" ? "pw-item-rows" : "pw-item-grid"}>
                    {#each sortedItems as item, i (item.id)}
                      {@const high = item.sensitivity === "high"}
                      {@const selected = selectedItemId === item.id}
                      <div
                        role="button"
                        aria-pressed={selected}
                        aria-haspopup="menu"
                        tabindex={selected ? 0 : -1}
                        data-testid="vault-item-row"
                        data-item-title={item.title}
                        class={listView === "list" ? "pw-list-row" : "pw-item-card"}
                        class:is-high={high}
                        class:is-selected={selected}
                        onclick={() => {
                          selectedItemId = item.id;
                          if (isNarrowWindow()) openItemDetail(item.id);
                        }}
                        ondblclick={() => openItemDetail(item.id)}
                        onkeydown={(e) => rowKeydown(e, i)}
                        oncontextmenu={(e) => {
                          e.preventDefault();
                          showMenu(e.currentTarget, item.id, e.clientX, e.clientY);
                        }}
                      >
                        {#snippet badges()}
                          {@const itemAcc = accessForGroupId(item.group_id)}
                          {#if itemAcc.isReadOnly}<span class="pw-badge pw-badge--neutral" data-testid="item-readonly-badge"><Icon name="lock" size={10} tone="current" />只读</span>{/if}
                          {#if itemAcc.isRotating}<span class="pw-badge pw-badge--amber">冻结</span>{/if}
                          {#if high}<span class="pw-badge pw-badge--amber">高敏感</span>{/if}
                          {#if item.ai_readable}<span class="pw-badge pw-badge--ai">AI 可读</span>{/if}
                          {#if item.has_totp}<span class="pw-badge pw-badge--primary" data-testid="item-2fa-badge">2FA</span>{/if}
                        {/snippet}
                        {#if listView === "list"}
                          <div class="pw-row-name">
                            <Icon template={item.template} highSensitive={high} />
                            <span class="pw-item-title" title={item.title}>{item.title}</span>
                            {@render badges()}
                          </div>
                          <span title={item.group_name}>{item.group_name}</span>
                          <span>{templateDisplayName(item.template, templates)}</span>
                          <span class="pw-tabular">{formatTimeShort(item.updated_at)}</span>
                        {:else}
                          <div class="pw-item-card-head">
                            <div class="pw-tpl-icon" class:pw-tpl-icon--amber={high}>
                              <Icon template={item.template} size={20} highSensitive={high} />
                            </div>
                            <div style="min-width:0">
                              <div class="pw-item-title" title={item.title}>{item.title}</div>
                              <div class="pw-item-sub">{item.group_name}{item.urls[0] ? ` · ${item.urls[0]}` : ""}</div>
                            </div>
                          </div>
                          <div class="pw-item-badges">
                            {@render badges()}
                            <span class="pw-badge pw-badge--neutral">{templateDisplayName(item.template, templates)}</span>
                            {#each item.tags.slice(0, 2) as tag}
                              <span class="pw-badge pw-badge--neutral pw-badge--clip" title={`#${tag}`} data-testid="item-tag-badge">#{tag}</span>
                            {/each}
                          </div>
                        {/if}
                        <div class="pw-item-actions">
                          {#if listView === "grid" && secretField(item)}
                            <button class="pw-btn pw-btn--subtle" tabindex={selected ? 0 : -1} onclick={(e) => {
                              e.stopPropagation();
                              void copyField(item);
                            }}>
                              <Icon name="copy" size={14} /> 复制密钥
                            </button>
                          {/if}
                          <button class="pw-btn pw-btn--subtle" tabindex={selected ? 0 : -1} data-testid="open-detail-btn" aria-label="详情" title="打开详情"
                            onclick={(e) => {
                              e.stopPropagation();
                              openItemDetail(item.id);
                            }}>
                            {#if listView === "grid"}详情{:else}<Icon name="details" size={14} />{/if}
                          </button>
                        </div>
                      </div>
                    {/each}
                  </div>
                  {#if selectedItem}
                    {@const target = selectedItem}
                    {@const targetAcc = accessForGroupId(target.group_id)}
                    <ItemMenu bind:this={itemMenu}
                      copySecret={secretField(target) ? () => copyField(target) : undefined}
                      copyUsername={username ? () => copyField(target, username) : undefined}
                      copyRef={copyReference} details={() => openItemDetail(target.id)} trash={() => trashItem(target)}
                      trashDisabled={!targetAcc.canEditItems} trashReason={targetAcc.readOnlyReason ?? undefined} />
                  {/if}
                {/if}
              </div>
              {#if inspect}
                <aside class="pw-inspector" aria-label="选中条目快速检视">
                  {#if selectedItem}
                    {@const item = selectedItem}
                    <div class="pw-inspector-art">
                      <Icon template={item.template} size={48} highSensitive={item.sensitivity === "high"} />
                    </div>
                    <h2>{item.title}</h2>
                    <div class="pw-inspector-actions">{@render itemActions(item)}</div>
                    <h3>信息</h3>
                    <dl>
                      {@render info("template", "类型", templateDisplayName(item.template, templates))}
                      {@render info("folder", "分组", item.group_name)}
                      {@render info("shield", "敏感度", item.sensitivity === "high" ? "高敏感 · 每次本机确认" : "普通", item.sensitivity === "high" ? "pw-sensitive" : "")}
                      {@render info("ai", "AI 可读", item.ai_readable ? "开启" : "关闭", item.ai_readable ? "pw-readable" : "")}
                      {@render info("list_view", "包含字段", item.fields.map((f) => f.label).join(" · ") || "无字段")}
                      {@render info("globe", "网址", item.urls[0] ?? "无")}
                      {@render info("link", "引用", selectedItemRef, "pw-mono pw-reference")}
                      {@render info("history", "最近修改", formatTimeShort(item.updated_at), "pw-tabular")}
                      {@render info("edit", "版本", "v" + item.version)}
                    </dl>
                  {:else}
                    <div class="pw-empty"><Icon name="search" size={32} />选择条目以查看信息</div>
                  {/if}
                </aside>
              {/if}
            </div>
          {:else if workspace === "checkup"}
            <div class="pw-main-scroll">
              <CheckupView
                {bridge}
                refreshKey={adminRefreshKey}
                onOpenItem={openItemDetail}
                onCount={(n) => (checkupCount = n)}
              />
            </div>
          {:else}
            <div class="pw-main-scroll">
              <ManagementPanel
                tab={workspace}
                refreshKey={adminRefreshKey}
                onBackupNow={handleBackupNowQuick}
                {channel}
                {update}
                hasUnsavedChanges={draftDirty}
                {requestedSettingsSection}
                onSettingsSectionHandled={() => (requestedSettingsSection = null)}
                onLogCount={(n) => (logCount = n)}
                {bridge}
                {status}
                {groups}
                {ownedShares}
                sharedStatuses={sharedStatusesByGroup}
                {templates}
                {templatesUserFile}
                onOpenShareGroup={(gid) => (shareModalGroupId = gid)}
                onOpenMemberShare={(gid) => (memberModalGroupId = gid)}
                onOpenJoinShare={() => (joinModalOpen = true)}
                onRefreshGlobal={async () => {
                  const st = await bridge.request({ type: "status" });
                  if (st.type === "status") status = st;
                  await refreshVaultData();
                }}
                onCreateWithTemplate={(tplId) => openCreateItem(tplId)}
                onSwitchTab={(t) => goWorkspace(t)}
                onOpenItem={(id) => openItemDetail(id)}
                {askConfirm}
                onPrintEmergencyKit={(kit) =>
                  triggerPrintEmergencyKit({
                    accountId: kit.account_id,
                    secretKey: kit.secret_key,
                    mode: kit.mode,
                    serverUrl: kit.server_url
                  })}
                onToast={showToast}
              />
            </div>
          {/if}
          <StatusBar
            {status}
            {agentOnline}
            pipeHint={pipePath}
            count={workspace === "list" ? items.length : undefined}
            selected={!!selectedItem}
            updateVersion={update.availableVersion}
            onOpenUpdate={() => openSettingsSection("about")}
          />
        </section>
      </div>
    {/if}
  </main>

  <!-- 专供系统打印另存为 PDF 的应急卡排版页（只在打印期间存在） -->
  {#if printKit}
    <EmergencyKitPrintSheet
      accountId={printKit.accountId}
      secretKey={printKit.secretKey}
      mode={printKit.mode}
      serverUrl={printKit.serverUrl}
    />
  {/if}

  <Toast message={toastMessage} visible={toastVisible} countdownSecs={toastCountdown} />

  <GroupMenu
    bind:this={groupMenu}
    isIncoming={Boolean(contextGroup?.shared_from)}
    onShare={() => { if (contextGroup) shareModalGroupId = contextGroup.id; }}
    onManageGroup={() => goWorkspace("groups")}
    onMemberInfo={() => { if (contextGroup) memberModalGroupId = contextGroup.id; }}
  />

  <ShareGroupModal
    open={shareModalGroupId !== null}
    inert={helloModalOpen || confirmState !== null}
    group={shareModalGroup}
    {status}
    {bridge}
    {askConfirm}
    onClose={() => (shareModalGroupId = null)}
    onRefreshGlobal={async () => {
      await Promise.all([refreshStatus(), refreshVaultData()]);
    }}
    onGoSyncSettings={() => openSettingsSection("sync")}
    onGoDevices={() => goWorkspace("devices")}
    onRequestRelock={() => requestLock()}
    onOpenItem={(id) => openItemDetail(id)}
    onToast={showToast}
  />

  <ShareJoinModal
    open={joinModalOpen}
    inert={helloModalOpen || confirmState !== null}
    {status}
    {bridge}
    onClose={() => (joinModalOpen = false)}
    onRefreshGlobal={async () => {
      await Promise.all([refreshStatus(), refreshVaultData()]);
    }}
    onJoinsChanged={(joins) => (activeJoins = joins)}
    onToast={showToast}
  />

  <ShareMemberModal
    open={memberModalGroupId !== null}
    inert={helloModalOpen || confirmState !== null}
    group={memberModalGroup}
    sharedStatus={memberModalGroup ? sharedStatusesByGroup[memberModalGroup.id] : undefined}
    {status}
    {bridge}
    {askConfirm}
    onClose={() => (memberModalGroupId = null)}
    onLeft={async () => {
      if (memberModalGroupId && activeGroupId === memberModalGroupId) activeGroupId = "all";
      await Promise.all([refreshStatus(), refreshVaultData()]);
    }}
    onToast={showToast}
  />

  <HelloConfirmModal
    open={helloModalOpen}
    actionReason={helloReason}
    channelInfo={helloChannel}
    onConfirm={() => resolveHelloModal(true)}
    onCancel={() => resolveHelloModal(false)}
  />

  <ConfirmModal
    open={confirmState !== null}
    title={confirmState?.title ?? ""}
    message={confirmState?.message ?? ""}
    cancelLabel={confirmState?.cancelLabel ?? "取消"}
    confirmLabel={confirmState?.confirmLabel ?? "确定"}
    danger={confirmState?.danger ?? false}
    onConfirm={() => closeConfirm(true)}
    onCancel={() => closeConfirm(false)}
  />
</div>

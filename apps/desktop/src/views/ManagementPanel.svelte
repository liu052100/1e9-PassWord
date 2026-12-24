<script lang="ts">
  import { untrack } from "svelte";
  import AppearanceCard from "../components/AppearanceCard.svelte";
  import SettingsAboutSection from "../components/SettingsAboutSection.svelte";
  import SettingsAiSection from "../components/SettingsAiSection.svelte";
  import SettingsCliSection from "../components/SettingsCliSection.svelte";
  import SettingsQuickSection from "../components/SettingsQuickSection.svelte";
  import Icon from "@1e9pw/ui-shared/components/Icon.svelte";
  import {
    fieldKindLabel,
    formatBytes,
    formatTimeShort,
    templateDisplayName,
    type BackupInfo,
        type BackupSettings,
    type Channel,
    type DeviceSummary,
    type EmergencyKitInfo,
    type GroupSummary,
    type ImportReport,
    type ItemSummary,
    type LogEntry,
    type PendingEnrollment,
    type Sensitivity,
    type SharedGroupStatus,
    type ShareGroup,
    type StatusInfo,
    type Template
  } from "@1e9pw/ui-shared";
  import type { DesktopBridge } from "../lib/transport";
  import type { ChannelState } from "../lib/channelState.svelte";
  import { groupAccess, isGroupSharedOwned, shareRoleLabel } from "../lib/sharing";
  import { UPDATE_EDIT_BLOCKED_MSG } from "../lib/update";
  import type { UpdateState } from "../lib/updateState.svelte";
  import { LOG_LIMIT } from "../lib/limits";

  export type AdminTab = "trash" | "groups" | "templates" | "devices" | "logs" | "settings";
  export type SettingsSection =
    | "appearance"
    | "quick"
    | "ai"
    | "cli"
    | "backup"
    | "migration"
    | "sync"
    | "security"
    | "about";

  interface Props {
    tab: AdminTab;
    /** 顶部刷新或快捷备份后加一：重读当前页自己的数据（不覆盖正在改的表单） */
    refreshKey?: number;
    /** 立即备份（和顶部按钮共用同一个处理和提示） */
    onBackupNow: () => Promise<void>;
    bridge: DesktopBridge;
    status: StatusInfo | null;
    groups: GroupSummary[];
    ownedShares?: Record<string, ShareGroup>;
    sharedStatuses?: Record<string, SharedGroupStatus>;
    templates: Template[];
    templatesUserFile: string | null;
    onRefreshGlobal: () => Promise<void>;
    onCreateWithTemplate: (templateId: string) => void;
    onSwitchTab: (tab: AdminTab) => void;
    onOpenItem: (itemId: string) => void;
    onOpenShareGroup?: (groupId: string) => void;
    onOpenMemberShare?: (groupId: string) => void;
    onOpenJoinShare?: () => void;
    askConfirm: (opts: {
      title: string;
      message: string;
      confirmLabel: string;
      cancelLabel?: string;
      danger?: boolean;
    }) => Promise<boolean>;
    onPrintEmergencyKit: (kit: EmergencyKitInfo) => void;
    onToast: (msg: string, countdownSecs?: number) => void;
    /** 本机接入开关状态（App 持有，跨页面保留） */
    channel: ChannelState;
    /** 自动更新状态（App 持有，跨页面保留） */
    update: UpdateState;
    /** 当前是否有未保存的编辑内容（供更新确认框额外提示） */
    hasUnsavedChanges?: boolean;
    /** 外部跳入设置页时指定分类（如点击状态行「有新版本」），消费后通知父级清空 */
    requestedSettingsSection?: SettingsSection | null;
    onSettingsSectionHandled?: () => void;
    /** 日志页读到的条数，同步给侧栏 */
    onLogCount?: (count: number) => void;
  }

  let {
    tab,
    refreshKey = 0,
    onBackupNow,
    bridge,
    status,
    groups,
    ownedShares = {},
    sharedStatuses = {},
    templates,
    templatesUserFile,
    onRefreshGlobal,
    onCreateWithTemplate,
    onSwitchTab,
    onOpenItem,
    onOpenShareGroup,
    onOpenMemberShare,
    onOpenJoinShare,
    askConfirm,
    onPrintEmergencyKit,
    onToast,
    channel,
    update,
    hasUnsavedChanges = false,
    requestedSettingsSection = null,
    onSettingsSectionHandled,
    onLogCount
  }: Props = $props();

  const SETTINGS_SECTION_KEY = "pw.settings.section";
  const SETTINGS_SECTIONS: { id: SettingsSection; label: string; icon: string }[] = [
    { id: "appearance", label: "外观", icon: "grid_view" },
    { id: "quick", label: "快速搜索", icon: "search" },
    { id: "ai", label: "AI 接入", icon: "ai" },
    { id: "cli", label: "命令行", icon: "ssh_key" },
    { id: "backup", label: "备份与恢复", icon: "backup" },
    { id: "migration", label: "迁移", icon: "import" },
    { id: "sync", label: "运行模式与同步", icon: "sync" },
    { id: "security", label: "安全维护", icon: "shield" },
    { id: "about", label: "关于与更新", icon: "info" }
  ];

  function loadSavedSettingsSection(): SettingsSection {
    try {
      const raw = localStorage.getItem(SETTINGS_SECTION_KEY);
      if (raw && SETTINGS_SECTIONS.some((s) => s.id === raw)) return raw as SettingsSection;
    } catch {
      // ignore storage errors
    }
    return "appearance";
  }

  let settingsSection = $state<SettingsSection>(loadSavedSettingsSection());
  $effect(() => {
    const req = requestedSettingsSection;
    if (req) {
      selectSettingsSection(req);
      onSettingsSectionHandled?.();
    }
  });
  let narrowSettings = $state(
    typeof window !== "undefined" && typeof window.matchMedia === "function"
      ? window.matchMedia("(max-width: 960px)").matches
      : false
  );

  $effect(() => {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") return;
    const mq = window.matchMedia("(max-width: 960px)");
    narrowSettings = mq.matches;
    const onChange = (e: MediaQueryListEvent) => (narrowSettings = e.matches);
    mq.addEventListener("change", onChange);
    return () => mq.removeEventListener("change", onChange);
  });

  function selectSettingsSection(id: SettingsSection) {
    settingsSection = id;
    try {
      localStorage.setItem(SETTINGS_SECTION_KEY, id);
    } catch {
      // ignore storage errors
    }
  }

  function handleSettingsNavKeydown(e: KeyboardEvent, idx: number) {
    let next = -1;
    if (e.key === "ArrowDown" || e.key === "ArrowRight") next = (idx + 1) % SETTINGS_SECTIONS.length;
    else if (e.key === "ArrowUp" || e.key === "ArrowLeft") next = (idx - 1 + SETTINGS_SECTIONS.length) % SETTINGS_SECTIONS.length;
    else if (e.key === "Home") next = 0;
    else if (e.key === "End") next = SETTINGS_SECTIONS.length - 1;
    if (next < 0) return;
    e.preventDefault();
    selectSettingsSection(SETTINGS_SECTIONS[next]!.id);
    const parent = (e.currentTarget as HTMLElement).parentElement;
    parent?.querySelectorAll<HTMLElement>('[role="tab"]')[next]?.focus();
  }

  function openMcpLogs() {
    logChannelFilter = "mcp";
    onSwitchTab("logs");
  }

  // 1. 回收站状态
  let trashedItems = $state<ItemSummary[]>([]);
  let confirmingPurgeId = $state<string | null>(null);

  // 2. 分组管理状态
  let newGroupName = $state("");
  let newGroupIcon = $state("◇");
  let newGroupSens = $state<Sensitivity>("normal");
  let editingGroupId = $state<string | null>(null);
  let editGroupName = $state("");
  let editGroupIcon = $state("");
  let editGroupSens = $state<Sensitivity>("normal");

  // 3. 设备管理状态
  let deviceList = $state<DeviceSummary[]>([]);
  let pendingList = $state<PendingEnrollment[]>([]);
  let pairingInputs = $state<Record<string, string>>({});
  let directPairingCode = $state("");

  // 4. 访问日志状态
  let logs = $state<LogEntry[]>([]);
  let logChannelFilter = $state<"all" | Channel>("all");

  // 5. 设置：导入 / 备份 / 同步 / 改密码 / 应急卡
  let importPath = $state("");
  let importReport = $state<ImportReport | null>(null);
    let backupSettings = $state<BackupSettings | null>(null);
  let backups = $state<BackupInfo[]>([]);
  const exportDefaultName = "1e9pw-manual-export.1e9pw";
  let restorePath = $state("");
  let connectServerUrl = $state("");
  let connectSetupCode = $state("");
  let curMasterPw = $state("");
  let nextMasterPw = $state("");
  let nextMasterPw2 = $state("");

  async function loadTabData(active: AdminTab, keepForm = false) {
    try {
      if (active === "trash") {
        const res = await bridge.request({ type: "list", trashed: true });
        if (res.type === "items") trashedItems = res.items;
      } else if (active === "devices") {
        const res = await bridge.request({ type: "devices" });
        if (res.type === "devices") {
          deviceList = res.devices;
          pendingList = res.pending;
        }
      } else if (active === "logs") {
        const res = await bridge.request({ type: "log", limit: LOG_LIMIT });
        if (res.type === "log") {
          logs = res.entries;
          onLogCount?.(res.entries.length);
        }
            } else if (active === "settings") {
        await channel.refresh();
        const res = await bridge.request({ type: "backup_list" });
        if (res.type === "backups") {
          // 外部刷新时只更新备份列表和上次备份时间，不覆盖用户正在改的目录和份数
          backupSettings =
            keepForm && backupSettings
              ? { ...backupSettings, last_backup_at: res.settings.last_backup_at }
              : { ...res.settings };
          backups = res.backups;
        }
      }
    } catch (e: unknown) {
      onToast(e instanceof Error ? e.message : String(e));
    }
  }

  $effect(() => {
    const active = tab;
    untrack(() => void loadTabData(active));
  });

  let seenRefreshKey = untrack(() => refreshKey);
  $effect(() => {
    const key = refreshKey;
    if (key === seenRefreshKey) return;
    seenRefreshKey = key;
    untrack(() => void loadTabData(tab, true));
  });

  const filteredLogs = $derived(
    logChannelFilter === "all" ? logs : logs.filter((l) => l.channel === logChannelFilter)
  );

  // --- 回收站操作 ---
  async function handleRestoreTrashed(id: string) {
    const res = await bridge.request({ type: "restore_item", item_id: id });
    if (res.type === "item_saved") {
      onToast("条目已从回收站恢复");
      await loadTabData("trash");
      await onRefreshGlobal();
    } else if (res.type === "error" || res.type === "denied") {
      onToast(res.message);
    }
  }

  async function handlePurgeTrashed(id: string) {
    const res = await bridge.request({ type: "purge_item", item_id: id });
    if (res.type === "ok") {
      confirmingPurgeId = null;
      onToast("已从回收站彻底删除（包含全部历史版本）");
      await loadTabData("trash");
      await onRefreshGlobal();
    } else if (res.type === "error" || res.type === "denied") {
      onToast(res.message);
    }
  }

  function blockEditing() {
    if (!update.editingBlocked) return false;
    onToast(UPDATE_EDIT_BLOCKED_MSG);
    return true;
  }

  // --- 分组操作 ---
  async function handleCreateGroup() {
    if (blockEditing()) return;
    if (!newGroupName.trim()) {
      onToast("请输入新分组名称");
      return;
    }
    const res = await bridge.request({
      type: "create_group",
      name: newGroupName.trim(),
      icon: newGroupIcon.trim() || "◇",
      default_sensitivity: newGroupSens
    });
    if (res.type === "group_saved") {
      newGroupName = "";
      onToast("分组已创建（已派生独立分组密钥 GK）");
      await onRefreshGlobal();
    } else if (res.type === "error" || res.type === "denied") {
      onToast(res.message);
    }
  }

  function startEditGroup(g: GroupSummary) {
    if (blockEditing()) return;
    editingGroupId = g.id;
    editGroupName = g.name;
    editGroupIcon = g.icon || "◇";
    editGroupSens = g.default_sensitivity;
  }

  async function handleSaveGroup(groupId: string) {
    if (blockEditing()) return;
    const res = await bridge.request({
      type: "update_group",
      group_id: groupId,
      name: editGroupName.trim(),
      icon: editGroupIcon.trim() || "◇",
      default_sensitivity: editGroupSens
    });
    if (res.type === "group_saved") {
      editingGroupId = null;
      onToast("分组配置已更新");
      await onRefreshGlobal();
    } else if (res.type === "error" || res.type === "denied") {
      onToast(res.message);
    }
  }

  // --- 设备批准与作废 ---
  async function handleApproveDevice(enrollmentId?: string) {
    if (blockEditing()) return;
    const code = enrollmentId ? (pairingInputs[enrollmentId] ?? "") : directPairingCode;
    if (!/^\d{6}$/.test(code.trim())) {
      onToast("请输入新设备上显示的 6 位数字配对码");
      return;
    }
    const res = await bridge.request({
      type: "approve_device",
      pairing_code: code.trim(),
      enrollment_id: enrollmentId
    });
    if (res.type === "ok") {
      directPairingCode = "";
      onToast("已批准新设备加入同步");
      await loadTabData("devices");
    } else if (res.type === "error" || res.type === "denied") {
      onToast(res.message);
    }
  }

  async function handleRevokeDevice(dev: DeviceSummary) {
    const res = await bridge.request({ type: "revoke_device", device_id: dev.id });
    if (res.type === "ok") {
      onToast(`已作废设备「${dev.name}」的访问令牌`);
      await loadTabData("devices");
    } else if (res.type === "error" || res.type === "denied") {
      onToast(res.message);
    }
  }

  // --- 导入 / 备份 / 同步 / 改主密码 / 应急卡 ---
  async function handlePick1pux() {
    if (blockEditing()) return;
    const picked = await bridge.pickOpenFile("选择 1Password 导出的 .1pux 文件", ["1pux"]);
    if (picked && !blockEditing()) importPath = picked;
  }

  async function handleRunImport() {
    if (blockEditing()) return;
    if (!importPath.trim()) {
      onToast("请先选择或填写 .1pux 文件路径");
      return;
    }
    const res = await bridge.request({ type: "import_1pux", path: importPath.trim() });
    if (res.type === "import_report") {
      importReport = res;
      onToast("已完成 .1pux 导入，请务必删除未加密的导出原文件");
      await onRefreshGlobal();
    } else if (res.type === "error" || res.type === "denied") {
      onToast(res.message);
    }
  }

  async function handleBackupNow() {
    await onBackupNow();
  }

  // 本机接入开关：状态放在 App 的 ChannelState 里（跨页面保留，写入中两个开关都禁用，
  // 旧查询不能覆盖新值）。这里只负责把结果说清楚：写入结果和之后的界面刷新分开处理。
  async function handleToggleChannel(which: "cli" | "mcp", box: HTMLInputElement) {
    const on = box.checked;
    // 先把开关放回最后确认的值，等 agent 确认后再按返回值更新
    box.checked = channel.settings ? channel.settings[which] : !on;
    const name = which === "cli" ? "命令行" : "MCP";
    const result = await channel.toggle(which, on);
    const done = on
      ? `${name}已打开${which === "mcp" ? "；已开着的 AI 会话需要重连 MCP（Claude Code 里用 /mcp）" : ""}`
      : `${name}已关闭${which === "mcp" ? "，正在运行的 pw mcp 会随之退出" : ""}`;
    switch (result.kind) {
      case "busy":
        return;
      case "applied":
        onToast(done);
        break;
      case "rechecked":
        onToast(`${done}（回包中断，已按重新查询的结果确认）`);
        break;
      case "rejected":
        onToast(result.message);
        return;
      case "not_applied":
        onToast(`${name}开关未生效：${result.reason}`);
        return;
      case "unknown":
        onToast(`${name}开关状态未知：${result.reason}`);
        return;
    }
    // 写入已经生效；之后刷新其他状态失败只是界面没更新，不能说开关没生效
    try {
      await onRefreshGlobal();
    } catch {
      // 状态栏等下次定时核对时会更新
    }
  }

  async function handleSaveBackupConfig() {
    if (blockEditing()) return;
    if (!backupSettings) return;
    const res = await bridge.request({
      type: "backup_config",
      enabled: backupSettings.enabled,
      dir: backupSettings.dir,
      keep: Number(backupSettings.keep) || 30
    });
    if (res.type === "backup_settings") {
      backupSettings = { ...res };
      onToast("本地自动备份配置已保存");
    } else if (res.type === "error" || res.type === "denied") {
      onToast(res.message);
    }
  }

  async function handleExportEncrypted() {
    // 取消保存框 = 取消导出（以前会退回成相对文件名，由 agent 写进它自己的工作目录）
    const target = await bridge.pickSaveFile("导出加密备份 (.1e9pw)", exportDefaultName);
    if (!target || !target.trim()) return;
    const res = await bridge.request({ type: "export", path: target.trim() });
    if (res.type === "exported") {
      onToast(`已导出 ${res.records} 条加密记录至 ${res.path}`);
    } else if (res.type === "error" || res.type === "denied") {
      onToast(res.message);
    }
  }

  async function handleRestoreBackup() {
    if (blockEditing()) return;
    if (!restorePath.trim()) {
      const picked = await bridge.pickOpenFile("选择 .1e9pw 加密备份文件", ["1e9pw"]);
      if (blockEditing()) return;
      if (picked) restorePath = picked;
    }
    if (!restorePath.trim()) {
      onToast("请填写要恢复的 .1e9pw 备份文件路径");
      return;
    }
    const res = await bridge.request({ type: "backup_restore", path: restorePath.trim() });
    if (res.type === "restored") {
      onToast(`备份验证 MAC 通过，已恢复 ${res.records} 条记录`);
      await onRefreshGlobal();
    } else if (res.type === "error" || res.type === "denied") {
      onToast(res.message);
    }
  }

  async function handleConnectServer() {
    if (blockEditing()) return;
    if (!connectServerUrl.trim() || !connectSetupCode.trim()) {
      onToast("请输入同步服务器地址与一次性初始化码");
      return;
    }
    const res = await bridge.request({
      type: "server_connect",
      server_url: connectServerUrl.trim(),
      setup_code: connectSetupCode.trim()
    });
    if (res.type === "status") {
      onToast("已上传本机全部密文并切换为服务器同步模式");
      await onRefreshGlobal();
    } else if (res.type === "error" || res.type === "denied") {
      onToast(res.message);
    }
  }

  async function handleDisconnectServer() {
    const res = await bridge.request({ type: "server_disconnect" });
    if (res.type === "status") {
      onToast("已作废远端令牌并切换回纯本地模式（本机完整数据已保留）");
      await onRefreshGlobal();
    } else if (res.type === "error" || res.type === "denied") {
      onToast(res.message);
    }
  }

  async function handleSyncNow() {
    const res = await bridge.request({ type: "sync" });
    if (res.type === "synced") {
      onToast(`同步完成（拉取 ${res.pulled} 项 · 推送 ${res.pushed} 项）`);
      await onRefreshGlobal();
    } else if (res.type === "error" || res.type === "denied") {
      onToast(res.message);
    }
  }

  async function handleChangeMasterPassword() {
    if (blockEditing()) return;
    if (!curMasterPw || !nextMasterPw) {
      onToast("请输入当前主密码与新主密码");
      return;
    }
    if (nextMasterPw !== nextMasterPw2) {
      onToast("两次输入的新主密码不一致");
      return;
    }
    if (nextMasterPw.trim().length < 8) {
      onToast("新主密码长度建议不少于 8 个字符");
      return;
    }
    const res = await bridge.request({
      type: "change_password",
      current_password: curMasterPw,
      new_password: nextMasterPw
    });
    if (res.type === "ok") {
      curMasterPw = "";
      nextMasterPw = "";
      nextMasterPw2 = "";
      onToast("主密码已更新（已重新派生 AUK 并升级钥匙包版本）");
    } else if (res.type === "error" || res.type === "denied") {
      onToast(res.message);
    }
  }

  async function handleShowAndPrintKit() {
    const res = await bridge.request({ type: "emergency_kit" });
    if (res.type === "emergency_kit") {
      onPrintEmergencyKit(res);
    } else if (res.type === "denied" || res.type === "error") {
      onToast(res.message);
    }
  }
</script>

<section class="pw-no-print pw-management">
  {#if tab === "trash"}
    <div>
      <h1 class="pw-section-title">
        <Icon name="trash" size={24} />
        <span>回收站</span>
        <span class="pw-badge pw-badge--amber">保留 30 天自动彻底清除</span>
      </h1>
      <p style="margin:0;font-size:var(--pw-text-sm);color:var(--pw-ink-2)">
        删除的条目在 30 天内保留全部历史版本与加密附件，可随时无损恢复；彻底删除后编号永久封存防重放。
      </p>
    </div>

    {#if trashedItems.length === 0}
      <div class="pw-empty">
        <Icon name="trash" tone="current" size={32} />
        回收站当前为空。
        <button class="pw-btn pw-btn--outline" onclick={() => loadTabData("trash")}>刷新</button>
      </div>
    {:else}
      <h2 class="pw-card-title">已删除条目 · {trashedItems.length}</h2>
      <div class="pw-card pw-card-list">
        {#each trashedItems as item (item.id)}
          {@const itemGroup = groups.find((g) => g.id === item.group_id)}
          {@const itemAcc = groupAccess(itemGroup, ownedShares[item.group_id], sharedStatuses[item.group_id])}
          <div class="pw-card" style="padding:8px 12px;display:flex;justify-content:space-between;align-items:center;gap:12px;flex-wrap:wrap">
            <div>
              <div style="font-weight:600;font-size:var(--pw-text-base);display:flex;align-items:center;gap:7px">
                <Icon template={item.template} /> <span>{item.title}</span>
                <span class="pw-badge pw-badge--neutral">{item.group_name}</span>
                <span class="pw-badge pw-badge--neutral">{templateDisplayName(item.template, templates)}</span>
              </div>
              <div class="pw-tabular" style="font-size:var(--pw-text-sm);color:var(--pw-ink-2)">
                移入时间：{formatTimeShort(item.updated_at)} · 当前版本 v{item.version}
              </div>
            </div>
            <div style="display:flex;gap:8px">
              <button
                type="button"
                class="pw-btn pw-btn--primary pw-btn--sm"
                disabled={!itemAcc.canEditItems}
                title={itemAcc.readOnlyReason ?? undefined}
                onclick={() => handleRestoreTrashed(item.id)}
              >
                恢复条目
              </button>
              {#if confirmingPurgeId === item.id}
                <button
                  type="button"
                  class="pw-btn pw-btn--danger pw-btn--sm"
                  onclick={() => handlePurgeTrashed(item.id)}
                >
                  确认永久销毁
                </button>
                <button
                  type="button"
                  class="pw-btn pw-btn--glass pw-btn--sm"
                  onclick={() => (confirmingPurgeId = null)}
                >
                  取消
                </button>
              {:else}
                <button
                  type="button"
                  class="pw-btn pw-btn--danger-outline pw-btn--sm"
                  disabled={itemAcc.isIncoming}
                  title={itemAcc.isIncoming ? "只有分组主人能彻底删除共享分组里的条目" : undefined}
                  onclick={() => (confirmingPurgeId = item.id)}
                >
                  彻底删除
                </button>
              {/if}
            </div>
          </div>
        {/each}
      </div>
    {/if}

  {:else if tab === "groups"}
    <div style="display:flex;justify-content:space-between;align-items:flex-end;gap:12px;flex-wrap:wrap">
      <div>
        <h1 class="pw-section-title">
          <Icon name="group" size={24} />
          <span>分组管理</span>
          <span class="pw-badge pw-badge--primary">独立分组密钥 (GroupKey)</span>
        </h1>
        <p style="margin:0;font-size:var(--pw-text-sm);color:var(--pw-ink-2)">
          每个分组拥有独立 256 位对称密钥（GK）。「公司」等核心分组建议将默认敏感度设为高敏感。
        </p>
      </div>
      {#if onOpenJoinShare}
        <button type="button" class="pw-btn pw-btn--outline pw-btn--sm" onclick={onOpenJoinShare}>
          <Icon name="share" size={14} /> 加入共享分组
        </button>
      {/if}
    </div>

    <h2 class="pw-card-title">新建分组</h2>
    <div class="pw-card" style="padding:10px 12px;display:flex;gap:10px;align-items:flex-end;flex-wrap:wrap">
      <div style="width:84px">
        <label for="new-grp-icon" style="font-size:var(--pw-text-xs);font-weight:600;color:var(--pw-ink-3)">图标</label>
        <div class="pw-input-group" style="margin-top:4px">
          <input id="new-grp-icon" type="text" class="pw-input" disabled={update.editingBlocked} bind:value={newGroupIcon} />
        </div>
      </div>
      <div style="flex:1;min-width:180px">
        <label for="new-grp-name" style="font-size:var(--pw-text-xs);font-weight:600;color:var(--pw-ink-3)">新分组名称</label>
        <div class="pw-input-group" style="margin-top:4px">
          <input id="new-grp-name" type="text" class="pw-input" disabled={update.editingBlocked} bind:value={newGroupName} placeholder="例如：家庭 / 财务 / 项目-alpha" />
        </div>
      </div>
      <div>
        <label for="new-grp-sens" style="font-size:var(--pw-text-xs);font-weight:600;color:var(--pw-ink-3);display:block;margin-bottom:4px">默认敏感度</label>
        <select id="new-grp-sens" class="pw-select" disabled={update.editingBlocked} bind:value={newGroupSens}>
          <option value="normal">普通（免弹框）</option>
          <option value="high">高敏感（每次确认）</option>
        </select>
      </div>
      <button type="button" class="pw-btn pw-btn--primary" disabled={update.editingBlocked} onclick={handleCreateGroup}><Icon name="plus" /> 新建分组</button>
    </div>

    <h2 class="pw-card-title">已有分组 · {groups.length}</h2>
    <div class="pw-card pw-card-list">
      {#each groups as g (g.id)}
        <div class="pw-card {g.default_sensitivity === 'high' ? 'pw-card--high' : ''}" style="padding:8px 12px;display:flex;justify-content:space-between;align-items:center;gap:12px;flex-wrap:wrap">
          {#if editingGroupId === g.id}
            <div style="display:flex;gap:8px;align-items:center;flex:1;flex-wrap:wrap">
              <div class="pw-input-group" style="width:70px">
                <input type="text" class="pw-input" disabled={update.editingBlocked} bind:value={editGroupIcon} aria-label="分组图标" />
              </div>
              <div class="pw-input-group" style="flex:1;min-width:150px">
                <input type="text" class="pw-input" disabled={update.editingBlocked} bind:value={editGroupName} aria-label="分组名称" />
              </div>
              <select class="pw-select" disabled={update.editingBlocked} bind:value={editGroupSens} aria-label="默认敏感度">
                <option value="normal">默认普通</option>
                <option value="high">默认高敏感</option>
              </select>
            </div>
            <div style="display:flex;gap:6px">
              <button type="button" class="pw-btn pw-btn--primary pw-btn--sm" disabled={update.editingBlocked} onclick={() => handleSaveGroup(g.id)}>保存</button>
              <button type="button" class="pw-btn pw-btn--glass pw-btn--sm" onclick={() => (editingGroupId = null)}>取消</button>
            </div>
          {:else}
            {@const gOwned = ownedShares[g.id]}
            {@const gStatus = sharedStatuses[g.id]}
            {@const gSharedOut = isGroupSharedOwned(gOwned)}
            <div>
              <div style="font-weight:600;font-size:var(--pw-text-md);display:flex;align-items:center;gap:8px;flex-wrap:wrap">
                <span>{g.icon || "◇"} {g.name}</span>
                {#if g.shared_from}
                  <span class="pw-badge pw-badge--primary">
                    共享自 {g.shared_from.owner_name} · {shareRoleLabel(g.shared_from.role)}
                  </span>
                {:else if gSharedOut}
                  <span class="pw-badge pw-badge--ai">
                    已共享（{gOwned?.members.filter((m) => m.status === "active").length ?? 0} 成员）
                  </span>
                {/if}
                {#if g.shared_from?.rotating || gStatus?.rotating || gOwned?.rotation_id}
                  <span class="pw-badge pw-badge--amber">换钥匙冻结中</span>
                {/if}
                {#if gStatus?.error}
                  <span class="pw-badge pw-badge--danger">同步出错</span>
                {/if}
                {#if g.default_sensitivity === "high"}
                  <span class="pw-badge pw-badge--amber">默认高敏感</span>
                {:else}
                  <span class="pw-badge pw-badge--neutral">默认普通</span>
                {/if}
                <span class="pw-badge pw-badge--neutral pw-tabular">v{g.version}</span>
              </div>
              <div class="pw-tabular" style="font-size:var(--pw-text-sm);color:var(--pw-ink-2)">
                有效条目：{g.item_count} 项
              </div>
            </div>
            <div style="display:flex;gap:6px;align-items:center">
              {#if g.shared_from}
                <button
                  type="button"
                  class="pw-btn pw-btn--outline pw-btn--sm"
                  onclick={() => onOpenMemberShare?.(g.id)}
                >
                  <Icon name="share" size={13} /> 共享详情 / 退出
                </button>
              {:else}
                <button
                  type="button"
                  class="pw-btn pw-btn--outline pw-btn--sm"
                  onclick={() => onOpenShareGroup?.(g.id)}
                >
                  <Icon name="share" size={13} /> 共享…
                </button>
                <button type="button" class="pw-btn pw-btn--glass pw-btn--sm" disabled={update.editingBlocked} onclick={() => startEditGroup(g)}>
                  编辑分组
                </button>
              {/if}
            </div>
          {/if}
        </div>
      {/each}
    </div>

  {:else if tab === "templates"}
    <div>
      <h1 class="pw-section-title">
        <Icon name="template" size={24} />
        <span>模板管理</span>
        <span class="pw-badge pw-badge--primary">内置 6 大模板 + templates.toml 自定义扩展</span>
      </h1>
      <p style="margin:0;font-size:var(--pw-text-sm);color:var(--pw-ink-2)">
        模板定义新建条目时的初始字段骨架；任何条目在编辑时仍可自由增删自定义字段。
      </p>
    </div>

    <div class="pw-card" style="padding:8px 12px;display:flex;justify-content:space-between;align-items:center;gap:12px;flex-wrap:wrap">
      <div>
        <div style="font-size:var(--pw-text-sm);font-weight:600;color:var(--pw-ink-3)">用户自定义模板配置文件 (templates.toml)</div>
        <div class="pw-mono" style="font-size:var(--pw-text-sm)">{templatesUserFile ?? "%APPDATA%\\1e9pw\\templates.toml"}</div>
      </div>
      <button
        type="button"
        class="pw-btn pw-btn--glass pw-btn--sm"
        onclick={async () => {
          const sample = `version = 1\n\n[[template]]\nid = "wifi"\nname = "Wi-Fi"\nsensitivity = "normal"\nfields = [\n  { label = "网络名", kind = "text" },\n  { label = "密码", kind = "password" },\n]\n`;
          await bridge.copyPlain(sample);
          onToast("已复制 templates.toml 示例配置");
        }}
      >
        复制自定义模板 TOML 示例
      </button>
    </div>

    <h2 class="pw-card-title">可用模板</h2>
    <div class="pw-card pw-card-list">
      {#each templates as t (t.id)}
        <div class="pw-card pw-setting-row">
          <div>
            <div style="display:flex;justify-content:space-between;align-items:center;gap:6px">
              <strong class="pw-setting-label"><Icon template={t.id} />{t.name}</strong>
              <span class="pw-badge {t.builtin ? 'pw-badge--neutral' : 'pw-badge--ai'}">
                {t.builtin ? `内置 · ${t.id}` : `自定义 · ${t.id}`}
              </span>
            </div>
            <div style="display:flex;gap:5px;flex-wrap:wrap;margin-top:8px">
              {#each t.fields as tf}
                <span class="pw-badge pw-badge--neutral">{tf.label} ({fieldKindLabel(tf.kind)})</span>
              {/each}
            </div>
          </div>
          <button
            type="button"
            class="pw-btn pw-btn--glass pw-btn--sm"
            disabled={update.editingBlocked}
            title={update.editingBlocked ? UPDATE_EDIT_BLOCKED_MSG : undefined}
            onclick={() => onCreateWithTemplate(t.id)}
          >
            <Icon name="plus" size={14} /> 新建条目
          </button>
        </div>
      {/each}
    </div>

  {:else if tab === "devices"}
    <div>
      <h1 class="pw-section-title">
        <Icon name="device" size={24} />
        <span>设备管理</span>
        <span class="pw-badge pw-badge--primary">独立设备令牌 · 6 位配对码授权</span>
      </h1>
      <p style="margin:0;font-size:var(--pw-text-sm);color:var(--pw-ink-2)">
        每台同步设备持有独立访问令牌，可随时单独作废；新设备执行 <code class="pw-mono">pw join</code> 后在此核对 6 位配对码批准。
      </p>
    </div>

    {#if status?.mode !== "sync"}
      <div class="pw-card" style="padding:22px;display:flex;flex-direction:column;gap:10px;align-items:flex-start">
        <strong style="font-size:var(--pw-text-md)">当前处于仅本地模式</strong>
        <p style="margin:0;font-size:var(--pw-text-base);color:var(--pw-ink-2)">
          本地模式下数据仅存本机，不涉及多设备令牌与在线配对。换电脑可使用本地自动加密备份（<code class="pw-mono">.1e9pw</code>）恢复，或在设置中连接自建同步服务器。
        </p>
        <button
          type="button"
          class="pw-btn pw-btn--primary pw-btn--sm"
          onclick={() => {
            selectSettingsSection("sync");
            onSwitchTab("settings");
          }}
        >
          前往连接同步服务器 →
        </button>
      </div>
    {:else}
      {#if pendingList.length > 0}
        <div style="display:flex;flex-direction:column;gap:8px">
          <strong style="font-size:var(--pw-text-base);color:var(--pw-amber-text)">待批准的加入请求 ({pendingList.length})</strong>
          {#each pendingList as p (p.id)}
            <div class="pw-card pw-card--high" style="padding:8px 12px;display:flex;justify-content:space-between;align-items:center;gap:12px;flex-wrap:wrap">
              <div>
                <div style="font-weight:600">{p.name} <span class="pw-badge pw-badge--neutral">{p.platform}</span></div>
                <div class="pw-tabular" style="font-size:var(--pw-text-sm);color:var(--pw-ink-2)">
                  发起时间：{formatTimeShort(p.created_at)} · 过期：{formatTimeShort(p.expires_at)}
                </div>
              </div>
              <div style="display:flex;gap:8px;align-items:center">
                <div class="pw-input-group" style="width:150px">
                  <input
                    type="text"
                    class="pw-input pw-mono pw-tabular"
                    maxlength="6"
                    placeholder="6 位配对码"
                    disabled={update.editingBlocked}
                    value={pairingInputs[p.id] ?? ""}
                    oninput={(e) =>
                      (pairingInputs = {
                        ...pairingInputs,
                        [p.id]: (e.currentTarget as HTMLInputElement).value
                      })}
                  />
                </div>
                <button
                  type="button"
                  class="pw-btn pw-btn--primary pw-btn--sm"
                  disabled={update.editingBlocked}
                  onclick={() => handleApproveDevice(p.id)}
                >
                  批准加入
                </button>
              </div>
            </div>
          {/each}
        </div>
      {:else}
        <div class="pw-card" style="padding:8px 12px;display:flex;justify-content:space-between;align-items:center;gap:10px;flex-wrap:wrap">
          <span style="font-size:var(--pw-text-base);color:var(--pw-ink-2)">直接输入新设备屏幕显示的 6 位配对码批准：</span>
          <div style="display:flex;gap:8px">
            <div class="pw-input-group" style="width:150px">
              <input type="text" class="pw-input pw-mono pw-tabular" maxlength="6" disabled={update.editingBlocked} bind:value={directPairingCode} placeholder="123456" />
            </div>
            <button type="button" class="pw-btn pw-btn--primary pw-btn--sm" disabled={update.editingBlocked} onclick={() => handleApproveDevice()}>
              批准配对码
            </button>
          </div>
        </div>
      {/if}

      <div style="display:flex;flex-direction:column;gap:8px">
        <h2 class="pw-card-title">已授权设备 ({deviceList.length})</h2>
        <div class="pw-card pw-card-list">
          {#each deviceList as dev (dev.id)}
            <div class="pw-card" style="padding:8px 12px;display:flex;justify-content:space-between;align-items:center;gap:12px;flex-wrap:wrap">
              <div>
                <div style="font-weight:600;display:flex;align-items:center;gap:7px">
                  <Icon name="device" /><span>{dev.name}</span>
                  <span class="pw-badge pw-badge--neutral">{dev.platform}</span>
                  {#if dev.is_current}
                    <span class="pw-badge pw-badge--ai">当前设备</span>
                  {/if}
                </div>
                <div class="pw-tabular" style="font-size:var(--pw-text-sm);color:var(--pw-ink-2)">
                  加入：{formatTimeShort(dev.created_at)} · 最近活跃：{formatTimeShort(dev.last_seen_at)}
                </div>
              </div>
              {#if !dev.is_current}
                <button
                  type="button"
                  class="pw-btn pw-btn--danger pw-btn--sm"
                  onclick={() => handleRevokeDevice(dev)}
                >
                  作废令牌
                </button>
              {/if}
            </div>
          {/each}
        </div>
      </div>
    {/if}

  {:else if tab === "logs"}
    <div style="display:flex;justify-content:space-between;align-items:flex-end;gap:12px;flex-wrap:wrap">
      <div>
        <h1 class="pw-section-title">
          <Icon name="log" size={24} />
          <span>访问日志</span>
          <span class="pw-badge pw-badge--neutral">仅存本机 · 绝不记录密钥明文</span>
        </h1>
        <p style="margin:0;font-size:var(--pw-text-sm);color:var(--pw-ink-2)">
          由 <code class="pw-mono">pw agent</code> 通过系统调用核实对方进程 PID 与路径，记录每一次读取与修改。
        </p>
      </div>
      <div style="display:flex;gap:6px;flex-wrap:wrap">
        {#each ["all", "desktop", "browser", "cli", "mcp", "ssh"] as ch}
          <button
            type="button"
            class="pw-tpl-pill {logChannelFilter === ch ? 'is-active' : ''}"
            onclick={() => (logChannelFilter = ch as "all" | Channel)}
          >
            {ch === "all" ? "全部渠道" : ch}
          </button>
        {/each}
      </div>
    </div>

    <h2 class="pw-card-title">访问记录 · {filteredLogs.length}</h2>
    <div class="pw-card pw-card-list">
      {#each filteredLogs as entry}
        <div class="pw-card" data-testid="log-entry" style="padding:7px 12px;display:flex;justify-content:space-between;align-items:center;gap:12px;flex-wrap:wrap">
          <div>
            <div style="font-size:var(--pw-text-base);font-weight:600;display:flex;align-items:center;gap:7px;flex-wrap:wrap">
              <Icon name="log" tone="current" />
              <span class="pw-tabular">{formatTimeShort(entry.time)}</span>
              <span class="pw-badge pw-badge--neutral">{entry.channel}</span>
              <span>{entry.action}</span>
              {#if entry.item_title}
                <span style="color:var(--pw-primary-text)">· {entry.item_title}</span>
              {/if}
            </div>
            <div style="font-size:var(--pw-text-sm);color:var(--pw-ink-2);margin-top:2px">
              进程：<code class="pw-mono">{entry.exe_path ?? "本机进程"}{entry.pid ? ` (PID ${entry.pid})` : ""}</code>
              {entry.detail ? ` · ${entry.detail}` : ""}
            </div>
          </div>
          <span
            class="pw-badge {entry.outcome === 'denied' || entry.outcome === 'failed'
              ? 'pw-badge--danger'
              : entry.outcome === 'confirmed'
                ? 'pw-badge--amber'
                : 'pw-badge--ai'}"
          >
            {entry.outcome === "confirmed"
              ? "已人工确认"
              : entry.outcome === "allowed"
                ? "放行"
                : entry.outcome === "denied"
                  ? "已拒绝"
                  : "失败"}
          </span>
        </div>
      {:else}
        <div class="pw-empty">
          <Icon name="log" size={32} tone="current" />暂无访问记录
          <button class="pw-btn pw-btn--outline" onclick={() => (logChannelFilter = "all")}>查看全部渠道</button>
        </div>
      {/each}
    </div>

  {:else if tab === "settings"}
    <div>
      <h1 class="pw-section-title">
        <Icon name="settings" size={24} />
        <span>设置</span>
      </h1>
    </div>

    <div class="pw-settings-layout">
      <div
        class="pw-settings-nav"
        role="tablist"
        aria-label="设置分类"
        aria-orientation={narrowSettings ? "horizontal" : "vertical"}
        data-testid="settings-nav"
      >
        {#each SETTINGS_SECTIONS as sec, i (sec.id)}
          <button
            type="button"
            role="tab"
            id="settings-tab-{sec.id}"
            aria-selected={settingsSection === sec.id}
            aria-controls="settings-panel"
            tabindex={settingsSection === sec.id ? 0 : -1}
            class="pw-settings-nav-btn"
            class:is-active={settingsSection === sec.id}
            data-testid="settings-nav-{sec.id}"
            onclick={() => selectSettingsSection(sec.id)}
            onkeydown={(e) => handleSettingsNavKeydown(e, i)}
          >
            <Icon name={sec.icon} size={15} />
            <span>{sec.label}</span>
          </button>
        {/each}
      </div>

      <div
        class="pw-settings-panel"
        role="tabpanel"
        id="settings-panel"
        aria-labelledby="settings-tab-{settingsSection}"
        data-testid="settings-panel"
      >
        {#if settingsSection === "appearance"}
          <AppearanceCard />

        {:else if settingsSection === "quick"}
          <SettingsQuickSection {bridge} {onToast} />

        {:else if settingsSection === "ai"}
          <SettingsAiSection
            {bridge}
            {channel}
            {status}
            {templates}
            {refreshKey}
            onToggleChannel={handleToggleChannel}
            {onRefreshGlobal}
            onOpenMcpLogs={openMcpLogs}
            {onOpenItem}
            {askConfirm}
            {onToast}
          />

        {:else if settingsSection === "cli"}
          <SettingsCliSection
            {channel}
            copy={(t) => bridge.copyPlain(t)}
            onToggleChannel={handleToggleChannel}
            {onToast}
          />

        {:else if settingsSection === "backup"}
          <h2 class="pw-card-title">备份与恢复</h2>
          <div class="pw-card pw-settings-card">
            <div class="pw-setting-row">
              <Icon name="backup" />
              <div style="flex:1">
                <div>本地自动加密备份</div>
                <div class="pw-setting-description pw-tabular">
                  .1e9pw · HMAC 防删改校验 · 上次备份：{formatTimeShort(backupSettings?.last_backup_at ?? status?.last_backup_at)}
                </div>
              </div>
              <div style="display:flex;gap:8px;align-items:center">
                {#if backupSettings}
                  <label class="pw-switch" aria-label="自动加密备份开关">
                    <input type="checkbox" disabled={update.editingBlocked} bind:checked={backupSettings.enabled} onchange={handleSaveBackupConfig} />
                    <span class="pw-switch-track"></span>
                  </label>
                {/if}
                <button type="button" class="pw-btn pw-btn--primary pw-btn--sm" data-testid="settings-backup-btn" onclick={handleBackupNow}>
                  立即备份
                </button>
              </div>
            </div>

            {#if backupSettings}
              <div style="display:grid;grid-template-columns:1fr 120px auto;gap:10px;align-items:end">
                <div>
                  <label for="bk-dir" style="font-size:var(--pw-text-sm);font-weight:600;color:var(--pw-ink-3)">备份存放目录（可指向网盘同步盘）</label>
                  <div class="pw-input-group" style="margin-top:4px">
                    <input id="bk-dir" type="text" class="pw-input pw-mono" disabled={update.editingBlocked} bind:value={backupSettings.dir} />
                    <button
                      type="button"
                      class="pw-btn pw-btn--glass pw-btn--sm"
                      disabled={update.editingBlocked}
                      onclick={async () => {
                        if (blockEditing()) return;
                        const dir = await bridge.pickFolder("选择自动加密备份目录");
                        if (dir && backupSettings && !blockEditing()) backupSettings.dir = dir;
                      }}
                    >
                      浏览
                    </button>
                  </div>
                </div>
                <div>
                  <label for="bk-keep" style="font-size:var(--pw-text-sm);font-weight:600;color:var(--pw-ink-3)">保留份数</label>
                  <div class="pw-input-group" style="margin-top:4px">
                    <input id="bk-keep" type="number" min="1" max="365" class="pw-input pw-tabular" disabled={update.editingBlocked} bind:value={backupSettings.keep} />
                  </div>
                </div>
                <button type="button" class="pw-btn pw-btn--glass" disabled={update.editingBlocked} onclick={handleSaveBackupConfig}>
                  保存设置
                </button>
              </div>
            {/if}

            <div style="display:flex;gap:8px;flex-wrap:wrap">
              <button type="button" class="pw-btn pw-btn--glass pw-btn--sm" onclick={handleExportEncrypted}>
                <Icon name="download" size={14} /> 导出加密副本
              </button>
              <div class="pw-input-group" style="flex:1;min-width:200px">
                <input type="text" class="pw-input pw-mono" disabled={update.editingBlocked} bind:value={restorePath} placeholder="从 .1e9pw 加密备份恢复到空库…" />
                <button type="button" class="pw-btn pw-btn--glass pw-btn--sm" disabled={update.editingBlocked} onclick={handleRestoreBackup}>
                  验证并恢复
                </button>
              </div>
            </div>

            {#if backups.length > 0}
              <div style="font-size:var(--pw-text-sm);color:var(--pw-ink-2);display:flex;flex-direction:column;gap:4px">
                {#each backups.slice(0, 3) as bk}
                  <div class="pw-tabular" data-testid="backup-row" style="display:flex;justify-content:space-between">
                    <span class="pw-mono">{bk.path}</span>
                    <span>{formatTimeShort(bk.created_at)} · {formatBytes(bk.bytes)}</span>
                  </div>
                {/each}
              </div>
            {/if}
            {#if onOpenJoinShare}
              <div class="pw-setting-row">
                <Icon name="share" />
                <div style="flex:1">
                  <div>分组共享</div>
                  <div class="pw-setting-description">
                    粘贴同事发来的一次性邀请链接即可加入共享分组（本地模式和同步模式均可加入）；在侧栏分组上右键点「共享…」可管理自己共享出去的分组。
                  </div>
                </div>
                <button type="button" class="pw-btn pw-btn--outline pw-btn--sm" data-testid="settings-join-share-btn" onclick={onOpenJoinShare}>
                  <Icon name="share" size={13} /> 加入共享…
                </button>
              </div>
            {/if}
          </div>

        {:else if settingsSection === "migration"}
          <h2 class="pw-card-title">迁移</h2>
          <div class="pw-card pw-settings-card">
            <div class="pw-setting-row">
              <Icon name="import" />
              <div style="flex:1">从 1Password 全量导入
                <div class="pw-setting-description">由本机 pw agent 解析 .1pux，包含保险库与附件。</div>
              </div>
              <span class="pw-badge pw-badge--amber">完成后请删除原导出文件</span>
            </div>
            <div style="display:flex;gap:8px;flex-wrap:wrap">
              <div class="pw-input-group" style="flex:1;min-width:220px">
                <input type="text" class="pw-input pw-mono" disabled={update.editingBlocked} bind:value={importPath} placeholder="选择或输入 .1pux 文件路径…" />
                <button type="button" class="pw-btn pw-btn--glass pw-btn--sm" disabled={update.editingBlocked} onclick={handlePick1pux}>选择文件</button>
              </div>
              <button
                type="button"
                class="pw-btn pw-btn--primary"
                data-testid="run-import-btn"
                disabled={update.editingBlocked}
                title={update.editingBlocked ? UPDATE_EDIT_BLOCKED_MSG : undefined}
                onclick={handleRunImport}
              >
                执行导入
              </button>
            </div>
            {#if importReport}
              <div class="pw-card" style="padding:10px 12px;font-size:var(--pw-text-sm)">
                <strong>导入报告：</strong>
                {#each importReport.vaults as v}
                  <span style="margin-right:10px">{v.name}：{v.items} 条</span>
                {/each}
                · 附件 {importReport.attachments} 个 · 转为安全笔记 {importReport.converted_to_note} 条
                {#if importReport.warnings.length > 0}
                  <div style="color:var(--pw-amber-text);margin-top:4px">{importReport.warnings.join("；")}</div>
                {/if}
              </div>
            {/if}
            {#if onOpenJoinShare}
              <div class="pw-setting-row">
                <Icon name="share" />
                <div style="flex:1">
                  <div>分组共享</div>
                  <div class="pw-setting-description">
                    粘贴同事发来的一次性邀请链接即可加入共享分组（本地模式和同步模式均可加入）；在侧栏分组上右键点「共享…」可管理自己共享出去的分组。
                  </div>
                </div>
                <button type="button" class="pw-btn pw-btn--outline pw-btn--sm" data-testid="settings-join-share-btn" onclick={onOpenJoinShare}>
                  <Icon name="share" size={13} /> 加入共享…
                </button>
              </div>
            {/if}
          </div>

        {:else if settingsSection === "sync"}
          <h2 class="pw-card-title">运行模式与同步</h2>
          <div class="pw-card pw-settings-card">
            <div class="pw-setting-row">
              <Icon name="sync" />
              <div style="flex:1">自建服务器同步</div>
              <span class="pw-badge {status?.mode === 'sync' ? 'pw-badge--primary' : 'pw-badge--ai'}">
                {status?.mode === "sync" ? `同步模式 · ${status.server_url}` : "仅本地模式"}
              </span>
            </div>
            {#if status?.mode === "sync"}
              <div style="display:flex;justify-content:space-between;align-items:center;gap:10px;flex-wrap:wrap">
                <span class="pw-tabular" style="font-size:var(--pw-text-sm);color:var(--pw-ink-2)">
                  上次同步：{formatTimeShort(status.last_sync_at)}
                </span>
                <div style="display:flex;gap:8px">
                  <button type="button" class="pw-btn pw-btn--primary pw-btn--sm" onclick={handleSyncNow}>
                    立即同步
                  </button>
                  <button type="button" class="pw-btn pw-btn--danger pw-btn--sm" onclick={handleDisconnectServer}>
                    断开服务端转为本地模式
                  </button>
                </div>
              </div>
            {:else}
              <div style="display:grid;grid-template-columns:1fr 1fr auto;gap:8px;align-items:center">
                <div class="pw-input-group">
                  <input type="url" class="pw-input" disabled={update.editingBlocked} bind:value={connectServerUrl} placeholder="https://vault.example.com" />
                </div>
                <div class="pw-input-group">
                  <input type="text" class="pw-input" disabled={update.editingBlocked} bind:value={connectSetupCode} placeholder="输入 pw-server init 一次性初始化码" />
                </div>
                <button type="button" class="pw-btn pw-btn--primary pw-btn--sm" disabled={update.editingBlocked} onclick={handleConnectServer}>
                  上传并开启同步
                </button>
              </div>
            {/if}
            {#if onOpenJoinShare}
              <div class="pw-setting-row">
                <Icon name="share" />
                <div style="flex:1">
                  <div>分组共享</div>
                  <div class="pw-setting-description">
                    粘贴同事发来的一次性邀请链接即可加入共享分组（本地模式和同步模式均可加入）；在侧栏分组上右键点「共享…」可管理自己共享出去的分组。
                  </div>
                </div>
                <button type="button" class="pw-btn pw-btn--outline pw-btn--sm" data-testid="settings-join-share-btn" onclick={onOpenJoinShare}>
                  <Icon name="share" size={13} /> 加入共享…
                </button>
              </div>
            {/if}
          </div>

        {:else if settingsSection === "security"}
          <h2 class="pw-card-title">安全维护</h2>
          <div class="pw-card pw-settings-card">
            <div style="display:flex;flex-direction:column;gap:8px">
              <div class="pw-setting-label"><Icon name="lock" />修改主密码</div>
              <div style="display:grid;grid-template-columns:1fr 1fr 1fr;gap:8px">
                <div class="pw-input-group">
                  <input type="password" class="pw-input" disabled={update.editingBlocked} bind:value={curMasterPw} placeholder="当前主密码" />
                </div>
                <div class="pw-input-group">
                  <input type="password" class="pw-input" disabled={update.editingBlocked} bind:value={nextMasterPw} placeholder="新主密码" />
                </div>
                <div class="pw-input-group">
                  <input type="password" class="pw-input" disabled={update.editingBlocked} bind:value={nextMasterPw2} placeholder="确认新主密码" />
                </div>
              </div>
              <div style="display:flex;justify-content:flex-end">
                <button type="button" class="pw-btn pw-btn--primary pw-btn--sm" disabled={update.editingBlocked} onclick={handleChangeMasterPassword}>
                  更新主密码
                </button>
              </div>
            </div>

            <div class="pw-setting-row pw-card--high">
              <Icon name="print" />
              <div>
                <div>离线应急卡 PDF</div>
                <p style="margin:4px 0 0;font-size:var(--pw-text-sm);color:var(--pw-ink-2)">
                  重新调取 128 位额外密钥并通过系统打印另存为离线 PDF。
                </p>
              </div>
              <button type="button" class="pw-btn pw-btn--amber pw-btn--sm" onclick={handleShowAndPrintKit}>
                打印 / 另存为应急卡 PDF
              </button>
            </div>
          </div>

        {:else if settingsSection === "about"}
          <SettingsAboutSection
            {update}
            {hasUnsavedChanges}
            {askConfirm}
            {onToast}
            openRepo={() => bridge.openRepo()}
            copy={(t) => bridge.copyPlain(t)}
          />
        {/if}
      </div>
    </div>
  {/if}
</section>

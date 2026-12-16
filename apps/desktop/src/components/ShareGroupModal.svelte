<script lang="ts">
  import { untrack } from "svelte";
  import Icon from "@1e9pw/ui-shared/components/Icon.svelte";
  import {
    formatTimeShort,
    type DeviceSummary,
    type GroupSummary,
    type ItemSummary,
    type ShareGroup,
    type ShareInvited,
    type ShareMember,
    type ShareRole,
    type StatusInfo
  } from "@1e9pw/ui-shared";
  import type { DesktopBridge } from "../lib/transport";
  import {
    isValidVerificationCode,
    memberStatusLabel,
    sanitizeVerificationCode,
    shareRoleLabel
  } from "../lib/sharing";

  interface Props {
    open: boolean;
    inert?: boolean;
    group: GroupSummary | null;
    status: StatusInfo | null;
    bridge: DesktopBridge;
    askConfirm: (opts: {
      title: string;
      message: string;
      confirmLabel: string;
      cancelLabel?: string;
      danger?: boolean;
    }) => Promise<boolean>;
    onClose: () => void;
    onRefreshGlobal: () => Promise<void>;
    onGoSyncSettings: () => void;
    onGoDevices: () => void;
    onRequestRelock: () => void;
    onOpenItem: (itemId: string) => void;
    onToast: (msg: string, countdownSecs?: number) => void;
  }

  let {
    open,
    inert = false,
    group,
    status,
    bridge,
    askConfirm,
    onClose,
    onRefreshGlobal,
    onGoSyncSettings,
    onGoDevices,
    onRequestRelock,
    onOpenItem,
    onToast
  }: Props = $props();

  let loading = $state(false);
  let busy = $state(false);
  let shareGroup = $state<ShareGroup | null>(null);
  let errorBanner = $state<string | null>(null);
  let needsReunlock = $state(false);
  let outdatedDevices = $state<DeviceSummary[]>([]);

  // 发起邀请表单
  let ownerName = $state("");
  let inviteRole = $state<ShareRole>("read");
  let needInitialPassword = $state(false);
  let initialPassword = $state("");
  let latestInvited = $state<ShareInvited | null>(null);

  // 待批准申请的 6 位核对码手动输入（绝不预填）
  let codeInputs = $state<Record<string, string>>({});
  let approveErrors = $state<Record<string, string>>({});

  // 移除成员后提醒逐个改密码
  let removedMemberName = $state<string | null>(null);
  let groupItems = $state<ItemSummary[]>([]);

  const blockedItemTitle = $derived.by(() => {
    if (!shareGroup?.blocked_item_id) return null;
    return groupItems.find((i) => i.id === shareGroup?.blocked_item_id)?.title ?? null;
  });
  const isRotating = $derived(Boolean(shareGroup?.rotation_id));

  async function loadShareDetail() {
    if (!group || status?.mode !== "sync") {
      shareGroup = null;
      return;
    }
    loading = true;
    errorBanner = null;
    try {
      const [res, itemsRes] = await Promise.all([
        bridge.request({ type: "share_list" }),
        bridge.request({ type: "list", group_id: group.id, trashed: false })
      ]);
      if (itemsRes.type === "items") groupItems = itemsRes.items;
      if (res.type === "share_list") {
        shareGroup =
          res.groups.find((g) => g.group_id === group.id) ?? {
            group_id: group.id,
            rotation_id: null,
            blocked_item_id: null,
            invites: [],
            members: [],
            pending: []
          };
        needsReunlock = false;
        // 旧版 agent 不带 sharing_enabled，这时仍靠点击后报错再显示密码框
        if (res.sharing_enabled !== undefined) needInitialPassword = !res.sharing_enabled;
      } else if (res.type === "error") {
        if (res.code === "reunlock_required") needsReunlock = true;
        errorBanner = res.message;
      } else if (res.type === "denied") {
        errorBanner = res.message;
      }
    } catch (e: unknown) {
      errorBanner = e instanceof Error ? e.message : String(e);
    } finally {
      loading = false;
    }
  }

  $effect(() => {
    const isOpen = open;
    const gid = group?.id;
    const syncMode = status?.mode;
    untrack(() => {
      if (!isOpen || !gid) {
        // 关闭时立即擦除只显示一次的邀请链接与主密码输入
        latestInvited = null;
        initialPassword = "";
        needInitialPassword = false;
        outdatedDevices = [];
        removedMemberName = null;
        codeInputs = {};
        approveErrors = {};
        return;
      }
      if (!ownerName.trim()) {
        ownerName = status?.device_name?.trim() || "分组主人";
      }
      if (syncMode === "sync") {
        void loadShareDetail();
      }
    });
  });

  async function handleCreateInvite() {
    if (!group || busy || isRotating) return;
    if (!ownerName.trim()) {
      onToast("请填写给成员看到的主人名称");
      return;
    }
    if (needInitialPassword && !initialPassword) {
      onToast("首次共享请输入当前主密码以升级钥匙包");
      return;
    }
    busy = true;
    errorBanner = null;
    outdatedDevices = [];
    try {
      const res = await bridge.request({
        type: "share_invite",
        group_id: group.id,
        role: inviteRole,
        owner_name: ownerName.trim(),
        current_password: needInitialPassword ? initialPassword : undefined
      });
      initialPassword = "";
      if (res.type === "share_invited") {
        needInitialPassword = false;
        latestInvited = res;
        onToast("已生成一次性邀请链接（仅显示一次，请立即复制发送）");
        await loadShareDetail();
        await onRefreshGlobal();
      } else if (res.type === "error") {
        if (res.code === "devices_outdated") {
          outdatedDevices = res.devices ?? [];
          errorBanner = res.message;
        } else if (res.code === "reunlock_required") {
          needsReunlock = true;
          errorBanner = res.message;
        } else if (res.code === "invalid_request" && res.message.includes("首次共享需要当前主密码")) {
          needInitialPassword = true;
          errorBanner = "首次启用分组共享需要验证当前主密码以升级钥匙包，请输入后再次生成。";
        } else {
          errorBanner = res.message;
        }
      } else if (res.type === "denied") {
        onToast(res.message);
      }
    } catch (e: unknown) {
      errorBanner = e instanceof Error ? e.message : String(e);
    } finally {
      busy = false;
    }
  }

  async function handleCopyInviteUrl() {
    if (!latestInvited) return;
    try {
      const secs = await bridge.copySecretText(latestInvited.url);
      onToast(`已复制一次性邀请链接（不进剪贴板历史，${secs}s 后清空）`, secs);
    } catch (e: unknown) {
      onToast(e instanceof Error ? e.message : String(e));
    }
  }

  async function handleCancelInvite(inv: string) {
    if (!group || busy) return;
    busy = true;
    errorBanner = null;
    try {
      const res = await bridge.request({
        type: "share_invite_cancel",
        group_id: group.id,
        inv
      });
      if (res.type === "ok") {
        onToast("已撤回未领取的邀请");
        await loadShareDetail();
        await onRefreshGlobal();
      } else if (res.type === "error" || res.type === "denied") {
        errorBanner = res.message;
        await loadShareDetail();
      }
    } finally {
      busy = false;
    }
  }

  async function handleApprove(memberId: string, memberName: string) {
    if (!group || busy || isRotating) return;
    const code = sanitizeVerificationCode(codeInputs[memberId] ?? "");
    if (!isValidVerificationCode(code)) {
      approveErrors = { ...approveErrors, [memberId]: "请手动输入对方报来的 6 位数字核对码（保留前导 0）" };
      return;
    }
    busy = true;
    approveErrors = { ...approveErrors, [memberId]: "" };
    try {
      const res = await bridge.request({
        type: "share_approve",
        group_id: group.id,
        member_id: memberId,
        code
      });
      if (res.type === "ok") {
        codeInputs = { ...codeInputs, [memberId]: "" };
        onToast(`已批准「${memberName}」加入共享分组`);
        await loadShareDetail();
        await onRefreshGlobal();
      } else if (res.type === "error") {
        if (res.code === "reunlock_required") needsReunlock = true;
        await loadShareDetail();
        const latest = shareGroup?.pending.find((x) => x.member_id === memberId);
        // 进入 reject_only 后卡片本身已给出说明，不再重复显示报错文字
        approveErrors = {
          ...approveErrors,
          [memberId]: latest?.status === "reject_only" ? "" : res.message
        };
      } else if (res.type === "denied") {
        onToast(res.message);
      }
    } finally {
      busy = false;
    }
  }

  async function handleReject(memberId: string, memberName: string) {
    if (!group || busy) return;
    busy = true;
    try {
      const res = await bridge.request({
        type: "share_reject",
        group_id: group.id,
        member_id: memberId
      });
      if (res.type === "ok") {
        codeInputs = { ...codeInputs, [memberId]: "" };
        onToast(`已拒绝「${memberName}」的加入申请`);
        await loadShareDetail();
        await onRefreshGlobal();
      } else if (res.type === "error" || res.type === "denied") {
        errorBanner = res.message;
      }
    } finally {
      busy = false;
    }
  }

  async function handleChangeRole(member: ShareMember, nextRole: ShareRole) {
    if (!group || busy || member.role === nextRole) return;
    if (member.role === "read" && nextRole === "edit") {
      const ok = await askConfirm({
        title: "升级成员为可编辑？",
        message: `确认将「${member.member_name}」在「${group.name}」的权限从只读升为可编辑？升级后对方可以新建、修改、移入回收站，并需要通过本机确认。`,
        confirmLabel: "确认升为可编辑",
        cancelLabel: "保持只读"
      });
      if (!ok) return;
    }
    busy = true;
    errorBanner = null;
    try {
      const res = await bridge.request({
        type: "share_set_role",
        group_id: group.id,
        member_id: member.member_id,
        role: nextRole
      });
      if (res.type === "ok") {
        onToast(`已将「${member.member_name}」调整为${shareRoleLabel(nextRole)}`);
        await loadShareDetail();
      } else if (res.type === "error") {
        if (res.code === "reunlock_required") needsReunlock = true;
        errorBanner = res.message;
      } else if (res.type === "denied") {
        onToast(res.message);
      }
    } finally {
      busy = false;
    }
  }

  async function handleRemoveMember(member: ShareMember) {
    if (!group || busy) return;
    const ok = await askConfirm({
      title: `移除成员「${member.member_name}」？`,
      message: `移除后将立即作废「${member.member_name}」的访问令牌并自动给「${group.name}」换钥匙，对方将无法获取任何新内容。对方已看过的密码仍建议逐个修改。`,
      confirmLabel: "确认移除并换钥匙",
      danger: true
    });
    if (!ok) return;
    busy = true;
    errorBanner = null;
    try {
      const res = await bridge.request({
        type: "share_remove",
        group_id: group.id,
        member_id: member.member_id
      });
      if (res.type === "ok") {
        removedMemberName = member.member_name;
        onToast(`已移除「${member.member_name}」并启动分组换钥匙`);
        await loadShareDetail();
        await onRefreshGlobal();
      } else if (res.type === "error") {
        if (res.code === "reunlock_required") needsReunlock = true;
        errorBanner = res.message;
      } else if (res.type === "denied") {
        onToast(res.message);
      }
    } finally {
      busy = false;
    }
  }

  async function handleRotation(action: "abort" | "retry") {
    if (!group || !shareGroup?.rotation_id || busy) return;
    if (action === "abort") {
      const ok = await askConfirm({
        title: "中止本机换钥匙批次？",
        message: "中止只会丢弃本机暂存批次，分组仍保持冻结不能写入，不会撤销移除成员操作。可稍后修复后重试或由其他主人设备接手。",
        confirmLabel: "中止本机批次",
        danger: true
      });
      if (!ok) return;
    }
    busy = true;
    errorBanner = null;
    try {
      const res = await bridge.request({
        type: "share_rotation",
        group_id: group.id,
        rotation_id: shareGroup.rotation_id,
        action
      });
      if (res.type === "ok") {
        onToast(action === "abort" ? "已中止本机换钥匙批次（分组仍保持冻结）" : "已触发换钥匙续做/重试");
        await loadShareDetail();
        await onRefreshGlobal();
      } else if (res.type === "error") {
        if (res.code === "reunlock_required") needsReunlock = true;
        errorBanner = res.message;
        await loadShareDetail();
      } else if (res.type === "denied") {
        onToast(res.message);
      }
    } finally {
      busy = false;
    }
  }
</script>

{#if open && group}
  <div class="pw-dialog-modal" {inert} data-testid="share-group-modal">
    <div class="pw-dialog-card" role="dialog" aria-modal="true" aria-labelledby="share-group-title">
      <div class="pw-dialog-head">
        <h2 id="share-group-title">
          <Icon name="share" size={18} />
          <span>共享「{group.name}」</span>
          {#if shareGroup?.rotation_id}
            <span class="pw-badge pw-badge--amber" data-testid="share-rotating-badge">换钥匙冻结中</span>
          {/if}
        </h2>
        <div style="display:flex;gap:6px;align-items:center">
          {#if status?.mode === "sync"}
            <button type="button" class="pw-icon-btn" title="刷新共享状态" aria-label="刷新共享状态" disabled={loading || busy} onclick={loadShareDetail}>
              <Icon name="refresh" size={14} />
            </button>
          {/if}
          <button type="button" class="pw-icon-btn" title="关闭" aria-label="关闭共享窗口" onclick={onClose}>
            <Icon name="close" size={15} />
          </button>
        </div>
      </div>

      <div class="pw-dialog-body">
        {#if status?.mode !== "sync"}
          <div class="pw-banner pw-banner--amber" data-testid="share-local-mode-notice">
            <strong>本地模式不支持共享分组</strong>
            <div style="margin-top:4px">
              共享分组存放在主人自己的同步服务器上，请先连接服务器（<code class="pw-mono">pw server connect</code>）后再发起共享。
            </div>
            <div style="margin-top:10px">
              <button
                type="button"
                class="pw-btn pw-btn--primary pw-btn--sm"
                onclick={() => {
                  onClose();
                  onGoSyncSettings();
                }}
              >
                前往连接同步服务器 →
              </button>
            </div>
          </div>
        {:else}
          {#if needsReunlock}
            <div class="pw-banner pw-banner--amber" data-testid="share-reunlock-banner" style="display:flex;justify-content:space-between;align-items:center;gap:10px;flex-wrap:wrap">
              <span>钥匙包已更新，请锁定并重新解锁后再执行共享管理操作。</span>
              <button
                type="button"
                class="pw-btn pw-btn--amber pw-btn--sm"
                onclick={() => {
                  onClose();
                  onRequestRelock();
                }}
              >
                锁定并重新解锁
              </button>
            </div>
          {/if}

          {#if errorBanner}
            <div class="pw-banner pw-banner--danger" data-testid="share-error-banner">{errorBanner}</div>
          {/if}

          {#if outdatedDevices.length > 0}
            <div class="pw-card pw-card--high" data-testid="share-outdated-devices" style="padding:12px;display:flex;flex-direction:column;gap:8px">
              <strong style="font-size:var(--pw-text-md);color:var(--pw-amber-text)">需要先升级或作废以下旧版主人设备（不会自动作废）</strong>
              {#each outdatedDevices as dev (dev.id)}
                <div class="pw-share-row pw-card" style="padding:7px 10px">
                  <div>
                    <strong style="font-size:var(--pw-text-sm)">{dev.name}</strong>
                    <span class="pw-badge pw-badge--neutral" style="margin-left:6px">{dev.platform}</span>
                    <div class="pw-mono" style="font-size:var(--pw-text-xs);color:var(--pw-ink-3)">{dev.id}</div>
                  </div>
                </div>
              {/each}
              <div>
                <button
                  type="button"
                  class="pw-btn pw-btn--outline pw-btn--sm"
                  onclick={() => {
                    onClose();
                    onGoDevices();
                  }}
                >
                  前往设备管理查看或作废
                </button>
              </div>
            </div>
          {/if}

          <!-- 换钥匙状态区 -->
          {#if shareGroup?.rotation_id}
            <div class="pw-dialog-section" data-testid="share-rotation-section">
              <h3><Icon name="alert" size={14} /> 换钥匙状态（本组暂时冻结写入）</h3>
              <div class="pw-card pw-card--high" style="padding:12px;display:flex;flex-direction:column;gap:10px">
                <div style="font-size:var(--pw-text-sm)">
                  任务编号：<code class="pw-mono">{shareGroup.rotation_id}</code>
                </div>

                {#if shareGroup.blocked_item_id}
                  <div class="pw-banner pw-banner--danger" data-testid="share-blocked-item">
                    <strong>换钥匙暂停，本组暂时不能写入</strong>
                    <div style="margin-top:4px">
                      本机解不开条目：{blockedItemTitle ? `「${blockedItemTitle}」` : ""}
                      <code class="pw-mono">{shareGroup.blocked_item_id}</code>。
                      请中止本机批次并修复该条目后重试，或换其他主人设备接手（不能跳过坏条目）。
                    </div>
                  </div>
                {/if}

                {#if shareGroup.confirm_recipients !== undefined}
                  <div class="pw-card" data-testid="share-confirm-recipients" style="padding:10px 12px;display:flex;flex-direction:column;gap:6px">
                    <strong style="font-size:var(--pw-text-sm);color:var(--pw-amber-text)">
                      无本机历史接手确认：将收到新组钥匙的成员名单
                    </strong>
                    {#if shareGroup.confirm_recipients.length === 0}
                      <div data-testid="share-confirm-recipients-empty" style="font-size:var(--pw-text-sm);color:var(--pw-ink-2)">
                        无人（本次换钥匙后没有任何成员会收到新钥匙）
                      </div>
                    {:else}
                      {#each shareGroup.confirm_recipients as r (r.member_id)}
                        <div style="font-size:var(--pw-text-sm);display:flex;align-items:center;gap:8px;flex-wrap:wrap">
                          <strong>{r.member_name}</strong>
                          <span class="pw-badge pw-badge--neutral">{shareRoleLabel(r.role)}</span>
                          <code class="pw-mono" style="font-size:var(--pw-text-xs);color:var(--pw-ink-3)">{r.member_id}</code>
                        </div>
                      {/each}
                    {/if}
                  </div>
                {/if}

                <div style="display:flex;gap:8px;flex-wrap:wrap">
                  <button
                    type="button"
                    class="pw-btn pw-btn--primary pw-btn--sm"
                    data-testid="share-rotation-retry-btn"
                    disabled={busy}
                    onclick={() => handleRotation("retry")}
                  >
                    {shareGroup.confirm_recipients !== undefined ? "确认名单并继续换钥匙" : "重试 / 续做换钥匙"}
                  </button>
                  <button
                    type="button"
                    class="pw-btn pw-btn--danger-outline pw-btn--sm"
                    data-testid="share-rotation-abort-btn"
                    disabled={busy}
                    onclick={() => handleRotation("abort")}
                  >
                    中止本机批次
                  </button>
                </div>
              </div>
            </div>
          {/if}

          <!-- 移除成员后的改密码提醒 -->
          {#if removedMemberName}
            <div class="pw-banner pw-banner--amber" data-testid="share-post-remove-reminder">
              <strong>已移除「{removedMemberName}」并开始换钥匙</strong>
              <div style="margin-top:4px">
                对方已经看过本分组里的密码（换钥匙只阻止其获取后续修改），建议逐个修改以下条目：
              </div>
              {#if groupItems.length > 0}
                <div style="display:flex;flex-wrap:wrap;gap:6px;margin-top:8px">
                  {#each groupItems as it (it.id)}
                    <button
                      type="button"
                      class="pw-btn pw-btn--outline pw-btn--sm"
                      onclick={() => {
                        onClose();
                        onOpenItem(it.id);
                      }}
                    >
                      {it.title}
                    </button>
                  {/each}
                </div>
              {/if}
            </div>
          {/if}

          <!-- 待批准申请 -->
          {#if (shareGroup?.awaiting_invites?.length ?? 0) > 0 || (shareGroup?.pending.length ?? 0) > 0}
            <div class="pw-dialog-section" data-testid="share-pending-section">
              <h3>待批准申请 ({shareGroup?.pending.length ?? 0})</h3>

              {#if (shareGroup?.awaiting_invites?.length ?? 0) > 0}
                <div class="pw-banner pw-banner--amber" data-testid="share-awaiting-invites">
                  有 {shareGroup!.awaiting_invites!.length} 条邀请记录尚未从其他主人设备同步到位，请稍候同步完成后刷新再核验申请。
                </div>
              {/if}

              {#each shareGroup?.pending ?? [] as p (p.member_id)}
                <div class="pw-card pw-card--high" data-testid="share-pending-row" style="padding:10px 12px;display:flex;flex-direction:column;gap:8px">
                  <div style="display:flex;justify-content:space-between;align-items:center;gap:8px;flex-wrap:wrap">
                    <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap">
                      <strong>{p.member_name}</strong>
                      <span class="pw-badge pw-badge--primary">{shareRoleLabel(p.role)}</span>
                      {#if p.status === "waiting_reveal"}
                        <span class="pw-badge pw-badge--neutral">等待公布随机数</span>
                      {:else if p.status === "reject_only"}
                        <span class="pw-badge pw-badge--danger" data-testid="share-reject-only-badge">连续错码 5 次 · 仅可拒绝</span>
                      {:else}
                        <span class="pw-badge pw-badge--amber">待核对 6 位核对码</span>
                      {/if}
                    </div>
                    <span class="pw-tabular" style="font-size:var(--pw-text-xs);color:var(--pw-ink-3)">
                      截止：{formatTimeShort(p.expires_at)}
                    </span>
                  </div>

                  {#if p.status === "ready"}
                    <div style="display:flex;gap:8px;align-items:center;flex-wrap:wrap">
                      <div class="pw-input-group" style="width:180px">
                        <input
                          type="text"
                          inputmode="numeric"
                          autocomplete="off"
                          maxlength="6"
                          class="pw-input pw-mono pw-tabular"
                          data-testid="share-approve-code-{p.member_id}"
                          placeholder={isRotating ? "换钥匙冻结中" : "手输 6 位核对码"}
                          disabled={busy || isRotating}
                          value={codeInputs[p.member_id] ?? ""}
                          oninput={(e) => {
                            const val = sanitizeVerificationCode((e.currentTarget as HTMLInputElement).value);
                            (e.currentTarget as HTMLInputElement).value = val;
                            codeInputs = { ...codeInputs, [p.member_id]: val };
                          }}
                        />
                      </div>
                      <button
                        type="button"
                        class="pw-btn pw-btn--primary pw-btn--sm"
                        data-testid="share-approve-btn-{p.member_id}"
                        disabled={busy || isRotating}
                        title={isRotating ? "换钥匙完成后才能批准" : undefined}
                        onclick={() => handleApprove(p.member_id, p.member_name)}
                      >
                        核对并批准
                      </button>
                      <button
                        type="button"
                        class="pw-btn pw-btn--danger-outline pw-btn--sm"
                        data-testid="share-reject-btn-{p.member_id}"
                        disabled={busy}
                        onclick={() => handleReject(p.member_id, p.member_name)}
                      >
                        拒绝
                      </button>
                    </div>
                    {#if isRotating}
                      <div data-testid="share-approve-rotating-hint" style="font-size:var(--pw-text-xs);color:var(--pw-amber-text)">
                        换钥匙完成后才能批准（冻结期间仍可拒绝该申请）。
                      </div>
                    {:else}
                      <div style="font-size:var(--pw-text-xs);color:var(--pw-ink-3)">
                        请通过可信渠道向对方确认 6 位数字核对码并手动输入（保留前导 0，连续输错 5 次将只能拒绝）。
                      </div>
                    {/if}
                  {:else if p.status === "waiting_reveal"}
                    <div style="display:flex;justify-content:space-between;align-items:center;gap:8px">
                      <span style="font-size:var(--pw-text-sm);color:var(--pw-ink-2)">正在自动公布随机数并核验申请，请稍候刷新…</span>
                      <button
                        type="button"
                        class="pw-btn pw-btn--danger-outline pw-btn--sm"
                        disabled={busy}
                        onclick={() => handleReject(p.member_id, p.member_name)}
                      >
                        拒绝
                      </button>
                    </div>
                  {:else}
                    <div style="display:flex;justify-content:space-between;align-items:center;gap:8px;flex-wrap:wrap">
                      <span style="font-size:var(--pw-text-sm);color:var(--pw-danger-text)">
                        已连续输错核对码 5 次，不能再批准，请拒绝此申请并重新发送邀请。
                      </span>
                      <button
                        type="button"
                        class="pw-btn pw-btn--danger pw-btn--sm"
                        data-testid="share-reject-btn-{p.member_id}"
                        disabled={busy}
                        onclick={() => handleReject(p.member_id, p.member_name)}
                      >
                        拒绝申请
                      </button>
                    </div>
                  {/if}

                  {#if p.status !== "reject_only" && approveErrors[p.member_id]}
                    <div class="pw-error-msg" data-testid="share-approve-error">{approveErrors[p.member_id]}</div>
                  {/if}
                </div>
              {/each}
            </div>
          {/if}

          <!-- 成员列表 -->
          <div class="pw-dialog-section" data-testid="share-members-section">
            <h3><Icon name="users" size={14} /> 成员列表 ({shareGroup?.members.length ?? 0})</h3>
            {#if loading && !shareGroup}
              <div style="font-size:var(--pw-text-sm);color:var(--pw-ink-3)">正在读取共享成员…</div>
            {:else if !shareGroup || shareGroup.members.length === 0}
              <div class="pw-card" style="padding:12px;font-size:var(--pw-text-sm);color:var(--pw-ink-3)">
                暂无成员，可在下方生成一次性邀请链接分享给同事。
              </div>
            {:else}
              <div class="pw-card pw-card-list">
                {#each shareGroup.members as m (m.member_id)}
                  <div class="pw-card pw-share-row" data-testid="share-member-row">
                    <div style="min-width:0;flex:1">
                      <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap">
                        <strong>{m.member_name}</strong>
                        <span class="pw-badge {m.role === 'edit' ? 'pw-badge--primary' : 'pw-badge--neutral'}">
                          {shareRoleLabel(m.role)}
                        </span>
                        <span
                          class="pw-badge {m.status === 'active' ? 'pw-badge--ai' : m.status === 'left' ? 'pw-badge--neutral' : 'pw-badge--danger'}"
                        >
                          {memberStatusLabel(m.status)}
                        </span>
                      </div>
                      <div class="pw-tabular" style="font-size:var(--pw-text-xs);color:var(--pw-ink-3);margin-top:2px">
                        加入：{formatTimeShort(m.joined_at)} · 最后同步：{formatTimeShort(m.last_sync_at)}
                      </div>
                    </div>
                    {#if m.status === "active"}
                      <div style="display:flex;gap:6px;align-items:center">
                        <button
                          type="button"
                          class="pw-btn pw-btn--outline pw-btn--sm"
                          data-testid="share-role-btn-{m.member_id}"
                          disabled={busy || Boolean(shareGroup.rotation_id)}
                          title={shareGroup.rotation_id ? "换钥匙期间不可修改权限" : undefined}
                          onclick={() => handleChangeRole(m, m.role === "read" ? "edit" : "read")}
                        >
                          {m.role === "read" ? "升为可编辑" : "降为只读"}
                        </button>
                        <button
                          type="button"
                          class="pw-btn pw-btn--danger-outline pw-btn--sm"
                          data-testid="share-remove-btn-{m.member_id}"
                          disabled={busy}
                          onclick={() => handleRemoveMember(m)}
                        >
                          移除
                        </button>
                      </div>
                    {/if}
                  </div>
                {/each}
              </div>
            {/if}
          </div>

          <!-- 发起邀请 -->
          <div class="pw-dialog-section" data-testid="share-invite-section">
            <h3>发起新邀请</h3>
            <div class="pw-card" style="padding:12px;display:flex;flex-direction:column;gap:10px">
              <div style="display:grid;grid-template-columns:1fr 140px;gap:8px;align-items:end">
                <div>
                  <label class="pw-label" for="share-owner-name">显示给同事的主人名称</label>
                  <div class="pw-input-group">
                    <input
                      id="share-owner-name"
                      type="text"
                      class="pw-input"
                      disabled={busy || isRotating}
                      bind:value={ownerName}
                      placeholder="例如：张三"
                    />
                  </div>
                </div>
                <div>
                  <label class="pw-label" for="share-invite-role">邀请权限</label>
                  <select id="share-invite-role" class="pw-select" style="width:100%" disabled={busy || isRotating} bind:value={inviteRole}>
                    <option value="read">只读</option>
                    <option value="edit">可编辑</option>
                  </select>
                </div>
              </div>

              {#if needInitialPassword}
                <div>
                  <label class="pw-label" for="share-initial-pw">首次共享需要验证当前主密码</label>
                  <div class="pw-input-group">
                    <input
                      id="share-initial-pw"
                      type="password"
                      class="pw-input"
                      data-testid="share-initial-password-input"
                      disabled={busy || isRotating}
                      bind:value={initialPassword}
                      placeholder="输入当前主密码…"
                    />
                  </div>
                  <p style="margin:4px 0 0;font-size:var(--pw-text-xs);color:var(--pw-ink-3)" data-testid="share-first-share-hint">
                    这个账户还没开启分组共享。首次共享要验证一次主密码，用来生成账户的共享签名钥匙；只需一次，以后共享其他分组不用再输。
                  </p>
                </div>
              {/if}

              <div style="display:flex;justify-content:space-between;align-items:center;gap:8px;flex-wrap:wrap">
                <span style="font-size:var(--pw-text-xs);color:{isRotating ? 'var(--pw-amber-text)' : 'var(--pw-ink-3)'}" data-testid="share-invite-hint">
                  {isRotating
                    ? "分组换钥匙冻结中，换钥匙完成后才能生成新邀请。"
                    : "一次性链接 24 小时有效，用过即作废；暗号仅在 # 片段中不发往服务器。"}
                </span>
                <button
                  type="button"
                  class="pw-btn pw-btn--primary pw-btn--sm"
                  data-testid="share-create-invite-btn"
                  disabled={busy || isRotating}
                  title={isRotating ? "换钥匙完成后才能生成新邀请" : undefined}
                  onclick={handleCreateInvite}
                >
                  生成一次性邀请链接
                </button>
              </div>

              {#if latestInvited}
                <div class="pw-banner pw-banner--amber" data-testid="share-invited-once-box" style="display:flex;flex-direction:column;gap:8px">
                  <div style="display:flex;justify-content:space-between;align-items:center;gap:8px;flex-wrap:wrap">
                    <strong>一次性邀请链接（仅显示一次，关闭后无法再次查看）</strong>
                    <span class="pw-tabular" style="font-size:var(--pw-text-xs)">
                      有效期至：{formatTimeShort(latestInvited.expires_at)}
                    </span>
                  </div>
                  <div class="pw-code-block">
                    <pre class="pw-code-pre pw-mono" data-testid="share-invited-url">{latestInvited.url}</pre>
                  </div>
                  <div style="display:flex;gap:8px;justify-content:flex-end">
                    <button type="button" class="pw-btn pw-btn--primary pw-btn--sm" data-testid="share-copy-invite-btn" onclick={handleCopyInviteUrl}>
                      <Icon name="copy" size={13} /> 复制邀请链接
                    </button>
                    <button type="button" class="pw-btn pw-btn--outline pw-btn--sm" onclick={() => (latestInvited = null)}>
                      我已复制，隐藏链接
                    </button>
                  </div>
                </div>
              {/if}
            </div>
          </div>

          <!-- 未领取邀请 -->
          {#if (shareGroup?.invites.length ?? 0) > 0}
            <div class="pw-dialog-section" data-testid="share-unclaimed-section">
              <h3>未领取的邀请 ({shareGroup!.invites.length})</h3>
              <div class="pw-card pw-card-list">
                {#each shareGroup!.invites as inv (inv.inv)}
                  <div class="pw-card pw-share-row" data-testid="share-invite-row">
                    <div>
                      <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap">
                        <code class="pw-mono" style="font-size:var(--pw-text-xs)">{inv.inv.slice(0, 8)}…</code>
                        <span class="pw-badge pw-badge--neutral">{shareRoleLabel(inv.role)}</span>
                        <span class="pw-badge {inv.state === 'preparing' ? 'pw-badge--amber' : 'pw-badge--ai'}">
                          {inv.state === "preparing" ? "首次换钥匙中" : "等待领取"}
                        </span>
                      </div>
                      <div class="pw-tabular" style="font-size:var(--pw-text-xs);color:var(--pw-ink-3);margin-top:2px">
                        过期时间：{formatTimeShort(inv.expires_at)}
                      </div>
                    </div>
                    <button
                      type="button"
                      class="pw-btn pw-btn--danger-outline pw-btn--sm"
                      data-testid="share-cancel-invite-btn-{inv.inv}"
                      disabled={busy}
                      onclick={() => handleCancelInvite(inv.inv)}
                    >
                      撤回邀请
                    </button>
                  </div>
                {/each}
              </div>
            </div>
          {/if}
        {/if}
      </div>
    </div>
  </div>
{/if}

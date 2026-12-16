<script lang="ts">
  import Icon from "@1e9pw/ui-shared/components/Icon.svelte";
  import {
    formatTimeShort,
    type GroupSummary,
    type SharedGroupStatus,
    type StatusInfo
  } from "@1e9pw/ui-shared";
  import type { DesktopBridge } from "../lib/transport";
  import { LOCAL_ONLY_UPGRADE_HINT, memberSyncErrorText, shareRoleLabel } from "../lib/sharing";

  interface Props {
    open: boolean;
    inert?: boolean;
    group: GroupSummary | null;
    sharedStatus: SharedGroupStatus | undefined;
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
    onLeft: () => Promise<void>;
    onToast: (msg: string, countdownSecs?: number) => void;
  }

  let {
    open,
    inert = false,
    group,
    sharedStatus,
    status,
    bridge,
    askConfirm,
    onClose,
    onLeft,
    onToast
  }: Props = $props();

  let busy = $state(false);
  let errorBanner = $state<string | null>(null);

  async function handleLeave(forceLocal: boolean) {
    const sf = group?.shared_from;
    if (!group || !sf || busy) return;
    const ok = await askConfirm(
      forceLocal
        ? {
            title: `仅本机强制退出「${group.name}」？`,
            message:
              "仅在主人服务器永久下线无法连接时使用。本机未发送的修改会丢失，不会通知主人服务器（对方服务器上的访问令牌仍可能有效），也不会退出你的其他设备。",
            confirmLabel: "确认仅本机强制退出",
            danger: true
          }
        : {
            title: `退出共享分组「${group.name}」？`,
            message: `退出后将清除本机中「${group.name}」的共享数据，并在主人「${sf.owner_name}」的服务器上作废你的访问令牌。`,
            confirmLabel: "确认退出共享",
            danger: true
          }
    );
    if (!ok) return;

    busy = true;
    errorBanner = null;
    try {
      const res = await bridge.request({
        type: "share_leave",
        link_id: sf.link_id,
        force_local: forceLocal || undefined
      });
      if (res.type === "ok") {
        onToast(
          forceLocal
            ? `已仅在本机强制退出共享分组「${group.name}」`
            : `已退出共享分组「${group.name}」`
        );
        onClose();
        await onLeft();
      } else if (res.type === "error" || res.type === "denied") {
        errorBanner = res.message;
      }
    } catch (e: unknown) {
      errorBanner = e instanceof Error ? e.message : String(e);
    } finally {
      busy = false;
    }
  }
</script>

{#if open && group && group.shared_from}
  {@const sf = group.shared_from}
  <div class="pw-dialog-modal" {inert} data-testid="share-member-modal">
    <div class="pw-dialog-card pw-dialog-card--narrow" role="dialog" aria-modal="true" aria-labelledby="share-member-title">
      <div class="pw-dialog-head">
        <h2 id="share-member-title">
          <Icon name="folder_shared" size={18} />
          <span>共享分组「{group.name}」</span>
        </h2>
        <button type="button" class="pw-icon-btn" title="关闭" aria-label="关闭共享详情" onclick={onClose}>
          <Icon name="close" size={15} />
        </button>
      </div>

      <div class="pw-dialog-body">
        {#if errorBanner}
          <div class="pw-banner pw-banner--danger" data-testid="share-member-error">{errorBanner}</div>
        {/if}

        {#if sharedStatus?.local_only && status?.mode === "sync"}
          <div class="pw-banner pw-banner--amber" data-testid="share-member-local-only">
            {LOCAL_ONLY_UPGRADE_HINT}
          </div>
        {/if}

        {#if sharedStatus?.error}
          <div class="pw-banner pw-banner--danger" data-testid="share-member-sync-error">
            {sharedStatus.error === "token_revoked" ? "" : "同步出错："}{memberSyncErrorText(sharedStatus.error)}
          </div>
        {/if}

        {#if sf.rotating || sharedStatus?.rotating}
          <div class="pw-banner pw-banner--amber">
            主人正在为此分组换钥匙，当前暂时冻结写入，等待同步新钥匙后自动恢复。
          </div>
        {/if}

        <div class="pw-card" style="padding:12px;display:grid;grid-template-columns:auto 1fr;gap:6px 14px;font-size:var(--pw-text-sm)">
          <span style="color:var(--pw-ink-3)">共享来源</span>
          <strong>共享自 {sf.owner_name}</strong>
          <span style="color:var(--pw-ink-3)">我的权限</span>
          <span>
            <span class="pw-badge {sf.role === 'edit' ? 'pw-badge--primary' : 'pw-badge--neutral'}">
              {#if sf.role === "read"}<Icon name="lock" size={11} tone="current" />{/if}
              {shareRoleLabel(sf.role)}
            </span>
          </span>
          <span style="color:var(--pw-ink-3)">上次同步</span>
          <span class="pw-tabular">{formatTimeShort(sharedStatus?.last_sync_at)}</span>
          <span style="color:var(--pw-ink-3)">连接编号</span>
          <code class="pw-mono" style="font-size:var(--pw-text-xs)">{sf.link_id}</code>
        </div>

        <div style="font-size:var(--pw-text-xs);color:var(--pw-ink-3);line-height:1.55">
          {sf.role === "read"
            ? "只读成员可以查看、复制、自动填充和命令行引用本组条目，不能修改、删除或移动。"
            : "可编辑成员可以新建、修改和放进回收站；不能彻底删除、改分组设置、降低敏感度或开启 AI 可读。"}
        </div>

        <div style="display:flex;justify-content:space-between;align-items:center;gap:8px;flex-wrap:wrap;padding-top:4px;border-top:1px solid var(--pw-line)">
          <button
            type="button"
            class="pw-btn pw-btn--danger-outline pw-btn--sm"
            data-testid="share-force-leave-btn"
            disabled={busy}
            onclick={() => handleLeave(true)}
          >
            仅本机强制退出
          </button>
          <button
            type="button"
            class="pw-btn pw-btn--danger pw-btn--sm"
            data-testid="share-leave-btn"
            disabled={busy}
            onclick={() => handleLeave(false)}
          >
            <Icon name="leave" size={14} /> 退出共享
          </button>
        </div>
      </div>
    </div>
  </div>
{/if}

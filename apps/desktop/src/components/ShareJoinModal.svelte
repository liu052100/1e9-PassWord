<script lang="ts">
  import { untrack } from "svelte";
  import Icon from "@1e9pw/ui-shared/components/Icon.svelte";
  import {
    formatTimeShort,
    type ShareJoinState,
    type StatusInfo
  } from "@1e9pw/ui-shared";
  import type { DesktopBridge } from "../lib/transport";
  import {
    formatVerificationCode,
    joinStatusMeta,
    LOCAL_ONLY_UPGRADE_HINT,
    shareRoleLabel
  } from "../lib/sharing";

  interface Props {
    open: boolean;
    inert?: boolean;
    status: StatusInfo | null;
    bridge: DesktopBridge;
    onClose: () => void;
    onRefreshGlobal: () => Promise<void>;
    onJoinsChanged?: (joins: ShareJoinState[]) => void;
    onToast: (msg: string, countdownSecs?: number) => void;
  }

  let {
    open,
    inert = false,
    status,
    bridge,
    onClose,
    onRefreshGlobal,
    onJoinsChanged,
    onToast
  }: Props = $props();

  let inviteUrl = $state("");
  let memberName = $state("");
  let busy = $state(false);
  let errorBanner = $state<string | null>(null);
  let previewState = $state<ShareJoinState | null>(null);
  let activeJoins = $state<ShareJoinState[]>([]);
  let recentOutcome = $state<ShareJoinState | null>(null);

  const hasLocalOnlyShared = $derived(
    status?.mode === "sync" && Boolean(status?.shared_groups?.some((s) => s.local_only))
  );

  async function refreshActiveJoins() {
    try {
      const res = await bridge.request({ type: "share_joins" });
      if (res.type === "share_joins") {
        activeJoins = res.joins;
        onJoinsChanged?.(res.joins);
      }
    } catch {
      // ignore transient poll errors
    }
  }

  $effect(() => {
    const isOpen = open;
    untrack(() => {
      if (!isOpen) {
        inviteUrl = "";
        previewState = null;
        errorBanner = null;
        return;
      }
      if (!memberName.trim()) {
        memberName = status?.device_name?.trim() || "同事";
      }
      void refreshActiveJoins();
    });
  });

  // 弹窗打开且有进行中申请时每 3 秒自动轮询进度
  $effect(() => {
    if (!open) return;
    const pollable = activeJoins.filter((j) => joinStatusMeta(j).canPoll);
    if (pollable.length === 0) return;
    const timer = setInterval(() => {
      for (const j of pollable) {
        void pollJoinStatus(j.join_id, true);
      }
    }, 3000);
    return () => clearInterval(timer);
  });

  async function handlePreview() {
    if (busy) return;
    if (!inviteUrl.trim()) {
      errorBanner = "请先粘贴主人发来的完整邀请链接";
      return;
    }
    if (!memberName.trim()) {
      errorBanner = "请填写你的昵称（方便主人核对）";
      return;
    }
    busy = true;
    errorBanner = null;
    recentOutcome = null;
    try {
      const res = await bridge.request({
        type: "share_join",
        action: "preview",
        url: inviteUrl.trim(),
        member_name: memberName.trim()
      });
      if (res.type === "share_join_state") {
        previewState = res;
      } else if (res.type === "error" || res.type === "denied") {
        errorBanner = res.message;
      }
    } catch (e: unknown) {
      errorBanner = e instanceof Error ? e.message : String(e);
    } finally {
      busy = false;
    }
  }

  async function handleAcceptPreview() {
    if (!previewState || busy) return;
    busy = true;
    errorBanner = null;
    try {
      const res = await bridge.request({
        type: "share_join",
        action: "accept",
        join_id: previewState.join_id
      });
      if (res.type === "share_join_state") {
        inviteUrl = "";
        previewState = null;
        if (res.status === "submitting" || res.status === "waiting_owner" || res.status === "pending") {
          activeJoins = [res, ...activeJoins.filter((x) => x.join_id !== res.join_id)];
          onJoinsChanged?.(activeJoins);
        } else {
          recentOutcome = res;
        }
        onToast("已提交加入共享申请，正在等待主人上线确认");
      } else if (res.type === "error" || res.type === "denied") {
        errorBanner = res.message;
      }
    } catch (e: unknown) {
      errorBanner = e instanceof Error ? e.message : String(e);
    } finally {
      busy = false;
    }
  }

  async function pollJoinStatus(joinId: string, silent = false) {
    try {
      const res = await bridge.request({ type: "share_join_status", join_id: joinId });
      if (res.type !== "share_join_state") {
        if (!silent && (res.type === "error" || res.type === "denied")) {
          errorBanner = res.message;
        }
        return;
      }
      const meta = joinStatusMeta(res);
      if (res.status === "submitting" || res.status === "waiting_owner" || res.status === "pending") {
        activeJoins = activeJoins.map((x) => (x.join_id === joinId ? res : x));
        if (!activeJoins.some((x) => x.join_id === joinId)) {
          activeJoins = [res, ...activeJoins];
        }
        onJoinsChanged?.(activeJoins);
      } else {
        activeJoins = activeJoins.filter((x) => x.join_id !== joinId);
        onJoinsChanged?.(activeJoins);
        recentOutcome = res;
        if (meta.isApproved) {
          onToast(`已批准并加入共享分组「${res.group_name}」`);
          await onRefreshGlobal();
        }
      }
    } catch (e: unknown) {
      if (!silent) errorBanner = e instanceof Error ? e.message : String(e);
    }
  }

  async function handleCancelJoin(joinId: string) {
    if (busy) return;
    busy = true;
    errorBanner = null;
    try {
      const res = await bridge.request({
        type: "share_join",
        action: "cancel",
        join_id: joinId
      });
      if (res.type === "share_join_state") {
        activeJoins = activeJoins.filter((x) => x.join_id !== joinId);
        onJoinsChanged?.(activeJoins);
        recentOutcome = res;
        if (joinStatusMeta(res).isApproved) {
          onToast(`主人在取消前已批准，已加入「${res.group_name}」（可随时退出共享）`);
          await onRefreshGlobal();
        } else {
          onToast("已取消加入共享申请");
        }
      } else if (res.type === "error" || res.type === "denied") {
        errorBanner = res.message;
      }
    } finally {
      busy = false;
    }
  }
</script>

{#if open}
  <div class="pw-dialog-modal" {inert} data-testid="share-join-modal">
    <div class="pw-dialog-card pw-dialog-card--narrow" role="dialog" aria-modal="true" aria-labelledby="share-join-title">
      <div class="pw-dialog-head">
        <h2 id="share-join-title">
          <Icon name="share" size={18} />
          <span>加入共享分组</span>
        </h2>
        <div style="display:flex;gap:6px;align-items:center">
          <button type="button" class="pw-icon-btn" title="刷新申请进度" aria-label="刷新申请进度" onclick={refreshActiveJoins}>
            <Icon name="refresh" size={14} />
          </button>
          <button type="button" class="pw-icon-btn" title="关闭" aria-label="关闭加入共享窗口" onclick={onClose}>
            <Icon name="close" size={15} />
          </button>
        </div>
      </div>

      <div class="pw-dialog-body">
        {#if hasLocalOnlyShared}
          <div class="pw-banner pw-banner--amber" data-testid="share-local-only-banner">
            {LOCAL_ONLY_UPGRADE_HINT}
          </div>
        {/if}

        {#if errorBanner}
          <div class="pw-banner pw-banner--danger" data-testid="share-join-error">{errorBanner}</div>
        {/if}

        <!-- 粘贴链接与预览 -->
        <div class="pw-dialog-section">
          <h3>粘贴一次性邀请链接</h3>
          <div class="pw-card" style="padding:12px;display:flex;flex-direction:column;gap:10px">
            <div>
              <label class="pw-label" for="share-join-url">邀请链接（含 # 暗号片段）</label>
              <div class="pw-input-group">
                <input
                  id="share-join-url"
                  type="password"
                  autocomplete="off"
                  class="pw-input pw-mono"
                  data-testid="share-join-url-input"
                  disabled={busy}
                  bind:value={inviteUrl}
                  placeholder="https://vault.example.com/s#i=…&k=…&c=…"
                />
              </div>
            </div>
            <div style="display:flex;gap:8px;align-items:end">
              <div style="flex:1">
                <label class="pw-label" for="share-join-nickname">你的昵称（主人审批时可见）</label>
                <div class="pw-input-group">
                  <input
                    id="share-join-nickname"
                    type="text"
                    class="pw-input"
                    data-testid="share-join-name-input"
                    disabled={busy}
                    bind:value={memberName}
                    placeholder="例如：李四"
                  />
                </div>
              </div>
              <button
                type="button"
                class="pw-btn pw-btn--primary"
                data-testid="share-join-preview-btn"
                disabled={busy}
                onclick={handlePreview}
              >
                预览邀请
              </button>
            </div>
          </div>
        </div>

        <!-- 预览卡片：只显示主人名、分组名、权限，绝不显示核对码 -->
        {#if previewState}
          <div class="pw-card pw-card--high" data-testid="share-join-preview-card" style="padding:12px;display:flex;flex-direction:column;gap:10px">
            <div style="display:flex;justify-content:space-between;align-items:center;gap:8px">
              <strong style="font-size:var(--pw-text-md)">邀请预览（尚未占用邀请）</strong>
              <span class="pw-badge pw-badge--primary">{shareRoleLabel(previewState.role)}</span>
            </div>
            <div style="font-size:var(--pw-text-sm);display:grid;grid-template-columns:auto 1fr;gap:4px 12px">
              <span style="color:var(--pw-ink-3)">主人名称</span>
              <strong>{previewState.owner_name}</strong>
              <span style="color:var(--pw-ink-3)">共享分组</span>
              <strong>{previewState.group_name}</strong>
              <span style="color:var(--pw-ink-3)">授予权限</span>
              <span>{shareRoleLabel(previewState.role)}</span>
              <span style="color:var(--pw-ink-3)">有效期至</span>
              <span class="pw-tabular">{formatTimeShort(previewState.expires_at)}</span>
            </div>
            <div style="font-size:var(--pw-text-xs);color:var(--pw-ink-3)">
              点击「接受邀请」提交申请后，待主人上线公布随机数才会生成 6 位核对码。
            </div>
            <div style="display:flex;justify-content:flex-end;gap:8px">
              <button type="button" class="pw-btn pw-btn--outline pw-btn--sm" disabled={busy} onclick={() => (previewState = null)}>
                取消
              </button>
              <button
                type="button"
                class="pw-btn pw-btn--primary pw-btn--sm"
                data-testid="share-join-accept-btn"
                disabled={busy}
                onclick={handleAcceptPreview}
              >
                接受邀请
              </button>
            </div>
          </div>
        {/if}

        {#if recentOutcome}
          {@const meta = joinStatusMeta(recentOutcome)}
          <div
            class="pw-banner pw-banner--{meta.tone === 'primary' ? 'neutral' : meta.tone}"
            data-testid="share-join-outcome"
          >
            <strong>「{recentOutcome.group_name}」（共享自 {recentOutcome.owner_name}）：{meta.label}</strong>
            <div style="margin-top:4px">{meta.hint}</div>
          </div>
        {/if}

        <!-- 进行中的加入申请列表 -->
        <div class="pw-dialog-section" data-testid="share-joins-list">
          <h3>进行中的加入申请 ({activeJoins.length})</h3>
          {#if activeJoins.length === 0}
            <div class="pw-card" style="padding:12px;font-size:var(--pw-text-sm);color:var(--pw-ink-3)">
              暂无进行中的加入申请。重启或重新解锁后可在此找回待批准申请和核对码。
            </div>
          {:else}
            {#each activeJoins as item (item.join_id)}
              {@const meta = joinStatusMeta(item)}
              <div class="pw-card" data-testid="share-join-active-card" style="padding:12px;display:flex;flex-direction:column;gap:8px">
                <div style="display:flex;justify-content:space-between;align-items:center;gap:8px;flex-wrap:wrap">
                  <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap">
                    <strong>{item.group_name}</strong>
                    <span style="font-size:var(--pw-text-xs);color:var(--pw-ink-2)">共享自 {item.owner_name}</span>
                    <span class="pw-badge pw-badge--neutral">{shareRoleLabel(item.role)}</span>
                  </div>
                  <span class="pw-badge pw-badge--{meta.tone}" data-testid="share-join-status-badge">{meta.label}</span>
                </div>

                <div style="font-size:var(--pw-text-sm);color:var(--pw-ink-2)">{meta.hint}</div>

                {#if item.status === "pending"}
                  <div class="pw-share-code" data-testid="share-join-code">{formatVerificationCode(item.code)}</div>
                {/if}

                <div style="display:flex;justify-content:space-between;align-items:center;gap:8px;flex-wrap:wrap">
                  <span class="pw-tabular" style="font-size:var(--pw-text-xs);color:var(--pw-ink-3)">
                    过期：{formatTimeShort(item.expires_at)}
                  </span>
                  <div style="display:flex;gap:6px">
                    {#if meta.canPoll}
                      <button
                        type="button"
                        class="pw-btn pw-btn--outline pw-btn--sm"
                        data-testid="share-join-poll-btn"
                        disabled={busy}
                        onclick={() => pollJoinStatus(item.join_id)}
                      >
                        检查进度
                      </button>
                    {/if}
                    {#if meta.canCancel}
                      <button
                        type="button"
                        class="pw-btn pw-btn--danger-outline pw-btn--sm"
                        data-testid="share-join-cancel-btn"
                        disabled={busy}
                        onclick={() => handleCancelJoin(item.join_id)}
                      >
                        取消申请
                      </button>
                    {/if}
                  </div>
                </div>
              </div>
            {/each}
          {/if}
        </div>
      </div>
    </div>
  </div>
{/if}

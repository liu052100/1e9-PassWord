<script lang="ts">
  import Icon from "@1e9pw/ui-shared/components/Icon.svelte";
  import { formatTimeShort } from "@1e9pw/ui-shared";
  import {
    buildUpdateConfirmOptions,
    formatProgressValueText,
    formatStageAnnouncement,
    formatUpdateProgress,
    REPO_LABEL,
    REPO_URL,
    splitNotesParagraphs
  } from "../lib/update";
  import type { UpdateState } from "../lib/updateState.svelte";

  interface Props {
    update: UpdateState;
    hasUnsavedChanges?: boolean;
    askConfirm: (opts: {
      title: string;
      message: string;
      confirmLabel: string;
      cancelLabel?: string;
      danger?: boolean;
    }) => Promise<boolean>;
    onToast: (msg: string, countdownSecs?: number) => void;
    openRepo: () => Promise<void>;
    copy: (text: string) => Promise<void>;
  }

  let { update, hasUnsavedChanges = false, askConfirm, onToast, openRepo, copy }: Props = $props();

  async function handleOpenRepo() {
    try {
      await openRepo();
    } catch (e) {
      onToast(`打不开浏览器：${e instanceof Error ? e.message : String(e)}，可以复制链接后自己打开`);
    }
  }

  async function handleCopyRepo() {
    try {
      await copy(REPO_URL);
      onToast("已复制仓库链接");
    } catch (e) {
      onToast(`复制失败：${e instanceof Error ? e.message : String(e)}`);
    }
  }

  const currentVersion = $derived(update.info?.current ?? update.currentVersion);
  const notesParagraphs = $derived(splitNotesParagraphs(update.info?.notes));
  const formattedProgress = $derived(formatUpdateProgress(update.progress));
  const progressPercent = $derived(
    update.installStage === "done" ? 100 : formattedProgress.percent
  );
  const progressValueText = $derived(
    formatProgressValueText(update.installStage, progressPercent)
  );
  const installDisabled = $derived(update.checking || update.editingBlocked);
  const stageAnnouncement = $derived(formatStageAnnouncement(update.installStage));

  async function handleCheck() {
    const res = await update.check(false);
    if (!res) return;
    if (res.error) {
      onToast(`检查更新失败：${res.error}`);
    } else if (res.available && res.latest) {
      onToast(`发现新版本 v${res.latest}`);
    } else {
      onToast(`当前已是最新版本 v${res.current}`);
    }
  }

  function handleToggleAutoCheck(enabled: boolean) {
    const saved = update.setAutoCheck(enabled);
    const base = enabled ? "已开启自动检查更新" : "已关闭自动检查更新，仅手动点击时检查";
    onToast(saved ? base : `${base}（设置只在本次有效）`);
  }

  async function runInstall(expectedVersion: string) {
    const res = await update.install(expectedVersion);
    if (res.ok) {
      onToast("更新安装程序已启动，完成后请重新解锁密码库");
    } else if (res.versionChanged && res.message) {
      onToast(res.message);
    }
  }

  async function handleInstallClick() {
    const version = update.availableVersion;
    if (!version || installDisabled) return;
    const confirmed = await askConfirm(buildUpdateConfirmOptions(version, hasUnsavedChanges));
    if (!confirmed) return;
    await runInstall(version);
  }

  async function handleRetryInstall() {
    const version = update.availableVersion;
    if (!version || installDisabled) return;
    if (hasUnsavedChanges) {
      await handleInstallClick();
      return;
    }
    await runInstall(version);
  }
</script>

<h2 class="pw-card-title">关于与更新</h2>
<div class="pw-card pw-settings-card" data-testid="about-update-card">
  <div class="pw-setting-row">
    <div class="pw-about-head-info">
      <Icon name="logo" size={18} />
      <div style="min-width:0">
        <div class="pw-setting-label">
          <span>1e9-PassWord</span>
          <span class="pw-badge pw-badge--neutral pw-tabular" data-testid="update-current-version">
            {currentVersion ? `v${currentVersion}` : "—"}
          </span>
          {#if update.checking}
            <span class="pw-badge pw-badge--neutral" data-testid="update-status-badge">检查中…</span>
          {:else if update.availableVersion}
            <span class="pw-badge pw-badge--primary pw-tabular" data-testid="update-status-badge">
              有新版本 v{update.availableVersion}
            </span>
          {:else if update.checkError}
            <span class="pw-badge pw-badge--danger" data-testid="update-status-badge">检查失败</span>
          {:else if update.info}
            <span class="pw-badge pw-badge--ai" data-testid="update-status-badge">已是最新</span>
          {/if}
        </div>
        <div class="pw-setting-description pw-tabular" data-testid="update-last-checked">
          上次检查：{update.lastCheckedAt ? formatTimeShort(update.lastCheckedAt) : "尚未检查"}
        </div>
      </div>
    </div>
    <button
      type="button"
      class="pw-btn pw-btn--outline pw-btn--sm"
      data-testid="update-check-btn"
      disabled={update.checking || update.installing}
      onclick={handleCheck}
    >
      <Icon name="refresh" size={13} tone="current" />
      {update.checking ? "检查中…" : "检查更新"}
    </button>
  </div>

  {#if update.checkError}
    <div class="pw-about-block">
      <div class="pw-banner pw-banner--danger pw-about-error-row" role="alert" data-testid="update-check-error">
        <span>检查更新失败：{update.checkError}</span>
        <button
          type="button"
          class="pw-btn pw-btn--danger-outline pw-btn--sm"
          data-testid="update-check-retry-btn"
          disabled={update.checking || update.installing}
          onclick={handleCheck}
        >
          重试
        </button>
      </div>
    </div>
  {:else if update.info && !update.info.available}
    <div class="pw-about-block">
      <div class="pw-banner pw-banner--ai" data-testid="update-up-to-date">
        当前已是最新版本{currentVersion ? `（v${currentVersion}）` : ""}。
      </div>
    </div>
  {/if}

  <div class="pw-setting-row">
    <div class="pw-about-head-info">
      <Icon name="cloud" size={16} />
      <div style="min-width:0">
        <div class="pw-setting-label">
          <span>自动检查更新</span>
          <span
            class="pw-badge {update.autoCheck ? 'pw-badge--ai' : 'pw-badge--neutral'}"
            data-testid="update-auto-state"
          >
            {update.autoCheck ? "已开启" : "已关闭"}
          </span>
        </div>
        <div class="pw-setting-description">
          启动 10 秒后及此后每 24 小时查询 GitHub，同步模式还会查询同步服务器。不会上传密码库数据，接收请求的服务器能看到本机 IP 和当前版本号。
        </div>
      </div>
    </div>
    <label class="pw-switch" aria-label="自动检查更新开关">
      <input
        type="checkbox"
        data-testid="update-auto-switch"
        checked={update.autoCheck}
        onchange={(e) => handleToggleAutoCheck(e.currentTarget.checked)}
      />
      <span class="pw-switch-track"></span>
    </label>
  </div>

  <div class="pw-setting-row" data-testid="about-repo-row">
    <div class="pw-about-head-info">
      <Icon name="link" size={16} />
      <div style="min-width:0">
        <div class="pw-setting-label">
          <span>源代码</span>
          <span class="pw-badge pw-badge--neutral">MIT 开源</span>
        </div>
        <div class="pw-setting-description pw-about-repo" data-testid="about-repo-url">
          {REPO_LABEL}
        </div>
        <div class="pw-setting-description">问题反馈、更新记录和安装包都在这个 GitHub 仓库。</div>
      </div>
    </div>
    <div class="pw-about-repo-actions">
      <button
        type="button"
        class="pw-btn pw-btn--outline pw-btn--sm"
        data-testid="about-repo-copy-btn"
        onclick={handleCopyRepo}
      >
        <Icon name="copy" size={13} tone="current" />
        复制链接
      </button>
      <button
        type="button"
        class="pw-btn pw-btn--outline pw-btn--sm"
        data-testid="about-repo-open-btn"
        onclick={handleOpenRepo}
      >
        <Icon name="globe" size={13} tone="current" />
        打开
      </button>
    </div>
  </div>
</div>

{#if update.availableVersion}
  <h3 class="pw-card-title">可用更新</h3>
  <div class="pw-card pw-settings-card" data-testid="update-available-card">
    <div class="pw-setting-row">
      <div class="pw-about-head-info">
        <Icon name="download" size={16} />
        <div style="min-width:0">
          <div class="pw-setting-label">
            <span class="pw-tabular" data-testid="update-latest-version">新版本 v{update.availableVersion}</span>
            <span class="pw-badge pw-badge--primary">可安装</span>
          </div>
          <div class="pw-setting-description pw-tabular" data-testid="update-pub-date">
            发布时间：{update.info?.pub_date ? formatTimeShort(update.info.pub_date) : "未知"}
          </div>
        </div>
      </div>
      <button
        type="button"
        class="pw-btn pw-btn--primary pw-btn--sm"
        data-testid="update-install-btn"
        disabled={installDisabled}
        onclick={handleInstallClick}
      >
        <Icon name="download" size={13} tone="current" />
        {update.installing ? "更新中…" : update.installStage === "done" ? "安装已启动" : "更新"}
      </button>
    </div>

    {#if notesParagraphs.length > 0}
      <div class="pw-about-notes" data-testid="update-notes">
        <div class="pw-about-notes-title">更新说明</div>
        {#each notesParagraphs as para}
          <p class="pw-about-notes-para">{para}</p>
        {/each}
      </div>
    {/if}

    {#if update.installing || update.installStage === "done"}
      <div class="pw-about-progress" data-testid="update-progress-section">
        <div class="pw-about-progress-head">
          <span data-testid="update-install-stage">
            {update.installStage === "done" ? "安装程序已启动，正在完成更新…" : formattedProgress.label}
          </span>
          {#if update.installStage !== "done" && formattedProgress.detail}
            <span class="pw-tabular pw-about-progress-detail">{formattedProgress.detail}</span>
          {/if}
        </div>
        <span class="pw-sr-only" aria-live="polite" aria-atomic="true" data-testid="update-stage-live">
          {stageAnnouncement}
        </span>
        <div
          class="pw-progress-track"
          role="progressbar"
          aria-label="更新进度"
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={progressPercent ?? undefined}
          aria-valuetext={progressValueText}
          data-testid="update-progress-bar"
        >
          <div
            class="pw-progress-fill"
            class:is-indeterminate={progressPercent === null}
            style:width={progressPercent !== null ? `${progressPercent}%` : "35%"}
          ></div>
        </div>
      </div>
    {/if}

    {#if update.installWarnings.length > 0}
      <div class="pw-about-block">
        <div class="pw-banner pw-banner--amber" role="status" data-testid="update-install-warning">
          {#each update.installWarnings as warn}
            <div class="pw-about-warn-line">
              <Icon name="alert" size={14} tone="current" />
              <span>{warn}</span>
            </div>
          {/each}
        </div>
      </div>
    {/if}

    {#if update.installError}
      <div class="pw-about-block">
        <div class="pw-banner pw-banner--danger pw-about-error-row" role="alert" data-testid="update-install-error">
          <span>{update.installError}</span>
          <button
            type="button"
            class="pw-btn pw-btn--danger-outline pw-btn--sm"
            data-testid="update-install-retry-btn"
            disabled={installDisabled}
            onclick={handleRetryInstall}
          >
            重试
          </button>
        </div>
      </div>
    {/if}
  </div>
{/if}

<h3 class="pw-card-title">签名与校验</h3>
<div class="pw-card pw-about-note-card">
  <p class="pw-about-note">
    同步模式优先从同步服务器下载安装包，下载或验证失败时会从 GitHub Releases 重新下载。每次下载后都用内置公钥验证 minisign 签名，只有签名有效且版本与确认的新版一致时才会安装。
  </p>
</div>

<style>
  .pw-about-head-info {
    display: flex;
    align-items: flex-start;
    gap: 10px;
    min-width: 0;
  }
  .pw-about-block {
    padding: 10px 16px;
  }
  .pw-about-repo {
    color: var(--pw-ink);
    overflow-wrap: anywhere;
    user-select: text;
  }
  .pw-about-repo-actions {
    display: flex;
    gap: 8px;
    flex-shrink: 0;
  }
  .pw-about-error-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    flex-wrap: wrap;
  }
  .pw-about-warn-line {
    display: flex;
    align-items: flex-start;
    gap: 8px;
  }
  .pw-about-warn-line + .pw-about-warn-line {
    margin-top: 6px;
  }
  .pw-about-notes {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .pw-about-notes-title {
    font-size: var(--pw-text-sm);
    font-weight: 600;
    color: var(--pw-subtle);
  }
  .pw-about-notes-para {
    margin: 0;
    font-size: var(--pw-text-sm);
    color: var(--pw-ink);
    line-height: 1.65;
    white-space: pre-line;
    overflow-wrap: anywhere;
  }
  .pw-about-progress {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .pw-about-progress-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    font-size: var(--pw-text-sm);
    color: var(--pw-ink);
  }
  .pw-about-progress-detail {
    color: var(--pw-subtle);
    font-size: var(--pw-text-xs);
  }
  .pw-about-note-card {
    padding: 12px 16px;
  }
  .pw-about-note {
    margin: 0;
    font-size: var(--pw-text-sm);
    color: var(--pw-muted);
    line-height: 1.6;
  }
  .pw-sr-only {
    position: absolute;
    width: 1px;
    height: 1px;
    padding: 0;
    margin: -1px;
    overflow: hidden;
    clip: rect(0, 0, 0, 0);
    white-space: nowrap;
    border: 0;
  }
</style>

<script lang="ts">
  import { artUrl } from "../lib/art";
  import {
    defaultBackupDirLabel,
    evaluatePasswordStrength,
    type InitResult,
    type JoinState,
    type Mode
  } from "@1e9pw/ui-shared";

  interface Props {
    onInitSubmit: (params: {
      password: string;
      mode: Mode;
      serverUrl: string;
      setupCode: string;
      deviceName: string;
    }) => Promise<InitResult | null>;
    onJoinSubmit: (params: {
      serverUrl: string;
      secretKey: string;
      password: string;
      deviceName: string;
    }) => Promise<JoinState | null>;
    onPollJoin: () => Promise<JoinState | null>;
    onCopySecretText: (text: string, label: string) => void;
    onPrintEmergencyKit: (kit: { accountId: string; secretKey: string; mode: Mode; serverUrl?: string | null }) => void;
    onFinishIntoVault: () => void;
  }

  let {
    onInitSubmit,
    onJoinSubmit,
    onPollJoin,
    onCopySecretText,
    onPrintEmergencyKit,
    onFinishIntoVault
  }: Props = $props();

  let flowTab = $state<"init" | "join">("init");
  let setupMode = $state<Mode>("local");
  let serverUrl = $state("");
  let setupCode = $state("");
  let deviceName = $state("");

  // 主密码绝不预填（以前预填了公开的演示密码，一路点“完成”就会用它建库）
  let password = $state("");
  let confirmPassword = $state("");
  let showPassword = $state(false);
  // 必须由用户在真正拿到额外密钥之后亲手勾选
  let kitSavedChecked = $state(false);
  let busy = $state(false);
  let errorMsg = $state("");

  let initResult = $state<InitResult | null>(null);

  // 加入已有服务器 (pw join)
  let joinServerUrl = $state("");
  let joinSecretKey = $state("");
  let joinPassword = $state("");
  let joinState = $state<JoinState | null>(null);

  const strength = $derived(evaluatePasswordStrength(password));
  // 额外密钥只显示 agent 真正生成的那一份；初始化之前没有任何“示例密钥”，避免用户抄下或打印假密钥
  const displayedSecretKey = $derived(initResult?.secret_key ?? null);
  const todayLabel = new Date().toISOString().slice(0, 10);

  async function ensureInitialized(): Promise<InitResult | null> {
    if (initResult) return initResult;
    errorMsg = "";
    if (password.trim().length < 8) {
      errorMsg = "主密码长度建议不少于 8 位字符";
      return null;
    }
    if (password !== confirmPassword) {
      errorMsg = "两次输入的主密码不一致";
      return null;
    }
    if (setupMode === "sync" && (!serverUrl.trim() || !setupCode.trim())) {
      errorMsg = "连接服务器模式需要填写服务器地址与一次性初始化码";
      return null;
    }
    busy = true;
    try {
      const res = await onInitSubmit({
        password,
        mode: setupMode,
        serverUrl: serverUrl.trim(),
        setupCode: setupCode.trim(),
        deviceName: deviceName.trim()
      });
      if (res) {
        initResult = res;
      }
      return res;
    } catch (e: unknown) {
      errorMsg = e instanceof Error ? e.message : String(e);
      return null;
    } finally {
      busy = false;
    }
  }

  async function handleExportEmergencyKit() {
    const res = await ensureInitialized();
    // 初始化失败就不打印：绝不能打印出一张不是自己的额外密钥的应急卡
    if (!res) return;
    onPrintEmergencyKit({
      accountId: res.account_id,
      secretKey: res.secret_key,
      mode: res.mode,
      serverUrl: setupMode === "sync" ? serverUrl : null
    });
  }

  async function handleCopySecretKey() {
    const res = await ensureInitialized();
    if (!res) return;
    onCopySecretText(res.secret_key, "128 位额外密钥");
  }

  async function handleFinishSetup() {
    if (!initResult) {
      errorMsg = "请先生成额外密钥并导出或抄写保存应急卡";
      return;
    }
    if (!kitSavedChecked) {
      errorMsg = "请先导出或打印保存应急卡，并勾选确认框";
      return;
    }
    onFinishIntoVault();
  }

  async function handleStartJoin() {
    errorMsg = "";
    if (!joinServerUrl.trim() || !joinSecretKey.trim() || !joinPassword.trim()) {
      errorMsg = "请完整填写服务器地址、应急卡上的 128 位额外密钥与主密码";
      return;
    }
    busy = true;
    try {
      const st = await onJoinSubmit({
        serverUrl: joinServerUrl.trim(),
        secretKey: joinSecretKey.trim(),
        password: joinPassword,
        deviceName: deviceName.trim()
      });
      joinState = st;
      if (st?.status === "approved") {
        onFinishIntoVault();
      }
    } catch (e: unknown) {
      errorMsg = e instanceof Error ? e.message : String(e);
    } finally {
      busy = false;
    }
  }

  async function handleCheckJoinStatus() {
    busy = true;
    try {
      const st = await onPollJoin();
      if (st) {
        joinState = st;
        if (st.status === "approved") {
          onFinishIntoVault();
        }
      }
    } catch (e: unknown) {
      errorMsg = e instanceof Error ? e.message : String(e);
    } finally {
      busy = false;
    }
  }
  const welcomeArt = artUrl("welcome");
</script>

<div class="pw-setup-grid pw-no-print">
  <!-- 左岛：选模式 + 设主密码（或加入已有服务器） -->
  <section class="pw-island" style="padding:10px 12px;display:flex;flex-direction:column;gap:12px">
    <div style="display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap">
      {#if welcomeArt}
        <img class="pw-art" src={welcomeArt} alt="" width="150" style="margin:-6px -4px -6px -8px" />
      {/if}
      <div style="flex:1;min-width:240px">
        <span class="pw-badge pw-badge--primary">端到端零明文 · 本机加解密</span>
        <h1 style="margin:6px 0 2px;font-size:var(--pw-text-xl)">
          欢迎使用 1e9-PassWord
        </h1>
        <p style="margin:0;font-size:var(--pw-text-sm);color:var(--pw-ink-2)">
          不到一分钟完成建库。本地模式与同步模式使用完全一致的加密数据格式，日后可随时无损切换。
        </p>
      </div>
      <div class="pw-segmented" role="tablist" aria-label="新建或加入已有服务器">
        <button
          type="button"
          class="pw-segmented-btn {flowTab === 'init' ? 'is-active' : ''}"
          onclick={() => { flowTab = "init"; errorMsg = ""; }}
        >
          新建密码库
        </button>
        <button
          type="button"
          class="pw-segmented-btn {flowTab === 'join' ? 'is-active' : ''}"
          onclick={() => { flowTab = "join"; errorMsg = ""; }}
        >
          加入已有服务器
        </button>
      </div>
    </div>

    {#if flowTab === "init"}
      <div>
        <div style="display:flex;align-items:center;gap:10px;margin-bottom:8px">
          <span class="pw-step-num">1</span>
          <strong style="font-size:var(--pw-text-md)">选择运行与存储模式</strong>
        </div>
        <div class="pw-mode-choices" role="radiogroup" aria-label="选择运行模式">
          <button
            type="button"
            class="pw-card pw-mode-card {setupMode === 'local' ? 'is-selected' : ''}"
            role="radio"
            aria-checked={setupMode === "local"}
            data-testid="setup-mode-local"
            onclick={() => (setupMode = "local")}
          >
            <div style="display:flex;justify-content:space-between;align-items:center;gap:6px;width:100%">
              <strong style="font-size:var(--pw-text-base)">仅本地使用</strong>
              <span class="pw-badge pw-badge--ai">推荐 · 无需服务器</span>
            </div>
            <div style="font-size:var(--pw-text-sm);color:var(--pw-ink-2)">
              密文仅存本机 SQLite。默认开启本地自动加密备份（保留最近 30 份），换电脑可用备份迁移。
            </div>
          </button>

          <button
            type="button"
            class="pw-card pw-mode-card {setupMode === 'sync' ? 'is-selected' : ''}"
            role="radio"
            aria-checked={setupMode === "sync"}
            data-testid="setup-mode-sync"
            onclick={() => (setupMode = "sync")}
          >
            <div style="display:flex;justify-content:space-between;align-items:center;gap:6px;width:100%">
              <strong style="font-size:var(--pw-text-base)">连接我的服务器</strong>
              <span class="pw-badge pw-badge--neutral">多设备同步</span>
            </div>
            <div style="font-size:var(--pw-text-sm);color:var(--pw-ink-2)">
              连接自建 <code class="pw-mono">pw-server</code> 同步密文（服务端看不到标题、网址与任何明文）。
            </div>
          </button>
        </div>

        {#if setupMode === "sync"}
          <div
            class="pw-card"
            style="display:flex;flex-direction:column;gap:9px;margin-top:10px;padding:12px 14px;border-color:var(--pw-primary-border)"
          >
            <div style="display:flex;justify-content:space-between;align-items:center">
              <strong style="font-size:var(--pw-text-sm)">自建同步服务端配置（首台设备初始化）</strong>
              <span class="pw-badge pw-badge--primary">pw-server init 一次性初始化码</span>
            </div>
            <div class="pw-input-group">
              <input
                type="url"
                class="pw-input"
                bind:value={serverUrl}
                placeholder="https://vault.example.com"
                aria-label="服务器地址"
              />
            </div>
            <div class="pw-input-group">
              <input
                type="text"
                class="pw-input"
                bind:value={setupCode}
                placeholder="输入 pw-server init 生成的一次性初始化码"
                aria-label="一次性初始化码"
              />
            </div>
          </div>
        {/if}
      </div>

      <div>
        <div style="display:flex;align-items:center;gap:10px;margin-bottom:8px">
          <span class="pw-step-num">2</span>
          <strong style="font-size:var(--pw-text-md)">设置主密码</strong>
          <span class="pw-badge pw-badge--amber">忘记主密码无法找回</span>
        </div>
        <div style="display:grid;grid-template-columns:1fr 1fr;gap:10px">
          <div>
            <label for="setup-mp-1" style="font-size:var(--pw-text-sm);font-weight:600;color:var(--pw-ink-2);padding-left:6px">
              主密码
            </label>
            <div class="pw-input-group {errorMsg ? 'is-error' : ''}" style="margin-top:4px">
              <input
                id="setup-mp-1"
                type={showPassword ? "text" : "password"}
                class="pw-input"
                bind:value={password}
                autocomplete="new-password"
              />
              <button
                type="button"
                class="pw-btn pw-btn--glass pw-btn--sm"
                onclick={() => (showPassword = !showPassword)}
              >
                {showPassword ? "隐藏" : "显示"}
              </button>
            </div>
          </div>
          <div>
            <label for="setup-mp-2" style="font-size:var(--pw-text-sm);font-weight:600;color:var(--pw-ink-2);padding-left:6px">
              确认主密码
            </label>
            <div class="pw-input-group {errorMsg ? 'is-error' : ''}" style="margin-top:4px">
              <input
                id="setup-mp-2"
                type={showPassword ? "text" : "password"}
                class="pw-input"
                bind:value={confirmPassword}
                autocomplete="new-password"
              />
            </div>
          </div>
        </div>
        <div
          style="display:grid;grid-template-columns:repeat(4,1fr);gap:6px;margin-top:8px"
          aria-label="密码强度：{strength.label}"
        >
          {#each [1, 2, 3, 4] as seg}
            <span
              style="height:5px;border-radius:99px;background:{seg <= strength.score ? 'var(--pw-ai)' : 'var(--pw-line-subtle)'}"
            ></span>
          {/each}
        </div>
        <p style="margin:6px 0 0;font-size:var(--pw-text-sm);color:var(--pw-ink-2)">
          Argon2id 内存硬化派生 + 128 位额外密钥双重保护。解锁一次后有效至本机关机或手动锁定。
        </p>
        {#if errorMsg}
          <p class="pw-error-msg" role="alert">{errorMsg}</p>
        {/if}
      </div>

      <div class="pw-card" style="padding:11px 14px;display:flex;align-items:center;justify-content:space-between;gap:12px">
        <div>
          <div style="font-size:var(--pw-text-xs);font-weight:600;color:var(--pw-ink-3)">
            本地自动加密备份（两种模式均默认开启）
          </div>
          <div class="pw-mono" style="font-size:var(--pw-text-sm);color:var(--pw-ink-1)">
            {defaultBackupDirLabel()}（保留最近 30 份）
          </div>
        </div>
        <span class="pw-badge pw-badge--ai">已启用</span>
      </div>
    {:else}
      <!-- 加入已有服务器（配对码流程） -->
      <div style="display:flex;flex-direction:column;gap:12px">
        <div style="display:flex;align-items:center;gap:10px">
          <span class="pw-step-num">1</span>
          <strong style="font-size:var(--pw-text-md)">输入已有服务器与应急卡额外密钥 (pw join)</strong>
        </div>
        <div>
          <label for="join-srv" style="font-size:var(--pw-text-sm);font-weight:600;color:var(--pw-ink-2);padding-left:6px">
            同步服务器地址
          </label>
          <div class="pw-input-group" style="margin-top:4px">
            <input id="join-srv" type="url" class="pw-input" bind:value={joinServerUrl} placeholder="https://vault.example.com" />
          </div>
        </div>
        <div>
          <label for="join-sk" style="font-size:var(--pw-text-sm);font-weight:600;color:var(--pw-ink-2);padding-left:6px">
            128 位额外密钥（见离线应急卡 A1-...）
          </label>
          <div class="pw-input-group" style="margin-top:4px">
            <input
              id="join-sk"
              type="text"
              class="pw-input pw-mono"
              bind:value={joinSecretKey}
              placeholder="A1-XXXXXX-XXXXXX-XXXXX-XXXXX-XXXXX-XXXXX"
            />
          </div>
        </div>
        <div style="display:grid;grid-template-columns:1fr 1fr;gap:10px">
          <div>
            <label for="join-pw" style="font-size:var(--pw-text-sm);font-weight:600;color:var(--pw-ink-2);padding-left:6px">
              主密码
            </label>
            <div class="pw-input-group" style="margin-top:4px">
              <input id="join-pw" type="password" class="pw-input" bind:value={joinPassword} placeholder="输入主密码" />
            </div>
          </div>
          <div>
            <label for="join-dev" style="font-size:var(--pw-text-sm);font-weight:600;color:var(--pw-ink-2);padding-left:6px">
              本设备显示名
            </label>
            <div class="pw-input-group" style="margin-top:4px">
              <input id="join-dev" type="text" class="pw-input" bind:value={deviceName} placeholder="留空则用本机名" />
            </div>
          </div>
        </div>
        {#if errorMsg}
          <p class="pw-error-msg" role="alert">{errorMsg}</p>
        {/if}
        <button
          type="button"
          class="pw-btn pw-btn--primary"
          disabled={busy}
          onclick={handleStartJoin}
        >
          {busy ? "正在发起设备配对…" : "获取 6 位配对码 →"}
        </button>
      </div>
    {/if}
  </section>

  <!-- 右岛：应急卡生成与打印（或配对码等待批准） -->
  <aside class="pw-island" style="padding:10px 12px;display:flex;flex-direction:column;justify-content:space-between;gap:12px">
    {#if flowTab === "init"}
      <div>
        <div style="display:flex;align-items:center;gap:10px;margin-bottom:8px">
          <span class="pw-step-num">3</span>
          <strong style="font-size:var(--pw-text-md)">生成并保存离线应急卡</strong>
        </div>
        <p style="margin:0 0 14px;font-size:var(--pw-text-base);color:var(--pw-ink-2)">
          下方 128 位额外密钥仅保存在你的设备与这张应急卡上（琥珀色标记表示最高机密）。迁移备份或重装系统时必须同时拥有<strong>主密码 + 额外密钥</strong>。
        </p>

        <div class="pw-card pw-card--high" style="padding:18px;display:flex;flex-direction:column;gap:11px">
          <div style="display:flex;justify-content:space-between;align-items:center">
            <strong style="font-size:var(--pw-text-base)">
              1e9-PassWord 离线应急卡{initResult ? "（已生成）" : ""}
            </strong>
            <span class="pw-badge pw-badge--amber">高敏机密 · 离线保存</span>
          </div>
          <div>
            <div style="font-size:var(--pw-text-xs);font-weight:600;color:var(--pw-ink-3);margin-bottom:4px">
              128 位额外密钥 (Secret Key)
            </div>
            <div
              data-testid="emergency-secret-key"
              class="pw-mono pw-tabular"
              style="padding:9px 12px;border-radius:var(--pw-radius-control);background:var(--pw-glass-input-bg);border:1px solid var(--pw-amber-border);font-size:var(--pw-text-base);font-weight:600;color:var(--pw-amber-text);text-align:center;word-break:break-all"
            >
              {#if displayedSecretKey}
                {displayedSecretKey}
              {:else}
                <span style="color:var(--pw-ink-2)">设置主密码后点下方按钮生成（由 pw agent 随机生成，只显示这一次）</span>
              {/if}
            </div>
          </div>
          <div style="display:flex;flex-direction:column;gap:6px;font-size:var(--pw-text-sm)">
            <div style="display:flex;justify-content:space-between;border-bottom:1px solid var(--pw-line-subtle);padding-bottom:5px">
              <span style="color:var(--pw-ink-3)">运行模式</span>
              <strong>
                {setupMode === "sync"
                  ? `同步模式 · ${serverUrl}`
                  : "仅本地使用（无需服务器 · 默认开启本地自动备份）"}
              </strong>
            </div>
            <div style="display:flex;justify-content:space-between;border-bottom:1px solid var(--pw-line-subtle);padding-bottom:5px">
              <span style="color:var(--pw-ink-3)">建库终端</span>
              <strong class="pw-tabular">{todayLabel}{deviceName.trim() ? ` · ${deviceName.trim()}` : ""}</strong>
            </div>
            <div style="display:flex;justify-content:space-between">
              <span style="color:var(--pw-ink-3)">主密码手写栏</span>
              <span style="color:var(--pw-ink-2);font-style:italic">［打印后手写填写，勿存明文电子档］</span>
            </div>
          </div>
          <div style="display:flex;gap:8px;margin-top:2px">
            <button
              type="button"
              class="pw-btn pw-btn--amber pw-btn--sm"
              style="flex:1"
              disabled={busy}
              data-testid="export-kit-btn"
              onclick={handleExportEmergencyKit}
            >
              {initResult ? "导出应急卡 PDF 并打印" : "生成额外密钥并打印应急卡"}
            </button>
            <button
              type="button"
              class="pw-btn pw-btn--glass pw-btn--sm"
              disabled={busy || !initResult}
              onclick={handleCopySecretKey}
            >
              复制密钥
            </button>
          </div>
        </div>
      </div>

      <div style="display:flex;flex-direction:column;gap:12px">
        <label style="display:flex;align-items:flex-start;gap:9px;font-size:var(--pw-text-base);cursor:pointer">
          <input
            type="checkbox"
            data-testid="kit-saved-checkbox"
            disabled={!initResult}
            bind:checked={kitSavedChecked}
            style="margin-top:3px;accent-color:var(--pw-primary)"
          />
          <span>我已导出或打印保存应急卡，知晓遗忘主密码或丢失额外密钥将无法找回数据。</span>
        </label>
        <button
          type="button"
          class="pw-btn pw-btn--primary"
          style="width:100%;padding:7px 14px"
          data-testid="finish-setup-btn"
          disabled={busy}
          onclick={handleFinishSetup}
        >
          {busy ? "正在建库并派生密钥…" : "完成初始化并进入密码库 →"}
        </button>
      </div>
    {:else}
      <div style="display:flex;flex-direction:column;gap:14px">
        <div style="display:flex;align-items:center;gap:10px">
          <span class="pw-step-num">2</span>
          <strong style="font-size:var(--pw-text-md)">在已登录设备上批准 6 位配对码</strong>
        </div>
        {#if joinState?.pairing_code}
          <div class="pw-card pw-card--high" style="padding:20px;text-align:center;display:flex;flex-direction:column;gap:10px">
            <span class="pw-badge pw-badge--amber" style="align-self:center">待已有设备批准 · 10 分钟内有效</span>
            <div class="pw-mono pw-tabular" style="font-size:30px;font-weight:600;color:var(--pw-amber-text)">
              {joinState.pairing_code}
            </div>
            <p style="margin:0;font-size:var(--pw-text-sm);color:var(--pw-ink-2)">
              请在已登录的桌面程序「设备管理」中输入上方 6 位配对码，或执行 <code class="pw-mono">pw device approve {joinState.pairing_code}</code>。
            </p>
            <button
              type="button"
              class="pw-btn pw-btn--primary"
              disabled={busy}
              onclick={handleCheckJoinStatus}
            >
              {busy ? "正在查询批准状态…" : "已在其他设备批准，立即完成同步 →"}
            </button>
          </div>
        {:else}
          <div class="pw-card" style="padding:18px;font-size:var(--pw-text-base);color:var(--pw-ink-2);line-height:1.6">
            填写左侧服务器地址、额外密钥与主密码后，服务端将生成一次性 <strong>6 位配对码</strong>。原有设备核对配对码批准后，本机将自动拉取全量密文并完成解锁。
          </div>
        {/if}
      </div>
      <div style="font-size:var(--pw-text-sm);color:var(--pw-ink-3)">
        若所有设备均已丢失，可登录服务器执行 <code class="pw-mono">pw-server device approve &lt;配对码&gt;</code> 批准恢复。
      </div>
    {/if}
  </aside>
</div>

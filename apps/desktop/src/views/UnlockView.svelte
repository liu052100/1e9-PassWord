<script lang="ts">
  import Icon from "@1e9pw/ui-shared/components/Icon.svelte";
  import { confirmMethodLabel, type StatusInfo } from "@1e9pw/ui-shared";
  import { artUrl } from "../lib/art";

  const art = artUrl("unlock");

  interface Props {
    status: StatusInfo | null;
    onUnlock: (password: string) => Promise<string | null>;
  }

  let { status, onUnlock }: Props = $props();

  let password = $state("");
  let showPassword = $state(false);
  let busy = $state(false);
  let errorMsg = $state("");

  const modeSubtitle = $derived(
    status?.mode === "sync"
      ? `已连接服务器同步 (${status.server_url ?? "自建服务端"}) · 本地自动备份已开启`
      : "仅本地模式（无需服务器） · 自动备份保留 30 份"
  );


  async function handleSubmit(e: SubmitEvent) {
    e.preventDefault();
    errorMsg = "";
    if (!password.trim()) {
      errorMsg = "请输入主密码";
      return;
    }
    busy = true;
    try {
      const err = await onUnlock(password);
      if (err) {
        errorMsg = err;
      } else {
        password = "";
      }
    } finally {
      busy = false;
    }
  }
</script>

<div class="pw-unlock-stage pw-no-print">
  <section class="pw-island pw-unlock-card" aria-labelledby="unlock-heading">
    {#if art}
      <img class="pw-art" src={art} alt="" width="260" style="margin:0 auto 10px" />
    {:else}
      <div class="pw-unlock-crest">
        <Icon name="lock" size={26} tone="orange" />
      </div>
    {/if}

    <h1 id="unlock-heading" style="margin:0 0 4px;font-size:var(--pw-text-2xl)">
      密码库已锁定
    </h1>
    <p style="margin:0 0 14px;font-size:var(--pw-text-sm);color:var(--pw-ink-2)">
      {modeSubtitle}
    </p>

    <div
      class="pw-card"
      style="display:inline-flex;align-items:center;gap:8px;padding:3px 10px;margin-bottom:16px;font-size:var(--pw-text-xs);color:var(--pw-ink-2)"
    >
      <span class="pw-dot"></span>
      <span>
        本机额外密钥已就绪（只需输入主密码）
      </span>
    </div>

    <!-- 规格要求：只用主密码解锁，不做 Windows Hello 解锁按钮（Hello 仅用于高敏感读取确认） -->
    <form onsubmit={handleSubmit} style="display:flex;flex-direction:column;gap:10px;text-align:left">
      <label for="master-password-input" class="pw-label" style="margin:0">
        输入主密码解锁 pw agent
      </label>
      <div>
        <div class="pw-input-group {errorMsg ? 'is-error' : ''}" aria-invalid={Boolean(errorMsg)}>
          <input
            id="master-password-input"
            data-testid="unlock-password-input"
            type={showPassword ? "text" : "password"}
            class="pw-input"
            bind:value={password}
            placeholder="输入主密码…"
            autocomplete="current-password"
          />
          <button
            type="button"
            class="pw-btn pw-btn--glass pw-btn--sm"
            onclick={() => (showPassword = !showPassword)}
          >
            {showPassword ? "隐藏" : "显示"}
          </button>
        </div>
        {#if errorMsg}
          <p class="pw-error-msg" role="alert">{errorMsg}</p>
        {/if}
      </div>
      <button
        type="submit"
        data-testid="unlock-submit-btn"
        class="pw-btn pw-btn--primary"
        style="width:100%;padding:7px 14px"
        disabled={busy}
      >
        {busy ? "正在派生密钥并解锁…" : "使用主密码解锁"}
      </button>
    </form>
  </section>

  <section class="pw-island pw-policy-grid" aria-label="锁定状态说明" style="background:transparent">
    <div>
      <strong style="display:block;margin-bottom:2px;color:var(--pw-ink-1);font-size:var(--pw-text-sm)">内存安全擦除</strong>
      <span style="font-size:var(--pw-text-xs);color:var(--pw-ink-3)">
        主密钥已从 <code class="pw-mono">pw agent</code> 擦除；CLI、MCP 与 SSH 代理暂停响应。
      </span>
    </div>
    <div>
      <strong style="display:block;margin-bottom:2px;color:var(--pw-ink-1);font-size:var(--pw-text-sm)">一次解锁长效保持</strong>
      <span style="font-size:var(--pw-text-xs);color:var(--pw-ink-3)">
        解锁后持续有效至<strong>关机或手动锁定</strong>；睡眠与锁屏不重复弹框。
      </span>
    </div>
    <div>
      <strong style="display:block;margin-bottom:2px;color:var(--pw-ink-1);font-size:var(--pw-text-sm)">高敏感每次确认</strong>
      <span style="font-size:var(--pw-text-xs);color:var(--pw-ink-3)">
        左侧带琥珀色竖条的高敏感条目每次读取仍需 {confirmMethodLabel()} 确认。
      </span>
    </div>
  </section>
</div>

<script lang="ts">
  import Icon from "@1e9pw/ui-shared/components/Icon.svelte";
  import { artUrl } from "../lib/art";

  const art = artUrl("offline");

  interface Props {
    pipePath: string;
    starting: boolean;
    errorMessage: string;
    onStart: () => void;
    onRetry: () => void;
  }

  let { pipePath, starting, errorMessage, onStart, onRetry }: Props = $props();
</script>

<div class="pw-unlock-stage">
  <section class="pw-island pw-unlock-card" aria-labelledby="offline-heading">
    {#if art}
      <img class="pw-art" src={art} alt="" width="260" style="margin:0 auto 10px" />
    {:else}
      <div class="pw-unlock-crest pw-unlock-crest--amber">
        <Icon name="plug" size={26} tone="yellow" />
      </div>
    {/if}

    <h1 id="offline-heading" style="margin:0 0 6px;font-size:var(--pw-text-2xl)">
      后台程序未运行
    </h1>
    <p style="margin:0 0 14px;font-size:var(--pw-text-sm);color:var(--pw-ink-2)">
      桌面程序本身不保管主密钥。未能连接到本机 <code class="pw-mono">pw agent</code>（<code class="pw-mono">{pipePath}</code>），请点击下方按钮启动后台代理。
    </p>

    {#if errorMessage}
      <div
        class="pw-card"
        role="alert"
        style="padding:8px 12px;margin-bottom:12px;text-align:left;border-color:var(--pw-danger-border);background:var(--pw-danger-soft);color:var(--pw-danger-text);font-size:var(--pw-text-sm)"
      >
        <strong>启动说明：</strong>{errorMessage}
      </div>
    {/if}

    <div style="display:flex;flex-direction:column;gap:8px">
      <button
        type="button"
        class="pw-btn pw-btn--primary"
        style="width:100%;padding:7px 14px"
        disabled={starting}
        onclick={onStart}
      >
        {starting ? "正在启动 pw agent --detach…" : "启动后台程序 (pw agent)"}
      </button>
      <button
        type="button"
        class="pw-btn pw-btn--glass"
        style="width:100%;padding:6px 14px"
        disabled={starting}
        onclick={onRetry}
      >
        重新检测连接
      </button>
    </div>
  </section>
</div>

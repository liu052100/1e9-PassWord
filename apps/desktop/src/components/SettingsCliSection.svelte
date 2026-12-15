<script lang="ts">
  import Icon from "@1e9pw/ui-shared/components/Icon.svelte";
  import { aiRules, cliCommands, pwToml, runExample } from "../lib/accessGuide";
  import type { ChannelState } from "../lib/channelState.svelte";

  interface Props {
    channel: ChannelState;
    copy: (text: string) => Promise<void>;
    onToggleChannel: (which: "cli" | "mcp", box: HTMLInputElement) => Promise<void>;
    onToast: (msg: string) => void;
  }

  let { channel, copy, onToggleChannel, onToast }: Props = $props();

  async function copySnippet(text: string, label: string) {
    try {
      await copy(text);
      onToast(`已复制${label}`);
    } catch (e: unknown) {
      onToast(`复制失败：${e instanceof Error ? e.message : String(e)}`);
    }
  }
</script>

<h2 class="pw-card-title">命令行（pw 命令）</h2>
<div class="pw-card pw-settings-card">
  {#if channel.unknown}
    <div class="pw-banner pw-banner--amber" role="alert" data-testid="channel-unknown">
      状态未知：没能从 pw agent 读到当前开关状态，下面显示的是最后一次确认的值。可点顶部刷新重试。
    </div>
  {/if}
  {#if channel.settings}
    <div class="pw-setting-row">
      <div class="pw-cli-head-info">
        <Icon name="ssh_key" size={16} />
        <div style="min-width:0">
          <div class="pw-setting-label">
            <span>命令行接入</span>
            <span
              class="pw-badge {channel.unknown ? 'pw-badge--amber' : channel.settings.cli ? 'pw-badge--ai' : 'pw-badge--neutral'}"
              data-testid="channel-cli-state"
            >
              {channel.unknown ? "状态未知" : channel.settings.cli ? "已开启" : "已关闭"}
            </span>
          </div>
          <div class="pw-setting-description">
            只对这台电脑生效。关闭后 pw run、pw get 等命令都不能用（pw status、pw lock 仍可用），AI 也不能借命令行读密码。
          </div>
        </div>
      </div>
      <label class="pw-switch" aria-label="命令行开关">
        <input
          type="checkbox"
          checked={channel.settings.cli}
          disabled={channel.busy}
          onchange={(e) => void onToggleChannel("cli", e.currentTarget)}
        />
        <span class="pw-switch-track"></span>
      </label>
    </div>
  {/if}
</div>

<h3 class="pw-card-title">常用命令</h3>
<div class="pw-card pw-table-wrap">
  <table class="pw-data-table" data-testid="cli-commands-table">
    <thead>
      <tr>
        <th scope="col">命令</th>
        <th scope="col">作用</th>
      </tr>
    </thead>
    <tbody>
      {#each cliCommands as [cmd, what]}
        <tr>
          <td class="pw-mono pw-table-key">{cmd}</td>
          <td class="pw-table-muted">{what}</td>
        </tr>
      {/each}
    </tbody>
  </table>
</div>

<h3 class="pw-card-title">项目配置示例（.pw.toml）</h3>
<div class="pw-card pw-cli-card">
  <p class="pw-cli-note">
    程序要用密钥时，在项目根目录放 <code class="pw-mono">.pw.toml</code>，里面只写引用（可以提交进 git），再用 <code class="pw-mono">{runExample}</code> 这样运行，直接输出的密钥（至少 4 字符）会遮成 <code class="pw-mono">***</code>（编码或跨流拆分无法遮盖）：
  </p>
  <div class="pw-code-block">
    <div class="pw-code-head">
      <span>.pw.toml</span>
      <button
        type="button"
        class="pw-btn pw-btn--quiet pw-btn--sm"
        data-testid="copy-toml-btn"
        aria-label="复制 .pw.toml 示例"
        onclick={() => void copySnippet(pwToml, " .pw.toml 示例")}
      >
        <Icon name="copy" size={13} />
        复制
      </button>
    </div>
    <pre class="pw-code-pre pw-mono">{pwToml}</pre>
  </div>
  <div class="pw-code-block">
    <div class="pw-code-head">
      <span>运行命令</span>
      <button
        type="button"
        class="pw-btn pw-btn--quiet pw-btn--sm"
        aria-label="复制运行命令示例"
        onclick={() => void copySnippet(runExample, "运行命令示例")}
      >
        <Icon name="copy" size={13} />
        复制
      </button>
    </div>
    <pre class="pw-code-pre pw-mono">{runExample}</pre>
  </div>
</div>

<h3 class="pw-card-title">给 AI 的使用说明</h3>
<div class="pw-card pw-cli-card">
  <p class="pw-cli-note">
    想让 AI 智能体也会用，把下面这段直接粘进项目或全局的 <code class="pw-mono">CLAUDE.md</code> / <code class="pw-mono">AGENTS.md</code>：
  </p>
  <div class="pw-code-block">
    <div class="pw-code-head">
      <span>CLAUDE.md / AGENTS.md 片段</span>
      <button
        type="button"
        class="pw-btn pw-btn--quiet pw-btn--sm"
        data-testid="copy-ai-rules-btn"
        aria-label="复制给 AI 的使用说明"
        onclick={() => void copySnippet(aiRules, "给 AI 的使用说明")}
      >
        <Icon name="copy" size={13} />
        复制
      </button>
    </div>
    <pre class="pw-code-pre pw-mono" data-testid="ai-rules-pre">{aiRules}</pre>
  </div>
</div>

<style>
  .pw-cli-head-info {
    display: flex;
    align-items: flex-start;
    gap: 10px;
    min-width: 0;
  }
  .pw-cli-card {
    padding: 14px 16px;
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .pw-cli-note {
    margin: 0;
    font-size: var(--pw-text-sm);
    color: var(--pw-muted);
    line-height: 1.6;
  }
</style>

<script lang="ts">
  import {
    aiRules, cliCommands, mcpSnippets, mcpTools, pwPaths, pwToml, runExample, type Snippet
  } from "../lib/accessGuide";

  let { kind, copy, onToast }: {
    kind: "mcp" | "cli";
    /** 复制普通文本（不是机密） */
    copy: (text: string) => Promise<void>;
    onToast: (message: string) => void;
  } = $props();

  async function copySnippet(s: Pick<Snippet, "label" | "text">) {
    try {
      await copy(s.text);
      onToast(`已复制${s.label}`);
    } catch (e: unknown) {
      onToast(`复制失败：${e instanceof Error ? e.message : String(e)}`);
    }
  }

  const tomlSnippet = { label: " .pw.toml 示例", text: pwToml };
  const rulesSnippet = { label: "给 AI 的使用说明", text: aiRules };
</script>

{#snippet block(s: Pick<Snippet, "label" | "text">, caption: string)}
  <div class="block">
    <div class="caption">
      <span>{caption}</span>
      <button type="button" class="pw-btn pw-btn--sm pw-btn--ghost" aria-label="复制{s.label}" onclick={() => copySnippet(s)}>复制</button>
    </div>
    <pre class="pw-mono">{s.text}</pre>
  </div>
{/snippet}

<details class="guide" data-testid="guide-{kind}">
  {#if kind === "mcp"}
    <summary>怎么接入（MCP 配置）</summary>
    <p>
      接入方式：<b>本机 stdio</b>。AI 客户端在这台电脑上启动 <code>pw mcp</code> 子进程，通过标准输入输出通信；
      不走网络，没有 HTTP / HTTPS 地址，配置里也不用填任何密钥。选一种方式加上，再重启客户端（Claude Code 可用 <code>/mcp</code> 查看是否已连上）。
    </p>
    {#each mcpSnippets as s (s.id)}
      {@render block(s, s.id === "claude" ? "Claude Code（所有项目可用）" : s.id === "codex" ? "Codex" : "其他客户端：合并进它的 MCP 配置文件")}
    {/each}
    <p class="hint">
      客户端提示找不到 <code>pw</code> 时，把命令换成完整路径：Windows <code>{pwPaths.windows}</code>，Linux <code>{pwPaths.linux}</code>。
    </p>
    <div class="caption"><span>连上后 AI 能用的工具</span></div>
    <dl>
      {#each mcpTools as [name, what]}
        <dt class="pw-mono">{name}</dt><dd>{what}</dd>
      {/each}
    </dl>
    <p class="hint">高敏感条目每次读取都会在本机弹确认框。</p>
  {:else}
    <summary>怎么使用（常用命令和给 AI 的说明）</summary>
    <dl>
      {#each cliCommands as [cmd, what]}
        <dt class="pw-mono">{cmd}</dt><dd>{what}</dd>
      {/each}
    </dl>
    <p>
      程序要用密钥时，在项目根目录放 <code>.pw.toml</code>，里面只写引用（可以提交进 git），再用 <code>{runExample}</code> 这样运行：
    </p>
    {@render block(tomlSnippet, ".pw.toml")}
    <p>
      想让 AI 智能体也会用，把下面这段粘进项目或全局的 <code>CLAUDE.md</code> / <code>AGENTS.md</code>：
    </p>
    {@render block(rulesSnippet, "给 AI 的使用说明")}
  {/if}
</details>

<style>
  .guide { margin-top: -6px; padding: 0 16px 12px 42px; font-size: var(--pw-text-sm); color: var(--pw-ink-2); }
  /* 说明夹在两行开关之间时，补上原来行与行之间的分隔线 */
  .guide + :global(div) { border-top: 1px solid var(--pw-line-subtle); }
  summary {
    cursor: pointer; width: fit-content; color: var(--pw-primary-text);
    border-radius: var(--pw-radius-sm); user-select: none;
  }
  summary:focus-visible { outline: none; box-shadow: var(--pw-focus-ring); }
  p { margin: 8px 0; line-height: 1.6; }
  .hint { color: var(--pw-ink-3); }
  code { font-family: var(--pw-font-mono); color: var(--pw-ink-1); }
  .block { margin: 8px 0; }
  .caption {
    display: flex; align-items: center; justify-content: space-between; gap: 8px;
    margin: 10px 0 4px; color: var(--pw-ink-3);
  }
  pre {
    margin: 0; padding: 8px 10px; overflow-x: auto; white-space: pre-wrap; word-break: break-all;
    background: var(--pw-wash); border: 1px solid var(--pw-line-subtle); border-radius: var(--pw-radius-sm);
    color: var(--pw-ink-1); font-size: var(--pw-text-sm); line-height: 1.55;
  }
  dl { display: grid; grid-template-columns: max-content 1fr; gap: 4px 14px; margin: 6px 0; }
  dt { color: var(--pw-ink-1); white-space: nowrap; }
  dd { margin: 0; min-width: 0; }
  @media (max-width: 760px) {
    dl { grid-template-columns: 1fr; }
    dd { margin-bottom: 6px; }
  }
</style>

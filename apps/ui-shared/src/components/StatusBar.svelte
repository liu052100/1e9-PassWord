<script lang="ts">
  import Icon from "./Icon.svelte";
  import type { StatusInfo } from "../proto";
  import { defaultEndpointLabel, formatTimeShort } from "../utils";

  interface Props {
    status: StatusInfo | null;
    agentOnline: boolean;
    pipeHint?: string;
    count?: number;
    selected?: boolean;
    updateVersion?: string | null;
    onOpenUpdate?: () => void;
  }

  let {
    status,
    agentOnline,
    count,
    selected,
    pipeHint = defaultEndpointLabel(),
    updateVersion = null,
    onOpenUpdate
  }: Props = $props();

  const modeLabel = $derived.by(() => {
    if (!agentOnline) return "后台程序未运行";
    if (!status || !status.initialized) return "初始化就绪 · 默认本地模式";
    if (status.mode === "sync") {
      return `已同步 · ${formatTimeShort(status.last_sync_at)}（本地自动备份已开启）`;
    }
    return `本地 · 上次备份 ${formatTimeShort(status.last_backup_at)}`;
  });

  const agentLabel = $derived.by(() => {
    if (!agentOnline) return "pw agent 未连接";
    if (status?.locked) return `pw agent 已锁定 · 内存密钥已擦除 (${pipeHint})`;
    return `pw agent 运行中 (${pipeHint})`;
  });

  const sshLabel = $derived.by(() => {
    if (!agentOnline) return "SSH 代理：未启动";
    if (status?.ssh_agent && !status.ssh_agent.running && status.ssh_agent.error) {
      return `SSH 代理：未启动（${status.ssh_agent.error}）`;
    }
    if (!status?.initialized || status.locked) return "SSH 代理：等待解锁后挂载";
    return "SSH 代理：就绪";
  });

  const mcpHttpLabel = $derived(
    agentOnline && status?.mcp_http?.running ? `MCP HTTP :${status.mcp_http.port}` : null
  );
</script>

<footer class="pw-statusbar pw-no-print pw-tabular" aria-label="系统状态">
  {#if count !== undefined}
    <span class="pw-count"><span data-testid="list-visible-count">{count} 项</span>{selected ? " · 选中 1 项" : ""}</span>
  {/if}
  {#if updateVersion}
    {#if onOpenUpdate}
      <button
        type="button"
        class="pw-statusbar-update"
        data-testid="statusbar-update-btn"
        onclick={onOpenUpdate}
      >
        <Icon name="download" size={12} tone="current" />
        <span>有新版本 {updateVersion}</span>
      </button>
    {:else}
      <span class="pw-statusbar-update-label" data-testid="statusbar-update-label">
        有新版本 {updateVersion}
      </span>
    {/if}
  {/if}
  <div class="pw-statusbar-group" title={`${modeLabel} · ${agentLabel} · ${sshLabel}${mcpHttpLabel ? ` · ${mcpHttpLabel}` : ""} · MCP 保护已启用（默认不返回任何字段明文）`}>
    <span><span class="pw-dot" class:pw-dot--amber={!agentOnline || status?.locked}></span>{modeLabel}</span>
    <span>{agentLabel}</span>
    <span class:pw-readable={agentOnline && status && !status.locked && !status.ssh_agent?.error}>{sshLabel}</span>
    {#if mcpHttpLabel}
      <span class="pw-readable" data-testid="statusbar-mcp-http">{mcpHttpLabel}</span>
    {/if}
    <span>MCP 保护已启用（默认不返回任何字段明文）</span>
  </div>
</footer>

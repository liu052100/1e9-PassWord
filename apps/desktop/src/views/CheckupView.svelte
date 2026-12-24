<script lang="ts">
  import { onMount } from "svelte";
  import Icon from "@1e9pw/ui-shared/components/Icon.svelte";
  import type { CheckupEntry, PasswordCheckup, WeakReason } from "@1e9pw/ui-shared";
  import type { DesktopBridge } from "../lib/transport";

  interface Props {
    bridge: DesktopBridge;
    refreshKey?: number;
    onOpenItem: (itemId: string) => void;
    /** 需要处理的问题数，给侧栏显示 */
    onCount: (count: number) => void;
  }

  let { bridge, refreshKey = 0, onOpenItem, onCount }: Props = $props();

  const REASONS: Record<WeakReason, string> = {
    common: "常见密码，或只改了几个字符",
    personal: "包含标题、用户名或网址",
    keyboard: "键盘上相邻的键",
    repeated: "重复的字符或片段",
    sequence: "连续的字母或数字",
    date: "日期或年份",
    word: "单独的单词或人名",
    simple: "太短或太简单"
  };

  let report = $state<PasswordCheckup | null>(null);
  let busy = $state(false);
  let error = $state("");
  const clean = $derived(report !== null && report.weak.length === 0 && report.reused.length === 0);

  async function run(includeHigh = false) {
    if (busy) return;
    busy = true;
    error = "";
    try {
      const res = await bridge.request({ type: "password_checkup", include_high: includeHigh });
      if (res.type === "password_checkup") {
        report = res;
        onCount(res.weak.length + res.reused.length);
      } else if (res.type === "error" || res.type === "denied") {
        error = res.message;
      }
    } catch (e: unknown) {
      error = e instanceof Error ? e.message : String(e);
    } finally {
      busy = false;
    }
  }

  onMount(() => void run());

  // 顶部刷新按钮
  let seenKey = -1;
  $effect(() => {
    const key = refreshKey;
    if (seenKey >= 0 && key !== seenKey) void run();
    seenKey = key;
  });

  const detail = (e: CheckupEntry) =>
    [e.username, e.group_name, e.field_label === "密码" ? "" : e.field_label].filter(Boolean).join(" · ");
</script>

{#snippet row(entry: CheckupEntry, badge?: { text: string; tone: string }, reason?: string)}
  <button
    type="button"
    class="entry"
    class:is-high={entry.sensitivity === "high"}
    data-testid="checkup-entry"
    title="打开「{entry.title}」"
    onclick={() => onOpenItem(entry.item_id)}
  >
    <Icon template={entry.template} highSensitive={entry.sensitivity === "high"} size={18} />
    <span class="main">
      <span class="title">{entry.title}</span>
      <span class="sub">{detail(entry)}</span>
    </span>
    {#if reason}<span class="reason">{reason}</span>{/if}
    {#if entry.sensitivity === "high"}<span class="pw-badge pw-badge--amber">高敏感</span>{/if}
    {#if badge}<span class="pw-badge pw-badge--{badge.tone}">{badge.text}</span>{/if}
    <Icon name="chevron_right" size={14} />
  </button>
{/snippet}

<section class="pw-no-print pw-management" aria-label="密码体检" aria-busy={busy} data-testid="checkup">
  <div class="head">
    <div>
      <h1 class="pw-section-title">
        <Icon name="shield" size={24} />
        <span>密码体检</span>
      </h1>
      <p>查弱密码和重复使用的密码。只在本机计算，不联网，也不显示密码。</p>
    </div>
    <button type="button" class="pw-btn pw-btn--outline pw-btn--sm" disabled={busy} onclick={() => run()}>
      <Icon name="refresh" size={13} />{busy ? "正在检查…" : "重新检查"}
    </button>
  </div>

  {#if error}
    <div class="pw-banner pw-banner--danger" role="alert" data-testid="checkup-error">{error}</div>
  {/if}

  {#if report}
    {#if report.high_skipped > 0}
      <div class="pw-banner pw-banner--amber skipped" data-testid="checkup-high">
        <span>还有 {report.high_skipped} 个高敏感条目没有检查，检查前要在本机确认一次。</span>
        <button type="button" class="pw-btn pw-btn--amber pw-btn--sm" disabled={busy} onclick={() => run(true)}>
          一起检查
        </button>
      </div>
    {/if}

    {#if clean}
      <div class="pw-empty" data-testid="checkup-clean">
        <Icon name="shield" size={32} />
        {report.checked > 0
          ? `检查了 ${report.checked} 个密码，没有弱密码，也没有重复使用。`
          : "没有可以检查的密码。"}
      </div>
    {/if}

    {#if report.weak.length > 0}
      <h2 class="pw-card-title">弱密码 · {report.weak.length}</h2>
      <div class="pw-card list" data-testid="checkup-weak">
        {#each report.weak as w (w.item_id + w.field_id)}
          {@render row(
            w,
            w.very_weak ? { text: "很弱", tone: "danger" } : { text: "偏弱", tone: "amber" },
            REASONS[w.reason]
          )}
        {/each}
      </div>
    {/if}

    {#if report.reused.length > 0}
      <h2 class="pw-card-title">重复使用 · {report.reused.length}</h2>
      {#each report.reused as group (group.entries[0]!.item_id + group.entries[0]!.field_id)}
        <div class="pw-card list" data-testid="checkup-reused">
          <div class="group-head">{group.entries.length} 个条目用了同一个密码</div>
          {#each group.entries as entry (entry.item_id + entry.field_id)}
            {@render row(entry)}
          {/each}
        </div>
      {/each}
    {/if}
  {/if}
</section>

<style>
  .head { display: flex; align-items: flex-end; justify-content: space-between; gap: 12px; flex-wrap: wrap; }
  .head p { margin: 0; font-size: var(--pw-text-sm); color: var(--pw-ink-2); }
  .skipped { display: flex; align-items: center; justify-content: space-between; gap: 12px; flex-wrap: wrap; }
  .list { display: flex; flex-direction: column; overflow: hidden; }
  .group-head { padding: 8px 12px; font-size: var(--pw-text-sm); color: var(--pw-ink-2); }
  .entry {
    display: flex;
    align-items: center;
    gap: 10px;
    min-height: 48px;
    padding: 6px 12px;
    border: 0;
    background: transparent;
    color: var(--pw-ink);
    font: inherit;
    text-align: left;
    cursor: pointer;
  }
  .entry + .entry, .group-head + .entry { border-top: 1px solid var(--pw-line-subtle); }
  .entry:hover { background: var(--pw-wash); }
  .entry:active { background: var(--pw-wash-strong); }
  .entry:focus-visible { outline: none; box-shadow: var(--pw-focus-ring); }
  .entry.is-high { box-shadow: inset 2px 0 var(--pw-amber); }
  .entry.is-high:focus-visible { box-shadow: var(--pw-focus-ring), inset 2px 0 var(--pw-amber); }
  .main { display: flex; flex-direction: column; flex: 1; min-width: 0; }
  .title { font-size: var(--pw-text-base); font-weight: 600; }
  .title, .sub { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .sub, .reason { font-size: var(--pw-text-sm); color: var(--pw-ink-2); }
  @media (max-width: 960px) { .reason { display: none; } }
</style>

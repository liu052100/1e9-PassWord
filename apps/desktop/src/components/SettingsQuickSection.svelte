<script lang="ts">
  import { onMount } from "svelte";
  import Icon from "@1e9pw/ui-shared/components/Icon.svelte";
  import { shortcutFromEvent, shortcutLabel } from "../lib/shortcut";
  import type { DesktopBridge, QuickSearchState } from "../lib/transport";

  interface Props {
    bridge: DesktopBridge;
    onToast: (msg: string) => void;
  }

  let { bridge, onToast }: Props = $props();

  let info = $state<QuickSearchState | null>(null);
  let error = $state("");
  let busy = $state(false);
  let recording = $state(false);
  /** 录入时已经按住的修饰键，或不能用的原因 */
  let hint = $state("");
  let hintBad = $state(false);
  /** 换快捷键没成功的原因 */
  let keyError = $state("");
  let recorder = $state<HTMLButtonElement | null>(null);

  async function run(task: () => Promise<QuickSearchState>, done = "", changingKey = false) {
    if (busy) return;
    busy = true;
    error = keyError = "";
    try {
      info = await task();
      if (done) onToast(done);
    } catch (e: unknown) {
      const reason = e instanceof Error ? e.message : String(e);
      if (changingKey) keyError = reason;
      else error = reason;
    } finally {
      busy = false;
    }
  }

  onMount(() => void run(() => bridge.quickSearchState()));

  function toggle(box: HTMLInputElement) {
    const on = box.checked;
    // 开关先回到确认过的值，改成了再按返回值更新
    box.checked = info?.enabled ?? !on;
    if (info) void run(() => bridge.quickSearchSet(on, info!.shortcut), on ? "快速搜索已打开" : "快速搜索已关闭");
  }

  function toggleAutostart(box: HTMLInputElement) {
    const on = box.checked;
    box.checked = info?.autostart ?? !on;
    void run(() => bridge.autostartSet(on), on ? "登录系统后会自动在后台启动" : "已取消自动启动");
  }

  function stopRecording() {
    recording = false;
    hint = "";
    hintBad = false;
  }

  function onRecordKey(e: KeyboardEvent) {
    if (!recording) return;
    if (e.key === "Tab") return;
    e.preventDefault();
    e.stopPropagation();
    if (e.key === "Escape") {
      stopRecording();
      return;
    }
    const press = shortcutFromEvent(e);
    hintBad = press.kind === "bad";
    if (press.kind === "partial") hint = `${press.text} + …`;
    else if (press.kind === "bad") hint = press.reason;
    else {
      stopRecording();
      if (press.shortcut !== info?.shortcut || !info.active) {
        void run(() => bridge.quickSearchSet(true, press.shortcut), `快捷键已改为 ${shortcutLabel(press.shortcut)}`, true);
      }
    }
  }

  async function copyCommand() {
    if (!info) return;
    await bridge.copyPlain(info.command);
    onToast("已复制命令");
  }
</script>

<h2 class="pw-card-title">快速搜索</h2>
{#if error}
  <div class="pw-banner pw-banner--danger" role="alert" data-testid="quick-settings-error">{error}</div>
{/if}
{#if info}
  <div class="pw-card pw-settings-card">
    <div class="pw-setting-row">
      <Icon name="search" />
      <div style="flex:1">
        <div>在任何程序里快速搜索</div>
        <div class="pw-setting-description">
          按快捷键弹出小窗，搜索并复制用户名、密码或验证码。这一项开着时，关闭主窗口后程序留在托盘，要完全退出请用托盘图标的菜单。
        </div>
      </div>
      <label class="pw-switch" aria-label="快速搜索开关">
        <input type="checkbox" data-testid="quick-enabled" disabled={busy} checked={info.enabled} onchange={(e) => toggle(e.currentTarget)} />
        <span class="pw-switch-track"></span>
      </label>
    </div>

    {#if info.enabled && info.wayland}
      <div class="pw-setting-row">
        <Icon name="settings" />
        <div style="flex:1">
          <div>快捷键</div>
          <div class="pw-setting-description">
            Wayland 桌面不允许程序自己设全局快捷键。请在系统设置里新建一个自定义快捷键，命令填：
          </div>
          <code class="pw-mono command" data-testid="quick-command">{info.command}</code>
        </div>
        <button type="button" class="pw-btn pw-btn--outline pw-btn--sm" onclick={copyCommand}>
          <Icon name="copy" size={13} />复制命令
        </button>
      </div>
    {:else if info.enabled}
      <div class="pw-setting-row">
        <Icon name="settings" />
        <div style="flex:1">
          <div>快捷键</div>
          <div class="pw-setting-description" class:is-bad={recording ? hintBad : keyError || info.error} role="status" data-testid="quick-hint">
            {recording ? hint || "按下新的快捷键，Esc 取消" : keyError || info.error || "点右边的按钮后按新的组合键"}
          </div>
        </div>
        <button
          type="button"
          class="pw-btn pw-btn--outline pw-btn--sm recorder"
          class:is-recording={recording}
          data-testid="quick-shortcut"
          aria-label={recording ? "正在录入快捷键" : `快捷键 ${shortcutLabel(info.shortcut)}，点击修改`}
          disabled={busy}
          bind:this={recorder}
          onclick={() => {
            const start = !recording;
            stopRecording();
            recording = start;
            recorder?.focus();
          }}
          onkeydown={onRecordKey}
          onkeyup={(e) => recording && e.preventDefault()}
          onblur={stopRecording}
        >
          {recording ? "请按键…" : shortcutLabel(info.shortcut)}
        </button>
      </div>
    {/if}

    {#if info.enabled}
      <div class="pw-setting-row">
        <Icon name="power" />
        <div style="flex:1">
          <div>登录系统后自动启动</div>
          <div class="pw-setting-description">只留在托盘，不打开主窗口，开机后就能用快捷键。</div>
        </div>
        <label class="pw-switch" aria-label="登录系统后自动启动开关">
          <input type="checkbox" data-testid="quick-autostart" disabled={busy} checked={info.autostart} onchange={(e) => toggleAutostart(e.currentTarget)} />
          <span class="pw-switch-track"></span>
        </label>
      </div>
    {/if}
  </div>
{/if}

<style>
  .recorder { min-width: 132px; justify-content: center; }
  .recorder.is-recording { border-color: var(--pw-signal); }
  .is-bad { color: var(--pw-danger-text); }
  .command { display: block; margin-top: 6px; font-size: var(--pw-text-sm); user-select: text; overflow-wrap: anywhere; }
</style>

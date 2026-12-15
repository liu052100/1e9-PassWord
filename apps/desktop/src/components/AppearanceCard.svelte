<script lang="ts">
  import { getContext } from "svelte";
  import { fonts, themes, type createAppearance, type FontId, type Theme } from "../lib/appearance";

  const appearance = getContext<ReturnType<typeof createAppearance>>("appearance");
  let theme = $state(appearance.theme);
  let font = $state(appearance.font);

  function chooseFont(id: FontId) {
    font = id;
    appearance.setFont(id);
  }
</script>

<h2 class="pw-card-title" id="appearance-title">外观</h2>
<section class="pw-card pw-settings-card appearance" aria-labelledby="appearance-title">
  <div class="row" class:changed={theme !== "system"}>
    <div class="title" id="theme-title"><span class="half" aria-hidden="true"></span>主题</div>
    <div class="choices" role="radiogroup" aria-labelledby="theme-title">
      {#each Object.keys(themes) as id}
        {@const key = id as Theme}
        <label class="choice">
          <input
            type="radio"
            name="theme"
            value={key}
            data-testid="theme-option-{key}"
            checked={theme === key}
            onchange={() => { theme = key; appearance.setTheme(key); }}
          />
          <span class="preview" aria-hidden="true">
            {#each key === "system" ? ["light", "dark"] : [key] as mode}
              <span class="mini" class:light={mode === "light"}>
                <span class="sidebar"></span>
                <span class="paper"></span>
              </span>
            {/each}
          </span>
          <span>{themes[key]}</span>
        </label>
      {/each}
    </div>
  </div>
  <div class="row font-row" class:changed={font !== "maple"}>
    <div>
      <label class="title" for="appearance-font"><span aria-hidden="true">Aa</span>字体</label>
      <div class="sample">1e9-PassWord 密码库 Aa 123</div>
    </div>
    <div class="actions">
      {#if font !== "maple"}
        <button class="pw-icon-btn" type="button" title="重置字体" aria-label="重置字体"
          data-testid="font-reset" onclick={() => chooseFont("maple")}>↺</button>
      {/if}
      <select class="pw-select" id="appearance-font" data-testid="font-select" value={font}
        onchange={e => chooseFont(e.currentTarget.value as FontId)}>
        {#each Object.entries(fonts) as [id, option]}
          <option value={id}>{option.label}</option>
        {/each}
      </select>
    </div>
  </div>
</section>

<style>
  /* 行的内边距和行间细线由 .pw-settings-card 提供，和设置页其他卡片一致 */
  .changed { box-shadow: inset 2px 0 var(--pw-signal); }
  .title, .font-row, .actions { display: flex; align-items: center; gap: var(--pw-space-2); }
  .title { font-size: var(--pw-text-base); }
  .title span { min-width: 16px; white-space: nowrap; text-align: center; }
  .title .half {
    width: 14px;
    height: 14px;
    margin-inline: 1px;
    border: 1px solid;
    border-left-width: 7px;
    border-radius: 50%;
  }
  .choices {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    max-width: 456px;
    margin: var(--pw-space-3) 0 var(--pw-space-1) var(--pw-space-6);
    gap: var(--pw-space-3);
  }
  .choice {
    position: relative;
    display: grid;
    gap: var(--pw-space-1-half);
    text-align: center;
    font-size: var(--pw-text-sm);
    cursor: pointer;
  }
  input { position: absolute; z-index: 1; top: 50%; left: 50%; width: 1px; height: 1px; margin: 0; opacity: 0; }
  .preview {
    position: relative;
    height: 76px;
    overflow: hidden;
    border-radius: var(--pw-radius-md);
    outline: 1px solid var(--pw-line-strong);
  }
  .choice:hover input:not(:checked) + .preview { outline-color: var(--pw-line-hover); }
  input:checked + .preview { outline: 2px solid var(--pw-signal); }
  input:checked ~ span { font-weight: 600; }
  input:focus-visible + .preview { outline-offset: 3px; }
  input:focus-visible + .preview::after { content: ""; position: absolute; inset: 0; border-radius: inherit; box-shadow: var(--pw-focus-ring); }
  /* 两层等宽的窗口在中线裁切，系统选项的左右两半保持对齐。 */
  .mini {
    --mini-paper: #18191b;
    --mini-signal: #fb923c;
    position: absolute;
    inset: 0;
    display: grid;
    grid-template-columns: 29% 1fr;
    padding: 12px 5px 5px;
    background: #101012;
    color: rgb(205 208 213 / 0.4);
  }
  .mini.light {
    --mini-paper: #fbfbfb;
    --mini-signal: #c2410c;
    background: #f3f3f3;
    color: rgb(27 27 27 / 0.28);
  }
  .mini + .mini { clip-path: inset(0 0 0 50%); }
  .sidebar::before, .paper::before, .paper::after {
    content: "";
    display: block;
    height: 3px;
    border-radius: var(--pw-radius-full);
    background: currentColor;
  }
  .sidebar::before { margin: 9px 18% 0 6%; box-shadow: 0 9px, 0 18px; }
  .paper {
    padding: 10px;
    background: var(--mini-paper);
    border-radius: var(--pw-radius-sm);
    box-shadow: 0 0 0 1px rgb(128 128 128 / 0.14);
  }
  .paper::before { width: 75%; box-shadow: 0 8px; }
  .paper::after { margin-top: 20px; width: 38%; height: 8px; background: var(--mini-signal); }
  .font-row { justify-content: space-between; flex-wrap: wrap; }
  .sample { color: var(--pw-muted); margin: 2px 0 0 var(--pw-space-6); font-size: var(--pw-text-sm); }
  .actions button { font-size: var(--pw-text-xl); }
  .actions :focus-visible { box-shadow: var(--pw-focus-ring); }
</style>

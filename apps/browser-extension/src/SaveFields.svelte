<script lang="ts">
  import type { SaveView } from "./router";

  let { view, title = $bindable(), groupId = $bindable() }: { view: SaveView; title: string; groupId: string } = $props();
</script>

<div class="fields">
  <label for="save-title">标题</label>
  <input
    id="save-title"
    data-testid="save-title"
    type="text"
    maxlength="200"
    autocomplete="off"
    placeholder={view.title}
    bind:value={title}
  />
  {#if view.groups.length > 0}
    <label for="save-group">分组</label>
    <select id="save-group" data-testid="save-group" bind:value={groupId}>
      {#if !view.groupId}<option value="">默认分组</option>{/if}
      {#each view.groups as g (g.id)}
        <option value={g.id}>{g.name}</option>
      {/each}
    </select>
  {/if}
</div>

<style>
  .fields {
    display: grid;
    grid-template-columns: auto minmax(0, 1fr);
    align-items: center;
    gap: 6px 10px;
    font-size: 12px;
  }
  label {
    color: var(--pw-ink-2);
  }
  input,
  select {
    box-sizing: border-box;
    width: 100%;
    height: 28px;
    padding: 0 8px;
    border: 1px solid var(--pw-line-strong);
    border-radius: 6px;
    background: var(--pw-surface-input);
    color: var(--pw-ink-1);
    font: inherit;
    font-size: 13px;
    outline: none;
  }
  select {
    padding: 0 4px;
    cursor: pointer;
  }
  input::placeholder {
    color: var(--pw-ink-3);
    opacity: 1;
  }
  input:hover,
  select:hover {
    border-color: var(--pw-line-hover);
  }
  input:focus,
  select:focus {
    border-color: var(--pw-primary);
  }
  option {
    background: var(--pw-surface-1);
    color: var(--pw-ink-1);
  }
</style>

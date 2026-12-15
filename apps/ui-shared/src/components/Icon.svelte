<script lang="ts">
  import { ICONS, iconToneVar, resolveIconName, templateIcon, type IconTone } from "../icons";

  interface Props {
    /** 图标名（见 icons.ts） */
    name?: string;
    /** 条目模板 id：只认六个内置模板，自定义模板显示通用模板图标 */
    template?: string;
    size?: number;
    /** 高敏感登录条目显示盾牌图标 */
    highSensitive?: boolean;
    /** 覆盖默认分类色；"current" = 跟随文字色 */
    tone?: IconTone;
    strokeWidth?: number;
  }

  let { name = "template", template, size = 16, highSensitive = false, tone, strokeWidth }: Props = $props();

  const resolvedName = $derived(template !== undefined ? templateIcon(template, highSensitive) : resolveIconName(name));
  const def = $derived(ICONS[resolvedName] ?? ICONS.template!);
  const color = $derived(iconToneVar(tone ?? def.tone));
  const sw = $derived(strokeWidth ?? (size <= 14 ? 2 : 1.75));
</script>

<svg
  class="pw-icon"
  width={size}
  height={size}
  viewBox="0 0 24 24"
  fill="none"
  stroke={color}
  stroke-width={sw}
  stroke-linecap="round"
  stroke-linejoin="round"
  aria-hidden="true"
  data-icon={resolvedName}
>
  {#each def.paths as d}
    <path {d} />
  {/each}
</svg>

<style>
  .pw-icon {
    flex-shrink: 0;
    display: block;
  }
</style>

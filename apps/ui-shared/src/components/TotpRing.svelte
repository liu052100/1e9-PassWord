<script lang="ts">
  import { formatTotpCode, totpRingOffset } from "../utils";

  interface Props {
    code: string;
    remainingSecs: number;
    period?: number;
    compact?: boolean;
  }

  let { code, remainingSecs, period = 30, compact = false }: Props = $props();
  const formatted = $derived(formatTotpCode(code));
  const offset = $derived(totpRingOffset(remainingSecs, period));
  const urgent = $derived(remainingSecs <= 6);
</script>

{#if compact}
  <div style="display:flex;align-items:center;gap:8px">
    <strong class="pw-mono pw-tabular" style="font-size:14px">{formatted}</strong>
    <span
      class="pw-mono pw-tabular"
      style="font-size:11.5px;font-weight:700;color:{urgent ? 'var(--pw-amber-text)' : 'var(--pw-primary-text)'}"
    >
      {remainingSecs}s
    </span>
  </div>
{:else}
  <div style="display:flex;align-items:center;gap:14px">
    <span
      class="pw-mono pw-tabular"
      style="font-size:var(--pw-text-totp);font-weight:700;letter-spacing:0.06em"
    >
      {formatted}
    </span>
    <div class="pw-totp-ring-box" title="当前验证码剩余有效秒数">
      <svg class="pw-totp-svg" width="38" height="38" viewBox="0 0 38 38" aria-hidden="true">
        <circle class="pw-totp-track" cx="19" cy="19" r="15" />
        <circle
          class="pw-totp-prog {urgent ? 'is-urgent' : ''}"
          cx="19"
          cy="19"
          r="15"
          style="stroke-dashoffset:{offset.toFixed(2)}"
        />
      </svg>
      <span
        class="pw-mono pw-tabular"
        style="position:absolute;font-size:10.5px;font-weight:700;color:{urgent ? 'var(--pw-amber-text)' : 'var(--pw-ink-2)'}"
      >
        {remainingSecs}s
      </span>
    </div>
  </div>
{/if}

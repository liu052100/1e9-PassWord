<script lang="ts">
  interface Props {
    message: string;
    visible: boolean;
    countdownSecs?: number;
  }

  let { message, visible, countdownSecs = 0 }: Props = $props();
</script>

<div
  class="pw-toast {visible ? 'is-visible' : ''}"
  role="status"
  aria-live="polite"
>
  <span>{message}</span>
  {#if countdownSecs > 0}
    <strong class="pw-toast-timer pw-tabular">{countdownSecs}s 后清空剪贴板</strong>
  {/if}
</div>

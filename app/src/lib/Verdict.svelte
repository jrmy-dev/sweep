<script>
  import { t } from './i18n.svelte.js';
  // Shape carries the meaning as well as colour, so the three verdicts stay
  // distinguishable for colour-blind users and in monochrome.
  let { verdict, label = true } = $props();
</script>

<span class="verdict {verdict}">
  <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true">
    {#if verdict === 'safe'}
      <circle cx="5" cy="5" r="4" fill="currentColor" />
    {:else if verdict === 'review'}
      <path d="M5 1 9.2 8.6H.8Z" fill="currentColor" />
    {:else}
      <circle cx="5" cy="5" r="3.25" fill="none" stroke="currentColor" stroke-width="1.5" />
    {/if}
  </svg>
  {#if label}{t(`verdict.${verdict}`)}{/if}
</span>

<style>
  .verdict {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-weight: 550;
  }
  .safe {
    color: var(--safe);
  }
  .review {
    color: var(--review);
  }
  .keep {
    color: var(--keep);
  }
</style>

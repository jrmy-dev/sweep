<script>
  import { size } from './format.js';
  import { t } from './i18n.svelte.js';
  // `exact = false` marks an upper bound: a prune frees only what nothing references.
  let { bytes, exact = true } = $props();
  const s = $derived(size(bytes));
</script>

<!-- An upper bound of zero is a size that could not be measured, such as Docker's while it is stopped. -->
{#if !exact && !bytes}
  <span class="size unit" title={t('size.unknown')}>—</span>
{:else}
  <span class="size" title={exact ? undefined : t('size.upperBound')}>
    {#if !exact}<span class="unit le">≤ </span>{/if}{s.value}<span class="unit">&nbsp;{s.unit}</span>
  </span>
{/if}

<style>
  .size {
    white-space: nowrap;
  }
  .unit {
    color: var(--text-2);
  }
</style>

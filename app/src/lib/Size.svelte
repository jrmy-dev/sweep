<script>
  import { size } from './format.js';
  import { t } from './i18n.svelte.js';
  // `exact = false` marks an upper bound: a prune frees only what nothing references.
  let { bytes, exact = true } = $props();
  const s = $derived(size(bytes));
</script>

<span class="size" title={exact ? undefined : t('size.upperBound')}>
  {#if !exact}<span class="unit le">≤ </span>{/if}{s.value}<span class="unit">&nbsp;{s.unit}</span>
</span>

<style>
  .size {
    white-space: nowrap;
  }
  .unit {
    color: var(--text-2);
  }
</style>

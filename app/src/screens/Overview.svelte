<script>
  import { api } from '../lib/api.js';
  import { ago, size, sizeText } from '../lib/format.js';
  import { t, tr } from '../lib/i18n.svelte.js';
  import Size from '../lib/Size.svelte';

  let { go } = $props();
  // `undefined` while the request is pending, `null` once it failed (the banner says why).
  let status = $state();
  let report = $state();
  let history = $state();

  api.status().then((s) => (status = s), () => (status = null));
  api.report().then((r) => (report = r), () => (report = null));
  api.history().then((h) => (history = h), () => (history = null));

  const sum = (verdict) => (report?.candidates ?? []).filter((c) => c.verdict === verdict).reduce((n, c) => n + c.bytes, 0);
  const safe = $derived(sum('safe'));
  const review = $derived(sum('review'));
  const headline = $derived(size(safe));
  // Candidates can live on another volume, so the remainder is not guaranteed to be positive.
  const other = $derived(status ? Math.max(0, status.total_bytes - status.free_bytes - safe - review) : 0);
  const freed = (entry) => entry.status === 'done' || entry.status === 'purged';
  const pct = (bytes) => `${Math.min(100, (bytes / status.total_bytes) * 100).toFixed(2)}%`;
</script>

<header>
  <div>
    <div class="col-head">{t('overview.safeToReclaim')}</div>
    <h1>
      <!-- "Up to" only qualifies an amount: "up to 0 B" would read as a promise of space. -->
      {#if report}{#if safe > 0}<span class="unit">{t('overview.upTo')}</span>{' '}{/if}{headline.value}<span class="unit">&nbsp;{headline.unit}</span>{:else}<span class="unit">–</span>{/if}
    </h1>
    <p class="muted">
      {#if report}
        {t('overview.summary', { size: sizeText(review), when: ago(report.scanned_at_ms) })}
      {:else if report === undefined}
        <span class="pending" role="status">{t('common.scanning')}</span>
      {:else}
        &nbsp;
      {/if}
    </p>
  </div>
  <button class="btn primary" onclick={() => go('candidates')}>{t('overview.reviewAndClean')}</button>
</header>

{#if status && report}
  <section aria-label={t('overview.diskUsage')}>
    <div class="bar" role="img" aria-label={t('overview.disk', { volume: status.volume })}>
      <span class="seg other" style:width={pct(other)}></span>
      <span class="seg review" style:width={pct(review)}></span>
      <span class="seg safe" style:width={pct(safe)}></span>
    </div>
    <dl>
      <div><dt><i class="dot other"></i>{t('overview.other')}</dt><dd>{sizeText(other)}</dd></div>
      <div><dt><i class="dot review"></i>{t('overview.needsReview')}</dt><dd>{sizeText(review)}</dd></div>
      <div><dt><i class="dot safe"></i>{t('overview.safeToReclaim')}</dt><dd>{sizeText(safe)}</dd></div>
      <div><dt><i class="dot free"></i>{t('overview.free')}</dt><dd>{sizeText(status.free_bytes)}</dd></div>
    </dl>
  </section>
{/if}

<section>
  <div class="section-head">
    <h2>{t('overview.recent')}</h2>
    <button class="btn quiet edge" onclick={() => go('history')}>{t('overview.allHistory')}</button>
  </div>
  {#if history}
    <!-- Keyed by position: one run writes several entries within the same millisecond. -->
    {#each history.slice(0, 5) as entry, i (i)}
      <div class="activity">
        <span class="muted">{ago(entry.at_ms)}</span>
        <span class="muted">{tr('trigger', entry.trigger)}</span>
        <span class="what">{entry.label}</span>
        <!-- Only freed space stands alone as a size; anything else names its status so it cannot read as freed. -->
        <span class="outcome" class:quiet={!freed(entry)}>
          {#if entry.bytes > 0}<Size bytes={entry.bytes} />{/if}{#if entry.bytes > 0 && !freed(entry)}&nbsp;·&nbsp;{/if}{#if !freed(entry) || entry.bytes === 0}{tr('status', entry.status)}{/if}
        </span>
      </div>
    {:else}
      <p class="muted empty">{t('overview.empty')}</p>
    {/each}
  {:else if history === undefined}
    <p class="muted empty pending">{t('common.loading')}</p>
  {/if}
</section>

<style>
  header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 24px;
    margin-bottom: 24px;
  }
  h1 {
    font: 600 28px/32px var(--font-sans);
    letter-spacing: -0.03em;
    margin: 4px 0;
  }
  .unit {
    color: var(--text-2);
    font-weight: 400;
  }
  h2 {
    font: 600 15px/22px var(--font-sans);
    letter-spacing: -0.01em;
  }
  section {
    margin-bottom: 32px;
  }
  .bar {
    display: flex;
    height: 8px;
    border-radius: 4px;
    overflow: hidden;
    background: var(--bg-2);
  }
  .seg.other,
  .dot.other {
    background: var(--text-3);
  }
  .seg.review,
  .dot.review {
    background: var(--review);
  }
  .seg.safe,
  .dot.safe {
    background: var(--safe);
  }
  .dot.free {
    background: var(--bg-2);
    border: 1px solid var(--border-2);
  }
  dl {
    display: flex;
    flex-wrap: wrap;
    gap: 8px 32px;
    margin: 12px 0 0;
  }
  dt {
    display: flex;
    align-items: center;
    gap: 6px;
    color: var(--text-2);
    font-size: 12px;
    line-height: 16px;
  }
  dd {
    margin: 2px 0 0 14px;
    font-weight: 550;
  }
  .dot {
    width: 8px;
    height: 8px;
    border-radius: 2px;
  }
  .section-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    margin-bottom: 4px;
  }
  .activity {
    display: grid;
    grid-template-columns: 88px 64px minmax(0, 1fr) auto;
    align-items: center;
    gap: 12px;
    height: var(--row);
    border-top: 1px solid var(--border-1);
  }
  .what {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .outcome.quiet {
    color: var(--text-2);
  }
  .empty {
    padding: 8px 0;
  }
</style>

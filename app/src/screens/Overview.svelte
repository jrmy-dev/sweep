<script>
  import { api } from '../lib/api.js';
  import { ago, size, sizeText } from '../lib/format.js';
  import { t, tr } from '../lib/i18n.svelte.js';
  import { trackReport } from '../lib/run.svelte.js';
  import Size from '../lib/Size.svelte';
  import Verdict from '../lib/Verdict.svelte';
  import { ArrowRight, RefreshCw, TriangleAlert } from '@lucide/svelte';

  // `live` is the shell's polled status: the one fetched here at mount would keep a failure the banner has already cleared.
  let { go, status: live } = $props();
  // `undefined` while the request is pending, `null` once it failed (the banner says why).
  let status = $state();
  let report = $state();
  let history = $state();
  let config = $state();

  api.status().then((s) => (status = s), () => (status = null));
  trackReport(api.report()).then((r) => (report = r), () => (report = null));
  api.history().then((h) => (history = h), () => (history = null));

  // Only what failed is asked again: an answer already on screen must not blank out meanwhile.
  function reload() {
    if (status === null) {
      status = undefined;
      api.status().then((s) => (status = s), () => (status = null));
    }
    if (report === null) {
      report = undefined;
      trackReport(api.report()).then((r) => (report = r), () => (report = null));
    }
    if (history === null) {
      history = undefined;
      api.history().then((h) => (history = h), () => (history = null));
    }
  }
  // The loop line is optional context: without the config it is simply left out.
  api.config().then((c) => (config = c), () => {});

  const of = (verdict) => (report?.candidates ?? []).filter((c) => c.verdict === verdict);
  const sum = (verdict) => of(verdict).reduce((n, c) => n + c.bytes, 0);
  // One upper bound makes the whole total one, as the Candidates screen shows it.
  const exact = (verdict) => of(verdict).every((c) => c.exact);
  const safe = $derived(sum('safe'));
  const review = $derived(sum('review'));
  const safeExact = $derived(exact('safe'));
  const reviewExact = $derived(exact('review'));
  const headline = $derived(size(safe));
  // Candidates can live on another volume, so the remainder is not guaranteed to be positive.
  const other = $derived(status ? Math.max(0, status.total_bytes - status.free_bytes - safe - review) : 0);
  const freed = (entry) => entry.status === 'done' || entry.status === 'purged';
  const pct = (bytes) => `${Math.min(100, (bytes / status.total_bytes) * 100).toFixed(2)}%`;
  // The largest whole unit, so a daily scan reads "1 d" rather than "1440 min".
  // Non-breaking, so a narrow line does not split "30 min" between number and unit.
  const every = $derived.by(() => {
    const m = config?.scan_interval_minutes ?? 0;
    return (m % 1440 === 0 ? t('time.d', { n: m / 1440 }) : m % 60 === 0 ? t('time.h', { n: m / 60 }) : t('time.min', { n: m })).replace(/ /g, '\u00a0');
  });
  // Each locale puts this separator in the summary exactly once: cut there, the parts wrap as wholes, as in History.
  // The age is non-breaking too, so a part wider than the line does not split "4 / min" between number and unit.
  const SEP = '\u00a0· ';
  const summary = $derived(
    report
      ? t('overview.summary', { size: reviewExact ? sizeText(review) : t('size.upTo', { size: sizeText(review) }), when: ago(report.scanned_at_ms).replace(/ /g, '\u00a0') }).split(SEP)
      : [],
  );
  const backgroundError = $derived((live ?? status)?.background_error);
  // Holds the error's place in the sentence, as in App, so the English message can carry its own language.
  const SLOT = '\u0000';
  const failedParts = $derived(t('common.backgroundFailed', { message: SLOT }).split(SLOT));
</script>

<header>
  <div>
    <span class="eyebrow"><Verdict verdict="safe" label={false} /> {t('overview.safeToReclaim')}</span>
    <h1>
      <!-- "Up to" only qualifies an amount: "up to 0 B" would read as a promise of space. -->
      {#if report}{#if safe > 0}<span class="unit">{t('overview.upTo')}</span>{' '}{/if}{headline.value}<span class="unit">&nbsp;{headline.unit}</span>{:else}<span class={['placeholder', { pending: report === undefined }]}>–</span>{/if}
    </h1>
    <!-- The live region stays mounted: one inserted together with its text is often not announced. -->
    <!-- Flex only around the parts: its overflow clip would also cut the Retry button's focus ring. -->
    <p class={['muted', { parts: report }]} role="status">
      {#if report}
        <!-- The drawn dot is silent: the hidden separator gives a screen reader the sentence as written, where the
             bare parts would run on as "to review scanned". -->
        {#each summary as part, i (i)}<span class="part">{#if i}<span class="sr-only">{SEP}</span>{/if}{part}</span>{/each}
      {:else if report === undefined}
        <span class="pending">{t('common.scanning')}</span>
      {:else}
        <button class="btn quiet retry" onclick={reload}>{t('common.retry')}</button>
      {/if}
    </p>
  </div>
  <!-- Primary only when there is something safe to clean: an accent button over nothing would oversell. -->
  <button class={safe > 0 ? 'btn primary' : 'btn'} onclick={() => go('candidates')}>{t('overview.reviewAndClean')}<ArrowRight size={14} strokeWidth={1.75} aria-hidden="true" /></button>
</header>

<!-- Shown from the status alone: until the report lands, the candidates are still inside "other". -->
{#if status}
  <section aria-label={t('overview.diskUsage')}>
    <!-- Outside Windows the shell sends no volume name, which would leave "Disk  usage". -->
    <div class="bar" role="img" aria-label={status.volume ? t('overview.disk', { volume: status.volume }) : t('overview.diskUsage')}>
      <!-- Empty segments are left out so the 2px gaps do not stack into a phantom sliver. -->
      {#if other}<span class="seg other" style:width={pct(other)}></span>{/if}
      {#if review}<span class="seg review" style:width={pct(review)}></span>{/if}
      {#if safe}<span class="seg safe" style:width={pct(safe)}></span>{/if}
      <span class="seg free"></span>
    </div>
    <dl>
      <!-- All four through `Size`, so the units look alike beside the two that may carry "≤". -->
      <div><dt><i class="glyph other" aria-hidden="true"></i>{t('overview.other')}</dt><dd>{#if report}<Size bytes={other} />{:else}<span class="placeholder">–</span>{/if}</dd></div>
      <div>
        <dt><svg class="glyph review" width="10" height="10" viewBox="0 0 10 10" aria-hidden="true"><path d="M5 1 9.2 8.6H.8Z" /></svg>{t('overview.needsReview')}</dt>
        <dd>{#if report}<Size bytes={review} exact={reviewExact} />{:else}<span class="placeholder">–</span>{/if}</dd>
      </div>
      <div>
        <dt><svg class="glyph safe" width="10" height="10" viewBox="0 0 10 10" aria-hidden="true"><circle cx="5" cy="5" r="4" /></svg>{t('overview.safeToReclaim')}</dt>
        <dd>{#if report}<Size bytes={safe} exact={safeExact} />{:else}<span class="placeholder">–</span>{/if}</dd>
      </div>
      <div><dt><i class="glyph free" aria-hidden="true"></i>{t('overview.free')}</dt><dd><Size bytes={status.free_bytes} /></dd></div>
    </dl>
    {#if report && (!safeExact || !reviewExact)}<p class="bound">≤ {t('size.upperBound')}</p>{/if}
    {#if config}
      <p class="loop">
        {#if backgroundError}
          <TriangleAlert class="warn" size={14} strokeWidth={1.75} aria-hidden="true" />
          <!-- The red icon alone would carry the failure once the banner is dismissed. -->
          {#if failedParts.length === 2}
            <span class="sr-only">{failedParts[0]}<span lang="en">{backgroundError}</span>{failedParts[1]}{' '}</span>
          {:else}
            <span class="sr-only" lang="en">{backgroundError}{' '}</span>
          {/if}
        {:else}<RefreshCw size={14} strokeWidth={1.75} aria-hidden="true" />{/if}
        <span>{t(config.auto_clean ? 'overview.autoOn' : 'overview.autoOff', { every })}</span>
        <button class="btn quiet edge" onclick={() => go('settings')}>{t('candidates.openSettings')}</button>
      </p>
    {/if}
  </section>
{:else if status === null && report !== null}
  <!-- The header only offers Retry while the report is missing: a lone status failure needs its own. -->
  <section><p class="muted empty">{t('common.loadFailed')} <button class="btn quiet" onclick={reload}>{t('common.retry')}</button></p></section>
{/if}

<section>
  <div class="section-head">
    <h2>{t('overview.recent')}</h2>
    <button class="btn quiet edge" onclick={() => go('history')}>{t('overview.allHistory')}</button>
  </div>
  {#if history}
    <!-- Keyed by position: one run writes several entries within the same millisecond. -->
    {#each history.slice(0, 5) as entry, i (i)}
      <!-- A run's later entries repeat its time and origin: hidden on screen, still read aloud per row. -->
      {const cont = $derived(history[i - 1]?.run_id === entry.run_id)}
      <div class={['activity', { cont }]}>
        {#if cont}
          <!-- Wrapped: `.sr-only` is absolutely positioned and would otherwise give up its grid cell. -->
          <span><span class="sr-only">{ago(entry.at_ms)}</span></span>
          <span><span class="sr-only">{tr('trigger', entry.trigger)}</span></span>
        {:else}
          <span class="muted">{ago(entry.at_ms)}</span>
          <span class="muted clip" title={tr('trigger', entry.trigger)}>{tr('trigger', entry.trigger)}</span>
        {/if}
        <span class="what">{entry.label}</span>
        <!-- Only freed space stands alone as a size; anything else names its status so it cannot read as freed. -->
        <span class={['outcome', { quiet: !freed(entry) }]}>
          <!-- The size comes last so every size in the column ends on the same right edge. -->
          {#if !freed(entry) || entry.bytes === 0}{tr('status', entry.status)}{/if}{#if entry.bytes > 0 && !freed(entry)}&nbsp;·&nbsp;{/if}{#if entry.bytes > 0}<Size bytes={entry.bytes} />{/if}
        </span>
      </div>
    {:else}
      <p class="muted empty">{t('overview.empty')}</p>
    {/each}
  {:else if history === undefined}
    <p class="muted empty pending">{t('common.loading')}</p>
  {:else}
    <p class="muted empty">{t('common.loadFailed')} <button class="btn quiet" onclick={reload}>{t('common.retry')}</button></p>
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
  .eyebrow {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    color: var(--text-2);
    font-size: 12px;
    line-height: 16px;
  }
  h1 {
    font: 600 34px/40px var(--font-sans);
    letter-spacing: -0.035em;
    margin: 4px 0;
  }
  .unit {
    color: var(--text-2);
    font-size: 20px;
    font-weight: 400;
    /* The inherited 40px line, aligned on a smaller baseline, would grow the title by 5px. */
    line-height: 1;
  }
  /* Full size, so the title keeps its height and nothing below moves when the figure lands. */
  .placeholder {
    color: var(--text-3);
    font-weight: 400;
  }
  /* The tabular figures set on body suit columns; a lone display figure reads better proportional. */
  h1,
  dd {
    font-variant-numeric: proportional-nums;
  }
  /* As in History: a text dot could end a line, so each part draws its own in the gap before it, which the overflow
     hides when that part starts a line. The `/ ''` alternative text keeps the dot out of the accessibility tree,
     where the hidden separator already stands. */
  .parts {
    display: flex;
    flex-wrap: wrap;
    column-gap: 1ch;
    overflow: hidden;
  }
  .part {
    position: relative;
  }
  .part + .part::before {
    content: '·' / '';
    position: absolute;
    right: 100%;
    width: 1ch;
    text-align: center;
  }
  /* The label sits on the text edge and the line keeps its 20px; `.edge` would pull the right side instead. */
  .retry {
    height: 24px;
    margin: -2px 0 -2px -10px;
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
    gap: 2px;
    height: 8px;
    border-radius: 4px;
    overflow: hidden;
    background: none;
  }
  /* No width transition: when the report lands, segments inserted at full width while "other"
     shrinks would make the free segment shrink, then grow back. */
  .seg {
    flex: none;
    min-width: 2px;
    border-radius: 2px;
  }
  .seg.other {
    background: var(--seg-other);
  }
  .seg.review {
    background: var(--review-fill);
  }
  .seg.safe {
    background: var(--safe);
  }
  .seg.free {
    flex: 1 1 0;
    min-width: 0;
    background: var(--bg-2);
    /* border-1 almost matches bg-2 in light, leaving the track invisible on bg-0; border-2 stays faint in dark. */
    box-shadow: inset 0 0 0 1px var(--border-2);
  }
  .glyph {
    flex: none;
    width: 10px;
    height: 10px;
  }
  i.glyph {
    border-radius: 2px;
  }
  .glyph.other {
    background: var(--seg-other);
  }
  .glyph.review {
    fill: var(--review-fill);
  }
  .glyph.safe {
    fill: var(--safe);
  }
  .glyph.free {
    background: var(--bg-2);
    box-shadow: inset 0 0 0 1px var(--border-2);
  }
  /* A wrapping row rather than a fixed grid: the legend only takes a second line when a language
     needs one, which keeps Recent activity in view at small window sizes. */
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
    margin: 2px 0 0 16px;
    font: 600 15px/22px var(--font-sans);
  }
  /* "≤ " hangs into the margin so every figure starts on the same x; 14px is its measured width
     here ("≤" falls back from Geist to Segoe UI). */
  dd :global(.le) {
    margin-left: -14px;
  }
  .bound {
    margin-top: 8px;
    color: var(--text-3);
    font-size: 12px;
    line-height: 16px;
  }
  .loop {
    display: flex;
    align-items: flex-start;
    gap: 8px;
    margin-top: 12px;
    color: var(--text-2);
    font-size: 12px;
    line-height: 16px;
  }
  /* A capped measure keeps the sentence readable; the button then sits on the right edge, in line
     with "All history" below, instead of floating in the gap the wrapped text leaves. */
  .loop span {
    flex: 1 1 auto;
    max-width: 560px;
    text-wrap: pretty;
  }
  /* Centred on the first line: centred on the block, it floats between two lines once the text wraps. */
  .loop :global(svg) {
    flex: none;
    align-self: flex-start;
    margin-top: 1px;
    color: var(--text-3);
  }
  .loop :global(svg.warn) {
    color: var(--danger);
  }
  /* Centred on the first line, like the icon, rather than between the lines of a wrapped sentence. */
  .loop .btn {
    height: 24px;
    margin-top: -4px;
    margin-left: auto;
  }
  .section-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    margin-bottom: 4px;
  }
  .activity {
    display: grid;
    grid-template-columns: 88px 96px minmax(0, 1fr) auto;
    align-items: center;
    gap: 12px;
    height: var(--row);
    border-top: 1px solid var(--border-1);
  }
  .activity.cont {
    border-top-color: transparent;
  }
  .what,
  .clip {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  /* Beside the icon rail the fixed columns left the item a few letters: the trigger leaves the screen but is still read
     aloud (the global .sr-only declarations, as CSS cannot add a class), and a long item wraps instead of clipping. */
  @media (max-width: 720px) {
    .activity {
      grid-template-columns: 88px minmax(0, 1fr) auto;
      height: auto;
      min-height: var(--row);
      padding-block: 4px;
    }
    .activity > :nth-child(2) {
      position: absolute;
      width: 1px;
      height: 1px;
      padding: 0;
      margin: -1px;
      overflow: hidden;
      clip: rect(0 0 0 0);
      white-space: nowrap;
      border: 0;
    }
    .what {
      white-space: normal;
      overflow-wrap: anywhere;
    }
  }
  .outcome.quiet {
    color: var(--text-2);
  }
  .empty {
    padding: 8px 0;
  }
  /* System colours would flatten every segment into one: keep the hues, and outline the free track. */
  @media (forced-colors: active) {
    .seg,
    i.glyph {
      forced-color-adjust: none;
    }
    .seg.free,
    .glyph.free {
      background: Canvas;
      box-shadow: inset 0 0 0 1px CanvasText;
    }
  }
</style>

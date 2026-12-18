<script>
  import { api } from '../lib/api.js';
  import { sizeText } from '../lib/format.js';
  import { locale, msg, t } from '../lib/i18n.svelte.js';
  import Size from '../lib/Size.svelte';
  import Verdict from '../lib/Verdict.svelte';
  import { Sparkles } from '@lucide/svelte';

  let { go, refresh } = $props();

  // `undefined` while the first report is pending, `null` once it failed (the banner says why).
  let report = $state();
  let quarantineDays = $state(null);
  let approved = $state(new Set());
  let excluded = $state(new Set());
  // One flag for both long operations: they share a backend lock, so only one can run.
  let busy = $state(null);
  let result = $state(null);

  api.report().then((r) => (report = r), () => (report = null));
  api.status().then((s) => (quarantineDays = s.quarantine_days), () => {});

  // Claude's opinion is advice beside a row: it never ticks a box or changes a verdict.
  // The review header always says where it stands: a button that silently fails to appear reads as a missing feature.
  let ai = $state('pending');
  let opinions = $state(new Map());
  Promise.all([api.config(), api.aiKeySaved()]).then(
    ([c, key]) => (ai = !c.ai_review ? 'off' : key ? 'ready' : 'noKey'),
    () => (ai = 'error'),
  );

  const all = $derived(report?.candidates ?? []);
  const groups = $derived(['safe', 'review', 'keep'].map((verdict) => ({ verdict, rows: all.filter((c) => c.verdict === verdict) })).filter((g) => g.rows.length));
  const selectable = (c) => c.verdict !== 'keep' && c.action.type !== 'manual';
  const checked = (c) => (c.verdict === 'safe' ? !excluded.has(c.label) : approved.has(c.label));
  const selected = $derived(all.filter((c) => selectable(c) && checked(c)));
  const total = $derived(selected.reduce((n, c) => n + c.bytes, 0));
  const bounded = $derived(selected.some((c) => !c.exact));
  const quarantines = $derived(selected.some((c) => ['quarantine_stale_children', 'quarantine_path'].includes(c.action.type)));
  const compacts = $derived(selected.some((c) => c.action.type === 'compact_disk'));
  const summary = $derived(
    [
      t('candidates.selected', { count: selected.length }),
      bounded ? t('size.upTo', { size: sizeText(total) }) : sizeText(total),
      quarantines && quarantineDays ? t('candidates.restorable', { count: quarantineDays }) : '',
    ]
      .filter(Boolean)
      .join(' · '),
  );
  const outcome = $derived(
    result &&
      [
        t('candidates.result', result),
        result.freed_bytes ? t('candidates.freed', { size: sizeText(result.freed_bytes) }) : '',
        result.quarantined_bytes ? t('candidates.quarantined', { size: sizeText(result.quarantined_bytes) }) : '',
      ]
        .filter(Boolean)
        .join(' · '),
  );

  function toggle(c) {
    // A new selection starts the next run: the last one's result would describe something else.
    result = null;
    const safe = c.verdict === 'safe';
    const next = new Set(safe ? excluded : approved);
    next.has(c.label) ? next.delete(c.label) : next.add(c.label);
    if (safe) excluded = next;
    else approved = next;
  }

  async function ask() {
    busy = 'ai';
    try {
      opinions = new Map((await api.aiOpinions(locale())).map((o) => [o.label, o]));
    } catch {
      // Reported by the api layer.
    } finally {
      busy = null;
    }
  }

  async function scan() {
    busy = 'scan';
    result = null;
    // Opinions were about the previous list; a new scan may have changed the reasons.
    opinions = new Map();
    try {
      report = await api.report(true);
    } catch {
      // Reported by the api layer; the previous list stays on screen.
    } finally {
      busy = null;
    }
  }

  async function clean() {
    busy = 'clean';
    result = null;
    try {
      // Exactly what is ticked on screen, split by the verdict it was shown with: the backend
      // rescans, and a row ticked as safe must not count as an approval if it has become review.
      const labels = (verdict) => selected.filter((c) => c.verdict === verdict).map((c) => c.label);
      result = await api.clean(labels('safe'), labels('review'));
      opinions = new Map();
      approved = new Set();
      excluded = new Set();
      // `clean` scanned and cached a new report itself: asking for a fresh one would walk the disk twice.
      report = await api.report(false);
      refresh?.();
    } catch {
      // Reported by the api layer.
    } finally {
      busy = null;
    }
  }
</script>

<header>
  <h1>{t('nav.candidates')}</h1>
  <button class="btn quiet edge" disabled={busy !== null || report === undefined} onclick={scan}>{busy === 'scan' ? t('candidates.scanning') : t('candidates.scanAgain')}</button>
</header>

<p class="note" role="status">
  {#if busy === 'scan'}
    <span class="muted">{t('common.scanning')}</span>
  {:else if report === undefined}
    <span class="muted pending">{t('common.scanning')}</span>
  {/if}
</p>

{#if report}
  <div class="row col-head">
    <span></span><span>{t('history.item')}</span><span>{t('candidates.reason')}</span><span class="path">{t('candidates.location')}</span><span class="bytes">{t('history.size')}</span>
  </div>
  {#each groups as group (group.verdict)}
    <div class="group">
      <Verdict verdict={group.verdict} />
      <span class="muted">{group.rows.length} · <Size bytes={group.rows.reduce((n, c) => n + c.bytes, 0)} exact={group.rows.every((c) => c.exact)} /></span>
      {#if group.verdict === 'review'}
        <span class="ai">
          {#if ai === 'ready'}
            {#if opinions.size}<span class="muted clip">{t('candidates.aiNote')}</span>{/if}
            <button class="btn" disabled={busy !== null} onclick={ask}><Sparkles size={14} strokeWidth={1.75} />{busy === 'ai' ? t('candidates.asking') : t('candidates.askAi')}</button>
          {:else if ai === 'off' || ai === 'noKey'}
            <span class="muted clip">{t(ai === 'off' ? 'candidates.aiOff' : 'candidates.aiNoKey')}</span>
            <button class="btn quiet" onclick={() => go('settings')}>{t('candidates.openSettings')}</button>
          {:else if ai === 'error'}
            <span class="failed clip">{t('candidates.aiCheckFailed')}</span>
          {/if}
        </span>
      {/if}
    </div>
    {#each group.rows as c (c.label)}
      <div class="item" class:locked={!selectable(c)}>
        <!-- Only a row that can be ticked is a label: a click anywhere on it toggles the box. Notes sit outside it, so selecting their text does not. -->
        <svelte:element this={selectable(c) ? 'label' : 'div'} class="row line">
          {#if selectable(c)}
            <input type="checkbox" checked={checked(c)} disabled={busy !== null} onchange={() => toggle(c)} aria-label={t('candidates.include', { label: c.label })} />
          {:else}
            <span></span>
          {/if}
          <span class="label" title={`${c.label}
${c.path}`}>{c.label}</span>
          <span class="reason muted" title={msg(c.reason_text, c.reason)}>{msg(c.reason_text, c.reason)}</span>
          <!-- Right-to-left overflow keeps the end of the path, which names the item; `bdi` keeps the text itself in order. -->
          <span class="path mono muted" title={c.path}><bdi>{c.path}</bdi></span>
          <span class="bytes"><Size bytes={c.bytes} exact={c.exact} /></span>
        </svelte:element>
        {#if c.action.type === 'manual'}
          <p class="hint"><strong>{t('candidates.byHand')}</strong> · {msg(c.hint_text, c.action.hint)}</p>
        {/if}
        {#if opinions.has(c.label)}
          {@const o = opinions.get(c.label)}
          <p class="hint"><strong>{t('ai.opinion')}</strong> · <span class="leaning {o.leaning}">{t(`ai.${o.leaning}`)}</span> · {o.why}</p>
        {/if}
      </div>
    {/each}
  {:else}
    <p class="muted empty">{t('candidates.empty')}</p>
  {/each}
  {#if all.some((c) => !c.exact)}
    <p class="legend muted">≤ {t('size.upperBound')}</p>
  {/if}

  <footer>
    <div class="summary muted">
      {#if busy === 'clean'}
        <span class="pending" title={t('candidates.cleaningNote')}>{t('candidates.cleaningNote')}</span>
      {:else if outcome}
        <!-- The result stays beside the button that produced it, not at the top of a long list. -->
        <span class="outcome" class:failed={result.failed > 0} title={outcome}>{outcome}</span>
        {#if result.quarantined_bytes}<span class="on-disk">{t('candidates.stillOnDisk')}</span>{/if}
      {:else}
        <span title={summary}>{summary}</span>
        <!-- A move to quarantine frees nothing by itself, which the size next to the button could suggest. -->
        {#if quarantines}<span class="on-disk" title={t('candidates.stillOnDisk')}>{t('candidates.stillOnDisk')}</span>{/if}
        <!-- Said before the button is pressed: the prompt comes minutes later, after the scan. -->
        {#if compacts}<span class="on-disk" title={t('candidates.stopsDocker')}>{t('candidates.stopsDocker')}</span>{/if}
      {/if}
    </div>
    <span class="buttons">
      {#if outcome && result.quarantined_bytes && busy === null}
        <button class="btn quiet" onclick={() => go('quarantine')}>{t('candidates.openQuarantine')}</button>
      {/if}
      <button class="btn primary" disabled={busy !== null || !selected.length} onclick={clean}>{busy === 'clean' ? t('candidates.cleaning') : t('candidates.clean')}</button>
    </span>
  </footer>
{/if}

<style>
  header,
  footer {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 16px;
  }
  h1 {
    font: 600 20px/28px var(--font-sans);
    letter-spacing: -0.02em;
  }
  .note {
    min-height: 20px;
    margin: 4px 0 8px;
  }
  .failed {
    color: var(--danger);
  }
  .group {
    display: flex;
    align-items: center;
    gap: 12px;
    height: var(--row);
    margin-top: 12px;
    font-size: 12px;
  }
  .ai {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
    margin-left: auto;
  }
  .ai .btn {
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }
  .clip {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .col-head + .group {
    margin-top: 0;
  }
  .row {
    display: grid;
    grid-template-columns: 14px minmax(170px, 1.1fr) minmax(0, 2fr) minmax(0, 1fr) 84px;
    align-items: center;
    gap: 0 12px;
  }
  .col-head {
    height: 24px;
  }
  .item {
    padding: 0 8px;
    margin: 0 -8px;
    border-top: 1px solid var(--border-1);
    border-radius: var(--r-control);
    transition: background 120ms var(--ease);
  }
  .item:hover {
    background: var(--bg-1);
  }
  .line {
    min-height: var(--row);
  }
  .line > span {
    line-height: 31px;
  }
  .locked .label {
    color: var(--text-2);
  }
  .label,
  .path {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  /* Two lines: most reasons are one sentence that a single line cut in the middle. */
  .line > .reason {
    display: -webkit-box;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 2;
    overflow: hidden;
    padding: 6px 0;
    font-size: 12px;
    line-height: 16px;
  }
  .label {
    font-weight: 550;
  }
  .item .path {
    direction: rtl;
    text-align: left;
  }
  .bytes {
    text-align: right;
  }
  /* Aligned with the item column: checkbox width plus the grid gap. */
  .hint {
    margin: -2px 0 0 26px;
    padding-bottom: 8px;
    color: var(--text-2);
    font-size: 12px;
    line-height: 16px;
    text-wrap: pretty;
    user-select: text;
  }
  .hint strong {
    font-weight: 550;
    color: var(--text-1);
  }
  .leaning {
    font-weight: 550;
  }
  .leaning.likely_unused {
    color: var(--safe);
  }
  .leaning.still_used {
    color: var(--review);
  }
  .legend {
    margin-top: 12px;
    font-size: 12px;
    line-height: 16px;
  }
  .buttons {
    display: flex;
    gap: 8px;
  }
  footer {
    position: sticky;
    bottom: -32px;
    margin: 24px -32px -32px;
    padding: 12px 32px;
    background: var(--bg-0);
    border-top: 1px solid var(--border-1);
  }
  .summary {
    display: grid;
    min-width: 0;
  }
  .summary .outcome {
    color: var(--text-1);
  }
  .summary .outcome.failed {
    color: var(--danger);
  }
  .summary span {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .on-disk {
    font-size: 12px;
    line-height: 16px;
  }
  /* A narrow window cannot hold both prose columns; the path stays in each row's tooltip. */
  @media (max-width: 960px) {
    .row {
      grid-template-columns: 14px minmax(150px, 1fr) minmax(0, 1.6fr) 84px;
    }
    .path {
      display: none;
    }
  }
</style>

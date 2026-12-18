<script>
  import { api } from '../lib/api.js';
  import { sizeText } from '../lib/format.js';
  import { locale, t } from '../lib/i18n.svelte.js';
  import Size from '../lib/Size.svelte';
  import Verdict from '../lib/Verdict.svelte';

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
  let aiReady = $state(false);
  let opinions = $state(new Map());
  Promise.all([api.config(), api.aiKeySaved()]).then(([c, key]) => (aiReady = c.ai_review && key), () => {});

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
  {#if busy === 'clean'}
    <span class="muted">{t('candidates.cleaningNote')}</span>
  {:else if busy === 'scan'}
    <span class="muted">{t('common.scanning')}</span>
  {:else if report === undefined}
    <span class="muted pending">{t('common.scanning')}</span>
  {:else if outcome}
    <span class:failed={result.failed > 0}>{outcome}</span>
  {/if}
</p>

{#if report}
  <div class="row col-head">
    <span></span><span>{t('history.item')}</span><span>{t('candidates.reason')}</span><span class="path">{t('candidates.location')}</span><span class="bytes">{t('history.size')}</span>
  </div>
  {#each groups as group (group.verdict)}
    <div class="group">
      <Verdict verdict={group.verdict} />
      <span class="muted">{group.rows.length} · {sizeText(group.rows.reduce((n, c) => n + c.bytes, 0))}</span>
      {#if group.verdict === 'review' && aiReady}
        <span class="ai muted">{opinions.size ? t('candidates.aiNote') : ''}</span>
        <button class="btn quiet" disabled={busy !== null} onclick={ask}>{busy === 'ai' ? t('candidates.asking') : t('candidates.askAi')}</button>
      {/if}
    </div>
    {#each group.rows as c (c.label)}
      <!-- Only a row that can be ticked is a label: a click anywhere on it toggles the box. -->
      <svelte:element this={selectable(c) ? 'label' : 'div'} class="row item" class:locked={!selectable(c)}>
        {#if selectable(c)}
          <input type="checkbox" checked={checked(c)} disabled={busy !== null} onchange={() => toggle(c)} aria-label={t('candidates.include', { label: c.label })} />
        {:else}
          <span></span>
        {/if}
        <span class="label" title={`${c.label}
${c.path}`}>{c.label}</span>
        <span class="reason muted" title={c.reason}>{c.reason}</span>
        <!-- Right-to-left overflow keeps the end of the path, which names the item; `bdi` keeps the text itself in order. -->
        <span class="path mono muted" title={c.path}><bdi>{c.path}</bdi></span>
        <span class="bytes"><Size bytes={c.bytes} exact={c.exact} /></span>
        {#if c.action.type === 'manual'}
          <span class="hint"><strong>{t('candidates.byHand')}</strong> · {c.action.hint}</span>
        {/if}
        {#if opinions.has(c.label)}
          {@const o = opinions.get(c.label)}
          <span class="hint"><strong>{t('ai.opinion')}</strong> · {t(`ai.${o.leaning}`)} · {o.why}</span>
        {/if}
      </svelte:element>
    {/each}
  {:else}
    <p class="muted empty">{t('candidates.empty')}</p>
  {/each}

  <footer>
    <div class="summary muted">
      <span title={summary}>{summary}</span>
      <!-- A move to quarantine frees nothing by itself, which the size next to the button could suggest. -->
      {#if quarantines}<span class="on-disk" title={t('candidates.stillOnDisk')}>{t('candidates.stillOnDisk')}</span>{/if}
      <!-- Said before the button is pressed: the prompt comes minutes later, after the scan. -->
      {#if compacts}<span class="on-disk" title={t('candidates.stopsDocker')}>{t('candidates.stopsDocker')}</span>{/if}
    </div>
    <button class="btn primary" disabled={busy !== null || !selected.length} onclick={clean}>{busy === 'clean' ? t('candidates.cleaning') : t('candidates.clean')}</button>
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
  .note .failed {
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
    margin-left: auto;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .col-head + .group {
    margin-top: 0;
  }
  .row {
    display: grid;
    grid-template-columns: 14px minmax(150px, 0.9fr) minmax(0, 1.9fr) minmax(0, 1.1fr) 84px;
    align-items: center;
    gap: 0 12px;
    padding: 0 8px;
    margin: 0 -8px;
  }
  .col-head {
    height: 24px;
  }
  .item {
    min-height: var(--row);
    border-top: 1px solid var(--border-1);
    border-radius: var(--r-control);
    transition: background 120ms var(--ease);
  }
  .item:hover {
    background: var(--bg-1);
  }
  .item > span:not(.hint) {
    line-height: 31px;
  }
  .locked .label {
    color: var(--text-2);
  }
  .label,
  .reason,
  .path {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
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
  .hint {
    grid-column: 2 / -1;
    padding-bottom: 8px;
    margin-top: -2px;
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

<script>
  import { api } from '../lib/api.js';
  import { ago, sizeText } from '../lib/format.js';
  import { enLang, locale, msg, t } from '../lib/i18n.svelte.js';
  import { clearResult, lastResult, running, start, trackReport } from '../lib/run.svelte.js';
  import Code, { plain } from '../lib/Code.svelte';
  import Size from '../lib/Size.svelte';
  import Verdict from '../lib/Verdict.svelte';
  import { Hand, Lock, RefreshCw, Sparkles } from '@lucide/svelte';
  import { onDestroy } from 'svelte';

  let { go, refresh } = $props();

  // `undefined` while the first report is pending, `null` once it failed (the banner says why).
  let report = $state();
  let quarantineDays = $state(null);
  let approved = $state(new Set());
  let excluded = $state(new Set());
  // One flag for both long operations: they share a backend lock, so only one can run.
  let busy = $state(null);
  const result = $derived(lastResult());

  // A run awaited below may answer first, and its report is newer than the cached one.
  trackReport(api.report()).then((r) => report === undefined && (report = r), () => report === undefined && (report = null));
  // A clean or rescan started before the screen was last left: wait for that same run.
  if (running()) {
    const run = running();
    // Two plain assignments: Svelte reads a destructuring assignment to state as a one-off read and warns.
    if (run.selection) {
      approved = run.selection.approved;
      excluded = run.selection.excluded;
    }
    follow(run);
  }
  // A result is shown once, on the visit that sees the run end: on a later visit the list and the
  // ticks are new, and the old counts would stand in for the summary of what is selected now.
  // A clean is still settling while its report reloads, after the run itself has ended.
  onDestroy(() => running() || busy === 'clean' || clearResult());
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
  const moves = ['quarantine_stale_children', 'quarantine_path', 'quarantine_stale'];
  const quarantines = $derived(selected.some((c) => moves.includes(c.action.type)));
  // Docker's disk is the one whose compaction stops something; a WSL distribution must be stopped by the user.
  const compacts = $derived(selected.some((c) => c.action.type === 'compact_disk' && c.label === 'Docker data disk'));
  const compactsWsl = $derived(selected.some((c) => c.action.type === 'compact_disk' && c.label !== 'Docker data disk'));
  // Ticked review items that nothing brings back: a tool's cleaner or Git deletes them for good. A safe
  // one is provably lossless, a quarantine is restorable and a compaction keeps every byte of data.
  const lasting = $derived(selected.filter((c) => c.verdict === 'review' && ![...moves, 'compact_disk'].includes(c.action.type)));
  // With any of those ticked, the first press only arms the button, as Quarantine does for a deletion.
  let armed = $state(false);
  let armedAt = 0;
  const summary = $derived(
    [
      t('candidates.selected', { count: selected.length }),
      bounded ? t('size.upTo', { size: sizeText(total) }) : sizeText(total),
      quarantines && quarantineDays ? t('candidates.restorable', { count: quarantineDays }) : '',
    ]
      .filter(Boolean)
      .join(' · '),
  );
  // Zero counts are noise. With none at all the run acted on nothing: what was ticked changed or went away in the rescan.
  const counts = $derived(result ? ['done', 'skipped', 'failed'].filter((k) => result[k] > 0) : []);
  const outcome = $derived(
    result &&
      (counts.length
        ? [
            ...counts.map((k) => t(`candidates.${k}`, { count: result[k] })),
            // Freed before quarantined, as in History.
            result.freed_bytes ? t('candidates.freed', { size: sizeText(result.freed_bytes) }) : '',
            result.quarantined_bytes ? t('candidates.quarantined', { size: sizeText(result.quarantined_bytes) }) : '',
          ]
            .filter(Boolean)
            .join(' · ')
        : t('candidates.nothingDone')),
  );

  function toggle(c) {
    // A new selection starts the next run: the last one's result would describe something else.
    clearResult();
    armed = false;
    const safe = c.verdict === 'safe';
    const next = new Set(safe ? excluded : approved);
    next.has(c.label) ? next.delete(c.label) : next.add(c.label);
    if (safe) excluded = next;
    else approved = next;
  }

  // The buttons stay enabled while busy so they keep focus: these guards stand in for `disabled`.
  async function ask() {
    if (busy !== null) return;
    busy = 'ai';
    try {
      opinions = new Map((await api.aiOpinions(locale())).map((o) => [o.label, o]));
    } catch {
      // Reported by the api layer.
    } finally {
      busy = null;
    }
  }

  function scan() {
    if (busy !== null || report === undefined) return;
    // Opinions were about the previous list; a new scan may have changed the reasons.
    opinions = new Map();
    follow(start('scan', api.report(true)));
  }

  function clean() {
    if (busy !== null || !selected.length) return;
    if (lasting.length && !armed) {
      armed = true;
      armedAt = Date.now();
      return;
    }
    // The second half of a double-click is not a confirmation.
    if (armed && Date.now() - armedAt < 500) return;
    armed = false;
    // Exactly what is ticked on screen, split by the verdict it was shown with: the backend
    // rescans, and a row ticked as safe must not count as an approval if it has become review.
    const labels = (verdict) => selected.filter((c) => c.verdict === verdict).map((c) => c.label);
    follow(start('clean', api.clean(labels('safe'), labels('review')), { approved, excluded }));
  }

  // Shared by a run started here and one found still going when the screen opens.
  async function follow(run) {
    busy = run.kind;
    try {
      const value = await run.promise;
      // A failure was reported by the api layer; the previous list stays on screen.
      if (value === undefined) return;
      if (run.kind === 'scan') {
        report = value;
        return;
      }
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

<header class="page-head">
  <div>
    <h1>{t('nav.candidates')}</h1>
    <!-- Live region: the "Scanned …" line replacing "Scanning" is how a screen reader hears that a scan ended. -->
    <p class="sub" role="status">
      {#if busy === 'scan'}{t('common.scanning')}
      {:else if report === undefined}<span class="pending">{t('common.scanning')}</span>
      {:else if report}{t('candidates.scannedAgo', { when: ago(report.scanned_at_ms) })}{/if}
    </p>
  </div>
  <button class="btn quiet edge spin-icon" aria-disabled={busy !== null || report === undefined} aria-busy={busy === 'scan'} onclick={scan}><RefreshCw size={14} strokeWidth={1.75} aria-hidden="true" /><span class="swap"><span class={{ off: busy === 'scan' }}>{t('candidates.scanAgain')}</span><span class={{ off: busy !== 'scan' }}>{t('candidates.scanning')}</span></span></button>
</header>

{#if report}
  <div class="row col-head">
    <span></span><span>{t('history.item')} · {t('candidates.location')}</span><span>{t('candidates.reason')}</span><span class="bytes">{t('history.size')}</span>
  </div>
  {#each groups as group (group.verdict)}
    <div class="group">
      <h2 class="band"><Verdict verdict={group.verdict} /><span class="muted count">{group.rows.length}</span></h2>
      {#if group.verdict === 'review'}
        <span class="ai">
          {#if ai === 'ready'}
            {#if opinions.size}<span class="muted clip" title={t('candidates.aiNote')}>{t('candidates.aiNote')}</span>{/if}
            <button class="btn" aria-disabled={busy !== null} onclick={ask}><Sparkles size={14} strokeWidth={1.75} aria-hidden="true" /><span class="swap"><span class={{ off: busy === 'ai' }}>{t('candidates.askAi')}</span><span class={{ off: busy !== 'ai' }}>{t('candidates.asking')}</span></span></button>
          {:else if ai === 'off' || ai === 'noKey'}
            <span class="muted clip" title={t(ai === 'off' ? 'candidates.aiOff' : 'candidates.aiNoKey')}>{t(ai === 'off' ? 'candidates.aiOff' : 'candidates.aiNoKey')}</span>
            <button class="btn quiet" onclick={() => go('settings')}>{t('candidates.openSettings')}</button>
          {:else if ai === 'error'}
            <span class="failed clip" title={t('candidates.aiCheckFailed')}>{t('candidates.aiCheckFailed')}</span>
          {/if}
        </span>
      {/if}
      <span class="total"><Size bytes={group.rows.reduce((n, c) => n + c.bytes, 0)} exact={group.rows.every((c) => c.exact)} /></span>
    </div>
    {#each group.rows as c, j (c.label)}
      <div class={['item hover-row', { keep: c.verdict === 'keep', static: !selectable(c) || busy !== null }]}>
        <!-- Only a row that can be ticked is a label: a click anywhere on it toggles the box. Notes sit outside it, so selecting their text does not. -->
        <svelte:element this={selectable(c) ? 'label' : 'div'} class="row line">
          {#if selectable(c)}
            <input type="checkbox" checked={checked(c)} disabled={busy !== null} onchange={() => toggle(c)} aria-label={t('candidates.include', { label: c.label })} aria-describedby="why-{group.verdict}-{j} where-{group.verdict}-{j} size-{group.verdict}-{j}" />
          {:else}
            <!-- Says why the box is missing: kept on purpose, or an action sweep leaves to the user. -->
            <span class="glyph" aria-hidden="true">{#if c.verdict === 'keep'}<Lock size={14} strokeWidth={1.75} />{:else}<Hand size={14} strokeWidth={1.75} />{/if}</span>
          {/if}
          <span class="cell">
            <span class="label" title={c.label}>{c.label}</span>
            <!-- Right-to-left overflow keeps the end of the path, which names the item; `bdi` keeps the text itself in order. -->
            <span class="path mono" id="where-{group.verdict}-{j}" title={c.path}><bdi>{c.path}</bdi></span>
          </span>
          <span class="reason muted" id="why-{group.verdict}-{j}" lang={enLang(c.reason_text)} title={plain(msg(c.reason_text, c.reason))}><Code text={msg(c.reason_text, c.reason)} /></span>
          <span class="bytes" id="size-{group.verdict}-{j}"><Size bytes={c.bytes} exact={c.exact} /></span>
        </svelte:element>
        {#if c.action.type === 'manual'}
          <!-- `lang` on the engine hint alone: the "By hand" label before it is always translated. -->
          <p class="hint"><strong>{t('candidates.byHand')}</strong> · <span lang={enLang(c.hint_text)}><Code text={msg(c.hint_text, c.action.hint)} copyable /></span></p>
        {/if}
        {#if opinions.has(c.label)}
          {const o = $derived(opinions.get(c.label))}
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

  <footer class="sticky-foot">
    <div class="summary muted" role="status">
      {#if busy === 'clean'}
        <span title={t('candidates.cleaningNote')}>{t('candidates.cleaningNote')}</span>
      {:else if armed}
        <span title={summary}>{summary}</span>
        <span class="on-disk warn">{t('candidates.confirmHint', { count: lasting.length })}</span>
      {:else if outcome}
        <!-- The result stays beside the button that produced it, not at the top of a long list.
             Status is carried by the words and the colour, never by an icon. -->
        <span class={['outcome', { failed: result.failed > 0 }]} title={outcome}>{outcome}</span>
        {#if result.quarantined_bytes}<span class="on-disk">{t('candidates.stillOnDisk')}</span>{/if}
      {:else}
        <span title={summary}>{summary}</span>
        <!-- A move to quarantine frees nothing by itself, which the size next to the button could suggest. -->
        {#if quarantines}<span class="on-disk" title={t('candidates.stillOnDisk')}>{t('candidates.stillOnDisk')}</span>{/if}
        <!-- Said before the button is pressed: the prompt comes minutes later, after the scan. -->
        {#if compacts}<span class="on-disk" title={t('candidates.stopsDocker')}>{t('candidates.stopsDocker')}</span>{/if}
        {#if compactsWsl}<span class="on-disk" title={t('candidates.compactsWsl')}>{t('candidates.compactsWsl')}</span>{/if}
      {/if}
    </div>
    <span class="buttons">
      {#if outcome && busy === null}
        <button class="btn quiet" onclick={() => go('history')}>{t('overview.allHistory')}</button>
      {/if}
      {#if outcome && result.quarantined_bytes && busy === null}
        <button class="btn quiet" onclick={() => go('quarantine')}>{t('candidates.openQuarantine')}</button>
      {/if}
      <button class={['btn primary', { danger: armed, armed }]} aria-disabled={busy !== null || !selected.length} aria-busy={busy === 'clean'} onclick={clean} onblur={() => (armed = false)} onkeydown={(e) => {
        if (e.key === 'Escape') armed = false;
        // A held Enter repeats clicks past the 500 ms guard, which would confirm without a second gesture.
        else if (e.key === 'Enter' && e.repeat) e.preventDefault();
      }}><span class="swap"><span class={{ off: armed }}>{t('candidates.clean')}</span><span class={{ off: !armed }}>{t('candidates.confirmClean')}</span></span></button>
    </span>
  </footer>
{:else if report === null}
  <!-- "Scan again" above stays enabled and is the retry. -->
  <p class="muted empty">{t('common.loadFailed')}</p>
{/if}

<style>
  footer {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 16px;
  }
  /* Keeps the header height when the status line is empty, so the list does not jump. */
  .sub {
    min-height: 20px;
  }
  .failed {
    color: var(--danger);
  }
  /* Sticks under the column header: `main` measures sticky offsets from inside its 24px top padding. */
  .group {
    position: sticky;
    top: 0;
    z-index: 1;
    display: flex;
    align-items: center;
    gap: 12px;
    min-height: 36px;
    margin: 12px -8px 0;
    padding-inline: 8px;
    background: var(--bg-0);
    font-size: 13px;
  }
  /* Drawn below the band like a shadow would be, so it lands on the first row's own hairline instead
     of doubling it, and inset like the row hairlines so it ends on the content edge. */
  .group::after {
    content: '';
    position: absolute;
    left: 8px;
    right: 8px;
    bottom: -1px;
    height: 1px;
    background: var(--border-1);
    pointer-events: none;
  }
  /* A heading for screen-reader navigation that leaves the band's flex layout and type untouched. */
  .band {
    display: contents;
    font: inherit;
  }
  /* bg-1 is only a shade off the band's bg-0 in dark, so the pill steps up to bg-2 there. */
  .count {
    margin-right: auto;
    padding: 0 6px;
    border-radius: 8px;
    background: light-dark(var(--bg-1), var(--bg-2));
    font: 500 11px/16px var(--font-sans);
  }
  /* As wide as the size column, so the group total sits under the row sizes. */
  .total {
    min-width: 88px;
    text-align: right;
    font-weight: 600;
  }
  /* Smaller and dimmer than the group count and total, which are what the band is for. */
  .ai {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
    font-size: 12px;
  }
  /* On the notes, not on `.ai`: the Ask button inherits its colour and must stay a full-strength control. */
  .ai .muted {
    color: var(--text-3);
  }
  .ai .btn {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    height: 24px;
    font-weight: 500;
  }
  .clip {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  /* Two lines: in the longer languages one line cut the note mid-sentence; the band grows to fit. */
  .ai .clip {
    white-space: normal;
    display: -webkit-box;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    line-height: 16px;
  }
  .col-head + .group {
    margin-top: 0;
  }
  .row {
    display: grid;
    grid-template-columns: 16px minmax(200px, 1.2fr) minmax(0, 2fr) 88px;
    align-items: center;
    gap: 0 12px;
  }
  /* -24px pins it to the top of the scroll area, above the 24px padding where the group sticks. */
  .col-head {
    position: sticky;
    top: -24px;
    z-index: 2;
    height: 24px;
    margin-inline: -8px;
    padding-inline: 8px;
    background: var(--bg-0);
  }
  /* Shows which row the keyboard is on; before the ticked rules so a ticked row keeps its tint. */
  .item:has(input:focus-visible) {
    background: var(--bg-1);
  }
  /* `title` is mouse-only: keyboard focus unfolds the cut text instead. Not on mouse focus, which
     would grow the row under the pointer. */
  .item:has(input:focus-visible) .label {
    white-space: normal;
  }
  .item:has(input:focus-visible) .path {
    direction: ltr;
    white-space: normal;
    overflow-wrap: anywhere;
  }
  /* Block, not an unclamped -webkit-box: that one lays each `code` out as its own stacked item. */
  .item:has(input:focus-visible) .line > .reason {
    display: block;
    -webkit-line-clamp: unset;
    line-clamp: unset;
  }
  .item:has(input:checked) {
    background: var(--tint-accent);
  }
  .item:has(input:checked):hover {
    background: var(--tint-accent-hover);
  }
  .item:has(input:checked)::before,
  .item:has(input:checked) + .item::before {
    opacity: 0;
  }
  /* Kept and by-hand rows, and every row while a run holds the boxes, are not clickable: no hover box.
     The hairlines the global hover hides come back, except next to a ticked band. */
  .item.static:not(:has(input:checked)):hover {
    background: transparent;
  }
  :is(.group, .item:not(:has(input:checked))) + .item.static:not(:has(input:checked)):hover::before,
  .item.static:not(:has(input:checked)):hover + .item:not(:has(input:checked))::before {
    opacity: 1;
  }
  /* Darker than the resting border, a hint that the click lands here. */
  .item:hover input:not(:checked):not(:disabled) {
    border-color: var(--text-2);
  }
  /* Consecutive ticked rows read as one band: only its outer corners stay rounded, inner ones would notch it. */
  .item:has(input:checked) + .item:has(input:checked) {
    border-top-left-radius: 0;
    border-top-right-radius: 0;
  }
  .item:has(input:checked):has(+ .item input:checked) {
    border-bottom-left-radius: 0;
    border-bottom-right-radius: 0;
  }
  .line {
    min-height: var(--row-lg);
    padding: 4px 0;
    align-items: center;
  }
  .glyph {
    display: grid;
    place-items: center;
    color: var(--text-3);
  }
  /* Only a kept row is dimmed: a manual row is still something to act on. */
  .keep .label {
    color: var(--text-2);
  }
  .cell {
    display: grid;
    min-width: 0;
  }
  .label,
  .path {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  /* Two lines: most reasons are one sentence that a single line cut in the middle. No padding:
     it would show the top of a clamped third line. */
  .line > .reason {
    display: -webkit-box;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    overflow: hidden;
    font-size: 12px;
    line-height: 16px;
    text-wrap: pretty;
  }
  .label {
    font-weight: 550;
    font-size: 13px;
    line-height: 20px;
  }
  .path {
    font-size: 11px;
    line-height: 16px;
    color: var(--text-3);
    /* Geist Mono is wide at 11px: tighter tracking shows a few more characters before the cut. */
    letter-spacing: -0.02em;
    direction: rtl;
    text-align: left;
  }
  .bytes {
    text-align: right;
  }
  /* Aligned with the item column: checkbox width plus the grid gap. */
  .hint {
    margin: -2px 0 0 28px;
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
    /* Above the sticky group bands, which would otherwise scroll over it from below. */
    z-index: 2;
    margin: 24px -32px -32px;
    padding: 12px 32px;
    background: var(--bg-0);
    border-top: 1px solid var(--border-1);
  }
  .summary {
    display: grid;
    min-width: 0;
  }
  /* The first line is what the button acts on; the notes under it may wrap. */
  .summary > :first-child {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--text-1);
    font-weight: 550;
  }
  .summary .outcome.failed,
  .summary .warn {
    color: var(--danger);
  }
  /* Two lines rather than one cut short: these notes change what the click does. */
  .on-disk {
    display: -webkit-box;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    overflow: hidden;
    white-space: normal;
    font-size: 12px;
    line-height: 16px;
  }
  /* The reason column fell to some 90px, too little for the sentence that justifies the verdict: it moves under the
     name at full width and keeps its two-line clamp. Same threshold as Quarantine: under 600px of content either side
     of the sidebar's 720px collapse. */
  @media (max-width: 860px) {
    .row {
      grid-template-columns: 16px minmax(0, 1fr) 88px;
    }
    .line > .reason {
      grid-column: 2 / -1;
      grid-row: 2;
    }
    .col-head > span:nth-child(3) {
      display: none;
    }
  }
  /* Beside the icon rail the AI note had some 70px between the count and the total, enough for two words: it takes
     its own line under them. The top padding keeps the first line where the 36px band centres it. */
  @media (max-width: 720px) {
    .group {
      flex-wrap: wrap;
      row-gap: 0;
      padding-block: 8px 6px;
    }
    .ai {
      order: 1;
      flex-basis: 100%;
    }
  }
</style>

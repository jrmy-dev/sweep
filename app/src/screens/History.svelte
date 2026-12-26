<script>
  import { api } from '../lib/api.js';
  import { absolute, sizeText } from '../lib/format.js';
  import { locale, msg, t, tr } from '../lib/i18n.svelte.js';
  import Code, { plain } from '../lib/Code.svelte';
  import Size from '../lib/Size.svelte';
  import { ChevronRight } from '@lucide/svelte';

  // `undefined` while the request is pending, `null` once it failed (the banner says why).
  let entries = $state();
  let trigger = $state('all');
  let open = $state(null);
  function load() {
    entries = undefined;
    // The position is the only unique handle: one run writes several entries within the same millisecond.
    api.history().then((h) => (entries = h.map((e, id) => ({ ...e, id }))), () => (entries = null));
  }
  load();

  const triggers = ['all', 'daemon', 'manual', 'session'];
  const count = (name) => (name === 'all' ? entries.length : entries.filter((e) => e.trigger === name).length);
  const shown = $derived((entries ?? []).filter((e) => trigger === 'all' || e.trigger === trigger));

  const sum = (statuses) => shown.filter((e) => statuses.includes(e.status)).reduce((n, e) => n + e.bytes, 0);
  const totals = $derived.by(() => {
    const freed = sum(['done', 'purged']);
    const moved = sum(['quarantined']);
    const parts = [freed && t('candidates.freed', { size: sizeText(freed) }), moved && t('candidates.quarantined', { size: sizeText(moved) })];
    return parts.filter(Boolean);
  });

  const midnight = (ms) => {
    const d = new Date(ms);
    return new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime();
  };
  function dayLabel(ms) {
    // Rounded: a day across a daylight saving change lasts 23 or 25 hours.
    const back = Math.round((midnight(Date.now()) - midnight(ms)) / 86_400_000);
    if (back === 0 || back === 1) return new Intl.RelativeTimeFormat(locale(), { numeric: 'auto' }).format(back === 0 ? 0 : -1, 'day');
    const year = new Date(ms).getFullYear() !== new Date().getFullYear() ? 'numeric' : undefined;
    return new Intl.DateTimeFormat(locale(), { weekday: 'long', day: 'numeric', month: 'long', year }).format(ms);
  }
  const time = (ms) => new Intl.DateTimeFormat(locale(), { hour: '2-digit', minute: '2-digit' }).format(ms);

  // Holds the place of the wrapped sentence in a translated wrapper, so each part can carry its own language.
  const SLOT = '\u0000';
  // The journal is written in English; `detail_text` translates it when the engine had a key for the sentence.
  // A wrapper (`journal.not_safe`…) gets the sentence it wraps in `params.reason`, and that one's key, if any, in `params.reason_key`.
  function detail(e) {
    if (!e.detail) return [];
    const params = e.detail_text?.params ?? {};
    const outer = msg(e.detail_text && { key: e.detail_text.key, params: { ...params, reason: SLOT } }, null);
    if (outer === null) return [{ text: e.detail, lang: 'en' }];
    const [before, after] = outer.split(SLOT);
    if (after === undefined) return [{ text: outer }];
    const inner = params.reason_key ? msg({ key: params.reason_key, params }, null) : null;
    return [{ text: before }, inner === null ? { text: params.reason ?? '', lang: 'en' } : { text: inner }, { text: after }];
  }

  // A row that opens a day always shows its time and trigger, even within the same run.
  const rows = $derived(
    shown.map((e, i) => {
      const prev = shown[i - 1];
      const day = !prev || midnight(prev.at_ms) !== midnight(e.at_ms) ? dayLabel(e.at_ms) : null;
      const parts = detail(e);
      return { e, day, cont: !day && prev.run_id === e.run_id, parts, line: parts.map((p) => p.text).join('') };
    }),
  );
</script>

{#snippet sentence(parts)}{#each parts as p, i (i)}<span lang={p.lang}><Code text={p.text} /></span>{/each}{/snippet}

<header class="page-head">
  <div>
    <h1>{t('nav.history')}</h1>
    <!-- The parts wrap as wholes and draw their own dot; the empty case keeps the line's height so the list does not jump.
         The drawn dot is silent: the hidden separator gives a screen reader the line as it was written, "freed · moved". -->
    <p class="sub">{#each totals as p, i (i)}<span class="part">{#if i}<span class="sr-only">{' · '}</span>{/if}{p}</span>{:else}{'\u00a0'}{/each}</p>
  </div>
  <div class="segmented" role="group" aria-label={t('history.filter')}>
    {#each triggers as name (name)}
      <button aria-pressed={trigger === name} class={{ zero: entries && count(name) === 0 }} onclick={() => (trigger = name)}>{tr('trigger', name)}<span class={['count', { hold: !entries }]}>{entries ? count(name) : 0}</span></button>
    {/each}
  </div>
</header>

<!-- The container the narrow-window column rules measure. -->
<div class="frame">
<!-- One grid for all rows, so the short columns size themselves to the longest translated value. -->
<div class="list">
<!-- The hidden sizers hold every value a max-content column can show, so its width does not follow the rows on screen. -->
<div class={['row col-head', { hold: !entries?.length }]}>
  <span>{t('history.when')}{#each [10, 22] as h (h)}<span class="sizer" aria-hidden="true">{time(new Date(2000, 0, 1, h).getTime())}</span>{/each}</span><span class="trigger">{t('history.trigger')}{#each ['daemon', 'manual', 'session'] as k (k)}<span class="sizer" aria-hidden="true">{tr('trigger', k)}</span>{/each}</span><span class="action">{t('history.action')}{#each ['run_tool_cleaner', 'git_worktree_remove', 'quarantine', 'purge', 'compact_disk', 'restore', 'manual'] as k (k)}<span class="sizer" aria-hidden="true">{tr('action', k)}</span>{/each}</span><span>{t('history.item')}</span><span>{t('history.result')}</span><span class="right">{t('history.size')}{#each [88.8 * 1024 ** 3, 1023 * 1024] as b (b)}<span class="sizer" aria-hidden="true">{sizeText(b)}</span>{/each}</span><span></span>
</div>
{#if entries}
  {#each rows as { e, day, cont, parts, line } (e.id)}
    {const status = $derived(tr('status', e.status))}
    {#if day}<h2 class="day">{day}</h2>{/if}
    <button class={['row entry hover-row', { cont }]} aria-expanded={open === e.id} onclick={() => (open = open === e.id ? null : e.id)}>
      <!-- A run's later rows hide its time and trigger on screen only: a screen reader still names each row in full. -->
      <span class="muted" title={absolute(e.at_ms)}>{#if cont}<span class="sr-only">{time(e.at_ms)}</span>{:else}{time(e.at_ms)}{/if}</span>
      <span class="muted clip trigger">{#if cont}<span class="sr-only">{tr('trigger', e.trigger)}</span>{:else}{tr('trigger', e.trigger)}{/if}</span>
      <span class="action clip" title={tr('action', e.action)}>{tr('action', e.action)}</span>
      <span class="label clip" title={e.label}>{e.label}</span>
      <span class="result clip" title={e.detail ? `${status} · ${plain(line)}` : status}><span class="st {e.status}">{status}</span>{#if e.detail}<span class="detail">{' · '}{@render sentence(parts)}</span>{/if}</span>
      <span class="right">{#if e.bytes > 0}<Size bytes={e.bytes} />{:else}<span class="muted">–</span>{/if}</span>
      <!-- Says the row opens: nothing else on it looks like a control. -->
      <span class="chevron"><ChevronRight size={14} strokeWidth={1.75} /></span>
    </button>
    {#if open === e.id}
      <dl>
        <dt>{t('history.when')}</dt><dd>{absolute(e.at_ms)}</dd>
        <dt class="narrowest-only">{t('history.trigger')}</dt><dd class="narrowest-only">{tr('trigger', e.trigger)}</dd>
        <dt class="narrow-only">{t('history.action')}</dt><dd class="narrow-only">{tr('action', e.action)}</dd>
        <dt>{t('history.path')}</dt><dd class="mono">{e.path}</dd>
        <!-- The engine's own words stay at hand when the line is translated: for a system error, Windows' message. -->
        {#if e.detail}<dt>{t('history.result')}</dt><dd title={line !== e.detail ? plain(e.detail) : undefined}>{@render sentence(parts)}</dd>{/if}
        {#if e.note}<dt>{t('history.note')}</dt><dd class="mono" lang="en">{e.note}</dd>{/if}
      </dl>
    {/if}
  {:else}
    <p class="muted empty">{t('history.empty')}</p>
  {/each}
{:else if entries === undefined}
  <p class="muted empty pending">{t('common.loading')}</p>
{:else}
  <p class="muted empty">{t('common.loadFailed')} <button class="btn quiet" onclick={load}>{t('common.retry')}</button></p>
{/if}
</div>
</div>

<style>
  /* When, origin, action and size take their real width in every language, where fixed widths clipped them;
     item and result share the rest, item a little more since it names what the row is about. */
  .list {
    display: grid;
    grid-template-columns: max-content max-content max-content minmax(0, 1.2fr) minmax(0, 1fr) max-content 14px;
    column-gap: 16px;
  }
  /* Takes the width of a row value but no height; the row font, since .col-head sets its own, smaller one
     (tabular figures included, which the font shorthand there resets). */
  .sizer {
    display: block;
    height: 0;
    overflow: hidden;
    visibility: hidden;
    white-space: nowrap;
    font: 400 13px/0 var(--font-sans);
    font-variant-numeric: tabular-nums;
    letter-spacing: 0;
  }
  /* Keeps the box's size while it has nothing to show: headers over a loading or error message, a count still unknown. */
  .hold {
    visibility: hidden;
  }
  /* The -8px margin and 8px padding of .hover-row cancel out at the subgrid's edges, so cells stay on the shared tracks. */
  .row {
    display: grid;
    grid-template-columns: subgrid;
    grid-column: 1 / -1;
    align-items: center;
    height: var(--row);
  }
  .day,
  dl,
  .empty {
    grid-column: 1 / -1;
  }
  /* Sticks above the day headings while the list scrolls; -24px cancels the padding of main. */
  .col-head {
    position: sticky;
    top: -24px;
    z-index: 2;
    height: 24px;
    margin-inline: -8px;
    padding-inline: 8px;
    background: var(--bg-0);
  }
  /* Block rather than flex: ::first-letter does not apply to a flex container. */
  .day {
    position: sticky;
    top: 0;
    z-index: 1;
    height: 28px;
    margin: 8px -8px 0;
    padding: 8px 8px 4px;
    background: var(--bg-0);
    font: 600 12px/16px var(--font-sans);
    color: var(--text-2);
  }
  .day::first-letter {
    text-transform: uppercase;
  }
  /* Only the side and bottom borders: the top rule and its hover colour come from .hover-row. */
  .entry {
    width: calc(100% + 16px);
    padding-block: 0;
    border-right: 0;
    border-bottom: 0;
    border-left: 0;
    text-align: left;
    cursor: pointer;
  }
  .entry:not(:hover, [aria-expanded='true']) {
    background: transparent;
  }
  .entry:focus-visible {
    outline-offset: -2px;
  }
  .entry.cont::before {
    opacity: 0;
  }
  .chevron {
    display: grid;
    color: var(--text-3);
    transition: transform var(--dur-1) var(--ease), color var(--dur-1) var(--ease);
  }
  /* The chevron is the row's only control cue, so hover brings it forward. */
  .entry:hover .chevron {
    color: var(--text-1);
  }
  .entry[aria-expanded='true'] .chevron {
    transform: rotate(90deg);
  }
  /* The expanded row and its details read as one panel. */
  .entry[aria-expanded='true'] {
    background: var(--bg-1);
    border-radius: 6px 6px 0 0;
  }
  .clip {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .result {
    color: var(--text-2);
  }
  .st.done,
  .st.restored,
  .st.purged {
    color: var(--text-1);
    font-weight: 550;
  }
  .st.failed,
  .st.pending {
    color: var(--danger);
    font-weight: 550;
  }
  .detail {
    color: var(--text-3);
  }
  .right {
    text-align: right;
  }
  /* An empty filter still works but should not weigh as much as one with entries; hover and pressed keep their colours. */
  .segmented > button.zero:not([aria-pressed='true'], :hover) {
    color: var(--text-3);
  }
  /* Flex items move to the next line whole, so a text dot between them could end a line. Here the dot sits in the gap
     before a part: when that part starts a line, the dot falls left of the edge and the overflow hides it.
     In Geist, 1ch (0.663em) is within half a pixel of " · " (0.701em), the separator it replaces.
     The `/ ''` alternative text keeps the dot out of the accessibility tree, where the hidden separator stands. */
  .page-head .sub {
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
  /* Beside the title, the filter left the summary a word per line and then ran past the edge. Always below rather than
     wrapping when needed: an empty or loading summary would bring it back up, under the pointer that just used it.
     Up to 860px because the content is under 600px wide on both sides of the sidebar's 720px collapse. */
  @media (max-width: 860px) {
    .page-head {
      flex-direction: column;
      gap: 12px;
    }
  }
  /* On the list's tracks so values line up with the columns above. No column-gap here: the subgrid inherits the
     list's, and its own would move its lines off the parent's. */
  dl {
    display: grid;
    grid-template-columns: subgrid;
    row-gap: 2px;
    margin: 0 -8px;
    padding: 4px 8px 10px;
    background: var(--bg-1);
    border-radius: 0 0 6px 6px;
    font-size: 12px;
    line-height: 16px;
  }
  /* Values start on the action column, or on the item column once that one is dropped. */
  dt {
    grid-column: 1 / 3;
    color: var(--text-3);
  }
  dd {
    grid-column: 3 / -1;
    margin: 0;
    overflow-wrap: anywhere;
    user-select: text;
  }
  .frame {
    container-type: inline-size;
  }
  /* The action and trigger are already in their columns above; only a window narrow enough to drop them needs them here. */
  .narrow-only,
  .narrowest-only {
    display: none;
  }
  /* A narrow list drops the action column and the result's detail, too clipped to read there; both stay in the tooltip and the expanded row. */
  @container (max-width: 720px) {
    .list {
      grid-template-columns: max-content max-content minmax(0, 1.4fr) minmax(0, 1fr) max-content 14px;
    }
    .action,
    .detail {
      display: none;
    }
    .narrow-only {
      display: block;
    }
  }
  /* Narrower than the smallest window leaves at 100% zoom (900px), as with a 1440px window at 200%: the trigger goes too,
     the filter above already sorts by it. Its value moves to the expanded row, whose labels then take their own column:
     in the time column they would widen it. */
  @container (max-width: 610px) {
    .list {
      grid-template-columns: max-content minmax(0, 1.4fr) minmax(0, 1fr) max-content 14px;
    }
    .trigger {
      display: none;
    }
    .narrowest-only {
      display: block;
    }
    /* The item column still cut worktree names to a few letters: the item wraps and the row grows to fit it. */
    .entry {
      height: auto;
      min-height: var(--row);
      padding-block: 4px;
    }
    .label {
      white-space: normal;
      overflow-wrap: anywhere;
    }
    dl {
      grid-template-columns: max-content minmax(0, 1fr);
      column-gap: 16px;
    }
    dt,
    dd {
      grid-column: auto;
    }
  }
</style>

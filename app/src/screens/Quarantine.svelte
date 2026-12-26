<script>
  import { api } from '../lib/api.js';
  import { fail } from '../lib/errors.svelte.js';
  import { absolute, ago, sizeText } from '../lib/format.js';
  import { t } from '../lib/i18n.svelte.js';
  import Size from '../lib/Size.svelte';
  import { RotateCcw, Trash2 } from '@lucide/svelte';
  import { tick } from 'svelte';

  // `undefined` while the request is pending, `null` once it failed (the banner says why).
  let runs = $state();
  // One flag for both actions: they share a backend lock, and a run being restored must not be deleted.
  let busy = $state(null);
  // The run whose deletion waits for its second click, and when it was armed.
  let armed = $state(null);
  let armedAt = 0;
  let freed = $state(null);
  let restored = $state(null);
  let { refresh } = $props();
  function load() {
    runs = undefined;
    api.quarantine().then((r) => (runs = r), () => (runs = null));
  }
  load();

  const left = (ms) => {
    const hours = Math.max(0, Math.round((ms - Date.now()) / 3_600_000));
    return hours >= 24 ? t('time.dLeft', { count: Math.floor(hours / 24) }) : t('time.hLeft', { count: hours });
  };
  const running = (run, action) => busy?.id === run.run_id && busy.action === action;

  async function act(run, action, work) {
    busy = { id: run.run_id, action };
    armed = null;
    freed = null;
    restored = null;
    try {
      await work();
    } catch {
      // Reported by the api layer.
    }
    refresh?.();
    try {
      // Also after a failure: a run deleted or restored in part no longer matches its row.
      runs = await api.quarantine();
    } catch {
      // Reported by the api layer; the previous list stays on screen.
    } finally {
      busy = null;
    }
    // The row that held focus is gone; the h1 rather than the next row's button, so an extra Enter cannot act on another run.
    await tick();
    const heading = document.querySelector('main h1');
    if ((!document.activeElement || document.activeElement === document.body) && heading instanceof HTMLElement) heading.focus();
  }

  // aria-disabled keeps the buttons clickable from the keyboard, so the guard lives here.
  function restore(run) {
    if (busy !== null) return;
    act(run, 'restore', async () => {
      const back = await api.restore(run.run_id);
      // Items whose original place is taken again are skipped: a partial restore must not pass for a full one.
      if (back.skipped > 0) fail(t('quarantine.partial', { count: back.restored, total: back.restored + back.skipped }));
      else restored = back.restored;
    });
  }

  function remove(run, e) {
    if (busy !== null) return;
    // Deleting is the one action here that cannot be undone, so the first click only arms the button.
    if (armed !== run.run_id) {
      armed = run.run_id;
      armedAt = Date.now();
      freed = null;
      // The note that appears can stick over the focused button (WCAG 2.4.11); main's bottom scroll-padding keeps
      // the scroll clear of it. Keyboard only (detail 0): under the mouse, the button must not move between two clicks.
      if (e?.detail === 0) {
        const button = e.currentTarget;
        tick().then(() => button.scrollIntoView({ block: 'nearest' }));
      }
      return;
    }
    // The second half of a double-click is not a confirmation.
    if (Date.now() - armedAt < 500) return;
    act(run, 'delete', async () => {
      freed = (await api.purgeRun(run.run_id)).freed_bytes;
    });
  }
</script>

<header class="page-head">
  <div>
    <h1 tabindex="-1">{t('nav.quarantine')}</h1>
    <p class="sub">{t('quarantine.intro')}</p>
  </div>
  {#if runs?.length}
    <div class="stat">
      <div class="col-head">{t('quarantine.onDisk')}</div>
      <div class="stat-value"><Size bytes={runs.reduce((n, r) => n + r.bytes, 0)} /></div>
    </div>
  {/if}
</header>

<!-- One grid for all rows, so the action column can size itself to the translated button. -->
<div class="table">
  <div class="row col-head"><span class="moved">{t('quarantine.moved')}</span><span>{t('quarantine.contents')} · {t('quarantine.items')}</span><span class="right">{t('quarantine.size')}</span><span class="exp">{t('quarantine.expires')}</span><span></span></div>
  {#if runs}
    {#each runs as run, i (run.run_id)}
      <div class="row run">
        <span class="moved muted" title={absolute(run.created_ms)}>{ago(run.created_ms)}</span>
        <span class="contents">
          <!-- Names the run for its buttons, whose labels are the same on every row. The id comes from the position: a run id is not guaranteed to be a valid one. -->
          <span class="clip" id="run-{i}" title={run.labels.join('\n')}>{run.labels.join(', ')}</span>
          <!-- A narrow window drops the Moved and Expires columns; their values move here, the deadline first so the age is what gets clipped. -->
          <span class="meta clip">{t('quarantine.itemCount', { count: run.items })}<span class="narrow">{' · '}<span class={{ soon: run.expires_ms - Date.now() < 86_400_000 }} title={absolute(run.expires_ms)}>{left(run.expires_ms)}</span>{` · ${ago(run.created_ms)}`}</span></span>
        </span>
        <span class="right"><Size bytes={run.bytes} /></span>
        <span class={['exp muted', { soon: run.expires_ms - Date.now() < 86_400_000 }]} title={absolute(run.expires_ms)}>{left(run.expires_ms)}</span>
        <!-- Labels stay put while busy or armed: a longer one would resize the column under the pointer. -->
        <span class="actions">
          <button class="btn" aria-disabled={busy !== null} aria-busy={running(run, 'restore')} aria-describedby="run-{i}" onclick={() => restore(run)}><RotateCcw size={14} strokeWidth={1.75} aria-hidden="true" />{t('quarantine.restore')}</button>
          <button class={['btn quiet danger', { armed: armed === run.run_id }]} aria-disabled={busy !== null} aria-busy={running(run, 'delete')} aria-describedby="run-{i}" onclick={(e) => remove(run, e)} onblur={() => armed === run.run_id && (armed = null)} onkeydown={(e) => {
            if (e.key === 'Escape') armed = null;
            // A held Enter repeats clicks past the 500 ms guard, which would confirm without a second gesture.
            else if (e.key === 'Enter' && e.repeat) e.preventDefault();
          }}>
            <Trash2 size={14} strokeWidth={1.75} aria-hidden="true" />
            <span class="swap">
              <span class={{ off: armed === run.run_id }}>{t('quarantine.delete')}</span>
              <span class={{ off: armed !== run.run_id }}>{t('quarantine.confirmDelete')}</span>
            </span>
          </button>
        </span>
      </div>
    {:else}
      <p class="muted empty">{t('quarantine.empty')}</p>
    {/each}
  {:else if runs === undefined}
    <p class="muted empty pending">{t('common.loading')}</p>
  {:else}
    <p class="muted empty">{t('common.loadFailed')} <button class="btn quiet" onclick={load}>{t('common.retry')}</button></p>
  {/if}
</div>

<!-- Below the table, so the table starts where it does on the other screens; the reserved line keeps the rows still when the button arms. -->
<p class={['note', { live: armed !== null }]} role="status">
  {#if armed !== null}
    <span class="warn">{t('quarantine.confirmHint')}</span>
  {:else if freed !== null}
    {t('quarantine.deleted', { size: sizeText(freed) })}
  {:else if restored !== null}
    {t('quarantine.restored', { count: restored })}
  {/if}
</p>

<style>
  /* The value shares the h1's metrics, so drawn first it sits on the title line and the label on the subtitle's first line.
     Only the visual order flips: the DOM keeps label then value for screen readers. */
  .stat {
    flex: none;
    align-self: flex-start;
    display: flex;
    flex-direction: column-reverse;
    text-align: right;
  }
  /* Same box as .sub's first line (2px gap, 20px line), so the label's baseline lands within a pixel of it. */
  .stat .col-head {
    margin-top: 2px;
    line-height: 20px;
  }
  .stat-value {
    font: 600 20px/28px var(--font-sans);
    font-variant-numeric: proportional-nums;
  }
  .note {
    min-height: 20px;
    margin-top: 12px;
  }
  .warn {
    color: var(--danger);
  }
  .actions {
    display: flex;
    gap: 8px;
  }
  .table {
    display: grid;
    grid-template-columns: max-content minmax(0, 1fr) max-content max-content max-content;
    column-gap: 16px;
  }
  .row {
    display: grid;
    grid-template-columns: subgrid;
    grid-column: 1 / -1;
    align-items: center;
    height: var(--row);
    white-space: nowrap;
  }
  /* No hover: a subgrid row cannot take the negative margins of .hover-row. */
  .run {
    height: var(--row-lg);
    border-top: 1px solid var(--border-1);
  }
  /* Keyboard focus only: a mouse click would grow the row and move the Delete button between its two clicks. */
  .run:has(:focus-visible) {
    height: auto;
    min-height: var(--row-lg);
    padding-block: 4px;
  }
  .run:has(:focus-visible) .clip {
    white-space: normal;
  }
  .contents {
    display: grid;
    min-width: 0;
  }
  .meta {
    font-size: 12px;
    line-height: 16px;
    color: var(--text-2);
  }
  .narrow {
    display: none;
  }
  .soon {
    color: var(--review);
    font-weight: 550;
  }
  .clip {
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .right {
    text-align: right;
  }
  /* A grid item does not shrink below its text, so a long translated header would run into the next one. */
  .col-head > span {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .empty {
    grid-column: 1 / -1;
  }
  /* Leaves the contents column room for long translations; the age and expiry move under the labels. */
  @media (max-width: 960px) {
    .table {
      grid-template-columns: minmax(0, 1fr) max-content max-content;
    }
    .moved,
    .exp {
      display: none;
    }
    .narrow {
      display: inline;
    }
  }
  /* Only while the buttons still share the row with the labels: from 860px down they have a line of their own.
     The trash icon stays: with the label quiet at rest, it is the only sign the button deletes. */
  @media (min-width: 861px) and (max-width: 960px) {
    .actions .btn:not(.danger) :global(svg) {
      display: none;
    }
  }
  /* Restore and the longer delete label take about 300px, which left the labels some 60px: the buttons move to a line
     of their own. Up to 860px because the content is under 600px wide on both sides of the sidebar's 720px collapse. */
  @media (max-width: 860px) {
    .table {
      grid-template-columns: minmax(0, 1fr) max-content;
    }
    .actions {
      grid-column: 1 / -1;
    }
    .run,
    .run:has(:focus-visible) {
      height: auto;
      min-height: var(--row-lg);
      padding-block: 6px;
      row-gap: 4px;
    }
    /* The empty header over the buttons, which no longer have a column. */
    .col-head > span:last-child {
      display: none;
    }
    /* Taller rows push the warning below a short window, and the red button alone does not say "cannot be undone".
       It sticks over main's 32px bottom padding: one line (33px) stays within it, but the hint takes two lines in
       most languages at 550px (53px), covering some 21px of the rows above, a row of buttons included. Three lines
       (73px) would need a column under about 300px, narrower than the 900px minimum window leaves at 200% zoom.
       The full-width rule, as on the Candidates footer, shows that it lies over the list. The margins keep its text
       and the scroll height where they were (the rule takes a pixel of the top one), so nothing moves between the
       two clicks. Clicks pass through to a button half hidden under it. */
    .note.live {
      position: sticky;
      bottom: -32px;
      margin: 5px -32px -6px;
      padding: 6px 32px;
      background: var(--bg-0);
      border-top: 1px solid var(--border-1);
      pointer-events: none;
    }
  }
</style>

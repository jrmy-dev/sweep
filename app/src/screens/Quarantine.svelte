<script>
  import { api } from '../lib/api.js';
  import { fail } from '../lib/errors.svelte.js';
  import { absolute, ago, sizeText } from '../lib/format.js';
  import { t } from '../lib/i18n.svelte.js';
  import Size from '../lib/Size.svelte';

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
  api.quarantine().then((r) => (runs = r), () => (runs = null));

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
  }

  const restore = (run) =>
    act(run, 'restore', async () => {
      const back = await api.restore(run.run_id);
      // Items whose original place is taken again are skipped: a partial restore must not pass for a full one.
      if (back.skipped > 0) fail(t('quarantine.partial', { count: back.restored, total: back.restored + back.skipped }));
      else restored = back.restored;
    });

  function remove(run) {
    // Deleting is the one action here that cannot be undone, so the first click only arms the button.
    if (armed !== run.run_id) {
      armed = run.run_id;
      armedAt = Date.now();
      freed = null;
      return;
    }
    // The second half of a double-click is not a confirmation.
    if (Date.now() - armedAt < 500) return;
    act(run, 'delete', async () => {
      freed = (await api.purgeRun(run.run_id)).freed_bytes;
    });
  }
</script>

<header>
  <h1>{t('nav.quarantine')}</h1>
  <p class="muted">{t('quarantine.intro')}</p>
</header>

<p class="note" role="status">
  {#if armed !== null}
    <span class="warn">{t('quarantine.confirmHint')}</span>
  {:else if freed !== null}
    {t('quarantine.deleted', { size: sizeText(freed) })}
  {:else if restored !== null}
    {t('quarantine.restored', { count: restored })}
  {/if}
</p>

<!-- One grid for all rows, so the action column can size itself to the translated button. -->
<div class="table">
  <div class="row col-head"><span>{t('quarantine.moved')}</span><span>{t('quarantine.contents')}</span><span>{t('quarantine.items')}</span><span class="right">{t('quarantine.size')}</span><span>{t('quarantine.expires')}</span><span></span></div>
  {#if runs}
    {#each runs as run (run.run_id)}
      <div class="row run">
        <span title={absolute(run.created_ms)}>{ago(run.created_ms)}</span>
        <span class="clip" title={run.labels.join('\n')}>{run.labels.join(', ')}</span>
        <span class="muted">{t('quarantine.itemCount', { count: run.items })}</span>
        <span class="right"><Size bytes={run.bytes} /></span>
        <span class="muted" title={absolute(run.expires_ms)}>{left(run.expires_ms)}</span>
        <!-- Labels stay put while busy or armed: a longer one would resize the column under the pointer. -->
        <span class="actions">
          <button class="btn" disabled={busy !== null} aria-busy={running(run, 'restore')} onclick={() => restore(run)}>{t('quarantine.restore')}</button>
          <button class="btn danger swap" class:armed={armed === run.run_id} disabled={busy !== null} aria-busy={running(run, 'delete')} onclick={() => remove(run)} onblur={() => armed === run.run_id && (armed = null)} onkeydown={(e) => e.key === 'Escape' && (armed = null)}>
            <span class:off={armed === run.run_id}>{t('quarantine.delete')}</span>
            <span class:off={armed !== run.run_id}>{t('quarantine.confirmDelete')}</span>
          </button>
        </span>
      </div>
    {:else}
      <p class="muted empty">{t('quarantine.empty')}</p>
    {/each}
  {:else if runs === undefined}
    <p class="muted empty pending">{t('common.loading')}</p>
  {/if}
</div>

<style>
  header {
    max-width: 640px;
  }
  .note {
    min-height: 20px;
    margin: 4px 0 8px;
  }
  .warn,
  .armed {
    color: var(--danger);
  }
  .armed {
    border-color: var(--danger);
    background: color-mix(in srgb, var(--danger) 8%, var(--bg-0));
  }
  .actions {
    display: flex;
    gap: 8px;
  }
  /* Both labels sit in one cell, so the button is as wide as the longer one from the start. */
  .swap {
    display: inline-grid;
    align-items: center;
  }
  .swap span {
    grid-area: 1 / 1;
  }
  .off {
    visibility: hidden;
  }
  h1 {
    font: 600 20px/28px var(--font-sans);
    letter-spacing: -0.02em;
    margin-bottom: 4px;
  }
  header p {
    text-wrap: pretty;
  }
  .table {
    display: grid;
    grid-template-columns: max-content minmax(0, 1fr) max-content max-content max-content max-content;
    column-gap: 20px;
  }
  .row {
    display: grid;
    grid-template-columns: subgrid;
    grid-column: 1 / -1;
    align-items: center;
    height: var(--row);
    white-space: nowrap;
  }
  .run {
    height: 40px;
    border-top: 1px solid var(--border-1);
  }
  /* The spinner replaces the label in place, so the column keeps its width. */
  .btn[aria-busy='true'] {
    position: relative;
    color: transparent;
    opacity: 1;
  }
  .btn[aria-busy='true']::after {
    content: '';
    position: absolute;
    inset: 0;
    width: 12px;
    height: 12px;
    margin: auto;
    border: 1.5px solid var(--text-2);
    border-top-color: transparent;
    border-radius: 50%;
    animation: spin 700ms linear infinite;
  }
  @keyframes spin {
    to {
      transform: rotate(1turn);
    }
  }
  .clip {
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .right {
    text-align: right;
  }
  .empty {
    grid-column: 1 / -1;
  }
</style>

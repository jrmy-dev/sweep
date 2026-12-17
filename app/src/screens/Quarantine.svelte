<script>
  import { api } from '../lib/api.js';
  import { fail } from '../lib/errors.svelte.js';
  import { absolute, ago } from '../lib/format.js';
  import { t } from '../lib/i18n.svelte.js';
  import Size from '../lib/Size.svelte';

  // `undefined` while the request is pending, `null` once it failed (the banner says why).
  let runs = $state();
  let restoring = $state(null);
  api.quarantine().then((r) => (runs = r), () => (runs = null));

  const left = (ms) => {
    const hours = Math.max(0, Math.round((ms - Date.now()) / 3_600_000));
    return hours >= 24 ? t('time.dLeft', { count: Math.floor(hours / 24) }) : t('time.hLeft', { count: hours });
  };

  async function restore(run) {
    restoring = run.run_id;
    try {
      const { restored, skipped } = await api.restore(run.run_id);
      // Items whose original place is taken again are skipped: a partial restore must not pass for a full one.
      if (skipped > 0) fail(t('quarantine.partial', { count: restored, total: restored + skipped }));
      runs = await api.quarantine();
    } catch {
      // Reported by the api layer; the run stays listed.
    } finally {
      restoring = null;
    }
  }
</script>

<header>
  <h1>{t('nav.quarantine')}</h1>
  <p class="muted">{t('quarantine.intro')}</p>
</header>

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
        <!-- The label stays put while busy: a longer one would resize the column under the pointer. -->
        <button class="btn" disabled={restoring !== null} aria-busy={restoring === run.run_id} onclick={() => restore(run)}>{t('quarantine.restore')}</button>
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
    margin-bottom: 16px;
    max-width: 640px;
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

<script>
  import { api } from '../lib/api.js';
  import { absolute, ago } from '../lib/format.js';
  import { t, tr } from '../lib/i18n.svelte.js';
  import Size from '../lib/Size.svelte';
  import { ChevronRight } from '@lucide/svelte';

  // `undefined` while the request is pending, `null` once it failed (the banner says why).
  let entries = $state();
  let trigger = $state('all');
  let open = $state(null);
  // The position is the only unique handle: one run writes several entries within the same millisecond.
  api.history().then((h) => (entries = h.map((e, id) => ({ ...e, id }))), () => (entries = null));

  const shown = $derived((entries ?? []).filter((e) => trigger === 'all' || e.trigger === trigger));
</script>

<header>
  <h1>{t('nav.history')}</h1>
  <div class="filters" role="group" aria-label={t('history.filter')}>
    {#each ['all', 'daemon', 'manual', 'session'] as name (name)}
      <button class="btn quiet" class:on={trigger === name} aria-pressed={trigger === name} onclick={() => (trigger = name)}>{tr('trigger', name)}</button>
    {/each}
  </div>
</header>

<div class="row col-head">
  <span>{t('history.when')}</span><span>{t('history.trigger')}</span><span class="action">{t('history.action')}</span><span>{t('history.item')}</span><span>{t('history.result')}</span><span class="right">{t('history.size')}</span><span></span>
</div>
{#if entries}
  {#each shown as e (e.id)}
    <button class="row entry" aria-expanded={open === e.id} onclick={() => (open = open === e.id ? null : e.id)}>
      <span class="muted" title={absolute(e.at_ms)}>{ago(e.at_ms)}</span>
      <span class="muted clip">{tr('trigger', e.trigger)}</span>
      <span class="action clip">{tr('action', e.action)}</span>
      <span class="clip">{e.label}</span>
      <span class="result clip {e.status}">{tr('status', e.status)}{e.detail ? ` · ${e.detail}` : ''}</span>
      <span class="right">{#if e.bytes > 0}<Size bytes={e.bytes} />{:else}<span class="muted">–</span>{/if}</span>
      <!-- Says the row opens: nothing else on it looks like a control. -->
      <span class="chevron"><ChevronRight size={14} strokeWidth={1.75} /></span>
    </button>
    {#if open === e.id}
      <dl>
        <dt>{t('history.when')}</dt><dd>{absolute(e.at_ms)}</dd>
        <dt>{t('history.action')}</dt><dd>{tr('action', e.action)}</dd>
        <dt>{t('history.path')}</dt><dd class="mono">{e.path}</dd>
        {#if e.detail}<dt>{t('history.result')}</dt><dd>{e.detail}</dd>{/if}
        {#if e.note}<dt>{t('history.note')}</dt><dd class="mono">{e.note}</dd>{/if}
      </dl>
    {/if}
  {:else}
    <p class="muted empty">{t('history.empty')}</p>
  {/each}
{:else if entries === undefined}
  <p class="muted empty pending">{t('common.loading')}</p>
{/if}

<style>
  header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 16px;
    margin-bottom: 12px;
  }
  h1 {
    font: 600 20px/28px var(--font-sans);
    letter-spacing: -0.02em;
  }
  .filters {
    display: flex;
    gap: 2px;
  }
  .filters .on {
    background: var(--bg-2);
    color: var(--text-1);
  }
  .row {
    display: grid;
    grid-template-columns: 88px 96px 144px minmax(140px, 1fr) minmax(0, 1fr) 84px 14px;
    align-items: center;
    gap: 12px;
    width: 100%;
    height: var(--row);
  }
  .entry {
    padding: 0;
    border: 0;
    border-top: 1px solid var(--border-1);
    background: transparent;
    text-align: left;
    cursor: pointer;
    transition: background 120ms var(--ease);
  }
  .chevron {
    display: grid;
    color: var(--text-3);
    transition: transform 120ms var(--ease);
  }
  .entry[aria-expanded='true'] .chevron {
    transform: rotate(90deg);
  }
  .entry:hover,
  .entry[aria-expanded='true'] {
    background: var(--bg-1);
    /* Extends the highlight past the text without moving the columns. */
    box-shadow: -8px 0 var(--bg-1), 8px 0 var(--bg-1);
  }
  .clip {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .result {
    color: var(--text-2);
  }
  .result.done,
  .result.restored,
  .result.purged {
    color: var(--text-1);
  }
  .result.failed,
  .result.pending {
    color: var(--danger);
  }
  .right {
    text-align: right;
  }
  dl {
    display: grid;
    grid-template-columns: 88px minmax(0, 1fr);
    gap: 2px 12px;
    margin: 0;
    padding: 6px 0 10px;
    font-size: 12px;
    line-height: 16px;
  }
  dt {
    color: var(--text-3);
  }
  dd {
    margin: 0;
    overflow-wrap: anywhere;
    user-select: text;
  }
  /* A narrow window drops the action column; it stays in the expanded row. */
  @media (max-width: 960px) {
    .row {
      grid-template-columns: 88px 96px minmax(140px, 1fr) minmax(0, 1fr) 84px 14px;
    }
    .action {
      display: none;
    }
  }
</style>

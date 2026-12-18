<script>
  import { api } from '../lib/api.js';
  import { sizeText } from '../lib/format.js';
  import { msg, t } from '../lib/i18n.svelte.js';
  import Size from '../lib/Size.svelte';

  // `undefined` while the request is pending, `null` once it failed (the banner says why).
  let rows = $state();
  api.leftovers().then((r) => (rows = r), () => (rows = null));

  const total = $derived((rows ?? []).reduce((n, r) => n + r.memory_bytes, 0));
  const age = (secs) => (secs >= 86_400 ? t('time.d', { n: Math.floor(secs / 86_400) }) : t('time.h', { n: Math.floor(secs / 3600) }));
</script>

<header>
  <h1>{t('nav.processes')}</h1>
  <p class="muted">{t('processes.intro', { size: rows ? sizeText(total) : '–' })}</p>
</header>

<div class="head row col-head"><span>{t('processes.process')}</span><span>{t('processes.command')}</span><span>{t('processes.why')}</span><span class="right">{t('processes.up')}</span><span class="right">{t('processes.memory')}</span></div>
{#if rows}
  {#each rows as p (p.pid)}
    <div class="row">
      <span><strong>{p.name}</strong> <span class="mono muted">{p.pid}</span></span>
      <span class="mono muted clip" title={p.command}>{p.command}</span>
      <span class="muted clip" title={msg(p.reason_text, p.reason)}>{msg(p.reason_text, p.reason)}</span>
      <span class="right muted">{age(p.age_secs)}</span>
      <span class="right"><Size bytes={p.memory_bytes} /></span>
    </div>
  {:else}
    <p class="muted empty">{t('processes.empty')}</p>
  {/each}
{:else if rows === undefined}
  <p class="muted empty pending">{t('common.loading')}</p>
{/if}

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
  strong {
    font-weight: 550;
  }
  .row {
    display: grid;
    grid-template-columns: 130px minmax(0, 1.4fr) minmax(0, 1fr) 48px 84px;
    align-items: center;
    gap: 12px;
    height: var(--row);
    border-top: 1px solid var(--border-1);
  }
  .head {
    border-top: 0;
  }
  .clip {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .right {
    text-align: right;
    white-space: nowrap;
  }
</style>

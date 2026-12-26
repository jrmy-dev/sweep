<script>
  import { api } from '../lib/api.js';
  import { sizeText } from '../lib/format.js';
  import { enLang, msg, t } from '../lib/i18n.svelte.js';
  import Code, { plain } from '../lib/Code.svelte';
  import Size from '../lib/Size.svelte';

  // `undefined` while the request is pending, `null` once it failed (the banner says why).
  let rows = $state();
  function load() {
    rows = undefined;
    api.leftovers().then((r) => (rows = r), () => (rows = null));
  }
  load();

  const total = $derived((rows ?? []).reduce((n, r) => n + r.memory_bytes, 0));
  // Minutes under an hour: processes are listed from 10 minutes old, which hours would show as "0 h".
  const age = (secs) =>
    secs >= 86_400 ? t('time.d', { n: Math.floor(secs / 86_400) }) : secs >= 3600 ? t('time.h', { n: Math.floor(secs / 3600) }) : t('time.min', { n: Math.floor(secs / 60) });
</script>

<header class="page-head">
  <div>
    <h1>{t('nav.processes')}</h1>
    <p class="sub">{t('processes.intro', { size: rows ? sizeText(total) : '–' })}</p>
  </div>
</header>

<!-- The container a narrow window's column rules measure. -->
<div class="table">
<div class="head row col-head"><span>{t('processes.process')}</span><span>{t('processes.command')}</span><span>{t('processes.why')}</span><span class="right up">{t('processes.up')}</span><span class="right">{t('processes.memory')}</span></div>
{#if rows}
  {#each rows as p (p.pid)}
    <div class="row">
      <span class="proc"><strong class="clip" title={p.name}>{p.name}</strong><span class="pid"><span class="mono">{p.pid}</span><span class="narrow">{` · ${age(p.age_secs)}`}</span></span></span>
      <span class="mono muted cmd" title={p.command}>{p.command}</span>
      <span class="reason muted" lang={enLang(p.reason_text)} title={plain(msg(p.reason_text, p.reason))}><Code text={msg(p.reason_text, p.reason)} /></span>
      <span class="right muted up">{age(p.age_secs)}</span>
      <span class="right"><Size bytes={p.memory_bytes} /></span>
    </div>
  {:else}
    <p class="muted empty">{t('processes.empty')}</p>
  {/each}
{:else if rows === undefined}
  <p class="muted empty pending">{t('common.loading')}</p>
{:else}
  <p class="muted empty">{t('common.loadFailed')} <button class="btn quiet" onclick={load}>{t('common.retry')}</button></p>
{/if}
</div>

<style>
  strong {
    font-weight: 550;
  }
  /* Not interactive, so no hover; the taller row leaves room for a two-line reason.
     Names are short executables, so the command gets the most room: it is what tells two `node` apart.
     The reason keeps a floor because it wraps to two lines, while a cut command still has its tooltip. */
  .row {
    display: grid;
    grid-template-columns: 96px minmax(0, 1.3fr) minmax(180px, 1fr) 56px 84px;
    align-items: center;
    gap: 12px;
    min-height: var(--row-lg);
    padding: 4px 0;
    border-top: 1px solid var(--border-1);
  }
  .head {
    min-height: 24px;
    padding: 0;
    border-top: 0;
  }
  /* A grid item does not shrink below its text, so a long translated header would run into the next one. */
  .head > span {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .proc {
    display: grid;
    min-width: 0;
  }
  .pid {
    font-size: 11px;
    line-height: 16px;
    color: var(--text-3);
  }
  /* The global .mono size would make the PID larger than the age beside it. */
  .pid .mono {
    font-size: inherit;
    line-height: inherit;
  }
  /* The reason says why a process is suspect: two full lines rather than a silent cut. */
  .reason {
    display: -webkit-box;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    overflow: hidden;
    font-size: 12px;
    line-height: 16px;
    text-wrap: pretty;
  }
  /* Two lines fit the row: a cut command would otherwise be readable only through a mouse tooltip. */
  .cmd {
    display: -webkit-box;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    overflow: hidden;
    /* Not overflow-wrap: it prefers a hyphen, which splits "worker-/service.cjs" as if it were two words. */
    word-break: break-all;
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
  .table {
    container-type: inline-size;
  }
  .narrow {
    display: none;
  }
  /* Narrow windows, a 1440px one at 200% zoom included: the age gives up its column to the command, which tells
     processes apart, and moves under the PID. */
  @container (max-width: 720px) {
    .row {
      grid-template-columns: 96px minmax(0, 1.3fr) minmax(180px, 1fr) 84px;
    }
    .up {
      display: none;
    }
    .narrow {
      display: inline;
    }
  }
  /* The reason's floor leaves the command the rest of 96 + 180 + 84 + 3 × 12 = 396px: below a 600px container, under
     about 28 mono characters, it broke inside a file name ("worker-service.c / js"). It takes a full-width line under
     the row there, where its two lines break at the edge; this covers an 820px window with the full sidebar and a 700px one with the icon bar. */
  @container (max-width: 600px) {
    /* Centred, a one-line reason floated between the name and the PID while a two-line one started at the name:
       every column now starts on the name's 20px line, the 16px reason sitting 2px down to share its middle. */
    .row {
      grid-template-columns: 96px minmax(0, 1fr) 84px;
      row-gap: 2px;
    }
    .row:not(.head) {
      align-items: start;
    }
    .reason {
      padding-top: 2px;
    }
    .cmd {
      grid-column: 1 / -1;
      grid-row: 2;
    }
    .head > :nth-child(2) {
      display: none;
    }
  }
</style>

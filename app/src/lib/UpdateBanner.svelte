<script>
  import { Download, RotateCw } from '@lucide/svelte';
  import { locale, t } from './i18n.svelte.js';
  import { os } from './platform.js';
  import { updates } from './updates.svelte.js';

  const offer = $derived(updates.phase === 'idle' && updates.view?.available && !updates.dismissed ? updates.view : null);
  // A share only once the shell knows the size; until then the bar runs without a value.
  const percent = $derived.by(() => {
    const p = updates.progress;
    if (!p?.total) return null;
    return Math.min(100, Math.max(0, Math.round((p.downloaded / p.total) * 100)));
  });
  const percentText = $derived(percent === null ? '' : new Intl.NumberFormat(locale(), { style: 'percent' }).format(percent / 100));

  // Install took its own button away; once Restart replaces it, focus that rather than leave it on the page body.
  let restartBtn = $state();
  $effect(() => {
    if (restartBtn && document.activeElement === document.body) restartBtn.focus();
  });
</script>

{#if updates.phase === 'downloading'}
  <div class="update">
    <Download size={14} strokeWidth={1.75} aria-hidden="true" />
    <span class="text">{t('update.downloading', { version: updates.installing })}{#if os === 'windows'}{' '}<span class="muted">{t('update.windowsCloses')}</span>{/if}</span>
    <span class={['track', { indeterminate: percent === null }]} role="progressbar" aria-label={t('update.downloading', { version: updates.installing })} aria-valuemin="0" aria-valuemax="100" aria-valuenow={percent ?? undefined}><span class="fill" style:width={percent === null ? null : `${percent}%`}></span></span>
    {#if percentText}<span class="pct" aria-hidden="true">{percentText}</span>{/if}
  </div>
{:else if updates.phase === 'ready'}
  <div class="update">
    <RotateCw size={14} strokeWidth={1.75} aria-hidden="true" />
    <span class="text" role="status">{t('update.ready', { version: updates.installing })}</span>
    <button class="btn primary" bind:this={restartBtn} onclick={() => updates.restart()}>{t('update.restart')}</button>
  </div>
{:else if offer}
  <div class="update">
    <Download size={14} strokeWidth={1.75} aria-hidden="true" />
    <span class="text" role="status">{t('update.available', { version: offer.available.version, current: offer.current })}{#if os === 'windows'}{' '}<span class="muted">{t('update.windowsCloses')}</span>{/if}</span>
    <button class="btn primary" onclick={() => updates.install()}>{t('update.install')}</button>
    <button class="btn quiet" onclick={() => updates.dismiss()}>{t('update.later')}</button>
  </div>
{/if}

<style>
  /* The alert's bar in the accent's colours: it sits right under it and must read as news, not as a failure. */
  .update {
    display: flex;
    align-items: flex-start;
    gap: 8px;
    padding: 6px 22px 6px 32px;
    background: var(--tint-accent);
    border-bottom: 1px solid color-mix(in srgb, var(--accent) 30%, var(--border-1));
  }
  .update > :global(svg) {
    flex: none;
    margin-top: 7px;
    color: var(--accent);
  }
  .text {
    flex: 1;
    min-width: 0;
    padding: 4px 0;
    overflow-wrap: anywhere;
  }
  .track {
    position: relative;
    flex: none;
    align-self: center;
    width: 120px;
    height: 4px;
    border-radius: 2px;
    background: var(--bg-2);
    overflow: hidden;
  }
  .fill {
    position: absolute;
    inset: 0 auto 0 0;
    border-radius: 2px;
    background: var(--accent);
    transition: width var(--dur-2) var(--ease);
  }
  .indeterminate .fill {
    width: 30%;
    animation: slide 1.4s var(--ease) infinite;
  }
  @keyframes slide {
    from {
      transform: translateX(-100%);
    }
    to {
      transform: translateX(340%);
    }
  }
  /* The global reduced-motion rule only stops transitions, so the sliding bar is frozen here. */
  @media (prefers-reduced-motion: reduce) {
    .indeterminate .fill {
      animation: none;
      width: 100%;
      opacity: 0.5;
    }
  }
  /* Same width for every value, so the bar does not move as the share grows. */
  .pct {
    flex: none;
    align-self: center;
    min-width: 5ch;
    text-align: right;
    color: var(--text-2);
  }
  /* Contrast themes drop background colours, which draw the fill. */
  @media (forced-colors: active) {
    .fill {
      forced-color-adjust: none;
      background: Highlight;
    }
  }
</style>

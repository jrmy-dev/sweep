<script>
  import { MediaQuery } from 'svelte/reactivity';
  import { LayoutDashboard, ListChecks, History as HistoryIcon, Archive, Cpu, Settings as SettingsIcon, TriangleAlert, X } from '@lucide/svelte';
  import Overview from './screens/Overview.svelte';
  import Candidates from './screens/Candidates.svelte';
  import History from './screens/History.svelte';
  import Quarantine from './screens/Quarantine.svelte';
  import Processes from './screens/Processes.svelte';
  import Settings from './screens/Settings.svelte';
  import { api } from './lib/api.js';
  import { dismiss, fail, failure, failureLang } from './lib/errors.svelte.js';
  import { sizeText } from './lib/format.js';
  import { t } from './lib/i18n.svelte.js';
  import { reportLoading, running } from './lib/run.svelte.js';
  import { settingsDirty } from './lib/settings.svelte.js';
  import UpdateBanner from './lib/UpdateBanner.svelte';
  import { updates } from './lib/updates.svelte.js';

  // Each screen takes only the props it uses; `active.view` is handed all of them.
  /** @type {{ id: string, name: string, icon: import('svelte').Component<any>, view: import('svelte').Component<any> }[]} */
  const screens = [
    { id: 'overview', name: 'nav.overview', icon: LayoutDashboard, view: Overview },
    { id: 'candidates', name: 'nav.candidates', icon: ListChecks, view: Candidates },
    { id: 'history', name: 'nav.history', icon: HistoryIcon, view: History },
    { id: 'quarantine', name: 'nav.quarantine', icon: Archive, view: Quarantine },
    { id: 'processes', name: 'nav.processes', icon: Cpu, view: Processes },
    { id: 'settings', name: 'nav.settings', icon: SettingsIcon, view: Settings },
  ];

  let current = $state('overview');
  let status = $state(null);
  const active = $derived(screens.find((s) => s.id === current));

  // Polled so the sidebar reflects a clean or a background pass without reopening the window.
  let lastBackgroundError = null;
  // The banner keeps plain text, so the English error inside this translated sentence is remembered
  // here to be marked as English when shown (WCAG 3.1.2).
  let backgroundFailure = $state(null);
  function refreshStatus() {
    api.status().then(
      (s) => {
        status = s;
        if (s.background_error && s.background_error !== lastBackgroundError) {
          const text = t('common.backgroundFailed', { message: s.background_error });
          fail(text);
          backgroundFailure = { text, message: s.background_error };
        } else if (!s.background_error && backgroundFailure && failure() === backgroundFailure.text) {
          // A later pass succeeded, so the banner would report a problem that is gone; any other failure stays.
          dismiss();
        }
        lastBackgroundError = s.background_error;
      },
      () => {},
    );
    // Read from the shell's memory, so polling it costs no request to GitHub.
    updates.load();
  }
  // Outside Windows the shell sends an empty volume: "Free on /" would mean nothing to most people.
  const freeLabel = $derived(status?.volume ? t('nav.freeOn', { volume: status.volume }) : t('nav.free'));
  // Holds the error's place in the sentence, as in History, so each part can carry its own language.
  const SLOT = '\u0000';
  const backgroundParts = $derived.by(() => {
    if (!backgroundFailure || failure() !== backgroundFailure.text) return null;
    const parts = t('common.backgroundFailed', { message: SLOT }).split(SLOT);
    return parts.length === 2 ? parts : null;
  });
  refreshStatus();
  $effect(() => {
    const timer = setInterval(refreshStatus, 60_000);
    return () => clearInterval(timer);
  });

  // A failure belongs to the screen it happened on, and so does a scroll position: all six share one main.
  // A background pass belongs to no screen, so its failure stays until a later pass succeeds or it is dismissed.
  let mainEl;
  function go(id) {
    if (id !== current) {
      if (!backgroundFailure || failure() !== backgroundFailure.text) dismiss();
      if (mainEl) mainEl.scrollTop = 0;
    }
    current = id;
  }

  // WKWebView on macOS has no userAgentData, so the deprecated platform string is the fallback.
  const mac = /mac/i.test(/** @type {any} */ (navigator).userAgentData?.platform ?? navigator.platform);
  const shortcut = (i) => (mac ? `⌘${i + 1}` : `Ctrl+${i + 1}`);

  function onkeydown(event) {
    if (event.repeat || event.altKey || (mac ? event.ctrlKey : event.metaKey)) return;
    let index;
    if (mac ? event.metaKey : event.ctrlKey) {
      // Never from a text field or a list, which may use the keys; checkboxes and switches have no use for them.
      if (event.shiftKey || event.target.closest?.('input:not([type=checkbox], [type=radio]), textarea, select, [contenteditable]')) return;
      // The key's position, not its character, so AZERTY needs no Shift here.
      const digit = /^(?:Digit|Numpad)(\d)$/.exec(event.code);
      index = digit ? Number(digit[1]) - 1 : -1;
    } else {
      // A single key without a modifier only acts inside the sidebar (WCAG 2.1.4): a digit typed or
      // dictated anywhere else must not switch screens. Shift stays allowed: AZERTY digits need it.
      if (!event.target.closest?.('nav')) return;
      index = Number(event.key) - 1;
    }
    if (index >= 0 && index < screens.length) {
      event.preventDefault();
      go(screens[index].id);
    }
  }

  // 720px is a 1440px window at 200% zoom: from there down the sidebar shrinks to icons so the screens keep their width.
  const narrow = new MediaQuery('max-width: 720px');
</script>

<svelte:window {onkeydown} />

<div class={['shell', { narrow: narrow.current }]}>
  <nav aria-label={t('nav.sections')}>
    <div class="brand">Sweep</div>
    {#each screens as screen, i (screen.id)}
      <button
        class={['item', { on: current === screen.id }]}
        onclick={() => go(screen.id)}
        aria-current={current === screen.id ? 'page' : undefined}
        aria-keyshortcuts={`${mac ? 'Meta' : 'Control'}+${i + 1}`}
        title={narrow.current ? `${t(screen.name)} (${shortcut(i)})` : undefined}
      >
        <screen.icon size={16} strokeWidth={1.5} />
        <!-- Kept for screen readers when collapsed: it stays the button's name. -->
        <span class={['label', { 'sr-only': narrow.current }]}>{t(screen.name)}</span>
        {#if screen.id === 'settings' && settingsDirty()}
          <i class="dirty" aria-hidden="true"></i><span class="sr-only">{t('settings.unsaved')}</span>
        {/if}
        <kbd aria-hidden="true">{shortcut(i)}</kbd>
      </button>
    {/each}
    <div class="foot" title={narrow.current && status ? `${freeLabel} ${sizeText(status.free_bytes)}${status.low_space_alert ? ` · ${t('nav.lowSpace')}` : ''}` : undefined}>
      {#if status}
        <div class={['col-head', { 'sr-only': narrow.current }]}>{freeLabel}</div>
        <div class={['free', { low: status.low_space_alert }]}>{sizeText(status.free_bytes)}</div>
        <!-- Said in words too: the red alone means nothing to a screen reader or to colour-blind eyes. -->
        {#if status.low_space_alert}
          <div class="low-note"><TriangleAlert size={14} strokeWidth={1.75} aria-hidden="true" /><span class={{ 'sr-only': narrow.current }}>{t('nav.lowSpace')}</span></div>
        {/if}
      {/if}
    </div>
  </nav>
  <div class="content">
    <!-- Shown on every screen: a scan or clean started on Candidates keeps running after leaving it.
         A report load that may hide a full scan shows it too, late enough that a cached answer never flashes it. -->
    {#if running() || reportLoading()}<div class={['progress', { delayed: !running() }]} role="progressbar" aria-label={t(running()?.kind === 'clean' ? 'candidates.cleaning' : 'candidates.scanning')}></div>{/if}
    {#if failure()}
      <div class="alert" role="alert">
        <TriangleAlert size={14} strokeWidth={1.75} />
        {#if backgroundParts}
          <span>{backgroundParts[0]}<span lang="en">{backgroundFailure.message}</span>{backgroundParts[1]}</span>
        {:else}
          <span lang={failureLang()}>{failure()}</span>
        {/if}
        <button class="btn quiet" onclick={dismiss} aria-label={t('common.dismiss')} title={t('common.dismiss')}><X size={14} strokeWidth={1.75} /></button>
      </div>
    {/if}
    <UpdateBanner />
    <main bind:this={mainEl}>
      <active.view {go} refresh={refreshStatus} {status} />
    </main>
  </div>
</div>

<style>
  .shell {
    display: grid;
    grid-template-columns: 200px minmax(0, 1fr);
    /* Bounded row: the content column scrolls inside it instead of stretching the shell. */
    grid-template-rows: minmax(0, 1fr);
    height: 100%;
    background: var(--bg-base);
  }
  nav {
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding: 12px 8px;
    /* Zoomed far enough, the free space at the bottom would otherwise fall below the window, out of reach. */
    overflow: hidden auto;
    scrollbar-width: thin;
    scrollbar-color: var(--border-2) transparent;
  }
  /* Puts the wordmark on the page title's line: its centre at 12 + 24 + 11 = 47px matches the h1's
     8px content offset + 1px border + 24px main padding + half its 28px line. */
  .brand {
    padding: 24px 8px 16px;
    font: 600 15px/22px var(--font-sans);
    letter-spacing: -0.01em;
  }
  .item {
    position: relative;
    display: grid;
    /* The last column holds the unsaved-changes dot, when present. */
    grid-template-columns: 16px minmax(0, 1fr) auto;
    align-items: center;
    gap: 8px;
    height: 32px;
    padding: 0 8px;
    border: 0;
    border-radius: var(--r-control);
    background: transparent;
    color: var(--text-2);
    text-align: left;
    cursor: pointer;
    transition: background var(--dur-1) var(--ease);
  }
  .item :global(svg) {
    color: var(--text-3);
  }
  .item:hover {
    background: light-dark(var(--bg-2), var(--bg-1));
    color: var(--text-1);
  }
  .item:not(.on):active {
    background: color-mix(in srgb, var(--text-1) 10%, var(--bg-base));
  }
  .item:hover :global(svg),
  .item.on :global(svg) {
    color: var(--text-1);
  }
  /* light-dark() takes colours only, so the shadow stays in both themes; on dark bg-2 it does not show. */
  .item.on {
    background: light-dark(var(--bg-0), var(--bg-2));
    box-shadow: var(--shadow-1);
    color: var(--text-1);
    font-weight: 550;
  }
  .item.on::before {
    content: '';
    position: absolute;
    left: 0;
    top: 8px;
    width: 3px;
    height: 16px;
    border-radius: 2px;
    background: var(--accent);
  }
  .label {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .dirty {
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: var(--review-fill);
  }
  /* Laid over the row's free end rather than given a column: hidden most of the time, "Ctrl+1" would
     otherwise cut the longest labels (Configurações next to the dot) short. Sans, as mono is wider. */
  kbd {
    position: absolute;
    top: 8px;
    right: 8px;
    font: 500 11px/16px var(--font-sans);
    color: var(--text-3);
    opacity: 0;
    transition: opacity var(--dur-1) var(--ease);
  }
  /* Past the dot's 6px column and its gap. */
  .dirty ~ kbd {
    right: 22px;
  }
  .item:hover kbd,
  .item:focus-visible kbd {
    opacity: 1;
  }
  .foot {
    margin-top: auto;
    padding: 8px;
  }
  /* A display figure, not a column: the body's tabular digits would space it unevenly. */
  .free {
    font: 600 15px/22px var(--font-sans);
    font-variant-numeric: proportional-nums;
  }
  .free.low {
    color: var(--danger);
  }
  .low-note {
    display: flex;
    align-items: center;
    gap: 6px;
    color: var(--danger);
    font-size: 12px;
    line-height: 16px;
  }
  .low-note :global(svg) {
    flex: none;
  }
  /* Icons only. The wordmark keeps its height so the items stay on the same rows. */
  .shell.narrow {
    grid-template-columns: 64px minmax(0, 1fr);
  }
  .narrow .brand {
    visibility: hidden;
    overflow: hidden;
  }
  .narrow .item {
    grid-template-columns: 16px;
    justify-content: center;
    padding: 0;
  }
  .narrow kbd {
    display: none;
  }
  .narrow .dirty {
    position: absolute;
    top: 7px;
    left: calc(50% + 6px);
  }
  .narrow .foot {
    padding: 8px 0;
    text-align: center;
  }
  .narrow .free {
    font-size: 11px;
    line-height: 16px;
  }
  .narrow .low-note {
    justify-content: center;
  }
  .content {
    position: relative;
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
    margin-top: 8px;
    background: var(--bg-0);
    border: solid var(--border-1);
    border-width: 1px 0 0 1px;
    border-top-left-radius: 8px;
    /* Clips the alert and the progress bar to the rounded corner. */
    overflow: hidden;
  }
  .progress {
    position: absolute;
    inset: 0 0 auto 0;
    height: 2px;
    overflow: hidden;
    z-index: 3;
    pointer-events: none;
  }
  .progress::after {
    content: '';
    position: absolute;
    inset: 0 auto 0 0;
    width: 30%;
    border-radius: 1px;
    background: var(--accent);
    animation: indeterminate 1.4s var(--ease) infinite;
  }
  @keyframes indeterminate {
    from {
      transform: translateX(-100%);
    }
    to {
      transform: translateX(340%);
    }
  }
  .progress.delayed {
    animation: appear 1ms 400ms backwards;
  }
  /* The global reduced-motion rule only stops transitions, so the sliding bar is frozen here. */
  @media (prefers-reduced-motion: reduce) {
    .progress::after {
      animation: none;
      width: 100%;
      opacity: 0.5;
    }
  }
  .alert {
    display: flex;
    align-items: flex-start;
    gap: 8px;
    padding: 6px 22px 6px 32px;
    background: color-mix(in srgb, var(--danger) 8%, var(--bg-0));
    border-bottom: 1px solid color-mix(in srgb, var(--danger) 30%, var(--border-1));
    color: var(--danger);
  }
  .alert :global(svg) {
    flex: none;
    margin-top: 7px;
  }
  .alert > span {
    flex: 1;
    min-width: 0;
    padding: 4px 0;
    color: var(--text-1);
    overflow-wrap: anywhere;
    user-select: text;
  }
  .alert .btn {
    display: grid;
    place-content: center;
    width: 28px;
    padding: 0;
  }
  .alert .btn :global(svg) {
    margin: 0;
  }
  main {
    flex: 1;
    min-height: 0;
    overflow: auto;
    padding: 24px 32px 32px;
    /* Keeps a focused control out from under the sticky bars: the column head plus a group band on
       top, the Candidates footer at the bottom (WCAG 2.4.11). The bottom value is cancelled for the
       footer's own controls in tokens.css (.sticky-foot *): change both together. */
    scroll-padding: 64px 0 112px;
    /* Scrolling and non-scrolling screens keep the same right edge. */
    scrollbar-gutter: stable;
    scrollbar-width: thin;
    scrollbar-color: var(--border-2) transparent;
  }
  /* Contrast themes drop background colours, which draw the active marker and the progress bar. */
  @media (forced-colors: active) {
    .item.on::before,
    .progress::after {
      forced-color-adjust: none;
      background: Highlight;
    }
  }
</style>

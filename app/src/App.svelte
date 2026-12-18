<script>
  import { LayoutDashboard, ListChecks, History as HistoryIcon, Archive, Cpu, Settings as SettingsIcon, TriangleAlert, X } from '@lucide/svelte';
  import Overview from './screens/Overview.svelte';
  import Candidates from './screens/Candidates.svelte';
  import History from './screens/History.svelte';
  import Quarantine from './screens/Quarantine.svelte';
  import Processes from './screens/Processes.svelte';
  import Settings from './screens/Settings.svelte';
  import { api } from './lib/api.js';
  import { dismiss, fail, failure } from './lib/errors.svelte.js';
  import { sizeText } from './lib/format.js';
  import { t } from './lib/i18n.svelte.js';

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
  function refreshStatus() {
    api.status().then(
      (s) => {
        status = s;
        if (s.background_error && s.background_error !== lastBackgroundError) {
          fail(t('common.backgroundFailed', { message: s.background_error }));
        }
        lastBackgroundError = s.background_error;
      },
      () => {},
    );
  }
  refreshStatus();
  $effect(() => {
    const timer = setInterval(refreshStatus, 60_000);
    return () => clearInterval(timer);
  });

  // A failure belongs to the screen it happened on.
  function go(id) {
    if (id !== current) dismiss();
    current = id;
  }

  function onkeydown(event) {
    if (event.target.closest('input, select, textarea') || event.ctrlKey || event.altKey || event.metaKey) return;
    const index = Number(event.key) - 1;
    if (index >= 0 && index < screens.length) go(screens[index].id);
  }
</script>

<svelte:window {onkeydown} />

<div class="shell">
  <nav aria-label={t('nav.sections')}>
    <div class="brand">Sweep</div>
    {#each screens as screen (screen.id)}
      <button class="item" class:on={current === screen.id} onclick={() => go(screen.id)} aria-current={current === screen.id ? 'page' : undefined}>
        <screen.icon size={16} strokeWidth={1.5} />
        <span>{t(screen.name)}</span>
      </button>
    {/each}
    <div class="foot">
      {#if status}
        <div class="col-head">{t('nav.freeOn', { volume: status.volume })}</div>
        <div class="free" class:low={status.low_space_alert}>{sizeText(status.free_bytes)}</div>
      {/if}
    </div>
  </nav>
  <div class="content">
    {#if failure()}
      <div class="alert" role="alert">
        <TriangleAlert size={14} strokeWidth={1.75} />
        <span>{failure()}</span>
        <button class="btn quiet" onclick={dismiss} aria-label={t('common.dismiss')} title={t('common.dismiss')}><X size={14} strokeWidth={1.75} /></button>
      </div>
    {/if}
    <main>
      <active.view {go} refresh={refreshStatus} />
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
  }
  nav {
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding: 12px 8px;
    background: var(--bg-1);
    border-right: 1px solid var(--border-1);
  }
  .brand {
    padding: 4px 8px 12px;
    font: 600 15px/22px var(--font-sans);
    letter-spacing: -0.01em;
  }
  .item {
    display: grid;
    grid-template-columns: 16px 1fr;
    align-items: center;
    gap: 8px;
    height: 30px;
    padding: 0 8px;
    border: 0;
    border-radius: var(--r-control);
    background: transparent;
    color: var(--text-2);
    text-align: left;
    cursor: pointer;
    transition: background 120ms var(--ease);
  }
  .item:hover {
    background: var(--bg-2);
    color: var(--text-1);
  }
  .item.on {
    background: var(--bg-2);
    color: var(--text-1);
    font-weight: 550;
  }
  .foot {
    margin-top: auto;
    padding: 8px;
  }
  .free {
    font: 600 15px/22px var(--font-sans);
  }
  .free.low {
    color: var(--danger);
  }
  .content {
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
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
  .alert span {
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
  }
</style>

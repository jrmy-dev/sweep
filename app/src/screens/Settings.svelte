<script>
  import { ChevronDown, CircleCheck } from '@lucide/svelte';
  import { onDestroy, tick } from 'svelte';
  import { api } from '../lib/api.js';
  import { languages, locale, setLocale, t } from '../lib/i18n.svelte.js';
  import { os } from '../lib/platform.js';
  import { settings, settingsDirty } from '../lib/settings.svelte.js';
  import { updates } from '../lib/updates.svelte.js';

  let saving = $state(false);
  let saved = $state(false);
  let savedTimer;
  onDestroy(() => clearTimeout(savedTimer));
  // `settings.stored` is what the backend holds: the Save bar compares the form to it, so a forgotten Save shows.
  const dirty = $derived(settingsDirty());
  // The status line only changes wording while it is shown: undoing an edit must fade "Unsaved" out,
  // not swap it for a "Saved" that nothing earned.
  let message = $state('saved');
  $effect.pre(() => {
    if (dirty) message = 'unsaved';
    else if (saved) message = 'saved';
  });
  // The previous form stays on screen while this runs, and a failure only replaces a form that never loaded.
  function load() {
    const before = settings.stored;
    api.config().then(
      (c) => {
        // Edits typed while the refresh was in flight, or a save that answered first, must not be overwritten.
        if (settingsDirty() || settings.stored !== before) return;
        settings.config = c;
        settings.stored = JSON.stringify(c);
      },
      () => {
        if (settings.config === undefined) settings.config = null;
      },
    );
  }
  // A draft left on another screen wins over the backend copy.
  if (!settingsDirty()) load();

  function retry() {
    settings.config = undefined;
    load();
  }

  // Applied at once rather than on save: it is a system setting, not part of the config file.
  // Refreshed silently on each visit: the last known value stays on screen meanwhile, so the switch does not slide.
  let startupBusy = $state(false);
  // Each system names its own start-at-login switch, and only macOS puts Sweep in a menu bar rather than a tray.
  const startupLabel = { windows: 'settings.startup', macos: 'settings.startupMac', linux: 'settings.startupLinux' }[os];
  const startupHint = os === 'macos' ? 'settings.startupHintMac' : 'settings.startupHint';
  api.autostart().then((on) => (settings.startup = on), () => (settings.startup ??= false));

  // `min` and `max` mirror the bounds the backend clamps to (`Config::clamped`), so the form refuses what would be rewritten anyway.
  const fields = [
    { key: 'alert_free_gb', label: 'settings.alert', unit: 'unit.gbFree', hint: 'settings.alertHint', min: 0, max: 1_000_000 },
    { key: 'force_free_gb', label: 'settings.force', unit: 'unit.gbFree', hint: 'settings.forceHint', min: 0, max: 1_000_000 },
    { key: 'quarantine_days', label: 'settings.keep', unit: 'unit.days', hint: 'settings.keepHint', min: 1, max: 3650 },
    { key: 'scan_interval_minutes', label: 'settings.scan', unit: 'unit.minutes', hint: '', min: 5, max: 10_080 },
    { key: 'worktree_min_age_days', label: 'settings.worktrees', unit: 'unit.days', hint: 'settings.worktreesHint', min: 1, max: 3650 },
    { key: 'transcript_min_age_days', label: 'settings.transcripts', unit: 'unit.days', hint: 'settings.transcriptsHint', min: 1, max: 3650 },
    { key: 'temp_min_age_days', label: 'settings.temp', unit: 'unit.days', hint: 'settings.tempHint', min: 1, max: 3650 },
    { key: 'max_auto_bytes_per_tick_gb', label: 'settings.budget', unit: 'unit.gb', hint: 'settings.budgetHint', min: 0, max: 1_000_000 },
  ];

  // Only rules whose cleaner removes nothing that is still referenced can run without a person.
  // `name` is the identifier the backend matches on, so it is never translated.
  const rules = [
    { name: 'uv cache', how: 'rule.uv' },
    { name: 'pnpm store', how: 'rule.pnpm' },
    { name: 'Agent worktrees', how: 'rule.worktrees' },
  ];

  function toggleRule(name) {
    const on = settings.config.auto_clean_rules.includes(name);
    settings.config.auto_clean_rules = on ? settings.config.auto_clean_rules.filter((r) => r !== name) : [...settings.config.auto_clean_rules, name];
  }

  async function setStartup(event) {
    const box = event.currentTarget;
    startupBusy = true;
    try {
      settings.startup = await api.setAutostart(box.checked);
    } catch {
      // Reported by the api layer.
    } finally {
      // The box must show what the system holds, not what was clicked.
      box.checked = settings.startup;
      startupBusy = false;
    }
  }

  // Also applied at once: the key goes to the system's credential store, never into the config file,
  // and the window only ever learns whether one is saved.
  const keySavedText = { windows: 'settings.aiKeySaved', macos: 'settings.aiKeySavedMac', linux: 'settings.aiKeySavedLinux' }[os];
  let keyInput = $state('');
  let keyBusy = $state(false);
  let keyField = $state();
  let removeBtn = $state();
  api.aiKeySaved().then((on) => (settings.keySaved = on), () => (settings.keySaved ??= false));

  // The buttons stay focusable while unavailable (aria-disabled), so the guards live here.
  async function saveKey() {
    if (keyBusy || !keyInput.trim()) return;
    keyBusy = true;
    try {
      await api.setAiKey(keyInput);
      settings.keySaved = true;
      keyInput = '';
      // The focused control was just replaced: hand focus to the one that took its place.
      await tick();
      removeBtn?.focus();
    } catch {
      // Reported by the api layer.
    } finally {
      keyBusy = false;
    }
  }

  async function removeKey() {
    if (keyBusy) return;
    keyBusy = true;
    try {
      await api.clearAiKey();
      settings.keySaved = false;
      await tick();
      keyField?.focus();
    } catch {
      // Reported by the api layer.
    } finally {
      keyBusy = false;
    }
  }

  // The button stays focusable while unavailable (aria-disabled), so the guard lives here; failures reach the banner.
  function checkNow() {
    if (!updates.view?.can_install) return;
    updates.check();
  }
  // Once installed, the banner says what to do next: "latest version" would contradict it until the restart.
  const checkResult = $derived(
    updates.checking || updates.phase === 'ready' ? '' : updates.checked ? (updates.view?.available ? t('settings.updateFound', { version: updates.view.available.version }) : t('settings.upToDate')) : '',
  );

  async function save() {
    // Enter in a field submits too, and the button only looks disabled.
    if (saving || !dirty) return;
    saving = true;
    try {
      // The backend answers with the values it kept, which may differ from what was typed.
      const sent = $state.snapshot(settings.config);
      const kept = await api.saveConfig(sent);
      // Edits typed while the save was in flight stay in the form, and show as unsaved.
      if (JSON.stringify(settings.config) === JSON.stringify(sent)) settings.config = kept;
      settings.stored = JSON.stringify(kept);
      saved = true;
      // A second save restarts the delay, so the first one's timer cannot cut it short.
      clearTimeout(savedTimer);
      savedTimer = setTimeout(() => (saved = false), 3000);
    } catch {
      // Reported by the api layer; the form keeps what was typed.
    } finally {
      saving = false;
    }
  }
</script>

<header class="page-head"><h1>{t('nav.settings')}</h1></header>

{#if settings.config}
  <form id="settings" onsubmit={(e) => (e.preventDefault(), save())}>
    <h2>{t('settings.general')}</h2>
    <div class="panel">
      <div class="field">
        <div class="text"><label for="startup">{t(startupLabel)}</label><p class="muted" id="startup-hint">{t(startupHint)}</p></div>
        <!-- Unknown on a first visit: an empty slot rather than a switch that would read "off", then slide. -->
        {#if settings.startup === undefined}
          <span class="switch-slot" aria-hidden="true"></span>
        {:else}
          <input id="startup" type="checkbox" role="switch" aria-describedby="startup-hint" checked={settings.startup} disabled={startupBusy} onchange={setStartup} />
        {/if}
      </div>
      <div class="field">
        <div class="text"><label for="language">{t('settings.language')}</label></div>
        <span class="select">
          <select id="language" value={locale()} onchange={(e) => setLocale(e.currentTarget.value)}>
            {#each Object.entries(languages) as [code, name] (code)}
              <option value={code}>{name}</option>
            {/each}
          </select>
          <ChevronDown size={14} strokeWidth={1.75} aria-hidden="true" />
        </span>
      </div>
    </div>

    <h2>{t('settings.updates')}</h2>
    <div class="panel">
      <div class="field">
        <div class="text">
          <span class="name">{updates.view ? t('settings.version', { version: updates.view.current }) : ''}</span>
          {#if updates.view && !updates.view.can_install}
            <p class="muted selectable" id="check-hint">{t('settings.noUpdater')}</p>
          {:else}
            <p class="muted check-result" id="check-hint" role="status">{checkResult}</p>
          {/if}
        </div>
        <button class="btn" type="button" aria-describedby="check-hint" aria-disabled={updates.checking || !updates.view?.can_install} onclick={checkNow}><span class="swap"><span class={{ off: updates.checking }}>{t('settings.checkNow')}</span><span class={{ off: !updates.checking }}>{t('settings.checking')}</span></span></button>
      </div>
      <!-- A copy that cannot update itself never checks, so the switch would do nothing. -->
      {#if !updates.view || updates.view.can_install}
        <div class="field">
          <div class="text"><label for="check-updates">{t('settings.checkUpdates')}</label><p class="muted" id="check-updates-hint">{t('settings.checkUpdatesHint')}</p></div>
          <input id="check-updates" type="checkbox" role="switch" aria-describedby="check-updates-hint" bind:checked={settings.config.check_updates} />
        </div>
      {/if}
    </div>

    <h2>{t('settings.cleaning')}</h2>
    <div class="panel">
      <div class="field">
        <div class="text"><label for="auto">{t('settings.auto')}</label><p class="muted" id="auto-hint">{t('settings.autoHint')}</p></div>
        <input id="auto" type="checkbox" role="switch" aria-describedby="auto-hint" bind:checked={settings.config.auto_clean} />
      </div>
      <div class="field rules">
        <div class="text"><span class="name" id="rules-label">{t('settings.rules')}</span><p class="muted" id="rules-hint">{t('settings.rulesHint')}</p></div>
        <div class="rule-list" role="group" aria-labelledby="rules-label" aria-describedby="rules-hint">
          {#each rules as rule (rule.name)}
            <label class={['rule', { off: !settings.config.auto_clean }]}>
              <input type="checkbox" checked={settings.config.auto_clean_rules.includes(rule.name)} disabled={!settings.config.auto_clean} onchange={() => toggleRule(rule.name)} />
              <span class="rule-text">
                <span class="rule-name">{rule.name}</span>
                <span class="muted">{t(rule.how)}</span>
              </span>
            </label>
          {/each}
        </div>
      </div>
      <!-- Compacting Docker's data disk only exists on Windows. -->
      {#if os === 'windows'}
        <div class="field">
          <div class="text"><label for="restart">{t('settings.restartContainers')}</label><p class="muted" id="restart-hint">{t('settings.restartContainersHint')}</p></div>
          <input id="restart" type="checkbox" role="switch" aria-describedby="restart-hint" bind:checked={settings.config.restart_containers} />
        </div>
      {/if}
    </div>

    <h2>{t('settings.claude')}</h2>
    <div class="panel">
      <div class="field">
        <div class="text"><label for="ai">{t('settings.ai')}</label><p class="muted" id="ai-hint">{t('settings.aiHint')}</p></div>
        <input id="ai" type="checkbox" role="switch" aria-describedby="ai-hint" bind:checked={settings.config.ai_review} />
        {#if settings.config.ai_review}
          <div class="extra">
            <!-- Left empty while unknown: the row keeps its height instead of swapping once the answer lands. -->
            {#if settings.keySaved}
              <span class="muted">{t(keySavedText)}</span>
              <button class="btn quiet" type="button" aria-disabled={keyBusy} bind:this={removeBtn} onclick={removeKey}>{t('settings.aiKeyRemove')}</button>
            {:else if settings.keySaved === false}
              <input type="password" autocomplete="off" spellcheck="false" placeholder={t('settings.aiKeyPlaceholder')} aria-label={t('settings.aiKeyPlaceholder')} bind:this={keyField} bind:value={keyInput} onkeydown={(e) => e.key === 'Enter' && (e.preventDefault(), saveKey())} />
              <button class="btn quiet" type="button" aria-disabled={keyBusy || !keyInput.trim()} onclick={saveKey}>{t('settings.aiKeySave')}</button>
            {/if}
          </div>
        {/if}
      </div>
    </div>

    <h2>{t('settings.limits')}</h2>
    <div class="panel">
      {#each fields as f (f.key)}
        <div class="field">
          <div class="text"><label for={f.key}>{t(f.label)}</label>{#if f.hint}<p class="muted" id="{f.key}-hint">{t(f.hint)}</p>{/if}</div>
          <span class="ctl"><input id={f.key} type="number" min={f.min} max={f.max} step="1" required aria-describedby={[`${f.key}-unit`, f.hint && `${f.key}-hint`].filter(Boolean).join(' ')} bind:value={settings.config[f.key]} /><span class="unit muted" id="{f.key}-unit">{t(f.unit, { count: settings.config[f.key] ?? 0 })}</span></span>
        </div>
      {/each}
    </div>
  </form>
  <!-- Outside the form so its bar can span the content width; `form` still ties the button to it.
       The fade shows the last panel continues below: at 900 px the bar's rule otherwise reads as its closing edge. -->
  <footer class="sticky-foot">
    <div class="bar">
      <!-- Always mounted so it can fade out; hidden, its stale text is neither seen nor read. -->
      <span role="status" class={{ muted: message === 'saved', unsaved: message === 'unsaved', shown: dirty || saved }}>{#if message === 'unsaved'}{t('settings.unsaved')}{:else}<CircleCheck size={14} strokeWidth={1.75} aria-hidden="true" />{t('settings.saved')}{/if}</span>
      <!-- aria-disabled rather than disabled: a disabled button drops the focus it had when Save was pressed. -->
      <button class="btn primary" type="submit" form="settings" aria-disabled={saving || !dirty} aria-busy={saving}>{t('settings.save')}</button>
    </div>
  </footer>
{:else if settings.config === undefined}
  <p class="muted pending">{t('common.loading')}</p>
{:else}
  <p class="muted empty">{t('common.loadFailed')} <button class="btn quiet" onclick={retry}>{t('common.retry')}</button></p>
{/if}

<style>
  form {
    max-width: 720px;
  }
  /* A field reached with Tab that already sits under the sticky Save bar counts as in view and is
     not scrolled to: the margin covers the bar (53px) and its fade (24px). */
  input,
  select {
    scroll-margin-bottom: 80px;
  }
  .panel {
    background: var(--bg-1);
    border: 1px solid var(--border-1);
    border-radius: var(--r-panel);
  }
  /* Label and help on the left, the control on the right edge, as in Windows settings. */
  .field {
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto;
    align-items: center;
    gap: 4px 24px;
    padding: 12px 16px;
  }
  .field + .field {
    border-top: 1px solid var(--border-1);
  }
  .field.rules {
    grid-template-columns: minmax(0, 1fr);
  }
  .text label,
  .name {
    font-weight: 550;
    line-height: 20px;
  }
  .select {
    position: relative;
    display: inline-flex;
  }
  select {
    appearance: none;
    padding-right: 28px;
    min-width: 180px;
  }
  /* The native arrow is gone with `appearance: none`; the icon must not swallow the click. */
  .select :global(svg) {
    position: absolute;
    right: 8px;
    top: 7px;
    pointer-events: none;
    color: var(--text-2);
  }
  .ctl {
    display: inline-flex;
    align-items: center;
    gap: 8px;
  }
  /* A fixed unit width lines the number boxes up whatever the unit's length. */
  .unit {
    min-width: 72px;
  }
  .rule-list {
    display: grid;
    gap: 2px;
    margin-top: 8px;
  }
  .rule {
    display: flex;
    align-items: flex-start;
    gap: 8px;
    padding: 4px 0;
  }
  .rule input {
    margin-top: 2px;
  }
  .rule.off {
    opacity: 0.5;
  }
  /* The whole rule is already dimmed: the box must not fade twice. */
  .rule.off input {
    opacity: 1;
  }
  .rule-text {
    display: flex;
    flex-direction: column;
    line-height: 20px;
  }
  .rule-name {
    font-weight: 550;
  }
  /* The releases address is meant to be copied: the body turns selection off everywhere else. */
  .selectable {
    user-select: text;
  }
  .text p {
    font-size: 12px;
    line-height: 16px;
    margin-top: 2px;
    text-wrap: pretty;
  }
  /* Holds its line while empty, so the result does not push the panels below down when it lands. */
  .check-result {
    min-height: 16px;
  }
  .switch-slot {
    width: 40px;
    height: 20px;
  }
  .extra {
    grid-column: 1 / -1;
    display: flex;
    gap: 8px;
    align-items: center;
    min-height: 28px;
    margin-top: 4px;
  }
  input[type='password'] {
    flex: 1;
    min-width: 0;
    max-width: 320px;
    user-select: text;
  }
  input[type='number'] {
    width: 80px;
    text-align: right;
    user-select: text;
  }
  h2 {
    margin: 24px 0 8px;
    color: var(--text-1);
    /* Overview's section title, and a clear step above the 13px field labels. */
    font: 600 15px/22px var(--font-sans);
    letter-spacing: -0.01em;
  }
  h2:first-child {
    margin-top: 0;
  }
  footer {
    position: sticky;
    bottom: -32px;
    margin: 24px -32px -32px;
    padding: 0 32px 12px;
    background: var(--bg-0);
  }
  /* Same width as the form, so Save sits under the panels' right edge instead of the window's.
     The hairline lives here too: across the whole window it read as detached from the form. */
  .bar {
    border-top: 1px solid var(--border-1);
    padding-top: 12px;
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 12px;
    max-width: 720px;
  }
  footer span {
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }
  /* Visibility switches only once the fade is over, then takes the faded text out of the accessibility tree. */
  .bar > span {
    opacity: 0;
    visibility: hidden;
    transition:
      opacity var(--dur-2) var(--ease),
      visibility 0s linear var(--dur-2);
  }
  .bar > span.shown {
    opacity: 1;
    visibility: visible;
    transition: opacity var(--dur-2) var(--ease);
  }
  footer span :global(svg) {
    flex: none;
    color: var(--accent);
  }
  footer span.unsaved {
    color: var(--review);
    font-weight: 550;
  }
</style>

<script>
  import { api } from '../lib/api.js';
  import { languages, locale, setLocale, t } from '../lib/i18n.svelte.js';

  // `undefined` while the request is pending, `null` once it failed (the banner says why).
  let config = $state();
  let saving = $state(false);
  let saved = $state(false);
  // What the backend holds: the Save bar compares the form to it, so a forgotten Save shows.
  let stored = $state('');
  const dirty = $derived(!!config && JSON.stringify(config) !== stored);
  api.config().then(
    (c) => {
      config = c;
      stored = JSON.stringify(c);
    },
    () => (config = null),
  );

  // Applied at once rather than on save: it is a system setting, not part of the config file.
  let startup = $state(false);
  let startupBusy = $state(true);
  api
    .autostart()
    .then((on) => (startup = on), () => {})
    .finally(() => (startupBusy = false));

  // `min` mirrors the floors the backend clamps to, so the form refuses what would be rewritten anyway.
  const fields = [
    { key: 'alert_free_gb', label: 'settings.alert', unit: 'unit.gbFree', hint: 'settings.alertHint', min: 0 },
    { key: 'force_free_gb', label: 'settings.force', unit: 'unit.gbFree', hint: 'settings.forceHint', min: 0 },
    { key: 'quarantine_days', label: 'settings.keep', unit: 'unit.days', hint: 'settings.keepHint', min: 1 },
    { key: 'scan_interval_minutes', label: 'settings.scan', unit: 'unit.minutes', hint: '', min: 5 },
    { key: 'worktree_min_age_days', label: 'settings.worktrees', unit: 'unit.days', hint: 'settings.worktreesHint', min: 1 },
    { key: 'transcript_min_age_days', label: 'settings.transcripts', unit: 'unit.days', hint: 'settings.transcriptsHint', min: 1 },
    { key: 'temp_min_age_days', label: 'settings.temp', unit: 'unit.days', hint: 'settings.tempHint', min: 1 },
    { key: 'max_auto_bytes_per_tick_gb', label: 'settings.budget', unit: 'unit.gb', hint: 'settings.budgetHint', min: 0 },
  ];

  // Only rules whose cleaner removes nothing that is still referenced can run without a person.
  // `name` is the identifier the backend matches on, so it is never translated.
  const rules = [
    { name: 'uv cache', how: 'rule.uv' },
    { name: 'pnpm store', how: 'rule.pnpm' },
    { name: 'Agent worktrees', how: 'rule.worktrees' },
  ];

  function toggleRule(name) {
    const on = config.auto_clean_rules.includes(name);
    config.auto_clean_rules = on ? config.auto_clean_rules.filter((r) => r !== name) : [...config.auto_clean_rules, name];
  }

  async function setStartup(event) {
    const box = event.currentTarget;
    startupBusy = true;
    try {
      startup = await api.setAutostart(box.checked);
    } catch {
      // Reported by the api layer.
    } finally {
      // The box must show what the system holds, not what was clicked.
      box.checked = startup;
      startupBusy = false;
    }
  }

  // Also applied at once: the key goes to Windows Credential Manager, never into the config file,
  // and the window only ever learns whether one is saved.
  let keySaved = $state(false);
  let keyInput = $state('');
  let keyBusy = $state(true);
  api
    .aiKeySaved()
    .then((on) => (keySaved = on), () => {})
    .finally(() => (keyBusy = false));

  async function saveKey() {
    keyBusy = true;
    try {
      await api.setAiKey(keyInput);
      keySaved = true;
      keyInput = '';
    } catch {
      // Reported by the api layer.
    } finally {
      keyBusy = false;
    }
  }

  async function removeKey() {
    keyBusy = true;
    try {
      await api.clearAiKey();
      keySaved = false;
    } catch {
      // Reported by the api layer.
    } finally {
      keyBusy = false;
    }
  }

  async function save() {
    saving = true;
    try {
      // The backend answers with the values it kept, which may differ from what was typed.
      config = await api.saveConfig($state.snapshot(config));
      stored = JSON.stringify(config);
      saved = true;
      setTimeout(() => (saved = false), 1600);
    } catch {
      // Reported by the api layer; the form keeps what was typed.
    } finally {
      saving = false;
    }
  }
</script>

<h1>{t('nav.settings')}</h1>

{#if config}
  <form id="settings" onsubmit={(e) => (e.preventDefault(), save())}>
    <h2>{t('settings.general')}</h2>
    <div class="field">
      <label for="startup">{t('settings.startup')}</label>
      <div>
        <span class="control"><input id="startup" type="checkbox" checked={startup} disabled={startupBusy} onchange={setStartup} /></span>
        <p class="muted">{t('settings.startupHint')}</p>
      </div>
    </div>
    <div class="field">
      <label for="language">{t('settings.language')}</label>
      <div>
        <select id="language" value={locale()} onchange={(e) => setLocale(e.currentTarget.value)}>
          {#each Object.entries(languages) as [code, name] (code)}
            <option value={code}>{name}</option>
          {/each}
        </select>
      </div>
    </div>

    <h2>{t('settings.cleaning')}</h2>
    <div class="field">
      <label for="auto">{t('settings.auto')}</label>
      <div>
        <span class="control"><input id="auto" type="checkbox" bind:checked={config.auto_clean} /></span>
        <p class="muted">{t('settings.autoHint')}</p>
      </div>
    </div>
    <div class="field">
      <span class="name" id="rules-label">{t('settings.rules')}</span>
      <div role="group" aria-labelledby="rules-label">
        {#each rules as rule (rule.name)}
          <label class="rule" class:off={!config.auto_clean}>
            <input type="checkbox" checked={config.auto_clean_rules.includes(rule.name)} disabled={!config.auto_clean} onchange={() => toggleRule(rule.name)} />
            <span class="rule-text">
              <span class="rule-name">{rule.name}</span>
              <span class="muted">{t(rule.how)}</span>
            </span>
          </label>
        {/each}
        <p class="muted">{t('settings.rulesHint')}</p>
      </div>
    </div>
    <div class="field">
      <label for="restart">{t('settings.restartContainers')}</label>
      <div>
        <span class="control"><input id="restart" type="checkbox" bind:checked={config.restart_containers} /></span>
        <p class="muted">{t('settings.restartContainersHint')}</p>
      </div>
    </div>

    <h2>{t('settings.claude')}</h2>
    <div class="field">
      <label for="ai">{t('settings.ai')}</label>
      <div>
        <span class="control"><input id="ai" type="checkbox" bind:checked={config.ai_review} /></span>
        <p class="muted">{t('settings.aiHint')}</p>
        {#if config.ai_review}
          <span class="control key">
            {#if keySaved}
              <span class="muted">{t('settings.aiKeySaved')}</span>
              <button class="btn quiet" type="button" disabled={keyBusy} onclick={removeKey}>{t('settings.aiKeyRemove')}</button>
            {:else}
              <input type="password" autocomplete="off" spellcheck="false" placeholder={t('settings.aiKeyPlaceholder')} aria-label={t('settings.aiKeyPlaceholder')} bind:value={keyInput} onkeydown={(e) => e.key === 'Enter' && (e.preventDefault(), saveKey())} />
              <button class="btn quiet" type="button" disabled={keyBusy || !keyInput.trim()} onclick={saveKey}>{t('settings.aiKeySave')}</button>
            {/if}
          </span>
        {/if}
      </div>
    </div>

    <h2>{t('settings.limits')}</h2>
    {#each fields as f (f.key)}
      <div class="field">
        <label for={f.key}>{t(f.label)}</label>
        <div>
          <span class="control"><input id={f.key} type="number" min={f.min} step="1" required bind:value={config[f.key]} /> <span class="muted">{t(f.unit, { count: config[f.key] ?? 0 })}</span></span>
          {#if f.hint}<p class="muted">{t(f.hint)}</p>{/if}
        </div>
      </div>
    {/each}
  </form>
  <!-- Outside the form so it can span the content width; `form` still ties the button to it. -->
  <footer class:dirty>
    <span role="status" class:muted={!dirty}>{dirty ? t('settings.unsaved') : saved ? t('settings.saved') : ''}</span>
    <button class="btn primary" type="submit" form="settings" disabled={saving || !dirty}>{t('settings.save')}</button>
  </footer>
{:else if config === undefined}
  <p class="muted pending">{t('common.loading')}</p>
{/if}

<style>
  h1 {
    font: 600 20px/28px var(--font-sans);
    letter-spacing: -0.02em;
    margin-bottom: 16px;
  }
  form {
    max-width: 680px;
  }
  .field {
    display: grid;
    grid-template-columns: 240px minmax(0, 1fr);
    gap: 16px;
    padding: 12px 0;
    border-top: 1px solid var(--border-1);
  }
  /* 20px lines with 4px above sit on the centre of a 28px control and still wrap tightly. */
  .field > label,
  .name {
    padding-top: 4px;
    font-weight: 550;
    line-height: 20px;
    text-wrap: balance;
  }
  .control {
    display: inline-flex;
    align-items: center;
    gap: 8px;
    min-height: 28px;
  }
  .rule {
    display: flex;
    align-items: flex-start;
    gap: 8px;
    padding: 4px 0;
  }
  .rule input {
    margin-top: 3px;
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
  p {
    font-size: 12px;
    line-height: 16px;
    margin-top: 4px;
    text-wrap: pretty;
  }
  .key {
    margin-top: 8px;
  }
  input[type='password'] {
    width: 260px;
    user-select: text;
  }
  input[type='number'] {
    width: 72px;
    text-align: right;
    user-select: text;
  }
  h2 {
    margin: 24px 0 4px;
    color: var(--text-2);
    font: 600 12px/16px var(--font-sans);
    letter-spacing: 0.02em;
    text-transform: uppercase;
  }
  h2:first-child {
    margin-top: 0;
  }
  footer {
    position: sticky;
    bottom: -32px;
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 12px;
    margin: 24px -32px -32px;
    padding: 12px 32px;
    background: var(--bg-0);
    border-top: 1px solid var(--border-1);
  }
  footer.dirty span {
    color: var(--review);
    font-weight: 550;
  }
</style>

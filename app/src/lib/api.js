import { untrack } from 'svelte';
import { dismiss, fail, failedCommand } from './errors.svelte.js';
import { mock } from './mock.js';

// Outside the Tauri shell (plain browser preview) the app runs on sample data.
const inTauri = typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;

// Every failure reaches the banner from here, so no screen can forget to report one.
// It is rethrown so the caller can still leave its loading or busy state.
async function call(command, args) {
  // A retry clears its own banner, so the user sees it was heard; it returns only if it fails again.
  // Untracked: an effect that calls the api must not rerun each time the banner changes.
  untrack(() => failedCommand() === command && dismiss());
  try {
    if (!inTauri) return await mock(command, args);
    const { invoke } = await import('@tauri-apps/api/core');
    return await invoke(command, args);
  } catch (error) {
    fail(error, command);
    throw error;
  }
}

export const api = {
  status: () => call('status'),
  report: (fresh = false) => call('report', { fresh }),
  history: () => call('history'),
  quarantine: () => call('quarantine'),
  leftovers: () => call('leftovers'),
  config: () => call('config'),
  saveConfig: (config) => call('save_config', { config }),
  clean: (safe, approve) => call('clean', { safe, approve }),
  restore: (runId) => call('restore', { runId }),
  purgeRun: (runId) => call('purge_run', { runId }),
  autostart: () => call('autostart'),
  setAutostart: (enabled) => call('set_autostart', { enabled }),
  aiKeySaved: () => call('ai_key_saved'),
  setAiKey: (key) => call('set_ai_key', { key }),
  clearAiKey: () => call('clear_ai_key'),
  aiOpinions: (language) => call('ai_opinions', { language }),
  updateStatus: () => call('update_status'),
  checkUpdate: () => call('check_update'),
  installUpdate: () => call('install_update'),
  restartApp: () => call('restart_app'),
};

// Events only come from the shell: the preview has no download to follow, so it gets a no-op unlisten.
export async function listen(event, handler) {
  if (!inTauri) return () => {};
  const { listen } = await import('@tauri-apps/api/event');
  return listen(event, (e) => handler(e.payload));
}

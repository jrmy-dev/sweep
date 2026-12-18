import { fail } from './errors.svelte.js';
import { mock } from './mock.js';

// Outside the Tauri shell (plain browser preview) the app runs on sample data.
const inTauri = typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;

// Every failure reaches the banner from here, so no screen can forget to report one.
// It is rethrown so the caller can still leave its loading or busy state.
async function call(command, args) {
  try {
    if (!inTauri) return await mock(command, args);
    const { invoke } = await import('@tauri-apps/api/core');
    return await invoke(command, args);
  } catch (error) {
    fail(error);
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
};

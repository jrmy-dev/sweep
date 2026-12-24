import { t } from './i18n.svelte.js';

// One message at a time: a newer failure is more useful than a stack of older ones.
let message = $state(null);

// Resolved on read, so the banner follows a language change while it is shown. A key this build does not
// know falls back to the English message.
const translated = () => {
  if (!message?.key) return null;
  const text = t(message.key);
  return text === message.key ? null : text;
};

export const failure = () => translated() ?? message?.text ?? null;
export const failureLang = () => (message?.command && translated() === null ? 'en' : undefined);
export const failedCommand = () => message?.command;
export const dismiss = () => (message = null);

// Tauri commands reject with `{ message, key }`, where `key` names the translation of an error the user can act on;
// a bare string still comes from older paths. A backend message is English, while messages built with t() pass no command.
export function fail(error, command) {
  const text = typeof error === 'string' ? error : (error?.message ?? String(error));
  const key = command && typeof error?.key === 'string' ? error.key : undefined;
  message = { text, key, command };
}

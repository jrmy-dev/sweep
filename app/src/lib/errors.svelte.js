// One message at a time: a newer failure is more useful than a stack of older ones.
let message = $state(null);

export const failure = () => message;
export const dismiss = () => (message = null);

// Tauri rejects with a bare string; anything else is shown by its message.
export function fail(error) {
  message = typeof error === 'string' ? error : (error?.message ?? String(error));
}

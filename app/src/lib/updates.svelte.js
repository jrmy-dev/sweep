import { api, listen } from './api.js';

// The shell checks on its own schedule, so the window only reads what it found; this module state lives as long
// as the window does, which is what "Later" is meant to last.
let view = $state.raw(null); // null until the first answer, and after a failed one
let phase = $state('idle'); // 'idle' | 'downloading' | 'ready'
// The version being installed, kept apart from `view`: the next poll may stop listing it once it is installed.
let installing = $state(null);
let progress = $state.raw(null); // { downloaded, total } from the shell's `update-progress` event
let dismissed = $state(null); // the version "Later" hid, so a newer one shows again
let checking = $state(false);
let checked = $state(false); // a check started by hand ended in this window
let local = false; // this window's own install call is in flight
let follow = null; // timer asking the shell about an install another window started

// The shell remembers an install in progress or waiting for a restart, which a window opened since never saw start.
// `installed` comes first: both are set for a moment as an install ends.
function take(v) {
  view = v;
  if (v?.installed && phase !== 'ready') {
    installing = v.installed;
    phase = 'ready';
  } else if (v?.installing && phase === 'idle') {
    installing = v.installing;
    progress = null;
    phase = 'downloading';
  } else if (phase === 'downloading' && !local && !v?.installing && !v?.installed) {
    // The install this window followed failed: only the page that started it gets the error, so the offer simply stays.
    phase = 'idle';
    installing = null;
  }
  // No promise to wait on for an install this window did not start, and the app's own poll is a minute apart.
  if (phase === 'downloading' && !local) {
    follow ??= setInterval(() => updates.load(), 2000);
  } else if (follow) {
    clearInterval(follow);
    follow = null;
  }
}

// The tray's "Sweep X is available" opens the window to the offer, which "Later" must not keep hidden. A window it
// creates starts with nothing dismissed, so only an open one needs telling.
listen('show-update', () => (dismissed = null)).catch(() => {});

export const updates = {
  get view() {
    return view;
  },
  get phase() {
    return phase;
  },
  get installing() {
    return installing;
  },
  get progress() {
    return progress;
  },
  get dismissed() {
    return dismissed !== null && dismissed === view?.available?.version;
  },
  get checking() {
    return checking;
  },
  get checked() {
    return checked;
  },

  dismiss() {
    dismissed = view?.available?.version ?? null;
  },

  // No network: the shell answers from memory.
  load() {
    return api.updateStatus().then(take, () => {});
  },

  async check() {
    if (checking) return;
    checking = true;
    // A failed check must not leave the earlier "latest version" next to its error.
    checked = false;
    try {
      take(await api.checkUpdate());
      checked = true;
      // Asked for by hand: a version hidden with "Later" must come back, or Settings would name it with no way to install it.
      dismissed = null;
    } catch {
      // Reported by the api layer.
    } finally {
      checking = false;
    }
  },

  async install() {
    if (phase !== 'idle' || !view?.available) return;
    installing = view.available.version;
    progress = null;
    phase = 'downloading';
    // Set before the first await: a poll answered before the shell marks the install must not reset it to idle.
    local = true;
    // Without the event the bar only loses its percentage, which is no reason to refuse the install.
    const stop = await listen('update-progress', (p) => (progress = p)).catch(() => () => {});
    try {
      await api.installUpdate();
      // Only macOS and Linux get here: on Windows the installer ends the app during the call.
      phase = 'ready';
    } catch {
      // Reported by the api layer; the offer stays so it can be tried again.
      phase = 'idle';
      installing = null;
    } finally {
      local = false;
      stop();
    }
  },

  restart() {
    return api.restartApp().catch(() => {});
  },
};

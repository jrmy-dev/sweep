const GB = 1024 ** 3;
const MB = 1024 ** 2;
const HOUR = 3_600_000;
const now = Date.now();

// `?delay=<ms>` slows every answer and `?fail=<command>` rejects one, to preview loading and error states.
const params = new URLSearchParams(globalThis.location?.search);
const delay = Number(params.get('delay')) || 60;
const failing = params.get('fail');

const command = { type: 'run_command' };
const worktree = { type: 'git_worktree_remove' };
const stale = { type: 'quarantine_stale_children' };
const whole = { type: 'quarantine_path' };
const compact = { type: 'compact_disk' };
const manual = (hint) => ({ type: 'manual', hint });

let candidates = [
  c('uv cache', 'C:\\Users\\dev\\AppData\\Local\\uv\\cache', 43.2 * GB, false, 'safe', 'Prune drops unused entries; files hard-linked into environments free nothing', command, { key: 'reason.uv' }),
  c('Docker unused images', 'C:\\Users\\dev\\AppData\\Local\\Docker\\wsl\\disk', 20.1 * GB, false, 'review', 'No container uses these images; locally built ones must be rebuilt, and the space returns to Windows only once the data disk is compacted', command, { key: 'reason.docker_images' }),
  c('Docker data disk', 'C:\\Users\\dev\\AppData\\Local\\Docker\\wsl\\disk', 16.4 * GB, false, 'review', 'Virtual disk never shrinks on its own; compacting it stops Docker and its containers meanwhile, and asks for administrator rights', compact),
  c('Android emulator images', 'C:\\Users\\dev\\.android\\avd', 22.7 * GB, true, 'review', 'Each virtual device holds several GB', manual('Delete the devices you no longer use in the Android Studio Device Manager.'), { key: 'reason.android_avd' }, { key: 'hint.android_avd' }),
  c('JetBrains caches', 'C:\\Users\\dev\\AppData\\Local\\JetBrains', 12.3 * GB, false, 'review', 'Includes caches of IDE versions that may be uninstalled', manual('Remove the folders of IDE versions that are no longer installed.'), { key: 'reason.jetbrains' }, { key: 'hint.jetbrains' }),
  c('target (ledger-cli)', 'C:\\Users\\dev\\Documents\\Github\\ledger-cli\\target', 6.4 * GB, true, 'review', 'Ignored by git, in a repository with no commit or git activity for 30 days; the next build or install recreates it', whole, { key: 'reason.build_ignored', params: { count: '30' } }),
  c('Gradle caches', 'C:\\Users\\dev\\.gradle\\caches', 5.0 * GB, true, 'review', 'Regenerable, but the next builds re-download everything', stale),
  c('npm cache', 'C:\\Users\\dev\\AppData\\Local\\npm-cache', 4.8 * GB, true, 'review', 'Full wipe; agents may be installing right now', command),
  c('pnpm store', 'C:\\Users\\dev\\AppData\\Local\\pnpm\\store', 4.7 * GB, false, 'safe', 'Prune drops unlinked packages; files hard-linked into projects free nothing', command),
  c('Worktree infra-deploy (infra)', 'C:\\Users\\dev\\Documents\\Github\\infra-deploy', 2.8 * GB, true, 'review', 'Ignored files that cannot be regenerated: deploy/tls/', worktree, { key: 'reason.wt_precious', params: { files: 'deploy/tls/' } }),
  c('node_modules (web-app)', 'C:\\Users\\dev\\Documents\\Github\\web-app\\node_modules', 1.9 * GB, true, 'review', 'Ignored by git, in a repository with no commit or git activity for 30 days; the next build or install recreates it', whole),
  c('Cargo registry', 'C:\\Users\\dev\\.cargo\\registry', 1.2 * GB, true, 'review', 'Regenerable, re-downloaded on next build', stale),
  c('Worktree agent-a623e0 (api)', 'C:\\Users\\dev\\Documents\\Github\\api\\.claude\\worktrees\\agent-a623e0e766a3265eb', 909 * MB, true, 'keep', 'A live Claude Code session is running in the repository', worktree),
  c('Temp files', 'C:\\Users\\dev\\AppData\\Local\\Temp', 779 * MB, false, 'review', 'Not modified for 7 days, but installers and agent scratch folders live here', stale),
  c('.venv (notebooks/etl)', 'C:\\Users\\dev\\Documents\\Github\\notebooks\\etl\\.venv', 612 * MB, true, 'review', 'Ignored by git, in a repository with no commit or git activity for 30 days; the next build or install recreates it', whole),
  c('Worktree agent-a89796 (api)', 'C:\\Users\\dev\\Documents\\Github\\api\\.claude\\worktrees\\agent-a897961bf7a5a72f6', 450 * MB, true, 'keep', '1 uncommitted or untracked file', worktree, { key: 'reason.wt_dirty', params: { count: '1' } }),
  c('Worktree agent-77c1d0 (docs-site)', 'C:\\Users\\dev\\Documents\\Github\\docs-site\\.claude\\worktrees\\agent-77c1d0', 148 * MB, true, 'safe', 'Agent worktree: clean, commits preserved elsewhere, idle 9 days', worktree),
];

// `reason_text` / `hint_text` mirror the engine's translatable form of the English sentences.
function c(label, path, bytes, exact, verdict, reason, action, reason_text, hint_text) {
  return { kind: action === whole ? 'build_artifacts' : 'cache', label, path, bytes: Math.round(bytes), exact, verdict, reason, reason_text, hint_text, action };
}

const history = [
  e(now - 0.4 * HOUR, 'r1042', 'daemon', 'uv cache', 'run_tool_cleaner', 11.8 * GB, 'done', '', 'C:\\Users\\dev\\AppData\\Local\\uv\\cache'),
  e(now - 0.4 * HOUR, 'r1042', 'daemon', 'pnpm store', 'run_tool_cleaner', 0, 'skipped', 'pnpm is running', 'C:\\Users\\dev\\AppData\\Local\\pnpm\\store'),
  e(now - 0.4 * HOUR, 'r1042', 'daemon', 'Worktree agent-5be2 (docs-site)', 'git_worktree_remove', 412 * MB, 'done', '', 'C:\\Users\\dev\\Documents\\Github\\docs-site\\.claude\\worktrees\\agent-5be2', 'branch agent-5be2 at 4f2a91c'),
  e(now - 2 * HOUR, 'r1041', 'manual', 'target (api)', 'quarantine', 2.9 * GB, 'quarantined', '', 'C:\\Users\\dev\\Documents\\Github\\api\\target'),
  e(now - 2 * HOUR, 'r1041', 'manual', 'node_modules (docs-site)', 'quarantine', 412 * MB, 'quarantined', '', 'C:\\Users\\dev\\Documents\\Github\\docs-site\\node_modules'),
  e(now - 6 * HOUR, 'r1038', 'manual', 'Temp files', 'quarantine', 779 * MB, 'quarantined', '', 'C:\\Users\\dev\\AppData\\Local\\Temp'),
  e(now - 26 * HOUR, 'r1031', 'daemon', 'Worktree agent-91aa (api)', 'git_worktree_remove', 0, 'skipped', 'no longer safe: a live session is running', 'C:\\Users\\dev\\Documents\\Github\\api\\.claude\\worktrees\\agent-91aa'),
  e(now - 30 * HOUR, 'r1029', 'daemon', 'Temp files', 'purge', 2.1 * GB, 'purged', '', 'C:\\Users\\dev\\AppData\\Local\\Temp'),
  e(now - 52 * HOUR, 'r1017', 'daemon', 'uv cache', 'run_tool_cleaner', 0, 'failed', 'uv exited with status 2', 'C:\\Users\\dev\\AppData\\Local\\uv\\cache'),
  e(now - 75 * HOUR, 'r1009', 'manual', 'Claude Code session history', 'quarantine', 929 * MB, 'quarantined', '', 'C:\\Users\\dev\\.claude\\projects'),
];

function e(at_ms, run_id, trigger, label, action, bytes, status, detail, path, note = null) {
  return { at_ms, run_id, trigger, label, action, bytes: Math.round(bytes), status, detail, path, note };
}

let quarantine = [
  { run_id: 'r1041', created_ms: now - 2 * HOUR, bytes: Math.round(3.3 * GB), items: 2, expires_ms: now + 7 * 24 * HOUR - 2 * HOUR, labels: ['node_modules (docs-site)', 'target (api)'] },
  { run_id: 'r1038', created_ms: now - 6 * HOUR, bytes: Math.round(779 * MB), items: 212, expires_ms: now + 7 * 24 * HOUR - 6 * HOUR, labels: ['Temp files'] },
  { run_id: 'r1009', created_ms: now - 75 * HOUR, bytes: Math.round(929 * MB), items: 14, expires_ms: now + 7 * 24 * HOUR - 75 * HOUR, labels: ['Claude Code session history', 'Gradle caches'] },
];

const leftovers = [
  { pid: 19580, name: 'bun', memory_bytes: 266 * MB, age_secs: 4 * 3600, command: 'bun.exe worker-service.cjs --daemon', reason: 'Launcher process no longer exists', reason_text: { key: 'reason.launcher_gone' } },
  { pid: 26204, name: 'node', memory_bytes: 143 * MB, age_secs: 9 * 3600, command: 'node.exe node_modules/vite/bin/vite.js --port 5173', reason: 'Launcher process no longer exists' },
  { pid: 31332, name: 'node', memory_bytes: 88 * MB, age_secs: 26 * 3600, command: 'node.exe mcp-server/dist/index.js', reason: 'Launcher exited and its pid was reused', reason_text: { key: 'reason.pid_reused' } },
];

let config = {
  auto_clean: false,
  auto_clean_rules: [],
  max_auto_bytes_per_tick_gb: 20,
  scan_interval_minutes: 30,
  quarantine_days: 7,
  alert_free_gb: 50,
  force_free_gb: 25,
  worktree_min_age_days: 3,
  temp_min_age_days: 7,
  transcript_min_age_days: 14,
  restart_containers: true,
  ai_review: false,
};

let autostart = false;
// Only whether a key exists: like the backend, the mock never keeps or returns the key itself.
let aiKeySaved = false;
const leanings = ['likely_unused', 'unsure', 'still_used'];

function clean({ safe, approve }) {
  const runs = (c) => c.action.type !== 'manual' && (c.verdict === 'safe' ? [...safe, ...approve] : c.verdict === 'review' ? approve : []).includes(c.label);
  const done = candidates.filter(runs);
  candidates = candidates.filter((c) => !runs(c));
  const bytes = (quarantined) => done.filter((c) => (c.action === stale || c.action === whole) === quarantined).reduce((n, c) => n + c.bytes, 0);
  return { run_id: 'r1043', done: done.length, skipped: 0, failed: 0, quarantined_bytes: bytes(true), freed_bytes: bytes(false) };
}

export async function mock(name, args) {
  await new Promise((r) => setTimeout(r, delay));
  if (name === failing) throw 'Another Sweep run holds the lock. Try again when it has finished.';
  switch (name) {
    case 'status':
      return { at_ms: now - 4 * 60_000, free_bytes: Math.round(65.6 * GB), total_bytes: Math.round(476 * GB), low_space_alert: false, volume: 'C:', quarantine_days: config.quarantine_days, background_error: null };
    case 'report':
      return { candidates, elapsed_ms: 2100, scanned_at_ms: now - 4 * 60_000 };
    case 'clean':
      return clean(args);
    case 'history':
      return history;
    case 'quarantine':
      return quarantine;
    case 'restore': {
      const run = quarantine.find((r) => r.run_id === args.runId);
      quarantine = quarantine.filter((r) => r !== run);
      return { restored: run?.items ?? 0, skipped: 0 };
    }
    case 'purge_run': {
      const run = quarantine.find((r) => r.run_id === args.runId);
      if (!run) throw `no quarantine run ${args.runId}`;
      quarantine = quarantine.filter((r) => r !== run);
      return { purged: 1, freed_bytes: run.bytes };
    }
    case 'leftovers':
      return leftovers;
    case 'autostart':
      return autostart;
    case 'set_autostart':
      autostart = args.enabled;
      return autostart;
    case 'ai_key_saved':
      return aiKeySaved;
    case 'set_ai_key':
      if (!args.key.trim()) throw 'Paste a Claude API key first';
      aiKeySaved = true;
      return null;
    case 'clear_ai_key':
      aiKeySaved = false;
      return null;
    case 'ai_opinions':
      if (!config.ai_review) throw 'The AI second opinion is turned off in Settings';
      if (!aiKeySaved) throw 'No Claude API key is saved in Settings';
      return candidates
        .filter((c) => c.verdict === 'review')
        .map((c, i) => ({ label: c.label, leaning: leanings[i % 3], why: 'Sample opinion from the preview: no request was sent.' }));
    case 'config':
      return config;
    case 'save_config': {
      // Same floors as the backend, so the preview shows the corrected values too.
      const floor = (key, min) => Math.max(min, Number(args.config[key]) || 0);
      config = {
        ...args.config,
        scan_interval_minutes: floor('scan_interval_minutes', 5),
        quarantine_days: floor('quarantine_days', 1),
        worktree_min_age_days: floor('worktree_min_age_days', 1),
        temp_min_age_days: floor('temp_min_age_days', 1),
        transcript_min_age_days: floor('transcript_min_age_days', 1),
      };
      return config;
    }
    default:
      return null;
  }
}

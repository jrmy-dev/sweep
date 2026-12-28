import { os } from './platform.js';

const GB = 1024 ** 3;
const MB = 1024 ** 2;
const HOUR = 3_600_000;
const now = Date.now();

// `?delay=<ms>` slows every answer and `?fail=<command>` rejects one, to preview loading and error states.
// Rejections take the shell's shape, `{ message, key }`, with a key only for the lock conflict.
// `?bgerror=1` makes `status` report a failed background pass, in English as the engine writes it.
// `?bgerror=flip` reports it during the first minute after load, not during the next, and so on: the app's 60 s poll
// then sees error, null, error… and every screen asking within the same minute gets the same answer. A per-call
// toggle would not do, as Overview and Candidates also ask on mount and would take the app's turns.
// `?update=1` offers a newer version and `?update=manual` is a copy that cannot update itself, which the shell never
// tells about one; `?os=macos|linux` (read in platform.js) also empties the volume, as the shell does outside Windows.
const params = new URLSearchParams(globalThis.location?.search);
const delay = Number(params.get('delay')) || 60;
const failing = params.get('fail');
const bgerror = params.get('bgerror');
const update = params.get('update');
const updateView = () => ({
  current: '0.6.0',
  available: update && update !== 'manual' ? { version: '0.7.0', notes: 'Sample notes', date: null } : null,
  can_install: update !== 'manual',
  checked_at_ms: update === 'manual' ? null : now,
  installed: null,
  installing: null,
});
const backgroundMessage = 'could not read C:\\Users\\dev\\AppData\\Local\\uv\\cache: Access is denied. (os error 5)';
const backgroundError = () =>
  bgerror === '1' || (bgerror === 'flip' && Math.floor((Date.now() - now) / 60_000) % 2 === 0) ? backgroundMessage : null;

const command = { type: 'run_command' };
const worktree = { type: 'git_worktree_remove' };
const stale = { type: 'quarantine_stale_children' };
const whole = { type: 'quarantine_path' };
const idle = { type: 'quarantine_stale' };
const compact = { type: 'compact_disk' };
const manual = (hint) => ({ type: 'manual', hint });

// The report as `cache::save_after_run` leaves it after run r1042 below: the removed worktree is gone, the uv cache is
// measured again, and the skipped pnpm store is unchanged.
let candidates = [
  c('uv cache', 'C:\\Users\\dev\\AppData\\Local\\uv\\cache', 31.4 * GB, false, 'safe', 'Prune drops unused entries; files hard-linked into environments free nothing', command, { key: 'reason.uv' }),
  c('Android emulator images', 'C:\\Users\\dev\\.android\\avd', 22.7 * GB, true, 'review', 'Each virtual device holds several GB', manual('Delete unused devices in Android Studio Device Manager'), { key: 'reason.android_avd' }, { key: 'hint.android_avd' }),
  c('Docker unused images', 'C:\\Users\\dev\\AppData\\Local\\Docker\\wsl\\disk', 20.1 * GB, false, 'review', 'No container uses these images; locally built ones must be rebuilt, and the space returns to Windows only once the data disk is compacted', command, { key: 'reason.docker_images' }),
  c('Docker data disk', 'C:\\Users\\dev\\AppData\\Local\\Docker\\wsl\\disk', 16.4 * GB, false, 'review', 'Virtual disk never shrinks on its own, and compacting only hands back what was already freed inside it; it stops Docker and its containers meanwhile, and asks for administrator rights', compact, { key: 'reason.docker_disk' }),
  c('JetBrains caches', 'C:\\Users\\dev\\AppData\\Local\\JetBrains', 12.3 * GB, false, 'review', 'Includes caches of IDE versions that may be uninstalled', manual('Remove folders of IDE versions no longer installed'), { key: 'reason.jetbrains' }, { key: 'hint.jetbrains' }),
  c('target (ledger-cli)', 'C:\\Users\\dev\\Documents\\Github\\ledger-cli\\target', 6.4 * GB, true, 'review', 'Ignored by git, in a repository with no commit or git activity for 30 days; the next build or install recreates it', whole, { key: 'reason.build_ignored', params: { count: '30' } }),
  c('WSL disk (CanonicalGroupLimited.Ubuntu_79rhkp1fndgsc)', 'C:\\Users\\dev\\AppData\\Local\\Packages\\CanonicalGroupLimited.Ubuntu_79rhkp1fndgsc\\LocalState\\ext4.vhdx', 9.6 * GB, false, 'review', 'Holds the whole distribution and never shrinks on its own; compacting it needs the distribution stopped, and asks for administrator rights', compact, { key: 'reason.wsl' }),
  c('Gradle caches', 'C:\\Users\\dev\\.gradle\\caches', 5.0 * GB, true, 'review', 'Regenerable, but the next builds re-download everything', idle, { key: 'reason.gradle' }),
  c('npm cache', 'C:\\Users\\dev\\AppData\\Local\\npm-cache', 4.8 * GB, false, 'review', 'Refilled on next install, but a full wipe can break an install an agent is running', command, { key: 'reason.npm' }),
  c('pnpm store', 'C:\\Users\\dev\\AppData\\Local\\pnpm\\store', 4.7 * GB, false, 'safe', 'Prune drops unlinked packages; files hard-linked into projects free nothing', command, { key: 'reason.pnpm' }),
  c('Worktree infra-deploy (infra)', 'C:\\Users\\dev\\Documents\\Github\\infra-deploy', 2.8 * GB, true, 'review', 'Ignored files that cannot be regenerated: deploy/tls/', manual('Removing this worktree deletes ignored files that exist nowhere else: deploy/tls/. Save what you need, then run: `git worktree remove "C:\\Users\\dev\\Documents\\Github\\infra-deploy"`'), { key: 'reason.wt_precious', params: { files: 'deploy/tls/' } }, { key: 'hint.wt_precious', params: { files: 'deploy/tls/', path: 'C:\\Users\\dev\\Documents\\Github\\infra-deploy' } }),
  c('node_modules (web-app)', 'C:\\Users\\dev\\Documents\\Github\\web-app\\node_modules', 1.9 * GB, true, 'review', 'Ignored by git, in a repository with no commit or git activity for 30 days; the next build or install recreates it', whole, { key: 'reason.build_ignored', params: { count: '30' } }),
  c('Cargo registry', 'C:\\Users\\dev\\.cargo\\registry', 1.2 * GB, true, 'review', 'Regenerable, re-downloaded on next build', idle, { key: 'reason.cargo' }),
  c('Worktree agent-a623e0 (api)', 'C:\\Users\\dev\\Documents\\Github\\api\\.claude\\worktrees\\agent-a623e0', 909 * MB, true, 'keep', 'A live Claude Code session is running in c:/users/dev/documents/github/api', worktree, { key: 'reason.live_session', params: { cwd: 'c:/users/dev/documents/github/api' } }),
  c('Temp files', 'C:\\Users\\dev\\AppData\\Local\\Temp', 779 * MB, false, 'review', 'Extracted files keep their archive dates, and installers and agent scratch folders live here', stale, { key: 'reason.temp' }),
  c('.venv (notebooks/etl)', 'C:\\Users\\dev\\Documents\\Github\\notebooks\\etl\\.venv', 612 * MB, true, 'review', 'Ignored by git, in a repository with no commit or git activity for 30 days; the next build or install recreates it', whole, { key: 'reason.build_ignored', params: { count: '30' } }),
  c('Worktree agent-a89796 (api)', 'C:\\Users\\dev\\Documents\\Github\\api\\.claude\\worktrees\\agent-a89796', 450 * MB, true, 'keep', '1 uncommitted or untracked file(s)', worktree, { key: 'reason.wt_dirty', params: { count: '1' } }),
];

// `reason_text` / `hint_text` mirror the engine's translatable form of the English sentences.
function c(label, path, bytes, exact, verdict, reason, action, reason_text, hint_text) {
  return { kind: action === whole ? 'build_artifacts' : 'cache', label, path, bytes: Math.round(bytes), exact, verdict, reason, reason_text, hint_text, action };
}

const live = 'A live Claude Code session is running in c:/users/dev/documents/github/api';
// `detail_text` mirrors the engine's translatable form of a skip or failure; the English `detail` stays beside it.
const history = [
  e(now - 0.2 * HOUR, 'r1042', 'manual', 'uv cache', 'run_tool_cleaner', 11.8 * GB, 'done', '', 'C:\\Users\\dev\\AppData\\Local\\uv\\cache'),
  e(now - 0.2 * HOUR, 'r1042', 'manual', 'pnpm store', 'run_tool_cleaner', 0, 'skipped', 'pnpm is running', 'C:\\Users\\dev\\AppData\\Local\\pnpm\\store', null, { key: 'journal.tool_running', params: { tool: 'pnpm' } }),
  e(now - 0.2 * HOUR, 'r1042', 'manual', 'Worktree agent-77c1d0 (docs-site)', 'git_worktree_remove', 148 * MB, 'done', '', 'C:\\Users\\dev\\Documents\\Github\\docs-site\\.claude\\worktrees\\agent-77c1d0', 'branch agent-77c1d0 at 4f2a91c0d6e8b7a5c3d2e1f0a9b8c7d6e5f4a3b2'),
  e(now - 2 * HOUR, 'r1041', 'manual', 'target (cli-tools)', 'quarantine', 2.9 * GB, 'quarantined', '', 'C:\\Users\\dev\\Documents\\Github\\cli-tools\\target'),
  e(now - 2 * HOUR, 'r1041', 'manual', 'node_modules (docs-site)', 'quarantine', 412 * MB, 'quarantined', '', 'C:\\Users\\dev\\Documents\\Github\\docs-site\\node_modules'),
  e(now - 6 * HOUR, 'r1038', 'manual', 'Temp files', 'quarantine', 512 * MB, 'quarantined', '', 'C:\\Users\\dev\\AppData\\Local\\Temp\\gradle-8.10.2-all'),
  e(now - 6 * HOUR, 'r1038', 'manual', 'Temp files', 'quarantine', 384 * MB, 'quarantined', '', 'C:\\Users\\dev\\AppData\\Local\\Temp\\chocolatey'),
  e(now - 6 * HOUR, 'r1038', 'manual', 'Temp files', 'quarantine', 310 * MB, 'quarantined', '', 'C:\\Users\\dev\\AppData\\Local\\Temp\\WinGet'),
  e(now - 26 * HOUR, 'r1031', 'session', 'Worktree agent-91aa (api)', 'git_worktree_remove', 0, 'skipped', `no longer safe: ${live}`, 'C:\\Users\\dev\\Documents\\Github\\api\\.claude\\worktrees\\agent-91aa', null, { key: 'journal.no_longer_safe', params: { reason: live, reason_key: 'reason.live_session', cwd: 'c:/users/dev/documents/github/api' } }),
  e(now - 30 * HOUR, 'r0990', 'daemon', 'Quarantine run', 'purge', 2.1 * GB, 'purged', '', 'C:\\Users\\dev\\AppData\\Local\\sweep\\quarantine\\r0990'),
  e(now - 52 * HOUR, 'r1017', 'manual', 'uv cache', 'run_tool_cleaner', 0, 'failed', 'exit code: 2', 'C:\\Users\\dev\\AppData\\Local\\uv\\cache', null, { key: 'journal.exit_code', params: { code: '2' } }),
  e(now - (7 * 24 + 30.5) * HOUR, 'r0990', 'manual', 'Temp files', 'quarantine', 2.1 * GB, 'quarantined', '', 'C:\\Users\\dev\\AppData\\Local\\Temp\\android-studio-2024.2.1-windows'),
];

function e(at_ms, run_id, trigger, label, action, bytes, status, detail, path, note = null, detail_text) {
  return { at_ms, run_id, trigger, label, action, bytes: Math.round(bytes), status, detail, detail_text, path, note };
}

let quarantine = [
  { run_id: 'r1041', created_ms: now - 2 * HOUR, bytes: Math.round(3.3 * GB), items: 2, expires_ms: now + 7 * 24 * HOUR - 2 * HOUR, labels: ['node_modules (docs-site)', 'target (cli-tools)'] },
  { run_id: 'r1038', created_ms: now - 6 * HOUR, bytes: Math.round(1206 * MB), items: 3, expires_ms: now + 7 * 24 * HOUR - 6 * HOUR, labels: ['Temp files'] },
];

const leftovers = [
  { pid: 19580, name: 'bun', memory_bytes: 266 * MB, age_secs: 4 * 3600, command: 'bun worker-service.cjs', reason: 'Launcher process no longer exists', reason_text: { key: 'reason.launcher_gone' } },
  { pid: 26204, name: 'node', memory_bytes: 143 * MB, age_secs: 9 * 3600, command: 'node vite.js', reason: 'Launcher process no longer exists', reason_text: { key: 'reason.launcher_gone' } },
  { pid: 31332, name: 'node', memory_bytes: 88 * MB, age_secs: 26 * 3600, command: 'node index.js', reason: 'Launcher exited and its PID was reused', reason_text: { key: 'reason.pid_reused' } },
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
  check_updates: true,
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
  if (name === failing) throw { message: 'another sweep instance is running (lock held on C:\\Users\\dev\\AppData\\Local\\sweep\\sweep.lock); try again when it is done', key: 'error.locked' };
  switch (name) {
    case 'status':
      return { at_ms: now - 4 * 60_000, free_bytes: Math.round(77.5 * GB), total_bytes: Math.round(476 * GB), low_space_alert: false, volume: os === 'windows' ? 'C:' : '', quarantine_days: config.quarantine_days, background_error: backgroundError() };
    case 'report':
      // `clean --apply` saves the scan it acted on, stamped when that scan ended, just before the run.
      return { candidates, elapsed_ms: 2100, scanned_at_ms: now - 0.2 * HOUR - 1_000 };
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
      if (!run) throw { message: `no quarantine run ${args.runId}` };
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
      if (!args.key.trim()) throw { message: 'Paste a Claude API key first' };
      aiKeySaved = true;
      return null;
    case 'clear_ai_key':
      aiKeySaved = false;
      return null;
    case 'ai_opinions':
      if (!config.ai_review) throw { message: 'The AI second opinion is turned off in Settings' };
      if (!aiKeySaved) throw { message: 'No Claude API key is saved in Settings' };
      return candidates
        .filter((c) => c.verdict === 'review')
        .map((c, i) => ({ label: c.label, leaning: leanings[i % 3], why: 'Sample opinion from the preview: no request was sent.' }));
    case 'update_status':
    case 'check_update':
      return updateView();
    case 'install_update':
      // A download long enough to see the progress state.
      await new Promise((r) => setTimeout(r, delay * 10));
      return null;
    case 'restart_app':
      location.reload();
      return null;
    case 'config':
      return config;
    case 'save_config': {
      // Same bounds as `Config::clamped`, so the preview shows the corrected values too.
      const clamp = (key, min, max) => Math.min(max, Math.max(min, Number(args.config[key]) || 0));
      config = {
        ...args.config,
        max_auto_bytes_per_tick_gb: clamp('max_auto_bytes_per_tick_gb', 0, 1_000_000),
        scan_interval_minutes: clamp('scan_interval_minutes', 5, 10_080),
        quarantine_days: clamp('quarantine_days', 1, 3650),
        alert_free_gb: clamp('alert_free_gb', 0, 1_000_000),
        force_free_gb: clamp('force_free_gb', 0, 1_000_000),
        worktree_min_age_days: clamp('worktree_min_age_days', 1, 3650),
        temp_min_age_days: clamp('temp_min_age_days', 1, 3650),
        transcript_min_age_days: clamp('transcript_min_age_days', 1, 3650),
      };
      return config;
    }
    default:
      return null;
  }
}

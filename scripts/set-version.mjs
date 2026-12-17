// Keeps every manifest and both lockfiles on the same version. Called by
// semantic-release (prepare step) so the git tag, `sweep --version`, the app's
// version and the installer name agree.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const version = process.argv[2];
if (!/^\d+\.\d+\.\d+(-[\w.]+)?$/.test(version ?? '')) {
  console.error('Usage: node scripts/set-version.mjs <semver>');
  process.exit(1);
}

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');

// Textual edits keep each file's formatting, so a release commit only changes
// version lines. A pattern that stops matching fails the release before
// anything is written, instead of leaving one file behind on the old version.
const pending = [];
function edit(relPath, replacements) {
  const filePath = path.join(root, relPath);
  let text = fs.readFileSync(filePath, 'utf8');
  for (const [pattern, what] of replacements) {
    if (!pattern.test(text)) {
      console.error(`${relPath}: ${what} not found`);
      process.exit(1);
    }
    text = text.replace(pattern, `$1${version}$2`);
  }
  pending.push([filePath, text]);
}

const tomlSection = (name) =>
  [new RegExp(`(\\[${name.replace('.', '\\.')}\\][^[]*?\\r?\\nversion\\s*=\\s*")[^"]+(")`), `[${name}] version`];
// Two-space indentation is the top level of these files; nested keys sit deeper.
const jsonVersion = [/^(\{[\s\S]*?\n  "version":\s*")[^"]+(")/, 'top-level "version"'];
const lockEntry = (name) =>
  [new RegExp(`(\\[\\[package\\]\\]\\r?\\nname = "${name}"\\r?\\nversion = ")[^"]+(")`), `package ${name}`];

// The crates inherit this version, and depend on each other by path only.
edit('Cargo.toml', [tomlSection('workspace.package')]);
edit('Cargo.lock', ['sweep-actions', 'sweep-cli', 'sweep-core'].map(lockEntry));

edit('app/package.json', [jsonVersion]);
edit('app/src-tauri/tauri.conf.json', [jsonVersion]);
// The shell is its own cargo workspace and locks the two library crates too.
edit('app/src-tauri/Cargo.toml', [tomlSection('package')]);
edit('app/src-tauri/Cargo.lock', ['sweep-actions', 'sweep-app', 'sweep-core'].map(lockEntry));

for (const [filePath, text] of pending) {
  if (filePath.endsWith('.json') && JSON.parse(text).version !== version) {
    console.error(`${path.relative(root, filePath)}: top-level version was not the one replaced`);
    process.exit(1);
  }
}
for (const [filePath, text] of pending) fs.writeFileSync(filePath, text);

console.log(`Version set to ${version}`);

// t() falls back to English for a missing key, so a forgotten translation never fails the build:
// this check is what keeps every locale in step with en.js.
import { readdirSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

// The directory argument only exists to try the check against a scratch copy.
const dir = resolve(process.argv[2] ?? fileURLToPath(new URL('../src/lib/locales/', import.meta.url)));
const load = async (file) => (await import(pathToFileURL(join(dir, file)).href)).default;

// Same pattern t() substitutes; a non-string value gets its own problem line instead of a crash.
const placeholders = (value) => (typeof value === 'string' ? [...new Set([...value.matchAll(/\{(\w+)\}/g)].map((m) => m[1]))].sort().join(', ') : null);

const en = await load('en.js');
const problems = [];
for (const [key, value] of Object.entries(en)) {
  if (typeof value !== 'string') problems.push(`en.js: ${key}: value is not a string`);
}
for (const file of readdirSync(dir).filter((f) => f.endsWith('.js') && f !== 'en.js').sort()) {
  const dict = await load(file);
  for (const key of Object.keys(en)) {
    if (!Object.hasOwn(dict, key)) {
      problems.push(`${file}: ${key}: missing (present in en.js)`);
      continue;
    }
    if (typeof dict[key] !== 'string') {
      problems.push(`${file}: ${key}: value is not a string`);
      continue;
    }
    const expected = placeholders(en[key]);
    const actual = placeholders(dict[key]);
    if (expected !== null && actual !== expected) problems.push(`${file}: ${key}: placeholders {${actual}} differ from en.js {${expected}}`);
  }
  for (const key of Object.keys(dict)) {
    if (!Object.hasOwn(en, key)) problems.push(`${file}: ${key}: extra (not in en.js)`);
  }
}

for (const line of problems) console.error(line);
if (problems.length) {
  console.error(`${problems.length} locale problem(s)`);
  process.exit(1);
}
console.log(`Locales match en.js (${Object.keys(en).length} keys)`);

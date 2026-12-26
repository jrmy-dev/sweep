import en from './locales/en.js';

export const languages = {
  en: 'English',
  fr: 'Français',
  es: 'Español',
  de: 'Deutsch',
  pt: 'Português',
  it: 'Italiano',
  ja: '日本語',
  zh: '简体中文',
};

// English ships in the main bundle as the fallback; every other dictionary is its own chunk.
const loaders = import.meta.glob(['./locales/*.js', '!./locales/en.js'], { import: 'default' });
const STORAGE_KEY = 'sweep.locale';
const supported = (code) => Object.hasOwn(languages, code ?? '');

/** @type {{ locale: string, dict: Record<string, string>, plural: Intl.PluralRules }} */
let active = $state.raw({ locale: 'en', dict: en, plural: new Intl.PluralRules('en') });
let wanted = 'en';

export const locale = () => active.locale;

async function apply(code) {
  wanted = code;
  const dict = /** @type {Record<string, string>} */ (code === 'en' ? en : await loaders[`./locales/${code}.js`]());
  // A slower earlier request must not overwrite a later choice.
  if (wanted !== code) return;
  active = { locale: code, dict, plural: new Intl.PluralRules(code) };
  // The script subtag lets the system pick Simplified Chinese glyphs rather than Japanese ones.
  document.documentElement.lang = code === 'zh' ? 'zh-Hans' : code;
}

export async function setLocale(code) {
  if (!supported(code)) return;
  localStorage.setItem(STORAGE_KEY, code);
  await apply(code);
}

// `override` is not persisted: it only serves one-off renders such as screenshots.
export function initLocale(override) {
  const candidates = [override, localStorage.getItem(STORAGE_KEY), ...navigator.languages.map((tag) => tag.split('-')[0].toLowerCase())];
  return apply(candidates.find(supported) ?? 'en');
}

// With a `count` param, `key` resolves to `key_one` / `key_other` by the locale's plural rule.
export function t(key, params) {
  const { dict, plural } = active;
  const find = (k) => dict[k] ?? en[k];
  let text = find(key);
  if (text === undefined && params?.count !== undefined) text = find(`${key}_${plural.select(params.count)}`) ?? find(`${key}_other`);
  if (text === undefined) return key;
  return params ? text.replace(/\{(\w+)\}/g, (match, name) => params[name] ?? match) : text;
}

// A sentence the backend sends as `{ key, params }` next to its English form, which stays the
// fallback for scans cached by older versions and for keys this build does not know.
export function msg(text, english) {
  if (!text?.key) return english;
  const params = { ...text.params };
  if (params.count !== undefined) params.count = Number(params.count);
  const shown = t(text.key, params);
  return shown === text.key ? english : shown;
}

// An engine sentence with no known key is shown in English, so assistive tech must voice it as English
// (WCAG 3.1.2). Going through msg covers plural keys too.
export const enLang = (text) => (msg(text, null) === null ? 'en' : undefined);

// For values the backend sends (status, trigger, action): unknown ones are shown as received.
export function tr(prefix, value) {
  const key = `${prefix}.${value}`;
  const text = t(key);
  return text === key ? value : text;
}

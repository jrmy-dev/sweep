import { locale, t } from './i18n.svelte.js';

const GB = 1024 ** 3;
const MB = 1024 ** 2;

// Binary units under the decimal names, as Windows Explorer does, at three significant digits.
export function size(bytes) {
  if (bytes >= GB) return { value: sig(bytes / GB), unit: t('unit.gb') };
  if (bytes >= MB) return { value: sig(bytes / MB), unit: t('unit.mb') };
  return { value: number(Math.round(bytes / 1024), 0), unit: t('unit.kb') };
}

function sig(n) {
  return number(n, n >= 100 ? 0 : n >= 10 ? 1 : 2);
}

function number(n, digits) {
  return new Intl.NumberFormat(locale(), { minimumFractionDigits: digits, maximumFractionDigits: digits, useGrouping: false }).format(n);
}

export function sizeText(bytes) {
  const s = size(bytes);
  return `${s.value}\u00a0${s.unit}`;
}

export function ago(ms, now = Date.now()) {
  const s = Math.max(0, Math.round((now - ms) / 1000));
  if (s < 60) return t('time.justNow');
  if (s < 3600) return t('time.minAgo', { n: Math.floor(s / 60) });
  if (s < 86400) return t('time.hAgo', { n: Math.floor(s / 3600) });
  return t('time.dAgo', { n: Math.floor(s / 86400) });
}

export function absolute(ms) {
  return new Date(ms).toLocaleString(locale(), { dateStyle: 'medium', timeStyle: 'short' });
}

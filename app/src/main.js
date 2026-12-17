import '@fontsource-variable/geist';
import '@fontsource-variable/geist-mono';
import './tokens.css';
import { mount } from 'svelte';
import App from './App.svelte';
import { initLocale } from './lib/i18n.svelte.js';

// `?scheme=dark|light` pins the theme regardless of the system setting; used for screenshots.
const params = new URLSearchParams(location.search);
const scheme = params.get('scheme');
if (scheme === 'dark' || scheme === 'light') document.documentElement.style.colorScheme = scheme;

// `?lang=<code>` picks the language for this load only. Awaited so the first paint is already translated.
// A language that fails to load must not leave an empty window: English is always bundled.
await initLocale(params.get('lang')).catch(() => initLocale('en').catch(() => {}));

mount(App, { target: document.getElementById('app') });

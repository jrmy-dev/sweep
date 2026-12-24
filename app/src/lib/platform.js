// Read from the WebView's user agent rather than asked of the shell: only wording and Windows-only controls depend
// on it. `?os=windows|macos|linux` forces it, so the browser preview can show each one.
const forced = new URLSearchParams(globalThis.location?.search).get('os');
const agent = globalThis.navigator?.userAgent ?? '';

export const os = ['windows', 'macos', 'linux'].includes(forced) ? forced : /Windows/.test(agent) ? 'windows' : /Macintosh/.test(agent) ? 'macos' : 'linux';

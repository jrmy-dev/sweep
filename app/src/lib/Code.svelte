<script module>
  // A tooltip shows plain text, where the backticks would only be noise.
  export const plain = (text) => text?.replaceAll('`', '');
</script>

<script>
  import { Check, Copy } from '@lucide/svelte';
  import { locale, t } from './i18n.svelte.js';

  // Engine sentences mark commands and file names with backticks. They are split as text, never parsed as
  // markup: a path or a tool's own message ends up here too.
  let { text = '', copyable = false } = $props();
  const parts = $derived.by(() => {
    const parts = (text ?? '').split('`');
    // An unpaired backtick, which a path may hold, is shown as it is rather than turning the rest into code.
    if (parts.length % 2 === 0) parts.splice(-2, 2, `${parts.at(-2)}\`${parts.at(-1)}`);
    return parts;
  });

  let copied = $state(-1);
  let timer;
  async function copy(part, i) {
    // No clipboard plugin in the shell: the web API either works or the button stays as it was.
    try {
      await navigator.clipboard.writeText(part);
    } catch {
      return;
    }
    copied = i;
    clearTimeout(timer);
    timer = setTimeout(() => (copied = -1), 1500);
  }
  $effect(() => () => clearTimeout(timer));
</script>

<!-- `lang` on the button: the sentence around it may be marked as English while the label is translated. -->
{#each parts as part, i (i)}{#if i % 2}<code class="mono">{part}</code>{#if copyable}<button type="button" class="copy" lang={locale()} onclick={() => copy(part, i)} aria-label={t(copied === i ? 'common.copied' : 'common.copy')} title={t(copied === i ? 'common.copied' : 'common.copy')}>{#if copied === i}<Check size={12} strokeWidth={1.75} />{:else}<Copy size={12} strokeWidth={1.75} />{/if}</button>{/if}{:else}{part}{/if}{/each}

<style>
  /* Inherits the line it sits in: .mono's own line height would change the height of the sentence's lines.
     A long path may break anywhere rather than push the text out of its column. */
  code {
    line-height: inherit;
    overflow-wrap: anywhere;
  }
  /* Sized to the text so the hint's line keeps its height: as tall as the line and pinned to its top, since
     `middle` pushes the line box out by almost a pixel. */
  .copy {
    display: inline-flex;
    vertical-align: top;
    margin-inline-start: 0.25em;
    padding: 2px;
    border: 0;
    border-radius: 4px;
    background: none;
    color: inherit;
    opacity: 0.7;
    cursor: pointer;
  }
  .copy:hover {
    opacity: 1;
  }
</style>

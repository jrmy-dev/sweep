<script module>
  // A tooltip shows plain text, where the backticks would only be noise.
  export const plain = (text) => text?.replaceAll('`', '');
</script>

<script>
  // Engine sentences mark commands and file names with backticks. They are split as text, never parsed as
  // markup: a path or a tool's own message ends up here too.
  let { text = '' } = $props();
  const parts = $derived.by(() => {
    const parts = (text ?? '').split('`');
    // An unpaired backtick, which a path may hold, is shown as it is rather than turning the rest into code.
    if (parts.length % 2 === 0) parts.splice(-2, 2, `${parts.at(-2)}\`${parts.at(-1)}`);
    return parts;
  });
</script>

{#each parts as part, i (i)}{#if i % 2}<code class="mono">{part}</code>{:else}{part}{/if}{/each}

<style>
  /* Inherits the line it sits in: .mono's own line height would change the height of the sentence's lines.
     A long path may break anywhere rather than push the text out of its column. */
  code {
    line-height: inherit;
    overflow-wrap: anywhere;
  }
</style>

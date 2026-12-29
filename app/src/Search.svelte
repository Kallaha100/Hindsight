<script>
  // Box for finding clips by name or date.
  import Icon from './Icon.svelte'
  let { value = $bindable(''), el = $bindable() } = $props()
  function keys(e) { if (e.key === 'Escape' && value) { value = ''; e.preventDefault(); e.stopPropagation() } }
</script>
<span class="search"><Icon name="search" size={16} /><input type="text" bind:this={el} bind:value onkeydown={keys} placeholder="Name or date" aria-label="Search clips by name or date" title="For example: yesterday, 24 dec, 24/12 or friday" maxlength="60" spellcheck="false" />{#if value}<button class="plain" aria-label="Clear search" title="Clear" onclick={() => { value = ''; el.focus() }}><Icon name="close" size={14} /></button>{/if}</span>
<style>
  .search { position: relative; display: inline-flex; align-items: center; flex: 0 1 210px; min-width: 130px; } .search > :global(svg) { position: absolute; left: 11px; color: var(--soft); pointer-events: none; }
  input { width: 100%; padding: 7px 32px 7px 34px !important; } button { position: absolute; right: 4px; padding: 0; width: 28px; height: 28px; }
</style>

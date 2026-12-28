<script>
  // Each is a little under the real limit, because apps count megabytes differently.
  let { value, change } = $props()
  const presets = [[9, 'Older 10 MB limits'], [19, 'Discord free'], [49, 'Discord Nitro Basic'], [499, 'Discord Nitro']]
  let other = $state(false)
  const custom = $derived(other || !presets.some(([v]) => v === value))
  function pick(e) {
    if (e.target.value === 'other') { other = true; return }
    other = false; change(+e.target.value)
  }
  function type(e) {
    const v = Math.round(+e.target.value)
    if (v >= 2 && v <= 2000) { if (v !== value) change(v) } else e.target.value = value
  }
</script>
<span class="limit">
  {#if custom}<input type="number" min="2" max="2000" {value} onchange={type} onkeydown={(e) => e.key === 'Enter' && e.target.blur()} aria-label="Size limit in MB" /> MB{/if}
  <select onchange={pick} aria-label="Size limit">
    {#each presets as [v, name]}<option value={v} selected={!custom && v === value}>{v} MB, {name}</option>{/each}
    <option value="other" selected={custom}>Other size</option>
  </select>
</span>
<style>
  .limit { display: flex; align-items: center; gap: 8px; min-width: 0; }
  input { font: inherit; width: 76px; color: var(--text); background: var(--bg); border: 1px solid var(--line); border-radius: 8px; padding: 7px 8px; }
</style>

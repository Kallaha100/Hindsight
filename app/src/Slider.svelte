<script>
  let { label, value, min = 0, max, step, show = (v) => v, change, done } = $props()
</script>
<label><span class="t">{label}</span><span class="v">{show(value)}</span>
  <input type="range" {min} {max} {step} {value} aria-valuetext={String(show(value))} style="--p:{((value - min) / (max - min)) * 100}%" oninput={(e) => change(+e.target.value)} onchange={() => done?.()} /></label>
<style>
  label { display: grid; grid-template-columns: 1fr auto; gap: 1px 8px; font-size: 14px; }
  .t { color: var(--soft); } .v { font-variant-numeric: tabular-nums; font-weight: 600; } input { grid-column: 1 / -1; width: 100%; }
</style>

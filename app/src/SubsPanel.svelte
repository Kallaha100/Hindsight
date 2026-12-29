<script>
  // How subtitles look, and what they say. Used by the editor and the compilation.
  import Icon from './Icon.svelte'
  import Slider from './Slider.svelte'
  import { WHO, COLORS } from './subs.js'
  /// `list` has { id, who, text, at }. `chosen` and `spoken` are ids.
  let { list, look, chosen, spoken, pick, say, speaker, remove, add, set, done, again = null } = $props()
  const speakers = $derived(['you', 'friends', 'other'].filter((w) => list.some((x) => x.who === w)))
  /// The line being spoken stays in view.
  function follow(el, id) { const go = (v) => { if (v === spoken || v === chosen) el.scrollIntoView({ block: 'nearest' }) }; $effect(() => go(id())) }
  const clock = (t) => `${Math.floor(t / 60)}:${(t % 60).toFixed(1).padStart(4, '0')}`
</script>
<div class="props"><div class="ph"><h3>Subtitles</h3><button class="plain square" aria-label="Done" title="Done" onclick={done}><Icon name="check" /></button></div>
  <div class="seg" role="group" aria-label="Look">{#each [['lines', 'Lines'], ['words', 'Word by word']] as [k, name]}<button aria-pressed={look.mode === k} onclick={() => { if (look.mode !== k) set('mode', k) }}>{name}</button>{/each}</div>
  <Slider label="Size" min={0.03} max={0.12} step={0.0025} value={look.size} show={(v) => (v * 100).toFixed(1).replace('.0', '') + '%'} change={(v) => set('size', v, 'size')} />
  {#each speakers as w}<div class="who"><span>{WHO[w]}</span><div class="swatches" role="group" aria-label="{WHO[w]} colour">{#each COLORS as [v, name]}<button style="background:{v}" aria-label={name} title={name} aria-pressed={look[w] === v} onclick={() => set(w, v)}></button>{/each}</div></div>{/each}
  <p class="soft">Drag them on the picture to move them.</p>
  <div class="lines">
    {#each list as x (x.id)}
      <div class={['line', { on: chosen === x.id, now: spoken === x.id }]} use:follow={() => x.id} style="--c:{look[x.who]}">
        <span class="soft">{clock(x.at)}</span>
        <textarea rows={Math.max(1, Math.ceil(x.text.length / 25))} value={x.text} aria-label="Subtitle at {clock(x.at)}" onfocus={() => pick(x.id)} oninput={(e) => say(x.id, e.target.value)} onkeydown={(e) => { if (e.key === 'Enter') { e.preventDefault(); e.target.closest('.line').nextElementSibling?.querySelector('textarea')?.focus() } }}></textarea>
        {#if chosen === x.id}<select aria-label="Who says it" value={x.who} onchange={(e) => speaker(x.id, e.target.value)}>{#each Object.entries(WHO) as [k, name]}<option value={k}>{name}</option>{/each}</select>
          <button class="plain square" aria-label="Delete subtitle" title="Delete" onclick={remove}><Icon name="trash" size={16} /></button>{/if}
      </div>
    {/each}
  </div>
  <button class="more" onclick={add}><Icon name="plus" size={16} />Add one here</button>
  {#if again}<button class="more" onclick={again}><Icon name="subs" size={16} />Make them again</button>{/if}
</div>
<style>
  .props { border-top: 1px solid var(--line); margin-top: 10px; padding: 12px 4px 4px; display: grid; grid-template-columns: minmax(0, 1fr); gap: 12px; } p { font-size: 13px; line-height: 1.4; } .more { background: var(--bg); }
  .ph { display: flex; justify-content: space-between; align-items: center; } .ph .square { width: 32px; height: 32px; }
  .seg { display: flex; padding: 3px; gap: 2px; background: var(--bg); border-radius: 10px; } .seg button { flex: 1; background: none; border-color: transparent; color: var(--soft); padding: 4px; font-size: 14px; border-radius: 7px; } .seg [aria-pressed='true'] { background: #3a3e47; color: var(--text); }
  .who { display: flex; justify-content: space-between; align-items: center; font-size: 14px; color: var(--soft); } .swatches { display: flex; gap: 7px; padding: 2px; } .swatches button { width: 18px; height: 18px; padding: 0; border-radius: 50%; } .swatches [aria-pressed='true'] { outline: 2px solid var(--text); outline-offset: 2px; }
  .lines { display: grid; gap: 4px; }
  .line { display: grid; grid-template-columns: 44px minmax(0, 1fr); align-items: start; gap: 4px 6px; padding: 4px; border-radius: 8px; border-left: 3px solid var(--c); } .line.now, .line.on { background: var(--hover); }
  .line > span { font-size: 12px; font-variant-numeric: tabular-nums; padding-top: 6px; }
  textarea { font: inherit; color: var(--text); background: none; border: 1px solid transparent; border-radius: 8px; resize: none; width: 100%; padding: 4px 8px; font-size: 14px; line-height: 1.35; } textarea:hover, textarea:focus { background: var(--bg); border-color: var(--line); }
  .line select { grid-column: 2; grid-row: 2; font-size: 13px; padding: 3px 6px; margin-right: 40px; } .line button { grid-column: 2; grid-row: 2; justify-self: end; width: 30px; height: 30px; }
</style>

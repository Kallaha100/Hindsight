<script>
  // Quality, size and place of the finished compilation.
  import { invoke } from '@tauri-apps/api/core'
  import { call, note } from './store.svelte.js'
  import { c, playing, waiting } from './comp.svelte.js'
  import Icon from './Icon.svelte'
  let { order, total, fresh } = $props()
  let el, to = $state(null), bytes = $state(0), phase = $state('ask'), stop = false
  const SIZES = [720, 1080, 1440, 2160], out = $derived(c.p.out)
  // As sharp and smooth as the best video in it, until something else is chosen.
  const best = $derived(Math.max(0, ...c.p.items.map((i) => Math.min(playing(i).width, playing(i).height)))), quick = $derived(c.p.items.some((i) => playing(i).fps > 31))
  const height = $derived(out.height || (SIZES.findLast((v) => v <= best + 8) ?? 720)), fps = $derived(out.fps || (quick ? 60 : 30))
  const size = $derived.by(() => { const w = Math.round((height * 16) / 9) & ~1; return c.p.shape === 'tall' ? [height, w] : [w, height] })
  $effect(() => { invoke('comp_size', { width: size[0], height: size[1], fps, quality: out.quality, seconds: total }).then((b) => (bytes = b), () => {}) })
  export async function show() { phase = 'ask'; el.showModal(); to = await call('comp_save_to', { title: c.p.title, ask: false }) }
  async function change() { to = (await call('comp_save_to', { title: c.p.title, ask: true })) ?? to }
  async function save() {
    phase = 'draw'; stop = false; c.step.save = 0
    try {
      const o = await order(...size, () => stop)
      phase = 'save'
      to = await invoke('comp_save', { order: { ...o, width: size[0], height: size[1], fps, fill: c.p.fill, quality: out.quality } })
      phase = 'done'
    } catch (e) { if (e !== 'Cancelled') note(String(e), true); phase = 'ask' }
    delete c.step.save
  }
  const busy = $derived(phase === 'draw' || phase === 'save')
  const big = $derived(bytes >= 1e9 ? (bytes / 1e9).toFixed(1) + ' GB' : Math.max(1, Math.round(bytes / 1e6)) + ' MB')
</script>
<dialog bind:this={el} oncancel={(e) => busy && e.preventDefault()} onclick={(e) => e.target === el && !busy && el.close()}>
  <div class="box">
    {#if phase === 'done'}
      <h2>Your compilation is saved</h2><p class="soft path">{to}</p>
      <footer><button class="plain" onclick={() => { el.close(); fresh() }}>Start a new one</button><button onclick={() => el.close()}>Close</button><button class="main" onclick={() => call('comp_show')}><Icon name="folder" />Show in folder</button></footer>
    {:else if busy}
      <h2>Saving your compilation</h2><div class="track"><i style="width:{(c.step.save ?? 0) * 100}%"></i></div>
      <p class="soft">{phase === 'draw' ? 'Drawing text and subtitles' : `${Math.round((c.step.save ?? 0) * 100)}%`}</p>
      <footer><button onclick={() => { stop = true; call('comp_cancel', { kind: 'save' }) }}>Cancel</button></footer>
    {:else}
      <header><h2>Save your compilation</h2><button class="plain square" aria-label="Close" onclick={() => el.close()}><Icon name="close" /></button></header>
      <div class="row"><span>Quality</span><div class="seg" role="group" aria-label="Quality">{#each [[1.5, 'High'], [3, 'Very high']] as [v, name]}<button aria-pressed={out.quality === v} onclick={() => (out.quality = v)}>{name}</button>{/each}</div></div>
      <label class="row"><span>Resolution</span><select value={height} onchange={(e) => (out.height = +e.target.value)}>{#each SIZES as v}<option value={v}>{v === 2160 ? '4K' : v + 'p'}{v === (SIZES.findLast((x) => x <= best + 8) ?? 720) ? ', same as your videos' : ''}</option>{/each}</select></label>
      <div class="row"><span>Frames per second</span><div class="seg" role="group" aria-label="Frames per second">{#each [30, 60] as v}<button aria-pressed={fps === v} onclick={() => (out.fps = v)}>{v}</button>{/each}</div></div>
      <div class="row"><span>Save to<small class="path">{to ?? ''}</small></span><button onclick={change}><Icon name="folder" />Change</button></div>
      <footer><span class="soft">About {big}</span><button onclick={() => el.close()}>Cancel</button><button class="main" onclick={save} disabled={!to || waiting()}><Icon name="save" />{waiting() ? 'Finishing your edits' : 'Save'}</button></footer>
    {/if}
  </div>
</dialog>
<style>
  dialog { border: 0; padding: 0; background: var(--raised); color: var(--text); border-radius: 14px; width: min(500px, 92vw); } dialog::backdrop { background: #0b0c0ed0; } dialog:focus-visible { outline: 0; }
  .box { padding: 22px 24px 24px; display: grid; grid-template-columns: minmax(0, 1fr); gap: 14px; } header { display: flex; justify-content: space-between; align-items: center; margin-right: -8px; }
  .row { display: flex; align-items: center; justify-content: space-between; gap: 16px; min-height: 38px; font-weight: 600; } .row > span { min-width: 0; } .row > button { background: var(--bg); }
  small { display: block; font-weight: 400; color: var(--soft); font-size: 13px; } .path { overflow-wrap: anywhere; user-select: text; }
  .seg { display: flex; padding: 3px; gap: 2px; background: var(--bg); border-radius: 10px; flex: none; } .seg button { background: none; border-color: transparent; color: var(--soft); padding: 4px 14px; border-radius: 7px; } .seg [aria-pressed='true'] { background: #3a3e47; color: var(--text); }
  footer { display: flex; justify-content: flex-end; align-items: center; gap: 10px; margin-top: 8px; } footer .soft, footer .plain { margin-right: auto; }
  .track { height: 8px; border-radius: 4px; background: var(--line); overflow: hidden; } .track i { display: block; height: 100%; background: var(--hot); }
</style>

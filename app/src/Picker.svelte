<script>
  // Choosing one or more of your clips.
  import { s, src, time } from './store.svelte.js'
  import Icon from './Icon.svelte'
  let { add } = $props()
  let el, chosen = $state([]), last = null
  export function show() { chosen = []; last = null; el.showModal() }
  function toggle(e, f) {
    const all = s.clips.map((c) => c.file), a = all.indexOf(last), b = all.indexOf(f)
    if (e.shiftKey && a >= 0) chosen = [...new Set([...chosen, ...all.slice(Math.min(a, b), Math.max(a, b) + 1)])]
    else chosen = chosen.includes(f) ? chosen.filter((x) => x !== f) : [...chosen, f]
    last = f
  }
  /// In the order they were clicked.
  function done() { el.close(); add(chosen.map((f) => s.clips.find((c) => c.file === f)).filter(Boolean)) }
</script>
<dialog bind:this={el} onclick={(e) => e.target === el && el.close()}>
  <div class="pick">
    <header><h2>Add clips</h2><button class="plain square" aria-label="Close" onclick={() => el.close()}><Icon name="close" /></button></header>
    {#if s.clips.length}
      <div class="grid">{#each s.clips as c (c.file)}{@const n = chosen.indexOf(c.file)}
        <button class={{ on: n >= 0 }} aria-pressed={n >= 0} onclick={(e) => toggle(e, c.file)}><span class="pic">{#if c.thumb}<img src={src(c.thumb)} alt="" loading="lazy" />{/if}<b>{time(c.seconds)}</b>{#if n >= 0}<i>{n + 1}</i>{/if}</span>
          <span class="name">{c.title}</span><span class="soft">{new Date(c.created).toLocaleString(undefined, { day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit' })}{c.edited ? ', edited' : ''}</span></button>{/each}</div>
    {:else}<p class="soft">You have no clips yet. Press {s.config.hotkey} in a game to save one.</p>{/if}
    <footer><button class="plain" onclick={() => (chosen = chosen.length === s.clips.length ? [] : s.clips.map((c) => c.file))} disabled={!s.clips.length}>{chosen.length && chosen.length === s.clips.length ? 'Select none' : 'Select all'}</button>
      <button onclick={() => el.close()}>Cancel</button><button class="main" disabled={!chosen.length} onclick={done}><Icon name="plus" />{chosen.length > 1 ? `Add ${chosen.length} clips` : 'Add clip'}</button></footer>
  </div>
</dialog>
<style>
  dialog { border: 0; padding: 0; background: var(--raised); color: var(--text); border-radius: 14px; width: min(860px, 92vw); } dialog::backdrop { background: #0b0c0ed0; } dialog:focus-visible { outline: 0; }
  .pick { padding: 20px; } header { display: flex; justify-content: space-between; align-items: center; margin-bottom: 14px; } footer { display: flex; justify-content: flex-end; gap: 10px; margin-top: 16px; } footer .plain { margin-right: auto; }
  .grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(170px, 1fr)); gap: 12px; max-height: 58vh; overflow-y: auto; padding: 4px; }
  .grid button { text-align: left; padding: 6px; display: flex; flex-direction: column; align-items: stretch; gap: 0; background: none; border-color: transparent; min-width: 0; font-weight: 400; }
  .pic { position: relative; aspect-ratio: 16/9; background: #000; border-radius: 8px; overflow: hidden; margin-bottom: 6px; } .pic img { width: 100%; height: 100%; object-fit: contain; display: block; } .on .pic { outline: 3px solid var(--hot); }
  .pic b { position: absolute; right: 6px; bottom: 6px; background: #17181ce0; padding: 0 6px; border-radius: 5px; font-size: 12px; } .pic i { position: absolute; left: 6px; top: 6px; min-width: 24px; height: 24px; padding: 0 6px; display: grid; place-items: center; border-radius: 7px; background: var(--hot); color: var(--hot-ink); font-style: normal; font-weight: 600; font-size: 14px; }
  .name { font-weight: 600; font-size: 14px; } .name, .soft { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; } .soft { font-size: 13px; }
</style>

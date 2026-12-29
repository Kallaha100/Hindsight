<script>
  import { listen } from '@tauri-apps/api/event'
  import { onMount } from 'svelte'
  import { s, call, src, time, loadClips, note } from './store.svelte.js'
  import Lanes from './Lanes.svelte'
  import Icon from './Icon.svelte'
  import Search from './Search.svelte'
  import { matches } from './search.js'
  const when = (d) => new Date(d).toLocaleString(undefined, { day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit' })
  // ---- selecting and deleting ----
  let mode = $state(null) // null, 'select' or 'cleanup'
  let picked = $state([]) // files
  let age = $state(0) // days, for the cleanup
  let last = null // for Shift + click
  let ask = $state(), doomed = $state([]), working = $state(false)
  const AGES = [[0, 'Any age'], [1, 'Older than a day'], [7, 'Older than a week'], [30, 'Older than a month']]
  const idle = $derived(s.clips.filter((c) => !c.used && Date.now() - new Date(c.created) >= age * 86400000))
  let query = $state(''), finder = $state()
  const list = $derived((mode === 'cleanup' ? idle : s.clips).filter((c) => matches(c, query)))
  const chosen = $derived(list.filter((c) => picked.includes(c.file)))
  const size = (l) => { const mb = l.reduce((a, c) => a + c.bytes, 0) / 1e6; return mb >= 1000 ? (mb / 1000).toFixed(1) + ' GB' : Math.max(1, Math.round(mb)) + ' MB' }
  const clips = (n) => `${n} ${n === 1 ? 'clip' : 'clips'}`
  function enter(m) { mode = m; last = null; picked = m === 'cleanup' ? list.map((c) => c.file) : [] }
  function toggle(c, range) {
    mode ??= 'select'
    const i = list.findIndex((x) => x.file === c.file), from = range && last ? list.findIndex((x) => x.file === last) : -1
    if (from >= 0) picked = [...new Set([...picked, ...list.slice(Math.min(i, from), Math.max(i, from) + 1).map((x) => x.file)])]
    else picked = picked.includes(c.file) ? picked.filter((f) => f !== c.file) : [...picked, c.file]
    last = c.file
  }
  const all = () => (picked = chosen.length === list.length ? [] : list.map((c) => c.file))
  function confirm(l) { if (l.length) { doomed = l; ask.showModal() } }
  async function remove() {
    const files = doomed.map((c) => c.file)
    working = true
    try { const n = await call('delete_clips', { files }); note(`${clips(n)} moved to the Recycle Bin`); mode = null } catch {}
    working = false; ask.close(); await loadClips()
    picked = picked.filter((f) => s.clips.some((c) => c.file === f))
  }
  // ---- combining older clips ----
  let merge = $state(), merging = $state(null) // how far it is, while it runs
  onMount(() => { const un = listen('combining', (e) => { if (merging !== null) merging = e.payload }); return () => un.then((f) => f()) })
  async function combine() {
    merging = 0
    try {
      const r = await call('combine_clips')
      if (r) {
        const also = [r.editing && `${clips(r.editing)} you're editing ${r.editing === 1 ? 'was' : 'were'} left alone.`, r.unsure && `${r.unsure === 1 ? 'One pair' : `${r.unsure} pairs`} may overlap, but the picture and sound couldn't prove it.`, r.left && `${clips(r.left)} couldn't be moved to the Recycle Bin.`].filter(Boolean)
        note([r.made ? `${r.from} clips became ${r.made}.` : 'No clips were combined.', ...also].join(' '), also.length > 0)
      }
    } catch {}
    merging = null; merge?.close(); await loadClips()
  }
  function keys(e) {
    if (ask?.open || merge?.open) return
    if (e.ctrlKey && e.key.toLowerCase() === 'f' && finder) { e.preventDefault(); finder.focus(); finder.select(); return }
    if (/^(INPUT|SELECT)$/.test(e.target.tagName)) return
    if (e.key === 'Escape' && mode) mode = null
    else if (e.key === 'Escape' && query) query = ''
    else if (e.key === 'Delete' && mode) confirm(chosen)
    else if (e.ctrlKey && e.key.toLowerCase() === 'a' && list.length) { mode ??= 'select'; picked = list.map((c) => c.file) }
    else return
    e.preventDefault()
  }
</script>

<svelte:window onkeydown={keys} />
<section class="now">
  <div class="top">
    <div>
      <h2>{s.paused ? 'Recording is paused' : `Press ${s.config.hotkey} to keep the last ${s.config.buffer_secs} seconds`}</h2>
      <p class="soft">{s.paused ? 'Nothing is being recorded.' : s.config.mode === 'game' ? 'Only your game is recorded, never the rest of your screen.' : 'Everything on your screen is included.'}</p>
    </div>
    <button class="main" disabled={s.saving || s.paused || s.status.buffered < 1} onclick={() => call('save_clip')}><Icon name="save" />{s.saving ? 'Saving' : 'Save clip'}</button>
  </div>
  <Lanes seconds={s.config.buffer_secs} />
</section>

{#if mode}
  <div class="head bar">
    <h2>{mode === 'cleanup' ? `${clips(list.length)} you haven't edited` : 'Select clips'}</h2>
    {#if mode === 'cleanup'}<select aria-label="Age" value={age} onchange={(e) => { age = +e.target.value; enter('cleanup') }}>{#each AGES as [d, name]}<option value={d}>{name}</option>{/each}</select>{/if}
    <Search bind:value={query} bind:el={finder} />
    <span class="grow soft">{chosen.length ? `${chosen.length} selected, ${size(chosen)}` : 'None selected'}</span>
    <button class="plain" disabled={!list.length} onclick={all}>{list.length && chosen.length === list.length ? 'Select none' : 'Select all'}</button>
    <button onclick={() => (mode = null)}>Cancel</button>
    <button class="main" disabled={!chosen.length} onclick={() => confirm(chosen)}><Icon name="trash" />Delete</button>
  </div>
{:else}
  <div class="head"><h2>Your clips</h2><span class="grow soft">{query.trim() ? `${list.length} of ${clips(s.clips.length)}` : s.clips.length ? `${clips(s.clips.length)}, ${size(s.clips)}` : ''}</span>
    {#if s.clips.length > 1 || query}<Search bind:value={query} bind:el={finder} />{/if}
    {#if s.clips.length > 1}<button class="plain" onclick={() => merge.showModal()} title="Make one clip of clips that overlap"><Icon name="comp" />Combine</button>{/if}
    {#if s.clips.length}<button class="plain" onclick={() => enter('cleanup')} title="Find clips you never edited"><Icon name="sparkle" />Clean up</button><button class="plain" onclick={() => enter('select')}><Icon name="select" />Select</button>{/if}
    <button class="plain" onclick={() => call('reveal', { file: null })}><Icon name="folder" />Open folder</button></div>
{/if}
{#if list.length}
  <div class={['grid', mode && 'picking']}>
    {#each list as c (c.file)}
      {@const on = !!mode && picked.includes(c.file)}
      <div class={['cell', { on }]}>
        <button class="clip" aria-pressed={mode ? on : undefined} onclick={(e) => (mode || e.ctrlKey || e.shiftKey ? toggle(c, e.shiftKey) : (s.editing = c))}>
          <span class="pic">{#if c.thumb}<img src={src(c.thumb)} alt="" loading="lazy" />{/if}<i><Icon name="edit" size={22} /></i><b>{time(c.seconds)}</b>{#if c.edited}<em>Edit started</em>{/if}</span>
          <span class="title">{c.title}</span><span class="soft">{when(c.created)}, {size([c])}</span>
        </button>
        <button class="mark" tabindex={mode ? -1 : 0} aria-label="Select {c.title}" title="Select" onclick={(e) => toggle(c, e.shiftKey)}>{#if on}<Icon name="check" size={16} />{/if}</button>
        {#if !mode}<button class="square bin" aria-label="Delete {c.title}" title="Delete" onclick={() => confirm([c])}><Icon name="trash" /></button>{/if}
      </div>
    {/each}
  </div>
{:else if query.trim() && s.clips.length}
  <p class="soft empty">No clips match “{query.trim()}”. You can search for a name, or for a date like “yesterday”, “24 dec” or “friday”.</p>
{:else if mode === 'cleanup'}
  <p class="soft empty">{age ? 'No unedited clips are that old.' : 'Nothing to clean up. You have edited every clip.'}</p>
{:else}
  <p class="soft empty">No clips yet. When something good happens, press <kbd>{s.config.hotkey}</kbd> and it shows up here.</p>
{/if}

<dialog class="ask" bind:this={ask} oncancel={(e) => working && e.preventDefault()}>
  <h2>{doomed.length === 1 ? 'Delete this clip?' : `Delete ${doomed.length} clips?`}</h2>
  <p class="soft">{doomed.length === 1 ? `“${doomed[0].title}” goes` : 'They go'} to the Recycle Bin, so you can still get {doomed.length === 1 ? 'it' : 'them'} back. Emptying it frees {doomed.length ? size(doomed) : ''}.</p>
  <div><button disabled={working} onclick={() => ask.close()}>Keep</button><button class="main" disabled={working} onclick={remove}><Icon name="trash" />{working ? 'Deleting' : 'Delete'}</button></div>
</dialog>

<dialog class="ask" bind:this={merge} oncancel={(e) => merging !== null && e.preventDefault()}>
  <h2>Combine clips that overlap?</h2>
  <p class="soft">Looks through your saved clips and makes one longer clip wherever one continues another, without repeats. The clips it was made from go to the Recycle Bin. Clips you've started editing are left alone.</p>
  {#if merging !== null}<progress value={merging}></progress>{/if}
  <div><button onclick={() => (merging === null ? merge.close() : call('cancel_combine'))}>Cancel</button><button class="main" disabled={merging !== null} onclick={combine}><Icon name="comp" />{merging === null ? 'Combine' : 'Combining'}</button></div>
</dialog>

<style>
  progress { width: 100%; margin: -6px 0 18px; accent-color: var(--hot); }
  .cell { position: relative; min-width: 0; display: grid; }
  .mark, .bin { position: absolute; top: 8px; opacity: 0; background: #17181cd0; border-color: transparent; }
  .mark { left: 8px; width: 26px; height: 26px; padding: 0; border-radius: 7px; border: 2px solid var(--text); } .bin { right: 8px; width: 34px; height: 34px; }
  .cell:hover :is(.mark, .bin), .mark:focus-visible, .bin:focus-visible, .picking .mark { opacity: 1; }
  .on .mark, .on .mark:hover:not(:disabled) { background: var(--hot); border-color: var(--hot); color: var(--hot-ink); }
  .on .pic { outline: 3px solid var(--hot); } .picking .pic i { display: none; } .picking .cell:not(.on) .pic { opacity: 0.6; }
  .bar { position: sticky; top: -8px; z-index: 5; background: var(--bg); padding: 10px 0; margin-block: 20px 4px; }
  .ask { width: min(420px, 90vw); padding: 24px; } .ask p { margin: 8px 0 20px; } .ask div { display: flex; justify-content: flex-end; gap: 10px; }
  .now { background: var(--raised); border-radius: 14px; padding: 22px 24px 16px; }
  .top { display: flex; justify-content: space-between; align-items: center; gap: 24px; margin-bottom: 18px; }
  .top button { flex: none; padding: 10px 22px; }
  .head { display: flex; gap: 10px; align-items: center; flex-wrap: wrap; margin: 30px 0 14px; }
  .grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(230px, 1fr)); gap: 22px 18px; }
  .clip { all: unset; cursor: pointer; display: flex; flex-direction: column; border-radius: 10px; min-width: 0; }
  .clip:focus-visible { outline: 2px solid var(--text); outline-offset: 4px; }
  .pic { position: relative; aspect-ratio: 16/9; background: var(--raised); border-radius: 10px; overflow: hidden; margin-bottom: 8px; }
  .pic img { width: 100%; height: 100%; object-fit: contain; display: block; transition: transform 0.25s; }
  .clip:hover img { transform: scale(1.03); }
  .pic b { position: absolute; right: 8px; bottom: 8px; background: #17181ce0; padding: 0 7px; border-radius: 5px; font-size: 13px; font-variant-numeric: tabular-nums; }
  .pic em { position: absolute; left: 8px; bottom: 8px; background: var(--hot); color: var(--hot-ink); padding: 0 7px; border-radius: 5px; font-size: 13px; font-style: normal; font-weight: 600; }
  .pic i { position: absolute; inset: 0; margin: auto; width: 48px; height: 48px; border-radius: 50%; background: #17181cd0; display: grid; place-items: center; opacity: 0; transition: opacity 0.15s; } .clip:hover i, .clip:focus-visible i { opacity: 1; }
  .title { font-weight: 600; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .clip .soft { font-size: 13px; }
  .empty { padding: 30px 0; }
  dialog { border: 0; padding: 0; background: var(--raised); color: var(--text); border-radius: 14px; width: min(960px, 92vw); overflow: hidden; }
  dialog:focus-visible { outline: 0; }
  dialog::backdrop { background: #0b0c0ed0; }
  .grow { flex: 1; }
</style>

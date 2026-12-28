<script>
  import { s, call, src, time, loadClips, note } from './store.svelte.js'
  import Lanes from './Lanes.svelte'
  import Icon from './Icon.svelte'
  let open = $state(null)
  let dialog = $state()
  let asking = $state(false)
  const when = (d) => new Date(d).toLocaleString(undefined, { day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit' })
  const show = (c) => { open = c; asking = false; dialog.showModal() }
  async function remove() {
    const file = open.file
    dialog.close() // lets go of the video file first
    await new Promise((r) => setTimeout(r, 150))
    await call('delete_clip', { file })
    await loadClips(); note('Clip moved to the Recycle Bin')
  }
</script>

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

<div class="head"><h2>Your clips</h2><button class="plain" onclick={() => call('reveal', { file: null })}><Icon name="folder" />Open folder</button></div>
{#if s.clips.length}
  <div class="grid">
    {#each s.clips as c (c.file)}
      <button class="clip" onclick={() => show(c)}>
        <span class="pic">{#if c.thumb}<img src={src(c.thumb)} alt="" loading="lazy" />{/if}<i><Icon name="play" size={22} /></i><b>{time(c.seconds)}</b>{#if c.edited}<em>Edit started</em>{/if}</span>
        <span class="title">{c.title}</span><span class="soft">{when(c.created)}</span>
      </button>
    {/each}
  </div>
{:else}
  <p class="soft empty">No clips yet. When something good happens, press <kbd>{s.config.hotkey}</kbd> and it shows up here.</p>
{/if}

<dialog bind:this={dialog} onclose={() => (open = null)} onclick={(e) => e.target === dialog && dialog.close()}>
  {#if open}
    <div class="sheet">
      <button class="square x" aria-label="Close" title="Close" onclick={() => dialog.close()}><Icon name="close" /></button>
      <!-- svelte-ignore a11y_media_has_caption -->
      <video src={src(open.file)} controls autoplay></video>
      <div class="info">
        <div class="grow"><h2>{open.title}</h2><p class="soft">{when(open.created)}, {open.width}×{open.height} at {open.fps} fps</p></div>
        {#if asking}
          <span>Move to the Recycle Bin?</span><button onclick={() => (asking = false)}>Keep</button><button class="main" onclick={remove}>Delete</button>
        {:else}
          <button class="plain" onclick={() => (asking = true)}><Icon name="trash" />Delete</button><button onclick={() => call('reveal', { file: open.file })}><Icon name="folder" />Show in folder</button><button onclick={() => { const c = open; dialog.close(); s.editing = c }}><Icon name="edit" />{open.edited ? 'Continue editing' : 'Edit'}</button><button class="main" onclick={() => call('share', { file: open.file }).then(() => dialog.close())}><Icon name="share" />{open.edited ? 'Share full clip' : 'Share'}</button>
        {/if}
      </div>
      {#if open.tracks.length}<p class="tracks"><span class="soft">Separate tracks:</span> {#each open.tracks as t}<span style="color: var(--{t.kind})">{t.name}</span>{/each}</p>{/if}
    </div>
  {/if}
</dialog>

<style>
  .now { background: var(--raised); border-radius: 14px; padding: 22px 24px 16px; }
  .top { display: flex; justify-content: space-between; align-items: center; gap: 24px; margin-bottom: 18px; }
  .top button { flex: none; padding: 10px 22px; }
  .head { display: flex; justify-content: space-between; align-items: center; margin: 30px 0 14px; }
  .grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(230px, 1fr)); gap: 22px 18px; }
  .clip { all: unset; cursor: pointer; display: flex; flex-direction: column; border-radius: 10px; min-width: 0; }
  .clip:focus-visible { outline: 2px solid var(--text); outline-offset: 4px; }
  .pic { position: relative; aspect-ratio: 16/9; background: var(--raised); border-radius: 10px; overflow: hidden; margin-bottom: 8px; }
  .pic img { width: 100%; height: 100%; object-fit: contain; display: block; transition: transform 0.25s; }
  .clip:hover img { transform: scale(1.03); }
  .pic b { position: absolute; right: 8px; bottom: 8px; background: #17181ce0; padding: 0 7px; border-radius: 5px; font-size: 13px; font-variant-numeric: tabular-nums; }
  .pic em { position: absolute; left: 8px; bottom: 8px; background: var(--hot); color: var(--hot-ink); padding: 0 7px; border-radius: 5px; font-size: 13px; font-style: normal; font-weight: 600; }
  .pic i { position: absolute; inset: 0; margin: auto; width: 48px; height: 48px; border-radius: 50%; background: #17181cd0; display: grid; place-items: center; opacity: 0; transition: opacity 0.15s; } .clip:hover i, .clip:focus-visible i { opacity: 1; }
  .sheet { position: relative; } .x { position: absolute; right: 12px; top: 12px; z-index: 1; background: #17181cd0; border-color: transparent; }
  .title { font-weight: 600; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .clip .soft { font-size: 13px; }
  .empty { padding: 30px 0; }
  dialog { border: 0; padding: 0; background: var(--raised); color: var(--text); border-radius: 14px; width: min(960px, 92vw); overflow: hidden; }
  dialog:focus-visible { outline: 0; }
  dialog::backdrop { background: #0b0c0ed0; }
  video { width: 100%; max-height: 66vh; background: #000; display: block; }
  .info { display: flex; align-items: center; gap: 10px; padding: 16px 20px 12px; flex-wrap: wrap; }
  .grow { flex: 1; min-width: 200px; }
  .tracks { padding: 0 20px 18px; display: flex; gap: 4px 14px; flex-wrap: wrap; font-size: 14px; }
</style>

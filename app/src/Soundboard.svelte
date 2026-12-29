<script>
  import { onMount } from 'svelte'
  import { s, call, note, update, refresh, loadBoard, time } from './store.svelte.js'
  import Icon from './Icon.svelte'
  import Hotkey from './Hotkey.svelte'
  import Slider from './Slider.svelte'
  let busy = $state(false), installing = $state(false)
  let drag = $state({}) // sliders being moved, by name
  const b = $derived(s.config.soundboard), st = $derived(s.board?.status), cable = $derived(s.board?.cable)
  onMount(() => {
    loadBoard(); refresh()
    const again = () => { loadBoard(); refresh() } // back from another window, such as the driver's setup
    addEventListener('focus', again)
    return () => removeEventListener('focus', again)
  })
  const set = (patch) => update({ soundboard: { ...$state.snapshot(b), ...patch } })
  const sound = (id, patch) => set({ sounds: $state.snapshot(b.sounds).map((x) => (x.id === id ? { ...x, ...patch } : x)) })
  const pct = (v) => v + '%'
  async function run(cmd, args) {
    busy = true
    try { const c = await call(cmd, args); if (c?.soundboard) s.config = c } catch {} finally { busy = false }
    loadBoard(); refresh()
  }
  let failed = $state(false)
  async function install() { busy = true; failed = false; try { await call('install_cable'); installing = true } catch { failed = true } finally { busy = false } }
  async function name(x, e) { const v = e.target.value.trim(); if (v && v !== x.name) await sound(x.id, { name: v }); else e.target.value = x.name }
</script>

<div class="page">
{#if !s.board}<!-- a moment while looking for devices -->
{:else if !b.on}
  <section class="intro">
    <h2><Icon name="board" size={20} />Play sounds through your microphone <span class="beta">Beta</span></h2>
    <p>Press a hotkey, and everyone in Discord or your game hears the sound together with your voice.</p>
    <p class="soft">Hindsight mixes your real microphone with your sounds and sends both to a virtual microphone. You choose that one in Discord. Hindsight has to keep running, or nobody can hear you.</p>
    {#if cable}
      <p class="found"><Icon name="check" />{cable.maker === 'Steam' ? 'Steam has already put a virtual microphone on this PC, so there is nothing to install.' : 'VB-CABLE is installed.'}</p>
      <button class="main" disabled={busy} onclick={() => run('soundboard_on', { on: true })}>Turn on the soundboard</button>
    {:else}
      <div class="driver"><h3>One small driver is needed</h3>
        <p>Windows has no virtual microphone of its own. <b>VB-CABLE</b> by VB-Audio adds one. It is a separate program under VB-Audio's own terms, and it is donationware: free to use, and every contribution is welcome at <button class="link" onclick={() => call('open_page', { page: 'cable' })}>www.vb-cable.com</button>.</p>
        <p class="soft">Hindsight downloads it from VB-Audio (1.3 MB), and Windows asks for permission. In the window that opens, press Install Driver, then restart your PC. You can remove it again with the same setup.</p>
        {#if installing}<p class="found">Restart your PC when the setup is done, then come back here.</p>{/if}
        <button class="main" disabled={busy} onclick={install}>{busy ? 'Downloading' : 'Download and install VB-CABLE'}</button>{#if failed}<button class="next" onclick={() => call('open_page', { page: 'cable' })}>Open VB-Audio's website</button>{/if}</div>
    {/if}
  </section>
{:else}
  <section class="top">
    <div class="row"><span class="live"><i class={{ on: st.live && st.mic }}></i><span>{st.live ? (st.mic ? 'Your voice and sounds are being sent' : 'Sounds are being sent, but no microphone was found') : 'Not connected'}
        <small>{st.problem ?? ''}{#if !st.problem && cable}In Discord or your game, choose <b>{cable.name}</b> as your microphone.{/if}</small></span></span>
      <button disabled={busy} onclick={() => run('soundboard_on', { on: false })}>Turn off</button></div>
    {#if s.board.swallowed}<p class="warn">Windows is playing all sound into the virtual microphone, so you hear nothing and others hear everything. Choose your headphones as output. <button onclick={() => call('open_page', { page: 'sound' })}>Open sound settings</button></p>{/if}
  </section>

  <section>
    <div class="head"><h2>Sounds</h2><button disabled={!st.playing.length} onclick={() => call('soundboard_stop')}><Icon name="stop" size={16} />Stop all</button><button class="main" disabled={busy} onclick={() => run('soundboard_add')}><Icon name="plus" size={16} />Add sounds</button></div>
    {#each b.sounds as x (x.id)}
      <div class="sound">
        <button class={['square', { on: st.playing.includes(x.id) }]} aria-label="Play {x.name}" title="Play. Others hear it too." onclick={() => call('soundboard_play', { id: x.id })}><Icon name="play" /></button>
        <span class="name"><input value={x.name} maxlength="60" aria-label="Name" onchange={(e) => name(x, e)} onkeydown={(e) => e.key === 'Enter' && e.target.blur()} /><small>{x.seconds < 10 ? x.seconds.toFixed(1) + ' s' : time(x.seconds)}{#if s.board.taken.includes(x.hotkey)}, <em>{x.hotkey} is used by another program</em>{/if}</small></span>
        <Hotkey value={x.hotkey} clear change={(hotkey) => sound(x.id, { hotkey })} />
        <div class="vol"><Slider label="Volume" max={200} step={5} value={drag[x.id] ?? x.percent} show={pct} change={(v) => (drag[x.id] = v)} done={async () => { await sound(x.id, { percent: drag[x.id] }); delete drag[x.id] }} /></div>
        <button class="plain square" aria-label="Remove {x.name}" title="Remove. Your own file is kept." disabled={busy} onclick={() => run('soundboard_remove', { id: x.id })}><Icon name="trash" /></button>
      </div>
    {:else}<p class="soft">No sounds yet. Add MP3s or other sound files up to 2 minutes long.</p>{/each}
    <div class="row line"><span>Stop all sounds{#if b.stop_hotkey && s.board.taken.includes(b.stop_hotkey)}<small><em>{b.stop_hotkey} is used by another program</em></small>{/if}</span><Hotkey value={b.stop_hotkey} clear change={(stop_hotkey) => set({ stop_hotkey })} /></div>
  </section>

  <section>
    <h2>Your side</h2>
    <label class="row"><span>Your real microphone</span>
      <select onchange={(e) => update({ mic: e.target.value })}>{#each s.mics as m}<option value={m.id} selected={s.config.mic === m.id}>{m.name}</option>{/each}</select></label>
    <div class="vol wide"><Slider label="Your voice" max={200} step={5} value={drag.mic ?? b.mic_percent} show={pct} change={(v) => (drag.mic = v)} done={async () => { await set({ mic_percent: drag.mic }); delete drag.mic }} /></div>
    <label class="row"><span>Hear the sounds yourself<small>Played in your normal headphones or speakers.</small></span><input type="checkbox" class="switch" checked={b.hear} onchange={(e) => set({ hear: e.target.checked })} /></label>
    {#if b.hear}<div class="vol wide"><Slider label="How loud for you" max={200} step={5} value={drag.hear ?? b.hear_percent} show={pct} change={(v) => (drag.hear = v)} done={async () => { await set({ hear_percent: drag.hear }); delete drag.hear }} /></div>{/if}
  </section>

  <section><h2>If something sounds wrong</h2>
    <dl><dt>Others don't hear your sounds, or only bits of them</dt><dd>Turn off noise suppression and echo cancellation in Discord's voice settings. They remove anything that isn't a voice.</dd>
      <dt>You use push to talk</dt><dd>Hold that key while the sound plays.</dd>
      <dt>Nobody hears you after you quit Hindsight</dt><dd>Choose your real microphone in Discord again, or start Hindsight.</dd></dl>
    {#if cable?.maker === 'Steam'}<p class="soft">This uses the virtual microphone from Steam. Steam's Remote Play uses it too, so don't use both at the same time.</p>
    {:else if cable}<p class="soft">This uses VB-CABLE by VB-Audio. It is donationware, every contribution is welcome at <button class="link" onclick={() => call('open_page', { page: 'cable' })}>www.vb-cable.com</button>.</p>{/if}
  </section>
{/if}
</div>

<style>
  .page { max-width: 820px; margin: 0 auto; }
  section { padding: 20px 24px 22px; background: var(--raised); border-radius: 14px; margin-bottom: 16px; }
  section :global(button:not(.main, .plain, .link)), select { background-color: var(--bg); }
  h2 { display: flex; align-items: center; gap: 10px; margin-bottom: 10px; } h3 { margin: 0 0 6px; } p { max-width: 64ch; }
  .intro p { margin: 0 0 12px; } .found { display: flex; gap: 8px; align-items: center; font-weight: 600; }
  .beta { font-size: 13px; font-weight: 600; color: var(--soft); border: 1px solid var(--line); border-radius: 6px; padding: 1px 7px; }
  .next { margin-left: 10px; }
  .driver { border-top: 1px solid var(--line); padding-top: 16px; }
  .link { display: inline; min-height: 0; padding: 0; border: 0; background: none; color: var(--text); text-decoration: underline; }
  .row { display: flex; align-items: center; justify-content: space-between; gap: 20px; min-height: 52px; } .line { border-top: 1px solid var(--line); padding-top: 10px; margin-top: 6px; }
  small { display: block; color: var(--soft); font-size: 13px; } small b { color: var(--text); } em { font-style: normal; color: var(--game); }
  .live { display: flex; gap: 12px; align-items: baseline; font-weight: 600; } .live small { font-weight: 400; font-size: 14px; }
  .live i { flex: none; width: 9px; height: 9px; border-radius: 50%; background: var(--soft); } .live i.on { background: var(--mic); }
  .warn { margin: 10px 0 0; color: var(--game); }
  .head { display: flex; gap: 10px; align-items: center; } .head h2 { margin: 0 auto 0 0; }
  .sound { display: grid; grid-template-columns: auto minmax(120px, 1fr) auto 150px auto; gap: 14px; align-items: center; padding: 10px 0; }
  .sound .on { color: var(--hot); border-color: var(--hot); }
  .name input { width: 100%; background: none; border: 1px solid transparent; border-radius: 6px; padding: 2px 6px; margin-left: -7px; color: var(--text); font: inherit; font-weight: 600; } .name input:hover, .name input:focus { border-color: var(--line); background: var(--bg); }
  .wide { max-width: 320px; padding-bottom: 10px; } select { max-width: 340px; }
  dl { margin: 0; } dt { font-weight: 600; } dd { margin: 0 0 12px; color: var(--soft); }
</style>

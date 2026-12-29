<script>
  import { onMount } from 'svelte'
  import { s, call, update, refresh, history, isActive, loadClips, installUpdate } from './store.svelte.js'
  import Limit from './Limit.svelte'
  import Icon from './Icon.svelte'
  import Mode from './Mode.svelte'
  import Mic from './Mic.svelte'
  import Slider from './Slider.svelte'
  import Hotkey from './Hotkey.svelte'
  import HowItWorks from './HowItWorks.svelte'
  import Report from './Report.svelte'
  let report = $state()
  let speech = $state(null)
  onMount(() => { refresh(); call('speech_info').then((i) => (speech = i)) }) // screens and microphones may have been plugged in since
  let secs = $state(s.config.buffer_secs)
  let strength = $state(null) // while its slider is being dragged
  const screen = $derived(s.monitors.find((m) => m.id === s.config.monitor) ?? s.monitors.find((m) => m.primary))
  const heights = $derived([2160, 1440, 1080, 720].filter((h) => h < (screen?.height ?? 9999)))
  const programs = $derived(s.status.tracks.filter((t) => t.kind === 'app' && isActive(t.id)))
  const drop = (list, x) => list.filter((e) => e !== x)
  async function autostart(e) {
    const on = e.target.checked
    try { await call('set_autostart', { on }); s.autostart = on } catch { e.target.checked = !on }
  }
  async function folder() { const d = await call('pick_folder'); if (d) { await update({ clips_dir: d }); loadClips() } }
  async function game() { const g = await call('pick_game'); if (g && !s.config.games.includes(g)) update({ games: [...s.config.games, g] }) }
</script>

<div class="page">
  <section><h2><Icon name="screen" size={20} />Recording</h2>
    <Mode />
    {#if s.config.mode === 'game'}
      <div class="row"><span>Games that aren't detected<small>Most games are found automatically.</small></span><button onclick={game}><Icon name="plus" size={16} />Add a game</button></div>
      <div class="chips">{#each s.config.games as g}<button onclick={() => update({ games: drop(s.config.games, g) })} aria-label="Remove {g}">{g}<Icon name="close" size={14} /></button>{/each}</div>
    {/if}
    <label class="row"><span>Clip length</span><span class="inline"><input type="range" min="10" max="120" step="5" style="--p:{((secs - 10) / 110) * 100}%" bind:value={secs} onchange={() => update({ buffer_secs: secs })} /><b class="num">{secs} s</b></span></label>
    <label class="row"><span>Resolution</span>
      <select onchange={(e) => update({ height: +e.target.value || null })}>
        <option value="" selected={!s.config.height}>Same as screen{screen ? ` (${screen.width}×${screen.height})` : ''}</option>
        {#each heights as h}<option value={h} selected={s.config.height === h}>{h}p</option>{/each}
      </select></label>
    <label class="row"><span>Frames per second</span>
      <select onchange={(e) => update({ fps: +e.target.value })}>{#each [30, 60, 120] as f}<option value={f} selected={s.config.fps === f}>{f}</option>{/each}</select></label>
  </section>

  <section><h2><Icon name="volume" size={20} />Sound</h2>
    <h3>Microphone</h3><div class="mic"><Mic /></div>
    {#if s.config.mic_enabled}<label class="row"><span>Clean up my microphone in new clips<small>Removes fans, typing and other background noise after a clip is saved. The original is kept, so you can undo it in the editor.</small></span><input type="checkbox" class="switch" checked={s.config.clean_mic} onchange={(e) => update({ clean_mic: e.target.checked })} /></label>
      {#if s.config.clean_mic}<div class="strength"><Slider label="Strength" min={10} max={100} step={5} value={strength ?? s.config.clean_percent} show={(v) => v + '%'} change={(v) => (strength = v)} done={async () => { await update({ clean_percent: strength }); strength = null }} /></div>{/if}{/if}
    {#if s.config.mode === 'monitor'}
      <h3>Programs</h3>
      <p class="soft">Each program that makes sound gets its own track. Leave out any you never want in a clip.</p>
      {#each programs as p (p.id)}<div class="row"><span>{p.name}</span><button onclick={() => { update({ excluded_apps: [...s.config.excluded_apps, p.id] }); history.delete(p.id) }}>Leave out</button></div>{/each}
      {#each s.config.excluded_apps as id}<div class="row"><span class="soft">{id}, left out</span><button onclick={() => update({ excluded_apps: drop(s.config.excluded_apps, id) })}>Record again</button></div>{/each}
    {/if}
  </section>

  <section><h2><Icon name="save" size={20} />Saving</h2>
    <div class="row"><span>Hotkey</span><Hotkey /></div>
    <div class="row"><span>Clips folder<small class="path">{s.config.clips_dir}</small></span><button onclick={folder}><Icon name="folder" size={16} />Change</button></div>
    <div class="row"><span>Largest shared clip<small>Shared copies are shrunk to fit under this. Your own clip keeps its full quality.</small></span><Limit value={s.config.share_mb} change={(share_mb) => update({ share_mb })} /></div>
    <label class="row"><span>Combine clips that overlap<small>If you save again while your last clip is still in the buffer, it grows into one longer clip without repeats, up to 10 minutes. A clip you've started editing stays as it is.</small></span><input type="checkbox" class="switch" checked={s.config.combine} onchange={(e) => update({ combine: e.target.checked })} /></label>
    <label class="row"><span>Show a popup when a clip is saved</span><input type="checkbox" class="switch" checked={s.config.popup} onchange={(e) => update({ popup: e.target.checked })} /></label>
    <label class="row"><span>Play a sound when a clip is saved</span><input type="checkbox" class="switch" checked={s.config.sound} onchange={(e) => update({ sound: e.target.checked })} /></label>
    <label class="row"><span>Start with Windows</span><input type="checkbox" class="switch" checked={s.autostart} onchange={autostart} /></label>
  </section>

  <section><h2><Icon name="redo" size={20} />Updates</h2>
    <div class="row"><span>Version {s.update.current}<small>{s.update.version ? `Version ${s.update.version} is ready to install.` : s.update.checked ? 'This is the newest version.' : 'Recording stops for a moment during an update. Your clips and settings are kept.'}</small></span>
      {#if s.update.version}<button class="main go" disabled={s.update.progress != null} onclick={installUpdate}>Update now</button>
      {:else}<button disabled={s.update.checking} onclick={() => call('check_update').catch(() => {})}>{s.update.checking ? 'Looking' : 'Check now'}</button>{/if}</div>
    <label class="row"><span>Look for updates by itself<small>Asks GitHub a few times a day. Nothing is installed until you say so.</small></span><input type="checkbox" class="switch" checked={s.config.check_updates} onchange={(e) => update({ check_updates: e.target.checked })} /></label>
  </section>

  <section><h2><Icon name="sparkle" size={20} />Beta features</h2>
    <label class="row"><span>Try new features early<small>Adds two tabs and subtitles. Soundboard plays sounds through your microphone, Compilation puts clips and other videos together in one, and the editor can write down what you and your friends say. They're still being tested, so expect a few rough edges. Turning this off keeps everything you made.</small></span><input type="checkbox" class="switch" checked={s.config.beta} onchange={(e) => update({ beta: e.target.checked })} /></label>
    {#if s.config.beta && speech?.ready}<div class="row"><span>Speech recognition for subtitles<small>Takes up {Math.round(speech.bytes / 1e6)} MB. If you remove it, it's downloaded again the next time you make subtitles.</small></span><button onclick={async () => { try { await call('speech_remove') } catch {} speech = await call('speech_info') }}><Icon name="trash" size={16} />Remove</button></div>{/if}
  </section>

  <section><h2><Icon name="file" size={20} />Help</h2>
    <div class="row"><span>Something isn't working<small>Makes a text file with your settings, graphics card and the latest errors, to send to whoever gave you Hindsight. You see all of it first, and nothing is sent by itself.</small></span><button onclick={() => report.show()}>Report a problem</button></div>
  </section>

  <section><h2><Icon name="info" size={20} />How Hindsight works</h2><HowItWorks />
    {#if s.status.encoder}<p class="soft tech">Encoding with {s.status.encoder}. The buffer is using {Math.round(s.status.buffer_mb)} MB of memory{s.status.dropped ? `, and ${s.status.dropped} frames were skipped` : ''}.</p>{/if}
  </section>
</div>
<Report bind:this={report} />

<style>
  .page { max-width: 720px; margin: 0 auto; }
  section :global(button.go) { background-color: var(--hot); }
  .strength { max-width: 320px; padding: 4px 0 10px; }
  section { padding: 20px 24px 22px; background: var(--raised); border-radius: 14px; margin-bottom: 16px; } section :global(button), section :global(select) { background-color: var(--bg); }
  h2 { margin-bottom: 16px; display: flex; align-items: center; gap: 10px; } h3 { margin: 16px 0 6px; }
  .row { display: flex; align-items: center; justify-content: space-between; gap: 20px; min-height: 52px; }
  .row > span:first-child { min-width: 0; } small { display: block; color: var(--soft); font-size: 13px; } .path { overflow-wrap: anywhere; }
  .inline { display: flex; align-items: center; gap: 14px; } .inline input { width: 220px; }
  .num { min-width: 44px; text-align: right; font-variant-numeric: tabular-nums; }
  .chips { display: flex; flex-wrap: wrap; gap: 8px; } .mic { margin-bottom: 20px; } .tech { font-size: 14px; }
</style>

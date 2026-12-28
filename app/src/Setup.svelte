<script>
  import { s, call, update, src } from './store.svelte.js'
  import HowItWorks from './HowItWorks.svelte'
  import Mode from './Mode.svelte'
  import Mic from './Mic.svelte'
  import Lanes from './Lanes.svelte'
  import Hotkey from './Hotkey.svelte'
  const steps = ['How it works', 'Recording', 'Sound', 'First clip']
  let step = $state(0), agreed = $state(false)
  const discord = $derived(s.status.tracks.some((t) => t.kind === 'discord'))
  async function next() {
    if (step === 0) await call('begin')
    step++
  }
  async function autostart(e) {
    const on = e.target.checked
    try { await call('set_autostart', { on }); s.autostart = on } catch { e.target.checked = !on }
  }
</script>

<div class="setup">
  <ol>{#each steps as name, i}<li class={{ done: i < step }} aria-current={i === step ? 'step' : undefined}>{name}</li>{/each}</ol>
  <div class="body">
    {#if step === 0}
      <h1>Before you start recording</h1>
      <p class="lead soft">Hindsight saves moments after they happen. To do that, it has to be recording before you press the key.</p>
      <HowItWorks />
    {:else if step === 1}
      <h1>What should it record?</h1>
      <p class="lead soft">You can switch between these whenever you like.</p>
      <Mode />
    {:else if step === 2}
      <h1>Check your sound</h1>
      <p class="lead soft">Keep using your headset or speakers as normal. There is nothing to install or reroute.</p>
      <h3>Microphone</h3>
      <div class="mic"><Mic /></div>
      <h3>Programs</h3>
      <p class="soft gap">{discord ? 'Discord was found.' : 'Discord isn\u2019t making sound yet. It is picked up automatically when it does.'} Play some music or a video and it should appear below.</p>
      <Lanes seconds={15} />
    {:else}
      <h1>{s.last ? 'That was your first clip' : 'Save your first clip'}</h1>
      <p class="lead soft">{s.last ? 'This is what you get each time you press the hotkey.' : 'Press the hotkey now. It works in any program, including games.'}</p>
      <div class="row"><span>Hotkey</span><Hotkey /><span class="soft">Click to change it</span></div>
      {#if s.status.hotkey_error}<p class="warn">{s.status.hotkey_error}</p>{/if}
      {#if s.last}
        <!-- svelte-ignore a11y_media_has_caption -->
        <video src={src(s.last.file)} controls muted autoplay></video>
      {:else}
        <p class="soft">{s.saving ? 'Saving' : `${Math.floor(s.status.buffered)} of ${s.config.buffer_secs} seconds ready`}</p>
      {/if}
      <label class="check"><input type="checkbox" checked={s.autostart} onchange={autostart} /> Start Hindsight with Windows</label>
    {/if}
  </div>
  <footer>
    {#if step === 0}
      <label class="check grow"><input type="checkbox" bind:checked={agreed} /> I understand that Hindsight records my screen and sound while it runs</label>
    {:else}
      <button class="plain" onclick={() => step--}>Back</button><span class="grow"></span>
    {/if}
    {#if step < 3}
      <button class="main" disabled={step === 0 && !agreed} onclick={next}>{step === 0 ? 'Start recording' : 'Continue'}</button>
    {:else}
      <button class="main" onclick={() => update({ setup_done: true })}>{s.last ? 'Finish' : 'Finish without a test'}</button>
    {/if}
  </footer>
</div>

<style>
  .setup { height: 100%; max-width: 860px; margin: auto; display: flex; flex-direction: column; padding: 26px 36px 0; }
  ol { list-style: none; margin: 0 0 30px; padding: 0; display: grid; grid-template-columns: repeat(4, 1fr); gap: 8px; }
  li { border-top: 3px solid var(--line); padding-top: 8px; color: var(--soft); font-size: 14px; }
  li.done { border-color: var(--soft); } li[aria-current] { border-color: var(--hot); color: var(--text); font-weight: 600; }
  .body { flex: 1; overflow-y: auto; padding: 0 4px 20px; }
  .lead { font-size: 17px; margin: 8px 0 24px; max-width: 62ch; }
  .mic { max-width: 520px; margin: 8px 0 26px; } .gap { margin: 2px 0 12px; }
  .row { display: flex; align-items: center; gap: 14px; margin-bottom: 16px; }
  .check { display: flex; align-items: center; gap: 11px; cursor: pointer; } .body .check { margin-top: 18px; }
  .warn { color: var(--game); margin-bottom: 12px; }
  video { width: min(100%, 560px); border-radius: 12px; display: block; background: #000; }
  footer { display: flex; align-items: center; gap: 16px; padding: 18px 4px 24px; border-top: 1px solid var(--line); }
  .grow { flex: 1; }
</style>

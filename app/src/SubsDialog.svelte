<script>
  // Making subtitles: the download the first time, the language, and for which videos.
  import { invoke } from '@tauri-apps/api/core'
  import { call } from './store.svelte.js'
  import { step, busy, LANGS } from './speech.svelte.js'
  import Icon from './Icon.svelte'
  /// `choices` has { id, name, small, off, lost }, where `lost` is how many subtitles it would replace.
  /// `hear(id, download)` resolves to how many were added, or -1 if it didn't work.
  let { lang, setLang, choices, hear, done, waiting = false, what, wait } = $props()
  let el, info = $state(null), scope = $state('all')
  const now = $derived(busy()), lost = $derived(choices.find((x) => x.id === scope)?.lost ?? 0)
  export async function show(first) {
    scope = first
    el.showModal()
    info = await invoke('speech_info')
  }
  async function go() {
    const n = await hear(scope, !info.ready)
    if (n > 0) { el?.close(); done() } else if (n === 0) el?.close()
    info = await invoke('speech_info')
  }
  const mb = (b) => Math.round(b / 1e6)
</script>
<dialog bind:this={el} onclick={(e) => e.target === el && el.close()}>
  <div class="box">
    <header><h2>Subtitles</h2><button class="plain square" aria-label="Close" onclick={() => el.close()}><Icon name="close" /></button></header>
    {#if now}
      <p>{now === 'speech' ? `Downloading speech recognition, ${Math.round(step.speech * 100)}%` : step.listen < 0.1 ? 'Looking for speech' : `Writing down what is said, ${Math.round(step.listen * 100)}%`}</p>
      <div class="track"><i style="width:{step[now] * 100}%"></i></div>
      <p class="soft">{now === 'speech' ? 'This happens once. If it is interrupted, it continues where it stopped.' : 'This uses only what your PC has to spare, so it takes longer while you play.'} {wait}</p>
      <footer><button onclick={() => call('comp_cancel', { kind: now })}>Cancel</button><button onclick={() => el.close()}>Close</button></footer>
    {:else if info}
      <label>Language<select value={lang} onchange={(e) => setLang(e.target.value)}>{#each Object.entries(LANGS) as [k, name]}<option value={k}>{name}</option>{/each}</select></label>
      {#if choices.length > 1}
        <div class="opts" role="radiogroup" aria-label="Which videos">
          {#each choices as x (x.id)}<label class={{ off: x.off }}><input type="radio" bind:group={scope} value={x.id} disabled={x.off} /><span>{x.name}<small>{x.small}</small></span></label>{/each}
        </div>
      {/if}
      {#if lost}<p class="warn">This replaces {lost} {lost === 1 ? 'subtitle' : 'subtitles'}, with any changes you made. You can undo it.</p>{/if}
      {#if !info.ready}<p class="soft">Speech recognition is downloaded first, {mb(info.bytes)} MB. That happens once.</p>{/if}
      <p class="soft">{what} It all happens on your PC, and no sound is sent anywhere.</p>
      <footer><button onclick={() => el.close()}>Cancel</button><button class="main" onclick={go} disabled={waiting}><Icon name="subs" />{waiting ? 'Finishing your edits' : info.ready ? 'Make subtitles' : 'Download and make subtitles'}</button></footer>
    {/if}
  </div>
</dialog>
<style>
  dialog { border: 0; padding: 0; background: var(--raised); color: var(--text); border-radius: 14px; width: min(460px, 92vw); } dialog::backdrop { background: #0b0c0ed0; } dialog:focus-visible { outline: 0; }
  .box { padding: 20px 24px 24px; display: grid; gap: 14px; } header { display: flex; justify-content: space-between; align-items: center; margin-right: -8px; } footer { display: flex; justify-content: flex-end; gap: 10px; margin-top: 4px; }
  .box > label { display: flex; align-items: center; justify-content: space-between; gap: 16px; font-weight: 600; } select { width: 220px; } p { line-height: 1.45; } p.soft { font-size: 14px; } .warn { background: #3a2320; border-radius: 8px; padding: 8px 12px; font-size: 14px; }
  .opts { display: grid; gap: 4px; } .opts label { display: flex; gap: 12px; align-items: flex-start; padding: 9px 12px; border-radius: 9px; background: var(--bg); cursor: pointer; font-weight: 600; } .opts .off { opacity: 0.5; cursor: default; } .opts small { display: block; font-weight: 400; color: var(--soft); font-size: 13px; } .opts input { accent-color: var(--hot); margin: 4px 0 0; width: 16px; height: 16px; }
  .track { height: 8px; border-radius: 4px; background: var(--line); overflow: hidden; } .track i { display: block; height: 100%; background: var(--hot); }
</style>

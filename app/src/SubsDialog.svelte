<script>
  // Making subtitles: the download the first time, the language, and for which videos.
  import { invoke } from '@tauri-apps/api/core'
  import { call } from './store.svelte.js'
  import { c, hear, waiting } from './comp.svelte.js'
  import Icon from './Icon.svelte'
  let { done } = $props()
  let el, info = $state(null), video = $state(null), scope = $state('all')
  const items = $derived(c.p.items), made = $derived(items.some((i) => i.heard)), fresh = $derived(items.filter((i) => !i.heard))
  const busy = $derived('speech' in c.step ? 'speech' : 'listen' in c.step ? 'listen' : null)
  const mine = $derived(video && items.find((i) => i.id === video))
  const ids = $derived((scope === 'one' ? [mine] : scope === 'new' ? fresh : items).filter(Boolean).map((i) => i.id))
  const lost = $derived(items.filter((i) => ids.includes(i.id)).reduce((n, i) => n + i.cues.length, 0))
  export async function show(sel) {
    video = sel?.id ?? null
    scope = video ? 'one' : made && fresh.length ? 'new' : 'all'
    el.showModal()
    info = await invoke('speech_info')
  }
  async function go() {
    const n = await hear($state.snapshot(ids), !info.ready)
    if (n > 0) { el.close(); done() } else if (n === 0) el.close()
    info = await invoke('speech_info')
  }
  const mb = (b) => Math.round(b / 1e6)
  const LANGS = { auto: 'Detect by itself', en: 'English', da: 'Danish', nl: 'Dutch', fi: 'Finnish', fr: 'French', de: 'German', el: 'Greek', hi: 'Hindi', hu: 'Hungarian', is: 'Icelandic', it: 'Italian', ja: 'Japanese', ko: 'Korean', zh: 'Chinese', no: 'Norwegian', pl: 'Polish', pt: 'Portuguese', ro: 'Romanian', ru: 'Russian', es: 'Spanish', sv: 'Swedish', cs: 'Czech', tr: 'Turkish', uk: 'Ukrainian', ar: 'Arabic', th: 'Thai', vi: 'Vietnamese', id: 'Indonesian' }
</script>
<dialog bind:this={el} onclick={(e) => e.target === el && el.close()}>
  <div class="box">
    <header><h2>Subtitles</h2><button class="plain square" aria-label="Close" onclick={() => el.close()}><Icon name="close" /></button></header>
    {#if busy}
      <p>{busy === 'speech' ? `Downloading speech recognition, ${Math.round(c.step.speech * 100)}%` : c.step.listen < 0.1 ? 'Looking for speech' : `Writing down what is said, ${Math.round(c.step.listen * 100)}%`}</p>
      <div class="track"><i style="width:{c.step[busy] * 100}%"></i></div>
      <p class="soft">{busy === 'speech' ? 'This happens once. If it is interrupted, it continues where it stopped.' : 'This uses only what your PC has to spare, so it takes longer while you play. You can close this and go on.'}</p>
      <footer><button onclick={() => call('comp_cancel', { kind: busy })}>Cancel</button><button onclick={() => el.close()}>Close</button></footer>
    {:else if info}
      <label>Language<select bind:value={c.p.lang}>{#each Object.entries(LANGS) as [k, name]}<option value={k}>{name}</option>{/each}</select></label>
      {#if made || video}
        <div class="opts" role="radiogroup" aria-label="Which videos">
          {#if mine}<label><input type="radio" bind:group={scope} value="one" /><span>Only this video<small>{mine.title}</small></span></label>{/if}
          {#if made}<label class={{ off: !fresh.length }}><input type="radio" bind:group={scope} value="new" disabled={!fresh.length} /><span>Only new videos<small>{fresh.length ? `${fresh.length} without subtitles. Your changes to the others stay.` : 'Every video already has them'}</small></span></label>{/if}
          <label><input type="radio" bind:group={scope} value="all" /><span>{made ? 'Everything again' : 'All videos'}<small>{made ? 'Starts over for the whole timeline' : 'The whole timeline'}</small></span></label>
        </div>
      {/if}
      {#if lost}<p class="warn">This replaces {lost} {lost === 1 ? 'subtitle' : 'subtitles'}, with any changes you made. You can undo it.</p>{/if}
      {#if !info.ready}<p class="soft">Speech recognition is downloaded first, {mb(info.bytes)} MB. That happens once.</p>{/if}
      <p class="soft">It listens to your microphone and Discord, or to everything in videos from elsewhere. It all happens on your PC, and no sound is sent anywhere.</p>
      <footer><button onclick={() => el.close()}>Cancel</button><button class="main" onclick={go} disabled={!ids.length || waiting()}><Icon name="subs" />{waiting() ? 'Finishing your edits' : info.ready ? 'Make subtitles' : 'Download and make subtitles'}</button></footer>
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

<script>
  // A text file about a problem. What is shown is exactly what is saved, and it only goes where the person sends it.
  import { invoke } from '@tauri-apps/api/core'
  import { call, note } from './store.svelte.js'
  import Icon from './Icon.svelte'
  let el, words = $state(''), games = $state(false), facts = $state(null), phase = $state('write'), copied = $state(false), turn = 0
  const text = $derived(facts === null ? '' : `WHAT HAPPENED\n${words.trim() || 'Nothing written'}\n\n${facts}`)
  async function look() {
    const mine = ++turn
    facts = null
    try { const t = await invoke('report_text', { games }); if (mine === turn) facts = t } catch (e) { note(String(e), true); el.close() }
  }
  export function show() { phase = 'write'; words = ''; games = false; el.showModal(); look() }
  async function save() {
    phase = 'save'
    try { copied = await call('report_save', { text }); phase = 'done' } catch { phase = 'write' }
  }
</script>
<dialog bind:this={el} onclick={(e) => e.target === el && phase === 'done' && el.close()}>
  <div class="box">
    {#if phase === 'done'}
      <h2>{copied ? 'Your report is copied' : 'Your report is saved'}</h2>
      <p class="soft">{copied ? 'Press Ctrl+V in a chat to send it as a file. You can also drag it there from its folder.' : 'Another program is using the clipboard. Open the folder and drag the file into a chat.'}</p>
      <footer><button onclick={() => call('report_show').catch(() => {})}><Icon name="folder" />Show in folder</button><button class="main" onclick={() => el.close()}>Done</button></footer>
    {:else}
      <header><h2>Report a problem</h2><button class="plain square" aria-label="Close" onclick={() => el.close()}><Icon name="close" /></button></header>
      <label class="words"><span>What went wrong, and what were you doing?</span><textarea rows="3" maxlength="4000" bind:value={words}></textarea></label>
      <label class="row"><span>Include the names of games I recorded</span><input type="checkbox" class="switch" bind:checked={games} onchange={look} /></label>
      <div class="words"><span id="report-all">Everything in the report</span><!-- svelte-ignore a11y_no_noninteractive_tabindex --><pre tabindex="0" role="region" aria-labelledby="report-all">{facts === null ? 'Collecting' : text}</pre></div>
      <p class="soft">Clips and sound are never included. Names, folders and clip titles are taken out of the logs, but look it through before you send it.</p>
      <footer><button onclick={() => el.close()}>Cancel</button><button class="main" onclick={save} disabled={facts === null || phase === 'save'}><Icon name="copy" />Save and copy</button></footer>
    {/if}
  </div>
</dialog>
<style>
  dialog { border: 0; padding: 0; background: var(--raised); color: var(--text); border-radius: 14px; width: min(640px, 92vw); max-height: 94vh; } dialog::backdrop { background: #0b0c0ed0; } dialog:focus-visible { outline: 0; }
  .box { padding: 22px 24px 24px; display: grid; grid-template-columns: minmax(0, 1fr); gap: 14px; } header { display: flex; justify-content: space-between; align-items: center; margin-right: -8px; }
  .words { display: grid; gap: 6px; } .words > span, .row > span { font-weight: 600; }
  textarea { font: inherit; color: var(--text); background: var(--bg); border: 1px solid var(--line); border-radius: 8px; padding: 8px 10px; resize: vertical; user-select: text; min-height: 60px; max-height: 160px; }
  .row { display: flex; align-items: center; justify-content: space-between; gap: 16px; }
  pre { margin: 0; height: min(280px, 34vh); overflow: auto; padding: 10px 12px; background: var(--bg); border: 1px solid var(--line); border-radius: 8px; font: 12px/1.55 Consolas, monospace; color: var(--soft); white-space: pre-wrap; overflow-wrap: anywhere; user-select: text; }
  footer { display: flex; justify-content: flex-end; gap: 10px; margin-top: 4px; }
</style>

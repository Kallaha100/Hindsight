<script>
  import { s, update } from './store.svelte.js'
  let listening = $state(false)
  const names = { ' ': 'Space', PageUp: 'PageUp', PageDown: 'PageDown', End: 'End', Home: 'Home', Insert: 'Insert', Delete: 'Delete', Pause: 'Pause', ScrollLock: 'ScrollLock' }
  async function key(e) {
    if (!listening) return
    e.preventDefault()
    if (e.key === 'Escape') return (listening = false)
    // Physical key, so Shift+1 is "1" and not "!".
    const k = /^Key[A-Z]$/.test(e.code) ? e.code[3] : /^Digit\d$/.test(e.code) ? e.code[5] : /^F\d+$/.test(e.key) ? e.key : names[e.key]
    if (!k) return
    const combo = [e.ctrlKey && 'Ctrl', e.altKey && 'Alt', e.shiftKey && 'Shift', e.metaKey && 'Win', k].filter(Boolean).join('+')
    if (await update({ hotkey: combo })) listening = false
  }
</script>

<button class={{ listening }} onclick={() => (listening = true)} onkeydown={key} onblur={() => (listening = false)}>
  {listening ? 'Press the new keys' : s.config.hotkey}
</button>

<style>
  button { min-width: 170px; }
  .listening { border-color: var(--hot); color: var(--hot); }
</style>

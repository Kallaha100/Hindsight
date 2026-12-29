<script>
  import { s, update } from './store.svelte.js'
  let { value = s.config.hotkey, change = (hotkey) => update({ hotkey }), empty = 'Add a hotkey', clear = false } = $props()
  let listening = $state(false)
  const names = { ' ': 'Space', PageUp: 'PageUp', PageDown: 'PageDown', End: 'End', Home: 'Home', Insert: 'Insert', Delete: 'Delete', Pause: 'Pause', ScrollLock: 'ScrollLock' }
  async function key(e) {
    if (!listening) return
    e.preventDefault()
    e.stopPropagation()
    if (e.key === 'Escape') return (listening = false)
    if (clear && e.key === 'Backspace') { listening = false; return change(null) }
    // Physical key, so Shift+1 is "1" and not "!".
    const k = /^Key[A-Z]$/.test(e.code) ? e.code[3] : /^Digit\d$/.test(e.code) ? e.code[5] : /^F\d+$/.test(e.key) ? e.key : /^Numpad\d$/.test(e.code) ? 'Num' + e.code[6] : names[e.key]
    if (!k) return
    const combo = [e.ctrlKey && 'Ctrl', e.altKey && 'Alt', e.shiftKey && 'Shift', e.metaKey && 'Win', k].filter(Boolean).join('+')
    if (await change(combo)) listening = false
  }
</script>

<button class={{ listening, none: !value }} title={clear && value ? 'Click, then press Backspace to remove it' : undefined} onclick={() => (listening = true)} onkeydown={key} onblur={() => (listening = false)}>
  {listening ? 'Press the new keys' : value ?? empty}
</button>

<style>
  button { min-width: 170px; }
  .none { color: var(--soft); }
  .listening { border-color: var(--hot); color: var(--hot); }
</style>

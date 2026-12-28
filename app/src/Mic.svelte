<script>
  import { s, update, history } from './store.svelte.js'
  let level = $state(0), quietSince = $state(Date.now()), heard = $state(false)
  $effect(() => {
    const m = s.status.tracks.find((t) => t.id === 'mic')
    level = m?.level ?? 0
    if (level > 0.0002) { heard = true; quietSince = Date.now() }
  })
  const silent = $derived(s.config.mic_enabled && s.status && !heard && Date.now() - quietSince > 4000)
  function pick(e) {
    const v = e.target.value
    heard = false; quietSince = Date.now()
    history.delete('mic')
    update(v === 'off' ? { mic_enabled: false } : { mic_enabled: true, mic: v || null })
  }
</script>

<select onchange={pick} aria-label="Microphone">
  <option value="" selected={s.config.mic_enabled && !s.config.mic}>Windows default ({s.mics.find((m) => m.default)?.name ?? 'none'})</option>
  {#each s.mics as m}<option value={m.id} selected={s.config.mic_enabled && s.config.mic === m.id}>{m.name}</option>{/each}
  <option value="off" selected={!s.config.mic_enabled}>Don't record a microphone</option>
</select>
{#if s.config.mic_enabled}
  <div class="meter" role="meter" aria-label="Microphone level" aria-valuenow={Math.round(level * 100)} aria-valuemin="0" aria-valuemax="100"><i style="width:{Math.min(100, Math.sqrt(level) * 110)}%"></i></div>
  <p class={silent ? 'warn' : 'soft'}>{silent ? 'This microphone is completely silent. It may be muted or not connected. Try another one from the list.' : heard ? 'Your microphone is working.' : 'Say something. The bar should move.'}</p>
{/if}

<style>
  select { width: 100%; }
  .meter { height: 8px; border-radius: 4px; background: var(--line); overflow: hidden; margin: 12px 0 6px; }
  .meter i { display: block; height: 100%; background: var(--mic); transition: width 0.15s; }
  p { font-size: 14px; } .warn { color: var(--game); }
</style>

<script>
  import { s, update } from './store.svelte.js'
  import Icon from './Icon.svelte'
  const modes = [
    ['monitor', 'screen', 'My whole screen, all the time', 'Everything you see, with a separate audio track for each program that makes sound.'],
    ['game', 'game', 'Only while gaming', 'Just the game window, never the rest of your screen, with game, Discord and microphone audio.'],
  ]
</script>

<div class="modes" role="radiogroup" aria-label="What to record">
  {#each modes as [id, icon, title, text]}
    <label class={{ on: s.config.mode === id }}>
      <input type="radio" name="mode" checked={s.config.mode === id} onchange={() => update({ mode: id })} />
      <span><b><Icon name={icon} />{title}</b><span class="soft">{text}</span></span>
    </label>
  {/each}
</div>
{#if s.config.mode === 'monitor' && s.monitors.length > 1}
  <label class="mon">Screen
    <select onchange={(e) => update({ monitor: e.target.value })}>
      {#each s.monitors as m, i}<option value={m.id} selected={s.config.monitor ? s.config.monitor === m.id : m.primary}>Screen {i + 1} ({m.width}×{m.height}{m.primary ? ', main' : ''})</option>{/each}
    </select>
  </label>
  <label class="mon"><input type="checkbox" class="switch" checked={s.config.follow_game} onchange={(e) => update({ follow_game: e.target.checked })} />
    <span>Follow the game<small>When a game is on another screen, record that one instead. The buffer starts over each time the screen changes.</small></span></label>
{/if}

<style>
  .modes { display: grid; grid-template-columns: repeat(auto-fit, minmax(240px, 1fr)); gap: 12px; }
  .modes label { display: flex; gap: 12px; padding: 16px; border: 1px solid var(--line); border-radius: 12px; cursor: pointer; }
  .modes label.on { border-color: var(--text); background: var(--raised); }
  .modes label:has(:focus-visible) { outline: 2px solid var(--text); outline-offset: 2px; }
  small { display: block; color: var(--soft); font-size: 13px; }
  .modes input { accent-color: var(--hot); width: 17px; height: 17px; margin: 3px 0 0; flex: none; }
  b { display: flex; align-items: center; gap: 8px; font-weight: 600; margin-bottom: 2px; }
  .mon { display: flex; align-items: center; gap: 12px; margin-top: 16px; }
</style>

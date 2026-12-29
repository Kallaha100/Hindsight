<script>
  import { s, init, call, installUpdate } from './store.svelte.js'
  import Setup from './Setup.svelte'
  import Home from './Home.svelte'
  import Settings from './Settings.svelte'
  import Soundboard from './Soundboard.svelte'
  import Editor from './Editor.svelte'
  import Compilation from './Compilation.svelte'
  import { c, complete } from './comp.svelte.js'
  import Icon from './Icon.svelte'
  let view = $state('clips')
  init()
  const label = $derived(
    s.paused ? 'Paused'
    : s.status.state === 'recording' ? (s.config?.mode === 'game' ? `Recording ${s.status.detail}` : 'Recording your screen')
    : s.status.state === 'waiting' ? s.status.detail
    : s.status.state === 'error' ? 'Not recording' : 'Starting')
</script>

{#if s.ready}
  {#if !s.config.setup_done}
    <Setup />
  {:else if c.editing}
    {#key c.editing.id}<Editor clip={c.editing.clip} nested={{ edit: c.editing.edit, title: c.editing.title, done: complete, leave: () => (c.editing = null) }} />{/key}
  {:else if s.editing}
    {#key s.editing.file + s.editing.created}<Editor clip={s.editing} />{/key}
  {:else}
    <div class="shell">
      <header>
        <nav>
          <button class="tab" aria-current={view === 'clips' ? 'page' : undefined} onclick={() => (view = 'clips')}><Icon name="clips" />Clips</button>
          {#if s.config.beta}<button class="tab" aria-current={view === 'board' ? 'page' : undefined} onclick={() => (view = 'board')}><Icon name="board" />Soundboard</button>
            <button class="tab" aria-current={view === 'comp' ? 'page' : undefined} onclick={() => (view = 'comp')}><Icon name="comp" />Compilation</button>{/if}
          <button class="tab" aria-current={view === 'settings' ? 'page' : undefined} onclick={() => (view = 'settings')}><Icon name="settings" />Settings</button>
        </nav>
        <span class="state"><i class={{ on: s.status.state === 'recording' && !s.paused }}></i>{label}</span>
        <button onclick={() => call('set_paused', { on: !s.paused })}><Icon name={s.paused ? 'play' : 'pause'} size={16} />{s.paused ? 'Resume' : 'Pause'}</button>
      </header>
      {#if s.status.hotkey_error}<p class="alert">{s.status.hotkey_error} <button class="plain" onclick={() => (view = 'settings')}>Change hotkey</button></p>{/if}
      {#if s.status.state === 'error'}<p class="alert">Recording stopped and is being retried. {s.status.detail}</p>{/if}
      {#if s.update.version}
        <div class="alert news"><span><b>Hindsight {s.update.version} is ready.</b> {s.update.progress == null ? s.update.notes || 'You have ' + s.update.current + '.' : s.update.progress < 1 ? `Downloading, ${Math.round(s.update.progress * 100)}%` : 'Installing. Hindsight will start again by itself.'}</span>
          <button class="main" disabled={s.update.progress != null} onclick={installUpdate}>Update now</button></div>
      {/if}
      {#if view === 'comp' && s.config.beta}<Compilation />{:else}<main>{#if view === 'clips'}<Home />{:else if view === 'board' && s.config.beta}<Soundboard />{:else}<Settings />{/if}</main>{/if}
    </div>
  {/if}
{/if}
{#if s.note}<div class={['note', s.note.bad && 'bad']} role="status">{s.note.text}</div>{/if}

<style>
  .shell { height: 100%; display: flex; flex-direction: column; }
  header { display: flex; align-items: center; gap: 16px; padding: 14px 28px; }
  nav { display: flex; gap: 4px; margin: 0 auto 0 -12px; }
  .tab { background: none; border-color: transparent; color: var(--soft); padding-inline: 12px; }
  .tab[aria-current] { color: var(--text); background: var(--raised); }
  .state { display: flex; align-items: center; gap: 9px; color: var(--soft); }
  .state i { width: 9px; height: 9px; border-radius: 50%; background: var(--soft); }
  .state i.on { background: var(--hot); animation: beat 2.4s ease-in-out infinite; } @keyframes beat { 50% { opacity: 0.45; } }
  main { flex: 1; overflow-y: auto; padding: 8px 28px 32px; }
  .alert { margin: 0 28px 10px; padding: 8px 14px; border-radius: 8px; background: #3a2320; display: flex; align-items: center; justify-content: space-between; gap: 12px; }
  .news { background: var(--raised); border: 1px solid var(--line); padding-block: 10px; } .news span { white-space: pre-line; max-height: 6em; overflow-y: auto; } .news button { flex: none; }
  .note { position: fixed; bottom: 24px; left: 50%; transform: translateX(-50%); max-width: 80vw; padding: 10px 18px; border-radius: 8px; background: var(--text); color: var(--bg); font-weight: 600; z-index: 20; }
  .note.bad { background: #ffd0c5; }
</style>

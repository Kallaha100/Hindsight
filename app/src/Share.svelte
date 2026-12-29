<script>
  import { invoke, convertFileSrc } from '@tauri-apps/api/core'
  import { listen } from '@tauri-apps/api/event'
  import { getCurrentWindow } from '@tauri-apps/api/window'
  import Limit from './Limit.svelte'
  import Icon from './Icon.svelte'
  let job = $state(null), message = $state(''), bad = $state(false), down = null, dragging = $state(false)
  const ready = $derived(!!job?.file)
  const mb = $derived(job ? (job.bytes / 1e6).toFixed(1) : '')
  const say = (t, b = false) => { message = t; bad = b; if (b) invoke('log_problem', { text: 'share: ' + t }).catch(() => {}) }
  const limit = (mb) => { say(''); invoke('set_share_limit', { mb }).catch((x) => say(String(x), true)) }
  listen('share', (e) => { if (!e.payload.file && !e.payload.progress) say(''); job = e.payload })
  invoke('share_info').then((j) => (job ??= j))

  async function move(e) {
    if (!down || dragging || !ready || !(e.buttons & 1)) return
    if (Math.hypot(e.clientX - down[0], e.clientY - down[1]) < 5) return
    dragging = true; down = null
    // The window closes itself once the clip was dropped somewhere.
    try { await invoke('share_drag') } catch (x) { say(String(x), true) }
    dragging = false
  }
  async function copy() {
    try { await invoke('share_copy'); say('Copied. Press Ctrl+V in Discord to paste it.') } catch (x) { say(String(x), true) }
  }
</script>

<svelte:window onpointerup={() => (down = null)} onkeydown={(e) => e.key === 'Escape' && getCurrentWindow().close()} />
{#if job}
  <div class="wrap">
    <!-- svelte-ignore a11y_no_static_element_interactions -->
    <div class={['card', { ready, dragging }]} onpointerdown={(e) => e.button === 0 && (down = [e.clientX, e.clientY])} onpointermove={move} ondragstart={(e) => e.preventDefault()}>
      <div class="pic">
        {#if job.clip.thumb}<img src={convertFileSrc(job.clip.thumb)} alt="" draggable="false" />{/if}
        {#if !ready && !job.error}<i style="width:{job.progress * 100}%"></i>{/if}
      </div>
      <div class="text">
        <b>{ready ? 'Drag this into your chat' : job.error ? 'This clip couldn\u2019t be prepared' : 'Making it small enough to send'}</b>
        <span class="soft">{ready ? `${job.clip.title}, ${mb} MB` : job.error ?? `${Math.round(job.progress * 100)}%`}</span>
      </div>
    </div>
    <div class="size"><span class="soft">Fit under</span><Limit value={job.limit_mb} change={limit} /></div>
    <div class="foot">
      <p class={bad ? 'bad' : 'soft'} role="status">{message}</p>
      {#if job.error}<button onclick={() => invoke('share_again')}>Try again</button>
      {:else}<button disabled={!ready} onclick={copy}><Icon name="copy" size={16} />Copy</button>{/if}
    </div>
  </div>
{/if}

<style>
  .wrap { height: 100%; padding: 14px; display: flex; flex-direction: column; gap: 12px; }
  .card { border: 1px solid var(--line); border-radius: 12px; background: var(--raised); overflow: hidden; touch-action: none; }
  .card.ready { cursor: grab; border-color: var(--hot); }
  .card.ready:hover { background: var(--hover); }
  .card.dragging { opacity: 0.55; }
  .pic { position: relative; aspect-ratio: 16/9; background: #000; }
  .pic img { width: 100%; height: 100%; object-fit: contain; display: block; pointer-events: none; }
  .pic i { position: absolute; left: 0; bottom: 0; height: 4px; background: var(--hot); transition: width 0.15s linear; }
  .text { padding: 9px 14px 11px; } .text > * { display: block; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .text span { font-size: 13px; font-variant-numeric: tabular-nums; }
  .size { display: flex; align-items: center; justify-content: space-between; gap: 12px; font-size: 14px; } .size > span:first-child { white-space: nowrap; flex: none; }
  .foot { display: flex; align-items: center; justify-content: space-between; gap: 12px; }
  .foot p { font-size: 13px; line-height: 1.35; } .bad { color: #ffb3a3; }
</style>

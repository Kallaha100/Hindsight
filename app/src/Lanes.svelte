<script>
  // The buffer as it is right now: one lane per sound, newest on the right.
  import { s, history } from './store.svelte.js'
  let { seconds = 30 } = $props()
  let canvas, box
  let lanes = $state([])
  const order = { game: 0, discord: 1, mic: 2, app: 3 }
  const H = 34

  $effect(() => {
    const css = getComputedStyle(document.documentElement)
    const color = Object.fromEntries(Object.keys(order).map((k) => [k, css.getPropertyValue('--' + k)]))
    const line = css.getPropertyValue('--line')
    let timer
    // A timer, because asking for animation frames keeps the GPU drawing at the screen's full speed.
    // Behind a game nobody is watching closely, so it moves once a second there.
    const draw = () => {
      clearTimeout(timer)
      timer = setTimeout(draw, document.hasFocus() ? 66 : 1000)
      if (document.hidden) return
      const now = Date.now(), span = seconds * 1000
      const list = [...history].filter(([id, h]) => h.kind === 'mic' || h.points.some((p) => p[0] > now - span && p[1] > 0.0002))
        .sort((a, b) => order[a[1].kind] - order[b[1].kind] || a[1].name.localeCompare(b[1].name))
      const sig = list.map(([id, h]) => id + h.name).join()
      if (sig !== lanes.map((l) => l.id + l.name).join()) lanes = list.map(([id, h]) => ({ id, name: h.name, kind: h.kind }))
      const dpr = devicePixelRatio, w = box.clientWidth, h = Math.max(1, list.length) * H
      if (canvas.width !== Math.round(w * dpr) || canvas.height !== Math.round(h * dpr)) { canvas.width = Math.round(w * dpr); canvas.height = Math.round(h * dpr); canvas.style.height = h + 'px' }
      const c = canvas.getContext('2d')
      c.setTransform(dpr, 0, 0, dpr, 0, 0); c.clearRect(0, 0, w, h)
      list.forEach(([, lane], i) => {
        const y = i * H + H / 2
        c.fillStyle = line; c.fillRect(0, y - 0.5, w, 1)
        c.fillStyle = color[lane.kind]
        for (const [at, level] of lane.points) {
          const x = w - ((now - at) / span) * w
          if (x < 0 || level < 0.0002) continue
          const a = Math.max(1.5, Math.min(1, Math.sqrt(level) * 1.15) * (H / 2 - 4))
          c.fillRect(x - 1.5, y - a, Math.max(2, (w / (seconds * 5)) - 1.5), a * 2)
        }
      })
    }
    timer = setTimeout(draw)
    window.addEventListener('focus', draw)
    return () => { clearTimeout(timer); window.removeEventListener('focus', draw) }
  })
</script>

<div class="lanes">
  <div class="names">{#each lanes as l (l.id)}<span style="color: var(--{l.kind})" title={l.name}>{l.name}</span>{/each}</div>
  <div class="box" bind:this={box}><canvas bind:this={canvas} aria-label="Sound recorded in the last {seconds} seconds"></canvas></div>
</div>
<div class="axis soft"><span>{seconds} seconds ago</span><span>now</span></div>

<style>
  .lanes { display: grid; grid-template-columns: 150px minmax(0, 1fr); gap: 14px; }
  .names span { display: block; height: 34px; line-height: 34px; font-weight: 600; font-size: 14px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  canvas { width: 100%; display: block; }
  .box { border-right: 2px solid var(--hot); }
  .axis { display: flex; justify-content: space-between; margin-left: 164px; font-size: 13px; padding-top: 4px; }
</style>

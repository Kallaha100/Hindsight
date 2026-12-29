<script>
  import { onMount, tick, untrack } from 'svelte'
  import { invoke } from '@tauri-apps/api/core'
  import { SvelteMap } from 'svelte/reactivity'
  import { s, call, src, time, note } from './store.svelte.js'
  import { c, open, tidy, mark, undo, redo, forget, uid, playing, length, addClips, addFiles, editItem, voices, startOver } from './comp.svelte.js'
  import { Reel, drawItem, drawFaded, fadeAt, fit, shapePath, SHAPES } from './player.js'
  import { WHO, showing, pictures, drawSubs, reworded, retimed } from './subs.js'
  import { png } from './request.js'
  import Icon from './Icon.svelte'
  import Slider from './Slider.svelte'
  import Picker from './Picker.svelte'
  import SubsDialog from './SubsDialog.svelte'
  import SaveDialog from './SaveDialog.svelte'

  const p = $derived(c.p)
  let pos = $state(0), on = $state(false), sel = $state(null) // { kind: 'video' | 'text' | 'cue' | 'sound' | 'subs', id }
  let ready = $state(false), picker = $state(), subs = $state(), saver = $state()
  let overlay = $state(), pane = $state(), strip = $state(), timeline = $state(), film = $state(), ruler = $state()
  let stageW = $state(0), stageH = $state(0), viewW = $state(0), viewL = $state(0), level = $state(1), frozen = $state(null)
  let lift = $state(null) // the video being dragged: { id, dx, to }

  const items = $derived(p?.items ?? [])
  const starts = $derived.by(() => { let a = 0; return items.map((i) => { const r = a; a += length(i); return r }) })
  const total = $derived(items.reduce((a, i) => a + length(i), 0))
  const reel = $derived({ segments: items.map((i) => ({ file: String(i.id), start: 0, end: length(i) })), volumes: {}, sounds: p?.sounds ?? [], clean_mic: false, clean_percent: 0 })
  const player = new Reel(() => reel, (t, o) => { pos = t; on = o })
  const here = $derived(Math.max(0, starts.findLastIndex((a) => a <= pos + 1e-6)))
  const near = $derived(items.map((i, k) => ({ i, k })).filter(({ k }) => Math.abs(k - here) < 2))
  const local = $derived(pos - (starts[here] ?? 0))
  const texts = $derived(items.flatMap((i, k) => i.texts.map((t) => ({ t, i, a: starts[k] + t.start, b: Math.min(total, starts[k] + t.end) }))).filter((x) => x.b - x.a > 0.05))
  const cues = $derived(items.flatMap((i, k) => i.cues.map((q) => ({ q, i, a: starts[k] + q.start, b: starts[k] + q.end }))))
  const video = $derived(sel?.kind === 'video' ? items.find((i) => i.id === sel.id) : null)
  const text = $derived(sel?.kind === 'text' ? texts.find((x) => x.t.id === sel.id)?.t : null)
  const sound = $derived(sel?.kind === 'sound' ? p.sounds.find((x) => x.id === sel.id) : null)
  const cue = $derived(sel?.kind === 'cue' ? cues.find((x) => x.q.id === sel.id) : null)
  const speakers = $derived(['you', 'friends', 'other'].filter((w) => cues.some((x) => x.q.who === w)))
  const quiet = $derived(!!Object.keys(c.step).length)

  onMount(() => {
    open().then(() => { tidy(); ready = true }, (e) => note(String(e), true))
    return () => player.close()
  })
  // The timeline only exists once there are videos.
  $effect(() => { if (!timeline) return; const el = timeline; el.addEventListener('wheel', wheel, { passive: false }); return () => el.removeEventListener('wheel', wheel) })
  // Sounds are opened once, also when undo brings one back.
  $effect(() => { for (const a of p?.sounds ?? []) if (!player.sounds.has(a.file)) untrack(() => player.loadSound(a.file).then(again, () => { const n = c.p.sounds.length; c.p.sounds = c.p.sounds.filter((x) => x.file !== a.file); if (c.p.sounds.length < n) note(`${a.name} is gone, so it was left out`, true) })) })
  // Stay inside the video, and restart the sound, when something changed under the playhead.
  const shape = $derived(items.map((i) => `${i.id} ${playing(i).file}`).join())
  $effect(() => { void shape; untrack(() => { if (ready) player.seek(Math.min(pos, total)) }) })
  const again = () => { if (on) player.play() }
  function screen(el, id) { player.videos.set(id, el); return { destroy: () => { player.videos.delete(id); el.removeAttribute('src'); el.load() } } }

  // ---- picture ----
  const aspect = $derived(p?.shape === 'tall' ? 9 / 16 : 16 / 9)
  const box = $derived.by(() => { const w = Math.min(stageW, stageH * aspect); return { w, h: w / aspect } })
  const visible = $derived(texts.filter((x) => pos >= x.a - 1e-6 && (pos < x.b || (pos >= total - 0.01 && x.b >= total - 0.01))))
  let boxes = [], subBox = null
  $effect(() => {
    if (!overlay || !p) return
    const r = devicePixelRatio, w = box.w, h = box.h
    overlay.width = Math.round(w * r); overlay.height = Math.round(h * r)
    const g = overlay.getContext('2d')
    g.scale(r, r)
    boxes = visible.map((e) => ({ e, ...drawFaded(g, w, h, e.t, e.t.id === text?.id && !on ? 1 : fadeAt(pos - e.a, e.t.end - e.t.start, e.t)) }))
    subBox = items[here] ? drawSubs(g, w, h, p.style, showing(items[here].cues, p.style.mode, local)) : null
    g.strokeStyle = '#ff6b4d'; g.lineWidth = 1.5
    if (subBox && !on && ['cue', 'subs'].includes(sel?.kind)) g.strokeRect(subBox.x, subBox.y, subBox.w, subBox.h)
    const b = boxes.find((b) => b.e.t.id === text?.id)
    if (b) { g.strokeRect(b.x, b.y, b.w, b.h)
      if (text.shape) { const [x, y] = knob(text); g.fillStyle = '#fff'; g.beginPath(); g.arc(x, y, 6, 0, 7); g.fill(); g.stroke() } }
  })
  /// Handle at the tip of a symbol: drag it to turn and resize.
  const knob = (t) => { const d = t.size * box.h * 1.12; return [t.x * box.w + Math.cos(t.angle) * d, t.y * box.h + Math.sin(t.angle) * d] }
  const inside = (b, x, y) => b && x >= b.x && x <= b.x + b.w && y >= b.y && y <= b.y + b.h
  function press(e) {
    if (e.button) return
    const r = overlay.getBoundingClientRect(), x = e.clientX - r.left, y = e.clientY - r.top
    if (text?.shape && visible.some((v) => v.t.id === text.id) && Math.hypot(x - knob(text)[0], y - knob(text)[1]) < 14) {
      mark(); const t = text
      drag(e, (_, __, ev) => {
        const dx = ev.clientX - r.left - t.x * box.w, dy = ev.clientY - r.top - t.y * box.h
        t.angle = Math.atan2(dy, dx); t.size = Math.max(0.03, Math.min(0.5, Math.hypot(dx, dy) / box.h / 1.12))
      })
      return
    }
    const hit = boxes.findLast((b) => inside(b, x, y))
    if (hit) {
      mark(); const t = texts.find((v) => v.t.id === hit.e.t.id).t, a = t.x, b = t.y
      sel = { kind: 'text', id: t.id }
      drag(e, (dx, dy) => { t.x = Math.max(0, Math.min(1, a + dx / box.w)); t.y = Math.max(0, Math.min(1, b + dy / box.h)) }, moveless)
    } else if (inside(subBox, x, y)) {
      // The box is kept inside the picture, so moving starts from where it is seen.
      mark(); const st = p.style, cx = (subBox.x + subBox.w / 2) / box.w, by = (subBox.y + subBox.h) / box.h
      if (!['cue', 'subs'].includes(sel?.kind)) sel = { kind: 'subs' }
      drag(e, (dx, dy) => { const nx = cx + dx / box.w; st.x = Math.abs(nx - 0.5) < 0.015 ? 0.5 : Math.max(0, Math.min(1, nx)); st.y = Math.max(0.05, Math.min(1, by + dy / box.h)) }, moveless)
    } else if (total) on ? player.pause() : player.play()
  }

  // ---- timeline ----
  let holding = false, moved = false
  function drag(e, move, done) {
    holding = true; moved = false
    e.preventDefault(); e.stopPropagation()
    if (document.activeElement instanceof HTMLElement) document.activeElement.blur()
    const x0 = e.clientX, y0 = e.clientY, el = e.currentTarget
    el.setPointerCapture(e.pointerId)
    const m = (ev) => { moved ||= Math.hypot(ev.clientX - x0, ev.clientY - y0) > 2; if (moved) move(ev.clientX - x0, ev.clientY - y0, ev) }
    const u = () => { el.removeEventListener('pointermove', m); el.removeEventListener('pointerup', u); el.removeEventListener('pointercancel', u); holding = false; done?.() }
    el.addEventListener('pointermove', m); el.addEventListener('pointerup', u); el.addEventListener('pointercancel', u)
  }
  /// Only a click, so there is nothing to undo.
  const moveless = () => { if (!moved) forget() }
  const fitted = $derived(total && viewW ? viewW / total : 1), scale = $derived(frozen ?? fitted * level), most = $derived(Math.max(1.01, 160 / fitted))
  const timeAt = (x) => Math.max(0, Math.min(total, (x - strip.getBoundingClientRect().left) / scale))
  function scrub(e) {
    if (e.button) return
    player.seek(timeAt(e.clientX)); drag(e, (_, __, ev) => player.seek(timeAt(ev.clientX)))
  }
  async function zoomTo(v, at = Math.max(0, Math.min(viewW, pos * scale - viewL))) {
    const x = (pane.scrollLeft + at) / scale
    level = Math.max(1, Math.min(most, v))
    await tick()
    pane.scrollLeft = x * scale - at
  }
  function wheel(e) {
    const d = e.deltaY || e.deltaX
    if (e.ctrlKey || e.shiftKey) { e.preventDefault(); zoomTo(level * 1.002 ** -d, Math.max(0, Math.min(viewW, e.clientX - pane.getBoundingClientRect().left))) }
    else if (level > 1 && timeline.scrollHeight <= timeline.clientHeight + 1) { e.preventDefault(); pane.scrollLeft += d }
  }
  $effect(() => { const x = pos * scale; untrack(() => { if (pane && !frozen && !holding && (x < viewL - 1 || x > viewL + viewW + 1)) pane.scrollLeft = x - (on ? 40 : viewW / 2) }) })

  /// Drag a video to another place. Without moving it is a click, which goes to that moment.
  function grab(e, i, k) {
    if (e.button) return
    sel = { kind: 'video', id: i.id }
    const at = timeAt(e.clientX), left = starts[k]
    drag(e, (dx, _, ev) => {
      if (!lift && Math.abs(dx) < 6) return
      const x = timeAt(ev.clientX)
      lift = { id: i.id, dx: dx / scale, to: items.filter((o, n) => o.id !== i.id && starts[n] + length(o) / 2 < x).length }
    }, () => {
      const l = lift; lift = null
      if (!l) { player.seek(at); return }
      const from = items.findIndex((o) => o.id === l.id)
      if (from !== l.to) { mark(); const [x] = p.items.splice(from, 1); p.items.splice(l.to, 0, x) }
      player.seek(starts[l.to] + Math.min(length(i) - 0.05, Math.max(0, at - left)))
    })
  }
  const gap = $derived.by(() => { if (!lift) return null; const rest = items.filter((i) => i.id !== lift.id), n = rest[lift.to]; return n ? starts[items.indexOf(n)] : total })
  function shuffle() {
    if (items.length < 2) return
    mark()
    const was = items.map((i) => i.id).join(), l = [...items]
    do for (let k = l.length - 1; k > 0; k--) { const j = Math.floor(Math.random() * (k + 1)); [l[k], l[j]] = [l[j], l[k]] } while (l.map((i) => i.id).join() === was)
    p.items = l; player.seek(0)
  }
  function shift(by) { mark(); const k = items.indexOf(video), [x] = p.items.splice(k, 1); p.items.splice(k + by, 0, x) }
  /// Text and symbols belong to the video they begin on, so they come along when it moves.
  function moveText(e, x, side) {
    if (e.button) return
    mark(); sel = { kind: 'text', id: x.t.id }
    const t = x.t, a = t.start, b = t.end, off = starts[items.indexOf(x.i)], k = scale
    drag(e, (dx) => {
      const d = dx / k
      if (side === 'start') t.start = Math.max(-off, Math.min(b - 0.2, a + d))
      else if (side === 'end') t.end = Math.min(total - off, Math.max(a + 0.2, b + d))
      else { const m = Math.max(-off - a, Math.min(total - off - b, d)); t.start = a + m; t.end = b + m }
    }, () => { moveless(); if (moved) anchor(x.i, t) })
  }
  function anchor(i, t) {
    const at = starts[items.indexOf(i)] + t.start, k = Math.max(0, starts.findLastIndex((a) => a <= at + 1e-6)), o = items[k], by = at - starts[k] - t.start
    const v = { ...$state.snapshot(t), start: t.start + by, end: t.end + by }
    i.texts = i.texts.filter((q) => q.id !== t.id); o.texts.push(v)
  }
  function moveSound(e, a, side) {
    if (e.button) return
    mark(); sel = { kind: 'sound', id: a.id }
    const s0 = a.start, e0 = a.end, off = a.offset, k = scale
    drag(e, (dx) => {
      const d = dx / k
      if (side === 'start') { a.start = Math.max(0, s0 - off, Math.min(e0 - 0.2, s0 + d)); a.offset = off + a.start - s0 }
      else if (side === 'end') a.end = Math.min(total, s0 - off + a.length, Math.max(s0 + 0.2, e0 + d))
      else { const m = Math.max(-s0, Math.min(Math.max(0, total - e0), d)); a.start = s0 + m; a.end = e0 + m }
    }, () => { moveless(); again() })
  }
  const swap = (x, q) => { x.i.cues = x.i.cues.map((o) => (o.id === q.id ? q : o)) }
  function moveCue(e, x, side) {
    if (e.button) return
    mark(); sel = { kind: 'cue', id: x.q.id }
    const q = $state.snapshot(x.q), len = length(x.i), k = scale
    drag(e, (dx) => {
      const d = dx / k
      if (side === 'start') swap(x, retimed(q, Math.max(0, Math.min(q.end - 0.2, q.start + d)), q.end))
      else if (side === 'end') swap(x, retimed(q, q.start, Math.min(len, Math.max(q.start + 0.2, q.end + d))))
      else { const m = Math.max(-q.start, Math.min(len - q.end, d)); swap(x, retimed(q, q.start + m, q.end + m)) }
    }, () => { moveless(); if (!moved) player.seek(x.a + 0.01) })
  }

  // ---- rows ----
  function stack(list) {
    const ends = []
    const rows = [...list].sort((a, b) => a.a - b.a).map((x) => { let k = ends.findIndex((e) => e <= x.a + 1e-6); if (k < 0) k = ends.length; ends[k] = x.b; return { x, k } })
    return { rows, count: Math.max(1, ends.length) }
  }
  const groups = $derived([
    { kind: 'cue', icon: 'subs', name: 'Subtitles', ...stack(cues) },
    { kind: 'text', icon: 'text', name: 'Text', ...stack(texts.filter((x) => !x.t.shape)) },
    { kind: 'text', icon: 'shapes', name: 'Symbols', ...stack(texts.filter((x) => x.t.shape)) },
    { kind: 'sound', icon: 'music', name: 'Sounds', ...stack((p?.sounds ?? []).map((t) => ({ t, a: t.start, b: Math.min(total, t.end) })).filter((x) => x.b - x.a > 0.05)) },
  ].filter((g) => g.rows.length))
  const strips = new SvelteMap()
  let filming = Promise.resolve(), closed = false
  $effect(() => () => { closed = true })
  // One at a time, so adding many videos doesn't keep the PC busy.
  $effect(() => { for (const i of items) { const v = playing(i); if (untrack(() => strips.has(v.file))) continue
    untrack(() => strips.set(v.file, null))
    filming = filming.then(async () => {
      if (closed) return
      const count = Math.min(40, Math.max(6, Math.ceil(v.seconds)))
      try { strips.set(v.file, { img: await createImageBitmap(new Blob([await invoke('filmstrip', { file: v.file, seconds: v.seconds, count })])), count }) } catch {}
    }) } })
  function sheet(cv, h) {
    const r = devicePixelRatio
    cv.width = Math.max(1, Math.round(viewW * r)); cv.height = Math.round(h * r)
    const g = cv.getContext('2d'); g.scale(r, r)
    return g
  }
  $effect(() => {
    if (!film || !viewW) return
    const h = 58, g = sheet(film, h), all = items.map((i, k) => ({ i, l: (starts[k] + (lift?.id === i.id ? lift.dx : 0)) * scale - viewL, w: length(i) * scale }))
    // The one being dragged goes on top.
    for (const { i, l, w } of [...all.filter((x) => x.i.id !== lift?.id), ...all.filter((x) => x.i.id === lift?.id)]) {
      if (l > viewW || l + w < 0) continue
      const f = strips.get(playing(i).file)
      g.save(); g.beginPath(); g.roundRect(l, 0, w, h, 7); g.clip(); g.globalAlpha = 1; g.fillStyle = '#292c32'; g.fillRect(l, 0, w, h)
      g.globalAlpha = lift?.id === i.id ? 0.7 : c.working[i.id] != null ? 0.4 : 1
      if (f) {
        const sw = f.img.width / f.count, fw = (sw / f.img.height) * h
        for (let k = Math.max(0, Math.floor(-l / fw)); k * fw < w && l + k * fw < viewW; k++) g.drawImage(f.img, Math.min(f.count - 1, Math.floor((((k + 0.5) * fw) / w) * f.count)) * sw, 0, sw, f.img.height, l + k * fw, 0, fw + 0.5, h)
      }
      g.restore()
    }
  })
  $effect(() => {
    if (!ruler || !viewW || !total) return
    const g = sheet(ruler, 24), step = [0.5, 1, 2, 5, 10, 15, 30, 60, 120, 300, 600].find((v) => v * scale >= 64) ?? 1200
    g.font = "12px 'Segoe UI Variable Text', 'Segoe UI', sans-serif"; g.fillStyle = getComputedStyle(document.documentElement).getPropertyValue('--soft')
    for (let k = Math.max(0, Math.floor(viewL / scale / (step / 5)) - 5); k * (step / 5) < total; k++) {
      const x = k * (step / 5) * scale - viewL, big = k % 5 === 0
      if (x > viewW) break
      g.globalAlpha = big ? 0.9 : 0.4; g.fillRect(x, big ? 14 : 18, 1, big ? 8 : 4)
      if (big) g.fillText(step < 1 ? clock(k * (step / 5)) : time(k * (step / 5)), x + 4, 15)
    }
  })

  // ---- adding and changing ----
  function addText(shape) {
    if (!total) return
    mark(); player.pause()
    const at = Math.min(local, Math.max(0, length(items[here]) - 0.5)), len = shape ? 2 : 3
    const t = { id: uid(), text: shape ? 'Arrow' : 'Your text', start: at, end: at + Math.min(len, total - starts[here] - at), x: 0.5, y: shape ? 0.5 : 0.2, size: shape ? 0.12 : 0.07, color: shape ? '#ff2d2d' : '#ffffff', fade_in: 0, fade_out: 0, ...(shape ? { shape: 'arrow', angle: Math.PI / 4 } : {}) }
    items[here].texts.push(t); sel = { kind: 'text', id: t.id }
  }
  async function addSound() {
    player.pause()
    const file = await call('pick_sound')
    if (!file) return
    let len
    try { len = await player.loadSound(file) } catch (e) { return note(String(e), true) }
    mark()
    const from = Math.min(pos, Math.max(0, total - 0.5)), a = { id: uid(), file, name: file.split(/[\\/]/).pop().replace(/\.[^.]+$/, ''), length: len, start: from, end: Math.min(total, from + len), offset: 0, volume: 0.5, fade_in: 0, fade_out: 0 }
    p.sounds.push(a); sel = { kind: 'sound', id: a.id }
  }
  function addCue() {
    mark(); player.pause()
    const a = Math.min(local, Math.max(0, length(items[here]) - 0.5)), b = Math.min(length(items[here]), a + 2), who = cue?.q.who ?? speakers[0] ?? voices(items[here])[0]?.who ?? 'other'
    const q = reworded({ id: uid(), who, text: '', start: a, end: b, words: [] }, 'New subtitle')
    items[here].cues = [...items[here].cues, q].sort((x, y) => x.start - y.start); sel = { kind: 'cue', id: q.id }
  }
  function remove() {
    if (!(video || text || sound || cue)) return
    mark()
    if (video) { const k = items.indexOf(video); p.items.splice(k, 1); sel = p.items[k] ? { kind: 'video', id: p.items[k].id } : null; return }
    if (text) for (const i of items) i.texts = i.texts.filter((t) => t.id !== sel.id)
    if (sound) { p.sounds = p.sounds.filter((a) => a.id !== sel.id); again() }
    if (cue) { cue.i.cues = cue.i.cues.filter((q) => q.id !== sel.id); sel = { kind: 'subs' }; return }
    sel = null
  }
  const set = (o, k, v) => { mark(k + (o.id ?? '')); o[k] = v }
  function edit() { player.pause(); editItem(video) }
  function keys(e) {
    if (document.querySelector('dialog[open]') || (/^(INPUT|TEXTAREA|SELECT)$/.test(e.target.tagName) && e.target.type !== 'range')) return
    const k = e.key.toLowerCase()
    if (k === ' ') { e.preventDefault(); e.stopPropagation(); if (!e.repeat && total) on ? player.pause() : player.play(); return }
    if (e.ctrlKey && k === 'z') e.shiftKey ? redo() : undo()
    else if (e.ctrlKey && k === 'y') redo()
    else if (e.ctrlKey || e.altKey) return
    else if (k === 'delete' || k === 'backspace') remove()
    else if (k === 'enter' && video && e.target.tagName !== 'BUTTON') edit()
    else if ((k === 'arrowleft' || k === 'arrowright') && e.target.type !== 'range') { player.pause(); player.seek(pos + (k === 'arrowleft' ? -1 : 1) * (e.shiftKey ? 5 : 1)) }
    else return
    e.preventDefault()
  }
  function icon(cv, k) { const g = cv.getContext('2d'); g.translate(20, 20); g.scale(13, 13); g.lineWidth = 0.26; g.lineCap = g.lineJoin = 'round'; g.strokeStyle = '#f1eee8'; g.stroke(shapePath(k)) }
  /// The line being spoken stays in view in the list.
  const spoken = $derived(cues.findLast((x) => pos >= x.a - 1e-6 && pos < x.b)?.q.id)
  function follow(el, id) { const go = (v) => { if (v === spoken || v === cue?.q.id) el.scrollIntoView({ block: 'nearest' }) }; $effect(() => go(id())) }
  const secs = (v) => (v ? v.toFixed(2).replace(/0$/, '') + ' s' : 'Off'), pct = (v) => Math.round(v * 100) + '%'
  const clock = (t) => `${Math.floor(t / 60)}:${(t % 60).toFixed(1).padStart(4, '0')}`
  const COLORS = [['#ffffff', 'White'], ['#ff2d2d', 'Red'], ['#ffd84d', 'Yellow'], ['#5fd3a4', 'Green'], ['#7cc4ff', 'Blue'], ['#a9b0ff', 'Lilac'], ['#111111', 'Black']]

  // ---- saving ----
  /// Draws every text and subtitle, sends them over and returns what the exporter needs.
  async function order(W, H, stopped) {
    let n = 0, batch = []
    const send = async (last) => { if (batch.length >= 12 || (last && batch.length)) { const from = n - batch.length; await invoke('comp_pictures', { from, pngs: batch }); batch = [] } if (stopped()) throw 'Cancelled' }
    const put = async (cv) => { batch.push(png(cv)); n++; await send(); return n - 1 }
    const make = (w, h) => { const cv = document.createElement('canvas'); cv.width = w; cv.height = h; return [cv, cv.getContext('2d', { willReadFrequently: true })] }
    const [big, g] = make(W, H), shown = []
    for (const x of texts) {
      if (!x.t.text.trim()) continue
      g.clearRect(0, 0, W, H); drawItem(g, W, H, x.t)
      shown.push({ png: await put(big), a: x.a, b: x.b, t: x.t })
    }
    const style = $state.snapshot(p.style), frames = items.map((i) => pictures($state.snapshot(i.cues), style.mode, length(i)))
    // Subtitles only take a strip of the picture, which makes hundreds of them quick to save.
    let top = H, bottom = 0, blank = null
    for (const f of frames.flat()) { const b = drawSubs(g, W, H, style, f.show); if (b) { top = Math.min(top, b.y); bottom = Math.max(bottom, b.y + b.h) } }
    const known = new Map()
    if (bottom > top) {
      top = Math.max(0, Math.floor(top)) & ~1; bottom = Math.min(H, Math.ceil(bottom / 2) * 2)
      const [cv, q] = make(W, bottom - top)
      blank = [await put(cv), top]
      q.translate(0, -top)
      for (const f of frames.flat()) if (!known.has(f.key)) { q.clearRect(0, top, W, bottom - top); drawSubs(q, W, H, style, f.show); known.set(f.key, await put(cv)) }
    }
    await send(true)
    const parts = items.map((i, k) => {
      const s0 = starts[k], s1 = s0 + length(i)
      return {
        file: playing(i).file,
        overlays: shown.filter((x) => x.a < s1 - 1e-3 && x.b > s0 + 1e-3).map((x) => ({ png: x.png, start: Math.max(0, x.a - s0), end: x.b > s1 - 1e-3 && (x.b > s1 + 1e-3 || !x.t.fade_out) ? s1 - s0 + 1 : x.b - s0, fade_in: x.a >= s0 - 1e-3 ? x.t.fade_in : 0, fade_out: x.b <= s1 + 1e-3 ? x.t.fade_out : 0 })),
        subtitles: frames[k].map((f) => ({ png: known.get(f.key), start: f.start, end: f.end })),
      }
    })
    const sounds = p.sounds.filter((a) => a.start < total).map((a) => ({ file: a.file, start: a.start, offset: a.offset, seconds: Math.min(a.end, total) - a.start, volume: a.volume, fade_in: a.fade_in, fade_out: a.fade_out }))
    return { parts, sounds, blank }
  }
</script>

<svelte:window onkeydowncapture={keys} />
{#if !ready}<p class="soft wait">Opening your compilation</p>
{:else}
<div class="comp">
  <div class="bar">
    {#if items.length}
      <input type="text" value={p.title} oninput={(e) => set(p, 'title', e.target.value)} aria-label="Name" onkeydown={(e) => e.key === 'Enter' && e.target.blur()} maxlength="80" spellcheck="false" />
      <button onclick={() => picker.show()}><Icon name="plus" />Add clips</button><button onclick={addFiles} disabled={!!c.adding}><Icon name="file" />Add external</button>
      <button onclick={shuffle} disabled={items.length < 2}><Icon name="shuffle" />Randomize order</button>
      <button onclick={() => { player.pause(); subs.show(video) }}><Icon name="subs" />{quiet ? `Subtitles ${pct(c.step.listen ?? c.step.speech ?? 0)}` : 'Subtitles'}</button>
      <span class="grow"></span>
      <button class="main" onclick={() => { player.pause(); saver.show() }} disabled={!!c.adding}><Icon name="check" />Complete</button>
    {/if}
  </div>

  {#if !items.length}
    <div class="start">
      <Icon name="comp" size={44} />
      <h2>Put your best moments in one video</h2>
      <p class="soft">Add clips or any other videos, choose their order, and add text, music and subtitles.</p>
      <div><button class="main" onclick={() => picker.show()} disabled={!!c.adding}><Icon name="plus" />Add clips</button><button onclick={addFiles} disabled={!!c.adding}><Icon name="file" />Add external</button></div>
      {#if c.past.length}<button class="plain" onclick={undo}><Icon name="undo" />Undo</button>{/if}
    </div>
  {:else}
  <div class="work">
    <div class="stage" bind:clientWidth={stageW} bind:clientHeight={stageH}>
      <div class="picture" style="width:{box.w}px;height:{box.h}px">
        {#each near as { i } (i.id + ' ' + playing(i).file)}<!-- svelte-ignore a11y_media_has_caption --><video use:screen={String(i.id)} class={{ fill: p.fill }} src={src(playing(i).file)} preload="auto" playsinline></video>{/each}
        <canvas class="over" bind:this={overlay} onpointerdown={press}></canvas>
      </div>
    </div>

    <aside>
      <div class="add" role="group" aria-label="Add">
        {#each [['text', 'Text', () => addText()], ['shapes', 'Symbol', () => addText(true)], ['music', 'Sound', addSound]] as [ic, name, go]}<button onclick={go} aria-label="Add {name.toLowerCase()}"><Icon name={ic} size={20} />{name}</button>{/each}
      </div>
      {#if video}
        {@const k = items.indexOf(video)}
        <div class="props"><div class="ph"><h3>{video.title}</h3><button class="plain square" aria-label="Done" title="Done" onclick={() => (sel = null)}><Icon name="check" /></button></div>
          <p class="soft">Video {k + 1} of {items.length}, {time(length(video))}{video.edit ? ', edited' : ''}</p>
          <button class="main" onclick={edit}><Icon name="edit" />Edit</button>
          <div class="pair"><button onclick={() => shift(-1)} disabled={k < 1}><Icon name="left" size={16} />Earlier</button><button onclick={() => shift(1)} disabled={k === items.length - 1}>Later<Icon name="right" size={16} /></button></div>
          <button onclick={remove}><Icon name="trash" />Remove</button>
          <p class="soft">Removing it here doesn't delete the video.</p></div>
      {:else if text}
        <div class="props"><div class="ph"><h3>{text.shape ? 'Symbol' : 'Text'}</h3><button class="plain square" aria-label="Done" title="Done" onclick={() => (sel = null)}><Icon name="check" /></button></div>
          {#if text.shape}
            <div class="shapes" role="group" aria-label="Symbol">{#each Object.entries(SHAPES) as [k, name]}<button aria-label={name} title={name} aria-pressed={text.shape === k} onclick={() => { mark(); text.shape = k; text.text = name; if (k !== 'arrow') text.angle = 0 }}><canvas width="40" height="40" use:icon={k}></canvas></button>{/each}</div>
            <Slider label="Size" min={0.03} max={0.5} step={0.005} value={text.size} show={pct} change={(v) => set(text, 'size', v)} />
            <Slider label="Turn" min={-180} max={180} step={1} value={Math.round((text.angle * 180) / Math.PI)} show={(v) => v + '°'} change={(v) => set(text, 'angle', (v * Math.PI) / 180)} />
          {:else}
            <textarea rows="2" value={text.text} oninput={(e) => set(text, 'text', e.target.value)} aria-label="Text"></textarea>
            <Slider label="Size" min={0.03} max={0.2} step={0.005} value={text.size} show={pct} change={(v) => set(text, 'size', v)} />
          {/if}
          <div class="swatches" role="group" aria-label="Colour">{#each COLORS as [v, name]}<button style="background:{v}" aria-label={name} title={name} aria-pressed={text.color === v} onclick={() => { mark(); text.color = v }}></button>{/each}</div>
          <Slider label="Fade in" max={3} step={0.05} value={text.fade_in} show={secs} change={(v) => set(text, 'fade_in', v)} /><Slider label="Fade out" max={3} step={0.05} value={text.fade_out} show={secs} change={(v) => set(text, 'fade_out', v)} /></div>
      {:else if sound}
        <div class="props"><div class="ph"><h3>{sound.name}</h3><button class="plain square" aria-label="Done" title="Done" onclick={() => (sel = null)}><Icon name="check" /></button></div>
          <Slider label="Volume" max={2} step={0.05} value={sound.volume} show={pct} change={(v) => { set(sound, 'volume', v); player.gain('sound ' + sound.id).gain.value = v }} />
          <Slider label="Fade in" max={10} step={0.1} value={sound.fade_in} show={secs} change={(v) => set(sound, 'fade_in', v)} done={again} /><Slider label="Fade out" max={10} step={0.1} value={sound.fade_out} show={secs} change={(v) => set(sound, 'fade_out', v)} done={again} />
          <p class="soft">Sounds stay where they are when you change the order of the videos.</p></div>
      {:else if cues.length && (cue || sel?.kind === 'subs')}
        <div class="props subs"><div class="ph"><h3>Subtitles</h3><button class="plain square" aria-label="Done" title="Done" onclick={() => (sel = null)}><Icon name="check" /></button></div>
          <div class="seg fill" role="group" aria-label="Look">{#each [['lines', 'Lines'], ['words', 'Word by word']] as [k, name]}<button aria-pressed={p.style.mode === k} onclick={() => { if (p.style.mode !== k) { mark(); p.style.mode = k } }}>{name}</button>{/each}</div>
          <Slider label="Size" min={0.03} max={0.12} step={0.0025} value={p.style.size} show={(v) => (v * 100).toFixed(1).replace('.0', '') + '%'} change={(v) => set(p.style, 'size', v)} />
          {#each speakers as w}<div class="who"><span>{WHO[w]}</span><div class="swatches" role="group" aria-label="{WHO[w]} colour">{#each COLORS as [v, name]}<button style="background:{v}" aria-label={name} title={name} aria-pressed={p.style[w] === v} onclick={() => { mark(); p.style[w] = v }}></button>{/each}</div></div>{/each}
          <p class="soft">Drag them on the picture to move them.</p>
          <div class="lines">
            {#each cues as x (x.q.id)}
              <div class={['line', { on: cue?.q.id === x.q.id, now: spoken === x.q.id }]} use:follow={() => x.q.id} style="--c:{p.style[x.q.who]}">
                <span class="soft">{clock(x.a)}</span>
                <textarea rows={Math.max(1, Math.ceil(x.q.text.length / 25))} value={x.q.text} aria-label="Subtitle at {clock(x.a)}" onfocus={() => { sel = { kind: 'cue', id: x.q.id }; if (!on || spoken !== x.q.id) player.seek(x.a + 0.01) }} oninput={(e) => { mark('cue' + x.q.id); swap(x, reworded($state.snapshot(x.q), e.target.value)) }} onkeydown={(e) => { if (e.key === 'Enter') { e.preventDefault(); e.target.closest('.line').nextElementSibling?.querySelector('textarea')?.focus() } }}></textarea>
                {#if cue?.q.id === x.q.id}<select aria-label="Who says it" value={x.q.who} onchange={(e) => { mark(); swap(x, { ...$state.snapshot(x.q), who: e.target.value }) }}>{#each Object.entries(WHO) as [k, name]}<option value={k}>{name}</option>{/each}</select>
                  <button class="plain square" aria-label="Delete subtitle" title="Delete" onclick={remove}><Icon name="trash" size={16} /></button>{/if}
              </div>
            {/each}
          </div>
          <button onclick={addCue}><Icon name="plus" size={16} />Add one here</button></div>
      {:else}
        <p class="soft hint">Click a video to edit or remove it, and drag it to change the order. Your compilation is remembered, and your videos are never changed.</p>
      {/if}
      {#if !(text || sound || cue || sel?.kind === 'subs')}
        <div class="props"><div class="seg fill" role="group" aria-label="Shape">{#each [['wide', 'wide', '16:9'], ['tall', 'tall', 'Vertical']] as [v, ic, name]}<button aria-pressed={p.shape === v} onclick={() => { if (p.shape !== v) { mark(); p.shape = v } }}><Icon name={ic} />{name}</button>{/each}</div>
          <label class="clean"><span>Fill the picture<small>Cuts off edges instead of showing black bars</small></span><input type="checkbox" class="switch" checked={p.fill} onchange={(e) => { mark(); p.fill = e.target.checked }} /></label></div>
      {/if}
    </aside>
  </div>

  <div class="tools">
    <button class="play" onclick={() => (on ? player.pause() : player.play())} aria-label={on ? 'Pause' : 'Play'} title="Space"><Icon name={on ? 'pause' : 'play'} size={20} /></button>
    <span class="clock">{clock(pos)} <span class="soft">/ {clock(total)}</span></span>
    <button onclick={edit} disabled={!video} title="Double-click a video"><Icon name="edit" />Edit video</button>
    <button onclick={remove} disabled={!(video || text || sound || cue)} title="Delete"><Icon name="trash" />{video ? 'Remove' : 'Delete'}</button>
    <span class="grow"></span>
    <div class="zoomer2" role="group" aria-label="Timeline zoom" title="Ctrl or Shift + scroll wheel">
      <button class="plain square" aria-label="Zoom timeline out" onclick={() => zoomTo(level / 1.5)} disabled={level <= 1}><Icon name="minus" /></button>
      <input type="range" min="0" max="1" step="0.01" value={Math.log(level) / Math.log(most)} style="--p:{(Math.log(level) / Math.log(most)) * 100}%" oninput={(e) => zoomTo(most ** +e.target.value)} aria-label="Timeline zoom" />
      <button class="plain square" aria-label="Zoom timeline in" onclick={() => zoomTo(level * 1.5)} disabled={level >= most - 0.01}><Icon name="plus" /></button>
    </div>
    <button class="plain square" onclick={undo} disabled={!c.past.length} aria-label="Undo" title="Undo (Ctrl+Z)"><Icon name="undo" /></button><button class="plain square" onclick={redo} disabled={!c.future.length} aria-label="Redo" title="Redo (Ctrl+Y)"><Icon name="redo" /></button>
  </div>

  <div class="timeline" bind:this={timeline}>
    <div class="names"><div class="r0"></div><div class="r1"><Icon name="film" size={16} />Videos</div>
      {#each groups as g (g.name)}<div class={['r2', g.icon]} style="height:{g.count * 30 - 2}px"><Icon name={g.icon} size={16} />{#if g.kind === 'cue'}<button class="link" onclick={() => (sel = { kind: 'subs' })}>{g.name}</button>{:else}{g.name}{/if}</div>{/each}</div>
    <!-- svelte-ignore a11y_no_static_element_interactions -->
    <div class="pane" bind:this={pane} bind:clientWidth={viewW} onscroll={() => (viewL = pane.scrollLeft)}>
    <div class="strip" bind:this={strip} style="width:{Math.max(viewW, Math.floor(total * scale))}px" onpointerdown={scrub}>
      <div class="r0"><canvas class="lane" style="width:{viewW}px" bind:this={ruler}></canvas></div>
      <div class="r1 parts"><canvas class="lane" style="width:{viewW}px" bind:this={film}></canvas>
        {#each items as i, k (i.id)}
          <div class={['part', { on: video?.id === i.id, lifted: lift?.id === i.id }]} role="button" tabindex="0" aria-label="Video {k + 1}, {i.title}" title="{i.title}. Drag to move, double-click to edit." style="left:{(starts[k] + (lift?.id === i.id ? lift.dx : 0)) * scale}px;width:{length(i) * scale}px"
            onpointerdown={(e) => grab(e, i, k)} ondblclick={() => { sel = { kind: 'video', id: i.id }; edit() }} onfocus={() => (sel = { kind: 'video', id: i.id })}>
            {#if length(i) * scale > 46}<span>{c.working[i.id] != null ? `Updating ${pct(c.working[i.id])}` : i.title}</span>{/if}
            {#if i.edit && length(i) * scale > 30}<em title="Edited"><Icon name="edit" size={13} /></em>{/if}
          </div>
        {/each}
        {#if gap !== null}<div class="gap" style="left:{gap * scale}px"></div>{/if}
      </div>
      {#each groups as g (g.name)}<div class="r2 parts" style="height:{g.count * 30 - 2}px">
        {#each g.rows as { x, k } ((x.t ?? x.q).id)}
          {@const o = x.t ?? x.q}
          {@const [a, b] = fit(o.fade_in, o.fade_out, x.b - x.a).map((v) => v * scale)}
          {@const go = (e, side) => (g.kind === 'cue' ? moveCue(e, x, side) : g.kind === 'text' ? moveText(e, x, side) : moveSound(e, x.t, side))}
          <div class={['txt', g.icon, { on: sel?.kind === g.kind && sel.id === o.id }]} style="top:{k * 30}px;left:{x.a * scale}px;width:{Math.max(3, (x.b - x.a) * scale - 1)}px;--c:{p.style[o.who]}" onpointerdown={(e) => go(e)}>
            <u style="width:{a}px"></u><u class="out" style="width:{b}px"></u>
            <b onpointerdown={(e) => go(e, 'start')}></b><span>{o.name ?? o.text}</span><b class="r" onpointerdown={(e) => go(e, 'end')}></b>
          </div>
        {/each}
      </div>{/each}
      <div class="head" style="left:{pos * scale}px"></div>
    </div></div>
  </div>
  {/if}
</div>

<Picker bind:this={picker} add={addClips} />
<SubsDialog bind:this={subs} done={() => (sel = { kind: 'subs' })} />
<SaveDialog bind:this={saver} {order} {total} fresh={() => { startOver(); sel = null; player.seek(0) }} />
{/if}
{#if c.adding}<div class="adding" role="status"><span>Adding {c.adding.name}{c.adding.left > 1 ? ` and ${c.adding.left - 1} more` : ''}{c.adding.value ? `, ${pct(c.adding.value)}` : ''}</span><button onclick={() => call('comp_cancel', { kind: 'import' })}>Stop</button></div>{/if}

<style>
  .comp { flex: 1; min-height: 0; display: flex; flex-direction: column; } .wait { padding: 28px; }
  .bar, .tools { display: flex; align-items: center; gap: 10px; padding: 4px 20px 12px; } .tools { padding-block: 12px; } .bar:empty { display: none; }
  .bar input { width: 190px; flex: 0 1 190px; font-weight: 600; background: none; border-color: transparent; } .bar input:hover, .bar input:focus { border-color: var(--line); background: var(--raised); }
  @media (max-width: 1050px) { .bar { gap: 6px; } .bar button { padding-inline: 9px; font-size: 14px; } .bar input { flex-basis: 130px; } }
  .grow { flex: 1; }
  .start { margin: auto; display: grid; justify-items: center; gap: 12px; text-align: center; padding: 20px 28px 80px; } .start p { max-width: 420px; } .start div { display: flex; gap: 10px; margin-top: 10px; } .start > :global(svg) { color: var(--soft); }
  .seg { display: flex; padding: 3px; gap: 2px; background: var(--bg); border-radius: 10px; } .seg button { flex: 1; background: none; border-color: transparent; color: var(--soft); padding: 4px; font-size: 14px; border-radius: 7px; } .seg [aria-pressed='true'] { background: #3a3e47; color: var(--text); }
  .work { flex: 1; min-height: 0; display: grid; grid-template-columns: minmax(0, 1fr) 284px; gap: 16px; padding: 0 20px; }
  .stage { position: relative; min-height: 0; display: grid; place-items: center; overflow: hidden; }
  .picture { position: relative; background: #000; overflow: hidden; border-radius: 6px; }
  video { position: absolute; inset: 0; width: 100%; height: 100%; object-fit: contain; visibility: hidden; } video.fill { object-fit: cover; }
  .over { position: absolute; inset: 0; width: 100%; height: 100%; touch-action: none; }
  aside { background: var(--raised); border-radius: 14px; padding: 12px; overflow-y: auto; min-height: 0; }
  .add { display: grid; grid-template-columns: repeat(3, 1fr); gap: 2px; } .add button { flex-direction: column; gap: 4px; padding: 8px 0 6px; font-size: 12px; background: none; border-color: transparent; } .add button:hover { background: var(--hover); }
  .props { border-top: 1px solid var(--line); margin-top: 10px; padding: 12px 4px 4px; display: grid; grid-template-columns: minmax(0, 1fr); gap: 12px; } .props p { font-size: 13px; line-height: 1.4; } .hint { font-size: 14px; padding: 14px 6px; border-top: 1px solid var(--line); margin-top: 10px; }
  .props > button:not(.main), .pair button { background: var(--bg); }
  .ph { display: flex; justify-content: space-between; align-items: center; } .ph h3 { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-width: 0; } .ph .square { width: 32px; height: 32px; }
  .pair { display: grid; grid-template-columns: 1fr 1fr; gap: 8px; }
  .clean { display: flex; align-items: center; gap: 10px; cursor: pointer; font-weight: 600; font-size: 14px; } .clean span { flex: 1; } .clean small { display: block; font-weight: 400; font-size: 13px; line-height: 1.35; color: var(--soft); }
  textarea { font: inherit; color: var(--text); background: var(--bg); border: 1px solid var(--line); border-radius: 8px; padding: 7px 10px; resize: none; width: 100%; }
  .shapes { display: grid; grid-template-columns: repeat(5, 1fr); gap: 4px; } .shapes button { padding: 7px 0; background: var(--bg); } .shapes [aria-pressed='true'] { background: var(--hover); border-color: var(--text); } .shapes canvas { width: 20px; height: 20px; display: block; }
  .swatches { display: flex; gap: 9px; padding: 2px; } .swatches button { width: 22px; height: 22px; padding: 0; border-radius: 50%; } .swatches [aria-pressed='true'] { outline: 2px solid var(--text); outline-offset: 2px; }
  .who { display: flex; justify-content: space-between; align-items: center; font-size: 14px; color: var(--soft); } .who .swatches button { width: 18px; height: 18px; } .who .swatches { gap: 7px; }
  .lines { display: grid; gap: 4px; }
  .line { display: grid; grid-template-columns: 44px minmax(0, 1fr); align-items: start; gap: 4px 6px; padding: 4px; border-radius: 8px; border-left: 3px solid var(--c); } .line.now { background: var(--hover); } .line.on { background: var(--hover); }
  .line > span { font-size: 12px; font-variant-numeric: tabular-nums; padding-top: 6px; } .line textarea { padding: 4px 8px; font-size: 14px; line-height: 1.35; background: none; border-color: transparent; } .line textarea:hover, .line textarea:focus { background: var(--bg); border-color: var(--line); }
  .line select { grid-column: 2; grid-row: 2; font-size: 13px; padding: 3px 6px; margin-right: 40px; } .line button { grid-column: 2; grid-row: 2; justify-self: end; width: 30px; height: 30px; }
  .play { width: 44px; height: 44px; padding: 0; border-radius: 50%; background: var(--text); border-color: var(--text); color: var(--bg); } .play:hover:not(:disabled), .play:active:not(:disabled) { background: #fff; border-color: #fff; }
  .clock { font-variant-numeric: tabular-nums; min-width: 122px; }
  .zoomer2 { display: flex; align-items: center; } .zoomer2 input { width: 90px; }
  .timeline { display: grid; grid-template-columns: 110px minmax(0, 1fr); gap: 14px; padding: 0 20px 14px; max-height: 40vh; overflow-y: auto; flex: none; }
  .r0 { height: 24px; } .r1 { height: 58px; margin-bottom: 6px; } .r2 { margin-bottom: 6px; }
  .names .r1, .names .r2 { display: flex; align-items: center; gap: 9px; font-weight: 600; font-size: 14px; } .names .r2 { align-items: flex-start; padding-top: 4px; } .names .r2 :global(svg) { margin-top: 2px; }
  .link { background: none; border: 0; padding: 0; font-size: 14px; } .link:hover:not(:disabled) { background: none; text-decoration: underline; }
  .pane { overflow-x: auto; overflow-y: hidden; min-width: 0; padding-bottom: 2px; }
  .strip { position: relative; cursor: pointer; touch-action: none; min-width: 100%; } .parts { position: relative; }
  .lane { position: sticky; left: 0; display: block; height: 100%; pointer-events: none; }
  .part, .txt { position: absolute; top: 0; bottom: 0; border-radius: 7px; overflow: hidden; display: flex; align-items: center; }
  .part { border: 2px solid #d8d5cf; align-items: flex-end; cursor: grab; } .part:focus-visible { outline: none; } .part.on { border-color: var(--hot); box-shadow: 0 0 0 1px var(--hot); } .part.lifted { z-index: 3; cursor: grabbing; box-shadow: 0 6px 18px #000a; }
  .part span { padding: 0 6px; margin: 0 4px 4px; font-size: 12px; font-weight: 600; background: #17181cd0; border-radius: 4px; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; pointer-events: none; }
  .part em { position: absolute; right: 4px; top: 4px; background: var(--hot); color: var(--hot-ink); border-radius: 4px; padding: 2px; }
  .gap { position: absolute; top: -4px; bottom: -4px; width: 4px; margin-left: -2px; border-radius: 2px; background: var(--hot); z-index: 4; pointer-events: none; }
  .txt { cursor: grab; bottom: auto; height: 28px; border: 1px solid #4a4e57; background: var(--hover); } .txt.text { background: #38322a; border-color: #5d5240; } .txt.shapes { display: flex; background: #3a2a2d; border-color: #633f45; } .txt.music { background: #322b3c; border-color: #53456a; }
  .txt.subs { background: color-mix(in srgb, var(--c) 16%, var(--bg)); border-color: color-mix(in srgb, var(--c) 55%, var(--bg)); } .txt.txt.on { border-color: var(--hot); box-shadow: 0 0 0 1px var(--hot); }
  .txt span { padding: 0 11px; font-size: 13px; font-weight: 600; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; pointer-events: none; }
  .txt b { position: absolute; left: 0; top: 0; bottom: 0; width: min(7px, 30%); background: #ffffff30; cursor: ew-resize; } .txt b.r { left: auto; right: 0; } .txt.on b { background: var(--hot); }
  u { position: absolute; left: 0; top: 0; bottom: 0; background: #0b0c0eb0; clip-path: polygon(0 0, 100% 0, 0 100%); pointer-events: none; } u.out { left: auto; right: 0; clip-path: polygon(0 0, 100% 0, 100% 100%); }
  .head::before { content: ''; position: absolute; left: -5px; top: 0; border: 6px solid transparent; border-top: 9px solid var(--hot); border-bottom: 0; }
  .head { position: absolute; top: 8px; bottom: 0; width: 2px; margin-left: -1px; background: var(--hot); pointer-events: none; z-index: 2; }
  .adding { position: fixed; left: 50%; bottom: 20px; transform: translateX(-50%); z-index: 12; background: var(--raised); border: 1px solid var(--line); border-radius: 12px; padding: 10px 10px 10px 18px; display: flex; align-items: center; gap: 16px; box-shadow: 0 8px 24px #0008; } .adding span { max-width: 50vw; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
</style>

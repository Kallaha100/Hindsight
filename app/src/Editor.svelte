<script>
  import { onMount, tick, untrack } from 'svelte'
  import { invoke } from '@tauri-apps/api/core'
  import { SvelteMap } from 'svelte/reactivity'
  import { listen } from '@tauri-apps/api/event'
  import { s, call, src, time, loadClips, note } from './store.svelte.js'
  import { Player, drawItem, drawFaded, zoomAt, windowOf, fadeAt, fit, shapePath, SHAPES, CURVES } from './player.js'
  import { STYLE, showing, drawSubs, reworded, retimed } from './subs.js'
  import { placed, apart, audible, base } from './place.js'
  import { transcribe, whose, step, busy } from './speech.svelte.js'
  import { matches } from './search.js'
  import { whole, levelAt, shown as blocks, curve, take } from './sound.js'
  import { buildRequest, freshEdit, shapeOf, widthOf } from './request.js'
  import Icon from './Icon.svelte'
  import Slider from './Slider.svelte'
  import Search from './Search.svelte'
  import SubsDialog from './SubsDialog.svelte'
  import SubsPanel from './SubsPanel.svelte'
  /// `nested` is set while editing one video of a compilation: { edit, title, done(edit, title), leave() }.
  let { clip, nested = null } = $props()

  let n = 0
  const uid = () => ++n
  const start = $state.snapshot(clip)
  const fresh = () => freshEdit(start, s.config.clean_percent)
  const untouched = JSON.stringify(fresh())
  uid()
  let edit = $state(fresh())
  let cleaning = $state(0)
  let title = $state(start.title)
  let used = $state([start]) // every clip taking part
  let past = $state([]), future = $state([])
  let pos = $state(0), playing = $state(false), loading = $state(true)
  let sel = $state(null) // { kind: 'part' | 'text' | 'zoom' | 'sound' | 'cue' | 'subs', id }
  let job = $state(null), picker = $state(), asking = $state(), subs = $state(), query = $state('')
  let stage, overlay = $state(), strip = $state(), pane = $state(), timeline = $state(), waves = $state({}), film = $state(), ruler = $state()
  let stageW = $state(0), stageH = $state(0), frozen = $state(null), viewW = $state(0), viewL = $state(0)
  let level = $state(1), showCuts = $state(true) // how far the timeline is zoomed in, and whether removed footage is on it

  const player = new Player(() => edit, (t, p) => { pos = t; playing = p })
  const total = $derived(edit.segments.reduce((a, x) => a + x.end - x.start, 0))
  const starts = $derived.by(() => { let a = 0; return edit.segments.map((x) => { const r = a; a += x.end - x.start; return r }) })
  /// What the timeline shows, left to right: the parts that are kept (`i`) and the footage cut out around them.
  /// `x` and `d` are its place and length in seconds of timeline, `t` in the finished video, `a` in its own clip.
  const layout = $derived.by(() => {
    const cuts = []
    if (showCuts) for (const file of new Set(edit.segments.map((g) => g.file))) {
      const mine = edit.segments.filter((g) => g.file === file).sort((a, b) => a.start - b.start), len = used.find((c) => c.file === file).seconds
      let at = 0
      for (const g of [...mine, { start: len, end: len }]) { if (g.start - at > 0.02) cuts.push({ file, a: at, b: g.start }); at = Math.max(at, g.end) }
    }
    const list = []
    let x = 0
    const put = (p) => { list.push({ ...p, x }); x += p.d }
    // Each cut goes behind the part it followed, or else before the part that came after it.
    const near = (a, b) => Math.abs(a - b) < 1e-3
    const gap = (c, i, side) => { c.done = true; put({ cut: true, id: `${c.file} ${side} ${edit.segments[i].id}`, file: c.file, a: c.a, d: c.b - c.a, i, side, t: side === 'end' ? starts[i] + edit.segments[i].end - edit.segments[i].start : starts[i] }) }
    edit.segments.forEach((g, i) => {
      for (const c of cuts) if (!c.done && c.file === g.file && near(c.b, g.start) && !edit.segments.some((o) => o.file === g.file && near(o.end, c.a))) gap(c, i, 'start')
      put({ id: g.id, file: g.file, a: g.start, d: g.end - g.start, i, t: starts[i] })
      for (const c of cuts) if (!c.done && c.file === g.file && near(c.a, g.end)) gap(c, i, 'end')
    })
    return { list, parts: list.filter((p) => !p.cut), span: x }
  })
  const fitted = $derived(layout.span && viewW ? viewW / layout.span : 1)
  const scale = $derived(frozen ?? fitted * level) // pixels per second
  const toX = (t, end = false) => { const p = layout.parts.find((p) => (end ? t <= p.t + p.d + 1e-6 : t < p.t + p.d - 1e-6)) ?? layout.parts.at(-1); return p ? p.x + Math.max(0, Math.min(p.d, t - p.t)) : 0 }
  const toT = (x) => { const p = layout.list.find((p) => x < p.x + p.d) ?? layout.list.at(-1); return p.cut ? p.t : p.t + Math.max(0, Math.min(p.d, x - p.x)) }
  const order = { game: 0, discord: 1, mic: 2, app: 3 }
  const tracks = $derived.by(() => {
    const m = new Map()
    for (const c of used) if (edit.segments.some((x) => x.file === c.file)) for (const t of c.tracks) if (!m.has(t.id)) m.set(t.id, t)
    return [...m.values()].sort((a, b) => order[a.kind] - order[b.kind] || a.name.localeCompare(b.name))
  })
  const aspect = start.width / start.height
  const box = $derived.by(() => { const w = Math.min(stageW, stageH * aspect); return { w, h: w / aspect } })
  // The 16:9 crop only makes sense for screens wider than that.
  const CROPS = [[null, 'full', 'Full'], ...(aspect > 1.85 ? [['16:9', 'wide', '16:9']] : []), ['9:16', 'tall', 'Vertical 9:16']]
  const ratio = $derived(shapeOf(edit))
  const outW = $derived(widthOf(edit, start))
  const frame = $derived.by(() => { const w = (box.w * outW) / start.width; return { w, left: (box.w - w) * (edit.crop ? edit.cropX : 0) } })
  const part = $derived(sel?.kind === 'part' ? edit.segments.findIndex((x) => x.id === sel.id) : -1)
  /// The sound track being worked on, and the selected piece of it.
  const lane = $derived(['audio', 'hole', 'lane'].includes(sel?.kind) ? sel.track : null)
  const snd = $derived.by(() => {
    if (sel?.kind !== 'audio') return null
    const g = edit.segments.find((x) => x.id === sel.seg), p = g && (g.audio?.[sel.track] ?? [whole(used.find((c) => c.file === g.file).seconds)])[sel.i]
    return p ? { g, p, i: sel.i, name: tracks.find((t) => t.id === sel.track)?.name } : null
  })
  const cut = $derived(sel?.kind === 'cut' ? layout.list.find((p) => p.cut && p.id === sel.id) : null)
  const text = $derived(sel?.kind === 'text' ? edit.texts.find((x) => x.id === sel.id) : null)
  const zoom = $derived(sel?.kind === 'zoom' ? edit.zooms.find((x) => x.id === sel.id) : null)
  const sound = $derived(sel?.kind === 'sound' ? edit.sounds.find((x) => x.id === sel.id) : null)
  /// The subtitles as they are in the edited video. The edit itself has them in seconds of their clips.
  const cues = $derived(edit.subs ? placed($state.snapshot(edit.subs.cues), $state.snapshot(edit.segments)) : [])
  const cue = $derived(sel?.kind === 'cue' ? cues.find((x) => x.q === sel.id) : null)
  const subbing = $derived(cues.length > 0 && (!!cue || sel?.kind === 'subs'))
  const spoken = $derived(cues.findLast((x) => pos >= x.start - 1e-6 && pos < x.end)?.id)
  // While a zoom is being set up, show the whole picture with a frame on it instead of the effect.
  const shown = $derived(playing ? pos : Math.floor(pos * start.fps + 1e-3) / start.fps) // whole frames, like the saved clip
  const framing = $derived(zoom && !playing ? windowOf(zoom) : null)
  const view = $derived(framing ? { s: 1, left: 0, top: 0 } : zoomAt(edit.zooms, shown))
  /// How dark the picture is where a part fades.
  const dark = $derived.by(() => { const g = edit.segments[here]; return g && !framing ? 1 - fadeAt(shown - starts[here], g.end - g.start, g) : 0 })
  /// Rows of the timeline. Items that overlap in time are stacked.
  function stack(items) {
    const ends = []
    const rows = [...items].sort((a, b) => a.start - b.start).map((t) => {
      let k = ends.findIndex((e) => e <= t.start + 1e-6)
      if (k < 0) k = ends.length
      ends[k] = t.end
      return { t, k }
    })
    return { rows, count: ends.length }
  }
  const groups = $derived([
    { kind: 'cue', icon: 'subs', name: 'Subtitles', list: cues },
    { kind: 'zoom', icon: 'zoom', name: 'Zoom', list: edit.zooms },
    { kind: 'text', icon: 'text', name: 'Text', list: edit.texts.filter((t) => !t.shape) },
    { kind: 'text', icon: 'shapes', name: 'Symbols', list: edit.texts.filter((t) => t.shape) },
    { kind: 'sound', icon: 'music', name: 'Sounds', list: edit.sounds },
  ].filter((g) => g.list.length).map((g) => ({ ...g, ...stack(g.list) })))
  const here = $derived.by(() => { let i = starts.findLastIndex((a) => a <= pos + 1e-6); return i })
  const canSplit = $derived(here >= 0 && pos - starts[here] > 0.1 && starts[here] + edit.segments[here].end - edit.segments[here].start - pos > 0.1)
  const canSplitSel = $derived(lane ? !!spot && spot.i >= 0 && spot.t - spot.list[spot.i].a > 0.05 && spot.list[spot.i].b - spot.t > 0.05 && canSplitAt(0.02) : sound ? pos - sound.start > 0.1 && sound.end - pos > 0.1 : canSplit)
  function canSplitAt(m) { return here >= 0 && pos - starts[here] > m && starts[here] + edit.segments[here].end - edit.segments[here].start - pos > m }
  const MIN = 0.1
  const before = {} // volume to return to after unmuting

  const snap = () => JSON.stringify($state.snapshot(edit))
  let lastTag = null
  /// Remember the state before a change. Repeated changes with the same tag are one undo step.
  function mark(tag = null) {
    if (tag && tag === lastTag) return
    lastTag = tag
    past.push(snap()); future = []
    if (past.length > 100) past.shift()
  }
  function restore(from, to) {
    if (!from.length) return
    to.push(snap()); edit = JSON.parse(from.pop()); lastTag = null; sel = null
    after()
  }
  const undo = () => restore(past, future), redo = () => restore(future, past)
  /// Keep sound and playhead right after the timeline changed.
  function after() { player.setVolumes(edit.volumes); player.seek(Math.min(pos, player.length)) }

  onMount(() => {
    resume().catch((e) => note(String(e), true)).finally(() => { loading = false; ready = true; draw() })
    const w = (e) => wheel(e)
    timeline.addEventListener('wheel', w, { passive: false }) // has to stop the page itself from zooming
    const un = listen('export', async ({ payload: e }) => {
      if (!job) return
      if (e.state === 'working') job.value = e.value
      else {
        job = null
        if (e.state === 'failed') note(e.message, true)
        if (e.state === 'done') {
          await loadClips(); note('Saved as a new clip')
          leave()
        }
      }
    })
    return () => { gone = true; if (hearing) invoke('comp_cancel', { kind: 'listen' }); un.then((f) => f()); remember(); player.close(); if (job) call('cancel_export') }
  })

  // ---- unfinished edits are kept with the clip ----
  let ready = $state(false), changed = $state(false), stored = null, timer
  const isFresh = () => JSON.stringify($state.snapshot(edit)) === untouched && title === start.title
  async function resume() {
    const v = nested ? $state.snapshot(nested) : await invoke('load_edit', { file: start.file }).catch(() => null)
    if (nested) title = nested.title
    if (v?.edit) {
      // Clips are found by name, in case the folder was moved.
      const e = { ...fresh(), ...v.edit }
      const find = (f) => [start, ...$state.snapshot(s.clips)].find((c) => base(c.file) === base(f))
      const all = e.segments.length
      e.segments = e.segments.filter((g) => find(g.file)).map((g) => ({ ...g, file: find(g.file).file }))
      if (e.segments.length) {
        const extra = [...new Set(e.segments.map((g) => g.file))].filter((f) => f !== start.file).map(find)
        n = Math.max(1, ...['segments', 'texts', 'zooms', 'sounds'].flatMap((k) => e[k].map((x) => x.id)), ...(e.subs?.cues ?? []).map((x) => x.id))
        const lost = []
        for (const f of new Set(e.sounds.map((a) => a.file))) await player.loadSound(f).catch(() => lost.push(f))
        e.sounds = e.sounds.filter((a) => !lost.includes(a.file))
        used = [start, ...extra]; edit = e; title = v.title || start.title
        if (lost.length) note(`${base(lost[0])} is gone, so that sound was left out`, true, 'a sound of an edit is gone')
        else if (e.segments.length < all) note('A clip in this edit was deleted, so its part was left out', true, false)
        clampItems()
      }
    }
    stored = JSON.stringify([$state.snapshot(edit), title])
    await Promise.all(used.map((c) => player.load($state.snapshot(c))))
  }
  function remember() {
    clearTimeout(timer)
    const now = JSON.stringify([$state.snapshot(edit), title])
    if (nested || !ready || now === stored) return Promise.resolve()
    stored = now
    return invoke('store_edit', { file: start.file, edit: isFresh() ? null : { title, edit: $state.snapshot(edit) } }).catch((e) => note(String(e), true))
  }
  $effect(() => { if (!ready) return; void [JSON.stringify(edit), title]; untrack(() => { changed = !isFresh() }); clearTimeout(timer); timer = setTimeout(remember, 400) })
  async function leave() {
    if (nested) { player.pause(); return JSON.stringify([$state.snapshot(edit), title]) === stored ? nested.leave() : asking.showModal() }
    player.pause(); await remember(); await loadClips(); s.editing = null
  }
  /// Hands the edit back to the compilation.
  function complete() { settle(); nested.done(JSON.stringify($state.snapshot(edit)) === untouched ? null : $state.snapshot(edit), title.trim() || start.title) }
  function reset() { mark(); edit = fresh(); title = start.title; sel = null; after() }

  /// A compilation makes its own subtitles. Those made earlier can always be changed.
  const subtitled = $derived(!nested && (s.config.beta || cues.length > 0))
  const hasMic = $derived(tracks.some((t) => t.kind === 'mic'))
  // Clean the microphones once they are needed. Until then the originals play.
  $effect(() => {
    if (!edit.clean_mic) return
    for (const c of used) {
      if (player.cleaned.has(c.file) || !c.tracks.some((t) => t.kind === 'mic')) continue
      untrack(() => cleaning++)
      player.loadClean($state.snapshot(c)).then(() => again(), (e) => { note(String(e), true); edit.clean_mic = false }).finally(() => { cleaning--; draw() })
    }
  })
  function cleanMic(on) { mark(); edit.clean_mic = on; player.setClean() }
  function video(el, file) { player.videos.set(file, el); return { destroy: () => player.videos.delete(file) } }

  // ---- timeline ----
  let holding = false
  function drag(e, move, done) {
    holding = true
    e.preventDefault(); e.stopPropagation()
    const x0 = e.clientX, y0 = e.clientY, el = e.currentTarget
    el.setPointerCapture(e.pointerId)
    const m = (ev) => move(ev.clientX - x0, ev.clientY - y0, ev)
    const u = () => { el.removeEventListener('pointermove', m); el.removeEventListener('pointerup', u); el.removeEventListener('pointercancel', u); holding = false; done?.() }
    el.addEventListener('pointermove', m); el.addEventListener('pointerup', u); el.addEventListener('pointercancel', u)
  }
  function scrub(e) {
    if (e.button) return
    const go = (x) => player.seek(toT((x - strip.getBoundingClientRect().left) / scale))
    go(e.clientX); drag(e, (_, __, ev) => go(ev.clientX))
  }
  /// Copies of everything placed on top of the video.
  const items = () => $state.snapshot({ texts: edit.texts, zooms: edit.zooms, sounds: edit.sounds })
  /// Keeps added items on the same footage when time is taken out (`by` below 0) or put in at `at`.
  function ripple(from, at, by) {
    const cutEnd = at - by
    const go = (t, end) => by < 0 ? (t <= at ? t : t >= cutEnd ? t + by : at) : (end ? t > at + 1e-6 : t >= at - 1e-6) ? t + by : t
    for (const k of ['texts', 'zooms']) edit[k] = from[k].map((t) => ({ ...t, start: go(t.start), end: go(t.end, true) }))
    // Sounds keep playing through a cut.
    edit.sounds = from.sounds.map((a) => { const start = go(a.start); return { ...a, start, end: start + a.end - a.start } })
  }
  function trim(e, i, side) {
    if (e.button) return
    mark(); player.pause()
    const seg = edit.segments[i], a = seg.start, b = seg.end, at = starts[i], was = items(), prev = edit.segments[i - 1], next = edit.segments[i + 1]
    // A part can grow until it meets its neighbour from the same clip.
    const low = prev?.file === seg.file && prev.end <= a + 1e-6 ? prev.end : 0
    const high = next?.file === seg.file && next.start >= b - 1e-6 ? next.start : used.find((c) => c.file === seg.file).seconds
    sel = { kind: 'part', id: seg.id }
    frozen = scale
    const k = scale
    drag(e, (dx) => {
      if (side === 'start') { seg.start = Math.max(low, Math.min(b - MIN, a + dx / k)); ripple(was, at, a - seg.start); player.seek(at) }
      else { seg.end = Math.min(high, Math.max(a + MIN, b + dx / k)); const by = seg.end - b; ripple(was, at + b - a + Math.min(0, by), by); player.seek(at + seg.end - seg.start - 0.03) }
    }, () => { frozen = null; clampItems() })
  }
  function clampItems() {
    const len = player.length
    for (const k of ['texts', 'zooms', 'sounds']) {
      for (const t of edit[k]) t.end = Math.min(t.end, len)
      edit[k] = edit[k].filter((t) => t.end - t.start > 0.15)
    }
  }
  function split() {
    if (!canSplitSel) return
    if (lane) return splitSound()
    if (sound) {
      mark()
      const a = sound, right = { ...$state.snapshot(a), id: uid(), start: pos, offset: a.offset + pos - a.start, fade_in: 0 }
      a.end = pos; a.fade_out = 0; edit.sounds.push(right); sel = { kind: 'sound', id: right.id }; again()
      return
    }
    mark()
    sel = { kind: 'part', id: cutHere() }
    after()
  }
  /// Divides the part under the playhead in two.
  function cutHere() {
    const seg = edit.segments[here], at = seg.start + pos - starts[here], right = { ...$state.snapshot(seg), id: uid(), start: at, fade_in: 0 }
    seg.end = at; seg.fade_out = 0; edit.segments.splice(here + 1, 0, right)
    return right.id
  }

  // ---- one sound track of a part ----
  // Heights on a lane: silence at the bottom, 100% above the middle, 200% at the top.
  const LANE = 46, yOf = (v) => 41 - (v <= 1 ? v * 0.7 : 0.7 + (v - 1) * 0.3) * 36
  const vOf = (y) => { const k = Math.max(0, Math.min(1, (41 - y) / 36)), v = k <= 0.7 ? k / 0.7 : 1 + (k - 0.7) / 0.3; return Math.abs(v - 1) < 0.05 ? 1 : v < 0.03 ? 0 : v }
  const clipLen = (g) => used.find((c) => c.file === g.file).seconds
  /// The pieces of a track, ready to be changed.
  function own(g, id) { g.audio ??= {}; g.audio[id] ??= [whole(clipLen(g))]; return g.audio[id] }
  /// Where the playhead is on the selected track: its part, piece and time in the clip.
  const spot = $derived.by(() => {
    const g = lane && edit.segments[here]
    if (!g) return null
    const t = g.start + pos - starts[here], list = g.audio?.[lane] ?? [whole(clipLen(g))]
    return { g, t, i: list.findIndex((p) => t > p.a && t < p.b), list }
  })
  function splitSound() {
    mark()
    const { g, t, i } = spot, list = own(g, lane), p = list[i], right = { ...$state.snapshot(p), a: t, fade_in: 0 }
    p.b = t; p.fade_out = 0; list.splice(i + 1, 0, right)
    sel = { kind: 'audio', seg: g.id, track: lane, i: i + 1 }; again()
  }
  function addPoint(o, t, v) {
    const k = o.points.findIndex((x) => x[0] > t), i = k < 0 ? o.points.length : k
    o.points.splice(i, 0, [t, v])
    return i
  }
  /// A volume point at the playhead, on the line as it is.
  function pointHere() {
    if (!spot || spot.i < 0) return
    mark()
    const { g, t, i } = spot, o = own(g, lane)[i]
    sel = { kind: 'audio', seg: g.id, track: lane, i, point: addPoint(o, t, levelAt(o, t)) }; again()
  }
  function setLevel(v) {
    mark(`level ${snd.g.id} ${lane} ${snd.i} ${sel.point}`)
    const o = own(snd.g, lane)[snd.i]
    if (o.points[sel.point]) o.points[sel.point][1] = v; else o.gain = v
  }
  function setFade(k, v) { mark(`${k} ${snd.g.id} ${lane} ${snd.i}`); own(snd.g, lane)[snd.i][k] = v }
  function flat() { mark(); const o = own(snd.g, lane)[snd.i]; o.gain = 1; o.points = []; sel = { ...sel, point: undefined }; again() }
  function cutSound() {
    mark()
    const o = own(snd.g, lane)
    if (o[snd.i].points[sel.point]) { const [[, v]] = o[snd.i].points.splice(sel.point, 1); if (!o[snd.i].points.length) o[snd.i].gain = v; sel = { ...sel, point: undefined } }
    else { o.splice(snd.i, 1); sel = null }
    again()
  }
  function fillSound() {
    mark()
    const g = edit.segments.find((x) => x.id === sel.seg), o = own(g, lane), next = o.findIndex((p) => p.a >= sel.b - 1e-3), prev = next < 0 ? o.length - 1 : next - 1
    if (prev >= 0) o[prev].b = next < 0 ? clipLen(g) : o[next].a
    else if (next >= 0) o[next].a = 0
    else o.push(whole(clipLen(g)))
    sel = { kind: 'audio', seg: g.id, track: lane, i: Math.max(0, prev) }; again()
  }
  /// What the pointer is on: a volume point, the volume line, or neither.
  function grip(e, p, id, q) {
    const g = edit.segments[p.i], o = g.audio?.[id]?.[q.i] ?? whole(clipLen(g)), left = strip.getBoundingClientRect().left
    const x = e.clientX - left, y = e.clientY - e.currentTarget.getBoundingClientRect().top, t = p.a + x / scale - p.x
    return { g, o, t, y, point: o.points.findIndex((k) => Math.hypot((p.x + k[0] - p.a) * scale - x, yOf(k[1]) - y) < 9), line: Math.abs(yOf(levelAt(o, t)) - y) < 6 }
  }
  function hover(e, p, id, q) { if (e.buttons) return; const h = grip(e, p, id, q); e.currentTarget.style.cursor = h.point >= 0 ? 'grab' : e.ctrlKey ? 'copy' : h.line ? 'ns-resize' : '' }
  function pressSound(e, p, id, q) {
    if (e.button) return
    const h = grip(e, p, id, q)
    sel = { kind: 'audio', seg: h.g.id, track: id, i: q.i }
    if (h.point < 0 && !h.line && !e.ctrlKey) return // just moves the playhead
    mark()
    const o = own(h.g, id)[q.i], k = h.point >= 0 ? h.point : e.ctrlKey ? addPoint(o, h.t, h.line ? levelAt(o, h.t) : vOf(h.y)) : -1, sc = scale
    if (k >= 0) {
      sel = { ...sel, point: k }
      const [t0, v0] = $state.snapshot(o.points[k]), low = o.points[k - 1]?.[0] ?? o.a - 0.01, high = o.points[k + 1]?.[0] ?? o.b + 0.01
      let moved = h.point < 0
      drag(e, (dx, dy) => { moved ||= !!(dx || dy); o.points[k] = [Math.max(low + 0.01, Math.min(high - 0.01, t0 + dx / sc)), dy ? vOf(yOf(v0) + dy) : v0] }, () => dropped(moved))
    } else {
      const v0 = levelAt(o, h.t), all = $state.snapshot(o.points)
      let moved = false
      drag(e, (dx, dy) => { moved ||= !!dy; const v = vOf(yOf(v0) + dy); if (all.length) o.points = all.map(([t, w]) => [t, Math.max(0, Math.min(2, w + v - v0))]); else o.gain = v }, () => dropped(moved))
    }
  }
  /// Ends a drag on a sound. If nothing moved, it was only a click and not an edit.
  function dropped(moved) { if (moved) again(); else edit = JSON.parse(past.pop()) }
  function trimSound(e, p, id, q, side) {
    if (e.button) return
    mark()
    const g = edit.segments[p.i], list = own(g, id), o = list[q.i], a0 = o.a, b0 = o.b, k = scale
    sel = { kind: 'audio', seg: g.id, track: id, i: q.i }
    // Pulled all the way out again, a piece reaches as far as it did before.
    const low = Math.max(g.start, list[q.i - 1]?.b ?? 0), high = Math.min(g.end, list[q.i + 1]?.a ?? clipLen(g))
    let moved = false
    drag(e, (dx) => {
      moved ||= !!dx
      if (side === 'a') { const a = q.a + dx / k; o.a = a <= low ? Math.min(a0, low) : Math.min(q.b - 0.05, a) }
      else { const b = q.b + dx / k; o.b = b >= high ? Math.max(b0, high) : Math.max(q.a + 0.05, b) }
    }, () => dropped(moved))
  }

  // Hold M while playing to silence just that stretch.
  let punch = $state(null)
  function punchIn() {
    const ids = lane ? [lane] : tracks.map((t) => t.id)
    punch = { from: pos, ids }; player.hush(ids)
  }
  function punchOut() {
    if (!punch) return
    const { from, ids } = punch, to = pos
    punch = null; player.setVolumes(edit.volumes)
    if (to - from < 0.03) return
    mark()
    edit.segments.forEach((g, i) => {
      const a = g.start + Math.max(0, from - starts[i]), b = Math.min(g.end, g.start + to - starts[i])
      if (b <= a) return
      for (const id of ids) if (used.find((c) => c.file === g.file).tracks.some((t) => t.id === id)) g.audio = { ...g.audio, [id]: take($state.snapshot(own(g, id)), a, b) }
    })
    if (sel?.kind === 'audio') sel = { kind: 'lane', track: lane }
  }
  $effect(() => { if (!playing) untrack(punchOut) })
  function mute() {
    if (playing) punchIn()
    else if (snd) { sel = { ...sel, point: undefined }; cutSound() }
    else if (sel?.kind === 'hole') fillSound()
    else note('Hold M while it plays to mute that part')
  }

  // ---- subtitles ----
  let gone = false, hearing = false, lang = $state(localStorage.getItem('subs-lang') ?? 'auto')
  const setLang = (v) => { lang = v; localStorage.setItem('subs-lang', v) }
  const looks = () => { try { return { ...STYLE, ...JSON.parse(localStorage.getItem('subs-style')) } } catch { return { ...STYLE } } }
  const keepLooks = () => localStorage.setItem('subs-style', JSON.stringify(edit.subs.style))
  /// The clips taking part, and those nobody listened to yet.
  const parts = $derived(used.filter((c) => edit.segments.some((g) => g.file === c.file))), unheard = $derived(parts.filter((c) => !edit.subs?.heard.includes(base(c.file))))
  const lost = (l) => edit.subs?.cues.filter((q) => l.some((c) => base(c.file) === q.file)).length ?? 0
  const choices = $derived([
    ...(edit.subs && unheard.length && unheard.length < parts.length ? [{ id: 'new', name: 'Only new clips', small: `${unheard.length} without subtitles. Your changes to the others stay.`, lost: lost(unheard) }] : []),
    { id: 'all', name: edit.subs ? 'Everything again' : 'The whole video', small: 'Every clip in this edit', lost: lost(parts) },
  ])
  function subtitles() {
    player.pause()
    if (cues.length && !busy()) sel = { kind: 'subs' }; else subs.show(choices[0].id)
  }
  /// Whether a voice was muted or cut out at this moment of its clip.
  function silent(c, tracks, t) {
    const here = edit.segments.filter((g) => g.file === c.file && t >= g.start && t < g.end)
    return here.length > 0 && here.every((g) => tracks.every((x) => { const o = g.audio?.[x.id], p = o?.find((p) => t >= p.a && t < p.b); return o && !(p && levelAt(p, t) > 0.02) }))
  }
  async function hear(scope, download) {
    let list
    hearing = true
    try {
      const r = await transcribe(() => {
        if (gone) throw 'Cancelled'
        list = (scope === 'new' ? unheard : parts).map((c) => ({ c, voices: c.tracks.filter((t) => whose(t) && (edit.volumes[t.id] ?? 1) > 0.001) }))
        const v = list.flatMap((x, item) => x.voices.map((t) => ({ item, who: whose(t), file: x.c.file, stream: t.stream })))
        if (!v.length) throw 'There is no microphone or Discord sound to listen to, or it is muted'
        return $state.snapshot(v)
      }, lang, download)
      if (gone) return -1
      const files = list.map((x) => base(x.c.file))
      const found = audible(r.cues.filter((q) => q.start < list[q.item].c.seconds), (q, t) => silent(list[q.item].c, list[q.item].voices.filter((x) => whose(x) === q.who), t))
        .map(({ item, ...q }) => ({ ...q, end: Math.min(q.end, list[item].c.seconds), id: uid(), file: files[item] }))
      if (found.length || edit.subs) {
        mark()
        const old = edit.subs, stay = old?.cues.filter((q) => !files.includes(q.file)) ?? []
        setCues([...stay, ...found], { style: old?.style ?? looks(), heard: [...new Set([...(old?.heard ?? []), ...files])] })
      }
      note(found.length ? `${found.length} ${found.length === 1 ? 'subtitle' : 'subtitles'} added` : 'No speech was found')
      return found.length
    } catch (e) {
      if (e !== 'Cancelled') note(String(e), true)
      return -1
    } finally { hearing = false }
  }
  /// Without any subtitles left, the edit is as if there never were any.
  function setCues(cues, more = edit.subs) { if (cues.length) edit.subs = { ...more, cues }; else delete edit.subs }
  const swap = (q) => { edit.subs.cues = edit.subs.cues.map((o) => (o.id === q.id ? q : o)) }
  /// The subtitle behind one on the timeline, ready to be changed without touching what was cut away from it.
  function mine(x) {
    const { cue: q, rest } = apart($state.snapshot(edit.subs.cues.find((o) => o.id === x.q)), x.low, x.high, uid)
    if (rest.length) edit.subs.cues.push(...rest)
    swap(q)
    return q
  }
  const byId = (id) => cues.find((x) => x.id === id)
  function pick(id) { const x = byId(id); sel = { kind: 'cue', id: x.q }; if (!playing || spoken !== id) goTo(x) }
  /// To the first whole frame that shows it.
  const goTo = (x) => player.seek(Math.ceil(x.start * start.fps - 1e-3) / start.fps + 1e-3)
  function setLook(k, v, tag) { mark(tag); edit.subs.style[k] = v; keepLooks() }
  function addCue() {
    mark(); player.pause()
    const g = edit.segments[here], start = Math.max(g.start, Math.min(g.start + pos - starts[here], g.end - 0.5))
    const q = reworded({ id: uid(), file: base(g.file), who: cue?.who ?? cues[0]?.who ?? 'you', text: '', start, end: Math.min(g.end, start + 2), words: [] }, 'New subtitle')
    edit.subs.cues.push(q); sel = { kind: 'cue', id: q.id }
  }
  function moveCue(e, x, side) {
    if (e.button) return
    if (document.activeElement instanceof HTMLElement) document.activeElement.blur()
    sel = { kind: 'cue', id: x.q }
    const k = scale
    let q = null
    drag(e, (dx) => {
      if (!q) { if (Math.abs(dx) < 3) return; mark(); q = mine(x) }
      const d = dx / k
      if (side === 'start') swap(retimed(q, Math.max(x.low, Math.min(q.end - 0.2, q.start + d)), q.end))
      else if (side === 'end') swap(retimed(q, q.start, Math.min(x.high, Math.max(q.start + 0.2, q.end + d))))
      else { const m = Math.max(x.low - q.start, Math.min(x.high - q.end, d)); swap(retimed(q, q.start + m, q.end + m)) }
    }, () => { if (!q) goTo(x) })
  }

  function remove() {
    if (cue) { mark(); const { id } = mine(cue); setCues($state.snapshot(edit.subs.cues).filter((q) => q.id !== id)); sel = { kind: 'subs' }; return }
    if (snd) return cutSound()
    const item = text || zoom || sound
    if (item) {
      const k = text ? 'texts' : zoom ? 'zooms' : 'sounds'
      mark(); edit[k] = edit[k].filter((t) => t.id !== item.id); sel = null
      if (playing) player.play()
      return
    }
    if (part < 0 || edit.segments.length < 2) return
    mark()
    const at = starts[part], [g] = edit.segments.splice(part, 1)
    sel = null; ripple(items(), at, g.start - g.end); clampItems(); player.seek(Math.min(at, player.length))
  }
  /// Puts footage that was cut out back where it was.
  function bringBack() {
    mark()
    const { i, side, a, d, t } = cut, g = edit.segments[i]
    if (side === 'end') g.end = a + d; else g.start = a
    ripple(items(), t, d); sel = { kind: 'part', id: g.id }; after()
  }

  // ---- copy and paste ----
  let board = null
  function copy() {
    const kind = sel?.kind, item = text ?? zoom ?? sound ?? edit.segments[part]
    if (item) board = { kind, item: $state.snapshot(item) }
    return !!item
  }
  function paste() {
    if (!board) return
    const { kind, item } = board, x = { ...item, id: uid() }
    if (kind === 'part') {
      mark()
      const at = pos, i = canSplit ? (cutHere(), here) : pos - starts[here] < 0.11 ? here : here + 1, t = starts[i] ?? total
      ripple(items(), t, x.end - x.start); edit.segments.splice(i, 0, x)
      sel = { kind, id: x.id }; after(); player.seek(Math.min(at, player.length))
      return
    }
    const len = item.end - item.start
    let from = Math.min(pos, Math.max(0, total - 0.5)), high = total
    if (kind === 'zoom') {
      if (edit.zooms.some((z) => from >= z.start - 0.01 && from < z.end)) return note('There is already a zoom here. Move the playhead first.', true, false)
      high = Math.min(total, ...edit.zooms.filter((z) => z.start >= from).map((z) => z.start))
      if (high - from < 0.2) return note('There is no room for a zoom here. Move the playhead first.', true, false)
    }
    mark()
    x.start = from; x.end = Math.min(high, from + len)
    edit[kind + 's'].push(x); sel = { kind, id: x.id }
    if (kind === 'sound') again()
  }
  function shift(by) {
    mark()
    const i = part, [x] = edit.segments.splice(i, 1)
    edit.segments.splice(i + by, 0, x)
    after()
  }
  async function add(c) {
    picker.close(); c = $state.snapshot(c); mark()
    if (!used.some((u) => u.file === c.file)) used.push(c)
    const x = { id: uid(), file: c.file, start: 0, end: c.seconds, fade_in: 0, fade_out: 0 }
    edit.segments.push(x); sel = { kind: 'part', id: x.id }
    try { await player.load(c) } catch (e) { note(String(e), true) }
    after(); draw()
  }
  function volume(id, v, tag) { mark(tag); edit.volumes[id] = v; player.setVolumes(edit.volumes) }

  // ---- text ----
  function addText() {
    mark(); player.pause()
    const from = Math.min(pos, Math.max(0, total - 0.5)), t = { id: uid(), text: 'Your text', start: from, end: Math.min(total, from + 3), x: 0.5, y: 0.82, size: 0.07, color: '#ffffff', fade_in: 0, fade_out: 0 }
    edit.texts.push(t); sel = { kind: 'text', id: t.id }
  }
  function addSymbol() {
    mark(); player.pause()
    const from = Math.min(pos, Math.max(0, total - 0.5)), t = { id: uid(), shape: 'arrow', text: 'Arrow', start: from, end: Math.min(total, from + 2), x: 0.5, y: 0.5, size: 0.12, angle: Math.PI / 4, color: '#ff2d2d', fade_in: 0, fade_out: 0 }
    edit.texts.push(t); sel = { kind: 'text', id: t.id }
  }
  function addZoom() {
    // Zooms can't overlap: use the gap at the playhead.
    const busy = edit.zooms.find((z) => pos >= z.start - 0.01 && pos < z.end)
    if (busy) { sel = { kind: 'zoom', id: busy.id }; player.pause(); return }
    const next = Math.min(total, ...edit.zooms.filter((z) => z.start >= pos).map((z) => z.start))
    const from = next === total ? Math.max(Math.min(pos, total - 0.5), 0, ...edit.zooms.map((z) => (z.end <= pos ? z.end : 0))) : pos
    if (next - from < 0.4) return note('There is no room for a zoom here. Move the playhead first.', true, false)
    mark(); player.pause()
    const z = { id: uid(), start: from, end: Math.min(next, from + 2.5), x: 0.5, y: 0.5, scale: 2, ease_in: 0.35, ease_out: 0.35, curve: 'smooth' }
    edit.zooms.push(z); sel = { kind: 'zoom', id: z.id }
  }
  async function addSound() {
    player.pause()
    const file = await call('pick_sound')
    if (!file) return
    let len
    try { len = await player.loadSound(file) } catch (e) { return note(String(e), true) }
    mark()
    const from = Math.min(pos, Math.max(0, total - 0.5)), a = { id: uid(), file, name: file.split(/[\\/]/).pop().replace(/\.[^.]+$/, ''), length: len, start: from, end: Math.min(total, from + len), offset: 0, volume: 1, fade_in: 0, fade_out: 0 }
    edit.sounds.push(a); sel = { kind: 'sound', id: a.id }
  }
  function frameZoom(e, resize) {
    mark(); const z = zoom, w = windowOf(z), cx = w.left + 0.5 / w.s, cy = w.top + 0.5 / w.s, size = 1 / z.scale
    drag(e, (dx, dy) => {
      if (resize) z.scale = 1 / Math.max(0.2, Math.min(1 / 1.1, size + (2 * Math.max(dx / box.w, dy / box.h))))
      else { const m = 0.5 / z.scale; z.x = Math.max(m, Math.min(1 - m, cx + dx / box.w)); z.y = Math.max(m, Math.min(1 - m, cy + dy / box.h)) }
    })
  }
  function loudness(cv, get) {
    const paint = (a) => {
      const p = player.sounds.get(a.file)?.peaks, r = devicePixelRatio, w = (toX(a.end, true) - toX(a.start)) * scale, h = 26
      cv.width = Math.max(1, Math.min(32000, w * r)); cv.height = h * r
      if (!p) return
      const c = cv.getContext('2d'), x0 = toX(a.start); c.scale(cv.width / Math.max(1, w), r); c.fillStyle = '#d9a6ff'; c.globalAlpha = a.volume ? 0.55 : 0.15
      for (let x = 0; x < w; x += 2) {
        const q = toT(x0 + x / scale) - a.start, k0 = ((a.offset + q) * 50) | 0, k1 = Math.max(k0 + 1, ((a.offset + q + 2 / scale) * 50) | 0)
        let m = 0
        for (let k = k0; k < k1; k++) m = Math.max(m, p[k] ?? 0)
        m *= fadeAt(q, a.end - a.start, a) ** 2
        const y = Math.min(1, Math.sqrt(m * (a.volume || 1))) * (h / 2 - 2)
        if (y > 0.3) c.fillRect(x, h / 2 - y, 1.5, y * 2)
      }
    }
    $effect(() => { const a = get(); void [a.start, a.end, a.offset, a.volume, a.fade_in, a.fade_out, scale, layout]; paint(a) })
  }
  function moveText(e, t, side, kind) {
    mark(); sel = { kind, id: t.id }
    const a = t.start, b = t.end, k = scale, off = t.offset
    // How far this item may go: neighbours for zooms, the length of the file for sounds.
    let low = 0, high = total
    if (kind === 'zoom') for (const z of edit.zooms) if (z.id !== t.id) { if (z.end <= a + 1e-6) low = Math.max(low, z.end); else high = Math.min(high, z.start) }
    if (kind === 'sound' && side === 'start') low = Math.max(0, a - off)
    if (kind === 'sound' && side === 'end') high = Math.min(total, a - off + t.length)
    const x0 = side === 'end' ? toX(b, true) : toX(a), was = side === 'end' ? b : a
    drag(e, (dx) => {
      const d = toT(x0 + dx / k) - was // cut-out footage takes no time
      if (side === 'start') { t.start = Math.max(low, Math.min(b - 0.2, a + d)); if (kind === 'sound') t.offset = off + t.start - a }
      else if (side === 'end') t.end = Math.min(high, Math.max(a + 0.2, b + d))
      else { const m = Math.max(low - a, Math.min(high - b, d)); t.start = a + m; t.end = b + m }
    }, () => { if (kind === 'sound' && playing) player.play() })
  }
  const visible = $derived(edit.texts.filter((t) => pos >= t.start - 1e-6 && (pos < t.end || (pos >= total - 0.01 && t.end >= total - 0.01))))
  let boxes = [], subBox = null
  $effect(() => {
    if (!overlay) return
    const r = devicePixelRatio, w = frame.w, h = box.h
    overlay.width = Math.round(w * r); overlay.height = Math.round(h * r)
    const c = overlay.getContext('2d')
    c.scale(r, r)
    boxes = visible.map((t) => ({ t, ...drawFaded(c, w, h, t, t.id === text?.id && !playing ? 1 : fadeAt(shown - t.start, t.end - t.start, t)) }))
    subBox = cues.length ? drawSubs(c, w, h, edit.subs.style, showing(cues, edit.subs.style.mode, Math.min(shown, total - 1e-3))) : null
    if (subBox && !playing && subbing) { c.strokeStyle = '#ff6b4d'; c.lineWidth = 1.5; c.strokeRect(subBox.x, subBox.y, subBox.w, subBox.h) }
    const b = boxes.find((b) => b.t.id === text?.id)
    if (b) { c.strokeStyle = '#ff6b4d'; c.lineWidth = 1.5; c.strokeRect(b.x, b.y, b.w, b.h)
      if (b.t.shape) { const [x, y] = knob(b.t); c.fillStyle = '#fff'; c.beginPath(); c.arc(x, y, 6, 0, 7); c.fill(); c.stroke() } }
  })
  /// Handle at the tip of a symbol: drag it to turn and resize.
  const knob = (t) => { const d = t.size * box.h * 1.12; return [t.x * frame.w + Math.cos(t.angle) * d, t.y * box.h + Math.sin(t.angle) * d] }
  function press(e) {
    const r = overlay.getBoundingClientRect(), x = e.clientX - r.left, y = e.clientY - r.top
    if (text?.shape && visible.includes(text) && Math.hypot(x - knob(text)[0], y - knob(text)[1]) < 14) {
      mark(); const t = text
      drag(e, (_, __, ev) => {
        const dx = ev.clientX - r.left - t.x * frame.w, dy = ev.clientY - r.top - t.y * box.h
        t.angle = Math.atan2(dy, dx); t.size = Math.max(0.03, Math.min(0.5, Math.hypot(dx, dy) / box.h / 1.12))
      })
      return
    }
    const hit = boxes.findLast((b) => x >= b.x && x <= b.x + b.w && y >= b.y && y <= b.y + b.h)
    if (hit) {
      mark(); const t = edit.texts.find((q) => q.id === hit.t.id), a = t.x, b = t.y
      sel = { kind: 'text', id: t.id }
      drag(e, (dx, dy) => { t.x = Math.max(0, Math.min(1, a + dx / frame.w)); t.y = Math.max(0, Math.min(1, b + dy / box.h)) })
    } else if (subBox && x >= subBox.x && x <= subBox.x + subBox.w && y >= subBox.y && y <= subBox.y + subBox.h) {
      // The box is kept inside the picture, so moving starts from where it is seen.
      const st = edit.subs.style, cx = (subBox.x + subBox.w / 2) / frame.w, by = (subBox.y + subBox.h) / box.h
      let going = false
      if (!subbing) sel = { kind: 'subs' }
      drag(e, (dx, dy) => {
        if (!going) { if (Math.hypot(dx, dy) < 3) return; mark(); going = true }
        const nx = cx + dx / frame.w
        st.x = Math.abs(nx - 0.5) < 0.015 ? 0.5 : Math.max(0, Math.min(1, nx)); st.y = Math.max(0.05, Math.min(1, by + dy / box.h))
      }, () => going && keepLooks())
    } else if (edit.crop) {
      mark(); const a = edit.cropX, room = box.w - frame.w
      drag(e, (dx) => { edit.cropX = room ? Math.max(0, Math.min(1, a + dx / room)) : 0.5 })
    } else playing ? player.pause() : player.play()
  }

  // ---- pictures, waveforms and ruler ----
  function sheet(cv, h) {
    const r = devicePixelRatio
    cv.width = Math.max(1, Math.round(viewW * r)); cv.height = Math.round(h * r)
    const c = cv.getContext('2d'); c.scale(r, r)
    return c
  }
  function draw() {
    const css = getComputedStyle(document.documentElement)
    const seen = layout.list.map((p) => ({ ...p, l: p.x * scale - viewL, r: (p.x + p.d) * scale - viewL })).filter((p) => p.r > 0 && p.l < viewW)
    if (film) {
      const h = 58, c = sheet(film, h)
      for (const p of seen) {
        const f = strips.get(p.file)
        c.save(); c.beginPath(); c.roundRect(p.l, 0, p.r - p.l, h, 7); c.clip()
        c.fillStyle = '#292c32'; c.fillRect(p.l, 0, p.r - p.l, h)
        if (f) {
          c.globalAlpha = p.cut ? 0.3 : 1
          const sw = f.img.width / f.count, w = (sw / f.img.height) * h, zero = p.l - p.a * scale // where second 0 of the clip would be
          for (let k = Math.floor((Math.max(0, p.l) - zero) / w); zero + k * w < Math.min(viewW, p.r); k++) {
            const i = Math.max(0, Math.min(f.count - 1, Math.floor((((k + 0.5) * w) / scale / f.seconds) * f.count)))
            c.drawImage(f.img, i * sw, 0, sw, f.img.height, zero + k * w, 0, w + 0.5, h)
          }
        }
        c.restore()
      }
    }
    for (const t of tracks) {
      const cv = waves[t.id]
      if (!cv) continue
      const h = LANE, c = sheet(cv, h), v = edit.volumes[t.id] ?? 1, color = css.getPropertyValue('--' + t.kind)
      for (const p of seen) {
        const g = edit.segments[p.i]
        const line = !p.cut && g.audio?.[t.id] ? curve(g.audio[t.id], p.a, p.a + p.d) : null
        let seg = 0
        for (let x = p.l + 2 * Math.max(0, Math.floor(-p.l / 2)); x < Math.min(viewW, p.r); x += 2) {
          const q = (x - p.l) / scale, k0 = ((p.a + q) * 50) | 0
          let m = player.peak(p.file, t.id, k0, Math.max(k0 + 1, ((p.a + q + 2 / scale) * 50) | 0))
          let lv = 1
          if (line) { while (seg < line.length - 2 && line[seg + 1][0] < p.a + q) seg++; const [a, b] = [line[seg], line[seg + 1] ?? line[seg]]; lv = b[0] > a[0] ? a[1] + ((b[1] - a[1]) * Math.min(1, Math.max(0, p.a + q - a[0]) / (b[0] - a[0]))) : a[1] }
          const off = p.cut || lv < 0.004
          c.globalAlpha = off ? 0.35 : v ? 1 : 0.3; c.fillStyle = off ? '#8d9099' : color
          if (!off) m *= (fadeAt(q, p.d, g) * lv) ** 2 || 0
          if (m < 0.0002) continue
          const a = Math.max(1, Math.min(1, Math.sqrt(m * (v || 1))) * (h / 2 - 4))
          c.fillRect(x, h / 2 - a, 1.5, a * 2)
        }
        if (p.cut) continue
        // The volume line and its points.
        for (const q of blocks(g.audio?.[t.id], p.a, p.a + p.d)) {
          if (q.hole) continue
          const o = g.audio?.[t.id]?.[q.i] ?? whole(clipLen(g)), X = (s) => p.l + (s - p.a) * scale, on = lane === t.id && sel.kind === 'audio' && sel.seg === g.id && sel.i === q.i
          const pts = o.points.filter((k) => k[0] >= q.a && k[0] <= q.b)
          c.globalAlpha = on ? 1 : 0.55; c.strokeStyle = '#f1eee8'; c.lineWidth = 1.5
          c.beginPath(); c.moveTo(X(q.a) + 2, yOf(levelAt(o, q.a))); for (const k of pts) c.lineTo(X(k[0]), yOf(k[1])); c.lineTo(X(q.b) - 2, yOf(levelAt(o, q.b))); c.stroke()
          c.globalAlpha = 1
          o.points.forEach((k, i) => { if (k[0] < q.a || k[0] > q.b) return; c.beginPath(); c.arc(X(k[0]), yOf(k[1]), 4, 0, 7); c.fillStyle = on && sel.point === i ? '#ff6b4d' : '#f1eee8'; c.fill(); c.strokeStyle = '#17181c'; c.stroke() })
        }
      }
    }
    if (ruler) {
      const c = sheet(ruler, 24), step = [0.1, 0.2, 0.5, 1, 2, 5, 10, 15, 30, 60].find((v) => v * scale >= 64) ?? 120
      c.font = "12px 'Segoe UI Variable Text', 'Segoe UI', sans-serif"; c.fillStyle = css.getPropertyValue('--soft')
      let last = -99
      for (const p of seen) if (!p.cut) {
        for (let k = Math.ceil((p.t - 1e-6) / (step / 5)); k * (step / 5) < p.t + p.d - 1e-6; k++) {
          const t = k * (step / 5), x = p.l + (t - p.t) * scale, big = k % 5 === 0
          c.globalAlpha = big ? 0.9 : 0.4; c.fillRect(x, big ? 14 : 18, 1, big ? 8 : 4)
          if (big && x > last + 40) { c.fillText(step < 1 ? clock(t) : time(t), x + 4, 15); last = x }
        }
      }
    }
  }
  $effect(() => { void [edit.clean_mic, edit.clean_percent, cleaning, tracks, scale, layout, loading, viewL, viewW, strips.size, JSON.stringify(edit.volumes), JSON.stringify(edit.segments), sel, Object.values(waves).length]; draw() })
  // Pictures along the timeline.
  const strips = new SvelteMap()
  $effect(() => { for (const c of used) untrack(async () => {
    if (strips.has(c.file)) return
    const count = Math.min(60, Math.max(12, Math.ceil(c.seconds)))
    strips.set(c.file, null)
    try { strips.set(c.file, { img: await createImageBitmap(new Blob([await invoke('filmstrip', { file: c.file, seconds: c.seconds, count })])), count, seconds: c.seconds }) } catch {}
  }) })

  // ---- zooming the timeline ----
  /// `at` is the place in the pane that should stay put, in pixels.
  async function zoomTo(v, at = Math.max(0, Math.min(viewW, toX(pos) * scale - viewL))) {
    const x = (pane.scrollLeft + at) / scale
    level = Math.max(1, Math.min(Math.max(1, 240 / fitted), v))
    await tick()
    pane.scrollLeft = x * scale - at
  }
  const most = $derived(Math.max(1.01, 240 / fitted))
  function wheel(e) {
    const d = e.deltaY || e.deltaX
    if (e.ctrlKey || e.shiftKey) { e.preventDefault(); zoomTo(level * 1.002 ** -d, Math.max(0, Math.min(viewW, e.clientX - pane.getBoundingClientRect().left))) }
    else if (level > 1 && timeline.scrollHeight <= timeline.clientHeight + 1) { e.preventDefault(); pane.scrollLeft += d }
  }
  // Keep the playhead in sight.
  $effect(() => { const x = toX(pos) * scale; untrack(() => { if (pane && !frozen && !holding && (x < viewL - 1 || x > viewL + viewW + 1)) pane.scrollLeft = x - (playing ? 40 : viewW / 2) }) })

  // ---- saving ----
  const request = () => buildRequest($state.snapshot(edit), start, title.trim() || start.title)
  const settle = () => { player.pause(); if (document.activeElement instanceof HTMLElement) document.activeElement.blur() }
  async function save() {
    settle(); job = { value: 0 }
    let r
    try { r = await request() } catch (e) { job = null; return note(String(e), true) }
    if (gone || job?.stop) { job = null; return }
    if (r.title === start.title) r.title += ' edited'
    try { await call('export_edit', { edit: r }) } catch { job = null }
  }
  /// Only makes a small copy to send. Your clips stay as they are.
  let sending = $state(false)
  async function share() {
    settle(); sending = true
    try { await copyToSend() } catch (e) { note(String(e), true) }
    sending = false
  }
  async function copyToSend() {
    await remember()
    if (JSON.stringify($state.snapshot(edit)) === untouched) await invoke('share', { file: start.file })
    else await invoke('share_edit', { file: start.file, edit: await request() })
  }

  function keys(e) {
    if (job || document.querySelector('dialog[open]') || /^(INPUT|TEXTAREA|SELECT)$/.test(e.target.tagName) && e.target.type !== 'range') return
    const k = e.key.toLowerCase()
    // Space always plays, also when a button was clicked last. Enter still presses that button.
    if (k === ' ') { e.preventDefault(); e.stopPropagation(); if (!e.repeat && !loading) playing ? player.pause() : player.play(); return }
    if (e.ctrlKey && k === 'z') e.shiftKey ? redo() : undo()
    else if (e.ctrlKey && k === 'y') redo()
    else if (e.ctrlKey && k === 'c') { if (!copy()) return }
    else if (e.ctrlKey && k === 'x') { if (!copy()) return; remove() }
    else if (e.ctrlKey && k === 'v') paste()
    else if (e.ctrlKey || e.altKey) return
    else if (k === 's') split()
    else if (k === 'm') { if (!e.repeat && !punch) mute() }
    else if (k === 'k') pointHere()
    else if (k === 'delete' || k === 'backspace') remove()
    else if ((k === 'arrowleft' || k === 'arrowright') && e.target.type !== 'range') { player.pause(); player.seek(pos + ((k === 'arrowleft' ? -1 : 1) * (e.shiftKey ? 1 : 1 / start.fps))) }
    else return
    e.preventDefault()
  }
  function icon(cv, k) {
    const c = cv.getContext('2d')
    c.translate(20, 20); c.scale(13, 13); c.lineWidth = 0.26; c.lineCap = c.lineJoin = 'round'; c.strokeStyle = '#f1eee8'; c.stroke(shapePath(k))
  }
  /// Change one value of an item. Dragging a slider is a single undo step.
  const set = (o, k, v) => { mark(k + o.id); o[k] = v }
  const again = () => { if (playing) player.play() }
  const secs = (v) => (v ? v.toFixed(2).replace(/0$/, '') + ' s' : 'Off'), pct = (v) => Math.round(v * 100) + '%'
  /// Widths of the fades drawn on the timeline.
  const ramps = (o, len) => fit(o.ease_in ?? o.fade_in, o.ease_out ?? o.fade_out, len).map((v) => v * scale)
  const clock = (t) => `${Math.floor(t / 60)}:${(t % 60).toFixed(1).padStart(4, '0')}`
  const COLORS = [['#ffffff', 'White'], ['#ff2d2d', 'Red'], ['#ffd84d', 'Yellow'], ['#5fd3a4', 'Green'], ['#7cc4ff', 'Blue'], ['#111111', 'Black']]
</script>

<svelte:window onkeydowncapture={keys} onkeyup={(e) => e.key.toLowerCase() === 'm' && punchOut()} onblur={punchOut} />
<div class="editor">
  <header>
    <button class="plain square" onclick={leave} aria-label="Back" title={nested ? 'Back to the compilation' : 'Back to your clips'}><Icon name="back" size={20} /></button>
    <input type="text" bind:value={title} aria-label="Name" onkeydown={(e) => e.key === 'Enter' && e.target.blur()} maxlength="80" spellcheck="false" />
    <div class="seg" role="group" aria-label="Shape">
      {#each CROPS as [v, icon, l]}<button aria-pressed={edit.crop === v} onclick={() => { if (edit.crop !== v) { mark(); edit.crop = v } }}><Icon name={icon} />{l}</button>{/each}
    </div>
    <span class="grow"></span>
    <button class="plain square" onclick={() => call('reveal', { file: start.file })} aria-label="Show in folder" title="Show the full clip in its folder"><Icon name="folder" /></button>
    {#if changed}<button class="plain" onclick={reset} title="Go back to the full clip. Undo brings your edit back.">Start over</button>{/if}
    {#if nested}<button class="main" onclick={complete} disabled={loading} title="Use this in the compilation. The full video is never changed."><Icon name="check" />Complete</button>
    {:else}<button onclick={save} disabled={!!job || loading}><Icon name="save" />Save as new clip</button><button class="main" onclick={share} disabled={!!job || loading || sending} title="Send a small copy. Your clips stay as they are."><Icon name="share" />Share</button>{/if}
  </header>

  <div class="work">
    <div class="stage" bind:this={stage} bind:clientWidth={stageW} bind:clientHeight={stageH}>
      {#if punch}<div class="punch" role="status">Muting {punch.ids.length === 1 ? tracks.find((t) => t.id === punch.ids[0])?.name : 'all sound'}</div>{/if}
      <div class="picture" style="width:{box.w}px;height:{box.h}px">
        <div class="zoomer" style="transform:scale({view.s}) translate({-view.left * 100}%,{-view.top * 100}%)">{#each used as c (c.file)}<video use:video={c.file} src={src(c.file)} muted preload="auto" playsinline></video>{/each}</div>
        {#if dark > 0}<div class="dark" style="opacity:{dark}"></div>{/if}
        {#if edit.crop}<i style="left:0;width:{frame.left}px"></i><i style="left:{frame.left + frame.w}px;right:0"></i>{/if}
        <!-- svelte-ignore a11y_no_static_element_interactions -->
        <canvas class={['over', { crop: edit.crop }]} bind:this={overlay} style="left:{frame.left}px;width:{frame.w}px" onpointerdown={press}></canvas>
        {#if framing}<div class="zoombox" style="left:{framing.left * 100}%;top:{framing.top * 100}%;width:{100 / framing.s}%;height:{100 / framing.s}%" onpointerdown={(e) => frameZoom(e)}><span>Zoom to here</span><b onpointerdown={(e) => frameZoom(e, true)}></b></div>{/if}
      </div>
    </div>

    <aside>
      <div class={['add', { six: subtitled }]} role="group" aria-label="Add">
        {#each [['text', 'Text', addText], ['shapes', 'Symbol', addSymbol], ['zoom', 'Zoom', addZoom], ['music', 'Sound', addSound], ['film', 'Clip', () => { player.pause(); query = ''; picker.showModal() }], ...(subtitled ? [['subs', busy() ? `Subtitles ${pct(step[busy()])}` : 'Subtitles', subtitles]] : [])] as [icon, name, go]}
          <button onclick={go} disabled={loading && icon === 'subs'} aria-label="Add {name.toLowerCase()}"><Icon name={icon} size={20} />{name}</button>
        {/each}
      </div>
      {#if text || zoom || sound || part >= 0}
        {@const item = text ?? zoom ?? sound ?? edit.segments[part]}
        <div class="props">
          <div class="ph"><h3>{text ? (text.shape ? 'Symbol' : 'Text') : zoom ? 'Zoom' : sound ? sound.name : edit.segments.length > 1 ? `Part ${part + 1} of ${edit.segments.length}` : 'Whole clip'}</h3>
            <button class="plain square" aria-label="Done" title="Done" onclick={() => (sel = null)}><Icon name="check" /></button></div>
          {#if text}
            {#if text.shape}
              <div class="shapes" role="group" aria-label="Symbol">{#each Object.entries(SHAPES) as [k, name]}<button aria-label={name} title={name} aria-pressed={text.shape === k} onclick={() => { mark(); text.shape = k; text.text = name; if (k !== 'arrow') text.angle = 0 }}><canvas width="40" height="40" use:icon={k}></canvas></button>{/each}</div>
              <Slider label="Size" min={0.03} max={0.5} step={0.005} value={text.size} show={pct} change={(v) => set(text, 'size', v)} />
              <Slider label="Turn" min={-180} max={180} step={1} value={Math.round((text.angle * 180) / Math.PI)} show={(v) => v + '°'} change={(v) => set(text, 'angle', (v * Math.PI) / 180)} />
            {:else}
              <textarea rows="2" value={text.text} oninput={(e) => set(text, 'text', e.target.value)} aria-label="Text"></textarea>
              <Slider label="Size" min={0.03} max={0.2} step={0.005} value={text.size} show={pct} change={(v) => set(text, 'size', v)} />
            {/if}
            <div class="swatches" role="group" aria-label="Colour">{#each COLORS as [c, name]}<button style="background:{c}" aria-label={name} title={name} aria-pressed={text.color === c} onclick={() => { mark(); text.color = c }}></button>{/each}</div>
          {:else if zoom}
            <Slider label="Zoom" min={1.1} max={5} step={0.1} value={zoom.scale} show={(v) => v.toFixed(1) + '×'} change={(v) => set(zoom, 'scale', v)} />
            <Slider label="Ease in" max={3} step={0.05} value={zoom.ease_in} show={secs} change={(v) => set(zoom, 'ease_in', v)} />
            <Slider label="Ease out" max={3} step={0.05} value={zoom.ease_out} show={secs} change={(v) => set(zoom, 'ease_out', v)} />
            <div class="seg fill" role="group" aria-label="Movement">{#each Object.entries(CURVES) as [k, name]}<button aria-pressed={zoom.curve === k} onclick={() => { mark(); zoom.curve = k }}>{name}</button>{/each}</div>
            <p class="soft">Drag the frame on the picture, then press Play to see it.</p>
          {:else if sound}
            <Slider label="Volume" max={2} step={0.05} value={sound.volume} show={pct} change={(v) => { set(sound, 'volume', v); player.gain('sound ' + sound.id).gain.value = v }} />
          {/if}
          {#if !zoom}
            <Slider label="Fade in" max={3} step={0.05} value={item.fade_in} show={secs} change={(v) => set(item, 'fade_in', v)} done={again} />
            <Slider label="Fade out" max={3} step={0.05} value={item.fade_out} show={secs} change={(v) => set(item, 'fade_out', v)} done={again} />
          {/if}
          {#if part >= 0}
            <p class="soft">Picture and sound fade together.</p>
            {#if edit.segments.length > 1}<div class="pair"><button onclick={() => shift(-1)} disabled={part < 1}><Icon name="left" size={16} />Earlier</button><button onclick={() => shift(1)} disabled={part === edit.segments.length - 1}>Later<Icon name="right" size={16} /></button></div>{/if}
          {/if}
        </div>
      {:else if subbing}
        <SubsPanel list={cues.map((x) => ({ id: x.id, who: x.who, text: x.text, at: x.start }))} look={edit.subs.style} chosen={cue?.id} {spoken} {pick} add={addCue} {remove} done={() => (sel = null)} set={setLook}
          say={(id, text) => { const x = byId(id); mark('cue' + x.q); swap(reworded(mine(x), text)) }} speaker={(id, who) => { mark(); swap({ ...mine(byId(id)), who }) }}
          again={s.config.beta && !nested ? () => { player.pause(); subs.show(choices[0].id) } : null} />
      {:else if snd}
        {@const pt = snd.p.points[sel.point]}
        <div class="props"><div class="ph"><h3>{snd.name}, {(Math.min(snd.p.b, snd.g.end) - Math.max(snd.p.a, snd.g.start)).toFixed(1)} s</h3><button class="plain square" aria-label="Done" title="Done" onclick={() => (sel = null)}><Icon name="check" /></button></div>
          {#if pt || !snd.p.points.length}<Slider label={pt ? 'Volume at this point' : 'Volume'} max={2} step={0.05} value={pt ? pt[1] : snd.p.gain} show={pct} change={setLevel} done={again} />{/if}
          <Slider label="Fade in" max={3} step={0.05} value={snd.p.fade_in} show={secs} change={(v) => setFade('fade_in', v)} done={again} />
          <Slider label="Fade out" max={3} step={0.05} value={snd.p.fade_out} show={secs} change={(v) => setFade('fade_out', v)} done={again} />
          <div class="pair"><button onclick={pointHere} disabled={!spot || spot.i < 0} title="At the playhead (K)"><Icon name="plus" size={16} />Point</button>
            {#if snd.p.points.length}<button onclick={flat}>Reset line</button>{:else}<button onclick={cutSound} title="M or Delete"><Icon name="muted" size={16} />Mute</button>{/if}</div>
          <p class="soft">Drag the line to change the volume. Ctrl + click adds a point. Hold M while it plays to mute that stretch.</p></div>
      {:else if sel?.kind === 'hole'}
        <div class="props"><div class="ph"><h3>Muted, {(sel.b - sel.a).toFixed(1)} s</h3><button class="plain square" aria-label="Done" title="Done" onclick={() => (sel = null)}><Icon name="check" /></button></div>
          <p class="soft">Only this sound is cut out here. The picture and the other sounds go on.</p><button onclick={fillSound}><Icon name="undo" />Bring it back</button></div>
      {:else if cut}
        <div class="props"><div class="ph"><h3>Cut out, {cut.d.toFixed(1)} s</h3><button class="plain square" aria-label="Done" title="Done" onclick={() => (sel = null)}><Icon name="check" /></button></div>
          <p class="soft">This footage is not in your edit.</p><button onclick={bringBack}><Icon name="undo" />Bring it back</button></div>
      {:else}
        <p class="soft hint">Click anything on the timeline to change it. Your edit is remembered, and the full clip is never changed.</p>
      {/if}
      {#if hasMic && !(text || zoom || sound || subbing)}
        <label class="clean"><Icon name="sparkle" /><span>Clean up mic<small>{cleaning ? 'Removing noise' : 'Removes fans, typing and other background noise'}</small></span>
          <input type="checkbox" class="switch" checked={edit.clean_mic} onchange={(e) => cleanMic(e.target.checked)} /></label>
        {#if edit.clean_mic}<div class="strength"><Slider label="Strength" min={10} max={100} step={5} value={edit.clean_percent} show={(v) => v + '%'} change={(v) => { mark('clean'); edit.clean_percent = v; player.setClean() }} /></div>{/if}
      {/if}
    </aside>
  </div>

  <div class="tools">
    <button class="play" onclick={() => (playing ? player.pause() : player.play())} disabled={loading} aria-label={playing ? 'Pause' : 'Play'} title="Space"><Icon name={playing ? 'pause' : 'play'} size={20} /></button>
    <span class="clock">{clock(pos)} <span class="soft">/ {clock(total)}</span></span>
    <button onclick={split} disabled={!canSplitSel} title="{lane || sound ? 'Splits only this sound' : 'Splits picture and sound'} (S)"><Icon name="split" />{lane || sound ? 'Split sound' : 'Split'}</button>
    <button onclick={remove} disabled={!(text || zoom || sound || snd || cue) && (part < 0 || edit.segments.length < 2)} title="Delete"><Icon name="trash" />Delete</button>
    <span class="grow"></span>
    <label class="cuts"><input type="checkbox" class="switch" bind:checked={showCuts} />Show cuts</label>
    <div class="zoomer2" role="group" aria-label="Timeline zoom" title="Ctrl or Shift + scroll wheel">
      <button class="plain square" aria-label="Zoom timeline out" onclick={() => zoomTo(level / 1.5)} disabled={level <= 1}><Icon name="minus" /></button>
      <input type="range" min="0" max="1" step="0.01" value={Math.log(level) / Math.log(most)} style="--p:{(Math.log(level) / Math.log(most)) * 100}%" oninput={(e) => zoomTo(most ** +e.target.value)} aria-label="Timeline zoom" />
      <button class="plain square" aria-label="Zoom timeline in" onclick={() => zoomTo(level * 1.5)} disabled={level >= most - 0.01}><Icon name="plus" /></button>
    </div>
    <button class="plain square" onclick={undo} disabled={!past.length} aria-label="Undo" title="Undo (Ctrl+Z)"><Icon name="undo" /></button><button class="plain square" onclick={redo} disabled={!future.length} aria-label="Redo" title="Redo (Ctrl+Y)"><Icon name="redo" /></button>
  </div>

  <div class="timeline" bind:this={timeline}>
    <div class="names">
      <div class="r0"></div>
      <div class="r1"><Icon name="film" size={16} />Clip</div>
      {#each groups as g (g.name)}<div class={['r2', g.icon]} style="height:{g.count * 30 - 2}px"><Icon name={g.icon} size={16} />{#if g.kind === 'cue'}<button class="link" onclick={() => (sel = { kind: 'subs' })}>{g.name}</button>{:else}{g.name}{/if}</div>{/each}
      {#each tracks as t (t.id)}
        {@const v = edit.volumes[t.id] ?? 1}
        <div class="r3"><span class="who" style="color:var(--{t.kind})" title={t.name}><Icon name={t.kind} size={16} /><span>{t.name}</span></span>
          <input type="range" min="0" max="2" step="0.05" value={v} style="--p:{v * 50}%;--fill:var(--{t.kind})" oninput={(e) => volume(t.id, +e.target.value, 'v' + t.id)} aria-label="{t.name} volume" title={pct(v)} />
          <button class="plain mute" aria-label="{v ? 'Mute' : 'Unmute'} {t.name}" title={v ? 'Mute' : 'Unmute'} aria-pressed={v === 0} onclick={() => { if (v) before[t.id] = v; volume(t.id, v ? 0 : before[t.id] ?? 1) }}><Icon name={v ? 'volume' : 'muted'} size={17} /></button></div>
      {/each}
    </div>
    <!-- svelte-ignore a11y_no_static_element_interactions -->
    <div class="pane" bind:this={pane} bind:clientWidth={viewW} onscroll={() => (viewL = pane.scrollLeft)}>
    <div class="strip" bind:this={strip} style="width:{Math.max(viewW, Math.floor(layout.span * scale))}px" onpointerdown={scrub}>
      <div class="r0"><canvas class="lane" style="width:{viewW}px" bind:this={ruler}></canvas></div>
      <div class="r1 parts">
        <canvas class="lane" style="width:{viewW}px" bind:this={film}></canvas>
        {#each layout.list as p (p.id)}
          {#if p.cut}
            <div class={['block cut', { on: cut?.id === p.id }]} style="left:{p.x * scale}px;width:{p.d * scale}px" title="Cut out. Click to bring it back." onpointerdown={() => (sel = { kind: 'cut', id: p.id })}>{#if p.d * scale > 74}<span>Cut {p.d.toFixed(1)} s</span>{/if}</div>
          {:else}
            {@const g = edit.segments[p.i]}
            {@const [a, b] = ramps(g, p.d)}
            <div class={['part', { on: part === p.i }]} style="left:{p.x * scale}px;width:{p.d * scale}px" onpointerdown={() => (sel = { kind: 'part', id: g.id })}>
              <u style="width:{a}px"></u><u class="out" style="width:{b}px"></u>
              <b onpointerdown={(e) => trim(e, p.i, 'start')}></b>{#if p.d * scale > 60}<span>{used.find((c) => c.file === g.file)?.title}</span>{/if}<b class="r" onpointerdown={(e) => trim(e, p.i, 'end')}></b>
            </div>
          {/if}
        {/each}
      </div>
      {#each groups as g (g.name)}<div class="r2 parts" style="height:{g.count * 30 - 2}px">
        {#each g.rows as { t, k } (t.id)}
          {@const [a, b] = ramps(t, t.end - t.start)}
          {@const go = (e, side) => (g.kind === 'cue' ? moveCue(e, t, side) : moveText(e, t, side, g.kind))}
          <div class={['txt', g.kind, g.icon, { on: sel?.kind === g.kind && sel.id === (t.q ?? t.id) }]} style="{g.kind === 'cue' ? `--c:${edit.subs?.style[t.who]};` : ''}top:{k * 30}px;left:{toX(t.start) * scale}px;width:{Math.max(2, (toX(t.end, true) - toX(t.start)) * scale)}px" onpointerdown={(e) => go(e, null)}>
            {#if g.kind === 'sound'}<canvas use:loudness={() => t}></canvas>{/if}
            <u style="width:{a}px"></u><u class="out" style="width:{b}px"></u>
            <b onpointerdown={(e) => go(e, 'start')}></b><span>{g.kind === 'zoom' ? t.scale.toFixed(1) + '×' : g.kind === 'sound' ? t.name : t.text}</span><b class="r" onpointerdown={(e) => go(e, 'end')}></b>
          </div>
        {/each}
      </div>{/each}
      {#each tracks as t (t.id)}<div class="r3 parts" style="--c:var(--{t.kind})">
        {#each layout.list as p (p.id)}
          {#if !used.find((c) => c.file === p.file)?.tracks.some((x) => x.id === t.id)}<!-- this clip has no such sound -->
          {:else if p.cut}<div class={['block cut', { on: cut?.id === p.id }]} style="left:{p.x * scale}px;width:{p.d * scale}px" onpointerdown={() => (sel = { kind: 'cut', id: p.id })}></div>
          {:else}
            {#each blocks(edit.segments[p.i].audio?.[t.id], p.a, p.a + p.d) as q (q.hole ? 'h' + q.a : q.i)}
              {@const mine = lane === t.id && sel.seg === p.id}
              {#if q.hole}<div class={['block cut silent', { on: mine && sel.kind === 'hole' && Math.abs(sel.a - q.a) < 1e-3 }]} title="Muted. Click to bring it back." style="left:{(p.x + q.a - p.a) * scale}px;width:{(q.b - q.a) * scale}px" onpointerdown={() => (sel = { kind: 'hole', seg: p.id, track: t.id, a: q.a, b: q.b })}></div>
              {:else}<div class={['block snd', { on: part === p.i || (mine && sel.kind === 'audio' && sel.i === q.i) }]} style="left:{(p.x + q.a - p.a) * scale}px;width:{(q.b - q.a) * scale}px" onpointerdown={(e) => pressSound(e, p, t.id, q)} onpointermove={(e) => hover(e, p, t.id, q)}>
                <b onpointerdown={(e) => trimSound(e, p, t.id, q, 'a')}></b><b class="r" onpointerdown={(e) => trimSound(e, p, t.id, q, 'b')}></b></div>{/if}
            {/each}
          {/if}
        {/each}
        <canvas class="lane" style="width:{viewW}px" bind:this={waves[t.id]}></canvas>
      </div>{/each}
      <div class="head" style="left:{toX(pos) * scale}px"></div>
      {#if loading}<p class="soft load">Loading sound</p>{/if}
    </div>
    </div>
  </div>
</div>

<dialog bind:this={picker} onclick={(e) => e.target === picker && picker.close()}>
  <div class="pick"><div class="ph"><h2>Add a clip to the end</h2>{#if s.clips.length > 1}<Search bind:value={query} />{/if}<button class="plain square" aria-label="Close" onclick={() => picker.close()}><Icon name="close" /></button></div>
    <div class="grid">{#each s.clips.filter((c) => matches(c, query)) as c (c.file)}<button onclick={() => add(c)}>{#if c.thumb}<img src={src(c.thumb)} alt="" />{/if}<span>{c.title}</span><span class="soft">{time(c.seconds)}, {new Date(c.created).toLocaleString(undefined, { day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit' })}</span></button>{:else}<p class="soft">No clips match “{query.trim()}”.</p>{/each}</div></div>
</dialog>

{#if !nested}<SubsDialog bind:this={subs} {lang} {setLang} {choices} {hear} done={() => (sel = { kind: 'subs' })} wait="You can close this and go on editing, but keep this clip open."
  what="It listens to your microphone and Discord in your clip. The subtitles become part of the video you save or share." />{/if}

<dialog class="asking" bind:this={asking} onclick={(e) => e.target === asking && asking.close()}>
  <div class="pick"><h2>Use your changes?</h2><p class="soft">You changed this video. The compilation still has it the way it was.</p>
    <div class="row"><button onclick={() => { asking.close(); nested.leave() }}>Throw away</button><button class="main" onclick={() => { asking.close(); complete() }}><Icon name="check" />Complete</button></div></div>
</dialog>

{#if job}<div class="busy" role="status"><div><h2>Saving your clip</h2><div class="bar"><i style="width:{job.value * 100}%"></i></div><button onclick={() => { job.stop = true; call('cancel_export') }}>Cancel</button></div></div>{/if}

<style>
  .editor { height: 100%; display: flex; flex-direction: column; }
  header, .tools { display: flex; align-items: center; gap: 10px; padding: 12px 20px; }
  header { padding-left: 12px; } header input { width: 220px; flex: 0 1 220px; font-weight: 600; background: none; border-color: transparent; } header input:hover, header input:focus { border-color: var(--line); background: var(--raised); }
  .seg { display: flex; padding: 3px; gap: 2px; background: var(--raised); border-radius: 10px; flex: none; }
  .seg button { background: none; border-color: transparent; color: var(--soft); padding: 4px 11px; border-radius: 7px; } .seg [aria-pressed='true'] { background: #3a3e47; color: var(--text); }
  .seg.fill { background: var(--bg); } .seg.fill button { flex: 1; padding-inline: 4px; font-size: 14px; }
  .grow { flex: 1; }
  .work { flex: 1; min-height: 0; display: grid; grid-template-columns: minmax(0, 1fr) 268px; gap: 16px; padding: 0 20px; }
  aside { background: var(--raised); border-radius: 14px; padding: 12px; overflow-y: auto; min-height: 0; }
  .add { display: grid; grid-template-columns: repeat(5, 1fr); gap: 2px; } .add button { flex-direction: column; gap: 4px; padding: 8px 0 6px; font-size: 12px; background: none; border-color: transparent; } .add button:hover { background: var(--hover); }
  .add.six { grid-template-columns: repeat(3, 1fr); }
  .props { border-top: 1px solid var(--line); margin-top: 10px; padding: 10px 4px 4px; display: grid; gap: 12px; } .props p { font-size: 13px; line-height: 1.4; } .hint { font-size: 14px; padding: 14px 6px; border-top: 1px solid var(--line); margin-top: 10px; }
  .props .ph { margin: 0; } .ph h3 { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-width: 0; } .props .square { width: 32px; height: 32px; }
  .strength { padding: 8px 4px 4px; }
  .clean { display: flex; align-items: center; gap: 10px; cursor: pointer; border-top: 1px solid var(--line); margin-top: 12px; padding: 14px 4px 4px; font-weight: 600; font-size: 14px; } .clean span { flex: 1; } .clean small { display: block; font-weight: 400; font-size: 13px; line-height: 1.35; color: var(--soft); }
  .pair { display: grid; grid-template-columns: 1fr 1fr; gap: 8px; } .pair button { background: var(--bg); }
  textarea { font: inherit; color: var(--text); background: var(--bg); border: 1px solid var(--line); border-radius: 8px; padding: 7px 10px; resize: none; width: 100%; }
  .dark { position: absolute; inset: 0; background: #000; }
  .stage { position: relative; min-height: 0; display: grid; place-items: center; overflow: hidden; }
  .picture { position: relative; background: #000; overflow: hidden; border-radius: 6px; }
  video { position: absolute; inset: 0; width: 100%; height: 100%; object-fit: contain; visibility: hidden; }
  .zoomer { position: absolute; inset: 0; transform-origin: 0 0; }
  .zoombox { position: absolute; border: 2px solid var(--hot); box-shadow: 0 0 0 4000px #0b0c0e99; cursor: move; touch-action: none; }
  .zoombox span { position: absolute; left: 8px; top: 6px; font-size: 13px; font-weight: 600; text-shadow: 0 0 4px #000; pointer-events: none; white-space: nowrap; }
  .zoombox b { position: absolute; right: -8px; bottom: -8px; width: 18px; height: 18px; border-radius: 50%; background: #fff; border: 2px solid var(--hot); cursor: nwse-resize; }
  .shapes { display: grid; grid-template-columns: repeat(5, 1fr); gap: 4px; } .shapes button { padding: 7px 0; background: var(--bg); } .shapes [aria-pressed='true'] { background: var(--hover); border-color: var(--text); } .shapes canvas { width: 20px; height: 20px; display: block; }
  .txt canvas { position: absolute; inset: 0; width: 100%; height: 100%; pointer-events: none; }
  .picture i { position: absolute; top: 0; bottom: 0; background: #0b0c0ecc; }
  .over { position: absolute; top: 0; height: 100%; touch-action: none; } .over.crop { outline: 2px solid var(--text); outline-offset: -2px; cursor: ew-resize; }
  .play { width: 44px; height: 44px; padding: 0; border-radius: 50%; background: var(--text); border-color: var(--text); color: var(--bg); } .play:hover:not(:disabled), .play:active:not(:disabled) { background: #fff; border-color: #fff; }
  .clock { font-variant-numeric: tabular-nums; min-width: 122px; }
  .swatches { display: flex; gap: 10px; padding: 2px; } .swatches button { width: 24px; height: 24px; padding: 0; border-radius: 50%; } .swatches [aria-pressed='true'] { outline: 2px solid var(--text); outline-offset: 2px; }
  .timeline { display: grid; grid-template-columns: 250px minmax(0, 1fr); gap: 14px; padding: 0 20px 14px; max-height: 44vh; overflow-y: auto; flex: none; }
  .r0 { height: 24px; } .r1 { height: 58px; margin-bottom: 6px; } .r2 { margin-bottom: 6px; } .r3 { height: 46px; margin-bottom: 4px; }
  .names .r1, .names .r2, .who { display: flex; align-items: center; gap: 9px; font-weight: 600; font-size: 14px; } .names .r2 { align-items: flex-start; padding-top: 4px; }
  .names .r2 :global(svg) { margin-top: 2px; } .who { min-width: 0; }
  .names .r3 { display: grid; grid-template-columns: minmax(0, 1fr) 76px 34px; align-items: center; gap: 10px; }
  .names span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .names input { width: 76px; } .mute { padding: 0; width: 34px; height: 30px; color: var(--soft); } .mute[aria-pressed='true'] { color: #ff8f78; }
  .pane { overflow-x: auto; overflow-y: hidden; min-width: 0; padding-bottom: 2px; } .pane::-webkit-scrollbar { height: 12px; }
  .strip { position: relative; cursor: pointer; touch-action: none; min-width: 100%; } .parts { position: relative; }
  /* These only cover what is in view, however far the timeline is zoomed in. */
  .strip canvas.lane { position: sticky; left: 0; display: block; height: 100%; pointer-events: none; }
  .block { position: absolute; top: 0; bottom: 0; border-radius: 6px; overflow: hidden; border: 1px solid; }
  .r3 .block { border-color: color-mix(in srgb, var(--c) 65%, transparent); background: color-mix(in srgb, var(--c) 13%, transparent); }
  .r3 .block.on { border-color: var(--hot); box-shadow: inset 0 0 0 1px var(--hot); }
  .snd b { position: absolute; left: 0; top: 0; bottom: 0; width: 7px; background: var(--c); cursor: ew-resize; opacity: 0; } .snd b.r { left: auto; right: 0; } .snd:hover b, .snd.on b { opacity: 0.75; } .snd.on b { background: var(--hot); }
  .punch { position: absolute; z-index: 3; left: 50%; bottom: 8px; transform: translateX(-50%); background: var(--hot); color: var(--hot-ink); font-weight: 600; border-radius: 8px; padding: 4px 14px; }
  .strip .cut { border: 1px dashed #5a5e68; background: repeating-linear-gradient(-45deg, #0b0c0e8c 0 6px, #30333a8c 6px 12px); display: flex; align-items: center; justify-content: center; }
  .cut.on { border: 1px solid var(--hot); } .r1 .cut:hover { border-color: var(--text); }
  .cut span { font-size: 12px; font-weight: 600; color: var(--text); background: #17181cd9; border-radius: 5px; padding: 1px 7px; white-space: nowrap; pointer-events: none; }
  .cuts { display: flex; align-items: center; gap: 9px; font-size: 14px; color: var(--soft); cursor: pointer; white-space: nowrap; }
  .zoomer2 { display: flex; align-items: center; } .zoomer2 input { width: 90px; } @media (max-width: 1000px) { .zoomer2 input { display: none; } }
  .part, .txt { position: absolute; top: 0; bottom: 0; border-radius: 8px; background: var(--hover); border: 1px solid #4a4e57; overflow: hidden; display: flex; align-items: center; box-shadow: inset -1px 0 0 var(--bg); }
  .txt.zoom { background: #24353b; border-color: #3d5a64; } .txt.text { background: #38322a; border-color: #5d5240; } .txt.shapes { background: #3a2a2d; border-color: #633f45; } .txt.music { background: #322b3c; border-color: #53456a; }
  .txt.subs { background: color-mix(in srgb, var(--c) 16%, var(--bg)); border-color: color-mix(in srgb, var(--c) 55%, var(--bg)); } .txt.txt.on { border-color: var(--hot); } .txt.subs span { padding: 0 11px; }
  .link { background: none; border: 0; padding: 0; font-size: 14px; } .link:hover:not(:disabled) { background: none; text-decoration: underline; }
  .part.part { background: none; border: 2px solid #d8d5cf; border-radius: 7px; align-items: flex-end; box-shadow: none; }
  .part.part span { padding: 0 6px; margin: 0 0 4px 14px; font-size: 12px; background: #17181cd0; border-radius: 4px; text-shadow: none; }
  .part.part.on { border-color: var(--hot); }
  .part.on, .txt.on { border-color: var(--hot); box-shadow: 0 0 0 1px var(--hot); }
  /* The darkened corner shows how long something fades. */
  u { position: absolute; left: 0; top: 0; bottom: 0; background: #0b0c0eb0; clip-path: polygon(0 0, 100% 0, 0 100%); pointer-events: none; } u.out { left: auto; right: 0; clip-path: polygon(0 0, 100% 0, 100% 100%); }
  .part span, .txt span { padding: 0 16px; font-size: 13px; font-weight: 600; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; pointer-events: none; position: relative; text-shadow: 0 0 4px var(--bg), 0 0 4px var(--bg); }
  .txt { cursor: grab; bottom: auto; height: 28px; } 
  .part b, .txt b { position: absolute; left: 0; top: 0; bottom: 0; width: 8px; background: #ffffff38; cursor: ew-resize; } .part b { width: 10px; background: #d8d5cf; } .part b::after { content: ''; position: absolute; left: 4px; top: 32%; bottom: 32%; width: 2px; border-radius: 1px; background: #17181c; } b.r { left: auto; right: 0; } .on b { background: var(--hot); }
  .head::before { content: ''; position: absolute; left: -5px; top: 0; border: 6px solid transparent; border-top: 9px solid var(--hot); border-bottom: 0; }
  .head { position: absolute; top: 8px; bottom: 0; width: 2px; margin-left: -1px; background: var(--hot); pointer-events: none; z-index: 2; }
  .load { position: absolute; top: 92px; left: 8px; }
  dialog { border: 0; padding: 0; background: var(--raised); color: var(--text); border-radius: 14px; width: min(760px, 90vw); } dialog::backdrop { background: #0b0c0ed0; } dialog:focus-visible { outline: 0; }
  .asking { width: min(400px, 90vw); } .asking p { margin: 8px 0 20px; } .asking .row { display: flex; justify-content: flex-end; gap: 10px; }
  .pick { padding: 20px; } .ph { display: flex; justify-content: space-between; align-items: center; margin-bottom: 16px; }
  .grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(150px, 1fr)); gap: 14px; max-height: 60vh; overflow-y: auto; padding: 3px; }
  .grid button { text-align: left; padding: 8px; display: flex; flex-direction: column; align-items: stretch; gap: 0; background: none; min-width: 0; } .grid img { width: 100%; aspect-ratio: 16/9; object-fit: contain; background: #000; border-radius: 5px; margin-bottom: 6px; }
  .grid span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; max-width: 100%; font-size: 14px; }
  .busy { position: fixed; inset: 0; background: #0b0c0ed0; display: grid; place-items: center; z-index: 10; } .busy > div { background: var(--raised); border-radius: 14px; padding: 24px 28px; width: 340px; display: grid; gap: 16px; justify-items: start; }
  .bar { width: 100%; height: 8px; border-radius: 4px; background: var(--line); overflow: hidden; } .bar i { display: block; height: 100%; background: var(--hot); }
</style>

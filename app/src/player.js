// Plays an edit: sound is scheduled exactly on the audio clock and the picture follows it.
import { invoke } from '@tauri-apps/api/core'
import { curve } from './sound.js'
const RATE = 32000

export class Player {
  constructor(getEdit, onTime) {
    this.getEdit = getEdit; this.onTime = onTime
    this.ctx = new AudioContext(); this.gains = new Map(); this.blends = new Map(); this.sources = []
    this.cleaned = new Map() // file -> { trackId: AudioBuffer }, microphones without noise
    this.audio = new Map() // file -> { trackId: AudioBuffer }
    this.sounds = new Map(); this.peaks = new Map(); this.videos = new Map()
    this.pos = 0; this.playing = false; this.shown = null
    this.master = this.ctx.createDynamicsCompressor() // same job as the limiter used when saving
    Object.assign(this.master.threshold, { value: -1 }); this.master.ratio.value = 20; this.master.knee.value = 0; this.master.attack.value = 0.001
    this.master.connect(this.ctx.destination)
    this.loop()
  }

  // Every frame while playing. Otherwise a timer, because asking for frames keeps the GPU drawing at the screen's full speed.
  loop() {
    cancelAnimationFrame(this.raf); clearTimeout(this.timer)
    if (this.closed) return
    if (this.playing) this.raf = requestAnimationFrame(() => this.loop())
    else this.timer = setTimeout(() => this.loop(), 33)
    this.tick()
  }

  async load(clip) {
    if (this.audio.has(clip.file)) return
    const set = {}
    this.audio.set(clip.file, set)
    await Promise.all(clip.tracks.map(async (t) => {
      const d = this.decode(await invoke('track_audio', { file: clip.file, stream: t.stream }))
      if (!d) return
      set[t.id] = d.buffer
      this.peaks.set(clip.file + '\n' + t.id, d.peaks)
    }))
    if (this.playing) this.play()
  }

  /// Prepares the microphone of a clip without its background noise.
  loadClean(clip) {
    if (!this.cleaned.has(clip.file)) {
      const set = {}
      const work = Promise.all(clip.tracks.filter((t) => t.kind === 'mic').map(async (t) => {
        const d = this.decode(await invoke('clean_audio', { file: clip.file, stream: t.stream }), 48000)
        if (!d) return
        set[t.id] = d.buffer
        this.peaks.set(clip.file + '\n' + t.id + '\nclean', d.peaks)
      }))
      work.catch(() => this.cleaned.delete(clip.file)) // may be tried again
      this.cleaned.set(clip.file, { set, work })
    }
    return this.cleaned.get(clip.file).work
  }
  /// How much of the cleaned microphone is heard, 0 to 1. The rest is the original.
  get cleanness() { const e = this.getEdit(); return e.clean_mic ? e.clean_percent / 100 : 0 }
  /// Loudness of a track between two of its 50 steps per second.
  peak(file, id, k0, k1) {
    const raw = this.peaks.get(file + '\n' + id), clean = this.peaks.get(file + '\n' + id + '\nclean'), k = clean ? this.cleanness : 0
    let m = 0
    if (raw) for (let i = k0; i < k1; i++) m = Math.max(m, (raw[i] ?? 0) * (1 - k) + (k ? (clean[i] ?? 0) * k : 0))
    return m
  }
  /// Two inputs of a track that has a cleaned version: the original and the cleaned sound.
  blend(id) {
    if (!this.blends.has(id)) {
      const [raw, clean] = [this.ctx.createGain(), this.ctx.createGain()]
      raw.connect(this.gain(id)); clean.connect(this.gain(id)); this.blends.set(id, { raw, clean })
    }
    return this.blends.get(id)
  }
  setClean() { for (const b of this.blends.values()) { b.raw.gain.value = 1 - this.cleanness; b.clean.gain.value = this.cleanness } }

  /// Raw 16-bit stereo to something playable, plus its loudness 50 times a second.
  decode(bytes, rate = RATE) {
    const pcm = new Int16Array(bytes)
      const n = pcm.length >> 1
      if (!n || this.closed) return null
      const b = this.ctx.createBuffer(2, n, rate), l = b.getChannelData(0), r = b.getChannelData(1)
      const step = rate / 50, peaks = new Float32Array(Math.ceil(n / step))
      for (let i = 0; i < n; i++) {
        l[i] = pcm[i * 2] / 32768; r[i] = pcm[i * 2 + 1] / 32768
        const a = Math.max(Math.abs(l[i]), Math.abs(r[i])), k = (i / step) | 0
        if (a > peaks[k]) peaks[k] = a
      }
      return { buffer: b, peaks }
  }

  async loadSound(file) {
    if (!this.sounds.has(file)) {
      const d = this.decode(await invoke('sound_audio', { file }))
      if (!d) throw 'There is no sound in that file'
      this.sounds.set(file, d)
    }
    return this.sounds.get(file).buffer.duration
  }

  get length() { return this.getEdit().segments.reduce((n, s) => n + s.end - s.start, 0) }

  at(t) {
    const segs = this.getEdit().segments
    let from = 0
    for (let i = 0; i < segs.length; i++) {
      const d = segs[i].end - segs[i].start
      if (t < from + d - 1e-6 || i === segs.length - 1) return { i, seg: segs[i], from, time: segs[i].start + Math.min(Math.max(0, t - from), Math.max(0, d - 0.02)) }
      from += d
    }
    return null
  }

  gain(id) {
    if (!this.gains.has(id)) { const g = this.ctx.createGain(); g.connect(this.master); this.gains.set(id, g) }
    return this.gains.get(id)
  }
  setVolumes(v) { for (const id of new Set([...this.gains.keys(), ...Object.keys(v)])) if (!id.startsWith('sound ')) this.gain(id).gain.value = v[id] ?? 1 }

  async play() {
    this.silence()
    await this.ctx.resume()
    if (this.closed || !this.length) return
    if (this.pos >= this.length - 0.05) this.pos = 0
    this.setVolumes(this.getEdit().volumes)
    const begin = this.ctx.currentTime + 0.06
    this.t0 = begin - this.pos
    let from = 0
    for (const s of this.getEdit().segments) {
      const d = s.end - s.start, skip = Math.max(0, this.pos - from)
      if (skip < d) {
        for (const [id, buf] of Object.entries(this.audio.get(s.file) ?? {})) {
          const clean = this.cleaned.get(s.file)?.set[id], line = s.audio?.[id] && curve(s.audio[id], s.start, s.end)
          for (const [b, to] of clean ? [[buf, this.blend(id).raw], [clean, this.blend(id).clean]] : [[buf, this.gain(id)]]) {
            const src = this.ctx.createBufferSource()
            src.buffer = b; this.faded(line ? this.shaped(src, line, this.t0 + from - s.start, s.start + skip) : src, to, this.t0 + from, d, s, skip)
            src.start(this.t0 + from + skip, s.start + skip, d - skip)
            this.sources.push(src)
          }
        }
      }
      from += d
    }
    for (const a of this.getEdit().sounds) {
      const d = this.sounds.get(a.file), skip = Math.max(0, this.pos - a.start), left = Math.min(a.end, this.length) - a.start - skip
      if (!d || left <= 0) continue
      const src = this.ctx.createBufferSource()
      src.buffer = d.buffer; this.faded(src, this.gain('sound ' + a.id), this.t0 + a.start, skip + left, a, skip); this.gain('sound ' + a.id).gain.value = a.volume
      src.start(this.t0 + a.start + skip, a.offset + skip, left)
      this.sources.push(src)
    }
    this.setClean()
    this.playing = true; this.loop()
  }

  /// Sends a source through a volume line. `zero` is when second 0 of its clip would play, `t` where in the clip it begins.
  shaped(src, line, zero, t) {
    const g = this.ctx.createGain(), p = g.gain, k = line.findIndex((x) => x[0] > t), [a, b] = [line[k - 1] ?? line[0], line[k] ?? line.at(-1)]
    p.setValueAtTime(a && b ? a[1] + (b[0] > a[0] ? ((b[1] - a[1]) * (t - a[0])) / (b[0] - a[0]) : 0) : 0, zero + t)
    if (k >= 0) for (const x of line.slice(k)) p.linearRampToValueAtTime(x[1], zero + x[0])
    src.connect(g)
    return g
  }
  /// Silences tracks right now, until the volumes are set again.
  hush(ids) { for (const id of ids) this.gain(id).gain.value = 0 }

  /// Connects a source through its own fades. `at` is when it would have begun, `skip` how far in we already are.
  faded(src, to, at, len, item, skip) {
    const [a, b] = fit(item.fade_in, item.fade_out, len)
    if (a < NONE && b < NONE) { src.connect(to); return }
    const g = this.ctx.createGain(), p = g.gain, now = at + skip
    p.setValueAtTime(fadeAt(skip, len, item), now)
    if (a >= NONE && skip < a) p.linearRampToValueAtTime(1, at + a)
    if (b >= NONE) { if (skip < len - b) p.setValueAtTime(1, at + len - b); p.linearRampToValueAtTime(0, at + len) }
    src.connect(g); g.connect(to)
  }

  silence() { for (const s of this.sources) { try { s.stop() } catch {} s.disconnect() } this.sources = [] }
  pause() { this.silence(); this.playing = false; for (const v of this.videos.values()) v.pause(); this.onTime(this.pos, false) }
  seek(t) {
    this.pos = Math.max(0, Math.min(t, this.length))
    if (this.playing) this.play()
    this.onTime(this.pos, this.playing)
  }

  tick() {
    if (this.playing) {
      this.pos = Math.max(this.pos, this.ctx.currentTime - this.t0)
      if (this.pos >= this.length) { this.pos = this.length; this.pause(); return }
      this.onTime(this.pos, true)
    }
    const now = this.at(this.pos)
    if (!now) return
    for (const [file, v] of this.videos) {
      if (!v) continue
      const show = file === now.seg.file
      v.style.visibility = show ? 'visible' : 'hidden'
      if (!show) { if (!v.paused) v.pause(); continue }
      if (v.seeking || v.readyState < 1) continue
      const off = Math.abs(v.currentTime - now.time)
      if (this.playing) {
        if (off > 0.15) v.currentTime = now.time + 0.04
        else if (v.paused) v.play().catch(() => {})
      } else {
        if (!v.paused) v.pause()
        if (off > 0.012) v.currentTime = now.time
      }
    }
  }

  close() { this.closed = true; cancelAnimationFrame(this.raf); clearTimeout(this.timer); this.silence(); this.ctx.close(); for (const v of this.videos.values()) { v?.removeAttribute('src'); v?.load() } }
}

export const FONT = "'Segoe UI Variable Display', 'Segoe UI', sans-serif"
function drawText(c, w, h, t) {
  const px = t.size * h
  c.font = `700 ${px}px ${FONT}`; c.textAlign = 'center'; c.textBaseline = 'middle'; c.lineJoin = 'round'
  const lines = t.text.split('\n'), lh = px * 1.2, x = t.x * w, y0 = t.y * h - ((lines.length - 1) * lh) / 2
  c.lineWidth = px * 0.16; c.strokeStyle = 'rgba(0,0,0,0.8)'; c.fillStyle = t.color
  lines.forEach((l, i) => c.strokeText(l, x, y0 + i * lh))
  lines.forEach((l, i) => c.fillText(l, x, y0 + i * lh))
  const bw = Math.max(...lines.map((l) => c.measureText(l).width), px) + px * 0.4, bh = lines.length * lh
  return { x: x - bw / 2, y: t.y * h - bh / 2, w: bw, h: bh }
}

const NONE = 0.01
/// Fade lengths that fit in `len` together. Must match `fit` in edit.rs.
export function fit(a = 0, b = 0, len) {
  const k = a + b > len ? Math.max(0, len) / (a + b) : 1
  return [a * k, b * k]
}
/// How visible or loud something is `t` seconds into its `len` seconds, 0 to 1.
export function fadeAt(t, len, item) {
  const [a, b] = fit(item.fade_in, item.fade_out, len)
  return Math.max(0, Math.min(1, a < NONE ? 1 : t / a, b < NONE ? 1 : (len - t) / b))
}
export const CURVES = { smooth: 'Smooth', steady: 'Steady', snappy: 'Snappy' }
const CURVE = { smooth: (k) => k * k * (3 - 2 * k), steady: (k) => k, snappy: (k) => 1 - (1 - k) ** 3 }
/// Visible part of the picture at time t: scale, and left and top as fractions. Must match zoom_filter in edit.rs.
export function zoomAt(zooms, t) {
  const z = zooms.find((z) => t >= z.start && t < z.end)
  if (!z) return { s: 1, left: 0, top: 0 }
  const k = fadeAt(t - z.start, z.end - z.start, { fade_in: z.ease_in, fade_out: z.ease_out })
  return windowOf(z, 1 + (z.scale - 1) * CURVE[z.curve](k))
}
/// Everything grows around the one point that ends up in the right place, so both directions move together.
export function windowOf(z, s = z.scale) {
  const c = (v) => Math.max(0, Math.min(1, (v - 0.5 / z.scale) / (1 - 1 / z.scale))) * (1 - 1 / s)
  return { s, left: c(z.x), top: c(z.y) }
}

export const SHAPES = { arrow: 'Arrow', circle: 'Circle', box: 'Box', cross: 'Cross', check: 'Tick' }
/// Outline of a symbol around 0,0, about 2 units wide.
export function shapePath(name) {
  const p = new Path2D()
  if (name === 'arrow') { p.moveTo(-1, 0); p.lineTo(0.92, 0); p.moveTo(0.3, -0.58); p.lineTo(0.96, 0); p.lineTo(0.3, 0.58) }
  else if (name === 'circle') p.ellipse(0, 0, 1, 1, 0, 0, Math.PI * 2)
  else if (name === 'box') p.rect(-1, -0.65, 2, 1.3)
  else if (name === 'cross') { p.moveTo(-0.7, -0.7); p.lineTo(0.7, 0.7); p.moveTo(0.7, -0.7); p.lineTo(-0.7, 0.7) }
  else { p.moveTo(-0.85, 0.05); p.lineTo(-0.25, 0.65); p.lineTo(0.9, -0.65) }
  return p
}

const scratch = document.createElement('canvas')
/// Draws an item partly see-through, the way a fading picture looks in the saved clip.
export function drawFaded(c, w, h, t, alpha) {
  if (alpha >= 1) return drawItem(c, w, h, t)
  scratch.width = c.canvas.width; scratch.height = c.canvas.height
  const o = scratch.getContext('2d')
  o.setTransform(c.getTransform())
  const box = drawItem(o, w, h, t)
  c.save(); c.resetTransform(); c.globalAlpha = alpha; c.drawImage(scratch, 0, 0); c.restore()
  return box
}
/// Draws a text or symbol. The preview and the saved clip both use this, so they always match. Returns its box.
export function drawItem(c, w, h, t) {
  if (!t.shape) return drawText(c, w, h, t)
  const r = t.size * h, p = shapePath(t.shape)
  c.save()
  c.translate(t.x * w, t.y * h); c.rotate(t.angle); c.scale(r, r)
  c.lineCap = 'round'; c.lineJoin = t.shape === 'box' ? 'miter' : 'round'
  c.lineWidth = 0.3; c.strokeStyle = 'rgba(0,0,0,0.55)'; c.stroke(p)
  c.lineWidth = 0.2; c.strokeStyle = t.color; c.stroke(p)
  c.restore()
  const b = r * 1.12
  return { x: t.x * w - b, y: t.y * h - b, w: b * 2, h: b * 2 }
}

/// Plays whole videos after each other with their own sound. Only the ones around the playhead are open.
export class Reel extends Player {
  tick() {
    if (this.playing) {
      this.pos = Math.max(this.pos, this.ctx.currentTime - this.t0)
      if (this.pos >= this.length) { this.pos = this.length; this.pause(); return }
      this.onTime(this.pos, true)
    }
    const now = this.at(this.pos)
    for (const [id, v] of this.videos) {
      if (!v) continue
      const show = id === now?.seg.file
      v.style.visibility = show ? 'visible' : 'hidden'
      if (v.seeking || v.readyState < 1) continue
      if (!show) {
        // Ready at its first picture for when its turn comes.
        if (!v.paused) v.pause()
        if (v.currentTime > 0.001) v.currentTime = 0
        continue
      }
      const off = Math.abs(v.currentTime - now.time)
      if (this.playing) {
        if (off > 0.2) v.currentTime = now.time + 0.04
        else if (v.paused) v.play().catch(() => {})
      } else {
        if (!v.paused) v.pause()
        if (off > 0.012) v.currentTime = now.time
      }
    }
  }
}

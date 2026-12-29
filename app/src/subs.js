// Subtitles: how they look, when each picture of them shows, and what happens to them when a video is edited.
// The preview and the saved video both draw with `drawSubs`, so they always match.
import { FONT } from './player.js'
import { png } from './png.js'

export const STYLE = { mode: 'lines', size: 0.055, x: 0.5, y: 0.93, you: '#5fd3a4', friends: '#a9b0ff', other: '#ffffff' }
export const COLORS = [['#ffffff', 'White'], ['#ff2d2d', 'Red'], ['#ffd84d', 'Yellow'], ['#5fd3a4', 'Green'], ['#7cc4ff', 'Blue'], ['#a9b0ff', 'Lilac'], ['#111111', 'Black']]
export const WHO = { you: 'You', friends: 'Discord', other: 'Everyone' }
const DENSE = /[\u0e00-\u0eff\u1000-\u109f\u1780-\u17ff\u3040-\u30ff\u3400-\u9fff]/

/// The words of a text, spread over the time it shows. Used once someone changed the text.
export function timed(text, start, end) {
  const parts = DENSE.test(text) ? [...text].filter((x) => x.trim()) : text.split(/\s+/).filter(Boolean).map((w) => ' ' + w)
  const all = parts.reduce((n, w) => n + w.length + 1, 0), len = Math.max(0.1, end - start)
  let at = start
  return parts.map((t) => { const a = at; at += (len * (t.length + 1)) / all; return { t, a, b: at } })
}
/// The cue with another text. Words keep their exact times when only the spelling changed.
export function reworded(cue, text) {
  const words = timed(text, cue.start, cue.end)
  return { ...cue, text, words: words.length === cue.words.length ? words.map((w, i) => ({ ...cue.words[i], t: w.t })) : words }
}
/// The cue at another time. Its words are stretched along.
export function retimed(cue, start, end) {
  const k = (end - start) / (cue.end - cue.start)
  return { ...cue, start, end, words: cue.words.map((w) => ({ ...w, a: start + (w.a - cue.start) * k, b: start + (w.b - cue.start) * k })) }
}

/// Groups of a few words that show together.
const cache = new WeakMap()
function groups(cue) {
  if (cache.has(cue)) return cache.get(cue)
  const g = []
  for (const w of cue.words) {
    const last = g.at(-1), len = last?.reduce((n, x) => n + x.t.length, 0) ?? 0
    if (!last || last.length >= 3 || len + w.t.length > 18 || /[.!?…。！？]$/.test(last.at(-1).t) || w.a - last.at(-1).b > 0.5) g.push([w]); else last.push(w)
  }
  cache.set(cue, g)
  return g
}

/// What is on screen at `t` seconds into a video: one entry per subtitle, the earliest first.
export function showing(cues, mode, t) {
  const out = []
  for (const c of cues) {
    if (t < c.start || t >= c.end || !c.text.trim()) continue
    if (mode === 'lines') { out.push({ who: c.who, text: c.text }); continue }
    const g = groups(c), k = Math.max(0, g.findLastIndex((x) => x[0].a <= t + 1e-6)), at = Math.max(0, g[k]?.findLastIndex((w) => w.a <= t + 1e-6) ?? 0)
    if (g[k]) out.push({ who: c.who, words: g[k].map((w) => w.t), at })
  }
  return out.slice(-3)
}

/// Every picture of a video's subtitles, in order, with nothing in between where there are none.
export function pictures(cues, mode, seconds) {
  const times = new Set([0, seconds])
  for (const c of cues) { times.add(c.start); times.add(c.end); if (mode === 'words') for (const w of c.words) times.add(w.a) }
  const at = [...times].filter((t) => t >= 0 && t <= seconds).sort((a, b) => a - b), out = []
  for (let i = 0; i + 1 < at.length; i++) {
    const show = showing(cues, mode, at[i]), key = JSON.stringify(show), last = out.at(-1)
    if (!show.length) continue
    if (last?.key === key && Math.abs(last.end - at[i]) < 1e-9) last.end = at[i + 1]
    else out.push({ start: at[i], end: at[i + 1], show, key })
  }
  return out
}

/// Draws the subtitles on a picture of w by h. Returns the box they take up, or null.
export function drawSubs(c, w, h, style, show) {
  if (!show.length) return null
  const px = style.size * Math.min(w, h) * (style.mode === 'words' ? 1.5 : 1), lh = px * 1.24, max = w * 0.88
  c.font = `700 ${px}px ${FONT}`; c.textBaseline = 'middle'; c.textAlign = 'left'; c.lineJoin = 'round'
  const lines = []
  for (const s of show) {
    const words = s.words ?? (DENSE.test(s.text) ? [...s.text] : s.text.split('\n').flatMap((l, i) => l.split(/\s+/).filter(Boolean).map((x, k) => (i && !k ? '\n' : ' ') + x)))
    let line = [], wide = 0
    const flush = () => { if (line.length) lines.push({ line, wide }); line = []; wide = 0 }
    words.forEach((t, i) => {
      if (t[0] === '\n') { flush(); t = ' ' + t.slice(1) }
      const bare = t.trimStart(), full = line.length ? t : bare, m = c.measureText(full).width
      if (line.length && wide + m > max) { flush(); line.push({ t: bare, x: 0 }); wide = c.measureText(bare).width }
      else { line.push({ t: full, x: wide }); wide += m }
      line.at(-1).color = s.words && i !== s.at ? '#ffffff' : style[s.who]
    })
    flush()
  }
  const wide = Math.max(...lines.map((l) => l.wide)), tall = lines.length * lh, edge = px * 0.25
  // Kept inside the picture, wherever the user put them.
  const mid = Math.max(wide / 2 + edge, Math.min(w - wide / 2 - edge, style.x * w)), bottom = Math.max(tall + edge, Math.min(h - edge, style.y * h))
  c.lineWidth = px * 0.18; c.strokeStyle = 'rgba(0,0,0,0.85)'
  lines.forEach((l, i) => {
    const y = bottom - tall + (i + 0.5) * lh, x = (wide > w ? 0 : mid) - l.wide / 2
    for (const p of l.line) c.strokeText(p.t, x + p.x, y)
    for (const p of l.line) { c.fillStyle = p.color; c.fillText(p.t, x + p.x, y) }
  })
  return { x: mid - wide / 2 - edge, y: bottom - tall - edge / 2, w: wide + edge * 2, h: tall + edge }
}

/// Draws all these pictures for a video of W by H and hands them to `put` as PNGs, which says what to call each one.
/// They only are a strip of the video, which makes hundreds of them quick to save. The blank one is for in between.
export async function strips(frames, W, H, style, put) {
  const make = (w, h) => { const cv = document.createElement('canvas'); cv.width = w; cv.height = h; return [cv, cv.getContext('2d', { willReadFrequently: true })] }
  const [, g] = make(1, 1)
  let top = H, bottom = 0
  for (const f of frames) { const b = drawSubs(g, W, H, style, f.show); if (b) { top = Math.min(top, b.y); bottom = Math.max(bottom, b.y + b.h) } }
  if (bottom <= top) return null
  top = Math.max(0, Math.floor(top)) & ~1; bottom = Math.min(H, Math.ceil(bottom / 2) * 2)
  const [cv, q] = make(W, bottom - top), known = new Map(), blank = await put(png(cv))
  q.translate(0, -top)
  for (const f of frames) if (!known.has(f.key)) { q.clearRect(0, top, W, bottom - top); drawSubs(q, W, H, style, f.show); known.set(f.key, await put(png(cv))) }
  return { blank, top, of: (f) => known.get(f.key) }
}

/// Where a moment of the old edit is in the new one, or null if it was cut out.
export function moved(before, after, t) {
  let from = 0
  for (const s of before) {
    const d = s.end - s.start
    if (t <= from + d + 1e-6) {
      const at = s.start + t - from
      let to = 0
      for (const n of after) { if (n.file === s.file && at >= n.start - 1e-6 && at <= n.end + 1e-6) return to + at - n.start; to += n.end - n.start }
      return null
    }
    from += d
  }
  return null
}
/// Keeps subtitles on the words they belong to after a video was edited.
export function follow(cues, before, after) {
  const total = after.reduce((n, s) => n + s.end - s.start, 0)
  return cues.flatMap((c) => {
    const mid = (c.start + c.end) / 2, to = moved(before, after, mid)
    if (to === null) return []
    const by = to - mid, start = Math.max(0, c.start + by), end = Math.min(total, c.end + by)
    return end - start < 0.1 ? [] : [{ ...c, start, end, words: c.words.map((w) => ({ ...w, a: Math.max(start, Math.min(end, w.a + by)), b: Math.max(start, Math.min(end, w.b + by)) })) }]
  })
}

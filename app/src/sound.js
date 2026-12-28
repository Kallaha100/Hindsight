// Cutting and volume of single sound tracks. A track of a part is a list of pieces in seconds of its own clip:
// { a, b, gain, fade_in, fade_out, points: [[time, volume], ...] }. Between pieces it is silent. No list means untouched.
import { fadeAt, fit } from './player.js'

export const whole = (len) => ({ a: 0, b: len, gain: 1, fade_in: 0, fade_out: 0, points: [] })

/// Volume of a piece at time t: its line through the points, or its one volume.
export function levelAt(p, t) {
  const q = p.points
  if (!q.length) return p.gain
  const k = q.findIndex((x) => x[0] > t)
  if (k < 0) return q.at(-1)[1]
  if (k === 0) return q[0][1]
  const [a, b] = [q[k - 1], q[k]]
  return a[1] + ((b[1] - a[1]) * (t - a[0])) / Math.max(1e-6, b[0] - a[0])
}
const full = (p, t) => levelAt(p, t) * fadeAt(t - p.a, p.b - p.a, p)

/// Pieces and silences between two times, for drawing.
export function shown(pieces, from, to) {
  if (!pieces) return [{ i: 0, a: from, b: to }]
  const out = []
  let at = from
  pieces.forEach((p, i) => {
    const a = Math.max(p.a, from), b = Math.min(p.b, to)
    if (b - a < 1e-4) return
    if (a - at > 1e-4) out.push({ hole: true, a: at, b: a })
    out.push({ i, a, b }); at = b
  })
  if (to - at > 1e-4) out.push({ hole: true, a: at, b: to })
  return out
}

const SOFT = 0.005 // jumps take 5 ms, so they don't click
/// Volume over time as straight lines: [[time, volume], ...]. Must match `curve` in edit.rs.
export function curve(pieces, from, to) {
  const out = []
  for (const s of shown(pieces, from, to)) {
    const p = s.hole ? null : pieces[s.i], f = (t) => (p ? full(p, t) : 0)
    let ts = [s.a, s.b]
    if (p) {
      const [fi, fo] = fit(p.fade_in, p.fade_out, p.b - p.a)
      ts.push(p.a + fi, p.b - fo, ...p.points.map((x) => x[0]))
      ts = ts.filter((t) => t >= s.a && t <= s.b).sort((x, y) => x - y)
      // A fade across a sloping line is bent, so follow it in small steps.
      if (p.points.length && fi + fo > 0) ts = ts.flatMap((t, k) => (k ? [1, 2, 3, 4, 5, 6, 7, 8].map((n) => ts[k - 1] + ((t - ts[k - 1]) * n) / 8) : [t]))
    }
    if (out.length && Math.abs(out.at(-1)[1] - f(s.a)) > 1e-4) {
      const t = Math.min(s.a + SOFT, (s.a + s.b) / 2)
      ts = [t, ...ts.filter((x) => x > t)]
    }
    for (const t of ts) if (!out.length || t > out.at(-1)[0] + 1e-6) out.push([t, f(t)])
  }
  return out
}

/// Takes the sound between two times away.
export const take = (pieces, a, b) => pieces.flatMap((p) => {
  if (p.b <= a || p.a >= b) return [p]
  const copy = () => ({ ...p, points: p.points.map((x) => [...x]) })
  return [...(a - p.a > 0.02 ? [{ ...copy(), b: a, fade_out: 0 }] : []), ...(p.b - b > 0.02 ? [{ ...copy(), a: b, fade_in: 0 }] : [])]
})

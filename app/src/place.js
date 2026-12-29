// Subtitles in the editor are kept in seconds of the clip they were heard in, so they always stay on their words.
// This works out where they are in the edited video.
export const base = (f) => f.split(/[\\/]/).pop()
const near = (a, b) => Math.abs(a - b) < 1e-3

/// The cues that can be seen with these parts, in seconds of the edited video and in order.
/// `q` is the cue's own id, `by` what to add to a time in its clip, and `low` and `high` how far it can go there.
export function placed(cues, segments) {
  // A part that was only split plays on as if it wasn't.
  const runs = []
  let at = 0
  for (const g of segments) {
    const last = runs.at(-1), d = g.end - g.start
    if (last && last.file === base(g.file) && near(last.b, g.start)) last.b = g.end
    else runs.push({ file: base(g.file), a: g.start, b: g.end, at })
    at += d
  }
  return runs.flatMap((r, k) => cues.flatMap((c) => {
    const start = Math.max(c.start, r.a), end = Math.min(c.end, r.b), by = r.at - r.a
    if (c.file !== r.file || end - start < 0.1) return []
    const words = c.words.filter((w) => inside(w, r.a, r.b)), whole = words.length === c.words.length
    if (!words.length && !whole) return []
    const on = (t) => Math.max(start, Math.min(end, t)) + by
    return [{ id: `${c.id} ${k}`, q: c.id, who: c.who, text: whole ? c.text : said(words), start: start + by, end: end + by, words: words.map((w) => ({ t: w.t, a: on(w.a), b: on(w.b) })), by, low: r.a, high: r.b }]
  })).sort((a, b) => a.start - b.start)
}
const inside = (w, a, b) => (w.a + w.b) / 2 >= a && (w.a + w.b) / 2 < b
export const said = (words) => words.map((w) => w.t).join('').trim()

/// Before a cue is changed: what was cut away from it becomes cues of its own, so bringing that footage back brings its words back.
/// Returns the cue as it is seen, and the others.
export function apart(cue, low, high, uid) {
  if (cue.start >= low - 1e-6 && cue.end <= high + 1e-6) return { cue, rest: [] }
  const cut = (a, b, id) => { const words = cue.words.filter((w) => inside(w, a, b)); return { ...cue, id, start: Math.max(cue.start, a), end: Math.min(cue.end, b), text: said(words), words } }
  const rest = [[-1, low], [high, Infinity]].map(([a, b]) => cut(a, b, 0)).filter((c) => c.words.length && c.end - c.start > 0.05).map((c) => ({ ...c, id: uid() }))
  const kept = cut(low, high, cue.id)
  return { cue: rest.length ? kept : { ...kept, text: cue.text, words: cue.words }, rest }
}

/// Cues without the words that `silent(cue, t)` says can't be heard.
export const audible = (cues, silent) => cues.flatMap((c) => {
  const words = c.words.filter((w) => !silent(c, (w.a + w.b) / 2))
  return words.length === c.words.length ? [c] : words.length ? [{ ...c, words, text: said(words), start: Math.max(c.start, words[0].a - 0.1), end: Math.min(c.end, words.at(-1).b + 0.3) }] : []
})

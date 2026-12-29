// Finding clips by name or date. Every word typed has to fit.
const plain = (t) => t.normalize('NFD').replace(/[\u0300-\u036f]/g, '').toLowerCase()
const two = (n) => String(n).padStart(2, '0')
/// Names of the day and month, in English and in the language of this PC.
const names = ['en', undefined].flatMap((l) => ['long', 'short'].flatMap((v) => [{ weekday: v }, { month: v }, { month: v, day: 'numeric' }].map((o) => new Intl.DateTimeFormat(l, o))))
const cache = new Map()
function facts(c) {
  const key = c.created + '\n' + c.title
  if (cache.has(key)) return cache.get(key)
  const t = new Date(c.created), d = t.getDate(), m = t.getMonth() + 1, y = t.getFullYear(), yy = two(y % 100), days = [], words = new Set()
  for (const f of names) for (const p of f.formatToParts(t)) if (p.type === 'weekday' || p.type === 'month') words.add(plain(p.value).replace(/\.$/, ''))
  // Day first and month first, since people write both.
  for (const [a, b] of [[d, m], [m, d]]) for (const [x, z] of [[a, b], [two(a), two(b)]]) for (const s of './-') for (const e of [`${s}${y}`, `${s}${yy}`]) days.push(`${x}${s}${z}${e}`)
  for (const s of './-') days.push(`${y}${s}${two(m)}${s}${two(d)}`, `${y}${s}${m}${s}${d}`)
  const r = { title: plain(c.title), words: [...words], days, day: String(d), year: String(y), midnight: new Date(y, m - 1, d).getTime(), times: [`${two(t.getHours())}:${two(t.getMinutes())}`, `${t.getHours()}:${two(t.getMinutes())}`] }
  if (cache.size > 5000) cache.clear()
  cache.set(key, r)
  return r
}
const starts = (list, w) => list.some((x) => x.startsWith(w))

export function matches(clip, query, now = new Date()) {
  const q = plain(query).trim()
  if (!q) return true
  const f = facts(clip)
  if (f.title.includes(q)) return true
  const ago = Math.round((new Date(now.getFullYear(), now.getMonth(), now.getDate()) - f.midnight) / 86400000)
  return q.split(/[\s,]+/).filter(Boolean).every((w) => {
    if (f.title.includes(w)) return true
    const n = w.replace(/^(\d{1,2})(st|nd|rd|th|\.)$/, '$1')
    if (/^\d+$/.test(n)) return n.length > 2 ? f.year.startsWith(n) : String(+n) === f.day
    if (/^\d/.test(n)) return starts(n.includes(':') ? f.times : f.days, n)
    if (n.length < 2) return false
    return starts(f.words, n) || (n.length > 2 && ((ago === 0 && 'today'.startsWith(n)) || (ago === 1 && 'yesterday'.startsWith(n))))
  })
}

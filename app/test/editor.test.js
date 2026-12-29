// Run with: npm test
import assert from 'node:assert/strict'
import test from 'node:test'
import { placed, apart, audible } from '../src/place.js'
import { matches } from '../src/search.js'

const cue = (id, start, end, text, file = 'a.mp4') => {
  const w = text.split(' '), d = (end - start) / w.length
  return { id, file, who: 'you', text, start, end, words: w.map((t, i) => ({ t: ' ' + t, a: start + i * d, b: start + (i + 1) * d })) }
}
const seg = (start, end, file = 'C:\\x\\a.mp4') => ({ file, start, end })
const brief = (l) => l.map((x) => [x.q, x.text, +x.start.toFixed(3), +x.end.toFixed(3)])
const cues = [cue(1, 1, 2, 'one two'), cue(2, 4, 8, 'a b c d')]

test('subtitles follow cuts, order and copies', () => {
  assert.deepEqual(brief(placed(cues, [seg(0, 10)])), [[1, 'one two', 1, 2], [2, 'a b c d', 4, 8]])
  // Only split: nothing changes, not even for a line across the split.
  assert.deepEqual(brief(placed(cues, [seg(0, 6), seg(6, 10)])), [[1, 'one two', 1, 2], [2, 'a b c d', 4, 8]])
  // The middle of the second line is cut out.
  assert.deepEqual(brief(placed(cues, [seg(0, 5), seg(7, 10)])), [[1, 'one two', 1, 2], [2, 'a', 4, 5], [2, 'd', 5, 6]])
  // Swapped, and another clip in between.
  assert.deepEqual(brief(placed(cues, [seg(3, 10), seg(0, 5, 'b.mp4'), seg(0, 3)])), [[2, 'a b c d', 1, 5], [1, 'one two', 13, 14]])
  assert.equal(placed(cues, [seg(0, 3), seg(0, 3)]).length, 2)
  assert.equal(new Set(placed(cues, [seg(0, 3), seg(0, 3)]).map((x) => x.id)).size, 2)
  for (const x of placed(cues, [seg(0, 5), seg(7, 10)])) for (const w of x.words) assert.ok(w.a >= x.start - 1e-9 && w.b <= x.end + 1e-9)
})
test('changing part of a line keeps the words that were cut away', () => {
  let n = 9
  const { cue: q, rest } = apart(cues[1], 5, 7, () => ++n)
  assert.deepEqual([q.id, q.text, q.start, q.end], [2, 'b c', 5, 7])
  assert.deepEqual(rest.map((r) => [r.id, r.text, r.start, r.end]), [[10, 'a', 4, 5], [11, 'd', 7, 8]])
  assert.equal(apart(cues[1], 0, 10, () => 0).cue, cues[1])
  // Everything is back once the footage is.
  assert.equal(placed([q, ...rest], [seg(0, 10)]).map((x) => x.text).join(' '), 'a b c d')
})
test('muted words are left out', () => {
  assert.deepEqual(audible(cues, (_, t) => t > 5 && t < 7).map((c) => c.text), ['one two', 'a d'])
  assert.deepEqual(audible(cues, (_, t) => t < 3).map((c) => c.id), [2])
})
test('clips are found by name and date', () => {
  const now = new Date(2026, 11, 29, 18), c = { title: 'Counter-Strike 2', created: new Date(2026, 11, 24, 22, 5).toISOString() }
  for (const q of ['', ' ', 'counter', 'STRIKE 2', 'strike counter', '24', '24 dec', 'dec 24', 'december', '24th december 2026', 'thursday', 'thu', '24/12', '24.12.2026', '24-12-26', '12/24', '2026', '202', '2026-12-24', '2026-12', '22:05', '22:', 'counter 24 dec', 'dec 24, 2026']) assert.ok(matches(c, q, now), q)
  for (const q of ['valorant', '25 dec', '24 nov', 'friday', 'today', 'yesterday', '25/12', '2025', '5', '22:06', 'counter 25', 'x']) assert.ok(!matches(c, q, now), q)
  const at = (d, h) => ({ title: 'Game', created: new Date(2026, 11, d, h).toISOString() })
  assert.ok(matches(at(29, 0), 'today', now) && matches(at(28, 23), 'yesterday', now) && matches(at(28, 23), 'yest', now) && !matches(at(27, 23), 'yesterday', now))
  assert.ok(matches({ title: 'Pokémon', created: now.toISOString() }, 'pokemon', now))
})

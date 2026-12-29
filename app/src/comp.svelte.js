// The compilation being made. It lives here, so it stays while a video in it is being edited.
import { untrack } from 'svelte'
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { s, note, call } from './store.svelte.js'
import { buildRequest, freshEdit } from './request.js'
import { STYLE, follow, moved } from './subs.js'
import { placed } from './place.js'
import { transcribe, whose } from './speech.svelte.js'

const blank = () => ({ title: 'Compilation', shape: 'wide', fill: false, items: [], sounds: [], style: { ...STYLE }, lang: 'auto', renders: {}, next: 1, out: { quality: 1.5, height: 0, fps: 0 } })
/// An item: { id, source, title, edit, render, texts, cues, heard }. Times are in seconds of the item.
export const c = $state({
  p: null, past: [], future: [], editing: null,
  working: {}, // item id -> how far its edit is
  adding: null, // { name, value, left } while files are being opened
  step: {}, // progress of 'save'
})
export const uid = () => ++c.p.next
/// The file that plays for an item: its finished edit, or else the video itself.
export const playing = (i) => (i.render && c.p.renders[i.render]) || i.source
export const length = (i) => playing(i).seconds
const plain = (v) => $state.snapshot(v)

// ---- undo ----
const KEEP = ['title', 'shape', 'fill', 'items', 'sounds', 'style']
const snap = () => JSON.stringify(Object.fromEntries(KEEP.map((k) => [k, plain(c.p[k])])))
let lastTag = null
/// Remember the state before a change. Repeated changes with the same tag are one undo step.
export function mark(tag = null) {
  if (tag && tag === lastTag) return
  lastTag = tag
  c.past.push(snap()); c.future = []
  if (c.past.length > 100) c.past.shift()
}
function restore(from, to) {
  if (!from.length) return
  to.push(snap()); Object.assign(c.p, JSON.parse(from.pop())); lastTag = null
  finish()
}
export const undo = () => restore(c.past, c.future), redo = () => restore(c.future, c.past)
export const forget = () => { c.past.pop() }

// ---- remembering ----
let timer, stored = '', opening, folder, listening
/// Opened once, and again when the clips are kept somewhere else.
export function open() {
  if (folder !== s.config.clips_dir) { folder = s.config.clips_dir; opening = null }
  return (opening ??= start().catch((e) => { opening = null; throw e }))
}
async function start() {
  clearTimeout(timer); c.past = []; c.future = []
  listening ??= listen('comp', ({ payload: e }) => {
    if (e.kind === 'render' && now) c.working[now] = e.value
    else if (e.kind === 'import' && c.adding) c.adding.value = e.value
    else if (e.kind in c.step) c.step[e.kind] = e.value
  })
  await listening
  const l = await invoke('comp_load')
  c.p = { ...blank(), ...l?.project }
  c.p.style = { ...STYLE, ...c.p.style }
  stored = JSON.stringify(plain(c.p))
  if (l?.missing.length) note(l.missing.length === 1 ? `${l.missing[0]} is gone, so it was left out` : `${l.missing.length} videos are gone, so they were left out`, true, `${l.missing.length} videos of the compilation are gone`)
  keeping ??= $effect.root(() => { $effect(() => { JSON.stringify(c.p); untrack(remember) }) })
  finish()
}
let keeping
function remember() {
  clearTimeout(timer)
  timer = setTimeout(() => {
    const now = JSON.stringify(plain(c.p))
    if (now === stored) return
    stored = now
    invoke('comp_store', { project: plain(c.p) }).catch((e) => note(String(e), true))
  }, 400)
}
/// Clips that were deleted in the overview since.
export function tidy() {
  const base = (f) => f.split(/[\\/]/).pop(), mine = new Set(s.clips.map((x) => x.file)), dir = s.config.clips_dir
  const gone = c.p.items.filter((i) => i.source.file === `${dir}\\${base(i.source.file)}` && !mine.has(i.source.file) && i.source.tracks[0]?.id !== 'outside')
  if (!gone.length) return
  c.p.items = c.p.items.filter((i) => !gone.includes(i)); c.past = []; c.future = []
  note(gone.length === 1 ? `${gone[0].title} was deleted, so it was left out` : `${gone.length} clips were deleted, so they were left out`, true, false)
}
export function startOver() { mark(); Object.assign(c.p, { ...blank(), renders: c.p.renders, next: c.p.next, lang: c.p.lang, out: c.p.out }) }

// ---- adding videos ----
function put(list) {
  if (!list.length) return
  mark()
  // The first subtitles bring their looks along.
  const look = list.find((x) => x.style)?.style
  if (look && !c.p.items.some((i) => i.cues.length)) c.p.style = { ...STYLE, ...look }
  c.p.items.push(...list.map((x) => ({ id: uid(), source: x.source, title: x.title, edit: x.edit ?? null, render: null, texts: [], cues: (x.cues ?? []).map((q) => ({ ...q, id: uid() })), heard: !!x.cues })))
  finish()
}
const slim = ({ edited, used, bytes, ...clip }) => clip
export async function addClips(clips) {
  put(await Promise.all(clips.map(async (x) => {
    const source = slim(plain(x)), v = x.edited ? await invoke('load_edit', { file: x.file }).catch(() => null) : null
    // An edit you started on a clip comes along. From here on the compilation has its own copy.
    const edit = v?.edit && { ...freshEdit(source, s.config.clean_percent), ...v.edit }
    if (edit) edit.segments = edit.segments.map((g) => ({ ...g, file: s.clips.find((k) => k.file.split(/[\\/]/).pop() === g.file.split(/[\\/]/).pop())?.file })).filter((g) => g.file)
    if (!edit?.segments.length) return { source, title: v?.title || source.title }
    // Subtitles become part of the compilation, where they can still be changed.
    const { subs, ...rest } = edit, cues = subs && placed(subs.cues, edit.segments).map(({ who, text, start, end, words }) => ({ who, text, start, end, words }))
    const plainly = subs && JSON.stringify(rest) === JSON.stringify(freshEdit(source, s.config.clean_percent))
    return { source, title: v.title || source.title, edit: plainly ? null : rest, cues, style: subs?.style }
  })))
}
export async function addFiles() {
  const files = await call('comp_pick'), ok = []
  let stop = false
  for (const [i, file] of files.entries()) {
    c.adding = { name: file.split(/[\\/]/).pop(), value: 0, left: files.length - i }
    try { const v = slim(await invoke('comp_import', { file })); ok.push({ source: v, title: v.title }) }
    catch (e) { if (e === 'Cancelled') stop = true; else note(String(e), true) }
    if (stop) break
  }
  c.adding = null
  put(ok)
}

// ---- finished edits ----
let now = null, busy = false
/// Finishes edits that have no file yet, one at a time.
export async function finish() {
  if (busy) return
  busy = true
  for (;;) {
    const i = c.p.items.find((i) => i.edit && !(i.render && c.p.renders[i.render]))
    if (!i) break
    const id = i.id, edit = plain(i.edit), key = JSON.stringify(edit)
    now = id; c.working[id] = 0
    let clip, failed
    try { clip = await invoke('comp_render', { edit: await buildRequest(edit, plain(i.source), i.title || i.source.title) }) } catch (e) { failed = String(e) }
    delete c.working[id]; now = null
    const at = c.p.items.find((x) => x.id === id), same = at && JSON.stringify(plain(at.edit)) === key
    if (clip) {
      const r = uid(); c.p.renders[r] = clip
      // Every remembered step with this same edit can use it too.
      const fill = (j) => { const v = JSON.parse(j); for (const x of v.items) if (x.id === id && x.edit && !c.p.renders[x.render] && JSON.stringify(x.edit) === key) x.render = r; return JSON.stringify(v) }
      c.past = c.past.map(fill); c.future = c.future.map(fill)
      if (same) at.render = r
    } else if (same) {
      at.cues = follow(plain(at.cues), edit.segments, [{ file: at.source.file, start: 0, end: at.source.seconds }])
      at.edit = null; at.render = null
      if (failed !== 'Cancelled') note(`The edit of ${at.title} couldn't be used, so the full video is shown. ${failed}`, true, 'an edit in the compilation failed: ' + failed)
    }
  }
  busy = false
}
export const waiting = () => c.p.items.some((i) => i.edit && !c.p.renders[i.render])

export function editItem(i) { c.editing = { id: i.id, clip: plain(i.source), title: i.title, edit: plain(i.edit) } }
/// Called by the editor with the finished edit, or with null for the whole video.
export function complete(edit, title) {
  const i = c.p.items.find((x) => x.id === c.editing.id)
  c.editing = null
  if (!i) return
  if (JSON.stringify(plain(i.edit)) === JSON.stringify(edit) && title === i.title) return
  mark()
  const whole = [{ file: i.source.file, start: 0, end: i.source.seconds }], before = i.edit?.segments ?? whole, after = edit?.segments ?? whole
  i.title = title
  if (JSON.stringify(plain(i.edit)) !== JSON.stringify(edit)) {
    const total = after.reduce((n, g) => n + g.end - g.start, 0)
    i.cues = follow(plain(i.cues), before, after)
    for (const t of i.texts) { const len = t.end - t.start, a = moved(before, after, t.start) ?? Math.min(t.start, Math.max(0, total - len)); t.start = a; t.end = a + len }
    i.edit = edit; i.render = null
  }
  finish()
}

// ---- subtitles ----
/// The sound tracks of an item with speech: you and Discord, or everything if Hindsight didn't record it.
export const voices = (i) => playing(i).tracks.flatMap((t) => { const who = whose(t); return who ? [{ item: i.id, who, file: playing(i).file, stream: t.stream }] : [] })
/// Downloads speech recognition if needed, then listens to these items. Resolves to how many subtitles were added.
export async function hear(ids, download) {
  let files
  try {
    const r = await transcribe(() => {
      const items = c.p.items.filter((i) => ids.includes(i.id)), list = items.flatMap((i) => plain(voices(i)))
      files = new Map(items.map((i) => [i.id, playing(i).file]))
      if (!list.length) throw 'These videos have no microphone or Discord sound to listen to'
      return list
    }, c.p.lang, download)
    mark()
    let n = 0
    for (const i of c.p.items) {
      if (files.get(i.id) !== playing(i).file) continue // not asked for, or edited in the meantime
      i.cues = r.cues.filter((q) => q.item === i.id && q.start < length(i)).map(({ item, ...q }) => ({ ...q, end: Math.min(q.end, length(i)), id: uid() }))
      i.heard = true; n += i.cues.length
    }
    note(n ? `${n} ${n === 1 ? 'subtitle' : 'subtitles'} added` : 'No speech was found')
    return n
  } catch (e) {
    if (e !== 'Cancelled') note(String(e), true)
    return -1
  }
}

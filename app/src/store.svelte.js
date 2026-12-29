import { invoke, convertFileSrc } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'

export const s = $state({
  ready: false, config: null, monitors: [], mics: [], paused: false, autostart: false,
  status: { state: 'starting', detail: '', buffered: 0, tracks: [], hotkey_error: null, encoder: '' },
  clips: [], saving: false, last: null, note: null, editing: null, update: {}, board: null,
})

// Level history for the timeline: plain data, read by the canvas each frame.
export const history = new Map()
const KEEP = 125_000
let noteTimer

/// Keeps a problem in the log for "Report a problem". Never put a title or file name of the user in it.
export const log = (text) => { invoke('log_problem', { text: String(text) }).catch(() => {}) }

/// `why` is what the log gets instead of the text. False when it isn't a problem.
export function note(text, bad = false, why = text) {
  if (bad && why) log(why)
  clearTimeout(noteTimer)
  s.note = { text, bad }
  noteTimer = setTimeout(() => (s.note = null), bad ? 7000 : 3000)
}

export async function call(cmd, args) {
  try { return await invoke(cmd, args) } catch (e) { note(String(e), true); throw e }
}

export async function update(patch) {
  try { s.config = await call('set_config', { config: { ...$state.snapshot(s.config), ...patch } }); return true } catch { return false }
}

export async function refresh() {
  const i = await call('info')
  Object.assign(s, { config: i.config, monitors: i.monitors, mics: i.mics, paused: i.paused, autostart: i.autostart })
}
export async function loadBoard() { s.board = await call('soundboard_info') }
// A combined clip keeps its file name, so its pictures and video need a new address to be read again.
const versions = new Map()
export async function loadClips() {
  const l = await call('clips')
  for (const c of l) for (const f of [c.file, c.thumb]) if (f) versions.set(f, Date.parse(c.created))
  s.clips = l
}

export const src = (p) => convertFileSrc(p) + (versions.has(p) ? '?v=' + versions.get(p) : '')
export const isActive = (id) => history.get(id)?.points.some((p) => p[1] > 0.0002)
export const time = (sec) => `${Math.floor(Math.round(sec) / 60)}:${String(Math.round(sec) % 60).padStart(2, '0')}`

function onEvent(e) {
  if (e.event === 'status') {
    const now = Date.now()
    for (const t of e.tracks) {
      let h = history.get(t.id)
      if (!h) history.set(t.id, (h = { points: [] }))
      h.name = t.name; h.kind = t.kind
      h.points.push([now, t.level])
    }
    for (const [id, h] of history) {
      while (h.points.length && h.points[0][0] < now - KEEP) h.points.shift()
      if (!h.points.length) history.delete(id)
    }
    s.status = e
  } else if (e.event === 'saving') s.saving = true
  else if (e.event === 'saved') {
    s.saving = false; s.last = e.clip
    loadClips().then(() => {
      // It just got longer while it was open.
      if (e.joined && s.editing?.file === e.clip.file) s.editing = s.clips.find((c) => c.file === e.clip.file) ?? s.editing
    }).catch(() => {})
    note(e.joined ? 'Added to your last clip' : 'Clip saved')
  } else if (e.event === 'error') { s.saving = false; note(e.message, true, false) } // the recorder has logged it
}

export async function installUpdate() { try { await call('install_update') } catch {} }

export async function init() {
  await listen('update', (e) => { s.update = e.payload })
  s.update = await invoke('update_status')
  await listen('recorder', (e) => onEvent(e.payload))
  await listen('soundboard', (e) => { if (s.board) s.board.status = e.payload })
  await listen('soundboard-taken', (e) => { if (s.board) s.board.taken = e.payload })
  await listen('config', (e) => { s.config = e.payload }) // changed from the Share window
  await listen('paused', (e) => { s.paused = e.payload; history.clear() })
  await refresh()
  await loadClips()
  s.ready = true
}

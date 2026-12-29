// Turns an edit into what the exporter needs. Used by the editor, and by compilations for edits made earlier.
import { drawItem } from './player.js'

export const freshEdit = (clip, cleanPercent) => {
  const was = clip.tracks.find((t) => t.cleaned)
  return { segments: [{ id: 1, file: clip.file, start: 0, end: clip.seconds, fade_in: 0, fade_out: 0 }], volumes: {}, crop: null, cropX: 0.5, texts: [], zooms: [], sounds: [], clean_mic: !!was, clean_percent: was?.clean_percent ?? cleanPercent }
}
export const shapeOf = (edit) => (edit.crop ?? '9:16').split(':').map(Number)
export const widthOf = (edit, clip) => { const [a, b] = shapeOf(edit); return edit.crop ? Math.min(Math.floor((clip.height * a) / b), clip.width) & ~1 : clip.width }
export const lengthOf = (edit) => edit.segments.reduce((a, x) => a + x.end - x.start, 0)
export const png = (cv) => cv.toDataURL('image/png').split(',')[1]

/// `clip` is the one the edit was started from, which sets the size. `edit` has to be plain data.
export function buildRequest(edit, clip, title) {
  const cv = document.createElement('canvas'); cv.width = widthOf(edit, clip); cv.height = clip.height
  const c = cv.getContext('2d'), total = lengthOf(edit)
  const texts = edit.texts.filter((t) => t.text.trim()).map((t) => {
    c.clearRect(0, 0, cv.width, cv.height); drawItem(c, cv.width, cv.height, t)
    return { png: png(cv), start: t.start, end: t.end >= total - 0.01 && !t.fade_out ? t.end + 1 : t.end, fade_in: t.fade_in, fade_out: t.fade_out }
  })
  return { title, segments: edit.segments, volumes: edit.volumes, crop_x: edit.crop ? edit.cropX : null, crop_shape: shapeOf(edit), texts, zooms: edit.zooms, sounds: edit.sounds.map((a) => ({ file: a.file, start: a.start, offset: a.offset, seconds: a.end - a.start, volume: a.volume, fade_in: a.fade_in, fade_out: a.fade_out })), clean_mic: edit.clean_mic, clean_percent: edit.clean_percent }
}

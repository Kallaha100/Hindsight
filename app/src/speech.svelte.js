// Turning speech into text. Only one at a time, for the editor or the compilation.
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'

/// Set while busy: how far the download ('speech') or the listening ('listen') is.
export const step = $state({ speech: null, listen: null })
export const busy = () => (step.speech !== null ? 'speech' : step.listen !== null ? 'listen' : null)
const WHOM = { mic: 'you', discord: 'friends' }
/// Whose voice is on a sound track. Videos from elsewhere have everything on one.
export const whose = (t) => (t.id === 'outside' ? 'other' : WHOM[t.kind])

let listening
/// `voices` is asked for after the download, because things may have changed by then. Resolves to { cues, language }.
export async function transcribe(voices, language, download) {
  if (busy()) throw 'Subtitles are already being made'
  step[download ? 'speech' : 'listen'] = 0
  try {
    await (listening ??= listen('comp', ({ payload: e }) => { if (e.kind in step && step[e.kind] !== null) step[e.kind] = e.value }))
    if (download) { await invoke('speech_get'); step.listen = 0; step.speech = null }
    return await invoke('comp_listen', { voices: voices(), language })
  } finally { step.speech = step.listen = null }
}
export const LANGS = { auto: 'Detect by itself', en: 'English', da: 'Danish', nl: 'Dutch', fi: 'Finnish', fr: 'French', de: 'German', el: 'Greek', hi: 'Hindi', hu: 'Hungarian', is: 'Icelandic', it: 'Italian', ja: 'Japanese', ko: 'Korean', zh: 'Chinese', no: 'Norwegian', pl: 'Polish', pt: 'Portuguese', ro: 'Romanian', ru: 'Russian', es: 'Spanish', sv: 'Swedish', cs: 'Czech', tr: 'Turkish', uk: 'Ukrainian', ar: 'Arabic', th: 'Thai', vi: 'Vietnamese', id: 'Indonesian' }

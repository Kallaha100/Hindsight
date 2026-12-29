<script>
  import { s } from './store.svelte.js'
</script>

<dl>
  <dt>It records all the time</dt>
  <dd>While Hindsight runs, it keeps the last {s.config.buffer_secs} seconds of your screen in memory and constantly throws away anything older. A video file is only made when you save a clip.</dd>
  <dt>Clips show what you saw</dt>
  <dd>In whole-screen mode, a clip can include private messages, notifications, passwords and open tabs. Check a clip before you share it. You can pause at any time, or record only while gaming.</dd>
  <dt>Other people's voices are recorded</dt>
  <dd>Clips include Discord calls, your microphone and other programs that make sound. Let the people you talk to know. In some places you need their permission.</dd>
  <dt>Everything stays on this PC</dt>
  <dd>There is no account, and Hindsight doesn't upload anything. Clips are saved in <span class="path">{s.config.clips_dir}</span>, and nothing is deleted unless you delete it. It only goes online to ask GitHub for new versions, which you can turn off in Settings, and to download extra parts for beta features when you ask for them: VB-CABLE for the soundboard, and speech recognition for subtitles. Subtitles are made on this PC, so what you say never leaves it. A problem report is a text file that you read and send yourself.</dd>
  <dt>It stays out of your games</dt>
  <dd>Hindsight uses the capture features built into Windows. It doesn't change games, read their memory or install drivers. Only the soundboard needs a virtual microphone, and you choose that yourself. Anti-cheat programs make their own decisions, so no recorder can guarantee they will all accept it.</dd>
</dl>

<style>
  dl { margin: 0; display: grid; grid-template-columns: 190px minmax(0, 1fr); gap: 13px 24px; }
  dt { font-weight: 600; } dd { margin: 0; color: var(--soft); }
  .path { color: var(--text); overflow-wrap: anywhere; user-select: text; }
  @media (max-width: 820px) { dl { grid-template-columns: 1fr; gap: 4px; } dd { margin-bottom: 12px; } }
</style>

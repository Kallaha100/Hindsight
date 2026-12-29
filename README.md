# Hindsight

Keeps the last moments of your screen in memory and saves them as a clip when you press a hotkey. For Windows 10 and 11.

**[Download the newest version](https://github.com/Kallaha100/Hindsight/releases/latest)**: get the file ending in `setup.exe` and run it. Windows may say it doesn't know the program, because it isn't signed with a paid certificate. Choose *More info*, then *Run anyway*. After that, Hindsight tells you when there is a new version.

## How it is built

- `recorder/`: capture, encoding, sound tracks, hotkey and saving (Rust, separate process)
- `app/`: tray app and interface (Tauri + Svelte)
- `gputest/`: stand-alone graphics card test to send to someone else
- `tools/`: FFmpeg (LGPL build), used only when a clip is saved or shared

A clip that overlaps the one before it is added to it (`Last` in `recorder/src/save.rs`). Both are cut from the same encoded recording, so the clip before is cut at the keyframe where the new one begins and continued from there, without encoding the picture again. Its working files stay in `.hindsight/tmp-*` until the buffer no longer reaches back to it. A clip that is part of an unfinished edit or the compilation, or in use, is left alone and the new one is saved separately.

*Combine* on the Clips page does the same for clips saved earlier (`recorder/src/combine.rs`). Those have no exact times, so it looks for the place where the encoded pictures of one clip continue in the next. A still picture fits in many places, so then the sound has to decide. Without proof nothing is joined.

Sharing makes a copy under the chosen limit (19 MB unless changed) in `Clips/.hindsight/shared` (removed after a day) and opens a small window to drag it from. The original is never changed.

The editor (`app/src/Editor.svelte`, `app/src/player.js`) describes an edit as a list of parts, volumes, a crop and texts. `recorder/src/edit.rs` turns that into a new clip.

`recorder/src/denoise.rs` removes microphone noise with DeepFilterNet (MIT, model included), only after saving or while editing. A clip's microphone track is always the original; `cleaned` in its details says that the combined sound uses the cleaned one.

Unfinished edits are kept as `.hindsight/<clip>.edit`. Sharing an edit renders it to `.hindsight/shared/edits` and never adds a clip.

*Report a problem* in Settings (`app/src-tauri/src/report.rs`) makes a text file for the person to send themselves; nothing is uploaded. It holds facts about the PC (`recorder/src/system.rs`) and the end of two logs, `app.log` and `recorder.log`. `Cleaner` takes names, folders and titles out of the log lines. When you add a log line or an error text, keep titles and file names out of it, or check that `Cleaner` catches them.

## Build

```powershell
$env:CARGO_TARGET_DIR = "$env:USERPROFILE\.cargo-target\hindsight"   # avoids Windows path length limits
cd app; npm install; npx tauri build --no-bundle
```

Put an LGPL build of `ffmpeg.exe` in `tools/` first. It is too large to keep here. Also put `msvcp140.dll`, `vcruntime140.dll`, `vcruntime140_1.dll` and `vcomp140.dll` from Visual Studio's `VC/Redist/MSVC/<version>/x64` in `tools/runtime/`. Speech recognition needs them, and not every PC has them.

GPU test (self-contained exe, needs `tools\ffmpeg.exe` next to it):

```powershell
$env:RUSTFLAGS = "-C target-feature=+crt-static"; cargo build --release -p gputest --target-dir "$env:USERPROFILE\.cargo-target\hindsight-test"
```

Unit tests: `cargo test -p recorder`, with the full path of `tools` in `HINDSIGHT_TOOLS`

## Release a new version

```powershell
node release.mjs 1.0.1 "What changed, in a sentence or two."
```

This runs the tests, builds the installer, signs it, uploads the code and publishes the release. Installed copies find it by themselves. Signing needs the private key in `%USERPROFILE%\.tauri\hindsight.key`. Without that exact key, installed copies refuse updates, so keep a backup and never add it here.

## Made with

- [FFmpeg](https://ffmpeg.org) (LGPL 3, `tools/FFMPEG-LICENSE.txt`), an unchanged build from [BtbN/FFmpeg-Builds](https://github.com/BtbN/FFmpeg-Builds), where its source and build scripts are. It is a separate program that you can replace with your own build.
- [DeepFilterNet](https://github.com/Rikorose/DeepFilterNet) (MIT, `tools/DEEPFILTERNET-LICENSE.txt`)
- [whisper.cpp](https://github.com/ggml-org/whisper.cpp), OpenAI's Whisper large-v3-turbo and Silero VAD (MIT), downloaded from GitHub and Hugging Face the first time someone makes subtitles
- [Tauri](https://tauri.app) and [Svelte](https://svelte.dev)

Sound edits (`app/src/sound.js`, `curve` in `recorder/src/edit.rs`) are kept per part and track in seconds of the original clip, so they follow the footage. The two must stay the same, or the preview and the saved clip will differ.

The soundboard is a beta feature, switched on in Settings (`recorder/src/soundboard.rs`). It mixes the microphone with sounds and plays both into a virtual cable, whose other end other programs use as a microphone. It runs in the app and not in the recorder, so a recorder restart never cuts the voice. It works with VB-CABLE by VB-Audio (donationware, www.vb-cable.com, downloaded from VB-Audio only when needed and checked against a fixed SHA-256) or the microphone Steam installs. Check it with real devices: `cargo test -p recorder --lib -- --ignored real_devices --nocapture`.

The compilation maker is a beta feature too (`app/src/comp.svelte.js`, `app/src/Compilation.svelte`, `recorder/src/compile.rs`). It is kept in `.hindsight/compilation`. A video that was edited in it is rendered to a file there, so the timeline only plays ordinary files. Saving encodes each video on its own at the final size, with its texts and subtitles, and joins them without encoding again. Texts and subtitles are kept in seconds of the video they belong to, so they follow it. `app/src/subs.js` draws subtitles for both the preview and the saved video.

The editor makes subtitles too while beta features are on. It keeps them in seconds of the clip they were heard in, and `app/src/place.js` works out where they are in the edited video, so they stay on their words through every cut. Adding such a clip to a compilation hands its subtitles over.

Subtitles (`recorder/src/speech.rs`) cut the silence out of the microphone, the Discord track or the sound of an outside video, send everything that is left through Whisper once at idle priority, and put every word back where it was said. The downloads are pinned by SHA-256 in `app/src-tauri/src/compile.rs`. Real tests: `cargo test -p recorder -- --include-ignored compile speech`, with Whisper's folder in `HINDSIGHT_SPEECH` and a recording in `HINDSIGHT_SPEECH_WAV` for the speech part.

Windows 10 draws a yellow outline around whatever Windows Graphics Capture records, and can't turn it off. There, `recorder/src/duplicate.rs` records whole screens with Desktop Duplication instead, and draws the mouse pointer itself. A game window that doesn't fill its screen is still recorded the usual way, with the outline. Set `HINDSIGHT_TEST_DUPLICATE` to try it on Windows 11.

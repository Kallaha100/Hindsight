# Hindsight

Keeps the last moments of your screen in memory and saves them as a clip when you press a hotkey. For Windows 10 and 11.

**[Download the newest version](https://github.com/Kallaha100/Hindsight/releases/latest)**: get the file ending in `setup.exe` and run it. Windows may say it doesn't know the program, because it isn't signed with a paid certificate. Choose *More info*, then *Run anyway*. After that, Hindsight tells you when there is a new version.

## How it is built

- `recorder/`: capture, encoding, sound tracks, hotkey and saving (Rust, separate process)
- `app/`: tray app and interface (Tauri + Svelte)
- `gputest/`: stand-alone graphics card test to send to someone else
- `tools/`: FFmpeg (LGPL build), used only when a clip is saved or shared

Sharing makes a copy under the chosen limit (19 MB unless changed) in `Clips/.hindsight/shared` (removed after a day) and opens a small window to drag it from. The original is never changed.

The editor (`app/src/Editor.svelte`, `app/src/player.js`) describes an edit as a list of parts, volumes, a crop and texts. `recorder/src/edit.rs` turns that into a new clip.

`recorder/src/denoise.rs` removes microphone noise with DeepFilterNet (MIT, model included), only after saving or while editing. A clip's microphone track is always the original; `cleaned` in its details says that the combined sound uses the cleaned one.

Unfinished edits are kept as `.hindsight/<clip>.edit`. Sharing an edit renders it to `.hindsight/shared/edits` and never adds a clip.

## Build

```powershell
$env:CARGO_TARGET_DIR = "$env:USERPROFILE\.cargo-target\hindsight"   # avoids Windows path length limits
cd app; npm install; npx tauri build --no-bundle
```

Put an LGPL build of `ffmpeg.exe` in `tools/` first. It is too large to keep here.

GPU test (self-contained exe, needs `tools\ffmpeg.exe` next to it):

```powershell
$env:RUSTFLAGS = "-C target-feature=+crt-static"; cargo build --release -p gputest --target-dir "$env:USERPROFILE\.cargo-target\hindsight-test"
```

Unit tests: `cargo test -p recorder`

## Release a new version

```powershell
node release.mjs 1.0.1 "What changed, in a sentence or two."
```

This runs the tests, builds the installer, signs it, uploads the code and publishes the release. Installed copies find it by themselves. Signing needs the private key in `%USERPROFILE%\.tauri\hindsight.key`. Without that exact key, installed copies refuse updates, so keep a backup and never add it here.

## Made with

- [FFmpeg](https://ffmpeg.org) (LGPL 3, `tools/FFMPEG-LICENSE.txt`), an unchanged build from [BtbN/FFmpeg-Builds](https://github.com/BtbN/FFmpeg-Builds), where its source and build scripts are. It is a separate program that you can replace with your own build.
- [DeepFilterNet](https://github.com/Rikorose/DeepFilterNet) (MIT, `tools/DEEPFILTERNET-LICENSE.txt`)
- [Tauri](https://tauri.app) and [Svelte](https://svelte.dev)

Sound edits (`app/src/sound.js`, `curve` in `recorder/src/edit.rs`) are kept per part and track in seconds of the original clip, so they follow the footage. The two must stay the same, or the preview and the saved clip will differ.

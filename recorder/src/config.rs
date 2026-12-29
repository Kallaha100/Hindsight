use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Record a whole monitor all the time.
    Monitor,
    /// Record only a game's window, from when it is first in front until it closes.
    Game,
}

/// One sound on the soundboard. The sound itself is kept as `<id>.pcm` in the sounds folder.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Sound {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub hotkey: Option<String>,
    /// Volume, 0 to 200.
    pub percent: u32,
    pub seconds: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Soundboard {
    pub on: bool,
    /// The real microphone. Filled in from `Config::mic`.
    #[serde(skip)]
    pub mic: Option<String>,
    pub mic_percent: u32,
    /// Play the sounds in your own headphones too.
    pub hear: bool,
    pub hear_percent: u32,
    pub stop_hotkey: Option<String>,
    pub sounds: Vec<Sound>,
}
impl Default for Soundboard {
    fn default() -> Self {
        Self { on: false, mic: None, mic_percent: 100, hear: true, hear_percent: 60, stop_hotkey: None, sounds: vec![] }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub mode: Mode,
    /// GDI device name such as `\\.\DISPLAY1`. None = primary monitor.
    pub monitor: Option<String>,
    /// Record the screen a game is on instead, while there is one.
    pub follow_game: bool,
    pub buffer_secs: u32,
    pub fps: u32,
    /// Output height. None = same as the screen.
    pub height: Option<u32>,
    /// None = picked from resolution and fps.
    pub bitrate_kbps: Option<u32>,
    pub mic_enabled: bool,
    /// Audio endpoint id. None = Windows default microphone.
    pub mic: Option<String>,
    /// Remove background noise from the microphone in new clips.
    pub clean_mic: bool,
    /// How much of it, 0 to 100.
    pub clean_percent: u32,
    pub hotkey: String,
    pub clips_dir: PathBuf,
    /// Executable names (lowercase) that never get an audio track.
    pub excluded_apps: Vec<String>,
    /// Executable names (lowercase) the user marked as games.
    pub games: Vec<String>,
    /// Largest shared copy, in MB of a million bytes. That is the strict way, so it fits however an app counts.
    pub share_mb: u32,
    /// Add a clip to the one before it when they overlap.
    pub combine: bool,
    pub popup: bool,
    pub sound: bool,
    pub setup_done: bool,
    /// Ask GitHub now and then if there is a newer version.
    pub check_updates: bool,
    /// Show features that are still being tried out.
    pub beta: bool,
    pub soundboard: Soundboard,
}

impl Default for Config {
    fn default() -> Self {
        let videos = std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_default().join("Videos");
        Self {
            mode: Mode::Monitor,
            monitor: None,
            follow_game: false,
            buffer_secs: 30,
            fps: 30,
            height: None,
            bitrate_kbps: None,
            mic_enabled: true,
            mic: None,
            clean_mic: false,
            clean_percent: 100,
            hotkey: "Ctrl+F10".into(),
            clips_dir: videos.join("Clips"),
            excluded_apps: vec![],
            games: vec![],
            share_mb: 19, // Discord allows 20 without Nitro
            combine: true,
            popup: true,
            sound: true,
            setup_done: false,
            check_updates: true,
            beta: false,
            soundboard: Default::default(),
        }
    }
}

impl Config {
    /// Clamp values that could come from a hand-edited or outdated file.
    pub fn sanitized(mut self) -> Self {
        self.buffer_secs = self.buffer_secs.clamp(5, 120);
        self.fps = self.fps.clamp(15, 120);
        self.height = self.height.map(|h| h.clamp(360, 4320));
        self.bitrate_kbps = self.bitrate_kbps.map(|b| b.clamp(1_000, 100_000));
        self.clean_percent = self.clean_percent.clamp(10, 100);
        self.share_mb = self.share_mb.clamp(2, 2000);
        let b = &mut self.soundboard;
        b.on &= self.beta;
        b.mic_percent = b.mic_percent.min(200);
        b.hear_percent = b.hear_percent.min(200);
        b.sounds.truncate(100);
        for s in &mut b.sounds {
            s.percent = s.percent.min(200);
            s.name = s.name.chars().take(60).collect();
        }
        // An id becomes a file name.
        b.sounds.retain(|s| !s.id.is_empty() && s.id.chars().all(|c| c.is_ascii_alphanumeric()));
        for list in [&mut self.excluded_apps, &mut self.games] {
            list.iter_mut().for_each(|s| *s = s.to_lowercase());
        }
        self
    }

    /// Changes to these need the video pipeline to restart.
    pub fn same_video(&self, o: &Self) -> bool {
        (self.mode, &self.monitor, self.follow_game, self.fps, self.height, self.bitrate_kbps, &self.games)
            == (o.mode, &o.monitor, o.follow_game, o.fps, o.height, o.bitrate_kbps, &o.games)
    }
}

//! Settings stored in `simplecap.json` next to the exe (portable, no registry).

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
pub enum Mode {
    Region,
    Full,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
pub enum Quality {
    Small,
    Balanced,
    High,
}

impl Quality {
    pub const ALL: [Quality; 3] = [Quality::Small, Quality::Balanced, Quality::High];

    pub fn label(self) -> &'static str {
        match self {
            Quality::Small => "Small",
            Quality::Balanced => "Balanced",
            Quality::High => "High",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Quality::Small => "~3 MB per 30 s · 30 fps",
            Quality::Balanced => "~10 MB per 30 s · 30 fps",
            Quality::High => "~30 MB per 30 s · 60 fps",
        }
    }

    pub fn video_bitrate(self) -> u32 {
        match self {
            Quality::Small => 700_000,
            Quality::Balanced => 2_500_000,
            Quality::High => 8_000_000,
        }
    }

    pub fn audio_bitrate(self) -> u32 {
        match self {
            Quality::Small => 96_000,
            Quality::Balanced => 128_000,
            Quality::High => 160_000,
        }
    }

    pub fn fps(self) -> u32 {
        match self {
            Quality::High => 60,
            _ => 30,
        }
    }

}

#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(default)]
pub struct Settings {
    pub mode: Mode,
    pub quality: Quality,
    pub mic_on: bool,
    /// Friendly device name; `None` = Windows default microphone.
    pub mic_device: Option<String>,
    pub system_audio: bool,
    pub screenshot_dir: PathBuf,
    pub video_dir: PathBuf,
}

impl Default for Settings {
    fn default() -> Self {
        let pics = dirs::picture_dir().or_else(dirs::home_dir).unwrap_or_else(|| PathBuf::from("."));
        let vids = dirs::video_dir().or_else(dirs::home_dir).unwrap_or_else(|| PathBuf::from("."));
        Self {
            mode: Mode::Region,
            quality: Quality::Small,
            mic_on: true,
            mic_device: None,
            system_audio: false,
            screenshot_dir: pics.join("SimpleCap"),
            video_dir: vids.join("SimpleCap"),
        }
    }
}

fn settings_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    Some(exe.parent()?.join("simplecap.json"))
}

impl Settings {
    pub fn load() -> Self {
        settings_path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    /// Best effort: a read-only folder just means settings aren't remembered.
    pub fn save(&self) {
        if let (Some(p), Ok(json)) = (settings_path(), serde_json::to_string_pretty(self)) {
            let _ = std::fs::write(p, json);
        }
    }
}

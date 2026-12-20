//! User settings, stored as one JSON document in the database.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    /// Folders scanned for music (recursively).
    pub library_folders: Vec<String>,
    /// Use the file's artist tag for the band instead of the file name when both exist.
    pub prefer_tag_artist: bool,
    /// Shuffle favours songs with higher ratings.
    pub smart_shuffle: bool,
    /// UI accent colour name.
    pub accent: String,
    /// Last folder songs were downloaded into.
    pub download_folder: Option<String>,
    /// "mp3" or "original" (keep YouTube's audio as-is, no re-encode).
    pub download_format: String,
    /// "v0", "320", "256", "192" or "128".
    pub mp3_quality: String,
    /// "band_title" (ALESTORM drink), "band_dash_title" (Alestorm - Drink) or "title".
    pub name_style: String,
    pub embed_cover: bool,
    /// Explicit tool locations (empty = find automatically).
    pub ytdlp_path: Option<String>,
    pub ffmpeg_path: Option<String>,
    /// Browser (or cookies.txt file) whose YouTube sign-in yt-dlp borrows when YouTube asks
    /// Playr to prove it isn't a bot, and to read private playlists. None = never sign in.
    pub youtube_sign_in: Option<String>,
    /// Which of the sign-in's Google accounts (or brand channels) Playr uses. None = the first
    /// one with a YouTube channel.
    pub youtube_account: Option<YoutubeAccount>,
    /// Move the original to the recycle bin after converting to MP3.
    pub delete_original_after_convert: bool,
    /// Custom keyboard shortcuts: action id → key combos (empty = defaults).
    pub keybinds: std::collections::HashMap<String, Vec<String>>,
    /// Look of the interface: "default", or "bog" / "bog_winter" / "bog_fall".
    pub skin: String,
    /// Interface zoom factor.
    pub ui_zoom: f64,
    /// How many radio slots the Mixes n' Radio page has.
    pub radio_slots: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            library_folders: Vec::new(),
            prefer_tag_artist: false,
            smart_shuffle: true,
            accent: "violet".into(),
            download_folder: None,
            download_format: "mp3".into(),
            mp3_quality: "v0".into(),
            name_style: "band_title".into(),
            embed_cover: true,
            ytdlp_path: None,
            ffmpeg_path: None,
            youtube_sign_in: None,
            youtube_account: None,
            delete_original_after_convert: true,
            keybinds: Default::default(),
            skin: "default".into(),
            ui_zoom: 1.0,
            radio_slots: 4,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct YoutubeAccount {
    /// `ytweb::Account::key`.
    pub key: String,
    /// "Folvin (@folvin)", for when it isn't signed in any more.
    pub name: String,
}

pub fn mp3_quality_args(q: &str) -> Vec<String> {
    match q {
        "320" | "256" | "192" | "128" => vec!["-b:a".into(), format!("{q}k")],
        "v2" => vec!["-q:a".into(), "2".into()],
        _ => vec!["-q:a".into(), "0".into()],
    }
}

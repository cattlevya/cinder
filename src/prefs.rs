use chrono::Timelike;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

pub const ZOOM_MIN: f32 = 0.75;
pub const ZOOM_MAX: f32 = 1.50;
pub const ZOOM_STEPS: [f32; 6] = [0.75, 0.85, 1.0, 1.15, 1.25, 1.50];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PrivacyConfig {
    pub enabled: bool,
    pub blur_previews: bool,
    pub blur_messages: bool,
    pub blur_media: bool,
    pub blur_names: bool,
    pub hide_notif_content: bool,
    pub idle_secs: u32,
}

impl Default for PrivacyConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            blur_previews: true,
            blur_messages: false,
            blur_media: true,
            blur_names: false,
            hide_notif_content: true,
            idle_secs: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ThemeStyle {
    #[default]
    SkullIcon,
    IMessage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum NotificationSound {
    #[default]
    Circles,
    BubblePop,
    MusicBox,
    KittyBell,
    Sparkle,
    PeachDrop,
    TriTone,
    Note,
    Rebound,
    Bamboo,
    Chord,
    Glass,
    Pulse,
    Popcorn,
    Aurora,
    Custom,
    Silent,
}

impl NotificationSound {
    pub const ALL: [Self; 17] = [
        Self::Circles,
        Self::BubblePop,
        Self::MusicBox,
        Self::KittyBell,
        Self::Sparkle,
        Self::PeachDrop,
        Self::TriTone,
        Self::Note,
        Self::Rebound,
        Self::Bamboo,
        Self::Chord,
        Self::Glass,
        Self::Pulse,
        Self::Popcorn,
        Self::Aurora,
        Self::Custom,
        Self::Silent,
    ];

    #[cfg(test)]
    pub const PRESETS: [Self; 15] = [
        Self::Circles,
        Self::BubblePop,
        Self::MusicBox,
        Self::KittyBell,
        Self::Sparkle,
        Self::PeachDrop,
        Self::TriTone,
        Self::Note,
        Self::Rebound,
        Self::Bamboo,
        Self::Chord,
        Self::Glass,
        Self::Pulse,
        Self::Popcorn,
        Self::Aurora,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Circles => "Circles",
            Self::BubblePop => "Bubble Pop",
            Self::MusicBox => "Music Box",
            Self::KittyBell => "Kitty Bell",
            Self::Sparkle => "Sparkle",
            Self::PeachDrop => "Peach Drop",
            Self::TriTone => "Tri-tone",
            Self::Note => "Note",
            Self::Rebound => "Rebound",
            Self::Bamboo => "Bamboo",
            Self::Chord => "Chord",
            Self::Glass => "Glass",
            Self::Pulse => "Pulse",
            Self::Popcorn => "Popcorn",
            Self::Aurora => "Aurora",
            Self::Custom => "Custom",
            Self::Silent => "Silent",
        }
    }

    pub const fn description(self) -> &'static str {
        match self {
            Self::Circles => "iPhone-style dreamy sparkling bell cascade (default).",
            Self::BubblePop => "Cute bubbly double water-droplet bloop.",
            Self::MusicBox => "Sweet tinkling celesta music-box arpeggio.",
            Self::KittyBell => "Bright tiny double collar-bell jingle.",
            Self::Sparkle => "Playful rising fairy glockenspiel flutter.",
            Self::PeachDrop => "Cozy warm kalimba bounce triad.",
            Self::TriTone => "Classic 3-note ascending chime.",
            Self::Note => "Crisp resonant marimba tone.",
            Self::Rebound => "Bouncy modern two-note cadence.",
            Self::Bamboo => "Warm hollow double wood tap.",
            Self::Chord => "Luminous electric-piano major chord.",
            Self::Glass => "Clear crystalline bell ping.",
            Self::Pulse => "Soft rhythmic double pulse.",
            Self::Popcorn => "Playful three-tap staccato pop.",
            Self::Aurora => "Gentle rising bell triad.",
            Self::Custom => "Play your own WAV, MP3, M4A, or OGG/Opus audio file.",
            Self::Silent => "Show visual toast alerts without audio.",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum MascotStyle {
    #[default]
    Cat,
    Skull,
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum BubbleStyle {
    #[default]
    Default,
    CharcoalCat,
    BoneSkull,
    Ladybug,
    SketchNote,
    Blossom,
}

impl BubbleStyle {
    pub const ALL: [Self; 6] = [
        Self::Default,
        Self::CharcoalCat,
        Self::BoneSkull,
        Self::Ladybug,
        Self::SketchNote,
        Self::Blossom,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Default => "Default",
            Self::CharcoalCat => "Cinder Cat",
            Self::BoneSkull => "Ink Skull",
            Self::Ladybug => "Ladybug",
            Self::SketchNote => "Ink Sketch",
            Self::Blossom => "Sakura Petal",
        }
    }

    pub const fn tagline(self) -> &'static str {
        match self {
            Self::Default => "Classic clean WhatsApp & Cinder chat bubbles.",
            Self::CharcoalCat => "Mascot #1: warm cream & charcoal ink with a peeking cat.",
            Self::BoneSkull => "Mascot #2: obsidian ink & bone border with a mini Cinder skull.",
            Self::Ladybug => "Lucky crimson & clover bubbles with a spotted ladybug friend.",
            Self::SketchNote => "Hand-drawn ink note outlines with playful corner doodles.",
            Self::Blossom => "Soft sakura blush & lavender adorned with spring petals.",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum WallpaperFit {
    #[default]
    Smart,
    Cover,
    Contain,
    Tile,
}

impl WallpaperFit {
    pub const ALL: [Self; 4] = [Self::Smart, Self::Cover, Self::Contain, Self::Tile];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Smart => "Smart",
            Self::Cover => "Fill",
            Self::Contain => "Fit",
            Self::Tile => "Tile",
        }
    }

    pub const fn tooltip(self) -> &'static str {
        match self {
            Self::Smart => "Fills the chat when ratios match, and smoothly frames with ambient blur on extreme window ratios.",
            Self::Cover => "Fills the whole chat area while preserving image aspect ratio (crops edges on resize).",
            Self::Contain => "Shows the entire image uncropped with a blurred ambient backdrop.",
            Self::Tile => "Repeats the image cleanly at native aspect ratio.",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AutoDownloadConfig {
    pub photos: bool,
    pub videos: bool,
    pub audio: bool,
    pub documents: bool,
    pub stickers: bool,
}

impl Default for AutoDownloadConfig {
    fn default() -> Self {
        Self {
            photos: true,
            videos: false,
            audio: true,
            documents: false,
            stickers: true,
        }
    }
}

impl AutoDownloadConfig {
    pub fn allows_media_kind(&self, kind: crate::model::MediaKind) -> bool {
        match kind {
            crate::model::MediaKind::Image => self.photos,
            crate::model::MediaKind::Video => self.videos,
            crate::model::MediaKind::Audio => self.audio,
            crate::model::MediaKind::Document => self.documents,
            crate::model::MediaKind::Sticker => self.stickers,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppPrefs {
    pub close_to_tray: bool,
    pub autostart: bool,
    pub show_unread_counts: bool,
    pub theme_style: ThemeStyle,
    pub mascot_style: MascotStyle,
    pub bubble_style: BubbleStyle,
    pub idle_dim_secs: u32,
    pub zoom: f32,
    pub download_dir: Option<PathBuf>,
    pub auto_download: AutoDownloadConfig,
    pub quiet_hours: bool,
    pub quiet_start: String,
    pub quiet_end: String,
    pub respect_muted_chats: bool,
    pub notify_when_focused: bool,
    #[serde(default)]
    pub notify_focused_v2: bool,
    pub notif_sound: NotificationSound,
    pub notif_custom_sound_path: Option<PathBuf>,
    pub notif_sound_volume: f32,
    pub privacy: PrivacyConfig,
    pub wallpaper_path: Option<PathBuf>,
    pub wallpaper_fit: WallpaperFit,
    pub wallpaper_dim: f32,
    pub wallpaper_focal: [f32; 2],
}

impl Default for AppPrefs {
    fn default() -> Self {
        Self {
            close_to_tray: true,
            autostart: false,
            show_unread_counts: true,
            theme_style: ThemeStyle::SkullIcon,
            mascot_style: MascotStyle::Cat,
            bubble_style: BubbleStyle::Default,
            idle_dim_secs: 60,
            zoom: 1.0,
            download_dir: None,
            auto_download: AutoDownloadConfig::default(),
            quiet_hours: false,
            quiet_start: "22:00".to_string(),
            quiet_end: "08:00".to_string(),
            respect_muted_chats: true,
            notify_when_focused: false,
            notify_focused_v2: true,
            notif_sound: NotificationSound::TriTone,
            notif_custom_sound_path: None,
            notif_sound_volume: 0.80,
            privacy: PrivacyConfig::default(),
            wallpaper_path: None,
            wallpaper_fit: WallpaperFit::Smart,
            wallpaper_dim: 0.28,
            wallpaper_focal: [0.5, 0.5],
        }
    }
}

impl AppPrefs {
    pub fn sanitized(mut self) -> Self {
        if !self.notify_focused_v2 {
            self.notify_when_focused = false;
            self.notify_focused_v2 = true;
        }
        self.zoom = sanitize_zoom(self.zoom);
        self.notif_sound_volume = if self.notif_sound_volume.is_finite() {
            self.notif_sound_volume.clamp(0.0, 1.0)
        } else {
            0.80
        };
        if let Some(ref p) = self.notif_custom_sound_path
            && !p.is_file()
        {
            self.notif_custom_sound_path = None;
        }
        self.idle_dim_secs = self.idle_dim_secs.min(3600);
        self.wallpaper_dim = if self.wallpaper_dim.is_finite() {
            self.wallpaper_dim.clamp(0.0, 0.80)
        } else {
            0.28
        };
        for c in &mut self.wallpaper_focal {
            *c = if c.is_finite() { c.clamp(0.0, 1.0) } else { 0.5 };
        }
        if parse_hhmm(&self.quiet_start).is_none() {
            self.quiet_start = "22:00".to_string();
        }
        if parse_hhmm(&self.quiet_end).is_none() {
            self.quiet_end = "08:00".to_string();
        }
        if let Some(ref p) = self.download_dir
            && (!p.exists() || !p.is_dir())
        {
            self.download_dir = None;
        }
        self
    }

    pub fn is_quiet_now(&self) -> bool {
        if !self.quiet_hours {
            return false;
        }
        let (Some(start), Some(end)) = (parse_hhmm(&self.quiet_start), parse_hhmm(&self.quiet_end))
        else {
            return false;
        };
        let now = chrono::Local::now();
        in_quiet_window(start, end, now.hour() * 60 + now.minute())
    }

    /// Exports preferences only (never includes login session, messages, contacts, or lock password).
    pub fn export_to_file(&self, path: &Path) -> Result<(), String> {
        let json = serde_json::to_string_pretty(&self.clone().sanitized())
            .map_err(|e| format!("Failed to serialize settings: {e}"))?;
        crate::model::atomic_write_bytes(path, json.as_bytes())
            .map_err(|e| format!("Failed to write settings file: {e}"))
    }

    /// Imports preferences from a JSON backup file with sanitization.
    pub fn import_from_file(path: &Path) -> Result<Self, String> {
        let raw =
            fs::read_to_string(path).map_err(|e| format!("Failed to read settings file: {e}"))?;
        let parsed: Self = serde_json::from_str(&raw)
            .map_err(|e| format!("Invalid settings backup JSON: {e}"))?;
        Ok(parsed.sanitized())
    }
}

pub fn sanitize_zoom(zoom: f32) -> f32 {
    if zoom.is_finite() {
        zoom.clamp(ZOOM_MIN, ZOOM_MAX)
    } else {
        1.0
    }
}

pub fn step_zoom(current: f32, zoom_in: bool) -> f32 {
    let cur = sanitize_zoom(current);
    const EPS: f32 = 0.01;
    if zoom_in {
        ZOOM_STEPS
            .iter()
            .copied()
            .find(|&z| z > cur + EPS)
            .unwrap_or(ZOOM_MAX)
    } else {
        ZOOM_STEPS
            .iter()
            .rev()
            .copied()
            .find(|&z| z < cur - EPS)
            .unwrap_or(ZOOM_MIN)
    }
}

/// Parses `"HH:MM"` into minutes after midnight (`0..1440`).
pub fn parse_hhmm(raw: &str) -> Option<u32> {
    let (h, m) = raw.trim().split_once(':')?;
    let (h, m) = (h.parse::<u32>().ok()?, m.parse::<u32>().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

/// Returns true when `now` is inside `[start, end)`. Handles ranges crossing midnight.
pub fn in_quiet_window(start: u32, end: u32, now: u32) -> bool {
    if start == end {
        return false;
    }
    if start < end {
        now >= start && now < end
    } else {
        now >= start || now < end
    }
}

#[cfg(windows)]
pub fn apply_windows_autostart(enabled: bool) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
    if enabled {
        let exe = std::env::current_exe().map_err(|e| format!("Cannot locate executable: {e}"))?;
        let value = format!("\"{}\" --autostart", exe.to_string_lossy());
        let out = std::process::Command::new("reg")
            .args(["add", key, "/v", "Cinder", "/t", "REG_SZ", "/d", &value, "/f"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("Registry update failed: {e}"))?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
        }
    } else {
        let _ = std::process::Command::new("reg")
            .args(["delete", key, "/v", "Cinder", "/f"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn apply_windows_autostart(_enabled: bool) -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quiet_hours_handles_daytime_and_midnight_cross() {
        assert_eq!(parse_hhmm("22:30"), Some(22 * 60 + 30));
        assert_eq!(parse_hhmm("24:00"), None);
        assert_eq!(parse_hhmm("bad"), None);

        // Midnight cross: 22:00..08:00
        let s = 22 * 60;
        let e = 8 * 60;
        assert!(in_quiet_window(s, e, 23 * 60));
        assert!(in_quiet_window(s, e, 2 * 60));
        assert!(!in_quiet_window(s, e, 12 * 60));
        assert!(!in_quiet_window(s, e, 8 * 60));

        // Same start/end means never
        assert!(!in_quiet_window(600, 600, 600));
    }

    #[test]
    fn zoom_steps_and_sanitize_clamp_cleanly() {
        assert_eq!(sanitize_zoom(f32::NAN), 1.0);
        assert_eq!(sanitize_zoom(0.1), ZOOM_MIN);
        assert_eq!(sanitize_zoom(5.0), ZOOM_MAX);
        assert_eq!(step_zoom(1.0, true), 1.15);
        assert_eq!(step_zoom(1.0, false), 0.85);
    }

    #[test]
    fn settings_export_import_roundtrip_excludes_secrets() {
        let dir = std::env::temp_dir().join(format!("wa_prefs_test_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("prefs.json");

        let mut prefs = AppPrefs::default();
        prefs.zoom = 1.25;
        prefs.quiet_hours = true;
        prefs.privacy.enabled = true;
        prefs.privacy.blur_messages = true;
        prefs.export_to_file(&file).unwrap();

        let loaded = AppPrefs::import_from_file(&file).unwrap();
        assert_eq!(loaded, prefs.sanitized());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mascot_style_roundtrips_and_legacy_defaults_to_cat() {
        let legacy: AppPrefs = serde_json::from_str(r#"{"zoom": 1.0}"#).unwrap();
        assert_eq!(legacy.mascot_style, MascotStyle::Cat);

        for style in [MascotStyle::Cat, MascotStyle::Skull, MascotStyle::Off] {
            let mut p = AppPrefs::default();
            p.mascot_style = style;
            let raw = serde_json::to_string(&p).unwrap();
            let decoded: AppPrefs = serde_json::from_str(&raw).unwrap();
            assert_eq!(decoded.mascot_style, style);
        }
    }

    #[test]
    fn auto_download_config_allows_per_media_kind_and_roundtrips() {
        use crate::model::MediaKind;

        let legacy: AppPrefs = serde_json::from_str(r#"{"zoom": 1.0}"#).unwrap();
        assert_eq!(legacy.auto_download, AutoDownloadConfig::default());
        assert!(legacy.auto_download.allows_media_kind(MediaKind::Image));
        assert!(!legacy.auto_download.allows_media_kind(MediaKind::Video));
        assert!(legacy.auto_download.allows_media_kind(MediaKind::Audio));
        assert!(!legacy.auto_download.allows_media_kind(MediaKind::Document));
        assert!(legacy.auto_download.allows_media_kind(MediaKind::Sticker));

        let mut prefs = AppPrefs::default();
        prefs.auto_download = AutoDownloadConfig {
            photos: false,
            videos: true,
            audio: false,
            documents: true,
            stickers: false,
        };
        assert!(!prefs.auto_download.allows_media_kind(MediaKind::Image));
        assert!(prefs.auto_download.allows_media_kind(MediaKind::Video));
        assert!(!prefs.auto_download.allows_media_kind(MediaKind::Audio));
        assert!(prefs.auto_download.allows_media_kind(MediaKind::Document));
        assert!(!prefs.auto_download.allows_media_kind(MediaKind::Sticker));

        let raw = serde_json::to_string(&prefs).unwrap();
        let decoded: AppPrefs = serde_json::from_str(&raw).unwrap();
        assert_eq!(decoded.auto_download, prefs.auto_download);
    }

    #[test]
    fn bubble_style_defaults_and_roundtrips_with_legacy_json() {
        let legacy: AppPrefs = serde_json::from_str(r#"{"zoom": 1.0}"#).unwrap();
        assert_eq!(legacy.bubble_style, BubbleStyle::Default);

        for style in BubbleStyle::ALL {
            let mut p = AppPrefs::default();
            p.bubble_style = style;
            let raw = serde_json::to_string(&p).unwrap();
            let decoded: AppPrefs = serde_json::from_str(&raw).unwrap();
            assert_eq!(decoded.bubble_style, style);
        }
    }

    #[test]
    fn legacy_prefs_migrate_notify_when_focused_to_false_while_respecting_explicit_opt_in() {
        let legacy: AppPrefs =
            serde_json::from_str(r#"{"notify_when_focused": true}"#).unwrap();
        let migrated = legacy.sanitized();
        assert!(!migrated.notify_when_focused);
        assert!(migrated.notify_focused_v2);

        let opt_in: AppPrefs = serde_json::from_str(
            r#"{"notify_when_focused": true, "notify_focused_v2": true}"#,
        )
        .unwrap();
        let kept = opt_in.sanitized();
        assert!(kept.notify_when_focused);
        assert!(kept.notify_focused_v2);
    }
}

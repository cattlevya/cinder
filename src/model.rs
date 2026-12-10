use crate::prefs::{BubbleStyle, NotificationSound, ThemeStyle};
use chrono::{DateTime, Local, TimeZone};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, atomic::AtomicU32};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotifyTheme {
    pub dark_mode: bool,
    pub theme_style: ThemeStyle,
    pub bubble_style: BubbleStyle,
}

impl Default for NotifyTheme {
    fn default() -> Self {
        Self {
            dark_mode: false,
            theme_style: ThemeStyle::SkullIcon,
            bubble_style: BubbleStyle::Default,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct NotifySoundConfig {
    pub sound: NotificationSound,
    pub custom_path: Option<PathBuf>,
    pub volume: f32,
}

impl Default for NotifySoundConfig {
    fn default() -> Self {
        Self {
            sound: NotificationSound::TriTone,
            custom_path: None,
            volume: 0.80,
        }
    }
}

#[derive(Debug, Clone)]
pub struct NotifyPolicy {
    pub muted: bool,
    pub quiet_hours: bool,
    pub quiet_start: String,
    pub quiet_end: String,
    pub hide_notif_content: bool,
    pub respect_muted_chats: bool,
    pub notify_when_focused: bool,
    pub window_focused: bool,
    pub muted_jids: HashSet<String>,
    pub archived_jids: HashSet<String>,
    pub chat_names: HashMap<String, String>,
    pub mention_names: HashMap<String, String>,
    pub theme: NotifyTheme,
    pub sound: NotificationSound,
    pub custom_sound_path: Option<PathBuf>,
    pub sound_volume: f32,
}

impl NotifyPolicy {
    pub fn sound_config(&self) -> NotifySoundConfig {
        NotifySoundConfig {
            sound: self.sound,
            custom_path: self.custom_sound_path.clone(),
            volume: self.sound_volume,
        }
    }
}

impl Default for NotifyPolicy {
    fn default() -> Self {
        Self {
            muted: false,
            quiet_hours: false,
            quiet_start: "22:00".to_string(),
            quiet_end: "08:00".to_string(),
            hide_notif_content: false,
            respect_muted_chats: true,
            notify_when_focused: false,
            window_focused: false,
            muted_jids: HashSet::new(),
            archived_jids: HashSet::new(),
            chat_names: HashMap::new(),
            mention_names: HashMap::new(),
            theme: NotifyTheme::default(),
            sound: NotificationSound::TriTone,
            custom_sound_path: None,
            sound_volume: 0.80,
        }
    }
}

/// Resolves raw numeric `@mention` tokens in notification text to display names.
pub fn resolve_notify_mentions(text: &str, mention_names: &HashMap<String, String>) -> String {
    if !text.contains('@') {
        return text.to_string();
    }
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    let mut prev_char: Option<char> = None;
    while i < bytes.len() {
        if bytes[i] == b'@' && prev_char.is_none_or(|c| !c.is_alphanumeric()) {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            let len = j - (i + 1);
            if (10..=18).contains(&len) {
                let digits = &text[i + 1..j];
                if let Some(name) = mention_names.get(digits).map(|s| s.trim()).filter(|s| !s.is_empty()) {
                    out.push('@');
                    out.push_str(name);
                    prev_char = name.chars().last().or(Some('@'));
                    i = j;
                    continue;
                }
                if len <= 13 && !digits.starts_with('0') {
                    let formatted = format_phone_display(digits);
                    if !formatted.is_empty() {
                        out.push('@');
                        out.push_str(&formatted);
                        prev_char = formatted.chars().last().or(Some('@'));
                        i = j;
                        continue;
                    }
                }
            }
        }
        let Some(ch) = text[i..].chars().next() else {
            break;
        };
        out.push(ch);
        prev_char = Some(ch);
        i += ch.len_utf8();
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConnectionState {
    Connecting,
    WaitingQr { code: String, timeout_secs: u64 },
    WaitingPairCode { code: String, timeout_secs: u64 },
    Connected { own_jid: String, push_name: String },
    Disconnected(String),
    Error(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypingActivity {
    Idle,
    Typing,
    RecordingAudio,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MediaKind {
    Image,
    Video,
    Audio,
    Document,
    Sticker,
}

impl MediaKind {
    pub fn label(self) -> &'static str {
        match self {
            MediaKind::Image => "Photo",
            MediaKind::Video => "Video",
            MediaKind::Audio => "Audio",
            MediaKind::Document => "Document",
            MediaKind::Sticker => "Sticker",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaAttachment {
    pub kind: MediaKind,
    pub filename: String,
    pub mime_type: String,
    pub caption: Option<String>,
    pub local_path: Option<PathBuf>,
    #[serde(default)]
    pub thumbnail_path: Option<PathBuf>,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    pub direct_path: Option<String>,
    pub media_key: Option<Vec<u8>>,
    pub file_sha256: Option<Vec<u8>>,
    pub file_enc_sha256: Option<Vec<u8>>,
    pub file_length: u64,
    #[serde(default)]
    pub view_once: bool,
    #[serde(default)]
    pub view_once_opened: bool,
    #[serde(default)]
    pub view_once_phone_only: bool,
    #[serde(default)]
    pub duration_secs: Option<u32>,
    #[serde(default)]
    pub video_note: bool,
    #[serde(default)]
    pub gif_playback: bool,
    #[serde(default)]
    pub page_count: Option<u32>,
    #[serde(skip)]
    pub downloading: bool,
}

impl MediaAttachment {
    pub fn can_download(&self) -> bool {
        self.local_path.is_none()
            && self.direct_path.is_some()
            && self.media_key.as_ref().is_some_and(|k| k.len() == 32)
            && self.file_sha256.as_ref().is_some_and(|h| h.len() == 32)
            && self.file_enc_sha256.as_ref().is_some_and(|h| h.len() == 32)
    }

    pub fn is_video_note(&self) -> bool {
        self.kind == MediaKind::Video
            && (self.video_note || self.filename == "video_note.mp4")
    }

    pub fn is_gif_video(&self) -> bool {
        self.kind == MediaKind::Video && self.gif_playback
    }

    pub fn display_kind_label(&self) -> &'static str {
        if self.is_video_note() {
            "Video note"
        } else if self.is_gif_video() {
            "GIF"
        } else {
            self.kind.label()
        }
    }

    pub fn view_once_media_label(&self) -> &'static str {
        if self.view_once_phone_only && self.filename == "view_once.bin" {
            return "View once";
        }
        match self.kind {
            MediaKind::Image => "Photo",
            MediaKind::Video => {
                if self.is_video_note() {
                    "Video note"
                } else {
                    "Video"
                }
            }
            MediaKind::Audio => "Voice message",
            _ => self.kind.label(),
        }
    }

    pub fn view_once_snippet_label(&self) -> &'static str {
        if self.view_once_phone_only && self.filename == "view_once.bin" {
            return "View once media";
        }
        match self.kind {
            MediaKind::Image => "View once photo",
            MediaKind::Video if self.is_video_note() => "View once video note",
            MediaKind::Video => "View once video",
            MediaKind::Audio => "View once voice message",
            _ => "View once media",
        }
    }
}

pub fn format_media_duration(secs: u32) -> String {
    let hours = secs / 3600;
    let mins = (secs % 3600) / 60;
    let rem = secs % 60;
    if hours > 0 {
        format!("{hours}:{mins:02}:{rem:02}")
    } else {
        format!("{mins}:{rem:02}")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StickerMessageOrigin {
    pub chat_jid: String,
    pub msg_id: String,
    pub sender_jid: String,
    pub from_me: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedSticker {
    pub filehash: String,
    pub direct_path: Option<String>,
    pub media_key: Option<Vec<u8>>,
    pub file_sha256: Option<Vec<u8>>,
    pub file_enc_sha256: Option<Vec<u8>>,
    pub file_length: u64,
    pub mimetype: String,
    pub local_path: Option<PathBuf>,
    pub is_favorite: bool,
    #[serde(default)]
    pub origin: Option<StickerMessageOrigin>,
    #[serde(skip)]
    pub downloading: bool,
}

/// Parses the WhatsApp CDN `oe=` hex expiration timestamp (seconds) from a `direct_path` or URL.
pub fn direct_path_expiry(direct_path: &str) -> Option<i64> {
    let query_start = direct_path.find('?')?;
    let query = direct_path[query_start + 1..].split('#').next().unwrap_or("");
    for part in query.split('&') {
        if let Some(hex) = part.strip_prefix("oe=")
            && !hex.is_empty()
            && let Ok(ts) = i64::from_str_radix(hex, 16)
        {
            return Some(ts);
        }
    }
    None
}

/// Returns whether a CDN `direct_path` has a parsed `oe=` expiry timestamp in the past.
pub fn is_direct_path_expired(direct_path: &str, now_secs: i64) -> bool {
    direct_path_expiry(direct_path).is_some_and(|oe| oe < now_secs)
}

impl SavedSticker {
    pub fn can_download(&self) -> bool {
        self.local_path.is_none()
            && self.direct_path.is_some()
            && self.media_key.as_ref().is_some_and(|k| k.len() == 32)
            && self.file_sha256.as_ref().is_some_and(|h| h.len() == 32)
            && self.file_enc_sha256.as_ref().is_some_and(|h| h.len() == 32)
    }

    pub fn has_local_file(&self) -> bool {
        self.local_path.as_ref().is_some_and(|p| p.exists())
    }

    pub fn is_fetchable(&self, now_secs: i64) -> bool {
        let has_keys = self.media_key.as_ref().is_some_and(|k| k.len() == 32)
            && self.file_sha256.as_ref().is_some_and(|h| h.len() == 32);
        if !has_keys {
            return false;
        }
        let fresh_direct = self.can_download()
            && self
                .direct_path
                .as_deref()
                .is_some_and(|dp| !is_direct_path_expired(dp, now_secs));
        fresh_direct || self.origin.is_some()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplyContext {
    pub msg_id: String,
    pub sender_jid: String,
    pub text: String,
    pub from_me: bool,
    #[serde(default)]
    pub remote_chat_jid: Option<String>,
    #[serde(default)]
    pub remote_chat_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum MessageStatus {
    Sending,
    Sent,
    Delivered,
    Read,
    Failed(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupMember {
    pub jid: String,
    pub phone_jid: Option<String>,
    pub is_admin: bool,
    pub is_superadmin: bool,
}

#[derive(Debug, Clone)]
pub struct ChatPresenceInfo {
    pub online: bool,
    pub last_seen: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct ChatProfileUpdate {
    pub display_name: Option<String>,
    pub resolved_pn: Option<String>,
    pub about: Option<String>,
    pub blocked: Option<bool>,
    pub group_desc: Option<String>,
    pub group_created_at: Option<i64>,
    pub group_locked: Option<bool>,
    pub group_announcement: Option<bool>,
    pub participants: Option<Vec<GroupMember>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PollData {
    pub question: String,
    pub options: Vec<String>,
    pub selectable_count: u32,
    #[serde(default)]
    pub message_secret: Option<Vec<u8>>,
    #[serde(default)]
    pub creator_jid: String,
    #[serde(default)]
    pub votes: HashMap<String, Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum StatusContentKind {
    Text { background_argb: u32 },
    Image,
    Video,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusUpdateItem {
    pub id: String,
    pub sender_jid: String,
    pub sender_name: String,
    pub from_me: bool,
    pub timestamp: i64,
    pub kind: StatusContentKind,
    pub text: String,
    pub media: Option<MediaAttachment>,
    #[serde(default)]
    pub viewed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct MessageReceipt {
    pub user_jid: String,
    #[serde(default)]
    pub delivered_at: Option<i64>,
    #[serde(default)]
    pub read_at: Option<i64>,
    #[serde(default)]
    pub played_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedContact {
    pub display_name: String,
    #[serde(default)]
    pub phones: Vec<String>,
    #[serde(default)]
    pub wa_jid: Option<String>,
    #[serde(default)]
    pub vcard: String,
}

fn unfold_vcard_lines(vcard: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for raw_line in vcard.replace("\r\n", "\n").split('\n') {
        let line = raw_line.trim_end_matches('\r');
        if (line.starts_with(' ') || line.starts_with('\t')) && !lines.is_empty() {
            if let Some(last) = lines.last_mut() {
                last.push_str(&line[1..]);
            }
        } else {
            lines.push(line.to_string());
        }
    }
    lines
}

fn unescape_vcard_value(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.peek().copied() {
                Some('n' | 'N') => {
                    chars.next();
                    out.push(' ');
                }
                Some(next @ ('\\' | ',' | ';')) => {
                    chars.next();
                    out.push(next);
                }
                _ => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out.trim().to_string()
}

fn escape_vcard_value(raw: &str) -> String {
    let clean: String = raw
        .chars()
        .map(|c| if c == '\r' || c == '\n' { ' ' } else { c })
        .collect();
    clean
        .trim()
        .replace('\\', "\\\\")
        .replace(';', "\\;")
        .replace(',', "\\,")
}

/// Parses a single vCard 2.1/3.0/4.0 block (including Apple/iOS `item1.TEL;waid=...`) into a [`SharedContact`].
pub fn parse_vcard_contact(display_name: Option<&str>, vcard: &str) -> SharedContact {
    let mut fn_name: Option<String> = None;
    let mut n_name: Option<String> = None;
    let mut phones: Vec<String> = Vec::new();
    let mut wa_jid: Option<String> = None;

    for line in unfold_vcard_lines(vcard) {
        let Some((left, raw_val)) = line.split_once(':') else {
            continue;
        };
        let mut parts = left.split(';');
        let prop_raw = parts.next().unwrap_or("").trim();
        let prop = prop_raw
            .rsplit('.')
            .next()
            .unwrap_or(prop_raw)
            .to_ascii_uppercase();

        if prop == "FN" {
            let v = unescape_vcard_value(raw_val);
            if !v.is_empty() && fn_name.is_none() {
                fn_name = Some(v);
            }
        } else if prop == "N" && n_name.is_none() {
            let comps: Vec<String> = raw_val
                .split(';')
                .map(unescape_vcard_value)
                .filter(|s| !s.is_empty())
                .collect();
            if !comps.is_empty() {
                n_name = Some(comps.join(" "));
            }
        } else if prop == "TEL" {
            for param in parts {
                let p_trim = param.trim();
                if let Some((k, v)) = p_trim.split_once('=')
                    && k.trim().eq_ignore_ascii_case("WAID")
                {
                    let digits: String = v.chars().filter(|c| c.is_ascii_digit()).collect();
                    if digits.len() >= 5 && wa_jid.is_none() {
                        wa_jid = Some(format!("{digits}@s.whatsapp.net"));
                    }
                }
            }
            let tel = unescape_vcard_value(raw_val);
            if !tel.is_empty() && !phones.iter().any(|existing| existing == &tel) {
                phones.push(tel);
            }
        }
    }

    if wa_jid.is_none()
        && let Some(first_phone) = phones.first()
    {
        let digits: String = first_phone.chars().filter(|c| c.is_ascii_digit()).collect();
        if digits.len() >= 7 && !digits.starts_with('0') {
            wa_jid = Some(format!("{digits}@s.whatsapp.net"));
        }
    }

    let resolved_name = display_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or(fn_name)
        .or(n_name)
        .or_else(|| phones.first().cloned())
        .unwrap_or_else(|| "Contact Card".to_string());

    SharedContact {
        display_name: resolved_name,
        phones,
        wa_jid,
        vcard: vcard.to_string(),
    }
}

/// Normalizes a phone string to WhatsApp `waid` digits, inferring local leading-`0` country code from `own_jid` when available.
pub fn normalize_phone_digits_for_wa(phone: &str, own_jid: Option<&str>) -> String {
    let digits: String = phone.chars().filter(|c| c.is_ascii_digit()).collect();
    if let Some(rest) = digits.strip_prefix('0')
        && !rest.is_empty()
        && let Some(own) = own_jid
    {
        let own_digits: String = own
            .split('@')
            .next()
            .unwrap_or("")
            .chars()
            .filter(|c| c.is_ascii_digit())
            .collect();
        const COUNTRY_CODES: &[&str] = &[
            "62", "60", "65", "63", "66", "84", "81", "82", "86", "91", "44", "49", "33", "34",
            "39", "61", "1",
        ];
        if let Some(cc) = COUNTRY_CODES
            .iter()
            .find(|&&code| own_digits.starts_with(code) && own_digits.len() > code.len() + 5)
        {
            return format!("{cc}{rest}");
        }
    }
    digits
}

/// Builds a WhatsApp-compatible vCard 3.0 payload (`item1.TEL;waid=...`) and matching [`SharedContact`].
pub fn build_whatsapp_vcard(
    display_name: &str,
    phone: &str,
    own_jid: Option<&str>,
) -> (String, SharedContact) {
    let clean_name: String = display_name
        .chars()
        .map(|c| if c == '\r' || c == '\n' { ' ' } else { c })
        .collect::<String>()
        .trim()
        .to_string();
    let final_name = if clean_name.is_empty() {
        "Contact Card".to_string()
    } else {
        clean_name
    };
    let clean_phone: String = phone
        .chars()
        .map(|c| if c == '\r' || c == '\n' { ' ' } else { c })
        .collect::<String>()
        .trim()
        .to_string();
    let waid = normalize_phone_digits_for_wa(&clean_phone, own_jid);
    let waid_attr = if waid.is_empty() {
        String::new()
    } else {
        format!(";waid={waid}")
    };
    let escaped_name = escape_vcard_value(&final_name);
    let vcard = format!(
        "BEGIN:VCARD\nVERSION:3.0\nN:;{escaped_name};;;\nFN:{escaped_name}\nitem1.TEL{waid_attr}:{clean_phone}\nitem1.X-ABLabel:Mobile\nEND:VCARD"
    );
    let wa_jid = if waid.len() >= 5 {
        Some(format!("{waid}@s.whatsapp.net"))
    } else {
        None
    };
    let contact = SharedContact {
        display_name: final_name,
        phones: if clean_phone.is_empty() {
            Vec::new()
        } else {
            vec![clean_phone]
        },
        wa_jid,
        vcard: vcard.clone(),
    };
    (vcard, contact)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub id: String,
    pub chat_jid: String,
    pub sender_jid: String,
    pub sender_name: String,
    pub text: String,
    pub timestamp: i64,
    pub from_me: bool,
    pub media: Option<MediaAttachment>,
    pub status: MessageStatus,
    #[serde(default)]
    pub quoted_preview: Option<String>,
    #[serde(default)]
    pub quoted_msg_id: Option<String>,
    #[serde(default)]
    pub reactions: Vec<(String, String)>,
    #[serde(default)]
    pub receipts: Vec<MessageReceipt>,
    #[serde(default)]
    pub edited: bool,
    #[serde(default)]
    pub deleted: bool,
    #[serde(default)]
    pub starred: bool,
    #[serde(default)]
    pub forwarding_score: u32,
    #[serde(default)]
    pub poll: Option<PollData>,
    #[serde(default)]
    pub contacts: Vec<SharedContact>,
}

impl ChatMessage {
    pub fn is_forwarded(&self) -> bool {
        self.forwarding_score > 0
    }

    pub fn is_frequently_forwarded(&self) -> bool {
        self.forwarding_score >= 5
    }

    pub fn is_view_once(&self) -> bool {
        !self.deleted && self.media.as_ref().is_some_and(|m| m.view_once)
    }

    pub fn is_view_once_opened(&self) -> bool {
        let Some(m) = self.media.as_ref().filter(|m| m.view_once) else {
            return false;
        };
        if m.view_once_opened {
            return true;
        }
        if self.from_me {
            self.receipts.iter().any(|r| r.played_at.is_some())
        } else if m.view_once_phone_only {
            false
        } else {
            !m.can_download() && m.local_path.is_none()
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ChatSummary {
    pub jid: String,
    pub name: String,
    pub is_group: bool,
    pub last_message: String,
    pub last_timestamp: i64,
    #[serde(default)]
    pub last_from_me: Option<bool>,
    #[serde(default)]
    pub last_sender_jid: Option<String>,
    #[serde(default)]
    pub last_sender_name: Option<String>,
    pub unread_count: u32,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub pinned_at: i64,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub blocked: bool,
    #[serde(default)]
    pub about: Option<String>,
    #[serde(default)]
    pub group_desc: Option<String>,
    #[serde(default)]
    pub group_created_at: Option<i64>,
    #[serde(default)]
    pub group_locked: bool,
    #[serde(default)]
    pub group_announcement: bool,
    #[serde(default)]
    pub participants: Vec<GroupMember>,
    #[serde(default)]
    pub community_parent_jid: Option<String>,
    #[serde(default)]
    pub community_subgroup_kind: Option<CommunitySubgroupKind>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CommunitySubgroupKind {
    #[default]
    Regular,
    Announcement,
    General,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommunitySubgroupSummary {
    pub jid: String,
    pub subject: String,
    #[serde(default)]
    pub participant_count: Option<u32>,
    #[serde(default)]
    pub kind: CommunitySubgroupKind,
    #[serde(default)]
    pub joined: bool,
    #[serde(default)]
    pub is_hidden: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CommunitySummary {
    pub jid: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub participant_count: Option<u32>,
    #[serde(default)]
    pub subgroups: Vec<CommunitySubgroupSummary>,
    #[serde(default)]
    pub subgroups_loaded: bool,
}

#[derive(Debug, Clone)]
pub enum AvatarFetchOutcome {
    Found(PathBuf),
    NotFound,
    TransientError,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncMessageKey {
    pub id: String,
    pub from_me: bool,
    pub sender_jid: String,
    pub timestamp: i64,
}

#[derive(Debug, Clone)]
pub enum UiCommand {
    SendText {
        chat_jid: String,
        temp_id: String,
        text: String,
        reply_to: Option<ReplyContext>,
        mentioned_jids: Vec<String>,
        forwarding_score: u32,
    },
    SendFile {
        chat_jid: String,
        temp_id: String,
        path: PathBuf,
        caption: String,
        forwarding_score: u32,
        view_once: bool,
    },
    SendSticker {
        chat_jid: String,
        temp_id: String,
        path: PathBuf,
        forwarding_score: u32,
    },
    DownloadMedia {
        chat_jid: String,
        msg_id: String,
        sender_jid: String,
        from_me: bool,
        media: MediaAttachment,
        silent: bool,
    },
    FetchDocumentPreview {
        chat_jid: String,
        msg_id: String,
        sender_jid: String,
        from_me: bool,
        media: MediaAttachment,
    },
    DownloadSticker {
        sticker: SavedSticker,
    },
    SyncFavoriteSticker {
        sticker: SavedSticker,
        is_favorite: bool,
    },
    SendReaction {
        chat_jid: String,
        msg_id: String,
        sender_jid: String,
        from_me: bool,
        emoji: String,
    },
    EditMessage {
        chat_jid: String,
        msg_id: String,
        new_text: String,
    },
    DeleteMessageForMe {
        chat_jid: String,
        msg_id: String,
        sender_jid: String,
        from_me: bool,
        timestamp: i64,
    },
    RevokeMessageForEveryone {
        chat_jid: String,
        msg_id: String,
    },
    SyncPinChat {
        chat_jid: String,
        pinned: bool,
        unpin_jids: Vec<String>,
    },
    SyncMuteChat {
        chat_jid: String,
        muted: bool,
        duration_secs: Option<i64>,
    },
    SyncArchiveChat {
        chat_jid: String,
        archived: bool,
        range: Option<(i64, Vec<SyncMessageKey>)>,
    },
    SyncMarkRead {
        chat_jid: String,
        read_items: Vec<(String, Option<String>)>,
        range: Option<(i64, Vec<SyncMessageKey>)>,
    },
    SyncMarkReadState {
        chat_jid: String,
        read: bool,
        read_items: Vec<(String, Option<String>)>,
        range: Option<(i64, Vec<SyncMessageKey>)>,
    },
    SyncStarMessage {
        chat_jid: String,
        msg_id: String,
        sender_jid: String,
        from_me: bool,
        starred: bool,
    },
    SyncClearChat {
        chat_jid: String,
        range: Option<(i64, Vec<SyncMessageKey>)>,
    },
    SyncDeleteChat {
        chat_jid: String,
        range: Option<(i64, Vec<SyncMessageKey>)>,
    },
    SetContactBlocked {
        chat_jid: String,
        blocked: bool,
    },
    LeaveGroup {
        chat_jid: String,
    },
    FetchChatProfile {
        chat_jid: String,
        is_group: bool,
    },
    JoinGroupInvite {
        code: String,
    },
    ResyncAppState {
        full_snapshot: bool,
        silent: bool,
    },
    FetchChatHistory {
        chat_jid: String,
        oldest_msg_id: String,
        oldest_from_me: bool,
        oldest_timestamp: i64,
        count: i32,
    },
    SyncAllGroups,
    SendChatState {
        chat_jid: String,
        activity: TypingActivity,
    },
    SubscribePresence {
        chat_jid: String,
    },
    SetOwnPresence {
        available: bool,
    },
    MarkMediaPlayed {
        chat_jid: String,
        msg_id: String,
        sender_jid: Option<String>,
    },
    OpenViewOnceMedia {
        chat_jid: String,
        msg_id: String,
        sender_jid: Option<String>,
        media: MediaAttachment,
    },
    CreatePoll {
        chat_jid: String,
        temp_id: String,
        question: String,
        options: Vec<String>,
        allow_multiple: bool,
    },
    VotePoll {
        chat_jid: String,
        poll_msg_id: String,
        creator_jid: String,
        message_secret: Vec<u8>,
        selected_options: Vec<String>,
    },
    SendContacts {
        chat_jid: String,
        temp_id: String,
        contacts: Vec<(String, String)>,
    },
    SendVoiceNote {
        chat_jid: String,
        temp_id: String,
        ogg_bytes: Vec<u8>,
        duration_secs: u32,
        waveform: Vec<u8>,
        reply_to: Option<ReplyContext>,
        view_once: bool,
    },
    FetchGroupInviteLink {
        chat_jid: String,
    },
    UpdateGroupSubject {
        chat_jid: String,
        subject: String,
    },
    UpdateGroupDescription {
        chat_jid: String,
        description: Option<String>,
    },
    UpdateOwnProfileName {
        name: String,
    },
    UpdateOwnAbout {
        about: String,
    },
    UpdateOwnAvatar {
        path: PathBuf,
    },
    RemoveOwnAvatar,
    FetchAvatar {
        jid: String,
        fallback_jid: Option<String>,
        is_group: bool,
        force: bool,
    },
    FetchFullAvatar {
        jid: String,
        fallback_jid: Option<String>,
        is_group: bool,
    },
    RequestPairCode {
        phone_number: String,
    },
    StartCall {
        peer_jid: String,
        is_video: bool,
    },
    AcceptIncomingCall {
        call_id: String,
        with_video: bool,
    },
    RejectIncomingCall {
        call_id: String,
    },
    EndActiveCall,
    SetCallMuted(bool),
    SetCallCameraEnabled(bool),
    PostTextStatus {
        text: String,
        background_argb: u32,
        recipients: Vec<String>,
    },
    PostMediaStatus {
        path: PathBuf,
        caption: Option<String>,
        recipients: Vec<String>,
    },
    RevokeStatus {
        id: String,
        recipients: Vec<String>,
    },
    MarkStatusViewed {
        sender_jid: String,
        status_ids: Vec<String>,
    },
    DownloadStatusMedia {
        status_id: String,
        sender_jid: String,
        from_me: bool,
        media: MediaAttachment,
    },
    SyncCommunities,
    FetchCommunitySubgroups {
        community_jid: String,
    },
    JoinCommunitySubgroup {
        community_jid: String,
        subgroup_jid: String,
    },
    Logout,
    Reconnect,
    Shutdown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CallLogEntry {
    pub call_id: String,
    pub peer_jid: String,
    pub from_me: bool,
    pub is_video: bool,
    pub timestamp: i64,
    pub duration_secs: Option<u32>,
    pub outcome: String,
}

#[derive(Debug, Clone)]
pub struct SyncedContact {
    pub jid: String,
    pub pn_jid: Option<String>,
    pub lid_jid: Option<String>,
    pub name: String,
}

#[derive(Debug, Clone)]
pub enum BackendEvent {
    ConnectionChanged(ConnectionState),
    HistoryBatch {
        chats: Vec<ChatSummary>,
        messages: Vec<ChatMessage>,
        push_names: Vec<(String, String)>,
        contacts: Vec<SyncedContact>,
        lid_mappings: Vec<(String, String)>,
        recent_stickers: Vec<SavedSticker>,
        sync_type: i32,
        progress: Option<u32>,
        session_id: Option<String>,
    },
    HistoryFetchRequested {
        chat_jid: String,
        session_id: Option<String>,
        error: Option<String>,
    },
    ContactSynced {
        jid: String,
        pn_jid: Option<String>,
        lid_jid: Option<String>,
        name: String,
    },
    StickerSynced(SavedSticker),
    StickerRemoved {
        filehash: String,
    },
    StickerDownloaded {
        filehash: String,
        result: Result<PathBuf, String>,
    },
    MessageReceived(ChatMessage),
    MessageReaction {
        chat_jid: String,
        target_msg_id: String,
        sender_jid: String,
        emoji: String,
    },
    MessageEdited {
        chat_jid: String,
        target_msg_id: String,
        new_text: String,
    },
    MessageRevoked {
        chat_jid: String,
        target_msg_id: String,
    },
    MessageDeletedForMe {
        chat_jid: String,
        msg_id: String,
    },
    ReceiptUpdated {
        chat_jid: String,
        msg_ids: Vec<String>,
        status: MessageStatus,
        actor_jid: Option<String>,
        timestamp: i64,
        played: bool,
    },
    ViewOnceOpened {
        chat_jid: String,
        msg_ids: Vec<String>,
    },
    ViewOnceMediaReady {
        chat_jid: String,
        msg_id: String,
        kind: MediaKind,
        temp_path: Option<PathBuf>,
        error: Option<String>,
    },
    PollCreatedMeta {
        chat_jid: String,
        msg_id: String,
        creator_jid: String,
        message_secret: Vec<u8>,
    },
    PollVoteUpdated {
        chat_jid: String,
        poll_msg_id: String,
        voter_jid: String,
        selected_options: Vec<String>,
    },
    TypingChanged {
        chat_jid: String,
        sender_jid: String,
        activity: TypingActivity,
    },
    PinChanged {
        chat_jid: String,
        pinned: bool,
        pinned_at: i64,
    },
    MuteChanged {
        chat_jid: String,
        muted: bool,
    },
    ArchiveChanged {
        chat_jid: String,
        archived: bool,
        range_ts: Option<i64>,
        from_full_sync: bool,
    },
    ReadStateChanged {
        chat_jid: String,
        read: bool,
        range_ts: Option<i64>,
        from_full_sync: bool,
    },
    MessageStarChanged {
        chat_jid: String,
        msg_id: String,
        starred: bool,
    },
    ChatCleared {
        chat_jid: String,
        range_ts: Option<i64>,
        delete_starred: bool,
    },
    ChatDeleted {
        chat_jid: String,
        range_ts: Option<i64>,
    },
    UnarchiveChatsSettingChanged {
        unarchive_chats: bool,
    },
    ContactBlockChanged {
        chat_jid: String,
        blocked: bool,
    },
    PresenceChanged {
        chat_jid: String,
        online: bool,
        last_seen: Option<i64>,
    },
    ChatProfileLoaded {
        chat_jid: String,
        result: Result<ChatProfileUpdate, String>,
    },
    GroupJoined {
        jid: String,
        pending_approval: bool,
    },
    GroupInviteLink {
        chat_jid: String,
        result: Result<String, String>,
    },
    AvatarLoaded {
        jid: String,
        outcome: AvatarFetchOutcome,
    },
    FullAvatarLoaded {
        jid: String,
        path: Option<PathBuf>,
    },
    LidMapping {
        lid: String,
        pn: String,
    },
    OwnLidResolved {
        lid: String,
        pn: String,
    },
    AuthoritativeLidMappings(Vec<(String, String)>),
    OwnAboutUpdated(String),
    AppStateSnapshotStarted,
    AppStateSyncFinished {
        contacts_synced: bool,
        chat_flags_synced: bool,
        note: String,
        retryable_count: usize,
        flags_snapshot_complete: bool,
    },
    OfflineSyncCompleted,
    OfflineSyncInterrupted,
    DirtyStateReceived {
        sync_groups: bool,
        sync_appstate: bool,
    },
    AppStateSyncNeedsRetry,
    ContactRemoved {
        jid: String,
    },
    ContactSyncRequested,
    GroupsMetadataSynced {
        group_subjects: Vec<(String, String)>,
        community_parent_jids: Vec<String>,
    },
    CommunitiesSynced {
        communities: Vec<CommunitySummary>,
        subgroup_links: Vec<(
            String,
            String,
            CommunitySubgroupKind,
            Option<String>,
            Option<u32>,
        )>,
    },
    CommunitySubgroupsLoaded {
        community_jid: String,
        subgroups: Vec<CommunitySubgroupSummary>,
        description: Option<String>,
        participant_count: Option<u32>,
        error: Option<String>,
    },
    CommunityActionResult {
        community_jid: Option<String>,
        subgroup_jid: Option<String>,
        joined_subject: Option<String>,
        notice: String,
        is_error: bool,
    },
    GroupMetadataRefreshNeeded {
        group_jid: String,
    },
    MessageSendResult {
        chat_jid: String,
        temp_id: String,
        real_id: Option<String>,
        error: Option<String>,
    },
    MessageTextSynced {
        chat_jid: String,
        temp_id: String,
        real_id: Option<String>,
        text: String,
    },
    MediaDownloaded {
        chat_jid: String,
        msg_id: String,
        result: Result<PathBuf, String>,
        silent: bool,
    },
    DocumentPreviewReady {
        chat_jid: String,
        msg_id: String,
        result: Result<Arc<Vec<u8>>, String>,
    },
    PushNameUpdated {
        jid: String,
        name: String,
    },
    IncomingCallOffer {
        call_id: String,
        peer_jid: String,
        caller_name: Option<String>,
        is_video: bool,
        is_group: bool,
    },
    CallStarted {
        call_id: String,
        peer_jid: String,
        outgoing: bool,
        is_video: bool,
        is_group: bool,
        has_mic: bool,
        has_speaker: bool,
        has_camera: bool,
        mic_level: Arc<AtomicU32>,
        remote_level: Arc<AtomicU32>,
        local_video: Option<Arc<Mutex<Option<egui::ColorImage>>>>,
        remote_videos: Option<Arc<Mutex<HashMap<String, egui::ColorImage>>>>,
    },
    CallParticipantsUpdated {
        call_id: String,
        participants: Vec<String>,
    },
    CallConnected {
        call_id: String,
    },
    CallEnded {
        call_id: String,
        peer_jid: String,
        reason: String,
        duration_secs: Option<u32>,
    },
    CallLogSynced(CallLogEntry),
    StatusReceived(StatusUpdateItem),
    StatusRevoked {
        status_id: String,
    },
    StatusMediaDownloaded {
        status_id: String,
        result: Result<PathBuf, String>,
    },
    StatusActionError(String),
    SessionReset,
    ToastError(String),
    ToastInfo(String),
}

pub const MENTION_ALL_SENTINEL: &str = "@all";

pub fn is_mention_all_token(token: &str) -> bool {
    let trimmed = token.trim();
    trimmed.eq_ignore_ascii_case("@all")
        || trimmed.eq_ignore_ascii_case("@semua")
        || trimmed.eq_ignore_ascii_case("@everyone")
}

pub fn contains_mention_all_token(text: &str) -> bool {
    let mut prev_char: Option<char> = None;
    for (idx, ch) in text.char_indices() {
        if ch == '@'
            && prev_char.is_none_or(|c| c.is_whitespace() || matches!(c, '(' | '[' | '{' | '*' | '_' | '~'))
        {
            let rest = &text[idx + 1..];
            for kw in ["everyone", "semua", "all"] {
                if rest.len() >= kw.len()
                    && rest.is_char_boundary(kw.len())
                    && rest[..kw.len()].eq_ignore_ascii_case(kw)
                {
                    let after = &rest[kw.len()..];
                    let valid_end = match after.chars().next() {
                        None => true,
                        Some('.') => !after[1..].chars().next().is_some_and(|c| c.is_alphanumeric()),
                        Some(nc) => !nc.is_alphanumeric() && !matches!(nc, '_' | '-'),
                    };
                    if valid_end {
                        return true;
                    }
                }
            }
        }
        prev_char = Some(ch);
    }
    false
}

/// Expands `@all` / `@semua` / `@everyone` tokens into explicit `@<user>` mentions for all group members.
pub fn expand_mention_all_text(text: &str, member_jids: &[String]) -> String {
    let mut tags = Vec::new();
    let mut seen_users = std::collections::HashSet::new();
    for jid in member_jids {
        let user = jid
            .split('@')
            .next()
            .unwrap_or("")
            .split(':')
            .next()
            .unwrap_or("")
            .trim();
        if !user.is_empty() && seen_users.insert(user.to_string()) {
            tags.push(format!("@{user}"));
        }
    }
    if tags.is_empty() {
        return text.to_string();
    }
    let tag_block = tags.join(" ");

    let mut token_ranges: Vec<(usize, usize)> = Vec::new();
    let mut prev_char: Option<char> = None;
    let mut scan_pos = 0usize;
    while scan_pos < text.len() {
        let rest = &text[scan_pos..];
        let ch = rest.chars().next().unwrap_or('\0');
        let mut matched_len = None;
        if ch == '@'
            && prev_char.is_none_or(|c| c.is_whitespace() || matches!(c, '(' | '[' | '{' | '*' | '_' | '~'))
        {
            let after_at = &rest[1..];
            for kw in ["everyone", "semua", "all"] {
                if after_at.len() >= kw.len()
                    && after_at.is_char_boundary(kw.len())
                    && after_at[..kw.len()].eq_ignore_ascii_case(kw)
                {
                    let after_kw = &after_at[kw.len()..];
                    let valid_end = match after_kw.chars().next() {
                        None => true,
                        Some('.') => !after_kw[1..].chars().next().is_some_and(|c| c.is_alphanumeric()),
                        Some(nc) => !nc.is_alphanumeric() && !matches!(nc, '_' | '-'),
                    };
                    if valid_end {
                        matched_len = Some(1 + kw.len());
                        break;
                    }
                }
            }
        }
        if let Some(len) = matched_len {
            let start = scan_pos;
            let end = scan_pos + len;
            token_ranges.push((start, end));
            prev_char = text[start..end].chars().next_back();
            scan_pos = end;
        } else {
            prev_char = Some(ch);
            scan_pos += ch.len_utf8();
        }
    }

    if token_ranges.is_empty() {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return tag_block;
        }
        return format!("{trimmed}\n{tag_block}");
    }

    let mut out = String::with_capacity(text.len() + tag_block.len());
    let mut cursor = 0usize;
    for (idx, (start, end)) in token_ranges.into_iter().enumerate() {
        if idx == 0 {
            out.push_str(&text[cursor..start]);
            out.push_str(&tag_block);
            cursor = end;
        } else {
            let between = &text[cursor..start];
            let prev_space = between.ends_with(' ');
            let next_space = text[end..].starts_with(' ');
            if prev_space && next_space {
                out.push_str(&between[..between.len() - 1]);
            } else {
                out.push_str(between);
            }
            cursor = end;
        }
    }
    out.push_str(&text[cursor..]);
    out
}

/// Returns true only when a message has visible content (text, media, or deleted notice).
pub fn is_renderable_message(text: &str, media: &Option<MediaAttachment>, deleted: bool) -> bool {
    deleted || media.is_some() || !text.trim().is_empty()
}

/// Normalizes a phone number or WhatsApp JID string into a valid JID.
pub fn normalize_jid(input: &str) -> Result<String, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("Please enter a phone number".to_string());
    }
    if let Some((user, server)) = trimmed.split_once('@') {
        if user.trim().is_empty() || server.trim().is_empty() {
            return Err("Invalid contact address".to_string());
        }
        return Ok(format!("{}@{}", user.trim(), server.trim()));
    }

    let mut digits: String = trimmed.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.starts_with('0') && digits.len() >= 8 {
        digits = format!("62{}", &digits[1..]);
    }
    if digits.len() < 6 {
        return Err("Phone number is too short (include country code, e.g. 62812...)".to_string());
    }
    Ok(format!("{digits}@s.whatsapp.net"))
}

/// Strips `@...` and `:device` from a JID for readable fallback display.
pub fn jid_display_fallback(jid: &str) -> String {
    let user = jid.split('@').next().unwrap_or(jid);
    user.split(':').next().unwrap_or(user).to_string()
}

/// Formats phone or LID JIDs into a readable human string when no contact name is saved.
pub fn format_phone_display(jid: &str) -> String {
    let user = jid_display_fallback(jid);
    if jid.ends_with("@lid") {
        let tail: String = user
            .chars()
            .rev()
            .take(6)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        return if tail.is_empty() {
            "WhatsApp User".to_string()
        } else {
            format!("Contact ...{tail}")
        };
    }
    if jid.ends_with("@g.us") {
        return "Group Chat".to_string();
    }
    if jid.ends_with("@newsletter") {
        return "Channel".to_string();
    }
    if jid == "status@broadcast" {
        return "Status".to_string();
    }
    if user.chars().all(|c| c.is_ascii_digit()) && user.len() >= 8 {
        if let Some(rest) = user.strip_prefix("62") {
            let chars: Vec<char> = rest.chars().collect();
            if chars.len() >= 9 {
                let p1: String = chars[..3].iter().collect();
                let split2 = if chars.len() >= 11 { 7 } else { 6 };
                let p2: String = chars[3..split2].iter().collect();
                let p3: String = chars[split2..].iter().collect();
                return format!("+62 {p1}-{p2}-{p3}");
            }
            if chars.len() > 4 {
                let p1: String = chars[..3].iter().collect();
                let p2: String = chars[3..].iter().collect();
                return format!("+62 {p1}-{p2}");
            }
            return format!("+62 {rest}");
        }
        if user.len() >= 10 {
            let split1 = if user.starts_with('1') { 1 } else { 2 };
            let cc: String = user.chars().take(split1).collect();
            let rest: Vec<char> = user.chars().skip(split1).collect();
            if rest.len() >= 7 {
                let a: String = rest[..3].iter().collect();
                let mid = (rest.len() - 3) / 2 + 3;
                let b: String = rest[3..mid].iter().collect();
                let c: String = rest[mid..].iter().collect();
                return format!("+{cc} {a}-{b}-{c}");
            }
        }
        return format!("+{user}");
    }
    user
}

/// Sanitizes a JID or hash into a filesystem-safe filename stem.
pub fn safe_jid_filename(jid: &str) -> String {
    let bare = if let Some((left, server)) = jid.split_once('@') {
        let user = left.split(':').next().unwrap_or(left);
        format!("{user}_{server}")
    } else {
        jid.to_string()
    };
    bare.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Extracts up to two uppercase initials for chat avatars.
pub fn avatar_initials(name: &str) -> String {
    let mut parts = name
        .split_whitespace()
        .filter_map(|w| w.chars().find(|c| c.is_alphanumeric()));
    match (parts.next(), parts.next()) {
        (Some(a), Some(b)) => format!("{}{}", a.to_uppercase(), b.to_uppercase()),
        (Some(a), None) => a.to_uppercase().to_string(),
        _ => "?".to_string(),
    }
}

/// Formats a Unix timestamp (seconds) into a compact local time or date string.
pub fn format_timestamp(ts_secs: i64) -> String {
    if ts_secs <= 0 {
        return String::new();
    }
    let Some(dt): Option<DateTime<Local>> = Local.timestamp_opt(ts_secs, 0).single() else {
        return String::new();
    };
    let now = Local::now();
    if dt.date_naive() == now.date_naive() {
        dt.format("%H:%M").to_string()
    } else if (now.date_naive() - dt.date_naive()).num_days() < 7 {
        dt.format("%a").to_string()
    } else {
        dt.format("%d/%m/%y").to_string()
    }
}

/// Formats a Unix timestamp (seconds) for Call Log rows: `HH:MM` today, `Yesterday`,
/// full weekday (`Saturday`, `Friday`) within 7 days, or `DD/MM/YY` for older calls.
pub fn format_call_timestamp(ts_secs: i64) -> String {
    if ts_secs <= 0 {
        return String::new();
    }
    let Some(dt): Option<DateTime<Local>> = Local.timestamp_opt(ts_secs, 0).single() else {
        return String::new();
    };
    let today = Local::now().date_naive();
    let days = (today - dt.date_naive()).num_days();
    if days == 0 {
        dt.format("%H:%M").to_string()
    } else if days == 1 {
        "Yesterday".to_string()
    } else if (2..7).contains(&days) {
        dt.format("%A").to_string()
    } else {
        dt.format("%d/%m/%y").to_string()
    }
}

/// Formats a Unix timestamp (seconds) into a centered Apple-style timeline header (`Today  17:18`).
pub fn format_timestamp_cluster(ts_secs: i64) -> String {
    if ts_secs <= 0 {
        return String::new();
    }
    let Some(dt): Option<DateTime<Local>> = Local.timestamp_opt(ts_secs, 0).single() else {
        return String::new();
    };
    let day = format_date_separator(ts_secs);
    let time = dt.format("%H:%M").to_string();
    format!("{day}  {time}")
}

/// Formats a Unix timestamp (seconds) into `Today`, `Yesterday`, or `DD MMM YYYY`.
pub fn format_date_separator(ts_secs: i64) -> String {
    if ts_secs <= 0 {
        return "Earlier".to_string();
    }
    let Some(dt): Option<DateTime<Local>> = Local.timestamp_opt(ts_secs, 0).single() else {
        return "Earlier".to_string();
    };
    let today = Local::now().date_naive();
    let msg_date = dt.date_naive();
    let days = (today - msg_date).num_days();
    if days == 0 {
        "Today".to_string()
    } else if days == 1 {
        "Yesterday".to_string()
    } else if days < 7 {
        dt.format("%A").to_string()
    } else {
        dt.format("%d %b %Y").to_string()
    }
}

/// Formats a Unix timestamp (seconds) into `HH:MM` for message bubbles.
pub fn format_message_time(ts_secs: i64) -> String {
    if ts_secs <= 0 {
        return String::new();
    }
    Local
        .timestamp_opt(ts_secs, 0)
        .single()
        .map(|dt| dt.format("%H:%M").to_string())
        .unwrap_or_default()
}

/// Returns current process Working Set RAM in MiB on Windows.
#[cfg(windows)]
pub fn current_process_ram_mb() -> Option<f64> {
    #[repr(C)]
    #[allow(non_snake_case)]
    struct ProcessMemoryCounters {
        cb: u32,
        PageFaultCount: u32,
        PeakWorkingSetSize: usize,
        WorkingSetSize: usize,
        QuotaPeakPagedPoolUsage: usize,
        QuotaPagedPoolUsage: usize,
        QuotaPeakNonPagedPoolUsage: usize,
        QuotaNonPagedPoolUsage: usize,
        PagefileUsage: usize,
        PeakPagefileUsage: usize,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut core::ffi::c_void;
        fn K32GetProcessMemoryInfo(
            process: *mut core::ffi::c_void,
            ppsmem_counters: *mut ProcessMemoryCounters,
            cb: u32,
        ) -> i32;
    }

    let mut counters = std::mem::MaybeUninit::<ProcessMemoryCounters>::zeroed();
    let size = std::mem::size_of::<ProcessMemoryCounters>() as u32;
    let ok = unsafe {
        let ptr = counters.as_mut_ptr();
        (*ptr).cb = size;
        K32GetProcessMemoryInfo(GetCurrentProcess(), ptr, size)
    };
    if ok != 0 {
        let counters = unsafe { counters.assume_init() };
        Some(counters.WorkingSetSize as f64 / (1024.0 * 1024.0))
    } else {
        None
    }
}

#[cfg(not(windows))]
pub fn current_process_ram_mb() -> Option<f64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_jid_variants() {
        assert_eq!(
            normalize_jid("08123456789").unwrap(),
            "628123456789@s.whatsapp.net"
        );
        assert_eq!(
            normalize_jid("+62 812-3456-789").unwrap(),
            "628123456789@s.whatsapp.net"
        );
        assert_eq!(
            normalize_jid("15551234567").unwrap(),
            "15551234567@s.whatsapp.net"
        );
        assert_eq!(
            normalize_jid("120363012345678@g.us").unwrap(),
            "120363012345678@g.us"
        );
        assert!(normalize_jid("123").is_err());
        assert!(normalize_jid("@s.whatsapp.net").is_err());
    }

    #[test]
    fn phone_and_renderable_helpers() {
        assert_eq!(
            format_phone_display("628123456789@s.whatsapp.net"),
            "+62 812-345-6789"
        );
        assert_eq!(
            format_phone_display("628111000001@s.whatsapp.net"),
            "+62 811-100-0001"
        );
        assert_eq!(
            format_phone_display("6281110000022@s.whatsapp.net"),
            "+62 811-1000-0022"
        );
        assert_eq!(
            format_phone_display("100000000000001@lid"),
            "Contact ...000001"
        );
        assert_eq!(
            safe_jid_filename("62812:0@s.whatsapp.net"),
            "62812_s_whatsapp_net"
        );
        assert!(!is_renderable_message("   ", &None, false));
        assert!(is_renderable_message("hi", &None, false));
        assert!(is_renderable_message("", &None, true));
    }

    #[test]
    fn initials_and_ram_work() {
        assert_eq!(avatar_initials("Budi Santoso"), "BS");
        assert_eq!(avatar_initials("Alice"), "A");
        assert_eq!(avatar_initials("  "), "?");
        if cfg!(windows) {
            let ram = current_process_ram_mb().expect("Windows RAM query should succeed");
            assert!(ram > 0.5 && ram < 10_000.0);
        }
    }

    #[test]
    fn direct_path_expiry_parses_hex_query_params() {
        assert_eq!(
            direct_path_expiry("/v/t62.15575-24/abc?ccb=11-4&oh=01_test&oe=6B34CDA1"),
            Some(0x6B34CDA1)
        );
        assert_eq!(
            direct_path_expiry("/v/t62?oe=6AEE060B&foo=bar#frag"),
            Some(0x6AEE060B)
        );
        assert_eq!(direct_path_expiry("/v/t62.15575-24/abc?ccb=11-4"), None);
        assert_eq!(direct_path_expiry("/v/t62?oe=not_hex"), None);
    }

    #[test]
    fn is_direct_path_expired_respects_now_and_missing_oe() {
        let expired = "/v/t62?ccb=11-4&oe=6AEE060B";
        let fresh = "/v/t62?ccb=11-4&oe=6B34CDA1";
        let unknown = "/v/t62?ccb=11-4";
        let now = 0x6B10_0000;
        assert!(is_direct_path_expired(expired, now));
        assert!(!is_direct_path_expired(fresh, now));
        assert!(!is_direct_path_expired(unknown, now));
    }

    #[test]
    fn format_call_timestamp_uses_ios_day_and_time_labels() {
        use chrono::Duration as ChronoDuration;

        let today_noon = Local::now()
            .date_naive()
            .and_hms_opt(12, 34, 0)
            .expect("valid noon time");
        let ts_for_offset = |days: i64| -> (i64, DateTime<Local>) {
            let d = (today_noon - ChronoDuration::days(days))
                .and_local_timezone(Local)
                .earliest()
                .expect("valid local datetime");
            (d.timestamp(), d)
        };

        assert_eq!(format_call_timestamp(0), "");
        let (today_ts, _) = ts_for_offset(0);
        assert_eq!(format_call_timestamp(today_ts), "12:34");

        let (yest_ts, _) = ts_for_offset(1);
        assert_eq!(format_call_timestamp(yest_ts), "Yesterday");

        let (weekday_ts, weekday_dt) = ts_for_offset(3);
        assert_eq!(
            format_call_timestamp(weekday_ts),
            weekday_dt.format("%A").to_string()
        );

        let (old_ts, old_dt) = ts_for_offset(30);
        assert_eq!(
            format_call_timestamp(old_ts),
            old_dt.format("%d/%m/%y").to_string()
        );
    }
}

/// Returns the sibling crisp JPEG preview path (`prev_<stem>.jpg`) for an image file.
pub fn media_preview_path(path: &Path) -> Option<PathBuf> {
    let fname = path.file_name()?.to_str()?;
    if fname.starts_with("thumb_") || fname.starts_with("prev_") {
        return None;
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if ext == "webp" || ext == "gif" {
        return None;
    }
    let stem = path.file_stem()?.to_str()?;
    let parent = path.parent()?;
    Some(parent.join(format!("prev_{stem}.jpg")))
}

/// Decodes image bytes, applies EXIF orientation, and caps longest edge at `max_dim`.
pub fn decode_oriented_resized_image(bytes: &[u8], max_dim: u32) -> Option<image::DynamicImage> {
    use image::ImageDecoder as _;
    let reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut decoder = reader.into_decoder().ok()?;
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = image::DynamicImage::from_decoder(decoder).ok()?;
    img.apply_orientation(orientation);
    if max_dim > 0 && (img.width() > max_dim || img.height() > max_dim) {
        img = img.resize(max_dim, max_dim, image::imageops::FilterType::Triangle);
    }
    Some(img)
}

/// Writes to `path` via a unique sibling temp file, fsync, and atomic replace.
pub fn atomic_write_with<F>(path: &Path, write_fn: F) -> std::io::Result<()>
where
    F: FnOnce(&mut std::fs::File) -> std::io::Result<()>,
{
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(1);
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let fname = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file.tmp");
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".tmp_{}_{}_{}", std::process::id(), seq, fname));

    let write_res: std::io::Result<()> = (|| {
        let mut f = std::fs::File::create(&tmp_path)?;
        write_fn(&mut f)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }

    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
        const MOVEFILE_WRITE_THROUGH: u32 = 0x8;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn MoveFileExW(
                lp_existing_file_name: *const u16,
                lp_new_file_name: *const u16,
                dw_flags: u32,
            ) -> i32;
        }
        let src: Vec<u16> = tmp_path.as_os_str().encode_wide().chain(Some(0)).collect();
        let dst: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut last_err = std::io::Error::other("MoveFileExW failed");
        for attempt in 0..8 {
            let ok = unsafe {
                MoveFileExW(
                    src.as_ptr(),
                    dst.as_ptr(),
                    MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
                )
            };
            if ok != 0 {
                return Ok(());
            }
            let err = std::io::Error::last_os_error();
            let raw = err.raw_os_error().unwrap_or(0);
            last_err = err;
            if matches!(raw, 5 | 32) && attempt < 7 {
                std::thread::sleep(std::time::Duration::from_millis(20));
                continue;
            }
            break;
        }
        let _ = std::fs::remove_file(&tmp_path);
        Err(last_err)
    }

    #[cfg(not(windows))]
    {
        if let Err(err) = std::fs::rename(&tmp_path, path) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(err);
        }
        Ok(())
    }
}

/// Writes `bytes` to `path` via a unique sibling temp file, fsync, and atomic replace.
pub fn atomic_write_bytes(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    atomic_write_with(path, |f| f.write_all(bytes))
}

/// Writes an RGB JPEG preview (`quality = 85`) atomically via temp file + replace.
pub fn write_jpeg_preview_atomic(img: &image::DynamicImage, preview_path: &Path) {
    let mut buf = Vec::with_capacity(48 * 1024);
    let rgb = img.to_rgb8();
    let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, 85);
    if rgb.write_with_encoder(encoder).is_ok() {
        let _ = atomic_write_bytes(preview_path, &buf);
    }
}

#[cfg(test)]
mod vcard_tests {
    use super::*;

    #[test]
    fn vcard_parser_handles_ios_item_groups_folded_lines_and_waid() {
        let ios_vcard = concat!(
            "BEGIN:VCARD\r\n",
            "VERSION:3.0\r\n",
            "N:Santoso;Budi;;;\r\n",
            "FN:Budi\\, Santoso\r\n",
            "item1.TEL;type=CELL;waid=6281234567890:+62 812-3456-\r\n",
            " 7890\r\n",
            "item1.X-ABLabel:Mobile\r\n",
            "END:VCARD"
        );
        let parsed = parse_vcard_contact(None, ios_vcard);
        assert_eq!(parsed.display_name, "Budi, Santoso");
        assert_eq!(parsed.phones, vec!["+62 812-3456-7890"]);
        assert_eq!(
            parsed.wa_jid.as_deref(),
            Some("6281234567890@s.whatsapp.net")
        );
    }

    #[test]
    fn build_whatsapp_vcard_normalizes_local_prefix_and_roundtrips() {
        assert_eq!(
            normalize_phone_digits_for_wa("0812-3456-7890", Some("62899000111@s.whatsapp.net")),
            "6281234567890"
        );
        let (vcard, built) =
            build_whatsapp_vcard("Rina Putri", "081234567890", Some("62899000111@s.whatsapp.net"));
        assert!(vcard.contains("item1.TEL;waid=6281234567890:081234567890"));
        assert_eq!(
            built.wa_jid.as_deref(),
            Some("6281234567890@s.whatsapp.net")
        );
        let reparsed = parse_vcard_contact(Some(&built.display_name), &vcard);
        assert_eq!(reparsed.display_name, "Rina Putri");
        assert_eq!(reparsed.phones, vec!["081234567890"]);
        assert_eq!(
            reparsed.wa_jid.as_deref(),
            Some("6281234567890@s.whatsapp.net")
        );
    }

    #[test]
    fn mention_all_token_detection_handles_boundaries_and_rejects_emails() {
        assert!(is_mention_all_token("@all"));
        assert!(is_mention_all_token("@SEMUA"));
        assert!(is_mention_all_token(" @Everyone "));
        assert!(!is_mention_all_token("@alice"));

        assert!(contains_mention_all_token("@all"));
        assert!(contains_mention_all_token("Halo @semua, kumpul yuk"));
        assert!(contains_mention_all_token("Meeting now (@everyone)!"));
        assert!(contains_mention_all_token("Tolong cek ya @all."));
        assert!(contains_mention_all_token("*@ALL* penting"));

        assert!(!contains_mention_all_token("info@all.com"));
        assert!(!contains_mention_all_token("Check @all.com domain"));
        assert!(!contains_mention_all_token("@allocate memory"));
        assert!(!contains_mention_all_token("@all_members"));
        assert!(!contains_mention_all_token("@semuanya"));
    }

    #[test]
    fn expand_mention_all_text_replaces_tokens_and_preserves_non_tokens() {
        let members = vec![
            "6281110001@s.whatsapp.net".to_string(),
            "6281110002:1@s.whatsapp.net".to_string(),
            "6281110001@s.whatsapp.net".to_string(),
        ];

        assert_eq!(
            expand_mention_all_text("@all", &members),
            "@6281110001 @6281110002"
        );
        assert_eq!(
            expand_mention_all_text("Halo @semua rapat jam 8", &members),
            "Halo @6281110001 @6281110002 rapat jam 8"
        );
        assert_eq!(
            expand_mention_all_text("Cek ya (@everyone)!", &members),
            "Cek ya (@6281110001 @6281110002)!"
        );
        assert_eq!(
            expand_mention_all_text("@all halo @all ya", &members),
            "@6281110001 @6281110002 halo ya"
        );
        assert_eq!(
            expand_mention_all_text("info@all.com @allocate", &members),
            "info@all.com @allocate\n@6281110001 @6281110002"
        );
        assert_eq!(expand_mention_all_text("Halo @all", &[]), "Halo @all");
    }
}

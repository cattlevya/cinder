use crate::model::{
    CallLogEntry, ChatMessage, ChatProfileUpdate, ChatSummary, CommunitySubgroupKind,
    CommunitySubgroupSummary, CommunitySummary, MediaKind, MessageReceipt, MessageStatus,
    SavedSticker, StatusUpdateItem, StickerMessageOrigin, SyncMessageKey, direct_path_expiry,
    format_phone_display, is_renderable_message, jid_display_fallback, safe_jid_filename,
};
use crate::prefs::AppPrefs;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

pub const MAX_PINNED_CHATS: usize = 3;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

mod serde_arc_messages {
    use crate::model::ChatMessage;
    use serde::ser::SerializeMap;
    use serde::{Deserialize, Deserializer, Serializer};
    use std::collections::HashMap;
    use std::sync::Arc;

    pub fn serialize<S>(
        map: &HashMap<String, Arc<Vec<ChatMessage>>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut ser_map = serializer.serialize_map(Some(map.len()))?;
        for (k, v) in map {
            ser_map.serialize_entry(k, v.as_ref())?;
        }
        ser_map.end()
    }

    pub fn deserialize<'de, D>(
        deserializer: D,
    ) -> Result<HashMap<String, Arc<Vec<ChatMessage>>>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = HashMap::<String, Vec<ChatMessage>>::deserialize(deserializer)?;
        Ok(raw.into_iter().map(|(k, v)| (k, Arc::new(v))).collect())
    }
}

const MAX_MESSAGES_PER_CHAT: usize = 5000;
const MAX_STICKERS: usize = 400;
const CURRENT_CACHE_VERSION: u8 = 5;

fn default_true() -> bool {
    true
}

/// Zero-allocation case-insensitive substring check when `needle_lower` is ASCII.
pub(crate) fn contains_case_insensitive(haystack: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if needle_lower.is_ascii() {
        let hb = haystack.as_bytes();
        let nb = needle_lower.as_bytes();
        if nb.len() > hb.len() {
            return false;
        }
        let first = nb[0];
        let tail = &nb[1..];
        let end = hb.len() - nb.len();
        for i in 0..=end {
            if hb[i].to_ascii_lowercase() == first {
                let mut matched = true;
                for (k, &tb) in tail.iter().enumerate() {
                    if hb[i + 1 + k].to_ascii_lowercase() != tb {
                        matched = false;
                        break;
                    }
                }
                if matched {
                    return true;
                }
            }
        }
        false
    } else {
        haystack.to_lowercase().contains(needle_lower)
    }
}

pub(crate) fn has_numeric_wa_mention(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'@' && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric()) {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if (10..=18).contains(&(j - (i + 1))) {
                return true;
            }
        }
        i += 1;
    }
    false
}

struct MentionLookup<'a> {
    cache: &'a UiCache,
    lid_to_pn: HashMap<std::borrow::Cow<'a, str>, std::borrow::Cow<'a, str>>,
    pn_to_lid: HashMap<std::borrow::Cow<'a, str>, std::borrow::Cow<'a, str>>,
}

impl<'a> MentionLookup<'a> {
    fn build(cache: &'a UiCache) -> Self {
        let mut lid_to_pn = HashMap::new();
        let mut pn_to_lid = HashMap::new();
        for (l, p) in &cache.lid_to_pn {
            let ls = strip_device_suffix_cow(l);
            let ps = strip_device_suffix_cow(p);
            lid_to_pn.insert(ls.clone(), ps.clone());
            pn_to_lid.entry(ps).or_insert(ls);
        }
        for chat in cache.chats.values() {
            for m in &chat.participants {
                if let Some(ref p) = m.phone_jid {
                    let ls = strip_device_suffix_cow(&m.jid);
                    let ps = strip_device_suffix_cow(p);
                    if ps.ends_with("@s.whatsapp.net") {
                        lid_to_pn.entry(ls.clone()).or_insert_with(|| ps.clone());
                        if ls.ends_with("@lid") {
                            pn_to_lid.entry(ps).or_insert(ls);
                        }
                    }
                }
            }
        }
        Self {
            cache,
            lid_to_pn,
            pn_to_lid,
        }
    }

    fn resolve_text(&self, text: &str) -> String {
        if !has_numeric_wa_mention(text) {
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
                    if let Some((name, _)) = self.resolve_target(digits) {
                        out.push('@');
                        out.push_str(&name);
                        prev_char = name.chars().last().or(Some('@'));
                        i = j;
                        continue;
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

    fn resolve_target(&self, digits: &str) -> Option<(String, String)> {
        let lid_cand = format!("{digits}@lid");
        let pn_cand = format!("{digits}@s.whatsapp.net");
        if self.cache.is_own_chat(&lid_cand) || self.cache.is_own_chat(&pn_cand) {
            let own_pn = strip_device_suffix(&self.cache.own_jid);
            let own_lid = strip_device_suffix(&self.cache.own_lid);
            let own_push = self
                .cache
                .push_names
                .get(&own_pn)
                .or_else(|| self.cache.push_names.get(&own_lid))
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| "You".to_string());
            let own_target = if !own_pn.is_empty() { own_pn } else { own_lid };
            if !own_target.is_empty() {
                return Some((own_push, own_target));
            }
        }
        let mapped_pn = self.lid_to_pn.get(lid_cand.as_str()).map(|s| s.as_ref());
        let mapped_lid = self.pn_to_lid.get(pn_cand.as_str()).map(|s| s.as_ref());
        let target_jid = if let Some(pn) = mapped_pn {
            pn.to_string()
        } else if self.cache.chats.contains_key(&pn_cand)
            || self.cache.contacts.contains_key(&pn_cand)
            || self.cache.push_names.contains_key(&pn_cand)
            || (digits.len() <= 13 && !digits.starts_with('0'))
        {
            pn_cand.clone()
        } else if self.cache.chats.contains_key(&lid_cand)
            || self.cache.contacts.contains_key(&lid_cand)
            || self.cache.push_names.contains_key(&lid_cand)
        {
            self.cache.canonical_chat_jid(&lid_cand)
        } else {
            return None;
        };

        let mut display = None;
        for jid_ref in std::iter::once(lid_cand.as_str())
            .chain(std::iter::once(pn_cand.as_str()))
            .chain(std::iter::once(target_jid.as_str()))
            .chain(mapped_lid)
        {
            let cand = self.cache.display_name(jid_ref);
            if !cand.starts_with("Contact ...") && !cand.starts_with('+') {
                display = Some(cand);
                break;
            }
        }
        let name = display
            .or_else(|| {
                self.cache
                    .formatted_phone_number(&target_jid)
                    .or_else(|| mapped_pn.and_then(|pn| self.cache.formatted_phone_number(pn)))
            })
            .unwrap_or_else(|| digits.to_string());
        Some((name, target_jid))
    }
}

fn strip_device_suffix_cow(jid: &str) -> std::borrow::Cow<'_, str> {
    if let Some((user, server)) = jid.split_once('@')
        && let Some((base_user, _)) = user.split_once(':')
    {
        std::borrow::Cow::Owned(format!("{base_user}@{server}"))
    } else {
        std::borrow::Cow::Borrowed(jid)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SidebarFilter {
    #[default]
    All,
    Unread,
    Groups,
    Communities,
    Status,
    Calls,
    Archived,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingArchiveSync {
    pub archived: bool,
    pub range_ts: Option<i64>,
    pub from_full_sync: bool,
}

#[derive(Debug, Clone, Default)]
pub struct SnapshotReconcileTracker {
    pub pins: HashSet<String>,
    pub mutes: HashSet<String>,
    pub archives: HashSet<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiCache {
    pub chats: BTreeMap<String, ChatSummary>,
    #[serde(default, with = "serde_arc_messages")]
    pub messages: HashMap<String, Arc<Vec<ChatMessage>>>,
    pub push_names: HashMap<String, String>,
    #[serde(default)]
    pub contacts: HashMap<String, String>,
    #[serde(default)]
    pub stickers: Vec<SavedSticker>,
    #[serde(default)]
    pub call_logs: Vec<CallLogEntry>,
    #[serde(default)]
    pub statuses: Vec<StatusUpdateItem>,
    #[serde(default)]
    pub communities: HashMap<String, CommunitySummary>,
    #[serde(default)]
    pub lid_to_pn: HashMap<String, String>,
    #[serde(default)]
    pub appstate_pins: HashMap<String, bool>,
    #[serde(default)]
    pub appstate_pin_timestamps: HashMap<String, i64>,
    #[serde(default)]
    pub appstate_mutes: HashMap<String, bool>,
    #[serde(default)]
    pub appstate_archives: HashMap<String, bool>,
    #[serde(default)]
    pub pending_archives: HashMap<String, PendingArchiveSync>,
    #[serde(default)]
    pub appstate_read_watermarks: HashMap<String, i64>,
    #[serde(default)]
    pub own_jid: String,
    #[serde(default)]
    pub own_lid: String,
    #[serde(default)]
    pub own_about: String,
    #[serde(default)]
    pub phonebook_synced: bool,
    #[serde(default)]
    pub contact_abouts: HashMap<String, String>,
    #[serde(default)]
    pub chat_flags_synced: bool,
    #[serde(default)]
    pub initial_login_sync_done: bool,
    #[serde(default = "default_true")]
    pub keep_chats_archived: bool,
    pub dark_mode: bool,
    pub muted: bool,
    #[serde(default)]
    pub prefs: AppPrefs,
    #[serde(default)]
    pub cache_version: u8,
    #[serde(skip)]
    pub pending_receipts: Vec<PendingReceipt>,
    #[serde(skip)]
    pub pending_read_states: HashMap<String, (bool, Option<i64>, bool)>,
    #[serde(skip)]
    pub pending_deleted_for_me: HashMap<String, HashSet<String>>,
    #[serde(skip)]
    pub pending_revoked_ids: HashMap<String, HashSet<String>>,
    #[serde(skip)]
    pub snapshot_reconcile: Option<SnapshotReconcileTracker>,
    #[serde(skip)]
    pub revision: u64,
}

#[derive(Debug, Clone)]
pub struct PendingReceipt {
    pub chat_jid: String,
    pub msg_id: String,
    pub status: MessageStatus,
    pub actor_jid: Option<String>,
    pub timestamp: i64,
    pub played: bool,
}

impl Default for UiCache {
    fn default() -> Self {
        Self {
            chats: BTreeMap::new(),
            messages: HashMap::new(),
            push_names: HashMap::new(),
            contacts: HashMap::new(),
            stickers: Vec::new(),
            call_logs: Vec::new(),
            statuses: Vec::new(),
            communities: HashMap::new(),
            lid_to_pn: HashMap::new(),
            appstate_pins: HashMap::new(),
            appstate_pin_timestamps: HashMap::new(),
            appstate_mutes: HashMap::new(),
            appstate_archives: HashMap::new(),
            pending_archives: HashMap::new(),
            appstate_read_watermarks: HashMap::new(),
            own_jid: String::new(),
            own_lid: String::new(),
            own_about: String::new(),
            contact_abouts: HashMap::new(),
            phonebook_synced: false,
            chat_flags_synced: false,
            initial_login_sync_done: false,
            keep_chats_archived: true,
            dark_mode: false,
            muted: false,
            prefs: AppPrefs::default(),
            cache_version: CURRENT_CACHE_VERSION,
            pending_receipts: Vec::new(),
            pending_read_states: HashMap::new(),
            pending_deleted_for_me: HashMap::new(),
            pending_revoked_ids: HashMap::new(),
            snapshot_reconcile: None,
            revision: 0,
        }
    }
}

fn is_meaningful_name(candidate: &str, jid: &str) -> bool {
    let trimmed = candidate.trim();
    if trimmed.is_empty() || trimmed == jid_display_fallback(jid) {
        return false;
    }
    if trimmed.eq_ignore_ascii_case("group chat")
        || trimmed.eq_ignore_ascii_case("whatsapp user")
        || trimmed.eq_ignore_ascii_case("channel")
        || trimmed.eq_ignore_ascii_case("status")
        || trimmed.starts_with("Contact ...")
    {
        return false;
    }
    if trimmed.contains('\u{2219}') || trimmed.contains('\u{2022}') || trimmed.contains('*') {
        return false;
    }
    !trimmed
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | ' ' | '(' | ')'))
}

pub fn strip_device_suffix(jid: &str) -> String {
    if let Some((user, server)) = jid.split_once('@') {
        let base_user = user.split(':').next().unwrap_or(user);
        format!("{base_user}@{server}")
    } else {
        jid.to_string()
    }
}

/// Returns true when `jid` is an ephemeral WhatsApp call-room identifier (e.g. `009B42B7...@call`
/// or a bare 16+ char hex call token) rather than a real user or group chat JID.
pub fn is_ephemeral_call_room_jid(jid: &str) -> bool {
    let trimmed = jid.trim();
    if trimmed.is_empty() {
        return true;
    }
    if trimmed.ends_with("@call") {
        return true;
    }
    if trimmed.ends_with("@g.us")
        || trimmed.ends_with("@s.whatsapp.net")
        || trimmed.ends_with("@lid")
        || trimmed.ends_with("@newsletter")
    {
        return false;
    }
    let user = trimmed.split('@').next().unwrap_or("");
    user.len() >= 16
        && user.chars().all(|c| c.is_ascii_hexdigit())
        && user.chars().any(|c| c.is_ascii_alphabetic())
}

impl UiCache {
    pub fn load_or_default(path: &Path) -> Self {
        let mut cache: Self = match fs::read_to_string(path) {
            Ok(raw) => match serde_json::from_str(&raw) {
                Ok(parsed) => parsed,
                Err(e) => {
                    tracing::error!(
                        path = %path.display(),
                        error = %e,
                        "Corrupt UI cache JSON; backing up before falling back to defaults"
                    );
                    let backup = path.with_extension("json.corrupt");
                    let _ = fs::copy(path, &backup);
                    Self::default()
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(e) => {
                tracing::warn!(
                    path = %path.display(),
                    error = %e,
                    "Failed to read UI cache; using defaults"
                );
                Self::default()
            }
        };
        cache.sanitize_and_migrate();
        cache
    }

    /// Removes unrenderable legacy protocol messages, repairs `[Message]` snippets,
    /// cleans raw numeric/masked names, harvests cached stickers, and migrates cache version.
    pub fn sanitize_and_migrate(&mut self) {
        self.chats
            .retain(|k, _| k != "status@broadcast" && !k.ends_with("@newsletter"));
        self.messages
            .retain(|k, _| k != "status@broadcast" && !k.ends_with("@newsletter"));
        for flag_map in [
            &mut self.appstate_pins,
            &mut self.appstate_mutes,
            &mut self.appstate_archives,
        ] {
            flag_map.retain(|k, _| k != "status@broadcast" && !k.ends_with("@newsletter"));
        }
        self.appstate_pin_timestamps
            .retain(|k, _| k != "status@broadcast" && !k.ends_with("@newsletter"));
        self.pending_archives
            .retain(|k, _| k != "status@broadcast" && !k.ends_with("@newsletter"));
        self.appstate_read_watermarks
            .retain(|k, _| k != "status@broadcast" && !k.ends_with("@newsletter"));
        self.push_names.retain(|k, v| is_meaningful_name(v, k));
        self.contacts.retain(|k, v| is_meaningful_name(v, k));

        if !self.own_jid.is_empty() {
            self.own_jid = strip_device_suffix(&self.own_jid);
        }
        if !self.own_lid.is_empty() {
            self.own_lid = strip_device_suffix(&self.own_lid);
        }

        // Purge poisoned LID -> PN entries (e.g. foreign LIDs mapped to own_jid or many-to-one collisions)
        let own_pn = self.own_jid.clone();
        let own_lid = self.own_lid.clone();
        if !own_pn.is_empty() && !own_lid.is_empty() {
            self.lid_to_pn.retain(|lid, pn| {
                !((pn == &own_pn && lid != &own_lid) || (lid == &own_lid && pn != &own_pn))
            });
        }
        let mut pn_counts: HashMap<String, usize> = HashMap::new();
        for pn in self.lid_to_pn.values() {
            *pn_counts.entry(pn.clone()).or_insert(0) += 1;
        }
        self.lid_to_pn
            .retain(|_, pn| pn_counts.get(pn).copied().unwrap_or(0) <= 1);
        if !own_pn.is_empty() && !own_lid.is_empty() {
            self.lid_to_pn.insert(own_lid.clone(), own_pn.clone());
        }

        // Repair own contact/chat name & stale v1 cross-polluted LID entries
        if self.cache_version < 2 {
            let pn_contact_names: HashSet<String> = self
                .contacts
                .iter()
                .filter(|(k, _)| k.ends_with("@s.whatsapp.net") && *k != &own_pn)
                .map(|(_, v)| v.clone())
                .collect();
            self.contacts
                .retain(|k, v| !(k.ends_with("@lid") && pn_contact_names.contains(v)));
            if !own_pn.is_empty() {
                self.contacts.remove(&own_pn);
                self.push_names.remove(&own_pn);
                if !own_lid.is_empty() {
                    self.contacts.remove(&own_lid);
                    self.push_names.remove(&own_lid);
                }
                if let Some(chat) = self.chats.get_mut(&own_pn) {
                    chat.name.clear();
                }
                if !own_lid.is_empty()
                    && let Some(own_msgs_arc) = self.messages.get_mut(&own_pn)
                {
                    let own_msgs = Arc::make_mut(own_msgs_arc);
                    own_msgs.retain(|m| m.sender_jid != own_lid);
                    if own_msgs.is_empty() {
                        self.chats.remove(&own_pn);
                        self.messages.remove(&own_pn);
                    } else if let Some(last) = own_msgs.last()
                        && let Some(chat) = self.chats.get_mut(&own_pn)
                    {
                        chat.last_timestamp = last.timestamp;
                        chat.last_message = message_snippet(last);
                        set_chat_last_sender(chat, last);
                    }
                }
            }
        } else if !own_pn.is_empty() {
            if let Some(own_cname) = self.contacts.get(&own_pn).cloned() {
                let collides = self
                    .contacts
                    .iter()
                    .any(|(k, v)| k != &own_pn && v == &own_cname);
                if collides {
                    self.contacts.remove(&own_pn);
                }
            }
            if let Some(own_chat_name) = self.chats.get(&own_pn).map(|c| c.name.clone()) {
                let collides = !own_chat_name.is_empty()
                    && (self
                        .contacts
                        .iter()
                        .any(|(k, v)| k != &own_pn && v == &own_chat_name)
                        || !is_meaningful_name(&own_chat_name, &own_pn));
                if collides && let Some(c) = self.chats.get_mut(&own_pn) {
                    c.name.clear();
                }
            }
        }

        let pairs: Vec<(String, String)> = self
            .lid_to_pn
            .iter()
            .map(|(l, p)| (l.clone(), p.clone()))
            .collect();
        for (lid, pn) in pairs {
            let _ = self.merge_lid_pn_chats(&lid, &pn);
        }

        let mut path_exists_cache: HashMap<PathBuf, bool> = HashMap::new();
        let prev_stickers = std::mem::take(&mut self.stickers);
        for mut s in prev_stickers.into_iter().rev() {
            if let Some(ref p) = s.local_path {
                let exists = *path_exists_cache
                    .entry(p.clone())
                    .or_insert_with(|| p.exists());
                if !exists {
                    s.local_path = None;
                }
            }
            self.upsert_sticker_inner(s, true);
        }

        let mut harvested_stickers: Vec<(i64, SavedSticker)> = Vec::new();
        let clean_lid_map = self.lid_to_pn.clone();
        let was_legacy_v3 = self.cache_version < 3;
        for list_arc in self.messages.values_mut() {
            let list = Arc::make_mut(list_arc);
            list.retain(|m| is_renderable_message(&m.text, &m.media, m.deleted) || m.poll.is_some());
            list.sort_by(|a, b| a.timestamp.cmp(&b.timestamp).then_with(|| a.id.cmp(&b.id)));
            for m in list.iter_mut() {
                let trimmed = m.text.trim();
                if trimmed == "[View Once]" {
                    m.text.clear();
                    if let Some(att) = m.media.as_mut() {
                        att.view_once = true;
                    }
                } else if let Some(rest) = trimmed.strip_prefix("[View Once] ") {
                    m.text = rest.to_string();
                    if let Some(att) = m.media.as_mut() {
                        att.view_once = true;
                    }
                }
                if !m.receipts.is_empty() {
                    let existing = std::mem::take(&mut m.receipts);
                    merge_receipt_list(&mut m.receipts, &existing, &clean_lid_map);
                    m.receipts.retain(|r| {
                        let c = canonical_with_map(&clean_lid_map, &r.user_jid);
                        !c.is_empty()
                            && !c.ends_with("@g.us")
                            && (own_pn.is_empty() || c != own_pn)
                            && (own_lid.is_empty() || c != own_lid)
                    });
                }
                let played_any = m.receipts.iter().any(|r| r.played_at.is_some());
                let is_from_me = m.from_me;
                if let Some(att) = m.media.as_mut()
                    && att.view_once
                {
                    att.thumbnail_path = None;
                    att.view_once_opened = att.view_once_opened
                        || if is_from_me {
                            played_any
                        } else if att.view_once_phone_only {
                            false
                        } else {
                            !att.can_download() && att.local_path.is_none()
                        };
                    if att.view_once_opened {
                        att.direct_path = None;
                        att.media_key = None;
                        att.file_sha256 = None;
                        att.file_enc_sha256 = None;
                        att.local_path = None;
                    }
                }
                if let Some(s) = saved_sticker_from_message(m, false) {
                    harvested_stickers.push((m.timestamp, s));
                }
            }
        }
        harvested_stickers.sort_by_key(|(ts, _)| *ts);
        for (_, mut s) in harvested_stickers {
            if let Some(ref p) = s.local_path {
                let exists = *path_exists_cache
                    .entry(p.clone())
                    .or_insert_with(|| p.exists());
                if !exists {
                    s.local_path = None;
                }
            }
            self.upsert_sticker_inner(s, true);
        }

        // Prune legacy empty ghost groups created by older SyncAllGroups runs.
        let ghost_groups: Vec<String> = self
            .chats
            .iter()
            .filter(|(jid, chat)| {
                chat.is_group
                    && chat.last_timestamp == 0
                    && chat.last_message.trim().is_empty()
                    && chat.unread_count == 0
                    && !chat.pinned
                    && self.messages.get(*jid).is_none_or(|v| v.is_empty())
            })
            .map(|(jid, _)| jid.clone())
            .collect();
        for g in ghost_groups {
            self.chats.remove(&g);
            self.messages.remove(&g);
        }

        let jids: Vec<String> = self.chats.keys().cloned().collect();
        for jid in jids {
            let latest_msg = self.messages.get(&jid).and_then(|list| list.last()).cloned();

            if let Some(chat) = self.chats.get_mut(&jid) {
                if !is_meaningful_name(&chat.name, &jid) {
                    chat.name.clear();
                }
                let stale_placeholder = chat.last_message.trim() == "[Message]"
                    || chat.last_message.trim().is_empty()
                    || chat.last_message.trim_start().starts_with("[View Once]");
                if let Some(ref m) = latest_msg {
                    if m.timestamp >= chat.last_timestamp || stale_placeholder {
                        chat.last_timestamp = chat.last_timestamp.max(m.timestamp);
                        chat.last_message = message_snippet(m);
                        set_chat_last_sender(chat, m);
                    }
                } else if stale_placeholder {
                    chat.last_message.clear();
                }
            }
            if jid.ends_with("@g.us") {
                self.recompute_group_receipts_and_status(&jid, was_legacy_v3);
            }
        }

        if self.cache_version < 1 {
            self.dark_mode = false;
        }
        if self.cache_version < 4 {
            self.phonebook_synced = false;
            if !self.chats.is_empty() {
                self.initial_login_sync_done = true;
            }
            let seeds: Vec<(String, String)> = self
                .chats
                .iter()
                .filter(|(jid, chat)| {
                    !chat.is_group
                        && jid.ends_with("@s.whatsapp.net")
                        && !self.is_own_chat(jid)
                        && !self.contacts.contains_key(*jid)
                        && is_meaningful_name(&chat.name, jid)
                        && self.push_names.get(*jid).map(|p| p.trim()) != Some(chat.name.trim())
                })
                .map(|(jid, chat)| (jid.clone(), chat.name.trim().to_string()))
                .collect();
            for (jid, name) in seeds {
                self.contacts.insert(jid, name);
            }
        }
        if self.cache_version < 5 {
            self.keep_chats_archived = true;
        }
        if self.cache_version < CURRENT_CACHE_VERSION {
            self.cache_version = CURRENT_CACHE_VERSION;
        }
        for idx in 0..self.call_logs.len() {
            let canon = self.canonical_chat_jid(&self.call_logs[idx].peer_jid);
            self.call_logs[idx].peer_jid = canon;
        }
        let status_cutoff = chrono::Utc::now().timestamp() - 86_400;
        self.statuses.retain(|s| s.timestamp >= status_cutoff);
        self.enforce_pinned_limit(None);
        self.prefs = std::mem::take(&mut self.prefs).sanitized();
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn total_unread_count(&self) -> u32 {
        self.chats
            .values()
            .filter(|c| !c.archived)
            .map(|c| c.unread_count)
            .sum()
    }

    fn expand_jid_aliases(&self, mut jids: HashSet<String>) -> HashSet<String> {
        let bare_list: Vec<String> = jids.iter().map(|j| strip_device_suffix(j)).collect();
        for b in bare_list {
            jids.insert(b);
        }
        for (lid, pn) in &self.lid_to_pn {
            let lb = strip_device_suffix(lid);
            let pb = strip_device_suffix(pn);
            if jids.contains(&lb) || jids.contains(&pb) || jids.contains(lid) || jids.contains(pn) {
                jids.insert(lb);
                jids.insert(pb);
            }
        }
        jids
    }

    pub fn muted_chat_jids(&self) -> HashSet<String> {
        let jids: HashSet<String> = self
            .chats
            .values()
            .filter(|c| c.muted)
            .map(|c| c.jid.clone())
            .collect();
        self.expand_jid_aliases(jids)
    }

    pub fn archived_chat_jids(&self) -> HashSet<String> {
        let mut jids: HashSet<String> = self
            .chats
            .values()
            .filter(|c| c.archived)
            .map(|c| c.jid.clone())
            .collect();
        for (jid, &arch) in &self.appstate_archives {
            if arch && !self.chats.contains_key(jid) {
                jids.insert(jid.clone());
            }
        }
        self.expand_jid_aliases(jids)
    }

    /// Builds lookup maps for background desktop notifications (`chat_names`, `mention_names`).
    pub fn notify_name_maps(&self) -> (HashMap<String, String>, HashMap<String, String>) {
        let is_usable = |name: &str| -> bool {
            !name.is_empty()
                && !name.starts_with("Contact ...")
                && name != "WhatsApp User"
                && name != "Group Chat"
                && name != "Channel"
                && name != "Status"
        };
        let lookup = MentionLookup::build(self);
        let mut chat_names: HashMap<String, String> = HashMap::new();

        for jid in self
            .chats
            .keys()
            .chain(self.contacts.keys())
            .chain(self.push_names.keys())
        {
            let bare = strip_device_suffix(jid);
            if bare.is_empty() || chat_names.contains_key(&bare) {
                continue;
            }
            let name = self.display_name(&bare);
            if is_usable(&name) {
                chat_names.insert(bare, name);
            }
        }

        for (lid, pn) in &self.lid_to_pn {
            let lb = strip_device_suffix(lid);
            let pb = strip_device_suffix(pn);
            let pn_name = self.display_name(&pb);
            let lid_name = self.display_name(&lb);
            let best = if is_usable(&pn_name) && !pn_name.starts_with('+') {
                Some(pn_name)
            } else if is_usable(&lid_name) && !lid_name.starts_with('+') {
                Some(lid_name)
            } else if is_usable(&pn_name) {
                Some(pn_name)
            } else if is_usable(&lid_name) {
                Some(lid_name)
            } else {
                None
            };
            if let Some(name) = best {
                chat_names.entry(lb).or_insert_with(|| name.clone());
                chat_names.entry(pb).or_insert(name);
            }
        }

        let mut digit_candidates: HashSet<String> = HashSet::new();
        let mut push_digits = |jid: &str| {
            let user = jid.split('@').next().unwrap_or(jid);
            let base = user.split(':').next().unwrap_or(user);
            if (10..=18).contains(&base.len()) && base.bytes().all(|b| b.is_ascii_digit()) {
                digit_candidates.insert(base.to_string());
            }
        };
        push_digits(&self.own_jid);
        push_digits(&self.own_lid);
        for jid in self.contacts.keys().chain(self.push_names.keys()) {
            push_digits(jid);
        }
        for jid in self.chats.keys() {
            if !jid.ends_with("@g.us") && !jid.ends_with("@newsletter") {
                push_digits(jid);
            }
        }
        for (l, p) in &self.lid_to_pn {
            push_digits(l);
            push_digits(p);
        }
        for chat in self.chats.values() {
            for m in &chat.participants {
                push_digits(&m.jid);
                if let Some(ref p) = m.phone_jid {
                    push_digits(p);
                    let lb = strip_device_suffix(&m.jid);
                    let pb = strip_device_suffix(p);
                    let pn_name = self.display_name(&pb);
                    let lid_name = self.display_name(&lb);
                    let best = if is_usable(&pn_name) && !pn_name.starts_with('+') {
                        Some(pn_name)
                    } else if is_usable(&lid_name) && !lid_name.starts_with('+') {
                        Some(lid_name)
                    } else if is_usable(&pn_name) {
                        Some(pn_name)
                    } else {
                        None
                    };
                    if let Some(name) = best {
                        chat_names.entry(lb).or_insert_with(|| name.clone());
                        chat_names.entry(pb).or_insert(name);
                    }
                }
            }
        }

        let mut mention_names: HashMap<String, String> = HashMap::new();
        for digits in digit_candidates {
            if let Some((name, _)) = lookup.resolve_target(&digits)
                && !name.is_empty()
                && name != digits
                && !name.starts_with("Contact ...")
            {
                mention_names.insert(digits, name);
            }
        }
        (chat_names, mention_names)
    }

    /// Saves cache atomically using a buffered streaming writer + temp file + atomic replace.
    pub fn save_atomic(&self, path: &Path) -> Result<()> {
        use std::io::{BufWriter, Write};
        crate::model::atomic_write_with(path, |f| {
            let mut writer = BufWriter::with_capacity(256 * 1024, f);
            serde_json::to_writer(&mut writer, self).map_err(std::io::Error::other)?;
            writer.flush()?;
            Ok(())
        })?;
        Ok(())
    }

    pub fn canonical_user_jid(&self, jid: &str) -> String {
        canonical_with_map(&self.lid_to_pn, jid)
    }

    pub fn is_own_chat(&self, jid: &str) -> bool {
        let bare = strip_device_suffix(jid);
        let canon = self.canonical_user_jid(jid);
        let own_pn = strip_device_suffix(&self.own_jid);
        let own_lid = strip_device_suffix(&self.own_lid);
        (!own_pn.is_empty() && (bare == own_pn || canon == own_pn))
            || (!own_lid.is_empty() && (bare == own_lid || canon == own_lid))
    }

    pub fn upsert_lid_mapping(&mut self, lid: &str, pn: &str) -> Option<(String, String)> {
        let lid_clean = strip_device_suffix(lid);
        let pn_clean = strip_device_suffix(pn);
        if lid_clean.is_empty() || pn_clean.is_empty() {
            return None;
        }
        let own_pn = strip_device_suffix(&self.own_jid);
        let own_lid = strip_device_suffix(&self.own_lid);
        if !own_pn.is_empty() && !own_lid.is_empty() {
            if pn_clean == own_pn && lid_clean != own_lid {
                return None;
            }
            if lid_clean == own_lid && pn_clean != own_pn {
                return None;
            }
        }

        // Enforce 1-to-1 reverse uniqueness (never let multiple LIDs alias one PN)
        self.lid_to_pn
            .retain(|k, v| !(v == &pn_clean && k != &lid_clean && k != &own_lid));
        self.lid_to_pn.insert(lid_clean.clone(), pn_clean.clone());

        if !self.is_own_chat(&pn_clean)
            && let Some(cname) = self.contacts.remove(&lid_clean)
            && !self.contacts.contains_key(&pn_clean)
        {
            if let Some(pn_chat) = self.chats.get_mut(&pn_clean)
                && !pn_chat.is_group
                && !is_meaningful_name(&pn_chat.name, &pn_clean)
            {
                pn_chat.name = cname.clone();
            }
            self.contacts.insert(pn_clean.clone(), cname);
        }

        self.merge_lid_pn_chats(&lid_clean, &pn_clean)
    }

    pub fn apply_authoritative_lid_mappings(
        &mut self,
        pairs: Vec<(String, String)>,
    ) -> Vec<(String, String)> {
        let own_pn = strip_device_suffix(&self.own_jid);
        let own_lid = strip_device_suffix(&self.own_lid);
        self.lid_to_pn.clear();
        for (raw_lid, raw_pn) in pairs {
            let lid_c = strip_device_suffix(&raw_lid);
            let pn_c = strip_device_suffix(&raw_pn);
            if lid_c.is_empty() || pn_c.is_empty() {
                continue;
            }
            if !own_pn.is_empty()
                && !own_lid.is_empty()
                && ((pn_c == own_pn && lid_c != own_lid) || (lid_c == own_lid && pn_c != own_pn))
            {
                continue;
            }
            self.lid_to_pn
                .retain(|k, v| !(v == &pn_c && k != &lid_c && k != &own_lid));
            self.lid_to_pn.insert(lid_c, pn_c);
        }
        if !own_pn.is_empty() && !own_lid.is_empty() {
            self.lid_to_pn.insert(own_lid.clone(), own_pn.clone());
        }
        let lid_contact_keys: Vec<String> = self
            .contacts
            .keys()
            .filter(|k| k.ends_with("@lid") && self.lid_to_pn.contains_key(*k))
            .cloned()
            .collect();
        for lid_k in lid_contact_keys {
            if let Some(name) = self.contacts.remove(&lid_k)
                && let Some(pn) = self.lid_to_pn.get(&lid_k).cloned()
                && !self.is_own_chat(&pn)
                && !self.contacts.contains_key(&pn)
            {
                if let Some(pn_chat) = self.chats.get_mut(&pn)
                    && !pn_chat.is_group
                    && !is_meaningful_name(&pn_chat.name, &pn)
                {
                    pn_chat.name = name.clone();
                }
                self.contacts.insert(pn, name);
            }
        }
        if !own_pn.is_empty() {
            self.contacts.remove(&own_pn);
            self.push_names.remove(&own_pn);
        }
        if !own_lid.is_empty() {
            self.contacts.remove(&own_lid);
            self.push_names.remove(&own_lid);
        }
        let map_pairs: Vec<(String, String)> = self
            .lid_to_pn
            .iter()
            .map(|(l, p)| (l.clone(), p.clone()))
            .collect();
        let mut merges = Vec::new();
        for (lid, pn) in map_pairs {
            if let Some(m) = self.merge_lid_pn_chats(&lid, &pn) {
                merges.push(m);
            }
        }
        self.revision = self.revision.wrapping_add(1);
        merges
    }

    pub fn canonical_chat_jid(&self, jid: &str) -> String {
        let bare = strip_device_suffix(jid);
        if bare.ends_with("@lid")
            && let Some(pn) = self.lid_to_pn.get(&bare)
            && (self.chats.contains_key(pn) || !self.chats.contains_key(&bare))
        {
            return pn.clone();
        }
        if self.chats.contains_key(&bare) {
            return bare;
        }
        if bare.ends_with("@s.whatsapp.net")
            && let Some((lid, _)) = self
                .lid_to_pn
                .iter()
                .find(|(lid, pn)| pn.as_str() == bare && self.chats.contains_key(lid.as_str()))
        {
            return lid.clone();
        }
        bare
    }

    pub fn merge_lid_pn_chats(&mut self, lid: &str, pn: &str) -> Option<(String, String)> {
        let lid_c = strip_device_suffix(lid);
        let pn_c = strip_device_suffix(pn);
        if lid_c.is_empty() || pn_c.is_empty() || lid_c == pn_c {
            return None;
        }
        let mut migrated_flags = false;
        if let Some(pin) = self.appstate_pins.remove(&lid_c) {
            self.appstate_pins.entry(pn_c.clone()).or_insert(pin);
            migrated_flags = true;
        }
        if let Some(pin_ts) = self.appstate_pin_timestamps.remove(&lid_c) {
            self.appstate_pin_timestamps
                .entry(pn_c.clone())
                .and_modify(|ts| *ts = (*ts).max(pin_ts))
                .or_insert(pin_ts);
        }
        if let Some(mute) = self.appstate_mutes.remove(&lid_c) {
            self.appstate_mutes.entry(pn_c.clone()).or_insert(mute);
            migrated_flags = true;
        }
        if let Some(arch) = self.appstate_archives.remove(&lid_c) {
            self.appstate_archives.entry(pn_c.clone()).or_insert(arch);
            migrated_flags = true;
        }
        if let Some(pending) = self.pending_archives.remove(&lid_c) {
            if !self.appstate_archives.contains_key(&pn_c) {
                self.appstate_pin_timestamps
            .retain(|k, _| k != "status@broadcast" && !k.ends_with("@newsletter"));
        self.pending_archives.entry(pn_c.clone()).or_insert(pending);
            }
            migrated_flags = true;
        }
        if let Some(wm) = self.appstate_read_watermarks.remove(&lid_c) {
            let entry = self.appstate_read_watermarks.entry(pn_c.clone()).or_insert(0);
            *entry = (*entry).max(wm);
        }
        if let Some(pr) = self.pending_read_states.remove(&lid_c) {
            self.pending_read_states.entry(pn_c.clone()).or_insert(pr);
        }
        if let Some(dels) = self.pending_deleted_for_me.remove(&lid_c) {
            self.pending_deleted_for_me.entry(pn_c.clone()).or_default().extend(dels);
        }
        if let Some(revs) = self.pending_revoked_ids.remove(&lid_c) {
            self.pending_revoked_ids.entry(pn_c.clone()).or_default().extend(revs);
        }
        if migrated_flags && self.chats.contains_key(&pn_c) {
            self.apply_authoritative_chat_flags(&pn_c);
            self.revision = self.revision.wrapping_add(1);
        }
        let lid_has_chat = self.chats.contains_key(&lid_c);
        let lid_has_msgs = self.messages.contains_key(&lid_c);
        if !lid_has_chat && !lid_has_msgs {
            return None;
        }
        let lid_chat_opt = self.chats.remove(&lid_c);
        let lid_map_copy = self.lid_to_pn.clone();
        if let Some(lid_msgs) = self.messages.remove(&lid_c) {
            let target = Arc::make_mut(self.messages.entry(pn_c.clone()).or_default());
            for mut m in Arc::unwrap_or_clone(lid_msgs) {
                m.chat_jid = pn_c.clone();
                if let Some(existing) = target.iter_mut().find(|x| x.id == m.id) {
                    merge_existing_message(existing, m, &lid_map_copy);
                } else {
                    target.push(m);
                }
            }
            target.sort_by(|a, b| a.timestamp.cmp(&b.timestamp).then_with(|| a.id.cmp(&b.id)));
            if target.len() > MAX_MESSAGES_PER_CHAT {
                let drain_count = target.len() - MAX_MESSAGES_PER_CHAT;
                target.drain(0..drain_count);
            }
        }
        if !self.is_own_chat(&pn_c) {
            if let Some(name) = self.contacts.remove(&lid_c)
                && !self.contacts.contains_key(&pn_c)
            {
                self.contacts.insert(pn_c.clone(), name);
            }
            if let Some(name) = self.push_names.remove(&lid_c)
                && !self.push_names.contains_key(&pn_c)
            {
                self.push_names.insert(pn_c.clone(), name);
            }
        }
        if let Some(mut lid_chat) = lid_chat_opt {
            if let Some(pn_chat) = self.chats.get_mut(&pn_c) {
                if is_meaningful_name(&lid_chat.name, &lid_c)
                    && !is_meaningful_name(&pn_chat.name, &pn_c)
                {
                    pn_chat.name = lid_chat.name;
                }
                if lid_chat.last_timestamp > pn_chat.last_timestamp {
                    pn_chat.last_timestamp = lid_chat.last_timestamp;
                    if !lid_chat.last_message.is_empty() {
                        pn_chat.last_message = lid_chat.last_message;
                        pn_chat.last_from_me = lid_chat.last_from_me;
                        pn_chat.last_sender_jid = lid_chat.last_sender_jid;
                        pn_chat.last_sender_name = lid_chat.last_sender_name;
                    } else if lid_chat.last_from_me.is_some() {
                        pn_chat.last_from_me = lid_chat.last_from_me;
                        pn_chat.last_sender_jid = lid_chat.last_sender_jid;
                        pn_chat.last_sender_name = lid_chat.last_sender_name;
                    }
                }
                pn_chat.unread_count = pn_chat.unread_count.max(lid_chat.unread_count);
                pn_chat.pinned = pn_chat.pinned || lid_chat.pinned;
                pn_chat.pinned_at = if pn_chat.pinned {
                    pn_chat.pinned_at.max(lid_chat.pinned_at)
                } else {
                    0
                };
                pn_chat.muted = pn_chat.muted || lid_chat.muted;
                pn_chat.blocked = pn_chat.blocked || lid_chat.blocked;
                pn_chat.archived = if self.keep_chats_archived {
                    pn_chat.archived || lid_chat.archived
                } else {
                    pn_chat.archived && lid_chat.archived
                };
                if pn_chat.about.as_deref().is_none_or(|s| s.trim().is_empty())
                    && lid_chat.about.is_some()
                {
                    pn_chat.about = lid_chat.about;
                }
            } else {
                lid_chat.jid = pn_c.clone();
                if !is_meaningful_name(&lid_chat.name, &lid_c) {
                    lid_chat.name = self.display_name(&pn_c);
                    if !is_meaningful_name(&lid_chat.name, &pn_c) {
                        lid_chat.name.clear();
                    }
                }
                self.chats.insert(pn_c.clone(), lid_chat);
            }
            self.apply_authoritative_chat_flags(&pn_c);
        }
        self.revision = self.revision.wrapping_add(1);
        Some((lid_c, pn_c))
    }

    fn apply_authoritative_chat_flags(&mut self, jid: &str) {
        let Some(chat) = self.chats.get_mut(jid) else {
            return;
        };
        if let Some(&pinned) = self.appstate_pins.get(jid) {
            chat.pinned = pinned;
            if pinned {
                if let Some(&ts) = self.appstate_pin_timestamps.get(jid)
                    && ts > 0
                {
                    chat.pinned_at = chat.pinned_at.max(ts);
                }
            } else {
                chat.pinned_at = 0;
            }
        } else if !chat.pinned {
            chat.pinned_at = 0;
        }
        if let Some(&muted) = self.appstate_mutes.get(jid) {
            chat.muted = muted;
        }
        if let Some(&archived) = self.appstate_archives.get(jid) {
            chat.archived = archived;
        } else if let Some(pending) = self.pending_archives.remove(jid) {
            let blocked_by_newer = pending.archived
                && pending.from_full_sync
                && !self.keep_chats_archived
                && pending
                    .range_ts
                    .is_some_and(|rt| rt > 0 && chat.last_timestamp > rt);
            if !blocked_by_newer {
                chat.archived = pending.archived;
                self.appstate_archives
                    .insert(jid.to_string(), pending.archived);
            }
        }
    }

    fn clear_chat_flag_records(&mut self, jid: &str) {
        self.appstate_pins.remove(jid);
        self.appstate_pin_timestamps.remove(jid);
        self.appstate_mutes.remove(jid);
        self.appstate_archives.remove(jid);
        self.appstate_pin_timestamps
            .retain(|k, _| k != "status@broadcast" && !k.ends_with("@newsletter"));
        self.pending_archives.remove(jid);
        self.appstate_read_watermarks.remove(jid);
        self.pending_read_states.remove(jid);
    }

    pub fn upsert_contact(
        &mut self,
        jid: &str,
        pn_jid: Option<&str>,
        lid_jid: Option<&str>,
        name: &str,
    ) {
        let trimmed = name.trim();
        if !is_meaningful_name(trimmed, jid) {
            return;
        }
        let bare = strip_device_suffix(jid);
        let own_pn = strip_device_suffix(&self.own_jid);
        let own_lid = strip_device_suffix(&self.own_lid);
        let is_own_key = |k: &str| {
            (!own_pn.is_empty() && k == own_pn) || (!own_lid.is_empty() && k == own_lid)
        };
        let pn_opt: Option<String> = pn_jid
            .map(strip_device_suffix)
            .filter(|s| s.ends_with("@s.whatsapp.net"))
            .or_else(|| bare.ends_with("@s.whatsapp.net").then(|| bare.clone()))
            .or_else(|| self.lid_to_pn.get(&bare).cloned())
            .or_else(|| {
                lid_jid.and_then(|l| self.lid_to_pn.get(&strip_device_suffix(l)).cloned())
            });
        let lid_opt: Option<String> = lid_jid
            .map(strip_device_suffix)
            .filter(|s| s.ends_with("@lid"))
            .or_else(|| bare.ends_with("@lid").then(|| bare.clone()));

        if let (Some(lid), Some(pn)) = (lid_opt.as_deref(), pn_opt.as_deref()) {
            self.upsert_lid_mapping(lid, pn);
        }

        if let Some(ref pn) = pn_opt {
            if !is_own_key(pn) {
                self.contacts.insert(pn.clone(), trimmed.to_string());
            }
            if let Some(ref lid) = lid_opt {
                self.contacts.remove(lid);
            }
        } else if let Some(ref lid) = lid_opt {
            if !is_own_key(lid) {
                self.contacts.insert(lid.clone(), trimmed.to_string());
            }
        } else if !is_own_key(&bare) {
            self.contacts.insert(bare.clone(), trimmed.to_string());
        }

        for key in [Some(jid), Some(bare.as_str()), pn_opt.as_deref(), lid_opt.as_deref()]
            .into_iter()
            .flatten()
        {
            let kb = strip_device_suffix(key);
            if !is_own_key(&kb)
                && let Some(chat) = self.chats.get_mut(&kb)
                && !chat.is_group
            {
                chat.name = trimmed.to_string();
            }
        }
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn remove_contact(&mut self, jid: &str) {
        let canon = self.canonical_chat_jid(jid);
        let bare = strip_device_suffix(jid);
        let removed_name = self
            .contacts
            .remove(&canon)
            .or_else(|| self.contacts.remove(&bare))
            .or_else(|| self.contacts.remove(jid));
        if bare != canon {
            self.contacts.remove(&bare);
        }
        for key in [&canon, &bare] {
            if let Some(chat) = self.chats.get_mut(key)
                && !chat.is_group
                && removed_name.as_deref() == Some(chat.name.as_str())
            {
                chat.name.clear();
            }
        }
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn resolved_pn_for(&self, jid: &str) -> Option<&str> {
        let bare = strip_device_suffix(jid);
        self.lid_to_pn
            .get(&bare)
            .or_else(|| self.lid_to_pn.get(jid))
            .map(String::as_str)
    }

    /// Returns a formatted phone number ONLY when a real `@s.whatsapp.net` number is known
    /// (never returns raw `@lid`, `@g.us`, or internal identifiers).
    pub fn formatted_phone_number(&self, jid: &str) -> Option<String> {
        let bare = strip_device_suffix(jid);
        if bare.is_empty()
            || bare.ends_with("@g.us")
            || bare.ends_with("@newsletter")
            || bare == "status@broadcast"
        {
            return None;
        }
        let pn = self.resolved_pn_for(jid).unwrap_or(&bare);
        if !pn.ends_with("@s.whatsapp.net") {
            return None;
        }
        let fmt = format_phone_display(pn);
        if fmt.is_empty() { None } else { Some(fmt) }
    }

    pub fn display_name(&self, jid: &str) -> String {
        if is_ephemeral_call_room_jid(jid) {
            return "Group call".to_string();
        }
        if self.is_own_chat(jid) {
            return "Saved Messages (You)".to_string();
        }
        let bare = strip_device_suffix(jid);
        let resolved_pn = self.resolved_pn_for(jid);

        // 1. Saved phonebook contacts take highest priority for personal chats (PN first)
        if let Some(name) = resolved_pn
            .and_then(|pn| self.contacts.get(pn))
            .or_else(|| self.contacts.get(jid))
            .or_else(|| self.contacts.get(&bare))
            && is_meaningful_name(name, jid)
        {
            return name.clone();
        }

        // 2. Chat title (groups & explicitly named 1:1 threads, including resolved PN chat)
        if let Some(chat) = self.chats.get(jid)
            && is_meaningful_name(&chat.name, jid)
        {
            return chat.name.clone();
        }
        if bare != jid
            && let Some(chat) = self.chats.get(&bare)
            && is_meaningful_name(&chat.name, &bare)
        {
            return chat.name.clone();
        }
        if let Some(pn) = resolved_pn
            && let Some(chat) = self.chats.get(pn)
            && is_meaningful_name(&chat.name, pn)
        {
            return chat.name.clone();
        }

        // 3. Push names (LID, bare, or resolved PN)
        if let Some(name) = self.push_names.get(jid)
            && is_meaningful_name(name, jid)
        {
            return name.clone();
        }
        if let Some(name) = self.push_names.get(&bare)
            && is_meaningful_name(name, &bare)
        {
            return name.clone();
        }
        if let Some(pn) = resolved_pn {
            if let Some(name) = self.push_names.get(pn)
                && is_meaningful_name(name, pn)
            {
                return name.clone();
            }
            return format_phone_display(pn);
        }

        if self.is_own_chat(jid) {
            return "Saved Messages (You)".to_string();
        }
        format_phone_display(jid)
    }

    /// Returns a clean subtitle identifier (e.g. formatted phone or "Group"), avoiding raw LID noise.
    pub fn secondary_identifier(&self, jid: &str) -> String {
        if jid.ends_with("@g.us") {
            return "Group".to_string();
        }
        let bare = strip_device_suffix(jid);
        let pn = self
            .lid_to_pn
            .get(&bare)
            .or_else(|| self.lid_to_pn.get(jid))
            .map(String::as_str)
            .unwrap_or(jid);
        if pn.ends_with("@s.whatsapp.net") {
            let formatted = format_phone_display(pn);
            if formatted != self.display_name(jid) {
                return formatted;
            }
        }
        String::new()
    }

    pub fn resolve_sender_name(&self, sender_jid: &str, sender_name: &str) -> String {
        let by_cache = self.display_name(sender_jid);
        if !by_cache.starts_with("Contact ...") && !by_cache.starts_with('+') {
            return by_cache;
        }
        let trimmed = sender_name.trim();
        if !trimmed.is_empty() && !trimmed.chars().all(|c| c.is_ascii_digit()) {
            return trimmed.to_string();
        }
        by_cache
    }

    pub fn resolve_mention_target(&self, digits: &str) -> Option<(String, String)> {
        let lid_cand = format!("{digits}@lid");
        let pn_cand = format!("{digits}@s.whatsapp.net");
        if self.is_own_chat(&lid_cand) || self.is_own_chat(&pn_cand) {
            let own_pn = strip_device_suffix(&self.own_jid);
            let own_lid = strip_device_suffix(&self.own_lid);
            let own_push = self
                .push_names
                .get(&own_pn)
                .or_else(|| self.push_names.get(&own_lid))
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| "You".to_string());
            let own_target = if !own_pn.is_empty() { own_pn } else { own_lid };
            if !own_target.is_empty() {
                return Some((own_push, own_target));
            }
        }

        let mapped_pn_direct = self.lid_to_pn.get(&lid_cand).cloned();
        let mut quick_display = None;
        for jid_ref in mapped_pn_direct
            .as_deref()
            .into_iter()
            .chain(std::iter::once(lid_cand.as_str()))
            .chain(std::iter::once(pn_cand.as_str()))
        {
            let cand = self.display_name(jid_ref);
            if !cand.starts_with("Contact ...") && !cand.starts_with('+') {
                quick_display = Some(cand);
                break;
            }
        }
        if let Some(name) = quick_display {
            let target_jid = mapped_pn_direct.unwrap_or_else(|| {
                if self.chats.contains_key(&pn_cand)
                    || self.contacts.contains_key(&pn_cand)
                    || self.push_names.contains_key(&pn_cand)
                    || (digits.len() <= 13 && !digits.starts_with('0'))
                {
                    pn_cand.clone()
                } else {
                    self.canonical_chat_jid(&lid_cand)
                }
            });
            return Some((name, target_jid));
        }

        let mapped_pn = mapped_pn_direct.or_else(|| {
            self.chats
                .values()
                .flat_map(|c| &c.participants)
                .find(|m| strip_device_suffix(&m.jid) == lid_cand)
                .and_then(|m| m.phone_jid.as_deref())
                .map(strip_device_suffix)
                .filter(|pn| pn.ends_with("@s.whatsapp.net"))
        });
        let mapped_lid = self
            .chats
            .values()
            .flat_map(|c| &c.participants)
            .find(|m| {
                m.phone_jid
                    .as_deref()
                    .is_some_and(|p| strip_device_suffix(p) == pn_cand)
                    && strip_device_suffix(&m.jid).ends_with("@lid")
            })
            .map(|m| strip_device_suffix(&m.jid))
            .or_else(|| {
                self.lid_to_pn
                    .iter()
                    .find(|(_, pn)| strip_device_suffix(pn) == pn_cand)
                    .map(|(lid, _)| strip_device_suffix(lid))
            });

        let target_jid = if let Some(ref pn) = mapped_pn {
            pn.clone()
        } else if self.chats.contains_key(&pn_cand)
            || self.contacts.contains_key(&pn_cand)
            || self.push_names.contains_key(&pn_cand)
            || (digits.len() <= 13 && !digits.starts_with('0'))
        {
            pn_cand.clone()
        } else if self.chats.contains_key(&lid_cand)
            || self.contacts.contains_key(&lid_cand)
            || self.push_names.contains_key(&lid_cand)
        {
            self.canonical_chat_jid(&lid_cand)
        } else {
            return None;
        };

        let mut display = None;
        for jid_ref in std::iter::once(lid_cand.as_str())
            .chain(std::iter::once(pn_cand.as_str()))
            .chain(std::iter::once(target_jid.as_str()))
            .chain(mapped_lid.as_deref())
        {
            let cand = self.display_name(jid_ref);
            if !cand.starts_with("Contact ...") && !cand.starts_with('+') {
                display = Some(cand);
                break;
            }
        }
        let name = display
            .or_else(|| {
                self.formatted_phone_number(&target_jid)
                    .or_else(|| mapped_pn.as_deref().and_then(|pn| self.formatted_phone_number(pn)))
            })
            .unwrap_or_else(|| digits.to_string());
        Some((name, target_jid))
    }

    pub fn resolve_mentions(&self, text: &str) -> String {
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
                    if let Some((name, _)) = self.resolve_mention_target(digits) {
                        out.push('@');
                        out.push_str(&name);
                        prev_char = name.chars().last().or(Some('@'));
                        i = j;
                        continue;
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

    pub fn upsert_push_name(&mut self, jid: &str, name: &str) {
        let trimmed = name.trim();
        if !is_meaningful_name(trimmed, jid) {
            return;
        }
        let bare = strip_device_suffix(jid);
        self.push_names.insert(bare.clone(), trimmed.to_string());
        if bare != jid {
            self.push_names.insert(jid.to_string(), trimmed.to_string());
        }
        for key in [jid, bare.as_str()] {
            if let Some(chat) = self.chats.get_mut(key)
                && !is_meaningful_name(&chat.name, key)
            {
                chat.name = trimmed.to_string();
            }
        }
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn upsert_chat(&mut self, summary: ChatSummary) {
        self.upsert_chat_with_sync(summary, false);
    }

    pub fn upsert_chat_with_sync(&mut self, mut summary: ChatSummary, authoritative_unread: bool) {
        let jid = self.canonical_chat_jid(&summary.jid);
        if jid == "status@broadcast" || jid.ends_with("@newsletter") {
            return;
        }
        summary.jid = jid.clone();
        if !is_meaningful_name(&summary.name, &jid) {
            let fallback = self.display_name(&jid);
            summary.name = if is_meaningful_name(&fallback, &jid) {
                fallback
            } else {
                String::new()
            };
        }
        let mut member_lid_pairs: Vec<(String, String)> = Vec::new();
        for p in &summary.participants {
            if p.jid.ends_with("@lid")
                && let Some(ref pn) = p.phone_jid
                && pn.ends_with("@s.whatsapp.net")
            {
                member_lid_pairs.push((p.jid.clone(), pn.clone()));
            }
        }
        for (l, p) in member_lid_pairs {
            self.upsert_lid_mapping(&l, &p);
        }
        match self.chats.get_mut(&jid) {
            Some(existing) => {
                let is_group = existing.is_group || summary.is_group || jid.ends_with("@g.us");
                if is_meaningful_name(&summary.name, &jid)
                    && (is_group || !is_meaningful_name(&existing.name, &jid))
                {
                    existing.name = summary.name;
                }
                if summary.last_timestamp > existing.last_timestamp {
                    existing.last_timestamp = summary.last_timestamp;
                    if !summary.last_message.is_empty() && summary.last_message != "[Message]" {
                        existing.last_message = summary.last_message;
                        existing.last_from_me = summary.last_from_me;
                        existing.last_sender_jid = summary.last_sender_jid;
                        existing.last_sender_name = summary.last_sender_name;
                    } else if summary.last_from_me.is_some() {
                        existing.last_from_me = summary.last_from_me;
                        existing.last_sender_jid = summary.last_sender_jid;
                        existing.last_sender_name = summary.last_sender_name;
                    }
                } else if summary.last_timestamp > 0
                    && summary.last_timestamp == existing.last_timestamp
                {
                    if !summary.last_message.is_empty()
                        && summary.last_message != "[Message]"
                        && (existing.last_message.trim().is_empty()
                            || existing.last_message == "[Message]"
                            || summary.last_from_me.is_some())
                    {
                        existing.last_message = summary.last_message;
                    }
                    if summary.last_from_me.is_some() {
                        existing.last_from_me = summary.last_from_me;
                        existing.last_sender_jid = summary.last_sender_jid;
                        existing.last_sender_name = summary.last_sender_name;
                    }
                }
                if authoritative_unread && summary.last_timestamp >= existing.last_timestamp {
                    existing.unread_count = summary.unread_count;
                } else {
                    existing.unread_count = existing.unread_count.max(summary.unread_count);
                }
                existing.pinned |= summary.pinned;
                if summary.pinned && summary.pinned_at > 0 {
                    existing.pinned_at = existing.pinned_at.max(summary.pinned_at);
                } else if !existing.pinned {
                    existing.pinned_at = 0;
                }
                existing.muted |= summary.muted;
                existing.archived |= summary.archived;
                if existing.participants.is_empty() && !summary.participants.is_empty() {
                    existing.participants = summary.participants;
                }
                if existing.community_parent_jid.is_none() && summary.community_parent_jid.is_some()
                {
                    existing.community_parent_jid = summary.community_parent_jid;
                }
                if existing.community_subgroup_kind.is_none()
                    && summary.community_subgroup_kind.is_some()
                {
                    existing.community_subgroup_kind = summary.community_subgroup_kind;
                }
                existing.is_group = is_group;
            }
            None => {
                self.chats.insert(jid.clone(), summary);
            }
        }
        self.apply_authoritative_chat_flags(&jid);
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn next_outgoing_timestamp(&self) -> i64 {
        let now = chrono::Utc::now().timestamp();
        let max_known = self
            .chats
            .values()
            .filter(|c| {
                !c.archived && c.jid != "status@broadcast" && !c.jid.ends_with("@newsletter")
            })
            .map(|c| c.last_timestamp)
            .max()
            .unwrap_or(0);
        if max_known >= now && max_known - now <= 300 {
            max_known + 1
        } else {
            now
        }
    }

    /// Inserts or updates a renderable message while keeping the chat deduplicated and sorted.
    pub fn upsert_message(
        &mut self,
        mut msg: ChatMessage,
        active_chat: Option<&str>,
        count_unread: bool,
    ) {
        if !is_renderable_message(&msg.text, &msg.media, msg.deleted) && msg.poll.is_none() {
            return;
        }
        let chat_jid = self.canonical_chat_jid(&msg.chat_jid);
        if chat_jid == "status@broadcast" || chat_jid.ends_with("@newsletter") {
            return;
        }
        msg.chat_jid = chat_jid.clone();
        if self
            .pending_deleted_for_me
            .get(&chat_jid)
            .is_some_and(|s| s.contains(&msg.id))
        {
            return;
        }
        if self
            .pending_revoked_ids
            .get(&chat_jid)
            .is_some_and(|s| s.contains(&msg.id))
        {
            msg.text = "Message deleted".to_string();
            msg.media = None;
            msg.deleted = true;
        }
        if msg.timestamp <= 0 {
            msg.timestamp = chrono::Utc::now().timestamp();
        }
        let is_group = chat_jid.ends_with("@g.us");

        if !msg.sender_name.trim().is_empty() && !msg.from_me {
            self.upsert_push_name(&msg.sender_jid, &msg.sender_name);
        }

        if let Some(stk) = saved_sticker_from_message(&msg, false) {
            self.upsert_sticker(stk);
        }

        let msg_from_me = msg.from_me;
        let msg_id = msg.id.clone();

        let lid_map_ref = &self.lid_to_pn;
        let (is_new, newest_msg) = {
            let list = Arc::make_mut(self.messages.entry(chat_jid.clone()).or_default());
            let mut is_new = false;
            let mut needs_sort = false;
            if let Some(existing) = list.iter_mut().find(|m| m.id == msg.id) {
                let prev_ts = existing.timestamp;
                merge_existing_message(existing, msg.clone(), lid_map_ref);
                if existing.timestamp != prev_ts {
                    needs_sort = true;
                }
            } else {
                let in_order = list.last().is_none_or(|last| {
                    msg.timestamp > last.timestamp
                        || (msg.timestamp == last.timestamp && msg.id >= last.id)
                });
                list.push(msg.clone());
                is_new = true;
                needs_sort = !in_order;
            }
            if needs_sort {
                list.sort_by(|a, b| a.timestamp.cmp(&b.timestamp).then_with(|| a.id.cmp(&b.id)));
            }
            if list.len() > MAX_MESSAGES_PER_CHAT {
                let drain_count = list.len() - MAX_MESSAGES_PER_CHAT;
                list.drain(0..drain_count);
            }
            (is_new, list.last().cloned())
        };

        let chat_name = self.display_name(&chat_jid);
        let created_chat = !self.chats.contains_key(&chat_jid);
        let mut auto_unarchived = false;
        {
            let entry = self.chats.entry(chat_jid.clone()).or_insert_with(|| ChatSummary {
                jid: chat_jid.clone(),
                name: chat_name,
                is_group,
                ..Default::default()
            });

            let is_live_local_send = is_new && matches!(msg.status, MessageStatus::Sending);
            if let Some(ref newest) = newest_msg {
                let is_newest_incoming = newest.id == msg.id;
                if newest.timestamp >= entry.last_timestamp
                    || entry.last_message.trim().is_empty()
                    || (is_live_local_send && is_newest_incoming)
                    || (count_unread
                        && is_new
                        && is_newest_incoming
                        && newest.timestamp + 60 >= entry.last_timestamp)
                {
                    entry.last_timestamp = entry.last_timestamp.max(newest.timestamp);
                    entry.last_message = message_snippet(newest);
                    set_chat_last_sender(entry, newest);
                }
            }
            if is_new && (count_unread || is_live_local_send) {
                if entry.archived && !self.keep_chats_archived {
                    entry.archived = false;
                    auto_unarchived = true;
                }
                if msg.from_me {
                    entry.unread_count = 0;
                } else if count_unread && active_chat != Some(chat_jid.as_str()) {
                    let covered_by_read_wm = self
                        .appstate_read_watermarks
                        .get(&chat_jid)
                        .is_some_and(|&wm| msg.timestamp <= wm);
                    if !covered_by_read_wm {
                        entry.unread_count = entry.unread_count.saturating_add(1);
                    }
                }
            }
        }
        if created_chat {
            self.apply_authoritative_chat_flags(&chat_jid);
            if let Some((pending_read, pending_rt, pending_full)) =
                self.pending_read_states.remove(&chat_jid)
            {
                self.apply_read_state_sync(&chat_jid, pending_read, pending_rt, pending_full);
            }
        }
        if auto_unarchived {
            if let Some(chat) = self.chats.get_mut(&chat_jid) {
                chat.archived = false;
            }
            self.appstate_archives.insert(chat_jid.clone(), false);
            self.appstate_pin_timestamps
            .retain(|k, _| k != "status@broadcast" && !k.ends_with("@newsletter"));
        self.pending_archives.remove(&chat_jid);
        }
        self.revision = self.revision.wrapping_add(1);
        if msg_from_me && !msg_id.starts_with("tmp_") {
            self.drain_pending_receipts_for(&chat_jid, &msg_id);
        }
    }

    /// Inserts or merges a batch of history messages using O(1) ID lookup and at most one sort per chat.
    pub fn upsert_messages_batch(
        &mut self,
        messages: Vec<ChatMessage>,
        _active_chat: Option<&str>,
    ) -> Vec<String> {
        let now_fallback = chrono::Utc::now().timestamp();
        let mut grouped: HashMap<String, Vec<ChatMessage>> = HashMap::new();
        let mut pending_check_ids: Vec<(String, String)> = Vec::new();
        for mut msg in messages {
            if !is_renderable_message(&msg.text, &msg.media, msg.deleted) && msg.poll.is_none() {
                continue;
            }
            let chat_jid = self.canonical_chat_jid(&msg.chat_jid);
            if chat_jid == "status@broadcast" || chat_jid.ends_with("@newsletter") {
                continue;
            }
            msg.chat_jid = chat_jid.clone();
            if self
                .pending_deleted_for_me
                .get(&chat_jid)
                .is_some_and(|s| s.contains(&msg.id))
            {
                continue;
            }
            if self
                .pending_revoked_ids
                .get(&chat_jid)
                .is_some_and(|s| s.contains(&msg.id))
            {
                msg.text = "Message deleted".to_string();
                msg.media = None;
                msg.deleted = true;
            }
            if msg.timestamp <= 0 {
                msg.timestamp = now_fallback;
            }
            if !msg.sender_name.trim().is_empty() && !msg.from_me {
                self.upsert_push_name(&msg.sender_jid, &msg.sender_name);
            }
            if let Some(stk) = saved_sticker_from_message(&msg, false) {
                self.upsert_sticker(stk);
            }
            if msg.from_me && !msg.id.starts_with("tmp_") {
                pending_check_ids.push((chat_jid.clone(), msg.id.clone()));
            }
            grouped.entry(chat_jid).or_default().push(msg);
        }

        let mut touched = Vec::with_capacity(grouped.len());
        for (chat_jid, batch) in grouped {
            let is_group = chat_jid.ends_with("@g.us");
            let latest_msg = {
                let lid_map_ref = &self.lid_to_pn;
                let list = Arc::make_mut(self.messages.entry(chat_jid.clone()).or_default());
                let mut id_index: HashMap<String, usize> = HashMap::with_capacity(list.len());
                for (i, m) in list.iter().enumerate() {
                    id_index.insert(m.id.clone(), i);
                }
                let mut needs_sort = false;
                for msg in batch {
                    if let Some(&idx) = id_index.get(&msg.id) {
                        let prev_ts = list[idx].timestamp;
                        merge_existing_message(&mut list[idx], msg, lid_map_ref);
                        if list[idx].timestamp != prev_ts {
                            needs_sort = true;
                        }
                    } else {
                        let in_order = list.last().is_none_or(|last| {
                            msg.timestamp > last.timestamp
                                || (msg.timestamp == last.timestamp && msg.id >= last.id)
                        });
                        if !in_order {
                            needs_sort = true;
                        }
                        id_index.insert(msg.id.clone(), list.len());
                        list.push(msg);
                    }
                }
                if needs_sort {
                    list.sort_by(|a, b| a.timestamp.cmp(&b.timestamp).then_with(|| a.id.cmp(&b.id)));
                }
                if list.len() > MAX_MESSAGES_PER_CHAT {
                    let drain_count = list.len() - MAX_MESSAGES_PER_CHAT;
                    list.drain(0..drain_count);
                }
                list.last().cloned()
            };

            let chat_name = self.display_name(&chat_jid);
            let created_chat = !self.chats.contains_key(&chat_jid);
            let entry = self.chats.entry(chat_jid.clone()).or_insert_with(|| ChatSummary {
                jid: chat_jid.clone(),
                name: chat_name,
                is_group,
                ..Default::default()
            });
            if let Some(ref m) = latest_msg
                && (m.timestamp >= entry.last_timestamp || entry.last_message.trim().is_empty())
            {
                entry.last_timestamp = entry.last_timestamp.max(m.timestamp);
                entry.last_message = message_snippet(m);
                set_chat_last_sender(entry, m);
            }
            if created_chat {
                self.apply_authoritative_chat_flags(&chat_jid);
                if let Some((pending_read, pending_rt, pending_full)) =
                    self.pending_read_states.remove(&chat_jid)
                {
                    self.apply_read_state_sync(&chat_jid, pending_read, pending_rt, pending_full);
                }
            }
            touched.push(chat_jid);
        }

        if !touched.is_empty() {
            self.revision = self.revision.wrapping_add(1);
        }
        if !self.pending_receipts.is_empty() {
            for (cj, mid) in pending_check_ids {
                self.drain_pending_receipts_for(&cj, &mid);
            }
        }
        touched
    }

    /// Returns `(msg_id, from_me, timestamp)` for the oldest confirmed server message in `chat_jid`.
    pub fn oldest_synced_message(&self, chat_jid: &str) -> Option<(String, bool, i64)> {
        let key = self.canonical_chat_jid(chat_jid);
        let list = self.messages.get(&key)?;
        list.iter()
            .find(|m| !m.id.is_empty() && !m.id.starts_with("tmp_") && m.timestamp > 0)
            .map(|m| (m.id.clone(), m.from_me, m.timestamp))
    }

    pub fn upsert_sticker(&mut self, sticker: SavedSticker) {
        self.upsert_sticker_inner(sticker, false);
    }

    fn upsert_sticker_inner(&mut self, sticker: SavedSticker, trust_local_paths: bool) {
        let sha_hex = sticker
            .file_sha256
            .as_deref()
            .filter(|b| !b.is_empty())
            .map(hex_hash);
        if let Some(existing) = self.stickers.iter_mut().find(|s| {
            sticker_matches_identity_with_hex(
                s,
                &sticker.filehash,
                sticker.file_sha256.as_deref(),
                sha_hex.as_deref(),
                sticker.local_path.as_deref(),
            )
        }) {
            if sticker.is_favorite {
                existing.is_favorite = true;
            }
            let adopt_local = match (existing.local_path.as_ref(), sticker.local_path.as_ref()) {
                (None, Some(_)) => true,
                (Some(old_p), Some(new_p)) => {
                    if trust_local_paths {
                        false
                    } else {
                        !old_p.exists() && new_p.exists()
                    }
                }
                _ => false,
            };
            if adopt_local {
                existing.local_path = sticker.local_path;
            }
            let new_oe = sticker.direct_path.as_deref().and_then(direct_path_expiry);
            let old_oe = existing.direct_path.as_deref().and_then(direct_path_expiry);
            let fresher_dp = sticker.direct_path.is_some()
                && sticker.media_key.is_some()
                && sticker.file_enc_sha256.is_some()
                && (existing.direct_path.is_none()
                    || match (new_oe, old_oe) {
                        (Some(n), Some(o)) => n > o,
                        (Some(_), None) => true,
                        _ => false,
                    });
            if fresher_dp {
                existing.direct_path = sticker.direct_path;
                existing.media_key = sticker.media_key;
                if sticker.file_sha256.is_some() {
                    existing.file_sha256 = sticker.file_sha256;
                }
                existing.file_enc_sha256 = sticker.file_enc_sha256;
                if sticker.file_length > 0 {
                    existing.file_length = sticker.file_length;
                }
                if sticker.origin.is_some() {
                    existing.origin = sticker.origin;
                }
            } else {
                if existing.origin.is_none() && sticker.origin.is_some() {
                    existing.origin = sticker.origin;
                }
                if existing.file_sha256.is_none() && sticker.file_sha256.is_some() {
                    existing.file_sha256 = sticker.file_sha256;
                }
            }
            self.revision = self.revision.wrapping_add(1);
            return;
        }
        self.stickers.insert(0, sticker);
        let has_local = |s: &SavedSticker| -> bool {
            if trust_local_paths {
                s.local_path.is_some()
            } else {
                s.has_local_file()
            }
        };
        while self.stickers.len() > MAX_STICKERS {
            if let Some(evict_idx) = self
                .stickers
                .iter()
                .rposition(|s| !s.is_favorite && !has_local(s))
                .or_else(|| self.stickers.iter().rposition(|s| !s.is_favorite))
            {
                self.stickers.remove(evict_idx);
            } else {
                self.stickers.pop();
            }
        }
        self.revision = self.revision.wrapping_add(1);
    }

    /// Relinks cached stickers that already have `.webp` files in `stickers_dir`.
    pub fn relink_local_stickers(&mut self, stickers_dir: &Path) -> usize {
        if !stickers_dir.exists() {
            return 0;
        }
        let mut relinked = 0usize;
        for s in &mut self.stickers {
            if s.has_local_file() {
                continue;
            }
            let by_filehash =
                stickers_dir.join(format!("{}.webp", safe_jid_filename(&s.filehash)));
            let matched = if by_filehash.exists()
                && fs::metadata(&by_filehash).map(|m| m.len() > 0).unwrap_or(false)
            {
                Some(by_filehash)
            } else if let Some(sha) = s.file_sha256.as_deref() {
                let by_sha = stickers_dir.join(format!("{}.webp", hex_hash(sha)));
                if by_sha.exists()
                    && fs::metadata(&by_sha).map(|m| m.len() > 0).unwrap_or(false)
                {
                    Some(by_sha)
                } else {
                    None
                }
            } else {
                None
            };
            if let Some(p) = matched {
                s.local_path = Some(p);
                s.downloading = false;
                relinked += 1;
            }
        }
        if relinked > 0 {
            self.revision = self.revision.wrapping_add(1);
        }
        relinked
    }

    pub fn remove_sticker(&mut self, filehash: &str) {
        let decoded = decode_base64_bytes(filehash);
        let before = self.stickers.len();
        self.stickers.retain(|s| {
            !sticker_matches_identity(s, filehash, decoded.as_deref(), None)
        });
        if self.stickers.len() != before {
            self.revision = self.revision.wrapping_add(1);
        }
    }

    pub fn set_sticker_local_path(&mut self, filehash: &str, path: Option<PathBuf>) {
        self.set_sticker_local_path_for_media(filehash, None, path);
    }

    pub fn set_sticker_local_path_for_media(
        &mut self,
        filehash: &str,
        sha256: Option<&[u8]>,
        path: Option<PathBuf>,
    ) {
        let decoded = if sha256.is_none() {
            decode_base64_bytes(filehash)
        } else {
            None
        };
        let target_sha = sha256.or(decoded.as_deref());
        let mut updated = false;
        for s in self
            .stickers
            .iter_mut()
            .filter(|s| sticker_matches_identity(s, filehash, target_sha, None))
        {
            s.downloading = false;
            if let Some(ref p) = path {
                s.local_path = Some(p.clone());
            }
            updated = true;
        }
        if updated {
            self.revision = self.revision.wrapping_add(1);
        }
    }

    pub fn is_sticker_favorited(&self, msg: &ChatMessage) -> bool {
        let Some(media) = &msg.media else {
            return false;
        };
        if media.kind != MediaKind::Sticker {
            return false;
        }
        let hash = media
            .file_sha256
            .as_ref()
            .map(|h| hex_hash(h))
            .unwrap_or_else(|| msg.id.clone());
        self.stickers.iter().any(|s| {
            s.is_favorite
                && sticker_matches_identity(
                    s,
                    &hash,
                    media.file_sha256.as_deref(),
                    media.local_path.as_deref(),
                )
        })
    }

    pub fn toggle_sticker_favorite_from_message(&mut self, msg: &ChatMessage) -> Option<bool> {
        let media = msg.media.as_ref()?;
        if media.kind != MediaKind::Sticker {
            return None;
        }
        let hash = media
            .file_sha256
            .as_ref()
            .map(|h| hex_hash(h))
            .unwrap_or_else(|| msg.id.clone());
        if let Some(idx) = self.stickers.iter().position(|s| {
            sticker_matches_identity(
                s,
                &hash,
                media.file_sha256.as_deref(),
                media.local_path.as_deref(),
            )
        }) {
            let new_val = !self.stickers[idx].is_favorite;
            self.stickers[idx].is_favorite = new_val;
            if self.stickers[idx].local_path.is_none() && media.local_path.is_some() {
                self.stickers[idx].local_path = media.local_path.clone();
            }
            if new_val && idx > 0 {
                let item = self.stickers.remove(idx);
                self.stickers.insert(0, item);
            }
            self.revision = self.revision.wrapping_add(1);
            return Some(new_val);
        }
        let stk = saved_sticker_from_message(msg, true)?;
        self.upsert_sticker(stk);
        Some(true)
    }

    pub fn set_sticker_favorite(&mut self, filehash: &str, is_favorite: bool) -> bool {
        let decoded = decode_base64_bytes(filehash);
        let Some(idx) = self
            .stickers
            .iter()
            .position(|s| sticker_matches_identity(s, filehash, decoded.as_deref(), None))
        else {
            return false;
        };
        self.stickers[idx].is_favorite = is_favorite;
        if is_favorite && idx > 0 {
            let item = self.stickers.remove(idx);
            self.stickers.insert(0, item);
        }
        self.revision = self.revision.wrapping_add(1);
        true
    }

    pub fn find_sticker(&self, filehash: &str) -> Option<SavedSticker> {
        let decoded = decode_base64_bytes(filehash);
        self.stickers
            .iter()
            .find(|s| sticker_matches_identity(s, filehash, decoded.as_deref(), None))
            .cloned()
    }

    pub fn find_sticker_for_message(&self, msg: &ChatMessage) -> Option<SavedSticker> {
        let media = msg.media.as_ref()?;
        if media.kind != MediaKind::Sticker {
            return None;
        }
        let hash = media
            .file_sha256
            .as_ref()
            .map(|h| hex_hash(h))
            .unwrap_or_else(|| msg.id.clone());
        self.stickers
            .iter()
            .find(|s| {
                sticker_matches_identity(
                    s,
                    &hash,
                    media.file_sha256.as_deref(),
                    media.local_path.as_deref(),
                )
            })
            .cloned()
    }

    pub fn delete_message_locally(&mut self, chat_jid: &str, msg_id: &str) {
        let key = self.canonical_chat_jid(chat_jid);
        let mut removed = false;
        let updated_latest = if let Some(list_arc) = self.messages.get_mut(&key) {
            let list = Arc::make_mut(list_arc);
            let before = list.len();
            list.retain(|m| m.id != msg_id);
            removed = list.len() != before;
            list.last().cloned()
        } else {
            None
        };
        if !removed && !msg_id.is_empty() && !msg_id.starts_with("tmp_") {
            let set = self.pending_deleted_for_me.entry(key.clone()).or_default();
            if set.len() < 200 {
                set.insert(msg_id.to_string());
            }
        }
        if let Some(chat) = self.chats.get_mut(&key) {
            if let Some(m) = updated_latest {
                chat.last_timestamp = m.timestamp;
                chat.last_message = message_snippet(&m);
                set_chat_last_sender(chat, &m);
            } else {
                chat.last_message.clear();
                chat.last_from_me = None;
                chat.last_sender_jid = None;
                chat.last_sender_name = None;
            }
        }
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn apply_reaction(
        &mut self,
        chat_jid: &str,
        target_msg_id: &str,
        sender_jid: &str,
        emoji: &str,
    ) {
        let key = self.canonical_chat_jid(chat_jid);
        let Some(list_arc) = self.messages.get_mut(&key) else {
            return;
        };
        let list = Arc::make_mut(list_arc);
        let Some(msg) = list.iter_mut().find(|m| m.id == target_msg_id) else {
            return;
        };
        let sender_key = strip_device_suffix(sender_jid);
        msg.reactions
            .retain(|(s, _)| strip_device_suffix(s) != sender_key);
        let trimmed = emoji.trim();
        if !trimmed.is_empty() {
            msg.reactions.push((sender_key, trimmed.to_string()));
        }
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn apply_edit(&mut self, chat_jid: &str, target_msg_id: &str, new_text: &str) {
        if new_text.trim().is_empty() {
            return;
        }
        let key = self.canonical_chat_jid(chat_jid);
        let mut refreshed_snippet = None;
        if let Some(list_arc) = self.messages.get_mut(&key) {
            let list = Arc::make_mut(list_arc);
            if let Some(idx) = list.iter().position(|m| m.id == target_msg_id) {
                list[idx].text = new_text.to_string();
                list[idx].edited = true;
                if idx + 1 == list.len() {
                    refreshed_snippet = Some(message_snippet(&list[idx]));
                }
            }
        }
        if let Some(snippet) = refreshed_snippet
            && let Some(chat) = self.chats.get_mut(&key)
        {
            chat.last_message = snippet;
        }
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn sync_sent_message_text(
        &mut self,
        chat_jid: &str,
        temp_id: &str,
        real_id: Option<&str>,
        new_text: &str,
    ) {
        let canon = self.canonical_chat_jid(chat_jid);
        let key = if self.messages.contains_key(&canon) {
            canon
        } else {
            chat_jid.to_string()
        };
        let mut refreshed_snippet = None;
        if let Some(list_arc) = self.messages.get_mut(&key) {
            let list = Arc::make_mut(list_arc);
            if let Some(idx) = list
                .iter()
                .position(|m| m.id == temp_id || real_id.is_some_and(|rid| m.id == rid))
            {
                list[idx].text = new_text.to_string();
                if idx + 1 == list.len() {
                    refreshed_snippet = Some(message_snippet(&list[idx]));
                }
            }
        }
        if let Some(snippet) = refreshed_snippet
            && let Some(chat) = self.chats.get_mut(&key)
        {
            chat.last_message = snippet;
        }
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn apply_revoke(&mut self, chat_jid: &str, target_msg_id: &str) {
        let key = self.canonical_chat_jid(chat_jid);
        let mut found = false;
        let mut refreshed_snippet = None;
        if let Some(list_arc) = self.messages.get_mut(&key) {
            let list = Arc::make_mut(list_arc);
            if let Some(idx) = list.iter().position(|m| m.id == target_msg_id) {
                found = true;
                list[idx].text = "Message deleted".to_string();
                list[idx].media = None;
                list[idx].deleted = true;
                if idx + 1 == list.len() {
                    refreshed_snippet = Some(message_snippet(&list[idx]));
                }
            }
        }
        if !found && !target_msg_id.is_empty() && !target_msg_id.starts_with("tmp_") {
            let set = self.pending_revoked_ids.entry(key.clone()).or_default();
            if set.len() < 200 {
                set.insert(target_msg_id.to_string());
            }
        }
        if let Some(snippet) = refreshed_snippet
            && let Some(chat) = self.chats.get_mut(&key)
        {
            chat.last_message = snippet;
        }
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn other_group_participants_count(&self, chat_jid: &str) -> Option<usize> {
        let key = self.canonical_chat_jid(chat_jid);
        let chat = self.chats.get(&key)?;
        if !chat.is_group && !key.ends_with("@g.us") {
            return None;
        }
        if chat.participants.is_empty() {
            return None;
        }
        let mut seen: HashSet<String> = HashSet::new();
        for p in &chat.participants {
            if self.is_own_chat(&p.jid)
                || p.phone_jid
                    .as_deref()
                    .is_some_and(|pn| self.is_own_chat(pn))
            {
                continue;
            }
            let raw = p.phone_jid.as_deref().unwrap_or(&p.jid);
            let canon = self.canonical_user_jid(raw);
            if !canon.is_empty() && !self.is_own_chat(&canon) {
                seen.insert(canon);
            }
        }
        Some(seen.len())
    }

    pub fn recompute_group_receipts_and_status(&mut self, chat_jid: &str, legacy_v2_fixup: bool) {
        let key = self.canonical_chat_jid(chat_jid);
        if !key.ends_with("@g.us") {
            return;
        }
        let other_count = self.other_group_participants_count(&key);
        let lid_map = &self.lid_to_pn;
        let own_pn = strip_device_suffix(&self.own_jid);
        let own_lid = strip_device_suffix(&self.own_lid);
        let Some(list_arc) = self.messages.get_mut(&key) else {
            return;
        };
        let list = Arc::make_mut(list_arc);
        let mut changed = false;
        for msg in list.iter_mut() {
            if !msg.from_me {
                continue;
            }
            if !msg.receipts.is_empty() {
                let before_len = msg.receipts.len();
                let orig = std::mem::take(&mut msg.receipts);
                merge_receipt_list(&mut msg.receipts, &orig, lid_map);
                msg.receipts.retain(|r| {
                    let c = canonical_with_map(lid_map, &r.user_jid);
                    !c.is_empty()
                        && !c.ends_with("@g.us")
                        && (own_pn.is_empty() || c != own_pn)
                        && (own_lid.is_empty() || c != own_lid)
                });
                if msg.receipts.len() != before_len {
                    changed = true;
                }
            }
            if other_count.is_some() {
                let next_st = compute_outgoing_group_status(
                    other_count,
                    &msg.receipts,
                    lid_map,
                    &own_pn,
                    &own_lid,
                    &msg.status,
                );
                if next_st != msg.status {
                    msg.status = next_st;
                    changed = true;
                }
            } else if legacy_v2_fixup && msg.receipts.is_empty() && msg.status == MessageStatus::Delivered {
                msg.status = MessageStatus::Sent;
                changed = true;
            }
        }
        if changed {
            self.revision = self.revision.wrapping_add(1);
        }
    }

    fn apply_receipt_to_chat(
        &mut self,
        target_chat_key: &str,
        msg_ids: &[String],
        status: &MessageStatus,
        actor_jid: Option<&str>,
        timestamp: i64,
        played: bool,
    ) -> HashSet<String> {
        let mut matched = HashSet::new();
        let is_group = target_chat_key.ends_with("@g.us");
        let mut actor = actor_jid
            .map(|a| self.canonical_user_jid(a))
            .filter(|a| !a.is_empty() && !a.ends_with("@g.us") && !self.is_own_chat(a));
        if !is_group && actor.is_none() && !self.is_own_chat(target_chat_key) {
            let peer = self.canonical_user_jid(target_chat_key);
            if !peer.is_empty() && !peer.ends_with("@g.us") {
                actor = Some(peer);
            }
        }
        let ts = if timestamp > 0 {
            timestamp
        } else {
            chrono::Utc::now().timestamp()
        };
        let other_count = if is_group {
            self.other_group_participants_count(target_chat_key)
        } else {
            None
        };
        let own_pn = strip_device_suffix(&self.own_jid);
        let own_lid = strip_device_suffix(&self.own_lid);
        let lid_map = &self.lid_to_pn;
        let Some(list_arc) = self.messages.get_mut(target_chat_key) else {
            return matched;
        };
        let list = Arc::make_mut(list_arc);
        let last_idx = list.len().saturating_sub(1);
        let new_rank = message_status_rank(status);
        let mut latest_snippet = None;
        let mut changed = false;
        let mut max_matched_ts: Option<i64> = None;

        let apply_actor_entry = |msg: &mut ChatMessage, ujid: &str| {
            let pos = msg
                .receipts
                .iter()
                .position(|r| canonical_with_map(lid_map, &r.user_jid) == ujid);
            let entry = match pos {
                Some(idx) => {
                    if msg.receipts[idx].user_jid != ujid {
                        msg.receipts[idx].user_jid = ujid.to_string();
                    }
                    &mut msg.receipts[idx]
                }
                None => {
                    msg.receipts.push(MessageReceipt {
                        user_jid: ujid.to_string(),
                        ..Default::default()
                    });
                    let last_idx = msg.receipts.len() - 1;
                    &mut msg.receipts[last_idx]
                }
            };
            if played {
                if entry.played_at.is_none_or(|old| ts < old) {
                    entry.played_at = Some(ts);
                }
                entry.read_at.get_or_insert(ts);
                entry.delivered_at.get_or_insert(ts);
            } else if matches!(status, MessageStatus::Read) {
                if entry.read_at.is_none_or(|old| ts < old) {
                    entry.read_at = Some(ts);
                }
                entry.delivered_at.get_or_insert(ts);
            } else if matches!(status, MessageStatus::Delivered)
                && entry.delivered_at.is_none_or(|old| ts < old)
            {
                entry.delivered_at = Some(ts);
            }
        };

        for (idx, msg) in list.iter_mut().enumerate() {
            if msg.from_me && msg_ids.iter().any(|id| id == &msg.id) {
                matched.insert(msg.id.clone());
                max_matched_ts = Some(max_matched_ts.map_or(msg.timestamp, |m| m.max(msg.timestamp)));
                if let Some(ref ujid) = actor {
                    apply_actor_entry(msg, ujid);
                    if played
                        && let Some(att) = msg.media.as_mut()
                        && att.view_once
                    {
                        att.view_once_opened = true;
                        if idx == last_idx {
                            latest_snippet = Some(message_snippet(msg));
                        }
                    }
                    changed = true;
                }
                if is_group {
                    let computed = compute_outgoing_group_status(
                        other_count,
                        &msg.receipts,
                        lid_map,
                        &own_pn,
                        &own_lid,
                        &msg.status,
                    );
                    if computed != msg.status {
                        msg.status = computed;
                        changed = true;
                    }
                } else if new_rank > message_status_rank(&msg.status) {
                    msg.status = status.clone();
                    changed = true;
                }
            }
        }

        // Cumulative DM promotion: if a newer DM message is Delivered or Read,
        // promote any earlier Sent/Delivered outgoing messages in the same DM chat.
        if !is_group
            && new_rank >= message_status_rank(&MessageStatus::Delivered)
            && let Some(cutoff_ts) = max_matched_ts
        {
            for msg in list.iter_mut() {
                if msg.from_me
                    && !msg.id.starts_with("tmp_")
                    && msg.timestamp <= cutoff_ts
                    && message_status_rank(&msg.status) < new_rank
                {
                    if let Some(ref ujid) = actor {
                        apply_actor_entry(msg, ujid);
                    }
                    msg.status = status.clone();
                    changed = true;
                }
            }
        }

        if let Some(snippet) = latest_snippet
            && let Some(chat) = self.chats.get_mut(target_chat_key)
        {
            chat.last_message = snippet;
        }
        if changed {
            self.revision = self.revision.wrapping_add(1);
        }
        matched
    }

    fn apply_receipt_internal(
        &mut self,
        chat_jid: &str,
        msg_ids: &[String],
        status: MessageStatus,
        actor_jid: Option<&str>,
        timestamp: i64,
        played: bool,
        allow_buffer: bool,
    ) {
        let chat_key = self.canonical_chat_jid(chat_jid);
        let mut matched = self.apply_receipt_to_chat(
            &chat_key,
            msg_ids,
            &status,
            actor_jid,
            timestamp,
            played,
        );

        for id in msg_ids {
            if matched.contains(id) {
                continue;
            }
            let found_chat = self.messages.iter().find_map(|(c_jid, msgs)| {
                msgs.iter()
                    .any(|m| m.from_me && m.id == *id)
                    .then(|| c_jid.clone())
            });
            if let Some(other_chat) = found_chat {
                let sub = self.apply_receipt_to_chat(
                    &other_chat,
                    std::slice::from_ref(id),
                    &status,
                    actor_jid,
                    timestamp,
                    played,
                );
                matched.extend(sub);
            }
        }

        if allow_buffer {
            let actor_owned = actor_jid.map(|a| self.canonical_user_jid(a));
            let new_rank = message_status_rank(&status);
            for id in msg_ids {
                if matched.contains(id) || id.is_empty() || id.starts_with("tmp_") {
                    continue;
                }
                if let Some(existing) = self
                    .pending_receipts
                    .iter_mut()
                    .find(|p| p.msg_id == *id && p.actor_jid == actor_owned)
                {
                    if new_rank > message_status_rank(&existing.status) {
                        existing.status = status.clone();
                    }
                    if timestamp > 0 && (existing.timestamp <= 0 || timestamp < existing.timestamp) {
                        existing.timestamp = timestamp;
                    }
                    existing.played |= played;
                } else {
                    self.pending_receipts.push(PendingReceipt {
                        chat_jid: chat_key.clone(),
                        msg_id: id.clone(),
                        status: status.clone(),
                        actor_jid: actor_owned.clone(),
                        timestamp,
                        played,
                    });
                    if self.pending_receipts.len() > 256 {
                        self.pending_receipts.remove(0);
                    }
                }
            }
        }
    }

    fn drain_pending_receipts_for(&mut self, chat_jid: &str, msg_id: &str) {
        if self.pending_receipts.is_empty() || msg_id.is_empty() || msg_id.starts_with("tmp_") {
            return;
        }
        let mut drained = Vec::new();
        let mut idx = 0usize;
        while idx < self.pending_receipts.len() {
            if self.pending_receipts[idx].msg_id == msg_id {
                drained.push(self.pending_receipts.remove(idx));
            } else {
                idx += 1;
            }
        }
        for pr in drained {
            let target = if pr.chat_jid.is_empty() {
                chat_jid
            } else {
                pr.chat_jid.as_str()
            };
            self.apply_receipt_internal(
                target,
                std::slice::from_ref(&pr.msg_id),
                pr.status,
                pr.actor_jid.as_deref(),
                pr.timestamp,
                pr.played,
                false,
            );
        }
    }

    pub fn apply_receipt(
        &mut self,
        chat_jid: &str,
        msg_ids: &[String],
        status: MessageStatus,
        actor_jid: Option<&str>,
        timestamp: i64,
        played: bool,
    ) {
        self.apply_receipt_internal(chat_jid, msg_ids, status, actor_jid, timestamp, played, true);
    }

    pub fn mark_view_once_opened(&mut self, chat_jid: &str, msg_ids: &[String]) {
        if msg_ids.is_empty() {
            return;
        }
        let chat_key = self.canonical_chat_jid(chat_jid);
        let mut latest_snippet = None;
        let Some(list_arc) = self.messages.get_mut(&chat_key) else {
            return;
        };
        let list = Arc::make_mut(list_arc);
        let last_idx = list.len().saturating_sub(1);
        let mut changed = false;
        for (idx, msg) in list.iter_mut().enumerate() {
            if msg_ids.iter().any(|id| id == &msg.id)
                && let Some(att) = msg.media.as_mut()
                && att.view_once
            {
                att.view_once_opened = true;
                att.direct_path = None;
                att.media_key = None;
                att.file_sha256 = None;
                att.file_enc_sha256 = None;
                att.local_path = None;
                att.thumbnail_path = None;
                changed = true;
                if idx == last_idx {
                    latest_snippet = Some(message_snippet(msg));
                }
            }
        }
        if let Some(snippet) = latest_snippet
            && let Some(chat) = self.chats.get_mut(&chat_key)
        {
            chat.last_message = snippet;
        }
        if changed {
            self.revision = self.revision.wrapping_add(1);
        }
    }

    pub fn set_poll_meta(
        &mut self,
        chat_jid: &str,
        msg_id: &str,
        creator_jid: String,
        secret: Vec<u8>,
    ) {
        let chat_key = self.canonical_chat_jid(chat_jid);
        let Some(list_arc) = self.messages.get_mut(&chat_key) else {
            return;
        };
        let list = Arc::make_mut(list_arc);
        for msg in list.iter_mut() {
            if msg.id == msg_id
                && let Some(poll) = msg.poll.as_mut()
            {
                if poll.creator_jid.is_empty() && !creator_jid.is_empty() {
                    poll.creator_jid = creator_jid.clone();
                }
                if poll.message_secret.is_none() && !secret.is_empty() {
                    poll.message_secret = Some(secret.clone());
                }
                self.revision = self.revision.wrapping_add(1);
                break;
            }
        }
    }

    pub fn apply_poll_vote(
        &mut self,
        chat_jid: &str,
        poll_msg_id: &str,
        voter_jid: &str,
        selected_options: Vec<String>,
    ) {
        let chat_key = self.canonical_chat_jid(chat_jid);
        let voter_key = self.canonical_chat_jid(voter_jid);
        let Some(list_arc) = self.messages.get_mut(&chat_key) else {
            return;
        };
        let list = Arc::make_mut(list_arc);
        for msg in list.iter_mut() {
            if msg.id == poll_msg_id
                && let Some(poll) = msg.poll.as_mut()
            {
                if selected_options.is_empty() {
                    poll.votes.remove(&voter_key);
                } else {
                    poll.votes.insert(voter_key, selected_options);
                }
                self.revision = self.revision.wrapping_add(1);
                break;
            }
        }
    }

    pub fn apply_groups_metadata_sync(
        &mut self,
        group_subjects: Vec<(String, String)>,
        community_parent_jids: Vec<String>,
    ) {
        let mut changed = false;
        for pjid in community_parent_jids {
            let canon = self.canonical_chat_jid(&pjid);
            if self.chats.remove(&canon).is_some() {
                changed = true;
            }
            if self.messages.remove(&canon).is_some() {
                changed = true;
            }
            self.clear_chat_flag_records(&canon);
            if pjid != canon {
                if self.chats.remove(&pjid).is_some() {
                    changed = true;
                }
                if self.messages.remove(&pjid).is_some() {
                    changed = true;
                }
                self.clear_chat_flag_records(&pjid);
            }
        }
        for (gjid, subject) in group_subjects {
            let canon = self.canonical_chat_jid(&gjid);
            if let Some(existing) = self.chats.get_mut(&canon)
                && is_meaningful_name(&subject, &canon)
                && existing.name != subject
            {
                existing.name = subject;
                changed = true;
            }
        }
        if changed {
            self.revision = self.revision.wrapping_add(1);
        }
    }

    fn next_pin_timestamp(&self) -> i64 {
        let max_chat_pin = self.chats.values().map(|c| c.pinned_at).max().unwrap_or(0);
        let max_flag_pin = self
            .appstate_pin_timestamps
            .values()
            .copied()
            .max()
            .unwrap_or(0);
        let now = chrono::Utc::now().timestamp();
        now.max(max_chat_pin.max(max_flag_pin).saturating_add(1))
    }

    /// Enforces WhatsApp's maximum of `MAX_PINNED_CHATS` (3) non-archived pinned chats,
    /// evicting the oldest-pinned chat(s) first and returning their canonical JIDs.
    pub fn enforce_pinned_limit(&mut self, protected_jid: Option<&str>) -> Vec<String> {
        let mut pinned: Vec<(String, i64, i64)> = self
            .chats
            .iter()
            .filter(|(_, c)| c.pinned && !c.archived)
            .map(|(jid, c)| (jid.clone(), c.pinned_at, c.last_timestamp))
            .collect();
        if pinned.len() <= MAX_PINNED_CHATS {
            return Vec::new();
        }
        let excess = pinned.len() - MAX_PINNED_CHATS;
        pinned.retain(|(jid, _, _)| protected_jid != Some(jid.as_str()));
        pinned.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.2.cmp(&b.2)).then_with(|| a.0.cmp(&b.0)));

        let mut evicted = Vec::with_capacity(excess.min(pinned.len()));
        for (jid, _, _) in pinned.into_iter().take(excess) {
            if let Some(chat) = self.chats.get_mut(&jid) {
                chat.pinned = false;
                chat.pinned_at = 0;
            }
            self.appstate_pins.insert(jid.clone(), false);
            self.appstate_pin_timestamps.remove(&jid);
            if let Some(ref mut trk) = self.snapshot_reconcile {
                trk.pins.remove(&jid);
            }
            evicted.push(jid);
        }
        if !evicted.is_empty() {
            self.revision = self.revision.wrapping_add(1);
        }
        evicted
    }

    pub fn set_pinned(&mut self, chat_jid: &str, pinned: bool) {
        self.set_pinned_at(chat_jid, pinned, 0);
    }

    pub fn set_pinned_at(&mut self, chat_jid: &str, pinned: bool, pinned_at: i64) {
        let key = self.canonical_chat_jid(chat_jid);
        let ts = if pinned {
            if pinned_at > 0 {
                pinned_at
            } else {
                self.next_pin_timestamp()
            }
        } else {
            0
        };
        if let Some(ref mut trk) = self.snapshot_reconcile {
            if pinned {
                trk.pins.insert(key.clone());
            } else {
                trk.pins.remove(&key);
            }
        }
        self.appstate_pins.insert(key.clone(), pinned);
        if pinned {
            self.appstate_pin_timestamps.insert(key.clone(), ts);
        } else {
            self.appstate_pin_timestamps.remove(&key);
        }
        if let Some(chat) = self.chats.get_mut(&key) {
            chat.pinned = pinned;
            chat.pinned_at = ts;
        }
        if pinned && self.snapshot_reconcile.is_none() {
            self.enforce_pinned_limit(Some(&key));
        }
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn set_muted(&mut self, chat_jid: &str, muted: bool) {
        let key = self.canonical_chat_jid(chat_jid);
        if muted
            && let Some(ref mut trk) = self.snapshot_reconcile
        {
            trk.mutes.insert(key.clone());
        }
        self.appstate_mutes.insert(key.clone(), muted);
        if let Some(chat) = self.chats.get_mut(&key) {
            chat.muted = muted;
        }
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn set_archived(&mut self, chat_jid: &str, archived: bool) {
        let key = self.canonical_chat_jid(chat_jid);
        if archived
            && let Some(ref mut trk) = self.snapshot_reconcile
        {
            trk.archives.insert(key.clone());
        }
        self.appstate_pin_timestamps
            .retain(|k, _| k != "status@broadcast" && !k.ends_with("@newsletter"));
        self.pending_archives.remove(&key);
        self.appstate_archives.insert(key.clone(), archived);
        if let Some(chat) = self.chats.get_mut(&key) {
            chat.archived = archived;
        }
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn toggle_archived(&mut self, chat_jid: &str) -> bool {
        let key = self.canonical_chat_jid(chat_jid);
        if let Some(chat) = self.chats.get_mut(&key) {
            chat.archived = !chat.archived;
            let a = chat.archived;
            if a
                && let Some(ref mut trk) = self.snapshot_reconcile
            {
                trk.archives.insert(key.clone());
            }
            self.appstate_pin_timestamps
            .retain(|k, _| k != "status@broadcast" && !k.ends_with("@newsletter"));
        self.pending_archives.remove(&key);
            self.appstate_archives.insert(key, a);
            self.revision = self.revision.wrapping_add(1);
            return a;
        }
        false
    }

    pub fn set_blocked(&mut self, chat_jid: &str, blocked: bool) {
        let key = self.canonical_chat_jid(chat_jid);
        if let Some(chat) = self.chats.get_mut(&key) {
            chat.blocked = blocked;
            self.revision = self.revision.wrapping_add(1);
        }
    }

    pub fn upsert_call_log(&mut self, mut entry: CallLogEntry) {
        if entry.call_id.is_empty() {
            return;
        }
        entry.peer_jid = self.canonical_chat_jid(&entry.peer_jid);
        if let Some(existing) = self
            .call_logs
            .iter_mut()
            .find(|c| c.call_id == entry.call_id)
        {
            if is_ephemeral_call_room_jid(&entry.peer_jid)
                && !is_ephemeral_call_room_jid(&existing.peer_jid)
            {
                entry.peer_jid = existing.peer_jid.clone();
            }
            if entry.duration_secs.is_none() {
                entry.duration_secs = existing.duration_secs;
            }
            *existing = entry;
        } else {
            self.call_logs.push(entry);
        }
        self.call_logs
            .sort_by(|a, b| b.timestamp.cmp(&a.timestamp).then_with(|| a.call_id.cmp(&b.call_id)));
        if self.call_logs.len() > 200 {
            self.call_logs.truncate(200);
        }
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn remove_call_log(&mut self, call_id: &str) -> bool {
        let before = self.call_logs.len();
        self.call_logs.retain(|c| c.call_id != call_id);
        let removed = self.call_logs.len() != before;
        if removed {
            self.revision = self.revision.wrapping_add(1);
        }
        removed
    }

    pub fn clear_call_logs(&mut self) {
        if !self.call_logs.is_empty() {
            self.call_logs.clear();
            self.revision = self.revision.wrapping_add(1);
        }
    }

    pub fn filtered_call_log_indices(&self, query: &str, missed_only: bool) -> Vec<usize> {
        let q = query.trim().to_lowercase();
        let match_video = !q.is_empty() && contains_case_insensitive("video", &q);
        let match_voice = !q.is_empty() && contains_case_insensitive("voice", &q);
        self.call_logs
            .iter()
            .enumerate()
            .filter_map(|(i, c)| {
                if missed_only && (c.from_me || !c.outcome.eq_ignore_ascii_case("Missed")) {
                    return None;
                }
                if q.is_empty()
                    || contains_case_insensitive(&c.peer_jid, &q)
                    || contains_case_insensitive(&c.outcome, &q)
                    || (c.is_video && match_video)
                    || (!c.is_video && match_voice)
                    || contains_case_insensitive(&self.display_name(&c.peer_jid), &q)
                {
                    Some(i)
                } else {
                    None
                }
            })
            .collect()
    }

    #[cfg(test)]
    pub fn filtered_call_logs(&self, query: &str, missed_only: bool) -> Vec<&CallLogEntry> {
        self.filtered_call_log_indices(query, missed_only)
            .into_iter()
            .filter_map(|i| self.call_logs.get(i))
            .collect()
    }

    pub fn toggle_pin(&mut self, chat_jid: &str) -> (bool, Vec<String>) {
        let key = self.canonical_chat_jid(chat_jid);
        let Some(was_pinned) = self.chats.get(&key).map(|c| c.pinned) else {
            return (false, Vec::new());
        };
        if !was_pinned {
            let ts = self.next_pin_timestamp();
            if let Some(chat) = self.chats.get_mut(&key) {
                chat.pinned = true;
                chat.pinned_at = ts;
            }
            if let Some(ref mut trk) = self.snapshot_reconcile {
                trk.pins.insert(key.clone());
            }
            self.appstate_pins.insert(key.clone(), true);
            self.appstate_pin_timestamps.insert(key.clone(), ts);
            let evicted = self.enforce_pinned_limit(Some(&key));
            self.revision = self.revision.wrapping_add(1);
            (true, evicted)
        } else {
            if let Some(chat) = self.chats.get_mut(&key) {
                chat.pinned = false;
                chat.pinned_at = 0;
            }
            if let Some(ref mut trk) = self.snapshot_reconcile {
                trk.pins.remove(&key);
            }
            self.appstate_pins.insert(key.clone(), false);
            self.appstate_pin_timestamps.remove(&key);
            self.revision = self.revision.wrapping_add(1);
            (false, Vec::new())
        }
    }

    pub fn toggle_chat_mute(&mut self, chat_jid: &str) -> bool {
        let key = self.canonical_chat_jid(chat_jid);
        if let Some(chat) = self.chats.get_mut(&key) {
            chat.muted = !chat.muted;
            let m = chat.muted;
            if m
                && let Some(ref mut trk) = self.snapshot_reconcile
            {
                trk.mutes.insert(key.clone());
            }
            self.appstate_mutes.insert(key, m);
            self.revision = self.revision.wrapping_add(1);
            return m;
        }
        false
    }

    pub fn replace_temp_message(
        &mut self,
        chat_jid: &str,
        temp_id: &str,
        real_id: Option<String>,
        error: Option<String>,
    ) {
        let canon = self.canonical_chat_jid(chat_jid);
        let key = if self.messages.contains_key(&canon) {
            canon
        } else {
            chat_jid.to_string()
        };
        let key_copy = key.clone();
        let drain_real_id = if error.is_none() {
            real_id.clone()
        } else {
            None
        };
        let mut applied_real_id = false;
        if let Some(list_arc) = self.messages.get_mut(&key) {
            let list = Arc::make_mut(list_arc);
            if let Some(tmp_idx) = list.iter().position(|m| m.id == temp_id) {
            if let Some(err) = error {
                list[tmp_idx].status = MessageStatus::Failed(err);
            } else if let Some(id) = real_id {
                applied_real_id = true;
                if let Some(real_idx) = list.iter().position(|m| m.id == id && m.id != temp_id) {
                    let tmp_msg = list.remove(tmp_idx);
                    let adj_idx = if tmp_idx < real_idx {
                        real_idx - 1
                    } else {
                        real_idx
                    };
                    if let Some(real_msg) = list.get_mut(adj_idx) {
                        match (real_msg.media.as_mut(), tmp_msg.media) {
                            (Some(dst_m), Some(src_m)) => {
                                if dst_m.local_path.is_none() && src_m.local_path.is_some() {
                                    dst_m.local_path = src_m.local_path;
                                }
                                if dst_m.thumbnail_path.is_none() && src_m.thumbnail_path.is_some() {
                                    dst_m.thumbnail_path = src_m.thumbnail_path;
                                }
                                if dst_m.page_count.is_none() && src_m.page_count.is_some() {
                                    dst_m.page_count = src_m.page_count;
                                }
                            }
                            (None, Some(src_m)) => {
                                real_msg.media = Some(src_m);
                            }
                            _ => {}
                        }
                        if message_status_rank(&real_msg.status)
                            < message_status_rank(&MessageStatus::Sent)
                        {
                            real_msg.status = MessageStatus::Sent;
                        }
                    }
                } else {
                    list[tmp_idx].id = id;
                    if message_status_rank(&list[tmp_idx].status)
                        < message_status_rank(&MessageStatus::Sent)
                    {
                        list[tmp_idx].status = MessageStatus::Sent;
                    }
                }
            } else if message_status_rank(&list[tmp_idx].status)
                < message_status_rank(&MessageStatus::Sent)
            {
                list[tmp_idx].status = MessageStatus::Sent;
            }
            self.revision = self.revision.wrapping_add(1);
            }
        }
        if applied_real_id && let Some(rid) = drain_real_id {
            self.drain_pending_receipts_for(&key_copy, &rid);
        }
    }

    pub fn set_media_local_path(&mut self, chat_jid: &str, msg_id: &str, path: Option<PathBuf>) {
        let key = self.canonical_chat_jid(chat_jid);
        let mut sticker_update: Option<(String, Option<Vec<u8>>, PathBuf)> = None;
        if let Some(list_arc) = self.messages.get_mut(&key) {
            let list = Arc::make_mut(list_arc);
            if let Some(msg) = list.iter_mut().find(|m| m.id == msg_id)
                && let Some(media) = msg.media.as_mut()
            {
                media.downloading = false;
                if let Some(ref p) = path {
                    media.local_path = Some(p.clone());
                    if media.kind == MediaKind::Sticker {
                        let hash = media
                            .file_sha256
                            .as_ref()
                            .map(|h| hex_hash(h))
                            .unwrap_or_else(|| msg.id.clone());
                        sticker_update = Some((hash, media.file_sha256.clone(), p.clone()));
                    }
                }
            }
        }
        if let Some((hash, sha, p)) = sticker_update {
            self.set_sticker_local_path_for_media(&hash, sha.as_deref(), Some(p));
        }
    }

    pub fn mark_chat_read(&mut self, chat_jid: &str) {
        let key = self.canonical_chat_jid(chat_jid);
        if let Some(chat) = self.chats.get_mut(&key) {
            chat.unread_count = 0;
            self.revision = self.revision.wrapping_add(1);
        }
    }

    pub fn mark_chat_unread(&mut self, chat_jid: &str) {
        let key = self.canonical_chat_jid(chat_jid);
        if let Some(chat) = self.chats.get_mut(&key) {
            chat.unread_count = chat.unread_count.max(1);
            self.revision = self.revision.wrapping_add(1);
        }
    }

    pub fn set_message_starred(&mut self, chat_jid: &str, msg_id: &str, starred: bool) {
        let key = self.canonical_chat_jid(chat_jid);
        if let Some(list_arc) = self.messages.get_mut(&key) {
            let list = Arc::make_mut(list_arc);
            if let Some(msg) = list.iter_mut().find(|m| m.id == msg_id) {
                msg.starred = starred;
                self.revision = self.revision.wrapping_add(1);
            }
        }
    }

    pub fn toggle_message_starred(&mut self, chat_jid: &str, msg_id: &str) -> bool {
        let key = self.canonical_chat_jid(chat_jid);
        if let Some(list_arc) = self.messages.get_mut(&key) {
            let list = Arc::make_mut(list_arc);
            if let Some(msg) = list.iter_mut().find(|m| m.id == msg_id) {
                msg.starred = !msg.starred;
                let s = msg.starred;
                self.revision = self.revision.wrapping_add(1);
                return s;
            }
        }
        false
    }

    pub fn clear_chat_messages(&mut self, chat_jid: &str) {
        self.clear_chat_messages_range(chat_jid, None, true);
    }

    pub fn clear_chat_messages_range(
        &mut self,
        chat_jid: &str,
        range_ts: Option<i64>,
        delete_starred: bool,
    ) {
        let key = self.canonical_chat_jid(chat_jid);
        let rt = range_ts.filter(|&v| v > 0);
        let latest = if let Some(list_arc) = self.messages.get_mut(&key) {
            let list = Arc::make_mut(list_arc);
            match rt {
                Some(cutoff) => {
                    list.retain(|m| m.timestamp > cutoff || (m.starred && !delete_starred));
                }
                None => {
                    if delete_starred {
                        list.clear();
                    } else {
                        list.retain(|m| m.starred);
                    }
                }
            }
            list.last().cloned()
        } else {
            None
        };
        if let Some(chat) = self.chats.get_mut(&key) {
            if let Some(ref m) = latest {
                chat.last_message = message_snippet(m);
                chat.last_timestamp = chat.last_timestamp.max(m.timestamp);
                set_chat_last_sender(chat, m);
            } else {
                chat.last_message.clear();
                chat.last_from_me = None;
                chat.last_sender_jid = None;
                chat.last_sender_name = None;
            }
            if rt.is_none_or(|cutoff| chat.last_timestamp <= cutoff) {
                chat.unread_count = 0;
            }
        }
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn delete_chat_locally(&mut self, chat_jid: &str) {
        let key = self.canonical_chat_jid(chat_jid);
        self.chats.remove(&key);
        self.messages.remove(&key);
        self.clear_chat_flag_records(&key);
        if key != chat_jid {
            self.chats.remove(chat_jid);
            self.messages.remove(chat_jid);
            self.clear_chat_flag_records(chat_jid);
        }
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn delete_chat_range(&mut self, chat_jid: &str, range_ts: Option<i64>) -> bool {
        let key = self.canonical_chat_jid(chat_jid);
        let Some(cutoff) = range_ts.filter(|&v| v > 0) else {
            self.delete_chat_locally(chat_jid);
            return true;
        };
        let chat_last_ts = self.chats.get(&key).map(|c| c.last_timestamp).unwrap_or(0);
        if chat_last_ts > cutoff {
            if let Some(list_arc) = self.messages.get_mut(&key) {
                Arc::make_mut(list_arc).retain(|m| m.timestamp > cutoff);
            }
            let latest = self.messages.get(&key).and_then(|l| l.last()).cloned();
            if let Some(chat) = self.chats.get_mut(&key)
                && let Some(ref m) = latest
            {
                chat.last_message = message_snippet(m);
                chat.last_timestamp = m.timestamp;
                set_chat_last_sender(chat, m);
            }
            self.revision = self.revision.wrapping_add(1);
            return false;
        }
        self.delete_chat_locally(chat_jid);
        true
    }

    pub fn apply_read_state_sync(
        &mut self,
        chat_jid: &str,
        read: bool,
        range_ts: Option<i64>,
        from_full_sync: bool,
    ) {
        let key = self.canonical_chat_jid(chat_jid);
        let wm_ts = range_ts
            .filter(|&v| v > 0)
            .or_else(|| self.chats.get(&key).map(|c| c.last_timestamp).filter(|&v| v > 0));
        if read && let Some(t) = wm_ts {
            let entry = self.appstate_read_watermarks.entry(key.clone()).or_insert(0);
            *entry = (*entry).max(t);
        }
        if let Some(chat) = self.chats.get_mut(&key) {
            if from_full_sync
                && let Some(rt) = range_ts.filter(|&v| v > 0)
                && chat.last_timestamp > rt
            {
                return;
            }
            if read {
                chat.unread_count = 0;
            } else {
                chat.unread_count = chat.unread_count.max(1);
            }
            self.pending_read_states.remove(&key);
            self.revision = self.revision.wrapping_add(1);
        } else if !read || range_ts.is_none() {
            self.pending_read_states
                .insert(key, (read, range_ts, from_full_sync));
        }
    }

    pub fn apply_archive_sync(
        &mut self,
        chat_jid: &str,
        archived: bool,
        range_ts: Option<i64>,
        from_full_sync: bool,
    ) {
        let key = self.canonical_chat_jid(chat_jid);
        if let Some(chat) = self.chats.get_mut(&key) {
            if archived
                && from_full_sync
                && !self.keep_chats_archived
                && let Some(rt) = range_ts.filter(|&v| v > 0)
                && chat.last_timestamp > rt
            {
                return;
            }
            if archived
                && let Some(ref mut trk) = self.snapshot_reconcile
            {
                trk.archives.insert(key.clone());
            }
            chat.archived = archived;
            self.appstate_pin_timestamps
            .retain(|k, _| k != "status@broadcast" && !k.ends_with("@newsletter"));
        self.pending_archives.remove(&key);
            self.appstate_archives.insert(key, archived);
            self.revision = self.revision.wrapping_add(1);
        } else {
            if archived
                && let Some(ref mut trk) = self.snapshot_reconcile
            {
                trk.archives.insert(key.clone());
            }
            self.appstate_archives.remove(&key);
            self.appstate_pin_timestamps
            .retain(|k, _| k != "status@broadcast" && !k.ends_with("@newsletter"));
        self.pending_archives.insert(
                key,
                PendingArchiveSync {
                    archived,
                    range_ts,
                    from_full_sync,
                },
            );
            self.revision = self.revision.wrapping_add(1);
        }
    }

    /// Starts tracking pins/mutes/archives seen during a full AppState Snapshot replay.
    pub fn begin_appstate_snapshot(&mut self) {
        self.snapshot_reconcile = Some(SnapshotReconcileTracker::default());
    }

    /// Clears stale local pin/mute/archive flags absent from a completed full AppState Snapshot.
    pub fn finish_appstate_snapshot(&mut self, flags_complete: bool) {
        let Some(trk) = self.snapshot_reconcile.take() else {
            return;
        };
        if !flags_complete {
            return;
        }
        let mut changed = false;
        let keys: Vec<String> = self.chats.keys().cloned().collect();
        for key in keys {
            if let Some(chat) = self.chats.get_mut(&key) {
                if chat.pinned && !trk.pins.contains(&key) {
                    chat.pinned = false;
                    chat.pinned_at = 0;
                    self.appstate_pins.insert(key.clone(), false);
                    self.appstate_pin_timestamps.remove(&key);
                    changed = true;
                }
                if chat.muted && !trk.mutes.contains(&key) {
                    chat.muted = false;
                    self.appstate_mutes.insert(key.clone(), false);
                    changed = true;
                }
                if chat.archived && !trk.archives.contains(&key) {
                    chat.archived = false;
                    self.appstate_archives.insert(key.clone(), false);
                    changed = true;
                }
            }
        }
        self.appstate_pins.retain(|k, v| !*v || trk.pins.contains(k));
        self.appstate_pin_timestamps
            .retain(|k, _| trk.pins.contains(k));
        self.appstate_mutes.retain(|k, v| !*v || trk.mutes.contains(k));
        self.appstate_archives.retain(|k, v| !*v || trk.archives.contains(k));
        if !self.enforce_pinned_limit(None).is_empty() {
            changed = true;
        }
        if changed {
            self.revision = self.revision.wrapping_add(1);
        }
    }

    /// Reconciles every chat summary's snippet, timestamp, sender attribution, and flags from stored messages.
    pub fn reconcile_chat_list_summaries(&mut self) {
        let mut changed = false;
        let jids: Vec<String> = self.chats.keys().cloned().collect();
        for jid in jids {
            let newest = self
                .messages
                .get(&jid)
                .and_then(|list| list.last())
                .cloned();
            if let Some(chat) = self.chats.get_mut(&jid)
                && let Some(ref m) = newest
                && (m.timestamp >= chat.last_timestamp
                    || chat.last_message.trim().is_empty()
                    || chat.last_message == "[Message]")
            {
                let snippet = message_snippet(m);
                let next_ts = chat.last_timestamp.max(m.timestamp);
                if chat.last_timestamp != next_ts
                    || chat.last_message != snippet
                    || chat.last_from_me != Some(m.from_me)
                {
                    chat.last_timestamp = next_ts;
                    chat.last_message = snippet;
                    set_chat_last_sender(chat, m);
                    changed = true;
                }
            }
            self.apply_authoritative_chat_flags(&jid);
        }
        if changed {
            self.revision = self.revision.wrapping_add(1);
        }
    }

    pub fn apply_profile_update(&mut self, chat_jid: &str, upd: &ChatProfileUpdate) {
        if let Some(pn) = upd.resolved_pn.as_deref() {
            self.upsert_lid_mapping(chat_jid, pn);
        }
        let canon = self.canonical_chat_jid(chat_jid);
        if let Some(members) = &upd.participants {
            let pairs: Vec<(String, String)> = members
                .iter()
                .filter_map(|m| {
                    if m.jid.ends_with("@lid")
                        && let Some(ref pn) = m.phone_jid
                        && pn.ends_with("@s.whatsapp.net")
                    {
                        Some((m.jid.clone(), pn.clone()))
                    } else {
                        None
                    }
                })
                .collect();
            for (l, p) in pairs {
                self.upsert_lid_mapping(&l, &p);
            }
        }
        if let Some(name) = upd.display_name.as_deref() {
            if canon.ends_with("@g.us") {
                if let Some(chat) = self.chats.get_mut(&canon)
                    && is_meaningful_name(name, &canon)
                {
                    chat.name = name.to_string();
                }
            } else if is_meaningful_name(name, &canon) {
                self.upsert_push_name(&canon, name);
            }
        }
        let had_participants = upd.participants.is_some();
        if let Some(about_str) = upd.about.as_deref()
            && !canon.ends_with("@g.us")
        {
            let trimmed = about_str.trim();
            if trimmed.is_empty() {
                self.contact_abouts.remove(&canon);
            } else {
                self.contact_abouts.insert(canon.clone(), trimmed.to_string());
            }
        }
        if let Some(chat) = self.chats.get_mut(&canon) {
            if upd.about.is_some() {
                chat.about = upd.about.clone();
            }
            if let Some(blocked) = upd.blocked {
                chat.blocked = blocked;
            }
            if upd.group_desc.is_some() {
                chat.group_desc = upd.group_desc.clone();
            }
            if upd.group_created_at.is_some() {
                chat.group_created_at = upd.group_created_at;
            }
            if let Some(locked) = upd.group_locked {
                chat.group_locked = locked;
            }
            if let Some(ann) = upd.group_announcement {
                chat.group_announcement = ann;
            }
            if let Some(members) = &upd.participants {
                chat.participants = members.clone();
            }
        }
        if had_participants && canon.ends_with("@g.us") {
            self.recompute_group_receipts_and_status(&canon, false);
        }
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn pinned_chats(&self) -> Vec<&ChatSummary> {
        let mut items: Vec<&ChatSummary> = self
            .chats
            .values()
            .filter(|c| c.pinned && !c.archived)
            .collect();
        items.sort_by(|a, b| {
            b.last_timestamp
                .cmp(&a.last_timestamp)
                .then_with(|| b.pinned_at.cmp(&a.pinned_at))
                .then_with(|| a.name.cmp(&b.name))
        });
        items.truncate(MAX_PINNED_CHATS);
        items
    }

    pub fn filtered_chats(&self, query: &str, filter: SidebarFilter) -> Vec<&ChatSummary> {
        let q = query.trim().to_lowercase();
        let mut items: Vec<&ChatSummary> = self
            .chats
            .values()
            .filter(|c| {
                if c.jid == "status@broadcast"
                    || c.jid.ends_with("@newsletter")
                    || self.communities.contains_key(&c.jid)
                {
                    return false;
                }
                let matches_filter = match filter {
                    SidebarFilter::All => !c.archived || !q.is_empty(),
                    SidebarFilter::Unread => !c.archived && c.unread_count > 0,
                    SidebarFilter::Groups => !c.archived && c.is_group,
                    SidebarFilter::Communities
                    | SidebarFilter::Status
                    | SidebarFilter::Calls => false,
                    SidebarFilter::Archived => c.archived,
                };
                if !matches_filter {
                    return false;
                }
                q.is_empty()
                    || contains_case_insensitive(&c.name, &q)
                    || contains_case_insensitive(&c.jid, &q)
                    || contains_case_insensitive(&c.last_message, &q)
                    || contains_case_insensitive(&self.display_name(&c.jid), &q)
            })
            .collect();
        items.sort_by(|a, b| {
            b.last_timestamp
                .cmp(&a.last_timestamp)
                .then_with(|| a.name.cmp(&b.name))
        });
        items
    }

    pub fn sorted_chats(&self, query: &str) -> Vec<&ChatSummary> {
        self.filtered_chats(query, SidebarFilter::All)
    }

    /// Returns `(last_message_timestamp, keys)` for AppState syncd operations (`markChatAsRead`,
    /// `archive`, `clearChat`, `deleteChat`) so linked phones honor the sync against the exact thread state.
    pub fn chat_sync_range(&self, chat_jid: &str) -> Option<(i64, Vec<SyncMessageKey>)> {
        let key = self.canonical_chat_jid(chat_jid);
        let keys: Vec<SyncMessageKey> = self
            .messages
            .get(&key)
            .map(|list| {
                list.iter()
                    .rev()
                    .filter(|m| !m.id.is_empty() && !m.id.starts_with("tmp_"))
                    .take(5)
                    .map(|m| SyncMessageKey {
                        id: m.id.clone(),
                        from_me: m.from_me,
                        sender_jid: m.sender_jid.clone(),
                        timestamp: m.timestamp,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let last_msg_ts = keys.first().map(|k| k.timestamp).unwrap_or(0);
        let chat_ts = self.chats.get(&key).map(|c| c.last_timestamp).unwrap_or(0);
        let last_ts = if last_msg_ts > 0 { last_msg_ts } else { chat_ts };
        if last_ts <= 0 && keys.is_empty() {
            None
        } else {
            Some((last_ts, keys))
        }
    }

    /// Collects up to `max_count` recent incoming message IDs (plus participant sender JID for groups)
    /// to emit protocol read receipts (`<receipt type="read">`) toward the sender and linked phone.
    pub fn collect_incoming_read_items(
        &self,
        chat_jid: &str,
        max_count: usize,
    ) -> Vec<(String, Option<String>)> {
        let key = self.canonical_chat_jid(chat_jid);
        let is_group = key.ends_with("@g.us");
        let Some(list) = self.messages.get(&key) else {
            return Vec::new();
        };
        list.iter()
            .rev()
            .filter(|m| !m.from_me && !m.deleted && !m.id.is_empty() && !m.id.starts_with("tmp_"))
            .take(max_count)
            .filter_map(|m| {
                if is_group {
                    let sender = (!m.sender_jid.is_empty()).then(|| m.sender_jid.clone());
                    sender.map(|s| (m.id.clone(), Some(s)))
                } else {
                    Some((m.id.clone(), None))
                }
            })
            .collect()
    }

    /// Global case-insensitive message search across all synced conversations, newest-first.
    pub fn search_messages_global(
        &self,
        query: &str,
        max_results: usize,
    ) -> Vec<(String, String, String, i64)> {
        let q = query.trim().to_lowercase();
        if q.is_empty() || max_results == 0 {
            return Vec::new();
        }
        let mut chats: Vec<(&str, &[ChatMessage], i64)> = self
            .messages
            .iter()
            .filter(|(chat_jid, list)| {
                !list.is_empty()
                    && chat_jid.as_str() != "status@broadcast"
                    && !chat_jid.ends_with("@newsletter")
            })
            .map(|(chat_jid, list)| {
                let chat_ts = self
                    .chats
                    .get(chat_jid)
                    .map(|c| c.last_timestamp)
                    .unwrap_or(0);
                let tail_ts = list.last().map(|m| m.timestamp).unwrap_or(0);
                (chat_jid.as_str(), list.as_slice(), chat_ts.max(tail_ts))
            })
            .collect();
        chats.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(b.0)));

        let mut mention_lookup: Option<MentionLookup<'_>> = None;
        let mut top: Vec<(i64, &str, usize)> = Vec::with_capacity(max_results + 1);

        for (chat_jid, list, _) in chats {
            for (idx, m) in list.iter().enumerate().rev() {
                if m.deleted {
                    continue;
                }
                if top.len() == max_results {
                    let cutoff = top[max_results - 1];
                    if m.timestamp < cutoff.0 || (m.timestamp == cutoff.0 && chat_jid > cutoff.1) {
                        continue;
                    }
                }
                let raw_hit = contains_case_insensitive(&m.text, &q)
                    || m.media.as_ref().is_some_and(|att| {
                        (att.kind == crate::model::MediaKind::Document
                            && contains_case_insensitive(&att.filename, &q))
                            || att
                                .caption
                                .as_deref()
                                .is_some_and(|c| contains_case_insensitive(c, &q))
                    })
                    || m.poll.as_ref().is_some_and(|poll| {
                        contains_case_insensitive(&poll.question, &q)
                            || poll
                                .options
                                .iter()
                                .any(|o| contains_case_insensitive(o, &q))
                    });
                let matched = if raw_hit {
                    true
                } else if has_numeric_wa_mention(&m.text) {
                    let lookup = mention_lookup.get_or_insert_with(|| MentionLookup::build(self));
                    let resolved = lookup.resolve_text(&m.text);
                    contains_case_insensitive(&resolved, &q)
                } else {
                    false
                };
                if matched {
                    top.push((m.timestamp, chat_jid, idx));
                    top.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
                    if top.len() > max_results {
                        top.truncate(max_results);
                    }
                }
            }
        }

        top.into_iter()
            .filter_map(|(_, chat_jid, idx)| {
                let m = self.messages.get(chat_jid)?.get(idx)?;
                let snippet = self.resolve_mentions(&message_snippet(m));
                Some((chat_jid.to_string(), m.id.clone(), snippet, m.timestamp))
            })
            .collect()
    }

    pub fn status_recipient_jids(&self) -> Vec<String> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for raw in self.contacts.keys().chain(self.chats.keys()) {
            let canon = self.canonical_chat_jid(raw);
            if (canon.ends_with("@s.whatsapp.net") || canon.ends_with("@lid"))
                && seen.insert(canon.clone())
            {
                out.push(canon);
            }
        }
        if out.is_empty() && !self.own_jid.is_empty() {
            out.push(self.own_jid.clone());
        }
        out
    }

    pub fn upsert_status(&mut self, mut item: StatusUpdateItem) {
        if item.id.trim().is_empty() {
            return;
        }
        let sender_canon = self.canonical_chat_jid(&item.sender_jid);
        if !sender_canon.is_empty() {
            item.sender_jid = sender_canon;
        }
        let now = chrono::Utc::now().timestamp().max(item.timestamp);
        let cutoff = now - 86_400;
        self.statuses.retain(|s| s.timestamp >= cutoff && s.id != item.id);
        self.statuses.push(item);
        self.statuses.sort_by(|a, b| {
            a.timestamp
                .cmp(&b.timestamp)
                .then_with(|| a.id.cmp(&b.id))
        });
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn remove_status(&mut self, status_id: &str) {
        let before = self.statuses.len();
        self.statuses.retain(|s| s.id != status_id);
        if self.statuses.len() != before {
            self.revision = self.revision.wrapping_add(1);
        }
    }

    pub fn set_status_media_path(&mut self, status_id: &str, path: Option<PathBuf>) {
        for s in &mut self.statuses {
            if s.id == status_id
                && let Some(m) = s.media.as_mut()
            {
                m.downloading = false;
                m.local_path = path.clone();
            }
        }
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn mark_statuses_viewed(&mut self, sender_jid: &str, ids: &[String]) {
        let canon = self.canonical_chat_jid(sender_jid);
        let mut changed = false;
        for s in &mut self.statuses {
            if (s.sender_jid == canon || s.sender_jid == sender_jid)
                && (ids.is_empty() || ids.iter().any(|id| id == &s.id))
                && !s.viewed
            {
                s.viewed = true;
                changed = true;
            }
        }
        if changed {
            self.revision = self.revision.wrapping_add(1);
        }
    }

    pub fn unviewed_status_count(&self) -> usize {
        self.statuses
            .iter()
            .filter(|s| !s.from_me && !s.viewed)
            .count()
    }

    fn sort_community_subgroups(&self, subgroups: &mut [CommunitySubgroupSummary]) {
        subgroups.sort_by(|a, b| {
            let rank = |sg: &CommunitySubgroupSummary| match sg.kind {
                CommunitySubgroupKind::Announcement => 0u8,
                CommunitySubgroupKind::General => 1u8,
                CommunitySubgroupKind::Regular if sg.joined => 2u8,
                CommunitySubgroupKind::Regular => 3u8,
            };
            let ra = rank(a);
            let rb = rank(b);
            if ra != rb {
                return ra.cmp(&rb);
            }
            if ra == 2 {
                let ta = self.chats.get(&a.jid).map(|c| c.last_timestamp).unwrap_or(0);
                let tb = self.chats.get(&b.jid).map(|c| c.last_timestamp).unwrap_or(0);
                if ta != tb {
                    return tb.cmp(&ta);
                }
            }
            a.subject
                .to_ascii_lowercase()
                .cmp(&b.subject.to_ascii_lowercase())
        });
    }

    pub fn apply_communities_sync(
        &mut self,
        communities: Vec<CommunitySummary>,
        subgroup_links: Vec<(
            String,
            String,
            CommunitySubgroupKind,
            Option<String>,
            Option<u32>,
        )>,
    ) {
        let mut changed = false;
        let synced_from_server = !communities.is_empty() || !subgroup_links.is_empty();
        let mut active_parent_jids: HashSet<String> = HashSet::new();

        for mut comm in communities {
            comm.jid = strip_device_suffix(&comm.jid);
            if comm.jid.is_empty() {
                continue;
            }
            let key = comm.jid.clone();
            active_parent_jids.insert(key.clone());
            if self.chats.remove(&key).is_some() {
                changed = true;
            }
            if self.messages.remove(&key).is_some() {
                changed = true;
            }
            self.clear_chat_flag_records(&key);
            match self.communities.get_mut(&key) {
                Some(existing) => {
                    if is_meaningful_name(&comm.name, &key) && existing.name != comm.name {
                        existing.name = comm.name;
                        changed = true;
                    }
                    if comm.description.is_some() && existing.description != comm.description {
                        existing.description = comm.description;
                        changed = true;
                    }
                    if comm.participant_count.is_some()
                        && existing.participant_count != comm.participant_count
                    {
                        existing.participant_count = comm.participant_count;
                        changed = true;
                    }
                }
                None => {
                    self.communities.insert(key, comm);
                    changed = true;
                }
            }
        }

        for (raw_sg, raw_parent, kind, subject_opt, count_opt) in subgroup_links {
            let sg_jid = strip_device_suffix(&raw_sg);
            let parent_jid = strip_device_suffix(&raw_parent);
            if sg_jid.is_empty() || parent_jid.is_empty() {
                continue;
            }
            active_parent_jids.insert(parent_jid.clone());

            if let Some(chat) = self.chats.get_mut(&sg_jid) {
                if chat.community_parent_jid.as_deref() != Some(parent_jid.as_str())
                    || chat.community_subgroup_kind != Some(kind)
                {
                    chat.community_parent_jid = Some(parent_jid.clone());
                    chat.community_subgroup_kind = Some(kind);
                    changed = true;
                }
            }

            let derived_subject = subject_opt
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .or_else(|| {
                    let dn = self.display_name(&sg_jid);
                    is_meaningful_name(&dn, &sg_jid).then_some(dn)
                })
                .unwrap_or_else(|| match kind {
                    CommunitySubgroupKind::Announcement => "Announcements".to_string(),
                    CommunitySubgroupKind::General => "General".to_string(),
                    CommunitySubgroupKind::Regular => "Group Chat".to_string(),
                });

            let comm = self
                .communities
                .entry(parent_jid.clone())
                .or_insert_with(|| CommunitySummary {
                    jid: parent_jid.clone(),
                    name: "Community".to_string(),
                    ..Default::default()
                });
            if let Some(existing_sg) = comm.subgroups.iter_mut().find(|s| s.jid == sg_jid) {
                if !existing_sg.joined {
                    existing_sg.joined = true;
                    changed = true;
                }
                if existing_sg.kind != kind {
                    existing_sg.kind = kind;
                    changed = true;
                }
                if is_meaningful_name(&derived_subject, &sg_jid)
                    && existing_sg.subject != derived_subject
                {
                    existing_sg.subject = derived_subject;
                    changed = true;
                }
                if count_opt.is_some() && existing_sg.participant_count != count_opt {
                    existing_sg.participant_count = count_opt;
                    changed = true;
                }
            } else {
                comm.subgroups.push(CommunitySubgroupSummary {
                    jid: sg_jid,
                    subject: derived_subject,
                    participant_count: count_opt,
                    kind,
                    joined: true,
                    is_hidden: false,
                });
                changed = true;
            }
        }

        // Reflect any chat already carrying `community_parent_jid` (e.g. from HistorySync).
        let linked_chats: Vec<(String, String, Option<CommunitySubgroupKind>, String)> = self
            .chats
            .values()
            .filter_map(|c| {
                let parent = c.community_parent_jid.as_ref()?;
                let p = strip_device_suffix(parent);
                if p.is_empty() {
                    return None;
                }
                Some((
                    c.jid.clone(),
                    p,
                    c.community_subgroup_kind,
                    c.name.clone(),
                ))
            })
            .collect();
        for (sg_jid, parent_jid, kind_opt, name) in linked_chats {
            active_parent_jids.insert(parent_jid.clone());
            let comm = self
                .communities
                .entry(parent_jid.clone())
                .or_insert_with(|| CommunitySummary {
                    jid: parent_jid.clone(),
                    name: "Community".to_string(),
                    ..Default::default()
                });
            if !comm.subgroups.iter().any(|s| s.jid == sg_jid) {
                let kind = kind_opt.unwrap_or_default();
                let subject = if is_meaningful_name(&name, &sg_jid) {
                    name
                } else {
                    "Group Chat".to_string()
                };
                comm.subgroups.push(CommunitySubgroupSummary {
                    jid: sg_jid,
                    subject,
                    participant_count: None,
                    kind,
                    joined: true,
                    is_hidden: false,
                });
                changed = true;
            }
        }

        if synced_from_server {
            let before = self.communities.len();
            self.communities
                .retain(|k, _| active_parent_jids.contains(k));
            if self.communities.len() != before {
                changed = true;
            }
        }

        let keys: Vec<String> = self.communities.keys().cloned().collect();
        for key in keys {
            if let Some(mut comm) = self.communities.remove(&key) {
                for sg in &mut comm.subgroups {
                    sg.joined = sg.joined
                        || sg.kind == CommunitySubgroupKind::Announcement
                        || self.chats.contains_key(&sg.jid);
                    if let Some(ch) = self.chats.get(&sg.jid)
                        && is_meaningful_name(&ch.name, &sg.jid)
                        && (sg.subject == "Group Chat" || sg.subject.is_empty())
                    {
                        sg.subject = ch.name.clone();
                    }
                }
                comm.subgroups.retain(|sg| !sg.is_hidden || sg.joined);
                self.sort_community_subgroups(&mut comm.subgroups);
                self.communities.insert(key, comm);
            }
        }

        if changed {
            self.revision = self.revision.wrapping_add(1);
        }
    }

    pub fn apply_community_subgroups(
        &mut self,
        community_jid: &str,
        mut subgroups: Vec<CommunitySubgroupSummary>,
        description: Option<String>,
        participant_count: Option<u32>,
    ) {
        let canon = strip_device_suffix(community_jid);
        if canon.is_empty() {
            return;
        }
        let mut comm = self
            .communities
            .remove(&canon)
            .unwrap_or_else(|| CommunitySummary {
                jid: canon.clone(),
                name: "Community".to_string(),
                ..Default::default()
            });
        let prev_joined: HashSet<String> = comm
            .subgroups
            .iter()
            .filter(|sg| sg.joined)
            .map(|sg| sg.jid.clone())
            .collect();
        for sg in &mut subgroups {
            sg.jid = strip_device_suffix(&sg.jid);
            sg.joined = sg.joined
                || sg.kind == CommunitySubgroupKind::Announcement
                || self.chats.contains_key(&sg.jid)
                || prev_joined.contains(&sg.jid);
            if let Some(chat) = self.chats.get_mut(&sg.jid) {
                chat.community_parent_jid = Some(canon.clone());
                chat.community_subgroup_kind = Some(sg.kind);
                if is_meaningful_name(&sg.subject, &sg.jid)
                    && !is_meaningful_name(&chat.name, &sg.jid)
                {
                    chat.name = sg.subject.clone();
                }
            }
        }
        subgroups.retain(|sg| !sg.is_hidden || sg.joined);
        self.sort_community_subgroups(&mut subgroups);
        if description.is_some() {
            comm.description = description;
        }
        if participant_count.is_some() {
            comm.participant_count = participant_count;
        }
        comm.subgroups = subgroups;
        comm.subgroups_loaded = true;
        self.communities.insert(canon, comm);
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn sorted_communities(&self, query: &str) -> Vec<&CommunitySummary> {
        let q = query.trim().to_lowercase();
        let mut keyed: Vec<(i64, &CommunitySummary)> = self
            .communities
            .values()
            .filter(|c| {
                if q.is_empty() {
                    return true;
                }
                contains_case_insensitive(&c.name, &q)
                    || c.description
                        .as_deref()
                        .is_some_and(|d| contains_case_insensitive(d, &q))
                    || c.subgroups
                        .iter()
                        .any(|sg| contains_case_insensitive(&sg.subject, &q))
            })
            .map(|c| {
                let max_ts = c
                    .subgroups
                    .iter()
                    .filter_map(|sg| self.chats.get(&sg.jid).map(|ch| ch.last_timestamp))
                    .max()
                    .unwrap_or(0);
                (max_ts, c)
            })
            .collect();
        keyed.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));
        keyed.into_iter().map(|(_, c)| c).collect()
    }

    pub fn community_unread_count(&self, community_jid: &str) -> u32 {
        let canon = strip_device_suffix(community_jid);
        self.chats
            .values()
            .filter(|c| {
                !c.archived
                    && c.community_parent_jid
                        .as_deref()
                        .is_some_and(|p| p == canon)
            })
            .map(|c| c.unread_count)
            .sum()
    }

    pub fn total_communities_unread(&self) -> u32 {
        self.chats
            .values()
            .filter(|c| !c.archived && c.community_parent_jid.is_some())
            .map(|c| c.unread_count)
            .sum()
    }

    pub fn contact_about(&self, jid: &str) -> Option<&str> {
        let canon = self.canonical_chat_jid(jid);
        self.chats
            .get(&canon)
            .and_then(|c| c.about.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                self.contact_abouts
                    .get(&canon)
                    .map(String::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
    }

    pub fn community_name_for_chat(
        &self,
        chat_jid: &str,
    ) -> Option<(String, Option<CommunitySubgroupKind>)> {
        let chat = self.chats.get(chat_jid)?;
        let parent_jid = chat.community_parent_jid.as_deref()?;
        let name = self
            .communities
            .get(parent_jid)
            .map(|c| c.name.trim())
            .filter(|n| !n.is_empty())
            .unwrap_or("Community")
            .to_string();
        Some((name, chat.community_subgroup_kind))
    }
}

fn canonical_with_map(lid_to_pn: &HashMap<String, String>, jid: &str) -> String {
    let bare = strip_device_suffix(jid);
    if bare.ends_with("@lid")
        && let Some(pn) = lid_to_pn.get(&bare)
    {
        return strip_device_suffix(pn);
    }
    bare
}

fn message_status_rank(s: &MessageStatus) -> u8 {
    match s {
        MessageStatus::Failed(_) => 0,
        MessageStatus::Sending => 1,
        MessageStatus::Sent => 2,
        MessageStatus::Delivered => 3,
        MessageStatus::Read => 4,
    }
}

fn compute_outgoing_group_status(
    other_count: Option<usize>,
    receipts: &[MessageReceipt],
    lid_to_pn: &HashMap<String, String>,
    own_pn: &str,
    own_lid: &str,
    current: &MessageStatus,
) -> MessageStatus {
    if matches!(current, MessageStatus::Sending | MessageStatus::Failed(_)) && receipts.is_empty() {
        return current.clone();
    }
    let mut read_users: HashSet<String> = HashSet::new();
    let mut delivered_users: HashSet<String> = HashSet::new();
    for r in receipts {
        let u = canonical_with_map(lid_to_pn, &r.user_jid);
        if u.is_empty()
            || u.ends_with("@g.us")
            || (!own_pn.is_empty() && u == own_pn)
            || (!own_lid.is_empty() && u == own_lid)
        {
            continue;
        }
        if r.read_at.is_some() || r.played_at.is_some() {
            read_users.insert(u.clone());
            delivered_users.insert(u);
        } else if r.delivered_at.is_some() {
            delivered_users.insert(u);
        }
    }
    match other_count {
        Some(0) => MessageStatus::Sent,
        Some(n) => {
            if read_users.len() >= n {
                MessageStatus::Read
            } else if delivered_users.len() >= n {
                MessageStatus::Delivered
            } else {
                MessageStatus::Sent
            }
        }
        None => {
            if !delivered_users.is_empty() {
                if matches!(current, MessageStatus::Read) && read_users.len() >= delivered_users.len() {
                    MessageStatus::Read
                } else {
                    MessageStatus::Delivered
                }
            } else if matches!(current, MessageStatus::Sending | MessageStatus::Failed(_)) {
                current.clone()
            } else {
                MessageStatus::Sent
            }
        }
    }
}

fn merge_existing_message(
    existing: &mut ChatMessage,
    incoming: ChatMessage,
    lid_to_pn: &HashMap<String, String>,
) {
    if existing.deleted || incoming.deleted {
        existing.deleted = true;
        existing.text = "Message deleted".to_string();
        existing.media = None;
    } else if incoming.edited || !existing.edited {
        if !incoming.text.trim().is_empty() {
            existing.text = incoming.text;
        }
        existing.edited = existing.edited || incoming.edited;
    }

    if !existing.deleted {
        match (&mut existing.media, incoming.media) {
            (Some(dst), Some(mut src)) => {
                if dst.view_once && dst.view_once_opened {
                    dst.direct_path = None;
                    dst.media_key = None;
                    dst.file_sha256 = None;
                    dst.file_enc_sha256 = None;
                    dst.local_path = None;
                    dst.thumbnail_path = None;
                } else {
                    if src.local_path.is_none() && dst.local_path.is_some() {
                        src.local_path = dst.local_path.clone();
                    }
                    if src.thumbnail_path.is_none() && dst.thumbnail_path.is_some() {
                        src.thumbnail_path = dst.thumbnail_path.clone();
                    }
                    src.duration_secs = src.duration_secs.or(dst.duration_secs);
                    src.video_note = src.video_note || dst.video_note;
                    src.gif_playback = src.gif_playback || dst.gif_playback;
                    src.page_count = src.page_count.or(dst.page_count);
                    src.view_once_opened = src.view_once_opened || dst.view_once_opened;
                    src.view_once_phone_only = if src.can_download() {
                        false
                    } else {
                        src.view_once_phone_only || (dst.view_once_phone_only && !src.view_once_opened)
                    };
                    src.downloading = dst.downloading && src.local_path.is_none();
                    *dst = src;
                }
            }
            (None, Some(src)) => existing.media = Some(src),
            _ => {}
        }
        match (&mut existing.poll, incoming.poll) {
            (Some(dst), Some(src)) => {
                if dst.message_secret.is_none() {
                    dst.message_secret = src.message_secret;
                }
                if dst.creator_jid.is_empty() {
                    dst.creator_jid = src.creator_jid;
                }
                for (voter, opts) in src.votes {
                    let vkey = canonical_with_map(lid_to_pn, &voter);
                    dst.votes.insert(vkey, opts);
                }
            }
            (None, Some(src)) => existing.poll = Some(src),
            _ => {}
        }
    }

    if incoming.quoted_preview.is_some() && existing.quoted_preview.is_none() {
        existing.quoted_preview = incoming.quoted_preview;
    }
    if incoming.quoted_msg_id.is_some() && existing.quoted_msg_id.is_none() {
        existing.quoted_msg_id = incoming.quoted_msg_id;
    }
    existing.starred = existing.starred || incoming.starred;
    existing.forwarding_score = existing.forwarding_score.max(incoming.forwarding_score);

    if !incoming.reactions.is_empty() {
        for (sender, emoji) in incoming.reactions {
            let sender_key = canonical_with_map(lid_to_pn, &sender);
            existing
                .reactions
                .retain(|(s, _)| canonical_with_map(lid_to_pn, s) != sender_key);
            if !emoji.trim().is_empty() {
                existing.reactions.push((sender_key, emoji));
            }
        }
    }

    if !incoming.receipts.is_empty() {
        merge_receipt_list(&mut existing.receipts, &incoming.receipts, lid_to_pn);
    }

    if existing.chat_jid.ends_with("@g.us") && existing.from_me {
        if matches!(incoming.status, MessageStatus::Delivered)
            && matches!(existing.status, MessageStatus::Sending | MessageStatus::Sent)
        {
            existing.status = MessageStatus::Delivered;
        } else if matches!(incoming.status, MessageStatus::Read) && existing.receipts.is_empty() {
            existing.status = MessageStatus::Read;
        }
    } else if message_status_rank(&incoming.status) > message_status_rank(&existing.status) {
        existing.status = incoming.status;
    }
    if !incoming.sender_name.trim().is_empty() && existing.sender_name.trim().is_empty() {
        existing.sender_name = incoming.sender_name;
    }
    if existing.sender_jid.is_empty() && !incoming.sender_jid.is_empty() {
        existing.sender_jid = incoming.sender_jid;
    }
}

fn earliest_positive(a: Option<i64>, b: Option<i64>) -> Option<i64> {
    match (a.filter(|&v| v > 0), b.filter(|&v| v > 0)) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (x @ Some(_), None) | (None, x @ Some(_)) => x,
        (None, None) => None,
    }
}

fn merge_receipt_list(
    dst: &mut Vec<MessageReceipt>,
    src: &[MessageReceipt],
    lid_to_pn: &HashMap<String, String>,
) {
    if dst.is_empty() && src.len() == 1 {
        let item = &src[0];
        let norm = canonical_with_map(lid_to_pn, &item.user_jid);
        if !norm.is_empty() && !norm.ends_with("@g.us") {
            dst.push(MessageReceipt {
                user_jid: norm,
                delivered_at: item.delivered_at.filter(|&v| v > 0),
                read_at: item.read_at.filter(|&v| v > 0),
                played_at: item.played_at.filter(|&v| v > 0),
            });
        }
        return;
    }
    let mut index: HashMap<String, usize> = HashMap::with_capacity(dst.len() + src.len());
    for (i, r) in dst.iter().enumerate() {
        let norm = canonical_with_map(lid_to_pn, &r.user_jid);
        if !norm.is_empty() && !norm.ends_with("@g.us") {
            index.entry(norm).or_insert(i);
        }
    }
    for item in src {
        let norm = canonical_with_map(lid_to_pn, &item.user_jid);
        if norm.is_empty() || norm.ends_with("@g.us") {
            continue;
        }
        if let Some(&idx) = index.get(&norm) {
            let existing = &mut dst[idx];
            if existing.user_jid != norm {
                existing.user_jid = norm;
            }
            existing.delivered_at = earliest_positive(existing.delivered_at, item.delivered_at);
            existing.read_at = earliest_positive(existing.read_at, item.read_at);
            existing.played_at = earliest_positive(existing.played_at, item.played_at);
        } else {
            let idx = dst.len();
            index.insert(norm.clone(), idx);
            dst.push(MessageReceipt {
                user_jid: norm,
                delivered_at: item.delivered_at.filter(|&v| v > 0),
                read_at: item.read_at.filter(|&v| v > 0),
                played_at: item.played_at.filter(|&v| v > 0),
            });
        }
    }
}

pub fn hex_hash(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn decode_base64_bytes(input: &str) -> Option<Vec<u8>> {
    let clean: Vec<u8> = input
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if clean.is_empty() || !clean.len().is_multiple_of(4) {
        return None;
    }
    let val = |b: u8| -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' | b'-' => Some(62),
            b'/' | b'_' => Some(63),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity((clean.len() / 4) * 3);
    for chunk in clean.chunks_exact(4) {
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        let pad1 = chunk[2] == b'=';
        let pad2 = chunk[3] == b'=';
        let c = if pad1 { 0 } else { val(chunk[2])? };
        let d = if pad2 { 0 } else { val(chunk[3])? };
        let n = ((a as u32) << 18) | ((b as u32) << 12) | ((c as u32) << 6) | (d as u32);
        out.push(((n >> 16) & 0xff) as u8);
        if !pad1 {
            out.push(((n >> 8) & 0xff) as u8);
        }
        if !pad2 {
            out.push((n & 0xff) as u8);
        }
    }
    Some(out)
}

fn saved_sticker_from_message(msg: &ChatMessage, is_favorite: bool) -> Option<SavedSticker> {
    let media = msg.media.as_ref()?;
    if media.kind != MediaKind::Sticker || (media.local_path.is_none() && !media.can_download()) {
        return None;
    }
    let filehash = media
        .file_sha256
        .as_ref()
        .map(|h| hex_hash(h))
        .unwrap_or_else(|| msg.id.clone());
    let origin = (!msg.id.is_empty() && !msg.id.starts_with("tmp_")).then(|| StickerMessageOrigin {
        chat_jid: msg.chat_jid.clone(),
        msg_id: msg.id.clone(),
        sender_jid: msg.sender_jid.clone(),
        from_me: msg.from_me,
    });
    Some(SavedSticker {
        filehash,
        direct_path: media.direct_path.clone(),
        media_key: media.media_key.clone(),
        file_sha256: media.file_sha256.clone(),
        file_enc_sha256: media.file_enc_sha256.clone(),
        file_length: media.file_length,
        mimetype: media.mime_type.clone(),
        local_path: media.local_path.clone(),
        is_favorite,
        origin,
        downloading: false,
    })
}

fn sticker_matches_identity(
    s: &SavedSticker,
    filehash: &str,
    sha256: Option<&[u8]>,
    local_path: Option<&Path>,
) -> bool {
    let sha_hex = sha256.filter(|b| !b.is_empty()).map(hex_hash);
    sticker_matches_identity_with_hex(s, filehash, sha256, sha_hex.as_deref(), local_path)
}

fn sticker_matches_identity_with_hex(
    s: &SavedSticker,
    filehash: &str,
    sha256: Option<&[u8]>,
    sha_hex: Option<&str>,
    local_path: Option<&Path>,
) -> bool {
    if !filehash.is_empty() && s.filehash == filehash {
        return true;
    }
    if let Some(sha) = sha256
        && !sha.is_empty()
    {
        if s.file_sha256.as_deref() == Some(sha) {
            return true;
        }
        if let Some(hex) = sha_hex
            && s.filehash == hex
        {
            return true;
        }
        if s.file_sha256.is_none()
            && s.filehash.len() != 64
            && decode_base64_bytes(&s.filehash).as_deref() == Some(sha)
        {
            return true;
        }
    }
    if let Some(lp) = local_path
        && s.local_path.as_deref() == Some(lp)
    {
        return true;
    }
    false
}

fn set_chat_last_sender(chat: &mut ChatSummary, msg: &ChatMessage) {
    chat.last_from_me = Some(msg.from_me);
    chat.last_sender_jid = if msg.sender_jid.is_empty() {
        None
    } else {
        Some(msg.sender_jid.clone())
    };
    chat.last_sender_name = if msg.sender_name.trim().is_empty() {
        None
    } else {
        Some(msg.sender_name.clone())
    };
}

pub fn message_snippet(msg: &ChatMessage) -> String {
    if msg.deleted {
        return "Message deleted".to_string();
    }
    if msg.is_view_once() {
        let att = msg.media.as_ref().unwrap();
        if msg.is_view_once_opened() {
            return "Opened".to_string();
        }
        let label = att.view_once_snippet_label();
        let cap = msg.text.trim();
        return if cap.is_empty() {
            label.to_string()
        } else {
            format!("{label}: {}", cap.replace('\n', " "))
        };
    }
    if let Some(poll) = &msg.poll {
        return format!("Poll: {}", poll.question);
    }
    if !msg.text.trim().is_empty() {
        return msg.text.replace('\n', " ");
    }
    if let Some(media) = &msg.media {
        let label = media.display_kind_label();
        return match &media.caption {
            Some(c) if !c.trim().is_empty() => format!("[{label}] {c}"),
            _ => format!("[{label}]"),
        };
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::GroupMember;

    fn sample_msg(id: &str, chat: &str, ts: i64, from_me: bool, text: &str) -> ChatMessage {
        ChatMessage {
            id: id.to_string(),
            chat_jid: chat.to_string(),
            sender_jid: chat.to_string(),
            sender_name: "Tester".to_string(),
            text: text.to_string(),
            timestamp: ts,
            from_me,
            media: None,
            status: MessageStatus::Delivered,
            quoted_preview: None,
            quoted_msg_id: None,
            reactions: Vec::new(),
            receipts: Vec::new(),
            edited: false,
            deleted: false,
            starred: false,
            forwarding_score: 0,
            poll: None,
            contacts: Vec::new(),
        }
    }

    #[test]
    fn dedup_sort_and_unread() {
        let mut cache = UiCache::default();
        let chat = "628111@s.whatsapp.net";
        cache.upsert_message(sample_msg("m2", chat, 200, false, "second"), None, true);
        cache.upsert_message(sample_msg("m1", chat, 100, false, "first"), None, true);
        cache.upsert_message(
            sample_msg("m2", chat, 200, false, "second-updated"),
            None,
            true,
        );
        cache.upsert_message(sample_msg("m3", chat, 300, true, "   "), None, true);

        let msgs = cache.messages.get(chat).unwrap();
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].id, "m1");
        assert_eq!(msgs[1].text, "second-updated");
        assert_eq!(cache.chats.get(chat).unwrap().unread_count, 2);

        cache.mark_chat_read(chat);
        assert_eq!(cache.chats.get(chat).unwrap().unread_count, 0);
    }

    #[test]
    fn sanitize_purges_legacy_blank_messages_and_fixes_snippets() {
        let mut cache = UiCache {
            dark_mode: true,
            cache_version: 0,
            ..Default::default()
        };
        let chat = "628222@s.whatsapp.net";
        cache.messages.insert(
            chat.to_string(),
            Arc::new(vec![
                sample_msg("ok1", chat, 100, false, "halo rek"),
                sample_msg("blank1", chat, 200, true, ""),
            ]),
        );
        cache.chats.insert(
            chat.to_string(),
            ChatSummary {
                jid: chat.to_string(),
                name: "100000000000001".to_string(),
                is_group: false,
                last_message: "[Message]".to_string(),
                last_timestamp: 200,
                last_from_me: None,
                last_sender_jid: None,
                last_sender_name: None,
                unread_count: 0,
                pinned: false,
                muted: false,
                ..Default::default()
            },
        );

        cache.sanitize_and_migrate();
        assert_eq!(cache.messages[chat].len(), 1);
        assert_eq!(cache.messages[chat][0].id, "ok1");
        assert_eq!(cache.chats[chat].last_message, "halo rek");
        assert!(!cache.dark_mode);
        assert_eq!(cache.cache_version, CURRENT_CACHE_VERSION);
    }

    #[test]
    fn reactions_edits_revokes_receipts_and_lid_resolution() {
        let mut cache = UiCache::default();
        let lid = "100000000000001@lid";
        let pn = "628123456789@s.whatsapp.net";
        cache.upsert_push_name(pn, "Raka Pratama");
        cache.upsert_lid_mapping(lid, pn);
        assert_eq!(cache.display_name(lid), "Raka Pratama");
        assert_eq!(cache.secondary_identifier(lid), "+62 812-345-6789");

        // Saved contact overrides push_name
        cache.upsert_contact(pn, Some(pn), Some(lid), "Raka Kampus");
        assert_eq!(cache.display_name(lid), "Raka Kampus");

        cache.upsert_message(sample_msg("m1", lid, 100, true, "awal"), None, false);
        cache.upsert_message(sample_msg("m2", lid, 200, true, "kedua"), None, false);
        assert_eq!(cache.canonical_chat_jid(lid), pn);
        cache.apply_reaction(lid, "m1", "62812@s.whatsapp.net", "👍");
        assert_eq!(cache.messages[pn][0].reactions.len(), 1);
        cache.apply_reaction(lid, "m1", "62812@s.whatsapp.net", "❤️");
        assert_eq!(cache.messages[pn][0].reactions[0].1, "❤️");

        cache.apply_receipt(lid, &["m1".to_string()], MessageStatus::Read, None, 150, false);
        assert_eq!(cache.messages[pn][0].status, MessageStatus::Read);
        cache.apply_receipt(
            lid,
            &["m1".to_string()],
            MessageStatus::Delivered,
            None,
            140,
            false,
        );
        assert_eq!(cache.messages[pn][0].status, MessageStatus::Read);

        cache.apply_edit(lid, "m2", "diedit");
        assert!(cache.messages[pn][1].edited);
        assert_eq!(cache.chats[pn].last_message, "diedit");

        cache.delete_message_locally(lid, "m2");
        assert_eq!(cache.messages[pn].len(), 1);
        assert_eq!(cache.chats[pn].last_message, "awal");

        cache.apply_revoke(lid, "m1");
        assert!(cache.messages[pn][0].deleted);
        assert_eq!(cache.messages[pn][0].text, "Message deleted");
    }

    #[test]
    fn sticker_upsert_and_remove() {
        let mut cache = UiCache::default();
        cache.upsert_sticker(SavedSticker {
            filehash: "abc".to_string(),
            direct_path: Some("/v/stk".to_string()),
            media_key: None,
            file_sha256: None,
            file_enc_sha256: None,
            file_length: 1234,
            mimetype: "image/webp".to_string(),
            local_path: None,
            is_favorite: true,
            origin: None,
            downloading: false,
        });
        assert_eq!(cache.stickers.len(), 1);
        assert!(cache.stickers[0].is_favorite);
        cache.remove_sticker("abc");
        assert!(cache.stickers.is_empty());
    }

    #[test]
    fn masked_phone_placeholder_is_replaced_cleanly() {
        let mut cache = UiCache::default();
        let jid = "6281381418545@s.whatsapp.net";
        cache
            .push_names
            .insert(jid.to_string(), "6281381418545".to_string());
        cache.upsert_chat(ChatSummary {
            jid: jid.to_string(),
            name: "+62\u{2219}\u{2219}\u{2219}\u{2219}\u{2219}45".to_string(),
            is_group: false,
            last_message: "hi".to_string(),
            last_timestamp: 100,
            last_from_me: None,
            last_sender_jid: None,
            last_sender_name: None,
            unread_count: 0,
            pinned: false,
            muted: false,
            ..Default::default()
        });
        cache.sanitize_and_migrate();
        assert_eq!(cache.display_name(jid), "+62 813-8141-8545");
        cache.upsert_push_name(jid, "Naufal");
        assert_eq!(cache.display_name(jid), "Naufal");
    }

    #[test]
    fn atomic_round_trip() {
        let mut dir = std::env::temp_dir();
        dir.push(format!("cinder_test_{}", std::process::id()));
        let file = dir.join("ui_cache.json");

        let mut cache = UiCache::default();
        cache.upsert_message(
            sample_msg("m1", "628111@s.whatsapp.net", 500, true, "hello"),
            None,
            false,
        );
        cache.save_atomic(&file).unwrap();

        let loaded = UiCache::load_or_default(&file);
        assert_eq!(loaded.messages["628111@s.whatsapp.net"][0].text, "hello");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pinned_chats_caps_at_three_evicts_oldest_and_excludes_archived() {
        let mut cache = UiCache::default();
        let jids = [
            "628000001@s.whatsapp.net",
            "628000002@s.whatsapp.net",
            "628000003@s.whatsapp.net",
            "628000004@s.whatsapp.net",
            "628000005@s.whatsapp.net",
            "628000006@s.whatsapp.net",
        ];
        for (i, jid) in jids.iter().enumerate() {
            cache.upsert_chat(ChatSummary {
                jid: (*jid).to_string(),
                name: format!("Chat {}", i + 1),
                archived: i == 5,
                last_timestamp: 100 + i as i64,
                ..Default::default()
            });
        }
        // Pin first 3 chats sequentially
        assert_eq!(cache.toggle_pin(jids[0]), (true, Vec::new()));
        assert_eq!(cache.toggle_pin(jids[1]), (true, Vec::new()));
        assert_eq!(cache.toggle_pin(jids[2]), (true, Vec::new()));
        assert_eq!(cache.pinned_chats().len(), MAX_PINNED_CHATS);

        // Pinning a 4th evicts the oldest pinned chat (jids[0])
        let (p4, ev4) = cache.toggle_pin(jids[3]);
        assert!(p4);
        assert_eq!(ev4, vec![jids[0].to_string()]);
        assert!(!cache.chats[jids[0]].pinned);
        assert_eq!(cache.chats[jids[0]].pinned_at, 0);
        assert_eq!(cache.pinned_chats().len(), 3);

        // Pinning a 5th evicts jids[1]
        let (p5, ev5) = cache.toggle_pin(jids[4]);
        assert!(p5);
        assert_eq!(ev5, vec![jids[1].to_string()]);
        assert!(!cache.chats[jids[1]].pinned);

        // Unpinning returns (false, [])
        assert_eq!(cache.toggle_pin(jids[4]), (false, Vec::new()));
        assert_eq!(cache.pinned_chats().len(), 2);

        // Phone sync via set_pinned_at evicts smallest pinned_at when >3
        cache.set_pinned_at(jids[0], true, 10);
        cache.set_pinned_at(jids[1], true, 20);
        assert_eq!(cache.pinned_chats().len(), 3);
        assert!(!cache.chats[jids[0]].pinned);

        // Archived chat cannot be counted in pinned_chats()
        cache.chats.get_mut(jids[5]).unwrap().pinned = true;
        assert!(cache.pinned_chats().iter().all(|c| c.jid != jids[5]));
    }

    #[test]
    fn filters_archive_star_clear_delete_and_profile_update() {
        use crate::model::{ChatProfileUpdate, GroupMember};
        let mut cache = UiCache::default();
        let dm = "628111@s.whatsapp.net";
        let grp = "120363000@g.us";
        cache.upsert_chat(ChatSummary {
            jid: dm.to_string(),
            name: "Budi".to_string(),
            unread_count: 2,
            last_timestamp: 200,
            ..Default::default()
        });
        cache.upsert_chat(ChatSummary {
            jid: grp.to_string(),
            name: "Tim R&D".to_string(),
            is_group: true,
            last_timestamp: 100,
            ..Default::default()
        });
        cache.upsert_message(sample_msg("m1", dm, 200, false, "halo"), Some(dm), false);

        assert_eq!(cache.filtered_chats("", SidebarFilter::All).len(), 2);
        assert_eq!(cache.filtered_chats("", SidebarFilter::Unread).len(), 1);
        assert_eq!(cache.filtered_chats("", SidebarFilter::Groups).len(), 1);
        assert_eq!(cache.filtered_chats("", SidebarFilter::Archived).len(), 0);

        assert!(cache.toggle_archived(dm));
        assert_eq!(cache.filtered_chats("", SidebarFilter::All).len(), 1);
        assert_eq!(cache.filtered_chats("", SidebarFilter::Archived).len(), 1);
        // Searching still finds archived chats
        assert_eq!(cache.filtered_chats("Budi", SidebarFilter::All).len(), 1);

        assert!(cache.toggle_message_starred(dm, "m1"));
        assert!(cache.messages[dm][0].starred);

        cache.mark_chat_read(dm);
        assert_eq!(cache.chats[dm].unread_count, 0);
        cache.mark_chat_unread(dm);
        assert_eq!(cache.chats[dm].unread_count, 1);

        cache.apply_profile_update(
            grp,
            &ChatProfileUpdate {
                display_name: Some("Tim R&D 2026".to_string()),
                resolved_pn: None,
                about: None,
                blocked: None,
                group_desc: Some("Grup koordinasi".to_string()),
                group_created_at: Some(1700000000),
                group_locked: Some(true),
                group_announcement: Some(false),
                participants: Some(vec![GroupMember {
                    jid: dm.to_string(),
                    phone_jid: Some(dm.to_string()),
                    is_admin: true,
                    is_superadmin: false,
                }]),
            },
        );
        assert_eq!(cache.chats[grp].name, "Tim R&D 2026");
        assert_eq!(cache.chats[grp].group_desc.as_deref(), Some("Grup koordinasi"));
        assert!(cache.chats[grp].group_locked);
        assert_eq!(cache.chats[grp].participants.len(), 1);

        cache.clear_chat_messages(dm);
        assert!(cache.messages[dm].is_empty());
        assert!(cache.chats[dm].last_message.is_empty());

        cache.delete_chat_locally(dm);
        assert!(!cache.chats.contains_key(dm));
        assert!(!cache.messages.contains_key(dm));
    }

    #[test]
    fn phone_sent_lid_message_moves_pn_chat_to_top_and_clears_unread() {
        let mut cache = UiCache::default();
        let pn = "628111@s.whatsapp.net";
        let lid = "99887766@lid";
        let other = "628222@s.whatsapp.net";
        cache.upsert_chat(ChatSummary {
            jid: pn.to_string(),
            name: "Budi".to_string(),
            unread_count: 3,
            last_timestamp: 100,
            ..Default::default()
        });
        cache.upsert_chat(ChatSummary {
            jid: other.to_string(),
            name: "Andi".to_string(),
            last_timestamp: 200,
            ..Default::default()
        });
        cache.upsert_lid_mapping(lid, pn);
        cache.upsert_message(
            sample_msg("m_phone", lid, 300, true, "siap dari hp"),
            None,
            true,
        );

        let sorted = cache.sorted_chats("");
        assert_eq!(sorted[0].jid, pn);
        assert_eq!(sorted[0].last_timestamp, 300);
        assert_eq!(sorted[0].last_message, "siap dari hp");
        assert_eq!(sorted[0].unread_count, 0);
        assert!(!cache.chats.contains_key(lid));
    }

    #[test]
    fn merge_lid_pn_chats_deduplicates_messages_and_keeps_latest_timestamp() {
        let mut cache = UiCache::default();
        let pn = "628111@s.whatsapp.net";
        let lid = "99887766@lid";
        cache.upsert_chat(ChatSummary {
            jid: pn.to_string(),
            name: "Budi".to_string(),
            last_timestamp: 100,
            ..Default::default()
        });
        cache.upsert_chat(ChatSummary {
            jid: lid.to_string(),
            name: "".to_string(),
            last_timestamp: 250,
            last_message: "baru".to_string(),
            pinned: true,
            ..Default::default()
        });
        cache.upsert_message(sample_msg("m1", pn, 100, false, "lama"), None, false);
        cache.upsert_message(sample_msg("m1", lid, 100, false, "lama"), None, false);
        cache.upsert_message(sample_msg("m2", lid, 250, true, "baru"), None, false);

        let merged = cache.upsert_lid_mapping(lid, pn);
        assert_eq!(merged, Some((lid.to_string(), pn.to_string())));
        assert!(!cache.chats.contains_key(lid));
        assert!(cache.chats[pn].pinned);
        assert_eq!(cache.chats[pn].last_timestamp, 250);
        assert_eq!(cache.messages[pn].len(), 2);
    }

    #[test]
    fn local_send_unarchives_chat_beats_tie_and_moves_to_top() {
        let mut cache = UiCache::default();
        cache.keep_chats_archived = false;
        let archived_chat = "120363999@g.us";
        let top_chat = "628222@s.whatsapp.net";
        let now = chrono::Utc::now().timestamp();
        cache.upsert_chat(ChatSummary {
            jid: top_chat.to_string(),
            name: "Zebra".to_string(),
            last_timestamp: now + 30,
            last_message: "hai".to_string(),
            ..Default::default()
        });
        cache.upsert_chat(ChatSummary {
            jid: archived_chat.to_string(),
            name: "Archived Group".to_string(),
            last_timestamp: now - 500,
            archived: true,
            ..Default::default()
        });

        let rev_before = cache.revision;
        let send_ts = cache.next_outgoing_timestamp();
        assert!(send_ts > now + 30);

        let mut msg = sample_msg("tmp_1", archived_chat, send_ts, true, "pesan baru");
        msg.status = MessageStatus::Sending;
        cache.upsert_message(msg, Some(archived_chat), false);

        assert!(cache.revision != rev_before);
        let top = cache.filtered_chats("", SidebarFilter::All);
        assert_eq!(top[0].jid, archived_chat);
        assert!(!top[0].archived);
        assert_eq!(top[0].last_message, "pesan baru");
    }

    #[test]
    fn archived_chat_stays_archived_on_reply_incoming_and_lid_merge_by_default() {
        let mut cache = UiCache::default();
        assert!(cache.keep_chats_archived);

        let archived_pn = "628123456789@s.whatsapp.net";
        let archived_lid = "112233445566@lid";
        let now = chrono::Utc::now().timestamp();
        cache.upsert_chat(ChatSummary {
            jid: archived_pn.to_string(),
            name: "Teman Arsip".to_string(),
            last_timestamp: now - 500,
            archived: true,
            ..Default::default()
        });
        cache.appstate_archives.insert(archived_pn.to_string(), true);

        // 1. Replying locally inside an archived chat keeps it archived
        let send_ts = cache.next_outgoing_timestamp();
        let mut reply = sample_msg("tmp_reply_1", archived_pn, send_ts, true, "balasan arsip");
        reply.status = MessageStatus::Sending;
        cache.upsert_message(reply, Some(archived_pn), false);

        assert!(cache.chats[archived_pn].archived);
        assert_eq!(cache.chats[archived_pn].last_message, "balasan arsip");
        assert!(cache.filtered_chats("", SidebarFilter::All).is_empty());
        assert_eq!(cache.filtered_chats("", SidebarFilter::Archived).len(), 1);

        // 2. Incoming message keeps it archived while counting unread
        let incoming = sample_msg("inc_1", archived_pn, send_ts + 10, false, "halo lagi");
        cache.upsert_message(incoming, None, true);
        assert!(cache.chats[archived_pn].archived);
        assert_eq!(cache.chats[archived_pn].unread_count, 1);
        assert!(cache.filtered_chats("", SidebarFilter::All).is_empty());

        // 3. Merging an unarchived LID shadow chat preserves PN archive state
        cache.upsert_chat(ChatSummary {
            jid: archived_lid.to_string(),
            name: "Teman".to_string(),
            last_timestamp: send_ts + 20,
            archived: false,
            ..Default::default()
        });
        cache.lid_to_pn
            .insert(archived_lid.to_string(), archived_pn.to_string());
        cache.merge_lid_pn_chats(archived_lid, archived_pn);
        assert!(cache.chats[archived_pn].archived);

        // 4. Legacy v4 cache with keep_chats_archived=false migrates to true
        let v4_json = r#"{
            "chats": {},
            "messages": {},
            "push_names": {},
            "dark_mode": false,
            "muted": false,
            "keep_chats_archived": false,
            "cache_version": 4
        }"#;
        let mut migrated: UiCache = serde_json::from_str(v4_json).expect("deserialize v4 cache");
        migrated.sanitize_and_migrate();
        assert!(migrated.keep_chats_archived);
        assert_eq!(migrated.cache_version, 5);
    }

    #[test]
    fn status_broadcast_is_ignored_and_stripped_on_sanitize() {
        let mut cache = UiCache::default();
        cache.upsert_chat(ChatSummary {
            jid: "status@broadcast".to_string(),
            last_timestamp: 9_999_999_999,
            ..Default::default()
        });
        assert!(!cache.chats.contains_key("status@broadcast"));

        cache.upsert_message(
            sample_msg("s1", "status@broadcast", 9_999_999_999, false, "story"),
            None,
            true,
        );
        assert!(!cache.chats.contains_key("status@broadcast"));
        assert!(!cache.messages.contains_key("status@broadcast"));

        // Legacy persisted status entry is removed on sanitize_and_migrate
        cache.chats.insert(
            "status@broadcast".to_string(),
            ChatSummary {
                jid: "status@broadcast".to_string(),
                last_timestamp: 9_999_999_999,
                ..Default::default()
            },
        );
        cache.messages.insert(
            "status@broadcast".to_string(),
            Arc::new(vec![sample_msg("s1", "status@broadcast", 100, false, "story")]),
        );
        cache.sanitize_and_migrate();
        assert!(!cache.chats.contains_key("status@broadcast"));
        assert!(!cache.messages.contains_key("status@broadcast"));
    }

    #[test]
    fn lid_mapping_rejects_foreign_lid_to_own_pn_and_repairs_poisoned_cache() {
        let mut cache = UiCache {
            own_jid: "6281110000001@s.whatsapp.net".to_string(),
            own_lid: "100000000000001@lid".to_string(),
            ..Default::default()
        };
        let own_pn = cache.own_jid.clone();
        let own_lid = cache.own_lid.clone();
        let peer_a_pn = "6281110000002@s.whatsapp.net".to_string();
        let peer_a_lid = "100000000000002@lid".to_string();
        let peer_b_lid = "100000000000003@lid".to_string();

        // Reproduce poisoned state
        cache.lid_to_pn.insert(own_lid.clone(), own_pn.clone());
        cache.lid_to_pn.insert(peer_a_lid.clone(), own_pn.clone());
        cache.lid_to_pn.insert(peer_b_lid.clone(), own_pn.clone());
        cache.contacts.insert(peer_a_pn.clone(), "Peer A".to_string());
        cache.contacts.insert(own_pn.clone(), "Peer A".to_string());
        cache.chats.insert(
            own_pn.clone(),
            ChatSummary {
                jid: own_pn.clone(),
                name: "Peer A".to_string(),
                ..Default::default()
            },
        );
        cache.chats.insert(
            "120363159552753674@newsletter".to_string(),
            ChatSummary {
                jid: "120363159552753674@newsletter".to_string(),
                last_timestamp: 9_999_999_999,
                ..Default::default()
            },
        );

        cache.sanitize_and_migrate();

        assert_eq!(cache.lid_to_pn.get(&own_lid), Some(&own_pn));
        assert!(!cache.lid_to_pn.contains_key(&peer_a_lid));
        assert!(!cache.lid_to_pn.contains_key(&peer_b_lid));
        assert!(!cache.contacts.contains_key(&own_pn));
        assert_eq!(cache.contacts.get(&peer_a_pn).map(String::as_str), Some("Peer A"));
        assert_eq!(cache.display_name(&own_pn), "Saved Messages (You)");
        assert!(!cache.chats.contains_key("120363159552753674@newsletter"));

        // Future attempts to map a foreign LID onto own_pn must be rejected
        assert!(cache.upsert_lid_mapping(&peer_a_lid, &own_pn).is_none());
        assert!(!cache.lid_to_pn.contains_key(&peer_a_lid));
        // Future attempt to map own_lid onto another PN must also be rejected
        assert!(cache.upsert_lid_mapping(&own_lid, &peer_a_pn).is_none());
        assert_eq!(cache.lid_to_pn.get(&own_lid), Some(&own_pn));
    }

    #[test]
    fn v2_migration_and_authoritative_lid_mappings_restore_real_identities() {
        let own_pn = "6281110000001@s.whatsapp.net".to_string();
        let own_lid = "100000000000001@lid".to_string();
        let alice_pn = "6281110000004@s.whatsapp.net".to_string();
        let alice_lid = "100000000000004@lid".to_string();
        let bob_pn = "6281110000005@s.whatsapp.net".to_string();
        let bob_lid = "100000000000002@lid".to_string();
        let peer_a_pn = "6281110000002@s.whatsapp.net".to_string();
        let peer_a_lid = "100000000000003@lid".to_string();

        let mut cache = UiCache {
            own_jid: own_pn.clone(),
            own_lid: own_lid.clone(),
            cache_version: 1,
            dark_mode: true,
            ..Default::default()
        };
        cache.contacts.insert(alice_pn.clone(), "Alice Contact".to_string());
        cache.contacts.insert(bob_pn.clone(), "Bob Contact".to_string());
        cache.contacts.insert(peer_a_pn.clone(), "Peer A".to_string());
        cache.contacts.insert(alice_lid.clone(), "Peer A".to_string());
        cache.contacts.insert(bob_lid.clone(), "Peer A".to_string());
        cache.contacts.insert(peer_a_lid.clone(), "Peer A".to_string());
        cache.contacts.insert(own_lid.clone(), "Peer A".to_string());
        cache.push_names.insert(own_pn.clone(), "Owner Name".to_string());

        cache.chats.insert(
            own_pn.clone(),
            ChatSummary {
                jid: own_pn.clone(),
                name: "Owner Name".to_string(),
                last_message: "blm coba".to_string(),
                last_timestamp: 1796430934,
                ..Default::default()
            },
        );
        cache.messages.insert(
            own_pn.clone(),
            Arc::new(vec![
                ChatMessage {
                    id: "self1".to_string(),
                    chat_jid: own_pn.clone(),
                    sender_jid: String::new(),
                    sender_name: "You".to_string(),
                    text: "tes".to_string(),
                    timestamp: 1796379513,
                    from_me: true,
                    media: None,
                    status: MessageStatus::Sent,
                    quoted_preview: None,
                    quoted_msg_id: None,
                    reactions: Vec::new(),
                    receipts: Vec::new(),
                    edited: false,
                    deleted: false,
                    starred: false,
                    forwarding_score: 0,
                    poll: None,
                    contacts: Vec::new(),
                },
                ChatMessage {
                    id: "misrouted1".to_string(),
                    chat_jid: own_pn.clone(),
                    sender_jid: own_lid.clone(),
                    sender_name: "Me".to_string(),
                    text: "blm coba".to_string(),
                    timestamp: 1796430934,
                    from_me: true,
                    media: None,
                    status: MessageStatus::Delivered,
                    quoted_preview: None,
                    quoted_msg_id: None,
                    reactions: Vec::new(),
                    receipts: Vec::new(),
                    edited: false,
                    deleted: false,
                    starred: false,
                    forwarding_score: 0,
                    poll: None,
                    contacts: Vec::new(),
                },
            ]),
        );

        cache.sanitize_and_migrate();
        assert_eq!(cache.cache_version, CURRENT_CACHE_VERSION);
        assert!(cache.dark_mode, "v1->v2 migration must preserve dark_mode");

        cache.apply_authoritative_lid_mappings(vec![
            (alice_lid.clone(), alice_pn.clone()),
            (bob_lid.clone(), bob_pn.clone()),
            (peer_a_lid.clone(), peer_a_pn.clone()),
            (own_lid.clone(), own_pn.clone()),
        ]);

        assert_eq!(cache.display_name(&alice_lid), "Alice Contact");
        assert_eq!(cache.display_name(&bob_lid), "Bob Contact");
        assert_eq!(cache.display_name(&peer_a_lid), "Peer A");
        assert_eq!(cache.display_name(&own_pn), "Saved Messages (You)");
        assert_eq!(cache.chats[&own_pn].last_message, "tes");
        assert_eq!(cache.chats[&own_pn].last_timestamp, 1796379513);
    }

    #[test]
    fn sticker_dedup_by_sha256_favorite_toggle_and_favorite_safe_eviction() {
        let mut cache = UiCache::default();
        let sha = vec![0xABu8; 32];
        let b64_hash = "q6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6s=".to_string();
        cache.upsert_sticker(SavedSticker {
            filehash: b64_hash.clone(),
            direct_path: Some("/v/fav_stk".to_string()),
            media_key: Some(vec![1u8; 32]),
            file_sha256: Some(sha.clone()),
            file_enc_sha256: Some(vec![2u8; 32]),
            file_length: 1200,
            mimetype: "image/webp".to_string(),
            local_path: None,
            is_favorite: true,
            origin: None,
            downloading: false,
        });

        let msg = ChatMessage {
            id: "stk_msg_1".to_string(),
            chat_jid: "628111@s.whatsapp.net".to_string(),
            sender_jid: "628111@s.whatsapp.net".to_string(),
            sender_name: "Tester".to_string(),
            text: String::new(),
            timestamp: 100,
            from_me: false,
            media: Some(crate::model::MediaAttachment {
                kind: MediaKind::Sticker,
                filename: "sticker.webp".to_string(),
                mime_type: "image/webp".to_string(),
                caption: None,
                local_path: Some(PathBuf::from("data/stickers/stk1.webp")),
                thumbnail_path: None,
                width: None,
                height: None,
                direct_path: Some("/v/fav_stk".to_string()),
                media_key: Some(vec![1u8; 32]),
                file_sha256: Some(sha.clone()),
                file_enc_sha256: Some(vec![2u8; 32]),
                file_length: 1200,
                view_once: false,
                view_once_opened: false,
                view_once_phone_only: false,
                duration_secs: None,
                video_note: false,
                gif_playback: false,
                page_count: None,
                downloading: false,
            }),
            status: MessageStatus::Delivered,
            quoted_preview: None,
            quoted_msg_id: None,
            reactions: Vec::new(),
            receipts: Vec::new(),
            edited: false,
            deleted: false,
            starred: false,
            forwarding_score: 0,
            poll: None,
            contacts: Vec::new(),
        };
        cache.upsert_message(msg.clone(), None, false);
        assert_eq!(cache.stickers.len(), 1, "Same sha256 in hex vs base64 must dedup");
        assert!(cache.stickers[0].is_favorite);
        assert_eq!(
            cache.stickers[0].local_path.as_deref(),
            Some(Path::new("data/stickers/stk1.webp"))
        );
        assert!(cache.is_sticker_favorited(&msg));

        // Toggling off then on again via message
        assert_eq!(cache.toggle_sticker_favorite_from_message(&msg), Some(false));
        assert!(!cache.is_sticker_favorited(&msg));
        assert_eq!(cache.toggle_sticker_favorite_from_message(&msg), Some(true));
        assert!(cache.is_sticker_favorited(&msg));

        // Flood with MAX_STICKERS + 20 non-favorites: favorite must NOT be evicted
        for i in 0..(MAX_STICKERS + 20) {
            let mut sha = vec![0u8; 32];
            sha[0] = (i & 0xFF) as u8;
            sha[1] = ((i >> 8) & 0xFF) as u8;
            cache.upsert_sticker(SavedSticker {
                filehash: format!("recent_{i}"),
                direct_path: Some(format!("/v/r{i}")),
                media_key: Some(vec![3u8; 32]),
                file_sha256: Some(sha),
                file_enc_sha256: Some(vec![4u8; 32]),
                file_length: 500,
                mimetype: "image/webp".to_string(),
                local_path: None,
                is_favorite: false,
                origin: None,
                downloading: false,
            });
        }
        assert_eq!(cache.stickers.len(), MAX_STICKERS);
        assert!(
            cache.is_sticker_favorited(&msg),
            "Favorite sticker must survive non-favorite cap eviction"
        );
    }

    #[test]
    fn group_receipts_track_read_and_delivered_per_member_with_lid_resolution() {
        let mut cache = UiCache::default();
        cache.own_jid = "6281110000001@s.whatsapp.net".to_string();
        cache.own_lid = "111222333@lid".to_string();
        let grp = "120363999@g.us";
        let m1_lid = "222333444@lid";
        let m1_pn = "6281110000006@s.whatsapp.net";
        let m2_pn = "6281110000002@s.whatsapp.net";
        cache.upsert_contact(m1_pn, Some(m1_pn), Some(m1_lid), "MFR");
        cache.upsert_contact(m2_pn, Some(m2_pn), None, "Peer A");
        cache.upsert_chat(ChatSummary {
            jid: grp.to_string(),
            name: "Grup Uji".to_string(),
            is_group: true,
            last_timestamp: 900,
            participants: vec![
                GroupMember {
                    jid: cache.own_jid.clone(),
                    phone_jid: None,
                    is_admin: true,
                    is_superadmin: false,
                },
                GroupMember {
                    jid: m1_lid.to_string(),
                    phone_jid: Some(m1_pn.to_string()),
                    is_admin: false,
                    is_superadmin: false,
                },
                GroupMember {
                    jid: m2_pn.to_string(),
                    phone_jid: Some(m2_pn.to_string()),
                    is_admin: false,
                    is_superadmin: false,
                },
            ],
            ..Default::default()
        });

        let mut outgoing = sample_msg("g_out_1", grp, 1_000, true, "halo grup");
        outgoing.status = MessageStatus::Sent;
        cache.upsert_message(outgoing.clone(), None, false);

        cache.apply_receipt(
            grp,
            &["g_out_1".to_string()],
            MessageStatus::Delivered,
            Some(m1_lid),
            1_010,
            false,
        );
        cache.apply_receipt(
            grp,
            &["g_out_1".to_string()],
            MessageStatus::Read,
            Some(m1_pn),
            1_025,
            false,
        );
        // Only 1 of 2 other members delivered+read -> must still be Sent until all 2 receive
        assert_eq!(cache.messages[grp][0].status, MessageStatus::Sent);

        cache.apply_receipt(
            grp,
            &["g_out_1".to_string()],
            MessageStatus::Delivered,
            Some(m2_pn),
            1_015,
            false,
        );
        // Self-receipt must never enter per-recipient list
        cache.apply_receipt(
            grp,
            &["g_out_1".to_string()],
            MessageStatus::Read,
            Some(&cache.own_jid.clone()),
            1_030,
            false,
        );

        let saved = &cache.messages[grp][0];
        // Both members received, 1 read + 1 delivered -> grey Delivered ticks
        assert_eq!(saved.status, MessageStatus::Delivered);
        assert_eq!(saved.receipts.len(), 2, "Expected 2 distinct member receipts");
        let r1 = saved.receipts.iter().find(|r| r.user_jid == m1_pn).unwrap();
        assert_eq!(r1.delivered_at, Some(1_010));
        assert_eq!(r1.read_at, Some(1_025));
        let r2 = saved.receipts.iter().find(|r| r.user_jid == m2_pn).unwrap();
        assert_eq!(r2.delivered_at, Some(1_015));
        assert_eq!(r2.read_at, None);

        // Once all other members read, status upgrades to Read
        cache.apply_receipt(
            grp,
            &["g_out_1".to_string()],
            MessageStatus::Read,
            Some(m2_pn),
            1_035,
            false,
        );
        assert_eq!(cache.messages[grp][0].status, MessageStatus::Read);

        // Subsequent message upsert must preserve accumulated receipts
        cache.upsert_message(outgoing, None, false);
        assert_eq!(cache.messages[grp][0].receipts.len(), 2);
    }

    #[test]
    fn formatted_phone_number_hides_groups_and_unmapped_lids() {
        let mut cache = UiCache::default();
        cache.upsert_lid_mapping("1122334455@lid", "6281110006463@s.whatsapp.net");

        assert_eq!(
            cache.formatted_phone_number("6281110006463@s.whatsapp.net"),
            Some("+62 811-1000-6463".to_string())
        );
        assert_eq!(
            cache.formatted_phone_number("1122334455@lid"),
            Some("+62 811-1000-6463".to_string())
        );
        assert_eq!(cache.formatted_phone_number("9988776655@lid"), None);
        assert_eq!(cache.formatted_phone_number("120363888999@g.us"), None);
    }

    #[test]
    fn canonical_sync_mutators_apply_across_lid_and_pn() {
        let mut cache = UiCache::default();
        let pn = "6281234567890@s.whatsapp.net";
        let lid = "777888999@lid";
        cache.upsert_lid_mapping(lid, pn);
        cache.upsert_chat(ChatSummary {
            jid: pn.to_string(),
            name: "Budi".to_string(),
            unread_count: 3,
            last_timestamp: 200,
            ..Default::default()
        });
        cache.upsert_message(sample_msg("m_1", pn, 200, false, "halo budi"), None, false);

        cache.mark_chat_read(lid);
        assert_eq!(cache.chats[pn].unread_count, 0);

        cache.set_pinned(lid, true);
        cache.set_muted(lid, true);
        cache.set_archived(lid, true);
        assert!(cache.chats[pn].pinned);
        assert!(cache.chats[pn].muted);
        assert!(cache.chats[pn].archived);

        cache.apply_reaction(lid, "m_1", pn, "❤️");
        assert_eq!(cache.messages[pn][0].reactions, vec![(pn.to_string(), "❤️".to_string())]);
    }

    #[test]
    fn chat_sync_range_and_incoming_read_items_format_dm_and_group() {
        let mut cache = UiCache::default();
        let dm = "628111222333@s.whatsapp.net";
        let dm_lid = "555666@lid";
        cache.upsert_lid_mapping(dm_lid, dm);
        cache.upsert_chat(ChatSummary {
            jid: dm.to_string(),
            name: "Andi".to_string(),
            last_timestamp: 500,
            ..Default::default()
        });
        cache.upsert_message(sample_msg("dm_1", dm, 400, false, "hi"), None, false);
        cache.upsert_message(sample_msg("tmp_99", dm, 510, true, "sending"), None, false);

        let items = cache.collect_incoming_read_items(dm_lid, 20);
        assert_eq!(items, vec![("dm_1".to_string(), None)]);
        let (ts, keys) = cache.chat_sync_range(dm_lid).expect("Sync range expected");
        assert_eq!(ts, 400);
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].id, "dm_1");

        let grp = "120363111222@g.us";
        let sender = "628999888777@s.whatsapp.net";
        let mut gmsg = sample_msg("g_1", grp, 600, false, "halo grup");
        gmsg.sender_jid = sender.to_string();
        cache.upsert_message(gmsg, None, false);

        let gitems = cache.collect_incoming_read_items(grp, 20);
        assert_eq!(gitems, vec![("g_1".to_string(), Some(sender.to_string()))]);
    }

    #[test]
    fn search_messages_global_returns_newest_matches() {
        let mut cache = UiCache::default();
        cache.upsert_message(sample_msg("m_old", "6281@s.whatsapp.net", 100, false, "rapat besok"), None, false);
        cache.upsert_message(sample_msg("m_new", "6282@s.whatsapp.net", 300, true, "jadwal RAPAT diubah"), None, false);
        cache.upsert_message(sample_msg("m_other", "6283@s.whatsapp.net", 500, false, "makan siang"), None, false);

        let hits = cache.search_messages_global("rapat", 10);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].1, "m_new");
        assert_eq!(hits[1].1, "m_old");
    }

    #[test]
    fn search_messages_global_ignores_synthetic_photo_filename_and_matches_docs_and_polls() {
        let mut cache = UiCache::default();
        let chat = "628199@s.whatsapp.net";
        let mut photo_msg = sample_msg("m_photo", chat, 100, false, "");
        photo_msg.media = Some(crate::model::MediaAttachment {
            kind: MediaKind::Image,
            filename: "image.jpg".to_string(),
            mime_type: "image/jpeg".to_string(),
            caption: None,
            local_path: None,
            thumbnail_path: None,
            width: None,
            height: None,
            direct_path: None,
            media_key: None,
            file_sha256: None,
            file_enc_sha256: None,
            file_length: 1024,
            view_once: false,
            view_once_opened: false,
            view_once_phone_only: false,
            duration_secs: None,
            video_note: false,
            gif_playback: false,
            page_count: None,
            downloading: false,
        });
        cache.upsert_message(photo_msg, None, false);

        let mut doc_msg = sample_msg("m_doc", chat, 200, false, "");
        doc_msg.media = Some(crate::model::MediaAttachment {
            kind: MediaKind::Document,
            filename: "Jadwal_Ujian.pdf".to_string(),
            mime_type: "application/pdf".to_string(),
            caption: None,
            local_path: None,
            thumbnail_path: None,
            width: None,
            height: None,
            direct_path: None,
            media_key: None,
            file_sha256: None,
            file_enc_sha256: None,
            file_length: 2048,
            view_once: false,
            view_once_opened: false,
            view_once_phone_only: false,
            duration_secs: None,
            video_note: false,
            gif_playback: false,
            page_count: None,
            downloading: false,
        });
        cache.upsert_message(doc_msg, None, false);

        let mut poll_msg = sample_msg("m_poll", chat, 300, false, "");
        poll_msg.poll = Some(crate::model::PollData {
            question: "Pilih hari libur".to_string(),
            options: vec!["Sabtu".to_string(), "Minggu".to_string()],
            selectable_count: 1,
            message_secret: None,
            creator_jid: String::new(),
            votes: HashMap::new(),
        });
        cache.upsert_message(poll_msg, None, false);

        assert!(cache.search_messages_global("image.jpg", 10).is_empty());
        assert_eq!(
            cache.search_messages_global("jadwal_ujian", 10).into_iter().map(|h| h.1).collect::<Vec<_>>(),
            vec!["m_doc".to_string()]
        );
        assert_eq!(
            cache.search_messages_global("minggu", 10).into_iter().map(|h| h.1).collect::<Vec<_>>(),
            vec!["m_poll".to_string()]
        );
    }

    #[test]
    fn cache_keeps_more_than_300_messages_and_canonicalizes_history_chats() {
        let mut cache = UiCache::default();
        let pn = "6281234567890@s.whatsapp.net";
        let lid = "998877665544@lid";
        cache.upsert_lid_mapping(lid, pn);
        cache.upsert_chat(ChatSummary {
            jid: pn.to_string(),
            name: "Budi".to_string(),
            last_timestamp: 5000,
            last_message: "Latest".to_string(),
            ..Default::default()
        });
        cache.upsert_chat(ChatSummary {
            jid: lid.to_string(),
            name: String::new(),
            last_timestamp: 0,
            ..Default::default()
        });
        assert_eq!(cache.chats.len(), 1);
        assert_eq!(cache.chats[pn].last_timestamp, 5000);
        assert_eq!(cache.chats[pn].last_message, "Latest");

        for i in 1..=450_i64 {
            cache.upsert_message(
                sample_msg(&format!("msg_{i}"), pn, 1000 + i, i % 2 == 0, &format!("Body {i}")),
                None,
                false,
            );
        }
        cache.upsert_message(sample_msg("tmp_0", pn, 900, true, "pending local"), None, false);
        assert_eq!(cache.messages[pn].len(), 451);
        assert_eq!(
            cache.oldest_synced_message(lid),
            Some(("msg_1".to_string(), false, 1001))
        );
    }

    #[test]
    fn group_placeholder_name_is_replaced_by_real_subject() {
        let mut cache = UiCache::default();
        let gjid = "120363777888999@g.us";
        cache.upsert_chat(ChatSummary {
            jid: gjid.to_string(),
            name: "Group Chat".to_string(),
            is_group: true,
            last_timestamp: 100,
            ..Default::default()
        });
        assert_eq!(cache.chats[gjid].name, "");
        assert_eq!(cache.display_name(gjid), "Group Chat");

        cache.upsert_chat(ChatSummary {
            jid: gjid.to_string(),
            name: "Campus Club".to_string(),
            is_group: true,
            last_timestamp: 0,
            ..Default::default()
        });
        assert_eq!(cache.display_name(gjid), "Campus Club");

        // Group renames from server update existing chat name immediately
        cache.upsert_chat(ChatSummary {
            jid: gjid.to_string(),
            name: "FPC '24 Official".to_string(),
            is_group: true,
            last_timestamp: 200,
            ..Default::default()
        });
        assert_eq!(cache.display_name(gjid), "FPC '24 Official");

        // sanitize_and_migrate cleans persisted "Group Chat" placeholder
        cache.chats.get_mut(gjid).unwrap().name = "Group Chat".to_string();
        cache.sanitize_and_migrate();
        assert_eq!(cache.chats[gjid].name, "");
    }

    #[test]
    fn upsert_message_preserves_status_reactions_edits_deletes_and_local_media() {
        let mut cache = UiCache::default();
        let chat = "628111222333@s.whatsapp.net";
        let mut msg = ChatMessage {
            id: "m_merge_1".to_string(),
            chat_jid: chat.to_string(),
            sender_jid: chat.to_string(),
            sender_name: "You".to_string(),
            text: "foto awal".to_string(),
            timestamp: 500,
            from_me: true,
            media: Some(crate::model::MediaAttachment {
                kind: MediaKind::Image,
                filename: "img.jpg".to_string(),
                mime_type: "image/jpeg".to_string(),
                caption: Some("foto awal".to_string()),
                local_path: Some(PathBuf::from("data/media/img.jpg")),
                thumbnail_path: Some(PathBuf::from("data/media/thumb.jpg")),
                width: Some(800),
                height: Some(600),
                direct_path: Some("/v/img".to_string()),
                media_key: None,
                file_sha256: None,
                file_enc_sha256: None,
                file_length: 1200,
                view_once: false,
                view_once_opened: false,
                view_once_phone_only: false,
                duration_secs: None,
                video_note: false,
                gif_playback: false,
                page_count: None,
                downloading: false,
            }),
            status: MessageStatus::Read,
            quoted_preview: Some("balas ini".to_string()),
            quoted_msg_id: Some("q_1".to_string()),
            reactions: vec![(chat.to_string(), "❤️".to_string())],
            receipts: vec![MessageReceipt {
                user_jid: chat.to_string(),
                delivered_at: Some(501),
                read_at: Some(505),
                played_at: None,
            }],
            edited: true,
            deleted: false,
            starred: true,
            forwarding_score: 0,
            poll: None,
            contacts: Vec::new(),
        };
        msg.text = "foto diedit".to_string();
        cache.upsert_message(msg, None, false);

        // Simulated stale HistorySync redelivery of the same message id
        let mut stale = sample_msg("m_merge_1", chat, 500, true, "foto awal");
        stale.status = MessageStatus::Sent;
        stale.media = Some(crate::model::MediaAttachment {
            kind: MediaKind::Image,
            filename: "img.jpg".to_string(),
            mime_type: "image/jpeg".to_string(),
            caption: Some("foto awal".to_string()),
            local_path: None,
            thumbnail_path: None,
            width: Some(800),
            height: Some(600),
            direct_path: Some("/v/img".to_string()),
            media_key: None,
            file_sha256: None,
            file_enc_sha256: None,
            file_length: 1200,
            view_once: false,
            view_once_opened: false,
            view_once_phone_only: false,
            duration_secs: None,
            video_note: false,
            gif_playback: false,
            page_count: None,
            downloading: false,
        });
        cache.upsert_message(stale.clone(), None, false);

        let cur = &cache.messages[chat][0];
        assert_eq!(cur.status, MessageStatus::Read);
        assert!(cur.edited);
        assert_eq!(cur.text, "foto diedit");
        assert!(cur.starred);
        assert_eq!(cur.reactions.len(), 1);
        assert_eq!(cur.receipts.len(), 1);
        assert_eq!(cur.quoted_msg_id.as_deref(), Some("q_1"));
        assert_eq!(
            cur.media.as_ref().unwrap().local_path.as_deref(),
            Some(Path::new("data/media/img.jpg"))
        );

        // Once revoked, subsequent upsert must remain revoked
        cache.apply_revoke(chat, "m_merge_1");
        cache.upsert_message(stale, None, false);
        assert!(cache.messages[chat][0].deleted);
        assert_eq!(cache.messages[chat][0].text, "Message deleted");
        assert!(cache.messages[chat][0].media.is_none());
    }

    #[test]
    fn replace_temp_message_deduplicates_when_live_echo_arrived_first() {
        let mut cache = UiCache::default();
        let chat = "628111333444@s.whatsapp.net";
        let mut tmp = sample_msg("tmp_101", chat, 1000, true, "halo");
        tmp.status = MessageStatus::Sending;
        tmp.media = Some(crate::model::MediaAttachment {
            kind: MediaKind::Image,
            filename: "out.jpg".to_string(),
            mime_type: "image/jpeg".to_string(),
            caption: None,
            local_path: Some(PathBuf::from("local/out.jpg")),
            thumbnail_path: None,
            width: None,
            height: None,
            direct_path: None,
            media_key: None,
            file_sha256: None,
            file_enc_sha256: None,
            file_length: 100,
            view_once: false,
            view_once_opened: false,
            view_once_phone_only: false,
            duration_secs: None,
            video_note: false,
            gif_playback: false,
            page_count: None,
            downloading: false,
        });
        cache.upsert_message(tmp, Some(chat), false);

        // Live server echo arrives before MessageSendResult
        let mut echo = sample_msg("SERVER_MSG_1", chat, 1001, true, "halo");
        echo.status = MessageStatus::Delivered;
        cache.upsert_message(echo, Some(chat), false);
        assert_eq!(cache.messages[chat].len(), 2);

        cache.replace_temp_message(chat, "tmp_101", Some("SERVER_MSG_1".to_string()), None);
        assert_eq!(cache.messages[chat].len(), 1);
        assert_eq!(cache.messages[chat][0].id, "SERVER_MSG_1");
        assert_eq!(cache.messages[chat][0].status, MessageStatus::Delivered);
        assert_eq!(
            cache.messages[chat][0]
                .media
                .as_ref()
                .unwrap()
                .local_path
                .as_deref(),
            Some(Path::new("local/out.jpg"))
        );
    }

    #[test]
    fn authoritative_history_sync_clears_stale_unread_and_canonical_lid_resolves() {
        let mut cache = UiCache::default();
        let pn = "6281234567000@s.whatsapp.net";
        let lid = "444555666777@lid";
        cache.upsert_lid_mapping(lid, pn);
        assert_eq!(cache.canonical_chat_jid(lid), pn);

        cache.upsert_contact(pn, Some(pn), Some(lid), "Rina");
        cache.upsert_chat_with_sync(
            ChatSummary {
                jid: pn.to_string(),
                name: "Rina".to_string(),
                unread_count: 5,
                last_timestamp: 2000,
                ..Default::default()
            },
            true,
        );
        assert_eq!(cache.chats[pn].unread_count, 5);

        // Non-authoritative update (e.g. SyncAllGroups) must NOT wipe unread_count
        cache.upsert_chat_with_sync(
            ChatSummary {
                jid: pn.to_string(),
                name: "Rina".to_string(),
                unread_count: 0,
                last_timestamp: 2000,
                ..Default::default()
            },
            false,
        );
        assert_eq!(cache.chats[pn].unread_count, 5);

        // Authoritative sync from phone read state clears stale unread badge
        cache.upsert_chat_with_sync(
            ChatSummary {
                jid: pn.to_string(),
                name: "Rina".to_string(),
                unread_count: 0,
                last_timestamp: 2000,
                ..Default::default()
            },
            true,
        );
        assert_eq!(cache.chats[pn].unread_count, 0);

        // Removing saved contact clears stale address-book name
        cache.remove_contact(lid);
        assert!(!cache.contacts.contains_key(pn));
        assert_eq!(cache.display_name(pn), "+62 812-3456-7000");
    }

    #[test]
    fn lid_only_mapped_chat_migrates_to_pn_and_deduplicates_receipts() {
        let mut cache = UiCache::default();
        let lid = "277502903722233@lid";
        let pn = "6281110000006@s.whatsapp.net";
        cache.upsert_lid_mapping(lid, pn);
        cache.chats.insert(
            lid.to_string(),
            ChatSummary {
                jid: lid.to_string(),
                name: "277502903722233".to_string(),
                last_timestamp: 500,
                unread_count: 1,
                ..Default::default()
            },
        );
        cache.messages.insert(
            lid.to_string(),
            Arc::new(vec![ChatMessage {
                id: "MSG_LID_1".to_string(),
                chat_jid: lid.to_string(),
                sender_jid: lid.to_string(),
                sender_name: "MFR".to_string(),
                text: "cek".to_string(),
                timestamp: 500,
                from_me: true,
                media: None,
                status: MessageStatus::Sent,
                quoted_preview: None,
                quoted_msg_id: None,
                reactions: Vec::new(),
                receipts: vec![
                    MessageReceipt {
                        user_jid: lid.to_string(),
                        delivered_at: Some(501),
                        read_at: None,
                        played_at: None,
                    },
                    MessageReceipt {
                        user_jid: pn.to_string(),
                        delivered_at: Some(502),
                        read_at: Some(510),
                        played_at: None,
                    },
                ],
                edited: false,
                deleted: false,
                starred: false,
                forwarding_score: 0,
                poll: None,
                contacts: Vec::new(),
            }]),
        );

        cache.sanitize_and_migrate();
        assert!(!cache.chats.contains_key(lid), "LID-only chat must migrate to PN");
        assert!(cache.chats.contains_key(pn), "PN chat must exist after migration");
        assert_eq!(cache.messages[pn].len(), 1);
        assert_eq!(cache.messages[pn][0].receipts.len(), 1);
        assert_eq!(cache.messages[pn][0].receipts[0].user_jid, pn);
        assert_eq!(cache.messages[pn][0].receipts[0].delivered_at, Some(501));
        assert_eq!(cache.messages[pn][0].receipts[0].read_at, Some(510));
    }

    #[test]
    fn group_tick_status_follows_real_whatsapp_all_members_rule() {
        use crate::model::GroupMember;
        let mut cache = UiCache::default();
        let own = "628111111111@s.whatsapp.net";
        let a = "628222222222@s.whatsapp.net";
        let b = "628333333333@s.whatsapp.net";
        let b_lid = "123456789@lid";
        let grp = "120363999000@g.us";
        cache.own_jid = own.to_string();
        cache.upsert_lid_mapping(b_lid, b);
        cache.upsert_chat(ChatSummary {
            jid: grp.to_string(),
            name: "Tim Inti".to_string(),
            is_group: true,
            last_timestamp: 1000,
            participants: vec![
                GroupMember {
                    jid: own.to_string(),
                    phone_jid: None,
                    is_admin: false,
                    is_superadmin: false,
                },
                GroupMember {
                    jid: a.to_string(),
                    phone_jid: None,
                    is_admin: false,
                    is_superadmin: false,
                },
                GroupMember {
                    jid: b.to_string(),
                    phone_jid: None,
                    is_admin: false,
                    is_superadmin: false,
                },
            ],
            ..Default::default()
        });
        cache.upsert_message(
            sample_msg("GM_1", grp, 1000, true, "siap"),
            Some(grp),
            false,
        );

        // One member reads -> still single-tick Sent because member B has not received it
        cache.apply_receipt(
            grp,
            &["GM_1".to_string()],
            MessageStatus::Read,
            Some(a),
            1005,
            false,
        );
        assert_eq!(cache.messages[grp][0].status, MessageStatus::Sent);

        // Second member (via LID) receives -> ALL 2 non-self members received -> grey double-tick Delivered
        cache.apply_receipt(
            grp,
            &["GM_1".to_string()],
            MessageStatus::Delivered,
            Some(b_lid),
            1006,
            false,
        );
        assert_eq!(cache.messages[grp][0].status, MessageStatus::Delivered);

        // Second member reads -> ALL 2 non-self members read -> blue double-tick Read
        cache.apply_receipt(
            grp,
            &["GM_1".to_string()],
            MessageStatus::Read,
            Some(b),
            1010,
            false,
        );
        assert_eq!(cache.messages[grp][0].status, MessageStatus::Read);
        assert_eq!(cache.messages[grp][0].receipts.len(), 2);
    }

    #[test]
    fn appstate_range_sync_and_keep_chats_archived_preserve_newer_messages() {
        let mut cache = UiCache::default();
        let dm = "628444444444@s.whatsapp.net";
        cache.keep_chats_archived = true;
        cache.upsert_chat(ChatSummary {
            jid: dm.to_string(),
            name: "Budi".to_string(),
            archived: true,
            unread_count: 1,
            last_timestamp: 2000,
            ..Default::default()
        });
        cache.upsert_message(sample_msg("M_OLD", dm, 1500, false, "lama"), Some(dm), false);
        cache.upsert_message(sample_msg("M_NEW", dm, 2000, false, "baru"), Some(dm), false);
        assert!(cache.chats[dm].archived, "keep_chats_archived must keep chat archived on incoming msg");

        // Stale from_full_sync read/archive event must NOT clobber newer chat timestamp
        cache.apply_read_state_sync(dm, true, Some(1500), true);
        assert_eq!(cache.chats[dm].unread_count, 1);

        // Range clear keeps messages newer than range_ts AND keeps starred messages when !delete_starred
        cache.set_message_starred(dm, "M_OLD", true);
        cache.clear_chat_messages_range(dm, Some(1800), false);
        assert_eq!(cache.messages[dm].len(), 2);
        cache.clear_chat_messages_range(dm, Some(1800), true);
        assert_eq!(cache.messages[dm].len(), 1);
        assert_eq!(cache.messages[dm][0].id, "M_NEW");

        // Range delete refuses to delete chat when newer message exists
        assert!(!cache.delete_chat_range(dm, Some(1800)));
        assert!(cache.chats.contains_key(dm));
        assert!(cache.delete_chat_range(dm, Some(2000)));
        assert!(!cache.chats.contains_key(dm));
    }

    #[test]
    fn view_once_migration_snippet_and_opened_state_sync() {
        let mut cache = UiCache::default();
        let dm = "628555555555@s.whatsapp.net";
        cache.upsert_chat(ChatSummary {
            jid: dm.to_string(),
            name: "Bob".to_string(),
            last_message: "[View Once] foto baru".to_string(),
            last_timestamp: 500,
            ..Default::default()
        });

        // Legacy outgoing opened view-once with played_at receipt
        let mut out_msg = sample_msg("VO_OUT", dm, 400, true, "[View Once]");
        out_msg.media = Some(crate::model::MediaAttachment {
            kind: MediaKind::Image,
            filename: "image.jpg".to_string(),
            mime_type: "image/jpeg".to_string(),
            caption: None,
            local_path: None,
            thumbnail_path: Some(PathBuf::from("data/media/thumb_vo.jpg")),
            width: None,
            height: None,
            direct_path: None,
            media_key: None,
            file_sha256: None,
            file_enc_sha256: None,
            file_length: 0,
            view_once: false,
            view_once_opened: false,
            view_once_phone_only: false,
            duration_secs: None,
            video_note: false,
            gif_playback: false,
            page_count: None,
            downloading: false,
        });
        out_msg.receipts.push(MessageReceipt {
            user_jid: dm.to_string(),
            delivered_at: Some(401),
            read_at: Some(402),
            played_at: Some(403),
        });

        // Legacy incoming unopened view-once with download keys and caption
        let mut in_msg = sample_msg("VO_IN", dm, 500, false, "[View Once] foto baru");
        in_msg.media = Some(crate::model::MediaAttachment {
            kind: MediaKind::Image,
            filename: "image.jpg".to_string(),
            mime_type: "image/jpeg".to_string(),
            caption: Some("foto baru".to_string()),
            local_path: None,
            thumbnail_path: Some(PathBuf::from("data/media/thumb_vo_in.jpg")),
            width: Some(720),
            height: Some(1600),
            direct_path: Some("/o1/v/vo".to_string()),
            media_key: Some(vec![7u8; 32]),
            file_sha256: Some(vec![8u8; 32]),
            file_enc_sha256: Some(vec![9u8; 32]),
            file_length: 9000,
            view_once: false,
            view_once_opened: false,
            view_once_phone_only: false,
            duration_secs: None,
            video_note: false,
            gif_playback: false,
            page_count: None,
            downloading: false,
        });

        cache.messages.insert(dm.to_string(), Arc::new(vec![out_msg, in_msg]));
        cache.sanitize_and_migrate();

        let msgs = &cache.messages[dm];
        assert!(msgs[0].is_view_once());
        assert!(msgs[0].is_view_once_opened());
        assert_eq!(msgs[0].text, "");
        assert!(msgs[0].media.as_ref().unwrap().thumbnail_path.is_none());

        assert!(msgs[1].is_view_once());
        assert!(!msgs[1].is_view_once_opened());
        assert_eq!(msgs[1].text, "foto baru");
        assert!(msgs[1].media.as_ref().unwrap().thumbnail_path.is_none());
        assert_eq!(cache.chats[dm].last_message, "View once photo: foto baru");

        // PlayedSelf sync flips unopened incoming view once to Opened and refreshes sidebar snippet
        cache.mark_view_once_opened(dm, &["VO_IN".to_string()]);
        assert!(cache.messages[dm][1].is_view_once_opened());
        assert_eq!(cache.chats[dm].last_message, "Opened");
    }

    #[test]
    fn groups_metadata_sync_prunes_community_parents_and_sanitize_removes_ghost_groups() {
        let mut cache = UiCache::default();
        let parent_jid = "120363407210681296@g.us";
        let sub_jid = "120363427734100218@g.us";
        let ghost_jid = "120363000000000000@g.us";
        let pinned_jid = "120363111111111111@g.us";

        cache.upsert_chat(ChatSummary {
            jid: parent_jid.to_string(),
            name: "Annual Tech Meetup".to_string(),
            is_group: true,
            last_timestamp: 1_796_498_152,
            ..Default::default()
        });
        cache.upsert_chat(ChatSummary {
            jid: sub_jid.to_string(),
            name: "Group Chat".to_string(),
            is_group: true,
            last_timestamp: 1_796_498_150,
            ..Default::default()
        });
        cache.upsert_message(sample_msg("sub_1", sub_jid, 1_796_498_150, false, "halo"), None, false);

        cache.upsert_chat(ChatSummary {
            jid: ghost_jid.to_string(),
            name: "Old Unused Group".to_string(),
            is_group: true,
            last_timestamp: 0,
            ..Default::default()
        });
        cache.upsert_chat(ChatSummary {
            jid: pinned_jid.to_string(),
            name: "Pinned Group".to_string(),
            is_group: true,
            last_timestamp: 0,
            pinned: true,
            ..Default::default()
        });

        cache.sanitize_and_migrate();
        assert!(!cache.chats.contains_key(ghost_jid), "Empty ts=0 ghost group must be pruned");
        assert!(cache.chats.contains_key(pinned_jid), "Pinned group must be preserved");

        cache.apply_groups_metadata_sync(
            vec![(sub_jid.to_string(), "PUDIDI MM(ic) 2026".to_string())],
            vec![parent_jid.to_string()],
        );
        assert!(!cache.chats.contains_key(parent_jid), "Community parent must be removed");
        assert_eq!(cache.chats[sub_jid].name, "PUDIDI MM(ic) 2026");
        assert_eq!(cache.messages[sub_jid].len(), 1);
    }

    #[test]
    fn pin_mute_archive_before_history_sync_apply_when_chat_arrives() {
        let mut cache = UiCache::default();
        let jid1 = "120363249551595112@g.us";
        let jid2 = "628111222333@s.whatsapp.net";

        cache.set_pinned(jid1, true);
        cache.set_muted(jid1, true);
        cache.apply_archive_sync(jid1, true, None, true);

        cache.set_pinned(jid2, true);
        cache.set_muted(jid2, true);
        cache.apply_archive_sync(jid2, true, None, true);

        cache.upsert_chat_with_sync(
            ChatSummary {
                jid: jid1.to_string(),
                name: "TUGAS ANJAY".to_string(),
                is_group: true,
                last_timestamp: 1000,
                ..Default::default()
            },
            true,
        );
        assert!(cache.chats[jid1].pinned);
        assert!(cache.chats[jid1].muted);
        assert!(cache.chats[jid1].archived);

        cache.upsert_message(
            sample_msg("m_1", jid2, 2000, false, "halo"),
            None,
            false,
        );
        assert!(cache.chats[jid2].pinned);
        assert!(cache.chats[jid2].muted);
        assert!(cache.chats[jid2].archived);
    }

    #[test]
    fn recent_history_sync_does_not_clobber_pinned_muted_archived() {
        let mut cache = UiCache::default();
        let jid = "120363404522698106@g.us";

        cache.upsert_chat(ChatSummary {
            jid: jid.to_string(),
            name: "PSDM LAGI AJ".to_string(),
            is_group: true,
            last_timestamp: 1000,
            ..Default::default()
        });
        cache.set_pinned(jid, true);
        cache.set_muted(jid, true);
        cache.set_archived(jid, true);

        cache.upsert_chat_with_sync(
            ChatSummary {
                jid: jid.to_string(),
                name: "PSDM LAGI AJ".to_string(),
                is_group: true,
                last_timestamp: 1500,
                unread_count: 4,
                pinned: false,
                muted: false,
                archived: false,
                ..Default::default()
            },
            true,
        );

        let chat = &cache.chats[jid];
        assert_eq!(chat.unread_count, 4);
        assert!(chat.pinned);
        assert!(chat.muted);
        assert!(chat.archived);
    }

    #[test]
    fn appstate_unpin_overrides_stale_history_sync_pin() {
        let mut cache = UiCache::default();
        let jid = "120363249551595112@g.us";

        cache.set_pinned(jid, false);
        cache.upsert_chat_with_sync(
            ChatSummary {
                jid: jid.to_string(),
                name: "TUGAS ANJAY".to_string(),
                is_group: true,
                last_timestamp: 1200,
                pinned: true,
                ..Default::default()
            },
            true,
        );
        assert!(!cache.chats[jid].pinned);
    }

    #[test]
    fn lid_to_pn_migration_preserves_pending_appstate_pin() {
        let mut cache = UiCache::default();
        let lid = "777888999@lid";
        let pn = "6281234567890@s.whatsapp.net";

        cache.set_pinned(lid, true);
        cache.upsert_lid_mapping(lid, pn);
        cache.upsert_chat_with_sync(
            ChatSummary {
                jid: pn.to_string(),
                name: "Budi".to_string(),
                last_timestamp: 500,
                pinned: false,
                ..Default::default()
            },
            true,
        );

        assert!(cache.chats[pn].pinned);
    }

    #[test]
    fn live_message_auto_unarchives_and_prevents_history_rearchive() {
        let mut cache = UiCache::default();
        let jid = "628999000111@s.whatsapp.net";
        cache.keep_chats_archived = false;
        cache.upsert_chat(ChatSummary {
            jid: jid.to_string(),
            name: "Teman".to_string(),
            last_timestamp: 100,
            ..Default::default()
        });
        cache.set_archived(jid, true);
        assert!(cache.chats[jid].archived);

        cache.upsert_message(
            sample_msg("live_1", jid, 200, false, "ping"),
            None,
            true,
        );
        assert!(!cache.chats[jid].archived);

        cache.upsert_chat_with_sync(
            ChatSummary {
                jid: jid.to_string(),
                name: "Teman".to_string(),
                last_timestamp: 200,
                archived: true,
                ..Default::default()
            },
            true,
        );
        assert!(!cache.chats[jid].archived);
    }

    #[test]
    fn legacy_cache_json_defaults_chat_flags_synced_false() {
        let json = r#"{
            "chats": {},
            "messages": {},
            "push_names": {},
            "dark_mode": false,
            "muted": false,
            "cache_version": 3
        }"#;
        let cache: UiCache = serde_json::from_str(json).expect("deserialize legacy cache");
        assert!(!cache.chat_flags_synced);
    }

    #[test]
    fn upsert_sticker_upgrades_expired_direct_path_and_origin_from_chat_message() {
        let mut cache = UiCache::default();
        let sha = vec![0xCDu8; 32];
        cache.upsert_sticker(SavedSticker {
            filehash: "zc3Nzc3Nzc3Nzc3Nzc3Nzc3Nzc3Nzc3Nzc3Nzc3Nzc0=".to_string(),
            direct_path: Some("/v/t62?oe=60000000".to_string()),
            media_key: Some(vec![1u8; 32]),
            file_sha256: Some(sha.clone()),
            file_enc_sha256: Some(vec![2u8; 32]),
            file_length: 1000,
            mimetype: "image/webp".to_string(),
            local_path: None,
            is_favorite: true,
            origin: None,
            downloading: false,
        });

        let msg = ChatMessage {
            id: "MSG_STK_NEW".to_string(),
            chat_jid: "628111222333@s.whatsapp.net".to_string(),
            sender_jid: "628111222333@s.whatsapp.net".to_string(),
            sender_name: "Teman".to_string(),
            text: String::new(),
            timestamp: 1000,
            from_me: false,
            media: Some(crate::model::MediaAttachment {
                kind: MediaKind::Sticker,
                filename: "sticker.webp".to_string(),
                mime_type: "image/webp".to_string(),
                caption: None,
                local_path: None,
                thumbnail_path: None,
                width: None,
                height: None,
                direct_path: Some("/v/t62?oe=7F000000".to_string()),
                media_key: Some(vec![9u8; 32]),
                file_sha256: Some(sha),
                file_enc_sha256: Some(vec![8u8; 32]),
                file_length: 1200,
                view_once: false,
                view_once_opened: false,
                view_once_phone_only: false,
                duration_secs: None,
                video_note: false,
                gif_playback: false,
                page_count: None,
                downloading: false,
            }),
            status: MessageStatus::Delivered,
            quoted_preview: None,
            quoted_msg_id: None,
            reactions: Vec::new(),
            receipts: Vec::new(),
            edited: false,
            deleted: false,
            starred: false,
            forwarding_score: 0,
            poll: None,
            contacts: Vec::new(),
        };
        cache.upsert_message(msg, None, false);

        assert_eq!(cache.stickers.len(), 1);
        assert!(cache.stickers[0].is_favorite);
        assert_eq!(
            cache.stickers[0].direct_path.as_deref(),
            Some("/v/t62?oe=7F000000")
        );
        assert_eq!(cache.stickers[0].media_key.as_deref(), Some([9u8; 32].as_slice()));
        assert_eq!(
            cache.stickers[0].origin.as_ref().map(|o| o.msg_id.as_str()),
            Some("MSG_STK_NEW")
        );
    }

    #[test]
    fn relink_local_stickers_links_existing_webp_on_disk() {
        let dir = std::env::temp_dir().join(format!("cinder_relink_test_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let disk_file = dir.join("abc_def_.webp");
        fs::write(&disk_file, b"RIFF1234WEBPVP8 ").unwrap();

        let mut cache = UiCache::default();
        cache.upsert_sticker(SavedSticker {
            filehash: "abc/def=".to_string(),
            direct_path: Some("/v/t62?oe=60000000".to_string()),
            media_key: Some(vec![1u8; 32]),
            file_sha256: Some(vec![2u8; 32]),
            file_enc_sha256: Some(vec![3u8; 32]),
            file_length: 16,
            mimetype: "image/webp".to_string(),
            local_path: None,
            is_favorite: true,
            origin: None,
            downloading: false,
        });

        let count = cache.relink_local_stickers(&dir);
        assert_eq!(count, 1);
        assert_eq!(cache.stickers[0].local_path.as_deref(), Some(disk_file.as_path()));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sticker_cache_keeps_recent_chat_stickers_alongside_120_favorites() {
        let mut cache = UiCache::default();
        for i in 0..120usize {
            cache.upsert_sticker(SavedSticker {
                filehash: format!("fav_{i}"),
                direct_path: Some(format!("/v/fav_{i}")),
                media_key: Some(vec![1u8; 32]),
                file_sha256: Some(vec![(i % 250) as u8; 32]),
                file_enc_sha256: Some(vec![2u8; 32]),
                file_length: 500,
                mimetype: "image/webp".to_string(),
                local_path: None,
                is_favorite: true,
                origin: None,
                downloading: false,
            });
        }
        for i in 0..20usize {
            cache.upsert_sticker(SavedSticker {
                filehash: format!("chat_{i}"),
                direct_path: Some(format!("/v/chat_{i}")),
                media_key: Some(vec![3u8; 32]),
                file_sha256: Some(vec![((i + 130) % 250) as u8; 32]),
                file_enc_sha256: Some(vec![4u8; 32]),
                file_length: 600,
                mimetype: "image/webp".to_string(),
                local_path: None,
                is_favorite: false,
                origin: None,
                downloading: false,
            });
        }
        assert_eq!(cache.stickers.len(), 140);
    }

    #[test]
    fn contact_update_with_pn_jid_index_and_lid_action_saves_under_pn_and_survives_lid_sync() {
        let mut cache = UiCache::default();
        let pn = "6285788066564@s.whatsapp.net";
        let lid = "205488801206341@lid";

        // WhatsApp AppState ContactUpdate commonly arrives with index jid = PN,
        // action.pn_jid = None, action.lid_jid = Some(LID).
        cache.upsert_contact(pn, None, Some(lid), "nayla - infor '24");
        cache.upsert_push_name(lid, "nanayy");
        cache.upsert_push_name(pn, "nanayy");

        assert_eq!(cache.contacts.get(pn).map(String::as_str), Some("nayla - infor '24"));
        assert!(!cache.contacts.contains_key(lid));
        assert_eq!(cache.lid_to_pn.get(lid).map(String::as_str), Some(pn));

        cache.apply_authoritative_lid_mappings(vec![(lid.to_string(), pn.to_string())]);
        assert_eq!(cache.contacts.get(pn).map(String::as_str), Some("nayla - infor '24"));
        assert_eq!(cache.display_name(lid), "nayla - infor '24");
        assert_eq!(cache.display_name(pn), "nayla - infor '24");
    }

    #[test]
    fn display_name_prefers_resolved_pn_chat_name_over_lid_push_name() {
        let mut cache = UiCache::default();
        let pn = "6281112223334@s.whatsapp.net";
        let lid = "100000000000010@lid";
        cache.upsert_lid_mapping(lid, pn);
        cache.upsert_push_name(lid, "Alice Push");
        cache.upsert_chat(ChatSummary {
            jid: pn.to_string(),
            name: "Alice Contact".to_string(),
            is_group: false,
            last_timestamp: 100,
            ..Default::default()
        });

        assert_eq!(cache.display_name(lid), "Alice Contact");
        assert_eq!(cache.resolve_sender_name(lid, "Alice Push"), "Alice Contact");
    }

    #[test]
    fn v3_to_v4_migration_resets_phonebook_synced_and_seeds_contacts_from_named_dm_chats() {
        let pn = "6281112223334@s.whatsapp.net";
        let lid = "100000000000010@lid";
        let mut cache = UiCache {
            cache_version: 3,
            phonebook_synced: true,
            initial_login_sync_done: false,
            ..Default::default()
        };
        cache.lid_to_pn.insert(lid.to_string(), pn.to_string());
        cache.push_names.insert(pn.to_string(), "Alice Push".to_string());
        cache.push_names.insert(lid.to_string(), "Alice Push".to_string());
        cache.chats.insert(
            pn.to_string(),
            ChatSummary {
                jid: pn.to_string(),
                name: "Alice Contact".to_string(),
                is_group: false,
                last_timestamp: 100,
                ..Default::default()
            },
        );

        cache.sanitize_and_migrate();

        assert_eq!(cache.cache_version, CURRENT_CACHE_VERSION);
        assert!(!cache.phonebook_synced);
        assert!(cache.initial_login_sync_done);
        assert_eq!(
            cache.contacts.get(pn).map(String::as_str),
            Some("Alice Contact")
        );
        assert_eq!(cache.display_name(lid), "Alice Contact");
    }

    #[test]
    fn sanitize_and_migrate_handles_large_receipt_and_sticker_batches() {
        use crate::model::MediaAttachment;

        let mut cache = UiCache {
            cache_version: CURRENT_CACHE_VERSION,
            own_jid: "628111111111@s.whatsapp.net".to_string(),
            own_lid: "999999@lid".to_string(),
            ..Default::default()
        };
        let group_jid = "120363000111222333@g.us".to_string();
        let mut receipts = Vec::with_capacity(302);
        for i in 0..300u32 {
            let pn = format!("628120000{i:04}@s.whatsapp.net");
            let lid = format!("100000{i:04}@lid");
            cache.lid_to_pn.insert(lid.clone(), pn.clone());
            receipts.push(MessageReceipt {
                user_jid: if i % 2 == 0 { lid } else { pn },
                delivered_at: Some(1000 + i as i64),
                read_at: None,
                played_at: None,
            });
        }
        // Duplicate the first user via its PN and LID forms to verify merge deduplication.
        receipts.push(MessageReceipt {
            user_jid: "6281200000000@s.whatsapp.net".to_string(),
            delivered_at: Some(900),
            read_at: Some(1200),
            played_at: None,
        });
        receipts.push(MessageReceipt {
            user_jid: "999999@lid".to_string(),
            delivered_at: Some(950),
            read_at: None,
            played_at: None,
        });

        let mut msgs = Vec::with_capacity(601);
        let mut rc_msg = sample_msg("msg_rc_batch", &group_jid, 1000, true, "batch receipts");
        rc_msg.sender_jid = cache.own_jid.clone();
        rc_msg.status = MessageStatus::Sent;
        rc_msg.receipts = receipts;
        msgs.push(rc_msg);

        for i in 0..600u32 {
            let mut sha = [0u8; 32];
            sha[..4].copy_from_slice(&i.to_be_bytes());
            let mut m = sample_msg(&format!("stk_{i}"), &group_jid, 2000 + i as i64, false, "");
            m.sender_jid = "6281200000001@s.whatsapp.net".to_string();
            m.media = Some(MediaAttachment {
                kind: MediaKind::Sticker,
                filename: format!("stk_{i}.webp"),
                mime_type: "image/webp".to_string(),
                caption: None,
                local_path: None,
                thumbnail_path: None,
                width: None,
                height: None,
                direct_path: Some(format!("/v/t62.15575-24/stk_{i}")),
                media_key: Some(vec![7u8; 32]),
                file_sha256: Some(sha.to_vec()),
                file_enc_sha256: Some(vec![8u8; 32]),
                file_length: 4096,
                view_once: false,
                view_once_opened: false,
                view_once_phone_only: false,
                duration_secs: None,
                video_note: false,
                gif_playback: false,
                page_count: None,
                downloading: false,
            });
            msgs.push(m);
        }

        // Preserve one favorite sticker across migration and verify cap enforcement.
        cache.stickers.push(SavedSticker {
            filehash: "fav_keep_hash".to_string(),
            direct_path: Some("/v/t62.15575-24/fav".to_string()),
            media_key: Some(vec![9u8; 32]),
            file_sha256: Some(vec![0xffu8; 32]),
            file_enc_sha256: Some(vec![6u8; 32]),
            file_length: 2048,
            mimetype: "image/webp".to_string(),
            local_path: None,
            is_favorite: true,
            origin: None,
            downloading: false,
        });
        cache.chats.insert(
            group_jid.clone(),
            ChatSummary {
                jid: group_jid.clone(),
                name: "Test Batch Group".to_string(),
                is_group: true,
                last_timestamp: 2600,
                last_message: "[Sticker]".to_string(),
                ..Default::default()
            },
        );
        cache.messages.insert(group_jid.clone(), Arc::new(msgs));

        cache.sanitize_and_migrate();

        let rc = &cache.messages[&group_jid][0].receipts;
        assert_eq!(rc.len(), 300);
        let first = rc
            .iter()
            .find(|r| r.user_jid == "6281200000000@s.whatsapp.net")
            .unwrap();
        assert_eq!(first.delivered_at, Some(900));
        assert_eq!(first.read_at, Some(1200));

        assert_eq!(cache.stickers.len(), MAX_STICKERS);
        assert!(cache.stickers.iter().any(|s| s.filehash == "fav_keep_hash"));
    }

    #[test]
    fn merge_message_preserves_and_upgrades_forwarding_score() {
        let mut base = sample_msg("m_fwd", "628111@s.whatsapp.net", 100, false, "terusan");
        let mut fwd1 = base.clone();
        fwd1.forwarding_score = 1;
        merge_existing_message(&mut base, fwd1, &HashMap::new());
        assert_eq!(base.forwarding_score, 1);

        let mut fwd5 = base.clone();
        fwd5.forwarding_score = 5;
        merge_existing_message(&mut base, fwd5, &HashMap::new());
        assert_eq!(base.forwarding_score, 5);

        let downgrade = sample_msg("m_fwd", "628111@s.whatsapp.net", 100, false, "terusan");
        merge_existing_message(&mut base, downgrade, &HashMap::new());
        assert_eq!(base.forwarding_score, 5);
    }

    #[test]
    fn call_logs_upsert_filter_and_clear_work() {
        let mut cache = UiCache::default();
        let peer_a = "628111111111@s.whatsapp.net";
        let peer_b = "628222222222@s.whatsapp.net";
        cache.upsert_contact(peer_a, Some(peer_a), None, "Budi Call");
        cache.upsert_contact(peer_b, Some(peer_b), None, "Sari Missed");

        cache.upsert_call_log(CallLogEntry {
            call_id: "c1".to_string(),
            peer_jid: peer_a.to_string(),
            from_me: true,
            is_video: false,
            timestamp: 1000,
            duration_secs: Some(45),
            outcome: "Connected".to_string(),
        });
        // Re-upserting same call_id without duration must preserve duration_secs
        cache.upsert_call_log(CallLogEntry {
            call_id: "c1".to_string(),
            peer_jid: peer_a.to_string(),
            from_me: true,
            is_video: false,
            timestamp: 1000,
            duration_secs: None,
            outcome: "Ended".to_string(),
        });
        assert_eq!(cache.call_logs[0].duration_secs, Some(45));

        cache.upsert_call_log(CallLogEntry {
            call_id: "c2".to_string(),
            peer_jid: peer_b.to_string(),
            from_me: false,
            is_video: true,
            timestamp: 2000,
            duration_secs: None,
            outcome: "Missed".to_string(),
        });

        assert_eq!(cache.filtered_call_logs("", false).len(), 2);
        assert_eq!(cache.filtered_call_logs("", false)[0].call_id, "c2");
        assert_eq!(cache.filtered_call_logs("", true).len(), 1);
        assert_eq!(cache.filtered_call_logs("budi", false).len(), 1);
        assert_eq!(cache.filtered_call_logs("video", false).len(), 1);

        assert!(cache.remove_call_log("c1"));
        assert!(!cache.remove_call_log("missing"));
        assert_eq!(cache.call_logs.len(), 1);

        cache.clear_call_logs();
        assert!(cache.call_logs.is_empty());
    }

    #[test]
    fn resolve_mentions_uses_contact_push_name_group_participant_and_ignores_emails() {
        let mut cache = UiCache::default();
        cache.own_jid = "6281111111111@s.whatsapp.net".to_string();
        cache.own_lid = "999888777666555@lid".to_string();

        // Case 1: LID mapped via lid_to_pn -> saved contact
        let lid_a = "100000000000011@lid";
        let pn_a = "6281234567890@s.whatsapp.net";
        cache.upsert_lid_mapping(lid_a, pn_a);
        cache.upsert_contact(pn_a, Some(pn_a), Some(lid_a), "Nadia");
        assert_eq!(
            cache.resolve_mentions("Happy birthday @100000000000011 best wishes"),
            "Happy birthday @Nadia best wishes"
        );

        // Case 2: LID only linked via group participants -> push name
        let lid_b = "100000000000012@lid";
        let pn_b = "6285566778899@s.whatsapp.net";
        cache.upsert_push_name(pn_b, "Clara - CS");
        cache.upsert_chat(ChatSummary {
            jid: "120363999@g.us".to_string(),
            name: "Dev Guild".to_string(),
            is_group: true,
            participants: vec![GroupMember {
                jid: lid_b.to_string(),
                phone_jid: Some(pn_b.to_string()),
                is_admin: false,
                is_superadmin: false,
            }],
            ..Default::default()
        });
        assert_eq!(
            cache.resolve_mentions("cek @100000000000012 yaa"),
            "cek @Clara - CS yaa"
        );

        // Case 3: Direct LID push name & non-mention email safety
        cache.upsert_push_name("100000000000013@lid", "Budi");
        assert_eq!(
            cache.resolve_mentions("mail user@100000000000011 halo @100000000000013"),
            "mail user@100000000000011 halo @Budi"
        );
    }

    #[test]
    fn call_log_preserves_group_jid_over_ephemeral_call_room_and_formats_fallback() {
        assert!(is_ephemeral_call_room_jid("009B42B73EDC5224FBE4ABCD12345678@call"));
        assert!(is_ephemeral_call_room_jid("009B42B73EDC5224FBE4"));
        assert!(!is_ephemeral_call_room_jid("120363012345678901@g.us"));
        assert!(!is_ephemeral_call_room_jid("6281234567890@s.whatsapp.net"));

        let mut cache = UiCache::default();
        assert_eq!(
            cache.display_name("009B42B73EDC5224FBE4@call"),
            "Group call"
        );

        let group_jid = "120363012345678901@g.us";
        cache.upsert_chat(ChatSummary {
            jid: group_jid.to_string(),
            name: "Study Group 2026".to_string(),
            is_group: true,
            ..Default::default()
        });

        // 1. Ephemeral @call entry gets upgraded when real group JID arrives
        cache.upsert_call_log(CallLogEntry {
            call_id: "c_grp_1".to_string(),
            peer_jid: "009B42B73EDC5224FBE4@call".to_string(),
            from_me: false,
            is_video: false,
            timestamp: 1000,
            duration_secs: None,
            outcome: "Declined".to_string(),
        });
        assert_eq!(cache.call_logs[0].peer_jid, "009B42B73EDC5224FBE4@call");
        cache.upsert_call_log(CallLogEntry {
            call_id: "c_grp_1".to_string(),
            peer_jid: group_jid.to_string(),
            from_me: false,
            is_video: false,
            timestamp: 1001,
            duration_secs: None,
            outcome: "Declined".to_string(),
        });
        assert_eq!(cache.call_logs[0].peer_jid, group_jid);
        assert_eq!(cache.display_name(&cache.call_logs[0].peer_jid), "Study Group 2026");

        // 2. Subsequent update carrying @call must NOT overwrite real group JID
        cache.upsert_call_log(CallLogEntry {
            call_id: "c_grp_1".to_string(),
            peer_jid: "009B42B73EDC5224FBE4@call".to_string(),
            from_me: false,
            is_video: false,
            timestamp: 1002,
            duration_secs: None,
            outcome: "Ended".to_string(),
        });
        assert_eq!(cache.call_logs[0].peer_jid, group_jid);
    }

    #[test]
    fn communities_sync_groups_subgroups_and_sorts_announcements_first() {
        let mut cache = UiCache::default();
        let comm_jid = "120363400000000001@g.us";
        let ann_jid = "120363400000000002@g.us";
        let reg_jid = "120363400000000003@g.us";
        let gen_jid = "120363400000000004@g.us";
        let joinable_jid = "120363400000000005@g.us";

        cache.upsert_chat(ChatSummary {
            jid: reg_jid.to_string(),
            name: "Diskusi Kotlin".to_string(),
            is_group: true,
            last_timestamp: 5000,
            unread_count: 3,
            ..Default::default()
        });
        cache.upsert_chat(ChatSummary {
            jid: ann_jid.to_string(),
            name: "Pengumuman Resmi".to_string(),
            is_group: true,
            last_timestamp: 4000,
            unread_count: 1,
            ..Default::default()
        });

        cache.apply_communities_sync(
            vec![CommunitySummary {
                jid: comm_jid.to_string(),
                name: "Computer Science Group".to_string(),
                description: Some("Portal info jurusan".to_string()),
                participant_count: Some(120),
                subgroups: Vec::new(),
                subgroups_loaded: false,
            }],
            vec![
                (
                    reg_jid.to_string(),
                    comm_jid.to_string(),
                    CommunitySubgroupKind::Regular,
                    Some("Diskusi Kotlin".to_string()),
                    Some(45),
                ),
                (
                    ann_jid.to_string(),
                    comm_jid.to_string(),
                    CommunitySubgroupKind::Announcement,
                    Some("Pengumuman Resmi".to_string()),
                    Some(120),
                ),
            ],
        );

        assert_eq!(cache.community_unread_count(comm_jid), 4);
        assert_eq!(cache.total_communities_unread(), 4);
        assert_eq!(
            cache.community_name_for_chat(ann_jid),
            Some((
                "Computer Science Group".to_string(),
                Some(CommunitySubgroupKind::Announcement)
            ))
        );

        cache.apply_community_subgroups(
            comm_jid,
            vec![
                CommunitySubgroupSummary {
                    jid: joinable_jid.to_string(),
                    subject: "Alumni 2025".to_string(),
                    participant_count: Some(30),
                    kind: CommunitySubgroupKind::Regular,
                    joined: false,
                    is_hidden: false,
                },
                CommunitySubgroupSummary {
                    jid: gen_jid.to_string(),
                    subject: "General".to_string(),
                    participant_count: Some(80),
                    kind: CommunitySubgroupKind::General,
                    joined: true,
                    is_hidden: false,
                },
                CommunitySubgroupSummary {
                    jid: reg_jid.to_string(),
                    subject: "Diskusi Kotlin".to_string(),
                    participant_count: Some(45),
                    kind: CommunitySubgroupKind::Regular,
                    joined: true,
                    is_hidden: false,
                },
                CommunitySubgroupSummary {
                    jid: ann_jid.to_string(),
                    subject: "Pengumuman Resmi".to_string(),
                    participant_count: Some(120),
                    kind: CommunitySubgroupKind::Announcement,
                    joined: true,
                    is_hidden: false,
                },
            ],
            Some("Updated desc".to_string()),
            Some(125),
        );

        let comm = &cache.communities[comm_jid];
        assert!(comm.subgroups_loaded);
        assert_eq!(comm.subgroups[0].jid, ann_jid);
        assert_eq!(comm.subgroups[1].jid, gen_jid);
        assert_eq!(comm.subgroups[2].jid, reg_jid);
        assert_eq!(comm.subgroups[3].jid, joinable_jid);
        assert!(!comm.subgroups[3].joined);
    }

    #[test]
    fn communities_sync_prunes_parents_and_marks_announcement_joined_and_filters_hidden() {
        let mut cache = UiCache::default();
        let comm_jid = "120363400000000777@g.us";
        let old_comm_jid = "120363400000000888@g.us";
        let ann_jid = "120363400000000778@g.us";
        let hidden_unjoined = "120363400000000779@g.us";

        cache.upsert_chat(ChatSummary {
            jid: comm_jid.to_string(),
            name: "Campus Hub".to_string(),
            is_group: true,
            last_timestamp: 9000,
            ..Default::default()
        });
        cache.communities.insert(
            old_comm_jid.to_string(),
            CommunitySummary {
                jid: old_comm_jid.to_string(),
                name: "Old Community".to_string(),
                ..Default::default()
            },
        );

        cache.apply_communities_sync(
            vec![CommunitySummary {
                jid: comm_jid.to_string(),
                name: "Campus Hub".to_string(),
                ..Default::default()
            }],
            Vec::new(),
        );
        assert!(!cache.chats.contains_key(comm_jid), "Parent community must not sit in chats");
        assert!(
            cache
                .filtered_chats("", SidebarFilter::All)
                .iter()
                .all(|c| c.jid != comm_jid)
        );
        assert!(
            !cache.communities.contains_key(old_comm_jid),
            "Stale community missing from server sync must be pruned"
        );

        cache.apply_community_subgroups(
            comm_jid,
            vec![
                CommunitySubgroupSummary {
                    jid: ann_jid.to_string(),
                    subject: "Announcements".to_string(),
                    participant_count: Some(50),
                    kind: CommunitySubgroupKind::Announcement,
                    joined: false,
                    is_hidden: false,
                },
                CommunitySubgroupSummary {
                    jid: hidden_unjoined.to_string(),
                    subject: "Secret Admin".to_string(),
                    participant_count: Some(3),
                    kind: CommunitySubgroupKind::Regular,
                    joined: false,
                    is_hidden: true,
                },
            ],
            None,
            None,
        );
        let comm = &cache.communities[comm_jid];
        assert_eq!(comm.subgroups.len(), 1, "Unjoined hidden subgroup must be hidden");
        assert_eq!(comm.subgroups[0].jid, ann_jid);
        assert!(comm.subgroups[0].joined, "Announcement group must always count as joined");
    }

    #[test]
    fn ui_cache_clone_shares_message_arcs_and_batch_upsert_sorts_once() {
        let dm = "628777888999@s.whatsapp.net";
        let mut cache = UiCache::default();
        cache.upsert_message(sample_msg("m2", dm, 200, false, "kedua"), Some(dm), false);
        cache.upsert_message(sample_msg("m4", dm, 400, true, "keempat"), Some(dm), false);

        let snapshot = cache.clone();
        assert!(
            Arc::ptr_eq(&cache.messages[dm], &snapshot.messages[dm]),
            "Cloning UiCache must share backing Arc<Vec<ChatMessage>> without deep copy"
        );

        let touched = cache.upsert_messages_batch(
            vec![
                sample_msg("m3", dm, 300, false, "ketiga"),
                sample_msg("m1", dm, 100, false, "pertama"),
                sample_msg("m2", dm, 200, false, "kedua-revisi"),
            ],
            Some(dm),
        );
        assert_eq!(touched, vec![dm.to_string()]);
        assert!(
            !Arc::ptr_eq(&cache.messages[dm], &snapshot.messages[dm]),
            "Mutating after clone must copy-on-write without altering snapshot"
        );
        assert_eq!(snapshot.messages[dm].len(), 2);
        let ids: Vec<&str> = cache.messages[dm].iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["m1", "m2", "m3", "m4"]);
        assert_eq!(cache.chats[dm].last_timestamp, 400);

        let tmp = std::env::temp_dir().join(format!(
            "cinder_cow_cache_{}_{}.json",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        cache.save_atomic(&tmp).expect("streaming save_atomic must succeed");
        let loaded = UiCache::load_or_default(&tmp);
        let _ = std::fs::remove_file(&tmp);
        assert_eq!(loaded.messages[dm].len(), 4);
        assert_eq!(loaded.messages[dm][0].id, "m1");
        assert_eq!(loaded.messages[dm][3].id, "m4");
    }

    #[test]
    fn contains_case_insensitive_handles_ascii_and_unicode() {
        assert!(contains_case_insensitive("Hajat x Komunikasi", "ha"));
        assert!(contains_case_insensitive("Hajat x Komunikasi", "komunikasi"));
        assert!(!contains_case_insensitive("Hajat", "xyz"));
        assert!(contains_case_insensitive("Cafe\u{00E9} Noir", "e\u{00E9}"));
        assert!(contains_case_insensitive("anything", ""));
    }

    #[test]
    fn search_messages_global_fast_path_handles_large_history_and_mentions_smoothly() {
        let mut cache = UiCache::default();
        let target_lid = "12345678901234@lid";
        let target_pn = "6281234567890@s.whatsapp.net";
        cache.contacts.insert(target_pn.to_string(), "Hana".to_string());
        for c in 0..300usize {
            let gjid = format!("group_{c}@g.us");
            let mut sum = ChatSummary {
                jid: gjid.clone(),
                name: format!("Group {c}"),
                is_group: true,
                last_timestamp: (c as i64) * 100,
                ..Default::default()
            };
            if c == 299 {
                sum.participants.push(crate::model::GroupMember {
                    jid: target_lid.to_string(),
                    phone_jid: Some(target_pn.to_string()),
                    is_admin: false,
                    is_superadmin: false,
                });
            }
            cache.chats.insert(gjid.clone(), sum);
            let mut list = Vec::with_capacity(60);
            for m in 0..60usize {
                let ts = (c as i64) * 100 + m as i64;
                let text = if c >= 280 && m == 59 {
                    format!("Halo @12345678901234 kabar {c}")
                } else {
                    format!("pesan biasa @12345678901234 nomor {m}")
                };
                list.push(sample_msg(&format!("id_{c}_{m}"), &gjid, ts, false, &text));
            }
            cache.messages.insert(gjid, Arc::new(list));
        }

        let t0 = std::time::Instant::now();
        let hits = cache.search_messages_global("ha", 15);
        let elapsed = t0.elapsed();
        assert_eq!(hits.len(), 15);
        assert!(
            elapsed < std::time::Duration::from_millis(250),
            "Global search over 18k messages with mentions took too long: {elapsed:?}"
        );

        let mention_hits = cache.search_messages_global("Hana", 5);
        assert_eq!(mention_hits.len(), 5);
        assert!(mention_hits[0].2.contains("@Hana"));
    }

    #[test]
    fn archived_chat_jids_and_notify_name_maps_include_lid_aliases_and_mentions() {
        let mut cache = UiCache::default();
        let dm_pn = "6281234567890@s.whatsapp.net";
        let dm_lid = "100000000000021@lid";
        cache.lid_to_pn.insert(dm_lid.to_string(), dm_pn.to_string());
        cache.contacts.insert(dm_pn.to_string(), "Rina".to_string());
        cache.chats.insert(
            dm_pn.to_string(),
            ChatSummary {
                jid: dm_pn.to_string(),
                name: "Rina".to_string(),
                archived: true,
                ..Default::default()
            },
        );
        let group_jid = "120363400000000001@g.us";
        let member_lid = "100000000000022@lid";
        let member_pn = "6285511223344@s.whatsapp.net";
        cache
            .contacts
            .insert(member_pn.to_string(), "Budi".to_string());
        cache.chats.insert(
            group_jid.to_string(),
            ChatSummary {
                jid: group_jid.to_string(),
                name: "Event Committee 2026".to_string(),
                is_group: true,
                participants: vec![crate::model::GroupMember {
                    jid: member_lid.to_string(),
                    phone_jid: Some(member_pn.to_string()),
                    is_admin: false,
                    is_superadmin: false,
                }],
                ..Default::default()
            },
        );

        let archived = cache.archived_chat_jids();
        assert!(archived.contains(dm_pn));
        assert!(archived.contains(dm_lid));
        assert!(!archived.contains(group_jid));

        let (chat_names, mention_names) = cache.notify_name_maps();
        assert_eq!(
            chat_names.get(group_jid).map(String::as_str),
            Some("Event Committee 2026")
        );
        assert_eq!(chat_names.get(dm_lid).map(String::as_str), Some("Rina"));
        assert_eq!(
            mention_names.get("100000000000021").map(String::as_str),
            Some("Rina")
        );
        assert_eq!(
            mention_names.get("100000000000022").map(String::as_str),
            Some("Budi")
        );
    }

    #[test]
    fn phone_only_view_once_stays_unopened_until_played_self_receipt() {
        let mut cache = UiCache::default();
        let dm = "628777888999@s.whatsapp.net";
        cache.upsert_chat(ChatSummary {
            jid: dm.to_string(),
            name: "Nai".to_string(),
            last_timestamp: 100,
            ..Default::default()
        });

        let mut msg = sample_msg("VO_PHONE_1", dm, 200, false, "");
        msg.media = Some(crate::model::MediaAttachment {
            kind: MediaKind::Image,
            filename: "view_once.bin".to_string(),
            mime_type: "application/octet-stream".to_string(),
            caption: None,
            local_path: None,
            thumbnail_path: None,
            width: None,
            height: None,
            direct_path: None,
            media_key: None,
            file_sha256: None,
            file_enc_sha256: None,
            file_length: 0,
            view_once: true,
            view_once_opened: false,
            view_once_phone_only: true,
            duration_secs: None,
            video_note: false,
            gif_playback: false,
            page_count: None,
            downloading: false,
        });
        cache.upsert_message(msg, Some(dm), true);
        cache.sanitize_and_migrate();

        let stored = &cache.messages[dm][0];
        assert!(stored.is_view_once());
        assert!(!stored.is_view_once_opened());
        assert!(stored.media.as_ref().unwrap().view_once_phone_only);
        assert_eq!(cache.chats[dm].last_message, "View once media");

        cache.mark_view_once_opened(dm, &["VO_PHONE_1".to_string()]);
        assert!(cache.messages[dm][0].is_view_once_opened());
        assert_eq!(cache.chats[dm].last_message, "Opened");
    }

    #[test]
    fn out_of_order_offline_message_does_not_overwrite_newer_chat_preview() {
        let mut cache = UiCache::default();
        let grp = "120363777888@g.us";
        let sender_lid = "77665544@lid";
        let mut outgoing = sample_msg("M_OUT", grp, 1000, true, "pesan aku");
        outgoing.sender_jid = String::new();
        outgoing.sender_name = "You".to_string();
        outgoing.status = MessageStatus::Sent;
        cache.upsert_message(outgoing, Some(grp), false);

        // Older offline incoming message arrives within 60s behind the newest outgoing message.
        let mut older_offline = sample_msg(
            "M_IN_OLDER",
            grp,
            980,
            false,
            "tapi ko pernah gagal pas nggarap ora?",
        );
        older_offline.sender_jid = sender_lid.to_string();
        older_offline.sender_name = "pancar".to_string();
        cache.upsert_message(older_offline, None, true);

        let chat = &cache.chats[grp];
        assert_eq!(chat.last_timestamp, 1000);
        assert_eq!(chat.last_message, "pesan aku");
        assert_eq!(chat.last_from_me, Some(true));
        assert_eq!(chat.unread_count, 1);

        // Strictly newer incoming message updates preview body and clears `last_from_me`.
        let mut newer_in = sample_msg(
            "M_IN_NEWER",
            grp,
            1020,
            false,
            "tapi ko pernah gagal pas nggarap ora?",
        );
        newer_in.sender_jid = sender_lid.to_string();
        newer_in.sender_name = "pancar".to_string();
        cache.upsert_message(newer_in, None, true);

        let chat = &cache.chats[grp];
        assert_eq!(chat.last_timestamp, 1020);
        assert_eq!(chat.last_message, "tapi ko pernah gagal pas nggarap ora?");
        assert_eq!(chat.last_from_me, Some(false));
        assert_eq!(chat.last_sender_name.as_deref(), Some("pancar"));
    }

    #[test]
    fn sanitize_and_migrate_heals_mismatched_chat_preview_against_latest_message() {
        // Case A: corrupted incoming metadata when newest stored message is outgoing.
        let mut cache_a = UiCache::default();
        let grp_a = "120363888001@g.us".to_string();
        let mut out_msg = sample_msg("M_NEW", &grp_a, 1000, true, "actual newest");
        out_msg.sender_jid = String::new();
        out_msg.sender_name = "You".to_string();
        cache_a.upsert_message(out_msg, None, false);
        let chat_a = cache_a.chats.get_mut(&grp_a).unwrap();
        chat_a.last_message = "stale incoming".to_string();
        chat_a.last_from_me = Some(false);
        chat_a.last_sender_name = Some("pancar".to_string());

        cache_a.sanitize_and_migrate();
        assert_eq!(cache_a.chats[&grp_a].last_message, "actual newest");
        assert_eq!(cache_a.chats[&grp_a].last_from_me, Some(true));

        // Case B: corrupted `last_from_me = Some(true)` when newest stored message is incoming.
        let mut cache_b = UiCache::default();
        let grp_b = "120363888002@g.us".to_string();
        let mut in_msg = sample_msg(
            "M_IN",
            &grp_b,
            2000,
            false,
            "tapi ko pernah gagal pas nggarap ora?",
        );
        in_msg.sender_jid = "55443322@lid".to_string();
        in_msg.sender_name = "pancar".to_string();
        cache_b.upsert_message(in_msg, None, false);
        let chat_b = cache_b.chats.get_mut(&grp_b).unwrap();
        chat_b.last_message = "stale outgoing".to_string();
        chat_b.last_from_me = Some(true);
        chat_b.last_sender_name = Some("You".to_string());

        cache_b.sanitize_and_migrate();
        assert_eq!(
            cache_b.chats[&grp_b].last_message,
            "tapi ko pernah gagal pas nggarap ora?"
        );
        assert_eq!(cache_b.chats[&grp_b].last_from_me, Some(false));
        assert_eq!(
            cache_b.chats[&grp_b].last_sender_name.as_deref(),
            Some("pancar")
        );
    }

    #[test]
    fn early_and_mismatched_dm_receipts_buffer_and_promote_earlier_outgoing_messages() {
        let mut cache = UiCache::default();
        let pn = "6281381418545@s.whatsapp.net";
        let unmapped_lid = "999888777666@lid";

        // 1. Early receipt arrives before phone echo is inserted via upsert_message.
        cache.apply_receipt(
            pn,
            &["M_EARLY".to_string()],
            MessageStatus::Delivered,
            Some(pn),
            2_000,
            false,
        );
        assert_eq!(cache.pending_receipts.len(), 1);
        let mut m_early = sample_msg("M_EARLY", pn, 2_000, true, "echo dari hp");
        m_early.status = MessageStatus::Sent;
        cache.upsert_message(m_early, None, false);
        assert_eq!(cache.messages[pn][0].status, MessageStatus::Delivered);
        assert!(cache.pending_receipts.is_empty());

        // 2. Early receipt arrives while local send is still `tmp_1` before replace_temp_message.
        let mut m_tmp = sample_msg("tmp_1", pn, 2_100, true, "kirim dari cinder");
        m_tmp.status = MessageStatus::Sending;
        cache.upsert_message(m_tmp, None, false);
        cache.apply_receipt(
            pn,
            &["M_REAL".to_string()],
            MessageStatus::Delivered,
            Some(pn),
            2_110,
            false,
        );
        cache.replace_temp_message(pn, "tmp_1", Some("M_REAL".to_string()), None);
        assert_eq!(cache.messages[pn][1].status, MessageStatus::Delivered);
        assert!(cache.pending_receipts.is_empty());

        // 3. Earlier Sent message gets cumulatively promoted when newer message receives Delivered/Read,
        // even when receipt arrives under an unmapped @lid chat JID.
        let mut m_older = sample_msg("M_OLDER", pn, 2_150, true, "pesan pertama");
        m_older.status = MessageStatus::Sent;
        cache.upsert_message(m_older, None, false);
        let mut m_newer = sample_msg("M_NEWER", pn, 2_200, true, "pesan kedua");
        m_newer.status = MessageStatus::Sent;
        cache.upsert_message(m_newer, None, false);

        cache.apply_receipt(
            unmapped_lid,
            &["M_NEWER".to_string()],
            MessageStatus::Read,
            Some(pn),
            2_250,
            false,
        );
        assert_eq!(cache.messages[pn][2].status, MessageStatus::Read);
        assert_eq!(cache.messages[pn][3].status, MessageStatus::Read);
    }

    #[test]
    fn automatic_sync_watermarks_snapshot_reconcile_and_out_of_order_deletes() {
        let mut cache = UiCache::default();
        let peer_a = "628111000222@s.whatsapp.net";
        let peer_b = "628333000444@s.whatsapp.net";

        // 1. Read watermark prevents stale offline messages from re-marking chat unread
        cache.apply_read_state_sync(peer_a, true, Some(2_000), false);
        let old_msg = sample_msg("M_OLD", peer_a, 1_900, false, "udah kebaca di hp");
        cache.upsert_message(old_msg, None, true);
        assert_eq!(cache.chats[peer_a].unread_count, 0);

        let new_msg = sample_msg("M_NEW", peer_a, 2_100, false, "chat baru banget");
        cache.upsert_message(new_msg, None, true);
        assert_eq!(cache.chats[peer_a].unread_count, 1);

        // 2. Out-of-order DeleteForMe and Revoke buffer before history batch arrives
        cache.delete_message_locally(peer_a, "M_DEL_PENDING");
        cache.apply_revoke(peer_a, "M_REV_PENDING");
        cache.upsert_messages_batch(
            vec![
                sample_msg("M_DEL_PENDING", peer_a, 2_200, false, "harus hilang"),
                sample_msg("M_REV_PENDING", peer_a, 2_300, false, "sebelum ditarik"),
            ],
            None,
        );
        assert!(!cache.messages[peer_a].iter().any(|m| m.id == "M_DEL_PENDING"));
        let revoked = cache.messages[peer_a]
            .iter()
            .find(|m| m.id == "M_REV_PENDING")
            .expect("revoked placeholder must exist");
        assert!(revoked.deleted);
        assert_eq!(revoked.text, "Message deleted");

        // 3. Atomic AppState snapshot reconciliation clears stale flags only on complete snapshot
        cache.upsert_chat(ChatSummary {
            jid: peer_b.to_string(),
            name: "Peer B".to_string(),
            last_timestamp: 1_500,
            ..Default::default()
        });
        cache.set_pinned(peer_a, true);
        cache.set_pinned(peer_b, true);
        cache.set_muted(peer_b, true);
        cache.begin_appstate_snapshot();
        cache.set_pinned(peer_a, true);
        cache.finish_appstate_snapshot(false);
        assert!(cache.chats[peer_a].pinned);
        assert!(cache.chats[peer_b].pinned);
        assert!(cache.chats[peer_b].muted);

        cache.begin_appstate_snapshot();
        cache.set_pinned(peer_a, true);
        cache.finish_appstate_snapshot(true);
        assert!(cache.chats[peer_a].pinned);
        assert!(!cache.chats[peer_b].pinned);
        assert!(!cache.chats[peer_b].muted);

        // 4. reconcile_chat_list_summaries repairs stale empty/placeholder chat snippets
        cache.chats.get_mut(peer_a).unwrap().last_message = "[Message]".to_string();
        cache.reconcile_chat_list_summaries();
        assert_eq!(cache.chats[peer_a].last_message, "Message deleted");
        assert_eq!(cache.chats[peer_a].last_timestamp, 2_300);
    }
}

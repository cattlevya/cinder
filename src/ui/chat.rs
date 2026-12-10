use crate::audio::{
    InlineAudioPlayer, VoiceNoteRecorder, resample_waveform_bars, synthetic_voice_waveform,
};
use crate::cache::UiCache;
use crate::links::WaLinkTarget;
use crate::model::{
    ChatMessage, ChatPresenceInfo, MediaAttachment, MediaKind, MessageStatus, ReplyContext,
    SavedSticker, SharedContact, TypingActivity, UiCommand, decode_oriented_resized_image,
    format_date_separator, format_media_duration, format_message_time, format_timestamp_cluster,
    media_preview_path, write_jpeg_preview_atomic,
};
use crate::prefs::MascotStyle;
use crate::ui::avatars::AvatarCache;
use crate::ui::icons::{
    IosActionIcon, lerp_color, paint_bubble_tail_with_stroke, paint_camera_icon,
    paint_chevron_down, paint_chevron_left, paint_chevron_up, paint_close_icon,
    paint_doc_file_icon, paint_download_icon, paint_eye_slash_icon, paint_forward_icon,
    paint_ink_centered_text,
    paint_ios_action_icon, paint_mic_icon, paint_pause_icon, paint_photo_icon, paint_play_icon,
    paint_plus_icon, paint_receipt_ticks, paint_search_icon, paint_send_arrow_icon,
    paint_star_icon, paint_sticker_icon, paint_sync_icon, paint_view_once_icon,
    paint_volume_icon, paint_wa_send_icon, pill_button, small_pill_button,
    truncate_chars_ellipsis, truncate_to_width, wide_pill_button,
};
use crate::ui::mascot::{CatAnimOpts, CatPose, paint_interactive_mascot};
use crate::ui::theme::WaPalette;
use crate::video::VideoPlayerHandle;
use egui::{
    Align, Color32, ColorImage, CornerRadius, CursorIcon, FontId, Layout, Pos2, Rect, RichText,
    Sense, Stroke, TextureHandle, TextureOptions, UiBuilder, Vec2, pos2,
};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use tokio::sync::mpsc::UnboundedSender;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProfileTab {
    #[default]
    Overview,
    Media,
    DocsLinks,
    Starred,
}

#[derive(Debug, Clone)]
pub enum DangerAction {
    ClearChat(String),
    DeleteChat(String),
    BlockContact(String, bool),
    LeaveGroup(String),
}

pub struct DecodedImage {
    pub path: PathBuf,
    pub image: Option<ColorImage>,
}

struct ImageDecodeJob {
    path: PathBuf,
    tx: std::sync::mpsc::Sender<DecodedImage>,
    ctx: egui::Context,
}

fn image_decode_pool_tx() -> &'static std::sync::mpsc::Sender<ImageDecodeJob> {
    static POOL: OnceLock<std::sync::mpsc::Sender<ImageDecodeJob>> = OnceLock::new();
    POOL.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<ImageDecodeJob>();
        let rx = Arc::new(Mutex::new(rx));
        for worker_idx in 0..2 {
            let rx_w = Arc::clone(&rx);
            let _ = std::thread::Builder::new()
                .name(format!("wa-img-dec-{worker_idx}"))
                .spawn(move || loop {
                    let job = {
                        let Ok(guard) = rx_w.lock() else {
                            break;
                        };
                        guard.recv()
                    };
                    let Ok(job) = job else {
                        break;
                    };
                    let color_img = decode_resized_color_image(&job.path);
                    let _ = job.tx.send(DecodedImage {
                        path: job.path,
                        image: color_img,
                    });
                    job.ctx.request_repaint();
                });
        }
        tx
    })
}

fn image_fade_tint(ui: &egui::Ui, path: &Path, ready: bool) -> Color32 {
    let t = ui.ctx().animate_bool_with_time_and_easing(
        ui.make_persistent_id(("wa_img_fade", path)),
        ready,
        0.18,
        egui::emath::easing::cubic_out,
    );
    let alpha = (255.0 * t).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgba_unmultiplied(255, 255, 255, alpha)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PickerTab {
    #[default]
    Emoji,
    Stickers,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveTypingEntry {
    pub sender_jid: String,
    pub display_name: String,
    pub activity: TypingActivity,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatScrollTarget {
    Bottom { frames_left: u8 },
    SmoothBottom,
    Unread { frames_left: u8 },
}

pub struct CameraModalState {
    pub preview: Option<crate::video_call::CameraPreviewHandle>,
    pub seen_seq: u64,
    pub last_frame: Option<ColorImage>,
    pub live_tex: Option<TextureHandle>,
    pub captured: Option<(ColorImage, TextureHandle)>,
    pub caption: String,
    pub caption_focus_requested: bool,
    pub error: Option<String>,
    pub mirror: bool,
    pub view_once: bool,
}

impl CameraModalState {
    pub fn open(ctx: &egui::Context) -> Self {
        Self {
            preview: Some(crate::video_call::CameraPreviewHandle::start(Some(ctx.clone()))),
            seen_seq: 0,
            last_frame: None,
            live_tex: None,
            captured: None,
            caption: String::new(),
            caption_focus_requested: false,
            error: None,
            mirror: true,
            view_once: false,
        }
    }

    #[cfg(test)]
    pub fn new_without_hardware() -> Self {
        Self {
            preview: None,
            seen_seq: 0,
            last_frame: None,
            live_tex: None,
            captured: None,
            caption: String::new(),
            caption_focus_requested: false,
            error: Some("No webcam detected on this device.".to_string()),
            mirror: true,
            view_once: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CachedGroupMember {
    pub jid: String,
    pub phone_jid: Option<String>,
    pub display_name: String,
    pub formatted_phone: Option<String>,
    pub search_haystack: String,
    pub is_superadmin: bool,
    pub is_admin: bool,
    pub is_own: bool,
}

#[derive(Default, Clone)]
pub struct ChatComposerDraft {
    pub attachments: Vec<(PathBuf, bool)>,
    pub attachment_view_once: bool,
    pub replying_to: Option<ReplyContext>,
    pub editing_msg: Option<(String, String)>,
    pub pending_mentions: Vec<(String, String)>,
}

impl ChatComposerDraft {
    pub fn is_empty(&self) -> bool {
        self.attachments.is_empty()
            && self.replying_to.is_none()
            && self.editing_msg.is_none()
            && self.pending_mentions.is_empty()
    }
}

pub struct ChatViewState {
    pub draft: String,
    pub composer_focus_requested: bool,
    pub last_composer_edit_id: Option<egui::Id>,
    pub show_contact_info: bool,
    pub inspected_contact_jid: Option<String>,
    pub show_search: bool,
    pub search_query: String,
    pub search_match_idx: usize,
    pub search_focus_requested: bool,
    pub profile_tab: ProfileTab,
    pub profile_loading: bool,
    pub profile_error: Option<String>,
    pub profile_loaded_jid: Option<String>,
    pub profile_member_filter: String,
    pub confirm_danger_action: Option<DangerAction>,
    pub forward_msg: Option<ChatMessage>,
    pub forward_search: String,
    pub message_info_modal: Option<ChatMessage>,
    pub reaction_details_modal: Option<ReactionDetailsModal>,
    pub sticker_action_modal: Option<ChatMessage>,
    pub jump_to_msg_id: Option<String>,
    pub jump_settle_retries: u8,
    pub jump_highlight: Option<(String, f64)>,
    pub show_attach_menu: bool,
    pub show_sticker_picker: bool,
    pub picker_tab: PickerTab,
    pub emoji_category: usize,
    pub recent_emojis: Vec<String>,
    pub sticker_tab_favorites: bool,
    pub pending_attachments: Vec<(PathBuf, bool)>, // (path, send_as_sticker)
    pub pending_attachment_view_once: bool,
    pub voice_note_view_once: bool,
    pub expanded_group_descs: HashSet<String>,
    pub replying_to: Option<ReplyContext>,
    pub editing_msg: Option<(String, String)>, // (msg_id, original_text)
    pub image_textures: HashMap<PathBuf, TextureHandle>,
    pub image_texture_lru: VecDeque<PathBuf>,
    pub failed_images: HashSet<PathBuf>,
    pub decoding_images: HashSet<PathBuf>,
    pub media_dims: HashMap<PathBuf, Option<(u32, u32)>>,
    pub cached_search: Option<(String, u64, String, Vec<String>)>,
    pub cached_forward: Option<(String, u64, Vec<(String, String)>)>,
    pub cached_filtered_member_indices: Option<(String, u64, String, Vec<usize>)>,
    pub row_heights_key: (String, i32),
    pub row_heights: HashMap<String, (u64, f32)>,
    pub pending_scroll_offset_fix: Option<f32>,
    pub pending_prepend_anchor: Option<(String, f32)>,
    pub last_top_anchor: Option<(String, String, f32)>,
    pub quoted_targets_key: (String, usize),
    pub quoted_targets: HashMap<String, Option<String>>,
    pub cached_group_members_key: (String, u64),
    pub cached_group_members: Vec<CachedGroupMember>,
    pub decoded_tx: std::sync::mpsc::Sender<DecodedImage>,
    pub decoded_rx: std::sync::mpsc::Receiver<DecodedImage>,
    pub auto_dl_attempted: HashSet<String>,
    pub sticker_dl_in_flight: HashSet<String>,
    pub sticker_dl_failed: HashSet<String>,
    pub last_message_count: usize,
    pub last_chat_jid: Option<String>,
    pub known_msg_chat: Option<String>,
    pub known_msg_ids: HashSet<String>,
    pub message_enter_times: HashMap<String, f64>,
    pub visible_msg_limit: usize,
    pub drafts: HashMap<String, String>,
    pub composer_drafts: HashMap<String, ChatComposerDraft>,
    pub pending_mentions: Vec<(String, String)>,
    pub mention_selected_idx: usize,
    pub mention_last_query: Option<(usize, String)>,
    pub mention_dismissed_at: Option<usize>,
    pub mention_scroll_to_selected: bool,
    pub group_members_fetched: HashSet<String>,
    pub group_members_loading: HashSet<String>,
    pub unread_divider: Option<(String, u32)>,
    pub pending_scroll: Option<ChatScrollTarget>,
    pub scrolled_up: bool,
    pub group_edit_mode: bool,
    pub group_subject_draft: String,
    pub group_desc_draft: String,
    pub history_loading_chats: HashMap<String, (std::time::Instant, usize)>,
    pub history_exhausted_chats: HashSet<String>,
    pub history_auto_fetched: HashSet<String>,
    pub history_sync_progress: Option<(String, u32)>,
    pub pending_group_meta_refresh: Option<String>,
    pub last_paste_handled_at: Option<std::time::Instant>,
    pub last_ctrl_down_at: Option<std::time::Instant>,
    pub inline_video: Option<InlineVideoNotePlayer>,
    pub pending_inline_video: Option<(String, String)>,
    pub inline_audio: Option<(String, String, InlineAudioPlayer)>,
    pub voice_recorder: Option<VoiceNoteRecorder>,
    pub poll_modal: Option<PollModalState>,
    pub contact_modal: Option<ContactModalState>,
    pub camera_modal: Option<CameraModalState>,
    pub active_typing: Vec<ActiveTypingEntry>,
    pub last_typing_entries: Option<(String, Vec<ActiveTypingEntry>)>,
}

impl Default for ChatViewState {
    fn default() -> Self {
        let (decoded_tx, decoded_rx) = std::sync::mpsc::channel();
        Self {
            draft: String::new(),
            composer_focus_requested: false,
            last_composer_edit_id: None,
            show_contact_info: false,
            inspected_contact_jid: None,
            show_search: false,
            search_query: String::new(),
            search_match_idx: 0,
            search_focus_requested: false,
            profile_tab: ProfileTab::Overview,
            profile_loading: false,
            profile_error: None,
            profile_loaded_jid: None,
            profile_member_filter: String::new(),
            confirm_danger_action: None,
            forward_msg: None,
            forward_search: String::new(),
            message_info_modal: None,
            reaction_details_modal: None,
            sticker_action_modal: None,
            jump_to_msg_id: None,
            jump_settle_retries: 0,
            jump_highlight: None,
            show_attach_menu: false,
            show_sticker_picker: false,
            picker_tab: PickerTab::Emoji,
            emoji_category: 1,
            recent_emojis: Vec::new(),
            sticker_tab_favorites: true,
            pending_attachments: Vec::new(),
            pending_attachment_view_once: false,
            voice_note_view_once: false,
            expanded_group_descs: HashSet::new(),
            replying_to: None,
            editing_msg: None,
            image_textures: HashMap::new(),
            image_texture_lru: VecDeque::new(),
            failed_images: HashSet::new(),
            decoding_images: HashSet::new(),
            media_dims: HashMap::new(),
            cached_search: None,
            cached_forward: None,
            cached_filtered_member_indices: None,
            row_heights_key: (String::new(), 0),
            row_heights: HashMap::new(),
            pending_scroll_offset_fix: None,
            pending_prepend_anchor: None,
            last_top_anchor: None,
            quoted_targets_key: (String::new(), 0),
            quoted_targets: HashMap::new(),
            cached_group_members_key: (String::new(), 0),
            cached_group_members: Vec::new(),
            decoded_tx,
            decoded_rx,
            auto_dl_attempted: HashSet::new(),
            sticker_dl_in_flight: HashSet::new(),
            sticker_dl_failed: HashSet::new(),
            last_message_count: 0,
            last_chat_jid: None,
            known_msg_chat: None,
            known_msg_ids: HashSet::new(),
            message_enter_times: HashMap::new(),
            visible_msg_limit: 60,
            drafts: HashMap::new(),
            composer_drafts: HashMap::new(),
            pending_mentions: Vec::new(),
            mention_selected_idx: 0,
            mention_last_query: None,
            mention_dismissed_at: None,
            mention_scroll_to_selected: false,
            group_members_fetched: HashSet::new(),
            group_members_loading: HashSet::new(),
            unread_divider: None,
            pending_scroll: None,
            scrolled_up: false,
            group_edit_mode: false,
            group_subject_draft: String::new(),
            group_desc_draft: String::new(),
            history_loading_chats: HashMap::new(),
            history_exhausted_chats: HashSet::new(),
            history_auto_fetched: HashSet::new(),
            history_sync_progress: None,
            pending_group_meta_refresh: None,
            last_paste_handled_at: None,
            last_ctrl_down_at: None,
            inline_video: None,
            pending_inline_video: None,
            inline_audio: None,
            voice_recorder: None,
            poll_modal: None,
            contact_modal: None,
            camera_modal: None,
            active_typing: Vec::new(),
            last_typing_entries: None,
        }
    }
}

impl ChatViewState {
    pub fn stop_inline_video(&mut self) {
        self.inline_video = None;
        self.pending_inline_video = None;
        self.inline_audio = None;
        if let Some(rec) = self.voice_recorder.take() {
            rec.cancel();
        }
        self.voice_note_view_once = false;
    }

    pub fn close_transient_composer_popups(&mut self) {
        self.stop_inline_video();
        self.show_attach_menu = false;
        self.show_sticker_picker = false;
        self.camera_modal = None;
        self.poll_modal = None;
        self.contact_modal = None;
        self.forward_msg = None;
        self.forward_search.clear();
        self.message_info_modal = None;
        self.mention_selected_idx = 0;
        self.mention_last_query = None;
        self.mention_dismissed_at = None;
        self.mention_scroll_to_selected = false;
    }

    pub fn stash_composer_for_chat(&mut self, chat_jid: &str) {
        if self.draft.trim().is_empty() {
            self.drafts.remove(chat_jid);
        } else {
            self.drafts.insert(chat_jid.to_string(), self.draft.clone());
        }
        self.draft.clear();

        let entry = ChatComposerDraft {
            attachments: std::mem::take(&mut self.pending_attachments),
            attachment_view_once: self.pending_attachment_view_once,
            replying_to: self.replying_to.take(),
            editing_msg: self.editing_msg.take(),
            pending_mentions: std::mem::take(&mut self.pending_mentions),
        };
        if entry.is_empty() {
            self.composer_drafts.remove(chat_jid);
        } else {
            self.composer_drafts.insert(chat_jid.to_string(), entry);
        }
        self.pending_attachment_view_once = false;
        self.close_transient_composer_popups();
    }

    pub fn restore_composer_for_chat(&mut self, chat_jid: &str) {
        self.draft = self.drafts.remove(chat_jid).unwrap_or_default();
        let entry = self.composer_drafts.remove(chat_jid).unwrap_or_default();
        self.pending_attachments = entry.attachments;
        self.pending_attachment_view_once =
            entry.attachment_view_once && !self.pending_attachments.is_empty();
        self.replying_to = entry.replying_to;
        self.editing_msg = entry.editing_msg;
        self.pending_mentions = entry.pending_mentions;
    }

    pub fn switch_composer_chat(&mut self, prev_jid: Option<&str>, next_jid: &str) {
        if prev_jid == Some(next_jid) {
            return;
        }
        if let Some(prev) = prev_jid {
            self.stash_composer_for_chat(prev);
        } else {
            self.draft.clear();
            self.pending_attachments.clear();
            self.pending_attachment_view_once = false;
            self.replying_to = None;
            self.editing_msg = None;
            self.pending_mentions.clear();
            self.close_transient_composer_popups();
        }
        self.restore_composer_for_chat(next_jid);
    }

    pub fn discard_composer_for_chat(&mut self, chat_jid: &str, is_active: bool) {
        self.drafts.remove(chat_jid);
        self.composer_drafts.remove(chat_jid);
        if is_active {
            self.draft.clear();
            self.pending_attachments.clear();
            self.pending_attachment_view_once = false;
            self.replying_to = None;
            self.editing_msg = None;
            self.pending_mentions.clear();
            self.close_transient_composer_popups();
        }
    }

    pub fn start_inline_video(
        &mut self,
        chat_jid: String,
        msg_id: String,
        path: PathBuf,
        ctx: egui::Context,
    ) {
        self.pending_inline_video = None;
        self.inline_video = Some(InlineVideoNotePlayer {
            chat_jid,
            msg_id,
            player: VideoPlayerHandle::open(path, true, false, false, ctx),
        });
    }

    pub fn request_scroll_bottom(&mut self) {
        self.pending_scroll = Some(ChatScrollTarget::Bottom { frames_left: 3 });
    }

    pub fn request_smooth_scroll_bottom(&mut self) {
        self.pending_scroll = Some(ChatScrollTarget::SmoothBottom);
    }

    pub fn request_scroll_unread(&mut self) {
        self.pending_scroll = Some(ChatScrollTarget::Unread { frames_left: 3 });
    }

    /// Promotes temporary outgoing message ID state to the server-assigned ID without restarting entrance animations.
    pub fn rename_message_id(&mut self, old_id: &str, new_id: &str) {
        if old_id.is_empty() || new_id.is_empty() || old_id == new_id {
            return;
        }
        if self.known_msg_ids.remove(old_id) {
            self.known_msg_ids.insert(new_id.to_string());
        }
        if let Some(started) = self.message_enter_times.remove(old_id) {
            self.message_enter_times
                .entry(new_id.to_string())
                .or_insert(started);
        }
        if let Some(entry) = self.row_heights.remove(old_id) {
            self.row_heights.entry(new_id.to_string()).or_insert(entry);
        }
        if let Some(target) = self.quoted_targets.remove(old_id) {
            self.quoted_targets
                .entry(new_id.to_string())
                .or_insert(target);
        }
        if self.jump_to_msg_id.as_deref() == Some(old_id) {
            self.jump_to_msg_id = Some(new_id.to_string());
        }
        if let Some((ref mut hid, _)) = self.jump_highlight
            && hid == old_id
        {
            *hid = new_id.to_string();
        }
    }

    pub fn has_blocking_modal(&self) -> bool {
        self.forward_msg.is_some()
            || self.message_info_modal.is_some()
            || self.reaction_details_modal.is_some()
            || self.sticker_action_modal.is_some()
            || self.camera_modal.is_some()
            || self.poll_modal.is_some()
            || self.contact_modal.is_some()
    }

    pub fn cached_search_matches(&mut self, cache: &UiCache, chat_jid: &str) -> &[String] {
        let q = self.search_query.trim();
        let needs_rebuild = match &self.cached_search {
            Some((cached_jid, cached_rev, cached_q, _)) => {
                cached_jid != chat_jid || *cached_rev != cache.revision || cached_q != q
            }
            None => true,
        };
        if needs_rebuild {
            let hits = if q.is_empty() {
                Vec::new()
            } else {
                search_matching_message_ids(cache, chat_jid, q)
            };
            self.cached_search = Some((chat_jid.to_string(), cache.revision, q.to_string(), hits));
        }
        self.cached_search
            .as_ref()
            .map(|(_, _, _, hits)| hits.as_slice())
            .unwrap_or(&[])
    }
}

pub enum ChatAction {
    None,
    SendText {
        chat_jid: String,
        text: String,
        reply_to: Option<ReplyContext>,
        mentioned_jids: Vec<String>,
    },
    SendFile {
        chat_jid: String,
        path: PathBuf,
        caption: String,
        view_once: bool,
    },
    SendFiles {
        chat_jid: String,
        paths: Vec<PathBuf>,
        caption: String,
    },
    DownloadAlbum {
        chat_jid: String,
        msg_ids: Vec<String>,
    },
    OpenAlbumLightbox {
        chat_jid: String,
        msg_id: String,
        album_ids: Vec<String>,
        grid_mode: bool,
    },
    SendSticker {
        chat_jid: String,
        path: PathBuf,
    },
    StartDownload {
        chat_jid: String,
        msg_id: String,
    },
    JumpToMessage {
        chat_jid: String,
        msg_id: String,
    },
    FetchOlderHistory(String),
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
    DeleteForMe {
        chat_jid: String,
        msg_id: String,
        sender_jid: String,
        from_me: bool,
        timestamp: i64,
    },
    RevokeForEveryone {
        chat_jid: String,
        msg_id: String,
    },
    TogglePin(String),
    ToggleMute(String),
    MuteChatFor { chat_jid: String, duration_secs: Option<i64> },
    OpenProfile(String),
    InspectContact {
        jid: String,
        name: String,
    },
    ReplyPrivately {
        sender_jid: String,
        sender_name: String,
        reply: ReplyContext,
    },
    ToggleStar {
        chat_jid: String,
        msg_id: String,
        sender_jid: String,
        from_me: bool,
    },
    ForwardToChat {
        target_jid: String,
        msg: ChatMessage,
    },
    OpenForwardModal(ChatMessage),
    JoinGroupInvite(String),
    OpenWaLink(WaLinkTarget),
    OpenMediaLightbox {
        chat_jid: String,
        msg_id: String,
        auto_open_video: bool,
    },
    OpenDocumentPreview {
        chat_jid: String,
        msg_id: String,
    },
    SaveDocumentPreview {
        chat_jid: String,
        msg_id: String,
    },
    OpenDocumentExternal {
        chat_jid: String,
        msg_id: String,
    },
    OpenAvatarLightbox {
        jid: String,
        fallback_jid: Option<String>,
        is_group: bool,
        name: String,
    },
    StartCall {
        chat_jid: String,
        is_video: bool,
    },
    OpenViewOnceMedia {
        chat_jid: String,
        msg_id: String,
        sender_jid: Option<String>,
        media: MediaAttachment,
    },
    CreatePoll {
        chat_jid: String,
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
        contacts: Vec<(String, String)>,
    },
    OpenContactChat {
        jid: String,
        display_name: String,
    },
    CopyText {
        text: String,
        toast: String,
    },
    ResendMessage {
        chat_jid: String,
        msg_id: String,
    },
    SendVoiceNote {
        chat_jid: String,
        ogg_bytes: Vec<u8>,
        duration_secs: u32,
        waveform: Vec<u8>,
        reply_to: Option<ReplyContext>,
        view_once: bool,
    },
    VoiceRecordError(String),
    CopyPhoto {
        chat_jid: String,
        msg_id: String,
    },
    PasteClipboard,
    SaveMedia {
        chat_jid: String,
        msg_id: String,
        pick_location: bool,
    },
    ToggleFavoriteStickerFromMessage(ChatMessage),
    SetStickerFavorite {
        filehash: String,
        is_favorite: bool,
    },
    RemoveSavedSticker(String),
    CloseChat,
    BackToChatList,
}

/// Returns matching message IDs (oldest to newest) inside `chat_jid` for case-insensitive `query`.
pub fn search_matching_message_ids(cache: &UiCache, chat_jid: &str, query: &str) -> Vec<String> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    let Some(list) = cache.messages.get(chat_jid) else {
        return Vec::new();
    };
    list.iter()
        .filter(|m| {
            if m.deleted {
                return false;
            }
            if crate::cache::contains_case_insensitive(&m.text, &q) {
                return true;
            }
            if crate::cache::has_numeric_wa_mention(&m.text) {
                let resolved = cache.resolve_mentions(&m.text);
                if crate::cache::contains_case_insensitive(&resolved, &q) {
                    return true;
                }
            }
            if let Some(att) = &m.media {
                if att.kind == MediaKind::Document
                    && crate::cache::contains_case_insensitive(&att.filename, &q)
                {
                    return true;
                }
                if att
                    .caption
                    .as_deref()
                    .is_some_and(|c| crate::cache::contains_case_insensitive(c, &q))
                {
                    return true;
                }
            }
            if let Some(poll) = &m.poll
                && (crate::cache::contains_case_insensitive(&poll.question, &q)
                    || poll
                        .options
                        .iter()
                        .any(|o| crate::cache::contains_case_insensitive(o, &q)))
            {
                return true;
            }
            false
        })
        .map(|m| m.id.clone())
        .collect()
}

#[cfg(test)]
pub fn render_empty_chat_state(ui: &mut egui::Ui, pal: &WaPalette) {
    render_empty_chat_state_with_mascot(ui, pal, MascotStyle::Cat);
}

pub fn render_empty_chat_state_with_mascot(
    ui: &mut egui::Ui,
    pal: &WaPalette,
    mascot_style: MascotStyle,
) {
    let avail = ui.available_rect_before_wrap();
    let icon_size = if mascot_style == MascotStyle::Off {
        64.0
    } else {
        132.0
    };
    let gap = 12.0;
    let desc = "Select a conversation on the left or click Compose to start.";
    let font = FontId::proportional(13.5);
    let max_text_w = (avail.width() - 32.0).max(160.0);
    let raw_galley = ui
        .painter()
        .layout_no_wrap(desc.to_string(), font.clone(), pal.text_muted);
    let galley = if raw_galley.size().x > max_text_w {
        ui.painter()
            .layout(desc.to_string(), font, pal.text_muted, max_text_w)
    } else {
        raw_galley
    };
    let text_sz = galley.size();

    let ctx = ui.ctx().clone();
    let tap_key = ui.make_persistent_id(("wa_empty_mascot_taps", mascot_style));
    let taps = if mascot_style == MascotStyle::Off {
        0
    } else {
        ctx.data(|d| d.get_temp::<u32>(tap_key)).unwrap_or(0)
    };
    let quips: &[&str] = match mascot_style {
        MascotStyle::Skull => &[
            "Bone quiet in here. Pick a chat.",
            "Waiting on a ping.",
            "Still rattling along.",
        ],
        MascotStyle::Cat => &[
            "Still waiting. Pick any chat.",
            "Ready when you are.",
            "Quiet desk today.",
        ],
        MascotStyle::Off => &[],
    };
    let quip_galley = if taps > 0 && !quips.is_empty() {
        let quip = quips[((taps - 1) as usize) % quips.len()];
        Some(
            ui.painter()
                .layout_no_wrap(quip.to_string(), FontId::proportional(12.0), pal.text_muted),
        )
    } else {
        None
    };
    let quip_h = quip_galley.as_ref().map(|g| g.size().y + 6.0).unwrap_or(0.0);

    let block_h = icon_size + gap + text_sz.y + quip_h;
    let top_y = (avail.center().y - block_h * 0.5).max(avail.top() + 16.0);
    let icon_rect = Rect::from_center_size(
        pos2(avail.center().x, top_y + icon_size * 0.5),
        Vec2::splat(icon_size),
    );
    let text_pos = pos2(
        (avail.center().x - text_sz.x * 0.5).round(),
        (icon_rect.bottom() + gap).round(),
    );
    let _ = ui.allocate_rect(avail, Sense::hover());
    if let Some(m_resp) = paint_interactive_mascot(
        ui,
        icon_rect,
        pal,
        mascot_style,
        CatPose::ChillLounge,
        ("wa_empty_mascot", mascot_style),
        CatAnimOpts {
            hover_tip: Some(if mascot_style == MascotStyle::Skull {
                "Click to rattle"
            } else {
                "Click to poke"
            }),
            ..CatAnimOpts::default()
        },
    ) {
        if m_resp.clicked() {
            ctx.data_mut(|d| d.insert_temp(tap_key, taps.saturating_add(1)));
        }
    } else {
        // Minimal geometric speech emblem when mascot is turned Off
        let c = icon_rect.center();
        let r = 26.0;
        ui.painter().circle_filled(c, r, pal.bg_sidebar);
        ui.painter()
            .circle_stroke(c, r, Stroke::new(1.0, pal.divider));
        for dx in [-7.5_f32, 0.0, 7.5] {
            ui.painter()
                .circle_filled(pos2(c.x + dx, c.y), 2.3, pal.text_muted);
        }
    }
    ui.painter().galley(text_pos, galley, pal.text_muted);
    if let Some(qg) = quip_galley {
        let qpos = pos2(
            (avail.center().x - qg.size().x * 0.5).round(),
            (text_pos.y + text_sz.y + 6.0).round(),
        );
        ui.painter().galley(qpos, qg, pal.text_muted);
    }
}

#[allow(clippy::too_many_arguments)]
fn attach_header_context_menu(
    resp: &egui::Response,
    ctx: &egui::Context,
    cache: &UiCache,
    avatars: &mut AvatarCache,
    chat_jid: &str,
    chat_name: &str,
    is_group: bool,
    is_pinned: bool,
    is_muted: bool,
    state: &mut ChatViewState,
    action: &mut ChatAction,
    cmd_tx: &UnboundedSender<UiCommand>,
) {
    resp.context_menu(|ui| {
        let prof_lbl = if is_group { "Group Info" } else { "View Profile" };
        if ui.button(prof_lbl).clicked() {
            state.show_contact_info = true;
            *action = ChatAction::OpenProfile(chat_jid.to_string());
            ui.close();
        }
        if !chat_jid.ends_with("@newsletter") && ui.button("Voice Call").clicked() {
            *action = ChatAction::StartCall {
                chat_jid: chat_jid.to_string(),
                is_video: false,
            };
            ui.close();
        }
        if !chat_jid.ends_with("@newsletter") && ui.button("Video Call").clicked() {
            *action = ChatAction::StartCall {
                chat_jid: chat_jid.to_string(),
                is_video: true,
            };
            ui.close();
        }
        if ui.button("Search in Conversation").clicked() {
            state.show_search = true;
            state.search_focus_requested = true;
            ui.close();
        }
        if ui
            .button(if is_pinned { "Unpin Chat" } else { "Pin Chat" })
            .clicked()
        {
            *action = ChatAction::TogglePin(chat_jid.to_string());
            ui.close();
        }
        if is_muted {
            if ui.button("Unmute Chat").clicked() {
                *action = ChatAction::ToggleMute(chat_jid.to_string());
                ui.close();
            }
        } else {
            ui.menu_button("Mute Chat", |ui| {
                if ui.button("8 Hours").clicked() {
                    *action = ChatAction::MuteChatFor {
                        chat_jid: chat_jid.to_string(),
                        duration_secs: Some(8 * 3600),
                    };
                    ui.close();
                }
                if ui.button("1 Week").clicked() {
                    *action = ChatAction::MuteChatFor {
                        chat_jid: chat_jid.to_string(),
                        duration_secs: Some(7 * 86400),
                    };
                    ui.close();
                }
                if ui.button("Always").clicked() {
                    *action = ChatAction::MuteChatFor {
                        chat_jid: chat_jid.to_string(),
                        duration_secs: None,
                    };
                    ui.close();
                }
            });
        }
        if ui.button("Refresh Profile Photo").clicked() {
            avatars.force_refresh(
                chat_jid,
                cache.resolved_pn_for(chat_jid),
                is_group,
                cmd_tx,
            );
            ui.close();
        }
        ui.separator();
        if ui.button("Copy Display Name").clicked() {
            ctx.copy_text(chat_name.to_string());
            ui.close();
        }
        if let Some(phone) = cache.formatted_phone_number(chat_jid)
            && ui.button("Copy Phone Number").clicked()
        {
            ctx.copy_text(phone);
            ui.close();
        }
    });
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub fn render_chat_header(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    pal: &WaPalette,
    cache: &UiCache,
    avatars: &mut AvatarCache,
    chat_jid: &str,
    typing_text: Option<&str>,
    presence: Option<&ChatPresenceInfo>,
    state: &mut ChatViewState,
    cmd_tx: &UnboundedSender<UiCommand>,
) -> ChatAction {
    render_chat_header_with_layout(
        ui, ctx, pal, cache, avatars, chat_jid, typing_text, presence, state, cmd_tx, false,
        false,
    )
}

pub fn estimate_chat_header_exact_height(
    _ctx: &egui::Context,
    _show_search: bool,
    avail_w: f32,
    compact_height: bool,
    hdr_margin: egui::Margin,
) -> f32 {
    let hdr_w = (avail_w - hdr_margin.sum().x).max(180.0);
    let base_h = if compact_height || hdr_w < 420.0 {
        46.0
    } else {
        90.0
    };
    base_h + hdr_margin.sum().y
}

#[allow(clippy::too_many_arguments)]
pub fn render_chat_header_with_layout(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    pal: &WaPalette,
    cache: &UiCache,
    avatars: &mut AvatarCache,
    chat_jid: &str,
    _typing_text: Option<&str>,
    presence: Option<&ChatPresenceInfo>,
    state: &mut ChatViewState,
    cmd_tx: &UnboundedSender<UiCommand>,
    show_back: bool,
    compact_height: bool,
) -> ChatAction {
    ui.spacing_mut().item_spacing.y = 0.0;
    let mut action = ChatAction::None;
    let chat_name = cache.display_name(chat_jid);
    let chat = cache.chats.get(chat_jid);
    let is_group = chat.map(|c| c.is_group).unwrap_or_else(|| chat_jid.ends_with("@g.us"));
    let is_pinned = chat.is_some_and(|c| c.pinned);
    let is_muted = chat.is_some_and(|c| c.muted);

    if !state.has_blocking_modal() && ui.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::F)) {
        state.show_search = true;
        state.search_focus_requested = true;
    }

    if !state.has_blocking_modal()
        && state.show_search
        && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
    {
        state.show_search = false;
        state.search_query.clear();
        state.search_match_idx = 0;
        state.jump_to_msg_id = None;
        state.jump_settle_retries = 0;
    }

    let subtitle: Option<(String, Color32)> = if is_group {
        if let Some((comm_name, kind)) = cache.community_name_for_chat(chat_jid) {
            let member_count = chat.map(|c| c.participants.len()).unwrap_or(0);
            let label = if kind == Some(crate::model::CommunitySubgroupKind::Announcement) {
                format!("{comm_name} - Announcements")
            } else if member_count > 0 {
                format!("{comm_name} - {member_count} members")
            } else {
                comm_name
            };
            Some((label, pal.text_muted))
        } else {
            chat.filter(|c| !c.participants.is_empty())
                .map(|c| (format!("{} members", c.participants.len()), pal.text_muted))
        }
    } else if let Some(pres) = presence {
        if pres.online {
            Some(("Online".to_string(), pal.online_dot))
        } else {
            pres.last_seen.map(|ts| {
                (
                    format!(
                        "Last seen {} {}",
                        format_date_separator(ts),
                        format_message_time(ts)
                    ),
                    pal.text_muted,
                )
            })
        }
    } else {
        None
    };

    let hdr_w = ui.available_width().max(180.0);
    let use_compact_bar = compact_height || hdr_w < 420.0;

    let hdr_rect = if use_compact_bar {
        let hdr_h = 46.0;
        let (hdr_rect, _) = ui.allocate_exact_size(Vec2::new(hdr_w, hdr_h), Sense::hover());
        let cy = hdr_rect.center().y;
        let btn_radius = 15.0;
        let btn_sz = Vec2::splat(30.0);

        let search_rect = if show_back {
            let back_rect =
                Rect::from_center_size(pos2(hdr_rect.left() + btn_radius, cy), btn_sz);
            let back_resp = ui
                .interact(
                    back_rect,
                    ui.make_persistent_id("wa_chat_hdr_back"),
                    Sense::click(),
                )
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text("Back to conversations (Alt+Left)");
            let back_hov =
                ctx.animate_bool_responsive(back_resp.id.with("hov"), back_resp.hovered());
            ui.painter().circle_filled(
                back_rect.center(),
                btn_radius,
                lerp_color(pal.bg_surface, pal.bg_elevated, back_hov),
            );
            ui.painter().circle_stroke(
                back_rect.center(),
                btn_radius,
                Stroke::new(1.0, pal.border_interactive),
            );
            paint_chevron_left(ui.painter(), back_rect.center(), 12.0, pal.text_primary);
            if back_resp.clicked() {
                action = ChatAction::BackToChatList;
            }
            Rect::from_center_size(pos2(back_rect.center().x + 36.0, cy), btn_sz)
        } else {
            Rect::from_center_size(pos2(hdr_rect.left() + btn_radius, cy), btn_sz)
        };

        let search_resp = ui
            .interact(
                search_rect,
                ui.make_persistent_id("wa_chat_hdr_search"),
                Sense::click(),
            )
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text("Search in conversation (Ctrl+F)");
        let search_hov =
            ctx.animate_bool_responsive(search_resp.id.with("hov"), search_resp.hovered());
        ui.painter().circle_filled(
            search_rect.center(),
            btn_radius,
            if state.show_search {
                pal.accent
            } else {
                lerp_color(pal.bg_surface, pal.bg_elevated, search_hov)
            },
        );
        ui.painter().circle_stroke(
            search_rect.center(),
            btn_radius,
            Stroke::new(
                1.0,
                if state.show_search {
                    pal.accent
                } else {
                    pal.border_interactive
                },
            ),
        );
        paint_ios_action_icon(
            ctx,
            ui.painter(),
            search_rect.center(),
            16.0,
            if state.show_search {
                Color32::WHITE
            } else {
                pal.text_primary
            },
            IosActionIcon::Search,
            false,
        );
        if search_resp.clicked() {
            state.show_search = !state.show_search;
            if state.show_search {
                state.search_focus_requested = true;
            } else {
                state.search_focus_requested = false;
                state.search_query.clear();
                state.search_match_idx = 0;
                state.jump_to_msg_id = None;
                state.jump_settle_retries = 0;
            }
        }
        let left_cluster_right = search_rect.right();

        let info_rect =
            Rect::from_center_size(pos2(hdr_rect.right() - btn_radius, cy), btn_sz);
        let show_vcall_btn = !chat_jid.ends_with("@newsletter") && hdr_w >= 340.0;
        let show_call_btn = !chat_jid.ends_with("@newsletter") && hdr_w >= 390.0;
        let mut right_cluster_left = info_rect.left();

        if show_vcall_btn {
            let vcall_rect =
                Rect::from_center_size(pos2(info_rect.center().x - 36.0, cy), btn_sz);
            right_cluster_left = vcall_rect.left();
            let vcall_resp = ui
                .interact(
                    vcall_rect,
                    ui.make_persistent_id("wa_chat_hdr_vcall"),
                    Sense::click(),
                )
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(if is_group {
                    "Start group video call"
                } else {
                    "Start video call"
                });
            let vcall_hov =
                ctx.animate_bool_responsive(vcall_resp.id.with("hov"), vcall_resp.hovered());
            ui.painter().circle_filled(
                vcall_rect.center(),
                btn_radius,
                lerp_color(pal.bg_surface, pal.bg_elevated, vcall_hov),
            );
            ui.painter().circle_stroke(
                vcall_rect.center(),
                btn_radius,
                Stroke::new(1.0, pal.border_interactive),
            );
            paint_ios_action_icon(
                ctx,
                ui.painter(),
                vcall_rect.center(),
                16.5,
                pal.text_primary,
                IosActionIcon::Video,
                false,
            );
            if vcall_resp.clicked() {
                action = ChatAction::StartCall {
                    chat_jid: chat_jid.to_string(),
                    is_video: true,
                };
            }
            if show_call_btn {
                let call_rect =
                    Rect::from_center_size(pos2(info_rect.center().x - 72.0, cy), btn_sz);
                right_cluster_left = call_rect.left();
                let call_resp = ui
                    .interact(
                        call_rect,
                        ui.make_persistent_id("wa_chat_hdr_call"),
                        Sense::click(),
                    )
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text(if is_group {
                        "Start group voice call"
                    } else {
                        "Start voice call"
                    });
                let call_hov =
                    ctx.animate_bool_responsive(call_resp.id.with("hov"), call_resp.hovered());
                ui.painter().circle_filled(
                    call_rect.center(),
                    btn_radius,
                    lerp_color(pal.bg_surface, pal.bg_elevated, call_hov),
                );
                ui.painter().circle_stroke(
                    call_rect.center(),
                    btn_radius,
                    Stroke::new(1.0, pal.border_interactive),
                );
                paint_ios_action_icon(
                    ctx,
                    ui.painter(),
                    call_rect.center(),
                    16.0,
                    pal.text_primary,
                    IosActionIcon::Phone,
                    false,
                );
                if call_resp.clicked() {
                    action = ChatAction::StartCall {
                        chat_jid: chat_jid.to_string(),
                        is_video: false,
                    };
                }
            }
        }

        let info_resp = ui
            .interact(
                info_rect,
                ui.make_persistent_id("wa_chat_hdr_info"),
                Sense::click(),
            )
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(if is_group {
                "Group Info & Media"
            } else {
                "Contact Profile & Media"
            });
        let info_hov = ctx.animate_bool_responsive(info_resp.id.with("hov"), info_resp.hovered());
        ui.painter().circle_filled(
            info_rect.center(),
            btn_radius,
            if state.show_contact_info {
                pal.accent
            } else {
                lerp_color(pal.bg_surface, pal.bg_elevated, info_hov)
            },
        );
        ui.painter().circle_stroke(
            info_rect.center(),
            btn_radius,
            Stroke::new(
                1.0,
                if state.show_contact_info {
                    pal.accent
                } else {
                    pal.border_interactive
                },
            ),
        );
        paint_ios_action_icon(
            ctx,
            ui.painter(),
            info_rect.center(),
            16.5,
            if state.show_contact_info {
                Color32::WHITE
            } else {
                pal.text_primary
            },
            IosActionIcon::Info,
            state.show_contact_info,
        );
        if info_resp.clicked() {
            state.show_contact_info = !state.show_contact_info;
            if state.show_contact_info {
                action = ChatAction::OpenProfile(chat_jid.to_string());
            }
        }

        let av_left = left_cluster_right + 8.0;
        let av_rect = Rect::from_center_size(pos2(av_left + 17.0, cy), Vec2::splat(34.0));
        let mut av_ui = ui.new_child(UiBuilder::new().max_rect(av_rect));
        avatars.paint_avatar(
            &mut av_ui,
            ctx,
            cmd_tx,
            chat_jid,
            cache.resolved_pn_for(chat_jid),
            &chat_name,
            is_group,
            34.0,
        );
        let av_click = ui
            .interact(
                av_rect,
                ui.make_persistent_id(("wa_chat_hdr_av", chat_jid)),
                Sense::click(),
            )
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text("Click to view full photo");
        if av_click.clicked() {
            action = ChatAction::OpenAvatarLightbox {
                jid: chat_jid.to_string(),
                fallback_jid: cache.resolved_pn_for(chat_jid).map(ToString::to_string),
                is_group,
                name: chat_name.clone(),
            };
        }

        let right_edge = right_cluster_left - 8.0;
        let text_left = av_rect.right() + 8.0;
        let text_w = (right_edge - text_left).max(48.0);
        let info_zone = Rect::from_min_max(
            pos2(text_left, hdr_rect.top()),
            pos2(text_left + text_w, hdr_rect.bottom()),
        );
        let zone_resp = ui
            .interact(
                info_zone,
                ui.make_persistent_id(("wa_chat_hdr_pill", chat_jid)),
                Sense::click(),
            )
            .on_hover_cursor(CursorIcon::PointingHand);
        let blur_name = cache.prefs.privacy.enabled
            && cache.prefs.privacy.blur_names
            && !zone_resp.hovered();
        let name_font = FontId::new(13.5, egui::FontFamily::Proportional);
        let shown_name = if blur_name {
            truncate_to_width(ui.painter(), "Contact hidden", &name_font, text_w)
        } else {
            truncate_to_width(ui.painter(), &chat_name, &name_font, text_w)
        };
        let tip = if !blur_name && shown_name != chat_name {
            format!("{chat_name} - Contact details")
        } else {
            "Contact details".to_string()
        };
        let zone_resp = zone_resp.on_hover_text(tip);
        let name_galley =
            ui.painter()
                .layout_no_wrap(shown_name, name_font, pal.text_primary);
        if let Some((sub_txt, sub_col)) = subtitle {
            let sub_font = FontId::proportional(10.5);
            let shown_sub = truncate_to_width(ui.painter(), &sub_txt, &sub_font, text_w);
            let sub_galley = ui.painter().layout_no_wrap(shown_sub, sub_font, sub_col);
            let total_h = name_galley.size().y + 1.0 + sub_galley.size().y;
            let top_y = (cy - total_h * 0.5).round();
            ui.painter().galley(
                pos2(text_left, top_y),
                name_galley.clone(),
                pal.text_primary,
            );
            ui.painter().galley(
                pos2(text_left, top_y + name_galley.size().y + 1.0),
                sub_galley,
                sub_col,
            );
        } else {
            let top_y = (cy - name_galley.size().y * 0.5).round();
            ui.painter()
                .galley(pos2(text_left, top_y), name_galley, pal.text_primary);
        }
        if zone_resp.clicked() {
            state.show_contact_info = !state.show_contact_info;
            if state.show_contact_info {
                action = ChatAction::OpenProfile(chat_jid.to_string());
            }
        }
        for hdr_item in [&av_click, &zone_resp] {
            attach_header_context_menu(
                hdr_item,
                ctx,
                cache,
                avatars,
                chat_jid,
                &chat_name,
                is_group,
                is_pinned,
                is_muted,
                state,
                &mut action,
                cmd_tx,
            );
        }
        hdr_rect
    } else {
        // Reserve constant header height so late-arriving presence/typing subtitles never bounce the chat viewport.
        let hdr_h = 90.0;
        let (hdr_rect, _) = ui.allocate_exact_size(Vec2::new(hdr_w, hdr_h), Sense::hover());

        // Left floating cluster: optional Back (in narrow single-pane) + Search in conversation
        let btn_cy = hdr_rect.top() + 36.0;
        let (search_rect, left_cluster_w) = if show_back {
            let back_rect =
                Rect::from_center_size(pos2(hdr_rect.left() + 20.0, btn_cy), Vec2::splat(34.0));
            let back_resp = ui
                .interact(
                    back_rect,
                    ui.make_persistent_id("wa_chat_hdr_back"),
                    Sense::click(),
                )
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text("Back to conversations (Alt+Left)");
            let back_hov =
                ctx.animate_bool_responsive(back_resp.id.with("hov"), back_resp.hovered());
            ui.painter().circle_filled(
                back_rect.center(),
                17.0,
                lerp_color(pal.bg_surface, pal.bg_elevated, back_hov),
            );
            ui.painter().circle_stroke(
                back_rect.center(),
                17.0,
                Stroke::new(1.0, pal.border_interactive),
            );
            paint_chevron_left(ui.painter(), back_rect.center(), 13.0, pal.text_primary);
            if back_resp.clicked() {
                action = ChatAction::BackToChatList;
            }
            (
                Rect::from_center_size(pos2(hdr_rect.left() + 60.0, btn_cy), Vec2::splat(34.0)),
                90.0_f32,
            )
        } else {
            (
                Rect::from_center_size(pos2(hdr_rect.left() + 20.0, btn_cy), Vec2::splat(34.0)),
                50.0_f32,
            )
        };

        let search_resp = ui
            .interact(
                search_rect,
                ui.make_persistent_id("wa_chat_hdr_search"),
                Sense::click(),
            )
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text("Search in conversation (Ctrl+F)");
        let search_hov =
            ctx.animate_bool_responsive(search_resp.id.with("hov"), search_resp.hovered());
        ui.painter().circle_filled(
            search_rect.center(),
            17.0,
            if state.show_search {
                pal.accent
            } else {
                lerp_color(pal.bg_surface, pal.bg_elevated, search_hov)
            },
        );
        ui.painter().circle_stroke(
            search_rect.center(),
            17.0,
            Stroke::new(
                1.0,
                if state.show_search {
                    pal.accent
                } else {
                    pal.border_interactive
                },
            ),
        );
        paint_ios_action_icon(
            ctx,
            ui.painter(),
            search_rect.center(),
            17.5,
            if state.show_search {
                Color32::WHITE
            } else {
                pal.text_primary
            },
            IosActionIcon::Search,
            false,
        );
        if search_resp.clicked() {
            state.show_search = !state.show_search;
            if state.show_search {
                state.search_focus_requested = true;
            } else {
                state.search_focus_requested = false;
                state.search_query.clear();
                state.search_match_idx = 0;
                state.jump_to_msg_id = None;
                state.jump_settle_retries = 0;
            }
        }

        // Right floating cluster (left-to-right): Call, Video Call, Info (rightmost)
        let show_video_call_btn = !chat_jid.ends_with("@newsletter") && hdr_w >= 400.0;
        let show_call_btn = !chat_jid.ends_with("@newsletter") && hdr_w >= 360.0;
        let info_rect =
            Rect::from_center_size(pos2(hdr_rect.right() - 20.0, btn_cy), Vec2::splat(34.0));
        if show_video_call_btn {
            let vcall_rect = Rect::from_center_size(
                pos2(info_rect.center().x - 40.0, btn_cy),
                Vec2::splat(34.0),
            );
            let vcall_resp = ui
                .interact(
                    vcall_rect,
                    ui.make_persistent_id("wa_chat_hdr_vcall"),
                    Sense::click(),
                )
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(if is_group {
                    "Start group video call"
                } else {
                    "Start video call"
                });
            let vcall_hov =
                ctx.animate_bool_responsive(vcall_resp.id.with("hov"), vcall_resp.hovered());
            ui.painter().circle_filled(
                vcall_rect.center(),
                17.0,
                lerp_color(pal.bg_surface, pal.bg_elevated, vcall_hov),
            );
            ui.painter().circle_stroke(
                vcall_rect.center(),
                17.0,
                Stroke::new(1.0, pal.border_interactive),
            );
            paint_ios_action_icon(
                ctx,
                ui.painter(),
                vcall_rect.center(),
                18.5,
                pal.text_primary,
                IosActionIcon::Video,
                false,
            );
            if vcall_resp.clicked() {
                action = ChatAction::StartCall {
                    chat_jid: chat_jid.to_string(),
                    is_video: true,
                };
            }
        }
        if show_call_btn {
            let call_offset = if show_video_call_btn { 80.0 } else { 40.0 };
            let call_rect = Rect::from_center_size(
                pos2(info_rect.center().x - call_offset, btn_cy),
                Vec2::splat(34.0),
            );
            let call_resp = ui
                .interact(
                    call_rect,
                    ui.make_persistent_id("wa_chat_hdr_call"),
                    Sense::click(),
                )
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(if is_group {
                    "Start group voice call"
                } else {
                    "Start voice call"
                });
            let call_hov =
                ctx.animate_bool_responsive(call_resp.id.with("hov"), call_resp.hovered());
            ui.painter().circle_filled(
                call_rect.center(),
                17.0,
                lerp_color(pal.bg_surface, pal.bg_elevated, call_hov),
            );
            ui.painter().circle_stroke(
                call_rect.center(),
                17.0,
                Stroke::new(1.0, pal.border_interactive),
            );
            paint_ios_action_icon(
                ctx,
                ui.painter(),
                call_rect.center(),
                18.0,
                pal.text_primary,
                IosActionIcon::Phone,
                false,
            );
            if call_resp.clicked() {
                action = ChatAction::StartCall {
                    chat_jid: chat_jid.to_string(),
                    is_video: false,
                };
            }
        }

        // Info drawer toggle button
        let info_resp = ui
            .interact(
                info_rect,
                ui.make_persistent_id("wa_chat_hdr_info"),
                Sense::click(),
            )
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(if is_group {
                "Group Info & Media"
            } else {
                "Contact Profile & Media"
            });
        let info_hov = ctx.animate_bool_responsive(info_resp.id.with("hov"), info_resp.hovered());
        ui.painter().circle_filled(
            info_rect.center(),
            17.0,
            if state.show_contact_info {
                pal.accent
            } else {
                lerp_color(pal.bg_surface, pal.bg_elevated, info_hov)
            },
        );
        ui.painter().circle_stroke(
            info_rect.center(),
            17.0,
            Stroke::new(
                1.0,
                if state.show_contact_info {
                    pal.accent
                } else {
                    pal.border_interactive
                },
            ),
        );
        paint_ios_action_icon(
            ctx,
            ui.painter(),
            info_rect.center(),
            18.0,
            if state.show_contact_info {
                Color32::WHITE
            } else {
                pal.text_primary
            },
            IosActionIcon::Info,
            state.show_contact_info,
        );
        if info_resp.clicked() {
            state.show_contact_info = !state.show_contact_info;
            if state.show_contact_info {
                action = ChatAction::OpenProfile(chat_jid.to_string());
            }
        }

        // Center stacked clickable 44px avatar + compact contact pill
        let cx = hdr_rect.center().x;
        let avatar_rect =
            Rect::from_min_size(pos2(cx - 22.0, hdr_rect.top() + 2.0), Vec2::splat(44.0));
        let mut av_ui = ui.new_child(UiBuilder::new().max_rect(avatar_rect));
        avatars.paint_avatar(
            &mut av_ui,
            ctx,
            cmd_tx,
            chat_jid,
            cache.resolved_pn_for(chat_jid),
            &chat_name,
            is_group,
            44.0,
        );
        let av_click = ui
            .interact(
                avatar_rect,
                ui.make_persistent_id(("wa_chat_hdr_av", chat_jid)),
                Sense::click(),
            )
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text("Click to view full photo");
        if av_click.clicked() {
            action = ChatAction::OpenAvatarLightbox {
                jid: chat_jid.to_string(),
                fallback_jid: cache.resolved_pn_for(chat_jid).map(ToString::to_string),
                is_group,
                name: chat_name.clone(),
            };
        }

        let right_cluster_w: f32 = if show_video_call_btn {
            130.0
        } else if show_call_btn {
            90.0
        } else {
            50.0
        };
        let side_cluster_w = right_cluster_w.max(left_cluster_w);
        let max_pill_w = (hdr_w - side_cluster_w * 2.0).clamp(72.0, 280.0);
        let pill_font = crate::ui::theme::wa_font_id(ctx, 13.0, true, false, false);
        let max_name_w = (max_pill_w - 16.0).max(20.0);
        let short_name = truncate_to_width(ui.painter(), &chat_name, &pill_font, max_name_w);
        let name_galley = ui.painter().layout_no_wrap(
            short_name.clone(),
            pill_font.clone(),
            pal.text_primary,
        );
        let pill_w = (name_galley.size().x + 16.0).clamp(44.0, max_pill_w);
        let pill_rect = Rect::from_min_size(
            pos2(cx - pill_w * 0.5, hdr_rect.top() + 50.0),
            Vec2::new(pill_w, 22.0),
        );
        let pill_resp = ui
            .interact(
                pill_rect,
                ui.make_persistent_id(("wa_chat_hdr_pill", chat_jid)),
                Sense::click(),
            )
            .on_hover_cursor(CursorIcon::PointingHand);
        let blur_name = cache.prefs.privacy.enabled
            && cache.prefs.privacy.blur_names
            && !pill_resp.hovered();
        let tip = if !blur_name && short_name != chat_name {
            format!("{chat_name} - Contact details")
        } else {
            "Contact details".to_string()
        };
        let pill_resp = pill_resp.on_hover_text(tip);

        let displayed_short = if blur_name {
            truncate_to_width(ui.painter(), "Contact hidden", &pill_font, max_name_w)
        } else {
            short_name
        };

        let pill_hov = ctx.animate_bool_responsive(pill_resp.id.with("hov"), pill_resp.hovered());
        if pill_hov > 0.01 {
            ui.painter().rect_filled(
                pill_rect,
                CornerRadius::same(8),
                lerp_color(Color32::TRANSPARENT, pal.bg_hover, pill_hov),
            );
        }
        let label_galley =
            ui.painter()
                .layout_no_wrap(displayed_short, pill_font, pal.text_primary);
        let ink = if label_galley.mesh_bounds.is_finite()
            && label_galley.mesh_bounds.width() > 0.0
            && label_galley.mesh_bounds.height() > 0.0
        {
            label_galley.mesh_bounds
        } else {
            label_galley.rect
        };
        let text_x = (pill_rect.center().x - ink.center().x).round();
        ui.painter().galley(
            pos2(text_x, (pill_rect.center().y - ink.center().y).round()),
            label_galley,
            pal.text_primary,
        );
        if pill_resp.clicked() {
            state.show_contact_info = !state.show_contact_info;
            if state.show_contact_info {
                action = ChatAction::OpenProfile(chat_jid.to_string());
            }
        }

        for hdr_item in [&av_click, &pill_resp] {
            attach_header_context_menu(
                hdr_item,
                ctx,
                cache,
                avatars,
                chat_jid,
                &chat_name,
                is_group,
                is_pinned,
                is_muted,
                state,
                &mut action,
                cmd_tx,
            );
        }

        if let Some((sub_txt, sub_col)) = subtitle {
            let sub_font = FontId::proportional(11.0);
            let shown_sub =
                truncate_to_width(ui.painter(), &sub_txt, &sub_font, (hdr_w - 40.0).max(80.0));
            ui.painter().text(
                pos2(cx, hdr_rect.top() + 81.0),
                egui::Align2::CENTER_CENTER,
                shown_sub,
                sub_font,
                sub_col,
            );
        }
        hdr_rect
    };

    // Floating In-Chat Search Bar (overlay anchored below header so CentralPanel never shifts)
    let search_t = ctx.animate_bool_with_time_and_easing(
        ctx.viewport_id().0.with("wa_inchat_search_anim"),
        state.show_search,
        0.22,
        egui::emath::easing::cubic_out,
    );
    if state.show_search && state.search_focus_requested && search_t <= 0.005 {
        ctx.request_repaint();
    }
    if search_t > 0.005 {
        let bar_w = (hdr_w - 8.0).clamp(200.0, 560.0);
        let bar_x = (hdr_rect.center().x - bar_w * 0.5).round();
        let bar_y_open = hdr_rect.bottom() + 10.0;
        let bar_y = (bar_y_open - (1.0 - search_t) * 14.0).round();
        let mut match_count = state.cached_search_matches(cache, chat_jid).len();
        if state.search_match_idx >= match_count {
            state.search_match_idx = match_count.saturating_sub(1);
        }
        let bar_shadow = egui::epaint::Shadow {
            offset: [0, 4],
            blur: 14,
            spread: 0,
            color: Color32::from_rgba_unmultiplied(0, 0, 0, (34.0 * search_t) as u8),
        };

        egui::Area::new(ctx.viewport_id().0.with("wa_inchat_search_bar"))
            .order(egui::Order::Foreground)
            .fade_in(false)
            .default_size(Vec2::new(bar_w, 34.0))
            .interactable(state.show_search)
            .fixed_pos(pos2(bar_x, bar_y))
            .show(ctx, |ui| {
                ui.multiply_opacity(search_t);
                egui::Frame::new()
                    .fill(pal.bg_surface)
                    .stroke(Stroke::new(1.0, pal.border_interactive))
                    .corner_radius(CornerRadius::same(12))
                    .shadow(bar_shadow)
                    .inner_margin(egui::Margin::symmetric(10, 5))
                    .show(ui, |ui| {
                        let inner_w = (bar_w - 20.0).max(120.0);
                        let row_h = 24.0;
                        let (row_r, _) =
                            ui.allocate_exact_size(Vec2::new(inner_w, row_h), Sense::hover());
                        let cy = row_r.center().y;

                        paint_ios_action_icon(
                            ctx,
                            ui.painter(),
                            pos2(row_r.left() + 8.0, cy),
                            14.5,
                            pal.text_muted,
                            IosActionIcon::Search,
                            false,
                        );

                        let count_label = if state.search_query.trim().is_empty() {
                            String::new()
                        } else if match_count == 0 {
                            "0 matches".to_string()
                        } else {
                            format!("{} of {}", state.search_match_idx + 1, match_count)
                        };
                        let count_w = if count_label.is_empty() {
                            0.0
                        } else {
                            ui.painter()
                                .layout_no_wrap(
                                    count_label.clone(),
                                    FontId::proportional(11.5),
                                    pal.text_muted,
                                )
                                .size()
                                .x
                        };
                        let controls_w = if count_label.is_empty() {
                            78.0
                        } else {
                            (78.0 + count_w + 14.0).min(inner_w * 0.55)
                        };
                        let edit_left = row_r.left() + 24.0;
                        let edit_right = (row_r.right() - controls_w).max(edit_left + 56.0);
                        let edit_w = (edit_right - edit_left).max(56.0);
                        let edit_rect = Rect::from_min_max(
                            pos2(edit_left, row_r.top()),
                            pos2(edit_right, row_r.bottom()),
                        );

                        let search_input_id = ui.make_persistent_id("wa_inchat_search_input");

                        ui.scope_builder(
                            UiBuilder::new()
                                .max_rect(edit_rect)
                                .layout(Layout::left_to_right(Align::Center)),
                            |ui| {
                                let prev_q = state.search_query.clone();
                                let resp = ui.add(
                                    egui::TextEdit::singleline(&mut state.search_query)
                                        .id(search_input_id)
                                        .frame(egui::Frame::NONE)
                                        .font(FontId::proportional(13.0))
                                        .align(egui::Align2::LEFT_CENTER)
                                        .min_size(Vec2::new(edit_w, row_h))
                                        .desired_width(edit_w)
                                        .clip_text(true)
                                        .hint_text(
                                            RichText::new("Find in conversation...")
                                                .size(13.0)
                                                .color(pal.text_muted),
                                        ),
                                );
                                if state.show_search && state.search_focus_requested {
                                    // Wait until Area finishes its invisible initial sizing pass and pointer release
                                    // so clicking the Search button leaves the TextEdit focused for immediate typing.
                                    if !ui.is_sizing_pass()
                                        && !ctx.input(|i| i.pointer.any_down())
                                    {
                                        resp.request_focus();
                                        state.search_focus_requested = false;
                                    }
                                    ctx.request_repaint();
                                }
                                if state.search_query != prev_q {
                                    let updated = state.cached_search_matches(cache, chat_jid);
                                    match_count = updated.len();
                                    let updated_target = updated.last().cloned();
                                    state.jump_settle_retries = 0;
                                    if match_count > 0 {
                                        state.search_match_idx = match_count - 1;
                                        state.jump_to_msg_id = updated_target;
                                    } else {
                                        state.search_match_idx = 0;
                                        state.jump_to_msg_id = None;
                                    }
                                }
                                if resp.has_focus()
                                    && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                    && match_count > 0
                                {
                                    let backwards = ui.input(|i| i.modifiers.shift);
                                    let next_idx = if backwards {
                                        (state.search_match_idx + 1) % match_count
                                    } else if state.search_match_idx == 0 {
                                        match_count - 1
                                    } else {
                                        state.search_match_idx - 1
                                    };
                                    state.search_match_idx = next_idx;
                                    state.jump_settle_retries = 0;
                                    state.jump_to_msg_id = state
                                        .cached_search_matches(cache, chat_jid)
                                        .get(next_idx)
                                        .cloned();
                                }
                            },
                        );

                        let right_rect = Rect::from_min_max(
                            pos2(edit_right + 4.0, row_r.top()),
                            row_r.max,
                        );
                        ui.scope_builder(
                            UiBuilder::new()
                                .max_rect(right_rect)
                                .layout(Layout::right_to_left(Align::Center)),
                            |ui| {
                                ui.spacing_mut().item_spacing.x = 4.0;
                                let (close_r, close_resp) =
                                    ui.allocate_exact_size(Vec2::splat(22.0), Sense::click());
                                let close_resp = close_resp
                                    .on_hover_cursor(CursorIcon::PointingHand)
                                    .on_hover_text("Close search (Esc)");
                                if close_resp.hovered() {
                                    ui.painter()
                                        .circle_filled(close_r.center(), 11.0, pal.bg_hover);
                                }
                                paint_close_icon(
                                    ui.painter(),
                                    close_r.center(),
                                    10.0,
                                    pal.text_primary,
                                );
                                if close_resp.clicked() {
                                    state.show_search = false;
                                    state.search_query.clear();
                                    state.search_match_idx = 0;
                                    state.jump_to_msg_id = None;
                                    state.jump_settle_retries = 0;
                                }

                                // Next (newer)
                                let next_r = ui
                                    .allocate_exact_size(Vec2::splat(22.0), Sense::click())
                                    .1
                                    .on_hover_cursor(CursorIcon::PointingHand)
                                    .on_hover_text("Newer match");
                                ui.painter().circle_filled(
                                    next_r.rect.center(),
                                    11.0,
                                    if next_r.hovered() && match_count > 0 {
                                        pal.bg_hover
                                    } else {
                                        pal.bg_elevated
                                    },
                                );
                                paint_chevron_down(
                                    ui.painter(),
                                    next_r.rect.center(),
                                    9.5,
                                    if match_count > 0 {
                                        pal.text_primary
                                    } else {
                                        pal.text_muted
                                    },
                                );
                                if next_r.clicked() && match_count > 0 {
                                    let next_idx = (state.search_match_idx + 1) % match_count;
                                    state.search_match_idx = next_idx;
                                    state.jump_settle_retries = 0;
                                    state.jump_to_msg_id = state
                                        .cached_search_matches(cache, chat_jid)
                                        .get(next_idx)
                                        .cloned();
                                }

                                // Previous (older)
                                let prev_r = ui
                                    .allocate_exact_size(Vec2::splat(22.0), Sense::click())
                                    .1
                                    .on_hover_cursor(CursorIcon::PointingHand)
                                    .on_hover_text("Older match (Enter)");
                                ui.painter().circle_filled(
                                    prev_r.rect.center(),
                                    11.0,
                                    if prev_r.hovered() && match_count > 0 {
                                        pal.bg_hover
                                    } else {
                                        pal.bg_elevated
                                    },
                                );
                                paint_chevron_up(
                                    ui.painter(),
                                    prev_r.rect.center(),
                                    9.5,
                                    if match_count > 0 {
                                        pal.text_primary
                                    } else {
                                        pal.text_muted
                                    },
                                );
                                if prev_r.clicked() && match_count > 0 {
                                    let next_idx = if state.search_match_idx == 0 {
                                        match_count - 1
                                    } else {
                                        state.search_match_idx - 1
                                    };
                                    state.search_match_idx = next_idx;
                                    state.jump_settle_retries = 0;
                                    state.jump_to_msg_id = state
                                        .cached_search_matches(cache, chat_jid)
                                        .get(next_idx)
                                        .cloned();
                                }

                                if !count_label.is_empty() {
                                    let col = if match_count == 0 {
                                        pal.danger
                                    } else {
                                        pal.text_muted
                                    };
                                    ui.label(RichText::new(count_label).size(11.5).color(col));
                                }
                            },
                        );
                    });
            });
    }

    action
}

fn measure_composer_capsule_heights(
    ui: &egui::Ui,
    pal: &WaPalette,
    draft: &str,
    edit_w: f32,
    pending_shift_enters: usize,
) -> (f32, f32) {
    let text_h = if draft.is_empty() && pending_shift_enters == 0 {
        20.0
    } else {
        let mut measure_txt = String::with_capacity(draft.len() + pending_shift_enters + 1);
        measure_txt.push_str(draft);
        for _ in 0..pending_shift_enters {
            measure_txt.push('\n');
        }
        if measure_txt.ends_with('\n') {
            measure_txt.push(' ');
        }
        ui.painter()
            .layout(
                measure_txt,
                FontId::proportional(13.5),
                pal.text_primary,
                edit_w,
            )
            .size()
            .y
            .clamp(20.0, 96.0)
    };
    let capsule_inner_h = (text_h + 8.0).clamp(28.0, 104.0);
    let capsule_h = capsule_inner_h + 8.0;
    (capsule_inner_h, capsule_h)
}

pub fn estimate_composer_panel_exact_height(
    ui: &egui::Ui,
    pal: &WaPalette,
    state: &ChatViewState,
    panel_avail_w: f32,
    comp_margin: egui::Margin,
) -> Option<f32> {
    let focused = state
        .last_composer_edit_id
        .is_some_and(|id| ui.memory(|m| m.has_focus(id)));
    let (plain_enter_pressed, shift_enter_count, esc_pressed) = ui.input(|i| {
        let mut plain = false;
        let mut shift_n = 0usize;
        for ev in &i.events {
            if let egui::Event::Key {
                key: egui::Key::Enter,
                pressed: true,
                modifiers,
                ..
            } = ev
                && !modifiers.ctrl
                && !modifiers.alt
                && !modifiers.command
            {
                if modifiers.shift {
                    shift_n += 1;
                } else {
                    plain = true;
                }
            }
        }
        (plain, shift_n, i.key_pressed(egui::Key::Escape))
    });
    let can_submit_attachments = !state.pending_attachments.is_empty()
        && !state.has_blocking_modal()
        && !ui.ctx().egui_wants_keyboard_input();
    let will_submit = (focused || can_submit_attachments)
        && state.voice_recorder.is_none()
        && plain_enter_pressed
        && (!state.draft.trim().is_empty() || !state.pending_attachments.is_empty());
    let will_clear_blank = focused
        && state.voice_recorder.is_none()
        && plain_enter_pressed
        && state.draft.trim().is_empty()
        && state.pending_attachments.is_empty();
    let has_banners = !esc_pressed
        && !will_submit
        && (state.editing_msg.is_some()
            || state.replying_to.is_some()
            || !state.pending_attachments.is_empty());
    if has_banners {
        return None;
    }
    let capsule_h = if state.voice_recorder.is_some() {
        36.0
    } else {
        let avail_w = (panel_avail_w - comp_margin.sum().x).max(180.0);
        let capsule_w = (avail_w - 128.0).max(120.0);
        let inner_w = (capsule_w - 20.0).max(80.0);
        let edit_w = (inner_w - 32.0).max(48.0);
        let effective_draft = if will_submit || will_clear_blank {
            ""
        } else {
            state.draft.as_str()
        };
        let pending_nl = if focused && !will_submit && !will_clear_blank {
            shift_enter_count
        } else {
            0
        };
        measure_composer_capsule_heights(ui, pal, effective_draft, edit_w, pending_nl).1
    };
    Some(capsule_h + comp_margin.sum().y)
}

#[allow(clippy::too_many_arguments)]
pub fn render_chat_composer(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    pal: &WaPalette,
    cache: &UiCache,
    media_dir: &Path,
    chat_jid: &str,
    state: &mut ChatViewState,
    cmd_tx: &UnboundedSender<UiCommand>,
) -> ChatAction {
    let mut action = ChatAction::None;

    let modal_open = state.has_blocking_modal();
    let mention_popup_active = chat_jid.ends_with("@g.us")
        && !state.show_attach_menu
        && !state.show_sticker_picker
        && trailing_mention_query(&state.draft)
            .is_some_and(|(at_idx, _)| state.mention_dismissed_at != Some(at_idx));
    if !modal_open
        && state.voice_recorder.is_none()
        && !mention_popup_active
        && (state.show_attach_menu
            || state.show_sticker_picker
            || state.replying_to.is_some()
            || state.editing_msg.is_some()
            || !state.pending_attachments.is_empty())
        && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
    {
        state.show_attach_menu = false;
        state.show_sticker_picker = false;
        state.replying_to = None;
        state.editing_msg = None;
        state.pending_attachments.clear();
        state.pending_attachment_view_once = false;
    }

    let edit_id = ui.make_persistent_id("wa_composer_input");
    state.last_composer_edit_id = Some(edit_id);
    let focused_id = ui.memory(|m| m.focused());
    let image_paste_eligible = !modal_open && !state.show_search;
    let text_paste_eligible = !modal_open && (focused_id.is_none() || focused_id == Some(edit_id));
    if ui.input(|i| i.modifiers.ctrl || i.modifiers.command) {
        state.last_ctrl_down_at = Some(std::time::Instant::now());
    }

    // Handle Ctrl+V OS Clipboard Text / Image / File Paste directly in the composer
    if image_paste_eligible {
        let now = std::time::Instant::now();
        let events = ui.input(|i| i.events.clone());
        for ev in events {
            match ev {
                egui::Event::PasteImage(color_img) => {
                    if let Some(pasted_path) =
                        crate::clipboard::save_color_image_png(media_dir, &color_img)
                    {
                        state.pending_attachments.push((pasted_path, false));
                        state.show_attach_menu = false;
                        state.last_paste_handled_at = Some(now);
                        state.composer_focus_requested = true;
                    }
                }
                egui::Event::Paste(pasted_text) => {
                    if text_paste_eligible && focused_id.is_none() && !pasted_text.is_empty() {
                        state.last_paste_handled_at = Some(now);
                        state.draft.push_str(&pasted_text);
                        state.composer_focus_requested = true;
                    }
                }
                egui::Event::Key {
                    key: egui::Key::V,
                    pressed: true,
                    modifiers,
                    ..
                } if modifiers.ctrl || modifiers.command => {
                    try_os_clipboard_paste(state, media_dir, now, 150);
                }
                egui::Event::Key {
                    key: egui::Key::V,
                    pressed: false,
                    modifiers,
                    ..
                } if modifiers.ctrl
                    || modifiers.command
                    || state
                        .last_ctrl_down_at
                        .is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(350)) =>
                {
                    try_os_clipboard_paste(state, media_dir, now, 400);
                }
                _ => {}
            }
        }
    }

    let has_any_banner = state.editing_msg.is_some()
        || state.replying_to.is_some()
        || !state.pending_attachments.is_empty();
    let banner_t = ctx.animate_bool_with_time_and_easing(
        ui.make_persistent_id("wa_composer_banner_anim"),
        has_any_banner,
        0.15,
        egui::emath::easing::cubic_out,
    );
    let banner_alpha = banner_t.clamp(0.20, 1.0);

    // Reply or Edit Context Banner
    if let Some((_edit_id, orig)) = state.editing_msg.clone() {
        egui::Frame::new()
            .fill(pal.accent_soft)
            .corner_radius(CornerRadius::same(10))
            .inner_margin(egui::Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.multiply_opacity(banner_alpha);
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    let clip = truncate_chars_ellipsis(&orig, 64);
                    let lbl_w = (ui.available_width() - 68.0).max(80.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(lbl_w, 22.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!("Editing: {clip}"))
                                        .size(12.0)
                                        .color(pal.text_primary),
                                )
                                .truncate(),
                            );
                        },
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if small_pill_button(
                            ui,
                            "Cancel",
                            pal.bg_surface,
                            pal.text_primary,
                            Stroke::new(1.0, pal.border_interactive),
                            8,
                            Vec2::new(56.0, 22.0),
                        )
                        .clicked()
                        {
                            state.editing_msg = None;
                            state.draft.clear();
                        }
                    });
                });
            });
        ui.add_space(5.0);
    } else if let Some(rep) = state.replying_to.clone() {
        egui::Frame::new()
            .fill(pal.bg_elevated)
            .corner_radius(CornerRadius::same(10))
            .inner_margin(egui::Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.multiply_opacity(banner_alpha);
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    let who = if rep.from_me {
                        "You".to_string()
                    } else {
                        cache.display_name(&rep.sender_jid)
                    };
                    let resolved_rep = cache.resolve_mentions(&rep.text);
                    let clip = truncate_chars_ellipsis(&resolved_rep, 60);
                    let rep_label = if let Some(gname) = rep
                        .remote_chat_name
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        format!("Replying privately ({gname}) to {who}: {clip}")
                    } else {
                        format!("Replying to {who}: {clip}")
                    };
                    let lbl_w = (ui.available_width() - 68.0).max(80.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(lbl_w, 22.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(rep_label)
                                        .size(12.0)
                                        .color(pal.text_primary),
                                )
                                .truncate(),
                            );
                        },
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if small_pill_button(
                            ui,
                            "Cancel",
                            pal.bg_surface,
                            pal.text_primary,
                            Stroke::new(1.0, pal.border_interactive),
                            8,
                            Vec2::new(56.0, 22.0),
                        )
                        .clicked()
                        {
                            state.replying_to = None;
                        }
                    });
                });
            });
        ui.add_space(5.0);
    }

    // Staged Clipboard / Multi-File Attachment Preview Banner
    if !state.pending_attachments.is_empty() {
        let count = state.pending_attachments.len();
        egui::Frame::new()
            .fill(pal.bg_sidebar)
            .stroke(Stroke::new(1.0, pal.border_interactive))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(egui::Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.multiply_opacity(banner_alpha);
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    if count == 1 {
                        let (path, as_sticker) = state.pending_attachments[0].clone();
                        let vo_eligible = is_view_once_eligible_file(&path);
                        if !vo_eligible {
                            state.pending_attachment_view_once = false;
                        }
                        let view_once_on =
                            state.pending_attachment_view_once && vo_eligible && !as_sticker;
                        let ext = path
                            .extension()
                            .and_then(|e| e.to_str())
                            .unwrap_or("")
                            .to_ascii_lowercase();
                        let is_img = matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif");

                        let remove_w = 60.0_f32;
                        let vo_w = if vo_eligible { 88.0 } else { 0.0 };
                        let stk_w = if is_img { 96.0 } else { 0.0 };
                        let btn_count = 1 + usize::from(vo_eligible) + usize::from(is_img);
                        let buttons_w =
                            remove_w + vo_w + stk_w + 6.0 * (btn_count.saturating_sub(1) as f32);
                        let banner_w = ui.available_width().max(120.0);

                        let paint_file_summary =
                            |ui: &mut egui::Ui,
                             state: &mut ChatViewState,
                             summary_w: f32,
                             view_once_on: bool| {
                                ui.allocate_ui_with_layout(
                                    Vec2::new(summary_w, 44.0),
                                    Layout::left_to_right(Align::Center),
                                    |ui| {
                                        ui.spacing_mut().item_spacing.x = 8.0;
                                        if let Some(tex) = load_image_texture(
                                            ctx,
                                            &path,
                                            &mut state.image_textures,
                                            &mut state.failed_images,
                                            Some((&mut state.decoding_images, &state.decoded_tx)),
                                        ) {
                                            let sz = tex.resolution_vec2();
                                            let scale = (44.0 / sz.x.max(1.0))
                                                .min(44.0 / sz.y.max(1.0))
                                                .min(1.0);
                                            ui.add(
                                                egui::Image::new((tex.id(), sz * scale))
                                                    .corner_radius(CornerRadius::same(6)),
                                            );
                                        }
                                        let fname = path
                                            .file_name()
                                            .and_then(|n| n.to_str())
                                            .unwrap_or("Attachment");
                                        let tag = if as_sticker {
                                            "Sticker"
                                        } else if view_once_on {
                                            "View once"
                                        } else {
                                            "Attached"
                                        };
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(format!("{tag}: {fname}"))
                                                    .size(12.5)
                                                    .color(pal.text_primary),
                                            )
                                            .truncate(),
                                        );
                                    },
                                );
                            };

                        let paint_vo_pill = |ui: &mut egui::Ui, state: &mut ChatViewState| {
                            let vo_fill = if view_once_on {
                                pal.accent
                            } else {
                                pal.bg_elevated
                            };
                            let vo_fg = if view_once_on {
                                Color32::WHITE
                            } else {
                                pal.text_primary
                            };
                            let vo_stroke = if view_once_on {
                                Stroke::NONE
                            } else {
                                Stroke::new(1.0, pal.border_interactive)
                            };
                            let (vo_r, vo_resp) =
                                ui.allocate_exact_size(Vec2::new(88.0, 22.0), Sense::click());
                            let vo_resp = vo_resp
                                .on_hover_cursor(CursorIcon::PointingHand)
                                .on_hover_text("Recipient can view this media only once");
                            let vo_hov = ctx.animate_bool_responsive(
                                vo_resp.id.with("vo_pill_hov"),
                                vo_resp.hovered(),
                            );
                            let vo_draw_fill = if view_once_on {
                                lerp_color(vo_fill, Color32::WHITE, vo_hov * 0.14)
                            } else {
                                lerp_color(vo_fill, pal.bg_hover, vo_hov)
                            };
                            ui.painter().rect_filled(vo_r, CornerRadius::same(8), vo_draw_fill);
                            if vo_stroke != Stroke::NONE {
                                ui.painter().rect_stroke(
                                    vo_r,
                                    CornerRadius::same(8),
                                    vo_stroke,
                                    egui::StrokeKind::Inside,
                                );
                            }
                            paint_view_once_icon(
                                ui.painter(),
                                pos2(vo_r.left() + 13.0, vo_r.center().y),
                                13.0,
                                vo_fg,
                                false,
                            );
                            paint_ink_centered_text(
                                ui.painter(),
                                pos2(vo_r.left() + 52.0, vo_r.center().y),
                                "View once",
                                FontId::proportional(11.5),
                                vo_fg,
                            );
                            if vo_resp.clicked() {
                                state.pending_attachment_view_once = !view_once_on;
                                if state.pending_attachment_view_once
                                    && let Some((_, flag)) = state.pending_attachments.get_mut(0)
                                {
                                    *flag = false;
                                }
                            }
                        };

                        let paint_sticker_pill = |ui: &mut egui::Ui, state: &mut ChatViewState| {
                            let toggle_lbl = if as_sticker {
                                "Send as Image"
                            } else {
                                "Send as Sticker"
                            };
                            if small_pill_button(
                                ui,
                                toggle_lbl,
                                pal.bg_elevated,
                                pal.text_primary,
                                Stroke::new(1.0, pal.border_interactive),
                                8,
                                Vec2::new(96.0, 22.0),
                            )
                            .clicked()
                                && let Some((_, flag)) = state.pending_attachments.get_mut(0)
                            {
                                *flag = !*flag;
                                if *flag {
                                    state.pending_attachment_view_once = false;
                                }
                            }
                        };

                        if banner_w >= 48.0 + 110.0 + buttons_w + 12.0 {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            let summary_w = (banner_w - buttons_w - 8.0).max(80.0);
                            paint_file_summary(ui, state, summary_w, view_once_on);
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                if small_pill_button(
                                    ui,
                                    "Remove",
                                    pal.bg_elevated,
                                    pal.text_primary,
                                    Stroke::new(1.0, pal.border_interactive),
                                    8,
                                    Vec2::new(60.0, 22.0),
                                )
                                .clicked()
                                {
                                    state.pending_attachments.clear();
                                    state.pending_attachment_view_once = false;
                                }
                                if vo_eligible {
                                    paint_vo_pill(ui, state);
                                }
                                if is_img {
                                    paint_sticker_pill(ui, state);
                                }
                            });
                        } else {
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 5.0;
                                ui.set_width(banner_w);
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    let summary_w = (banner_w - remove_w - 8.0).max(60.0);
                                    paint_file_summary(ui, state, summary_w, view_once_on);
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if small_pill_button(
                                            ui,
                                            "Remove",
                                            pal.bg_elevated,
                                            pal.text_primary,
                                            Stroke::new(1.0, pal.border_interactive),
                                            8,
                                            Vec2::new(60.0, 22.0),
                                        )
                                        .clicked()
                                        {
                                            state.pending_attachments.clear();
                                            state.pending_attachment_view_once = false;
                                        }
                                    });
                                });
                                if vo_eligible || is_img {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        if vo_eligible {
                                            paint_vo_pill(ui, state);
                                        }
                                        if is_img {
                                            paint_sticker_pill(ui, state);
                                        }
                                    });
                                }
                            });
                        }
                    } else {
                        state.pending_attachment_view_once = false;
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let max_thumbs = if ui.available_width() < 440.0 { 2 } else { 4 };
                        for (path, _) in state.pending_attachments.iter().take(max_thumbs) {
                            let (thumb_r, _) =
                                ui.allocate_exact_size(Vec2::splat(38.0), Sense::hover());
                            if let Some(tex) = load_image_texture(
                                ctx,
                                path,
                                &mut state.image_textures,
                                &mut state.failed_images,
                                Some((&mut state.decoding_images, &state.decoded_tx)),
                            ) {
                                let uv = compute_cover_uv(tex.resolution_vec2(), thumb_r.size());
                                egui::Image::new((tex.id(), thumb_r.size()))
                                    .uv(uv)
                                    .corner_radius(CornerRadius::same(6))
                                    .paint_at(ui, thumb_r);
                            } else {
                                ui.painter().rect_filled(
                                    thumb_r,
                                    CornerRadius::same(6),
                                    pal.bg_elevated,
                                );
                                paint_photo_icon(
                                    ui.painter(),
                                    thumb_r.center(),
                                    18.0,
                                    pal.text_muted,
                                );
                            }
                            ui.painter().rect_stroke(
                                thumb_r,
                                CornerRadius::same(6),
                                Stroke::new(1.0, pal.divider),
                                egui::StrokeKind::Inside,
                            );
                        }
                        if count > max_thumbs {
                            let (more_r, _) =
                                ui.allocate_exact_size(Vec2::new(34.0, 38.0), Sense::hover());
                            ui.painter().rect_filled(
                                more_r,
                                CornerRadius::same(6),
                                pal.bg_elevated,
                            );
                            paint_ink_centered_text(
                                ui.painter(),
                                more_r.center(),
                                &format!("+{}", count - max_thumbs),
                                FontId::proportional(12.0),
                                pal.text_primary,
                            );
                        }
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 1.0;
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!("{count} files ready to send"))
                                        .strong()
                                        .size(12.5)
                                        .color(pal.text_primary),
                                )
                                .truncate(),
                            );
                            ui.add(
                                egui::Label::new(
                                    RichText::new("Caption applies to the album")
                                        .size(11.0)
                                        .color(pal.text_muted),
                                )
                                .truncate(),
                            );
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if small_pill_button(
                                ui,
                                "Clear All",
                                pal.bg_elevated,
                                pal.text_primary,
                                Stroke::new(1.0, pal.border_interactive),
                                8,
                                Vec2::new(66.0, 22.0),
                            )
                            .clicked()
                            {
                                state.pending_attachments.clear();
                            }
                        });
                    }
                });
            });
        ui.add_space(5.0);
    }

    let avail_w = ui.available_width().max(180.0);
    let capsule_w = (avail_w - 128.0).max(120.0);
    let inner_w = (capsule_w - 20.0).max(80.0);
    let edit_w = (inner_w - 32.0).max(48.0);

    let focused = ui.memory(|m| m.has_focus(edit_id));
    if focused
        && state.draft.is_empty()
        && state.editing_msg.is_none()
        && state.pending_attachments.is_empty()
        && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp))
        && let Some(last_mine) = cache.messages.get(chat_jid).and_then(|list| {
            list.iter()
                .rev()
                .find(|m| m.from_me && !m.deleted && !m.text.trim().is_empty())
        })
    {
        state.editing_msg = Some((last_mine.id.clone(), last_mine.text.clone()));
        state.draft = last_mine.text.clone();
        state.replying_to = None;
        state.composer_focus_requested = true;
    }
    let mut mention_popup_data: Option<(usize, Vec<MentionSuggestion>)> = None;
    if !modal_open
        && chat_jid.ends_with("@g.us")
        && state.voice_recorder.is_none()
        && !state.show_attach_menu
        && !state.show_sticker_picker
        && let Some((at_idx, q_slice)) = trailing_mention_query(&state.draft)
    {
        let q = q_slice.to_string();
        if state
            .mention_last_query
            .as_ref()
            .is_none_or(|(prev_at, prev_q)| *prev_at != at_idx || prev_q != &q)
        {
            state.mention_selected_idx = 0;
            state.mention_dismissed_at = None;
            state.mention_last_query = Some((at_idx, q.clone()));
        }
        if state.mention_dismissed_at != Some(at_idx) {
            if cache
                .chats
                .get(chat_jid)
                .is_none_or(|c| c.participants.is_empty())
                && !state.group_members_fetched.contains(chat_jid)
                && state.group_members_loading.insert(chat_jid.to_string())
            {
                let _ = cmd_tx.send(UiCommand::FetchChatProfile {
                    chat_jid: chat_jid.to_string(),
                    is_group: true,
                });
            }
            let mention_options = build_group_mention_suggestions(cache, chat_jid, &q);
            if !mention_options.is_empty() {
                if state.mention_selected_idx >= mention_options.len() {
                    state.mention_selected_idx = mention_options.len() - 1;
                }
                let mut accepted_by_key = false;
                if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
                    state.mention_dismissed_at = Some(at_idx);
                    state.composer_focus_requested = true;
                } else if focused {
                    let mut arrow_delta: isize = 0;
                    ui.input_mut(|i| {
                        i.events.retain(|ev| {
                            if let egui::Event::Key {
                                key,
                                pressed: true,
                                modifiers,
                                ..
                            } = ev
                                && !modifiers.shift
                                && !modifiers.ctrl
                                && !modifiers.alt
                                && !modifiers.command
                            {
                                match key {
                                    egui::Key::ArrowDown => {
                                        arrow_delta += 1;
                                        return false;
                                    }
                                    egui::Key::ArrowUp => {
                                        arrow_delta -= 1;
                                        return false;
                                    }
                                    _ => {}
                                }
                            }
                            true
                        });
                    });
                    if arrow_delta != 0 {
                        let n = mention_options.len() as isize;
                        let next = (state.mention_selected_idx as isize + arrow_delta).rem_euclid(n);
                        state.mention_selected_idx = next as usize;
                        state.mention_scroll_to_selected = true;
                    }
                    let tab_pressed =
                        ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Tab));
                    let mut plain_enter_pressed = false;
                    if !tab_pressed {
                        ui.input_mut(|i| {
                            i.events.retain(|ev| {
                                if !plain_enter_pressed
                                    && let egui::Event::Key {
                                        key: egui::Key::Enter,
                                        pressed: true,
                                        modifiers,
                                        ..
                                    } = ev
                                    && !modifiers.shift
                                    && !modifiers.ctrl
                                    && !modifiers.alt
                                    && !modifiers.command
                                {
                                    plain_enter_pressed = true;
                                    false
                                } else {
                                    true
                                }
                            });
                        });
                    }
                    if (tab_pressed || plain_enter_pressed)
                        && let Some(selected) = mention_options.get(state.mention_selected_idx)
                    {
                        apply_mention_selection(
                            &mut state.draft,
                            &mut state.pending_mentions,
                            at_idx,
                            selected,
                        );
                        state.mention_selected_idx = 0;
                        state.mention_last_query = None;
                        state.mention_dismissed_at = None;
                        state.mention_scroll_to_selected = false;
                        state.composer_focus_requested = true;
                        if let Some(mut ts) = egui::TextEdit::load_state(ctx, edit_id) {
                            let end = egui::text::CCursor::new(state.draft.chars().count());
                            ts.cursor
                                .set_char_range(Some(egui::text::CCursorRange::one(end)));
                            ts.store(ctx, edit_id);
                        }
                        accepted_by_key = true;
                    }
                }
                if !accepted_by_key && state.mention_dismissed_at != Some(at_idx) {
                    mention_popup_data = Some((at_idx, mention_options));
                }
            }
        }
    } else {
        state.mention_selected_idx = 0;
        state.mention_last_query = None;
        state.mention_dismissed_at = None;
        state.mention_scroll_to_selected = false;
    }

    let mut enter_send = false;
    let can_enter_send = focused
        || (!state.pending_attachments.is_empty()
            && !modal_open
            && !ctx.egui_wants_keyboard_input());
    if can_enter_send && state.voice_recorder.is_none() {
        ui.input_mut(|i| {
            i.events.retain(|ev| {
                if let egui::Event::Key {
                    key: egui::Key::Enter,
                    pressed: true,
                    modifiers,
                    ..
                } = ev
                    && !modifiers.shift
                    && !modifiers.ctrl
                    && !modifiers.alt
                    && !modifiers.command
                {
                    enter_send = true;
                    false
                } else {
                    true
                }
            });
        });
    }
    if enter_send {
        if !state.draft.trim().is_empty() || !state.pending_attachments.is_empty() {
            action = dispatch_composer_submit(chat_jid, state);
            state.composer_focus_requested = true;
        } else if !state.draft.is_empty() {
            state.draft.clear();
        }
    }

    let pending_shift_enters = if focused && state.voice_recorder.is_none() {
        ui.input(|i| {
            i.events
                .iter()
                .filter(|ev| {
                    matches!(
                        ev,
                        egui::Event::Key {
                            key: egui::Key::Enter,
                            pressed: true,
                            modifiers,
                            ..
                        } if modifiers.shift
                            && !modifiers.ctrl
                            && !modifiers.alt
                            && !modifiers.command
                    )
                })
                .count()
        })
    } else {
        0
    };

    let (capsule_inner_h, capsule_h) = if state.voice_recorder.is_some() {
        (28.0, 36.0)
    } else {
        measure_composer_capsule_heights(ui, pal, &state.draft, edit_w, pending_shift_enters)
    };

    let mut plus_rect = Rect::NOTHING;
    let mut plus_clicked = false;
    let mut capsule_rect = Rect::NOTHING;
    let mut stk_rect = Rect::NOTHING;
    let mut stk_clicked = false;

    ui.allocate_ui_with_layout(
        Vec2::new(avail_w, capsule_h),
        Layout::left_to_right(Align::BOTTOM),
        |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;

            if state.voice_recorder.is_some() {
                let (elapsed, live_lvl, bars, is_paused) = state
                    .voice_recorder
                    .as_ref()
                    .map(|r| (r.elapsed_secs(), r.live_level(), r.recent_bars(), r.is_paused()))
                    .unwrap_or((0.0, 0.0, Vec::new(), false));
                if !is_paused {
                    ctx.request_repaint_after(std::time::Duration::from_millis(33));
                }
                let cancel_rec = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
                let finish_rec = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
                if cancel_rec {
                    if let Some(rec) = state.voice_recorder.take() {
                        rec.cancel();
                    }
                    state.voice_note_view_once = false;
                    return;
                }
                if finish_rec {
                    let vn_vo = std::mem::take(&mut state.voice_note_view_once);
                    if let Some(rec) = state.voice_recorder.take() {
                        match rec.finish_ogg_opus() {
                            Ok((ogg_bytes, duration_secs, waveform)) => {
                                action = ChatAction::SendVoiceNote {
                                    chat_jid: chat_jid.to_string(),
                                    ogg_bytes,
                                    duration_secs,
                                    waveform,
                                    reply_to: state.replying_to.take(),
                                    view_once: vn_vo,
                                };
                            }
                            Err(err) => {
                                action = ChatAction::VoiceRecordError(err);
                            }
                        }
                    }
                    return;
                }
                let mut clicked_cancel = false;
                let mut clicked_toggle_pause = false;
                let mut clicked_toggle_vo = false;
                let mut clicked_send = false;

                // Circular Discard ('X') button aligned in the left '+' button slot
                let (cancel_rect, cancel_resp) =
                    ui.allocate_exact_size(Vec2::splat(36.0), Sense::click());
                let cancel_resp = cancel_resp
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text("Discard recording (Esc)");
                let cancel_hov = ctx.animate_bool_responsive(
                    cancel_resp.id.with("vn_rec_cancel_hov"),
                    cancel_resp.hovered(),
                );
                ui.painter().circle_filled(
                    cancel_rect.center(),
                    18.0,
                    lerp_color(pal.bg_elevated, pal.bg_hover, cancel_hov),
                );
                paint_close_icon(ui.painter(), cancel_rect.center(), 13.0, pal.text_primary);
                if cancel_resp.clicked() {
                    clicked_cancel = true;
                }

                // Sleek iMessage-style voice recording capsule
                let rec_capsule_w = (avail_w - 36.0 - 8.0).max(160.0);
                let rec_fill = pal.bubble_outgoing;
                let rec_inner_w = (rec_capsule_w - 12.0).max(120.0);
                egui::Frame::new()
                    .fill(rec_fill)
                    .stroke(Stroke::NONE)
                    .corner_radius(CornerRadius::same(18))
                    .inner_margin(egui::Margin::symmetric(6, 4))
                    .show(ui, |ui| {
                        ui.allocate_ui_with_layout(
                            Vec2::new(rec_inner_w, 28.0),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;

                                // 1. Pause / Resume circular button on left inside capsule
                                let (ctrl_r, ctrl_resp) =
                                    ui.allocate_exact_size(Vec2::splat(26.0), Sense::click());
                                let ctrl_resp = ctrl_resp
                                    .on_hover_cursor(CursorIcon::PointingHand)
                                    .on_hover_text(if is_paused {
                                        "Resume recording"
                                    } else {
                                        "Pause recording"
                                    });
                                let ctrl_hov = ctx.animate_bool_responsive(
                                    ctrl_resp.id.with("vn_rec_ctrl_hov"),
                                    ctrl_resp.hovered(),
                                );
                                ui.painter().circle_filled(
                                    ctrl_r.center(),
                                    13.0,
                                    Color32::from_rgba_unmultiplied(
                                        255,
                                        255,
                                        255,
                                        (40.0 + 24.0 * ctrl_hov) as u8,
                                    ),
                                );
                                if is_paused {
                                    paint_mic_icon(
                                        ui.painter(),
                                        ctrl_r.center(),
                                        13.0,
                                        Color32::WHITE,
                                        false,
                                    );
                                } else {
                                    let t_now = ctx.input(|i| i.time) as f32;
                                    let pulse = ((t_now * 3.8).sin() * 0.5 + 0.5).max(0.35);
                                    let rec_red = Color32::from_rgb(0xFF, 0x3B, 0x30);
                                    ui.painter().circle_filled(
                                        ctrl_r.center(),
                                        (6.8 + live_lvl * 3.0) * pulse,
                                        rec_red.gamma_multiply(0.32),
                                    );
                                    ui.painter().circle_filled(ctrl_r.center(), 4.5, rec_red);
                                }
                                if ctrl_resp.clicked() {
                                    clicked_toggle_pause = true;
                                }

                                // 2. Full-width right-aligned live iMessage scrolling waveform
                                let time_w = 38.0_f32;
                                let vo_w = 26.0_f32;
                                let send_w = 26.0_f32;
                                let wave_w =
                                    (rec_inner_w - 26.0 - time_w - vo_w - send_w - 32.0).max(48.0);
                                let (wave_r, _) = ui.allocate_exact_size(
                                    Vec2::new(wave_w, 24.0),
                                    Sense::hover(),
                                );
                                let step = 4.6_f32;
                                let bar_w = 2.4_f32;
                                let bar_count = ((wave_w + 2.2) / step)
                                    .floor()
                                    .clamp(10.0, 180.0) as usize;
                                let total_bars_w = (bar_count as f32 - 1.0) * step + bar_w;
                                let start_x =
                                    wave_r.left() + ((wave_w - total_bars_w) * 0.5).max(0.0);
                                let filled_count = bars.len().min(bar_count);
                                let filled_start_slot = bar_count.saturating_sub(filled_count);
                                let rest_col = Color32::from_rgba_unmultiplied(255, 255, 255, 76);

                                for slot in 0..bar_count {
                                    let x = start_x + slot as f32 * step;
                                    let (h, col) = if slot < filled_start_slot {
                                        (3.5, rest_col)
                                    } else {
                                        let sample_idx =
                                            bars.len() - filled_count + (slot - filled_start_slot);
                                        let amp = bars.get(sample_idx).copied().unwrap_or(0.05);
                                        (
                                            (3.5 + amp * 18.5).clamp(3.5, 22.0),
                                            if is_paused {
                                                Color32::from_rgba_unmultiplied(255, 255, 255, 190)
                                            } else {
                                                Color32::WHITE
                                            },
                                        )
                                    };
                                    let br = Rect::from_center_size(
                                        pos2(x + bar_w * 0.5, wave_r.center().y),
                                        Vec2::new(bar_w, h),
                                    );
                                    ui.painter().rect_filled(br, CornerRadius::same(2), col);
                                }

                                // 3. Vertically centered proportional timer (no Roboto) + circular Send arrow
                                let rec_lbl = format_media_duration(elapsed.floor().max(0.0) as u32);
                                let (rec_time_r, _) = ui.allocate_exact_size(
                                    Vec2::new(time_w, 24.0),
                                    Sense::empty(),
                                );
                                paint_ink_centered_text(
                                    ui.painter(),
                                    rec_time_r.center(),
                                    &rec_lbl,
                                    FontId::proportional(12.5),
                                    Color32::WHITE,
                                );

                                let vo_active = state.voice_note_view_once;
                                let (vo_r, vo_resp) =
                                    ui.allocate_exact_size(Vec2::splat(vo_w), Sense::click());
                                let vo_resp = vo_resp
                                    .on_hover_cursor(CursorIcon::PointingHand)
                                    .on_hover_text(if vo_active {
                                        "View once enabled (click to disable)"
                                    } else {
                                        "Send voice note as view once"
                                    });
                                let vo_hov = ctx.animate_bool_responsive(
                                    vo_resp.id.with("vn_rec_vo_hov"),
                                    vo_resp.hovered(),
                                );
                                if vo_active {
                                    ui.painter().circle_filled(
                                        vo_r.center(),
                                        13.0,
                                        Color32::WHITE,
                                    );
                                    paint_view_once_icon(
                                        ui.painter(),
                                        vo_r.center(),
                                        14.5,
                                        rec_fill,
                                        false,
                                    );
                                } else {
                                    ui.painter().circle_filled(
                                        vo_r.center(),
                                        13.0,
                                        Color32::from_rgba_unmultiplied(
                                            255,
                                            255,
                                            255,
                                            (36.0 + 24.0 * vo_hov) as u8,
                                        ),
                                    );
                                    paint_view_once_icon(
                                        ui.painter(),
                                        vo_r.center(),
                                        14.5,
                                        Color32::WHITE,
                                        false,
                                    );
                                }
                                if vo_resp.clicked() {
                                    clicked_toggle_vo = true;
                                }

                                let (send_r, send_resp) =
                                    ui.allocate_exact_size(Vec2::splat(send_w), Sense::click());
                                let send_resp = send_resp
                                    .on_hover_cursor(CursorIcon::PointingHand)
                                    .on_hover_text("Send voice note (Enter)");
                                let send_hov = ctx.animate_bool_responsive(
                                    send_resp.id.with("vn_rec_send_hov"),
                                    send_resp.hovered(),
                                );
                                ui.painter().circle_filled(
                                    send_r.center(),
                                    13.0,
                                    lerp_color(
                                        Color32::WHITE,
                                        Color32::from_rgb(0xE8, 0xE8, 0xEC),
                                        send_hov * 0.45,
                                    ),
                                );
                                paint_send_arrow_icon(
                                    ui.painter(),
                                    send_r.center(),
                                    13.5,
                                    rec_fill,
                                );
                                if send_resp.clicked() {
                                    clicked_send = true;
                                }
                            },
                        );
                    });
                if clicked_toggle_vo {
                    state.voice_note_view_once = !state.voice_note_view_once;
                }
                if clicked_cancel {
                    if let Some(rec) = state.voice_recorder.take() {
                        rec.cancel();
                    }
                    state.voice_note_view_once = false;
                } else if clicked_toggle_pause {
                    if let Some(rec) = state.voice_recorder.as_mut() {
                        rec.toggle_pause();
                    }
                } else if clicked_send
                    && let Some(rec) = state.voice_recorder.take()
                {
                    let vn_vo = std::mem::take(&mut state.voice_note_view_once);
                    match rec.finish_ogg_opus() {
                        Ok((ogg_bytes, duration_secs, waveform)) => {
                            action = ChatAction::SendVoiceNote {
                                chat_jid: chat_jid.to_string(),
                                ogg_bytes,
                                duration_secs,
                                waveform,
                                reply_to: state.replying_to.take(),
                                view_once: vn_vo,
                            };
                        }
                        Err(err) => {
                            action = ChatAction::VoiceRecordError(err);
                        }
                    }
                }
                return;
            }

            // Clean borderless '+' attachment button on far left
            let (p_rect, p_resp) = ui.allocate_exact_size(Vec2::new(34.0, 36.0), Sense::click());
            plus_rect = p_rect;
            let p_resp = p_resp
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text("Attach photo, document, or poll");
            let plus_hov = ctx.animate_bool_responsive(p_resp.id.with("hov"), p_resp.hovered());
            if state.show_attach_menu {
                ui.painter().circle_filled(plus_rect.center(), 17.0, pal.accent);
            } else if plus_hov > 0.01 {
                ui.painter().circle_filled(
                    plus_rect.center(),
                    17.0,
                    lerp_color(Color32::TRANSPARENT, pal.bg_hover, plus_hov),
                );
            }
            paint_plus_icon(
                ui.painter(),
                plus_rect.center(),
                17.5,
                if state.show_attach_menu {
                    Color32::WHITE
                } else {
                    pal.text_primary
                },
            );
            if p_resp.clicked() {
                plus_clicked = true;
                state.show_attach_menu = !state.show_attach_menu;
                state.show_sticker_picker = false;
                state.camera_modal = None;
            }

            let can_send = !state.draft.trim().is_empty() || !state.pending_attachments.is_empty();
            let capsule_stroke = if focused {
                Stroke::new(1.0, pal.accent)
            } else {
                Stroke::new(1.0, pal.border_interactive)
            };

            let cap_resp = egui::Frame::new()
                .fill(pal.bg_composer)
                .stroke(capsule_stroke)
                .corner_radius(CornerRadius::same(18))
                .inner_margin(egui::Margin {
                    left: 14,
                    right: 6,
                    top: 3,
                    bottom: 3,
                })
                .show(ui, |ui| {
                    ui.allocate_ui_with_layout(
                        Vec2::new(inner_w, capsule_inner_h),
                        Layout::left_to_right(Align::BOTTOM),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            let is_multiline = capsule_inner_h > 28.5;
                            ui.allocate_ui_with_layout(
                                Vec2::new(edit_w, capsule_inner_h),
                                Layout::top_down(Align::LEFT),
                                |ui| {
                                    ui.spacing_mut().scroll.floating = true;
                                    egui::ScrollArea::vertical()
                                        .id_salt(("wa_composer_scroll", chat_jid))
                                        .min_scrolled_height(capsule_inner_h)
                                        .max_height(capsule_inner_h)
                                        .auto_shrink([false, false])
                                        .scroll_bar_visibility(
                                            egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded,
                                        )
                                        .show(ui, |ui| {
                                            let resp = ui.add(
                                                egui::TextEdit::multiline(&mut state.draft)
                                                    .id(edit_id)
                                                    .frame(egui::Frame::NONE)
                                                    .margin(egui::Margin::ZERO)
                                                    .return_key(egui::KeyboardShortcut::new(
                                                        egui::Modifiers::SHIFT,
                                                        egui::Key::Enter,
                                                    ))
                                                    .align(if is_multiline {
                                                        egui::Align2::LEFT_TOP
                                                    } else {
                                                        egui::Align2::LEFT_CENTER
                                                    })
                                                    .font(FontId::proportional(13.5))
                                                    .desired_width(edit_w)
                                                    .desired_rows(1)
                                                    .min_size(Vec2::new(edit_w, capsule_inner_h))
                                                    .hint_text(
                                                        RichText::new("Message")
                                                            .size(13.5)
                                                            .color(pal.text_muted),
                                                    ),
                                            );
                                            if state.composer_focus_requested {
                                                state.composer_focus_requested = false;
                                                resp.request_focus();
                                            }
                                        });
                                },
                            );

                            // Sticker & Emoji picker toggle inside right edge of pill capsule
                            let (s_rect, s_resp) =
                                ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
                            stk_rect = s_rect;
                            let s_resp = s_resp
                                .on_hover_cursor(CursorIcon::PointingHand)
                                .on_hover_text("Emoji & Stickers");
                            let stk_hov =
                                ctx.animate_bool_responsive(s_resp.id.with("hov"), s_resp.hovered());
                            if state.show_sticker_picker {
                                ui.painter()
                                    .circle_filled(stk_rect.center(), 14.0, pal.accent_soft);
                            } else if stk_hov > 0.01 {
                                ui.painter().circle_filled(
                                    stk_rect.center(),
                                    14.0,
                                    lerp_color(Color32::TRANSPARENT, pal.bg_hover, stk_hov),
                                );
                            }
                            paint_sticker_icon(
                                ui.painter(),
                                stk_rect.center(),
                                17.5,
                                if state.show_sticker_picker {
                                    pal.accent_text
                                } else {
                                    pal.text_primary
                                },
                            );
                            if s_resp.clicked() {
                                stk_clicked = true;
                                state.show_sticker_picker = !state.show_sticker_picker;
                                state.show_attach_menu = false;
                                state.camera_modal = None;
                            }
                        },
                    );
                });
            capsule_rect = cap_resp.response.rect;

            // Camera capture button outside capsule (right of input, before circular mic/send)
            let (cam_rect, cam_resp) = ui.allocate_exact_size(Vec2::new(34.0, 36.0), Sense::click());
            let cam_resp = cam_resp
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text("Take photo with camera");
            let cam_hov = ctx.animate_bool_responsive(cam_resp.id.with("cam_hov"), cam_resp.hovered());
            let cam_open = state.camera_modal.is_some();
            if cam_open {
                ui.painter().circle_filled(cam_rect.center(), 17.0, pal.accent);
            } else if cam_hov > 0.01 {
                ui.painter().circle_filled(
                    cam_rect.center(),
                    17.0,
                    lerp_color(Color32::TRANSPARENT, pal.bg_hover, cam_hov),
                );
            }
            paint_camera_icon(
                ui.painter(),
                cam_rect.center(),
                21.0,
                if cam_open {
                    Color32::WHITE
                } else {
                    pal.text_primary
                },
            );
            if cam_resp.clicked() {
                state.show_attach_menu = false;
                state.show_sticker_picker = false;
                if state.camera_modal.is_some() {
                    state.camera_modal = None;
                } else {
                    state.camera_modal = Some(CameraModalState::open(ctx));
                }
            }

            // Far-right 36px circular accent button: Send arrow when text/attachments present, Mic when empty
            let (act_rect, act_resp) = ui.allocate_exact_size(Vec2::splat(36.0), Sense::click());
            let act_hov = ctx.animate_bool_responsive(
                act_resp.id.with("act_hov"),
                act_resp.hovered(),
            );
            let act_fill = lerp_color(pal.accent, Color32::WHITE, act_hov * 0.14);
            ui.painter()
                .circle_filled(act_rect.center(), 18.0, act_fill);
            if can_send {
                let send_resp = act_resp
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text("Send (Enter)");
                paint_wa_send_icon(
                    ui.painter(),
                    act_rect.center(),
                    16.5,
                    Color32::WHITE,
                );
                if send_resp.clicked() {
                    action = dispatch_composer_submit(chat_jid, state);
                    state.composer_focus_requested = true;
                }
            } else {
                let mic_resp = act_resp
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text("Record voice note");
                paint_mic_icon(
                    ui.painter(),
                    act_rect.center(),
                    17.5,
                    Color32::WHITE,
                    false,
                );
                if mic_resp.clicked() {
                    state.show_attach_menu = false;
                    state.show_sticker_picker = false;
                    state.camera_modal = None;
                    state.voice_note_view_once = false;
                    match VoiceNoteRecorder::start() {
                        Ok(rec) => {
                            state.voice_recorder = Some(rec);
                        }
                        Err(err) => {
                            action = ChatAction::VoiceRecordError(err);
                        }
                    }
                }
            }
        },
    );

    // Floating Attach Popover above '+' (smooth 60fps slide + fade, never alters bottom panel height)
    let attach_t = ctx.animate_bool_with_time_and_easing(
        ctx.viewport_id().0.with("wa_attach_popover_anim"),
        state.show_attach_menu,
        0.16,
        egui::emath::easing::cubic_out,
    );
    if attach_t > 0.01 && plus_rect != Rect::NOTHING {
        let pop_w = (ctx.content_rect().width() - 24.0).clamp(180.0, 220.0);
        let slide_y = 10.0 * (1.0 - attach_t);
        let shadow = egui::epaint::Shadow {
            offset: [0, 4],
            blur: 14,
            spread: 0,
            color: Color32::from_rgba_unmultiplied(0, 0, 0, (32.0 * attach_t) as u8),
        };
        let area_resp = egui::Area::new(ui.make_persistent_id("wa_attach_popover"))
            .order(egui::Order::Foreground)
            .interactable(state.show_attach_menu)
            .pivot(egui::Align2::LEFT_BOTTOM)
            .fixed_pos(pos2(plus_rect.left(), plus_rect.top() - 8.0 + slide_y))
            .show(ctx, |ui| {
                ui.multiply_opacity(attach_t);
                egui::Frame::new()
                    .fill(pal.bg_surface)
                    .stroke(Stroke::new(1.0, pal.border_interactive))
                    .corner_radius(CornerRadius::same(12))
                    .shadow(shadow)
                    .inner_margin(egui::Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_width(pop_w);
                        ui.spacing_mut().item_spacing.y = 4.0;
                        if wide_pill_button(
                            ui,
                            "Photo / Document...",
                            pal.bg_elevated,
                            pal.text_primary,
                            Stroke::new(1.0, pal.border_interactive),
                            8,
                            Vec2::new(pop_w, 30.0),
                            true,
                        )
                        .clicked()
                        {
                            state.show_attach_menu = false;
                            if let Some(paths) = rfd::FileDialog::new().pick_files() {
                                let added = !paths.is_empty();
                                for p in paths {
                                    state.pending_attachments.push((p, false));
                                }
                                if added {
                                    state.composer_focus_requested = true;
                                }
                            }
                        }
                        if wide_pill_button(
                            ui,
                            "Send Image as Sticker...",
                            pal.bg_elevated,
                            pal.text_primary,
                            Stroke::new(1.0, pal.border_interactive),
                            8,
                            Vec2::new(pop_w, 30.0),
                            true,
                        )
                        .clicked()
                        {
                            state.show_attach_menu = false;
                            if let Some(p) = rfd::FileDialog::new()
                                .add_filter("Images", &["png", "jpg", "jpeg", "webp", "gif", "bmp"])
                                .pick_file()
                            {
                                action = ChatAction::SendSticker {
                                    chat_jid: chat_jid.to_string(),
                                    path: p,
                                };
                            }
                        }
                        if wide_pill_button(
                            ui,
                            "Create Poll...",
                            pal.bg_elevated,
                            pal.text_primary,
                            Stroke::new(1.0, pal.border_interactive),
                            8,
                            Vec2::new(pop_w, 30.0),
                            true,
                        )
                        .clicked()
                        {
                            state.show_attach_menu = false;
                            state.poll_modal = Some(PollModalState::default());
                        }
                        if wide_pill_button(
                            ui,
                            "Send Contact...",
                            pal.bg_elevated,
                            pal.text_primary,
                            Stroke::new(1.0, pal.border_interactive),
                            8,
                            Vec2::new(pop_w, 30.0),
                            true,
                        )
                        .clicked()
                        {
                            state.show_attach_menu = false;
                            state.contact_modal = Some(ContactModalState::default());
                        }
                    });
            });
        if state.show_attach_menu
            && !plus_clicked
            && ui.input(|i| i.pointer.any_pressed())
            && let Some(pos) = ui.input(|i| i.pointer.interact_pos())
            && !area_resp.response.rect.contains(pos)
            && !plus_rect.contains(pos)
        {
            state.show_attach_menu = false;
        }
    }

    // Floating Emoji & Sticker Picker Popover above capsule right edge (smooth 60fps slide + fade)
    let sticker_t = ctx.animate_bool_with_time_and_easing(
        ctx.viewport_id().0.with("wa_sticker_popover_anim"),
        state.show_sticker_picker,
        0.16,
        egui::emath::easing::cubic_out,
    );
    if sticker_t > 0.01 && capsule_rect != Rect::NOTHING {
        let screen = ctx.content_rect();
        let picker_w = (screen.width() - 24.0).clamp(292.0, 356.0);
        let picker_h = (capsule_rect.top() - screen.top() - 16.0).clamp(260.0, 348.0);
        let max_right = (screen.right() - 12.0).max(screen.left() + picker_w);
        let right_x = capsule_rect.right().min(max_right).max(screen.left() + picker_w);
        let slide_y = 12.0 * (1.0 - sticker_t);
        let pop_origin = pos2(
            right_x - picker_w,
            (capsule_rect.top() - 8.0 - picker_h + slide_y).max(screen.top() + 8.0),
        );
        let area_resp = egui::Area::new(ui.make_persistent_id("wa_sticker_popover"))
            .order(egui::Order::Foreground)
            .interactable(state.show_sticker_picker)
            .fixed_pos(pop_origin)
            .show(ctx, |ui| {
                ui.multiply_opacity(sticker_t);
                ui.set_min_size(Vec2::new(picker_w, picker_h));
                ui.set_max_size(Vec2::new(picker_w, picker_h));
                render_sticker_picker(ui, ctx, pal, cache, chat_jid, state, cmd_tx, &mut action);
            });
        if state.show_sticker_picker
            && !stk_clicked
            && ui.input(|i| i.pointer.any_pressed())
            && let Some(pos) = ui.input(|i| i.pointer.interact_pos())
            && !area_resp.response.rect.contains(pos)
            && !stk_rect.contains(pos)
        {
            state.show_sticker_picker = false;
        }
    }

    // Group @mention autocomplete popup above composer left edge
    if capsule_rect != Rect::NOTHING
        && let Some((at_idx, mention_options)) = mention_popup_data
    {
        let shadow = egui::epaint::Shadow {
            offset: [0, 4],
            blur: 14,
            spread: 0,
            color: Color32::from_rgba_unmultiplied(0, 0, 0, 32),
        };
        let popup_w = 290.0;
        let row_w = popup_w - 18.0;
        let pointer_moved = ui.input(|i| i.pointer.delta().length_sq() > 0.25);
        let is_loading_members = state.group_members_loading.contains(chat_jid)
            && cache
                .chats
                .get(chat_jid)
                .is_none_or(|c| c.participants.is_empty());
        let area_resp = egui::Area::new(ui.make_persistent_id("wa_mention_autocomplete"))
            .order(egui::Order::Foreground)
            .pivot(egui::Align2::LEFT_BOTTOM)
            .fixed_pos(pos2(capsule_rect.left(), capsule_rect.top() - 8.0))
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(pal.bg_surface)
                    .stroke(Stroke::new(1.0, pal.border_interactive))
                    .corner_radius(CornerRadius::same(12))
                    .shadow(shadow)
                    .inner_margin(egui::Margin::same(6))
                    .show(ui, |ui| {
                        ui.set_width(popup_w);
                        egui::ScrollArea::vertical()
                            .id_salt("wa_mention_scroll")
                            .max_height(240.0)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 3.0;
                                for (idx, item) in mention_options.iter().enumerate() {
                                    let is_selected = idx == state.mention_selected_idx;
                                    let (label, row_h, bg, fg, stroke, hover_tip) = match item {
                                        MentionSuggestion::All { member_count } => {
                                            let lbl = if *member_count > 0 {
                                                format!("@all · Tag all ({member_count} members)")
                                            } else {
                                                "@all · Tag all members".to_string()
                                            };
                                            let (fill, border) = if is_selected {
                                                (pal.accent_soft, Stroke::new(1.5, pal.accent))
                                            } else {
                                                (
                                                    pal.bg_elevated,
                                                    Stroke::new(1.0, pal.border_interactive),
                                                )
                                            };
                                            (
                                                lbl,
                                                28.0,
                                                fill,
                                                pal.accent_text,
                                                border,
                                                Some("Mention everyone in this group (Enter/Tab)"),
                                            )
                                        }
                                        MentionSuggestion::Member { display_name, .. } => {
                                            let (fill, fg_col, border) = if is_selected {
                                                (
                                                    pal.accent_soft,
                                                    pal.accent_text,
                                                    Stroke::new(1.5, pal.accent),
                                                )
                                            } else {
                                                (
                                                    pal.bg_elevated,
                                                    pal.text_primary,
                                                    Stroke::new(1.0, pal.divider),
                                                )
                                            };
                                            (
                                                format!("@{display_name}"),
                                                26.0,
                                                fill,
                                                fg_col,
                                                border,
                                                None,
                                            )
                                        }
                                    };
                                    let mut resp = wide_pill_button(
                                        ui,
                                        &label,
                                        bg,
                                        fg,
                                        stroke,
                                        8,
                                        Vec2::new(row_w, row_h),
                                        true,
                                    );
                                    if let Some(tip) = hover_tip {
                                        resp = resp.on_hover_text(tip);
                                    }
                                    if is_selected && state.mention_scroll_to_selected {
                                        resp.scroll_to_me(Some(egui::Align::Center));
                                        state.mention_scroll_to_selected = false;
                                    }
                                    if pointer_moved && resp.hovered() {
                                        state.mention_selected_idx = idx;
                                    }
                                    if resp.clicked() {
                                        apply_mention_selection(
                                            &mut state.draft,
                                            &mut state.pending_mentions,
                                            at_idx,
                                            item,
                                        );
                                        state.mention_selected_idx = 0;
                                        state.mention_last_query = None;
                                        state.mention_dismissed_at = None;
                                        state.mention_scroll_to_selected = false;
                                        state.composer_focus_requested = true;
                                        if let Some(mut ts) = egui::TextEdit::load_state(ctx, edit_id)
                                        {
                                            let end = egui::text::CCursor::new(
                                                state.draft.chars().count(),
                                            );
                                            ts.cursor.set_char_range(Some(
                                                egui::text::CCursorRange::one(end),
                                            ));
                                            ts.store(ctx, edit_id);
                                        }
                                    }
                                }
                                if is_loading_members {
                                    ui.add_space(2.0);
                                    ui.label(
                                        egui::RichText::new("Loading group members...")
                                            .size(11.0)
                                            .color(pal.text_muted),
                                    );
                                }
                            });
                        ui.add_space(4.0);
                        ui.label(
                            egui::RichText::new("Up/Down navigate · Enter/Tab select · Esc close")
                                .size(10.5)
                                .color(pal.text_muted),
                        );
                    });
            });
        ctx.move_to_top(area_resp.response.layer_id);
    }

    action
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MentionSuggestion {
    All {
        member_count: usize,
    },
    Member {
        display_name: String,
        target_jid: String,
    },
}

pub(crate) fn build_group_mention_suggestions(
    cache: &UiCache,
    chat_jid: &str,
    query: &str,
) -> Vec<MentionSuggestion> {
    let q_lower = query.to_ascii_lowercase();
    let show_all_option = q_lower.is_empty()
        || "all".starts_with(&q_lower)
        || "semua".starts_with(&q_lower)
        || "everyone".starts_with(&q_lower);

    let mut members: Vec<MentionSuggestion> = Vec::new();
    let mut seen_jids = HashSet::new();
    let mut other_member_count = 0usize;

    if let Some(chat) = cache.chats.get(chat_jid) {
        for m in &chat.participants {
            let lookup_jid = m.phone_jid.as_deref().unwrap_or(m.jid.as_str());
            if cache.is_own_chat(lookup_jid) || cache.is_own_chat(&m.jid) {
                continue;
            }
            let canon = cache.canonical_chat_jid(lookup_jid);
            let m_canon = cache.canonical_chat_jid(&m.jid);
            if !seen_jids.insert(canon.clone()) {
                continue;
            }
            seen_jids.insert(m_canon.clone());
            other_member_count += 1;

            let mut dname = cache.display_name(lookup_jid);
            if dname.starts_with("Contact ...") || dname.starts_with('+') {
                let alt = cache.display_name(&m.jid);
                if !alt.starts_with("Contact ...") {
                    dname = alt;
                }
            }
            let target_jid = if canon.split('@').next().is_some_and(|u| {
                !u.is_empty() && u.chars().all(|c| c.is_ascii_digit())
            }) {
                canon
            } else if m_canon.split('@').next().is_some_and(|u| {
                !u.is_empty() && u.chars().all(|c| c.is_ascii_digit())
            }) {
                m_canon
            } else {
                canon
            };
            let phone_digits = target_jid.split('@').next().unwrap_or("").to_ascii_lowercase();
            let raw_digits = m.jid.split('@').next().unwrap_or("").to_ascii_lowercase();
            if q_lower.is_empty()
                || dname.to_ascii_lowercase().contains(&q_lower)
                || phone_digits.contains(&q_lower)
                || raw_digits.contains(&q_lower)
            {
                members.push(MentionSuggestion::Member {
                    display_name: dname,
                    target_jid,
                });
            }
        }
    }

    if other_member_count == 0
        && let Some(msgs) = cache.messages.get(chat_jid)
    {
        for msg in msgs.iter().rev() {
            if msg.from_me || msg.sender_jid.trim().is_empty() {
                continue;
            }
            let canon = cache.canonical_chat_jid(&msg.sender_jid);
            if cache.is_own_chat(&canon) || cache.is_own_chat(&msg.sender_jid) {
                continue;
            }
            if !seen_jids.insert(canon.clone()) {
                continue;
            }
            other_member_count += 1;
            let dname = cache.resolve_sender_name(&msg.sender_jid, &msg.sender_name);
            let digits = canon.split('@').next().unwrap_or("").to_ascii_lowercase();
            if q_lower.is_empty()
                || dname.to_ascii_lowercase().contains(&q_lower)
                || digits.contains(&q_lower)
            {
                members.push(MentionSuggestion::Member {
                    display_name: dname,
                    target_jid: canon,
                });
            }
        }
    }

    members.sort_by(|a, b| {
        let (an, aj) = match a {
            MentionSuggestion::Member {
                display_name,
                target_jid,
            } => (display_name, target_jid),
            MentionSuggestion::All { .. } => unreachable!(),
        };
        let (bn, bj) = match b {
            MentionSuggestion::Member {
                display_name,
                target_jid,
            } => (display_name, target_jid),
            MentionSuggestion::All { .. } => unreachable!(),
        };
        let a_is_fallback = an.starts_with('+') || an.starts_with("Contact ...");
        let b_is_fallback = bn.starts_with('+') || bn.starts_with("Contact ...");
        a_is_fallback
            .cmp(&b_is_fallback)
            .then_with(|| an.to_ascii_lowercase().cmp(&bn.to_ascii_lowercase()))
            .then_with(|| aj.cmp(bj))
    });

    let mut suggestions = Vec::with_capacity(members.len() + usize::from(show_all_option));
    if show_all_option {
        suggestions.push(MentionSuggestion::All {
            member_count: other_member_count,
        });
    }
    suggestions.extend(members);
    suggestions
}

pub(crate) fn apply_mention_selection(
    draft: &mut String,
    pending_mentions: &mut Vec<(String, String)>,
    at_idx: usize,
    item: &MentionSuggestion,
) {
    let (token, target_jid) = match item {
        MentionSuggestion::All { .. } => (
            "@all".to_string(),
            crate::model::MENTION_ALL_SENTINEL.to_string(),
        ),
        MentionSuggestion::Member {
            display_name,
            target_jid,
        } => (format!("@{display_name}"), target_jid.clone()),
    };
    if at_idx <= draft.len() && draft.is_char_boundary(at_idx) {
        draft.replace_range(at_idx.., &format!("{token} "));
    }
    pending_mentions.retain(|(t, _)| t != &token);
    pending_mentions.push((token, target_jid));
}

pub(crate) fn trailing_mention_query(draft: &str) -> Option<(usize, &str)> {
    let at_idx = draft.rfind('@')?;
    if at_idx > 0 {
        let prev = draft[..at_idx].chars().next_back()?;
        if !prev.is_whitespace() {
            return None;
        }
    }
    let q = &draft[at_idx + 1..];
    if q.chars().any(|c| c.is_whitespace()) || q.chars().count() > 32 {
        return None;
    }
    Some((at_idx, q))
}

pub fn is_view_once_eligible_file(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "mp4" | "mov" | "webm" | "mkv" | "m4v"
    )
}

fn dispatch_composer_submit(chat_jid: &str, state: &mut ChatViewState) -> ChatAction {
    if let Some((edit_id, _)) = state.editing_msg.take() {
        let new_text = state.draft.trim().to_string();
        state.draft.clear();
        state.pending_mentions.clear();
        if !new_text.is_empty() {
            return ChatAction::EditMessage {
                chat_jid: chat_jid.to_string(),
                msg_id: edit_id,
                new_text,
            };
        }
        return ChatAction::None;
    }

    if !state.pending_attachments.is_empty() {
        let mut drained = std::mem::take(&mut state.pending_attachments);
        let staged_vo = std::mem::take(&mut state.pending_attachment_view_once);
        let caption = state.draft.trim().to_string();
        state.draft.clear();
        state.pending_mentions.clear();
        if drained.len() == 1 {
            let (path, as_sticker) = drained.remove(0);
            if as_sticker {
                return ChatAction::SendSticker {
                    chat_jid: chat_jid.to_string(),
                    path,
                };
            }
            let view_once = staged_vo && is_view_once_eligible_file(&path);
            return ChatAction::SendFile {
                chat_jid: chat_jid.to_string(),
                path,
                caption,
                view_once,
            };
        }
        return ChatAction::SendFiles {
            chat_jid: chat_jid.to_string(),
            paths: drained.into_iter().map(|(p, _)| p).collect(),
            caption,
        };
    }

    let raw = state.draft.trim().to_string();
    state.draft.clear();
    let mentions = std::mem::take(&mut state.pending_mentions);
    if raw.is_empty() {
        return ChatAction::None;
    }
    let mut wire_text = raw;
    let mut mentioned_jids = Vec::new();
    for (token, jid) in mentions {
        if wire_text.contains(&token) {
            if jid == crate::model::MENTION_ALL_SENTINEL {
                if !mentioned_jids.contains(&jid) {
                    mentioned_jids.push(jid);
                }
            } else {
                let digits = crate::model::jid_display_fallback(&jid);
                if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) {
                    wire_text = wire_text.replace(&token, &format!("@{digits}"));
                }
                if !mentioned_jids.contains(&jid) {
                    mentioned_jids.push(jid);
                }
            }
        }
    }
    if chat_jid.ends_with("@g.us")
        && crate::model::contains_mention_all_token(&wire_text)
        && !mentioned_jids
            .iter()
            .any(|j| j == crate::model::MENTION_ALL_SENTINEL)
    {
        mentioned_jids.push(crate::model::MENTION_ALL_SENTINEL.to_string());
    }
    let reply_to = state.replying_to.take();
    ChatAction::SendText {
        chat_jid: chat_jid.to_string(),
        text: wire_text,
        reply_to,
        mentioned_jids,
    }
}

fn paint_sticker_spinner(
    painter: &egui::Painter,
    center: Pos2,
    radius: f32,
    color: Color32,
    time_secs: f64,
) {
    let segs = 16usize;
    let start_angle = (time_secs as f32) * 5.2;
    let sweep = std::f32::consts::TAU * 0.7;
    let pts: Vec<Pos2> = (0..=segs)
        .map(|i| {
            let t = i as f32 / segs as f32;
            let a = start_angle + t * sweep;
            pos2(center.x + radius * a.cos(), center.y + radius * a.sin())
        })
        .collect();
    painter.add(egui::Shape::line(pts, Stroke::new(2.0, color)));
}

fn sticker_is_usable(
    s: &SavedSticker,
    failed_images: &HashSet<PathBuf>,
    sticker_dl_failed: &HashSet<String>,
    now_secs: i64,
) -> bool {
    if let Some(lp) = s.local_path.as_ref().filter(|p| p.exists()) {
        !failed_images.contains(lp)
    } else {
        s.is_fetchable(now_secs) && !sticker_dl_failed.contains(&s.filehash)
    }
}

fn sticker_sort_rank(
    stk: &SavedSticker,
    sticker_dl_in_flight: &HashSet<String>,
    now_secs: i64,
) -> u8 {
    if stk.has_local_file() {
        0
    } else if stk.downloading || sticker_dl_in_flight.contains(&stk.filehash) {
        1
    } else if stk
        .direct_path
        .as_deref()
        .is_some_and(|dp| !crate::model::is_direct_path_expired(dp, now_secs))
        && stk.can_download()
    {
        2
    } else {
        3
    }
}

const EMOJI_CATEGORIES: &[(&str, &[&str])] = &[
    (
        "Recent",
        &[
            "👍", "😂", "❤️", "😭", "🙏", "🔥", "😍", "✨", "🎉", "😊", "🤔", "👀", "😅", "💯", "🫡", "🤝",
        ],
    ),
    (
        "Smileys",
        &[
            "😀", "😃", "😄", "😁", "😆", "😅", "😂", "🤣", "😊", "😇", "🙂", "🙃", "😉", "😌", "😍", "🥰",
            "😘", "😗", "😙", "😚", "😋", "😛", "😝", "😜", "🤪", "🤨", "🧐", "🤓", "😎", "🤩", "🥳", "😏",
            "😒", "😞", "😔", "😟", "😕", "🙁", "😣", "😖", "😫", "😩", "🥺", "😢", "😭", "😤", "😠", "😡",
            "🤯", "😳", "🥵", "🥶", "😱", "😨", "😰", "😥", "😓", "🤗", "🤔", "🤭", "🤫", "🤥", "😶", "😐",
            "😑", "😬", "🙄", "😯", "😦", "😧", "😮", "😲", "🥱", "😴", "🤤", "😪", "😵", "😷", "🤒", "🤕",
        ],
    ),
    (
        "Hands",
        &[
            "👋", "🤚", "✋", "🖖", "👌", "🤏", "✌️", "🤞", "🤟", "🤘", "🤙", "👈", "👉", "👆", "👇", "☝️",
            "👍", "👎", "✊", "👊", "🤛", "🤜", "👏", "🙌", "👐", "🤲", "🤝", "🙏", "💪", "🫡", "🫶", "👀",
        ],
    ),
    (
        "Hearts",
        &[
            "❤️", "🧡", "💛", "💚", "💙", "💜", "🖤", "🤍", "🤎", "💔", "💕", "💞", "💓", "💗", "💖", "💘",
            "💝", "💌", "✨", "🌟", "⭐", "💫", "🔥", "💥",
        ],
    ),
    (
        "Fun",
        &[
            "🎉", "🎊", "🥳", "🎈", "🎁", "🏆", "🥇", "🎮", "🎲", "🎵", "🎶", "🎸", "🎤", "☕", "🍵", "🧋",
            "🍕", "🍔", "🍟", "🍩", "🎂", "🚀", "✈️", "🌙", "☀️", "⚡", "🌈", "🌸",
        ],
    ),
    (
        "Objects",
        &[
            "📌", "📍", "📝", "📅", "⏰", "⏳", "🔔", "📢", "📞", "💻", "📱", "⌨️", "📷", "🎥", "🎬", "📁",
            "📄", "🔗", "🔒", "🔑", "💡", "✅", "❌", "⚠️",
        ],
    ),
];

fn push_recent_emoji(recent: &mut Vec<String>, emoji: &str) {
    recent.retain(|e| e != emoji);
    recent.insert(0, emoji.to_string());
    if recent.len() > 24 {
        recent.truncate(24);
    }
}

#[allow(clippy::too_many_arguments)]
fn render_sticker_picker(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    pal: &WaPalette,
    cache: &UiCache,
    chat_jid: &str,
    state: &mut ChatViewState,
    cmd_tx: &UnboundedSender<UiCommand>,
    out_action: &mut ChatAction,
) {
    let now_secs = chrono::Utc::now().timestamp();
    let fav_usable = cache
        .stickers
        .iter()
        .filter(|s| {
            s.is_favorite
                && sticker_is_usable(s, &state.failed_images, &state.sticker_dl_failed, now_secs)
        })
        .count();
    let all_usable = cache
        .stickers
        .iter()
        .filter(|s| sticker_is_usable(s, &state.failed_images, &state.sticker_dl_failed, now_secs))
        .count();
    let total_in_tab = cache
        .stickers
        .iter()
        .filter(|s| !state.sticker_tab_favorites || s.is_favorite)
        .count();

    let shadow = egui::epaint::Shadow {
        offset: [0, 4],
        blur: 14,
        spread: 0,
        color: Color32::from_rgba_unmultiplied(0, 0, 0, 36),
    };
    egui::Frame::new()
        .fill(pal.bg_sidebar)
        .stroke(Stroke::new(1.0, pal.border_interactive))
        .corner_radius(CornerRadius::same(14))
        .shadow(shadow)
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            let box_w = ui.available_width().max(260.0);
            let box_h = ui.available_height().max(220.0);
            ui.set_min_size(Vec2::new(box_w, box_h));
            ui.set_max_size(Vec2::new(box_w, box_h));

            // Fixed single-row top switcher: Emoji | Stickers on left, circular close icon on right
            ui.allocate_ui_with_layout(
                Vec2::new(box_w, 28.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    for (tab, label, w) in [
                        (PickerTab::Emoji, "Emoji", 64.0),
                        (PickerTab::Stickers, "Stickers", 76.0),
                    ] {
                        let active = state.picker_tab == tab;
                        let (fill, fg, stroke) = if active {
                            (pal.accent, Color32::WHITE, Stroke::NONE)
                        } else {
                            (pal.bg_elevated, pal.text_primary, Stroke::new(1.0, pal.divider))
                        };
                        if small_pill_button(ui, label, fill, fg, stroke, 8, Vec2::new(w, 26.0))
                            .clicked()
                        {
                            state.picker_tab = tab;
                        }
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let (close_r, close_resp) =
                            ui.allocate_exact_size(Vec2::splat(26.0), Sense::click());
                        let close_resp = close_resp
                            .on_hover_cursor(CursorIcon::PointingHand)
                            .on_hover_text("Close");
                        if close_resp.hovered() {
                            ui.painter()
                                .circle_filled(close_r.center(), 13.0, pal.bg_hover);
                        }
                        paint_close_icon(
                            ui.painter(),
                            close_r.center(),
                            10.0,
                            pal.text_muted,
                        );
                        if close_resp.clicked() {
                            state.show_sticker_picker = false;
                        }
                    });
                },
            );
            ui.add_space(4.0);
            ui.separator();
            ui.add_space(4.0);

            if state.picker_tab == PickerTab::Emoji {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                    for (idx, (cat_name, _)) in EMOJI_CATEGORIES.iter().enumerate() {
                        let active = state.emoji_category == idx;
                        let (fill, fg, stroke) = if active {
                            (pal.accent_soft, pal.accent_text, Stroke::new(1.0, pal.divider))
                        } else {
                            (Color32::TRANSPARENT, pal.text_muted, Stroke::NONE)
                        };
                        if small_pill_button(
                            ui,
                            cat_name,
                            fill,
                            fg,
                            stroke,
                            7,
                            Vec2::new(48.0, 22.0),
                        )
                        .clicked()
                        {
                            state.emoji_category = idx;
                        }
                    }
                });
                ui.add_space(6.0);

                let emojis: Vec<String> =
                    if state.emoji_category == 0 && !state.recent_emojis.is_empty() {
                        state.recent_emojis.clone()
                    } else {
                        let (_, list) = EMOJI_CATEGORIES
                            .get(state.emoji_category)
                            .copied()
                            .unwrap_or(EMOJI_CATEGORIES[1]);
                        list.iter().map(|s| (*s).to_string()).collect()
                    };

                let grid_h = ui.available_height().max(100.0);
                let cell_sz = 34.0_f32;
                let gap = 4.0_f32;
                egui::ScrollArea::vertical()
                    .id_salt(("wa_emoji_grid_scroll", state.emoji_category))
                    .max_height(grid_h)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let avail_w = ui.available_width().max(200.0);
                        let cols = (((avail_w + gap) / (cell_sz + gap)).floor() as usize)
                            .clamp(6, 10);
                        for chunk in emojis.chunks(cols) {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::new(gap, gap);
                                for emoji in chunk {
                                    let (r, resp) = ui.allocate_exact_size(
                                        Vec2::splat(cell_sz),
                                        Sense::click(),
                                    );
                                    if resp.hovered() {
                                        ui.painter().rect_filled(
                                            r,
                                            CornerRadius::same(8),
                                            pal.bg_hover,
                                        );
                                    }
                                    paint_ink_centered_text(
                                        ui.painter(),
                                        r.center(),
                                        emoji,
                                        FontId::proportional(20.0),
                                        pal.text_primary,
                                    );
                                    if resp
                                        .on_hover_cursor(CursorIcon::PointingHand)
                                        .clicked()
                                    {
                                        state.draft.push_str(emoji);
                                        push_recent_emoji(&mut state.recent_emojis, emoji);
                                        state.composer_focus_requested = true;
                                    }
                                }
                            });
                            ui.add_space(gap);
                        }
                    });
                return;
            }

            // Stickers sub-bar (single clean row)
            ui.allocate_ui_with_layout(
                Vec2::new(box_w, 26.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let (fav_fill, fav_fg, fav_stroke) = if state.sticker_tab_favorites {
                        (pal.accent, Color32::WHITE, Stroke::NONE)
                    } else {
                        (pal.bg_elevated, pal.text_primary, Stroke::new(1.0, pal.divider))
                    };
                    if small_pill_button(
                        ui,
                        &format!("Favorites ({fav_usable})"),
                        fav_fill,
                        fav_fg,
                        fav_stroke,
                        8,
                        Vec2::new(82.0, 24.0),
                    )
                    .clicked()
                    {
                        state.sticker_tab_favorites = true;
                    }
                    let (all_fill, all_fg, all_stroke) = if !state.sticker_tab_favorites {
                        (pal.accent, Color32::WHITE, Stroke::NONE)
                    } else {
                        (pal.bg_elevated, pal.text_primary, Stroke::new(1.0, pal.divider))
                    };
                    if small_pill_button(
                        ui,
                        &format!("All / Recent ({all_usable})"),
                        all_fill,
                        all_fg,
                        all_stroke,
                        8,
                        Vec2::new(92.0, 24.0),
                    )
                    .clicked()
                    {
                        state.sticker_tab_favorites = false;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if small_pill_button(
                            ui,
                            "+ Image",
                            pal.bg_elevated,
                            pal.text_primary,
                            Stroke::new(1.0, pal.border_interactive),
                            8,
                            Vec2::new(66.0, 24.0),
                        )
                        .on_hover_text("Send an image file as a sticker")
                        .clicked()
                            && let Some(p) = rfd::FileDialog::new()
                                .add_filter("Images", &["png", "jpg", "jpeg", "webp", "gif"])
                                .pick_file()
                        {
                            state.show_sticker_picker = false;
                            *out_action = ChatAction::SendSticker {
                                chat_jid: chat_jid.to_string(),
                                path: p,
                            };
                        }
                    });
                },
            );
            ui.add_space(6.0);

            let mut list: Vec<&SavedSticker> = cache
                .stickers
                .iter()
                .filter(|s| {
                    (!state.sticker_tab_favorites || s.is_favorite)
                        && sticker_is_usable(
                            s,
                            &state.failed_images,
                            &state.sticker_dl_failed,
                            now_secs,
                        )
                })
                .collect();
            let unavailable_in_tab = total_in_tab.saturating_sub(list.len());
            list.sort_by_key(|s| sticker_sort_rank(s, &state.sticker_dl_in_flight, now_secs));

            if list.is_empty() {
                ui.add_space(10.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                    let empty_msg = if state.sticker_tab_favorites && all_usable > 0 {
                        "No cached favorite stickers ready yet. Switch to All / Recent or sync."
                    } else if unavailable_in_tab > 0 {
                        "Saved stickers expired on WhatsApp CDN. Sync or receive stickers in chat to refresh."
                    } else {
                        "No stickers synced yet."
                    };
                    ui.label(
                        RichText::new(empty_msg)
                            .size(12.5)
                            .color(pal.text_muted),
                    );
                    if state.sticker_tab_favorites
                        && all_usable > 0
                        && small_pill_button(
                            ui,
                            "View All / Recent",
                            pal.bg_elevated,
                            pal.text_primary,
                            Stroke::new(1.0, pal.border_interactive),
                            8,
                            Vec2::new(104.0, 24.0),
                        )
                        .clicked()
                    {
                        state.sticker_tab_favorites = false;
                    }
                    if small_pill_button(
                        ui,
                        "Sync Stickers from Phone",
                        pal.bg_elevated,
                        pal.text_primary,
                        Stroke::new(1.0, pal.border_interactive),
                        8,
                        Vec2::new(140.0, 24.0),
                    )
                    .clicked()
                    {
                        state.sticker_dl_in_flight.clear();
                        state.sticker_dl_failed.clear();
                        let _ = cmd_tx.send(UiCommand::ResyncAppState {
                            full_snapshot: true,
                            silent: false,
                        });
                    }
                });
                return;
            }

            let mut dl_budget = 4usize;
            let anim_time = ctx.input(|i| i.time);
            let mut any_spinning = false;
            let tile_size = 64.0_f32;
            let tile_gap = 6.0_f32;
            let row_stride = tile_size + tile_gap;
            let footer_reserve = if unavailable_in_tab > 0 { 26.0 } else { 0.0 };
            let grid_h = (ui.available_height() - footer_reserve).max(90.0);
            let avail_w = ui.available_width().max(200.0);
            let cols = (((avail_w + tile_gap) / (tile_size + tile_gap)).floor() as usize)
                .clamp(3, 8);
            let total_rows = list.len().div_ceil(cols);
            let scroll_id = if state.sticker_tab_favorites {
                "wa_sticker_fav_scroll"
            } else {
                "wa_sticker_all_scroll"
            };

            egui::ScrollArea::vertical()
                .id_salt(scroll_id)
                .max_height(grid_h)
                .auto_shrink([false, false])
                .show_rows(ui, row_stride, total_rows, |ui, row_range| {
                    for row_idx in row_range {
                        let start = row_idx * cols;
                        let end = (start + cols).min(list.len());
                        let chunk = &list[start..end];
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(tile_gap, 0.0);
                            for stk in chunk {
                                let (r, resp) =
                                    ui.allocate_exact_size(Vec2::splat(tile_size), Sense::click());
                                let local_opt = stk
                                    .local_path
                                    .as_ref()
                                    .filter(|p| state.image_textures.contains_key(*p) || p.exists());
                                if let Some(local) = local_opt {
                                    let is_decoding = state.decoding_images.contains(local);
                                    if let Some(tex) = load_image_texture(
                                        ctx,
                                        local,
                                        &mut state.image_textures,
                                        &mut state.failed_images,
                                        Some((&mut state.decoding_images, &state.decoded_tx)),
                                    ) {
                                        if resp.hovered() {
                                            ui.painter().rect(
                                                r,
                                                CornerRadius::same(10),
                                                pal.bg_elevated,
                                                Stroke::new(1.0, pal.border_interactive),
                                                egui::StrokeKind::Inside,
                                            );
                                        }
                                        let inner = r.shrink(4.0);
                                        let raw_sz = tex.resolution_vec2();
                                        let scale = if raw_sz.x > 0.0 && raw_sz.y > 0.0 {
                                            (inner.width() / raw_sz.x).min(inner.height() / raw_sz.y)
                                        } else {
                                            1.0
                                        };
                                        let fit_sz = Vec2::new(
                                            (raw_sz.x * scale).max(12.0),
                                            (raw_sz.y * scale).max(12.0),
                                        );
                                        let img_rect =
                                            Rect::from_center_size(inner.center(), fit_sz);
                                        egui::Image::new((tex.id(), img_rect.size()))
                                            .corner_radius(CornerRadius::same(6))
                                            .paint_at(ui, img_rect);
                                        if stk.is_favorite && !state.sticker_tab_favorites {
                                            paint_star_icon(
                                                ui.painter(),
                                                pos2(r.right() - 8.0, r.top() + 8.0),
                                                10.0,
                                                Color32::from_rgb(0xF5, 0x9E, 0x0B),
                                                true,
                                            );
                                        }
                                        let resp = resp
                                            .on_hover_cursor(CursorIcon::PointingHand)
                                            .on_hover_text("Click to send - right-click to manage");
                                        if resp.clicked() {
                                            state.show_sticker_picker = false;
                                            *out_action = ChatAction::SendSticker {
                                                chat_jid: chat_jid.to_string(),
                                                path: local.clone(),
                                            };
                                        }
                                        let fh = stk.filehash.clone();
                                        let is_fav = stk.is_favorite;
                                        let local_c = local.clone();
                                        resp.context_menu(|ui| {
                                            if ui.button("Send Sticker").clicked() {
                                                state.show_sticker_picker = false;
                                                *out_action = ChatAction::SendSticker {
                                                    chat_jid: chat_jid.to_string(),
                                                    path: local_c,
                                                };
                                                ui.close();
                                            }
                                            let fav_lbl = if is_fav {
                                                "Remove from Favorites"
                                            } else {
                                                "Add to Favorites"
                                            };
                                            if ui.button(fav_lbl).clicked() {
                                                *out_action = ChatAction::SetStickerFavorite {
                                                    filehash: fh.clone(),
                                                    is_favorite: !is_fav,
                                                };
                                                ui.close();
                                            }
                                            if ui.button("Remove Sticker").clicked() {
                                                *out_action = ChatAction::RemoveSavedSticker(fh);
                                                ui.close();
                                            }
                                        });
                                    } else {
                                        ui.painter().rect(
                                            r,
                                            CornerRadius::same(10),
                                            pal.bg_elevated,
                                            Stroke::new(1.0, pal.divider),
                                            egui::StrokeKind::Inside,
                                        );
                                        if is_decoding || state.decoding_images.contains(local) {
                                            any_spinning = true;
                                            paint_sticker_spinner(
                                                ui.painter(),
                                                r.center(),
                                                9.0,
                                                pal.text_muted,
                                                anim_time,
                                            );
                                        } else {
                                            paint_ink_centered_text(
                                                ui.painter(),
                                                r.center(),
                                                "Sticker",
                                                FontId::proportional(10.5),
                                                pal.text_muted,
                                            );
                                        }
                                    }
                                } else {
                                    ui.painter().rect(
                                        r,
                                        CornerRadius::same(10),
                                        pal.bg_elevated,
                                        Stroke::new(1.0, pal.divider),
                                        egui::StrokeKind::Inside,
                                    );
                                    let clicked = resp.clicked();
                                    if clicked {
                                        state.sticker_dl_failed.remove(&stk.filehash);
                                    }
                                    let auto_due = dl_budget > 0
                                        && ui.is_rect_visible(r)
                                        && !state.sticker_dl_failed.contains(&stk.filehash);
                                    if !stk.downloading
                                        && !state.sticker_dl_in_flight.contains(&stk.filehash)
                                        && stk.is_fetchable(now_secs)
                                        && (clicked || auto_due)
                                    {
                                        if auto_due && !clicked {
                                            dl_budget = dl_budget.saturating_sub(1);
                                        }
                                        state.sticker_dl_in_flight.insert(stk.filehash.clone());
                                        let _ = cmd_tx.send(UiCommand::DownloadSticker {
                                            sticker: (*stk).clone(),
                                        });
                                    }
                                    if stk.downloading
                                        || state.sticker_dl_in_flight.contains(&stk.filehash)
                                    {
                                        any_spinning = true;
                                        paint_sticker_spinner(
                                            ui.painter(),
                                            r.center(),
                                            9.0,
                                            pal.text_muted,
                                            anim_time,
                                        );
                                    } else {
                                        paint_download_icon(
                                            ui.painter(),
                                            r.center(),
                                            16.0,
                                            pal.text_muted,
                                        );
                                    }
                                    let fh = stk.filehash.clone();
                                    let is_fav = stk.is_favorite;
                                    resp.context_menu(|ui| {
                                        let fav_lbl = if is_fav {
                                            "Remove from Favorites"
                                        } else {
                                            "Add to Favorites"
                                        };
                                        if ui.button(fav_lbl).clicked() {
                                            *out_action = ChatAction::SetStickerFavorite {
                                                filehash: fh.clone(),
                                                is_favorite: !is_fav,
                                            };
                                            ui.close();
                                        }
                                        if ui.button("Remove Sticker").clicked() {
                                            *out_action = ChatAction::RemoveSavedSticker(fh);
                                            ui.close();
                                        }
                                    });
                                }
                            }
                        });
                        ui.add_space(tile_gap);
                    }
                });
            if any_spinning {
                ctx.request_repaint();
            }
            if unavailable_in_tab > 0 {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.label(
                        RichText::new(format!(
                            "{unavailable_in_tab} older stickers expired on WhatsApp"
                        ))
                        .size(11.0)
                        .color(pal.text_muted),
                    );
                    if !state.sticker_dl_failed.is_empty()
                        && small_pill_button(
                            ui,
                            "Retry",
                            pal.bg_elevated,
                            pal.text_primary,
                            Stroke::new(1.0, pal.border_interactive),
                            6,
                            Vec2::new(48.0, 20.0),
                        )
                        .clicked()
                    {
                        state.sticker_dl_failed.clear();
                    }
                });
            }
        });
}

fn compute_jump_highlight_alpha(now: f64, until: f64) -> f32 {
    let rem = (until - now).max(0.0) as f32;
    if rem <= 0.0 {
        0.0
    } else if rem < 0.45 {
        egui::emath::easing::cubic_out((rem / 0.45).clamp(0.0, 1.0))
    } else {
        1.0
    }
}

fn compute_enter_progress(
    ctx: &egui::Context,
    enter_times: &HashMap<String, f64>,
    msg_id: &str,
    now: f64,
) -> f32 {
    let Some(&started_at) = enter_times.get(msg_id) else {
        return 1.0;
    };
    let raw = ((now - started_at) / 0.24).clamp(0.0, 1.0) as f32;
    if raw < 1.0 {
        ctx.request_repaint();
    }
    egui::emath::easing::cubic_out(raw)
}

fn with_bubble_entrance<R>(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    msg_id: &str,
    from_me: bool,
    enter_t: f32,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    if enter_t >= 0.999 {
        return add_contents(ui);
    }
    let rem = 1.0 - enter_t;
    let slide = Vec2::new(if from_me { 10.0 * rem } else { -10.0 * rem }, 15.0 * rem);
    let parent_clip = ui.clip_rect();
    let enter_layer = egui::LayerId::new(
        ui.layer_id().order,
        ui.make_persistent_id(("wa_msg_enter", msg_id)),
    );
    let out = ui
        .scope_builder(UiBuilder::new().layer_id(enter_layer), |ui| {
            ui.set_clip_rect(parent_clip.translate(-slide));
            ui.multiply_opacity(enter_t.clamp(0.06, 1.0));
            add_contents(ui)
        })
        .inner;
    ctx.transform_layer_shapes(enter_layer, egui::emath::TSTransform::from_translation(slide));
    out
}

#[allow(clippy::too_many_arguments)]
pub fn render_chat_messages(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    pal: &WaPalette,
    cache: &UiCache,
    avatars: &mut AvatarCache,
    chat_jid: &str,
    state: &mut ChatViewState,
    cmd_tx: &UnboundedSender<UiCommand>,
) -> ChatAction {
    let mut action = ChatAction::None;
    let user_wheel_scroll = ctx.input(|i| i.smooth_scroll_delta.y.abs() > 0.5);
    let upload_budget = if user_wheel_scroll { 1 } else { 2 };
    let mut uploaded_decoded = 0usize;
    for _ in 0..upload_budget {
        let Ok(item) = state.decoded_rx.try_recv() else {
            break;
        };
        uploaded_decoded += 1;
        state.decoding_images.remove(&item.path);
        if let Some(color_img) = item.image {
            let res = color_img.resolution();
            state
                .media_dims
                .insert(item.path.clone(), Some((res[0] as u32, res[1] as u32)));
            let handle = ctx.load_texture(
                item.path.to_string_lossy().to_string(),
                color_img,
                TextureOptions::LINEAR,
            );
            state.image_textures.insert(item.path.clone(), handle);
            state.image_texture_lru.retain(|p| p != &item.path);
            state.image_texture_lru.push_back(item.path);
            while state.image_textures.len() > 160 {
                if let Some(old) = state.image_texture_lru.pop_front() {
                    state.image_textures.remove(&old);
                } else {
                    break;
                }
            }
        } else {
            state.failed_images.insert(item.path);
        }
    }
    if uploaded_decoded == upload_budget {
        ctx.request_repaint();
    }
    if state.media_dims.len() > 512 {
        state.media_dims.clear();
    }
    if state.auto_dl_attempted.len() > 512 {
        state.auto_dl_attempted.clear();
    }
    let is_group = chat_jid.ends_with("@g.us");
    let messages = cache
        .messages
        .get(chat_jid)
        .map(|v| v.as_slice())
        .unwrap_or(&[]);

    let chat_changed = state.last_chat_jid.as_deref() != Some(chat_jid);
    let now = ctx.input(|i| i.time);
    if chat_changed {
        state.stop_inline_video();
        state.scrolled_up = false;
        state.message_enter_times.clear();
        state.known_msg_ids.clear();
        state.known_msg_chat = None;
        state.row_heights.clear();
        state.pending_scroll_offset_fix = None;
        state.pending_prepend_anchor = None;
        state.last_top_anchor = None;
        state.quoted_targets.clear();
        let unread_need = state
            .unread_divider
            .as_ref()
            .filter(|(j, c)| j == chat_jid && *c > 0)
            .map(|(_, c)| (*c as usize).saturating_add(16).min(500))
            .unwrap_or(60);
        state.visible_msg_limit = unread_need.max(60);
        state.jump_highlight = None;
        state.jump_settle_retries = 0;
        if state.pending_scroll.is_none() && state.jump_to_msg_id.is_none() {
            if state
                .unread_divider
                .as_ref()
                .is_some_and(|(j, c)| j == chat_jid && *c > 0)
            {
                state.request_scroll_unread();
            } else {
                state.request_scroll_bottom();
            }
        }
    }

    if let Some((_, until)) = state.jump_highlight {
        let rem = until - now;
        if rem <= 0.0 {
            state.jump_highlight = None;
        } else if rem < 0.50 {
            ctx.request_repaint();
        } else {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64((rem - 0.50).max(0.01)));
        }
    }

    let active_match_id = if state.show_search && !state.search_query.trim().is_empty() {
        let cur_idx = state.search_match_idx;
        let matches = state.cached_search_matches(cache, chat_jid);
        if !matches.is_empty() {
            let idx = cur_idx.min(matches.len() - 1);
            Some(matches[idx].clone())
        } else {
            None
        }
    } else {
        None
    };
    let jump_target = state.jump_to_msg_id.clone();
    let mut limit_just_expanded = false;
    if let Some(target_id) = jump_target.as_deref()
        && let Some(pos) = messages.iter().position(|m| m.id == target_id)
    {
        let needed_limit = messages.len() - pos + 10;
        if needed_limit > state.visible_msg_limit {
            state.visible_msg_limit = needed_limit;
            limit_just_expanded = true;
        }
    }

    if jump_target.is_some() || user_wheel_scroll {
        state.pending_scroll = None;
    }

    let start_idx = messages.len().saturating_sub(state.visible_msg_limit);
    let visible_messages = &messages[start_idx..];

    let prev_msg_count = state.last_message_count;
    if state.known_msg_chat.as_deref() != Some(chat_jid) {
        state.known_msg_ids = visible_messages.iter().map(|m| m.id.clone()).collect();
        state.known_msg_chat = Some(chat_jid.to_string());
    } else if limit_just_expanded {
        for m in visible_messages {
            if !state.known_msg_ids.contains(&m.id) {
                state.known_msg_ids.insert(m.id.clone());
            }
        }
    } else if messages.len() > prev_msg_count {
        let added = messages.len() - prev_msg_count;
        let tail_start = visible_messages.len().saturating_sub(added.min(4));
        let mut new_live_tail = false;
        for m in &visible_messages[..tail_start] {
            if !state.known_msg_ids.contains(&m.id) {
                state.known_msg_ids.insert(m.id.clone());
            }
        }
        for m in &visible_messages[tail_start..] {
            if !state.known_msg_ids.contains(&m.id) {
                state.known_msg_ids.insert(m.id.clone());
                state.message_enter_times.insert(m.id.clone(), now);
                new_live_tail = true;
            }
        }
        if new_live_tail
            && !state.scrolled_up
            && state.pending_scroll.is_none()
            && jump_target.is_none()
        {
            state.request_smooth_scroll_bottom();
        }
    } else if messages.len() < prev_msg_count {
        for m in visible_messages {
            if !state.known_msg_ids.contains(&m.id) {
                state.known_msg_ids.insert(m.id.clone());
            }
        }
    } else if let Some(last) = visible_messages.last()
        && !state.known_msg_ids.contains(&last.id)
    {
        for m in &visible_messages[..visible_messages.len() - 1] {
            if !state.known_msg_ids.contains(&m.id) {
                state.known_msg_ids.insert(m.id.clone());
            }
        }
        state.known_msg_ids.insert(last.id.clone());
        state.message_enter_times.insert(last.id.clone(), now);
        if !state.scrolled_up && state.pending_scroll.is_none() && jump_target.is_none() {
            state.request_smooth_scroll_bottom();
        }
    }
    state
        .message_enter_times
        .retain(|_, &mut started| now - started < 0.30);

    let local_utc_offset_secs = chrono::Local::now().offset().local_minus_utc() as i64;
    let chat_avail_w = ui.available_width();
    let avail_w_q = (chat_avail_w * 0.5).round() as i32;
    if state.row_heights_key.0 != chat_jid
        || state.row_heights_key.1 != avail_w_q
        || state.row_heights.len() > 1200
    {
        state.row_heights.clear();
        state.row_heights_key = (chat_jid.to_string(), avail_w_q);
        state.pending_scroll_offset_fix = None;
    }
    if state.quoted_targets_key.0 != chat_jid || state.quoted_targets_key.1 != messages.len() {
        state.quoted_targets.clear();
        state.quoted_targets_key = (chat_jid.to_string(), messages.len());
    }
    let inline_video_match = state
        .inline_video
        .as_ref()
        .filter(|iv| iv.chat_jid == chat_jid)
        .map(|iv| iv.msg_id.clone());
    let inline_audio_match = state
        .inline_audio
        .as_ref()
        .filter(|(cj, _, _)| cj == chat_jid)
        .map(|(_, mid, _)| mid.clone());

    let timed_highlight_id = state.jump_highlight.as_ref().map(|(id, _)| id.as_str());
    let timed_highlight_alpha = state
        .jump_highlight
        .as_ref()
        .map(|(_, until)| compute_jump_highlight_alpha(now, *until))
        .unwrap_or(1.0);
    let highlight_id = jump_target
        .as_deref()
        .or(timed_highlight_id)
        .or(active_match_id.as_deref());
    let active_match_keeps_full =
        active_match_id.is_some() && active_match_id.as_deref() == timed_highlight_id;
    let highlight_alpha =
        if jump_target.is_none() && timed_highlight_id.is_some() && !active_match_keeps_full {
            timed_highlight_alpha
        } else {
            1.0
        };

    let active_scroll = state.pending_scroll;
    let wants_unread = matches!(active_scroll, Some(ChatScrollTarget::Unread { .. }));
    let wants_bottom = matches!(active_scroll, Some(ChatScrollTarget::Bottom { .. }));
    let wants_smooth_bottom = matches!(active_scroll, Some(ChatScrollTarget::SmoothBottom));
    if jump_target.is_some() || wants_bottom || wants_unread || wants_smooth_bottom {
        state.pending_prepend_anchor = None;
    }
    let stick_to_bottom = jump_target.is_none()
        && state.jump_highlight.is_none()
        && !wants_unread
        && !wants_smooth_bottom;
    state.last_chat_jid = Some(chat_jid.to_string());
    state.last_message_count = messages.len();

    let unread_divider_info = state
        .unread_divider
        .as_ref()
        .filter(|(j, c)| j == chat_jid && *c > 0)
        .and_then(|(_, count)| {
            let need = *count as usize;
            let mut seen_in = 0usize;
            for (i, m) in visible_messages.iter().enumerate().rev() {
                if !m.from_me && !m.deleted {
                    seen_in += 1;
                    if seen_in == need {
                        return Some((i, *count));
                    }
                }
            }
            visible_messages
                .iter()
                .position(|m| !m.from_me && !m.deleted)
                .map(|i| (i, *count))
        });

    // Background click target placed BEFORE ScrollArea so bubbles handle clicks/context menus first,
    // while empty chat canvas still provides a complete right-click menu.
    let canvas_bg_resp = ui.interact(
        ui.max_rect(),
        ui.make_persistent_id(("wa_chat_canvas_bg", chat_jid)),
        Sense::click(),
    );
    let mut canvas_open_search = false;
    let mut canvas_open_profile = false;
    let mut canvas_paste = false;
    let mut canvas_close_chat = false;
    canvas_bg_resp.context_menu(|ui| {
        if ui.button("Search in Conversation (Ctrl+F)").clicked() {
            canvas_open_search = true;
            ui.close();
        }
        let info_lbl = if is_group { "Group Info" } else { "Contact Info" };
        if ui.button(info_lbl).clicked() {
            canvas_open_profile = true;
            ui.close();
        }
        if ui.button("Paste Image or File (Ctrl+V)").clicked() {
            canvas_paste = true;
            ui.close();
        }
        ui.separator();
        if ui.button("Close Conversation").clicked() {
            canvas_close_chat = true;
            ui.close();
        }
    });
    if canvas_open_search {
        state.show_search = true;
        state.search_focus_requested = true;
    }
    if canvas_open_profile {
        state.show_contact_info = true;
        action = ChatAction::OpenProfile(chat_jid.to_string());
    }
    if canvas_paste {
        action = ChatAction::PasteClipboard;
    }
    if canvas_close_chat {
        action = ChatAction::CloseChat;
    }

    let last_outgoing_idx = visible_messages.iter().rposition(|m| m.from_me);
    let timeline = if visible_messages.is_empty() {
        Vec::new()
    } else {
        group_visible_messages(visible_messages, unread_divider_info.map(|(i, _)| i))
    };

    if state.pending_scroll_offset_fix.is_none()
        && let Some((ref anchor_id, desired_rel_y)) = state.pending_prepend_anchor
        && !timeline.is_empty()
    {
        let top_banner_h = if start_idx > 0 {
            40.0
        } else if cache.oldest_synced_message(chat_jid).is_some() {
            38.0
        } else {
            0.0
        };
        if let Some(est_y) = estimate_prepend_anchor_scroll_y(
            &timeline,
            visible_messages,
            anchor_id,
            desired_rel_y,
            top_banner_h,
            is_group,
            unread_divider_info,
            last_outgoing_idx,
            local_utc_offset_secs,
            chat_avail_w,
            &state.row_heights,
        ) {
            state.pending_scroll_offset_fix = Some(est_y);
        }
    }

    let resolving_prepend_anchor = state.pending_prepend_anchor.is_some();
    let has_scroll_fix = state.pending_scroll_offset_fix.is_some() || resolving_prepend_anchor;

    let mut scroll = egui::ScrollArea::vertical()
        .id_salt(("wa_msg_scroll", chat_jid))
        .animated(!wants_bottom && !wants_unread && !has_scroll_fix && jump_target.is_none())
        .auto_shrink([false, false]);
    if stick_to_bottom && !has_scroll_fix {
        scroll = scroll.stick_to_bottom(true);
    }
    if let Some(fix_y) = state.pending_scroll_offset_fix.take() {
        scroll = scroll.vertical_scroll_offset(fix_y.max(0.0));
    }

    let mut msg_id_set: Option<HashSet<&str>> = None;

    let mut queued_reply: Option<ReplyContext> = None;
    let mut queued_edit: Option<(String, String)> = None;
    let mut queued_forward: Option<ChatMessage> = None;
    let mut queued_info: Option<ChatMessage> = None;
    let mut queued_reactions_modal: Option<ReactionDetailsModal> = None;
    let mut queued_sticker_modal: Option<ChatMessage> = None;
    let mut queued_jump: Option<String> = None;
    let mut scrolled_target_rect: Option<Rect> = None;
    let mut scrolled_to_unread = false;
    let mut unread_div_rect: Option<Rect> = None;
    let mut bottom_marker_bottom: Option<f32> = None;
    let mut auto_dl_budget: usize = 4;
    let mut above_viewport_delta = 0.0_f32;
    let mut load_more_clicked = false;
    let mut first_visible_anchor: Option<(String, f32)> = None;
    let mut resolved_anchor_rel_y: Option<f32> = None;

    let scroll_out = scroll.show_viewport(ui, |ui, viewport| {
        let content_top = ui.cursor().top();
        if start_idx > 0 {
            ui.add_space(6.0);
            ui.vertical_centered(|ui| {
                if pill_button(
                    ui,
                    &format!("Load earlier messages ({start_idx} more)"),
                    pal.bg_elevated,
                    pal.text_primary,
                    Stroke::new(1.0, pal.border_interactive),
                    12,
                    Vec2::new(180.0, 26.0),
                    true,
                )
                .clicked()
                {
                    load_more_clicked = true;
                }
            });
            ui.add_space(8.0);
        } else if cache.oldest_synced_message(chat_jid).is_some() {
            let is_loading = state
                .history_loading_chats
                .get(chat_jid)
                .is_some_and(|(since, _)| since.elapsed() < std::time::Duration::from_secs(18));
            let is_exhausted = state.history_exhausted_chats.contains(chat_jid);
            ui.add_space(6.0);
            ui.vertical_centered(|ui| {
                if is_loading {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(
                            RichText::new("Loading older messages from phone...")
                                .size(11.5)
                                .color(pal.text_muted),
                        );
                    });
                } else if is_exhausted {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Beginning of synced history")
                                .size(11.5)
                                .color(pal.text_muted),
                        );
                        if small_pill_button(
                            ui,
                            "Retry",
                            pal.bg_elevated,
                            pal.text_primary,
                            Stroke::new(1.0, pal.border_interactive),
                            8,
                            Vec2::new(50.0, 22.0),
                        )
                        .clicked()
                        {
                            action = ChatAction::FetchOlderHistory(chat_jid.to_string());
                        }
                    });
                } else if small_pill_button(
                    ui,
                    "Load older messages from phone",
                    pal.bg_elevated,
                    pal.text_primary,
                    Stroke::new(1.0, pal.border_interactive),
                    10,
                    Vec2::new(204.0, 24.0),
                )
                .clicked()
                {
                    action = ChatAction::FetchOlderHistory(chat_jid.to_string());
                }
            });
            ui.add_space(8.0);
        }

        if visible_messages.is_empty() {
            if state.active_typing.is_empty() && state.last_typing_entries.is_none() {
                ui.add_space(48.0);
                ui.vertical_centered(|ui| {
                    if state.history_sync_progress.is_some() {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(
                                RichText::new("Syncing messages from phone...")
                                    .size(13.0)
                                    .color(pal.text_muted),
                            );
                        });
                    } else {
                        if cache.prefs.mascot_style != MascotStyle::Off {
                            let (m_rect, _) =
                                ui.allocate_exact_size(Vec2::splat(84.0), Sense::hover());
                            paint_interactive_mascot(
                                ui,
                                m_rect,
                                pal,
                                cache.prefs.mascot_style,
                                CatPose::GuardPeek,
                                ("wa_empty_conv_mascot", chat_jid, cache.prefs.mascot_style),
                                CatAnimOpts {
                                    hover_tip: Some(
                                        if cache.prefs.mascot_style == MascotStyle::Skull {
                                            "Click to rattle"
                                        } else {
                                            "Click to poke"
                                        },
                                    ),
                                    ..Default::default()
                                },
                            );
                            ui.add_space(6.0);
                        }
                        ui.label(
                            RichText::new("No messages synced for this chat yet.")
                                .size(13.0)
                                .color(pal.text_muted),
                        );
                    }
                });
                return;
            }
        }

        let unread_item_idx = if wants_unread
            && let Some((div_idx, _)) = unread_divider_info
        {
            timeline.iter().position(|item| match *item {
                TimelineItem::Single(idx) => idx == div_idx,
                TimelineItem::Album { start, .. } => start == div_idx,
            })
        } else {
            None
        };
        let jump_item_idx = jump_target.as_deref().and_then(|tid| {
            timeline.iter().position(|item| match *item {
                TimelineItem::Single(idx) => visible_messages[idx].id == tid,
                TimelineItem::Album { start, end } => {
                    visible_messages[start..end].iter().any(|m| m.id == tid)
                }
            })
        });
        let day_bucket = |ts: i64| ts.saturating_add(local_utc_offset_secs).div_euclid(86_400);
        let mut last_cluster_ts: Option<i64> = None;
        for (t_idx, item) in timeline.iter().copied().enumerate() {
            let (first_idx, last_idx) = match item {
                TimelineItem::Single(idx) => (idx, idx),
                TimelineItem::Album { start, end } => (start, end - 1),
            };

            let first_msg = &visible_messages[first_idx];
            let has_unread_div = unread_divider_info.is_some_and(|(div_idx, _)| div_idx == first_idx);
            let show_header = match last_cluster_ts {
                None => true,
                Some(prev_ts) => {
                    (first_msg.timestamp - prev_ts).abs() > 900
                        || day_bucket(prev_ts) != day_bucket(first_msg.timestamp)
                }
            };
            if show_header {
                last_cluster_ts = Some(first_msg.timestamp);
            }

            let group_prev_same =
                !show_header && first_idx > 0 && is_same_burst(&visible_messages[first_idx - 1], first_msg);
            let group_next_same = last_idx + 1 < visible_messages.len()
                && is_same_burst(&visible_messages[last_idx], &visible_messages[last_idx + 1])
                && (visible_messages[last_idx + 1].timestamp - visible_messages[last_idx].timestamp).abs() <= 900;

            let item_show_delivery = match item {
                TimelineItem::Single(idx) => last_outgoing_idx == Some(idx),
                TimelineItem::Album { start, end } => {
                    last_outgoing_idx.is_some_and(|i| i >= start && i < end)
                }
            };
            let content_sig = timeline_item_content_sig(
                item,
                visible_messages,
                has_unread_div,
                show_header,
                group_prev_same,
                group_next_same,
                item_show_delivery,
            );
            let anchor_id = &visible_messages[first_idx].id;
            let cached_entry = state.row_heights.get(anchor_id).copied();
            let has_valid_cache = cached_entry.is_some_and(|(s, _)| s == content_sig);
            let prev_h = cached_entry.map(|(_, h)| h).unwrap_or_else(|| {
                estimate_timeline_item_height(
                    item,
                    visible_messages,
                    is_group,
                    has_unread_div,
                    show_header,
                    first_idx,
                    group_prev_same,
                    group_next_same,
                    item_show_delivery,
                    chat_avail_w,
                )
            });

            let has_live_state = match item {
                TimelineItem::Single(idx) => {
                    let m = &visible_messages[idx];
                    highlight_id == Some(m.id.as_str())
                        || state.message_enter_times.contains_key(&m.id)
                        || inline_video_match.as_deref() == Some(m.id.as_str())
                        || inline_audio_match.as_deref() == Some(m.id.as_str())
                }
                TimelineItem::Album { start, end } => visible_messages[start..end].iter().any(|m| {
                    highlight_id == Some(m.id.as_str())
                        || state.message_enter_times.contains_key(&m.id)
                }),
            };
            let item_start_y = ui.cursor().top();
            let item_rel_y = item_start_y - content_top;
            let est_header_h = if has_unread_div { 34.0 } else { 0.0 }
                + if show_header {
                    if first_idx > 0 { 36.0 } else { 26.0 }
                } else {
                    0.0
                };
            let matches_anchor = state.pending_prepend_anchor.as_ref().is_some_and(|(target_aid, _)| {
                match item {
                    TimelineItem::Single(_) => anchor_id == target_aid,
                    TimelineItem::Album { start, end } => {
                        anchor_id == target_aid
                            || visible_messages[start..end]
                                .iter()
                                .any(|m| m.id == *target_aid)
                    }
                }
            });
            if matches_anchor {
                resolved_anchor_rel_y = Some(item_rel_y + est_header_h);
            }
            let near_focus = timeline.len() <= 24
                || ((wants_bottom || wants_smooth_bottom)
                    && t_idx >= timeline.len().saturating_sub(32))
                || unread_item_idx.is_some_and(|u| t_idx + 12 >= u && t_idx <= u + 32)
                || jump_item_idx.is_some_and(|j| t_idx + 12 >= j && t_idx <= j + 24)
                || (has_unread_div && wants_unread)
                || has_live_state;
            let in_viewport = item_rel_y + prev_h >= viewport.top() - 450.0
                && item_rel_y <= viewport.bottom() + 450.0;
            if !(near_focus || in_viewport) {
                ui.add_space(prev_h);
                continue;
            }

            if let Some((div_idx, unread_cnt)) = unread_divider_info
                && div_idx == first_idx
            {
                let div_lbl = if unread_cnt == 1 {
                    "1 unread message".to_string()
                } else {
                    format!("{unread_cnt} unread messages")
                };
                let div_resp = ui
                    .vertical_centered(|ui| {
                        ui.add_space(4.0);
                        egui::Frame::new()
                            .fill(pal.bg_elevated)
                            .stroke(Stroke::new(1.0, pal.divider))
                            .corner_radius(CornerRadius::same(12))
                            .inner_margin(egui::Margin::symmetric(12, 4))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(div_lbl)
                                        .strong()
                                        .size(11.0)
                                        .color(pal.accent_text),
                                );
                            });
                        ui.add_space(6.0);
                    })
                    .response;
                if wants_unread {
                    unread_div_rect = Some(div_resp.rect);
                    ui.scroll_to_rect(
                        div_resp.rect.expand2(Vec2::new(0.0, 12.0)),
                        Some(Align::TOP),
                    );
                    scrolled_to_unread = true;
                }
            }
            if show_header {
                if first_idx > 0 {
                    ui.add_space(10.0);
                }
                let header_label = format_timestamp_cluster(first_msg.timestamp);
                ui.vertical_centered(|ui| {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(header_label)
                            .size(11.5)
                            .color(pal.text_muted),
                    );
                    ui.add_space(6.0);
                });
            }

            let bubble_rel_y = ui.cursor().top() - content_top;
            if first_visible_anchor.is_none() && item_rel_y + prev_h > viewport.top() + 1.0 {
                first_visible_anchor = Some((anchor_id.clone(), bubble_rel_y - viewport.top()));
            }
            if matches_anchor {
                resolved_anchor_rel_y = Some(bubble_rel_y);
            }

            match item {
                TimelineItem::Single(idx) => {
                    let msg = &visible_messages[idx];
                    let show_delivery_label = last_outgoing_idx == Some(idx);
                    let is_highlighted = highlight_id == Some(msg.id.as_str());
                    let should_scroll = jump_target.as_deref() == Some(msg.id.as_str());
                    let quote_target_id = resolve_quote_target_cached(
                        &mut state.quoted_targets,
                        &mut msg_id_set,
                        messages,
                        msg,
                    );
                    let enter_t =
                        compute_enter_progress(ctx, &state.message_enter_times, &msg.id, now);

                    if let Some(a) = with_bubble_entrance(
                        ui,
                        ctx,
                        &msg.id,
                        msg.from_me,
                        enter_t,
                        |ui| {
                            render_imessage_bubble(
                                ui,
                                ctx,
                                pal,
                                cache,
                                avatars,
                                msg,
                                is_group,
                                group_prev_same,
                                group_next_same,
                                show_delivery_label,
                                is_highlighted,
                                highlight_alpha,
                                should_scroll,
                                quote_target_id.as_deref(),
                                &mut scrolled_target_rect,
                                &mut state.image_textures,
                                &mut state.failed_images,
                                &mut state.decoding_images,
                                &mut state.media_dims,
                                &state.decoded_tx,
                                &mut state.auto_dl_attempted,
                                &mut auto_dl_budget,
                                &mut queued_reply,
                                &mut queued_edit,
                                &mut queued_forward,
                                &mut queued_info,
                                &mut queued_reactions_modal,
                                &mut queued_sticker_modal,
                                &mut queued_jump,
                                &mut state.inline_video,
                                &mut state.pending_inline_video,
                                &mut state.inline_audio,
                                cmd_tx,
                            )
                        },
                    ) {
                        action = a;
                    }
                    let has_reactions = !msg.reactions.is_empty();
                    ui.add_space(if group_next_same {
                        if has_reactions { 6.0 } else { 3.0 }
                    } else {
                        12.0
                    });
                }
                TimelineItem::Album { start, end } => {
                    let anchor_str = visible_messages[start].id.clone();
                    let album_msgs = &visible_messages[start..end];
                    let show_delivery_label =
                        last_outgoing_idx.is_some_and(|i| i >= start && i < end);
                    let album_enter_id = album_msgs
                        .last()
                        .map(|m| m.id.as_str())
                        .unwrap_or(anchor_str.as_str());
                    let album_enter_t = compute_enter_progress(
                        ctx,
                        &state.message_enter_times,
                        album_enter_id,
                        now,
                    );
                    if let Some(a) = with_bubble_entrance(
                        ui,
                        ctx,
                        album_enter_id,
                        first_msg.from_me,
                        album_enter_t,
                        |ui| {
                            render_media_album_bubble(
                                ui,
                                ctx,
                                pal,
                                cache,
                                avatars,
                                album_msgs,
                                is_group,
                                group_prev_same,
                                group_next_same,
                                show_delivery_label,
                                highlight_id,
                                highlight_alpha,
                                jump_target.as_deref(),
                                &mut scrolled_target_rect,
                                &mut state.image_textures,
                                &mut state.failed_images,
                                &mut state.decoding_images,
                                &state.decoded_tx,
                                &mut state.auto_dl_attempted,
                                &mut auto_dl_budget,
                                &mut queued_reply,
                                &mut queued_forward,
                                &mut queued_info,
                                &mut queued_reactions_modal,
                                cmd_tx,
                            )
                        },
                    ) {
                        action = a;
                    }
                    let album_has_reactions = album_msgs.iter().any(|m| !m.reactions.is_empty());
                    ui.add_space(if group_next_same {
                        if album_has_reactions { 6.0 } else { 3.0 }
                    } else {
                        12.0
                    });
                }
            }

            let measured_h = (ui.cursor().top() - item_start_y).max(1.0);
            if !has_valid_cache || (measured_h - prev_h).abs() > 0.5 {
                if item_rel_y < viewport.top() {
                    above_viewport_delta += measured_h - prev_h;
                }
                state
                    .row_heights
                    .insert(anchor_id.clone(), (content_sig, measured_h));
            }
        }
        let is_typing_active = !state.active_typing.is_empty();
        if is_typing_active {
            state.last_typing_entries = Some((chat_jid.to_string(), state.active_typing.clone()));
        } else if state
            .last_typing_entries
            .as_ref()
            .is_some_and(|(cj, _)| cj != chat_jid)
        {
            state.last_typing_entries = None;
        }
        let typing_anim_id = ui.make_persistent_id(("wa_typing_bubble_vis", chat_jid));
        let typing_t = ctx.animate_bool_with_time_and_easing(
            typing_anim_id,
            is_typing_active,
            0.24,
            egui::emath::easing::cubic_in_out,
        );
        if !is_typing_active && typing_t <= 0.005 {
            state.last_typing_entries = None;
        }
        if typing_t > 0.005
            && let Some(typing_entries) = (!state.active_typing.is_empty())
                .then_some(state.active_typing.as_slice())
                .or_else(|| {
                    state
                        .last_typing_entries
                        .as_ref()
                        .filter(|(cj, _)| cj == chat_jid)
                        .map(|(_, e)| e.as_slice())
                })
        {
            render_typing_indicator_row(
                ui,
                ctx,
                pal,
                cache,
                avatars,
                is_group,
                typing_t,
                typing_entries,
                cmd_tx,
            );
            if typing_t < 0.995 {
                ctx.request_repaint();
            }
        }
        ui.add_space(8.0);
        let (bottom_r, _) = ui.allocate_exact_size(Vec2::splat(1.0), Sense::hover());
        bottom_marker_bottom = Some(bottom_r.bottom());
        if wants_bottom || wants_smooth_bottom || (wants_unread && !scrolled_to_unread) {
            ui.scroll_to_rect(bottom_r, Some(Align::BOTTOM));
        }
    });

    let scrollbar_dragged = ctx.input(|i| {
        i.pointer.primary_down()
            && i.pointer.interact_pos().is_some_and(|p| {
                p.x >= scroll_out.inner_rect.right() - 18.0 && scroll_out.inner_rect.contains(p)
            })
    });
    if scrollbar_dragged {
        state.pending_scroll = None;
    }

    state.last_top_anchor = first_visible_anchor
        .as_ref()
        .map(|(aid, rel_y)| (chat_jid.to_string(), aid.clone(), *rel_y));

    if load_more_clicked {
        let anchor = first_visible_anchor
            .clone()
            .or_else(|| visible_messages.first().map(|m| (m.id.clone(), 40.0)));
        state.pending_prepend_anchor = anchor;
        let prev_start = start_idx;
        state.visible_msg_limit = state.visible_msg_limit.saturating_add(60);
        let new_start = messages.len().saturating_sub(state.visible_msg_limit);
        for m in &messages[new_start..prev_start] {
            state.known_msg_ids.insert(m.id.clone());
        }
        state.pending_scroll = None;
        if ctx.current_pass_index() + 1 < ctx.options(|o| o.max_passes.get()) {
            ctx.request_discard("chat_load_more_expand");
        } else {
            ctx.request_repaint();
        }
    } else if let Some((_, desired_rel_y)) = state.pending_prepend_anchor.clone() {
        state.pending_prepend_anchor = None;
        if let Some(actual_rel_y) = resolved_anchor_rel_y {
            let exact_y = (actual_rel_y - desired_rel_y).max(0.0);
            let cur_y = scroll_out.state.clamped_offset().y;
            if (exact_y - cur_y).abs() > 0.5 {
                state.pending_scroll_offset_fix = Some(exact_y);
                if ctx.current_pass_index() + 1 < ctx.options(|o| o.max_passes.get()) {
                    ctx.request_discard("chat_load_more_anchor");
                } else {
                    ctx.request_repaint();
                }
            }
        }
    }

    if above_viewport_delta.abs() > 0.5
        && !wants_bottom
        && !wants_unread
        && !wants_smooth_bottom
        && jump_target.is_none()
        && !scrollbar_dragged
        && !load_more_clicked
        && !resolving_prepend_anchor
    {
        state.pending_scroll_offset_fix =
            Some((scroll_out.state.clamped_offset().y + above_viewport_delta).max(0.0));
        if ctx.current_pass_index() + 1 < ctx.options(|o| o.max_passes.get()) {
            ctx.request_discard("chat_scroll_anchor");
        } else {
            ctx.request_repaint();
        }
    }

    let dist_from_bottom = (scroll_out.content_size.y
        - scroll_out.inner_rect.height()
        - scroll_out.state.clamped_offset().y)
        .max(0.0);

    let unread_misaligned = wants_unread
        && scrolled_to_unread
        && unread_div_rect
            .is_some_and(|r| (r.top() - scroll_out.inner_rect.top()).abs() > 24.0);
    let bottom_misaligned = wants_bottom
        && (dist_from_bottom > 2.0
            || bottom_marker_bottom
                .is_some_and(|b| b > scroll_out.inner_rect.bottom() + 2.0));
    let need_discard = ctx.current_pass_index() + 1 < ctx.options(|o| o.max_passes.get())
        && (bottom_misaligned || unread_misaligned);
    if need_discard {
        ctx.request_discard("chat_scroll_snap");
    }

    if wants_smooth_bottom {
        if dist_from_bottom <= 1.5 {
            state.pending_scroll = None;
        } else {
            ctx.request_repaint();
        }
    } else if !need_discard && !bottom_misaligned && !unread_misaligned && state.pending_scroll.is_some() {
        state.pending_scroll = None;
    } else if !need_discard && let Some(target) = state.pending_scroll {
        let next = match target {
            ChatScrollTarget::Bottom { frames_left } if frames_left > 1 => {
                Some(ChatScrollTarget::Bottom {
                    frames_left: frames_left - 1,
                })
            }
            ChatScrollTarget::Unread { frames_left } if frames_left > 1 => {
                Some(ChatScrollTarget::Unread {
                    frames_left: frames_left - 1,
                })
            }
            _ => None,
        };
        state.pending_scroll = next;
        if next.is_some() {
            ctx.request_repaint();
        }
    }

    state.scrolled_up = dist_from_bottom > 140.0;
    let show_fab = state.scrolled_up
        && !wants_bottom
        && !wants_smooth_bottom
        && !state.has_blocking_modal()
        && scroll_out.inner_rect.width() > 60.0;
    let fab_t = ctx.animate_bool_with_time_and_easing(
        ui.make_persistent_id("wa_scroll_fab_vis"),
        show_fab,
        0.18,
        egui::emath::easing::cubic_out,
    );
    if fab_t > 0.02 && scroll_out.inner_rect.width() > 60.0 {
        let shadow = egui::epaint::Shadow {
            offset: [0, 3],
            blur: 10,
            spread: 0,
            color: Color32::from_rgba_unmultiplied(0, 0, 0, (36.0 * fab_t).round() as u8),
        };
        let fab_slide_y = (1.0 - fab_t) * 10.0;
        let fab_r = 17.0 * (0.86 + 0.14 * fab_t);
        egui::Area::new(ui.make_persistent_id("wa_scroll_to_bottom_btn"))
            .order(egui::Order::Foreground)
            .interactable(show_fab)
            .pivot(egui::Align2::RIGHT_BOTTOM)
            .fixed_pos(pos2(
                scroll_out.inner_rect.right() - 14.0,
                scroll_out.inner_rect.bottom() - 12.0 + fab_slide_y,
            ))
            .show(ctx, |ui| {
                let (btn_r, btn_resp) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::click());
                let btn_resp = btn_resp
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text("Scroll to bottom");
                let hov = ctx.animate_bool_responsive(btn_resp.id.with("hov"), btn_resp.hovered());
                let fill = lerp_color(pal.bg_surface, pal.bg_hover, hov);
                ui.painter().add(shadow.as_shape(btn_r, CornerRadius::same(17)));
                ui.painter().circle_filled(
                    btn_r.center(),
                    fab_r,
                    lerp_color(Color32::TRANSPARENT, fill, fab_t),
                );
                ui.painter().circle_stroke(
                    btn_r.center(),
                    fab_r,
                    Stroke::new(
                        1.0,
                        lerp_color(Color32::TRANSPARENT, pal.border_interactive, fab_t),
                    ),
                );
                paint_chevron_down(
                    ui.painter(),
                    btn_r.center(),
                    13.0,
                    lerp_color(Color32::TRANSPARENT, pal.text_primary, fab_t),
                );
                if btn_resp.clicked() {
                    state.request_smooth_scroll_bottom();
                    ctx.request_repaint();
                }
            });
    }

    if let Some(target_rect) = scrolled_target_rect {
        let needs_settle = limit_just_expanded
            || above_viewport_delta.abs() > 1.0
            || target_rect.bottom() < scroll_out.inner_rect.top() + 8.0
            || target_rect.top() > scroll_out.inner_rect.bottom() - 8.0;
        if needs_settle && state.jump_settle_retries < 4 {
            state.jump_settle_retries += 1;
            if ctx.current_pass_index() + 1 < ctx.options(|o| o.max_passes.get()) {
                ctx.request_discard("chat_jump_settle");
            } else {
                ctx.request_repaint();
            }
        } else {
            if let Some(tid) = jump_target.as_deref()
                && state.jump_highlight.as_ref().map(|(id, _)| id.as_str()) != Some(tid)
            {
                state.jump_highlight = Some((tid.to_string(), now + 1.8));
                ctx.request_repaint();
            }
            state.jump_to_msg_id = None;
            state.jump_settle_retries = 0;
        }
    } else if jump_target.is_some() {
        state.jump_to_msg_id = None;
        state.jump_settle_retries = 0;
    }
    if let Some(target_id) = queued_jump {
        state.jump_to_msg_id = Some(target_id.clone());
        state.jump_settle_retries = 0;
        state.jump_highlight = Some((target_id, now + 1.8));
        ctx.request_repaint();
    }
    if let Some(rep) = queued_reply {
        state.replying_to = Some(rep);
        state.editing_msg = None;
        state.composer_focus_requested = true;
    }
    if let Some((mid, orig)) = queued_edit {
        state.editing_msg = Some((mid, orig.clone()));
        state.draft = orig;
        state.replying_to = None;
        state.composer_focus_requested = true;
    }
    if let Some(fwd) = queued_forward {
        state.forward_msg = Some(fwd);
        state.forward_search.clear();
    }
    if let Some(info_m) = queued_info {
        state.message_info_modal = Some(info_m);
    }
    if let Some(rm) = queued_reactions_modal {
        state.reaction_details_modal = Some(rm);
    }
    if let Some(stk_m) = queued_sticker_modal {
        state.sticker_action_modal = Some(stk_m);
    }

    action
}

fn try_os_clipboard_paste(
    state: &mut ChatViewState,
    media_dir: &Path,
    now: std::time::Instant,
    cooldown_ms: u64,
) {
    if state
        .last_paste_handled_at
        .is_none_or(|t| t.elapsed() >= std::time::Duration::from_millis(cooldown_ms))
    {
        let paths = crate::clipboard::read_clipboard_images_or_files(media_dir);
        if !paths.is_empty() {
            for p in paths {
                state.pending_attachments.push((p, false));
            }
            state.show_attach_menu = false;
            state.last_paste_handled_at = Some(now);
            state.composer_focus_requested = true;
        }
    }
}

fn is_same_burst(prev: &ChatMessage, cur: &ChatMessage) -> bool {
    prev.from_me == cur.from_me
        && prev.sender_jid == cur.sender_jid
        && (cur.timestamp - prev.timestamp).abs() <= 180
}

pub struct InlineVideoNotePlayer {
    pub chat_jid: String,
    pub msg_id: String,
    pub player: VideoPlayerHandle,
}

#[derive(Debug, Clone)]
pub struct PollModalState {
    pub question: String,
    pub options: Vec<String>,
    pub allow_multiple: bool,
    pub error: Option<String>,
}

impl Default for PollModalState {
    fn default() -> Self {
        Self {
            question: String::new(),
            options: vec![String::new(), String::new()],
            allow_multiple: false,
            error: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ReactionDetailsModal {
    pub chat_jid: String,
    pub msg_id: String,
    pub msg_sender_jid: String,
    pub msg_from_me: bool,
    pub is_album: bool,
    pub reactions: Vec<(String, String)>,
    pub selected_emoji: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ContactModalState {
    pub search: String,
    pub selected: Vec<(String, String)>,
    pub cached_candidates: Option<(String, u64, Vec<(String, String)>)>,
}

fn paint_resend_icon_button(ui: &mut egui::Ui, pal: &WaPalette, err: &str) -> bool {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let fill = if resp.hovered() {
        pal.danger.gamma_multiply(0.24)
    } else {
        pal.danger.gamma_multiply(0.13)
    };
    ui.painter().circle_filled(rect.center(), 10.5, fill);
    ui.painter().circle_stroke(
        rect.center(),
        10.5,
        Stroke::new(1.0, pal.danger.gamma_multiply(0.55)),
    );
    paint_sync_icon(ui.painter(), rect.center(), 11.5, pal.danger);
    let clicked = resp.clicked();
    let tip = if err.trim().is_empty() {
        "Resend".to_string()
    } else {
        format!("Resend: {err}")
    };
    resp.on_hover_text(tip);
    clicked
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TimelineItem {
    Single(usize),
    Album { start: usize, end: usize },
}

fn is_album_candidate(msg: &ChatMessage) -> bool {
    !msg.deleted
        && msg.quoted_preview.is_none()
        && msg.media.as_ref().is_some_and(|m| {
            !m.view_once
                && !m.is_video_note()
                && matches!(m.kind, MediaKind::Image | MediaKind::Video)
        })
}

fn message_caption(msg: &ChatMessage) -> Option<&str> {
    let t = msg.text.trim();
    if !t.is_empty() {
        return Some(t);
    }
    msg.media
        .as_ref()
        .and_then(|m| m.caption.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

pub(crate) fn group_visible_messages(
    visible_messages: &[ChatMessage],
    unread_divider_idx: Option<usize>,
) -> Vec<TimelineItem> {
    let utc_offset_secs = chrono::Local::now().offset().local_minus_utc() as i64;
    let day_bucket = |ts: i64| ts.saturating_add(utc_offset_secs).div_euclid(86_400);
    let mut items = Vec::new();
    let mut i = 0usize;
    while i < visible_messages.len() {
        if is_album_candidate(&visible_messages[i]) {
            let start = i;
            let mut end = i + 1;
            let mut has_caption = message_caption(&visible_messages[start]).is_some();
            while end < visible_messages.len() {
                if unread_divider_idx == Some(end) {
                    break;
                }
                let prev = &visible_messages[end - 1];
                let cur = &visible_messages[end];
                if !is_album_candidate(cur)
                    || prev.from_me != cur.from_me
                    || prev.sender_jid != cur.sender_jid
                    || day_bucket(prev.timestamp) != day_bucket(cur.timestamp)
                    || (cur.timestamp - prev.timestamp).abs() > 180
                {
                    break;
                }
                let cur_has_cap = message_caption(cur).is_some();
                if has_caption && cur_has_cap {
                    break;
                }
                if cur_has_cap {
                    has_caption = true;
                }
                end += 1;
            }
            if end - start >= 2 {
                items.push(TimelineItem::Album { start, end });
                i = end;
                continue;
            }
        }
        items.push(TimelineItem::Single(i));
        i += 1;
    }
    items
}

fn timeline_item_content_sig(
    item: TimelineItem,
    visible_messages: &[ChatMessage],
    has_unread_div: bool,
    show_header: bool,
    group_prev_same: bool,
    group_next_same: bool,
    show_delivery_label: bool,
) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    has_unread_div.hash(&mut h);
    show_header.hash(&mut h);
    group_prev_same.hash(&mut h);
    group_next_same.hash(&mut h);
    show_delivery_label.hash(&mut h);
    let slice = match item {
        TimelineItem::Single(idx) => {
            0u8.hash(&mut h);
            &visible_messages[idx..=idx]
        }
        TimelineItem::Album { start, end } => {
            2u8.hash(&mut h);
            (end - start).hash(&mut h);
            &visible_messages[start..end]
        }
    };
    for m in slice {
        m.id.hash(&mut h);
        m.deleted.hash(&mut h);
        m.edited.hash(&mut h);
        m.text.len().hash(&mut h);
        m.reactions.len().hash(&mut h);
        m.quoted_msg_id.is_some().hash(&mut h);
        m.quoted_preview.as_deref().map(str::len).hash(&mut h);
        m.forwarding_score.hash(&mut h);
        if let Some(p) = &m.poll {
            p.options.len().hash(&mut h);
            let total_votes: usize = p.votes.values().map(|voters| voters.len()).sum();
            total_votes.hash(&mut h);
        }
        if let Some(med) = &m.media {
            (med.kind as u8).hash(&mut h);
            med.local_path.is_some().hash(&mut h);
            med.thumbnail_path.is_some().hash(&mut h);
            med.downloading.hash(&mut h);
            med.width.hash(&mut h);
            med.height.hash(&mut h);
            med.view_once.hash(&mut h);
            med.view_once_opened.hash(&mut h);
        }
    }
    h.finish()
}

fn estimate_single_bubble_height(
    msg: &ChatMessage,
    is_group: bool,
    group_prev_same: bool,
    show_delivery_label: bool,
    avail_w: f32,
) -> f32 {
    let max_w = compute_max_bubble_width(avail_w);
    let mut h = 0.0_f32;
    if is_group && !msg.from_me && !group_prev_same {
        h += 16.0;
    }
    if msg.deleted {
        h += 36.0;
    } else {
        h += 18.0; // vertical bubble padding
        if msg.is_forwarded() {
            h += 18.0;
        }
        if msg.quoted_preview.is_some() {
            h += 42.0;
        }
        if let Some(med) = &msg.media {
            if med.view_once {
                h += 34.0;
            } else {
                let card_w = max_w.min(256.0).max(160.0);
                let card_h = match med.kind {
                    MediaKind::Image => {
                        if let (Some(w), Some(d_h)) = (med.width, med.height)
                            && w > 0
                            && d_h > 0
                        {
                            fit_media_card_size(w as f32, d_h as f32, card_w).y
                        } else {
                            (card_w * 0.75).round()
                        }
                    }
                    MediaKind::Video => {
                        if med.is_video_note() {
                            212.0
                        } else if let (Some(w), Some(d_h)) = (med.width, med.height)
                            && w > 0
                            && d_h > 0
                        {
                            fit_media_card_size(w as f32, d_h as f32, card_w).y
                        } else {
                            154.0
                        }
                    }
                    MediaKind::Sticker => {
                        if med.local_path.is_some() { 150.0 } else { 112.0 }
                    }
                    MediaKind::Audio => 40.0,
                    MediaKind::Document => {
                        if med.thumbnail_path.is_some() {
                            174.0
                        } else {
                            62.0
                        }
                    }
                };
                h += card_h + 6.0;
            }
        }
        if !msg.text.is_empty() {
            let chars_per_line = ((max_w - 26.0) / 7.2).max(16.0);
            let lines: f32 = msg
                .text
                .split('\n')
                .take(32)
                .map(|line| ((line.len() as f32) / chars_per_line).ceil().max(1.0))
                .sum();
            let extra_lines = if msg.text.len() > 2000 {
                ((msg.text.len() - 2000) as f32 / chars_per_line).ceil()
            } else {
                0.0
            };
            h += (lines + extra_lines).max(1.0) * 18.0;
        }
        if let Some(p) = &msg.poll {
            h += 68.0 + (p.options.len() as f32) * 30.0;
        }
    }
    if !msg.reactions.is_empty() {
        h += 24.0;
    }
    if show_delivery_label {
        h += 16.0;
    }
    h.max(36.0)
}

#[allow(clippy::too_many_arguments)]
fn estimate_prepend_anchor_scroll_y(
    timeline: &[TimelineItem],
    visible_messages: &[ChatMessage],
    anchor_id: &str,
    desired_rel_y: f32,
    top_banner_h: f32,
    is_group: bool,
    unread_divider_info: Option<(usize, u32)>,
    last_outgoing_idx: Option<usize>,
    local_utc_offset_secs: i64,
    chat_avail_w: f32,
    row_heights: &HashMap<String, (u64, f32)>,
) -> Option<f32> {
    let day_bucket = |ts: i64| ts.saturating_add(local_utc_offset_secs).div_euclid(86_400);
    let mut last_cluster_ts: Option<i64> = None;
    let mut y = top_banner_h;
    for &item in timeline {
        let (first_idx, last_idx) = match item {
            TimelineItem::Single(idx) => (idx, idx),
            TimelineItem::Album { start, end } => (start, end - 1),
        };
        let first_msg = &visible_messages[first_idx];
        let is_target = match item {
            TimelineItem::Single(idx) => visible_messages[idx].id == anchor_id,
            TimelineItem::Album { start, end } => {
                visible_messages[start..end].iter().any(|m| m.id == anchor_id)
            }
        };
        let has_unread_div = unread_divider_info.is_some_and(|(div_idx, _)| div_idx == first_idx);
        let show_header = match last_cluster_ts {
            None => true,
            Some(prev_ts) => {
                (first_msg.timestamp - prev_ts).abs() > 900
                    || day_bucket(prev_ts) != day_bucket(first_msg.timestamp)
            }
        };
        if is_target {
            let header_h = if has_unread_div { 34.0 } else { 0.0 }
                + if show_header {
                    if first_idx > 0 { 36.0 } else { 26.0 }
                } else {
                    0.0
                };
            return Some((y + header_h - desired_rel_y).max(0.0));
        }
        if show_header {
            last_cluster_ts = Some(first_msg.timestamp);
        }
        let group_prev_same =
            !show_header && first_idx > 0 && is_same_burst(&visible_messages[first_idx - 1], first_msg);
        let group_next_same = last_idx + 1 < visible_messages.len()
            && is_same_burst(&visible_messages[last_idx], &visible_messages[last_idx + 1])
            && (visible_messages[last_idx + 1].timestamp - visible_messages[last_idx].timestamp)
                .abs()
                <= 900;
        let item_show_delivery = match item {
            TimelineItem::Single(idx) => last_outgoing_idx == Some(idx),
            TimelineItem::Album { start, end } => {
                last_outgoing_idx.is_some_and(|i| i >= start && i < end)
            }
        };
        let sig = timeline_item_content_sig(
            item,
            visible_messages,
            has_unread_div,
            show_header,
            group_prev_same,
            group_next_same,
            item_show_delivery,
        );
        let item_h = row_heights
            .get(&first_msg.id)
            .filter(|(s, _)| *s == sig)
            .map(|(_, h)| *h)
            .unwrap_or_else(|| {
                estimate_timeline_item_height(
                    item,
                    visible_messages,
                    is_group,
                    has_unread_div,
                    show_header,
                    first_idx,
                    group_prev_same,
                    group_next_same,
                    item_show_delivery,
                    chat_avail_w,
                )
            });
        y += item_h;
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn estimate_timeline_item_height(
    item: TimelineItem,
    visible_messages: &[ChatMessage],
    is_group: bool,
    has_unread_div: bool,
    show_header: bool,
    first_idx: usize,
    group_prev_same: bool,
    group_next_same: bool,
    show_delivery_label: bool,
    avail_w: f32,
) -> f32 {
    let mut h = 0.0_f32;
    if has_unread_div {
        h += 34.0;
    }
    if show_header {
        if first_idx > 0 {
            h += 10.0;
        }
        h += 26.0;
    }
    let has_reactions = match item {
        TimelineItem::Single(idx) => {
            let m = &visible_messages[idx];
            h += estimate_single_bubble_height(
                m,
                is_group,
                group_prev_same,
                show_delivery_label,
                avail_w,
            );
            !m.reactions.is_empty()
        }
        TimelineItem::Album { start, end } => {
            let album_msgs = &visible_messages[start..end];
            let first = &visible_messages[start];
            if is_group && !first.from_me && !group_prev_same {
                h += 16.0;
            }
            let album_w = compute_max_bubble_width(avail_w).min(276.0).max(180.0);
            let grid_h = compute_album_tile_rects(Pos2::ZERO, album_w, album_msgs.len())
                .iter()
                .map(|(r, _)| r.bottom())
                .fold(0.0_f32, f32::max);
            h += grid_h + 26.0;
            if album_msgs.iter().any(|m| message_caption(m).is_some()) {
                h += 28.0;
            }
            if show_delivery_label {
                h += 16.0;
            }
            if album_msgs.iter().any(|m| !m.reactions.is_empty()) {
                h += 24.0;
                true
            } else {
                false
            }
        }
    };
    h += if group_next_same {
        if has_reactions { 6.0 } else { 3.0 }
    } else {
        12.0
    };
    h.max(36.0)
}

fn resolve_quote_target_cached<'a>(
    quoted_targets: &mut HashMap<String, Option<String>>,
    msg_id_set: &mut Option<HashSet<&'a str>>,
    messages: &'a [ChatMessage],
    msg: &ChatMessage,
) -> Option<String> {
    msg.quoted_preview.as_ref()?;
    if let Some(cached) = quoted_targets.get(&msg.id) {
        return cached.clone();
    }
    let resolved = if let Some(qid) = msg.quoted_msg_id.as_deref() {
        let set = msg_id_set.get_or_insert_with(|| {
            messages.iter().map(|m| m.id.as_str()).collect()
        });
        if set.contains(qid) {
            Some(qid.to_string())
        } else {
            resolve_quoted_target_id(messages, msg)
        }
    } else {
        resolve_quoted_target_id(messages, msg)
    };
    quoted_targets.insert(msg.id.clone(), resolved.clone());
    resolved
}

pub(crate) fn compute_album_tile_rects(
    origin: Pos2,
    album_w: f32,
    count: usize,
) -> Vec<(Rect, CornerRadius)> {
    let gap = 3.0;
    let half_w = ((album_w - gap) * 0.5).max(40.0);
    if count <= 2 {
        let h = (half_w * 1.15).round();
        let left = Rect::from_min_size(origin, Vec2::new(half_w, h));
        let right = Rect::from_min_size(pos2(origin.x + half_w + gap, origin.y), Vec2::new(half_w, h));
        return vec![
            (left, CornerRadius { nw: 12, sw: 12, ne: 2, se: 2 }),
            (right, CornerRadius { nw: 2, sw: 2, ne: 12, se: 12 }),
        ];
    }
    if count == 3 {
        let top_h = (half_w * 1.05).round();
        let row2_y = origin.y + top_h + gap;
        let top = Rect::from_min_size(origin, Vec2::new(album_w, top_h));
        let bl = Rect::from_min_size(pos2(origin.x, row2_y), Vec2::splat(half_w));
        let br = Rect::from_min_size(pos2(origin.x + half_w + gap, row2_y), Vec2::splat(half_w));
        return vec![
            (top, CornerRadius { nw: 12, ne: 12, sw: 2, se: 2 }),
            (bl, CornerRadius { nw: 2, ne: 2, sw: 12, se: 2 }),
            (br, CornerRadius { nw: 2, ne: 2, sw: 2, se: 12 }),
        ];
    }
    let row2_y = origin.y + half_w + gap;
    let col2_x = origin.x + half_w + gap;
    vec![
        (
            Rect::from_min_size(origin, Vec2::splat(half_w)),
            CornerRadius { nw: 12, ne: 2, sw: 2, se: 2 },
        ),
        (
            Rect::from_min_size(pos2(col2_x, origin.y), Vec2::splat(half_w)),
            CornerRadius { nw: 2, ne: 12, sw: 2, se: 2 },
        ),
        (
            Rect::from_min_size(pos2(origin.x, row2_y), Vec2::splat(half_w)),
            CornerRadius { nw: 2, ne: 2, sw: 12, se: 2 },
        ),
        (
            Rect::from_min_size(pos2(col2_x, row2_y), Vec2::splat(half_w)),
            CornerRadius { nw: 2, ne: 2, sw: 2, se: 12 },
        ),
    ]
}

fn format_album_summary(album_msgs: &[ChatMessage]) -> String {
    let mut photos = 0usize;
    let mut videos = 0usize;
    for m in album_msgs {
        if let Some(med) = &m.media {
            match med.kind {
                MediaKind::Image => photos += 1,
                MediaKind::Video => videos += 1,
                _ => {}
            }
        }
    }
    match (photos, videos) {
        (p, 0) => format!("{p} photos"),
        (0, v) => format!("{v} videos"),
        (p, v) => format!("{p} photos, {v} videos"),
    }
}

#[allow(clippy::too_many_arguments)]
fn attach_album_tile_context_menu(
    resp: &egui::Response,
    ctx: &egui::Context,
    cache: &UiCache,
    msg: &ChatMessage,
    album_ids: &[String],
    undownloaded_ids: &[String],
    out_action: &mut Option<ChatAction>,
    queued_reply: &mut Option<ReplyContext>,
    queued_forward: &mut Option<ChatMessage>,
    queued_info: &mut Option<ChatMessage>,
    cmd_tx: &UnboundedSender<UiCommand>,
) {
    resp.container_context_menu(|ui| {
        if ui
            .button(format!("View Album Grid ({} items)", album_ids.len()))
            .clicked()
        {
            *out_action = Some(ChatAction::OpenAlbumLightbox {
                chat_jid: msg.chat_jid.clone(),
                msg_id: msg.id.clone(),
                album_ids: album_ids.to_vec(),
                grid_mode: true,
            });
            ui.close();
        }
        if !undownloaded_ids.is_empty()
            && ui
                .button(format!("Download All ({})", undownloaded_ids.len()))
                .clicked()
        {
            *out_action = Some(ChatAction::DownloadAlbum {
                chat_jid: msg.chat_jid.clone(),
                msg_ids: undownloaded_ids.to_vec(),
            });
            ui.close();
        }
        ui.separator();

        if ui.button("Reply to This Item").clicked() {
            let preview = message_caption(msg)
                .map(ToString::to_string)
                .or_else(|| msg.media.as_ref().map(|m| format!("[{}]", m.kind.label())))
                .unwrap_or_else(|| "Media".to_string());
            *queued_reply = Some(ReplyContext {
                msg_id: msg.id.clone(),
                sender_jid: msg.sender_jid.clone(),
                text: preview,
                from_me: msg.from_me,
                remote_chat_jid: None,
                remote_chat_name: None,
            });
            ui.close();
        }
        if ui.button("Forward This Item...").clicked() {
            *queued_forward = Some(msg.clone());
            ui.close();
        }
        let star_lbl = if msg.starred {
            "Unstar This Item"
        } else {
            "Star This Item"
        };
        if ui.button(star_lbl).clicked() {
            *out_action = Some(ChatAction::ToggleStar {
                chat_jid: msg.chat_jid.clone(),
                msg_id: msg.id.clone(),
                sender_jid: msg.sender_jid.clone(),
                from_me: msg.from_me,
            });
            ui.close();
        }
        if ui.button("Message Info").clicked() {
            *queued_info = Some(msg.clone());
            ui.close();
        }
        let _ = cache;
        if let Some(media) = &msg.media {
            if media.kind == MediaKind::Image
                && (media.local_path.is_some() || media.can_download())
                && ui.button("Copy Photo").clicked()
            {
                *out_action = Some(ChatAction::CopyPhoto {
                    chat_jid: msg.chat_jid.clone(),
                    msg_id: msg.id.clone(),
                });
                ui.close();
            }
            if media.local_path.is_some() || media.can_download() {
                if ui.button("Save to Folder").clicked() {
                    *out_action = Some(ChatAction::SaveMedia {
                        chat_jid: msg.chat_jid.clone(),
                        msg_id: msg.id.clone(),
                        pick_location: false,
                    });
                    ui.close();
                }
                if ui.button("Save As...").clicked() {
                    *out_action = Some(ChatAction::SaveMedia {
                        chat_jid: msg.chat_jid.clone(),
                        msg_id: msg.id.clone(),
                        pick_location: true,
                    });
                    ui.close();
                }
            }
            if let Some(local) = &media.local_path {
                if media.kind == MediaKind::Video {
                    if ui.button("Play Video").clicked() {
                        *out_action = Some(ChatAction::OpenMediaLightbox {
                            chat_jid: msg.chat_jid.clone(),
                            msg_id: msg.id.clone(),
                            auto_open_video: true,
                        });
                        ui.close();
                    }
                } else if ui.button(format!("Open {}", media.kind.label())).clicked() {
                    open_file_in_os(local);
                    ui.close();
                }
            } else if media.can_download()
                && !media.downloading
                && ui.button(format!("Download {}", media.kind.label())).clicked()
            {
                let _ = cmd_tx.send(UiCommand::DownloadMedia {
                    chat_jid: msg.chat_jid.clone(),
                    msg_id: msg.id.clone(),
                    sender_jid: msg.sender_jid.clone(),
                    from_me: msg.from_me,
                    media: media.clone(),
                    silent: false,
                });
                *out_action = Some(ChatAction::StartDownload {
                    chat_jid: msg.chat_jid.clone(),
                    msg_id: msg.id.clone(),
                });
                ui.close();
            }
        }
        if let Some(cap) = message_caption(msg)
            && ui.button("Copy Caption").clicked()
        {
            ctx.copy_text(cap.to_string());
            ui.close();
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn render_media_album_bubble(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    pal: &WaPalette,
    cache: &UiCache,
    avatars: &mut AvatarCache,
    album_msgs: &[ChatMessage],
    is_group: bool,
    prev_same: bool,
    next_same: bool,
    show_delivery_label: bool,
    highlight_id: Option<&str>,
    highlight_alpha: f32,
    jump_target: Option<&str>,
    scrolled_target_rect: &mut Option<Rect>,
    textures: &mut HashMap<PathBuf, TextureHandle>,
    failed_images: &mut HashSet<PathBuf>,
    decoding_images: &mut HashSet<PathBuf>,
    decoded_tx: &std::sync::mpsc::Sender<DecodedImage>,
    auto_dl_attempted: &mut HashSet<String>,
    auto_dl_budget: &mut usize,
    queued_reply: &mut Option<ReplyContext>,
    queued_forward: &mut Option<ChatMessage>,
    queued_info: &mut Option<ChatMessage>,
    queued_reactions_modal: &mut Option<ReactionDetailsModal>,
    cmd_tx: &UnboundedSender<UiCommand>,
) -> Option<ChatAction> {
    let first = album_msgs.first()?;
    let last = album_msgs.last()?;
    let mut action: Option<ChatAction> = None;
    let is_first_in_burst = !prev_same;
    let is_last_in_burst = !next_same;
    let avail_w = ui.available_width();
    let max_bubble_w = compute_max_bubble_width(avail_w);
    let album_w = max_bubble_w
        .min(264.0)
        .max(140.0)
        .min((avail_w - 36.0).max(140.0));

    let row_x_min = ui.max_rect().left();
    let row_x_max = ui.max_rect().right();
    let any_highlighted = highlight_id.is_some_and(|hid| album_msgs.iter().any(|m| m.id == hid));
    let from_me = first.from_me;
    let bubble_style = cache.prefs.bubble_style;
    let bubble_vis = crate::ui::bubble_style::resolve_bubble_visual(bubble_style, pal, from_me);
    let corner_r = bubble_vis.corner_radius;
    let radius = if from_me {
        CornerRadius {
            nw: corner_r,
            sw: corner_r,
            ne: if is_first_in_burst { corner_r } else { 5 },
            se: if is_last_in_burst { corner_r } else { 5 },
        }
    } else {
        CornerRadius {
            ne: corner_r,
            se: corner_r,
            nw: if is_first_in_burst { corner_r } else { 5 },
            sw: if is_last_in_burst { corner_r } else { 5 },
        }
    };
    let base_bubble_bg = bubble_vis.bg;
    let bubble_bg = tint_highlighted_bubble_bg(
        base_bubble_bg,
        pal,
        from_me,
        if any_highlighted { highlight_alpha } else { 0.0 },
    );
    let meta_color = bubble_vis.meta;

    let album_ids: Vec<String> = album_msgs.iter().map(|m| m.id.clone()).collect();
    let mut downloaded_cnt = 0usize;
    let mut downloading_cnt = 0usize;
    let mut undownloaded_ids = Vec::new();
    for m in album_msgs {
        if let Some(med) = &m.media {
            if med.local_path.is_some() {
                downloaded_cnt += 1;
            } else if med.downloading {
                downloading_cnt += 1;
            } else if med.can_download() {
                undownloaded_ids.push(m.id.clone());
            }
        }
    }
    let shared_caption = album_msgs
        .iter()
        .find_map(|m| message_caption(m).map(ToString::to_string));
    let combined_reactions: Vec<(String, String)> = album_msgs
        .iter()
        .flat_map(|m| m.reactions.iter().cloned())
        .collect();
    let any_starred = album_msgs.iter().any(|m| m.starred);
    let album_fwd_score = album_msgs.iter().map(|m| m.forwarding_score).max().unwrap_or(0);
    let should_scroll = jump_target.is_some_and(|jid| album_msgs.iter().any(|m| m.id == jid));
    let hl_slots = (any_highlighted && highlight_alpha > 0.01).then(|| {
        (
            ui.painter().add(egui::Shape::Noop),
            ui.painter().add(egui::Shape::Noop),
        )
    });
    let mut auto_dl_started = Vec::new();

    let mut render_album_contents = |ui: &mut egui::Ui, action: &mut Option<ChatAction>| {
        if album_fwd_score > 0 {
            render_forwarded_header(ui, album_fwd_score >= 5, meta_color, true);
        }
        let preview_specs = compute_album_tile_rects(Pos2::ZERO, album_w, album_msgs.len());
        let total_grid_h = preview_specs
            .iter()
            .map(|(r, _)| r.bottom())
            .fold(0.0_f32, f32::max);
        let (grid_origin_rect, _) =
            ui.allocate_exact_size(Vec2::new(album_w, total_grid_h), Sense::hover());
        let tile_specs =
            compute_album_tile_rects(grid_origin_rect.min, album_w, album_msgs.len());
        let media_border = media_card_border_color(pal);
        let overflow_count = album_msgs.len().saturating_sub(4);

        for (t_idx, (tile_rect, tile_radius)) in tile_specs.into_iter().enumerate() {
            let Some(m) = album_msgs.get(t_idx) else {
                continue;
            };
            let Some(media) = m.media.as_ref() else {
                continue;
            };
            let is_overflow_tile = t_idx == 3 && overflow_count > 0;
            let tile_resp = ui.interact(
                tile_rect,
                ui.make_persistent_id(("wa_album_tile", &m.id)),
                Sense::click(),
            );

            let tex_path = if media.kind == MediaKind::Image {
                media
                    .local_path
                    .as_deref()
                    .or(media.thumbnail_path.as_deref())
            } else {
                media.thumbnail_path.as_deref()
            };
            if let Some(p) = tex_path {
                if ui.is_rect_visible(tile_rect)
                    && let Some(tex) = load_image_texture(
                        ctx,
                        p,
                        textures,
                        failed_images,
                        Some((decoding_images, decoded_tx)),
                    )
                {
                    let uv = compute_cover_uv(tex.resolution_vec2(), tile_rect.size());
                    let tint = image_fade_tint(ui, p, true);
                    egui::Image::new((tex.id(), tile_rect.size()))
                        .uv(uv)
                        .tint(tint)
                        .corner_radius(tile_radius)
                        .paint_at(ui, tile_rect);
                } else if let Some(tex) = textures.get(p) {
                    let uv = compute_cover_uv(tex.resolution_vec2(), tile_rect.size());
                    let tint = image_fade_tint(ui, p, true);
                    egui::Image::new((tex.id(), tile_rect.size()))
                        .uv(uv)
                        .tint(tint)
                        .corner_radius(tile_radius)
                        .paint_at(ui, tile_rect);
                } else {
                    let _ = image_fade_tint(ui, p, false);
                    ui.painter()
                        .rect_filled(tile_rect, tile_radius, pal.bg_elevated);
                    paint_photo_icon(
                        ui.painter(),
                        tile_rect.center(),
                        28.0,
                        pal.text_muted,
                    );
                }
            } else {
                ui.painter()
                    .rect_filled(tile_rect, tile_radius, pal.bg_elevated);
                paint_photo_icon(
                    ui.painter(),
                    tile_rect.center(),
                    28.0,
                    pal.text_muted,
                );
            }

            if media.local_path.is_none()
                && !media.downloading
                && media.can_download()
                && cache.prefs.auto_download.allows_media_kind(media.kind)
                && media.file_length <= 6 * 1024 * 1024
                && *auto_dl_budget > 0
                && ui.is_rect_visible(tile_rect)
                && !auto_dl_attempted.contains(&m.id)
            {
                *auto_dl_budget -= 1;
                auto_dl_started.push(m.id.clone());
            }

            ui.painter().rect_stroke(
                tile_rect,
                tile_radius,
                Stroke::new(1.0, media_border),
                egui::StrokeKind::Inside,
            );

            if !is_overflow_tile {
                if media.kind == MediaKind::Video {
                    ui.painter().circle_filled(
                        tile_rect.center(),
                        16.0,
                        Color32::from_rgba_unmultiplied(0, 0, 0, 170),
                    );
                    paint_play_icon(ui.painter(), tile_rect.center(), 15.0, Color32::WHITE);
                } else if media.downloading {
                    let sr = Rect::from_center_size(tile_rect.center(), Vec2::splat(22.0));
                    ui.scope_builder(UiBuilder::new().max_rect(sr), |ui| {
                        ui.spinner();
                    });
                } else if media.local_path.is_none() && media.can_download() {
                    ui.painter().circle_filled(
                        tile_rect.center(),
                        14.0,
                        Color32::from_rgba_unmultiplied(0, 0, 0, 155),
                    );
                    paint_download_icon(ui.painter(), tile_rect.center(), 14.0, Color32::WHITE);
                }
            } else {
                ui.painter().rect_filled(
                    tile_rect,
                    tile_radius,
                    Color32::from_rgba_unmultiplied(10, 12, 16, 178),
                );
                paint_ink_centered_text(
                    ui.painter(),
                    tile_rect.center(),
                    &format!("+{overflow_count}"),
                    FontId::proportional(23.0),
                    Color32::WHITE,
                );
            }

            if highlight_id == Some(m.id.as_str()) {
                ui.painter().rect_stroke(
                    tile_rect,
                    tile_radius,
                    Stroke::new(2.5, Color32::from_rgb(0xFF, 0xB7, 0x03)),
                    egui::StrokeKind::Inside,
                );
            }

            let tip = if is_overflow_tile {
                format!("View all {} items in album grid", album_msgs.len())
            } else {
                "Click to view in lightbox - right-click for album options".to_string()
            };
            let tile_resp = tile_resp
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(tip);
            if tile_resp.clicked() {
                *action = Some(ChatAction::OpenAlbumLightbox {
                    chat_jid: m.chat_jid.clone(),
                    msg_id: m.id.clone(),
                    album_ids: album_ids.clone(),
                    grid_mode: is_overflow_tile,
                });
            }
            attach_album_tile_context_menu(
                &tile_resp,
                ctx,
                cache,
                m,
                &album_ids,
                &undownloaded_ids,
                action,
                queued_reply,
                queued_forward,
                queued_info,
                cmd_tx,
            );
        }

        if let Some(cap) = &shared_caption {
            egui::Frame::new()
                .inner_margin(egui::Margin {
                    left: 7,
                    right: 7,
                    top: 6,
                    bottom: 2,
                })
                .show(ui, |ui| {
                    ui.set_max_width((album_w - 14.0).max(80.0));
                    let fmt_colors = crate::ui::wa_format::FormattedColors::for_bubble_colors(
                        pal,
                        from_me,
                        bubble_vis.bg,
                        bubble_vis.text,
                    );
                    let mut album_link_hovered = false;
                    let mention_fn = |digits: &str| cache.resolve_mention_target(digits);
                    if let Some(click) = crate::ui::wa_format::render_formatted_message_text(
                        ui,
                        ctx,
                        &format!("{}_album_cap", first.id),
                        cap,
                        &fmt_colors,
                        13.5,
                        Some(&mention_fn),
                        &mut album_link_hovered,
                    ) {
                        match click {
                            crate::ui::wa_format::FormattedClick::OpenUrl(url) => {
                                ctx.open_url(egui::OpenUrl::new_tab(url));
                            }
                            crate::ui::wa_format::FormattedClick::WaLink(target) => {
                                *action = Some(match target {
                                    WaLinkTarget::GroupInvite { code } => {
                                        ChatAction::JoinGroupInvite(code)
                                    }
                                    other @ WaLinkTarget::Chat { .. } => {
                                        ChatAction::OpenWaLink(other)
                                    }
                                });
                            }
                            crate::ui::wa_format::FormattedClick::OpenMention(jid) => {
                                *action = Some(ChatAction::OpenWaLink(WaLinkTarget::Chat {
                                    jid,
                                    prefill_text: None,
                                }));
                            }
                        }
                    }
                });
        }

        ui.add_space(4.0);
        ui.allocate_ui_with_layout(
            Vec2::new(album_w, 24.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.add_space(4.0);
                let summary_txt = format_album_summary(album_msgs);
                let sum_resp = ui
                    .add(
                        egui::Label::new(RichText::new(summary_txt).size(11.0).color(meta_color))
                            .sense(Sense::click()),
                    )
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text("Open all items in album grid");
                if sum_resp.clicked() {
                    *action = Some(ChatAction::OpenAlbumLightbox {
                        chat_jid: first.chat_jid.clone(),
                        msg_id: first.id.clone(),
                        album_ids: album_ids.clone(),
                        grid_mode: true,
                    });
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    let (btn_fill, btn_fg, btn_stroke) = if from_me {
                        if crate::ui::bubble_style::bubble_luminance(bubble_vis.bg) > 0.40 {
                            (
                                Color32::from_rgba_unmultiplied(0, 0, 0, 22),
                                bubble_vis.text,
                                Stroke::NONE,
                            )
                        } else {
                            (
                                Color32::from_rgba_unmultiplied(255, 255, 255, 34),
                                bubble_vis.text,
                                Stroke::NONE,
                            )
                        }
                    } else {
                        (
                            pal.bg_surface,
                            pal.text_primary,
                            Stroke::new(1.0, pal.border_interactive),
                        )
                    };
                    if downloading_cnt > 0 {
                        ui.label(
                            RichText::new(format!("{downloaded_cnt}/{}", album_msgs.len()))
                                .size(10.5)
                                .color(meta_color),
                        );
                    } else if !undownloaded_ids.is_empty()
                        && small_pill_button(
                            ui,
                            "Download all",
                            btn_fill,
                            btn_fg,
                            btn_stroke,
                            8,
                            Vec2::new(78.0, 22.0),
                        )
                        .on_hover_text("Download every photo/video in this album")
                        .clicked()
                    {
                        *action = Some(ChatAction::DownloadAlbum {
                            chat_jid: first.chat_jid.clone(),
                            msg_ids: undownloaded_ids.clone(),
                        });
                    }
                });
            },
        );
    };

    if from_me {
        ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
            ui.add_space(16.0);
            ui.vertical(|ui| {
                ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
                    let frame = egui::Frame::new()
                        .fill(bubble_bg)
                        .stroke(bubble_vis.stroke)
                        .corner_radius(radius)
                        .inner_margin(egui::Margin {
                            left: 4,
                            right: 4,
                            top: 4,
                            bottom: 5,
                        });
                    let inner_resp = frame
                        .show(ui, |ui| {
                            ui.set_max_width(album_w);
                            ui.with_layout(Layout::top_down(Align::LEFT), |ui| {
                                render_album_contents(ui, &mut action);
                            });
                        })
                        .response;

                    if let Some((bs, brs)) = hl_slots {
                        paint_row_highlight_behind(
                            ui.painter(),
                            bs,
                            brs,
                            row_x_min,
                            row_x_max,
                            inner_resp.rect,
                            true,
                            pal,
                            highlight_alpha,
                        );
                    }
                    if bubble_vis.show_tail && is_last_in_burst {
                        paint_bubble_tail_with_stroke(
                            ui.painter(),
                            inner_resp.rect,
                            true,
                            bubble_bg,
                            bubble_vis.stroke,
                        );
                    }
                    crate::ui::bubble_style::paint_bubble_decorations(
                        ui.painter(),
                        inner_resp.rect,
                        bubble_style,
                        pal,
                        true,
                        is_last_in_burst,
                    );
                    paint_bubble_privacy_shield(
                        ui.painter(),
                        pal,
                        cache,
                        inner_resp.rect,
                        radius,
                        true,
                        true,
                        bubble_bg,
                        inner_resp.contains_pointer(),
                    );
                    if any_starred {
                        paint_star_icon(
                            ui.painter(),
                            pos2(inner_resp.rect.left() - 8.0, inner_resp.rect.center().y),
                            11.0,
                            pal.warning,
                            true,
                        );
                    }
                    if should_scroll && scrolled_target_rect.is_none() {
                        inner_resp.scroll_to_me(Some(Align::Center));
                        *scrolled_target_rect = Some(inner_resp.rect);
                    }
                    if let Some((failed_id, failed_err)) = album_msgs.iter().rev().find_map(|m| {
                        if let MessageStatus::Failed(ref err) = m.status {
                            Some((m.id.clone(), err.clone()))
                        } else {
                            None
                        }
                    }) {
                        ui.add_space(if any_starred { 18.0 } else { 14.0 });
                        ui.vertical(|ui| {
                            ui.add_space(((inner_resp.rect.height() - 22.0) * 0.5).max(0.0));
                            if paint_resend_icon_button(ui, pal, &failed_err) {
                                action = Some(ChatAction::ResendMessage {
                                    chat_jid: first.chat_jid.clone(),
                                    msg_id: failed_id,
                                });
                            }
                        });
                    }
                });

                if !combined_reactions.is_empty() {
                    let mut clicked_react = false;
                    ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
                        clicked_react = render_reaction_pills(
                            ui,
                            pal,
                            cache,
                            ("album_out", &first.id),
                            &combined_reactions,
                        );
                    });
                    if clicked_react {
                        *queued_reactions_modal = Some(ReactionDetailsModal {
                            chat_jid: first.chat_jid.clone(),
                            msg_id: first.id.clone(),
                            msg_sender_jid: first.sender_jid.clone(),
                            msg_from_me: first.from_me,
                            is_album: true,
                            reactions: combined_reactions.clone(),
                            selected_emoji: None,
                        });
                    }
                }
                if show_delivery_label || matches!(last.status, MessageStatus::Failed(_)) {
                    ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
                        let (status_txt, status_col) = match &last.status {
                            MessageStatus::Sending => ("Sending...", pal.text_muted),
                            MessageStatus::Sent => ("Sent", pal.text_muted),
                            MessageStatus::Delivered => ("Delivered", pal.text_muted),
                            MessageStatus::Read => ("Read", pal.read_tick),
                            MessageStatus::Failed(_) => ("Not Delivered", pal.danger),
                        };
                        let resp = ui.label(RichText::new(status_txt).size(11.0).color(status_col));
                        if let MessageStatus::Failed(err) = &last.status {
                            resp.on_hover_text(err);
                        }
                    });
                }
            });
        });
    } else {
        let mut bubble_rect = Rect::NOTHING;
        let mut av_slot = None;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.add_space(14.0);
            if is_group {
                let (slot, _) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::hover());
                av_slot = Some(slot);
            }

            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                if is_group && is_first_in_burst {
                    let sname = resolved_sender_name(cache, first);
                    let name_w = album_w.min(260.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new((12.0 + name_w).min(ui.available_width()), 14.0),
                        Layout::left_to_right(Align::BOTTOM),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            ui.add_space(12.0);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&sname).size(11.0).color(pal.text_muted),
                                )
                                .truncate(),
                            );
                        },
                    );
                    ui.add_space(1.0);
                }

                let frame = egui::Frame::new()
                    .fill(bubble_bg)
                    .stroke(bubble_vis.stroke)
                    .corner_radius(radius)
                    .inner_margin(egui::Margin {
                        left: 4,
                        right: 4,
                        top: 4,
                        bottom: 5,
                    });
                let inner_resp = frame
                    .show(ui, |ui| {
                        ui.set_max_width(album_w);
                        ui.with_layout(Layout::top_down(Align::LEFT), |ui| {
                            render_album_contents(ui, &mut action);
                        });
                    })
                    .response;

                bubble_rect = inner_resp.rect;

                if let Some((bs, brs)) = hl_slots {
                    paint_row_highlight_behind(
                        ui.painter(),
                        bs,
                        brs,
                        row_x_min,
                        row_x_max,
                        inner_resp.rect,
                        false,
                        pal,
                        highlight_alpha,
                    );
                }
                if bubble_vis.show_tail && is_last_in_burst {
                    paint_bubble_tail_with_stroke(
                        ui.painter(),
                        inner_resp.rect,
                        false,
                        bubble_bg,
                        bubble_vis.stroke,
                    );
                }
                crate::ui::bubble_style::paint_bubble_decorations(
                    ui.painter(),
                    inner_resp.rect,
                    bubble_style,
                    pal,
                    false,
                    is_last_in_burst,
                );
                paint_bubble_privacy_shield(
                    ui.painter(),
                    pal,
                    cache,
                    inner_resp.rect,
                    radius,
                    true,
                    false,
                    bubble_bg,
                    inner_resp.contains_pointer(),
                );
                if any_starred {
                    paint_star_icon(
                        ui.painter(),
                        pos2(inner_resp.rect.right() + 8.0, inner_resp.rect.center().y),
                        11.0,
                        Color32::from_rgb(0xF5, 0x9E, 0x0B),
                        true,
                    );
                }
                if should_scroll && scrolled_target_rect.is_none() {
                    inner_resp.scroll_to_me(Some(Align::Center));
                    *scrolled_target_rect = Some(inner_resp.rect);
                }
                if !combined_reactions.is_empty()
                    && render_reaction_pills(
                        ui,
                        pal,
                        cache,
                        ("album_in", &first.id),
                        &combined_reactions,
                    )
                {
                    *queued_reactions_modal = Some(ReactionDetailsModal {
                        chat_jid: first.chat_jid.clone(),
                        msg_id: first.id.clone(),
                        msg_sender_jid: first.sender_jid.clone(),
                        msg_from_me: first.from_me,
                        is_album: true,
                        reactions: combined_reactions.clone(),
                        selected_emoji: None,
                    });
                }
            });
        });

        if is_group
            && is_last_in_burst
            && let Some(slot) = av_slot
            && bubble_rect != Rect::NOTHING
        {
            let av_top = (bubble_rect.bottom() - 28.0).max(slot.top());
            let av_rect = Rect::from_min_size(pos2(slot.left(), av_top), Vec2::splat(28.0));
            let sname = resolved_sender_name(cache, first);
            let mut av_ui = ui.new_child(UiBuilder::new().max_rect(av_rect));
            avatars.paint_avatar(
                &mut av_ui,
                ctx,
                cmd_tx,
                &first.sender_jid,
                cache.resolved_pn_for(&first.sender_jid),
                &sname,
                false,
                28.0,
            );
        }
    }

    if action.is_none() && !auto_dl_started.is_empty() {
        for mid in &auto_dl_started {
            auto_dl_attempted.insert(mid.clone());
        }
        action = Some(ChatAction::DownloadAlbum {
            chat_jid: first.chat_jid.clone(),
            msg_ids: auto_dl_started,
        });
    }
    action
}

pub(crate) fn resolve_quoted_target_id(
    messages: &[ChatMessage],
    msg: &ChatMessage,
) -> Option<String> {
    if let Some(qid) = msg.quoted_msg_id.as_deref()
        && messages.iter().any(|m| m.id == qid)
    {
        return Some(qid.to_string());
    }
    let raw_q = msg.quoted_preview.as_deref()?;
    let q = raw_q.trim();
    if q.is_empty() {
        return None;
    }
    let self_idx = messages
        .iter()
        .position(|m| m.id == msg.id)
        .unwrap_or(messages.len());
    let media_kind_match = match q {
        "[Photo]" | "[Image]" => Some(MediaKind::Image),
        "[Video]" => Some(MediaKind::Video),
        "[Sticker]" => Some(MediaKind::Sticker),
        "[Audio]" | "[Voice note]" => Some(MediaKind::Audio),
        "[Document]" => Some(MediaKind::Document),
        _ => None,
    };
    let q_stem = q.strip_suffix("...").unwrap_or(q).trim();
    let scan_start = self_idx.saturating_sub(400);
    for cand in messages[scan_start..self_idx].iter().rev() {
        if cand.deleted {
            continue;
        }
        if let Some(kind) = media_kind_match {
            if cand.media.as_ref().is_some_and(|m| m.kind == kind) {
                return Some(cand.id.clone());
            }
            continue;
        }
        let cand_clean: std::borrow::Cow<'_, str> = if cand.text.contains('\n') {
            std::borrow::Cow::Owned(cand.text.replace('\n', " "))
        } else {
            std::borrow::Cow::Borrowed(&cand.text)
        };
        let cand_t = cand_clean.trim();
        if !cand_t.is_empty() && (cand_t == q || (!q_stem.is_empty() && cand_t.starts_with(q_stem))) {
            return Some(cand.id.clone());
        }
    }
    None
}

fn compute_max_bubble_width(avail_w: f32) -> f32 {
    let ratio = if avail_w < 480.0 { 0.78 } else { 0.66 };
    let hard_max = (avail_w - 32.0).max(140.0);
    (avail_w * ratio).clamp(140.0, 396.0).min(hard_max)
}

fn highlight_accent_color(pal: &WaPalette) -> Color32 {
    pal.accent_indicator
}

fn tint_highlighted_bubble_bg(base: Color32, pal: &WaPalette, from_me: bool, alpha: f32) -> Color32 {
    let a = alpha.clamp(0.0, 1.0);
    if a <= 0.01 {
        return base;
    }
    if from_me {
        if base.b() > 160 || crate::ui::bubble_style::bubble_luminance(base) > 0.40 {
            lerp_color(base, Color32::BLACK, 0.16 * a)
        } else {
            lerp_color(base, Color32::WHITE, 0.14 * a)
        }
    } else {
        lerp_color(base, highlight_accent_color(pal), 0.11 * a)
    }
}

fn paint_row_highlight_behind(
    painter: &egui::Painter,
    band_slot: egui::layers::ShapeIdx,
    bar_slot: egui::layers::ShapeIdx,
    row_x_min: f32,
    row_x_max: f32,
    bubble_rect: Rect,
    from_me: bool,
    pal: &WaPalette,
    alpha: f32,
) {
    let a = alpha.clamp(0.0, 1.0);
    if a <= 0.01 || row_x_max <= row_x_min + 12.0 {
        return;
    }
    let is_dark = pal.bg_surface.r() < 128;
    let hl = highlight_accent_color(pal);
    let band_rect = Rect::from_min_max(
        pos2(row_x_min + 4.0, bubble_rect.top() - 2.5),
        pos2(row_x_max - 4.0, bubble_rect.bottom() + 2.5),
    );
    let band_fill = hl.gamma_multiply(if is_dark { 0.16 * a } else { 0.10 * a });
    painter.set(
        band_slot,
        egui::Shape::rect_filled(band_rect, CornerRadius::same(10), band_fill),
    );
    let bar_rect = if from_me {
        Rect::from_min_max(
            pos2(band_rect.right() - 3.5, band_rect.top() + 4.0),
            pos2(band_rect.right() - 0.5, band_rect.bottom() - 4.0),
        )
    } else {
        Rect::from_min_max(
            pos2(band_rect.left() + 0.5, band_rect.top() + 4.0),
            pos2(band_rect.left() + 3.5, band_rect.bottom() - 4.0),
        )
    };
    if bar_rect.height() >= 4.0 {
        painter.set(
            bar_slot,
            egui::Shape::rect_filled(bar_rect, CornerRadius::same(2), hl.gamma_multiply(0.85 * a)),
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn render_imessage_bubble(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    pal: &WaPalette,
    cache: &UiCache,
    avatars: &mut AvatarCache,
    msg: &ChatMessage,
    is_group: bool,
    prev_same: bool,
    next_same: bool,
    show_delivery_label: bool,
    is_highlighted: bool,
    highlight_alpha: f32,
    scroll_to_me: bool,
    quote_target_id: Option<&str>,
    scrolled_target_rect: &mut Option<Rect>,
    textures: &mut HashMap<PathBuf, TextureHandle>,
    failed_images: &mut HashSet<PathBuf>,
    decoding_images: &mut HashSet<PathBuf>,
    media_dims: &mut HashMap<PathBuf, Option<(u32, u32)>>,
    decoded_tx: &std::sync::mpsc::Sender<DecodedImage>,
    auto_dl_attempted: &mut HashSet<String>,
    auto_dl_budget: &mut usize,
    queued_reply: &mut Option<ReplyContext>,
    queued_edit: &mut Option<(String, String)>,
    queued_forward: &mut Option<ChatMessage>,
    queued_info: &mut Option<ChatMessage>,
    queued_reactions_modal: &mut Option<ReactionDetailsModal>,
    queued_sticker_modal: &mut Option<ChatMessage>,
    queued_jump: &mut Option<String>,
    inline_video: &mut Option<InlineVideoNotePlayer>,
    pending_inline_video: &mut Option<(String, String)>,
    inline_audio: &mut Option<(String, String, InlineAudioPlayer)>,
    cmd_tx: &UnboundedSender<UiCommand>,
) -> Option<ChatAction> {
    let mut action = None;
    let row_x_min = ui.max_rect().left();
    let row_x_max = ui.max_rect().right();
    let is_first_in_burst = !prev_same;
    let is_last_in_burst = !next_same;
    let max_bubble_w = compute_max_bubble_width(ui.available_width());
    let bubble_style = cache.prefs.bubble_style;
    let bubble_vis = crate::ui::bubble_style::resolve_bubble_visual(bubble_style, pal, msg.from_me);
    let corner_r = bubble_vis.corner_radius;

    let radius = if msg.from_me {
        CornerRadius {
            nw: corner_r,
            sw: corner_r,
            ne: if is_first_in_burst { corner_r } else { 5 },
            se: if is_last_in_burst { corner_r } else { 5 },
        }
    } else {
        CornerRadius {
            ne: corner_r,
            se: corner_r,
            nw: if is_first_in_burst { corner_r } else { 5 },
            sw: if is_last_in_burst { corner_r } else { 5 },
        }
    };

    let base_bubble_bg = bubble_vis.bg;
    let bubble_bg = tint_highlighted_bubble_bg(
        base_bubble_bg,
        pal,
        msg.from_me,
        if is_highlighted { highlight_alpha } else { 0.0 },
    );
    let hl_slots = (is_highlighted && highlight_alpha > 0.01).then(|| {
        (
            ui.painter().add(egui::Shape::Noop),
            ui.painter().add(egui::Shape::Noop),
        )
    });
    let text_color = bubble_vis.text;
    let meta_color = bubble_vis.meta;

    let is_view_once = msg.is_view_once();
    let is_video_note = !is_view_once
        && !msg.deleted
        && msg.media.as_ref().is_some_and(|m| m.is_video_note());
    let is_standalone_media = !is_view_once
        && msg.text.trim().is_empty()
        && msg.quoted_preview.is_none()
        && !msg.deleted
        && msg.media.as_ref().is_some_and(|m| {
            (!msg.is_forwarded() && matches!(m.kind, MediaKind::Image | MediaKind::Video))
                || (m.kind == MediaKind::Sticker && m.local_path.is_some())
        });
    let standalone_radius = if is_video_note {
        CornerRadius::same(106)
    } else {
        CornerRadius::same(16)
    };
    let fwd_color = if is_standalone_media {
        pal.text_muted
    } else {
        meta_color
    };
    let visual_media_bubble_w = if !is_standalone_media && !is_view_once && !msg.deleted {
        msg.media
            .as_ref()
            .filter(|m| matches!(m.kind, MediaKind::Image | MediaKind::Video))
            .map(|media| {
                let max_card_w = max_bubble_w.min(256.0).max(160.0);
                resolve_media_card_size(media, max_card_w, textures, media_dims)
                    .x
                    .clamp(150.0, max_bubble_w)
            })
    } else {
        None
    };

    let hover_tip = {
        let t = format_message_time(msg.timestamp);
        if msg.edited && !t.is_empty() {
            format!("{t} (edited) - right-click for actions")
        } else if !t.is_empty() {
            format!("{t} - right-click for actions")
        } else {
            "Right-click for actions".to_string()
        }
    };

    if msg.from_me {
        let tight_max_w = if is_standalone_media {
            max_bubble_w
        } else if let Some(mw) = visual_media_bubble_w {
            mw
        } else {
            estimate_outgoing_content_width(
                ui.painter(),
                cache,
                msg,
                textures,
                media_dims,
                max_bubble_w,
            )
        };
        ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
            ui.add_space(16.0);
            ui.vertical(|ui| {
                ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
                    let frame = if is_standalone_media {
                        egui::Frame::new().corner_radius(standalone_radius)
                    } else if visual_media_bubble_w.is_some() {
                        egui::Frame::new()
                            .fill(bubble_bg)
                            .stroke(bubble_vis.stroke)
                            .corner_radius(radius)
                            .inner_margin(egui::Margin {
                                left: 4,
                                right: 4,
                                top: 4,
                                bottom: 5,
                            })
                    } else {
                        egui::Frame::new()
                            .fill(bubble_bg)
                            .stroke(bubble_vis.stroke)
                            .corner_radius(radius)
                            .inner_margin(egui::Margin {
                                left: 13,
                                right: 13,
                                top: 8,
                                bottom: 9,
                            })
                    };
                    let mut quote_hovered = false;
                    let mut link_hovered = false;
                    let inner_resp = frame
                        .show(ui, |ui| {
                            ui.set_max_width(tight_max_w);
                            let inner_layout = if is_standalone_media {
                                Layout::top_down(Align::RIGHT)
                            } else {
                                Layout::top_down(Align::LEFT)
                            };
                            ui.with_layout(inner_layout, |ui| {
                                if let Some(a) = render_bubble_inner(
                                    ui,
                                    ctx,
                                    pal,
                                    cache,
                                    msg,
                                    text_color,
                                    meta_color,
                                    fwd_color,
                                    visual_media_bubble_w,
                                    quote_target_id,
                                    queued_jump,
                                    queued_sticker_modal,
                                    &mut quote_hovered,
                                    &mut link_hovered,
                                    textures,
                                    failed_images,
                                    decoding_images,
                                    media_dims,
                                    decoded_tx,
                                    auto_dl_attempted,
                                    auto_dl_budget,
                                    inline_video,
                                    pending_inline_video,
                                    inline_audio,
                                    cmd_tx,
                                ) {
                                    action = Some(a);
                                }
                            });
                        })
                        .response;

                    if let Some((bs, brs)) = hl_slots {
                        paint_row_highlight_behind(
                            ui.painter(),
                            bs,
                            brs,
                            row_x_min,
                            row_x_max,
                            inner_resp.rect,
                            true,
                            pal,
                            highlight_alpha,
                        );
                    }
                    if bubble_vis.show_tail && is_last_in_burst && !is_standalone_media {
                        paint_bubble_tail_with_stroke(
                            ui.painter(),
                            inner_resp.rect,
                            true,
                            bubble_bg,
                            bubble_vis.stroke,
                        );
                    }
                    if !is_standalone_media {
                        crate::ui::bubble_style::paint_bubble_decorations(
                            ui.painter(),
                            inner_resp.rect,
                            bubble_style,
                            pal,
                            true,
                            is_last_in_burst,
                        );
                    }
                    paint_bubble_privacy_shield(
                        ui.painter(),
                        pal,
                        cache,
                        inner_resp.rect,
                        if is_standalone_media { standalone_radius } else { radius },
                        is_standalone_media,
                        msg.from_me,
                        bubble_bg,
                        inner_resp.contains_pointer(),
                    );
                    if msg.starred {
                        paint_star_icon(
                            ui.painter(),
                            pos2(inner_resp.rect.left() - 8.0, inner_resp.rect.center().y),
                            11.0,
                            pal.warning,
                            true,
                        );
                    }
                    if scroll_to_me && scrolled_target_rect.is_none() {
                        inner_resp.scroll_to_me(Some(Align::Center));
                        *scrolled_target_rect = Some(inner_resp.rect);
                    }
                    attach_bubble_context_menu(
                        &inner_resp,
                        ctx,
                        cache,
                        msg,
                        &mut action,
                        queued_reply,
                        queued_edit,
                        queued_forward,
                        queued_info,
                        queued_sticker_modal,
                        cmd_tx,
                    );
                    let is_clickable_media = msg.media.as_ref().is_some_and(|m| {
                        !m.view_once
                            && matches!(
                                m.kind,
                                MediaKind::Image | MediaKind::Video | MediaKind::Sticker
                            )
                    });
                    let bubble_h = inner_resp.rect.height();
                    if !is_clickable_media && !quote_hovered && !link_hovered {
                        inner_resp.on_hover_text(&hover_tip);
                    }
                    if let MessageStatus::Failed(ref err) = msg.status {
                        ui.add_space(if msg.starred { 18.0 } else { 14.0 });
                        ui.vertical(|ui| {
                            ui.add_space(((bubble_h - 22.0) * 0.5).max(0.0));
                            if paint_resend_icon_button(ui, pal, err) {
                                action = Some(ChatAction::ResendMessage {
                                    chat_jid: msg.chat_jid.clone(),
                                    msg_id: msg.id.clone(),
                                });
                            }
                        });
                    }
                });

                if !msg.reactions.is_empty() {
                    let mut clicked_react = false;
                    ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
                        clicked_react = render_reaction_pills(
                            ui,
                            pal,
                            cache,
                            ("msg_out", &msg.id),
                            &msg.reactions,
                        );
                    });
                    if clicked_react {
                        *queued_reactions_modal = Some(ReactionDetailsModal {
                            chat_jid: msg.chat_jid.clone(),
                            msg_id: msg.id.clone(),
                            msg_sender_jid: msg.sender_jid.clone(),
                            msg_from_me: msg.from_me,
                            is_album: false,
                            reactions: msg.reactions.clone(),
                            selected_emoji: None,
                        });
                    }
                }

                if show_delivery_label || matches!(msg.status, MessageStatus::Failed(_)) {
                    ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
                        let (status_txt, status_col) = match &msg.status {
                            MessageStatus::Sending => ("Sending...", pal.text_muted),
                            MessageStatus::Sent => ("Sent", pal.text_muted),
                            MessageStatus::Delivered => ("Delivered", pal.text_muted),
                            MessageStatus::Read => ("Read", pal.read_tick),
                            MessageStatus::Failed(_) => ("Not Delivered", pal.danger),
                        };
                        let resp = ui.label(RichText::new(status_txt).size(11.0).color(status_col));
                        if let MessageStatus::Failed(err) = &msg.status {
                            resp.on_hover_text(err);
                        }
                    });
                }
            });
        });
    } else {
        let mut bubble_rect = Rect::NOTHING;
        let mut av_slot = None;
        let row_resp = ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.add_space(14.0);
            if is_group {
                let (slot, _) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::hover());
                av_slot = Some(slot);
            }

            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                if is_group && is_first_in_burst {
                    let sname = resolved_sender_name(cache, msg);
                    let can_inspect =
                        !msg.sender_jid.is_empty() && !cache.is_own_chat(&msg.sender_jid);
                    let name_w = max_bubble_w.min(260.0);
                    let indent = if is_standalone_media { 4.0 } else { 12.0 };
                    ui.allocate_ui_with_layout(
                        Vec2::new((indent + name_w).min(ui.available_width()), 14.0),
                        Layout::left_to_right(Align::BOTTOM),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            ui.add_space(indent);
                            let nr = ui.add(
                                egui::Label::new(
                                    RichText::new(&sname).size(11.0).color(pal.text_muted),
                                )
                                .selectable(false)
                                .sense(if can_inspect {
                                    Sense::click()
                                } else {
                                    Sense::hover()
                                })
                                .truncate(),
                            );
                            if can_inspect
                                && nr
                                    .on_hover_cursor(CursorIcon::PointingHand)
                                    .on_hover_text("Click to view contact info")
                                    .clicked()
                            {
                                let target_jid = cache
                                    .resolved_pn_for(&msg.sender_jid)
                                    .map(str::to_string)
                                    .unwrap_or_else(|| msg.sender_jid.clone());
                                action = Some(ChatAction::InspectContact {
                                    jid: target_jid,
                                    name: sname.clone(),
                                });
                            }
                        },
                    );
                    if !is_standalone_media {
                        ui.add_space(1.0);
                    }
                }

                let frame = if is_standalone_media {
                    egui::Frame::new().corner_radius(standalone_radius)
                } else if visual_media_bubble_w.is_some() {
                    egui::Frame::new()
                        .fill(bubble_bg)
                        .stroke(bubble_vis.stroke)
                        .corner_radius(radius)
                        .inner_margin(egui::Margin {
                            left: 4,
                            right: 4,
                            top: 4,
                            bottom: 5,
                        })
                } else {
                    egui::Frame::new()
                        .fill(bubble_bg)
                        .stroke(bubble_vis.stroke)
                        .corner_radius(radius)
                        .inner_margin(egui::Margin {
                            left: 13,
                            right: 13,
                            top: 8,
                            bottom: 9,
                        })
                };
                let mut quote_hovered = false;
                let mut link_hovered = false;
                let inner_resp = frame
                    .show(ui, |ui| {
                        ui.set_max_width(visual_media_bubble_w.unwrap_or(max_bubble_w));
                        ui.with_layout(Layout::top_down(Align::LEFT), |ui| {
                            if let Some(a) = render_bubble_inner(
                                ui,
                                ctx,
                                pal,
                                cache,
                                msg,
                                text_color,
                                meta_color,
                                fwd_color,
                                visual_media_bubble_w,
                                quote_target_id,
                                queued_jump,
                                queued_sticker_modal,
                                &mut quote_hovered,
                                &mut link_hovered,
                                textures,
                                failed_images,
                                decoding_images,
                                media_dims,
                                decoded_tx,
                                auto_dl_attempted,
                                auto_dl_budget,
                                inline_video,
                                pending_inline_video,
                                inline_audio,
                                cmd_tx,
                            ) {
                                action = Some(a);
                            }
                        });
                    })
                    .response;

                bubble_rect = inner_resp.rect;

                if let Some((bs, brs)) = hl_slots {
                    paint_row_highlight_behind(
                        ui.painter(),
                        bs,
                        brs,
                        row_x_min,
                        row_x_max,
                        inner_resp.rect,
                        false,
                        pal,
                        highlight_alpha,
                    );
                }
                if bubble_vis.show_tail && is_last_in_burst && !is_standalone_media {
                    paint_bubble_tail_with_stroke(
                        ui.painter(),
                        inner_resp.rect,
                        false,
                        bubble_bg,
                        bubble_vis.stroke,
                    );
                }
                if !is_standalone_media {
                    crate::ui::bubble_style::paint_bubble_decorations(
                        ui.painter(),
                        inner_resp.rect,
                        bubble_style,
                        pal,
                        false,
                        is_last_in_burst,
                    );
                }
                paint_bubble_privacy_shield(
                    ui.painter(),
                    pal,
                    cache,
                    inner_resp.rect,
                    if is_standalone_media { standalone_radius } else { radius },
                    is_standalone_media,
                    msg.from_me,
                    bubble_bg,
                    inner_resp.contains_pointer(),
                );
                if msg.starred {
                    paint_star_icon(
                        ui.painter(),
                        pos2(inner_resp.rect.right() + 8.0, inner_resp.rect.center().y),
                        11.0,
                        Color32::from_rgb(0xF5, 0x9E, 0x0B),
                        true,
                    );
                }
                if scroll_to_me && scrolled_target_rect.is_none() {
                    inner_resp.scroll_to_me(Some(Align::Center));
                    *scrolled_target_rect = Some(inner_resp.rect);
                }
                attach_bubble_context_menu(
                    &inner_resp,
                    ctx,
                    cache,
                    msg,
                    &mut action,
                    queued_reply,
                    queued_edit,
                    queued_forward,
                    queued_info,
                    queued_sticker_modal,
                    cmd_tx,
                );
                let is_clickable_media = msg.media.as_ref().is_some_and(|m| {
                    !m.view_once
                        && matches!(
                            m.kind,
                            MediaKind::Image | MediaKind::Video | MediaKind::Sticker
                        )
                });
                if !is_clickable_media && !quote_hovered && !link_hovered {
                    inner_resp.on_hover_text(&hover_tip);
                }

                if !msg.reactions.is_empty()
                    && render_reaction_pills(ui, pal, cache, ("msg_in", &msg.id), &msg.reactions)
                {
                    *queued_reactions_modal = Some(ReactionDetailsModal {
                        chat_jid: msg.chat_jid.clone(),
                        msg_id: msg.id.clone(),
                        msg_sender_jid: msg.sender_jid.clone(),
                        msg_from_me: msg.from_me,
                        is_album: false,
                        reactions: msg.reactions.clone(),
                        selected_emoji: None,
                    });
                }
            });
        });

        let _ = row_resp;
        if is_group
            && is_last_in_burst
            && let Some(slot) = av_slot
            && bubble_rect != Rect::NOTHING
        {
            let av_top = (bubble_rect.bottom() - 28.0).max(slot.top());
            let av_rect = Rect::from_min_size(pos2(slot.left(), av_top), Vec2::splat(28.0));
            let sname = resolved_sender_name(cache, msg);
            let mut av_ui = ui.new_child(UiBuilder::new().max_rect(av_rect));
            avatars.paint_avatar(
                &mut av_ui,
                ctx,
                cmd_tx,
                &msg.sender_jid,
                cache.resolved_pn_for(&msg.sender_jid),
                &sname,
                false,
                28.0,
            );
            if !msg.sender_jid.is_empty() && !cache.is_own_chat(&msg.sender_jid) {
                let av_resp = ui
                    .interact(
                        av_rect,
                        ui.make_persistent_id(("wa_grp_sender_av", &msg.id)),
                        Sense::click(),
                    )
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text("Click to view contact info");
                if av_resp.clicked() {
                    let target_jid = cache
                        .resolved_pn_for(&msg.sender_jid)
                        .map(str::to_string)
                        .unwrap_or_else(|| msg.sender_jid.clone());
                    action = Some(ChatAction::InspectContact {
                        jid: target_jid,
                        name: sname,
                    });
                }
            }
        }
    }

    action
}

#[allow(clippy::too_many_arguments)]
fn render_typing_indicator_row(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    pal: &WaPalette,
    cache: &UiCache,
    avatars: &mut AvatarCache,
    is_group: bool,
    vis_t: f32,
    entries: &[ActiveTypingEntry],
    cmd_tx: &UnboundedSender<UiCommand>,
) {
    if entries.is_empty() {
        return;
    }
    let vis_t = vis_t.clamp(0.0, 1.0);
    if vis_t <= 0.005 {
        return;
    }

    let all_recording = entries
        .iter()
        .all(|e| e.activity == TypingActivity::RecordingAudio);
    let base_pill_size = if all_recording {
        Vec2::new(78.0, 34.0)
    } else {
        Vec2::new(60.0, 34.0)
    };
    let top_pad = 2.0_f32;
    let bottom_pad = 6.0_f32;
    let label_h = 16.0_f32;
    let label_gap = 4.0_f32;
    let full_h = if is_group {
        top_pad + label_h + label_gap + base_pill_size.y + bottom_pad
    } else {
        top_pad + base_pill_size.y + bottom_pad
    };
    let alloc_h = (full_h * vis_t).max(0.0);
    let row_w = ui.available_width().max(120.0);
    let (slot_rect, _) = ui.allocate_exact_size(Vec2::new(row_w, alloc_h), Sense::empty());

    let slide_y = (1.0 - vis_t) * 10.0;
    let inner_rect = Rect::from_min_size(
        pos2(slot_rect.left(), slot_rect.top() + slide_y),
        Vec2::new(row_w, full_h),
    );
    let mut child_ui = ui.new_child(
        UiBuilder::new()
            .max_rect(inner_rect)
            .layout(Layout::top_down(Align::LEFT)),
    );
    if vis_t < 0.995 {
        child_ui.set_clip_rect(slot_rect.intersect(ui.clip_rect()));
    } else {
        child_ui.set_clip_rect(ui.clip_rect());
    }
    child_ui.multiply_opacity(vis_t);

    let scale = 0.92 + 0.08 * vis_t;
    let mut bubble_rect = Rect::NOTHING;
    let mut av_slot = None;

    child_ui.add_space(top_pad);
    child_ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.add_space(14.0);
        if is_group {
            let slot_w = if entries.len() >= 2 { 43.0 } else { 28.0 };
            let (slot, _) = ui.allocate_exact_size(Vec2::new(slot_w, 28.0), Sense::hover());
            av_slot = Some(slot);
        }

        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = label_gap;
            if is_group {
                let label = match entries {
                    [only] => only.display_name.clone(),
                    [a, b] => format!("{}, {}", a.display_name, b.display_name),
                    [first, rest @ ..] => format!("{} +{}", first.display_name, rest.len()),
                    [] => String::new(),
                };
                let max_lbl_w = compute_max_bubble_width(ui.available_width()).min(260.0);
                ui.allocate_ui_with_layout(
                    Vec2::new(max_lbl_w + 12.0, label_h),
                    Layout::left_to_right(Align::BOTTOM),
                    |ui| {
                        ui.add_space(12.0);
                        ui.add(
                            egui::Label::new(
                                RichText::new(label).size(11.0).color(pal.text_muted),
                            )
                            .truncate(),
                        );
                    },
                );
            }

            let pill_size = base_pill_size * scale;
            let typing_vis = crate::ui::bubble_style::resolve_bubble_visual(
                cache.prefs.bubble_style,
                pal,
                false,
            );
            let corner_r = ((typing_vis.corner_radius as f32) * scale).round() as u8;
            let resp = egui::Frame::new()
                .fill(typing_vis.bg)
                .stroke(typing_vis.stroke)
                .corner_radius(CornerRadius::same(corner_r))
                .inner_margin(egui::Margin::ZERO)
                .show(ui, |ui| {
                    let (inner_rect, _) = ui.allocate_exact_size(pill_size, Sense::hover());
                    let painter = ui.painter();
                    let t = ctx.input(|i| i.time) as f32;
                    if all_recording {
                        paint_mic_icon(
                            painter,
                            pos2(inner_rect.left() + 20.0 * scale, inner_rect.center().y),
                            14.0 * scale,
                            pal.accent_indicator,
                            false,
                        );
                        let bar_base_x = inner_rect.left() + 36.0 * scale;
                        let cy = inner_rect.center().y;
                        for idx in 0..4usize {
                            let phase = t * 5.8 - (idx as f32) * 0.65;
                            let w = (phase.sin() * 0.5 + 0.5).powf(1.4);
                            let h = (5.0 + w * 9.5) * scale;
                            let bx = bar_base_x + (idx as f32) * 5.5 * scale;
                            let bar_rect = Rect::from_center_size(
                                pos2(bx, cy),
                                Vec2::new(2.5 * scale, h),
                            );
                            painter.rect_filled(
                                bar_rect,
                                CornerRadius::same(2),
                                lerp_color(
                                    pal.text_muted.gamma_multiply(0.55),
                                    pal.accent_indicator,
                                    w,
                                ),
                            );
                        }
                    } else {
                        let spacing = 11.5_f32 * scale;
                        let start_x = inner_rect.center().x - spacing;
                        let base_y = inner_rect.center().y + 1.0;
                        for idx in 0..3usize {
                            let phase = t * 5.2 - (idx as f32) * 0.75;
                            let w = (phase.sin() * 0.5 + 0.5).powf(1.6);
                            let dy = -w * 2.8 * scale;
                            let r = (3.2 + w * 0.85) * scale;
                            let col = lerp_color(
                                typing_vis.meta.gamma_multiply(0.55),
                                typing_vis.text.gamma_multiply(0.85),
                                w,
                            );
                            painter.circle_filled(
                                pos2(start_x + (idx as f32) * spacing, base_y + dy),
                                r,
                                col,
                            );
                        }
                    }
                })
                .response;

            bubble_rect = resp.rect;
            if typing_vis.show_tail {
                paint_bubble_tail_with_stroke(
                    ui.painter(),
                    bubble_rect,
                    false,
                    typing_vis.bg,
                    typing_vis.stroke,
                );
            }
        });
    });

    if let Some(slot) = av_slot
        && bubble_rect != Rect::NOTHING
    {
        if entries.len() == 1 {
            let entry = &entries[0];
            let av_top = (bubble_rect.bottom() - 28.0).max(slot.top());
            let av_rect = Rect::from_min_size(pos2(slot.left(), av_top), Vec2::splat(28.0));
            let mut av_ui = child_ui.new_child(UiBuilder::new().max_rect(av_rect));
            avatars.paint_avatar(
                &mut av_ui,
                ctx,
                cmd_tx,
                &entry.sender_jid,
                cache.resolved_pn_for(&entry.sender_jid),
                &entry.display_name,
                false,
                28.0,
            );
        } else {
            let av_top = (bubble_rect.bottom() - 27.0).max(slot.top());
            let first = &entries[0];
            let r1 = Rect::from_min_size(pos2(slot.left(), av_top), Vec2::splat(26.0));
            let mut av1_ui = child_ui.new_child(UiBuilder::new().max_rect(r1));
            avatars.paint_avatar(
                &mut av1_ui,
                ctx,
                cmd_tx,
                &first.sender_jid,
                cache.resolved_pn_for(&first.sender_jid),
                &first.display_name,
                false,
                26.0,
            );

            let second = &entries[1];
            let r2 = Rect::from_min_size(pos2(slot.left() + 15.0, av_top), Vec2::splat(26.0));
            child_ui
                .painter()
                .circle_filled(r2.center(), 14.5, pal.bg_surface);
            let mut av2_ui = child_ui.new_child(UiBuilder::new().max_rect(r2));
            avatars.paint_avatar(
                &mut av2_ui,
                ctx,
                cmd_tx,
                &second.sender_jid,
                cache.resolved_pn_for(&second.sender_jid),
                &second.display_name,
                false,
                26.0,
            );
        }
    }

    ctx.request_repaint_after(std::time::Duration::from_millis(16));
}

fn bubble_reply_preview(msg: &ChatMessage, is_vo: bool) -> String {
    if is_vo {
        crate::cache::message_snippet(msg)
    } else if !msg.text.trim().is_empty() {
        msg.text.clone()
    } else if let Some(m) = &msg.media {
        format!("[{}]", m.kind.label())
    } else {
        "Message".to_string()
    }
}

#[allow(clippy::too_many_arguments)]
fn attach_bubble_context_menu(
    resp: &egui::Response,
    ctx: &egui::Context,
    cache: &UiCache,
    msg: &ChatMessage,
    out_action: &mut Option<ChatAction>,
    queued_reply: &mut Option<ReplyContext>,
    queued_edit: &mut Option<(String, String)>,
    queued_forward: &mut Option<ChatMessage>,
    queued_info: &mut Option<ChatMessage>,
    queued_sticker_modal: &mut Option<ChatMessage>,
    cmd_tx: &UnboundedSender<UiCommand>,
) {
    resp.container_context_menu(|ui| {
        if !msg.deleted {
            let is_vo = msg.is_view_once();
            let is_group_incoming = msg.chat_jid.ends_with("@g.us")
                && !msg.from_me
                && !msg.sender_jid.is_empty()
                && !cache.is_own_chat(&msg.sender_jid);
            ui.horizontal(|ui| {
                for emoji in ["👍", "❤️", "😂", "😮", "😢", "🙏"] {
                    if ui
                        .small_button(emoji)
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .clicked()
                    {
                        *out_action = Some(ChatAction::SendReaction {
                            chat_jid: msg.chat_jid.clone(),
                            msg_id: msg.id.clone(),
                            sender_jid: msg.sender_jid.clone(),
                            from_me: msg.from_me,
                            emoji: emoji.to_string(),
                        });
                        ui.close();
                    }
                }
            });
            ui.separator();

            if ui.button("Reply").clicked() {
                *queued_reply = Some(ReplyContext {
                    msg_id: msg.id.clone(),
                    sender_jid: msg.sender_jid.clone(),
                    text: bubble_reply_preview(msg, is_vo),
                    from_me: msg.from_me,
                    remote_chat_jid: None,
                    remote_chat_name: None,
                });
                ui.close();
            }

            if is_group_incoming {
                let target_dm_jid = cache
                    .resolved_pn_for(&msg.sender_jid)
                    .map(str::to_string)
                    .unwrap_or_else(|| msg.sender_jid.clone());
                let sender_name = resolved_sender_name(cache, msg);
                if ui.button("Reply Privately").clicked() {
                    *out_action = Some(ChatAction::ReplyPrivately {
                        sender_jid: target_dm_jid.clone(),
                        sender_name: sender_name.clone(),
                        reply: ReplyContext {
                            msg_id: msg.id.clone(),
                            sender_jid: msg.sender_jid.clone(),
                            text: bubble_reply_preview(msg, is_vo),
                            from_me: false,
                            remote_chat_jid: Some(msg.chat_jid.clone()),
                            remote_chat_name: Some(cache.display_name(&msg.chat_jid)),
                        },
                    });
                    ui.close();
                }
                if ui.button("Contact Info").clicked() {
                    *out_action = Some(ChatAction::InspectContact {
                        jid: target_dm_jid,
                        name: sender_name,
                    });
                    ui.close();
                }
            }

            if !is_vo && ui.button("Forward...").clicked() {
                *queued_forward = Some(msg.clone());
                ui.close();
            }

            let star_lbl = if msg.starred {
                "Unstar Message"
            } else {
                "Star Message"
            };
            if ui.button(star_lbl).clicked() {
                *out_action = Some(ChatAction::ToggleStar {
                    chat_jid: msg.chat_jid.clone(),
                    msg_id: msg.id.clone(),
                    sender_jid: msg.sender_jid.clone(),
                    from_me: msg.from_me,
                });
                ui.close();
            }

            if ui.button("Message Info").clicked() {
                *queued_info = Some(msg.clone());
                ui.close();
            }

            if !msg.text.trim().is_empty() && ui.button("Copy Text").clicked() {
                ctx.copy_text(msg.text.clone());
                ui.close();
            }

            if !is_vo && let Some(media) = &msg.media {
                if media.kind == MediaKind::Image
                    && (media.local_path.is_some() || media.can_download())
                    && ui.button("Copy Photo").clicked()
                {
                    *out_action = Some(ChatAction::CopyPhoto {
                        chat_jid: msg.chat_jid.clone(),
                        msg_id: msg.id.clone(),
                    });
                    ui.close();
                }
                if matches!(media.kind, MediaKind::Image | MediaKind::Video)
                    && ui.button("View Full Screen").clicked()
                {
                    *out_action = Some(ChatAction::OpenMediaLightbox {
                        chat_jid: msg.chat_jid.clone(),
                        msg_id: msg.id.clone(),
                        auto_open_video: false,
                    });
                    ui.close();
                }
                if media.kind == MediaKind::Sticker {
                    let fav_lbl = if cache.is_sticker_favorited(msg) {
                        "Remove from Favorites"
                    } else {
                        "Add to Favorites"
                    };
                    if ui.button(fav_lbl).clicked() {
                        *out_action = Some(ChatAction::ToggleFavoriteStickerFromMessage(msg.clone()));
                        ui.close();
                    }
                    if ui.button("Sticker Options...").clicked() {
                        *queued_sticker_modal = Some(msg.clone());
                        ui.close();
                    }
                    if let Some(local) = &media.local_path
                        && ui.button("Save Sticker As...").clicked()
                    {
                        save_sticker_file_dialog(local);
                        ui.close();
                    }
                } else {
                    if media.local_path.is_some() || media.can_download() {
                        if ui.button("Save to Folder").clicked() {
                            *out_action = Some(ChatAction::SaveMedia {
                                chat_jid: msg.chat_jid.clone(),
                                msg_id: msg.id.clone(),
                                pick_location: false,
                            });
                            ui.close();
                        }
                        if ui.button("Save As...").clicked() {
                            *out_action = Some(ChatAction::SaveMedia {
                                chat_jid: msg.chat_jid.clone(),
                                msg_id: msg.id.clone(),
                                pick_location: true,
                            });
                            ui.close();
                        }
                    }
                    if let Some(local) = &media.local_path {
                        if media.kind == MediaKind::Video {
                            if ui.button("Play in Viewer").clicked() {
                                *out_action = Some(ChatAction::OpenMediaLightbox {
                                    chat_jid: msg.chat_jid.clone(),
                                    msg_id: msg.id.clone(),
                                    auto_open_video: true,
                                });
                                ui.close();
                            }
                        } else if media.kind == MediaKind::Document {
                            if ui.button("Preview Document").clicked() {
                                *out_action = Some(ChatAction::OpenDocumentPreview {
                                    chat_jid: msg.chat_jid.clone(),
                                    msg_id: msg.id.clone(),
                                });
                                ui.close();
                            }
                            if ui.button("Open Externally").clicked() {
                                open_file_in_os(local);
                                ui.close();
                            }
                        } else if ui.button(format!("Open {}", media.kind.label())).clicked() {
                            open_file_in_os(local);
                            ui.close();
                        }
                    } else {
                        if media.kind == MediaKind::Document
                            && media.can_download()
                            && ui.button("Preview Without Saving").clicked()
                        {
                            *out_action = Some(ChatAction::OpenDocumentPreview {
                                chat_jid: msg.chat_jid.clone(),
                                msg_id: msg.id.clone(),
                            });
                            ui.close();
                        }
                        if media.can_download()
                            && !media.downloading
                            && ui.button(format!("Download {}", media.kind.label())).clicked()
                        {
                            let _ = cmd_tx.send(UiCommand::DownloadMedia {
                                chat_jid: msg.chat_jid.clone(),
                                msg_id: msg.id.clone(),
                                sender_jid: msg.sender_jid.clone(),
                                from_me: msg.from_me,
                                media: media.clone(),
                                silent: false,
                            });
                            *out_action = Some(ChatAction::StartDownload {
                                chat_jid: msg.chat_jid.clone(),
                                msg_id: msg.id.clone(),
                            });
                            ui.close();
                        }
                    }
                }
            }

            if !is_vo
                && msg.from_me
                && !msg.text.trim().is_empty()
                && ui.button("Edit Message").clicked()
            {
                *queued_edit = Some((msg.id.clone(), msg.text.clone()));
                ui.close();
            }

            ui.separator();

            if ui.button("Delete for Me").clicked() {
                *out_action = Some(ChatAction::DeleteForMe {
                    chat_jid: msg.chat_jid.clone(),
                    msg_id: msg.id.clone(),
                    sender_jid: msg.sender_jid.clone(),
                    from_me: msg.from_me,
                    timestamp: msg.timestamp,
                });
                ui.close();
            }

            if msg.from_me && ui.button("Delete for Everyone").clicked() {
                *out_action = Some(ChatAction::RevokeForEveryone {
                    chat_jid: msg.chat_jid.clone(),
                    msg_id: msg.id.clone(),
                });
                ui.close();
            }
        }
    });
}

fn resolved_sender_name(cache: &UiCache, msg: &ChatMessage) -> String {
    cache.resolve_sender_name(&msg.sender_jid, &msg.sender_name)
}

fn render_forwarded_header(
    ui: &mut egui::Ui,
    many_times: bool,
    color: Color32,
    inset_for_media: bool,
) {
    let label = if many_times {
        "Forwarded many times"
    } else {
        "Forwarded"
    };
    let font = crate::ui::theme::wa_font_id(ui.ctx(), 11.5, false, true, false);
    let paint_row = |ui: &mut egui::Ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let icon_w = if many_times { 16.0 } else { 13.0 };
            let (icon_rect, _) = ui.allocate_exact_size(Vec2::new(icon_w, 13.0), Sense::hover());
            paint_forward_icon(ui.painter(), icon_rect.center(), 12.0, color, many_times);
            ui.add(
                egui::Label::new(RichText::new(label).font(font).color(color))
                    .selectable(false)
                    .wrap_mode(egui::TextWrapMode::Extend),
            );
        });
    };
    if inset_for_media {
        egui::Frame::new()
            .inner_margin(egui::Margin {
                left: 7,
                right: 7,
                top: 3,
                bottom: 4,
            })
            .show(ui, |ui| {
                paint_row(ui);
            });
    } else {
        paint_row(ui);
        ui.add_space(3.0);
    }
}

#[allow(clippy::too_many_arguments)]
fn render_bubble_inner(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    pal: &WaPalette,
    cache: &UiCache,
    msg: &ChatMessage,
    text_color: Color32,
    meta_color: Color32,
    fwd_color: Color32,
    captioned_media_w: Option<f32>,
    quote_target_id: Option<&str>,
    queued_jump: &mut Option<String>,
    queued_sticker_modal: &mut Option<ChatMessage>,
    quote_hovered: &mut bool,
    link_hovered: &mut bool,
    textures: &mut HashMap<PathBuf, TextureHandle>,
    failed_images: &mut HashSet<PathBuf>,
    decoding_images: &mut HashSet<PathBuf>,
    media_dims: &mut HashMap<PathBuf, Option<(u32, u32)>>,
    decoded_tx: &std::sync::mpsc::Sender<DecodedImage>,
    auto_dl_attempted: &mut HashSet<String>,
    auto_dl_budget: &mut usize,
    inline_video: &mut Option<InlineVideoNotePlayer>,
    pending_inline_video: &mut Option<(String, String)>,
    inline_audio: &mut Option<(String, String, InlineAudioPlayer)>,
    cmd_tx: &UnboundedSender<UiCommand>,
) -> Option<ChatAction> {
    let mut action = None;
    if msg.from_me {
        ui.visuals_mut().selection.bg_fill = Color32::from_rgb(0xF0, 0xED, 0xE6);
        ui.visuals_mut().selection.stroke = Stroke::new(1.0, Color32::from_rgb(0x14, 0x14, 0x17));
    }

    if !msg.deleted && msg.is_forwarded() {
        render_forwarded_header(
            ui,
            msg.is_frequently_forwarded(),
            fwd_color,
            captioned_media_w.is_some(),
        );
    }

    let bubble_vis = crate::ui::bubble_style::resolve_bubble_visual(
        cache.prefs.bubble_style,
        pal,
        msg.from_me,
    );
    let fmt_colors = crate::ui::wa_format::FormattedColors::for_bubble_colors(
        pal,
        msg.from_me,
        bubble_vis.bg,
        text_color,
    );

    if let Some(quote) = &msg.quoted_preview {
        let quote_bg = fmt_colors.quote_bg;
        let bar_col = fmt_colors.quote_bar;
        let quote_txt_col = fmt_colors.text;
        let clean_quote = cache.resolve_mentions(quote);
        let q_resp = egui::Frame::new()
            .fill(quote_bg)
            .corner_radius(CornerRadius::same(8))
            .inner_margin(egui::Margin {
                left: 11,
                right: 8,
                top: 5,
                bottom: 5,
            })
            .show(ui, |ui| {
                ui.with_layout(Layout::top_down(Align::LEFT), |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(clean_quote)
                                .size(12.0)
                                .color(quote_txt_col),
                        )
                        .selectable(false),
                    );
                });
            })
            .response;
        let qrect = q_resp.rect;
        let bar_rect = Rect::from_min_max(
            pos2(qrect.left() + 3.0, qrect.top() + 4.0),
            pos2(qrect.left() + 6.0, qrect.bottom() - 4.0),
        );
        ui.painter()
            .rect_filled(bar_rect, CornerRadius::same(2), bar_col);
        let mut q_click = ui.interact(
            qrect,
            ui.make_persistent_id(("wa_quote_jump", &msg.id)),
            Sense::click(),
        );
        if q_click.hovered() {
            *quote_hovered = true;
        }
        if let Some(target_id) = quote_target_id {
            q_click = q_click.on_hover_cursor(CursorIcon::PointingHand);
            if q_click.hovered() {
                ui.painter().rect_stroke(
                    qrect,
                    CornerRadius::same(8),
                    Stroke::new(1.0, bar_col.gamma_multiply(0.55)),
                    egui::StrokeKind::Inside,
                );
            }
            if q_click.clicked() {
                *queued_jump = Some(target_id.to_string());
            }
            q_click.on_hover_text("Jump to replied message");
        } else {
            q_click.on_hover_text("Original message not in local history");
        }
        ui.add_space(5.0);
    }

    if msg.deleted {
        ui.label(
            RichText::new("Message deleted")
                .italics()
                .size(13.0)
                .color(meta_color),
        );
        return action;
    }

    if let Some(media) = &msg.media {
        if media.view_once {
            let opened = msg.is_view_once_opened();
            let media_label = media.view_once_media_label();
            let incoming_unopened = !opened && !msg.from_me;
            let icon_col = if opened { meta_color } else { text_color };

            let vo_resp = ui
                .horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let (icon_rect, _) =
                        ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                    paint_view_once_icon(
                        ui.painter(),
                        icon_rect.center(),
                        18.0,
                        icon_col,
                        opened,
                    );
                    if opened {
                        ui.add(
                            egui::Label::new(
                                RichText::new("Opened")
                                    .size(13.5)
                                    .italics()
                                    .color(meta_color),
                            )
                            .selectable(false),
                        );
                    } else if msg.from_me {
                        ui.add(
                            egui::Label::new(
                                RichText::new(media_label)
                                    .size(13.5)
                                    .strong()
                                    .color(text_color),
                            )
                            .selectable(false),
                        );
                    } else {
                        let phone_only = media.view_once_phone_only || !media.can_download();
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 1.0;
                            ui.add(
                                egui::Label::new(
                                    RichText::new(media_label)
                                        .size(13.5)
                                        .strong()
                                        .color(text_color),
                                )
                                .selectable(false),
                            );
                            ui.add(
                                egui::Label::new(
                                    RichText::new(if phone_only {
                                        "Open on your phone"
                                    } else if media.downloading {
                                        "Opening..."
                                    } else {
                                        "Click to view once"
                                    })
                                    .size(11.5)
                                    .color(meta_color),
                                )
                                .selectable(false),
                            );
                        });
                    }
                })
                .response;

            if incoming_unopened {
                let phone_only = media.view_once_phone_only || !media.can_download();
                let click_resp = ui
                    .interact(
                        vo_resp.rect,
                        ui.make_persistent_id(("wa_view_once", &msg.id)),
                        Sense::click(),
                    )
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text(if phone_only {
                        "WhatsApp restricts view-once media to your primary phone"
                    } else {
                        "Click to open once (cannot be reopened or saved)"
                    });
                if click_resp.clicked() && !media.downloading {
                    action = Some(ChatAction::OpenViewOnceMedia {
                        chat_jid: msg.chat_jid.clone(),
                        msg_id: msg.id.clone(),
                        sender_jid: (!msg.sender_jid.is_empty()).then(|| msg.sender_jid.clone()),
                        media: media.clone(),
                    });
                }
            }

            if !msg.text.trim().is_empty() {
                ui.add_space(5.0);
            }
        } else {
            let card_w =
                captioned_media_w.unwrap_or_else(|| ui.available_width().min(256.0).max(160.0));
            let size_label = format_file_size(media.file_length);
            let visual_media_radius = if captioned_media_w.is_some() {
                CornerRadius::same(12)
            } else {
                CornerRadius::same(16)
            };

            match media.kind {
            MediaKind::Sticker => {
                if let Some(local) = &media.local_path
                    && let Some(tex) = textures.get(local)
                {
                    let sz = tex.resolution_vec2();
                    let scale = (150.0 / sz.x.max(1.0)).min(150.0 / sz.y.max(1.0)).min(1.0);
                    let tint = image_fade_tint(ui, local, true);
                    let img_resp = ui.add(
                        egui::Image::new((tex.id(), sz * scale))
                            .tint(tint)
                            .corner_radius(CornerRadius::same(4))
                            .sense(Sense::click()),
                    );
                    if img_resp
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text("Click for sticker options")
                        .clicked()
                    {
                        *queued_sticker_modal = Some(msg.clone());
                    }
                } else {
                    if media.local_path.is_none()
                        && !media.downloading
                        && media.can_download()
                        && cache.prefs.auto_download.allows_media_kind(MediaKind::Sticker)
                        && media.file_length <= 1024 * 1024
                        && auto_dl_attempted.insert(msg.id.clone())
                    {
                        let _ = cmd_tx.send(UiCommand::DownloadMedia {
                            chat_jid: msg.chat_jid.clone(),
                            msg_id: msg.id.clone(),
                            sender_jid: msg.sender_jid.clone(),
                            from_me: msg.from_me,
                            media: media.clone(),
                            silent: true,
                        });
                        action = Some(ChatAction::StartDownload {
                            chat_jid: msg.chat_jid.clone(),
                            msg_id: msg.id.clone(),
                        });
                    }
                    let (r, stk_resp) = ui.allocate_exact_size(Vec2::splat(112.0), Sense::click());
                    if let Some(local) = &media.local_path
                        && ui.is_rect_visible(r)
                    {
                        let _ = load_image_texture(
                            ctx,
                            local,
                            textures,
                            failed_images,
                            Some((decoding_images, decoded_tx)),
                        );
                    }
                    ui.painter().rect_filled(r, CornerRadius::same(12), pal.bg_elevated);
                    if media.downloading {
                        paint_ink_centered_text(
                            ui.painter(),
                            r.center(),
                            "Downloading...",
                            FontId::proportional(12.0),
                            pal.text_muted,
                        );
                    } else if !cache.prefs.auto_download.stickers && media.can_download() {
                        paint_download_icon(
                            ui.painter(),
                            pos2(r.center().x, r.center().y - 10.0),
                            18.0,
                            pal.text_muted,
                        );
                        paint_ink_centered_text(
                            ui.painter(),
                            pos2(r.center().x, r.center().y + 12.0),
                            "Sticker",
                            FontId::proportional(12.0),
                            pal.text_muted,
                        );
                    } else {
                        paint_ink_centered_text(
                            ui.painter(),
                            r.center(),
                            "Sticker",
                            FontId::proportional(12.0),
                            pal.text_muted,
                        );
                    }
                    if stk_resp
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text("Click for sticker options")
                        .clicked()
                    {
                        if let Some(lp) = &media.local_path {
                            failed_images.remove(lp);
                        }
                        if !media.downloading && media.can_download() {
                            let _ = cmd_tx.send(UiCommand::DownloadMedia {
                                chat_jid: msg.chat_jid.clone(),
                                msg_id: msg.id.clone(),
                                sender_jid: msg.sender_jid.clone(),
                                from_me: msg.from_me,
                                media: media.clone(),
                                silent: false,
                            });
                            action = Some(ChatAction::StartDownload {
                                chat_jid: msg.chat_jid.clone(),
                                msg_id: msg.id.clone(),
                            });
                        }
                        *queued_sticker_modal = Some(msg.clone());
                    }
                }
            }
            MediaKind::Image => {
                let media_radius = visual_media_radius;
                let media_border = media_card_border_color(pal);
                let card_size = resolve_media_card_size(media, card_w, textures, media_dims);
                if let Some(local) = &media.local_path {
                    let (card_rect, img_resp) =
                        ui.allocate_exact_size(card_size, Sense::click());
                    if !textures.contains_key(local)
                        && !failed_images.contains(local)
                        && ui.is_rect_visible(card_rect)
                    {
                        let _ = load_image_texture(
                            ctx,
                            local,
                            textures,
                            failed_images,
                            Some((decoding_images, decoded_tx)),
                        );
                    }
                    if let Some(tex) = textures.get(local) {
                        let uv = compute_cover_uv(tex.resolution_vec2(), card_rect.size());
                        let tint = image_fade_tint(ui, local, true);
                        egui::Image::new((tex.id(), card_rect.size()))
                            .uv(uv)
                            .tint(tint)
                            .corner_radius(media_radius)
                            .paint_at(ui, card_rect);
                    } else if let Some(thumb) = &media.thumbnail_path
                        && let Some(tex) = if ui.is_rect_visible(card_rect) {
                            load_image_texture(
                                ctx,
                                thumb,
                                textures,
                                failed_images,
                                Some((decoding_images, decoded_tx)),
                            )
                        } else {
                            textures.get(thumb)
                        }
                    {
                        let _ = image_fade_tint(ui, local, false);
                        let uv = compute_cover_uv(tex.resolution_vec2(), card_rect.size());
                        let tint = image_fade_tint(ui, thumb, true);
                        egui::Image::new((tex.id(), card_rect.size()))
                            .uv(uv)
                            .tint(tint)
                            .corner_radius(media_radius)
                            .paint_at(ui, card_rect);
                    } else {
                        let _ = image_fade_tint(ui, local, false);
                        ui.painter().rect_filled(
                            card_rect,
                            media_radius,
                            pal.bg_elevated,
                        );
                        paint_photo_icon(
                            ui.painter(),
                            pos2(card_rect.center().x, card_rect.center().y - 10.0),
                            38.0,
                            pal.text_muted,
                        );
                    }
                    ui.painter().rect_stroke(
                        card_rect,
                        media_radius,
                        Stroke::new(1.0, media_border),
                        egui::StrokeKind::Inside,
                    );
                    if img_resp
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text("Click to view full screen")
                        .clicked()
                    {
                        action = Some(ChatAction::OpenMediaLightbox {
                            chat_jid: msg.chat_jid.clone(),
                            msg_id: msg.id.clone(),
                            auto_open_video: false,
                        });
                    }
                } else {
                    let (card_rect, card_resp) =
                        ui.allocate_exact_size(card_size, Sense::click());
                    if !media.downloading
                        && media.can_download()
                        && cache.prefs.auto_download.allows_media_kind(MediaKind::Image)
                        && media.file_length <= 6 * 1024 * 1024
                        && *auto_dl_budget > 0
                        && ui.is_rect_visible(card_rect)
                        && auto_dl_attempted.insert(msg.id.clone())
                    {
                        *auto_dl_budget -= 1;
                        let _ = cmd_tx.send(UiCommand::DownloadMedia {
                            chat_jid: msg.chat_jid.clone(),
                            msg_id: msg.id.clone(),
                            sender_jid: msg.sender_jid.clone(),
                            from_me: msg.from_me,
                            media: media.clone(),
                            silent: true,
                        });
                        action = Some(ChatAction::StartDownload {
                            chat_jid: msg.chat_jid.clone(),
                            msg_id: msg.id.clone(),
                        });
                    }

                    if let Some(thumb) = &media.thumbnail_path
                        && let Some(tex) = if ui.is_rect_visible(card_rect) {
                            load_image_texture(
                                ctx,
                                thumb,
                                textures,
                                failed_images,
                                Some((decoding_images, decoded_tx)),
                            )
                        } else {
                            textures.get(thumb)
                        }
                    {
                        let uv = compute_cover_uv(tex.resolution_vec2(), card_rect.size());
                        let tint = image_fade_tint(ui, thumb, true);
                        egui::Image::new((tex.id(), card_rect.size()))
                            .uv(uv)
                            .tint(tint)
                            .corner_radius(media_radius)
                            .paint_at(ui, card_rect);
                    } else {
                        if let Some(thumb) = &media.thumbnail_path {
                            let _ = image_fade_tint(ui, thumb, false);
                        }
                        ui.painter().rect_filled(
                            card_rect,
                            media_radius,
                            pal.bg_elevated,
                        );
                        if !media.downloading {
                            paint_photo_icon(
                                ui.painter(),
                                pos2(card_rect.center().x, card_rect.center().y - 10.0),
                                38.0,
                                pal.text_muted,
                            );
                        }
                    }
                    ui.painter().rect_stroke(
                        card_rect,
                        media_radius,
                        Stroke::new(1.0, media_border),
                        egui::StrokeKind::Inside,
                    );

                    if media.downloading {
                        let btn_c = card_rect.center();
                        ui.painter().circle_filled(
                            btn_c,
                            20.0,
                            Color32::from_rgba_unmultiplied(0, 0, 0, 145),
                        );
                        let spin_rect = Rect::from_center_size(btn_c, Vec2::splat(20.0));
                        let mut spin_ui = ui.new_child(UiBuilder::new().max_rect(spin_rect));
                        spin_ui.visuals_mut().override_text_color = Some(Color32::WHITE);
                        spin_ui.spinner();
                        paint_media_badge(
                            ui.painter(),
                            card_rect,
                            &format!("Photo · Downloading ({size_label})"),
                        );
                    } else if media.can_download() {
                        let btn_c = card_rect.center();
                        ui.painter().circle_filled(
                            btn_c,
                            20.0,
                            Color32::from_rgba_unmultiplied(0, 0, 0, 155),
                        );
                        paint_download_icon(ui.painter(), btn_c, 18.0, Color32::WHITE);
                        paint_media_badge(ui.painter(), card_rect, &format!("Photo · {size_label}"));
                    } else {
                        paint_media_badge(ui.painter(), card_rect, &format!("Photo · {size_label}"));
                    }
                    let click_to_download = !media.downloading && media.can_download();
                    if card_resp
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text(if click_to_download {
                            "Click to download photo"
                        } else {
                            "Click to view full screen"
                        })
                        .clicked()
                    {
                        if click_to_download {
                            let _ = cmd_tx.send(UiCommand::DownloadMedia {
                                chat_jid: msg.chat_jid.clone(),
                                msg_id: msg.id.clone(),
                                sender_jid: msg.sender_jid.clone(),
                                from_me: msg.from_me,
                                media: media.clone(),
                                silent: false,
                            });
                            action = Some(ChatAction::StartDownload {
                                chat_jid: msg.chat_jid.clone(),
                                msg_id: msg.id.clone(),
                            });
                        } else {
                            action = Some(ChatAction::OpenMediaLightbox {
                                chat_jid: msg.chat_jid.clone(),
                                msg_id: msg.id.clone(),
                                auto_open_video: false,
                            });
                        }
                    }
                }
            }
            MediaKind::Video => {
                if media.is_video_note() {
                    if media.local_path.is_none()
                        && !media.downloading
                        && media.can_download()
                        && cache.prefs.auto_download.allows_media_kind(MediaKind::Video)
                        && media.file_length <= 8 * 1024 * 1024
                        && *auto_dl_budget > 0
                        && auto_dl_attempted.insert(msg.id.clone())
                    {
                        *auto_dl_budget -= 1;
                        let _ = cmd_tx.send(UiCommand::DownloadMedia {
                            chat_jid: msg.chat_jid.clone(),
                            msg_id: msg.id.clone(),
                            sender_jid: msg.sender_jid.clone(),
                            from_me: msg.from_me,
                            media: media.clone(),
                            silent: true,
                        });
                        action = Some(ChatAction::StartDownload {
                            chat_jid: msg.chat_jid.clone(),
                            msg_id: msg.id.clone(),
                        });
                    }

                    let circle_size = Vec2::splat(212.0);
                    let (card_rect, card_resp) =
                        ui.allocate_exact_size(circle_size, Sense::click());
                    let circle_r = CornerRadius::same(106);
                    let center = card_rect.center();
                    let radius = circle_size.x * 0.5;

                    let mut active_snap = None;
                    let mut ended_now = false;
                    let mut frame_drawn = false;
                    let card_visible = ui.is_rect_visible(card_rect);

                    if let Some(iv) = inline_video.as_mut()
                        && iv.chat_jid == msg.chat_jid
                        && iv.msg_id == msg.id
                    {
                        let tex_id = if card_visible {
                            iv.player
                                .poll_texture(ctx)
                                .map(|t| (t.id(), t.resolution_vec2()))
                        } else {
                            None
                        };
                        let snap = iv.player.snapshot();
                        if snap.is_ended {
                            ended_now = true;
                        } else {
                            if let Some((tid, tsz)) = tex_id {
                                let uv = compute_cover_uv(tsz, card_rect.size());
                                egui::Image::new((tid, card_rect.size()))
                                    .uv(uv)
                                    .corner_radius(circle_r)
                                    .paint_at(ui, card_rect);
                                frame_drawn = true;
                            }
                            if snap.is_playing && card_visible {
                                ctx.request_repaint();
                            }
                            active_snap = Some(snap);
                        }
                    }
                    if ended_now {
                        *inline_video = None;
                    }

                    if !frame_drawn {
                        if let Some(thumb) = &media.thumbnail_path
                            && card_visible
                            && let Some(tex) = load_image_texture(
                                ctx,
                                thumb,
                                textures,
                                failed_images,
                                Some((decoding_images, decoded_tx)),
                            )
                        {
                            let uv = compute_cover_uv(tex.resolution_vec2(), card_rect.size());
                            let tint = image_fade_tint(ui, thumb, true);
                            egui::Image::new((tex.id(), card_rect.size()))
                                .uv(uv)
                                .tint(tint)
                                .corner_radius(circle_r)
                                .paint_at(ui, card_rect);
                        } else if let Some(thumb) = &media.thumbnail_path
                            && let Some(tex) = textures.get(thumb)
                        {
                            let uv = compute_cover_uv(tex.resolution_vec2(), card_rect.size());
                            let tint = image_fade_tint(ui, thumb, true);
                            egui::Image::new((tex.id(), card_rect.size()))
                                .uv(uv)
                                .tint(tint)
                                .corner_radius(circle_r)
                                .paint_at(ui, card_rect);
                        } else {
                            if let Some(thumb) = &media.thumbnail_path {
                                let _ = image_fade_tint(ui, thumb, false);
                            }
                            ui.painter().circle_filled(
                                center,
                                radius,
                                Color32::from_rgb(0x1E, 0x20, 0x26),
                            );
                        }
                    }

                    let ring_color = if msg.from_me {
                        pal.bubble_outgoing
                    } else {
                        media_card_border_color(pal)
                    };
                    ui.painter().circle_stroke(
                        center,
                        radius - 0.5,
                        Stroke::new(2.0, ring_color),
                    );

                    if let Some(snap) = &active_snap
                        && snap.duration_secs > 0.01
                    {
                        let prog = (snap.position_secs / snap.duration_secs).clamp(0.0, 1.0) as f32;
                        if prog > 0.005 {
                            let arc_r = radius - 2.0;
                            let steps = ((prog * 56.0).ceil() as usize).max(4);
                            let start_ang = -std::f32::consts::FRAC_PI_2;
                            let sweep = prog * std::f32::consts::TAU;
                            let pts: Vec<Pos2> = (0..=steps)
                                .map(|i| {
                                    let a = start_ang + sweep * (i as f32 / steps as f32);
                                    pos2(center.x + arc_r * a.cos(), center.y + arc_r * a.sin())
                                })
                                .collect();
                            ui.painter().add(egui::Shape::line(
                                pts,
                                Stroke::new(3.0, pal.accent),
                            ));
                        }
                    }

                    let mut mute_clicked = false;
                    if let Some(snap) = &active_snap {
                        let mute_c = pos2(center.x + 56.0, center.y + 56.0);
                        let mute_rect = Rect::from_center_size(mute_c, Vec2::splat(26.0));
                        let mute_resp = ui
                            .interact(
                                mute_rect,
                                ui.make_persistent_id(("ptv_mute", &msg.id)),
                                Sense::click(),
                            )
                            .on_hover_cursor(CursorIcon::PointingHand)
                            .on_hover_text(if snap.is_muted { "Unmute" } else { "Mute" });
                        ui.painter().circle_filled(
                            mute_c,
                            13.0,
                            Color32::from_rgba_unmultiplied(0, 0, 0, 170),
                        );
                        paint_volume_icon(
                            ui.painter(),
                            mute_c,
                            13.0,
                            Color32::WHITE,
                            snap.is_muted,
                        );
                        if mute_resp.clicked() {
                            mute_clicked = true;
                            if let Some(iv) = inline_video.as_mut()
                                && iv.chat_jid == msg.chat_jid
                                && iv.msg_id == msg.id
                            {
                                iv.player.toggle_muted();
                            }
                        }
                    }

                    let dur_label = if let Some(snap) = &active_snap {
                        format_media_duration(snap.position_secs.round().max(0.0) as u32)
                    } else if let Some(secs) = media.duration_secs {
                        format_media_duration(secs)
                    } else {
                        "Video note".to_string()
                    };
                    let pill_w = if dur_label.len() <= 5 { 46.0 } else { 72.0 };
                    let pill_rect = Rect::from_center_size(
                        pos2(center.x, card_rect.bottom() - 18.0),
                        Vec2::new(pill_w, 18.0),
                    );
                    ui.painter().rect_filled(
                        pill_rect,
                        CornerRadius::same(9),
                        Color32::from_rgba_unmultiplied(0, 0, 0, 168),
                    );
                    paint_ink_centered_text(
                        ui.painter(),
                        pill_rect.center(),
                        &dur_label,
                        FontId::proportional(10.5),
                        Color32::WHITE,
                    );

                    let hovered = card_resp.hovered();
                    if let Some(snap) = &active_snap {
                        if !snap.is_playing || hovered {
                            ui.painter().circle_filled(
                                center,
                                22.0,
                                Color32::from_rgba_unmultiplied(0, 0, 0, 165),
                            );
                            if snap.is_playing {
                                paint_pause_icon(ui.painter(), center, 18.0, Color32::WHITE);
                            } else {
                                paint_play_icon(ui.painter(), center, 20.0, Color32::WHITE);
                            }
                        }
                    } else if media.downloading {
                        ui.painter().circle_filled(
                            center,
                            22.0,
                            Color32::from_rgba_unmultiplied(0, 0, 0, 165),
                        );
                        let spin_rect = Rect::from_center_size(center, Vec2::splat(20.0));
                        let mut spin_ui = ui.new_child(UiBuilder::new().max_rect(spin_rect));
                        spin_ui.visuals_mut().override_text_color = Some(Color32::WHITE);
                        spin_ui.spinner();
                    } else if media.local_path.is_some() {
                        ui.painter().circle_filled(
                            center,
                            22.0,
                            Color32::from_rgba_unmultiplied(0, 0, 0, 165),
                        );
                        ui.painter().circle_stroke(
                            center,
                            22.0,
                            Stroke::new(1.5, Color32::from_rgba_unmultiplied(255, 255, 255, 210)),
                        );
                        paint_play_icon(ui.painter(), center, 20.0, Color32::WHITE);
                    } else {
                        ui.painter().circle_filled(
                            center,
                            22.0,
                            Color32::from_rgba_unmultiplied(0, 0, 0, 165),
                        );
                        paint_download_icon(ui.painter(), center, 19.0, Color32::WHITE);
                    }

                    if card_resp
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text("Click to play video note")
                        .clicked()
                        && !mute_clicked
                    {
                        if let Some(iv) = inline_video.as_mut()
                            && iv.chat_jid == msg.chat_jid
                            && iv.msg_id == msg.id
                        {
                            let was_playing = iv.player.snapshot().is_playing;
                            iv.player.toggle_play();
                            if !was_playing && !msg.from_me {
                                let _ = cmd_tx.send(UiCommand::MarkMediaPlayed {
                                    chat_jid: msg.chat_jid.clone(),
                                    msg_id: msg.id.clone(),
                                    sender_jid: (!msg.sender_jid.is_empty())
                                        .then(|| msg.sender_jid.clone()),
                                });
                            }
                        } else if let Some(local) = &media.local_path {
                            *pending_inline_video = None;
                            *inline_video = Some(InlineVideoNotePlayer {
                                chat_jid: msg.chat_jid.clone(),
                                msg_id: msg.id.clone(),
                                player: VideoPlayerHandle::open(
                                    local.clone(),
                                    true,
                                    false,
                                    false,
                                    ctx.clone(),
                                ),
                            });
                            if !msg.from_me {
                                let _ = cmd_tx.send(UiCommand::MarkMediaPlayed {
                                    chat_jid: msg.chat_jid.clone(),
                                    msg_id: msg.id.clone(),
                                    sender_jid: (!msg.sender_jid.is_empty())
                                        .then(|| msg.sender_jid.clone()),
                                });
                            }
                        } else if !media.downloading && media.can_download() {
                            *pending_inline_video = Some((msg.chat_jid.clone(), msg.id.clone()));
                            let _ = cmd_tx.send(UiCommand::DownloadMedia {
                                chat_jid: msg.chat_jid.clone(),
                                msg_id: msg.id.clone(),
                                sender_jid: msg.sender_jid.clone(),
                                from_me: msg.from_me,
                                media: media.clone(),
                                silent: true,
                            });
                            action = Some(ChatAction::StartDownload {
                                chat_jid: msg.chat_jid.clone(),
                                msg_id: msg.id.clone(),
                            });
                        }
                    }
                } else {
                    let media_radius = visual_media_radius;
                    let media_border = media_card_border_color(pal);
                    let card_size = resolve_media_card_size(media, card_w, textures, media_dims);
                    let (card_rect, card_resp) =
                        ui.allocate_exact_size(card_size, Sense::click());
                    if media.local_path.is_none()
                        && !media.downloading
                        && media.can_download()
                        && cache.prefs.auto_download.allows_media_kind(MediaKind::Video)
                        && media.file_length <= 20 * 1024 * 1024
                        && *auto_dl_budget > 0
                        && ui.is_rect_visible(card_rect)
                        && auto_dl_attempted.insert(msg.id.clone())
                    {
                        *auto_dl_budget -= 1;
                        let _ = cmd_tx.send(UiCommand::DownloadMedia {
                            chat_jid: msg.chat_jid.clone(),
                            msg_id: msg.id.clone(),
                            sender_jid: msg.sender_jid.clone(),
                            from_me: msg.from_me,
                            media: media.clone(),
                            silent: true,
                        });
                        action = Some(ChatAction::StartDownload {
                            chat_jid: msg.chat_jid.clone(),
                            msg_id: msg.id.clone(),
                        });
                    }
                    if let Some(thumb) = &media.thumbnail_path
                        && let Some(tex) = if ui.is_rect_visible(card_rect) {
                            load_image_texture(
                                ctx,
                                thumb,
                                textures,
                                failed_images,
                                Some((decoding_images, decoded_tx)),
                            )
                        } else {
                            textures.get(thumb)
                        }
                    {
                        let uv = compute_cover_uv(tex.resolution_vec2(), card_rect.size());
                        let tint = image_fade_tint(ui, thumb, true);
                        egui::Image::new((tex.id(), card_rect.size()))
                            .uv(uv)
                            .tint(tint)
                            .corner_radius(media_radius)
                            .paint_at(ui, card_rect);
                    } else {
                        if let Some(thumb) = &media.thumbnail_path {
                            let _ = image_fade_tint(ui, thumb, false);
                        }
                        ui.painter().rect_filled(
                            card_rect,
                            media_radius,
                            Color32::from_rgb(0x1E, 0x20, 0x26),
                        );
                    }
                    ui.painter().rect_stroke(
                        card_rect,
                        media_radius,
                        Stroke::new(1.0, media_border),
                        egui::StrokeKind::Inside,
                    );

                    let btn_c = card_rect.center();
                    ui.painter().circle_filled(
                        btn_c,
                        23.0,
                        Color32::from_rgba_unmultiplied(0, 0, 0, 175),
                    );
                    ui.painter().circle_stroke(
                        btn_c,
                        23.0,
                        Stroke::new(1.5, Color32::from_rgba_unmultiplied(255, 255, 255, 210)),
                    );

                    let dur_str = media.duration_secs.map(format_media_duration);
                    if media.local_path.is_some() {
                        paint_play_icon(ui.painter(), btn_c, 22.0, Color32::WHITE);
                        let badge = if media.is_gif_video() {
                            "GIF".to_string()
                        } else if let Some(d) = dur_str {
                            d
                        } else {
                            size_label.clone()
                        };
                        paint_media_badge(ui.painter(), card_rect, &badge);
                    } else if media.downloading {
                        let spin_rect = Rect::from_center_size(btn_c, Vec2::splat(22.0));
                        let mut spin_ui = ui.new_child(UiBuilder::new().max_rect(spin_rect));
                        spin_ui.visuals_mut().override_text_color = Some(Color32::WHITE);
                        spin_ui.spinner();
                        paint_media_badge(
                            ui.painter(),
                            card_rect,
                            &format!("Downloading {size_label}"),
                        );
                    } else {
                        paint_download_icon(ui.painter(), btn_c, 20.0, Color32::WHITE);
                        let badge = if media.is_gif_video() {
                            format!("GIF · {size_label}")
                        } else if let Some(d) = dur_str {
                            format!("{d} · {size_label}")
                        } else {
                            size_label.clone()
                        };
                        paint_media_badge(ui.painter(), card_rect, &badge);
                    }
                    let click_to_download =
                        media.local_path.is_none() && !media.downloading && media.can_download();
                    if card_resp
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text(if click_to_download {
                            "Click to download video"
                        } else {
                            "Click to play video"
                        })
                        .clicked()
                    {
                        if click_to_download {
                            let _ = cmd_tx.send(UiCommand::DownloadMedia {
                                chat_jid: msg.chat_jid.clone(),
                                msg_id: msg.id.clone(),
                                sender_jid: msg.sender_jid.clone(),
                                from_me: msg.from_me,
                                media: media.clone(),
                                silent: false,
                            });
                            action = Some(ChatAction::StartDownload {
                                chat_jid: msg.chat_jid.clone(),
                                msg_id: msg.id.clone(),
                            });
                        } else {
                            action = Some(ChatAction::OpenMediaLightbox {
                                chat_jid: msg.chat_jid.clone(),
                                msg_id: msg.id.clone(),
                                auto_open_video: true,
                            });
                        }
                    }
                }
            }
            MediaKind::Audio => {
                let vn_w = card_w.clamp(228.0, 276.0);
                let speed_key = ctx.viewport_id().0.with("wa_vn_pref_speed");
                let mut pref_speed = ctx
                    .data(|d| d.get_temp::<f32>(speed_key))
                    .unwrap_or(1.0)
                    .clamp(0.5, 2.5);

                let mut active_audio_snap = None;
                let mut ended_now = false;
                if let Some((ac, am, ap)) = inline_audio.as_ref()
                    && ac == &msg.chat_jid
                    && am == &msg.id
                {
                    let snap = ap.snapshot();
                    if snap.is_ended {
                        ended_now = true;
                    } else {
                        if snap.is_playing {
                            ctx.request_repaint_after(std::time::Duration::from_millis(16));
                        }
                        if let Some(lp) = &media.local_path
                            && let Some(wf) = &snap.waveform
                        {
                            let wf_key = ctx.viewport_id().0.with(("wa_vn_wf", lp.clone()));
                            ctx.data_mut(|d| d.insert_temp(wf_key, wf.clone()));
                        }
                        pref_speed = snap.speed;
                        active_audio_snap = Some(snap);
                    }
                }
                if ended_now {
                    *inline_audio = None;
                }

                let total_dur = active_audio_snap
                    .as_ref()
                    .map(|s| s.duration_secs)
                    .unwrap_or(0.0)
                    .max(media.duration_secs.unwrap_or(0) as f64);

                let scrub_key = ctx.viewport_id().0.with(("wa_vn_scrub", &msg.chat_jid, &msg.id));
                let active_progress = active_audio_snap
                    .as_ref()
                    .filter(|_| total_dur > 0.01)
                    .map(|s| (s.position_secs / total_dur).clamp(0.0, 1.0) as f32)
                    .unwrap_or(0.0);
                let scrub_frac_opt = ctx.data(|d| d.get_temp::<f32>(scrub_key));
                let display_progress = scrub_frac_opt.unwrap_or(active_progress);

                let cached_wf = media.local_path.as_ref().and_then(|lp| {
                    let wf_key = ctx.viewport_id().0.with(("wa_vn_wf", lp.clone()));
                    ctx.data(|d| d.get_temp::<Vec<u8>>(wf_key))
                });

                let mut pending_audio_cmd: Option<Option<f64>> = None;

                let btn_size = 30.0_f32;
                let time_w = 34.0_f32;
                let speed_w = 34.0_f32;
                let gap = 7.0_f32;
                let wf_w = (vn_w - btn_size - time_w - speed_w - gap * 3.0).max(72.0);

                let audio_row_resp = ui.allocate_ui_with_layout(
                    Vec2::new(vn_w, 34.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = gap;

                        // 1. Play / Pause / Download circular button
                        let (btn_rect, btn_resp) =
                            ui.allocate_exact_size(Vec2::splat(btn_size), Sense::click());
                        let btn_hov = ctx.animate_bool_responsive(
                            btn_resp.id.with("vn_btn_hov"),
                            btn_resp.hovered(),
                        );
                        let (circle_base, circle_fg) = if msg.from_me {
                            if crate::ui::bubble_style::bubble_luminance(bubble_vis.bg) > 0.40 {
                                (bubble_vis.text, bubble_vis.bg)
                            } else {
                                (Color32::WHITE, bubble_vis.bg)
                            }
                        } else {
                            (pal.accent, Color32::WHITE)
                        };
                        let circle_fill = if media.local_path.is_some() || media.can_download() {
                            if msg.from_me {
                                lerp_color(
                                    circle_base,
                                    Color32::from_rgb(0xE8, 0xE8, 0xEC),
                                    btn_hov * 0.45,
                                )
                            } else {
                                lerp_color(circle_base, Color32::WHITE, btn_hov * 0.16)
                            }
                        } else if msg.from_me {
                            Color32::from_rgba_unmultiplied(255, 255, 255, 56)
                        } else {
                            pal.bg_elevated
                        };
                        ui.painter()
                            .circle_filled(btn_rect.center(), btn_size * 0.5, circle_fill);

                        if media.local_path.is_some() {
                            let playing = active_audio_snap.as_ref().is_some_and(|s| s.is_playing);
                            let btn_resp = btn_resp
                                .on_hover_cursor(CursorIcon::PointingHand)
                                .on_hover_text(if playing { "Pause voice note" } else { "Play voice note" });
                            if playing {
                                paint_pause_icon(ui.painter(), btn_rect.center(), 13.5, circle_fg);
                            } else {
                                paint_play_icon(
                                    ui.painter(),
                                    pos2(btn_rect.center().x + 1.0, btn_rect.center().y),
                                    13.5,
                                    circle_fg,
                                );
                            }
                            if btn_resp.clicked() {
                                pending_audio_cmd = Some(None);
                            }
                        } else if media.downloading {
                            ui.painter().circle_stroke(
                                btn_rect.center(),
                                8.0,
                                Stroke::new(
                                    2.0,
                                    if msg.from_me {
                                        Color32::WHITE
                                    } else {
                                        pal.accent
                                    },
                                ),
                            );
                        } else if media.can_download() {
                            let btn_resp = btn_resp
                                .on_hover_cursor(CursorIcon::PointingHand)
                                .on_hover_text("Download voice note");
                            paint_download_icon(ui.painter(), btn_rect.center(), 14.5, circle_fg);
                            if btn_resp.clicked() {
                                let _ = cmd_tx.send(UiCommand::DownloadMedia {
                                    chat_jid: msg.chat_jid.clone(),
                                    msg_id: msg.id.clone(),
                                    sender_jid: msg.sender_jid.clone(),
                                    from_me: msg.from_me,
                                    media: media.clone(),
                                    silent: false,
                                });
                                action = Some(ChatAction::StartDownload {
                                    chat_jid: msg.chat_jid.clone(),
                                    msg_id: msg.id.clone(),
                                });
                            }
                        }

                        // 2. Scrubbable iMessage vertical-bar waveform
                        let (wf_rect, mut wf_resp) = ui.allocate_exact_size(
                            Vec2::new(wf_w, 28.0),
                            if media.local_path.is_some() {
                                Sense::click_and_drag()
                            } else {
                                Sense::hover()
                            },
                        );
                        if media.local_path.is_some() {
                            wf_resp = wf_resp
                                .on_hover_cursor(CursorIcon::PointingHand)
                                .on_hover_text("Click or drag to scrub");
                        }
                        if media.local_path.is_some() && total_dur > 0.05 {
                            if wf_resp.dragged()
                                && let Some(ptr) = wf_resp.interact_pointer_pos()
                            {
                                let f = ((ptr.x - wf_rect.left()) / wf_rect.width()).clamp(0.0, 1.0);
                                ctx.data_mut(|d| d.insert_temp(scrub_key, f));
                            } else if wf_resp.drag_stopped() {
                                let f = ctx
                                    .data(|d| d.get_temp::<f32>(scrub_key))
                                    .or_else(|| {
                                        wf_resp.interact_pointer_pos().map(|p| {
                                            ((p.x - wf_rect.left()) / wf_rect.width()).clamp(0.0, 1.0)
                                        })
                                    })
                                    .unwrap_or(0.0);
                                ctx.data_mut(|d| d.remove::<f32>(scrub_key));
                                pending_audio_cmd = Some(Some(f as f64 * total_dur));
                            } else if wf_resp.clicked()
                                && let Some(ptr) = wf_resp.interact_pointer_pos()
                            {
                                let f = ((ptr.x - wf_rect.left()) / wf_rect.width()).clamp(0.0, 1.0);
                                ctx.data_mut(|d| d.remove::<f32>(scrub_key));
                                pending_audio_cmd = Some(Some(f as f64 * total_dur));
                            }
                        }

                        let step = 4.6_f32;
                        let bar_w = 2.4_f32;
                        let bar_count = ((wf_rect.width() + 2.2) / step)
                            .floor()
                            .clamp(16.0, 34.0) as usize;
                        let bars = if let Some(ref raw) = cached_wf {
                            resample_waveform_bars(raw, bar_count)
                        } else {
                            synthetic_voice_waveform(&msg.id, bar_count)
                        };
                        let total_bars_w = (bar_count as f32 - 1.0) * step + bar_w;
                        let start_x = wf_rect.left() + ((wf_rect.width() - total_bars_w) * 0.5).max(0.0);
                        let played_col = if msg.from_me {
                            Color32::WHITE
                        } else {
                            pal.text_primary
                        };
                        let unplayed_col = if msg.from_me {
                            Color32::from_rgba_unmultiplied(255, 255, 255, 96)
                        } else {
                            pal.text_muted.gamma_multiply(0.45)
                        };
                        let active_or_scrubbing = active_audio_snap.is_some() || scrub_frac_opt.is_some();
                        for (idx, amp) in bars.iter().enumerate() {
                            let x = start_x + idx as f32 * step;
                            let h = (4.0 + amp * 19.0).min(wf_rect.height() - 2.0);
                            let bar_frac = (idx as f32 + 0.5) / (bar_count as f32);
                            let col = if active_or_scrubbing && bar_frac <= display_progress {
                                played_col
                            } else {
                                unplayed_col
                            };
                            let br = Rect::from_center_size(
                                pos2(x + bar_w * 0.5, wf_rect.center().y),
                                Vec2::new(bar_w, h),
                            );
                            ui.painter().rect_filled(br, CornerRadius::same(2), col);
                        }
                        if media.local_path.is_some()
                            && (active_or_scrubbing || wf_resp.hovered())
                        {
                            let knob_x = (wf_rect.left() + display_progress * wf_rect.width())
                                .clamp(wf_rect.left() + 3.0, wf_rect.right() - 3.0);
                            let knob_col = if msg.from_me {
                                Color32::WHITE
                            } else {
                                pal.accent
                            };
                            ui.painter()
                                .circle_filled(pos2(knob_x, wf_rect.center().y), 4.2, knob_col);
                        }

                        // 3. Duration / Live position readout
                        let shown_secs = if let Some(sf) = scrub_frac_opt {
                            (sf as f64 * total_dur).round().max(0.0) as u32
                        } else if let Some(snap) = &active_audio_snap {
                            snap.position_secs.round().max(0.0) as u32
                        } else {
                            media.duration_secs.unwrap_or(0)
                        };
                        let (time_rect, _) =
                            ui.allocate_exact_size(Vec2::new(time_w, 20.0), Sense::hover());
                        paint_ink_centered_text(
                            ui.painter(),
                            time_rect.center(),
                            &format_media_duration(shown_secs),
                            FontId::proportional(11.5),
                            meta_color,
                        );

                        // 4. Playback speed toggle pill (1x / 1.5x / 2x)
                        let speed_supported = inline_audio
                            .as_ref()
                            .filter(|(ac, am, _)| ac == &msg.chat_jid && am == &msg.id)
                            .is_none_or(|(_, _, ap)| ap.supports_speed());
                        let (spd_rect, mut spd_resp) = ui.allocate_exact_size(
                            Vec2::new(speed_w, 20.0),
                            if speed_supported {
                                Sense::click()
                            } else {
                                Sense::hover()
                            },
                        );
                        spd_resp = if speed_supported {
                            spd_resp
                                .on_hover_cursor(CursorIcon::PointingHand)
                                .on_hover_text("Change playback speed")
                        } else {
                            spd_resp
                                .on_hover_cursor(CursorIcon::NotAllowed)
                                .on_hover_text("Speed control is not supported for this audio format")
                        };
                        let spd_hov = ctx.animate_bool_responsive(
                            spd_resp.id.with("vn_spd_hov"),
                            speed_supported && spd_resp.hovered(),
                        );
                        let (spd_bg, spd_fg, spd_stroke) = if msg.from_me {
                            (
                                Color32::from_rgba_unmultiplied(
                                    255,
                                    255,
                                    255,
                                    if speed_supported {
                                        (42.0 + 26.0 * spd_hov) as u8
                                    } else {
                                        26
                                    },
                                ),
                                if speed_supported {
                                    Color32::WHITE
                                } else {
                                    pal.text_outgoing_muted
                                },
                                Stroke::NONE,
                            )
                        } else {
                            (
                                lerp_color(pal.bg_surface, pal.bg_hover, spd_hov),
                                if speed_supported {
                                    pal.text_primary
                                } else {
                                    pal.text_muted
                                },
                                Stroke::new(1.0, pal.divider),
                            )
                        };
                        ui.painter()
                            .rect_filled(spd_rect, CornerRadius::same(10), spd_bg);
                        if spd_stroke != Stroke::NONE {
                            ui.painter().rect_stroke(
                                spd_rect,
                                CornerRadius::same(10),
                                spd_stroke,
                                egui::StrokeKind::Inside,
                            );
                        }
                        let spd_txt = if !speed_supported {
                            "1x"
                        } else if (pref_speed - 1.5).abs() < 0.1 {
                            "1.5x"
                        } else if pref_speed >= 1.8 {
                            "2x"
                        } else {
                            "1x"
                        };
                        paint_ink_centered_text(
                            ui.painter(),
                            spd_rect.center(),
                            spd_txt,
                            FontId::proportional(10.5),
                            spd_fg,
                        );
                        if speed_supported && spd_resp.clicked() {
                            let next_speed = if pref_speed < 1.25 {
                                1.5_f32
                            } else if pref_speed < 1.75 {
                                2.0_f32
                            } else {
                                1.0_f32
                            };
                            ctx.data_mut(|d| d.insert_temp(speed_key, next_speed));
                            if let Some((ac, am, ap)) = inline_audio.as_ref()
                                && ac == &msg.chat_jid
                                && am == &msg.id
                            {
                                ap.set_speed(next_speed);
                            }
                        }
                    },
                );

                if action.is_none()
                    && media.local_path.is_none()
                    && !media.downloading
                    && media.can_download()
                    && cache.prefs.auto_download.allows_media_kind(MediaKind::Audio)
                    && media.file_length <= 8 * 1024 * 1024
                    && *auto_dl_budget > 0
                    && ui.is_rect_visible(audio_row_resp.response.rect)
                    && auto_dl_attempted.insert(msg.id.clone())
                {
                    *auto_dl_budget -= 1;
                    let _ = cmd_tx.send(UiCommand::DownloadMedia {
                        chat_jid: msg.chat_jid.clone(),
                        msg_id: msg.id.clone(),
                        sender_jid: msg.sender_jid.clone(),
                        from_me: msg.from_me,
                        media: media.clone(),
                        silent: true,
                    });
                    action = Some(ChatAction::StartDownload {
                        chat_jid: msg.chat_jid.clone(),
                        msg_id: msg.id.clone(),
                    });
                }

                if let Some(seek_secs) = pending_audio_cmd
                    && let Some(local) = &media.local_path
                {
                    let same_active = inline_audio
                        .as_ref()
                        .is_some_and(|(ac, am, _)| ac == &msg.chat_jid && am == &msg.id);
                    if same_active {
                        if let Some((_, _, ap)) = inline_audio.as_ref() {
                            if let Some(target) = seek_secs {
                                ap.seek(target);
                            } else {
                                ap.toggle_play();
                            }
                        }
                    } else {
                        if !msg.from_me {
                            let _ = cmd_tx.send(UiCommand::MarkMediaPlayed {
                                chat_jid: msg.chat_jid.clone(),
                                msg_id: msg.id.clone(),
                                sender_jid: (!msg.sender_jid.is_empty())
                                    .then(|| msg.sender_jid.clone()),
                            });
                        }
                        let player = InlineAudioPlayer::open_with_speed(
                            local.clone(),
                            pref_speed,
                            ctx.clone(),
                        );
                        if let Some(target) = seek_secs {
                            player.seek(target);
                        }
                        *inline_audio = Some((msg.chat_jid.clone(), msg.id.clone(), player));
                    }
                }

                if let Some(err) = active_audio_snap.as_ref().and_then(|s| s.error.as_deref()) {
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new(err)
                            .size(10.5)
                            .color(if msg.from_me { Color32::WHITE } else { pal.danger }),
                    );
                }
            }
            MediaKind::Document => {
                let doc_w = card_w.clamp(244.0, 296.0);
                let light_out = msg.from_me && text_color.r() < 128;
                let is_dark_surface = !msg.from_me && pal.bg_surface.r() < 128;
                let card_bg = if msg.from_me {
                    if light_out {
                        Color32::from_rgba_unmultiplied(0, 0, 0, 12)
                    } else {
                        Color32::from_rgba_unmultiplied(0, 0, 0, 38)
                    }
                } else if is_dark_surface {
                    Color32::from_rgba_unmultiplied(255, 255, 255, 14)
                } else {
                    Color32::from_rgba_unmultiplied(0, 0, 0, 11)
                };
                let card_stroke = if msg.from_me {
                    if light_out {
                        Color32::from_rgba_unmultiplied(0, 0, 0, 26)
                    } else {
                        Color32::from_rgba_unmultiplied(255, 255, 255, 36)
                    }
                } else {
                    pal.divider
                };
                let ext_badge = document_extension_badge(&media.filename);
                let display_name = if media.filename.trim().is_empty() {
                    media.kind.label().to_string()
                } else {
                    media.filename.clone()
                };
                let meta_sub = format_document_meta(media, &ext_badge, &size_label);

                let thumb_tex = media.thumbnail_path.as_ref().and_then(|thumb| {
                    load_image_texture(
                        ctx,
                        thumb,
                        textures,
                        failed_images,
                        Some((decoding_images, decoded_tx)),
                    )
                });
                let can_open_preview =
                    media.local_path.is_some() || media.can_download();

                let mut preview_clicked = false;
                let mut dl_clicked = false;

                let doc_resp = egui::Frame::new()
                    .fill(card_bg)
                    .stroke(Stroke::new(1.0, card_stroke))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(egui::Margin::ZERO)
                    .show(ui, |ui| {
                        ui.set_min_width(doc_w);
                        ui.set_max_width(doc_w);
                        ui.spacing_mut().item_spacing.y = 0.0;

                        if let Some(tex) = thumb_tex {
                            let thumb_h = 112.0;
                            let (thumb_rect, thumb_resp) = ui.allocate_exact_size(
                                Vec2::new(doc_w, thumb_h),
                                if can_open_preview {
                                    Sense::click()
                                } else {
                                    Sense::hover()
                                },
                            );
                            let top_round = CornerRadius {
                                nw: 10,
                                ne: 10,
                                sw: 0,
                                se: 0,
                            };
                            ui.painter()
                                .rect_filled(thumb_rect, top_round, Color32::WHITE);
                            let uv = compute_top_crop_uv(
                                tex.resolution_vec2(),
                                thumb_rect.size(),
                            );
                            egui::Image::new((tex.id(), thumb_rect.size()))
                                .uv(uv)
                                .corner_radius(top_round)
                                .paint_at(ui, thumb_rect);
                            ui.painter().line_segment(
                                [thumb_rect.left_bottom(), thumb_rect.right_bottom()],
                                Stroke::new(1.0, card_stroke),
                            );
                            if can_open_preview {
                                let t_resp = thumb_resp
                                    .on_hover_cursor(CursorIcon::PointingHand)
                                    .on_hover_text("Click to preview document");
                                if t_resp.clicked() {
                                    preview_clicked = true;
                                }
                            }
                        }

                        let pad_x = 10.0;
                        let pad_y = 8.0;
                        let footer_h = 44.0;
                        let show_dl_slot = media.downloading
                            || (media.local_path.is_none() && media.can_download());
                        let right_reserve = if show_dl_slot { 44.0 } else { 0.0 };
                        let (footer_rect, _) = ui.allocate_exact_size(
                            Vec2::new(doc_w, footer_h + pad_y * 2.0),
                            Sense::hover(),
                        );

                        let preview_hit_rect = Rect::from_min_max(
                            footer_rect.min,
                            pos2(
                                (footer_rect.right() - right_reserve - 4.0)
                                    .max(footer_rect.left() + 40.0),
                                footer_rect.bottom(),
                            ),
                        );
                        if can_open_preview {
                            let hit = ui
                                .interact(
                                    preview_hit_rect,
                                    ui.scope_id().with(("doc_card_preview", &msg.id)),
                                    Sense::click(),
                                )
                                .on_hover_cursor(CursorIcon::PointingHand)
                                .on_hover_text(if display_name.len() > 24 {
                                    format!("{display_name}\nClick to preview document")
                                } else {
                                    "Click to preview document".to_string()
                                });
                            if hit.clicked() {
                                preview_clicked = true;
                            }
                        }

                        let icon_rect = Rect::from_min_size(
                            pos2(
                                footer_rect.left() + pad_x,
                                footer_rect.center().y - 18.0,
                            ),
                            Vec2::new(30.0, 36.0),
                        );
                        paint_doc_file_icon(ui.painter(), icon_rect, &ext_badge);

                        let text_left = icon_rect.right() + 10.0;
                        let text_right =
                            (footer_rect.right() - pad_x - right_reserve).max(text_left + 40.0);
                        let text_w = (text_right - text_left).max(40.0);
                        let name_font = FontId::new(13.0, egui::FontFamily::Proportional);
                        let fitted_name = truncate_to_width(
                            ui.painter(),
                            &display_name,
                            &name_font,
                            text_w,
                        );
                        let name_g = ui.painter().layout_no_wrap(
                            fitted_name,
                            name_font,
                            text_color,
                        );
                        let meta_font = FontId::proportional(11.0);
                        let fitted_meta = truncate_to_width(
                            ui.painter(),
                            &meta_sub,
                            &meta_font,
                            text_w,
                        );
                        let meta_g = ui.painter().layout_no_wrap(
                            fitted_meta,
                            meta_font,
                            meta_color,
                        );
                        let total_text_h = name_g.size().y + 2.0 + meta_g.size().y;
                        let text_top = footer_rect.center().y - total_text_h * 0.5;
                        ui.painter().galley(
                            pos2(text_left, text_top),
                            name_g.clone(),
                            text_color,
                        );
                        ui.painter().galley(
                            pos2(text_left, text_top + name_g.size().y + 2.0),
                            meta_g,
                            meta_color,
                        );

                        if show_dl_slot {
                            let btn_center = pos2(
                                footer_rect.right() - pad_x - 16.0,
                                footer_rect.center().y,
                            );
                            let dl_rect = Rect::from_center_size(btn_center, Vec2::splat(32.0));
                            if media.downloading {
                                let mut sp_ui = ui.new_child(
                                    egui::UiBuilder::new().max_rect(dl_rect),
                                );
                                sp_ui.centered_and_justified(|ui| ui.spinner());
                            } else if media.local_path.is_none() && media.can_download() {
                                let dl_resp = ui
                                    .interact(
                                        dl_rect,
                                        ui.scope_id().with(("doc_card_dl", &msg.id)),
                                        Sense::click(),
                                    )
                                    .on_hover_cursor(CursorIcon::PointingHand)
                                    .on_hover_text("Download to disk");
                                let dl_fill = if dl_resp.hovered() {
                                    if msg.from_me && !light_out {
                                        Color32::from_rgba_unmultiplied(255, 255, 255, 34)
                                    } else {
                                        Color32::from_rgba_unmultiplied(0, 0, 0, 18)
                                    }
                                } else {
                                    Color32::TRANSPARENT
                                };
                                let dl_stroke_col = if msg.from_me && !light_out {
                                    Color32::from_rgba_unmultiplied(255, 255, 255, 165)
                                } else {
                                    pal.border_interactive
                                };
                                ui.painter().circle(
                                    dl_rect.center(),
                                    15.0,
                                    dl_fill,
                                    Stroke::new(1.2, dl_stroke_col),
                                );
                                paint_download_icon(
                                    ui.painter(),
                                    dl_rect.center(),
                                    16.0,
                                    text_color,
                                );
                                if dl_resp.clicked() {
                                    dl_clicked = true;
                                }
                            }
                        }
                    });

                if dl_clicked {
                    let _ = cmd_tx.send(UiCommand::DownloadMedia {
                        chat_jid: msg.chat_jid.clone(),
                        msg_id: msg.id.clone(),
                        sender_jid: msg.sender_jid.clone(),
                        from_me: msg.from_me,
                        media: media.clone(),
                        silent: false,
                    });
                    action = Some(ChatAction::StartDownload {
                        chat_jid: msg.chat_jid.clone(),
                        msg_id: msg.id.clone(),
                    });
                } else if preview_clicked {
                    action = Some(ChatAction::OpenDocumentPreview {
                        chat_jid: msg.chat_jid.clone(),
                        msg_id: msg.id.clone(),
                    });
                }
                if action.is_none()
                    && media.local_path.is_none()
                    && !media.downloading
                    && media.can_download()
                    && cache.prefs.auto_download.allows_media_kind(MediaKind::Document)
                    && media.file_length <= 15 * 1024 * 1024
                    && *auto_dl_budget > 0
                    && ui.is_rect_visible(doc_resp.response.rect)
                    && auto_dl_attempted.insert(msg.id.clone())
                {
                    *auto_dl_budget -= 1;
                    let _ = cmd_tx.send(UiCommand::DownloadMedia {
                        chat_jid: msg.chat_jid.clone(),
                        msg_id: msg.id.clone(),
                        sender_jid: msg.sender_jid.clone(),
                        from_me: msg.from_me,
                        media: media.clone(),
                        silent: true,
                    });
                    action = Some(ChatAction::StartDownload {
                        chat_jid: msg.chat_jid.clone(),
                        msg_id: msg.id.clone(),
                    });
                }
            }
        }
            let has_caption_body = !msg.text.trim().is_empty()
                || media
                    .caption
                    .as_deref()
                    .is_some_and(|c| !c.trim().is_empty());
            if has_caption_body && captioned_media_w.is_none() {
                ui.add_space(5.0);
            }
        }
    }

    if let Some(poll) = &msg.poll
        && !msg.deleted
    {
        let card_w = ui.available_width().clamp(210.0, 290.0);
        let single_select = poll.selectable_count == 1;
        let own_pn = cache.own_jid.as_str();
        let own_lid = cache.own_lid.as_str();
        let my_votes: Vec<String> = poll
            .votes
            .iter()
            .find(|(k, _)| {
                k.as_str() == own_pn
                    || k.as_str() == own_lid
                    || k.as_str() == "me"
                    || k.is_empty()
            })
            .map(|(_, v)| v.clone())
            .unwrap_or_default();
        let total_voters = poll.votes.values().filter(|v| !v.is_empty()).count();
        let can_vote = poll.message_secret.is_some();

        ui.vertical(|ui| {
            ui.set_width(card_w);
            ui.spacing_mut().item_spacing.y = 5.0;
            ui.add(
                egui::Label::new(
                    RichText::new(&poll.question)
                        .size(14.0)
                        .strong()
                        .color(text_color),
                )
                .wrap(),
            );
            ui.add(
                egui::Label::new(
                    RichText::new(if single_select {
                        "Select one"
                    } else {
                        "Select one or more"
                    })
                    .size(11.0)
                    .color(meta_color),
                )
                .selectable(false),
            );
            ui.add_space(2.0);
            for (opt_idx, opt) in poll.options.iter().enumerate() {
                let votes_for_opt = poll
                    .votes
                    .values()
                    .filter(|picked| picked.iter().any(|x| x == opt))
                    .count();
                let picked_by_me = my_votes.iter().any(|x| x == opt);
                let frac = if total_voters > 0 {
                    (votes_for_opt as f32 / total_voters as f32).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let (row_r, row_resp) =
                    ui.allocate_exact_size(Vec2::new(card_w, 30.0), Sense::click());
                let light_out = crate::ui::bubble_style::bubble_luminance(bubble_vis.bg) > 0.40;
                let blue_out = bubble_vis.bg.b() > 160 && !light_out;
                let row_bg = if msg.from_me {
                    if blue_out || light_out {
                        Color32::from_rgba_unmultiplied(0, 0, 0, if picked_by_me { 44 } else { 22 })
                    } else if picked_by_me {
                        Color32::from_rgba_unmultiplied(255, 255, 255, 42)
                    } else {
                        Color32::from_rgba_unmultiplied(255, 255, 255, 24)
                    }
                } else if picked_by_me {
                    pal.accent_soft
                } else {
                    pal.bg_elevated
                };
                let bar_fill = if msg.from_me {
                    if blue_out || light_out {
                        Color32::from_rgba_unmultiplied(0, 0, 0, 60)
                    } else {
                        Color32::from_rgba_unmultiplied(255, 255, 255, 64)
                    }
                } else {
                    pal.accent_soft
                };
                ui.painter().rect_filled(row_r, CornerRadius::same(8), row_bg);
                if frac > 0.01 {
                    let fill_r = Rect::from_min_size(
                        row_r.min,
                        Vec2::new((row_r.width() * frac).max(8.0), row_r.height()),
                    );
                    ui.painter().rect_filled(fill_r, CornerRadius::same(8), bar_fill);
                }
                let check_c = pos2(row_r.left() + 14.0, row_r.center().y);
                let ring_col = if msg.from_me {
                    text_color
                } else if picked_by_me {
                    pal.accent
                } else {
                    pal.border_interactive
                };
                if picked_by_me {
                    ui.painter().circle_filled(check_c, 7.0, ring_col);
                    ui.painter().circle_filled(
                        check_c,
                        3.0,
                        if msg.from_me {
                            bubble_vis.bg
                        } else {
                            Color32::WHITE
                        },
                    );
                } else {
                    ui.painter()
                        .circle_stroke(check_c, 7.0, Stroke::new(1.5, ring_col));
                }
                let count_g = ui.painter().layout_no_wrap(
                    votes_for_opt.to_string(),
                    FontId::proportional(11.5),
                    meta_color,
                );
                let count_pos = pos2(
                    row_r.right() - count_g.size().x - 10.0,
                    row_r.center().y - count_g.size().y * 0.5,
                );
                ui.painter().galley(count_pos, count_g.clone(), meta_color);
                let max_lbl_w = (row_r.width() - 42.0 - count_g.size().x).max(40.0);
                let opt_txt = truncate_to_width(
                    ui.painter(),
                    opt,
                    &FontId::proportional(12.5),
                    max_lbl_w,
                );
                let opt_g = ui.painter().layout_no_wrap(
                    opt_txt,
                    FontId::proportional(12.5),
                    text_color,
                );
                ui.painter().galley(
                    pos2(row_r.left() + 28.0, row_r.center().y - opt_g.size().y * 0.5),
                    opt_g,
                    text_color,
                );
                let _ = opt_idx;
                let row_resp = row_resp.on_hover_cursor(if can_vote {
                    CursorIcon::PointingHand
                } else {
                    CursorIcon::Default
                });
                if row_resp.clicked()
                    && let Some(secret) = &poll.message_secret
                {
                    let mut next = if single_select {
                        if picked_by_me {
                            Vec::new()
                        } else {
                            vec![opt.clone()]
                        }
                    } else {
                        let mut cur = my_votes.clone();
                        if let Some(p) = cur.iter().position(|x| x == opt) {
                            cur.remove(p);
                        } else {
                            cur.push(opt.clone());
                        }
                        cur
                    };
                    next.sort();
                    next.dedup();
                    let creator = if poll.creator_jid.is_empty() {
                        msg.sender_jid.clone()
                    } else {
                        poll.creator_jid.clone()
                    };
                    action = Some(ChatAction::VotePoll {
                        chat_jid: msg.chat_jid.clone(),
                        poll_msg_id: msg.id.clone(),
                        creator_jid: creator,
                        message_secret: secret.clone(),
                        selected_options: next,
                    });
                }
            }
            if total_voters > 0 {
                ui.label(
                    RichText::new(if total_voters == 1 {
                        "1 vote".to_string()
                    } else {
                        format!("{total_voters} votes")
                    })
                    .size(11.0)
                    .color(meta_color),
                );
            }
        });
    }

    if !msg.contacts.is_empty() && !msg.deleted {
        if let Some(card_act) = render_contact_cards_block(ui, pal, msg, text_color, meta_color) {
            action = Some(card_act);
        }
    }

    let raw_body = if !msg.contacts.is_empty() && !msg.deleted {
        ""
    } else if !msg.text.trim().is_empty() {
        msg.text.as_str()
    } else if let Some(cap) = msg.media.as_ref().and_then(|m| m.caption.as_deref())
        && !cap.trim().is_empty()
    {
        cap
    } else {
        ""
    };

    if !raw_body.is_empty() {
        let is_rich = raw_body.contains('@') || crate::ui::wa_format::has_rich_formatting(raw_body);
        let compact_single_line = captioned_media_w.is_none()
            && msg.media.is_none()
            && msg.quoted_preview.is_none()
            && !is_rich;
        let paint_formatted_body =
            |ui: &mut egui::Ui, action: &mut Option<ChatAction>, link_hovered: &mut bool| {
                let single_w = if compact_single_line {
                    ui.painter()
                        .layout_no_wrap(
                            raw_body.to_string(),
                            FontId::proportional(13.5),
                            text_color,
                        )
                        .size()
                        .x
                } else {
                    f32::INFINITY
                };
                if compact_single_line && single_w + 1.0 <= ui.available_width() {
                    if single_w < 18.0 {
                        let g = ui.painter().layout_no_wrap(
                            raw_body.to_string(),
                            FontId::proportional(13.5),
                            text_color,
                        );
                        let slot_w = 18.0_f32.max(g.size().x);
                        let (slot_r, _) = ui.allocate_exact_size(
                            Vec2::new(slot_w, g.size().y),
                            Sense::hover(),
                        );
                        let label_rect = egui::Rect::from_min_size(
                            pos2(slot_r.center().x - g.size().x * 0.5, slot_r.top()),
                            g.size(),
                        );
                        let mut centered_ui =
                            ui.new_child(UiBuilder::new().max_rect(label_rect));
                        centered_ui.add(
                            egui::Label::new(
                                RichText::new(raw_body).size(13.5).color(text_color),
                            )
                            .extend(),
                        );
                    } else {
                        ui.add(
                            egui::Label::new(
                                RichText::new(raw_body).size(13.5).color(text_color),
                            )
                            .extend(),
                        );
                    }
                } else {
                    let mention_fn = |digits: &str| cache.resolve_mention_target(digits);
                    if let Some(click) = crate::ui::wa_format::render_formatted_message_text(
                        ui,
                        ctx,
                        &msg.id,
                        raw_body,
                        &fmt_colors,
                        13.5,
                        Some(&mention_fn),
                        link_hovered,
                    ) {
                        match click {
                            crate::ui::wa_format::FormattedClick::OpenUrl(url) => {
                                ctx.open_url(egui::OpenUrl::new_tab(url));
                            }
                            crate::ui::wa_format::FormattedClick::WaLink(target) => {
                                *action = Some(match target {
                                    WaLinkTarget::GroupInvite { code } => {
                                        ChatAction::JoinGroupInvite(code)
                                    }
                                    other @ WaLinkTarget::Chat { .. } => {
                                        ChatAction::OpenWaLink(other)
                                    }
                                });
                            }
                            crate::ui::wa_format::FormattedClick::OpenMention(jid) => {
                                *action = Some(ChatAction::OpenWaLink(WaLinkTarget::Chat {
                                    jid,
                                    prefill_text: None,
                                }));
                            }
                        }
                    }
                }
            };
        if let Some(mw) = captioned_media_w {
            egui::Frame::new()
                .inner_margin(egui::Margin {
                    left: 7,
                    right: 7,
                    top: 6,
                    bottom: 2,
                })
                .show(ui, |ui| {
                    ui.set_max_width((mw - 14.0).max(80.0));
                    ui.with_layout(Layout::top_down(Align::LEFT), |ui| {
                        paint_formatted_body(ui, &mut action, link_hovered);
                    });
                });
        } else {
            paint_formatted_body(ui, &mut action, link_hovered);
        }
    }

    action
}

#[allow(clippy::too_many_arguments)]
fn paint_bubble_privacy_shield(
    painter: &egui::Painter,
    pal: &WaPalette,
    cache: &UiCache,
    rect: Rect,
    radius: CornerRadius,
    is_media: bool,
    from_me: bool,
    bubble_bg: Color32,
    hovered: bool,
) {
    let p = &cache.prefs.privacy;
    if !p.enabled || hovered {
        return;
    }
    let mask_media = is_media && p.blur_media;
    let mask_text = !is_media && p.blur_messages;
    if !mask_media && !mask_text {
        return;
    }

    let shield_fill = if is_media {
        pal.bg_elevated
    } else {
        bubble_bg
    };
    let fg = if !is_media && from_me {
        Color32::from_rgba_unmultiplied(255, 255, 255, 230)
    } else {
        pal.text_muted
    };
    painter.rect_filled(rect, radius, shield_fill);
    if is_media {
        painter.rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, pal.divider),
            egui::StrokeKind::Inside,
        );
    }
    let icon_center = if rect.width() >= 96.0 {
        pos2(rect.center().x - 28.0, rect.center().y)
    } else {
        rect.center()
    };
    paint_eye_slash_icon(painter, icon_center, 14.0, fg, true);
    if rect.width() >= 96.0 {
        paint_ink_centered_text(
            painter,
            pos2(rect.center().x + 12.0, rect.center().y),
            "Hidden",
            FontId::proportional(11.5),
            fg,
        );
    }
}

pub(crate) fn format_file_size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{} KB", (bytes / 1024).max(1))
    }
}

fn paint_media_badge(painter: &egui::Painter, card_rect: Rect, text: &str) {
    let font = FontId::proportional(11.0);
    let galley = painter.layout_no_wrap(text.to_string(), font.clone(), Color32::WHITE);
    let pill_w = (galley.size().x + 16.0).min((card_rect.width() - 16.0).max(60.0));
    let pill_rect = Rect::from_min_size(
        pos2(card_rect.left() + 8.0, card_rect.bottom() - 28.0),
        Vec2::new(pill_w, 20.0),
    );
    painter.rect_filled(
        pill_rect,
        CornerRadius::same(10),
        Color32::from_rgba_unmultiplied(0, 0, 0, 180),
    );
    paint_ink_centered_text(painter, pill_rect.center(), text, font, Color32::WHITE);
}

pub(crate) fn resolve_reactor_entry(
    cache: &UiCache,
    sender_jid: &str,
) -> (bool, String, String, String) {
    let trimmed = sender_jid.trim();
    if trimmed == "me" || cache.is_own_chat(trimmed) {
        let av_jid = if cache.own_jid.is_empty() {
            trimmed.to_string()
        } else {
            cache.own_jid.clone()
        };
        return (
            true,
            av_jid,
            "You".to_string(),
            "Click to remove".to_string(),
        );
    }
    let canon = cache.canonical_chat_jid(trimmed);
    let key = if canon.is_empty() {
        trimmed.to_string()
    } else {
        canon
    };
    let name = cache.display_name(&key);
    let sub = cache
        .formatted_phone_number(&key)
        .filter(|p| p != &name)
        .unwrap_or_default();
    (false, key, name, sub)
}

pub(crate) fn format_reaction_hover_tooltip(
    cache: &UiCache,
    reactions: &[(String, String)],
) -> String {
    let blur = cache.prefs.privacy.enabled && cache.prefs.privacy.blur_names;
    let mut rows: Vec<(bool, String, String)> = reactions
        .iter()
        .filter(|(_, emoji)| !emoji.trim().is_empty())
        .map(|(sender, emoji)| {
            let (is_self, _, name, _) = resolve_reactor_entry(cache, sender);
            let visible_name = if blur && !is_self {
                "Hidden".to_string()
            } else {
                name
            };
            (is_self, emoji.trim().to_string(), visible_name)
        })
        .collect();
    rows.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.2.to_lowercase().cmp(&b.2.to_lowercase()))
    });
    if rows.is_empty() {
        return String::new();
    }
    let max_preview = 4usize;
    let shown_count = rows.len().min(max_preview);
    let mut lines: Vec<String> = rows
        .iter()
        .take(shown_count)
        .map(|(_, emoji, name)| format!("{emoji}  {name}"))
        .collect();
    if rows.len() > max_preview {
        lines.push(format!(
            "+{} more \u{2022} Click to view details",
            rows.len() - max_preview
        ));
    } else {
        lines.push("Click to view details".to_string());
    }
    lines.join("\n")
}

fn render_reaction_pills(
    ui: &mut egui::Ui,
    pal: &WaPalette,
    cache: &UiCache,
    id_salt: (&str, &str),
    reactions: &[(String, String)],
) -> bool {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for (_, emoji) in reactions {
        *counts.entry(emoji.as_str()).or_insert(0) += 1;
    }
    if counts.is_empty() {
        return false;
    }
    ui.add_space(2.0);
    let pill_id = ui.make_persistent_id(("wa_reaction_pill", id_salt.0, id_salt.1));
    let hovered_prev = ui
        .ctx()
        .memory(|m| m.data.get_temp::<bool>(pill_id))
        .unwrap_or(false);
    let frame_resp = egui::Frame::new()
        .fill(if hovered_prev {
            pal.bg_hover
        } else {
            pal.bg_surface
        })
        .stroke(Stroke::new(
            1.5,
            if hovered_prev {
                pal.border_interactive
            } else {
                pal.divider
            },
        ))
        .corner_radius(CornerRadius::same(11))
        .inner_margin(egui::Margin::symmetric(7, 2))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().interact_size.y = 16.0;
                for (emoji, cnt) in counts {
                    let txt = if cnt > 1 {
                        format!("{emoji} {cnt}")
                    } else {
                        emoji.to_string()
                    };
                    ui.label(RichText::new(txt).size(11.5).color(pal.text_primary));
                }
            });
        })
        .response;
    let resp = ui
        .interact(frame_resp.rect, pill_id, Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text_at_pointer(format_reaction_hover_tooltip(cache, reactions));
    let is_hov = resp.hovered();
    ui.ctx()
        .memory_mut(|m| m.data.insert_temp(pill_id, is_hov));
    resp.clicked()
}

pub(crate) fn media_card_border_color(pal: &WaPalette) -> Color32 {
    if pal.bg_surface.r() < 128 {
        Color32::from_rgba_unmultiplied(255, 255, 255, 36)
    } else {
        Color32::from_rgba_unmultiplied(0, 0, 0, 34)
    }
}

pub(crate) fn fit_media_card_size(nat_w: f32, nat_h: f32, max_w: f32) -> Vec2 {
    if nat_w <= 0.0 || nat_h <= 0.0 {
        return Vec2::new(max_w.min(256.0), 160.0);
    }
    let r = nat_w / nat_h;
    if r < 0.85 {
        let h = 280.0_f32;
        let w = (h * r).clamp(150.0, 224.0).min(max_w);
        Vec2::new(w, h)
    } else if r <= 1.18 {
        let side = max_w.min(220.0);
        Vec2::new(side, side)
    } else {
        let w = max_w.min(264.0);
        let h = (w / r).clamp(132.0, 220.0);
        Vec2::new(w, h)
    }
}

pub(crate) fn compute_cover_uv(tex_size: Vec2, card_size: Vec2) -> Rect {
    if tex_size.x <= 0.0 || tex_size.y <= 0.0 || card_size.x <= 0.0 || card_size.y <= 0.0 {
        return Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    }
    let tex_r = tex_size.x / tex_size.y;
    let card_r = card_size.x / card_size.y;
    if (tex_r - card_r).abs() < 0.005 {
        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0))
    } else if tex_r > card_r {
        let vis_w = card_r / tex_r;
        let pad_x = (1.0 - vis_w) * 0.5;
        Rect::from_min_max(pos2(pad_x, 0.0), pos2(1.0 - pad_x, 1.0))
    } else {
        let vis_h = tex_r / card_r;
        let pad_y = (1.0 - vis_h) * 0.5;
        Rect::from_min_max(pos2(0.0, pad_y), pos2(1.0, 1.0 - pad_y))
    }
}

fn resolve_media_card_size(
    media: &MediaAttachment,
    max_card_w: f32,
    textures: &HashMap<PathBuf, TextureHandle>,
    media_dims: &HashMap<PathBuf, Option<(u32, u32)>>,
) -> Vec2 {
    match media.kind {
        MediaKind::Image => {
            if let Some(local) = &media.local_path
                && let Some(tex) = textures.get(local)
            {
                let sz = tex.resolution_vec2();
                return fit_media_card_size(sz.x, sz.y, max_card_w);
            }
            if let (Some(w), Some(h)) = (media.width, media.height)
                && w > 0
                && h > 0
            {
                return fit_media_card_size(w as f32, h as f32, max_card_w);
            }
            if let Some(local) = &media.local_path
                && let Some((w, h)) = media_dims.get(local).copied().flatten()
            {
                return fit_media_card_size(w as f32, h as f32, max_card_w);
            }
            if let Some(thumb) = &media.thumbnail_path {
                if let Some(tex) = textures.get(thumb) {
                    let sz = tex.resolution_vec2();
                    return fit_media_card_size(sz.x, sz.y, max_card_w);
                }
                if let Some((w, h)) = media_dims.get(thumb).copied().flatten() {
                    return fit_media_card_size(w as f32, h as f32, max_card_w);
                }
            }
            let w = max_card_w.min(256.0);
            Vec2::new(w, (w * 0.75).round())
        }
        MediaKind::Video => {
            if media.is_video_note() {
                return Vec2::splat(212.0);
            }
            if let (Some(w), Some(h)) = (media.width, media.height)
                && w > 0
                && h > 0
            {
                return fit_media_card_size(w as f32, h as f32, max_card_w);
            }
            if let Some(thumb) = &media.thumbnail_path {
                if let Some(tex) = textures.get(thumb) {
                    let sz = tex.resolution_vec2();
                    return fit_media_card_size(sz.x, sz.y, max_card_w);
                }
                if let Some((w, h)) = media_dims.get(thumb).copied().flatten() {
                    return fit_media_card_size(w as f32, h as f32, max_card_w);
                }
            }
            Vec2::new(max_card_w.min(256.0), 154.0)
        }
        MediaKind::Sticker => Vec2::splat(150.0),
        MediaKind::Audio => Vec2::new(max_card_w.clamp(228.0, 276.0), 36.0),
        MediaKind::Document => Vec2::new(max_card_w.clamp(244.0, 296.0), 60.0),
    }
}

fn document_extension_badge(filename: &str) -> String {
    Path::new(filename)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.trim().to_ascii_uppercase())
        .filter(|s| !s.is_empty() && s.len() <= 5)
        .unwrap_or_else(|| "DOC".to_string())
}

pub(crate) fn format_document_meta(
    media: &MediaAttachment,
    ext_badge: &str,
    size_label: &str,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(pages) = media.page_count.filter(|&p| p > 0) {
        parts.push(if pages == 1 {
            "1 page".to_string()
        } else {
            format!("{pages} pages")
        });
    }
    if !size_label.is_empty() {
        parts.push(size_label.to_string());
    }
    parts.push(ext_badge.to_string());
    parts.join(" · ")
}

fn compute_top_crop_uv(img_size: Vec2, target_size: Vec2) -> Rect {
    if img_size.x <= 0.0 || img_size.y <= 0.0 || target_size.x <= 0.0 || target_size.y <= 0.0 {
        return Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    }
    let img_ratio = img_size.x / img_size.y;
    let dst_ratio = target_size.x / target_size.y;
    if img_ratio < dst_ratio {
        let vis_v = (img_ratio / dst_ratio).clamp(0.15, 1.0);
        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, vis_v))
    } else {
        let vis_u = (dst_ratio / img_ratio).clamp(0.15, 1.0);
        let u_pad = (1.0 - vis_u) * 0.5;
        Rect::from_min_max(pos2(u_pad, 0.0), pos2(1.0 - u_pad, 1.0))
    }
}

fn estimate_outgoing_content_width(
    painter: &egui::Painter,
    cache: &UiCache,
    msg: &ChatMessage,
    textures: &HashMap<PathBuf, TextureHandle>,
    media_dims: &mut HashMap<PathBuf, Option<(u32, u32)>>,
    max_bubble_w: f32,
) -> f32 {
    if msg.deleted {
        let g = painter.layout_no_wrap(
            "Message deleted".to_string(),
            FontId::proportional(13.0),
            Color32::WHITE,
        );
        return (g.size().x + 8.0).clamp(24.0, max_bubble_w);
    }

    let mut w = 0.0_f32;
    let has_contacts = !msg.contacts.is_empty() && !msg.deleted;
    if msg.poll.is_some() || has_contacts {
        w = w.max(240.0_f32.min(max_bubble_w));
    }
    if msg.is_forwarded() {
        let fwd_label = if msg.is_frequently_forwarded() {
            "Forwarded many times"
        } else {
            "Forwarded"
        };
        let fwd_g = painter.layout_no_wrap(
            fwd_label.to_string(),
            crate::ui::theme::wa_font_id(painter.ctx(), 11.5, false, true, false),
            Color32::WHITE,
        );
        let icon_gap = if msg.is_frequently_forwarded() {
            24.0
        } else {
            21.0
        };
        w = w.max(fwd_g.size().x + icon_gap);
    }
    if let Some(quote) = &msg.quoted_preview {
        let clean_q = cache.resolve_mentions(quote);
        let qg = painter.layout(
            clean_q,
            FontId::proportional(12.0),
            Color32::WHITE,
            (max_bubble_w - 22.0).max(40.0),
        );
        w = w.max(qg.size().x + 22.0);
    }
    if let Some(media) = &msg.media {
        if media.view_once {
            let opened = msg.is_view_once_opened();
            let label = if opened {
                "Opened"
            } else {
                media.view_once_media_label()
            };
            let vg = painter.layout_no_wrap(
                label.to_string(),
                FontId::proportional(13.5),
                Color32::WHITE,
            );
            w = w.max(vg.size().x + 30.0);
        } else {
            let card_w = max_bubble_w.min(256.0).max(160.0);
            let card_sz = resolve_media_card_size(media, card_w, textures, media_dims);
            if matches!(media.kind, MediaKind::Image | MediaKind::Video) {
                return card_sz.x.clamp(150.0, max_bubble_w);
            }
            w = w.max(card_sz.x + 2.0);
        }
    }
    if !msg.text.is_empty() && !has_contacts {
        let mention_fn = |digits: &str| cache.resolve_mention_target(digits);
        let fw = crate::ui::wa_format::estimate_formatted_width(
            painter.ctx(),
            painter,
            &msg.text,
            13.5,
            Some(&mention_fn),
            max_bubble_w,
        );
        w = w.max(fw);
    }
    w.clamp(18.0, max_bubble_w)
}

pub(crate) fn load_image_texture<'a>(
    ctx: &egui::Context,
    path: &Path,
    cache: &'a mut HashMap<PathBuf, TextureHandle>,
    failed: &mut HashSet<PathBuf>,
    async_ctx: Option<(&mut HashSet<PathBuf>, &std::sync::mpsc::Sender<DecodedImage>)>,
) -> Option<&'a TextureHandle> {
    if failed.contains(path) {
        return None;
    }
    if cache.contains_key(path) {
        return cache.get(path);
    }

    if let Some((decoding, tx)) = async_ctx {
        if decoding.insert(path.to_path_buf()) {
            let _ = image_decode_pool_tx().send(ImageDecodeJob {
                path: path.to_path_buf(),
                tx: tx.clone(),
                ctx: ctx.clone(),
            });
        }
        return None;
    }

    let Some(color_img) = decode_resized_color_image(path) else {
        failed.insert(path.to_path_buf());
        return None;
    };
    let handle = ctx.load_texture(
        path.to_string_lossy().to_string(),
        color_img,
        TextureOptions::LINEAR,
    );
    cache.insert(path.to_path_buf(), handle);
    cache.get(path)
}

fn decode_resized_color_image(path: &Path) -> Option<ColorImage> {
    if let Some(prev) = media_preview_path(path)
        && prev.exists()
        && let Ok(prev_bytes) = std::fs::read(&prev)
        && let Some(img) = decode_oriented_resized_image(&prev_bytes, 720)
    {
        let rgba = img.to_rgba8();
        let size = [rgba.width() as usize, rgba.height() as usize];
        return Some(ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()));
    }

    let bytes = std::fs::read(path).ok()?;
    let img = decode_oriented_resized_image(&bytes, 720)?;
    if bytes.len() > 48 * 1024
        && let Some(prev) = media_preview_path(path)
        && !prev.exists()
    {
        write_jpeg_preview_atomic(&img, &prev);
    }
    let rgba = img.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Some(ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()))
}

#[cfg(windows)]
pub(crate) fn open_file_in_os(path: &Path) {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::{null, null_mut};

    const SW_SHOWNORMAL: i32 = 1;
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteW(
            hwnd: *mut core::ffi::c_void,
            lp_operation: *const u16,
            lp_file: *const u16,
            lp_parameters: *const u16,
            lp_directory: *const u16,
            n_show_cmd: i32,
        ) -> isize;
    }

    let op: Vec<u16> = OsStr::new("open")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let file: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let _ = ShellExecuteW(null_mut(), op.as_ptr(), file.as_ptr(), null(), null(), SW_SHOWNORMAL);
    }
}

#[cfg(not(windows))]
pub(crate) fn open_file_in_os(path: &Path) {
    let _ = std::process::Command::new("xdg-open").arg(path).spawn();
}

#[cfg(windows)]
pub(crate) fn reveal_in_folder(path: &Path) {
    let _ = std::process::Command::new("explorer.exe")
        .arg(format!("/select,{}", path.to_string_lossy()))
        .spawn();
}

#[cfg(not(windows))]
pub(crate) fn reveal_in_folder(path: &Path) {
    if let Some(dir) = path.parent() {
        open_file_in_os(dir);
    }
}

pub fn render_forward_modal(
    ctx: &egui::Context,
    pal: &WaPalette,
    cache: &UiCache,
    state: &mut ChatViewState,
) -> ChatAction {
    let Some(msg) = state.forward_msg.clone() else {
        return ChatAction::None;
    };
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        state.forward_msg = None;
        return ChatAction::None;
    }

    let mut action = ChatAction::None;
    let mut open = true;
    let screen = ctx.content_rect();
    let modal_w = (screen.width() - 24.0).clamp(240.0, 340.0);
    let modal_h = (screen.height() - 24.0).clamp(220.0, 420.0);
    let inner_w = (modal_w - 24.0).max(200.0);
    egui::Window::new("Forward Message")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
        .fixed_size(Vec2::new(modal_w, modal_h))
        .frame(
            egui::Frame::new()
                .fill(pal.bg_surface)
                .stroke(Stroke::new(1.0, pal.border_interactive))
                .corner_radius(CornerRadius::same(14))
                .inner_margin(egui::Margin::same(12)),
        )
        .show(ctx, |ui| {
            ui.set_width(inner_w);
            ui.set_max_width(inner_w);
            let preview = cache.resolve_mentions(&crate::cache::message_snippet(&msg));
            egui::Frame::new()
                .fill(pal.bg_elevated)
                .corner_radius(CornerRadius::same(8))
                .inner_margin(egui::Margin::same(8))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.add(
                        egui::Label::new(
                            RichText::new(preview).size(12.0).color(pal.text_muted),
                        )
                        .truncate(),
                    );
                });

            let needs_download = msg
                .media
                .as_ref()
                .is_some_and(|m| m.local_path.is_none());
            if needs_download {
                ui.add_space(6.0);
                ui.label(
                    RichText::new("Download this media first before forwarding.")
                        .size(12.0)
                        .color(pal.danger),
                );
                return;
            }

            ui.add_space(8.0);
            let fwd_w = ui.available_width();
            ui.add(
                egui::TextEdit::singleline(&mut state.forward_search)
                    .hint_text("Search destination chat...")
                    .desired_width(fwd_w)
                    .min_size(Vec2::new(fwd_w, 28.0))
                    .align(egui::Align2::LEFT_CENTER),
            );
            ui.add_space(8.0);

            if state
                .cached_forward
                .as_ref()
                .is_none_or(|(q, rev, _)| q != &state.forward_search || *rev != cache.revision)
            {
                let items = cache
                    .sorted_chats(&state.forward_search)
                    .into_iter()
                    .map(|c| {
                        let cname = cache.display_name(&c.jid);
                        let sub = cache.secondary_identifier(&c.jid);
                        let lbl = if sub.is_empty() {
                            cname
                        } else {
                            format!("{cname} ({sub})")
                        };
                        (c.jid.clone(), lbl)
                    })
                    .collect();
                state.cached_forward =
                    Some((state.forward_search.clone(), cache.revision, items));
            }
            let fwd_list_h = (modal_h - 150.0).clamp(80.0, 260.0);
            let mut chosen_target: Option<String> = None;
            let row_w = ui.available_width();
            if let Some((_, _, ref candidates)) = state.cached_forward {
                let total_fwd = candidates.len();
                egui::ScrollArea::vertical()
                    .id_salt("wa_forward_list")
                    .max_height(fwd_list_h)
                    .auto_shrink([false, true])
                    .show_rows(ui, 34.0, total_fwd, |ui, range| {
                        if total_fwd == 0 {
                            ui.label(
                                RichText::new("No matching conversations")
                                    .size(12.0)
                                    .color(pal.text_muted),
                            );
                            return;
                        }
                        ui.spacing_mut().item_spacing.y = 4.0;
                        for idx in range {
                            let (ref target_jid, ref lbl) = candidates[idx];
                            if wide_pill_button(
                                ui,
                                lbl,
                                pal.bg_elevated,
                                pal.text_primary,
                                Stroke::NONE,
                                8,
                                Vec2::new(row_w, 30.0),
                                true,
                            )
                            .clicked()
                            {
                                chosen_target = Some(target_jid.clone());
                                break;
                            }
                        }
                    });
            }
            if let Some(target_jid) = chosen_target {
                action = ChatAction::ForwardToChat {
                    target_jid,
                    msg: msg.clone(),
                };
                state.forward_msg = None;
            }

            ui.add_space(8.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if pill_button(
                    ui,
                    "Cancel",
                    pal.bg_elevated,
                    pal.text_primary,
                    Stroke::new(1.0, pal.divider),
                    8,
                    Vec2::new(76.0, 26.0),
                    true,
                )
                .clicked()
                {
                    state.forward_msg = None;
                }
            });
        });

    if !open {
        state.forward_msg = None;
    }
    action
}

pub fn render_composer_modals(
    ctx: &egui::Context,
    pal: &WaPalette,
    cache: &UiCache,
    media_dir: &Path,
    active_chat: Option<&str>,
    state: &mut ChatViewState,
) -> ChatAction {
    let mut action = ChatAction::None;
    let Some(chat_jid) = active_chat else {
        return action;
    };

    if let Some(mut modal) = state.poll_modal.take() {
        let open_id = ctx.viewport_id().0.with("wa_poll_modal_open");
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            return action;
        }
        let mut close_now = false;
        let screen = ctx.content_rect();
        let dark = pal.bg_surface.r() < 128;
        let open_t = egui::emath::easing::cubic_out(ctx.animate_bool_with_time(open_id, true, 0.16));
        if open_t < 0.99 {
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
        }

        let card_w = (screen.width() - 32.0).clamp(300.0, 420.0).round();
        let inner_w = card_w - 36.0;
        let add_h = if modal.options.len() < 12 { 38.0 } else { 0.0 };
        let err_h = if modal.error.is_some() { 32.0 } else { 0.0 };
        let non_scroll_h = 250.0 + add_h + err_h;
        let max_scroll_h = (screen.height() - 32.0 - non_scroll_h).max(78.0);
        let opts_scroll_h = ((modal.options.len().min(5) as f32) * 40.0)
            .clamp(78.0, max_scroll_h)
            .round();
        let card_h = (non_scroll_h + opts_scroll_h).round();
        let card_pos = pos2(
            (screen.left() + (screen.width() - card_w) * 0.5).round(),
            (screen.top() + (screen.height() - card_h) * 0.5).round(),
        );

        egui::Area::new(ctx.viewport_id().0.with("wa_poll_scrim"))
            .order(egui::Order::Middle)
            .fade_in(false)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                ui.set_min_size(screen.size());
                ui.set_max_size(screen.size());
                let scrim_a = ((if dark { 128.0 } else { 72.0 }) * open_t) as u8;
                ui.painter().rect_filled(
                    screen,
                    CornerRadius::ZERO,
                    Color32::from_rgba_unmultiplied(0, 0, 0, scrim_a),
                );
                let scrim_resp =
                    ui.interact(screen, ctx.viewport_id().0.with("wa_poll_scrim_hit"), Sense::click());
                if scrim_resp.clicked() {
                    close_now = true;
                }
            });

        let shadow = egui::epaint::Shadow {
            offset: [0, 8],
            blur: 24,
            spread: 0,
            color: Color32::from_rgba_unmultiplied(0, 0, 0, if dark { 110 } else { 36 }),
        };

        egui::Area::new(ctx.viewport_id().0.with("wa_poll_card"))
            .order(egui::Order::Foreground)
            .fade_in(false)
            .fixed_pos(card_pos)
            .show(ctx, |ui| {
                if ui.is_sizing_pass() {
                    ctx.request_discard("poll_modal_sizing");
                }
                ui.set_opacity(open_t);
                egui::Frame::new()
                    .fill(pal.bg_surface)
                    .stroke(Stroke::new(1.0, pal.divider))
                    .corner_radius(CornerRadius::same(16))
                    .inner_margin(egui::Margin::same(18))
                    .shadow(shadow)
                    .show(ui, |ui| {
                        ui.set_width(inner_w);
                        ui.set_max_width(inner_w);
                        ui.spacing_mut().item_spacing.y = 0.0;

                        // Header row
                        ui.allocate_ui_with_layout(
                            Vec2::new(inner_w, 38.0),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing.y = 1.0;
                                    ui.label(
                                        RichText::new("Create Poll")
                                            .size(16.0)
                                            .strong()
                                            .color(pal.text_primary),
                                    );
                                    ui.label(
                                        RichText::new("Ask a question in this chat")
                                            .size(11.5)
                                            .color(pal.text_muted),
                                    );
                                });
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    let (cl_r, mut cl_resp) =
                                        ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
                                    cl_resp = cl_resp
                                        .on_hover_cursor(CursorIcon::PointingHand)
                                        .on_hover_text("Close");
                                    let cl_hov = ctx.animate_bool_responsive(
                                        cl_resp.id.with("poll_cl_hov"),
                                        cl_resp.hovered(),
                                    );
                                    let cl_bg = lerp_color(Color32::TRANSPARENT, pal.bg_hover, cl_hov);
                                    if cl_bg.a() > 0 {
                                        ui.painter().circle_filled(cl_r.center(), 14.0, cl_bg);
                                    }
                                    paint_close_icon(
                                        ui.painter(),
                                        cl_r.center(),
                                        11.0,
                                        pal.text_muted,
                                    );
                                    if cl_resp.clicked() {
                                        close_now = true;
                                    }
                                });
                            },
                        );
                        ui.add_space(10.0);
                        let (div_r, _) =
                            ui.allocate_exact_size(Vec2::new(inner_w, 1.0), Sense::hover());
                        ui.painter()
                            .line_segment([div_r.left_center(), div_r.right_center()], Stroke::new(1.0, pal.divider));
                        ui.add_space(12.0);

                        // Question input
                        ui.label(
                            RichText::new("Question")
                                .size(12.0)
                                .strong()
                                .color(pal.text_muted),
                        );
                        ui.add_space(6.0);
                        let q_box_id = ctx.viewport_id().0.with("wa_poll_q_input");
                        let q_focused = ctx.memory(|m| m.has_focus(q_box_id));
                        egui::Frame::new()
                            .fill(pal.bg_elevated)
                            .stroke(Stroke::new(
                                if q_focused { 1.4 } else { 1.0 },
                                if q_focused { pal.accent } else { pal.divider },
                            ))
                            .corner_radius(CornerRadius::same(10))
                            .inner_margin(egui::Margin::symmetric(12, 8))
                            .show(ui, |ui| {
                                ui.set_width((inner_w - 24.0).max(120.0));
                                let resp = ui.add(
                                    egui::TextEdit::singleline(&mut modal.question)
                                        .id(q_box_id)
                                        .frame(egui::Frame::NONE)
                                        .hint_text("Ask a question...")
                                        .desired_width((inner_w - 24.0).max(120.0)),
                                );
                                if resp.changed() {
                                    modal.error = None;
                                }
                            });
                        ui.add_space(14.0);

                        // Options header
                        ui.allocate_ui_with_layout(
                            Vec2::new(inner_w, 18.0),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                ui.label(
                                    RichText::new("Options")
                                        .size(12.0)
                                        .strong()
                                        .color(pal.text_muted),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.label(
                                        RichText::new(format!("{}/12", modal.options.len()))
                                            .size(11.0)
                                            .color(pal.text_muted),
                                    );
                                });
                            },
                        );
                        ui.add_space(6.0);

                        // Options scroll list
                        egui::ScrollArea::vertical()
                            .id_salt("wa_poll_opts_scroll")
                            .max_height(opts_scroll_h)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                ui.set_width(inner_w);
                                ui.spacing_mut().item_spacing.y = 6.0;
                                let mut remove_idx = None;
                                let opt_len = modal.options.len();
                                for (idx, opt) in modal.options.iter_mut().enumerate() {
                                    let opt_id = ctx
                                        .viewport_id()
                                        .0
                                        .with(("wa_poll_opt_input", idx));
                                    let opt_focused = ctx.memory(|m| m.has_focus(opt_id));
                                    egui::Frame::new()
                                        .fill(pal.bg_elevated)
                                        .stroke(Stroke::new(
                                            if opt_focused { 1.4 } else { 1.0 },
                                            if opt_focused { pal.accent } else { pal.divider },
                                        ))
                                        .corner_radius(CornerRadius::same(10))
                                        .inner_margin(egui::Margin::symmetric(10, 6))
                                        .show(ui, |ui| {
                                            let row_w = (inner_w - 22.0).max(120.0);
                                            ui.allocate_ui_with_layout(
                                                Vec2::new(row_w, 22.0),
                                                Layout::left_to_right(Align::Center),
                                                |ui| {
                                                    ui.spacing_mut().item_spacing.x = 8.0;
                                                    let (num_r, _) = ui.allocate_exact_size(
                                                        Vec2::splat(18.0),
                                                        Sense::hover(),
                                                    );
                                                    ui.painter().circle_filled(
                                                        num_r.center(),
                                                        9.0,
                                                        pal.bg_surface,
                                                    );
                                                    paint_ink_centered_text(
                                                        ui.painter(),
                                                        num_r.center(),
                                                        &(idx + 1).to_string(),
                                                        FontId::proportional(10.5),
                                                        pal.text_muted,
                                                    );

                                                    let rm_reserve =
                                                        if opt_len > 2 { 28.0 } else { 0.0 };
                                                    let edit_w = (row_w - 26.0 - rm_reserve).max(80.0);
                                                    let resp = ui.add(
                                                        egui::TextEdit::singleline(opt)
                                                            .id(opt_id)
                                                            .frame(egui::Frame::NONE)
                                                            .hint_text(format!("Option {}", idx + 1))
                                                            .desired_width(edit_w),
                                                    );
                                                    if resp.changed() {
                                                        modal.error = None;
                                                    }

                                                    if opt_len > 2 {
                                                        ui.with_layout(
                                                            Layout::right_to_left(Align::Center),
                                                            |ui| {
                                                                let (rm_r, mut rm_resp) = ui
                                                                    .allocate_exact_size(
                                                                        Vec2::splat(20.0),
                                                                        Sense::click(),
                                                                    );
                                                                rm_resp = rm_resp
                                                                    .on_hover_cursor(
                                                                        CursorIcon::PointingHand,
                                                                    )
                                                                    .on_hover_text("Remove option");
                                                                let rm_hov = ctx
                                                                    .animate_bool_responsive(
                                                                        rm_resp
                                                                            .id
                                                                            .with("poll_rm_hov"),
                                                                        rm_resp.hovered(),
                                                                    );
                                                                let rm_bg = lerp_color(
                                                                    Color32::TRANSPARENT,
                                                                    pal.bg_hover,
                                                                    rm_hov,
                                                                );
                                                                if rm_bg.a() > 0 {
                                                                    ui.painter().circle_filled(
                                                                        rm_r.center(),
                                                                        10.0,
                                                                        rm_bg,
                                                                    );
                                                                }
                                                                paint_close_icon(
                                                                    ui.painter(),
                                                                    rm_r.center(),
                                                                    9.0,
                                                                    pal.text_muted,
                                                                );
                                                                if rm_resp.clicked() {
                                                                    remove_idx = Some(idx);
                                                                }
                                                            },
                                                        );
                                                    }
                                                },
                                            );
                                        });
                                }
                                if let Some(ri) = remove_idx {
                                    modal.options.remove(ri);
                                }
                            });

                        if modal.options.len() < 12 {
                            ui.add_space(8.0);
                            if wide_pill_button(
                                ui,
                                "+ Add option",
                                pal.bg_elevated,
                                pal.text_primary,
                                Stroke::new(1.0, pal.divider),
                                10,
                                Vec2::new(inner_w, 30.0),
                                true,
                            )
                            .clicked()
                            {
                                modal.options.push(String::new());
                            }
                        }

                        ui.add_space(12.0);
                        // Allow multiple answers toggle row (smooth 60 FPS switch)
                        ui.allocate_ui_with_layout(
                            Vec2::new(inner_w, 26.0),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                ui.label(
                                    RichText::new("Allow multiple answers")
                                        .size(13.0)
                                        .color(pal.text_primary),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    let (sw_r, mut sw_resp) = ui.allocate_exact_size(
                                        Vec2::new(38.0, 22.0),
                                        Sense::click(),
                                    );
                                    sw_resp = sw_resp.on_hover_cursor(CursorIcon::PointingHand);
                                    if sw_resp.clicked() {
                                        modal.allow_multiple = !modal.allow_multiple;
                                    }
                                    let sw_t = egui::emath::easing::cubic_out(
                                        ctx.animate_bool_responsive(
                                            sw_resp.id.with("poll_multi_sw"),
                                            modal.allow_multiple,
                                        ),
                                    );
                                    let track_col =
                                        lerp_color(pal.bg_elevated, pal.accent, sw_t);
                                    ui.painter().rect_filled(
                                        sw_r,
                                        CornerRadius::same(11),
                                        track_col,
                                    );
                                    if !modal.allow_multiple {
                                        ui.painter().rect_stroke(
                                            sw_r,
                                            CornerRadius::same(11),
                                            Stroke::new(1.0, pal.divider),
                                            egui::StrokeKind::Inside,
                                        );
                                    }
                                    let knob_x = sw_r.left() + 11.0 + sw_t * (sw_r.width() - 22.0);
                                    ui.painter().circle_filled(
                                        pos2(knob_x, sw_r.center().y),
                                        8.0,
                                        Color32::WHITE,
                                    );
                                });
                            },
                        );

                        if let Some(err) = &modal.error {
                            ui.add_space(8.0);
                            egui::Frame::new()
                                .fill(pal.danger.gamma_multiply(0.12))
                                .corner_radius(CornerRadius::same(8))
                                .inner_margin(egui::Margin::symmetric(10, 5))
                                .show(ui, |ui| {
                                    ui.set_width((inner_w - 20.0).max(120.0));
                                    ui.label(
                                        RichText::new(err).size(11.5).color(pal.danger),
                                    );
                                });
                        }

                        ui.add_space(14.0);
                        // Footer actions (right-aligned)
                        ui.allocate_ui_with_layout(
                            Vec2::new(inner_w, 32.0),
                            Layout::right_to_left(Align::Center),
                            |ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                if pill_button(
                                    ui,
                                    "Send Poll",
                                    pal.accent,
                                    Color32::WHITE,
                                    Stroke::NONE,
                                    10,
                                    Vec2::new(104.0, 32.0),
                                    true,
                                )
                                .clicked()
                                {
                                    let q = modal.question.trim().to_string();
                                    let opts: Vec<String> = modal
                                        .options
                                        .iter()
                                        .map(|o| o.trim().to_string())
                                        .filter(|o| !o.is_empty())
                                        .collect();
                                    let mut uniq = HashSet::new();
                                    let has_dup = opts.iter().any(|o| !uniq.insert(o.as_str()));
                                    if q.is_empty() {
                                        modal.error = Some("Enter a poll question.".to_string());
                                    } else if opts.len() < 2 {
                                        modal.error = Some("Add at least 2 options.".to_string());
                                    } else if has_dup {
                                        modal.error = Some("Options must be unique.".to_string());
                                    } else {
                                        action = ChatAction::CreatePoll {
                                            chat_jid: chat_jid.to_string(),
                                            question: q,
                                            options: opts,
                                            allow_multiple: modal.allow_multiple,
                                        };
                                        close_now = true;
                                    }
                                }
                                if pill_button(
                                    ui,
                                    "Cancel",
                                    pal.bg_elevated,
                                    pal.text_primary,
                                    Stroke::new(1.0, pal.divider),
                                    10,
                                    Vec2::new(88.0, 32.0),
                                    true,
                                )
                                .clicked()
                                {
                                    close_now = true;
                                }
                            },
                        );
                    });
            });
        if !close_now {
            state.poll_modal = Some(modal);
        }
        return action;
    }

    if let Some(mut modal) = state.contact_modal.take() {
        let open_id = ctx.viewport_id().0.with("wa_contact_modal_open");
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            return action;
        }
        let mut close_now = false;
        let screen = ctx.content_rect();
        let dark = pal.bg_surface.r() < 128;
        let open_t = egui::emath::easing::cubic_out(ctx.animate_bool_with_time(open_id, true, 0.16));
        if open_t < 0.99 {
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
        }

        let card_w = (screen.width() - 32.0).clamp(300.0, 396.0).round();
        let inner_w = card_w - 36.0;
        let chips_h = if modal.selected.is_empty() { 0.0 } else { 32.0 };
        let non_scroll_h = 166.0 + chips_h;
        let max_scroll_h = (screen.height() - 36.0 - non_scroll_h).max(120.0);
        let list_h = 264.0_f32.clamp(120.0, max_scroll_h).round();
        let card_h = (non_scroll_h + list_h).round();
        let card_pos = pos2(
            (screen.left() + (screen.width() - card_w) * 0.5).round(),
            (screen.top() + (screen.height() - card_h) * 0.5).round(),
        );

        egui::Area::new(ctx.viewport_id().0.with("wa_contact_scrim"))
            .order(egui::Order::Middle)
            .fade_in(false)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                ui.set_min_size(screen.size());
                ui.set_max_size(screen.size());
                let scrim_a = ((if dark { 128.0 } else { 72.0 }) * open_t) as u8;
                ui.painter().rect_filled(
                    screen,
                    CornerRadius::ZERO,
                    Color32::from_rgba_unmultiplied(0, 0, 0, scrim_a),
                );
                let scrim_resp = ui.interact(
                    screen,
                    ctx.viewport_id().0.with("wa_contact_scrim_hit"),
                    Sense::click(),
                );
                if scrim_resp.clicked() {
                    close_now = true;
                }
            });

        let shadow = egui::epaint::Shadow {
            offset: [0, 8],
            blur: 24,
            spread: 0,
            color: Color32::from_rgba_unmultiplied(0, 0, 0, if dark { 110 } else { 36 }),
        };

        egui::Area::new(ctx.viewport_id().0.with("wa_contact_card"))
            .order(egui::Order::Foreground)
            .fade_in(false)
            .fixed_pos(card_pos)
            .show(ctx, |ui| {
                if ui.is_sizing_pass() {
                    ctx.request_discard("contact_modal_sizing");
                }
                ui.set_opacity(open_t);
                egui::Frame::new()
                    .fill(pal.bg_surface)
                    .stroke(Stroke::new(1.0, pal.divider))
                    .corner_radius(CornerRadius::same(16))
                    .inner_margin(egui::Margin::same(18))
                    .shadow(shadow)
                    .show(ui, |ui| {
                        ui.set_width(inner_w);
                        ui.set_max_width(inner_w);
                        ui.spacing_mut().item_spacing.y = 0.0;

                        // Header row
                        ui.allocate_ui_with_layout(
                            Vec2::new(inner_w, 36.0),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing.y = 1.0;
                                    ui.label(
                                        RichText::new("Send Contact")
                                            .size(16.0)
                                            .strong()
                                            .color(pal.text_primary),
                                    );
                                    let sub = if modal.selected.is_empty() {
                                        "Choose contacts from your list".to_string()
                                    } else if modal.selected.len() == 1 {
                                        "1 contact selected".to_string()
                                    } else {
                                        format!("{} contacts selected", modal.selected.len())
                                    };
                                    ui.label(RichText::new(sub).size(11.5).color(pal.text_muted));
                                });
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    let (cr, cresp) =
                                        ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
                                    let cresp = cresp.on_hover_cursor(CursorIcon::PointingHand);
                                    if cresp.hovered() {
                                        ui.painter().circle_filled(cr.center(), 13.0, pal.bg_hover);
                                    }
                                    paint_close_icon(ui.painter(), cr.center(), 12.0, pal.text_muted);
                                    if cresp.clicked() {
                                        close_now = true;
                                    }
                                });
                            },
                        );

                        ui.add_space(10.0);

                        // Clean search box
                        egui::Frame::new()
                            .fill(pal.bg_elevated)
                            .stroke(Stroke::new(1.0, pal.border_interactive))
                            .corner_radius(CornerRadius::same(10))
                            .inner_margin(egui::Margin::symmetric(10, 6))
                            .show(ui, |ui| {
                                ui.set_width((inner_w - 20.0).max(160.0));
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    let (sr, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                                    paint_search_icon(ui.painter(), sr.center(), 14.0, pal.text_muted);
                                    let has_q = !modal.search.is_empty();
                                    let clear_space = if has_q { 24.0 } else { 0.0 };
                                    ui.add(
                                        egui::TextEdit::singleline(&mut modal.search)
                                            .frame(egui::Frame::NONE)
                                            .hint_text("Search contacts...")
                                            .desired_width((ui.available_width() - clear_space).max(80.0)),
                                    );
                                    if has_q {
                                        let (clr_r, clr_resp) =
                                            ui.allocate_exact_size(Vec2::splat(18.0), Sense::click());
                                        let clr_resp = clr_resp.on_hover_cursor(CursorIcon::PointingHand);
                                        if clr_resp.hovered() {
                                            ui.painter().circle_filled(clr_r.center(), 8.5, pal.bg_hover);
                                        }
                                        paint_close_icon(ui.painter(), clr_r.center(), 9.0, pal.text_muted);
                                        if clr_resp.clicked() {
                                            modal.search.clear();
                                        }
                                    }
                                });
                            });

                        if !modal.selected.is_empty() {
                            ui.add_space(8.0);
                            let mut remove_idx: Option<usize> = None;
                            egui::ScrollArea::horizontal()
                                .id_salt("wa_contact_selected_chips")
                                .max_height(24.0)
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        for (idx, (sname, _)) in modal.selected.iter().enumerate() {
                                            if small_pill_button(
                                                ui,
                                                &format!("{sname} x"),
                                                pal.accent_soft,
                                                pal.text_primary,
                                                Stroke::new(1.0, pal.accent),
                                                10,
                                                Vec2::new(0.0, 22.0),
                                            )
                                            .clicked()
                                            {
                                                remove_idx = Some(idx);
                                            }
                                        }
                                    });
                                });
                            if let Some(idx) = remove_idx {
                                modal.selected.remove(idx);
                            }
                        }

                        ui.add_space(10.0);

                        let needs_refresh = modal
                            .cached_candidates
                            .as_ref()
                            .is_none_or(|(q, rev, _)| q != &modal.search || *rev != cache.revision);
                        if needs_refresh {
                            let candidates = collect_contact_picker_candidates(cache, &modal.search);
                            modal.cached_candidates =
                                Some((modal.search.clone(), cache.revision, candidates));
                        }

                        let mut toggle_candidate: Option<(String, String)> = None;
                        if let Some((_, _, ref candidates)) = modal.cached_candidates {
                            let total = candidates.len();
                            egui::ScrollArea::vertical()
                                .id_salt("wa_contact_picker_list")
                                .max_height(list_h)
                                .auto_shrink([false, false])
                                .show_rows(ui, 48.0, total, |ui, range| {
                                    ui.set_width(inner_w);
                                    if total == 0 {
                                        ui.add_space(28.0);
                                        ui.vertical_centered(|ui| {
                                            let msg_txt = if modal.search.trim().is_empty() {
                                                "No contacts available yet"
                                            } else {
                                                "No matching contacts"
                                            };
                                            ui.label(
                                                RichText::new(msg_txt)
                                                    .size(12.5)
                                                    .color(pal.text_muted),
                                            );
                                        });
                                        return;
                                    }
                                    ui.spacing_mut().item_spacing.y = 4.0;
                                    for idx in range {
                                        let (ref cname, ref phone_digits) = candidates[idx];
                                        let formatted_phone = format!("+{phone_digits}");
                                        let is_sel =
                                            modal.selected.iter().any(|(_, p)| p == &formatted_phone);
                                        let (row_r, row_resp) = ui.allocate_exact_size(
                                            Vec2::new(inner_w, 44.0),
                                            Sense::click(),
                                        );
                                        let row_resp = row_resp.on_hover_cursor(CursorIcon::PointingHand);
                                        let row_fill = if is_sel {
                                            pal.accent_soft
                                        } else if row_resp.hovered() {
                                            pal.bg_hover
                                        } else {
                                            Color32::TRANSPARENT
                                        };
                                        if row_fill != Color32::TRANSPARENT {
                                            ui.painter().rect_filled(
                                                row_r,
                                                CornerRadius::same(10),
                                                row_fill,
                                            );
                                        }
                                        if is_sel {
                                            ui.painter().rect_stroke(
                                                row_r,
                                                CornerRadius::same(10),
                                                Stroke::new(1.0, pal.accent.gamma_multiply(0.55)),
                                                egui::StrokeKind::Inside,
                                            );
                                        }

                                        // Left circular initial badge
                                        let av_c = pos2(row_r.left() + 24.0, row_r.center().y);
                                        let av_bg = if is_sel { pal.accent } else { pal.accent_soft };
                                        let av_fg = if is_sel { Color32::WHITE } else { pal.accent };
                                        ui.painter().circle_filled(av_c, 16.0, av_bg);
                                        let initial = cname
                                            .chars()
                                            .find(|c| c.is_alphanumeric())
                                            .map(|c| c.to_uppercase().to_string())
                                            .unwrap_or_else(|| "#".to_string());
                                        paint_ink_centered_text(
                                            ui.painter(),
                                            av_c,
                                            initial,
                                            FontId::proportional(13.0),
                                            av_fg,
                                        );

                                        // Right selection circle + checkmark
                                        let chk_c = pos2(row_r.right() - 18.0, row_r.center().y);
                                        if is_sel {
                                            ui.painter().circle_filled(chk_c, 9.0, pal.accent);
                                            ui.painter().add(egui::epaint::PathShape::line(
                                                vec![
                                                    pos2(chk_c.x - 4.0, chk_c.y + 0.2),
                                                    pos2(chk_c.x - 1.2, chk_c.y + 3.0),
                                                    pos2(chk_c.x + 4.2, chk_c.y - 3.0),
                                                ],
                                                Stroke::new(1.8, Color32::WHITE),
                                            ));
                                        } else {
                                            ui.painter().circle_stroke(
                                                chk_c,
                                                9.0,
                                                Stroke::new(1.25, pal.border_interactive),
                                            );
                                        }

                                        // Name & optional phone line (avoid duplicating unnamed numbers)
                                        let text_x = row_r.left() + 48.0;
                                        let text_max_w = (row_r.right() - 34.0 - text_x).max(60.0);
                                        let show_sub = !is_numeric_contact_label(cname)
                                            && cname != &formatted_phone;
                                        let name_clipped = truncate_to_width(
                                            ui.painter(),
                                            cname,
                                            &FontId::proportional(13.0),
                                            text_max_w,
                                        );
                                        let name_galley = ui.painter().layout_no_wrap(
                                            name_clipped,
                                            FontId::proportional(13.0),
                                            pal.text_primary,
                                        );
                                        if show_sub {
                                            let top_y = row_r.center().y - name_galley.size().y * 0.95;
                                            ui.painter().galley(
                                                pos2(text_x, top_y),
                                                name_galley,
                                                pal.text_primary,
                                            );
                                            let phone_clipped = truncate_to_width(
                                                ui.painter(),
                                                &formatted_phone,
                                                &FontId::proportional(11.5),
                                                text_max_w,
                                            );
                                            let phone_galley = ui.painter().layout_no_wrap(
                                                phone_clipped,
                                                FontId::proportional(11.5),
                                                pal.text_muted,
                                            );
                                            ui.painter().galley(
                                                pos2(text_x, row_r.center().y + 1.5),
                                                phone_galley,
                                                pal.text_muted,
                                            );
                                        } else {
                                            ui.painter().galley(
                                                pos2(
                                                    text_x,
                                                    row_r.center().y - name_galley.size().y * 0.5,
                                                ),
                                                name_galley,
                                                pal.text_primary,
                                            );
                                        }

                                        if row_resp.clicked() {
                                            toggle_candidate =
                                                Some((cname.clone(), formatted_phone));
                                        }
                                    }
                                });
                        }
                        if let Some((cname, phone)) = toggle_candidate {
                            if let Some(idx) = modal.selected.iter().position(|(_, p)| p == &phone) {
                                modal.selected.remove(idx);
                            } else {
                                modal.selected.push((cname, phone));
                            }
                        }

                        ui.add_space(12.0);

                        let can_send = !modal.selected.is_empty();
                        let send_lbl = if modal.selected.len() > 1 {
                            format!("Send ({})", modal.selected.len())
                        } else {
                            "Send".to_string()
                        };
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            let send_bg = if can_send {
                                pal.accent
                            } else {
                                pal.accent.gamma_multiply(0.38)
                            };
                            let send_fg = if can_send {
                                Color32::WHITE
                            } else {
                                Color32::WHITE.gamma_multiply(0.70)
                            };
                            if pill_button(
                                ui,
                                &send_lbl,
                                send_bg,
                                send_fg,
                                Stroke::NONE,
                                9,
                                Vec2::new(104.0, 32.0),
                                can_send,
                            )
                            .clicked()
                                && can_send
                            {
                                action = ChatAction::SendContacts {
                                    chat_jid: chat_jid.to_string(),
                                    contacts: modal.selected.clone(),
                                };
                                close_now = true;
                            }
                            if pill_button(
                                ui,
                                "Cancel",
                                pal.bg_elevated,
                                pal.text_primary,
                                Stroke::new(1.0, pal.border_interactive),
                                9,
                                Vec2::new(82.0, 32.0),
                                true,
                            )
                            .clicked()
                            {
                                close_now = true;
                            }
                        });
                    });
            });

        if !close_now {
            state.contact_modal = Some(modal);
        }
        return action;
    }

    if let Some(mut modal) = state.camera_modal.take() {
        let open_id = ctx.viewport_id().0.with("wa_cam_modal_open");
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            return action;
        }
        if modal.captured.is_none()
            && let Some(ref prev) = modal.preview
        {
            if let Some(frame) = prev.latest_frame_if_newer(&mut modal.seen_seq) {
                if let Some(ref mut tex) = modal.live_tex {
                    tex.set(frame.clone(), TextureOptions::LINEAR);
                } else {
                    modal.live_tex =
                        Some(ctx.load_texture("wa_cam_live", frame.clone(), TextureOptions::LINEAR));
                }
                modal.last_frame = Some(frame);
            }
            if matches!(
                prev.status(),
                crate::video_call::CameraPreviewStatus::Starting
                    | crate::video_call::CameraPreviewStatus::Live
            ) {
                ctx.request_repaint_after(std::time::Duration::from_millis(24));
            }
        }

        let mut close_now = false;
        let screen = ctx.content_rect();
        let dark = pal.bg_surface.r() < 128;
        let open_t =
            egui::emath::easing::cubic_out(ctx.animate_bool_with_time(open_id, true, 0.16));
        if open_t < 0.99 {
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
        }

        let card_w = (screen.width() - 24.0).clamp(240.0, 520.0).round();
        let inner_w = card_w - 32.0;
        let view_h = (inner_w * 9.0 / 16.0).clamp(150.0, 290.0).round();
        let controls_h = if modal.captured.is_some() {
            148.0 + if modal.error.is_some() { 30.0 } else { 0.0 }
        } else {
            118.0 + if modal.error.is_some() { 24.0 } else { 0.0 }
        };
        let card_h = (view_h + controls_h).round();
        let card_pos = pos2(
            (screen.left() + (screen.width() - card_w) * 0.5).round(),
            (screen.top() + (screen.height() - card_h) * 0.5).round(),
        );

        egui::Area::new(ctx.viewport_id().0.with("wa_cam_scrim"))
            .order(egui::Order::Middle)
            .fade_in(false)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                ui.set_min_size(screen.size());
                ui.set_max_size(screen.size());
                let scrim_a = ((if dark { 128.0 } else { 72.0 }) * open_t) as u8;
                ui.painter().rect_filled(
                    screen,
                    CornerRadius::ZERO,
                    Color32::from_rgba_unmultiplied(0, 0, 0, scrim_a),
                );
                if ui
                    .interact(screen, ctx.viewport_id().0.with("wa_cam_scrim_hit"), Sense::click())
                    .clicked()
                {
                    close_now = true;
                }
            });

        let shadow = egui::epaint::Shadow {
            offset: [0, 8],
            blur: 24,
            spread: 0,
            color: Color32::from_rgba_unmultiplied(0, 0, 0, if dark { 110 } else { 36 }),
        };

        egui::Area::new(ctx.viewport_id().0.with("wa_cam_card"))
            .order(egui::Order::Foreground)
            .fade_in(false)
            .fixed_pos(card_pos)
            .show(ctx, |ui| {
                if ui.is_sizing_pass() {
                    ctx.request_discard("cam_modal_sizing");
                }
                ui.multiply_opacity(open_t);
                egui::Frame::new()
                    .fill(pal.bg_surface)
                    .stroke(Stroke::new(1.0, pal.divider))
                    .corner_radius(CornerRadius::same(16))
                    .shadow(shadow)
                    .inner_margin(egui::Margin::same(16))
                    .show(ui, |ui| {
                        ui.set_width(inner_w);
                        ui.spacing_mut().item_spacing.y = 0.0;

                        // Modal Header
                        ui.allocate_ui_with_layout(
                            Vec2::new(inner_w, 28.0),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                ui.label(
                                    RichText::new("Camera")
                                        .size(16.0)
                                        .strong()
                                        .color(pal.text_primary),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    let (x_r, mut x_resp) =
                                        ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
                                    x_resp = x_resp
                                        .on_hover_cursor(CursorIcon::PointingHand)
                                        .on_hover_text("Close");
                                    let x_hov = ctx.animate_bool_responsive(
                                        x_resp.id.with("cam_close_hov"),
                                        x_resp.hovered(),
                                    );
                                    ui.painter().circle_filled(
                                        x_r.center(),
                                        14.0,
                                        lerp_color(pal.bg_elevated, pal.bg_hover, x_hov),
                                    );
                                    paint_close_icon(
                                        ui.painter(),
                                        x_r.center(),
                                        12.0,
                                        pal.text_primary,
                                    );
                                    if x_resp.clicked() {
                                        close_now = true;
                                    }
                                });
                            },
                        );

                        ui.add_space(12.0);

                        // Viewfinder / Captured preview frame
                        let (view_r, _) =
                            ui.allocate_exact_size(Vec2::new(inner_w, view_h), Sense::hover());
                        let view_radius = CornerRadius::same(12);
                        let view_bg = Color32::from_rgb(0x11, 0x13, 0x18);
                        ui.painter().rect_filled(view_r, view_radius, view_bg);

                        if let Some((_, ref tex)) = modal.captured {
                            let uv = compute_cover_uv(tex.resolution_vec2(), view_r.size());
                            egui::Image::new((tex.id(), view_r.size()))
                                .uv(uv)
                                .corner_radius(view_radius)
                                .paint_at(ui, view_r);
                        } else if let Some(ref tex) = modal.live_tex {
                            let mut uv = compute_cover_uv(tex.resolution_vec2(), view_r.size());
                            if modal.mirror {
                                std::mem::swap(&mut uv.min.x, &mut uv.max.x);
                            }
                            egui::Image::new((tex.id(), view_r.size()))
                                .uv(uv)
                                .corner_radius(view_radius)
                                .paint_at(ui, view_r);
                        } else {
                            let status = modal
                                .preview
                                .as_ref()
                                .map(crate::video_call::CameraPreviewHandle::status)
                                .unwrap_or(crate::video_call::CameraPreviewStatus::NoCamera);
                            let msg_txt = match &status {
                                crate::video_call::CameraPreviewStatus::Starting => {
                                    "Opening camera..."
                                }
                                crate::video_call::CameraPreviewStatus::Live => {
                                    "Starting video feed..."
                                }
                                crate::video_call::CameraPreviewStatus::NoCamera => {
                                    "No webcam detected"
                                }
                                crate::video_call::CameraPreviewStatus::Error(err) => err.as_str(),
                            };
                            if matches!(
                                status,
                                crate::video_call::CameraPreviewStatus::Starting
                                    | crate::video_call::CameraPreviewStatus::Live
                            ) {
                                let sr = Rect::from_center_size(
                                    pos2(view_r.center().x, view_r.center().y - 12.0),
                                    Vec2::splat(24.0),
                                );
                                let mut spin_ui = ui.new_child(UiBuilder::new().max_rect(sr));
                                spin_ui.visuals_mut().override_text_color =
                                    Some(Color32::from_rgb(0xD8, 0xDC, 0xE6));
                                spin_ui.spinner();
                            } else {
                                paint_camera_icon(
                                    ui.painter(),
                                    pos2(view_r.center().x, view_r.center().y - 14.0),
                                    32.0,
                                    Color32::from_rgb(0xA0, 0xA6, 0xB2),
                                );
                            }
                            paint_ink_centered_text(
                                ui.painter(),
                                pos2(view_r.center().x, view_r.center().y + 18.0),
                                msg_txt,
                                FontId::proportional(13.0),
                                Color32::from_rgb(0xD8, 0xDC, 0xE6),
                            );
                        }

                        ui.painter().rect_stroke(
                            view_r,
                            view_radius,
                            Stroke::new(1.0, pal.divider),
                            egui::StrokeKind::Inside,
                        );

                        ui.add_space(12.0);

                        if modal.captured.is_some() {
                            let enter_pressed = ctx.input_mut(|i| {
                                i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
                            });
                            let cap_id = ctx.viewport_id().0.with("wa_cam_caption_input");
                            if modal.caption_focus_requested {
                                ctx.memory_mut(|m| m.request_focus(cap_id));
                                modal.caption_focus_requested = false;
                            }
                            let cap_focused = ctx.memory(|m| m.has_focus(cap_id));
                            egui::Frame::new()
                                .fill(pal.bg_composer)
                                .stroke(Stroke::new(
                                    if cap_focused { 1.4 } else { 1.0 },
                                    if cap_focused { pal.accent } else { pal.divider },
                                ))
                                .corner_radius(CornerRadius::same(10))
                                .inner_margin(egui::Margin::symmetric(10, 7))
                                .show(ui, |ui| {
                                    ui.set_width((inner_w - 22.0).max(120.0));
                                    ui.add(
                                        egui::TextEdit::singleline(&mut modal.caption)
                                            .id(cap_id)
                                            .frame(egui::Frame::NONE)
                                            .hint_text("Add a caption... (Enter to send)")
                                            .desired_width((inner_w - 22.0).max(120.0)),
                                    );
                                });

                            if let Some(err) = &modal.error {
                                ui.add_space(6.0);
                                ui.label(RichText::new(err).size(11.5).color(pal.danger));
                            }

                            ui.add_space(10.0);
                            let mut trigger_send = enter_pressed;
                            ui.allocate_ui_with_layout(
                                Vec2::new(inner_w, 32.0),
                                Layout::left_to_right(Align::Center),
                                |ui| {
                                    let vo_fill = if modal.view_once {
                                        pal.accent
                                    } else {
                                        pal.bg_elevated
                                    };
                                    let vo_fg = if modal.view_once {
                                        Color32::WHITE
                                    } else {
                                        pal.text_primary
                                    };
                                    let vo_stroke = if modal.view_once {
                                        Stroke::NONE
                                    } else {
                                        Stroke::new(1.0, pal.divider)
                                    };
                                    let (vo_r, vo_resp) =
                                        ui.allocate_exact_size(Vec2::new(98.0, 32.0), Sense::click());
                                    let vo_resp = vo_resp
                                        .on_hover_cursor(CursorIcon::PointingHand)
                                        .on_hover_text("Recipient can view this photo only once");
                                    let vo_hov = ctx.animate_bool_responsive(
                                        vo_resp.id.with("cam_vo_hov"),
                                        vo_resp.hovered(),
                                    );
                                    let vo_draw = if modal.view_once {
                                        lerp_color(vo_fill, Color32::WHITE, vo_hov * 0.14)
                                    } else {
                                        lerp_color(vo_fill, pal.bg_hover, vo_hov)
                                    };
                                    ui.painter().rect_filled(vo_r, CornerRadius::same(10), vo_draw);
                                    if vo_stroke != Stroke::NONE {
                                        ui.painter().rect_stroke(
                                            vo_r,
                                            CornerRadius::same(10),
                                            vo_stroke,
                                            egui::StrokeKind::Inside,
                                        );
                                    }
                                    paint_view_once_icon(
                                        ui.painter(),
                                        pos2(vo_r.left() + 16.0, vo_r.center().y),
                                        15.0,
                                        vo_fg,
                                        false,
                                    );
                                    paint_ink_centered_text(
                                        ui.painter(),
                                        pos2(vo_r.left() + 58.0, vo_r.center().y),
                                        "View once",
                                        FontId::proportional(12.5),
                                        vo_fg,
                                    );
                                    if vo_resp.clicked() {
                                        modal.view_once = !modal.view_once;
                                    }

                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        ui.spacing_mut().item_spacing.x = 8.0;
                                        if pill_button(
                                            ui,
                                            "Send Photo",
                                            pal.accent,
                                            Color32::WHITE,
                                            Stroke::NONE,
                                            10,
                                            Vec2::new(108.0, 32.0),
                                            true,
                                        )
                                        .clicked()
                                        {
                                            trigger_send = true;
                                        }
                                        if pill_button(
                                            ui,
                                            "Retake",
                                            pal.bg_elevated,
                                            pal.text_primary,
                                            Stroke::new(1.0, pal.divider),
                                            10,
                                            Vec2::new(82.0, 32.0),
                                            true,
                                        )
                                        .clicked()
                                        {
                                            modal.captured = None;
                                            modal.caption_focus_requested = false;
                                            modal.error = None;
                                            modal.view_once = false;
                                            trigger_send = false;
                                        }
                                    });
                                },
                            );
                            if trigger_send && let Some((ref img, _)) = modal.captured {
                                match crate::video_call::save_color_image_jpeg(img, media_dir) {
                                    Ok(path) => {
                                        action = ChatAction::SendFile {
                                            chat_jid: chat_jid.to_string(),
                                            path,
                                            caption: modal.caption.trim().to_string(),
                                            view_once: modal.view_once,
                                        };
                                        close_now = true;
                                    }
                                    Err(err) => {
                                        modal.error = Some(err);
                                    }
                                }
                            }
                        } else {
                            let snap_ready = modal.last_frame.is_some();
                            let trigger_snap = snap_ready
                                && ctx.input_mut(|i| {
                                    i.consume_key(egui::Modifiers::NONE, egui::Key::Space)
                                });
                            ui.allocate_ui_with_layout(
                                Vec2::new(inner_w, 48.0),
                                Layout::left_to_right(Align::Center),
                                |ui| {
                                    if pill_button(
                                        ui,
                                        if modal.mirror { "Mirror: On" } else { "Mirror: Off" },
                                        if modal.mirror {
                                            pal.accent_soft
                                        } else {
                                            pal.bg_elevated
                                        },
                                        if modal.mirror {
                                            pal.accent_text
                                        } else {
                                            pal.text_primary
                                        },
                                        Stroke::new(1.0, pal.divider),
                                        10,
                                        Vec2::new(92.0, 30.0),
                                        true,
                                    )
                                    .clicked()
                                    {
                                        modal.mirror = !modal.mirror;
                                    }

                                    let side_space =
                                        ((inner_w - 92.0 - 102.0 - 46.0) * 0.5).max(8.0);
                                    ui.add_space(side_space);

                                    let (sh_r, sh_resp) = ui.allocate_exact_size(
                                        Vec2::splat(46.0),
                                        if snap_ready {
                                            Sense::click()
                                        } else {
                                            Sense::hover()
                                        },
                                    );
                                    let sh_hov = ctx.animate_bool_responsive(
                                        sh_resp.id.with("cam_shutter_hov"),
                                        snap_ready && sh_resp.hovered(),
                                    );
                                    let ring_col = if snap_ready {
                                        pal.accent
                                    } else {
                                        pal.divider
                                    };
                                    ui.painter().circle_stroke(
                                        sh_r.center(),
                                        21.0,
                                        Stroke::new(2.5, ring_col),
                                    );
                                    ui.painter().circle_filled(
                                        sh_r.center(),
                                        16.0 - sh_hov * 1.0,
                                        if snap_ready {
                                            lerp_color(pal.accent, Color32::WHITE, sh_hov * 0.18)
                                        } else {
                                            pal.bg_elevated
                                        },
                                    );
                                    let sh_clicked = snap_ready
                                        && sh_resp
                                            .on_hover_cursor(CursorIcon::PointingHand)
                                            .on_hover_text("Take photo (Space)")
                                            .clicked();
                                    if (sh_clicked || trigger_snap)
                                        && let Some(raw_img) = modal.last_frame.clone()
                                    {
                                        let final_img = if modal.mirror {
                                            crate::video_call::flip_color_image_horizontal(
                                                &raw_img,
                                            )
                                        } else {
                                            raw_img
                                        };
                                        let tex = ctx.load_texture(
                                            "wa_cam_captured",
                                            final_img.clone(),
                                            TextureOptions::LINEAR,
                                        );
                                        modal.captured = Some((final_img, tex));
                                        modal.caption_focus_requested = true;
                                        modal.error = None;
                                    }

                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if pill_button(
                                            ui,
                                            "Choose File...",
                                            pal.bg_elevated,
                                            pal.text_primary,
                                            Stroke::new(1.0, pal.divider),
                                            10,
                                            Vec2::new(102.0, 30.0),
                                            true,
                                        )
                                        .clicked()
                                            && let Some(path) = rfd::FileDialog::new()
                                                .add_filter(
                                                    "Images",
                                                    &["png", "jpg", "jpeg", "webp", "bmp", "gif"],
                                                )
                                                .pick_file()
                                        {
                                            state.pending_attachments.push((path, false));
                                            state.composer_focus_requested = true;
                                            close_now = true;
                                        }
                                    });
                                },
                            );
                            if let Some(err) = &modal.error {
                                ui.add_space(6.0);
                                ui.label(RichText::new(err).size(11.5).color(pal.danger));
                            }
                        }
                    });
            });

        if !close_now {
            state.camera_modal = Some(modal);
        }
    }

    action
}

pub fn render_message_info_modal(
    ctx: &egui::Context,
    pal: &WaPalette,
    cache: &UiCache,
    state: &mut ChatViewState,
) {
    let Some(orig) = state.message_info_modal.clone() else {
        return;
    };
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        state.message_info_modal = None;
        return;
    }
    let canon_chat = cache.canonical_chat_jid(&orig.chat_jid);
    let msg = cache
        .messages
        .get(&canon_chat)
        .or_else(|| cache.messages.get(&orig.chat_jid))
        .and_then(|list| list.iter().find(|m| m.id == orig.id))
        .cloned()
        .unwrap_or(orig);

    let screen = ctx.content_rect();
    let modal_w = (screen.width() - 24.0).clamp(240.0, 400.0);
    let inner_w = (modal_w - 28.0).max(200.0);

    let backdrop_resp = egui::Area::new(ctx.viewport_id().0.with("wa_msg_info_backdrop"))
        .order(egui::Order::Middle)
        .fixed_pos(screen.min)
        .interactable(true)
        .show(ctx, |ui| {
            ui.set_min_size(screen.size());
            ui.set_max_size(screen.size());
            ui.painter().rect_filled(
                screen,
                CornerRadius::ZERO,
                Color32::from_rgba_unmultiplied(10, 12, 16, 110),
            );
            ui.interact(screen, ui.make_persistent_id("wa_msg_info_scrim"), Sense::click())
        })
        .inner;

    let shadow = egui::epaint::Shadow {
        offset: [0, 8],
        blur: 24,
        spread: 0,
        color: Color32::from_rgba_unmultiplied(0, 0, 0, 56),
    };
    let mut close_now = false;
    let card_area_resp = egui::Area::new(ctx.viewport_id().0.with("wa_msg_info_card"))
        .order(egui::Order::Foreground)
        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(pal.bg_surface)
                .stroke(Stroke::new(1.0, pal.border_interactive))
                .corner_radius(CornerRadius::same(14))
                .shadow(shadow)
                .inner_margin(egui::Margin::same(14))
                .show(ui, |ui| {
                    ui.set_width(inner_w);
                    ui.set_max_width(inner_w);

                    ui.allocate_ui_with_layout(
                        Vec2::new(inner_w, 28.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.label(
                                RichText::new("Message Info")
                                    .strong()
                                    .size(15.0)
                                    .color(pal.text_primary),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let (cls_r, cls_resp) =
                                    ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
                                let cls_resp = cls_resp
                                    .on_hover_cursor(CursorIcon::PointingHand)
                                    .on_hover_text("Close (Esc)");
                                ui.painter().circle_filled(
                                    cls_r.center(),
                                    14.0,
                                    if cls_resp.hovered() {
                                        pal.bg_hover
                                    } else {
                                        pal.bg_elevated
                                    },
                                );
                                paint_close_icon(
                                    ui.painter(),
                                    cls_r.center(),
                                    12.0,
                                    pal.text_primary,
                                );
                                if cls_resp.clicked() {
                                    close_now = true;
                                }
                            });
                        },
                    );
                    ui.add_space(6.0);
                    ui.separator();
                    ui.add_space(8.0);

                    let is_group = msg.chat_jid.ends_with("@g.us");
                    let sender = if msg.from_me {
                        "You".to_string()
                    } else {
                        cache.resolve_sender_name(&msg.sender_jid, &msg.sender_name)
                    };
                    let chat_name = cache.display_name(&msg.chat_jid);
                    let time_at = format!(
                        "{} · {}",
                        format_date_separator(msg.timestamp),
                        format_message_time(msg.timestamp)
                    );
                    let status_txt = match &msg.status {
                        MessageStatus::Sending => "Sending",
                        MessageStatus::Sent => "Sent",
                        MessageStatus::Delivered => "Delivered",
                        MessageStatus::Read => "Read",
                        MessageStatus::Failed(e) => e.as_str(),
                    };

                    info_kv_row(ui, pal, inner_w, "Chat", &chat_name);
                    info_kv_row(ui, pal, inner_w, "Sender", &sender);
                    info_kv_row(
                        ui,
                        pal,
                        inner_w,
                        if msg.from_me { "Sent" } else { "Received" },
                        &time_at,
                    );
                    if msg.from_me {
                        info_kv_row(ui, pal, inner_w, "Status", status_txt);
                    }
                    info_kv_row(ui, pal, inner_w, "Starred", if msg.starred { "Yes" } else { "No" });
                    if msg.is_forwarded() {
                        info_kv_row(
                            ui,
                            pal,
                            inner_w,
                            "Forwarded",
                            if msg.is_frequently_forwarded() {
                                "Forwarded many times"
                            } else {
                                "Yes"
                            },
                        );
                    }
                    if msg.edited {
                        info_kv_row(ui, pal, inner_w, "Edited", "Yes");
                    }
                    if let Some(m) = &msg.media {
                        info_kv_row(
                            ui,
                            pal,
                            inner_w,
                            "Attachment",
                            &format!("{} ({})", m.filename, format_file_size(m.file_length)),
                        );
                    }

                    if msg.from_me {
                        let min_opt = |cur: Option<i64>, new: Option<i64>| match (cur, new) {
                            (Some(a), Some(b)) => Some(a.min(b)),
                            (a @ Some(_), None) | (None, a @ Some(_)) => a,
                            (None, None) => None,
                        };
                        let mut by_user: BTreeMap<String, (Option<i64>, Option<i64>, Option<i64>)> =
                            BTreeMap::new();
                        for rec in &msg.receipts {
                            let ujid = cache.canonical_user_jid(&rec.user_jid);
                            if ujid.is_empty()
                                || ujid.ends_with("@g.us")
                                || cache.is_own_chat(&ujid)
                            {
                                continue;
                            }
                            let slot = by_user.entry(ujid).or_default();
                            slot.0 = min_opt(slot.0, rec.delivered_at.filter(|&v| v > 0));
                            slot.1 = min_opt(slot.1, rec.read_at.filter(|&v| v > 0));
                            slot.2 = min_opt(slot.2, rec.played_at.filter(|&v| v > 0));
                        }

                        let format_receipt_ts = |ts: i64| -> String {
                            if ts > 0 {
                                format!(
                                    "{} · {}",
                                    format_date_separator(ts),
                                    format_message_time(ts)
                                )
                            } else {
                                "-".to_string()
                            }
                        };

                        ui.add_space(6.0);
                        ui.separator();
                        ui.add_space(6.0);

                        let receipts_h = (screen.height() - 220.0).clamp(96.0, 240.0);
                        egui::ScrollArea::vertical()
                            .id_salt("wa_msg_info_receipts")
                            .max_height(receipts_h)
                            .auto_shrink([true, true])
                            .show(ui, |ui| {
                                ui.set_width(inner_w);
                                ui.set_max_width(inner_w);

                                let paint_section_hdr =
                                    |ui: &mut egui::Ui, title: &str, tick_col: Color32| {
                                        ui.allocate_ui_with_layout(
                                            Vec2::new(inner_w, 20.0),
                                            Layout::left_to_right(Align::Center),
                                            |ui| {
                                                let (r, _) = ui.allocate_exact_size(
                                                    Vec2::splat(16.0),
                                                    Sense::hover(),
                                                );
                                                paint_receipt_ticks(
                                                    ui.painter(),
                                                    r.center(),
                                                    13.0,
                                                    tick_col,
                                                    true,
                                                );
                                                ui.label(
                                                    RichText::new(title)
                                                        .strong()
                                                        .size(12.0)
                                                        .color(pal.text_primary),
                                                );
                                            },
                                        );
                                    };
                                let paint_dm_status_row =
                                    |ui: &mut egui::Ui, label: &str, ts_text: String, tick_col: Color32| {
                                        let row_w = ui.available_width().min(inner_w);
                                        let (row_rect, _) = ui.allocate_exact_size(
                                            Vec2::new(row_w, 24.0),
                                            Sense::hover(),
                                        );
                                        paint_receipt_ticks(
                                            ui.painter(),
                                            pos2(row_rect.left() + 8.0, row_rect.center().y),
                                            13.0,
                                            tick_col,
                                            true,
                                        );
                                        let time_galley = ui.painter().layout_no_wrap(
                                            ts_text,
                                            FontId::proportional(11.5),
                                            pal.text_muted,
                                        );
                                        let time_w = time_galley.size().x;
                                        let time_pos = pos2(
                                            (row_rect.right() - time_w).max(row_rect.left() + 24.0),
                                            (row_rect.center().y - time_galley.size().y * 0.5)
                                                .round(),
                                        );
                                        ui.painter().galley(time_pos, time_galley, pal.text_muted);

                                        let lbl_rect = Rect::from_min_size(
                                            pos2(row_rect.left() + 22.0, row_rect.top()),
                                            Vec2::new((row_rect.width() - time_w - 30.0).max(40.0), row_rect.height()),
                                        );
                                        let mut lbl_ui = ui.new_child(
                                            UiBuilder::new()
                                                .max_rect(lbl_rect)
                                                .layout(Layout::left_to_right(Align::Center)),
                                        );
                                        lbl_ui.label(
                                            RichText::new(label)
                                                .strong()
                                                .size(12.0)
                                                .color(pal.text_primary),
                                        );
                                    };
                                let paint_receipt_row =
                                    |ui: &mut egui::Ui, name: String, ts: i64| {
                                        let row_w = ui.available_width().min(inner_w);
                                        let (row_rect, _) = ui.allocate_exact_size(
                                            Vec2::new(row_w, 22.0),
                                            Sense::hover(),
                                        );
                                        let formatted = if ts > 0 {
                                            format_receipt_ts(ts)
                                        } else {
                                            "Done".to_string()
                                        };
                                        let time_galley = ui.painter().layout_no_wrap(
                                            formatted,
                                            FontId::proportional(11.0),
                                            pal.text_muted,
                                        );
                                        let time_w = time_galley.size().x;
                                        let time_pos = pos2(
                                            (row_rect.right() - time_w).max(row_rect.left()),
                                            (row_rect.center().y - time_galley.size().y * 0.5)
                                                .round(),
                                        );
                                        ui.painter().galley(time_pos, time_galley, pal.text_muted);

                                        let name_w = (row_rect.width() - time_w - 10.0).max(40.0);
                                        let name_rect = Rect::from_min_size(
                                            row_rect.min,
                                            Vec2::new(name_w, row_rect.height()),
                                        );
                                        let mut name_ui = ui.new_child(
                                            UiBuilder::new()
                                                .max_rect(name_rect)
                                                .layout(Layout::left_to_right(Align::Center)),
                                        );
                                        name_ui.add(
                                            egui::Label::new(
                                                RichText::new(name)
                                                    .strong()
                                                    .size(12.0)
                                                    .color(pal.text_primary),
                                            )
                                            .truncate(),
                                        );
                                    };

                                if !is_group {
                                    let mut dm_deliv: Option<i64> = None;
                                    let mut dm_read: Option<i64> = None;
                                    let mut dm_played: Option<i64> = None;
                                    for (_, (deliv, read, played)) in by_user {
                                        dm_deliv = min_opt(dm_deliv, deliv);
                                        dm_read = min_opt(dm_read, read);
                                        dm_played = min_opt(dm_played, played);
                                    }
                                    if let Some(pts) = dm_played {
                                        paint_dm_status_row(
                                            ui,
                                            "Played",
                                            format_receipt_ts(pts),
                                            pal.read_tick,
                                        );
                                    }
                                    let effective_read = dm_read.or(dm_played);
                                    let read_val = match effective_read {
                                        Some(ts) => format_receipt_ts(ts),
                                        None if matches!(msg.status, MessageStatus::Read) => {
                                            "Read".to_string()
                                        }
                                        None => "-".to_string(),
                                    };
                                    let read_tick_col = if effective_read.is_some()
                                        || matches!(msg.status, MessageStatus::Read)
                                    {
                                        pal.read_tick
                                    } else {
                                        pal.text_muted
                                    };
                                    paint_dm_status_row(ui, "Read", read_val, read_tick_col);

                                    let deliv_val = match dm_deliv {
                                        Some(ts) => format_receipt_ts(ts),
                                        None if matches!(
                                            msg.status,
                                            MessageStatus::Delivered | MessageStatus::Read
                                        ) =>
                                        {
                                            "Delivered".to_string()
                                        }
                                        None => "-".to_string(),
                                    };
                                    paint_dm_status_row(
                                        ui,
                                        "Delivered",
                                        deliv_val,
                                        pal.text_muted,
                                    );
                                } else {
                                    let mut played_rows: Vec<(String, i64)> = Vec::new();
                                    let mut read_rows: Vec<(String, i64)> = Vec::new();
                                    let mut delivered_rows: Vec<(String, i64)> = Vec::new();
                                    for (ujid, (deliv, read, played)) in by_user {
                                        if let Some(pts) = played {
                                            played_rows.push((ujid.clone(), pts));
                                            if read.is_none() {
                                                read_rows.push((ujid, pts));
                                            } else if let Some(rts) = read {
                                                read_rows.push((ujid, rts));
                                            }
                                        } else if let Some(rts) = read {
                                            read_rows.push((ujid, rts));
                                        } else if let Some(dts) = deliv {
                                            delivered_rows.push((ujid, dts));
                                        }
                                    }
                                    played_rows.sort_by(|a, b| {
                                        b.1.cmp(&a.1).then_with(|| {
                                            cache.display_name(&a.0).cmp(&cache.display_name(&b.0))
                                        })
                                    });
                                    read_rows.sort_by(|a, b| {
                                        b.1.cmp(&a.1).then_with(|| {
                                            cache.display_name(&a.0).cmp(&cache.display_name(&b.0))
                                        })
                                    });
                                    delivered_rows.sort_by(|a, b| {
                                        b.1.cmp(&a.1).then_with(|| {
                                            cache.display_name(&a.0).cmp(&cache.display_name(&b.0))
                                        })
                                    });

                                    let total_others =
                                        cache.other_group_participants_count(&msg.chat_jid);
                                    if total_others.is_none()
                                        && state.pending_group_meta_refresh.is_none()
                                    {
                                        state.pending_group_meta_refresh =
                                            Some(cache.canonical_chat_jid(&msg.chat_jid));
                                    }

                                    if total_others == Some(0) {
                                        ui.label(
                                            RichText::new("Only you are in this group.")
                                                .size(11.5)
                                                .color(pal.text_muted),
                                        );
                                    } else {
                                        if !played_rows.is_empty() {
                                            paint_section_hdr(
                                                ui,
                                                &format!("Played by ({})", played_rows.len()),
                                                pal.read_tick,
                                            );
                                            ui.add_space(4.0);
                                            for (ujid, ts) in &played_rows {
                                                paint_receipt_row(
                                                    ui,
                                                    cache.display_name(ujid),
                                                    *ts,
                                                );
                                            }
                                            if let Some(tot) = total_others
                                                && tot > played_rows.len()
                                            {
                                                ui.add_space(2.0);
                                                ui.label(
                                                    RichText::new(format!(
                                                        "{} remaining",
                                                        tot - played_rows.len()
                                                    ))
                                                    .size(11.5)
                                                    .color(pal.text_muted),
                                                );
                                            }
                                        }

                                        if !read_rows.is_empty() {
                                            if !played_rows.is_empty() {
                                                ui.add_space(8.0);
                                            }
                                            paint_section_hdr(
                                                ui,
                                                &format!("Read by ({})", read_rows.len()),
                                                pal.read_tick,
                                            );
                                            ui.add_space(4.0);
                                            for (ujid, ts) in &read_rows {
                                                paint_receipt_row(
                                                    ui,
                                                    cache.display_name(ujid),
                                                    *ts,
                                                );
                                            }
                                            if let Some(tot) = total_others
                                                && tot > read_rows.len()
                                            {
                                                ui.add_space(2.0);
                                                ui.label(
                                                    RichText::new(format!(
                                                        "{} remaining",
                                                        tot - read_rows.len()
                                                    ))
                                                    .size(11.5)
                                                    .color(pal.text_muted),
                                                );
                                            }
                                        }

                                        if !delivered_rows.is_empty() {
                                            if !read_rows.is_empty() || !played_rows.is_empty() {
                                                ui.add_space(8.0);
                                            }
                                            paint_section_hdr(
                                                ui,
                                                &format!(
                                                    "Delivered to ({})",
                                                    delivered_rows.len()
                                                ),
                                                pal.text_muted,
                                            );
                                            ui.add_space(4.0);
                                            for (ujid, ts) in &delivered_rows {
                                                paint_receipt_row(
                                                    ui,
                                                    cache.display_name(ujid),
                                                    *ts,
                                                );
                                            }
                                            let tracked = read_rows.len() + delivered_rows.len();
                                            if let Some(tot) = total_others
                                                && tot > tracked
                                            {
                                                ui.add_space(2.0);
                                                ui.label(
                                                    RichText::new(format!(
                                                        "{} remaining",
                                                        tot - tracked
                                                    ))
                                                    .size(11.5)
                                                    .color(pal.text_muted),
                                                );
                                            }
                                        }

                                        if played_rows.is_empty()
                                            && read_rows.is_empty()
                                            && delivered_rows.is_empty()
                                        {
                                            let hint = if matches!(
                                                msg.status,
                                                MessageStatus::Delivered | MessageStatus::Read
                                            ) {
                                                "Read receipts will appear here once members read this message."
                                            } else {
                                                "Waiting for delivery and read receipts..."
                                            };
                                            ui.set_max_width(ui.available_width().min(inner_w));
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(hint)
                                                        .size(11.5)
                                                        .color(pal.text_muted),
                                                )
                                                .wrap(),
                                            );
                                        }
                                    }
                                }
                            });
                    }

                    ui.add_space(12.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(inner_w, 28.0),
                        Layout::right_to_left(Align::Center),
                        |ui| {
                            if pill_button(
                                ui,
                                "Close",
                                pal.accent,
                                Color32::WHITE,
                                Stroke::NONE,
                                8,
                                Vec2::new(82.0, 28.0),
                                true,
                            )
                            .clicked()
                            {
                                close_now = true;
                            }
                        },
                    );
                });
        });

    let card_rect = card_area_resp.response.rect;
    if backdrop_resp.clicked()
        && backdrop_resp
            .interact_pointer_pos()
            .is_some_and(|p| !card_rect.contains(p))
    {
        close_now = true;
    }

    if close_now {
        state.message_info_modal = None;
    }
}

pub fn render_reaction_details_modal(
    ctx: &egui::Context,
    pal: &WaPalette,
    cache: &UiCache,
    avatars: &mut AvatarCache,
    state: &mut ChatViewState,
    cmd_tx: &UnboundedSender<UiCommand>,
) -> ChatAction {
    let Some(mut modal) = state.reaction_details_modal.clone() else {
        return ChatAction::None;
    };
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        state.reaction_details_modal = None;
        return ChatAction::None;
    }

    let canon_chat = cache.canonical_chat_jid(&modal.chat_jid);
    let live_reactions: Option<Vec<(String, String)>> = if modal.is_album {
        None
    } else {
        cache
            .messages
            .get(&canon_chat)
            .or_else(|| cache.messages.get(&modal.chat_jid))
            .and_then(|list| list.iter().find(|m| m.id == modal.msg_id))
            .map(|m| m.reactions.clone())
    };
    let reactions = live_reactions.unwrap_or_else(|| modal.reactions.clone());
    if reactions.is_empty() {
        state.reaction_details_modal = None;
        return ChatAction::None;
    }

    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for (_, emoji) in &reactions {
        let em = emoji.trim();
        if !em.is_empty() {
            *counts.entry(em.to_string()).or_insert(0) += 1;
        }
    }
    let total_count: usize = counts.values().sum();
    if let Some(ref sel) = modal.selected_emoji
        && !counts.contains_key(sel)
    {
        modal.selected_emoji = None;
    }

    let screen = ctx.content_rect();
    let modal_w = (screen.width() - 24.0).clamp(240.0, 348.0);
    let inner_w = (modal_w - 28.0).max(200.0);

    let backdrop_resp = egui::Area::new(ctx.viewport_id().0.with("wa_react_details_backdrop"))
        .order(egui::Order::Middle)
        .fixed_pos(screen.min)
        .interactable(true)
        .show(ctx, |ui| {
            ui.set_min_size(screen.size());
            ui.set_max_size(screen.size());
            ui.painter().rect_filled(
                screen,
                CornerRadius::ZERO,
                Color32::from_rgba_unmultiplied(10, 12, 16, 110),
            );
            ui.interact(
                screen,
                ui.make_persistent_id("wa_react_details_scrim"),
                Sense::click(),
            )
        })
        .inner;

    let shadow = egui::epaint::Shadow {
        offset: [0, 8],
        blur: 24,
        spread: 0,
        color: Color32::from_rgba_unmultiplied(0, 0, 0, 56),
    };
    let mut close_now = false;
    let mut action = ChatAction::None;
    let mut removed_self = false;
    let card_area_resp = egui::Area::new(ctx.viewport_id().0.with("wa_react_details_card"))
        .order(egui::Order::Foreground)
        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(pal.bg_surface)
                .stroke(Stroke::new(1.0, pal.border_interactive))
                .corner_radius(CornerRadius::same(14))
                .shadow(shadow)
                .inner_margin(egui::Margin::same(14))
                .show(ui, |ui| {
                    ui.set_width(inner_w);
                    ui.set_max_width(inner_w);

                    ui.allocate_ui_with_layout(
                        Vec2::new(inner_w, 28.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.label(
                                RichText::new("Reactions")
                                    .strong()
                                    .size(15.0)
                                    .color(pal.text_primary),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let (cls_r, cls_resp) =
                                    ui.allocate_exact_size(Vec2::splat(24.0), Sense::click());
                                let cls_resp = cls_resp
                                    .on_hover_cursor(CursorIcon::PointingHand)
                                    .on_hover_text("Close (Esc)");
                                if cls_resp.hovered() {
                                    ui.painter()
                                        .circle_filled(cls_r.center(), 11.0, pal.bg_hover);
                                }
                                paint_close_icon(
                                    ui.painter(),
                                    cls_r.center(),
                                    10.5,
                                    pal.text_primary,
                                );
                                if cls_resp.clicked() {
                                    close_now = true;
                                }
                            });
                        },
                    );
                    ui.add_space(6.0);

                    egui::ScrollArea::horizontal()
                        .id_salt("wa_react_details_tabs")
                        .max_width(inner_w)
                        .scroll_bar_visibility(
                            egui::scroll_area::ScrollBarVisibility::AlwaysHidden,
                        )
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                let all_active = modal.selected_emoji.is_none();
                                let all_bg = if all_active {
                                    pal.accent
                                } else {
                                    pal.bg_elevated
                                };
                                let all_fg = if all_active {
                                    Color32::WHITE
                                } else {
                                    pal.text_primary
                                };
                                if pill_button(
                                    ui,
                                    &format!("All {total_count}"),
                                    all_bg,
                                    all_fg,
                                    Stroke::NONE,
                                    10,
                                    Vec2::new(56.0, 26.0),
                                    true,
                                )
                                .clicked()
                                {
                                    modal.selected_emoji = None;
                                }
                                for (emoji, cnt) in &counts {
                                    let active = modal.selected_emoji.as_deref() == Some(emoji);
                                    let bg = if active { pal.accent } else { pal.bg_elevated };
                                    let fg = if active {
                                        Color32::WHITE
                                    } else {
                                        pal.text_primary
                                    };
                                    let lbl = format!("{emoji} {cnt}");
                                    let est_w =
                                        (lbl.chars().count() as f32 * 9.0 + 18.0).max(46.0);
                                    if pill_button(
                                        ui,
                                        &lbl,
                                        bg,
                                        fg,
                                        Stroke::NONE,
                                        10,
                                        Vec2::new(est_w, 26.0),
                                        true,
                                    )
                                    .clicked()
                                    {
                                        modal.selected_emoji = Some(emoji.clone());
                                    }
                                }
                            });
                        });

                    ui.add_space(6.0);
                    ui.separator();
                    ui.add_space(4.0);

                    let blur = cache.prefs.privacy.enabled && cache.prefs.privacy.blur_names;
                    let mut entries: Vec<(bool, String, String, String, String)> = reactions
                        .iter()
                        .filter_map(|(sender, emoji)| {
                            let em = emoji.trim();
                            if em.is_empty() {
                                return None;
                            }
                            if let Some(ref sel) = modal.selected_emoji
                                && em != sel
                            {
                                return None;
                            }
                            let (is_self, av_jid, name, sub) =
                                resolve_reactor_entry(cache, sender);
                            Some((is_self, av_jid, name, sub, em.to_string()))
                        })
                        .collect();
                    entries.sort_by(|a, b| {
                        b.0.cmp(&a.0)
                            .then_with(|| a.2.to_lowercase().cmp(&b.2.to_lowercase()))
                            .then_with(|| a.4.cmp(&b.4))
                    });

                    let list_max_h = (screen.height() - 180.0).clamp(110.0, 240.0);
                    let row_h = 46.0;
                    egui::ScrollArea::vertical()
                        .id_salt("wa_react_details_list")
                        .max_height(list_max_h)
                        .auto_shrink([false, true])
                        .show_rows(ui, row_h, entries.len(), |ui, range| {
                            ui.set_min_width(inner_w);
                            ui.set_max_width(inner_w);
                            ui.spacing_mut().item_spacing.y = 2.0;
                            for idx in range {
                                let (is_self, ref av_jid, ref name, ref sub, ref emoji) =
                                    entries[idx];
                                let (row_r, mut row_resp) = ui.allocate_exact_size(
                                    Vec2::new(inner_w, row_h),
                                    if is_self {
                                        Sense::click()
                                    } else {
                                        Sense::hover()
                                    },
                                );
                                if is_self {
                                    row_resp = row_resp
                                        .on_hover_cursor(CursorIcon::PointingHand)
                                        .on_hover_text("Click to remove your reaction");
                                    if row_resp.hovered() {
                                        ui.painter().rect_filled(
                                            row_r,
                                            CornerRadius::same(10),
                                            pal.bg_hover,
                                        );
                                    }
                                }
                                let row_revealed = !blur || row_resp.hovered();
                                let shown_name = if blur && !is_self && !row_revealed {
                                    "Contact hidden".to_string()
                                } else {
                                    name.clone()
                                };
                                let shown_sub = if blur && !is_self && !row_revealed {
                                    String::new()
                                } else {
                                    sub.clone()
                                };

                                let av_rect = Rect::from_center_size(
                                    pos2(row_r.left() + 20.0, row_r.center().y),
                                    Vec2::splat(32.0),
                                );
                                let mut av_ui = ui.new_child(UiBuilder::new().max_rect(av_rect));
                                avatars.paint_avatar(
                                    &mut av_ui,
                                    ctx,
                                    cmd_tx,
                                    av_jid,
                                    cache.resolved_pn_for(av_jid),
                                    &shown_name,
                                    false,
                                    32.0,
                                );

                                let text_left = row_r.left() + 46.0;
                                let emoji_reserve = 34.0;
                                let text_w = (row_r.right() - text_left - emoji_reserve).max(60.0);
                                let name_font = FontId::new(13.0, egui::FontFamily::Proportional);
                                let trunc_name = truncate_to_width(
                                    ui.painter(),
                                    &shown_name,
                                    &name_font,
                                    text_w,
                                );
                                if shown_sub.is_empty() {
                                    ui.painter().text(
                                        pos2(text_left, row_r.center().y),
                                        egui::Align2::LEFT_CENTER,
                                        trunc_name,
                                        name_font,
                                        pal.text_primary,
                                    );
                                } else {
                                    ui.painter().text(
                                        pos2(text_left, row_r.center().y - 7.5),
                                        egui::Align2::LEFT_CENTER,
                                        trunc_name,
                                        name_font,
                                        pal.text_primary,
                                    );
                                    let sub_font = FontId::proportional(11.0);
                                    let trunc_sub = truncate_to_width(
                                        ui.painter(),
                                        &shown_sub,
                                        &sub_font,
                                        text_w,
                                    );
                                    ui.painter().text(
                                        pos2(text_left, row_r.center().y + 8.0),
                                        egui::Align2::LEFT_CENTER,
                                        trunc_sub,
                                        sub_font,
                                        pal.text_muted,
                                    );
                                }

                                ui.painter().text(
                                    pos2(row_r.right() - 14.0, row_r.center().y),
                                    egui::Align2::CENTER_CENTER,
                                    emoji,
                                    FontId::proportional(17.5),
                                    pal.text_primary,
                                );

                                if is_self && row_resp.clicked() {
                                    action = ChatAction::SendReaction {
                                        chat_jid: modal.chat_jid.clone(),
                                        msg_id: modal.msg_id.clone(),
                                        sender_jid: modal.msg_sender_jid.clone(),
                                        from_me: modal.msg_from_me,
                                        emoji: String::new(),
                                    };
                                    removed_self = true;
                                }
                            }
                        });
                });
        });

    let card_rect = card_area_resp.response.rect;
    if backdrop_resp.clicked()
        && backdrop_resp
            .interact_pointer_pos()
            .is_some_and(|p| !card_rect.contains(p))
    {
        close_now = true;
    }

    if removed_self && modal.is_album {
        modal.reactions.retain(|(s, _)| {
            let trimmed = s.trim();
            trimmed != "me" && !cache.is_own_chat(trimmed)
        });
        if modal.reactions.is_empty() {
            close_now = true;
        }
    }

    if close_now {
        state.reaction_details_modal = None;
    } else {
        state.reaction_details_modal = Some(modal);
    }
    action
}

fn info_kv_row(ui: &mut egui::Ui, pal: &WaPalette, inner_w: f32, k: &str, v: &str) {
    let key_w = 78.0;
    let val_w = (inner_w - key_w - 8.0).max(120.0);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.allocate_ui_with_layout(
            Vec2::new(key_w, 18.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.set_min_width(key_w);
                ui.label(RichText::new(k).strong().size(12.0).color(pal.text_muted));
            },
        );
        ui.allocate_ui_with_layout(
            Vec2::new(val_w, 18.0),
            Layout::top_down(Align::LEFT),
            |ui| {
                ui.set_max_width(val_w);
                ui.add(
                    egui::Label::new(RichText::new(v).size(12.0).color(pal.text_primary)).wrap(),
                );
            },
        );
    });
    ui.add_space(4.0);
}

fn save_sticker_file_dialog(local: &Path) {
    if let Some(dest) = rfd::FileDialog::new()
        .set_file_name("sticker.webp")
        .add_filter("WebP Sticker", &["webp"])
        .save_file()
    {
        let _ = std::fs::copy(local, dest);
    }
}

pub fn render_sticker_action_modal(
    ctx: &egui::Context,
    pal: &WaPalette,
    cache: &UiCache,
    active_chat_jid: Option<&str>,
    state: &mut ChatViewState,
    cmd_tx: &UnboundedSender<UiCommand>,
) -> ChatAction {
    let Some(orig) = state.sticker_action_modal.clone() else {
        return ChatAction::None;
    };
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        state.sticker_action_modal = None;
        return ChatAction::None;
    }
    let canon_chat = cache.canonical_chat_jid(&orig.chat_jid);
    let msg = cache
        .messages
        .get(&canon_chat)
        .or_else(|| cache.messages.get(&orig.chat_jid))
        .and_then(|list| list.iter().find(|m| m.id == orig.id))
        .cloned()
        .unwrap_or(orig);
    let Some(media) = msg.media.as_ref().filter(|m| m.kind == MediaKind::Sticker) else {
        state.sticker_action_modal = None;
        return ChatAction::None;
    };

    let is_fav = cache.is_sticker_favorited(&msg);
    let mut open = true;
    let mut action = ChatAction::None;
    let modal_w = (ctx.content_rect().width() - 24.0).clamp(220.0, 280.0);
    let full_btn_w = (modal_w - 32.0).max(176.0);
    let half_btn_w = ((full_btn_w - 6.0) * 0.5).max(80.0);

    egui::Window::new("Sticker")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
        .fixed_size(Vec2::new(modal_w, 0.0))
        .show(ctx, |ui| {
            ui.set_max_width(full_btn_w);
            ui.vertical_centered(|ui| {
                ui.add_space(4.0);
                if let Some(local) = &media.local_path
                    && let Some(tex) = load_image_texture(
                        ctx,
                        local,
                        &mut state.image_textures,
                        &mut state.failed_images,
                        Some((&mut state.decoding_images, &state.decoded_tx)),
                    )
                {
                    let sz = tex.resolution_vec2();
                    let scale = (160.0 / sz.x.max(1.0)).min(160.0 / sz.y.max(1.0)).min(1.0);
                    ui.add(
                        egui::Image::new((tex.id(), sz * scale))
                            .corner_radius(CornerRadius::same(8)),
                    );
                } else {
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(136.0), Sense::hover());
                    ui.painter()
                        .rect_filled(r, CornerRadius::same(14), pal.bg_elevated);
                    if media.downloading {
                        let spin_r = Rect::from_center_size(r.center(), Vec2::splat(22.0));
                        ui.scope_builder(UiBuilder::new().max_rect(spin_r), |ui| {
                            ui.spinner();
                        });
                    } else {
                        paint_ink_centered_text(
                            ui.painter(),
                            r.center(),
                            "Sticker",
                            FontId::proportional(13.0),
                            pal.text_muted,
                        );
                    }
                    if !media.downloading && media.can_download() {
                        ui.add_space(6.0);
                        if pill_button(
                            ui,
                            "Download Sticker",
                            pal.bg_elevated,
                            pal.text_primary,
                            Stroke::new(1.0, pal.border_interactive),
                            10,
                            Vec2::new(full_btn_w, 28.0),
                            true,
                        )
                        .clicked()
                        {
                            let _ = cmd_tx.send(UiCommand::DownloadMedia {
                                chat_jid: msg.chat_jid.clone(),
                                msg_id: msg.id.clone(),
                                sender_jid: msg.sender_jid.clone(),
                                from_me: msg.from_me,
                                media: media.clone(),
                                silent: false,
                            });
                            action = ChatAction::StartDownload {
                                chat_jid: msg.chat_jid.clone(),
                                msg_id: msg.id.clone(),
                            };
                        }
                    }
                }

                ui.add_space(6.0);
                if is_fav {
                    ui.horizontal(|ui| {
                        let center_x = ui.available_width() * 0.5;
                        ui.add_space((center_x - 62.0).max(0.0));
                        let (star_r, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                        paint_star_icon(
                            ui.painter(),
                            star_r.center(),
                            11.0,
                            Color32::from_rgb(0xF5, 0x9E, 0x0B),
                            true,
                        );
                        ui.label(
                            RichText::new("Saved in Favorites")
                                .size(12.0)
                                .color(pal.text_muted),
                        );
                    });
                }

                ui.add_space(6.0);
                let fav_lbl = if is_fav {
                    "Remove from Favorites"
                } else {
                    "Add to Favorites"
                };
                let (fav_fill, fav_fg, fav_stroke) = if is_fav {
                    (
                        pal.bg_elevated,
                        pal.text_primary,
                        Stroke::new(1.0, pal.border_interactive),
                    )
                } else {
                    (pal.accent, Color32::WHITE, Stroke::NONE)
                };
                if pill_button(
                    ui,
                    fav_lbl,
                    fav_fill,
                    fav_fg,
                    fav_stroke,
                    10,
                    Vec2::new(full_btn_w, 32.0),
                    true,
                )
                .clicked()
                {
                    action = ChatAction::ToggleFavoriteStickerFromMessage(msg.clone());
                }

                ui.add_space(6.0);
                let can_send_here = media.local_path.is_some() && active_chat_jid.is_some();
                if pill_button(
                    ui,
                    "Send to This Chat",
                    pal.bg_elevated,
                    pal.text_primary,
                    Stroke::new(1.0, pal.border_interactive),
                    10,
                    Vec2::new(full_btn_w, 30.0),
                    can_send_here,
                )
                .clicked()
                    && let (Some(local), Some(target_chat)) = (&media.local_path, active_chat_jid)
                {
                    action = ChatAction::SendSticker {
                        chat_jid: target_chat.to_string(),
                        path: local.clone(),
                    };
                    state.sticker_action_modal = None;
                }
            });

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if pill_button(
                    ui,
                    "Reply",
                    pal.bg_elevated,
                    pal.text_primary,
                    Stroke::new(1.0, pal.border_interactive),
                    10,
                    Vec2::new(half_btn_w, 28.0),
                    true,
                )
                .clicked()
                {
                    state.replying_to = Some(ReplyContext {
                        msg_id: msg.id.clone(),
                        sender_jid: msg.sender_jid.clone(),
                        text: "[Sticker]".to_string(),
                        from_me: msg.from_me,
                        remote_chat_jid: None,
                        remote_chat_name: None,
                    });
                    state.editing_msg = None;
                    state.composer_focus_requested = true;
                    state.sticker_action_modal = None;
                }
                if pill_button(
                    ui,
                    "Forward...",
                    pal.bg_elevated,
                    pal.text_primary,
                    Stroke::new(1.0, pal.border_interactive),
                    10,
                    Vec2::new(half_btn_w, 28.0),
                    media.local_path.is_some(),
                )
                .clicked()
                {
                    state.forward_msg = Some(msg.clone());
                    state.forward_search.clear();
                    state.sticker_action_modal = None;
                }
            });

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if media.local_path.is_some()
                    && pill_button(
                        ui,
                        "Save File...",
                        pal.bg_elevated,
                        pal.text_primary,
                        Stroke::new(1.0, pal.border_interactive),
                        10,
                        Vec2::new(half_btn_w, 28.0),
                        true,
                    )
                    .clicked()
                    && let Some(local) = &media.local_path
                {
                    save_sticker_file_dialog(local);
                }
                let close_w = if media.local_path.is_some() {
                    half_btn_w
                } else {
                    full_btn_w
                };
                if pill_button(
                    ui,
                    "Close",
                    pal.bg_elevated,
                    pal.text_primary,
                    Stroke::new(1.0, pal.border_interactive),
                    10,
                    Vec2::new(close_w, 28.0),
                    true,
                )
                .clicked()
                {
                    state.sticker_action_modal = None;
                }
            });
        });

    if !open {
        state.sticker_action_modal = None;
    }
    action
}

fn resolve_picker_phone(jid: &str, lid_to_pn: &HashMap<String, String>) -> Option<String> {
    let bare = crate::cache::strip_device_suffix(jid);
    if bare.ends_with("@s.whatsapp.net") {
        let user = bare.split('@').next().unwrap_or("");
        let digits: String = user.chars().filter(|c| c.is_ascii_digit()).collect();
        if digits.len() >= 5 && digits.chars().any(|c| c != '0') {
            return Some(digits);
        }
    } else if bare.ends_with("@lid")
        && let Some(pn_jid) = lid_to_pn.get(&bare)
    {
        return resolve_picker_phone(pn_jid, lid_to_pn);
    }
    None
}

fn is_numeric_contact_label(name: &str) -> bool {
    let trimmed = name.trim();
    trimmed.is_empty()
        || trimmed.starts_with('+')
        || trimmed
            .chars()
            .all(|c| c.is_ascii_digit() || c == ' ' || c == '-')
}

fn collect_contact_picker_candidates(cache: &UiCache, query: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut seen_phones = HashSet::new();
    for (jid, name, phone_sub) in crate::ui::sidebar::collect_new_chat_contacts(cache, query) {
        let phone = resolve_picker_phone(&jid, &cache.lid_to_pn).or_else(|| {
            let digits: String = phone_sub.chars().filter(|c| c.is_ascii_digit()).collect();
            (digits.len() >= 6).then_some(digits)
        });
        if let Some(phone_digits) = phone
            && seen_phones.insert(phone_digits.clone())
        {
            out.push((name, phone_digits));
        }
    }
    out
}

fn render_contact_cards_block(
    ui: &mut egui::Ui,
    pal: &WaPalette,
    msg: &ChatMessage,
    text_color: Color32,
    meta_color: Color32,
) -> Option<ChatAction> {
    let mut action = None;
    let card_w = ui.available_width().clamp(196.0, 240.0);
    let on_dark_bubble =
        (u16::from(text_color.r()) + u16::from(text_color.g()) + u16::from(text_color.b())) > 380;
    let divider_col = text_color.gamma_multiply(0.16);
    let hover_fill = text_color.gamma_multiply(0.10);
    let av_bg = if on_dark_bubble {
        Color32::from_rgba_unmultiplied(255, 255, 255, 34)
    } else {
        pal.accent_soft
    };
    let av_fg = if on_dark_bubble {
        text_color
    } else {
        pal.accent
    };

    let mut paint_single_card = |ui: &mut egui::Ui, contact: &SharedContact| {
        ui.vertical(|ui| {
            ui.set_width(card_w);
            ui.spacing_mut().item_spacing.y = 6.0;

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                let (av_r, _) = ui.allocate_exact_size(Vec2::splat(36.0), Sense::hover());
                ui.painter().circle_filled(av_r.center(), 18.0, av_bg);
                let initial = contact
                    .display_name
                    .chars()
                    .find(|c| !c.is_whitespace())
                    .map(|c| c.to_uppercase().to_string())
                    .unwrap_or_else(|| "?".to_string());
                paint_ink_centered_text(
                    ui.painter(),
                    av_r.center(),
                    initial,
                    FontId::proportional(14.5),
                    av_fg,
                );

                ui.vertical(|ui| {
                    ui.set_max_width((card_w - 48.0).max(90.0));
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.add(
                        egui::Label::new(
                            RichText::new(&contact.display_name)
                                .size(13.5)
                                .strong()
                                .color(text_color),
                        )
                        .truncate(),
                    );
                    let sub = contact
                        .phones
                        .first()
                        .map(|s| s.as_str())
                        .unwrap_or("WhatsApp Contact");
                    ui.add(
                        egui::Label::new(RichText::new(sub).size(11.5).color(meta_color))
                            .truncate(),
                    );
                });
            });

            if contact.wa_jid.is_some() || !contact.phones.is_empty() {
                let (div_r, _) = ui.allocate_exact_size(Vec2::new(card_w, 1.0), Sense::hover());
                ui.painter().line_segment(
                    [pos2(div_r.left(), div_r.center().y), pos2(div_r.right(), div_r.center().y)],
                    Stroke::new(1.0, divider_col),
                );

                let has_msg = contact.wa_jid.is_some();
                let has_copy = !contact.phones.is_empty();
                let btn_count = usize::from(has_msg) + usize::from(has_copy);
                let strip_h = 26.0;
                let (strip_r, _) =
                    ui.allocate_exact_size(Vec2::new(card_w, strip_h), Sense::hover());
                let each_w = if btn_count > 1 {
                    (strip_r.width() - 1.0) * 0.5
                } else {
                    strip_r.width()
                };
                let mut cursor_x = strip_r.left();

                if let Some(ref wa_jid) = contact.wa_jid {
                    let btn_r = Rect::from_min_size(
                        pos2(cursor_x, strip_r.top()),
                        Vec2::new(each_w, strip_h),
                    );
                    let resp = ui
                        .interact(
                            btn_r,
                            ui.scope_id().with(("wa_contact_msg", &msg.id, &contact.display_name)),
                            Sense::click(),
                        )
                        .on_hover_cursor(CursorIcon::PointingHand);
                    if resp.hovered() {
                        ui.painter().rect_filled(btn_r, CornerRadius::same(7), hover_fill);
                    }
                    let g = ui.painter().layout_no_wrap(
                        "Message".to_string(),
                        FontId::proportional(12.5),
                        text_color,
                    );
                    ui.painter().galley(
                        pos2(
                            btn_r.center().x - g.size().x * 0.5,
                            btn_r.center().y - g.size().y * 0.5,
                        ),
                        g,
                        text_color,
                    );
                    if resp.clicked() {
                        action = Some(ChatAction::OpenContactChat {
                            jid: wa_jid.clone(),
                            display_name: contact.display_name.clone(),
                        });
                    }
                    cursor_x += each_w;
                }

                if has_msg && has_copy {
                    ui.painter().line_segment(
                        [
                            pos2(cursor_x + 0.5, strip_r.top() + 4.0),
                            pos2(cursor_x + 0.5, strip_r.bottom() - 4.0),
                        ],
                        Stroke::new(1.0, divider_col),
                    );
                    cursor_x += 1.0;
                }

                if let Some(phone) = contact.phones.first() {
                    let btn_r = Rect::from_min_size(
                        pos2(cursor_x, strip_r.top()),
                        Vec2::new(each_w, strip_h),
                    );
                    let resp = ui
                        .interact(
                            btn_r,
                            ui.scope_id().with(("wa_contact_copy", &msg.id, phone)),
                            Sense::click(),
                        )
                        .on_hover_cursor(CursorIcon::PointingHand);
                    if resp.hovered() {
                        ui.painter().rect_filled(btn_r, CornerRadius::same(7), hover_fill);
                    }
                    let g = ui.painter().layout_no_wrap(
                        "Copy".to_string(),
                        FontId::proportional(12.5),
                        text_color,
                    );
                    ui.painter().galley(
                        pos2(
                            btn_r.center().x - g.size().x * 0.5,
                            btn_r.center().y - g.size().y * 0.5,
                        ),
                        g,
                        text_color,
                    );
                    if resp.clicked() {
                        action = Some(ChatAction::CopyText {
                            text: phone.clone(),
                            toast: format!("Copied {phone}"),
                        });
                    }
                }
            }
        });
    };

    ui.vertical(|ui| {
        ui.set_width(card_w);
        ui.spacing_mut().item_spacing.y = 8.0;
        if msg.contacts.len() > 4 {
            egui::ScrollArea::vertical()
                .id_salt(("wa_contact_cards_scroll", &msg.id))
                .max_height(240.0)
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 8.0;
                    for (idx, c) in msg.contacts.iter().enumerate() {
                        if idx > 0 {
                            let (dr, _) = ui.allocate_exact_size(Vec2::new(card_w, 1.0), Sense::hover());
                            ui.painter().line_segment(
                                [pos2(dr.left(), dr.center().y), pos2(dr.right(), dr.center().y)],
                                Stroke::new(1.0, divider_col),
                            );
                        }
                        paint_single_card(ui, c);
                    }
                });
        } else {
            for (idx, c) in msg.contacts.iter().enumerate() {
                if idx > 0 {
                    let (dr, _) = ui.allocate_exact_size(Vec2::new(card_w, 1.0), Sense::hover());
                    ui.painter().line_segment(
                        [pos2(dr.left(), dr.center().y), pos2(dr.right(), dr.center().y)],
                        Stroke::new(1.0, divider_col),
                    );
                }
                paint_single_card(ui, c);
            }
        }
    });

    action
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::MediaAttachment;

    #[test]
    fn chat_header_pill_is_compact_and_centered() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let jid = "628123456789@s.whatsapp.net";
        cache.upsert_contact(jid, Some(jid), None, "nui");

        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = ChatViewState::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();

        let raw_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(800.0, 120.0))),
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw_input, |ui| {
            let c = ui.ctx().clone();
            egui::Panel::top("test_hdr").show(ui, |ui| {
                render_chat_header(ui, &c, &pal, &cache, &mut avatars, jid, None, None, &mut state, &cmd_tx);
            });
        });
        out.textures_delta.clear();

        let mut flat = Vec::new();
        for clipped in &out.shapes {
            push_shapes(&clipped.shape, &mut flat);
        }
        let title_bounds = flat
            .iter()
            .find_map(|s| match s {
                egui::epaint::Shape::Text(t) if t.galley.text() == "nui" => {
                    Some((t.pos, t.galley.size()))
                }
                _ => None,
            })
            .expect("Centered chat title must render");
        assert!(
            title_bounds.1.x < 140.0,
            "Short chat title width unexpectedly wide: {}",
            title_bounds.1.x
        );
        let center_x = title_bounds.0.x + title_bounds.1.x * 0.5;
        assert!(
            (center_x - 400.0).abs() < 12.0,
            "Header chat title not centered: center_x={center_x}"
        );
        let has_pill_border = flat.iter().any(|s| match s {
            egui::epaint::Shape::Rect(r) => {
                r.stroke.width > 0.0 && (r.rect.height() - 22.0).abs() < 2.0
            }
            _ => false,
        });
        assert!(
            !has_pill_border,
            "Chat header title must not draw a border box around the name"
        );
    }

    fn push_shapes<'a>(shape: &'a egui::epaint::Shape, out: &mut Vec<&'a egui::epaint::Shape>) {
        match shape {
            egui::epaint::Shape::Vec(v) => {
                for child in v {
                    push_shapes(child, out);
                }
            }
            other => out.push(other),
        }
    }

    #[test]
    fn group_bubbles_share_exact_left_x_with_and_without_avatar() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let group_jid = "1203630011223344@g.us".to_string();
        let sender_jid = "6281122334455@s.whatsapp.net".to_string();
        cache.upsert_contact(&sender_jid, Some(&sender_jid), None, "Alice Member");
        cache.upsert_message(
            ChatMessage {
                id: "m1".to_string(),
                chat_jid: group_jid.clone(),
                sender_jid: sender_jid.clone(),
                sender_name: "Alice".to_string(),
                text: "first bubble in burst".to_string(),
                timestamp: 1_796_000_000,
                from_me: false,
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
            None,
            false,
        );
        cache.upsert_message(
            ChatMessage {
                id: "m2".to_string(),
                chat_jid: group_jid.clone(),
                sender_jid: sender_jid.clone(),
                sender_name: "Alice".to_string(),
                text: "second bubble with avatar".to_string(),
                timestamp: 1_796_000_010,
                from_me: false,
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
            None,
            false,
        );

        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = ChatViewState::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();

        let raw_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(700.0, 400.0))),
            ..Default::default()
        };
        let mut last_out = None;
        for _ in 0..2 {
            let mut out = ctx.run_ui(raw_input.clone(), |ui| {
                let c = ui.ctx().clone();
                egui::CentralPanel::default().show(ui, |ui| {
                    render_chat_messages(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &mut avatars,
                        &group_jid,
                        &mut state,
                        &cmd_tx,
                    );
                });
            });
            out.textures_delta.clear();
            last_out = Some(out);
        }
        let out = last_out.unwrap();

        let mut flat = Vec::new();
        for clipped in &out.shapes {
            push_shapes(&clipped.shape, &mut flat);
        }
        let bubble_lefts: Vec<f32> = flat
            .iter()
            .filter_map(|s| match s {
                egui::epaint::Shape::Rect(r) if r.fill == pal.bubble_incoming && r.rect.height() >= 24.0 => {
                    Some(r.rect.left())
                }
                _ => None,
            })
            .collect();
        assert_eq!(bubble_lefts.len(), 2, "Expected 2 incoming group bubbles, got {bubble_lefts:?}");
        assert!(
            (bubble_lefts[0] - bubble_lefts[1]).abs() < 0.1,
            "Group bubbles shifted horizontally: left0={} vs left1={}",
            bubble_lefts[0],
            bubble_lefts[1]
        );
    }

    #[test]
    fn composer_plus_and_capsule_share_exact_vertical_center() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let cache = UiCache::default();
        let mut state = ChatViewState::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let tmp = std::env::temp_dir();

        let raw_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(700.0, 120.0))),
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw_input, |ui| {
            let c = ui.ctx().clone();
            egui::Panel::bottom("test_comp").show(ui, |ui| {
                render_chat_composer(ui, &c, &pal, &cache, &tmp, "123@s.whatsapp.net", &mut state, &cmd_tx);
            });
        });
        out.textures_delta.clear();

        let mut flat = Vec::new();
        for clipped in &out.shapes {
            push_shapes(&clipped.shape, &mut flat);
        }
        let plus_center_y = flat.iter().find_map(|s| match s {
            egui::epaint::Shape::Circle(c) if (c.radius - 18.0).abs() < 0.5 => Some(c.center.y),
            _ => None,
        });
        let capsule_rect = flat.iter().find_map(|s| match s {
            egui::epaint::Shape::Rect(r) if r.fill == pal.bg_composer => Some(r.rect),
            _ => None,
        });
        let plus_y = plus_center_y.expect("Plus circle radius 18.0 must render");
        let cap = capsule_rect.expect("Composer capsule rect must render");
        assert!(
            cap.height() <= 40.0,
            "Single-line composer capsule too tall: {}",
            cap.height()
        );
        assert!(
            (plus_y - cap.center().y).abs() <= 1.0,
            "Plus button center_y ({plus_y}) != capsule center_y ({})",
            cap.center().y
        );
    }

    #[test]
    fn group_avatar_aligns_with_bubble_bottom() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let group_jid = "1203630011223344@g.us".to_string();
        let sender_jid = "6281122334455@s.whatsapp.net".to_string();
        cache.upsert_contact(&sender_jid, Some(&sender_jid), None, "Bob - CS '25");
        cache.upsert_message(
            ChatMessage {
                id: "mq1".to_string(),
                chat_jid: group_jid.clone(),
                sender_jid: sender_jid.clone(),
                sender_name: "Bob".to_string(),
                text: "reply body line".to_string(),
                timestamp: 1_796_000_000,
                from_me: false,
                media: None,
                status: MessageStatus::Delivered,
                quoted_preview: Some("JANGAN NGARETT".to_string()),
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
            None,
            false,
        );

        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = ChatViewState::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();

        let raw_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(700.0, 400.0))),
            ..Default::default()
        };
        let mut last_out = None;
        for _ in 0..2 {
            let mut out = ctx.run_ui(raw_input.clone(), |ui| {
                let c = ui.ctx().clone();
                egui::CentralPanel::default().show(ui, |ui| {
                    render_chat_messages(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &mut avatars,
                        &group_jid,
                        &mut state,
                        &cmd_tx,
                    );
                });
            });
            out.textures_delta.clear();
            last_out = Some(out);
        }
        let out = last_out.unwrap();

        let mut flat = Vec::new();
        for clipped in &out.shapes {
            push_shapes(&clipped.shape, &mut flat);
        }
        let bubble_bot = flat
            .iter()
            .find_map(|s| match s {
                egui::epaint::Shape::Rect(r) if r.fill == pal.bubble_incoming => {
                    Some(r.rect.bottom())
                }
                _ => None,
            })
            .expect("Incoming group bubble rect must render");
        let avatar_bot = flat
            .iter()
            .find_map(|s| match s {
                egui::epaint::Shape::Circle(c) if (c.radius - 14.0).abs() < 0.5 => {
                    Some(c.center.y + c.radius)
                }
                _ => None,
            })
            .expect("28px fallback avatar circle must render");
        assert!(
            (avatar_bot - bubble_bot).abs() <= 1.0,
            "Avatar bottom ({avatar_bot}) must align with bubble bottom ({bubble_bot})"
        );
    }

    #[test]
    fn media_photo_and_video_cards_share_uniform_width() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let chat_jid = "1203630011223344@g.us".to_string();
        let sender_jid = "6281122334455@s.whatsapp.net".to_string();

        cache.upsert_message(
            ChatMessage {
                id: "img1".to_string(),
                chat_jid: chat_jid.clone(),
                sender_jid: sender_jid.clone(),
                sender_name: "farrel".to_string(),
                text: String::new(),
                timestamp: 1_796_000_000,
                from_me: false,
                media: Some(MediaAttachment {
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
                    file_length: 918 * 1024,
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
            },
            None,
            false,
        );
        cache.upsert_message(
            ChatMessage {
                id: "vid1".to_string(),
                chat_jid: chat_jid.clone(),
                sender_jid: sender_jid.clone(),
                sender_name: "farrel".to_string(),
                text: String::new(),
                timestamp: 1_796_000_300,
                from_me: false,
                media: Some(MediaAttachment {
                    kind: MediaKind::Video,
                    filename: "video.mp4".to_string(),
                    mime_type: "video/mp4".to_string(),
                    caption: None,
                    local_path: None,
                    thumbnail_path: None,
                    width: None,
                    height: None,
                    direct_path: None,
                    media_key: None,
                    file_sha256: None,
                    file_enc_sha256: None,
                    file_length: 3_759 * 1024,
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
            },
            None,
            false,
        );

        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = ChatViewState::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let raw_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(760.0, 500.0))),
            ..Default::default()
        };
        let mut last_out = None;
        for _ in 0..2 {
            let mut out = ctx.run_ui(raw_input.clone(), |ui| {
                let c = ui.ctx().clone();
                egui::CentralPanel::default().show(ui, |ui| {
                    render_chat_messages(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &mut avatars,
                        &chat_jid,
                        &mut state,
                        &cmd_tx,
                    );
                });
            });
            out.textures_delta.clear();
            last_out = Some(out);
        }
        let out = last_out.unwrap();
        let mut flat = Vec::new();
        for clipped in &out.shapes {
            push_shapes(&clipped.shape, &mut flat);
        }
        let card_widths: Vec<f32> = flat
            .iter()
            .filter_map(|s| match s {
                egui::epaint::Shape::Rect(r) if r.rect.height() >= 150.0 && r.rect.height() <= 165.0 => {
                    Some(r.rect.width())
                }
                _ => None,
            })
            .collect();
        assert!(
            card_widths.len() >= 2
                && card_widths.iter().all(|w| (*w - 256.0).abs() < 0.5),
            "Stacked media cards must share exact 256.0px width: {card_widths:?}"
        );
    }

    #[test]
    fn fit_media_card_size_respects_orientation() {
        let port34 = fit_media_card_size(3024.0, 4032.0, 256.0);
        assert!(port34.y > port34.x, "3:4 portrait must stay taller than wide: {port34:?}");
        assert!((port34.y - 280.0).abs() < 0.5 && (150.0..=224.0).contains(&port34.x));

        let port916 = fit_media_card_size(900.0, 1600.0, 256.0);
        assert!(port916.y > port916.x, "9:16 portrait must stay taller than wide: {port916:?}");
        assert!((port916.y - 280.0).abs() < 0.5 && (150.0..=224.0).contains(&port916.x));

        let sq = fit_media_card_size(1000.0, 1000.0, 256.0);
        assert!((sq.x - 220.0).abs() < 0.5 && (sq.y - 220.0).abs() < 0.5);

        let land = fit_media_card_size(1600.0, 900.0, 264.0);
        assert!(land.x > land.y, "16:9 landscape must stay wider than tall: {land:?}");
        assert!((land.x - 264.0).abs() < 0.5);
    }

    #[test]
    fn compute_cover_uv_preserves_aspect_without_distortion() {
        let uv_same = compute_cover_uv(Vec2::new(300.0, 400.0), Vec2::new(210.0, 280.0));
        assert_eq!(uv_same.min, pos2(0.0, 0.0));
        assert_eq!(uv_same.max, pos2(1.0, 1.0));

        let uv_crop_x = compute_cover_uv(Vec2::new(400.0, 200.0), Vec2::new(200.0, 200.0));
        assert!(uv_crop_x.min.x > 0.2 && uv_crop_x.max.x < 0.8);
        assert_eq!(uv_crop_x.min.y, 0.0);
        assert_eq!(uv_crop_x.max.y, 1.0);
    }

    #[test]
    fn outgoing_short_bubble_stays_compact() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let chat_jid = "6281122334455@s.whatsapp.net".to_string();
        cache.upsert_contact(&chat_jid, Some(&chat_jid), None, "farrel");
        cache.upsert_message(
            ChatMessage {
                id: "short_out".to_string(),
                chat_jid: chat_jid.clone(),
                sender_jid: String::new(),
                sender_name: "You".to_string(),
                text: "masih radivv".to_string(),
                timestamp: 1_796_000_010,
                from_me: true,
                media: None,
                status: MessageStatus::Read,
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
            None,
            false,
        );

        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = ChatViewState::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let raw_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(760.0, 400.0))),
            ..Default::default()
        };
        let mut last_out = None;
        for _ in 0..2 {
            let mut out = ctx.run_ui(raw_input.clone(), |ui| {
                let c = ui.ctx().clone();
                egui::CentralPanel::default().show(ui, |ui| {
                    render_chat_messages(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &mut avatars,
                        &chat_jid,
                        &mut state,
                        &cmd_tx,
                    );
                });
            });
            out.textures_delta.clear();
            last_out = Some(out);
        }
        let out = last_out.unwrap();
        let mut flat = Vec::new();
        for clipped in &out.shapes {
            push_shapes(&clipped.shape, &mut flat);
        }
        let bubble_w = flat
            .iter()
            .find_map(|s| match s {
                egui::epaint::Shape::Rect(r) if r.fill == pal.bubble_outgoing => {
                    Some(r.rect.width())
                }
                _ => None,
            })
            .expect("Outgoing blue bubble rect must render");
        assert!(
            bubble_w < 180.0,
            "Short outgoing bubble must wrap tightly around text (got {bubble_w}px)"
        );
    }

    #[test]
    fn standalone_media_card_has_rounded_border_and_tight_sender_gap() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let group_jid = "12036300998877@g.us".to_string();
        let sender_jid = "6281122334455@s.whatsapp.net".to_string();
        cache.upsert_contact(&sender_jid, Some(&sender_jid), None, "Peer A");
        cache.upsert_message(
            ChatMessage {
                id: "mphoto1".to_string(),
                chat_jid: group_jid.clone(),
                sender_jid: sender_jid.clone(),
                sender_name: "Peer A".to_string(),
                text: String::new(),
                timestamp: 1_796_000_020,
                from_me: false,
                media: Some(MediaAttachment {
                    kind: MediaKind::Image,
                    filename: "image.jpg".to_string(),
                    mime_type: "image/jpeg".to_string(),
                    caption: None,
                    local_path: None,
                    thumbnail_path: None,
                    width: Some(1080),
                    height: Some(1440),
                    direct_path: None,
                    media_key: None,
                    file_sha256: None,
                    file_enc_sha256: None,
                    file_length: 400 * 1024,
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
            },
            None,
            false,
        );

        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = ChatViewState::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let raw_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(760.0, 480.0))),
            ..Default::default()
        };
        let mut last_out = None;
        for _ in 0..2 {
            let mut out = ctx.run_ui(raw_input.clone(), |ui| {
                let c = ui.ctx().clone();
                egui::CentralPanel::default().show(ui, |ui| {
                    render_chat_messages(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &mut avatars,
                        &group_jid,
                        &mut state,
                        &cmd_tx,
                    );
                });
            });
            out.textures_delta.clear();
            last_out = Some(out);
        }
        let out = last_out.unwrap();
        let mut flat = Vec::new();
        for clipped in &out.shapes {
            push_shapes(&clipped.shape, &mut flat);
        }

        let card_rect = flat
            .iter()
            .find_map(|s| match s {
                egui::epaint::Shape::Rect(r)
                    if r.rect.height() >= 260.0 && r.corner_radius == CornerRadius::same(16) =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .expect("Portrait photo card with 16px corner radius must render");
        let has_hairline_border = flat.iter().any(|s| match s {
            egui::epaint::Shape::Rect(r) => {
                r.rect == card_rect
                    && r.corner_radius == CornerRadius::same(16)
                    && r.stroke.width >= 0.9
            }
            _ => false,
        });
        assert!(has_hairline_border, "Media card must paint a 16px rounded hairline border");

        let (sender_x, sender_bot) = flat
            .iter()
            .find_map(|s| match s {
                egui::epaint::Shape::Text(t) if t.galley.text() == "Peer A" => {
                    Some((t.pos.x, t.pos.y + t.galley.mesh_bounds.bottom()))
                }
                _ => None,
            })
            .expect("Sender label above photo card must render");
        assert!(
            card_rect.top() - sender_bot <= 6.0,
            "Sender gap too large: sender_bot={sender_bot}, card_top={}",
            card_rect.top()
        );
        assert!(
            (sender_x - card_rect.left()).abs() <= 6.0,
            "Sender label x ({sender_x}) should align cleanly with card left ({})",
            card_rect.left()
        );
    }

    #[test]
    fn composer_stays_36px_and_aligned_after_toggling_plus_menu() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let cache = UiCache::default();
        let mut state = ChatViewState::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let tmp = std::env::temp_dir();
        let raw_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(760.0, 480.0))),
            ..Default::default()
        };

        for (step_idx, (attach, reply)) in [
            (false, false),
            (true, false),
            (false, false),
            (false, true),
            (false, false),
            (true, false),
        ]
        .into_iter()
        .enumerate()
        {
            state.show_attach_menu = attach;
            state.replying_to = if reply {
                Some(ReplyContext {
                    msg_id: "r1".to_string(),
                    sender_jid: "123@s.whatsapp.net".to_string(),
                    text: "halo".to_string(),
                    from_me: false,
                    remote_chat_jid: None,
                    remote_chat_name: None,
                })
            } else {
                None
            };
            let mut out = ctx.run_ui(raw_input.clone(), |ui| {
                let c = ui.ctx().clone();
                egui::Panel::bottom("test_comp_toggle")
                    .resizable(false)
                    .frame(
                        egui::Frame::new()
                            .fill(pal.bg_composer)
                            .inner_margin(egui::Margin::symmetric(14, 10)),
                    )
                    .show(ui, |ui| {
                        render_chat_composer(
                            ui,
                            &c,
                            &pal,
                            &cache,
                            &tmp,
                            "123@s.whatsapp.net",
                            &mut state,
                            &cmd_tx,
                        );
                    });
            });
            out.textures_delta.clear();

            let mut flat = Vec::new();
            for clipped in &out.shapes {
                push_shapes(&clipped.shape, &mut flat);
            }
            let plus_cy = flat
                .iter()
                .find_map(|s| match s {
                    egui::epaint::Shape::Circle(c) if (c.radius - 18.0).abs() < 0.5 => {
                        Some(c.center.y)
                    }
                    _ => None,
                })
                .expect("Plus circle must render");
            let cap = flat
                .iter()
                .find_map(|s| match s {
                    egui::epaint::Shape::Rect(r)
                        if r.fill == pal.bg_composer
                            && r.corner_radius == CornerRadius::same(18) =>
                    {
                        Some(r.rect)
                    }
                    _ => None,
                })
                .expect("Composer capsule must render");
            assert!(
                cap.height() <= 38.0,
                "Step {step_idx} (attach={attach}, reply={reply}): composer stretched to {}px",
                cap.height()
            );
            assert!(
                (plus_cy - cap.center().y).abs() <= 0.5,
                "Step {step_idx}: '+' center_y ({plus_cy}) != capsule center_y ({})",
                cap.center().y
            );
        }
    }

    #[test]
    fn search_matching_message_ids_matches_content_only_and_ignores_sender_or_synthetic_photo_filename() {
        let mut cache = UiCache::default();
        let chat = "628111@s.whatsapp.net";
        let mentioned_jid = "628999000111@s.whatsapp.net";
        cache.upsert_contact(chat, Some(chat), None, "Budi ibook");
        cache.upsert_contact(mentioned_jid, Some(mentioned_jid), None, "Nadia");
        cache.upsert_message(
            ChatMessage {
                id: "m1".to_string(),
                chat_jid: chat.to_string(),
                sender_jid: chat.to_string(),
                sender_name: "Budi ibook".to_string(),
                text: "Rapat Jam 19:00 dengan @628999000111".to_string(),
                timestamp: 100,
                from_me: false,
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
            None,
            false,
        );
        cache.upsert_message(
            ChatMessage {
                id: "m2".to_string(),
                chat_jid: chat.to_string(),
                sender_jid: chat.to_string(),
                sender_name: "Budi ibook".to_string(),
                text: String::new(),
                timestamp: 200,
                from_me: false,
                media: Some(MediaAttachment {
                    kind: MediaKind::Document,
                    filename: "Proposal_Rapat.pdf".to_string(),
                    mime_type: "application/pdf".to_string(),
                    caption: Some("Final draft".to_string()),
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
            },
            None,
            false,
        );
        cache.upsert_message(
            ChatMessage {
                id: "m3".to_string(),
                chat_jid: chat.to_string(),
                sender_jid: chat.to_string(),
                sender_name: "Budi ibook".to_string(),
                text: String::new(),
                timestamp: 300,
                from_me: false,
                media: Some(MediaAttachment {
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
                    file_length: 2048,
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
            },
            None,
            false,
        );
        cache.upsert_message(
            ChatMessage {
                id: "m4".to_string(),
                chat_jid: chat.to_string(),
                sender_jid: chat.to_string(),
                sender_name: "Budi ibook".to_string(),
                text: String::new(),
                timestamp: 400,
                from_me: false,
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
                poll: Some(crate::model::PollData {
                    question: "Pilih tempat makan?".to_string(),
                    options: vec!["Bakmi".to_string(), "Soto".to_string()],
                    selectable_count: 1,
                    message_secret: None,
                    creator_jid: String::new(),
                    votes: HashMap::new(),
                }),
                contacts: Vec::new(),
            },
            None,
            false,
        );
        assert_eq!(search_matching_message_ids(&cache, chat, "rapat"), vec!["m1", "m2"]);
        assert_eq!(search_matching_message_ids(&cache, chat, "draft"), vec!["m2"]);
        assert_eq!(search_matching_message_ids(&cache, chat, "nadia"), vec!["m1"]);
        assert_eq!(search_matching_message_ids(&cache, chat, "soto"), vec!["m4"]);
        assert!(
            search_matching_message_ids(&cache, chat, "ibook").is_empty(),
            "Searching a contact/sender name must not match unrelated DM messages"
        );
        assert!(
            search_matching_message_ids(&cache, chat, "image.jpg").is_empty(),
            "Searching synthetic photo filename image.jpg must not match uncaptioned photos"
        );
        assert!(search_matching_message_ids(&cache, chat, "tidakada").is_empty());
    }

    #[test]
    fn search_jump_to_older_message_expands_visible_limit_and_settles_target() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let chat_jid = "628777888999@s.whatsapp.net".to_string();
        cache.upsert_chat(crate::model::ChatSummary {
            jid: chat_jid.clone(),
            name: "Arsip Panjang".to_string(),
            last_timestamp: 2000,
            ..Default::default()
        });
        for i in 0..100 {
            let text = if i == 5 {
                "pesan matchlama ke-5".to_string()
            } else {
                format!("obrolan biasa baris nomor {i}")
            };
            cache.upsert_message(
                ChatMessage {
                    id: format!("m_{i}"),
                    chat_jid: chat_jid.clone(),
                    sender_jid: chat_jid.clone(),
                    sender_name: "Arsip".to_string(),
                    text,
                    timestamp: 1000 + i as i64 * 10,
                    from_me: i % 2 == 0,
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
                None,
                false,
            );
        }

        let mut state = ChatViewState {
            show_search: true,
            search_query: "matchlama".to_string(),
            jump_to_msg_id: Some("m_5".to_string()),
            last_chat_jid: Some(chat_jid.clone()),
            visible_msg_limit: 60,
            ..Default::default()
        };
        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(720.0, 520.0));
        let mut target_text_painted = false;

        for frame in 0..6 {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(1.0 + frame as f64 * 0.016),
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    egui::CentralPanel::default().show(ui, |ui| {
                        let _ = render_chat_messages(
                            ui,
                            &c,
                            &pal,
                            &cache,
                            &mut avatars,
                            &chat_jid,
                            &mut state,
                            &cmd_tx,
                        );
                    });
                },
            );
            out.textures_delta.clear();
            fn has_text(s: &egui::epaint::Shape, needle: &str) -> bool {
                match s {
                    egui::epaint::Shape::Vec(v) => v.iter().any(|x| has_text(x, needle)),
                    egui::epaint::Shape::Text(t) => t.galley.text().contains(needle),
                    _ => false,
                }
            }
            if out
                .shapes
                .iter()
                .any(|c| has_text(&c.shape, "matchlama"))
            {
                target_text_painted = true;
            }
        }

        assert!(
            state.visible_msg_limit >= 100,
            "Jumping to older search hit must expand visible_msg_limit, got {}",
            state.visible_msg_limit
        );
        assert!(
            state.jump_to_msg_id.is_none(),
            "jump_to_msg_id should settle and clear cleanly within a few frames"
        );
        assert!(
            target_text_painted,
            "Older matched message text must be scrolled into view and painted"
        );
    }

    #[test]
    fn inchat_search_bar_renders_strictly_below_contact_pill() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let jid = "628123456789@s.whatsapp.net";
        cache.upsert_contact(jid, Some(jid), None, "Tester Name");

        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = ChatViewState {
            show_search: true,
            search_query: "hi".to_string(),
            ..Default::default()
        };
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let raw_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(800.0, 220.0))),
            ..Default::default()
        };
        let mut last_out = None;
        for _ in 0..2 {
            let mut out = ctx.run_ui(raw_input.clone(), |ui| {
                let c = ui.ctx().clone();
                egui::Panel::top("test_hdr_search").show(ui, |ui| {
                    render_chat_header(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &mut avatars,
                        jid,
                        None,
                        None,
                        &mut state,
                        &cmd_tx,
                    );
                });
            });
            out.textures_delta.clear();
            last_out = Some(out);
        }
        let out = last_out.unwrap();

        let mut flat = Vec::new();
        for clipped in &out.shapes {
            push_shapes(&clipped.shape, &mut flat);
        }
        let title_bottom = flat
            .iter()
            .find_map(|s| match s {
                egui::epaint::Shape::Text(t) if t.galley.text() == "Tester Name" => {
                    Some(t.pos.y + t.galley.size().y)
                }
                _ => None,
            })
            .expect("Header chat title must render");
        let search_bar_rect = flat
            .iter()
            .find_map(|s| match s {
                egui::epaint::Shape::Rect(r)
                    if r.rect.width() > 300.0
                        && (24.0..=56.0).contains(&r.rect.height())
                        && r.fill == pal.bg_surface =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .expect("In-chat search bar must render");
        assert!(
            search_bar_rect.top() >= title_bottom + 4.0,
            "In-chat search bar top ({}) overlapped header title bottom ({})",
            search_bar_rect.top(),
            title_bottom
        );
        assert!(
            search_bar_rect.height() <= 38.0,
            "In-chat search bar height ({}) should stay compact (~34px)",
            search_bar_rect.height()
        );
        let search_text_cy = flat
            .iter()
            .find_map(|s| match s {
                egui::epaint::Shape::Text(t) if t.galley.text() == "hi" => {
                    Some(t.pos.y + t.galley.size().y * 0.5)
                }
                _ => None,
            })
            .expect("Search bar query text must render");
        assert!(
            (search_text_cy - search_bar_rect.center().y).abs() <= 2.0,
            "Search query vertical center ({search_text_cy}) must align with capsule center ({})",
            search_bar_rect.center().y
        );
    }

    #[test]
    fn inchat_search_bar_animates_smoothly_without_abrupt_jump() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let jid = "628111@s.whatsapp.net";
        cache.upsert_chat(crate::model::ChatSummary {
            jid: jid.to_string(),
            name: "ale".to_string(),
            last_timestamp: 100,
            ..Default::default()
        });
        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = ChatViewState::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(720.0, 520.0));
        let hdr_margin = egui::Margin::symmetric(14, 8);

        let mut step_hdr = |time: f64, show: bool| -> (f32, Option<f32>) {
            state.show_search = show;
            let mut hdr_h = 0.0;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(time),
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    let exact_h = estimate_chat_header_exact_height(
                        &c,
                        state.show_search,
                        ui.available_width(),
                        false,
                        hdr_margin,
                    );
                    let resp = egui::Panel::top("test_hdr_anim")
                        .resizable(false)
                        .exact_size(exact_h)
                        .frame(egui::Frame::new().fill(pal.bg_header).inner_margin(hdr_margin))
                        .show(ui, |ui| {
                            render_chat_header(
                                ui,
                                &c,
                                &pal,
                                &cache,
                                &mut avatars,
                                jid,
                                None,
                                None,
                                &mut state,
                                &cmd_tx,
                            );
                        });
                    hdr_h = resp.response.rect.height();
                },
            );
            out.textures_delta.clear();
            let mut flat = Vec::new();
            for clipped in &out.shapes {
                push_shapes(&clipped.shape, &mut flat);
            }
            let bar_top = flat.iter().find_map(|s| match s {
                egui::epaint::Shape::Rect(r)
                    if r.rect.width() > 300.0
                        && (24.0..=56.0).contains(&r.rect.height())
                        && r.fill.a() > 0 =>
                {
                    Some(r.rect.top())
                }
                _ => None,
            });
            (hdr_h, bar_top)
        };

        let (h_closed, bar_closed) = step_hdr(1.0, false);
        let (h_prime, _) = step_hdr(1.02, true);
        let (h_t1, bar_t1) = step_hdr(1.06, true);
        let (h_t2, bar_t2) = step_hdr(1.12, true);
        let (h_done, bar_done) = step_hdr(1.35, true);

        assert!(
            (h_closed - h_prime).abs() < 0.01
                && (h_closed - h_t1).abs() < 0.01
                && (h_closed - h_t2).abs() < 0.01
                && (h_closed - h_done).abs() < 0.01,
            "Header height must remain strictly constant when toggling search ({h_closed}, {h_prime}, {h_t1}, {h_t2}, {h_done})"
        );
        assert!(bar_closed.is_none());
        let y1 = bar_t1.expect("Floating search bar must render at 60ms");
        let y2 = bar_t2.expect("Floating search bar must render at 120ms");
        let y_done = bar_done.expect("Floating search bar must render when fully open");
        assert!(
            y1 < y_done && y2 >= y1 && y2 <= y_done,
            "Floating search bar must slide down smoothly and monotonically ({y1} -> {y2} -> {y_done})"
        );
    }

    #[test]
    fn clicking_photo_bubble_triggers_open_media_lightbox() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let chat_jid = "628123456789@s.whatsapp.net".to_string();
        cache.upsert_chat(crate::model::ChatSummary {
            jid: chat_jid.clone(),
            name: "Tester".to_string(),
            last_timestamp: 200,
            ..Default::default()
        });
        for (mid, from_me, ts) in [("img_in", false, 100), ("img_out", true, 200)] {
            cache.upsert_message(
                ChatMessage {
                    id: mid.to_string(),
                    chat_jid: chat_jid.clone(),
                    sender_jid: chat_jid.clone(),
                    sender_name: "Tester".to_string(),
                    text: String::new(),
                    timestamp: ts,
                    from_me,
                    media: Some(MediaAttachment {
                        kind: MediaKind::Image,
                        filename: format!("{mid}.jpg"),
                        mime_type: "image/jpeg".to_string(),
                        caption: None,
                        local_path: None,
                        thumbnail_path: None,
                        width: Some(800),
                        height: Some(600),
                        direct_path: Some("/v/dummy".to_string()),
                        media_key: None,
                        file_sha256: None,
                        file_enc_sha256: None,
                        file_length: 120 * 1024,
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
                },
                None,
                false,
            );
        }

        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = ChatViewState::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(760.0, 620.0));
        let mut last_out = None;
        for _ in 0..2 {
            let raw_input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw_input, |ui| {
                let c = ui.ctx().clone();
                egui::CentralPanel::default().show(ui, |ui| {
                    render_chat_messages(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &mut avatars,
                        &chat_jid,
                        &mut state,
                        &cmd_tx,
                    );
                });
            });
            out.textures_delta.clear();
            last_out = Some(out);
        }

        let out = last_out.unwrap();
        let mut flat = Vec::new();
        for clipped in &out.shapes {
            push_shapes(&clipped.shape, &mut flat);
        }
        let mut photo_rects: Vec<Rect> = flat
            .iter()
            .filter_map(|s| match s {
                egui::epaint::Shape::Rect(r)
                    if r.fill == pal.bg_elevated
                        && r.rect.width() >= 200.0
                        && r.rect.height() >= 150.0 =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .collect();
        photo_rects.sort_by(|a, b| a.top().total_cmp(&b.top()));
        assert_eq!(photo_rects.len(), 2, "Expected incoming + outgoing photo rects");

        let mut clicked_ids = Vec::new();
        for rect in photo_rects {
            let center = rect.center();
            for pressed in [None, Some(true), Some(false)] {
                let mut events = vec![egui::Event::PointerMoved(center)];
                if let Some(is_down) = pressed {
                    events.push(egui::Event::PointerButton {
                        pos: center,
                        button: egui::PointerButton::Primary,
                        pressed: is_down,
                        modifiers: egui::Modifiers::NONE,
                    });
                }
                let raw_input = egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                };
                let mut frame_action = ChatAction::None;
                let mut out = ctx.run_ui(raw_input, |ui| {
                    let c = ui.ctx().clone();
                    egui::CentralPanel::default().show(ui, |ui| {
                        frame_action = render_chat_messages(
                            ui,
                            &c,
                            &pal,
                            &cache,
                            &mut avatars,
                            &chat_jid,
                            &mut state,
                            &cmd_tx,
                        );
                    });
                });
                out.textures_delta.clear();
                if let ChatAction::OpenMediaLightbox {
                    chat_jid: got_chat,
                    msg_id,
                    auto_open_video,
                } = frame_action
                {
                    assert_eq!(got_chat, chat_jid);
                    assert!(!auto_open_video);
                    clicked_ids.push(msg_id);
                }
            }
        }

        assert_eq!(
            clicked_ids,
            vec!["img_in".to_string(), "img_out".to_string()],
            "Both incoming and outgoing photo bubbles must open the lightbox on click"
        );
    }

    #[test]
    fn composer_enter_sends_without_height_jitter() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let cache = UiCache::default();
        let mut state = ChatViewState {
            draft: "halo".to_string(),
            composer_focus_requested: true,
            ..Default::default()
        };
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(760.0, 400.0));
        let media_dir = std::env::temp_dir();

        let extract_capsule_h = |out: &egui::FullOutput| -> f32 {
            let mut flat = Vec::new();
            for clipped in &out.shapes {
                push_shapes(&clipped.shape, &mut flat);
            }
            flat.iter()
                .find_map(|s| match s {
                    egui::epaint::Shape::Rect(r)
                        if r.fill == pal.bg_composer
                            && r.corner_radius == CornerRadius::same(18)
                            && r.rect.width() > 300.0 =>
                    {
                        Some(r.rect.height())
                    }
                    _ => None,
                })
                .expect("Composer capsule rect must render")
        };

        // 1. Focus composer cleanly
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                egui::Panel::bottom("test_comp_jitter").show(ui, |ui| {
                    render_chat_composer(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &media_dir,
                        "628111@s.whatsapp.net",
                        &mut state,
                        &cmd_tx,
                    );
                });
            },
        );
        out.textures_delta.clear();
        let h_before = extract_capsule_h(&out);

        // 2. Press Enter while focused with "halo"
        let mut enter_action = ChatAction::None;
        let mut out_enter = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![egui::Event::Key {
                    key: egui::Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                egui::Panel::bottom("test_comp_jitter").show(ui, |ui| {
                    enter_action = render_chat_composer(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &media_dir,
                        "628111@s.whatsapp.net",
                        &mut state,
                        &cmd_tx,
                    );
                });
            },
        );
        out_enter.textures_delta.clear();
        let h_during = extract_capsule_h(&out_enter);
        assert!(
            matches!(enter_action, ChatAction::SendText { ref text, .. } if text == "halo"),
            "Plain Enter while focused must send draft"
        );
        assert!(state.draft.is_empty());
        assert!(
            (h_during - h_before).abs() <= 0.5,
            "Capsule height must not jump on Enter ({h_before} -> {h_during})"
        );

        // 3. Pressing Enter again on an empty draft must not insert newline or grow capsule
        let mut out_empty_enter = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![egui::Event::Key {
                    key: egui::Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                egui::Panel::bottom("test_comp_jitter").show(ui, |ui| {
                    render_chat_composer(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &media_dir,
                        "628111@s.whatsapp.net",
                        &mut state,
                        &cmd_tx,
                    );
                });
            },
        );
        out_empty_enter.textures_delta.clear();
        let h_after = extract_capsule_h(&out_empty_enter);
        assert!(state.draft.is_empty());
        assert!(
            (h_after - h_before).abs() <= 0.5,
            "Empty Enter must keep exact 36px height ({h_before} -> {h_after})"
        );
    }

    #[test]
    fn composer_repeated_enter_and_shift_enter_never_overflow_or_flicker() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let cache = UiCache::default();
        let mut state = ChatViewState {
            composer_focus_requested: true,
            ..Default::default()
        };
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(760.0, 480.0));
        let media_dir = std::env::temp_dir();
        let comp_margin = egui::Margin::symmetric(14, 10);

        let extract_capsule_h = |out: &egui::FullOutput| -> f32 {
            let mut flat = Vec::new();
            for clipped in &out.shapes {
                push_shapes(&clipped.shape, &mut flat);
            }
            flat.iter()
                .find_map(|s| match s {
                    egui::epaint::Shape::Rect(r)
                        if r.fill == pal.bg_composer
                            && r.corner_radius == CornerRadius::same(18)
                            && r.rect.width() > 300.0 =>
                    {
                        Some(r.rect.height())
                    }
                    _ => None,
                })
                .expect("Composer capsule rect must render")
        };

        let run_step = |events: Vec<egui::Event>, state: &mut ChatViewState| -> (f32, ChatAction) {
            let mut act = ChatAction::None;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    let mut panel = egui::Panel::bottom("test_comp_overflow")
                        .resizable(false)
                        .frame(
                            egui::Frame::new()
                                .fill(pal.bg_composer)
                                .inner_margin(comp_margin),
                        );
                    if let Some(exact_h) = estimate_composer_panel_exact_height(
                        ui,
                        &pal,
                        state,
                        ui.available_width(),
                        comp_margin,
                    ) {
                        panel = panel.exact_size(exact_h);
                    }
                    panel.show(ui, |ui| {
                        act = render_chat_composer(
                            ui,
                            &c,
                            &pal,
                            &cache,
                            &media_dir,
                            "628111@s.whatsapp.net",
                            state,
                            &cmd_tx,
                        );
                    });
                },
            );
            out.textures_delta.clear();
            (extract_capsule_h(&out), act)
        };

        // 1. Focus composer cleanly
        let (h_single, _) = run_step(vec![], &mut state);

        // 2. Repeated plain Enter on empty draft (including key-repeat in same frame)
        let (h_empty_repeat, _) = run_step(
            vec![
                egui::Event::Key {
                    key: egui::Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::Key {
                    key: egui::Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::Key {
                    key: egui::Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            &mut state,
        );
        assert!(state.draft.is_empty());
        assert!(
            (h_empty_repeat - h_single).abs() <= 0.5,
            "Repeated plain Enter must keep single-line height ({h_single} -> {h_empty_repeat})"
        );

        // 3. 12 consecutive Shift+Enter presses must stay clamped <= 112px with zero oscillation once clamped
        let mut heights = Vec::new();
        for _ in 0..12 {
            let (h, _) = run_step(
                vec![egui::Event::Key {
                    key: egui::Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::SHIFT,
                }],
                &mut state,
            );
            assert!(
                h <= 112.5,
                "Multiline capsule must stay bounded within 112px, got {h}"
            );
            heights.push(h);
        }
        assert!(
            (heights[11] - heights[10]).abs() <= 0.5,
            "Clamped Shift+Enter height must stabilize without flickering ({:?})",
            &heights[8..]
        );

        // 4. Typing text then pressing Enter submits and snaps back to single-line height on the submit frame
        let _ = run_step(vec![egui::Event::Text("ok".to_string())], &mut state);
        let (h_sent, act) = run_step(
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            &mut state,
        );
        assert!(matches!(act, ChatAction::SendText { .. }));
        assert!(state.draft.is_empty());
        assert!(
            (h_sent - h_single).abs() <= 0.5,
            "Submit frame must snap cleanly back to single-line height ({h_single} -> {h_sent})"
        );
    }

    #[test]
    fn composer_focus_requested_focuses_input_for_immediate_typing() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let cache = UiCache::default();
        let mut state = ChatViewState {
            composer_focus_requested: true,
            ..Default::default()
        };
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(760.0, 400.0));
        let media_dir = std::env::temp_dir();

        // Frame 1: consumes composer_focus_requested after opening a chat
        let mut out1 = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                egui::Panel::bottom("test_comp_autofocus").show(ui, |ui| {
                    render_chat_composer(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &media_dir,
                        "628111@s.whatsapp.net",
                        &mut state,
                        &cmd_tx,
                    );
                });
            },
        );
        out1.textures_delta.clear();
        assert!(!state.composer_focus_requested);

        // Frame 2: typing text without clicking the input must land straight into draft
        let mut out2 = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![egui::Event::Text("tes".to_string())],
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                egui::Panel::bottom("test_comp_autofocus").show(ui, |ui| {
                    render_chat_composer(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &media_dir,
                        "628111@s.whatsapp.net",
                        &mut state,
                        &cmd_tx,
                    );
                });
            },
        );
        out2.textures_delta.clear();
        assert_eq!(state.draft, "tes");
    }

    #[test]
    fn resolve_quoted_target_id_supports_exact_id_and_legacy_fallbacks() {
        let vid_msg = ChatMessage {
            id: "vid_orig".to_string(),
            chat_jid: "12036399@g.us".to_string(),
            sender_jid: "628111@s.whatsapp.net".to_string(),
            sender_name: "tagii".to_string(),
            text: String::new(),
            timestamp: 100,
            from_me: false,
            media: Some(MediaAttachment {
                kind: MediaKind::Video,
                filename: "clip.mp4".to_string(),
                mime_type: "video/mp4".to_string(),
                caption: None,
                local_path: None,
                thumbnail_path: None,
                width: Some(320),
                height: Some(240),
                direct_path: Some("/v/clip".to_string()),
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
        let photo_deleted = ChatMessage {
            id: "img_del".to_string(),
            chat_jid: "12036399@g.us".to_string(),
            sender_jid: "628111@s.whatsapp.net".to_string(),
            sender_name: "tagii".to_string(),
            text: String::new(),
            timestamp: 110,
            from_me: false,
            media: Some(MediaAttachment {
                kind: MediaKind::Image,
                filename: "old.jpg".to_string(),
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
                file_length: 100,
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
            deleted: true,
            starred: false,
            forwarding_score: 0,
            poll: None,
            contacts: Vec::new(),
        };
        let long_text_msg = ChatMessage {
            id: "txt_orig".to_string(),
            chat_jid: "12036399@g.us".to_string(),
            sender_jid: "628222@s.whatsapp.net".to_string(),
            sender_name: "rafa".to_string(),
            text: "Assalamualaikum besok rapat jam 9 pagi ya teman-teman semuanya di sekre"
                .to_string(),
            timestamp: 120,
            from_me: false,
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
        };
        let reply_legacy_vid = ChatMessage {
            id: "rep_vid".to_string(),
            chat_jid: "12036399@g.us".to_string(),
            sender_jid: "628333@s.whatsapp.net".to_string(),
            sender_name: "ali".to_string(),
            text: "Dede cepet amat gedenya yaa".to_string(),
            timestamp: 130,
            from_me: false,
            media: None,
            status: MessageStatus::Delivered,
            quoted_preview: Some("[Video]".to_string()),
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
        let reply_clipped_txt = ChatMessage {
            id: "rep_txt".to_string(),
            chat_jid: "12036399@g.us".to_string(),
            sender_jid: "628333@s.whatsapp.net".to_string(),
            sender_name: "ali".to_string(),
            text: "Siap hadir".to_string(),
            timestamp: 140,
            from_me: false,
            media: None,
            status: MessageStatus::Delivered,
            quoted_preview: Some("Assalamualaikum besok rapat jam 9 pagi...".to_string()),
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
        let reply_exact_id = ChatMessage {
            id: "rep_exact".to_string(),
            chat_jid: "12036399@g.us".to_string(),
            sender_jid: "628333@s.whatsapp.net".to_string(),
            sender_name: "ali".to_string(),
            text: "Cek exact".to_string(),
            timestamp: 150,
            from_me: true,
            media: None,
            status: MessageStatus::Read,
            quoted_preview: Some("teks berbeda".to_string()),
            quoted_msg_id: Some("txt_orig".to_string()),
            reactions: Vec::new(),
            receipts: Vec::new(),
            edited: false,
            deleted: false,
            starred: false,
            forwarding_score: 0,
            poll: None,
            contacts: Vec::new(),
        };
        let reply_deleted_photo = ChatMessage {
            id: "rep_photo_missing".to_string(),
            chat_jid: "12036399@g.us".to_string(),
            sender_jid: "628333@s.whatsapp.net".to_string(),
            sender_name: "ali".to_string(),
            text: "Foto yang hilang".to_string(),
            timestamp: 160,
            from_me: false,
            media: None,
            status: MessageStatus::Delivered,
            quoted_preview: Some("[Photo]".to_string()),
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

        let messages = vec![
            vid_msg,
            photo_deleted,
            long_text_msg,
            reply_legacy_vid.clone(),
            reply_clipped_txt.clone(),
            reply_exact_id.clone(),
            reply_deleted_photo.clone(),
        ];
        assert_eq!(
            resolve_quoted_target_id(&messages, &reply_legacy_vid).as_deref(),
            Some("vid_orig")
        );
        assert_eq!(
            resolve_quoted_target_id(&messages, &reply_clipped_txt).as_deref(),
            Some("txt_orig")
        );
        assert_eq!(
            resolve_quoted_target_id(&messages, &reply_exact_id).as_deref(),
            Some("txt_orig")
        );
        assert!(resolve_quoted_target_id(&messages, &reply_deleted_photo).is_none());
    }

    #[test]
    fn clicking_quoted_reply_chip_jumps_to_replied_message() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let chat_jid = "120363888@g.us".to_string();
        cache.upsert_chat(crate::model::ChatSummary {
            jid: chat_jid.clone(),
            name: "Grup Uji".to_string(),
            is_group: true,
            last_timestamp: 200,
            ..Default::default()
        });
        cache.upsert_message(
            ChatMessage {
                id: "vid_1".to_string(),
                chat_jid: chat_jid.clone(),
                sender_jid: "628111@s.whatsapp.net".to_string(),
                sender_name: "tagii".to_string(),
                text: String::new(),
                timestamp: 100,
                from_me: false,
                media: Some(MediaAttachment {
                    kind: MediaKind::Video,
                    filename: "clip.mp4".to_string(),
                    mime_type: "video/mp4".to_string(),
                    caption: None,
                    local_path: None,
                    thumbnail_path: None,
                    width: Some(640),
                    height: Some(360),
                    direct_path: Some("/v/vid1".to_string()),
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
            },
            None,
            false,
        );
        cache.upsert_message(
            ChatMessage {
                id: "rep_1".to_string(),
                chat_jid: chat_jid.clone(),
                sender_jid: "628222@s.whatsapp.net".to_string(),
                sender_name: "tagii".to_string(),
                text: "Dede cepet amat gedenya yaa".to_string(),
                timestamp: 200,
                from_me: false,
                media: None,
                status: MessageStatus::Delivered,
                quoted_preview: Some("[Video]".to_string()),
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
            None,
            false,
        );

        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = ChatViewState::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(760.0, 620.0));
        let mut last_out = None;
        for _ in 0..2 {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    egui::CentralPanel::default().show(ui, |ui| {
                        render_chat_messages(
                            ui,
                            &c,
                            &pal,
                            &cache,
                            &mut avatars,
                            &chat_jid,
                            &mut state,
                            &cmd_tx,
                        );
                    });
                },
            );
            out.textures_delta.clear();
            last_out = Some(out);
        }

        let out = last_out.unwrap();
        let mut flat = Vec::new();
        for clipped in &out.shapes {
            push_shapes(&clipped.shape, &mut flat);
        }
        let quote_rect = flat
            .iter()
            .find_map(|s| match s {
                egui::epaint::Shape::Text(t) if t.galley.text() == "[Video]" => {
                    Some(Rect::from_min_size(t.pos, t.galley.size()))
                }
                _ => None,
            })
            .expect("Expected '[Video]' quote chip label to render");
        let click_pos = quote_rect.center();

        for pressed in [None, Some(true), Some(false)] {
            let mut events = vec![egui::Event::PointerMoved(click_pos)];
            if let Some(is_down) = pressed {
                events.push(egui::Event::PointerButton {
                    pos: click_pos,
                    button: egui::PointerButton::Primary,
                    pressed: is_down,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    egui::CentralPanel::default().show(ui, |ui| {
                        render_chat_messages(
                            ui,
                            &c,
                            &pal,
                            &cache,
                            &mut avatars,
                            &chat_jid,
                            &mut state,
                            &cmd_tx,
                        );
                    });
                },
            );
            out.textures_delta.clear();
        }

        assert_eq!(state.jump_to_msg_id.as_deref(), Some("vid_1"));
        assert_eq!(
            state
                .jump_highlight
                .as_ref()
                .map(|(id, _)| id.as_str()),
            Some("vid_1")
        );
    }

    #[test]
    fn captioned_portrait_photo_bubble_matches_photo_width_for_incoming_and_outgoing() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let chat_jid = "120363777@g.us".to_string();
        cache.upsert_chat(crate::model::ChatSummary {
            jid: chat_jid.clone(),
            name: "Grup Foto".to_string(),
            is_group: true,
            last_timestamp: 200,
            ..Default::default()
        });
        let caption = "Ini caption panjang banget yang harus terbungkus rapi tepat di bawah foto tanpa ruang kosong aneh di kanan";
        for (mid, from_me, ts) in [("img_cap_in", false, 100), ("img_cap_out", true, 200)] {
            cache.upsert_message(
                ChatMessage {
                    id: mid.to_string(),
                    chat_jid: chat_jid.clone(),
                    sender_jid: "628111@s.whatsapp.net".to_string(),
                    sender_name: "dimas".to_string(),
                    text: caption.to_string(),
                    timestamp: ts,
                    from_me,
                    media: Some(MediaAttachment {
                        kind: MediaKind::Image,
                        filename: format!("{mid}.jpg"),
                        mime_type: "image/jpeg".to_string(),
                        caption: Some(caption.to_string()),
                        local_path: None,
                        thumbnail_path: None,
                        width: Some(3024),
                        height: Some(4032),
                        direct_path: Some("/v/cap".to_string()),
                        media_key: None,
                        file_sha256: None,
                        file_enc_sha256: None,
                        file_length: 120 * 1024,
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
                },
                None,
                false,
            );
        }

        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = ChatViewState::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(760.0, 900.0));
        let mut last_out = None;
        for _ in 0..2 {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    egui::CentralPanel::default().show(ui, |ui| {
                        render_chat_messages(
                            ui,
                            &c,
                            &pal,
                            &cache,
                            &mut avatars,
                            &chat_jid,
                            &mut state,
                            &cmd_tx,
                        );
                    });
                },
            );
            out.textures_delta.clear();
            last_out = Some(out);
        }

        let out = last_out.unwrap();
        let mut flat = Vec::new();
        for clipped in &out.shapes {
            push_shapes(&clipped.shape, &mut flat);
        }
        let bubble_widths: Vec<f32> = flat
            .iter()
            .filter_map(|s| match s {
                egui::epaint::Shape::Rect(r)
                    if (r.fill == pal.bubble_incoming || r.fill == pal.bubble_outgoing)
                        && r.rect.height() >= 300.0 =>
                {
                    Some(r.rect.width())
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            bubble_widths.len(),
            2,
            "Expected both incoming & outgoing captioned portrait bubbles, got {bubble_widths:?}"
        );
        for w in &bubble_widths {
            assert!(
                *w <= 224.0,
                "Captioned portrait bubble width {w} expanded awkwardly past 224px (210px photo + 12px margin)"
            );
        }

        let caption_rows: Vec<usize> = flat
            .iter()
            .filter_map(|s| match s {
                egui::epaint::Shape::Text(t) if t.galley.text().starts_with("Ini caption panjang") => {
                    Some(t.galley.rows.len())
                }
                _ => None,
            })
            .collect();
        assert_eq!(caption_rows.len(), 2, "Expected both captions rendered");
        assert!(
            caption_rows.iter().all(|&rows| rows >= 2),
            "Expected long caption under portrait photo to wrap >= 2 rows: {caption_rows:?}"
        );
    }

    #[test]
    fn resolve_mentions_formats_self_mention_cleanly() {
        let mut cache = UiCache::default();
        cache.own_jid = "6281110000001@s.whatsapp.net".to_string();
        assert_eq!(
            cache.resolve_mentions("@6281110000001 halo"),
            "@You halo"
        );
        cache
            .push_names
            .insert("6281110000001@s.whatsapp.net".to_string(), "Owner".to_string());
        assert_eq!(
            cache.resolve_mentions("@6281110000001 halo"),
            "@Owner halo"
        );
    }

    #[test]
    fn clicking_sticker_bubble_opens_sticker_action_modal_instead_of_os_viewer() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let chat_jid = "120363666@g.us".to_string();
        cache.upsert_chat(crate::model::ChatSummary {
            jid: chat_jid.clone(),
            name: "Grup Stiker".to_string(),
            is_group: true,
            last_timestamp: 200,
            ..Default::default()
        });
        let stk_path = PathBuf::from("data/stickers/test_click_stk.webp");
        cache.upsert_message(
            ChatMessage {
                id: "stk_in_1".to_string(),
                chat_jid: chat_jid.clone(),
                sender_jid: "628111@s.whatsapp.net".to_string(),
                sender_name: "lea".to_string(),
                text: String::new(),
                timestamp: 150,
                from_me: false,
                media: Some(MediaAttachment {
                    kind: MediaKind::Sticker,
                    filename: "sticker.webp".to_string(),
                    mime_type: "image/webp".to_string(),
                    caption: None,
                    local_path: Some(stk_path.clone()),
                    thumbnail_path: None,
                    width: Some(512),
                    height: Some(512),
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
            },
            None,
            false,
        );

        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = ChatViewState::default();
        let tex = ctx.load_texture(
            "test_stk_tex",
            egui::ColorImage::filled([64, 64], Color32::from_rgb(0x10, 0x80, 0xFF)),
            TextureOptions::LINEAR,
        );
        state.image_textures.insert(stk_path, tex);
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(760.0, 500.0));
        let mut last_out = None;
        for _ in 0..2 {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    egui::CentralPanel::default().show(ui, |ui| {
                        render_chat_messages(
                            ui,
                            &c,
                            &pal,
                            &cache,
                            &mut avatars,
                            &chat_jid,
                            &mut state,
                            &cmd_tx,
                        );
                    });
                },
            );
            out.textures_delta.clear();
            last_out = Some(out);
        }

        let out = last_out.unwrap();
        let mut flat = Vec::new();
        for clipped in &out.shapes {
            push_shapes(&clipped.shape, &mut flat);
        }
        let stk_rect = flat
            .iter()
            .find_map(|s| match s {
                egui::epaint::Shape::Rect(r)
                    if r.fill_texture_id() != egui::TextureId::default()
                        && r.rect.width() >= 50.0
                        && r.rect.width() <= 160.0
                        && r.rect.height() >= 50.0 =>
                {
                    Some(r.rect)
                }
                egui::epaint::Shape::Mesh(m) => {
                    let b = m.calc_bounds();
                    if b.width() >= 50.0 && b.width() <= 160.0 && b.height() >= 50.0 {
                        Some(b)
                    } else {
                        None
                    }
                }
                _ => None,
            })
            .expect("Expected rendered sticker image in chat");
        let click_pos = stk_rect.center();

        for pressed in [None, Some(true), Some(false)] {
            let mut events = vec![egui::Event::PointerMoved(click_pos)];
            if let Some(is_down) = pressed {
                events.push(egui::Event::PointerButton {
                    pos: click_pos,
                    button: egui::PointerButton::Primary,
                    pressed: is_down,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    egui::CentralPanel::default().show(ui, |ui| {
                        render_chat_messages(
                            ui,
                            &c,
                            &pal,
                            &cache,
                            &mut avatars,
                            &chat_jid,
                            &mut state,
                            &cmd_tx,
                        );
                    });
                },
            );
            out.textures_delta.clear();
        }

        assert_eq!(
            state.sticker_action_modal.as_ref().map(|m| m.id.as_str()),
            Some("stk_in_1")
        );
    }

    #[test]
    fn sticker_picker_rate_limits_downloads_and_avoids_overlapping_spinners() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        for i in 0..7usize {
            cache.upsert_sticker(SavedSticker {
                filehash: format!("stk_dl_{i}"),
                direct_path: Some(format!("/v/stk_{i}")),
                media_key: Some(vec![7u8; 32]),
                file_sha256: Some(vec![(i + 1) as u8; 32]),
                file_enc_sha256: Some(vec![8u8; 32]),
                file_length: 900,
                mimetype: "image/webp".to_string(),
                local_path: None,
                is_favorite: i == 0,
                origin: None,
                downloading: false,
            });
        }

        let mut state = ChatViewState {
            picker_tab: PickerTab::Stickers,
            sticker_tab_favorites: false,
            ..Default::default()
        };
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(600.0, 400.0));
        let mut texts = Vec::new();
        let mut per_frame_dls = Vec::new();
        let mut tile_rects: Vec<Rect> = Vec::new();
        for _ in 0..3 {
            tile_rects.clear();
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    let mut action = ChatAction::None;
                    egui::CentralPanel::default().show(ui, |ui| {
                        render_sticker_picker(
                            ui,
                            &c,
                            &pal,
                            &cache,
                            "628111@s.whatsapp.net",
                            &mut state,
                            &cmd_tx,
                            &mut action,
                        );
                    });
                },
            );
            out.textures_delta.clear();
            let mut flat = Vec::new();
            for clipped in &out.shapes {
                push_shapes(&clipped.shape, &mut flat);
            }
            texts = flat
                .iter()
                .filter_map(|s| match s {
                    egui::epaint::Shape::Text(t) => Some(t.galley.text().to_string()),
                    _ => None,
                })
                .collect();
            for s in &flat {
                if let egui::epaint::Shape::Rect(r) = s
                    && (r.rect.width() - 64.0).abs() < 0.5
                    && (r.rect.height() - 64.0).abs() < 0.5
                {
                    tile_rects.push(r.rect);
                }
            }
            let mut frame_dl = 0usize;
            while let Ok(cmd) = cmd_rx.try_recv() {
                if matches!(cmd, UiCommand::DownloadSticker { .. }) {
                    frame_dl += 1;
                }
            }
            per_frame_dls.push(frame_dl);
        }

        assert!(
            per_frame_dls.iter().all(|&n| n <= 4),
            "Expected <= 4 downloads per frame, got {per_frame_dls:?}"
        );
        assert_eq!(per_frame_dls, vec![4, 3, 0], "Expected [4, 3, 0] with zero repeat spam");
        assert!(texts.iter().any(|t| t == "Favorites (1)"), "Missing Favorites (1): {texts:?}");
        assert!(texts.iter().any(|t| t == "All / Recent (7)"), "Missing All / Recent (7): {texts:?}");

        // Verify all 7 spinner tiles in the grid do NOT overlap each other
        assert_eq!(tile_rects.len(), 7, "Expected 7 64x64 tile rects, got {}", tile_rects.len());
        for i in 0..tile_rects.len() {
            for j in (i + 1)..tile_rects.len() {
                assert!(
                    !tile_rects[i].intersects(tile_rects[j]),
                    "Sticker tiles {i} ({:?}) and {j} ({:?}) overlap!",
                    tile_rects[i],
                    tile_rects[j]
                );
            }
        }

        // Simulate failed download: must remove from in_flight & exclude from active count
        state.sticker_dl_in_flight.remove("stk_dl_0");
        state.sticker_dl_failed.insert("stk_dl_0".to_string());
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                let mut action = ChatAction::None;
                egui::CentralPanel::default().show(ui, |ui| {
                    render_sticker_picker(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        "628111@s.whatsapp.net",
                        &mut state,
                        &cmd_tx,
                        &mut action,
                    );
                });
            },
        );
        out.textures_delta.clear();
        let mut flat = Vec::new();
        for clipped in &out.shapes {
            push_shapes(&clipped.shape, &mut flat);
        }
        let after_texts: Vec<String> = flat
            .iter()
            .filter_map(|s| match s {
                egui::epaint::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect();
        assert!(
            after_texts.iter().any(|t| t == "All / Recent (6)"),
            "Failed sticker should be excluded from usable count: {after_texts:?}"
        );
    }

    #[test]
    fn emoji_picker_inserts_emoji_into_draft_and_switches_tabs_without_size_change() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let cache = UiCache::default();
        let mut state = ChatViewState {
            picker_tab: PickerTab::Emoji,
            emoji_category: 1,
            ..Default::default()
        };
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(600.0, 420.0));
        let mut smile_pos = None;
        let mut stickers_tab_pos = None;
        let mut emoji_box_size = Vec2::ZERO;
        let mut sticker_box_size = Vec2::ZERO;

        let out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                let mut action = ChatAction::None;
                egui::CentralPanel::default().show(ui, |ui| {
                    let resp = ui.allocate_ui(Vec2::new(340.0, 320.0), |ui| {
                        render_sticker_picker(
                            ui,
                            &c,
                            &pal,
                            &cache,
                            "628111@s.whatsapp.net",
                            &mut state,
                            &cmd_tx,
                            &mut action,
                        );
                    });
                    emoji_box_size = resp.response.rect.size();
                });
            },
        );
        let mut flat = Vec::new();
        for clipped in &out.shapes {
            push_shapes(&clipped.shape, &mut flat);
        }
        for s in &flat {
            if let egui::epaint::Shape::Text(t) = s {
                let txt = t.galley.text();
                if txt == "😂" {
                    smile_pos = Some(t.pos + t.galley.size() * 0.5);
                } else if txt == "Stickers" {
                    stickers_tab_pos = Some(t.pos + t.galley.size() * 0.5);
                }
            }
        }
        let e_pos = smile_pos.expect("Emoji grid should render laugh emoji");
        let s_tab = stickers_tab_pos.expect("Stickers tab should render in header");

        for pressed in [true, false] {
            let _ = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events: vec![
                        egui::Event::PointerMoved(e_pos),
                        egui::Event::PointerButton {
                            pos: e_pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    let mut action = ChatAction::None;
                    egui::CentralPanel::default().show(ui, |ui| {
                        ui.allocate_ui(Vec2::new(340.0, 320.0), |ui| {
                            render_sticker_picker(
                                ui,
                                &c,
                                &pal,
                                &cache,
                                "628111@s.whatsapp.net",
                                &mut state,
                                &cmd_tx,
                                &mut action,
                            );
                        });
                    });
                },
            );
        }
        assert_eq!(state.draft, "😂");
        assert_eq!(state.recent_emojis, vec!["😂".to_string()]);
        assert!(state.composer_focus_requested);

        for pressed in [true, false] {
            let _ = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events: vec![
                        egui::Event::PointerMoved(s_tab),
                        egui::Event::PointerButton {
                            pos: s_tab,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    let mut action = ChatAction::None;
                    egui::CentralPanel::default().show(ui, |ui| {
                        let resp = ui.allocate_ui(Vec2::new(340.0, 320.0), |ui| {
                            render_sticker_picker(
                                ui,
                                &c,
                                &pal,
                                &cache,
                                "628111@s.whatsapp.net",
                                &mut state,
                                &cmd_tx,
                                &mut action,
                            );
                        });
                        sticker_box_size = resp.response.rect.size();
                    });
                },
            );
        }
        assert_eq!(state.picker_tab, PickerTab::Stickers);
        assert!(
            (emoji_box_size.x - sticker_box_size.x).abs() <= 1.0
                && (emoji_box_size.y - sticker_box_size.y).abs() <= 1.0,
            "Tab switch must keep identical picker size: emoji={emoji_box_size:?} sticker={sticker_box_size:?}"
        );
    }

    #[test]
    fn message_info_modal_renders_group_read_by_and_delivered_to_lists() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        cache.own_jid = "6281110000001@s.whatsapp.net".to_string();
        let grp_jid = "120363888999@g.us".to_string();

        let readers = [
            ("6281110000006@s.whatsapp.net", "MFR"),
            ("6281110000002@s.whatsapp.net", "Peer A"),
            ("6281110000007@s.whatsapp.net", "Charlie - CS '24"),
            ("6281110000008@s.whatsapp.net", "Dave - CS '24"),
        ];
        let mut participants = vec![crate::model::GroupMember {
            jid: cache.own_jid.clone(),
            phone_jid: None,
            is_admin: false,
            is_superadmin: false,
        }];
        for (jid, name) in readers {
            cache.upsert_contact(jid, Some(jid), None, name);
            participants.push(crate::model::GroupMember {
                jid: jid.to_string(),
                phone_jid: None,
                is_admin: false,
                is_superadmin: false,
            });
        }
        cache.upsert_chat(crate::model::ChatSummary {
            jid: grp_jid.clone(),
            name: "Project Group Chat".to_string(),
            is_group: true,
            last_timestamp: 1_760_000_000,
            participants,
            ..Default::default()
        });

        let msg = ChatMessage {
            id: "3A3AA24A385EBDD7F100".to_string(),
            chat_jid: grp_jid.clone(),
            sender_jid: String::new(),
            sender_name: "You".to_string(),
            text: "halo semua".to_string(),
            timestamp: 1_760_000_000,
            from_me: true,
            media: None,
            status: MessageStatus::Read,
            quoted_preview: None,
            quoted_msg_id: None,
            reactions: Vec::new(),
            receipts: vec![
                crate::model::MessageReceipt {
                    user_jid: readers[0].0.to_string(),
                    delivered_at: Some(1_760_000_010),
                    read_at: Some(1_760_000_030),
                    played_at: None,
                },
                crate::model::MessageReceipt {
                    user_jid: readers[1].0.to_string(),
                    delivered_at: Some(1_760_000_012),
                    read_at: Some(1_760_000_020),
                    played_at: None,
                },
                crate::model::MessageReceipt {
                    user_jid: readers[2].0.to_string(),
                    delivered_at: Some(1_760_000_015),
                    read_at: None,
                    played_at: None,
                },
            ],
            edited: false,
            deleted: false,
            starred: false,
            forwarding_score: 0,
            poll: None,
            contacts: Vec::new(),
        };
        cache.upsert_message(msg.clone(), None, false);

        let mut state = ChatViewState {
            message_info_modal: Some(msg),
            ..Default::default()
        };
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(1366.0, 768.0));
        let mut last_out = None;
        for _ in 0..2 {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |_| {});
                    let c = ui.ctx().clone();
                    render_message_info_modal(&c, &pal, &cache, &mut state);
                },
            );
            out.textures_delta.clear();
            last_out = Some(out);
        }
        let out = last_out.unwrap();
        let mut flat = Vec::new();
        for clipped in &out.shapes {
            push_shapes(&clipped.shape, &mut flat);
        }
        let card_rect = flat
            .iter()
            .filter_map(|s| match s {
                egui::epaint::Shape::Rect(r)
                    if r.stroke.width >= 0.5
                        && r.rect.height() > 200.0
                        && r.rect.width() < screen.width() - 40.0 =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .max_by(|a, b| a.area().total_cmp(&b.area()))
            .expect("Missing Message Info modal card rect");
        assert!(
            (320.0..=410.0).contains(&card_rect.width()),
            "Message Info modal must stay compact (320..=410px), got width={:.1}",
            card_rect.width()
        );
        assert!(
            (card_rect.center().x - screen.center().x).abs() <= 2.0,
            "Message Info modal must be horizontally centered: card={:.1}, screen={:.1}",
            card_rect.center().x,
            screen.center().x
        );
        assert!(
            card_rect.left() >= 0.0 && card_rect.right() <= screen.right(),
            "Message Info modal must stay within screen bounds: {card_rect:?}"
        );

        let text_rects: Vec<(String, Rect)> = flat
            .iter()
            .filter_map(|s| match s {
                egui::epaint::Shape::Text(t) => Some((
                    t.galley.text().to_string(),
                    Rect::from_min_size(t.pos, t.galley.size()),
                )),
                _ => None,
            })
            .collect();
        for (txt, tr) in &text_rects {
            assert!(
                tr.left() >= card_rect.left() - 0.5 && tr.right() <= card_rect.right() + 0.5,
                "Text '{txt}' clipped/overflowed outside Message Info card: text={tr:?}, card={card_rect:?}"
            );
        }
        let texts: Vec<String> = text_rects.into_iter().map(|(s, _)| s).collect();
        assert!(texts.iter().any(|t| t == "Read by (2)"), "Missing Read by (2): {texts:?}");
        assert!(texts.iter().any(|t| t == "Delivered to (1)"), "Missing Delivered to (1): {texts:?}");
        assert!(texts.iter().any(|t| t == "MFR"), "Missing reader MFR: {texts:?}");
        assert!(texts.iter().any(|t| t == "Peer A"), "Missing reader Peer A: {texts:?}");
        assert!(texts.iter().any(|t| t == "Charlie - CS '24"), "Missing delivered member Charlie: {texts:?}");
        assert!(texts.iter().any(|t| t == "2 remaining"), "Missing 2 remaining under Read by: {texts:?}");
        assert!(texts.iter().any(|t| t == "1 remaining"), "Missing 1 remaining under Delivered to: {texts:?}");
        assert!(!texts.iter().any(|t| t == "Message ID"), "Message ID must not be shown: {texts:?}");
        assert!(!texts.iter().any(|t| t == "Copy ID"), "Copy ID must not be shown: {texts:?}");
        assert!(
            !texts.iter().any(|t| t.contains("3A3AA24A385EBDD7F100")),
            "Raw message id must not be rendered: {texts:?}"
        );
    }

    #[test]
    fn dm_message_info_modal_shows_both_read_and_delivered_and_received_incoming() {
        use crate::model::MessageReceipt;
        let mut cache = UiCache::default();
        let peer = "628555555@s.whatsapp.net";
        cache.upsert_chat(crate::model::ChatSummary {
            jid: peer.to_string(),
            name: "Laundry".to_string(),
            last_timestamp: 1_760_000_200,
            ..Default::default()
        });
        let msg_out = ChatMessage {
            id: "DM_OUT_1".to_string(),
            chat_jid: peer.to_string(),
            sender_jid: String::new(),
            sender_name: "You".to_string(),
            text: "Sudah beres ka?".to_string(),
            timestamp: 1_760_000_100,
            from_me: true,
            media: None,
            status: MessageStatus::Read,
            quoted_preview: None,
            quoted_msg_id: None,
            reactions: Vec::new(),
            receipts: vec![MessageReceipt {
                user_jid: peer.to_string(),
                delivered_at: Some(1_760_000_120),
                read_at: Some(1_760_000_240),
                played_at: None,
            }],
            edited: false,
            deleted: false,
            starred: false,
            forwarding_score: 0,
            poll: None,
            contacts: Vec::new(),
        };
        cache.upsert_message(msg_out.clone(), Some(peer), false);

        let ctx = egui::Context::default();
        let pal = crate::ui::theme::apply_theme(&ctx, false);
        let mut state = ChatViewState {
            message_info_modal: Some(msg_out),
            ..Default::default()
        };
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(1120.0, 740.0));
        let mut out = egui::FullOutput::default();
        for _ in 0..2 {
            out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |_| {});
                    let c = ui.ctx().clone();
                    render_message_info_modal(&c, &pal, &cache, &mut state);
                },
            );
            out.textures_delta.clear();
        }
        let mut flat = Vec::new();
        for clipped in &out.shapes {
            push_shapes(&clipped.shape, &mut flat);
        }
        let texts: Vec<String> = flat
            .iter()
            .filter_map(|s| match s {
                egui::epaint::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect();
        assert!(texts.iter().any(|t| t == "Read"), "DM info must show Read row: {texts:?}");
        assert!(texts.iter().any(|t| t == "Delivered"), "DM info must show Delivered row: {texts:?}");

        // Incoming message shows Received instead of Sent and omits Status
        let msg_in = ChatMessage {
            id: "DM_IN_1".to_string(),
            chat_jid: peer.to_string(),
            sender_jid: peer.to_string(),
            sender_name: "Laundry".to_string(),
            text: "Sudah ka".to_string(),
            timestamp: 1_760_000_300,
            from_me: false,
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
        };
        state.message_info_modal = Some(msg_in);
        let mut out2 = egui::FullOutput::default();
        for _ in 0..2 {
            out2 = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |_| {});
                    let c = ui.ctx().clone();
                    render_message_info_modal(&c, &pal, &cache, &mut state);
                },
            );
            out2.textures_delta.clear();
        }
        let mut flat2 = Vec::new();
        for clipped in &out2.shapes {
            push_shapes(&clipped.shape, &mut flat2);
        }
        let texts2: Vec<String> = flat2
            .iter()
            .filter_map(|s| match s {
                egui::epaint::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect();
        assert!(texts2.iter().any(|t| t == "Received"), "Incoming msg info must show Received: {texts2:?}");
        assert!(!texts2.iter().any(|t| t == "Status"), "Incoming msg info must omit Status: {texts2:?}");
    }

    #[test]
    fn empty_chat_state_is_centered_borderless_and_omits_app_title() {
        let ctx = egui::Context::default();
        let pal = crate::ui::theme::apply_theme(&ctx, false);
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(800.0, 600.0));
        let mut out = egui::FullOutput::default();
        for _ in 0..2 {
            out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE)
                        .show(ui, |ui| {
                            render_empty_chat_state(ui, &pal);
                        });
                },
            );
            out.textures_delta.clear();
        }
        let mut flat = Vec::new();
        for clipped in &out.shapes {
            push_shapes(&clipped.shape, &mut flat);
        }
        let mut texts = Vec::new();
        let mut desc_rect: Option<Rect> = None;
        let mut mesh_bounds: Option<Rect> = None;
        for s in &flat {
            match s {
                egui::epaint::Shape::Text(t) => {
                    let s_txt = t.galley.text().to_string();
                    let r = Rect::from_min_size(t.pos, t.galley.size());
                    if s_txt.contains("Select a conversation") {
                        desc_rect = Some(r);
                    }
                    texts.push(s_txt);
                }
                egui::epaint::Shape::Rect(r)
                    if r.fill_texture_id() != egui::TextureId::default() =>
                {
                    mesh_bounds = Some(match mesh_bounds {
                        Some(prev) => prev.union(r.rect),
                        None => r.rect,
                    });
                }
                egui::epaint::Shape::Mesh(m) if !m.vertices.is_empty() => {
                    let b = m.calc_bounds();
                    mesh_bounds = Some(match mesh_bounds {
                        Some(prev) => prev.union(b),
                        None => b,
                    });
                }
                _ => {}
            }
        }
        assert!(
            !texts.iter().any(|t| t == "Cinder"),
            "Empty chat state must not display app title: {texts:?}"
        );
        let d_rect = desc_rect.expect("Missing empty-state description text");
        let i_rect = mesh_bounds.expect("Missing borderless skull emblem mesh");
        assert!(
            (d_rect.center().x - screen.center().x).abs() <= 2.0,
            "Description must be horizontally centered: desc={:.1}, screen={:.1}",
            d_rect.center().x,
            screen.center().x
        );
        assert!(
            (i_rect.center().x - screen.center().x).abs() <= 2.0,
            "Icon must be horizontally centered: icon={:.1}, screen={:.1}",
            i_rect.center().x,
            screen.center().x
        );
        let combined = i_rect.union(d_rect);
        assert!(
            (combined.center().y - screen.center().y).abs() <= 8.0,
            "Empty-state emblem+description block must be vertically centered: block={:.1}, screen={:.1}",
            combined.center().y,
            screen.center().y
        );
    }

    #[test]
    fn mention_autocomplete_converts_display_token_to_wire_jid() {
        assert_eq!(trailing_mention_query("halo @bu"), Some((5, "bu")));
        assert_eq!(trailing_mention_query("@"), Some((0, "")));
        assert_eq!(trailing_mention_query("email@domain.com"), None);

        let mut state = ChatViewState {
            draft: "tolong cek @Budi Santoso ya".to_string(),
            pending_mentions: vec![(
                "@Budi Santoso".to_string(),
                "6281234567890@s.whatsapp.net".to_string(),
            )],
            ..Default::default()
        };
        let act = dispatch_composer_submit("120363999@g.us", &mut state);
        match act {
            ChatAction::SendText {
                text,
                mentioned_jids,
                ..
            } => {
                assert_eq!(text, "tolong cek @6281234567890 ya");
                assert_eq!(mentioned_jids, vec!["6281234567890@s.whatsapp.net"]);
            }
            _ => panic!("Expected ChatAction::SendText"),
        }
    }

    #[test]
    fn tag_all_submit_and_autocomplete_work_in_groups_only() {
        let mut grp_auto = ChatViewState {
            draft: "Kumpul @all jam 9".to_string(),
            pending_mentions: vec![(
                "@all".to_string(),
                crate::model::MENTION_ALL_SENTINEL.to_string(),
            )],
            ..Default::default()
        };
        match dispatch_composer_submit("120363999@g.us", &mut grp_auto) {
            ChatAction::SendText {
                text,
                mentioned_jids,
                ..
            } => {
                assert_eq!(text, "Kumpul @all jam 9");
                assert_eq!(mentioned_jids, vec![crate::model::MENTION_ALL_SENTINEL]);
            }
            _ => panic!("Expected SendText for @all autocomplete"),
        }

        let mut grp_typed = ChatViewState {
            draft: "Halo @semua mohon dicek".to_string(),
            ..Default::default()
        };
        match dispatch_composer_submit("120363999@g.us", &mut grp_typed) {
            ChatAction::SendText { mentioned_jids, .. } => {
                assert_eq!(mentioned_jids, vec![crate::model::MENTION_ALL_SENTINEL]);
            }
            _ => panic!("Expected SendText for typed @semua in group"),
        }

        let mut dm_state = ChatViewState {
            draft: "Halo @all".to_string(),
            ..Default::default()
        };
        match dispatch_composer_submit("628111222333@s.whatsapp.net", &mut dm_state) {
            ChatAction::SendText { mentioned_jids, .. } => {
                assert!(mentioned_jids.is_empty());
            }
            _ => panic!("Expected SendText for DM"),
        }

        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let group_jid = "120363999@g.us".to_string();
        cache.own_jid = "628111000000@s.whatsapp.net".to_string();
        cache.upsert_chat(crate::model::ChatSummary {
            jid: group_jid.clone(),
            name: "Panitia".to_string(),
            is_group: true,
            last_timestamp: 100,
            participants: vec![
                crate::model::GroupMember {
                    jid: "628111000000@s.whatsapp.net".to_string(),
                    phone_jid: None,
                    is_admin: true,
                    is_superadmin: false,
                },
                crate::model::GroupMember {
                    jid: "628111000001@s.whatsapp.net".to_string(),
                    phone_jid: None,
                    is_admin: false,
                    is_superadmin: false,
                },
                crate::model::GroupMember {
                    jid: "628111000002@s.whatsapp.net".to_string(),
                    phone_jid: None,
                    is_admin: false,
                    is_superadmin: false,
                },
            ],
            ..Default::default()
        });
        let mut composer_state = ChatViewState {
            draft: "Halo @".to_string(),
            ..Default::default()
        };
        let (cmd_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let mdir = std::env::temp_dir();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(760.0, 620.0));
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                ui.allocate_space(Vec2::new(720.0, 460.0));
                let _ = render_chat_composer(
                    ui,
                    &c,
                    &pal,
                    &cache,
                    &mdir,
                    &group_jid,
                    &mut composer_state,
                    &cmd_tx,
                );
            },
        );
        out.textures_delta.clear();
        out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                ui.allocate_space(Vec2::new(720.0, 460.0));
                let _ = render_chat_composer(
                    ui,
                    &c,
                    &pal,
                    &cache,
                    &mdir,
                    &group_jid,
                    &mut composer_state,
                    &cmd_tx,
                );
            },
        );
        out.textures_delta.clear();
        let mut texts = Vec::new();
        for clipped in &out.shapes {
            collect_text_rects(&clipped.shape, &mut texts);
        }
        let all_pos = texts
            .iter()
            .find(|(t, _)| t.contains("@all · Tag all (2 members)"))
            .map(|(_, r)| r.center())
            .unwrap_or_else(|| {
                panic!(
                    "Expected pinned @all autocomplete option with 2 other members, got texts={texts:?}"
                )
            });

        for pressed in [true, false] {
            let _ = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events: vec![
                        egui::Event::PointerMoved(all_pos),
                        egui::Event::PointerButton {
                            pos: all_pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    ui.allocate_space(Vec2::new(720.0, 460.0));
                    let _ = render_chat_composer(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &mdir,
                        &group_jid,
                        &mut composer_state,
                        &cmd_tx,
                    );
                },
            );
        }
        assert_eq!(composer_state.draft, "Halo @all ");
        assert!(
            composer_state
                .pending_mentions
                .contains(&("@all".to_string(), crate::model::MENTION_ALL_SENTINEL.to_string()))
        );
    }

    #[test]
    fn group_mention_autocomplete_shows_all_members_and_supports_arrow_enter_esc() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let group_jid = "120363888@g.us".to_string();
        cache.own_jid = "628111000000@s.whatsapp.net".to_string();

        let mut participants = vec![crate::model::GroupMember {
            jid: "628111000000@s.whatsapp.net".to_string(),
            phone_jid: None,
            is_admin: true,
            is_superadmin: false,
        }];
        let names = [
            "Zaki", "Aldi", "Bima", "Citra", "Dian", "Eko", "Fajar", "Gita", "Hadi", "Indra",
            "Joko", "Kiki",
        ];
        for (i, name) in names.iter().enumerate() {
            let jid = format!("6281110000{:02}@s.whatsapp.net", i + 1);
            cache.upsert_push_name(&jid, name);
            participants.push(crate::model::GroupMember {
                jid,
                phone_jid: None,
                is_admin: false,
                is_superadmin: false,
            });
        }
        cache.upsert_chat(crate::model::ChatSummary {
            jid: group_jid.clone(),
            name: "Kelas TI".to_string(),
            is_group: true,
            last_timestamp: 100,
            participants,
            ..Default::default()
        });

        let all_items = build_group_mention_suggestions(&cache, &group_jid, "");
        assert_eq!(all_items.len(), 13);
        assert_eq!(
            all_items[0],
            MentionSuggestion::All { member_count: 12 }
        );
        assert!(matches!(
            &all_items[1],
            MentionSuggestion::Member { display_name, .. } if display_name == "Aldi"
        ));
        assert!(matches!(
            &all_items[12],
            MentionSuggestion::Member { display_name, .. } if display_name == "Zaki"
        ));

        let mut empty_group_cache = UiCache::default();
        let g2 = "120363777@g.us".to_string();
        empty_group_cache.own_jid = "628111000000@s.whatsapp.net".to_string();
        empty_group_cache.upsert_chat(crate::model::ChatSummary {
            jid: g2.clone(),
            name: "Fallback".to_string(),
            is_group: true,
            ..Default::default()
        });
        empty_group_cache.upsert_message(
            ChatMessage {
                id: "m1".to_string(),
                chat_jid: g2.clone(),
                sender_jid: "6282220001@s.whatsapp.net".to_string(),
                sender_name: "Nadia".to_string(),
                text: "Hi".to_string(),
                timestamp: 10,
                from_me: false,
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
            None,
            false,
        );
        let fallback_items = build_group_mention_suggestions(&empty_group_cache, &g2, "");
        assert_eq!(fallback_items.len(), 2);
        assert!(matches!(
            &fallback_items[1],
            MentionSuggestion::Member { display_name, .. } if display_name == "Nadia"
        ));

        let mut composer_state = ChatViewState {
            draft: "Halo @".to_string(),
            composer_focus_requested: true,
            ..Default::default()
        };
        composer_state.group_members_fetched.insert(group_jid.clone());
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let mdir = std::env::temp_dir();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(760.0, 620.0));
        let run_frame = |state: &mut ChatViewState, events: Vec<egui::Event>| -> ChatAction {
            let mut act = ChatAction::None;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    ui.allocate_space(Vec2::new(720.0, 460.0));
                    act = render_chat_composer(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &mdir,
                        &group_jid,
                        state,
                        &cmd_tx,
                    );
                },
            );
            out.textures_delta.clear();
            act
        };

        let _ = run_frame(&mut composer_state, Vec::new());
        let _ = run_frame(&mut composer_state, Vec::new());
        let _ = run_frame(
            &mut composer_state,
            vec![
                egui::Event::Key {
                    key: egui::Key::ArrowDown,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::Key {
                    key: egui::Key::ArrowDown,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        assert_eq!(composer_state.mention_selected_idx, 2);

        let _ = run_frame(
            &mut composer_state,
            vec![egui::Event::Key {
                key: egui::Key::ArrowUp,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert_eq!(composer_state.mention_selected_idx, 1);

        let enter_act = run_frame(
            &mut composer_state,
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(matches!(enter_act, ChatAction::None));
        assert_eq!(composer_state.draft, "Halo @Aldi ");
        assert!(composer_state.pending_mentions.contains(&(
            "@Aldi".to_string(),
            "628111000002@s.whatsapp.net".to_string()
        )));

        composer_state.draft = "Halo @al".to_string();
        let _ = run_frame(&mut composer_state, Vec::new());
        let _ = run_frame(
            &mut composer_state,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert_eq!(composer_state.mention_dismissed_at, Some(5));
        assert_eq!(composer_state.draft, "Halo @al");
    }

    #[test]
    fn short_outgoing_and_incoming_bubbles_center_text_symmetrically_and_clear_scrollbar() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let jid = "628111222333@s.whatsapp.net".to_string();
        cache.upsert_chat(crate::model::ChatSummary {
            jid: jid.clone(),
            name: "Tester".to_string(),
            last_timestamp: 300,
            ..Default::default()
        });
        cache.upsert_message(
            ChatMessage {
                id: "out_p".to_string(),
                chat_jid: jid.clone(),
                sender_jid: "me".to_string(),
                sender_name: "You".to_string(),
                text: "p".to_string(),
                timestamp: 100,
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
            None,
            false,
        );
        cache.upsert_message(
            ChatMessage {
                id: "out_pppp".to_string(),
                chat_jid: jid.clone(),
                sender_jid: "me".to_string(),
                sender_name: "You".to_string(),
                text: "pppp".to_string(),
                timestamp: 200,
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
            None,
            false,
        );
        cache.upsert_message(
            ChatMessage {
                id: "in_p".to_string(),
                chat_jid: jid.clone(),
                sender_jid: jid.clone(),
                sender_name: "Tester".to_string(),
                text: "k".to_string(),
                timestamp: 300,
                from_me: false,
                media: None,
                status: MessageStatus::Read,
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
            None,
            false,
        );

        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = ChatViewState::default();
        let (cmd_tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = egui::Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(720.0, 600.0));

        let mut out = None;
        for _ in 0..2 {
            let mut f = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    egui::CentralPanel::default().show(ui, |ui| {
                        let _ = render_chat_messages(
                            ui,
                            &c,
                            &pal,
                            &cache,
                            &mut avatars,
                            &jid,
                            &mut state,
                            &cmd_tx,
                        );
                    });
                },
            );
            f.textures_delta.clear();
            out = Some(f);
        }
        let out = out.unwrap();
        let mut rects_out: Vec<egui::Rect> = Vec::new();
        let mut text_bounds: Vec<(String, egui::Rect)> = Vec::new();
        for clipped in &out.shapes {
            fn walk(
                s: &egui::epaint::Shape,
                out_bg: Color32,
                rects_out: &mut Vec<egui::Rect>,
                text_bounds: &mut Vec<(String, egui::Rect)>,
            ) {
                match s {
                    egui::epaint::Shape::Vec(v) => {
                        for x in v {
                            walk(x, out_bg, rects_out, text_bounds);
                        }
                    }
                    egui::epaint::Shape::Rect(r) if r.fill == out_bg && r.rect.height() >= 24.0 => {
                        rects_out.push(r.rect);
                    }
                    egui::epaint::Shape::Text(t) => {
                        let b = egui::Rect::from_min_size(t.pos, t.galley.size());
                        text_bounds.push((t.galley.text().to_string(), b));
                    }
                    _ => {}
                }
            }
            walk(&clipped.shape, pal.bubble_outgoing, &mut rects_out, &mut text_bounds);
        }

        for target in ["p", "pppp"] {
            let t_rect = text_bounds
                .iter()
                .find(|(t, _)| t == target)
                .map(|(_, r)| *r)
                .unwrap_or_else(|| panic!("Missing short outgoing bubble text '{target}'"));
            let b_rect = rects_out
                .iter()
                .copied()
                .find(|r| r.contains(t_rect.center()))
                .unwrap_or_else(|| panic!("Missing bubble rect containing '{target}'"));
            let left_pad = t_rect.left() - b_rect.left();
            let right_pad = b_rect.right() - t_rect.right();
            assert!(
                (left_pad - right_pad).abs() <= 1.5,
                "Bubble '{target}' horizontal padding not centered: left_pad={left_pad:.2}, right_pad={right_pad:.2}"
            );
            let top_pad = t_rect.top() - b_rect.top();
            let bottom_pad = b_rect.bottom() - t_rect.bottom();
            assert!(
                (top_pad - bottom_pad).abs() <= 2.5,
                "Bubble '{target}' vertical padding not centered: top_pad={top_pad:.2}, bottom_pad={bottom_pad:.2}"
            );
            assert!(
                b_rect.right() <= screen.right() - 14.0,
                "Outgoing bubble '{target}' right edge {} too close to scrollbar at {}",
                b_rect.right(),
                screen.right()
            );
        }
    }

    fn make_test_photo_msg(
        id: &str,
        sender: &str,
        from_me: bool,
        ts: i64,
        caption: &str,
    ) -> ChatMessage {
        ChatMessage {
            id: id.to_string(),
            chat_jid: "1203630001@g.us".to_string(),
            sender_jid: sender.to_string(),
            sender_name: sender.to_string(),
            text: caption.to_string(),
            timestamp: ts,
            from_me,
            media: Some(MediaAttachment {
                kind: MediaKind::Image,
                filename: format!("{id}.jpg"),
                mime_type: "image/jpeg".to_string(),
                caption: (!caption.is_empty()).then(|| caption.to_string()),
                local_path: None,
                thumbnail_path: None,
                width: Some(800),
                height: Some(600),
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
            }),
            status: MessageStatus::Read,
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
    fn consecutive_media_messages_group_into_album_and_respect_boundaries() {
        let mut msgs = Vec::new();
        for i in 0..15 {
            let cap = if i == 0 { "Dokumentasi plenos" } else { "" };
            msgs.push(make_test_photo_msg(
                &format!("p{i}"),
                "628111@s.whatsapp.net",
                false,
                1_700_000_000 + i as i64 * 2,
                cap,
            ));
        }
        assert_eq!(
            group_visible_messages(&msgs, None),
            vec![TimelineItem::Album { start: 0, end: 15 }]
        );

        // Second distinct caption splits cleanly so no caption is hidden
        let mut two_caps = vec![
            make_test_photo_msg("c1", "628111@s.whatsapp.net", false, 1_700_000_000, "Cap A"),
            make_test_photo_msg("c2", "628111@s.whatsapp.net", false, 1_700_000_005, ""),
            make_test_photo_msg("c3", "628111@s.whatsapp.net", false, 1_700_000_010, "Cap B"),
            make_test_photo_msg("c4", "628111@s.whatsapp.net", false, 1_700_000_012, ""),
        ];
        assert_eq!(
            group_visible_messages(&two_caps, None),
            vec![
                TimelineItem::Album { start: 0, end: 2 },
                TimelineItem::Album { start: 2, end: 4 },
            ]
        );

        // Time gap > 180s or sender change or quoted reply or unread divider splits
        two_caps[1].timestamp = 1_700_000_500;
        assert_eq!(
            group_visible_messages(&two_caps, Some(3)),
            vec![
                TimelineItem::Single(0),
                TimelineItem::Single(1),
                TimelineItem::Single(2),
                TimelineItem::Single(3),
            ]
        );
    }

    #[test]
    fn compute_album_tile_rects_covers_2_3_and_4_plus_cleanly() {
        for count in [2usize, 3, 4, 15] {
            let tiles = compute_album_tile_rects(pos2(10.0, 20.0), 260.0, count);
            let expected_len = count.min(4);
            assert_eq!(tiles.len(), expected_len);
            for i in 0..tiles.len() {
                let r = tiles[i].0;
                assert!(r.left() >= 10.0 && r.right() <= 270.1);
                assert!(r.top() >= 20.0 && r.width() > 40.0 && r.height() > 40.0);
                for j in (i + 1)..tiles.len() {
                    let inter = r.intersect(tiles[j].0);
                    assert!(
                        inter.width() <= 0.0 || inter.height() <= 0.0,
                        "Tiles {i} and {j} overlap for count={count}"
                    );
                }
            }
        }
    }

    #[test]
    fn album_collage_renders_compact_2x2_with_plus_overflow_and_no_expand_button() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let chat_jid = "1203630001@g.us".to_string();
        cache.upsert_chat(crate::model::ChatSummary {
            jid: chat_jid.clone(),
            name: "Panitia Pleno".to_string(),
            is_group: true,
            last_timestamp: 1_700_000_030,
            ..Default::default()
        });
        for i in 0..15 {
            cache.upsert_message(
                make_test_photo_msg(
                    &format!("alb_{i}"),
                    "628111@s.whatsapp.net",
                    false,
                    1_700_000_000 + i as i64 * 2,
                    if i == 0 { "Foto pleno 15 biji" } else { "" },
                ),
                None,
                false,
            );
        }

        let mut state = ChatViewState::default();
        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(720.0, 800.0));

        let mut plus_11_found = false;
        let mut expand_or_collapse_found = false;
        let mut bubble_h = f32::MAX;

        for _ in 0..2 {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    egui::CentralPanel::default().show(ui, |ui| {
                        let _ = render_chat_messages(
                            ui,
                            &c,
                            &pal,
                            &cache,
                            &mut avatars,
                            &chat_jid,
                            &mut state,
                            &cmd_tx,
                        );
                    });
                },
            );
            out.textures_delta.clear();
            for clipped in &out.shapes {
                fn scan(
                    s: &egui::epaint::Shape,
                    bg: Color32,
                    plus_11: &mut bool,
                    expand_or_collapse: &mut bool,
                    bubble_h: &mut f32,
                ) {
                    match s {
                        egui::epaint::Shape::Vec(v) => {
                            for x in v {
                                scan(x, bg, plus_11, expand_or_collapse, bubble_h);
                            }
                        }
                        egui::epaint::Shape::Rect(r) if r.fill == bg && r.rect.width() > 200.0 => {
                            *bubble_h = (*bubble_h).min(r.rect.height());
                        }
                        egui::epaint::Shape::Text(t) => {
                            let txt = t.galley.text();
                            if txt == "+11" {
                                *plus_11 = true;
                            } else if txt == "Expand" || txt == "Collapse" {
                                *expand_or_collapse = true;
                            }
                        }
                        _ => {}
                    }
                }
                scan(
                    &clipped.shape,
                    pal.bubble_incoming,
                    &mut plus_11_found,
                    &mut expand_or_collapse_found,
                    &mut bubble_h,
                );
            }
        }

        assert!(plus_11_found, "15-item album must show +11 overflow counter on tile 4");
        assert!(
            bubble_h < 380.0,
            "15-item collage must stay compact (< 380px tall), got {bubble_h:.1}"
        );
        assert!(
            !expand_or_collapse_found,
            "Album footer must not render Expand or Collapse buttons"
        );
    }

    #[test]
    fn composer_ctrl_v_paste_image_and_text_events_work_and_attach_menu_omits_paste_button() {
        let mut cache = UiCache::default();
        let chat_jid = "628555111222@s.whatsapp.net";
        cache.upsert_chat(crate::model::ChatSummary {
            jid: chat_jid.to_string(),
            name: "Laundry".to_string(),
            ..Default::default()
        });
        let ctx = egui::Context::default();
        let pal = crate::ui::theme::apply_theme(&ctx, false);
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut tmp_dir = std::env::temp_dir();
        tmp_dir.push(format!("wa_paste_test_{}", std::process::id()));
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(800.0, 400.0));

        // 1. Open '+' attach menu and verify Paste from Clipboard button is absent
        let mut state = ChatViewState {
            show_attach_menu: true,
            composer_focus_requested: true,
            ..Default::default()
        };
        let mut out_menu = egui::FullOutput::default();
        for _ in 0..2 {
            out_menu = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    egui::Panel::bottom("test_comp_menu").show(ui, |ui| {
                        let _ = render_chat_composer(
                            ui,
                            &c,
                            &pal,
                            &cache,
                            &tmp_dir,
                            chat_jid,
                            &mut state,
                            &cmd_tx,
                        );
                    });
                },
            );
            out_menu.textures_delta.clear();
        }
        let mut flat = Vec::new();
        for clipped in &out_menu.shapes {
            push_shapes(&clipped.shape, &mut flat);
        }
        let texts: Vec<String> = flat
            .iter()
            .filter_map(|s| match s {
                egui::epaint::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect();
        assert!(
            texts.iter().any(|t| t == "Photo / Document..."),
            "Attach menu must show Photo / Document...: {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t == "Send Image as Sticker..."),
            "Attach menu must show Send Image as Sticker...: {texts:?}"
        );
        assert!(
            !texts.iter().any(|t| t.contains("Paste from Clipboard")),
            "Paste button must be removed from '+' popover: {texts:?}"
        );

        // 2. Focused TextEdit accepts Event::Paste directly into draft without duplicating
        let mut out_text = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![egui::Event::Paste("halo paste".to_string())],
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                egui::Panel::bottom("test_comp_menu").show(ui, |ui| {
                    let _ = render_chat_composer(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &tmp_dir,
                        chat_jid,
                        &mut state,
                        &cmd_tx,
                    );
                });
            },
        );
        out_text.textures_delta.clear();
        assert_eq!(state.draft, "halo paste");

        // 3. Pasting an image via Event::PasteImage stages a PNG attachment and closes attach menu
        let img = std::sync::Arc::new(egui::ColorImage::filled(
            [4, 4],
            Color32::from_rgb(20, 120, 220),
        ));
        let mut out_img = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![egui::Event::PasteImage(img)],
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                egui::Panel::bottom("test_comp_menu").show(ui, |ui| {
                    let _ = render_chat_composer(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &tmp_dir,
                        chat_jid,
                        &mut state,
                        &cmd_tx,
                    );
                });
            },
        );
        out_img.textures_delta.clear();
        assert!(!state.show_attach_menu);
        assert_eq!(state.pending_attachments.len(), 1);
        assert!(state.pending_attachments[0].0.is_file());

        // 4. Unfocused composer also accepts Event::Paste text and focuses composer in same frame
        let unfoc_ctx = egui::Context::default();
        let mut state_unfocused = ChatViewState::default();
        let mut unfoc_edit_id = egui::Id::NULL;
        let mut out_unfoc = unfoc_ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![egui::Event::Paste("unfocused text".to_string())],
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                egui::Panel::bottom("test_comp_unfoc").show(ui, |ui| {
                    unfoc_edit_id = ui.make_persistent_id("wa_composer_input");
                    let _ = render_chat_composer(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &tmp_dir,
                        chat_jid,
                        &mut state_unfocused,
                        &cmd_tx,
                    );
                });
            },
        );
        out_unfoc.textures_delta.clear();
        assert_eq!(state_unfocused.draft, "unfocused text");
        assert!(
            !state_unfocused.composer_focus_requested
                && unfoc_ctx.memory(|m| m.has_focus(unfoc_edit_id)),
            "Pasting while unfocused must insert text and focus the composer input"
        );

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn right_clicking_photo_bubble_offers_copy_photo_action() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let chat_jid = "628555000999@s.whatsapp.net".to_string();
        cache.upsert_chat(crate::model::ChatSummary {
            jid: chat_jid.clone(),
            name: "Laundry".to_string(),
            last_timestamp: 500,
            ..Default::default()
        });
        let mut dir = std::env::temp_dir();
        dir.push(format!("wa_copy_menu_test_{}", std::process::id()));
        let img = crate::clipboard::save_color_image_png(
            &dir,
            &ColorImage::filled([320, 240], Color32::from_rgb(40, 110, 190)),
        )
        .expect("Should create temporary test PNG");

        cache.upsert_message(
            ChatMessage {
                id: "photo_copy_1".to_string(),
                chat_jid: chat_jid.clone(),
                sender_jid: chat_jid.clone(),
                sender_name: "Laundry".to_string(),
                text: String::new(),
                timestamp: 500,
                from_me: false,
                media: Some(MediaAttachment {
                    kind: MediaKind::Image,
                    filename: "foto.png".to_string(),
                    mime_type: "image/png".to_string(),
                    caption: None,
                    local_path: Some(img),
                    thumbnail_path: None,
                    width: Some(320),
                    height: Some(240),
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
            },
            None,
            false,
        );

        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = ChatViewState::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(760.0, 620.0));
        let mut last_out = None;
        for _ in 0..2 {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    egui::CentralPanel::default().show(ui, |ui| {
                        let _ = render_chat_messages(
                            ui,
                            &c,
                            &pal,
                            &cache,
                            &mut avatars,
                            &chat_jid,
                            &mut state,
                            &cmd_tx,
                        );
                    });
                },
            );
            out.textures_delta.clear();
            last_out = Some(out);
        }

        let out = last_out.unwrap();
        let mut flat = Vec::new();
        for clipped in &out.shapes {
            push_shapes(&clipped.shape, &mut flat);
        }
        let media_rect = flat
            .iter()
            .filter_map(|s| match s {
                egui::epaint::Shape::Rect(r)
                    if (140.0..=360.0).contains(&r.rect.width())
                        && (100.0..=360.0).contains(&r.rect.height()) =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .max_by(|a, b| a.area().total_cmp(&b.area()))
            .expect("Expected photo bubble rect");
        let rclick_pos = media_rect.center();

        let mut copy_btn_pos = None;
        for pressed in [Some(true), Some(false), None] {
            let mut events = vec![egui::Event::PointerMoved(rclick_pos)];
            if let Some(p) = pressed {
                events.push(egui::Event::PointerButton {
                    pos: rclick_pos,
                    button: egui::PointerButton::Secondary,
                    pressed: p,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let mut out_menu = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    egui::CentralPanel::default().show(ui, |ui| {
                        let _ = render_chat_messages(
                            ui,
                            &c,
                            &pal,
                            &cache,
                            &mut avatars,
                            &chat_jid,
                            &mut state,
                            &cmd_tx,
                        );
                    });
                },
            );
            out_menu.textures_delta.clear();
            let mut mflat = Vec::new();
            for clipped in &out_menu.shapes {
                push_shapes(&clipped.shape, &mut mflat);
            }
            if let Some(pos) = mflat.iter().find_map(|s| match s {
                egui::epaint::Shape::Text(t) if t.galley.text() == "Copy Photo" => {
                    Some(t.pos + t.galley.size() * 0.5)
                }
                _ => None,
            }) {
                copy_btn_pos = Some(pos);
                break;
            }
        }

        let click_pos = copy_btn_pos.expect("Right-click menu must show 'Copy Photo' for photo bubbles");
        let mut emitted = ChatAction::None;
        for pressed in [true, false] {
            let mut out_click = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events: vec![
                        egui::Event::PointerMoved(click_pos),
                        egui::Event::PointerButton {
                            pos: click_pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    egui::CentralPanel::default().show(ui, |ui| {
                        let act = render_chat_messages(
                            ui,
                            &c,
                            &pal,
                            &cache,
                            &mut avatars,
                            &chat_jid,
                            &mut state,
                            &cmd_tx,
                        );
                        if !matches!(act, ChatAction::None) {
                            emitted = act;
                        }
                    });
                },
            );
            out_click.textures_delta.clear();
        }

        assert!(
            matches!(emitted, ChatAction::CopyPhoto { ref msg_id, .. } if msg_id == "photo_copy_1"),
            "Clicking 'Copy Photo' must emit ChatAction::CopyPhoto"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compact_chat_header_renders_back_button_and_fits_quarter_grid_without_clipping() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let chat_jid = "6281111111@s.whatsapp.net";
        cache.upsert_chat(crate::model::ChatSummary {
            jid: chat_jid.to_string(),
            name: "Contact With A Very Long Display Name For Narrow Header".to_string(),
            is_group: false,
            last_timestamp: 500,
            ..Default::default()
        });
        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = ChatViewState::default();
        let (cmd_tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(380.0, 340.0));
        let pres = ChatPresenceInfo {
            online: true,
            last_seen: None,
        };

        let mut hdr_height = 0.0_f32;
        let mut back_center = None;
        for _ in 0..2 {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    let resp = egui::Panel::top("test_compact_hdr")
                        .frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(10, 6)))
                        .show(ui, |ui| {
                            let _ = render_chat_header_with_layout(
                                ui,
                                &c,
                                &pal,
                                &cache,
                                &mut avatars,
                                chat_jid,
                                None,
                                Some(&pres),
                                &mut state,
                                &cmd_tx,
                                true,
                                true,
                            );
                        });
                    hdr_height = resp.response.rect.height();
                },
            );
            out.textures_delta.clear();
            let mut flat = Vec::new();
            fn flatten<'a>(s: &'a egui::epaint::Shape, acc: &mut Vec<&'a egui::epaint::Shape>) {
                match s {
                    egui::epaint::Shape::Vec(v) => {
                        for x in v {
                            flatten(x, acc);
                        }
                    }
                    other => acc.push(other),
                }
            }
            for c in &out.shapes {
                flatten(&c.shape, &mut flat);
            }
            for s in &flat {
                match s {
                    egui::epaint::Shape::Circle(c) if (c.radius - 15.0).abs() < 0.5 && c.center.x < 40.0 => {
                        back_center = Some(c.center);
                    }
                    egui::epaint::Shape::Text(t) => {
                        assert!(
                            t.pos.x >= -1.0 && t.pos.x + t.galley.size().x <= 381.0,
                            "Compact header text '{}' overflowed 380px width: [{:.1}, {:.1}]",
                            t.galley.text(),
                            t.pos.x,
                            t.pos.x + t.galley.size().x
                        );
                    }
                    _ => {}
                }
            }
        }
        assert!(
            hdr_height <= 64.0,
            "Compact chat header must stay concise (got height {hdr_height:.1})"
        );
        let click_pos = back_center.expect("Back button circle must render in compact mode");

        let mut emitted = ChatAction::None;
        for pressed in [true, false] {
            let mut f = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events: vec![
                        egui::Event::PointerMoved(click_pos),
                        egui::Event::PointerButton {
                            pos: click_pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    egui::Panel::top("test_compact_hdr")
                        .frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(10, 6)))
                        .show(ui, |ui| {
                            let act = render_chat_header_with_layout(
                                ui,
                                &c,
                                &pal,
                                &cache,
                                &mut avatars,
                                chat_jid,
                                None,
                                Some(&pres),
                                &mut state,
                                &cmd_tx,
                                true,
                                true,
                            );
                            if !matches!(act, ChatAction::None) {
                                emitted = act;
                            }
                        });
                },
            );
            f.textures_delta.clear();
        }
        assert!(
            matches!(emitted, ChatAction::BackToChatList),
            "Clicking compact header Back button must emit ChatAction::BackToChatList"
        );
    }

    #[test]
    fn view_once_bubbles_render_compact_states_without_placeholder_card_or_raw_tag() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let chat_jid = "628111222333@g.us";
        cache.upsert_chat(crate::model::ChatSummary {
            jid: chat_jid.to_string(),
            name: "Group 25".to_string(),
            is_group: true,
            last_timestamp: 400,
            ..Default::default()
        });

        let make_vo = |id: &str,
                       ts: i64,
                       from_me: bool,
                       kind: MediaKind,
                       text: &str,
                       has_keys: bool,
                       played: bool| {
            ChatMessage {
                id: id.to_string(),
                chat_jid: chat_jid.to_string(),
                sender_jid: "628999@s.whatsapp.net".to_string(),
                sender_name: "Bob".to_string(),
                text: text.to_string(),
                timestamp: ts,
                from_me,
                media: Some(MediaAttachment {
                    kind,
                    filename: "media.bin".to_string(),
                    mime_type: "image/jpeg".to_string(),
                    caption: (!text.is_empty()).then(|| text.to_string()),
                    local_path: None,
                    thumbnail_path: None,
                    width: Some(720),
                    height: Some(1280),
                    direct_path: has_keys.then(|| "/v/vo".to_string()),
                    media_key: has_keys.then(|| vec![1u8; 32]),
                    file_sha256: has_keys.then(|| vec![2u8; 32]),
                    file_enc_sha256: has_keys.then(|| vec![3u8; 32]),
                    file_length: 1024,
                    view_once: true,
                    view_once_opened: false,
                    view_once_phone_only: false,
                    duration_secs: None,
                    video_note: false,
                    gif_playback: false,
                    page_count: None,
                    downloading: false,
                }),
                status: if played {
                    MessageStatus::Read
                } else {
                    MessageStatus::Delivered
                },
                quoted_preview: None,
                quoted_msg_id: None,
                reactions: Vec::new(),
                receipts: if played {
                    vec![crate::model::MessageReceipt {
                        user_jid: "628999@s.whatsapp.net".to_string(),
                        delivered_at: Some(ts + 1),
                        read_at: Some(ts + 2),
                        played_at: Some(ts + 3),
                    }]
                } else {
                    Vec::new()
                },
                edited: false,
                deleted: false,
                starred: false,
                forwarding_score: 0,
                poll: None,
                contacts: Vec::new(),
            }
        };

        // 1. Incoming unopened Photo (keys present, must NOT auto-download or show Photo . 1 KB card)
        // 2. Incoming opened Photo (keys absent, shows Opened)
        // 3. Outgoing unopened Video (shows Video)
        // 4. Outgoing opened Photo via played receipt + clean caption
        for m in [
            make_vo("vo_in_unopened", 100, false, MediaKind::Image, "", true, false),
            make_vo("vo_in_opened", 200, false, MediaKind::Image, "", false, false),
            make_vo("vo_out_unopened", 300, true, MediaKind::Video, "", true, false),
            make_vo("vo_out_opened", 400, true, MediaKind::Image, "lihat sebentar", false, true),
        ] {
            cache.upsert_message(m, Some(chat_jid), false);
        }

        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = ChatViewState::default();
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(620.0, 640.0));

        let mut painted_texts: Vec<String> = Vec::new();
        let mut bubble_rects: Vec<Rect> = Vec::new();
        let mut unopened_rect = None;

        for _ in 0..2 {
            painted_texts.clear();
            bubble_rects.clear();
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    let _ = render_chat_messages(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &mut avatars,
                        chat_jid,
                        &mut state,
                        &cmd_tx,
                    );
                },
            );
            out.textures_delta.clear();
            let mut flat = Vec::new();
            fn flatten<'a>(s: &'a egui::epaint::Shape, acc: &mut Vec<&'a egui::epaint::Shape>) {
                match s {
                    egui::epaint::Shape::Vec(v) => {
                        for x in v {
                            flatten(x, acc);
                        }
                    }
                    other => acc.push(other),
                }
            }
            for c in &out.shapes {
                flatten(&c.shape, &mut flat);
            }
            for s in &flat {
                match s {
                    egui::epaint::Shape::Text(t) => {
                        let txt = t.galley.text().to_string();
                        if txt == "Click to view once" {
                            unopened_rect = Some(Rect::from_min_size(t.pos, t.galley.size()));
                        }
                        painted_texts.push(txt);
                    }
                    egui::epaint::Shape::Rect(r)
                        if (r.fill == pal.bubble_incoming || r.fill == pal.bubble_outgoing)
                            && r.rect.height() >= 24.0 =>
                    {
                        bubble_rects.push(r.rect);
                    }
                    _ => {}
                }
            }
        }

        while let Ok(cmd) = cmd_rx.try_recv() {
            assert!(
                !matches!(cmd, UiCommand::DownloadMedia { .. }),
                "View Once media must never auto-download"
            );
        }

        assert!(
            painted_texts
                .iter()
                .all(|t| !t.contains("[View Once]") && !t.contains("1 KB")),
            "View Once must never render raw [View Once] or fake card size: {painted_texts:?}"
        );
        for expected in ["Photo", "Click to view once", "Opened", "Video", "lihat sebentar"] {
            assert!(
                painted_texts.iter().any(|t| t == expected),
                "Missing expected View Once UI text '{expected}': {painted_texts:?}"
            );
        }
        assert_eq!(
            bubble_rects.len(),
            4,
            "Consecutive View Once messages must render as 4 distinct compact bubbles (not merged album)"
        );
        for r in &bubble_rects {
            assert!(
                r.width() < 220.0 && r.height() < 110.0,
                "View Once bubble must stay compact, got {:?}",
                r.size()
            );
        }

        // Left-clicking incoming unopened View Once requests single-open download
        let vo_pos = unopened_rect
            .expect("Expected 'Click to view once' rect")
            .center();
        let mut click_action = ChatAction::None;
        for pressed in [true, false] {
            let mut f = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events: vec![
                        egui::Event::PointerMoved(vo_pos),
                        egui::Event::PointerButton {
                            pos: vo_pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    let act = render_chat_messages(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &mut avatars,
                        chat_jid,
                        &mut state,
                        &cmd_tx,
                    );
                    if !matches!(act, ChatAction::None) {
                        click_action = act;
                    }
                },
            );
            f.textures_delta.clear();
        }
        assert!(
            matches!(click_action, ChatAction::OpenViewOnceMedia { ref msg_id, .. } if msg_id == "vo_in_unopened"),
            "Clicking unopened incoming View Once must emit ChatAction::OpenViewOnceMedia"
        );

        // Right-click menu on View Once bubble must hide Forward/Copy Photo/View Full Screen/Download
        for pressed in [true, false] {
            let mut f = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events: vec![
                        egui::Event::PointerMoved(vo_pos),
                        egui::Event::PointerButton {
                            pos: vo_pos,
                            button: egui::PointerButton::Secondary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    let _ = render_chat_messages(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &mut avatars,
                        chat_jid,
                        &mut state,
                        &cmd_tx,
                    );
                },
            );
            f.textures_delta.clear();
        }
        let mut menu_texts = Vec::new();
        let mut mframe = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                let _ = render_chat_messages(
                    ui,
                    &c,
                    &pal,
                    &cache,
                    &mut avatars,
                    chat_jid,
                    &mut state,
                    &cmd_tx,
                );
            },
        );
        mframe.textures_delta.clear();
        fn collect_menu<'a>(s: &'a egui::epaint::Shape, acc: &mut Vec<&'a egui::epaint::Shape>) {
            match s {
                egui::epaint::Shape::Vec(v) => {
                    for x in v {
                        collect_menu(x, acc);
                    }
                }
                other => acc.push(other),
            }
        }
        let mut mflat = Vec::new();
        for c in &mframe.shapes {
            collect_menu(&c.shape, &mut mflat);
        }
        for s in mflat {
            if let egui::epaint::Shape::Text(t) = s {
                menu_texts.push(t.galley.text().to_string());
            }
        }
        for forbidden in ["Forward...", "Copy Photo", "View Full Screen", "Download Photo"] {
            assert!(
                !menu_texts.iter().any(|t| t == forbidden),
                "View Once context menu must omit '{forbidden}': {menu_texts:?}"
            );
        }
        assert!(
            menu_texts.iter().any(|t| t == "Reply"),
            "View Once context menu should keep Reply: {menu_texts:?}"
        );
    }

    #[test]
    fn phone_only_view_once_bubble_shows_open_on_phone_and_stays_unopened() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let chat_jid = "628777888999@s.whatsapp.net";
        cache.upsert_chat(crate::model::ChatSummary {
            jid: chat_jid.to_string(),
            name: "Nai".to_string(),
            last_timestamp: 500,
            ..Default::default()
        });
        cache.upsert_message(
            ChatMessage {
                id: "vo_phone_only_1".to_string(),
                chat_jid: chat_jid.to_string(),
                sender_jid: chat_jid.to_string(),
                sender_name: "Nai".to_string(),
                text: String::new(),
                timestamp: 500,
                from_me: false,
                media: Some(MediaAttachment {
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
            },
            Some(chat_jid),
            false,
        );

        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = ChatViewState::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(560.0, 320.0))),
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                let _ = render_chat_messages(
                    ui,
                    &c,
                    &pal,
                    &cache,
                    &mut avatars,
                    chat_jid,
                    &mut state,
                    &cmd_tx,
                );
            },
        );
        out.textures_delta.clear();
        let mut flat = Vec::new();
        for c in &out.shapes {
            push_shapes(&c.shape, &mut flat);
        }
        let texts: Vec<String> = flat
            .iter()
            .filter_map(|s| match s {
                egui::epaint::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect();
        assert!(
            texts.iter().any(|t| t == "View once") && texts.iter().any(|t| t == "Open on your phone"),
            "Phone-only View Once must render 'View once' and 'Open on your phone': {texts:?}"
        );
        assert!(
            !texts.iter().any(|t| t == "Opened"),
            "Unopened phone-only View Once must not render 'Opened': {texts:?}"
        );
    }

    #[test]
    fn empty_chat_shows_syncing_indicator_while_history_sync_active() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let chat_jid = "62877777777@s.whatsapp.net";
        cache.upsert_chat(crate::model::ChatSummary {
            jid: chat_jid.to_string(),
            name: "Buddy".to_string(),
            last_timestamp: 1000,
            ..Default::default()
        });
        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = ChatViewState::default();
        state.history_sync_progress = Some(("Recent history".to_string(), 50));
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(520.0, 320.0));

        let mut texts = Vec::new();
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                let _ = render_chat_messages(
                    ui,
                    &c,
                    &pal,
                    &cache,
                    &mut avatars,
                    chat_jid,
                    &mut state,
                    &cmd_tx,
                );
            },
        );
        out.textures_delta.clear();
        fn flatten_txt<'a>(s: &'a egui::epaint::Shape, dst: &mut Vec<String>) {
            match s {
                egui::epaint::Shape::Vec(v) => {
                    for x in v {
                        flatten_txt(x, dst);
                    }
                }
                egui::epaint::Shape::Text(t) => dst.push(t.galley.text().to_string()),
                _ => {}
            }
        }
        for c in &out.shapes {
            flatten_txt(&c.shape, &mut texts);
        }
        assert!(
            texts.iter().any(|t| t == "Syncing messages from phone..."),
            "Empty chat during active history sync must show syncing indicator: {texts:?}"
        );
    }

    fn collect_text_rects(
        shape: &egui::epaint::Shape,
        out: &mut Vec<(String, Rect)>,
    ) {
        match shape {
            egui::epaint::Shape::Vec(v) => {
                for s in v {
                    collect_text_rects(s, out);
                }
            }
            egui::epaint::Shape::Text(t) => {
                out.push((t.galley.text().to_string(), t.visual_bounding_rect()));
            }
            _ => {}
        }
    }

    fn build_scroll_test_cache(chat_jid: &str, count: usize, prefix: &str) -> UiCache {
        let mut cache = UiCache::default();
        cache.upsert_chat(crate::model::ChatSummary {
            jid: chat_jid.to_string(),
            name: "Buddy".to_string(),
            last_timestamp: 10_000 + (count as i64) * 10,
            ..Default::default()
        });
        for i in 0..count {
            let ts = 10_000 + (i as i64) * 10;
            cache.upsert_message(
                ChatMessage {
                    id: format!("m_{i}"),
                    chat_jid: chat_jid.to_string(),
                    sender_jid: chat_jid.to_string(),
                    sender_name: "Buddy".to_string(),
                    text: format!("{prefix} #{i} with enough text to occupy vertical height cleanly"),
                    timestamp: ts,
                    from_me: false,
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
                None,
                false,
            );
        }
        cache
    }

    #[test]
    fn opening_read_chat_scrolls_to_exact_bottom_even_after_prior_scroll_up() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let chat_jid = "628111000111@s.whatsapp.net";
        let other_jid = "628111000222@s.whatsapp.net";
        let mut cache = build_scroll_test_cache(chat_jid, 40, "read msg");
        cache.upsert_chat(crate::model::ChatSummary {
            jid: other_jid.to_string(),
            name: "Other".to_string(),
            last_timestamp: 1000,
            ..Default::default()
        });
        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = ChatViewState::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(520.0, 320.0));

        // Open read chat -> request scroll bottom
        state.request_scroll_bottom();
        let mut texts = Vec::new();
        for _ in 0..5 {
            texts.clear();
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    let _ = render_chat_messages(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &mut avatars,
                        chat_jid,
                        &mut state,
                        &cmd_tx,
                    );
                },
            );
            out.textures_delta.clear();
            for clipped in &out.shapes {
                collect_text_rects(&clipped.shape, &mut texts);
            }
        }
        assert!(!state.scrolled_up, "Read chat should open at bottom");
        assert!(
            texts.iter().any(|(t, r)| t.contains("#39") && r.bottom() <= screen.bottom() + 2.0),
            "Newest message #39 should be visible in viewport at bottom: {texts:?}"
        );

        // Simulate switching to unread view mid-chat, then switching away & back as read chat
        state.unread_divider = Some((chat_jid.to_string(), 25));
        state.request_scroll_unread();
        for _ in 0..4 {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    let _ = render_chat_messages(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &mut avatars,
                        chat_jid,
                        &mut state,
                        &cmd_tx,
                    );
                },
            );
            out.textures_delta.clear();
        }
        assert!(state.scrolled_up, "Precondition: chat should be scrolled up at unread divider");

        // Switch away to other_jid then back to chat_jid as read (no unread_divider)
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                let _ = render_chat_messages(
                    ui,
                    &c,
                    &pal,
                    &cache,
                    &mut avatars,
                    other_jid,
                    &mut state,
                    &cmd_tx,
                );
            },
        );
        out.textures_delta.clear();
        state.unread_divider = None;
        state.request_scroll_bottom();
        for _ in 0..5 {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    let _ = render_chat_messages(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &mut avatars,
                        chat_jid,
                        &mut state,
                        &cmd_tx,
                    );
                },
            );
            out.textures_delta.clear();
        }
        assert!(!state.scrolled_up, "Reopening read chat must snap back to exact bottom");
    }

    #[test]
    fn opening_unread_chat_scrolls_to_unread_divider_and_stays_there() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let chat_jid = "628111000333@s.whatsapp.net";
        let cache = build_scroll_test_cache(chat_jid, 40, "unread item");
        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = ChatViewState::default();
        state.unread_divider = Some((chat_jid.to_string(), 25));
        state.request_scroll_unread();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(520.0, 320.0));

        let mut texts = Vec::new();
        for _ in 0..7 {
            texts.clear();
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    let _ = render_chat_messages(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &mut avatars,
                        chat_jid,
                        &mut state,
                        &cmd_tx,
                    );
                },
            );
            out.textures_delta.clear();
            for clipped in &out.shapes {
                collect_text_rects(&clipped.shape, &mut texts);
            }
        }
        assert!(state.pending_scroll.is_none());
        assert!(state.scrolled_up, "Should remain anchored at unread divider, not jump to bottom");
        let div_rect = texts
            .iter()
            .find(|(t, _)| t == "25 unread messages")
            .map(|(_, r)| *r)
            .expect("Unread divider must be rendered and visible");
        assert!(
            div_rect.top() >= screen.top() - 4.0 && div_rect.bottom() <= screen.top() + 140.0,
            "Unread divider must be positioned near top of viewport, got {div_rect:?}"
        );
    }

    #[test]
    fn sending_message_while_scrolled_up_snaps_to_bottom_showing_new_bubble() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let chat_jid = "628111000444@s.whatsapp.net";
        let mut cache = build_scroll_test_cache(chat_jid, 40, "older msg");
        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = ChatViewState::default();
        state.unread_divider = Some((chat_jid.to_string(), 25));
        state.request_scroll_unread();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(520.0, 320.0));

        for _ in 0..5 {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    let _ = render_chat_messages(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &mut avatars,
                        chat_jid,
                        &mut state,
                        &cmd_tx,
                    );
                },
            );
            out.textures_delta.clear();
        }
        assert!(state.scrolled_up, "Precondition: viewport must start scrolled up");

        // Send a new outgoing message -> clear unread_divider + request_scroll_bottom
        cache.upsert_message(
            ChatMessage {
                id: "tmp_send_1".to_string(),
                chat_jid: chat_jid.to_string(),
                sender_jid: String::new(),
                sender_name: "You".to_string(),
                text: "pesan baru terkirim".to_string(),
                timestamp: 10_500,
                from_me: true,
                media: None,
                status: MessageStatus::Sending,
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
            Some(chat_jid),
            false,
        );
        state.unread_divider = None;
        state.request_scroll_bottom();

        let mut texts = Vec::new();
        for _ in 0..5 {
            texts.clear();
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    let _ = render_chat_messages(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &mut avatars,
                        chat_jid,
                        &mut state,
                        &cmd_tx,
                    );
                },
            );
            out.textures_delta.clear();
            for clipped in &out.shapes {
                collect_text_rects(&clipped.shape, &mut texts);
            }
        }
        assert!(!state.scrolled_up, "Sending message must scroll viewport to bottom");
        let sent_rect = texts
            .iter()
            .find(|(t, _)| t == "pesan baru terkirim")
            .map(|(_, r)| *r)
            .expect("Newly sent message must be visible in viewport");
        assert!(
            sent_rect.bottom() <= screen.bottom() + 1.0 && sent_rect.top() >= screen.top(),
            "Newly sent message must not be clipped below viewport: {sent_rect:?}"
        );
    }

    #[test]
    fn opening_chat_snaps_on_first_presented_frame_without_flicker() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(520.0, 320.0));
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();

        // Case 1: Read 40-message chat must present the newest message at bottom on the VERY FIRST frame
        let read_jid = "628111000555@s.whatsapp.net";
        let cache = build_scroll_test_cache(read_jid, 40, "read snap item");
        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = ChatViewState::default();
        state.request_scroll_bottom();

        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                let _ = render_chat_messages(
                    ui,
                    &c,
                    &pal,
                    &cache,
                    &mut avatars,
                    read_jid,
                    &mut state,
                    &cmd_tx,
                );
            },
        );
        out.textures_delta.clear();
        let mut texts = Vec::new();
        for clipped in &out.shapes {
            collect_text_rects(&clipped.shape, &mut texts);
        }
        assert!(
            !state.scrolled_up,
            "Read chat must already be at bottom on the very first presented frame"
        );
        let newest_rect = texts
            .iter()
            .find(|(t, _)| t.starts_with("read snap item #39"))
            .map(|(_, r)| *r)
            .expect("Newest message must be visible on first presented frame without top-of-chat flicker");
        assert!(
            newest_rect.bottom() <= screen.bottom() + 2.0 && newest_rect.top() >= screen.top(),
            "Newest message rect out of viewport on first frame: {newest_rect:?}"
        );

        // Case 2: Unread 40-message chat must present unread divider near top on the VERY FIRST frame
        let ctx_unread = egui::Context::default();
        let unread_jid = "628111000666@s.whatsapp.net";
        let cache2 = build_scroll_test_cache(unread_jid, 40, "unread snap item");
        let mut avatars2 = AvatarCache::new(std::env::temp_dir());
        let mut state2 = ChatViewState::default();
        state2.unread_divider = Some((unread_jid.to_string(), 25));
        state2.request_scroll_unread();

        let mut out2 = ctx_unread.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                let _ = render_chat_messages(
                    ui,
                    &c,
                    &pal,
                    &cache2,
                    &mut avatars2,
                    unread_jid,
                    &mut state2,
                    &cmd_tx,
                );
            },
        );
        out2.textures_delta.clear();
        let mut texts2 = Vec::new();
        for clipped in &out2.shapes {
            collect_text_rects(&clipped.shape, &mut texts2);
        }
        assert!(
            state2.scrolled_up,
            "Unread chat must already anchor above bottom on first presented frame"
        );
        let div_rect = texts2
            .iter()
            .find(|(t, _)| t == "25 unread messages")
            .map(|(_, r)| *r)
            .expect("Unread divider must be visible on first presented frame");
        assert!(
            div_rect.top() >= screen.top() - 4.0 && div_rect.bottom() <= screen.top() + 140.0,
            "Unread divider must start near top on first presented frame, got {div_rect:?}"
        );
    }

    #[test]
    fn desktop_chat_header_keeps_constant_height_with_and_without_subtitle() {
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let jid = "628111000777@s.whatsapp.net";
        cache.upsert_chat(crate::model::ChatSummary {
            jid: jid.to_string(),
            name: "Teman Smooth".to_string(),
            last_timestamp: 500,
            ..Default::default()
        });
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(800.0, 300.0));

        let measure_hdr = |presence: Option<&ChatPresenceInfo>| -> f32 {
            let ctx = egui::Context::default();
            let mut avatars = AvatarCache::new(std::env::temp_dir());
            let mut state = ChatViewState::default();
            let mut h = 0.0_f32;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    let resp = egui::Panel::top("test_desktop_hdr_stable")
                        .frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(14, 10)))
                        .show(ui, |ui| {
                            let _ = render_chat_header_with_layout(
                                ui,
                                &c,
                                &pal,
                                &cache,
                                &mut avatars,
                                jid,
                                None,
                                presence,
                                &mut state,
                                &cmd_tx,
                                false,
                                false,
                            );
                        });
                    h = resp.response.rect.height();
                },
            );
            out.textures_delta.clear();
            h
        };

        let h_none = measure_hdr(None);
        let online = ChatPresenceInfo {
            online: true,
            last_seen: None,
        };
        let h_online = measure_hdr(Some(&online));
        assert!(
            (h_none - h_online).abs() <= 0.1,
            "Desktop header height must stay constant regardless of presence subtitle ({h_none:.1} vs {h_online:.1})"
        );
    }

    #[test]
    fn forwarded_and_frequently_forwarded_bubbles_render_labels_inside_bubble() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let jid = "628111555666@s.whatsapp.net";
        cache.upsert_chat(crate::model::ChatSummary {
            jid: jid.to_string(),
            name: "Teman Forward".to_string(),
            last_timestamp: 300,
            ..Default::default()
        });
        let mk = |id: &str, ts: i64, from_me: bool, text: &str, forwarding_score: u32| ChatMessage {
            id: id.to_string(),
            chat_jid: jid.to_string(),
            sender_jid: if from_me { String::new() } else { jid.to_string() },
            sender_name: if from_me { "You" } else { "Teman Forward" }.to_string(),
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
            forwarding_score,
            poll: None,
            contacts: Vec::new(),
        };
        cache.upsert_message(mk("m_plain", 100, false, "biasa", 0), None, false);
        cache.upsert_message(mk("m_fwd_once", 200, false, "terusan satu", 1), None, false);
        cache.upsert_message(mk("m_fwd_many", 300, true, "ok", 5), None, false);

        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = ChatViewState::default();
        let (cmd_tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = egui::Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(720.0, 600.0));
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                egui::CentralPanel::default().show(ui, |ui| {
                    let _ = render_chat_messages(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &mut avatars,
                        jid,
                        &mut state,
                        &cmd_tx,
                    );
                });
            },
        );
        out.textures_delta.clear();

        let mut texts: Vec<(String, Vec<usize>, Rect)> = Vec::new();
        fn collect_texts(
            s: &egui::epaint::Shape,
            dst: &mut Vec<(String, Vec<usize>, Rect)>,
        ) {
            match s {
                egui::epaint::Shape::Vec(v) => {
                    for x in v {
                        collect_texts(x, dst);
                    }
                }
                egui::epaint::Shape::Text(t) => {
                    dst.push((
                        t.galley.text().to_string(),
                        t.galley.rows.iter().map(|r| r.glyphs.len()).collect(),
                        t.galley.rect.translate(t.pos.to_vec2()),
                    ));
                }
                _ => {}
            }
        }
        for clipped in &out.shapes {
            collect_texts(&clipped.shape, &mut texts);
        }

        let fwd_once_count = texts.iter().filter(|(t, _, _)| t == "Forwarded").count();
        assert_eq!(
            fwd_once_count, 1,
            "Only the single forwarded message may render 'Forwarded' (found {fwd_once_count})"
        );
        let fwd_once = texts
            .iter()
            .find(|(t, _, _)| t == "Forwarded")
            .expect("Forwarded header must render for forwarding_score == 1");
        assert_eq!(fwd_once.1.len(), 1, "'Forwarded' must stay on one line");

        let fwd_many = texts
            .iter()
            .find(|(t, _, _)| t == "Forwarded many times")
            .expect("Forwarded many times header must render for forwarding_score >= 5");
        assert_eq!(
            fwd_many.1.len(),
            1,
            "'Forwarded many times' must not wrap inside short outgoing bubble (width={:.1})",
            fwd_many.2.width()
        );
    }

    #[test]
    fn video_notes_exclude_albums_and_render_circular_cards() {
        let ptv = MediaAttachment {
            kind: MediaKind::Video,
            filename: "video_note.mp4".to_string(),
            mime_type: "video/mp4".to_string(),
            file_length: 120_000,
            caption: None,
            local_path: Some(PathBuf::from("video_note.mp4")),
            thumbnail_path: None,
            width: Some(360),
            height: Some(360),
            duration_secs: Some(14),
            video_note: true,
            gif_playback: false,
            page_count: None,
            direct_path: None,
            media_key: None,
            file_sha256: None,
            file_enc_sha256: None,
            downloading: false,
            view_once: false,
            view_once_opened: false,
            view_once_phone_only: false,
        };
        let ptv_msg = ChatMessage {
            id: "ptv1".to_string(),
            chat_jid: "628111@s.whatsapp.net".to_string(),
            sender_jid: "628111@s.whatsapp.net".to_string(),
            sender_name: "Teman".to_string(),
            text: String::new(),
            timestamp: 100,
            from_me: false,
            media: Some(ptv.clone()),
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
        assert!(!is_album_candidate(&ptv_msg));
        let card_sz = resolve_media_card_size(
            &ptv,
            256.0,
            &HashMap::new(),
            &mut HashMap::new(),
        );
        assert_eq!(card_sz, Vec2::splat(212.0));
    }

    #[test]
    fn group_reaction_pill_and_highlight_never_overlap_sender_name_and_match_bubble_shape() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let group_jid = "12036300001@g.us";
        cache.upsert_chat(crate::model::ChatSummary {
            jid: group_jid.to_string(),
            name: "Group Test".to_string(),
            is_group: true,
            last_timestamp: 500,
            ..Default::default()
        });

        let m1 = ChatMessage {
            id: "m1".to_string(),
            chat_jid: group_jid.to_string(),
            sender_jid: "628111@s.whatsapp.net".to_string(),
            sender_name: "Alice".to_string(),
            text: "pesan pertama".to_string(),
            timestamp: 100,
            from_me: false,
            media: None,
            status: MessageStatus::Delivered,
            quoted_preview: None,
            quoted_msg_id: None,
            reactions: vec![("628222@s.whatsapp.net".to_string(), "\u{1F602}".to_string())],
            receipts: Vec::new(),
            edited: false,
            deleted: false,
            starred: false,
            forwarding_score: 0,
            poll: None,
            contacts: Vec::new(),
        };
        let m2 = ChatMessage {
            id: "m2".to_string(),
            chat_jid: group_jid.to_string(),
            sender_jid: "628222@s.whatsapp.net".to_string(),
            sender_name: "Bob".to_string(),
            text: "pesan kedua".to_string(),
            timestamp: 110,
            from_me: false,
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
        };
        let m3 = ChatMessage {
            id: "m3".to_string(),
            chat_jid: group_jid.to_string(),
            sender_jid: "me@s.whatsapp.net".to_string(),
            sender_name: "Me".to_string(),
            text: "balasan pertama dalam burst".to_string(),
            timestamp: 120,
            from_me: true,
            media: None,
            status: MessageStatus::Read,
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
        let m4 = ChatMessage {
            id: "m4".to_string(),
            chat_jid: group_jid.to_string(),
            sender_jid: "me@s.whatsapp.net".to_string(),
            sender_name: "Me".to_string(),
            text: "balasan kedua dalam burst".to_string(),
            timestamp: 130,
            from_me: true,
            media: None,
            status: MessageStatus::Read,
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
        for m in [m1, m2, m3, m4] {
            cache.upsert_message(m, Some(group_jid), false);
        }

        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = ChatViewState {
            last_chat_jid: Some(group_jid.to_string()),
            ..Default::default()
        };
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(620.0, 680.0));

        let mut run_msgs = |highlight_id: &str| -> Vec<egui::epaint::Shape> {
            state.jump_highlight = Some((highlight_id.to_string(), 5.0));
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(1.0),
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    let _ = render_chat_messages(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &mut avatars,
                        group_jid,
                        &mut state,
                        &cmd_tx,
                    );
                },
            );
            out.textures_delta.clear();
            let mut flat = Vec::new();
            for clipped in &out.shapes {
                push_shapes(&clipped.shape, &mut flat);
            }
            flat.into_iter().cloned().collect()
        };

        // Pass 1: highlight incoming Bob bubble ("m2") and inspect reaction pill below "m1"
        let flat1 = run_msgs("m2");
        let pill_rect = flat1
            .iter()
            .find_map(|s| match s {
                egui::epaint::Shape::Rect(r)
                    if r.fill == pal.bg_surface && r.corner_radius == CornerRadius::same(11) =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .expect("Reaction pill frame must render");

        let bob_name_bounds = flat1
            .iter()
            .find_map(|s| match s {
                egui::epaint::Shape::Text(t) if t.galley.text() == "Bob" => {
                    Some((t.pos.y, t.pos.y + t.galley.size().y))
                }
                _ => None,
            })
            .expect("Bob sender label must render");

        assert!(
            pill_rect.bottom() + 4.0 <= bob_name_bounds.0,
            "Reaction pill bottom ({}) overlapped next sender name top ({})",
            pill_rect.bottom(),
            bob_name_bounds.0
        );

        // No rectangular highlight stroke should clash with curved bubble tails.
        let has_box_stroke = flat1.iter().any(|s| matches!(
            s,
            egui::epaint::Shape::Rect(r) if r.fill == Color32::TRANSPARENT && (r.stroke.width - 2.0).abs() < 0.05
        ));
        assert!(
            !has_box_stroke,
            "Highlight must not draw rectangular stroke box around tailed bubbles"
        );

        let band_rect1 = flat1
            .iter()
            .find_map(|s| match s {
                egui::epaint::Shape::Rect(r)
                    if r.corner_radius == CornerRadius::same(10)
                        && r.rect.width() > 500.0
                        && r.stroke == Stroke::NONE =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .expect("Row spotlight band must render for highlighted incoming bubble m2");
        let bar_rect1 = flat1
            .iter()
            .find_map(|s| match s {
                egui::epaint::Shape::Rect(r)
                    if r.corner_radius == CornerRadius::same(2)
                        && (r.rect.width() - 3.0).abs() < 0.2
                        && r.stroke == Stroke::NONE =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .expect("Left side accent indicator bar must render for highlighted incoming bubble m2");
        assert!(
            bob_name_bounds.1 <= band_rect1.top() + 0.5,
            "Sender name bottom ({}) overlapped spotlight band top ({})",
            bob_name_bounds.1,
            band_rect1.top()
        );
        assert!(
            bar_rect1.left() < band_rect1.center().x,
            "Incoming message accent bar should sit on the left side ({bar_rect1:?} vs {band_rect1:?})"
        );
        let bob_avatar_left = flat1
            .iter()
            .find_map(|s| match s {
                egui::epaint::Shape::Circle(c)
                    if (c.radius - 14.0).abs() <= 0.5
                        && c.center.x < band_rect1.center().x
                        && c.center.y >= band_rect1.top() - 2.0
                        && c.center.y <= band_rect1.bottom() + 2.0 =>
                {
                    Some(c.center.x - c.radius)
                }
                _ => None,
            })
            .expect("Group sender circular avatar must render alongside highlighted bubble m2");
        assert!(
            bob_avatar_left >= bar_rect1.right() + 4.0,
            "Highlight accent bar ({bar_rect1:?}) must leave >=4px gap before sender avatar left ({bob_avatar_left})"
        );

        // Pass 2: highlight 2nd outgoing burst bubble ("m4") and confirm right-side spotlight bar
        let flat2 = run_msgs("m4");
        let band_rect2 = flat2
            .iter()
            .find_map(|s| match s {
                egui::epaint::Shape::Rect(r)
                    if r.corner_radius == CornerRadius::same(10)
                        && r.rect.width() > 500.0
                        && r.stroke == Stroke::NONE =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .expect("Row spotlight band must render for highlighted outgoing bubble m4");
        let bar_rect2 = flat2
            .iter()
            .find_map(|s| match s {
                egui::epaint::Shape::Rect(r)
                    if r.corner_radius == CornerRadius::same(2)
                        && (r.rect.width() - 3.0).abs() < 0.2
                        && r.stroke == Stroke::NONE =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .expect("Right side accent indicator bar must render for highlighted outgoing bubble m4");
        assert!(
            bar_rect2.right() > band_rect2.center().x,
            "Outgoing message accent bar should sit on the right side ({bar_rect2:?} vs {band_rect2:?})"
        );
    }

    #[test]
    fn incoming_message_triggers_smooth_entrance_and_smooth_scroll() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let jid = "6281234567890@s.whatsapp.net";
        cache.own_jid = "me@s.whatsapp.net".to_string();

        for i in 0..14 {
            let m = ChatMessage {
                id: format!("m_{i}"),
                chat_jid: jid.to_string(),
                sender_jid: jid.to_string(),
                sender_name: "Alex".to_string(),
                text: format!("Initial message #{i} with enough text to occupy vertical room"),
                timestamp: 1000 + i as i64 * 10,
                from_me: i % 2 == 1,
                media: None,
                status: MessageStatus::Read,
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
            cache.upsert_message(m, Some(jid), false);
        }

        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = ChatViewState::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(480.0, 260.0));

        // Frame 1: initial open must seed known_msg_chat without animating history
        let mut f1 = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(1.0),
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                let _ = render_chat_messages(
                    ui,
                    &c,
                    &pal,
                    &cache,
                    &mut avatars,
                    jid,
                    &mut state,
                    &cmd_tx,
                );
            },
        );
        f1.textures_delta.clear();
        assert_eq!(state.known_msg_chat.as_deref(), Some(jid));
        assert!(
            state.message_enter_times.is_empty(),
            "Initial chat history load must not animate bubbles"
        );

        // Upsert live incoming message while at bottom
        cache.upsert_message(
            ChatMessage {
                id: "m_live".to_string(),
                chat_jid: jid.to_string(),
                sender_jid: jid.to_string(),
                sender_name: "Alex".to_string(),
                text: "Live incoming message!\nSecond line to make it clearly taller.".to_string(),
                timestamp: 1200,
                from_me: false,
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
            Some(jid),
            true,
        );

        // Frame 2: live message must start entrance animation & smooth scroll
        let mut f2 = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(1.02),
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                let _ = render_chat_messages(
                    ui,
                    &c,
                    &pal,
                    &cache,
                    &mut avatars,
                    jid,
                    &mut state,
                    &cmd_tx,
                );
            },
        );
        f2.textures_delta.clear();
        assert!(
            state.message_enter_times.contains_key("m_live"),
            "Newly received message must start smooth entrance animation"
        );
        assert!(
            !state.scrolled_up,
            "Scrolled state must remain anchored near bottom on new arrival"
        );

        // Frame 3: once animation window (> 0.30s) elapses, entry is pruned cleanly
        let mut f3 = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(1.40),
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                let _ = render_chat_messages(
                    ui,
                    &c,
                    &pal,
                    &cache,
                    &mut avatars,
                    jid,
                    &mut state,
                    &cmd_tx,
                );
            },
        );
        f3.textures_delta.clear();
        assert!(
            state.message_enter_times.is_empty(),
            "Completed entrance animations must prune cleanly"
        );
    }

    #[test]
    fn sending_two_messages_with_temp_id_promotion_only_animates_newest_bubble() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let jid = "6281234567890@s.whatsapp.net";
        cache.own_jid = "me@s.whatsapp.net".to_string();

        for i in 0..6 {
            cache.upsert_message(
                ChatMessage {
                    id: format!("m_{i}"),
                    chat_jid: jid.to_string(),
                    sender_jid: jid.to_string(),
                    sender_name: "Alex".to_string(),
                    text: format!("Seed message #{i}"),
                    timestamp: 1000 + i as i64 * 10,
                    from_me: i % 2 == 1,
                    media: None,
                    status: MessageStatus::Read,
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
                Some(jid),
                false,
            );
        }

        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = ChatViewState::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(480.0, 320.0));
        let mut run_at = |time: f64, st: &mut ChatViewState, c_ref: &UiCache| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(time),
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    let _ = render_chat_messages(ui, &c, &pal, c_ref, &mut avatars, jid, st, &cmd_tx);
                },
            );
            out.textures_delta.clear();
        };

        run_at(1.0, &mut state, &cache);
        assert!(state.message_enter_times.is_empty());

        let make_out = |id: &str, ts: i64, text: &str| ChatMessage {
            id: id.to_string(),
            chat_jid: jid.to_string(),
            sender_jid: String::new(),
            sender_name: "You".to_string(),
            text: text.to_string(),
            timestamp: ts,
            from_me: true,
            media: None,
            status: MessageStatus::Sending,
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

        // Send #1 with temp ID
        cache.upsert_message(make_out("tmp_1", 1200, "Pesan pertama"), Some(jid), false);
        run_at(1.02, &mut state, &cache);
        assert_eq!(state.message_enter_times.len(), 1);
        assert_eq!(state.message_enter_times.get("tmp_1"), Some(&1.02));

        // Server ACK promotes tmp_1 -> srv_1 without restarting or losing animation
        state.rename_message_id("tmp_1", "srv_1");
        cache.replace_temp_message(jid, "tmp_1", Some("srv_1".to_string()), None);
        run_at(1.08, &mut state, &cache);
        assert_eq!(state.message_enter_times.get("srv_1"), Some(&1.02));
        assert!(state.known_msg_ids.contains("srv_1"));

        // Animation finishes cleanly
        run_at(1.50, &mut state, &cache);
        assert!(state.message_enter_times.is_empty());

        // Send #2: ONLY tmp_2 may animate, NOT srv_1 (chat -1)
        cache.upsert_message(make_out("tmp_2", 1210, "Pesan kedua"), Some(jid), false);
        run_at(2.00, &mut state, &cache);
        assert_eq!(state.message_enter_times.len(), 1);
        assert!(state.message_enter_times.contains_key("tmp_2"));
        assert!(!state.message_enter_times.contains_key("srv_1"));
    }

    #[test]
    fn voice_note_bubble_renders_imessage_waveform_and_cycles_speed_control() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let jid = "6281234567890@s.whatsapp.net";
        cache.own_jid = "me@s.whatsapp.net".to_string();

        let vn_msg = ChatMessage {
            id: "vn_imess_1".to_string(),
            chat_jid: jid.to_string(),
            sender_jid: "me@s.whatsapp.net".to_string(),
            sender_name: "You".to_string(),
            text: String::new(),
            timestamp: 1_700_000_500,
            from_me: true,
            media: Some(MediaAttachment {
                kind: MediaKind::Audio,
                filename: "voice_note.ogg".to_string(),
                mime_type: "audio/ogg; codecs=opus".to_string(),
                caption: None,
                local_path: Some(PathBuf::from("voice_note_dummy.ogg")),
                thumbnail_path: None,
                width: None,
                height: None,
                direct_path: None,
                media_key: None,
                file_sha256: None,
                file_enc_sha256: None,
                file_length: 4096,
                view_once: false,
                view_once_opened: false,
                view_once_phone_only: false,
                duration_secs: Some(14),
                video_note: false,
                gif_playback: false,
                page_count: None,
                downloading: false,
            }),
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
        };
        cache.upsert_message(vn_msg, Some(jid), false);

        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = ChatViewState {
            last_chat_jid: Some(jid.to_string()),
            ..Default::default()
        };
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(620.0, 520.0));

        let mut run_vn = |events: Vec<egui::Event>| -> Vec<egui::epaint::Shape> {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    let _ = render_chat_messages(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &mut avatars,
                        jid,
                        &mut state,
                        &cmd_tx,
                    );
                },
            );
            out.textures_delta.clear();
            let mut flat = Vec::new();
            for clipped in &out.shapes {
                push_shapes(&clipped.shape, &mut flat);
            }
            flat.into_iter().cloned().collect()
        };

        let shapes1 = run_vn(Vec::new());
        let has_legacy_aud_or_label = shapes1.iter().any(|s| match s {
            egui::epaint::Shape::Text(t) => {
                let txt = t.galley.text();
                txt == "AUD" || txt == "Voice Message"
            }
            _ => false,
        });
        assert!(
            !has_legacy_aud_or_label,
            "Voice note must use sleek iMessage layout without legacy AUD / Voice Message box"
        );

        let wf_bars = shapes1
            .iter()
            .filter(|s| match s {
                egui::epaint::Shape::Rect(r) => {
                    r.corner_radius == CornerRadius::same(2) && (r.rect.width() - 2.4).abs() < 0.2
                }
                _ => false,
            })
            .count();
        assert!(wf_bars >= 16, "Expected >= 16 waveform bars, got {wf_bars}");

        let has_dur = shapes1.iter().any(|s| match s {
            egui::epaint::Shape::Text(t) => t.galley.text() == "0:14",
            _ => false,
        });
        assert!(has_dur, "Duration readout '0:14' must render");

        let spd_center = shapes1
            .iter()
            .find_map(|s| match s {
                egui::epaint::Shape::Text(t) if t.galley.text() == "1x" => {
                    Some(t.pos + t.galley.size() * 0.5)
                }
                _ => None,
            })
            .expect("Speed pill '1x' must render");

        for pressed in [true, false] {
            let _ = run_vn(vec![
                egui::Event::PointerMoved(spd_center),
                egui::Event::PointerButton {
                    pos: spd_center,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
        }
        let shapes2 = run_vn(Vec::new());
        let has_15x = shapes2.iter().any(|s| match s {
            egui::epaint::Shape::Text(t) => t.galley.text() == "1.5x",
            _ => false,
        });
        assert!(has_15x, "Clicking '1x' speed pill should cycle to '1.5x'");
    }

    #[test]
    fn voice_recorder_composer_uses_imessage_capsule_and_proportional_timer() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let cache = UiCache::default();
        let jid = "6281234567890@s.whatsapp.net";
        let mut state = ChatViewState {
            last_chat_jid: Some(jid.to_string()),
            voice_recorder: Some(VoiceNoteRecorder::dummy_for_test(vec![
                0.2, 0.7, 0.4, 0.9, 0.5,
            ])),
            ..Default::default()
        };
        let media_dir = std::env::temp_dir();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(620.0, 120.0));
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                let _ = render_chat_composer(
                    ui,
                    &c,
                    &pal,
                    &cache,
                    &media_dir,
                    jid,
                    &mut state,
                    &cmd_tx,
                );
            },
        );
        out.textures_delta.clear();
        let mut flat = Vec::new();
        for clipped in &out.shapes {
            push_shapes(&clipped.shape, &mut flat);
        }

        let has_legacy_buttons = flat.iter().any(|s| match s {
            egui::epaint::Shape::Text(t) => {
                let txt = t.galley.text();
                txt == "Cancel" || txt == "Send"
            }
            _ => false,
        });
        assert!(
            !has_legacy_buttons,
            "Recorder should use iMessage circular discard/send icons instead of legacy text buttons"
        );

        let timer_is_proportional = flat.iter().any(|s| match s {
            egui::epaint::Shape::Text(t) => {
                t.galley.text() == "0:03"
                    && t.galley
                        .job
                        .sections
                        .iter()
                        .all(|sec| sec.format.font_id.family == egui::FontFamily::Proportional)
            }
            _ => false,
        });
        assert!(
            timer_is_proportional,
            "Recorder live timer must use Proportional font family (not Monospace/Roboto)"
        );

        let wf_bars = flat
            .iter()
            .filter(|s| match s {
                egui::epaint::Shape::Rect(r) => {
                    r.corner_radius == CornerRadius::same(2) && (r.rect.width() - 2.4).abs() < 0.2
                }
                _ => false,
            })
            .count();
        assert!(
            wf_bars >= 60,
            "Expected full-width iMessage recording waveform bars >= 60 at 620px width, got {wf_bars}"
        );
    }

    #[test]
    fn create_poll_modal_renders_modern_sheet_and_stays_flicker_free() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let cache = UiCache::default();
        let jid = "6281234567890@s.whatsapp.net";
        let mut state = ChatViewState {
            last_chat_jid: Some(jid.to_string()),
            poll_modal: Some(PollModalState::default()),
            ..Default::default()
        };
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(800.0, 600.0));

        let run_modal = |state: &mut ChatViewState,
                         events: Vec<egui::Event>,
                         time: f64|
         -> (ChatAction, Vec<egui::epaint::Shape>) {
            let mut act = ChatAction::None;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    time: Some(time),
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    act = render_composer_modals(&c, &pal, &cache, &std::env::temp_dir(), Some(jid), state);
                },
            );
            out.textures_delta.clear();
            let mut flat = Vec::new();
            for clipped in &out.shapes {
                push_shapes(&clipped.shape, &mut flat);
            }
            (act, flat.into_iter().cloned().collect())
        };

        let find_card_rect = |shapes: &[egui::epaint::Shape]| -> Rect {
            shapes
                .iter()
                .find_map(|s| match s {
                    egui::epaint::Shape::Rect(r) if r.corner_radius == CornerRadius::same(16) => {
                        Some(r.rect)
                    }
                    _ => None,
                })
                .expect("Create Poll sheet card (CornerRadius 16) must render")
        };

        let (_, s0) = run_modal(&mut state, Vec::new(), 1.00);
        let card0 = find_card_rect(&s0);
        for step in 1..=3 {
            let (_, sn) = run_modal(&mut state, Vec::new(), 1.00 + step as f64 * 0.02);
            let cardn = find_card_rect(&sn);
            assert!(
                (cardn.min.x - card0.min.x).abs() <= 0.5
                    && (cardn.min.y - card0.min.y).abs() <= 0.5
                    && (cardn.width() - card0.width()).abs() <= 0.5
                    && (cardn.height() - card0.height()).abs() <= 0.5,
                "Create Poll modal geometry oscillated/flickered between frames: frame0={card0:?} vs frame{step}={cardn:?}"
            );
        }

        // Click '+ Add option'
        let add_pos = s0
            .iter()
            .find_map(|s| match s {
                egui::epaint::Shape::Text(t) if t.galley.text() == "+ Add option" => {
                    Some(t.pos + t.galley.size() * 0.5)
                }
                _ => None,
            })
            .expect("+ Add option button must render");
        for pressed in [true, false] {
            let _ = run_modal(
                &mut state,
                vec![
                    egui::Event::PointerMoved(add_pos),
                    egui::Event::PointerButton {
                        pos: add_pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                1.20,
            );
        }
        assert_eq!(
            state.poll_modal.as_ref().expect("modal open").options.len(),
            3,
            "Clicking '+ Add option' should append a 3rd option"
        );

        // Fill question & options, then click Send Poll
        {
            let m = state.poll_modal.as_mut().unwrap();
            m.question = "Makan siang dimana?".to_string();
            m.options[0] = "Nasi Padang".to_string();
            m.options[1] = "Mie Ayam".to_string();
        }
        let (_, s_ready) = run_modal(&mut state, Vec::new(), 1.30);
        let send_pos = s_ready
            .iter()
            .find_map(|s| match s {
                egui::epaint::Shape::Text(t) if t.galley.text() == "Send Poll" => {
                    Some(t.pos + t.galley.size() * 0.5)
                }
                _ => None,
            })
            .expect("Send Poll button must render");
        let mut emitted = ChatAction::None;
        for pressed in [true, false] {
            let (act, _) = run_modal(
                &mut state,
                vec![
                    egui::Event::PointerMoved(send_pos),
                    egui::Event::PointerButton {
                        pos: send_pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                1.35,
            );
            if !matches!(act, ChatAction::None) {
                emitted = act;
            }
        }
        match emitted {
            ChatAction::CreatePoll {
                question, options, ..
            } => {
                assert_eq!(question, "Makan siang dimana?");
                assert_eq!(options, vec!["Nasi Padang".to_string(), "Mie Ayam".to_string()]);
            }
            _ => panic!("Expected ChatAction::CreatePoll on Send Poll click"),
        }
        assert!(state.poll_modal.is_none());
    }

    #[test]
    fn composer_matches_reference_layout_with_sticker_inside_and_camera_mic_outside() {
        let ctx = egui::Context::default();
        let pal = WaPalette::dark();
        let cache = UiCache::default();
        let mut state = ChatViewState::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(760.0, 240.0));
        let tmp = std::env::temp_dir();

        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                egui::Panel::bottom("test_comp_ref_layout").show(ui, |ui| {
                    let _ = render_chat_composer(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &tmp,
                        "628111@s.whatsapp.net",
                        &mut state,
                        &cmd_tx,
                    );
                });
            },
        );
        out.textures_delta.clear();

        let mut flat = Vec::new();
        for clipped in &out.shapes {
            push_shapes(&clipped.shape, &mut flat);
        }

        let capsule = flat
            .iter()
            .find_map(|s| match s {
                egui::epaint::Shape::Rect(r)
                    if r.fill == pal.bg_composer
                        && r.corner_radius == CornerRadius::same(18) =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .expect("Composer pill capsule must render");

        let accent_btn = flat
            .iter()
            .find_map(|s| match s {
                egui::epaint::Shape::Circle(c)
                    if c.fill == pal.accent && (c.radius - 18.0).abs() <= 0.5 =>
                {
                    Some(c.clone())
                }
                _ => None,
            })
            .expect("36px circular accent mic/send button must render");

        assert!(
            accent_btn.center.x > capsule.right() + 20.0,
            "Accent mic button ({}) must sit right of capsule ({}) with camera button between them",
            accent_btn.center.x,
            capsule.right()
        );
        assert!(
            (accent_btn.center.y - capsule.center().y).abs() <= 0.5,
            "Accent mic button y ({}) must align with capsule y ({})",
            accent_btn.center.y,
            capsule.center().y
        );
        assert!(
            capsule.left() >= 34.0,
            "Capsule left ({}) must leave room for left '+' button",
            capsule.left()
        );
    }

    #[test]
    fn auto_download_disabled_prevents_automatic_media_downloads_until_clicked() {
        use crate::prefs::AutoDownloadConfig;

        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let chat_jid = "6281234567890@s.whatsapp.net".to_string();
        let mut cache = UiCache::default();
        cache.prefs.auto_download = AutoDownloadConfig {
            photos: false,
            videos: false,
            audio: false,
            documents: false,
            stickers: false,
        };
        let make_media = |id: &str, kind: MediaKind, fname: &str, bytes: u64| ChatMessage {
            id: id.to_string(),
            chat_jid: chat_jid.clone(),
            sender_jid: chat_jid.clone(),
            sender_name: "Teman".to_string(),
            from_me: false,
            timestamp: 1_710_000_000,
            text: String::new(),
            media: Some(MediaAttachment {
                kind,
                mime_type: "application/octet-stream".to_string(),
                filename: fname.to_string(),
                caption: None,
                thumbnail_path: None,
                local_path: None,
                width: None,
                height: None,
                direct_path: Some("/v/test".to_string()),
                media_key: Some(vec![1; 32]),
                file_sha256: Some(vec![2; 32]),
                file_enc_sha256: Some(vec![3; 32]),
                file_length: bytes,
                view_once: false,
                view_once_opened: false,
                view_once_phone_only: false,
                duration_secs: if kind == MediaKind::Audio { Some(4) } else { None },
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
        for (id, kind, fname, bytes) in [
            ("dl_img", MediaKind::Image, "foto.jpg", 100_000),
            ("dl_vid", MediaKind::Video, "video.mp4", 400_000),
            ("dl_aud", MediaKind::Audio, "vn.ogg", 24_000),
            ("dl_doc", MediaKind::Document, "notes.pdf", 80_000),
            ("dl_stk", MediaKind::Sticker, "stk.webp", 18_000),
        ] {
            cache.upsert_message(make_media(id, kind, fname, bytes), None, false);
        }

        let mut avatars = AvatarCache::new(std::env::temp_dir().join("wa_test_autodl_off"));
        let mut state = ChatViewState::default();
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(760.0, 900.0));

        for _ in 0..2 {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    egui::CentralPanel::default().show(ui, |ui| {
                        let _ = render_chat_messages(
                            ui,
                            &c,
                            &pal,
                            &cache,
                            &mut avatars,
                            &chat_jid,
                            &mut state,
                            &cmd_tx,
                        );
                    });
                },
            );
            out.textures_delta.clear();
        }
        while let Ok(cmd) = cmd_rx.try_recv() {
            assert!(
                !matches!(cmd, UiCommand::DownloadMedia { .. }),
                "Auto-download disabled must not auto-dispatch DownloadMedia: {cmd:?}"
            );
        }

        // Enabling audio auto-download starts only the voice note download automatically
        cache.prefs.auto_download.audio = true;
        let mut out_audio = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                egui::CentralPanel::default().show(ui, |ui| {
                    let _ = render_chat_messages(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &mut avatars,
                        &chat_jid,
                        &mut state,
                        &cmd_tx,
                    );
                });
            },
        );
        out_audio.textures_delta.clear();

        let mut started_ids = Vec::new();
        while let Ok(cmd) = cmd_rx.try_recv() {
            if let UiCommand::DownloadMedia { msg_id, .. } = cmd {
                started_ids.push(msg_id);
            }
        }
        assert_eq!(started_ids, vec!["dl_aud".to_string()]);
    }

    #[test]
    fn camera_modal_renders_flicker_free_and_closes_on_escape() {
        let ctx = egui::Context::default();
        let pal = WaPalette::dark();
        let cache = UiCache::default();
        let jid = "6281234567890@s.whatsapp.net";
        let mut state = ChatViewState {
            last_chat_jid: Some(jid.to_string()),
            camera_modal: Some(CameraModalState::new_without_hardware()),
            ..Default::default()
        };
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(820.0, 620.0));
        let tmp = std::env::temp_dir();

        let run_modal = |state: &mut ChatViewState, events: Vec<egui::Event>, time: f64| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    time: Some(time),
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    let _ = render_composer_modals(&c, &pal, &cache, &tmp, Some(jid), state);
                },
            );
            out.textures_delta.clear();
            let mut flat = Vec::new();
            for clipped in &out.shapes {
                push_shapes(&clipped.shape, &mut flat);
            }
            flat.into_iter().cloned().collect::<Vec<_>>()
        };

        let extract_card = |shapes: &[egui::epaint::Shape]| -> Rect {
            shapes
                .iter()
                .find_map(|s| match s {
                    egui::epaint::Shape::Rect(r) if r.corner_radius == CornerRadius::same(16) => {
                        Some(r.rect)
                    }
                    _ => None,
                })
                .expect("Camera sheet card (CornerRadius 16) must render")
        };

        let s0 = run_modal(&mut state, Vec::new(), 1.00);
        let card0 = extract_card(&s0);
        let s1 = run_modal(&mut state, Vec::new(), 1.04);
        let card1 = extract_card(&s1);
        assert!(
            (card1.min.x - card0.min.x).abs() <= 0.5
                && (card1.min.y - card0.min.y).abs() <= 0.5
                && (card1.width() - card0.width()).abs() <= 0.5
                && (card1.height() - card0.height()).abs() <= 0.5,
            "Camera modal geometry must be flicker-free"
        );
        assert!(
            s0.iter().any(|s| matches!(
                s,
                egui::epaint::Shape::Text(t) if t.galley.text() == "Camera"
            )),
            "Camera header title must render"
        );

        let _ = run_modal(
            &mut state,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            1.08,
        );
        assert!(state.camera_modal.is_none());
    }

    #[test]
    fn chat_room_renders_ios_typing_bubble_with_avatar_and_three_dots() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let peer_jid = "6281234567890@s.whatsapp.net";
        let group_jid = "120363000999@g.us";
        let mut cache = UiCache::default();
        cache.upsert_contact(peer_jid, Some(peer_jid), None, "Lea");
        cache.upsert_chat(crate::model::ChatSummary {
            jid: group_jid.to_string(),
            name: "Group Test".to_string(),
            is_group: true,
            last_timestamp: 1_700_000_000,
            ..Default::default()
        });
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut avatars = AvatarCache::new(std::env::temp_dir());

        let mut render_typing = |target_jid: &str, entries: Vec<ActiveTypingEntry>| {
            let mut state = ChatViewState {
                active_typing: entries,
                ..Default::default()
            };
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(560.0, 420.0))),
                    ..Default::default()
                },
                |ui| {
                    let _ = render_chat_messages(
                        ui,
                        &ctx,
                        &pal,
                        &cache,
                        &mut avatars,
                        target_jid,
                        &mut state,
                        &cmd_tx,
                    );
                },
            );
            out.textures_delta.clear();
            let mut flat = Vec::new();
            for c in &out.shapes {
                push_shapes(&c.shape, &mut flat);
            }
            flat.into_iter().cloned().collect::<Vec<_>>()
        };

        let shapes_have_avatar = |shapes: &[egui::epaint::Shape]| {
            shapes.iter().any(|s| match s {
                egui::epaint::Shape::Text(t) => t.galley.text() == "L",
                egui::epaint::Shape::Circle(c) => (c.radius - 14.0).abs() <= 1.0,
                _ => false,
            })
        };

        // Personal chat (PC): no avatar on typing bubble
        let typing_shapes = render_typing(
            peer_jid,
            vec![ActiveTypingEntry {
                sender_jid: peer_jid.to_string(),
                display_name: "Lea".to_string(),
                activity: TypingActivity::Typing,
            }],
        );
        let has_typing_pill = typing_shapes.iter().any(|s| match s {
            egui::epaint::Shape::Rect(r) => {
                r.corner_radius == CornerRadius::same(18)
                    && (r.rect.width() - 60.0).abs() <= 1.0
                    && (r.rect.height() - 34.0).abs() <= 1.0
            }
            _ => false,
        });
        assert!(has_typing_pill, "Chat room must render 60x34 iOS typing bubble");

        let dot_count = typing_shapes
            .iter()
            .filter(|s| match s {
                egui::epaint::Shape::Circle(c) => c.radius >= 2.0 && c.radius <= 5.0,
                _ => false,
            })
            .count();
        assert!(dot_count >= 3, "Typing bubble must contain 3 animated dots (got {dot_count})");
        assert!(
            !shapes_have_avatar(&typing_shapes),
            "Personal chat typing bubble must NOT show a profile avatar"
        );

        let rec_shapes = render_typing(
            peer_jid,
            vec![ActiveTypingEntry {
                sender_jid: peer_jid.to_string(),
                display_name: "Lea".to_string(),
                activity: TypingActivity::RecordingAudio,
            }],
        );
        let has_rec_pill = rec_shapes.iter().any(|s| match s {
            egui::epaint::Shape::Rect(r) => {
                r.corner_radius == CornerRadius::same(18)
                    && (r.rect.width() - 78.0).abs() <= 1.0
                    && (r.rect.height() - 34.0).abs() <= 1.0
            }
            _ => false,
        });
        assert!(has_rec_pill, "Recording audio typing bubble must render 78x34 pill with mic + bars");
        assert!(
            !shapes_have_avatar(&rec_shapes),
            "Personal chat recording bubble must NOT show a profile avatar"
        );

        // Group chat: shows typer's profile avatar + name alongside typing bubble
        let grp_shapes = render_typing(
            group_jid,
            vec![ActiveTypingEntry {
                sender_jid: peer_jid.to_string(),
                display_name: "Lea".to_string(),
                activity: TypingActivity::Typing,
            }],
        );
        assert!(
            shapes_have_avatar(&grp_shapes),
            "Group chat typing row must include the typer's profile avatar"
        );
        assert!(
            grp_shapes.iter().any(|s| match s {
                egui::epaint::Shape::Text(t) => t.galley.text() == "Lea",
                _ => false,
            }),
            "Group chat typing row must display sender name"
        );
    }

    #[test]
    fn camera_modal_enter_sends_captured_photo_and_composer_enter_sends_staged_attachment() {
        let dir = std::env::temp_dir().join(format!("wa_enter_send_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let staged = dir.join("staged.png");
        let img = image::RgbaImage::from_pixel(32, 32, image::Rgba([20, 120, 220, 255]));
        img.save(&staged).expect("write test image");

        // 1. Composer with staged attachment sends on bare Enter even if input wasn't manually focused
        let ctx1 = egui::Context::default();
        let pal = WaPalette::light();
        let cache = UiCache::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut comp_state = ChatViewState {
            pending_attachments: vec![(staged.clone(), false)],
            ..Default::default()
        };
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(720.0, 420.0));
        let enter_ev = egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let mut comp_act = ChatAction::None;
        let _ = ctx1.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![enter_ev.clone()],
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                egui::Panel::bottom("test_enter_attach").show(ui, |ui| {
                    comp_act = render_chat_composer(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &dir,
                        "628111@s.whatsapp.net",
                        &mut comp_state,
                        &cmd_tx,
                    );
                });
            },
        );
        assert!(
            matches!(comp_act, ChatAction::SendFile { .. } | ChatAction::SendFiles { .. }),
            "Bare Enter must submit staged image attachment even when TextEdit was unfocused"
        );
        assert!(comp_state.pending_attachments.is_empty());

        // 2. Camera modal with captured photo sends on bare Enter
        let ctx2 = egui::Context::default();
        let mut cam = CameraModalState::new_without_hardware();
        let cimg = ColorImage::filled([16, 12], Color32::WHITE);
        let tex = ctx2.load_texture("test_cap", cimg.clone(), TextureOptions::LINEAR);
        cam.captured = Some((cimg, tex));
        cam.caption = "Halo kamera".to_string();
        let mut cam_state = ChatViewState {
            camera_modal: Some(cam),
            ..Default::default()
        };
        let mut cam_act = ChatAction::None;
        for frame_i in 0..2 {
            let events = if frame_i == 1 {
                vec![enter_ev.clone()]
            } else {
                Vec::new()
            };
            let _ = ctx2.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    cam_act = render_composer_modals(
                        ui.ctx(),
                        &pal,
                        &cache,
                        &dir,
                        Some("628111@s.whatsapp.net"),
                        &mut cam_state,
                    );
                },
            );
        }
        assert!(
            matches!(cam_act, ChatAction::SendFile { ref caption, .. } if caption == "Halo kamera"),
            "Pressing Enter in Camera modal must send captured photo with caption"
        );
        assert!(cam_state.camera_modal.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn downloading_captioned_photo_does_not_overlap_caption_text() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let chat_jid = "628222@s.whatsapp.net";
        let mut cache = UiCache::default();
        cache.messages.insert(
            chat_jid.to_string(),
            std::sync::Arc::new(vec![ChatMessage {
                id: "dl_cap_1".to_string(),
                chat_jid: chat_jid.to_string(),
                sender_jid: chat_jid.to_string(),
                sender_name: "Ana".to_string(),
                text: "Caption lines below downloading placeholder".to_string(),
                timestamp: 1_700_000_000,
                from_me: false,
                media: Some(MediaAttachment {
                    kind: MediaKind::Image,
                    filename: "poster.jpg".to_string(),
                    mime_type: "image/jpeg".to_string(),
                    caption: Some("Caption lines below downloading placeholder".to_string()),
                    local_path: None,
                    thumbnail_path: None,
                    width: Some(800),
                    height: Some(1000),
                    direct_path: Some("/v/t62/test".to_string()),
                    media_key: Some(vec![1; 32]),
                    file_sha256: Some(vec![2; 32]),
                    file_enc_sha256: Some(vec![3; 32]),
                    file_length: 238 * 1024,
                    view_once: false,
                    view_once_opened: false,
                    view_once_phone_only: false,
                    duration_secs: None,
                    video_note: false,
                    gif_playback: false,
                    page_count: None,
                    downloading: true,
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
            }]),
        );
        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = ChatViewState::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut out = egui::FullOutput::default();
        for _ in 0..2 {
            out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(620.0, 520.0))),
                    ..Default::default()
                },
                |ui| {
                    let _ = render_chat_messages(
                        ui,
                        &ctx,
                        &pal,
                        &cache,
                        &mut avatars,
                        chat_jid,
                        &mut state,
                        &cmd_tx,
                    );
                },
            );
            out.textures_delta.clear();
        }
        let mut flat = Vec::new();
        for c in &out.shapes {
            push_shapes(&c.shape, &mut flat);
        }
        let badge_y = flat
            .iter()
            .find_map(|s| match s {
                egui::epaint::Shape::Text(t) if t.galley.text().contains("Photo") && t.galley.text().contains("Downloading") => {
                    Some(t.pos.y + t.galley.size().y)
                }
                _ => None,
            })
            .expect("Downloading photo badge text must render");
        let caption_top = flat
            .iter()
            .find_map(|s| match s {
                egui::epaint::Shape::Text(t) if t.galley.text().contains("Caption lines below") => {
                    Some(t.pos.y)
                }
                _ => None,
            })
            .expect("Caption text must render");
        assert!(
            caption_top > badge_y,
            "Caption (top={caption_top}) must sit cleanly below downloading photo card (badge bottom={badge_y})"
        );
    }

    #[test]
    fn group_message_sender_click_inspects_contact_and_menu_offers_reply_privately() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let group_jid = "120363999000111222@g.us";
        let sender_jid = "628111222333@s.whatsapp.net";
        let mut cache = UiCache::default();
        cache.upsert_contact(sender_jid, Some(sender_jid), None, "Budi");
        cache.upsert_chat(crate::model::ChatSummary {
            jid: group_jid.to_string(),
            name: "Informatika".to_string(),
            is_group: true,
            ..Default::default()
        });
        cache.messages.insert(
            group_jid.to_string(),
            std::sync::Arc::new(vec![ChatMessage {
                id: "grp_msg_1".to_string(),
                chat_jid: group_jid.to_string(),
                sender_jid: sender_jid.to_string(),
                sender_name: "Budi".to_string(),
                text: "Siapa ikut rapat?".to_string(),
                timestamp: 1_700_000_000,
                from_me: false,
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
            }]),
        );
        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = ChatViewState::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(620.0, 420.0));

        let mut render_frame = |events: Vec<egui::Event>| -> (ChatAction, Vec<egui::epaint::Shape>) {
            let mut act = ChatAction::None;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    act = render_chat_messages(
                        ui,
                        &ctx,
                        &pal,
                        &cache,
                        &mut avatars,
                        group_jid,
                        &mut state,
                        &cmd_tx,
                    );
                },
            );
            out.textures_delta.clear();
            let mut flat = Vec::new();
            for c in &out.shapes {
                push_shapes(&c.shape, &mut flat);
            }
            (act, flat.into_iter().cloned().collect())
        };

        let (_, s0) = render_frame(Vec::new());
        let name_center = s0
            .iter()
            .find_map(|s| match s {
                egui::epaint::Shape::Text(t) if t.galley.text() == "Budi" => {
                    let sz = t.galley.size();
                    Some(pos2(t.pos.x + sz.x * 0.5, t.pos.y + sz.y * 0.5))
                }
                _ => None,
            })
            .expect("Group sender name 'Budi' must render");
        let bubble_text_pos = s0
            .iter()
            .find_map(|s| match s {
                egui::epaint::Shape::Text(t) if t.galley.text().contains("Siapa ikut rapat") => {
                    Some(t.pos)
                }
                _ => None,
            })
            .expect("Group message text must render");

        // Left-click sender name -> InspectContact
        let (_, _) = render_frame(vec![
            egui::Event::PointerMoved(name_center),
            egui::Event::PointerButton {
                pos: name_center,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        let (click_act, _) = render_frame(vec![egui::Event::PointerButton {
            pos: name_center,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        assert!(
            matches!(
                click_act,
                ChatAction::InspectContact { ref jid, .. } if jid == sender_jid
            ),
            "Clicking group sender name must emit ChatAction::InspectContact"
        );

        // Right-click message bubble -> offers Reply Privately & Contact Info
        let click_pos = pos2(bubble_text_pos.x + 8.0, bubble_text_pos.y + 4.0);
        let (_, _) = render_frame(vec![
            egui::Event::PointerMoved(click_pos),
            egui::Event::PointerButton {
                pos: click_pos,
                button: egui::PointerButton::Secondary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        let (_, _) = render_frame(vec![
            egui::Event::PointerMoved(click_pos),
            egui::Event::PointerButton {
                pos: click_pos,
                button: egui::PointerButton::Secondary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        let (_, menu_shapes) = render_frame(vec![egui::Event::PointerMoved(click_pos)]);
        let texts: Vec<String> = menu_shapes
            .iter()
            .filter_map(|s| match s {
                egui::epaint::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect();
        assert!(
            texts.iter().any(|t| t == "Reply Privately"),
            "Group message context menu must offer 'Reply Privately': {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t == "Contact Info"),
            "Group message context menu must offer 'Contact Info': {texts:?}"
        );
    }

    #[test]
    fn large_unread_group_virtualizes_offscreen_rows_and_preserves_scroll_position() {
        let ctx = egui::Context::default();
        ctx.options_mut(|o| {
            o.max_passes = std::num::NonZeroUsize::new(3).unwrap();
        });
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let group_jid = "120363999000111222@g.us";
        cache.upsert_chat(crate::model::ChatSummary {
            jid: group_jid.to_string(),
            name: "Alumni Angkatan".to_string(),
            is_group: true,
            last_timestamp: 1_700_300_000,
            unread_count: 250,
            ..Default::default()
        });

        let mut msgs = Vec::with_capacity(300);
        for i in 0..300usize {
            let sender_idx = i % 24;
            let s_jid = format!("628111000{:02}@s.whatsapp.net", sender_idx);
            let s_name = format!("Anggota {sender_idx}");
            cache.contacts.insert(s_jid.clone(), s_name.clone());
            msgs.push(ChatMessage {
                id: format!("grp_virt_{i}"),
                chat_jid: group_jid.to_string(),
                sender_jid: s_jid,
                sender_name: s_name,
                text: format!("Pesan panjang ke-{i}: update kegiatan kumpul dan agenda minggu ini."),
                timestamp: 1_700_000_000 + (i as i64) * 600,
                from_me: false,
                media: None,
                status: MessageStatus::Delivered,
                quoted_preview: if i > 5 && i % 9 == 0 {
                    Some(format!("Pesan panjang ke-{}", i - 1))
                } else {
                    None
                },
                quoted_msg_id: if i > 5 && i % 9 == 0 {
                    Some(format!("grp_virt_{}", i - 1))
                } else {
                    None
                },
                reactions: Vec::new(),
                receipts: Vec::new(),
                edited: false,
                deleted: false,
                starred: false,
                forwarding_score: 0,
                poll: None,
                contacts: Vec::new(),
            });
        }
        cache.messages.insert(group_jid.to_string(), std::sync::Arc::new(msgs));

        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = ChatViewState::default();
        state.unread_divider = Some((group_jid.to_string(), 250));
        state.request_scroll_unread();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(620.0, 560.0));

        let mut render_once = |st: &mut ChatViewState| -> Vec<String> {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    egui::CentralPanel::default().show(ui, |ui| {
                        let _ = render_chat_messages(
                            ui,
                            &c,
                            &pal,
                            &cache,
                            &mut avatars,
                            group_jid,
                            st,
                            &cmd_tx,
                        );
                    });
                },
            );
            out.textures_delta.clear();
            let mut flat = Vec::new();
            for clipped in &out.shapes {
                push_shapes(&clipped.shape, &mut flat);
            }
            flat.into_iter()
                .filter_map(|s| match s {
                    egui::epaint::Shape::Text(t) => Some(t.galley.text().to_string()),
                    _ => None,
                })
                .collect()
        };

        let mut texts = render_once(&mut state);
        for _ in 0..3 {
            texts = render_once(&mut state);
        }

        assert!(
            state.visible_msg_limit >= 266,
            "Opening group with 250 unreads should include all unread messages plus context"
        );
        assert!(
            state.row_heights.len() < 90,
            "Off-screen messages in 300-msg group must be virtualized (measured={})",
            state.row_heights.len()
        );
        assert!(
            texts.iter().any(|t| t == "250 unread messages"),
            "Unread divider badge must render and align in viewport: {:?}",
            texts.iter().take(12).collect::<Vec<_>>()
        );

        state.request_scroll_bottom();
        for _ in 0..3 {
            texts = render_once(&mut state);
        }
        assert!(
            texts.iter().any(|t| t.contains("Pesan panjang ke-299")),
            "Scrolling to bottom of large virtualized group must render newest message"
        );
    }

    #[test]
    fn clicking_header_search_immediately_focuses_search_input_for_typing() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let chat_jid = "6281111111111@s.whatsapp.net";
        cache.chats.insert(
            chat_jid.to_string(),
            crate::model::ChatSummary {
                jid: chat_jid.to_string(),
                name: "Budi".to_string(),
                is_group: false,
                last_timestamp: 1_700_000_000,
                ..Default::default()
            },
        );
        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut state = ChatViewState::default();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(820.0, 620.0));

        let hdr_margin = egui::Margin::symmetric(14, 8);
        let mut run_header = |events: Vec<egui::Event>, time: f64, st: &mut ChatViewState| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    let exact_h = estimate_chat_header_exact_height(
                        &c,
                        st.show_search,
                        ui.available_width(),
                        false,
                        hdr_margin,
                    );
                    egui::Panel::top("test_hdr_focus")
                        .resizable(false)
                        .exact_size(exact_h)
                        .frame(
                            egui::Frame::new()
                                .fill(pal.bg_header)
                                .inner_margin(hdr_margin),
                        )
                        .show(ui, |ui| {
                            let _ = render_chat_header(
                                ui,
                                &c,
                                &pal,
                                &cache,
                                &mut avatars,
                                chat_jid,
                                None,
                                None,
                                st,
                                &cmd_tx,
                            );
                        });
                    egui::CentralPanel::default().show(ui, |_| {});
                },
            );
            out.textures_delta.clear();
            out
        };
        let _ = run_header(Vec::new(), 0.01, &mut state);
        let out = run_header(Vec::new(), 0.03, &mut state);
        let mut centers = Vec::new();
        for clipped in &out.shapes {
            fn find_search_icon_circle(s: &egui::epaint::Shape, acc: &mut Vec<egui::Pos2>) {
                match s {
                    egui::epaint::Shape::Vec(v) => {
                        for x in v {
                            find_search_icon_circle(x, acc);
                        }
                    }
                    egui::epaint::Shape::Circle(c) if (c.radius - 17.0).abs() <= 1.5 => {
                        if !acc.iter().any(|p| p.distance(c.center) < 3.0) {
                            acc.push(c.center);
                        }
                    }
                    _ => {}
                }
            }
            find_search_icon_circle(&clipped.shape, &mut centers);
        }
        // Wide header buttons left-to-right: Search (left) | Call, Video, Info (right; 34px circles)
        centers.sort_by(|a, b| a.x.total_cmp(&b.x));
        assert_eq!(
            centers.len(),
            4,
            "Wide chat header must render 4 circle buttons (Search on left; Call, Video, Info on right), got {centers:?}"
        );
        let pos = centers[0];

        // Click Search button (press + release) WITHOUT ever clicking inside the search box
        let _ = run_header(
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            0.05,
            &mut state,
        );
        let _ = run_header(
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            0.08,
            &mut state,
        );
        assert!(state.show_search, "Clicking Search button should open in-chat search");

        // Advance time so the floating search bar Area finishes its animation/sizing pass
        let _ = run_header(Vec::new(), 0.14, &mut state);
        let _ = run_header(Vec::new(), 0.25, &mut state);

        // User starts typing right away without clicking inside the TextEdit
        let _ = run_header(vec![egui::Event::Text("halo".to_string())], 0.30, &mut state);
        assert_eq!(
            state.search_query, "halo",
            "Clicking Search must immediately focus wa_inchat_search_input so typing works right away"
        );
    }

    #[test]
    fn wide_chat_header_places_search_left_and_call_vc_info_right_without_pin_or_compose() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let chat_jid = "6281111111111@s.whatsapp.net";
        cache.chats.insert(
            chat_jid.to_string(),
            crate::model::ChatSummary {
                jid: chat_jid.to_string(),
                name: "Budi".to_string(),
                is_group: false,
                last_timestamp: 1_700_000_000,
                ..Default::default()
            },
        );
        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut state = ChatViewState::default();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(820.0, 620.0));
        let hdr_margin = egui::Margin::symmetric(14, 8);

        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                let exact_h = estimate_chat_header_exact_height(
                    &c,
                    false,
                    ui.available_width(),
                    false,
                    hdr_margin,
                );
                egui::Panel::top("test_hdr_layout")
                    .resizable(false)
                    .exact_size(exact_h)
                    .frame(egui::Frame::new().fill(pal.bg_header).inner_margin(hdr_margin))
                    .show(ui, |ui| {
                        let _ = render_chat_header(
                            ui,
                            &c,
                            &pal,
                            &cache,
                            &mut avatars,
                            chat_jid,
                            None,
                            None,
                            &mut state,
                            &cmd_tx,
                        );
                    });
                egui::CentralPanel::default().show(ui, |_| {});
            },
        );
        out.textures_delta.clear();

        fn collect_circles(s: &egui::epaint::Shape, acc: &mut Vec<egui::Pos2>) {
            match s {
                egui::epaint::Shape::Vec(v) => {
                    for x in v {
                        collect_circles(x, acc);
                    }
                }
                egui::epaint::Shape::Circle(c) if (c.radius - 17.0).abs() <= 1.5 => {
                    if !acc.iter().any(|p| p.distance(c.center) < 3.0) {
                        acc.push(c.center);
                    }
                }
                _ => {}
            }
        }
        let mut centers = Vec::new();
        for clipped in &out.shapes {
            collect_circles(&clipped.shape, &mut centers);
        }
        centers.sort_by(|a, b| a.x.total_cmp(&b.x));
        assert_eq!(centers.len(), 4, "Expected exactly 4 header buttons (Search; Call, VC, Info), got {centers:?}");
        let mid_x = screen.center().x;
        assert!(centers[0].x < mid_x, "Leftmost button (Search) must be on the left side: {centers:?}");
        assert!(centers[1].x > mid_x && centers[2].x > centers[1].x && centers[3].x > centers[2].x,
            "Call, Video Call, and Info buttons must be ordered left-to-right on the right side: {centers:?}");
    }

    #[test]
    fn custom_bubble_style_renders_ladybug_and_mascot_bubbles_without_shifting_layout() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let peer_jid = "6281234567890@s.whatsapp.net";

        for style in [
            crate::prefs::BubbleStyle::CharcoalCat,
            crate::prefs::BubbleStyle::BoneSkull,
            crate::prefs::BubbleStyle::Ladybug,
        ] {
            let mut cache = UiCache::default();
            cache.prefs.bubble_style = style;
            cache.upsert_chat(crate::model::ChatSummary {
                jid: peer_jid.to_string(),
                name: "Budi".to_string(),
                last_timestamp: 1_700_000_002,
                ..Default::default()
            });
            cache.upsert_message(
                ChatMessage {
                    id: "in_1".to_string(),
                    chat_jid: peer_jid.to_string(),
                    sender_jid: peer_jid.to_string(),
                    sender_name: "Budi".to_string(),
                    text: "Halo!".to_string(),
                    timestamp: 1_700_000_001,
                    from_me: false,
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
                None,
                false,
            );
            cache.upsert_message(
                ChatMessage {
                    id: "out_1".to_string(),
                    chat_jid: peer_jid.to_string(),
                    sender_jid: String::new(),
                    sender_name: String::new(),
                    text: "Keren nih custom bubble!".to_string(),
                    timestamp: 1_700_000_002,
                    from_me: true,
                    media: None,
                    status: MessageStatus::Read,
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
                None,
                false,
            );
            let mut avatars = AvatarCache::new(std::env::temp_dir());
            let mut state = ChatViewState::default();
            let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
            let out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(620.0, 480.0))),
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    let _ = render_chat_messages(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &mut avatars,
                        peer_jid,
                        &mut state,
                        &cmd_tx,
                    );
                },
            );
            let mut flat = Vec::new();
            for clipped in &out.shapes {
                push_shapes(&clipped.shape, &mut flat);
            }
            let expected_out_bg =
                crate::ui::bubble_style::resolve_bubble_visual(style, &pal, true).bg;
            let expected_in_bg =
                crate::ui::bubble_style::resolve_bubble_visual(style, &pal, false).bg;
            assert!(
                flat.iter().any(|s| matches!(s, egui::epaint::Shape::Rect(r) if r.fill == expected_out_bg)),
                "Expected outgoing custom fill for {:?}",
                style
            );
            assert!(
                flat.iter().any(|s| matches!(s, egui::epaint::Shape::Rect(r) if r.fill == expected_in_bg)),
                "Expected incoming custom fill for {:?}",
                style
            );
        }
    }

    #[test]
    fn reaction_pill_tooltip_and_modal_display_reactor_names_and_filter_tabs() {
        let mut cache = UiCache::default();
        cache.own_jid = "628000000000@s.whatsapp.net".to_string();
        let alice_pn = "628111222333@s.whatsapp.net";
        cache
            .contacts
            .insert(alice_pn.to_string(), "Alice - CS '23 - Guild".to_string());
        let peer_lid = "998877665544@lid";
        let peer_pn = "628555666777@s.whatsapp.net";
        cache.upsert_lid_mapping(peer_lid, peer_pn);
        cache.contacts.insert(peer_pn.to_string(), "Rafi".to_string());

        let group_jid = "12036300999@g.us";
        let reactions = vec![
            (alice_pn.to_string(), "\u{2764}\u{FE0F}".to_string()),
            (cache.own_jid.clone(), "\u{2764}\u{FE0F}".to_string()),
            (peer_lid.to_string(), "\u{1F602}".to_string()),
        ];

        let tip = format_reaction_hover_tooltip(&cache, &reactions);
        assert!(tip.contains("You"));
        assert!(tip.contains("Alice - CS '23 - Guild"));
        assert!(tip.contains("Rafi"));
        assert!(tip.contains("Click to view details"));

        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut state = ChatViewState {
            reaction_details_modal: Some(ReactionDetailsModal {
                chat_jid: group_jid.to_string(),
                msg_id: "m_react_1".to_string(),
                msg_sender_jid: alice_pn.to_string(),
                msg_from_me: false,
                is_album: true,
                reactions,
                selected_emoji: None,
            }),
            ..Default::default()
        };

        let mut out = egui::FullOutput::default();
        for _ in 0..3 {
            out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(620.0, 480.0))),
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    let act = render_reaction_details_modal(
                        &c,
                        &pal,
                        &cache,
                        &mut avatars,
                        &mut state,
                        &cmd_tx,
                    );
                    assert!(matches!(act, ChatAction::None));
                },
            );
        }
        let mut flat = Vec::new();
        for clipped in &out.shapes {
            push_shapes(&clipped.shape, &mut flat);
        }
        let texts: Vec<String> = flat
            .iter()
            .filter_map(|s| match s {
                egui::epaint::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect();
        assert!(
            texts.iter().any(|t| t == "Reactions"),
            "Modal title missing: {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t == "All 3"),
            "All tab missing: {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t.contains("You")),
            "Self row missing: {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t.contains("Click to remove")),
            "Self hint missing: {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t.contains("Alice")),
            "Contact reactor name missing: {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t.contains("Rafi")),
            "LID reactor name missing: {texts:?}"
        );

        let you_pos = flat
            .iter()
            .find_map(|s| match s {
                egui::epaint::Shape::Text(t) if t.galley.text() == "You" => {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("You galley pos");
        let click_action = std::cell::RefCell::new(None);
        for phase in [true, false] {
            let events = vec![egui::Event::PointerButton {
                pos: you_pos,
                button: egui::PointerButton::Primary,
                pressed: phase,
                modifiers: egui::Modifiers::NONE,
            }];
            let _ = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(620.0, 480.0))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    let act = render_reaction_details_modal(
                        &c,
                        &pal,
                        &cache,
                        &mut avatars,
                        &mut state,
                        &cmd_tx,
                    );
                    if !matches!(act, ChatAction::None) {
                        *click_action.borrow_mut() = Some(act);
                    }
                },
            );
        }
        assert!(
            matches!(
                click_action.into_inner(),
                Some(ChatAction::SendReaction { ref emoji, .. }) if emoji.is_empty()
            ),
            "Clicking own reaction row must emit empty-emoji SendReaction to remove reaction"
        );
    }

    #[test]
    fn chat_header_never_renders_typing_subtitle_even_when_passed() {
        let mut cache = UiCache::default();
        let gjid = "120363999@g.us";
        cache.upsert_chat(crate::model::ChatSummary {
            jid: gjid.to_string(),
            name: "CS '23".to_string(),
            is_group: true,
            last_timestamp: 100,
            participants: vec![
                crate::model::GroupMember {
                    jid: "6281@s.whatsapp.net".to_string(),
                    phone_jid: None,
                    is_admin: true,
                    is_superadmin: false,
                },
                crate::model::GroupMember {
                    jid: "6282@s.whatsapp.net".to_string(),
                    phone_jid: None,
                    is_admin: false,
                    is_superadmin: false,
                },
                crate::model::GroupMember {
                    jid: "6283@s.whatsapp.net".to_string(),
                    phone_jid: None,
                    is_admin: false,
                    is_superadmin: false,
                },
            ],
            ..Default::default()
        });

        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = ChatViewState::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();

        let out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(620.0, 120.0))),
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                let _ = render_chat_header_with_layout(
                    ui,
                    &c,
                    &pal,
                    &cache,
                    &mut avatars,
                    gjid,
                    Some("Alice is typing..."),
                    None,
                    &mut state,
                    &cmd_tx,
                    false,
                    false,
                );
            },
        );
        let mut flat = Vec::new();
        for clipped in &out.shapes {
            push_shapes(&clipped.shape, &mut flat);
        }
        let texts: Vec<String> = flat
            .iter()
            .filter_map(|s| match s {
                egui::epaint::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect();
        assert!(
            texts.iter().any(|t| t == "3 members"),
            "Expected member count subtitle instead of typing: {texts:?}"
        );
        assert!(
            !texts.iter().any(|t| t.contains("is typing")),
            "Chat header must not show typing text: {texts:?}"
        );
    }

    #[test]
    fn typing_bubble_exits_smoothly_when_typing_stops() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let peer_jid = "6281234567890@s.whatsapp.net";
        let mut cache = UiCache::default();
        cache.upsert_contact(peer_jid, Some(peer_jid), None, "Lea");
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = ChatViewState {
            active_typing: vec![ActiveTypingEntry {
                sender_jid: peer_jid.to_string(),
                display_name: "Lea".to_string(),
                activity: TypingActivity::Typing,
            }],
            ..Default::default()
        };

        let mut step_at = |t_secs: f64, st: &mut ChatViewState| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    time: Some(t_secs),
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(560.0, 420.0))),
                    ..Default::default()
                },
                |ui| {
                    let _ = render_chat_messages(
                        ui,
                        &ctx,
                        &pal,
                        &cache,
                        &mut avatars,
                        peer_jid,
                        st,
                        &cmd_tx,
                    );
                },
            );
            out.textures_delta.clear();
            let mut flat = Vec::new();
            for c in &out.shapes {
                push_shapes(&c.shape, &mut flat);
            }
            flat.into_iter().cloned().collect::<Vec<_>>()
        };

        // Frame 1: active typing renders full 60x34 pill and caches last_typing_entries
        let f1 = step_at(1.00, &mut state);
        assert!(state.last_typing_entries.is_some());
        assert!(f1.iter().any(|s| match s {
            egui::epaint::Shape::Rect(r) => {
                (r.rect.width() - 60.0).abs() <= 1.0 && (r.rect.height() - 34.0).abs() <= 1.0
            }
            _ => false,
        }));

        // Typing stops: frame at t=1.08 (80ms into 240ms exit) must still animate smoothly mid-collapse
        state.active_typing.clear();
        let f2 = step_at(1.08, &mut state);
        assert!(
            state.last_typing_entries.is_some(),
            "Typing entries should stay alive during 240ms exit ease"
        );
        let has_collapsing_pill = f2.iter().any(|s| match s {
            egui::epaint::Shape::Rect(r) => {
                r.rect.width() >= 54.0 && r.rect.width() < 59.9 && r.rect.height() >= 30.0
            }
            _ => false,
        });
        assert!(
            has_collapsing_pill,
            "Mid-exit frame must render scaled collapsing typing pill"
        );

        // Frame at t=1.50 (well past 240ms) finishes exit and cleans up state
        let f3 = step_at(1.50, &mut state);
        assert!(
            state.last_typing_entries.is_none(),
            "Exiting typing entries must clear once collapse reaches zero"
        );
        assert!(
            !f3.iter().any(|s| matches!(
                s,
                egui::epaint::Shape::Rect(r) if r.corner_radius == CornerRadius::same(18) && r.rect.width() < 80.0
            )),
            "Completed exit frame must not draw typing pill"
        );
    }

    #[test]
    fn group_typing_bubble_and_avatar_are_never_clipped_at_bottom() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let group_jid = "120363000999@g.us";
        let sender_jid = "6281234567890@s.whatsapp.net";
        let mut cache = UiCache::default();
        cache.prefs.bubble_style = crate::prefs::BubbleStyle::Ladybug;
        cache.upsert_contact(sender_jid, Some(sender_jid), None, "Dana");
        cache.upsert_chat(crate::model::ChatSummary {
            jid: group_jid.to_string(),
            name: "Group Test".to_string(),
            is_group: true,
            last_timestamp: 1_700_000_000,
            ..Default::default()
        });
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = ChatViewState {
            active_typing: vec![ActiveTypingEntry {
                sender_jid: sender_jid.to_string(),
                display_name: "Dana".to_string(),
                activity: TypingActivity::Typing,
            }],
            ..Default::default()
        };

        let out = ctx.run_ui(
            egui::RawInput {
                time: Some(1.00),
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(560.0, 420.0))),
                ..Default::default()
            },
            |ui| {
                let _ = render_chat_messages(
                    ui,
                    &ctx,
                    &pal,
                    &cache,
                    &mut avatars,
                    group_jid,
                    &mut state,
                    &cmd_tx,
                );
            },
        );

        let mut pill_checked = false;
        let mut avatar_checked = false;
        for clipped in &out.shapes {
            let mut flat = Vec::new();
            push_shapes(&clipped.shape, &mut flat);
            for s in flat {
                match s {
                    egui::epaint::Shape::Rect(r)
                        if r.corner_radius == CornerRadius::same(17)
                            && (59.0..=64.0).contains(&r.rect.width())
                            && (33.0..=38.0).contains(&r.rect.height()) =>
                    {
                        pill_checked = true;
                        assert!(
                            r.rect.top() - 1.0 >= clipped.clip_rect.top(),
                            "Typing pill top {:?} clipped by {:?}",
                            r.rect,
                            clipped.clip_rect
                        );
                        assert!(
                            r.rect.bottom() + 1.5 <= clipped.clip_rect.bottom(),
                            "Typing pill bottom {:?} clipped by {:?}",
                            r.rect,
                            clipped.clip_rect
                        );
                    }
                    egui::epaint::Shape::Circle(c) if (c.radius - 14.0).abs() <= 1.0 => {
                        avatar_checked = true;
                        assert!(
                            c.center.y + c.radius + 1.0 <= clipped.clip_rect.bottom(),
                            "Group typing avatar bottom {} clipped by {:?}",
                            c.center.y + c.radius,
                            clipped.clip_rect
                        );
                    }
                    _ => {}
                }
            }
        }
        assert!(pill_checked, "Expected to find active group typing pill");
        assert!(avatar_checked, "Expected to find active group typing avatar");
    }

    #[test]
    fn group_custom_bubble_mascot_never_overlaps_sender_name() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let group_jid = "120363000999@g.us";
        let sender_jid = "6281234567890@s.whatsapp.net";
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();

        for style in crate::prefs::BubbleStyle::ALL {
            let mut cache = UiCache::default();
            cache.prefs.bubble_style = style;
            cache.upsert_contact(sender_jid, Some(sender_jid), None, "Dana - CS '24");
            cache.upsert_chat(crate::model::ChatSummary {
                jid: group_jid.to_string(),
                name: "CS Group".to_string(),
                is_group: true,
                last_timestamp: 1_700_000_000,
                ..Default::default()
            });
            cache.upsert_message(
                ChatMessage {
                    id: "m_short".to_string(),
                    chat_jid: group_jid.to_string(),
                    sender_jid: sender_jid.to_string(),
                    sender_name: "Dana - CS '24".to_string(),
                    text: "apasij".to_string(),
                    timestamp: 1_700_000_000,
                    from_me: false,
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
                Some(group_jid),
                false,
            );
            let mut avatars = AvatarCache::new(std::env::temp_dir());
            let mut state = ChatViewState::default();
            let out = ctx.run_ui(
                egui::RawInput {
                    time: Some(1.00),
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(560.0, 420.0))),
                    ..Default::default()
                },
                |ui| {
                    let _ = render_chat_messages(
                        ui,
                        &ctx,
                        &pal,
                        &cache,
                        &mut avatars,
                        group_jid,
                        &mut state,
                        &cmd_tx,
                    );
                },
            );
            let mut flat = Vec::new();
            for c in &out.shapes {
                push_shapes(&c.shape, &mut flat);
            }
            let sender_bottom = flat
                .iter()
                .find_map(|s| match s {
                    egui::epaint::Shape::Text(t)
                        if t.galley.text().contains("Dana - CS") =>
                    {
                        Some(t.pos.y + t.galley.size().y)
                    }
                    _ => None,
                })
                .expect("sender label must render");
            let expected_bg =
                crate::ui::bubble_style::resolve_bubble_visual(style, &pal, false).bg;
            let bubble_top = flat
                .iter()
                .find_map(|s| match s {
                    egui::epaint::Shape::Rect(r)
                        if r.fill == expected_bg && r.rect.height() >= 28.0 =>
                    {
                        Some(r.rect.top())
                    }
                    _ => None,
                })
                .expect("message bubble must render");
            let short_gap = bubble_top - sender_bottom;
            assert!(
                (1.5..=5.5).contains(&short_gap),
                "{style:?} short bubble top ({bubble_top:.1}) gap to sender bottom ({sender_bottom:.1}) was {short_gap:.1} (expected uniform 1.5..=5.5)"
            );
        }
    }

    #[test]
    fn group_sender_name_stays_tight_above_wide_custom_bubbles() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let group_jid = "120363000999@g.us";
        let sender_jid = "6281234567890@s.whatsapp.net";
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();

        for style in crate::prefs::BubbleStyle::ALL {
            let mut gaps = Vec::new();
            for (msg_id, text) in [
                ("m_short", "p"),
                ("m_wide", "Halo semuanya, nanti jam 7 kita kumpul dulu ya"),
            ] {
                let mut cache = UiCache::default();
                cache.prefs.bubble_style = style;
                cache.upsert_contact(sender_jid, Some(sender_jid), None, "Bob - CS '25");
                cache.upsert_chat(crate::model::ChatSummary {
                    jid: group_jid.to_string(),
                    name: "CS Group".to_string(),
                    is_group: true,
                    last_timestamp: 1_700_000_000,
                    ..Default::default()
                });
                cache.upsert_message(
                    ChatMessage {
                        id: msg_id.to_string(),
                        chat_jid: group_jid.to_string(),
                        sender_jid: sender_jid.to_string(),
                        sender_name: "Bob - CS '25".to_string(),
                        text: text.to_string(),
                        timestamp: 1_700_000_000,
                        from_me: false,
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
                    Some(group_jid),
                    false,
                );
                let mut avatars = AvatarCache::new(std::env::temp_dir());
                let mut state = ChatViewState::default();
                let out = ctx.run_ui(
                    egui::RawInput {
                        time: Some(1.00),
                        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(620.0, 420.0))),
                        ..Default::default()
                    },
                    |ui| {
                        let _ = render_chat_messages(
                            ui,
                            &ctx,
                            &pal,
                            &cache,
                            &mut avatars,
                            group_jid,
                            &mut state,
                            &cmd_tx,
                        );
                    },
                );
                let mut flat = Vec::new();
                for c in &out.shapes {
                    push_shapes(&c.shape, &mut flat);
                }
                let sender_bottom = flat
                    .iter()
                    .find_map(|s| match s {
                        egui::epaint::Shape::Text(t) if t.galley.text().contains("Bob") => {
                            Some(t.pos.y + t.galley.size().y)
                        }
                        _ => None,
                    })
                    .expect("sender label must render");
                let expected_bg =
                    crate::ui::bubble_style::resolve_bubble_visual(style, &pal, false).bg;
                let bubble_top = flat
                    .iter()
                    .find_map(|s| match s {
                        egui::epaint::Shape::Rect(r)
                            if r.fill == expected_bg && r.rect.height() >= 28.0 =>
                        {
                            Some(r.rect.top())
                        }
                        _ => None,
                    })
                    .expect("message bubble must render");
                let gap = bubble_top - sender_bottom;
                assert!(
                    (1.5..=5.5).contains(&gap),
                    "{style:?} {msg_id} bubble top ({bubble_top:.1}) gap to sender bottom ({sender_bottom:.1}) was {gap:.1}"
                );
                gaps.push(gap);
            }
            assert!(
                (gaps[0] - gaps[1]).abs() <= 0.5,
                "{style:?} short vs wide gap must match closely: short={:.2}, wide={:.2}",
                gaps[0],
                gaps[1]
            );
        }
    }

    #[test]
    fn composer_view_once_toggle_targets_single_photo_video_and_resets_on_send() {
        let dir = std::env::temp_dir().join(format!(
            "cinder_vo_composer_{}_{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let photo_path = dir.join("pic.png");
        let vid_path = dir.join("clip.mp4");
        let gif_path = dir.join("anim.gif");
        let doc_path = dir.join("notes.pdf");
        let img = image::RgbaImage::from_pixel(4, 4, image::Rgba([255, 0, 0, 255]));
        img.save(&photo_path).unwrap();
        std::fs::write(&vid_path, b"mp4").unwrap();
        std::fs::write(&gif_path, b"gif").unwrap();
        std::fs::write(&doc_path, b"pdf").unwrap();

        assert!(is_view_once_eligible_file(&photo_path));
        assert!(is_view_once_eligible_file(&vid_path));
        assert!(!is_view_once_eligible_file(&gif_path));
        assert!(!is_view_once_eligible_file(&doc_path));

        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let cache = UiCache::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut state = ChatViewState::default();
        state.pending_attachments.push((photo_path.clone(), false));
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(620.0, 200.0));

        let render_comp = |events: Vec<egui::Event>, st: &mut ChatViewState| -> (ChatAction, Option<Rect>) {
            let mut act = ChatAction::None;
            let out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    egui::Panel::bottom("vo_comp").show(ui, |ui| {
                        act = render_chat_composer(
                            ui,
                            &c,
                            &pal,
                            &cache,
                            &dir,
                            "628111@s.whatsapp.net",
                            st,
                            &cmd_tx,
                        );
                    });
                },
            );
            let mut flat = Vec::new();
            for c in &out.shapes {
                push_shapes(&c.shape, &mut flat);
            }
            let vo_rect = flat.into_iter().find_map(|s| match s {
                egui::epaint::Shape::Text(t) if t.galley.text() == "View once" => {
                    Some(t.galley.rect.translate(t.pos.to_vec2()))
                }
                _ => None,
            });
            (act, vo_rect)
        };

        let mut vo_label_rect = None;
        for _ in 0..2 {
            vo_label_rect = render_comp(Vec::new(), &mut state).1;
        }
        let click_pos = vo_label_rect.expect("View once toggle must render for photo").center();
        render_comp(
            vec![
                egui::Event::PointerMoved(click_pos),
                egui::Event::PointerButton {
                    pos: click_pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            &mut state,
        );
        render_comp(
            vec![
                egui::Event::PointerMoved(click_pos),
                egui::Event::PointerButton {
                    pos: click_pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            &mut state,
        );
        assert!(state.pending_attachment_view_once);

        let (send_act, _) = render_comp(
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            &mut state,
        );
        assert!(
            matches!(send_act, ChatAction::SendFile { view_once: true, .. }),
            "SendFile must carry view_once=true when View once toggle is active"
        );
        assert!(!state.pending_attachment_view_once);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_earlier_messages_keeps_viewport_anchored_and_allows_upward_scroll() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let chat_jid = "628555000111@s.whatsapp.net";
        let mut cache = UiCache::default();
        cache.upsert_chat(crate::model::ChatSummary {
            jid: chat_jid.to_string(),
            name: "LoadMore Test".to_string(),
            is_group: false,
            last_timestamp: 1_700_002_000,
            ..Default::default()
        });
        let msgs: Vec<ChatMessage> = (0..180)
            .map(|i| ChatMessage {
                id: format!("lm_{i:03}"),
                chat_jid: chat_jid.to_string(),
                sender_jid: chat_jid.to_string(),
                sender_name: "Teman".to_string(),
                text: format!("Pesan lama ke-{i:03}"),
                timestamp: 1_700_000_000 + (i as i64) * 60,
                from_me: i % 2 == 1,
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
            })
            .collect();
        cache
            .messages
            .insert(chat_jid.to_string(), std::sync::Arc::new(msgs));

        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = ChatViewState::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(580.0, 420.0));

        let mut render_frame = |events: Vec<egui::Event>, st: &mut ChatViewState| -> Vec<(String, Rect)> {
            let out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let _ = render_chat_messages(
                        ui,
                        &ctx,
                        &pal,
                        &cache,
                        &mut avatars,
                        chat_jid,
                        st,
                        &cmd_tx,
                    );
                },
            );
            let mut flat = Vec::new();
            for c in &out.shapes {
                push_shapes(&c.shape, &mut flat);
            }
            flat.into_iter()
                .filter_map(|s| match s {
                    egui::epaint::Shape::Text(t) => Some((
                        t.galley.text().to_string(),
                        t.galley.rect.translate(t.pos.to_vec2()),
                    )),
                    _ => None,
                })
                .collect()
        };

        // Initial render opens at bottom, then jump cleanly to top where Load earlier sits.
        for _ in 0..2 {
            render_frame(Vec::new(), &mut state);
        }
        state.pending_scroll = None;
        state.pending_scroll_offset_fix = Some(0.0);
        let top_texts = render_frame(Vec::new(), &mut state);

        let load_btn_rect = top_texts
            .iter()
            .find(|(t, r)| t == "Load earlier messages (120 more)" && screen.intersects(*r))
            .expect("Expected 'Load earlier messages (120 more)' button at top of chat")
            .1;
        let anchor_before = top_texts
            .iter()
            .find(|(t, r)| t == "Pesan lama ke-120" && screen.intersects(*r))
            .expect("Expected oldest visible message ke-120 near top below button")
            .1;

        // Click the Load earlier messages button.
        let click_pos = load_btn_rect.center();
        render_frame(
            vec![
                egui::Event::PointerMoved(click_pos),
                egui::Event::PointerButton {
                    pos: click_pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            &mut state,
        );
        render_frame(
            vec![
                egui::Event::PointerMoved(click_pos),
                egui::Event::PointerButton {
                    pos: click_pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            &mut state,
        );
        let after_texts = render_frame(Vec::new(), &mut state);

        assert_eq!(state.visible_msg_limit, 120);
        assert!(
            state.pending_prepend_anchor.is_none(),
            "Prepend anchor must settle and clear so user can scroll upward freely"
        );
        assert!(
            !after_texts
                .iter()
                .any(|(t, r)| t == "Load earlier messages (60 more)" && screen.intersects(*r)),
            "Viewport must NOT jump to the new top banner right after clicking Load earlier"
        );
        assert!(
            !after_texts
                .iter()
                .any(|(t, r)| t == "Pesan lama ke-060" && screen.intersects(*r)),
            "Viewport must stay anchored near ke-120 instead of jumping to ke-060"
        );
        let anchor_after = after_texts
            .iter()
            .find(|(t, r)| t == "Pesan lama ke-120" && screen.intersects(*r))
            .expect("Message ke-120 must remain visible in the anchored viewport")
            .1;
        assert!(
            (anchor_after.top() - anchor_before.top()).abs() <= 24.0,
            "Anchored message ke-120 shifted too much (before={:.1}, after={:.1})",
            anchor_before.top(),
            anchor_after.top()
        );

        // User can scroll UP smoothly into the newly prepended messages.
        let scroll_pt = screen.center();
        for _ in 0..4 {
            render_frame(
                vec![
                    egui::Event::PointerMoved(scroll_pt),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: Vec2::new(0.0, 80.0),
                        phase: egui::TouchPhase::Move,
                        source: egui::MouseWheelSource::Trackpad,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                &mut state,
            );
        }
        let scrolled_up_texts = render_frame(Vec::new(), &mut state);
        let revealed_older = scrolled_up_texts.iter().any(|(t, r)| {
            screen.intersects(*r)
                && t.strip_prefix("Pesan lama ke-")
                    .and_then(|n| n.parse::<usize>().ok())
                    .is_some_and(|idx| (60..120).contains(&idx))
        });
        assert!(
            revealed_older,
            "Scrolling upward after Load earlier must reveal older prepended messages; visible={:?}",
            scrolled_up_texts
                .iter()
                .filter(|(_, r)| screen.intersects(*r))
                .map(|(t, _)| t.as_str())
                .collect::<Vec<_>>()
        );
        let anchor_moved_down = scrolled_up_texts
            .iter()
            .find(|(t, r)| t == "Pesan lama ke-120" && screen.intersects(*r))
            .is_none_or(|(_, r)| r.top() > anchor_after.top() + 40.0);
        assert!(
            anchor_moved_down,
            "Message ke-120 must shift downward as user scrolls up"
        );
    }

    #[test]
    fn staged_attachment_banner_never_overlaps_or_clips_at_narrow_and_wide_widths() {
        let dir = std::env::temp_dir().join(format!(
            "cinder_banner_fit_{}_{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let long_photo = dir.join("prev_Screenshot_2026-12-08_080112_very_long_filename.png");
        let img = image::RgbaImage::from_pixel(4, 4, image::Rgba([40, 120, 220, 255]));
        img.save(&long_photo).unwrap();

        let pal = WaPalette::light();
        let cache = UiCache::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();

        for width in [320.0_f32, 620.0_f32] {
            let ctx = egui::Context::default();
            let mut state = ChatViewState::default();
            state.pending_attachments.push((long_photo.clone(), false));
            state.pending_attachment_view_once = true;
            let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(width, 220.0));
            let mut text_rects: Vec<(String, Rect)> = Vec::new();
            for _ in 0..2 {
                let out = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    },
                    |ui| {
                        let c = ui.ctx().clone();
                        egui::Panel::bottom("banner_fit").show(ui, |ui| {
                            let _ = render_chat_composer(
                                ui,
                                &c,
                                &pal,
                                &cache,
                                &dir,
                                "628111@s.whatsapp.net",
                                &mut state,
                                &cmd_tx,
                            );
                        });
                    },
                );
                let mut flat = Vec::new();
                for c in &out.shapes {
                    push_shapes(&c.shape, &mut flat);
                }
                text_rects = flat
                    .into_iter()
                    .filter_map(|s| match s {
                        egui::epaint::Shape::Text(t) => Some((
                            t.galley.text().to_string(),
                            t.galley.rect.translate(t.pos.to_vec2()),
                        )),
                        _ => None,
                    })
                    .collect();
            }

            let title_r = text_rects
                .iter()
                .find(|(t, _)| t.starts_with("View once:"))
                .expect("Staged banner title must render")
                .1;
            let sticker_r = text_rects
                .iter()
                .find(|(t, _)| t == "Send as Sticker")
                .expect("Send as Sticker label must render")
                .1;
            let vo_r = text_rects
                .iter()
                .find(|(t, _)| t == "View once")
                .expect("View once button label must render")
                .1;
            let remove_r = text_rects
                .iter()
                .find(|(t, _)| t == "Remove")
                .expect("Remove button label must render")
                .1;

            for (name, r) in [
                ("title", title_r),
                ("Send as Sticker", sticker_r),
                ("View once", vo_r),
                ("Remove", remove_r),
            ] {
                assert!(
                    r.right() <= width - 1.0,
                    "At width={width}, '{name}' clipped right edge: {r:?}"
                );
                assert!(r.left() >= 0.0, "At width={width}, '{name}' clipped left edge: {r:?}");
            }
            assert!(
                !title_r.intersects(sticker_r)
                    && !title_r.intersects(vo_r)
                    && !title_r.intersects(remove_r),
                "At width={width}, title {title_r:?} overlapped action buttons (stk={sticker_r:?}, vo={vo_r:?}, rm={remove_r:?})"
            );
            assert!(
                !sticker_r.intersects(vo_r) && !vo_r.intersects(remove_r) && !sticker_r.intersects(remove_r),
                "At width={width}, action buttons overlapped (stk={sticker_r:?}, vo={vo_r:?}, rm={remove_r:?})"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn camera_modal_view_once_toggle_and_retake_reset() {
        let dir = std::env::temp_dir().join(format!(
            "cinder_cam_vo_{}_{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let _ = std::fs::create_dir_all(&dir);
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let cache = UiCache::default();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(720.0, 560.0));

        let mut cam = CameraModalState::new_without_hardware();
        let cimg = ColorImage::filled([16, 12], Color32::WHITE);
        let tex = ctx.load_texture("cam_vo_cap", cimg.clone(), TextureOptions::LINEAR);
        cam.captured = Some((cimg, tex));
        let mut state = ChatViewState {
            camera_modal: Some(cam),
            ..Default::default()
        };

        let render_cam = |events: Vec<egui::Event>, st: &mut ChatViewState| -> (ChatAction, Vec<(String, Rect)>) {
            let mut act = ChatAction::None;
            let out = ctx.run_ui(
                egui::RawInput {
                    time: Some(1.0),
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    act = render_composer_modals(
                        ui.ctx(),
                        &pal,
                        &cache,
                        &dir,
                        Some("628111@s.whatsapp.net"),
                        st,
                    );
                },
            );
            let mut flat = Vec::new();
            for c in &out.shapes {
                push_shapes(&c.shape, &mut flat);
            }
            let texts = flat
                .into_iter()
                .filter_map(|s| match s {
                    egui::epaint::Shape::Text(t) => Some((
                        t.galley.text().to_string(),
                        t.galley.rect.translate(t.pos.to_vec2()),
                    )),
                    _ => None,
                })
                .collect();
            (act, texts)
        };

        let (_, t0) = render_cam(Vec::new(), &mut state);
        let vo_pos = t0
            .iter()
            .find(|(t, _)| t == "View once")
            .expect("Camera modal must show View once toggle")
            .1
            .center();
        let retake_pos = t0
            .iter()
            .find(|(t, _)| t == "Retake")
            .expect("Camera modal must show Retake button")
            .1
            .center();

        // Click View once ON
        for pressed in [true, false] {
            render_cam(
                vec![
                    egui::Event::PointerMoved(vo_pos),
                    egui::Event::PointerButton {
                        pos: vo_pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                &mut state,
            );
        }
        assert!(state.camera_modal.as_ref().unwrap().view_once);

        // Retake resets captured AND view_once back to false
        for pressed in [true, false] {
            render_cam(
                vec![
                    egui::Event::PointerMoved(retake_pos),
                    egui::Event::PointerButton {
                        pos: retake_pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                &mut state,
            );
        }
        assert!(state.camera_modal.as_ref().unwrap().captured.is_none());
        assert!(!state.camera_modal.as_ref().unwrap().view_once);

        // Re-capture, toggle View once ON again, then press Enter to send with view_once=true
        let cimg2 = ColorImage::filled([16, 12], Color32::WHITE);
        let tex2 = ctx.load_texture("cam_vo_cap_2", cimg2.clone(), TextureOptions::LINEAR);
        {
            let m = state.camera_modal.as_mut().unwrap();
            m.captured = Some((cimg2, tex2));
            m.view_once = true;
        }
        render_cam(Vec::new(), &mut state);
        let (send_act, _) = render_cam(
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            &mut state,
        );
        assert!(
            matches!(send_act, ChatAction::SendFile { view_once: true, .. }),
            "Camera send with View once enabled must emit SendFile with view_once=true"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn composer_attachments_and_view_once_stay_scoped_per_chat_room() {
        let mut state = ChatViewState::default();
        let file_a = PathBuf::from("Ujian_Akhir_Semester_Part1.png");
        let file_b = PathBuf::from("catatan_kuliah.pdf");

        // Room A: stage attachment, view_once, draft, reply context, and open transient popups
        state.draft = "ini tugas".to_string();
        state.pending_attachments.push((file_a.clone(), false));
        state.pending_attachment_view_once = true;
        state.replying_to = Some(ReplyContext {
            msg_id: "m1".to_string(),
            sender_jid: "chat_a@s.whatsapp.net".to_string(),
            text: "halo".to_string(),
            from_me: false,
            remote_chat_jid: None,
            remote_chat_name: None,
        });
        state.pending_mentions.push(("628111".to_string(), "Budi".to_string()));
        state.show_attach_menu = true;
        state.poll_modal = Some(PollModalState::default());

        // Switch to Room B: must start clean without Room A's attachments or popups
        state.switch_composer_chat(Some("chat_a@s.whatsapp.net"), "chat_b@s.whatsapp.net");
        assert!(state.pending_attachments.is_empty(), "Room B must not inherit Room A attachment");
        assert!(!state.pending_attachment_view_once);
        assert!(state.draft.is_empty());
        assert!(state.replying_to.is_none());
        assert!(state.pending_mentions.is_empty());
        assert!(!state.show_attach_menu);
        assert!(state.poll_modal.is_none());

        // Stage a different attachment in Room B, then switch back to Room A
        state.pending_attachments.push((file_b.clone(), false));
        state.draft = "lampiran b".to_string();
        state.switch_composer_chat(Some("chat_b@s.whatsapp.net"), "chat_a@s.whatsapp.net");
        assert_eq!(state.pending_attachments, vec![(file_a.clone(), false)]);
        assert!(state.pending_attachment_view_once);
        assert_eq!(state.draft, "ini tugas");
        assert_eq!(
            state.replying_to.as_ref().map(|r| r.msg_id.as_str()),
            Some("m1")
        );
        assert_eq!(state.pending_mentions.len(), 1);

        // Selecting the same room again is a no-op and preserves active composer state
        state.switch_composer_chat(Some("chat_a@s.whatsapp.net"), "chat_a@s.whatsapp.net");
        assert_eq!(state.pending_attachments, vec![(file_a, false)]);
        assert!(state.pending_attachment_view_once);

        // Stashing active chat then opening Room C with prev=None must keep Room C clean
        state.stash_composer_for_chat("chat_a@s.whatsapp.net");
        state.switch_composer_chat(None, "chat_c@s.whatsapp.net");
        assert!(state.pending_attachments.is_empty());
        assert!(!state.pending_attachment_view_once);
        assert!(state.draft.is_empty());

        // Switching back to Room B restores Room B's own attachment
        state.switch_composer_chat(Some("chat_c@s.whatsapp.net"), "chat_b@s.whatsapp.net");
        assert_eq!(state.pending_attachments, vec![(file_b, false)]);
        assert_eq!(state.draft, "lampiran b");
    }

    #[test]
    fn contact_card_bubble_renders_and_message_button_opens_chat() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let chat_jid = "628111000222@s.whatsapp.net";
        cache.upsert_chat(crate::model::ChatSummary {
            jid: chat_jid.to_string(),
            name: "Maya Chen".to_string(),
            last_timestamp: 100,
            ..Default::default()
        });
        let msg = ChatMessage {
            id: "c_msg_1".to_string(),
            chat_jid: chat_jid.to_string(),
            sender_jid: chat_jid.to_string(),
            sender_name: "Maya Chen".to_string(),
            text: "[Contact] Daniel Park (+62 812-9999-8888)".to_string(),
            timestamp: 100,
            from_me: false,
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
            contacts: vec![SharedContact {
                display_name: "Daniel Park".to_string(),
                phones: vec!["+62 812-9999-8888".to_string()],
                wa_jid: Some("6281299998888@s.whatsapp.net".to_string()),
                vcard: String::new(),
            }],
        };

        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = ChatViewState::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut run_bubble = |events: Vec<egui::Event>| -> (egui::FullOutput, ChatAction) {
            let mut act = ChatAction::None;
            let out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(620.0, 420.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let bubble_vis = crate::ui::bubble_style::resolve_bubble_visual(
                        crate::prefs::BubbleStyle::Default,
                        &pal,
                        false,
                    );
                    if let Some(a) = render_bubble_inner(
                        ui,
                        &ctx,
                        &pal,
                        &cache,
                        &msg,
                        pal.text_primary,
                        pal.text_muted,
                        pal.text_muted,
                        None,
                        None,
                        &mut state.jump_to_msg_id,
                        &mut state.sticker_action_modal,
                        &mut false,
                        &mut false,
                        &mut state.image_textures,
                        &mut state.failed_images,
                        &mut state.decoding_images,
                        &mut state.media_dims,
                        &state.decoded_tx,
                        &mut state.auto_dl_attempted,
                        &mut 0,
                        &mut state.inline_video,
                        &mut state.pending_inline_video,
                        &mut state.inline_audio,
                        &cmd_tx,
                    ) {
                        act = a;
                    }
                    let _ = (&mut avatars, bubble_vis);
                },
            );
            (out, act)
        };

        let mut out_all = egui::FullOutput::default();
        for _ in 0..3 {
            let (out, _) = run_bubble(Vec::new());
            out_all = out;
        }
        let mut texts = Vec::new();
        for clipped in &out_all.shapes {
            collect_text_rects(&clipped.shape, &mut texts);
        }
        assert!(texts.iter().any(|(t, _)| t == "Daniel Park"));
        assert!(texts.iter().any(|(t, _)| t == "+62 812-9999-8888"));
        assert!(!texts.iter().any(|(t, _)| t.starts_with("[Contact]")));

        let msg_btn_pos = texts
            .iter()
            .find(|(t, _)| t == "Message")
            .expect("Expected Message button on contact card")
            .1
            .center();
        let _ = run_bubble(vec![
            egui::Event::PointerMoved(msg_btn_pos),
            egui::Event::PointerButton {
                pos: msg_btn_pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        let (_, act) = run_bubble(vec![
            egui::Event::PointerMoved(msg_btn_pos),
            egui::Event::PointerButton {
                pos: msg_btn_pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        match act {
            ChatAction::OpenContactChat { jid, display_name } => {
                assert_eq!(jid, "6281299998888@s.whatsapp.net");
                assert_eq!(display_name, "Daniel Park");
            }
            _ => panic!("Expected OpenContactChat action"),
        }
    }

    #[test]
    fn contact_picker_modal_discovers_lid_and_chat_candidates() {
        let mut cache = UiCache::default();
        cache
            .lid_to_pn
            .insert("100000000000021@lid".to_string(), "6281234567890@s.whatsapp.net".to_string());
        cache
            .contacts
            .insert("100000000000021@lid".to_string(), "Rina".to_string());
        cache
            .contacts
            .insert("6285511223344@s.whatsapp.net".to_string(), "Budi".to_string());
        // Unsaved chat / push_name / group must NOT appear when matching New Chat contact list.
        cache
            .upsert_chat(crate::model::ChatSummary {
                jid: "628110000998@s.whatsapp.net".to_string(),
                name: "Unsaved Chat Stranger".to_string(),
                is_group: false,
                last_timestamp: 100,
                ..Default::default()
            });
        cache
            .push_names
            .insert("6289988776655@s.whatsapp.net".to_string(), "PushNameOnly".to_string());
        cache.upsert_chat(crate::model::ChatSummary {
            jid: "120363000000000001@g.us".to_string(),
            name: "Group Ignored".to_string(),
            is_group: true,
            last_timestamp: 100,
            ..Default::default()
        });

        let all = collect_contact_picker_candidates(&cache, "");
        assert_eq!(all.len(), 2);
        assert_eq!(all[0], ("Budi".to_string(), "6285511223344".to_string()));
        assert_eq!(all[1], ("Rina".to_string(), "6281234567890".to_string()));

        let filtered = collect_contact_picker_candidates(&cache, "rina");
        assert_eq!(filtered, vec![("Rina".to_string(), "6281234567890".to_string())]);
        assert!(collect_contact_picker_candidates(&cache, "Stranger").is_empty());
        assert!(collect_contact_picker_candidates(&cache, "PushNameOnly").is_empty());
    }

    #[test]
    fn contact_bubble_stays_compact_and_failed_msg_shows_icon_only_resend() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let cache = UiCache::default();
        let mut avatars = AvatarCache::new(std::env::temp_dir().join("cinder_test_resend_av"));
        let mut state = ChatViewState::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();

        let contact_msg = ChatMessage {
            id: "c_compact".to_string(),
            chat_jid: "628120000001@s.whatsapp.net".to_string(),
            sender_jid: String::new(),
            sender_name: "You".to_string(),
            text: "[Contact] SUPER LONG CONTACT DISPLAY NAME THAT SHOULD NOT STRETCH BUBBLE (+628120000999)".to_string(),
            timestamp: 1_700_000_100,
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
            contacts: vec![SharedContact {
                display_name: "Sample Phone Card".to_string(),
                phones: vec!["+628120000999".to_string()],
                wa_jid: Some("628120000999@s.whatsapp.net".to_string()),
                vcard: String::new(),
            }],
        };

        let _ = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(620.0, 260.0))),
                ..Default::default()
            },
            |ui| {
                let est_w = estimate_outgoing_content_width(
                    ui.painter(),
                    &cache,
                    &contact_msg,
                    &state.image_textures,
                    &mut state.media_dims,
                    420.0,
                );
                assert!(
                    est_w <= 242.0,
                    "Contact bubble width {est_w} must not inflate to fallback text width"
                );
            },
        );

        let failed_msg = ChatMessage {
            id: "msg_fail_1".to_string(),
            chat_jid: "628120000001@s.whatsapp.net".to_string(),
            sender_jid: String::new(),
            sender_name: "You".to_string(),
            text: "Hello retry".to_string(),
            timestamp: 1_700_000_200,
            from_me: true,
            media: None,
            status: MessageStatus::Failed("network error".to_string()),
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

        let mut render_failed = |events: Vec<egui::Event>| -> (egui::FullOutput, ChatAction, Option<Rect>) {
            let mut act = ChatAction::None;
            let mut resend_rect = None;
            let out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(620.0, 260.0))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let mut scrolled = None;
                    let mut q_reply = None;
                    let mut q_edit = None;
                    let mut q_react = None;
                    if let Some(a) = render_imessage_bubble(
                        ui,
                        &ctx,
                        &pal,
                        &cache,
                        &mut avatars,
                        &failed_msg,
                        false,
                        false,
                        false,
                        true,
                        false,
                        0.0,
                        false,
                        None,
                        &mut scrolled,
                        &mut state.image_textures,
                        &mut state.failed_images,
                        &mut state.decoding_images,
                        &mut state.media_dims,
                        &state.decoded_tx,
                        &mut state.auto_dl_attempted,
                        &mut 0,
                        &mut q_reply,
                        &mut q_edit,
                        &mut state.forward_msg,
                        &mut state.message_info_modal,
                        &mut q_react,
                        &mut state.sticker_action_modal,
                        &mut state.jump_to_msg_id,
                        &mut state.inline_video,
                        &mut state.pending_inline_video,
                        &mut state.inline_audio,
                        &cmd_tx,
                    ) {
                        act = a;
                    }
                    let _ = ui;
                },
            );
            for clipped in &out.shapes {
                fn find_danger_circle(s: &egui::epaint::Shape, found: &mut Option<Rect>) {
                    match s {
                        egui::epaint::Shape::Vec(v) => {
                            for x in v {
                                find_danger_circle(x, found);
                            }
                        }
                        egui::epaint::Shape::Circle(c) if (c.radius - 10.5).abs() < 0.25 => {
                            *found = Some(Rect::from_center_size(c.center, Vec2::splat(22.0)));
                        }
                        _ => {}
                    }
                }
                find_danger_circle(&clipped.shape, &mut resend_rect);
            }
            (out, act, resend_rect)
        };

        let (out0, _, resend_rect) = render_failed(Vec::new());
        let mut texts = Vec::new();
        for clipped in &out0.shapes {
            collect_text_rects(&clipped.shape, &mut texts);
        }
        assert!(
            !texts.iter().any(|(t, _)| t.eq_ignore_ascii_case("Resend")),
            "Resend button must be icon-only without a text label"
        );
        let btn_center = resend_rect.expect("Expected icon-only resend circle").center();

        let _ = render_failed(vec![
            egui::Event::PointerMoved(btn_center),
            egui::Event::PointerButton {
                pos: btn_center,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        let (_, act, _) = render_failed(vec![
            egui::Event::PointerMoved(btn_center),
            egui::Event::PointerButton {
                pos: btn_center,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        match act {
            ChatAction::ResendMessage { chat_jid, msg_id } => {
                assert_eq!(chat_jid, "628120000001@s.whatsapp.net");
                assert_eq!(msg_id, "msg_fail_1");
            }
            _ => panic!("Clicking resend icon must emit ChatAction::ResendMessage"),
        }
    }

    #[test]
    fn wa_ori_document_bubble_renders_thumbnail_metadata_and_previews_without_download() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        cache.prefs.auto_download.documents = false;
        let chat_jid = "628120000777@s.whatsapp.net".to_string();
        cache.upsert_chat(crate::model::ChatSummary {
            jid: chat_jid.clone(),
            name: "Teman".to_string(),
            last_timestamp: 1_710_000_000,
            ..Default::default()
        });

        let thumb_dir = std::env::temp_dir().join("cinder_doc_thumb_ui_test");
        let _ = std::fs::create_dir_all(&thumb_dir);
        let thumb_path = thumb_dir.join("page1_preview.png");
        let img = image::RgbaImage::from_pixel(120, 160, image::Rgba([255, 255, 255, 255]));
        img.save(&thumb_path).unwrap();

        cache.upsert_message(
            ChatMessage {
                id: "doc_wa_1".to_string(),
                chat_jid: chat_jid.clone(),
                sender_jid: chat_jid.clone(),
                sender_name: "Teman".to_string(),
                text: String::new(),
                timestamp: 1_710_000_000,
                from_me: false,
                media: Some(MediaAttachment {
                    kind: MediaKind::Document,
                    filename: "Laporan_Kelompok_13.pdf".to_string(),
                    mime_type: "application/pdf".to_string(),
                    caption: None,
                    local_path: None,
                    thumbnail_path: Some(thumb_path.clone()),
                    width: Some(120),
                    height: Some(160),
                    direct_path: Some("/v/doc".to_string()),
                    media_key: Some(vec![1; 32]),
                    file_sha256: Some(vec![2; 32]),
                    file_enc_sha256: Some(vec![3; 32]),
                    file_length: 2_400_000,
                    view_once: false,
                    view_once_opened: false,
                    view_once_phone_only: false,
                    duration_secs: None,
                    video_note: false,
                    gif_playback: false,
                    page_count: Some(44),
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
            },
            None,
            false,
        );

        let mut avatars = AvatarCache::new(thumb_dir.clone());
        let mut state = ChatViewState::default();
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(760.0, 620.0));

        let mut run_pass = |events: Vec<egui::Event>| {
            let mut act = ChatAction::None;
            let out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    act = render_chat_messages(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &mut avatars,
                        &chat_jid,
                        &mut state,
                        &cmd_tx,
                    );
                },
            );
            (out, act)
        };

        let _ = run_pass(Vec::new());
        let (out0, _) = run_pass(Vec::new());
        let mut texts = Vec::new();
        let mut dl_center = None;
        for clipped in &out0.shapes {
            collect_text_rects(&clipped.shape, &mut texts);
            fn find_dl_circle(s: &egui::epaint::Shape, found: &mut Option<Pos2>) {
                match s {
                    egui::epaint::Shape::Vec(v) => {
                        for x in v {
                            find_dl_circle(x, found);
                        }
                    }
                    egui::epaint::Shape::Circle(c)
                        if (c.radius - 15.0).abs() < 0.25 && c.stroke.width > 0.5 =>
                    {
                        *found = Some(c.center);
                    }
                    _ => {}
                }
            }
            find_dl_circle(&clipped.shape, &mut dl_center);
        }

        let name_pos = texts
            .iter()
            .find(|(t, _)| t.contains("Laporan_Kelompok_13"))
            .map(|(_, r)| r.center())
            .expect("Expected document filename label");
        assert!(
            texts
                .iter()
                .any(|(t, _)| t.contains("44 pages") && t.contains("PDF")),
            "Expected WA Ori metadata with pages and PDF badge, got {texts:?}"
        );
        let dl_pos = dl_center.expect("Expected circular download icon button");

        // Clicking card opens in-app preview without downloading to disk
        let _ = run_pass(vec![
            egui::Event::PointerMoved(name_pos),
            egui::Event::PointerButton {
                pos: name_pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        let (_, act_preview) = run_pass(vec![
            egui::Event::PointerMoved(name_pos),
            egui::Event::PointerButton {
                pos: name_pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        assert!(
            matches!(act_preview, ChatAction::OpenDocumentPreview { ref msg_id, .. } if msg_id == "doc_wa_1"),
            "Clicking doc card must open preview"
        );
        assert!(
            cmd_rx.try_recv().is_err(),
            "Opening document preview from card must not trigger DownloadMedia directly"
        );

        // Clicking circular download button dispatches DownloadMedia
        let _ = run_pass(vec![
            egui::Event::PointerMoved(dl_pos),
            egui::Event::PointerButton {
                pos: dl_pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        let (_, act_dl) = run_pass(vec![
            egui::Event::PointerMoved(dl_pos),
            egui::Event::PointerButton {
                pos: dl_pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        assert!(matches!(act_dl, ChatAction::StartDownload { .. }));
        assert!(matches!(
            cmd_rx.try_recv(),
            Ok(UiCommand::DownloadMedia { silent: false, .. })
        ));

        let _ = std::fs::remove_dir_all(&thumb_dir);
    }
}

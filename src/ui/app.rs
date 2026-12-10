use crate::applock::{AppLockConfig, remove_lock_file};
use crate::cache::{SidebarFilter, UiCache};
use crate::links::WaLinkTarget;
use crate::model::{
    BackendEvent, CallLogEntry, ChatMessage, ChatPresenceInfo, ChatSummary, ConnectionState,
    MediaAttachment, MediaKind, MessageStatus, NotifyPolicy, NotifyTheme, PollData, ReplyContext,
    TypingActivity, UiCommand, current_process_ram_mb,
};
use crate::prefs::{MascotStyle, ThemeStyle, apply_windows_autostart, sanitize_zoom, step_zoom};
use crate::tray::{
    AppTray, BadgePalette, TrayAction, badge_colors_for_theme, set_taskbar_unread_badge,
};
use crate::ui::avatars::AvatarCache;
use crate::ui::chat::{
    ActiveTypingEntry, ChatAction, ChatViewState, DangerAction, estimate_chat_header_exact_height,
    estimate_composer_panel_exact_height, open_file_in_os, render_chat_composer,
    render_chat_header_with_layout, render_chat_messages, render_composer_modals,
    render_empty_chat_state_with_mascot, render_forward_modal, render_message_info_modal,
    render_reaction_details_modal, render_sticker_action_modal, reveal_in_folder,
};
use crate::ui::call::{
    ActiveCallUi, CallOverlayState, CallPhaseUi, CallUiAction, format_call_elapsed,
    render_call_overlay,
};
use crate::ui::communities::{CommunitiesViewState, CommunityUiAction, render_community_hub};
use crate::ui::icons::{lerp_color, paint_close_icon, pill_button, small_pill_button};
use crate::ui::lightbox::{LightboxState, render_lightbox};
use crate::ui::lock::{LockScreenAction, LockScreenState, render_lock_screen};
use crate::ui::login::{LoginViewState, render_login_screen};
use crate::ui::mascot::{CatAnimOpts, CatPose, paint_interactive_mascot};
use crate::ui::profile_drawer::{ProfileDrawerAction, render_profile_drawer_with_layout};
use crate::ui::settings::{
    SettingsAction, SettingsSection, SettingsViewState, render_settings_view_with_layout,
};
use crate::ui::sidebar::{NavAction, SidebarAction, SidebarState, render_nav_rail, render_sidebar};
use crate::ui::status::{
    StatusAction, StatusViewState, render_status_compose_modal, render_status_viewer,
};
use crate::ui::theme::{WaPalette, apply_theme_with_style, configure_fonts};
use crate::ui::wallpaper::WallpaperCache;
use egui::{Color32, CornerRadius, FontId, Rect, RichText, Sense, Stroke, Vec2, ViewportCommand};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc::Receiver as StdReceiver};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LayoutTier {
    Compact,
    Medium,
    Wide,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ResponsiveLayout {
    pub tier: LayoutTier,
    pub short_height: bool,
    pub sidebar_width: f32,
    pub profile_drawer_width: f32,
}

impl ResponsiveLayout {
    pub(crate) fn from_viewport(size: Vec2) -> Self {
        let width = size.x.max(1.0);
        let short_height = size.y < 460.0;
        if width < 700.0 {
            let sidebar_w = (width * 0.37).clamp(180.0, 245.0).min((width * 0.46).max(150.0));
            Self {
                tier: LayoutTier::Compact,
                short_height,
                sidebar_width: sidebar_w,
                profile_drawer_width: (width - 24.0).clamp(240.0, 310.0),
            }
        } else if width < 1080.0 {
            Self {
                tier: LayoutTier::Medium,
                short_height,
                sidebar_width: (width * 0.31).clamp(256.0, 310.0),
                profile_drawer_width: (width - 32.0).clamp(260.0, 320.0),
            }
        } else {
            Self {
                tier: LayoutTier::Wide,
                short_height,
                sidebar_width: 320.0,
                profile_drawer_width: 310.0,
            }
        }
    }
}

const TYPING_INDICATOR_TTL: Duration = Duration::from_secs(15);

pub struct CinderApp {
    cache_path: PathBuf,
    lock_path: PathBuf,
    media_dir: PathBuf,
    stickers_dir: PathBuf,
    cache: UiCache,
    lock_cfg: AppLockConfig,
    is_locked: bool,
    lock_state: LockScreenState,
    cache_dirty: bool,
    cache_dirty_since: Option<Instant>,
    save_in_flight: Arc<AtomicBool>,
    last_save: Instant,
    last_user_interaction: Instant,
    conn: ConnectionState,
    active_chat: Option<String>,
    cmd_tx: UnboundedSender<UiCommand>,
    evt_rx: StdReceiver<BackendEvent>,
    notify_policy: Arc<Mutex<NotifyPolicy>>,
    last_notify_meta_rev: u64,
    pending_startup_link: Option<WaLinkTarget>,
    last_activity: Instant,
    downloaded_toast: Option<(PathBuf, Instant)>,
    last_window_unread: u32,
    last_icon_badge_key: Option<(u32, BadgePalette)>,
    zoom_applied: bool,
    tray: Option<AppTray>,
    login_state: LoginViewState,
    sidebar_state: SidebarState,
    last_chat_filter: SidebarFilter,
    status_state: StatusViewState,
    communities_state: CommunitiesViewState,
    chat_state: ChatViewState,
    lightbox_state: LightboxState,
    settings_state: SettingsViewState,
    show_settings: bool,
    avatars: AvatarCache,
    wallpaper_cache: WallpaperCache,
    typing_states: HashMap<String, Vec<(String, TypingActivity, Instant)>>,
    presences: HashMap<String, ChatPresenceInfo>,
    was_focused_and_unlocked: bool,
    pending_read_chats: HashSet<String>,
    last_read_sent_msg_id: HashMap<String, String>,
    typing_sent_chat: Option<(String, Instant)>,
    last_draft_snapshot: (Option<String>, String),
    last_draft_edit: Option<Instant>,
    own_presence_available: Option<bool>,
    unfocused_since: Option<Instant>,
    pending_history_sessions: HashMap<String, (String, usize)>,
    history_backfill_queue: VecDeque<String>,
    last_backfill_dispatch: Option<Instant>,
    last_periodic_sync: Instant,
    last_appstate_retry: Option<Instant>,
    appstate_snapshot_in_flight: bool,
    appstate_retry_attempts: u8,
    next_appstate_retry_at: Option<Instant>,
    offline_sync_interrupted: bool,
    initial_sync_started_at: Option<Instant>,
    last_history_chunk_at: Option<Instant>,
    seen_full_history_done: bool,
    groups_synced_this_session: bool,
    communities_synced_this_session: bool,
    auto_backfill_scheduled: bool,
    auto_backfill_total: usize,
    offline_sync_completed_at: Option<Instant>,
    unnamed_groups_requested: HashSet<String>,
    group_meta_refreshed: HashSet<String>,
    pending_copy_photo: Option<(String, String)>,
    pending_save_media: Option<(String, String, bool)>,
    save_media_result_slot: Arc<Mutex<Option<Result<PathBuf, String>>>>,
    sidebar_confirm_danger: Option<DangerAction>,
    ram_mb: Option<f64>,
    last_ram_poll: Instant,
    autostart_err_slot: Arc<Mutex<Option<String>>>,
    toast_banner: Option<(String, bool, Instant)>, // (text, is_error, since)
    chat_header_bottom: Option<f32>,
    should_quit: bool,
    egui_ctx_slot: Arc<Mutex<Option<egui::Context>>>,
    show_window_signal: Arc<AtomicBool>,
    open_chat_signal: Arc<Mutex<Option<String>>>,
    palette: WaPalette,
    screenshot_out: Option<PathBuf>,
    screenshot_call: Option<String>,
    call_state: CallOverlayState,
    idle_dim_active: bool,
    idle_dim_taps: u32,
    screenshot_settings: bool,
    screenshot_sidebar: bool,
    screenshot_empty: bool,
    screenshot_open_plus: bool,
    screenshot_stickers: bool,
    screenshot_profile: bool,
    screenshot_search: bool,
    screenshot_pin_demo: bool,
    screenshot_toast: bool,
    screenshot_privacy: bool,
    screenshot_lock: bool,
    screenshot_idle: bool,
    screenshot_idle_taps: u32,
    screenshot_lightbox: bool,
    screenshot_msg_info: bool,
    screenshot_dark: bool,
    screenshot_imessage: bool,
    screenshot_mascot: Option<MascotStyle>,
    screenshot_sidebar_query: Option<String>,
    screenshot_demo_applied: bool,
    started_at: Instant,
    screenshot_frames: u32,
    screenshot_requested: bool,
    screenshot_done: Arc<AtomicBool>,
}

impl CinderApp {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        cache_path: PathBuf,
        lock_path: PathBuf,
        avatars_dir: PathBuf,
        media_dir: PathBuf,
        stickers_dir: PathBuf,
        cache: UiCache,
        lock_cfg: AppLockConfig,
        cmd_tx: UnboundedSender<UiCommand>,
        evt_rx: StdReceiver<BackendEvent>,
        notify_policy: Arc<Mutex<NotifyPolicy>>,
        pending_startup_link: Option<WaLinkTarget>,
        egui_ctx_slot: Arc<Mutex<Option<egui::Context>>>,
        show_window_signal: Arc<AtomicBool>,
        open_chat_signal: Arc<Mutex<Option<String>>>,
        tray: Option<AppTray>,
    ) -> Self {
        if let Ok(mut guard) = egui_ctx_slot.lock() {
            *guard = Some(cc.egui_ctx.clone());
        }
        configure_fonts(&cc.egui_ctx);
        let palette = apply_theme_with_style(&cc.egui_ctx, cache.prefs.theme_style, cache.dark_mode);
        let ram_mb = current_process_ram_mb();
        let is_locked = lock_cfg.should_lock_on_launch();
        let initial_notify_meta_rev = cache.revision;

        Self {
            cache_path,
            lock_path,
            media_dir,
            stickers_dir,
            cache,
            lock_cfg,
            is_locked,
            lock_state: LockScreenState::default(),
            cache_dirty: false,
            cache_dirty_since: None,
            save_in_flight: Arc::new(AtomicBool::new(false)),
            last_save: Instant::now(),
            last_user_interaction: Instant::now(),
            conn: ConnectionState::Connecting,
            active_chat: None,
            cmd_tx,
            evt_rx,
            notify_policy,
            last_notify_meta_rev: initial_notify_meta_rev,
            pending_startup_link,
            last_activity: Instant::now(),
            downloaded_toast: None,
            last_window_unread: u32::MAX,
            last_icon_badge_key: None,
            zoom_applied: false,
            tray,
            login_state: LoginViewState::default(),
            sidebar_state: SidebarState::default(),
            last_chat_filter: SidebarFilter::All,
            status_state: StatusViewState::default(),
            communities_state: CommunitiesViewState::default(),
            chat_state: ChatViewState::default(),
            lightbox_state: LightboxState::default(),
            settings_state: SettingsViewState::default(),
            show_settings: false,
            avatars: AvatarCache::new(avatars_dir),
            wallpaper_cache: WallpaperCache::default(),
            typing_states: HashMap::new(),
            presences: HashMap::new(),
            was_focused_and_unlocked: false,
            pending_read_chats: HashSet::new(),
            last_read_sent_msg_id: HashMap::new(),
            typing_sent_chat: None,
            last_draft_snapshot: (None, String::new()),
            last_draft_edit: None,
            own_presence_available: None,
            unfocused_since: None,
            pending_history_sessions: HashMap::new(),
            history_backfill_queue: VecDeque::new(),
            last_backfill_dispatch: None,
            last_periodic_sync: Instant::now(),
            last_appstate_retry: None,
            appstate_snapshot_in_flight: false,
            appstate_retry_attempts: 0,
            next_appstate_retry_at: None,
            offline_sync_interrupted: false,
            initial_sync_started_at: None,
            last_history_chunk_at: None,
            seen_full_history_done: false,
            groups_synced_this_session: false,
            communities_synced_this_session: false,
            auto_backfill_scheduled: false,
            auto_backfill_total: 0,
            offline_sync_completed_at: None,
            unnamed_groups_requested: HashSet::new(),
            group_meta_refreshed: HashSet::new(),
            pending_copy_photo: None,
            pending_save_media: None,
            save_media_result_slot: Arc::new(Mutex::new(None)),
            sidebar_confirm_danger: None,
            ram_mb,
            last_ram_poll: Instant::now(),
            autostart_err_slot: Arc::new(Mutex::new(None)),
            toast_banner: None,
            chat_header_bottom: None,
            should_quit: false,
            egui_ctx_slot,
            show_window_signal,
            open_chat_signal,
            palette,
            screenshot_out: std::env::var_os("CINDER_SCREENSHOT").map(PathBuf::from),
            screenshot_call: std::env::var("CINDER_SCREENSHOT_CALL")
                .ok()
                .filter(|s| !s.trim().is_empty()),
            call_state: CallOverlayState::default(),
            idle_dim_active: false,
            idle_dim_taps: 0,
            screenshot_settings: std::env::var("CINDER_SCREENSHOT_VIEW")
                .map(|v| v == "settings")
                .unwrap_or(false),
            screenshot_sidebar: std::env::var("CINDER_SCREENSHOT_VIEW")
                .map(|v| v == "sidebar")
                .unwrap_or(false),
            screenshot_empty: std::env::var("CINDER_SCREENSHOT_VIEW")
                .map(|v| v == "empty")
                .unwrap_or(false),
            screenshot_open_plus: std::env::var("CINDER_SCREENSHOT_PLUS")
                .map(|v| v == "1")
                .unwrap_or(false),
            screenshot_stickers: std::env::var("CINDER_SCREENSHOT_STICKERS")
                .map(|v| v == "1")
                .unwrap_or(false),
            screenshot_profile: std::env::var("CINDER_SCREENSHOT_PROFILE")
                .map(|v| v == "1")
                .unwrap_or(false)
                || std::env::var("CINDER_SCREENSHOT_VIEW")
                    .map(|v| v == "profile")
                    .unwrap_or(false),
            screenshot_search: std::env::var("CINDER_SCREENSHOT_SEARCH")
                .map(|v| v == "1")
                .unwrap_or(false),
            screenshot_pin_demo: std::env::var("CINDER_SCREENSHOT_PIN_DEMO")
                .map(|v| v == "1")
                .unwrap_or(false),
            screenshot_toast: std::env::var("CINDER_SCREENSHOT_TOAST")
                .map(|v| v == "1")
                .unwrap_or(false),
            screenshot_privacy: std::env::var("CINDER_SCREENSHOT_PRIVACY")
                .map(|v| v == "1")
                .unwrap_or(false),
            screenshot_lock: std::env::var("CINDER_SCREENSHOT_LOCK")
                .map(|v| v == "1")
                .unwrap_or(false),
            screenshot_idle: std::env::var("CINDER_SCREENSHOT_IDLE")
                .map(|v| v == "1")
                .unwrap_or(false),
            screenshot_idle_taps: std::env::var("CINDER_SCREENSHOT_IDLE_TAPS")
                .ok()
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(0),
            screenshot_lightbox: std::env::var("CINDER_SCREENSHOT_LIGHTBOX")
                .map(|v| v == "1")
                .unwrap_or(false),
            screenshot_msg_info: std::env::var("CINDER_SCREENSHOT_MSG_INFO")
                .map(|v| v == "1")
                .unwrap_or(false),
            screenshot_dark: std::env::var("CINDER_SCREENSHOT_DARK")
                .map(|v| v == "1")
                .unwrap_or(false),
            screenshot_imessage: std::env::var("CINDER_SCREENSHOT_STYLE")
                .map(|v| v == "imessage")
                .unwrap_or(false),
            screenshot_mascot: std::env::var("CINDER_SCREENSHOT_MASCOT").ok().and_then(|v| {
                match v.trim().to_ascii_lowercase().as_str() {
                    "cat" => Some(MascotStyle::Cat),
                    "skull" => Some(MascotStyle::Skull),
                    "off" => Some(MascotStyle::Off),
                    _ => None,
                }
            }),
            screenshot_sidebar_query: std::env::var("CINDER_SCREENSHOT_SIDEBAR_QUERY")
                .ok()
                .filter(|s| !s.trim().is_empty()),
            screenshot_demo_applied: false,
            started_at: Instant::now(),
            screenshot_frames: 0,
            screenshot_requested: false,
            screenshot_done: Arc::new(AtomicBool::new(false)),
        }
    }

    fn sync_notify_policy(&self, window_focused: bool) {
        if let Ok(mut guard) = self.notify_policy.lock() {
            guard.muted = self.cache.muted;
            guard.notify_when_focused = self.cache.prefs.notify_when_focused;
            guard.respect_muted_chats = self.cache.prefs.respect_muted_chats;
            guard.quiet_hours = self.cache.prefs.quiet_hours;
            guard.quiet_start = self.cache.prefs.quiet_start.clone();
            guard.quiet_end = self.cache.prefs.quiet_end.clone();
            guard.hide_notif_content =
                self.cache.prefs.privacy.enabled && self.cache.prefs.privacy.hide_notif_content;
            guard.window_focused = window_focused;
            guard.muted_jids = self.cache.muted_chat_jids();
            guard.archived_jids = self.cache.archived_chat_jids();
            guard.theme = NotifyTheme {
                dark_mode: self.cache.dark_mode,
                theme_style: self.cache.prefs.theme_style,
                bubble_style: self.cache.prefs.bubble_style,
            };
            guard.sound = self.cache.prefs.notif_sound;
            guard.custom_sound_path = self.cache.prefs.notif_custom_sound_path.clone();
            guard.sound_volume = self.cache.prefs.notif_sound_volume;
        }
    }

    fn sync_notify_metadata_if_dirty(&mut self) {
        if self.cache.revision == self.last_notify_meta_rev {
            return;
        }
        let muted_jids = self.cache.muted_chat_jids();
        let archived_jids = self.cache.archived_chat_jids();
        let (chat_names, mention_names) = self.cache.notify_name_maps();
        if let Ok(mut guard) = self.notify_policy.lock() {
            guard.muted_jids = muted_jids;
            guard.archived_jids = archived_jids;
            guard.chat_names = chat_names;
            guard.mention_names = mention_names;
        }
        self.last_notify_meta_rev = self.cache.revision;
    }

    fn handle_wa_link(&mut self, target: WaLinkTarget) {
        match target {
            WaLinkTarget::Chat { jid, prefill_text } => {
                let jid = self.cache.canonical_chat_jid(&jid);
                if !self.cache.chats.contains_key(&jid) {
                    let cached_name = self.cache.display_name(&jid);
                    let phone_part = jid.split('@').next().unwrap_or(&jid);
                    let display = if !cached_name.is_empty()
                        && !cached_name.starts_with("Contact ...")
                    {
                        cached_name
                    } else {
                        crate::model::format_phone_display(phone_part)
                    };
                    self.cache.upsert_chat(ChatSummary {
                        jid: jid.clone(),
                        name: display,
                        is_group: false,
                        last_timestamp: chrono::Utc::now().timestamp(),
                        ..Default::default()
                    });
                }
                self.select_chat_and_sync(jid);
                if let Some(prefill) = prefill_text
                    && !prefill.is_empty()
                {
                    self.chat_state.draft = prefill;
                }
            }
            WaLinkTarget::GroupInvite { code } => {
                let _ = self.cmd_tx.send(UiCommand::JoinGroupInvite { code });
                self.toast_banner = Some((
                    "Joining group via invite link...".to_string(),
                    false,
                    Instant::now(),
                ));
            }
        }
    }

    fn initial_login_sync_active(&self) -> bool {
        !self.cache.initial_login_sync_done
            && self.initial_sync_started_at.is_some()
            && matches!(self.conn, ConnectionState::Connected { .. })
            && !(self.screenshot_out.is_some() && !self.cache.chats.is_empty())
    }

    fn reset_session_state(&mut self) {
        self.call_state.active = None;
        self.typing_states.clear();
        self.sidebar_state.typing_previews.clear();
        self.chat_state.active_typing.clear();
        self.chat_state.last_typing_entries = None;
        self.cache.call_logs.clear();
        self.cache.communities.clear();
        self.communities_state = CommunitiesViewState::default();
        self.sidebar_state.selected_community = None;
        self.sidebar_state.loading_communities = false;
        self.cache.chats.clear();
        self.cache.messages.clear();
        self.cache.contacts.clear();
        self.cache.push_names.clear();
        self.cache.lid_to_pn.clear();
        self.cache.stickers.clear();
        self.cache.own_jid.clear();
        self.cache.own_lid.clear();
        self.cache.own_about.clear();
        self.cache.phonebook_synced = false;
        self.cache.chat_flags_synced = false;
        self.cache.initial_login_sync_done = false;
        self.groups_synced_this_session = false;
        self.communities_synced_this_session = false;
        self.cache.appstate_pins.clear();
        self.cache.appstate_pin_timestamps.clear();
        self.cache.appstate_mutes.clear();
        self.cache.appstate_archives.clear();
        self.cache.pending_archives.clear();
        self.cache.appstate_read_watermarks.clear();
        self.cache.pending_read_states.clear();
        self.cache.pending_deleted_for_me.clear();
        self.cache.pending_revoked_ids.clear();
        self.cache.snapshot_reconcile = None;
        self.appstate_snapshot_in_flight = false;
        self.appstate_retry_attempts = 0;
        self.next_appstate_retry_at = None;
        self.offline_sync_interrupted = false;
        self.active_chat = None;
        self.show_settings = false;
        self.pending_read_chats.clear();
        self.last_read_sent_msg_id.clear();
        self.chat_state.sticker_dl_in_flight.clear();
        self.chat_state.sticker_dl_failed.clear();
        self.initial_sync_started_at = None;
        self.last_history_chunk_at = None;
        self.seen_full_history_done = false;
        self.auto_backfill_scheduled = false;
        self.auto_backfill_total = 0;
        self.offline_sync_completed_at = None;
        self.history_backfill_queue.clear();
        self.pending_history_sessions.clear();
        self.unnamed_groups_requested.clear();
        self.group_meta_refreshed.clear();
        self.pending_copy_photo = None;
        self.pending_save_media = None;
        self.last_draft_snapshot = (None, String::new());
        self.last_draft_edit = None;
        self.chat_state = ChatViewState::default();
        self.lightbox_state = LightboxState::default();
        self.status_state = StatusViewState::default();
        self.settings_state = SettingsViewState::default();
        self.login_state.qr_payload.clear();
        self.login_state.qr_texture = None;
    }

    fn request_appstate_sync(&mut self, full_snapshot: bool, silent: bool) {
        if full_snapshot {
            if self.appstate_snapshot_in_flight {
                return;
            }
            self.appstate_snapshot_in_flight = true;
        }
        let _ = self.cmd_tx.send(UiCommand::ResyncAppState {
            full_snapshot,
            silent,
        });
    }

    fn dispatch_mark_chat_read(&mut self, jid: &str, force_appstate: bool) {
        let canon = self.cache.canonical_chat_jid(jid);
        self.cache.mark_chat_read(&canon);
        if !matches!(self.conn, ConnectionState::Connected { .. }) {
            self.pending_read_chats.insert(canon);
            return;
        }
        let read_items = self.cache.collect_incoming_read_items(&canon, 20);
        let newest_in = read_items.first().map(|(id, _)| id.clone());
        if !force_appstate
            && newest_in.is_some()
            && self.last_read_sent_msg_id.get(&canon) == newest_in.as_ref()
        {
            return;
        }
        if let Some(nid) = newest_in {
            self.last_read_sent_msg_id.insert(canon.clone(), nid);
        }
        let range = self.cache.chat_sync_range(&canon);
        let _ = self.cmd_tx.send(UiCommand::SyncMarkRead {
            chat_jid: canon,
            read_items,
            range,
        });
    }

    fn drain_backend_events(&mut self, ctx: &egui::Context) {
        let actively_focused = ctx.input(|i| i.focused) && !self.is_locked;
        while let Ok(ev) = self.evt_rx.try_recv() {
            match ev {
                BackendEvent::ConnectionChanged(state) => {
                    let became_connected = matches!(state, ConnectionState::Connected { .. });
                    match &state {
                        ConnectionState::Connected { own_jid, .. } => {
                            self.cache.own_jid = own_jid.clone();
                            self.cache_dirty = true;
                            self.avatars.set_connected(true);
                            self.own_presence_available = None;
                            self.appstate_snapshot_in_flight = false;
                            self.appstate_retry_attempts = 0;
                            self.next_appstate_retry_at = None;
                            self.offline_sync_interrupted = false;
                            let need_full_snapshot = !self.cache.initial_login_sync_done
                                || !self.cache.phonebook_synced
                                || !self.cache.chat_flags_synced;
                            self.request_appstate_sync(need_full_snapshot, true);
                            if !self.communities_synced_this_session {
                                self.communities_synced_this_session = true;
                                if !self.communities_state.loading_communities {
                                    self.communities_state.loading_communities = true;
                                    self.sidebar_state.loading_communities = true;
                                }
                                let _ = self.cmd_tx.send(UiCommand::SyncCommunities);
                            }
                            if self.chat_state.show_contact_info
                                && self.chat_state.profile_error.is_some()
                                && let Some(target) = self
                                    .chat_state
                                    .inspected_contact_jid
                                    .clone()
                                    .or_else(|| self.active_chat.clone())
                            {
                                self.request_chat_profile(&target, true);
                            }
                            if let Some(active) = self.active_chat.clone() {
                                self.ensure_group_participants_loaded(&active);
                            }
                            if let Some(link) = self.pending_startup_link.take() {
                                self.handle_wa_link(link);
                            }
                        }
                        ConnectionState::Disconnected(_)
                        | ConnectionState::Error(_)
                        | ConnectionState::Connecting
                        | ConnectionState::WaitingQr { .. }
                        | ConnectionState::WaitingPairCode { .. } => {
                            self.avatars.set_connected(false);
                            self.own_presence_available = None;
                            self.appstate_snapshot_in_flight = false;
                            self.appstate_retry_attempts = 0;
                            self.next_appstate_retry_at = None;
                            self.offline_sync_interrupted = false;
                            self.communities_state.loading_communities = false;
                            self.communities_state.loading_subgroups.clear();
                            self.communities_state.joining_subgroups.clear();
                            self.sidebar_state.loading_communities = false;
                            self.chat_state.group_members_loading.clear();
                        }
                    }
                    self.conn = state;
                    if became_connected {
                        self.last_periodic_sync = Instant::now();
                        self.last_history_chunk_at = None;
                        self.seen_full_history_done = false;
                        self.auto_backfill_scheduled = false;
                        self.auto_backfill_total = 0;
                        self.offline_sync_completed_at = None;
                        self.groups_synced_this_session = false;
                        self.communities_synced_this_session = false;
                        if !self.cache.initial_login_sync_done {
                            if self.initial_sync_started_at.is_none() {
                                self.initial_sync_started_at = Some(Instant::now());
                            }
                            if self.chat_state.history_sync_progress.is_none() {
                                self.chat_state.history_sync_progress =
                                    Some(("Connecting & loading chats".to_string(), 5));
                            }
                        }
                        let _ = self.cmd_tx.send(UiCommand::SyncAllGroups);
                        let unnamed_groups: Vec<String> = self
                            .cache
                            .chats
                            .iter()
                            .filter(|(jid, chat)| {
                                (chat.is_group || jid.ends_with("@g.us"))
                                    && self.cache.display_name(jid) == "Group Chat"
                                    && !self.unnamed_groups_requested.contains(*jid)
                            })
                            .map(|(jid, _)| jid.clone())
                            .take(8)
                            .collect();
                        for gjid in unnamed_groups {
                            self.unnamed_groups_requested.insert(gjid.clone());
                            let _ = self.cmd_tx.send(UiCommand::FetchChatProfile {
                                chat_jid: gjid,
                                is_group: true,
                            });
                        }
                        let queued: Vec<String> = self.pending_read_chats.drain().collect();
                        for j in queued {
                            self.dispatch_mark_chat_read(&j, true);
                        }
                        if actively_focused
                            && let Some(active) = self.active_chat.clone()
                        {
                            if !active.ends_with("@g.us") {
                                let _ = self.cmd_tx.send(UiCommand::SubscribePresence {
                                    chat_jid: active.clone(),
                                });
                            }
                            self.dispatch_mark_chat_read(&active, false);
                            self.request_older_history_for_chat(&active, 50, false);
                        }
                    }
                }
                BackendEvent::OwnLidResolved { lid, pn } => {
                    self.cache.own_lid = lid.clone();
                    self.cache.own_jid = pn.clone();
                    self.cache.upsert_lid_mapping(&lid, &pn);
                    self.cache_dirty = true;
                }
                BackendEvent::OwnAboutUpdated(about) => {
                    self.cache.own_about = about;
                    self.cache_dirty = true;
                }
                BackendEvent::HistoryBatch {
                    chats,
                    messages,
                    push_names,
                    contacts,
                    lid_mappings,
                    recent_stickers,
                    sync_type,
                    progress,
                    session_id,
                } => {
                    let mut touched_chats = HashSet::new();
                    for (lid, pn) in lid_mappings {
                        self.cache.upsert_lid_mapping(&lid, &pn);
                    }
                    for c in contacts {
                        self.cache.upsert_contact(
                            &c.jid,
                            c.pn_jid.as_deref(),
                            c.lid_jid.as_deref(),
                            &c.name,
                        );
                    }
                    for (jid, name) in push_names {
                        self.cache.upsert_push_name(&jid, &name);
                    }
                    let authoritative_unread = sync_type == 0 || sync_type == 3;
                    for chat in chats {
                        touched_chats.insert(self.cache.canonical_chat_jid(&chat.jid));
                        self.cache
                            .upsert_chat_with_sync(chat, authoritative_unread);
                    }
                    let mut before_counts: HashMap<String, usize> = HashMap::new();
                    for msg in &messages {
                        let c = self.cache.canonical_chat_jid(&msg.chat_jid);
                        before_counts
                            .entry(c.clone())
                            .or_insert_with(|| self.cache.messages.get(&c).map(|v| v.len()).unwrap_or(0));
                    }
                    let active = self.active_chat.as_deref();
                    for c in self.cache.upsert_messages_batch(messages, active) {
                        touched_chats.insert(c);
                    }
                    let has_new_stickers = !recent_stickers.is_empty();
                    for stk in recent_stickers {
                        self.cache.upsert_sticker(stk);
                    }
                    if has_new_stickers {
                        self.cache.relink_local_stickers(&self.stickers_dir);
                    }
                    let mut matched_session_chat: Option<(String, usize)> = None;
                    if let Some(sid) = session_id.as_deref()
                        && let Some(entry) = self.pending_history_sessions.remove(sid)
                    {
                        matched_session_chat = Some(entry);
                    }
                    let mut grew_chats = HashSet::new();
                    for (chat_jid, before_len) in before_counts {
                        let after_len = self.cache.messages.get(&chat_jid).map(|v| v.len()).unwrap_or(0);
                        if after_len > before_len {
                            grew_chats.insert(chat_jid.clone());
                            self.chat_state.history_loading_chats.remove(&chat_jid);
                            self.chat_state.history_exhausted_chats.remove(&chat_jid);
                            if self.active_chat.as_deref() == Some(chat_jid.as_str()) {
                                let delta = after_len - before_len;
                                if self.chat_state.scrolled_up
                                    && self.chat_state.pending_prepend_anchor.is_none()
                                    && let Some((cj, aid, rel_y)) =
                                        self.chat_state.last_top_anchor.clone()
                                    && cj == chat_jid
                                {
                                    self.chat_state.pending_prepend_anchor = Some((aid, rel_y));
                                }
                                if let Some(list) = self.cache.messages.get(&chat_jid) {
                                    for m in list.iter() {
                                        self.chat_state.known_msg_ids.insert(m.id.clone());
                                    }
                                }
                                self.chat_state.visible_msg_limit = self
                                    .chat_state
                                    .visible_msg_limit
                                    .saturating_add(delta);
                            }
                        }
                    }
                    if let Some((sess_chat, prev_len)) = matched_session_chat {
                        self.chat_state.history_loading_chats.remove(&sess_chat);
                        let now_len = self.cache.messages.get(&sess_chat).map(|v| v.len()).unwrap_or(0);
                        if now_len <= prev_len && !grew_chats.contains(&sess_chat) {
                            self.chat_state.history_exhausted_chats.insert(sess_chat);
                        }
                    }
                    for tc in touched_chats {
                        if tc.ends_with("@g.us") {
                            self.cache.recompute_group_receipts_and_status(&tc, false);
                        }
                        if let Some((_, prev_len)) = self.chat_state.history_loading_chats.get(&tc).copied()
                            && self.cache.messages.get(&tc).map(|v| v.len()).unwrap_or(0) > prev_len
                        {
                            self.chat_state.history_loading_chats.remove(&tc);
                            self.chat_state.history_exhausted_chats.remove(&tc);
                        }
                    }
                    if sync_type >= 0 {
                        self.last_history_chunk_at = Some(Instant::now());
                    }
                    if let Some(pct) = progress {
                        match sync_type {
                            0 => {
                                if pct >= 100 {
                                    self.chat_state.history_sync_progress =
                                        Some(("Recent & full history".to_string(), 35));
                                } else {
                                    self.chat_state.history_sync_progress = Some((
                                        "Initial chats".to_string(),
                                        (pct * 35 / 100).max(5),
                                    ));
                                }
                            }
                            3 => {
                                self.chat_state.history_sync_progress = Some((
                                    "Recent history".to_string(),
                                    35 + (pct.min(100) * 30 / 100),
                                ));
                            }
                            2 => {
                                if pct >= 100 {
                                    self.seen_full_history_done = true;
                                    if !self.cache.initial_login_sync_done
                                        && !self.auto_backfill_scheduled
                                    {
                                        self.schedule_auto_history_backfill();
                                    } else if self.history_backfill_queue.is_empty()
                                        && self.auto_backfill_total == 0
                                    {
                                        self.chat_state.history_sync_progress = None;
                                    }
                                } else {
                                    self.chat_state.history_sync_progress = Some((
                                        "Full history".to_string(),
                                        65 + (pct * 34 / 100),
                                    ));
                                }
                            }
                            5 => {
                                if !self.auto_backfill_scheduled
                                    && self.history_backfill_queue.is_empty()
                                    && self.auto_backfill_total == 0
                                    && pct >= 100
                                {
                                    self.chat_state.history_sync_progress = None;
                                }
                            }
                            _ if pct >= 100 => {
                                if !self.auto_backfill_scheduled
                                    && self.history_backfill_queue.is_empty()
                                    && self.auto_backfill_total == 0
                                {
                                    self.chat_state.history_sync_progress = None;
                                }
                            }
                            _ => {
                                self.chat_state.history_sync_progress =
                                    Some(("Chat history".to_string(), pct.min(99)));
                            }
                        }
                    }
                    self.cache_dirty = true;
                }
                BackendEvent::HistoryFetchRequested {
                    chat_jid,
                    session_id,
                    error,
                } => {
                    let canon = self.cache.canonical_chat_jid(&chat_jid);
                    if let Some(err) = error {
                        self.chat_state.history_loading_chats.remove(&canon);
                        self.toast_banner = Some((
                            format!("Could not load older messages: {err}"),
                            true,
                            Instant::now(),
                        ));
                    } else if let Some(sid) = session_id {
                        let cur_len = self.cache.messages.get(&canon).map(|v| v.len()).unwrap_or(0);
                        self.pending_history_sessions.insert(sid, (canon, cur_len));
                    }
                }
                BackendEvent::ContactSynced {
                    jid,
                    pn_jid,
                    lid_jid,
                    name,
                } => {
                    self.cache.upsert_contact(
                        &jid,
                        pn_jid.as_deref(),
                        lid_jid.as_deref(),
                        &name,
                    );
                    self.cache_dirty = true;
                }
                BackendEvent::StickerSynced(stk) => {
                    self.cache.upsert_sticker(stk);
                    self.cache.relink_local_stickers(&self.stickers_dir);
                    self.cache_dirty = true;
                }
                BackendEvent::StickerRemoved { filehash } => {
                    self.chat_state.sticker_dl_in_flight.remove(&filehash);
                    self.chat_state.sticker_dl_failed.remove(&filehash);
                    self.cache.remove_sticker(&filehash);
                    self.cache_dirty = true;
                }
                BackendEvent::StickerDownloaded { filehash, result } => {
                    self.chat_state.sticker_dl_in_flight.remove(&filehash);
                    match result {
                        Ok(p) => {
                            self.chat_state.sticker_dl_failed.remove(&filehash);
                            self.cache.set_sticker_local_path(&filehash, Some(p));
                            self.cache_dirty = true;
                        }
                        Err(_) => {
                            self.chat_state.sticker_dl_failed.insert(filehash.clone());
                            self.cache.set_sticker_local_path(&filehash, None);
                        }
                    }
                }
                BackendEvent::MessageReceived(msg) => {
                    let chat_jid = self.cache.canonical_chat_jid(&msg.chat_jid);
                    let msg_sender = self.cache.canonical_chat_jid(&msg.sender_jid);
                    let from_me = msg.from_me;
                    if !from_me {
                        if !chat_jid.ends_with("@g.us") {
                            self.typing_states.remove(&chat_jid);
                        } else if !msg_sender.is_empty()
                            && let Some(entries) = self.typing_states.get_mut(&chat_jid)
                        {
                            entries.retain(|(s, _, _)| s != &msg_sender);
                            if entries.is_empty() {
                                self.typing_states.remove(&chat_jid);
                            }
                        }
                    }
                    let actively_reading =
                        actively_focused && self.active_chat.as_deref() == Some(chat_jid.as_str());
                    let active_for_unread = actively_reading.then_some(chat_jid.as_str());
                    self.cache.upsert_message(msg, active_for_unread, true);
                    if chat_jid.ends_with("@g.us")
                        && self.cache.display_name(&chat_jid) == "Group Chat"
                        && matches!(self.conn, ConnectionState::Connected { .. })
                        && self.unnamed_groups_requested.insert(chat_jid.clone())
                    {
                        let _ = self.cmd_tx.send(UiCommand::FetchChatProfile {
                            chat_jid: chat_jid.clone(),
                            is_group: true,
                        });
                    }
                    if actively_reading && !from_me {
                        self.dispatch_mark_chat_read(&chat_jid, true);
                    }
                    self.cache_dirty = true;
                }
                BackendEvent::LidMapping { lid, pn } => {
                    if let Some((old_lid, new_pn)) = self.cache.upsert_lid_mapping(&lid, &pn)
                        && self.active_chat.as_deref() == Some(old_lid.as_str())
                    {
                        self.active_chat = Some(new_pn);
                    }
                    self.cache_dirty = true;
                }
                BackendEvent::AuthoritativeLidMappings(pairs) => {
                    let merges = self.cache.apply_authoritative_lid_mappings(pairs);
                    if let Some(active) = self.active_chat.as_deref()
                        && let Some((_, new_pn)) = merges.iter().find(|(old, _)| old == active)
                    {
                        self.active_chat = Some(new_pn.clone());
                    }
                    self.cache_dirty = true;
                }
                BackendEvent::MessageReaction {
                    chat_jid,
                    target_msg_id,
                    sender_jid,
                    emoji,
                } => {
                    self.cache
                        .apply_reaction(&chat_jid, &target_msg_id, &sender_jid, &emoji);
                    self.cache_dirty = true;
                }
                BackendEvent::MessageEdited {
                    chat_jid,
                    target_msg_id,
                    new_text,
                } => {
                    self.cache.apply_edit(&chat_jid, &target_msg_id, &new_text);
                    self.cache_dirty = true;
                }
                BackendEvent::MessageRevoked {
                    chat_jid,
                    target_msg_id,
                } => {
                    self.cache.apply_revoke(&chat_jid, &target_msg_id);
                    self.cache_dirty = true;
                }
                BackendEvent::MessageDeletedForMe { chat_jid, msg_id } => {
                    self.cache.delete_message_locally(&chat_jid, &msg_id);
                    self.cache_dirty = true;
                }
                BackendEvent::ReceiptUpdated {
                    chat_jid,
                    msg_ids,
                    status,
                    actor_jid,
                    timestamp,
                    played,
                } => {
                    self.cache.apply_receipt(
                        &chat_jid,
                        &msg_ids,
                        status,
                        actor_jid.as_deref(),
                        timestamp,
                        played,
                    );
                    self.cache_dirty = true;
                }
                BackendEvent::ViewOnceOpened { chat_jid, msg_ids } => {
                    self.cache.mark_view_once_opened(&chat_jid, &msg_ids);
                    self.cache_dirty = true;
                }
                BackendEvent::TypingChanged {
                    chat_jid,
                    sender_jid,
                    activity,
                } => {
                    let chat_jid = self.cache.canonical_chat_jid(&chat_jid);
                    let mut sender_jid = self.cache.canonical_chat_jid(&sender_jid);
                    if sender_jid.is_empty() && !chat_jid.ends_with("@g.us") {
                        sender_jid = chat_jid.clone();
                    }
                    let is_self = !sender_jid.is_empty()
                        && ((!self.cache.own_jid.is_empty() && sender_jid == self.cache.own_jid)
                            || (!self.cache.own_lid.is_empty() && sender_jid == self.cache.own_lid));
                    if !is_self && !chat_jid.is_empty() {
                        if activity == TypingActivity::Idle {
                            if !chat_jid.ends_with("@g.us") {
                                self.typing_states.remove(&chat_jid);
                            } else if let Some(entries) = self.typing_states.get_mut(&chat_jid) {
                                entries.retain(|(s, _, _)| s != &sender_jid);
                                if entries.is_empty() {
                                    self.typing_states.remove(&chat_jid);
                                }
                            }
                        } else {
                            let entries = self.typing_states.entry(chat_jid.clone()).or_default();
                            if !chat_jid.ends_with("@g.us") {
                                entries.clear();
                            } else {
                                entries.retain(|(s, _, _)| s != &sender_jid);
                            }
                            entries.push((sender_jid, activity, Instant::now()));
                        }
                    }
                }
                BackendEvent::PinChanged {
                    chat_jid,
                    pinned,
                    pinned_at,
                } => {
                    self.cache.set_pinned_at(&chat_jid, pinned, pinned_at);
                    self.cache_dirty = true;
                }
                BackendEvent::MuteChanged { chat_jid, muted } => {
                    self.cache.set_muted(&chat_jid, muted);
                    self.cache_dirty = true;
                    let focused = ctx.input(|i| i.focused);
                    self.sync_notify_policy(focused);
                }
                BackendEvent::ArchiveChanged {
                    chat_jid,
                    archived,
                    range_ts,
                    from_full_sync,
                } => {
                    self.cache
                        .apply_archive_sync(&chat_jid, archived, range_ts, from_full_sync);
                    self.cache_dirty = true;
                }
                BackendEvent::UnarchiveChatsSettingChanged { unarchive_chats } => {
                    self.cache.keep_chats_archived = !unarchive_chats;
                    self.cache_dirty = true;
                }
                BackendEvent::ReadStateChanged {
                    chat_jid,
                    read,
                    range_ts,
                    from_full_sync,
                } => {
                    self.cache
                        .apply_read_state_sync(&chat_jid, read, range_ts, from_full_sync);
                    self.cache_dirty = true;
                }
                BackendEvent::MessageStarChanged {
                    chat_jid,
                    msg_id,
                    starred,
                } => {
                    self.cache.set_message_starred(&chat_jid, &msg_id, starred);
                    self.cache_dirty = true;
                }
                BackendEvent::ChatCleared {
                    chat_jid,
                    range_ts,
                    delete_starred,
                } => {
                    self.cache
                        .clear_chat_messages_range(&chat_jid, range_ts, delete_starred);
                    self.cache_dirty = true;
                }
                BackendEvent::ChatDeleted { chat_jid, range_ts } => {
                    let canon = self.cache.canonical_chat_jid(&chat_jid);
                    if self.cache.delete_chat_range(&chat_jid, range_ts) {
                        if self.active_chat.as_deref() == Some(canon.as_str())
                            || self.active_chat.as_deref() == Some(chat_jid.as_str())
                        {
                            self.active_chat = None;
                            self.chat_state.show_contact_info = false;
                            self.chat_state.discard_composer_for_chat(&canon, true);
                        } else {
                            self.chat_state.discard_composer_for_chat(&canon, false);
                        }
                        self.cache_dirty = true;
                    }
                }
                BackendEvent::ContactBlockChanged { chat_jid, blocked } => {
                    self.cache.set_blocked(&chat_jid, blocked);
                    self.cache_dirty = true;
                }
                BackendEvent::PresenceChanged {
                    chat_jid,
                    online,
                    last_seen,
                } => {
                    self.presences
                        .insert(chat_jid, ChatPresenceInfo { online, last_seen });
                }
                BackendEvent::ChatProfileLoaded { chat_jid, result } => {
                    let canon = self.cache.canonical_chat_jid(&chat_jid);
                    self.chat_state.group_members_loading.remove(&canon);
                    self.chat_state.group_members_loading.remove(&chat_jid);
                    let target_jid = self
                        .chat_state
                        .inspected_contact_jid
                        .as_deref()
                        .or(self.active_chat.as_deref());
                    let is_open_active = self.chat_state.show_contact_info
                        && (target_jid == Some(canon.as_str())
                            || target_jid == Some(chat_jid.as_str()));
                    if is_open_active {
                        self.chat_state.profile_loading = false;
                        self.chat_state.profile_loaded_jid = Some(chat_jid.clone());
                    }
                    match result {
                        Ok(upd) => {
                            if upd.participants.is_some() {
                                self.chat_state.group_members_fetched.insert(canon.clone());
                            }
                            if is_open_active {
                                self.chat_state.profile_error = None;
                            }
                            self.cache.apply_profile_update(&chat_jid, &upd);
                            self.cache_dirty = true;
                        }
                        Err(err) => {
                            if is_open_active {
                                self.chat_state.profile_error = Some(err);
                            }
                        }
                    }
                }
                BackendEvent::AvatarLoaded { jid, outcome } => {
                    self.avatars.on_avatar_loaded(ctx, &jid, outcome);
                }
                BackendEvent::FullAvatarLoaded { jid, path } => {
                    self.lightbox_state.on_full_avatar_loaded(&jid, path);
                }
                BackendEvent::AppStateSnapshotStarted => {
                    self.cache.begin_appstate_snapshot();
                }
                BackendEvent::AppStateSyncFinished {
                    contacts_synced,
                    chat_flags_synced,
                    note,
                    retryable_count,
                    flags_snapshot_complete,
                } => {
                    self.appstate_snapshot_in_flight = false;
                    if contacts_synced {
                        self.cache.phonebook_synced = true;
                    }
                    if chat_flags_synced {
                        self.cache.chat_flags_synced = true;
                    }
                    self.cache.finish_appstate_snapshot(flags_snapshot_complete);
                    self.cache.reconcile_chat_list_summaries();
                    if retryable_count > 0 && self.appstate_retry_attempts < 4 {
                        let delays = [4_u64, 10, 20, 40];
                        let delay = delays
                            .get(self.appstate_retry_attempts as usize)
                            .copied()
                            .unwrap_or(40);
                        self.next_appstate_retry_at =
                            Some(Instant::now() + Duration::from_secs(delay));
                        self.appstate_retry_attempts =
                            self.appstate_retry_attempts.saturating_add(1);
                    } else if retryable_count == 0 {
                        self.appstate_retry_attempts = 0;
                        self.next_appstate_retry_at = None;
                    }
                    self.cache_dirty = true;
                    if !note.is_empty() {
                        self.toast_banner = Some((note, false, Instant::now()));
                    }
                }
                BackendEvent::OfflineSyncCompleted => {
                    self.offline_sync_completed_at = Some(Instant::now());
                    self.offline_sync_interrupted = false;
                    self.cache.reconcile_chat_list_summaries();
                    self.cache_dirty = true;
                    if matches!(self.conn, ConnectionState::Connected { .. }) {
                        let need_full_snapshot =
                            !self.cache.phonebook_synced || !self.cache.chat_flags_synced;
                        self.request_appstate_sync(need_full_snapshot, true);
                        let _ = self.cmd_tx.send(UiCommand::SyncAllGroups);
                        let _ = self.cmd_tx.send(UiCommand::SyncCommunities);
                    }
                }
                BackendEvent::OfflineSyncInterrupted => {
                    self.offline_sync_interrupted = true;
                    self.next_appstate_retry_at = Some(Instant::now() + Duration::from_secs(4));
                }
                BackendEvent::DirtyStateReceived {
                    sync_groups,
                    sync_appstate,
                } => {
                    if matches!(self.conn, ConnectionState::Connected { .. }) {
                        if sync_groups {
                            let _ = self.cmd_tx.send(UiCommand::SyncAllGroups);
                        }
                        if sync_appstate {
                            let need_full_snapshot =
                                !self.cache.phonebook_synced || !self.cache.chat_flags_synced;
                            self.request_appstate_sync(need_full_snapshot, true);
                        }
                    }
                }
                BackendEvent::GroupsMetadataSynced {
                    group_subjects,
                    community_parent_jids,
                } => {
                    self.groups_synced_this_session = true;
                    self.cache
                        .apply_groups_metadata_sync(group_subjects, community_parent_jids);
                    if let Some(active) = self.active_chat.take() {
                        if self.cache.chats.contains_key(&active) {
                            self.active_chat = Some(active);
                        } else {
                            self.chat_state.discard_composer_for_chat(&active, true);
                        }
                    }
                    self.cache_dirty = true;
                }
                BackendEvent::CommunitiesSynced {
                    communities,
                    subgroup_links,
                } => {
                    self.communities_state.loading_communities = false;
                    self.sidebar_state.loading_communities = false;
                    self.cache.apply_communities_sync(communities, subgroup_links);
                    if let Some(ref sel) = self.communities_state.selected_community
                        && !self.cache.communities.contains_key(sel)
                    {
                        self.communities_state.selected_community = None;
                        self.sidebar_state.selected_community = None;
                    }
                    self.cache_dirty = true;
                }
                BackendEvent::CommunitySubgroupsLoaded {
                    community_jid,
                    subgroups,
                    description,
                    participant_count,
                    error,
                } => {
                    self.communities_state.loading_subgroups.remove(&community_jid);
                    if let Some(err) = error {
                        self.toast_banner = Some((err, true, Instant::now()));
                    } else {
                        self.cache.apply_community_subgroups(
                            &community_jid,
                            subgroups,
                            description,
                            participant_count,
                        );
                        self.cache_dirty = true;
                    }
                }
                BackendEvent::CommunityActionResult {
                    community_jid,
                    subgroup_jid,
                    joined_subject,
                    notice,
                    is_error,
                } => {
                    if let Some(ref sg) = subgroup_jid {
                        self.communities_state.joining_subgroups.remove(sg);
                    }
                    self.toast_banner = Some((notice, is_error, Instant::now()));
                    if !is_error {
                        if let (Some(cjid), Some(sjid)) = (&community_jid, &subgroup_jid)
                            && let Some(subj) = joined_subject
                        {
                            let sg_kind = self
                                .cache
                                .communities
                                .get(cjid)
                                .and_then(|c| c.subgroups.iter().find(|s| &s.jid == sjid))
                                .map(|s| s.kind);
                            self.cache.upsert_chat(ChatSummary {
                                jid: sjid.clone(),
                                name: subj,
                                is_group: true,
                                last_timestamp: chrono::Utc::now().timestamp(),
                                community_parent_jid: Some(cjid.clone()),
                                community_subgroup_kind: sg_kind,
                                ..Default::default()
                            });
                            let _ = self.cmd_tx.send(UiCommand::FetchCommunitySubgroups {
                                community_jid: cjid.clone(),
                            });
                            self.cache_dirty = true;
                        } else if let Some(cjid) = community_jid
                            && subgroup_jid.is_none()
                        {
                            self.communities_state.selected_community = Some(cjid.clone());
                            self.sidebar_state.selected_community = Some(cjid.clone());
                            let _ = self.cmd_tx.send(UiCommand::FetchCommunitySubgroups {
                                community_jid: cjid,
                            });
                        }
                    }
                }
                BackendEvent::AppStateSyncNeedsRetry => {
                    if matches!(self.conn, ConnectionState::Connected { .. })
                        && self
                            .last_appstate_retry
                            .is_none_or(|t| t.elapsed() >= Duration::from_secs(8))
                    {
                        self.last_appstate_retry = Some(Instant::now());
                        let need_full_snapshot =
                            !self.cache.phonebook_synced || !self.cache.chat_flags_synced;
                        self.request_appstate_sync(need_full_snapshot, true);
                    }
                }
                BackendEvent::ContactRemoved { jid } => {
                    self.cache.remove_contact(&jid);
                    self.cache_dirty = true;
                }
                BackendEvent::ContactSyncRequested => {
                    if matches!(self.conn, ConnectionState::Connected { .. }) {
                        let need_full_snapshot =
                            !self.cache.phonebook_synced || !self.cache.chat_flags_synced;
                        self.request_appstate_sync(need_full_snapshot, true);
                    }
                }
                BackendEvent::GroupMetadataRefreshNeeded { group_jid } => {
                    let canon = self.cache.canonical_chat_jid(&group_jid);
                    self.chat_state.group_members_fetched.remove(&canon);
                    self.chat_state.group_members_fetched.remove(&group_jid);
                    self.chat_state.group_members_loading.remove(&canon);
                    self.chat_state.group_members_loading.remove(&group_jid);
                    if self.active_chat.as_deref() == Some(canon.as_str()) {
                        self.ensure_group_participants_loaded(&canon);
                    } else if matches!(self.conn, ConnectionState::Connected { .. }) {
                        let _ = self.cmd_tx.send(UiCommand::FetchChatProfile {
                            chat_jid: group_jid,
                            is_group: true,
                        });
                    }
                }
                BackendEvent::MessageTextSynced {
                    chat_jid,
                    temp_id,
                    real_id,
                    text,
                } => {
                    self.cache
                        .sync_sent_message_text(&chat_jid, &temp_id, real_id.as_deref(), &text);
                    self.cache_dirty = true;
                }
                BackendEvent::MessageSendResult {
                    chat_jid,
                    temp_id,
                    real_id,
                    error,
                } => {
                    if let Some(err) = &error {
                        self.toast_banner = Some((err.clone(), true, Instant::now()));
                    }
                    if let Some(ref rid) = real_id {
                        self.chat_state.rename_message_id(&temp_id, rid);
                    }
                    self.cache
                        .replace_temp_message(&chat_jid, &temp_id, real_id, error);
                    self.cache_dirty = true;
                }
                BackendEvent::ViewOnceMediaReady {
                    chat_jid,
                    msg_id,
                    kind,
                    temp_path,
                    error,
                } => {
                    let canon = self.cache.canonical_chat_jid(&chat_jid);
                    if let Some(list_arc) = self.cache.messages.get_mut(&canon)
                        && let Some(m) = Arc::make_mut(list_arc).iter_mut().find(|x| x.id == msg_id)
                        && let Some(att) = m.media.as_mut()
                    {
                        att.downloading = false;
                    }
                    if let Some(path) = temp_path {
                        let sender_title = self
                            .cache
                            .messages
                            .get(&canon)
                            .and_then(|list| list.iter().find(|m| m.id == msg_id))
                            .map(|m| {
                                if m.from_me {
                                    "You".to_string()
                                } else {
                                    self.cache.resolve_sender_name(&m.sender_jid, &m.sender_name)
                                }
                            })
                            .unwrap_or_else(|| self.cache.display_name(&canon));
                        self.cache
                            .mark_view_once_opened(&canon, std::slice::from_ref(&msg_id));
                        self.cache_dirty = true;
                        self.chat_state.stop_inline_video();
                        self.lightbox_state
                            .open_view_once(sender_title, kind, path);
                    } else if let Some(err) = error {
                        self.toast_banner = Some((err, true, Instant::now()));
                    }
                }
                BackendEvent::PollCreatedMeta {
                    chat_jid,
                    msg_id,
                    creator_jid,
                    message_secret,
                } => {
                    self.cache
                        .set_poll_meta(&chat_jid, &msg_id, creator_jid, message_secret);
                    self.cache_dirty = true;
                }
                BackendEvent::PollVoteUpdated {
                    chat_jid,
                    poll_msg_id,
                    voter_jid,
                    selected_options,
                } => {
                    self.cache
                        .apply_poll_vote(&chat_jid, &poll_msg_id, &voter_jid, selected_options);
                    self.cache_dirty = true;
                }
                BackendEvent::MediaDownloaded {
                    chat_jid,
                    msg_id,
                    result,
                    silent,
                } => {
                    let canon = self.cache.canonical_chat_jid(&chat_jid);
                    match result {
                        Ok(path) => {
                            self.cache
                                .set_media_local_path(&chat_jid, &msg_id, Some(path.clone()));
                            self.lightbox_state
                                .on_media_downloaded(&chat_jid, &msg_id, &path);
                            if self
                                .chat_state
                                .pending_inline_video
                                .as_ref()
                                .is_some_and(|(c, m)| (c == &canon || c == &chat_jid) && m == &msg_id)
                            {
                                self.chat_state.start_inline_video(
                                    chat_jid.clone(),
                                    msg_id.clone(),
                                    path.clone(),
                                    ctx.clone(),
                                );
                            }
                            self.cache_dirty = true;
                            if self
                                .pending_copy_photo
                                .as_ref()
                                .is_some_and(|(c, m)| c == &canon && m == &msg_id)
                            {
                                self.pending_copy_photo = None;
                                match crate::clipboard::copy_image_file_to_clipboard(ctx, &path) {
                                    Ok(()) => {
                                        self.toast_banner = Some((
                                            "Photo copied to clipboard".to_string(),
                                            false,
                                            Instant::now(),
                                        ));
                                    }
                                    Err(err) => {
                                        self.toast_banner = Some((err, true, Instant::now()));
                                    }
                                }
                            } else if self
                                .pending_save_media
                                .as_ref()
                                .is_some_and(|(c, m, _)| c == &canon && m == &msg_id)
                                && let Some((_, _, pick_location)) = self.pending_save_media.take()
                            {
                                self.save_media_for_message(ctx, &canon, &msg_id, pick_location);
                            }
                        }
                        Err(err) => {
                            if self
                                .chat_state
                                .pending_inline_video
                                .as_ref()
                                .is_some_and(|(c, m)| (c == &canon || c == &chat_jid) && m == &msg_id)
                            {
                                self.chat_state.pending_inline_video = None;
                            }
                            self.cache.set_media_local_path(&chat_jid, &msg_id, None);
                            if self
                                .pending_copy_photo
                                .as_ref()
                                .is_some_and(|(c, m)| c == &canon && m == &msg_id)
                            {
                                self.pending_copy_photo = None;
                                self.toast_banner = Some((err, true, Instant::now()));
                            } else if self
                                .pending_save_media
                                .as_ref()
                                .is_some_and(|(c, m, _)| c == &canon && m == &msg_id)
                            {
                                self.pending_save_media = None;
                                self.toast_banner = Some((err, true, Instant::now()));
                            } else if !silent {
                                self.toast_banner = Some((err, true, Instant::now()));
                            }
                        }
                    }
                }
                BackendEvent::StatusReceived(item) => {
                    self.cache.upsert_status(item);
                    self.cache_dirty = true;
                }
                BackendEvent::DocumentPreviewReady {
                    chat_jid,
                    msg_id,
                    result,
                } => {
                    let canon = self.cache.canonical_chat_jid(&chat_jid);
                    let (filename, mime_type) = self
                        .cache
                        .messages
                        .get(&canon)
                        .or_else(|| self.cache.messages.get(&chat_jid))
                        .and_then(|list| list.iter().find(|m| m.id == msg_id))
                        .and_then(|m| m.media.as_ref())
                        .map(|a| (a.filename.clone(), a.mime_type.clone()))
                        .unwrap_or_default();
                    self.lightbox_state.on_document_preview_ready(
                        ctx,
                        &canon,
                        &msg_id,
                        &filename,
                        &mime_type,
                        result.clone(),
                    );
                    self.lightbox_state.on_document_preview_ready(
                        ctx,
                        &chat_jid,
                        &msg_id,
                        &filename,
                        &mime_type,
                        result,
                    );
                }
                BackendEvent::StatusRevoked { status_id } => {
                    self.cache.remove_status(&status_id);
                    if self
                        .status_state
                        .video_player
                        .as_ref()
                        .is_some_and(|(id, _)| id == &status_id)
                    {
                        self.status_state.stop_video();
                    }
                    self.cache_dirty = true;
                }
                BackendEvent::StatusMediaDownloaded { status_id, result } => match result {
                    Ok(path) => {
                        self.status_state.failed_media.remove(&status_id);
                        self.status_state.failed_paths.remove(&path);
                        self.cache.set_status_media_path(&status_id, Some(path));
                        self.cache_dirty = true;
                    }
                    Err(err) => {
                        self.status_state.failed_media.insert(status_id.clone());
                        self.cache.set_status_media_path(&status_id, None);
                        self.toast_banner = Some((err, true, Instant::now()));
                    }
                },
                BackendEvent::StatusActionError(err) => {
                    self.toast_banner = Some((err, true, Instant::now()));
                }
                BackendEvent::PushNameUpdated { jid, name } => {
                    if !jid.is_empty() {
                        self.cache.upsert_push_name(&jid, &name);
                        self.cache_dirty = true;
                    } else if let ConnectionState::Connected { own_jid, .. } = &self.conn {
                        self.conn = ConnectionState::Connected {
                            own_jid: own_jid.clone(),
                            push_name: name.clone(),
                        };
                        self.settings_state.name_draft = name;
                    }
                }
                BackendEvent::IncomingCallOffer {
                    call_id,
                    peer_jid,
                    caller_name,
                    is_video,
                    is_group,
                } => {
                    let peer_name = caller_name
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| self.cache.display_name(&peer_jid));
                    self.call_state.local_tex = None;
                    self.call_state.remote_tex.clear();
                    self.call_state.active = Some(ActiveCallUi {
                        call_id,
                        peer_jid,
                        peer_name,
                        is_video,
                        is_group,
                        phase: CallPhaseUi::IncomingRinging,
                        outgoing: false,
                        muted: false,
                        camera_enabled: false,
                        minimized: false,
                        has_mic: true,
                        has_speaker: true,
                        has_camera: true,
                        participants: Vec::new(),
                        started_at: Instant::now(),
                        connected_at: None,
                        mic_level: None,
                        remote_level: None,
                        local_video: None,
                        remote_videos: None,
                    });
                }
                BackendEvent::CallStarted {
                    call_id,
                    peer_jid,
                    outgoing,
                    is_video,
                    is_group,
                    has_mic,
                    has_speaker,
                    has_camera,
                    mic_level,
                    remote_level,
                    local_video,
                    remote_videos,
                } => {
                    self.call_state.local_tex = None;
                    self.call_state.remote_tex.clear();
                    self.call_state.active = Some(ActiveCallUi {
                        call_id,
                        peer_jid: peer_jid.clone(),
                        peer_name: self.cache.display_name(&peer_jid),
                        is_video,
                        is_group,
                        phase: if outgoing {
                            CallPhaseUi::Dialing
                        } else {
                            CallPhaseUi::Connected
                        },
                        outgoing,
                        muted: false,
                        camera_enabled: is_video && has_camera,
                        minimized: false,
                        has_mic,
                        has_speaker,
                        has_camera,
                        participants: Vec::new(),
                        started_at: Instant::now(),
                        connected_at: (!outgoing).then(Instant::now),
                        mic_level: Some(mic_level),
                        remote_level: Some(remote_level),
                        local_video,
                        remote_videos,
                    });
                }
                BackendEvent::CallParticipantsUpdated {
                    call_id,
                    participants,
                } => {
                    if let Some(call) = self.call_state.active.as_mut()
                        && call.call_id == call_id
                    {
                        call.participants = participants;
                    }
                }
                BackendEvent::CallConnected { call_id } => {
                    if let Some(call) = self.call_state.active.as_mut()
                        && (call.call_id == call_id || call.call_id.is_empty())
                    {
                        call.phase = CallPhaseUi::Connected;
                        if call.connected_at.is_none() {
                            call.connected_at = Some(Instant::now());
                        }
                    }
                }
                BackendEvent::CallEnded {
                    call_id,
                    peer_jid,
                    reason,
                    duration_secs,
                } => {
                    let prev_active = if self
                        .call_state
                        .active
                        .as_ref()
                        .is_some_and(|c| c.call_id == call_id || call_id.is_empty())
                    {
                        self.call_state.local_tex = None;
                        self.call_state.remote_tex.clear();
                        self.call_state.active.take()
                    } else {
                        None
                    };
                    let prev_peer = prev_active
                        .as_ref()
                        .map(|c| c.peer_jid.clone())
                        .filter(|p| !p.is_empty());
                    let eff_peer = if !peer_jid.is_empty()
                        && !crate::cache::is_ephemeral_call_room_jid(&peer_jid)
                    {
                        peer_jid.clone()
                    } else if let Some(prev) = prev_peer
                        .as_ref()
                        .filter(|p| !crate::cache::is_ephemeral_call_room_jid(p))
                    {
                        prev.clone()
                    } else if !peer_jid.is_empty() {
                        peer_jid.clone()
                    } else {
                        prev_peer.unwrap_or_default()
                    };
                    let eff_id = if !call_id.is_empty() {
                        call_id.clone()
                    } else {
                        prev_active
                            .as_ref()
                            .map(|c| c.call_id.clone())
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| {
                                format!("local_{}", chrono::Utc::now().timestamp_millis())
                            })
                    };
                    if !eff_peer.is_empty() {
                        let from_me = prev_active.as_ref().is_some_and(|c| c.outgoing);
                        let is_video = prev_active.as_ref().is_some_and(|c| c.is_video);
                        let lower_reason = reason.to_ascii_lowercase();
                        let outcome = if duration_secs.is_some() {
                            "Connected"
                        } else if lower_reason.contains("missed") {
                            "Missed"
                        } else if lower_reason.contains("declined") {
                            "Declined"
                        } else if lower_reason.contains("another device")
                            || lower_reason.contains("elsewhere")
                        {
                            "Answered elsewhere"
                        } else if lower_reason.contains("failed") {
                            "Failed"
                        } else {
                            "Ended"
                        };
                        self.cache.upsert_call_log(CallLogEntry {
                            call_id: eff_id,
                            peer_jid: eff_peer.clone(),
                            from_me,
                            is_video,
                            timestamp: chrono::Utc::now().timestamp(),
                            duration_secs: duration_secs.filter(|&d| d > 0),
                            outcome: outcome.to_string(),
                        });
                        self.cache_dirty = true;
                    }
                    let note = if let Some(secs) = duration_secs {
                        format!(
                            "Call with {} ended ({})",
                            self.cache.display_name(&eff_peer),
                            format_call_elapsed(secs as u64)
                        )
                    } else if !reason.trim().is_empty() {
                        format!("Call ended: {}", reason)
                    } else {
                        String::new()
                    };
                    if !note.is_empty() {
                        self.toast_banner = Some((note, false, Instant::now()));
                    }
                }
                BackendEvent::CallLogSynced(entry) => {
                    self.cache.upsert_call_log(entry);
                    self.cache_dirty = true;
                }
                BackendEvent::SessionReset => {
                    self.reset_session_state();
                    self.cache_dirty = true;
                    if self.screenshot_out.is_none() {
                        let _ = self.cache.save_atomic(&self.cache_path);
                    }
                }
                BackendEvent::GroupJoined {
                    jid,
                    pending_approval,
                } => {
                    if !self.cache.chats.contains_key(&jid) {
                        self.cache.upsert_chat(ChatSummary {
                            jid: jid.clone(),
                            name: jid.split('@').next().unwrap_or("Group").to_string(),
                            is_group: true,
                            last_timestamp: chrono::Utc::now().timestamp(),
                            ..Default::default()
                        });
                        self.cache_dirty = true;
                    }
                    if pending_approval {
                        self.toast_banner = Some((
                            "Join request sent (awaiting admin approval).".to_string(),
                            false,
                            Instant::now(),
                        ));
                    } else {
                        self.select_chat_and_sync(jid);
                        self.toast_banner = Some((
                            "Joined group.".to_string(),
                            false,
                            Instant::now(),
                        ));
                    }
                }
                BackendEvent::GroupInviteLink { chat_jid, result } => match result {
                    Ok(link) => {
                        let gname = self.cache.display_name(&chat_jid);
                        ctx.copy_text(link);
                        self.toast_banner = Some((
                            format!("Invite link copied for {gname}"),
                            false,
                            Instant::now(),
                        ));
                    }
                    Err(err) => {
                        self.toast_banner = Some((err, true, Instant::now()));
                    }
                },
                BackendEvent::ToastError(msg) => {
                    self.toast_banner = Some((msg, true, Instant::now()));
                }
                BackendEvent::ToastInfo(msg) => {
                    self.toast_banner = Some((msg, false, Instant::now()));
                }
            }
        }
    }

    fn toggle_pin_and_sync(&mut self, jid: String) {
        let (pinned, evicted) = self.cache.toggle_pin(&jid);
        self.cache_dirty = true;
        let _ = self.cmd_tx.send(UiCommand::SyncPinChat {
            chat_jid: jid,
            pinned,
            unpin_jids: evicted,
        });
    }

    fn handle_chat_action(&mut self, action: ChatAction) {
        match action {
            ChatAction::None => {}
            ChatAction::BackToChatList => {
                self.chat_state.show_contact_info = false;
            }
            ChatAction::TogglePin(jid) => {
                self.toggle_pin_and_sync(jid);
            }
            ChatAction::ToggleMute(jid) => {
                let muted = self.cache.toggle_chat_mute(&jid);
                self.cache_dirty = true;
                self.sync_notify_policy(true);
                let _ = self.cmd_tx.send(UiCommand::SyncMuteChat {
                    chat_jid: jid,
                    muted,
                    duration_secs: None,
                });
            }
            ChatAction::MuteChatFor {
                chat_jid,
                duration_secs,
            } => {
                self.cache.set_muted(&chat_jid, true);
                self.cache_dirty = true;
                self.sync_notify_policy(true);
                let _ = self.cmd_tx.send(UiCommand::SyncMuteChat {
                    chat_jid,
                    muted: true,
                    duration_secs,
                });
            }
            ChatAction::JoinGroupInvite(code) => {
                self.handle_wa_link(WaLinkTarget::GroupInvite { code });
            }
            ChatAction::SendVoiceNote {
                chat_jid,
                ogg_bytes,
                duration_secs,
                waveform,
                reply_to,
                view_once,
            } => {
                self.send_voice_note_message(
                    chat_jid,
                    ogg_bytes,
                    duration_secs,
                    waveform,
                    reply_to,
                    view_once,
                );
            }
            ChatAction::VoiceRecordError(text) => {
                self.toast_banner = Some((text, true, Instant::now()));
            }
            ChatAction::OpenWaLink(target) => {
                self.handle_wa_link(target);
            }
            ChatAction::OpenMediaLightbox {
                chat_jid,
                msg_id,
                auto_open_video,
            } => {
                self.open_media_lightbox(chat_jid, msg_id, auto_open_video);
            }
            ChatAction::OpenDocumentPreview { chat_jid, msg_id } => {
                if let Some(ctx) = self.egui_ctx_slot.lock().ok().and_then(|g| g.clone()) {
                    self.open_document_preview(&ctx, chat_jid, msg_id);
                }
            }
            ChatAction::SaveDocumentPreview { chat_jid, msg_id } => {
                if let Some(ctx) = self.egui_ctx_slot.lock().ok().and_then(|g| g.clone()) {
                    self.save_document_preview_or_media(&ctx, &chat_jid, &msg_id);
                }
            }
            ChatAction::OpenDocumentExternal { chat_jid, msg_id } => {
                self.open_document_external(&chat_jid, &msg_id);
            }
            ChatAction::OpenForwardModal(msg) => {
                self.chat_state.forward_msg = Some(msg);
                self.chat_state.forward_search.clear();
            }
            ChatAction::OpenAlbumLightbox {
                chat_jid,
                msg_id,
                album_ids,
                grid_mode,
            } => {
                self.open_album_lightbox(chat_jid, msg_id, album_ids, grid_mode);
            }
            ChatAction::DownloadAlbum { chat_jid, msg_ids } => {
                if let Some(list_arc) = self.cache.messages.get_mut(&chat_jid) {
                    let list = Arc::make_mut(list_arc);
                    for mid in msg_ids {
                        if let Some(m) = list.iter_mut().find(|x| x.id == mid) {
                            let sender_jid = m.sender_jid.clone();
                            let from_me = m.from_me;
                            if let Some(media) = m.media.as_mut()
                                && media.local_path.is_none()
                                && !media.downloading
                                && media.can_download()
                            {
                                media.downloading = true;
                                let _ = self.cmd_tx.send(UiCommand::DownloadMedia {
                                    chat_jid: chat_jid.clone(),
                                    msg_id: mid,
                                    sender_jid,
                                    from_me,
                                    media: media.clone(),
                                    silent: true,
                                });
                            }
                        }
                    }
                }
            }
            ChatAction::JumpToMessage { chat_jid, msg_id } => {
                if self.active_chat.as_deref() != Some(chat_jid.as_str()) {
                    self.select_chat_and_sync(chat_jid);
                }
                self.chat_state.jump_to_msg_id = Some(msg_id);
            }
            ChatAction::FetchOlderHistory(jid) => {
                self.request_older_history_for_chat(&jid, 50, true);
            }
            ChatAction::OpenAvatarLightbox {
                jid,
                fallback_jid,
                is_group,
                name,
            } => {
                self.open_avatar_lightbox(jid, fallback_jid, is_group, name);
            }
            ChatAction::StartCall { chat_jid, is_video } => {
                if self.call_state.active.is_some() {
                    self.toast_banner = Some((
                        "Finish the current call before starting a new one.".to_string(),
                        true,
                        Instant::now(),
                    ));
                } else {
                    self.chat_state.stop_inline_video();
                    self.status_state.stop_video();
                    self.lightbox_state.stop_video();
                    self.call_state.local_tex = None;
                    self.call_state.remote_tex.clear();
                    self.call_state.active = Some(ActiveCallUi {
                        call_id: String::new(),
                        peer_jid: chat_jid.clone(),
                        peer_name: self.cache.display_name(&chat_jid),
                        is_video,
                        is_group: chat_jid.ends_with("@g.us"),
                        phase: CallPhaseUi::Dialing,
                        outgoing: true,
                        muted: false,
                        camera_enabled: is_video,
                        minimized: false,
                        has_mic: true,
                        has_speaker: true,
                        has_camera: is_video,
                        participants: Vec::new(),
                        started_at: Instant::now(),
                        connected_at: None,
                        mic_level: None,
                        remote_level: None,
                        local_video: None,
                        remote_videos: None,
                    });
                    let _ = self.cmd_tx.send(UiCommand::StartCall {
                        peer_jid: chat_jid,
                        is_video,
                    });
                }
            }
            ChatAction::OpenViewOnceMedia {
                chat_jid,
                msg_id,
                sender_jid,
                media,
            } => {
                let canon = self.cache.canonical_chat_jid(&chat_jid);
                let already_opened = self
                    .cache
                    .messages
                    .get(&canon)
                    .and_then(|list| list.iter().find(|m| m.id == msg_id))
                    .is_some_and(ChatMessage::is_view_once_opened);
                if already_opened {
                    self.toast_banner = Some((
                        "View once media has already been opened.".to_string(),
                        false,
                        Instant::now(),
                    ));
                } else if media.view_once_phone_only || !media.can_download() {
                    self.toast_banner = Some((
                        "View once media can only be opened on your phone for privacy.".to_string(),
                        false,
                        Instant::now(),
                    ));
                } else {
                    if let Some(list_arc) = self.cache.messages.get_mut(&canon)
                        && let Some(m) = Arc::make_mut(list_arc).iter_mut().find(|x| x.id == msg_id)
                        && let Some(att) = m.media.as_mut()
                    {
                        att.downloading = true;
                    }
                    let _ = self.cmd_tx.send(UiCommand::OpenViewOnceMedia {
                        chat_jid: canon,
                        msg_id,
                        sender_jid,
                        media,
                    });
                }
            }
            ChatAction::CreatePoll {
                chat_jid,
                question,
                options,
                allow_multiple,
            } => {
                self.chat_state.unread_divider = None;
                self.dispatch_mark_chat_read(&chat_jid, false);
                let was_archived = self
                    .cache
                    .chats
                    .get(&chat_jid)
                    .is_some_and(|c| c.archived);
                let is_pinned = self.cache.chats.get(&chat_jid).is_some_and(|c| c.pinned);
                let temp_id = format!("tmp_{}", chrono::Utc::now().timestamp_micros());
                let sel_count = if allow_multiple {
                    options.len().max(1) as u32
                } else {
                    1
                };
                let msg = ChatMessage {
                    id: temp_id.clone(),
                    chat_jid: chat_jid.clone(),
                    sender_jid: String::new(),
                    sender_name: "You".to_string(),
                    text: String::new(),
                    timestamp: self.cache.next_outgoing_timestamp(),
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
                    poll: Some(PollData {
                        question: question.clone(),
                        options: options.clone(),
                        selectable_count: sel_count,
                        message_secret: None,
                        creator_jid: self.cache.own_jid.clone(),
                        votes: std::collections::HashMap::new(),
                    }),
                    contacts: Vec::new(),
                };
                self.cache
                    .upsert_message(msg, self.active_chat.as_deref(), false);
                self.after_local_send(&chat_jid, was_archived, is_pinned);
                self.cache_dirty = true;
                let _ = self.cmd_tx.send(UiCommand::CreatePoll {
                    chat_jid,
                    temp_id,
                    question,
                    options,
                    allow_multiple,
                });
            }
            ChatAction::VotePoll {
                chat_jid,
                poll_msg_id,
                creator_jid,
                message_secret,
                selected_options,
            } => {
                let voter_key = if !self.cache.own_jid.is_empty() {
                    self.cache.own_jid.clone()
                } else if !self.cache.own_lid.is_empty() {
                    self.cache.own_lid.clone()
                } else {
                    "me".to_string()
                };
                self.cache.apply_poll_vote(
                    &chat_jid,
                    &poll_msg_id,
                    &voter_key,
                    selected_options.clone(),
                );
                self.cache_dirty = true;
                let _ = self.cmd_tx.send(UiCommand::VotePoll {
                    chat_jid,
                    poll_msg_id,
                    creator_jid,
                    message_secret,
                    selected_options,
                });
            }
            ChatAction::SendContacts { chat_jid, contacts } => {
                self.send_contacts_message(chat_jid, contacts);
            }
            ChatAction::OpenContactChat { jid, display_name } => {
                let target = self.cache.canonical_chat_jid(&jid);
                if !display_name.trim().is_empty() {
                    self.cache.upsert_push_name(&target, &display_name);
                }
                if !self.cache.chats.contains_key(&target) {
                    self.cache.upsert_chat(ChatSummary {
                        jid: target.clone(),
                        name: display_name,
                        is_group: false,
                        last_timestamp: chrono::Utc::now().timestamp(),
                        ..Default::default()
                    });
                }
                self.select_chat_and_sync(target);
                self.chat_state.show_contact_info = false;
                self.chat_state.inspected_contact_jid = None;
                self.chat_state.composer_focus_requested = true;
            }
            ChatAction::CopyText { text, toast } => {
                if let Some(ctx) = self.egui_ctx_slot.lock().ok().and_then(|g| g.clone()) {
                    ctx.copy_text(text);
                }
                self.toast_banner = Some((toast, false, Instant::now()));
            }
            ChatAction::CopyPhoto { chat_jid, msg_id } => {
                if let Some(ctx) = self.egui_ctx_slot.lock().ok().and_then(|g| g.clone()) {
                    self.copy_photo_for_message(&ctx, &chat_jid, &msg_id);
                }
            }
            ChatAction::PasteClipboard => {
                let pasted = crate::clipboard::read_clipboard_images_or_files(&self.media_dir);
                if !pasted.is_empty() {
                    for p in pasted {
                        self.chat_state.pending_attachments.push((p, false));
                    }
                    self.chat_state.composer_focus_requested = true;
                }
            }
            ChatAction::SaveMedia {
                chat_jid,
                msg_id,
                pick_location,
            } => {
                if let Some(ctx) = self.egui_ctx_slot.lock().ok().and_then(|g| g.clone()) {
                    self.save_media_for_message(&ctx, &chat_jid, &msg_id, pick_location);
                }
            }
            ChatAction::OpenProfile(jid) => {
                self.chat_state.inspected_contact_jid = None;
                let force = self
                    .cache
                    .chats
                    .get(&jid)
                    .is_some_and(|c| c.is_group && c.participants.is_empty());
                self.request_chat_profile(&jid, force);
            }
            ChatAction::InspectContact { jid, name } => {
                let canon = self.cache.canonical_chat_jid(&jid);
                if !name.trim().is_empty() {
                    self.cache.upsert_push_name(&canon, &name);
                }
                self.chat_state.inspected_contact_jid = Some(canon.clone());
                self.chat_state.show_contact_info = true;
                self.chat_state.profile_tab = crate::ui::chat::ProfileTab::Overview;
                self.chat_state.group_edit_mode = false;
                self.chat_state.confirm_danger_action = None;
                if matches!(self.conn, ConnectionState::Connected { .. }) {
                    let _ = self.cmd_tx.send(UiCommand::SubscribePresence {
                        chat_jid: canon.clone(),
                    });
                }
                self.request_chat_profile(&canon, false);
            }
            ChatAction::ReplyPrivately {
                sender_jid,
                sender_name,
                reply,
            } => {
                let target = self.cache.canonical_chat_jid(&sender_jid);
                if !self.cache.chats.contains_key(&target) {
                    self.cache.upsert_chat(ChatSummary {
                        jid: target.clone(),
                        name: sender_name,
                        is_group: false,
                        last_timestamp: chrono::Utc::now().timestamp(),
                        ..Default::default()
                    });
                }
                self.select_chat_and_sync(target);
                self.chat_state.replying_to = Some(reply);
                self.chat_state.editing_msg = None;
                self.chat_state.composer_focus_requested = true;
            }
            ChatAction::ToggleStar {
                chat_jid,
                msg_id,
                sender_jid,
                from_me,
            } => {
                let starred = self.cache.toggle_message_starred(&chat_jid, &msg_id);
                self.cache_dirty = true;
                let _ = self.cmd_tx.send(UiCommand::SyncStarMessage {
                    chat_jid,
                    msg_id,
                    sender_jid,
                    from_me,
                    starred,
                });
            }
            ChatAction::ForwardToChat { target_jid, msg } => {
                let target_name = self.cache.display_name(&target_jid);
                let next_score = msg.forwarding_score.saturating_add(1).max(1);
                if let Some(media) = &msg.media
                    && let Some(local) = &media.local_path
                {
                    if media.kind == MediaKind::Sticker {
                        self.send_sticker_message(target_jid, local.clone(), next_score);
                    } else {
                        self.send_file_message(
                            target_jid,
                            local.clone(),
                            msg.text.clone(),
                            next_score,
                            false,
                        );
                    }
                } else if !msg.text.trim().is_empty() {
                    self.send_text_message(
                        target_jid,
                        msg.text.clone(),
                        None,
                        Vec::new(),
                        next_score,
                    );
                }
                self.toast_banner = Some((format!("Forwarded to {target_name}"), false, Instant::now()));
            }
            ChatAction::CloseChat => {
                if let Some(prev) = self.active_chat.take() {
                    self.chat_state.stash_composer_for_chat(&prev);
                }
                self.chat_state.show_contact_info = false;
                self.chat_state.inspected_contact_jid = None;
                self.chat_state.show_search = false;
                self.chat_state.search_query.clear();
                self.chat_state.scrolled_up = false;
                self.chat_state.confirm_danger_action = None;
                self.chat_state.forward_msg = None;
                self.chat_state.message_info_modal = None;
                self.chat_state.poll_modal = None;
                self.chat_state.contact_modal = None;
                self.chat_state.camera_modal = None;
            }
            ChatAction::SendText {
                chat_jid,
                text,
                reply_to,
                mentioned_jids,
            } => {
                self.send_text_message(chat_jid, text, reply_to, mentioned_jids, 0);
            }
            ChatAction::SendFiles {
                chat_jid,
                paths,
                caption,
            } => {
                for (idx, path) in paths.into_iter().enumerate() {
                    self.send_file_message(
                        chat_jid.clone(),
                        path,
                        if idx == 0 {
                            caption.clone()
                        } else {
                            String::new()
                        },
                        0,
                        false,
                    );
                }
            }
            ChatAction::SendFile {
                chat_jid,
                path,
                caption,
                view_once,
            } => {
                self.send_file_message(chat_jid, path, caption, 0, view_once);
            }
            ChatAction::SendSticker { chat_jid, path } => {
                self.send_sticker_message(chat_jid, path, 0);
            }
            ChatAction::StartDownload { chat_jid, msg_id } => {
                if let Some(list_arc) = self.cache.messages.get_mut(&chat_jid)
                    && let Some(m) = Arc::make_mut(list_arc).iter_mut().find(|x| x.id == msg_id)
                    && let Some(media) = m.media.as_mut()
                {
                    media.downloading = true;
                }
            }
            ChatAction::SendReaction {
                chat_jid,
                msg_id,
                sender_jid,
                from_me,
                emoji,
            } => {
                let my_jid = self.cache.own_jid.clone();
                self.cache.apply_reaction(
                    &chat_jid,
                    &msg_id,
                    if my_jid.is_empty() { "me" } else { &my_jid },
                    &emoji,
                );
                self.cache_dirty = true;
                let _ = self.cmd_tx.send(UiCommand::SendReaction {
                    chat_jid,
                    msg_id,
                    sender_jid,
                    from_me,
                    emoji,
                });
            }
            ChatAction::EditMessage {
                chat_jid,
                msg_id,
                new_text,
            } => {
                self.cache.apply_edit(&chat_jid, &msg_id, &new_text);
                self.cache_dirty = true;
                let _ = self.cmd_tx.send(UiCommand::EditMessage {
                    chat_jid,
                    msg_id,
                    new_text,
                });
            }
            ChatAction::DeleteForMe {
                chat_jid,
                msg_id,
                sender_jid,
                from_me,
                timestamp,
            } => {
                self.cache.delete_message_locally(&chat_jid, &msg_id);
                self.cache_dirty = true;
                let _ = self.cmd_tx.send(UiCommand::DeleteMessageForMe {
                    chat_jid,
                    msg_id,
                    sender_jid,
                    from_me,
                    timestamp,
                });
            }
            ChatAction::RevokeForEveryone { chat_jid, msg_id } => {
                self.cache.apply_revoke(&chat_jid, &msg_id);
                self.cache_dirty = true;
                let _ = self.cmd_tx.send(UiCommand::RevokeMessageForEveryone { chat_jid, msg_id });
            }
            ChatAction::ToggleFavoriteStickerFromMessage(msg) => {
                if let Some(is_fav) = self.cache.toggle_sticker_favorite_from_message(&msg) {
                    self.cache_dirty = true;
                    if let Some(sticker) = self.cache.find_sticker_for_message(&msg) {
                        let _ = self.cmd_tx.send(UiCommand::SyncFavoriteSticker {
                            sticker,
                            is_favorite: is_fav,
                        });
                    }
                    let note = if is_fav {
                        "Added sticker to Favorites"
                    } else {
                        "Removed sticker from Favorites"
                    };
                    self.toast_banner = Some((note.to_string(), false, Instant::now()));
                }
            }
            ChatAction::SetStickerFavorite {
                filehash,
                is_favorite,
            } => {
                if self.cache.set_sticker_favorite(&filehash, is_favorite) {
                    self.cache_dirty = true;
                    if let Some(sticker) = self.cache.find_sticker(&filehash) {
                        let _ = self.cmd_tx.send(UiCommand::SyncFavoriteSticker {
                            sticker,
                            is_favorite,
                        });
                    }
                    let note = if is_favorite {
                        "Added sticker to Favorites"
                    } else {
                        "Removed sticker from Favorites"
                    };
                    self.toast_banner = Some((note.to_string(), false, Instant::now()));
                }
            }
            ChatAction::RemoveSavedSticker(filehash) => {
                let prev_fav = self
                    .cache
                    .find_sticker(&filehash)
                    .filter(|s| s.is_favorite);
                self.cache.remove_sticker(&filehash);
                self.cache_dirty = true;
                if let Some(sticker) = prev_fav {
                    let _ = self.cmd_tx.send(UiCommand::SyncFavoriteSticker {
                        sticker,
                        is_favorite: false,
                    });
                }
                self.toast_banner =
                    Some(("Removed saved sticker".to_string(), false, Instant::now()));
            }
            ChatAction::ResendMessage { chat_jid, msg_id } => {
                self.resend_failed_message(chat_jid, msg_id);
            }
        }
    }

    fn resend_failed_message(&mut self, chat_jid: String, msg_id: String) {
        let Some(failed) = self
            .cache
            .messages
            .get(&chat_jid)
            .and_then(|list| {
                list.iter()
                    .find(|m| m.id == msg_id && m.from_me && matches!(m.status, MessageStatus::Failed(_)))
                    .cloned()
            })
        else {
            return;
        };

        let reply_to = failed.quoted_msg_id.as_ref().map(|qid| {
            let quoted = self
                .cache
                .messages
                .get(&chat_jid)
                .and_then(|list| list.iter().find(|m| m.id == *qid));
            ReplyContext {
                msg_id: qid.clone(),
                sender_jid: quoted.map(|q| q.sender_jid.clone()).unwrap_or_default(),
                text: failed.quoted_preview.clone().unwrap_or_default(),
                from_me: quoted.is_some_and(|q| q.from_me),
                remote_chat_jid: None,
                remote_chat_name: None,
            }
        });

        if !failed.contacts.is_empty() {
            let pairs: Vec<(String, String)> = failed
                .contacts
                .iter()
                .filter_map(|c| {
                    let phone = c.phones.first().cloned().or_else(|| {
                        c.wa_jid
                            .as_deref()
                            .and_then(|j| j.split('@').next())
                            .map(|d| format!("+{d}"))
                    })?;
                    Some((c.display_name.clone(), phone))
                })
                .collect();
            if pairs.is_empty() {
                self.toast_banner =
                    Some(("Cannot resend contact without a phone number.".to_string(), true, Instant::now()));
                return;
            }
            self.cache.delete_message_locally(&chat_jid, &msg_id);
            self.send_contacts_message(chat_jid, pairs);
            return;
        }

        if let Some(media) = failed.media {
            let Some(path) = media.local_path.filter(|p| p.exists()) else {
                self.toast_banner =
                    Some(("Cannot resend: local file is missing.".to_string(), true, Instant::now()));
                return;
            };
            if media.kind == MediaKind::Sticker {
                self.cache.delete_message_locally(&chat_jid, &msg_id);
                self.send_sticker_message(chat_jid, path, failed.forwarding_score);
                return;
            }
            if media.kind == MediaKind::Audio && media.filename == "voice_note.ogg" {
                match std::fs::read(&path) {
                    Ok(ogg_bytes) => {
                        self.cache.delete_message_locally(&chat_jid, &msg_id);
                        self.send_voice_note_message(
                            chat_jid,
                            ogg_bytes,
                            media.duration_secs.unwrap_or(1),
                            Vec::new(),
                            reply_to,
                            media.view_once,
                        );
                    }
                    Err(_) => {
                        self.toast_banner =
                            Some(("Cannot resend: failed to read voice note.".to_string(), true, Instant::now()));
                    }
                }
                return;
            }
            let caption = media.caption.unwrap_or_else(|| failed.text.clone());
            self.cache.delete_message_locally(&chat_jid, &msg_id);
            self.send_file_message(chat_jid, path, caption, failed.forwarding_score, media.view_once);
            return;
        }

        if !failed.text.trim().is_empty() {
            self.cache.delete_message_locally(&chat_jid, &msg_id);
            self.send_text_message(chat_jid, failed.text, reply_to, Vec::new(), failed.forwarding_score);
        }
    }

    fn send_contacts_message(&mut self, chat_jid: String, contacts: Vec<(String, String)>) {
        if contacts.is_empty() {
            return;
        }
        let own_jid = self.cache.own_jid.clone();
        let mut built = Vec::with_capacity(contacts.len());
        for (dname, ph) in &contacts {
            let (_, sc) = crate::model::build_whatsapp_vcard(
                dname,
                ph,
                (!own_jid.is_empty()).then_some(own_jid.as_str()),
            );
            built.push(sc);
        }
        let preview = if built.len() == 1 {
            match built[0].phones.first() {
                Some(p) => format!("[Contact] {} ({p})", built[0].display_name),
                None => format!("[Contact] {}", built[0].display_name),
            }
        } else {
            format!(
                "[Contacts] {} and {} others",
                built[0].display_name,
                built.len() - 1
            )
        };
        self.chat_state.unread_divider = None;
        self.dispatch_mark_chat_read(&chat_jid, false);
        let was_archived = self
            .cache
            .chats
            .get(&chat_jid)
            .is_some_and(|c| c.archived);
        let is_pinned = self.cache.chats.get(&chat_jid).is_some_and(|c| c.pinned);
        let temp_id = format!("tmp_{}", chrono::Utc::now().timestamp_micros());
        let msg = ChatMessage {
            id: temp_id.clone(),
            chat_jid: chat_jid.clone(),
            sender_jid: String::new(),
            sender_name: "You".to_string(),
            text: preview,
            timestamp: self.cache.next_outgoing_timestamp(),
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
            contacts: built,
        };
        self.cache
            .upsert_message(msg, self.active_chat.as_deref(), false);
        self.after_local_send(&chat_jid, was_archived, is_pinned);
        self.cache_dirty = true;
        let _ = self.cmd_tx.send(UiCommand::SendContacts {
            chat_jid,
            temp_id,
            contacts,
        });
    }

    fn send_voice_note_message(
        &mut self,
        chat_jid: String,
        ogg_bytes: Vec<u8>,
        duration_secs: u32,
        waveform: Vec<u8>,
        reply_to: Option<ReplyContext>,
        view_once: bool,
    ) {
        self.chat_state.unread_divider = None;
        self.dispatch_mark_chat_read(&chat_jid, false);
        let was_archived = self
            .cache
            .chats
            .get(&chat_jid)
            .is_some_and(|c| c.archived);
        let is_pinned = self.cache.chats.get(&chat_jid).is_some_and(|c| c.pinned);
        let temp_id = format!("tmp_{}", chrono::Utc::now().timestamp_micros());
        let local_ptt_opt = if view_once {
            None
        } else {
            let local_ptt = self.media_dir.join(format!("ptt_{temp_id}.ogg"));
            let _ = std::fs::create_dir_all(&self.media_dir);
            std::fs::write(&local_ptt, &ogg_bytes)
                .is_ok()
                .then_some(local_ptt)
        };
        let quoted_preview = reply_to.as_ref().map(|r| r.text.clone());
        let quoted_msg_id = reply_to.as_ref().map(|r| r.msg_id.clone());
        let msg = ChatMessage {
            id: temp_id.clone(),
            chat_jid: chat_jid.clone(),
            sender_jid: String::new(),
            sender_name: "You".to_string(),
            text: String::new(),
            timestamp: self.cache.next_outgoing_timestamp(),
            from_me: true,
            media: Some(MediaAttachment {
                kind: MediaKind::Audio,
                filename: "voice_note.ogg".to_string(),
                mime_type: "audio/ogg; codecs=opus".to_string(),
                caption: None,
                local_path: local_ptt_opt,
                thumbnail_path: None,
                width: None,
                height: None,
                direct_path: None,
                media_key: None,
                file_sha256: None,
                file_enc_sha256: None,
                file_length: ogg_bytes.len() as u64,
                view_once,
                view_once_opened: false,
                view_once_phone_only: false,
                duration_secs: Some(duration_secs),
                video_note: false,
                gif_playback: false,
                page_count: None,
                downloading: false,
            }),
            status: MessageStatus::Sending,
            quoted_preview,
            quoted_msg_id,
            reactions: Vec::new(),
            receipts: Vec::new(),
            edited: false,
            deleted: false,
            starred: false,
            forwarding_score: 0,
            poll: None,
            contacts: Vec::new(),
        };
        self.cache
            .upsert_message(msg, self.active_chat.as_deref(), false);
        self.after_local_send(&chat_jid, was_archived, is_pinned);
        self.cache_dirty = true;
        let _ = self.cmd_tx.send(UiCommand::SendVoiceNote {
            chat_jid,
            temp_id,
            ogg_bytes,
            duration_secs,
            waveform,
            reply_to,
            view_once,
        });
    }

    fn send_text_message(
        &mut self,
        chat_jid: String,
        text: String,
        reply_to: Option<ReplyContext>,
        mentioned_jids: Vec<String>,
        forwarding_score: u32,
    ) {
        self.chat_state.unread_divider = None;
        self.dispatch_mark_chat_read(&chat_jid, false);
        let was_archived = self
            .cache
            .chats
            .get(&chat_jid)
            .is_some_and(|c| c.archived);
        let is_pinned = self.cache.chats.get(&chat_jid).is_some_and(|c| c.pinned);
        let temp_id = format!("tmp_{}", chrono::Utc::now().timestamp_micros());
        let quoted_preview = reply_to.as_ref().map(|r| r.text.clone());
        let quoted_msg_id = reply_to.as_ref().map(|r| r.msg_id.clone());
        let msg = ChatMessage {
            id: temp_id.clone(),
            chat_jid: chat_jid.clone(),
            sender_jid: String::new(),
            sender_name: "You".to_string(),
            text: text.clone(),
            timestamp: self.cache.next_outgoing_timestamp(),
            from_me: true,
            media: None,
            status: MessageStatus::Sending,
            quoted_preview,
            quoted_msg_id,
            reactions: Vec::new(),
            receipts: Vec::new(),
            edited: false,
            deleted: false,
            starred: false,
            forwarding_score,
            poll: None,
            contacts: Vec::new(),
        };
        self.cache
            .upsert_message(msg, self.active_chat.as_deref(), false);
        self.after_local_send(&chat_jid, was_archived, is_pinned);
        self.cache_dirty = true;
        let _ = self.cmd_tx.send(UiCommand::SendText {
            chat_jid,
            temp_id,
            text,
            reply_to,
            mentioned_jids,
            forwarding_score,
        });
    }

    fn send_file_message(
        &mut self,
        chat_jid: String,
        path: PathBuf,
        caption: String,
        forwarding_score: u32,
        view_once: bool,
    ) {
        self.chat_state.unread_divider = None;
        self.dispatch_mark_chat_read(&chat_jid, false);
        let was_archived = self
            .cache
            .chats
            .get(&chat_jid)
            .is_some_and(|c| c.archived);
        let is_pinned = self.cache.chats.get(&chat_jid).is_some_and(|c| c.pinned);
        let temp_id = format!("tmp_{}", chrono::Utc::now().timestamp_micros());
        let filename = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file")
            .to_string();
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let is_image = matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp");
        let is_static_image = matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "bmp");
        let is_video = matches!(ext.as_str(), "mp4" | "mov" | "webm" | "mkv" | "m4v");
        let is_audio = matches!(ext.as_str(), "mp3" | "ogg" | "opus" | "m4a" | "wav" | "aac");
        let effective_vo = view_once && forwarding_score == 0 && (is_static_image || is_video);
        let media_kind = if is_image {
            MediaKind::Image
        } else if is_video {
            MediaKind::Video
        } else if is_audio {
            MediaKind::Audio
        } else {
            MediaKind::Document
        };
        let msg = ChatMessage {
            id: temp_id.clone(),
            chat_jid: chat_jid.clone(),
            sender_jid: String::new(),
            sender_name: "You".to_string(),
            text: caption.clone(),
            timestamp: self.cache.next_outgoing_timestamp(),
            from_me: true,
            media: Some(MediaAttachment {
                kind: media_kind,
                filename,
                mime_type: String::new(),
                caption: if caption.is_empty() {
                    None
                } else {
                    Some(caption.clone())
                },
                local_path: if effective_vo {
                    None
                } else {
                    Some(path.clone())
                },
                thumbnail_path: None,
                width: if !effective_vo && is_image {
                    image::image_dimensions(&path).ok().map(|d| d.0)
                } else {
                    None
                },
                height: if !effective_vo && is_image {
                    image::image_dimensions(&path).ok().map(|d| d.1)
                } else {
                    None
                },
                direct_path: None,
                media_key: None,
                file_sha256: None,
                file_enc_sha256: None,
                file_length: std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0),
                view_once: effective_vo,
                view_once_opened: false,
                view_once_phone_only: false,
                duration_secs: None,
                video_note: false,
                gif_playback: false,
                page_count: None,
                downloading: false,
            }),
            status: MessageStatus::Sending,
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
        self.cache
            .upsert_message(msg, self.active_chat.as_deref(), false);
        self.after_local_send(&chat_jid, was_archived, is_pinned);
        self.cache_dirty = true;
        let _ = self.cmd_tx.send(UiCommand::SendFile {
            chat_jid,
            temp_id,
            path,
            caption,
            forwarding_score,
            view_once: effective_vo,
        });
    }

    fn send_sticker_message(&mut self, chat_jid: String, path: PathBuf, forwarding_score: u32) {
        self.chat_state.unread_divider = None;
        self.dispatch_mark_chat_read(&chat_jid, false);
        let was_archived = self
            .cache
            .chats
            .get(&chat_jid)
            .is_some_and(|c| c.archived);
        let is_pinned = self.cache.chats.get(&chat_jid).is_some_and(|c| c.pinned);
        let temp_id = format!("tmp_{}", chrono::Utc::now().timestamp_micros());
        let msg = ChatMessage {
            id: temp_id.clone(),
            chat_jid: chat_jid.clone(),
            sender_jid: String::new(),
            sender_name: "You".to_string(),
            text: String::new(),
            timestamp: self.cache.next_outgoing_timestamp(),
            from_me: true,
            media: Some(MediaAttachment {
                kind: MediaKind::Sticker,
                filename: "sticker.webp".to_string(),
                mime_type: "image/webp".to_string(),
                caption: None,
                local_path: Some(path.clone()),
                thumbnail_path: None,
                width: None,
                height: None,
                direct_path: None,
                media_key: None,
                file_sha256: None,
                file_enc_sha256: None,
                file_length: std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0),
                view_once: false,
                view_once_opened: false,
                view_once_phone_only: false,
                duration_secs: None,
                video_note: false,
                gif_playback: false,
                page_count: None,
                downloading: false,
            }),
            status: MessageStatus::Sending,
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
        self.cache
            .upsert_message(msg, self.active_chat.as_deref(), false);
        self.after_local_send(&chat_jid, was_archived, is_pinned);
        self.cache_dirty = true;
        let _ = self.cmd_tx.send(UiCommand::SendSticker {
            chat_jid,
            temp_id,
            path,
            forwarding_score,
        });
    }

    fn poll_tray(&mut self, ctx: &egui::Context) {
        let mut actions = Vec::new();
        if let Some(tray) = &self.tray {
            while let Some(action) = tray.poll() {
                actions.push(action);
            }
        }
        let focused = ctx.input(|i| i.focused);
        for action in actions {
            match action {
                TrayAction::Show => {
                    let _ = crate::tray::restore_and_focus_main_window();
                    ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(ViewportCommand::Focus);
                }
                TrayAction::ToggleMute => {
                    self.cache.muted = !self.cache.muted;
                    self.sync_notify_policy(focused);
                    if let Some(tray) = &self.tray {
                        tray.set_muted(self.cache.muted);
                    }
                    self.cache_dirty = true;
                }
                TrayAction::TogglePrivacy => {
                    self.cache.prefs.privacy.enabled = !self.cache.prefs.privacy.enabled;
                    self.sync_notify_policy(focused);
                    if let Some(tray) = &self.tray {
                        tray.set_privacy(self.cache.prefs.privacy.enabled);
                    }
                    self.cache_dirty = true;
                }
                TrayAction::LockNow => {
                    if self.lock_cfg.is_active() {
                        self.is_locked = true;
                        self.lock_state = LockScreenState {
                            focus_requested: true,
                            ..Default::default()
                        };
                    } else {
                        ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                        ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                        ctx.send_viewport_cmd(ViewportCommand::Focus);
                        self.show_settings = true;
                        self.settings_state.initialized = false;
                        self.toast_banner = Some((
                            "Enable App Lock in Settings first.".to_string(),
                            false,
                            Instant::now(),
                        ));
                    }
                }
                TrayAction::OpenSettings => {
                    ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(ViewportCommand::Focus);
                    self.show_settings = true;
                    self.settings_state.initialized = false;
                }
                TrayAction::Quit => {
                    self.should_quit = true;
                    let _ = self.cmd_tx.send(UiCommand::Shutdown);
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
            }
        }
    }

    fn request_older_history_for_chat(&mut self, chat_jid: &str, count: i32, force: bool) {
        if !matches!(self.conn, ConnectionState::Connected { .. }) {
            if force {
                self.toast_banner = Some((
                    "Connect to WhatsApp first to load older messages.".to_string(),
                    true,
                    Instant::now(),
                ));
            }
            return;
        }
        let canon = self.cache.canonical_chat_jid(chat_jid);
        if !force {
            if self
                .chat_state
                .history_loading_chats
                .get(&canon)
                .is_some_and(|(since, _)| since.elapsed() < Duration::from_secs(18))
            {
                return;
            }
            if self.chat_state.history_exhausted_chats.contains(&canon) {
                return;
            }
        } else {
            self.chat_state.history_exhausted_chats.remove(&canon);
        }
        let Some((oldest_msg_id, oldest_from_me, oldest_timestamp)) =
            self.cache.oldest_synced_message(&canon)
        else {
            return;
        };
        let cur_len = self.cache.messages.get(&canon).map(|v| v.len()).unwrap_or(0);
        self.chat_state
            .history_loading_chats
            .insert(canon.clone(), (Instant::now(), cur_len));
        let _ = self.cmd_tx.send(UiCommand::FetchChatHistory {
            chat_jid: canon,
            oldest_msg_id,
            oldest_from_me,
            oldest_timestamp,
            count,
        });
    }

    fn schedule_auto_history_backfill(&mut self) {
        self.auto_backfill_scheduled = true;
        let mut candidates: Vec<(i64, String)> = self
            .cache
            .chats
            .values()
            .filter(|c| !c.archived)
            .filter(|c| {
                let len = self.cache.messages.get(&c.jid).map(|v| v.len()).unwrap_or(0);
                len > 0 && len < 50
            })
            .filter(|c| self.cache.oldest_synced_message(&c.jid).is_some())
            .filter(|c| {
                !self.chat_state.history_exhausted_chats.contains(&c.jid)
                    && !self.chat_state.history_auto_fetched.contains(&c.jid)
            })
            .map(|c| (c.last_timestamp, c.jid.clone()))
            .collect();
        candidates.sort_by_key(|(ts, _)| std::cmp::Reverse(*ts));
        self.history_backfill_queue.clear();
        for (_, jid) in candidates.into_iter().take(60) {
            self.history_backfill_queue.push_back(jid);
        }
        self.auto_backfill_total = self.history_backfill_queue.len();
        if self.auto_backfill_total > 0 {
            self.chat_state.history_sync_progress = Some((
                format!("Older messages (0/{})", self.auto_backfill_total),
                0,
            ));
        } else {
            self.chat_state.history_sync_progress = None;
        }
    }

    fn request_chat_profile(&mut self, jid: &str, force: bool) {
        if !force && self.chat_state.profile_loaded_jid.as_deref() == Some(jid) {
            return;
        }
        let is_group = self
            .cache
            .chats
            .get(jid)
            .map(|c| c.is_group)
            .unwrap_or_else(|| jid.ends_with("@g.us"));
        if is_group {
            let canon = self.cache.canonical_chat_jid(jid);
            self.chat_state.group_members_loading.insert(canon);
        }
        self.chat_state.profile_loading = true;
        self.chat_state.profile_error = None;
        let _ = self.cmd_tx.send(UiCommand::FetchChatProfile {
            chat_jid: jid.to_string(),
            is_group,
        });
    }

    fn ensure_group_participants_loaded(&mut self, jid: &str) {
        if !jid.ends_with("@g.us") || !matches!(self.conn, ConnectionState::Connected { .. }) {
            return;
        }
        let canon = self.cache.canonical_chat_jid(jid);
        if !self.chat_state.group_members_fetched.contains(&canon)
            && self.chat_state.group_members_loading.insert(canon.clone())
        {
            let _ = self.cmd_tx.send(UiCommand::FetchChatProfile {
                chat_jid: canon,
                is_group: true,
            });
        }
    }

    fn after_local_send(&mut self, chat_jid: &str, was_archived: bool, is_pinned: bool) {
        if was_archived && !self.cache.keep_chats_archived {
            let range = self.cache.chat_sync_range(chat_jid);
            let _ = self.cmd_tx.send(UiCommand::SyncArchiveChat {
                chat_jid: chat_jid.to_string(),
                archived: false,
                range,
            });
            if self.sidebar_state.filter == crate::cache::SidebarFilter::Archived {
                self.sidebar_state.filter = crate::cache::SidebarFilter::All;
            }
        }
        if !is_pinned {
            self.sidebar_state.scroll_to_top = true;
        }
        let target_canon = self.cache.canonical_chat_jid(chat_jid);
        if self
            .active_chat
            .as_deref()
            .is_some_and(|a| self.cache.canonical_chat_jid(a) == target_canon)
        {
            self.chat_state.unread_divider = None;
            self.chat_state.jump_to_msg_id = None;
            self.chat_state.jump_highlight = None;
            self.chat_state.request_scroll_bottom();
        }
    }

    fn select_chat_and_sync(&mut self, jid: String) {
        self.status_state.stop_video();
        if matches!(
            self.sidebar_state.filter,
            SidebarFilter::Status | SidebarFilter::Communities
        ) {
            self.sidebar_state.filter = SidebarFilter::All;
        }
        let jid = self.cache.canonical_chat_jid(&jid);
        let prev_jid = self.active_chat.clone();
        if prev_jid.as_deref() != Some(jid.as_str())
            && let Some((typing_jid, _)) = self.typing_sent_chat.take()
        {
            let _ = self.cmd_tx.send(UiCommand::SendChatState {
                chat_jid: typing_jid,
                activity: TypingActivity::Idle,
            });
        }
        self.chat_state
            .switch_composer_chat(prev_jid.as_deref(), &jid);
        self.last_draft_snapshot = (Some(jid.clone()), self.chat_state.draft.clone());
        self.last_draft_edit = None;

        let unread_before = self.cache.chats.get(&jid).map(|c| c.unread_count).unwrap_or(0);
        if unread_before > 0 {
            self.chat_state.unread_divider = Some((jid.clone(), unread_before));
            self.chat_state.request_scroll_unread();
        } else {
            self.chat_state.unread_divider = None;
            self.chat_state.request_scroll_bottom();
        }

        self.dispatch_mark_chat_read(&jid, true);
        if !jid.ends_with("@g.us") && matches!(self.conn, ConnectionState::Connected { .. }) {
            let _ = self.cmd_tx.send(UiCommand::SubscribePresence {
                chat_jid: jid.clone(),
            });
        }

        self.active_chat = Some(jid.clone());
        self.show_settings = false;
        self.chat_state.show_search = false;
        self.chat_state.scrolled_up = false;
        self.chat_state.inspected_contact_jid = None;
        self.chat_state.search_query.clear();
        self.chat_state.jump_to_msg_id = None;
        self.chat_state.jump_highlight = None;
        self.chat_state.sticker_action_modal = None;
        self.chat_state.reaction_details_modal = None;
        self.chat_state.confirm_danger_action = None;
        self.chat_state.profile_member_filter.clear();
        self.chat_state.group_edit_mode = false;
        self.chat_state.active_typing = self.build_active_typing_for(&jid);
        self.chat_state.last_typing_entries = None;
        self.chat_state.composer_focus_requested = true;
        self.last_user_interaction = Instant::now();
        if unread_before > 0 {
            self.cache_dirty = true;
        }
        if self.chat_state.show_contact_info {
            self.request_chat_profile(&jid, false);
        }
        self.ensure_group_participants_loaded(&jid);
        let msg_len = self.cache.messages.get(&jid).map(|v| v.len()).unwrap_or(0);
        if msg_len < 50 && self.chat_state.history_auto_fetched.insert(jid.clone()) {
            self.request_older_history_for_chat(&jid, 50, false);
        }
    }

    fn prepare_lightbox_media(&mut self, chat_jid: String, msg_id: String) {
        if let Some(list_arc) = self.cache.messages.get_mut(&chat_jid)
            && let Some(m) = Arc::make_mut(list_arc).iter_mut().find(|x| x.id == msg_id)
        {
            let msg_from_me = m.from_me;
            let msg_sender = m.sender_jid.clone();
            if let Some(media) = m.media.as_mut() {
                if !msg_from_me && matches!(media.kind, MediaKind::Video | MediaKind::Audio) {
                    let _ = self.cmd_tx.send(UiCommand::MarkMediaPlayed {
                        chat_jid: chat_jid.clone(),
                        msg_id: msg_id.clone(),
                        sender_jid: (!msg_sender.is_empty()).then(|| msg_sender.clone()),
                    });
                }
                if media.local_path.is_none()
                    && !media.downloading
                    && media.can_download()
                {
                    media.downloading = true;
                    let _ = self.cmd_tx.send(UiCommand::DownloadMedia {
                        chat_jid,
                        msg_id,
                        sender_jid: msg_sender,
                        from_me: msg_from_me,
                        media: media.clone(),
                        silent: true,
                    });
                }
            }
        }
    }

    fn open_media_lightbox(&mut self, chat_jid: String, msg_id: String, auto_open_video: bool) {
        let canon = self.cache.canonical_chat_jid(&chat_jid);
        if self
            .cache
            .messages
            .get(&canon)
            .and_then(|list| list.iter().find(|m| m.id == msg_id))
            .is_some_and(ChatMessage::is_view_once)
        {
            self.toast_banner = Some((
                "For added privacy, view once media can only be opened on your phone."
                    .to_string(),
                false,
                Instant::now(),
            ));
            return;
        }
        self.chat_state.stop_inline_video();
        self.lightbox_state
            .open_chat_media(canon.clone(), msg_id.clone(), auto_open_video);
        self.prepare_lightbox_media(canon, msg_id);
    }

    fn open_album_lightbox(
        &mut self,
        chat_jid: String,
        msg_id: String,
        album_ids: Vec<String>,
        grid_mode: bool,
    ) {
        self.chat_state.stop_inline_video();
        self.lightbox_state.open_chat_album(
            chat_jid.clone(),
            msg_id.clone(),
            album_ids,
            grid_mode,
        );
        self.prepare_lightbox_media(chat_jid, msg_id);
    }

    fn open_document_preview(&mut self, ctx: &egui::Context, chat_jid: String, msg_id: String) {
        let canon = self.cache.canonical_chat_jid(&chat_jid);
        let Some(msg) = self
            .cache
            .messages
            .get(&canon)
            .and_then(|list| list.iter().find(|m| m.id == msg_id))
            .cloned()
        else {
            return;
        };
        if msg.is_view_once() {
            self.toast_banner = Some((
                "For added privacy, view once media can only be opened on your phone."
                    .to_string(),
                false,
                Instant::now(),
            ));
            return;
        }
        let Some(media) = msg.media.clone() else {
            return;
        };
        self.chat_state.stop_inline_video();
        self.lightbox_state
            .open_document_preview(canon.clone(), msg_id.clone());

        if let Some(local) = media.local_path.as_ref().filter(|p| p.is_file()) {
            self.lightbox_state.start_document_from_path(
                ctx,
                canon,
                msg_id,
                local.to_path_buf(),
            );
        } else if media.can_download() {
            let _ = self.cmd_tx.send(UiCommand::FetchDocumentPreview {
                chat_jid: canon,
                msg_id,
                sender_jid: msg.sender_jid,
                from_me: msg.from_me,
                media,
            });
        } else {
            self.lightbox_state.on_document_preview_ready(
                ctx,
                &canon,
                &msg_id,
                &media.filename,
                &media.mime_type,
                Err("Document payload is no longer available on the server.".to_string()),
            );
        }
    }

    fn save_document_preview_or_media(
        &mut self,
        ctx: &egui::Context,
        chat_jid: &str,
        msg_id: &str,
    ) {
        let canon = self.cache.canonical_chat_jid(chat_jid);
        if let Some(bytes) = self.lightbox_state.active_document_bytes(&canon, msg_id)
            && let Some(media) = self
                .cache
                .messages
                .get(&canon)
                .and_then(|list| list.iter().find(|m| m.id == msg_id))
                .and_then(|m| m.media.as_ref())
        {
            let default_dir = resolve_save_folder(self.cache.prefs.download_dir.as_deref());
            let clean_name = suggested_clean_media_filename(media);
            if let Err(err) = std::fs::create_dir_all(&default_dir) {
                self.toast_banner = Some((
                    format!("Could not create download folder: {err}"),
                    true,
                    Instant::now(),
                ));
                return;
            }
            let dest = unique_save_destination(&default_dir, &clean_name);
            match std::fs::write(&dest, bytes.as_slice()) {
                Ok(()) => {
                    self.downloaded_toast = Some((dest, Instant::now()));
                }
                Err(err) => {
                    self.toast_banner = Some((
                        format!("Could not save file: {err}"),
                        true,
                        Instant::now(),
                    ));
                }
            }
            return;
        }
        self.save_media_for_message(ctx, &canon, msg_id, false);
    }

    fn open_document_external(&mut self, chat_jid: &str, msg_id: &str) {
        let canon = self.cache.canonical_chat_jid(chat_jid);
        let msg_opt = self
            .cache
            .messages
            .get(&canon)
            .and_then(|list| list.iter().find(|m| m.id == msg_id))
            .cloned();
        let Some(msg) = msg_opt else {
            return;
        };
        let Some(media) = msg.media.clone() else {
            return;
        };
        if let Some(local) = media.local_path.as_ref().filter(|p| p.is_file()) {
            open_file_in_os(local);
            return;
        }
        if let Some(bytes) = self.lightbox_state.active_document_bytes(&canon, msg_id) {
            let tmp_dir = std::env::temp_dir().join("cinder_doc_open");
            if let Err(err) = std::fs::create_dir_all(&tmp_dir) {
                self.toast_banner = Some((
                    format!("Could not prepare temp preview file: {err}"),
                    true,
                    Instant::now(),
                ));
                return;
            }
            let clean_name = suggested_clean_media_filename(&media);
            let dest = unique_save_destination(&tmp_dir, &clean_name);
            match std::fs::write(&dest, bytes.as_slice()) {
                Ok(()) => open_file_in_os(&dest),
                Err(err) => {
                    self.toast_banner = Some((
                        format!("Could not open temp file: {err}"),
                        true,
                        Instant::now(),
                    ));
                }
            }
            return;
        }
        if media.can_download() {
            let _ = self.cmd_tx.send(UiCommand::DownloadMedia {
                chat_jid: canon,
                msg_id: msg_id.to_string(),
                sender_jid: msg.sender_jid,
                from_me: msg.from_me,
                media,
                silent: false,
            });
            self.toast_banner = Some((
                "Downloading document...".to_string(),
                false,
                Instant::now(),
            ));
        }
    }

    fn open_avatar_lightbox(
        &mut self,
        jid: String,
        fallback_jid: Option<String>,
        is_group: bool,
        title: String,
    ) {
        let full_path = self
            .avatars
            .cached_full_file_for(&jid, fallback_jid.as_deref());
        let fallback_path = self.avatars.cached_file_for(&jid, fallback_jid.as_deref());
        let loading_full = full_path.is_none();
        self.lightbox_state.open_profile_photo(
            jid.clone(),
            fallback_jid.clone(),
            is_group,
            title,
            full_path,
            fallback_path,
            loading_full,
        );
        if loading_full {
            let _ = self.cmd_tx.send(UiCommand::FetchFullAvatar {
                jid,
                fallback_jid,
                is_group,
            });
        }
    }

    fn is_paired_session(&self) -> bool {
        matches!(self.conn, ConnectionState::Connected { .. }) || !self.cache.chats.is_empty()
    }

    fn copy_photo_for_message(&mut self, ctx: &egui::Context, chat_jid: &str, msg_id: &str) {
        let canon = self.cache.canonical_chat_jid(chat_jid);
        let msg_opt = self
            .cache
            .messages
            .get(&canon)
            .and_then(|list| list.iter().find(|m| m.id == msg_id));
        if msg_opt.is_some_and(ChatMessage::is_view_once) {
            self.toast_banner = Some((
                "For added privacy, view once media cannot be copied or saved.".to_string(),
                false,
                Instant::now(),
            ));
            return;
        }
        let (media_opt, msg_sender, msg_from_me) = msg_opt
            .map(|m| (m.media.clone(), m.sender_jid.clone(), m.from_me))
            .unwrap_or((None, String::new(), false));
        let Some(media) = media_opt else {
            return;
        };
        if let Some(local) = media.local_path.as_ref().filter(|p| p.is_file()) {
            match crate::clipboard::copy_image_file_to_clipboard(ctx, local) {
                Ok(()) => {
                    self.toast_banner = Some((
                        "Photo copied to clipboard".to_string(),
                        false,
                        Instant::now(),
                    ));
                }
                Err(err) => {
                    self.toast_banner = Some((err, true, Instant::now()));
                }
            }
        } else if media.can_download() {
            self.pending_copy_photo = Some((canon.clone(), msg_id.to_string()));
            if let Some(list_arc) = self.cache.messages.get_mut(&canon)
                && let Some(m) = Arc::make_mut(list_arc).iter_mut().find(|m| m.id == msg_id)
                && let Some(att) = m.media.as_mut()
            {
                att.downloading = true;
            }
            let _ = self.cmd_tx.send(UiCommand::DownloadMedia {
                chat_jid: canon,
                msg_id: msg_id.to_string(),
                sender_jid: msg_sender,
                from_me: msg_from_me,
                media,
                silent: true,
            });
            self.toast_banner = Some((
                "Downloading photo to copy...".to_string(),
                false,
                Instant::now(),
            ));
        } else {
            self.toast_banner = Some((
                "Photo is not available to copy.".to_string(),
                true,
                Instant::now(),
            ));
        }
    }

    fn save_media_for_message(
        &mut self,
        ctx: &egui::Context,
        chat_jid: &str,
        msg_id: &str,
        pick_location: bool,
    ) {
        let canon = self.cache.canonical_chat_jid(chat_jid);
        let msg_opt = self
            .cache
            .messages
            .get(&canon)
            .and_then(|list| list.iter().find(|m| m.id == msg_id));
        if msg_opt.is_some_and(ChatMessage::is_view_once) {
            self.toast_banner = Some((
                "For added privacy, view once media cannot be copied or saved.".to_string(),
                false,
                Instant::now(),
            ));
            return;
        }
        let (media_opt, msg_sender, msg_from_me) = msg_opt
            .map(|m| (m.media.clone(), m.sender_jid.clone(), m.from_me))
            .unwrap_or((None, String::new(), false));
        let Some(media) = media_opt else {
            return;
        };
        if let Some(local) = media.local_path.as_ref().filter(|p| p.is_file()) {
            let default_dir = resolve_save_folder(self.cache.prefs.download_dir.as_deref());
            let clean_name = suggested_clean_media_filename(&media);
            if !pick_location {
                if let Err(err) = std::fs::create_dir_all(&default_dir) {
                    self.toast_banner = Some((
                        format!("Could not create download folder: {err}"),
                        true,
                        Instant::now(),
                    ));
                    return;
                }
                let dest = unique_save_destination(&default_dir, &clean_name);
                match std::fs::copy(local, &dest) {
                    Ok(_) => {
                        self.downloaded_toast = Some((dest, Instant::now()));
                    }
                    Err(err) => {
                        self.toast_banner = Some((
                            format!("Failed to save file: {err}"),
                            true,
                            Instant::now(),
                        ));
                    }
                }
            } else {
                let src_owned = local.to_path_buf();
                let dir_owned = default_dir;
                let name_owned = clean_name;
                let slot = Arc::clone(&self.save_media_result_slot);
                let rep_ctx = ctx.clone();
                let _ = std::thread::Builder::new()
                    .name("wa-save-media".to_string())
                    .spawn(move || {
                        if let Some(dest) = rfd::FileDialog::new()
                            .set_directory(&dir_owned)
                            .set_file_name(&name_owned)
                            .save_file()
                        {
                            let res = std::fs::copy(&src_owned, &dest)
                                .map(|_| dest)
                                .map_err(|e| format!("Failed to save file: {e}"));
                            if let Ok(mut guard) = slot.lock() {
                                *guard = Some(res);
                            }
                            rep_ctx.request_repaint();
                        }
                    });
            }
        } else if media.can_download() {
            self.pending_save_media = Some((canon.clone(), msg_id.to_string(), pick_location));
            if let Some(list_arc) = self.cache.messages.get_mut(&canon)
                && let Some(m) = Arc::make_mut(list_arc).iter_mut().find(|m| m.id == msg_id)
                && let Some(att) = m.media.as_mut()
            {
                att.downloading = true;
            }
            let _ = self.cmd_tx.send(UiCommand::DownloadMedia {
                chat_jid: canon,
                msg_id: msg_id.to_string(),
                sender_jid: msg_sender,
                from_me: msg_from_me,
                media,
                silent: true,
            });
            self.toast_banner = Some((
                "Downloading media to save...".to_string(),
                false,
                Instant::now(),
            ));
        } else {
            self.toast_banner = Some((
                "Media is not available to save.".to_string(),
                true,
                Instant::now(),
            ));
        }
    }

    fn build_active_typing_for(&self, chat_jid: &str) -> Vec<ActiveTypingEntry> {
        let Some(entries) = self.typing_states.get(chat_jid) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (sender_jid, activity, since) in entries {
            if since.elapsed() > TYPING_INDICATOR_TTL || *activity == TypingActivity::Idle {
                continue;
            }
            let effective_sender = if sender_jid.is_empty() {
                chat_jid
            } else {
                sender_jid.as_str()
            };
            let display_name = self.cache.display_name(effective_sender);
            out.push(ActiveTypingEntry {
                sender_jid: effective_sender.to_string(),
                display_name,
                activity: *activity,
            });
        }
        out
    }

    fn sync_typing_views(&mut self, ctx: &egui::Context) {
        self.typing_states.retain(|_, entries| {
            entries.retain(|(_, _, ts)| ts.elapsed() <= TYPING_INDICATOR_TTL);
            !entries.is_empty()
        });
        self.sidebar_state.typing_previews.clear();
        let keys: Vec<String> = self.typing_states.keys().cloned().collect();
        for jid in keys {
            if let Some(lbl) = self.typing_label_for(&jid) {
                self.sidebar_state.typing_previews.insert(jid, lbl);
            }
        }
        self.chat_state.active_typing = self
            .active_chat
            .as_deref()
            .map(|jid| self.build_active_typing_for(jid))
            .unwrap_or_default();

        if (!self.typing_states.is_empty() || self.chat_state.last_typing_entries.is_some())
            && !self.is_locked
            && !self.idle_dim_active
        {
            let ms = if !self.chat_state.active_typing.is_empty()
                || self.chat_state.last_typing_entries.is_some()
            {
                16
            } else {
                80
            };
            ctx.request_repaint_after(Duration::from_millis(ms));
        }
    }

    fn typing_label_for(&self, chat_jid: &str) -> Option<String> {
        let entries = self.typing_states.get(chat_jid)?;
        let active: Vec<(&str, TypingActivity)> = entries
            .iter()
            .filter(|(_, act, since)| {
                since.elapsed() <= TYPING_INDICATOR_TTL && *act != TypingActivity::Idle
            })
            .map(|(sender, act, _)| (sender.as_str(), *act))
            .collect();
        if active.is_empty() {
            return None;
        }
        if !chat_jid.ends_with("@g.us") {
            let verb = match active.last().map(|(_, a)| *a) {
                Some(TypingActivity::RecordingAudio) => "recording audio...",
                _ => "typing...",
            };
            return Some(verb.to_string());
        }
        let all_recording = active
            .iter()
            .all(|(_, a)| *a == TypingActivity::RecordingAudio);
        let verb = if all_recording {
            "recording audio..."
        } else {
            "typing..."
        };
        match active.as_slice() {
            [(sender, _)] => {
                let who = self.cache.display_name(sender);
                Some(format!("{who} is {verb}"))
            }
            [(s1, _), (s2, _)] => {
                let w1 = self.cache.display_name(s1);
                let w2 = self.cache.display_name(s2);
                Some(format!("{w1} and {w2} are {verb}"))
            }
            [(s1, _), rest @ ..] => {
                let w1 = self.cache.display_name(s1);
                Some(format!("{w1} and {} others are {verb}", rest.len()))
            }
            [] => None,
        }
    }

    fn handle_sidebar_action(
        &mut self,
        _ctx: &egui::Context,
        focused: bool,
        act: SidebarAction,
    ) {
        match act {
            SidebarAction::None => {}
            SidebarAction::SelectChat(jid) => {
                self.select_chat_and_sync(jid);
            }
            SidebarAction::ViewProfile(jid) => {
                self.chat_state.show_contact_info = true;
                self.select_chat_and_sync(jid.clone());
                self.request_chat_profile(&jid, true);
            }
            SidebarAction::TogglePin(jid) => {
                self.toggle_pin_and_sync(jid);
            }
            SidebarAction::ToggleChatMute(jid) => {
                let muted = self.cache.toggle_chat_mute(&jid);
                self.cache_dirty = true;
                self.sync_notify_policy(focused);
                let _ = self.cmd_tx.send(UiCommand::SyncMuteChat {
                    chat_jid: jid,
                    muted,
                    duration_secs: None,
                });
            }
            SidebarAction::MuteChatFor {
                chat_jid,
                duration_secs,
            } => {
                self.cache.set_muted(&chat_jid, true);
                self.cache_dirty = true;
                self.sync_notify_policy(focused);
                let _ = self.cmd_tx.send(UiCommand::SyncMuteChat {
                    chat_jid,
                    muted: true,
                    duration_secs,
                });
            }
            SidebarAction::ToggleArchive(jid) => {
                let archived = self.cache.toggle_archived(&jid);
                self.cache_dirty = true;
                self.sync_notify_metadata_if_dirty();
                let range = self.cache.chat_sync_range(&jid);
                let _ = self.cmd_tx.send(UiCommand::SyncArchiveChat {
                    chat_jid: jid,
                    archived,
                    range,
                });
            }
            SidebarAction::MarkRead(jid) => {
                self.dispatch_mark_chat_read(&jid, true);
                self.cache_dirty = true;
            }
            SidebarAction::MarkUnread(jid) => {
                self.cache.mark_chat_unread(&jid);
                self.cache_dirty = true;
                let range = self.cache.chat_sync_range(&jid);
                let _ = self.cmd_tx.send(UiCommand::SyncMarkReadState {
                    chat_jid: jid,
                    read: false,
                    read_items: Vec::new(),
                    range,
                });
            }
            SidebarAction::ClearChat(jid) => {
                self.sidebar_confirm_danger = Some(DangerAction::ClearChat(jid));
            }
            SidebarAction::DeleteChat(jid) => {
                self.sidebar_confirm_danger = Some(DangerAction::DeleteChat(jid));
            }
            SidebarAction::JumpToMessage { chat_jid, msg_id } => {
                self.select_chat_and_sync(chat_jid);
                self.chat_state.jump_to_msg_id = Some(msg_id);
            }
            SidebarAction::OpenLink(target) => {
                self.handle_wa_link(target);
            }
            SidebarAction::OpenOrCreateChat { jid, name } => {
                self.cache.upsert_chat(ChatSummary {
                    jid: jid.clone(),
                    name,
                    is_group: jid.ends_with("@g.us"),
                    last_timestamp: chrono::Utc::now().timestamp(),
                    ..Default::default()
                });
                self.select_chat_and_sync(jid);
            }
            SidebarAction::StartCall { peer_jid, is_video } => {
                self.handle_chat_action(ChatAction::StartCall {
                    chat_jid: peer_jid,
                    is_video,
                });
            }
            SidebarAction::RemoveCallLog(call_id) => {
                if self.cache.remove_call_log(&call_id) {
                    self.cache_dirty = true;
                }
            }
            SidebarAction::ClearCallLogs => {
                self.cache.clear_call_logs();
                self.cache_dirty = true;
            }
            SidebarAction::SelectStatusSender(sender) => {
                self.status_state.stop_video();
                self.chat_state.stop_inline_video();
                self.status_state.selected_sender = Some(sender);
                self.status_state.active_index = 0;
                self.status_state.story_started_at = Some(Instant::now());
                self.show_settings = false;
            }
            SidebarAction::OpenComposeStatus => {
                self.status_state.show_compose_modal = true;
            }
            SidebarAction::Community(comm_act) => {
                self.handle_community_action(comm_act);
            }
        }
    }

    fn handle_community_action(&mut self, act: CommunityUiAction) {
        match act {
            CommunityUiAction::None => {}
            CommunityUiAction::SelectCommunity(cjid) => {
                self.communities_state.selected_community = Some(cjid.clone());
                self.sidebar_state.selected_community = Some(cjid.clone());
                self.show_settings = false;
                let needs_fetch = self
                    .cache
                    .communities
                    .get(&cjid)
                    .is_none_or(|c| !c.subgroups_loaded);
                if needs_fetch && self.communities_state.loading_subgroups.insert(cjid.clone()) {
                    let _ = self.cmd_tx.send(UiCommand::FetchCommunitySubgroups {
                        community_jid: cjid,
                    });
                }
            }
            CommunityUiAction::OpenSubgroupChat {
                community_jid,
                chat_jid,
                name,
            } => {
                if !self.cache.chats.contains_key(&chat_jid) {
                    let parent = community_jid
                        .or_else(|| self.communities_state.selected_community.clone());
                    let sg_kind = parent.as_deref().and_then(|p| {
                        self.cache
                            .communities
                            .get(p)
                            .and_then(|c| c.subgroups.iter().find(|s| s.jid == chat_jid))
                            .map(|s| s.kind)
                    });
                    self.cache.upsert_chat(ChatSummary {
                        jid: chat_jid.clone(),
                        name,
                        is_group: true,
                        last_timestamp: chrono::Utc::now().timestamp(),
                        community_parent_jid: parent,
                        community_subgroup_kind: sg_kind,
                        ..Default::default()
                    });
                }
                self.sidebar_state.filter = SidebarFilter::All;
                self.show_settings = false;
                self.select_chat_and_sync(chat_jid);
            }
            CommunityUiAction::JoinSubgroup {
                community_jid,
                subgroup_jid,
            } => {
                if !matches!(self.conn, ConnectionState::Connected { .. }) {
                    self.toast_banner = Some((
                        "Connect to WhatsApp first.".to_string(),
                        true,
                        Instant::now(),
                    ));
                    return;
                }
                if self
                    .communities_state
                    .joining_subgroups
                    .insert(subgroup_jid.clone())
                {
                    let _ = self.cmd_tx.send(UiCommand::JoinCommunitySubgroup {
                        community_jid,
                        subgroup_jid,
                    });
                }
            }
            CommunityUiAction::RefreshSubgroups(cjid) => {
                if !matches!(self.conn, ConnectionState::Connected { .. }) {
                    self.toast_banner = Some((
                        "Connect to WhatsApp first.".to_string(),
                        true,
                        Instant::now(),
                    ));
                    return;
                }
                if self.communities_state.loading_subgroups.insert(cjid.clone()) {
                    let _ = self.cmd_tx.send(UiCommand::FetchCommunitySubgroups {
                        community_jid: cjid,
                    });
                }
            }
            CommunityUiAction::BackToList => {
                self.communities_state.selected_community = None;
                self.sidebar_state.selected_community = None;
            }
        }
    }

    fn handle_status_action(&mut self, act: StatusAction) {
        match act {
            StatusAction::None | StatusAction::SelectSender(_) => {}
            StatusAction::OpenComposeModal => {
                self.status_state.compose_focus_requested = true;
                self.status_state.show_compose_modal = true;
            }
            StatusAction::PostText { text, bg_argb } => {
                let recipients = self.cache.status_recipient_jids();
                let _ = self.cmd_tx.send(UiCommand::PostTextStatus {
                    text,
                    background_argb: bg_argb,
                    recipients,
                });
            }
            StatusAction::PostMedia { path, caption } => {
                let recipients = self.cache.status_recipient_jids();
                let _ = self.cmd_tx.send(UiCommand::PostMediaStatus {
                    path,
                    caption,
                    recipients,
                });
            }
            StatusAction::Revoke { id } => {
                let recipients = self.cache.status_recipient_jids();
                let _ = self.cmd_tx.send(UiCommand::RevokeStatus { id, recipients });
            }
            StatusAction::DownloadMedia {
                status_id,
                sender_jid,
                from_me,
                media,
            } => {
                for s in &mut self.cache.statuses {
                    if s.id == status_id
                        && let Some(m) = s.media.as_mut()
                    {
                        m.downloading = true;
                    }
                }
                let _ = self.cmd_tx.send(UiCommand::DownloadStatusMedia {
                    status_id,
                    sender_jid,
                    from_me,
                    media,
                });
            }
            StatusAction::MarkViewed {
                sender_jid,
                status_ids,
            } => {
                self.cache.mark_statuses_viewed(&sender_jid, &status_ids);
                self.cache_dirty = true;
                let _ = self.cmd_tx.send(UiCommand::MarkStatusViewed {
                    sender_jid,
                    status_ids,
                });
            }
            StatusAction::CloseViewer => {
                self.status_state.stop_video();
                self.status_state.selected_sender = None;
                self.sidebar_state.selected_status_sender = None;
            }
        }
    }

    fn handle_settings_action(
        &mut self,
        ctx: &egui::Context,
        focused: bool,
        act: SettingsAction,
    ) {
        match act {
            SettingsAction::None => {}
            SettingsAction::Close => {
                self.show_settings = false;
            }
            SettingsAction::ToggleTheme(dark) => {
                self.cache.dark_mode = dark;
                self.palette = apply_theme_with_style(
                    ctx,
                    self.cache.prefs.theme_style,
                    self.cache.dark_mode,
                );
                self.sync_notify_policy(focused);
                self.last_icon_badge_key = None;
                self.cache_dirty = true;
            }
            SettingsAction::ToggleMute => {
                self.cache.muted = !self.cache.muted;
                self.sync_notify_policy(focused);
                if let Some(tray) = &self.tray {
                    tray.set_muted(self.cache.muted);
                }
                self.cache_dirty = true;
            }
            SettingsAction::RefreshAvatars => {
                self.avatars.clear_for_refresh();
            }
            SettingsAction::SyncOlderHistory => {
                self.auto_backfill_scheduled = false;
                self.chat_state.history_auto_fetched.clear();
                self.chat_state.history_exhausted_chats.clear();
                self.request_appstate_sync(true, false);
                let _ = self.cmd_tx.send(UiCommand::SyncAllGroups);
                self.schedule_auto_history_backfill();
                self.toast_banner = Some((
                    "Syncing groups and loading older messages from phone...".to_string(),
                    false,
                    Instant::now(),
                ));
            }
            SettingsAction::UpdatePrefs(new_prefs) => {
                let autostart_changed = new_prefs.autostart != self.cache.prefs.autostart;
                if autostart_changed && self.screenshot_out.is_none() {
                    let enable_autostart = new_prefs.autostart;
                    let err_slot = Arc::clone(&self.autostart_err_slot);
                    let rep_ctx = ctx.clone();
                    let _ = std::thread::Builder::new()
                        .name("wa-autostart".to_string())
                        .spawn(move || {
                            if let Err(e) = apply_windows_autostart(enable_autostart) {
                                if let Ok(mut guard) = err_slot.lock() {
                                    *guard = Some(e.to_string());
                                }
                                rep_ctx.request_repaint();
                            }
                        });
                }
                let zoom = sanitize_zoom(new_prefs.zoom);
                ctx.set_zoom_factor(zoom);
                let show_unread = new_prefs.show_unread_counts;
                let privacy_enabled = new_prefs.privacy.enabled;
                let style_changed = new_prefs.theme_style != self.cache.prefs.theme_style;
                self.cache.prefs = new_prefs;
                self.cache.prefs.zoom = zoom;
                if style_changed {
                    self.palette = apply_theme_with_style(
                        ctx,
                        self.cache.prefs.theme_style,
                        self.cache.dark_mode,
                    );
                }
                self.sync_notify_policy(focused);
                let unread_now = self.cache.total_unread_count();
                self.last_window_unread = u32::MAX;
                self.last_icon_badge_key = None;
                let badge_pal = badge_colors_for_theme(
                    self.cache.prefs.theme_style,
                    self.cache.dark_mode,
                    self.cache.prefs.bubble_style,
                );
                if let Some(tray) = &mut self.tray {
                    tray.set_privacy(privacy_enabled);
                    tray.set_unread_badge(unread_now, show_unread, badge_pal);
                }
                self.cache_dirty = true;
            }
            SettingsAction::UpdateLockConfig(new_lock) => {
                if self.screenshot_out.is_none()
                    && let Err(e) = new_lock.save_atomic(&self.lock_path)
                {
                    self.toast_banner = Some((
                        format!("Failed to save App Lock: {e}"),
                        true,
                        Instant::now(),
                    ));
                } else {
                    let msg = if new_lock.is_active() {
                        "App Lock settings updated."
                    } else {
                        "App Lock disabled."
                    };
                    self.lock_cfg = new_lock;
                    self.toast_banner = Some((msg.to_string(), false, Instant::now()));
                }
            }
            SettingsAction::LockNow => {
                if self.lock_cfg.is_active() {
                    self.is_locked = true;
                    self.lock_state = LockScreenState {
                        focus_requested: true,
                        ..Default::default()
                    };
                }
            }
            SettingsAction::OpenAvatarLightbox { jid, name } => {
                self.open_avatar_lightbox(jid, None, false, name);
            }
            SettingsAction::PickWallpaper => {
                if let Some(src) = rfd::FileDialog::new()
                    .add_filter("Images", &["png", "jpg", "jpeg", "webp", "gif", "bmp"])
                    .set_title("Choose Chat Wallpaper")
                    .pick_file()
                {
                    let data_dir = self
                        .cache_path
                        .parent()
                        .filter(|p| !p.as_os_str().is_empty())
                        .unwrap_or_else(|| Path::new("data"));
                    match WallpaperCache::import_wallpaper_file(&src, data_dir) {
                        Ok(saved) => {
                            self.cache.prefs.wallpaper_path = Some(saved);
                            self.wallpaper_cache.invalidate();
                            self.cache_dirty = true;
                            self.toast_banner = Some((
                                "Chat wallpaper updated.".to_string(),
                                false,
                                Instant::now(),
                            ));
                        }
                        Err(e) => {
                            self.toast_banner = Some((
                                format!("Failed to set wallpaper: {e}"),
                                true,
                                Instant::now(),
                            ));
                        }
                    }
                }
            }
            SettingsAction::ClearWallpaper => {
                if let Some(prev) = self.cache.prefs.wallpaper_path.take()
                    && prev
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n == "wallpaper_active.jpg")
                {
                    let _ = std::fs::remove_file(prev);
                }
                self.wallpaper_cache.invalidate();
                self.cache_dirty = true;
                self.toast_banner = Some((
                    "Chat wallpaper reset to default.".to_string(),
                    false,
                    Instant::now(),
                ));
            }
        }
    }

    fn handle_nav_action(&mut self, act: NavAction) {
        match act {
            NavAction::None => {}
            NavAction::ToggleSettings => {
                self.show_settings = !self.show_settings;
                if self.show_settings {
                    self.chat_state.show_contact_info = false;
                    self.status_state.stop_video();
                }
            }
            NavAction::SwitchSection(target) => {
                if !matches!(
                    self.sidebar_state.filter,
                    SidebarFilter::Calls | SidebarFilter::Status | SidebarFilter::Communities
                ) {
                    self.last_chat_filter = self.sidebar_state.filter;
                }
                let was_chats = !self.show_settings
                    && !matches!(
                        self.sidebar_state.filter,
                        SidebarFilter::Calls | SidebarFilter::Status | SidebarFilter::Communities
                    );
                self.show_settings = false;
                self.sidebar_state.show_new_chat = false;
                self.sidebar_state.scroll_to_top = true;
                if target != SidebarFilter::Status {
                    self.status_state.stop_video();
                }
                if target == SidebarFilter::All {
                    self.sidebar_state.filter = if was_chats {
                        SidebarFilter::All
                    } else {
                        self.last_chat_filter
                    };
                } else {
                    self.sidebar_state.filter = target;
                    if target == SidebarFilter::Communities
                        && !self.communities_state.loading_communities
                    {
                        self.communities_state.loading_communities = true;
                        self.sidebar_state.loading_communities = true;
                        let _ = self.cmd_tx.send(UiCommand::SyncCommunities);
                    }
                }
            }
        }
    }

    fn handle_profile_drawer_action(&mut self, ctx: &egui::Context, act: ProfileDrawerAction) {
        match act {
            ProfileDrawerAction::None => {}
            ProfileDrawerAction::Close => {
                self.chat_state.show_contact_info = false;
                self.chat_state.inspected_contact_jid = None;
            }
            ProfileDrawerAction::BackToGroupInfo => {
                self.chat_state.inspected_contact_jid = None;
                self.chat_state.profile_tab = crate::ui::chat::ProfileTab::Overview;
                if let Some(active) = self.active_chat.clone() {
                    self.request_chat_profile(&active, false);
                }
            }
            ProfileDrawerAction::InspectMember { jid, name } => {
                let canon = self.cache.canonical_chat_jid(&jid);
                if !name.trim().is_empty() {
                    self.cache.upsert_push_name(&canon, &name);
                }
                self.chat_state.inspected_contact_jid = Some(canon.clone());
                self.chat_state.profile_tab = crate::ui::chat::ProfileTab::Overview;
                self.chat_state.group_edit_mode = false;
                self.chat_state.confirm_danger_action = None;
                if matches!(self.conn, ConnectionState::Connected { .. }) {
                    let _ = self.cmd_tx.send(UiCommand::SubscribePresence {
                        chat_jid: canon.clone(),
                    });
                }
                self.request_chat_profile(&canon, false);
            }
            ProfileDrawerAction::OpenCommunity(parent_jid) => {
                self.chat_state.show_contact_info = false;
                self.chat_state.inspected_contact_jid = None;
                self.sidebar_state.filter = SidebarFilter::Communities;
                self.communities_state.selected_community = Some(parent_jid.clone());
                self.sidebar_state.selected_community = Some(parent_jid.clone());
                let needs_fetch = self
                    .cache
                    .communities
                    .get(&parent_jid)
                    .is_none_or(|c| !c.subgroups_loaded);
                if needs_fetch
                    && self
                        .communities_state
                        .loading_subgroups
                        .insert(parent_jid.clone())
                {
                    let _ = self.cmd_tx.send(UiCommand::FetchCommunitySubgroups {
                        community_jid: parent_jid,
                    });
                }
            }
            ProfileDrawerAction::RefreshProfile(j) => {
                self.request_chat_profile(&j, true);
            }
            ProfileDrawerAction::OpenInChatSearch => {
                self.chat_state.show_search = true;
                self.chat_state.search_focus_requested = true;
                self.chat_state.show_contact_info = false;
            }
            ProfileDrawerAction::ToggleMute(j) => {
                let muted = self.cache.toggle_chat_mute(&j);
                self.cache_dirty = true;
                self.sync_notify_policy(ctx.input(|i| i.focused) && !self.is_locked);
                let _ = self.cmd_tx.send(UiCommand::SyncMuteChat {
                    chat_jid: j,
                    muted,
                    duration_secs: None,
                });
            }
            ProfileDrawerAction::MuteChatFor {
                chat_jid,
                duration_secs,
            } => {
                self.cache.set_muted(&chat_jid, true);
                self.cache_dirty = true;
                self.sync_notify_policy(ctx.input(|i| i.focused) && !self.is_locked);
                let _ = self.cmd_tx.send(UiCommand::SyncMuteChat {
                    chat_jid,
                    muted: true,
                    duration_secs,
                });
            }
            ProfileDrawerAction::TogglePin(j) => {
                self.toggle_pin_and_sync(j);
            }
            ProfileDrawerAction::ToggleArchive(j) => {
                let archived = self.cache.toggle_archived(&j);
                self.cache_dirty = true;
                self.sync_notify_metadata_if_dirty();
                let range = self.cache.chat_sync_range(&j);
                let _ = self.cmd_tx.send(UiCommand::SyncArchiveChat {
                    chat_jid: j,
                    archived,
                    range,
                });
            }
            ProfileDrawerAction::ToggleUnread(j, unread) => {
                if unread {
                    self.cache.mark_chat_unread(&j);
                    self.cache_dirty = true;
                    let range = self.cache.chat_sync_range(&j);
                    let _ = self.cmd_tx.send(UiCommand::SyncMarkReadState {
                        chat_jid: j,
                        read: false,
                        read_items: Vec::new(),
                        range,
                    });
                } else {
                    self.dispatch_mark_chat_read(&j, true);
                    self.cache_dirty = true;
                }
            }
            ProfileDrawerAction::ClearChatConfirmed(j) => {
                let range = self.cache.chat_sync_range(&j);
                self.cache.clear_chat_messages(&j);
                self.cache_dirty = true;
                let _ = self.cmd_tx.send(UiCommand::SyncClearChat {
                    chat_jid: j,
                    range,
                });
            }
            ProfileDrawerAction::ToggleBlockConfirmed(j, blocked) => {
                self.cache.set_blocked(&j, blocked);
                self.cache_dirty = true;
                let _ = self.cmd_tx.send(UiCommand::SetContactBlocked {
                    chat_jid: j,
                    blocked,
                });
            }
            ProfileDrawerAction::LeaveGroupConfirmed(j) => {
                self.chat_state.show_contact_info = false;
                self.cache.set_archived(&j, true);
                self.cache_dirty = true;
                let _ = self.cmd_tx.send(UiCommand::LeaveGroup { chat_jid: j });
            }
            ProfileDrawerAction::CopyGroupInviteLink(j) => {
                let _ = self.cmd_tx.send(UiCommand::FetchGroupInviteLink { chat_jid: j });
            }
            ProfileDrawerAction::UpdateGroupInfo {
                chat_jid,
                subject,
                description,
            } => {
                if let Some(subject) = subject {
                    let _ = self.cmd_tx.send(UiCommand::UpdateGroupSubject {
                        chat_jid: chat_jid.clone(),
                        subject,
                    });
                }
                if let Some(description) = description {
                    let _ = self.cmd_tx.send(UiCommand::UpdateGroupDescription {
                        chat_jid,
                        description,
                    });
                }
            }
            ProfileDrawerAction::OpenMemberChat { jid, name } => {
                self.cache.upsert_chat(ChatSummary {
                    jid: jid.clone(),
                    name,
                    is_group: jid.ends_with("@g.us"),
                    last_timestamp: chrono::Utc::now().timestamp(),
                    ..Default::default()
                });
                self.select_chat_and_sync(jid);
            }
            ProfileDrawerAction::JumpToMessage(mid) => {
                self.chat_state.jump_to_msg_id = Some(mid);
                self.chat_state.show_contact_info = false;
            }
            ProfileDrawerAction::UnstarMessage { chat_jid, msg } => {
                self.cache.set_message_starred(&chat_jid, &msg.id, false);
                self.cache_dirty = true;
                let _ = self.cmd_tx.send(UiCommand::SyncStarMessage {
                    chat_jid,
                    msg_id: msg.id,
                    sender_jid: msg.sender_jid,
                    from_me: msg.from_me,
                    starred: false,
                });
            }
            ProfileDrawerAction::OpenAvatarLightbox {
                jid,
                fallback_jid,
                is_group,
                name,
            } => {
                self.open_avatar_lightbox(jid, fallback_jid, is_group, name);
            }
            ProfileDrawerAction::OpenMediaLightbox {
                chat_jid,
                msg_id,
                auto_open_video,
            } => {
                self.open_media_lightbox(chat_jid, msg_id, auto_open_video);
            }
            ProfileDrawerAction::OpenDocumentPreview { chat_jid, msg_id } => {
                self.open_document_preview(ctx, chat_jid, msg_id);
            }
            ProfileDrawerAction::CopyPhoto { chat_jid, msg_id } => {
                self.copy_photo_for_message(ctx, &chat_jid, &msg_id);
            }
            ProfileDrawerAction::SaveMedia {
                chat_jid,
                msg_id,
                pick_location,
            } => {
                self.save_media_for_message(ctx, &chat_jid, &msg_id, pick_location);
            }
        }
    }

    fn render_active_chat_body(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        chat_jid: &str,
        show_back: bool,
        compact_height: bool,
        compact_width: bool,
    ) {
        let pres_snapshot = self.presences.get(chat_jid).cloned();
        let mut pending_action = ChatAction::None;

        if ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::F)) {
            self.chat_state.show_search = true;
            self.chat_state.search_focus_requested = true;
        }
        let hdr_margin = if compact_height || compact_width {
            egui::Margin::symmetric(10, 6)
        } else {
            egui::Margin::symmetric(14, 8)
        };
        let hdr_exact_h = estimate_chat_header_exact_height(
            ctx,
            self.chat_state.show_search,
            ui.available_width(),
            compact_height,
            hdr_margin,
        );
        let hdr_resp = egui::Panel::top("wa_chat_header")
            .resizable(false)
            .show_separator_line(false)
            .exact_size(hdr_exact_h)
            .frame(
                egui::Frame::new()
                    .fill(self.palette.bg_header)
                    .inner_margin(hdr_margin),
            )
            .show(ui, |ui| {
                pending_action = render_chat_header_with_layout(
                    ui,
                    ctx,
                    &self.palette,
                    &self.cache,
                    &mut self.avatars,
                    chat_jid,
                    None,
                    pres_snapshot.as_ref(),
                    &mut self.chat_state,
                    &self.cmd_tx,
                    show_back,
                    compact_height,
                );
            });
        let px = (1.0 / ctx.pixels_per_point()).clamp(0.5, 1.0);
        let hdr_r = hdr_resp.response.rect;
        ui.painter().hline(
            hdr_r.x_range(),
            hdr_r.bottom() - px * 0.5,
            Stroke::new(px, self.palette.divider),
        );
        self.chat_header_bottom = Some(hdr_r.bottom());
        self.handle_chat_action(pending_action);

        let mut composer_action = ChatAction::None;
        let comp_margin = if compact_height || compact_width {
            egui::Margin::symmetric(10, 7)
        } else {
            egui::Margin::symmetric(14, 10)
        };
        let mut comp_panel = egui::Panel::bottom("wa_chat_composer")
            .resizable(false)
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(self.palette.bg_composer)
                    .inner_margin(comp_margin),
            );
        if let Some(exact_h) = estimate_composer_panel_exact_height(
            ui,
            &self.palette,
            &self.chat_state,
            ui.available_width(),
            comp_margin,
        ) {
            comp_panel = comp_panel.exact_size(exact_h);
        }
        let comp_resp = comp_panel.show(ui, |ui| {
            composer_action = render_chat_composer(
                ui,
                ctx,
                &self.palette,
                &self.cache,
                &self.media_dir,
                chat_jid,
                &mut self.chat_state,
                &self.cmd_tx,
            );
        });
        let comp_r = comp_resp.response.rect;
        ui.painter().hline(
            comp_r.x_range(),
            comp_r.top() + px * 0.5,
            Stroke::new(px, self.palette.divider),
        );
        self.handle_chat_action(composer_action);

        let mut msg_action = ChatAction::None;
        let body_margin = if compact_width {
            egui::Margin::symmetric(8, 8)
        } else if compact_height {
            egui::Margin::symmetric(12, 8)
        } else {
            egui::Margin::symmetric(18, 12)
        };
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(self.palette.bg_surface)
                    .inner_margin(egui::Margin::ZERO),
            )
            .show(ui, |ui| {
                self.wallpaper_cache.paint_chat_wallpaper(
                    ctx,
                    ui.painter(),
                    ui.max_rect(),
                    &self.cache.prefs,
                    &self.palette,
                );
                egui::Frame::new().inner_margin(body_margin).show(ui, |ui| {
                    msg_action = render_chat_messages(
                        ui,
                        ctx,
                        &self.palette,
                        &self.cache,
                        &mut self.avatars,
                        chat_jid,
                        &mut self.chat_state,
                        &self.cmd_tx,
                    );
                });
            });
        self.handle_chat_action(msg_action);

        let fwd_action =
            render_forward_modal(ctx, &self.palette, &self.cache, &mut self.chat_state);
        self.handle_chat_action(fwd_action);
        render_message_info_modal(ctx, &self.palette, &self.cache, &mut self.chat_state);
        let react_action = render_reaction_details_modal(
            ctx,
            &self.palette,
            &self.cache,
            &mut self.avatars,
            &mut self.chat_state,
            &self.cmd_tx,
        );
        self.handle_chat_action(react_action);
        if let Some(gjid) = self.chat_state.pending_group_meta_refresh.take()
            && matches!(self.conn, ConnectionState::Connected { .. })
            && self.group_meta_refreshed.insert(gjid.clone())
        {
            let _ = self.cmd_tx.send(UiCommand::FetchChatProfile {
                chat_jid: gjid,
                is_group: true,
            });
        }
        let stk_action = render_sticker_action_modal(
            ctx,
            &self.palette,
            &self.cache,
            self.active_chat.as_deref(),
            &mut self.chat_state,
            &self.cmd_tx,
        );
        self.handle_chat_action(stk_action);
        let comp_action = render_composer_modals(
            ctx,
            &self.palette,
            &self.cache,
            &self.media_dir,
            self.active_chat.as_deref(),
            &mut self.chat_state,
        );
        self.handle_chat_action(comp_action);

        let (hovered_files, dropped_files) =
            ctx.input(|i| (i.raw.hovered_files.clone(), i.raw.dropped_files.clone()));
        if !hovered_files.is_empty() {
            let screen = ctx.content_rect();
            let painter = ctx.layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                ui.scope_id().with("wa_dnd_overlay"),
            ));
            painter.rect_filled(
                screen,
                CornerRadius::ZERO,
                Color32::from_rgba_unmultiplied(15, 23, 42, 130),
            );
            let box_w = (screen.width() - 32.0).clamp(220.0, 300.0);
            let box_rect = egui::Rect::from_center_size(screen.center(), Vec2::new(box_w, 96.0));
            painter.rect(
                box_rect,
                CornerRadius::same(16),
                self.palette.bg_surface,
                Stroke::new(2.0, self.palette.accent),
                egui::StrokeKind::Inside,
            );
            painter.text(
                box_rect.center(),
                egui::Align2::CENTER_CENTER,
                "Drop photos or files to attach",
                FontId::proportional(14.0),
                self.palette.text_primary,
            );
        }
        if !dropped_files.is_empty() && self.active_chat.is_some() {
            for f in dropped_files {
                self.chat_state
                    .pending_attachments
                    .push((f.path().to_path_buf(), false));
            }
            self.chat_state.show_attach_menu = false;
            self.chat_state.composer_focus_requested = true;
        }
    }
}

impl eframe::App for CinderApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.chat_header_bottom = None;
        if !self.zoom_applied {
            ctx.set_zoom_factor(sanitize_zoom(self.cache.prefs.zoom));
            self.zoom_applied = true;
        }
        self.drain_backend_events(&ctx);
        self.avatars.poll_decoded(&ctx, &self.cmd_tx);
        self.lightbox_state.poll_decoded(&ctx);
        self.poll_tray(&ctx);
        if let Ok(mut err_slot) = self.autostart_err_slot.try_lock()
            && let Some(err) = err_slot.take()
        {
            self.toast_banner = Some((
                format!("Autostart update failed: {err}"),
                true,
                Instant::now(),
            ));
        }
        if let Ok(mut save_slot) = self.save_media_result_slot.try_lock()
            && let Some(res) = save_slot.take()
        {
            match res {
                Ok(dest) => {
                    self.downloaded_toast = Some((dest, Instant::now()));
                }
                Err(err) => {
                    self.toast_banner = Some((err, true, Instant::now()));
                }
            }
        }
        if self.show_window_signal.swap(false, Ordering::SeqCst) {
            let _ = crate::tray::restore_and_focus_main_window();
            ctx.send_viewport_cmd(ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(ViewportCommand::Focus);
            ctx.request_repaint();
        }
        if !self.is_locked
            && let Some(target_jid) = self
                .open_chat_signal
                .lock()
                .ok()
                .and_then(|mut g| g.take())
        {
            let canonical_jid = prepare_notification_chat_target(
                &self.cache,
                &mut self.sidebar_state,
                &mut self.chat_state,
                &mut self.show_settings,
                &mut self.idle_dim_active,
                &mut self.lightbox_state,
                &target_jid,
            );
            self.select_chat_and_sync(canonical_jid);
            ctx.request_repaint();
        }

        if self.lightbox_state.is_open()
            && !self.idle_dim_active
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.lightbox_state.close();
        }

        let (focused, has_activity, has_interaction) = ctx.input(|i| {
            let act = i.events.iter().any(|ev| {
                matches!(
                    ev,
                    egui::Event::PointerMoved(_)
                        | egui::Event::PointerButton { pressed: true, .. }
                        | egui::Event::MouseWheel { .. }
                        | egui::Event::Key { pressed: true, .. }
                        | egui::Event::Text(_)
                )
            });
            let inter = i.pointer.any_pressed()
                || i.pointer.any_released()
                || i.smooth_scroll_delta.length_sq() > 0.25
                || i.events.iter().any(|ev| {
                    matches!(
                        ev,
                        egui::Event::Key { pressed: true, .. } | egui::Event::Text(_)
                    )
                });
            (i.focused, act, inter)
        });

        if has_activity {
            self.last_activity = Instant::now();
        }
        if has_interaction && !self.idle_dim_active {
            self.last_user_interaction = Instant::now();
        }
        let effective_window_focused =
            (focused || crate::tray::is_main_window_foreground()) && !self.is_locked;
        if let Ok(mut guard) = self.notify_policy.lock()
            && guard.window_focused != effective_window_focused
        {
            guard.window_focused = effective_window_focused;
        }

        if self.screenshot_out.is_none() {
            let idle_secs = self.last_activity.elapsed().as_secs();
            if !self.is_locked && self.lock_cfg.should_lock_when_idle(idle_secs) {
                self.is_locked = true;
                self.idle_dim_active = false;
                self.idle_dim_taps = 0;
                self.lock_state = LockScreenState {
                    focus_requested: true,
                    ..Default::default()
                };
            }
            let privacy_idle_secs = self.cache.prefs.privacy.idle_secs;
            if !self.cache.prefs.privacy.enabled
                && privacy_idle_secs > 0
                && idle_secs >= u64::from(privacy_idle_secs)
            {
                self.cache.prefs.privacy.enabled = true;
                if let Some(tray) = &self.tray {
                    tray.set_privacy(true);
                }
                self.sync_notify_policy(focused);
                self.cache_dirty = true;
            }
            if (!self.is_locked && self.lock_cfg.is_active() && self.lock_cfg.idle_secs > 0)
                || (!self.cache.prefs.privacy.enabled && privacy_idle_secs > 0)
            {
                ctx.request_repaint_after(Duration::from_secs(5));
            }
        }

        let idle_dim_secs = self.cache.prefs.idle_dim_secs;
        let main_workspace_ready = self.is_paired_session()
            && !matches!(
                self.conn,
                ConnectionState::WaitingQr { .. } | ConnectionState::WaitingPairCode { .. }
            )
            && !self.initial_login_sync_active();
        let idle_dim_blocked = self.is_locked
            || !main_workspace_ready
            || self.screenshot_out.is_some()
            || self.call_state.active.is_some()
            || self.chat_state.voice_recorder.is_some()
            || self.lightbox_state.is_open();
        if self.screenshot_idle {
            self.idle_dim_active = true;
            self.idle_dim_taps = self.screenshot_idle_taps;
        } else if idle_dim_blocked || idle_dim_secs == 0 {
            if self.idle_dim_active {
                self.idle_dim_active = false;
                self.idle_dim_taps = 0;
                self.last_user_interaction = Instant::now();
            }
        } else if !self.idle_dim_active {
            let interaction_idle = self.last_user_interaction.elapsed().as_secs();
            if interaction_idle >= u64::from(idle_dim_secs) {
                self.idle_dim_active = true;
                self.idle_dim_taps = 0;
            } else {
                let rem = u64::from(idle_dim_secs)
                    .saturating_sub(interaction_idle)
                    .clamp(1, 5);
                ctx.request_repaint_after(Duration::from_secs(rem));
            }
        }

        if !self.is_locked && !self.idle_dim_active {
            let (toggle_privacy, lock_shortcut, zoom_in, zoom_out, zoom_reset) = ctx.input(|i| {
                let ctrl = i.modifiers.command || i.modifiers.ctrl;
                let shift = i.modifiers.shift;
                let tp = ctrl && shift && i.key_pressed(egui::Key::P);
                let lk = ctrl && shift && i.key_pressed(egui::Key::L);
                let zi = ctrl && (i.key_pressed(egui::Key::Equals) || i.key_pressed(egui::Key::Plus));
                let zo = ctrl && i.key_pressed(egui::Key::Minus);
                let zr = ctrl && i.key_pressed(egui::Key::Num0);
                (tp, lk, zi, zo, zr)
            });
            if toggle_privacy {
                self.cache.prefs.privacy.enabled = !self.cache.prefs.privacy.enabled;
                if let Some(tray) = &self.tray {
                    tray.set_privacy(self.cache.prefs.privacy.enabled);
                }
                self.sync_notify_policy(focused);
                self.cache_dirty = true;
            }
            if lock_shortcut {
                if self.lock_cfg.is_active() {
                    self.is_locked = true;
                    self.lock_state = LockScreenState {
                        focus_requested: true,
                        ..Default::default()
                    };
                } else {
                    self.toast_banner = Some((
                        "Enable App Lock in Settings first.".to_string(),
                        false,
                        Instant::now(),
                    ));
                }
            }
            if zoom_in {
                let z = step_zoom(self.cache.prefs.zoom, true);
                self.cache.prefs.zoom = z;
                ctx.set_zoom_factor(z);
                self.cache_dirty = true;
            } else if zoom_out {
                let z = step_zoom(self.cache.prefs.zoom, false);
                self.cache.prefs.zoom = z;
                ctx.set_zoom_factor(z);
                self.cache_dirty = true;
            } else if zoom_reset {
                self.cache.prefs.zoom = 1.0;
                ctx.set_zoom_factor(1.0);
                self.cache_dirty = true;
            }

            // Ctrl+Tab / Ctrl+Shift+Tab switches chats like WhatsApp Desktop
            let cycle_dir = ctx.input_mut(|i| {
                let ctrl = i.modifiers.ctrl || i.modifiers.command;
                if ctrl && i.consume_key(egui::Modifiers::CTRL.plus(egui::Modifiers::SHIFT), egui::Key::Tab) {
                    Some(-1_isize)
                } else if ctrl && i.consume_key(egui::Modifiers::CTRL, egui::Key::Tab) {
                    Some(1_isize)
                } else {
                    None
                }
            });
            if let Some(dir) = cycle_dir
                && !self.sidebar_state.cached_visible_jids.is_empty()
            {
                let list = &self.sidebar_state.cached_visible_jids;
                let cur_idx = self
                    .active_chat
                    .as_deref()
                    .and_then(|a| list.iter().position(|j| j == a));
                let next_idx = match cur_idx {
                    Some(idx) => {
                        let len = list.len() as isize;
                        ((idx as isize + dir).rem_euclid(len)) as usize
                    }
                    None => 0,
                };
                if let Some(next_jid) = list.get(next_idx).cloned() {
                    self.select_chat_and_sync(next_jid);
                }
            }

            if ctx.input(|i| i.modifiers.alt && i.key_pressed(egui::Key::ArrowLeft))
                && ResponsiveLayout::from_viewport(ctx.content_rect().size()).tier
                    == LayoutTier::Compact
            {
                if self.show_settings {
                    self.show_settings = false;
                } else if self.chat_state.show_contact_info {
                    self.chat_state.show_contact_info = false;
                }
            }
        }

        // Focus-aware read sync & WhatsApp Desktop online/offline presence lifecycle
        let focused_and_unlocked = focused && !self.is_locked;
        if focused_and_unlocked && !self.was_focused_and_unlocked {
            if self
                .unfocused_since
                .is_some_and(|t| t.elapsed() >= Duration::from_secs(20))
                && matches!(self.conn, ConnectionState::Connected { .. })
            {
                self.last_periodic_sync = Instant::now();
                let need_full_snapshot =
                    !self.cache.phonebook_synced || !self.cache.chat_flags_synced;
                self.request_appstate_sync(need_full_snapshot, true);
            }
            if let Some(active) = self.active_chat.clone()
                && self
                    .cache
                    .chats
                    .get(&active)
                    .is_some_and(|c| c.unread_count > 0)
            {
                self.dispatch_mark_chat_read(&active, true);
            }
        }
        self.was_focused_and_unlocked = focused_and_unlocked;

        if matches!(self.conn, ConnectionState::Connected { .. }) {
            if focused_and_unlocked {
                self.unfocused_since = None;
                if self.own_presence_available != Some(true) {
                    self.own_presence_available = Some(true);
                    let _ = self.cmd_tx.send(UiCommand::SetOwnPresence { available: true });
                }
            } else {
                let since = *self.unfocused_since.get_or_insert_with(Instant::now);
                if since.elapsed() >= Duration::from_secs(15)
                    && self.own_presence_available != Some(false)
                {
                    self.own_presence_available = Some(false);
                    let _ = self.cmd_tx.send(UiCommand::SetOwnPresence { available: false });
                }
            }

            // Outgoing typing indicator (<chatstate>) when user types in active chat
            let snapshot_changed = self.active_chat.as_deref()
                != self.last_draft_snapshot.0.as_deref()
                || self.chat_state.draft != self.last_draft_snapshot.1;
            if snapshot_changed {
                let same_chat =
                    self.active_chat.as_deref() == self.last_draft_snapshot.0.as_deref();
                self.last_draft_snapshot =
                    (self.active_chat.clone(), self.chat_state.draft.clone());
                if same_chat
                    && !self.is_locked
                    && let Some(cid) = self.active_chat.clone()
                {
                    if self.chat_state.draft.trim().is_empty() {
                        self.last_draft_edit = None;
                        if let Some((tj, _)) = self.typing_sent_chat.take() {
                            let _ = self.cmd_tx.send(UiCommand::SendChatState {
                                chat_jid: tj,
                                activity: TypingActivity::Idle,
                            });
                        }
                    } else {
                        self.last_draft_edit = Some(Instant::now());
                        let need_send = match &self.typing_sent_chat {
                            Some((tj, ts)) if tj == &cid => ts.elapsed() >= Duration::from_secs(8),
                            _ => true,
                        };
                        if need_send {
                            self.typing_sent_chat = Some((cid.clone(), Instant::now()));
                            let _ = self.cmd_tx.send(UiCommand::SendChatState {
                                chat_jid: cid,
                                activity: TypingActivity::Typing,
                            });
                        }
                    }
                }
            } else if let Some(last_edit) = self.last_draft_edit
                && last_edit.elapsed() >= Duration::from_secs(4)
            {
                self.last_draft_edit = None;
                if let Some((tj, _)) = self.typing_sent_chat.take() {
                    let _ = self.cmd_tx.send(UiCommand::SendChatState {
                        chat_jid: tj,
                        activity: TypingActivity::Idle,
                    });
                }
            }

            // Expire timed-out on-demand history requests after 18s
            self.chat_state
                .history_loading_chats
                .retain(|_, (since, _)| since.elapsed() < Duration::from_secs(18));

            if !self.cache.initial_login_sync_done {
                if let Some(started_at) = self.initial_sync_started_at {
                    let hist_pct = self.chat_state.history_sync_progress.as_ref().map(|(_, p)| *p);
                    let (phase_label, pct, is_complete) = compute_initial_login_sync_state(
                        self.cache.chats.len(),
                        self.cache.contacts.len(),
                        self.cache.phonebook_synced,
                        self.cache.chat_flags_synced,
                        self.groups_synced_this_session,
                        self.seen_full_history_done,
                        hist_pct,
                        started_at.elapsed().as_secs(),
                        self.last_history_chunk_at.map(|t| t.elapsed().as_secs()),
                        self.offline_sync_completed_at.map(|t| t.elapsed().as_secs()),
                        self.history_backfill_queue.len(),
                        self.auto_backfill_total,
                    );
                    self.chat_state.history_sync_progress = Some((phase_label, pct));
                    if is_complete {
                        self.cache.initial_login_sync_done = true;
                        self.initial_sync_started_at = None;
                        self.cache_dirty = true;
                        if self.history_backfill_queue.is_empty() && self.auto_backfill_total == 0 {
                            self.chat_state.history_sync_progress = None;
                        }
                    }
                }
                if !self.auto_backfill_scheduled && !self.cache.chats.is_empty() {
                    let should_start = self.seen_full_history_done
                        || self
                            .last_history_chunk_at
                            .is_some_and(|t| t.elapsed() >= Duration::from_secs(10))
                        || (self.last_history_chunk_at.is_none()
                            && self
                                .offline_sync_completed_at
                                .is_some_and(|t| t.elapsed() >= Duration::from_secs(4)));
                    if should_start {
                        self.schedule_auto_history_backfill();
                    }
                }
            }

            // Gradually drain queued older history backfill in background
            if !self.history_backfill_queue.is_empty() {
                let due = self
                    .last_backfill_dispatch
                    .is_none_or(|t| t.elapsed() >= Duration::from_millis(900));
                if due
                    && self.chat_state.history_loading_chats.len() < 3
                    && let Some(next_jid) = self.history_backfill_queue.pop_front()
                {
                    self.last_backfill_dispatch = Some(Instant::now());
                    self.chat_state.history_auto_fetched.insert(next_jid.clone());
                    self.request_older_history_for_chat(&next_jid, 50, false);
                    if self.auto_backfill_total > 0 {
                        let done = self
                            .auto_backfill_total
                            .saturating_sub(self.history_backfill_queue.len());
                        let pct = ((done * 100) / self.auto_backfill_total).min(99) as u32;
                        self.chat_state.history_sync_progress = Some((
                            format!("Older messages ({done}/{})", self.auto_backfill_total),
                            pct,
                        ));
                    }
                }
            } else if self.auto_backfill_total > 0 && self.chat_state.history_loading_chats.is_empty()
            {
                self.auto_backfill_total = 0;
                self.chat_state.history_sync_progress = None;
            }

            if self.initial_sync_started_at.is_some()
                || self.chat_state.history_sync_progress.is_some()
                || !self.history_backfill_queue.is_empty()
                || (!self.cache.initial_login_sync_done
                    && !self.auto_backfill_scheduled
                    && !self.cache.chats.is_empty())
            {
                ctx.request_repaint_after(Duration::from_millis(450));
            }

            if self.next_appstate_retry_at.is_some_and(|t| Instant::now() >= t) {
                self.next_appstate_retry_at = None;
                let need_full_snapshot =
                    !self.cache.phonebook_synced || !self.cache.chat_flags_synced;
                self.request_appstate_sync(need_full_snapshot, true);
                if self.offline_sync_interrupted {
                    let _ = self.cmd_tx.send(UiCommand::SyncAllGroups);
                }
            }

            if self.next_appstate_retry_at.is_some() {
                ctx.request_repaint_after(Duration::from_secs(1));
            }

            if self.last_periodic_sync.elapsed() >= Duration::from_secs(120) {
                self.last_periodic_sync = Instant::now();
                let need_full_snapshot =
                    !self.cache.phonebook_synced || !self.cache.chat_flags_synced;
                self.request_appstate_sync(need_full_snapshot, true);
            }
        }

        let unread_total = self.cache.total_unread_count();
        let effective_unread = if self.cache.prefs.show_unread_counts {
            unread_total
        } else {
            0
        };
        let badge_pal = badge_colors_for_theme(
            self.cache.prefs.theme_style,
            self.cache.dark_mode,
            self.cache.prefs.bubble_style,
        );
        let icon_key = (effective_unread, badge_pal);
        if unread_total != self.last_window_unread || self.last_icon_badge_key != Some(icon_key) {
            let taskbar_ok = set_taskbar_unread_badge(effective_unread, badge_pal);
            self.last_window_unread = unread_total;
            if taskbar_ok {
                self.last_icon_badge_key = Some(icon_key);
            } else {
                ctx.request_repaint_after(Duration::from_millis(250));
            }
            if let Some(tray) = &mut self.tray {
                tray.set_unread_badge(unread_total, self.cache.prefs.show_unread_counts, badge_pal);
            }
            let title = if effective_unread > 0 {
                format!("({effective_unread}) Cinder")
            } else {
                "Cinder".to_string()
            };
            ctx.send_viewport_cmd(ViewportCommand::Title(title));
        }

        if let Some(out_path) = self.screenshot_out.clone() {
            if !self.screenshot_demo_applied && (self.screenshot_dark || self.screenshot_imessage) {
                if self.screenshot_dark {
                    self.cache.dark_mode = true;
                }
                if self.screenshot_imessage {
                    self.cache.prefs.theme_style = ThemeStyle::IMessage;
                }
                self.palette = apply_theme_with_style(
                    &ctx,
                    self.cache.prefs.theme_style,
                    self.cache.dark_mode,
                );
            }
            if let Some(ms) = self.screenshot_mascot
                && !self.screenshot_demo_applied
            {
                self.cache.prefs.mascot_style = ms;
            }
            if self.screenshot_privacy && !self.screenshot_demo_applied {
                self.cache.prefs.privacy.enabled = true;
            }
            if self.screenshot_lock && !self.screenshot_demo_applied {
                if !self.lock_cfg.is_active() {
                    self.lock_cfg.enabled = true;
                    self.lock_cfg.password_hash =
                        Some("pbkdf2_sha256$100000$00$00".to_string());
                }
                self.is_locked = true;
            }
            if self.screenshot_settings {
                self.show_settings = true;
                if !self.screenshot_demo_applied
                    && let Ok(tab) = std::env::var("CINDER_SCREENSHOT_SETTINGS_TAB")
                    && let Some(sec) = SettingsSection::from_env_name(&tab)
                {
                    self.settings_state.active_section = sec;
                }
            } else if self.screenshot_sidebar {
                self.show_settings = false;
            } else if self.screenshot_empty {
                self.active_chat = None;
            } else if self.active_chat.is_none() {
                let target_filter = std::env::var("CINDER_SCREENSHOT_CHAT")
                    .ok()
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty());
                self.active_chat = if let Some(filter) = target_filter {
                    self.cache
                        .chats
                        .values()
                        .filter(|c| {
                            self.cache
                                .display_name(&c.jid)
                                .to_ascii_lowercase()
                                .contains(&filter)
                        })
                        .max_by_key(|c| c.last_timestamp)
                        .map(|c| c.jid.clone())
                } else {
                    None
                }
                .or_else(|| {
                    self.cache
                        .chats
                        .values()
                        .max_by_key(|c| c.last_timestamp)
                        .map(|c| c.jid.clone())
                });
            }
            if self.screenshot_open_plus {
                self.chat_state.show_attach_menu = true;
            }
            if self.screenshot_stickers {
                self.chat_state.show_sticker_picker = true;
            }
            if self.screenshot_toast && !self.screenshot_requested {
                self.chat_state.history_sync_progress =
                    Some(("Older messages (49/60)".to_string(), 81));
                self.toast_banner = Some((
                    "Synced contacts, pinned chats, and stickers from phone".to_string(),
                    false,
                    Instant::now(),
                ));
            }
            if self.screenshot_profile && !self.screenshot_demo_applied {
                self.chat_state.show_contact_info = true;
                if let Some(j) = self.active_chat.clone() {
                    self.request_chat_profile(&j, true);
                }
            }
            if self.screenshot_search && !self.screenshot_demo_applied {
                self.chat_state.show_search = true;
                let q = std::env::var("CINDER_SCREENSHOT_QUERY")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "telpon".to_string());
                self.chat_state.search_query = q.clone();
                if let Some(j) = self.active_chat.as_deref() {
                    let hits = crate::ui::chat::search_matching_message_ids(&self.cache, j, &q);
                    if !hits.is_empty() {
                        self.chat_state.search_match_idx = hits.len() - 1;
                        self.chat_state.jump_to_msg_id = Some(hits[self.chat_state.search_match_idx].clone());
                    }
                }
            }
            if self.screenshot_msg_info && !self.screenshot_demo_applied {
                if let Some(j) = self.active_chat.as_deref()
                    && let Some(list) = self.cache.messages.get(j)
                    && let Some(m) = list
                        .iter()
                        .rev()
                        .find(|m| m.from_me && !m.receipts.is_empty())
                        .or_else(|| list.iter().rev().find(|m| m.from_me))
                        .or_else(|| list.last())
                {
                    self.chat_state.message_info_modal = Some(m.clone());
                }
            }
            if self.screenshot_pin_demo && !self.screenshot_demo_applied && !self.cache.chats.is_empty() {
                let mut candidates: Vec<String> = self.cache.chats.keys().cloned().collect();
                candidates.sort_by_key(|k| std::cmp::Reverse(self.cache.chats[k].last_timestamp));
                for k in candidates.into_iter().take(5) {
                    self.cache.set_pinned(&k, true);
                }
            }
            if self.screenshot_lightbox
                && !self.screenshot_demo_applied
                && let Some(cid) = self.active_chat.clone()
                && let Some(msgs) = self.cache.messages.get(&cid)
            {
                let picked_id = msgs
                    .iter()
                    .rev()
                    .find(|m| {
                        !m.deleted
                            && m.media
                                .as_ref()
                                .is_some_and(|a| a.kind == MediaKind::Image && a.local_path.is_some())
                    })
                    .or_else(|| {
                        msgs.iter().rev().find(|m| {
                            !m.deleted
                                && m.media.as_ref().is_some_and(|a| {
                                    a.kind == MediaKind::Image && a.thumbnail_path.is_some()
                                })
                        })
                    })
                    .or_else(|| {
                        msgs.iter().rev().find(|m| {
                            !m.deleted
                                && m.media
                                    .as_ref()
                                    .is_some_and(|a| a.kind == MediaKind::Image)
                        })
                    })
                    .map(|m| m.id.clone());
                if let Some(mid) = picked_id {
                    self.open_media_lightbox(cid, mid, false);
                }
            }
            if let Some(ref q) = self.screenshot_sidebar_query
                && !self.screenshot_demo_applied
            {
                self.sidebar_state.search_query = q.clone();
                self.sidebar_state.cached_valid = false;
            }
            if let Some(ref mode) = self.screenshot_call
                && !self.screenshot_demo_applied
            {
                let peer_jid = self
                    .active_chat
                    .clone()
                    .or_else(|| {
                        self.cache
                            .chats
                            .values()
                            .find(|c| !c.is_group)
                            .map(|c| c.jid.clone())
                    })
                    .unwrap_or_else(|| "6281234567890@s.whatsapp.net".to_string());
                let peer_name = self.cache.display_name(&peer_jid);
                self.call_state.active = Some(match mode.as_str() {
                    "incoming" => ActiveCallUi {
                        call_id: "demo-call-in".to_string(),
                        peer_jid,
                        peer_name,
                        is_video: false,
                        is_group: false,
                        phase: CallPhaseUi::IncomingRinging,
                        outgoing: false,
                        muted: false,
                        camera_enabled: false,
                        minimized: false,
                        has_mic: true,
                        has_speaker: true,
                        has_camera: false,
                        participants: Vec::new(),
                        started_at: Instant::now(),
                        connected_at: None,
                        mic_level: None,
                        remote_level: None,
                        local_video: None,
                        remote_videos: None,
                    },
                    "outgoing" => ActiveCallUi {
                        call_id: "demo-call-out".to_string(),
                        peer_jid,
                        peer_name,
                        is_video: false,
                        is_group: false,
                        phase: CallPhaseUi::Dialing,
                        outgoing: true,
                        muted: false,
                        camera_enabled: false,
                        minimized: false,
                        has_mic: true,
                        has_speaker: true,
                        has_camera: false,
                        participants: Vec::new(),
                        started_at: Instant::now(),
                        connected_at: None,
                        mic_level: None,
                        remote_level: None,
                        local_video: None,
                        remote_videos: None,
                    },
                    _ => ActiveCallUi {
                        call_id: "demo-call-active".to_string(),
                        peer_jid,
                        peer_name,
                        is_video: false,
                        is_group: false,
                        phase: CallPhaseUi::Connected,
                        outgoing: true,
                        muted: false,
                        camera_enabled: false,
                        minimized: false,
                        has_mic: true,
                        has_speaker: true,
                        has_camera: false,
                        participants: Vec::new(),
                        started_at: Instant::now() - Duration::from_secs(90),
                        connected_at: Some(Instant::now() - Duration::from_secs(84)),
                        mic_level: Some(Arc::new(std::sync::atomic::AtomicU32::new(
                            0.42f32.to_bits(),
                        ))),
                        remote_level: Some(Arc::new(std::sync::atomic::AtomicU32::new(
                            0.68f32.to_bits(),
                        ))),
                        local_video: None,
                        remote_videos: None,
                    },
                });
            }
            self.screenshot_demo_applied = true;
            self.screenshot_frames = self.screenshot_frames.saturating_add(1);
            if self.screenshot_done.load(Ordering::SeqCst) {
                self.should_quit = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            } else if !self.screenshot_requested
                && self.screenshot_frames >= 6
                && self.started_at.elapsed() >= Duration::from_secs(6)
            {
                self.screenshot_requested = true;
                let done = Arc::clone(&self.screenshot_done);
                let ctx_cb = ctx.clone();
                ctx.request_screenshot(move |img: Arc<egui::ColorImage>| {
                    let _ = image::save_buffer(
                        &out_path,
                        img.as_raw(),
                        img.width() as u32,
                        img.height() as u32,
                        image::ColorType::Rgba8,
                    );
                    done.store(true, Ordering::SeqCst);
                    ctx_cb.request_repaint();
                });
            } else {
                ctx.request_repaint_after(Duration::from_millis(100));
            }
        }

        self.sync_typing_views(&ctx);

        if !self.should_quit && ctx.input(|i| i.viewport().close_requested()) {
            if self.cache.prefs.close_to_tray && self.tray.is_some() {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                ctx.send_viewport_cmd(ViewportCommand::Visible(false));
                if let Ok(mut guard) = self.notify_policy.lock() {
                    guard.window_focused = false;
                }
                if self.lock_cfg.should_lock_on_hide() {
                    self.is_locked = true;
                    self.lock_state = LockScreenState {
                        focus_requested: true,
                        ..Default::default()
                    };
                }
            } else {
                self.should_quit = true;
            }
        }

        if self.show_settings && self.last_ram_poll.elapsed() >= Duration::from_secs(2) {
            self.ram_mb = current_process_ram_mb();
            self.last_ram_poll = Instant::now();
        }

        if self.cache_dirty {
            if self.cache_dirty_since.is_none() {
                self.cache_dirty_since = Some(Instant::now());
            }
        } else {
            self.cache_dirty_since = None;
        }
        let save_idle_ready = self.last_user_interaction.elapsed() >= Duration::from_millis(1200)
            || self
                .cache_dirty_since
                .is_some_and(|t| t.elapsed() >= Duration::from_secs(45));
        if self.screenshot_out.is_none()
            && self.cache_dirty
            && save_idle_ready
            && self.last_save.elapsed() >= Duration::from_secs(15)
            && !self.save_in_flight.swap(true, Ordering::SeqCst)
        {
            self.cache_dirty = false;
            self.cache_dirty_since = None;
            self.last_save = Instant::now();
            let snapshot = self.cache.clone();
            let save_path = self.cache_path.clone();
            let in_flight = Arc::clone(&self.save_in_flight);
            std::thread::spawn(move || {
                let _ = snapshot.save_atomic(&save_path);
                in_flight.store(false, Ordering::SeqCst);
            });
        }

        if self.is_locked {
            self.chat_state.stop_inline_video();
            self.status_state.stop_video();
            self.lightbox_state.close();
            let mut lock_act = LockScreenAction::None;
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(self.palette.bg_surface))
                .show(ui, |ui| {
                    lock_act = render_lock_screen(
                        ui,
                        &self.palette,
                        &self.lock_cfg,
                        &mut self.lock_state,
                        self.cache.prefs.mascot_style,
                    );
                });
            match lock_act {
                LockScreenAction::None => {}
                LockScreenAction::Unlocked => {
                    self.is_locked = false;
                    self.last_activity = Instant::now();
                    self.last_user_interaction = Instant::now();
                    self.idle_dim_active = false;
                    self.idle_dim_taps = 0;
                }
                LockScreenAction::ResetRequested => {
                    let _ = self.cmd_tx.send(UiCommand::Logout);
                    self.reset_session_state();
                    self.cache_dirty = false;
                    if self.screenshot_out.is_none() {
                        remove_lock_file(&self.lock_path);
                    }
                    self.lock_cfg = AppLockConfig::default();
                    self.lock_state = LockScreenState::default();
                    self.is_locked = false;
                    self.last_activity = Instant::now();
                    self.last_user_interaction = Instant::now();
                    self.idle_dim_active = false;
                    self.idle_dim_taps = 0;
                    self.toast_banner = Some((
                        "App Lock reset and session signed out.".to_string(),
                        false,
                        Instant::now(),
                    ));
                }
            }
            return;
        }

        if let Some((_, ts)) = &self.downloaded_toast
            && ts.elapsed() >= Duration::from_secs(10)
        {
            self.downloaded_toast = None;
        }
        if let Some((_, _, ts)) = &self.toast_banner
            && ts.elapsed() >= Duration::from_secs(6)
        {
            self.toast_banner = None;
        }

        let show_sync_pill = !self.initial_login_sync_active();
        let floating_sync = if show_sync_pill {
            self.chat_state
                .history_sync_progress
                .as_ref()
                .map(|(lbl, pct)| (lbl.clone(), *pct))
        } else {
            None
        };

        let screenshot_wants_main = self.screenshot_out.is_some()
            && !self.cache.chats.is_empty()
            && (self.screenshot_settings
                || self.screenshot_sidebar
                || self.screenshot_empty
                || std::env::var_os("CINDER_SCREENSHOT_CHAT").is_some());
        let show_main = screenshot_wants_main
            || (self.is_paired_session()
                && !matches!(
                    self.conn,
                    ConnectionState::WaitingQr { .. } | ConnectionState::WaitingPairCode { .. }
                ));

        if !show_main {
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(self.palette.bg_surface))
                .show(ui, |ui| {
                    render_login_screen(
                        ui,
                        &ctx,
                        &self.palette,
                        &mut self.login_state,
                        &self.conn,
                        &self.cmd_tx,
                        self.cache.prefs.mascot_style,
                    );
                });
            render_floating_notifications(
                &ctx,
                &self.palette,
                12.0,
                &mut self.downloaded_toast,
                &mut self.toast_banner,
                floating_sync.as_ref().map(|(s, p)| (s.as_str(), *p)),
            );
            return;
        }

        if self.initial_login_sync_active() {
            let dark_mode = self.palette.bg_surface.r() < 128;
            let icon = crate::ui::icons::brand_icon_borderless_texture(&ctx, dark_mode);
            let (phase_label, pct) = self
                .chat_state
                .history_sync_progress
                .clone()
                .unwrap_or_else(|| ("Connecting & loading chats".to_string(), 8));
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(self.palette.bg_surface))
                .show(ui, |ui| {
                    let avail = ui.available_rect_before_wrap();
                    let top_pad = ((avail.height() - 230.0) * 0.42).max(24.0);
                    ui.add_space(top_pad);
                    ui.vertical_centered(|ui| {
                        ui.add(egui::Image::new((icon.id(), Vec2::splat(72.0))));
                        ui.add_space(14.0);
                        ui.label(
                            RichText::new("Syncing your account...")
                                .strong()
                                .size(17.0)
                                .color(self.palette.text_primary),
                        );
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(format!("{phase_label} ({pct}%)"))
                                .size(13.0)
                                .color(self.palette.accent_text),
                        );
                        if !self.cache.chats.is_empty() || !self.cache.contacts.is_empty() {
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(format!(
                                    "{} chats  ·  {} contacts",
                                    self.cache.chats.len(),
                                    self.cache.contacts.len()
                                ))
                                .size(12.0)
                                .color(self.palette.text_muted),
                            );
                        }
                        ui.add_space(10.0);
                        let (bar_rect, _) =
                            ui.allocate_exact_size(Vec2::new(240.0, 6.0), Sense::hover());
                        ui.painter().rect_filled(
                            bar_rect,
                            CornerRadius::same(3),
                            self.palette.bg_elevated,
                        );
                        let fill_w = (bar_rect.width() * (pct.min(100) as f32 / 100.0)).max(10.0);
                        let fill_rect = Rect::from_min_size(
                            bar_rect.min,
                            Vec2::new(fill_w.min(bar_rect.width()), bar_rect.height()),
                        );
                        ui.painter().rect_filled(
                            fill_rect,
                            CornerRadius::same(3),
                            self.palette.accent,
                        );
                        ui.add_space(12.0);
                        ui.label(
                            RichText::new(
                                "Full sync runs once at login so contacts, pinned chats, groups, and history stay complete.",
                            )
                            .size(12.0)
                            .color(self.palette.text_muted),
                        );
                    });
                });
            return;
        }

        let layout = ResponsiveLayout::from_viewport(ctx.content_rect().size());
        let px = (1.0 / ctx.pixels_per_point()).clamp(0.5, 1.0);
        let is_compact = layout.tier == LayoutTier::Compact;

        let nav_rail_w = if is_compact { 48.0 } else { 54.0 };
        // Keep the slim vertical navigation rail anchored on the left across all window sizes.
        egui::Panel::left("wa_nav_rail")
            .resizable(false)
            .show_separator_line(false)
            .exact_size(nav_rail_w)
            .frame(
                egui::Frame::new()
                    .fill(self.palette.bg_header)
                    .inner_margin(egui::Margin::ZERO),
            )
            .show(ui, |ui| {
                let nav_act = render_nav_rail(
                    ui,
                    &ctx,
                    &self.palette,
                    &self.cache,
                    &mut self.avatars,
                    &self.conn,
                    self.sidebar_state.filter,
                    self.show_settings,
                    &self.cmd_tx,
                );
                let r = ui.max_rect();
                ui.painter().vline(
                    r.right() - px * 0.5,
                    r.y_range(),
                    Stroke::new(px, self.palette.divider),
                );
                self.handle_nav_action(nav_act);
            });

        let side_margin = if is_compact { 8 } else { 10 };
        let side_resp = egui::Panel::left("wa_sidebar")
            .resizable(false)
            .show_separator_line(false)
            .exact_size(layout.sidebar_width)
            .frame(
                egui::Frame::new()
                    .fill(self.palette.bg_sidebar)
                    .inner_margin(egui::Margin::same(side_margin)),
            )
            .show(ui, |ui| {
                let act = render_sidebar(
                    ui,
                    &ctx,
                    &self.palette,
                    &self.cache,
                    &mut self.avatars,
                    &self.conn,
                    self.active_chat.as_deref(),
                    &self.chat_state.drafts,
                    self.ram_mb,
                    &mut self.sidebar_state,
                    &self.cmd_tx,
                );
                self.handle_sidebar_action(&ctx, focused, act);
            });
        let side_r = side_resp.response.rect;
        ui.painter().vline(
            side_r.right() - px * 0.5,
            side_r.y_range(),
            Stroke::new(px, self.palette.divider),
        );

        let rev_after_sidebar = self.cache.revision;
        if self.show_settings {
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(self.palette.bg_surface))
                .show(ui, |ui| {
                    let act = render_settings_view_with_layout(
                        ui,
                        &ctx,
                        &self.palette,
                        &self.cache,
                        &self.lock_cfg,
                        &mut self.avatars,
                        &mut self.wallpaper_cache,
                        &self.conn,
                        self.ram_mb,
                        &mut self.settings_state,
                        &self.cmd_tx,
                        false,
                    );
                    self.handle_settings_action(&ctx, focused, act);
                });
        } else if self.sidebar_state.filter == SidebarFilter::Communities {
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(self.palette.bg_surface))
                .show(ui, |ui| {
                    let act = render_community_hub(
                        ui,
                        &ctx,
                        &self.palette,
                        &self.cache,
                        &mut self.avatars,
                        &mut self.communities_state,
                        &self.cmd_tx,
                        false,
                    );
                    self.handle_community_action(act);
                });
        } else if self.sidebar_state.filter == SidebarFilter::Status {
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(self.palette.bg_surface))
                .show(ui, |ui| {
                    let act = render_status_viewer(
                        ui,
                        &ctx,
                        &self.palette,
                        &self.cache,
                        &mut self.avatars,
                        &mut self.status_state,
                        &self.cmd_tx,
                    );
                    self.handle_status_action(act);
                });
        } else if let Some(chat_jid) = self.active_chat.clone() {
            self.status_state.stop_video();
            let was_info_open = self.chat_state.show_contact_info;
            self.render_active_chat_body(
                ui,
                &ctx,
                &chat_jid,
                false,
                layout.short_height,
                is_compact,
            );
            if self.chat_state.show_contact_info != was_info_open {
                ctx.request_repaint();
            }

            let drawer_t = ctx.animate_bool_with_time_and_easing(
                ctx.viewport_id().0.with("wa_profile_drawer_anim"),
                self.chat_state.show_contact_info,
                0.22,
                egui::emath::easing::cubic_out,
            );
            // Show Contact / Group Info as a floating right-edge sheet in all tiers
            // so CentralPanel never resizes or flickers the message timeline.
            if drawer_t > 0.01 {
                let screen = ctx.content_rect();
                let overlay_bottom = if is_compact {
                    (screen.bottom() - 46.0).max(screen.top() + 160.0)
                } else {
                    screen.bottom()
                };
                let overlay_bounds =
                    Rect::from_min_max(screen.min, egui::pos2(screen.right(), overlay_bottom));
                let sheet_w = layout.profile_drawer_width;
                let drawer_jid = self
                    .chat_state
                    .inspected_contact_jid
                    .as_deref()
                    .unwrap_or(&chat_jid)
                    .to_string();
                let pres_snapshot = self.presences.get(&drawer_jid).cloned();
                let scrim_resp = if !matches!(layout.tier, LayoutTier::Wide) {
                    Some(
                        egui::Area::new(ctx.viewport_id().0.with("wa_profile_scrim"))
                            .order(egui::Order::Middle)
                            .fade_in(false)
                            .fixed_pos(overlay_bounds.min)
                            .interactable(self.chat_state.show_contact_info)
                            .show(&ctx, |ui| {
                                ui.set_min_size(overlay_bounds.size());
                                ui.set_max_size(overlay_bounds.size());
                                ui.painter().rect_filled(
                                    overlay_bounds,
                                    CornerRadius::ZERO,
                                    Color32::from_rgba_unmultiplied(
                                        10,
                                        12,
                                        16,
                                        (95.0 * drawer_t) as u8,
                                    ),
                                );
                                ui.interact(
                                    overlay_bounds,
                                    ui.make_persistent_id("wa_profile_scrim_hit"),
                                    egui::Sense::click(),
                                )
                            })
                            .inner,
                    )
                } else {
                    None
                };
                let mut drawer_action = ProfileDrawerAction::None;
                let shadow = egui::epaint::Shadow {
                    offset: [-6, 0],
                    blur: 20,
                    spread: 0,
                    color: Color32::from_rgba_unmultiplied(0, 0, 0, (48.0 * drawer_t) as u8),
                };
                let slide_x = (overlay_bounds.right() - sheet_w * drawer_t).round();
                egui::Area::new(ctx.viewport_id().0.with("wa_profile_overlay"))
                    .order(egui::Order::Foreground)
                    .fade_in(false)
                    .interactable(self.chat_state.show_contact_info)
                    .fixed_pos(egui::pos2(slide_x, overlay_bounds.top()))
                    .show(&ctx, |ui| {
                        egui::Frame::new()
                            .fill(self.palette.bg_sidebar)
                            .stroke(Stroke::new(px, self.palette.divider))
                            .shadow(shadow)
                            .inner_margin(egui::Margin::same(12))
                            .show(ui, |ui| {
                                let inner_w = (sheet_w - 24.0).max(200.0);
                                let inner_h = (overlay_bounds.height() - 24.0).max(160.0);
                                ui.set_min_size(Vec2::new(inner_w, inner_h));
                                ui.set_max_size(Vec2::new(inner_w, inner_h));
                                drawer_action = render_profile_drawer_with_layout(
                                    ui,
                                    &ctx,
                                    &self.palette,
                                    &self.cache,
                                    &mut self.avatars,
                                    &drawer_jid,
                                    pres_snapshot.as_ref(),
                                    &mut self.chat_state,
                                    &self.cmd_tx,
                                    false,
                                );
                            });
                    });
                if self.chat_state.show_contact_info
                    && scrim_resp.is_some_and(|r| r.clicked())
                    && matches!(drawer_action, ProfileDrawerAction::None)
                {
                    self.chat_state.show_contact_info = false;
                }
                self.handle_profile_drawer_action(&ctx, drawer_action);
            }
        } else {
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(self.palette.bg_surface))
                .show(ui, |ui| {
                    render_empty_chat_state_with_mascot(
                        ui,
                        &self.palette,
                        self.cache.prefs.mascot_style,
                    );
                });
        }

        let notif_top_offset = self
            .chat_header_bottom
            .map(|b| (b - ctx.content_rect().top()).max(0.0) + 10.0)
            .unwrap_or(12.0);
        let (call_act, call_rect) = render_call_overlay(
            &ctx,
            &self.palette,
            &self.cache,
            &mut self.avatars,
            &self.cmd_tx,
            &mut self.call_state,
            notif_top_offset,
        );
        match call_act {
            CallUiAction::None => {}
            CallUiAction::Accept {
                call_id,
                with_video,
            } => {
                let _ = self.cmd_tx.send(UiCommand::AcceptIncomingCall {
                    call_id,
                    with_video,
                });
            }
            CallUiAction::Reject(call_id) => {
                self.call_state.local_tex = None;
                self.call_state.remote_tex.clear();
                self.call_state.active = None;
                let _ = self.cmd_tx.send(UiCommand::RejectIncomingCall { call_id });
            }
            CallUiAction::End => {
                self.call_state.local_tex = None;
                self.call_state.remote_tex.clear();
                self.call_state.active = None;
                let _ = self.cmd_tx.send(UiCommand::EndActiveCall);
            }
            CallUiAction::ToggleMute(muted) => {
                if let Some(c) = self.call_state.active.as_mut() {
                    c.muted = muted;
                }
                let _ = self.cmd_tx.send(UiCommand::SetCallMuted(muted));
            }
            CallUiAction::ToggleCamera(enabled) => {
                if let Some(c) = self.call_state.active.as_mut() {
                    c.camera_enabled = enabled;
                }
                let _ = self.cmd_tx.send(UiCommand::SetCallCameraEnabled(enabled));
            }
        }
        let toast_top_offset = call_rect
            .map(|r| (r.bottom() - ctx.content_rect().top()).max(0.0) + 8.0)
            .unwrap_or(notif_top_offset);
        render_floating_notifications(
            &ctx,
            &self.palette,
            toast_top_offset,
            &mut self.downloaded_toast,
            &mut self.toast_banner,
            floating_sync.as_ref().map(|(s, p)| (s.as_str(), *p)),
        );

        let st_compose_act =
            render_status_compose_modal(&ctx, &self.palette, &mut self.status_state);
        self.handle_status_action(st_compose_act);

        // Sidebar right-click confirmation dialog (Clear Chat / Delete Chat)
        if let Some(pending) = self.sidebar_confirm_danger.clone() {
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
                self.sidebar_confirm_danger = None;
            } else {
                let (title, body, target_jid, is_delete) = match &pending {
                    DangerAction::ClearChat(j) => (
                        "Clear Messages",
                        format!(
                            "Clear all messages in \"{}\"? This also syncs to your phone.",
                            self.cache.display_name(j)
                        ),
                        j.clone(),
                        false,
                    ),
                    DangerAction::DeleteChat(j) => (
                        "Delete Conversation",
                        format!(
                            "Delete \"{}\" from Cinder and your WhatsApp account?",
                            self.cache.display_name(j)
                        ),
                        j.clone(),
                        true,
                    ),
                    DangerAction::BlockContact(j, blk) => (
                        if *blk { "Block Contact" } else { "Unblock Contact" },
                        format!("{} \"{}\"?", if *blk { "Block" } else { "Unblock" }, self.cache.display_name(j)),
                        j.clone(),
                        false,
                    ),
                    DangerAction::LeaveGroup(j) => (
                        "Leave Group",
                        format!("Leave group \"{}\"?", self.cache.display_name(j)),
                        j.clone(),
                        false,
                    ),
                };
                let mut open = true;
                let screen = ctx.content_rect();
                let dlg_w = (screen.width() - 24.0).clamp(240.0, 320.0);
                let dlg_h = (screen.height() - 24.0).clamp(130.0, 160.0);
                let scrim_resp = egui::Area::new(ctx.viewport_id().0.with("wa_danger_confirm_scrim"))
                    .order(egui::Order::Middle)
                    .fixed_pos(screen.min)
                    .interactable(true)
                    .show(&ctx, |ui| {
                        ui.set_min_size(screen.size());
                        ui.set_max_size(screen.size());
                        ui.painter().rect_filled(
                            screen,
                            CornerRadius::ZERO,
                            Color32::from_rgba_unmultiplied(10, 12, 16, 110),
                        );
                        ui.interact(
                            screen,
                            ui.make_persistent_id("wa_danger_confirm_scrim_hit"),
                            egui::Sense::click(),
                        )
                    })
                    .inner;
                if scrim_resp.clicked() {
                    open = false;
                }
                egui::Window::new(title)
                    .order(egui::Order::Foreground)
                    .open(&mut open)
                    .collapsible(false)
                    .resizable(false)
                    .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                    .fixed_size(Vec2::new(dlg_w, dlg_h))
                    .frame(
                        egui::Frame::new()
                            .fill(self.palette.bg_surface)
                            .stroke(Stroke::new(1.0, self.palette.border_interactive))
                            .corner_radius(CornerRadius::same(14))
                            .inner_margin(egui::Margin::same(14)),
                    )
                    .show(&ctx, |ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(body)
                                    .size(12.5)
                                    .color(self.palette.text_primary),
                            )
                            .wrap(),
                        );
                        ui.add_space(14.0);
                        ui.horizontal(|ui| {
                            if pill_button(
                                ui,
                                if is_delete { "Delete" } else { "Confirm" },
                                self.palette.danger_fill,
                                Color32::WHITE,
                                Stroke::NONE,
                                8,
                                Vec2::new(86.0, 28.0),
                                true,
                            )
                            .clicked()
                            {
                                match pending.clone() {
                                    DangerAction::ClearChat(_) => {
                                        let range = self.cache.chat_sync_range(&target_jid);
                                        self.cache.clear_chat_messages(&target_jid);
                                        self.cache_dirty = true;
                                        let _ = self.cmd_tx.send(UiCommand::SyncClearChat {
                                            chat_jid: target_jid,
                                            range,
                                        });
                                    }
                                    DangerAction::DeleteChat(_) => {
                                        let range = self.cache.chat_sync_range(&target_jid);
                                        self.cache.delete_chat_locally(&target_jid);
                                        if self.active_chat.as_deref() == Some(target_jid.as_str()) {
                                            self.active_chat = None;
                                            self.chat_state.show_contact_info = false;
                                            self.chat_state.discard_composer_for_chat(&target_jid, true);
                                        } else {
                                            self.chat_state.discard_composer_for_chat(&target_jid, false);
                                        }
                                        self.cache_dirty = true;
                                        let _ = self.cmd_tx.send(UiCommand::SyncDeleteChat {
                                            chat_jid: target_jid,
                                            range,
                                        });
                                    }
                                    DangerAction::BlockContact(_, blk) => {
                                        self.cache.set_blocked(&target_jid, blk);
                                        self.cache_dirty = true;
                                        let _ = self.cmd_tx.send(UiCommand::SetContactBlocked {
                                            chat_jid: target_jid,
                                            blocked: blk,
                                        });
                                    }
                                    DangerAction::LeaveGroup(_) => {
                                        self.cache.set_archived(&target_jid, true);
                                        self.cache_dirty = true;
                                        let _ = self.cmd_tx.send(UiCommand::LeaveGroup {
                                            chat_jid: target_jid,
                                        });
                                    }
                                }
                                self.sidebar_confirm_danger = None;
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if pill_button(
                                    ui,
                                    "Cancel",
                                    self.palette.bg_elevated,
                                    self.palette.text_primary,
                                    Stroke::new(1.0, self.palette.divider),
                                    8,
                                    Vec2::new(78.0, 28.0),
                                    true,
                                )
                                .clicked()
                                {
                                    self.sidebar_confirm_danger = None;
                                }
                            });
                        });
                    });
                if !open {
                    self.sidebar_confirm_danger = None;
                }
            }
        }

        if let Some(lb_act) = render_lightbox(
            &ctx,
            &self.palette,
            &self.cache,
            &mut self.lightbox_state,
            &self.cmd_tx,
        ) {
            self.handle_chat_action(lb_act);
        }
        if render_idle_dim_overlay(
            &ctx,
            self.palette.bg_surface.r() < 128,
            self.cache.prefs.mascot_style,
            &mut self.idle_dim_active,
            &mut self.idle_dim_taps,
        ) {
            self.last_user_interaction = Instant::now();
            self.last_activity = Instant::now();
            ctx.request_repaint();
        }
        self.sync_notify_metadata_if_dirty();
        if self.cache.revision != rev_after_sidebar {
            ctx.request_repaint();
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if let Ok(mut guard) = self.egui_ctx_slot.lock() {
            *guard = None;
        }
        while self.save_in_flight.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(10));
        }
        if self.screenshot_out.is_none() {
            let _ = self.cache.save_atomic(&self.cache_path);
        }
        let _ = self.cmd_tx.send(UiCommand::Shutdown);
    }
}

fn render_idle_dim_overlay(
    ctx: &egui::Context,
    dark_mode: bool,
    mascot_style: MascotStyle,
    active: &mut bool,
    taps: &mut u32,
) -> bool {
    let raw_t = ctx.animate_bool_with_time(ctx.viewport_id().0.with("wa_idle_dim_open"), *active, 0.24);
    let idle_t = egui::emath::easing::cubic_out(raw_t);
    if idle_t > 0.005 && idle_t < 0.995 {
        ctx.request_repaint_after(Duration::from_millis(16));
    }
    if !*active && idle_t <= 0.005 {
        return false;
    }

    if *active && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        *active = false;
        *taps = 0;
        ctx.request_repaint();
        return true;
    }

    let screen = ctx.content_rect();
    let mut dismissed = false;

    egui::Area::new(ctx.viewport_id().0.with("wa_idle_dim_overlay"))
        .order(egui::Order::Foreground)
        .fade_in(false)
        .fixed_pos(screen.min)
        .interactable(*active)
        .show(ctx, |ui| {
            if ui.is_sizing_pass() {
                ctx.request_discard("idle_dim_sizing");
            }
            ui.set_min_size(screen.size());
            ui.set_max_size(screen.size());
            ui.set_clip_rect(screen);
            ui.set_opacity(idle_t);

            let scrim = if dark_mode {
                Color32::from_rgba_unmultiplied(18, 20, 25, 198)
            } else {
                Color32::from_rgba_unmultiplied(24, 26, 32, 214)
            };
            ui.painter().rect_filled(screen, CornerRadius::ZERO, scrim);

            let bg_resp =
                ui.interact(screen, ui.make_persistent_id("wa_idle_dim_bg"), Sense::click());

            let mascot_sz = (screen.width().min(screen.height()) * 0.24).clamp(112.0, 156.0)
                * (0.90 + 0.10 * idle_t);
            let center = egui::pos2(screen.center().x, screen.center().y - 14.0);
            let mascot_rect = Rect::from_center_size(center, Vec2::splat(mascot_sz));

            let mascot_clicked;
            let title_y;
            let caption;
            if mascot_style == MascotStyle::Off {
                mascot_clicked = false;
                title_y = screen.center().y - 14.0;
                caption = "Standby (click anywhere to resume)";
            } else {
                let pose = match *taps % 3 {
                    0 => CatPose::ChillLounge,
                    1 => CatPose::GuardPeek,
                    _ => CatPose::GuitarJam,
                };
                let idle_pal = WaPalette::dark();
                let mascot_resp = paint_interactive_mascot(
                    ui,
                    mascot_rect,
                    &idle_pal,
                    mascot_style,
                    pose,
                    ("wa_idle_dim_mascot", mascot_style),
                    CatAnimOpts {
                        interactive: *active,
                        hover_tip: Some(if mascot_style == MascotStyle::Skull {
                            "Click to rattle"
                        } else {
                            "Click to poke"
                        }),
                        ..Default::default()
                    },
                );
                mascot_clicked = mascot_resp.is_some_and(|r| r.clicked());
                if *active && mascot_clicked {
                    *taps = taps.saturating_add(1);
                }

                caption = if *taps == 0 {
                    if mascot_style == MascotStyle::Skull {
                        "Standby (click skull to poke)"
                    } else {
                        "Standby (click cat to poke)"
                    }
                } else {
                    match mascot_style {
                        MascotStyle::Cat => match *taps % 4 {
                            1 => "Meow! Still here.",
                            2 => "Purring in standby...",
                            3 => "Poke again anytime.",
                            _ => "Stretching paws...",
                        },
                        _ => match *taps % 4 {
                            1 => "Clack! Still awake.",
                            2 => "Rattling in standby...",
                            3 => "Click again to rattle.",
                            _ => "Bone idle.",
                        },
                    }
                };
                title_y = mascot_rect.bottom() + 14.0;
            }

            let title_pos = egui::pos2(center.x, title_y);
            ui.painter().text(
                title_pos,
                egui::Align2::CENTER_TOP,
                caption,
                FontId::proportional(14.5),
                Color32::from_rgba_unmultiplied(245, 246, 250, 238),
            );
            if mascot_style != MascotStyle::Off {
                ui.painter().text(
                    egui::pos2(center.x, title_pos.y + 24.0),
                    egui::Align2::CENTER_TOP,
                    "Click anywhere outside to return",
                    FontId::proportional(12.0),
                    Color32::from_rgba_unmultiplied(216, 218, 226, 200),
                );
            }

            let pointer_on_mascot = mascot_style != MascotStyle::Off
                && bg_resp
                    .interact_pointer_pos()
                    .is_some_and(|p| mascot_rect.contains(p));
            if *active && !mascot_clicked && bg_resp.clicked() && !pointer_on_mascot {
                *active = false;
                *taps = 0;
                dismissed = true;
            }
        });

    dismissed
}

fn toast_close_button(ui: &mut egui::Ui, pal: &WaPalette) -> egui::Response {
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::click());
    resp = resp
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text("Dismiss");
    let hov_t = ui
        .ctx()
        .animate_bool_responsive(resp.id.with("hov"), resp.hovered());
    let bg = lerp_color(Color32::TRANSPARENT, pal.bg_hover, hov_t);
    if bg.a() > 0 {
        ui.painter().rect_filled(rect, CornerRadius::same(7), bg);
    }
    paint_close_icon(ui.painter(), rect.center(), 10.5, pal.text_muted);
    resp
}

fn render_floating_notifications(
    ctx: &egui::Context,
    pal: &WaPalette,
    top_offset: f32,
    downloaded_toast: &mut Option<(PathBuf, Instant)>,
    toast_banner: &mut Option<(String, bool, Instant)>,
    sync_progress: Option<(&str, u32)>,
) -> Option<Rect> {
    render_floating_notifications_measured(
        ctx,
        pal,
        top_offset,
        downloaded_toast,
        toast_banner,
        sync_progress,
    )
    .0
}

fn toast_alpha_and_animating(age_secs: f32, ttl_secs: f32) -> (f32, bool) {
    let in_t = egui::emath::easing::cubic_out((age_secs / 0.20).clamp(0.0, 1.0));
    let rem = (ttl_secs - age_secs).max(0.0);
    let out_t = if rem < 0.28 {
        egui::emath::easing::cubic_out((rem / 0.28).clamp(0.0, 1.0))
    } else {
        1.0
    };
    let animating = age_secs < 0.22 || rem < 0.30;
    ((in_t * out_t).clamp(0.10, 1.0), animating)
}

fn render_floating_notifications_measured(
    ctx: &egui::Context,
    pal: &WaPalette,
    top_offset: f32,
    downloaded_toast: &mut Option<(PathBuf, Instant)>,
    toast_banner: &mut Option<(String, bool, Instant)>,
    sync_progress: Option<(&str, u32)>,
) -> (Option<Rect>, Vec<Rect>) {
    let smooth_pct = ctx.animate_value_with_time(
        ctx.viewport_id().0.with("wa_sync_bar_pct"),
        sync_progress.map_or(0.0, |(_, p)| p.min(100) as f32),
        0.20,
    );
    if downloaded_toast.is_none() && toast_banner.is_none() && sync_progress.is_none() {
        return (None, Vec::new());
    }

    let card_w = (ctx.content_rect().width() - 28.0).clamp(240.0, 336.0);
    let inner_w = (card_w - 28.0).max(180.0);
    let dark = pal.bg_surface.r() < 128;
    let shadow = egui::epaint::Shadow {
        offset: [0, 4],
        blur: 14,
        spread: 0,
        color: Color32::from_rgba_unmultiplied(0, 0, 0, if dark { 70 } else { 24 }),
    };

    let banner_anim = toast_banner
        .as_ref()
        .map(|(_, _, ts)| toast_alpha_and_animating(ts.elapsed().as_secs_f32(), 6.0));
    let dl_anim = downloaded_toast
        .as_ref()
        .map(|(_, ts)| toast_alpha_and_animating(ts.elapsed().as_secs_f32(), 10.0));
    let any_animating =
        banner_anim.is_some_and(|(_, a)| a) || dl_anim.is_some_and(|(_, a)| a);
    let slide_in = toast_banner
        .as_ref()
        .map(|(_, _, ts)| (ts.elapsed().as_secs_f32() / 0.20).clamp(0.0, 1.0))
        .or_else(|| {
            downloaded_toast
                .as_ref()
                .map(|(_, ts)| (ts.elapsed().as_secs_f32() / 0.20).clamp(0.0, 1.0))
        })
        .map(egui::emath::easing::cubic_out)
        .unwrap_or(1.0);
    let anchor_y = (top_offset - 8.0 * (1.0 - slide_in)).max(4.0);

    let mut card_rects = Vec::new();
    let area_resp = egui::Area::new(ctx.viewport_id().0.with("wa_floating_notifications"))
        .order(egui::Order::Foreground)
        .interactable(true)
        .anchor(egui::Align2::RIGHT_TOP, Vec2::new(-14.0, anchor_y))
        .show(ctx, |ui| {
            ui.set_min_width(card_w);
            ui.set_max_width(card_w);
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);

            if let Some((label, pct)) = sync_progress {
                let resp = egui::Frame::new()
                    .fill(pal.bg_surface)
                    .stroke(Stroke::new(1.0, pal.divider))
                    .corner_radius(CornerRadius::same(12))
                    .shadow(shadow)
                    .inner_margin(egui::Margin::symmetric(14, 10))
                    .show(ui, |ui| {
                        ui.vertical(|ui| {
                            ui.set_min_width(inner_w);
                            ui.set_max_width(inner_w);
                            ui.allocate_ui_with_layout(
                                Vec2::new(inner_w, 18.0),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 0.0);
                                    ui.spinner();
                                    let pct_text = format!("{}%", pct.min(100));
                                    let label_w = (inner_w - 64.0).max(90.0);
                                    ui.allocate_ui_with_layout(
                                        Vec2::new(label_w, 18.0),
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(format!("Syncing {label}"))
                                                        .color(pal.text_primary)
                                                        .size(12.5),
                                                )
                                                .truncate(),
                                            );
                                        },
                                    );
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.label(
                                                RichText::new(pct_text)
                                                    .strong()
                                                    .size(12.0)
                                                    .color(pal.text_muted),
                                            );
                                        },
                                    );
                                },
                            );
                            ui.add_space(7.0);
                            let (bar_rect, _) =
                                ui.allocate_exact_size(Vec2::new(inner_w, 4.5), Sense::hover());
                            ui.painter().rect_filled(
                                bar_rect,
                                CornerRadius::same(2),
                                pal.bg_elevated,
                            );
                            let fill_w = (bar_rect.width() * (smooth_pct.clamp(0.0, 100.0) / 100.0)).max(6.0);
                            let fill_rect = Rect::from_min_size(
                                bar_rect.min,
                                Vec2::new(fill_w.min(bar_rect.width()), bar_rect.height()),
                            );
                            ui.painter().rect_filled(
                                fill_rect,
                                CornerRadius::same(2),
                                pal.accent,
                            );
                        });
                    });
                card_rects.push(resp.response.rect);
            }

            if let Some((banner_msg, is_err, _)) = toast_banner.clone() {
                let border_col = if is_err { pal.danger } else { pal.divider };
                let display_msg = if is_err
                    && !banner_msg.to_ascii_lowercase().starts_with("error")
                {
                    format!("Error: {banner_msg}")
                } else {
                    banner_msg
                };
                let banner_alpha = banner_anim.map_or(1.0, |(a, _)| a);
                let resp = ui
                    .scope(|ui| {
                        ui.multiply_opacity(banner_alpha);
                        egui::Frame::new()
                            .fill(pal.bg_surface)
                            .stroke(Stroke::new(1.0, border_col))
                            .corner_radius(CornerRadius::same(12))
                            .shadow(shadow)
                            .inner_margin(egui::Margin::symmetric(14, 10))
                            .show(ui, |ui| {
                                ui.vertical(|ui| {
                                    ui.set_min_width(inner_w);
                                    ui.set_max_width(inner_w);
                                    ui.allocate_ui_with_layout(
                                        Vec2::new(inner_w, 24.0),
                                        egui::Layout::left_to_right(egui::Align::Min),
                                        |ui| {
                                            ui.spacing_mut().item_spacing = Vec2::new(8.0, 0.0);
                                            let text_w = (inner_w - 32.0).max(120.0);
                                            let col =
                                                if is_err { pal.danger } else { pal.text_primary };
                                            ui.vertical(|ui| {
                                                ui.set_min_width(text_w);
                                                ui.set_max_width(text_w);
                                                ui.add_space(2.0);
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(&display_msg)
                                                            .color(col)
                                                            .size(12.5),
                                                    )
                                                    .wrap(),
                                                );
                                            });
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Min),
                                                |ui| {
                                                    if toast_close_button(ui, pal).clicked() {
                                                        *toast_banner = None;
                                                    }
                                                },
                                            );
                                        },
                                    );
                                });
                            })
                            .response
                    })
                    .inner;
                card_rects.push(resp.rect);
            }

            if let Some((dl_path, _)) = downloaded_toast.clone() {
                let fname = dl_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("file")
                    .to_string();
                let dl_alpha = dl_anim.map_or(1.0, |(a, _)| a);
                let resp = ui
                    .scope(|ui| {
                        ui.multiply_opacity(dl_alpha);
                        egui::Frame::new()
                            .fill(pal.bg_surface)
                            .stroke(Stroke::new(1.0, pal.divider))
                            .corner_radius(CornerRadius::same(12))
                            .shadow(shadow)
                            .inner_margin(egui::Margin::symmetric(14, 10))
                            .show(ui, |ui| {
                                ui.vertical(|ui| {
                                    ui.set_min_width(inner_w);
                                    ui.set_max_width(inner_w);
                                    ui.allocate_ui_with_layout(
                                        Vec2::new(inner_w, 24.0),
                                        egui::Layout::left_to_right(egui::Align::Min),
                                        |ui| {
                                            ui.spacing_mut().item_spacing = Vec2::new(8.0, 0.0);
                                            let text_w = (inner_w - 32.0).max(120.0);
                                            ui.vertical(|ui| {
                                                ui.set_min_width(text_w);
                                                ui.set_max_width(text_w);
                                                ui.add_space(2.0);
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(format!("Saved: {fname}"))
                                                            .color(pal.text_primary)
                                                            .size(12.5),
                                                    )
                                                    .wrap(),
                                                );
                                            });
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Min),
                                                |ui| {
                                                    if toast_close_button(ui, pal).clicked() {
                                                        *downloaded_toast = None;
                                                    }
                                                },
                                            );
                                        },
                                    );
                                    ui.add_space(8.0);
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                                        if small_pill_button(
                                            ui,
                                            "Open",
                                            pal.bg_elevated,
                                            pal.text_primary,
                                            Stroke::new(1.0, pal.divider),
                                            7,
                                            Vec2::new(50.0, 24.0),
                                        )
                                        .clicked()
                                        {
                                            open_file_in_os(&dl_path);
                                        }
                                        if small_pill_button(
                                            ui,
                                            "Folder",
                                            pal.bg_elevated,
                                            pal.text_primary,
                                            Stroke::new(1.0, pal.divider),
                                            7,
                                            Vec2::new(56.0, 24.0),
                                        )
                                        .clicked()
                                        {
                                            reveal_in_folder(&dl_path);
                                        }
                                    });
                                });
                            })
                            .response
                    })
                    .inner;
                card_rects.push(resp.rect);
            }
        });

    if any_animating {
        ctx.request_repaint();
    } else if downloaded_toast.is_some() || toast_banner.is_some() {
        ctx.request_repaint_after(Duration::from_millis(120));
    }

    (Some(area_resp.response.rect), card_rects)
}

#[allow(clippy::too_many_arguments)]
fn compute_initial_login_sync_state(
    chats_count: usize,
    contacts_count: usize,
    phonebook_synced: bool,
    chat_flags_synced: bool,
    groups_synced: bool,
    seen_full_history_done: bool,
    history_pct: Option<u32>,
    elapsed_secs: u64,
    secs_since_last_chunk: Option<u64>,
    secs_since_offline_done: Option<u64>,
    backfill_pending: usize,
    backfill_total: usize,
) -> (String, u32, bool) {
    if elapsed_secs >= 90 {
        return ("Finishing initial sync".to_string(), 100, true);
    }
    if elapsed_secs >= 40 && chats_count > 0 && phonebook_synced && chat_flags_synced {
        return ("Initial sync ready".to_string(), 100, true);
    }
    if chats_count == 0 {
        if elapsed_secs >= 25 {
            return ("Connecting & loading chats".to_string(), 100, true);
        }
        let pct = history_pct.unwrap_or(8).clamp(5, 24);
        return ("Loading chats".to_string(), pct, false);
    }
    if !phonebook_synced || !chat_flags_synced {
        let mut pct = 25_u32;
        if phonebook_synced {
            pct += 12;
        }
        if chat_flags_synced {
            pct += 13;
        }
        pct += (contacts_count.min(200) * 10 / 200) as u32;
        return (
            "Syncing contacts, pins & archives".to_string(),
            pct.clamp(25, 50),
            false,
        );
    }
    if !groups_synced {
        return ("Syncing groups".to_string(), 58, false);
    }
    let history_still_streaming = !seen_full_history_done
        && (secs_since_last_chunk.is_some_and(|s| s < 12)
            || (secs_since_last_chunk.is_none()
                && secs_since_offline_done.is_none_or(|s| s < 8)));
    if history_still_streaming {
        let pct = 65 + (history_pct.unwrap_or(20).min(100) * 25 / 100);
        return ("Syncing message history".to_string(), pct.clamp(65, 90), false);
    }
    if backfill_total > 0 && backfill_pending > 0 && elapsed_secs < 25 {
        let done = backfill_total.saturating_sub(backfill_pending);
        let pct = 90 + (done * 9 / backfill_total.max(1)) as u32;
        return (
            format!("Syncing message history ({done}/{backfill_total})"),
            pct.clamp(90, 99),
            false,
        );
    }
    ("Completing initial sync".to_string(), 100, true)
}

fn prepare_notification_chat_target(
    cache: &UiCache,
    sidebar_state: &mut SidebarState,
    chat_state: &mut ChatViewState,
    show_settings: &mut bool,
    idle_dim_active: &mut bool,
    lightbox_state: &mut LightboxState,
    target_jid: &str,
) -> String {
    *idle_dim_active = false;
    *show_settings = false;
    lightbox_state.close();
    sidebar_state.show_new_chat = false;
    sidebar_state.search_query.clear();
    sidebar_state.selected_status_sender = None;
    sidebar_state.selected_community = None;
    chat_state.show_contact_info = false;
    if matches!(
        sidebar_state.filter,
        SidebarFilter::Calls
            | SidebarFilter::Status
            | SidebarFilter::Communities
            | SidebarFilter::Archived
    ) {
        sidebar_state.filter = SidebarFilter::All;
    }
    cache.canonical_chat_jid(target_jid)
}

fn resolve_save_folder(custom: Option<&Path>) -> PathBuf {
    if let Some(p) = custom
        && p.is_dir()
    {
        return p.to_path_buf();
    }
    #[cfg(windows)]
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        let dl = PathBuf::from(profile).join("Downloads");
        if dl.is_dir() {
            return dl;
        }
    }
    #[cfg(not(windows))]
    if let Some(home) = std::env::var_os("HOME") {
        let dl = PathBuf::from(home).join("Downloads");
        if dl.is_dir() {
            return dl;
        }
    }
    std::env::temp_dir()
}

fn suggested_clean_media_filename(media: &MediaAttachment) -> String {
    let raw_name = media
        .filename
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim();
    let cleaned: String = raw_name
        .chars()
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || c.is_control()
            {
                '_'
            } else {
                c
            }
        })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.');
    if cleaned.is_empty() || cleaned.chars().all(|c| c == '_') {
        let default_name = match media.kind {
            MediaKind::Image => "photo.jpg",
            MediaKind::Video => "video.mp4",
            MediaKind::Audio => "audio.ogg",
            MediaKind::Sticker => "sticker.webp",
            MediaKind::Document => "document.bin",
        };
        default_name.to_string()
    } else {
        cleaned.to_string()
    }
}

pub(crate) fn unique_save_destination(dir: &Path, filename: &str) -> PathBuf {
    let candidate = dir.join(filename);
    if !candidate.exists() {
        return candidate;
    }
    let p = Path::new(filename);
    let stem = p
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("file");
    let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
    for idx in 1..=9999 {
        let numbered = if ext.is_empty() {
            format!("{stem} ({idx})")
        } else {
            format!("{stem} ({idx}).{ext}")
        };
        let next = dir.join(numbered);
        if !next.exists() {
            return next;
        }
    }
    dir.join(filename)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn responsive_layout_covers_three_distinct_tiers_and_short_height() {
        let quarter = ResponsiveLayout::from_viewport(egui::vec2(420.0, 360.0));
        assert_eq!(quarter.tier, LayoutTier::Compact);
        assert!(quarter.short_height);
        assert!((180.0..=195.0).contains(&quarter.sidebar_width));
        assert!(420.0 - quarter.sidebar_width >= 220.0);

        let half_compact = ResponsiveLayout::from_viewport(egui::vec2(640.0, 720.0));
        assert_eq!(half_compact.tier, LayoutTier::Compact);
        assert!((220.0..=245.0).contains(&half_compact.sidebar_width));
        assert!(640.0 - half_compact.sidebar_width >= 390.0);

        let compact_tall = ResponsiveLayout::from_viewport(egui::vec2(699.0, 720.0));
        assert_eq!(compact_tall.tier, LayoutTier::Compact);
        assert!(!compact_tall.short_height);

        let medium_low = ResponsiveLayout::from_viewport(egui::vec2(700.0, 720.0));
        assert_eq!(medium_low.tier, LayoutTier::Medium);
        assert!((256.0..=310.0).contains(&medium_low.sidebar_width));
        assert!((260.0..=320.0).contains(&medium_low.profile_drawer_width));

        let launch_default = ResponsiveLayout::from_viewport(egui::vec2(1040.0, 660.0));
        assert_eq!(launch_default.tier, LayoutTier::Medium);
        assert!(!launch_default.short_height);

        let wide = ResponsiveLayout::from_viewport(egui::vec2(1080.0, 740.0));
        assert_eq!(wide.tier, LayoutTier::Wide);
        assert!(!wide.short_height);
        assert!((wide.sidebar_width - 320.0).abs() < 0.1);
        assert!((wide.profile_drawer_width - 310.0).abs() < 0.1);
    }

    #[test]
    fn floating_notifications_never_shift_main_layout_or_overflow_viewport() {
        let pal = WaPalette::light();
        for screen_sz in [egui::vec2(1000.0, 680.0), egui::vec2(380.0, 480.0)] {
            let ctx = egui::Context::default();
            let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), screen_sz);
            let mut left_without = Rect::NOTHING;
            let mut central_without = Rect::NOTHING;
            for _ in 0..2 {
                let mut out = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    },
                    |ui| {
                        let c = ui.ctx().clone();
                        left_without = egui::Panel::left("test_notif_left")
                            .exact_size(180.0)
                            .show(ui, |ui| {
                                ui.label("Messages");
                            })
                            .response
                            .rect;
                        central_without = egui::CentralPanel::default()
                            .show(ui, |ui| {
                                ui.label("Chat");
                            })
                            .response
                            .rect;
                        let mut dl = None;
                        let mut toast = None;
                        assert!(
                            render_floating_notifications(&c, &pal, 78.0, &mut dl, &mut toast, None)
                                .is_none()
                        );
                    },
                );
                out.textures_delta.clear();
            }

            let mut left_with = Rect::NOTHING;
            let mut central_with = Rect::NOTHING;
            let mut overlay_rect = Rect::NOTHING;
            let mut card_rects = Vec::new();
            for _ in 0..2 {
                let mut out = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    },
                    |ui| {
                        let c = ui.ctx().clone();
                        left_with = egui::Panel::left("test_notif_left")
                            .exact_size(180.0)
                            .show(ui, |ui| {
                                ui.label("Messages");
                            })
                            .response
                            .rect;
                        central_with = egui::CentralPanel::default()
                            .show(ui, |ui| {
                                ui.label("Chat");
                            })
                            .response
                            .rect;
                        let mut dl = Some((PathBuf::from("photo_very_long_name_for_wrap_test.jpg"), Instant::now()));
                        let mut toast = Some((
                            "Synced contacts, pinned chats, and stickers from phone".to_string(),
                            false,
                            Instant::now(),
                        ));
                        let (ovr, rects) = render_floating_notifications_measured(
                            &c,
                            &pal,
                            78.0,
                            &mut dl,
                            &mut toast,
                            Some(("Older messages (49/60)", 81)),
                        );
                        overlay_rect = ovr.expect("Overlay rect must exist");
                        card_rects = rects;
                    },
                );
                out.textures_delta.clear();
            }

            assert_eq!(left_with, left_without, "Left sidebar shifted at {screen_sz:?}");
            assert_eq!(central_with, central_without, "Central panel shifted at {screen_sz:?}");
            assert!(
                overlay_rect.left() >= screen.left() && overlay_rect.right() <= screen.right() + 0.5,
                "Floating overlay overflowed horizontally at {screen_sz:?}: {overlay_rect:?}"
            );
            assert!(
                overlay_rect.top() >= screen.top() && overlay_rect.bottom() <= screen.bottom() + 0.5,
                "Floating overlay overflowed vertically at {screen_sz:?}: {overlay_rect:?}"
            );

            // Verify all 3 stacked notification cards have identical widths and flush left/right alignment.
            assert_eq!(
                card_rects.len(),
                3,
                "Expected 3 floating notification cards at {screen_sz:?}, got {card_rects:?}"
            );
            let w0 = card_rects[0].width();
            let l0 = card_rects[0].left();
            let r0 = card_rects[0].right();
            for cr in &card_rects[1..] {
                assert!(
                    (cr.width() - w0).abs() <= 1.0,
                    "Notification card width mismatch at {screen_sz:?}: expected {w0:.1}, got {:.1}",
                    cr.width()
                );
                assert!(
                    (cr.left() - l0).abs() <= 1.0 && (cr.right() - r0).abs() <= 1.0,
                    "Notification card alignment mismatch at {screen_sz:?}: expected [{l0:.1}, {r0:.1}], got [{:.1}, {:.1}]",
                    cr.left(),
                    cr.right()
                );
            }
        }
    }

    #[test]
    fn initial_login_sync_waits_for_contacts_flags_groups_and_history_before_completing() {
        let (lbl1, pct1, done1) = compute_initial_login_sync_state(
            0, 0, false, false, false, false, Some(10), 3, None, None, 0, 0,
        );
        assert!(!done1 && lbl1.contains("chats") && (5..=24).contains(&pct1));

        let (lbl2, pct2, done2) = compute_initial_login_sync_state(
            120, 41, false, false, false, false, Some(40), 6, Some(1), None, 0, 0,
        );
        assert!(!done2 && lbl2.contains("contacts") && (25..=50).contains(&pct2));

        let (lbl3, pct3, done3) = compute_initial_login_sync_state(
            120, 250, true, true, false, false, Some(60), 8, Some(1), None, 0, 0,
        );
        assert!(!done3 && lbl3.contains("groups") && pct3 == 58);

        let (lbl4, pct4, done4) = compute_initial_login_sync_state(
            120, 250, true, true, true, false, Some(50), 10, Some(2), None, 0, 0,
        );
        assert!(!done4 && lbl4.contains("history") && (65..=90).contains(&pct4));

        let (_, pct5, done5) = compute_initial_login_sync_state(
            120, 250, true, true, true, true, Some(100), 15, Some(1), Some(0), 0, 0,
        );
        assert!(done5 && pct5 == 100);

        let (_, pct_safe, done_safe) = compute_initial_login_sync_state(
            120, 250, true, true, false, false, Some(50), 42, Some(1), None, 0, 0,
        );
        assert!(done_safe && pct_safe == 100);
    }

    #[test]
    fn idle_dim_overlay_mascot_click_keeps_active_and_outside_click_dismisses() {
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), Vec2::new(800.0, 600.0));
        let mut active = true;
        let mut taps = 0_u32;

        // Prime one layout frame so widget rects and IDs exist.
        let mut prime = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                let _ = render_idle_dim_overlay(&c, false, MascotStyle::Skull, &mut active, &mut taps);
            },
        );
        prime.textures_delta.clear();
        assert!(active && taps == 0);

        // Click on the center mascot: should increment taps and keep idle screen active.
        let center = egui::pos2(screen.center().x, screen.center().y - 14.0);
        let mut dismissed_on_mascot = false;
        for pressed in [true, false] {
            let mut f = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events: vec![
                        egui::Event::PointerMoved(center),
                        egui::Event::PointerButton {
                            pos: center,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    dismissed_on_mascot |=
                        render_idle_dim_overlay(&c, false, MascotStyle::Skull, &mut active, &mut taps);
                },
            );
            f.textures_delta.clear();
        }
        assert!(active, "Clicking mascot must keep idle overlay active");
        assert_eq!(taps, 1, "Clicking mascot should increment tap reaction counter");
        assert!(!dismissed_on_mascot);

        // Click outside mascot: should dismiss and reset taps.
        let outside = egui::pos2(40.0, 40.0);
        let mut dismissed_outside = false;
        for pressed in [true, false] {
            let mut f = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events: vec![
                        egui::Event::PointerMoved(outside),
                        egui::Event::PointerButton {
                            pos: outside,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    dismissed_outside |=
                        render_idle_dim_overlay(&c, false, MascotStyle::Skull, &mut active, &mut taps);
                },
            );
            f.textures_delta.clear();
        }
        assert!(!active, "Clicking outside mascot must dismiss idle overlay");
        assert_eq!(taps, 0);
        assert!(dismissed_outside);
    }

    #[test]
    fn notification_chat_activation_clears_overlays_and_resolves_canonical_jid() {
        let mut cache = UiCache::default();
        let pn = "628123456789@s.whatsapp.net";
        let lid = "7788996655@lid";
        cache.upsert_lid_mapping(lid, pn);
        cache.upsert_chat(crate::model::ChatSummary {
            jid: pn.to_string(),
            name: "Nadia".to_string(),
            unread_count: 2,
            last_timestamp: 1000,
            ..Default::default()
        });

        let mut sidebar_state = SidebarState {
            filter: SidebarFilter::Status,
            show_new_chat: true,
            search_query: "cari".to_string(),
            selected_status_sender: Some(pn.to_string()),
            selected_community: Some("120363000@g.us".to_string()),
            ..Default::default()
        };
        let mut chat_state = ChatViewState {
            show_contact_info: true,
            ..Default::default()
        };
        let mut show_settings = true;
        let mut idle_dim_active = true;
        let mut lightbox_state = LightboxState::default();

        let canonical = prepare_notification_chat_target(
            &cache,
            &mut sidebar_state,
            &mut chat_state,
            &mut show_settings,
            &mut idle_dim_active,
            &mut lightbox_state,
            lid,
        );

        assert_eq!(canonical, pn);
        assert!(!idle_dim_active);
        assert!(!show_settings);
        assert!(!sidebar_state.show_new_chat);
        assert!(sidebar_state.search_query.is_empty());
        assert!(sidebar_state.selected_status_sender.is_none());
        assert!(sidebar_state.selected_community.is_none());
        assert!(!chat_state.show_contact_info);
        assert_eq!(sidebar_state.filter, SidebarFilter::All);
    }

    #[test]
    fn suggested_clean_media_filename_sanitizes_and_falls_back_by_kind() {
        let mut att = MediaAttachment {
            kind: MediaKind::Image,
            filename: "foo/bar/baz:qux*.jpg".to_string(),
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
            file_length: 123,
            view_once: false,
            view_once_opened: false,
            view_once_phone_only: false,
            duration_secs: None,
            video_note: false,
            gif_playback: false,
            page_count: None,
            downloading: false,
        };
        assert_eq!(suggested_clean_media_filename(&att), "baz_qux_.jpg");

        att.filename = r"folder\sub\photo?.png".to_string();
        assert_eq!(suggested_clean_media_filename(&att), "photo_.png");

        att.filename = "...".to_string();
        assert_eq!(suggested_clean_media_filename(&att), "photo.jpg");

        att.kind = MediaKind::Video;
        att.filename = String::new();
        assert_eq!(suggested_clean_media_filename(&att), "video.mp4");

        att.kind = MediaKind::Document;
        att.filename = "   ".to_string();
        assert_eq!(suggested_clean_media_filename(&att), "document.bin");
    }

    #[test]
    fn unique_save_destination_deduplicates_collisions() {
        let temp_root = std::env::temp_dir().join(format!(
            "cinder_save_dedup_{}_{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(&temp_root).unwrap();

        let p0 = unique_save_destination(&temp_root, "photo.jpg");
        assert_eq!(p0, temp_root.join("photo.jpg"));
        std::fs::write(&p0, b"0").unwrap();

        let p1 = unique_save_destination(&temp_root, "photo.jpg");
        assert_eq!(p1, temp_root.join("photo (1).jpg"));
        std::fs::write(&p1, b"1").unwrap();

        let p2 = unique_save_destination(&temp_root, "photo.jpg");
        assert_eq!(p2, temp_root.join("photo (2).jpg"));

        let _ = std::fs::remove_dir_all(&temp_root);
    }
}

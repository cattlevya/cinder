use crate::audio::CallAudioBridge;
use crate::cache::decode_base64_bytes;
use crate::video_call::CallVideoBridge;
use crate::model::{
    AvatarFetchOutcome, BackendEvent, CallLogEntry, ChatMessage, ChatProfileUpdate, ChatSummary,
    CommunitySubgroupKind, CommunitySubgroupSummary, CommunitySummary, ConnectionState, GroupMember,
    MediaAttachment, MediaKind, MessageReceipt, MessageStatus, NotifyPolicy, NotifyTheme,
    PollData, ReplyContext, SavedSticker, SharedContact, StatusContentKind, StatusUpdateItem,
    SyncMessageKey, SyncedContact, TypingActivity, UiCommand, atomic_write_bytes,
    build_whatsapp_vcard, decode_oriented_resized_image, is_direct_path_expired,
    is_renderable_message, jid_display_fallback, media_preview_path, parse_vcard_contact,
    safe_jid_filename, write_jpeg_preview_atomic,
};
use crate::notify::notify_message;
use image::GenericImageView;
use image::imageops::FilterType;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak, mpsc::Sender as StdSender};
use tokio::sync::Semaphore;
use tokio::sync::mpsc::UnboundedReceiver;
use tracing::{error, info, warn};
use whatsapp_rust::download::{DownloadLimits, DownloadParams, MediaType};
use whatsapp_rust::features::{
    CommunityError, GroupHierarchy, ParticipantType, SubgroupKind,
};
use whatsapp_rust::http::{HttpClient, HttpRequest, UreqHttpClient};
use whatsapp_rust::pair_code::PairCodeOptions;
use whatsapp_rust::prelude::*;
use whatsapp_rust::protobuf::MessageField;
use whatsapp_rust::upload::UploadOptions;
use whatsapp_rust::wacore::iq::dirty::DirtyType;
use whatsapp_rust::wacore::poll::{PollVoteCiphertext, compute_option_hash};
use whatsapp_rust::wacore::stanza::groups::GroupNotificationAction;
use whatsapp_rust::wacore::store::DevicePropsOverride;
use whatsapp_rust::wacore::store::device::default_history_sync_config;
use whatsapp_rust::wacore::store::traits::ProtocolStore;
use whatsapp_rust::wacore::types::call::{CallAction, ElsewhereOutcome, IncomingCall, MissedReason};
use whatsapp_rust::wacore::types::events::{UnavailableType, UndecryptableMessage};
use whatsapp_rust::wacore::types::message::{EncMediaType, MessageSource};
use whatsapp_rust::wacore::types::presence::{ChatActivity, PresenceStatus, ReceiptType};
use whatsapp_rust::wacore_binary::JidExt;
use whatsapp_rust::voip::{CallEvent, CallHandle};
use whatsapp_rust::waproto::whatsapp as wa;
use whatsapp_rust::{
    AppStateResyncMode, ClientProfile, EventDelivery, GroupDescription, GroupSubject,
    MediaRetryResult, MediaReuploadRequest, MessageId, MessageRef, PresencePolicy,
    PreviousDescription, ProfilePictureLookup, ProfilePictureRequest, ProfilePictureTarget,
    ProfilePictureType, RevokeType, StatusSendOptions, SyncActionMessageRange, TextStatusExpiry,
    WAPatchName, WebSubPlatform, message_range,
};

struct ActiveBackendCall {
    call_id: String,
    peer_jid: String,
    handle: CallHandle,
    audio: CallAudioBridge,
    video: Option<CallVideoBridge>,
    connected_at: Option<std::time::Instant>,
}

#[derive(Default)]
struct CallRuntimeState {
    pending_offers: HashMap<String, (IncomingCall, std::time::Instant)>,
    active_call: Option<ActiveBackendCall>,
    call_starting: bool,
    poll_secrets: HashMap<String, (Vec<String>, Vec<u8>, String)>,
}

impl CallRuntimeState {
    fn insert_poll_secret(&mut self, id: String, entry: (Vec<String>, Vec<u8>, String)) {
        if self.poll_secrets.len() >= 1024 && !self.poll_secrets.contains_key(&id) {
            let evict: Vec<String> = self.poll_secrets.keys().take(128).cloned().collect();
            for k in evict {
                self.poll_secrets.remove(&k);
            }
        }
        self.poll_secrets.insert(id, entry);
    }

    fn insert_pending_offer(&mut self, call_id: String, inc: IncomingCall) {
        self.pending_offers
            .retain(|_, (_, ts)| ts.elapsed().as_secs() < 90);
        self.pending_offers
            .insert(call_id, (inc, std::time::Instant::now()));
    }
}

async fn drop_call_bridges(audio: CallAudioBridge, video: Option<CallVideoBridge>) {
    let _ = tokio::task::spawn_blocking(move || {
        drop(video);
        drop(audio);
    })
    .await;
}

fn should_notify_for_policy(policy: &NotifyPolicy, chat_jid: &str) -> bool {
    let in_quiet = policy.quiet_hours
        && crate::prefs::parse_hhmm(&policy.quiet_start)
            .zip(crate::prefs::parse_hhmm(&policy.quiet_end))
            .is_some_and(|(s, e)| {
                use chrono::Timelike;
                let now = chrono::Local::now();
                crate::prefs::in_quiet_window(s, e, now.hour() * 60 + now.minute())
            });
    let bare = crate::cache::strip_device_suffix(chat_jid);
    let suppressed_archived =
        policy.archived_jids.contains(chat_jid) || policy.archived_jids.contains(&bare);
    let suppressed_chat = policy.respect_muted_chats
        && (policy.muted_jids.contains(chat_jid) || policy.muted_jids.contains(&bare));
    let suppressed_focus = !policy.notify_when_focused && policy.window_focused;
    !policy.muted && !in_quiet && !suppressed_archived && !suppressed_chat && !suppressed_focus
}

fn lookup_policy_chat_name<'a>(
    chat_names: &'a std::collections::HashMap<String, String>,
    jid: &str,
) -> Option<&'a str> {
    if let Some(name) = chat_names
        .get(jid)
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        return Some(name);
    }
    let bare = crate::cache::strip_device_suffix(jid);
    chat_names
        .get(&bare)
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
}

fn format_message_notification(
    policy: &NotifyPolicy,
    msg: &ChatMessage,
) -> Option<(String, String, NotifyTheme)> {
    if msg.from_me || !should_notify_for_policy(policy, &msg.chat_jid) {
        return None;
    }
    if policy.hide_notif_content {
        return Some(("Cinder".to_string(), "New message".to_string(), policy.theme));
    }
    let raw_preview = if msg.text.trim().is_empty() {
        msg.media
            .as_ref()
            .map(|m| {
                if m.view_once {
                    m.view_once_snippet_label().to_string()
                } else {
                    format!("[{}]", m.kind.label())
                }
            })
            .unwrap_or_else(|| "New message".to_string())
    } else {
        msg.text.clone()
    };
    let resolved_preview =
        crate::model::resolve_notify_mentions(&raw_preview, &policy.mention_names);
    let cached_sender = lookup_policy_chat_name(&policy.chat_names, &msg.sender_jid);
    let raw_push = msg.sender_name.trim();
    let sender = if let Some(s) = cached_sender
        && !s.starts_with('+')
    {
        s.to_string()
    } else if !raw_push.is_empty() && !raw_push.chars().all(|c| c.is_ascii_digit()) {
        raw_push.to_string()
    } else if let Some(s) = cached_sender {
        s.to_string()
    } else {
        jid_display_fallback(&msg.sender_jid)
    };
    if msg.chat_jid.ends_with("@g.us") {
        let group_title = lookup_policy_chat_name(&policy.chat_names, &msg.chat_jid)
            .unwrap_or("Group Chat")
            .to_string();
        Some((group_title, format!("{sender}: {resolved_preview}"), policy.theme))
    } else {
        let title = lookup_policy_chat_name(&policy.chat_names, &msg.chat_jid)
            .filter(|s| !s.starts_with('+') || raw_push.is_empty())
            .unwrap_or(sender.as_str())
            .to_string();
        Some((title, resolved_preview, policy.theme))
    }
}

async fn cleanup_call_runtime(state: &Arc<tokio::sync::Mutex<CallRuntimeState>>) {
    let taken = {
        let mut guard = state.lock().await;
        guard.pending_offers.clear();
        guard.call_starting = false;
        guard.active_call.take()
    };
    if let Some(call) = taken {
        drop_call_bridges(call.audio, call.video).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), call.handle.terminate())
            .await;
    }
}

async fn emit_authoritative_lid_mappings(
    store: &SqliteStore,
    evt_tx: &StdSender<BackendEvent>,
    egui_ctx: &Arc<Mutex<Option<egui::Context>>>,
) {
    if let Ok(entries) = store.get_all_lid_mappings().await
        && !entries.is_empty()
    {
        let pairs: Vec<(String, String)> = entries
            .into_iter()
            .filter(|e| !e.lid.is_empty() && !e.phone_number.is_empty())
            .map(|e| {
                (
                    format!("{}@lid", e.lid),
                    format!("{}@s.whatsapp.net", e.phone_number),
                )
            })
            .collect();
        if !pairs.is_empty() {
            emit(evt_tx, egui_ctx, BackendEvent::AuthoritativeLidMappings(pairs));
        }
    }
}

pub struct BackendPaths {
    pub db_path: PathBuf,
    pub media_dir: PathBuf,
    pub avatars_dir: PathBuf,
    pub stickers_dir: PathBuf,
}

pub fn spawn_backend(
    paths: BackendPaths,
    cmd_rx: UnboundedReceiver<UiCommand>,
    evt_tx: StdSender<BackendEvent>,
    notify_policy: Arc<Mutex<NotifyPolicy>>,
    egui_ctx: Arc<Mutex<Option<egui::Context>>>,
) -> Option<std::thread::JoinHandle<()>> {
    let spawn_err_tx = evt_tx.clone();
    let spawn_err_ctx = egui_ctx.clone();
    match std::thread::Builder::new()
        .name("wa-backend".into())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    error!("Failed to initialize Tokio runtime: {e}");
                    emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::ConnectionChanged(ConnectionState::Error(format!(
                            "Failed to start background runtime: {e}"
                        ))),
                    );
                    return;
                }
            };

            rt.block_on(backend_supervisor(
                paths,
                cmd_rx,
                evt_tx,
                notify_policy,
                egui_ctx,
            ));
            rt.shutdown_timeout(std::time::Duration::from_secs(2));
        }) {
        Ok(handle) => Some(handle),
        Err(e) => {
            error!("Failed to spawn backend thread: {e}");
            emit(
                &spawn_err_tx,
                &spawn_err_ctx,
                BackendEvent::ConnectionChanged(ConnectionState::Error(format!(
                    "Failed to spawn backend thread: {e}"
                ))),
            );
            None
        }
    }
}

fn emit(
    evt_tx: &StdSender<BackendEvent>,
    egui_ctx: &Arc<Mutex<Option<egui::Context>>>,
    event: BackendEvent,
) {
    let _ = evt_tx.send(event);
    if let Ok(guard) = egui_ctx.lock()
        && let Some(ctx) = guard.as_ref()
    {
        ctx.request_repaint();
    }
}

async fn backend_supervisor(
    paths: BackendPaths,
    mut cmd_rx: UnboundedReceiver<UiCommand>,
    evt_tx: StdSender<BackendEvent>,
    notify_policy: Arc<Mutex<NotifyPolicy>>,
    egui_ctx: Arc<Mutex<Option<egui::Context>>>,
) {
    let avatar_http = Arc::new(UreqHttpClient::new());
    let avatar_sem = Arc::new(Semaphore::new(3));
    let mut reconnect_attempt: u32 = 0;

    enum LoopExit {
        Shutdown,
        Restart,
        ResetAndRestart,
    }

    loop {
        emit(
            &evt_tx,
            &egui_ctx,
            BackendEvent::ConnectionChanged(ConnectionState::Connecting),
        );
        let fatal_disconnect = Arc::new(AtomicBool::new(false));
        let logged_out_flag = Arc::new(AtomicBool::new(false));
        let fatal_reason: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let connected_once = Arc::new(AtomicBool::new(false));
        let call_runtime = Arc::new(tokio::sync::Mutex::new(CallRuntimeState::default()));

        let exit_reason = {
            let db_str = paths.db_path.to_string_lossy().to_string();
            let store = match SqliteStore::open(&db_str).await {
                Ok(s) => Arc::new(s),
                Err(e) => {
                    error!("Failed to open SQLite store: {e}");
                    emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::ConnectionChanged(ConnectionState::Error(format!(
                            "SQLite store error: {e}"
                        ))),
                    );
                    let act = loop {
                        match cmd_rx.recv().await {
                            Some(UiCommand::Reconnect) => break LoopExit::Restart,
                            Some(UiCommand::Logout) => break LoopExit::ResetAndRestart,
                            Some(UiCommand::Shutdown) | None => break LoopExit::Shutdown,
                            _ => {}
                        }
                    };
                    match act {
                        LoopExit::Shutdown => return,
                        LoopExit::ResetAndRestart => {
                            if let Err(del_err) = remove_db_files_retry(&paths.db_path).await {
                                error!("Failed to delete database during reset: {del_err}");
                            }
                            emit(&evt_tx, &egui_ctx, BackendEvent::SessionReset);
                            reconnect_attempt = 0;
                            continue;
                        }
                        LoopExit::Restart => continue,
                    }
                }
            };

            emit_authoritative_lid_mappings(&store, &evt_tx, &egui_ctx).await;
            let store_weak_conn = Arc::downgrade(&store);
            let store_weak_cmd = Arc::downgrade(&store);

            let tx_qr = evt_tx.clone();
            let ctx_qr = egui_ctx.clone();
            let tx_pc = evt_tx.clone();
            let ctx_pc = egui_ctx.clone();
            let tx_pce = evt_tx.clone();
            let ctx_pce = egui_ctx.clone();
            let tx_conn = evt_tx.clone();
            let ctx_conn = egui_ctx.clone();
            let avatars_conn = paths.avatars_dir.clone();
            let conn_flag = connected_once.clone();
            let tx_out = evt_tx.clone();
            let ctx_out = egui_ctx.clone();
            let fatal_out = fatal_disconnect.clone();
            let logged_out_cb = logged_out_flag.clone();
            let reason_out = fatal_reason.clone();
            let tx_ev = evt_tx.clone();
            let ctx_ev = egui_ctx.clone();
            let policy_ev = notify_policy.clone();
            let avatars_ev = paths.avatars_dir.clone();
            let media_ev = paths.media_dir.clone();
            let fatal_ev = fatal_disconnect.clone();
            let reason_ev = fatal_reason.clone();
            let call_ev = call_runtime.clone();

            let bot = match Bot::builder()
                .with_backend_arc(store)
                .with_presence_policy(PresencePolicy::Manual)
                .with_device_props(build_desktop_device_props())
                .with_event_delivery(EventDelivery::Ordered { capacity: 32_768 })
                .on_qr_code(move |code, timeout| {
                    let tx = tx_qr.clone();
                    let ctx = ctx_qr.clone();
                    async move {
                        emit(
                            &tx,
                            &ctx,
                            BackendEvent::ConnectionChanged(ConnectionState::WaitingQr {
                                code,
                                timeout_secs: timeout.as_secs(),
                            }),
                        );
                    }
                })
                .on_pair_code(move |code, timeout| {
                    let tx = tx_pc.clone();
                    let ctx = ctx_pc.clone();
                    async move {
                        emit(
                            &tx,
                            &ctx,
                            BackendEvent::ConnectionChanged(ConnectionState::WaitingPairCode {
                                code,
                                timeout_secs: timeout.as_secs(),
                            }),
                        );
                    }
                })
                .on_pair_code_error(move |err, _client| {
                    let tx = tx_pce.clone();
                    let ctx = ctx_pce.clone();
                    async move {
                        emit(
                            &tx,
                            &ctx,
                            BackendEvent::ToastError(format!("Pair code error: {}", err.error)),
                        );
                    }
                })
                .on_connected(move |client| {
                    let tx = tx_conn.clone();
                    let ctx = ctx_conn.clone();
                    let av_dir = avatars_conn.clone();
                    let c_flag = conn_flag.clone();
                    let sw = store_weak_conn.clone();
                    async move {
                        c_flag.store(true, Ordering::SeqCst);
                        if let Some(s) = sw.upgrade() {
                            emit_authoritative_lid_mappings(&s, &tx, &ctx).await;
                        }
                        let pn_opt = client.pn().map(|j| j.to_non_ad_string());
                        let lid_opt = client.lid().map(|j| j.to_non_ad_string());
                        let own_jid = pn_opt
                            .clone()
                            .or_else(|| lid_opt.clone())
                            .unwrap_or_else(|| "Connected".to_string());
                        let push_name = client.push_name();
                        info!("WhatsApp connected as {own_jid} ({push_name})");
                        if let (Some(lid), Some(pn)) = (lid_opt, pn_opt) {
                            let av_dir_bg = av_dir.clone();
                            let pn_bg = pn.clone();
                            let lid_bg = lid.clone();
                            tokio::task::spawn_blocking(move || {
                                purge_duplicate_own_lid_avatars(&av_dir_bg, &pn_bg, &lid_bg);
                            });
                            emit(&tx, &ctx, BackendEvent::OwnLidResolved { lid, pn });
                        }
                        emit(
                            &tx,
                            &ctx,
                            BackendEvent::ConnectionChanged(ConnectionState::Connected {
                                own_jid,
                                push_name,
                            }),
                        );
                    }
                })
                .on_logged_out(move |info| {
                    let tx = tx_out.clone();
                    let ctx = ctx_out.clone();
                    let f_out = fatal_out.clone();
                    let lo_cb = logged_out_cb.clone();
                    let r_out = reason_out.clone();
                    async move {
                        f_out.store(true, Ordering::SeqCst);
                        lo_cb.store(true, Ordering::SeqCst);
                        if let Ok(mut guard) = r_out.lock() {
                            *guard = Some("Logged out from phone (resetting session...)".to_string());
                        }
                        warn!("WhatsApp logged out: {info:?}");
                        emit(
                            &tx,
                            &ctx,
                            BackendEvent::ConnectionChanged(ConnectionState::Disconnected(
                                "Logged out from phone".to_string(),
                            )),
                        );
                    }
                })
                .on_event_for(
                    &[
                        EventKind::Messages,
                        EventKind::HistorySync,
                        EventKind::Receipt,
                        EventKind::ChatPresence,
                        EventKind::PictureUpdate,
                        EventKind::ContactUpdate,
                        EventKind::PinUpdate,
                        EventKind::MuteUpdate,
                        EventKind::ArchiveUpdate,
                        EventKind::UnarchiveChatsSettingUpdate,
                        EventKind::StarUpdate,
                        EventKind::MarkChatAsReadUpdate,
                        EventKind::DeleteChatUpdate,
                        EventKind::ClearChatUpdate,
                        EventKind::Presence,
                        EventKind::UserAboutUpdate,
                        EventKind::FavoriteStickerUpdate,
                        EventKind::RemoveRecentStickerUpdate,
                        EventKind::DeleteMessageForMeUpdate,
                        EventKind::GroupUpdate,
                        EventKind::UndecryptableMessage,
                        EventKind::OfflineSyncCompleted,
                        EventKind::OfflineSyncInterrupted,
                        EventKind::DirtyState,
                        EventKind::ContactRemoved,
                        EventKind::ContactSyncRequested,
                        EventKind::AppStateSyncFailed,
                        EventKind::TemporaryBan,
                        EventKind::StreamReplaced,
                        EventKind::Disconnected,
                        EventKind::ConnectFailure,
                        EventKind::ClientOutdated,
                        EventKind::SelfPushNameUpdated,
                        EventKind::IncomingCall,
                        EventKind::MissedCall,
                        EventKind::CallEndedElsewhere,
                        EventKind::CallLogSync,
                    ],
                    move |event, client| {
                        let tx = tx_ev.clone();
                        let ctx = ctx_ev.clone();
                        let policy = policy_ev.clone();
                        let avatars_dir = avatars_ev.clone();
                        let media_dir = media_ev.clone();
                        let f_ev = fatal_ev.clone();
                        let r_ev = reason_ev.clone();
                        let cr_ev = call_ev.clone();
                        async move {
                            handle_wa_event(
                                event,
                                client,
                                tx,
                                ctx,
                                policy,
                                avatars_dir,
                                media_dir,
                                f_ev,
                                r_ev,
                                cr_ev,
                            )
                            .await;
                        }
                    },
                )
                .build()
                .await
            {
                Ok(b) => b,
                Err(e) => {
                    error!("Failed to build WhatsApp bot: {e}");
                    emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::ConnectionChanged(ConnectionState::Error(format!(
                            "Client init failed: {e}"
                        ))),
                    );
                    let act = loop {
                        match cmd_rx.recv().await {
                            Some(UiCommand::Reconnect) => break LoopExit::Restart,
                            Some(UiCommand::Logout) => break LoopExit::ResetAndRestart,
                            Some(UiCommand::Shutdown) | None => break LoopExit::Shutdown,
                            _ => {}
                        }
                    };
                    match act {
                        LoopExit::Shutdown => return,
                        LoopExit::ResetAndRestart => {
                            if let Err(del_err) = remove_db_files_retry(&paths.db_path).await {
                                error!("Failed to delete database during init reset: {del_err}");
                            }
                            emit(&evt_tx, &egui_ctx, BackendEvent::SessionReset);
                            reconnect_attempt = 0;
                            continue;
                        }
                        LoopExit::Restart => continue,
                    }
                }
            };

            let client = bot.client();
            client
                .set_client_profile(ClientProfile::web_with_sub_platform(
                    WebSubPlatform::WIN_HYBRID,
                ))
                .await;
            let mut handle = bot.spawn();

            loop {
                tokio::select! {
                    _ = &mut handle => {
                        if connected_once.swap(false, Ordering::SeqCst) {
                            reconnect_attempt = 0;
                        }
                        if logged_out_flag.load(Ordering::SeqCst) {
                            // A logged-out device stored in whatsapp.db cannot reconnect; auto-reset cleanly to fresh QR.
                            break LoopExit::ResetAndRestart;
                        }
                        if fatal_disconnect.load(Ordering::SeqCst) {
                            let reason = fatal_reason
                                .lock()
                                .ok()
                                .and_then(|g| g.clone())
                                .unwrap_or_else(|| "Connection ended (click Reconnect)".to_string());
                            emit(
                                &evt_tx,
                                &egui_ctx,
                                BackendEvent::ConnectionChanged(ConnectionState::Disconnected(reason)),
                            );
                            break loop {
                                match cmd_rx.recv().await {
                                    Some(UiCommand::Reconnect) => break LoopExit::Restart,
                                    Some(UiCommand::Logout) => break LoopExit::ResetAndRestart,
                                    Some(UiCommand::Shutdown) | None => break LoopExit::Shutdown,
                                    _ => {}
                                }
                            };
                        }
                        let delay_secs = (3_u64 * (1_u64 << reconnect_attempt.min(3))).min(30);
                        reconnect_attempt = reconnect_attempt.saturating_add(1);
                        emit(
                            &evt_tx,
                            &egui_ctx,
                            BackendEvent::ConnectionChanged(ConnectionState::Disconnected(
                                format!("Disconnected (reconnecting in {delay_secs}s...)"),
                            )),
                        );
                        let timer = tokio::time::sleep(std::time::Duration::from_secs(delay_secs));
                        tokio::pin!(timer);
                        let action = loop {
                            tokio::select! {
                                _ = &mut timer => break Some(LoopExit::Restart),
                                cmd = cmd_rx.recv() => {
                                    match cmd {
                                        Some(UiCommand::Reconnect) => {
                                            reconnect_attempt = 0;
                                            break Some(LoopExit::Restart);
                                        }
                                        Some(UiCommand::Logout) => {
                                            reconnect_attempt = 0;
                                            break Some(LoopExit::ResetAndRestart);
                                        }
                                        Some(UiCommand::Shutdown) | None => break Some(LoopExit::Shutdown),
                                        _ => {}
                                    }
                                }
                            }
                        };
                        if let Some(exit) = action {
                            break exit;
                        }
                    }
                    cmd = cmd_rx.recv() => {
                        match cmd {
                            Some(UiCommand::Shutdown) | None => {
                                let _ = tokio::time::timeout(
                                    std::time::Duration::from_secs(2),
                                    handle.shutdown(),
                                )
                                .await;
                                break LoopExit::Shutdown;
                            }
                            Some(UiCommand::Reconnect) => {
                                let _ = tokio::time::timeout(
                                    std::time::Duration::from_secs(2),
                                    handle.shutdown(),
                                )
                                .await;
                                break LoopExit::Restart;
                            }
                            Some(UiCommand::Logout) => {
                                let _ = tokio::time::timeout(
                                    std::time::Duration::from_secs(2),
                                    client.logout(),
                                )
                                .await;
                                let _ = tokio::time::timeout(
                                    std::time::Duration::from_secs(2),
                                    handle.shutdown(),
                                )
                                .await;
                                break LoopExit::ResetAndRestart;
                            }
                            Some(other) => {
                                let c = client.clone();
                                let tx = evt_tx.clone();
                                let ctx = egui_ctx.clone();
                                let media_dir = paths.media_dir.clone();
                                let avatars_dir = paths.avatars_dir.clone();
                                let stickers_dir = paths.stickers_dir.clone();
                                let http = avatar_http.clone();
                                let sem = avatar_sem.clone();
                                let sw = store_weak_cmd.clone();
                                let cr_cmd = call_runtime.clone();
                                tokio::spawn(async move {
                                    execute_ui_command(
                                        other,
                                        c,
                                        sw,
                                        tx,
                                        ctx,
                                        media_dir,
                                        avatars_dir,
                                        stickers_dir,
                                        http,
                                        sem,
                                        cr_cmd,
                                    )
                                    .await;
                                });
                            }
                        }
                    }
                }
            }
        };

        cleanup_call_runtime(&call_runtime).await;

        match exit_reason {
            LoopExit::Shutdown => break,
            LoopExit::Restart => {}
            LoopExit::ResetAndRestart => {
                // SqliteStore, Bot, Client, and handle are dropped above, releasing all SQLite file locks.
                reconnect_attempt = 0;
                let reset_res = remove_db_files_retry(&paths.db_path).await;
                emit(&evt_tx, &egui_ctx, BackendEvent::SessionReset);
                if let Err(err) = reset_res {
                    error!("Failed to remove locked database during session reset: {err}");
                    emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::ConnectionChanged(ConnectionState::Error(format!(
                            "Database reset failed ({err}). Close any other Cinder windows and click Reset Session."
                        ))),
                    );
                    let next = loop {
                        match cmd_rx.recv().await {
                            Some(UiCommand::Reconnect | UiCommand::Logout) => break LoopExit::Restart,
                            Some(UiCommand::Shutdown) | None => break LoopExit::Shutdown,
                            _ => {}
                        }
                    };
                    if matches!(next, LoopExit::Shutdown) {
                        break;
                    }
                }
            }
        }
    }
}

async fn remove_db_files_retry(db_path: &Path) -> Result<(), String> {
    let wal = PathBuf::from(format!("{}-wal", db_path.display()));
    let shm = PathBuf::from(format!("{}-shm", db_path.display()));
    let journal = PathBuf::from(format!("{}-journal", db_path.display()));
    let targets = [db_path, wal.as_path(), shm.as_path(), journal.as_path()];
    let mut last_err = None;
    for attempt in 0..15 {
        let mut any_locked = false;
        for target in targets {
            if target.exists()
                && let Err(e) = std::fs::remove_file(target)
            {
                any_locked = true;
                last_err = Some(format!("{}: {e}", target.display()));
            }
        }
        if !any_locked && targets.iter().all(|t| !t.exists()) {
            return Ok(());
        }
        if attempt + 1 < 15 {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }
    if targets.iter().any(|t| t.exists()) {
        Err(last_err.unwrap_or_else(|| "database file still in use".to_string()))
    } else {
        Ok(())
    }
}

fn purge_duplicate_own_lid_avatars(avatars_dir: &Path, own_pn: &str, own_lid: &str) {
    let own_path = avatars_dir.join(format!("{}.img", safe_jid_filename(own_pn)));
    let Ok(own_bytes) = std::fs::read(&own_path) else {
        return;
    };
    if own_bytes.is_empty() {
        return;
    }
    let own_lid_file = format!("{}.img", safe_jid_filename(own_lid));
    let Ok(entries) = std::fs::read_dir(avatars_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        let Some(fname) = p.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !fname.ends_with("_lid.img") || fname == own_lid_file {
            continue;
        }
        if let Ok(bytes) = std::fs::read(&p)
            && bytes == own_bytes
        {
            let _ = std::fs::remove_file(&p);
            let stem = fname.trim_end_matches(".img");
            let _ = std::fs::remove_file(avatars_dir.join(format!("{stem}_full.img")));
        }
    }
}

async fn resolve_chat_jid_with_client(
    client: &whatsapp_rust::Client,
    raw: &Jid,
    evt_tx: &StdSender<BackendEvent>,
    egui_ctx: &Arc<Mutex<Option<egui::Context>>>,
) -> String {
    let bare = raw.to_non_ad_string();
    if bare.ends_with("@lid")
        && let Ok(Some(entry)) = client.get_lid_pn_entry(raw).await
        && !entry.lid.is_empty()
        && !entry.phone_number.is_empty()
    {
        let lid = format!("{}@lid", entry.lid);
        let pn = format!("{}@s.whatsapp.net", entry.phone_number);
        let own_pn = client.pn().map(|j| j.to_non_ad_string());
        let own_lid = client.lid().map(|j| j.to_non_ad_string());
        let conflicts_own =
            own_pn.as_deref() == Some(pn.as_str()) && own_lid.as_deref().is_some_and(|ol| ol != lid);
        if !conflicts_own {
            emit(evt_tx, egui_ctx, BackendEvent::LidMapping { lid, pn: pn.clone() });
            return pn;
        }
    }
    bare
}

async fn resolve_source_chat_jid(
    client: &whatsapp_rust::Client,
    source: &MessageSource,
    dsm_dest: Option<&str>,
    evt_tx: &StdSender<BackendEvent>,
    egui_ctx: &Arc<Mutex<Option<egui::Context>>>,
) -> String {
    let mut chat_jid = resolve_chat_jid_with_client(client, &source.chat, evt_tx, egui_ctx).await;
    if chat_jid.is_empty()
        && let Some(dest) = dsm_dest
        && !dest.is_empty()
    {
        chat_jid = dest.to_string();
    }
    if chat_jid.is_empty() || source.is_group || chat_jid.ends_with("@g.us") {
        return chat_jid;
    }
    let own_pn = client.pn().map(|j| j.to_non_ad_string());
    let own_lid = client.lid().map(|j| j.to_non_ad_string());
    let candidates: Vec<Option<String>> = if source.is_from_me {
        vec![
            source.recipient_alt.as_ref().map(|j| j.to_non_ad_string()),
            dsm_dest.map(str::to_string),
        ]
    } else {
        vec![source.sender_alt.as_ref().map(|j| j.to_non_ad_string())]
    };
    for alt in candidates.into_iter().flatten() {
        if alt == chat_jid || alt.is_empty() {
            continue;
        }
        if source.is_from_me
            && own_pn.as_deref() == Some(alt.as_str())
            && own_lid.as_deref() != Some(chat_jid.as_str())
        {
            continue;
        }
        if chat_jid.ends_with("@lid") && alt.ends_with("@s.whatsapp.net") {
            emit(
                evt_tx,
                egui_ctx,
                BackendEvent::LidMapping {
                    lid: chat_jid.clone(),
                    pn: alt.clone(),
                },
            );
            return alt;
        } else if alt.ends_with("@lid")
            && chat_jid.ends_with("@s.whatsapp.net")
            && !(own_pn.as_deref() == Some(chat_jid.as_str())
                && own_lid.as_deref().is_some_and(|ol| ol != alt))
        {
            emit(
                evt_tx,
                egui_ctx,
                BackendEvent::LidMapping {
                    lid: alt,
                    pn: chat_jid.clone(),
                },
            );
        }
    }
    chat_jid
}

#[allow(clippy::too_many_arguments)]
async fn handle_wa_event(
    event: Arc<Event>,
    client: Arc<whatsapp_rust::Client>,
    evt_tx: StdSender<BackendEvent>,
    egui_ctx: Arc<Mutex<Option<egui::Context>>>,
    notify_policy: Arc<Mutex<NotifyPolicy>>,
    avatars_dir: PathBuf,
    media_dir: PathBuf,
    fatal_disconnect: Arc<AtomicBool>,
    fatal_reason: Arc<Mutex<Option<String>>>,
    call_runtime: Arc<tokio::sync::Mutex<CallRuntimeState>>,
) {
    match &*event {
        Event::Messages(batch) => {
            for inbound in batch.iter() {
                process_inbound_message(
                    &client,
                    inbound,
                    &evt_tx,
                    &egui_ctx,
                    &notify_policy,
                    &media_dir,
                    &call_runtime,
                )
                .await;
            }
        }
        Event::UndecryptableMessage(undecrypt) => {
            if undecrypt.unavailable_type == UnavailableType::ViewOnce {
                process_unavailable_view_once_message(
                    &client,
                    undecrypt,
                    &evt_tx,
                    &egui_ctx,
                    &notify_policy,
                )
                .await;
            } else {
                let c = Arc::clone(&client);
                let info = Arc::clone(&undecrypt.info);
                tokio::spawn(async move {
                    if let Err(err) = c.send_pdo_placeholder_resend_request(&info).await {
                        warn!(
                            "PDO placeholder resend failed for {} ({}): {err}",
                            info.id, info.source.chat
                        );
                    }
                });
            }
        }
        Event::HistorySync(lazy) => {
            let sync_type = lazy.sync_type();
            let progress = lazy.progress();
            let session_id = lazy
                .peer_data_request_session_id()
                .map(ToString::to_string);
            let lazy_cloned = lazy.as_ref().clone();
            let parsed = tokio::task::spawn_blocking(move || {
                extract_history_sync(&lazy_cloned, &media_dir)
            })
            .await
            .ok();
            if let Some((
                chats,
                messages,
                push_names,
                contacts,
                lid_mappings,
                recent_stickers,
                call_logs,
            )) = parsed
            {
                {
                    let mut secrets = Vec::new();
                    for m in &messages {
                        if let Some(p) = &m.poll
                            && let Some(sec) = &p.message_secret
                            && !p.creator_jid.is_empty()
                        {
                            secrets.push((
                                m.id.clone(),
                                (p.options.clone(), sec.clone(), p.creator_jid.clone()),
                            ));
                        }
                    }
                    if !secrets.is_empty() {
                        let mut guard = call_runtime.lock().await;
                        for (id, entry) in secrets {
                            guard.insert_poll_secret(id, entry);
                        }
                    }
                }
                if !chats.is_empty()
                    || !messages.is_empty()
                    || !push_names.is_empty()
                    || !contacts.is_empty()
                    || !lid_mappings.is_empty()
                    || !recent_stickers.is_empty()
                    || session_id.is_some()
                    || progress.is_some()
                {
                    emit(
                        &evt_tx,
                        &egui_ctx,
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
                        },
                    );
                }
                for entry in call_logs {
                    emit(&evt_tx, &egui_ctx, BackendEvent::CallLogSynced(entry));
                }
            }
        }
        Event::Receipt(r) => {
            let status = match r.r#type {
                ReceiptType::Read
                | ReceiptType::ReadSelf
                | ReceiptType::Played
                | ReceiptType::PlayedSelf => Some(MessageStatus::Read),
                ReceiptType::Delivered => Some(MessageStatus::Delivered),
                ReceiptType::Sent => Some(MessageStatus::Sent),
                _ => None,
            };
            if let Some(st) = status {
                let msg_ids: Vec<String> = r.message_ids.iter().map(|id| id.to_string()).collect();
                if !msg_ids.is_empty() {
                    let mut chat_jid =
                        resolve_source_chat_jid(&client, &r.source, None, &evt_tx, &egui_ctx)
                            .await;
                    let is_self_receipt = matches!(
                        r.r#type,
                        ReceiptType::ReadSelf | ReceiptType::PlayedSelf
                    );
                    let played =
                        matches!(r.r#type, ReceiptType::Played | ReceiptType::PlayedSelf);
                    let actor_jid = if is_self_receipt {
                        None
                    } else {
                        let mut actor = resolve_chat_jid_with_client(
                            &client,
                            &r.source.sender,
                            &evt_tx,
                            &egui_ctx,
                        )
                        .await;
                        if let Some(alt_pn) = r
                            .source
                            .sender_alt
                            .as_ref()
                            .map(|j| j.to_non_ad_string())
                            .filter(|s| !s.is_empty() && s.ends_with("@s.whatsapp.net"))
                        {
                            if actor.ends_with("@lid") {
                                emit(
                                    &evt_tx,
                                    &egui_ctx,
                                    BackendEvent::LidMapping {
                                        lid: actor.clone(),
                                        pn: alt_pn.clone(),
                                    },
                                );
                            }
                            actor = alt_pn;
                        }
                        if actor.is_empty() || actor.ends_with("@g.us") {
                            None
                        } else {
                            Some(actor)
                        }
                    };
                    if !is_self_receipt
                        && !r.source.is_group
                        && chat_jid.ends_with("@lid")
                        && let Some(ref pn) = actor_jid
                        && pn.ends_with("@s.whatsapp.net")
                    {
                        emit(
                            &evt_tx,
                            &egui_ctx,
                            BackendEvent::LidMapping {
                                lid: chat_jid.clone(),
                                pn: pn.clone(),
                            },
                        );
                        chat_jid = pn.clone();
                    }
                    let ts = {
                        let s = r.timestamp.as_secs();
                        if s > 0 {
                            s
                        } else {
                            chrono::Utc::now().timestamp()
                        }
                    };
                    if is_self_receipt {
                        emit(
                            &evt_tx,
                            &egui_ctx,
                            BackendEvent::ReadStateChanged {
                                chat_jid: chat_jid.clone(),
                                read: true,
                                range_ts: Some(ts),
                                from_full_sync: false,
                            },
                        );
                        if matches!(r.r#type, ReceiptType::PlayedSelf) {
                            emit(
                                &evt_tx,
                                &egui_ctx,
                                BackendEvent::ViewOnceOpened { chat_jid, msg_ids },
                            );
                        }
                    } else {
                        emit(
                            &evt_tx,
                            &egui_ctx,
                            BackendEvent::ReceiptUpdated {
                                chat_jid,
                                msg_ids,
                                status: st,
                                actor_jid,
                                timestamp: ts,
                                played,
                            },
                        );
                    }
                }
            }
        }
        Event::ChatPresence(cp) => {
            let activity = match cp.state {
                ChatActivity::Typing => TypingActivity::Typing,
                ChatActivity::RecordingAudio => TypingActivity::RecordingAudio,
                ChatActivity::Idle | _ => TypingActivity::Idle,
            };
            let chat_jid =
                resolve_source_chat_jid(&client, &cp.source, None, &evt_tx, &egui_ctx).await;
            let sender_jid =
                resolve_chat_jid_with_client(&client, &cp.source.sender, &evt_tx, &egui_ctx).await;
            emit(
                &evt_tx,
                &egui_ctx,
                BackendEvent::TypingChanged {
                    chat_jid,
                    sender_jid,
                    activity,
                },
            );
        }
        Event::ContactUpdate(cu) => {
            if let Some(name) = cu
                .action
                .full_name
                .as_deref()
                .or(cu.action.first_name.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                emit(
                    &evt_tx,
                    &egui_ctx,
                    BackendEvent::ContactSynced {
                        jid: cu.jid.to_non_ad_string(),
                        pn_jid: cu.action.pn_jid.clone(),
                        lid_jid: cu.action.lid_jid.clone(),
                        name: name.to_string(),
                    },
                );
            }
        }
        Event::FavoriteStickerUpdate(fsu) => {
            if fsu.action.is_favorite == Some(false) {
                emit(
                    &evt_tx,
                    &egui_ctx,
                    BackendEvent::StickerRemoved {
                        filehash: fsu.filehash.clone(),
                    },
                );
            } else if let Some(direct) = fsu.action.direct_path.clone() {
                let sha = decode_base64_bytes(&fsu.filehash);
                emit(
                    &evt_tx,
                    &egui_ctx,
                    BackendEvent::StickerSynced(SavedSticker {
                        filehash: fsu.filehash.clone(),
                        direct_path: Some(direct),
                        media_key: fsu.action.media_key.clone(),
                        file_sha256: sha,
                        file_enc_sha256: fsu.action.file_enc_sha256.clone(),
                        file_length: fsu.action.file_length.unwrap_or(0),
                        mimetype: fsu
                            .action
                            .mimetype
                            .clone()
                            .unwrap_or_else(|| "image/webp".to_string()),
                        local_path: None,
                        is_favorite: fsu.action.is_favorite.unwrap_or(true),
                        origin: None,
                        downloading: false,
                    }),
                );
            }
        }
        Event::RemoveRecentStickerUpdate(rem) => {
            emit(
                &evt_tx,
                &egui_ctx,
                BackendEvent::StickerRemoved {
                    filehash: rem.filehash.clone(),
                },
            );
        }
        Event::DeleteMessageForMeUpdate(del) => {
            let chat_jid =
                resolve_chat_jid_with_client(&client, &del.chat_jid, &evt_tx, &egui_ctx).await;
            emit(
                &evt_tx,
                &egui_ctx,
                BackendEvent::MessageDeletedForMe {
                    chat_jid,
                    msg_id: del.message_id.clone(),
                },
            );
        }
        Event::PinUpdate(pu) => {
            let chat_jid = resolve_chat_jid_with_client(&client, &pu.jid, &evt_tx, &egui_ctx).await;
            let pinned = pu.action.pinned.unwrap_or(false);
            let pinned_at = if pinned {
                pu.action_timestamp
                    .map(|t| t.as_secs() as i64)
                    .unwrap_or_else(|| pu.timestamp.as_secs() as i64)
            } else {
                0
            };
            emit(
                &evt_tx,
                &egui_ctx,
                BackendEvent::PinChanged {
                    chat_jid,
                    pinned,
                    pinned_at,
                },
            );
        }
        Event::MuteUpdate(mu) => {
            let chat_jid = resolve_chat_jid_with_client(&client, &mu.jid, &evt_tx, &egui_ctx).await;
            let now_secs = chrono::Utc::now().timestamp();
            let muted = is_mute_active(
                mu.action.muted.unwrap_or(false),
                mu.action.mute_end_timestamp,
                now_secs,
            );
            emit(
                &evt_tx,
                &egui_ctx,
                BackendEvent::MuteChanged { chat_jid, muted },
            );
        }
        Event::ArchiveUpdate(au) => {
            let chat_jid = resolve_chat_jid_with_client(&client, &au.jid, &evt_tx, &egui_ctx).await;
            emit(
                &evt_tx,
                &egui_ctx,
                BackendEvent::ArchiveChanged {
                    chat_jid,
                    archived: au.action.archived.unwrap_or(false),
                    range_ts: extract_sync_range_ts(au.action.message_range.as_option()),
                    from_full_sync: au.from_full_sync,
                },
            );
        }
        Event::UnarchiveChatsSettingUpdate(u) => {
            emit(
                &evt_tx,
                &egui_ctx,
                BackendEvent::UnarchiveChatsSettingChanged {
                    unarchive_chats: u.unarchive_chats,
                },
            );
        }
        Event::MarkChatAsReadUpdate(ru) => {
            let chat_jid = resolve_chat_jid_with_client(&client, &ru.jid, &evt_tx, &egui_ctx).await;
            emit(
                &evt_tx,
                &egui_ctx,
                BackendEvent::ReadStateChanged {
                    chat_jid,
                    read: ru.action.read.unwrap_or(true),
                    range_ts: extract_sync_range_ts(ru.action.message_range.as_option()),
                    from_full_sync: ru.from_full_sync,
                },
            );
        }
        Event::StarUpdate(su) => {
            let chat_jid =
                resolve_chat_jid_with_client(&client, &su.chat_jid, &evt_tx, &egui_ctx).await;
            emit(
                &evt_tx,
                &egui_ctx,
                BackendEvent::MessageStarChanged {
                    chat_jid,
                    msg_id: su.message_id.clone(),
                    starred: su.action.starred.unwrap_or(false),
                },
            );
        }
        Event::ClearChatUpdate(cu) => {
            let chat_jid = resolve_chat_jid_with_client(&client, &cu.jid, &evt_tx, &egui_ctx).await;
            emit(
                &evt_tx,
                &egui_ctx,
                BackendEvent::ChatCleared {
                    chat_jid,
                    range_ts: extract_sync_range_ts(cu.action.message_range.as_option()),
                    delete_starred: cu.delete_starred,
                },
            );
        }
        Event::DeleteChatUpdate(du) => {
            let chat_jid = resolve_chat_jid_with_client(&client, &du.jid, &evt_tx, &egui_ctx).await;
            emit(
                &evt_tx,
                &egui_ctx,
                BackendEvent::ChatDeleted {
                    chat_jid,
                    range_ts: extract_sync_range_ts(du.action.message_range.as_option()),
                },
            );
        }
        Event::Presence(pu) => {
            let chat_jid =
                resolve_chat_jid_with_client(&client, &pu.from, &evt_tx, &egui_ctx).await;
            emit(
                &evt_tx,
                &egui_ctx,
                BackendEvent::PresenceChanged {
                    chat_jid,
                    online: matches!(pu.status, PresenceStatus::Available),
                    last_seen: pu.last_seen.map(|t| t.as_secs()),
                },
            );
        }
        Event::UserAboutUpdate(ua) => {
            let chat_jid = resolve_chat_jid_with_client(&client, &ua.jid, &evt_tx, &egui_ctx).await;
            emit(
                &evt_tx,
                &egui_ctx,
                BackendEvent::ChatProfileLoaded {
                    chat_jid,
                    result: Ok(ChatProfileUpdate {
                        display_name: None,
                        resolved_pn: None,
                        about: Some(ua.status.clone()),
                        blocked: None,
                        group_desc: None,
                        group_created_at: None,
                        group_locked: None,
                        group_announcement: None,
                        participants: None,
                    }),
                },
            );
        }
        Event::PictureUpdate(pic) => {
            let raw_jid = pic.jid.to_non_ad_string();
            let canon_jid =
                resolve_chat_jid_with_client(&client, &pic.jid, &evt_tx, &egui_ctx).await;
            let outcome = if pic.removed {
                AvatarFetchOutcome::NotFound
            } else {
                AvatarFetchOutcome::TransientError
            };
            for j in [&raw_jid, &canon_jid] {
                let safe = safe_jid_filename(j);
                let _ = std::fs::remove_file(avatars_dir.join(format!("{safe}.img")));
                let _ = std::fs::remove_file(avatars_dir.join(format!("{safe}_full.img")));
            }
            emit(
                &evt_tx,
                &egui_ctx,
                BackendEvent::AvatarLoaded {
                    jid: canon_jid.clone(),
                    outcome: outcome.clone(),
                },
            );
            if raw_jid != canon_jid {
                emit(
                    &evt_tx,
                    &egui_ctx,
                    BackendEvent::AvatarLoaded {
                        jid: raw_jid,
                        outcome,
                    },
                );
            }
        }
        Event::Disconnected(_) => {
            emit(
                &evt_tx,
                &egui_ctx,
                BackendEvent::ConnectionChanged(ConnectionState::Disconnected(
                    "Disconnected (reconnecting...)".to_string(),
                )),
            );
        }
        Event::ConnectFailure(fail) => {
            emit(
                &evt_tx,
                &egui_ctx,
                BackendEvent::ConnectionChanged(ConnectionState::Error(format!(
                    "Connect failure: {fail:?}"
                ))),
            );
        }
        Event::ClientOutdated(_) => {
            let msg = "WhatsApp Web protocol version rejected as outdated".to_string();
            if let Ok(mut guard) = fatal_reason.lock() {
                *guard = Some(msg.clone());
            }
            fatal_disconnect.store(true, Ordering::SeqCst);
            emit(
                &evt_tx,
                &egui_ctx,
                BackendEvent::ConnectionChanged(ConnectionState::Error(msg)),
            );
        }
        Event::TemporaryBan(tb) => {
            let msg = format!("Account temporarily banned: {tb:?}");
            if let Ok(mut guard) = fatal_reason.lock() {
                *guard = Some(msg.clone());
            }
            fatal_disconnect.store(true, Ordering::SeqCst);
            emit(
                &evt_tx,
                &egui_ctx,
                BackendEvent::ConnectionChanged(ConnectionState::Error(msg)),
            );
        }
        Event::StreamReplaced(_) => {
            let msg = "Session replaced by another connection (click Reconnect)".to_string();
            if let Ok(mut guard) = fatal_reason.lock() {
                *guard = Some(msg.clone());
            }
            fatal_disconnect.store(true, Ordering::SeqCst);
            emit(
                &evt_tx,
                &egui_ctx,
                BackendEvent::ConnectionChanged(ConnectionState::Disconnected(msg)),
            );
        }
        Event::GroupUpdate(gu) => {
            let group_jid = gu.group_jid.to_non_ad_string();
            if !group_jid.is_empty() && group_jid.ends_with("@g.us") {
                match &*gu.action {
                    GroupNotificationAction::Subject { subject, .. } => {
                        let subj = subject.trim().to_string();
                        if !subj.is_empty() {
                            emit(
                                &evt_tx,
                                &egui_ctx,
                                BackendEvent::ChatProfileLoaded {
                                    chat_jid: group_jid,
                                    result: Ok(ChatProfileUpdate {
                                        display_name: Some(subj),
                                        resolved_pn: None,
                                        about: None,
                                        blocked: None,
                                        group_desc: None,
                                        group_created_at: None,
                                        group_locked: None,
                                        group_announcement: None,
                                        participants: None,
                                    }),
                                },
                            );
                        }
                    }
                    GroupNotificationAction::Description { description, .. } => {
                        emit(
                            &evt_tx,
                            &egui_ctx,
                            BackendEvent::ChatProfileLoaded {
                                chat_jid: group_jid,
                                result: Ok(ChatProfileUpdate {
                                    display_name: None,
                                    resolved_pn: None,
                                    about: None,
                                    blocked: None,
                                    group_desc: description.clone(),
                                    group_created_at: None,
                                    group_locked: None,
                                    group_announcement: None,
                                    participants: None,
                                }),
                            },
                        );
                    }
                    GroupNotificationAction::Create { .. }
                    | GroupNotificationAction::Add { .. }
                    | GroupNotificationAction::Remove { .. }
                    | GroupNotificationAction::Promote { .. }
                    | GroupNotificationAction::Demote { .. } => {
                        emit(
                            &evt_tx,
                            &egui_ctx,
                            BackendEvent::GroupMetadataRefreshNeeded { group_jid },
                        );
                    }
                    _ => {}
                }
            }
        }
        Event::OfflineSyncCompleted(_) => {
            emit(&evt_tx, &egui_ctx, BackendEvent::OfflineSyncCompleted);
        }
        Event::OfflineSyncInterrupted(e) => {
            warn!("Offline sync interrupted: {e:?}");
            emit(&evt_tx, &egui_ctx, BackendEvent::OfflineSyncInterrupted);
        }
        Event::DirtyState(ds) => {
            let (sync_groups, sync_appstate) = match ds.dirty_type {
                DirtyType::Groups => (true, false),
                DirtyType::AccountSync | DirtyType::SyncdAppState => (true, true),
                _ => (false, false),
            };
            if sync_groups || sync_appstate {
                emit(
                    &evt_tx,
                    &egui_ctx,
                    BackendEvent::DirtyStateReceived {
                        sync_groups,
                        sync_appstate,
                    },
                );
            }
        }
        Event::ContactRemoved(cr) => {
            let jid = resolve_chat_jid_with_client(&client, &cr.jid, &evt_tx, &egui_ctx).await;
            emit(&evt_tx, &egui_ctx, BackendEvent::ContactRemoved { jid });
        }
        Event::ContactSyncRequested(_) => {
            emit(&evt_tx, &egui_ctx, BackendEvent::ContactSyncRequested);
        }
        Event::AppStateSyncFailed(f) => {
            warn!("App state sync failed: {f:?}");
            emit(&evt_tx, &egui_ctx, BackendEvent::AppStateSyncNeedsRetry);
        }
        Event::SelfPushNameUpdated(u) => {
            emit(
                &evt_tx,
                &egui_ctx,
                BackendEvent::PushNameUpdated {
                    jid: String::new(),
                    name: u.new_name.clone(),
                },
            );
        }
        Event::IncomingCall(incoming) => {
            match &incoming.action {
                CallAction::Offer {
                    call_id,
                    is_video,
                    group_jid,
                    ..
                } => {
                    if incoming.offline {
                        return;
                    }
                    let is_group = group_jid.is_some() || incoming.group.is_some();
                    let target_jid = extract_incoming_call_target_jid(&incoming);
                    let peer_jid =
                        resolve_chat_jid_with_client(&client, target_jid, &evt_tx, &egui_ctx)
                            .await;
                    {
                        let mut guard = call_runtime.lock().await;
                        guard.insert_pending_offer(call_id.clone(), incoming.as_ref().clone());
                    }
                    let caller_name = incoming.notify.clone().filter(|s| !s.trim().is_empty());
                    let call_notif = notify_policy.lock().ok().and_then(|guard| {
                        if (!guard.notify_when_focused && crate::tray::is_main_window_foreground())
                            || !should_notify_for_policy(&guard, &peer_jid)
                        {
                            return None;
                        }
                        let cached_who = lookup_policy_chat_name(&guard.chat_names, &peer_jid);
                        let who = if let Some(s) = cached_who
                            && !s.starts_with('+')
                        {
                            s.to_string()
                        } else {
                            caller_name
                                .clone()
                                .or_else(|| cached_who.map(str::to_string))
                                .unwrap_or_else(|| jid_display_fallback(&peer_jid))
                        };
                        let body = if guard.hide_notif_content {
                            "Incoming WhatsApp call".to_string()
                        } else if is_group && *is_video {
                            "Incoming group video call".to_string()
                        } else if is_group {
                            "Incoming group voice call".to_string()
                        } else if *is_video {
                            "Incoming video call".to_string()
                        } else {
                            "Incoming voice call".to_string()
                        };
                        Some((who, body, guard.theme, guard.sound_config()))
                    });
                    if let Some((who, body, theme, sound)) = call_notif {
                        notify_message(&who, &body, theme, sound, Some(peer_jid.clone()));
                    }
                    emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::IncomingCallOffer {
                            call_id: call_id.clone(),
                            peer_jid,
                            caller_name,
                            is_video: *is_video,
                            is_group,
                        },
                    );
                }
                CallAction::Terminate {
                    call_id,
                    reason,
                    duration,
                    ..
                } => {
                    let (pending_offer, active_taken) = {
                        let mut guard = call_runtime.lock().await;
                        let pending = guard.pending_offers.remove(call_id).map(|(o, _)| o);
                        let active = if guard
                            .active_call
                            .as_ref()
                            .is_some_and(|c| c.call_id == *call_id)
                        {
                            guard.active_call.take()
                        } else {
                            None
                        };
                        (pending, active)
                    };
                    if let Some(call) = active_taken {
                        let dur = duration.or_else(|| {
                            call.connected_at
                                .map(|t| t.elapsed().as_secs() as u32)
                        });
                        drop_call_bridges(call.audio, call.video).await;
                        emit(
                            &evt_tx,
                            &egui_ctx,
                            BackendEvent::CallEnded {
                                call_id: call_id.clone(),
                                peer_jid: call.peer_jid,
                                reason: map_terminate_reason(reason.as_deref()),
                                duration_secs: dur,
                            },
                        );
                    } else if let Some(offer) = pending_offer {
                        let target = extract_incoming_call_target_jid(&offer);
                        let peer_jid =
                            resolve_chat_jid_with_client(&client, target, &evt_tx, &egui_ctx)
                                .await;
                        emit(
                            &evt_tx,
                            &egui_ctx,
                            BackendEvent::CallEnded {
                                call_id: call_id.clone(),
                                peer_jid,
                                reason: map_terminate_reason(reason.as_deref()),
                                duration_secs: *duration,
                            },
                        );
                    }
                }
                CallAction::Reject {
                    call_id, reason, ..
                } if reason.is_none() => {
                    let (pending_offer, active_taken) = {
                        let mut guard = call_runtime.lock().await;
                        let pending = guard.pending_offers.remove(call_id).map(|(o, _)| o);
                        let active = if guard
                            .active_call
                            .as_ref()
                            .is_some_and(|c| c.call_id == *call_id)
                        {
                            guard.active_call.take()
                        } else {
                            None
                        };
                        (pending, active)
                    };
                    if let Some(call) = active_taken {
                        drop_call_bridges(call.audio, call.video).await;
                        emit(
                            &evt_tx,
                            &egui_ctx,
                            BackendEvent::CallEnded {
                                call_id: call_id.clone(),
                                peer_jid: call.peer_jid,
                                reason: "Call declined".to_string(),
                                duration_secs: None,
                            },
                        );
                    } else if let Some(offer) = pending_offer {
                        let target = extract_incoming_call_target_jid(&offer);
                        let peer_jid =
                            resolve_chat_jid_with_client(&client, target, &evt_tx, &egui_ctx)
                                .await;
                        emit(
                            &evt_tx,
                            &egui_ctx,
                            BackendEvent::CallEnded {
                                call_id: call_id.clone(),
                                peer_jid,
                                reason: "Call declined".to_string(),
                                duration_secs: None,
                            },
                        );
                    }
                }
                _ => {}
            }
        }
        Event::MissedCall(missed) => {
            let (pending_offer, active_taken) = {
                let mut guard = call_runtime.lock().await;
                let pending = guard.pending_offers.remove(&missed.call_id).map(|(o, _)| o);
                let active = if guard
                    .active_call
                    .as_ref()
                    .is_some_and(|c| c.call_id == missed.call_id)
                {
                    guard.active_call.take()
                } else {
                    None
                };
                (pending, active)
            };
            let was_pending = pending_offer.is_some();
            let was_active = active_taken.is_some();
            let active_peer = active_taken
                .as_ref()
                .map(|c| c.peer_jid.clone())
                .filter(|p| !crate::cache::is_ephemeral_call_room_jid(p));
            if let Some(call) = active_taken {
                drop_call_bridges(call.audio, call.video).await;
            }
            let peer_jid = if let Some(ap) = active_peer {
                ap
            } else {
                let target = pending_offer
                    .as_ref()
                    .map(extract_incoming_call_target_jid)
                    .filter(|j| {
                        !crate::cache::is_ephemeral_call_room_jid(&j.to_non_ad_string())
                    })
                    .unwrap_or(&missed.from);
                resolve_chat_jid_with_client(&client, target, &evt_tx, &egui_ctx).await
            };
            if was_pending || was_active {
                emit(
                    &evt_tx,
                    &egui_ctx,
                    BackendEvent::CallEnded {
                        call_id: missed.call_id.clone(),
                        peer_jid: peer_jid.clone(),
                        reason: "Missed call".to_string(),
                        duration_secs: None,
                    },
                );
            }
            if matches!(missed.reason, MissedReason::Remote | MissedReason::Offline) {
                emit(
                    &evt_tx,
                    &egui_ctx,
                    BackendEvent::CallLogSynced(CallLogEntry {
                        call_id: missed.call_id.clone(),
                        peer_jid,
                        from_me: false,
                        is_video: false,
                        timestamp: missed.timestamp.as_secs(),
                        duration_secs: None,
                        outcome: "Missed".to_string(),
                    }),
                );
            }
        }
        Event::CallEndedElsewhere(ended) => {
            let pending_offer = {
                let mut guard = call_runtime.lock().await;
                guard.pending_offers.remove(&ended.call_id).map(|(o, _)| o)
            };
            if let Some(offer) = pending_offer {
                let target = extract_incoming_call_target_jid(&offer);
                let peer_jid =
                    resolve_chat_jid_with_client(&client, target, &evt_tx, &egui_ctx).await;
                let reason = match ended.outcome {
                    ElsewhereOutcome::Accepted => "Answered on another device",
                    ElsewhereOutcome::Rejected => "Declined on another device",
                    _ => "Handled elsewhere",
                }
                .to_string();
                emit(
                    &evt_tx,
                    &egui_ctx,
                    BackendEvent::CallEnded {
                        call_id: ended.call_id.clone(),
                        peer_jid,
                        reason,
                        duration_secs: None,
                    },
                );
            }
        }
        Event::CallLogSync(sync_log) => {
            let rec = &sync_log.record;
            let group_jid_opt = rec
                .group_jid
                .as_deref()
                .map(crate::cache::strip_device_suffix)
                .filter(|g| !g.is_empty() && !crate::cache::is_ephemeral_call_room_jid(g));
            let peer_jid = if let Some(group) = group_jid_opt {
                group
            } else if !sync_log.from_me
                && !crate::cache::is_ephemeral_call_room_jid(
                    &sync_log.call_creator_jid.to_non_ad_string(),
                )
            {
                resolve_chat_jid_with_client(
                    &client,
                    &sync_log.call_creator_jid,
                    &evt_tx,
                    &egui_ctx,
                )
                .await
            } else {
                let own_pn = client.pn().map(|j| j.to_non_ad_string());
                let own_lid = client.lid().map(|j| j.to_non_ad_string());
                let mut found = None;
                for p in &rec.participants {
                    if let Some(raw) = p.user_jid.as_deref()
                        && let Ok(parsed) = raw.parse::<Jid>()
                    {
                        let resolved =
                            resolve_chat_jid_with_client(&client, &parsed, &evt_tx, &egui_ctx)
                                .await;
                        if Some(&resolved) != own_pn.as_ref()
                            && Some(&resolved) != own_lid.as_ref()
                            && !crate::cache::is_ephemeral_call_room_jid(&resolved)
                        {
                            found = Some(resolved);
                            break;
                        }
                    }
                }
                found.unwrap_or_else(|| sync_log.call_creator_jid.to_non_ad_string())
            };
            let outcome = map_call_log_result(rec.call_result);
            let ts = rec
                .start_time
                .unwrap_or_else(|| sync_log.timestamp.as_secs());
            let duration_secs = rec.duration.and_then(|d| u32::try_from(d).ok());
            emit(
                &evt_tx,
                &egui_ctx,
                BackendEvent::CallLogSynced(CallLogEntry {
                    call_id: sync_log.call_id.clone(),
                    peer_jid,
                    from_me: sync_log.from_me,
                    is_video: rec.is_video.unwrap_or(false),
                    timestamp: ts,
                    duration_secs,
                    outcome,
                }),
            );
        }
        _ => {}
    }
}

fn extract_incoming_call_target_jid(incoming: &IncomingCall) -> &Jid {
    let is_usable = |j: &Jid| !crate::cache::is_ephemeral_call_room_jid(&j.to_non_ad_string());
    if let CallAction::Offer {
        group_jid,
        caller_pn,
        call_creator,
        ..
    } = &incoming.action
    {
        if let Some(g) = group_jid.as_ref().filter(|j| is_usable(j)) {
            return g;
        }
        if let Some(g) = incoming
            .group
            .as_ref()
            .and_then(|g| g.group_jid.as_ref())
            .filter(|j| is_usable(j))
        {
            return g;
        }
        if let Some(pn) = caller_pn.as_ref().filter(|j| is_usable(j)) {
            return pn;
        }
        if is_usable(call_creator) {
            return call_creator;
        }
    } else if let Some(g) = incoming
        .group
        .as_ref()
        .and_then(|g| g.group_jid.as_ref())
        .filter(|j| is_usable(j))
    {
        return g;
    }
    &incoming.from
}

fn map_call_log_result(res: Option<wa::call_log_record::CallResult>) -> String {
    res.map(|r| match r {
        wa::call_log_record::CallResult::CONNECTED => "Connected",
        wa::call_log_record::CallResult::REJECTED => "Declined",
        wa::call_log_record::CallResult::CANCELLED => "Cancelled",
        wa::call_log_record::CallResult::ACCEPTEDELSEWHERE => "Answered elsewhere",
        wa::call_log_record::CallResult::MISSED => "Missed",
        wa::call_log_record::CallResult::UNAVAILABLE => "No answer",
        wa::call_log_record::CallResult::FAILED => "Failed",
        _ => "Ended",
    })
    .unwrap_or("Ended")
    .to_string()
}

fn map_terminate_reason(reason: Option<&str>) -> String {
    match reason.unwrap_or("") {
        "accepted_elsewhere" => "Answered on another device".to_string(),
        "rejected_elsewhere" => "Declined on another device".to_string(),
        "timeout" => "Missed call".to_string(),
        "group_call_ended" => "Group call ended".to_string(),
        "ended" | "" => "Call ended".to_string(),
        other => format!("Call ended ({other})"),
    }
}

async fn process_inbound_message(
    client: &whatsapp_rust::Client,
    inbound: &InboundMessage,
    evt_tx: &StdSender<BackendEvent>,
    egui_ctx: &Arc<Mutex<Option<egui::Context>>>,
    notify_policy: &Arc<Mutex<NotifyPolicy>>,
    media_dir: &Path,
    call_runtime: &Arc<tokio::sync::Mutex<CallRuntimeState>>,
) {
    let info = &inbound.info;
    let dsm_dest = info
        .device_sent_meta
        .as_ref()
        .map(|d| crate::cache::strip_device_suffix(&d.destination_jid))
        .filter(|s| !s.is_empty());
    let chat_jid = resolve_source_chat_jid(
        client,
        &info.source,
        dsm_dest.as_deref(),
        evt_tx,
        egui_ctx,
    )
    .await;
    let sender_jid =
        resolve_chat_jid_with_client(client, &info.source.sender, evt_tx, egui_ctx).await;
    if chat_jid == "status@broadcast" {
        let base = inbound.message.get_base_message();
        if let Some(proto) = base.protocol_message.as_option()
            && proto.r#type == Some(wa::message::protocol_message::Type::REVOKE)
            && let Some(status_id) = proto.key.as_option().and_then(|k| k.id.clone())
        {
            emit(
                evt_tx,
                egui_ctx,
                BackendEvent::StatusRevoked { status_id },
            );
            return;
        }
        let (text, mut media, _, _, _) = extract_proto_content(&inbound.message);
        let bg_argb = base
            .extended_text_message
            .as_option()
            .and_then(|e| e.background_argb)
            .unwrap_or(0xFF1E6E4F);
        let kind = match media.as_ref().map(|m| m.kind) {
            Some(MediaKind::Video) => StatusContentKind::Video,
            Some(MediaKind::Image) => StatusContentKind::Image,
            _ if !text.trim().is_empty() => StatusContentKind::Text {
                background_argb: bg_argb,
            },
            _ => return,
        };
        if let Some(ref mut att) = media
            && let Some(t_bytes) = extract_proto_thumbnail(&inbound.message)
        {
            let mdir = media_dir.to_path_buf();
            let sid = format!("st_{}", info.id);
            let t_vec = t_bytes.to_vec();
            att.thumbnail_path =
                tokio::task::spawn_blocking(move || persist_thumbnail(&mdir, &sid, &t_vec))
                    .await
                    .ok()
                    .flatten();
        }
        emit(
            evt_tx,
            egui_ctx,
            BackendEvent::StatusReceived(StatusUpdateItem {
                id: info.id.to_string(),
                sender_jid,
                sender_name: info.push_name.to_string(),
                from_me: info.source.is_from_me,
                timestamp: info.timestamp.as_secs() as i64,
                kind,
                text,
                media,
                viewed: info.source.is_from_me,
            }),
        );
        return;
    }
    if chat_jid.is_empty() || chat_jid.ends_with("@newsletter") {
        return;
    }
    let base = inbound.message.get_base_message();

    if let Some(react) = base.reaction_message.as_option() {
        if let Some(target_id) = react.key.as_option().and_then(|k| k.id.clone()) {
            emit(
                evt_tx,
                egui_ctx,
                BackendEvent::MessageReaction {
                    chat_jid,
                    target_msg_id: target_id,
                    sender_jid,
                    emoji: react.text.clone().unwrap_or_default(),
                },
            );
        }
        return;
    }

    if let Some(proto) = base.protocol_message.as_option() {
        if let Some(edited) = proto.edited_message.as_option()
            && let Some(target_id) = proto.key.as_option().and_then(|k| k.id.clone())
        {
            let (new_text, _, _, _, _) = extract_proto_content(edited);
            if !new_text.trim().is_empty() {
                emit(
                    evt_tx,
                    egui_ctx,
                    BackendEvent::MessageEdited {
                        chat_jid,
                        target_msg_id: target_id,
                        new_text,
                    },
                );
            }
        } else if proto.r#type == Some(wa::message::protocol_message::Type::REVOKE)
            && let Some(target_id) = proto.key.as_option().and_then(|k| k.id.clone())
        {
            emit(
                evt_tx,
                egui_ctx,
                BackendEvent::MessageRevoked {
                    chat_jid,
                    target_msg_id: target_id,
                },
            );
        }
        return;
    }

    if let Some(upd) = base.poll_update_message.as_option() {
        if let Some(poll_msg_id) = upd
            .poll_creation_message_key
            .as_option()
            .and_then(|k| k.id.clone())
            && let Some(vote) = upd.vote.as_option()
            && let (Some(enc_payload), Some(enc_iv)) = (vote.enc_payload.as_deref(), vote.enc_iv.as_deref())
        {
            let entry = {
                let guard = call_runtime.lock().await;
                guard.poll_secrets.get(&poll_msg_id).cloned()
            };
            if let Some((options, secret, creator_str)) = entry
                && let Ok(creator_jid) = creator_str.parse::<Jid>()
                && let Ok(hashes) = client
                    .polls()
                    .decrypt_vote_raw(
                        PollVoteCiphertext {
                            enc_payload,
                            enc_iv,
                        },
                        &secret,
                        &poll_msg_id,
                        &creator_jid,
                        &info.source.sender,
                    )
                    .await
            {
                let selected_options: Vec<String> = options
                    .iter()
                    .filter(|opt| {
                        let oh = compute_option_hash(opt);
                        hashes.iter().any(|h| h.as_slice() == oh)
                    })
                    .cloned()
                    .collect();
                emit(
                    evt_tx,
                    egui_ctx,
                    BackendEvent::PollVoteUpdated {
                        chat_jid,
                        poll_msg_id,
                        voter_jid: sender_jid,
                        selected_options,
                    },
                );
            }
        }
        return;
    }

    let (text, mut media, quoted_preview, quoted_msg_id, forwarding_score) =
        extract_proto_content(&inbound.message);
    let contacts = extract_contacts_data(&inbound.message);
    let poll = extract_poll_data(&inbound.message, &sender_jid);
    if !is_renderable_message(&text, &media, false) && poll.is_none() && contacts.is_empty() {
        return;
    }
    if let Some(p) = &poll
        && let Some(sec) = &p.message_secret
        && !p.creator_jid.is_empty()
    {
        let mut guard = call_runtime.lock().await;
        guard.insert_poll_secret(
            info.id.to_string(),
            (p.options.clone(), sec.clone(), p.creator_jid.clone()),
        );
    }
    if let Some(att) = media.as_mut()
        && let Some(bytes) = extract_proto_thumbnail(&inbound.message)
    {
        let mdir = media_dir.to_path_buf();
        let mid = info.id.to_string();
        let b_vec = bytes.to_vec();
        att.thumbnail_path =
            tokio::task::spawn_blocking(move || persist_thumbnail(&mdir, &mid, &b_vec))
                .await
                .ok()
                .flatten();
    }

    let sender_name = if info.push_name.is_empty() {
        jid_display_fallback(&sender_jid)
    } else {
        info.push_name.to_string()
    };

    let ts = {
        let raw = info.timestamp.as_secs();
        if raw > 0 {
            raw
        } else if let Some(us) = info.server_timestamp_us
            && us > 0
        {
            us / 1_000_000
        } else {
            chrono::Utc::now().timestamp()
        }
    };

    let msg = ChatMessage {
        id: info.id.to_string(),
        chat_jid,
        sender_jid,
        sender_name,
        text,
        timestamp: ts,
        from_me: info.source.is_from_me,
        media,
        status: if info.source.is_from_me {
            MessageStatus::Sent
        } else {
            MessageStatus::Delivered
        },
        quoted_preview,
        quoted_msg_id,
        reactions: Vec::new(),
        receipts: Vec::new(),
        edited: false,
        deleted: false,
        starred: false,
        forwarding_score,
        poll,
        contacts,
    };

    if let Some((title, body, theme, sound)) = notify_policy.lock().ok().and_then(|guard| {
        if !guard.notify_when_focused && crate::tray::is_main_window_foreground() {
            None
        } else {
            format_message_notification(&guard, &msg)
                .map(|(t, b, th)| (t, b, th, guard.sound_config()))
        }
    }) {
        notify_message(&title, &body, theme, sound, Some(msg.chat_jid.clone()));
    }

    emit(evt_tx, egui_ctx, BackendEvent::MessageReceived(msg));
}

fn build_unavailable_view_once_attachment(media_type: Option<EncMediaType>) -> MediaAttachment {
    let (kind, filename, mime_type, video_note) = match media_type {
        Some(EncMediaType::Image | EncMediaType::InstantImage) => {
            (MediaKind::Image, "image.jpg", "image/jpeg", false)
        }
        Some(EncMediaType::Video) => (MediaKind::Video, "video.mp4", "video/mp4", false),
        Some(EncMediaType::Ptv) => (MediaKind::Video, "video_note.mp4", "video/mp4", true),
        Some(EncMediaType::Audio | EncMediaType::Ptt) => {
            (MediaKind::Audio, "voice_note.ogg", "audio/ogg", false)
        }
        _ => (
            MediaKind::Image,
            "view_once.bin",
            "application/octet-stream",
            false,
        ),
    };
    MediaAttachment {
        kind,
        filename: filename.to_string(),
        mime_type: mime_type.to_string(),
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
        video_note,
        gif_playback: false,
        page_count: None,
        downloading: false,
    }
}

async fn process_unavailable_view_once_message(
    client: &whatsapp_rust::Client,
    undecrypt: &UndecryptableMessage,
    evt_tx: &StdSender<BackendEvent>,
    egui_ctx: &Arc<Mutex<Option<egui::Context>>>,
    notify_policy: &Arc<Mutex<NotifyPolicy>>,
) {
    if undecrypt.unavailable_type != UnavailableType::ViewOnce {
        return;
    }
    let info = &undecrypt.info;
    let msg_id = info.id.to_string();
    if msg_id.is_empty() {
        return;
    }
    let dsm_dest = info
        .device_sent_meta
        .as_ref()
        .map(|d| crate::cache::strip_device_suffix(&d.destination_jid))
        .filter(|s| !s.is_empty());
    let chat_jid = resolve_source_chat_jid(
        client,
        &info.source,
        dsm_dest.as_deref(),
        evt_tx,
        egui_ctx,
    )
    .await;
    if chat_jid.is_empty() || chat_jid == "status@broadcast" {
        return;
    }
    let sender_jid =
        resolve_chat_jid_with_client(client, &info.source.sender, evt_tx, egui_ctx).await;
    let sender_name = if info.push_name.is_empty() {
        jid_display_fallback(&sender_jid)
    } else {
        info.push_name.to_string()
    };
    let ts = {
        let raw = info.timestamp.as_secs();
        if raw > 0 {
            raw
        } else if let Some(us) = info.server_timestamp_us
            && us > 0
        {
            us / 1_000_000
        } else {
            chrono::Utc::now().timestamp()
        }
    };
    let msg = ChatMessage {
        id: msg_id,
        chat_jid,
        sender_jid,
        sender_name,
        text: String::new(),
        timestamp: ts,
        from_me: info.source.is_from_me,
        media: Some(build_unavailable_view_once_attachment(info.media_type.clone())),
        status: if info.source.is_from_me {
            MessageStatus::Sent
        } else {
            MessageStatus::Delivered
        },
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

    if let Some((title, body, theme, sound)) = notify_policy.lock().ok().and_then(|guard| {
        if !guard.notify_when_focused && crate::tray::is_main_window_foreground() {
            None
        } else {
            format_message_notification(&guard, &msg)
                .map(|(t, b, th)| (t, b, th, guard.sound_config()))
        }
    }) {
        notify_message(&title, &body, theme, sound, Some(msg.chat_jid.clone()));
    }

    emit(evt_tx, egui_ctx, BackendEvent::MessageReceived(msg));
}

#[allow(clippy::too_many_arguments)]
async fn execute_ui_command(
    cmd: UiCommand,
    client: Arc<Client>,
    store_weak: Weak<SqliteStore>,
    evt_tx: StdSender<BackendEvent>,
    egui_ctx: Arc<Mutex<Option<egui::Context>>>,
    media_dir: PathBuf,
    avatars_dir: PathBuf,
    stickers_dir: PathBuf,
    avatar_http: Arc<UreqHttpClient>,
    avatar_sem: Arc<Semaphore>,
    call_runtime: Arc<tokio::sync::Mutex<CallRuntimeState>>,
) {
    match cmd {
        UiCommand::SendText {
            chat_jid,
            temp_id,
            mut text,
            reply_to,
            mut mentioned_jids,
            forwarding_score,
        } => {
            let Ok(jid) = chat_jid.parse::<Jid>() else {
                emit_send_err(&evt_tx, &egui_ctx, chat_jid, temp_id, "Invalid chat JID".into());
                return;
            };
            let wants_tag_all = jid.is_group()
                && (mentioned_jids
                    .iter()
                    .any(|j| j == crate::model::MENTION_ALL_SENTINEL)
                    || crate::model::contains_mention_all_token(&text));
            mentioned_jids.retain(|j| j != crate::model::MENTION_ALL_SENTINEL);
            let mut expanded_text_for_sync = None;
            if wants_tag_all {
                let all_jids =
                    resolve_group_mention_all_targets(&client, &jid, &evt_tx, &egui_ctx).await;
                if !all_jids.is_empty() {
                    text = crate::model::expand_mention_all_text(&text, &all_jids);
                    expanded_text_for_sync = Some(text.clone());
                    for member_jid in all_jids {
                        if !mentioned_jids.contains(&member_jid) {
                            mentioned_jids.push(member_jid);
                        }
                    }
                }
            }
            let wa_msg = build_text_or_reply_message(
                text,
                reply_to,
                mentioned_jids,
                None,
                forwarding_score,
            );
            match send_message_with_retry(&client, jid, wa_msg).await {
                Ok(real_id) => {
                    if let Some(synced_text) = expanded_text_for_sync {
                        emit(
                            &evt_tx,
                            &egui_ctx,
                            BackendEvent::MessageTextSynced {
                                chat_jid: chat_jid.clone(),
                                temp_id: temp_id.clone(),
                                real_id: Some(real_id.clone()),
                                text: synced_text,
                            },
                        );
                    }
                    emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::MessageSendResult {
                            chat_jid,
                            temp_id,
                            real_id: Some(real_id),
                            error: None,
                        },
                    );
                }
                Err(e) => emit_send_err(&evt_tx, &egui_ctx, chat_jid, temp_id, e),
            }
        }
        UiCommand::SendFile {
            chat_jid,
            temp_id,
            path,
            caption,
            forwarding_score,
            view_once,
        } => {
            let res = send_file_inner(
                &client,
                &evt_tx,
                &egui_ctx,
                &chat_jid,
                &path,
                &caption,
                forwarding_score,
                view_once,
            )
            .await;
            match res {
                Ok((real_id, expanded_caption)) => {
                    if let Some(synced_text) = expanded_caption {
                        emit(
                            &evt_tx,
                            &egui_ctx,
                            BackendEvent::MessageTextSynced {
                                chat_jid: chat_jid.clone(),
                                temp_id: temp_id.clone(),
                                real_id: Some(real_id.clone()),
                                text: synced_text,
                            },
                        );
                    }
                    emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::MessageSendResult {
                            chat_jid,
                            temp_id,
                            real_id: Some(real_id),
                            error: None,
                        },
                    );
                }
                Err(e) => emit_send_err(&evt_tx, &egui_ctx, chat_jid, temp_id, e),
            }
        }
        UiCommand::SendSticker {
            chat_jid,
            temp_id,
            path,
            forwarding_score,
        } => {
            let res = send_sticker_inner(&client, &chat_jid, &path, forwarding_score).await;
            match res {
                Ok(real_id) => emit(
                    &evt_tx,
                    &egui_ctx,
                    BackendEvent::MessageSendResult {
                        chat_jid,
                        temp_id,
                        real_id: Some(real_id),
                        error: None,
                    },
                ),
                Err(e) => emit_send_err(&evt_tx, &egui_ctx, chat_jid, temp_id, e),
            }
        }
        UiCommand::DownloadMedia {
            chat_jid,
            msg_id,
            sender_jid,
            from_me,
            media,
            silent,
        } => {
            let target = MediaReuploadTarget {
                chat_jid: &chat_jid,
                msg_id: &msg_id,
                sender_jid: &sender_jid,
                from_me,
            };
            let res =
                download_media_inner(&client, &media_dir, &msg_id, &media, Some(target)).await;
            emit(
                &evt_tx,
                &egui_ctx,
                BackendEvent::MediaDownloaded {
                    chat_jid,
                    msg_id,
                    result: res,
                    silent,
                },
            );
        }
        UiCommand::FetchDocumentPreview {
            chat_jid,
            msg_id,
            sender_jid,
            from_me,
            media,
        } => {
            let target = MediaReuploadTarget {
                chat_jid: &chat_jid,
                msg_id: &msg_id,
                sender_jid: &sender_jid,
                from_me,
            };
            let res = download_media_bytes_inner(&client, &media, Some(target))
                .await
                .map(Arc::new);
            emit(
                &evt_tx,
                &egui_ctx,
                BackendEvent::DocumentPreviewReady {
                    chat_jid,
                    msg_id,
                    result: res,
                },
            );
        }
        UiCommand::DownloadSticker { sticker } => {
            let filehash = sticker.filehash.clone();
            let res = download_sticker_inner(&client, &stickers_dir, &sticker).await;
            emit(
                &evt_tx,
                &egui_ctx,
                BackendEvent::StickerDownloaded {
                    filehash,
                    result: res,
                },
            );
        }
        UiCommand::SyncFavoriteSticker {
            sticker,
            is_favorite,
        } => {
            match sync_favorite_sticker_inner(&client, &sticker, is_favorite).await {
                Ok(Some(updated)) => {
                    emit(&evt_tx, &egui_ctx, BackendEvent::StickerSynced(updated));
                }
                Ok(None) => {}
                Err(err) => {
                    warn!("Favorite sticker AppState sync failed: {err}");
                    emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::ToastError(format!(
                            "Favorite saved locally, but failed to sync to phone: {err}"
                        )),
                    );
                }
            }
        }
        UiCommand::SendReaction {
            chat_jid,
            msg_id,
            sender_jid,
            from_me,
            emoji,
        } => {
            let Ok(jid) = chat_jid.parse::<Jid>() else {
                return;
            };
            let mut key = wa::MessageKey::default();
            key.remote_jid = Some(chat_jid.clone());
            key.from_me = Some(from_me);
            key.id = Some(msg_id);
            if jid.is_group() && !sender_jid.is_empty() {
                key.participant = Some(sender_jid);
            }
            if let Err(e) = client.send_reaction_raw(jid, key, &emoji).await {
                emit(
                    &evt_tx,
                    &egui_ctx,
                    BackendEvent::ToastError(format!("Reaction failed: {e}")),
                );
            }
        }
        UiCommand::EditMessage {
            chat_jid,
            msg_id,
            new_text,
        } => {
            let res = edit_message_inner(&client, &chat_jid, &msg_id, &new_text).await;
            if let Err(e) = res {
                emit(
                    &evt_tx,
                    &egui_ctx,
                    BackendEvent::ToastError(format!("Edit failed: {e}")),
                );
            }
        }
        UiCommand::DeleteMessageForMe {
            chat_jid,
            msg_id,
            sender_jid,
            from_me,
            timestamp,
        } => {
            let res =
                delete_for_me_inner(&client, &chat_jid, &msg_id, &sender_jid, from_me, timestamp)
                    .await;
            match res {
                Ok(()) => emit(
                    &evt_tx,
                    &egui_ctx,
                    BackendEvent::MessageDeletedForMe { chat_jid, msg_id },
                ),
                Err(e) => emit(
                    &evt_tx,
                    &egui_ctx,
                    BackendEvent::ToastError(format!("Delete failed: {e}")),
                ),
            }
        }
        UiCommand::RevokeMessageForEveryone { chat_jid, msg_id } => {
            let Ok(jid) = chat_jid.parse::<Jid>() else {
                return;
            };
            match client
                .revoke_message_raw(jid, msg_id.clone(), RevokeType::Sender)
                .await
            {
                Ok(_) => emit(
                    &evt_tx,
                    &egui_ctx,
                    BackendEvent::MessageRevoked {
                        chat_jid,
                        target_msg_id: msg_id,
                    },
                ),
                Err(e) => emit(
                    &evt_tx,
                    &egui_ctx,
                    BackendEvent::ToastError(format!("Delete for everyone failed: {e}")),
                ),
            }
        }
        UiCommand::SyncPinChat {
            chat_jid,
            pinned,
            unpin_jids,
        } => {
            for old_jid in unpin_jids {
                if let Ok(jid) = old_jid.parse::<Jid>()
                    && let Err(e) = client.chat_actions().unpin_chat(&jid).await
                {
                    emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::ToastError(format!("Unpin sync failed: {e}")),
                    );
                }
            }
            if let Ok(jid) = chat_jid.parse::<Jid>() {
                let res = if pinned {
                    client.chat_actions().pin_chat(&jid).await
                } else {
                    client.chat_actions().unpin_chat(&jid).await
                };
                if let Err(e) = res {
                    emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::ToastError(format!("Pin sync failed: {e}")),
                    );
                }
            }
        }
        UiCommand::SyncMuteChat {
            chat_jid,
            muted,
            duration_secs,
        } => {
            if let Ok(jid) = chat_jid.parse::<Jid>() {
                let res = if muted {
                    if let Some(secs) = duration_secs.filter(|&s| s > 0) {
                        let end_ms = chrono::Utc::now()
                            .timestamp_millis()
                            .saturating_add(secs.saturating_mul(1000));
                        client.chat_actions().mute_chat_until(&jid, end_ms).await
                    } else {
                        client.chat_actions().mute_chat(&jid).await
                    }
                } else {
                    client.chat_actions().unmute_chat(&jid).await
                };
                if let Err(e) = res {
                    emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::ToastError(format!("Mute sync failed: {e}")),
                    );
                }
            }
        }
        UiCommand::SyncMarkRead {
            chat_jid,
            read_items,
            range,
        } => {
            if let Ok(jid) = chat_jid.parse::<Jid>() {
                if let Err(e) = send_read_receipts_for_chat(&client, &jid, &read_items).await {
                    warn!("Read receipt send failed for {}: {e}", chat_jid);
                }
                let sync_range = build_sync_message_range(&jid, range);
                if let Err(e) = client
                    .chat_actions()
                    .mark_chat_as_read(&jid, true, sync_range)
                    .await
                {
                    warn!("Mark-chat-as-read app state sync failed for {}: {e}", chat_jid);
                }
            }
        }
        UiCommand::SyncMarkReadState {
            chat_jid,
            read,
            read_items,
            range,
        } => {
            if let Ok(jid) = chat_jid.parse::<Jid>() {
                if read
                    && let Err(e) = send_read_receipts_for_chat(&client, &jid, &read_items).await
                {
                    warn!("Read receipt send failed for {}: {e}", chat_jid);
                }
                let sync_range = build_sync_message_range(&jid, range);
                if let Err(e) = client
                    .chat_actions()
                    .mark_chat_as_read(&jid, read, sync_range)
                    .await
                {
                    emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::ToastError(format!("Read state sync failed: {e}")),
                    );
                }
            }
        }
        UiCommand::SyncArchiveChat {
            chat_jid,
            archived,
            range,
        } => {
            if let Ok(jid) = chat_jid.parse::<Jid>() {
                let sync_range = build_sync_message_range(&jid, range);
                let res = if archived {
                    client.chat_actions().archive_chat(&jid, sync_range).await
                } else {
                    client.chat_actions().unarchive_chat(&jid, sync_range).await
                };
                if let Err(e) = res {
                    emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::ToastError(format!("Archive sync failed: {e}")),
                    );
                }
            }
        }
        UiCommand::SyncStarMessage {
            chat_jid,
            msg_id,
            sender_jid,
            from_me,
            starred,
        } => {
            let res = star_message_inner(&client, &chat_jid, &msg_id, &sender_jid, from_me, starred)
                .await;
            if let Err(e) = res {
                emit(
                    &evt_tx,
                    &egui_ctx,
                    BackendEvent::ToastError(format!("Star sync failed: {e}")),
                );
            }
        }
        UiCommand::SyncClearChat { chat_jid, range } => {
            if let Ok(jid) = chat_jid.parse::<Jid>() {
                let sync_range = build_sync_message_range(&jid, range);
                match client
                    .chat_actions()
                    .clear_chat_with_options(&jid, Default::default(), sync_range)
                    .await
                {
                    Ok(()) => emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::ToastInfo("Chat messages cleared".to_string()),
                    ),
                    Err(e) => emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::ToastError(format!("Clear chat failed: {e}")),
                    ),
                }
            }
        }
        UiCommand::SyncDeleteChat { chat_jid, range } => {
            if let Ok(jid) = chat_jid.parse::<Jid>() {
                let sync_range = build_sync_message_range(&jid, range);
                match client
                    .chat_actions()
                    .delete_chat(&jid, false, sync_range)
                    .await
                {
                    Ok(()) => emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::ToastInfo("Conversation deleted".to_string()),
                    ),
                    Err(e) => emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::ToastError(format!("Delete chat failed: {e}")),
                    ),
                }
            }
        }
        UiCommand::SetContactBlocked { chat_jid, blocked } => {
            if let Ok(jid) = chat_jid.parse::<Jid>() {
                let res = if blocked {
                    client.blocking().block(&jid).await
                } else {
                    client.blocking().unblock(&jid).await
                };
                match res {
                    Ok(()) => {
                        emit(
                            &evt_tx,
                            &egui_ctx,
                            BackendEvent::ContactBlockChanged { chat_jid, blocked },
                        );
                        emit(
                            &evt_tx,
                            &egui_ctx,
                            BackendEvent::ToastInfo(if blocked {
                                "Contact blocked".to_string()
                            } else {
                                "Contact unblocked".to_string()
                            }),
                        );
                    }
                    Err(e) => emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::ToastError(format!("Block update failed: {e}")),
                    ),
                }
            }
        }
        UiCommand::LeaveGroup { chat_jid } => {
            if let Ok(jid) = chat_jid.parse::<Jid>() {
                match client.groups().leave(jid).await {
                    Ok(()) => {
                        emit(
                            &evt_tx,
                            &egui_ctx,
                            BackendEvent::ToastInfo("Left group".to_string()),
                        );
                    }
                    Err(e) => emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::ToastError(format!("Leave group failed: {e}")),
                    ),
                }
            }
        }
        UiCommand::FetchChatProfile { chat_jid, is_group } => {
            let result = fetch_chat_profile_inner(&client, &chat_jid, is_group).await;
            emit(
                &evt_tx,
                &egui_ctx,
                BackendEvent::ChatProfileLoaded { chat_jid, result },
            );
        }
        UiCommand::JoinGroupInvite { code } => {
            match client.groups().join_with_invite_code(&code).await {
                Ok(res) => {
                    let pending_approval =
                        matches!(res, whatsapp_rust::wacore::iq::groups::JoinGroupResult::PendingApproval(_));
                    let jid = res.group_jid().to_non_ad_string();
                    let note = if pending_approval {
                        "Join request submitted (waiting for admin approval)".to_string()
                    } else {
                        "Joined WhatsApp group".to_string()
                    };
                    emit(&evt_tx, &egui_ctx, BackendEvent::ToastInfo(note));
                    emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::GroupJoined {
                            jid,
                            pending_approval,
                        },
                    );
                }
                Err(e) => emit(
                    &evt_tx,
                    &egui_ctx,
                    BackendEvent::ToastError(format!("Group invite failed: {e}")),
                ),
            }
        }
        UiCommand::ResyncAppState {
            full_snapshot,
            silent,
        } => {
            if full_snapshot {
                emit(&evt_tx, &egui_ctx, BackendEvent::AppStateSnapshotStarted);
            }
            let mode = if full_snapshot {
                AppStateResyncMode::Snapshot
            } else {
                AppStateResyncMode::Incremental
            };
            let res = client
                .resync_app_state(
                    [
                        WAPatchName::CriticalBlock,
                        WAPatchName::CriticalUnblockLow,
                        WAPatchName::RegularLow,
                        WAPatchName::RegularHigh,
                        WAPatchName::Regular,
                    ],
                    mode,
                )
                .await;
            match res {
                Ok(report) => {
                    if let Some(s) = store_weak.upgrade() {
                        emit_authoritative_lid_mappings(&s, &evt_tx, &egui_ctx).await;
                    }
                    let contacts_ok =
                        full_snapshot && report.synced.contains(&WAPatchName::CriticalUnblockLow);
                    let chat_flags_ok = full_snapshot
                        && report.synced.contains(&WAPatchName::RegularLow)
                        && report.synced.contains(&WAPatchName::RegularHigh);
                    let retryable_count = report.retryable.len() + report.skipped.len();
                    let flags_snapshot_complete = chat_flags_ok;
                    let note = if !full_snapshot || silent {
                        String::new()
                    } else if report.all_synced() {
                        "Synced contacts, pinned chats, and stickers from phone".to_string()
                    } else {
                        format!(
                            "Partial sync completed ({} synced, {} retryable)",
                            report.synced.len(),
                            retryable_count
                        )
                    };
                    emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::AppStateSyncFinished {
                            contacts_synced: contacts_ok,
                            chat_flags_synced: chat_flags_ok,
                            note,
                            retryable_count,
                            flags_snapshot_complete,
                        },
                    );
                }
                Err(e) => {
                    if full_snapshot && !silent {
                        emit(
                            &evt_tx,
                            &egui_ctx,
                            BackendEvent::ToastError(format!("Phone sync failed: {e}")),
                        );
                    } else {
                        warn!("Background AppState sync failed: {e}");
                    }
                    emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::AppStateSyncFinished {
                            contacts_synced: false,
                            chat_flags_synced: false,
                            note: String::new(),
                            retryable_count: 1,
                            flags_snapshot_complete: false,
                        },
                    );
                }
            }
        }
        UiCommand::FetchChatHistory {
            chat_jid,
            oldest_msg_id,
            oldest_from_me,
            oldest_timestamp,
            count,
        } => {
            match chat_jid.parse::<Jid>() {
                Ok(jid) => {
                    let ts_ms = if oldest_timestamp > 10_000_000_000 {
                        oldest_timestamp
                    } else {
                        oldest_timestamp.saturating_mul(1000)
                    };
                    match client
                        .fetch_message_history(
                            &jid,
                            &oldest_msg_id,
                            oldest_from_me,
                            ts_ms,
                            count.clamp(10, 100),
                        )
                        .await
                    {
                        Ok(session_id) => {
                            emit(
                                &evt_tx,
                                &egui_ctx,
                                BackendEvent::HistoryFetchRequested {
                                    chat_jid,
                                    session_id: Some(session_id),
                                    error: None,
                                },
                            );
                        }
                        Err(e) => {
                            emit(
                                &evt_tx,
                                &egui_ctx,
                                BackendEvent::HistoryFetchRequested {
                                    chat_jid,
                                    session_id: None,
                                    error: Some(e.to_string()),
                                },
                            );
                        }
                    }
                }
                Err(e) => {
                    emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::HistoryFetchRequested {
                            chat_jid,
                            session_id: None,
                            error: Some(format!("Invalid chat address: {e}")),
                        },
                    );
                }
            }
        }
        UiCommand::SyncAllGroups => {
            match client.groups().list_participating().await {
                Ok(overviews) => {
                    let mut group_subjects = Vec::new();
                    let mut community_parent_jids = Vec::new();
                    let mut communities = Vec::new();
                    let mut subgroup_links = Vec::new();
                    for g in overviews {
                        let jid = g.id.to_non_ad_string();
                        if jid.is_empty() || jid == "status@broadcast" {
                            continue;
                        }
                        if g.is_parent_group() {
                            community_parent_jids.push(jid.clone());
                            communities.push(CommunitySummary {
                                jid,
                                name: g
                                    .subject
                                    .as_deref()
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                    .unwrap_or("Community")
                                    .to_string(),
                                description: None,
                                participant_count: g.participant_count,
                                subgroups: Vec::new(),
                                subgroups_loaded: false,
                            });
                            continue;
                        }
                        if let GroupHierarchy::Subgroup { parent, kind } = &g.hierarchy {
                            subgroup_links.push((
                                jid.clone(),
                                parent.to_non_ad_string(),
                                map_subgroup_kind(*kind),
                                g.subject.clone(),
                                g.participant_count,
                            ));
                        }
                        if let Some(subj) = g
                            .subject
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            group_subjects.push((jid, subj.to_string()));
                        }
                    }
                    emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::GroupsMetadataSynced {
                            group_subjects,
                            community_parent_jids,
                        },
                    );
                    if !communities.is_empty() || !subgroup_links.is_empty() {
                        emit(
                            &evt_tx,
                            &egui_ctx,
                            BackendEvent::CommunitiesSynced {
                                communities,
                                subgroup_links,
                            },
                        );
                    }
                }
                Err(e) => {
                    warn!("list_participating groups sync failed: {e}");
                }
            }
        }
        UiCommand::SendChatState { chat_jid, activity } => {
            if let Ok(jid) = chat_jid.parse::<Jid>() {
                let act = match activity {
                    TypingActivity::Typing => ChatActivity::Typing,
                    TypingActivity::RecordingAudio => ChatActivity::RecordingAudio,
                    TypingActivity::Idle => ChatActivity::Idle,
                };
                let _ = client.chatstate().send(&jid, act).await;
            }
        }
        UiCommand::SubscribePresence { chat_jid } => {
            if let Ok(jid) = chat_jid.parse::<Jid>()
                && !jid.is_group()
            {
                let _ = client.presence().subscribe(jid).await;
            }
        }
        UiCommand::SetOwnPresence { available } => {
            let _ = if available {
                client.presence().set_available().await
            } else {
                client.presence().set_unavailable().await
            };
        }
        UiCommand::MarkMediaPlayed {
            chat_jid,
            msg_id,
            sender_jid,
        } => {
            if let Ok(jid) = chat_jid.parse::<Jid>()
                && !msg_id.is_empty()
            {
                let sender_opt = if jid.is_group() {
                    sender_jid.and_then(|s| s.parse::<Jid>().ok())
                } else {
                    None
                };
                let _ = client
                    .mark_as_played(&jid, sender_opt.as_ref(), &[msg_id.as_str()])
                    .await;
            }
        }
        UiCommand::OpenViewOnceMedia {
            chat_jid,
            msg_id,
            sender_jid,
            media,
        } => {
            let kind = media.kind;
            let res: Result<PathBuf, String> = async {
                let s_jid = sender_jid.as_deref().unwrap_or("");
                let target = MediaReuploadTarget {
                    chat_jid: &chat_jid,
                    msg_id: &msg_id,
                    sender_jid: s_jid,
                    from_me: false,
                };
                let bytes = download_media_bytes_inner(&client, &media, Some(target)).await?;
                let safe_id: String = msg_id
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                    .collect();
                let ext = Path::new(&media.filename)
                    .extension()
                    .and_then(|e| e.to_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(match kind {
                        MediaKind::Image => "jpg",
                        MediaKind::Video => "mp4",
                        MediaKind::Audio => "ogg",
                        _ => "bin",
                    });
                let vo_path = media_dir.join(format!(
                    "vo_{}_{}.{}",
                    safe_id,
                    chrono::Utc::now().timestamp_micros(),
                    ext
                ));
                let vo_clone = vo_path.clone();
                let dir_clone = media_dir.clone();
                tokio::task::spawn_blocking(move || -> Result<(), String> {
                    std::fs::create_dir_all(&dir_clone)
                        .map_err(|e| format!("Create media dir failed: {e}"))?;
                    atomic_write_bytes(&vo_clone, &bytes)
                        .map_err(|e| format!("Write temp media failed: {e}"))
                })
                .await
                .map_err(|e| format!("Write task failed: {e}"))??;
                if let Ok(jid) = chat_jid.parse::<Jid>()
                    && !msg_id.is_empty()
                {
                    let sender_opt = if jid.is_group() {
                        sender_jid.and_then(|s| s.parse::<Jid>().ok())
                    } else {
                        None
                    };
                    let _ = client
                        .mark_as_played(&jid, sender_opt.as_ref(), &[msg_id.as_str()])
                        .await;
                }
                Ok(vo_path)
            }
            .await;
            match res {
                Ok(path) => emit(
                    &evt_tx,
                    &egui_ctx,
                    BackendEvent::ViewOnceMediaReady {
                        chat_jid,
                        msg_id,
                        kind,
                        temp_path: Some(path),
                        error: None,
                    },
                ),
                Err(err) => emit(
                    &evt_tx,
                    &egui_ctx,
                    BackendEvent::ViewOnceMediaReady {
                        chat_jid,
                        msg_id,
                        kind,
                        temp_path: None,
                        error: Some(err),
                    },
                ),
            }
        }
        UiCommand::CreatePoll {
            chat_jid,
            temp_id,
            question,
            options,
            allow_multiple,
        } => {
            let Ok(jid) = chat_jid.parse::<Jid>() else {
                emit_send_err(&evt_tx, &egui_ctx, chat_jid, temp_id, "Invalid chat JID".into());
                return;
            };
            let sel_count = if allow_multiple {
                options.len().max(1) as u32
            } else {
                1
            };
            match client.polls().create(jid, &question, &options, sel_count).await {
                Ok(created) => {
                    let real_id = created.send_result().message_id.to_string();
                    let creator_jid = created.creator().to_non_ad_string();
                    let message_secret = created.secret().as_bytes().to_vec();
                    {
                        let mut guard = call_runtime.lock().await;
                        guard.insert_poll_secret(
                            real_id.clone(),
                            (options, message_secret.clone(), creator_jid.clone()),
                        );
                    }
                    emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::MessageSendResult {
                            chat_jid: chat_jid.clone(),
                            temp_id,
                            real_id: Some(real_id.clone()),
                            error: None,
                        },
                    );
                    emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::PollCreatedMeta {
                            chat_jid,
                            msg_id: real_id,
                            creator_jid,
                            message_secret,
                        },
                    );
                }
                Err(e) => emit_send_err(&evt_tx, &egui_ctx, chat_jid, temp_id, e.to_string()),
            }
        }
        UiCommand::VotePoll {
            chat_jid,
            poll_msg_id,
            creator_jid,
            message_secret,
            selected_options,
        } => {
            let Ok(jid) = chat_jid.parse::<Jid>() else {
                emit(&evt_tx, &egui_ctx, BackendEvent::ToastError("Invalid chat JID".into()));
                return;
            };
            let creator_res = creator_jid.parse::<Jid>().or_else(|_| {
                client
                    .pn()
                    .map(|j| j.to_non_ad())
                    .ok_or_else(|| "Missing poll creator".to_string())
            });
            let Ok(creator) = creator_res else {
                emit(
                    &evt_tx,
                    &egui_ctx,
                    BackendEvent::ToastError("Missing poll creator identity".into()),
                );
                return;
            };
            match client
                .polls()
                .vote_raw(jid, &poll_msg_id, &creator, &message_secret, &selected_options)
                .await
            {
                Ok(_) => {
                    let voter_jid = client
                        .pn()
                        .map(|j| j.to_non_ad_string())
                        .or_else(|| client.lid().map(|j| j.to_non_ad_string()))
                        .unwrap_or_default();
                    if !voter_jid.is_empty() {
                        emit(
                            &evt_tx,
                            &egui_ctx,
                            BackendEvent::PollVoteUpdated {
                                chat_jid,
                                poll_msg_id,
                                voter_jid,
                                selected_options,
                            },
                        );
                    }
                }
                Err(e) => emit(
                    &evt_tx,
                    &egui_ctx,
                    BackendEvent::ToastError(format!("Vote failed: {e}")),
                ),
            }
        }
        UiCommand::SendContacts {
            chat_jid,
            temp_id,
            contacts,
        } => {
            let Ok(jid) = chat_jid.parse::<Jid>() else {
                emit_send_err(&evt_tx, &egui_ctx, chat_jid, temp_id, "Invalid chat JID".into());
                return;
            };
            let own_pn = client.pn().map(|j| j.to_non_ad_string());
            let mut built_contacts = Vec::with_capacity(contacts.len());
            for (display_name, phone) in contacts {
                let (vcard, parsed) =
                    build_whatsapp_vcard(&display_name, &phone, own_pn.as_deref());
                let mut c = wa::message::ContactMessage::default();
                c.display_name = Some(parsed.display_name);
                c.vcard = Some(vcard);
                built_contacts.push(c);
            }
            if built_contacts.is_empty() {
                emit_send_err(
                    &evt_tx,
                    &egui_ctx,
                    chat_jid,
                    temp_id,
                    "No contacts to send".into(),
                );
                return;
            }
            let mut msg = wa::Message::default();
            if built_contacts.len() == 1 {
                if let Some(c) = built_contacts.into_iter().next() {
                    msg.contact_message = MessageField::some(c);
                }
            } else {
                let first_name = built_contacts[0]
                    .display_name
                    .as_deref()
                    .unwrap_or("Contacts");
                let rest = built_contacts.len() - 1;
                let mut ca = wa::message::ContactsArrayMessage::default();
                ca.display_name = Some(format!("{first_name} and {rest} others"));
                ca.contacts = built_contacts;
                msg.contacts_array_message = MessageField::some(ca);
            }
            match send_message_with_retry(&client, jid, msg).await {
                Ok(real_id) => emit(
                    &evt_tx,
                    &egui_ctx,
                    BackendEvent::MessageSendResult {
                        chat_jid,
                        temp_id,
                        real_id: Some(real_id),
                        error: None,
                    },
                ),
                Err(e) => emit_send_err(&evt_tx, &egui_ctx, chat_jid, temp_id, e),
            }
        }
        UiCommand::SendVoiceNote {
            chat_jid,
            temp_id,
            ogg_bytes,
            duration_secs,
            waveform,
            reply_to,
            view_once,
        } => {
            let Ok(jid) = chat_jid.parse::<Jid>() else {
                emit_send_err(&evt_tx, &egui_ctx, chat_jid, temp_id, "Invalid chat JID".into());
                return;
            };
            match client
                .upload(ogg_bytes, MediaType::Audio, UploadOptions::default())
                .await
            {
                Ok(uploaded) => {
                    let mut aud = wa::message::AudioMessage::default();
                    aud.url = Some(uploaded.url);
                    aud.direct_path = Some(uploaded.direct_path);
                    aud.media_key = Some(uploaded.media_key.to_vec());
                    aud.file_enc_sha256 = Some(uploaded.file_enc_sha256.to_vec());
                    aud.file_sha256 = Some(uploaded.file_sha256.to_vec());
                    aud.file_length = Some(uploaded.file_length);
                    aud.media_key_timestamp = Some(uploaded.media_key_timestamp);
                    aud.mimetype = Some("audio/ogg; codecs=opus".to_string());
                    aud.seconds = Some(duration_secs);
                    aud.ptt = Some(true);
                    aud.waveform = Some(waveform);
                    if view_once {
                        aud.view_once = Some(true);
                    }
                    if let Some(r) = reply_to {
                        let mut ctx = wa::ContextInfo::default();
                        ctx.stanza_id = Some(r.msg_id);
                        if !r.sender_jid.is_empty() {
                            ctx.participant = Some(r.sender_jid);
                        }
                        if let Some(remote) = r.remote_chat_jid.filter(|s| !s.is_empty()) {
                            ctx.remote_jid = Some(remote);
                        }
                        ctx.quoted_message = MessageField::some(wa::Message::text(r.text));
                        aud.context_info = MessageField::some(ctx);
                    }
                    let mut msg = wa::Message::default();
                    msg.audio_message = MessageField::some(aud);
                    if view_once {
                        msg = wrap_outgoing_view_once(msg, true);
                    }
                    match send_message_with_retry(&client, jid, msg).await {
                        Ok(real_id) => emit(
                            &evt_tx,
                            &egui_ctx,
                            BackendEvent::MessageSendResult {
                                chat_jid,
                                temp_id,
                                real_id: Some(real_id),
                                error: None,
                            },
                        ),
                        Err(e) => emit_send_err(&evt_tx, &egui_ctx, chat_jid, temp_id, e),
                    }
                }
                Err(e) => emit_send_err(
                    &evt_tx,
                    &egui_ctx,
                    chat_jid,
                    temp_id,
                    format!("Voice upload failed: {e}"),
                ),
            }
        }
        UiCommand::FetchGroupInviteLink { chat_jid } => {
            let result = match chat_jid.parse::<Jid>() {
                Ok(jid) => client
                    .groups()
                    .get_invite_link(jid, false)
                    .await
                    .map_err(|e| format!("Failed to get invite link: {e}")),
                Err(e) => Err(format!("Invalid group address: {e}")),
            };
            emit(
                &evt_tx,
                &egui_ctx,
                BackendEvent::GroupInviteLink { chat_jid, result },
            );
        }
        UiCommand::UpdateGroupSubject { chat_jid, subject } => {
            let res: Result<(), String> = async {
                let jid: Jid = chat_jid
                    .parse()
                    .map_err(|e| format!("Invalid group address: {e}"))?;
                let subj = GroupSubject::new(subject.trim().to_string())
                    .map_err(|e| format!("Invalid group name: {e}"))?;
                client
                    .groups()
                    .set_subject(jid, subj)
                    .await
                    .map_err(|e| format!("Group name update failed: {e}"))
            }
            .await;
            match res {
                Ok(()) => {
                    emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::ToastInfo("Group name updated".to_string()),
                    );
                    let prof = fetch_chat_profile_inner(&client, &chat_jid, true).await;
                    emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::ChatProfileLoaded {
                            chat_jid,
                            result: prof,
                        },
                    );
                }
                Err(e) => emit(&evt_tx, &egui_ctx, BackendEvent::ToastError(e)),
            }
        }
        UiCommand::UpdateGroupDescription {
            chat_jid,
            description,
        } => {
            let res: Result<(), String> = async {
                let jid: Jid = chat_jid
                    .parse()
                    .map_err(|e| format!("Invalid group address: {e}"))?;
                let desc = match description.map(|d| d.trim().to_string()).filter(|d| !d.is_empty()) {
                    Some(d) => Some(
                        GroupDescription::new(d)
                            .map_err(|e| format!("Invalid group description: {e}"))?,
                    ),
                    None => None,
                };
                client
                    .groups()
                    .set_description(jid, desc, PreviousDescription::Resolve)
                    .await
                    .map_err(|e| format!("Group description update failed: {e}"))
            }
            .await;
            match res {
                Ok(()) => {
                    emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::ToastInfo("Group description updated".to_string()),
                    );
                    let prof = fetch_chat_profile_inner(&client, &chat_jid, true).await;
                    emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::ChatProfileLoaded {
                            chat_jid,
                            result: prof,
                        },
                    );
                }
                Err(e) => emit(&evt_tx, &egui_ctx, BackendEvent::ToastError(e)),
            }
        }
        UiCommand::UpdateOwnProfileName { name } => {
            let trimmed = name.trim().to_string();
            match client.profile().set_push_name(&trimmed).await {
                Ok(_) => {
                    emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::PushNameUpdated {
                            jid: String::new(),
                            name: trimmed,
                        },
                    );
                    emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::ToastInfo("Display name updated".to_string()),
                    );
                }
                Err(e) => emit(
                    &evt_tx,
                    &egui_ctx,
                    BackendEvent::ToastError(format!("Name update failed: {e}")),
                ),
            }
        }
        UiCommand::UpdateOwnAbout { about } => {
            let trimmed = about.trim().to_string();
            let res = if trimmed.is_empty() {
                client.profile().clear_text_status().await
            } else {
                client
                    .profile()
                    .set_text_status(&trimmed, None, TextStatusExpiry::Never)
                    .await
            };
            match res {
                Ok(()) => {
                    emit(&evt_tx, &egui_ctx, BackendEvent::OwnAboutUpdated(trimmed));
                    emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::ToastInfo("About status updated".to_string()),
                    );
                }
                Err(e) => emit(
                    &evt_tx,
                    &egui_ctx,
                    BackendEvent::ToastError(format!("About update failed: {e}")),
                ),
            }
        }
        UiCommand::UpdateOwnAvatar { path } => {
            let path_c = path.clone();
            let jpeg_res = tokio::task::spawn_blocking(move || prepare_avatar_jpeg(&path_c))
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| r);
            match jpeg_res {
                Ok(jpeg_bytes) => match client.profile().set_profile_picture(jpeg_bytes).await {
                    Ok(_) => {
                        if let Some(pn) = client.pn() {
                            let jid_str = pn.to_non_ad_string();
                            let outcome = fetch_avatar_inner(
                                &client,
                                &avatar_http,
                                &avatar_sem,
                                &avatars_dir,
                                &jid_str,
                                None,
                                false,
                                true,
                            )
                            .await;
                            emit(
                                &evt_tx,
                                &egui_ctx,
                                BackendEvent::AvatarLoaded {
                                    jid: jid_str,
                                    outcome,
                                },
                            );
                        }
                        emit(
                            &evt_tx,
                            &egui_ctx,
                            BackendEvent::ToastInfo("Profile photo updated".to_string()),
                        );
                    }
                    Err(e) => emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::ToastError(format!("Photo upload failed: {e}")),
                    ),
                },
                Err(e) => emit(
                    &evt_tx,
                    &egui_ctx,
                    BackendEvent::ToastError(format!("Image error: {e}")),
                ),
            }
        }
        UiCommand::RemoveOwnAvatar => match client.profile().remove_profile_picture().await {
            Ok(_) => {
                if let Some(pn) = client.pn() {
                    let jid_str = pn.to_non_ad_string();
                    let cached = avatars_dir.join(format!("{}.img", safe_jid_filename(&jid_str)));
                    let _ = std::fs::remove_file(cached);
                    emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::AvatarLoaded {
                            jid: jid_str,
                            outcome: AvatarFetchOutcome::NotFound,
                        },
                    );
                }
                emit(
                    &evt_tx,
                    &egui_ctx,
                    BackendEvent::ToastInfo("Profile photo removed".to_string()),
                );
            }
            Err(e) => emit(
                &evt_tx,
                &egui_ctx,
                BackendEvent::ToastError(format!("Remove photo failed: {e}")),
            ),
        },
        UiCommand::FetchAvatar {
            jid,
            fallback_jid,
            is_group,
            force,
        } => {
            let outcome = fetch_avatar_inner(
                &client,
                &avatar_http,
                &avatar_sem,
                &avatars_dir,
                &jid,
                fallback_jid.as_deref(),
                is_group,
                force,
            )
            .await;
            emit(
                &evt_tx,
                &egui_ctx,
                BackendEvent::AvatarLoaded { jid, outcome },
            );
        }
        UiCommand::FetchFullAvatar {
            jid,
            fallback_jid,
            is_group,
        } => {
            let path = fetch_full_avatar_inner(
                &client,
                &avatar_http,
                &avatar_sem,
                &avatars_dir,
                &jid,
                fallback_jid.as_deref(),
                is_group,
            )
            .await;
            emit(
                &evt_tx,
                &egui_ctx,
                BackendEvent::FullAvatarLoaded { jid, path },
            );
        }
        UiCommand::RequestPairCode { phone_number } => {
            let digits: String = phone_number
                .chars()
                .filter(|c| c.is_ascii_digit())
                .collect();
            if digits.len() < 6 {
                emit(
                    &evt_tx,
                    &egui_ctx,
                    BackendEvent::ToastError("Invalid phone number for pairing".to_string()),
                );
                return;
            }
            if let Err(e) = client
                .pair_with_code(PairCodeOptions {
                    phone_number: digits,
                    ..Default::default()
                })
                .await
            {
                emit(
                    &evt_tx,
                    &egui_ctx,
                    BackendEvent::ToastError(format!("Pair code failed: {e}")),
                );
            }
        }
        UiCommand::StartCall { peer_jid, is_video } => {
            {
                let mut guard = call_runtime.lock().await;
                if guard.active_call.is_some() || guard.call_starting {
                    emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::ToastError("A call is already in progress.".to_string()),
                    );
                    return;
                }
                guard.call_starting = true;
            }
            let Ok(jid) = peer_jid.parse::<Jid>() else {
                call_runtime.lock().await.call_starting = false;
                let err_msg = "Invalid contact address for call.".to_string();
                emit(
                    &evt_tx,
                    &egui_ctx,
                    BackendEvent::CallEnded {
                        call_id: String::new(),
                        peer_jid: peer_jid.clone(),
                        reason: err_msg.clone(),
                        duration_secs: None,
                    },
                );
                emit(&evt_tx, &egui_ctx, BackendEvent::ToastError(err_msg));
                return;
            };
            let is_group = jid.is_group();
            let remote_targets = if is_group {
                match resolve_group_call_targets(&client, &jid).await {
                    Ok(t) => Some(t),
                    Err(err_msg) => {
                        call_runtime.lock().await.call_starting = false;
                        emit(
                            &evt_tx,
                            &egui_ctx,
                            BackendEvent::CallEnded {
                                call_id: String::new(),
                                peer_jid: peer_jid.clone(),
                                reason: err_msg.clone(),
                                duration_secs: None,
                            },
                        );
                        emit(&evt_tx, &egui_ctx, BackendEvent::ToastError(err_msg));
                        return;
                    }
                }
            } else {
                None
            };
            let ctx_opt = egui_ctx.lock().ok().and_then(|g| g.clone());
            let Ok((bridge, vbridge)) = tokio::task::spawn_blocking(move || {
                let bridge = CallAudioBridge::start();
                let vbridge = is_video.then(|| CallVideoBridge::start(ctx_opt, true));
                (bridge, vbridge)
            })
            .await
            else {
                call_runtime.lock().await.call_starting = false;
                return;
            };
            let mic_level = Arc::clone(&bridge.mic_level);
            let remote_level = Arc::clone(&bridge.remote_level);
            let has_mic = bridge.has_mic;
            let has_speaker = bridge.has_speaker;
            let has_camera = vbridge.as_ref().is_some_and(|v| v.has_camera);
            let local_video = vbridge.as_ref().map(|v| Arc::clone(&v.local_frame));
            let remote_videos = vbridge.as_ref().map(|v| Arc::clone(&v.remote_frames));

            let voip = client.voip();
            let start_res = if let Some(ref targets) = remote_targets {
                let mut builder = voip
                    .group_call(targets)
                    .group(jid.to_non_ad())
                    .audio_opus(bridge.mic_source(), bridge.speaker_sink());
                if let Some(ref vb) = vbridge {
                    builder = builder.video(vb.video_source(), vb.video_sink());
                }
                builder.start().await
            } else {
                let mut builder = voip
                    .call(&jid)
                    .audio_opus(bridge.mic_source(), bridge.speaker_sink());
                if let Some(ref vb) = vbridge {
                    builder = builder.video(vb.video_source(), vb.video_sink());
                }
                builder.start().await
            };

            match start_res {
                Ok(handle) => {
                    let call_id = handle.call_id().to_string();
                    let events = handle.take_events();
                    {
                        let mut guard = call_runtime.lock().await;
                        guard.call_starting = false;
                        guard.active_call = Some(ActiveBackendCall {
                            call_id: call_id.clone(),
                            peer_jid: peer_jid.clone(),
                            handle,
                            audio: bridge,
                            video: vbridge,
                            connected_at: None,
                        });
                    }
                    emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::CallStarted {
                            call_id: call_id.clone(),
                            peer_jid: peer_jid.clone(),
                            outgoing: true,
                            is_video,
                            is_group,
                            has_mic,
                            has_speaker,
                            has_camera,
                            mic_level,
                            remote_level,
                            local_video,
                            remote_videos,
                        },
                    );
                    if let Some(ev) = events {
                        spawn_call_events_watcher(
                            call_id,
                            peer_jid,
                            ev,
                            call_runtime.clone(),
                            client.clone(),
                            evt_tx.clone(),
                            egui_ctx.clone(),
                        );
                    }
                }
                Err(err) => {
                    call_runtime.lock().await.call_starting = false;
                    drop_call_bridges(bridge, vbridge).await;
                    let err_msg = format!("Could not start call: {err}");
                    emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::CallEnded {
                            call_id: String::new(),
                            peer_jid: peer_jid.clone(),
                            reason: err_msg.clone(),
                            duration_secs: None,
                        },
                    );
                    emit(&evt_tx, &egui_ctx, BackendEvent::ToastError(err_msg));
                }
            }
        }
        UiCommand::AcceptIncomingCall {
            call_id,
            with_video,
        } => {
            let incoming = {
                let mut guard = call_runtime.lock().await;
                if guard.active_call.is_some() || guard.call_starting {
                    emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::ToastError("Another call is already active.".to_string()),
                    );
                    return;
                }
                let inc = guard.pending_offers.remove(&call_id).map(|(o, _)| o);
                if inc.is_some() {
                    guard.call_starting = true;
                }
                inc
            };
            let Some(incoming) = incoming else {
                emit(
                    &evt_tx,
                    &egui_ctx,
                    BackendEvent::CallEnded {
                        call_id,
                        peer_jid: String::new(),
                        reason: "Call already ended".to_string(),
                        duration_secs: None,
                    },
                );
                return;
            };
            let is_group = incoming.group.is_some()
                || matches!(
                    incoming.action,
                    CallAction::Offer {
                        group_jid: Some(_),
                        ..
                    }
                );
            let target_jid = extract_incoming_call_target_jid(&incoming);
            let peer_jid =
                resolve_chat_jid_with_client(&client, target_jid, &evt_tx, &egui_ctx).await;
            let ctx_opt = egui_ctx.lock().ok().and_then(|g| g.clone());
            let Ok((bridge, vbridge)) = tokio::task::spawn_blocking(move || {
                let bridge = CallAudioBridge::start();
                let vbridge = with_video.then(|| CallVideoBridge::start(ctx_opt, true));
                (bridge, vbridge)
            })
            .await
            else {
                call_runtime.lock().await.call_starting = false;
                return;
            };
            let mic_level = Arc::clone(&bridge.mic_level);
            let remote_level = Arc::clone(&bridge.remote_level);
            let has_mic = bridge.has_mic;
            let has_speaker = bridge.has_speaker;
            let has_camera = vbridge.as_ref().is_some_and(|v| v.has_camera);
            let local_video = vbridge.as_ref().map(|v| Arc::clone(&v.local_frame));
            let remote_videos = vbridge.as_ref().map(|v| Arc::clone(&v.remote_frames));

            let voip = client.voip();
            let mut accept_builder = voip
                .accept(&incoming)
                .audio_opus(bridge.mic_source(), bridge.speaker_sink());
            if let Some(ref vb) = vbridge {
                accept_builder = accept_builder.video(vb.video_source(), vb.video_sink());
            }
            match accept_builder.start().await {
                Ok(handle) => {
                    let events = handle.take_events();
                    {
                        let mut guard = call_runtime.lock().await;
                        guard.call_starting = false;
                        guard.active_call = Some(ActiveBackendCall {
                            call_id: call_id.clone(),
                            peer_jid: peer_jid.clone(),
                            handle,
                            audio: bridge,
                            video: vbridge,
                            connected_at: None,
                        });
                    }
                    emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::CallStarted {
                            call_id: call_id.clone(),
                            peer_jid: peer_jid.clone(),
                            outgoing: false,
                            is_video: with_video,
                            is_group,
                            has_mic,
                            has_speaker,
                            has_camera,
                            mic_level,
                            remote_level,
                            local_video,
                            remote_videos,
                        },
                    );
                    if let Some(ev) = events {
                        spawn_call_events_watcher(
                            call_id,
                            peer_jid,
                            ev,
                            call_runtime.clone(),
                            client.clone(),
                            evt_tx.clone(),
                            egui_ctx.clone(),
                        );
                    }
                }
                Err(err) => {
                    call_runtime.lock().await.call_starting = false;
                    drop_call_bridges(bridge, vbridge).await;
                    emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::CallEnded {
                            call_id,
                            peer_jid,
                            reason: format!("Could not answer call: {err}"),
                            duration_secs: None,
                        },
                    );
                }
            }
        }
        UiCommand::RejectIncomingCall { call_id } => {
            let incoming = {
                let mut guard = call_runtime.lock().await;
                guard.pending_offers.remove(&call_id).map(|(o, _)| o)
            };
            if let Some(inc) = incoming {
                let target = extract_incoming_call_target_jid(&inc);
                let peer_jid =
                    resolve_chat_jid_with_client(&client, target, &evt_tx, &egui_ctx).await;
                let _ = client.voip().reject(&inc).await;
                emit(
                    &evt_tx,
                    &egui_ctx,
                    BackendEvent::CallEnded {
                        call_id,
                        peer_jid,
                        reason: "Declined".to_string(),
                        duration_secs: None,
                    },
                );
            }
        }
        UiCommand::SetCallMuted(muted) => {
            let handle_opt = {
                let guard = call_runtime.lock().await;
                if let Some(call) = &guard.active_call {
                    call.audio.set_muted(muted);
                    Some(call.handle.clone())
                } else {
                    None
                }
            };
            if let Some(handle) = handle_opt {
                let _ = handle.set_muted(muted).await;
            }
        }
        UiCommand::SetCallCameraEnabled(enabled) => {
            let guard = call_runtime.lock().await;
            if let Some(call) = &guard.active_call
                && let Some(ref vb) = call.video
            {
                vb.set_camera_enabled(enabled);
            }
        }
        UiCommand::EndActiveCall => {
            let taken = {
                let mut guard = call_runtime.lock().await;
                guard.active_call.take()
            };
            if let Some(call) = taken {
                let dur = call
                    .connected_at
                    .map(|t| t.elapsed().as_secs() as u32);
                let call_id = call.call_id.clone();
                let peer_jid = call.peer_jid.clone();
                drop_call_bridges(call.audio, call.video).await;
                let _ =
                    tokio::time::timeout(std::time::Duration::from_secs(3), call.handle.terminate())
                        .await;
                emit(
                    &evt_tx,
                    &egui_ctx,
                    BackendEvent::CallEnded {
                        call_id,
                        peer_jid,
                        reason: "Call ended".to_string(),
                        duration_secs: dur,
                    },
                );
            }
        }
        UiCommand::PostTextStatus {
            text,
            background_argb,
            recipients,
        } => {
            let trimmed = text.trim().to_string();
            if trimmed.is_empty() {
                emit(
                    &evt_tx,
                    &egui_ctx,
                    BackendEvent::StatusActionError("Status text cannot be empty.".to_string()),
                );
                return;
            }
            let jids = parse_status_recipients(&client, &recipients);
            if jids.is_empty() {
                emit(
                    &evt_tx,
                    &egui_ctx,
                    BackendEvent::StatusActionError(
                        "No valid contacts found to share status with.".to_string(),
                    ),
                );
                return;
            }
            match client
                .status()
                .send_text(
                    &trimmed,
                    background_argb,
                    wa::message::extended_text_message::FontType::SYSTEM,
                    &jids,
                    StatusSendOptions::default(),
                )
                .await
            {
                Ok(res) => {
                    let own_jid = client
                        .pn()
                        .or_else(|| client.lid())
                        .map(|j| j.to_non_ad_string())
                        .unwrap_or_default();
                    let push = client.push_name();
                    emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::StatusReceived(StatusUpdateItem {
                            id: res.message_id.to_string(),
                            sender_jid: own_jid,
                            sender_name: if push.trim().is_empty() {
                                "My Status".to_string()
                            } else {
                                push
                            },
                            from_me: true,
                            timestamp: chrono::Utc::now().timestamp(),
                            kind: StatusContentKind::Text { background_argb },
                            text: trimmed,
                            media: None,
                            viewed: true,
                        }),
                    );
                    emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::ToastInfo("Status posted".to_string()),
                    );
                }
                Err(e) => emit(
                    &evt_tx,
                    &egui_ctx,
                    BackendEvent::StatusActionError(format!("Failed to post status: {e}")),
                ),
            }
        }
        UiCommand::PostMediaStatus {
            path,
            caption,
            recipients,
        } => {
            let jids = parse_status_recipients(&client, &recipients);
            if jids.is_empty() {
                emit(
                    &evt_tx,
                    &egui_ctx,
                    BackendEvent::StatusActionError(
                        "No valid contacts found to share status with.".to_string(),
                    ),
                );
                return;
            }
            let path_read = path.clone();
            let bytes = match tokio::task::spawn_blocking(move || std::fs::read(&path_read)).await
            {
                Ok(Ok(b)) => b,
                Ok(Err(e)) => {
                    emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::StatusActionError(format!("Failed to read file: {e}")),
                    );
                    return;
                }
                Err(e) => {
                    emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::StatusActionError(format!("Failed to read file: {e}")),
                    );
                    return;
                }
            };
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            let is_video = matches!(ext.as_str(), "mp4" | "mov" | "mkv" | "webm" | "avi" | "3gp");
            let cap_clean = caption.and_then(|c| {
                let t = c.trim().to_string();
                (!t.is_empty()).then_some(t)
            });
            let (mtype, mime) = if is_video {
                (MediaType::Video, "video/mp4")
            } else {
                (
                    MediaType::Image,
                    if ext == "png" {
                        "image/png"
                    } else if ext == "webp" {
                        "image/webp"
                    } else {
                        "image/jpeg"
                    },
                )
            };
            let thumb = if !is_video {
                let b_ref = bytes.clone();
                tokio::task::spawn_blocking(move || encode_small_jpeg_thumb(&b_ref))
                    .await
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            match client.upload(bytes, mtype, UploadOptions::default()).await {
                Ok(uploaded) => {
                    let send_res = if is_video {
                        client
                            .status()
                            .send_video(
                                uploaded,
                                thumb,
                                0,
                                cap_clean.as_deref(),
                                &jids,
                                StatusSendOptions::default(),
                            )
                            .await
                    } else {
                        client
                            .status()
                            .send_image(
                                uploaded,
                                thumb,
                                cap_clean.as_deref(),
                                &jids,
                                StatusSendOptions::default(),
                            )
                            .await
                    };
                    match send_res {
                        Ok(res) => {
                            let own_jid = client
                                .pn()
                                .or_else(|| client.lid())
                                .map(|j| j.to_non_ad_string())
                                .unwrap_or_default();
                            let push = client.push_name();
                            let fname = path
                                .file_name()
                                .and_then(|f| f.to_str())
                                .unwrap_or(if is_video { "status.mp4" } else { "status.jpg" })
                                .to_string();
                            emit(
                                &evt_tx,
                                &egui_ctx,
                                BackendEvent::StatusReceived(StatusUpdateItem {
                                    id: res.message_id.to_string(),
                                    sender_jid: own_jid,
                                    sender_name: if push.trim().is_empty() {
                                        "My Status".to_string()
                                    } else {
                                        push
                                    },
                                    from_me: true,
                                    timestamp: chrono::Utc::now().timestamp(),
                                    kind: if is_video {
                                        StatusContentKind::Video
                                    } else {
                                        StatusContentKind::Image
                                    },
                                    text: cap_clean.clone().unwrap_or_default(),
                                    media: Some(MediaAttachment {
                                        kind: if is_video {
                                            MediaKind::Video
                                        } else {
                                            MediaKind::Image
                                        },
                                        filename: fname,
                                        mime_type: mime.to_string(),
                                        caption: cap_clean,
                                        local_path: Some(path),
                                        thumbnail_path: None,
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
                                    }),
                                    viewed: true,
                                }),
                            );
                            emit(
                                &evt_tx,
                                &egui_ctx,
                                BackendEvent::ToastInfo("Status posted".to_string()),
                            );
                        }
                        Err(e) => emit(
                            &evt_tx,
                            &egui_ctx,
                            BackendEvent::StatusActionError(format!("Failed to post status: {e}")),
                        ),
                    }
                }
                Err(e) => emit(
                    &evt_tx,
                    &egui_ctx,
                    BackendEvent::StatusActionError(format!("Status upload failed: {e}")),
                ),
            }
        }
        UiCommand::RevokeStatus { id, recipients } => {
            let jids = parse_status_recipients(&client, &recipients);
            let res: Result<(), String> = async {
                let mid = MessageId::new(&id).map_err(|e| format!("Invalid status ID: {e}"))?;
                client
                    .status()
                    .revoke(mid, &jids, StatusSendOptions::default())
                    .await
                    .map(|_| ())
                    .map_err(|e| format!("Failed to delete status: {e}"))
            }
            .await;
            match res {
                Ok(()) => {
                    emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::StatusRevoked { status_id: id },
                    );
                    emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::ToastInfo("Status deleted".to_string()),
                    );
                }
                Err(e) => emit(&evt_tx, &egui_ctx, BackendEvent::StatusActionError(e)),
            }
        }
        UiCommand::MarkStatusViewed {
            sender_jid,
            status_ids,
        } => {
            if !status_ids.is_empty()
                && let Ok(sender) = sender_jid.parse::<Jid>()
            {
                let sb = Jid::status_broadcast();
                let refs: Vec<&str> = status_ids.iter().map(String::as_str).collect();
                let _ = client.mark_as_read(&sb, Some(&sender), &refs).await;
            }
        }
        UiCommand::DownloadStatusMedia {
            status_id,
            sender_jid,
            from_me,
            media,
        } => {
            let target = MediaReuploadTarget {
                chat_jid: "status@broadcast",
                msg_id: &status_id,
                sender_jid: &sender_jid,
                from_me,
            };
            let res = download_media_inner(
                &client,
                media_dir.as_path(),
                &format!("st_{status_id}"),
                &media,
                Some(target),
            )
            .await;
            emit(
                &evt_tx,
                &egui_ctx,
                BackendEvent::StatusMediaDownloaded {
                    status_id,
                    result: res,
                },
            );
        }
        UiCommand::SyncCommunities => {
            let mut communities_map: HashMap<String, CommunitySummary> = HashMap::new();
            match client.community().fetch_participating_metadata().await {
                Ok(meta_map) => {
                    for (jid, meta) in meta_map {
                        let jstr = jid.to_non_ad_string();
                        if jstr.is_empty() {
                            continue;
                        }
                        let pcount = meta.participant_count.or_else(|| {
                            (!meta.participants.is_empty()).then_some(meta.participants.len() as u32)
                        });
                        communities_map.insert(
                            jstr.clone(),
                            CommunitySummary {
                                jid: jstr,
                                name: meta
                                    .subject
                                    .as_deref()
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                    .unwrap_or("Community")
                                    .to_string(),
                                description: meta.description.filter(|d| !d.trim().is_empty()),
                                participant_count: pcount,
                                subgroups: Vec::new(),
                                subgroups_loaded: false,
                            },
                        );
                    }
                }
                Err(e) => {
                    warn!("community fetch_participating_metadata failed: {e}");
                    if let Ok(overviews) = client.community().list_participating().await {
                        for g in overviews {
                            let jstr = g.id.to_non_ad_string();
                            if jstr.is_empty() {
                                continue;
                            }
                            communities_map.insert(
                                jstr.clone(),
                                CommunitySummary {
                                    jid: jstr,
                                    name: g
                                        .subject
                                        .as_deref()
                                        .map(str::trim)
                                        .filter(|s| !s.is_empty())
                                        .unwrap_or("Community")
                                        .to_string(),
                                    description: None,
                                    participant_count: g.participant_count,
                                    subgroups: Vec::new(),
                                    subgroups_loaded: false,
                                },
                            );
                        }
                    }
                }
            }
            let mut subgroup_links = Vec::new();
            if let Ok(overviews) = client.groups().list_participating().await {
                for g in overviews {
                    let jid = g.id.to_non_ad_string();
                    if jid.is_empty() || jid == "status@broadcast" {
                        continue;
                    }
                    if g.is_parent_group() {
                        communities_map.entry(jid.clone()).or_insert_with(|| CommunitySummary {
                            jid,
                            name: g
                                .subject
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .unwrap_or("Community")
                                .to_string(),
                            description: None,
                            participant_count: g.participant_count,
                            subgroups: Vec::new(),
                            subgroups_loaded: false,
                        });
                    } else if let GroupHierarchy::Subgroup { parent, kind } = &g.hierarchy {
                        subgroup_links.push((
                            jid,
                            parent.to_non_ad_string(),
                            map_subgroup_kind(*kind),
                            g.subject.clone(),
                            g.participant_count,
                        ));
                    }
                }
            }
            emit(
                &evt_tx,
                &egui_ctx,
                BackendEvent::CommunitiesSynced {
                    communities: communities_map.into_values().collect(),
                    subgroup_links,
                },
            );
        }
        UiCommand::FetchCommunitySubgroups { community_jid } => {
            match community_jid.parse::<Jid>() {
                Ok(jid) => {
                    let meta_opt = client.groups().fetch_metadata(&jid).await.ok();
                    let description = meta_opt
                        .as_ref()
                        .and_then(|m| m.description.clone())
                        .filter(|d| !d.trim().is_empty());
                    let participant_count = meta_opt.as_ref().and_then(|m| {
                        m.participant_count.or_else(|| {
                            (!m.participants.is_empty()).then_some(m.participants.len() as u32)
                        })
                    });
                    let participating: std::collections::HashSet<String> = client
                        .groups()
                        .list_participating()
                        .await
                        .map(|list| {
                            list.into_iter()
                                .map(|g| g.id.to_non_ad_string())
                                .filter(|s| !s.is_empty())
                                .collect()
                        })
                        .unwrap_or_default();
                    match client.community().get_subgroups(&jid).await {
                        Ok(list) => {
                            let subgroups = list
                                .into_iter()
                                .map(|sg| {
                                    let kind = if sg.is_default_sub_group {
                                        CommunitySubgroupKind::Announcement
                                    } else if sg.is_general_chat {
                                        CommunitySubgroupKind::General
                                    } else {
                                        CommunitySubgroupKind::Regular
                                    };
                                    let sg_jid = sg.id.to_non_ad_string();
                                    let joined = sg.is_default_sub_group
                                        || participating.contains(&sg_jid);
                                    CommunitySubgroupSummary {
                                        jid: sg_jid,
                                        subject: if sg.subject.trim().is_empty() {
                                            match kind {
                                                CommunitySubgroupKind::Announcement => {
                                                    "Announcements".to_string()
                                                }
                                                CommunitySubgroupKind::General => {
                                                    "General".to_string()
                                                }
                                                CommunitySubgroupKind::Regular => {
                                                    "Group Chat".to_string()
                                                }
                                            }
                                        } else {
                                            sg.subject
                                        },
                                        participant_count: sg.participant_count,
                                        kind,
                                        joined,
                                        is_hidden: sg.is_hidden_group,
                                    }
                                })
                                .collect();
                            emit(
                                &evt_tx,
                                &egui_ctx,
                                BackendEvent::CommunitySubgroupsLoaded {
                                    community_jid,
                                    subgroups,
                                    description,
                                    participant_count,
                                    error: None,
                                },
                            );
                        }
                        Err(e) => {
                            emit(
                                &evt_tx,
                                &egui_ctx,
                                BackendEvent::CommunitySubgroupsLoaded {
                                    community_jid,
                                    subgroups: Vec::new(),
                                    description,
                                    participant_count,
                                    error: Some(format!("Failed to load subgroups: {e}")),
                                },
                            );
                        }
                    }
                }
                Err(e) => {
                    emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::CommunitySubgroupsLoaded {
                            community_jid,
                            subgroups: Vec::new(),
                            description: None,
                            participant_count: None,
                            error: Some(format!("Invalid community JID: {e}")),
                        },
                    );
                }
            }
        }
        UiCommand::JoinCommunitySubgroup {
            community_jid,
            subgroup_jid,
        } => match (community_jid.parse::<Jid>(), subgroup_jid.parse::<Jid>()) {
            (Ok(c_jid), Ok(s_jid)) => {
                match client.community().join_subgroup(c_jid, s_jid).await {
                    Ok(meta) => {
                        emit(
                            &evt_tx,
                            &egui_ctx,
                            BackendEvent::CommunityActionResult {
                                community_jid: Some(community_jid),
                                subgroup_jid: Some(subgroup_jid),
                                joined_subject: meta.subject,
                                notice: "Joined community group.".to_string(),
                                is_error: false,
                            },
                        );
                    }
                    Err(CommunityError::MembershipApprovalRequired(_)) => {
                        emit(
                            &evt_tx,
                            &egui_ctx,
                            BackendEvent::CommunityActionResult {
                                community_jid: Some(community_jid),
                                subgroup_jid: Some(subgroup_jid),
                                joined_subject: None,
                                notice: "Join request sent. Waiting for admin approval."
                                    .to_string(),
                                is_error: false,
                            },
                        );
                    }
                    Err(e) => {
                        emit(
                            &evt_tx,
                            &egui_ctx,
                            BackendEvent::CommunityActionResult {
                                community_jid: Some(community_jid),
                                subgroup_jid: Some(subgroup_jid),
                                joined_subject: None,
                                notice: format!("Could not join group: {e}"),
                                is_error: true,
                            },
                        );
                    }
                }
            }
            _ => {
                emit(
                    &evt_tx,
                    &egui_ctx,
                    BackendEvent::CommunityActionResult {
                        community_jid: Some(community_jid),
                        subgroup_jid: Some(subgroup_jid),
                        joined_subject: None,
                        notice: "Invalid community or group address.".to_string(),
                        is_error: true,
                    },
                );
            }
        },
        UiCommand::Logout | UiCommand::Reconnect | UiCommand::Shutdown => {}
    }
}

fn map_subgroup_kind(kind: SubgroupKind) -> CommunitySubgroupKind {
    match kind {
        SubgroupKind::Announcement => CommunitySubgroupKind::Announcement,
        SubgroupKind::General => CommunitySubgroupKind::General,
        _ => CommunitySubgroupKind::Regular,
    }
}

async fn resolve_group_call_targets(client: &Client, group_jid: &Jid) -> Result<Vec<Jid>, String> {
    let own_lid = client.lid().map(|j| j.to_non_ad());
    let own_pn = client.pn().map(|j| j.to_non_ad());
    let is_self = |j: &Jid| {
        let non_ad = j.to_non_ad();
        own_lid.as_ref() == Some(&non_ad) || own_pn.as_ref() == Some(&non_ad)
    };

    let mut seen = std::collections::HashSet::new();
    let mut targets = Vec::new();
    match client.groups().fetch_metadata(group_jid).await {
        Ok(mut meta) => {
            client.groups().resolve_participant_addresses(&mut meta).await;
            for p in &meta.participants {
                if is_self(&p.jid)
                    || p.lid.as_ref().is_some_and(&is_self)
                    || p.phone_number.as_ref().is_some_and(&is_self)
                {
                    continue;
                }
                let candidate = p
                    .lid
                    .as_ref()
                    .map(|l| l.to_non_ad())
                    .or_else(|| p.jid.is_lid().then(|| p.jid.to_non_ad()))
                    .unwrap_or_else(|| p.jid.to_non_ad());
                if !candidate.user.is_empty() && seen.insert(candidate.clone()) {
                    targets.push(candidate);
                    if targets.len() >= 31 {
                        break;
                    }
                }
            }
        }
        Err(_) => {
            let info = client
                .groups()
                .routing_info(group_jid)
                .await
                .map_err(|e| format!("Failed to fetch group members: {e}"))?;
            for p in &info.participants {
                let candidate = p.to_non_ad();
                if is_self(&candidate) || candidate.user.is_empty() {
                    continue;
                }
                if seen.insert(candidate.clone()) {
                    targets.push(candidate);
                    if targets.len() >= 31 {
                        break;
                    }
                }
            }
        }
    }

    if targets.is_empty() {
        return Err("No other callable members found in this group.".to_string());
    }
    Ok(targets)
}

async fn end_active_call_with_reason(
    call_id: &str,
    peer_jid: &str,
    call_runtime: &Arc<tokio::sync::Mutex<CallRuntimeState>>,
    evt_tx: &StdSender<BackendEvent>,
    egui_ctx: &Arc<Mutex<Option<egui::Context>>>,
    reason: String,
    send_terminate: bool,
    include_duration: bool,
) {
    let active = {
        let mut guard = call_runtime.lock().await;
        if guard
            .active_call
            .as_ref()
            .is_some_and(|c| c.call_id == call_id)
        {
            guard.active_call.take()
        } else {
            None
        }
    };
    if let Some(call) = active {
        let duration_secs = if include_duration {
            call.connected_at.map(|t| t.elapsed().as_secs() as u32)
        } else {
            None
        };
        drop_call_bridges(call.audio, call.video).await;
        if send_terminate {
            let _ = tokio::time::timeout(
                std::time::Duration::from_secs(3),
                call.handle.terminate(),
            )
            .await;
        }
        emit(
            evt_tx,
            egui_ctx,
            BackendEvent::CallEnded {
                call_id: call_id.to_string(),
                peer_jid: peer_jid.to_string(),
                reason,
                duration_secs,
            },
        );
    }
}

fn spawn_call_events_watcher(
    call_id: String,
    peer_jid: String,
    mut events: whatsapp_rust::voip::CallEvents,
    call_runtime: Arc<tokio::sync::Mutex<CallRuntimeState>>,
    client: Arc<Client>,
    evt_tx: StdSender<BackendEvent>,
    egui_ctx: Arc<Mutex<Option<egui::Context>>>,
) {
    tokio::spawn(async move {
        while let Ok(ev) = events.recv().await {
            match ev {
                CallEvent::RelayAllocated => {
                    info!("VoIP relay allocated for call {call_id}");
                }
                CallEvent::MediaConnected => {
                    info!("VoIP media connected for call {call_id}");
                    {
                        let mut guard = call_runtime.lock().await;
                        if let Some(active) = guard.active_call.as_mut()
                            && active.call_id == call_id
                            && active.connected_at.is_none()
                        {
                            active.connected_at = Some(std::time::Instant::now());
                        }
                    }
                    emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::CallConnected {
                            call_id: call_id.clone(),
                        },
                    );
                }
                CallEvent::VideoKeyframeNeeded => {
                    let guard = call_runtime.lock().await;
                    if let Some(active) = guard.active_call.as_ref()
                        && active.call_id == call_id
                        && let Some(ref vb) = active.video
                    {
                        vb.request_keyframe();
                    }
                }
                CallEvent::GroupUpdated(upd) => {
                    let mut participants = Vec::new();
                    for p in &upd.participants {
                        let raw = p.pn.as_ref().unwrap_or(&p.jid);
                        let resolved = resolve_chat_jid_with_client(&client, raw, &evt_tx, &egui_ctx).await;
                        if !resolved.is_empty() && !participants.contains(&resolved) {
                            participants.push(resolved);
                        }
                    }
                    emit(
                        &evt_tx,
                        &egui_ctx,
                        BackendEvent::CallParticipantsUpdated {
                            call_id: call_id.clone(),
                            participants,
                        },
                    );
                }
                CallEvent::AudioCodecSwitched {
                    from,
                    to,
                    source,
                    packets_observed,
                } => {
                    info!(
                        "VoIP codec switched for call {call_id}: {from:?} -> {to:?} ({source:?}, packets={packets_observed})"
                    );
                }
                CallEvent::AudioSilent {
                    silent_for_ms,
                    rtp_received,
                    frames_produced,
                    dominant_reason,
                } => {
                    warn!(
                        "VoIP audio silent for call {call_id}: {silent_for_ms}ms (rtp={rtp_received}, frames={frames_produced}, reason={dominant_reason:?})"
                    );
                }
                CallEvent::AudioReceptionStalled { silent_for_ms } => {
                    warn!(
                        "VoIP audio reception stalled for call {call_id}: {silent_for_ms}ms"
                    );
                }
                CallEvent::AudioFormatMismatch {
                    expected_rate,
                    received_rates,
                } => {
                    warn!(
                        "VoIP audio format mismatch for call {call_id}: expected={expected_rate}, received={received_rates:?}"
                    );
                    end_active_call_with_reason(
                        &call_id,
                        &peer_jid,
                        &call_runtime,
                        &evt_tx,
                        &egui_ctx,
                        "Incompatible call audio format".to_string(),
                        true,
                        false,
                    )
                    .await;
                    break;
                }
                CallEvent::RelayAllocateTimedOut => {
                    warn!("VoIP relay allocate timed out for call {call_id}");
                    end_active_call_with_reason(
                        &call_id,
                        &peer_jid,
                        &call_runtime,
                        &evt_tx,
                        &egui_ctx,
                        "Call relay timed out".to_string(),
                        true,
                        false,
                    )
                    .await;
                    break;
                }
                CallEvent::RelayAllocateFailed(code) => {
                    warn!("VoIP relay allocate failed for call {call_id}: code {code}");
                    end_active_call_with_reason(
                        &call_id,
                        &peer_jid,
                        &call_runtime,
                        &evt_tx,
                        &egui_ctx,
                        format!("Call relay rejected (code {code})"),
                        true,
                        false,
                    )
                    .await;
                    break;
                }
                CallEvent::RelayReconnectTimedOut => {
                    warn!("VoIP relay reconnect timed out for call {call_id}");
                    end_active_call_with_reason(
                        &call_id,
                        &peer_jid,
                        &call_runtime,
                        &evt_tx,
                        &egui_ctx,
                        "Call connection lost (reconnect timed out)".to_string(),
                        true,
                        true,
                    )
                    .await;
                    break;
                }
                CallEvent::MediaSetupFailed(err) => {
                    warn!("VoIP media setup failed for call {call_id}: {err}");
                    end_active_call_with_reason(
                        &call_id,
                        &peer_jid,
                        &call_runtime,
                        &evt_tx,
                        &egui_ctx,
                        format!("Audio setup failed: {err}"),
                        true,
                        false,
                    )
                    .await;
                    break;
                }
                CallEvent::Closed(reason) => {
                    info!("VoIP media closed for call {call_id}: {reason:?}");
                    let reason_str = match reason {
                        whatsapp_rust::wacore::voip_control::MediaCloseReason::Local => {
                            "Call ended".to_string()
                        }
                        whatsapp_rust::wacore::voip_control::MediaCloseReason::RelayDisconnected => {
                            "Connection lost".to_string()
                        }
                        whatsapp_rust::wacore::voip_control::MediaCloseReason::SendFailed(_) => {
                            "Relay send failed".to_string()
                        }
                        whatsapp_rust::wacore::voip_control::MediaCloseReason::SetupFailed(e) => {
                            format!("Media setup failed: {e}")
                        }
                        _ => "Call ended".to_string(),
                    };
                    end_active_call_with_reason(
                        &call_id,
                        &peer_jid,
                        &call_runtime,
                        &evt_tx,
                        &egui_ctx,
                        reason_str,
                        false,
                        true,
                    )
                    .await;
                    break;
                }
                _ => {}
            }
        }
    });
}

fn emit_send_err(
    evt_tx: &StdSender<BackendEvent>,
    egui_ctx: &Arc<Mutex<Option<egui::Context>>>,
    chat_jid: String,
    temp_id: String,
    error: String,
) {
    emit(
        evt_tx,
        egui_ctx,
        BackendEvent::MessageSendResult {
            chat_jid,
            temp_id,
            real_id: None,
            error: Some(error),
        },
    );
}

fn build_sync_message_range(
    chat_jid: &Jid,
    range: Option<(i64, Vec<SyncMessageKey>)>,
) -> Option<SyncActionMessageRange> {
    let (last_ts, keys) = range?;
    let mut parsed: Vec<(Jid, MessageId, Option<Jid>, bool, i64)> = Vec::with_capacity(keys.len());
    for k in keys {
        let Ok(mid) = MessageId::new(k.id) else {
            continue;
        };
        let sender_opt = (!k.from_me && !k.sender_jid.is_empty())
            .then(|| k.sender_jid.parse::<Jid>().ok())
            .flatten();
        parsed.push((chat_jid.clone(), mid, sender_opt, k.from_me, k.timestamp));
    }
    let refs = parsed.iter().filter_map(|(c, mid, sender, from_me, ts)| {
        MessageRef::new(c, mid.clone(), sender.as_ref(), *from_me)
            .ok()
            .map(|r| (r, *ts))
    });
    Some(message_range(last_ts, None, refs))
}

async fn send_read_receipts_for_chat(
    client: &Client,
    chat_jid: &Jid,
    read_items: &[(String, Option<String>)],
) -> Result<(), String> {
    if read_items.is_empty() {
        return Ok(());
    }
    if !chat_jid.is_group() {
        let ids: Vec<&str> = read_items.iter().map(|(id, _)| id.as_str()).collect();
        client
            .mark_as_read(chat_jid, None, &ids)
            .await
            .map_err(|e| format!("{e}"))?;
        return Ok(());
    }
    let mut by_sender: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    for (id, sender) in read_items {
        if let Some(s) = sender.as_deref().filter(|s| !s.is_empty()) {
            by_sender.entry(s.to_string()).or_default().push(id.as_str());
        }
    }
    for (sender_str, ids) in by_sender {
        if let Ok(sender_jid) = sender_str.parse::<Jid>() {
            client
                .mark_as_read(chat_jid, Some(&sender_jid), &ids)
                .await
                .map_err(|e| format!("{e}"))?;
        }
    }
    Ok(())
}

async fn resolve_group_mention_all_targets(
    client: &Client,
    group_jid: &Jid,
    evt_tx: &std::sync::mpsc::Sender<BackendEvent>,
    egui_ctx: &Arc<Mutex<Option<egui::Context>>>,
) -> Vec<String> {
    let own_lid = client.lid().map(|j| j.to_non_ad());
    let own_pn = client.pn().map(|j| j.to_non_ad());
    let is_self = |j: &Jid| {
        let non_ad = j.to_non_ad();
        own_lid.as_ref() == Some(&non_ad) || own_pn.as_ref() == Some(&non_ad)
    };

    let mut seen = std::collections::HashSet::new();
    let mut targets = Vec::new();
    match client.groups().fetch_metadata(group_jid).await {
        Ok(mut meta) => {
            client.groups().resolve_participant_addresses(&mut meta).await;
            let mut members = Vec::with_capacity(meta.participants.len());
            for p in &meta.participants {
                let p_jid = p.jid.to_non_ad_string();
                let phone_jid = p
                    .phone_number
                    .as_ref()
                    .map(|pn| pn.to_non_ad_string())
                    .or_else(|| p.jid.is_pn().then(|| p.jid.to_non_ad_string()));
                let is_superadmin = matches!(p.participant_type, ParticipantType::SuperAdmin);
                let is_admin =
                    is_superadmin || matches!(p.participant_type, ParticipantType::Admin);
                members.push(GroupMember {
                    jid: p_jid.clone(),
                    phone_jid,
                    is_admin,
                    is_superadmin,
                });

                if is_self(&p.jid)
                    || p.lid.as_ref().is_some_and(&is_self)
                    || p.phone_number.as_ref().is_some_and(&is_self)
                {
                    continue;
                }
                if !p.jid.user.is_empty() && seen.insert(p_jid.clone()) {
                    targets.push(p_jid);
                }
            }
            emit(
                evt_tx,
                egui_ctx,
                BackendEvent::ChatProfileLoaded {
                    chat_jid: group_jid.to_non_ad_string(),
                    result: Ok(ChatProfileUpdate {
                        display_name: meta.subject,
                        resolved_pn: None,
                        about: None,
                        blocked: None,
                        group_desc: meta.description,
                        group_created_at: meta.creation_time.map(|t| t as i64),
                        group_locked: Some(meta.is_locked),
                        group_announcement: Some(meta.is_announcement),
                        participants: Some(members),
                    }),
                },
            );
            targets
        }
        Err(_) => {
            if let Ok(info) = client.groups().routing_info(group_jid).await {
                for p in &info.participants {
                    let candidate = p.to_non_ad();
                    if is_self(&candidate) || candidate.user.is_empty() {
                        continue;
                    }
                    let s = candidate.to_string();
                    if seen.insert(s.clone()) {
                        targets.push(s);
                    }
                }
            }
            targets
        }
    }
}

fn build_text_or_reply_message(
    text: String,
    reply_to: Option<ReplyContext>,
    mentioned_jids: Vec<String>,
    non_jid_mentions: Option<u32>,
    forwarding_score: u32,
) -> wa::Message {
    if reply_to.is_none()
        && mentioned_jids.is_empty()
        && non_jid_mentions.is_none()
        && forwarding_score == 0
    {
        return wa::Message::text(text);
    }
    let mut ctx = wa::ContextInfo::default();
    if let Some(r) = reply_to {
        ctx.stanza_id = Some(r.msg_id);
        if !r.sender_jid.is_empty() {
            ctx.participant = Some(r.sender_jid);
        }
        if let Some(remote) = r.remote_chat_jid.filter(|s| !s.is_empty()) {
            ctx.remote_jid = Some(remote);
        }
        ctx.quoted_message = MessageField::some(wa::Message::text(r.text));
    }
    if !mentioned_jids.is_empty() {
        ctx.mentioned_jid = mentioned_jids;
    }
    if let Some(flag) = non_jid_mentions {
        ctx.non_jid_mentions = Some(flag);
    }
    if forwarding_score > 0 {
        ctx.is_forwarded = Some(true);
        ctx.forwarding_score = Some(forwarding_score);
    }

    let mut ext = wa::message::ExtendedTextMessage::default();
    ext.text = Some(text);
    ext.context_info = MessageField::some(ctx);

    let mut msg = wa::Message::default();
    msg.extended_text_message = MessageField::some(ext);
    msg
}

async fn edit_message_inner(
    client: &Client,
    chat_jid: &str,
    msg_id: &str,
    new_text: &str,
) -> Result<(), String> {
    let jid: Jid = chat_jid.parse().map_err(|e| format!("Invalid JID: {e}"))?;
    let mid = whatsapp_rust::MessageId::new(msg_id).map_err(|e| format!("{e}"))?;
    let mref = whatsapp_rust::MessageRef::new(&jid, mid, None, true).map_err(|e| format!("{e}"))?;
    let req = whatsapp_rust::EditRequest::new(mref, wa::Message::text(new_text.to_string()));
    client
        .edit_message(req)
        .await
        .map_err(|e| format!("{e}"))?;
    Ok(())
}

async fn delete_for_me_inner(
    client: &Client,
    chat_jid: &str,
    msg_id: &str,
    sender_jid: &str,
    from_me: bool,
    timestamp: i64,
) -> Result<(), String> {
    let jid: Jid = chat_jid.parse().map_err(|e| format!("Invalid JID: {e}"))?;
    let mid = whatsapp_rust::MessageId::new(msg_id).map_err(|e| format!("{e}"))?;
    let sender_opt = (!sender_jid.is_empty())
        .then(|| sender_jid.parse::<Jid>().ok())
        .flatten();
    let mref = whatsapp_rust::MessageRef::new(&jid, mid, sender_opt.as_ref(), from_me)
        .map_err(|e| format!("{e}"))?;
    client
        .chat_actions()
        .delete_message_for_me(&mref, false, Some(timestamp))
        .await
        .map_err(|e| format!("{e}"))
}

async fn star_message_inner(
    client: &Client,
    chat_jid: &str,
    msg_id: &str,
    sender_jid: &str,
    from_me: bool,
    starred: bool,
) -> Result<(), String> {
    let jid: Jid = chat_jid.parse().map_err(|e| format!("Invalid JID: {e}"))?;
    let mid = whatsapp_rust::MessageId::new(msg_id).map_err(|e| format!("{e}"))?;
    let sender_opt = (!sender_jid.is_empty())
        .then(|| sender_jid.parse::<Jid>().ok())
        .flatten();
    let mref = whatsapp_rust::MessageRef::new(&jid, mid, sender_opt.as_ref(), from_me)
        .map_err(|e| format!("{e}"))?;
    if starred {
        client
            .chat_actions()
            .star_message(&mref)
            .await
            .map_err(|e| format!("{e}"))
    } else {
        client
            .chat_actions()
            .unstar_message(&mref)
            .await
            .map_err(|e| format!("{e}"))
    }
}

async fn fetch_chat_profile_inner(
    client: &Client,
    chat_jid: &str,
    is_group: bool,
) -> Result<ChatProfileUpdate, String> {
    let parsed: Jid = chat_jid.parse().map_err(|e| format!("Invalid JID: {e}"))?;
    let jid = parsed.to_non_ad();
    if is_group || jid.is_group() {
        let mut meta = client
            .groups()
            .fetch_metadata(&jid)
            .await
            .map_err(|e| format!("Failed to fetch group metadata: {e}"))?;
        client.groups().resolve_participant_addresses(&mut meta).await;
        let members: Vec<GroupMember> = meta
            .participants
            .into_iter()
            .map(|p| {
                let p_jid = p.jid.to_non_ad_string();
                let phone_jid = p
                    .phone_number
                    .map(|pn| pn.to_non_ad_string())
                    .or_else(|| p.jid.is_pn().then(|| p.jid.to_non_ad_string()));
                let is_superadmin = matches!(p.participant_type, ParticipantType::SuperAdmin);
                let is_admin = is_superadmin || matches!(p.participant_type, ParticipantType::Admin);
                GroupMember {
                    jid: p_jid,
                    phone_jid,
                    is_admin,
                    is_superadmin,
                }
            })
            .collect();
        return Ok(ChatProfileUpdate {
            display_name: meta.subject,
            resolved_pn: None,
            about: None,
            blocked: None,
            group_desc: meta.description,
            group_created_at: meta.creation_time.map(|t| t as i64),
            group_locked: Some(meta.is_locked),
            group_announcement: Some(meta.is_announcement),
            participants: Some(members),
        });
    }

    let _ = client.presence().subscribe(jid.clone()).await;
    let info_map = client
        .contacts()
        .get_user_info(std::slice::from_ref(&jid))
        .await
        .map_err(|e| format!("Failed to fetch contact info: {e}"))?;
    let entry = info_map.get(&jid).or_else(|| info_map.values().next());
    let resolved_pn = entry
        .and_then(|u| u.pn_jid.as_ref().map(|p| p.to_non_ad_string()));
    let display_name = entry
        .and_then(|u| u.verified_name.as_ref().and_then(|v| v.name.clone()));
    let about = entry.and_then(|u| u.status.clone());
    let blocked = client.blocking().is_blocked(&jid).await.ok();

    Ok(ChatProfileUpdate {
        display_name,
        resolved_pn,
        about,
        blocked,
        group_desc: None,
        group_created_at: None,
        group_locked: None,
        group_announcement: None,
        participants: None,
    })
}

async fn lookup_picture_once(
    client: &Client,
    jid_str: &str,
    is_group: bool,
    full_res: bool,
) -> Result<ProfilePictureLookup, String> {
    let parsed = jid_str.parse::<Jid>().map_err(|e| e.to_string())?;
    let jid = parsed.to_non_ad();
    let target = if is_group || jid.is_group() {
        ProfilePictureTarget::Group(&jid)
    } else {
        ProfilePictureTarget::Contact(&jid)
    };
    let pic_type = if full_res {
        ProfilePictureType::Full
    } else {
        ProfilePictureType::Preview
    };
    let req = ProfilePictureRequest::new(target, pic_type);
    client.pictures().lookup(req).await.map_err(|e| e.to_string())
}

#[allow(clippy::too_many_arguments)]
async fn fetch_avatar_inner(
    client: &Client,
    http_client: &UreqHttpClient,
    sem: &Semaphore,
    avatars_dir: &Path,
    jid_str: &str,
    fallback_jid: Option<&str>,
    is_group: bool,
    force: bool,
) -> AvatarFetchOutcome {
    let dest = avatars_dir.join(format!("{}.img", safe_jid_filename(jid_str)));
    if !force && dest.exists() && std::fs::metadata(&dest).is_ok_and(|m| m.len() > 0) {
        return AvatarFetchOutcome::Found(dest);
    }

    let Ok(_permit) = sem.acquire().await else {
        return AvatarFetchOutcome::TransientError;
    };

    let mut result = lookup_picture_once(client, jid_str, is_group, false).await;
    if matches!(
        result,
        Ok(ProfilePictureLookup::NotFound | ProfilePictureLookup::NotAuthorized)
    ) && let Some(fb) = fallback_jid
        && fb != jid_str
    {
        result = lookup_picture_once(client, fb, is_group, false).await;
    }

    tokio::time::sleep(std::time::Duration::from_millis(60)).await;

    let pic = match result {
        Ok(ProfilePictureLookup::Found(p)) if !p.url.is_empty() => p,
        Ok(ProfilePictureLookup::NotFound | ProfilePictureLookup::NotAuthorized) => {
            return AvatarFetchOutcome::NotFound;
        }
        Ok(_) => return AvatarFetchOutcome::TransientError,
        Err(e) => {
            tracing::debug!("Avatar lookup transient error for {jid_str}: {e}");
            return AvatarFetchOutcome::TransientError;
        }
    };

    let resp = match http_client.execute(HttpRequest::get(pic.url)).await {
        Ok(r) => r,
        Err(e) => {
            tracing::debug!("Avatar HTTP download failed for {jid_str}: {e}");
            return AvatarFetchOutcome::TransientError;
        }
    };
    if resp.status_code != 200 || resp.body.is_empty() {
        return AvatarFetchOutcome::TransientError;
    }

    let bytes = resp.body;
    let avatars_owned = avatars_dir.to_path_buf();
    let dest_clone = dest.clone();
    let saved = tokio::task::spawn_blocking(move || -> Option<PathBuf> {
        std::fs::create_dir_all(&avatars_owned).ok()?;
        atomic_write_bytes(&dest_clone, &bytes).ok()?;
        Some(dest_clone)
    })
    .await
    .ok()
    .flatten();

    match saved {
        Some(p) => AvatarFetchOutcome::Found(p),
        None => AvatarFetchOutcome::TransientError,
    }
}

async fn fetch_full_avatar_inner(
    client: &Client,
    http_client: &UreqHttpClient,
    sem: &Semaphore,
    avatars_dir: &Path,
    jid_str: &str,
    fallback_jid: Option<&str>,
    is_group: bool,
) -> Option<PathBuf> {
    let dest = avatars_dir.join(format!("{}_full.img", safe_jid_filename(jid_str)));
    if dest.exists() && std::fs::metadata(&dest).is_ok_and(|m| m.len() > 0) {
        return Some(dest);
    }

    let _permit = sem.acquire().await.ok()?;
    let mut pic_url: Option<String> = None;
    for full in [true, false] {
        let mut res = lookup_picture_once(client, jid_str, is_group, full).await;
        if matches!(
            res,
            Ok(ProfilePictureLookup::NotFound | ProfilePictureLookup::NotAuthorized)
        ) && let Some(fb) = fallback_jid
            && fb != jid_str
        {
            res = lookup_picture_once(client, fb, is_group, full).await;
        }
        if let Ok(ProfilePictureLookup::Found(p)) = res
            && !p.url.is_empty()
        {
            pic_url = Some(p.url);
            break;
        }
    }

    let url = pic_url?;
    let resp = http_client.execute(HttpRequest::get(url)).await.ok()?;
    if resp.status_code != 200 || resp.body.is_empty() {
        return None;
    }

    let bytes = resp.body;
    let avatars_owned = avatars_dir.to_path_buf();
    let dest_clone = dest.clone();
    tokio::task::spawn_blocking(move || -> Option<PathBuf> {
        std::fs::create_dir_all(&avatars_owned).ok()?;
        atomic_write_bytes(&dest_clone, &bytes).ok()?;
        Some(dest_clone)
    })
    .await
    .ok()
    .flatten()
}

fn prepare_avatar_jpeg(path: &Path) -> Result<Vec<u8>, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("Read failed: {e}"))?;
    let img = image::load_from_memory(&bytes).map_err(|e| format!("Decode failed: {e}"))?;
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return Err("Invalid image dimensions".to_string());
    }
    let side = w.min(h).max(1);
    let cropped = img.crop_imm((w - side) / 2, (h - side) / 2, side, side);
    let resized = cropped.resize_exact(640, 640, FilterType::Lanczos3);
    let rgb = resized.to_rgb8();
    let mut out = std::io::Cursor::new(Vec::new());
    rgb.write_to(&mut out, image::ImageFormat::Jpeg)
        .map_err(|e| format!("JPEG encode failed: {e}"))?;
    Ok(out.into_inner())
}

fn prepare_sticker_webp(path: &Path) -> Result<Vec<u8>, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("Read failed: {e}"))?;
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ext == "webp" && bytes.len() <= 512 * 1024 {
        return Ok(bytes);
    }
    let img = image::load_from_memory(&bytes).map_err(|e| format!("Decode failed: {e}"))?;
    let resized = img.resize(512, 512, FilterType::Lanczos3);
    let mut canvas = image::RgbaImage::new(512, 512);
    let x_off = (512u32.saturating_sub(resized.width())) / 2;
    let y_off = (512u32.saturating_sub(resized.height())) / 2;
    image::imageops::overlay(&mut canvas, &resized.to_rgba8(), x_off as i64, y_off as i64);
    let mut out = std::io::Cursor::new(Vec::new());
    canvas
        .write_to(&mut out, image::ImageFormat::WebP)
        .map_err(|e| format!("WebP encode failed: {e}"))?;
    Ok(out.into_inner())
}

async fn send_sticker_inner(
    client: &Client,
    chat_jid: &str,
    path: &Path,
    forwarding_score: u32,
) -> Result<String, String> {
    let jid: Jid = chat_jid
        .parse()
        .map_err(|e| format!("Invalid JID: {e}"))?;
    let path_c = path.to_path_buf();
    let webp_bytes = tokio::task::spawn_blocking(move || prepare_sticker_webp(&path_c))
        .await
        .map_err(|e| format!("Sticker prepare task failed: {e}"))??;

    let uploaded = client
        .upload(webp_bytes, MediaType::Sticker, UploadOptions::default())
        .await
        .map_err(|e| format!("Sticker upload failed: {e}"))?;

    let mut stk = wa::message::StickerMessage::default();
    stk.url = Some(uploaded.url);
    stk.direct_path = Some(uploaded.direct_path);
    stk.media_key = Some(uploaded.media_key.to_vec());
    stk.file_enc_sha256 = Some(uploaded.file_enc_sha256.to_vec());
    stk.file_sha256 = Some(uploaded.file_sha256.to_vec());
    stk.file_length = Some(uploaded.file_length);
    stk.media_key_timestamp = Some(uploaded.media_key_timestamp);
    stk.mimetype = Some("image/webp".to_string());
    stk.width = Some(512);
    stk.height = Some(512);
    stk.context_info = forwarded_context_info(forwarding_score);

    let mut msg = wa::Message::default();
    msg.sticker_message = MessageField::some(stk);
    send_message_with_retry(client, jid, msg)
        .await
        .map_err(|e| format!("Send sticker failed: {e}"))
}

fn build_favorite_sticker_sync_value(
    is_favorite: bool,
    direct_path: Option<&str>,
    url: Option<&str>,
    media_key: Option<&[u8]>,
    file_enc_sha256: Option<&[u8]>,
    mimetype: Option<&str>,
    file_length: u64,
    timestamp_ms: i64,
) -> wa::SyncActionValue {
    let mut act = wa::sync_action_value::StickerAction::default();
    act.is_favorite = Some(is_favorite);
    if let Some(dp) = direct_path.filter(|s| !s.is_empty()) {
        act.direct_path = Some(dp.to_string());
        act.url = Some(
            url.filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .unwrap_or_else(|| format!("https://mmg.whatsapp.net{dp}")),
        );
    }
    if let Some(mk) = media_key.filter(|k| k.len() == 32) {
        act.media_key = Some(mk.to_vec());
    }
    if let Some(enc) = file_enc_sha256.filter(|h| h.len() == 32) {
        act.file_enc_sha256 = Some(enc.to_vec());
    }
    act.mimetype = Some(
        mimetype
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("image/webp")
            .to_string(),
    );
    if file_length > 0 {
        act.file_length = Some(file_length);
    }
    act.width = Some(512);
    act.height = Some(512);

    let mut val = wa::SyncActionValue::default();
    val.sticker_action = MessageField::some(act);
    val.timestamp = Some(timestamp_ms);
    val
}

async fn sync_favorite_sticker_inner(
    client: &Client,
    sticker: &SavedSticker,
    is_favorite: bool,
) -> Result<Option<SavedSticker>, String> {
    let mut direct_path = sticker.direct_path.clone();
    let mut url: Option<String> = None;
    let mut media_key = sticker.media_key.clone();
    let mut file_enc_sha256 = sticker.file_enc_sha256.clone();
    let mut file_sha256 = sticker.file_sha256.clone();
    let mut file_length = sticker.file_length;
    let mut mimetype = if sticker.mimetype.trim().is_empty() {
        "image/webp".to_string()
    } else {
        sticker.mimetype.clone()
    };

    let now_secs = chrono::Utc::now().timestamp();
    let has_fresh_cdn = direct_path
        .as_deref()
        .is_some_and(|dp| !dp.is_empty() && !is_direct_path_expired(dp, now_secs))
        && media_key.as_ref().is_some_and(|k| k.len() == 32)
        && file_enc_sha256.as_ref().is_some_and(|h| h.len() == 32)
        && file_sha256.as_ref().is_some_and(|h| h.len() == 32);

    let mut refreshed_sticker = None;
    if is_favorite
        && !has_fresh_cdn
        && let Some(local_path) = sticker.local_path.as_ref().filter(|p| p.exists())
    {
        let p_clone = local_path.clone();
        let webp_bytes = tokio::task::spawn_blocking(move || -> Result<Vec<u8>, String> {
            let raw = std::fs::read(&p_clone).map_err(|e| format!("Read sticker failed: {e}"))?;
            let is_webp = raw.len() >= 12 && &raw[..4] == b"RIFF" && &raw[8..12] == b"WEBP";
            if is_webp {
                Ok(raw)
            } else {
                prepare_sticker_webp(&p_clone)
            }
        })
        .await
        .map_err(|e| format!("Prepare sticker upload task failed: {e}"))??;

        let uploaded = client
            .upload(webp_bytes, MediaType::Sticker, UploadOptions::default())
            .await
            .map_err(|e| format!("Sticker upload failed: {e}"))?;
        url = Some(uploaded.url);
        direct_path = Some(uploaded.direct_path);
        media_key = Some(uploaded.media_key.to_vec());
        file_enc_sha256 = Some(uploaded.file_enc_sha256.to_vec());
        file_sha256 = Some(uploaded.file_sha256.to_vec());
        file_length = uploaded.file_length;
        mimetype = "image/webp".to_string();

        refreshed_sticker = Some(SavedSticker {
            filehash: sticker.filehash.clone(),
            direct_path: direct_path.clone(),
            media_key: media_key.clone(),
            file_sha256: file_sha256.clone(),
            file_enc_sha256: file_enc_sha256.clone(),
            file_length,
            mimetype: mimetype.clone(),
            local_path: sticker.local_path.clone(),
            is_favorite,
            origin: sticker.origin.clone(),
            downloading: false,
        });
    }

    let b64_filehash = if let Some(sha) = file_sha256.as_deref().filter(|b| b.len() == 32) {
        encode_base64_bytes(sha)
    } else if decode_base64_bytes(&sticker.filehash).is_some_and(|b| b.len() == 32) {
        sticker.filehash.clone()
    } else if let Some(local_path) = sticker.local_path.as_ref().filter(|p| p.exists()) {
        let p_clone = local_path.clone();
        let sha = tokio::task::spawn_blocking(move || -> Result<Vec<u8>, String> {
            use sha2::Digest;
            let raw = std::fs::read(&p_clone).map_err(|e| format!("Read sticker failed: {e}"))?;
            Ok(sha2::Sha256::digest(&raw).to_vec())
        })
        .await
        .map_err(|e| format!("Hash sticker task failed: {e}"))??;
        encode_base64_bytes(&sha)
    } else {
        return Err("Sticker hash unavailable for phone sync".to_string());
    };

    if is_favorite
        && (direct_path.is_none()
            || media_key.as_ref().is_none_or(|k| k.len() != 32)
            || file_enc_sha256.as_ref().is_none_or(|h| h.len() != 32))
    {
        return Err(
            "Sticker media metadata missing; download sticker first to sync favorite to phone"
                .to_string(),
        );
    }

    let val = build_favorite_sticker_sync_value(
        is_favorite,
        direct_path.as_deref(),
        url.as_deref(),
        media_key.as_deref(),
        file_enc_sha256.as_deref(),
        Some(&mimetype),
        file_length,
        chrono::Utc::now().timestamp_millis(),
    );
    client
        .send_app_state_action(
            &whatsapp_rust::schemas::FAVORITE_STICKER,
            &[b64_filehash.as_str()],
            &val,
        )
        .await
        .map_err(|e| format!("Favorite sticker sync failed: {e}"))?;

    Ok(refreshed_sticker)
}

/// Wraps an inner media proto inside WhatsApp's FutureProof View Once envelope.
fn wrap_outgoing_view_once(inner: wa::Message, is_voice_note: bool) -> wa::Message {
    let mut fp = wa::message::FutureProofMessage::default();
    fp.message = MessageField::some(inner);
    let mut outer = wa::Message::default();
    if is_voice_note {
        outer.view_once_message_v2_extension = MessageField::some(fp);
    } else {
        outer.view_once_message_v2 = MessageField::some(fp);
    }
    outer
}

#[allow(clippy::too_many_arguments)]
async fn send_file_inner(
    client: &Client,
    evt_tx: &std::sync::mpsc::Sender<BackendEvent>,
    egui_ctx: &Arc<Mutex<Option<egui::Context>>>,
    chat_jid: &str,
    path: &Path,
    caption: &str,
    forwarding_score: u32,
    view_once: bool,
) -> Result<(String, Option<String>), String> {
    let jid: Jid = chat_jid
        .parse()
        .map_err(|e| format!("Invalid JID: {e}"))?;
    let path_owned = path.to_path_buf();
    let bytes = tokio::task::spawn_blocking(move || std::fs::read(&path_owned))
        .await
        .map_err(|e| format!("Read task failed: {e}"))?
        .map_err(|e| format!("Read file failed: {e}"))?;
    let filename = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("attachment")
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
    let mime = match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "mp3" => "audio/mpeg",
        "ogg" | "opus" => "audio/ogg; codecs=opus",
        "m4a" => "audio/mp4",
        "wav" => "audio/wav",
        "aac" => "audio/aac",
        "pdf" => "application/pdf",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "ppt" => "application/vnd.ms-powerpoint",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "csv" => "text/csv",
        "json" => "application/json",
        "md" => "text/markdown",
        "rtf" => "application/rtf",
        "txt" => "text/plain",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
    .to_string();

    let (upload_bytes, effective_mime, img_width, img_height, img_thumb, pdf_meta) = if is_image {
        let ext_owned = ext.clone();
        let fallback_mime = mime.clone();
        tokio::task::spawn_blocking(move || {
            let (b, m, w, h, t) = prepare_outgoing_image(bytes, &ext_owned, &fallback_mime)?;
            Ok::<_, String>((b, m, w, h, t, None))
        })
        .await
        .map_err(|e| format!("Image prepare task failed: {e}"))?
    } else if !is_video && !is_audio && ext == "pdf" {
        tokio::task::spawn_blocking(move || {
            let meta = crate::doc_preview::extract_pdf_page_count_and_thumbnail(&bytes, 360);
            Ok::<_, String>((bytes, mime, None, None, Vec::new(), meta))
        })
        .await
        .map_err(|e| format!("PDF prepare task failed: {e}"))?
    } else {
        Ok((bytes, mime, None, None, Vec::new(), None))
    }?;

    let media_type = if is_image {
        MediaType::Image
    } else if is_video {
        MediaType::Video
    } else if is_audio {
        MediaType::Audio
    } else {
        MediaType::Document
    };
    let uploaded = client
        .upload(upload_bytes, media_type, UploadOptions::default())
        .await
        .map_err(|e| format!("Upload failed: {e}"))?;

    let mut caption_owned = caption.trim().to_string();
    let mut expanded_caption = None;
    let caption_mentions =
        if jid.is_group() && !caption_owned.is_empty() && crate::model::contains_mention_all_token(&caption_owned) {
            let all_jids = resolve_group_mention_all_targets(client, &jid, evt_tx, egui_ctx).await;
            if !all_jids.is_empty() {
                caption_owned = crate::model::expand_mention_all_text(&caption_owned, &all_jids);
                expanded_caption = Some(caption_owned.clone());
            }
            all_jids
        } else {
            Vec::new()
        };
    let media_context = build_media_context_info(
        forwarding_score,
        caption_mentions,
        None,
    );

    let mut msg = wa::Message::default();
    if is_image {
        let mut img = wa::message::ImageMessage::default();
        img.url = Some(uploaded.url);
        img.direct_path = Some(uploaded.direct_path);
        img.media_key = Some(uploaded.media_key.to_vec());
        img.file_enc_sha256 = Some(uploaded.file_enc_sha256.to_vec());
        img.file_sha256 = Some(uploaded.file_sha256.to_vec());
        img.file_length = Some(uploaded.file_length);
        img.media_key_timestamp = Some(uploaded.media_key_timestamp);
        img.mimetype = Some(effective_mime);
        if let Some(w) = img_width {
            img.width = Some(w);
        }
        if let Some(h) = img_height {
            img.height = Some(h);
        }
        if !img_thumb.is_empty() && !effective_vo {
            img.jpeg_thumbnail = Some(img_thumb);
        }
        if !caption_owned.is_empty() {
            img.caption = Some(caption_owned.clone());
        }
        if effective_vo {
            img.view_once = Some(true);
        }
        img.context_info = media_context;
        msg.image_message = MessageField::some(img);
    } else if is_video {
        let mut vid = wa::message::VideoMessage::default();
        vid.url = Some(uploaded.url);
        vid.direct_path = Some(uploaded.direct_path);
        vid.media_key = Some(uploaded.media_key.to_vec());
        vid.file_enc_sha256 = Some(uploaded.file_enc_sha256.to_vec());
        vid.file_sha256 = Some(uploaded.file_sha256.to_vec());
        vid.file_length = Some(uploaded.file_length);
        vid.media_key_timestamp = Some(uploaded.media_key_timestamp);
        vid.mimetype = Some(effective_mime);
        if !caption_owned.is_empty() {
            vid.caption = Some(caption_owned.clone());
        }
        if effective_vo {
            vid.view_once = Some(true);
        }
        vid.context_info = media_context;
        msg.video_message = MessageField::some(vid);
    } else if is_audio {
        let mut aud = wa::message::AudioMessage::default();
        aud.url = Some(uploaded.url);
        aud.direct_path = Some(uploaded.direct_path);
        aud.media_key = Some(uploaded.media_key.to_vec());
        aud.file_enc_sha256 = Some(uploaded.file_enc_sha256.to_vec());
        aud.file_sha256 = Some(uploaded.file_sha256.to_vec());
        aud.file_length = Some(uploaded.file_length);
        aud.media_key_timestamp = Some(uploaded.media_key_timestamp);
        aud.mimetype = Some(effective_mime);
        aud.context_info = forwarded_context_info(forwarding_score);
        msg.audio_message = MessageField::some(aud);
    } else {
        let mut doc = wa::message::DocumentMessage::default();
        doc.url = Some(uploaded.url);
        doc.direct_path = Some(uploaded.direct_path);
        doc.media_key = Some(uploaded.media_key.to_vec());
        doc.file_enc_sha256 = Some(uploaded.file_enc_sha256.to_vec());
        doc.file_sha256 = Some(uploaded.file_sha256.to_vec());
        doc.file_length = Some(uploaded.file_length);
        doc.media_key_timestamp = Some(uploaded.media_key_timestamp);
        doc.mimetype = Some(effective_mime);
        doc.file_name = Some(filename);
        if !caption_owned.is_empty() {
            doc.caption = Some(caption_owned);
        }
        if let Some((thumb_jpg, tw, th, pages)) = pdf_meta {
            doc.page_count = Some(pages);
            doc.jpeg_thumbnail = Some(thumb_jpg);
            doc.thumbnail_width = Some(tw);
            doc.thumbnail_height = Some(th);
        }
        doc.context_info = media_context;
        msg.document_message = MessageField::some(doc);
    }

    if effective_vo {
        msg = wrap_outgoing_view_once(msg, false);
    }

    let real_id = send_message_with_retry(client, jid, msg)
        .await
        .map_err(|e| format!("Send failed: {e}"))?;
    Ok((real_id, expanded_caption))
}

fn is_retryable_send_error_str(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("bad-request")
        || lower.contains("code=400")
        || lower.contains("code=401")
        || lower.contains("code=404")
        || lower.contains("code=409")
        || lower.contains("code=421")
        || lower.contains("code=500")
        || lower.contains("code=503")
        || lower.contains("no recipient")
        || lower.contains("primary device")
}

fn is_retryable_send_error(err: &whatsapp_rust::send::SendError) -> bool {
    matches!(
        err,
        whatsapp_rust::send::SendError::NoRecipientDevice(_)
            | whatsapp_rust::send::SendError::PrimaryDeviceRejected(_)
            | whatsapp_rust::send::SendError::Iq(_)
    ) || is_retryable_send_error_str(&err.to_string())
}

async fn send_message_with_retry(
    client: &Client,
    jid: Jid,
    msg: wa::Message,
) -> Result<String, String> {
    match client.send_message(jid.clone(), msg.clone()).await {
        Ok(res) => Ok(res.message_id.to_string()),
        Err(err) if is_retryable_send_error(&err) => {
            warn!(
                to = %jid,
                error = %err,
                "Send failed with stale-state/server error; refreshing devices and retrying"
            );
            let mut opts = whatsapp_rust::send::SendOptions::default()
                .with_device_freshness(whatsapp_rust::Freshness::Refresh);
            if jid.is_group() {
                opts = opts.with_group_metadata_freshness(whatsapp_rust::Freshness::Refresh);
            }
            let req = whatsapp_rust::send::SendRequest::new(&jid, msg).with_options(opts);
            client
                .send(req)
                .await
                .map(|res| res.message_id.to_string())
                .map_err(|e2| e2.to_string())
        }
        Err(err) => Err(err.to_string()),
    }
}

fn prepare_outgoing_image(
    bytes: Vec<u8>,
    ext: &str,
    fallback_mime: &str,
) -> Result<(Vec<u8>, String, Option<u32>, Option<u32>, Vec<u8>), String> {
    if ext == "gif" {
        let dims = image::load_from_memory(&bytes).ok().map(|img| img.dimensions());
        let thumb = encode_small_jpeg_thumb(&bytes);
        return Ok((
            bytes,
            "image/gif".to_string(),
            dims.map(|d| d.0),
            dims.map(|d| d.1),
            thumb,
        ));
    }
    if let Some(decoded) = decode_oriented_resized_image(&bytes, 2048) {
        let rgba = decoded.to_rgba8();
        let (w, h) = (rgba.width(), rgba.height());
        let mut rgb = Vec::with_capacity((w as usize).saturating_mul(h as usize).saturating_mul(3));
        for px in rgba.as_raw().chunks_exact(4) {
            let a = u16::from(px[3]);
            if a == 255 {
                rgb.push(px[0]);
                rgb.push(px[1]);
                rgb.push(px[2]);
            } else {
                let inv = 255 - a;
                rgb.push(((u16::from(px[0]) * a + 255 * inv + 127) / 255) as u8);
                rgb.push(((u16::from(px[1]) * a + 255 * inv + 127) / 255) as u8);
                rgb.push(((u16::from(px[2]) * a + 255 * inv + 127) / 255) as u8);
            }
        }
        let mut jpeg = Vec::new();
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 88);
        if enc
            .encode(&rgb, w, h, image::ExtendedColorType::Rgb8)
            .is_ok()
            && !jpeg.is_empty()
        {
            let thumb = encode_small_jpeg_thumb(&jpeg);
            return Ok((jpeg, "image/jpeg".to_string(), Some(w), Some(h), thumb));
        }
    }
    let thumb = encode_small_jpeg_thumb(&bytes);
    Ok((bytes, fallback_mime.to_string(), None, None, thumb))
}

async fn download_sticker_inner(
    client: &Client,
    stickers_dir: &Path,
    sticker: &SavedSticker,
) -> Result<PathBuf, String> {
    let safe_hash = safe_jid_filename(&sticker.filehash);
    let dest = stickers_dir.join(format!("{safe_hash}.webp"));
    if dest.exists() && std::fs::metadata(&dest).map(|m| m.len() > 0).unwrap_or(false) {
        return Ok(dest);
    }

    let media_key = sticker
        .media_key
        .as_deref()
        .filter(|k| k.len() == 32)
        .ok_or_else(|| "Missing or invalid media_key".to_string())?;
    let file_sha256 = sticker
        .file_sha256
        .as_deref()
        .filter(|h| h.len() == 32)
        .ok_or_else(|| "Missing or invalid file_sha256".to_string())?;

    let by_sha = stickers_dir.join(format!("{}.webp", crate::cache::hex_hash(file_sha256)));
    if by_sha.exists() && std::fs::metadata(&by_sha).map(|m| m.len() > 0).unwrap_or(false) {
        return Ok(by_sha);
    }

    let now_secs = chrono::Utc::now().timestamp();
    let mut last_err = String::from("Sticker link expired on CDN");
    let mut downloaded_bytes: Option<Vec<u8>> = None;

    if let (Some(direct_path), Some(file_enc_sha256)) = (
        sticker.direct_path.as_deref(),
        sticker.file_enc_sha256.as_deref().filter(|h| h.len() == 32),
    ) && !is_direct_path_expired(direct_path, now_secs)
    {
        match DownloadParams::encrypted(
            direct_path,
            media_key,
            file_sha256,
            file_enc_sha256,
            sticker.file_length,
            MediaType::Sticker,
        ) {
            Ok(params) => match client.download(&params, DownloadLimits::default()).await {
                Ok(bytes) if !bytes.is_empty() => {
                    downloaded_bytes = Some(bytes);
                }
                Ok(_) => {
                    last_err = "Downloaded empty sticker payload".to_string();
                }
                Err(e) => {
                    last_err = format!("Sticker download failed: {e}");
                }
            },
            Err(e) => {
                last_err = format!("Invalid sticker download params: {e}");
            }
        }
    }

    if downloaded_bytes.is_none()
        && let Some(origin) = &sticker.origin
        && let Ok(key_arr) = <[u8; 32]>::try_from(media_key)
        && let Ok(chat_jid) = origin.chat_jid.parse::<Jid>()
        && let Ok(msg_id) = MessageId::new(&origin.msg_id)
    {
        let sender_jid = (!origin.from_me && !origin.sender_jid.is_empty())
            .then(|| origin.sender_jid.parse::<Jid>().ok())
            .flatten();
        if let Ok(target) = MessageRef::new(&chat_jid, msg_id, sender_jid.as_ref(), origin.from_me) {
            let req = MediaReuploadRequest {
                target,
                media_key: &key_arr,
            };
            match tokio::time::timeout(
                std::time::Duration::from_secs(12),
                client.media_reupload().request(&req),
            )
            .await
            {
                Ok(Ok(MediaRetryResult::Success {
                    direct_path: fresh_dp,
                    ..
                })) => {
                    match DownloadParams::reupload(
                        &fresh_dp,
                        media_key,
                        file_sha256,
                        sticker.file_length,
                        MediaType::Sticker,
                    ) {
                        Ok(params) => match client.download(&params, DownloadLimits::default()).await {
                            Ok(bytes) if !bytes.is_empty() => {
                                downloaded_bytes = Some(bytes);
                            }
                            Ok(_) => {
                                last_err = "Downloaded empty reuploaded sticker".to_string();
                            }
                            Err(e) => {
                                last_err = format!("Reuploaded sticker download failed: {e}");
                            }
                        },
                        Err(e) => {
                            last_err = format!("Invalid reupload download params: {e}");
                        }
                    }
                }
                Ok(Ok(other)) => {
                    last_err = format!("Sticker reupload unavailable: {other:?}");
                }
                Ok(Err(e)) => {
                    last_err = format!("Sticker reupload failed: {e}");
                }
                Err(_) => {
                    last_err = "Sticker reupload timed out".to_string();
                }
            }
        }
    }

    let bytes = downloaded_bytes.ok_or(last_err)?;
    let stickers_owned = stickers_dir.to_path_buf();
    tokio::task::spawn_blocking(move || -> Result<PathBuf, String> {
        std::fs::create_dir_all(&stickers_owned)
            .map_err(|e| format!("Create stickers dir failed: {e}"))?;
        let _ = safe_hash;
        atomic_write_bytes(&dest, &bytes).map_err(|e| format!("Write sticker failed: {e}"))?;
        Ok(dest)
    })
    .await
    .map_err(|e| format!("Write task failed: {e}"))?
}

struct MediaReuploadTarget<'a> {
    chat_jid: &'a str,
    msg_id: &'a str,
    sender_jid: &'a str,
    from_me: bool,
}

pub(crate) fn friendly_media_download_error(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("403")
        || lower.contains("404")
        || lower.contains("410")
        || lower.contains("mediafailure")
        || lower.contains("rejected the media reference")
        || lower.contains("expired")
        || lower.contains("timed out")
        || lower.contains("reupload")
    {
        "Media expired on WhatsApp servers and could not be refreshed. Open this chat on your phone and click to retry."
            .to_string()
    } else {
        raw.to_string()
    }
}

async fn try_download_via_reupload(
    client: &Client,
    media: &MediaAttachment,
    media_type: MediaType,
    target: MediaReuploadTarget<'_>,
) -> Result<Vec<u8>, String> {
    let media_key = media
        .media_key
        .as_deref()
        .filter(|k| k.len() == 32)
        .ok_or_else(|| "Missing media key for reupload".to_string())?;
    let file_sha256 = media
        .file_sha256
        .as_deref()
        .filter(|h| h.len() == 32)
        .ok_or_else(|| "Missing file_sha256 for reupload".to_string())?;
    let key_arr = <[u8; 32]>::try_from(media_key)
        .map_err(|_| "Invalid media key length for reupload".to_string())?;
    let chat_jid: Jid = target
        .chat_jid
        .parse()
        .map_err(|e| format!("Invalid chat JID for reupload: {e}"))?;
    let msg_id = MessageId::new(target.msg_id)
        .map_err(|e| format!("Invalid message id for reupload: {e}"))?;
    let sender_jid = (!target.from_me && !target.sender_jid.is_empty())
        .then(|| target.sender_jid.parse::<Jid>().ok())
        .flatten();
    let msg_ref = MessageRef::new(&chat_jid, msg_id, sender_jid.as_ref(), target.from_me)
        .map_err(|e| format!("Cannot address message for reupload: {e}"))?;
    let req = MediaReuploadRequest {
        target: msg_ref,
        media_key: &key_arr,
    };
    let retry_res = tokio::time::timeout(
        std::time::Duration::from_secs(15),
        client.media_reupload().request(&req),
    )
    .await
    .map_err(|_| "Media reupload request timed out".to_string())?
    .map_err(|e| format!("Media reupload failed: {e}"))?;

    match retry_res {
        MediaRetryResult::Success { direct_path, .. } => {
            let params = DownloadParams::reupload(
                &direct_path,
                media_key,
                file_sha256,
                media.file_length,
                media_type,
            )
            .map_err(|e| format!("Invalid reupload download params: {e}"))?;
            let bytes = client
                .download(&params, DownloadLimits::default())
                .await
                .map_err(|e| format!("Reuploaded media download failed: {e}"))?;
            if bytes.is_empty() {
                Err("Downloaded empty reuploaded media".to_string())
            } else {
                Ok(bytes)
            }
        }
        other => Err(format!("Media reupload unavailable: {other:?}")),
    }
}

async fn download_media_bytes_inner(
    client: &Client,
    media: &MediaAttachment,
    reupload: Option<MediaReuploadTarget<'_>>,
) -> Result<Vec<u8>, String> {
    let media_type = match media.kind {
        MediaKind::Image => MediaType::Image,
        MediaKind::Video => MediaType::Video,
        MediaKind::Audio => MediaType::Audio,
        MediaKind::Document => MediaType::Document,
        MediaKind::Sticker => MediaType::Sticker,
    };

    let now_secs = chrono::Utc::now().timestamp();
    let mut direct_err: Option<String> = None;

    if let Some(direct_path) = media.direct_path.as_deref()
        && !is_direct_path_expired(direct_path, now_secs)
    {
        let params_res = if let (Some(media_key), Some(file_sha256), Some(file_enc_sha256)) = (
            media.media_key.as_deref(),
            media.file_sha256.as_deref(),
            media.file_enc_sha256.as_deref(),
        ) {
            DownloadParams::encrypted(
                direct_path,
                media_key,
                file_sha256,
                file_enc_sha256,
                media.file_length,
                media_type,
            )
        } else if let Some(file_sha256) = media.file_sha256.as_deref() {
            DownloadParams::plaintext(direct_path, file_sha256, media.file_length, media_type)
        } else {
            return Err("Missing media decryption keys or digest".to_string());
        }
        .map_err(|e| format!("Invalid download params: {e}"));

        match params_res {
            Ok(params) => match client.download(&params, DownloadLimits::default()).await {
                Ok(bytes) if !bytes.is_empty() => return Ok(bytes),
                Ok(_) => direct_err = Some("Downloaded empty media payload".to_string()),
                Err(e) => direct_err = Some(format!("Download failed: {e}")),
            },
            Err(e) => direct_err = Some(e),
        }
    } else if media.direct_path.is_some() {
        direct_err = Some("Media link expired on CDN".to_string());
    }

    if let Some(target) = reupload {
        match try_download_via_reupload(client, media, media_type, target).await {
            Ok(bytes) => return Ok(bytes),
            Err(reup_err) => {
                let raw = direct_err.unwrap_or_else(|| reup_err.clone());
                warn!("Media download + reupload failed (direct={raw}, reupload={reup_err})");
                return Err(friendly_media_download_error(&format!("{raw} ({reup_err})")));
            }
        }
    }

    Err(friendly_media_download_error(
        &direct_err.unwrap_or_else(|| "Missing direct_path".to_string()),
    ))
}

fn parse_status_recipients(client: &Client, raw: &[String]) -> Vec<Jid> {
    let mut out: Vec<Jid> = raw
        .iter()
        .filter_map(|s| s.parse::<Jid>().ok())
        .filter(|j| !j.is_group() && !j.is_newsletter() && !j.is_status_broadcast())
        .collect();
    if let Some(own) = client.pn()
        && !out.iter().any(|j| j == &own)
    {
        out.push(own);
    }
    out
}

fn encode_small_jpeg_thumb(bytes: &[u8]) -> Vec<u8> {
    let Some(img) = decode_oriented_resized_image(bytes, 128) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let rgb = img.to_rgb8();
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 70);
    if enc
        .encode(rgb.as_raw(), rgb.width(), rgb.height(), image::ExtendedColorType::Rgb8)
        .is_ok()
    {
        out
    } else {
        Vec::new()
    }
}

async fn download_media_inner(
    client: &Client,
    media_dir: &Path,
    msg_id: &str,
    media: &MediaAttachment,
    reupload: Option<MediaReuploadTarget<'_>>,
) -> Result<PathBuf, String> {
    let bytes = download_media_bytes_inner(client, media, reupload).await?;

    let safe_name: String = media
        .filename
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let safe_id: String = msg_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    let is_image = media.kind == MediaKind::Image;
    let media_dir_owned = media_dir.to_path_buf();
    let dest = tokio::task::spawn_blocking(move || -> Result<PathBuf, String> {
        std::fs::create_dir_all(&media_dir_owned)
            .map_err(|e| format!("Create media dir failed: {e}"))?;
        let dest = media_dir_owned.join(format!("{safe_id}_{safe_name}"));
        atomic_write_bytes(&dest, &bytes).map_err(|e| format!("Write media failed: {e}"))?;
        if is_image && bytes.len() > 48 * 1024
            && let Some(prev) = media_preview_path(&dest)
            && !prev.exists()
            && let Some(img) = decode_oriented_resized_image(&bytes, 720)
        {
            write_jpeg_preview_atomic(&img, &prev);
        }
        Ok(dest)
    })
    .await
    .map_err(|e| format!("Write task failed: {e}"))??;
    Ok(dest)
}

fn build_desktop_device_props() -> DevicePropsOverride {
    let mut hs_cfg = default_history_sync_config();
    hs_cfg.full_sync_days_limit = Some(365);
    hs_cfg.full_sync_size_mb_limit = Some(2048);
    hs_cfg.storage_quota_mb = Some(2048);
    hs_cfg.recent_sync_days_limit = Some(90);
    hs_cfg.on_demand_ready = Some(true);
    hs_cfg.complete_on_demand_ready = Some(true);
    hs_cfg.initial_sync_max_messages_per_chat = Some(200);
    hs_cfg.support_inline_contacts = Some(true);

    DevicePropsOverride::new()
        .with_os("Windows")
        .with_platform_type(wa::device_props::PlatformType::UWP)
        .with_require_full_sync(true)
        .with_history_sync_config(hs_cfg)
}

fn should_skip_history_conversation(conv: &wa::Conversation) -> bool {
    let jid = conv.id.as_str();
    jid.is_empty()
        || jid == "status@broadcast"
        || jid.ends_with("@newsletter")
        || conv.is_parent_group.unwrap_or(false)
}

#[allow(clippy::type_complexity)]
fn extract_history_sync(
    lazy: &whatsapp_rust::wacore::types::events::LazyHistorySync,
    media_dir: &Path,
) -> (
    Vec<ChatSummary>,
    Vec<ChatMessage>,
    Vec<(String, String)>,
    Vec<SyncedContact>,
    Vec<(String, String)>,
    Vec<SavedSticker>,
    Vec<CallLogEntry>,
) {
    let Some(hs) = lazy.get() else {
        return (
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
        );
    };

    let mut push_names = Vec::new();
    let mut contacts = Vec::new();
    let mut lid_mappings = Vec::new();
    let mut recent_stickers = Vec::new();
    let mut call_logs = Vec::new();

    for rec in &hs.call_log_records {
        let is_incoming = rec.is_incoming.unwrap_or(false);
        let from_me = !is_incoming;
        let creator_stripped = rec
            .call_creator_jid
            .as_deref()
            .map(crate::cache::strip_device_suffix)
            .filter(|s| !s.is_empty());
        let peer_jid = if let Some(group) = rec
            .group_jid
            .as_deref()
            .map(crate::cache::strip_device_suffix)
            .filter(|s| !s.is_empty() && !crate::cache::is_ephemeral_call_room_jid(s))
        {
            group
        } else if is_incoming {
            creator_stripped.clone().unwrap_or_default()
        } else {
            rec.participants
                .iter()
                .filter_map(|p| p.user_jid.as_deref())
                .map(crate::cache::strip_device_suffix)
                .find(|u| !u.is_empty() && creator_stripped.as_deref() != Some(u.as_str()))
                .or(creator_stripped)
                .unwrap_or_default()
        };
        if peer_jid.is_empty() {
            continue;
        }
        let ts = normalize_unix_secs(rec.start_time.unwrap_or(0));
        let call_id = rec
            .call_id
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("hist_{ts}_{peer_jid}"));
        let duration_secs = rec
            .duration
            .and_then(|d| u32::try_from(d).ok())
            .filter(|&d| d > 0);
        call_logs.push(CallLogEntry {
            call_id,
            peer_jid,
            from_me,
            is_video: rec.is_video.unwrap_or(false),
            timestamp: ts,
            duration_secs,
            outcome: map_call_log_result(rec.call_result),
        });
    }

    for p in &hs.pushnames {
        if let (Some(id), Some(name)) = (&p.id, &p.pushname)
            && !name.trim().is_empty()
        {
            push_names.push((id.clone(), name.clone()));
        }
    }

    for mapping in &hs.phone_number_to_lid_mappings {
        if let (Some(lid), Some(pn)) = (&mapping.lid_jid, &mapping.pn_jid) {
            lid_mappings.push((lid.clone(), pn.clone()));
        }
    }

    for c in &hs.inline_contacts {
        let name = c
            .full_name
            .as_deref()
            .or(c.first_name.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(n) = name
            && let Some(primary) = c.pn_jid.as_deref().or(c.lid_jid.as_deref())
        {
            contacts.push(SyncedContact {
                jid: primary.to_string(),
                pn_jid: c.pn_jid.clone(),
                lid_jid: c.lid_jid.clone(),
                name: n.to_string(),
            });
        }
        if let (Some(lid), Some(pn)) = (&c.lid_jid, &c.pn_jid) {
            lid_mappings.push((lid.clone(), pn.clone()));
        }
    }

    for stk in &hs.recent_stickers {
        if let Some(direct_path) = stk.direct_path.clone() {
            let filehash = stk
                .image_hash
                .clone()
                .or_else(|| stk.file_sha256.as_ref().map(|h| crate::cache::hex_hash(h)))
                .unwrap_or_default();
            if !filehash.is_empty() {
                recent_stickers.push(SavedSticker {
                    filehash,
                    direct_path: Some(direct_path),
                    media_key: stk.media_key.clone(),
                    file_sha256: stk.file_sha256.clone(),
                    file_enc_sha256: stk.file_enc_sha256.clone(),
                    file_length: stk.file_length.unwrap_or(0),
                    mimetype: stk
                        .mimetype
                        .clone()
                        .unwrap_or_else(|| "image/webp".to_string()),
                    local_path: None,
                    is_favorite: false,
                    origin: None,
                    downloading: false,
                });
            }
        }
    }

    let mut chats = Vec::new();
    let mut messages = Vec::new();

    for conv in &hs.conversations {
        if should_skip_history_conversation(conv) {
            continue;
        }
        let jid = conv.id.clone();
        if let (Some(lid), Some(pn)) = (&conv.lid_jid, &conv.pn_jid) {
            lid_mappings.push((lid.clone(), pn.clone()));
        } else if jid.ends_with("@lid")
            && let Some(pn) = &conv.pn_jid
        {
            lid_mappings.push((jid.clone(), pn.clone()));
        } else if let Some(lid) = &conv.lid_jid
            && jid.ends_with("@s.whatsapp.net")
        {
            lid_mappings.push((lid.clone(), jid.clone()));
        }

        let is_group = jid.ends_with("@g.us");
        if !is_group
            && let Some(saved_name) = conv
                .name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            contacts.push(SyncedContact {
                jid: jid.clone(),
                pn_jid: conv.pn_jid.clone(),
                lid_jid: conv.lid_jid.clone(),
                name: saved_name.to_string(),
            });
        }
        let name = conv
            .name
            .as_deref()
            .or(conv.display_name.as_deref())
            .filter(|s| !s.trim().is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| jid_display_fallback(&jid));

        let conv_ts = conv
            .last_msg_timestamp
            .or(conv.conversation_timestamp)
            .map(|v| normalize_unix_secs(v as i64))
            .unwrap_or(0);
        let participants: Vec<GroupMember> = if is_group {
            conv.participant
                .iter()
                .filter_map(|p| {
                    let ujid = crate::cache::strip_device_suffix(&p.user_jid);
                    if ujid.is_empty() {
                        return None;
                    }
                    let is_superadmin = matches!(
                        p.rank,
                        Some(wa::group_participant::Rank::SUPERADMIN)
                    );
                    let is_admin = is_superadmin
                        || matches!(p.rank, Some(wa::group_participant::Rank::ADMIN));
                    Some(GroupMember {
                        jid: ujid,
                        phone_jid: None,
                        is_admin,
                        is_superadmin,
                    })
                })
                .collect()
        } else {
            Vec::new()
        };
        let mut latest_msg_ts = 0_i64;
        let mut latest_snippet = String::new();
        let mut latest_from_me = None;
        let mut latest_sender_jid = None;
        let mut latest_sender_name = None;

        let mut conv_start_idx = messages.len();
        let mut pending_edits: Vec<(String, String)> = Vec::new();
        let mut pending_revokes: Vec<String> = Vec::new();
        for hmsg in &conv.messages {
            let Some(web_msg) = hmsg.message.as_option() else {
                continue;
            };
            let Some(key) = web_msg.key.as_option() else {
                continue;
            };
            let msg_id = key.id.clone().unwrap_or_default();
            if msg_id.is_empty() {
                continue;
            }
            let from_me = key.from_me.unwrap_or(false);
            let sender_jid = key
                .participant
                .clone()
                .or_else(|| web_msg.participant.clone())
                .unwrap_or_else(|| jid.clone());
            let sender_name = web_msg
                .push_name
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| jid_display_fallback(&sender_jid));
            let ts = web_msg.message_timestamp.unwrap_or(0) as i64;
            let is_stub_revoked = web_msg.revoke_message_timestamp.is_some()
                || web_msg.message_stub_type == Some(wa::web_message_info::StubType::REVOKE);

            let (text, mut media, quoted_preview, quoted_msg_id, forwarding_score, deleted, poll, contacts) =
                if is_stub_revoked {
                    (
                        "Message deleted".to_string(),
                        None,
                        None,
                        None,
                        0,
                        true,
                        None,
                        Vec::new(),
                    )
                } else if let Some(proto_msg) = web_msg.message.as_option() {
                    let base = proto_msg.get_base_message();
                    if let Some(proto) = base.protocol_message.as_option() {
                        if let Some(edited) = proto.edited_message.as_option()
                            && let Some(target_id) = proto.key.as_option().and_then(|k| k.id.clone())
                        {
                            let (new_text, _, _, _, _) = extract_proto_content(edited);
                            if !new_text.trim().is_empty() {
                                pending_edits.push((target_id, new_text));
                            }
                        } else if proto.r#type == Some(wa::message::protocol_message::Type::REVOKE)
                            && let Some(target_id) = proto.key.as_option().and_then(|k| k.id.clone())
                        {
                            pending_revokes.push(target_id);
                        }
                        continue;
                    }
                    if base.reaction_message.as_option().is_some()
                        || base.poll_update_message.as_option().is_some()
                    {
                        continue;
                    }
                    let (t, m, qp, qi, fwd) = extract_proto_content(proto_msg);
                    let p = extract_poll_data(proto_msg, &sender_jid);
                    let cts = extract_contacts_data(proto_msg);
                    if !is_renderable_message(&t, &m, false) && p.is_none() && cts.is_empty() {
                        continue;
                    }
                    (t, m, qp, qi, fwd, false, p, cts)
                } else {
                    continue;
                };

            if !deleted
                && let Some(proto_msg) = web_msg.message.as_option()
                && let Some(att) = media.as_mut()
                && let Some(bytes) = extract_proto_thumbnail(proto_msg)
            {
                att.thumbnail_path = persist_thumbnail(media_dir, &msg_id, bytes);
            }
            if let Some(att) = media.as_mut()
                && att.view_once
            {
                att.thumbnail_path = None;
            }
            let receipts: Vec<MessageReceipt> = web_msg
                .user_receipt
                .iter()
                .filter_map(|ur| {
                    let user_jid = crate::cache::strip_device_suffix(&ur.user_jid);
                    if user_jid.is_empty() || user_jid.ends_with("@g.us") {
                        return None;
                    }
                    let delivered_at = ur.receipt_timestamp.filter(|&v| v > 0);
                    let read_at = ur.read_timestamp.filter(|&v| v > 0);
                    let played_at = ur.played_timestamp.filter(|&v| v > 0);
                    if delivered_at.is_none() && read_at.is_none() && played_at.is_none() {
                        return None;
                    }
                    Some(MessageReceipt {
                        user_jid,
                        delivered_at,
                        read_at,
                        played_at,
                    })
                })
                .collect();
            let reactions: Vec<(String, String)> = {
                let mut map: HashMap<String, String> = HashMap::new();
                for r in &web_msg.reactions {
                    let emoji = r.text.as_deref().map(str::trim).unwrap_or("");
                    let s_jid = r
                        .key
                        .as_option()
                        .and_then(|k| k.participant.as_deref().or(k.remote_jid.as_deref()))
                        .map(crate::cache::strip_device_suffix)
                        .unwrap_or_default();
                    if !s_jid.is_empty() {
                        if emoji.is_empty() {
                            map.remove(&s_jid);
                        } else {
                            map.insert(s_jid, emoji.to_string());
                        }
                    }
                }
                map.into_iter().collect()
            };
            let status = if from_me {
                if is_group {
                    match web_msg.status {
                        Some(wa::web_message_info::Status::READ)
                        | Some(wa::web_message_info::Status::PLAYED) => MessageStatus::Read,
                        Some(wa::web_message_info::Status::DELIVERY_ACK) => {
                            MessageStatus::Delivered
                        }
                        _ => MessageStatus::Sent,
                    }
                } else if receipts
                    .iter()
                    .any(|r| r.read_at.is_some() || r.played_at.is_some())
                {
                    MessageStatus::Read
                } else if receipts.iter().any(|r| r.delivered_at.is_some()) {
                    MessageStatus::Delivered
                } else {
                    match web_msg.status {
                        Some(wa::web_message_info::Status::READ)
                        | Some(wa::web_message_info::Status::PLAYED) => MessageStatus::Read,
                        Some(wa::web_message_info::Status::DELIVERY_ACK) => {
                            MessageStatus::Delivered
                        }
                        _ => MessageStatus::Sent,
                    }
                }
            } else {
                MessageStatus::Delivered
            };
            if let Some(att) = media.as_mut()
                && att.view_once
            {
                att.view_once_opened = receipts.iter().any(|r| r.played_at.is_some())
                    || web_msg.status == Some(wa::web_message_info::Status::PLAYED)
                    || (!from_me && !att.can_download() && !att.view_once_phone_only);
            }
            let chat_msg = ChatMessage {
                id: msg_id,
                chat_jid: jid.clone(),
                sender_jid,
                sender_name,
                text,
                timestamp: ts,
                from_me,
                media,
                status,
                quoted_preview,
                quoted_msg_id,
                reactions,
                receipts,
                edited: false,
                deleted,
                starred: web_msg.starred.unwrap_or(false),
                forwarding_score,
                poll,
                contacts,
            };
            messages.push(chat_msg);
        }
        if !pending_edits.is_empty() || !pending_revokes.is_empty() {
            for msg in &mut messages[conv_start_idx..] {
                if let Some((_, new_txt)) =
                    pending_edits.iter().rfind(|(tid, _)| tid == &msg.id)
                    && !msg.deleted
                {
                    msg.text = new_txt.clone();
                    msg.edited = true;
                }
                if pending_revokes.iter().any(|tid| tid == &msg.id) {
                    msg.deleted = true;
                    msg.text = "Message deleted".to_string();
                    msg.media = None;
                }
            }
        }
        if let Some(last) = messages[conv_start_idx..]
            .iter()
            .max_by(|a, b| a.timestamp.cmp(&b.timestamp).then_with(|| a.id.cmp(&b.id)))
        {
            latest_msg_ts = last.timestamp;
            latest_snippet = crate::cache::message_snippet(last);
            latest_from_me = Some(last.from_me);
            latest_sender_jid = (!last.sender_jid.is_empty()).then(|| last.sender_jid.clone());
            latest_sender_name =
                (!last.sender_name.trim().is_empty()).then(|| last.sender_name.clone());
        }
        let _ = &mut conv_start_idx;

        let raw_unread = conv.unread_count.unwrap_or(0);
        let unread_count = if raw_unread == 0 && conv.marked_as_unread.unwrap_or(false) {
            1
        } else {
            raw_unread
        };
        let now_secs = chrono::Utc::now().timestamp();
        let muted = is_mute_active(
            conv.mute_end_time.unwrap_or(0) != 0,
            conv.mute_end_time.map(|v| v as i64),
            now_secs,
        );

        let pinned_ts = conv.pinned.unwrap_or(0) as i64;
        chats.push(ChatSummary {
            jid,
            name,
            is_group,
            last_message: latest_snippet,
            last_timestamp: conv_ts.max(latest_msg_ts),
            last_from_me: latest_from_me,
            last_sender_jid: latest_sender_jid,
            last_sender_name: latest_sender_name,
            unread_count,
            pinned: pinned_ts > 0,
            pinned_at: pinned_ts,
            muted,
            archived: conv.archived.unwrap_or(false),
            participants,
            community_parent_jid: conv
                .parent_group_id
                .as_deref()
                .map(crate::cache::strip_device_suffix)
                .filter(|s| !s.is_empty()),
            ..Default::default()
        });
    }

    (
        chats,
        messages,
        push_names,
        contacts,
        lid_mappings,
        recent_stickers,
        call_logs,
    )
}

fn summarize_quoted_message(msg: &wa::Message) -> Option<String> {
    let (text, media, _, _, _) = extract_proto_content(msg);
    let raw = if let Some(m) = media.as_ref().filter(|m| m.view_once) {
        let label = m.view_once_snippet_label();
        if text.trim().is_empty() {
            label.to_string()
        } else {
            format!("{label}: {}", text.trim())
        }
    } else if !text.trim().is_empty() {
        text
    } else if let Some(m) = media {
        format!("[{}]", m.kind.label())
    } else {
        return None;
    };
    let clean = raw.replace('\n', " ");
    let clipped: String = clean.chars().take(72).collect();
    if clean.chars().count() > 72 {
        Some(format!("{clipped}..."))
    } else {
        Some(clipped)
    }
}

fn extract_forwarding_score(ctx: Option<&wa::ContextInfo>) -> u32 {
    let Some(c) = ctx else { return 0 };
    let score = c.forwarding_score.unwrap_or(0);
    if score > 0 {
        score
    } else if c.is_forwarded.unwrap_or(false) {
        1
    } else {
        0
    }
}

fn forwarded_context_info(forwarding_score: u32) -> MessageField<wa::ContextInfo> {
    build_media_context_info(forwarding_score, Vec::new(), None)
}

fn build_media_context_info(
    forwarding_score: u32,
    mentioned_jids: Vec<String>,
    non_jid_mentions: Option<u32>,
) -> MessageField<wa::ContextInfo> {
    if forwarding_score == 0 && mentioned_jids.is_empty() && non_jid_mentions.is_none() {
        return MessageField::none();
    }
    let mut ctx = wa::ContextInfo::default();
    if forwarding_score > 0 {
        ctx.is_forwarded = Some(true);
        ctx.forwarding_score = Some(forwarding_score);
    }
    if !mentioned_jids.is_empty() {
        ctx.mentioned_jid = mentioned_jids;
    }
    if let Some(flag) = non_jid_mentions {
        ctx.non_jid_mentions = Some(flag);
    }
    MessageField::some(ctx)
}

fn extract_context_meta(ctx: Option<&wa::ContextInfo>) -> (Option<String>, Option<String>, u32) {
    let preview = ctx
        .and_then(|c| c.quoted_message.as_option())
        .and_then(summarize_quoted_message);
    let stanza_id = ctx
        .and_then(|c| c.stanza_id.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    (preview, stanza_id, extract_forwarding_score(ctx))
}

fn probe_thumbnail_dimensions(bytes: Option<&[u8]>) -> (Option<u32>, Option<u32>) {
    let Some(raw) = bytes.filter(|b| !b.is_empty()) else {
        return (None, None);
    };
    let Ok(reader) = image::ImageReader::new(std::io::Cursor::new(raw)).with_guessed_format() else {
        return (None, None);
    };
    match reader.into_dimensions() {
        Ok((w, h)) if w > 0 && h > 0 => (Some(w), Some(h)),
        _ => (None, None),
    }
}

fn extract_proto_thumbnail(msg: &wa::Message) -> Option<&[u8]> {
    if msg.is_view_once() {
        return None;
    }
    let base = msg.get_base_message();
    base.image_message
        .as_option()
        .and_then(|i| i.jpeg_thumbnail.as_deref())
        .or_else(|| {
            base.video_message
                .as_option()
                .and_then(|v| v.jpeg_thumbnail.as_deref())
        })
        .or_else(|| {
            base.ptv_message
                .as_option()
                .and_then(|v| v.jpeg_thumbnail.as_deref())
        })
        .or_else(|| {
            base.document_message
                .as_option()
                .and_then(|d| d.jpeg_thumbnail.as_deref())
        })
        .filter(|b| !b.is_empty())
}

fn persist_thumbnail(media_dir: &Path, msg_id: &str, bytes: &[u8]) -> Option<PathBuf> {
    if bytes.is_empty() || msg_id.is_empty() {
        return None;
    }
    let safe_id: String = msg_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    if safe_id.is_empty() {
        return None;
    }
    let _ = std::fs::create_dir_all(media_dir);
    let path = media_dir.join(format!("thumb_{safe_id}.jpg"));
    if !path.exists() {
        atomic_write_bytes(&path, bytes).ok()?;
    }
    Some(path)
}

fn normalize_unix_secs(ts: i64) -> i64 {
    if ts > 1_000_000_000_000 {
        ts / 1000
    } else {
        ts
    }
}

fn is_mute_active(muted_flag: bool, mute_end_ts: Option<i64>, now_secs: i64) -> bool {
    if !muted_flag {
        return false;
    }
    match mute_end_ts {
        None | Some(0) | Some(-1) => true,
        Some(raw) => normalize_unix_secs(raw) > now_secs,
    }
}

fn extract_sync_range_ts(range: Option<&SyncActionMessageRange>) -> Option<i64> {
    range
        .and_then(|r| r.last_message_timestamp)
        .filter(|&v| v > 0)
        .map(normalize_unix_secs)
}

fn extract_proto_content(
    msg: &wa::Message,
) -> (
    String,
    Option<MediaAttachment>,
    Option<String>,
    Option<String>,
    u32,
) {
    let is_view_once = msg.is_view_once();
    let base = msg.get_base_message();

    if base.protocol_message.as_option().is_some()
        || base.reaction_message.as_option().is_some()
    {
        return (String::new(), None, None, None, 0);
    }

    if let Some(ext) = base.extended_text_message.as_option() {
        let (quoted, quoted_id, fwd) = extract_context_meta(ext.context_info.as_option());
        let text = ext.text.clone().unwrap_or_default();
        return (text, None, quoted, quoted_id, fwd);
    }

    if let Some(text) = base.text_content() {
        return (text.to_string(), None, None, None, 0);
    }

    if let Some(img) = base.image_message.as_option() {
        let (quoted, quoted_id, fwd) = extract_context_meta(img.context_info.as_option());
        let caption = img.caption.clone().filter(|s| !s.trim().is_empty());
        let text = caption.clone().unwrap_or_default();
        let (tw, th) = probe_thumbnail_dimensions(img.jpeg_thumbnail.as_deref());
        let width = img.width.filter(|&v| v > 0).or(tw);
        let height = img.height.filter(|&v| v > 0).or(th);
        let mime = img
            .mimetype
            .clone()
            .unwrap_or_else(|| "image/jpeg".to_string());
        let ext = if mime.contains("png") {
            "png"
        } else if mime.contains("webp") {
            "webp"
        } else {
            "jpg"
        };
        return (
            text,
            Some(MediaAttachment {
                kind: MediaKind::Image,
                filename: format!("image.{ext}"),
                mime_type: mime,
                caption,
                local_path: None,
                thumbnail_path: None,
                width,
                height,
                direct_path: img.direct_path.clone(),
                media_key: img.media_key.clone(),
                file_sha256: img.file_sha256.clone(),
                file_enc_sha256: img.file_enc_sha256.clone(),
                file_length: img.file_length.unwrap_or(0),
                view_once: is_view_once,
                view_once_opened: false,
                view_once_phone_only: false,
                duration_secs: None,
                video_note: false,
                gif_playback: false,
                page_count: None,
                downloading: false,
            }),
            quoted,
            quoted_id,
            fwd,
        );
    }

    if let Some(doc) = base.document_message.as_option() {
        let (quoted, quoted_id, fwd) = extract_context_meta(doc.context_info.as_option());
        let caption = doc.caption.clone().filter(|s| !s.trim().is_empty());
        let text = caption.clone().unwrap_or_default();
        let filename = doc
            .file_name
            .clone()
            .or_else(|| doc.title.clone())
            .unwrap_or_else(|| "document.bin".to_string());
        let (tw, th) = probe_thumbnail_dimensions(doc.jpeg_thumbnail.as_deref());
        let t_width = doc.thumbnail_width.filter(|&v| v > 0).or(tw);
        let t_height = doc.thumbnail_height.filter(|&v| v > 0).or(th);
        return (
            text,
            Some(MediaAttachment {
                kind: MediaKind::Document,
                filename,
                mime_type: doc
                    .mimetype
                    .clone()
                    .unwrap_or_else(|| "application/octet-stream".to_string()),
                caption,
                local_path: None,
                thumbnail_path: None,
                width: t_width,
                height: t_height,
                direct_path: doc.direct_path.clone(),
                media_key: doc.media_key.clone(),
                file_sha256: doc.file_sha256.clone(),
                file_enc_sha256: doc.file_enc_sha256.clone(),
                file_length: doc.file_length.unwrap_or(0),
                view_once: is_view_once,
                view_once_opened: false,
                view_once_phone_only: false,
                duration_secs: None,
                video_note: false,
                gif_playback: false,
                page_count: doc.page_count.filter(|&p| p > 0),
                downloading: false,
            }),
            quoted,
            quoted_id,
            fwd,
        );
    }

    if let Some(vid) = base
        .video_message
        .as_option()
        .or_else(|| base.ptv_message.as_option())
    {
        let is_ptv = base.video_message.as_option().is_none();
        let (quoted, quoted_id, fwd) = extract_context_meta(vid.context_info.as_option());
        let caption = vid.caption.clone().filter(|s| !s.trim().is_empty());
        let text = caption.clone().unwrap_or_default();
        let (tw, th) = probe_thumbnail_dimensions(vid.jpeg_thumbnail.as_deref());
        let v_width = vid.width.filter(|&v| v > 0).or(tw);
        let v_height = vid.height.filter(|&v| v > 0).or(th);
        return (
            text,
            Some(MediaAttachment {
                kind: MediaKind::Video,
                filename: if is_ptv {
                    "video_note.mp4".to_string()
                } else {
                    "video.mp4".to_string()
                },
                mime_type: vid
                    .mimetype
                    .clone()
                    .unwrap_or_else(|| "video/mp4".to_string()),
                caption,
                local_path: None,
                thumbnail_path: None,
                width: v_width,
                height: v_height,
                direct_path: vid.direct_path.clone(),
                media_key: vid.media_key.clone(),
                file_sha256: vid.file_sha256.clone(),
                file_enc_sha256: vid.file_enc_sha256.clone(),
                file_length: vid.file_length.unwrap_or(0),
                view_once: is_view_once,
                view_once_opened: false,
                view_once_phone_only: false,
                duration_secs: vid.seconds.filter(|&s| s > 0),
                video_note: is_ptv,
                gif_playback: vid.gif_playback.unwrap_or(false),
                page_count: None,
                downloading: false,
            }),
            quoted,
            quoted_id,
            fwd,
        );
    }

    if let Some(aud) = base.audio_message.as_option() {
        let (quoted, quoted_id, fwd) = extract_context_meta(aud.context_info.as_option());
        let label = if aud.ptt.unwrap_or(false) {
            "voice_note.ogg"
        } else {
            "audio.ogg"
        };
        return (
            String::new(),
            Some(MediaAttachment {
                kind: MediaKind::Audio,
                filename: label.to_string(),
                mime_type: aud
                    .mimetype
                    .clone()
                    .unwrap_or_else(|| "audio/ogg".to_string()),
                caption: None,
                local_path: None,
                thumbnail_path: None,
                width: None,
                height: None,
                direct_path: aud.direct_path.clone(),
                media_key: aud.media_key.clone(),
                file_sha256: aud.file_sha256.clone(),
                file_enc_sha256: aud.file_enc_sha256.clone(),
                file_length: aud.file_length.unwrap_or(0),
                view_once: is_view_once,
                view_once_opened: false,
                view_once_phone_only: false,
                duration_secs: aud.seconds.filter(|&s| s > 0),
                video_note: false,
                gif_playback: false,
                page_count: None,
                downloading: false,
            }),
            quoted,
            quoted_id,
            fwd,
        );
    }

    if let Some(stk) = base.sticker_message.as_option() {
        let (quoted, quoted_id, fwd) = extract_context_meta(stk.context_info.as_option());
        return (
            String::new(),
            Some(MediaAttachment {
                kind: MediaKind::Sticker,
                filename: "sticker.webp".to_string(),
                mime_type: stk
                    .mimetype
                    .clone()
                    .unwrap_or_else(|| "image/webp".to_string()),
                caption: None,
                local_path: None,
                thumbnail_path: None,
                width: None,
                height: None,
                direct_path: stk.direct_path.clone(),
                media_key: stk.media_key.clone(),
                file_sha256: stk.file_sha256.clone(),
                file_enc_sha256: stk.file_enc_sha256.clone(),
                file_length: stk.file_length.unwrap_or(0),
                view_once: false,
                view_once_opened: false,
                view_once_phone_only: false,
                duration_secs: None,
                video_note: false,
                gif_playback: false,
                page_count: None,
                downloading: false,
            }),
            quoted,
            quoted_id,
            fwd,
        );
    }

    if let Some(loc) = base.location_message.as_option() {
        let (quoted, quoted_id, fwd) = extract_context_meta(loc.context_info.as_option());
        let title = loc
            .name
            .as_deref()
            .or(loc.address.as_deref())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Shared Location");
        let text = if let (Some(lat), Some(lng)) = (loc.degrees_latitude, loc.degrees_longitude) {
            format!("[Location] {title}\nhttps://maps.google.com/?q={lat:.6},{lng:.6}")
        } else {
            format!("[Location] {title}")
        };
        return (text, None, quoted, quoted_id, fwd);
    }

    if let Some(live) = base.live_location_message.as_option() {
        let (quoted, quoted_id, fwd) = extract_context_meta(live.context_info.as_option());
        let cap = live
            .caption
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|c| format!("[Live Location] {c}"))
            .unwrap_or_else(|| "[Live Location]".to_string());
        return (cap, None, quoted, quoted_id, fwd);
    }

    if let Some(contact) = base.contact_message.as_option() {
        let (quoted, quoted_id, fwd) = extract_context_meta(contact.context_info.as_option());
        let parsed = parse_vcard_contact(
            contact.display_name.as_deref(),
            contact.vcard.as_deref().unwrap_or(""),
        );
        let text = match parsed.phones.first() {
            Some(p) => format!("[Contact] {} ({p})", parsed.display_name),
            None => format!("[Contact] {}", parsed.display_name),
        };
        return (text, None, quoted, quoted_id, fwd);
    }

    if let Some(contacts) = base.contacts_array_message.as_option() {
        let (quoted, quoted_id, fwd) = extract_context_meta(contacts.context_info.as_option());
        let count = contacts.contacts.len();
        let label = contacts
            .display_name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|n| format!("[Contacts] {n} ({count})"))
            .unwrap_or_else(|| {
                if let Some(first) = contacts.contacts.first() {
                    let parsed = parse_vcard_contact(
                        first.display_name.as_deref(),
                        first.vcard.as_deref().unwrap_or(""),
                    );
                    if count > 1 {
                        format!("[Contacts] {} and {} others", parsed.display_name, count - 1)
                    } else {
                        format!("[Contact] {}", parsed.display_name)
                    }
                } else {
                    format!("[Contacts] {count} contacts")
                }
            });
        return (label, None, quoted, quoted_id, fwd);
    }

    if let Some(ev) = base.event_message.as_option() {
        let (quoted, quoted_id, fwd) = extract_context_meta(ev.context_info.as_option());
        let title = ev
            .name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Event");
        let label = if ev.is_canceled.unwrap_or(false) {
            format!("[Event canceled] {title}")
        } else {
            format!("[Event] {title}")
        };
        return (label, None, quoted, quoted_id, fwd);
    }

    if let Some(poll) = base
        .poll_creation_message
        .as_option()
        .or_else(|| base.poll_creation_message_v3.as_option())
        .or_else(|| base.poll_creation_message_v2.as_option())
    {
        let (quoted, quoted_id, fwd) = extract_context_meta(poll.context_info.as_option());
        return (String::new(), None, quoted, quoted_id, fwd);
    }

    if let Some(inv) = base.group_invite_message.as_option() {
        let (quoted, quoted_id, fwd) = extract_context_meta(inv.context_info.as_option());
        let gname = inv
            .group_name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Group");
        let cap = inv
            .caption
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|c| format!("[Group Invite] {gname}: {c}"))
            .unwrap_or_else(|| format!("[Group Invite] {gname}"));
        return (cap, None, quoted, quoted_id, fwd);
    }

    if let Some(btn) = base.buttons_message.as_option() {
        let (quoted, quoted_id, fwd) = extract_context_meta(btn.context_info.as_option());
        let body = btn
            .content_text
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("[Message]");
        return (body.to_string(), None, quoted, quoted_id, fwd);
    }

    if let Some(resp) = base.buttons_response_message.as_option() {
        let (quoted, quoted_id, fwd) = extract_context_meta(resp.context_info.as_option());
        let label = match resp.response.as_ref() {
            Some(wa::message::buttons_response_message::Response::SelectedDisplayText(s))
                if !s.trim().is_empty() =>
            {
                s.as_str()
            }
            _ => resp
                .selected_button_id
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("[Button Reply]"),
        };
        return (label.to_string(), None, quoted, quoted_id, fwd);
    }

    if let Some(list) = base.list_message.as_option() {
        let (quoted, quoted_id, fwd) = extract_context_meta(list.context_info.as_option());
        let text = list
            .title
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| list.description.as_deref().filter(|s| !s.trim().is_empty()))
            .unwrap_or("[List Message]");
        return (text.to_string(), None, quoted, quoted_id, fwd);
    }

    if let Some(resp) = base.list_response_message.as_option() {
        let (quoted, quoted_id, fwd) = extract_context_meta(resp.context_info.as_option());
        let text = resp
            .title
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| resp.description.as_deref().filter(|s| !s.trim().is_empty()))
            .unwrap_or("[List Reply]");
        return (text.to_string(), None, quoted, quoted_id, fwd);
    }

    if let Some(tpl_reply) = base.template_button_reply_message.as_option() {
        let (quoted, quoted_id, fwd) = extract_context_meta(tpl_reply.context_info.as_option());
        let label = tpl_reply
            .selected_display_text
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("[Template Reply]");
        return (label.to_string(), None, quoted, quoted_id, fwd);
    }

    if let Some(inter) = base.interactive_message.as_option() {
        let (quoted, quoted_id, fwd) = extract_context_meta(inter.context_info.as_option());
        let hdr = inter
            .header
            .as_option()
            .and_then(|h| h.title.as_deref())
            .filter(|s| !s.trim().is_empty());
        let body = inter
            .body
            .as_option()
            .and_then(|b| b.text.as_deref())
            .filter(|s| !s.trim().is_empty());
        let text = match (hdr, body) {
            (Some(h), Some(b)) => format!("{h}\n{b}"),
            (Some(h), None) => h.to_string(),
            (None, Some(b)) => b.to_string(),
            (None, None) => "[Interactive Message]".to_string(),
        };
        return (text, None, quoted, quoted_id, fwd);
    }

    if let Some(tpl) = base.template_message.as_option() {
        let (quoted, quoted_id, fwd) = extract_context_meta(tpl.context_info.as_option());
        let text = tpl
            .hydrated_template
            .as_option()
            .and_then(|h| h.hydrated_content_text.as_deref())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("[Template Message]");
        return (text.to_string(), None, quoted, quoted_id, fwd);
    }

    if let Some(prod) = base.product_message.as_option() {
        let (quoted, quoted_id, fwd) = extract_context_meta(prod.context_info.as_option());
        let title = prod
            .product
            .as_option()
            .and_then(|p| p.title.as_deref())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Product");
        let label = prod
            .body
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|b| format!("[Product] {title}: {b}"))
            .unwrap_or_else(|| format!("[Product] {title}"));
        return (label, None, quoted, quoted_id, fwd);
    }

    if let Some(ord) = base.order_message.as_option() {
        let (quoted, quoted_id, fwd) = extract_context_meta(ord.context_info.as_option());
        let title = ord
            .order_title
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Order");
        let items = ord.item_count.unwrap_or(0);
        let label = if items > 0 {
            format!("[Order] {title} ({items} items)")
        } else {
            format!("[Order] {title}")
        };
        return (label, None, quoted, quoted_id, fwd);
    }

    if is_view_once {
        return (
            String::new(),
            Some(build_unavailable_view_once_attachment(None)),
            None,
            None,
            0,
        );
    }

    (String::new(), None, None, None, 0)
}

fn extract_poll_data(msg: &wa::Message, sender_jid: &str) -> Option<PollData> {
    let base = msg.get_base_message();
    let poll = base
        .poll_creation_message
        .as_option()
        .or_else(|| base.poll_creation_message_v3.as_option())
        .or_else(|| base.poll_creation_message_v2.as_option())?;
    let question = poll
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Poll")
        .to_string();
    let options: Vec<String> = poll
        .options
        .iter()
        .filter_map(|o| {
            o.option_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        })
        .collect();
    if options.is_empty() {
        return None;
    }
    let selectable_count = poll.selectable_options_count.unwrap_or(1);
    let message_secret = msg
        .message_context_info
        .as_option()
        .and_then(|c| c.message_secret.clone())
        .or_else(|| base.message_context_info.as_option().and_then(|c| c.message_secret.clone()))
        .or_else(|| poll.enc_key.clone());
    Some(PollData {
        question,
        options,
        selectable_count,
        message_secret,
        creator_jid: sender_jid.to_string(),
        votes: HashMap::new(),
    })
}

fn encode_base64_bytes(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as usize;
        let b1 = chunk.get(1).copied().unwrap_or(0) as usize;
        let b2 = chunk.get(2).copied().unwrap_or(0) as usize;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[(n >> 18) & 0x3f] as char);
        out.push(TABLE[(n >> 12) & 0x3f] as char);
        if chunk.len() > 1 {
            out.push(TABLE[(n >> 6) & 0x3f] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[n & 0x3f] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_and_reaction_produce_no_bubble_text() {
        let mut proto = wa::Message::default();
        proto.protocol_message = MessageField::some(wa::message::ProtocolMessage::default());
        let (text, media, _, _, _) = extract_proto_content(&proto);
        assert!(!is_renderable_message(&text, &media, false));

        let mut react = wa::Message::default();
        let mut r = wa::message::ReactionMessage::default();
        r.text = Some("👍".to_string());
        react.reaction_message = MessageField::some(r);
        let (text2, media2, _, _, _) = extract_proto_content(&react);
        assert!(!is_renderable_message(&text2, &media2, false));
    }

    #[test]
    fn text_and_location_extract_cleanly() {
        let msg = wa::Message::text("Halo iMessage style");
        let (text, media, _, _, _) = extract_proto_content(&msg);
        assert_eq!(text, "Halo iMessage style");
        assert!(media.is_none());

        let mut loc_msg = wa::Message::default();
        let mut loc = wa::message::LocationMessage::default();
        loc.name = Some("Central Station".to_string());
        loc_msg.location_message = MessageField::some(loc);
        let (ltext, _, _, _, _) = extract_proto_content(&loc_msg);
        assert_eq!(ltext, "[Location] Central Station");
    }

    #[test]
    fn extended_text_extracts_quoted_preview_and_stanza_id() {
        let mut ctx = wa::ContextInfo::default();
        ctx.stanza_id = Some("ORIG_MSG_99".to_string());
        ctx.quoted_message = MessageField::some(wa::Message::text("Video lama"));

        let mut ext = wa::message::ExtendedTextMessage::default();
        ext.text = Some("Disini bocil bgt".to_string());
        ext.context_info = MessageField::some(ctx);

        let mut msg = wa::Message::default();
        msg.extended_text_message = MessageField::some(ext);

        let (text, media, qprev, qid, fwd) = extract_proto_content(&msg);
        assert_eq!(text, "Disini bocil bgt");
        assert!(media.is_none());
        assert_eq!(qprev.as_deref(), Some("Video lama"));
        assert_eq!(qid.as_deref(), Some("ORIG_MSG_99"));
        assert_eq!(fwd, 0);
    }

    #[test]
    fn base64_decode_and_webp_encode_work() {
        assert_eq!(decode_base64_bytes("SGVsbG8=").unwrap(), b"Hello");
        assert_eq!(decode_base64_bytes("d2E=").unwrap(), b"wa");

        let img = image::RgbaImage::from_pixel(4, 4, image::Rgba([10, 20, 30, 255]));
        let mut tmp = std::env::temp_dir();
        tmp.push(format!("wa_stk_test_{}.png", std::process::id()));
        img.save_with_format(&tmp, image::ImageFormat::Png).unwrap();
        let webp = prepare_sticker_webp(&tmp).unwrap();
        assert!(webp.starts_with(b"RIFF"));
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn build_text_with_mentions_and_sync_message_range() {
        let m = build_text_or_reply_message(
            "Halo @6281234567890".to_string(),
            None,
            vec!["6281234567890@s.whatsapp.net".to_string()],
            None,
            0,
        );
        let ext = m.extended_text_message.as_option().expect("ExtendedTextMessage expected");
        assert_eq!(ext.text.as_deref(), Some("Halo @6281234567890"));
        assert_eq!(
            ext.context_info.as_option().unwrap().mentioned_jid,
            vec!["6281234567890@s.whatsapp.net".to_string()]
        );
        assert_eq!(ext.context_info.as_option().unwrap().non_jid_mentions, None);

        let member_targets = vec![
            "6281110001@s.whatsapp.net".to_string(),
            "6281110002@s.whatsapp.net".to_string(),
        ];
        let expanded = crate::model::expand_mention_all_text("Rapat sekarang @all", &member_targets);
        let all_msg = build_text_or_reply_message(
            expanded,
            None,
            member_targets,
            None,
            0,
        );
        let all_ext = all_msg
            .extended_text_message
            .as_option()
            .expect("ExtendedTextMessage expected");
        assert_eq!(all_ext.text.as_deref(), Some("Rapat sekarang @6281110001 @6281110002"));
        let all_ctx = all_ext.context_info.as_option().unwrap();
        assert_eq!(all_ctx.mentioned_jid.len(), 2);
        assert_eq!(all_ctx.non_jid_mentions, None);

        let media_ctx = build_media_context_info(
            2,
            vec!["6281110001@s.whatsapp.net".to_string()],
            None,
        );
        let mc = media_ctx.as_option().unwrap();
        assert_eq!(mc.forwarding_score, Some(2));
        assert_eq!(mc.is_forwarded, Some(true));
        assert_eq!(mc.mentioned_jid, vec!["6281110001@s.whatsapp.net".to_string()]);
        assert_eq!(mc.non_jid_mentions, None);

        let dm: Jid = "62811111@s.whatsapp.net".parse().unwrap();
        let dm_range = build_sync_message_range(
            &dm,
            Some((
                1_760_000_500,
                vec![SyncMessageKey {
                    id: "MSG_DM_1".to_string(),
                    from_me: false,
                    sender_jid: dm.to_string(),
                    timestamp: 1_760_000_500,
                }],
            )),
        )
        .unwrap();
        assert_eq!(dm_range.last_message_timestamp, Some(1_760_000_500));
        assert_eq!(dm_range.messages.len(), 1);
        assert_eq!(
            dm_range.messages[0].key.as_option().unwrap().participant,
            None
        );

        let grp: Jid = "120363999@g.us".parse().unwrap();
        let grp_range = build_sync_message_range(
            &grp,
            Some((
                1_760_000_600,
                vec![SyncMessageKey {
                    id: "MSG_GRP_1".to_string(),
                    from_me: false,
                    sender_jid: "6281110000006@s.whatsapp.net".to_string(),
                    timestamp: 1_760_000_600,
                }],
            )),
        )
        .unwrap();
        assert_eq!(grp_range.messages.len(), 1);
        assert_eq!(
            grp_range.messages[0]
                .key
                .as_option()
                .unwrap()
                .participant
                .as_deref(),
            Some("6281110000006@s.whatsapp.net")
        );
    }

    #[test]
    fn desktop_device_props_enables_full_history_and_on_demand_sync() {
        let props = build_desktop_device_props();
        assert_eq!(props.os.as_deref(), Some("Windows"));
        assert_eq!(
            props.platform_type,
            Some(wa::device_props::PlatformType::UWP)
        );
        assert_eq!(props.require_full_sync, Some(true));
        let hs = props
            .history_sync_config
            .as_ref()
            .expect("history_sync_config must be configured");
        assert_eq!(hs.full_sync_days_limit, Some(365));
        assert_eq!(hs.on_demand_ready, Some(true));
        assert_eq!(hs.complete_on_demand_ready, Some(true));
    }

    #[test]
    fn extract_proto_content_handles_video_note_contacts_array_and_event() {
        let mut ptv_msg = wa::Message::default();
        let mut vid = wa::message::VideoMessage::default();
        vid.mimetype = Some("video/mp4".to_string());
        vid.caption = Some("Video note".to_string());
        vid.seconds = Some(14);
        ptv_msg.ptv_message = MessageField::some(vid);
        let (ptxt, pmedia, _, _, _) = extract_proto_content(&ptv_msg);
        assert_eq!(ptxt, "Video note");
        let att = pmedia.expect("Expected video note attachment");
        assert_eq!(att.kind, MediaKind::Video);
        assert_eq!(att.filename, "video_note.mp4");
        assert!(att.is_video_note());
        assert_eq!(att.duration_secs, Some(14));

        let mut gif_msg = wa::Message::default();
        let mut gif = wa::message::VideoMessage::default();
        gif.mimetype = Some("video/mp4".to_string());
        gif.gif_playback = Some(true);
        gif.seconds = Some(3);
        gif_msg.video_message = MessageField::some(gif);
        let (_, gmedia, _, _, _) = extract_proto_content(&gif_msg);
        let gatt = gmedia.expect("Expected gif video attachment");
        assert!(gatt.is_gif_video());
        assert!(!gatt.is_video_note());
        assert_eq!(gatt.duration_secs, Some(3));

        let mut ca_msg = wa::Message::default();
        let mut ca = wa::message::ContactsArrayMessage::default();
        ca.display_name = Some("Panitia Diesnat".to_string());
        ca.contacts = vec![
            wa::message::ContactMessage::default(),
            wa::message::ContactMessage::default(),
        ];
        ca_msg.contacts_array_message = MessageField::some(ca);
        let (ctext, cmedia, _, _, _) = extract_proto_content(&ca_msg);
        assert!(cmedia.is_none());
        assert_eq!(ctext, "[Contacts] Panitia Diesnat (2)");

        let mut ev_msg = wa::Message::default();
        let mut ev = wa::message::EventMessage::default();
        ev.name = Some("Rapat Pleno".to_string());
        ev_msg.event_message = MessageField::some(ev);
        let (etext, emedia, _, _, _) = extract_proto_content(&ev_msg);
        assert!(emedia.is_none());
        assert_eq!(etext, "[Event] Rapat Pleno");
    }

    #[test]
    fn mute_expiry_and_business_group_invite_extraction() {
        assert!(is_mute_active(true, None, 2000));
        assert!(is_mute_active(true, Some(-1), 2000));
        assert!(is_mute_active(true, Some(2500), 2000));
        assert!(!is_mute_active(true, Some(1500), 2000));
        assert!(is_mute_active(true, Some(2_500_000), 2000));
        assert!(!is_mute_active(false, Some(2500), 2000));

        let mut inv_msg = wa::Message::default();
        let mut inv = wa::message::GroupInviteMessage::default();
        inv.group_name = Some("Panitia Diesnat".to_string());
        inv.caption = Some("Gabung sini".to_string());
        inv_msg.group_invite_message = MessageField::some(inv);
        let (itxt, _, _, _, _) = extract_proto_content(&inv_msg);
        assert_eq!(itxt, "[Group Invite] Panitia Diesnat: Gabung sini");

        let mut vo_msg = wa::Message::default();
        let mut img = wa::message::ImageMessage::default();
        img.mimetype = Some("image/jpeg".to_string());
        img.jpeg_thumbnail = Some(vec![1, 2, 3, 4]);
        img.view_once = Some(true);
        vo_msg.image_message = MessageField::some(img);
        let (vtxt, vmedia, _, _, _) = extract_proto_content(&vo_msg);
        assert_eq!(vtxt, "");
        assert!(extract_proto_thumbnail(&vo_msg).is_none());
        let vatt = vmedia.expect("Expected View Once attachment");
        assert!(vatt.view_once);
        assert!(!vatt.view_once_opened);

        let mut vo_cap = wa::Message::default();
        let mut img_cap = wa::message::ImageMessage::default();
        img_cap.mimetype = Some("image/jpeg".to_string());
        img_cap.caption = Some("lihat sebentar".to_string());
        img_cap.view_once = Some(true);
        vo_cap.image_message = MessageField::some(img_cap);
        let (ctxt, cmedia, _, _, _) = extract_proto_content(&vo_cap);
        assert_eq!(ctxt, "lihat sebentar");
        assert!(cmedia.is_some_and(|a| a.view_once));
    }

    #[tokio::test]
    async fn remove_db_files_retry_cleans_db_wal_and_shm() {
        let dir = std::env::temp_dir().join(format!(
            "cinder_rm_db_{}_{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("whatsapp.db");
        let wal = PathBuf::from(format!("{}-wal", db.display()));
        let shm = PathBuf::from(format!("{}-shm", db.display()));
        std::fs::write(&db, b"db").unwrap();
        std::fs::write(&wal, b"wal").unwrap();
        std::fs::write(&shm, b"shm").unwrap();

        let res = remove_db_files_retry(&db).await;
        assert!(res.is_ok(), "remove_db_files_retry must succeed: {res:?}");
        assert!(!db.exists());
        assert!(!wal.exists());
        assert!(!shm.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn should_skip_history_conversation_filters_community_parents_and_newsletters() {
        let mut parent = wa::Conversation::default();
        parent.id = "120363407210681296@g.us".to_string();
        parent.is_parent_group = Some(true);
        assert!(should_skip_history_conversation(&parent));

        let mut subgroup = wa::Conversation::default();
        subgroup.id = "120363427734100218@g.us".to_string();
        subgroup.is_parent_group = Some(false);
        subgroup.parent_group_id = Some("120363407210681296@g.us".to_string());
        assert!(!should_skip_history_conversation(&subgroup));

        let mut news = wa::Conversation::default();
        news.id = "120363111@newsletter".to_string();
        assert!(should_skip_history_conversation(&news));
    }

    #[test]
    fn extract_proto_content_and_outbound_preserve_forwarding_score() {
        let mut ctx_bool = wa::ContextInfo::default();
        ctx_bool.is_forwarded = Some(true);
        let mut ext = wa::message::ExtendedTextMessage::default();
        ext.text = Some("Pesan terusan".to_string());
        ext.context_info = MessageField::some(ctx_bool);
        let mut msg_ext = wa::Message::default();
        msg_ext.extended_text_message = MessageField::some(ext);
        let (_, _, _, _, score_bool) = extract_proto_content(&msg_ext);
        assert_eq!(score_bool, 1);

        let mut ctx_many = wa::ContextInfo::default();
        ctx_many.is_forwarded = Some(true);
        ctx_many.forwarding_score = Some(5);
        let mut img = wa::message::ImageMessage::default();
        img.mimetype = Some("image/jpeg".to_string());
        img.context_info = MessageField::some(ctx_many);
        let mut msg_img = wa::Message::default();
        msg_img.image_message = MessageField::some(img);
        let (_, _, _, _, score_many) = extract_proto_content(&msg_img);
        assert_eq!(score_many, 5);

        let plain = wa::Message::text("hi");
        let (_, _, _, _, score_plain) = extract_proto_content(&plain);
        assert_eq!(score_plain, 0);

        let outbound = build_text_or_reply_message("hi".to_string(), None, vec![], None, 2);
        let out_ext = outbound
            .extended_text_message
            .as_option()
            .expect("Forwarded outbound text must wrap in ExtendedTextMessage");
        let out_ctx = out_ext.context_info.as_option().unwrap();
        assert_eq!(out_ctx.is_forwarded, Some(true));
        assert_eq!(out_ctx.forwarding_score, Some(2));
    }

    #[test]
    fn base64_encode_roundtrips_and_favorite_sticker_sync_value_populates_fields() {
        assert_eq!(encode_base64_bytes(b"Hello"), "SGVsbG8=");
        assert_eq!(encode_base64_bytes(b"wa"), "d2E=");
        let raw_hash: Vec<u8> = (0_u8..32).collect();
        let b64 = encode_base64_bytes(&raw_hash);
        assert_eq!(decode_base64_bytes(&b64).as_deref(), Some(raw_hash.as_slice()));

        let mk = [7_u8; 32];
        let enc = [9_u8; 32];
        let val_fav = build_favorite_sticker_sync_value(
            true,
            Some("/v/t62/test.enc"),
            None,
            Some(&mk),
            Some(&enc),
            Some("image/webp"),
            12345,
            1_700_000_000_000,
        );
        assert_eq!(val_fav.timestamp, Some(1_700_000_000_000));
        let act = val_fav
            .sticker_action
            .as_option()
            .expect("sticker_action must be present");
        assert_eq!(act.is_favorite, Some(true));
        assert_eq!(act.direct_path.as_deref(), Some("/v/t62/test.enc"));
        assert_eq!(
            act.url.as_deref(),
            Some("https://mmg.whatsapp.net/v/t62/test.enc")
        );
        assert_eq!(act.media_key.as_deref(), Some(&mk[..]));
        assert_eq!(act.file_enc_sha256.as_deref(), Some(&enc[..]));
        assert_eq!(act.mimetype.as_deref(), Some("image/webp"));
        assert_eq!(act.file_length, Some(12345));

        let val_unfav = build_favorite_sticker_sync_value(
            false,
            None,
            None,
            None,
            None,
            None,
            0,
            1_700_000_000_123,
        );
        assert_eq!(
            val_unfav.sticker_action.as_option().unwrap().is_favorite,
            Some(false)
        );
    }

    #[test]
    fn friendly_media_download_error_humanizes_cdn_403_and_media_failure() {
        let raw_403 = "Download failed: the CDN rejected the media reference: MediaFailure { preparation: None, iq_kind: None, iq_code: None, http_status: Some(403), io_kind: None, media_validation: false }";
        let friendly = friendly_media_download_error(raw_403);
        assert!(
            friendly.contains("Media expired on WhatsApp servers"),
            "Unexpected friendly message: {friendly}"
        );
        assert!(
            !friendly.contains("MediaFailure {"),
            "Raw MediaFailure debug struct must not leak to user: {friendly}"
        );
        assert_eq!(
            friendly_media_download_error("Disk full while writing file"),
            "Disk full while writing file"
        );
    }

    #[test]
    fn build_text_or_reply_message_sets_remote_jid_for_private_reply_from_group() {
        let reply = ReplyContext {
            msg_id: "3EB0GROUPMSG".to_string(),
            sender_jid: "628111222333@s.whatsapp.net".to_string(),
            text: "Kapan rapat?".to_string(),
            from_me: false,
            remote_chat_jid: Some("120363400000000099@g.us".to_string()),
            remote_chat_name: Some("Panitia".to_string()),
        };
        let msg = build_text_or_reply_message("Jam 7 malam ya".to_string(), Some(reply), vec![], None, 0);
        let ext = msg
            .extended_text_message
            .as_option()
            .expect("Reply must use ExtendedTextMessage");
        let ctx = ext.context_info.as_option().expect("ContextInfo must exist");
        assert_eq!(ctx.stanza_id.as_deref(), Some("3EB0GROUPMSG"));
        assert_eq!(
            ctx.participant.as_deref(),
            Some("628111222333@s.whatsapp.net")
        );
        assert_eq!(
            ctx.remote_jid.as_deref(),
            Some("120363400000000099@g.us")
        );
    }

    #[test]
    fn format_message_notification_suppresses_archived_and_formats_group_with_resolved_mentions() {
        let mut policy = NotifyPolicy::default();
        policy
            .archived_jids
            .insert("628111222333@s.whatsapp.net".to_string());
        policy
            .archived_jids
            .insert("100000000000021@lid".to_string());
        policy.chat_names.insert(
            "120363400000000099@g.us".to_string(),
            "Event Committee 2026".to_string(),
        );
        policy
            .chat_names
            .insert("6285511223344@s.whatsapp.net".to_string(), "Dina".to_string());
        policy
            .mention_names
            .insert("100000000000021".to_string(), "Rina".to_string());
        policy
            .mention_names
            .insert("100000000000022".to_string(), "Budi".to_string());

        let base_msg = |chat_jid: &str, sender_jid: &str, sender_name: &str, text: &str| {
            ChatMessage {
                id: "m1".to_string(),
                chat_jid: chat_jid.to_string(),
                sender_jid: sender_jid.to_string(),
                sender_name: sender_name.to_string(),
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
            }
        };

        let archived_dm = base_msg(
            "100000000000021@lid",
            "100000000000021@lid",
            "Rina",
            "Halo arsip",
        );
        assert!(format_message_notification(&policy, &archived_dm).is_none());

        let group_msg = base_msg(
            "120363400000000099@g.us",
            "100000000000023@lid",
            "Alex",
            "Halo @100000000000021 dan @100000000000022 email a@123456789012.com",
        );
        let (title, body, _) =
            format_message_notification(&policy, &group_msg).expect("group notif");
        assert_eq!(title, "Event Committee 2026");
        assert_eq!(
            body,
            "Alex: Halo @Rina dan @Budi email a@123456789012.com"
        );

        let dm_msg = base_msg(
            "6285511223344@s.whatsapp.net",
            "6285511223344@s.whatsapp.net",
            "",
            "Cek @100000000000021",
        );
        let (dm_title, dm_body, _) =
            format_message_notification(&policy, &dm_msg).expect("dm notif");
        assert_eq!(dm_title, "Dina");
        assert_eq!(dm_body, "Cek @Rina");

        policy.hide_notif_content = true;
        let (priv_title, priv_body, _) =
            format_message_notification(&policy, &group_msg).expect("privacy notif");
        assert_eq!(priv_title, "Cinder");
        assert_eq!(priv_body, "New message");
    }

    #[test]
    fn unavailable_and_empty_view_once_messages_extract_and_notify_cleanly() {
        let generic_att = build_unavailable_view_once_attachment(None);
        assert!(generic_att.view_once);
        assert!(generic_att.view_once_phone_only);
        assert!(!generic_att.view_once_opened);
        assert_eq!(generic_att.view_once_media_label(), "View once");
        assert_eq!(generic_att.view_once_snippet_label(), "View once media");

        let photo_att = build_unavailable_view_once_attachment(Some(EncMediaType::Image));
        assert_eq!(photo_att.kind, MediaKind::Image);
        assert!(photo_att.view_once_phone_only);
        assert_eq!(photo_att.view_once_media_label(), "Photo");
        assert_eq!(photo_att.view_once_snippet_label(), "View once photo");

        let video_att = build_unavailable_view_once_attachment(Some(EncMediaType::Video));
        assert_eq!(video_att.kind, MediaKind::Video);
        assert!(!video_att.video_note);
        assert_eq!(video_att.view_once_snippet_label(), "View once video");

        let ptv_att = build_unavailable_view_once_attachment(Some(EncMediaType::Ptv));
        assert_eq!(ptv_att.kind, MediaKind::Video);
        assert!(ptv_att.video_note);
        assert_eq!(ptv_att.view_once_snippet_label(), "View once video note");

        let ptt_att = build_unavailable_view_once_attachment(Some(EncMediaType::Ptt));
        assert_eq!(ptt_att.kind, MediaKind::Audio);
        assert_eq!(ptt_att.view_once_snippet_label(), "View once voice message");

        let mut empty_vo_v2 = wa::Message::default();
        let mut fpm = wa::message::FutureProofMessage::default();
        fpm.message = MessageField::some(wa::Message::default());
        empty_vo_v2.view_once_message_v2 = MessageField::some(fpm);
        let (text, media, _, _, _) = extract_proto_content(&empty_vo_v2);
        assert_eq!(text, "");
        assert!(is_renderable_message(&text, &media, false));
        let wrapped = media.expect("Empty view_once_message_v2 must produce phone-only attachment");
        assert!(wrapped.view_once);
        assert!(wrapped.view_once_phone_only);
        assert!(!wrapped.view_once_opened);

        let mut policy = NotifyPolicy::default();
        policy
            .chat_names
            .insert("6285511223344@s.whatsapp.net".to_string(), "Dina".to_string());
        let vo_dm = ChatMessage {
            id: "vo_unavail_1".to_string(),
            chat_jid: "6285511223344@s.whatsapp.net".to_string(),
            sender_jid: "6285511223344@s.whatsapp.net".to_string(),
            sender_name: "Dina".to_string(),
            text: String::new(),
            timestamp: 1_700_000_000,
            from_me: false,
            media: Some(generic_att),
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
        let (t1, b1, _) = format_message_notification(&policy, &vo_dm).expect("vo generic notif");
        assert_eq!(t1, "Dina");
        assert_eq!(b1, "View once media");

        let mut vo_photo_dm = vo_dm;
        vo_photo_dm.media = Some(photo_att);
        let (t2, b2, _) = format_message_notification(&policy, &vo_photo_dm).expect("vo photo notif");
        assert_eq!(t2, "Dina");
        assert_eq!(b2, "View once photo");
    }

    #[test]
    fn outgoing_view_once_proto_wraps_photo_video_and_voice_note_per_wa_spec() {
        let mut img_inner = wa::Message::default();
        let mut img = wa::message::ImageMessage::default();
        img.mimetype = Some("image/jpeg".to_string());
        img.caption = Some("sekali liat".to_string());
        img.view_once = Some(true);
        img_inner.image_message = MessageField::some(img);
        let photo_vo = wrap_outgoing_view_once(img_inner, false);
        assert!(photo_vo.view_once_message_v2.as_option().is_some());
        assert!(photo_vo.view_once_message_v2_extension.as_option().is_none());
        let (ptxt, pmedia, _, _, _) = extract_proto_content(&photo_vo);
        assert_eq!(ptxt, "sekali liat");
        assert!(extract_proto_thumbnail(&photo_vo).is_none());
        let patt = pmedia.expect("photo view-once attachment");
        assert_eq!(patt.kind, MediaKind::Image);
        assert!(patt.view_once);

        let mut vid_inner = wa::Message::default();
        let mut vid = wa::message::VideoMessage::default();
        vid.mimetype = Some("video/mp4".to_string());
        vid.view_once = Some(true);
        vid_inner.video_message = MessageField::some(vid);
        let video_vo = wrap_outgoing_view_once(vid_inner, false);
        assert!(video_vo.view_once_message_v2.as_option().is_some());
        let (_, vmedia, _, _, _) = extract_proto_content(&video_vo);
        let vatt = vmedia.expect("video view-once attachment");
        assert_eq!(vatt.kind, MediaKind::Video);
        assert!(vatt.view_once);

        let mut vn_inner = wa::Message::default();
        let mut aud = wa::message::AudioMessage::default();
        aud.mimetype = Some("audio/ogg; codecs=opus".to_string());
        aud.ptt = Some(true);
        aud.seconds = Some(7);
        aud.view_once = Some(true);
        vn_inner.audio_message = MessageField::some(aud);
        let vn_vo = wrap_outgoing_view_once(vn_inner, true);
        assert!(vn_vo.view_once_message_v2_extension.as_option().is_some());
        assert!(vn_vo.view_once_message_v2.as_option().is_none());
        let (_, amedia, _, _, _) = extract_proto_content(&vn_vo);
        let aatt = amedia.expect("voice-note view-once attachment");
        assert_eq!(aatt.kind, MediaKind::Audio);
        assert!(aatt.view_once);
        assert_eq!(aatt.view_once_media_label(), "Voice message");
        assert_eq!(aatt.view_once_snippet_label(), "View once voice message");
    }

    #[test]
    fn prepare_outgoing_image_converts_png_and_resizes_oversized_and_detects_retryable_errors() {
        let mut img = image::RgbaImage::new(2400, 1200);
        for (x, _, px) in img.enumerate_pixels_mut() {
            *px = if x < 1200 {
                image::Rgba([0, 0, 0, 0])
            } else {
                image::Rgba([20, 120, 220, 255])
            };
        }
        let mut png_bytes = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut png_bytes), image::ImageFormat::Png)
            .expect("encode png");

        let (out, mime, w, h, thumb) =
            prepare_outgoing_image(png_bytes, "png", "image/png").expect("prepare png");
        assert_eq!(mime, "image/jpeg");
        assert_eq!((w, h), (Some(2048), Some(1024)));
        assert!(!thumb.is_empty());
        let decoded = image::load_from_memory(&out).expect("decode jpeg").to_rgb8();
        assert_eq!(decoded.dimensions(), (2048, 1024));
        // Left transparent half must composite onto white instead of black
        assert!(decoded.get_pixel(10, 10).0[0] > 240);

        let gif_bytes = b"GIF89a\x01\x00\x01\x00\x00\x00\x00;".to_vec();
        let (gif_out, gif_mime, _, _, _) =
            prepare_outgoing_image(gif_bytes.clone(), "gif", "image/gif").expect("gif");
        assert_eq!(gif_mime, "image/gif");
        assert_eq!(gif_out, gif_bytes);

        assert!(is_retryable_send_error_str(
            "received a server error response: code=400, text=bad-request, class=None"
        ));
        assert!(!is_retryable_send_error_str("Invalid chat JID"));
    }

    #[test]
    fn extract_contacts_data_and_proto_content_handle_ios_vcard_and_contacts_array() {
        let mut single_msg = wa::Message::default();
        let mut cm = wa::message::ContactMessage::default();
        cm.display_name = Some("Maya Chen".to_string());
        cm.vcard = Some(
            "BEGIN:VCARD\nVERSION:3.0\nFN:Maya Chen\nitem1.TEL;waid=628111222333:+62 811-1222-333\nEND:VCARD"
                .to_string(),
        );
        single_msg.contact_message = MessageField::some(cm.clone());

        let extracted = extract_contacts_data(&single_msg);
        assert_eq!(extracted.len(), 1);
        assert_eq!(extracted[0].display_name, "Maya Chen");
        assert_eq!(extracted[0].phones, vec!["+62 811-1222-333"]);
        assert_eq!(
            extracted[0].wa_jid.as_deref(),
            Some("628111222333@s.whatsapp.net")
        );
        let (txt, _, _, _, _) = extract_proto_content(&single_msg);
        assert_eq!(txt, "[Contact] Maya Chen (+62 811-1222-333)");

        let mut cm2 = wa::message::ContactMessage::default();
        cm2.display_name = Some("Daniel Park".to_string());
        cm2.vcard = Some("BEGIN:VCARD\nVERSION:3.0\nFN:Daniel Park\nTEL:+1 555-0102\nEND:VCARD".to_string());

        let mut arr_msg = wa::Message::default();
        let mut ca = wa::message::ContactsArrayMessage::default();
        ca.contacts = vec![cm, cm2];
        arr_msg.contacts_array_message = MessageField::some(ca);

        let arr_extracted = extract_contacts_data(&arr_msg);
        assert_eq!(arr_extracted.len(), 2);
        assert_eq!(arr_extracted[1].display_name, "Daniel Park");
        let (arr_txt, _, _, _, _) = extract_proto_content(&arr_msg);
        assert_eq!(arr_txt, "[Contacts] Maya Chen and 1 others");
    }
}

fn extract_contacts_data(msg: &wa::Message) -> Vec<SharedContact> {
    let base = msg.get_base_message();
    if let Some(c) = base.contact_message.as_option() {
        return vec![parse_vcard_contact(
            c.display_name.as_deref(),
            c.vcard.as_deref().unwrap_or(""),
        )];
    }
    if let Some(ca) = base.contacts_array_message.as_option() {
        return ca
            .contacts
            .iter()
            .map(|c| {
                parse_vcard_contact(
                    c.display_name.as_deref(),
                    c.vcard.as_deref().unwrap_or(""),
                )
            })
            .collect();
    }
    Vec::new()
}

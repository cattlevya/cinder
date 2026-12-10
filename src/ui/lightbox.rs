use crate::audio::InlineAudioPlayer;
use crate::cache::UiCache;
use crate::doc_preview::{
    DocAlign, DocBlock, DocSheetPage, ParsedDocument, PdfPreviewHandle, PdfWorkerEvent,
    SpreadsheetSheet, is_pdf_document, parse_document_bytes,
};
use crate::model::{
    ChatMessage, MediaKind, UiCommand, avatar_initials, decode_oriented_resized_image,
    format_date_separator, format_media_duration, format_message_time,
};
use crate::ui::chat::{
    ChatAction, compute_cover_uv, format_document_meta, format_file_size, open_file_in_os,
};
use crate::ui::icons::{
    paint_chat_bubble_icon, paint_chevron_down, paint_chevron_left, paint_chevron_right,
    paint_chevron_up, paint_close_icon, paint_doc_file_icon, paint_download_icon,
    paint_external_open_icon, paint_forward_icon, paint_ink_centered_text, paint_minus_icon,
    paint_pause_icon, paint_photo_icon, paint_play_icon, paint_plus_icon, paint_search_icon,
    paint_star_icon, paint_volume_icon, pill_button, truncate_to_width,
};
use crate::ui::theme::{WaPalette, avatar_color};
use crate::video::{VideoPlayerHandle, VideoPlayerSnapshot};
use egui::{
    Align, Color32, ColorImage, CornerRadius, CursorIcon, FontId, Layout, Rect, RichText, Sense,
    Stroke, TextureHandle, TextureOptions, UiBuilder, Vec2, pos2,
};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc::UnboundedSender;

pub const LIGHTBOX_ZOOM_MIN: f32 = 0.5;
pub const LIGHTBOX_ZOOM_MAX: f32 = 5.0;
const LIGHTBOX_DECODE_MAX_EDGE: u32 = 2048;
const LIGHTBOX_THUMB_MAX_EDGE: u32 = 320;
const LIGHTBOX_FULL_TEX_CAP: usize = 16;
const LIGHTBOX_THUMB_TEX_CAP: usize = 256;
const LIGHTBOX_DECODE_WORKERS: usize = 2;

pub struct DecodedLightboxImage {
    pub path: PathBuf,
    pub image: Option<ColorImage>,
    pub is_thumb: bool,
}

#[derive(Debug, Clone)]
pub enum LightboxContent {
    ChatMedia {
        chat_jid: String,
        msg_id: String,
        auto_open_video: bool,
        album_ids: Option<Vec<String>>,
        grid_mode: bool,
    },
    ProfilePhoto {
        jid: String,
        fallback_jid: Option<String>,
        is_group: bool,
        title: String,
        full_path: Option<PathBuf>,
        fallback_path: Option<PathBuf>,
        loading_full: bool,
    },
    ViewOnce {
        title: String,
        kind: MediaKind,
        temp_path: PathBuf,
        unlinked: bool,
    },
    DocumentPreview {
        chat_jid: String,
        msg_id: String,
    },
}

const DOC_PDF_TEX_CAP: usize = 12;

#[derive(Default)]
pub struct DocumentPreviewState {
    pub doc_key: Option<(String, String)>,
    pub loading: bool,
    pub error: Option<String>,
    pub raw_bytes: Option<Arc<Vec<u8>>>,
    local_read_rx: Option<std::sync::mpsc::Receiver<(String, String, Result<Arc<Vec<u8>>, String>)>>,
    pub pdf_worker: Option<PdfPreviewHandle>,
    pub pdf_page_count: u32,
    pub pdf_page_aspects: Vec<f32>,
    pub pdf_textures: HashMap<u32, (u32, TextureHandle)>,
    pdf_tex_lru: VecDeque<u32>,
    pdf_in_flight: HashSet<(u32, u32)>,
    pub parsed_doc: Option<ParsedDocument>,
    parsed_rx: Option<std::sync::mpsc::Receiver<ParsedDocument>>,
    pub embedded_textures: HashMap<String, TextureHandle>,
    pub current_page: usize,
    pub page_input: String,
    pub pending_scroll_to_page: Option<usize>,
    pub active_sheet: usize,
    pub search_open: bool,
    pub search_query: String,
    pub search_focus_requested: bool,
}

impl DocumentPreviewState {
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

pub struct LightboxState {
    pub content: Option<LightboxContent>,
    pub zoom: f32,
    pub display_zoom: f32,
    pub pan: Vec2,
    pub opened_at: Option<f64>,
    pub textures: HashMap<PathBuf, TextureHandle>,
    pub thumb_textures: HashMap<PathBuf, TextureHandle>,
    texture_lru: VecDeque<PathBuf>,
    thumb_lru: VecDeque<PathBuf>,
    pub decoding: HashSet<PathBuf>,
    decoding_thumbs: HashSet<PathBuf>,
    pub failed: HashSet<PathBuf>,
    pub prefetch_attempted: HashSet<String>,
    pub last_scrolled_msg_id: Option<String>,
    pub decoded_tx: std::sync::mpsc::Sender<DecodedLightboxImage>,
    pub decoded_rx: std::sync::mpsc::Receiver<DecodedLightboxImage>,
    decode_queue: Arc<Mutex<VecDeque<(PathBuf, u32, bool)>>>,
    decode_workers: Arc<AtomicUsize>,
    pub video_player: Option<VideoPlayerHandle>,
    pub view_once_audio: Option<InlineAudioPlayer>,
    pub doc_preview: DocumentPreviewState,
}

impl Default for LightboxState {
    fn default() -> Self {
        let (decoded_tx, decoded_rx) = std::sync::mpsc::channel();
        Self {
            content: None,
            zoom: 1.0,
            display_zoom: 1.0,
            pan: Vec2::ZERO,
            opened_at: None,
            textures: HashMap::new(),
            thumb_textures: HashMap::new(),
            texture_lru: VecDeque::new(),
            thumb_lru: VecDeque::new(),
            decoding: HashSet::new(),
            decoding_thumbs: HashSet::new(),
            failed: HashSet::new(),
            prefetch_attempted: HashSet::new(),
            last_scrolled_msg_id: None,
            decoded_tx,
            decoded_rx,
            decode_queue: Arc::new(Mutex::new(VecDeque::new())),
            decode_workers: Arc::new(AtomicUsize::new(0)),
            video_player: None,
            view_once_audio: None,
            doc_preview: DocumentPreviewState::default(),
        }
    }
}

impl LightboxState {
    pub fn is_open(&self) -> bool {
        self.content.is_some()
    }

    pub fn stop_video(&mut self) {
        self.video_player = None;
        self.view_once_audio = None;
    }

    fn cleanup_view_once(&mut self) {
        self.stop_video();
        if let Some(LightboxContent::ViewOnce { temp_path, .. }) = &self.content {
            self.textures.remove(temp_path);
            self.thumb_textures.remove(temp_path);
            self.decoding.remove(temp_path);
            self.decoding_thumbs.remove(temp_path);
            self.failed.remove(temp_path);
            let _ = std::fs::remove_file(temp_path);
        }
    }

    fn ensure_video_player(
        &mut self,
        ctx: &egui::Context,
        path: &Path,
        auto_play: bool,
        looped: bool,
        start_muted: bool,
    ) {
        if self
            .video_player
            .as_ref()
            .is_some_and(|p| p.path() == path)
        {
            return;
        }
        self.video_player = Some(VideoPlayerHandle::open(
            path.to_path_buf(),
            auto_play,
            looped,
            start_muted,
            ctx.clone(),
        ));
    }

    fn ensure_view_once_audio(&mut self, ctx: &egui::Context, path: &Path) {
        if self.view_once_audio.is_none() {
            self.view_once_audio = Some(InlineAudioPlayer::open_with_speed(
                path.to_path_buf(),
                1.0,
                ctx.clone(),
            ));
        }
    }

    pub fn close(&mut self) {
        self.cleanup_view_once();
        self.doc_preview.reset();
        self.content = None;
        self.zoom = 1.0;
        self.display_zoom = 1.0;
        self.pan = Vec2::ZERO;
        self.opened_at = None;
        self.prefetch_attempted.clear();
        self.last_scrolled_msg_id = None;
        self.textures.clear();
        self.texture_lru.clear();
        self.decoding.clear();
    }

    pub fn open_document_preview(&mut self, chat_jid: String, msg_id: String) {
        self.cleanup_view_once();
        self.doc_preview.reset();
        self.doc_preview.doc_key = Some((chat_jid.clone(), msg_id.clone()));
        self.doc_preview.loading = true;
        self.doc_preview.current_page = 1;
        self.doc_preview.page_input = "1".to_string();
        self.content = Some(LightboxContent::DocumentPreview { chat_jid, msg_id });
        self.zoom = 1.0;
        self.display_zoom = 1.0;
        self.pan = Vec2::ZERO;
        self.opened_at = None;
        self.prefetch_attempted.clear();
    }

    pub fn start_document_from_path(
        &mut self,
        ctx: &egui::Context,
        chat_jid: String,
        msg_id: String,
        path: PathBuf,
    ) {
        let (tx, rx) = std::sync::mpsc::channel();
        self.doc_preview.local_read_rx = Some(rx);
        self.doc_preview.loading = true;
        let ctx_cb = ctx.clone();
        let _ = std::thread::Builder::new()
            .name("cinder-doc-read".to_string())
            .spawn(move || {
                let res = std::fs::read(&path)
                    .map(Arc::new)
                    .map_err(|e| format!("Could not read local file: {e}"));
                let _ = tx.send((chat_jid, msg_id, res));
                ctx_cb.request_repaint();
            });
    }

    pub fn start_document_bytes(
        &mut self,
        ctx: &egui::Context,
        filename: &str,
        mime_type: &str,
        bytes: Arc<Vec<u8>>,
    ) {
        self.doc_preview.raw_bytes = Some(bytes.clone());
        self.doc_preview.error = None;
        self.doc_preview.current_page = 1;
        self.doc_preview.page_input = "1".to_string();
        self.doc_preview.active_sheet = 0;

        if is_pdf_document(filename, mime_type, &bytes) {
            self.doc_preview.loading = true;
            self.doc_preview.parsed_doc = None;
            self.doc_preview.parsed_rx = None;
            self.doc_preview.pdf_textures.clear();
            self.doc_preview.pdf_tex_lru.clear();
            self.doc_preview.pdf_in_flight.clear();
            self.doc_preview.pdf_worker = Some(PdfPreviewHandle::open(bytes, ctx.clone()));
        } else {
            self.doc_preview.pdf_worker = None;
            self.doc_preview.loading = true;
            let (tx, rx) = std::sync::mpsc::channel();
            self.doc_preview.parsed_rx = Some(rx);
            let fname = filename.to_string();
            let mime = mime_type.to_string();
            let ctx_cb = ctx.clone();
            let _ = std::thread::Builder::new()
                .name("cinder-doc-parse".to_string())
                .spawn(move || {
                    let parsed = parse_document_bytes(&fname, &mime, &bytes);
                    let _ = tx.send(parsed);
                    ctx_cb.request_repaint();
                });
        }
    }

    pub fn on_document_preview_ready(
        &mut self,
        ctx: &egui::Context,
        chat_jid: &str,
        msg_id: &str,
        filename: &str,
        mime_type: &str,
        result: Result<Arc<Vec<u8>>, String>,
    ) {
        let Some(LightboxContent::DocumentPreview {
            chat_jid: open_chat,
            msg_id: open_msg,
        }) = &self.content
        else {
            return;
        };
        if open_chat != chat_jid || open_msg != msg_id {
            return;
        }
        match result {
            Ok(bytes) => self.start_document_bytes(ctx, filename, mime_type, bytes),
            Err(err) => {
                self.doc_preview.loading = false;
                self.doc_preview.error = Some(err);
            }
        }
        ctx.request_repaint();
    }

    pub fn active_document_bytes(&self, chat_jid: &str, msg_id: &str) -> Option<Arc<Vec<u8>>> {
        match &self.content {
            Some(LightboxContent::DocumentPreview {
                chat_jid: open_chat,
                msg_id: open_msg,
            }) if open_chat == chat_jid && open_msg == msg_id => {
                self.doc_preview.raw_bytes.clone()
            }
            _ => None,
        }
    }

    fn poll_document_preview(&mut self, ctx: &egui::Context, cache: &UiCache) {
        let local_item = self
            .doc_preview
            .local_read_rx
            .as_ref()
            .and_then(|rx| rx.try_recv().ok());
        if let Some((chat_jid, msg_id, res)) = local_item {
            self.doc_preview.local_read_rx = None;
            let (fname, mime) = cache
                .messages
                .get(&chat_jid)
                .and_then(|list| list.iter().find(|m| m.id == msg_id))
                .and_then(|m| m.media.as_ref())
                .map(|a| (a.filename.clone(), a.mime_type.clone()))
                .unwrap_or_default();
            self.on_document_preview_ready(ctx, &chat_jid, &msg_id, &fname, &mime, res);
        }

        let parsed_item = self
            .doc_preview
            .parsed_rx
            .as_ref()
            .and_then(|rx| rx.try_recv().ok());
        if let Some(mut parsed) = parsed_item {
            self.doc_preview.parsed_rx = None;
            self.doc_preview.loading = false;
            self.doc_preview.embedded_textures.clear();
            if let ParsedDocument::Pages {
                ref mut embedded_images,
                ..
            } = parsed
            {
                for (key, img) in embedded_images.drain() {
                    let handle = ctx.load_texture(
                        format!("cinder_doc_img_{key}"),
                        img,
                        TextureOptions::LINEAR,
                    );
                    self.doc_preview.embedded_textures.insert(key, handle);
                }
            }
            self.doc_preview.parsed_doc = Some(parsed);
        }

        if let Some(worker) = self.doc_preview.pdf_worker.as_ref() {
            let mut events = Vec::new();
            while let Ok(ev) = worker.evt_rx.try_recv() {
                events.push(ev);
            }
            for ev in events {
                match ev {
                    PdfWorkerEvent::Loaded {
                        page_count,
                        page_aspects,
                    } => {
                        self.doc_preview.loading = false;
                        self.doc_preview.pdf_page_count = page_count;
                        self.doc_preview.pdf_page_aspects = page_aspects;
                        self.doc_preview.current_page = 1;
                        self.doc_preview.page_input = "1".to_string();
                    }
                    PdfWorkerEvent::PageRendered {
                        page_index,
                        width_px,
                        image,
                    } => {
                        self.doc_preview.pdf_in_flight.remove(&(page_index, width_px));
                        let handle = ctx.load_texture(
                            format!("cinder_pdf_p{page_index}_w{width_px}"),
                            image,
                            TextureOptions::LINEAR,
                        );
                        self.doc_preview
                            .pdf_textures
                            .insert(page_index, (width_px, handle));
                        self.doc_preview.pdf_tex_lru.retain(|&p| p != page_index);
                        self.doc_preview.pdf_tex_lru.push_back(page_index);
                        while self.doc_preview.pdf_textures.len() > DOC_PDF_TEX_CAP {
                            if let Some(old) = self.doc_preview.pdf_tex_lru.pop_front() {
                                self.doc_preview.pdf_textures.remove(&old);
                            } else {
                                break;
                            }
                        }
                    }
                    PdfWorkerEvent::Error(err) => {
                        self.doc_preview.loading = false;
                        self.doc_preview.error = Some(err);
                    }
                }
            }
        }
    }

    pub fn open_view_once(
        &mut self,
        title: String,
        kind: MediaKind,
        temp_path: PathBuf,
    ) {
        self.cleanup_view_once();
        self.doc_preview.reset();
        self.failed.remove(&temp_path);
        self.content = Some(LightboxContent::ViewOnce {
            title,
            kind,
            temp_path,
            unlinked: false,
        });
        self.zoom = 1.0;
        self.display_zoom = 1.0;
        self.pan = Vec2::ZERO;
        self.opened_at = None;
        self.prefetch_attempted.clear();
    }

    pub fn open_chat_media(&mut self, chat_jid: String, msg_id: String, auto_open_video: bool) {
        self.cleanup_view_once();
        self.doc_preview.reset();
        self.content = Some(LightboxContent::ChatMedia {
            chat_jid,
            msg_id,
            auto_open_video,
            album_ids: None,
            grid_mode: false,
        });
        self.zoom = 1.0;
        self.display_zoom = 1.0;
        self.pan = Vec2::ZERO;
        self.opened_at = None;
        self.prefetch_attempted.clear();
    }

    pub fn open_chat_album(
        &mut self,
        chat_jid: String,
        msg_id: String,
        album_ids: Vec<String>,
        grid_mode: bool,
    ) {
        self.cleanup_view_once();
        self.doc_preview.reset();
        self.content = Some(LightboxContent::ChatMedia {
            chat_jid,
            msg_id,
            auto_open_video: false,
            album_ids: Some(album_ids),
            grid_mode,
        });
        self.zoom = 1.0;
        self.display_zoom = 1.0;
        self.pan = Vec2::ZERO;
        self.opened_at = None;
        self.prefetch_attempted.clear();
    }

    #[allow(clippy::too_many_arguments)]
    pub fn open_profile_photo(
        &mut self,
        jid: String,
        fallback_jid: Option<String>,
        is_group: bool,
        title: String,
        full_path: Option<PathBuf>,
        fallback_path: Option<PathBuf>,
        loading_full: bool,
    ) {
        self.cleanup_view_once();
        self.doc_preview.reset();
        if let Some(ref fp) = full_path {
            self.failed.remove(fp);
        }
        self.content = Some(LightboxContent::ProfilePhoto {
            jid,
            fallback_jid,
            is_group,
            title,
            full_path,
            fallback_path,
            loading_full,
        });
        self.zoom = 1.0;
        self.display_zoom = 1.0;
        self.pan = Vec2::ZERO;
        self.opened_at = None;
    }

    pub fn on_full_avatar_loaded(&mut self, jid: &str, path: Option<PathBuf>) {
        if let Some(LightboxContent::ProfilePhoto {
            jid: open_jid,
            fallback_jid,
            full_path,
            loading_full,
            ..
        }) = &mut self.content
            && (open_jid == jid || fallback_jid.as_deref() == Some(jid))
        {
            *loading_full = false;
            if let Some(p) = path {
                self.failed.remove(&p);
                *full_path = Some(p);
            }
        }
    }

    pub fn on_media_downloaded(&mut self, chat_jid: &str, msg_id: &str, _path: &Path) {
        if let Some(LightboxContent::ChatMedia {
            chat_jid: open_chat,
            msg_id: open_msg,
            auto_open_video,
            ..
        }) = &mut self.content
            && open_chat == chat_jid
            && open_msg == msg_id
        {
            *auto_open_video = true;
        }
    }

    pub fn poll_decoded(&mut self, ctx: &egui::Context) {
        let mut received = 0usize;
        for _ in 0..4 {
            let Ok(item) = self.decoded_rx.try_recv() else {
                break;
            };
            received += 1;
            if item.is_thumb {
                self.decoding_thumbs.remove(&item.path);
                if let Some(img) = item.image {
                    let handle = ctx.load_texture(
                        format!("wa_lb_thumb_{}", item.path.display()),
                        img,
                        TextureOptions::LINEAR,
                    );
                    self.thumb_textures.insert(item.path.clone(), handle);
                    self.thumb_lru.retain(|p| p != &item.path);
                    self.thumb_lru.push_back(item.path);
                    while self.thumb_textures.len() > LIGHTBOX_THUMB_TEX_CAP {
                        if let Some(old) = self.thumb_lru.pop_front() {
                            self.thumb_textures.remove(&old);
                        } else {
                            break;
                        }
                    }
                } else {
                    self.failed.insert(item.path);
                }
            } else {
                self.decoding.remove(&item.path);
                if let Some(img) = item.image {
                    let handle = ctx.load_texture(
                        format!("wa_lb_{}", item.path.display()),
                        img,
                        TextureOptions::LINEAR,
                    );
                    self.textures.insert(item.path.clone(), handle);
                    self.texture_lru.retain(|p| p != &item.path);
                    self.texture_lru.push_back(item.path);
                    while self.textures.len() > LIGHTBOX_FULL_TEX_CAP {
                        if let Some(old) = self.texture_lru.pop_front() {
                            self.textures.remove(&old);
                        } else {
                            break;
                        }
                    }
                } else {
                    self.failed.insert(item.path);
                }
            }
        }
        if received >= 4 {
            ctx.request_repaint();
        }
    }

    fn enqueue_decode(&mut self, ctx: &egui::Context, path: &Path, max_edge: u32, is_thumb: bool) {
        if let Ok(mut q) = self.decode_queue.lock() {
            q.push_back((path.to_path_buf(), max_edge, is_thumb));
        }
        if self.decode_workers.load(Ordering::Relaxed) >= LIGHTBOX_DECODE_WORKERS {
            return;
        }
        if self
            .decode_workers
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
                (n < LIGHTBOX_DECODE_WORKERS).then_some(n + 1)
            })
            .is_ok()
        {
            let queue = Arc::clone(&self.decode_queue);
            let workers = Arc::clone(&self.decode_workers);
            let tx = self.decoded_tx.clone();
            let ctx_cb = ctx.clone();
            if std::thread::Builder::new()
                .name("wa-lb-decode".to_string())
                .spawn(move || {
                    loop {
                        let next = queue.lock().ok().and_then(|mut q| q.pop_front());
                        let Some((job_path, edge, thumb)) = next else {
                            break;
                        };
                        let image = std::fs::read(&job_path)
                            .ok()
                            .and_then(|bytes| decode_oriented_resized_image(&bytes, edge))
                            .map(|img| {
                                let rgba = img.to_rgba8();
                                let size = [rgba.width() as usize, rgba.height() as usize];
                                ColorImage::from_rgba_unmultiplied(size, rgba.as_raw())
                            });
                        let _ = tx.send(DecodedLightboxImage {
                            path: job_path,
                            image,
                            is_thumb: thumb,
                        });
                        ctx_cb.request_repaint();
                    }
                    workers.fetch_sub(1, Ordering::SeqCst);
                })
                .is_err()
            {
                self.decode_workers.fetch_sub(1, Ordering::SeqCst);
            }
        }
    }

    fn load_texture<'a>(&'a mut self, ctx: &egui::Context, path: &Path) -> Option<&'a TextureHandle> {
        if self.textures.contains_key(path) {
            return self.textures.get(path);
        }
        if self.failed.contains(path) || self.decoding.contains(path) {
            return None;
        }
        self.decoding.insert(path.to_path_buf());
        self.enqueue_decode(ctx, path, LIGHTBOX_DECODE_MAX_EDGE, false);
        None
    }

    fn load_thumb_texture(&mut self, ctx: &egui::Context, path: &Path) {
        if self.thumb_textures.contains_key(path)
            || self.textures.contains_key(path)
            || self.failed.contains(path)
            || self.decoding_thumbs.contains(path)
        {
            return;
        }
        self.decoding_thumbs.insert(path.to_path_buf());
        self.enqueue_decode(ctx, path, LIGHTBOX_THUMB_MAX_EDGE, true);
    }
}

impl Drop for LightboxState {
    fn drop(&mut self) {
        self.cleanup_view_once();
    }
}

fn render_video_controls_bar(
    ui: &mut egui::Ui,
    video_player: &Option<VideoPlayerHandle>,
    snap: &VideoPlayerSnapshot,
    duration_hint: Option<u32>,
    stage_rect: Rect,
    draw_rect: Rect,
) {
    let bar_w = (stage_rect.width() - 40.0).clamp(240.0, 560.0);
    let bar_top = (draw_rect.bottom() + 10.0).min(stage_rect.bottom() - 48.0);
    let ctrl_bar_rect = Rect::from_min_size(
        pos2(stage_rect.center().x - bar_w * 0.5, bar_top),
        Vec2::new(bar_w, 42.0),
    );
    ui.painter().rect_filled(
        ctrl_bar_rect,
        CornerRadius::same(12),
        Color32::from_rgba_unmultiplied(18, 22, 30, 232),
    );
    ui.painter().rect_stroke(
        ctrl_bar_rect,
        CornerRadius::same(12),
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 34)),
        egui::StrokeKind::Inside,
    );

    let inner = ctrl_bar_rect.shrink2(Vec2::new(10.0, 5.0));
    let row_h = inner.height();
    let mut bar_ui = ui.new_child(UiBuilder::new().max_rect(inner));
    bar_ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let (pp_r, pp_resp) = ui.allocate_exact_size(Vec2::new(30.0, row_h), Sense::click());
        let pp_resp = pp_resp
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(if snap.is_playing {
                "Pause (Space)"
            } else {
                "Play (Space)"
            });
        ui.painter().circle_filled(
            pp_r.center(),
            14.0,
            if pp_resp.hovered() {
                Color32::from_rgb(0x2F, 0x7A, 0xF5)
            } else {
                Color32::from_rgb(0x25, 0x63, 0xEB)
            },
        );
        if snap.is_playing {
            paint_pause_icon(ui.painter(), pp_r.center(), 14.0, Color32::WHITE);
        } else {
            paint_play_icon(ui.painter(), pp_r.center(), 14.0, Color32::WHITE);
        }
        if pp_resp.clicked()
            && let Some(vp) = video_player.as_ref()
        {
            vp.toggle_play();
        }

        let total_dur = if snap.duration_secs > 0.0 {
            snap.duration_secs
        } else {
            duration_hint.unwrap_or(0) as f64
        };
        let pos_lbl = format_media_duration(snap.position_secs.max(0.0).floor() as u32);
        let dur_lbl = format_media_duration(total_dur.max(0.0).round() as u32);
        let time_slot_w = if pos_lbl.len() > 5 || dur_lbl.len() > 5 {
            50.0
        } else {
            36.0
        };
        let (pos_r, _) = ui.allocate_exact_size(Vec2::new(time_slot_w, row_h), Sense::empty());
        paint_ink_centered_text(
            ui.painter(),
            pos_r.center(),
            &pos_lbl,
            FontId::proportional(12.0),
            Color32::WHITE,
        );

        let right_reserve = 8.0 + time_slot_w + if snap.has_audio { 8.0 + 28.0 } else { 0.0 };
        let track_w = (ui.available_width() - right_reserve).max(52.0);
        let (track_r, track_resp) =
            ui.allocate_exact_size(Vec2::new(track_w, row_h), Sense::click_and_drag());
        let track_resp = track_resp.on_hover_cursor(CursorIcon::PointingHand);
        let frac = if total_dur > 0.0 {
            (snap.position_secs / total_dur).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        let bar_line = Rect::from_center_size(track_r.center(), Vec2::new(track_w, 4.0));
        ui.painter().rect_filled(
            bar_line,
            CornerRadius::same(2),
            Color32::from_rgba_unmultiplied(255, 255, 255, 58),
        );
        let fill_w = (bar_line.width() * frac).max(0.0);
        if fill_w > 0.0 {
            ui.painter().rect_filled(
                Rect::from_min_size(bar_line.min, Vec2::new(fill_w, 4.0)),
                CornerRadius::same(2),
                Color32::from_rgb(0x3B, 0x82, 0xF6),
            );
        }
        let knob_x = bar_line.left() + fill_w;
        ui.painter().circle_filled(
            pos2(knob_x, bar_line.center().y),
            if track_resp.hovered() || track_resp.dragged() {
                6.5
            } else {
                5.0
            },
            Color32::WHITE,
        );
        if (track_resp.clicked() || track_resp.dragged())
            && total_dur > 0.0
            && let Some(pointer) = track_resp.interact_pointer_pos()
            && let Some(vp) = video_player.as_ref()
        {
            let t = ((pointer.x - bar_line.left()) / bar_line.width().max(1.0)).clamp(0.0, 1.0)
                as f64;
            vp.seek(t * total_dur);
        }

        let (dur_r, _) = ui.allocate_exact_size(Vec2::new(time_slot_w, row_h), Sense::empty());
        paint_ink_centered_text(
            ui.painter(),
            dur_r.center(),
            &dur_lbl,
            FontId::proportional(12.0),
            Color32::from_rgb(0xB8, 0xBF, 0xCC),
        );

        if snap.has_audio {
            let (m_r, m_resp) = ui.allocate_exact_size(Vec2::new(28.0, row_h), Sense::click());
            let m_resp = m_resp
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(if snap.is_muted { "Unmute" } else { "Mute" });
            ui.painter().circle_filled(
                m_r.center(),
                13.0,
                if m_resp.hovered() {
                    Color32::from_rgba_unmultiplied(255, 255, 255, 36)
                } else {
                    Color32::from_rgba_unmultiplied(255, 255, 255, 18)
                },
            );
            paint_volume_icon(
                ui.painter(),
                m_r.center(),
                15.0,
                Color32::WHITE,
                snap.is_muted,
            );
            if m_resp.clicked()
                && let Some(vp) = video_player.as_ref()
            {
                vp.toggle_muted();
            }
        }
    });
}

pub fn clamp_zoom(z: f32) -> f32 {
    if !z.is_finite() {
        1.0
    } else {
        z.clamp(LIGHTBOX_ZOOM_MIN, LIGHTBOX_ZOOM_MAX)
    }
}

pub fn chat_media_ids(cache: &UiCache, chat_jid: &str) -> Vec<String> {
    cache
        .messages
        .get(chat_jid)
        .map(|list| {
            list.iter()
                .filter(|m| {
                    !m.deleted
                        && m.media
                            .as_ref()
                            .is_some_and(|a| {
                                !a.view_once && matches!(a.kind, MediaKind::Image | MediaKind::Video)
                            })
                })
                .map(|m| m.id.clone())
                .collect()
        })
        .unwrap_or_default()
}

pub fn step_media_id(ids: &[String], current_id: &str, forward: bool) -> Option<String> {
    if ids.len() <= 1 {
        return None;
    }
    let idx = ids.iter().position(|id| id == current_id)?;
    let next_idx = if forward {
        if idx + 1 >= ids.len() {
            return None;
        }
        idx + 1
    } else {
        idx.checked_sub(1)?
    };
    ids.get(next_idx).cloned()
}

fn fit_image_size(tex_size: Vec2, avail: Vec2) -> Vec2 {
    let tw = tex_size.x.max(1.0);
    let th = tex_size.y.max(1.0);
    let scale = (avail.x / tw).min(avail.y / th).max(0.05);
    Vec2::new(tw * scale, th * scale)
}

pub(crate) fn save_copy_with_dialog(src: &Path, suggested_name: &str) {
    let src_owned = src.to_path_buf();
    let name_owned = suggested_name.to_string();
    let _ = std::thread::Builder::new()
        .name("wa-lb-save".to_string())
        .spawn(move || {
            if let Some(dest) = rfd::FileDialog::new()
                .set_file_name(&name_owned)
                .save_file()
            {
                let _ = std::fs::copy(src_owned, dest);
            }
        });
}

fn save_album_to_folder(items: Vec<(PathBuf, String)>) {
    let _ = std::thread::Builder::new()
        .name("wa-lb-save-album".to_string())
        .spawn(move || {
            let Some(dest_dir) = rfd::FileDialog::new().pick_folder() else {
                return;
            };
            for (src, suggested) in &items {
                let base = Path::new(suggested)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("media");
                let target = crate::ui::app::unique_save_destination(&dest_dir, base);
                let _ = std::fs::copy(src, target);
            }
        });
}

pub fn render_lightbox(
    ctx: &egui::Context,
    pal: &WaPalette,
    cache: &UiCache,
    state: &mut LightboxState,
    cmd_tx: &UnboundedSender<UiCommand>,
) -> Option<ChatAction> {
    state.poll_decoded(ctx);
    state.poll_document_preview(ctx, cache);
    let current = state.content.clone()?;

    let mut action = None;
    let screen = ctx.content_rect();
    let backdrop_col = Color32::from_rgba_unmultiplied(10, 12, 16, 240);
    let bar_col = Color32::from_rgba_unmultiplied(18, 21, 28, 242);
    let pill_bg = Color32::from_rgb(0x2B, 0x30, 0x3C);
    let pill_border = Stroke::new(1.0, Color32::from_rgb(0x7A, 0x82, 0x96));
    let mut should_close = false;

    let (esc_pressed, plus_pressed, minus_pressed, zero_pressed, left_pressed, right_pressed, play_pressed, copy_pressed) =
        ctx.input(|i| {
            (
                i.key_pressed(egui::Key::Escape),
                i.key_pressed(egui::Key::Plus) || i.key_pressed(egui::Key::Equals),
                i.key_pressed(egui::Key::Minus),
                i.key_pressed(egui::Key::Num0),
                i.key_pressed(egui::Key::ArrowLeft),
                i.key_pressed(egui::Key::ArrowRight),
                i.key_pressed(egui::Key::Space) || i.key_pressed(egui::Key::Enter),
                i.events.iter().any(|ev| matches!(ev, egui::Event::Copy))
                    || ((i.modifiers.ctrl || i.modifiers.command) && i.key_pressed(egui::Key::C)),
            )
        });

    if esc_pressed {
        if matches!(current, LightboxContent::DocumentPreview { .. }) && state.doc_preview.search_open
        {
            state.doc_preview.search_open = false;
            state.doc_preview.search_query.clear();
        } else {
            state.close();
            return None;
        }
    }

    let (now, dt) = ctx.input(|i| (i.time, i.stable_dt.min(0.05)));
    let started = *state.opened_at.get_or_insert(now);
    let raw_open = ((now - started) / 0.16).clamp(0.0, 1.0) as f32;
    if raw_open < 1.0 {
        ctx.request_repaint();
    }
    let open_t = 0.18 + 0.82 * egui::emath::easing::cubic_out(raw_open);
    if dt <= 0.0 || (state.display_zoom - state.zoom).abs() < 0.002 {
        state.display_zoom = state.zoom;
    } else {
        let k = 1.0 - (-18.0 * dt).exp();
        state.display_zoom += (state.zoom - state.display_zoom) * k;
        ctx.request_repaint();
    }
    let smooth_zoom = state.display_zoom;
    let backdrop_col = backdrop_col.gamma_multiply(open_t);

    let area_id = ctx.viewport_id().0.with("wa_media_lightbox");
    egui::Area::new(area_id)
        .order(egui::Order::Foreground)
        .fixed_pos(screen.min)
        .interactable(true)
        .show(ctx, |ui| {
            ui.set_min_size(screen.size());
            ui.set_max_size(screen.size());
            ui.painter().rect_filled(screen, CornerRadius::ZERO, backdrop_col);
            ui.multiply_opacity(open_t);

            match current {
                LightboxContent::ChatMedia {
                    chat_jid,
                    mut msg_id,
                    mut auto_open_video,
                    album_ids,
                    grid_mode,
                } => {
                    let chat_msgs = cache.messages.get(&chat_jid);
                    let nav_ids: Vec<String> = if let Some(ref aids) = album_ids {
                        aids.clone()
                    } else {
                        chat_media_ids(cache, &chat_jid)
                    };
                    if !grid_mode {
                        if left_pressed
                            && let Some(pid) = step_media_id(&nav_ids, &msg_id, false)
                        {
                            state.stop_video();
                            msg_id = pid;
                            auto_open_video = false;
                            state.zoom = 1.0;
                            state.pan = Vec2::ZERO;
                            state.content = Some(LightboxContent::ChatMedia {
                                chat_jid: chat_jid.clone(),
                                msg_id: msg_id.clone(),
                                auto_open_video: false,
                                album_ids: album_ids.clone(),
                                grid_mode: false,
                            });
                        } else if right_pressed
                            && let Some(nid) = step_media_id(&nav_ids, &msg_id, true)
                        {
                            state.stop_video();
                            msg_id = nid;
                            auto_open_video = false;
                            state.zoom = 1.0;
                            state.pan = Vec2::ZERO;
                            state.content = Some(LightboxContent::ChatMedia {
                                chat_jid: chat_jid.clone(),
                                msg_id: msg_id.clone(),
                                auto_open_video: false,
                                album_ids: album_ids.clone(),
                                grid_mode: false,
                            });
                        }
                    }
                    let msg: Option<ChatMessage> = chat_msgs
                        .and_then(|list| list.iter().find(|m| m.id == msg_id))
                        .cloned();
                    let Some(msg) = msg else {
                        state.close();
                        return;
                    };
                    let Some(media) = msg.media.as_ref() else {
                        state.close();
                        return;
                    };

                    if media.local_path.is_none() && !media.downloading && media.can_download() {
                        let _ = cmd_tx.send(UiCommand::DownloadMedia {
                            chat_jid: chat_jid.clone(),
                            msg_id: msg_id.clone(),
                            sender_jid: msg.sender_jid.clone(),
                            from_me: msg.from_me,
                            media: media.clone(),
                            silent: true,
                        });
                        action = Some(ChatAction::StartDownload {
                            chat_jid: chat_jid.clone(),
                            msg_id: msg_id.clone(),
                        });
                    }

                    let total_nav = nav_ids.len().max(1);
                    let cur_pos = nav_ids
                        .iter()
                        .position(|id| id == &msg_id)
                        .map(|i| i + 1)
                        .unwrap_or(1);
                    let prev_id = step_media_id(&nav_ids, &msg_id, false);
                    let next_id = step_media_id(&nav_ids, &msg_id, true);

                    let mut missing_ids = Vec::new();
                    let mut local_files = Vec::new();
                    if let Some(list) = chat_msgs {
                        for id in &nav_ids {
                            if let Some(m) = list.iter().find(|x| &x.id == id)
                                && let Some(med) = &m.media
                            {
                                if let Some(p) = &med.local_path {
                                    local_files.push((p.clone(), med.filename.clone()));
                                } else if !med.downloading && med.can_download() {
                                    missing_ids.push(m.id.clone());
                                }
                            }
                        }
                    }

                    // Silently prefetch prev/next items in single view for smooth stepping
                    if !grid_mode
                        && let Some(list) = chat_msgs
                    {
                        for adj_id in prev_id.iter().chain(next_id.iter()) {
                            if let Some(m) = list.iter().find(|x| &x.id == adj_id)
                                && let Some(med) = &m.media
                                && med.local_path.is_none()
                                && !med.downloading
                                && med.can_download()
                                && cache.prefs.auto_download.allows_media_kind(med.kind)
                                && med.file_length <= 6 * 1024 * 1024
                                && state.prefetch_attempted.insert(m.id.clone())
                            {
                                let _ = cmd_tx.send(UiCommand::DownloadMedia {
                                    chat_jid: chat_jid.clone(),
                                    msg_id: m.id.clone(),
                                    sender_jid: m.sender_jid.clone(),
                                    from_me: m.from_me,
                                    media: med.clone(),
                                    silent: true,
                                });
                            }
                        }
                    }

                    let is_video = media.kind == MediaKind::Video;
                    let sender_label = if msg.from_me {
                        "You".to_string()
                    } else {
                        cache.resolve_sender_name(&msg.sender_jid, &msg.sender_name)
                    };
                    let time_sub = format!(
                        "{} at {}",
                        format_date_separator(msg.timestamp),
                        format_message_time(msg.timestamp)
                    );
                    let subtitle = if total_nav > 1 {
                        if grid_mode {
                            format!("{total_nav} items - {time_sub}")
                        } else {
                            format!("{cur_pos} of {total_nav} - {time_sub}")
                        }
                    } else {
                        time_sub
                    };

                    if grid_mode {
                        state.stop_video();
                    } else {
                        if !is_video {
                            if copy_pressed && (media.local_path.is_some() || media.can_download()) {
                                action = Some(ChatAction::CopyPhoto {
                                    chat_jid: chat_jid.clone(),
                                    msg_id: msg_id.clone(),
                                });
                            }
                            if plus_pressed {
                                state.zoom = clamp_zoom(state.zoom * 1.25);
                            } else if minus_pressed {
                                state.zoom = clamp_zoom(state.zoom / 1.25);
                                if state.zoom <= 1.0 {
                                    state.pan = Vec2::ZERO;
                                }
                            } else if zero_pressed {
                                state.zoom = 1.0;
                                state.pan = Vec2::ZERO;
                            }
                        } else if play_pressed
                            && let Some(vp) = state.video_player.as_ref()
                        {
                            vp.toggle_play();
                        }
                    }

                    let top_bar_rect =
                        Rect::from_min_size(screen.min, Vec2::new(screen.width(), 54.0));
                    ui.painter().rect_filled(top_bar_rect, CornerRadius::ZERO, bar_col);
                    ui.painter().line_segment(
                        [
                            pos2(top_bar_rect.left(), top_bar_rect.bottom()),
                            pos2(top_bar_rect.right(), top_bar_rect.bottom()),
                        ],
                        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 26)),
                    );

                    let mut top_ui = ui.new_child(
                        UiBuilder::new().max_rect(top_bar_rect.shrink2(Vec2::new(12.0, 8.0))),
                    );
                    let narrow_lb = screen.width() < 640.0;
                    let very_narrow_lb = screen.width() < 480.0;
                    let title_max_w = (top_bar_rect.width()
                        - if very_narrow_lb {
                            190.0
                        } else if narrow_lb {
                            280.0
                        } else {
                            430.0
                        })
                    .max(56.0);
                    top_ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.set_max_width(title_max_w);
                            ui.spacing_mut().item_spacing.y = 1.0;
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&sender_label)
                                        .strong()
                                        .size(13.5)
                                        .color(Color32::WHITE),
                                )
                                .truncate(),
                            );
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&subtitle)
                                        .size(11.5)
                                        .color(Color32::from_rgb(0xA6, 0xAC, 0xBA)),
                                )
                                .truncate(),
                            );
                        });

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = if narrow_lb { 4.0 } else { 8.0 };
                            let (cls_r, cls_resp) =
                                ui.allocate_exact_size(Vec2::splat(32.0), Sense::click());
                            let cls_resp = cls_resp
                                .on_hover_cursor(CursorIcon::PointingHand)
                                .on_hover_text("Close (Esc)");
                            ui.painter().circle_filled(
                                cls_r.center(),
                                16.0,
                                if cls_resp.hovered() {
                                    Color32::from_rgb(0x3B, 0x41, 0x50)
                                } else {
                                    pill_bg
                                },
                            );
                            paint_close_icon(ui.painter(), cls_r.center(), 13.0, Color32::WHITE);
                            if cls_resp.clicked() {
                                should_close = true;
                            }

                            if total_nav > 1 {
                                let (toggle_lbl, toggle_w) = if grid_mode {
                                    if narrow_lb {
                                        ("Single".to_string(), 54.0)
                                    } else {
                                        ("Single View".to_string(), 82.0)
                                    }
                                } else if narrow_lb {
                                    (format!("Grid {total_nav}"), 58.0)
                                } else {
                                    (format!("Grid ({total_nav})"), 82.0)
                                };
                                if pill_button(
                                    ui,
                                    &toggle_lbl,
                                    pill_bg,
                                    Color32::WHITE,
                                    pill_border,
                                    8,
                                    Vec2::new(toggle_w, 28.0),
                                    true,
                                )
                                .on_hover_text(if grid_mode {
                                    "Return to single media view"
                                } else {
                                    "Browse all items in a grid"
                                })
                                .clicked()
                                {
                                    state.content = Some(LightboxContent::ChatMedia {
                                        chat_jid: chat_jid.clone(),
                                        msg_id: msg_id.clone(),
                                        auto_open_video: false,
                                        album_ids: album_ids.clone(),
                                        grid_mode: !grid_mode,
                                    });
                                    state.zoom = 1.0;
                                    state.pan = Vec2::ZERO;
                                }
                            }

                            if grid_mode {
                                if !local_files.is_empty()
                                    && pill_button(
                                        ui,
                                        if narrow_lb { "Save All" } else { "Save All..." },
                                        pill_bg,
                                        Color32::WHITE,
                                        pill_border,
                                        8,
                                        Vec2::new(if narrow_lb { 64.0 } else { 78.0 }, 28.0),
                                        true,
                                    )
                                    .on_hover_text("Save all downloaded album items to a folder")
                                    .clicked()
                                {
                                    save_album_to_folder(local_files.clone());
                                }
                                if !missing_ids.is_empty()
                                    && pill_button(
                                        ui,
                                        &if narrow_lb {
                                            format!("DL ({})", missing_ids.len())
                                        } else {
                                            format!("Download All ({})", missing_ids.len())
                                        },
                                        pill_bg,
                                        Color32::WHITE,
                                        pill_border,
                                        8,
                                        Vec2::new(if narrow_lb { 62.0 } else { 112.0 }, 28.0),
                                        true,
                                    )
                                    .on_hover_text("Download all missing items in this album")
                                    .clicked()
                                {
                                    action = Some(ChatAction::DownloadAlbum {
                                        chat_jid: chat_jid.clone(),
                                        msg_ids: missing_ids.clone(),
                                    });
                                }
                            } else {
                                if !very_narrow_lb
                                    && pill_button(
                                        ui,
                                        if narrow_lb { "Jump" } else { "Go to Message" },
                                        pill_bg,
                                        Color32::WHITE,
                                        pill_border,
                                        8,
                                        Vec2::new(if narrow_lb { 50.0 } else { 104.0 }, 28.0),
                                        true,
                                    )
                                    .on_hover_text("Jump to this message in the conversation")
                                    .clicked()
                                {
                                    action = Some(ChatAction::JumpToMessage {
                                        chat_jid: chat_jid.clone(),
                                        msg_id: msg_id.clone(),
                                    });
                                    should_close = true;
                                }

                                if !is_video
                                    && (media.local_path.is_some() || media.can_download())
                                    && pill_button(
                                        ui,
                                        "Copy",
                                        pill_bg,
                                        Color32::WHITE,
                                        pill_border,
                                        8,
                                        Vec2::new(50.0, 28.0),
                                        true,
                                    )
                                    .on_hover_text("Copy photo to clipboard (Ctrl+C)")
                                    .clicked()
                                {
                                    action = Some(ChatAction::CopyPhoto {
                                        chat_jid: chat_jid.clone(),
                                        msg_id: msg_id.clone(),
                                    });
                                }

                                if let Some(local) = &media.local_path {
                                    if !is_video
                                        && pill_button(
                                            ui,
                                            "Open",
                                            pill_bg,
                                            Color32::WHITE,
                                            pill_border,
                                            8,
                                            Vec2::new(if narrow_lb { 48.0 } else { 60.0 }, 28.0),
                                            true,
                                        )
                                        .on_hover_text("Open with default desktop app")
                                        .clicked()
                                    {
                                        open_file_in_os(local);
                                    }
                                    if !very_narrow_lb
                                        && pill_button(
                                            ui,
                                            if narrow_lb { "Save" } else { "Save As" },
                                            pill_bg,
                                            Color32::WHITE,
                                            pill_border,
                                            8,
                                            Vec2::new(if narrow_lb { 48.0 } else { 68.0 }, 28.0),
                                            true,
                                        )
                                        .on_hover_text("Save a copy to folder")
                                        .clicked()
                                    {
                                        action = Some(ChatAction::SaveMedia {
                                            chat_jid: chat_jid.clone(),
                                            msg_id: msg_id.clone(),
                                            pick_location: true,
                                        });
                                    }
                                }

                                if !is_video && !very_narrow_lb {
                                    if pill_button(
                                        ui,
                                        "+",
                                        pill_bg,
                                        Color32::WHITE,
                                        pill_border,
                                        8,
                                        Vec2::new(32.0, 28.0),
                                        state.zoom < LIGHTBOX_ZOOM_MAX,
                                    )
                                    .on_hover_text("Zoom in (+)")
                                    .clicked()
                                    {
                                        state.zoom = clamp_zoom(state.zoom * 1.25);
                                    }

                                    let pct_label = format!("{}%", (state.zoom * 100.0).round() as i32);
                                    if pill_button(
                                        ui,
                                        &pct_label,
                                        pill_bg,
                                        Color32::WHITE,
                                        pill_border,
                                        8,
                                        Vec2::new(50.0, 28.0),
                                        true,
                                    )
                                    .on_hover_text("Reset zoom (0)")
                                    .clicked()
                                    {
                                        state.zoom = 1.0;
                                        state.pan = Vec2::ZERO;
                                    }

                                    if pill_button(
                                        ui,
                                        "-",
                                        pill_bg,
                                        Color32::WHITE,
                                        pill_border,
                                        8,
                                        Vec2::new(32.0, 28.0),
                                        state.zoom > LIGHTBOX_ZOOM_MIN,
                                    )
                                    .on_hover_text("Zoom out (-)")
                                    .clicked()
                                    {
                                        state.zoom = clamp_zoom(state.zoom / 1.25);
                                        if state.zoom <= 1.0 {
                                            state.pan = Vec2::ZERO;
                                        }
                                    }
                                }
                            }
                        });
                    });

                    if grid_mode {
                        let grid_area = Rect::from_min_max(
                            pos2(screen.left() + 16.0, top_bar_rect.bottom() + 14.0),
                            pos2(screen.right() - 16.0, screen.bottom() - 16.0),
                        );
                        let max_grid_w = grid_area.width().clamp(220.0, 900.0);
                        let centered_grid_rect = Rect::from_min_size(
                            pos2(grid_area.center().x - max_grid_w * 0.5, grid_area.top()),
                            Vec2::new(max_grid_w, grid_area.height()),
                        );
                        let mut grid_ui = ui.new_child(UiBuilder::new().max_rect(centered_grid_rect));
                        let mut grid_dl_budget = 4usize;
                        let mut clicked_item: Option<String> = None;
                        let mut dl_batch = Vec::new();
                        egui::ScrollArea::vertical()
                            .id_salt("wa_lb_album_grid_scroll")
                            .auto_shrink([false, false])
                            .show(&mut grid_ui, |ui| {
                                let tile_gap = 10.0;
                                let cols = ((max_grid_w / 172.0).floor() as usize).clamp(2, 5);
                                let tile_side = ((max_grid_w - tile_gap * (cols as f32 - 1.0) - 18.0)
                                    / cols as f32)
                                    .clamp(110.0, 176.0);
                                for (row_idx, chunk) in nav_ids.chunks(cols).enumerate() {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = tile_gap;
                                        for (col_idx, item_id) in chunk.iter().enumerate() {
                                            let ord = row_idx * cols + col_idx + 1;
                                            let item_msg = chat_msgs
                                                .and_then(|list| list.iter().find(|m| &m.id == item_id));
                                            let (tile_r, tile_resp) = ui.allocate_exact_size(
                                                Vec2::splat(tile_side),
                                                Sense::click(),
                                            );
                                            let tile_resp = tile_resp
                                                .on_hover_cursor(CursorIcon::PointingHand)
                                                .on_hover_text(format!("View item #{ord}"));
                                            if let Some(m) = item_msg
                                                && let Some(med) = &m.media
                                            {
                                                let is_vid = med.kind == MediaKind::Video;
                                                let tex_p = (!is_vid)
                                                    .then_some(med.local_path.as_deref())
                                                    .flatten()
                                                    .or(med.thumbnail_path.as_deref());
                                                if let Some(p) = tex_p {
                                                    if ui.is_rect_visible(tile_r) {
                                                        let _ = state.load_thumb_texture(ctx, p);
                                                    }
                                                    if let Some(tex) = state
                                                        .thumb_textures
                                                        .get(p)
                                                        .or_else(|| state.textures.get(p))
                                                    {
                                                        let uv = compute_cover_uv(
                                                            tex.resolution_vec2(),
                                                            tile_r.size(),
                                                        );
                                                        egui::Image::new((tex.id(), tile_r.size()))
                                                            .uv(uv)
                                                            .corner_radius(CornerRadius::same(10))
                                                            .paint_at(ui, tile_r);
                                                    } else {
                                                        ui.painter().rect_filled(
                                                            tile_r,
                                                            CornerRadius::same(10),
                                                            Color32::from_rgb(0x1B, 0x1F, 0x28),
                                                        );
                                                        if state.failed.contains(p) {
                                                            paint_ink_centered_text(
                                                                ui.painter(),
                                                                tile_r.center(),
                                                                "Failed",
                                                                FontId::proportional(11.0),
                                                                Color32::from_rgb(0xD8, 0xDF, 0xEA),
                                                            );
                                                        }
                                                    }
                                                } else {
                                                    ui.painter().rect_filled(
                                                        tile_r,
                                                        CornerRadius::same(10),
                                                        Color32::from_rgb(0x1B, 0x1F, 0x28),
                                                    );
                                                    paint_photo_icon(
                                                        ui.painter(),
                                                        tile_r.center(),
                                                        28.0,
                                                        Color32::from_rgb(0x80, 0x87, 0x98),
                                                    );
                                                }
                                                if med.local_path.is_none()
                                                    && !med.downloading
                                                    && med.can_download()
                                                    && med.file_length <= 6 * 1024 * 1024
                                                    && grid_dl_budget > 0
                                                    && ui.is_rect_visible(tile_r)
                                                    && state.prefetch_attempted.insert(m.id.clone())
                                                {
                                                    grid_dl_budget -= 1;
                                                    dl_batch.push(m.id.clone());
                                                }
                                                if is_vid {
                                                    ui.painter().circle_filled(
                                                        tile_r.center(),
                                                        18.0,
                                                        Color32::from_rgba_unmultiplied(0, 0, 0, 175),
                                                    );
                                                    paint_play_icon(
                                                        ui.painter(),
                                                        tile_r.center(),
                                                        16.0,
                                                        Color32::WHITE,
                                                    );
                                                } else if med.downloading {
                                                    let sr = Rect::from_center_size(
                                                        tile_r.center(),
                                                        Vec2::splat(22.0),
                                                    );
                                                    ui.scope_builder(UiBuilder::new().max_rect(sr), |ui| {
                                                        ui.spinner();
                                                    });
                                                }
                                            }
                                            let is_active = item_id == &msg_id;
                                            let border_stroke = if is_active || tile_resp.hovered() {
                                                Stroke::new(2.0, Color32::from_rgb(0xF0, 0xED, 0xE6))
                                            } else {
                                                Stroke::new(
                                                    1.0,
                                                    Color32::from_rgba_unmultiplied(255, 255, 255, 36),
                                                )
                                            };
                                            ui.painter().rect_stroke(
                                                tile_r,
                                                CornerRadius::same(10),
                                                border_stroke,
                                                egui::StrokeKind::Inside,
                                            );
                                            let idx_pill = Rect::from_min_size(
                                                pos2(tile_r.left() + 6.0, tile_r.top() + 6.0),
                                                Vec2::new(28.0, 18.0),
                                            );
                                            ui.painter().rect_filled(
                                                idx_pill,
                                                CornerRadius::same(9),
                                                Color32::from_rgba_unmultiplied(0, 0, 0, 175),
                                            );
                                            paint_ink_centered_text(
                                                ui.painter(),
                                                idx_pill.center(),
                                                &format!("#{ord}"),
                                                FontId::proportional(10.5),
                                                Color32::WHITE,
                                            );
                                            if tile_resp.clicked() {
                                                clicked_item = Some(item_id.clone());
                                            }
                                        }
                                    });
                                    ui.add_space(tile_gap);
                                }
                            });
                        if !dl_batch.is_empty() && action.is_none() {
                            action = Some(ChatAction::DownloadAlbum {
                                chat_jid: chat_jid.clone(),
                                msg_ids: dl_batch,
                            });
                        }
                        if let Some(target_id) = clicked_item {
                            state.content = Some(LightboxContent::ChatMedia {
                                chat_jid,
                                msg_id: target_id,
                                auto_open_video: false,
                                album_ids,
                                grid_mode: false,
                            });
                            state.zoom = 1.0;
                            state.pan = Vec2::ZERO;
                            state.last_scrolled_msg_id = None;
                            ctx.request_repaint();
                        }
                        return;
                    }

                    let caption_text = media
                        .caption
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                        .or_else(|| (!msg.text.trim().is_empty()).then_some(msg.text.as_str()));
                    let filmstrip_h = if total_nav > 1 { 62.0 } else { 0.0 };
                    let caption_h = if caption_text.is_some() { 48.0 } else { 14.0 };
                    let bottom_reserve = filmstrip_h + caption_h;
                    let video_controls_reserve = if is_video { 58.0 } else { 0.0 };
                    let stage_rect = Rect::from_min_max(
                        pos2(screen.left(), top_bar_rect.bottom()),
                        pos2(screen.right(), (screen.bottom() - bottom_reserve).max(top_bar_rect.bottom() + 80.0)),
                    );
                    let video_stage_rect = Rect::from_min_max(
                        stage_rect.min,
                        pos2(
                            stage_rect.right(),
                            (stage_rect.bottom() - video_controls_reserve).max(stage_rect.top() + 60.0),
                        ),
                    );
                    let avail = Vec2::new(
                        (video_stage_rect.width() - 128.0).max(160.0),
                        (video_stage_rect.height() - 32.0).max(120.0),
                    );

                    let stage_resp = ui.interact(
                        stage_rect,
                        ui.scope_id().with("wa_lb_stage"),
                        Sense::click_and_drag(),
                    );

                    if !is_video {
                        if stage_resp.hovered() {
                            let scroll_y = ui.input(|i| i.smooth_scroll_delta.y);
                            if scroll_y.abs() > 0.5 {
                                let factor = (1.0 + scroll_y * 0.0025).clamp(0.75, 1.35);
                                state.zoom = clamp_zoom(state.zoom * factor);
                                if state.zoom <= 1.0 {
                                    state.pan = Vec2::ZERO;
                                }
                            }
                        }
                        if stage_resp.double_clicked() {
                            if state.zoom > 1.05 {
                                state.zoom = 1.0;
                                state.pan = Vec2::ZERO;
                            } else {
                                state.zoom = 2.0;
                            }
                        }
                        if stage_resp.dragged() && state.zoom > 1.01 {
                            state.pan += stage_resp.drag_delta();
                        }
                    }

                    if !is_video {
                        stage_resp.context_menu(|ui| {
                            if (media.local_path.is_some() || media.can_download())
                                && ui.button("Copy Photo").clicked()
                            {
                                action = Some(ChatAction::CopyPhoto {
                                    chat_jid: chat_jid.clone(),
                                    msg_id: msg_id.clone(),
                                });
                                ui.close();
                            }
                            if media.local_path.is_some() || media.can_download() {
                                if ui.button("Save to Folder").clicked() {
                                    action = Some(ChatAction::SaveMedia {
                                        chat_jid: chat_jid.clone(),
                                        msg_id: msg_id.clone(),
                                        pick_location: false,
                                    });
                                    ui.close();
                                }
                                if ui.button("Save As...").clicked() {
                                    action = Some(ChatAction::SaveMedia {
                                        chat_jid: chat_jid.clone(),
                                        msg_id: msg_id.clone(),
                                        pick_location: true,
                                    });
                                    ui.close();
                                }
                            }
                        });
                    }

                    let mut vid_tex_info: Option<(egui::TextureId, Vec2)> = None;
                    let mut vid_snap: Option<VideoPlayerSnapshot> = None;
                    if is_video && let Some(local) = &media.local_path {
                        let start_auto = auto_open_video || album_ids.is_none();
                        let is_gif = media.is_gif_video();
                        state.ensure_video_player(ctx, local, start_auto, is_gif, is_gif);
                        if let Some(vp) = state.video_player.as_mut() {
                            vid_tex_info = vp
                                .poll_texture(ctx)
                                .map(|t| (t.id(), t.resolution_vec2()));
                            let snap = vp.snapshot();
                            if snap.is_playing {
                                ctx.request_repaint_after(std::time::Duration::from_millis(50));
                            }
                            vid_snap = Some(snap);
                        }
                    }

                    let tex_path_full = (!is_video)
                        .then_some(media.local_path.as_deref())
                        .flatten();
                    let tex_path_thumb = media.thumbnail_path.as_deref();
                    let chosen_path = tex_path_full.or(tex_path_thumb).map(Path::to_path_buf);

                    let base_size = if let Some((vw, vh)) =
                        vid_snap.as_ref().and_then(|s| s.video_size)
                    {
                        fit_image_size(Vec2::new(vw as f32, vh as f32), avail)
                    } else if let Some((_, vtz)) = vid_tex_info {
                        fit_image_size(vtz, avail)
                    } else if let Some(ref p) = chosen_path {
                        let _ = state.load_texture(ctx, p);
                        if let Some(tex) = state.textures.get(p) {
                            fit_image_size(tex.resolution_vec2(), avail)
                        } else if let Some((w, h)) = media.width.zip(media.height) {
                            fit_image_size(Vec2::new(w as f32, h as f32), avail)
                        } else {
                            Vec2::new(420.0, 320.0).min(avail)
                        }
                    } else if let Some((w, h)) = media.width.zip(media.height) {
                        fit_image_size(Vec2::new(w as f32, h as f32), avail)
                    } else {
                        Vec2::new(460.0, 320.0).min(avail)
                    };

                    let scaled_size = if is_video {
                        base_size
                    } else {
                        base_size * smooth_zoom
                    };
                    let target_stage = if is_video { video_stage_rect } else { stage_rect };
                    let max_pan_x = ((scaled_size.x - target_stage.width()) * 0.5 + 48.0).max(0.0);
                    let max_pan_y = ((scaled_size.y - target_stage.height()) * 0.5 + 48.0).max(0.0);
                    state.pan.x = state.pan.x.clamp(-max_pan_x, max_pan_x);
                    state.pan.y = state.pan.y.clamp(-max_pan_y, max_pan_y);
                    let draw_rect =
                        Rect::from_center_size(target_stage.center() + state.pan, scaled_size);

                    if let Some((vtex_id, _)) = vid_tex_info {
                        let mut clipped_ui = ui.new_child(UiBuilder::new().max_rect(target_stage));
                        clipped_ui.set_clip_rect(target_stage);
                        let corner = if media.is_video_note() {
                            CornerRadius::same(((draw_rect.width().min(draw_rect.height()) * 0.5).clamp(14.0, 250.0)) as u8)
                        } else {
                            CornerRadius::same(12)
                        };
                        egui::Image::new((vtex_id, draw_rect.size()))
                            .corner_radius(corner)
                            .paint_at(&clipped_ui, draw_rect);
                    } else if let Some(ref p) = chosen_path
                        && let Some(tex) = state.textures.get(p)
                    {
                        let mut clipped_ui = ui.new_child(UiBuilder::new().max_rect(target_stage));
                        clipped_ui.set_clip_rect(target_stage);
                        egui::Image::new((tex.id(), draw_rect.size()))
                            .corner_radius(CornerRadius::same(if is_video { 12 } else { 8 }))
                            .paint_at(&clipped_ui, draw_rect);
                    } else {
                        ui.painter().rect_filled(
                            draw_rect,
                            CornerRadius::same(14),
                            Color32::from_rgb(0x1B, 0x1F, 0x28),
                        );
                        paint_photo_icon(
                            ui.painter(),
                            pos2(draw_rect.center().x, draw_rect.center().y - 16.0),
                            48.0,
                            Color32::from_rgb(0x80, 0x87, 0x98),
                        );
                        if !is_video {
                            if chosen_path.as_ref().is_some_and(|p| state.failed.contains(p)) {
                                paint_ink_centered_text(
                                    ui.painter(),
                                    pos2(draw_rect.center().x, draw_rect.center().y + 24.0),
                                    "Failed to load image",
                                    FontId::proportional(13.0),
                                    Color32::from_rgb(0xD8, 0xDF, 0xEA),
                                );
                            } else if media.downloading {
                                let spin_r = Rect::from_center_size(
                                    pos2(draw_rect.center().x, draw_rect.center().y + 28.0),
                                    Vec2::splat(24.0),
                                );
                                ui.scope_builder(UiBuilder::new().max_rect(spin_r), |ui| {
                                    ui.spinner();
                                });
                            }
                        }
                    }

                    if is_video {
                        let btn_c = draw_rect.center();
                        if media.local_path.is_some() {
                            let snap = vid_snap.unwrap_or_default();
                            let vid_click_resp = ui
                                .interact(
                                    draw_rect,
                                    ui.scope_id().with("wa_lb_video_canvas"),
                                    Sense::click(),
                                )
                                .on_hover_cursor(CursorIcon::PointingHand)
                                .on_hover_text(if snap.is_playing {
                                    "Pause (Space)"
                                } else {
                                    "Play (Space)"
                                });
                            if vid_click_resp.clicked()
                                && let Some(vp) = state.video_player.as_ref()
                            {
                                vp.toggle_play();
                            }

                            if let Some(err) = &snap.error {
                                let err_r = Rect::from_center_size(
                                    btn_c,
                                    Vec2::new((draw_rect.width() - 24.0).clamp(180.0, 320.0), 34.0),
                                );
                                ui.painter().rect_filled(
                                    err_r,
                                    CornerRadius::same(10),
                                    Color32::from_rgba_unmultiplied(120, 24, 24, 220),
                                );
                                ui.painter().text(
                                    err_r.center(),
                                    egui::Align2::CENTER_CENTER,
                                    err,
                                    FontId::proportional(11.5),
                                    Color32::WHITE,
                                );
                            } else if !snap.is_playing {
                                ui.painter().circle_filled(
                                    btn_c,
                                    30.0,
                                    Color32::from_rgba_unmultiplied(0, 0, 0, 175),
                                );
                                ui.painter().circle_stroke(
                                    btn_c,
                                    30.0,
                                    Stroke::new(2.0, Color32::WHITE),
                                );
                                paint_play_icon(ui.painter(), btn_c, 28.0, Color32::WHITE);
                            }

                            render_video_controls_bar(
                                ui,
                                &state.video_player,
                                &snap,
                                media.duration_secs,
                                stage_rect,
                                draw_rect,
                            );
                        } else {
                            let play_r = Rect::from_center_size(btn_c, Vec2::splat(64.0));
                            let play_resp = ui.allocate_rect(play_r, Sense::click());
                            ui.painter().circle_filled(
                                play_r.center(),
                                30.0,
                                Color32::from_rgba_unmultiplied(0, 0, 0, 185),
                            );
                            ui.painter().circle_stroke(
                                play_r.center(),
                                30.0,
                                Stroke::new(2.0, Color32::WHITE),
                            );
                            if media.downloading {
                                let sr = Rect::from_center_size(play_r.center(), Vec2::splat(26.0));
                                let mut spin_ui = ui.new_child(UiBuilder::new().max_rect(sr));
                                spin_ui.visuals_mut().override_text_color = Some(Color32::WHITE);
                                spin_ui.spinner();
                                let lbl_rect = Rect::from_center_size(
                                    pos2(play_r.center().x, play_r.bottom() + 20.0),
                                    Vec2::new(210.0, 26.0),
                                );
                                ui.painter().rect_filled(
                                    lbl_rect,
                                    CornerRadius::same(12),
                                    Color32::from_rgba_unmultiplied(0, 0, 0, 180),
                                );
                                ui.painter().text(
                                    lbl_rect.center(),
                                    egui::Align2::CENTER_CENTER,
                                    format!("Downloading video ({})...", format_file_size(media.file_length)),
                                    FontId::proportional(11.5),
                                    Color32::WHITE,
                                );
                                if !auto_open_video {
                                    state.content = Some(LightboxContent::ChatMedia {
                                        chat_jid: chat_jid.clone(),
                                        msg_id: msg_id.clone(),
                                        auto_open_video: true,
                                        album_ids: album_ids.clone(),
                                        grid_mode: false,
                                    });
                                }
                            } else {
                                paint_download_icon(ui.painter(), play_r.center(), 24.0, Color32::WHITE);
                                if play_resp
                                    .on_hover_cursor(CursorIcon::PointingHand)
                                    .on_hover_text("Download & play video")
                                    .clicked()
                                    && media.can_download()
                                {
                                    state.content = Some(LightboxContent::ChatMedia {
                                        chat_jid: chat_jid.clone(),
                                        msg_id: msg_id.clone(),
                                        auto_open_video: true,
                                        album_ids: album_ids.clone(),
                                        grid_mode: false,
                                    });
                                    let _ = cmd_tx.send(UiCommand::DownloadMedia {
                                        chat_jid: chat_jid.clone(),
                                        msg_id: msg_id.clone(),
                                        sender_jid: msg.sender_jid.clone(),
                                        from_me: msg.from_me,
                                        media: media.clone(),
                                        silent: true,
                                    });
                                    action = Some(ChatAction::StartDownload {
                                        chat_jid: chat_jid.clone(),
                                        msg_id: msg_id.clone(),
                                    });
                                }
                            }
                        }
                    } else if media.local_path.is_none() && (media.downloading || media.can_download())
                    {
                        let badge_r = Rect::from_center_size(
                            pos2(stage_rect.center().x, stage_rect.top() + 22.0),
                            Vec2::new(210.0, 28.0),
                        );
                        ui.painter().rect_filled(
                            badge_r,
                            CornerRadius::same(14),
                            Color32::from_rgba_unmultiplied(15, 18, 25, 210),
                        );
                        ui.painter().text(
                            badge_r.center(),
                            egui::Align2::CENTER_CENTER,
                            format!(
                                "Loading full photo ({})...",
                                format_file_size(media.file_length)
                            ),
                            FontId::proportional(11.5),
                            Color32::WHITE,
                        );
                    }

                    let mut nav_hit = false;
                    let mut pending_nav_msg: Option<String> = None;
                    if let Some(pid) = prev_id {
                        let prev_r = Rect::from_center_size(
                            pos2(stage_rect.left() + 30.0, stage_rect.center().y),
                            Vec2::splat(40.0),
                        );
                        let resp = ui
                            .interact(prev_r, ui.scope_id().with("lb_prev"), Sense::click())
                            .on_hover_cursor(CursorIcon::PointingHand)
                            .on_hover_text("Previous media (Left arrow)");
                        nav_hit |= resp.hovered();
                        ui.painter().circle_filled(
                            prev_r.center(),
                            20.0,
                            if resp.hovered() {
                                Color32::from_rgba_unmultiplied(55, 62, 78, 230)
                            } else {
                                Color32::from_rgba_unmultiplied(24, 28, 36, 210)
                            },
                        );
                        paint_chevron_left(ui.painter(), prev_r.center(), 14.0, Color32::WHITE);
                        if resp.clicked() {
                            pending_nav_msg = Some(pid);
                        }
                    }
                    if let Some(nid) = next_id {
                        let next_r = Rect::from_center_size(
                            pos2(stage_rect.right() - 30.0, stage_rect.center().y),
                            Vec2::splat(40.0),
                        );
                        let resp = ui
                            .interact(next_r, ui.scope_id().with("lb_next"), Sense::click())
                            .on_hover_cursor(CursorIcon::PointingHand)
                            .on_hover_text("Next media (Right arrow)");
                        nav_hit |= resp.hovered();
                        ui.painter().circle_filled(
                            next_r.center(),
                            20.0,
                            if resp.hovered() {
                                Color32::from_rgba_unmultiplied(55, 62, 78, 230)
                            } else {
                                Color32::from_rgba_unmultiplied(24, 28, 36, 210)
                            },
                        );
                        paint_chevron_right(ui.painter(), next_r.center(), 14.0, Color32::WHITE);
                        if resp.clicked() {
                            pending_nav_msg = Some(nid);
                        }
                    }

                    if let Some(cap) = caption_text {
                        let cap_rect = Rect::from_min_max(
                            pos2(screen.left() + 16.0, stage_rect.bottom() + 4.0),
                            pos2(screen.right() - 16.0, screen.bottom() - filmstrip_h - 4.0),
                        );
                        let mut cap_ui = ui.new_child(UiBuilder::new().max_rect(cap_rect));
                        cap_ui.vertical_centered(|ui| {
                            ui.set_max_width((screen.width() - 48.0).clamp(180.0, 680.0));
                            egui::Frame::new()
                                .fill(Color32::from_rgba_unmultiplied(20, 24, 32, 225))
                                .corner_radius(CornerRadius::same(12))
                                .inner_margin(egui::Margin::symmetric(14, 7))
                                .show(ui, |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(cap).size(12.5).color(Color32::WHITE),
                                        )
                                        .wrap(),
                                    );
                                });
                        });
                    }

                    if total_nav > 1 {
                        let strip_rect = Rect::from_min_max(
                            pos2(screen.left() + 48.0, screen.bottom() - 56.0),
                            pos2(screen.right() - 48.0, screen.bottom() - 6.0),
                        );
                        let mut strip_ui = ui.new_child(UiBuilder::new().max_rect(strip_rect));
                        let mut film_selected: Option<String> = None;
                        egui::ScrollArea::horizontal()
                            .id_salt(("wa_lb_filmstrip", &chat_jid))
                            .auto_shrink([true, false])
                            .show(&mut strip_ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    for item_id in &nav_ids {
                                        let is_active = item_id == &msg_id;
                                        let (tr, tresp) = ui.allocate_exact_size(
                                            Vec2::splat(44.0),
                                            Sense::click(),
                                        );
                                        let tresp = tresp.on_hover_cursor(CursorIcon::PointingHand);
                                        if let Some(m) = chat_msgs
                                            .and_then(|list| list.iter().find(|x| &x.id == item_id))
                                            && let Some(med) = &m.media
                                        {
                                            let is_vid = med.kind == MediaKind::Video;
                                            let tp = (!is_vid)
                                                .then_some(med.local_path.as_deref())
                                                .flatten()
                                                .or(med.thumbnail_path.as_deref());
                                            if let Some(p) = tp {
                                                if ui.is_rect_visible(tr) {
                                                    let _ = state.load_thumb_texture(ctx, p);
                                                }
                                                if let Some(tex) = state
                                                    .thumb_textures
                                                    .get(p)
                                                    .or_else(|| state.textures.get(p))
                                                {
                                                    let uv = compute_cover_uv(
                                                        tex.resolution_vec2(),
                                                        tr.size(),
                                                    );
                                                    egui::Image::new((tex.id(), tr.size()))
                                                        .uv(uv)
                                                        .corner_radius(CornerRadius::same(6))
                                                        .paint_at(ui, tr);
                                                } else {
                                                    ui.painter().rect_filled(
                                                        tr,
                                                        CornerRadius::same(6),
                                                        pill_bg,
                                                    );
                                                }
                                            } else {
                                                ui.painter().rect_filled(
                                                    tr,
                                                    CornerRadius::same(6),
                                                    pill_bg,
                                                );
                                                paint_photo_icon(
                                                    ui.painter(),
                                                    tr.center(),
                                                    16.0,
                                                    Color32::from_rgb(0x80, 0x87, 0x98),
                                                );
                                            }
                                            if is_vid {
                                                paint_play_icon(
                                                    ui.painter(),
                                                    tr.center(),
                                                    13.0,
                                                    Color32::WHITE,
                                                );
                                            }
                                        }
                                        ui.painter().rect_stroke(
                                            tr,
                                            CornerRadius::same(6),
                                            if is_active {
                                                Stroke::new(2.0, Color32::from_rgb(0xF0, 0xED, 0xE6))
                                            } else {
                                                Stroke::new(
                                                    1.0,
                                                    Color32::from_rgba_unmultiplied(255, 255, 255, 45),
                                                )
                                            },
                                            egui::StrokeKind::Inside,
                                        );
                                        if is_active
                                            && state.last_scrolled_msg_id.as_deref()
                                                != Some(msg_id.as_str())
                                        {
                                            state.last_scrolled_msg_id = Some(msg_id.clone());
                                            tresp.scroll_to_me(Some(Align::Center));
                                        }
                                        if tresp.clicked() && !is_active {
                                            film_selected = Some(item_id.clone());
                                        }
                                    }
                                });
                            });
                        if let Some(target_id) = film_selected {
                            pending_nav_msg = Some(target_id);
                        }
                    }

                    if let Some(target_id) = pending_nav_msg {
                        state.stop_video();
                        state.content = Some(LightboxContent::ChatMedia {
                            chat_jid,
                            msg_id: target_id,
                            auto_open_video: false,
                            album_ids,
                            grid_mode: false,
                        });
                        state.zoom = 1.0;
                        state.pan = Vec2::ZERO;
                        ctx.request_repaint();
                    } else if !nav_hit
                        && !is_video
                        && stage_resp.clicked()
                        && stage_resp
                            .interact_pointer_pos()
                            .is_some_and(|p| !draw_rect.contains(p))
                    {
                        should_close = true;
                    }
                }
                LightboxContent::ProfilePhoto {
                    jid: _,
                    fallback_jid: _,
                    is_group,
                    title,
                    full_path,
                    fallback_path,
                    loading_full,
                } => {
                    if plus_pressed {
                        state.zoom = clamp_zoom(state.zoom * 1.25);
                    } else if minus_pressed {
                        state.zoom = clamp_zoom(state.zoom / 1.25);
                        if state.zoom <= 1.0 {
                            state.pan = Vec2::ZERO;
                        }
                    } else if zero_pressed {
                        state.zoom = 1.0;
                        state.pan = Vec2::ZERO;
                    }

                    let active_path = full_path.as_ref().or(fallback_path.as_ref()).cloned();

                    let top_bar_rect =
                        Rect::from_min_size(screen.min, Vec2::new(screen.width(), 54.0));
                    ui.painter().rect_filled(top_bar_rect, CornerRadius::ZERO, bar_col);
                    ui.painter().line_segment(
                        [
                            pos2(top_bar_rect.left(), top_bar_rect.bottom()),
                            pos2(top_bar_rect.right(), top_bar_rect.bottom()),
                        ],
                        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 26)),
                    );

                    let mut top_ui = ui.new_child(
                        UiBuilder::new().max_rect(top_bar_rect.shrink2(Vec2::new(12.0, 8.0))),
                    );
                    let narrow_lb = screen.width() < 640.0;
                    let very_narrow_lb = screen.width() < 480.0;
                    let title_max_w = (top_bar_rect.width()
                        - if very_narrow_lb { 170.0 } else { 320.0 })
                    .max(68.0);
                    top_ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.set_max_width(title_max_w);
                            ui.spacing_mut().item_spacing.y = 1.0;
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&title)
                                        .strong()
                                        .size(13.5)
                                        .color(Color32::WHITE),
                                )
                                .truncate(),
                            );
                            ui.add(
                                egui::Label::new(
                                    RichText::new(if is_group {
                                        "Group Photo"
                                    } else {
                                        "Profile Photo"
                                    })
                                    .size(11.5)
                                    .color(Color32::from_rgb(0xA6, 0xAC, 0xBA)),
                                )
                                .truncate(),
                            );
                        });

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = if narrow_lb { 4.0 } else { 8.0 };
                            let (cls_r, cls_resp) =
                                ui.allocate_exact_size(Vec2::splat(32.0), Sense::click());
                            let cls_resp = cls_resp
                                .on_hover_cursor(CursorIcon::PointingHand)
                                .on_hover_text("Close (Esc)");
                            ui.painter().circle_filled(
                                cls_r.center(),
                                16.0,
                                if cls_resp.hovered() {
                                    Color32::from_rgb(0x3B, 0x41, 0x50)
                                } else {
                                    pill_bg
                                },
                            );
                            paint_close_icon(ui.painter(), cls_r.center(), 13.0, Color32::WHITE);
                            if cls_resp.clicked() {
                                should_close = true;
                            }

                            if let Some(ref p) = active_path {
                                if copy_pressed {
                                    let _ = crate::clipboard::copy_image_file_to_clipboard(ctx, p);
                                }
                                if pill_button(
                                    ui,
                                    "Copy",
                                    pill_bg,
                                    Color32::WHITE,
                                    pill_border,
                                    8,
                                    Vec2::new(50.0, 28.0),
                                    true,
                                )
                                .on_hover_text("Copy photo to clipboard (Ctrl+C)")
                                .clicked()
                                {
                                    let _ = crate::clipboard::copy_image_file_to_clipboard(ctx, p);
                                }
                                if pill_button(
                                    ui,
                                    "Open",
                                    pill_bg,
                                    Color32::WHITE,
                                    pill_border,
                                    8,
                                    Vec2::new(if narrow_lb { 48.0 } else { 60.0 }, 28.0),
                                    true,
                                )
                                .on_hover_text("Open with default desktop app")
                                .clicked()
                                {
                                    open_file_in_os(p);
                                }
                                if !very_narrow_lb
                                    && pill_button(
                                        ui,
                                        if narrow_lb { "Save" } else { "Save As" },
                                        pill_bg,
                                        Color32::WHITE,
                                        pill_border,
                                        8,
                                        Vec2::new(if narrow_lb { 48.0 } else { 68.0 }, 28.0),
                                        true,
                                    )
                                    .on_hover_text("Save a copy to folder")
                                    .clicked()
                                {
                                    save_copy_with_dialog(p, "profile_photo.jpg");
                                }
                            }

                            if !very_narrow_lb {
                                if pill_button(
                                    ui,
                                    "+",
                                    pill_bg,
                                    Color32::WHITE,
                                    pill_border,
                                    8,
                                    Vec2::new(32.0, 28.0),
                                    state.zoom < LIGHTBOX_ZOOM_MAX,
                                )
                                .on_hover_text("Zoom in (+)")
                                .clicked()
                                {
                                    state.zoom = clamp_zoom(state.zoom * 1.25);
                                }

                                let pct_label = format!("{}%", (state.zoom * 100.0).round() as i32);
                                if pill_button(
                                    ui,
                                    &pct_label,
                                    pill_bg,
                                    Color32::WHITE,
                                    pill_border,
                                    8,
                                    Vec2::new(50.0, 28.0),
                                    true,
                                )
                                .on_hover_text("Reset zoom (0)")
                                .clicked()
                                {
                                    state.zoom = 1.0;
                                    state.pan = Vec2::ZERO;
                                }

                                if pill_button(
                                    ui,
                                    "-",
                                    pill_bg,
                                    Color32::WHITE,
                                    pill_border,
                                    8,
                                    Vec2::new(32.0, 28.0),
                                    state.zoom > LIGHTBOX_ZOOM_MIN,
                                )
                                .on_hover_text("Zoom out (-)")
                                .clicked()
                                {
                                    state.zoom = clamp_zoom(state.zoom / 1.25);
                                    if state.zoom <= 1.0 {
                                        state.pan = Vec2::ZERO;
                                    }
                                }
                            }
                        });
                    });

                    let stage_rect = Rect::from_min_max(
                        pos2(screen.left(), top_bar_rect.bottom()),
                        pos2(screen.right(), screen.bottom() - 20.0),
                    );
                    let avail = Vec2::new(
                        (stage_rect.width() - 96.0).max(160.0),
                        (stage_rect.height() - 32.0).max(120.0),
                    );
                    let stage_resp = ui.interact(
                        stage_rect,
                        ui.scope_id().with("wa_lb_profile_stage"),
                        Sense::click_and_drag(),
                    );
                    if stage_resp.hovered() {
                        let scroll_y = ui.input(|i| i.smooth_scroll_delta.y);
                        if scroll_y.abs() > 0.5 {
                            let factor = (1.0 + scroll_y * 0.0025).clamp(0.75, 1.35);
                            state.zoom = clamp_zoom(state.zoom * factor);
                            if state.zoom <= 1.0 {
                                state.pan = Vec2::ZERO;
                            }
                        }
                    }
                    if stage_resp.double_clicked() {
                        if state.zoom > 1.05 {
                            state.zoom = 1.0;
                            state.pan = Vec2::ZERO;
                        } else {
                            state.zoom = 2.0;
                        }
                    }
                    if stage_resp.dragged() && state.zoom > 1.01 {
                        state.pan += stage_resp.drag_delta();
                    }
                    if let Some(ref p) = active_path {
                        stage_resp.context_menu(|ui| {
                            if ui.button("Copy Photo").clicked() {
                                let _ = crate::clipboard::copy_image_file_to_clipboard(ctx, p);
                                ui.close();
                            }
                            if ui.button("Save As...").clicked() {
                                save_copy_with_dialog(p, "profile_photo.jpg");
                                ui.close();
                            }
                        });
                    }

                    let base_size = if let Some(ref p) = active_path {
                        let _ = state.load_texture(ctx, p);
                        if let Some(tex) = state.textures.get(p) {
                            fit_image_size(tex.resolution_vec2(), avail)
                        } else {
                            Vec2::splat(avail.x.min(avail.y).min(480.0))
                        }
                    } else {
                        Vec2::new(360.0, 260.0)
                    };
                    let scaled_size = base_size * smooth_zoom;
                    let max_pan_x = ((scaled_size.x - stage_rect.width()) * 0.5 + 48.0).max(0.0);
                    let max_pan_y = ((scaled_size.y - stage_rect.height()) * 0.5 + 48.0).max(0.0);
                    state.pan.x = state.pan.x.clamp(-max_pan_x, max_pan_x);
                    state.pan.y = state.pan.y.clamp(-max_pan_y, max_pan_y);
                    let draw_rect =
                        Rect::from_center_size(stage_rect.center() + state.pan, scaled_size);

                    if let Some(ref p) = active_path
                        && let Some(tex) = state.textures.get(p)
                    {
                        let mut clipped_ui = ui.new_child(UiBuilder::new().max_rect(stage_rect));
                        clipped_ui.set_clip_rect(stage_rect);
                        egui::Image::new((tex.id(), draw_rect.size()))
                            .corner_radius(CornerRadius::same(12))
                            .paint_at(&clipped_ui, draw_rect);
                    } else {
                        ui.painter().rect_filled(
                            draw_rect,
                            CornerRadius::same(16),
                            Color32::from_rgb(0x1B, 0x1F, 0x28),
                        );
                        ui.painter().text(
                            draw_rect.center(),
                            egui::Align2::CENTER_CENTER,
                            if loading_full {
                                "Loading full profile photo..."
                            } else if active_path.as_ref().is_some_and(|p| state.failed.contains(p)) {
                                "Failed to load profile photo"
                            } else {
                                "No profile photo available"
                            },
                            FontId::proportional(13.5),
                            Color32::from_rgb(0xC8, 0xCD, 0xD8),
                        );
                    }

                    if loading_full && active_path.is_some() {
                        let badge_r = Rect::from_center_size(
                            pos2(stage_rect.center().x, stage_rect.top() + 20.0),
                            Vec2::new(150.0, 26.0),
                        );
                        ui.painter().rect_filled(
                            badge_r,
                            CornerRadius::same(12),
                            Color32::from_rgba_unmultiplied(15, 18, 25, 200),
                        );
                        ui.painter().text(
                            badge_r.center(),
                            egui::Align2::CENTER_CENTER,
                            "Loading HD photo...",
                            FontId::proportional(11.5),
                            Color32::WHITE,
                        );
                    }

                    if stage_resp.clicked()
                        && stage_resp
                            .interact_pointer_pos()
                            .is_some_and(|p| !draw_rect.contains(p))
                    {
                        should_close = true;
                    }
                }
                LightboxContent::ViewOnce {
                    title,
                    kind,
                    temp_path,
                    unlinked,
                    ..
                } => {
                    let top_bar_rect =
                        Rect::from_min_size(screen.min, Vec2::new(screen.width(), 56.0));
                    ui.painter().rect_filled(top_bar_rect, CornerRadius::ZERO, bar_col);
                    ui.painter().line_segment(
                        [
                            pos2(top_bar_rect.left(), top_bar_rect.bottom()),
                            pos2(top_bar_rect.right(), top_bar_rect.bottom()),
                        ],
                        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 26)),
                    );

                    let subtitle = match kind {
                        MediaKind::Image => "View Once Photo · Cannot be saved or reopened",
                        MediaKind::Video => "View Once Video · Cannot be saved or reopened",
                        MediaKind::Audio => "View Once Voice · Cannot be saved or reopened",
                        _ => "View Once Media · Cannot be saved or reopened",
                    };
                    let mut top_ui = ui.new_child(
                        UiBuilder::new().max_rect(top_bar_rect.shrink2(Vec2::new(12.0, 8.0))),
                    );
                    top_ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.set_max_width((top_bar_rect.width() - 120.0).max(80.0));
                            ui.spacing_mut().item_spacing.y = 1.0;
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&title)
                                        .strong()
                                        .size(13.5)
                                        .color(Color32::WHITE),
                                )
                                .truncate(),
                            );
                            ui.add(
                                egui::Label::new(
                                    RichText::new(subtitle)
                                        .size(11.5)
                                        .color(Color32::from_rgb(0xA6, 0xAC, 0xBA)),
                                )
                                .truncate(),
                            );
                        });

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let (cls_r, cls_resp) =
                                ui.allocate_exact_size(Vec2::splat(32.0), Sense::click());
                            let cls_resp = cls_resp
                                .on_hover_cursor(CursorIcon::PointingHand)
                                .on_hover_text("Close (Esc)");
                            ui.painter().circle_filled(
                                cls_r.center(),
                                16.0,
                                if cls_resp.hovered() {
                                    Color32::from_rgb(0x3B, 0x41, 0x50)
                                } else {
                                    pill_bg
                                },
                            );
                            paint_close_icon(ui.painter(), cls_r.center(), 13.0, Color32::WHITE);
                            if cls_resp.clicked() {
                                should_close = true;
                            }
                        });
                    });

                    let stage_rect = Rect::from_min_max(
                        pos2(screen.left() + 16.0, top_bar_rect.bottom() + 12.0),
                        pos2(screen.right() - 16.0, screen.bottom() - 16.0),
                    );
                    let stage_resp = ui.allocate_rect(stage_rect, Sense::click_and_drag());
                    let avail = stage_rect.size().max(Vec2::splat(64.0));

                    if kind == MediaKind::Image {
                        if !state.textures.contains_key(&temp_path) && !unlinked {
                            let _ = state.load_texture(ctx, &temp_path);
                        }
                        if plus_pressed {
                            state.zoom = clamp_zoom(state.zoom * 1.25);
                        }
                        if minus_pressed {
                            state.zoom = clamp_zoom(state.zoom / 1.25);
                        }
                        if zero_pressed {
                            state.zoom = 1.0;
                            state.pan = Vec2::ZERO;
                        }
                        let wheel_y = if stage_resp.hovered() {
                            ctx.input(|i| i.smooth_scroll_delta.y)
                        } else {
                            0.0
                        };
                        if wheel_y.abs() > 0.5 {
                            state.zoom = clamp_zoom(state.zoom * (1.0 + wheel_y * 0.0022));
                        }
                        if stage_resp.dragged() && state.zoom > 1.01 {
                            state.pan += stage_resp.drag_delta();
                        }
                        if let Some(tex) = state.textures.get(&temp_path) {
                            if !unlinked {
                                let _ = std::fs::remove_file(&temp_path);
                                if let Some(LightboxContent::ViewOnce { unlinked, .. }) =
                                    &mut state.content
                                {
                                    *unlinked = true;
                                }
                            }
                            let base_sz = fit_image_size(tex.resolution_vec2(), avail);
                            let scaled_sz = base_sz * smooth_zoom;
                            let draw_rect = Rect::from_center_size(
                                stage_rect.center() + state.pan,
                                scaled_sz,
                            );
                            let mut clipped_ui =
                                ui.new_child(UiBuilder::new().max_rect(stage_rect));
                            clipped_ui.set_clip_rect(stage_rect);
                            egui::Image::new((tex.id(), draw_rect.size()))
                                .corner_radius(CornerRadius::same(10))
                                .paint_at(&clipped_ui, draw_rect);
                            if stage_resp.clicked()
                                && stage_resp
                                    .interact_pointer_pos()
                                    .is_some_and(|p| !draw_rect.contains(p))
                            {
                                should_close = true;
                            }
                        } else if state.failed.contains(&temp_path) {
                            paint_ink_centered_text(
                                ui.painter(),
                                stage_rect.center(),
                                "Failed to load view-once image",
                                FontId::proportional(13.5),
                                Color32::from_rgb(0xF8, 0x71, 0x71),
                            );
                        } else {
                            let spin_r =
                                Rect::from_center_size(stage_rect.center(), Vec2::splat(30.0));
                            ui.scope_builder(UiBuilder::new().max_rect(spin_r), |ui| {
                                ui.spinner();
                            });
                        }
                    } else if kind == MediaKind::Audio {
                        state.ensure_view_once_audio(ctx, &temp_path);
                        if play_pressed
                            && let Some(ap) = state.view_once_audio.as_ref()
                        {
                            ap.toggle_play();
                        }
                        let snap = state
                            .view_once_audio
                            .as_ref()
                            .map(|ap| ap.snapshot())
                            .unwrap_or_default();
                        let supports_spd = state
                            .view_once_audio
                            .as_ref()
                            .is_some_and(|ap| ap.supports_speed());
                        if snap.is_playing {
                            ctx.request_repaint_after(std::time::Duration::from_millis(60));
                        }
                        let card_w = (stage_rect.width() - 32.0).clamp(240.0, 380.0);
                        let card_r =
                            Rect::from_center_size(stage_rect.center(), Vec2::new(card_w, 168.0));
                        ui.painter().rect_filled(
                            card_r,
                            CornerRadius::same(16),
                            Color32::from_rgb(0x1B, 0x1F, 0x28),
                        );
                        ui.painter().rect_stroke(
                            card_r,
                            CornerRadius::same(16),
                            pill_border,
                            egui::StrokeKind::Inside,
                        );
                        paint_volume_icon(
                            ui.painter(),
                            pos2(card_r.center().x, card_r.top() + 34.0),
                            28.0,
                            Color32::WHITE,
                            false,
                        );
                        paint_ink_centered_text(
                            ui.painter(),
                            pos2(card_r.center().x, card_r.top() + 64.0),
                            "View Once Voice Message",
                            FontId::proportional(13.5),
                            Color32::from_rgb(0xE8, 0xEC, 0xF4),
                        );

                        if let Some(err) = &snap.error {
                            paint_ink_centered_text(
                                ui.painter(),
                                pos2(card_r.center().x, card_r.bottom() - 34.0),
                                err,
                                FontId::proportional(11.5),
                                Color32::from_rgb(0xF8, 0x71, 0x71),
                            );
                        } else {
                            let row_r = Rect::from_min_max(
                                pos2(card_r.left() + 16.0, card_r.bottom() - 64.0),
                                pos2(card_r.right() - 16.0, card_r.bottom() - 18.0),
                            );
                            let mut row_ui = ui.new_child(UiBuilder::new().max_rect(row_r));
                            row_ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                let (pp_r, pp_resp) =
                                    ui.allocate_exact_size(Vec2::splat(34.0), Sense::click());
                                let pp_resp = pp_resp
                                    .on_hover_cursor(CursorIcon::PointingHand)
                                    .on_hover_text(if snap.is_playing {
                                        "Pause (Space)"
                                    } else {
                                        "Play (Space)"
                                    });
                                ui.painter().circle_filled(
                                    pp_r.center(),
                                    16.0,
                                    if pp_resp.hovered() {
                                        Color32::from_rgb(0x2F, 0x7A, 0xF5)
                                    } else {
                                        Color32::from_rgb(0x25, 0x63, 0xEB)
                                    },
                                );
                                if snap.is_playing {
                                    paint_pause_icon(ui.painter(), pp_r.center(), 14.0, Color32::WHITE);
                                } else {
                                    paint_play_icon(ui.painter(), pp_r.center(), 14.0, Color32::WHITE);
                                }
                                if pp_resp.clicked()
                                    && let Some(ap) = state.view_once_audio.as_ref()
                                {
                                    ap.toggle_play();
                                }

                                let pos_lbl =
                                    format_media_duration(snap.position_secs.max(0.0).floor() as u32);
                                let dur_lbl =
                                    format_media_duration(snap.duration_secs.max(0.0).round() as u32);
                                let right_pad = if supports_spd { 90.0 } else { 46.0 };
                                let track_w = (ui.available_width() - right_pad).max(60.0);
                                let (tr, tresp) = ui.allocate_exact_size(
                                    Vec2::new(track_w, 34.0),
                                    Sense::click_and_drag(),
                                );
                                let tresp = tresp.on_hover_cursor(CursorIcon::PointingHand);
                                let frac = if snap.duration_secs > 0.0 {
                                    (snap.position_secs / snap.duration_secs).clamp(0.0, 1.0) as f32
                                } else {
                                    0.0
                                };
                                let bar = Rect::from_center_size(tr.center(), Vec2::new(track_w, 4.0));
                                ui.painter().rect_filled(
                                    bar,
                                    CornerRadius::same(2),
                                    Color32::from_rgba_unmultiplied(255, 255, 255, 60),
                                );
                                let fw = bar.width() * frac;
                                if fw > 0.0 {
                                    ui.painter().rect_filled(
                                        Rect::from_min_size(bar.min, Vec2::new(fw, 4.0)),
                                        CornerRadius::same(2),
                                        Color32::from_rgb(0x3B, 0x82, 0xF6),
                                    );
                                }
                                if (tresp.clicked() || tresp.dragged())
                                    && snap.duration_secs > 0.0
                                    && let Some(ptr) = tresp.interact_pointer_pos()
                                    && let Some(ap) = state.view_once_audio.as_ref()
                                {
                                    let t = ((ptr.x - bar.left()) / bar.width().max(1.0))
                                        .clamp(0.0, 1.0) as f64;
                                    ap.seek(t * snap.duration_secs);
                                }

                                ui.label(
                                    RichText::new(format!("{pos_lbl}/{dur_lbl}"))
                                        .size(11.5)
                                        .color(Color32::from_rgb(0xC8, 0xCD, 0xD8)),
                                );
                                if supports_spd {
                                    let next_s = if (snap.speed - 1.0).abs() < 0.1 {
                                        1.5
                                    } else if (snap.speed - 1.5).abs() < 0.1 {
                                        2.0
                                    } else {
                                        1.0
                                    };
                                    let spd_txt = if (snap.speed - 1.5).abs() < 0.1 {
                                        "1.5x"
                                    } else if (snap.speed - 2.0).abs() < 0.1 {
                                        "2x"
                                    } else {
                                        "1x"
                                    };
                                    if pill_button(
                                        ui,
                                        spd_txt,
                                        pill_bg,
                                        Color32::WHITE,
                                        pill_border,
                                        8,
                                        Vec2::new(36.0, 24.0),
                                        true,
                                    )
                                    .on_hover_text("Playback speed")
                                    .clicked()
                                        && let Some(ap) = state.view_once_audio.as_ref()
                                    {
                                        ap.set_speed(next_s);
                                    }
                                }
                            });
                        }
                    } else {
                        state.ensure_video_player(ctx, &temp_path, true, false, false);
                        if play_pressed
                            && let Some(vp) = state.video_player.as_ref()
                        {
                            vp.toggle_play();
                        }
                        let mut vid_tex = None;
                        let mut vid_snap = None;
                        if let Some(vp) = state.video_player.as_mut() {
                            vid_tex = vp
                                .poll_texture(ctx)
                                .map(|t| (t.id(), t.resolution_vec2()));
                            let s = vp.snapshot();
                            if s.is_playing {
                                ctx.request_repaint_after(std::time::Duration::from_millis(50));
                            }
                            vid_snap = Some(s);
                        }
                        let snap = vid_snap.unwrap_or_default();
                        let video_stage = Rect::from_min_max(
                            stage_rect.min,
                            pos2(stage_rect.right(), (stage_rect.bottom() - 56.0).max(stage_rect.top() + 80.0)),
                        );
                        let v_avail = video_stage.size().max(Vec2::splat(64.0));
                        let draw_rect = if let Some((vw, vh)) = snap.video_size {
                            Rect::from_center_size(
                                video_stage.center(),
                                fit_image_size(Vec2::new(vw as f32, vh as f32), v_avail),
                            )
                        } else if let Some((_, tz)) = vid_tex {
                            Rect::from_center_size(video_stage.center(), fit_image_size(tz, v_avail))
                        } else {
                            Rect::from_center_size(
                                video_stage.center(),
                                Vec2::new(340.0, 180.0).min(v_avail),
                            )
                        };
                        if let Some((vtex_id, _)) = vid_tex {
                            let mut clipped_ui =
                                ui.new_child(UiBuilder::new().max_rect(video_stage));
                            clipped_ui.set_clip_rect(video_stage);
                            egui::Image::new((vtex_id, draw_rect.size()))
                                .corner_radius(CornerRadius::same(12))
                                .paint_at(&clipped_ui, draw_rect);
                        } else {
                            ui.painter().rect_filled(
                                draw_rect,
                                CornerRadius::same(16),
                                Color32::from_rgb(0x1B, 0x1F, 0x28),
                            );
                            paint_volume_icon(
                                ui.painter(),
                                pos2(draw_rect.center().x, draw_rect.center().y - 14.0),
                                34.0,
                                Color32::WHITE,
                                false,
                            );
                            ui.painter().text(
                                pos2(draw_rect.center().x, draw_rect.center().y + 24.0),
                                egui::Align2::CENTER_CENTER,
                                if kind == MediaKind::Audio {
                                    "View Once Voice Message"
                                } else {
                                    "Preparing view once media..."
                                },
                                FontId::proportional(13.0),
                                Color32::from_rgb(0xC8, 0xCD, 0xD8),
                            );
                        }
                        if let Some(err) = &snap.error {
                            ui.painter().text(
                                pos2(draw_rect.center().x, draw_rect.bottom() - 24.0),
                                egui::Align2::CENTER_CENTER,
                                err,
                                FontId::proportional(11.5),
                                Color32::from_rgb(0xF8, 0x71, 0x71),
                            );
                        } else if kind == MediaKind::Video
                            && ui
                                .interact(
                                    draw_rect,
                                    ui.scope_id().with("wa_vo_video_click"),
                                    Sense::click(),
                                )
                                .on_hover_cursor(CursorIcon::PointingHand)
                                .clicked()
                            && let Some(vp) = state.video_player.as_ref()
                        {
                            vp.toggle_play();
                        }
                        render_video_controls_bar(
                            ui,
                            &state.video_player,
                            &snap,
                            None,
                            stage_rect,
                            draw_rect,
                        );
                    }
                }
                LightboxContent::DocumentPreview { chat_jid, msg_id } => {
                    render_document_preview_lightbox(
                        ui,
                        ctx,
                        pal,
                        cache,
                        state,
                        cmd_tx,
                        screen,
                        smooth_zoom,
                        &chat_jid,
                        &msg_id,
                        &mut should_close,
                        &mut action,
                    );
                }
            }
        });

    if should_close {
        state.close();
    }
    action
}

#[allow(clippy::too_many_arguments)]
fn render_document_preview_lightbox(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    pal: &WaPalette,
    cache: &UiCache,
    state: &mut LightboxState,
    cmd_tx: &UnboundedSender<UiCommand>,
    screen: Rect,
    smooth_zoom: f32,
    chat_jid: &str,
    msg_id: &str,
    should_close: &mut bool,
    action: &mut Option<ChatAction>,
) {
    let msg_opt = cache
        .messages
        .get(chat_jid)
        .and_then(|list| list.iter().find(|m| m.id == msg_id))
        .cloned();
    let Some(msg) = msg_opt else {
        *should_close = true;
        return;
    };
    let Some(media) = msg.media.as_ref() else {
        *should_close = true;
        return;
    };

    let is_dark = pal.bg_surface.r() < 128;
    let hdr_bg = if is_dark {
        Color32::from_rgb(0x1F, 0x24, 0x2A)
    } else {
        Color32::WHITE
    };
    let canvas_bg = if is_dark {
        Color32::from_rgb(0x12, 0x15, 0x19)
    } else {
        Color32::from_rgb(0xEA, 0xEC, 0xEF)
    };
    let hdr_border = if is_dark {
        Color32::from_rgb(0x2E, 0x35, 0x3E)
    } else {
        Color32::from_rgb(0xDD, 0xE2, 0xE7)
    };
    let hdr_fg = if is_dark {
        Color32::from_rgb(0xF0, 0xF2, 0xF5)
    } else {
        Color32::from_rgb(0x11, 0x1B, 0x21)
    };
    let hdr_muted = if is_dark {
        Color32::from_rgb(0xA3, 0xB1, 0xBB)
    } else {
        Color32::from_rgb(0x54, 0x65, 0x6F)
    };
    let pill_surface = if is_dark {
        Color32::from_rgb(0x25, 0x2B, 0x33)
    } else {
        Color32::WHITE
    };
    let pill_stroke = if is_dark {
        Color32::from_rgb(0x3F, 0x48, 0x54)
    } else {
        Color32::from_rgb(0xD1, 0xD7, 0xDB)
    };
    let btn_hover = if is_dark {
        Color32::from_rgba_unmultiplied(255, 255, 255, 24)
    } else {
        Color32::from_rgba_unmultiplied(0, 0, 0, 14)
    };

    ui.painter().rect_filled(screen, CornerRadius::ZERO, canvas_bg);

    let wants_kbd = ctx.egui_wants_keyboard_input();
    let (
        ctrl_f,
        key_plus,
        key_minus,
        key_zero,
        key_prev_page,
        key_next_page,
        scroll_zoom_delta,
    ) = ctx.input(|i| {
        let cz = if i.modifiers.ctrl && i.smooth_scroll_delta.y.abs() > 0.5 {
            i.smooth_scroll_delta.y
        } else {
            0.0
        };
        (
            i.modifiers.ctrl && i.key_pressed(egui::Key::F),
            !wants_kbd && (i.key_pressed(egui::Key::Plus) || i.key_pressed(egui::Key::Equals)),
            !wants_kbd && i.key_pressed(egui::Key::Minus),
            !wants_kbd && i.key_pressed(egui::Key::Num0),
            !wants_kbd && (i.key_pressed(egui::Key::PageUp) || i.key_pressed(egui::Key::ArrowLeft)),
            !wants_kbd
                && (i.key_pressed(egui::Key::PageDown) || i.key_pressed(egui::Key::ArrowRight)),
            cz,
        )
    });

    if ctrl_f {
        state.doc_preview.search_open = !state.doc_preview.search_open;
        if state.doc_preview.search_open {
            state.doc_preview.search_focus_requested = true;
        } else {
            state.doc_preview.search_query.clear();
        }
    }
    if key_plus || scroll_zoom_delta > 0.0 {
        state.zoom = (state.zoom + 0.25).clamp(0.5, 3.0);
    } else if key_minus || scroll_zoom_delta < 0.0 {
        state.zoom = (state.zoom - 0.25).clamp(0.5, 3.0);
    } else if key_zero {
        state.zoom = 1.0;
    }

    // Header Bar (56px, matching WA Desktop document previewer)
    let hdr_h = 56.0;
    let hdr_rect = Rect::from_min_size(screen.min, Vec2::new(screen.width(), hdr_h));
    ui.painter().rect_filled(hdr_rect, CornerRadius::ZERO, hdr_bg);
    ui.painter().line_segment(
        [hdr_rect.left_bottom(), hdr_rect.right_bottom()],
        Stroke::new(1.0, hdr_border),
    );

    let sender_label = if msg.from_me {
        "You".to_string()
    } else {
        cache.resolve_sender_name(&msg.sender_jid, &msg.sender_name)
    };
    let doc_name = if media.filename.trim().is_empty() {
        "Document".to_string()
    } else {
        media.filename.clone()
    };
    let title_line = format!("{sender_label} · {doc_name}");
    let time_sub = format!(
        "{} at {}",
        format_date_separator(msg.timestamp),
        format_message_time(msg.timestamp)
    );
    let size_txt = format_file_size(media.file_length);
    let ext_badge = Path::new(&doc_name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.trim().to_ascii_uppercase())
        .filter(|s| !s.is_empty() && s.len() <= 5)
        .unwrap_or_else(|| "DOC".to_string());
    let fmt_badge = match state.doc_preview.parsed_doc.as_ref() {
        Some(ParsedDocument::Pages { format_label, .. })
        | Some(ParsedDocument::Spreadsheet { format_label, .. })
        | Some(ParsedDocument::Image { format_label, .. })
        | Some(ParsedDocument::ArchiveList { format_label, .. })
        | Some(ParsedDocument::Unsupported { format_label, .. }) => format_label.clone(),
        None if state.doc_preview.pdf_worker.is_some() => "PDF".to_string(),
        None => ext_badge,
    };
    let doc_meta = format_document_meta(media, &fmt_badge, &size_txt);
    let subtitle_line = format!("{time_sub} · {doc_meta}");

    let mut hdr_ui = ui.new_child(UiBuilder::new().max_rect(hdr_rect.shrink2(Vec2::new(14.0, 8.0))));
    let narrow = screen.width() < 640.0;
    let actions_w = if narrow { 220.0 } else { 310.0 };
    let left_max_w = (hdr_rect.width() - actions_w - 36.0).max(80.0);

    hdr_ui.horizontal_centered(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        let (av_rect, _) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::hover());
        let av_key = if msg.from_me {
            "me"
        } else if msg.sender_jid.is_empty() {
            &sender_label
        } else {
            &msg.sender_jid
        };
        ui.painter()
            .circle_filled(av_rect.center(), 17.0, avatar_color(av_key));
        paint_ink_centered_text(
            ui.painter(),
            av_rect.center(),
            &avatar_initials(&sender_label),
            FontId::proportional(13.0),
            Color32::WHITE,
        );

        ui.vertical(|ui| {
            ui.set_max_width(left_max_w);
            ui.spacing_mut().item_spacing.y = 1.0;
            let t_resp = ui.add(
                egui::Label::new(
                    RichText::new(&title_line)
                        .strong()
                        .size(13.5)
                        .color(hdr_fg),
                )
                .truncate(),
            );
            if title_line.len() > 42 {
                t_resp.on_hover_text(&title_line);
            }
            ui.add(
                egui::Label::new(
                    RichText::new(&subtitle_line)
                        .size(11.5)
                        .color(hdr_muted),
                )
                .truncate(),
            );
        });

        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = if narrow { 4.0 } else { 6.0 };

            if doc_hdr_icon_btn(ui, "Close (Esc)", btn_hover, |p, c| {
                paint_close_icon(p, c, 14.0, hdr_fg);
            })
            .clicked()
            {
                *should_close = true;
            }

            if doc_hdr_icon_btn(ui, "Open with external app", btn_hover, |p, c| {
                paint_external_open_icon(p, c, 15.0, hdr_fg);
            })
            .clicked()
            {
                *action = Some(ChatAction::OpenDocumentExternal {
                    chat_jid: chat_jid.to_string(),
                    msg_id: msg_id.to_string(),
                });
            }

            if doc_hdr_icon_btn(ui, "Save to Downloads folder", btn_hover, |p, c| {
                paint_download_icon(p, c, 16.0, hdr_fg);
            })
            .clicked()
            {
                *action = Some(ChatAction::SaveDocumentPreview {
                    chat_jid: chat_jid.to_string(),
                    msg_id: msg_id.to_string(),
                });
            }

            if doc_hdr_icon_btn(ui, "Forward document", btn_hover, |p, c| {
                paint_forward_icon(p, c, 16.0, hdr_fg, false);
            })
            .clicked()
            {
                *action = Some(ChatAction::OpenForwardModal(msg.clone()));
                *should_close = true;
            }

            let star_tip = if msg.starred {
                "Unstar message"
            } else {
                "Star message"
            };
            let star_col = if msg.starred {
                Color32::from_rgb(0xE8, 0xA8, 0x1A)
            } else {
                hdr_fg
            };
            if doc_hdr_icon_btn(ui, star_tip, btn_hover, |p, c| {
                paint_star_icon(p, c, 16.0, star_col, msg.starred);
            })
            .clicked()
            {
                *action = Some(ChatAction::ToggleStar {
                    chat_jid: msg.chat_jid.clone(),
                    msg_id: msg.id.clone(),
                    sender_jid: msg.sender_jid.clone(),
                    from_me: msg.from_me,
                });
            }

            if doc_hdr_icon_btn(ui, "Go to message in chat", btn_hover, |p, c| {
                paint_chat_bubble_icon(p, c, 16.0, hdr_fg, false);
            })
            .clicked()
            {
                *action = Some(ChatAction::JumpToMessage {
                    chat_jid: chat_jid.to_string(),
                    msg_id: msg_id.to_string(),
                });
                *should_close = true;
            }

            if state.doc_preview.parsed_doc.is_some()
                && doc_hdr_icon_btn(ui, "Find in document (Ctrl+F)", btn_hover, |p, c| {
                    paint_search_icon(p, c, 16.0, hdr_fg);
                })
                .clicked()
            {
                state.doc_preview.search_open = !state.doc_preview.search_open;
                if state.doc_preview.search_open {
                    state.doc_preview.search_focus_requested = true;
                } else {
                    state.doc_preview.search_query.clear();
                }
            }
        });
    });

    // Optional inline search bar under header
    let mut stage_top = hdr_rect.bottom();
    if state.doc_preview.search_open {
        let sbar_h = 40.0;
        let sbar_rect = Rect::from_min_size(
            pos2(screen.left(), stage_top),
            Vec2::new(screen.width(), sbar_h),
        );
        ui.painter().rect_filled(sbar_rect, CornerRadius::ZERO, hdr_bg);
        ui.painter().line_segment(
            [sbar_rect.left_bottom(), sbar_rect.right_bottom()],
            Stroke::new(1.0, hdr_border),
        );
        let mut s_ui = ui.new_child(UiBuilder::new().max_rect(sbar_rect.shrink2(Vec2::new(16.0, 6.0))));
        s_ui.horizontal_centered(|ui| {
            ui.label(RichText::new("Find:").size(12.5).color(hdr_muted));
            let edit = ui.add(
                egui::TextEdit::singleline(&mut state.doc_preview.search_query)
                    .hint_text("Search text in document...")
                    .desired_width((sbar_rect.width() - 160.0).clamp(140.0, 320.0)),
            );
            if state.doc_preview.search_focus_requested {
                edit.request_focus();
                state.doc_preview.search_focus_requested = false;
            }
            if !state.doc_preview.search_query.is_empty()
                && ui.button("Clear").clicked()
            {
                state.doc_preview.search_query.clear();
            }
            if ui.button("Done").clicked() {
                state.doc_preview.search_open = false;
                state.doc_preview.search_query.clear();
            }
        });
        stage_top += sbar_h;
    }

    let stage_rect = Rect::from_min_max(pos2(screen.left(), stage_top), screen.max);
    let mut total_pages: usize = 0;

    if let Some(err) = state.doc_preview.error.clone() {
        render_doc_status_card(
            ui,
            stage_rect,
            media,
            &err,
            true,
            chat_jid,
            msg_id,
            &msg,
            cmd_tx,
            action,
            false,
        );
        return;
    }

    if state.doc_preview.loading {
        render_doc_loading_card(ui, ctx, stage_rect, state, media, &size_txt);
        return;
    }

    if state.doc_preview.pdf_worker.is_some() && state.doc_preview.pdf_page_count > 0 {
        total_pages = state.doc_preview.pdf_page_count as usize;
        handle_doc_page_shortcuts(state, total_pages, key_prev_page, key_next_page);
        render_pdf_pages_canvas(ui, ctx, stage_rect, state, smooth_zoom);
    } else if let Some(parsed) = state.doc_preview.parsed_doc.clone() {
        match parsed {
            ParsedDocument::Pages {
                format_label: _,
                pages,
                embedded_images: _,
                notice,
            } => {
                total_pages = pages.len().max(1);
                handle_doc_page_shortcuts(state, total_pages, key_prev_page, key_next_page);
                render_parsed_pages_canvas(
                    ui,
                    stage_rect,
                    state,
                    &pages,
                    notice.as_deref(),
                    smooth_zoom,
                );
            }
            ParsedDocument::Spreadsheet {
                format_label: _,
                sheets,
            } => {
                render_parsed_spreadsheet_canvas(ui, stage_rect, state, &sheets, smooth_zoom);
            }
            ParsedDocument::Image {
                format_label: _,
                image,
            } => {
                let tex = state
                    .doc_preview
                    .embedded_textures
                    .entry("__doc_single_img__".to_string())
                    .or_insert_with(|| {
                        ctx.load_texture("cinder_doc_img_single", image, TextureOptions::LINEAR)
                    })
                    .clone();
                let mut child = ui.new_child(UiBuilder::new().max_rect(stage_rect));
                child.set_clip_rect(stage_rect);
                egui::ScrollArea::both()
                    .id_salt(("doc_img_scroll", msg_id))
                    .show(&mut child, |ui| {
                        let base = fit_image_size(
                            tex.resolution_vec2(),
                            (stage_rect.size() - Vec2::splat(48.0)).max(Vec2::splat(160.0)),
                        );
                        let sz = base * smooth_zoom;
                        ui.vertical_centered(|ui| {
                            ui.add_space(18.0);
                            ui.image((tex.id(), sz));
                            ui.add_space(18.0);
                        });
                    });
            }
            ParsedDocument::ArchiveList {
                format_label,
                entries,
            } => {
                render_archive_list_canvas(ui, stage_rect, &format_label, &entries, smooth_zoom);
            }
            ParsedDocument::Unsupported {
                format_label: _,
                reason,
            } => {
                render_doc_status_card(
                    ui,
                    stage_rect,
                    media,
                    &reason,
                    false,
                    chat_jid,
                    msg_id,
                    &msg,
                    cmd_tx,
                    action,
                    true,
                );
                return;
            }
        }
    }

    // Bottom-right floating vertical page/zoom pill (matching WA Desktop screenshot)
    render_doc_floating_pill(
        ui,
        stage_rect,
        state,
        total_pages,
        pill_surface,
        pill_stroke,
        hdr_fg,
        hdr_muted,
        btn_hover,
    );
}

fn handle_doc_page_shortcuts(
    state: &mut LightboxState,
    total_pages: usize,
    prev_page: bool,
    next_page: bool,
) {
    if total_pages <= 1 {
        return;
    }
    if prev_page && state.doc_preview.current_page > 1 {
        let target = state.doc_preview.current_page - 1;
        state.doc_preview.current_page = target;
        state.doc_preview.page_input = target.to_string();
        state.doc_preview.pending_scroll_to_page = Some(target);
    } else if next_page && state.doc_preview.current_page < total_pages {
        let target = state.doc_preview.current_page + 1;
        state.doc_preview.current_page = target;
        state.doc_preview.page_input = target.to_string();
        state.doc_preview.pending_scroll_to_page = Some(target);
    }
}

fn doc_hdr_icon_btn(
    ui: &mut egui::Ui,
    tooltip: &str,
    hover_bg: Color32,
    paint_icon: impl FnOnce(&egui::Painter, egui::Pos2),
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::click());
    let resp = resp
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(tooltip);
    if resp.hovered() {
        ui.painter().circle_filled(rect.center(), 16.0, hover_bg);
    }
    paint_icon(ui.painter(), rect.center());
    resp
}

fn render_doc_loading_card(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    stage_rect: Rect,
    state: &mut LightboxState,
    media: &crate::model::MediaAttachment,
    size_txt: &str,
) {
    let card_sz = Vec2::new(
        (stage_rect.width() - 64.0).clamp(260.0, 380.0),
        if media.thumbnail_path.is_some() { 320.0 } else { 200.0 },
    );
    let card_rect = Rect::from_center_size(stage_rect.center(), card_sz);
    ui.painter()
        .rect_filled(card_rect, CornerRadius::same(10), Color32::WHITE);
    ui.painter().rect_stroke(
        card_rect,
        CornerRadius::same(10),
        Stroke::new(1.0, Color32::from_rgb(0xD5, 0xDA, 0xE0)),
        egui::StrokeKind::Inside,
    );
    let mut c_ui = ui.new_child(UiBuilder::new().max_rect(card_rect.shrink(18.0)));
    c_ui.vertical_centered(|ui| {
        ui.add_space(6.0);
        if let Some(thumb) = &media.thumbnail_path {
            state.load_thumb_texture(ctx, thumb);
        }
        if let Some(thumb) = &media.thumbnail_path
            && let Some(tex) = state.thumb_textures.get(thumb).cloned()
        {
            let max_t = Vec2::new(card_sz.x - 48.0, 148.0);
            let t_sz = fit_image_size(tex.resolution_vec2(), max_t);
            ui.image((tex.id(), t_sz));
            ui.add_space(10.0);
        } else {
            let (icon_r, _) = ui.allocate_exact_size(Vec2::new(40.0, 48.0), Sense::hover());
            let ext = Path::new(&media.filename)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("DOC");
            paint_doc_file_icon(ui.painter(), icon_r, ext);
            ui.add_space(10.0);
        }
        ui.spinner();
        ui.add_space(6.0);
        ui.label(
            RichText::new("Loading document preview...")
                .strong()
                .size(13.0)
                .color(Color32::from_rgb(0x11, 0x1B, 0x21)),
        );
        if !size_txt.is_empty() {
            ui.label(
                RichText::new(size_txt)
                    .size(11.5)
                    .color(Color32::from_rgb(0x54, 0x65, 0x6F)),
            );
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn render_doc_status_card(
    ui: &mut egui::Ui,
    stage_rect: Rect,
    media: &crate::model::MediaAttachment,
    message: &str,
    can_retry: bool,
    chat_jid: &str,
    msg_id: &str,
    msg: &ChatMessage,
    cmd_tx: &UnboundedSender<UiCommand>,
    action: &mut Option<ChatAction>,
    is_info_notice: bool,
) {
    let card_w = (stage_rect.width() - 64.0).clamp(280.0, 420.0);
    let card_rect = Rect::from_center_size(stage_rect.center(), Vec2::new(card_w, 220.0));
    ui.painter()
        .rect_filled(card_rect, CornerRadius::same(10), Color32::WHITE);
    ui.painter().rect_stroke(
        card_rect,
        CornerRadius::same(10),
        Stroke::new(1.0, Color32::from_rgb(0xD5, 0xDA, 0xE0)),
        egui::StrokeKind::Inside,
    );
    let mut c_ui = ui.new_child(UiBuilder::new().max_rect(card_rect.shrink(20.0)));
    c_ui.vertical_centered(|ui| {
        ui.add_space(6.0);
        let (icon_r, _) = ui.allocate_exact_size(Vec2::new(40.0, 48.0), Sense::hover());
        let ext = Path::new(&media.filename)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("DOC");
        paint_doc_file_icon(ui.painter(), icon_r, ext);
        ui.add_space(10.0);
        ui.label(
            RichText::new(&media.filename)
                .strong()
                .size(13.5)
                .color(Color32::from_rgb(0x11, 0x1B, 0x21)),
        );
        ui.add_space(4.0);
        ui.label(
            RichText::new(message)
                .size(12.0)
                .color(if is_info_notice {
                    Color32::from_rgb(0x54, 0x65, 0x6F)
                } else {
                    Color32::from_rgb(0xB4, 0x23, 0x18)
                }),
        );
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            let btn_bg = Color32::from_rgb(0xF3, 0xF5, 0xF7);
            let btn_fg = Color32::from_rgb(0x11, 0x1B, 0x21);
            let btn_stroke = Stroke::new(1.0, Color32::from_rgb(0xC5, 0xCC, 0xD3));
            if can_retry
                && media.can_download()
                && pill_button(
                    ui,
                    "Retry",
                    Color32::from_rgb(0x00, 0x66, 0xD6),
                    Color32::WHITE,
                    Stroke::NONE,
                    8,
                    Vec2::new(72.0, 28.0),
                    true,
                )
                .clicked()
            {
                let _ = cmd_tx.send(UiCommand::FetchDocumentPreview {
                    chat_jid: chat_jid.to_string(),
                    msg_id: msg_id.to_string(),
                    sender_jid: msg.sender_jid.clone(),
                    from_me: msg.from_me,
                    media: media.clone(),
                });
            }
            if pill_button(
                ui,
                "Save File",
                btn_bg,
                btn_fg,
                btn_stroke,
                8,
                Vec2::new(84.0, 28.0),
                true,
            )
            .clicked()
            {
                *action = Some(ChatAction::SaveDocumentPreview {
                    chat_jid: chat_jid.to_string(),
                    msg_id: msg_id.to_string(),
                });
            }
            if pill_button(
                ui,
                "Open External",
                btn_bg,
                btn_fg,
                btn_stroke,
                8,
                Vec2::new(106.0, 28.0),
                true,
            )
            .clicked()
            {
                *action = Some(ChatAction::OpenDocumentExternal {
                    chat_jid: chat_jid.to_string(),
                    msg_id: msg_id.to_string(),
                });
            }
        });
    });
}

fn render_pdf_pages_canvas(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    stage_rect: Rect,
    state: &mut LightboxState,
    smooth_zoom: f32,
) {
    let ppp = ctx.pixels_per_point();
    let base_w = (stage_rect.width() - 96.0).clamp(320.0, 820.0);
    let page_w = (base_w * smooth_zoom).round();
    let target_px = (((page_w * ppp) / 160.0).ceil() as u32 * 160).clamp(480, 2560);
    let page_count = state.doc_preview.pdf_page_count as usize;
    let aspects = state.doc_preview.pdf_page_aspects.clone();
    let scroll_target = state.doc_preview.pending_scroll_to_page.take();

    let mut child = ui.new_child(UiBuilder::new().max_rect(stage_rect));
    child.set_clip_rect(stage_rect);
    let viewport_mid_y = stage_rect.center().y;
    let mut closest_page = state.doc_preview.current_page;
    let mut best_dist = f32::MAX;
    let mut visible_pages = Vec::new();

    egui::ScrollArea::both()
        .id_salt("doc_pdf_scroll")
        .auto_shrink([false, false])
        .show(&mut child, |ui| {
            let content_w = (page_w + 64.0).max(stage_rect.width());
            ui.set_min_width(content_w);
            ui.vertical_centered(|ui| {
                ui.spacing_mut().item_spacing.y = 18.0;
                ui.add_space(18.0);
                for idx in 0..page_count {
                    let page_num = idx + 1;
                    let aspect = aspects.get(idx).copied().unwrap_or(1.4142);
                    let page_h = (page_w * aspect).round();
                    let (page_rect, _) =
                        ui.allocate_exact_size(Vec2::new(page_w, page_h), Sense::hover());

                    if scroll_target == Some(page_num) {
                        ui.scroll_to_rect(page_rect.expand(12.0), Some(Align::TOP));
                    }

                    let dist = (page_rect.center().y - viewport_mid_y).abs();
                    if dist < best_dist {
                        best_dist = dist;
                        closest_page = page_num;
                    }

                    if stage_rect.intersects(page_rect.expand(page_h * 0.6)) {
                        visible_pages.push(idx as u32);
                    }

                    let shadow_r = page_rect.translate(Vec2::new(0.0, 2.0));
                    ui.painter().rect_filled(
                        shadow_r,
                        CornerRadius::same(2),
                        Color32::from_rgba_unmultiplied(0, 0, 0, 22),
                    );
                    ui.painter()
                        .rect_filled(page_rect, CornerRadius::ZERO, Color32::WHITE);

                    if let Some((_, tex)) = state.doc_preview.pdf_textures.get(&(idx as u32)) {
                        egui::Image::new((tex.id(), page_rect.size())).paint_at(ui, page_rect);
                    } else if stage_rect.intersects(page_rect) {
                        ui.painter().text(
                            page_rect.center(),
                            egui::Align2::CENTER_CENTER,
                            format!("Rendering page {page_num}..."),
                            FontId::proportional(13.0),
                            Color32::from_rgb(0x66, 0x77, 0x81),
                        );
                    }

                    ui.painter().rect_stroke(
                        page_rect,
                        CornerRadius::ZERO,
                        Stroke::new(1.0, Color32::from_rgb(0xD0, 0xD6, 0xDC)),
                        egui::StrokeKind::Inside,
                    );
                }
                ui.add_space(24.0);
            });
        });

    if scroll_target.is_none() && !visible_pages.is_empty() && closest_page != state.doc_preview.current_page {
        state.doc_preview.current_page = closest_page;
        state.doc_preview.page_input = closest_page.to_string();
    }

    if let Some(worker) = state.doc_preview.pdf_worker.as_ref() {
        let mut to_req = Vec::new();
        for p in visible_pages {
            if p > 0 {
                to_req.push(p - 1);
            }
            to_req.push(p);
            if ((p + 1) as usize) < page_count {
                to_req.push(p + 1);
            }
        }
        to_req.sort_unstable();
        to_req.dedup();
        for p in to_req {
            let needs_render = match state.doc_preview.pdf_textures.get(&p) {
                Some((cached_w, _)) => *cached_w != target_px,
                None => true,
            };
            if needs_render && state.doc_preview.pdf_in_flight.insert((p, target_px)) {
                worker.request_page(p, target_px);
            }
        }
    }
}

fn render_parsed_pages_canvas(
    ui: &mut egui::Ui,
    stage_rect: Rect,
    state: &mut LightboxState,
    pages: &[DocSheetPage],
    notice: Option<&str>,
    smooth_zoom: f32,
) {
    let base_w = (stage_rect.width() - 96.0).clamp(320.0, 820.0);
    let page_w = (base_w * smooth_zoom).round();
    let scroll_target = state.doc_preview.pending_scroll_to_page.take();
    let query = state.doc_preview.search_query.trim().to_string();
    let embedded = state.doc_preview.embedded_textures.clone();

    let mut child = ui.new_child(UiBuilder::new().max_rect(stage_rect));
    child.set_clip_rect(stage_rect);
    let viewport_mid_y = stage_rect.center().y;
    let mut closest_page = state.doc_preview.current_page;
    let mut best_dist = f32::MAX;

    egui::ScrollArea::both()
        .id_salt("doc_parsed_pages_scroll")
        .auto_shrink([false, false])
        .show(&mut child, |ui| {
            let content_w = (page_w + 64.0).max(stage_rect.width());
            ui.set_min_width(content_w);
            ui.vertical_centered(|ui| {
                ui.add_space(16.0);
                if let Some(msg) = notice {
                    egui::Frame::new()
                        .fill(Color32::from_rgb(0xFF, 0xF8, 0xDC))
                        .stroke(Stroke::new(1.0, Color32::from_rgb(0xE6, 0xCF, 0x8B)))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(egui::Margin::symmetric(12, 7))
                        .show(ui, |ui| {
                            ui.set_max_width(page_w);
                            ui.label(
                                RichText::new(msg)
                                    .size(11.5)
                                    .color(Color32::from_rgb(0x5C, 0x44, 0x00)),
                            );
                        });
                    ui.add_space(10.0);
                }

                for (idx, sheet) in pages.iter().enumerate() {
                    let page_num = idx + 1;
                    let min_h = (page_w * sheet.aspect_ratio).round();
                    let pad = (42.0 * smooth_zoom).clamp(18.0, 64.0);
                    let inner_w = (page_w - pad * 2.0).max(160.0);

                    let sheet_resp = egui::Frame::new()
                        .fill(Color32::WHITE)
                        .stroke(Stroke::new(1.0, Color32::from_rgb(0xD0, 0xD6, 0xDC)))
                        .corner_radius(CornerRadius::same(2))
                        .inner_margin(egui::Margin::same(pad.round() as i8))
                        .show(ui, |ui| {
                            ui.set_min_width(inner_w);
                            ui.set_max_width(inner_w);
                            ui.set_min_height((min_h - pad * 2.0).max(120.0));
                            for block in &sheet.blocks {
                                render_doc_block(
                                    ui,
                                    block,
                                    inner_w,
                                    smooth_zoom,
                                    &embedded,
                                    &query,
                                );
                            }
                        });

                    if scroll_target == Some(page_num) {
                        ui.scroll_to_rect(sheet_resp.response.rect.expand(12.0), Some(Align::TOP));
                    }
                    let dist = (sheet_resp.response.rect.center().y - viewport_mid_y).abs();
                    if dist < best_dist {
                        best_dist = dist;
                        closest_page = page_num;
                    }
                    ui.add_space(18.0);
                }
                ui.add_space(16.0);
            });
        });

    if scroll_target.is_none() && closest_page != state.doc_preview.current_page {
        state.doc_preview.current_page = closest_page;
        state.doc_preview.page_input = closest_page.to_string();
    }
}

fn render_doc_block(
    ui: &mut egui::Ui,
    block: &DocBlock,
    inner_w: f32,
    zoom: f32,
    embedded: &HashMap<String, TextureHandle>,
    query: &str,
) {
    let ink = Color32::from_rgb(0x11, 0x1B, 0x21);
    let q_lower = query.to_ascii_lowercase();

    match block {
        DocBlock::Paragraph {
            align,
            heading,
            list_prefix,
            runs,
            space_before,
            space_after,
        } => {
            if *space_before > 0.0 {
                ui.add_space(space_before * zoom);
            }
            let base_pt = match heading {
                Some(1) => 20.0,
                Some(2) => 16.0,
                Some(3) => 14.0,
                Some(_) => 13.0,
                None => 12.0,
            };
            let mut job = egui::text::LayoutJob::default();
            job.wrap.max_width = inner_w;
            job.halign = match align {
                DocAlign::Center => Align::Center,
                DocAlign::Right => Align::Max,
                DocAlign::Left | DocAlign::Justify => Align::LEFT,
            };

            if let Some(prefix) = list_prefix {
                job.append(
                    &format!("{prefix}  "),
                    0.0,
                    egui::TextFormat {
                        font_id: FontId::proportional((base_pt * zoom).clamp(9.0, 32.0)),
                        color: ink,
                        ..Default::default()
                    },
                );
            }

            for run in runs {
                let pt = run
                    .size_pt
                    .map(|p| p as f32)
                    .unwrap_or(base_pt);
                let sz = (pt * zoom).clamp(8.5, 44.0);
                let font_id = if run.code {
                    FontId::monospace(sz)
                } else {
                    crate::ui::theme::wa_font_id(
                        ui.ctx(),
                        sz,
                        run.bold || heading.is_some(),
                        run.italic,
                        false,
                    )
                };
                let col = run
                    .color
                    .map(|[r, g, b]| Color32::from_rgb(r, g, b))
                    .unwrap_or(ink);
                let underline = if run.underline {
                    Stroke::new(1.0, col)
                } else {
                    Stroke::NONE
                };
                let strikethrough = if run.strike {
                    Stroke::new(1.0, col)
                } else {
                    Stroke::NONE
                };
                let base_bg = if run.code {
                    Color32::from_rgb(0xF1, 0xF3, 0xF5)
                } else {
                    Color32::TRANSPARENT
                };

                append_highlighted_doc_run(
                    &mut job,
                    &run.text,
                    &q_lower,
                    egui::TextFormat {
                        font_id,
                        color: col,
                        background: base_bg,
                        underline,
                        strikethrough,
                        ..Default::default()
                    },
                );
            }
            ui.label(job);
            if *space_after > 0.0 {
                ui.add_space(space_after * zoom);
            }
        }
        DocBlock::Table { rows, has_header } => {
            let cols = rows.iter().map(Vec::len).max().unwrap_or(1).max(1);
            let col_w = (inner_w / cols as f32).max(40.0);
            egui::Frame::new()
                .stroke(Stroke::new(1.0, Color32::from_rgb(0xB8, 0xC0, 0xC8)))
                .show(ui, |ui| {
                    ui.set_max_width(inner_w);
                    for (r_idx, row) in rows.iter().enumerate() {
                        let is_hdr = *has_header && r_idx == 0;
                        let bg = if is_hdr {
                            Color32::from_rgb(0xF0, 0xF3, 0xF6)
                        } else if r_idx % 2 == 1 {
                            Color32::from_rgb(0xFA, 0xFB, 0xFC)
                        } else {
                            Color32::WHITE
                        };
                        let row_resp = egui::Frame::new().fill(bg).show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 0.0;
                                for c_idx in 0..cols {
                                    let cell_txt = row.get(c_idx).map(String::as_str).unwrap_or("");
                                    let cell_w = (col_w - 1.0).max(32.0);
                                    ui.allocate_ui_with_layout(
                                        Vec2::new(cell_w, 0.0),
                                        Layout::top_down(Align::LEFT),
                                        |ui| {
                                            ui.set_min_width(cell_w);
                                            egui::Frame::new()
                                                .inner_margin(egui::Margin::symmetric(6, 4))
                                                .show(ui, |ui| {
                                                    let mut rt = RichText::new(cell_txt)
                                                        .size((11.0 * zoom).clamp(8.5, 22.0))
                                                        .color(ink);
                                                    if is_hdr {
                                                        rt = rt.strong();
                                                    }
                                                    ui.add(egui::Label::new(rt).wrap());
                                                });
                                        },
                                    );
                                }
                            });
                        });
                        if r_idx + 1 < rows.len() {
                            let r = row_resp.response.rect;
                            ui.painter().line_segment(
                                [r.left_bottom(), r.right_bottom()],
                                Stroke::new(1.0, Color32::from_rgb(0xD0, 0xD6, 0xDC)),
                            );
                        }
                    }
                });
            ui.add_space(6.0 * zoom);
        }
        DocBlock::Image { key } => {
            if let Some(tex) = embedded.get(key) {
                let sz = fit_image_size(tex.resolution_vec2(), Vec2::new(inner_w, 420.0 * zoom));
                ui.add_space(4.0 * zoom);
                ui.vertical_centered(|ui| {
                    ui.image((tex.id(), sz));
                });
                ui.add_space(6.0 * zoom);
            }
        }
        DocBlock::CodeBlock { text } => {
            egui::Frame::new()
                .fill(Color32::from_rgb(0xF6, 0xF8, 0xFA))
                .stroke(Stroke::new(1.0, Color32::from_rgb(0xDC, 0xE1, 0xE6)))
                .corner_radius(CornerRadius::same(4))
                .inner_margin(egui::Margin::same(10))
                .show(ui, |ui| {
                    ui.set_min_width((inner_w - 22.0).max(120.0));
                    let mut job = egui::text::LayoutJob::default();
                    job.wrap.max_width = (inner_w - 22.0).max(120.0);
                    append_highlighted_doc_run(
                        &mut job,
                        text,
                        &q_lower,
                        egui::TextFormat {
                            font_id: FontId::monospace((11.0 * zoom).clamp(8.5, 22.0)),
                            color: ink,
                            ..Default::default()
                        },
                    );
                    ui.label(job);
                });
            ui.add_space(6.0 * zoom);
        }
        DocBlock::HorizontalRule => {
            ui.add_space(4.0 * zoom);
            let (r, _) = ui.allocate_exact_size(Vec2::new(inner_w, 2.0), Sense::hover());
            ui.painter().line_segment(
                [r.left_center(), r.right_center()],
                Stroke::new(1.0, Color32::from_rgb(0xD0, 0xD6, 0xDC)),
            );
            ui.add_space(4.0 * zoom);
        }
    }
}

fn append_highlighted_doc_run(
    job: &mut egui::text::LayoutJob,
    text: &str,
    q_lower: &str,
    base_fmt: egui::TextFormat,
) {
    if q_lower.is_empty() {
        job.append(text, 0.0, base_fmt);
        return;
    }
    let hay_lower = text.to_ascii_lowercase();
    if hay_lower.len() != text.len() {
        if hay_lower.contains(q_lower) {
            let mut fmt = base_fmt;
            fmt.background = Color32::from_rgb(0xFF, 0xEB, 0x3B);
            job.append(text, 0.0, fmt);
        } else {
            job.append(text, 0.0, base_fmt);
        }
        return;
    }
    let mut start = 0usize;
    while let Some(rel) = hay_lower[start..].find(q_lower) {
        let hit = start + rel;
        if hit > start {
            job.append(&text[start..hit], 0.0, base_fmt.clone());
        }
        let end = hit + q_lower.len();
        let mut hl_fmt = base_fmt.clone();
        hl_fmt.background = Color32::from_rgb(0xFF, 0xEB, 0x3B);
        job.append(&text[hit..end], 0.0, hl_fmt);
        start = end;
    }
    if start < text.len() {
        job.append(&text[start..], 0.0, base_fmt);
    }
}

fn render_parsed_spreadsheet_canvas(
    ui: &mut egui::Ui,
    stage_rect: Rect,
    state: &mut LightboxState,
    sheets: &[SpreadsheetSheet],
    smooth_zoom: f32,
) {
    if sheets.is_empty() {
        return;
    }
    let active_idx = state.doc_preview.active_sheet.min(sheets.len() - 1);
    let mut content_top = stage_rect.top();

    if sheets.len() > 1 {
        let tab_h = 34.0;
        let tab_rect = Rect::from_min_size(
            pos2(stage_rect.left(), content_top),
            Vec2::new(stage_rect.width(), tab_h),
        );
        ui.painter()
            .rect_filled(tab_rect, CornerRadius::ZERO, Color32::from_rgb(0xF1, 0xF3, 0xF5));
        ui.painter().line_segment(
            [tab_rect.left_bottom(), tab_rect.right_bottom()],
            Stroke::new(1.0, Color32::from_rgb(0xD0, 0xD6, 0xDC)),
        );
        let mut t_ui = ui.new_child(UiBuilder::new().max_rect(tab_rect.shrink2(Vec2::new(12.0, 4.0))));
        t_ui.horizontal(|ui| {
            for (idx, sh) in sheets.iter().enumerate() {
                let selected = idx == active_idx;
                let bg = if selected {
                    Color32::WHITE
                } else {
                    Color32::from_rgb(0xE4, 0xE7, 0xEB)
                };
                if pill_button(
                    ui,
                    &sh.name,
                    bg,
                    Color32::from_rgb(0x11, 0x1B, 0x21),
                    Stroke::new(1.0, Color32::from_rgb(0xC5, 0xCC, 0xD3)),
                    6,
                    Vec2::new(64.0, 24.0),
                    true,
                )
                .clicked()
                {
                    state.doc_preview.active_sheet = idx;
                }
            }
        });
        content_top += tab_h;
    }

    let sheet = &sheets[active_idx];
    let body_rect = Rect::from_min_max(pos2(stage_rect.left(), content_top), stage_rect.max);
    let mut child = ui.new_child(UiBuilder::new().max_rect(body_rect));
    child.set_clip_rect(body_rect);
    let q_lower = state.doc_preview.search_query.trim().to_ascii_lowercase();
    let ink = Color32::from_rgb(0x11, 0x1B, 0x21);
    let hdr_ink = Color32::from_rgb(0x47, 0x55, 0x69);
    let col_w = (128.0 * smooth_zoom).clamp(72.0, 260.0);
    let row_num_w = (44.0 * smooth_zoom).clamp(32.0, 72.0);
    let row_h = (26.0 * smooth_zoom).clamp(18.0, 44.0);
    let font_sz = (11.5 * smooth_zoom).clamp(8.5, 22.0);

    egui::ScrollArea::both()
        .id_salt(("doc_sheet_scroll", active_idx))
        .auto_shrink([false, false])
        .show(&mut child, |ui| {
            ui.add_space(14.0);
            if let Some(note) = &sheet.truncated_note {
                ui.horizontal(|ui| {
                    ui.add_space(16.0);
                    ui.label(
                        RichText::new(note)
                            .size(11.5)
                            .color(Color32::from_rgb(0x66, 0x4D, 0x03)),
                    );
                });
                ui.add_space(6.0);
            }
            ui.horizontal(|ui| {
                ui.add_space(16.0);
                egui::Frame::new()
                    .fill(Color32::WHITE)
                    .stroke(Stroke::new(1.0, Color32::from_rgb(0xC5, 0xCC, 0xD3)))
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing = Vec2::ZERO;
                        // Column letter header
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            let (corner, _) =
                                ui.allocate_exact_size(Vec2::new(row_num_w, row_h), Sense::hover());
                            ui.painter().rect_filled(
                                corner,
                                CornerRadius::ZERO,
                                Color32::from_rgb(0xEA, 0xEE, 0xF2),
                            );
                            for c in 0..sheet.col_count {
                                let (cr, _) =
                                    ui.allocate_exact_size(Vec2::new(col_w, row_h), Sense::hover());
                                ui.painter().rect_filled(
                                    cr,
                                    CornerRadius::ZERO,
                                    Color32::from_rgb(0xEA, 0xEE, 0xF2),
                                );
                                ui.painter().rect_stroke(
                                    cr,
                                    CornerRadius::ZERO,
                                    Stroke::new(0.8, Color32::from_rgb(0xD0, 0xD6, 0xDC)),
                                    egui::StrokeKind::Inside,
                                );
                                paint_ink_centered_text(
                                    ui.painter(),
                                    cr.center(),
                                    &excel_col_name(c),
                                    FontId::proportional(font_sz),
                                    hdr_ink,
                                );
                            }
                        });

                        for (r_idx, row) in sheet.rows.iter().enumerate() {
                            let row_bg = if r_idx == 0 {
                                Color32::from_rgb(0xF6, 0xF8, 0xFA)
                            } else if r_idx % 2 == 1 {
                                Color32::WHITE
                            } else {
                                Color32::from_rgb(0xFB, 0xFC, 0xFD)
                            };
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 0.0;
                                let (nr, _) = ui.allocate_exact_size(
                                    Vec2::new(row_num_w, row_h),
                                    Sense::hover(),
                                );
                                ui.painter().rect_filled(
                                    nr,
                                    CornerRadius::ZERO,
                                    Color32::from_rgb(0xF3, 0xF5, 0xF7),
                                );
                                ui.painter().rect_stroke(
                                    nr,
                                    CornerRadius::ZERO,
                                    Stroke::new(0.8, Color32::from_rgb(0xD0, 0xD6, 0xDC)),
                                    egui::StrokeKind::Inside,
                                );
                                paint_ink_centered_text(
                                    ui.painter(),
                                    nr.center(),
                                    &(r_idx + 1).to_string(),
                                    FontId::proportional(font_sz * 0.9),
                                    hdr_ink,
                                );

                                for c_idx in 0..sheet.col_count {
                                    let val = row.get(c_idx).map(String::as_str).unwrap_or("");
                                    let (cr, resp) = ui.allocate_exact_size(
                                        Vec2::new(col_w, row_h),
                                        Sense::hover(),
                                    );
                                    let matched = !q_lower.is_empty()
                                        && val.to_ascii_lowercase().contains(&q_lower);
                                    let cell_bg = if matched {
                                        Color32::from_rgb(0xFF, 0xF5, 0x9D)
                                    } else {
                                        row_bg
                                    };
                                    ui.painter().rect_filled(cr, CornerRadius::ZERO, cell_bg);
                                    ui.painter().rect_stroke(
                                        cr,
                                        CornerRadius::ZERO,
                                        Stroke::new(0.8, Color32::from_rgb(0xDE, 0xE2, 0xE6)),
                                        egui::StrokeKind::Inside,
                                    );
                                    if !val.is_empty() {
                                        let font = FontId::proportional(font_sz);
                                        let fitted = truncate_to_width(
                                            ui.painter(),
                                            val,
                                            &font,
                                            (col_w - 10.0).max(20.0),
                                        );
                                        let g = ui.painter().layout_no_wrap(fitted, font, ink);
                                        ui.painter().galley(
                                            pos2(cr.left() + 6.0, cr.center().y - g.size().y * 0.5),
                                            g,
                                            ink,
                                        );
                                        if val.len() > 16 {
                                            resp.on_hover_text(val);
                                        }
                                    }
                                }
                            });
                        }
                    });
                ui.add_space(20.0);
            });
            ui.add_space(20.0);
        });
}

fn excel_col_name(mut idx: usize) -> String {
    let mut chars = Vec::new();
    loop {
        chars.push((b'A' + (idx % 26) as u8) as char);
        if idx < 26 {
            break;
        }
        idx = idx / 26 - 1;
    }
    chars.into_iter().rev().collect()
}

fn render_archive_list_canvas(
    ui: &mut egui::Ui,
    stage_rect: Rect,
    format_label: &str,
    entries: &[(String, u64)],
    smooth_zoom: f32,
) {
    let sheet_w = ((stage_rect.width() - 96.0).clamp(320.0, 740.0) * smooth_zoom).round();
    let total_bytes: u64 = entries.iter().map(|(_, s)| *s).sum();
    let mut child = ui.new_child(UiBuilder::new().max_rect(stage_rect));
    child.set_clip_rect(stage_rect);

    egui::ScrollArea::both()
        .id_salt("doc_archive_scroll")
        .auto_shrink([false, false])
        .show(&mut child, |ui| {
            ui.set_min_width((sheet_w + 48.0).max(stage_rect.width()));
            ui.vertical_centered(|ui| {
                ui.add_space(18.0);
                egui::Frame::new()
                    .fill(Color32::WHITE)
                    .stroke(Stroke::new(1.0, Color32::from_rgb(0xD0, 0xD6, 0xDC)))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(egui::Margin::same(20))
                    .show(ui, |ui| {
                        ui.set_min_width((sheet_w - 40.0).max(200.0));
                        ui.set_max_width((sheet_w - 40.0).max(200.0));
                        let ink = Color32::from_rgb(0x11, 0x1B, 0x21);
                        let muted = Color32::from_rgb(0x54, 0x65, 0x6F);
                        ui.label(
                            RichText::new(format!(
                                "{format_label} Archive · {} files ({})",
                                entries.len(),
                                format_file_size(total_bytes)
                            ))
                            .strong()
                            .size(14.0)
                            .color(ink),
                        );
                        ui.add_space(10.0);
                        for (name, sz) in entries {
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(name).size(12.0).color(ink),
                                    )
                                    .truncate(),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.label(
                                        RichText::new(format_file_size(*sz))
                                            .size(11.5)
                                            .color(muted),
                                    );
                                });
                            });
                            ui.separator();
                        }
                    });
                ui.add_space(24.0);
            });
        });
}

#[allow(clippy::too_many_arguments)]
fn render_doc_floating_pill(
    ui: &mut egui::Ui,
    stage_rect: Rect,
    state: &mut LightboxState,
    total_pages: usize,
    pill_bg: Color32,
    pill_border: Color32,
    fg: Color32,
    muted: Color32,
    hover_bg: Color32,
) {
    let show_pages = total_pages > 1;
    let pill_w = 42.0;
    let pill_h = if show_pages { 216.0 } else { 78.0 };
    let pill_rect = Rect::from_min_size(
        pos2(
            stage_rect.right() - pill_w - 18.0,
            stage_rect.bottom() - pill_h - 18.0,
        ),
        Vec2::new(pill_w, pill_h),
    );

    let shadow_r = pill_rect.translate(Vec2::new(0.0, 2.0));
    ui.painter().rect_filled(
        shadow_r,
        CornerRadius::same(12),
        Color32::from_rgba_unmultiplied(0, 0, 0, 28),
    );
    ui.painter()
        .rect_filled(pill_rect, CornerRadius::same(12), pill_bg);
    ui.painter().rect_stroke(
        pill_rect,
        CornerRadius::same(12),
        Stroke::new(1.0, pill_border),
        egui::StrokeKind::Inside,
    );

    let mut p_ui = ui.new_child(UiBuilder::new().max_rect(pill_rect.shrink2(Vec2::new(5.0, 8.0))));
    p_ui.vertical_centered(|ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        if show_pages {
            let edit_resp = ui.add_sized(
                Vec2::new(30.0, 24.0),
                egui::TextEdit::singleline(&mut state.doc_preview.page_input)
                    .align(egui::Align2::CENTER_CENTER)
                    .font(FontId::proportional(11.5))
                    .text_color(fg),
            );
            if edit_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                if let Ok(parsed_p) = state.doc_preview.page_input.trim().parse::<usize>() {
                    let target = parsed_p.clamp(1, total_pages);
                    state.doc_preview.current_page = target;
                    state.doc_preview.page_input = target.to_string();
                    state.doc_preview.pending_scroll_to_page = Some(target);
                } else {
                    state.doc_preview.page_input = state.doc_preview.current_page.to_string();
                }
            }
            ui.label(
                RichText::new(total_pages.to_string())
                    .size(11.0)
                    .color(muted),
            );
            let (div1, _) = ui.allocate_exact_size(Vec2::new(24.0, 1.0), Sense::hover());
            ui.painter()
                .line_segment([div1.left_center(), div1.right_center()], Stroke::new(1.0, pill_border));

            let up_enabled = state.doc_preview.current_page > 1;
            if doc_pill_icon_btn(ui, "Previous page", hover_bg, up_enabled, |p, c| {
                paint_chevron_up(p, c, 13.0, if up_enabled { fg } else { muted });
            })
            .clicked()
                && up_enabled
            {
                let target = state.doc_preview.current_page - 1;
                state.doc_preview.current_page = target;
                state.doc_preview.page_input = target.to_string();
                state.doc_preview.pending_scroll_to_page = Some(target);
            }

            let dn_enabled = state.doc_preview.current_page < total_pages;
            if doc_pill_icon_btn(ui, "Next page", hover_bg, dn_enabled, |p, c| {
                paint_chevron_down(p, c, 13.0, if dn_enabled { fg } else { muted });
            })
            .clicked()
                && dn_enabled
            {
                let target = state.doc_preview.current_page + 1;
                state.doc_preview.current_page = target;
                state.doc_preview.page_input = target.to_string();
                state.doc_preview.pending_scroll_to_page = Some(target);
            }

            let (div2, _) = ui.allocate_exact_size(Vec2::new(24.0, 1.0), Sense::hover());
            ui.painter()
                .line_segment([div2.left_center(), div2.right_center()], Stroke::new(1.0, pill_border));
        }

        let zoom_pct = (state.zoom * 100.0).round() as u32;
        if doc_pill_icon_btn(
            ui,
            &format!("Zoom in ({zoom_pct}%)"),
            hover_bg,
            state.zoom < 3.0,
            |p, c| {
                paint_plus_icon(p, c, 14.0, fg);
            },
        )
        .clicked()
        {
            state.zoom = (state.zoom + 0.25).clamp(0.5, 3.0);
        }

        if doc_pill_icon_btn(
            ui,
            &format!("Zoom out ({zoom_pct}%)"),
            hover_bg,
            state.zoom > 0.5,
            |p, c| {
                paint_minus_icon(p, c, 14.0, fg);
            },
        )
        .clicked()
        {
            state.zoom = (state.zoom - 0.25).clamp(0.5, 3.0);
        }
    });
}

fn doc_pill_icon_btn(
    ui: &mut egui::Ui,
    tooltip: &str,
    hover_bg: Color32,
    enabled: bool,
    paint_icon: impl FnOnce(&egui::Painter, egui::Pos2),
) -> egui::Response {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(28.0), sense);
    let resp = resp
        .on_hover_cursor(if enabled {
            CursorIcon::PointingHand
        } else {
            CursorIcon::Default
        })
        .on_hover_text(tooltip);
    if enabled && resp.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(7), hover_bg);
    }
    paint_icon(ui.painter(), rect.center());
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_zoom_and_step_media_work() {
        assert_eq!(clamp_zoom(0.1), LIGHTBOX_ZOOM_MIN);
        assert_eq!(clamp_zoom(9.0), LIGHTBOX_ZOOM_MAX);
        assert_eq!(clamp_zoom(f32::NAN), 1.0);

        let ids = vec!["a".to_string(), "b".to_string(), "c".to_string()];
        assert_eq!(step_media_id(&ids, "a", false), None);
        assert_eq!(step_media_id(&ids, "a", true).as_deref(), Some("b"));
        assert_eq!(step_media_id(&ids, "b", false).as_deref(), Some("a"));
        assert_eq!(step_media_id(&ids, "c", true), None);
    }

    #[test]
    fn lightbox_go_to_message_button_closes_and_emits_jump_action() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let chat_jid = "628111222333@s.whatsapp.net".to_string();
        cache.upsert_chat(crate::model::ChatSummary {
            jid: chat_jid.clone(),
            name: "Tester".to_string(),
            last_timestamp: 100,
            ..Default::default()
        });
        cache.upsert_message(
            crate::model::ChatMessage {
                id: "photo_42".to_string(),
                chat_jid: chat_jid.clone(),
                sender_jid: chat_jid.clone(),
                sender_name: "Tester".to_string(),
                text: "Foto dokumentasi".to_string(),
                timestamp: 100,
                from_me: false,
                media: Some(crate::model::MediaAttachment {
                    kind: MediaKind::Image,
                    filename: "photo.jpg".to_string(),
                    mime_type: "image/jpeg".to_string(),
                    caption: None,
                    local_path: None,
                    thumbnail_path: None,
                    width: Some(800),
                    height: Some(600),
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
                status: crate::model::MessageStatus::Read,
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

        let mut lb = LightboxState::default();
        lb.open_chat_media(chat_jid.clone(), "photo_42".to_string(), false);
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = egui::Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(1100.0, 720.0));

        let mut btn_rect = None;
        for _ in 0..2 {
            let mut f = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |_| {});
                    let c = ui.ctx().clone();
                    let _ = render_lightbox(&c, &pal, &cache, &mut lb, &cmd_tx);
                },
            );
            f.textures_delta.clear();
            for clipped in &f.shapes {
                fn find_btn_text(
                    s: &egui::epaint::Shape,
                    out: &mut Option<egui::Pos2>,
                ) {
                    match s {
                        egui::epaint::Shape::Vec(v) => {
                            for x in v {
                                find_btn_text(x, out);
                            }
                        }
                        egui::epaint::Shape::Text(t) if t.galley.text() == "Go to Message" => {
                            *out = Some(t.pos + Vec2::new(30.0, 6.0));
                        }
                        _ => {}
                    }
                }
                find_btn_text(&clipped.shape, &mut btn_rect);
            }
        }
        let click_pos = btn_rect.expect("Go to Message button should render in lightbox");

        let mut clicked_action = None;
        for pressed in [true, false] {
            let mut input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            input.events.push(egui::Event::PointerMoved(click_pos));
            input.events.push(egui::Event::PointerButton {
                pos: click_pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
            let mut f = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |_| {});
                let c = ui.ctx().clone();
                if let Some(a) = render_lightbox(&c, &pal, &cache, &mut lb, &cmd_tx) {
                    clicked_action = Some(a);
                }
            });
            f.textures_delta.clear();
        }

        assert!(!lb.is_open(), "Lightbox should close when Go to Message is clicked");
        match clicked_action {
            Some(ChatAction::JumpToMessage {
                chat_jid: c,
                msg_id: m,
            }) => {
                assert_eq!(c, chat_jid);
                assert_eq!(m, "photo_42");
            }
            _ => panic!("Expected JumpToMessage action from lightbox"),
        }
    }

    #[test]
    fn lightbox_album_mode_steps_within_album_and_toggles_grid() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let chat_jid = "628111222333@s.whatsapp.net".to_string();
        cache.upsert_chat(crate::model::ChatSummary {
            jid: chat_jid.clone(),
            name: "Tester".to_string(),
            last_timestamp: 200,
            ..Default::default()
        });
        for i in 1..=5 {
            cache.upsert_message(
                crate::model::ChatMessage {
                    id: format!("a_{i}"),
                    chat_jid: chat_jid.clone(),
                    sender_jid: chat_jid.clone(),
                    sender_name: "Tester".to_string(),
                    text: String::new(),
                    timestamp: 100 + i,
                    from_me: false,
                    media: Some(crate::model::MediaAttachment {
                        kind: MediaKind::Image,
                        filename: format!("a_{i}.jpg"),
                        mime_type: "image/jpeg".to_string(),
                        caption: None,
                        local_path: None,
                        thumbnail_path: None,
                        width: Some(800),
                        height: Some(600),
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
                    status: crate::model::MessageStatus::Read,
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

        let album_ids: Vec<String> = (1..=5).map(|i| format!("a_{i}")).collect();
        let mut lb = LightboxState::default();
        lb.open_chat_album(chat_jid.clone(), "a_4".to_string(), album_ids.clone(), true);
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = egui::Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(1000.0, 700.0));

        let mut found_single_toggle = false;
        let mut tile_2_pos = None;
        for _ in 0..2 {
            let mut f = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |_| {});
                    let c = ui.ctx().clone();
                    let _ = render_lightbox(&c, &pal, &cache, &mut lb, &cmd_tx);
                },
            );
            f.textures_delta.clear();
            for clipped in &f.shapes {
                fn scan(
                    s: &egui::epaint::Shape,
                    found_toggle: &mut bool,
                    tile_2_pos: &mut Option<egui::Pos2>,
                ) {
                    match s {
                        egui::epaint::Shape::Vec(v) => {
                            for x in v {
                                scan(x, found_toggle, tile_2_pos);
                            }
                        }
                        egui::epaint::Shape::Text(t) => {
                            if t.galley.text() == "Single View" {
                                *found_toggle = true;
                            } else if t.galley.text() == "#2" {
                                *tile_2_pos = Some(t.pos + Vec2::new(24.0, 24.0));
                            }
                        }
                        _ => {}
                    }
                }
                scan(&clipped.shape, &mut found_single_toggle, &mut tile_2_pos);
            }
        }
        assert!(found_single_toggle, "Grid mode should render Single View toggle pill");
        let click_pos = tile_2_pos.expect("Album grid should render #2 badge");

        for pressed in [true, false] {
            let mut input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            input.events.push(egui::Event::PointerMoved(click_pos));
            input.events.push(egui::Event::PointerButton {
                pos: click_pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
            let mut f = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |_| {});
                let c = ui.ctx().clone();
                let _ = render_lightbox(&c, &pal, &cache, &mut lb, &cmd_tx);
            });
            f.textures_delta.clear();
        }

        match &lb.content {
            Some(LightboxContent::ChatMedia {
                msg_id,
                album_ids: Some(ids),
                grid_mode,
                ..
            }) => {
                assert_eq!(msg_id, "a_2");
                assert_eq!(ids, &album_ids);
                assert!(!grid_mode, "Clicking #2 in grid must open #2 in single view");
            }
            _ => panic!("Expected LightboxContent::ChatMedia staying in album mode"),
        }
    }

    #[test]
    fn video_controls_bar_uses_proportional_font_and_vertically_centers_timestamps() {
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(900.0, 620.0));
        let stage_rect = Rect::from_min_size(egui::Pos2::new(40.0, 40.0), Vec2::new(820.0, 540.0));
        let draw_rect = Rect::from_min_size(egui::Pos2::new(160.0, 70.0), Vec2::new(580.0, 400.0));
        let snap = VideoPlayerSnapshot {
            position_secs: 7.0,
            duration_secs: 8.0,
            is_playing: false,
            is_muted: false,
            has_audio: true,
            is_ended: false,
            is_ready: true,
            video_size: Some((1280, 720)),
            error: None,
        };

        let mut f = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    render_video_controls_bar(ui, &None, &snap, Some(8), stage_rect, draw_rect);
                });
            },
        );
        f.textures_delta.clear();

        let mut play_btn_center_y: Option<f32> = None;
        let mut knob_center_y: Option<f32> = None;
        let mut time_samples: Vec<(String, f32, Vec<egui::FontFamily>)> = Vec::new();

        fn scan(
            s: &egui::epaint::Shape,
            play_btn_center_y: &mut Option<f32>,
            knob_center_y: &mut Option<f32>,
            time_samples: &mut Vec<(String, f32, Vec<egui::FontFamily>)>,
        ) {
            match s {
                egui::epaint::Shape::Vec(v) => {
                    for x in v {
                        scan(x, play_btn_center_y, knob_center_y, time_samples);
                    }
                }
                egui::epaint::Shape::Circle(c) => {
                    if c.fill == Color32::from_rgb(0x25, 0x63, 0xEB) {
                        *play_btn_center_y = Some(c.center.y);
                    } else if c.fill == Color32::WHITE {
                        *knob_center_y = Some(c.center.y);
                    }
                }
                egui::epaint::Shape::Text(t) => {
                    let txt = t.galley.text();
                    if txt == "0:07" || txt == "0:08" {
                        let ink_center_y = t.pos.y + t.galley.mesh_bounds.center().y;
                        let families = t
                            .galley
                            .job
                            .sections
                            .iter()
                            .map(|sec| sec.format.font_id.family.clone())
                            .collect();
                        time_samples.push((txt.to_string(), ink_center_y, families));
                    }
                }
                _ => {}
            }
        }

        for clipped in &f.shapes {
            scan(
                &clipped.shape,
                &mut play_btn_center_y,
                &mut knob_center_y,
                &mut time_samples,
            );
        }

        let play_y = play_btn_center_y.expect("Play button circle should render");
        let knob_y = knob_center_y.expect("Scrubber knob circle should render");
        assert!(
            (play_y - knob_y).abs() <= 0.5,
            "Play button y={play_y} and scrubber knob y={knob_y} must align vertically"
        );
        assert_eq!(
            time_samples.len(),
            2,
            "Expected both elapsed (0:07) and duration (0:08) labels, got {time_samples:?}"
        );
        for (lbl, ink_y, families) in time_samples {
            assert!(!families.is_empty(), "Expected font sections for {lbl}");
            for fam in families {
                assert_eq!(
                    fam,
                    egui::FontFamily::Proportional,
                    "Timestamp {lbl} must use Proportional (Segoe UI), not {fam:?}"
                );
            }
            assert!(
                (ink_y - play_y).abs() <= 1.5 && (ink_y - knob_y).abs() <= 1.5,
                "Timestamp {lbl} ink center y={ink_y} must align with play y={play_y} and knob y={knob_y}"
            );
        }
    }

    #[test]
    fn document_preview_lightbox_renders_word_and_spreadsheet_and_closes_on_escape() {
        let ctx = egui::Context::default();
        let pal_light = WaPalette::light();
        let pal_dark = WaPalette::dark();
        let mut cache = UiCache::default();
        let chat_jid = "628111000888@s.whatsapp.net".to_string();
        cache.upsert_chat(crate::model::ChatSummary {
            jid: chat_jid.clone(),
            name: "Tester".to_string(),
            last_timestamp: 1_710_000_000,
            ..Default::default()
        });
        cache.upsert_message(
            crate::model::ChatMessage {
                id: "doc_prev_1".to_string(),
                chat_jid: chat_jid.clone(),
                sender_jid: chat_jid.clone(),
                sender_name: "Tester".to_string(),
                text: String::new(),
                timestamp: 1_710_000_000,
                from_me: false,
                media: Some(crate::model::MediaAttachment {
                    kind: MediaKind::Document,
                    filename: "Sample_Report.docx".to_string(),
                    mime_type: "application/vnd.openxmlformats-officedocument.wordprocessingml.document".to_string(),
                    caption: None,
                    local_path: None,
                    thumbnail_path: None,
                    width: None,
                    height: None,
                    direct_path: None,
                    media_key: None,
                    file_sha256: None,
                    file_enc_sha256: None,
                    file_length: 120_000,
                    view_once: false,
                    view_once_opened: false,
                    view_once_phone_only: false,
                    duration_secs: None,
                    video_note: false,
                    gif_playback: false,
                    page_count: Some(2),
                    downloading: false,
                }),
                status: crate::model::MessageStatus::Read,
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

        let mut lb = LightboxState::default();
        lb.open_document_preview(chat_jid.clone(), "doc_prev_1".to_string());
        lb.doc_preview.loading = false;
        lb.doc_preview.raw_bytes = Some(Arc::new(b"synthetic".to_vec()));
        lb.doc_preview.parsed_doc = Some(ParsedDocument::Pages {
            format_label: "DOCX".to_string(),
            pages: vec![
                DocSheetPage {
                    aspect_ratio: 1.414,
                    blocks: vec![DocBlock::Paragraph {
                        align: DocAlign::Left,
                        heading: Some(1),
                        list_prefix: None,
                        runs: vec![crate::doc_preview::DocRun::plain("LAPORAN PENGUJIAN")],
                        space_before: 0.0,
                        space_after: 4.0,
                    }],
                },
                DocSheetPage {
                    aspect_ratio: 1.414,
                    blocks: vec![DocBlock::Table {
                        rows: vec![
                            vec!["Komponen".to_string(), "Hasil".to_string()],
                            vec!["Auth".to_string(), "Lulus".to_string()],
                        ],
                        has_header: true,
                    }],
                },
            ],
            embedded_images: HashMap::new(),
            notice: None,
        });

        let (cmd_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(1040.0, 680.0));

        for pal in [&pal_light, &pal_dark] {
            let out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    let _ = render_lightbox(&c, pal, &cache, &mut lb, &cmd_tx);
                },
            );
            assert!(
                !out.shapes.is_empty(),
                "Document preview lightbox should render shapes"
            );
        }

        // Spreadsheet mode renders cleanly too
        lb.doc_preview.parsed_doc = Some(ParsedDocument::Spreadsheet {
            format_label: "XLSX".to_string(),
            sheets: vec![SpreadsheetSheet {
                name: "Nilai".to_string(),
                rows: vec![
                    vec!["Nama".to_string(), "Skor".to_string()],
                    vec!["Team Alpha".to_string(), "98".to_string()],
                ],
                col_count: 2,
                truncated_note: None,
            }],
        });
        let _ = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                let _ = render_lightbox(&c, &pal_light, &cache, &mut lb, &cmd_tx);
            },
        );

        // Escape closes lightbox and clears raw preview memory
        let _ = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![egui::Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                let _ = render_lightbox(&c, &pal_light, &cache, &mut lb, &cmd_tx);
            },
        );
        assert!(!lb.is_open());
        assert!(lb.doc_preview.raw_bytes.is_none());
    }
}

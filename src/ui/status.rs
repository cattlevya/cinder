use crate::cache::UiCache;
use crate::model::{
    MediaAttachment, StatusContentKind, StatusUpdateItem, UiCommand,
    decode_oriented_resized_image, format_timestamp,
};
use crate::prefs::MascotStyle;
use crate::ui::avatars::AvatarCache;
use crate::ui::icons::{
    lerp_color, paint_chevron_left, paint_chevron_right, paint_plus_icon, pill_button,
    truncate_chars_ellipsis,
};
use crate::ui::mascot::{CatAnimOpts, CatPose, paint_interactive_mascot};
use crate::ui::theme::{WaPalette, wa_font_id};
use crate::video::VideoPlayerHandle;
use egui::{
    Align, Color32, ColorImage, CornerRadius, CursorIcon, FontId, Layout, Rect, RichText, Sense,
    Stroke, TextureHandle, TextureOptions, UiBuilder, Vec2, pos2,
};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;

pub const STATUS_BG_PALETTE: &[u32] = &[
    0xFF1E6E4F,
    0xFF1B4F72,
    0xFF6C3483,
    0xFFB03A2E,
    0xFF7D6608,
    0xFF283747,
];

#[derive(Default)]
pub struct StatusViewState {
    pub selected_sender: Option<String>,
    pub active_index: usize,
    pub story_started_at: Option<Instant>,
    pub paused_elapsed: Option<Duration>,
    pub video_player: Option<(String, VideoPlayerHandle)>,
    pub image_textures: HashMap<PathBuf, TextureHandle>,
    pub image_lru: VecDeque<PathBuf>,
    pub failed_paths: HashSet<PathBuf>,
    pub failed_media: HashSet<String>,
    pub marked_viewed_ids: HashSet<String>,
    pub show_compose_modal: bool,
    pub compose_focus_requested: bool,
    pub compose_text: String,
    pub compose_bg_idx: usize,
    pub compose_media_path: Option<PathBuf>,
    pub compose_caption: String,
    pub pending_file_pick: Option<Arc<Mutex<Option<Option<PathBuf>>>>>,
}

impl StatusViewState {
    pub fn stop_video(&mut self) {
        self.video_player = None;
    }
}

pub enum StatusAction {
    None,
    SelectSender(String),
    OpenComposeModal,
    PostText { text: String, bg_argb: u32 },
    PostMedia { path: PathBuf, caption: Option<String> },
    Revoke { id: String },
    DownloadMedia {
        status_id: String,
        sender_jid: String,
        from_me: bool,
        media: MediaAttachment,
    },
    MarkViewed { sender_jid: String, status_ids: Vec<String> },
    CloseViewer,
}

fn color_from_argb(argb: u32) -> Color32 {
    let r = ((argb >> 16) & 0xFF) as u8;
    let g = ((argb >> 8) & 0xFF) as u8;
    let b = (argb & 0xFF) as u8;
    Color32::from_rgb(r, g, b)
}

fn load_status_texture(
    ctx: &egui::Context,
    state: &mut StatusViewState,
    path: &Path,
) -> Option<TextureHandle> {
    if state.failed_paths.contains(path) {
        return None;
    }
    if let Some(tex) = state.image_textures.get(path) {
        return Some(tex.clone());
    }
    let Some(bytes) = std::fs::read(path).ok() else {
        state.failed_paths.insert(path.to_path_buf());
        return None;
    };
    let Some(dyn_img) = decode_oriented_resized_image(&bytes, 1280) else {
        state.failed_paths.insert(path.to_path_buf());
        return None;
    };
    let rgba = dyn_img.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    let img = ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
    let tex = ctx.load_texture(
        format!("wa_status_img_{}", path.display()),
        img,
        TextureOptions::LINEAR,
    );
    const MAX_STATUS_TEXTURES: usize = 64;
    if state.image_textures.len() >= MAX_STATUS_TEXTURES
        && !state.image_textures.contains_key(path)
    {
        while state.image_textures.len() >= MAX_STATUS_TEXTURES {
            if let Some(oldest) = state.image_lru.pop_front() {
                state.image_textures.remove(&oldest);
            } else {
                break;
            }
        }
    }
    state.image_lru.retain(|p| p != path);
    state.image_lru.push_back(path.to_path_buf());
    state.image_textures.insert(path.to_path_buf(), tex.clone());
    Some(tex)
}

fn group_statuses_by_sender(
    statuses: &[StatusUpdateItem],
) -> (Vec<&StatusUpdateItem>, Vec<(String, Vec<&StatusUpdateItem>)>) {
    let mut own = Vec::new();
    let mut by_sender: BTreeMap<String, Vec<&StatusUpdateItem>> = BTreeMap::new();
    for s in statuses {
        if s.from_me {
            own.push(s);
        } else {
            by_sender.entry(s.sender_jid.clone()).or_default().push(s);
        }
    }
    let mut contacts: Vec<(String, Vec<&StatusUpdateItem>)> = by_sender.into_iter().collect();
    contacts.sort_by(|a, b| {
        let a_unviewed = a.1.iter().any(|s| !s.viewed);
        let b_unviewed = b.1.iter().any(|s| !s.viewed);
        let a_ts = a.1.last().map_or(0, |s| s.timestamp);
        let b_ts = b.1.last().map_or(0, |s| s.timestamp);
        b_unviewed
            .cmp(&a_unviewed)
            .then_with(|| b_ts.cmp(&a_ts))
    });
    (own, contacts)
}

fn paint_segmented_avatar_ring(
    painter: &egui::Painter,
    center: egui::Pos2,
    radius: f32,
    segments: usize,
    unviewed: bool,
    selected: bool,
    pal: &WaPalette,
) {
    let n = segments.clamp(1, 12);
    let col = if selected {
        if unviewed {
            pal.selected_row_text
        } else {
            pal.selected_row_muted
        }
    } else if unviewed {
        pal.accent
    } else {
        pal.text_muted
    };
    let stroke = Stroke::new(2.2, col);
    if n == 1 {
        painter.circle_stroke(center, radius, stroke);
        return;
    }
    let gap = 0.22_f32;
    let span = (std::f32::consts::TAU / n as f32) - gap;
    for i in 0..n {
        let a0 = -std::f32::consts::FRAC_PI_2 + i as f32 * (span + gap) + gap * 0.5;
        let steps = 8;
        let pts: Vec<egui::Pos2> = (0..=steps)
            .map(|k| {
                let a = a0 + span * (k as f32 / steps as f32);
                pos2(center.x + radius * a.cos(), center.y + radius * a.sin())
            })
            .collect();
        painter.add(egui::epaint::PathShape::line(pts, stroke));
    }
}

#[allow(clippy::too_many_arguments)]
pub fn render_status_sidebar(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    pal: &WaPalette,
    cache: &UiCache,
    avatars: &mut AvatarCache,
    query: &str,
    selected_sender: Option<&str>,
    panel_inner_w: f32,
    list_height: f32,
    cmd_tx: &UnboundedSender<UiCommand>,
) -> StatusAction {
    let mut action = StatusAction::None;
    let (own, contacts) = group_statuses_by_sender(&cache.statuses);
    let q = query.trim().to_lowercase();

    egui::ScrollArea::vertical()
        .id_salt("wa_status_sidebar")
        .min_scrolled_height(list_height)
        .max_height(list_height)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.set_max_width(panel_inner_w);
            ui.spacing_mut().item_spacing.y = 4.0;

            // My Status Card
            let my_jid = if cache.own_jid.is_empty() {
                own.first()
                    .map(|s| s.sender_jid.clone())
                    .unwrap_or_default()
            } else {
                cache.own_jid.clone()
            };
            let my_selected = selected_sender == Some(my_jid.as_str()) && !my_jid.is_empty();
            let card_bg = if my_selected {
                pal.selected_row_bg
            } else {
                pal.bg_elevated
            };
            let title_col = if my_selected {
                pal.selected_row_text
            } else {
                pal.text_primary
            };
            let sub_col = if my_selected {
                pal.selected_row_muted
            } else {
                pal.text_muted
            };
            let mut av_rect_captured = Rect::NOTHING;
            let my_card = egui::Frame::new()
                .fill(card_bg)
                .corner_radius(CornerRadius::same(12))
                .inner_margin(egui::Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    let row_w = (panel_inner_w - 20.0).max(120.0);
                    ui.set_min_width(row_w);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        let (av_rect, _) = ui.allocate_exact_size(Vec2::splat(46.0), Sense::hover());
                        av_rect_captured = av_rect;
                        let mut av_ui = ui.new_child(egui::UiBuilder::new().max_rect(av_rect));
                        av_ui.centered_and_justified(|ui| {
                            avatars.paint_avatar(
                                ui,
                                ctx,
                                cmd_tx,
                                &my_jid,
                                None,
                                "Me",
                                false,
                                40.0,
                            );
                        });
                        if !own.is_empty() {
                            paint_segmented_avatar_ring(
                                ui.painter(),
                                av_rect.center(),
                                22.5,
                                own.len(),
                                my_selected,
                                my_selected,
                                pal,
                            );
                        }
                        let text_w = (row_w - 56.0).max(60.0);
                        ui.vertical(|ui| {
                            ui.set_min_width(text_w);
                            ui.set_max_width(text_w);
                            ui.spacing_mut().item_spacing.y = 1.0;
                            ui.label(
                                RichText::new("My Status")
                                    .size(13.5)
                                    .strong()
                                    .color(title_col),
                            );
                            let sub = if let Some(last) = own.last() {
                                format!(
                                    "{} update{} - {}",
                                    own.len(),
                                    if own.len() == 1 { "" } else { "s" },
                                    format_timestamp(last.timestamp)
                                )
                            } else {
                                "Tap to add status update".to_string()
                            };
                            ui.add(
                                egui::Label::new(
                                    RichText::new(sub).size(11.5).color(sub_col),
                                )
                                .truncate(),
                            );
                        });
                    });
                });

            let card_resp = ui
                .interact(
                    my_card.response.rect,
                    ui.make_persistent_id("wa_my_status_card_click"),
                    Sense::click(),
                )
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(if own.is_empty() {
                    "Add status update"
                } else {
                    "View my status (or click + to add new)"
                });

            // Paint & hit-test '+' badge AFTER card_resp so '+' always takes priority over row click
            let plus_center = pos2(av_rect_captured.right() - 6.0, av_rect_captured.bottom() - 6.0);
            let plus_hit = Rect::from_center_size(plus_center, Vec2::splat(22.0));
            let plus_resp = ui
                .interact(
                    plus_hit,
                    ui.make_persistent_id("wa_my_status_add_plus"),
                    Sense::click(),
                )
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text("Add new status");
            let plus_hov = ctx.animate_bool_responsive(plus_resp.id.with("hov"), plus_resp.hovered());
            let badge_fill = if my_selected {
                Color32::WHITE
            } else {
                lerp_color(pal.accent, pal.accent_text, plus_hov * 0.35)
            };
            let badge_fg = if my_selected {
                pal.accent
            } else {
                Color32::WHITE
            };
            ui.painter().circle_filled(plus_center, 9.5, card_bg);
            ui.painter().circle_filled(plus_center, 8.0, badge_fill);
            paint_plus_icon(ui.painter(), plus_center, 11.0, badge_fg);

            if plus_resp.clicked() {
                action = StatusAction::OpenComposeModal;
            } else if card_resp.clicked() {
                if own.is_empty() {
                    action = StatusAction::OpenComposeModal;
                } else {
                    action = StatusAction::SelectSender(my_jid);
                }
            }

            let mut unviewed_rows = Vec::new();
            let mut viewed_rows = Vec::new();
            for (sjid, items) in contacts {
                let first = items.first().copied();
                let fallback_name = first.map(|f| f.sender_name.as_str()).unwrap_or("");
                let dname = cache.resolve_sender_name(&sjid, fallback_name);
                if !q.is_empty()
                    && !crate::cache::contains_case_insensitive(&dname, &q)
                    && !crate::cache::contains_case_insensitive(&sjid, &q)
                {
                    continue;
                }
                if items.iter().any(|s| !s.viewed) {
                    unviewed_rows.push((sjid, dname, items));
                } else {
                    viewed_rows.push((sjid, dname, items));
                }
            }

            if !unviewed_rows.is_empty() {
                ui.add_space(6.0);
                ui.label(
                    RichText::new("Recent Updates")
                        .size(11.5)
                        .strong()
                        .color(pal.text_muted),
                );
                for (sjid, dname, items) in &unviewed_rows {
                    if let Some(act) = render_status_sender_row(
                        ui,
                        ctx,
                        pal,
                        cache,
                        avatars,
                        sjid,
                        dname,
                        items,
                        true,
                        selected_sender == Some(sjid.as_str()),
                        panel_inner_w,
                        cmd_tx,
                    ) {
                        action = act;
                    }
                }
            }

            if !viewed_rows.is_empty() {
                ui.add_space(6.0);
                ui.label(
                    RichText::new("Viewed Updates")
                        .size(11.5)
                        .strong()
                        .color(pal.text_muted),
                );
                for (sjid, dname, items) in &viewed_rows {
                    if let Some(act) = render_status_sender_row(
                        ui,
                        ctx,
                        pal,
                        cache,
                        avatars,
                        sjid,
                        dname,
                        items,
                        false,
                        selected_sender == Some(sjid.as_str()),
                        panel_inner_w,
                        cmd_tx,
                    ) {
                        action = act;
                    }
                }
            }

            if !q.is_empty() && unviewed_rows.is_empty() && viewed_rows.is_empty() {
                ui.add_space(24.0);
                ui.vertical_centered(|ui| {
                    ui.label(
                        RichText::new("No matching status updates")
                            .size(12.5)
                            .color(pal.text_muted),
                    );
                });
            } else if own.is_empty() && cache.statuses.is_empty() {
                ui.add_space(24.0);
                ui.vertical_centered(|ui| {
                    ui.label(
                        RichText::new("No status updates from contacts in the last 24 hours.")
                            .size(12.5)
                            .color(pal.text_muted),
                    );
                });
            }
        });

    action
}

#[allow(clippy::too_many_arguments)]
fn render_status_sender_row(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    pal: &WaPalette,
    cache: &UiCache,
    avatars: &mut AvatarCache,
    sender_jid: &str,
    display_name: &str,
    items: &[&StatusUpdateItem],
    unviewed: bool,
    selected: bool,
    panel_inner_w: f32,
    cmd_tx: &UnboundedSender<UiCommand>,
) -> Option<StatusAction> {
    let mut clicked = false;
    let latest_ts = items.last().map_or(0, |s| s.timestamp);
    let count = items.len();
    let row_id = ui.make_persistent_id(("wa_status_row_hov", sender_jid));
    let prev_hov = ctx.memory(|m| m.data.get_temp::<bool>(row_id).unwrap_or(false));
    let hov_t = ctx.animate_bool_responsive(row_id.with("t"), prev_hov && !selected);
    let row_bg = if selected {
        pal.selected_row_bg
    } else if hov_t > 0.01 {
        lerp_color(Color32::TRANSPARENT, pal.bg_hover, hov_t)
    } else {
        Color32::TRANSPARENT
    };
    let title_col = if selected {
        pal.selected_row_text
    } else {
        pal.text_primary
    };
    let sub_col = if selected {
        pal.selected_row_muted
    } else {
        pal.text_muted
    };
    let row_w = (panel_inner_w - 16.0).max(120.0);
    let resp = egui::Frame::new()
        .fill(row_bg)
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::symmetric(8, 6))
        .show(ui, |ui| {
            ui.set_min_width(row_w);
            ui.horizontal(|ui| {
                let (av_rect, _) = ui.allocate_exact_size(Vec2::splat(46.0), Sense::hover());
                ui.scope_builder(egui::UiBuilder::new().max_rect(av_rect), |ui| {
                    ui.centered_and_justified(|ui| {
                        avatars.paint_avatar(
                            ui,
                            ctx,
                            cmd_tx,
                            sender_jid,
                            cache.resolved_pn_for(sender_jid),
                            display_name,
                            false,
                            40.0,
                        );
                    });
                });
                paint_segmented_avatar_ring(
                    ui.painter(),
                    av_rect.center(),
                    22.5,
                    count,
                    unviewed,
                    selected,
                    pal,
                );
                let text_w = (row_w - 58.0).max(60.0);
                ui.vertical(|ui| {
                    ui.set_min_width(text_w);
                    ui.set_max_width(text_w);
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.add(
                        egui::Label::new(
                            RichText::new(truncate_chars_ellipsis(display_name, 32))
                                .size(13.5)
                                .strong()
                                .color(title_col),
                        )
                        .truncate(),
                    );
                    let meta = if count == 1 {
                        format!("1 update - {}", format_timestamp(latest_ts))
                    } else {
                        format!("{count} updates - {}", format_timestamp(latest_ts))
                    };
                    ui.add(
                        egui::Label::new(RichText::new(meta).size(11.5).color(sub_col))
                            .truncate(),
                    );
                });
            });
        })
        .response;
    let row_resp = resp
        .interact(Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    ctx.memory_mut(|m| m.data.insert_temp(row_id, row_resp.hovered()));
    if row_resp.clicked() {
        clicked = true;
    }
    clicked.then(|| StatusAction::SelectSender(sender_jid.to_string()))
}

pub fn render_status_viewer(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    pal: &WaPalette,
    cache: &UiCache,
    avatars: &mut AvatarCache,
    state: &mut StatusViewState,
    cmd_tx: &UnboundedSender<UiCommand>,
) -> StatusAction {
    let mut action = StatusAction::None;
    let Some(sender_jid) = state.selected_sender.clone() else {
        let avail = ui.available_rect_before_wrap();
        let cx = avail.center().x;
        let mascot_style = cache.prefs.mascot_style;
        let mascot_sz = if mascot_style == MascotStyle::Off {
            0.0
        } else {
            124.0
        };
        let mascot_gap = if mascot_sz > 0.0 { 12.0 } else { 0.0 };
        let max_text_w = (avail.width() - 40.0).max(160.0);
        let title_str = "Select a status update to view";
        let title_font = wa_font_id(ctx, 16.0, true, false, false);
        let raw_title = ui
            .painter()
            .layout_no_wrap(title_str.to_string(), title_font.clone(), pal.text_primary);
        let title_g = if raw_title.size().x > max_text_w {
            ui.painter()
                .layout(title_str.to_string(), title_font, pal.text_primary, max_text_w)
        } else {
            raw_title
        };
        let sub_str = "Photos, videos, and text stories disappear after 24 hours.";
        let sub_font = FontId::proportional(13.0);
        let raw_sub = ui
            .painter()
            .layout_no_wrap(sub_str.to_string(), sub_font.clone(), pal.text_muted);
        let sub_g = if raw_sub.size().x > max_text_w {
            ui.painter()
                .layout(sub_str.to_string(), sub_font, pal.text_muted, max_text_w)
        } else {
            raw_sub
        };
        let btn_sz = Vec2::new(148.0, 34.0);
        let block_h = mascot_sz
            + mascot_gap
            + title_g.size().y
            + 6.0
            + sub_g.size().y
            + 14.0
            + btn_sz.y;
        let mut y = (avail.center().y - block_h * 0.5).max(avail.top() + 16.0);
        let _ = ui.allocate_rect(avail, Sense::hover());

        if mascot_sz > 0.0 {
            let m_rect =
                Rect::from_center_size(pos2(cx, y + mascot_sz * 0.5), Vec2::splat(mascot_sz));
            paint_interactive_mascot(
                ui,
                m_rect,
                pal,
                mascot_style,
                CatPose::ChillLounge,
                ("wa_status_empty_mascot", mascot_style),
                CatAnimOpts::default(),
            );
            y += mascot_sz + mascot_gap;
        }
        ui.painter().galley(
            pos2((cx - title_g.size().x * 0.5).round(), y.round()),
            title_g.clone(),
            pal.text_primary,
        );
        y += title_g.size().y + 6.0;
        ui.painter().galley(
            pos2((cx - sub_g.size().x * 0.5).round(), y.round()),
            sub_g.clone(),
            pal.text_muted,
        );
        y += sub_g.size().y + 14.0;
        let btn_rect = Rect::from_center_size(pos2(cx, y + btn_sz.y * 0.5), btn_sz);
        ui.scope_builder(UiBuilder::new().max_rect(btn_rect), |ui| {
            if pill_button(
                ui,
                "Post My Status",
                pal.accent,
                Color32::WHITE,
                Stroke::NONE,
                12,
                btn_sz,
                true,
            )
            .clicked()
            {
                state.show_compose_modal = true;
            }
        });
        return action;
    };

    let items: Vec<&StatusUpdateItem> = cache
        .statuses
        .iter()
        .filter(|s| {
            if sender_jid == cache.own_jid && !cache.own_jid.is_empty() {
                s.from_me || s.sender_jid == sender_jid
            } else {
                s.sender_jid == sender_jid
            }
        })
        .collect();

    if items.is_empty() {
        state.stop_video();
        state.selected_sender = None;
        return StatusAction::CloseViewer;
    }
    if state.active_index >= items.len() {
        state.active_index = items.len().saturating_sub(1);
    }

    let current = items[state.active_index];
    if !state.show_compose_modal
        && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
    {
        state.stop_video();
        state.selected_sender = None;
        state.paused_elapsed = None;
        return StatusAction::CloseViewer;
    }
    if !current.from_me
        && !current.viewed
        && state.marked_viewed_ids.insert(current.id.clone())
    {
        ctx.request_repaint();
        action = StatusAction::MarkViewed {
            sender_jid: current.sender_jid.clone(),
            status_ids: vec![current.id.clone()],
        };
    } else if let Some(ref media) = current.media
        && media.local_path.is_none()
        && !media.downloading
        && media.can_download()
        && !state.failed_media.contains(&current.id)
    {
        action = StatusAction::DownloadMedia {
            status_id: current.id.clone(),
            sender_jid: current.sender_jid.clone(),
            from_me: current.from_me,
            media: media.clone(),
        };
    }

    if state.story_started_at.is_none() {
        state.story_started_at = Some(Instant::now());
        state.paused_elapsed = None;
    }

    let sender_label = if current.from_me {
        "My Status".to_string()
    } else {
        cache.resolve_sender_name(&current.sender_jid, &current.sender_name)
    };

    // Story Viewer Header + Progress Bars
    let avail = ui.available_rect_before_wrap();
    let stage_bg = match current.kind {
        StatusContentKind::Text { background_argb } => color_from_argb(background_argb),
        _ => Color32::from_rgb(18, 20, 24),
    };
    ui.painter().rect_filled(avail, CornerRadius::ZERO, stage_bg);

    // Keyboard navigation (skip while compose modal is open)
    if !state.show_compose_modal {
        if ui.input(|i| i.key_pressed(egui::Key::ArrowLeft)) && state.active_index > 0 {
            state.active_index -= 1;
            state.story_started_at = Some(Instant::now());
            state.paused_elapsed = None;
            state.stop_video();
        } else if ui.input(|i| i.key_pressed(egui::Key::ArrowRight)) {
            if state.active_index + 1 < items.len() {
                state.active_index += 1;
                state.story_started_at = Some(Instant::now());
                state.paused_elapsed = None;
                state.stop_video();
            } else {
                state.stop_video();
                state.selected_sender = None;
                state.paused_elapsed = None;
                return StatusAction::CloseViewer;
            }
        }
    }

    let media_dl_failed = state.failed_media.contains(&current.id);
    let media_path_opt = current.media.as_ref().and_then(|m| m.local_path.clone());
    let image_decode_failed = matches!(current.kind, StatusContentKind::Image)
        && media_path_opt
            .as_ref()
            .is_some_and(|p| state.failed_paths.contains(p));
    let is_media_loading = match current.kind {
        StatusContentKind::Text { .. } => false,
        StatusContentKind::Image => media_path_opt.is_none() && !media_dl_failed,
        StatusContentKind::Video => {
            if media_path_opt.is_none() && !media_dl_failed {
                true
            } else if let Some((ref vid_id, ref player)) = state.video_player
                && vid_id == &current.id
            {
                let snap = player.snapshot();
                snap.error.is_none() && snap.duration_secs <= 0.1
            } else {
                !media_dl_failed
            }
        }
    };
    let story_paused = state.show_compose_modal
        || !ctx.input(|i| i.focused)
        || ctx.memory(|m| m.focused().is_some())
        || is_media_loading
        || media_dl_failed
        || image_decode_failed;

    let story_duration = match current.kind {
        StatusContentKind::Video => Duration::from_secs(30),
        _ => Duration::from_secs(6),
    };
    let elapsed_frac = match current.kind {
        StatusContentKind::Video => {
            if let Some((ref vid_id, ref player)) = state.video_player
                && vid_id == &current.id
            {
                let snap = player.snapshot();
                if snap.is_ended {
                    if state.active_index + 1 < items.len() {
                        state.active_index += 1;
                        state.story_started_at = Some(Instant::now());
                        state.paused_elapsed = None;
                        state.stop_video();
                    } else {
                        state.stop_video();
                        state.selected_sender = None;
                        state.paused_elapsed = None;
                        return StatusAction::CloseViewer;
                    }
                    1.0
                } else if snap.duration_secs > 0.1 {
                    (snap.position_secs / snap.duration_secs).clamp(0.0, 1.0) as f32
                } else {
                    0.0
                }
            } else {
                0.0
            }
        }
        _ => {
            let e = if story_paused {
                let held = match state.paused_elapsed {
                    Some(d) => d,
                    None => {
                        let d = state
                            .story_started_at
                            .map_or(Duration::ZERO, |t| t.elapsed());
                        state.paused_elapsed = Some(d);
                        d
                    }
                };
                held
            } else {
                if let Some(held) = state.paused_elapsed.take() {
                    state.story_started_at = Instant::now().checked_sub(held);
                }
                ctx.request_repaint_after(Duration::from_millis(33));
                state
                    .story_started_at
                    .map_or(Duration::ZERO, |t| t.elapsed())
            };
            let f = (e.as_secs_f32() / story_duration.as_secs_f32()).clamp(0.0, 1.0);
            if f >= 1.0 && !story_paused {
                if state.active_index + 1 < items.len() {
                    state.active_index += 1;
                    state.story_started_at = Some(Instant::now());
                    state.paused_elapsed = None;
                } else {
                    state.selected_sender = None;
                    state.paused_elapsed = None;
                    return StatusAction::CloseViewer;
                }
            }
            f
        }
    };

    ui.vertical(|ui| {
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            ui.add_space(16.0);
            let bar_total_w = (ui.available_width() - 16.0).max(100.0);
            let n = items.len();
            let gap = 6.0;
            let bar_w = ((bar_total_w - gap * (n.saturating_sub(1) as f32)) / n as f32).max(8.0);
            let (bars_rect, _) = ui.allocate_exact_size(Vec2::new(bar_total_w, 4.0), Sense::hover());
            for i in 0..n {
                let x0 = bars_rect.left() + i as f32 * (bar_w + gap);
                let full_r = Rect::from_min_size(pos2(x0, bars_rect.top()), Vec2::new(bar_w, 3.5));
                ui.painter().rect_filled(
                    full_r,
                    CornerRadius::same(2),
                    Color32::from_rgba_unmultiplied(255, 255, 255, 70),
                );
                let fill_ratio = if i < state.active_index {
                    1.0
                } else if i == state.active_index {
                    elapsed_frac
                } else {
                    0.0
                };
                if fill_ratio > 0.0 {
                    let fill_r = Rect::from_min_size(
                        full_r.min,
                        Vec2::new((bar_w * fill_ratio).clamp(2.0, bar_w), 3.5),
                    );
                    ui.painter()
                        .rect_filled(fill_r, CornerRadius::same(2), Color32::WHITE);
                }
            }
        });

        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.add_space(16.0);
            avatars.paint_avatar(
                ui,
                ctx,
                cmd_tx,
                &current.sender_jid,
                cache.resolved_pn_for(&current.sender_jid),
                &sender_label,
                false,
                36.0,
            );
            ui.vertical(|ui| {
                ui.set_max_width((ui.available_width() - 180.0).max(80.0));
                ui.add(
                    egui::Label::new(
                        RichText::new(&sender_label)
                            .size(14.0)
                            .strong()
                            .color(Color32::WHITE),
                    )
                    .truncate(),
                );
                ui.label(
                    RichText::new(format_timestamp(current.timestamp))
                        .size(11.5)
                        .color(Color32::from_gray(220)),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(16.0);
                if pill_button(
                    ui,
                    "Close",
                    Color32::from_rgba_unmultiplied(0, 0, 0, 110),
                    Color32::WHITE,
                    Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 80)),
                    10,
                    Vec2::new(62.0, 28.0),
                    true,
                )
                .clicked()
                {
                    state.stop_video();
                    state.selected_sender = None;
                    action = StatusAction::CloseViewer;
                }
                if current.from_me {
                    if pill_button(
                        ui,
                        "Delete",
                        Color32::from_rgb(185, 45, 45),
                        Color32::WHITE,
                        Stroke::NONE,
                        10,
                        Vec2::new(66.0, 28.0),
                        true,
                    )
                    .clicked()
                    {
                        state.stop_video();
                        action = StatusAction::Revoke {
                            id: current.id.clone(),
                        };
                    }
                    let (add_r, add_resp) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
                    let add_resp = add_resp
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text("Add another status");
                    ui.painter().circle_filled(
                        add_r.center(),
                        14.0,
                        if add_resp.hovered() {
                            Color32::from_rgba_unmultiplied(255, 255, 255, 56)
                        } else {
                            Color32::from_rgba_unmultiplied(0, 0, 0, 110)
                        },
                    );
                    ui.painter().circle_stroke(
                        add_r.center(),
                        14.0,
                        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 80)),
                    );
                    paint_plus_icon(ui.painter(), add_r.center(), 13.0, Color32::WHITE);
                    if add_resp.clicked() {
                        state.stop_video();
                        action = StatusAction::OpenComposeModal;
                    }
                }
            });
        });

        // Main Story Body + Prev/Next Chevrons
        let body_h = (ui.available_height() - 68.0).max(160.0);
        ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), body_h),
            Layout::left_to_right(Align::Center),
            |ui| {
                // Left nav chevron
                let (prev_r, prev_resp) =
                    ui.allocate_exact_size(Vec2::new(48.0, body_h), Sense::click());
                if state.active_index > 0 {
                    paint_chevron_left(
                        ui.painter(),
                        prev_r.center(),
                        20.0,
                        Color32::from_rgba_unmultiplied(255, 255, 255, 200),
                    );
                    if prev_resp.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                        state.active_index -= 1;
                        state.story_started_at = Some(Instant::now());
                        state.stop_video();
                    }
                }

                // Center Content
                let center_w = (ui.available_width() - 48.0).max(120.0);
                ui.allocate_ui_with_layout(
                    Vec2::new(center_w, body_h),
                    Layout::top_down(Align::Center),
                    |ui| {
                        match &current.kind {
                            StatusContentKind::Text { .. } => {
                                state.stop_video();
                                ui.centered_and_justified(|ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&current.text)
                                                .size(26.0)
                                                .strong()
                                                .color(Color32::WHITE),
                                        )
                                        .wrap(),
                                    );
                                });
                            }
                            StatusContentKind::Image => {
                                state.stop_video();
                                if let Some(ref path) = media_path_opt {
                                    if let Some(tex) = load_status_texture(ctx, state, path) {
                                        let tsz = tex.resolution_vec2();
                                        let scale = (center_w / tsz.x.max(1.0))
                                            .min((body_h - 40.0) / tsz.y.max(1.0))
                                            .min(1.5);
                                        let draw_sz = tsz * scale;
                                        ui.add_space(((body_h - draw_sz.y - 24.0) * 0.5).max(0.0));
                                        ui.image((tex.id(), draw_sz));
                                    } else {
                                        let p_clone = path.clone();
                                        ui.centered_and_justified(|ui| {
                                            ui.vertical_centered(|ui| {
                                                ui.label(
                                                    RichText::new("Unable to decode status photo.")
                                                        .size(14.0)
                                                        .color(Color32::from_gray(235)),
                                                );
                                                ui.add_space(10.0);
                                                if pill_button(
                                                    ui,
                                                    "Retry",
                                                    pal.accent,
                                                    Color32::WHITE,
                                                    Stroke::NONE,
                                                    10,
                                                    Vec2::new(88.0, 30.0),
                                                    true,
                                                )
                                                .clicked()
                                                {
                                                    state.failed_paths.remove(&p_clone);
                                                    state.failed_media.remove(&current.id);
                                                }
                                            });
                                        });
                                    }
                                } else if media_dl_failed {
                                    ui.centered_and_justified(|ui| {
                                        ui.vertical_centered(|ui| {
                                            ui.label(
                                                RichText::new("Failed to download status photo.")
                                                    .size(14.0)
                                                    .color(Color32::from_gray(235)),
                                            );
                                            if let Some(ref media) = current.media
                                                && media.can_download()
                                            {
                                                ui.add_space(10.0);
                                                if pill_button(
                                                    ui,
                                                    "Retry Download",
                                                    pal.accent,
                                                    Color32::WHITE,
                                                    Stroke::NONE,
                                                    10,
                                                    Vec2::new(124.0, 30.0),
                                                    true,
                                                )
                                                .clicked()
                                                {
                                                    state.failed_media.remove(&current.id);
                                                    action = StatusAction::DownloadMedia {
                                                        status_id: current.id.clone(),
                                                        sender_jid: current.sender_jid.clone(),
                                                        from_me: current.from_me,
                                                        media: media.clone(),
                                                    };
                                                }
                                            }
                                        });
                                    });
                                } else {
                                    ui.centered_and_justified(|ui| {
                                        ui.horizontal(|ui| {
                                            ui.spinner();
                                            ui.label(
                                                RichText::new("Downloading photo...")
                                                    .size(14.0)
                                                    .color(Color32::WHITE),
                                            );
                                        });
                                    });
                                }
                            }
                            StatusContentKind::Video => {
                                if let Some(ref path) = media_path_opt {
                                    let needs_open = state
                                        .video_player
                                        .as_ref()
                                        .is_none_or(|(id, _)| id != &current.id);
                                    if needs_open {
                                        state.stop_video();
                                        state.video_player = Some((
                                            current.id.clone(),
                                            VideoPlayerHandle::open(
                                                path.clone(),
                                                true,
                                                false,
                                                false,
                                                ctx.clone(),
                                            ),
                                        ));
                                    }
                                    if let Some((_, ref mut player)) = state.video_player {
                                        let snap = player.snapshot();
                                        if let Some(err) = snap.error {
                                            ui.label(
                                                RichText::new(format!("Video error: {err}"))
                                                    .color(Color32::from_rgb(255, 160, 160)),
                                            );
                                        } else if let Some(tex) = player.poll_texture(ctx) {
                                            let tsz = tex.resolution_vec2();
                                            let scale = (center_w / tsz.x.max(1.0))
                                                .min((body_h - 40.0) / tsz.y.max(1.0))
                                                .min(1.5);
                                            let draw_sz = tsz * scale;
                                            ui.add_space(
                                                ((body_h - draw_sz.y - 24.0) * 0.5).max(0.0),
                                            );
                                            let resp = ui
                                                .image((tex.id(), draw_sz))
                                                .interact(Sense::click());
                                            if resp.clicked() {
                                                player.toggle_play();
                                            }
                                        } else {
                                            ui.centered_and_justified(|ui| {
                                                ui.horizontal(|ui| {
                                                    ui.spinner();
                                                    ui.label(
                                                        RichText::new("Buffering video...")
                                                            .color(Color32::WHITE),
                                                    );
                                                });
                                            });
                                        }
                                    }
                                } else if media_dl_failed {
                                    ui.centered_and_justified(|ui| {
                                        ui.vertical_centered(|ui| {
                                            ui.label(
                                                RichText::new("Failed to download status video.")
                                                    .size(14.0)
                                                    .color(Color32::from_gray(235)),
                                            );
                                            if let Some(ref media) = current.media
                                                && media.can_download()
                                            {
                                                ui.add_space(10.0);
                                                if pill_button(
                                                    ui,
                                                    "Retry Download",
                                                    pal.accent,
                                                    Color32::WHITE,
                                                    Stroke::NONE,
                                                    10,
                                                    Vec2::new(124.0, 30.0),
                                                    true,
                                                )
                                                .clicked()
                                                {
                                                    state.failed_media.remove(&current.id);
                                                    action = StatusAction::DownloadMedia {
                                                        status_id: current.id.clone(),
                                                        sender_jid: current.sender_jid.clone(),
                                                        from_me: current.from_me,
                                                        media: media.clone(),
                                                    };
                                                }
                                            }
                                        });
                                    });
                                } else {
                                    ui.centered_and_justified(|ui| {
                                        ui.horizontal(|ui| {
                                            ui.spinner();
                                            ui.label(
                                                RichText::new("Downloading video...")
                                                    .size(14.0)
                                                    .color(Color32::WHITE),
                                            );
                                        });
                                    });
                                }
                            }
                        }
                    },
                );

                // Right nav chevron
                let (next_r, next_resp) =
                    ui.allocate_exact_size(Vec2::new(48.0, body_h), Sense::click());
                paint_chevron_right(
                    ui.painter(),
                    next_r.center(),
                    20.0,
                    Color32::from_rgba_unmultiplied(255, 255, 255, 200),
                );
                if next_resp.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                    if state.active_index + 1 < items.len() {
                        state.active_index += 1;
                        state.story_started_at = Some(Instant::now());
                        state.stop_video();
                    } else {
                        state.stop_video();
                        state.selected_sender = None;
                        action = StatusAction::CloseViewer;
                    }
                }
            },
        );

        // Optional Caption Footer for Photo/Video status
        if !matches!(current.kind, StatusContentKind::Text { .. }) && !current.text.trim().is_empty()
        {
            ui.vertical_centered(|ui| {
                ui.add(
                    egui::Label::new(RichText::new(&current.text).size(14.5).color(Color32::WHITE))
                        .wrap(),
                );
            });
        }
    });

    action
}

pub fn render_status_compose_modal(
    ctx: &egui::Context,
    pal: &WaPalette,
    state: &mut StatusViewState,
) -> StatusAction {
    let picked_result = state
        .pending_file_pick
        .as_ref()
        .and_then(|slot| slot.try_lock().ok().and_then(|mut guard| guard.take()));
    if let Some(picked) = picked_result {
        if let Some(path) = picked {
            state.compose_media_path = Some(path);
        }
        state.pending_file_pick = None;
    }

    let mut action = StatusAction::None;
    if !state.show_compose_modal {
        return action;
    }

    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        state.show_compose_modal = false;
        return action;
    }

    let screen = ctx.content_rect();
    let scrim_resp = egui::Area::new(ctx.viewport_id().0.with("wa_status_compose_scrim"))
        .order(egui::Order::Middle)
        .fixed_pos(screen.min)
        .interactable(true)
        .show(ctx, |ui| {
            ui.set_min_size(screen.size());
            ui.set_max_size(screen.size());
            ui.painter().rect_filled(
                screen,
                CornerRadius::ZERO,
                Color32::from_rgba_unmultiplied(10, 12, 16, 115),
            );
            ui.interact(
                screen,
                ctx.viewport_id().0.with("wa_status_compose_scrim_hit"),
                Sense::click(),
            )
        })
        .inner;

    let mut open = true;
    let modal_w = (screen.width() - 32.0).clamp(240.0, 420.0);
    let modal_h = (screen.height() - 40.0).clamp(240.0, 320.0);
    let text_id = ctx.viewport_id().0.with("wa_status_compose_text_input");
    egui::Window::new("New Status Update")
        .order(egui::Order::Foreground)
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
        .fixed_size(Vec2::new(modal_w, modal_h))
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = 10.0;
            if let Some(ref media_path) = state.compose_media_path.clone() {
                ui.label(
                    RichText::new(format!(
                        "Selected media: {}",
                        media_path
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("file")
                    ))
                    .strong()
                    .color(pal.text_primary),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut state.compose_caption)
                        .hint_text("Optional caption...")
                        .desired_width(f32::INFINITY),
                );
                ui.horizontal(|ui| {
                    if pill_button(
                        ui,
                        "Switch to Text",
                        pal.bg_elevated,
                        pal.text_primary,
                        Stroke::new(1.0, pal.border_interactive),
                        8,
                        Vec2::new(118.0, 30.0),
                        true,
                    )
                    .clicked()
                    {
                        state.compose_media_path = None;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if pill_button(
                            ui,
                            "Post Status",
                            pal.accent,
                            Color32::WHITE,
                            Stroke::NONE,
                            8,
                            Vec2::new(104.0, 30.0),
                            true,
                        )
                        .clicked()
                        {
                            let cap = (!state.compose_caption.trim().is_empty())
                                .then(|| state.compose_caption.trim().to_string());
                            action = StatusAction::PostMedia {
                                path: media_path.clone(),
                                caption: cap,
                            };
                            state.compose_media_path = None;
                            state.compose_caption.clear();
                            state.show_compose_modal = false;
                        }
                    });
                });
            } else {
                let bg_argb = STATUS_BG_PALETTE[state.compose_bg_idx % STATUS_BG_PALETTE.len()];
                egui::Frame::new()
                    .fill(color_from_argb(bg_argb))
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(egui::Margin::same(14))
                    .show(ui, |ui| {
                        let te = ui.add(
                            egui::TextEdit::multiline(&mut state.compose_text)
                                .id(text_id)
                                .desired_rows(5)
                                .desired_width(f32::INFINITY)
                                .frame(egui::Frame::NONE)
                                .text_color(Color32::WHITE)
                                .hint_text(
                                    RichText::new("Type a status...")
                                        .color(Color32::from_rgba_unmultiplied(255, 255, 255, 225)),
                                ),
                        );
                        if state.compose_focus_requested {
                            te.request_focus();
                            state.compose_focus_requested = false;
                        }
                    });

                ui.horizontal(|ui| {
                    ui.label(RichText::new("Color:").size(12.0).color(pal.text_muted));
                    for (idx, &argb) in STATUS_BG_PALETTE.iter().enumerate() {
                        let (r, resp) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::click());
                        ui.painter()
                            .circle_filled(r.center(), 9.0, color_from_argb(argb));
                        if idx == state.compose_bg_idx {
                            ui.painter()
                                .circle_stroke(r.center(), 11.0, Stroke::new(1.8, pal.text_primary));
                        }
                        if resp.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                            state.compose_bg_idx = idx;
                        }
                    }
                });

                ui.horizontal(|ui| {
                    let picking = state.pending_file_pick.is_some();
                    if pill_button(
                        ui,
                        if picking {
                            "Choosing file..."
                        } else {
                            "Photo / Video..."
                        },
                        pal.bg_elevated,
                        pal.text_primary,
                        Stroke::new(1.0, pal.border_interactive),
                        8,
                        Vec2::new(124.0, 30.0),
                        !picking,
                    )
                    .clicked()
                        && !picking
                    {
                        let slot = Arc::new(Mutex::new(None));
                        state.pending_file_pick = Some(Arc::clone(&slot));
                        let rep_ctx = ctx.clone();
                        let _ = std::thread::Builder::new()
                            .name("wa-status-pick".to_string())
                            .spawn(move || {
                                let picked = rfd::FileDialog::new()
                                    .add_filter(
                                        "Media",
                                        &["jpg", "jpeg", "png", "webp", "mp4", "mov", "mkv"],
                                    )
                                    .pick_file();
                                if let Ok(mut guard) = slot.lock() {
                                    *guard = Some(picked);
                                }
                                rep_ctx.request_repaint();
                            });
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let can_post = !state.compose_text.trim().is_empty();
                        if pill_button(
                            ui,
                            "Post Status",
                            if can_post { pal.accent } else { pal.bg_elevated },
                            if can_post { Color32::WHITE } else { pal.text_muted },
                            if can_post {
                                Stroke::NONE
                            } else {
                                Stroke::new(1.0, pal.divider)
                            },
                            8,
                            Vec2::new(104.0, 30.0),
                            can_post,
                        )
                        .clicked()
                            && can_post
                        {
                            action = StatusAction::PostText {
                                text: state.compose_text.trim().to_string(),
                                bg_argb,
                            };
                            state.compose_text.clear();
                            state.show_compose_modal = false;
                        }
                    });
                });
            }
        });
    if !open || scrim_resp.clicked() {
        state.show_compose_modal = false;
    }
    action
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn my_status_card_plus_badge_adds_and_row_views_when_updates_exist() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let own_jid = "6281111000011@s.whatsapp.net".to_string();
        cache.own_jid = own_jid.clone();

        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(320.0, 480.0));

        let run_pass = |cache: &UiCache,
                        avatars: &mut AvatarCache,
                        events: Vec<egui::Event>|
         -> (StatusAction, Vec<egui::epaint::Shape>) {
            let mut got = StatusAction::None;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    egui::Panel::left("test_status_sb")
                        .resizable(false)
                        .exact_size(320.0)
                        .show(ui, |ui| {
                            got = render_status_sidebar(
                                ui,
                                &c,
                                &pal,
                                cache,
                                avatars,
                                "",
                                None,
                                300.0,
                                440.0,
                                &cmd_tx,
                            );
                        });
                },
            );
            out.textures_delta.clear();
            let mut flat = Vec::new();
            fn push_shapes<'a>(s: &'a egui::epaint::Shape, acc: &mut Vec<&'a egui::epaint::Shape>) {
                match s {
                    egui::epaint::Shape::Vec(v) => {
                        for x in v {
                            push_shapes(x, acc);
                        }
                    }
                    other => acc.push(other),
                }
            }
            for cl in &out.shapes {
                push_shapes(&cl.shape, &mut flat);
            }
            (got, flat.into_iter().cloned().collect())
        };

        let click = |cache: &UiCache, avatars: &mut AvatarCache, pt: egui::Pos2| -> StatusAction {
            let _ = run_pass(
                cache,
                avatars,
                vec![
                    egui::Event::PointerMoved(pt),
                    egui::Event::PointerButton {
                        pos: pt,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
            run_pass(
                cache,
                avatars,
                vec![
                    egui::Event::PointerMoved(pt),
                    egui::Event::PointerButton {
                        pos: pt,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            )
            .0
        };

        // Case 1: no own updates yet -> '+ New' pill must be gone, clicking row opens compose modal
        let (_, shapes_empty) = run_pass(&cache, &mut avatars, vec![]);
        let has_plus_new_text = shapes_empty.iter().any(|s| match s {
            egui::epaint::Shape::Text(t) => t.galley.text().contains("+ New"),
            _ => false,
        });
        assert!(!has_plus_new_text, "'+ New' button must be removed");
        let my_status_pos = shapes_empty
            .iter()
            .find_map(|s| match s {
                egui::epaint::Shape::Text(t) if t.galley.text() == "My Status" => {
                    Some(t.pos + Vec2::new(20.0, 8.0))
                }
                _ => None,
            })
            .expect("My Status label must render");
        assert!(
            matches!(click(&cache, &mut avatars, my_status_pos), StatusAction::OpenComposeModal),
            "Clicking My Status row with no updates must open compose modal"
        );

        // Case 2: own updates exist -> '+' circle opens compose, row opens SelectSender(own_jid)
        cache.statuses.push(StatusUpdateItem {
            id: "st_own_1".to_string(),
            sender_jid: own_jid.clone(),
            sender_name: "Me".to_string(),
            from_me: true,
            timestamp: 1700000000,
            kind: StatusContentKind::Text {
                background_argb: 0xFF1E6E4F,
            },
            text: "Hello story".to_string(),
            media: None,
            viewed: true,
        });

        let (_, shapes_with) = run_pass(&cache, &mut avatars, vec![]);
        let plus_badge_pos = shapes_with
            .iter()
            .find_map(|s| match s {
                egui::epaint::Shape::Circle(c)
                    if (c.radius - 8.0).abs() < 0.2 && c.fill == pal.accent =>
                {
                    Some(c.center)
                }
                _ => None,
            })
            .expect("Circular '+' badge on profile avatar must render");

        assert!(
            matches!(click(&cache, &mut avatars, plus_badge_pos), StatusAction::OpenComposeModal),
            "Clicking '+' badge on avatar must always open compose modal even when stories exist"
        );
        match click(&cache, &mut avatars, my_status_pos) {
            StatusAction::SelectSender(s) => assert_eq!(s, own_jid),
            other => panic!("Expected SelectSender(own_jid) when clicking row text, got {:?}", std::mem::discriminant(&other)),
        }
    }

    #[test]
    fn status_empty_state_centers_mascot_text_and_cta_button() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let cache = UiCache::default();
        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = StatusViewState::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(720.0, 600.0));
        let mut pane_rect = Rect::NOTHING;

        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                let resp = egui::CentralPanel::default().show(ui, |ui| {
                    let _ = render_status_viewer(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &mut avatars,
                        &mut state,
                        &cmd_tx,
                    );
                });
                pane_rect = resp.response.rect;
            },
        );
        out.textures_delta.clear();

        fn push_shapes<'a>(s: &'a egui::epaint::Shape, acc: &mut Vec<&'a egui::epaint::Shape>) {
            match s {
                egui::epaint::Shape::Vec(v) => {
                    for x in v {
                        push_shapes(x, acc);
                    }
                }
                other => acc.push(other),
            }
        }
        let mut flat = Vec::new();
        for cl in &out.shapes {
            push_shapes(&cl.shape, &mut flat);
        }
        let find_text = |needle: &str| -> Rect {
            flat.iter()
                .find_map(|s| match s {
                    egui::epaint::Shape::Text(t) if t.galley.text() == needle => {
                        Some(t.galley.rect.translate(t.pos.to_vec2()))
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("Missing status empty state text: {needle}"))
        };

        let title_r = find_text("Select a status update to view");
        let sub_r = find_text("Photos, videos, and text stories disappear after 24 hours.");
        let btn_r = find_text("Post My Status");
        let has_mascot = flat
            .iter()
            .any(|s| matches!(s, egui::epaint::Shape::Mesh(_)));
        assert!(has_mascot, "Status empty state must render the mascot mesh");
        for (label, r) in [("title", title_r), ("subtitle", sub_r), ("button", btn_r)] {
            assert!(
                (r.center().x - pane_rect.center().x).abs() <= 2.0,
                "Status empty state {label} must be horizontally centered ({} vs {})",
                r.center().x,
                pane_rect.center().x
            );
        }
        assert!(
            title_r.center().y > pane_rect.center().y - 40.0
                && btn_r.bottom() < pane_rect.bottom() - 40.0,
            "Status empty block must be vertically centered in pane ({:?} / {:?} inside {:?})",
            title_r,
            btn_r,
            pane_rect
        );
    }
}

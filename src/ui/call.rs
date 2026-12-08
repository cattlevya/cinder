use crate::audio::read_atomic_f32;
use crate::cache::UiCache;
use crate::model::UiCommand;
use crate::prefs::MascotStyle;
use crate::ui::avatars::AvatarCache;
use crate::ui::chat::compute_cover_uv;
use crate::ui::icons::{
    lerp_color, paint_chevron_down, paint_chevron_up, paint_mic_icon, paint_phone_hangup_icon,
    paint_phone_icon, paint_video_camera_icon,
};
use crate::ui::mascot::{CatAnimOpts, CatPose, paint_interactive_mascot, paint_voice_bars};
use crate::ui::theme::WaPalette;
use egui::{
    Align, Color32, ColorImage, CornerRadius, CursorIcon, Layout, Pos2, Rect, RichText, Sense,
    Stroke, TextureHandle, TextureOptions, UiBuilder, Vec2, pos2,
};
use std::collections::HashMap;
use std::sync::atomic::AtomicU32;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallPhaseUi {
    IncomingRinging,
    Dialing,
    Connected,
}

#[derive(Debug, Clone)]
pub struct ActiveCallUi {
    pub call_id: String,
    pub peer_jid: String,
    pub peer_name: String,
    pub is_video: bool,
    pub is_group: bool,
    pub phase: CallPhaseUi,
    pub outgoing: bool,
    pub muted: bool,
    pub camera_enabled: bool,
    pub minimized: bool,
    pub has_mic: bool,
    pub has_speaker: bool,
    pub has_camera: bool,
    pub participants: Vec<String>,
    pub started_at: Instant,
    pub connected_at: Option<Instant>,
    pub mic_level: Option<Arc<AtomicU32>>,
    pub remote_level: Option<Arc<AtomicU32>>,
    pub local_video: Option<Arc<Mutex<Option<ColorImage>>>>,
    pub remote_videos: Option<Arc<Mutex<HashMap<String, ColorImage>>>>,
}

#[derive(Default)]
pub struct CallOverlayState {
    pub active: Option<ActiveCallUi>,
    pub local_tex: Option<TextureHandle>,
    pub remote_tex: HashMap<String, TextureHandle>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallUiAction {
    None,
    Accept {
        call_id: String,
        with_video: bool,
    },
    Reject(String),
    End,
    ToggleMute(bool),
    ToggleCamera(bool),
}

pub fn format_call_elapsed(secs: u64) -> String {
    let mins = secs / 60;
    let rem = secs % 60;
    format!("{mins:02}:{rem:02}")
}

#[allow(clippy::too_many_arguments)]
fn call_action_pill(
    ui: &mut egui::Ui,
    label: &str,
    bg: Color32,
    fg: Color32,
    stroke: Stroke,
    size: Vec2,
    enabled: bool,
    paint_ic: impl FnOnce(&egui::Painter, Pos2, Color32),
) -> egui::Response {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, mut resp) = ui.allocate_exact_size(size, sense);
    resp = resp.on_hover_cursor(if enabled {
        CursorIcon::PointingHand
    } else {
        CursorIcon::NotAllowed
    });
    let hov_t = ui
        .ctx()
        .animate_bool_responsive(resp.id.with("hov"), enabled && resp.hovered());
    let fill = if enabled {
        lerp_color(bg, bg.linear_multiply(0.90), hov_t)
    } else {
        bg.linear_multiply(0.70)
    };
    let draw_fg = if enabled { fg } else { fg.linear_multiply(0.65) };
    ui.painter().rect_filled(rect, CornerRadius::same(10), fill);
    if stroke.width > 0.0 {
        ui.painter()
            .rect_stroke(rect, CornerRadius::same(10), stroke, egui::StrokeKind::Inside);
    }
    let font = egui::FontId::proportional(12.5);
    let galley = ui.painter().layout_no_wrap(label.to_string(), font, draw_fg);
    let content_w = 14.0 + 7.0 + galley.size().x;
    let start_x = rect.center().x - content_w * 0.5;
    paint_ic(ui.painter(), pos2(start_x + 7.0, rect.center().y), draw_fg);
    ui.painter().galley(
        pos2(start_x + 21.0, rect.center().y - galley.size().y * 0.5),
        galley,
        draw_fg,
    );
    resp
}

#[allow(clippy::too_many_arguments)]
pub fn render_call_overlay(
    ctx: &egui::Context,
    pal: &WaPalette,
    cache: &UiCache,
    avatars: &mut AvatarCache,
    cmd_tx: &UnboundedSender<UiCommand>,
    state: &mut CallOverlayState,
    top_offset: f32,
) -> (CallUiAction, Option<Rect>) {
    let call_vis_t = ctx.animate_bool_with_time_and_easing(
        ctx.viewport_id().0.with("wa_call_overlay_vis"),
        state.active.is_some(),
        0.20,
        egui::emath::easing::cubic_out,
    );
    let Some(call) = state.active.as_mut() else {
        return (CallUiAction::None, None);
    };
    let call_anchor_y = (top_offset - 10.0 * (1.0 - call_vis_t)).max(4.0);

    let mut action = CallUiAction::None;
    let screen = ctx.content_rect();
    let dark = pal.bg_surface.r() < 128;
    let card_bg = if dark { pal.bg_sidebar } else { Color32::WHITE };
    let shadow = egui::epaint::Shadow {
        offset: [0, 6],
        blur: 18,
        spread: 0,
        color: Color32::from_rgba_unmultiplied(0, 0, 0, if dark { 85 } else { 28 }),
    };

    let mic_lvl = call.mic_level.as_deref().map(read_atomic_f32).unwrap_or(0.0);
    let rem_lvl = call
        .remote_level
        .as_deref()
        .map(read_atomic_f32)
        .unwrap_or(0.0);
    let voice_lvl = if call.muted {
        rem_lvl
    } else {
        mic_lvl.max(rem_lvl)
    };

    if call.minimized && call.phase != CallPhaseUi::IncomingRinging {
        let pill_w = (screen.width() - 28.0).clamp(240.0, 336.0);
        let inner_w = (pill_w - 24.0).max(196.0);
        let area_resp = egui::Area::new(ctx.viewport_id().0.with("wa_call_pill"))
            .order(egui::Order::Foreground)
            .interactable(true)
            .anchor(egui::Align2::RIGHT_TOP, Vec2::new(-14.0, call_anchor_y))
            .show(ctx, |ui| {
                ui.multiply_opacity(call_vis_t.clamp(0.10, 1.0));
                ui.set_min_width(pill_w);
                ui.set_max_width(pill_w);
                egui::Frame::new()
                    .fill(card_bg)
                    .stroke(Stroke::new(1.0, pal.divider))
                    .corner_radius(CornerRadius::same(12))
                    .shadow(shadow)
                    .inner_margin(egui::Margin::symmetric(12, 9))
                    .show(ui, |ui| {
                        ui.allocate_ui_with_layout(
                            Vec2::new(inner_w, 30.0),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                ui.spacing_mut().item_spacing.x = 7.0;
                                let dot_col = match call.phase {
                                    CallPhaseUi::Connected => pal.online_dot,
                                    _ => pal.warning,
                                };
                                let (dot_r, _) =
                                    ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                                ui.painter().circle_filled(dot_r.center(), 4.0, dot_col);

                                let sub_timer = match call.phase {
                                    CallPhaseUi::Dialing => format!(
                                        "Calling... ({})",
                                        format_call_elapsed(call.started_at.elapsed().as_secs())
                                    ),
                                    CallPhaseUi::Connected => format_call_elapsed(
                                        call.connected_at
                                            .map(|t| t.elapsed().as_secs())
                                            .unwrap_or(0),
                                    ),
                                    CallPhaseUi::IncomingRinging => "Ringing".to_string(),
                                };
                                let label_w = (inner_w - 134.0).max(60.0);
                                ui.vertical(|ui| {
                                    ui.set_min_width(label_w);
                                    ui.set_max_width(label_w);
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&call.peer_name)
                                                .strong()
                                                .size(12.5)
                                                .color(pal.text_primary),
                                        )
                                        .truncate()
                                        .selectable(false),
                                    );
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(sub_timer)
                                                .size(11.0)
                                                .color(pal.text_muted),
                                        )
                                        .truncate()
                                        .selectable(false),
                                    );
                                });

                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    let (end_r, end_resp) =
                                        ui.allocate_exact_size(Vec2::splat(26.0), Sense::click());
                                    let end_resp = end_resp
                                        .on_hover_cursor(CursorIcon::PointingHand)
                                        .on_hover_text("End call");
                                    ui.painter().circle_filled(
                                        end_r.center(),
                                        13.0,
                                        pal.danger_fill,
                                    );
                                    paint_phone_hangup_icon(
                                        ui.painter(),
                                        end_r.center(),
                                        12.0,
                                        Color32::WHITE,
                                    );
                                    if end_resp.clicked() {
                                        action = CallUiAction::End;
                                    }

                                    let (exp_r, exp_resp) =
                                        ui.allocate_exact_size(Vec2::splat(26.0), Sense::click());
                                    let exp_resp = exp_resp
                                        .on_hover_cursor(CursorIcon::PointingHand)
                                        .on_hover_text("Expand call window");
                                    ui.painter().circle_filled(
                                        exp_r.center(),
                                        13.0,
                                        if exp_resp.hovered() {
                                            pal.bg_hover
                                        } else {
                                            pal.bg_elevated
                                        },
                                    );
                                    paint_chevron_down(
                                        ui.painter(),
                                        exp_r.center(),
                                        11.0,
                                        pal.text_primary,
                                    );
                                    if exp_resp.clicked() {
                                        call.minimized = false;
                                    }

                                    let (m_r, m_resp) =
                                        ui.allocate_exact_size(Vec2::splat(26.0), Sense::click());
                                    let m_resp = m_resp
                                        .on_hover_cursor(CursorIcon::PointingHand)
                                        .on_hover_text(if call.muted {
                                            "Unmute microphone"
                                        } else {
                                            "Mute microphone"
                                        });
                                    ui.painter().circle_filled(
                                        m_r.center(),
                                        13.0,
                                        if call.muted {
                                            pal.accent
                                        } else if m_resp.hovered() {
                                            pal.bg_hover
                                        } else {
                                            pal.bg_elevated
                                        },
                                    );
                                    paint_mic_icon(
                                        ui.painter(),
                                        m_r.center(),
                                        12.0,
                                        if call.muted {
                                            Color32::WHITE
                                        } else {
                                            pal.text_primary
                                        },
                                        call.muted,
                                    );
                                    if m_resp.clicked() {
                                        call.muted = !call.muted;
                                        action = CallUiAction::ToggleMute(call.muted);
                                    }
                                });
                            },
                        );
                    });
            });
        ctx.request_repaint_after(Duration::from_millis(500));
        return (action, Some(area_resp.response.rect));
    }

    // Expanded floating call card (zero layout shift on main workspace)
    let is_video_stage = call.is_video && call.phase != CallPhaseUi::IncomingRinging;
    let card_w = if is_video_stage {
        (screen.width() - 28.0).clamp(280.0, 440.0)
    } else {
        (screen.width() - 28.0).clamp(240.0, 316.0)
    };
    let inner_w = (card_w - 32.0).max(200.0);

    if is_video_stage {
        if let Some(ref lv_lock) = call.local_video
            && let Ok(mut g) = lv_lock.lock()
            && let Some(img) = g.take()
        {
            if let Some(tex) = state.local_tex.as_mut() {
                tex.set(img, TextureOptions::LINEAR);
            } else {
                state.local_tex = Some(ctx.load_texture(
                    "wa_call_local_vid",
                    img,
                    TextureOptions::LINEAR,
                ));
            }
        }
        if let Some(ref rv_lock) = call.remote_videos
            && let Ok(mut g) = rv_lock.lock()
        {
            let drained: Vec<(String, ColorImage)> = g.drain().collect();
            for (k, img) in drained {
                if let Some(tex) = state.remote_tex.get_mut(&k) {
                    tex.set(img, TextureOptions::LINEAR);
                } else {
                    let th = ctx.load_texture(
                        format!("wa_call_rem_vid_{k}"),
                        img,
                        TextureOptions::LINEAR,
                    );
                    state.remote_tex.insert(k, th);
                }
            }
        }
        if !call.participants.is_empty() {
            state
                .remote_tex
                .retain(|k, _| call.participants.iter().any(|p| p == k));
        }
        while state.remote_tex.len() > 16 {
            let Some(k) = state.remote_tex.keys().next().cloned() else {
                break;
            };
            state.remote_tex.remove(&k);
        }
    }

    let area_resp = egui::Area::new(ctx.viewport_id().0.with("wa_call_card"))
        .order(egui::Order::Foreground)
        .interactable(true)
        .anchor(egui::Align2::RIGHT_TOP, Vec2::new(-14.0, call_anchor_y))
        .show(ctx, |ui| {
            ui.multiply_opacity(call_vis_t.clamp(0.10, 1.0));
            ui.set_min_width(card_w);
            ui.set_max_width(card_w);
            egui::Frame::new()
                .fill(card_bg)
                .stroke(Stroke::new(1.0, pal.divider))
                .corner_radius(CornerRadius::same(16))
                .shadow(shadow)
                .inner_margin(egui::Margin::symmetric(16, 14))
                .show(ui, |ui| {
                    ui.vertical(|ui| {
                        ui.set_min_width(inner_w);
                        ui.set_max_width(inner_w);

                        // Top status bar
                        ui.allocate_ui_with_layout(
                            Vec2::new(inner_w, 22.0),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                let status_str = match call.phase {
                                    CallPhaseUi::IncomingRinging => match (call.is_group, call.is_video) {
                                        (true, true) => "Incoming group video call".to_string(),
                                        (true, false) => "Incoming group voice call".to_string(),
                                        (false, true) => "Incoming video call".to_string(),
                                        (false, false) => "Incoming voice call".to_string(),
                                    },
                                    CallPhaseUi::Dialing => format!(
                                        "Calling... ({})",
                                        format_call_elapsed(call.started_at.elapsed().as_secs())
                                    ),
                                    CallPhaseUi::Connected => {
                                        let kind_lbl = if call.is_video {
                                            if call.is_group {
                                                "Group video"
                                            } else {
                                                "Video call"
                                            }
                                        } else if call.is_group {
                                            "Group call"
                                        } else {
                                            "Voice call"
                                        };
                                        format!(
                                            "{kind_lbl} · {}",
                                            format_call_elapsed(
                                                call.connected_at
                                                    .map(|t| t.elapsed().as_secs())
                                                    .unwrap_or(0)
                                            )
                                        )
                                    }
                                };
                                let dot_col = match call.phase {
                                    CallPhaseUi::Connected => pal.online_dot,
                                    _ => pal.warning,
                                };
                                let (dot_r, _) =
                                    ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                                ui.painter().circle_filled(dot_r.center(), 4.0, dot_col);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(status_str)
                                            .size(12.0)
                                            .color(pal.text_muted),
                                    )
                                    .truncate()
                                    .selectable(false),
                                );

                                if call.phase != CallPhaseUi::IncomingRinging {
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        let (min_r, min_resp) = ui.allocate_exact_size(
                                            Vec2::splat(22.0),
                                            Sense::click(),
                                        );
                                        let min_resp = min_resp
                                            .on_hover_cursor(CursorIcon::PointingHand)
                                            .on_hover_text("Minimize call card");
                                        if min_resp.hovered() {
                                            ui.painter().circle_filled(
                                                min_r.center(),
                                                11.0,
                                                pal.bg_hover,
                                            );
                                        }
                                        paint_chevron_up(
                                            ui.painter(),
                                            min_r.center(),
                                            10.0,
                                            pal.text_muted,
                                        );
                                        if min_resp.clicked() {
                                            call.minimized = true;
                                        }
                                    });
                                }
                            },
                        );

                        ui.add_space(6.0);

                        let mascot_style = cache.prefs.mascot_style;
                        if is_video_stage {
                            let stage_h = if state.remote_tex.len() > 1 { 236.0 } else { 210.0 };
                            let (stage_rect, _) = ui.allocate_exact_size(
                                Vec2::new(inner_w, stage_h),
                                Sense::hover(),
                            );
                            ui.painter().rect_filled(
                                stage_rect,
                                CornerRadius::same(12),
                                Color32::from_rgb(18, 22, 28),
                            );
                            if state.remote_tex.is_empty() {
                                let wait_lbl = if !call.has_camera {
                                    "Waiting for remote video (receive-only: no camera detected)"
                                } else if call.phase == CallPhaseUi::Dialing {
                                    "Connecting video..."
                                } else {
                                    "Waiting for participant video..."
                                };
                                let wait_box = stage_rect.shrink2(Vec2::new(14.0, 10.0));
                                let mut wait_ui = ui.new_child(UiBuilder::new().max_rect(wait_box));
                                wait_ui.centered_and_justified(|ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(wait_lbl)
                                                .size(12.0)
                                                .color(Color32::from_gray(205)),
                                        )
                                        .wrap(),
                                    );
                                });
                            } else {
                                let mut keys: Vec<String> = state.remote_tex.keys().cloned().collect();
                                keys.sort();
                                let n = keys.len();
                                let cols = if n <= 1 { 1 } else { 2 };
                                let rows = n.div_ceil(cols);
                                let tile_w = stage_rect.width() / cols as f32;
                                let tile_h = stage_rect.height() / rows as f32;
                                for (ti, k) in keys.iter().enumerate() {
                                    if let Some(tex) = state.remote_tex.get(k) {
                                        let r = ti / cols;
                                        let c = ti % cols;
                                        let cell = Rect::from_min_size(
                                            pos2(
                                                stage_rect.left() + c as f32 * tile_w + 2.0,
                                                stage_rect.top() + r as f32 * tile_h + 2.0,
                                            ),
                                            Vec2::new((tile_w - 4.0).max(20.0), (tile_h - 4.0).max(20.0)),
                                        );
                                        let uv = compute_cover_uv(tex.resolution_vec2(), cell.size());
                                        egui::Image::new((tex.id(), cell.size()))
                                            .uv(uv)
                                            .corner_radius(CornerRadius::same(10))
                                            .paint_at(ui, cell);
                                    }
                                }
                            }
                            if call.camera_enabled
                                && let Some(ref ltex) = state.local_tex
                            {
                                let pip_size = Vec2::new(88.0, 62.0);
                                let pip_rect = Rect::from_min_size(
                                    pos2(
                                        stage_rect.right() - pip_size.x - 8.0,
                                        stage_rect.bottom() - pip_size.y - 8.0,
                                    ),
                                    pip_size,
                                );
                                ui.painter().rect_filled(
                                    pip_rect,
                                    CornerRadius::same(10),
                                    Color32::BLACK,
                                );
                                let pip_inner = pip_rect.shrink(1.5);
                                let uv = compute_cover_uv(ltex.resolution_vec2(), pip_inner.size());
                                egui::Image::new((ltex.id(), pip_inner.size()))
                                    .uv(uv)
                                    .corner_radius(CornerRadius::same(9))
                                    .paint_at(ui, pip_inner);
                                ui.painter().rect_stroke(
                                    pip_rect,
                                    CornerRadius::same(10),
                                    Stroke::new(1.2, Color32::from_rgba_unmultiplied(255, 255, 255, 160)),
                                    egui::StrokeKind::Inside,
                                );
                            }
                            ui.add_space(10.0);
                        } else if mascot_style != MascotStyle::Off {
                            // Interactive Charcoal Mascot Stage
                            let (stage_rect, _) = ui.allocate_exact_size(
                                Vec2::new(inner_w, 114.0),
                                Sense::hover(),
                            );
                            ui.painter().rect_filled(
                                stage_rect,
                                CornerRadius::same(12),
                                pal.bg_surface,
                            );
                            ui.painter().rect_stroke(
                                stage_rect,
                                CornerRadius::same(12),
                                Stroke::new(1.0, pal.divider),
                                egui::StrokeKind::Inside,
                            );

                            let cat_pose = match call.phase {
                                CallPhaseUi::IncomingRinging => CatPose::StartledJump,
                                CallPhaseUi::Dialing => CatPose::ChillLounge,
                                CallPhaseUi::Connected if call.muted => CatPose::ChillLounge,
                                CallPhaseUi::Connected => CatPose::GuitarJam,
                            };
                            let cat_rect = Rect::from_center_size(
                                pos2(stage_rect.center().x, stage_rect.center().y - 4.0),
                                Vec2::splat(96.0),
                            );
                            paint_interactive_mascot(
                                ui,
                                cat_rect,
                                pal,
                                mascot_style,
                                cat_pose,
                                ("wa_call_mascot", &call.call_id),
                                CatAnimOpts {
                                    audio_level: if call.phase == CallPhaseUi::Connected {
                                        voice_lvl
                                    } else {
                                        0.0
                                    },
                                    ringing: call.phase == CallPhaseUi::IncomingRinging,
                                    startled_pulse: false,
                                    interactive: true,
                                    hover_tip: Some(if mascot_style == MascotStyle::Skull {
                                        "Rattle skull"
                                    } else {
                                        "Poke cat"
                                    }),
                                },
                            );

                            if call.phase == CallPhaseUi::Connected {
                                paint_voice_bars(
                                    ui.painter(),
                                    pos2(stage_rect.center().x, stage_rect.bottom() - 12.0),
                                    voice_lvl,
                                    call.muted,
                                    pal,
                                );
                            }

                            ui.add_space(10.0);
                        } else {
                            ui.add_space(4.0);
                        }

                        // Peer identity row
                        let av_size = if mascot_style == MascotStyle::Off {
                            40.0
                        } else {
                            36.0
                        };
                        let bars_reserve = if mascot_style == MascotStyle::Off
                            && call.phase == CallPhaseUi::Connected
                        {
                            42.0
                        } else {
                            0.0
                        };
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 10.0;
                            let (av_rect, _) =
                                ui.allocate_exact_size(Vec2::splat(av_size), Sense::hover());
                            let mut av_ui = ui.new_child(UiBuilder::new().max_rect(av_rect));
                            avatars.paint_avatar(
                                &mut av_ui,
                                ctx,
                                cmd_tx,
                                &call.peer_jid,
                                cache.resolved_pn_for(&call.peer_jid),
                                &call.peer_name,
                                false,
                                av_size,
                            );

                            let text_w = (inner_w - av_size - 10.0 - bars_reserve).max(90.0);
                            ui.vertical(|ui| {
                                ui.set_min_width(text_w);
                                ui.set_max_width(text_w);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&call.peer_name)
                                            .strong()
                                            .size(14.0)
                                            .color(pal.text_primary),
                                    )
                                    .truncate()
                                    .selectable(false),
                                );
                                let hint = match call.phase {
                                    CallPhaseUi::IncomingRinging if call.is_video => {
                                        "Answer with video or audio only"
                                    }
                                    CallPhaseUi::IncomingRinging if call.is_group => {
                                        "WhatsApp group voice call"
                                    }
                                    CallPhaseUi::IncomingRinging => "WhatsApp voice call",
                                    CallPhaseUi::Dialing => "Ringing peer device...",
                                    CallPhaseUi::Connected if !call.has_mic && !call.has_speaker => {
                                        "No microphone or speaker detected"
                                    }
                                    CallPhaseUi::Connected if !call.has_mic => {
                                        "Listen-only (no microphone detected)"
                                    }
                                    CallPhaseUi::Connected if !call.has_speaker => {
                                        "No speaker output detected"
                                    }
                                    CallPhaseUi::Connected if call.is_group && !call.participants.is_empty() => {
                                        "Group call active"
                                    }
                                    CallPhaseUi::Connected if call.muted => "Microphone muted",
                                    CallPhaseUi::Connected => "Audio connected",
                                };
                                let hint_text = if call.is_group && !call.participants.is_empty() {
                                    format!("{} ({} in call)", hint, call.participants.len())
                                } else {
                                    hint.to_string()
                                };
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(hint_text).size(11.5).color(pal.text_muted),
                                    )
                                    .truncate()
                                    .selectable(false),
                                );
                            });

                            if bars_reserve > 0.0 {
                                let (bars_r, _) = ui.allocate_exact_size(
                                    Vec2::new(34.0, av_size),
                                    Sense::hover(),
                                );
                                paint_voice_bars(
                                    ui.painter(),
                                    bars_r.center(),
                                    voice_lvl,
                                    call.muted,
                                    pal,
                                );
                            }
                        });

                        ui.add_space(12.0);

                        // Call controls row (>= 36px high targets)
                        let half_w = ((inner_w - 8.0) * 0.5).floor();
                        let third_w = ((inner_w - 14.0) / 3.0).floor();
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 7.0;
                            if call.phase == CallPhaseUi::IncomingRinging {
                                if call.is_video {
                                    if call_action_pill(
                                        ui,
                                        "Video",
                                        pal.success_fill,
                                        Color32::WHITE,
                                        Stroke::NONE,
                                        Vec2::new(third_w, 36.0),
                                        true,
                                        |p, c, fg| paint_video_camera_icon(p, c, 13.0, fg, false),
                                    )
                                    .clicked()
                                    {
                                        action = CallUiAction::Accept {
                                            call_id: call.call_id.clone(),
                                            with_video: true,
                                        };
                                    }
                                    if call_action_pill(
                                        ui,
                                        "Audio",
                                        pal.accent,
                                        Color32::WHITE,
                                        Stroke::NONE,
                                        Vec2::new(third_w, 36.0),
                                        true,
                                        |p, c, fg| paint_phone_icon(p, c, 12.5, fg),
                                    )
                                    .clicked()
                                    {
                                        action = CallUiAction::Accept {
                                            call_id: call.call_id.clone(),
                                            with_video: false,
                                        };
                                    }
                                    if call_action_pill(
                                        ui,
                                        "Decline",
                                        pal.danger_fill,
                                        Color32::WHITE,
                                        Stroke::NONE,
                                        Vec2::new(third_w, 36.0),
                                        true,
                                        |p, c, fg| paint_phone_hangup_icon(p, c, 13.0, fg),
                                    )
                                    .clicked()
                                    {
                                        action = CallUiAction::Reject(call.call_id.clone());
                                    }
                                } else {
                                    if call_action_pill(
                                        ui,
                                        "Accept",
                                        pal.success_fill,
                                        Color32::WHITE,
                                        Stroke::NONE,
                                        Vec2::new(half_w, 36.0),
                                        true,
                                        |p, c, fg| paint_phone_icon(p, c, 13.0, fg),
                                    )
                                    .clicked()
                                    {
                                        action = CallUiAction::Accept {
                                            call_id: call.call_id.clone(),
                                            with_video: false,
                                        };
                                    }
                                    if call_action_pill(
                                        ui,
                                        "Decline",
                                        pal.danger_fill,
                                        Color32::WHITE,
                                        Stroke::NONE,
                                        Vec2::new(half_w, 36.0),
                                        true,
                                        |p, c, fg| paint_phone_hangup_icon(p, c, 14.0, fg),
                                    )
                                    .clicked()
                                    {
                                        action = CallUiAction::Reject(call.call_id.clone());
                                    }
                                }
                            } else if call.is_video {
                                let (m_bg, m_fg, m_stroke, m_lbl) = if call.muted {
                                    (pal.accent, Color32::WHITE, Stroke::NONE, "Unmute")
                                } else {
                                    (
                                        pal.bg_surface,
                                        pal.text_primary,
                                        Stroke::new(1.0, pal.border_interactive),
                                        "Mute",
                                    )
                                };
                                if call_action_pill(
                                    ui,
                                    m_lbl,
                                    m_bg,
                                    m_fg,
                                    m_stroke,
                                    Vec2::new(third_w, 36.0),
                                    true,
                                    |p, c, fg| paint_mic_icon(p, c, 13.0, fg, call.muted),
                                )
                                .clicked()
                                {
                                    call.muted = !call.muted;
                                    action = CallUiAction::ToggleMute(call.muted);
                                }
                                let cam_off = !call.camera_enabled || !call.has_camera;
                                let (c_bg, c_fg, c_stroke, c_lbl) = if cam_off {
                                    (
                                        pal.bg_surface,
                                        pal.text_primary,
                                        Stroke::new(1.0, pal.border_interactive),
                                        if call.has_camera { "Cam Off" } else { "No Cam" },
                                    )
                                } else {
                                    (pal.accent, Color32::WHITE, Stroke::NONE, "Cam On")
                                };
                                let cam_resp = call_action_pill(
                                    ui,
                                    c_lbl,
                                    c_bg,
                                    c_fg,
                                    c_stroke,
                                    Vec2::new(third_w, 36.0),
                                    call.has_camera,
                                    |p, c, fg| paint_video_camera_icon(p, c, 13.0, fg, cam_off),
                                );
                                let cam_resp = if call.has_camera {
                                    cam_resp
                                } else {
                                    cam_resp.on_hover_text("No camera detected")
                                };
                                if call.has_camera && cam_resp.clicked() {
                                    call.camera_enabled = !call.camera_enabled;
                                    action = CallUiAction::ToggleCamera(call.camera_enabled);
                                }
                                if call_action_pill(
                                    ui,
                                    "End",
                                    pal.danger_fill,
                                    Color32::WHITE,
                                    Stroke::NONE,
                                    Vec2::new(third_w, 36.0),
                                    true,
                                    |p, c, fg| paint_phone_hangup_icon(p, c, 13.5, fg),
                                )
                                .clicked()
                                {
                                    action = CallUiAction::End;
                                }
                            } else {
                                let (m_bg, m_fg, m_stroke, m_lbl) = if call.muted {
                                    (pal.accent, Color32::WHITE, Stroke::NONE, "Unmute")
                                } else {
                                    (
                                        pal.bg_surface,
                                        pal.text_primary,
                                        Stroke::new(1.0, pal.border_interactive),
                                        "Mute",
                                    )
                                };
                                if call_action_pill(
                                    ui,
                                    m_lbl,
                                    m_bg,
                                    m_fg,
                                    m_stroke,
                                    Vec2::new(half_w, 36.0),
                                    true,
                                    |p, c, fg| paint_mic_icon(p, c, 13.5, fg, call.muted),
                                )
                                .clicked()
                                {
                                    call.muted = !call.muted;
                                    action = CallUiAction::ToggleMute(call.muted);
                                }
                                if call_action_pill(
                                    ui,
                                    "End Call",
                                    pal.danger_fill,
                                    Color32::WHITE,
                                    Stroke::NONE,
                                    Vec2::new(half_w, 36.0),
                                    true,
                                    |p, c, fg| paint_phone_hangup_icon(p, c, 14.0, fg),
                                )
                                .clicked()
                                {
                                    action = CallUiAction::End;
                                }
                            }
                        });
                    });
                });
        });

    if call.phase == CallPhaseUi::IncomingRinging {
        ctx.request_repaint_after(Duration::from_millis(60));
    } else if call.phase == CallPhaseUi::Connected || call.phase == CallPhaseUi::Dialing {
        let cadence_ms = if !is_video_stage
            && cache.prefs.mascot_style != MascotStyle::Off
            && call.phase == CallPhaseUi::Connected
        {
            100
        } else {
            500
        };
        ctx.request_repaint_after(Duration::from_millis(cadence_ms));
    }

    (action, Some(area_resp.response.rect))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn call_overlay_renders_incoming_and_active_without_shifting_layout_or_overflowing() {
        let pal = WaPalette::light();
        let cache = UiCache::default();
        let (cmd_tx, _rx) = tokio::sync::mpsc::unbounded_channel();

        for (phase, w, h) in [
            (CallPhaseUi::IncomingRinging, 1000.0_f32, 680.0_f32),
            (CallPhaseUi::Connected, 380.0_f32, 480.0_f32),
        ] {
            let ctx = egui::Context::default();
            let mut avatars = AvatarCache::new(std::env::temp_dir());
            let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(w, h));
            let mut state = CallOverlayState {
                active: Some(ActiveCallUi {
                    call_id: "CALL-1".to_string(),
                    peer_jid: "628123456@s.whatsapp.net".to_string(),
                    peer_name: "Alice".to_string(),
                    is_video: false,
                    is_group: false,
                    phase,
                    outgoing: false,
                    muted: false,
                    camera_enabled: false,
                    minimized: false,
                    has_mic: true,
                    has_speaker: true,
                    has_camera: false,
                    participants: Vec::new(),
                    started_at: Instant::now(),
                    connected_at: (phase == CallPhaseUi::Connected).then(Instant::now),
                    mic_level: Some(Arc::new(AtomicU32::new(0.45_f32.to_bits()))),
                    remote_level: Some(Arc::new(AtomicU32::new(0.30_f32.to_bits()))),
                    local_video: None,
                    remote_videos: None,
                }),
                local_tex: None,
                remote_tex: HashMap::new(),
            };

            let mut central_rect = Rect::NOTHING;
            let mut ovr_rect = None;
            for _ in 0..2 {
                let mut out = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    },
                    |ui| {
                        let c = ui.ctx().clone();
                        central_rect = egui::CentralPanel::default()
                            .show(ui, |ui| ui.label("Main"))
                            .response
                            .rect;
                        let (_, r) = render_call_overlay(
                            &c,
                            &pal,
                            &cache,
                            &mut avatars,
                            &cmd_tx,
                            &mut state,
                            14.0,
                        );
                        ovr_rect = r;
                    },
                );
                out.textures_delta.clear();
            }
            let r = ovr_rect.expect("Call overlay rect must render");
            assert_eq!(central_rect, screen);
            assert!(
                r.left() >= screen.left() && r.right() <= screen.right() + 1.0,
                "Call overlay overflowed width {w}: {r:?}"
            );
            assert!(
                r.top() >= screen.top() && r.bottom() <= screen.bottom() + 1.0,
                "Call overlay overflowed height {h}: {r:?}"
            );
        }
    }

    #[test]
    fn call_overlay_buttons_emit_accept_decline_mute_and_end_actions() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let cache = UiCache::default();
        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let (cmd_tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(900.0, 680.0));

        let mut state = CallOverlayState {
            active: Some(ActiveCallUi {
                call_id: "CALL-ACT".to_string(),
                peer_jid: "628123456@s.whatsapp.net".to_string(),
                peer_name: "Amaa".to_string(),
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
            }),
            local_tex: None,
            remote_tex: HashMap::new(),
        };

        let mut accept_pos = None;
        for _ in 0..2 {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    let _ = render_call_overlay(
                        &c,
                        &pal,
                        &cache,
                        &mut avatars,
                        &cmd_tx,
                        &mut state,
                        14.0,
                    );
                },
            );
            out.textures_delta.clear();
            for clipped in &out.shapes {
                fn find_btn(s: &egui::epaint::Shape, txt: &str, pos: &mut Option<Pos2>) {
                    match s {
                        egui::epaint::Shape::Vec(v) => {
                            for x in v {
                                find_btn(x, txt, pos);
                            }
                        }
                        egui::epaint::Shape::Text(t) if t.galley.text() == txt => {
                            *pos = Some(t.pos + t.galley.size() * 0.5);
                        }
                        _ => {}
                    }
                }
                find_btn(&clipped.shape, "Accept", &mut accept_pos);
            }
        }

        let click_accept = accept_pos.expect("Accept button must render");
        let mut emitted = CallUiAction::None;
        for pressed in [true, false] {
            let mut f = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events: vec![
                        egui::Event::PointerMoved(click_accept),
                        egui::Event::PointerButton {
                            pos: click_accept,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    let (act, _) = render_call_overlay(
                        &c,
                        &pal,
                        &cache,
                        &mut avatars,
                        &cmd_tx,
                        &mut state,
                        14.0,
                    );
                    if !matches!(act, CallUiAction::None) {
                        emitted = act;
                    }
                },
            );
            f.textures_delta.clear();
        }
        assert_eq!(
            emitted,
            CallUiAction::Accept {
                call_id: "CALL-ACT".to_string(),
                with_video: false,
            }
        );
    }

    #[test]
    fn call_overlay_adapts_to_skull_and_compact_off_mascot_modes() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let (cmd_tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(900.0, 680.0));

        let mut measure = |style: MascotStyle| -> Rect {
            cache.prefs.mascot_style = style;
            let mut state = CallOverlayState {
                active: Some(ActiveCallUi {
                    call_id: format!("CALL-{style:?}"),
                    peer_jid: "628123456@s.whatsapp.net".to_string(),
                    peer_name: "Amaa".to_string(),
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
                    started_at: Instant::now() - Duration::from_secs(12),
                    connected_at: Some(Instant::now() - Duration::from_secs(10)),
                    mic_level: None,
                    remote_level: None,
                    local_video: None,
                    remote_videos: None,
                }),
                local_tex: None,
                remote_tex: HashMap::new(),
            };
            let mut r_out = None;
            for _ in 0..2 {
                let mut out = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    },
                    |ui| {
                        let c = ui.ctx().clone();
                        let (_, r) = render_call_overlay(
                            &c,
                            &pal,
                            &cache,
                            &mut avatars,
                            &cmd_tx,
                            &mut state,
                            14.0,
                        );
                        r_out = r;
                    },
                );
                out.textures_delta.clear();
            }
            r_out.expect("Overlay rect must render")
        };

        let skull_rect = measure(MascotStyle::Skull);
        let off_rect = measure(MascotStyle::Off);
        assert!(
            off_rect.height() < skull_rect.height() - 60.0,
            "MascotStyle::Off must produce a compact card (skull={skull_rect:?}, off={off_rect:?})"
        );
    }
}

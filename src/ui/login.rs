use crate::model::{ConnectionState, UiCommand};
use crate::prefs::MascotStyle;
use crate::ui::icons::pill_button;
use crate::ui::mascot::{CatAnimOpts, CatPose, paint_interactive_mascot};
use crate::ui::theme::WaPalette;
#[cfg(test)]
use egui::Color32;
use egui::{Align, ColorImage, CornerRadius, Layout, RichText, Stroke, TextureHandle, TextureOptions, Vec2};
use qrcode::{Color, QrCode};
use tokio::sync::mpsc::UnboundedSender;

pub struct LoginViewState {
    pub qr_payload: String,
    pub qr_texture: Option<TextureHandle>,
    pub qr_error: Option<String>,
    pub phone_input: String,
    pub phone_error: Option<String>,
    pub use_pair_code: bool,
}

impl Default for LoginViewState {
    fn default() -> Self {
        Self {
            qr_payload: String::new(),
            qr_texture: None,
            qr_error: None,
            phone_input: String::new(),
            phone_error: None,
            use_pair_code: false,
        }
    }
}

/// Encodes a QR payload string into a crisp RGBA `ColorImage` with a 3-module quiet zone.
pub fn qr_to_color_image(payload: &str, scale: usize) -> Result<ColorImage, String> {
    let code = QrCode::new(payload.as_bytes()).map_err(|e| format!("QR encode error: {e}"))?;
    let modules = code.width();
    let quiet = 3usize;
    let total_modules = modules + quiet * 2;
    let px = total_modules * scale;
    let mut rgba = vec![255u8; px * px * 4];

    for my in 0..modules {
        for mx in 0..modules {
            if code[(mx, my)] == Color::Dark {
                let start_x = (mx + quiet) * scale;
                let start_y = (my + quiet) * scale;
                for dy in 0..scale {
                    let row = (start_y + dy) * px;
                    for dx in 0..scale {
                        let idx = (row + start_x + dx) * 4;
                        rgba[idx] = 0;
                        rgba[idx + 1] = 0;
                        rgba[idx + 2] = 0;
                        rgba[idx + 3] = 255;
                    }
                }
            }
        }
    }

    Ok(ColorImage::from_rgba_unmultiplied([px, px], &rgba))
}

pub fn render_login_screen(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    pal: &WaPalette,
    state: &mut LoginViewState,
    conn: &ConnectionState,
    cmd_tx: &UnboundedSender<UiCommand>,
    mascot_style: MascotStyle,
) {
    let brand_tex = crate::ui::icons::brand_icon_texture(ctx);
    egui::ScrollArea::vertical()
        .id_salt("wa_login_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let outer_w = ui.available_width().max(240.0);
            let outer_h = ui.available_height();
            let compact = outer_w < 500.0 || outer_h < 460.0;
            let card_outer_w = (outer_w - 24.0).clamp(220.0, 440.0);
            let left_pad = ((outer_w - card_outer_w) * 0.5).max(12.0);
            let card_pad: i8 = if compact { 14 } else { 24 };
            let card_inner_w = (card_outer_w - f32::from(card_pad) * 2.0).max(180.0);

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                ui.add_space(left_pad);
                ui.allocate_ui_with_layout(
                    Vec2::new(card_outer_w, 0.0),
                    Layout::top_down(Align::Center),
                    |ui| {
                        ui.set_min_width(card_outer_w);
                        ui.set_max_width(card_outer_w);
                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                        ui.add_space(if compact { 12.0 } else { 28.0 });
                        if mascot_style != MascotStyle::Off {
                            let sz = if compact { 62.0 } else { 78.0 };
                            let (m_rect, _) =
                                ui.allocate_exact_size(Vec2::splat(sz), egui::Sense::hover());
                            let pose = if matches!(conn, ConnectionState::Disconnected(_)) {
                                CatPose::StartledJump
                            } else {
                                CatPose::ChillLounge
                            };
                            paint_interactive_mascot(
                                ui,
                                m_rect,
                                pal,
                                mascot_style,
                                pose,
                                ("wa_login_mascot", mascot_style),
                                CatAnimOpts {
                                    hover_tip: Some(if mascot_style == MascotStyle::Skull {
                                        "Click to rattle"
                                    } else {
                                        "Click to poke"
                                    }),
                                    ..Default::default()
                                },
                            );
                        } else {
                            ui.add(
                                egui::Image::new((
                                    brand_tex.id(),
                                    Vec2::splat(if compact { 44.0 } else { 56.0 }),
                                ))
                                .corner_radius(CornerRadius::same(13)),
                            );
                        }
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new("Cinder")
                                .size(if compact { 22.0 } else { 28.0 })
                                .strong()
                                .color(pal.accent_text),
                        );
                        ui.label(
                            RichText::new("Lightweight desktop messaging for WhatsApp")
                                .size(13.0)
                                .color(pal.text_muted),
                        );
                        ui.add_space(if compact { 12.0 } else { 20.0 });

                        egui::Frame::new()
                            .fill(pal.bg_sidebar)
                            .corner_radius(CornerRadius::same(14))
                            .inner_margin(egui::Margin::same(card_pad))
                            .stroke(Stroke::new(1.0, pal.divider))
                            .show(ui, |ui| {
                                ui.set_min_width(card_inner_w);
                                ui.set_max_width(card_inner_w);

                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                                    let (qr_fill, qr_fg, qr_stroke) = if !state.use_pair_code {
                                        (pal.accent, egui::Color32::WHITE, Stroke::NONE)
                                    } else {
                                        (
                                            pal.bg_elevated,
                                            pal.text_primary,
                                            Stroke::new(1.0, pal.divider),
                                        )
                                    };
                                    if pill_button(
                                        ui,
                                        "Scan QR Code",
                                        qr_fill,
                                        qr_fg,
                                        qr_stroke,
                                        10,
                                        Vec2::new(116.0_f32.min(card_inner_w), 28.0),
                                        true,
                                    )
                                    .clicked()
                                    {
                                        state.use_pair_code = false;
                                    }
                                    let (pair_fill, pair_fg, pair_stroke) = if state.use_pair_code {
                                        (pal.accent, egui::Color32::WHITE, Stroke::NONE)
                                    } else {
                                        (
                                            pal.bg_elevated,
                                            pal.text_primary,
                                            Stroke::new(1.0, pal.divider),
                                        )
                                    };
                                    if pill_button(
                                        ui,
                                        "Pair with Phone Number",
                                        pair_fill,
                                        pair_fg,
                                        pair_stroke,
                                        10,
                                        Vec2::new(160.0_f32.min(card_inner_w), 28.0),
                                        true,
                                    )
                                    .clicked()
                                    {
                                        state.use_pair_code = true;
                                    }
                                });
                                ui.separator();
                                ui.add_space(10.0);

                                if !state.use_pair_code {
                                    match conn {
                                        ConnectionState::WaitingQr { code, timeout_secs } => {
                                            if state.qr_payload != *code
                                                || (state.qr_texture.is_none()
                                                    && state.qr_error.is_none())
                                            {
                                                state.qr_payload = code.clone();
                                                match qr_to_color_image(code, 6) {
                                                    Ok(img) => {
                                                        state.qr_texture = Some(ctx.load_texture(
                                                            "wa_login_qr",
                                                            img,
                                                            TextureOptions::NEAREST,
                                                        ));
                                                        state.qr_error = None;
                                                    }
                                                    Err(err) => {
                                                        state.qr_texture = None;
                                                        state.qr_error = Some(err);
                                                    }
                                                }
                                            }
                                            if let Some(tex) = &state.qr_texture {
                                                let qr_side = card_inner_w.clamp(160.0, 240.0);
                                                ui.image((tex.id(), Vec2::splat(qr_side)));
                                                ui.add_space(8.0);
                                                ui.label(
                                                    RichText::new(format!(
                                                        "QR active (refreshes in ~{timeout_secs}s)"
                                                    ))
                                                    .size(12.0)
                                                    .color(pal.accent_text),
                                                );
                                            } else if let Some(err) = state.qr_error.clone() {
                                                ui.label(RichText::new(err).color(pal.danger));
                                                ui.add_space(6.0);
                                                if pill_button(
                                                    ui,
                                                    "Retry QR",
                                                    pal.accent,
                                                    egui::Color32::WHITE,
                                                    Stroke::NONE,
                                                    10,
                                                    Vec2::new(100.0_f32.min(card_inner_w), 28.0),
                                                    true,
                                                )
                                                .clicked()
                                                {
                                                    state.qr_error = None;
                                                    state.qr_payload.clear();
                                                }
                                            }
                                        }
                                        ConnectionState::Connecting => {
                                            ui.spinner();
                                            ui.add_space(8.0);
                                            ui.label("Connecting to WhatsApp servers...");
                                        }
                                        ConnectionState::Error(err)
                                        | ConnectionState::Disconnected(err) => {
                                            ui.label(RichText::new(err).color(pal.danger));
                                            ui.add_space(8.0);
                                            ui.horizontal_wrapped(|ui| {
                                                ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                                                if pill_button(
                                                    ui,
                                                    "Reconnect",
                                                    pal.accent,
                                                    egui::Color32::WHITE,
                                                    Stroke::NONE,
                                                    10,
                                                    Vec2::new(108.0_f32.min(card_inner_w), 30.0),
                                                    true,
                                                )
                                                .clicked()
                                                {
                                                    let _ = cmd_tx.send(UiCommand::Reconnect);
                                                }
                                                if pill_button(
                                                    ui,
                                                    "Reset Session & New QR",
                                                    pal.bg_elevated,
                                                    pal.text_primary,
                                                    Stroke::new(1.0, pal.border_interactive),
                                                    10,
                                                    Vec2::new(168.0_f32.min(card_inner_w), 30.0),
                                                    true,
                                                )
                                                .on_hover_text("Clear stale device session and generate a fresh QR code")
                                                .clicked()
                                                {
                                                    state.qr_payload.clear();
                                                    state.qr_texture = None;
                                                    state.qr_error = None;
                                                    let _ = cmd_tx.send(UiCommand::Logout);
                                                }
                                            });
                                        }
                                        _ => {
                                            ui.spinner();
                                            ui.label("Waiting for QR code...");
                                        }
                                    }

                                    ui.add_space(10.0);
                                    ui.label(
                                        RichText::new(
                                            "1. Open WhatsApp on your phone\n2. Tap Menu / Settings -> Linked Devices\n3. Tap 'Link a Device' and scan this QR code",
                                        )
                                        .size(12.5)
                                        .color(pal.text_muted),
                                    );
                                } else {
                                    ui.label("Enter phone number with country code (e.g. 6281234567890):");
                                    ui.add_space(6.0);
                                    let mut submit_pair = false;
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                                        let phone_w = (card_inner_w - 134.0)
                                            .max(140.0)
                                            .min(card_inner_w);
                                        let phone_resp = ui.add(
                                            egui::TextEdit::singleline(&mut state.phone_input)
                                                .hint_text("6281234567890")
                                                .desired_width(phone_w)
                                                .min_size(Vec2::new(phone_w, 30.0))
                                                .align(egui::Align2::LEFT_CENTER),
                                        );
                                        if phone_resp.changed() {
                                            state.phone_error = None;
                                        }
                                        if phone_resp.lost_focus()
                                            && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                        {
                                            submit_pair = true;
                                        }
                                        if pill_button(
                                            ui,
                                            "Get Pair Code",
                                            pal.accent,
                                            egui::Color32::WHITE,
                                            Stroke::NONE,
                                            10,
                                            Vec2::new(124.0_f32.min(card_inner_w), 30.0),
                                            true,
                                        )
                                        .clicked()
                                        {
                                            submit_pair = true;
                                        }
                                    });
                                    if submit_pair {
                                        let digits: String = state
                                            .phone_input
                                            .chars()
                                            .filter(|c| c.is_ascii_digit())
                                            .collect();
                                        if digits.len() < 7 {
                                            state.phone_error = Some(
                                                "Enter a valid phone number with country code (at least 7 digits)."
                                                    .to_string(),
                                            );
                                        } else {
                                            state.phone_error = None;
                                            let _ = cmd_tx.send(UiCommand::RequestPairCode {
                                                phone_number: digits,
                                            });
                                        }
                                    }
                                    if let Some(err) = &state.phone_error {
                                        ui.add_space(6.0);
                                        ui.label(RichText::new(err).size(12.0).color(pal.danger));
                                    }
                                    ui.add_space(12.0);
                                    match conn {
                                        ConnectionState::WaitingPairCode {
                                            code,
                                            timeout_secs,
                                        } => {
                                            ui.label(
                                                RichText::new(code)
                                                    .size(28.0)
                                                    .strong()
                                                    .monospace()
                                                    .color(pal.accent_text),
                                            );
                                            ui.label(
                                                RichText::new(format!(
                                                    "Enter this code on your phone ({timeout_secs}s)"
                                                ))
                                                .size(12.0)
                                                .color(pal.text_muted),
                                            );
                                        }
                                        ConnectionState::Connecting => {
                                            ui.horizontal(|ui| {
                                                ui.spinner();
                                                ui.label("Connecting to WhatsApp servers...");
                                            });
                                        }
                                        ConnectionState::Error(err)
                                        | ConnectionState::Disconnected(err) => {
                                            ui.label(RichText::new(err).color(pal.danger));
                                            ui.add_space(6.0);
                                            if pill_button(
                                                ui,
                                                "Reconnect",
                                                pal.accent,
                                                egui::Color32::WHITE,
                                                Stroke::NONE,
                                                10,
                                                Vec2::new(108.0_f32.min(card_inner_w), 30.0),
                                                true,
                                            )
                                            .clicked()
                                            {
                                                let _ = cmd_tx.send(UiCommand::Reconnect);
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                            });
                        ui.add_space(16.0);
                    },
                );
            });
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qr_image_generation_non_empty() {
        let img = qr_to_color_image("2@TEST_QR_PAYLOAD_CINDER", 4).unwrap();
        assert!(img.resolution()[0] >= 100);
        assert_eq!(img.resolution()[0], img.resolution()[1]);
        assert_eq!(img.pixels().len(), img.resolution()[0] * img.resolution()[1]);
        assert!(img.pixels().iter().any(|p| *p == Color32::BLACK));
        assert!(img.pixels().iter().any(|p| *p == Color32::WHITE));
    }

    #[test]
    fn login_screen_disconnected_offers_reconnect_and_reset_session_buttons() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut state = LoginViewState::default();
        let conn = ConnectionState::Disconnected("Connection ended (click Reconnect)".to_string());
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), Vec2::new(540.0, 520.0));

        let mut reset_pos = None;
        for _ in 0..2 {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    egui::CentralPanel::default().show(ui, |ui| {
                        render_login_screen(ui, &c, &pal, &mut state, &conn, &cmd_tx, MascotStyle::Skull);
                    });
                },
            );
            out.textures_delta.clear();
            fn find_reset(s: &egui::epaint::Shape, out: &mut Option<egui::Pos2>) {
                match s {
                    egui::epaint::Shape::Vec(v) => {
                        for x in v {
                            find_reset(x, out);
                        }
                    }
                    egui::epaint::Shape::Text(t)
                        if t.galley.text() == "Reset Session & New QR" =>
                    {
                        *out = Some(t.pos + t.galley.size() * 0.5);
                    }
                    _ => {}
                }
            }
            for c in &out.shapes {
                find_reset(&c.shape, &mut reset_pos);
            }
        }

        let click_pos = reset_pos.expect("Disconnected login screen must render 'Reset Session & New QR' button");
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
                    egui::CentralPanel::default().show(ui, |ui| {
                        render_login_screen(ui, &c, &pal, &mut state, &conn, &cmd_tx, MascotStyle::Skull);
                    });
                },
            );
            f.textures_delta.clear();
        }
        assert!(
            matches!(cmd_rx.try_recv(), Ok(UiCommand::Logout)),
            "Clicking 'Reset Session & New QR' must send UiCommand::Logout"
        );
    }
}

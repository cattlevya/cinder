use crate::applock::{AppLockConfig, verify_password};
use crate::prefs::MascotStyle;
use crate::ui::icons::{paint_lock_icon, pill_button, small_pill_button, wide_pill_button};
use crate::ui::mascot::{CatAnimOpts, CatPose, paint_interactive_mascot};
use crate::ui::theme::WaPalette;
use egui::{Align, Color32, CornerRadius, Layout, RichText, Stroke, Vec2};

#[derive(Default)]
pub struct LockScreenState {
    pub password_input: String,
    pub error: Option<String>,
    pub confirm_reset: bool,
    pub focus_requested: bool,
    pub startled_pulse: bool,
}

pub enum LockScreenAction {
    None,
    Unlocked,
    ResetRequested,
}

pub fn render_lock_screen(
    ui: &mut egui::Ui,
    pal: &WaPalette,
    cfg: &AppLockConfig,
    state: &mut LockScreenState,
    mascot_style: MascotStyle,
) -> LockScreenAction {
    let mut action = LockScreenAction::None;
    let input_id = ui.make_persistent_id("wa_lock_pass_input");

    egui::ScrollArea::vertical()
        .id_salt("wa_lock_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let outer_w = ui.available_width().max(220.0);
            let outer_h = ui.available_height();
            let compact = outer_w < 420.0 || outer_h < 380.0;
            let card_pad: i8 = if compact { 16 } else { 28 };
            let card_outer_w = (outer_w - 24.0).clamp(210.0, 360.0);
            let card_inner_w = (card_outer_w - f32::from(card_pad) * 2.0).max(170.0);
            let left_pad = ((outer_w - card_outer_w) * 0.5).max(12.0);
            let top_pad = ((outer_h - 320.0) * 0.5).max(12.0);
            let ctrl_w = card_inner_w.clamp(160.0, 260.0);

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
                        ui.add_space(top_pad);
                        egui::Frame::new()
                            .fill(pal.bg_sidebar)
                            .stroke(Stroke::new(1.0, pal.divider))
                            .corner_radius(CornerRadius::same(18))
                            .inner_margin(egui::Margin::same(card_pad))
                            .show(ui, |ui| {
                                ui.set_width(card_inner_w);
                                ui.vertical_centered(|ui| {
                                    let pulse = std::mem::take(&mut state.startled_pulse);
                                    if mascot_style != MascotStyle::Off {
                                        let cat_sz = if compact { 60.0 } else { 76.0 };
                                        let (cat_rect, _) = ui.allocate_exact_size(
                                            Vec2::splat(cat_sz),
                                            egui::Sense::hover(),
                                        );
                                        paint_interactive_mascot(
                                            ui,
                                            cat_rect,
                                            pal,
                                            mascot_style,
                                            CatPose::GuardPeek,
                                            ("wa_lock_guard_mascot", mascot_style),
                                            CatAnimOpts {
                                                startled_pulse: pulse,
                                                interactive: true,
                                                hover_tip: Some(
                                                    if mascot_style == MascotStyle::Skull {
                                                        "Security watch skull"
                                                    } else {
                                                        "Security watch cat"
                                                    },
                                                ),
                                                ..Default::default()
                                            },
                                        );
                                    } else {
                                        let (badge_rect, _) = ui.allocate_exact_size(
                                            Vec2::splat(48.0),
                                            egui::Sense::hover(),
                                        );
                                        ui.painter().circle_filled(
                                            badge_rect.center(),
                                            24.0,
                                            pal.bg_elevated,
                                        );
                                        ui.painter().circle_stroke(
                                            badge_rect.center(),
                                            24.0,
                                            Stroke::new(1.0, pal.border_interactive),
                                        );
                                        paint_lock_icon(
                                            ui.painter(),
                                            badge_rect.center(),
                                            20.0,
                                            pal.accent_text,
                                        );
                                    }

                                    ui.add_space(10.0);
                                    let title_font = crate::ui::theme::wa_font_id(
                                        ui.ctx(),
                                        18.0,
                                        true,
                                        false,
                                        false,
                                    );
                                    ui.horizontal(|ui| {
                                        let title_g = ui.painter().layout_no_wrap(
                                            "Cinder is Locked".to_string(),
                                            title_font.clone(),
                                            pal.text_primary,
                                        );
                                        let total_w = 20.0 + title_g.size().x;
                                        let pad_l = ((ui.available_width() - total_w) * 0.5).max(0.0);
                                        ui.add_space(pad_l);
                                        let (lr, _) = ui.allocate_exact_size(
                                            Vec2::splat(16.0),
                                            egui::Sense::hover(),
                                        );
                                        paint_lock_icon(
                                            ui.painter(),
                                            lr.center(),
                                            15.0,
                                            pal.accent_text,
                                        );
                                        ui.label(
                                            RichText::new("Cinder is Locked")
                                                .font(title_font)
                                                .color(pal.text_primary),
                                        );
                                    });
                                    ui.add_space(4.0);
                                    ui.label(
                                        RichText::new("Enter your passcode to view conversations.")
                                            .size(12.5)
                                            .color(pal.text_muted),
                                    );
                                    ui.add_space(14.0);

                                    if state.focus_requested {
                                        ui.memory_mut(|m| m.request_focus(input_id));
                                        state.focus_requested = false;
                                    }

                                    let resp = ui.add(
                                        egui::TextEdit::singleline(&mut state.password_input)
                                            .id(input_id)
                                            .password(true)
                                            .desired_width(ctrl_w)
                                            .min_size(Vec2::new(ctrl_w, 32.0))
                                            .align(egui::Align2::LEFT_CENTER)
                                            .hint_text("Passcode"),
                                    );
                                    let submit_enter = resp.lost_focus()
                                        && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                        && !state.password_input.is_empty();

                                    if let Some(err) = &state.error {
                                        ui.add_space(6.0);
                                        ui.label(RichText::new(err).size(12.0).color(pal.danger));
                                    }

                                    ui.add_space(12.0);
                                    let can_try = !state.password_input.is_empty();
                                    if pill_button(
                                        ui,
                                        "Unlock",
                                        if can_try { pal.accent } else { pal.bg_elevated },
                                        if can_try { Color32::WHITE } else { pal.text_muted },
                                        Stroke::NONE,
                                        10,
                                        Vec2::new(ctrl_w, 34.0),
                                        can_try,
                                    )
                                    .clicked()
                                        || submit_enter
                                    {
                                        if let Some(hash) = &cfg.password_hash
                                            && verify_password(&state.password_input, hash)
                                        {
                                            state.password_input.clear();
                                            state.error = None;
                                            state.confirm_reset = false;
                                            action = LockScreenAction::Unlocked;
                                        } else {
                                            state.error = Some("Incorrect passcode".to_string());
                                            state.password_input.clear();
                                            state.focus_requested = true;
                                            state.startled_pulse = true;
                                        }
                                    }

                                    ui.add_space(12.0);
                                    if state.confirm_reset
                                        && ui.input_mut(|i| {
                                            i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)
                                        })
                                    {
                                        state.confirm_reset = false;
                                    }
                                    if !state.confirm_reset {
                                        if small_pill_button(
                                            ui,
                                            "Forgot passcode? Reset & Log Out",
                                            pal.bg_elevated,
                                            pal.text_primary,
                                            Stroke::new(1.0, pal.border_interactive),
                                            10,
                                            Vec2::new(ctrl_w.min(210.0), 24.0),
                                        )
                                        .clicked()
                                        {
                                            state.confirm_reset = true;
                                        }
                                    } else {
                                        ui.label(
                                            RichText::new(
                                                "Resetting removes the lock and logs out your session.",
                                            )
                                            .size(11.5)
                                            .color(pal.danger),
                                        );
                                        ui.add_space(6.0);
                                        let half_w = ((ctrl_w - 8.0) * 0.5).max(76.0);
                                        ui.horizontal_wrapped(|ui| {
                                            ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                                            if wide_pill_button(
                                                ui,
                                                "Reset App",
                                                pal.danger_fill,
                                                Color32::WHITE,
                                                Stroke::NONE,
                                                8,
                                                Vec2::new(half_w, 28.0),
                                                true,
                                            )
                                            .clicked()
                                            {
                                                state.confirm_reset = false;
                                                state.password_input.clear();
                                                state.error = None;
                                                action = LockScreenAction::ResetRequested;
                                            }
                                            if wide_pill_button(
                                                ui,
                                                "Cancel",
                                                pal.bg_surface,
                                                pal.text_primary,
                                                Stroke::new(1.0, pal.border_interactive),
                                                8,
                                                Vec2::new(half_w, 28.0),
                                                true,
                                            )
                                            .clicked()
                                            {
                                                state.confirm_reset = false;
                                            }
                                        });
                                    }
                                });
                            });
                    },
                );
            });
        });

    action
}

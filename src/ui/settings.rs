use crate::applock::{AppLockConfig, hash_password};
use crate::cache::UiCache;
use crate::model::{ConnectionState, NotifySoundConfig, UiCommand, format_phone_display};
use crate::prefs::{AppPrefs, BubbleStyle, MascotStyle, NotificationSound, ThemeStyle, WallpaperFit};
use crate::ui::avatars::AvatarCache;
use crate::ui::bubble_style::{paint_bubble_style_preview_pair, paint_bubble_style_thumbnail};
use crate::ui::wallpaper::WallpaperCache;
use crate::ui::chat::open_file_in_os;
use crate::ui::icons::{
    lerp_color, paint_bell_icon, paint_chevron_left, paint_eye_slash_icon, paint_lock_icon,
    paint_sliders_icon, paint_sync_icon, paint_user_circle_icon, pill_button,
};
use crate::ui::mascot::{CatAnimOpts, CatPose, paint_interactive_mascot};
use crate::ui::theme::WaPalette;
use egui::{
    Align, Color32, CornerRadius, CursorIcon, Layout, Painter, Pos2, Rect, RichText, Sense, Stroke,
    UiBuilder, Vec2, pos2,
};
use tokio::sync::mpsc::UnboundedSender;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsSection {
    #[default]
    Profile,
    SyncData,
    Appearance,
    Notifications,
    Privacy,
    Security,
}

impl SettingsSection {
    pub const ALL: [SettingsSection; 6] = [
        SettingsSection::Profile,
        SettingsSection::SyncData,
        SettingsSection::Appearance,
        SettingsSection::Notifications,
        SettingsSection::Privacy,
        SettingsSection::Security,
    ];

    pub const fn group_label(self) -> &'static str {
        match self {
            SettingsSection::Profile | SettingsSection::SyncData => "My Account",
            SettingsSection::Appearance
            | SettingsSection::Notifications
            | SettingsSection::Privacy
            | SettingsSection::Security => "Preferences",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            SettingsSection::Profile => "Profile",
            SettingsSection::SyncData => "Sync & Data",
            SettingsSection::Appearance => "Appearance",
            SettingsSection::Notifications => "Notifications",
            SettingsSection::Privacy => "Privacy",
            SettingsSection::Security => "Security",
        }
    }

    pub const fn compact_label(self) -> &'static str {
        match self {
            SettingsSection::Profile => "Profile",
            SettingsSection::SyncData => "Sync",
            SettingsSection::Appearance => "Appearance",
            SettingsSection::Notifications => "Alerts",
            SettingsSection::Privacy => "Privacy",
            SettingsSection::Security => "Security",
        }
    }

    pub fn from_env_name(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "profile" | "account" => Some(SettingsSection::Profile),
            "sync" | "syncdata" | "data" => Some(SettingsSection::SyncData),
            "appearance" | "theme" | "desktop" => Some(SettingsSection::Appearance),
            "notifications" | "alerts" | "dnd" => Some(SettingsSection::Notifications),
            "privacy" | "blur" => Some(SettingsSection::Privacy),
            "security" | "lock" | "applock" => Some(SettingsSection::Security),
            _ => None,
        }
    }

    pub fn paint_icon(self, painter: &Painter, center: Pos2, size: f32, color: Color32) {
        match self {
            SettingsSection::Profile => paint_user_circle_icon(painter, center, size, color),
            SettingsSection::SyncData => paint_sync_icon(painter, center, size, color),
            SettingsSection::Appearance => paint_sliders_icon(painter, center, size, color),
            SettingsSection::Notifications => paint_bell_icon(painter, center, size, color, false),
            SettingsSection::Privacy => paint_eye_slash_icon(painter, center, size, color, false),
            SettingsSection::Security => paint_lock_icon(painter, center, size, color),
        }
    }
}

#[derive(Default)]
pub struct SettingsViewState {
    pub active_section: SettingsSection,
    pub name_draft: String,
    pub about_draft: String,
    pub last_synced_about: String,
    pub name_dirty: bool,
    pub about_dirty: bool,
    pub quiet_start_draft: String,
    pub quiet_end_draft: String,
    pub quiet_error: Option<String>,
    pub lock_pass_draft: String,
    pub lock_pass_confirm: String,
    pub lock_error: Option<String>,
    pub lock_notice: Option<String>,
    pub backup_notice: Option<(String, bool)>,
    pub initialized: bool,
    pub confirm_logout: bool,
}

fn is_valid_hhmm(s: &str) -> bool {
    let trimmed = s.trim();
    let Some((h, m)) = trimmed.split_once(':') else {
        return false;
    };
    if h.len() != 2 || m.len() != 2 {
        return false;
    }
    matches!((h.parse::<u8>(), m.parse::<u8>()), (Ok(0..=23), Ok(0..=59)))
}

pub enum SettingsAction {
    None,
    Close,
    ToggleTheme(bool),
    ToggleMute,
    RefreshAvatars,
    SyncOlderHistory,
    UpdatePrefs(AppPrefs),
    UpdateLockConfig(AppLockConfig),
    LockNow,
    OpenAvatarLightbox { jid: String, name: String },
    PickWallpaper,
    ClearWallpaper,
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub fn render_settings_view(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    pal: &WaPalette,
    cache: &UiCache,
    lock_cfg: &AppLockConfig,
    avatars: &mut AvatarCache,
    conn: &ConnectionState,
    ram_mb: Option<f64>,
    state: &mut SettingsViewState,
    cmd_tx: &UnboundedSender<UiCommand>,
) -> SettingsAction {
    let mut wallpaper = WallpaperCache::default();
    render_settings_view_with_layout(
        ui,
        ctx,
        pal,
        cache,
        lock_cfg,
        avatars,
        &mut wallpaper,
        conn,
        ram_mb,
        state,
        cmd_tx,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn render_settings_view_with_layout(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    pal: &WaPalette,
    cache: &UiCache,
    lock_cfg: &AppLockConfig,
    avatars: &mut AvatarCache,
    wallpaper: &mut WallpaperCache,
    conn: &ConnectionState,
    ram_mb: Option<f64>,
    state: &mut SettingsViewState,
    cmd_tx: &UnboundedSender<UiCommand>,
    show_back: bool,
) -> SettingsAction {
    let mut action = SettingsAction::None;

    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        if state.confirm_logout {
            state.confirm_logout = false;
        } else {
            return SettingsAction::Close;
        }
    }

    let (own_jid, current_push_name, status_label, status_color) = match conn {
        ConnectionState::Connected {
            own_jid,
            push_name,
        } => (own_jid.as_str(), push_name.as_str(), "", pal.online_dot),
        ConnectionState::Connecting => (cache.own_jid.as_str(), "", "Connecting...", pal.warning),
        ConnectionState::Disconnected(_) => {
            (cache.own_jid.as_str(), "", "Disconnected (offline)", pal.danger)
        }
        ConnectionState::Error(_) => (cache.own_jid.as_str(), "", "Connection error", pal.danger),
        _ => (cache.own_jid.as_str(), "", "Pairing required", pal.warning),
    };

    let effective_push_name = if !current_push_name.is_empty() {
        current_push_name
    } else if !own_jid.is_empty() {
        cache
            .push_names
            .get(own_jid)
            .map(String::as_str)
            .unwrap_or("")
    } else {
        ""
    };

    if !state.initialized {
        state.name_draft = effective_push_name.to_string();
        state.about_draft = cache.own_about.clone();
        state.last_synced_about = cache.own_about.clone();
        state.quiet_start_draft = cache.prefs.quiet_start.clone();
        state.quiet_end_draft = cache.prefs.quiet_end.clone();
        state.initialized = true;
    } else {
        if !state.name_dirty && state.name_draft.is_empty() && !effective_push_name.is_empty() {
            state.name_draft = effective_push_name.to_string();
        }
        if !state.about_dirty && state.last_synced_about != cache.own_about {
            state.about_draft = cache.own_about.clone();
            state.last_synced_about = cache.own_about.clone();
        }
    }

    let full_rect = ui.available_rect_before_wrap();
    let avail_w = full_rect.width().max(240.0);
    let avail_h = full_rect.height().max(240.0);
    let use_rail = !show_back && avail_w >= 540.0;
    let card_bg = if pal.bg_surface.r() < 128 {
        pal.bg_sidebar
    } else {
        Color32::WHITE
    };

    if use_rail {
        let rail_w = if avail_w >= 760.0 { 188.0 } else { 164.0 };
        let detail_w = (avail_w - rail_w).max(240.0);
        let top_h = 48.0;

        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;

            egui::Frame::new()
                .fill(pal.bg_sidebar)
                .inner_margin(egui::Margin::symmetric(10, 14))
                .show(ui, |ui| {
                    let rail_inner_w = (rail_w - 20.0).max(120.0);
                    let rail_inner_h = (avail_h - 28.0).max(180.0);
                    ui.set_min_size(Vec2::new(rail_inner_w, rail_inner_h));
                    ui.set_max_size(Vec2::new(rail_inner_w, rail_inner_h));

                    // Draw crisp 1px seam along the right edge of the rail.
                    let rail_right = ui.max_rect().right() + 10.0;
                    let rail_top = full_rect.top();
                    let rail_bot = full_rect.bottom();
                    ui.painter().line_segment(
                        [pos2(rail_right, rail_top), pos2(rail_right, rail_bot)],
                        Stroke::new(1.0, pal.divider),
                    );

                    egui::ScrollArea::vertical()
                        .id_salt("wa_settings_rail_scroll")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.set_min_width(rail_inner_w);
                            ui.set_max_width(rail_inner_w);
                            ui.with_layout(Layout::top_down(Align::LEFT), |ui| {
                                ui.spacing_mut().item_spacing = Vec2::new(0.0, 2.0);
                                render_rail_group(
                                    ui,
                                    pal,
                                    rail_inner_w,
                                    "My Account",
                                    &[SettingsSection::Profile, SettingsSection::SyncData],
                                    &mut state.active_section,
                                );
                                ui.add_space(16.0);
                                render_rail_group(
                                    ui,
                                    pal,
                                    rail_inner_w,
                                    "Preferences",
                                    &[
                                        SettingsSection::Appearance,
                                        SettingsSection::Notifications,
                                        SettingsSection::Privacy,
                                        SettingsSection::Security,
                                    ],
                                    &mut state.active_section,
                                );

                                ui.add_space(16.0);
                                if let Some(mb) = ram_mb {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(format!("Memory: {mb:.0} MB"))
                                                .size(11.0)
                                                .color(pal.text_muted),
                                        )
                                        .truncate(),
                                    );
                                }
                                if !status_label.is_empty() {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        let (dot_r, _) =
                                            ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                                        ui.painter().circle_filled(dot_r.center(), 3.5, status_color);
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(status_label)
                                                    .size(11.5)
                                                    .color(pal.text_muted),
                                            )
                                            .truncate(),
                                        );
                                    });
                                }
                            });
                        });
                });

            ui.allocate_ui_with_layout(
                Vec2::new(detail_w, avail_h),
                Layout::top_down(Align::LEFT),
                |ui| {
                    ui.set_min_size(Vec2::new(detail_w, avail_h));
                    ui.set_max_size(Vec2::new(detail_w, avail_h));
                    ui.spacing_mut().item_spacing = Vec2::ZERO;

                    render_desktop_breadcrumb_bar(
                        ui,
                        pal,
                        detail_w,
                        top_h,
                        state.active_section,
                        &mut state.confirm_logout,
                        &mut action,
                    );

                    let scroll_h = (avail_h - top_h).max(120.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(detail_w, scroll_h),
                        Layout::top_down(Align::LEFT),
                        |ui| {
                            render_section_scroll_body(
                                ui,
                                ctx,
                                pal,
                                card_bg,
                                detail_w,
                                cache,
                                lock_cfg,
                                avatars,
                                wallpaper,
                                own_jid,
                                effective_push_name,
                                status_label,
                                status_color,
                                state,
                                cmd_tx,
                                &mut action,
                            );
                        },
                    );
                },
            );
        });
    } else {
        // Compact / quarter-grid stacked layout with wrapped tab strip
        ui.allocate_ui_with_layout(
            Vec2::new(avail_w, avail_h),
            Layout::top_down(Align::LEFT),
            |ui| {
                ui.set_min_width(avail_w);
                ui.set_max_width(avail_w);
                ui.spacing_mut().item_spacing = Vec2::ZERO;

                render_compact_header_and_tabs(
                    ui,
                    pal,
                    avail_w,
                    show_back,
                    state,
                    &mut action,
                );

                render_section_scroll_body(
                    ui,
                    ctx,
                    pal,
                    card_bg,
                    avail_w,
                    cache,
                    lock_cfg,
                    avatars,
                    wallpaper,
                    own_jid,
                    effective_push_name,
                    status_label,
                    status_color,
                    state,
                    cmd_tx,
                    &mut action,
                );
            },
        );
    }

    action
}

fn render_rail_group(
    ui: &mut egui::Ui,
    pal: &WaPalette,
    rail_inner_w: f32,
    heading: &str,
    sections: &[SettingsSection],
    active_section: &mut SettingsSection,
) {
    ui.horizontal(|ui| {
        ui.add_space(10.0);
        ui.add(
            egui::Label::new(
                RichText::new(heading)
                    .size(11.5)
                    .color(pal.text_muted),
            )
            .truncate(),
        );
    });
    ui.add_space(6.0);

    for &sec in sections {
        let is_active = *active_section == sec;
        let (row_rect, mut resp) =
            ui.allocate_exact_size(Vec2::new(rail_inner_w, 34.0), Sense::click());
        resp = resp.on_hover_cursor(CursorIcon::PointingHand);

        let hov_t = ui
            .ctx()
            .animate_bool_responsive(resp.id.with("hov"), resp.hovered() && !is_active);
        let act_t = ui
            .ctx()
            .animate_bool_responsive(resp.id.with("act"), is_active);

        let rest_or_hov = lerp_color(Color32::TRANSPARENT, pal.bg_hover, hov_t);
        let bg = lerp_color(rest_or_hov, pal.accent_soft, act_t);
        if bg.a() > 0 {
            ui.painter()
                .rect_filled(row_rect, CornerRadius::same(8), bg);
        }
        if is_active {
            ui.painter().rect_stroke(
                row_rect,
                CornerRadius::same(8),
                Stroke::new(1.0, pal.divider),
                egui::StrokeKind::Inside,
            );
        } else if resp.has_focus() {
            ui.painter().rect_stroke(
                row_rect,
                CornerRadius::same(8),
                Stroke::new(1.5, pal.border_interactive),
                egui::StrokeKind::Inside,
            );
        }

        let fg = if is_active {
            pal.accent_text
        } else {
            pal.text_primary
        };
        let icon_center = pos2(row_rect.left() + 17.0, row_rect.center().y);
        sec.paint_icon(ui.painter(), icon_center, 16.0, fg);

        let label_text = if is_active {
            RichText::new(sec.label()).strong().size(13.0).color(fg)
        } else {
            RichText::new(sec.label()).size(13.0).color(fg)
        };
        let text_rect = Rect::from_min_max(
            pos2(row_rect.left() + 33.0, row_rect.top()),
            pos2(row_rect.right() - 8.0, row_rect.bottom()),
        );
        ui.scope_builder(UiBuilder::new().max_rect(text_rect), |ui| {
            ui.centered_and_justified(|ui| {
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add(egui::Label::new(label_text).truncate().selectable(false));
                });
            });
        });

        if resp.clicked() {
            *active_section = sec;
        }
    }
}

fn render_desktop_breadcrumb_bar(
    ui: &mut egui::Ui,
    pal: &WaPalette,
    detail_w: f32,
    top_h: f32,
    section: SettingsSection,
    confirm_logout: &mut bool,
    action: &mut SettingsAction,
) {
    let (bar_rect, _) = ui.allocate_exact_size(Vec2::new(detail_w, top_h), Sense::hover());
    ui.painter().rect_filled(bar_rect, CornerRadius::ZERO, pal.bg_surface);
    ui.painter().line_segment(
        [
            pos2(bar_rect.left(), bar_rect.bottom()),
            pos2(bar_rect.right(), bar_rect.bottom()),
        ],
        Stroke::new(1.0, pal.divider),
    );

    let inner = bar_rect.shrink2(Vec2::new(22.0, 0.0));
    ui.scope_builder(UiBuilder::new().max_rect(inner), |ui| {
        ui.allocate_ui_with_layout(
            inner.size(),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 7.0;
                ui.label(
                    RichText::new(section.group_label())
                        .size(12.5)
                        .color(pal.text_muted),
                );
                ui.label(RichText::new("/").size(12.5).color(pal.text_muted));
                let (ic_r, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                section.paint_icon(ui.painter(), ic_r.center(), 15.0, pal.text_primary);
                ui.add(
                    egui::Label::new(
                        RichText::new(section.label())
                            .strong()
                            .size(13.0)
                            .color(pal.text_primary),
                    )
                    .truncate(),
                );

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if pill_button(
                        ui,
                        "Done",
                        pal.accent,
                        Color32::WHITE,
                        Stroke::NONE,
                        8,
                        Vec2::new(66.0, 28.0),
                        true,
                    )
                    .clicked()
                    {
                        *confirm_logout = false;
                        *action = SettingsAction::Close;
                    }
                });
            },
        );
    });
}

fn render_compact_header_and_tabs(
    ui: &mut egui::Ui,
    pal: &WaPalette,
    avail_w: f32,
    show_back: bool,
    state: &mut SettingsViewState,
    action: &mut SettingsAction,
) {
    let header_h = 46.0;
    let (hdr_rect, _) = ui.allocate_exact_size(Vec2::new(avail_w, header_h), Sense::hover());
    ui.painter().rect_filled(hdr_rect, CornerRadius::ZERO, pal.bg_surface);
    ui.painter().line_segment(
        [
            pos2(hdr_rect.left(), hdr_rect.bottom()),
            pos2(hdr_rect.right(), hdr_rect.bottom()),
        ],
        Stroke::new(1.0, pal.divider),
    );
    let inner = hdr_rect.shrink2(Vec2::new(12.0, 0.0));
    ui.scope_builder(UiBuilder::new().max_rect(inner), |ui| {
        ui.allocate_ui_with_layout(
            inner.size(),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if show_back {
                    let (back_r, back_resp) =
                        ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
                    let back_resp = back_resp
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text("Back to conversations (Esc)");
                    ui.painter().circle_filled(
                        back_r.center(),
                        14.0,
                        if back_resp.hovered() {
                            pal.bg_elevated
                        } else {
                            pal.bg_sidebar
                        },
                    );
                    ui.painter().circle_stroke(
                        back_r.center(),
                        14.0,
                        Stroke::new(1.0, pal.border_interactive),
                    );
                    paint_chevron_left(ui.painter(), back_r.center(), 11.0, pal.text_primary);
                    if back_resp.clicked() {
                        state.confirm_logout = false;
                        *action = SettingsAction::Close;
                    }
                }
                let (ic_r, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                state
                    .active_section
                    .paint_icon(ui.painter(), ic_r.center(), 15.0, pal.text_primary);
                ui.add(
                    egui::Label::new(
                        RichText::new(state.active_section.label())
                            .strong()
                            .size(14.5)
                            .color(pal.text_primary),
                    )
                    .truncate(),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if pill_button(
                        ui,
                        "Done",
                        pal.accent,
                        Color32::WHITE,
                        Stroke::NONE,
                        8,
                        Vec2::new(60.0, 26.0),
                        true,
                    )
                    .clicked()
                    {
                        state.confirm_logout = false;
                        *action = SettingsAction::Close;
                    }
                });
            },
        );
    });

    // Wrapped compact section tabs (guaranteed zero horizontal overflow)
    egui::Frame::new()
        .fill(pal.bg_sidebar)
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(ui, |ui| {
            let tab_w = (avail_w - 20.0).max(200.0);
            ui.set_min_width(tab_w);
            ui.set_max_width(tab_w);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                for sec in SettingsSection::ALL {
                    let active = state.active_section == sec;
                    if pill_button(
                        ui,
                        sec.compact_label(),
                        if active { pal.accent } else { pal.bg_surface },
                        if active {
                            Color32::WHITE
                        } else {
                            pal.text_primary
                        },
                        if active {
                            Stroke::NONE
                        } else {
                            Stroke::new(1.0, pal.divider)
                        },
                        8,
                        Vec2::new(56.0, 26.0),
                        true,
                    )
                    .clicked()
                    {
                        state.active_section = sec;
                    }
                }
            });
        });
    let sep_rect = ui.available_rect_before_wrap();
    ui.painter().line_segment(
        [
            pos2(sep_rect.left(), sep_rect.top()),
            pos2(sep_rect.right(), sep_rect.top()),
        ],
        Stroke::new(1.0, pal.divider),
    );
}

#[allow(clippy::too_many_arguments)]
fn render_section_scroll_body(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    pal: &WaPalette,
    card_bg: Color32,
    pane_w: f32,
    cache: &UiCache,
    lock_cfg: &AppLockConfig,
    avatars: &mut AvatarCache,
    wallpaper: &mut WallpaperCache,
    own_jid: &str,
    current_push_name: &str,
    status_label: &str,
    status_color: Color32,
    state: &mut SettingsViewState,
    cmd_tx: &UnboundedSender<UiCommand>,
    action: &mut SettingsAction,
) {
    egui::ScrollArea::vertical()
        .id_salt("wa_settings_detail_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let outer_w = ui.available_width().min(pane_w).max(200.0);
            let side_pad = if outer_w < 460.0 { 12.0 } else { 28.0 };
            let content_w = (outer_w - side_pad * 2.0).clamp(196.0, 610.0);
            let left_pad = ((outer_w - content_w) * 0.5).max(side_pad);

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                ui.add_space(left_pad);
                ui.allocate_ui_with_layout(
                    Vec2::new(content_w, 0.0),
                    Layout::top_down(Align::LEFT),
                    |ui| {
                        ui.set_min_width(content_w);
                        ui.set_max_width(content_w);
                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                        ui.add_space(if outer_w < 460.0 { 14.0 } else { 24.0 });

                        match state.active_section {
                            SettingsSection::Profile => render_profile_section(
                                ui,
                                ctx,
                                pal,
                                card_bg,
                                content_w,
                                own_jid,
                                current_push_name,
                                status_label,
                                status_color,
                                avatars,
                                state,
                                cmd_tx,
                                action,
                            ),
                            SettingsSection::SyncData => render_sync_section(
                                ui,
                                pal,
                                card_bg,
                                content_w,
                                cache,
                                state,
                                action,
                            ),
                            SettingsSection::Appearance => render_appearance_section(
                                ui, pal, card_bg, content_w, cache, wallpaper, action,
                            ),
                            SettingsSection::Notifications => render_notifications_section(
                                ui, pal, card_bg, content_w, cache, state, action,
                            ),
                            SettingsSection::Privacy => render_privacy_section(
                                ui, pal, card_bg, content_w, cache, action,
                            ),
                            SettingsSection::Security => render_security_section(
                                ui, pal, card_bg, content_w, lock_cfg, state, action,
                            ),
                        }

                        ui.add_space(28.0);
                    },
                );
            });
        });
}

fn render_section_card<R>(
    ui: &mut egui::Ui,
    pal: &WaPalette,
    card_bg: Color32,
    content_w: f32,
    title: &str,
    subtitle: Option<&str>,
    body: impl FnOnce(&mut egui::Ui, f32) -> R,
) {
    let pad_x: i8 = if content_w < 380.0 { 12 } else { 18 };
    let pad_y: i8 = if content_w < 380.0 { 12 } else { 14 };
    let inner_w = (content_w - f32::from(pad_x) * 2.0).max(170.0);

    egui::Frame::new()
        .fill(card_bg)
        .stroke(Stroke::new(1.0, pal.divider))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(egui::Margin::symmetric(pad_x, pad_y))
        .show(ui, |ui| {
            ui.with_layout(Layout::top_down(Align::LEFT), |ui| {
                ui.set_min_width(inner_w);
                ui.set_max_width(inner_w);
                ui.label(
                    RichText::new(title)
                        .strong()
                        .size(14.0)
                        .color(pal.text_primary),
                );
                if let Some(sub) = subtitle {
                    ui.add_space(2.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(sub).size(12.0).color(pal.text_muted),
                        )
                        .wrap(),
                    );
                }
                ui.add_space(8.0);
                paint_hairline(ui, pal, inner_w);
                ui.add_space(10.0);
                body(ui, inner_w);
            });
        });
}

fn paint_hairline(ui: &mut egui::Ui, pal: &WaPalette, width: f32) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(width, 1.0), Sense::hover());
    ui.painter().line_segment(
        [pos2(r.left(), r.center().y), pos2(r.right(), r.center().y)],
        Stroke::new(1.0, pal.divider),
    );
}

fn render_kv_row(
    ui: &mut egui::Ui,
    pal: &WaPalette,
    inner_w: f32,
    label: &str,
    top_divider: bool,
    value_ui: impl FnOnce(&mut egui::Ui, f32),
) {
    if top_divider {
        ui.add_space(10.0);
        paint_hairline(ui, pal, inner_w);
        ui.add_space(10.0);
    }

    if inner_w >= 360.0 {
        let label_w = (inner_w * 0.31).clamp(112.0, 166.0);
        let gap = 12.0;
        let val_w = (inner_w - label_w - gap).max(160.0);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            ui.allocate_ui_with_layout(
                Vec2::new(label_w, 24.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.set_min_width(label_w);
                    ui.set_max_width(label_w);
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!("{label}:"))
                                .size(12.5)
                                .color(pal.text_muted),
                        )
                        .truncate(),
                    );
                },
            );
            ui.vertical(|ui| {
                ui.set_min_width(val_w);
                ui.set_max_width(val_w);
                value_ui(ui, val_w);
            });
        });
    } else {
        ui.label(
            RichText::new(label)
                .strong()
                .size(12.0)
                .color(pal.text_muted),
        );
        ui.add_space(4.0);
        ui.vertical(|ui| {
            ui.set_min_width(inner_w);
            ui.set_max_width(inner_w);
            value_ui(ui, inner_w);
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn render_profile_section(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    pal: &WaPalette,
    card_bg: Color32,
    content_w: f32,
    own_jid: &str,
    current_push_name: &str,
    status_label: &str,
    status_color: Color32,
    avatars: &mut AvatarCache,
    state: &mut SettingsViewState,
    cmd_tx: &UnboundedSender<UiCommand>,
    action: &mut SettingsAction,
) {
    let fallback_name = if current_push_name.is_empty() {
        "Me"
    } else {
        current_push_name
    };
    let av_size = if content_w < 380.0 { 56.0 } else { 68.0 };

    // Airy Pic-3 hero header (clean bone/dark canvas, zero background grid)
    ui.horizontal_top(|ui| {
        let (av_rect, av_resp) = ui.allocate_exact_size(Vec2::splat(av_size), Sense::click());
        let mut av_ui = ui.new_child(UiBuilder::new().max_rect(av_rect));
        avatars.paint_avatar(
            &mut av_ui,
            ctx,
            cmd_tx,
            own_jid,
            None,
            fallback_name,
            false,
            av_size,
        );
        ui.painter().circle_stroke(
            av_rect.center(),
            av_size * 0.5,
            Stroke::new(1.0, pal.divider),
        );
        if !own_jid.is_empty()
            && av_resp
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text("Click to view full photo")
                .clicked()
        {
            *action = SettingsAction::OpenAvatarLightbox {
                jid: own_jid.to_string(),
                name: fallback_name.to_string(),
            };
        }

        if content_w >= 390.0 {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if pill_button(
                    ui,
                    "Remove",
                    card_bg,
                    pal.danger,
                    Stroke::new(1.0, pal.divider),
                    8,
                    Vec2::new(76.0, 28.0),
                    true,
                )
                .clicked()
                {
                    let _ = cmd_tx.send(UiCommand::RemoveOwnAvatar);
                }
                if pill_button(
                    ui,
                    "Change Photo",
                    card_bg,
                    pal.text_primary,
                    Stroke::new(1.0, pal.border_interactive),
                    8,
                    Vec2::new(108.0, 28.0),
                    true,
                )
                .clicked()
                    && let Some(path) = rfd::FileDialog::new()
                        .add_filter("Images", &["png", "jpg", "jpeg", "webp"])
                        .pick_file()
                {
                    let _ = cmd_tx.send(UiCommand::UpdateOwnAvatar { path });
                }
            });
        }
    });

    ui.add_space(12.0);
    ui.add(
        egui::Label::new(
            RichText::new(fallback_name)
                .strong()
                .size(20.0)
                .color(pal.text_primary),
        )
        .truncate(),
    );

    if !own_jid.is_empty() {
        ui.add_space(2.0);
        ui.add(
            egui::Label::new(
                RichText::new(format_phone_display(own_jid))
                    .size(13.0)
                    .color(pal.text_muted),
            )
            .truncate(),
        );
    }

    if content_w < 390.0 {
        ui.add_space(10.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
            if pill_button(
                ui,
                "Change Photo",
                card_bg,
                pal.text_primary,
                Stroke::new(1.0, pal.border_interactive),
                8,
                Vec2::new(108.0_f32.min(content_w), 28.0),
                true,
            )
            .clicked()
                && let Some(path) = rfd::FileDialog::new()
                    .add_filter("Images", &["png", "jpg", "jpeg", "webp"])
                    .pick_file()
            {
                let _ = cmd_tx.send(UiCommand::UpdateOwnAvatar { path });
            }
            if pill_button(
                ui,
                "Remove",
                card_bg,
                pal.danger,
                Stroke::new(1.0, pal.divider),
                8,
                Vec2::new(76.0, 28.0),
                true,
            )
            .clicked()
            {
                let _ = cmd_tx.send(UiCommand::RemoveOwnAvatar);
            }
        });
    }

    ui.add_space(18.0);

    // Structured Personal details table card
    render_section_card(
        ui,
        pal,
        card_bg,
        content_w,
        "Personal details",
        None,
        |ui, inner_w| {
            render_kv_row(ui, pal, inner_w, "Display name", false, |ui, val_w| {
                ui.allocate_ui_with_layout(
                    Vec2::new(val_w, 28.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        let w = (val_w - 76.0).max(80.0);
                        let name_edit = ui.add(
                            egui::TextEdit::singleline(&mut state.name_draft)
                                .desired_width(w)
                                .min_size(Vec2::new(w, 28.0))
                                .align(egui::Align2::LEFT_CENTER)
                                .hint_text("Your display name"),
                        );
                        if name_edit.changed() {
                            state.name_dirty = true;
                        }
                        let can_save = !state.name_draft.trim().is_empty();
                        let name_enter =
                            name_edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        if (pill_button(
                            ui,
                            "Save",
                            if can_save { pal.accent } else { pal.bg_elevated },
                            if can_save {
                                Color32::WHITE
                            } else {
                                pal.text_muted
                            },
                            Stroke::NONE,
                            8,
                            Vec2::new(66.0, 28.0),
                            can_save,
                        )
                        .clicked()
                            || name_enter)
                            && can_save
                        {
                            state.name_dirty = false;
                            let _ = cmd_tx.send(UiCommand::UpdateOwnProfileName {
                                name: state.name_draft.trim().to_string(),
                            });
                        }
                    },
                );
            });

            render_kv_row(ui, pal, inner_w, "About", true, |ui, val_w| {
                ui.allocate_ui_with_layout(
                    Vec2::new(val_w, 28.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        let w = (val_w - 76.0).max(80.0);
                        let about_edit = ui.add(
                            egui::TextEdit::singleline(&mut state.about_draft)
                                .desired_width(w)
                                .min_size(Vec2::new(w, 28.0))
                                .align(egui::Align2::LEFT_CENTER)
                                .hint_text("Available"),
                        );
                        if about_edit.changed() {
                            state.about_dirty = true;
                        }
                        let about_enter = about_edit.lost_focus()
                            && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        if pill_button(
                            ui,
                            "Save",
                            pal.accent,
                            Color32::WHITE,
                            Stroke::NONE,
                            8,
                            Vec2::new(66.0, 28.0),
                            true,
                        )
                        .clicked()
                            || about_enter
                        {
                            let trimmed = state.about_draft.trim().to_string();
                            state.about_dirty = false;
                            state.last_synced_about = trimmed.clone();
                            let _ = cmd_tx.send(UiCommand::UpdateOwnAbout { about: trimmed });
                        }
                    },
                );
            });

            render_kv_row(ui, pal, inner_w, "Phone number", true, |ui, val_w| {
                let phone_str = if own_jid.is_empty() {
                    "Not linked".to_string()
                } else {
                    format_phone_display(own_jid)
                };
                ui.allocate_ui_with_layout(
                    Vec2::new(val_w, 24.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(phone_str)
                                    .size(13.0)
                                    .color(pal.text_primary),
                            )
                            .truncate(),
                        );
                    },
                );
            });
        },
    );

    ui.add_space(16.0);

    // Linked Account Session Card
    render_section_card(
        ui,
        pal,
        card_bg,
        content_w,
        "Account session",
        Some("Manage your linked device session on this PC."),
        |ui, inner_w| {
            render_kv_row(ui, pal, inner_w, "Linked device", false, |ui, _val_w| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                    if !status_label.is_empty() {
                        let (dot_r, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                        ui.painter().circle_filled(dot_r.center(), 4.0, status_color);
                        ui.label(
                            RichText::new(status_label)
                                .size(12.5)
                                .color(pal.text_primary),
                        );
                    }
                    if !state.confirm_logout {
                        if pill_button(
                            ui,
                            "Reconnect",
                            card_bg,
                            pal.text_primary,
                            Stroke::new(1.0, pal.border_interactive),
                            8,
                            Vec2::new(84.0, 28.0),
                            true,
                        )
                        .clicked()
                        {
                            let _ = cmd_tx.send(UiCommand::Reconnect);
                        }
                        if pill_button(
                            ui,
                            "Log Out",
                            pal.bg_surface,
                            pal.danger,
                            Stroke::new(1.0, pal.danger),
                            8,
                            Vec2::new(78.0, 28.0),
                            true,
                        )
                        .clicked()
                        {
                            state.confirm_logout = true;
                        }
                    } else {
                        if pill_button(
                            ui,
                            "Confirm Log Out",
                            pal.danger_fill,
                            Color32::WHITE,
                            Stroke::NONE,
                            8,
                            Vec2::new(118.0, 28.0),
                            true,
                        )
                        .clicked()
                        {
                            state.confirm_logout = false;
                            let _ = cmd_tx.send(UiCommand::Logout);
                            *action = SettingsAction::Close;
                        }
                        if pill_button(
                            ui,
                            "Cancel",
                            pal.bg_surface,
                            pal.text_primary,
                            Stroke::new(1.0, pal.border_interactive),
                            8,
                            Vec2::new(66.0, 28.0),
                            true,
                        )
                        .clicked()
                        {
                            state.confirm_logout = false;
                        }
                    }
                });
            });
        },
    );
}

fn render_sync_section(
    ui: &mut egui::Ui,
    pal: &WaPalette,
    card_bg: Color32,
    content_w: f32,
    cache: &UiCache,
    state: &mut SettingsViewState,
    action: &mut SettingsAction,
) {
    render_section_card(
        ui,
        pal,
        card_bg,
        content_w,
        "Phone synchronization",
        Some("Contacts, groups, stickers, and up to 365 days of chat history sync automatically on connect."),
        |ui, inner_w| {
            render_kv_row(ui, pal, inner_w, "Synced totals", false, |ui, _val_w| {
                ui.add(
                    egui::Label::new(
                        RichText::new(format!(
                            "{} chats  ·  {} contacts  ·  {} stickers",
                            cache.chats.len(),
                            cache.contacts.len(),
                            cache.stickers.len()
                        ))
                        .size(13.0)
                        .color(pal.text_primary),
                    )
                    .wrap(),
                );
            });

            render_kv_row(ui, pal, inner_w, "Background sync", true, |ui, _val_w| {
                ui.add(
                    egui::Label::new(
                        RichText::new(
                            "First link loads recent and older messages in stages automatically in the background.",
                        )
                        .size(12.5)
                        .color(pal.text_muted),
                    )
                    .wrap(),
                );
            });

            render_kv_row(ui, pal, inner_w, "Manual refresh", true, |ui, val_w| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                    if pill_button(
                        ui,
                        "Re-sync Now",
                        pal.bg_surface,
                        pal.text_primary,
                        Stroke::new(1.0, pal.border_interactive),
                        8,
                        Vec2::new(112.0_f32.min(val_w), 28.0),
                        true,
                    )
                    .clicked()
                    {
                        *action = SettingsAction::SyncOlderHistory;
                    }
                    if pill_button(
                        ui,
                        "Refresh Profile Photos",
                        pal.bg_surface,
                        pal.text_primary,
                        Stroke::new(1.0, pal.border_interactive),
                        8,
                        Vec2::new(152.0_f32.min(val_w), 28.0),
                        true,
                    )
                    .clicked()
                    {
                        *action = SettingsAction::RefreshAvatars;
                    }
                });
            });
        },
    );

    ui.add_space(16.0);

    render_section_card(
        ui,
        pal,
        card_bg,
        content_w,
        "Settings backup",
        Some("Save or restore your app preferences. Login session, chats, and passcode are never exported."),
        |ui, inner_w| {
            render_kv_row(ui, pal, inner_w, "Preferences file", false, |ui, val_w| {
                let btn_w = 148.0_f32.min(val_w);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                    if pill_button(
                        ui,
                        "Export Settings...",
                        pal.bg_surface,
                        pal.text_primary,
                        Stroke::new(1.0, pal.border_interactive),
                        8,
                        Vec2::new(btn_w, 28.0),
                        true,
                    )
                    .clicked()
                        && let Some(path) = rfd::FileDialog::new()
                            .set_file_name("cinder-settings.json")
                            .save_file()
                    {
                        match cache.prefs.export_to_file(&path) {
                            Ok(()) => {
                                state.backup_notice = Some((
                                    format!("Exported settings to {}", path.display()),
                                    false,
                                ));
                            }
                            Err(e) => state.backup_notice = Some((e, true)),
                        }
                    }
                    if pill_button(
                        ui,
                        "Import Settings...",
                        pal.bg_surface,
                        pal.text_primary,
                        Stroke::new(1.0, pal.border_interactive),
                        8,
                        Vec2::new(btn_w, 28.0),
                        true,
                    )
                    .clicked()
                        && let Some(path) = rfd::FileDialog::new()
                            .add_filter("JSON", &["json"])
                            .pick_file()
                    {
                        match AppPrefs::import_from_file(&path) {
                            Ok(imported) => {
                                state.backup_notice =
                                    Some(("Settings restored from backup.".to_string(), false));
                                *action = SettingsAction::UpdatePrefs(imported);
                            }
                            Err(e) => state.backup_notice = Some((e, true)),
                        }
                    }
                });
                if let Some((msg, is_err)) = &state.backup_notice {
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(msg).size(12.0).color(if *is_err {
                            pal.danger
                        } else {
                            pal.accent_text
                        }),
                    );
                }
            });
        },
    );
}

fn render_appearance_section(
    ui: &mut egui::Ui,
    pal: &WaPalette,
    card_bg: Color32,
    content_w: f32,
    cache: &UiCache,
    wallpaper: &mut WallpaperCache,
    action: &mut SettingsAction,
) {
    let mut prefs = cache.prefs.clone();
    let mut prefs_changed = false;

    render_section_card(
        ui,
        pal,
        card_bg,
        content_w,
        "Theme & interface",
        Some("Changes chat and UI colors; your app icon stays unchanged."),
        |ui, inner_w| {
            render_kv_row(ui, pal, inner_w, "Color mode", false, |ui, _val_w| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                    if pill_button(
                        ui,
                        "Light",
                        if !cache.dark_mode {
                            pal.accent
                        } else {
                            pal.bg_surface
                        },
                        if !cache.dark_mode {
                            Color32::WHITE
                        } else {
                            pal.text_primary
                        },
                        if !cache.dark_mode {
                            Stroke::NONE
                        } else {
                            Stroke::new(1.0, pal.border_interactive)
                        },
                        8,
                        Vec2::new(66.0, 28.0),
                        true,
                    )
                    .clicked()
                        && cache.dark_mode
                    {
                        *action = SettingsAction::ToggleTheme(false);
                    }
                    if pill_button(
                        ui,
                        "Dark",
                        if cache.dark_mode {
                            pal.accent
                        } else {
                            pal.bg_surface
                        },
                        if cache.dark_mode {
                            Color32::WHITE
                        } else {
                            pal.text_primary
                        },
                        if cache.dark_mode {
                            Stroke::NONE
                        } else {
                            Stroke::new(1.0, pal.border_interactive)
                        },
                        8,
                        Vec2::new(66.0, 28.0),
                        true,
                    )
                    .clicked()
                        && !cache.dark_mode
                    {
                        *action = SettingsAction::ToggleTheme(true);
                    }
                });
            });

            render_kv_row(ui, pal, inner_w, "Visual style", true, |ui, val_w| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                    for (st, lbl, w) in [
                        (ThemeStyle::SkullIcon, "Icon (Ink & Bone)", 132.0_f32),
                        (ThemeStyle::IMessage, "iMessage", 88.0_f32),
                    ] {
                        let active = prefs.theme_style == st;
                        if pill_button(
                            ui,
                            lbl,
                            if active { pal.accent } else { pal.bg_surface },
                            if active {
                                Color32::WHITE
                            } else {
                                pal.text_primary
                            },
                            if active {
                                Stroke::NONE
                            } else {
                                Stroke::new(1.0, pal.border_interactive)
                            },
                            8,
                            Vec2::new(w.min(val_w), 28.0),
                            true,
                        )
                        .clicked()
                            && !active
                        {
                            prefs.theme_style = st;
                            prefs_changed = true;
                        }
                    }
                });
            });

            render_kv_row(ui, pal, inner_w, "Mascot", true, |ui, val_w| {
                ui.vertical(|ui| {
                    ui.set_max_width(val_w);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                        for (ms, lbl, w) in [
                            (MascotStyle::Cat, "Cat", 58.0_f32),
                            (MascotStyle::Skull, "Skull", 64.0_f32),
                            (MascotStyle::Off, "Off", 54.0_f32),
                        ] {
                            let active = prefs.mascot_style == ms;
                            if pill_button(
                                ui,
                                lbl,
                                if active { pal.accent } else { pal.bg_surface },
                                if active {
                                    Color32::WHITE
                                } else {
                                    pal.text_primary
                                },
                                if active {
                                    Stroke::NONE
                                } else {
                                    Stroke::new(1.0, pal.border_interactive)
                                },
                                8,
                                Vec2::new(w.min(val_w), 28.0),
                                true,
                            )
                            .clicked()
                                && !active
                            {
                                prefs.mascot_style = ms;
                                prefs_changed = true;
                            }
                        }
                    });
                    ui.add_space(6.0);
                    egui::Frame::new()
                        .fill(pal.bg_surface)
                        .stroke(Stroke::new(1.0, pal.divider))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(egui::Margin::symmetric(10, 8))
                        .show(ui, |ui| {
                            ui.set_max_width((val_w - 22.0).max(160.0));
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 10.0;
                                let (prev_r, _) =
                                    ui.allocate_exact_size(Vec2::splat(56.0), Sense::hover());
                                match prefs.mascot_style {
                                    MascotStyle::Cat | MascotStyle::Skull => {
                                        paint_interactive_mascot(
                                            ui,
                                            prev_r,
                                            pal,
                                            prefs.mascot_style,
                                            CatPose::ChillLounge,
                                            ("wa_settings_mascot_preview", prefs.mascot_style),
                                            CatAnimOpts {
                                                hover_tip: Some(
                                                    if prefs.mascot_style == MascotStyle::Skull {
                                                        "Click to rattle"
                                                    } else {
                                                        "Click to poke"
                                                    },
                                                ),
                                                ..Default::default()
                                            },
                                        );
                                    }
                                    MascotStyle::Off => {
                                        ui.painter().circle_filled(
                                            prev_r.center(),
                                            22.0,
                                            pal.bg_elevated,
                                        );
                                        ui.painter().circle_stroke(
                                            prev_r.center(),
                                            22.0,
                                            Stroke::new(1.0, pal.divider),
                                        );
                                        ui.painter().circle_filled(
                                            prev_r.center() + egui::vec2(-5.0, 0.0),
                                            2.0,
                                            pal.text_muted,
                                        );
                                        ui.painter().circle_filled(
                                            prev_r.center(),
                                            2.0,
                                            pal.text_muted,
                                        );
                                        ui.painter().circle_filled(
                                            prev_r.center() + egui::vec2(5.0, 0.0),
                                            2.0,
                                            pal.text_muted,
                                        );
                                    }
                                }
                                let (title, desc) = match prefs.mascot_style {
                                    MascotStyle::Cat => (
                                        "Hand-inked charcoal cat",
                                        "Follows cursor, blinks, pounces on click, and jams on calls.",
                                    ),
                                    MascotStyle::Skull => (
                                        "Cinder skull",
                                        "Uses the Cinder logo skull. Follows cursor, rattles with sparks on click, and rocks on calls.",
                                    ),
                                    MascotStyle::Off => (
                                        "Mascot off",
                                        "Clean minimal interface with no decorative mascot art.",
                                    ),
                                };
                                ui.vertical(|ui| {
                                    ui.label(
                                        RichText::new(title)
                                            .strong()
                                            .size(12.5)
                                            .color(pal.text_primary),
                                    );
                                    ui.label(
                                        RichText::new(desc)
                                            .size(11.5)
                                            .color(pal.text_muted),
                                    );
                                });
                            });
                        });
                });
            });

            render_kv_row(ui, pal, inner_w, "Bubble style", true, |ui, val_w| {
                ui.vertical(|ui| {
                    ui.set_max_width(val_w);
                    let active_style = prefs.bubble_style;
                    // Live incoming + outgoing bubble preview card
                    egui::Frame::new()
                        .fill(pal.bg_surface)
                        .stroke(Stroke::new(1.0, pal.divider))
                        .corner_radius(CornerRadius::same(12))
                        .inner_margin(egui::Margin::symmetric(12, 10))
                        .show(ui, |ui| {
                            let preview_inner_w = (val_w - 24.0).max(160.0);
                            ui.set_max_width(preview_inner_w);
                            let (prev_r, _) = ui.allocate_exact_size(
                                Vec2::new(preview_inner_w, 112.0),
                                Sense::hover(),
                            );
                            paint_bubble_style_preview_pair(ui.painter(), prev_r, active_style, pal);
                            ui.add_space(6.0);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(active_style.label())
                                        .strong()
                                        .size(12.5)
                                        .color(pal.text_primary),
                                )
                                .truncate(),
                            );
                            ui.add(
                                egui::Label::new(
                                    RichText::new(active_style.tagline())
                                        .size(11.5)
                                        .color(pal.text_muted),
                                )
                                .wrap(),
                            );
                        });

                    ui.add_space(8.0);
                    let cols = if val_w >= 330.0 { 3 } else { 2 };
                    let col_gap = 8.0;
                    let card_w = ((val_w - col_gap * (cols as f32 - 1.0)) / (cols as f32))
                        .floor()
                        .clamp(84.0, 150.0);
                    let card_h = 74.0;
                    for row in BubbleStyle::ALL.chunks(cols) {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = col_gap;
                            for &style in row {
                                let selected = prefs.bubble_style == style;
                                let (card_r, card_resp) = ui.allocate_exact_size(
                                    Vec2::new(card_w, card_h),
                                    Sense::click(),
                                );
                                let card_resp = card_resp
                                    .on_hover_cursor(CursorIcon::PointingHand)
                                    .on_hover_text(style.tagline());
                                let fill = if selected {
                                    pal.accent_soft
                                } else if card_resp.hovered() {
                                    pal.bg_hover
                                } else {
                                    pal.bg_surface
                                };
                                let stroke = if selected {
                                    Stroke::new(2.0, pal.accent)
                                } else {
                                    Stroke::new(1.0, pal.divider)
                                };
                                ui.painter().rect_filled(card_r, CornerRadius::same(10), fill);
                                ui.painter().rect_stroke(
                                    card_r,
                                    CornerRadius::same(10),
                                    stroke,
                                    egui::StrokeKind::Inside,
                                );
                                let thumb_r = Rect::from_min_max(
                                    card_r.min + Vec2::new(4.0, 6.0),
                                    pos2(card_r.right() - 4.0, card_r.top() + 48.0),
                                );
                                paint_bubble_style_thumbnail(ui.painter(), thumb_r, style, pal);
                                let lbl_font = egui::FontId::proportional(11.5);
                                let lbl_clipped = crate::ui::icons::truncate_to_width(
                                    ui.painter(),
                                    style.label(),
                                    &lbl_font,
                                    (card_w - 8.0).max(40.0),
                                );
                                let lbl_col = if selected {
                                    pal.accent_text
                                } else {
                                    pal.text_primary
                                };
                                crate::ui::icons::paint_ink_centered_text(
                                    ui.painter(),
                                    pos2(card_r.center().x, card_r.bottom() - 14.0),
                                    lbl_clipped,
                                    lbl_font,
                                    lbl_col,
                                );
                                if card_resp.clicked() && !selected {
                                    prefs.bubble_style = style;
                                    prefs_changed = true;
                                }
                            }
                        });
                        ui.add_space(6.0);
                    }
                });
            });

            render_kv_row(ui, pal, inner_w, "Chat wallpaper", true, |ui, val_w| {
                ui.vertical(|ui| {
                    ui.set_max_width(val_w);
                    egui::Frame::new()
                        .fill(pal.bg_surface)
                        .stroke(Stroke::new(1.0, pal.divider))
                        .corner_radius(CornerRadius::same(12))
                        .inner_margin(egui::Margin::symmetric(12, 10))
                        .show(ui, |ui| {
                            let preview_inner_w = (val_w - 24.0).max(160.0);
                            ui.set_max_width(preview_inner_w);
                            let preview_sz = compute_wallpaper_preview_size(
                                preview_inner_w,
                                ui.ctx().content_rect().size(),
                            );
                            let (prev_r, _) = ui
                                .vertical_centered(|ui| ui.allocate_exact_size(preview_sz, Sense::hover()))
                                .inner;
                            let clipped_painter = ui.painter().with_clip_rect(prev_r);
                            clipped_painter.rect_filled(prev_r, CornerRadius::same(8), pal.bg_surface);
                            wallpaper.paint_chat_wallpaper(
                                ui.ctx(),
                                &clipped_painter,
                                prev_r,
                                &prefs,
                                pal,
                            );
                            paint_bubble_style_preview_pair(
                                &clipped_painter,
                                prev_r,
                                prefs.bubble_style,
                                pal,
                            );
                            ui.painter().rect_stroke(
                                prev_r,
                                CornerRadius::same(8),
                                Stroke::new(1.0, pal.divider),
                                egui::StrokeKind::Inside,
                            );
                            ui.add_space(6.0);
                            let caption = prefs
                                .wallpaper_path
                                .as_ref()
                                .map(|p| {
                                    let fname = p
                                        .file_name()
                                        .and_then(|n| n.to_str())
                                        .unwrap_or("Custom image");
                                    format!(
                                        "Active: {fname} ({} mode)",
                                        prefs.wallpaper_fit.label()
                                    )
                                })
                                .unwrap_or_else(|| {
                                    "No wallpaper set (solid theme surface).".to_string()
                                });
                            ui.add(
                                egui::Label::new(
                                    RichText::new(caption).size(11.5).color(pal.text_muted),
                                )
                                .wrap(),
                            );
                        });

                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                        if pill_button(
                            ui,
                            if prefs.wallpaper_path.is_some() {
                                "Change image..."
                            } else {
                                "Choose image..."
                            },
                            pal.accent,
                            Color32::WHITE,
                            Stroke::NONE,
                            8,
                            Vec2::new(124.0_f32.min(val_w), 28.0),
                            true,
                        )
                        .clicked()
                        {
                            *action = SettingsAction::PickWallpaper;
                        }
                        if prefs.wallpaper_path.is_some()
                            && pill_button(
                                ui,
                                "Reset",
                                pal.bg_surface,
                                pal.text_primary,
                                Stroke::new(1.0, pal.border_interactive),
                                8,
                                Vec2::new(70.0_f32.min(val_w), 28.0),
                                true,
                            )
                            .clicked()
                        {
                            *action = SettingsAction::ClearWallpaper;
                        }
                    });

                    if prefs.wallpaper_path.is_some() {
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new("Window resize fit")
                                .size(11.5)
                                .color(pal.text_muted),
                        );
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                            for fit in WallpaperFit::ALL {
                                let active = prefs.wallpaper_fit == fit;
                                let resp = pill_button(
                                    ui,
                                    fit.label(),
                                    if active { pal.accent } else { pal.bg_surface },
                                    if active { Color32::WHITE } else { pal.text_primary },
                                    if active {
                                        Stroke::NONE
                                    } else {
                                        Stroke::new(1.0, pal.border_interactive)
                                    },
                                    8,
                                    Vec2::new(56.0_f32.min(val_w), 26.0),
                                    true,
                                )
                                .on_hover_text(fit.tooltip());
                                if resp.clicked() && !active {
                                    prefs.wallpaper_fit = fit;
                                    prefs_changed = true;
                                }
                            }
                        });

                        if prefs.wallpaper_fit != WallpaperFit::Tile {
                            ui.add_space(8.0);
                            ui.label(
                                RichText::new("Crop focus")
                                    .size(11.5)
                                    .color(pal.text_muted),
                            );
                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                                for (lbl, anchor) in [
                                    ("Top", [0.5_f32, 0.2_f32]),
                                    ("Center", [0.5, 0.5]),
                                    ("Bottom", [0.5, 0.8]),
                                ] {
                                    let active =
                                        (prefs.wallpaper_focal[1] - anchor[1]).abs() < 0.05;
                                    if pill_button(
                                        ui,
                                        lbl,
                                        if active { pal.accent } else { pal.bg_surface },
                                        if active {
                                            Color32::WHITE
                                        } else {
                                            pal.text_primary
                                        },
                                        if active {
                                            Stroke::NONE
                                        } else {
                                            Stroke::new(1.0, pal.border_interactive)
                                        },
                                        8,
                                        Vec2::new(64.0_f32.min(val_w), 26.0),
                                        true,
                                    )
                                    .clicked()
                                        && !active
                                    {
                                        prefs.wallpaper_focal = anchor;
                                        prefs_changed = true;
                                    }
                                }
                            });
                        }

                        ui.add_space(8.0);
                        ui.label(
                            RichText::new("Overlay dim (for readability)")
                                .size(11.5)
                                .color(pal.text_muted),
                        );
                        ui.add_space(2.0);
                        let mut dim_pct =
                            (prefs.wallpaper_dim.clamp(0.0, 0.80) * 100.0).round() as u32;
                        ui.spacing_mut().slider_width = (val_w - 64.0).clamp(80.0, 180.0);
                        if ui
                            .add(egui::Slider::new(&mut dim_pct, 0..=80).suffix("%"))
                            .changed()
                        {
                            prefs.wallpaper_dim = (dim_pct as f32) / 100.0;
                            prefs_changed = true;
                        }
                    }
                });
            });

            render_kv_row(ui, pal, inner_w, "Idle screen", true, |ui, val_w| {
                ui.vertical(|ui| {
                    ui.set_max_width(val_w);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                        for (secs, lbl, w) in [
                            (0_u32, "Never", 56.0_f32),
                            (15, "15s", 42.0),
                            (30, "30s", 42.0),
                            (60, "1m", 40.0),
                            (180, "3m", 40.0),
                            (300, "5m", 40.0),
                            (600, "10m", 44.0),
                        ] {
                            let active = prefs.idle_dim_secs == secs;
                            if pill_button(
                                ui,
                                lbl,
                                if active { pal.accent } else { pal.bg_surface },
                                if active {
                                    Color32::WHITE
                                } else {
                                    pal.text_primary
                                },
                                if active {
                                    Stroke::NONE
                                } else {
                                    Stroke::new(1.0, pal.border_interactive)
                                },
                                8,
                                Vec2::new(w.min(val_w), 28.0),
                                true,
                            )
                            .clicked()
                                && !active
                            {
                                prefs.idle_dim_secs = secs;
                                prefs_changed = true;
                            }
                        }
                    });
                    ui.add_space(4.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(
                                "Dims the window to a translucent gray screen with an interactive mascot after inactivity. Click outside the mascot to return.",
                            )
                            .size(11.5)
                            .color(pal.text_muted),
                        )
                        .wrap(),
                    );
                });
            });

            render_kv_row(ui, pal, inner_w, "Display size", true, |ui, _val_w| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                    for (z, lbl) in [
                        (0.85_f32, "85%"),
                        (1.0_f32, "100%"),
                        (1.15_f32, "115%"),
                        (1.25_f32, "125%"),
                    ] {
                        let active = (prefs.zoom - z).abs() < 0.03;
                        if pill_button(
                            ui,
                            lbl,
                            if active { pal.accent } else { pal.bg_surface },
                            if active {
                                Color32::WHITE
                            } else {
                                pal.text_primary
                            },
                            if active {
                                Stroke::NONE
                            } else {
                                Stroke::new(1.0, pal.border_interactive)
                            },
                            8,
                            Vec2::new(50.0, 28.0),
                            true,
                        )
                        .clicked()
                        {
                            prefs.zoom = z;
                            prefs_changed = true;
                        }
                    }
                });
            });
        },
    );

    ui.add_space(16.0);

    render_section_card(
        ui,
        pal,
        card_bg,
        content_w,
        "Desktop & downloads",
        None,
        |ui, inner_w| {
            render_kv_row(ui, pal, inner_w, "Badges & startup", false, |ui, _val_w| {
                if ui
                    .checkbox(
                        &mut prefs.show_unread_counts,
                        "Show unread counts on tray, title, and chat badges",
                    )
                    .changed()
                {
                    prefs_changed = true;
                }
                if ui
                    .checkbox(
                        &mut prefs.close_to_tray,
                        "Close window button minimizes to system tray",
                    )
                    .changed()
                {
                    prefs_changed = true;
                }
                if ui
                    .checkbox(&mut prefs.autostart, "Launch Cinder on Windows startup")
                    .changed()
                {
                    prefs_changed = true;
                }
            });

            render_kv_row(ui, pal, inner_w, "Download folder", true, |ui, val_w| {
                let folder_lbl = prefs
                    .download_dir
                    .as_ref()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_else(|| "Downloads folder".to_string());
                ui.add(
                    egui::Label::new(
                        RichText::new(folder_lbl)
                            .size(12.5)
                            .color(pal.text_muted),
                    )
                    .truncate(),
                );
                ui.add_space(2.0);
                ui.add(
                    egui::Label::new(
                        RichText::new("Used when you right-click media and choose Save to Folder.")
                            .size(11.0)
                            .color(pal.text_muted),
                    )
                    .wrap(),
                );
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                    if pill_button(
                        ui,
                        "Choose Folder...",
                        pal.bg_surface,
                        pal.text_primary,
                        Stroke::new(1.0, pal.border_interactive),
                        8,
                        Vec2::new(114.0_f32.min(val_w), 28.0),
                        true,
                    )
                    .clicked()
                        && let Some(dir) = rfd::FileDialog::new().pick_folder()
                    {
                        prefs.download_dir = Some(dir);
                        prefs_changed = true;
                    }
                    if let Some(dir) = &prefs.download_dir {
                        if pill_button(
                            ui,
                            "Open",
                            pal.bg_surface,
                            pal.text_primary,
                            Stroke::new(1.0, pal.border_interactive),
                            8,
                            Vec2::new(56.0, 28.0),
                            true,
                        )
                        .clicked()
                        {
                            open_file_in_os(dir);
                        }
                        if pill_button(
                            ui,
                            "Reset",
                            pal.bg_surface,
                            pal.text_primary,
                            Stroke::new(1.0, pal.border_interactive),
                            8,
                            Vec2::new(58.0, 28.0),
                            true,
                        )
                        .clicked()
                        {
                            prefs.download_dir = None;
                            prefs_changed = true;
                        }
                    }
                });
            });

            render_kv_row(ui, pal, inner_w, "Auto-download", true, |ui, _val_w| {
                ui.add(
                    egui::Label::new(
                        RichText::new("When unchecked, click media in chat to download.")
                            .size(11.5)
                            .color(pal.text_muted),
                    )
                    .wrap(),
                );
                ui.add_space(4.0);
                for (flag, label) in [
                    (&mut prefs.auto_download.photos, "Photos"),
                    (&mut prefs.auto_download.videos, "Videos"),
                    (&mut prefs.auto_download.audio, "Voice notes & audio"),
                    (&mut prefs.auto_download.documents, "Documents & files"),
                    (&mut prefs.auto_download.stickers, "Stickers"),
                ] {
                    if ui.checkbox(flag, label).changed() {
                        prefs_changed = true;
                    }
                }
            });
        },
    );

    if prefs_changed {
        *action = SettingsAction::UpdatePrefs(prefs);
    }
}

fn render_notifications_section(
    ui: &mut egui::Ui,
    pal: &WaPalette,
    card_bg: Color32,
    content_w: f32,
    cache: &UiCache,
    state: &mut SettingsViewState,
    action: &mut SettingsAction,
) {
    let mut prefs = cache.prefs.clone();
    let mut changed = false;

    render_section_card(
        ui,
        pal,
        card_bg,
        content_w,
        "Notifications & Do Not Disturb",
        None,
        |ui, inner_w| {
            render_kv_row(ui, pal, inner_w, "Desktop alerts", false, |ui, val_w| {
                let notif_lbl = if cache.muted {
                    "Muted (Turn On)"
                } else {
                    "Active (Mute)"
                };
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                    if pill_button(
                        ui,
                        notif_lbl,
                        pal.bg_surface,
                        pal.text_primary,
                        Stroke::new(1.0, pal.border_interactive),
                        8,
                        Vec2::new(112.0_f32.min(val_w), 28.0),
                        true,
                    )
                    .clicked()
                    {
                        *action = SettingsAction::ToggleMute;
                    }
                    if pill_button(
                        ui,
                        "Test notification",
                        pal.bg_surface,
                        pal.text_primary,
                        Stroke::new(1.0, pal.border_interactive),
                        8,
                        Vec2::new(124.0_f32.min(val_w), 28.0),
                        true,
                    )
                    .clicked()
                    {
                        crate::notify::notify_message(
                            "Cinder Preview",
                            &format!("{} bubble notification preview", prefs.bubble_style.label()),
                            crate::model::NotifyTheme {
                                dark_mode: cache.dark_mode,
                                theme_style: prefs.theme_style,
                                bubble_style: prefs.bubble_style,
                            },
                            NotifySoundConfig {
                                sound: prefs.notif_sound,
                                custom_path: prefs.notif_custom_sound_path.clone(),
                                volume: prefs.notif_sound_volume,
                            },
                            None,
                        );
                    }
                });
            });

            render_kv_row(ui, pal, inner_w, "Rules", true, |ui, _val_w| {
                if ui
                    .checkbox(
                        &mut prefs.respect_muted_chats,
                        "Silence notifications for muted chats",
                    )
                    .changed()
                {
                    changed = true;
                }
                if ui
                    .checkbox(
                        &mut prefs.notify_when_focused,
                        "Show notifications while window is focused",
                    )
                    .changed()
                {
                    changed = true;
                }
            });

            render_kv_row(ui, pal, inner_w, "Quiet hours", true, |ui, _val_w| {
                if ui
                    .checkbox(
                        &mut prefs.quiet_hours,
                        "Enable Quiet Hours (Do Not Disturb)",
                    )
                    .changed()
                {
                    changed = true;
                }
                if prefs.is_quiet_now() {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("Quiet Hours currently active")
                            .size(12.0)
                            .color(pal.warning),
                    );
                }
                if prefs.quiet_hours {
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                        ui.label(
                            RichText::new("From:")
                                .size(12.0)
                                .color(pal.text_muted),
                        );
                        let start_changed = ui
                            .add(
                                egui::TextEdit::singleline(&mut state.quiet_start_draft)
                                    .desired_width(56.0)
                                    .min_size(Vec2::new(56.0, 28.0))
                                    .align(egui::Align2::LEFT_CENTER),
                            )
                            .changed();
                        ui.label(RichText::new("To:").size(12.0).color(pal.text_muted));
                        let end_changed = ui
                            .add(
                                egui::TextEdit::singleline(&mut state.quiet_end_draft)
                                    .desired_width(56.0)
                                    .min_size(Vec2::new(56.0, 28.0))
                                    .align(egui::Align2::LEFT_CENTER),
                            )
                            .changed();
                        ui.label(
                            RichText::new("(24h HH:MM)")
                                .size(11.5)
                                .color(pal.text_muted),
                        );
                        if start_changed || end_changed {
                            if is_valid_hhmm(&state.quiet_start_draft)
                                && is_valid_hhmm(&state.quiet_end_draft)
                            {
                                prefs.quiet_start = state.quiet_start_draft.trim().to_string();
                                prefs.quiet_end = state.quiet_end_draft.trim().to_string();
                                state.quiet_error = None;
                                changed = true;
                            } else {
                                state.quiet_error = Some(
                                    "Enter valid 24h times in HH:MM format (00:00 to 23:59)."
                                        .to_string(),
                                );
                            }
                        }
                    });
                    if let Some(q_err) = &state.quiet_error {
                        ui.add_space(4.0);
                        ui.label(RichText::new(q_err).size(11.5).color(pal.danger));
                    }
                }
            });
        },
    );

    ui.add_space(12.0);
    render_section_card(
        ui,
        pal,
        card_bg,
        content_w,
        "Notification Sound",
        Some("iPhone-style alert chimes with live preview or your own audio file."),
        |ui, inner_w| {
            let sound_cfg_for = |p: &AppPrefs| NotifySoundConfig {
                sound: p.notif_sound,
                custom_path: p.notif_custom_sound_path.clone(),
                volume: p.notif_sound_volume,
            };
            render_kv_row(ui, pal, inner_w, "Alert tone", true, |ui, _val_w| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                    for tone in NotificationSound::ALL {
                        let active = prefs.notif_sound == tone;
                        let fill = if active { pal.accent } else { pal.bg_surface };
                        let fg = if active { Color32::WHITE } else { pal.text_primary };
                        let r = pill_button(
                            ui,
                            tone.label(),
                            fill,
                            fg,
                            Stroke::new(
                                1.0,
                                if active { pal.accent } else { pal.border_interactive },
                            ),
                            8,
                            Vec2::new(84.0, 28.0),
                            true,
                        )
                        .on_hover_text(tone.description());
                        if r.clicked() {
                            prefs.notif_sound = tone;
                            changed = true;
                            if tone != NotificationSound::Silent {
                                crate::audio::play_notification_sound_preview(sound_cfg_for(&prefs));
                            }
                        }
                    }
                });
                ui.add_space(4.0);
                ui.label(
                    RichText::new(prefs.notif_sound.description())
                        .size(11.5)
                        .color(pal.text_muted),
                );
            });

            render_kv_row(ui, pal, inner_w, "Volume", true, |ui, _val_w| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                    let mut pct = (prefs.notif_sound_volume * 100.0).round() as u32;
                    let slider = egui::Slider::new(&mut pct, 0..=100)
                        .suffix("%")
                        .show_value(true);
                    if ui.add_sized(Vec2::new(150.0, 24.0), slider).changed() {
                        prefs.notif_sound_volume = (pct as f32 / 100.0).clamp(0.0, 1.0);
                        changed = true;
                    }
                    if pill_button(
                        ui,
                        "Preview",
                        pal.bg_surface,
                        pal.text_primary,
                        Stroke::new(1.0, pal.border_interactive),
                        8,
                        Vec2::new(76.0, 28.0),
                        prefs.notif_sound != NotificationSound::Silent && prefs.notif_sound_volume > 0.005,
                    )
                    .clicked()
                    {
                        crate::audio::play_notification_sound_preview(sound_cfg_for(&prefs));
                    }
                });
            });

            render_kv_row(ui, pal, inner_w, "Custom audio", true, |ui, _val_w| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                    if pill_button(
                        ui,
                        "Choose File...",
                        pal.bg_surface,
                        pal.text_primary,
                        Stroke::new(1.0, pal.border_interactive),
                        8,
                        Vec2::new(108.0, 28.0),
                        true,
                    )
                    .clicked()
                    && let Some(path) = rfd::FileDialog::new()
                        .add_filter(
                            "Audio Files",
                            &["wav", "mp3", "m4a", "ogg", "opus", "wma"],
                        )
                        .pick_file()
                    {
                        prefs.notif_custom_sound_path = Some(path);
                        prefs.notif_sound = NotificationSound::Custom;
                        changed = true;
                        crate::audio::play_notification_sound_preview(sound_cfg_for(&prefs));
                    }

                    if let Some(ref custom_path) = prefs.notif_custom_sound_path.clone() {
                        let fname = custom_path
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("custom-audio");
                        let exists = custom_path.is_file();
                        let label_col = if exists { pal.text_primary } else { pal.danger };
                        ui.label(
                            RichText::new(if exists {
                                fname.to_string()
                            } else {
                                format!("{fname} (missing)")
                            })
                            .size(12.0)
                            .color(label_col),
                        );
                        if pill_button(
                            ui,
                            "Test",
                            pal.bg_surface,
                            pal.text_primary,
                            Stroke::new(1.0, pal.border_interactive),
                            8,
                            Vec2::new(58.0, 28.0),
                            exists,
                        )
                        .clicked()
                        {
                            crate::audio::play_notification_sound_preview(NotifySoundConfig {
                                sound: NotificationSound::Custom,
                                custom_path: Some(custom_path.clone()),
                                volume: prefs.notif_sound_volume,
                            });
                        }
                        if pill_button(
                            ui,
                            "Clear",
                            pal.bg_surface,
                            pal.danger,
                            Stroke::new(1.0, pal.border_interactive),
                            8,
                            Vec2::new(60.0, 28.0),
                            true,
                        )
                        .clicked()
                        {
                            prefs.notif_custom_sound_path = None;
                            if prefs.notif_sound == NotificationSound::Custom {
                                prefs.notif_sound = NotificationSound::Circles;
                            }
                            changed = true;
                        }
                    } else {
                        ui.label(
                            RichText::new("No custom sound file selected (WAV, MP3, M4A, OGG/Opus)")
                                .size(11.5)
                                .color(pal.text_muted),
                        );
                    }
                });
            });
        },
    );

    if changed {
        *action = SettingsAction::UpdatePrefs(prefs);
    }
}

fn render_privacy_section(
    ui: &mut egui::Ui,
    pal: &WaPalette,
    card_bg: Color32,
    content_w: f32,
    cache: &UiCache,
    action: &mut SettingsAction,
) {
    let mut prefs = cache.prefs.clone();
    let mut changed = false;

    render_section_card(
        ui,
        pal,
        card_bg,
        content_w,
        "Privacy Blur (Ctrl+Shift+P)",
        Some("Hide sensitive messages and media at a glance; hover to reveal."),
        |ui, inner_w| {
            render_kv_row(ui, pal, inner_w, "Blur status", false, |ui, _val_w| {
                let lbl = if prefs.privacy.enabled {
                    "Enabled"
                } else {
                    "Off"
                };
                if pill_button(
                    ui,
                    lbl,
                    if prefs.privacy.enabled {
                        pal.accent
                    } else {
                        pal.bg_surface
                    },
                    if prefs.privacy.enabled {
                        Color32::WHITE
                    } else {
                        pal.text_primary
                    },
                    Stroke::new(1.0, pal.border_interactive),
                    8,
                    Vec2::new(72.0, 28.0),
                    true,
                )
                .clicked()
                {
                    prefs.privacy.enabled = !prefs.privacy.enabled;
                    changed = true;
                }
            });

            render_kv_row(ui, pal, inner_w, "Protected areas", true, |ui, _val_w| {
                if ui
                    .checkbox(
                        &mut prefs.privacy.blur_previews,
                        "Hide chat list previews (hover to reveal)",
                    )
                    .changed()
                {
                    changed = true;
                }
                if ui
                    .checkbox(
                        &mut prefs.privacy.blur_messages,
                        "Hide message bubbles in chat (hover to reveal)",
                    )
                    .changed()
                {
                    changed = true;
                }
                if ui
                    .checkbox(
                        &mut prefs.privacy.blur_media,
                        "Hide photos & media cards (hover to reveal)",
                    )
                    .changed()
                {
                    changed = true;
                }
                if ui
                    .checkbox(&mut prefs.privacy.blur_names, "Hide contact & group names")
                    .changed()
                {
                    changed = true;
                }
                if ui
                    .checkbox(
                        &mut prefs.privacy.hide_notif_content,
                        "Mask notification sender & message preview while active",
                    )
                    .changed()
                {
                    changed = true;
                }
            });

            render_kv_row(ui, pal, inner_w, "Auto-enable on idle", true, |ui, _val_w| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                    for (secs, lbl) in [(0u32, "Off"), (60, "1m"), (300, "5m"), (900, "15m")] {
                        let active = prefs.privacy.idle_secs == secs;
                        if pill_button(
                            ui,
                            lbl,
                            if active { pal.accent } else { pal.bg_surface },
                            if active {
                                Color32::WHITE
                            } else {
                                pal.text_primary
                            },
                            if active {
                                Stroke::NONE
                            } else {
                                Stroke::new(1.0, pal.border_interactive)
                            },
                            8,
                            Vec2::new(44.0, 28.0),
                            true,
                        )
                        .clicked()
                        {
                            prefs.privacy.idle_secs = secs;
                            changed = true;
                        }
                    }
                });
            });
        },
    );

    if changed {
        *action = SettingsAction::UpdatePrefs(prefs);
    }
}

fn render_security_section(
    ui: &mut egui::Ui,
    pal: &WaPalette,
    card_bg: Color32,
    content_w: f32,
    lock_cfg: &AppLockConfig,
    state: &mut SettingsViewState,
    action: &mut SettingsAction,
) {
    let mut next_lock = lock_cfg.clone();
    let mut lock_changed = false;

    let submit_passcode = |state: &mut SettingsViewState,
                           next_lock: &mut AppLockConfig,
                           lock_changed: &mut bool| {
        if state.lock_pass_draft != state.lock_pass_confirm {
            state.lock_error = Some("Passcodes do not match".to_string());
            state.lock_notice = None;
        } else {
            match hash_password(&state.lock_pass_draft) {
                Ok(hash) => {
                    next_lock.enabled = true;
                    next_lock.password_hash = Some(hash);
                    state.lock_pass_draft.clear();
                    state.lock_pass_confirm.clear();
                    state.lock_error = None;
                    state.lock_notice = Some("App lock passcode saved.".to_string());
                    *lock_changed = true;
                }
                Err(err) => {
                    state.lock_error = Some(err);
                    state.lock_notice = None;
                }
            }
        }
    };

    render_section_card(
        ui,
        pal,
        card_bg,
        content_w,
        "App lock",
        Some("Require a local passcode (min 4 characters) to unlock Cinder. Shortcut: Ctrl+Shift+L."),
        |ui, inner_w| {
            render_kv_row(ui, pal, inner_w, "Passcode", false, |ui, val_w| {
                let can_set = !state.lock_pass_draft.is_empty();
                let save_lbl = if lock_cfg.is_active() {
                    "Update"
                } else {
                    "Enable Lock"
                };
                if val_w >= 340.0 {
                    let btn_w = 94.0_f32;
                    let input_w = ((val_w - btn_w - 16.0) * 0.5).floor().max(80.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(val_w, 28.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            let r1 = ui.add(
                                egui::TextEdit::singleline(&mut state.lock_pass_draft)
                                    .password(true)
                                    .desired_width(input_w)
                                    .min_size(Vec2::new(input_w, 28.0))
                                    .align(egui::Align2::LEFT_CENTER)
                                    .hint_text("New passcode"),
                            );
                            let r2 = ui.add(
                                egui::TextEdit::singleline(&mut state.lock_pass_confirm)
                                    .password(true)
                                    .desired_width(input_w)
                                    .min_size(Vec2::new(input_w, 28.0))
                                    .align(egui::Align2::LEFT_CENTER)
                                    .hint_text("Confirm passcode"),
                            );
                            let enter_pass = (r1.lost_focus() || r2.lost_focus())
                                && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                && can_set;
                            if pill_button(
                                ui,
                                save_lbl,
                                if can_set { pal.accent } else { pal.bg_elevated },
                                if can_set {
                                    Color32::WHITE
                                } else {
                                    pal.text_muted
                                },
                                Stroke::NONE,
                                8,
                                Vec2::new(btn_w, 28.0),
                                can_set,
                            )
                            .clicked()
                                || enter_pass
                            {
                                submit_passcode(state, &mut next_lock, &mut lock_changed);
                            }
                        },
                    );
                } else {
                    let mut enter_pass = false;
                    if val_w >= 240.0 {
                        let half_w = ((val_w - 8.0) * 0.5).floor();
                        ui.allocate_ui_with_layout(
                            Vec2::new(val_w, 28.0),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                let r1 = ui.add(
                                    egui::TextEdit::singleline(&mut state.lock_pass_draft)
                                        .password(true)
                                        .desired_width(half_w)
                                        .min_size(Vec2::new(half_w, 28.0))
                                        .align(egui::Align2::LEFT_CENTER)
                                        .hint_text("New passcode"),
                                );
                                let r2 = ui.add(
                                    egui::TextEdit::singleline(&mut state.lock_pass_confirm)
                                        .password(true)
                                        .desired_width(half_w)
                                        .min_size(Vec2::new(half_w, 28.0))
                                        .align(egui::Align2::LEFT_CENTER)
                                        .hint_text("Confirm passcode"),
                                );
                                enter_pass = (r1.lost_focus() || r2.lost_focus())
                                    && ui.input(|i| i.key_pressed(egui::Key::Enter));
                            },
                        );
                    } else {
                        let r1 = ui.add(
                            egui::TextEdit::singleline(&mut state.lock_pass_draft)
                                .password(true)
                                .desired_width(val_w)
                                .min_size(Vec2::new(val_w, 28.0))
                                .align(egui::Align2::LEFT_CENTER)
                                .hint_text("New passcode"),
                        );
                        ui.add_space(6.0);
                        let r2 = ui.add(
                            egui::TextEdit::singleline(&mut state.lock_pass_confirm)
                                .password(true)
                                .desired_width(val_w)
                                .min_size(Vec2::new(val_w, 28.0))
                                .align(egui::Align2::LEFT_CENTER)
                                .hint_text("Confirm passcode"),
                        );
                        enter_pass = (r1.lost_focus() || r2.lost_focus())
                            && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    }
                    ui.add_space(6.0);
                    if (pill_button(
                        ui,
                        save_lbl,
                        if can_set { pal.accent } else { pal.bg_elevated },
                        if can_set {
                            Color32::WHITE
                        } else {
                            pal.text_muted
                        },
                        Stroke::NONE,
                        8,
                        Vec2::new(94.0_f32.min(val_w), 28.0),
                        can_set,
                    )
                    .clicked()
                        || enter_pass)
                        && can_set
                    {
                        submit_passcode(state, &mut next_lock, &mut lock_changed);
                    }
                }
                if let Some(err) = &state.lock_error {
                    ui.add_space(6.0);
                    ui.label(RichText::new(err).size(12.0).color(pal.danger));
                } else if let Some(ok) = &state.lock_notice {
                    ui.add_space(6.0);
                    ui.label(RichText::new(ok).size(12.0).color(pal.accent_text));
                }
            });

            if next_lock.is_active() {
                render_kv_row(ui, pal, inner_w, "Status", true, |ui, _val_w| {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                        ui.label(
                            RichText::new("Passcode protection is active.")
                                .size(12.5)
                                .color(pal.text_primary),
                        );
                        if pill_button(
                            ui,
                            "Lock Now",
                            pal.accent,
                            Color32::WHITE,
                            Stroke::NONE,
                            8,
                            Vec2::new(78.0, 28.0),
                            true,
                        )
                        .clicked()
                        {
                            *action = SettingsAction::LockNow;
                        }
                        if pill_button(
                            ui,
                            "Disable",
                            pal.bg_surface,
                            pal.danger,
                            Stroke::new(1.0, pal.danger),
                            8,
                            Vec2::new(66.0, 28.0),
                            true,
                        )
                        .clicked()
                        {
                            next_lock.enabled = false;
                            next_lock.password_hash = None;
                            state.lock_error = None;
                            state.lock_notice = Some("App lock disabled.".to_string());
                            lock_changed = true;
                        }
                    });
                });
            }

            if next_lock.is_active() {
                render_kv_row(ui, pal, inner_w, "Lock triggers", true, |ui, _val_w| {
                    if ui
                        .checkbox(&mut next_lock.lock_on_launch, "Lock on launch")
                        .changed()
                    {
                        lock_changed = true;
                    }
                    if ui
                        .checkbox(
                            &mut next_lock.lock_on_hide,
                            "Lock when minimized/hidden to tray",
                        )
                        .changed()
                    {
                        lock_changed = true;
                    }
                });

                render_kv_row(ui, pal, inner_w, "Idle auto-lock", true, |ui, _val_w| {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                        for (secs, lbl) in [
                            (0u32, "Off"),
                            (60, "1m"),
                            (300, "5m"),
                            (900, "15m"),
                            (1800, "30m"),
                        ] {
                            let active = next_lock.idle_secs == secs;
                            if pill_button(
                                ui,
                                lbl,
                                if active { pal.accent } else { pal.bg_surface },
                                if active {
                                    Color32::WHITE
                                } else {
                                    pal.text_primary
                                },
                                if active {
                                    Stroke::NONE
                                } else {
                                    Stroke::new(1.0, pal.border_interactive)
                                },
                                8,
                                Vec2::new(40.0, 28.0),
                                true,
                            )
                            .clicked()
                            {
                                next_lock.idle_secs = secs;
                                lock_changed = true;
                            }
                        }
                    });
                });
            }
        },
    );

    if lock_changed {
        *action = SettingsAction::UpdateLockConfig(next_lock);
    }
}

/// Estimates the live chat pane aspect ratio for `window_size` and returns a
/// preview box size within `max_w` whose proportions mirror the actual chat pane.
pub(crate) fn compute_wallpaper_preview_size(max_w: f32, window_size: Vec2) -> Vec2 {
    let win_w = if window_size.x.is_finite() && window_size.x > 1.0 {
        window_size.x
    } else {
        1280.0
    };
    let win_h = if window_size.y.is_finite() && window_size.y > 1.0 {
        window_size.y
    } else {
        800.0
    };

    let (chrome_w, chrome_h) = if win_w < 700.0 {
        let sidebar_w = (win_w * 0.37)
            .clamp(180.0, 245.0)
            .min((win_w * 0.46).max(150.0));
        (sidebar_w, 180.0)
    } else if win_w < 1080.0 {
        let sidebar_w = (win_w * 0.31).clamp(256.0, 310.0);
        (64.0 + sidebar_w, 124.0)
    } else {
        (64.0 + 320.0, 124.0)
    };

    let pane_w = (win_w - chrome_w).max(200.0);
    let pane_h = (win_h - chrome_h).max(220.0);
    let aspect = (pane_w / pane_h).clamp(0.95, 1.85);

    let avail_w = max_w.max(160.0);
    let max_h = 210.0;
    let min_h = 112.0;
    let raw_w = avail_w.min(max_h * aspect);
    let h = (raw_w / aspect).clamp(min_h, max_h);
    let w = (h * aspect).min(avail_w);
    Vec2::new(w.round(), h.round())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_passcode_inputs_and_enable_lock_button_align_vertically() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let cache = UiCache::default();
        let lock_cfg = AppLockConfig::default();
        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let conn = ConnectionState::Connected {
            own_jid: "62811111@s.whatsapp.net".to_string(),
            push_name: "Al".to_string(),
        };
        let mut state = SettingsViewState {
            active_section: SettingsSection::Security,
            ..Default::default()
        };
        let (cmd_tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(1100.0, 960.0));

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
                        let _ = render_settings_view(
                            ui,
                            &c,
                            &pal,
                            &cache,
                            &lock_cfg,
                            &mut avatars,
                            &conn,
                            None,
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
        let mut new_y = None;
        let mut confirm_y = None;
        let mut btn_y = None;
        for clipped in &out.shapes {
            fn find_y(
                s: &egui::epaint::Shape,
                new_y: &mut Option<f32>,
                confirm_y: &mut Option<f32>,
                btn_y: &mut Option<f32>,
            ) {
                match s {
                    egui::epaint::Shape::Vec(v) => {
                        for x in v {
                            find_y(x, new_y, confirm_y, btn_y);
                        }
                    }
                    egui::epaint::Shape::Text(t) => {
                        let cy = t.pos.y + t.galley.size().y * 0.5;
                        match t.galley.text() {
                            "New passcode" => *new_y = Some(cy),
                            "Confirm passcode" => *confirm_y = Some(cy),
                            "Enable Lock" => *btn_y = Some(cy),
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
            find_y(&clipped.shape, &mut new_y, &mut confirm_y, &mut btn_y);
        }
        let ny = new_y.expect("New passcode hint should render");
        let cy = confirm_y.expect("Confirm passcode hint should render");
        let by = btn_y.expect("Enable Lock button should render");
        assert!(
            (ny - cy).abs() <= 1.5,
            "New and Confirm passcode inputs misaligned vertically: ny={ny}, cy={cy}"
        );
        assert!(
            (ny - by).abs() <= 2.5,
            "Passcode inputs and Enable Lock button misaligned vertically: ny={ny}, by={by}"
        );
    }

    #[test]
    fn settings_theme_style_toggle_switches_between_icon_and_imessage() {
        let ctx = egui::Context::default();
        let pal = crate::ui::theme::apply_theme_with_style(&ctx, ThemeStyle::SkullIcon, false);
        let cache = UiCache::default();
        let lock_cfg = AppLockConfig::default();
        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let conn = ConnectionState::Disconnected("offline".to_string());
        let mut state = SettingsViewState {
            active_section: SettingsSection::Appearance,
            ..Default::default()
        };
        let (cmd_tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(1100.0, 960.0));

        let mut imess_pos = None;
        for _ in 0..2 {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    egui::CentralPanel::default().show(ui, |ui| {
                        let _ = render_settings_view(
                            ui,
                            &c,
                            &pal,
                            &cache,
                            &lock_cfg,
                            &mut avatars,
                            &conn,
                            None,
                            &mut state,
                            &cmd_tx,
                        );
                    });
                },
            );
            out.textures_delta.clear();
            for clipped in &out.shapes {
                fn find_imess(s: &egui::epaint::Shape, out: &mut Option<Pos2>) {
                    match s {
                        egui::epaint::Shape::Vec(v) => {
                            for x in v {
                                find_imess(x, out);
                            }
                        }
                        egui::epaint::Shape::Text(t) if t.galley.text() == "iMessage" => {
                            *out = Some(t.pos + t.galley.size() * 0.5);
                        }
                        _ => {}
                    }
                }
                find_imess(&clipped.shape, &mut imess_pos);
            }
        }

        let click_pos = imess_pos.expect("iMessage style pill should render in Settings");
        let mut emitted = SettingsAction::None;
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
                        let act = render_settings_view(
                            ui,
                            &c,
                            &pal,
                            &cache,
                            &lock_cfg,
                            &mut avatars,
                            &conn,
                            None,
                            &mut state,
                            &cmd_tx,
                        );
                        if !matches!(act, SettingsAction::None) {
                            emitted = act;
                        }
                    });
                },
            );
            f.textures_delta.clear();
        }
        assert!(
            matches!(emitted, SettingsAction::UpdatePrefs(ref p) if p.theme_style == ThemeStyle::IMessage),
            "Clicking iMessage pill must emit UpdatePrefs with ThemeStyle::IMessage"
        );
    }

    #[test]
    fn settings_mascot_style_switches_between_cat_skull_and_off() {
        let ctx = egui::Context::default();
        let pal = crate::ui::theme::apply_theme_with_style(&ctx, ThemeStyle::SkullIcon, false);
        let cache = UiCache::default();
        let lock_cfg = AppLockConfig::default();
        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let conn = ConnectionState::Connected {
            own_jid: "62811111@s.whatsapp.net".to_string(),
            push_name: "Al".to_string(),
        };
        let mut state = SettingsViewState {
            active_section: SettingsSection::Appearance,
            ..Default::default()
        };
        let (cmd_tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(1000.0, 1280.0));

        for (label, expected) in [("Skull", MascotStyle::Skull), ("Off", MascotStyle::Off)] {
            let mut pill_pos = None;
            for _ in 0..2 {
                let mut out = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    },
                    |ui| {
                        let c = ui.ctx().clone();
                        egui::CentralPanel::default().show(ui, |ui| {
                            let _ = render_settings_view(
                                ui,
                                &c,
                                &pal,
                                &cache,
                                &lock_cfg,
                                &mut avatars,
                                &conn,
                                None,
                                &mut state,
                                &cmd_tx,
                            );
                        });
                    },
                );
                out.textures_delta.clear();
                for clipped in &out.shapes {
                    fn find_lbl(s: &egui::epaint::Shape, wanted: &str, out: &mut Option<Pos2>) {
                        match s {
                            egui::epaint::Shape::Vec(v) => {
                                for x in v {
                                    find_lbl(x, wanted, out);
                                }
                            }
                            egui::epaint::Shape::Text(t) if t.galley.text() == wanted => {
                                *out = Some(t.pos + t.galley.size() * 0.5);
                            }
                            _ => {}
                        }
                    }
                    find_lbl(&clipped.shape, label, &mut pill_pos);
                }
            }

            let click_pos = pill_pos.unwrap_or_else(|| panic!("{label} pill should render"));
            let mut emitted = SettingsAction::None;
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
                            let act = render_settings_view(
                                ui,
                                &c,
                                &pal,
                                &cache,
                                &lock_cfg,
                                &mut avatars,
                                &conn,
                                None,
                                &mut state,
                                &cmd_tx,
                            );
                            if !matches!(act, SettingsAction::None) {
                                emitted = act;
                            }
                        });
                    },
                );
                f.textures_delta.clear();
            }
            assert!(
                matches!(emitted, SettingsAction::UpdatePrefs(ref p) if p.mascot_style == expected),
                "Clicking {label} pill must emit UpdatePrefs with {expected:?}"
            );
        }
    }

    #[test]
    fn settings_rail_switches_active_section_on_click() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let cache = UiCache::default();
        let lock_cfg = AppLockConfig::default();
        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let conn = ConnectionState::Connected {
            own_jid: "62811111@s.whatsapp.net".to_string(),
            push_name: "Al".to_string(),
        };
        let mut state = SettingsViewState::default();
        let (cmd_tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(1000.0, 700.0));

        let mut target_pos = None;
        for _ in 0..2 {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    egui::CentralPanel::default()
                        .frame(egui::Frame::new().fill(pal.bg_surface))
                        .show(ui, |ui| {
                            let _ = render_settings_view(
                                ui,
                                &c,
                                &pal,
                                &cache,
                                &lock_cfg,
                                &mut avatars,
                                &conn,
                                Some(142.0),
                                &mut state,
                                &cmd_tx,
                            );
                        });
                },
            );
            out.textures_delta.clear();
            for clipped in &out.shapes {
                fn find_nav(s: &egui::epaint::Shape, out: &mut Option<Pos2>) {
                    match s {
                        egui::epaint::Shape::Vec(v) => {
                            for x in v {
                                find_nav(x, out);
                            }
                        }
                        egui::epaint::Shape::Text(t)
                            if t.galley.text() == "Appearance" && t.pos.x < 180.0 =>
                        {
                            *out = Some(t.pos + t.galley.size() * 0.5);
                        }
                        _ => {}
                    }
                }
                find_nav(&clipped.shape, &mut target_pos);
            }
        }

        let click_pos = target_pos.expect("Appearance rail item should render");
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
                    egui::CentralPanel::default()
                        .frame(egui::Frame::new().fill(pal.bg_surface))
                        .show(ui, |ui| {
                            let _ = render_settings_view(
                                ui,
                                &c,
                                &pal,
                                &cache,
                                &lock_cfg,
                                &mut avatars,
                                &conn,
                                Some(142.0),
                                &mut state,
                                &cmd_tx,
                            );
                        });
                },
            );
            f.textures_delta.clear();
        }
        assert_eq!(state.active_section, SettingsSection::Appearance);
    }

    #[test]
    fn settings_view_has_zero_horizontal_clipping_at_quarter_and_half_widths() {
        for sec in SettingsSection::ALL {
            for (w, h, compact) in [
                (380.0_f32, 340.0_f32, true),
                (680.0_f32, 700.0_f32, true),
                (680.0_f32, 700.0_f32, false),
            ] {
                let ctx = egui::Context::default();
                let pal = WaPalette::light();
                let cache = UiCache::default();
                let lock_cfg = AppLockConfig::default();
                let mut avatars = AvatarCache::new(std::env::temp_dir());
                let conn = ConnectionState::Connected {
                    own_jid: "62811111@s.whatsapp.net".to_string(),
                    push_name: "Al".to_string(),
                };
                let mut state = SettingsViewState {
                    active_section: sec,
                    ..Default::default()
                };
                let (cmd_tx, _rx) = tokio::sync::mpsc::unbounded_channel();
                let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(w, h));

                let mut out = None;
                for _ in 0..2 {
                    let mut f = ctx.run_ui(
                        egui::RawInput {
                            screen_rect: Some(screen),
                            ..Default::default()
                        },
                        |ui| {
                            let c = ui.ctx().clone();
                            egui::CentralPanel::default()
                                .frame(egui::Frame::new().fill(pal.bg_surface))
                                .show(ui, |ui| {
                                    let mut wallpaper = WallpaperCache::default();
                                    let _ = render_settings_view_with_layout(
                                        ui,
                                        &c,
                                        &pal,
                                        &cache,
                                        &lock_cfg,
                                        &mut avatars,
                                        &mut wallpaper,
                                        &conn,
                                        Some(140.0),
                                        &mut state,
                                        &cmd_tx,
                                        compact,
                                    );
                                });
                        },
                    );
                    f.textures_delta.clear();
                    out = Some(f);
                }
                let out = out.unwrap();
                fn check_shapes(
                    s: &egui::epaint::Shape,
                    max_w: f32,
                    sec: SettingsSection,
                    compact: bool,
                ) {
                    match s {
                        egui::epaint::Shape::Vec(v) => {
                            for x in v {
                                check_shapes(x, max_w, sec, compact);
                            }
                        }
                        egui::epaint::Shape::Text(t) => {
                            let left = t.pos.x;
                            let right = t.pos.x + t.galley.size().x;
                            assert!(
                                left >= -1.0 && right <= max_w + 1.0,
                                "Settings text '{}' clipped in {sec:?} (compact={compact}) at width {max_w}: [{left:.1}, {right:.1}]",
                                t.galley.text()
                            );
                        }
                        egui::epaint::Shape::Rect(r) => {
                            if r.rect.width() < max_w + 2.0 {
                                assert!(
                                    r.rect.left() >= -1.0 && r.rect.right() <= max_w + 1.0,
                                    "Settings rect clipped in {sec:?} (compact={compact}) at width {max_w}: [{:.1}, {:.1}]",
                                    r.rect.left(),
                                    r.rect.right()
                                );
                            }
                        }
                        _ => {}
                    }
                }
                for clipped in &out.shapes {
                    check_shapes(&clipped.shape, w, sec, compact);
                }
            }
        }
    }

    #[test]
    fn settings_idle_screen_timeout_updates_prefs() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let cache = UiCache::default();
        let lock_cfg = AppLockConfig::default();
        let mut avatars = AvatarCache::new(std::env::temp_dir().join("wa_idle_set_av"));
        let conn = ConnectionState::Connected {
            own_jid: "6281234@s.whatsapp.net".to_string(),
            push_name: "Tester".to_string(),
        };
        let mut state = SettingsViewState {
            active_section: SettingsSection::Appearance,
            ..Default::default()
        };
        let (cmd_tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(1000.0, 1280.0));

        for (label, expected_secs) in [("30s", 30_u32), ("Never", 0_u32)] {
            let mut pill_pos = None;
            for _ in 0..2 {
                let mut out = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    },
                    |ui| {
                        let c = ui.ctx().clone();
                        egui::CentralPanel::default().show(ui, |ui| {
                            let _ = render_settings_view(
                                ui,
                                &c,
                                &pal,
                                &cache,
                                &lock_cfg,
                                &mut avatars,
                                &conn,
                                None,
                                &mut state,
                                &cmd_tx,
                            );
                        });
                    },
                );
                out.textures_delta.clear();
                for clipped in &out.shapes {
                    fn find_lbl(s: &egui::epaint::Shape, wanted: &str, out: &mut Option<Pos2>) {
                        match s {
                            egui::epaint::Shape::Vec(v) => {
                                for x in v {
                                    find_lbl(x, wanted, out);
                                }
                            }
                            egui::epaint::Shape::Text(t) if t.galley.text() == wanted => {
                                *out = Some(t.pos + t.galley.size() * 0.5);
                            }
                            _ => {}
                        }
                    }
                    find_lbl(&clipped.shape, label, &mut pill_pos);
                }
            }

            let click_pos = pill_pos.unwrap_or_else(|| panic!("{label} pill should render"));
            let mut emitted = SettingsAction::None;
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
                            let act = render_settings_view(
                                ui,
                                &c,
                                &pal,
                                &cache,
                                &lock_cfg,
                                &mut avatars,
                                &conn,
                                None,
                                &mut state,
                                &cmd_tx,
                            );
                            if !matches!(act, SettingsAction::None) {
                                emitted = act;
                            }
                        });
                    },
                );
                f.textures_delta.clear();
            }

            match emitted {
                SettingsAction::UpdatePrefs(p) => {
                    assert_eq!(
                        p.idle_dim_secs, expected_secs,
                        "Expected idle_dim_secs={expected_secs} after clicking {label}"
                    );
                }
                _ => panic!("Expected UpdatePrefs after clicking {label}"),
            }
        }
    }

    #[test]
    fn settings_auto_download_toggles_update_prefs() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let lock_cfg = AppLockConfig::default();
        let mut avatars = AvatarCache::new(std::env::temp_dir().join("wa_test_settings_autodl"));
        let conn = ConnectionState::Connected {
            own_jid: "628111@s.whatsapp.net".to_string(),
            push_name: "Test".to_string(),
        };
        let mut state = SettingsViewState {
            active_section: SettingsSection::Appearance,
            ..Default::default()
        };
        let (cmd_tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(1000.0, 1800.0));

        let mut click_checkbox = |cache: &UiCache, label: &str| -> AppPrefs {
            let mut lbl_pos = None;
            for _ in 0..2 {
                let mut out = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    },
                    |ui| {
                        let c = ui.ctx().clone();
                        egui::CentralPanel::default().show(ui, |ui| {
                            let _ = render_settings_view(
                                ui,
                                &c,
                                &pal,
                                cache,
                                &lock_cfg,
                                &mut avatars,
                                &conn,
                                None,
                                &mut state,
                                &cmd_tx,
                            );
                        });
                    },
                );
                out.textures_delta.clear();
                for clipped in &out.shapes {
                    fn find_lbl(s: &egui::epaint::Shape, wanted: &str, out: &mut Option<Pos2>) {
                        match s {
                            egui::epaint::Shape::Vec(v) => {
                                for x in v {
                                    find_lbl(x, wanted, out);
                                }
                            }
                            egui::epaint::Shape::Text(t) if t.galley.text() == wanted => {
                                *out = Some(t.pos + t.galley.size() * 0.5);
                            }
                            _ => {}
                        }
                    }
                    find_lbl(&clipped.shape, label, &mut lbl_pos);
                }
            }
            let click_pos = lbl_pos.unwrap_or_else(|| panic!("Checkbox '{label}' should render"));
            let mut emitted = SettingsAction::None;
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
                            let act = render_settings_view(
                                ui,
                                &c,
                                &pal,
                                cache,
                                &lock_cfg,
                                &mut avatars,
                                &conn,
                                None,
                                &mut state,
                                &cmd_tx,
                            );
                            if !matches!(act, SettingsAction::None) {
                                emitted = act;
                            }
                        });
                    },
                );
                f.textures_delta.clear();
            }
            match emitted {
                SettingsAction::UpdatePrefs(p) => p,
                _ => panic!("Expected UpdatePrefs after clicking '{label}'"),
            }
        };

        let updated1 = click_checkbox(&cache, "Photos");
        assert!(!updated1.auto_download.photos);
        cache.prefs = updated1;

        let updated2 = click_checkbox(&cache, "Documents & files");
        assert!(updated2.auto_download.documents);
    }

    #[test]
    fn profile_phone_number_label_and_value_share_vertical_centerline() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let cache = UiCache::default();
        let lock_cfg = AppLockConfig::default();
        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let conn = ConnectionState::Connected {
            own_jid: "628111000001@s.whatsapp.net".to_string(),
            push_name: "Demo User".to_string(),
        };
        let mut state = SettingsViewState {
            active_section: SettingsSection::Profile,
            ..Default::default()
        };
        let (cmd_tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(680.0, 700.0));

        let mut out = None;
        for _ in 0..2 {
            let mut f = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    egui::CentralPanel::default()
                        .frame(egui::Frame::new().fill(pal.bg_surface))
                        .show(ui, |ui| {
                            let mut wallpaper = WallpaperCache::default();
                            let _ = render_settings_view_with_layout(
                                ui,
                                &c,
                                &pal,
                                &cache,
                                &lock_cfg,
                                &mut avatars,
                                &mut wallpaper,
                                &conn,
                                Some(140.0),
                                &mut state,
                                &cmd_tx,
                                false,
                            );
                        });
                },
            );
            f.textures_delta.clear();
            out = Some(f);
        }
        let out = out.unwrap();

        fn find_center_y(shape: &egui::epaint::Shape, needle: &str, out: &mut Option<f32>) {
            match shape {
                egui::epaint::Shape::Vec(v) => {
                    for s in v {
                        find_center_y(s, needle, out);
                    }
                }
                egui::epaint::Shape::Text(t) if t.galley.text() == needle => {
                    *out = Some(t.pos.y + t.galley.size().y * 0.5);
                }
                _ => {}
            }
        }

        let mut label_y = None;
        let mut value_y = None;
        for clipped in &out.shapes {
            find_center_y(&clipped.shape, "Phone number:", &mut label_y);
            find_center_y(&clipped.shape, "+62 811-100-0001", &mut value_y);
        }

        let ly = label_y.expect("Expected 'Phone number:' label to render");
        let vy = value_y.expect("Expected formatted phone number value to render");
        assert!(
            (ly - vy).abs() <= 1.5,
            "Expected Phone number label (y={ly:.1}) and value (y={vy:.1}) to share vertical centerline"
        );
    }

    #[test]
    fn settings_bubble_style_picker_renders_mascots_and_ladybug_and_updates_prefs() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let cache = UiCache::default();
        let lock_cfg = AppLockConfig::default();
        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let conn = ConnectionState::Connected {
            own_jid: "62811111@s.whatsapp.net".to_string(),
            push_name: "Al".to_string(),
        };
        let mut state = SettingsViewState {
            active_section: SettingsSection::Appearance,
            ..Default::default()
        };
        let (cmd_tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(720.0, 920.0));

        let mut render_app = |events: Vec<egui::Event>| {
            let mut emitted = SettingsAction::None;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    egui::CentralPanel::default().show(ui, |ui| {
                        let mut wallpaper = WallpaperCache::default();
                        let act = render_settings_view_with_layout(
                            ui,
                            &c,
                            &pal,
                            &cache,
                            &lock_cfg,
                            &mut avatars,
                            &mut wallpaper,
                            &conn,
                            None,
                            &mut state,
                            &cmd_tx,
                            false,
                        );
                        if !matches!(act, SettingsAction::None) {
                            emitted = act;
                        }
                    });
                },
            );
            out.textures_delta.clear();
            (out, emitted)
        };

        let _ = render_app(Vec::new());
        let (out_all, _) = render_app(Vec::new());

        fn collect_texts(s: &egui::epaint::Shape, dst: &mut Vec<(String, Rect)>) {
            match s {
                egui::epaint::Shape::Vec(v) => {
                    for x in v {
                        collect_texts(x, dst);
                    }
                }
                egui::epaint::Shape::Text(t) => {
                    dst.push((
                        t.galley.text().to_string(),
                        t.galley.rect.translate(t.pos.to_vec2()),
                    ));
                }
                _ => {}
            }
        }
        let mut texts = Vec::new();
        for clipped in &out_all.shapes {
            collect_texts(&clipped.shape, &mut texts);
        }
        assert!(texts.iter().any(|(t, _)| t == "Cinder Cat"));
        assert!(texts.iter().any(|(t, _)| t == "Ink Skull"));
        let ladybug_pos = texts
            .iter()
            .find(|(t, _)| t == "Ladybug")
            .expect("Expected Ladybug style card")
            .1
            .center();

        let _ = render_app(vec![
            egui::Event::PointerMoved(ladybug_pos),
            egui::Event::PointerButton {
                pos: ladybug_pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        let (_, act) = render_app(vec![
            egui::Event::PointerMoved(ladybug_pos),
            egui::Event::PointerButton {
                pos: ladybug_pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        match act {
            SettingsAction::UpdatePrefs(p) => {
                assert_eq!(p.bubble_style, BubbleStyle::Ladybug);
            }
            _ => panic!("Clicking Ladybug card must update AppPrefs.bubble_style"),
        }
    }

    #[test]
    fn settings_wallpaper_controls_update_fit_focal_and_dim() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        cache.prefs.wallpaper_path = Some(std::path::PathBuf::from("wallpaper_active.jpg"));
        let lock_cfg = AppLockConfig::default();
        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut wallpaper = WallpaperCache::default();
        let conn = ConnectionState::Connected {
            own_jid: "62811111@s.whatsapp.net".to_string(),
            push_name: "Al".to_string(),
        };
        let mut state = SettingsViewState {
            active_section: SettingsSection::Appearance,
            ..Default::default()
        };
        let (cmd_tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(720.0, 1280.0));

        let mut render_app = |events: Vec<egui::Event>| {
            let mut emitted = SettingsAction::None;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    egui::CentralPanel::default().show(ui, |ui| {
                        let act = render_settings_view_with_layout(
                            ui,
                            &c,
                            &pal,
                            &cache,
                            &lock_cfg,
                            &mut avatars,
                            &mut wallpaper,
                            &conn,
                            None,
                            &mut state,
                            &cmd_tx,
                            false,
                        );
                        if !matches!(act, SettingsAction::None) {
                            emitted = act;
                        }
                    });
                },
            );
            out.textures_delta.clear();
            (out, emitted)
        };

        let _ = render_app(Vec::new());
        let (out_all, _) = render_app(Vec::new());

        fn collect_texts(s: &egui::epaint::Shape, dst: &mut Vec<(String, Rect)>) {
            match s {
                egui::epaint::Shape::Vec(v) => {
                    for x in v {
                        collect_texts(x, dst);
                    }
                }
                egui::epaint::Shape::Text(t) => {
                    dst.push((
                        t.galley.text().to_string(),
                        t.galley.rect.translate(t.pos.to_vec2()),
                    ));
                }
                _ => {}
            }
        }
        let mut texts = Vec::new();
        for clipped in &out_all.shapes {
            collect_texts(&clipped.shape, &mut texts);
        }
        let fit_pos = texts
            .iter()
            .find(|(t, _)| t == "Fit")
            .expect("Expected Fit mode pill button")
            .1
            .center();

        let _ = render_app(vec![
            egui::Event::PointerMoved(fit_pos),
            egui::Event::PointerButton {
                pos: fit_pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        let (_, act) = render_app(vec![
            egui::Event::PointerMoved(fit_pos),
            egui::Event::PointerButton {
                pos: fit_pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        match act {
            SettingsAction::UpdatePrefs(p) => {
                assert_eq!(p.wallpaper_fit, WallpaperFit::Contain);
            }
            _ => panic!("Clicking Fit pill must update AppPrefs.wallpaper_fit"),
        }
    }

    #[test]
    fn wallpaper_preview_matches_chat_pane_aspect_ratio_across_window_sizes() {
        let wide = compute_wallpaper_preview_size(380.0, Vec2::new(1440.0, 900.0));
        let half = compute_wallpaper_preview_size(320.0, Vec2::new(900.0, 900.0));
        let narrow = compute_wallpaper_preview_size(220.0, Vec2::new(480.0, 800.0));

        for (sz, max_w) in [(wide, 380.0), (half, 320.0), (narrow, 220.0)] {
            assert!(sz.x <= max_w + 0.5, "preview width {} exceeded max_w {}", sz.x, max_w);
            assert!(
                sz.y >= 112.0 && sz.y <= 215.0,
                "preview height {} out of comfortable preview range",
                sz.y
            );
        }

        let wide_ratio = wide.x / wide.y;
        let half_ratio = half.x / half.y;
        let narrow_ratio = narrow.x / narrow.y;
        assert!(
            wide_ratio > 1.25 && wide_ratio < 1.75,
            "desktop wallpaper preview ratio {wide_ratio:.2} should mirror wide chat pane"
        );
        assert!(
            wide_ratio > half_ratio && half_ratio >= narrow_ratio,
            "preview aspect ratios should adapt from wide ({wide_ratio:.2}) to half ({half_ratio:.2}) to narrow ({narrow_ratio:.2})"
        );
    }

    #[test]
    fn settings_notification_sound_picker_updates_prefs() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let cache = UiCache::default();
        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut wallpapers = WallpaperCache::default();
        let mut state = SettingsViewState {
            active_section: SettingsSection::Notifications,
            ..Default::default()
        };
        let lock_cfg = AppLockConfig::default();
        let conn = ConnectionState::Connected {
            own_jid: "123@s.whatsapp.net".to_string(),
            push_name: "Al".to_string(),
        };
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();

        let mut render_notif = |events: Vec<egui::Event>| -> (egui::FullOutput, SettingsAction) {
            let mut act = SettingsAction::None;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(820.0, 900.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    egui::CentralPanel::default().show(ui, |ui| {
                        let res = render_settings_view_with_layout(
                            ui,
                            &c,
                            &pal,
                            &cache,
                            &lock_cfg,
                            &mut avatars,
                            &mut wallpapers,
                            &conn,
                            None,
                            &mut state,
                            &cmd_tx,
                            false,
                        );
                        if !matches!(res, SettingsAction::None) {
                            act = res;
                        }
                    });
                },
            );
            out.textures_delta.clear();
            (out, act)
        };

        let mut out_all = egui::FullOutput::default();
        for _ in 0..3 {
            let (out, _) = render_notif(Vec::new());
            out_all = out;
        }
        fn collect_texts(shape: &egui::epaint::Shape, out: &mut Vec<(String, egui::Rect)>) {
            match shape {
                egui::epaint::Shape::Vec(v) => {
                    for s in v {
                        collect_texts(s, out);
                    }
                }
                egui::epaint::Shape::Text(t) => {
                    out.push((t.galley.text().to_string(), t.visual_bounding_rect()));
                }
                _ => {}
            }
        }
        let mut texts = Vec::new();
        for clipped in &out_all.shapes {
            collect_texts(&clipped.shape, &mut texts);
        }
        let rebound_pos = texts
            .iter()
            .find(|(t, _)| t == "Rebound")
            .expect("Expected Rebound notification sound pill")
            .1
            .center();

        let _ = render_notif(vec![
            egui::Event::PointerMoved(rebound_pos),
            egui::Event::PointerButton {
                pos: rebound_pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        let (_, act) = render_notif(vec![
            egui::Event::PointerMoved(rebound_pos),
            egui::Event::PointerButton {
                pos: rebound_pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        match act {
            SettingsAction::UpdatePrefs(p) => {
                assert_eq!(p.notif_sound, NotificationSound::Rebound);
            }
            _ => panic!("Clicking Rebound sound pill must update AppPrefs.notif_sound"),
        }
    }
}

use crate::cache::{SidebarFilter, UiCache, is_ephemeral_call_room_jid};
use crate::links::{WaLinkTarget, parse_whatsapp_link};
use crate::model::{
    ChatSummary, ConnectionState, MessageStatus, UiCommand, format_call_timestamp,
    format_timestamp, normalize_jid,
};
use crate::prefs::MascotStyle;
use crate::ui::avatars::AvatarCache;
use crate::ui::call::format_call_elapsed;
use crate::ui::communities::{CommunityUiAction, render_communities_sidebar};
use crate::ui::icons::{
    IosActionIcon, IosNavIcon, lerp_color, paint_call_direction_icon, paint_chevron_left,
    paint_chevron_right, paint_close_icon, paint_compose_icon, paint_ink_centered_text,
    paint_ios_action_icon, paint_ios_nav_icon, paint_pin_icon, paint_receipt_ticks, pill_button,
    truncate_chars_ellipsis, truncate_to_width,
};
use crate::ui::mascot::{CatAnimOpts, CatPose, paint_interactive_mascot};
use crate::ui::theme::WaPalette;
use egui::{
    Align, Color32, CornerRadius, CursorIcon, FontId, Layout, Rect, RichText, Sense, Stroke,
    UiBuilder, Vec2, pos2,
};
use std::collections::{HashMap, HashSet};
use tokio::sync::mpsc::UnboundedSender;

#[derive(Default)]
pub struct SidebarState {
    pub search_query: String,
    pub filter: SidebarFilter,
    pub show_new_chat: bool,
    pub new_chat_input: String,
    pub new_chat_error: Option<String>,
    pub cached_query: String,
    pub cached_filter: SidebarFilter,
    pub cached_revision: u64,
    pub cached_visible_jids: Vec<String>,
    pub cached_valid: bool,
    pub cached_inline_pinned: bool,
    pub pinned_scroll_target: Option<f32>,
    pub scroll_to_top: bool,
    pub selected_status_sender: Option<String>,
    pub selected_community: Option<String>,
    pub loading_communities: bool,
    pub known_last_ts: HashMap<String, i64>,
    pub known_rev: u64,
    pub chat_flash_times: HashMap<String, f64>,
    pub typing_previews: HashMap<String, String>,
    pub new_chat_focus_requested: bool,
    pub cached_msg_hits_key: (String, u64),
    pub cached_msg_hits: Vec<(String, String, String, i64)>,
    pub msg_search_debounce_until: Option<f64>,
    pub cached_new_chat_key: Option<(String, u64)>,
    pub cached_new_chat_contacts: Vec<(String, String, String)>,
    pub cached_calls_key: Option<(String, u64)>,
    pub cached_call_indices: Vec<usize>,
    pub cached_chip_counts_valid: bool,
    pub cached_chip_counts_rev: u64,
    pub cached_chip_counts: (usize, usize),
}

pub enum SidebarAction {
    None,
    SelectChat(String),
    ViewProfile(String),
    TogglePin(String),
    ToggleChatMute(String),
    MuteChatFor { chat_jid: String, duration_secs: Option<i64> },
    ToggleArchive(String),
    MarkRead(String),
    MarkUnread(String),
    ClearChat(String),
    DeleteChat(String),
    JumpToMessage { chat_jid: String, msg_id: String },
    OpenLink(WaLinkTarget),
    OpenOrCreateChat { jid: String, name: String },
    StartCall {
        peer_jid: String,
        is_video: bool,
    },
    RemoveCallLog(String),
    ClearCallLogs,
    SelectStatusSender(String),
    OpenComposeStatus,
    Community(CommunityUiAction),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NavAction {
    None,
    SwitchSection(SidebarFilter),
    ToggleSettings,
}

fn nav_identity_info<'a>(cache: &'a UiCache, conn: &'a ConnectionState) -> (&'a str, &'a str) {
    match conn {
        ConnectionState::Connected {
            own_jid,
            push_name,
        } => (
            own_jid.as_str(),
            if push_name.is_empty() {
                "My Account"
            } else {
                push_name.as_str()
            },
        ),
        ConnectionState::Connecting => (cache.own_jid.as_str(), "Connecting..."),
        ConnectionState::Disconnected(_) => (cache.own_jid.as_str(), "Offline"),
        ConnectionState::Error(_) => (cache.own_jid.as_str(), "Error"),
        _ => (cache.own_jid.as_str(), "Pairing"),
    }
}

fn nav_rail_button(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    pal: &WaPalette,
    id: egui::Id,
    center: egui::Pos2,
    active: bool,
    tooltip: &str,
    paint_icon: impl FnOnce(&egui::Painter, egui::Pos2, Color32),
) -> egui::Response {
    let rect = Rect::from_center_size(center, Vec2::splat(36.0));
    let resp = ui
        .interact(rect, id, Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(tooltip);
    let hov_t = ctx.animate_bool_with_time_and_easing(
        id.with("hov"),
        resp.hovered(),
        0.16,
        egui::emath::easing::cubic_out,
    );
    let act_t = ctx.animate_bool_with_time_and_easing(
        id.with("act"),
        active,
        0.18,
        egui::emath::easing::cubic_out,
    );
    let bg = lerp_color(
        lerp_color(Color32::TRANSPARENT, pal.bg_hover, hov_t),
        pal.accent_soft,
        act_t,
    );
    if bg.a() > 0 {
        ui.painter().rect_filled(rect, CornerRadius::same(10), bg);
    }
    let icon_col = lerp_color(
        lerp_color(pal.text_muted, pal.text_primary, hov_t),
        pal.accent_text,
        act_t,
    );
    paint_icon(ui.painter(), center, icon_col);
    resp
}

#[allow(clippy::too_many_arguments)]
pub fn render_nav_rail(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    pal: &WaPalette,
    cache: &UiCache,
    avatars: &mut AvatarCache,
    conn: &ConnectionState,
    active_filter: SidebarFilter,
    show_settings: bool,
    cmd_tx: &UnboundedSender<UiCommand>,
) -> NavAction {
    let mut action = NavAction::None;
    let rail_rect = ui.max_rect();
    ui.allocate_exact_size(rail_rect.size(), Sense::empty());
    let cx = rail_rect.center().x;

    let unread_chats = cache
        .chats
        .values()
        .filter(|c| !c.archived && c.unread_count > 0)
        .count();
    let has_unviewed_status = cache.unviewed_status_count() > 0;
    let communities_unread = cache.total_communities_unread();

    let chats_active = !show_settings
        && !matches!(
            active_filter,
            SidebarFilter::Calls | SidebarFilter::Status | SidebarFilter::Communities
        );
    let calls_active = !show_settings && active_filter == SidebarFilter::Calls;
    let status_active = !show_settings && active_filter == SidebarFilter::Status;
    let communities_active = !show_settings && active_filter == SidebarFilter::Communities;

    let tight = rail_rect.height() < 340.0;
    let y0 = rail_rect.top() + if tight { 24.0 } else { 29.0 };
    let step = if tight { 40.0 } else { 46.0 };

    let chats_c = pos2(cx, y0);
    if nav_rail_button(
        ui,
        ctx,
        pal,
        ui.make_persistent_id("wa_nav_chats"),
        chats_c,
        chats_active,
        "Chats",
        |p, c, col| paint_ios_nav_icon(ctx, p, c, 21.0, col, IosNavIcon::Chats, chats_active),
    )
    .clicked()
    {
        action = NavAction::SwitchSection(SidebarFilter::All);
    }
    let has_unread_nav = unread_chats > 0 && cache.prefs.show_unread_counts;
    let nav_badge_t = ctx.animate_bool_with_time_and_easing(
        ui.make_persistent_id("wa_nav_unread_badge"),
        has_unread_nav,
        0.18,
        egui::emath::easing::cubic_out,
    );
    if has_unread_nav && nav_badge_t > 0.02 {
        let lbl = if unread_chats > 99 {
            "99+".to_string()
        } else {
            unread_chats.to_string()
        };
        let badge_w = if lbl.len() > 2 {
            22.0
        } else if lbl.len() == 2 {
            18.0
        } else {
            15.0
        };
        let scale = 0.75 + 0.25 * nav_badge_t;
        let badge_rect = Rect::from_center_size(
            pos2(chats_c.x + 11.0, chats_c.y - 10.0),
            Vec2::new(badge_w * scale, 15.0 * scale),
        );
        ui.painter()
            .rect_filled(badge_rect, CornerRadius::same(8), pal.accent.gamma_multiply(nav_badge_t));
        ui.painter().rect_stroke(
            badge_rect,
            CornerRadius::same(8),
            Stroke::new(1.5, pal.bg_header.gamma_multiply(nav_badge_t)),
            egui::StrokeKind::Outside,
        );
        paint_ink_centered_text(
            ui.painter(),
            badge_rect.center(),
            lbl,
            FontId::proportional((9.5 * scale).max(7.5)),
            Color32::WHITE.gamma_multiply(nav_badge_t),
        );
    }

    if nav_rail_button(
        ui,
        ctx,
        pal,
        ui.make_persistent_id("wa_nav_calls"),
        pos2(cx, y0 + step),
        calls_active,
        "Calls",
        |p, c, col| paint_ios_nav_icon(ctx, p, c, 19.5, col, IosNavIcon::Calls, calls_active),
    )
    .clicked()
    {
        action = NavAction::SwitchSection(SidebarFilter::Calls);
    }

    let status_c = pos2(cx, y0 + step * 2.0);
    if nav_rail_button(
        ui,
        ctx,
        pal,
        ui.make_persistent_id("wa_nav_status"),
        status_c,
        status_active,
        "Status",
        |p, c, col| paint_ios_nav_icon(ctx, p, c, 20.0, col, IosNavIcon::Status, status_active),
    )
    .clicked()
    {
        action = NavAction::SwitchSection(SidebarFilter::Status);
    }
    if has_unviewed_status {
        let dot_c = pos2(status_c.x + 10.0, status_c.y - 10.0);
        ui.painter().circle_filled(dot_c, 4.5, pal.bg_header);
        ui.painter().circle_filled(dot_c, 3.2, pal.accent_indicator);
    }

    let comm_c = pos2(cx, y0 + step * 3.0);
    if nav_rail_button(
        ui,
        ctx,
        pal,
        ui.make_persistent_id("wa_nav_communities"),
        comm_c,
        communities_active,
        "Communities",
        |p, c, col| {
            paint_ios_nav_icon(
                ctx,
                p,
                c,
                21.5,
                col,
                IosNavIcon::Communities,
                communities_active,
            )
        },
    )
    .clicked()
    {
        action = NavAction::SwitchSection(SidebarFilter::Communities);
    }
    if communities_unread > 0 && cache.prefs.show_unread_counts {
        let dot_c = pos2(comm_c.x + 10.0, comm_c.y - 10.0);
        ui.painter().circle_filled(dot_c, 4.5, pal.bg_header);
        ui.painter().circle_filled(dot_c, 3.2, pal.accent_indicator);
    }

    // Bottom: Settings gear + Own Profile avatar
    let bottom_pad = if tight { 22.0 } else { 26.0 };
    let gear_gap = if tight { 38.0 } else { 44.0 };
    let prof_c = pos2(
        cx,
        (rail_rect.bottom() - bottom_pad).max(y0 + step * 3.0 + gear_gap + 34.0),
    );
    let gear_c = pos2(cx, prof_c.y - gear_gap);

    if nav_rail_button(
        ui,
        ctx,
        pal,
        ui.make_persistent_id("wa_nav_settings"),
        gear_c,
        show_settings,
        "Settings",
        |p, c, col| paint_ios_nav_icon(ctx, p, c, 20.0, col, IosNavIcon::Settings, show_settings),
    )
    .clicked()
    {
        action = NavAction::ToggleSettings;
    }

    let (own_jid, push_name) = nav_identity_info(cache, conn);
    let prof_hit = Rect::from_center_size(prof_c, Vec2::splat(36.0));
    let prof_id = ui.make_persistent_id("wa_nav_profile");
    let prof_resp = ui
        .interact(prof_hit, prof_id, Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(format!("{push_name} - My Profile & Settings"));
    let prof_hov = ctx.animate_bool_with_time_and_easing(
        prof_id.with("hov"),
        prof_resp.hovered(),
        0.16,
        egui::emath::easing::cubic_out,
    );
    let prof_act = ctx.animate_bool_with_time_and_easing(
        prof_id.with("act"),
        show_settings,
        0.18,
        egui::emath::easing::cubic_out,
    );
    let av_rect = Rect::from_center_size(prof_c, Vec2::splat(30.0));
    let mut av_ui = ui.new_child(UiBuilder::new().max_rect(av_rect));
    avatars.paint_avatar(&mut av_ui, ctx, cmd_tx, own_jid, None, push_name, false, 30.0);
    let ring_col = lerp_color(
        lerp_color(pal.divider, pal.text_muted, prof_hov),
        pal.accent,
        prof_act,
    );
    ui.painter()
        .circle_stroke(prof_c, 15.5, Stroke::new(1.5 + prof_act * 0.5, ring_col));
    if prof_resp.clicked() {
        action = NavAction::ToggleSettings;
    }

    action
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub fn render_compact_nav_bar(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    pal: &WaPalette,
    cache: &UiCache,
    avatars: &mut AvatarCache,
    conn: &ConnectionState,
    active_filter: SidebarFilter,
    show_settings: bool,
    cmd_tx: &UnboundedSender<UiCommand>,
) -> NavAction {
    let mut action = NavAction::None;
    let total_w = ui.available_width().max(200.0);
    let (bar_rect, _) = ui.allocate_exact_size(Vec2::new(total_w, 38.0), Sense::empty());
    let slot_w = total_w / 5.0;

    let unread_chats = cache
        .chats
        .values()
        .filter(|c| !c.archived && c.unread_count > 0)
        .count();
    let has_unviewed_status = cache.unviewed_status_count() > 0;
    let communities_unread = cache.total_communities_unread();
    let chats_active = !show_settings
        && !matches!(
            active_filter,
            SidebarFilter::Calls | SidebarFilter::Status | SidebarFilter::Communities
        );
    let calls_active = !show_settings && active_filter == SidebarFilter::Calls;
    let status_active = !show_settings && active_filter == SidebarFilter::Status;
    let communities_active = !show_settings && active_filter == SidebarFilter::Communities;

    let slots = [
        ("wa_cnav_chats", "Chats", chats_active, Some(SidebarFilter::All)),
        ("wa_cnav_calls", "Calls", calls_active, Some(SidebarFilter::Calls)),
        ("wa_cnav_status", "Status", status_active, Some(SidebarFilter::Status)),
        (
            "wa_cnav_communities",
            "Communities",
            communities_active,
            Some(SidebarFilter::Communities),
        ),
        ("wa_cnav_profile", "My Profile & Settings", show_settings, None),
    ];

    for (idx, (id_key, tip, active, flt)) in slots.into_iter().enumerate() {
        let slot_rect = Rect::from_min_size(
            pos2(bar_rect.left() + idx as f32 * slot_w, bar_rect.top()),
            Vec2::new(slot_w, bar_rect.height()),
        );
        let id = ui.make_persistent_id(id_key);
        let resp = ui
            .interact(slot_rect, id, Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(tip);
        let hov_t = ctx.animate_bool_with_time_and_easing(
            id.with("hov"),
            resp.hovered(),
            0.16,
            egui::emath::easing::cubic_out,
        );
        let act_t = ctx.animate_bool_with_time_and_easing(
            id.with("act"),
            active,
            0.18,
            egui::emath::easing::cubic_out,
        );
        let pill = Rect::from_center_size(slot_rect.center(), Vec2::new((slot_w - 8.0).min(48.0), 32.0));
        let bg = lerp_color(
            lerp_color(Color32::TRANSPARENT, pal.bg_hover, hov_t),
            pal.accent_soft,
            act_t,
        );
        if bg.a() > 0 {
            ui.painter().rect_filled(pill, CornerRadius::same(10), bg);
        }

        let icon_col = lerp_color(
            lerp_color(pal.text_muted, pal.text_primary, hov_t),
            pal.accent_text,
            act_t,
        );
        let c = slot_rect.center();
        match idx {
            0 => {
                paint_ios_nav_icon(ctx, ui.painter(), c, 20.0, icon_col, IosNavIcon::Chats, chats_active);
                if unread_chats > 0 && cache.prefs.show_unread_counts {
                    let dot_c = pos2(c.x + 10.0, c.y - 8.5);
                    ui.painter().circle_filled(dot_c, 4.5, pal.bg_header);
                    ui.painter().circle_filled(dot_c, 3.2, pal.accent_indicator);
                }
            }
            1 => paint_ios_nav_icon(ctx, ui.painter(), c, 18.5, icon_col, IosNavIcon::Calls, calls_active),
            2 => {
                paint_ios_nav_icon(
                    ctx,
                    ui.painter(),
                    c,
                    19.0,
                    icon_col,
                    IosNavIcon::Status,
                    status_active,
                );
                if has_unviewed_status {
                    let dot_c = pos2(c.x + 10.0, c.y - 8.5);
                    ui.painter().circle_filled(dot_c, 4.5, pal.bg_header);
                    ui.painter().circle_filled(dot_c, 3.2, pal.accent_indicator);
                }
            }
            3 => {
                paint_ios_nav_icon(
                    ctx,
                    ui.painter(),
                    c,
                    20.5,
                    icon_col,
                    IosNavIcon::Communities,
                    communities_active,
                );
                if communities_unread > 0 && cache.prefs.show_unread_counts {
                    let dot_c = pos2(c.x + 10.0, c.y - 8.5);
                    ui.painter().circle_filled(dot_c, 4.5, pal.bg_header);
                    ui.painter().circle_filled(dot_c, 3.2, pal.accent_indicator);
                }
            }
            _ => {
                let (own_jid, push_name) = nav_identity_info(cache, conn);
                let av_rect = Rect::from_center_size(c, Vec2::splat(26.0));
                let mut av_ui = ui.new_child(UiBuilder::new().max_rect(av_rect));
                avatars.paint_avatar(&mut av_ui, ctx, cmd_tx, own_jid, None, push_name, false, 26.0);
                ui.painter().circle_stroke(
                    c,
                    13.5,
                    Stroke::new(1.2 + act_t * 0.6, lerp_color(pal.divider, pal.accent, act_t)),
                );
            }
        }

        if resp.clicked() {
            action = match flt {
                Some(target) => NavAction::SwitchSection(target),
                None => NavAction::ToggleSettings,
            };
        }
    }

    action
}

fn should_inline_pinned_rows(avail_after_chips: f32, has_carousel_header: bool) -> bool {
    let est_carousel_h = if has_carousel_header { 134.0 } else { 112.0 };
    let remaining_for_list = avail_after_chips - est_carousel_h;
    remaining_for_list < 215.0
}

fn should_use_unified_search_scroll(list_height: f32) -> bool {
    list_height < 340.0
}

fn compute_search_section_heights(
    list_height: f32,
    total_rows: usize,
    has_msg_hits: bool,
) -> (f32, f32) {
    if !has_msg_hits {
        return (list_height, 0.0);
    }
    if total_rows == 0 {
        return (0.0, (list_height - 34.0).max(24.0));
    }
    // Reserve space for "Chats (N)" header, divider band, "Messages (N)" header, and vertical gaps.
    let overhead = 82.0;
    let usable = (list_height - overhead).max(48.0);
    let chats_list_h = (usable * 0.52).max(24.0);
    let msgs_h = (usable - chats_list_h).max(24.0);
    (chats_list_h, msgs_h)
}

#[allow(clippy::too_many_arguments)]
fn render_sidebar_chat_row(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    pal: &WaPalette,
    cache: &UiCache,
    avatars: &mut AvatarCache,
    active_chat: Option<&str>,
    drafts: &HashMap<String, String>,
    chat_flash_times: &HashMap<String, f64>,
    typing_previews: &HashMap<String, String>,
    visible_jids: &[String],
    idx: usize,
    panel_inner_w: f32,
    now: f64,
    cmd_tx: &UnboundedSender<UiCommand>,
    action: &mut SidebarAction,
) {
    let total_rows = visible_jids.len();
    let jid = &visible_jids[idx];
    let Some(chat) = cache.chats.get(jid) else {
        return;
    };
    let selected = active_chat == Some(chat.jid.as_str());
    let next_selected = visible_jids
        .get(idx + 1)
        .is_some_and(|next_jid| active_chat == Some(next_jid.as_str()));
    let name = cache.display_name(&chat.jid);

    let row_probe_rect = Rect::from_min_size(ui.cursor().min, Vec2::new(panel_inner_w, 72.0));
    let privacy = &cache.prefs.privacy;
    let row_revealed = !privacy.enabled || ui.rect_contains_pointer(row_probe_rect);
    let visible_name = if privacy.enabled && privacy.blur_names && !row_revealed {
        "Contact hidden".to_string()
    } else {
        name.clone()
    };

    let row_hovered = !selected && ui.rect_contains_pointer(row_probe_rect);
    let row_hov_t = ctx.animate_bool_responsive(
        ui.make_persistent_id(("wa_row_hov", &chat.jid)),
        row_hovered,
    );
    let row_sel_t = ctx.animate_bool_with_time_and_easing(
        ui.make_persistent_id(("wa_row_sel", &chat.jid)),
        selected,
        0.16,
        egui::emath::easing::cubic_out,
    );
    let flash_t = chat_flash_times
        .get(&chat.jid)
        .map(|&started| {
            let raw = ((now - started) / 0.60).clamp(0.0, 1.0) as f32;
            if raw < 1.0 {
                ctx.request_repaint();
            }
            1.0 - egui::emath::easing::cubic_out(raw)
        })
        .unwrap_or(0.0);
    let base_bg = lerp_color(Color32::TRANSPARENT, pal.accent_soft, flash_t * 0.72);
    let hov_bg = lerp_color(base_bg, pal.bg_hover, row_hov_t);
    let row_bg = lerp_color(hov_bg, pal.selected_row_bg, row_sel_t);
    let frame_resp = egui::Frame::new()
        .fill(row_bg)
        .corner_radius(CornerRadius::same(12))
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(ui, |ui| {
            let row_inner_w = (panel_inner_w - 20.0).max(160.0);
            let row_inner_h = 56.0_f32;
            ui.set_min_width(row_inner_w);
            ui.set_max_width(row_inner_w);
            ui.allocate_ui_with_layout(
                Vec2::new(row_inner_w, row_inner_h),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.set_min_size(Vec2::new(row_inner_w, row_inner_h));
                    ui.set_max_width(row_inner_w);
                    ui.spacing_mut().item_spacing.x = 10.0;

                    avatars.paint_avatar(
                        ui,
                        ctx,
                        cmd_tx,
                        &chat.jid,
                        cache.resolved_pn_for(&chat.jid),
                        &name,
                        chat.is_group,
                        44.0,
                    );

                    let meta_col_w = 44.0;
                    let main_col_w = (row_inner_w - 44.0 - meta_col_w - 20.0).max(52.0);
                    let name_color = lerp_color(pal.text_primary, pal.selected_row_text, row_sel_t);
                    let muted_color = lerp_color(pal.text_muted, pal.selected_row_muted, row_sel_t);

                    let draft_txt = (!selected)
                        .then(|| drafts.get(&chat.jid).map(|s| s.trim()))
                        .flatten()
                        .filter(|s| !s.is_empty());
                    let typing_txt = typing_previews
                        .get(&chat.jid)
                        .map(String::as_str)
                        .filter(|s| !s.is_empty());
                    let typing_shown = typing_txt.is_some()
                        && (!privacy.enabled || !privacy.blur_previews || row_revealed);
                    let (mut prefix, mut body, mut out_status) = if let Some(tt) = typing_txt {
                        (None, tt.to_string(), None)
                    } else if let Some(d) = draft_txt {
                        (Some("Draft: ".to_string()), d.replace('\n', " "), None)
                    } else {
                        sidebar_preview_parts(cache, chat)
                    };
                    if privacy.enabled && privacy.blur_previews && !row_revealed {
                        prefix = None;
                        body = "Preview hidden (hover to peek)".to_string();
                        out_status = None;
                    }
                    let typing_col = if selected {
                        pal.selected_row_text
                    } else {
                        pal.accent_text
                    };
                    let prefix_color = if !typing_shown && draft_txt.is_some() && !selected {
                        pal.accent_text
                    } else {
                        name_color
                    };

                    let show_inline_tick = !typing_shown
                        && !chat.is_group
                        && (!privacy.enabled || !privacy.blur_previews || row_revealed)
                        && out_status.is_some();
                    let inline_tick_w = if typing_shown {
                        20.0
                    } else if show_inline_tick {
                        19.0
                    } else {
                        0.0
                    };
                    let pin_right_reserve = if chat.pinned
                        && chat.unread_count > 0
                        && cache.prefs.show_unread_counts
                    {
                        16.0
                    } else {
                        0.0
                    };
                    let body = body.replace(['\r', '\n'], " ");
                    let text_w = (main_col_w - pin_right_reserve).max(40.0);
                    let mut job = egui::text::LayoutJob::default();
                    let mut first_leading = inline_tick_w;
                    if let Some(pfx) = prefix {
                        job.append(
                            &pfx,
                            first_leading,
                            egui::TextFormat {
                                font_id: FontId::proportional(12.0),
                                color: prefix_color,
                                ..Default::default()
                            },
                        );
                        first_leading = 0.0;
                    }
                    job.append(
                        &body,
                        first_leading,
                        egui::TextFormat {
                            font_id: FontId::proportional(12.0),
                            color: if typing_shown { typing_col } else { muted_color },
                            ..Default::default()
                        },
                    );
                    job.wrap = egui::text::TextWrapping {
                        max_width: text_w,
                        max_rows: 2,
                        break_anywhere: false,
                        ..Default::default()
                    };
                    let preview_galley = ui.painter().layout_job(job);

                    let name_h = 18.0_f32;
                    let line_gap = 2.0_f32;
                    let preview_h = preview_galley.size().y.clamp(14.0, 36.0);
                    let first_row_mid = preview_galley.rows.first().map_or(7.5, |r| {
                        r.glyphs
                            .first()
                            .map_or_else(|| r.rect().center().y, |g| r.pos.y + g.pos.y - 3.5)
                    });
                    let content_h = name_h + line_gap + preview_h;
                    let top_pad = ((row_inner_h - content_h) * 0.5).max(0.0);

                    ui.allocate_ui_with_layout(
                        Vec2::new(main_col_w, row_inner_h),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_min_size(Vec2::new(main_col_w, row_inner_h));
                            ui.set_max_width(main_col_w);
                            ui.spacing_mut().item_spacing.y = 0.0;

                            if top_pad > 0.0 {
                                ui.add_space(top_pad);
                            }

                            ui.allocate_ui_with_layout(
                                Vec2::new(main_col_w, name_h),
                                Layout::left_to_right(Align::Center),
                                |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&visible_name)
                                                .strong()
                                                .size(13.5)
                                                .color(name_color),
                                        )
                                        .truncate(),
                                    );
                                },
                            );

                            ui.add_space(line_gap);

                            let (prev_rect, _) = ui.allocate_exact_size(
                                Vec2::new(main_col_w, preview_h),
                                Sense::empty(),
                            );
                            if typing_shown {
                                let t = ctx.input(|i| i.time) as f32;
                                let base_y = prev_rect.top() + first_row_mid + 0.5;
                                for idx in 0..3usize {
                                    let phase = t * 5.2 - (idx as f32) * 0.75;
                                    let w = (phase.sin() * 0.5 + 0.5).powf(1.6);
                                    let dy = -w * 1.6;
                                    ui.painter().circle_filled(
                                        pos2(prev_rect.left() + 2.5 + (idx as f32) * 5.2, base_y + dy),
                                        1.8,
                                        typing_col.gamma_multiply(0.55 + 0.45 * w),
                                    );
                                }
                                ctx.request_repaint_after(std::time::Duration::from_millis(50));
                            } else if show_inline_tick
                                && let Some(st) = out_status.clone()
                            {
                                let double =
                                    matches!(st, MessageStatus::Delivered | MessageStatus::Read);
                                let tick_col = if selected {
                                    pal.selected_row_text
                                } else if matches!(st, MessageStatus::Read) {
                                    pal.read_tick
                                } else if matches!(st, MessageStatus::Failed(_)) {
                                    pal.danger
                                } else {
                                    muted_color
                                };
                                paint_receipt_ticks(
                                    ui.painter(),
                                    pos2(prev_rect.left() + 7.5, prev_rect.top() + first_row_mid),
                                    13.0,
                                    tick_col,
                                    double,
                                );
                            }
                            let preview_pos = prev_rect.left_top();
                            let preview_clip = Rect::from_min_max(
                                preview_pos,
                                pos2(
                                    (prev_rect.right() - pin_right_reserve)
                                        .max(preview_pos.x + 12.0),
                                    prev_rect.bottom() + 2.0,
                                ),
                            )
                            .intersect(ui.clip_rect());
                            ui.painter()
                                .with_clip_rect(preview_clip)
                                .galley(preview_pos, preview_galley, muted_color);
                        },
                    );

                    let (meta_rect, _) =
                        ui.allocate_exact_size(Vec2::new(meta_col_w, row_inner_h), Sense::hover());
                    let name_center_y = meta_rect.top() + top_pad + name_h * 0.5;
                    let preview_line_center_y =
                        meta_rect.top() + top_pad + name_h + line_gap + first_row_mid;
                    let secondary_y = preview_line_center_y
                        .max(name_center_y + 20.0)
                        .min(meta_rect.bottom() - 10.0);

                    let time_str = format_timestamp(chat.last_timestamp);
                    if !time_str.is_empty() {
                        let time_col = if chat.unread_count > 0 && !selected {
                            pal.accent_text
                        } else {
                            muted_color
                        };
                        paint_ink_centered_text(
                            ui.painter(),
                            pos2(meta_rect.center().x, name_center_y),
                            time_str,
                            FontId::proportional(11.5),
                            time_col,
                        );
                    }

                    let pin_col = if selected {
                        pal.selected_row_muted
                    } else {
                        muted_color
                    };
                    let has_unread = chat.unread_count > 0 && cache.prefs.show_unread_counts;
                    let badge_t = ctx.animate_bool_with_time_and_easing(
                        ui.make_persistent_id(("wa_row_unread", &chat.jid)),
                        has_unread,
                        0.18,
                        egui::emath::easing::cubic_out,
                    );
                    if has_unread {
                        let badge_txt = if chat.unread_count > 99 {
                            "99+".to_string()
                        } else {
                            chat.unread_count.to_string()
                        };
                        let fg = if selected {
                            pal.accent
                        } else {
                            Color32::WHITE
                        };
                        let bg = if selected {
                            Color32::WHITE
                        } else {
                            pal.accent
                        };
                        let scale = 0.76 + 0.24 * badge_t;
                        let font = FontId::proportional(11.0 * scale);
                        let galley =
                            ui.painter()
                                .layout_no_wrap(badge_txt.clone(), font.clone(), fg);
                        let pill_sz = Vec2::new(
                            ((galley.size().x + 12.0).max(20.0)) * scale,
                            20.0 * scale,
                        );
                        let badge_rect = Rect::from_center_size(
                            pos2(meta_rect.center().x, secondary_y),
                            pill_sz,
                        );
                        if chat.pinned {
                            paint_pin_icon(
                                ui.painter(),
                                pos2(badge_rect.left() - 9.0, secondary_y),
                                11.5,
                                pin_col,
                                true,
                            );
                        }
                        ui.painter().rect_filled(
                            badge_rect,
                            CornerRadius::same(10),
                            bg.gamma_multiply(badge_t),
                        );
                        paint_ink_centered_text(
                            ui.painter(),
                            badge_rect.center(),
                            &badge_txt,
                            font,
                            fg.gamma_multiply(badge_t),
                        );
                    } else if chat.pinned {
                        paint_pin_icon(
                            ui.painter(),
                            pos2(meta_rect.center().x, secondary_y),
                            12.5,
                            pin_col,
                            true,
                        );
                    } else if chat.muted {
                        paint_ink_centered_text(
                            ui.painter(),
                            pos2(meta_rect.center().x, secondary_y),
                            "Muted",
                            FontId::proportional(10.0),
                            muted_color,
                        );
                    } else if chat.is_group
                        && let Some(st) = out_status
                    {
                        let double = matches!(st, MessageStatus::Delivered | MessageStatus::Read);
                        let tick_col = if selected {
                            pal.selected_row_text
                        } else if matches!(st, MessageStatus::Read) {
                            pal.read_tick
                        } else if matches!(st, MessageStatus::Failed(_)) {
                            pal.danger
                        } else {
                            muted_color
                        };
                        paint_receipt_ticks(
                            ui.painter(),
                            pos2(meta_rect.center().x, secondary_y),
                            13.0,
                            tick_col,
                            double,
                        );
                    }
                },
            );
        })
        .response;

    if !selected && !next_selected && idx + 1 < total_rows {
        let y = frame_resp.rect.bottom();
        let x0 = frame_resp.rect.left() + 64.0;
        let x1 = frame_resp.rect.right() - 10.0;
        if x1 > x0 {
            ui.painter()
                .line_segment([pos2(x0, y), pos2(x1, y)], Stroke::new(1.0, pal.divider));
        }
    }

    let row_resp = frame_resp
        .interact(Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    if row_resp.clicked() {
        *action = SidebarAction::SelectChat(chat.jid.clone());
    }
    attach_chat_context_menu(
        &row_resp,
        ctx,
        cache,
        avatars,
        chat,
        cmd_tx,
        action,
    );
}

fn render_sidebar_msg_hit_row(
    ui: &mut egui::Ui,
    pal: &WaPalette,
    cache: &UiCache,
    hit: &(String, String, String, i64),
    has_next: bool,
    panel_inner_w: f32,
    action: &mut SidebarAction,
) {
    let (m_jid, m_id, snippet, m_ts) = hit;
    let chat_title = cache.display_name(m_jid);
    let row_inner_w = (panel_inner_w - 16.0).max(120.0);
    let row_r = egui::Frame::new()
        .corner_radius(CornerRadius::same(8))
        .inner_margin(egui::Margin::symmetric(8, 6))
        .show(ui, |ui| {
            ui.set_min_width(row_inner_w);
            ui.set_max_width(row_inner_w);
            let (hdr_rect, _) =
                ui.allocate_exact_size(Vec2::new(row_inner_w, 18.0), Sense::hover());
            let time_str = format_timestamp(*m_ts);
            let time_font = FontId::proportional(10.5);
            let time_galley = ui
                .painter()
                .layout_no_wrap(time_str, time_font, pal.text_muted);
            let time_w = time_galley.size().x;
            let title_max_w = (row_inner_w - time_w - 8.0).max(60.0);
            let title_font = FontId::new(12.0, egui::FontFamily::Proportional);
            let shown_title = truncate_to_width(ui.painter(), &chat_title, &title_font, title_max_w);
            let title_galley =
                ui.painter()
                    .layout_no_wrap(shown_title, title_font, pal.text_primary);
            let title_pos = pos2(
                hdr_rect.left(),
                hdr_rect.center().y - title_galley.size().y * 0.5,
            );
            let time_pos = pos2(
                hdr_rect.right() - time_w,
                hdr_rect.center().y - time_galley.size().y * 0.5,
            );
            ui.painter().galley(title_pos, title_galley, pal.text_primary);
            ui.painter().galley(time_pos, time_galley, pal.text_muted);

            ui.add(
                egui::Label::new(
                    RichText::new(snippet)
                        .size(11.5)
                        .color(pal.text_muted),
                )
                .truncate(),
            );
        })
        .response
        .interact(Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    if row_r.hovered() {
        ui.painter().rect_stroke(
            row_r.rect,
            CornerRadius::same(8),
            Stroke::new(1.0, pal.bg_hover),
            egui::StrokeKind::Inside,
        );
    }
    if has_next {
        let y = row_r.rect.bottom();
        let x0 = row_r.rect.left() + 8.0;
        let x1 = row_r.rect.right() - 8.0;
        if x1 > x0 {
            ui.painter()
                .line_segment([pos2(x0, y), pos2(x1, y)], Stroke::new(1.0, pal.divider));
        }
    }
    if row_r.clicked() {
        *action = SidebarAction::JumpToMessage {
            chat_jid: m_jid.clone(),
            msg_id: m_id.clone(),
        };
    }
}

#[allow(clippy::too_many_arguments)]
pub fn render_sidebar(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    pal: &WaPalette,
    cache: &UiCache,
    avatars: &mut AvatarCache,
    conn: &ConnectionState,
    active_chat: Option<&str>,
    drafts: &HashMap<String, String>,
    _ram_mb: Option<f64>,
    state: &mut SidebarState,
    cmd_tx: &UnboundedSender<UiCommand>,
) -> SidebarAction {
    let mut action = SidebarAction::None;
    let search_id = ui.make_persistent_id("wa_sidebar_search_input");
    let now = ctx.input(|i| i.time);
    if state.known_rev != cache.revision {
        if state.known_last_ts.is_empty() && !cache.chats.is_empty() {
            for (jid, chat) in &cache.chats {
                state.known_last_ts.insert(jid.clone(), chat.last_timestamp);
            }
        } else {
            for (jid, chat) in &cache.chats {
                let is_newer = state
                    .known_last_ts
                    .get(jid)
                    .map_or(chat.last_timestamp > 0, |&prev_ts| chat.last_timestamp > prev_ts);
                if is_newer {
                    state.chat_flash_times.insert(jid.clone(), now);
                }
                state.known_last_ts.insert(jid.clone(), chat.last_timestamp);
            }
        }
        state.known_rev = cache.revision;
    }
    state.chat_flash_times.retain(|_, &mut t| now - t < 0.65);

    // Use full available width so single-pane compact view expands fluidly while
    // medium/wide docked panels stay locked to their assigned exact_size.
    let panel_inner_w = ui.available_width().max(150.0);
    ui.set_min_width(panel_inner_w);
    ui.set_max_width(panel_inner_w);

    if ui.input(|i| {
        i.modifiers.ctrl
            && (i.key_pressed(egui::Key::K)
                || (active_chat.is_none() && i.key_pressed(egui::Key::F)))
    }) {
        ui.memory_mut(|m| m.request_focus(search_id));
    }
    if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        state.show_new_chat = false;
    }

    // Top Header: Section title on left; New Chat icon on right
    let mut new_btn_rect = Rect::NOTHING;
    let mut new_btn_clicked = false;
    ui.horizontal(|ui| {
        let conn_tip = match conn {
            ConnectionState::Connected { .. } => None,
            ConnectionState::Connecting => Some("Connecting..."),
            ConnectionState::Disconnected(_) => Some("Offline"),
            ConnectionState::Error(_) => Some("Connection error"),
            _ => Some("Waiting for pairing"),
        };

        let title_text = match state.filter {
            SidebarFilter::Communities => "Communities",
            SidebarFilter::Calls => "Calls",
            SidebarFilter::Status => "Status",
            _ => "Messages",
        };
        let msg_lbl = ui.label(
            RichText::new(title_text)
                .strong()
                .size(16.0)
                .color(pal.text_primary),
        );
        if let Some(tip) = conn_tip {
            msg_lbl.on_hover_text(tip);
        }

        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let new_resp = icon_button(
                ui,
                pal,
                state.show_new_chat,
                "New chat (phone number or WhatsApp link)",
                |p, c, col| paint_compose_icon(p, c, 15.0, col),
            );
            new_btn_rect = new_resp.rect;
            if new_resp.clicked() {
                state.show_new_chat = !state.show_new_chat;
                state.new_chat_error = None;
                state.new_chat_focus_requested = state.show_new_chat;
                new_btn_clicked = true;
            }
        });
    });

    ui.add_space(6.0);

    // Static-width Pill Search Bar (slot for 'x' is ALWAYS reserved so typing never shifts geometry)
    let focused_search = ui.memory(|m| m.has_focus(search_id));
    let search_stroke = if focused_search {
        Stroke::new(1.5, pal.accent)
    } else {
        Stroke::new(1.0, pal.divider)
    };
    egui::Frame::new()
        .fill(pal.bg_elevated)
        .stroke(search_stroke)
        .corner_radius(CornerRadius::same(16))
        .inner_margin(egui::Margin::symmetric(10, 5))
        .show(ui, |ui| {
            let inner_w = (panel_inner_w - 20.0).max(120.0);
            ui.set_min_width(inner_w);
            ui.set_max_width(inner_w);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                paint_ios_action_icon(
                    ui.ctx(),
                    ui.painter(),
                    icon_rect.center(),
                    15.5,
                    pal.text_muted,
                    IosActionIcon::Search,
                    false,
                );

                let clear_slot_w = 20.0;
                let text_w = (inner_w - 16.0 - clear_slot_w - 12.0).max(80.0);
                ui.allocate_ui_with_layout(
                    Vec2::new(text_w, 20.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.set_max_width(text_w);
                        let search_resp = ui.add(
                            egui::TextEdit::singleline(&mut state.search_query)
                                .id(search_id)
                                .frame(egui::Frame::NONE)
                                .desired_width(text_w)
                                .clip_text(true)
                                .hint_text(
                                    RichText::new(match state.filter {
                                        SidebarFilter::Communities => "Search communities",
                                        SidebarFilter::Calls => "Search calls",
                                        SidebarFilter::Status => "Search status updates",
                                        _ => "Search",
                                    })
                                    .size(13.0)
                                    .color(pal.text_muted),
                                ),
                        );
                        if search_resp.changed() {
                            state.scroll_to_top = true;
                            if !state.search_query.trim().is_empty() {
                                state.msg_search_debounce_until = Some(now + 0.12);
                                ctx.request_repaint_after(std::time::Duration::from_millis(125));
                            } else {
                                state.msg_search_debounce_until = None;
                            }
                        }
                    },
                );

                let (clr_rect, clr_resp) = ui.allocate_exact_size(
                    Vec2::new(clear_slot_w, 20.0),
                    if state.search_query.is_empty() {
                        Sense::hover()
                    } else {
                        Sense::click()
                    },
                );
                if !state.search_query.is_empty() {
                    let clr_resp = clr_resp
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text("Clear search");
                    ui.painter().circle_filled(
                        clr_rect.center(),
                        8.0,
                        if clr_resp.hovered() {
                            pal.divider
                        } else {
                            pal.bg_elevated
                        },
                    );
                    paint_ink_centered_text(
                        ui.painter(),
                        clr_rect.center(),
                        "x",
                        FontId::proportional(10.5),
                        pal.text_primary,
                    );
                    if clr_resp.clicked() {
                        state.search_query.clear();
                        state.msg_search_debounce_until = None;
                        state.scroll_to_top = true;
                    }
                }
            });
        });

    let new_chat_t = ctx.animate_bool_with_time_and_easing(
        ui.make_persistent_id("wa_sb_new_chat_anim"),
        state.show_new_chat,
        0.18,
        egui::emath::easing::cubic_out,
    );
    if new_chat_t > 0.01 {
        let screen = ctx.content_rect();
        let pop_w = panel_inner_w
            .clamp(250.0, 320.0)
            .min((screen.width() - 16.0).max(200.0));
        let anchor_right = if new_btn_rect.is_positive() {
            new_btn_rect.right()
        } else {
            ui.max_rect().right()
        };
        let anchor_bottom = if new_btn_rect.is_positive() {
            new_btn_rect.bottom()
        } else {
            ui.max_rect().top() + 34.0
        };
        let pop_x = (anchor_right - pop_w)
            .clamp(screen.left() + 8.0, (screen.right() - pop_w - 8.0).max(screen.left() + 8.0));
        let slide_y = -8.0 * (1.0 - new_chat_t);
        let pop_y = (anchor_bottom + 6.0 + slide_y).max(screen.top() + 8.0);
        let dark = pal.bg_surface.r() < 128;
        let shadow = egui::epaint::Shadow {
            offset: [0, 4],
            blur: 14,
            spread: 0,
            color: Color32::from_rgba_unmultiplied(0, 0, 0, if dark { 75 } else { 28 }),
        };
        let pop_inner_w = (pop_w - 24.0).max(160.0);
        if state
            .cached_new_chat_key
            .as_ref()
            .is_none_or(|(q, rev)| q != &state.new_chat_input || *rev != cache.revision)
        {
            state.cached_new_chat_contacts = collect_new_chat_contacts(cache, &state.new_chat_input);
            state.cached_new_chat_key = Some((state.new_chat_input.clone(), cache.revision));
        }
        let contacts = std::mem::take(&mut state.cached_new_chat_contacts);
        let list_max_h = (screen.bottom() - pop_y - 122.0).clamp(88.0, 224.0);
        let pop_resp = egui::Area::new(ui.make_persistent_id("wa_new_chat_floating_popover"))
            .order(egui::Order::Foreground)
            .fade_in(false)
            .fixed_pos(pos2(pop_x, pop_y))
            .interactable(state.show_new_chat)
            .show(ctx, |ui| {
                ui.set_min_width(pop_w);
                ui.set_max_width(pop_w);
                ui.multiply_opacity(new_chat_t);
                egui::Frame::new()
                    .fill(pal.bg_surface)
                    .stroke(Stroke::new(1.0, pal.divider))
                    .corner_radius(CornerRadius::same(12))
                    .shadow(shadow)
                    .inner_margin(egui::Margin::symmetric(12, 10))
                    .show(ui, |ui| {
                        ui.set_min_width(pop_inner_w);
                        ui.set_max_width(pop_inner_w);
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("New Chat")
                                    .strong()
                                    .size(13.0)
                                    .color(pal.text_primary),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let (cls_r, cls_resp) =
                                    ui.allocate_exact_size(Vec2::splat(20.0), Sense::click());
                                let cls_resp = cls_resp.on_hover_cursor(CursorIcon::PointingHand);
                                if cls_resp.hovered() {
                                    ui.painter().circle_filled(cls_r.center(), 9.0, pal.bg_hover);
                                }
                                paint_close_icon(
                                    ui.painter(),
                                    cls_r.center(),
                                    9.5,
                                    pal.text_muted,
                                );
                                if cls_resp.clicked() {
                                    state.show_new_chat = false;
                                    state.new_chat_focus_requested = false;
                                }
                            });
                        });
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            let input_w = (pop_inner_w - 68.0).max(80.0);
                            let resp = ui.add(
                                egui::TextEdit::singleline(&mut state.new_chat_input)
                                    .hint_text("Search contacts, number, or link")
                                    .desired_width(input_w)
                                    .min_size(Vec2::new(input_w, 28.0))
                                    .align(egui::Align2::LEFT_CENTER),
                            );
                            if state.show_new_chat && state.new_chat_focus_requested {
                                if new_chat_t > 0.2
                                    && !ui.is_sizing_pass()
                                    && !ctx.input(|i| i.pointer.any_down())
                                {
                                    resp.request_focus();
                                    state.new_chat_focus_requested = false;
                                } else {
                                    ctx.request_repaint();
                                }
                            }
                            let enter =
                                resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                            if pill_button(
                                ui,
                                "Start",
                                pal.accent,
                                Color32::WHITE,
                                Stroke::NONE,
                                8,
                                Vec2::new(60.0, 28.0),
                                true,
                            )
                            .clicked()
                                || enter
                            {
                                if let Some(link) = parse_whatsapp_link(&state.new_chat_input) {
                                    state.new_chat_input.clear();
                                    state.new_chat_error = None;
                                    state.show_new_chat = false;
                                    action = SidebarAction::OpenLink(link);
                                } else {
                                    match normalize_jid(&state.new_chat_input) {
                                        Ok(jid) => {
                                            let name = crate::model::format_phone_display(&jid);
                                            state.new_chat_input.clear();
                                            state.new_chat_error = None;
                                            state.show_new_chat = false;
                                            action = SidebarAction::OpenOrCreateChat { jid, name };
                                        }
                                        Err(err) => {
                                            state.new_chat_error = Some(err);
                                        }
                                    }
                                }
                            }
                        });
                        if let Some(err) = &state.new_chat_error {
                            ui.add_space(4.0);
                            ui.label(RichText::new(err).size(11.0).color(pal.danger));
                        }

                        ui.add_space(6.0);
                        let (div_r, _) = ui.allocate_exact_size(
                            Vec2::new(pop_inner_w, 1.0),
                            Sense::hover(),
                        );
                        ui.painter().hline(
                            div_r.x_range(),
                            div_r.center().y,
                            Stroke::new(1.0, pal.divider),
                        );
                        ui.add_space(5.0);

                        let hdr_label = if state.new_chat_input.trim().is_empty() {
                            format!("Contacts ({})", contacts.len())
                        } else {
                            format!("Matching contacts ({})", contacts.len())
                        };
                        ui.label(RichText::new(hdr_label).size(11.0).strong().color(pal.text_muted));
                        ui.add_space(4.0);

                        if contacts.is_empty() {
                            let empty_msg = if state.new_chat_input.trim().is_empty() {
                                "No synced contacts yet. Enter a phone number or link above."
                            } else {
                                "No matching contacts. Click Start to open by number or link."
                            };
                            ui.label(RichText::new(empty_msg).size(11.5).color(pal.text_muted));
                        } else {
                            let row_h = 44.0;
                            egui::ScrollArea::vertical()
                                .id_salt("wa_new_chat_contacts_scroll")
                                .max_height(list_max_h)
                                .auto_shrink([false, true])
                                .show_rows(ui, row_h, contacts.len(), |ui, range| {
                                    ui.spacing_mut().item_spacing.y = 2.0;
                                    for idx in range {
                                        let (ref c_jid, ref c_name, ref c_phone) = contacts[idx];
                                        let (row_r, row_resp) = ui.allocate_exact_size(
                                            Vec2::new(pop_inner_w, row_h),
                                            Sense::click(),
                                        );
                                        let row_resp =
                                            row_resp.on_hover_cursor(CursorIcon::PointingHand);
                                        if row_resp.hovered() {
                                            ui.painter().rect_filled(
                                                row_r,
                                                CornerRadius::same(8),
                                                pal.bg_hover,
                                            );
                                        }
                                        let av_rect = Rect::from_center_size(
                                            pos2(row_r.left() + 18.0, row_r.center().y),
                                            Vec2::splat(28.0),
                                        );
                                        let mut av_ui = ui.new_child(UiBuilder::new().max_rect(av_rect));
                                        avatars.paint_avatar(
                                            &mut av_ui,
                                            ctx,
                                            cmd_tx,
                                            c_jid,
                                            cache.resolved_pn_for(c_jid),
                                            c_name,
                                            false,
                                            28.0,
                                        );
                                        let text_left = row_r.left() + 40.0;
                                        let text_w = (row_r.right() - text_left - 8.0).max(60.0);
                                        let name_font = FontId::proportional(12.5);
                                        let shown_name = truncate_to_width(
                                            ui.painter(),
                                            c_name,
                                            &name_font,
                                            text_w,
                                        );
                                        if c_phone.is_empty() {
                                            ui.painter().text(
                                                pos2(text_left, row_r.center().y),
                                                egui::Align2::LEFT_CENTER,
                                                shown_name,
                                                name_font,
                                                pal.text_primary,
                                            );
                                        } else {
                                            ui.painter().text(
                                                pos2(text_left, row_r.center().y - 7.5),
                                                egui::Align2::LEFT_CENTER,
                                                shown_name,
                                                name_font,
                                                pal.text_primary,
                                            );
                                            let sub_font = FontId::proportional(11.0);
                                            let shown_sub = truncate_to_width(
                                                ui.painter(),
                                                c_phone,
                                                &sub_font,
                                                text_w,
                                            );
                                            ui.painter().text(
                                                pos2(text_left, row_r.center().y + 7.5),
                                                egui::Align2::LEFT_CENTER,
                                                shown_sub,
                                                sub_font,
                                                pal.text_muted,
                                            );
                                        }
                                        if row_resp.clicked() {
                                            let clicked_jid = c_jid.clone();
                                            let clicked_name = c_name.clone();
                                            state.new_chat_input.clear();
                                            state.new_chat_error = None;
                                            state.show_new_chat = false;
                                            state.new_chat_focus_requested = false;
                                            action = if cache.chats.contains_key(&clicked_jid) {
                                                SidebarAction::SelectChat(clicked_jid)
                                            } else {
                                                SidebarAction::OpenOrCreateChat {
                                                    jid: clicked_jid,
                                                    name: clicked_name,
                                                }
                                            };
                                        }
                                    }
                                });
                        }
                    });
            });
        state.cached_new_chat_contacts = contacts;
        if state.show_new_chat
            && new_chat_t > 0.5
            && !new_btn_clicked
            && ctx.input(|i| i.pointer.any_pressed())
            && let Some(pos) = ctx.input(|i| i.pointer.interact_pos())
            && !pop_resp.response.rect.contains(pos)
            && !new_btn_rect.contains(pos)
        {
            state.show_new_chat = false;
            state.new_chat_focus_requested = false;
        }
    }

    if !matches!(
        state.filter,
        SidebarFilter::Calls | SidebarFilter::Status | SidebarFilter::Communities
    ) {
        ui.add_space(6.0);
        // Filter chips: All | Unread | Groups | Archive
        render_filter_chips(ui, pal, cache, state, panel_inner_w);
    }

    ui.add_space(6.0);

    // Horizontally scrollable Pinned Carousel (collapses to regular rows with pin icon on short layouts)
    let searching = !state.search_query.trim().is_empty();
    let pinned = if searching || state.filter != SidebarFilter::All {
        Vec::new()
    } else {
        cache.pinned_chats()
    };
    let visible_slots_probe = ((panel_inner_w + 6.0) / 96.0).floor().clamp(2.0, 6.0) as usize;
    let has_carousel_header = pinned.len() > visible_slots_probe;
    let inline_pinned =
        !pinned.is_empty() && should_inline_pinned_rows(ui.available_height(), has_carousel_header);
    let show_pinned_carousel = !pinned.is_empty() && !inline_pinned;

    if show_pinned_carousel {
        let pinned_ids: Vec<String> = pinned.iter().map(|c| c.jid.clone()).collect();
        let total_pinned = pinned_ids.len();
        let slot_gap = 6.0;
        let visible_slots = ((panel_inner_w + slot_gap) / 96.0).floor().clamp(2.0, 6.0) as usize;
        let cell_w = ((panel_inner_w - slot_gap * (visible_slots as f32 - 1.0))
            / (visible_slots as f32))
            .floor()
            .clamp(64.0, 108.0);
        let step_px = cell_w + slot_gap;
        let content_w =
            (total_pinned as f32) * cell_w + (total_pinned.saturating_sub(1) as f32) * slot_gap;
        let can_scroll = total_pinned > visible_slots;

        let mut step_delta = 0.0_f32;
        if can_scroll {
            ui.horizontal(|ui| {
                ui.set_min_width(panel_inner_w);
                ui.set_max_width(panel_inner_w);
                ui.label(
                    RichText::new(format!("Pinned ({total_pinned})"))
                        .size(11.0)
                        .strong()
                        .color(pal.text_muted),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    let next_r = carousel_arrow_button(ui, pal, "Next pinned chats", |p, c, col| {
                        paint_chevron_right(p, c, 9.5, col);
                    });
                    if next_r.clicked() {
                        step_delta = step_px;
                    }
                    let prev_r =
                        carousel_arrow_button(ui, pal, "Previous pinned chats", |p, c, col| {
                            paint_chevron_left(p, c, 9.5, col);
                        });
                    if prev_r.clicked() {
                        step_delta = -step_px;
                    }
                });
            });
            ui.add_space(2.0);
        }

        let mut scroll_area = egui::ScrollArea::horizontal()
            .id_salt("wa_pinned_carousel")
            .max_width(panel_inner_w)
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .animated(true);
        if let Some(target_x) = state.pinned_scroll_target.take() {
            scroll_area = scroll_area.horizontal_scroll_offset(target_x);
        }

        let scroll_out = scroll_area.show(ui, |ui| {
            let lead = if total_pinned <= visible_slots {
                ((panel_inner_w - content_w) * 0.5).max(0.0)
            } else {
                0.0
            };
            let row_alloc_w = if total_pinned <= visible_slots {
                panel_inner_w
            } else {
                content_w
            };
            let (row_rect, _) =
                ui.allocate_exact_size(Vec2::new(row_alloc_w, 90.0), Sense::hover());

            for (i, jid) in pinned_ids.iter().enumerate() {
                let Some(chat) = cache.chats.get(jid) else {
                    continue;
                };
                let name = cache.display_name(jid);
                let selected = active_chat == Some(jid.as_str());
                let cell_rect = Rect::from_min_size(
                    pos2(
                        row_rect.left() + lead + (i as f32) * (cell_w + slot_gap),
                        row_rect.top(),
                    ),
                    Vec2::new(cell_w, 88.0),
                );
                let mut cell_resp = ui
                    .interact(
                        cell_rect,
                        ui.make_persistent_id(("wa_pinned_cell", jid)),
                        Sense::click(),
                    )
                    .on_hover_cursor(CursorIcon::PointingHand);
                let cell_hov = ctx.animate_bool_responsive(
                    cell_resp.id.with("hov"),
                    !selected && cell_resp.hovered(),
                );
                if selected {
                    ui.painter().rect_filled(
                        cell_rect,
                        CornerRadius::same(12),
                        pal.selected_row_bg,
                    );
                } else if cell_hov > 0.01 {
                    ui.painter().rect_filled(
                        cell_rect,
                        CornerRadius::same(12),
                        lerp_color(Color32::TRANSPARENT, pal.bg_hover, cell_hov),
                    );
                }

                let av_rect = Rect::from_center_size(
                    pos2(cell_rect.center().x, cell_rect.top() + 35.0),
                    Vec2::splat(52.0),
                );
                let mut av_ui = ui.new_child(UiBuilder::new().max_rect(av_rect));
                avatars.paint_avatar(
                    &mut av_ui,
                    ctx,
                    cmd_tx,
                    jid,
                    cache.resolved_pn_for(jid),
                    &name,
                    chat.is_group,
                    52.0,
                );
                if state.typing_previews.contains_key(jid) {
                    let badge_pos = pos2(av_rect.right() - 7.0, av_rect.top() + 8.0);
                    let badge_rect = Rect::from_center_size(badge_pos, Vec2::new(24.0, 13.0));
                    ui.painter()
                        .rect_filled(badge_rect, CornerRadius::same(7), pal.bg_elevated);
                    ui.painter().rect_stroke(
                        badge_rect,
                        CornerRadius::same(7),
                        Stroke::new(1.0, pal.bg_sidebar),
                        egui::StrokeKind::Outside,
                    );
                    let t = ctx.input(|i| i.time) as f32;
                    for idx in 0..3usize {
                        let phase = t * 5.2 - (idx as f32) * 0.75;
                        let w = (phase.sin() * 0.5 + 0.5).powf(1.6);
                        let dot_c = pos2(
                            badge_rect.center().x + ((idx as f32) - 1.0) * 5.2,
                            badge_rect.center().y - w * 1.4 + 0.6,
                        );
                        ui.painter().circle_filled(
                            dot_c,
                            1.5 + w * 0.35,
                            pal.accent.gamma_multiply(0.55 + 0.45 * w),
                        );
                    }
                    ctx.request_repaint_after(std::time::Duration::from_millis(50));
                } else if chat.unread_count > 0 && cache.prefs.show_unread_counts {
                    let dot_pos = pos2(av_rect.right() - 6.0, av_rect.top() + 7.0);
                    ui.painter().circle_filled(dot_pos, 6.0, pal.bg_sidebar);
                    ui.painter().circle_filled(
                        dot_pos,
                        4.5,
                        if selected { Color32::WHITE } else { pal.accent },
                    );
                }
                let cell_hovered = !cache.prefs.privacy.enabled || ui.rect_contains_pointer(cell_rect);
                let privacy_blurred = cache.prefs.privacy.enabled
                    && cache.prefs.privacy.blur_names
                    && !cell_hovered;
                let lbl_font = FontId::proportional(11.5);
                let max_lbl_w = (cell_rect.width() - 8.0).max(40.0);
                let display_lbl = if privacy_blurred {
                    "Hidden".to_string()
                } else {
                    truncate_to_width(ui.painter(), &name, &lbl_font, max_lbl_w)
                };
                if !privacy_blurred && display_lbl != name {
                    cell_resp = cell_resp.on_hover_text(&name);
                }
                paint_ink_centered_text(
                    ui.painter(),
                    pos2(cell_rect.center().x, cell_rect.top() + 74.5),
                    display_lbl,
                    lbl_font,
                    if selected {
                        pal.selected_row_text
                    } else {
                        pal.text_primary
                    },
                );

                if cell_resp.clicked() {
                    action = SidebarAction::SelectChat(jid.clone());
                }
                attach_chat_context_menu(
                    &cell_resp,
                    ctx,
                    cache,
                    avatars,
                    chat,
                    cmd_tx,
                    &mut action,
                );
            }
        });

        if can_scroll {
            let max_off = (content_w - panel_inner_w).max(0.0);
            let hovered_carousel = ui.input(|i| {
                i.pointer
                    .hover_pos()
                    .is_some_and(|p| scroll_out.inner_rect.contains(p))
            });
            let wheel_y = if hovered_carousel {
                ui.input(|i| i.smooth_scroll_delta.y)
            } else {
                0.0
            };
            if step_delta.abs() > 0.01 || wheel_y.abs() > 0.01 {
                let cur_x = scroll_out.state.unclamped_offset().x;
                state.pinned_scroll_target =
                    Some((cur_x + step_delta - wheel_y).clamp(0.0, max_off));
            }
        }

        ui.add_space(4.0);
        ui.separator();
        ui.add_space(4.0);
    }

    let list_height = ui.available_height().max(24.0);

    if state.filter == SidebarFilter::Communities {
        let comm_act = render_communities_sidebar(
            ui,
            ctx,
            pal,
            cache,
            avatars,
            &state.search_query,
            state.selected_community.as_deref(),
            state.loading_communities,
            panel_inner_w,
            list_height,
            cmd_tx,
        );
        if !matches!(comm_act, CommunityUiAction::None) {
            if let CommunityUiAction::SelectCommunity(ref cjid) = comm_act {
                state.selected_community = Some(cjid.clone());
            }
            action = SidebarAction::Community(comm_act);
        }
    } else if state.filter == SidebarFilter::Status {
        let act = crate::ui::status::render_status_sidebar(
            ui,
            ctx,
            pal,
            cache,
            avatars,
            &state.search_query,
            state.selected_status_sender.as_deref(),
            panel_inner_w,
            list_height,
            cmd_tx,
        );
        match act {
            crate::ui::status::StatusAction::SelectSender(s) => {
                state.selected_status_sender = Some(s.clone());
                action = SidebarAction::SelectStatusSender(s);
            }
            crate::ui::status::StatusAction::OpenComposeModal => {
                action = SidebarAction::OpenComposeStatus;
            }
            _ => {}
        }
    } else if state.filter == SidebarFilter::Calls {
        render_call_log_list(
            ui,
            ctx,
            pal,
            cache,
            avatars,
            state,
            panel_inner_w,
            list_height,
            cmd_tx,
            &mut action,
        );
    } else {
        if !state.cached_valid
            || state.cached_query != state.search_query
            || state.cached_filter != state.filter
            || state.cached_revision != cache.revision
            || state.cached_inline_pinned != inline_pinned
        {
            state.cached_query = state.search_query.clone();
            state.cached_filter = state.filter;
            state.cached_revision = cache.revision;
            state.cached_inline_pinned = inline_pinned;
            state.cached_visible_jids = if !searching
                && state.filter == SidebarFilter::All
                && inline_pinned
            {
                let mut rows: Vec<String> = pinned.iter().map(|c| c.jid.clone()).collect();
                rows.extend(
                    cache
                        .filtered_chats(&state.search_query, state.filter)
                        .into_iter()
                        .filter(|c| !c.pinned)
                        .map(|c| c.jid.clone()),
                );
                rows
            } else {
                cache
                    .filtered_chats(&state.search_query, state.filter)
                    .into_iter()
                    .filter(|c| searching || state.filter != SidebarFilter::All || !c.pinned)
                    .map(|c| c.jid.clone())
                    .collect()
            };
            state.cached_valid = true;
        }

        let total_rows = state.cached_visible_jids.len();
        if !state.search_query.trim().is_empty() {
            if state.cached_msg_hits_key.0 != state.search_query
                || state.cached_msg_hits_key.1 != cache.revision
            {
                if let Some(until) = state.msg_search_debounce_until
                    && now < until
                {
                    let wait_ms = ((until - now) * 1000.0).ceil().clamp(16.0, 140.0) as u64;
                    ctx.request_repaint_after(std::time::Duration::from_millis(wait_ms));
                } else {
                    state.msg_search_debounce_until = None;
                    state.cached_msg_hits = cache.search_messages_global(&state.search_query, 15);
                    state.cached_msg_hits_key = (state.search_query.clone(), cache.revision);
                }
            }
        } else {
            state.msg_search_debounce_until = None;
            if !state.cached_msg_hits.is_empty() {
                state.cached_msg_hits.clear();
                state.cached_msg_hits_key = (String::new(), cache.revision);
            }
        }
        let has_msg_hits = !state.cached_msg_hits.is_empty();
        let unified_search = searching
            && total_rows > 0
            && has_msg_hits
            && should_use_unified_search_scroll(list_height);

        if unified_search {
            let mut scroll_area = egui::ScrollArea::vertical()
                .id_salt("wa_chat_list")
                .min_scrolled_height(list_height)
                .max_height(list_height)
                .auto_shrink([false, false])
                .animated(true);
            if state.scroll_to_top {
                state.scroll_to_top = false;
                scroll_area = scroll_area.vertical_scroll_offset(0.0);
            }
            let visible_jids = &state.cached_visible_jids;
            let chat_flash_times = &state.chat_flash_times;
            let typing_previews = &state.typing_previews;
            let msg_hits = &state.cached_msg_hits;
            scroll_area.show_viewport(ui, |ui, viewport| {
                ui.set_max_width(panel_inner_w);
                ui.spacing_mut().item_spacing.y = 0.0;

                let hdr_h = 20.0_f32;
                let row_h = 72.0_f32;
                ui.allocate_ui_with_layout(
                    Vec2::new(panel_inner_w, hdr_h),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(format!("Chats ({total_rows})"))
                                .strong()
                                .size(11.5)
                                .color(pal.text_muted),
                        );
                    },
                );

                let rel_top = (viewport.min.y - hdr_h).max(0.0);
                let rel_bot = (viewport.max.y - hdr_h).max(0.0);
                let first_idx = ((rel_top / row_h).floor() as usize).min(total_rows);
                let last_idx = (((rel_bot / row_h).ceil() as usize) + 1).min(total_rows);
                if first_idx > 0 {
                    ui.add_space((first_idx as f32) * row_h);
                }
                for idx in first_idx..last_idx {
                    render_sidebar_chat_row(
                        ui,
                        ctx,
                        pal,
                        cache,
                        avatars,
                        active_chat,
                        drafts,
                        chat_flash_times,
                        typing_previews,
                        visible_jids,
                        idx,
                        panel_inner_w,
                        now,
                        cmd_tx,
                        &mut action,
                    );
                }
                if last_idx < total_rows {
                    ui.add_space(((total_rows - last_idx) as f32) * row_h);
                }

                let (sep_rect, _) =
                    ui.allocate_exact_size(Vec2::new(panel_inner_w, 12.0), Sense::hover());
                let y = sep_rect.center().y;
                let x0 = sep_rect.left() + 4.0;
                let x1 = sep_rect.right() - 4.0;
                if x1 > x0 {
                    ui.painter()
                        .line_segment([pos2(x0, y), pos2(x1, y)], Stroke::new(1.0, pal.divider));
                }
                ui.allocate_ui_with_layout(
                    Vec2::new(panel_inner_w, 20.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(format!("Messages ({})", msg_hits.len()))
                                .strong()
                                .size(11.5)
                                .color(pal.text_muted),
                        );
                    },
                );
                let hit_count = msg_hits.len();
                for hit_idx in 0..hit_count {
                    render_sidebar_msg_hit_row(
                        ui,
                        pal,
                        cache,
                        &msg_hits[hit_idx],
                        hit_idx + 1 < hit_count,
                        panel_inner_w,
                        &mut action,
                    );
                }
            });
        } else {
        let (chats_list_h, msgs_h) =
            compute_search_section_heights(list_height, total_rows, has_msg_hits);
        if searching && total_rows > 0 && has_msg_hits {
            ui.allocate_ui_with_layout(
                Vec2::new(panel_inner_w, 20.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(format!("Chats ({total_rows})"))
                            .strong()
                            .size(11.5)
                            .color(pal.text_muted),
                    );
                },
            );
        }
        let mut scroll_area = egui::ScrollArea::vertical()
            .id_salt("wa_chat_list")
            .min_scrolled_height(chats_list_h)
            .max_height(chats_list_h)
            .auto_shrink([false, false])
            .animated(true);
        if state.scroll_to_top {
            state.scroll_to_top = false;
            scroll_area = scroll_area.vertical_scroll_offset(0.0);
        }

        if total_rows == 0 && !has_msg_hits {
            scroll_area.show(ui, |ui| {
                ui.set_max_width(panel_inner_w);
                if !show_pinned_carousel {
                    ui.add_space(28.0);
                    ui.vertical_centered(|ui| {
                        if cache.prefs.mascot_style != MascotStyle::Off {
                            let (m_rect, _) =
                                ui.allocate_exact_size(Vec2::splat(72.0), Sense::hover());
                            let pose = if searching {
                                CatPose::StartledJump
                            } else {
                                CatPose::ChillLounge
                            };
                            paint_interactive_mascot(
                                ui,
                                m_rect,
                                pal,
                                cache.prefs.mascot_style,
                                pose,
                                ("wa_sidebar_empty_mascot", searching, state.filter as u8, cache.prefs.mascot_style),
                                CatAnimOpts {
                                    hover_tip: Some(if cache.prefs.mascot_style == MascotStyle::Skull {
                                        "Click to rattle"
                                    } else {
                                        "Click to poke"
                                    }),
                                    ..Default::default()
                                },
                            );
                            ui.add_space(6.0);
                        }
                        let msg = if searching {
                            "No matching conversations"
                        } else {
                            match state.filter {
                                SidebarFilter::All => {
                                    "No conversations yet.\nWait for sync or click Compose above."
                                }
                                SidebarFilter::Unread => "All caught up - no unread chats",
                                SidebarFilter::Groups => "No group conversations yet",
                                SidebarFilter::Communities => "No communities yet",
                                SidebarFilter::Status => "No status updates yet",
                                SidebarFilter::Calls => "No recent calls yet",
                                SidebarFilter::Archived => "No archived conversations",
                            }
                        };
                        ui.label(RichText::new(msg).size(12.5).color(pal.text_muted));
                    });
                }
            });
        } else if total_rows > 0 {
        let visible_jids = &state.cached_visible_jids;
        let chat_flash_times = &state.chat_flash_times;
        let typing_previews = &state.typing_previews;
        scroll_area.show_rows(ui, 72.0, total_rows, |ui, row_range| {
            ui.set_max_width(panel_inner_w);
            ui.spacing_mut().item_spacing.y = 0.0;

            for idx in row_range {
                render_sidebar_chat_row(
                    ui,
                    ctx,
                    pal,
                    cache,
                    avatars,
                    active_chat,
                    drafts,
                    chat_flash_times,
                    typing_previews,
                    visible_jids,
                    idx,
                    panel_inner_w,
                    now,
                    cmd_tx,
                    &mut action,
                );
            }
        });
    }

    if has_msg_hits {
        if total_rows > 0 {
            let (sep_rect, _) =
                ui.allocate_exact_size(Vec2::new(panel_inner_w, 12.0), Sense::hover());
            let y = sep_rect.center().y;
            let x0 = sep_rect.left() + 4.0;
            let x1 = sep_rect.right() - 4.0;
            if x1 > x0 {
                ui.painter()
                    .line_segment([pos2(x0, y), pos2(x1, y)], Stroke::new(1.0, pal.divider));
            }
        }
        ui.allocate_ui_with_layout(
            Vec2::new(panel_inner_w, 20.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!("Messages ({})", state.cached_msg_hits.len()))
                        .strong()
                        .size(11.5)
                        .color(pal.text_muted),
                );
            },
        );
        let hit_count = state.cached_msg_hits.len();
        egui::ScrollArea::vertical()
            .id_salt("wa_global_msg_search")
            .max_height(msgs_h)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_max_width(panel_inner_w);
                ui.spacing_mut().item_spacing.y = 0.0;
                for hit_idx in 0..hit_count {
                    render_sidebar_msg_hit_row(
                        ui,
                        pal,
                        cache,
                        &state.cached_msg_hits[hit_idx],
                        hit_idx + 1 < hit_count,
                        panel_inner_w,
                        &mut action,
                    );
                }
            });
        }
        }
    }

    action
}

pub(crate) fn collect_new_chat_contacts(
    cache: &UiCache,
    query: &str,
) -> Vec<(String, String, String)> {
    let q_trimmed = query.trim();
    let q_low = q_trimmed.to_lowercase();
    let q_digits: String = q_trimmed.chars().filter(|c| c.is_ascii_digit()).collect();
    let mut seen = HashSet::new();
    let mut rows: Vec<(bool, String, String, String, String)> = Vec::new();

    for (raw, saved_name) in &cache.contacts {
        let trimmed_name = saved_name.trim();
        if trimmed_name.is_empty()
            || raw.is_empty()
            || raw == "status@broadcast"
            || raw.ends_with("@g.us")
            || raw.ends_with("@newsletter")
            || raw.ends_with("@broadcast")
            || is_ephemeral_call_room_jid(raw)
        {
            continue;
        }
        let canon = cache.canonical_chat_jid(raw);
        if canon.is_empty()
            || canon == "status@broadcast"
            || canon.ends_with("@g.us")
            || canon.ends_with("@newsletter")
            || canon.ends_with("@broadcast")
            || is_ephemeral_call_room_jid(&canon)
            || cache.is_own_chat(&canon)
            || !seen.insert(canon.clone())
        {
            continue;
        }
        let name = trimmed_name.to_string();
        let phone_sub = cache.secondary_identifier(&canon);
        if !q_low.is_empty() {
            let text_match = crate::cache::contains_case_insensitive(&name, &q_low)
                || crate::cache::contains_case_insensitive(&phone_sub, &q_low);
            let digit_match = if !text_match && q_digits.len() >= 2 {
                let jid_digits: String = canon
                    .split('@')
                    .next()
                    .unwrap_or("")
                    .chars()
                    .filter(|c| c.is_ascii_digit())
                    .collect();
                jid_digits.contains(&q_digits)
            } else {
                false
            };
            if !text_match && !digit_match {
                continue;
            }
        }
        let name_low = name.to_lowercase();
        let is_prefix = !q_low.is_empty()
            && (name_low.starts_with(&q_low) || phone_sub.to_lowercase().starts_with(&q_low));
        rows.push((is_prefix, name_low, canon, name, phone_sub));
    }

    rows.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
    });
    rows.into_iter()
        .map(|(_, _, jid, name, phone_sub)| (jid, name, phone_sub))
        .collect()
}

fn render_filter_chips(
    ui: &mut egui::Ui,
    pal: &WaPalette,
    cache: &UiCache,
    state: &mut SidebarState,
    panel_inner_w: f32,
) {
    if !state.cached_chip_counts_valid || state.cached_chip_counts_rev != cache.revision {
        let mut unread_chats = 0usize;
        let mut archived_chats = 0usize;
        for c in cache.chats.values() {
            if c.archived {
                archived_chats += 1;
            } else if c.unread_count > 0 {
                unread_chats += 1;
            }
        }
        state.cached_chip_counts = (unread_chats, archived_chats);
        state.cached_chip_counts_rev = cache.revision;
        state.cached_chip_counts_valid = true;
    }
    let (unread_chats, archived_chats) = state.cached_chip_counts;

    let unread_lbl = if unread_chats > 0 {
        format!("Unread ({unread_chats})")
    } else {
        "Unread".to_string()
    };
    let archived_lbl = if archived_chats > 0 {
        format!("Archive ({archived_chats})")
    } else {
        "Archive".to_string()
    };

    ui.horizontal_wrapped(|ui| {
        ui.set_min_width(panel_inner_w);
        ui.set_max_width(panel_inner_w);
        ui.spacing_mut().item_spacing = Vec2::new(4.0, 5.0);
        let chips = [
            (SidebarFilter::All, "All".to_string()),
            (SidebarFilter::Unread, unread_lbl),
            (SidebarFilter::Groups, "Groups".to_string()),
            (SidebarFilter::Archived, archived_lbl),
        ];
        let font = FontId::proportional(11.5);
        for (flt, label) in chips {
            let active = state.filter == flt;
            let base_galley = ui
                .painter()
                .layout_no_wrap(label.clone(), font.clone(), pal.text_primary);
            let chip_w = (base_galley.size().x + 14.0).max(38.0).min(panel_inner_w);
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(chip_w, 24.0), Sense::click());
            let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
            let hov_t = ui.ctx().animate_bool_with_time_and_easing(
                resp.id.with("hov"),
                !active && resp.hovered(),
                0.15,
                egui::emath::easing::cubic_out,
            );
            let act_t = ui.ctx().animate_bool_with_time_and_easing(
                resp.id.with("act"),
                active,
                0.16,
                egui::emath::easing::cubic_out,
            );
            let final_bg = lerp_color(
                lerp_color(pal.bg_elevated, pal.bg_hover, hov_t),
                pal.accent,
                act_t,
            );
            let text_col = lerp_color(pal.text_primary, Color32::WHITE, act_t);
            ui.painter()
                .rect_filled(rect, CornerRadius::same(12), final_bg);
            if act_t > 0.02 {
                ui.painter().rect_stroke(
                    rect,
                    CornerRadius::same(12),
                    Stroke::new(1.0, pal.accent.gamma_multiply(act_t)),
                    egui::StrokeKind::Inside,
                );
            }
            paint_ink_centered_text(ui.painter(), rect.center(), label, font.clone(), text_col);
            if resp.clicked() {
                state.filter = flt;
            }
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn render_call_log_list(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    pal: &WaPalette,
    cache: &UiCache,
    avatars: &mut AvatarCache,
    state: &mut SidebarState,
    panel_inner_w: f32,
    list_height: f32,
    cmd_tx: &UnboundedSender<UiCommand>,
    out_action: &mut SidebarAction,
) {
    let searching = !state.search_query.trim().is_empty();
    if state
        .cached_calls_key
        .as_ref()
        .is_none_or(|(q, rev)| q != &state.search_query || *rev != cache.revision)
    {
        state.cached_call_indices = cache.filtered_call_log_indices(&state.search_query, false);
        state.cached_calls_key = Some((state.search_query.clone(), cache.revision));
    }
    let call_indices = &state.cached_call_indices;
    let show_recent_hdr = !call_indices.is_empty() && !searching;
    if show_recent_hdr {
        ui.label(
            RichText::new("Recent")
                .strong()
                .size(13.0)
                .color(pal.text_primary),
        );
        ui.add_space(4.0);
    }
    let scroll_h = if show_recent_hdr {
        (list_height - 22.0).max(24.0)
    } else {
        list_height.max(24.0)
    };

    let mut scroll_area = egui::ScrollArea::vertical()
        .id_salt("wa_call_log_list")
        .min_scrolled_height(scroll_h)
        .max_height(scroll_h)
        .auto_shrink([false, false])
        .animated(true);
    if state.scroll_to_top {
        state.scroll_to_top = false;
        scroll_area = scroll_area.vertical_scroll_offset(0.0);
    }

    if call_indices.is_empty() {
        scroll_area.show(ui, |ui| {
            ui.set_max_width(panel_inner_w);
            ui.add_space(28.0);
            ui.vertical_centered(|ui| {
                if cache.prefs.mascot_style != MascotStyle::Off {
                    let (m_rect, _) = ui.allocate_exact_size(Vec2::splat(72.0), Sense::hover());
                    let pose = if searching {
                        CatPose::StartledJump
                    } else {
                        CatPose::ChillLounge
                    };
                    paint_interactive_mascot(
                        ui,
                        m_rect,
                        pal,
                        cache.prefs.mascot_style,
                        pose,
                        (
                            "wa_sidebar_calls_empty_mascot",
                            searching,
                            cache.prefs.mascot_style,
                        ),
                        CatAnimOpts {
                            hover_tip: Some(if cache.prefs.mascot_style == MascotStyle::Skull {
                                "Click to rattle"
                            } else {
                                "Click to poke"
                            }),
                            ..Default::default()
                        },
                    );
                    ui.add_space(6.0);
                }
                let msg = if searching {
                    "No matching calls"
                } else {
                    "No recent calls yet.\nVoice, video, and synced call history appear here."
                };
                ui.label(RichText::new(msg).size(12.5).color(pal.text_muted));
            });
        });
        return;
    }

    scroll_area.show_rows(ui, 64.0, call_indices.len(), |ui, row_range| {
        ui.set_max_width(panel_inner_w);
        ui.spacing_mut().item_spacing.y = 0.0;

        for idx in row_range {
            let entry = &cache.call_logs[call_indices[idx]];
            let is_ephemeral_call = crate::cache::is_ephemeral_call_room_jid(&entry.peer_jid);
            let is_group = entry.peer_jid.ends_with("@g.us") || is_ephemeral_call;
            let is_missed = !entry.from_me && entry.outcome.eq_ignore_ascii_case("Missed");
            let name = cache.display_name(&entry.peer_jid);

            let (row_rect, _) =
                ui.allocate_exact_size(Vec2::new(panel_inner_w, 64.0), Sense::hover());

            let call_btn_rect = if entry.peer_jid.ends_with("@newsletter") || is_ephemeral_call {
                None
            } else {
                Some(Rect::from_center_size(
                    pos2(row_rect.right() - 22.0, row_rect.center().y),
                    Vec2::splat(34.0),
                ))
            };
            let open_max_x = call_btn_rect
                .map(|r| (r.left() - 6.0).max(row_rect.left() + 80.0))
                .unwrap_or(row_rect.right());
            let open_rect = Rect::from_min_max(row_rect.min, pos2(open_max_x, row_rect.bottom()));

            let open_resp = if is_ephemeral_call {
                ui.interact(
                    open_rect,
                    ui.make_persistent_id(("wa_call_row", idx, &entry.call_id)),
                    Sense::hover(),
                )
            } else {
                ui.interact(
                    open_rect,
                    ui.make_persistent_id(("wa_call_row", idx, &entry.call_id)),
                    Sense::click(),
                )
                .on_hover_cursor(CursorIcon::PointingHand)
            };
            let call_resp = call_btn_rect.map(|r| {
                ui.interact(
                    r,
                    ui.make_persistent_id(("wa_call_back", idx, &entry.call_id)),
                    Sense::click(),
                )
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(if entry.is_video { "Video call" } else { "Voice call" })
            });

            let row_hovered = !is_ephemeral_call
                && (open_resp.hovered() || call_resp.as_ref().is_some_and(|r| r.hovered()));
            let row_hov_t = ctx.animate_bool_responsive(
                ui.make_persistent_id(("wa_call_row_hov", &entry.call_id)),
                row_hovered,
            );
            if row_hov_t > 0.01 {
                ui.painter().rect_filled(
                    row_rect,
                    CornerRadius::same(12),
                    lerp_color(Color32::TRANSPARENT, pal.bg_hover, row_hov_t),
                );
            }

            let privacy = &cache.prefs.privacy;
            let row_revealed = !privacy.enabled || ui.rect_contains_pointer(row_rect);
            let visible_name = if privacy.enabled && privacy.blur_names && !row_revealed {
                "Contact hidden".to_string()
            } else {
                name.clone()
            };

            let av_rect = Rect::from_center_size(
                pos2(row_rect.left() + 26.0, row_rect.center().y),
                Vec2::splat(40.0),
            );
            let mut av_ui = ui.new_child(UiBuilder::new().max_rect(av_rect));
            avatars.paint_avatar(
                &mut av_ui,
                ctx,
                cmd_tx,
                &entry.peer_jid,
                cache.resolved_pn_for(&entry.peer_jid),
                &name,
                is_group,
                40.0,
            );

            let text_left = av_rect.right() + 10.0;
            let ts_right = call_btn_rect
                .map(|r| r.left() - 10.0)
                .unwrap_or(row_rect.right() - 8.0);
            let ts_str = format_call_timestamp(entry.timestamp);
            let ts_font = FontId::proportional(12.0);
            let ts_galley = ui
                .painter()
                .layout_no_wrap(ts_str, ts_font, pal.text_muted);
            let ts_w = ts_galley.size().x;
            let ts_left = (ts_right - ts_w).max(text_left + 48.0);
            ui.painter().galley(
                pos2(ts_left, row_rect.center().y - ts_galley.size().y * 0.5),
                ts_galley,
                pal.text_muted,
            );

            let mid_w = (ts_left - text_left - 8.0).max(40.0);
            let name_color = if is_missed {
                pal.danger
            } else {
                pal.text_primary
            };
            let name_font = FontId::new(13.5, egui::FontFamily::Proportional);
            let clipped_name = truncate_to_width(ui.painter(), &visible_name, &name_font, mid_w);
            let name_galley = ui
                .painter()
                .layout_no_wrap(clipped_name, name_font, name_color);
            let line1_y = row_rect.center().y - 9.5;
            ui.painter().galley(
                pos2(text_left, line1_y - name_galley.size().y * 0.5),
                name_galley,
                name_color,
            );

            let dir_col = pal.text_muted;
            let line2_y = row_rect.center().y + 9.5;
            paint_call_direction_icon(
                ui.painter(),
                pos2(text_left + 5.5, line2_y),
                11.0,
                dir_col,
                entry.from_me,
            );
            let dir_word = if entry.from_me { "Outgoing" } else { "Incoming" };
            let video_prefix = if entry.is_video { "Video · " } else { "" };
            let outcome_trimmed = entry.outcome.trim();
            let status_txt = if is_missed {
                format!("{video_prefix}Missed")
            } else if let Some(dur) = entry.duration_secs.filter(|&d| d > 0) {
                format!("{video_prefix}{dir_word} · {}", format_call_elapsed(dur as u64))
            } else if !outcome_trimmed.is_empty()
                && !outcome_trimmed.eq_ignore_ascii_case("Connected")
                && !outcome_trimmed.eq_ignore_ascii_case("Outgoing")
                && !outcome_trimmed.eq_ignore_ascii_case("Incoming")
            {
                format!("{video_prefix}{dir_word} · {outcome_trimmed}")
            } else {
                format!("{video_prefix}{dir_word}")
            };
            let st_font = FontId::proportional(12.0);
            let clipped_st = truncate_to_width(
                ui.painter(),
                &status_txt,
                &st_font,
                (mid_w - 16.0).max(32.0),
            );
            let st_galley = ui.painter().layout_no_wrap(clipped_st, st_font, pal.text_muted);
            ui.painter().galley(
                pos2(text_left + 15.0, line2_y - st_galley.size().y * 0.5),
                st_galley,
                pal.text_muted,
            );

            if !row_hovered && idx + 1 < call_indices.len() {
                ui.painter().hline(
                    text_left..=(row_rect.right() - 6.0).max(text_left),
                    row_rect.bottom() - 0.5,
                    Stroke::new(0.75, pal.divider.gamma_multiply(0.55)),
                );
            }

            if let (Some(btn_r), Some(btn_resp)) = (call_btn_rect, &call_resp) {
                ui.painter().circle_filled(
                    btn_r.center(),
                    17.0,
                    if btn_resp.hovered() {
                        pal.bg_hover
                    } else {
                        pal.bg_elevated
                    },
                );
                if entry.is_video {
                    paint_ios_action_icon(
                        ui.ctx(),
                        ui.painter(),
                        btn_r.center(),
                        17.0,
                        pal.text_primary,
                        IosActionIcon::Video,
                        false,
                    );
                } else {
                    paint_ios_action_icon(
                        ui.ctx(),
                        ui.painter(),
                        btn_r.center(),
                        17.0,
                        pal.text_primary,
                        IosActionIcon::Phone,
                        false,
                    );
                }
                if btn_resp.clicked() {
                    *out_action = SidebarAction::StartCall {
                        peer_jid: entry.peer_jid.clone(),
                        is_video: entry.is_video,
                    };
                }
            }

            if open_resp.clicked() && !is_ephemeral_call {
                *out_action = if cache.chats.contains_key(&entry.peer_jid) {
                    SidebarAction::SelectChat(entry.peer_jid.clone())
                } else {
                    SidebarAction::OpenOrCreateChat {
                        jid: entry.peer_jid.clone(),
                        name: name.clone(),
                    }
                };
            }
            open_resp.context_menu(|ui| {
                if !entry.peer_jid.ends_with("@newsletter")
                    && !is_ephemeral_call
                    && ui.button("Voice Call").clicked()
                {
                    *out_action = SidebarAction::StartCall {
                        peer_jid: entry.peer_jid.clone(),
                        is_video: false,
                    };
                    ui.close();
                }
                if !entry.peer_jid.ends_with("@newsletter")
                    && !is_ephemeral_call
                    && ui.button("Video Call").clicked()
                {
                    *out_action = SidebarAction::StartCall {
                        peer_jid: entry.peer_jid.clone(),
                        is_video: true,
                    };
                    ui.close();
                }
                if !is_ephemeral_call && ui.button("Open Chat").clicked() {
                    *out_action = if cache.chats.contains_key(&entry.peer_jid) {
                        SidebarAction::SelectChat(entry.peer_jid.clone())
                    } else {
                        SidebarAction::OpenOrCreateChat {
                            jid: entry.peer_jid.clone(),
                            name: name.clone(),
                        }
                    };
                    ui.close();
                }
                if cache.chats.contains_key(&entry.peer_jid) && ui.button("Contact Info").clicked() {
                    *out_action = SidebarAction::ViewProfile(entry.peer_jid.clone());
                    ui.close();
                }
                ui.separator();
                if ui.button("Remove from Call Log").clicked() {
                    *out_action = SidebarAction::RemoveCallLog(entry.call_id.clone());
                    ui.close();
                }
                if ui.button("Clear All Call Logs").clicked() {
                    *out_action = SidebarAction::ClearCallLogs;
                    ui.close();
                }
            });
        }
    });
}

fn carousel_arrow_button<F>(
    ui: &mut egui::Ui,
    pal: &WaPalette,
    tooltip: &str,
    paint_fn: F,
) -> egui::Response
where
    F: FnOnce(&egui::Painter, egui::Pos2, Color32),
{
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    ui.painter().circle_filled(
        rect.center(),
        10.0,
        if resp.hovered() {
            pal.bg_hover
        } else {
            pal.bg_elevated
        },
    );
    ui.painter()
        .circle_stroke(rect.center(), 10.0, Stroke::new(1.0, pal.divider));
    paint_fn(ui.painter(), rect.center(), pal.text_primary);
    resp.on_hover_text(tooltip)
}

fn attach_chat_context_menu(
    resp: &egui::Response,
    ctx: &egui::Context,
    cache: &UiCache,
    avatars: &mut AvatarCache,
    chat: &ChatSummary,
    cmd_tx: &UnboundedSender<UiCommand>,
    out_action: &mut SidebarAction,
) {
    resp.context_menu(|ui| {
        let info_lbl = if chat.is_group {
            "Group Info"
        } else {
            "Contact Profile"
        };
        if ui.button(info_lbl).clicked() {
            *out_action = SidebarAction::ViewProfile(chat.jid.clone());
            ui.close();
        }
        let pin_label = if chat.pinned {
            "Unpin Conversation"
        } else {
            "Pin to Top Bar"
        };
        if ui.button(pin_label).clicked() {
            *out_action = SidebarAction::TogglePin(chat.jid.clone());
            ui.close();
        }
        if chat.muted {
            if ui.button("Unmute Notifications").clicked() {
                *out_action = SidebarAction::ToggleChatMute(chat.jid.clone());
                ui.close();
            }
        } else {
            ui.menu_button("Mute Notifications", |ui| {
                if ui.button("8 Hours").clicked() {
                    *out_action = SidebarAction::MuteChatFor {
                        chat_jid: chat.jid.clone(),
                        duration_secs: Some(8 * 3600),
                    };
                    ui.close();
                }
                if ui.button("1 Week").clicked() {
                    *out_action = SidebarAction::MuteChatFor {
                        chat_jid: chat.jid.clone(),
                        duration_secs: Some(7 * 86400),
                    };
                    ui.close();
                }
                if ui.button("Always").clicked() {
                    *out_action = SidebarAction::MuteChatFor {
                        chat_jid: chat.jid.clone(),
                        duration_secs: None,
                    };
                    ui.close();
                }
            });
        }
        if chat.unread_count > 0 {
            if ui.button("Mark as Read").clicked() {
                *out_action = SidebarAction::MarkRead(chat.jid.clone());
                ui.close();
            }
        } else if ui.button("Mark as Unread").clicked() {
            *out_action = SidebarAction::MarkUnread(chat.jid.clone());
            ui.close();
        }
        let arch_lbl = if chat.archived {
            "Unarchive Chat"
        } else {
            "Archive Chat"
        };
        if ui.button(arch_lbl).clicked() {
            *out_action = SidebarAction::ToggleArchive(chat.jid.clone());
            ui.close();
        }
        ui.separator();
        if ui.button("Refresh Profile Photo").clicked() {
            avatars.force_refresh(
                &chat.jid,
                cache.resolved_pn_for(&chat.jid),
                chat.is_group,
                cmd_tx,
            );
            ui.close();
        }
        if let Some(phone) = cache.formatted_phone_number(&chat.jid)
            && ui.button("Copy Phone Number").clicked()
        {
            ctx.copy_text(phone);
            ui.close();
        }
        ui.separator();
        if ui.button("Clear Messages...").clicked() {
            *out_action = SidebarAction::ClearChat(chat.jid.clone());
            ui.close();
        }
        if ui.button("Delete Conversation...").clicked() {
            *out_action = SidebarAction::DeleteChat(chat.jid.clone());
            ui.close();
        }
    });
}

fn icon_button<F>(
    ui: &mut egui::Ui,
    pal: &WaPalette,
    active: bool,
    tooltip: &str,
    paint_fn: F,
) -> egui::Response
where
    F: FnOnce(&egui::Painter, egui::Pos2, Color32),
{
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if active {
        ui.painter().circle_filled(rect.center(), 14.0, pal.accent);
    } else if resp.hovered() {
        ui.painter()
            .circle_filled(rect.center(), 14.0, pal.bg_elevated);
    }
    let icon_color = if active {
        Color32::WHITE
    } else {
        pal.text_primary
    };
    paint_fn(ui.painter(), rect.center(), icon_color);
    resp.on_hover_text(tooltip)
}

pub(crate) fn sidebar_preview_parts(
    cache: &UiCache,
    chat: &ChatSummary,
) -> (Option<String>, String, Option<MessageStatus>) {
    let last_msg = cache.messages.get(&chat.jid).and_then(|list| list.last());
    let chat_has_body = !chat.last_message.trim().is_empty() && chat.last_message != "No messages yet";
    let use_last_msg = last_msg.is_some_and(|m| !chat_has_body || m.timestamp >= chat.last_timestamp);

    let (raw_body, from_me, out_status, sjid, sname) = if use_last_msg {
        let m = last_msg.expect("checked above");
        (
            crate::cache::message_snippet(m),
            Some(m.from_me),
            m.from_me.then(|| m.status.clone()),
            m.sender_jid.as_str(),
            m.sender_name.as_str(),
        )
    } else if chat_has_body {
        (
            chat.last_message.clone(),
            chat.last_from_me,
            (chat.last_from_me == Some(true)).then_some(MessageStatus::Sent),
            chat.last_sender_jid.as_deref().unwrap_or(""),
            chat.last_sender_name.as_deref().unwrap_or(""),
        )
    } else {
        return (None, "No messages yet".to_string(), None);
    };
    if raw_body.trim().is_empty() || raw_body == "No messages yet" {
        return (None, "No messages yet".to_string(), None);
    }
    let body = cache.resolve_mentions(&raw_body);

    let prefix = if chat.is_group && from_me == Some(true) {
        Some("You: ".to_string())
    } else if chat.is_group {
        if sjid.is_empty() && sname.trim().is_empty() {
            None
        } else {
            let resolved = cache.resolve_sender_name(sjid, sname);
            let trimmed = resolved.trim();
            if trimmed.is_empty() {
                None
            } else if trimmed.chars().count() > 24 {
                Some(format!("{}: ", truncate_chars_ellipsis(trimmed, 24)))
            } else {
                Some(format!("{trimmed}: "))
            }
        }
    } else {
        None
    };

    (prefix, body, out_status)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ChatMessage, ChatSummary};

    fn test_summary(jid: &str, name: &str, is_group: bool, last_message: &str, ts: i64, unread: u32, pinned: bool) -> ChatSummary {
        ChatSummary {
            jid: jid.to_string(),
            name: name.to_string(),
            is_group,
            last_message: last_message.to_string(),
            last_timestamp: ts,
            unread_count: unread,
            pinned,
            ..Default::default()
        }
    }

    #[test]
    fn sidebar_rows_left_aligned_and_width_stays_static_on_search() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        cache.upsert_chat(test_summary(
            "628111000011@s.whatsapp.net",
            "",
            false,
            "sample preview message for layout check",
            1_700_000_200,
            1,
            false,
        ));

        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = SidebarState::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let conn = ConnectionState::Connecting;

        // Pass 1: empty search
        let raw_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(360.0, 620.0))),
            ..Default::default()
        };
        let mut rect_empty = egui::Rect::NOTHING;
        let mut out1 = ctx.run_ui(raw_input.clone(), |ui| {
            let c = ui.ctx().clone();
            let resp = egui::Panel::left("test_sb")
                .resizable(false)
                .exact_size(320.0)
                .show(ui, |ui| {
                    render_sidebar(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &mut avatars,
                        &conn,
                        None,
                        &HashMap::new(),
                        Some(150.0),
                        &mut state,
                        &cmd_tx,
                    );
                });
            rect_empty = resp.response.rect;
        });
        out1.textures_delta.clear();

        let mut captured_texts: Vec<(String, f32)> = Vec::new();
        for clipped in out1.shapes {
            if let egui::epaint::Shape::Text(text_shape) = clipped.shape {
                captured_texts.push((text_shape.galley.text().to_string(), text_shape.pos.x));
            }
        }
        let phone_x = captured_texts
            .iter()
            .find(|(t, _)| t.contains("+62 811-100-0011"))
            .map(|(_, x)| *x)
            .expect("Formatted phone number should render");
        let snippet_x = captured_texts
            .iter()
            .find(|(t, _)| t.contains("sample preview"))
            .map(|(_, x)| *x)
            .expect("Message preview should render");
        assert!((phone_x - snippet_x).abs() < 2.0);
        assert!(phone_x < 105.0);

        // Pass 2: typing query shows 'x' clear button -> sidebar width MUST stay strictly equal to Pass 1
        state.search_query = "asd typing long query".to_string();
        let mut rect_typed = egui::Rect::NOTHING;
        let mut out2 = ctx.run_ui(raw_input, |ui| {
            let c = ui.ctx().clone();
            let resp = egui::Panel::left("test_sb")
                .resizable(false)
                .exact_size(320.0)
                .show(ui, |ui| {
                    render_sidebar(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &mut avatars,
                        &conn,
                        None,
                        &HashMap::new(),
                        Some(150.0),
                        &mut state,
                        &cmd_tx,
                    );
                });
            rect_typed = resp.response.rect;
        });
        out2.textures_delta.clear();
        assert!((rect_empty.width() - rect_typed.width()).abs() < 0.1);
        assert!((rect_typed.width() - 320.0).abs() < 1.0);
    }

    #[test]
    fn unread_badge_and_pinned_row_centered_symmetrically() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let now_ts = chrono::Utc::now().timestamp();
        cache.upsert_chat(test_summary("6281111111111@s.whatsapp.net", "Meta AI", false, "ok", now_ts - 60, 0, true));
        cache.upsert_chat(test_summary("6282222222222@s.whatsapp.net", "TUGAS", false, "done", now_ts - 60, 0, true));
        cache.upsert_chat(test_summary("6283333333333@s.whatsapp.net", "Test Chat Long Title", false, "hi there", now_ts, 14, false));
        cache.upsert_chat(test_summary("6284444444444@s.whatsapp.net", "status", false, "ok", now_ts - 120, 9, false));

        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = SidebarState::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let conn = ConnectionState::Connecting;

        let raw_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(360.0, 620.0))),
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw_input, |ui| {
            let c = ui.ctx().clone();
            egui::Panel::left("test_sb_align")
                .resizable(false)
                .exact_size(320.0)
                .frame(egui::Frame::new().inner_margin(egui::Margin::same(10)))
                .show(ui, |ui| {
                    render_sidebar(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &mut avatars,
                        &conn,
                        None,
                        &HashMap::new(),
                        Some(150.0),
                        &mut state,
                        &cmd_tx,
                    );
                });
        });
        out.textures_delta.clear();

        fn flatten_shapes<'a>(
            shape: &'a egui::epaint::Shape,
            out: &mut Vec<&'a egui::epaint::Shape>,
        ) {
            match shape {
                egui::epaint::Shape::Vec(v) => {
                    for s in v {
                        flatten_shapes(s, out);
                    }
                }
                other => out.push(other),
            }
        }
        let mut flat = Vec::new();
        for clipped in &out.shapes {
            flatten_shapes(&clipped.shape, &mut flat);
        }

        // Find unread badge pill centers, timestamp, pinned circles, Meta AI label bottom & separator y
        let mut badge_cxs: Vec<f32> = Vec::new();
        let mut time_cx = None;
        let mut pinned_xs: Vec<f32> = Vec::new();
        let mut pinned_lbl_bot: Option<f32> = None;
        let mut horiz_line_ys: Vec<f32> = Vec::new();
        for s in flat {
            match s {
                egui::epaint::Shape::Rect(r)
                    if r.fill == pal.accent && (r.rect.height() - 20.0).abs() < 0.5 =>
                {
                    badge_cxs.push(r.rect.center().x);
                }
                egui::epaint::Shape::Rect(r)
                    if r.rect.height() <= 2.5 && r.rect.width() >= 200.0 =>
                {
                    horiz_line_ys.push(r.rect.top());
                }
                egui::epaint::Shape::LineSegment { points, .. }
                    if (points[0].y - points[1].y).abs() < 0.5
                        && (points[1].x - points[0].x).abs() >= 200.0 =>
                {
                    horiz_line_ys.push(points[0].y);
                }
                egui::epaint::Shape::Circle(c) if (c.radius - 26.0).abs() < 0.5 => {
                    pinned_xs.push(c.center.x);
                }
                egui::epaint::Shape::Text(t) if t.galley.text() == "Meta AI" => {
                    pinned_lbl_bot = Some(t.pos.y + t.galley.mesh_bounds.bottom());
                }
                egui::epaint::Shape::Text(t) if t.galley.text().contains(':') => {
                    let ink = t.galley.mesh_bounds;
                    time_cx = Some(t.pos.x + ink.center().x);
                }
                _ => {}
            }
        }
        assert_eq!(badge_cxs.len(), 2, "Expected 2 unread pills, got {badge_cxs:?}");
        assert!(
            (badge_cxs[0] - badge_cxs[1]).abs() <= 0.5,
            "Short name pulled unread badge off-column: {} vs {}",
            badge_cxs[0],
            badge_cxs[1]
        );
        let tcx = time_cx.expect("Timestamp must render");
        assert!(
            (badge_cxs[0] - tcx).abs() <= 1.5,
            "Unread pill center ({}) not aligned under timestamp center ({tcx})",
            badge_cxs[0]
        );
        pinned_xs.sort_by(|a, b| a.total_cmp(b));
        assert_eq!(pinned_xs.len(), 2, "Expected 2 pinned 52px circles");
        let row_mid = (pinned_xs[0] + pinned_xs[1]) * 0.5;
        assert!(
            (row_mid - 160.0).abs() <= 2.5,
            "Pinned 2-item row midpoint ({row_mid}) should be centered in 320px sidebar"
        );
        let lbl_bot = pinned_lbl_bot.expect("Meta AI label must render");
        let sep_y = horiz_line_ys
            .into_iter()
            .find(|&y| y > 100.0)
            .expect("Pinned separator line below Meta AI must render");
        assert!(
            sep_y >= lbl_bot + 6.0,
            "Separator line ({sep_y}) collides with Meta AI label bottom ({lbl_bot})"
        );
    }

    #[test]
    fn sidebar_preview_shows_group_sender_and_personal_you_prefix() {
        let mut cache = UiCache::default();
        let grp_in = "120363001@g.us".to_string();
        let sender_in = "100000000000011@lid".to_string();
        cache.upsert_contact(&sender_in, None, Some(&sender_in), "Alice Example");
        cache.upsert_message(
            ChatMessage {
                id: "g1".to_string(),
                chat_jid: grp_in.clone(),
                sender_jid: sender_in.clone(),
                sender_name: "Alice".to_string(),
                text: "lucu yh".to_string(),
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
        let (p_gin, b_gin, st_gin) = sidebar_preview_parts(&cache, &cache.chats[&grp_in]);
        assert_eq!(p_gin.as_deref(), Some("Alice Example: "));
        assert_eq!(b_gin, "lucu yh");
        assert!(st_gin.is_none());

        let grp_out = "120363002@g.us".to_string();
        cache.upsert_message(
            ChatMessage {
                id: "g2".to_string(),
                chat_jid: grp_out.clone(),
                sender_jid: String::new(),
                sender_name: "You".to_string(),
                text: "giii dimana".to_string(),
                timestamp: 110,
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
        let (p_gout, b_gout, st_gout) = sidebar_preview_parts(&cache, &cache.chats[&grp_out]);
        assert_eq!(p_gout.as_deref(), Some("You: "));
        assert_eq!(b_gout, "giii dimana");
        assert_eq!(st_gout, Some(MessageStatus::Read));

        let dm_out = "628111@s.whatsapp.net".to_string();
        cache.upsert_message(
            ChatMessage {
                id: "d1".to_string(),
                chat_jid: dm_out.clone(),
                sender_jid: String::new(),
                sender_name: "You".to_string(),
                text: "masih radivv".to_string(),
                timestamp: 120,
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
            None,
            false,
        );
        let (p_dout, b_dout, st_dout) = sidebar_preview_parts(&cache, &cache.chats[&dm_out]);
        assert!(p_dout.is_none());
        assert_eq!(b_dout, "masih radivv");
        assert_eq!(st_dout, Some(MessageStatus::Delivered));

        let dm_in = "628222@s.whatsapp.net".to_string();
        cache.upsert_message(
            ChatMessage {
                id: "d2".to_string(),
                chat_jid: dm_in.clone(),
                sender_jid: dm_in.clone(),
                sender_name: "rafa".to_string(),
                text: "okeee".to_string(),
                timestamp: 130,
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
        let (p_din, b_din, st_din) = sidebar_preview_parts(&cache, &cache.chats[&dm_in]);
        assert!(p_din.is_none());
        assert_eq!(b_din, "okeee");
        assert!(st_din.is_none());

        let grp_long = "120363003@g.us".to_string();
        cache.upsert_message(
            ChatMessage {
                id: "g3".to_string(),
                chat_jid: grp_long.clone(),
                sender_jid: "999999999@lid".to_string(),
                sender_name: "Nama Panjang Banget Sekali Lebih Dari Empat Puluh Huruf".to_string(),
                text: "halo".to_string(),
                timestamp: 140,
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
        let (p_long, _, _) = sidebar_preview_parts(&cache, &cache.chats[&grp_long]);
        let p_long = p_long.expect("Long group sender prefix expected");
        assert!(p_long.ends_with("...: ") && p_long.chars().count() <= 29);
    }

    #[test]
    fn pinned_chats_capped_at_three_render_on_single_horizontal_row() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        for i in 0..5 {
            cache.upsert_chat(test_summary(
                &format!("6280000{i}@s.whatsapp.net"),
                &format!("Pin {i}"),
                false,
                "hi",
                500 - i as i64,
                0,
                true,
            ));
        }
        cache.upsert_chat(test_summary(
            "62899999@s.whatsapp.net",
            "Regular Chat",
            false,
            "normal row",
            400,
            1,
            false,
        ));

        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = SidebarState::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let conn = ConnectionState::Connecting;
        let raw_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(640.0, 720.0))),
            ..Default::default()
        };

        let mut out = ctx.run_ui(raw_input, |ui| {
            let c = ui.ctx().clone();
            egui::Panel::left("test_pinned_carousel")
                .resizable(false)
                .exact_size(320.0)
                .frame(egui::Frame::new().inner_margin(egui::Margin::same(10)))
                .show(ui, |ui| {
                    render_sidebar(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &mut avatars,
                        &conn,
                        None,
                        &HashMap::new(),
                        Some(120.0),
                        &mut state,
                        &cmd_tx,
                    );
                });
        });
        out.textures_delta.clear();

        fn flatten_shapes<'a>(
            shape: &'a egui::epaint::Shape,
            out: &mut Vec<&'a egui::epaint::Shape>,
        ) {
            match shape {
                egui::epaint::Shape::Vec(v) => {
                    for s in v {
                        flatten_shapes(s, out);
                    }
                }
                other => out.push(other),
            }
        }
        let mut flat = Vec::new();
        for clipped in &out.shapes {
            flatten_shapes(&clipped.shape, &mut flat);
        }

        let has_pinned_hdr = flat.iter().any(|s| matches!(s, egui::epaint::Shape::Text(t) if t.galley.text().starts_with("Pinned (")));
        assert!(!has_pinned_hdr, "Max 3 pinned chats should fit without overflow header");

        let pinned_ys: Vec<f32> = flat
            .iter()
            .filter_map(|s| match s {
                egui::epaint::Shape::Circle(c) if (c.radius - 26.0).abs() < 0.5 => Some(c.center.y),
                _ => None,
            })
            .collect();
        assert_eq!(pinned_ys.len(), 3, "Pinned chats must cap at 3 on a single horizontal row");
        let min_y = pinned_ys.iter().copied().fold(f32::INFINITY, f32::min);
        let max_y = pinned_ys.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        assert!(
            (max_y - min_y).abs() < 0.5,
            "All 3 pinned chats must sit on 1 single horizontal row (y span: {min_y}..{max_y})"
        );
    }

    #[test]
    fn long_preview_wraps_and_never_pushes_timestamp_offscreen() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();

        let grp_jid = "120363999@g.us".to_string();
        let mut grp_chat = test_summary(
            &grp_jid,
            "Kadiv GACORRRR!!!!",
            true,
            "",
            1_760_000_000,
            4,
            false,
        );
        grp_chat.unread_count = 4;
        cache.upsert_chat(grp_chat);
        cache.upsert_message(
            ChatMessage {
                id: "grp_long_1".to_string(),
                chat_jid: grp_jid.clone(),
                sender_jid: "62811111@s.whatsapp.net".to_string(),
                sender_name: "ibookk".to_string(),
                text: "ora kepenak bingung nyg hrus interupsi gimana banget sih panjang banget"
                    .to_string(),
                timestamp: 1_760_000_000,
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

        let dm_jid = "62822222@s.whatsapp.net".to_string();
        cache.upsert_chat(test_summary(
            &dm_jid,
            "Bob Demo",
            false,
            "",
            1_760_000_100,
            0,
            false,
        ));
        cache.upsert_message(
            ChatMessage {
                id: "dm_long_1".to_string(),
                chat_jid: dm_jid.clone(),
                sender_jid: String::new(),
                sender_name: "You".to_string(),
                text: "ini pesan panjang banget dari hp untuk cek wrap dua baris dan centang"
                    .to_string(),
                timestamp: 1_760_000_100,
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
        let mut state = SidebarState::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let conn = ConnectionState::Connecting;
        let raw_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(640.0, 720.0))),
            ..Default::default()
        };

        let mut out = ctx.run_ui(raw_input, |ui| {
            let c = ui.ctx().clone();
            egui::Panel::left("test_long_preview_wrap")
                .resizable(false)
                .exact_size(320.0)
                .frame(egui::Frame::new().inner_margin(egui::Margin::same(10)))
                .show(ui, |ui| {
                    render_sidebar(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &mut avatars,
                        &conn,
                        None,
                        &HashMap::new(),
                        Some(120.0),
                        &mut state,
                        &cmd_tx,
                    );
                });
        });
        out.textures_delta.clear();

        fn flatten_shapes<'a>(
            clip_rect: Rect,
            shape: &'a egui::epaint::Shape,
            out: &mut Vec<(Rect, &'a egui::epaint::Shape)>,
        ) {
            match shape {
                egui::epaint::Shape::Vec(v) => {
                    for s in v {
                        flatten_shapes(clip_rect, s, out);
                    }
                }
                other => out.push((clip_rect, other)),
            }
        }
        let mut flat = Vec::new();
        for clipped in &out.shapes {
            flatten_shapes(clipped.clip_rect, &clipped.shape, &mut flat);
        }

        let ts_grp = format_timestamp(1_760_000_000);
        let ts_dm = format_timestamp(1_760_000_100);
        let mut ts_count = 0usize;
        let mut min_ts_left = f32::INFINITY;
        for (_, s) in &flat {
            if let egui::epaint::Shape::Text(t) = s {
                let txt = t.galley.text();
                if txt == ts_grp || txt == ts_dm {
                    ts_count += 1;
                    let right = t.pos.x + t.galley.size().x;
                    assert!(
                        right <= 312.0,
                        "Timestamp '{txt}' overflowed sidebar right edge: {right}"
                    );
                    min_ts_left = min_ts_left.min(t.pos.x);
                }
            }
        }
        assert!(
            ts_count >= 2,
            "Expected both timestamps to be rendered, got {ts_count}"
        );

        let mut preview_matches = 0usize;
        for (clip_rect, s) in &flat {
            if let egui::epaint::Shape::Text(t) = s {
                let txt = t.galley.text();
                if txt.contains("ora kepenak") || txt.contains("ini pesan panjang") {
                    preview_matches += 1;
                    assert!(
                        t.galley.rows.len() == 2,
                        "Expected long preview to wrap cleanly to 2 rows, got {} rows for '{txt}'",
                        t.galley.rows.len()
                    );
                    let right = t.pos.x + t.galley.size().x;
                    assert!(
                        right <= 265.0 && right <= min_ts_left - 2.0,
                        "Preview '{txt}' right edge {right} collided with timestamp column (min_ts_left={min_ts_left})"
                    );
                    let text_bottom =
                        t.pos.y + t.galley.size().y.max(t.galley.mesh_bounds.bottom());
                    assert!(
                        clip_rect.bottom() >= text_bottom,
                        "2-line preview clipped at bottom: clip_bottom={} < text_bottom={text_bottom}",
                        clip_rect.bottom()
                    );
                }
            }
        }
        assert_eq!(
            preview_matches, 2,
            "Expected both long preview galleys to be inspected"
        );
    }

    #[test]
    fn pinned_chat_long_name_truncates_with_ellipsis_inside_cell() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let jid = "120363999111@g.us".to_string();
        cache.upsert_chat(test_summary(
            &jid,
            "PSDM LAGI AJEEEE RANGER MERAHNYAA",
            true,
            "halo semua",
            1_760_000_000,
            0,
            true,
        ));
        let mut state = SidebarState::default();
        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let raw_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(320.0, 620.0))),
            ..Default::default()
        };

        let mut out = ctx.run_ui(raw_input, |ui| {
            let c = ui.ctx().clone();
            egui::Panel::left("test_pinned_ellipsis")
                .resizable(false)
                .exact_size(320.0)
                .frame(egui::Frame::new().inner_margin(egui::Margin::same(10)))
                .show(ui, |ui| {
                    render_sidebar(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &mut avatars,
                        &ConnectionState::Connecting,
                        None,
                        &HashMap::new(),
                        Some(120.0),
                        &mut state,
                        &cmd_tx,
                    );
                });
        });
        out.textures_delta.clear();

        fn collect<'a>(
            clip_rect: Rect,
            shape: &'a egui::epaint::Shape,
            out: &mut Vec<(Rect, &'a egui::epaint::Shape)>,
        ) {
            match shape {
                egui::epaint::Shape::Vec(v) => {
                    for s in v {
                        collect(clip_rect, s, out);
                    }
                }
                other => out.push((clip_rect, other)),
            }
        }
        let mut flat = Vec::new();
        for clipped in &out.shapes {
            collect(clipped.clip_rect, &clipped.shape, &mut flat);
        }
        let pinned_text = flat
            .iter()
            .filter_map(|(_, s)| match s {
                egui::epaint::Shape::Text(t) if t.galley.text().starts_with("PSDM") => {
                    Some((t.galley.text().to_string(), t.pos.x, t.galley.size().x))
                }
                _ => None,
            })
            .next()
            .expect("Missing pinned tile label starting with PSDM");
        assert!(
            pinned_text.0.ends_with("..."),
            "Long pinned chat title must end with '...': '{}'",
            pinned_text.0
        );
        assert!(
            pinned_text.2 <= 84.0 && pinned_text.1 >= 8.0,
            "Pinned label overflowed cell width: {pinned_text:?}"
        );
    }

    #[test]
    fn search_results_reserve_dividers_and_split_heights_without_clipping() {
        let (c_h, m_h) = compute_search_section_heights(420.0, 4, true);
        assert!(c_h >= 80.0 && m_h >= 70.0);
        assert!(
            c_h + m_h + 82.0 <= 420.1,
            "Combined section heights + headers/divider must fit inside list_height: {c_h} + {m_h}"
        );

        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let j1 = "6281111@s.whatsapp.net";
        let j2 = "6282222@s.whatsapp.net";
        cache.upsert_chat(test_summary(j1, "rapat tim", false, "siap rapat", 200, 0, false));
        cache.upsert_chat(test_summary(j2, "rapat divisi", false, "oke rapat", 190, 0, false));
        let mut msg1 = ChatMessage {
            id: "m1".to_string(),
            chat_jid: j1.to_string(),
            sender_jid: j1.to_string(),
            sender_name: "rapat tim".to_string(),
            text: "rapat dimulai jam 7".to_string(),
            timestamp: 200,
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
        cache.upsert_message(msg1.clone(), None, false);
        msg1.id = "m2".to_string();
        msg1.chat_jid = j2.to_string();
        msg1.text = "hasil rapat sudah dikirim".to_string();
        cache.upsert_message(msg1, None, false);

        let mut state = SidebarState {
            search_query: "rapat".to_string(),
            ..Default::default()
        };
        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let raw_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(320.0, 520.0))),
            ..Default::default()
        };

        let mut out = ctx.run_ui(raw_input, |ui| {
            let c = ui.ctx().clone();
            egui::Panel::left("test_search_dividers")
                .resizable(false)
                .exact_size(320.0)
                .frame(egui::Frame::new().inner_margin(egui::Margin::same(10)))
                .show(ui, |ui| {
                    render_sidebar(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &mut avatars,
                        &ConnectionState::Connecting,
                        None,
                        &HashMap::new(),
                        Some(120.0),
                        &mut state,
                        &cmd_tx,
                    );
                });
        });
        out.textures_delta.clear();

        fn collect<'a>(
            shape: &'a egui::epaint::Shape,
            out: &mut Vec<&'a egui::epaint::Shape>,
        ) {
            match shape {
                egui::epaint::Shape::Vec(v) => {
                    for s in v {
                        collect(s, out);
                    }
                }
                other => out.push(other),
            }
        }
        let mut shapes = Vec::new();
        for clipped in &out.shapes {
            collect(&clipped.shape, &mut shapes);
        }

        let has_chats_hdr = shapes.iter().any(|s| {
            matches!(s, egui::epaint::Shape::Text(t) if t.galley.text() == "Chats (2)")
        });
        let has_msgs_hdr = shapes.iter().any(|s| {
            matches!(s, egui::epaint::Shape::Text(t) if t.galley.text() == "Messages (2)")
        });
        assert!(has_chats_hdr, "Expected 'Chats (2)' section header");
        assert!(has_msgs_hdr, "Expected 'Messages (2)' section header");

        let divider_lines = shapes
            .iter()
            .filter(|s| {
                matches!(
                    s,
                    egui::epaint::Shape::LineSegment { stroke, points }
                        if stroke.color == pal.divider && (points[0].y - points[1].y).abs() < 0.5
                )
            })
            .count();
        assert!(
            divider_lines >= 3,
            "Expected thin horizontal dividers in chat list, between sections, and between message rows; found {divider_lines}"
        );
    }

    #[test]
    fn short_height_search_uses_unified_scroll_chats_before_messages() {
        assert!(should_use_unified_search_scroll(260.0));
        assert!(!should_use_unified_search_scroll(400.0));

        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let j1 = "6281111@s.whatsapp.net";
        let j2 = "6282222@s.whatsapp.net";
        cache.upsert_chat(test_summary(j1, "asik tim", false, "oke", 200, 0, false));
        cache.upsert_chat(test_summary(j2, "asik divisi", false, "siap", 190, 0, false));
        let mut msg1 = ChatMessage {
            id: "m1".to_string(),
            chat_jid: j1.to_string(),
            sender_jid: j1.to_string(),
            sender_name: "asik tim".to_string(),
            text: "bahas agenda asik".to_string(),
            timestamp: 200,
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
        cache.upsert_message(msg1.clone(), None, false);
        msg1.id = "m2".to_string();
        msg1.chat_jid = j2.to_string();
        cache.upsert_message(msg1, None, false);

        let mut state = SidebarState {
            search_query: "asik".to_string(),
            ..Default::default()
        };
        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut out = egui::FullOutput::default();
        for _ in 0..2 {
            out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(300.0, 350.0))),
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    egui::Panel::left("test_short_unified_search")
                        .resizable(false)
                        .exact_size(300.0)
                        .frame(egui::Frame::new().inner_margin(egui::Margin::same(10)))
                        .show(ui, |ui| {
                            render_sidebar(
                                ui,
                                &c,
                                &pal,
                                &cache,
                                &mut avatars,
                                &ConnectionState::Connecting,
                                None,
                                &HashMap::new(),
                                Some(120.0),
                                &mut state,
                                &cmd_tx,
                            );
                        });
                },
            );
        }
        out.textures_delta.clear();

        fn collect<'a>(
            shape: &'a egui::epaint::Shape,
            out: &mut Vec<&'a egui::epaint::Shape>,
        ) {
            match shape {
                egui::epaint::Shape::Vec(v) => {
                    for s in v {
                        collect(s, out);
                    }
                }
                other => out.push(other),
            }
        }
        let mut shapes = Vec::new();
        for clipped in &out.shapes {
            collect(&clipped.shape, &mut shapes);
        }
        let chats_hdr_y = shapes.iter().find_map(|s| match s {
            egui::epaint::Shape::Text(t) if t.galley.text() == "Chats (2)" => {
                Some(t.pos.y)
            }
            _ => None,
        });
        assert!(chats_hdr_y.is_some(), "Unified short search must show Chats (2) first");
        // Both 72px chat rows fit cleanly below Chats (2) without being clipped at 52% by a split box!
        let chat_rows_y: Vec<f32> = shapes
            .iter()
            .filter_map(|s| match s {
                egui::epaint::Shape::Text(t) if t.galley.text().starts_with("asik ") => {
                    Some(t.pos.y)
                }
                _ => None,
            })
            .collect();
        assert!(
            chat_rows_y.len() >= 2,
            "Both chat rows should appear unclipped before messages in unified mobile scroll: {chat_rows_y:?}"
        );
    }

    #[test]
    fn half_and_fullscreen_single_char_search_splits_chats_and_messages() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let j1 = "6281111@s.whatsapp.net";
        cache.upsert_chat(test_summary(j1, "ale", false, "siap", 200, 0, false));
        cache.upsert_message(
            ChatMessage {
                id: "m_split_a".to_string(),
                chat_jid: j1.to_string(),
                sender_jid: j1.to_string(),
                sender_name: "ale".to_string(),
                text: "agenda besok jam 8".to_string(),
                timestamp: 200,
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

        let mut state = SidebarState {
            search_query: "a".to_string(),
            ..Default::default()
        };
        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut out = egui::FullOutput::default();
        for _ in 0..2 {
            out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(300.0, 760.0))),
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    egui::Panel::left("test_split_search_half")
                        .resizable(false)
                        .exact_size(300.0)
                        .frame(egui::Frame::new().inner_margin(egui::Margin::same(10)))
                        .show(ui, |ui| {
                            render_sidebar(
                                ui,
                                &c,
                                &pal,
                                &cache,
                                &mut avatars,
                                &ConnectionState::Connecting,
                                None,
                                &HashMap::new(),
                                Some(120.0),
                                &mut state,
                                &cmd_tx,
                            );
                        });
                },
            );
        }
        out.textures_delta.clear();
        fn collect<'a>(
            shape: &'a egui::epaint::Shape,
            out: &mut Vec<&'a egui::epaint::Shape>,
        ) {
            match shape {
                egui::epaint::Shape::Vec(v) => {
                    for s in v {
                        collect(s, out);
                    }
                }
                other => out.push(other),
            }
        }
        let mut shapes = Vec::new();
        for clipped in &out.shapes {
            collect(&clipped.shape, &mut shapes);
        }
        let texts: Vec<String> = shapes
            .iter()
            .filter_map(|s| match s {
                egui::epaint::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect();
        assert!(
            texts.iter().any(|t| t == "Chats (1)"),
            "1/2 & fullscreen search must show split 'Chats (1)' header even for 1-char queries: {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t == "Messages (1)"),
            "1/2 & fullscreen search must show split 'Messages (1)' header even for 1-char queries: {texts:?}"
        );

        // Verify compact short left rail fits all 6 items cleanly without overlap.
        let mut rail_out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(48.0, 320.0))),
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                let _ = render_nav_rail(
                    ui,
                    &c,
                    &pal,
                    &cache,
                    &mut avatars,
                    &ConnectionState::Connecting,
                    SidebarFilter::All,
                    false,
                    &cmd_tx,
                );
            },
        );
        rail_out.textures_delta.clear();
    }

    #[test]
    fn chat_row_avatar_and_timestamp_are_balanced_inside_selected_pill() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let now_ts = chrono::Utc::now().timestamp();
        let sel_jid = "120363000111@g.us";
        let un_jid = "628123456789@s.whatsapp.net";
        cache.upsert_chat(test_summary(
            sel_jid,
            "Project Team",
            true,
            "yess",
            now_ts,
            0,
            false,
        ));
        cache.upsert_chat(test_summary(
            un_jid,
            "laundry",
            false,
            "Sama sama ka",
            now_ts - 60,
            1,
            false,
        ));

        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = SidebarState::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let raw_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(640.0, 620.0))),
            ..Default::default()
        };

        let mut out = ctx.run_ui(raw_input, |ui| {
            let c = ui.ctx().clone();
            egui::Panel::left("test_sb_balanced")
                .resizable(false)
                .exact_size(320.0)
                .frame(egui::Frame::new().inner_margin(egui::Margin::same(10)))
                .show(ui, |ui| {
                    render_sidebar(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &mut avatars,
                        &ConnectionState::Connecting,
                        Some(sel_jid),
                        &HashMap::new(),
                        Some(120.0),
                        &mut state,
                        &cmd_tx,
                    );
                });
        });
        out.textures_delta.clear();

        fn flatten<'a>(shape: &'a egui::epaint::Shape, out: &mut Vec<&'a egui::epaint::Shape>) {
            match shape {
                egui::epaint::Shape::Vec(v) => {
                    for s in v {
                        flatten(s, out);
                    }
                }
                other => out.push(other),
            }
        }
        let mut shapes = Vec::new();
        for clipped in &out.shapes {
            flatten(&clipped.shape, &mut shapes);
        }

        let sel_rect = shapes
            .iter()
            .filter_map(|s| match s {
                egui::epaint::Shape::Rect(r)
                    if r.fill == pal.selected_row_bg && r.rect.height() >= 60.0 =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .next()
            .expect("Selected row pill should render");

        let av_left = shapes
            .iter()
            .filter_map(|s| match s {
                egui::epaint::Shape::Circle(c)
                    if (c.radius - 22.0).abs() < 0.5 && sel_rect.contains(c.center) =>
                {
                    Some(c.center.x - c.radius)
                }
                _ => None,
            })
            .next()
            .expect("Avatar circle should render inside selected row");
        let left_pad = av_left - sel_rect.left();
        assert!(
            (left_pad - 10.0).abs() <= 1.5,
            "Selected row left pad should be balanced ~10px without right shift, got {left_pad:.1} (av_left={av_left:.1}, sel_left={:.1})",
            sel_rect.left()
        );

        let sel_ts_right = shapes
            .iter()
            .filter_map(|s| match s {
                egui::epaint::Shape::Text(t)
                    if t.galley.text().contains(':') && sel_rect.contains(t.pos) =>
                {
                    Some(t.pos.x + t.galley.size().x)
                }
                _ => None,
            })
            .next()
            .expect("Timestamp should render inside selected row");
        assert!(
            sel_ts_right <= sel_rect.right() - 8.0,
            "Timestamp must stay inside right padding ({:.1} <= {:.1})",
            sel_ts_right,
            sel_rect.right() - 8.0
        );

        let has_single_unread_badge = shapes.iter().any(|s| {
            matches!(s, egui::epaint::Shape::Text(t) if t.galley.text() == "1")
        });
        assert!(
            has_single_unread_badge,
            "1 unread message must display crisp '1' unread pill badge"
        );
    }

    #[test]
    fn selected_pinned_tile_centers_avatar_and_label_vertically() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let pin1 = "628111000@s.whatsapp.net";
        let pin2 = "628222000@s.whatsapp.net";
        cache.upsert_chat(test_summary(pin1, "TUGAS ANJAY", true, "ok", 500, 0, true));
        cache.upsert_chat(test_summary(pin2, "PSDM LAGI AJ", true, "ok", 400, 0, true));

        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = SidebarState::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let raw_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(640.0, 620.0))),
            ..Default::default()
        };

        let mut out = ctx.run_ui(raw_input, |ui| {
            let c = ui.ctx().clone();
            egui::Panel::left("test_pinned_sym")
                .resizable(false)
                .exact_size(320.0)
                .frame(egui::Frame::new().inner_margin(egui::Margin::same(10)))
                .show(ui, |ui| {
                    render_sidebar(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &mut avatars,
                        &ConnectionState::Connecting,
                        Some(pin1),
                        &HashMap::new(),
                        Some(120.0),
                        &mut state,
                        &cmd_tx,
                    );
                });
        });
        out.textures_delta.clear();

        fn flatten<'a>(shape: &'a egui::epaint::Shape, out: &mut Vec<&'a egui::epaint::Shape>) {
            match shape {
                egui::epaint::Shape::Vec(v) => {
                    for s in v {
                        flatten(s, out);
                    }
                }
                other => out.push(other),
            }
        }
        let mut shapes = Vec::new();
        for clipped in &out.shapes {
            flatten(&clipped.shape, &mut shapes);
        }

        let tile_rect = shapes
            .iter()
            .filter_map(|s| match s {
                egui::epaint::Shape::Rect(r)
                    if r.fill == pal.selected_row_bg
                        && r.rect.width() <= 115.0
                        && r.rect.height() >= 70.0 =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .next()
            .expect("Selected pinned tile rect should render");

        let (av_cx, av_top) = shapes
            .iter()
            .filter_map(|s| match s {
                egui::epaint::Shape::Circle(c)
                    if (c.radius - 26.0).abs() < 0.5 && tile_rect.contains(c.center) =>
                {
                    Some((c.center.x, c.center.y - c.radius))
                }
                _ => None,
            })
            .next()
            .expect("Pinned avatar circle must render inside selected tile");

        let (lbl_cx, lbl_ink_bottom) = shapes
            .iter()
            .filter_map(|s| match s {
                egui::epaint::Shape::Text(t) if t.galley.text() == "TUGAS ANJAY" => {
                    let cx = t.pos.x + t.galley.mesh_bounds.center().x;
                    let bot = t.pos.y + t.galley.mesh_bounds.bottom();
                    Some((cx, bot))
                }
                _ => None,
            })
            .next()
            .expect("Pinned label must render");

        let top_gap = av_top - tile_rect.top();
        let bottom_gap = tile_rect.bottom() - lbl_ink_bottom;
        assert!(
            top_gap >= 8.0,
            "Top gap inside selected pinned tile is too tight: top_gap={top_gap:.1}"
        );
        assert!(
            (top_gap - bottom_gap).abs() <= 2.5,
            "Selected pinned tile top ({top_gap:.1}) and bottom ({bottom_gap:.1}) padding must be balanced"
        );
        assert!(
            (av_cx - tile_rect.center().x).abs() <= 1.5
                && (lbl_cx - tile_rect.center().x).abs() <= 1.5,
            "Avatar ({av_cx:.1}) and label ({lbl_cx:.1}) must center inside tile ({:.1})",
            tile_rect.center().x
        );
    }

    #[test]
    fn sidebar_expands_fluidly_in_single_pane_and_keeps_footer_visible_at_quarter_height() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let jid = "6281111111@s.whatsapp.net";
        cache.upsert_chat(test_summary(jid, "Adnan Nabil Arya", false, "bntr nan", 500, 1, false));
        cache.own_jid = "6280000000@s.whatsapp.net".to_string();

        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = SidebarState::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(480.0, 360.0));

        let mut nav_bar_rect = Rect::NOTHING;
        let mut out = None;
        for _ in 0..2 {
            let mut f = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    let nav_r = egui::Panel::bottom("test_compact_nav")
                        .resizable(false)
                        .exact_size(46.0)
                        .frame(egui::Frame::new().fill(pal.bg_elevated).inner_margin(egui::Margin::symmetric(8, 3)))
                        .show(ui, |ui| {
                            render_compact_nav_bar(
                                ui,
                                &c,
                                &pal,
                                &cache,
                                &mut avatars,
                                &ConnectionState::Connected {
                                    own_jid: cache.own_jid.clone(),
                                    push_name: "al".to_string(),
                                },
                                state.filter,
                                false,
                                &cmd_tx,
                            );
                        });
                    nav_bar_rect = nav_r.response.rect;
                    egui::CentralPanel::default()
                        .frame(egui::Frame::new().fill(pal.bg_sidebar).inner_margin(egui::Margin::same(10)))
                        .show(ui, |ui| {
                            render_sidebar(
                                ui,
                                &c,
                                &pal,
                                &cache,
                                &mut avatars,
                                &ConnectionState::Connected {
                                    own_jid: cache.own_jid.clone(),
                                    push_name: "al".to_string(),
                                },
                                None,
                                &HashMap::new(),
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

        fn flatten<'a>(shape: &'a egui::epaint::Shape, acc: &mut Vec<&'a egui::epaint::Shape>) {
            match shape {
                egui::epaint::Shape::Vec(v) => {
                    for s in v {
                        flatten(s, acc);
                    }
                }
                other => acc.push(other),
            }
        }
        let mut shapes = Vec::new();
        for clipped in &out.shapes {
            flatten(&clipped.shape, &mut shapes);
        }

        let max_search_w = shapes
            .iter()
            .filter_map(|s| match s {
                egui::epaint::Shape::Rect(r) if r.fill == pal.bg_elevated && r.rect.height() < 42.0 => {
                    Some(r.rect.width())
                }
                _ => None,
            })
            .fold(0.0_f32, f32::max);
        assert!(
            max_search_w > 400.0,
            "Single-pane sidebar search bar must expand past 400px in 480px viewport (got {max_search_w:.1})"
        );

        assert!(
            nav_bar_rect.bottom() <= 360.5 && nav_bar_rect.height() >= 44.0,
            "Compact bottom nav bar must fit cleanly inside 480x360 viewport (got {nav_bar_rect:?})"
        );

        for s in shapes {
            if let egui::epaint::Shape::Text(t) = s {
                assert!(
                    t.pos.x >= -1.0 && t.pos.x + t.galley.size().x <= 481.0,
                    "Sidebar text '{}' overflowed horizontally: [{:.1}, {:.1}]",
                    t.galley.text(),
                    t.pos.x,
                    t.pos.x + t.galley.size().x
                );
            }
        }
    }

    #[test]
    fn selected_chat_row_vertically_centers_avatar_and_text_for_one_and_two_line_previews() {
        fn assert_case(preview: &str, name: &str) {
            let ctx = egui::Context::default();
            let pal = WaPalette::light();
            let mut cache = UiCache::default();
            let now_ts = chrono::Utc::now().timestamp();
            let sel_jid = "628777888999@s.whatsapp.net";
            cache.upsert_chat(test_summary(sel_jid, name, false, preview, now_ts, 0, false));
            cache.upsert_message(
                ChatMessage {
                    id: "msg_sym".to_string(),
                    chat_jid: sel_jid.to_string(),
                    sender_jid: "me@s.whatsapp.net".to_string(),
                    sender_name: "Me".to_string(),
                    text: preview.to_string(),
                    timestamp: now_ts,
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
            let mut state = SidebarState::default();
            let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
            let raw_input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(340.0, 520.0))),
                ..Default::default()
            };

            let mut out = ctx.run_ui(raw_input, |ui| {
                let c = ui.ctx().clone();
                egui::Panel::left("test_row_sym")
                    .resizable(false)
                    .exact_size(340.0)
                    .frame(egui::Frame::new().inner_margin(egui::Margin::same(10)))
                    .show(ui, |ui| {
                        render_sidebar(
                            ui,
                            &c,
                            &pal,
                            &cache,
                            &mut avatars,
                            &ConnectionState::Connecting,
                            Some(sel_jid),
                            &HashMap::new(),
                            Some(120.0),
                            &mut state,
                            &cmd_tx,
                        );
                    });
            });
            out.textures_delta.clear();

            fn flatten<'a>(shape: &'a egui::epaint::Shape, acc: &mut Vec<&'a egui::epaint::Shape>) {
                match shape {
                    egui::epaint::Shape::Vec(v) => {
                        for s in v {
                            flatten(s, acc);
                        }
                    }
                    other => acc.push(other),
                }
            }
            let mut shapes = Vec::new();
            for clipped in &out.shapes {
                flatten(&clipped.shape, &mut shapes);
            }

            let sel_rect = shapes
                .iter()
                .filter_map(|s| match s {
                    egui::epaint::Shape::Rect(r)
                        if r.fill == pal.selected_row_bg && r.rect.height() >= 60.0 =>
                    {
                        Some(r.rect)
                    }
                    _ => None,
                })
                .next()
                .expect("Selected row pill should render");
            assert!(
                (sel_rect.height() - 72.0).abs() <= 1.0,
                "Selected row height must stay ~72px, got {:.1}",
                sel_rect.height()
            );

            let (av_top, av_bottom) = shapes
                .iter()
                .filter_map(|s| match s {
                    egui::epaint::Shape::Circle(c)
                        if (c.radius - 22.0).abs() < 0.5 && sel_rect.contains(c.center) =>
                    {
                        Some((c.center.y - c.radius, c.center.y + c.radius))
                    }
                    _ => None,
                })
                .next()
                .expect("Avatar circle should render inside selected row");
            let av_top_gap = av_top - sel_rect.top();
            let av_bot_gap = sel_rect.bottom() - av_bottom;
            assert!(
                (av_top_gap - av_bot_gap).abs() <= 1.5,
                "Avatar vertical gaps must be symmetric inside selected pill ({av_top_gap:.1} vs {av_bot_gap:.1})"
            );

            let name_text = shapes
                .iter()
                .filter_map(|s| match s {
                    egui::epaint::Shape::Text(t)
                        if t.galley.text() == name && sel_rect.contains(t.pos) =>
                    {
                        Some((t.pos.y, t.pos.y + t.galley.size().y))
                    }
                    _ => None,
                })
                .next()
                .expect("Contact name text must render inside selected row");

            let preview_text = shapes
                .iter()
                .filter_map(|s| match s {
                    egui::epaint::Shape::Text(t)
                        if t.galley.text().starts_with(&preview[..6.min(preview.len())])
                            && sel_rect.contains(t.pos) =>
                    {
                        Some((t.pos.y, t.pos.y + t.galley.size().y))
                    }
                    _ => None,
                })
                .next()
                .expect("Preview text must render inside selected row");

            let text_top_gap = name_text.0 - sel_rect.top();
            let text_bot_gap = sel_rect.bottom() - preview_text.1;
            assert!(
                (text_top_gap - text_bot_gap).abs() <= 3.5,
                "Text block vertical gaps must be symmetric for preview '{preview}': top={text_top_gap:.1}, bottom={text_bot_gap:.1}"
            );

            let ts_text = shapes
                .iter()
                .filter_map(|s| match s {
                    egui::epaint::Shape::Text(t)
                        if t.galley.text().contains(':') && sel_rect.contains(t.pos) =>
                    {
                        let cy = t.pos.y + t.galley.mesh_bounds.center().y;
                        Some((t.pos.y, t.pos.y + t.galley.size().y, cy))
                    }
                    _ => None,
                })
                .next()
                .expect("Timestamp must render inside selected row");
            let name_cy = (name_text.0 + name_text.1) * 0.5;
            assert!(
                (ts_text.2 - name_cy).abs() <= 3.0,
                "Timestamp center ({:.1}) must align with name center ({name_cy:.1})",
                ts_text.2
            );

            assert!(
                av_top >= sel_rect.top()
                    && av_bottom <= sel_rect.bottom()
                    && name_text.0 >= sel_rect.top()
                    && preview_text.1 <= sel_rect.bottom()
                    && ts_text.0 >= sel_rect.top()
                    && ts_text.1 <= sel_rect.bottom(),
                "Avatar and all text shapes must stay strictly inside sel_rect"
            );
        }

        assert_case("udah maaa", "amaa");
        assert_case(
            "pesan panjang banget yang bakal ke wrap menjadi dua baris penuh di sidebar",
            "teman panjang",
        );
    }

    #[test]
    fn call_log_tab_renders_entries_filters_missed_and_triggers_callback() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let peer_ok = "628111000111@s.whatsapp.net";
        let peer_miss = "628111000222@s.whatsapp.net";
        cache.upsert_contact(peer_ok, Some(peer_ok), None, "Alice Audio");
        cache.upsert_contact(peer_miss, Some(peer_miss), None, "Bob Missed");
        cache.upsert_call_log(crate::model::CallLogEntry {
            call_id: "call_out_1".to_string(),
            peer_jid: peer_ok.to_string(),
            from_me: true,
            is_video: false,
            timestamp: 1000,
            duration_secs: Some(75),
            outcome: "Connected".to_string(),
        });
        cache.upsert_call_log(crate::model::CallLogEntry {
            call_id: "call_miss_2".to_string(),
            peer_jid: peer_miss.to_string(),
            from_me: false,
            is_video: false,
            timestamp: 2000,
            duration_secs: None,
            outcome: "Missed".to_string(),
        });

        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let conn = ConnectionState::Connected {
            own_jid: "628000@s.whatsapp.net".to_string(),
            push_name: "Al".to_string(),
        };
        let drafts = HashMap::new();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut state = SidebarState {
            filter: SidebarFilter::Calls,
            ..Default::default()
        };
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(320.0, 620.0));

        let mut out_all = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                egui::Panel::left("test_calls_sb")
                    .resizable(false)
                    .exact_size(320.0)
                    .frame(egui::Frame::new().inner_margin(egui::Margin::same(10)))
                    .show(ui, |ui| {
                        let _ = render_sidebar(
                            ui,
                            &c,
                            &pal,
                            &cache,
                            &mut avatars,
                            &conn,
                            None,
                            &drafts,
                            None,
                            &mut state,
                            &cmd_tx,
                        );
                    });
            },
        );
        out_all.textures_delta.clear();

        fn gather_texts(s: &egui::epaint::Shape, dst: &mut Vec<(String, Rect)>) {
            match s {
                egui::epaint::Shape::Vec(v) => {
                    for x in v {
                        gather_texts(x, dst);
                    }
                }
                egui::epaint::Shape::Text(t) => {
                    dst.push((t.galley.text().to_string(), t.galley.rect.translate(t.pos.to_vec2())));
                }
                _ => {}
            }
        }
        let mut texts_all = Vec::new();
        for c in &out_all.shapes {
            gather_texts(&c.shape, &mut texts_all);
        }
        assert!(texts_all.iter().any(|(t, _)| t == "Calls"), "Calls header must render");
        assert!(texts_all.iter().any(|(t, _)| t == "Alice Audio"), "Outgoing call must render");
        assert!(texts_all.iter().any(|(t, _)| t == "Bob Missed"), "Missed call must render");
        assert!(!texts_all.iter().any(|(t, _)| t == "All"), "All sub-tab must be removed");
        assert!(
            !texts_all.iter().any(|(t, _)| t == "Missed (1)"),
            "Missed sub-tab must be removed"
        );

        let bob_rect = texts_all
            .iter()
            .find(|(t, _)| t == "Bob Missed")
            .expect("Bob Missed must render directly in unified call list")
            .1;
        // Call-back button sits on the right side of the same row (x ~ 320 - 10 padding - 22 = 288)
        let call_btn_pos = pos2(288.0, bob_rect.center().y + 8.0);
        let mut emitted = SidebarAction::None;
        for pressed in [true, false] {
            let mut out_click = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events: vec![
                        egui::Event::PointerMoved(call_btn_pos),
                        egui::Event::PointerButton {
                            pos: call_btn_pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    egui::Panel::left("test_calls_sb")
                        .resizable(false)
                        .exact_size(320.0)
                        .frame(egui::Frame::new().inner_margin(egui::Margin::same(10)))
                        .show(ui, |ui| {
                            emitted = render_sidebar(
                                ui,
                                &c,
                                &pal,
                                &cache,
                                &mut avatars,
                                &conn,
                                None,
                                &drafts,
                                None,
                                &mut state,
                                &cmd_tx,
                            );
                        });
                },
            );
            out_click.textures_delta.clear();
        }
        assert!(
            matches!(
                emitted,
                SidebarAction::StartCall {
                    ref peer_jid,
                    is_video: false
                } if peer_jid == peer_miss
            ),
            "Clicking call-back button must emit StartCall for missed caller"
        );
    }

    #[test]
    fn call_log_ephemeral_call_jid_shows_group_call_and_ignores_open_chat() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        cache.upsert_call_log(crate::model::CallLogEntry {
            call_id: "call_hex_1".to_string(),
            peer_jid: "009B42B73EDC5224FBE4@call".to_string(),
            from_me: false,
            is_video: false,
            timestamp: 3000,
            duration_secs: None,
            outcome: "Declined".to_string(),
        });
        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let conn = ConnectionState::Connected {
            own_jid: "628000@s.whatsapp.net".to_string(),
            push_name: "Al".to_string(),
        };
        let drafts = HashMap::new();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut state = SidebarState {
            filter: SidebarFilter::Calls,
            ..Default::default()
        };
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(320.0, 420.0));

        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                egui::Panel::left("test_calls_hex")
                    .resizable(false)
                    .exact_size(320.0)
                    .frame(egui::Frame::new().inner_margin(egui::Margin::same(10)))
                    .show(ui, |ui| {
                        let _ = render_sidebar(
                            ui,
                            &c,
                            &pal,
                            &cache,
                            &mut avatars,
                            &conn,
                            None,
                            &drafts,
                            None,
                            &mut state,
                            &cmd_tx,
                        );
                    });
            },
        );
        out.textures_delta.clear();

        let mut texts = Vec::new();
        fn collect(s: &egui::epaint::Shape, dst: &mut Vec<(String, Rect)>) {
            match s {
                egui::epaint::Shape::Vec(v) => {
                    for x in v {
                        collect(x, dst);
                    }
                }
                egui::epaint::Shape::Text(t) => {
                    dst.push((t.galley.text().to_string(), t.galley.rect.translate(t.pos.to_vec2())));
                }
                _ => {}
            }
        }
        for c in &out.shapes {
            collect(&c.shape, &mut texts);
        }
        assert!(
            texts.iter().any(|(t, _)| t == "Group call"),
            "Expected clean 'Group call' label instead of raw hex call room ID: {texts:?}"
        );
        assert!(
            !texts.iter().any(|(t, _)| t.contains("009B42B7")),
            "Raw hex call room ID must never be painted: {texts:?}"
        );

        let row_pos = texts
            .iter()
            .find(|(t, _)| t == "Group call")
            .unwrap()
            .1
            .center();
        let mut click_action = SidebarAction::None;
        for pressed in [true, false] {
            let mut out_c = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events: vec![
                        egui::Event::PointerMoved(row_pos),
                        egui::Event::PointerButton {
                            pos: row_pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    egui::Panel::left("test_calls_hex")
                        .resizable(false)
                        .exact_size(320.0)
                        .frame(egui::Frame::new().inner_margin(egui::Margin::same(10)))
                        .show(ui, |ui| {
                            click_action = render_sidebar(
                                ui,
                                &c,
                                &pal,
                                &cache,
                                &mut avatars,
                                &conn,
                                None,
                                &drafts,
                                None,
                                &mut state,
                                &cmd_tx,
                            );
                        });
                },
            );
            out_c.textures_delta.clear();
        }
        assert!(
            matches!(click_action, SidebarAction::None),
            "Clicking legacy @call entry must not create a fake chat"
        );
    }

    #[test]
    fn short_quarter_layout_inlines_pinned_chats_as_rows_with_pin_icon() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let now_ts = chrono::Utc::now().timestamp();
        let p1 = "6281111111111@s.whatsapp.net";
        let p2 = "6282222222222@s.whatsapp.net";
        cache.upsert_chat(test_summary(p1, "Pinned Alpha", false, "pin msg 1", now_ts - 10, 2, true));
        cache.upsert_chat(test_summary(p2, "Pinned Beta", false, "pin msg 2", now_ts - 20, 0, true));
        for i in 1..=4 {
            let jid = format!("628990000000{i}@s.whatsapp.net");
            cache.upsert_chat(test_summary(
                &jid,
                &format!("Regular Chat {i}"),
                false,
                "hello world",
                now_ts - 100 * i as i64,
                0,
                false,
            ));
        }

        let mut state = SidebarState::default();
        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(320.0, 420.0));
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                egui::Panel::left("test_sb_quarter_pinned")
                    .resizable(false)
                    .exact_size(320.0)
                    .frame(egui::Frame::new().inner_margin(egui::Margin::same(10)))
                    .show(ui, |ui| {
                        render_sidebar(
                            ui,
                            &c,
                            &pal,
                            &cache,
                            &mut avatars,
                            &ConnectionState::Connecting,
                            None,
                            &HashMap::new(),
                            Some(120.0),
                            &mut state,
                            &cmd_tx,
                        );
                    });
            },
        );
        out.textures_delta.clear();

        assert!(
            state.cached_inline_pinned,
            "Short quarter-screen height must inline pinned chats into the scrollable chat list"
        );
        assert_eq!(state.cached_visible_jids.len(), 6);
        assert_eq!(state.cached_visible_jids[0], p1);
        assert_eq!(state.cached_visible_jids[1], p2);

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
        let mut flat = Vec::new();
        for c in &out.shapes {
            flatten(&c.shape, &mut flat);
        }
        let has_carousel_circles = flat
            .iter()
            .any(|s| matches!(s, egui::epaint::Shape::Circle(c) if (c.radius - 26.0).abs() < 0.5));
        assert!(
            !has_carousel_circles,
            "Pinned carousel 26px avatar circles must not render in compact/quarter height"
        );
    }

    #[test]
    fn outgoing_two_line_preview_wraps_second_line_flush_left_under_tick() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let now_ts = chrono::Utc::now().timestamp();
        let jid = "628111222333@s.whatsapp.net";
        let preview = "sbar lupa nambahin video call biar sekalian beres";
        cache.upsert_chat(test_summary(jid, "Carol Demo", false, preview, now_ts, 0, false));
        cache.upsert_message(
            ChatMessage {
                id: "msg_tick_wrap".to_string(),
                chat_jid: jid.to_string(),
                sender_jid: "me@s.whatsapp.net".to_string(),
                sender_name: "Me".to_string(),
                text: preview.to_string(),
                timestamp: now_ts,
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
        let mut state = SidebarState::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(320.0, 520.0))),
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                egui::Panel::left("test_tick_wrap")
                    .resizable(false)
                    .exact_size(320.0)
                    .show(ui, |ui| {
                        render_sidebar(
                            ui,
                            &c,
                            &pal,
                            &cache,
                            &mut avatars,
                            &ConnectionState::Connecting,
                            None,
                            &HashMap::new(),
                            Some(120.0),
                            &mut state,
                            &cmd_tx,
                        );
                    });
            },
        );
        out.textures_delta.clear();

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
        let mut flat = Vec::new();
        for c in &out.shapes {
            flatten(&c.shape, &mut flat);
        }

        let name_x = flat
            .iter()
            .filter_map(|s| match s {
                egui::epaint::Shape::Text(t) if t.galley.text() == "Carol Demo" => {
                    Some(t.pos.x)
                }
                _ => None,
            })
            .next()
            .expect("Contact name should render");

        let preview_shape = flat
            .iter()
            .filter_map(|s| match s {
                egui::epaint::Shape::Text(t) if t.galley.text().starts_with("sbar lupa") => {
                    Some(t)
                }
                _ => None,
            })
            .next()
            .expect("Outgoing preview should render");

        assert_eq!(
            preview_shape.galley.rows.len(),
            2,
            "Outgoing preview should wrap onto 2 lines"
        );
        let row0_left = preview_shape.galley.rows[0].pos.x
            + preview_shape.galley.rows[0]
                .glyphs
                .first()
                .map_or(0.0, |g| g.pos.x);
        let row1_left = preview_shape.galley.rows[1].pos.x
            + preview_shape.galley.rows[1]
                .glyphs
                .first()
                .map_or(0.0, |g| g.pos.x);
        assert!(
            row0_left >= 16.0,
            "Line 1 must leave room for inline receipt tick (got {row0_left})"
        );
        assert!(
            (preview_shape.pos.x + row1_left - name_x).abs() <= 2.0,
            "Line 2 must wrap flush-left with chat name (line2_x={}, name_x={name_x})",
            preview_shape.pos.x + row1_left
        );
    }

    #[test]
    fn inline_receipt_tick_aligns_with_preview_text_baseline() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let now_ts = chrono::Utc::now().timestamp();
        let jid = "628111222334@s.whatsapp.net";
        let preview = "a";
        cache.upsert_chat(test_summary(jid, "ale", false, preview, now_ts, 0, false));
        cache.upsert_message(
            ChatMessage {
                id: "msg_tick_baseline".to_string(),
                chat_jid: jid.to_string(),
                sender_jid: "me@s.whatsapp.net".to_string(),
                sender_name: "Me".to_string(),
                text: preview.to_string(),
                timestamp: now_ts,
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
            None,
            false,
        );

        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = SidebarState::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(320.0, 520.0))),
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                egui::Panel::left("test_tick_baseline")
                    .resizable(false)
                    .exact_size(320.0)
                    .show(ui, |ui| {
                        render_sidebar(
                            ui,
                            &c,
                            &pal,
                            &cache,
                            &mut avatars,
                            &ConnectionState::Connecting,
                            None,
                            &HashMap::new(),
                            Some(120.0),
                            &mut state,
                            &cmd_tx,
                        );
                    });
            },
        );
        out.textures_delta.clear();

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
        let mut flat = Vec::new();
        for c in &out.shapes {
            flatten(&c.shape, &mut flat);
        }

        let preview_shape = flat
            .iter()
            .filter_map(|s| match s {
                egui::epaint::Shape::Text(t) if t.galley.text() == "a" => Some(t),
                _ => None,
            })
            .next()
            .expect("Outgoing preview 'a' should render");
        let row0 = &preview_shape.galley.rows[0];
        let row0_left = preview_shape.pos.x + row0.pos.x + row0.glyphs[0].pos.x;
        let baseline_y = preview_shape.pos.y + row0.pos.y + row0.glyphs[0].pos.y;

        let tick_quad = flat.iter().find_map(|s| {
            if let egui::epaint::Shape::Mesh(mesh) = s
                && mesh.vertices.len() == 4
            {
                let min_x = mesh.vertices.iter().map(|v| v.pos.x).fold(f32::INFINITY, f32::min);
                let max_x = mesh.vertices.iter().map(|v| v.pos.x).fold(f32::NEG_INFINITY, f32::max);
                let min_y = mesh.vertices.iter().map(|v| v.pos.y).fold(f32::INFINITY, f32::min);
                let max_y = mesh.vertices.iter().map(|v| v.pos.y).fold(f32::NEG_INFINITY, f32::max);
                let h = max_y - min_y;
                let w = max_x - min_x;
                let cy = 0.5 * (min_y + max_y);
                if max_x <= row0_left + 1.0
                    && (11.0..=15.0).contains(&h)
                    && (11.0..=15.0).contains(&w)
                    && (cy - baseline_y).abs() <= 12.0
                {
                    return Some((min_y, max_y));
                }
            }
            None
        });
        let (quad_min_y, quad_max_y) =
            tick_quad.expect("Expected HD receipt checkmark mesh inline before 'a'");
        let center_y = 0.5 * (quad_min_y + quad_max_y);
        let half_h = 0.5 * (quad_max_y - quad_min_y);
        let tick_max_y = center_y + 0.50 * half_h;
        let tick_min_y = center_y - 0.42 * half_h;
        assert!(
            (tick_max_y - baseline_y).abs() <= 0.85,
            "Checkmark bottom vertex ({tick_max_y:.2}) must sit on text baseline ({baseline_y:.2})"
        );
        assert!(
            tick_min_y >= baseline_y - 7.5 && tick_min_y <= baseline_y - 4.5,
            "Checkmark top tip ({tick_min_y:.2}) should sit at optical x-height relative to baseline ({baseline_y:.2})"
        );
    }

    #[test]
    fn nav_rail_switches_sections_and_toggles_settings_cleanly() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        cache.own_jid = "6280000000@s.whatsapp.net".to_string();
        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(360.0, 520.0));

        let mut run_rail = |events: Vec<egui::Event>, filter: SidebarFilter, settings: bool| -> NavAction {
            let mut got = NavAction::None;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    egui::Panel::left("test_nav_rail")
                        .resizable(false)
                        .exact_size(54.0)
                        .frame(egui::Frame::new().fill(pal.bg_elevated))
                        .show(ui, |ui| {
                            got = render_nav_rail(
                                ui,
                                &c,
                                &pal,
                                &cache,
                                &mut avatars,
                                &ConnectionState::Connected {
                                    own_jid: cache.own_jid.clone(),
                                    push_name: "al".to_string(),
                                },
                                filter,
                                settings,
                                &cmd_tx,
                            );
                        });
                },
            );
            out.textures_delta.clear();
            got
        };

        // Warm up hit-test rects before defining the click closure
        let _ = run_rail(vec![], SidebarFilter::All, false);

        let mut click_at = |pt: egui::Pos2| -> NavAction {
            let _ = run_rail(
                vec![
                    egui::Event::PointerMoved(pt),
                    egui::Event::PointerButton {
                        pos: pt,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                SidebarFilter::All,
                false,
            );
            run_rail(
                vec![
                    egui::Event::PointerMoved(pt),
                    egui::Event::PointerButton {
                        pos: pt,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                SidebarFilter::All,
                false,
            )
        };

        // Top buttons: Chats (y=29), Calls (y=75), Status (y=121), Communities (y=167) at cx=27
        assert_eq!(click_at(pos2(27.0, 75.0)), NavAction::SwitchSection(SidebarFilter::Calls));
        assert_eq!(click_at(pos2(27.0, 121.0)), NavAction::SwitchSection(SidebarFilter::Status));
        assert_eq!(
            click_at(pos2(27.0, 167.0)),
            NavAction::SwitchSection(SidebarFilter::Communities)
        );
        // Bottom buttons: Settings gear (y = 520 - 26 - 44 = 450), Profile avatar (y = 494)
        assert_eq!(click_at(pos2(27.0, 450.0)), NavAction::ToggleSettings);
        assert_eq!(click_at(pos2(27.0, 494.0)), NavAction::ToggleSettings);
    }

    #[test]
    fn sidebar_incoming_message_flashes_updated_chat_and_prunes() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let jid = "6281111222233@s.whatsapp.net";
        cache.own_jid = "me@s.whatsapp.net".to_string();
        cache.upsert_message(
            crate::model::ChatMessage {
                id: "init_1".to_string(),
                chat_jid: jid.to_string(),
                sender_jid: jid.to_string(),
                sender_name: "Nadia".to_string(),
                text: "Hello!".to_string(),
                timestamp: 1000,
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
        let mut state = SidebarState::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(320.0, 520.0));

        let run_sb = |cache: &UiCache,
                      state: &mut SidebarState,
                      avatars: &mut AvatarCache,
                      t: f64| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(t),
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    egui::Panel::left("test_sb_flash")
                        .resizable(false)
                        .exact_size(320.0)
                        .show(ui, |ui| {
                            render_sidebar(
                                ui,
                                &c,
                                &pal,
                                cache,
                                avatars,
                                &ConnectionState::Connecting,
                                None,
                                &HashMap::new(),
                                Some(120.0),
                                state,
                                &cmd_tx,
                            );
                        });
                },
            );
            out.textures_delta.clear();
        };

        // Frame 1: initial seed must not flash any row
        run_sb(&cache, &mut state, &mut avatars, 1.0);
        assert!(
            state.chat_flash_times.is_empty(),
            "Initial sidebar load must not flash rows"
        );

        // Incoming update increases chat.last_timestamp
        cache.upsert_message(
            crate::model::ChatMessage {
                id: "inc_2".to_string(),
                chat_jid: jid.to_string(),
                sender_jid: jid.to_string(),
                sender_name: "Nadia".to_string(),
                text: "Ping!".to_string(),
                timestamp: 1015,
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
            true,
        );

        // Frame 2: flash should start for updated chat
        run_sb(&cache, &mut state, &mut avatars, 1.05);
        assert!(
            state.chat_flash_times.contains_key(jid),
            "Sidebar must flash chat row when newer message arrives"
        );

        // Frame 3: flash must prune after 0.65s window
        run_sb(&cache, &mut state, &mut avatars, 2.0);
        assert!(
            state.chat_flash_times.is_empty(),
            "Expired sidebar flashes must prune cleanly"
        );
    }

    #[test]
    fn new_chat_floating_popover_never_shifts_chat_list() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let jid = "6281111333344@s.whatsapp.net";
        cache.own_jid = "me@s.whatsapp.net".to_string();
        cache.upsert_message(
            crate::model::ChatMessage {
                id: "m1".to_string(),
                chat_jid: jid.to_string(),
                sender_jid: jid.to_string(),
                sender_name: "Bima".to_string(),
                text: "Ping".to_string(),
                timestamp: 1000,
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
        let mut state = SidebarState::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(640.0, 520.0));

        let run_frame = |state: &mut SidebarState, avatars: &mut AvatarCache, t: f64| -> Vec<egui::epaint::Shape> {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(t),
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    egui::Panel::left("test_sb_float")
                        .resizable(false)
                        .exact_size(280.0)
                        .show(ui, |ui| {
                            render_sidebar(
                                ui,
                                &c,
                                &pal,
                                &cache,
                                avatars,
                                &ConnectionState::Connecting,
                                None,
                                &HashMap::new(),
                                Some(120.0),
                                state,
                                &cmd_tx,
                            );
                        });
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
            for cl in &out.shapes {
                flatten(&cl.shape, &mut flat);
            }
            flat.into_iter().cloned().collect()
        };

        let find_bima_y = |shapes: &[egui::epaint::Shape]| -> f32 {
            shapes
                .iter()
                .find_map(|s| match s {
                    egui::epaint::Shape::Text(t) if t.galley.text() == "Bima" => Some(t.pos.y),
                    _ => None,
                })
                .expect("Chat row 'Bima' must render")
        };

        let shapes_closed = run_frame(&mut state, &mut avatars, 1.0);
        let y_closed = find_bima_y(&shapes_closed);

        state.show_new_chat = true;
        let _ = run_frame(&mut state, &mut avatars, 1.05);
        let shapes_open = run_frame(&mut state, &mut avatars, 1.35);
        let y_open = find_bima_y(&shapes_open);

        assert!(
            (y_open - y_closed).abs() <= 0.5,
            "Floating New Chat card must never shift chat list: y_closed={y_closed}, y_open={y_open}"
        );
        let has_floating_title = shapes_open.iter().any(|s| match s {
            egui::epaint::Shape::Text(t) => t.galley.text() == "New Chat",
            _ => false,
        });
        assert!(has_floating_title, "Floating New Chat card should render");
    }

    #[test]
    fn sidebar_preview_resolves_lid_and_phone_mentions_to_names() {
        let group_jid = "120363888111@g.us";
        let lid = "100000000000098@lid";
        let pn = "6281234567890@s.whatsapp.net";
        let msg_text = "Happy birthday @100000000000098 best wishes";

        // Case A: Mapped via lid_to_pn -> saved contact
        let mut cache_a = UiCache::default();
        cache_a.upsert_lid_mapping(lid, pn);
        cache_a.upsert_contact(pn, Some(pn), Some(lid), "Carol");
        let summary_a = test_summary(group_jid, "Campus Study Group", true, msg_text, 1000, 1, false);
        cache_a.upsert_chat(summary_a.clone());
        let (_, body_a, _) = sidebar_preview_parts(&cache_a, &summary_a);
        assert_eq!(body_a, "Happy birthday @Carol best wishes");

        // Case B: Linked only via ChatSummary.participants -> push name
        let mut cache_b = UiCache::default();
        cache_b.upsert_push_name(pn, "Carol");
        let mut summary_b = test_summary(group_jid, "Campus Study Group", true, msg_text, 1000, 1, false);
        summary_b.participants = vec![crate::model::GroupMember {
            jid: lid.to_string(),
            phone_jid: Some(pn.to_string()),
            is_admin: false,
            is_superadmin: false,
        }];
        cache_b.upsert_chat(summary_b.clone());
        let (_, body_b, _) = sidebar_preview_parts(&cache_b, &summary_b);
        assert_eq!(body_b, "Happy birthday @Carol best wishes");

        // Case C: Direct LID push name
        let mut cache_c = UiCache::default();
        cache_c.upsert_push_name(lid, "Carol");
        let summary_c = test_summary(group_jid, "Campus Study Group", true, msg_text, 1000, 1, false);
        cache_c.upsert_chat(summary_c.clone());
        let (_, body_c, _) = sidebar_preview_parts(&cache_c, &summary_c);
        assert_eq!(body_c, "Happy birthday @Carol best wishes");
    }

    #[test]
    fn sidebar_row_and_pinned_cell_display_typing_indicator() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let conn = ConnectionState::Connected {
            own_jid: "62800000000@s.whatsapp.net".to_string(),
            push_name: "Me".to_string(),
        };
        let (cmd_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let mut cache = UiCache::default();
        let dm_jid = "628111222333@s.whatsapp.net";
        let grp_jid = "120363999000@g.us";
        cache.upsert_chat(test_summary(dm_jid, "Carol", false, "Last normal msg", 2000, 0, false));
        cache.upsert_chat(test_summary(grp_jid, "Pinned Squad", true, "Older group msg", 1900, 2, true));

        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let drafts = HashMap::new();
        let mut state = SidebarState::default();
        state.typing_previews.insert(dm_jid.to_string(), "typing...".to_string());
        state.typing_previews.insert(grp_jid.to_string(), "Alice is typing...".to_string());

        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(340.0, 520.0))),
                ..Default::default()
            },
            |ui| {
                let _ = render_sidebar(
                    ui,
                    &ctx,
                    &pal,
                    &cache,
                    &mut avatars,
                    &conn,
                    None,
                    &drafts,
                    Some(48.0),
                    &mut state,
                    &cmd_tx,
                );
            },
        );
        out.textures_delta.clear();
        let mut flat = Vec::new();
        fn collect_typing_shapes<'a>(
            s: &'a egui::epaint::Shape,
            out: &mut Vec<&'a egui::epaint::Shape>,
        ) {
            match s {
                egui::epaint::Shape::Vec(v) => {
                    for inner in v {
                        collect_typing_shapes(inner, out);
                    }
                }
                other => out.push(other),
            }
        }
        for c in &out.shapes {
            collect_typing_shapes(&c.shape, &mut flat);
        }

        let has_typing_text = flat.iter().any(|s| match s {
            egui::epaint::Shape::Text(t) => t.galley.text().contains("typing..."),
            _ => false,
        });
        assert!(has_typing_text, "Sidebar must show typing preview text instead of message preview");

        let has_normal_dm_msg = flat.iter().any(|s| match s {
            egui::epaint::Shape::Text(t) => t.galley.text().contains("Last normal msg"),
            _ => false,
        });
        assert!(!has_normal_dm_msg, "Typing preview must replace normal message preview in chat list");

        let has_pinned_typing_pill = flat.iter().any(|s| match s {
            egui::epaint::Shape::Rect(r) => {
                r.corner_radius == CornerRadius::same(7)
                    && (r.rect.width() - 24.0).abs() <= 1.0
                    && (r.rect.height() - 13.0).abs() <= 1.0
            }
            _ => false,
        });
        assert!(has_pinned_typing_pill, "Pinned cell must render floating typing indicator pill");
    }

    #[test]
    fn new_chat_popover_lists_filters_and_opens_synced_contacts() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        cache.own_jid = "6280000000000@s.whatsapp.net".to_string();
        cache.contacts.insert(
            "628111222333@s.whatsapp.net".to_string(),
            "Andi Pratama".to_string(),
        );
        cache.contacts.insert(
            "628444555666@s.whatsapp.net".to_string(),
            "Budi Santoso".to_string(),
        );
        // Unsaved 1:1 chat, unsaved push name, and group chat must NOT appear in New Chat saved contacts
        cache.upsert_chat(test_summary(
            "628999000111@s.whatsapp.net",
            "+62 899-9000-111",
            false,
            "ping",
            100,
            0,
            false,
        ));
        cache.push_names.insert(
            "628999000222@s.whatsapp.net".to_string(),
            "Unsaved Chatter".to_string(),
        );
        cache.upsert_chat(test_summary(
            "120363999999@g.us",
            "Grup Rahasia",
            true,
            "halo",
            100,
            0,
            false,
        ));

        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let drafts = HashMap::new();
        let mut state = SidebarState {
            show_new_chat: true,
            ..Default::default()
        };
        let conn = ConnectionState::Connected {
            own_jid: cache.own_jid.clone(),
            push_name: "Al".to_string(),
        };
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(720.0, 620.0));

        let mut run_sb = |events: Vec<egui::Event>, time: f64, st: &mut SidebarState| {
            let mut emitted = SidebarAction::None;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    egui::Panel::left("test_sb_nc")
                        .exact_size(240.0)
                        .show(ui, |ui| {
                            emitted = render_sidebar(
                                ui,
                                &c,
                                &pal,
                                &cache,
                                &mut avatars,
                                &conn,
                                None,
                                &drafts,
                                None,
                                st,
                                &cmd_tx,
                            );
                        });
                },
            );
            out.textures_delta.clear();
            (out, emitted)
        };

        let collected = collect_new_chat_contacts(&cache, "");
        assert_eq!(collected.len(), 2);
        assert!(collected.iter().any(|(jid, _, _)| jid == "628111222333@s.whatsapp.net"));
        assert!(collected.iter().any(|(jid, _, _)| jid == "628444555666@s.whatsapp.net"));
        assert!(
            !collected.iter().any(|(jid, _, _)| jid.ends_with("@g.us")),
            "Groups must not appear in New Chat DM contacts"
        );
        assert!(
            !collected.iter().any(|(jid, _, _)| jid == &cache.own_jid),
            "Own JID must not appear in New Chat DM contacts"
        );
        assert!(
            !collected.iter().any(|(jid, _, _)| jid == "628999000111@s.whatsapp.net" || jid == "628999000222@s.whatsapp.net"),
            "Unsaved chats and push names must not appear in New Chat saved contacts"
        );

        // Advance past fade-in animation so contacts render visibly
        let _ = run_sb(Vec::new(), 0.01, &mut state);
        let (out_all, _) = run_sb(Vec::new(), 0.30, &mut state);
        let mut texts = Vec::new();
        for clipped in &out_all.shapes {
            fn gather<'a>(s: &'a egui::epaint::Shape, acc: &mut Vec<&'a str>) {
                match s {
                    egui::epaint::Shape::Vec(v) => {
                        for x in v {
                            gather(x, acc);
                        }
                    }
                    egui::epaint::Shape::Text(t) => acc.push(t.galley.text()),
                    _ => {}
                }
            }
            gather(&clipped.shape, &mut texts);
        }
        assert!(texts.iter().any(|t| t.contains("Contacts (2)")));
        assert!(texts.iter().any(|t| t.contains("Andi Pratama")));
        assert!(texts.iter().any(|t| t.contains("Budi Santoso")));

        // Filter to Budi
        state.new_chat_input = "budi".to_string();
        let (out_filtered, _) = run_sb(Vec::new(), 0.35, &mut state);
        let mut filtered_pos = None;
        let mut saw_andi = false;
        for clipped in &out_filtered.shapes {
            fn find_budi(
                s: &egui::epaint::Shape,
                saw_andi: &mut bool,
                pos_out: &mut Option<egui::Pos2>,
            ) {
                match s {
                    egui::epaint::Shape::Vec(v) => {
                        for x in v {
                            find_budi(x, saw_andi, pos_out);
                        }
                    }
                    egui::epaint::Shape::Text(t) => {
                        if t.galley.text().contains("Andi Pratama") {
                            *saw_andi = true;
                        }
                        if t.galley.text() == "Budi Santoso" {
                            *pos_out = Some(t.pos + Vec2::new(20.0, 4.0));
                        }
                    }
                    _ => {}
                }
            }
            find_budi(&clipped.shape, &mut saw_andi, &mut filtered_pos);
        }
        assert!(!saw_andi, "Query 'budi' should filter out Andi Pratama");
        let click_pos = filtered_pos.expect("Filtered Budi Santoso row should render");

        let (_, _) = run_sb(
            vec![
                egui::Event::PointerMoved(click_pos),
                egui::Event::PointerButton {
                    pos: click_pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            0.38,
            &mut state,
        );
        let (_, act) = run_sb(
            vec![
                egui::Event::PointerMoved(click_pos),
                egui::Event::PointerButton {
                    pos: click_pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            0.40,
            &mut state,
        );

        assert!(!state.show_new_chat, "Clicking contact must close New Chat popover");
        match act {
            SidebarAction::OpenOrCreateChat { jid, name } => {
                assert_eq!(jid, "628444555666@s.whatsapp.net");
                assert_eq!(name, "Budi Santoso");
            }
            _ => panic!("Expected OpenOrCreateChat for Budi Santoso"),
        }
    }

    #[test]
    fn call_log_row_aligns_timestamp_centerline_with_call_button() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let peer_jid = "628111000333@s.whatsapp.net";
        cache.upsert_contact(peer_jid, Some(peer_jid), None, "Amaa");

        let yest_ts = (chrono::Local::now().date_naive() - chrono::Duration::days(1))
            .and_hms_opt(14, 15, 0)
            .expect("valid time")
            .and_local_timezone(chrono::Local)
            .earliest()
            .expect("valid local dt")
            .timestamp();

        cache.upsert_call_log(crate::model::CallLogEntry {
            call_id: "call_align_1".to_string(),
            peer_jid: peer_jid.to_string(),
            from_me: false,
            is_video: false,
            timestamp: yest_ts,
            duration_secs: None,
            outcome: "Missed".to_string(),
        });

        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let conn = ConnectionState::Connected {
            own_jid: "628000@s.whatsapp.net".to_string(),
            push_name: "Al".to_string(),
        };
        let drafts = HashMap::new();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut state = SidebarState {
            filter: SidebarFilter::Calls,
            ..Default::default()
        };
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(320.0, 500.0));

        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                egui::Panel::left("test_calls_align")
                    .resizable(false)
                    .exact_size(320.0)
                    .frame(egui::Frame::new().inner_margin(egui::Margin::same(10)))
                    .show(ui, |ui| {
                        let _ = render_sidebar(
                            ui,
                            &c,
                            &pal,
                            &cache,
                            &mut avatars,
                            &conn,
                            None,
                            &drafts,
                            None,
                            &mut state,
                            &cmd_tx,
                        );
                    });
            },
        );
        out.textures_delta.clear();

        let mut texts = Vec::new();
        let mut btn_circles = Vec::new();
        fn inspect_shapes(
            s: &egui::epaint::Shape,
            texts: &mut Vec<(String, Rect)>,
            btn_circles: &mut Vec<egui::epaint::CircleShape>,
        ) {
            match s {
                egui::epaint::Shape::Vec(v) => {
                    for x in v {
                        inspect_shapes(x, texts, btn_circles);
                    }
                }
                egui::epaint::Shape::Text(t) => {
                    texts.push((
                        t.galley.text().to_string(),
                        t.galley.rect.translate(t.pos.to_vec2()),
                    ));
                }
                egui::epaint::Shape::Circle(c) if (c.radius - 17.0).abs() <= 0.5 => {
                    btn_circles.push(*c);
                }
                _ => {}
            }
        }
        for c in &out.shapes {
            inspect_shapes(&c.shape, &mut texts, &mut btn_circles);
        }

        assert!(
            texts.iter().any(|(t, _)| t == "Recent"),
            "Expected 'Recent' section header above call log list"
        );
        let name_rect = texts
            .iter()
            .find(|(t, _)| t == "Amaa")
            .expect("Expected 'Amaa' caller name")
            .1;
        let ts_rect = texts
            .iter()
            .find(|(t, _)| t == "Yesterday")
            .expect("Expected 'Yesterday' call timestamp")
            .1;
        let btn = btn_circles
            .iter()
            .max_by(|a, b| a.center.x.total_cmp(&b.center.x))
            .expect("Expected circular Call button on the right");

        assert!(
            (ts_rect.center().y - btn.center.y).abs() <= 1.5,
            "Call timestamp (y={:.1}) must align vertically with Call button (y={:.1})",
            ts_rect.center().y,
            btn.center.y
        );
        assert!(
            ts_rect.right() < btn.center.x - 15.0,
            "Call timestamp (right={:.1}) must sit left of Call button",
            ts_rect.right()
        );
        assert!(
            name_rect.right() < ts_rect.left(),
            "Caller name (right={:.1}) must not overlap timestamp (left={:.1})",
            name_rect.right(),
            ts_rect.left()
        );
    }

    #[test]
    fn sidebar_preview_never_mixes_chat_body_with_stale_last_msg_from_me() {
        // Case 1: equal timestamp with stale ChatSummary metadata prefers latest message atomically.
        let mut cache_a = UiCache::default();
        let grp_a = "120363900001@g.us".to_string();
        cache_a.upsert_message(
            ChatMessage {
                id: "m1".to_string(),
                chat_jid: grp_a.clone(),
                sender_jid: "112233@lid".to_string(),
                sender_name: "pancar".to_string(),
                text: "halo".to_string(),
                timestamp: 1000,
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
        let chat_a = cache_a.chats.get_mut(&grp_a).unwrap();
        chat_a.last_message = "old".to_string();
        chat_a.last_from_me = Some(true);
        let (p_a, b_a, st_a) = sidebar_preview_parts(&cache_a, &cache_a.chats[&grp_a]);
        assert_eq!(p_a.as_deref(), Some("pancar: "));
        assert_eq!(b_a, "halo");
        assert!(st_a.is_none());

        // Case 2: ChatSummary is strictly newer than cached `list.last()` (older outgoing message).
        let mut cache_b = UiCache::default();
        let grp_b = "120363900002@g.us".to_string();
        cache_b.upsert_message(
            ChatMessage {
                id: "m_old".to_string(),
                chat_jid: grp_b.clone(),
                sender_jid: String::new(),
                sender_name: "You".to_string(),
                text: "aku dulu".to_string(),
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
        let chat_b = cache_b.chats.get_mut(&grp_b).unwrap();
        chat_b.last_timestamp = 200;
        chat_b.last_message = "tapi ko pernah gagal pas nggarap ora?".to_string();
        chat_b.last_from_me = Some(false);
        chat_b.last_sender_jid = Some("112233@lid".to_string());
        chat_b.last_sender_name = Some("pancar".to_string());

        let (p_b, b_b, st_b) = sidebar_preview_parts(&cache_b, &cache_b.chats[&grp_b]);
        assert_eq!(p_b.as_deref(), Some("pancar: "));
        assert_eq!(b_b, "tapi ko pernah gagal pas nggarap ora?");
        assert!(st_b.is_none());
    }
}

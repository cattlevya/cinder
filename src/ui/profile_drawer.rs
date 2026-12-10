use crate::cache::UiCache;
use crate::model::{
    ChatMessage, ChatPresenceInfo, MediaKind, UiCommand, format_date_separator,
    format_message_time, format_phone_display,
};
use crate::ui::avatars::AvatarCache;
use crate::ui::chat::{
    CachedGroupMember, ChatViewState, DangerAction, ProfileTab, compute_cover_uv, format_file_size,
    load_image_texture, open_file_in_os,
};
use crate::ui::icons::{
    IosActionIcon, paint_bell_icon, paint_chevron_left, paint_close_icon, paint_download_icon,
    paint_ink_centered_text, paint_ios_action_icon, paint_photo_icon, paint_play_icon,
    paint_star_icon, pill_button, small_pill_button, truncate_chars_ellipsis, wide_pill_button,
};
use crate::ui::theme::WaPalette;
use egui::{
    Align, Color32, CornerRadius, CursorIcon, FontId, Layout, Rect, RichText, Sense, Stroke,
    UiBuilder, Vec2, pos2,
};
use std::collections::HashSet;
use tokio::sync::mpsc::UnboundedSender;

pub enum ProfileDrawerAction {
    None,
    Close,
    RefreshProfile(String),
    OpenInChatSearch,
    ToggleMute(String),
    MuteChatFor { chat_jid: String, duration_secs: Option<i64> },
    TogglePin(String),
    ToggleArchive(String),
    ToggleUnread(String, bool), // (jid, mark_unread)
    ClearChatConfirmed(String),
    ToggleBlockConfirmed(String, bool), // (jid, new_blocked)
    LeaveGroupConfirmed(String),
    CopyGroupInviteLink(String),
    UpdateGroupInfo {
        chat_jid: String,
        subject: Option<String>,
        description: Option<Option<String>>,
    },
    OpenMemberChat { jid: String, name: String },
    InspectMember { jid: String, name: String },
    BackToGroupInfo,
    OpenCommunity(String),
    JumpToMessage(String),
    UnstarMessage { chat_jid: String, msg: ChatMessage },
    OpenAvatarLightbox {
        jid: String,
        fallback_jid: Option<String>,
        is_group: bool,
        name: String,
    },
    OpenMediaLightbox {
        chat_jid: String,
        msg_id: String,
        auto_open_video: bool,
    },
    OpenDocumentPreview {
        chat_jid: String,
        msg_id: String,
    },
    CopyPhoto {
        chat_jid: String,
        msg_id: String,
    },
    SaveMedia {
        chat_jid: String,
        msg_id: String,
        pick_location: bool,
    },
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub fn render_profile_drawer(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    pal: &WaPalette,
    cache: &UiCache,
    avatars: &mut AvatarCache,
    chat_jid: &str,
    presence: Option<&ChatPresenceInfo>,
    state: &mut ChatViewState,
    cmd_tx: &UnboundedSender<UiCommand>,
) -> ProfileDrawerAction {
    render_profile_drawer_with_layout(
        ui, ctx, pal, cache, avatars, chat_jid, presence, state, cmd_tx, false,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn render_profile_drawer_with_layout(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    pal: &WaPalette,
    cache: &UiCache,
    avatars: &mut AvatarCache,
    chat_jid: &str,
    presence: Option<&ChatPresenceInfo>,
    state: &mut ChatViewState,
    cmd_tx: &UnboundedSender<UiCommand>,
    full_pane: bool,
) -> ProfileDrawerAction {
    let mut action = ProfileDrawerAction::None;

    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        if state.group_edit_mode {
            state.group_edit_mode = false;
        } else if state.confirm_danger_action.is_some() {
            state.confirm_danger_action = None;
        } else if state.inspected_contact_jid.is_some() {
            return ProfileDrawerAction::BackToGroupInfo;
        } else {
            return ProfileDrawerAction::Close;
        }
    }

    if full_pane {
        let outer_w = ui.available_width().max(220.0);
        let col_w = (outer_w - 16.0).clamp(200.0, 520.0);
        let left_pad = ((outer_w - col_w) * 0.5).max(8.0);
        let avail_h = ui.available_height().max(120.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.add_space(left_pad);
            ui.allocate_ui_with_layout(
                Vec2::new(col_w, avail_h),
                Layout::top_down(Align::LEFT),
                |ui| {
                    action = render_profile_drawer_body(
                        ui, ctx, pal, cache, avatars, chat_jid, presence, state, cmd_tx,
                        col_w, true,
                    );
                },
            );
        });
    } else {
        let panel_w = ui.available_width().clamp(220.0, 320.0);
        action = render_profile_drawer_body(
            ui, ctx, pal, cache, avatars, chat_jid, presence, state, cmd_tx, panel_w, false,
        );
    }

    action
}

#[allow(clippy::too_many_arguments)]
fn render_profile_drawer_body(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    pal: &WaPalette,
    cache: &UiCache,
    avatars: &mut AvatarCache,
    chat_jid: &str,
    presence: Option<&ChatPresenceInfo>,
    state: &mut ChatViewState,
    cmd_tx: &UnboundedSender<UiCommand>,
    panel_w: f32,
    full_pane: bool,
) -> ProfileDrawerAction {
    let mut action = ProfileDrawerAction::None;
    let chat = cache.chats.get(chat_jid);
    let is_group = chat.map(|c| c.is_group).unwrap_or_else(|| chat_jid.ends_with("@g.us"));
    let is_pinned = chat.is_some_and(|c| c.pinned);
    let is_muted = chat.is_some_and(|c| c.muted);
    let is_archived = chat.is_some_and(|c| c.archived);
    let is_blocked = chat.is_some_and(|c| c.blocked);
    let unread_count = chat.map(|c| c.unread_count).unwrap_or(0);
    let name = cache.display_name(chat_jid);

    ui.set_min_width(panel_w);
    ui.set_max_width(panel_w);

    // Top bar: Optional Back + Title + Refresh + Close
    let inspecting_member = state.inspected_contact_jid.is_some();
    ui.horizontal(|ui| {
        ui.set_min_width(panel_w);
        ui.set_max_width(panel_w);
        if full_pane || inspecting_member {
            let (back_r, back_resp) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
            let back_resp = back_resp
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(if inspecting_member {
                    "Back to Group Info (Esc)"
                } else {
                    "Back to conversation (Esc / Alt+Left)"
                });
            ui.painter().circle_filled(
                back_r.center(),
                14.0,
                if back_resp.hovered() {
                    pal.bg_hover
                } else {
                    pal.bg_elevated
                },
            );
            paint_chevron_left(ui.painter(), back_r.center(), 11.5, pal.text_primary);
            if back_resp.clicked() {
                action = if inspecting_member {
                    ProfileDrawerAction::BackToGroupInfo
                } else {
                    ProfileDrawerAction::Close
                };
            }
        }
        ui.label(
            RichText::new(if is_group { "Group Info" } else { "Contact Info" })
                .strong()
                .size(14.5)
                .color(pal.text_primary),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if !full_pane {
                let (close_r, close_resp) =
                    ui.allocate_exact_size(Vec2::splat(26.0), Sense::click());
                let close_resp = close_resp
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text("Close info panel (Esc)");
                ui.painter().circle_filled(
                    close_r.center(),
                    13.0,
                    if close_resp.hovered() {
                        pal.bg_hover
                    } else {
                        pal.bg_elevated
                    },
                );
                paint_close_icon(ui.painter(), close_r.center(), 12.0, pal.text_primary);
                if close_resp.clicked() {
                    action = ProfileDrawerAction::Close;
                }
            }

            if state.profile_loading {
                let (sync_r, sync_resp) =
                    ui.allocate_exact_size(Vec2::new(48.0, 28.0), Sense::hover());
                ui.painter()
                    .rect_filled(sync_r, CornerRadius::same(10), pal.bg_elevated);
                ui.painter().rect_stroke(
                    sync_r,
                    CornerRadius::same(10),
                    Stroke::new(1.0, pal.divider),
                    egui::StrokeKind::Inside,
                );
                let spin_r = Rect::from_center_size(sync_r.center(), Vec2::splat(14.0));
                let mut spin_ui = ui.new_child(UiBuilder::new().max_rect(spin_r));
                spin_ui.add(egui::Spinner::new().size(14.0));
                sync_resp.on_hover_text("Syncing latest details from WhatsApp...");
            } else if pill_button(
                ui,
                "Sync",
                pal.bg_elevated,
                pal.text_primary,
                Stroke::new(1.0, pal.divider),
                10,
                Vec2::new(48.0, 24.0),
                true,
            )
            .on_hover_text("Fetch latest info from WhatsApp")
            .clicked()
            {
                action = ProfileDrawerAction::RefreshProfile(chat_jid.to_string());
            }
        });
    });

    ui.add_space(6.0);
    ui.separator();
    ui.add_space(6.0);

    egui::ScrollArea::vertical()
        .id_salt(("wa_profile_scroll", chat_jid))
        .max_width(panel_w)
        .auto_shrink([false, false])
        .animated(true)
        .show(ui, |ui| {
            let content_w = (panel_w - 10.0).max(200.0);
            ui.set_min_width(content_w);
            ui.set_max_width(content_w);

            ui.vertical_centered(|ui| {
                ui.set_max_width(content_w);
                let (av_rect, av_resp) = ui.allocate_exact_size(Vec2::splat(84.0), Sense::click());
                let mut av_ui = ui.new_child(UiBuilder::new().max_rect(av_rect));
                avatars.paint_avatar(
                    &mut av_ui,
                    ctx,
                    cmd_tx,
                    chat_jid,
                    cache.resolved_pn_for(chat_jid),
                    &name,
                    is_group,
                    84.0,
                );
                let av_resp = av_resp
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text("Click to view full photo · Right-click for options");
                if av_resp.clicked() {
                    action = ProfileDrawerAction::OpenAvatarLightbox {
                        jid: chat_jid.to_string(),
                        fallback_jid: cache.resolved_pn_for(chat_jid).map(ToString::to_string),
                        is_group,
                        name: name.clone(),
                    };
                }
                av_resp.context_menu(|ui| {
                    if ui.button("Open Full Photo").clicked() {
                        action = ProfileDrawerAction::OpenAvatarLightbox {
                            jid: chat_jid.to_string(),
                            fallback_jid: cache.resolved_pn_for(chat_jid).map(ToString::to_string),
                            is_group,
                            name: name.clone(),
                        };
                        ui.close();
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
                });

                ui.add_space(8.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(&name)
                            .strong()
                            .size(16.0)
                            .color(pal.text_primary),
                    )
                    .wrap(),
                );

                // Secondary phone / presence / group count
                if is_group {
                    let count = chat.map(|c| c.participants.len()).unwrap_or(0);
                    let sub = if count > 0 {
                        format!("Group · {count} members")
                    } else {
                        "WhatsApp Group".to_string()
                    };
                    ui.label(RichText::new(sub).size(12.0).color(pal.text_muted));
                    if let Some(parent_jid) = chat.and_then(|c| c.community_parent_jid.as_deref())
                        && let Some((comm_name, _)) = cache.community_name_for_chat(chat_jid)
                    {
                        ui.add_space(4.0);
                        let comm_lbl = format!("Community: {}", truncate_chars_ellipsis(&comm_name, 26));
                        if small_pill_button(
                            ui,
                            &comm_lbl,
                            pal.accent_soft,
                            pal.accent_text,
                            Stroke::new(1.0, pal.accent),
                            9,
                            Vec2::new((content_w - 32.0).clamp(120.0, 220.0), 22.0),
                        )
                        .on_hover_text("Open community hub")
                        .clicked()
                        {
                            action = ProfileDrawerAction::OpenCommunity(parent_jid.to_string());
                        }
                    }
                } else {
                    if let Some(phone) = cache.formatted_phone_number(chat_jid)
                        && phone != name
                    {
                        ui.add_space(2.0);
                        let copy_id = ctx.viewport_id().0.with(("wa_phone_copied", chat_jid));
                        let now_t = ctx.input(|i| i.time);
                        let copied_at = ctx.memory(|m| m.data.get_temp::<f64>(copy_id));
                        let show_copied = copied_at.is_some_and(|t| now_t - t < 1.8);
                        if show_copied {
                            ctx.request_repaint_after(std::time::Duration::from_millis(200));
                        }
                        let priv_hide_phone =
                            cache.prefs.privacy.enabled && cache.prefs.privacy.blur_names;
                        let phone_hovered_last = ctx.memory(|m| {
                            m.data
                                .get_temp::<bool>(copy_id.with("hov"))
                                .unwrap_or(false)
                        });
                        let label_txt = if show_copied {
                            "Copied!".to_string()
                        } else if priv_hide_phone && !phone_hovered_last {
                            "Phone hidden".to_string()
                        } else {
                            phone.clone()
                        };
                        let phone_font = FontId::proportional(12.5);
                        let shown = crate::ui::icons::truncate_to_width(
                            ui.painter(),
                            &label_txt,
                            &phone_font,
                            (content_w - 28.0).max(80.0),
                        );
                        let galley = ui
                            .painter()
                            .layout_no_wrap(shown, phone_font, pal.text_muted);
                        let pill_sz = Vec2::new(
                            (galley.size().x + 14.0).min(content_w),
                            (galley.size().y + 6.0).max(22.0),
                        );
                        let (pill_r, pill_resp) = ui.allocate_exact_size(pill_sz, Sense::click());
                        ctx.memory_mut(|m| {
                            m.data.insert_temp(copy_id.with("hov"), pill_resp.hovered());
                        });
                        let pill_resp = pill_resp
                            .on_hover_cursor(CursorIcon::PointingHand)
                            .on_hover_text("Click to copy phone number");
                        if show_copied {
                            ui.painter().rect_filled(
                                pill_r,
                                CornerRadius::same(8),
                                pal.accent_soft,
                            );
                        } else if pill_resp.hovered() {
                            ui.painter().rect_filled(
                                pill_r,
                                CornerRadius::same(8),
                                pal.bg_hover,
                            );
                        }
                        let text_col = if show_copied {
                            pal.accent_text
                        } else if pill_resp.hovered() {
                            pal.text_primary
                        } else {
                            pal.text_muted
                        };
                        let text_pos = pos2(
                            pill_r.center().x - galley.size().x * 0.5,
                            pill_r.center().y - galley.size().y * 0.5,
                        );
                        ui.painter().galley(text_pos, galley, text_col);
                        if pill_resp.clicked() {
                            ctx.copy_text(phone.clone());
                            ctx.memory_mut(|m| m.data.insert_temp(copy_id, now_t));
                            ctx.request_repaint();
                        }
                    }
                    if let Some(pres) = presence {
                        let (txt, col) = if pres.online {
                            ("Online".to_string(), pal.online_dot)
                        } else if let Some(ts) = pres.last_seen {
                            (
                                format!(
                                    "Last seen {} {}",
                                    format_date_separator(ts),
                                    format_message_time(ts)
                                ),
                                pal.text_muted,
                            )
                        } else {
                            (String::new(), pal.text_muted)
                        };
                        if !txt.is_empty() {
                            ui.label(RichText::new(txt).size(11.5).color(col));
                        }
                    }
                    if inspecting_member && !cache.is_own_chat(chat_jid) {
                        ui.add_space(6.0);
                        if pill_button(
                            ui,
                            "Message",
                            pal.accent,
                            Color32::WHITE,
                            Stroke::NONE,
                            10,
                            Vec2::new(136.0, 28.0),
                            true,
                        )
                        .on_hover_text(format!("Open chat with {name}"))
                        .clicked()
                        {
                            action = ProfileDrawerAction::OpenMemberChat {
                                jid: chat_jid.to_string(),
                                name: name.clone(),
                            };
                        }
                    }
                }

                // Status badges (Blocked / Locked / Announce)
                if is_blocked
                    || chat.is_some_and(|c| c.group_locked || c.group_announcement)
                {
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        if is_blocked {
                            badge_chip(ui, "Blocked", pal.danger, Color32::WHITE);
                        }
                        if chat.is_some_and(|c| c.group_announcement) {
                            badge_chip(ui, "Admins Only", pal.bg_elevated, pal.text_primary);
                        }
                        if chat.is_some_and(|c| c.group_locked) {
                            badge_chip(ui, "Info Locked", pal.bg_elevated, pal.text_primary);
                        }
                    });
                }
            });

            ui.add_space(10.0);

            if !inspecting_member {
                // 3 Quick Action Tiles: Search | Mute | Pin
                let tile_w = ((content_w - 16.0) / 3.0).max(60.0);
                let icon_ctx = ui.ctx().clone();
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if quick_tile_button(
                        ui,
                        pal,
                        tile_w,
                        "Search",
                        state.show_search,
                        |p, c, col| {
                            paint_ios_action_icon(
                                &icon_ctx,
                                p,
                                c,
                                17.0,
                                col,
                                IosActionIcon::Search,
                                false,
                            )
                        },
                    )
                    .clicked()
                    {
                        action = ProfileDrawerAction::OpenInChatSearch;
                    }
                    let mute_lbl = if is_muted { "Unmute" } else { "Mute" };
                    let mute_resp = quick_tile_button(
                        ui,
                        pal,
                        tile_w,
                        mute_lbl,
                        is_muted,
                        |p, c, col| paint_bell_icon(p, c, 14.0, col, is_muted),
                    )
                    .on_hover_text(if is_muted {
                        "Click to unmute notifications"
                    } else {
                        "Click to mute (right-click for duration)"
                    });
                    if mute_resp.clicked() {
                        action = ProfileDrawerAction::ToggleMute(chat_jid.to_string());
                    }
                    if !is_muted {
                        mute_resp.context_menu(|ui| {
                            if ui.button("Mute for 8 Hours").clicked() {
                                action = ProfileDrawerAction::MuteChatFor {
                                    chat_jid: chat_jid.to_string(),
                                    duration_secs: Some(8 * 3600),
                                };
                                ui.close();
                            }
                            if ui.button("Mute for 1 Week").clicked() {
                                action = ProfileDrawerAction::MuteChatFor {
                                    chat_jid: chat_jid.to_string(),
                                    duration_secs: Some(7 * 86400),
                                };
                                ui.close();
                            }
                            if ui.button("Mute Always").clicked() {
                                action = ProfileDrawerAction::MuteChatFor {
                                    chat_jid: chat_jid.to_string(),
                                    duration_secs: None,
                                };
                                ui.close();
                            }
                        });
                    }
                    let pin_lbl = if is_pinned { "Unpin" } else { "Pin" };
                    if quick_tile_button(
                        ui,
                        pal,
                        tile_w,
                        pin_lbl,
                        is_pinned,
                        |p, c, col| {
                            paint_ios_action_icon(
                                &icon_ctx,
                                p,
                                c,
                                17.0,
                                col,
                                IosActionIcon::Pin,
                                is_pinned,
                            )
                        },
                    )
                    .clicked()
                    {
                        action = ProfileDrawerAction::TogglePin(chat_jid.to_string());
                    }
                });
            }

            // Error feedback strip (R-27); loading state lives inside the fixed-size top Sync pill
            // so opening/syncing never shifts tabs or cards vertically.
            if let Some(err) = state.profile_error.clone() {
                ui.add_space(8.0);
                egui::Frame::new()
                    .fill(pal.bg_elevated)
                    .stroke(Stroke::new(1.0, pal.danger))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(egui::Margin::same(8))
                    .show(ui, |ui| {
                        ui.label(RichText::new(err).size(11.5).color(pal.danger));
                        ui.add_space(4.0);
                        if small_pill_button(
                            ui,
                            "Retry",
                            pal.bg_elevated,
                            pal.text_primary,
                            Stroke::new(1.0, pal.border_interactive),
                            11,
                            Vec2::new(50.0, 22.0),
                        )
                        .clicked()
                        {
                            action =
                                ProfileDrawerAction::RefreshProfile(chat_jid.to_string());
                        }
                    });
            }

            ui.add_space(10.0);

            // Segmented Tabs: Info | Media | Docs | Starred
            let tab_w = ((content_w - 12.0) / 4.0).clamp(44.0, 96.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                for (tab, label) in [
                    (ProfileTab::Overview, "Info"),
                    (ProfileTab::Media, "Media"),
                    (ProfileTab::DocsLinks, "Docs"),
                    (ProfileTab::Starred, "Starred"),
                ] {
                    let active = state.profile_tab == tab;
                    let fg = if active { Color32::WHITE } else { pal.text_primary };
                    let bg = if active { pal.accent } else { pal.bg_elevated };
                    let (rect, resp) =
                        ui.allocate_exact_size(Vec2::new(tab_w, 26.0), Sense::click());
                    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                    ui.painter().rect_filled(
                        rect,
                        CornerRadius::same(8),
                        if !active && resp.hovered() {
                            pal.bg_hover
                        } else {
                            bg
                        },
                    );
                    paint_ink_centered_text(
                        ui.painter(),
                        rect.center(),
                        label,
                        FontId::proportional(11.5),
                        fg,
                    );
                    if resp.clicked() {
                        state.profile_tab = tab;
                    }
                }
            });

            ui.add_space(10.0);

            match state.profile_tab {
                ProfileTab::Overview => {
                    render_overview_tab(
                        ui,
                        ctx,
                        pal,
                        cache,
                        avatars,
                        chat_jid,
                        content_w,
                        is_group,
                        is_archived,
                        is_blocked,
                        unread_count,
                        state,
                        cmd_tx,
                        &mut action,
                    );
                }
                ProfileTab::Media => {
                    render_media_tab(ui, ctx, pal, cache, chat_jid, content_w, state, &mut action);
                }
                ProfileTab::DocsLinks => {
                    render_docs_links_tab(ui, ctx, pal, cache, chat_jid, content_w, cmd_tx, &mut action);
                }
                ProfileTab::Starred => {
                    render_starred_tab(ui, pal, cache, chat_jid, content_w, &mut action);
                }
            }
        });

    action
}

#[allow(clippy::too_many_arguments)]
fn render_overview_tab(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    pal: &WaPalette,
    cache: &UiCache,
    avatars: &mut AvatarCache,
    chat_jid: &str,
    content_w: f32,
    is_group: bool,
    is_archived: bool,
    is_blocked: bool,
    unread_count: u32,
    state: &mut ChatViewState,
    cmd_tx: &UnboundedSender<UiCommand>,
    action: &mut ProfileDrawerAction,
) {
    let chat = cache.chats.get(chat_jid);
    let card_inner_w = (content_w - 20.0).max(160.0);

    egui::Frame::new()
        .fill(pal.bg_surface)
        .stroke(Stroke::new(1.0, pal.divider))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.set_min_width(card_inner_w);
            ui.set_max_width(card_inner_w);
            if is_group {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Description")
                            .strong()
                            .size(11.5)
                            .color(pal.text_muted),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let btn_lbl = if state.group_edit_mode { "Cancel" } else { "Edit" };
                        if small_pill_button(
                            ui,
                            btn_lbl,
                            pal.bg_elevated,
                            pal.text_primary,
                            Stroke::new(1.0, pal.border_interactive),
                            8,
                            Vec2::new(54.0, 20.0),
                        )
                        .clicked()
                        {
                            if state.group_edit_mode {
                                state.group_edit_mode = false;
                            } else {
                                state.group_edit_mode = true;
                                state.group_subject_draft = cache.display_name(chat_jid);
                                state.group_desc_draft = chat
                                    .and_then(|c| c.group_desc.as_deref())
                                    .unwrap_or("")
                                    .to_string();
                            }
                        }
                    });
                });
                ui.add_space(4.0);
                if state.group_edit_mode {
                    ui.label(
                        RichText::new("Group Name")
                            .size(11.0)
                            .color(pal.text_muted),
                    );
                    let subj_w = (card_inner_w - 2.0).max(120.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut state.group_subject_draft)
                            .desired_width(subj_w)
                            .min_size(Vec2::new(subj_w, 28.0))
                            .align(egui::Align2::LEFT_CENTER),
                    );
                    let subj_trim = state.group_subject_draft.trim().to_string();
                    let subj_valid = !subj_trim.is_empty();
                    if !subj_valid {
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new("Group name cannot be empty.")
                                .size(11.0)
                                .color(pal.danger),
                        );
                    }
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("Group Description")
                            .size(11.0)
                            .color(pal.text_muted),
                    );
                    ui.add(
                        egui::TextEdit::multiline(&mut state.group_desc_draft)
                            .desired_rows(3)
                            .desired_width((card_inner_w - 2.0).max(120.0)),
                    );
                    ui.add_space(6.0);
                    if pill_button(
                        ui,
                        "Save Group Info",
                        if subj_valid { pal.accent } else { pal.bg_elevated },
                        if subj_valid {
                            Color32::WHITE
                        } else {
                            pal.text_muted
                        },
                        Stroke::NONE,
                        8,
                        Vec2::new(124.0_f32.min(card_inner_w), 26.0),
                        subj_valid,
                    )
                    .clicked()
                        && subj_valid
                    {
                        let orig_name = cache.display_name(chat_jid);
                        let orig_desc = chat
                            .and_then(|c| c.group_desc.as_deref())
                            .map(str::trim)
                            .unwrap_or("");
                        let new_desc = state.group_desc_draft.trim().to_string();
                        let subject_upd = (subj_trim != orig_name).then_some(subj_trim);
                        let desc_upd = (new_desc != orig_desc).then(|| {
                            if new_desc.is_empty() {
                                None
                            } else {
                                Some(new_desc)
                            }
                        });
                        if subject_upd.is_some() || desc_upd.is_some() {
                            *action = ProfileDrawerAction::UpdateGroupInfo {
                                chat_jid: chat_jid.to_string(),
                                subject: subject_upd,
                                description: desc_upd,
                            };
                        }
                        state.group_edit_mode = false;
                    }
                } else {
                    let hide_about =
                        cache.prefs.privacy.enabled && cache.prefs.privacy.blur_previews;
                    let revealed = !hide_about || ui.ui_contains_pointer();
                    let desc = chat
                        .and_then(|c| c.group_desc.as_deref())
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    if !revealed && desc.is_some() {
                        ui.label(
                            RichText::new("Description hidden (hover to reveal)")
                                .size(12.0)
                                .color(pal.text_muted),
                        );
                    } else if let Some(d) = desc {
                        let mut desc_expanded = state.expanded_group_descs.contains(chat_jid);
                        render_collapsible_group_desc(
                            ui,
                            pal,
                            chat_jid,
                            d,
                            card_inner_w,
                            &mut desc_expanded,
                        );
                        if desc_expanded {
                            state.expanded_group_descs.insert(chat_jid.to_string());
                        } else {
                            state.expanded_group_descs.remove(chat_jid);
                        }
                    } else {
                        ui.label(
                            RichText::new("No group description")
                                .size(12.0)
                                .color(pal.text_muted),
                        );
                    }
                    if let Some(ts) = chat.and_then(|c| c.group_created_at) {
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(format!("Created {}", format_date_separator(ts)))
                                .size(11.0)
                                .color(pal.text_muted),
                        );
                    }
                }
            } else {
                ui.label(
                    RichText::new("About")
                        .strong()
                        .size(11.5)
                        .color(pal.text_muted),
                );
                ui.add_space(3.0);
                let hide_about =
                    cache.prefs.privacy.enabled && cache.prefs.privacy.blur_previews;
                let revealed = !hide_about || ui.ui_contains_pointer();
                let about = cache.contact_about(chat_jid);
                if !revealed && about.is_some() {
                    ui.label(
                        RichText::new("About hidden (hover to reveal)")
                            .size(12.0)
                            .color(pal.text_muted),
                    );
                } else if let Some(a) = about {
                    render_break_wrapped_text(ui, a, card_inner_w, pal.text_primary);
                } else {
                    ui.label(
                        RichText::new("No about text available")
                            .size(12.0)
                            .color(pal.text_muted),
                    );
                }
            }
        });

    if is_group {
        ui.add_space(10.0);
        if state.cached_group_members_key.0 != chat_jid
            || state.cached_group_members_key.1 != cache.revision
        {
            let mut entries: Vec<CachedGroupMember> = chat
                .map(|c| c.participants.as_slice())
                .unwrap_or(&[])
                .iter()
                .map(|m| {
                    let lookup_jid = m.phone_jid.as_deref().unwrap_or(m.jid.as_str());
                    let is_own = cache.is_own_chat(lookup_jid) || cache.is_own_chat(&m.jid);
                    let display_name = if is_own {
                        "You".to_string()
                    } else {
                        let n = cache.display_name(lookup_jid);
                        if n.starts_with("Contact ...") || n.starts_with('+') {
                            cache.display_name(&m.jid)
                        } else {
                            n
                        }
                    };
                    let formatted_phone = m
                        .phone_jid
                        .as_deref()
                        .and_then(|pn| cache.formatted_phone_number(pn))
                        .or_else(|| cache.formatted_phone_number(&m.jid));
                    let search_haystack = format!(
                        "{} {}",
                        display_name.to_ascii_lowercase(),
                        m.jid.to_ascii_lowercase()
                    );
                    CachedGroupMember {
                        jid: m.jid.clone(),
                        phone_jid: m.phone_jid.clone(),
                        display_name,
                        formatted_phone,
                        search_haystack,
                        is_superadmin: m.is_superadmin,
                        is_admin: m.is_admin,
                        is_own,
                    }
                })
                .collect();
            entries.sort_by(|a, b| {
                b.is_superadmin
                    .cmp(&a.is_superadmin)
                    .then_with(|| b.is_admin.cmp(&a.is_admin))
                    .then_with(|| a.display_name.cmp(&b.display_name))
            });
            state.cached_group_members = entries;
            state.cached_group_members_key = (chat_jid.to_string(), cache.revision);
        }
        let total_members = state.cached_group_members.len();

        egui::Frame::new()
            .fill(pal.bg_surface)
            .stroke(Stroke::new(1.0, pal.divider))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(egui::Margin::same(10))
            .show(ui, |ui| {
                ui.set_min_width(card_inner_w);
                ui.set_max_width(card_inner_w);
                ui.label(
                    RichText::new(format!("Participants ({total_members})"))
                        .strong()
                        .size(12.0)
                        .color(pal.text_primary),
                );
                if total_members > 8 {
                    ui.add_space(4.0);
                    let filt_w = (card_inner_w - 2.0).max(120.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut state.profile_member_filter)
                            .hint_text("Filter members...")
                            .desired_width(filt_w)
                            .min_size(Vec2::new(filt_w, 28.0))
                            .align(egui::Align2::LEFT_CENTER),
                    );
                }
                ui.add_space(6.0);
                if total_members == 0 {
                    ui.label(
                        RichText::new("Click Sync above to load group participants.")
                            .size(11.5)
                            .color(pal.text_muted),
                    );
                } else {
                    let q = state.profile_member_filter.trim().to_lowercase();
                    let members_rev = state.cached_group_members_key.1;
                    let cached_match = state.cached_filtered_member_indices.as_ref().is_some_and(
                        |(cj, rev, cq, _)| cj == chat_jid && *rev == members_rev && *cq == q,
                    );
                    if !cached_match {
                        let idxs = if q.is_empty() {
                            Vec::new()
                        } else {
                            state
                                .cached_group_members
                                .iter()
                                .enumerate()
                                .filter_map(|(i, m)| {
                                    crate::cache::contains_case_insensitive(&m.search_haystack, &q)
                                        .then_some(i)
                                })
                                .collect()
                        };
                        state.cached_filtered_member_indices =
                            Some((chat_jid.to_string(), members_rev, q.clone(), idxs));
                    }
                    let row_count = if q.is_empty() {
                        total_members
                    } else {
                        state
                            .cached_filtered_member_indices
                            .as_ref()
                            .map_or(0, |(_, _, _, idxs)| idxs.len())
                    };
                    if row_count == 0 {
                        ui.label(
                            RichText::new("No matching members")
                                .size(11.5)
                                .color(pal.text_muted),
                        );
                    } else if row_count <= MEMBER_MAX_VISIBLE_ROWS {
                        ui.scope(|ui| {
                            ui.spacing_mut().item_spacing.y = MEMBER_ROW_GAP;
                            for vis_i in 0..row_count {
                                let member_idx = if q.is_empty() {
                                    vis_i
                                } else {
                                    state
                                        .cached_filtered_member_indices
                                        .as_ref()
                                        .map_or(vis_i, |(_, _, _, idxs)| idxs[vis_i])
                                };
                                let m = &state.cached_group_members[member_idx];
                                render_group_member_row(
                                    ui,
                                    ctx,
                                    pal,
                                    avatars,
                                    m,
                                    card_inner_w,
                                    cmd_tx,
                                    action,
                                );
                            }
                        });
                    } else {
                        ui.scope(|ui| {
                            ui.spacing_mut().item_spacing.y = MEMBER_ROW_GAP;
                            egui::ScrollArea::vertical()
                                .id_salt(("wa_group_members", chat_jid))
                                .max_width(card_inner_w)
                                .max_height(MEMBER_LIST_4_H)
                                .auto_shrink([false, true])
                                .show_rows(ui, MEMBER_ROW_H, row_count, |ui, row_range| {
                                    let row_w = (card_inner_w - 10.0).max(120.0);
                                    ui.set_min_width(row_w);
                                    ui.set_max_width(row_w);
                                    ui.spacing_mut().item_spacing.y = MEMBER_ROW_GAP;
                                    for vis_i in row_range {
                                        let member_idx = if q.is_empty() {
                                            vis_i
                                        } else {
                                            state
                                                .cached_filtered_member_indices
                                                .as_ref()
                                                .map_or(vis_i, |(_, _, _, idxs)| idxs[vis_i])
                                        };
                                        let m = &state.cached_group_members[member_idx];
                                        render_group_member_row(
                                            ui,
                                            ctx,
                                            pal,
                                            avatars,
                                            m,
                                            row_w,
                                            cmd_tx,
                                            action,
                                        );
                                    }
                                });
                        });
                    }
                }
            });
    }

    ui.add_space(10.0);
    egui::Frame::new()
        .fill(pal.bg_surface)
        .stroke(Stroke::new(1.0, pal.divider))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.set_min_width(card_inner_w);
            ui.set_max_width(card_inner_w);
            ui.spacing_mut().item_spacing.y = 6.0;

            if chat.is_some() {
                let arch_lbl = if is_archived {
                    "Unarchive Conversation"
                } else {
                    "Archive Conversation"
                };
                if drawer_action_row(ui, pal, card_inner_w, arch_lbl, pal.text_primary).clicked() {
                    *action = ProfileDrawerAction::ToggleArchive(chat_jid.to_string());
                }

                let read_lbl = if unread_count > 0 {
                    "Mark as Read"
                } else {
                    "Mark as Unread"
                };
                if drawer_action_row(ui, pal, card_inner_w, read_lbl, pal.text_primary).clicked() {
                    *action = ProfileDrawerAction::ToggleUnread(chat_jid.to_string(), unread_count == 0);
                }
            }

            if drawer_action_row(ui, pal, card_inner_w, "Refresh Profile Photo", pal.text_primary).clicked() {
                avatars.force_refresh(
                    chat_jid,
                    cache.resolved_pn_for(chat_jid),
                    is_group,
                    cmd_tx,
                );
            }

            if is_group
                && drawer_action_row(ui, pal, card_inner_w, "Copy Group Invite Link", pal.text_primary).clicked()
            {
                *action = ProfileDrawerAction::CopyGroupInviteLink(chat_jid.to_string());
            }

            ui.separator();

            // Destructive actions with inline confirmation step
            if let Some(pending) = state.confirm_danger_action.clone() {
                let prompt = match &pending {
                    DangerAction::ClearChat(_) => "Clear all messages in this chat?",
                    DangerAction::DeleteChat(_) => "Delete this entire conversation?",
                    DangerAction::BlockContact(_, true) => "Block this contact?",
                    DangerAction::BlockContact(_, false) => "Unblock this contact?",
                    DangerAction::LeaveGroup(_) => "Leave this WhatsApp group?",
                };
                ui.label(RichText::new(prompt).strong().size(12.0).color(pal.danger));
                ui.horizontal(|ui| {
                    if pill_button(
                        ui,
                        "Confirm",
                        pal.danger_fill,
                        Color32::WHITE,
                        Stroke::NONE,
                        8,
                        Vec2::new(82.0, 26.0),
                        true,
                    )
                    .clicked()
                    {
                        match pending {
                            DangerAction::ClearChat(j) => {
                                *action = ProfileDrawerAction::ClearChatConfirmed(j);
                            }
                            DangerAction::BlockContact(j, b) => {
                                *action = ProfileDrawerAction::ToggleBlockConfirmed(j, b);
                            }
                            DangerAction::LeaveGroup(j) => {
                                *action = ProfileDrawerAction::LeaveGroupConfirmed(j);
                            }
                            DangerAction::DeleteChat(j) => {
                                *action = ProfileDrawerAction::ClearChatConfirmed(j);
                            }
                        }
                        state.confirm_danger_action = None;
                    }
                    if pill_button(
                        ui,
                        "Cancel",
                        pal.bg_elevated,
                        pal.text_primary,
                        Stroke::new(1.0, pal.divider),
                        8,
                        Vec2::new(72.0, 26.0),
                        true,
                    )
                    .clicked()
                    {
                        state.confirm_danger_action = None;
                    }
                });
            } else {
                if drawer_action_row(ui, pal, card_inner_w, "Clear Messages", pal.danger).clicked() {
                    state.confirm_danger_action = Some(DangerAction::ClearChat(chat_jid.to_string()));
                }
                if is_group {
                    if drawer_action_row(ui, pal, card_inner_w, "Leave Group", pal.danger).clicked() {
                        state.confirm_danger_action =
                            Some(DangerAction::LeaveGroup(chat_jid.to_string()));
                    }
                } else if !cache.is_own_chat(chat_jid) {
                    let blk_lbl = if is_blocked {
                        "Unblock Contact"
                    } else {
                        "Block Contact"
                    };
                    let blk_col = if is_blocked { pal.accent_text } else { pal.danger };
                    if drawer_action_row(ui, pal, card_inner_w, blk_lbl, blk_col).clicked() {
                        state.confirm_danger_action = Some(DangerAction::BlockContact(
                            chat_jid.to_string(),
                            !is_blocked,
                        ));
                    }
                }
            }
        });
}

fn render_media_tab(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    pal: &WaPalette,
    cache: &UiCache,
    chat_jid: &str,
    content_w: f32,
    state: &mut ChatViewState,
    action: &mut ProfileDrawerAction,
) {
    let media_msgs: Vec<ChatMessage> = cache
        .messages
        .get(chat_jid)
        .map(|list| {
            list.iter()
                .rev()
                .filter(|m| {
                    !m.deleted
                        && m.media
                            .as_ref()
                            .is_some_and(|a| {
                                !a.view_once && matches!(a.kind, MediaKind::Image | MediaKind::Video)
                            })
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default();

    if media_msgs.is_empty() {
        ui.add_space(16.0);
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new("No shared photos or videos in this conversation.")
                    .size(12.0)
                    .color(pal.text_muted),
            );
        });
        return;
    }

    let gap = 6.0;
    let cols = if content_w < 190.0 { 2 } else { 3 };
    let cell = ((content_w - gap * (cols as f32 - 1.0)) / cols as f32)
        .floor()
        .max(48.0);
    for chunk in media_msgs.chunks(cols) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for msg in chunk {
                let Some(att) = &msg.media else { continue };
                let (rect, resp) = ui.allocate_exact_size(Vec2::splat(cell), Sense::click());
                let resp = resp
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text("Click to preview - Right-click to go to message");
                let blur_thumb = cache.prefs.privacy.enabled
                    && cache.prefs.privacy.blur_media
                    && !resp.hovered();
                let img_src = att.local_path.as_ref().or(att.thumbnail_path.as_ref());
                if blur_thumb {
                    ui.painter()
                        .rect_filled(rect, CornerRadius::same(8), pal.bg_elevated);
                    paint_ink_centered_text(
                        ui.painter(),
                        rect.center(),
                        "Hidden",
                        FontId::proportional(10.5),
                        pal.text_muted,
                    );
                } else if let Some(p) = img_src
                    && let Some(tex) = load_image_texture(
                        ctx,
                        p,
                        &mut state.image_textures,
                        &mut state.failed_images,
                        Some((&mut state.decoding_images, &state.decoded_tx)),
                    )
                {
                    let uv = compute_cover_uv(tex.resolution_vec2(), rect.size());
                    egui::Image::new((tex.id(), rect.size()))
                        .uv(uv)
                        .corner_radius(CornerRadius::same(8))
                        .paint_at(ui, rect);
                } else if att.downloading {
                    ui.painter()
                        .rect_filled(rect, CornerRadius::same(8), pal.bg_elevated);
                    let mut sp_ui = ui.new_child(UiBuilder::new().max_rect(rect));
                    sp_ui.centered_and_justified(|ui| {
                        ui.spinner();
                    });
                } else {
                    ui.painter()
                        .rect_filled(rect, CornerRadius::same(8), pal.bg_elevated);
                    paint_photo_icon(ui.painter(), rect.center(), 24.0, pal.text_muted);
                }
                ui.painter().rect_stroke(
                    rect,
                    CornerRadius::same(8),
                    Stroke::new(1.0, pal.divider),
                    egui::StrokeKind::Inside,
                );
                if att.kind == MediaKind::Video {
                    ui.painter().circle_filled(
                        rect.center(),
                        13.0,
                        Color32::from_rgba_unmultiplied(0, 0, 0, 165),
                    );
                    paint_play_icon(ui.painter(), rect.center(), 13.0, Color32::WHITE);
                } else if att.local_path.is_none() && att.can_download() {
                    ui.painter().circle_filled(
                        rect.center(),
                        13.0,
                        Color32::from_rgba_unmultiplied(0, 0, 0, 155),
                    );
                    paint_download_icon(ui.painter(), rect.center(), 12.0, Color32::WHITE);
                }
                if resp.clicked() {
                    *action = ProfileDrawerAction::OpenMediaLightbox {
                        chat_jid: msg.chat_jid.clone(),
                        msg_id: msg.id.clone(),
                        auto_open_video: att.kind == MediaKind::Video,
                    };
                }
                resp.context_menu(|ui| {
                    if ui.button("Go to Message").clicked() {
                        *action = ProfileDrawerAction::JumpToMessage(msg.id.clone());
                        ui.close();
                    }
                    if att.kind == MediaKind::Image
                        && (att.local_path.is_some() || att.can_download())
                        && ui.button("Copy Photo").clicked()
                    {
                        *action = ProfileDrawerAction::CopyPhoto {
                            chat_jid: msg.chat_jid.clone(),
                            msg_id: msg.id.clone(),
                        };
                        ui.close();
                    }
                    if att.local_path.is_some() || att.can_download() {
                        if ui.button("Save to Folder").clicked() {
                            *action = ProfileDrawerAction::SaveMedia {
                                chat_jid: msg.chat_jid.clone(),
                                msg_id: msg.id.clone(),
                                pick_location: false,
                            };
                            ui.close();
                        }
                        if ui.button("Save As...").clicked() {
                            *action = ProfileDrawerAction::SaveMedia {
                                chat_jid: msg.chat_jid.clone(),
                                msg_id: msg.id.clone(),
                                pick_location: true,
                            };
                            ui.close();
                        }
                    }
                    if ui.button("Open Preview").clicked() {
                        *action = ProfileDrawerAction::OpenMediaLightbox {
                            chat_jid: msg.chat_jid.clone(),
                            msg_id: msg.id.clone(),
                            auto_open_video: att.kind == MediaKind::Video,
                        };
                        ui.close();
                    }
                });
            }
        });
        ui.add_space(gap);
    }
}

fn render_shared_file_cards(
    ui: &mut egui::Ui,
    pal: &WaPalette,
    heading: &str,
    fallback_title: &str,
    items: &[&ChatMessage],
    doc_inner_w: f32,
    cmd_tx: &UnboundedSender<UiCommand>,
    action: &mut ProfileDrawerAction,
) {
    if items.is_empty() {
        return;
    }
    ui.label(
        RichText::new(format!("{heading} ({})", items.len()))
            .strong()
            .size(12.0)
            .color(pal.text_primary),
    );
    ui.add_space(4.0);
    for &m in items {
        let Some(att) = &m.media else { continue };
        let title = if att.filename.trim().is_empty() {
            fallback_title
        } else {
            att.filename.as_str()
        };
        let frame_resp = egui::Frame::new()
            .fill(pal.bg_surface)
            .stroke(Stroke::new(1.0, pal.divider))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(egui::Margin::same(8))
            .show(ui, |ui| {
                ui.set_min_width(doc_inner_w);
                ui.set_max_width(doc_inner_w);
                ui.add(
                    egui::Label::new(
                        RichText::new(title)
                            .strong()
                            .size(12.0)
                            .color(pal.text_primary),
                    )
                    .truncate(),
                );
                ui.add(
                    egui::Label::new(
                        RichText::new(format!(
                            "{} · {}",
                            format_file_size(att.file_length),
                            format_date_separator(m.timestamp)
                        ))
                        .size(10.5)
                        .color(pal.text_muted),
                    )
                    .truncate(),
                );
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if att.kind == MediaKind::Document
                        && (att.local_path.is_some() || att.can_download())
                        && small_pill_button(
                            ui,
                            "Preview",
                            pal.bg_elevated,
                            pal.text_primary,
                            Stroke::new(1.0, pal.border_interactive),
                            10,
                            Vec2::new(58.0, 22.0),
                        )
                        .clicked()
                    {
                        *action = ProfileDrawerAction::OpenDocumentPreview {
                            chat_jid: m.chat_jid.clone(),
                            msg_id: m.id.clone(),
                        };
                    }
                    if let Some(local) = &att.local_path {
                        let open_lbl = if att.kind == MediaKind::Audio {
                            "Play"
                        } else {
                            "Open"
                        };
                        if small_pill_button(
                            ui,
                            open_lbl,
                            pal.bg_elevated,
                            pal.text_primary,
                            Stroke::new(1.0, pal.border_interactive),
                            10,
                            Vec2::new(50.0, 22.0),
                        )
                        .clicked()
                        {
                            open_file_in_os(local);
                        }
                    } else if att.downloading {
                        ui.spinner();
                        ui.label(
                            RichText::new("Downloading...")
                                .size(10.5)
                                .color(pal.text_muted),
                        );
                    } else if att.can_download()
                        && small_pill_button(
                            ui,
                            "Get",
                            pal.bg_elevated,
                            pal.text_primary,
                            Stroke::new(1.0, pal.border_interactive),
                            10,
                            Vec2::new(46.0, 22.0),
                        )
                        .clicked()
                    {
                        let _ = cmd_tx.send(UiCommand::DownloadMedia {
                            chat_jid: m.chat_jid.clone(),
                            msg_id: m.id.clone(),
                            sender_jid: m.sender_jid.clone(),
                            from_me: m.from_me,
                            media: att.clone(),
                            silent: false,
                        });
                    }
                    if small_pill_button(
                        ui,
                        "Go to Message",
                        pal.bg_elevated,
                        pal.text_primary,
                        Stroke::new(1.0, pal.border_interactive),
                        10,
                        Vec2::new(96.0, 22.0),
                    )
                    .on_hover_text("Jump to this message in chat")
                    .clicked()
                    {
                        *action = ProfileDrawerAction::JumpToMessage(m.id.clone());
                    }
                });
            });
        frame_resp.response.context_menu(|ui| {
            if ui.button("Go to Message").clicked() {
                *action = ProfileDrawerAction::JumpToMessage(m.id.clone());
                ui.close();
            }
            if att.local_path.is_some() || att.can_download() {
                if ui.button("Save to Folder").clicked() {
                    *action = ProfileDrawerAction::SaveMedia {
                        chat_jid: m.chat_jid.clone(),
                        msg_id: m.id.clone(),
                        pick_location: false,
                    };
                    ui.close();
                }
                if ui.button("Save As...").clicked() {
                    *action = ProfileDrawerAction::SaveMedia {
                        chat_jid: m.chat_jid.clone(),
                        msg_id: m.id.clone(),
                        pick_location: true,
                    };
                    ui.close();
                }
            }
            if let Some(local) = &att.local_path {
                if ui.button("Open File").clicked() {
                    open_file_in_os(local);
                    ui.close();
                }
            } else if att.can_download()
                && !att.downloading
                && ui.button("Download").clicked()
            {
                let _ = cmd_tx.send(UiCommand::DownloadMedia {
                    chat_jid: m.chat_jid.clone(),
                    msg_id: m.id.clone(),
                    sender_jid: m.sender_jid.clone(),
                    from_me: m.from_me,
                    media: att.clone(),
                    silent: false,
                });
                ui.close();
            }
        });
        ui.add_space(4.0);
    }
    ui.add_space(6.0);
}

#[allow(clippy::too_many_arguments)]
fn render_docs_links_tab(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    pal: &WaPalette,
    cache: &UiCache,
    chat_jid: &str,
    content_w: f32,
    cmd_tx: &UnboundedSender<UiCommand>,
    action: &mut ProfileDrawerAction,
) {
    let msgs = cache
        .messages
        .get(chat_jid)
        .map(|v| v.as_slice())
        .unwrap_or(&[]);

    let docs: Vec<&ChatMessage> = msgs
        .iter()
        .rev()
        .filter(|m| {
            !m.deleted
                && m.media
                    .as_ref()
                    .is_some_and(|a| !a.view_once && a.kind == MediaKind::Document)
        })
        .collect();

    let audios: Vec<&ChatMessage> = msgs
        .iter()
        .rev()
        .filter(|m| {
            !m.deleted
                && m.media
                    .as_ref()
                    .is_some_and(|a| !a.view_once && a.kind == MediaKind::Audio)
        })
        .collect();

    let mut links = Vec::new();
    let mut seen = HashSet::new();
    for m in msgs.iter().rev() {
        if m.deleted {
            continue;
        }
        for url in extract_urls(&m.text) {
            if seen.insert(url.clone()) {
                links.push((url, m.timestamp, m.id.clone()));
            }
        }
    }

    if docs.is_empty() && audios.is_empty() && links.is_empty() {
        ui.add_space(16.0);
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new("No shared documents, audio, or links found in this chat.")
                    .size(12.0)
                    .color(pal.text_muted),
            );
        });
        return;
    }

    let doc_inner_w = (content_w - 16.0).max(160.0);
    render_shared_file_cards(
        ui,
        pal,
        "Documents",
        "Document",
        &docs,
        doc_inner_w,
        cmd_tx,
        action,
    );
    render_shared_file_cards(
        ui,
        pal,
        "Audio",
        "Voice message",
        &audios,
        doc_inner_w,
        cmd_tx,
        action,
    );

    if !links.is_empty() {
        ui.label(
            RichText::new(format!("Links ({})", links.len()))
                .strong()
                .size(12.0)
                .color(pal.text_primary),
        );
        ui.add_space(4.0);
        for (url, ts, msg_id) in links {
            let link_resp = egui::Frame::new()
                .fill(pal.bg_surface)
                .stroke(Stroke::new(1.0, pal.divider))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(egui::Margin::same(8))
                .show(ui, |ui| {
                    ui.set_min_width(doc_inner_w);
                    ui.set_max_width(doc_inner_w);
                    let open_resp = ui
                        .add(
                            egui::Label::new(
                                RichText::new(&url)
                                    .size(12.0)
                                    .color(pal.accent_text),
                            )
                            .truncate()
                            .sense(Sense::click()),
                        )
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text(format!("{url}\nShared {}", format_date_separator(ts)));
                    if open_resp.clicked() {
                        ctx.open_url(egui::OpenUrl::new_tab(url.clone()));
                    }
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!("Shared {}", format_date_separator(ts)))
                                .size(10.5)
                                .color(pal.text_muted),
                        )
                        .truncate(),
                    );
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if small_pill_button(
                            ui,
                            "Go to Message",
                            pal.bg_elevated,
                            pal.text_primary,
                            Stroke::new(1.0, pal.border_interactive),
                            10,
                            Vec2::new(96.0, 22.0),
                        )
                        .on_hover_text("Jump to this message in chat")
                        .clicked()
                        {
                            *action = ProfileDrawerAction::JumpToMessage(msg_id.clone());
                        }
                        if small_pill_button(
                            ui,
                            "Copy",
                            pal.bg_elevated,
                            pal.text_primary,
                            Stroke::new(1.0, pal.border_interactive),
                            10,
                            Vec2::new(48.0, 22.0),
                        )
                        .clicked()
                        {
                            ctx.copy_text(url.clone());
                        }
                    });
                });
            link_resp.response.context_menu(|ui| {
                if ui.button("Go to Message").clicked() {
                    *action = ProfileDrawerAction::JumpToMessage(msg_id.clone());
                    ui.close();
                }
                if ui.button("Open Link").clicked() {
                    ctx.open_url(egui::OpenUrl::new_tab(url.clone()));
                    ui.close();
                }
                if ui.button("Copy Link").clicked() {
                    ctx.copy_text(url.clone());
                    ui.close();
                }
            });
            ui.add_space(4.0);
        }
    }
}

fn render_starred_tab(
    ui: &mut egui::Ui,
    pal: &WaPalette,
    cache: &UiCache,
    chat_jid: &str,
    content_w: f32,
    action: &mut ProfileDrawerAction,
) {
    let starred: Vec<ChatMessage> = cache
        .messages
        .get(chat_jid)
        .map(|list| list.iter().rev().filter(|m| m.starred && !m.deleted).cloned().collect())
        .unwrap_or_default();

    if starred.is_empty() {
        ui.add_space(16.0);
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new("No starred messages in this chat.\nRight-click any message and choose Star Message.")
                    .size(12.0)
                    .color(pal.text_muted),
            );
        });
        return;
    }

    let star_inner_w = (content_w - 16.0).max(160.0);
    for msg in starred {
        let sender = if msg.from_me {
            "You".to_string()
        } else {
            cache.resolve_sender_name(&msg.sender_jid, &msg.sender_name)
        };
        let preview = cache.resolve_mentions(&crate::cache::message_snippet(&msg));
        egui::Frame::new()
            .fill(pal.bg_surface)
            .stroke(Stroke::new(1.0, pal.divider))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(egui::Margin::same(8))
            .show(ui, |ui| {
                ui.set_min_width(star_inner_w);
                ui.set_max_width(star_inner_w);
                ui.horizontal(|ui| {
                    let (star_r, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                    paint_star_icon(
                        ui.painter(),
                        star_r.center(),
                        12.0,
                        Color32::from_rgb(0xF5, 0x9E, 0x0B),
                        true,
                    );
                    ui.label(
                        RichText::new(&sender)
                            .strong()
                            .size(11.5)
                            .color(pal.text_primary),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(format_message_time(msg.timestamp))
                                .size(10.5)
                                .color(pal.text_muted),
                        );
                    });
                });
                ui.add_space(2.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(truncate_chars_ellipsis(&preview, 160))
                            .size(12.0)
                            .color(pal.text_primary),
                    )
                    .truncate(),
                );
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if small_pill_button(
                        ui,
                        "Go to Message",
                        pal.bg_elevated,
                        pal.text_primary,
                        Stroke::new(1.0, pal.border_interactive),
                        10,
                        Vec2::new(96.0, 22.0),
                    )
                    .clicked()
                    {
                        *action = ProfileDrawerAction::JumpToMessage(msg.id.clone());
                    }
                    if small_pill_button(
                        ui,
                        "Unstar",
                        pal.bg_elevated,
                        pal.text_primary,
                        Stroke::new(1.0, pal.border_interactive),
                        10,
                        Vec2::new(54.0, 22.0),
                    )
                    .clicked()
                    {
                        *action = ProfileDrawerAction::UnstarMessage {
                            chat_jid: chat_jid.to_string(),
                            msg: msg.clone(),
                        };
                    }
                });
            });
        ui.add_space(6.0);
    }
}

fn badge_chip(ui: &mut egui::Ui, text: &str, bg: Color32, fg: Color32) {
    let font = FontId::proportional(10.5);
    let galley = ui.painter().layout_no_wrap(text.to_string(), font.clone(), fg);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(galley.size().x + 12.0, 18.0), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::same(9), bg);
    paint_ink_centered_text(ui.painter(), rect.center(), text, font, fg);
}

fn quick_tile_button<F>(
    ui: &mut egui::Ui,
    pal: &WaPalette,
    width: f32,
    label: &str,
    active: bool,
    paint_icon: F,
) -> egui::Response
where
    F: FnOnce(&egui::Painter, egui::Pos2, Color32),
{
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 52.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let bg = if active {
        pal.accent
    } else if resp.hovered() {
        pal.bg_hover
    } else {
        pal.bg_elevated
    };
    let fg = if active { Color32::WHITE } else { pal.text_primary };
    ui.painter().rect_filled(rect, CornerRadius::same(10), bg);
    paint_icon(ui.painter(), pos2(rect.center().x, rect.top() + 18.0), fg);
    paint_ink_centered_text(
        ui.painter(),
        pos2(rect.center().x, rect.bottom() - 13.0),
        label,
        FontId::proportional(11.0),
        fg,
    );
    resp
}

const GROUP_DESC_COLLAPSED_LINES: usize = 4;
const GROUP_DESC_EXPANDED_MAX_H: f32 = 136.0;
const MEMBER_ROW_H: f32 = 40.0;
const MEMBER_ROW_GAP: f32 = 2.0;
const MEMBER_MAX_VISIBLE_ROWS: usize = 4;
const MEMBER_LIST_4_H: f32 = MEMBER_MAX_VISIBLE_ROWS as f32 * MEMBER_ROW_H
    + (MEMBER_MAX_VISIBLE_ROWS as f32 - 1.0) * MEMBER_ROW_GAP;

#[allow(clippy::too_many_arguments)]
fn render_group_member_row(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    pal: &WaPalette,
    avatars: &mut AvatarCache,
    m: &CachedGroupMember,
    row_w: f32,
    cmd_tx: &UnboundedSender<UiCommand>,
    action: &mut ProfileDrawerAction,
) {
    let m_name = &m.display_name;
    let inner_row_w = (row_w - 12.0).max(100.0);
    let row_resp = egui::Frame::new()
        .corner_radius(CornerRadius::same(8))
        .inner_margin(egui::Margin::symmetric(6, 4))
        .show(ui, |ui| {
            ui.set_min_width(inner_row_w);
            ui.set_max_width(inner_row_w);
            ui.allocate_ui_with_layout(
                Vec2::new(inner_row_w, 32.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    avatars.paint_avatar(
                        ui,
                        ctx,
                        cmd_tx,
                        &m.jid,
                        m.phone_jid.as_deref(),
                        m_name,
                        false,
                        28.0,
                    );
                    let text_col_w =
                        (inner_row_w - 28.0 - ui.spacing().item_spacing.x).max(60.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(text_col_w, 32.0),
                        Layout::top_down(Align::LEFT),
                        |ui| {
                            ui.set_min_width(text_col_w);
                            ui.set_max_width(text_col_w);
                            ui.spacing_mut().item_spacing.y = 0.0;
                            let has_badge = m.is_superadmin || m.is_admin;
                            let name_max_w = if has_badge {
                                (text_col_w - 56.0).max(48.0)
                            } else {
                                text_col_w
                            };
                            ui.horizontal(|ui| {
                                ui.set_max_width(text_col_w);
                                ui.allocate_ui_with_layout(
                                    Vec2::new(name_max_w, 16.0),
                                    Layout::left_to_right(Align::Center),
                                    |ui| {
                                        ui.set_max_width(name_max_w);
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(m_name)
                                                    .size(12.0)
                                                    .color(pal.text_primary),
                                            )
                                            .truncate(),
                                        );
                                    },
                                );
                                if has_badge {
                                    badge_chip(
                                        ui,
                                        if m.is_superadmin { "Owner" } else { "Admin" },
                                        pal.accent_soft,
                                        pal.accent_text,
                                    );
                                }
                            });
                            if let Some(pn) = &m.phone_jid {
                                let fmt = format_phone_display(pn);
                                if fmt != *m_name {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(fmt)
                                                .size(10.5)
                                                .color(pal.text_muted),
                                        )
                                        .truncate(),
                                    );
                                }
                            }
                        },
                    );
                },
            );
        })
        .response
        .interact(Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    if row_resp.hovered() {
        ui.painter().rect_stroke(
            row_resp.rect,
            CornerRadius::same(8),
            Stroke::new(1.0, pal.border_interactive),
            egui::StrokeKind::Inside,
        );
    }

    let target_jid = m.phone_jid.clone().unwrap_or_else(|| m.jid.clone());
    if row_resp.clicked() && !m.is_own {
        *action = ProfileDrawerAction::OpenMemberChat {
            jid: target_jid.clone(),
            name: m_name.clone(),
        };
    }
    row_resp.context_menu(|ui| {
        if !m.is_own {
            if ui.button("View Contact Info").clicked() {
                *action = ProfileDrawerAction::InspectMember {
                    jid: target_jid.clone(),
                    name: m_name.clone(),
                };
                ui.close();
            }
            if ui.button(format!("Message {m_name}")).clicked() {
                *action = ProfileDrawerAction::OpenMemberChat {
                    jid: target_jid.clone(),
                    name: m_name.clone(),
                };
                ui.close();
            }
        }
        if let Some(phone) = &m.formatted_phone
            && ui.button("Copy Phone Number").clicked()
        {
            ctx.copy_text(phone.clone());
            ui.close();
        }
    });
}

fn render_collapsible_group_desc(
    ui: &mut egui::Ui,
    pal: &WaPalette,
    chat_jid: &str,
    text: &str,
    max_w: f32,
    expanded: &mut bool,
) {
    let mut job = egui::text::LayoutJob::default();
    job.append(
        text,
        0.0,
        egui::TextFormat {
            font_id: FontId::proportional(12.5),
            color: pal.text_primary,
            ..Default::default()
        },
    );
    job.wrap = egui::text::TextWrapping {
        max_width: max_w,
        break_anywhere: true,
        ..Default::default()
    };
    let galley = ui.painter().layout_job(job);
    if galley.rows.len() <= GROUP_DESC_COLLAPSED_LINES {
        let (rect, _) = ui.allocate_exact_size(
            Vec2::new(galley.size().x.min(max_w), galley.size().y),
            Sense::hover(),
        );
        ui.painter()
            .with_clip_rect(rect.intersect(ui.clip_rect()))
            .galley(rect.min, galley, pal.text_primary);
        return;
    }

    if !*expanded {
        let collapsed_h = galley.rows[GROUP_DESC_COLLAPSED_LINES - 1]
            .rect()
            .bottom()
            .ceil();
        let (rect, _) = ui.allocate_exact_size(
            Vec2::new(galley.size().x.min(max_w), collapsed_h),
            Sense::hover(),
        );
        ui.painter()
            .with_clip_rect(rect.intersect(ui.clip_rect()))
            .galley(rect.min, galley, pal.text_primary);
    } else if galley.size().y > GROUP_DESC_EXPANDED_MAX_H {
        egui::ScrollArea::vertical()
            .id_salt(("wa_group_desc_scroll", chat_jid))
            .max_width(max_w)
            .max_height(GROUP_DESC_EXPANDED_MAX_H)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                render_break_wrapped_text(ui, text, (max_w - 10.0).max(100.0), pal.text_primary);
            });
    } else {
        render_break_wrapped_text(ui, text, max_w, pal.text_primary);
    }

    ui.add_space(4.0);
    let toggle_resp = ui
        .add(
            egui::Label::new(
                RichText::new(if *expanded { "Show less" } else { "Load more" })
                    .size(11.5)
                    .strong()
                    .color(pal.accent_text),
            )
            .sense(Sense::click()),
        )
        .on_hover_cursor(CursorIcon::PointingHand);
    if toggle_resp.clicked() {
        *expanded = !*expanded;
    }
}

fn render_break_wrapped_text(ui: &mut egui::Ui, text: &str, max_w: f32, color: Color32) {
    let mut job = egui::text::LayoutJob::default();
    job.append(
        text,
        0.0,
        egui::TextFormat {
            font_id: FontId::proportional(12.5),
            color,
            ..Default::default()
        },
    );
    job.wrap = egui::text::TextWrapping {
        max_width: max_w,
        break_anywhere: true,
        ..Default::default()
    };
    let galley = ui.painter().layout_job(job);
    let (rect, _) = ui.allocate_exact_size(
        Vec2::new(galley.size().x.min(max_w), galley.size().y),
        Sense::hover(),
    );
    ui.painter()
        .with_clip_rect(rect.intersect(ui.clip_rect()))
        .galley(rect.min, galley, color);
}

fn drawer_action_row(
    ui: &mut egui::Ui,
    pal: &WaPalette,
    width: f32,
    label: &str,
    color: Color32,
) -> egui::Response {
    wide_pill_button(
        ui,
        label,
        pal.bg_elevated,
        color,
        Stroke::new(1.0, pal.divider),
        8,
        Vec2::new(width, 28.0),
        true,
    )
}

/// Extracts unique HTTP/HTTPS URLs from message text, stripping trailing punctuation.
pub fn extract_urls(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for token in text.split_whitespace() {
        if token.starts_with("https://") || token.starts_with("http://") {
            let clean = token
                .trim_end_matches(&[',', '.', ')', ']', ';', '!', '?'][..])
                .to_string();
            if clean.len() > 10 && !out.contains(&clean) {
                out.push(clean);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_urls_strips_trailing_punctuation_and_deduplicates() {
        let text = "Cek https://example.com/docs?id=1, atau http://sub.site.org/a. Sama https://example.com/docs?id=1!";
        let urls = extract_urls(text);
        assert_eq!(
            urls,
            vec![
                "https://example.com/docs?id=1".to_string(),
                "http://sub.site.org/a".to_string()
            ]
        );
    }

    #[test]
    fn profile_drawer_long_url_description_never_clips_header_left() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let grp_jid = "120363888999@g.us".to_string();
        let long_member_jid = "123456789012345@lid".to_string();
        let long_member_pn = "6281234567890@s.whatsapp.net".to_string();
        cache.contacts.insert(
            long_member_pn.clone(),
            "IPHONE 15 DYNAMIC ISLAND DAN ARYA IPHONE 16 PRO MAX PLUS".to_string(),
        );
        let mut participants = vec![crate::model::GroupMember {
            jid: long_member_jid,
            phone_jid: Some(long_member_pn),
            is_admin: true,
            is_superadmin: false,
        }];
        for idx in 1..11 {
            participants.push(crate::model::GroupMember {
                jid: format!("99887766550{idx}@lid"),
                phone_jid: Some(format!("628998877665{idx}@s.whatsapp.net")),
                is_admin: false,
                is_superadmin: idx == 1,
            });
        }
        cache.upsert_chat(crate::model::ChatSummary {
            jid: grp_jid.clone(),
            name: "Kadiv GACORRRR!!!!".to_string(),
            is_group: true,
            group_desc: Some(
                "NOTUL:\nhttps://docs.google.com/document/d/1A2B3C4D5E6F7G8H9I0J_VERY_LONG_UNBROKEN_URL_THAT_MUST_WRAP/edit?usp=sharing"
                    .to_string(),
            ),
            participants,
            ..Default::default()
        });
        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = ChatViewState::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();

        let screen = egui::Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(1100.0, 720.0));
        let mut panel_left = 0.0_f32;
        let mut panel_width = 0.0_f32;
        let mut out = None;
        for _ in 0..3 {
            let mut f = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    let resp = egui::Panel::right("test_prof_drawer")
                        .resizable(false)
                        .exact_size(310.0)
                        .frame(egui::Frame::new().inner_margin(egui::Margin::same(12)))
                        .show(ui, |ui| {
                            render_profile_drawer(
                                ui,
                                &c,
                                &pal,
                                &cache,
                                &mut avatars,
                                &grp_jid,
                                None,
                                &mut state,
                                &cmd_tx,
                            );
                        });
                    panel_left = resp.response.rect.left();
                    panel_width = resp.response.rect.width();
                },
            );
            f.textures_delta.clear();
            out = Some(f);
        }
        assert!(
            panel_width <= 311.0,
            "Profile drawer expanded horizontally: width={panel_width}"
        );
        let out = out.unwrap();
        let mut texts = Vec::new();
        for clipped in &out.shapes {
            fn collect_text<'a>(
                s: &'a egui::epaint::Shape,
                clip: egui::Rect,
                out: &mut Vec<(String, f32, egui::Rect)>,
            ) {
                match s {
                    egui::epaint::Shape::Vec(v) => {
                        for x in v {
                            collect_text(x, clip, out);
                        }
                    }
                    egui::epaint::Shape::Text(t) => {
                        out.push((t.galley.text().to_string(), t.pos.x, clip));
                    }
                    _ => {}
                }
            }
            collect_text(&clipped.shape, clipped.clip_rect, &mut texts);
        }
        for target in ["Group Info", "Info", "Description"] {
            let (x, clip) = texts
                .iter()
                .find(|(t, _, _)| t == target)
                .map(|(_, x, c)| (*x, *c))
                .unwrap_or_else(|| panic!("{target} must render"));
            assert!(
                x >= panel_left + 10.0 && x >= clip.left(),
                "{target} clipped on left: x={x}, panel_left={panel_left}, clip_left={}",
                clip.left()
            );
        }
    }

    #[test]
    fn docs_audio_and_links_tab_emit_go_to_message_without_overflow() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let chat_jid = "628111222333@s.whatsapp.net".to_string();
        cache.upsert_chat(crate::model::ChatSummary {
            jid: chat_jid.clone(),
            name: "Budi".to_string(),
            last_timestamp: 300,
            ..Default::default()
        });
        cache.upsert_message(
            crate::model::ChatMessage {
                id: "lnk_1".to_string(),
                chat_jid: chat_jid.clone(),
                sender_jid: chat_jid.clone(),
                sender_name: "Budi".to_string(),
                text: "Lihat https://example.com/very/long/project/document/url_for_testing".to_string(),
                timestamp: 100,
                from_me: false,
                media: None,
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
        cache.upsert_message(
            crate::model::ChatMessage {
                id: "aud_1".to_string(),
                chat_jid: chat_jid.clone(),
                sender_jid: chat_jid.clone(),
                sender_name: "Budi".to_string(),
                text: String::new(),
                timestamp: 200,
                from_me: false,
                media: Some(crate::model::MediaAttachment {
                    kind: MediaKind::Audio,
                    filename: "voice_note.ogg".to_string(),
                    mime_type: "audio/ogg".to_string(),
                    caption: None,
                    local_path: None,
                    thumbnail_path: None,
                    width: None,
                    height: None,
                    direct_path: None,
                    media_key: None,
                    file_sha256: None,
                    file_enc_sha256: None,
                    file_length: 20480,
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
        cache.upsert_message(
            crate::model::ChatMessage {
                id: "doc_1".to_string(),
                chat_jid: chat_jid.clone(),
                sender_jid: chat_jid.clone(),
                sender_name: "Budi".to_string(),
                text: String::new(),
                timestamp: 300,
                from_me: false,
                media: Some(crate::model::MediaAttachment {
                    kind: MediaKind::Document,
                    filename: "Laporan_Akhir_Proyek_Sangat_Panjang_Final_v2.pdf".to_string(),
                    mime_type: "application/pdf".to_string(),
                    caption: None,
                    local_path: None,
                    thumbnail_path: None,
                    width: None,
                    height: None,
                    direct_path: None,
                    media_key: None,
                    file_sha256: None,
                    file_enc_sha256: None,
                    file_length: 512000,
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

        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = ChatViewState {
            profile_tab: ProfileTab::DocsLinks,
            ..Default::default()
        };
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = egui::Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(1100.0, 720.0));
        let mut panel_width = 0.0_f32;
        let mut btn_pos = None;

        for _ in 0..2 {
            let mut f = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    let resp = egui::Panel::right("test_docs_drawer")
                        .resizable(false)
                        .exact_size(310.0)
                        .frame(egui::Frame::new().inner_margin(egui::Margin::same(12)))
                        .show(ui, |ui| {
                            render_profile_drawer(
                                ui,
                                &c,
                                &pal,
                                &cache,
                                &mut avatars,
                                &chat_jid,
                                None,
                                &mut state,
                                &cmd_tx,
                            );
                        });
                    panel_width = resp.response.rect.width();
                },
            );
            f.textures_delta.clear();
            for clipped in &f.shapes {
                fn find_first_go(s: &egui::epaint::Shape, out: &mut Option<egui::Pos2>) {
                    if out.is_some() {
                        return;
                    }
                    match s {
                        egui::epaint::Shape::Vec(v) => {
                            for x in v {
                                find_first_go(x, out);
                            }
                        }
                        egui::epaint::Shape::Text(t) if t.galley.text() == "Go to Message" => {
                            *out = Some(t.pos + Vec2::new(20.0, 6.0));
                        }
                        _ => {}
                    }
                }
                find_first_go(&clipped.shape, &mut btn_pos);
            }
        }

        assert!(
            panel_width <= 311.0,
            "Docs/Links tab expanded drawer horizontally: {panel_width}"
        );
        let click_pos = btn_pos.expect("Go to Message button should render on Docs card");
        let mut emitted = ProfileDrawerAction::None;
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
                let c = ui.ctx().clone();
                egui::Panel::right("test_docs_drawer")
                    .resizable(false)
                    .exact_size(310.0)
                    .frame(egui::Frame::new().inner_margin(egui::Margin::same(12)))
                    .show(ui, |ui| {
                        let a = render_profile_drawer(
                            ui,
                            &c,
                            &pal,
                            &cache,
                            &mut avatars,
                            &chat_jid,
                            None,
                            &mut state,
                            &cmd_tx,
                        );
                        if !matches!(a, ProfileDrawerAction::None) {
                            emitted = a;
                        }
                    });
            });
            f.textures_delta.clear();
        }
        assert!(
            matches!(emitted, ProfileDrawerAction::JumpToMessage(ref id) if id == "doc_1"),
            "Expected JumpToMessage(\"doc_1\") from first Docs card"
        );
    }

    #[test]
    fn profile_drawer_full_pane_centers_and_fits_quarter_grid() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let chat_jid = "628111111@s.whatsapp.net";
        cache.upsert_chat(crate::model::ChatSummary {
            jid: chat_jid.to_string(),
            name: "Budi Santoso".to_string(),
            is_group: false,
            last_timestamp: 100,
            ..Default::default()
        });
        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = ChatViewState::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = egui::Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(420.0, 360.0));

        let mut back_pos = None;
        for _ in 0..2 {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    egui::CentralPanel::default()
                        .frame(egui::Frame::new().fill(pal.bg_sidebar).inner_margin(egui::Margin::same(10)))
                        .show(ui, |ui| {
                            let _ = render_profile_drawer_with_layout(
                                ui,
                                &c,
                                &pal,
                                &cache,
                                &mut avatars,
                                chat_jid,
                                None,
                                &mut state,
                                &cmd_tx,
                                true,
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
            for s in &flat {
                match s {
                    egui::epaint::Shape::Circle(c) if (c.radius - 14.0).abs() < 0.5 && c.center.x < 60.0 => {
                        back_pos = Some(c.center);
                    }
                    egui::epaint::Shape::Text(t) => {
                        assert!(
                            t.pos.x >= -1.0 && t.pos.x + t.galley.size().x <= 421.0,
                            "Full-pane profile drawer text '{}' clipped at 420px: [{:.1}, {:.1}]",
                            t.galley.text(),
                            t.pos.x,
                            t.pos.x + t.galley.size().x
                        );
                    }
                    _ => {}
                }
            }
        }

        let click_pos = back_pos.expect("Full-pane Profile Drawer must render a < Back button");
        let mut emitted = ProfileDrawerAction::None;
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
                        .frame(egui::Frame::new().fill(pal.bg_sidebar).inner_margin(egui::Margin::same(10)))
                        .show(ui, |ui| {
                            let act = render_profile_drawer_with_layout(
                                ui,
                                &c,
                                &pal,
                                &cache,
                                &mut avatars,
                                chat_jid,
                                None,
                                &mut state,
                                &cmd_tx,
                                true,
                            );
                            if !matches!(act, ProfileDrawerAction::None) {
                                emitted = act;
                            }
                        });
                },
            );
            f.textures_delta.clear();
        }
        assert!(
            matches!(emitted, ProfileDrawerAction::Close),
            "Clicking < Back in full-pane Profile Drawer must emit ProfileDrawerAction::Close"
        );
    }

    #[test]
    fn group_info_drawer_virtualizes_large_member_list_and_keeps_tabs_stable_while_loading() {
        fn push_shapes<'a>(shape: &'a egui::epaint::Shape, out: &mut Vec<&'a egui::epaint::Shape>) {
            match shape {
                egui::epaint::Shape::Vec(v) => {
                    for s in v {
                        push_shapes(s, out);
                    }
                }
                other => out.push(other),
            }
        }
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let group_jid = "120363888777666555@g.us";
        let mut participants = Vec::with_capacity(200);
        for i in 0..200usize {
            let jid = format!("62812000{:03}@s.whatsapp.net", i);
            let name = format!("Member Large {i}");
            cache.contacts.insert(jid.clone(), name);
            participants.push(crate::model::GroupMember {
                jid: jid.clone(),
                phone_jid: Some(jid),
                is_admin: i == 0,
                is_superadmin: i == 0,
            });
        }
        cache.upsert_chat(crate::model::ChatSummary {
            jid: group_jid.to_string(),
            name: "Big Campus Group".to_string(),
            is_group: true,
            last_timestamp: 1_700_000_000,
            participants,
            ..Default::default()
        });

        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = ChatViewState::default();
        state.profile_loading = true;
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(340.0, 760.0));

        let mut render_drawer = |st: &mut ChatViewState| -> Vec<(String, f32)> {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    egui::CentralPanel::default().show(ui, |ui| {
                        let _ = render_profile_drawer_with_layout(
                            ui,
                            &c,
                            &pal,
                            &cache,
                            &mut avatars,
                            group_jid,
                            None,
                            st,
                            &cmd_tx,
                            false,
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
                    egui::epaint::Shape::Text(t) => {
                        Some((t.galley.text().to_string(), t.pos.y))
                    }
                    _ => None,
                })
                .collect()
        };

        let texts_loading = render_drawer(&mut state);
        assert_eq!(state.cached_group_members.len(), 200);
        let rendered_members = texts_loading
            .iter()
            .filter(|(t, _)| t.starts_with("Member Large "))
            .count();
        assert!(
            rendered_members > 0 && rendered_members < 20,
            "Participants ScrollArea must virtualize 200 members cleanly (rendered={rendered_members})"
        );
        let y_loading = texts_loading
            .iter()
            .find_map(|(t, y)| (t == "Media").then_some(*y))
            .expect("Segmented tab 'Media' must render while loading");

        state.profile_loading = false;
        let texts_done = render_drawer(&mut state);
        let y_done = texts_done
            .iter()
            .find_map(|(t, y)| (t == "Media").then_some(*y))
            .expect("Segmented tab 'Media' must render after loading finishes");

        assert!(
            (y_loading - y_done).abs() < 0.5,
            "Group Info tabs must stay vertically locked during sync ({y_loading} vs {y_done})"
        );
    }

    #[test]
    fn group_long_desc_load_more_and_four_members_fit_without_clipping_or_scroll() {
        fn push_shapes<'a>(shape: &'a egui::epaint::Shape, out: &mut Vec<&'a egui::epaint::Shape>) {
            match shape {
                egui::epaint::Shape::Vec(v) => {
                    for s in v {
                        push_shapes(s, out);
                    }
                }
                other => out.push(other),
            }
        }
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let group_jid = "120363777666555444@g.us";
        let names = ["Member A", "Member B", "Member C", "Member D"];
        let mut participants = Vec::new();
        for (i, &name) in names.iter().enumerate() {
            let jid = format!("62813000{:03}@s.whatsapp.net", i);
            cache.contacts.insert(jid.clone(), name.to_string());
            participants.push(crate::model::GroupMember {
                jid: jid.clone(),
                phone_jid: Some(jid),
                is_admin: i == 0,
                is_superadmin: false,
            });
        }
        let long_desc = (1..=10)
            .map(|i| {
                format!("{i}. https://drive.google.com/drive/folders/ExampleFolderId{i}?usp=sharing")
            })
            .collect::<Vec<_>>()
            .join("\n");
        cache.upsert_chat(crate::model::ChatSummary {
            jid: group_jid.to_string(),
            name: "Grup Panjang".to_string(),
            is_group: true,
            group_desc: Some(long_desc),
            group_created_at: Some(1_783_728_000),
            participants,
            ..Default::default()
        });

        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = ChatViewState::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(340.0, 760.0));

        let mut render_drawer = |st: &mut ChatViewState| -> Vec<(String, f32, f32)> {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    egui::CentralPanel::default().show(ui, |ui| {
                        let _ = render_profile_drawer_with_layout(
                            ui,
                            &c,
                            &pal,
                            &cache,
                            &mut avatars,
                            group_jid,
                            None,
                            st,
                            &cmd_tx,
                            false,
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
                    egui::epaint::Shape::Text(t) => Some((
                        t.galley.text().to_string(),
                        t.pos.y,
                        t.pos.y + t.galley.size().y,
                    )),
                    _ => None,
                })
                .collect()
        };

        // Collapsed state: Load more shown and all 4 members visible without clipping
        let texts_collapsed = render_drawer(&mut state);
        assert!(
            texts_collapsed.iter().any(|(t, _, _)| t == "Load more"),
            "Long group description must show 'Load more' toggle"
        );
        for name in names {
            let (_, _, bottom) = texts_collapsed
                .iter()
                .find(|(t, _, _)| t == name)
                .unwrap_or_else(|| panic!("Collapsed view must render all 4 members ({name})"));
            assert!(
                *bottom <= screen.bottom(),
                "Member {name} bottom ({bottom}) must fit inside viewport ({})",
                screen.bottom()
            );
        }

        // Expanded state: Show less shown, description scrolls internally, and all 4 members stay unclipped
        state.expanded_group_descs.insert(group_jid.to_string());
        let texts_expanded = render_drawer(&mut state);
        assert!(
            texts_expanded.iter().any(|(t, _, _)| t == "Show less"),
            "Expanded group description must show 'Show less' toggle"
        );
        for name in names {
            let (_, _, bottom) = texts_expanded
                .iter()
                .find(|(t, _, _)| t == name)
                .unwrap_or_else(|| panic!("Expanded desc must not clip or push out {name}"));
            assert!(
                *bottom <= screen.bottom(),
                "Member {name} bottom ({bottom}) must fit cleanly after Load more ({})",
                screen.bottom()
            );
        }
    }

    #[test]
    fn contact_info_centers_phone_number_without_copy_button_and_copies_on_click() {
        fn push_shapes<'a>(shape: &'a egui::epaint::Shape, out: &mut Vec<&'a egui::epaint::Shape>) {
            match shape {
                egui::epaint::Shape::Vec(v) => {
                    for s in v {
                        push_shapes(s, out);
                    }
                }
                other => out.push(other),
            }
        }
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let peer_jid = "628111000019@s.whatsapp.net";
        cache.contacts.insert(peer_jid.to_string(), "Alice".to_string());
        cache.upsert_chat(crate::model::ChatSummary {
            jid: peer_jid.to_string(),
            name: "Alice".to_string(),
            last_timestamp: 1_700_000_000,
            ..Default::default()
        });

        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let mut state = ChatViewState::default();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(320.0, 680.0));

        let mut run_frame = |events: Vec<egui::Event>, time: f64, st: &mut ChatViewState| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    egui::CentralPanel::default().show(ui, |ui| {
                        let _ = render_profile_drawer_with_layout(
                            ui,
                            &c,
                            &pal,
                            &cache,
                            &mut avatars,
                            peer_jid,
                            None,
                            st,
                            &cmd_tx,
                            false,
                        );
                    });
                },
            );
            out.textures_delta.clear();
            let mut flat = Vec::new();
            for clipped in &out.shapes {
                push_shapes(&clipped.shape, &mut flat);
            }
            let texts: Vec<(String, Rect)> = flat
                .into_iter()
                .filter_map(|s| match s {
                    egui::epaint::Shape::Text(t) => Some((
                        t.galley.text().to_string(),
                        t.galley.rect.translate(t.pos.to_vec2()),
                    )),
                    _ => None,
                })
                .collect();
            (out, texts)
        };

        let (_, texts) = run_frame(Vec::new(), 0.01, &mut state);
        assert!(
            !texts.iter().any(|(t, _)| t == "Copy"),
            "Separate 'Copy' button must be removed"
        );
        let name_rect = texts
            .iter()
            .find(|(t, _)| t == "Alice")
            .expect("Expected contact name 'Alice'")
            .1;
        let phone_rect = texts
            .iter()
            .find(|(t, _)| t == "+62 811-100-0019")
            .expect("Expected formatted phone number")
            .1;
        assert!(
            (name_rect.center().x - phone_rect.center().x).abs() <= 2.0,
            "Phone number center_x ({:.1}) must align vertically centered under name ({:.1})",
            phone_rect.center().x,
            name_rect.center().x
        );

        let click_pos = phone_rect.center();
        let (_, _) = run_frame(
            vec![
                egui::Event::PointerMoved(click_pos),
                egui::Event::PointerButton {
                    pos: click_pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            0.05,
            &mut state,
        );
        let (out_click, _) = run_frame(
            vec![
                egui::Event::PointerMoved(click_pos),
                egui::Event::PointerButton {
                    pos: click_pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            0.08,
            &mut state,
        );
        assert!(
            out_click.platform_output.commands.iter().any(|c| matches!(
                c,
                egui::OutputCommand::CopyText(s) if s == "+62 811-100-0019"
            )),
            "Clicking the phone number must copy '+62 811-100-0019' to clipboard"
        );

        let (_, texts_after) = run_frame(Vec::new(), 0.20, &mut state);
        assert!(
            texts_after.iter().any(|(t, _)| t == "Copied!"),
            "Phone pill should show brief 'Copied!' confirmation after clicking"
        );
    }
}

use crate::cache::UiCache;
use crate::model::{
    CommunitySubgroupKind, CommunitySubgroupSummary, CommunitySummary, UiCommand, format_timestamp,
};
use crate::prefs::MascotStyle;
use crate::ui::avatars::AvatarCache;
use crate::ui::icons::{
    IosNavIcon, lerp_color, paint_chevron_left, paint_ink_centered_text, paint_ios_nav_icon,
    paint_megaphone_icon, pill_button, truncate_to_width,
};
use crate::ui::mascot::{CatAnimOpts, CatPose, paint_interactive_mascot};
use crate::ui::theme::WaPalette;
use egui::{
    Align, Color32, CornerRadius, CursorIcon, FontId, Layout, Rect, RichText, Sense, Stroke,
    UiBuilder, Vec2, pos2,
};
use std::collections::HashSet;
use tokio::sync::mpsc::UnboundedSender;

#[derive(Default)]
pub struct CommunitiesViewState {
    pub selected_community: Option<String>,
    pub loading_communities: bool,
    pub loading_subgroups: HashSet<String>,
    pub joining_subgroups: HashSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommunityUiAction {
    None,
    SelectCommunity(String),
    OpenSubgroupChat {
        community_jid: Option<String>,
        chat_jid: String,
        name: String,
    },
    JoinSubgroup {
        community_jid: String,
        subgroup_jid: String,
    },
    RefreshSubgroups(String),
    BackToList,
}

#[allow(clippy::too_many_arguments)]
pub fn render_communities_sidebar(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    pal: &WaPalette,
    cache: &UiCache,
    avatars: &mut AvatarCache,
    search_query: &str,
    selected_community: Option<&str>,
    loading_communities: bool,
    panel_inner_w: f32,
    list_height: f32,
    cmd_tx: &UnboundedSender<UiCommand>,
) -> CommunityUiAction {
    let mut action = CommunityUiAction::None;
    let scroll_h = list_height.max(24.0);
    let communities = cache.sorted_communities(search_query);
    let searching = !search_query.trim().is_empty();

    let scroll = egui::ScrollArea::vertical()
        .id_salt("wa_communities_sidebar_list")
        .min_scrolled_height(scroll_h)
        .max_height(scroll_h)
        .auto_shrink([false, false])
        .animated(true);

    if communities.is_empty() {
        scroll.show(ui, |ui| {
            ui.set_max_width(panel_inner_w);
            ui.add_space(24.0);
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
                            "wa_sidebar_communities_empty_mascot",
                            searching,
                            cache.prefs.mascot_style,
                        ),
                        CatAnimOpts::default(),
                    );
                    ui.add_space(6.0);
                }
                let msg = if loading_communities {
                    "Syncing communities..."
                } else if searching {
                    "No matching communities"
                } else {
                    "No communities yet.\nCommunities you join on your phone will appear here."
                };
                ui.label(RichText::new(msg).size(12.5).color(pal.text_muted));
            });
        });
        return action;
    }

    scroll.show(ui, |ui| {
        ui.set_max_width(panel_inner_w);
        ui.spacing_mut().item_spacing.y = 8.0;

        for comm in communities {
            let is_selected = selected_community == Some(comm.jid.as_str());
            let unread = cache.community_unread_count(&comm.jid);
            let card_bg = if is_selected {
                pal.accent_soft
            } else {
                pal.bg_surface
            };
            let card_stroke = if is_selected {
                Stroke::new(1.2, pal.accent)
            } else {
                Stroke::new(1.0, pal.divider)
            };

            egui::Frame::new()
                .fill(card_bg)
                .stroke(card_stroke)
                .corner_radius(CornerRadius::same(12))
                .inner_margin(egui::Margin::symmetric(8, 8))
                .show(ui, |ui| {
                    let inner_w = (panel_inner_w - 18.0).max(150.0);
                    ui.set_width(inner_w);

                    let (hdr_rect, hdr_resp) =
                        ui.allocate_exact_size(Vec2::new(inner_w, 46.0), Sense::click());
                    let hdr_resp = hdr_resp.on_hover_cursor(CursorIcon::PointingHand);
                    let av_rect = Rect::from_center_size(
                        pos2(hdr_rect.left() + 20.0, hdr_rect.center().y),
                        Vec2::splat(38.0),
                    );
                    let mut av_ui = ui.new_child(UiBuilder::new().max_rect(av_rect));
                    avatars.paint_avatar(
                        &mut av_ui,
                        ctx,
                        cmd_tx,
                        &comm.jid,
                        None,
                        &comm.name,
                        true,
                        38.0,
                    );

                    let lbl = if unread > 99 {
                        "99+".to_string()
                    } else {
                        unread.to_string()
                    };
                    let badge_w = if unread > 0 && cache.prefs.show_unread_counts {
                        (lbl.len() as f32 * 6.5 + 14.0).max(24.0)
                    } else {
                        0.0
                    };
                    let txt_left = av_rect.right() + 10.0;
                    let txt_w = (hdr_rect.right() - txt_left - badge_w - 4.0).max(50.0);

                    let name_font = FontId::proportional(13.5);
                    let clipped_name =
                        truncate_to_width(ui.painter(), &comm.name, &name_font, txt_w);
                    let name_g =
                        ui.painter()
                            .layout_no_wrap(clipped_name, name_font, pal.text_primary);
                    let y1 = hdr_rect.center().y - 9.0;
                    ui.painter().galley(
                        pos2(txt_left, y1 - name_g.size().y * 0.5),
                        name_g,
                        pal.text_primary,
                    );

                    let sub_lbl = if let Some(n) = comm.participant_count {
                        format!("{} groups - {} members", comm.subgroups.len(), n)
                    } else {
                        format!("{} groups", comm.subgroups.len())
                    };
                    let sub_font = FontId::proportional(11.5);
                    let clipped_sub =
                        truncate_to_width(ui.painter(), &sub_lbl, &sub_font, txt_w);
                    let sub_g =
                        ui.painter()
                            .layout_no_wrap(clipped_sub, sub_font, pal.text_muted);
                    let y2 = hdr_rect.center().y + 9.0;
                    ui.painter().galley(
                        pos2(txt_left, y2 - sub_g.size().y * 0.5),
                        sub_g,
                        pal.text_muted,
                    );

                    if unread > 0 && cache.prefs.show_unread_counts {
                        let b_w = (badge_w - 4.0).max(20.0);
                        let b_rect = Rect::from_center_size(
                            pos2(hdr_rect.right() - b_w * 0.5, hdr_rect.center().y),
                            Vec2::new(b_w, 18.0),
                        );
                        ui.painter()
                            .rect_filled(b_rect, CornerRadius::same(9), pal.accent);
                        paint_ink_centered_text(
                            ui.painter(),
                            b_rect.center(),
                            lbl,
                            FontId::proportional(10.0),
                            Color32::WHITE,
                        );
                    }

                    if hdr_resp.clicked() {
                        action = CommunityUiAction::SelectCommunity(comm.jid.clone());
                    }

                    let preview_groups: Vec<&CommunitySubgroupSummary> = comm
                        .subgroups
                        .iter()
                        .filter(|sg| sg.kind == CommunitySubgroupKind::Announcement || sg.joined)
                        .take(3)
                        .collect();

                    if !preview_groups.is_empty() {
                        ui.add_space(4.0);
                        ui.painter().line_segment(
                            [
                                pos2(hdr_rect.left() + 4.0, ui.cursor().top()),
                                pos2(hdr_rect.right() - 4.0, ui.cursor().top()),
                            ],
                            Stroke::new(1.0, pal.divider),
                        );
                        ui.add_space(4.0);
                    }

                    for sg in preview_groups {
                        let (sg_r, sg_resp) =
                            ui.allocate_exact_size(Vec2::new(inner_w, 30.0), Sense::click());
                        let sg_resp = sg_resp.on_hover_cursor(CursorIcon::PointingHand);
                        let sg_hov = ctx.animate_bool_responsive(
                            sg_resp.id.with("comm_sg_hov"),
                            sg_resp.hovered(),
                        );
                        if sg_hov > 0.01 {
                            ui.painter().rect_filled(
                                sg_r,
                                CornerRadius::same(7),
                                lerp_color(Color32::TRANSPARENT, pal.bg_hover, sg_hov),
                            );
                        }
                        let ic_c = pos2(sg_r.left() + 14.0, sg_r.center().y);
                        if sg.kind == CommunitySubgroupKind::Announcement {
                            ui.painter().circle_filled(ic_c, 10.0, pal.accent_soft);
                            paint_megaphone_icon(ui.painter(), ic_c, 12.0, pal.accent_text);
                        } else {
                            ui.painter().circle_filled(ic_c, 10.0, pal.bg_elevated);
                            paint_ios_nav_icon(
                                ctx,
                                ui.painter(),
                                ic_c,
                                13.5,
                                pal.text_muted,
                                IosNavIcon::Communities,
                                false,
                            );
                        }

                        let sg_unread = cache
                            .chats
                            .get(&sg.jid)
                            .map(|c| c.unread_count)
                            .unwrap_or(0);
                        let sg_lbl = if sg_unread > 99 {
                            "99+".to_string()
                        } else {
                            sg_unread.to_string()
                        };
                        let sg_badge_w = if sg_unread > 0 && cache.prefs.show_unread_counts {
                            (sg_lbl.len() as f32 * 6.0 + 12.0).max(20.0)
                        } else {
                            0.0
                        };
                        let sg_txt_w = (sg_r.width() - 32.0 - sg_badge_w).max(40.0);
                        let sg_font = FontId::proportional(12.0);
                        let sg_title = if sg.kind == CommunitySubgroupKind::Announcement
                            && sg.subject.trim().is_empty()
                        {
                            "Announcements"
                        } else {
                            sg.subject.as_str()
                        };
                        let clipped_sg =
                            truncate_to_width(ui.painter(), sg_title, &sg_font, sg_txt_w);
                        let sg_g =
                            ui.painter()
                                .layout_no_wrap(clipped_sg, sg_font, pal.text_primary);
                        ui.painter().galley(
                            pos2(sg_r.left() + 30.0, sg_r.center().y - sg_g.size().y * 0.5),
                            sg_g,
                            pal.text_primary,
                        );
                        if sg_unread > 0 && cache.prefs.show_unread_counts {
                            let ub_w = (sg_badge_w - 3.0).max(18.0);
                            let ub = Rect::from_center_size(
                                pos2(sg_r.right() - ub_w * 0.5 - 2.0, sg_r.center().y),
                                Vec2::new(ub_w, 15.0),
                            );
                            ui.painter()
                                .rect_filled(ub, CornerRadius::same(7), pal.accent);
                            paint_ink_centered_text(
                                ui.painter(),
                                ub.center(),
                                sg_lbl,
                                FontId::proportional(9.5),
                                Color32::WHITE,
                            );
                        }
                        if sg_resp.clicked() {
                            action = CommunityUiAction::OpenSubgroupChat {
                                community_jid: Some(comm.jid.clone()),
                                chat_jid: sg.jid.clone(),
                                name: sg.subject.clone(),
                            };
                        }
                    }
                });
        }
    });

    action
}

#[allow(clippy::too_many_arguments)]
pub fn render_community_hub(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    pal: &WaPalette,
    cache: &UiCache,
    avatars: &mut AvatarCache,
    state: &mut CommunitiesViewState,
    cmd_tx: &UnboundedSender<UiCommand>,
    show_back: bool,
) -> CommunityUiAction {
    let mut action = CommunityUiAction::None;
    let avail_w = ui.available_width().max(260.0);

    let Some(comm_jid) = state.selected_community.clone() else {
        let avail = ui.available_rect_before_wrap();
        let mascot_style = cache.prefs.mascot_style;
        let icon_size = if mascot_style == MascotStyle::Off {
            64.0
        } else {
            132.0
        };
        let gap = 12.0;
        let msg = "Select a community to view announcements and groups";
        let font = FontId::proportional(14.0);
        let max_text_w = (avail.width() - 40.0).max(160.0);
        let raw_galley = ui
            .painter()
            .layout_no_wrap(msg.to_string(), font.clone(), pal.text_muted);
        let galley = if raw_galley.size().x > max_text_w {
            ui.painter()
                .layout(msg.to_string(), font, pal.text_muted, max_text_w)
        } else {
            raw_galley
        };
        let text_sz = galley.size();
        let block_h = icon_size + gap + text_sz.y;
        let top_y = (avail.center().y - block_h * 0.5).max(avail.top() + 16.0);
        let icon_rect = Rect::from_center_size(
            pos2(avail.center().x, top_y + icon_size * 0.5),
            Vec2::splat(icon_size),
        );
        let text_pos = pos2(
            (avail.center().x - text_sz.x * 0.5).round(),
            (icon_rect.bottom() + gap).round(),
        );
        let _ = ui.allocate_rect(avail, Sense::hover());
        if paint_interactive_mascot(
            ui,
            icon_rect,
            pal,
            mascot_style,
            CatPose::ChillLounge,
            ("wa_comm_empty_mascot", mascot_style),
            CatAnimOpts::default(),
        )
        .is_none()
        {
            ui.painter()
                .circle_filled(icon_rect.center(), 30.0, pal.accent_soft);
            paint_ios_nav_icon(
                ctx,
                ui.painter(),
                icon_rect.center(),
                32.0,
                pal.accent_text,
                IosNavIcon::Communities,
                false,
            );
        }
        ui.painter().galley(text_pos, galley, pal.text_muted);
        return action;
    };

    let Some(comm) = cache.communities.get(&comm_jid) else {
        ui.centered_and_justified(|ui| {
            ui.label(
                RichText::new("Community is no longer available.")
                    .size(14.0)
                    .color(pal.text_muted),
            );
        });
        return action;
    };

    // Header bar
    let pad_w = (avail_w - 32.0).max(200.0);
    egui::Frame::new()
        .fill(pal.bg_header)
        .inner_margin(egui::Margin::symmetric(16, 12))
        .show(ui, |ui| {
            ui.allocate_ui_with_layout(
                Vec2::new(pad_w, 48.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    if show_back {
                        let (bk_r, bk_resp) =
                            ui.allocate_exact_size(Vec2::splat(32.0), Sense::click());
                        paint_chevron_left(ui.painter(), bk_r.center(), 15.0, pal.text_primary);
                        if bk_resp
                            .on_hover_cursor(CursorIcon::PointingHand)
                            .clicked()
                        {
                            action = CommunityUiAction::BackToList;
                        }
                    }

                    let (av_r, _) = ui.allocate_exact_size(Vec2::splat(44.0), Sense::hover());
                    let mut av_ui = ui.new_child(UiBuilder::new().max_rect(av_r));
                    avatars.paint_avatar(
                        &mut av_ui,
                        ctx,
                        cmd_tx,
                        &comm.jid,
                        None,
                        &comm.name,
                        true,
                        44.0,
                    );

                    let text_max_w = (pad_w - if show_back { 226.0 } else { 184.0 }).max(80.0);
                    ui.vertical(|ui| {
                        ui.set_max_width(text_max_w);
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.add(
                            egui::Label::new(
                                RichText::new(&comm.name)
                                    .size(16.0)
                                    .strong()
                                    .color(pal.text_primary),
                            )
                            .truncate(),
                        );
                        let stats = if let Some(n) = comm.participant_count {
                            format!("Community - {} groups - {} members", comm.subgroups.len(), n)
                        } else {
                            format!("Community - {} groups", comm.subgroups.len())
                        };
                        ui.add(
                            egui::Label::new(RichText::new(stats).size(12.0).color(pal.text_muted))
                                .truncate(),
                        );
                    });

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if state.loading_subgroups.contains(&comm.jid) {
                            ui.spinner();
                        } else if pill_button(
                            ui,
                            "Refresh Groups",
                            pal.bg_surface,
                            pal.text_primary,
                            Stroke::new(1.0, pal.border_interactive),
                            9,
                            Vec2::new(112.0, 28.0),
                            true,
                        )
                        .clicked()
                        {
                            action = CommunityUiAction::RefreshSubgroups(comm.jid.clone());
                        }
                    });
                },
            );
        });

    ui.separator();

    let content_w = (avail_w - 36.0).clamp(240.0, 680.0);
    let side_pad = ((avail_w - content_w) * 0.5).max(16.0);
    egui::ScrollArea::vertical()
        .id_salt(("wa_comm_hub_scroll", &comm.jid))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                ui.add_space(side_pad);
                ui.allocate_ui_with_layout(
                    Vec2::new(content_w, 0.0),
                    Layout::top_down(Align::LEFT),
                    |ui| {
                        ui.spacing_mut().item_spacing.y = 12.0;

                        if let Some(desc) = &comm.description
                            && !desc.trim().is_empty()
                        {
                            egui::Frame::new()
                                .fill(pal.bg_elevated)
                                .stroke(Stroke::new(1.0, pal.divider))
                                .corner_radius(CornerRadius::same(12))
                                .inner_margin(egui::Margin::symmetric(12, 10))
                                .show(ui, |ui| {
                                    ui.set_width((content_w - 26.0).max(160.0));
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(desc)
                                                .size(12.5)
                                                .color(pal.text_primary),
                                        )
                                        .wrap(),
                                    );
                                });
                        }

                        let announcements: Vec<&CommunitySubgroupSummary> = comm
                            .subgroups
                            .iter()
                            .filter(|s| s.kind == CommunitySubgroupKind::Announcement)
                            .collect();
                        let joined: Vec<&CommunitySubgroupSummary> = comm
                            .subgroups
                            .iter()
                            .filter(|s| {
                                s.kind != CommunitySubgroupKind::Announcement && s.joined
                            })
                            .collect();
                        let joinable: Vec<&CommunitySubgroupSummary> = comm
                            .subgroups
                            .iter()
                            .filter(|s| {
                                s.kind != CommunitySubgroupKind::Announcement
                                    && !s.joined
                                    && !s.is_hidden
                            })
                            .collect();

                        if !announcements.is_empty() {
                            ui.label(
                                RichText::new("Announcements")
                                    .size(12.5)
                                    .strong()
                                    .color(pal.text_muted),
                            );
                            for sg in announcements {
                                render_hub_subgroup_card(
                                    ui,
                                    ctx,
                                    pal,
                                    cache,
                                    avatars,
                                    comm,
                                    sg,
                                    content_w,
                                    state.joining_subgroups.contains(&sg.jid),
                                    cmd_tx,
                                    &mut action,
                                );
                            }
                        }

                        ui.label(
                            RichText::new(format!("Groups you're in ({})", joined.len()))
                                .size(12.5)
                                .strong()
                                .color(pal.text_muted),
                        );
                        if joined.is_empty() {
                            ui.label(
                                RichText::new("You are not in any other subgroup yet.")
                                    .size(12.5)
                                    .color(pal.text_muted),
                            );
                        } else {
                            for sg in joined {
                                render_hub_subgroup_card(
                                    ui,
                                    ctx,
                                    pal,
                                    cache,
                                    avatars,
                                    comm,
                                    sg,
                                    content_w,
                                    state.joining_subgroups.contains(&sg.jid),
                                    cmd_tx,
                                    &mut action,
                                );
                            }
                        }

                        if !joinable.is_empty() || !comm.subgroups_loaded {
                            ui.label(
                                RichText::new(format!("Groups you can join ({})", joinable.len()))
                                    .size(12.5)
                                    .strong()
                                    .color(pal.text_muted),
                            );
                            if joinable.is_empty() && state.loading_subgroups.contains(&comm.jid) {
                                ui.label(
                                    RichText::new("Loading community groups...")
                                        .size(12.5)
                                        .color(pal.text_muted),
                                );
                            } else if joinable.is_empty() {
                                ui.label(
                                    RichText::new("No additional groups available to join.")
                                        .size(12.5)
                                        .color(pal.text_muted),
                                );
                            } else {
                                for sg in joinable {
                                    render_hub_subgroup_card(
                                        ui,
                                        ctx,
                                        pal,
                                        cache,
                                        avatars,
                                        comm,
                                        sg,
                                        content_w,
                                        state.joining_subgroups.contains(&sg.jid),
                                        cmd_tx,
                                        &mut action,
                                    );
                                }
                            }
                        }
                    },
                );
            });
            ui.add_space(18.0);
        });

    action
}

#[allow(clippy::too_many_arguments)]
fn render_hub_subgroup_card(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    pal: &WaPalette,
    cache: &UiCache,
    avatars: &mut AvatarCache,
    comm: &CommunitySummary,
    sg: &CommunitySubgroupSummary,
    content_w: f32,
    is_joining: bool,
    cmd_tx: &UnboundedSender<UiCommand>,
    out_action: &mut CommunityUiAction,
) {
    let can_open = sg.joined || sg.kind == CommunitySubgroupKind::Announcement;
    egui::Frame::new()
        .fill(pal.bg_surface)
        .stroke(Stroke::new(1.0, pal.divider))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            let row_w = (content_w - 26.0).max(160.0);
            let (row_r, row_resp) = ui.allocate_exact_size(
                Vec2::new(row_w, 44.0),
                if can_open { Sense::click() } else { Sense::hover() },
            );
            if can_open {
                let hov =
                    ctx.animate_bool_responsive(row_resp.id.with("hub_sg_hov"), row_resp.hovered());
                if hov > 0.01 {
                    ui.painter().rect_filled(
                        row_r.expand(4.0),
                        CornerRadius::same(10),
                        lerp_color(Color32::TRANSPARENT, pal.bg_hover, hov * 0.6),
                    );
                }
            }

            let av_r = Rect::from_center_size(
                pos2(row_r.left() + 20.0, row_r.center().y),
                Vec2::splat(38.0),
            );
            if sg.kind == CommunitySubgroupKind::Announcement {
                ui.painter()
                    .rect_filled(av_r, CornerRadius::same(12), pal.accent_soft);
                paint_megaphone_icon(ui.painter(), av_r.center(), 20.0, pal.accent_text);
            } else {
                let mut av_ui = ui.new_child(UiBuilder::new().max_rect(av_r));
                avatars.paint_avatar(
                    &mut av_ui,
                    ctx,
                    cmd_tx,
                    &sg.jid,
                    None,
                    &sg.subject,
                    true,
                    38.0,
                );
            }

            let right_reserve = if can_open { 78.0 } else { 86.0 };
            let text_left = av_r.right() + 12.0;
            let text_w = (row_r.right() - text_left - right_reserve).max(60.0);

            let chat_opt = cache.chats.get(&sg.jid);
            let title = if sg.kind == CommunitySubgroupKind::Announcement
                && (sg.subject.trim().is_empty() || sg.subject == "Group Chat")
            {
                "Announcements"
            } else {
                sg.subject.as_str()
            };
            let t_font = FontId::proportional(13.5);
            let t_clipped = truncate_to_width(ui.painter(), title, &t_font, text_w);
            let t_galley = ui
                .painter()
                .layout_no_wrap(t_clipped, t_font, pal.text_primary);
            ui.painter().galley(
                pos2(text_left, row_r.center().y - 9.0 - t_galley.size().y * 0.5),
                t_galley,
                pal.text_primary,
            );

            let sub_text = if let Some(ch) = chat_opt {
                if !ch.last_message.trim().is_empty() {
                    ch.last_message.clone()
                } else if let Some(cnt) = sg.participant_count {
                    format!("{cnt} members")
                } else {
                    "Tap to open group".to_string()
                }
            } else if let Some(cnt) = sg.participant_count {
                format!("{cnt} members")
            } else {
                "Tap Join to enter group".to_string()
            };
            let s_font = FontId::proportional(11.5);
            let s_clipped = truncate_to_width(ui.painter(), &sub_text, &s_font, text_w);
            let s_galley = ui.painter().layout_no_wrap(s_clipped, s_font, pal.text_muted);
            ui.painter().galley(
                pos2(text_left, row_r.center().y + 9.0 - s_galley.size().y * 0.5),
                s_galley,
                pal.text_muted,
            );

            if can_open {
                if let Some(ch) = chat_opt
                    && ch.unread_count > 0
                    && cache.prefs.show_unread_counts
                {
                    let br = Rect::from_center_size(
                        pos2(row_r.right() - 16.0, row_r.center().y),
                        Vec2::new(24.0, 18.0),
                    );
                    ui.painter().rect_filled(br, CornerRadius::same(9), pal.accent);
                    paint_ink_centered_text(
                        ui.painter(),
                        br.center(),
                        ch.unread_count.to_string(),
                        FontId::proportional(10.0),
                        Color32::WHITE,
                    );
                } else if let Some(ch) = chat_opt
                    && ch.last_timestamp > 0
                {
                    let ts_txt = format_timestamp(ch.last_timestamp);
                    let ts_g = ui.painter().layout_no_wrap(
                        ts_txt,
                        FontId::proportional(11.0),
                        pal.text_muted,
                    );
                    ui.painter().galley(
                        pos2(
                            row_r.right() - ts_g.size().x,
                            row_r.center().y - 9.0 - ts_g.size().y * 0.5,
                        ),
                        ts_g,
                        pal.text_muted,
                    );
                }
                if row_resp
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .clicked()
                {
                    *out_action = CommunityUiAction::OpenSubgroupChat {
                        community_jid: Some(comm.jid.clone()),
                        chat_jid: sg.jid.clone(),
                        name: title.to_string(),
                    };
                }
            } else {
                let join_r = Rect::from_center_size(
                    pos2(row_r.right() - 36.0, row_r.center().y),
                    Vec2::new(72.0, 28.0),
                );
                let mut join_ui = ui.new_child(UiBuilder::new().max_rect(join_r));
                if is_joining {
                    join_ui.centered_and_justified(|ui| {
                        ui.spinner();
                    });
                } else if pill_button(
                    &mut join_ui,
                    "Join",
                    pal.accent,
                    Color32::WHITE,
                    Stroke::NONE,
                    9,
                    Vec2::new(72.0, 28.0),
                    true,
                )
                .clicked()
                {
                    *out_action = CommunityUiAction::JoinSubgroup {
                        community_jid: comm.jid.clone(),
                        subgroup_jid: sg.jid.clone(),
                    };
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        ChatSummary, CommunitySubgroupKind, CommunitySubgroupSummary, CommunitySummary,
    };

    fn gather_texts(s: &egui::epaint::Shape, dst: &mut Vec<(String, Rect)>) {
        match s {
            egui::epaint::Shape::Vec(v) => {
                for x in v {
                    gather_texts(x, dst);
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

    #[test]
    fn communities_sidebar_and_hub_render_announcements_joined_and_joinable_subgroups() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let mut cache = UiCache::default();
        let comm_jid = "120363400000000001@g.us";
        let ann_jid = "120363400000000002@g.us";
        let joined_jid = "120363400000000003@g.us";
        let joinable_jid = "120363400000000004@g.us";

        cache.upsert_chat(ChatSummary {
            jid: ann_jid.to_string(),
            name: "Announcements".to_string(),
            is_group: true,
            last_message: "Jadwal UTS rilis".to_string(),
            last_timestamp: 2000,
            unread_count: 2,
            ..Default::default()
        });
        cache.upsert_chat(ChatSummary {
            jid: joined_jid.to_string(),
            name: "Angkatan 2025".to_string(),
            is_group: true,
            last_message: "Siap!".to_string(),
            last_timestamp: 1500,
            ..Default::default()
        });
        cache.apply_communities_sync(
            vec![CommunitySummary {
                jid: comm_jid.to_string(),
                name: "Dev Guild".to_string(),
                description: Some("Official community".to_string()),
                participant_count: Some(200),
                subgroups: Vec::new(),
                subgroups_loaded: false,
            }],
            vec![],
        );
        cache.apply_community_subgroups(
            comm_jid,
            vec![
                CommunitySubgroupSummary {
                    jid: ann_jid.to_string(),
                    subject: "Announcements".to_string(),
                    participant_count: Some(200),
                    kind: CommunitySubgroupKind::Announcement,
                    joined: true,
                    is_hidden: false,
                },
                CommunitySubgroupSummary {
                    jid: joined_jid.to_string(),
                    subject: "Angkatan 2025".to_string(),
                    participant_count: Some(90),
                    kind: CommunitySubgroupKind::Regular,
                    joined: true,
                    is_hidden: false,
                },
                CommunitySubgroupSummary {
                    jid: joinable_jid.to_string(),
                    subject: "Klub Riset AI".to_string(),
                    participant_count: Some(35),
                    kind: CommunitySubgroupKind::Regular,
                    joined: false,
                    is_hidden: false,
                },
            ],
            None,
            None,
        );

        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut state = CommunitiesViewState {
            selected_community: Some(comm_jid.to_string()),
            ..Default::default()
        };
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(920.0, 620.0));

        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                egui::Panel::left("test_comm_sb")
                    .resizable(false)
                    .exact_size(300.0)
                    .show(ui, |ui| {
                        let _ = render_communities_sidebar(
                            ui,
                            &c,
                            &pal,
                            &cache,
                            &mut avatars,
                            "",
                            Some(comm_jid),
                            false,
                            280.0,
                            560.0,
                            &cmd_tx,
                        );
                    });
                egui::CentralPanel::default().show(ui, |ui| {
                    let _ = render_community_hub(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &mut avatars,
                        &mut state,
                        &cmd_tx,
                        false,
                    );
                });
            },
        );
        out.textures_delta.clear();

        let mut texts = Vec::new();
        for clipped in &out.shapes {
            gather_texts(&clipped.shape, &mut texts);
        }
        assert!(texts.iter().any(|(t, _)| t == "Dev Guild"));
        assert!(texts.iter().any(|(t, _)| t == "Announcements"));
        assert!(texts.iter().any(|(t, _)| t == "Angkatan 2025"));
        assert!(texts.iter().any(|(t, _)| t == "Klub Riset AI"));
        assert!(texts.iter().any(|(t, _)| t == "Join"));

        let join_pos = texts
            .iter()
            .find(|(t, _)| t == "Join")
            .unwrap()
            .1
            .center();
        let mut click_act = CommunityUiAction::None;
        for pressed in [true, false] {
            let mut out_c = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events: vec![
                        egui::Event::PointerMoved(join_pos),
                        egui::Event::PointerButton {
                            pos: join_pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    egui::Panel::left("test_comm_sb")
                        .resizable(false)
                        .exact_size(300.0)
                        .show(ui, |ui| {
                            let _ = render_communities_sidebar(
                                ui,
                                &c,
                                &pal,
                                &cache,
                                &mut avatars,
                                "",
                                Some(comm_jid),
                                false,
                                280.0,
                                560.0,
                                &cmd_tx,
                            );
                        });
                    egui::CentralPanel::default().show(ui, |ui| {
                        click_act = render_community_hub(
                            ui,
                            &c,
                            &pal,
                            &cache,
                            &mut avatars,
                            &mut state,
                            &cmd_tx,
                            false,
                        );
                    });
                },
            );
            out_c.textures_delta.clear();
        }
        assert_eq!(
            click_act,
            CommunityUiAction::JoinSubgroup {
                community_jid: comm_jid.to_string(),
                subgroup_jid: joinable_jid.to_string(),
            }
        );
    }

    #[test]
    fn communities_sidebar_is_view_only_and_empty_hub_centers_mascot() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let cache = UiCache::default();
        let mut avatars = AvatarCache::new(std::env::temp_dir());
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut state = CommunitiesViewState::default();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(920.0, 620.0));
        let mut hub_rect = Rect::NOTHING;

        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                egui::Panel::left("test_comm_ro_sb")
                    .resizable(false)
                    .exact_size(300.0)
                    .show(ui, |ui| {
                        let _ = render_communities_sidebar(
                            ui,
                            &c,
                            &pal,
                            &cache,
                            &mut avatars,
                            "",
                            None,
                            false,
                            280.0,
                            560.0,
                            &cmd_tx,
                        );
                    });
                let resp = egui::CentralPanel::default().show(ui, |ui| {
                    let _ = render_community_hub(
                        ui,
                        &c,
                        &pal,
                        &cache,
                        &mut avatars,
                        &mut state,
                        &cmd_tx,
                        false,
                    );
                });
                hub_rect = resp.response.rect;
            },
        );
        out.textures_delta.clear();

        let mut texts = Vec::new();
        for clipped in &out.shapes {
            gather_texts(&clipped.shape, &mut texts);
        }
        assert!(
            !texts.iter().any(|(t, _)| t.contains("New Community") || t == "Sync"),
            "Communities sidebar must be view-only without New Community or Sync buttons"
        );
        let (_, msg_rect) = texts
            .iter()
            .find(|(t, _)| t == "Select a community to view announcements and groups")
            .expect("Empty hub prompt must render");
        assert!(
            (msg_rect.center().x - hub_rect.center().x).abs() <= 2.0,
            "Empty hub prompt must be horizontally centered ({} vs {})",
            msg_rect.center().x,
            hub_rect.center().x
        );
        assert!(
            msg_rect.center().y > hub_rect.center().y && msg_rect.bottom() < hub_rect.bottom(),
            "Mascot sits above text so empty block is vertically centered ({} inside {:?})",
            msg_rect.center().y,
            hub_rect
        );
    }
}

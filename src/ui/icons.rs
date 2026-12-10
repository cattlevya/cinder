use egui::epaint::PathShape;
use egui::{
    Color32, CornerRadius, CursorIcon, FontId, Mesh, Painter, Pos2, Rect, Sense, Stroke, Vec2, pos2,
};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IosNavIcon {
    Chats,
    Calls,
    Status,
    Communities,
    Settings,
}

impl IosNavIcon {
    fn png_bytes(self, filled: bool) -> &'static [u8] {
        match (self, filled) {
            (Self::Chats, false) => include_bytes!("../../assets/icons/ios_chats.png"),
            (Self::Chats, true) => include_bytes!("../../assets/icons/ios_chats_fill.png"),
            (Self::Calls, false) => include_bytes!("../../assets/icons/ios_calls.png"),
            (Self::Calls, true) => include_bytes!("../../assets/icons/ios_calls_fill.png"),
            (Self::Status, false) => include_bytes!("../../assets/icons/ios_status.png"),
            (Self::Status, true) => include_bytes!("../../assets/icons/ios_status_fill.png"),
            (Self::Communities, false) => {
                include_bytes!("../../assets/icons/ios_communities.png")
            }
            (Self::Communities, true) => {
                include_bytes!("../../assets/icons/ios_communities_fill.png")
            }
            (Self::Settings, false) => include_bytes!("../../assets/icons/ios_settings.png"),
            (Self::Settings, true) => include_bytes!("../../assets/icons/ios_settings_fill.png"),
        }
    }

    fn tex_name(self, filled: bool) -> &'static str {
        match (self, filled) {
            (Self::Chats, false) => "ios_nav_chats",
            (Self::Chats, true) => "ios_nav_chats_fill",
            (Self::Calls, false) => "ios_nav_calls",
            (Self::Calls, true) => "ios_nav_calls_fill",
            (Self::Status, false) => "ios_nav_status",
            (Self::Status, true) => "ios_nav_status_fill",
            (Self::Communities, false) => "ios_nav_communities",
            (Self::Communities, true) => "ios_nav_communities_fill",
            (Self::Settings, false) => "ios_nav_settings",
            (Self::Settings, true) => "ios_nav_settings_fill",
        }
    }
}

fn snapped_icon_rect(center: Pos2, target_px: u32, ppp: f32) -> Rect {
    let snapped_size = (target_px as f32) / ppp;
    let min_x = ((center.x - snapped_size * 0.5) * ppp).round() / ppp;
    let min_y = ((center.y - snapped_size * 0.5) * ppp).round() / ppp;
    Rect::from_min_size(pos2(min_x, min_y), Vec2::splat(snapped_size))
}

fn target_icon_px(size: f32, ppp: f32) -> u32 {
    (size * ppp).round().clamp(8.0, 192.0) as u32
}

fn load_cached_icon_texture_sized(
    ctx: &egui::Context,
    tex_name: &'static str,
    bytes: &'static [u8],
    target_px: u32,
) -> Option<egui::TextureHandle> {
    type TexCache = Mutex<HashMap<(egui::ViewportId, &'static str, u32), egui::TextureHandle>>;
    static CACHE: OnceLock<TexCache> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = (ctx.viewport_id(), tex_name, target_px);
    if let Ok(guard) = cache.lock()
        && let Some(handle) = guard.get(&key)
    {
        return Some(handle.clone());
    }
    let decoded = image::load_from_memory(bytes).ok()?;
    let rgba = decoded.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut alpha_buf = Vec::with_capacity((w * h) as usize);
    for px in rgba.pixels() {
        alpha_buf.push(px[3]);
    }
    let alpha_img = image::GrayImage::from_raw(w, h, alpha_buf)?;
    let resized = image::imageops::resize(
        &alpha_img,
        target_px,
        target_px,
        image::imageops::FilterType::Lanczos3,
    );
    let tw = resized.width() as usize;
    let th = resized.height() as usize;
    let src_alpha = resized.as_raw();
    let mut out_rgba = vec![255u8; tw * th * 4];
    for y in 0..th {
        for x in 0..tw {
            let idx = y * tw + x;
            let c = src_alpha[idx] as f32 / 255.0;
            // Mild 3x3 optical crispness + gentle stroke contrast lift without dark halos
            let sum_n = [
                src_alpha[y.saturating_sub(1) * tw + x] as f32,
                src_alpha[(y + 1).min(th - 1) * tw + x] as f32,
                src_alpha[y * tw + x.saturating_sub(1)] as f32,
                src_alpha[y * tw + (x + 1).min(tw - 1)] as f32,
            ]
            .into_iter()
            .sum::<f32>()
                / (4.0 * 255.0);
            let sharpened = (c + (c - sum_n) * 0.22).clamp(0.0, 1.0);
            let a = if sharpened > 0.0 && sharpened < 1.0 {
                sharpened.powf(0.88)
            } else {
                sharpened
            };
            out_rgba[idx * 4 + 3] = (a * 255.0).round() as u8;
        }
    }
    let color_img = egui::ColorImage::from_rgba_unmultiplied([tw, th], &out_rgba);
    let name = format!("{tex_name}@{target_px}");
    let handle = ctx.load_texture(name, color_img, egui::TextureOptions::LINEAR);
    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= 192 {
            guard.clear();
        }
        guard.insert(key, handle.clone());
    }
    Some(handle)
}

fn ios_nav_icon_texture(
    ctx: &egui::Context,
    icon: IosNavIcon,
    filled: bool,
    target_px: u32,
) -> Option<egui::TextureHandle> {
    load_cached_icon_texture_sized(ctx, icon.tex_name(filled), icon.png_bytes(filled), target_px)
}

/// Paints an authentic iOS SF Symbol / Framework7 nav icon tinted with `color`.
pub fn paint_ios_nav_icon(
    ctx: &egui::Context,
    painter: &Painter,
    center: Pos2,
    size: f32,
    color: Color32,
    icon: IosNavIcon,
    filled: bool,
) {
    let ppp = painter.pixels_per_point();
    let target_px = target_icon_px(size, ppp);
    if let Some(tex) = ios_nav_icon_texture(ctx, icon, filled, target_px) {
        let rect = snapped_icon_rect(center, target_px, ppp);
        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        painter.image(tex.id(), rect, uv, color);
        return;
    }
    match icon {
        IosNavIcon::Chats => paint_chat_bubble_icon(painter, center, size, color, filled),
        IosNavIcon::Calls => paint_phone_icon_styled(painter, center, size, color, filled),
        IosNavIcon::Status => {
            paint_status_ring_icon_styled(painter, center, size, color, false, filled)
        }
        IosNavIcon::Communities => paint_communities_icon(painter, center, size, color, filled),
        IosNavIcon::Settings => paint_gear_icon_styled(painter, center, size, color, filled),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IosActionIcon {
    Video,
    Phone,
    Search,
    Pin,
    Info,
}

impl IosActionIcon {
    fn png_bytes(self, filled: bool) -> &'static [u8] {
        match (self, filled) {
            (Self::Video, false) => include_bytes!("../../assets/icons/ios_video.png"),
            (Self::Video, true) => include_bytes!("../../assets/icons/ios_video_fill.png"),
            (Self::Phone, false) => include_bytes!("../../assets/icons/ios_calls.png"),
            (Self::Phone, true) => include_bytes!("../../assets/icons/ios_calls_fill.png"),
            (Self::Search, _) => include_bytes!("../../assets/icons/ios_search.png"),
            (Self::Pin, false) => include_bytes!("../../assets/icons/ios_pin.png"),
            (Self::Pin, true) => include_bytes!("../../assets/icons/ios_pin_fill.png"),
            (Self::Info, false) => include_bytes!("../../assets/icons/ios_info.png"),
            (Self::Info, true) => include_bytes!("../../assets/icons/ios_info_fill.png"),
        }
    }

    fn tex_name(self, filled: bool) -> &'static str {
        match (self, filled) {
            (Self::Video, false) => "ios_act_video",
            (Self::Video, true) => "ios_act_video_fill",
            (Self::Phone, false) => "ios_act_phone",
            (Self::Phone, true) => "ios_act_phone_fill",
            (Self::Search, _) => "ios_act_search",
            (Self::Pin, false) => "ios_act_pin",
            (Self::Pin, true) => "ios_act_pin_fill",
            (Self::Info, false) => "ios_act_info",
            (Self::Info, true) => "ios_act_info_fill",
        }
    }
}

fn ios_action_icon_texture(
    ctx: &egui::Context,
    icon: IosActionIcon,
    filled: bool,
    target_px: u32,
) -> Option<egui::TextureHandle> {
    load_cached_icon_texture_sized(ctx, icon.tex_name(filled), icon.png_bytes(filled), target_px)
}

/// Paints an authentic iOS SF Symbol / Framework7 header or action icon tinted with `color`.
pub fn paint_ios_action_icon(
    ctx: &egui::Context,
    painter: &Painter,
    center: Pos2,
    size: f32,
    color: Color32,
    icon: IosActionIcon,
    filled: bool,
) {
    let ppp = painter.pixels_per_point();
    let target_px = target_icon_px(size, ppp);
    if let Some(tex) = ios_action_icon_texture(ctx, icon, filled, target_px) {
        let rect = snapped_icon_rect(center, target_px, ppp);
        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        painter.image(tex.id(), rect, uv, color);
        return;
    }
    match icon {
        IosActionIcon::Video => paint_video_camera_icon(painter, center, size, color, false),
        IosActionIcon::Phone => paint_phone_icon_styled(painter, center, size, color, filled),
        IosActionIcon::Search => paint_search_icon(painter, center, size, color),
        IosActionIcon::Pin => paint_pin_icon(painter, center, size, color, filled),
        IosActionIcon::Info => paint_info_icon(painter, center, size, color),
    }
}

/// Collapses newlines and truncates to `max_chars` with clean `...` (no dangling space before `...`).
pub fn truncate_chars_ellipsis(text: &str, max_chars: usize) -> String {
    let clean = text.replace(['\r', '\n'], " ");
    let trimmed = clean.trim();
    let total = trimmed.chars().count();
    if total <= max_chars || max_chars <= 3 {
        return trimmed.to_string();
    }
    let keep = max_chars.saturating_sub(3).max(1);
    let prefix: String = trimmed.chars().take(keep).collect();
    let prefix = prefix.trim_end();
    format!("{prefix}...")
}

/// Truncates `text` to fit within `max_width` pixels using `font`, appending `...` when clipped.
pub fn truncate_to_width(
    painter: &Painter,
    text: &str,
    font: &FontId,
    max_width: f32,
) -> String {
    let clean = text.replace(['\r', '\n'], " ");
    let trimmed = clean.trim();
    if trimmed.is_empty() || max_width <= 8.0 {
        return trimmed.to_string();
    }
    let full_w = painter
        .layout_no_wrap(trimmed.to_string(), font.clone(), Color32::WHITE)
        .size()
        .x;
    if full_w <= max_width {
        return trimmed.to_string();
    }
    let chars: Vec<char> = trimmed.chars().collect();
    let mut lo = 1usize;
    let mut hi = chars.len();
    let mut best = 1usize;
    while lo <= hi {
        let mid = lo + (hi - lo) / 2;
        let prefix: String = chars[..mid].iter().collect();
        let cand = format!("{}...", prefix.trim_end());
        let w = painter
            .layout_no_wrap(cand, font.clone(), Color32::WHITE)
            .size()
            .x;
        if w <= max_width {
            best = mid;
            lo = mid + 1;
        } else {
            if mid == 0 {
                break;
            }
            hi = mid - 1;
        }
    }
    let prefix: String = chars[..best].iter().collect();
    format!("{}...", prefix.trim_end())
}

/// Loads and caches the cute skull + telephone brand emblem once per `egui::Context`.
pub fn brand_icon_texture(ctx: &egui::Context) -> egui::TextureHandle {
    let key = ctx.viewport_id().0.with("wa_brand_skull_tex");
    if let Some(tex) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(key)) {
        return tex;
    }
    let tex = ctx.load_texture(
        "wa_brand_skull",
        crate::tray::app_icon_color_image(128),
        egui::TextureOptions::LINEAR,
    );
    ctx.data_mut(|d| d.insert_temp(key, tex.clone()));
    tex
}

/// Loads and caches the borderless skull + telephone emblem (light or dark variant) once per `egui::Context`.
pub fn brand_icon_borderless_texture(ctx: &egui::Context, dark_mode: bool) -> egui::TextureHandle {
    let name = if dark_mode {
        "wa_brand_skull_noborder_dark"
    } else {
        "wa_brand_skull_noborder_light"
    };
    let key = ctx.viewport_id().0.with(name);
    if let Some(tex) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(key)) {
        return tex;
    }
    let tex = ctx.load_texture(
        name,
        crate::tray::app_icon_borderless_color_image(160, dark_mode),
        egui::TextureOptions::LINEAR,
    );
    ctx.data_mut(|d| d.insert_temp(key, tex.clone()));
    tex
}

/// Centers text by its actual ink `mesh_bounds` rather than asymmetric font line box.
pub fn paint_ink_centered_text(
    painter: &Painter,
    center: Pos2,
    text: impl Into<String>,
    font: FontId,
    color: Color32,
) {
    let galley = painter.layout_no_wrap(text.into(), font, color);
    paint_ink_centered_galley(painter, center, galley, color);
}

fn paint_ink_centered_galley(
    painter: &Painter,
    center: Pos2,
    galley: std::sync::Arc<egui::Galley>,
    color: Color32,
) {
    let ink = if galley.mesh_bounds.is_finite()
        && galley.mesh_bounds.width() > 0.0
        && galley.mesh_bounds.height() > 0.0
    {
        galley.mesh_bounds
    } else {
        galley.rect
    };
    let pos = pos2(center.x - ink.center().x, center.y - ink.center().y);
    painter.galley(pos, galley, color);
}

pub fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    if t <= 0.001 {
        return a;
    }
    if t >= 0.999 {
        return b;
    }
    if a.a() == 0 {
        return Color32::from_rgba_unmultiplied(
            b.r(),
            b.g(),
            b.b(),
            ((b.a() as f32) * t).round() as u8,
        );
    }
    if b.a() == 0 {
        return Color32::from_rgba_unmultiplied(
            a.r(),
            a.g(),
            a.b(),
            ((a.a() as f32) * (1.0 - t)).round() as u8,
        );
    }
    let mix = |x: u8, y: u8| -> u8 { ((x as f32) + ((y as f32) - (x as f32)) * t).round() as u8 };
    Color32::from_rgba_unmultiplied(
        mix(a.r(), b.r()),
        mix(a.g(), b.g()),
        mix(a.b(), b.b()),
        mix(a.a(), b.a()),
    )
}

fn paint_pill_surface(
    ui: &egui::Ui,
    rect: Rect,
    fill: Color32,
    stroke: Stroke,
    corner_radius: u8,
    enabled: bool,
    resp: &egui::Response,
) {
    let hover_bg = if fill.r() > 230 && fill.g() > 230 && fill.b() > 225 {
        Color32::from_rgb(0xE3, 0xDF, 0xD7)
    } else if fill.r() < 60 && fill.g() < 60 && fill.b() < 65 {
        Color32::from_rgb(0x30, 0x2F, 0x2D)
    } else {
        fill.linear_multiply(0.92)
    };
    let press_bg = fill.linear_multiply(0.88);
    let hov_t = ui
        .ctx()
        .animate_bool_responsive(resp.id.with("hov"), enabled && resp.hovered());
    let prs_t = ui.ctx().animate_bool_responsive(
        resp.id.with("prs"),
        enabled && resp.is_pointer_button_down_on(),
    );
    let bg = lerp_color(lerp_color(fill, hover_bg, hov_t), press_bg, prs_t);

    ui.painter()
        .rect_filled(rect, CornerRadius::same(corner_radius), bg);
    let active_stroke = if enabled && resp.has_focus() {
        let focus_col = if ui.visuals().dark_mode {
            Color32::from_rgb(0xF0, 0xED, 0xE6)
        } else {
            Color32::from_rgb(0x1C, 0x1C, 0x1F)
        };
        Stroke::new(2.0, focus_col)
    } else if enabled && stroke.width > 0.0 {
        let w = (stroke.width + 0.5 * hov_t).min(1.5);
        Stroke::new(w, stroke.color)
    } else {
        stroke
    };
    if active_stroke.width > 0.0 {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(corner_radius),
            active_stroke,
            egui::StrokeKind::Inside,
        );
    }
}

/// Custom pill/rounded button with guaranteed optical text centering, visible focus ring, and consistent height.
#[allow(clippy::too_many_arguments)]
pub fn pill_button(
    ui: &mut egui::Ui,
    label: &str,
    fill: Color32,
    text_color: Color32,
    stroke: Stroke,
    corner_radius: u8,
    min_size: Vec2,
    enabled: bool,
) -> egui::Response {
    let font = FontId::proportional(12.5);
    let max_w = ui.available_width().max(min_size.x);
    let max_text_w = (max_w - 24.0).max(16.0);
    let fitted = truncate_to_width(ui.painter(), label, &font, max_text_w);
    let galley = ui.painter().layout_no_wrap(fitted, font, text_color);
    let width = (galley.size().x + 24.0).max(min_size.x).min(max_w);
    let height = min_size.y.max(28.0);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(width, height), sense);
    resp = resp.on_hover_cursor(if enabled {
        CursorIcon::PointingHand
    } else {
        CursorIcon::NotAllowed
    });
    paint_pill_surface(ui, rect, fill, stroke, corner_radius, enabled, &resp);
    paint_ink_centered_galley(ui.painter(), rect.center(), galley, text_color);
    resp
}

/// Compact pill button (`11.5`pt) with optical ink centering for dense badges and inline actions.
pub fn small_pill_button(
    ui: &mut egui::Ui,
    label: &str,
    fill: Color32,
    text_color: Color32,
    stroke: Stroke,
    corner_radius: u8,
    min_size: Vec2,
) -> egui::Response {
    let font = FontId::proportional(11.5);
    let max_w = ui.available_width().max(min_size.x);
    let max_text_w = (max_w - 18.0).max(14.0);
    let fitted = truncate_to_width(ui.painter(), label, &font, max_text_w);
    let galley = ui.painter().layout_no_wrap(fitted, font, text_color);
    let width = (galley.size().x + 18.0).max(min_size.x).min(max_w);
    let height = min_size.y.max(22.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    paint_pill_surface(ui, rect, fill, stroke, corner_radius, true, &resp);
    paint_ink_centered_galley(ui.painter(), rect.center(), galley, text_color);
    resp
}

/// Fixed-size pill button (`12.5`pt) with single-line truncation and optical ink centering.
#[allow(clippy::too_many_arguments)]
pub fn wide_pill_button(
    ui: &mut egui::Ui,
    label: &str,
    fill: Color32,
    text_color: Color32,
    stroke: Stroke,
    corner_radius: u8,
    size: Vec2,
    enabled: bool,
) -> egui::Response {
    let alloc_sz = Vec2::new(size.x.max(40.0), size.y.max(26.0));
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, mut resp) = ui.allocate_exact_size(alloc_sz, sense);
    resp = resp.on_hover_cursor(if enabled {
        CursorIcon::PointingHand
    } else {
        CursorIcon::NotAllowed
    });
    paint_pill_surface(ui, rect, fill, stroke, corner_radius, enabled, &resp);

    let mut job = egui::text::LayoutJob::default();
    job.append(
        label,
        0.0,
        egui::TextFormat {
            font_id: FontId::proportional(12.5),
            color: text_color,
            ..Default::default()
        },
    );
    job.wrap = egui::text::TextWrapping {
        max_width: (rect.width() - 16.0).max(20.0),
        max_rows: 1,
        break_anywhere: true,
        ..Default::default()
    };
    let galley = ui.painter().layout_job(job);
    let ink = if galley.mesh_bounds.is_finite()
        && galley.mesh_bounds.width() > 0.0
        && galley.mesh_bounds.height() > 0.0
    {
        galley.mesh_bounds
    } else {
        galley.rect
    };
    let c = rect.center();
    let pos = pos2(c.x - ink.center().x, c.y - ink.center().y);
    let clip = rect.shrink2(Vec2::new(6.0, 2.0)).intersect(ui.clip_rect());
    ui.painter().with_clip_rect(clip).galley(pos, galley, text_color);
    resp
}

// Supersampled 4x4 analytical SDF HiDPI icon engine.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum HdIcon {
    Search,
    Compose,
    Plus,
    WaSend,
    SendArrow,
    ChevronLeft,
    ChevronRight,
    ChevronUp,
    ChevronDown,
    Pin { filled: bool },
    Gear { filled: bool },
    Sticker,
    Play,
    Pause,
    Volume { muted: bool },
    Download,
    Photo,
    ReceiptTick { double: bool },
    Close,
    Info,
    Star { filled: bool },
    Bell { slashed: bool },
    Lock,
    Eye { slashed: bool },
    ViewOnceRing { opened: bool },
    UserCircle,
    Sync,
    Sliders,
    Phone { filled: bool },
    PhoneHangup,
    Mic { muted: bool },
    Forward { many_times: bool },
    CallDirection { outgoing: bool },
    StatusRing { has_unviewed: bool, active: bool },
    VideoCamera { muted: bool },
    Camera,
    ChatBubble { filled: bool },
    Communities { filled: bool },
    Megaphone,
    Minus,
    ExternalOpen,
}

#[inline]
fn sdf_len(x: f32, y: f32) -> f32 {
    (x * x + y * y).sqrt()
}

#[inline]
fn sd_circle(p: (f32, f32), c: (f32, f32), r: f32) -> f32 {
    sdf_len(p.0 - c.0, p.1 - c.1) - r
}

#[inline]
fn sd_segment(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let pax = p.0 - a.0;
    let pay = p.1 - a.1;
    let bax = b.0 - a.0;
    let bay = b.1 - a.1;
    let denom = bax * bax + bay * bay;
    let h = if denom > 1e-8 {
        ((pax * bax + pay * bay) / denom).clamp(0.0, 1.0)
    } else {
        0.0
    };
    sdf_len(pax - bax * h, pay - bay * h)
}

#[inline]
fn sd_rounded_box(p: (f32, f32), c: (f32, f32), b: (f32, f32), r: f32) -> f32 {
    let qx = (p.0 - c.0).abs() - b.0 + r;
    let qy = (p.1 - c.1).abs() - b.1 + r;
    sdf_len(qx.max(0.0), qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

#[inline]
fn sd_triangle(p: (f32, f32), p0: (f32, f32), p1: (f32, f32), p2: (f32, f32)) -> f32 {
    let e0 = (p1.0 - p0.0, p1.1 - p0.1);
    let e1 = (p2.0 - p1.0, p2.1 - p1.1);
    let e2 = (p0.0 - p2.0, p0.1 - p2.1);
    let v0 = (p.0 - p0.0, p.1 - p0.1);
    let v1 = (p.0 - p1.0, p.1 - p1.1);
    let v2 = (p.0 - p2.0, p.1 - p2.1);
    let clamp_proj = |v: (f32, f32), e: (f32, f32)| -> (f32, f32) {
        let d = (e.0 * e.0 + e.1 * e.1).max(1e-8);
        let t = ((v.0 * e.0 + v.1 * e.1) / d).clamp(0.0, 1.0);
        (v.0 - e.0 * t, v.1 - e.1 * t)
    };
    let pq0 = clamp_proj(v0, e0);
    let pq1 = clamp_proj(v1, e1);
    let pq2 = clamp_proj(v2, e2);
    let s = (e0.0 * e2.1 - e0.1 * e2.0).signum();
    let d0 = (pq0.0 * pq0.0 + pq0.1 * pq0.1, s * (v0.0 * e0.1 - v0.1 * e0.0));
    let d1 = (pq1.0 * pq1.0 + pq1.1 * pq1.1, s * (v1.0 * e1.1 - v1.1 * e1.0));
    let d2 = (pq2.0 * pq2.0 + pq2.1 * pq2.1, s * (v2.0 * e2.1 - v2.1 * e2.0));
    let min_sq = d0.0.min(d1.0).min(d2.0);
    let min_side = d0.1.min(d1.1).min(d2.1);
    -min_sq.sqrt() * min_side.signum()
}

#[inline]
fn sd_arc(p: (f32, f32), c: (f32, f32), r: f32, start_rad: f32, end_rad: f32) -> f32 {
    let mid = 0.5 * (start_rad + end_rad);
    let ap = 0.5 * (end_rad - start_rad).abs();
    let (sm, cm) = mid.sin_cos();
    let (sa, ca) = ap.sin_cos();
    let dx = p.0 - c.0;
    let dy = p.1 - c.1;
    // Rotate by -mid so arc symmetry axis lies along +X
    let rx = dx * cm + dy * sm;
    let ry = (-dx * sm + dy * cm).abs();
    if ca * ry > sa * rx {
        sdf_len(rx - r * ca, ry - r * sa)
    } else {
        (sdf_len(rx, ry) - r).abs()
    }
}

#[inline]
fn sd_polyline(p: (f32, f32), pts: &[(f32, f32)], closed: bool) -> f32 {
    let mut d = f32::INFINITY;
    for w in pts.windows(2) {
        d = d.min(sd_segment(p, w[0], w[1]));
    }
    if closed && pts.len() >= 2 {
        d = d.min(sd_segment(p, *pts.last().unwrap(), pts[0]));
    }
    d
}

#[inline]
fn sd_closed_polygon(p: (f32, f32), pts: &[(f32, f32)]) -> f32 {
    let n = pts.len();
    if n < 3 {
        return f32::INFINITY;
    }
    let mut d = sd_segment(p, pts[n - 1], pts[0]);
    d = d * d;
    let mut s = 1.0_f32;
    let mut j = n - 1;
    for i in 0..n {
        let vi = pts[i];
        let vj = pts[j];
        let e = (vj.0 - vi.0, vj.1 - vi.1);
        let w = (p.0 - vi.0, p.1 - vi.1);
        let ed = (e.0 * e.0 + e.1 * e.1).max(1e-8);
        let t = ((w.0 * e.0 + w.1 * e.1) / ed).clamp(0.0, 1.0);
        let bx = w.0 - e.0 * t;
        let by = w.1 - e.1 * t;
        d = d.min(bx * bx + by * by);
        let c0 = p.1 >= vi.1;
        let c1 = p.1 < vj.1;
        let c2 = e.0 * w.1 > e.1 * w.0;
        if (c0 && c1 && c2) || (!c0 && !c1 && !c2) {
            s = -s;
        }
        j = i;
    }
    s * d.sqrt()
}

#[inline]
fn sd_quad_bezier_pts<const N: usize>(a: (f32, f32), c: (f32, f32), b: (f32, f32)) -> [(f32, f32); N] {
    let mut out = [(0.0, 0.0); N];
    let denom = (N - 1).max(1) as f32;
    for (i, slot) in out.iter_mut().enumerate() {
        let t = i as f32 / denom;
        let u = 1.0 - t;
        *slot = (
            u * u * a.0 + 2.0 * u * t * c.0 + t * t * b.0,
            u * u * a.1 + 2.0 * u * t * c.1 + t * t * b.1,
        );
    }
    out
}

#[inline]
fn op_stroke(d: f32, hw: f32) -> f32 {
    d.abs() - hw
}

#[inline]
fn op_union(a: f32, b: f32) -> f32 {
    a.min(b)
}

#[inline]
fn op_subtract(a: f32, b: f32) -> f32 {
    a.max(-b)
}

#[inline]
fn op_intersect(a: f32, b: f32) -> f32 {
    a.max(b)
}

#[inline]
fn sd_slashed(base: f32, p: (f32, f32), a: (f32, f32), b: (f32, f32), hw: f32) -> f32 {
    let slash_core = sd_segment(p, a, b);
    let halo = slash_core - hw * 2.25;
    let slash = slash_core - hw * 1.08;
    op_union(op_subtract(base, halo), slash)
}

#[inline]
fn eval_gear_sdf(p: (f32, f32), hw: f32, filled: bool) -> f32 {
    let r = sdf_len(p.0, p.1);
    let theta = p.1.atan2(p.0);
    let wave = ((theta + std::f32::consts::FRAC_PI_2) * 6.0).cos();
    let norm = 1.45_f32.tanh();
    let outer_r = 0.65 + 0.17 * ((wave * 1.45).tanh() / norm);
    // Gradient scale prevents thin tooth flanks
    let d_outer = (r - outer_r) * 0.74;
    let d_hole = sd_circle(p, (0.0, 0.0), 0.30);
    if filled {
        op_subtract(d_outer, d_hole - hw * 0.25)
    } else {
        op_union(op_stroke(d_outer, hw), op_stroke(d_hole, hw))
    }
}

#[inline]
fn eval_pin_sdf(p: (f32, f32), hw: f32, filled: bool) -> f32 {
    // Rotate into pin local axes: +u points up-right, +v down-right
    let cos45 = std::f32::consts::FRAC_1_SQRT_2;
    let u = (p.0 - p.1) * cos45;
    let v = (p.0 + p.1) * cos45;
    let lp = (u, v);
    let poly: [(f32, f32); 10] = [
        (0.68, -0.37),
        (0.68, 0.37),
        (0.52, 0.37),
        (0.49, 0.23),
        (0.02, 0.21),
        (-0.20, 0.51),
        (-0.20, -0.51),
        (0.02, -0.21),
        (0.49, -0.23),
        (0.52, -0.37),
    ];
    let body = if filled {
        sd_closed_polygon(lp, &poly) - 0.025
    } else {
        op_stroke(sd_closed_polygon(lp, &poly), hw)
    };
    let needle = sd_segment(lp, (-0.20, 0.0), (-0.82, 0.0)) - hw * 0.95;
    op_union(body, needle)
}

#[inline]
fn eval_phone_sdf(p: (f32, f32), hw: f32, filled: bool) -> f32 {
    let cos45 = std::f32::consts::FRAC_1_SQRT_2;
    let along = (p.0 + p.1) * cos45;
    let v = (p.1 - p.0) * cos45;
    // Arch curve along [-0.58, 0.58] in rotated coordinates
    let samples = 11usize;
    let mut spine = [(0.0, 0.0); 11];
    for (i, slot) in spine.iter_mut().enumerate() {
        let u = (i as f32 / (samples - 1) as f32) * 2.0 - 1.0;
        let ax = 0.62 * u;
        let av = 0.26 - 0.44 * u * u;
        *slot = (ax, av);
    }
    let d_spine = sd_polyline((along, v), &spine, false);
    let ear = sd_rounded_box((along, v), (-0.58, -0.10), (0.14, 0.21), 0.11);
    let mouth = sd_rounded_box((along, v), (0.58, -0.10), (0.14, 0.21), 0.11);
    let solid = op_union(d_spine - 0.125, op_union(ear, mouth));
    if filled {
        solid
    } else {
        op_stroke(solid + 0.01, hw)
    }
}

#[inline]
fn eval_sticker_sdf(p: (f32, f32), hw: f32) -> f32 {
    let box_d = sd_rounded_box(p, (0.0, 0.0), (0.74, 0.74), 0.30);
    // Clip off bottom-right triangle beyond diagonal x + y > 0.78 (rotated peel cut)
    let cut_half = (p.0 + p.1 - 0.78) * std::f32::consts::FRAC_1_SQRT_2;
    let bowed = cut_half - 0.08 * (1.0 - ((p.0 - p.1).abs() * 1.4).min(1.0));
    let outer_shape = op_intersect(box_d, bowed);
    let outer_stroke = op_stroke(outer_shape, hw);
    // Inner folded flap crease
    let fold_pts: [(f32, f32); 5] = [
        (0.73, 0.07),
        (0.30, 0.07),
        (0.11, 0.13),
        (0.07, 0.32),
        (0.07, 0.73),
    ];
    let fold_stroke = sd_polyline(p, &fold_pts, false) - hw;
    op_union(outer_stroke, fold_stroke)
}

#[inline]
fn eval_chat_bubble_sdf(p: (f32, f32), hw: f32, filled: bool) -> f32 {
    let fc = (-0.12, 0.08);
    let fbox = sd_rounded_box(p, fc, (0.64, 0.50), 0.26);
    let tail = sd_triangle(p, (-0.74, 0.32), (-0.78, 0.74), (-0.36, 0.56)) - 0.03;
    let front_solid = op_union(fbox, tail);
    let front = if filled {
        front_solid
    } else {
        op_stroke(front_solid, hw)
    };
    // Back peeking bubble top-right with crisp knockout gap
    let bc = (0.16, -0.18);
    let bbox = sd_rounded_box(p, bc, (0.58, 0.44), 0.22);
    let btail = sd_triangle(p, (0.72, 0.04), (0.78, 0.36), (0.44, 0.24)) - 0.025;
    let back_raw = op_stroke(op_union(bbox, btail), hw);
    let gap = front_solid - hw * 2.15;
    let back_clipped = op_subtract(back_raw, gap);
    op_union(front, back_clipped)
}

#[inline]
fn eval_communities_sdf(p: (f32, f32), hw: f32, filled: bool) -> f32 {
    let c_head = sd_circle(p, (0.0, -0.34), 0.21);
    let c_torso_raw = op_intersect(
        sd_rounded_box(p, (0.0, 0.30), (0.37, 0.30), 0.16),
        sd_circle(p, (0.0, 0.48), 0.50),
    );
    let c_torso = sd_rounded_box(p, (0.0, 0.25), (0.35, 0.28), 0.18).min(c_torso_raw);
    let c_solid = op_union(c_head, c_torso);
    let center_fig = if filled {
        c_solid
    } else {
        op_union(op_stroke(c_head, hw), op_stroke(c_torso, hw))
    };

    let side_halo = c_solid - hw * 2.1;
    let sx = p.0.abs();
    let sp = (sx, p.1);
    let s_head = sd_circle(sp, (0.52, -0.22), 0.165);
    let s_torso = sd_rounded_box(sp, (0.50, 0.24), (0.28, 0.21), 0.14);
    let side_fig = if filled {
        op_union(s_head, s_torso)
    } else {
        op_union(op_stroke(s_head, hw), op_stroke(s_torso, hw))
    };
    op_union(center_fig, op_subtract(side_fig, side_halo))
}

impl HdIcon {
    fn eval(self, p: (f32, f32), px_unit: f32) -> f32 {
        let hw = 0.092_f32.max(0.68 * px_unit);
        let bold_hw = 0.118_f32.max(0.82 * px_unit);
        match self {
            HdIcon::Search => {
                let c = (-0.15, -0.15);
                let ring = op_stroke(sd_circle(p, c, 0.50), bold_hw * 0.92);
                let cos45 = std::f32::consts::FRAC_1_SQRT_2;
                let r_start = 0.50 + bold_hw * 0.45;
                let handle = sd_segment(
                    p,
                    (c.0 + r_start * cos45, c.1 + r_start * cos45),
                    (0.72, 0.72),
                ) - bold_hw * 0.92;
                op_union(ring, handle)
            }
            HdIcon::Compose => {
                let pen_a = (-0.10, 0.10);
                let pen_b = (0.72, -0.72);
                let box_d = sd_rounded_box(p, (-0.06, 0.06), (0.64, 0.64), 0.20);
                let cut_tr = sd_rounded_box(p, (0.44, -0.44), (0.42, 0.42), 0.05);
                let frame = op_stroke(box_d, hw).max(-cut_tr);
                let shaft = sd_segment(p, (0.04, -0.04), pen_b) - hw * 1.02;
                let nib = sd_triangle(p, (-0.16, 0.16), (-0.02, -0.14), (0.14, 0.02)) - 0.02;
                let pen = op_union(shaft, nib).min(sd_circle(p, pen_a, 0.01));
                op_union(frame, pen)
            }
            HdIcon::Plus => {
                let p_hw = 0.108_f32.max(0.80 * px_unit);
                let h = sd_segment(p, (-0.64, 0.0), (0.64, 0.0)) - p_hw;
                let v = sd_segment(p, (0.0, -0.64), (0.0, 0.64)) - p_hw;
                op_union(h, v)
            }
            HdIcon::WaSend => {
                let wing_top = sd_closed_polygon(
                    p,
                    &[(-0.70, -0.70), (0.82, 0.0), (0.18, 0.0), (-0.48, -0.08)],
                );
                let wing_bot = sd_closed_polygon(
                    p,
                    &[(-0.48, 0.08), (0.18, 0.0), (0.82, 0.0), (-0.70, 0.70)],
                );
                op_union(wing_top, wing_bot) - 0.025
            }
            HdIcon::SendArrow => {
                let aw = 0.132_f32.max(0.85 * px_unit);
                let stem = sd_segment(p, (0.0, -0.58), (0.0, 0.60)) - aw;
                let w_l = sd_segment(p, (-0.48, -0.10), (0.0, -0.58)) - aw;
                let w_r = sd_segment(p, (0.48, -0.10), (0.0, -0.58)) - aw;
                op_union(stem, op_union(w_l, w_r))
            }
            HdIcon::ChevronLeft => {
                let cw = 0.125_f32.max(0.78 * px_unit);
                let s1 = sd_segment(p, (0.28, -0.58), (-0.28, 0.0)) - cw;
                let s2 = sd_segment(p, (-0.28, 0.0), (0.28, 0.58)) - cw;
                op_union(s1, s2)
            }
            HdIcon::ChevronRight => {
                let cw = 0.125_f32.max(0.78 * px_unit);
                let s1 = sd_segment(p, (-0.28, -0.58), (0.28, 0.0)) - cw;
                let s2 = sd_segment(p, (0.28, 0.0), (-0.28, 0.58)) - cw;
                op_union(s1, s2)
            }
            HdIcon::ChevronUp => {
                let cw = 0.125_f32.max(0.78 * px_unit);
                let s1 = sd_segment(p, (-0.58, 0.24), (0.0, -0.28)) - cw;
                let s2 = sd_segment(p, (0.0, -0.28), (0.58, 0.24)) - cw;
                op_union(s1, s2)
            }
            HdIcon::ChevronDown => {
                let cw = 0.125_f32.max(0.78 * px_unit);
                let s1 = sd_segment(p, (-0.58, -0.24), (0.0, 0.28)) - cw;
                let s2 = sd_segment(p, (0.0, 0.28), (0.58, -0.24)) - cw;
                op_union(s1, s2)
            }
            HdIcon::Pin { filled } => eval_pin_sdf(p, hw, filled),
            HdIcon::Gear { filled } => eval_gear_sdf(p, hw, filled),
            HdIcon::Sticker => eval_sticker_sdf(p, hw),
            HdIcon::Play => sd_triangle(p, (-0.42, -0.64), (-0.42, 0.64), (0.70, 0.0)) - 0.04,
            HdIcon::Pause => {
                let b0 = sd_rounded_box(p, (-0.32, 0.0), (0.19, 0.62), 0.08);
                let b1 = sd_rounded_box(p, (0.32, 0.0), (0.19, 0.62), 0.08);
                op_union(b0, b1)
            }
            HdIcon::Volume { muted } => {
                let spk_box = sd_rounded_box(p, (-0.56, 0.0), (0.19, 0.25), 0.05);
                let cone = sd_closed_polygon(
                    p,
                    &[(-0.44, -0.25), (0.06, -0.60), (0.06, 0.60), (-0.44, 0.25)],
                ) - 0.025;
                let body = op_union(spk_box, cone);
                if muted {
                    let s1 = sd_segment(p, (0.24, -0.26), (0.72, 0.26)) - hw * 0.92;
                    let s2 = sd_segment(p, (0.72, -0.26), (0.24, 0.26)) - hw * 0.92;
                    op_union(body, op_union(s1, s2))
                } else {
                    let w1 = sd_arc(p, (-0.02, 0.0), 0.42, -0.62, 0.62) - hw * 0.88;
                    let w2 = sd_arc(p, (-0.02, 0.0), 0.70, -0.72, 0.72) - hw * 0.88;
                    op_union(body, op_union(w1, w2))
                }
            }
            HdIcon::Download => {
                let dw = 0.115_f32.max(0.78 * px_unit);
                let shaft = sd_segment(p, (0.0, -0.64), (0.0, 0.24)) - dw;
                let h0 = sd_segment(p, (-0.40, -0.14), (0.0, 0.26)) - dw;
                let h1 = sd_segment(p, (0.40, -0.14), (0.0, 0.26)) - dw;
                let tray = sd_polyline(
                    p,
                    &[(-0.60, 0.28), (-0.60, 0.64), (0.60, 0.64), (0.60, 0.28)],
                    false,
                ) - dw;
                op_union(op_union(shaft, op_union(h0, h1)), tray)
            }
            HdIcon::Photo => {
                let frame = op_stroke(sd_rounded_box(p, (0.0, 0.0), (0.76, 0.60), 0.18), hw * 0.88);
                let sun = sd_circle(p, (-0.36, -0.22), 0.125);
                let mtn = sd_polyline(
                    p,
                    &[
                        (-0.62, 0.42),
                        (-0.22, 0.04),
                        (0.06, 0.28),
                        (0.38, -0.10),
                        (0.66, 0.42),
                    ],
                    false,
                ) - hw * 0.85;
                op_union(frame, op_union(sun, mtn))
            }
            HdIcon::ReceiptTick { double } => {
                let tw = 0.108_f32.max(0.75 * px_unit);
                if double {
                    let t1 = sd_polyline(
                        p,
                        &[(-0.82, 0.06), (-0.36, 0.50), (0.38, -0.42)],
                        false,
                    ) - tw;
                    let halo = sd_segment(p, (-0.36, 0.50), (0.38, -0.42)) - tw * 2.1;
                    let t2_a = sd_segment(p, (-0.04, 0.28), (0.14, 0.50)) - tw;
                    let t2_b = sd_segment(p, (0.14, 0.50), (0.84, -0.42)) - tw;
                    op_union(t1, op_union(op_subtract(t2_a, halo), t2_b))
                } else {
                    sd_polyline(p, &[(-0.54, 0.06), (-0.12, 0.48), (0.64, -0.44)], false) - tw
                }
            }
            HdIcon::Close => {
                let xw = 0.122_f32.max(0.78 * px_unit);
                let s1 = sd_segment(p, (-0.54, -0.54), (0.54, 0.54)) - xw;
                let s2 = sd_segment(p, (0.54, -0.54), (-0.54, 0.54)) - xw;
                op_union(s1, s2)
            }
            HdIcon::Info => {
                let ring = op_stroke(sd_circle(p, (0.0, 0.0), 0.78), hw);
                let dot = sd_circle(p, (0.0, -0.34), hw * 1.12);
                let stem = sd_segment(p, (0.0, -0.06), (0.0, 0.40)) - hw * 1.05;
                op_union(ring, op_union(dot, stem))
            }
            HdIcon::Star { filled } => {
                let outer_r = 0.80;
                let inner_r = 0.34;
                let mut pts = [(0.0, 0.0); 10];
                for (i, slot) in pts.iter_mut().enumerate() {
                    let ang = -std::f32::consts::FRAC_PI_2
                        + (i as f32) * std::f32::consts::PI / 5.0;
                    let r = if i % 2 == 0 { outer_r } else { inner_r };
                    *slot = (r * ang.cos(), r * ang.sin());
                }
                let star = sd_closed_polygon(p, &pts);
                if filled {
                    star - 0.025
                } else {
                    op_stroke(star, hw)
                }
            }
            HdIcon::Bell { slashed } => {
                // Symmetric bell silhouette evaluated on |p.0|
                let mp = (p.0.abs(), p.1);
                let dome: [(f32, f32); 9] = [
                    (0.0, -0.66),
                    (0.24, -0.64),
                    (0.41, -0.46),
                    (0.45, -0.14),
                    (0.50, 0.14),
                    (0.64, 0.34),
                    (0.74, 0.44),
                    (0.0, 0.44),
                    (0.0, 0.44),
                ];
                let d_bell = op_stroke(sd_polyline(mp, &dome[..8], false), hw);
                let finial = sd_segment(p, (0.0, -0.78), (0.0, -0.66)) - hw * 0.95;
                let clapper = sd_arc(p, (0.0, 0.44), 0.22, 0.24, std::f32::consts::PI - 0.24)
                    - hw * 0.92;
                let base = op_union(d_bell, op_union(finial, clapper));
                if slashed {
                    sd_slashed(base, p, (-0.72, -0.72), (0.72, 0.72), hw)
                } else {
                    base
                }
            }
            HdIcon::Lock => {
                let shackle_arch = sd_arc(
                    p,
                    (0.0, -0.34),
                    0.30,
                    std::f32::consts::PI,
                    std::f32::consts::TAU,
                );
                let leg_l = sd_segment(p, (-0.30, -0.34), (-0.30, 0.04));
                let leg_r = sd_segment(p, (0.30, -0.34), (0.30, 0.04));
                let shackle = op_union(shackle_arch, op_union(leg_l, leg_r)) - hw * 1.08;
                let body = sd_rounded_box(p, (0.0, 0.28), (0.56, 0.44), 0.16);
                let keyhole = op_union(
                    sd_circle(p, (0.0, 0.22), 0.105),
                    sd_segment(p, (0.0, 0.22), (0.0, 0.44)) - 0.052,
                );
                op_union(shackle, op_subtract(body, keyhole))
            }
            HdIcon::Eye { slashed } => {
                let c_top = sd_circle(p, (0.0, 0.56), 0.96);
                let c_bot = sd_circle(p, (0.0, -0.56), 0.96);
                let almond = op_intersect(c_top, c_bot);
                let outline = op_stroke(almond, hw);
                let iris = sd_circle(p, (0.0, 0.0), 0.23);
                let base = op_union(outline, iris);
                if slashed {
                    sd_slashed(base, p, (-0.74, -0.66), (0.74, 0.66), hw)
                } else {
                    base
                }
            }
            HdIcon::ViewOnceRing { opened } => {
                let r = 0.78;
                let vw = 0.092_f32.max(0.72 * px_unit);
                if opened {
                    let mut d = f32::INFINITY;
                    for i in 0..6 {
                        let start = ((i as f32) * 60.0 - 18.0).to_radians();
                        let end = start + 34.0_f32.to_radians();
                        d = d.min(sd_arc(p, (0.0, 0.0), r, start, end) - vw * 0.92);
                    }
                    d
                } else {
                    let left = sd_arc(
                        p,
                        (0.0, 0.0),
                        r,
                        std::f32::consts::FRAC_PI_2,
                        std::f32::consts::PI * 1.5,
                    ) - vw;
                    let mut d = left;
                    for (a, b) in [(-72.0_f32, -34.0_f32), (-14.0, 14.0), (34.0, 72.0)] {
                        d = d.min(sd_arc(p, (0.0, 0.0), r, a.to_radians(), b.to_radians()) - vw);
                    }
                    d
                }
            }
            HdIcon::UserCircle => {
                let ring = op_stroke(sd_circle(p, (0.0, 0.0), 0.78), hw);
                let inner_clip = sd_circle(p, (0.0, 0.0), 0.78 - hw * 0.2);
                let head = op_stroke(sd_circle(p, (0.0, -0.18), 0.23), hw);
                let shoulders =
                    op_intersect(op_stroke(sd_circle(p, (0.0, 0.74), 0.48), hw), inner_clip);
                op_union(ring, op_union(head, shoulders))
            }
            HdIcon::Sync => {
                let r = 0.66;
                let a1_end = -26.0_f32.to_radians();
                let arc1 = sd_arc(p, (0.0, 0.0), r, -152.0_f32.to_radians(), a1_end) - hw;
                let tip1_base = (r * a1_end.cos(), r * a1_end.sin());
                let dir1 = (-a1_end.sin(), a1_end.cos());
                let perp1 = (-dir1.1, dir1.0);
                let wing = 0.22;
                let head1 = sd_triangle(
                    p,
                    (tip1_base.0 + perp1.0 * wing * 0.75, tip1_base.1 + perp1.1 * wing * 0.75),
                    (tip1_base.0 + dir1.0 * wing * 1.05, tip1_base.1 + dir1.1 * wing * 1.05),
                    (tip1_base.0 - perp1.0 * wing * 0.75, tip1_base.1 - perp1.1 * wing * 0.75),
                ) - 0.015;

                let a2_end = 154.0_f32.to_radians();
                let arc2 = sd_arc(p, (0.0, 0.0), r, 28.0_f32.to_radians(), a2_end) - hw;
                let tip2_base = (r * a2_end.cos(), r * a2_end.sin());
                let dir2 = (-a2_end.sin(), a2_end.cos());
                let perp2 = (-dir2.1, dir2.0);
                let head2 = sd_triangle(
                    p,
                    (tip2_base.0 + perp2.0 * wing * 0.75, tip2_base.1 + perp2.1 * wing * 0.75),
                    (tip2_base.0 + dir2.0 * wing * 1.05, tip2_base.1 + dir2.1 * wing * 1.05),
                    (tip2_base.0 - perp2.0 * wing * 0.75, tip2_base.1 - perp2.1 * wing * 0.75),
                ) - 0.015;

                op_union(op_union(arc1, head1), op_union(arc2, head2))
            }
            HdIcon::Sliders => {
                let knob_r = 0.21;
                let halo_r = knob_r + hw * 0.9;
                let y1 = -0.35;
                let k1 = (-0.26, y1);
                let t1 = op_subtract(
                    sd_segment(p, (-0.76, y1), (0.76, y1)) - hw * 0.92,
                    sd_circle(p, k1, halo_r),
                );
                let c1 = op_stroke(sd_circle(p, k1, knob_r), hw * 0.92);

                let y2 = 0.35;
                let k2 = (0.26, y2);
                let t2 = op_subtract(
                    sd_segment(p, (-0.76, y2), (0.76, y2)) - hw * 0.92,
                    sd_circle(p, k2, halo_r),
                );
                let c2 = op_stroke(sd_circle(p, k2, knob_r), hw * 0.92);
                op_union(op_union(t1, c1), op_union(t2, c2))
            }
            HdIcon::Phone { filled } => eval_phone_sdf(p, hw, filled),
            HdIcon::PhoneHangup => {
                let arch = sd_quad_bezier_pts::<13>((-0.78, 0.16), (0.0, -0.44), (0.78, 0.16));
                let spine = sd_polyline(p, &arch, false) - 0.13;
                let ear_l = sd_rounded_box(p, (-0.70, 0.16), (0.16, 0.18), 0.10);
                let ear_r = sd_rounded_box(p, (0.70, 0.16), (0.16, 0.18), 0.10);
                op_union(spine, op_union(ear_l, ear_r))
            }
            HdIcon::Mic { muted } => {
                let cap = sd_rounded_box(p, (0.0, -0.22), (0.24, 0.40), 0.24);
                let cradle_arc = sd_arc(
                    p,
                    (0.0, -0.02),
                    0.46,
                    0.0,
                    std::f32::consts::PI,
                );
                let leg_l = sd_segment(p, (-0.46, -0.02), (-0.46, -0.16));
                let leg_r = sd_segment(p, (0.46, -0.02), (0.46, -0.16));
                let cradle = op_union(cradle_arc, op_union(leg_l, leg_r)) - hw;
                let stem = sd_segment(p, (0.0, 0.44), (0.0, 0.74)) - hw;
                let foot = sd_segment(p, (-0.28, 0.74), (0.28, 0.74)) - hw;
                let base = op_union(cap, op_union(cradle, op_union(stem, foot)));
                if muted {
                    sd_slashed(base, p, (-0.68, -0.68), (0.68, 0.68), hw)
                } else {
                    base
                }
            }
            HdIcon::Forward { many_times } => {
                let fw = 0.098_f32.max(0.72 * px_unit);
                let sx = if many_times { -0.20 } else { 0.0 };
                let tail = sd_quad_bezier_pts::<10>(
                    (sx - 0.72, 0.46),
                    (sx - 0.50, -0.08),
                    (sx + 0.48, -0.08),
                );
                let d_tail = sd_polyline(p, &tail, false) - fw;
                let tip_x = sx + 0.54;
                let ay = -0.08;
                let h0 = sd_segment(p, (sx + 0.16, ay - 0.38), (tip_x, ay)) - fw;
                let h1 = sd_segment(p, (tip_x, ay), (sx + 0.16, ay + 0.38)) - fw;
                let base = op_union(d_tail, op_union(h0, h1));
                if many_times {
                    let t2 = tip_x + 0.42;
                    let h2 = sd_segment(p, (sx + 0.58, ay - 0.38), (t2, ay)) - fw;
                    let h3 = sd_segment(p, (t2, ay), (sx + 0.58, ay + 0.38)) - fw;
                    op_union(base, op_union(h2, h3))
                } else {
                    base
                }
            }
            HdIcon::CallDirection { outgoing } => {
                let cw = 0.112_f32.max(0.75 * px_unit);
                if outgoing {
                    let s = sd_segment(p, (-0.54, 0.54), (0.54, -0.54)) - cw;
                    let h0 = sd_segment(p, (0.54, -0.54), (-0.06, -0.54)) - cw;
                    let h1 = sd_segment(p, (0.54, -0.54), (0.54, 0.06)) - cw;
                    op_union(s, op_union(h0, h1))
                } else {
                    let s = sd_segment(p, (0.54, -0.54), (-0.54, 0.54)) - cw;
                    let h0 = sd_segment(p, (-0.54, 0.54), (0.06, 0.54)) - cw;
                    let h1 = sd_segment(p, (-0.54, 0.54), (-0.54, -0.06)) - cw;
                    op_union(s, op_union(h0, h1))
                }
            }
            HdIcon::StatusRing {
                has_unviewed,
                active,
            } => {
                let r = 0.78;
                let tau = std::f32::consts::TAU;
                let seg_len = tau / 3.0 - 0.52;
                let mut d = f32::INFINITY;
                for k in 0..3 {
                    let a0 = -std::f32::consts::FRAC_PI_2 + 0.26 + (k as f32) * (tau / 3.0);
                    d = d.min(sd_arc(p, (0.0, 0.0), r, a0, a0 + seg_len) - hw);
                }
                let inner = if active {
                    sd_circle(p, (0.0, 0.0), 0.37)
                } else if has_unviewed {
                    op_union(
                        op_stroke(sd_circle(p, (0.0, 0.0), 0.37), hw),
                        sd_circle(p, (0.0, 0.0), 0.16),
                    )
                } else {
                    op_stroke(sd_circle(p, (0.0, 0.0), 0.37), hw)
                };
                op_union(d, inner)
            }
            HdIcon::VideoCamera { muted } => {
                let body = op_stroke(sd_rounded_box(p, (-0.22, 0.0), (0.48, 0.39), 0.16), hw);
                let lens = op_stroke(
                    sd_closed_polygon(
                        p,
                        &[
                            (0.36, -0.14),
                            (0.76, -0.34),
                            (0.76, 0.34),
                            (0.36, 0.14),
                        ],
                    ) - 0.04,
                    hw * 0.94,
                );
                let base = op_union(body, lens);
                if muted {
                    sd_slashed(base, p, (-0.72, -0.66), (0.72, 0.66), hw)
                } else {
                    base
                }
            }
            HdIcon::Camera => {
                let body: [(f32, f32); 10] = [
                    (-0.68, -0.32),
                    (-0.34, -0.32),
                    (-0.20, -0.58),
                    (0.20, -0.58),
                    (0.34, -0.32),
                    (0.68, -0.32),
                    (0.68, 0.54),
                    (-0.68, 0.54),
                    (-0.68, -0.32),
                    (-0.68, -0.32),
                ];
                let outer = op_stroke(sd_closed_polygon(p, &body[..8]) - 0.12, hw * 0.94);
                let lens = op_stroke(sd_circle(p, (0.0, 0.08), 0.28), hw * 0.94);
                op_union(outer, lens)
            }
            HdIcon::ChatBubble { filled } => eval_chat_bubble_sdf(p, hw, filled),
            HdIcon::Communities { filled } => eval_communities_sdf(p, hw, filled),
            HdIcon::Megaphone => {
                let cone = sd_closed_polygon(
                    p,
                    &[
                        (-0.66, -0.22),
                        (-0.14, -0.22),
                        (0.54, -0.58),
                        (0.54, 0.42),
                        (-0.14, 0.14),
                        (-0.66, 0.14),
                    ],
                ) - 0.05;
                let body = op_stroke(cone, hw);
                let handle = sd_segment(p, (-0.44, 0.16), (-0.28, 0.64)) - hw;
                let wave = sd_arc(p, (0.56, -0.08), 0.28, -0.58, 0.58) - hw * 0.92;
                op_union(body, op_union(handle, wave))
            }
            HdIcon::Minus => sd_segment(p, (-0.54, 0.0), (0.54, 0.0)) - hw * 1.15,
            HdIcon::ExternalOpen => {
                let s_left = sd_segment(p, (-0.56, -0.36), (-0.56, 0.56)) - hw;
                let s_bot = sd_segment(p, (-0.56, 0.56), (0.36, 0.56)) - hw;
                let s_right = sd_segment(p, (0.36, 0.56), (0.36, 0.14)) - hw;
                let s_top = sd_segment(p, (-0.56, -0.36), (-0.14, -0.36)) - hw;
                let shaft = sd_segment(p, (-0.06, 0.06), (0.58, -0.58)) - hw;
                let head1 = sd_segment(p, (0.18, -0.58), (0.58, -0.58)) - hw;
                let head2 = sd_segment(p, (0.58, -0.58), (0.58, -0.18)) - hw;
                let box_d = op_union(op_union(s_left, s_bot), op_union(s_right, s_top));
                let arrow_d = op_union(shaft, op_union(head1, head2));
                op_union(box_d, arrow_d)
            }
        }
    }
}

fn rasterize_hd_icon_texture(
    ctx: &egui::Context,
    icon: HdIcon,
    target_px: u32,
) -> egui::TextureHandle {
    type HdCache = Mutex<HashMap<(egui::ViewportId, HdIcon, u32), egui::TextureHandle>>;
    static CACHE: OnceLock<HdCache> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = (ctx.viewport_id(), icon, target_px);
    if let Ok(guard) = cache.lock()
        && let Some(handle) = guard.get(&key)
    {
        return handle.clone();
    }

    let n = target_px as usize;
    let px_unit = 2.0 / (target_px as f32);
    let mut rgba = vec![255u8; n * n * 4];
    for py in 0..n {
        for px in 0..n {
            let mut cov = 0.0_f32;
            for sy in 0..4 {
                let fy = (py as f32 + (sy as f32 + 0.5) * 0.25) / (n as f32) * 2.0 - 1.0;
                for sx in 0..4 {
                    let fx = (px as f32 + (sx as f32 + 0.5) * 0.25) / (n as f32) * 2.0 - 1.0;
                    let d_px = icon.eval((fx, fy), px_unit) / px_unit;
                    cov += (0.5 - d_px * 1.35).clamp(0.0, 1.0);
                }
            }
            let alpha = ((cov / 16.0).clamp(0.0, 1.0) * 255.0).round() as u8;
            rgba[(py * n + px) * 4 + 3] = alpha;
        }
    }
    let img = egui::ColorImage::from_rgba_unmultiplied([n, n], &rgba);
    let tex = ctx.load_texture(format!("hd_icon_{icon:?}@{target_px}"), img, egui::TextureOptions::LINEAR);
    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= 192 {
            guard.clear();
        }
        guard.insert(key, tex.clone());
    }
    tex
}

fn paint_hd_icon(
    painter: &Painter,
    center: Pos2,
    size: f32,
    color: Color32,
    icon: HdIcon,
) {
    let ppp = painter.pixels_per_point();
    let target_px = target_icon_px(size, ppp);
    let tex = rasterize_hd_icon_texture(painter.ctx(), icon, target_px);
    let rect = snapped_icon_rect(center, target_px, ppp);
    let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    painter.image(tex.id(), rect, uv, color);
}

/// Draws a crisp Apple SF Symbol `magnifyingglass` search icon.
pub fn paint_search_icon(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    paint_hd_icon(painter, center, size, color, HdIcon::Search);
}

/// Draws Apple SF Symbol `square.and.pencil` compose icon.
pub fn paint_compose_icon(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    paint_hd_icon(painter, center, size, color, HdIcon::Compose);
}

/// Draws WhatsApp iOS rounded-cap `plus` icon snapped cleanly to pixel center.
pub fn paint_plus_icon(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    paint_hd_icon(painter, center, size, color, HdIcon::Plus);
}

/// Draws WhatsApp iOS paper-plane Send icon pointing right inside the accent Send button.
pub fn paint_wa_send_icon(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    paint_hd_icon(painter, center, size, color, HdIcon::WaSend);
}

/// Draws Apple SF Symbol `arrow.up` inside the circular iMessage Send button.
pub fn paint_send_arrow_icon(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    paint_hd_icon(painter, center, size, color, HdIcon::SendArrow);
}

/// Draws Apple SF Symbol `chevron.right` inside the centered contact pill.
pub fn paint_chevron_right(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    paint_hd_icon(painter, center, size, color, HdIcon::ChevronRight);
}

/// Draws Apple SF Symbol `pin` / `pin.fill` pushpin icon rotated 45 deg (never circle+line).
pub fn paint_pin_icon(painter: &Painter, center: Pos2, size: f32, color: Color32, filled: bool) {
    paint_hd_icon(painter, center, size, color, HdIcon::Pin { filled });
}

/// Draws Apple iOS `gearshape` / `gearshape.fill` icon for Settings.
pub fn paint_gear_icon_styled(
    painter: &Painter,
    center: Pos2,
    size: f32,
    color: Color32,
    filled: bool,
) {
    paint_hd_icon(painter, center, size, color, HdIcon::Gear { filled });
}

/// Draws the WhatsApp iOS peeled-corner rounded square sticker icon inside the composer.
pub fn paint_sticker_icon(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    paint_hd_icon(painter, center, size, color, HdIcon::Sticker);
}

/// Draws a smooth cubic-Bezier bubble tail on the bottom corner, optionally with an outline stroke.
pub fn paint_bubble_tail_with_stroke(
    painter: &Painter,
    bubble_rect: Rect,
    from_me: bool,
    fill: Color32,
    stroke: Stroke,
) {
    use egui::emath::GuiRounding as _;
    let bubble_rect = bubble_rect.round_to_pixels(painter.pixels_per_point());
    let corner_r = (bubble_rect.height() * 0.5)
        .min(bubble_rect.width() * 0.5)
        .clamp(8.0, 18.0);
    let join_x = (corner_r + 0.45).min(bubble_rect.width() * 0.5);
    let join_y = (corner_r + 0.45).min(bubble_rect.height() * 0.5);
    let dir = if from_me { 1.0_f32 } else { -1.0_f32 };
    let edge_x = if from_me {
        bubble_rect.right()
    } else {
        bubble_rect.left()
    };
    let y_bot = bubble_rect.bottom();

    let has_stroke = stroke != Stroke::NONE && stroke.width > 0.0;
    let inset = if has_stroke { stroke.width * 0.5 } else { 0.0 };
    let y_line = y_bot - inset;
    let x_line = edge_x - dir * if has_stroke { inset } else { 0.25 };

    let cx = edge_x - dir * corner_r;
    let cy = y_bot - corner_r;
    let r_in = if has_stroke {
        (corner_r - stroke.width - 1.5).max(3.5)
    } else {
        (corner_r - 1.5).max(4.0)
    };

    let (p0, p1, p2, p3) = if has_stroke {
        (
            pos2(x_line, y_bot - corner_r),
            pos2(x_line, y_bot - corner_r * 0.42),
            pos2(edge_x + dir * 1.3, y_line - 1.6),
            pos2(edge_x + dir * 5.2, y_line),
        )
    } else {
        (
            pos2(x_line, y_bot - corner_r),
            pos2(edge_x, y_bot - corner_r * 0.40),
            pos2(edge_x + dir * 1.4, y_bot - 1.9),
            pos2(edge_x + dir * 5.4, y_bot - 0.45),
        )
    };

    const SEGMENTS: usize = 16;
    let mut inner_pts = Vec::with_capacity(SEGMENTS + 2);
    let mut outer_pts = Vec::with_capacity(SEGMENTS + 2);
    for i in 0..=SEGMENTS {
        let t = (i as f32) / (SEGMENTS as f32);
        let theta = t * std::f32::consts::FRAC_PI_2;
        inner_pts.push(pos2(cx + dir * r_in * theta.cos(), cy + r_in * theta.sin()));

        let u = 1.0 - t;
        let w0 = u * u * u;
        let w1 = 3.0 * u * u * t;
        let w2 = 3.0 * u * t * t;
        let w3 = t * t * t;
        outer_pts.push(pos2(
            w0 * p0.x + w1 * p1.x + w2 * p2.x + w3 * p3.x,
            w0 * p0.y + w1 * p1.y + w2 * p2.y + w3 * p3.y,
        ));
    }
    // Close bottom edge cleanly flush across the rounded corner onto the straight bottom edge.
    let bottom_join = pos2(edge_x - dir * join_x, y_line);
    inner_pts.push(bottom_join);
    outer_pts.push(if has_stroke {
        p3
    } else {
        pos2(edge_x + dir * 4.8, y_bot)
    });

    let mut mesh = Mesh::default();
    for k in 0..inner_pts.len() {
        mesh.colored_vertex(inner_pts[k], fill);
        mesh.colored_vertex(outer_pts[k], fill);
    }
    for k in 0..(inner_pts.len() - 1) {
        let base = (k * 2) as u32;
        mesh.add_triangle(base, base + 1, base + 2);
        mesh.add_triangle(base + 1, base + 3, base + 2);
    }
    painter.add(mesh);

    if has_stroke {
        let mut curve_pts = Vec::with_capacity(SEGMENTS + 2);
        curve_pts.push(pos2(x_line, y_bot - join_y));
        curve_pts.extend_from_slice(&outer_pts[..=SEGMENTS]);
        painter.add(PathShape::line(curve_pts, stroke));
        // Use PathShape::line rather than line_segment so epaint does not re-snap y_line onto another pixel row.
        painter.add(PathShape::line(vec![p3, bottom_join], stroke));
        painter.circle_filled(p3, inset, stroke.color);
    } else {
        // Anti-alias only the curved outer sweep without protruding below y_bot.
        painter.add(PathShape::line(
            outer_pts[..=SEGMENTS].to_vec(),
            Stroke::new(0.9, fill),
        ));
    }
}

/// Draws a smooth cubic-Bezier Apple iMessage bubble tail on the bottom corner.
#[cfg(test)]
pub fn paint_bubble_tail(painter: &Painter, bubble_rect: Rect, from_me: bool, fill: Color32) {
    paint_bubble_tail_with_stroke(painter, bubble_rect, from_me, fill, Stroke::NONE);
}

/// Draws Apple SF Symbol `play.fill` triangle inside a video preview circle.
pub fn paint_play_icon(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    paint_hd_icon(painter, center, size, color, HdIcon::Play);
}

/// Draws Apple SF Symbol `pause.fill` two rounded vertical bars.
pub fn paint_pause_icon(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    paint_hd_icon(painter, center, size, color, HdIcon::Pause);
}

/// Draws speaker icon with sound waves, or diagonal slash when muted.
pub fn paint_volume_icon(
    painter: &Painter,
    center: Pos2,
    size: f32,
    color: Color32,
    muted: bool,
) {
    paint_hd_icon(painter, center, size, color, HdIcon::Volume { muted });
}

/// Draws Apple SF Symbol download arrow + open U-tray for media cards.
pub fn paint_download_icon(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    paint_hd_icon(painter, center, size, color, HdIcon::Download);
}

/// Draws Apple SF Symbol `photo` placeholder icon (rounded frame + sun + mountain ridge).
pub fn paint_photo_icon(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    paint_hd_icon(painter, center, size, color, HdIcon::Photo);
}

/// Draws crisp single or parallel double receipt checkmarks centered at `center`.
pub fn paint_receipt_ticks(
    painter: &Painter,
    center: Pos2,
    size: f32,
    color: Color32,
    double: bool,
) {
    paint_hd_icon(painter, center, size, color, HdIcon::ReceiptTick { double });
}

/// Draws Apple SF Symbol `chevron.left` centered at `center`.
pub fn paint_chevron_left(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    paint_hd_icon(painter, center, size, color, HdIcon::ChevronLeft);
}

/// Draws Apple SF Symbol `chevron.up` centered at `center`.
pub fn paint_chevron_up(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    paint_hd_icon(painter, center, size, color, HdIcon::ChevronUp);
}

/// Draws Apple SF Symbol `chevron.down` centered at `center`.
pub fn paint_chevron_down(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    paint_hd_icon(painter, center, size, color, HdIcon::ChevronDown);
}

/// Draws Apple SF Symbol `xmark` centered cleanly on pixel boundaries.
pub fn paint_close_icon(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    paint_hd_icon(painter, center, size, color, HdIcon::Close);
}

/// Draws Apple SF Symbol `info.circle` centered at `center`.
pub fn paint_info_icon(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    paint_hd_icon(painter, center, size, color, HdIcon::Info);
}

/// Draws Apple SF Symbol `star` / `star.fill` 5-point star centered at `center`.
pub fn paint_star_icon(
    painter: &Painter,
    center: Pos2,
    size: f32,
    color: Color32,
    filled: bool,
) {
    paint_hd_icon(painter, center, size, color, HdIcon::Star { filled });
}

/// Draws Apple SF Symbol `bell` / `bell.slash` icon centered at `center`.
pub fn paint_bell_icon(
    painter: &Painter,
    center: Pos2,
    size: f32,
    color: Color32,
    slashed: bool,
) {
    paint_hd_icon(painter, center, size, color, HdIcon::Bell { slashed });
}

/// Draws Apple SF Symbol `lock.fill` padlock icon centered at `center`.
pub fn paint_lock_icon(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    paint_hd_icon(painter, center, size, color, HdIcon::Lock);
}

/// Draws Apple SF Symbol `eye` / `eye.slash` icon centered at `center`.
pub fn paint_eye_slash_icon(
    painter: &Painter,
    center: Pos2,
    size: f32,
    color: Color32,
    slashed: bool,
) {
    paint_hd_icon(painter, center, size, color, HdIcon::Eye { slashed });
}

/// Draws WhatsApp's signature half-dashed View Once badge (`1` when unopened, full dashed ring when opened).
pub fn paint_view_once_icon(
    painter: &Painter,
    center: Pos2,
    size: f32,
    color: Color32,
    opened: bool,
) {
    paint_hd_icon(painter, center, size, color, HdIcon::ViewOnceRing { opened });
    if !opened {
        paint_ink_centered_text(
            painter,
            center,
            "1",
            FontId::proportional((size * 0.56).max(9.0)),
            color,
        );
    }
}

/// Draws crisp circular outline user/profile avatar icon centered at `center`.
pub fn paint_user_circle_icon(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    paint_hd_icon(painter, center, size, color, HdIcon::UserCircle);
}

/// Draws two opposing circular sync arrows centered at `center`.
pub fn paint_sync_icon(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    paint_hd_icon(painter, center, size, color, HdIcon::Sync);
}

/// Draws horizontal preference sliders icon centered at `center`.
pub fn paint_sliders_icon(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    paint_hd_icon(painter, center, size, color, HdIcon::Sliders);
}

/// Draws a smooth WhatsApp iOS / SF Symbols diagonal telephone handset (`outline` or `filled`).
pub fn paint_phone_icon_styled(
    painter: &Painter,
    center: Pos2,
    size: f32,
    color: Color32,
    filled: bool,
) {
    paint_hd_icon(painter, center, size, color, HdIcon::Phone { filled });
}

/// Draws a clean WhatsApp iOS outline telephone handset centered at `center`.
pub fn paint_phone_icon(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    paint_phone_icon_styled(painter, center, size, color, false);
}

/// Draws a horizontal downward-arched hangup handset icon centered at `center`.
pub fn paint_phone_hangup_icon(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    paint_hd_icon(painter, center, size, color, HdIcon::PhoneHangup);
}

/// Draws WhatsApp iOS composer microphone icon (solid pill capsule + U-cradle) with optional mute slash.
pub fn paint_mic_icon(painter: &Painter, center: Pos2, size: f32, color: Color32, muted: bool) {
    paint_hd_icon(painter, center, size, color, HdIcon::Mic { muted });
}

/// Paints a WhatsApp-style curved right-pointing forward arrow (with a second chevron for "Forwarded many times").
pub fn paint_forward_icon(
    painter: &Painter,
    center: Pos2,
    size: f32,
    color: Color32,
    many_times: bool,
) {
    paint_hd_icon(painter, center, size, color, HdIcon::Forward { many_times });
}

/// Paints a small diagonal call direction arrow (`outgoing` = up-right, incoming = down-left).
pub fn paint_call_direction_icon(
    painter: &Painter,
    center: Pos2,
    size: f32,
    color: Color32,
    outgoing: bool,
) {
    paint_hd_icon(painter, center, size, color, HdIcon::CallDirection { outgoing });
}

/// Paints WhatsApp iOS Updates/Status segmented ring icon with inner concentric status ring/fill.
pub fn paint_status_ring_icon_styled(
    painter: &Painter,
    center: Pos2,
    size: f32,
    color: Color32,
    has_unviewed: bool,
    active: bool,
) {
    paint_hd_icon(
        painter,
        center,
        size,
        color,
        HdIcon::StatusRing {
            has_unviewed,
            active,
        },
    );
}

/// Paints a rounded WhatsApp iOS video camera outline with smooth detached lens cone (and optional mute slash).
pub fn paint_video_camera_icon(
    painter: &Painter,
    center: Pos2,
    size: f32,
    color: Color32,
    muted: bool,
) {
    paint_hd_icon(painter, center, size, color, HdIcon::VideoCamera { muted });
}

/// Paints a crisp WhatsApp iOS outline DSLR camera icon matching the composer bar.
pub fn paint_camera_icon(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    paint_hd_icon(painter, center, size, color, HdIcon::Camera);
}

/// Paints WhatsApp iOS twin overlapping speech bubbles icon for Chats (filled when active).
pub fn paint_chat_bubble_icon(
    painter: &Painter,
    center: Pos2,
    size: f32,
    color: Color32,
    filled: bool,
) {
    paint_hd_icon(painter, center, size, color, HdIcon::ChatBubble { filled });
}

/// Paints WhatsApp iOS 3-person Communities silhouette (`outline` or `filled`).
pub fn paint_communities_icon(
    painter: &Painter,
    center: Pos2,
    size: f32,
    color: Color32,
    filled: bool,
) {
    paint_hd_icon(painter, center, size, color, HdIcon::Communities { filled });
}

/// Paints a crisp WhatsApp iOS announcement megaphone icon centered at `center`.
pub fn paint_megaphone_icon(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    paint_hd_icon(painter, center, size, color, HdIcon::Megaphone);
}

/// Paints a crisp HD minus icon centered at `center`.
pub fn paint_minus_icon(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    paint_hd_icon(painter, center, size, color, HdIcon::Minus);
}

/// Paints a crisp HD external-open icon centered at `center`.
pub fn paint_external_open_icon(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    paint_hd_icon(painter, center, size, color, HdIcon::ExternalOpen);
}

/// Paints a WhatsApp-style folded-page document icon with a color-coded extension ribbon.
pub fn paint_doc_file_icon(painter: &Painter, rect: Rect, ext: &str) {
    let clean_ext = ext.trim().to_ascii_uppercase();
    let badge_text = if clean_ext.is_empty() {
        "DOC"
    } else {
        clean_ext.as_str()
    };
    let badge_col = match badge_text {
        "PDF" => Color32::from_rgb(0xC6, 0x28, 0x28),
        "DOC" | "DOCX" | "RTF" | "ODT" => Color32::from_rgb(0x15, 0x65, 0xC0),
        "XLS" | "XLSX" | "CSV" | "TSV" | "ODS" => Color32::from_rgb(0x18, 0x80, 0x38),
        "PPT" | "PPTX" | "ODP" => Color32::from_rgb(0xC4, 0x51, 0x00),
        "ZIP" | "RAR" | "7Z" | "TAR" | "GZ" => Color32::from_rgb(0x5D, 0x40, 0x37),
        _ => Color32::from_rgb(0x4A, 0x50, 0x58),
    };

    let sheet_w = (rect.width() * 0.84).max(20.0);
    let sheet_h = (rect.height() * 0.94).max(24.0);
    let sheet = Rect::from_center_size(
        pos2(rect.center().x + 1.0, rect.center().y),
        Vec2::new(sheet_w, sheet_h),
    );
    let fold = (sheet.width() * 0.28).clamp(6.0, 10.0);
    let r = 3.0_f32;
    let paper_fill = Color32::from_rgb(0xFA, 0xFB, 0xFC);
    let paper_stroke = Color32::from_rgb(0xC5, 0xCC, 0xD3);
    let fold_fill = Color32::from_rgb(0xDF, 0xE4, 0xE9);

    let pts = vec![
        pos2(sheet.left() + r, sheet.top()),
        pos2(sheet.right() - fold, sheet.top()),
        pos2(sheet.right(), sheet.top() + fold),
        pos2(sheet.right(), sheet.bottom() - r),
        pos2(sheet.right() - r, sheet.bottom()),
        pos2(sheet.left() + r, sheet.bottom()),
        pos2(sheet.left(), sheet.bottom() - r),
        pos2(sheet.left(), sheet.top() + r),
    ];
    painter.add(egui::Shape::convex_polygon(
        pts,
        paper_fill,
        Stroke::new(1.0, paper_stroke),
    ));
    painter.add(egui::Shape::convex_polygon(
        vec![
            pos2(sheet.right() - fold, sheet.top()),
            pos2(sheet.right(), sheet.top() + fold),
            pos2(sheet.right() - fold, sheet.top() + fold),
        ],
        fold_fill,
        Stroke::new(0.8, paper_stroke),
    ));

    // Faint document lines on the upper paper area
    let line_col = Color32::from_rgb(0xD0, 0xD6, 0xDC);
    let line_y1 = sheet.top() + fold + 4.0;
    let line_y2 = line_y1 + 4.0;
    if line_y2 < sheet.bottom() - 16.0 {
        painter.line_segment(
            [
                pos2(sheet.left() + 4.5, line_y1),
                pos2(sheet.right() - fold - 3.0, line_y1),
            ],
            Stroke::new(1.2, line_col),
        );
        painter.line_segment(
            [
                pos2(sheet.left() + 4.5, line_y2),
                pos2(sheet.right() - 4.5, line_y2),
            ],
            Stroke::new(1.2, line_col),
        );
    }

    // Color-coded extension ribbon overlapping slightly on left side like WA Original
    let band_h = (sheet_h * 0.36).clamp(11.0, 14.0);
    let band_rect = Rect::from_min_max(
        pos2(sheet.left() - 3.5, sheet.bottom() - band_h - 3.0),
        pos2(sheet.right() - 1.5, sheet.bottom() - 3.0),
    );
    painter.rect_filled(band_rect, CornerRadius::same(3), badge_col);
    let shown = if badge_text.len() > 4 {
        &badge_text[..4]
    } else {
        badge_text
    };
    let font_sz = if shown.len() >= 4 { 7.4 } else { 8.4 };
    paint_ink_centered_text(
        painter,
        band_rect.center(),
        shown,
        FontId::new(font_sz, egui::FontFamily::Proportional),
        Color32::WHITE,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn bubble_tail_stays_within_bounds_and_flush_with_bottom() {
        let ctx = egui::Context::default();
        let fill = Color32::from_rgb(0x00, 0x66, 0xD6);
        let raw_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(400.0, 200.0))),
            ..Default::default()
        };

        for (from_me, rect) in [
            (true, Rect::from_min_size(pos2(120.0, 20.0), Vec2::new(140.0, 32.0))),
            (false, Rect::from_min_size(pos2(60.0, 80.0), Vec2::new(180.0, 52.0))),
        ] {
            let mut out = ctx.run_ui(raw_input.clone(), |ui| {
                paint_bubble_tail(ui.painter(), rect, from_me, fill);
            });
            out.textures_delta.clear();

            let mut flat = Vec::new();
            for clipped in &out.shapes {
                push_shapes(&clipped.shape, &mut flat);
            }

            let mesh = flat
                .iter()
                .find_map(|s| match s {
                    egui::epaint::Shape::Mesh(m) => Some(m),
                    _ => None,
                })
                .expect("Tail fill mesh must render");
            let corner_r = (rect.height() * 0.5).min(rect.width() * 0.5).clamp(8.0, 18.0);
            let edge_x = if from_me { rect.right() } else { rect.left() };

            let last_inner = &mesh.vertices[mesh.vertices.len() - 2];
            assert!(
                (last_inner.pos.y - rect.bottom()).abs() < 0.01,
                "Tail bottom must sit flush at bubble bottom"
            );
            for v in &mesh.vertices {
                assert!(
                    v.pos.y >= rect.bottom() - corner_r - 0.5 && v.pos.y <= rect.bottom() + 0.05,
                    "Tail vertex y out of bounds: {}",
                    v.pos.y
                );
                if from_me {
                    assert!(
                        v.pos.x >= edge_x - corner_r - 0.5 && v.pos.x <= edge_x + 6.0,
                        "Outgoing tail x out of bounds: {}",
                        v.pos.x
                    );
                    if v.pos.y < rect.bottom() - 4.0 {
                        assert!(
                            v.pos.x >= edge_x - 10.0,
                            "Tail must not enter text padding above bottom: x={}, edge={edge_x}",
                            v.pos.x
                        );
                    }
                } else {
                    assert!(
                        v.pos.x >= edge_x - 6.0 && v.pos.x <= edge_x + corner_r + 0.5,
                        "Incoming tail x out of bounds: {}",
                        v.pos.x
                    );
                    if v.pos.y < rect.bottom() - 4.0 {
                        assert!(
                            v.pos.x <= edge_x + 10.0,
                            "Incoming tail must not clip text at lx+14: x={}, edge={edge_x}",
                            v.pos.x
                        );
                    }
                }
            }
            let path = flat
                .iter()
                .find_map(|s| match s {
                    egui::epaint::Shape::Path(p) => Some(p),
                    _ => None,
                })
                .expect("Continuous anti-aliased tail PathShape must render");
            assert!(
                path.points.iter().all(|p| p.y <= rect.bottom() - 0.4),
                "Outer AA path must stay above bottom so stroke never leaves a ledge"
            );
        }
    }

    #[test]
    fn pill_small_and_wide_buttons_center_ink_symmetrically() {
        let ctx = egui::Context::default();
        let bg = Color32::from_rgb(0xEE, 0xEE, 0xF2);
        let fg = Color32::BLACK;
        let stroke = Stroke::new(1.0, Color32::from_rgb(0xAA, 0xAA, 0xB0));
        let mut rects = Vec::new();
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(400.0, 200.0))),
                ..Default::default()
            },
            |ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 10.0;
                    rects.push(
                        pill_button(ui, "Confirm", bg, fg, stroke, 8, Vec2::new(80.0, 28.0), true)
                            .rect,
                    );
                    rects.push(
                        small_pill_button(ui, "Copy", bg, fg, stroke, 11, Vec2::new(46.0, 22.0))
                            .rect,
                    );
                    rects.push(
                        wide_pill_button(
                            ui,
                            "Jump to Message",
                            bg,
                            fg,
                            stroke,
                            8,
                            Vec2::new(220.0, 28.0),
                            true,
                        )
                        .rect,
                    );
                });
            },
        );
        out.textures_delta.clear();

        fn collect<'a>(s: &'a egui::epaint::Shape, dst: &mut Vec<&'a egui::epaint::Shape>) {
            if let egui::epaint::Shape::Vec(v) = s {
                for c in v {
                    collect(c, dst);
                }
            } else {
                dst.push(s);
            }
        }
        let mut flat = Vec::new();
        for c in &out.shapes {
            collect(&c.shape, &mut flat);
        }

        for (label, rect) in [("Confirm", rects[0]), ("Copy", rects[1]), ("Jump to Message", rects[2])] {
            let text_shape = flat
                .iter()
                .find_map(|s| match s {
                    egui::epaint::Shape::Text(t) if t.galley.text() == label => Some(t),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("Missing button text '{label}'"));
            let ink_rect = text_shape.galley.mesh_bounds.translate(text_shape.pos.to_vec2());
            let rc = rect.center();
            let ic = ink_rect.center();
            assert!(
                (ic.x - rc.x).abs() <= 0.75,
                "Button '{label}' ink X off-center: ink_x={} vs rect_x={}",
                ic.x,
                rc.x
            );
            assert!(
                (ic.y - rc.y).abs() <= 0.75,
                "Button '{label}' ink Y off-center: ink_y={} vs rect_y={}",
                ic.y,
                rc.y
            );
            assert!(
                ink_rect.top() >= rect.top() + 3.0 && ink_rect.bottom() <= rect.bottom() - 3.0,
                "Button '{label}' lacks >=3px vertical ink margin: ink={ink_rect:?}, btn={rect:?}"
            );
        }
    }

    #[test]
    fn truncate_to_width_and_chars_ellipsis_fit_bounds_without_trailing_space() {
        assert_eq!(truncate_chars_ellipsis("Halo dunia", 20), "Halo dunia");
        assert_eq!(
            truncate_chars_ellipsis("PSDM LAGI AJEEEE", 12),
            "PSDM LAGI..."
        );
        assert!(
            !truncate_chars_ellipsis("PSDM LAGI AJEEEE", 13).contains(" ..."),
            "Ellipsis must never leave a dangling space before ..."
        );

        let ctx = egui::Context::default();
        let raw_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(300.0, 120.0))),
            ..Default::default()
        };
        let font = FontId::proportional(11.5);
        let mut out = ctx.run_ui(raw_input, |ui| {
            let short = truncate_to_width(ui.painter(), "TUGAS ANJAY", &font, 120.0);
            assert_eq!(short, "TUGAS ANJAY");

            let long = truncate_to_width(
                ui.painter(),
                "PSDM LAGI AJEEEE RANGER MERAHNYAA",
                &font,
                76.0,
            );
            assert!(
                long.ends_with("..."),
                "Long pinned title must end with ellipsis: '{long}'"
            );
            assert!(
                !long.contains(" ..."),
                "Long pinned title must trim space before ellipsis: '{long}'"
            );
            let measured = ui
                .painter()
                .layout_no_wrap(long.clone(), font.clone(), Color32::BLACK)
                .size()
                .x;
            assert!(
                measured <= 76.0,
                "Truncated text '{long}' width {measured:.1} exceeded max_width 76.0"
            );
        });
        out.textures_delta.clear();
    }

    #[test]
    fn whatsapp_ios_icon_suite_renders_clean_geometry_within_bounds() {
        let ctx = egui::Context::default();
        let center = pos2(100.0, 100.0);
        let size = 18.0;
        let max_offset = size * 0.85;
        let fg = Color32::from_rgb(0x1C, 0x1C, 0x1E);

        let cases: Vec<(&str, Box<dyn Fn(&Painter)>)> = vec![
            ("plus", Box::new(move |p| paint_plus_icon(p, center, size, fg))),
            ("wa_send", Box::new(move |p| paint_wa_send_icon(p, center, size, fg))),
            ("gear_outline", Box::new(move |p| paint_gear_icon_styled(p, center, size, fg, false))),
            ("gear_filled", Box::new(move |p| paint_gear_icon_styled(p, center, size, fg, true))),
            ("sticker", Box::new(move |p| paint_sticker_icon(p, center, size, fg))),
            ("phone_outline", Box::new(move |p| paint_phone_icon_styled(p, center, size, fg, false))),
            ("phone_filled", Box::new(move |p| paint_phone_icon_styled(p, center, size, fg, true))),
            ("mic_open", Box::new(move |p| paint_mic_icon(p, center, size, fg, false))),
            ("mic_muted", Box::new(move |p| paint_mic_icon(p, center, size, fg, true))),
            ("status_outline", Box::new(move |p| paint_status_ring_icon_styled(p, center, size, fg, false, false))),
            ("status_unviewed", Box::new(move |p| paint_status_ring_icon_styled(p, center, size, fg, true, false))),
            ("status_active", Box::new(move |p| paint_status_ring_icon_styled(p, center, size, fg, false, true))),
            ("video_open", Box::new(move |p| paint_video_camera_icon(p, center, size, fg, false))),
            ("video_muted", Box::new(move |p| paint_video_camera_icon(p, center, size, fg, true))),
            ("camera", Box::new(move |p| paint_camera_icon(p, center, size, fg))),
            ("chat_outline", Box::new(move |p| paint_chat_bubble_icon(p, center, size, fg, false))),
            ("chat_filled", Box::new(move |p| paint_chat_bubble_icon(p, center, size, fg, true))),
            ("communities_outline", Box::new(move |p| paint_communities_icon(p, center, size, fg, false))),
            ("communities_filled", Box::new(move |p| paint_communities_icon(p, center, size, fg, true))),
            ("megaphone", Box::new(move |p| paint_megaphone_icon(p, center, size, fg))),
        ];

        for (name, draw_fn) in cases {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(200.0, 200.0))),
                    ..Default::default()
                },
                |ui| {
                    draw_fn(ui.painter());
                },
            );
            out.textures_delta.clear();

            let mut flat = Vec::new();
            for clipped in &out.shapes {
                push_shapes(&clipped.shape, &mut flat);
            }
            assert!(!flat.is_empty(), "Icon '{name}' must emit shapes");

            let check_pt = |pt: Pos2| {
                assert!(
                    pt.x.is_finite()
                        && pt.y.is_finite()
                        && (pt.x - center.x).abs() <= max_offset
                        && (pt.y - center.y).abs() <= max_offset,
                    "Icon '{name}' emitted out-of-bounds point {pt:?} around {center:?}"
                );
            };

            for shape in flat {
                match shape {
                    egui::epaint::Shape::Circle(c) => {
                        check_pt(c.center);
                        assert!(c.radius.is_finite() && c.radius <= max_offset);
                    }
                    egui::epaint::Shape::Rect(r) => {
                        check_pt(r.rect.min);
                        check_pt(r.rect.max);
                    }
                    egui::epaint::Shape::Path(p) => {
                        assert!(!p.points.is_empty(), "Icon '{name}' emitted empty path");
                        for &pt in &p.points {
                            check_pt(pt);
                        }
                    }
                    egui::epaint::Shape::Mesh(m) => {
                        assert!(!m.vertices.is_empty(), "Icon '{name}' emitted empty mesh");
                        assert!(!m.indices.is_empty(), "Icon '{name}' emitted unindexed mesh");
                        for v in &m.vertices {
                            check_pt(v.pos);
                        }
                    }
                    egui::epaint::Shape::LineSegment { points, .. } => {
                        check_pt(points[0]);
                        check_pt(points[1]);
                    }
                    _ => {}
                }
            }
        }
    }

    #[test]
    fn ios_nav_icons_decode_and_render_for_all_variants() {
        let center = pos2(100.0, 100.0);
        let variants = [
            IosNavIcon::Chats,
            IosNavIcon::Calls,
            IosNavIcon::Status,
            IosNavIcon::Communities,
            IosNavIcon::Settings,
        ];
        for (dpi, expected_px) in [(1.0_f32, 20usize), (1.5_f32, 30usize)] {
            let ctx = egui::Context::default();
            ctx.set_pixels_per_point(dpi);
            for icon in variants {
                for filled in [false, true] {
                    let mut out = ctx.run_ui(
                        egui::RawInput {
                            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(200.0, 200.0))),
                            ..Default::default()
                        },
                        |ui| {
                            paint_ios_nav_icon(
                                &ctx,
                                ui.painter(),
                                center,
                                20.0,
                                Color32::from_rgb(0x00, 0x66, 0xD6),
                                icon,
                                filled,
                            );
                        },
                    );
                    let tex = ios_nav_icon_texture(&ctx, icon, filled, expected_px as u32)
                        .expect("embedded iOS PNG texture must decode");
                    assert_eq!(tex.resolution(), [expected_px, expected_px]);
                    let mut flat = Vec::new();
                    for clipped in &out.shapes {
                        push_shapes(&clipped.shape, &mut flat);
                    }
                    assert!(!flat.is_empty(), "iOS icon {icon:?} (filled={filled}) must emit mesh");
                    out.textures_delta.clear();
                }
            }
        }
    }

    #[test]
    fn ios_action_icons_decode_and_render_for_all_variants() {
        let center = pos2(100.0, 100.0);
        let variants = [
            IosActionIcon::Video,
            IosActionIcon::Phone,
            IosActionIcon::Search,
            IosActionIcon::Pin,
            IosActionIcon::Info,
        ];
        for (dpi, expected_px) in [(1.0_f32, 18usize), (1.5_f32, 27usize)] {
            let ctx = egui::Context::default();
            ctx.set_pixels_per_point(dpi);
            for icon in variants {
                for filled in [false, true] {
                    let mut out = ctx.run_ui(
                        egui::RawInput {
                            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(200.0, 200.0))),
                            ..Default::default()
                        },
                        |ui| {
                            paint_ios_action_icon(
                                &ctx,
                                ui.painter(),
                                center,
                                18.0,
                                Color32::from_rgb(0x1C, 0x1C, 0x1E),
                                icon,
                                filled,
                            );
                        },
                    );
                    let tex = ios_action_icon_texture(&ctx, icon, filled, expected_px as u32)
                        .expect("embedded iOS action PNG texture must decode");
                    assert_eq!(tex.resolution(), [expected_px, expected_px]);
                    let mut flat = Vec::new();
                    for clipped in &out.shapes {
                        push_shapes(&clipped.shape, &mut flat);
                    }
                    assert!(
                        !flat.is_empty(),
                        "iOS action icon {icon:?} (filled={filled}) must emit mesh"
                    );
                    out.textures_delta.clear();
                }
            }
        }
    }

    #[test]
    fn hd_settings_and_ui_icons_rasterize_at_exact_hidpi_resolution() {
        let icons = [
            HdIcon::UserCircle,
            HdIcon::Sync,
            HdIcon::Sliders,
            HdIcon::Bell { slashed: false },
            HdIcon::Bell { slashed: true },
            HdIcon::Eye { slashed: false },
            HdIcon::Eye { slashed: true },
            HdIcon::Lock,
            HdIcon::Search,
            HdIcon::Camera,
            HdIcon::Sticker,
            HdIcon::Mic { muted: false },
        ];
        let size = 16.0_f32;
        for dpi in [1.0_f32, 1.25, 1.5] {
            let ctx = egui::Context::default();
            ctx.set_pixels_per_point(dpi);
            let target_px = target_icon_px(size, dpi);
            for icon in icons {
                let tex = rasterize_hd_icon_texture(&ctx, icon, target_px);
                assert_eq!(
                    tex.resolution(),
                    [target_px as usize, target_px as usize],
                    "icon {icon:?} at dpi={dpi} must match exact physical pixel size"
                );
                // Sample rendered texture alpha profile directly from the SDF evaluation loop
                let n = target_px as usize;
                let px_unit = 2.0 / (target_px as f32);
                let mut opaque_px = 0usize;
                let mut aa_px = 0usize;
                for py in 0..n {
                    for px in 0..n {
                        let mut cov = 0.0_f32;
                        for sy in 0..4 {
                            let fy = (py as f32 + (sy as f32 + 0.5) * 0.25) / (n as f32) * 2.0 - 1.0;
                            for sx in 0..4 {
                                let fx = (px as f32 + (sx as f32 + 0.5) * 0.25) / (n as f32) * 2.0 - 1.0;
                                let d_px = icon.eval((fx, fy), px_unit) / px_unit;
                                cov += (0.5 - d_px * 1.35).clamp(0.0, 1.0);
                            }
                        }
                        let alpha = ((cov / 16.0).clamp(0.0, 1.0) * 255.0).round() as u8;
                        if alpha >= 200 {
                            opaque_px += 1;
                        } else if alpha > 0 {
                            aa_px += 1;
                        }
                    }
                }
                assert!(opaque_px > 0, "icon {icon:?} at dpi={dpi} must have solid interior strokes");
                assert!(aa_px > 0, "icon {icon:?} at dpi={dpi} must have smooth AA edges");
            }
        }
    }

    #[test]
    fn stroked_bubble_tail_bottom_edge_aligns_with_inside_frame_stroke() {
        let ctx = egui::Context::default();
        let rect = Rect::from_min_size(pos2(40.0, 20.0), Vec2::new(140.0, 38.0));
        let stroke = Stroke::new(1.25, Color32::BLACK);
        let expected_y = rect.bottom() - stroke.width * 0.5;

        for from_me in [true, false] {
            let dir = if from_me { 1.0_f32 } else { -1.0_f32 };
            let edge_x = if from_me { rect.right() } else { rect.left() };
            let expected_x = edge_x - dir * stroke.width * 0.5;

            let out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(260.0, 120.0))),
                    ..Default::default()
                },
                |ui| {
                    paint_bubble_tail_with_stroke(
                        ui.painter(),
                        rect,
                        from_me,
                        Color32::from_rgb(0xC9, 0x2A, 0x32),
                        stroke,
                    );
                },
            );
            let mut flat = Vec::new();
            for clipped in &out.shapes {
                push_shapes(&clipped.shape, &mut flat);
            }

            let mut found_bottom_segment = false;
            let mut found_curve_start = false;
            for shape in &flat {
                match shape {
                    egui::epaint::Shape::LineSegment { .. } => {
                        panic!("paint_bubble_tail_with_stroke must not emit LineSegment (causes pixel rounding notch)");
                    }
                    egui::epaint::Shape::Path(path) => {
                        for p in &path.points {
                            assert!(
                                p.y <= expected_y + 0.01,
                                "stroke path vertex ({:.3}, {:.3}) protrudes below expected y={expected_y:.3} (from_me={from_me})",
                                p.x,
                                p.y
                            );
                        }
                        if path.points.len() == 2
                            && (path.points[0].y - expected_y).abs() <= 0.01
                            && (path.points[1].y - expected_y).abs() <= 0.01
                        {
                            let tip_ok = if from_me {
                                path.points.iter().any(|p| p.x > rect.right())
                                    && path.points.iter().any(|p| p.x <= rect.right() - 18.0)
                            } else {
                                path.points.iter().any(|p| p.x < rect.left())
                                    && path.points.iter().any(|p| p.x >= rect.left() + 18.0)
                            };
                            if tip_ok {
                                found_bottom_segment = true;
                            }
                        } else if let Some(first) = path.points.first()
                            && (first.x - expected_x).abs() <= 0.01
                        {
                            found_curve_start = true;
                        }
                    }
                    _ => {}
                }
            }
            assert!(
                found_bottom_segment,
                "expected colinear bottom tail stroke path at y={expected_y:.3} (from_me={from_me})"
            );
            assert!(
                found_curve_start,
                "expected curved outer stroke starting at x={expected_x:.3} (from_me={from_me})"
            );
        }
    }

    #[test]
    fn stroked_bubble_tail_matches_frame_stroke_at_fractional_coords_and_hidpi() {
        use egui::emath::GuiRounding as _;

        let raw_rect = Rect::from_min_size(pos2(40.3, 20.4), Vec2::new(112.7, 34.3));
        let stroke = Stroke::new(1.1, Color32::BLACK);

        for dpi in [1.0_f32, 1.25, 1.5] {
            let rounded_rect = raw_rect.round_to_pixels(dpi);
            let expected_y = rounded_rect.bottom() - stroke.width * 0.5;

            for from_me in [true, false] {
                let dir = if from_me { 1.0_f32 } else { -1.0_f32 };
                let rounded_edge_x = if from_me {
                    rounded_rect.right()
                } else {
                    rounded_rect.left()
                };
                let expected_x = rounded_edge_x - dir * stroke.width * 0.5;

                let ctx = egui::Context::default();
                ctx.set_pixels_per_point(dpi);
                let out = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            pos2(0.0, 0.0),
                            Vec2::new(300.0, 140.0),
                        )),
                        ..Default::default()
                    },
                    |ui| {
                        paint_bubble_tail_with_stroke(
                            ui.painter(),
                            raw_rect,
                            from_me,
                            Color32::from_rgb(0xEF, 0xEC, 0xE4),
                            stroke,
                        );
                    },
                );
                let mut flat = Vec::new();
                for clipped in &out.shapes {
                    push_shapes(&clipped.shape, &mut flat);
                }

                let mut bottom_ok = false;
                let mut vert_ok = false;
                for shape in &flat {
                    if let egui::epaint::Shape::Path(path) = shape {
                        if path.points.len() == 2
                            && (path.points[0].y - expected_y).abs() <= 0.001
                            && (path.points[1].y - expected_y).abs() <= 0.001
                        {
                            bottom_ok = true;
                        }
                        if path.points.len() > 2
                            && let Some(first) = path.points.first()
                            && (first.x - expected_x).abs() <= 0.001
                        {
                            vert_ok = true;
                        }
                    }
                }
                assert!(
                    bottom_ok,
                    "dpi={dpi} from_me={from_me}: bottom tail path must match rounded y={expected_y:.4}"
                );
                assert!(
                    vert_ok,
                    "dpi={dpi} from_me={from_me}: outer curve must start at rounded x={expected_x:.4}"
                );
            }
        }
    }
}

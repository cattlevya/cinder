use crate::prefs::ThemeStyle;
use egui::{Color32, CornerRadius, Stroke, Visuals};
use std::path::{Path, PathBuf};

/// Ink & Bone editorial palette tuned to the hand-inked skull emblem with WCAG AA verified contrast (>= 4.5:1 text, >= 3:1 UI borders).
#[derive(Debug, Clone, Copy)]
pub struct WaPalette {
    pub bg_surface: Color32,
    pub bg_sidebar: Color32,
    pub bg_header: Color32,
    pub bg_elevated: Color32,
    pub bg_hover: Color32,
    pub bg_composer: Color32,
    pub bubble_incoming: Color32,
    pub bubble_outgoing: Color32,
    pub text_incoming: Color32,
    pub text_outgoing: Color32,
    pub text_outgoing_muted: Color32,
    pub selected_row_bg: Color32,
    pub selected_row_text: Color32,
    pub selected_row_muted: Color32,
    pub accent: Color32,
    pub accent_text: Color32,
    pub accent_soft: Color32,
    pub text_primary: Color32,
    pub text_muted: Color32,
    pub divider: Color32,
    pub border_interactive: Color32,
    pub quote_incoming_bg: Color32,
    pub quote_incoming_bar: Color32,
    pub link_incoming: Color32,
    pub link_outgoing: Color32,
    pub online_dot: Color32,
    pub read_tick: Color32,
    pub danger: Color32,
    pub danger_fill: Color32,
    pub success_fill: Color32,
    pub accent_indicator: Color32,
    pub warning: Color32,
}

impl WaPalette {
    pub fn light() -> Self {
        Self {
            bg_surface: Color32::from_rgb(0xFA, 0xF9, 0xF6),
            bg_sidebar: Color32::from_rgb(0xF1, 0xEF, 0xEA),
            bg_header: Color32::from_rgb(0xF6, 0xF5, 0xF0),
            bg_elevated: Color32::from_rgb(0xE6, 0xE3, 0xDC),
            bg_hover: Color32::from_rgb(0xDD, 0xD9, 0xD0),
            bg_composer: Color32::from_rgb(0xFA, 0xF9, 0xF6),
            bubble_incoming: Color32::from_rgb(0xEC, 0xEA, 0xE4),
            bubble_outgoing: Color32::from_rgb(0x1C, 0x1C, 0x1F),
            text_incoming: Color32::from_rgb(0x14, 0x14, 0x17),
            text_outgoing: Color32::WHITE,
            text_outgoing_muted: Color32::from_rgb(0xD6, 0xD4, 0xCE),
            selected_row_bg: Color32::from_rgb(0x1C, 0x1C, 0x1F),
            selected_row_text: Color32::WHITE,
            selected_row_muted: Color32::from_rgb(0xD6, 0xD4, 0xCE),
            accent: Color32::from_rgb(0x1C, 0x1C, 0x1F),
            accent_text: Color32::from_rgb(0x1C, 0x1C, 0x1F),
            accent_soft: Color32::from_rgb(0xE2, 0xDF, 0xD7),
            text_primary: Color32::from_rgb(0x14, 0x14, 0x17),
            text_muted: Color32::from_rgb(0x55, 0x53, 0x4E),
            divider: Color32::from_rgb(0xD9, 0xD6, 0xCE),
            // #6E6B64 passes >= 3:1 non-text contrast (4.63:1) against warm bone surfaces
            border_interactive: Color32::from_rgb(0x6E, 0x6B, 0x64),
            quote_incoming_bg: Color32::from_rgb(0xDF, 0xDC, 0xD4),
            quote_incoming_bar: Color32::from_rgb(0x1C, 0x1C, 0x1F),
            link_incoming: Color32::from_rgb(0x0B, 0x57, 0xA4),
            link_outgoing: Color32::from_rgb(0x8C, 0xC8, 0xFF),
            online_dot: Color32::from_rgb(0x16, 0x6B, 0x30),
            read_tick: Color32::from_rgb(0x1A, 0x52, 0x96),
            danger: Color32::from_rgb(0xB8, 0x1D, 0x24),
            danger_fill: Color32::from_rgb(0xB8, 0x1D, 0x24),
            success_fill: Color32::from_rgb(0x16, 0x6B, 0x30),
            accent_indicator: Color32::from_rgb(0x1C, 0x1C, 0x1F),
            warning: Color32::from_rgb(0x94, 0x42, 0x00),
        }
    }

    pub fn dark() -> Self {
        Self {
            bg_surface: Color32::from_rgb(0x12, 0x12, 0x14),
            bg_sidebar: Color32::from_rgb(0x19, 0x19, 0x1C),
            bg_header: Color32::from_rgb(0x16, 0x16, 0x19),
            bg_elevated: Color32::from_rgb(0x26, 0x26, 0x2A),
            bg_hover: Color32::from_rgb(0x30, 0x30, 0x35),
            bg_composer: Color32::from_rgb(0x19, 0x19, 0x1C),
            bubble_incoming: Color32::from_rgb(0x23, 0x23, 0x27),
            bubble_outgoing: Color32::from_rgb(0x3D, 0x3B, 0x38),
            text_incoming: Color32::from_rgb(0xF3, 0xF1, 0xEC),
            text_outgoing: Color32::WHITE,
            text_outgoing_muted: Color32::from_rgb(0xDC, 0xD9, 0xD0),
            selected_row_bg: Color32::from_rgb(0x3D, 0x3B, 0x38),
            selected_row_text: Color32::WHITE,
            selected_row_muted: Color32::from_rgb(0xDC, 0xD9, 0xD0),
            accent: Color32::from_rgb(0x3D, 0x3B, 0x38),
            accent_text: Color32::from_rgb(0xF0, 0xED, 0xE6),
            accent_soft: Color32::from_rgb(0x2B, 0x2A, 0x28),
            text_primary: Color32::from_rgb(0xF3, 0xF1, 0xEC),
            text_muted: Color32::from_rgb(0xA6, 0xA3, 0x9B),
            divider: Color32::from_rgb(0x32, 0x32, 0x36),
            // #8A867E passes >= 3:1 non-text contrast against dark ink surfaces
            border_interactive: Color32::from_rgb(0x8A, 0x86, 0x7E),
            quote_incoming_bg: Color32::from_rgb(0x2E, 0x2E, 0x33),
            quote_incoming_bar: Color32::from_rgb(0xD8, 0xD4, 0xCC),
            link_incoming: Color32::from_rgb(0x6C, 0xB8, 0xFF),
            link_outgoing: Color32::from_rgb(0x8F, 0xD0, 0xFF),
            online_dot: Color32::from_rgb(0x3A, 0xD1, 0x67),
            read_tick: Color32::from_rgb(0x72, 0xC2, 0xFA),
            danger: Color32::from_rgb(0xFF, 0x6E, 0x66),
            danger_fill: Color32::from_rgb(0xC4, 0x2B, 0x27),
            success_fill: Color32::from_rgb(0x17, 0x7D, 0x39),
            accent_indicator: Color32::from_rgb(0xF0, 0xED, 0xE6),
            warning: Color32::from_rgb(0xFF, 0xA2, 0x24),
        }
    }

    pub fn imessage_light() -> Self {
        Self {
            bg_surface: Color32::from_rgb(0xFF, 0xFF, 0xFF),
            bg_sidebar: Color32::from_rgb(0xF5, 0xF5, 0xF7),
            bg_header: Color32::from_rgb(0xFA, 0xFA, 0xFC),
            bg_elevated: Color32::from_rgb(0xE8, 0xE8, 0xED),
            bg_hover: Color32::from_rgb(0xEB, 0xEB, 0xF0),
            bg_composer: Color32::from_rgb(0xFF, 0xFF, 0xFF),
            bubble_incoming: Color32::from_rgb(0xE9, 0xE9, 0xEB),
            bubble_outgoing: Color32::from_rgb(0x00, 0x66, 0xD6),
            text_incoming: Color32::from_rgb(0x11, 0x11, 0x13),
            text_outgoing: Color32::WHITE,
            text_outgoing_muted: Color32::from_rgb(0xED, 0xF5, 0xFF),
            selected_row_bg: Color32::from_rgb(0x00, 0x66, 0xD6),
            selected_row_text: Color32::WHITE,
            selected_row_muted: Color32::from_rgb(0xED, 0xF5, 0xFF),
            accent: Color32::from_rgb(0x00, 0x66, 0xD6),
            accent_text: Color32::from_rgb(0x00, 0x5A, 0xC1),
            accent_soft: Color32::from_rgb(0xE5, 0xF0, 0xFF),
            text_primary: Color32::from_rgb(0x11, 0x11, 0x13),
            text_muted: Color32::from_rgb(0x5A, 0x5A, 0x5E),
            divider: Color32::from_rgb(0xDF, 0xDF, 0xE6),
            border_interactive: Color32::from_rgb(0x76, 0x76, 0x80),
            quote_incoming_bg: Color32::from_rgb(0xDC, 0xDC, 0xE2),
            quote_incoming_bar: Color32::from_rgb(0x00, 0x66, 0xD6),
            link_incoming: Color32::from_rgb(0x00, 0x55, 0xB8),
            link_outgoing: Color32::WHITE,
            online_dot: Color32::from_rgb(0x16, 0x73, 0x2D),
            read_tick: Color32::from_rgb(0x00, 0x5A, 0xC1),
            danger: Color32::from_rgb(0xB4, 0x00, 0x12),
            danger_fill: Color32::from_rgb(0xB4, 0x00, 0x12),
            success_fill: Color32::from_rgb(0x16, 0x73, 0x2D),
            accent_indicator: Color32::from_rgb(0x00, 0x5A, 0xC1),
            warning: Color32::from_rgb(0xA0, 0x44, 0x00),
        }
    }

    pub fn imessage_dark() -> Self {
        Self {
            bg_surface: Color32::from_rgb(0x1C, 0x1C, 0x1E),
            bg_sidebar: Color32::from_rgb(0x23, 0x23, 0x26),
            bg_header: Color32::from_rgb(0x20, 0x20, 0x22),
            bg_elevated: Color32::from_rgb(0x32, 0x32, 0x36),
            bg_hover: Color32::from_rgb(0x2E, 0x2E, 0x33),
            bg_composer: Color32::from_rgb(0x1C, 0x1C, 0x1E),
            bubble_incoming: Color32::from_rgb(0x2C, 0x2C, 0x2E),
            bubble_outgoing: Color32::from_rgb(0x0A, 0x5F, 0xD6),
            text_incoming: Color32::from_rgb(0xF5, 0xF5, 0xF7),
            text_outgoing: Color32::WHITE,
            text_outgoing_muted: Color32::from_rgb(0xED, 0xF5, 0xFF),
            selected_row_bg: Color32::from_rgb(0x0A, 0x5F, 0xD6),
            selected_row_text: Color32::WHITE,
            selected_row_muted: Color32::from_rgb(0xED, 0xF5, 0xFF),
            accent: Color32::from_rgb(0x0A, 0x5F, 0xD6),
            accent_text: Color32::from_rgb(0x5C, 0xA8, 0xFF),
            accent_soft: Color32::from_rgb(0x19, 0x32, 0x52),
            text_primary: Color32::from_rgb(0xF5, 0xF5, 0xF7),
            text_muted: Color32::from_rgb(0xA1, 0xA1, 0xA6),
            divider: Color32::from_rgb(0x3A, 0x3A, 0x40),
            border_interactive: Color32::from_rgb(0x84, 0x84, 0x8E),
            quote_incoming_bg: Color32::from_rgb(0x30, 0x30, 0x36),
            quote_incoming_bar: Color32::from_rgb(0x5A, 0x9C, 0xFF),
            link_incoming: Color32::from_rgb(0x66, 0xB2, 0xFF),
            link_outgoing: Color32::WHITE,
            online_dot: Color32::from_rgb(0x30, 0xD1, 0x58),
            read_tick: Color32::from_rgb(0x5A, 0xC8, 0xFA),
            danger: Color32::from_rgb(0xFF, 0x69, 0x61),
            danger_fill: Color32::from_rgb(0xC4, 0x2B, 0x27),
            success_fill: Color32::from_rgb(0x17, 0x7D, 0x39),
            accent_indicator: Color32::from_rgb(0x5C, 0xA8, 0xFF),
            warning: Color32::from_rgb(0xFF, 0x9F, 0x0A),
        }
    }

    pub fn for_style(style: ThemeStyle, dark_mode: bool) -> Self {
        match (style, dark_mode) {
            (ThemeStyle::SkullIcon, false) => Self::light(),
            (ThemeStyle::SkullIcon, true) => Self::dark(),
            (ThemeStyle::IMessage, false) => Self::imessage_light(),
            (ThemeStyle::IMessage, true) => Self::imessage_dark(),
        }
    }
}

/// Loads native Windows Segoe UI (regular, bold, italic, bold italic) and Consolas fonts for rich desktop typography.
fn is_valid_font_header(bytes: &[u8]) -> bool {
    bytes.len() >= 12
        && matches!(
            &bytes[..4],
            [0x00, 0x01, 0x00, 0x00] | b"OTTO" | b"true" | b"ttcf"
        )
}

/// Locates an installed iOS `AppleColorEmoji.ttf` runtime font asset if present.
pub fn find_ios_emoji_font_path() -> Option<PathBuf> {
    const REL_PATHS: &[&str] = &[
        "assets/fonts/AppleColorEmoji.ttf",
        "data/fonts/AppleColorEmoji.ttf",
    ];
    let mut candidates: Vec<PathBuf> = Vec::with_capacity(6);
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        for rel in REL_PATHS {
            candidates.push(dir.join(rel));
        }
    }
    for rel in REL_PATHS {
        candidates.push(PathBuf::from(rel));
    }
    if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
        candidates.push(
            PathBuf::from(local_app_data)
                .join("Microsoft")
                .join("Windows")
                .join("Fonts")
                .join("AppleColorEmoji.ttf"),
        );
    }
    candidates.push(PathBuf::from(r"C:\Windows\Fonts\AppleColorEmoji.ttf"));

    candidates
        .into_iter()
        .find(|p| std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() >= 1_000_000))
}

pub fn configure_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let base_prop = fonts
        .families
        .get(&egui::FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();

    let mut has_segoe = false;
    if let Ok(bytes) = std::fs::read(Path::new(r"C:\Windows\Fonts\segoeui.ttf")) {
        fonts.font_data.insert(
            "segoe_ui".to_owned(),
            std::sync::Arc::new(egui::FontData::from_owned(bytes)),
        );
        if let Some(family) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
            family.insert(0, "segoe_ui".to_owned());
        }
        has_segoe = true;
    }

    let ios_emoji_rasterizer = find_ios_emoji_font_path()
        .and_then(|emoji_path| std::fs::read(&emoji_path).ok())
        .filter(|bytes| is_valid_font_header(bytes))
        .and_then(|bytes| crate::ui::ios_emoji::build_ios_emoji_rasterizer(std::sync::Arc::from(bytes)));

    let register_variant = |fonts: &mut egui::FontDefinitions,
                            family_name: &str,
                            font_key: &str,
                            paths: &[&str]| {
        let mut chain = Vec::with_capacity(base_prop.len() + 3);
        for path_str in paths {
            if let Ok(bytes) = std::fs::read(Path::new(path_str)) {
                fonts.font_data.insert(
                    font_key.to_owned(),
                    std::sync::Arc::new(egui::FontData::from_owned(bytes)),
                );
                chain.push(font_key.to_owned());
                break;
            }
        }
        if has_segoe {
            chain.push("segoe_ui".to_owned());
        }
        chain.extend(base_prop.iter().cloned());
        fonts
            .families
            .insert(egui::FontFamily::Name(family_name.into()), chain);
    };

    register_variant(
        &mut fonts,
        "wa_bold",
        "segoe_ui_bold",
        &[r"C:\Windows\Fonts\segoeuib.ttf", r"C:\Windows\Fonts\seguisb.ttf"],
    );
    register_variant(
        &mut fonts,
        "wa_italic",
        "segoe_ui_italic",
        &[r"C:\Windows\Fonts\segoeuii.ttf"],
    );
    register_variant(
        &mut fonts,
        "wa_bold_italic",
        "segoe_ui_bold_italic",
        &[r"C:\Windows\Fonts\segoeuiz.ttf", r"C:\Windows\Fonts\seguisbi.ttf"],
    );

    let mono_paths = [
        r"C:\Windows\Fonts\consola.ttf",
        r"C:\Windows\Fonts\CascadiaMono.ttf",
    ];
    let mut mono_loaded = false;
    for path_str in mono_paths {
        if let Ok(bytes) = std::fs::read(Path::new(path_str)) {
            fonts.font_data.insert(
                "wa_mono".to_owned(),
                std::sync::Arc::new(egui::FontData::from_owned(bytes)),
            );
            mono_loaded = true;
            break;
        }
    }
    if let Some(mono_family) = fonts.families.get_mut(&egui::FontFamily::Monospace) {
        let mut insert_at = 0;
        if mono_loaded {
            mono_family.insert(0, "wa_mono".to_owned());
            insert_at = 1;
        }
        if has_segoe {
            mono_family.insert(insert_at, "segoe_ui".to_owned());
        }
    }

    ctx.set_fonts(fonts);
    if let Some(rasterizer) = ios_emoji_rasterizer {
        ctx.add_glyph_rasterizer(rasterizer);
    }
    let key = ctx.viewport_id().0.with("wa_fonts_ready");
    ctx.data_mut(|d| d.insert_temp(key, true));
}

/// Returns the matching font id for rich WhatsApp text variants, falling back cleanly in headless tests.
pub fn wa_font_id(
    ctx: &egui::Context,
    size: f32,
    bold: bool,
    italic: bool,
    mono: bool,
) -> egui::FontId {
    if mono {
        return egui::FontId::monospace((size - 0.5).max(10.0));
    }
    let key = ctx.viewport_id().0.with("wa_fonts_ready");
    let fonts_ready = ctx.data(|d| d.get_temp::<bool>(key).unwrap_or(false));
    if !fonts_ready {
        return egui::FontId::proportional(size);
    }
    let family = match (bold, italic) {
        (true, true) => egui::FontFamily::Name("wa_bold_italic".into()),
        (true, false) => egui::FontFamily::Name("wa_bold".into()),
        (false, true) => egui::FontFamily::Name("wa_italic".into()),
        (false, false) => egui::FontFamily::Proportional,
    };
    egui::FontId::new(size, family)
}

#[cfg(test)]
pub fn apply_theme(ctx: &egui::Context, dark_mode: bool) -> WaPalette {
    apply_theme_with_style(ctx, ThemeStyle::SkullIcon, dark_mode)
}

pub fn apply_theme_with_style(
    ctx: &egui::Context,
    style: ThemeStyle,
    dark_mode: bool,
) -> WaPalette {
    let pal = WaPalette::for_style(style, dark_mode);

    let mut visuals = if dark_mode {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    visuals.panel_fill = pal.bg_surface;
    visuals.window_fill = pal.bg_surface;
    visuals.window_stroke = Stroke::new(1.0, pal.divider);
    visuals.extreme_bg_color = pal.bg_surface;
    visuals.faint_bg_color = pal.bg_sidebar;
    visuals.widgets.noninteractive.bg_fill = pal.bg_sidebar;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, pal.divider);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, pal.text_primary);
    visuals.widgets.inactive.bg_fill = pal.bg_elevated;
    visuals.widgets.inactive.corner_radius = CornerRadius::same(8);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, pal.border_interactive);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, pal.text_primary);
    visuals.widgets.hovered.bg_fill = pal.bg_hover;
    visuals.widgets.hovered.corner_radius = CornerRadius::same(8);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.5, pal.accent);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, pal.text_primary);
    visuals.widgets.active.bg_fill = pal.accent_soft;
    visuals.widgets.active.corner_radius = CornerRadius::same(8);
    visuals.widgets.active.bg_stroke = Stroke::new(2.0, pal.accent);
    match (style, dark_mode) {
        (ThemeStyle::SkullIcon, true) => {
            visuals.selection.bg_fill = Color32::from_rgb(0x4D, 0x4A, 0x45);
            visuals.selection.stroke = Stroke::new(1.0, Color32::WHITE);
        }
        (ThemeStyle::SkullIcon, false) => {
            visuals.selection.bg_fill = Color32::from_rgb(0xD5, 0xD1, 0xC8);
            visuals.selection.stroke = Stroke::new(1.0, Color32::from_rgb(0x14, 0x14, 0x17));
        }
        (ThemeStyle::IMessage, true) => {
            visuals.selection.bg_fill = Color32::from_rgb(0x2B, 0x6C, 0xD9);
            visuals.selection.stroke = Stroke::new(1.0, Color32::WHITE);
        }
        (ThemeStyle::IMessage, false) => {
            visuals.selection.bg_fill = Color32::from_rgb(0xB8, 0xD8, 0xFF);
            visuals.selection.stroke = Stroke::new(1.0, Color32::from_rgb(0x0B, 0x1A, 0x33));
        }
    }
    ctx.set_theme(if dark_mode {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    });
    ctx.all_styles_mut(|s| {
        s.animation_time = 0.16;
        s.spacing.button_padding = egui::Vec2::new(8.0, 4.0);
        s.spacing.scroll.bar_width = 6.0;
        s.visuals = visuals.clone();
    });
    ctx.options_mut(|opt| {
        opt.max_passes = std::num::NonZeroUsize::new(3).expect("non-zero max_passes");
    });

    pal
}

/// Deterministic fallback avatar color tuned for white initial text readability.
pub fn avatar_color(jid: &str) -> Color32 {
    const COLORS: [Color32; 6] = [
        Color32::from_rgb(0x2B, 0x2A, 0x28),
        Color32::from_rgb(0x1E, 0x60, 0x3A),
        Color32::from_rgb(0x2C, 0x49, 0x75),
        Color32::from_rgb(0x8F, 0x28, 0x34),
        Color32::from_rgb(0x8F, 0x4B, 0x14),
        Color32::from_rgb(0x1C, 0x5C, 0x66),
    ];
    let hash = jid
        .bytes()
        .fold(0usize, |acc, b| acc.wrapping_mul(31).wrapping_add(b as usize));
    COLORS[hash % COLORS.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn relative_luminance(c: Color32) -> f64 {
        fn channel(v: u8) -> f64 {
            let s = f64::from(v) / 255.0;
            if s <= 0.03928 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        }
        0.2126 * channel(c.r()) + 0.7152 * channel(c.g()) + 0.0722 * channel(c.b())
    }

    fn contrast_ratio(a: Color32, b: Color32) -> f64 {
        let la = relative_luminance(a);
        let lb = relative_luminance(b);
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

    #[test]
    fn text_selection_colors_keep_wcag_aa_contrast_in_light_and_dark() {
        for style in [ThemeStyle::SkullIcon, ThemeStyle::IMessage] {
            for dark in [false, true] {
                let ctx = egui::Context::default();
                let _ = apply_theme_with_style(&ctx, style, dark);
                let theme = if dark {
                    egui::Theme::Dark
                } else {
                    egui::Theme::Light
                };
                let sel = ctx.style_of(theme).visuals.selection;
                assert_ne!(sel.bg_fill, sel.stroke.color);
                let ratio = contrast_ratio(sel.bg_fill, sel.stroke.color);
                assert!(
                    ratio >= 4.5,
                    "style={style:?} dark={dark} selection contrast {ratio:.2} must be >= 4.5"
                );
            }
        }
    }

    #[test]
    fn theme_divider_applies_consistently_to_both_styles_and_window_stroke() {
        for style in [ThemeStyle::SkullIcon, ThemeStyle::IMessage] {
            for dark in [false, true] {
                let ctx = egui::Context::default();
                let pal = apply_theme_with_style(&ctx, style, dark);
                for target in [egui::Theme::Light, egui::Theme::Dark] {
                    let vis = &ctx.style_of(target).visuals;
                    assert_eq!(vis.widgets.noninteractive.bg_stroke.color, pal.divider);
                    assert_eq!(vis.window_stroke.color, pal.divider);
                    assert_eq!(vis.widgets.noninteractive.bg_stroke.width, 1.0);
                }
            }
        }
    }

    #[test]
    fn all_palette_text_and_border_contrasts_pass_wcag_aa() {
        for (mode, pal) in [
            ("skull_light", WaPalette::for_style(ThemeStyle::SkullIcon, false)),
            ("skull_dark", WaPalette::for_style(ThemeStyle::SkullIcon, true)),
            ("imessage_light", WaPalette::for_style(ThemeStyle::IMessage, false)),
            ("imessage_dark", WaPalette::for_style(ThemeStyle::IMessage, true)),
        ] {
            for (bg_name, bg) in [
                ("bg_surface", pal.bg_surface),
                ("bg_sidebar", pal.bg_sidebar),
                ("bubble_incoming", pal.bubble_incoming),
            ] {
                for (fg_name, fg) in [
                    ("text_primary", pal.text_primary),
                    ("text_muted", pal.text_muted),
                    ("accent_text", pal.accent_text),
                    ("danger", pal.danger),
                    ("warning", pal.warning),
                    ("online_dot", pal.online_dot),
                    ("read_tick", pal.read_tick),
                ] {
                    let ratio = contrast_ratio(fg, bg);
                    assert!(
                        ratio >= 4.5,
                        "{mode} {fg_name} on {bg_name} contrast {ratio:.2} < 4.5"
                    );
                }
            }
            for (fg_name, fg) in [
                ("text_outgoing", pal.text_outgoing),
                ("text_outgoing_muted", pal.text_outgoing_muted),
            ] {
                let ratio = contrast_ratio(fg, pal.bubble_outgoing);
                assert!(
                    ratio >= 4.5,
                    "{mode} {fg_name} on bubble_outgoing contrast {ratio:.2} < 4.5"
                );
            }
            let incoming_link_ratio = contrast_ratio(pal.link_incoming, pal.bubble_incoming);
            assert!(
                incoming_link_ratio >= 4.5,
                "{mode} link_incoming on bubble_incoming contrast {incoming_link_ratio:.2} < 4.5"
            );
            let outgoing_link_ratio = contrast_ratio(pal.link_outgoing, pal.bubble_outgoing);
            assert!(
                outgoing_link_ratio >= 4.5,
                "{mode} link_outgoing on bubble_outgoing contrast {outgoing_link_ratio:.2} < 4.5"
            );
            let chip_ratio = contrast_ratio(pal.accent_text, pal.accent_soft);
            assert!(
                chip_ratio >= 4.5,
                "{mode} accent_text on accent_soft contrast {chip_ratio:.2} < 4.5"
            );
            for (bg_name, bg) in [("bg_surface", pal.bg_surface), ("bg_sidebar", pal.bg_sidebar)] {
                let b_ratio = contrast_ratio(pal.border_interactive, bg);
                assert!(
                    b_ratio >= 3.0,
                    "{mode} border_interactive on {bg_name} contrast {b_ratio:.2} < 3.0"
                );
                let ind_ratio = contrast_ratio(pal.accent_indicator, bg);
                assert!(
                    ind_ratio >= 3.0,
                    "{mode} accent_indicator on {bg_name} contrast {ind_ratio:.2} < 3.0"
                );
            }
            assert!(
                contrast_ratio(Color32::WHITE, pal.danger_fill) >= 4.5,
                "{mode} white on danger_fill contrast < 4.5"
            );
            assert!(
                contrast_ratio(Color32::WHITE, pal.success_fill) >= 4.5,
                "{mode} white on success_fill contrast < 4.5"
            );
            for (fg_name, fg) in [("text_muted", pal.text_muted), ("danger", pal.danger)] {
                let q_ratio = contrast_ratio(fg, pal.quote_incoming_bg);
                assert!(
                    q_ratio >= 4.5,
                    "{mode} {fg_name} on quote_incoming_bg contrast {q_ratio:.2} < 4.5"
                );
            }
        }
    }

    #[test]
    fn ios_apple_emoji_font_loads_and_rasterizes_color_reaction_emojis() {
        let Some(font_path) = find_ios_emoji_font_path() else {
            return;
        };
        let bytes = std::fs::read(&font_path).expect("read AppleColorEmoji.ttf");
        assert!(
            is_valid_font_header(&bytes),
            "Invalid font header for {:?}",
            font_path
        );

        let ctx = egui::Context::default();
        configure_fonts(&ctx);
        let out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::pos2(0.0, 0.0),
                    egui::Vec2::new(360.0, 120.0),
                )),
                ..Default::default()
            },
            |ui| {
                ui.add(egui::Label::new(
                    egui::RichText::new("👍 ❤️ 😂 😮 😢 🙏").size(22.0),
                ));
                ui.add(egui::Label::new(
                    egui::RichText::new("Hello 123").size(14.0),
                ));
            },
        );

        let has_emoji_galley = out.shapes.iter().any(|c| match &c.shape {
            egui::epaint::Shape::Text(t) => {
                t.galley.text().contains('😂')
                    && t.galley.size().x > 80.0
                    && t.galley.size().y >= 18.0
            }
            _ => false,
        });
        assert!(
            has_emoji_galley,
            "Expected laid-out reaction emoji galley with visible bounds"
        );

        let has_ascii_galley = out.shapes.iter().any(|c| match &c.shape {
            egui::epaint::Shape::Text(t) => {
                t.galley.text() == "Hello 123"
                    && t.galley.size().x > 30.0
                    && t.galley.size().y >= 12.0
            }
            _ => false,
        });
        assert!(
            has_ascii_galley,
            "Expected normal ASCII text 'Hello 123' to lay out cleanly alongside iOS emojis"
        );

        let color_pixel_count: usize = out
            .textures_delta
            .set
            .iter()
            .flat_map(|(_, deltas)| deltas.iter())
            .map(|delta| match &delta.image {
                egui::ImageData::Color(color_img) => color_img
                    .pixels()
                    .iter()
                    .filter(|px| px.a() > 128 && (px.r() != px.g() || px.g() != px.b()))
                    .count(),
            })
            .sum();
        assert!(
            color_pixel_count > 50,
            "Expected epaint font atlas to contain rasterized full-color iOS emoji pixels (got {color_pixel_count})"
        );
    }
}

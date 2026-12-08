use crate::prefs::{BubbleStyle, ThemeStyle};
use crate::ui::theme::WaPalette;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BadgePalette {
    pub bg: [u8; 3],
    pub fg: [u8; 3],
    pub ring: [u8; 3],
}

pub fn badge_colors_for_theme(
    theme_style: ThemeStyle,
    dark_mode: bool,
    bubble_style: BubbleStyle,
) -> BadgePalette {
    let ring = if dark_mode {
        match theme_style {
            ThemeStyle::IMessage => [0x1C, 0x1C, 0x1E],
            ThemeStyle::SkullIcon => [0x16, 0x16, 0x19],
        }
    } else {
        [0xFA, 0xF9, 0xF6]
    };
    let fg = [0xFF, 0xFF, 0xFF];
    let bg = match bubble_style {
        BubbleStyle::Ladybug => [0xC9, 0x2A, 0x32],
        BubbleStyle::Blossom => [0xB3, 0x36, 0x67],
        BubbleStyle::SketchNote => [0x1D, 0x60, 0x91],
        BubbleStyle::CharcoalCat => [0xB8, 0x4A, 0x18],
        BubbleStyle::BoneSkull => [0xC4, 0x2B, 0x27],
        BubbleStyle::Default => match theme_style {
            ThemeStyle::IMessage => {
                if dark_mode {
                    [0x0A, 0x5F, 0xD6]
                } else {
                    [0x00, 0x66, 0xD6]
                }
            }
            ThemeStyle::SkullIcon => {
                let pal = WaPalette::for_style(theme_style, dark_mode);
                [pal.danger_fill.r(), pal.danger_fill.g(), pal.danger_fill.b()]
            }
        },
    };
    BadgePalette { bg, fg, ring }
}

pub fn format_badge_label(unread_count: u32) -> Option<String> {
    match unread_count {
        0 => None,
        1..=99 => Some(unread_count.to_string()),
        _ => Some("99+".to_string()),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    Show,
    TogglePrivacy,
    ToggleMute,
    LockNow,
    OpenSettings,
    Quit,
}

pub struct AppTray {
    _tray: TrayIcon,
    show_id: MenuId,
    privacy_item: CheckMenuItem,
    mute_item: CheckMenuItem,
    lock_id: MenuId,
    settings_id: MenuId,
    quit_id: MenuId,
    last_badge_state: Option<(u32, BadgePalette)>,
    last_tooltip_unread: u32,
}

impl AppTray {
    pub fn new(initial_muted: bool, initial_privacy: bool) -> anyhow::Result<Self> {
        let (rgba, width, height) = generate_app_icon_rgba(32, false);
        let icon = Icon::from_rgba(rgba, width, height)?;

        let menu = Menu::new();
        let show_item = MenuItem::new("Show Cinder", true, None);
        let privacy_item =
            CheckMenuItem::new("Privacy Blur (Ctrl+Shift+P)", true, initial_privacy, None);
        let mute_item = CheckMenuItem::new("Mute Notifications", true, initial_muted, None);
        let lock_item = MenuItem::new("Lock App", true, None);
        let settings_item = MenuItem::new("Settings...", true, None);
        let quit_item = MenuItem::new("Quit", true, None);

        let show_id = show_item.id().clone();
        let lock_id = lock_item.id().clone();
        let settings_id = settings_item.id().clone();
        let quit_id = quit_item.id().clone();

        menu.append(&show_item)?;
        menu.append(&privacy_item)?;
        menu.append(&mute_item)?;
        menu.append(&PredefinedMenuItem::separator())?;
        menu.append(&lock_item)?;
        menu.append(&settings_item)?;
        menu.append(&PredefinedMenuItem::separator())?;
        menu.append(&quit_item)?;

        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("Cinder")
            .with_icon(icon)
            .build()?;

        Ok(Self {
            _tray: tray,
            show_id,
            privacy_item,
            mute_item,
            lock_id,
            settings_id,
            quit_id,
            last_badge_state: None,
            last_tooltip_unread: 0,
        })
    }

    pub fn set_muted(&self, muted: bool) {
        self.mute_item.set_checked(muted);
    }

    pub fn set_privacy(&self, on: bool) {
        self.privacy_item.set_checked(on);
    }

    pub fn set_unread_badge(&mut self, unread: u32, show: bool, badge: BadgePalette) {
        let effective = if show { unread } else { 0 };
        let next_state = (effective, badge);
        if self.last_badge_state != Some(next_state) {
            self.last_badge_state = Some(next_state);
            let (rgba, w, h) = generate_app_icon_with_badge_rgba(32, effective, badge);
            if let Ok(ic) = Icon::from_rgba(rgba, w, h) {
                let _ = self._tray.set_icon(Some(ic));
            }
        }
        if effective != self.last_tooltip_unread {
            self.last_tooltip_unread = effective;
            let tip = if effective == 0 {
                "Cinder".to_string()
            } else if effective == 1 {
                "Cinder (1 unread message)".to_string()
            } else {
                format!("Cinder ({effective} unread messages)")
            };
            let _ = self._tray.set_tooltip(Some(tip));
        }
    }

    pub fn poll(&self) -> Option<TrayAction> {
        while let Ok(event) = MenuEvent::receiver().try_recv() {
            if event.id == self.show_id {
                return Some(TrayAction::Show);
            }
            if event.id == self.privacy_item.id() {
                return Some(TrayAction::TogglePrivacy);
            }
            if event.id == self.mute_item.id() {
                return Some(TrayAction::ToggleMute);
            }
            if event.id == self.lock_id {
                return Some(TrayAction::LockNow);
            }
            if event.id == self.settings_id {
                return Some(TrayAction::OpenSettings);
            }
            if event.id == self.quit_id {
                return Some(TrayAction::Quit);
            }
        }
        while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
            if matches!(
                ev,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }
            ) {
                return Some(TrayAction::Show);
            }
        }
        None
    }
}

const APP_ICON_PNG: &[u8] = include_bytes!("../assets/cinder-icon.png");

fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch {
        '0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        '2' => [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111],
        '3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
        '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        '6' => [0b01110, 0b10000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
        '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00001, 0b01110],
        '+' => [0b00000, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0b00000],
        _ => [0; 7],
    }
}

fn blend_rgba_pixel(dst: &mut [u8], src: [u8; 3], cov: f32) {
    let a = cov.clamp(0.0, 1.0);
    if a <= 0.001 {
        return;
    }
    let inv = 1.0 - a;
    let dst_a = dst[3] as f32 / 255.0;
    let out_a = a + dst_a * inv;
    if out_a <= 1e-5 {
        dst.copy_from_slice(&[0, 0, 0, 0]);
        return;
    }
    for ch in 0..3 {
        let premul = src[ch] as f32 * a + (dst[ch] as f32 * dst_a) * inv;
        dst[ch] = (premul / out_a).round().clamp(0.0, 255.0) as u8;
    }
    dst[3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
}

fn badge_font_bytes() -> Option<&'static [u8]> {
    static FONT_CACHE: std::sync::OnceLock<Option<Vec<u8>>> = std::sync::OnceLock::new();
    FONT_CACHE
        .get_or_init(|| {
            const CANDIDATES: &[&str] = &[
                r"C:\Windows\Fonts\segoeuib.ttf",
                r"C:\Windows\Fonts\seguisb.ttf",
                r"C:\Windows\Fonts\arialbd.ttf",
                "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
                "/System/Library/Fonts/Supplemental/Arial Bold.ttf",
            ];
            for path in CANDIDATES {
                if let Ok(bytes) = std::fs::read(path) {
                    return Some(bytes);
                }
            }
            None
        })
        .as_deref()
}

struct BadgeOutlinePen {
    segs: Vec<[f32; 4]>,
    start: [f32; 2],
    cur: [f32; 2],
    has_contour: bool,
}

impl BadgeOutlinePen {
    fn new() -> Self {
        Self {
            segs: Vec::new(),
            start: [0.0, 0.0],
            cur: [0.0, 0.0],
            has_contour: false,
        }
    }

    fn close_open_contour(&mut self) {
        if self.has_contour {
            if (self.cur[0] - self.start[0]).abs() > 1e-4
                || (self.cur[1] - self.start[1]).abs() > 1e-4
            {
                self.segs
                    .push([self.cur[0], self.cur[1], self.start[0], self.start[1]]);
            }
            self.cur = self.start;
            self.has_contour = false;
        }
    }
}

impl skrifa::outline::OutlinePen for BadgeOutlinePen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.close_open_contour();
        let py = -y;
        self.start = [x, py];
        self.cur = [x, py];
        self.has_contour = true;
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let py = -y;
        self.segs.push([self.cur[0], self.cur[1], x, py]);
        self.cur = [x, py];
    }

    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        const STEPS: usize = 10;
        let p0 = self.cur;
        let p1 = [cx0, -cy0];
        let p2 = [x, -y];
        let mut prev = p0;
        for i in 1..=STEPS {
            let t = (i as f32) / (STEPS as f32);
            let u = 1.0 - t;
            let nx = u * u * p0[0] + 2.0 * u * t * p1[0] + t * t * p2[0];
            let ny = u * u * p0[1] + 2.0 * u * t * p1[1] + t * t * p2[1];
            self.segs.push([prev[0], prev[1], nx, ny]);
            prev = [nx, ny];
        }
        self.cur = p2;
    }

    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        const STEPS: usize = 12;
        let p0 = self.cur;
        let p1 = [cx0, -cy0];
        let p2 = [cx1, -cy1];
        let p3 = [x, -y];
        let mut prev = p0;
        for i in 1..=STEPS {
            let t = (i as f32) / (STEPS as f32);
            let u = 1.0 - t;
            let w0 = u * u * u;
            let w1 = 3.0 * u * u * t;
            let w2 = 3.0 * u * t * t;
            let w3 = t * t * t;
            let nx = w0 * p0[0] + w1 * p1[0] + w2 * p2[0] + w3 * p3[0];
            let ny = w0 * p0[1] + w1 * p1[1] + w2 * p2[1] + w3 * p3[1];
            self.segs.push([prev[0], prev[1], nx, ny]);
            prev = [nx, ny];
        }
        self.cur = p3;
    }

    fn close(&mut self) {
        self.close_open_contour();
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_badge_label_ttf(
    data: &mut [u8],
    size: u32,
    label: &str,
    cx: f32,
    cy: f32,
    max_w: f32,
    max_h: f32,
    fg: [u8; 3],
) -> bool {
    use skrifa::MetadataProvider as _;
    use skrifa::instance::{LocationRef, Size};
    use skrifa::outline::DrawSettings;

    let Some(bytes) = badge_font_bytes() else {
        return false;
    };
    let Ok(font) = skrifa::FontRef::new(bytes) else {
        return false;
    };

    const UNIT_PX: f32 = 64.0;
    let charmap = font.charmap();
    let outlines = font.outline_glyphs();
    let metrics = font.glyph_metrics(Size::new(UNIT_PX), LocationRef::default());
    let chars: Vec<char> = label.chars().collect();
    if chars.is_empty() {
        return false;
    }

    let tracking = if chars.len() >= 2 {
        -0.025 * UNIT_PX
    } else {
        0.0
    };
    let mut glyph_segs: Vec<(char, Vec<[f32; 4]>, f32, f32)> = Vec::with_capacity(chars.len());
    let mut pen_x = 0.0_f32;
    let mut digit_min_y = f32::INFINITY;
    let mut digit_max_y = f32::NEG_INFINITY;

    for (idx, &ch) in chars.iter().enumerate() {
        let Some(gid) = charmap.map(ch) else {
            return false;
        };
        let Some(glyph) = outlines.get(gid) else {
            return false;
        };
        let mut pen = BadgeOutlinePen::new();
        if glyph
            .draw(DrawSettings::unhinted(Size::new(UNIT_PX), LocationRef::default()), &mut pen)
            .is_err()
        {
            return false;
        }
        pen.close_open_contour();
        if pen.segs.is_empty() {
            return false;
        }

        let adv = metrics.advance_width(gid).unwrap_or(UNIT_PX * 0.56);
        let gscale = if chars.len() >= 3 && ch == '+' { 0.80 } else { 1.0 };
        if ch != '+' {
            for s in &pen.segs {
                digit_min_y = digit_min_y.min(s[1]).min(s[3]);
                digit_max_y = digit_max_y.max(s[1]).max(s[3]);
            }
        }
        let g_cx = pen_x + adv * 0.5 * gscale;
        glyph_segs.push((ch, pen.segs, pen_x, gscale));
        let _ = g_cx;
        pen_x += adv * gscale;
        if idx + 1 < chars.len() {
            pen_x += tracking;
        }
    }

    let digit_cy = if digit_min_y.is_finite() && digit_max_y.is_finite() {
        (digit_min_y + digit_max_y) * 0.5
    } else {
        -UNIT_PX * 0.36
    };

    let mut all_segs: Vec<[f32; 4]> = Vec::new();
    for (ch, segs, x_off, gscale) in glyph_segs {
        let mut min_y = f32::INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        let mut min_x = f32::INFINITY;
        for s in &segs {
            min_x = min_x.min(s[0]).min(s[2]);
            min_y = min_y.min(s[1]).min(s[3]);
            max_y = max_y.max(s[1]).max(s[3]);
        }
        let local_cy = if ch == '+' {
            (min_y + max_y) * 0.5
        } else {
            digit_cy
        };
        let y_shift = if ch == '+' {
            digit_cy - local_cy * gscale
        } else {
            0.0
        };
        let x_pivot = min_x.min(0.0);
        for s in segs {
            all_segs.push([
                x_off + (s[0] - x_pivot) * gscale + x_pivot * gscale,
                s[1] * gscale + y_shift,
                x_off + (s[2] - x_pivot) * gscale + x_pivot * gscale,
                s[3] * gscale + y_shift,
            ]);
        }
    }

    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for s in &all_segs {
        min_x = min_x.min(s[0]).min(s[2]);
        max_x = max_x.max(s[0]).max(s[2]);
        min_y = min_y.min(s[1]).min(s[3]);
        max_y = max_y.max(s[1]).max(s[3]);
    }
    let ink_w = (max_x - min_x).max(1e-3);
    let ink_h = (max_y - min_y).max(1e-3);
    let fit_scale = (max_w / ink_w).min(max_h / ink_h);
    let tx = cx - (min_x + max_x) * 0.5 * fit_scale;
    let ty = cy - (min_y + max_y) * 0.5 * fit_scale;

    for s in &mut all_segs {
        s[0] = s[0] * fit_scale + tx;
        s[1] = s[1] * fit_scale + ty;
        s[2] = s[2] * fit_scale + tx;
        s[3] = s[3] * fit_scale + ty;
    }

    let dst_min_x = (min_x * fit_scale + tx).floor().max(0.0) as u32;
    let dst_max_x = ((max_x * fit_scale + tx).ceil() as u32).min(size);
    let dst_min_y = (min_y * fit_scale + ty).floor().max(0.0) as u32;
    let dst_max_y = ((max_y * fit_scale + ty).ceil() as u32).min(size);

    const SUBROWS: usize = 8;
    let crisp_gain = if size <= 24 { 1.12_f32 } else { 1.0_f32 };
    let mut row_cov = vec![0.0_f32; size as usize];
    let mut crossings: Vec<(f32, i32)> = Vec::new();

    for py in dst_min_y..dst_max_y {
        row_cov[dst_min_x as usize..dst_max_x as usize].fill(0.0);
        for sub in 0..SUBROWS {
            let sy = py as f32 + (sub as f32 + 0.5) / (SUBROWS as f32);
            crossings.clear();
            for s in &all_segs {
                let (x0, y0, x1, y1) = (s[0], s[1], s[2], s[3]);
                if (y0 <= sy && y1 > sy) || (y1 <= sy && y0 > sy) {
                    let t = (sy - y0) / (y1 - y0);
                    let xc = x0 + t * (x1 - x0);
                    let dir = if y1 > y0 { 1 } else { -1 };
                    crossings.push((xc, dir));
                }
            }
            if crossings.is_empty() {
                continue;
            }
            crossings.sort_by(|a, b| a.0.total_cmp(&b.0));

            let mut winding = 0i32;
            let mut prev_x = crossings[0].0;
            for &(xc, dir) in &crossings {
                if winding != 0 && xc > prev_x {
                    let span_start = prev_x.max(dst_min_x as f32);
                    let span_end = xc.min(dst_max_x as f32);
                    if span_end > span_start {
                        let px_start = span_start.floor() as u32;
                        let px_end = (span_end.ceil() as u32).min(dst_max_x);
                        for px in px_start..px_end {
                            let ov = (span_end.min((px + 1) as f32) - span_start.max(px as f32))
                                .max(0.0);
                            row_cov[px as usize] += ov;
                        }
                    }
                }
                winding += dir;
                prev_x = xc;
            }
        }
        for px in dst_min_x..dst_max_x {
            let cov = ((row_cov[px as usize] / (SUBROWS as f32)) * crisp_gain).clamp(0.0, 1.0);
            if cov > 0.002 {
                let idx = ((py * size + px) * 4) as usize;
                blend_rgba_pixel(&mut data[idx..idx + 4], fg, cov);
            }
        }
    }

    true
}

#[allow(clippy::too_many_arguments)]
fn paint_badge_capsule_msaa(
    data: &mut [u8],
    size: u32,
    cx: f32,
    cy: f32,
    pill_w: f32,
    pill_h: f32,
    ring_thick: f32,
    badge: BadgePalette,
) {
    let pill_r = pill_h * 0.5;
    let half_seg = ((pill_w - pill_h) * 0.5).max(0.0);
    const AA_N: usize = 4;
    const AA_TOTAL: f32 = (AA_N * AA_N) as f32;

    for y in 0..size {
        for x in 0..size {
            let mut ring_hits = 0u32;
            let mut pill_hits = 0u32;
            for sy in 0..AA_N {
                let py = y as f32 + (sy as f32 + 0.5) / (AA_N as f32);
                let dy = py - cy;
                for sx in 0..AA_N {
                    let px = x as f32 + (sx as f32 + 0.5) / (AA_N as f32);
                    let dx = ((px - cx).abs() - half_seg).max(0.0);
                    let d = (dx * dx + dy * dy).sqrt() - pill_r;
                    if d <= ring_thick {
                        ring_hits += 1;
                    }
                    if d <= 0.0 {
                        pill_hits += 1;
                    }
                }
            }
            if ring_hits > 0 || pill_hits > 0 {
                let idx = ((y * size + x) * 4) as usize;
                if ring_hits > 0 {
                    blend_rgba_pixel(&mut data[idx..idx + 4], badge.ring, ring_hits as f32 / AA_TOTAL);
                }
                if pill_hits > 0 {
                    blend_rgba_pixel(&mut data[idx..idx + 4], badge.bg, pill_hits as f32 / AA_TOTAL);
                }
            }
        }
    }
}

fn draw_badge_label_bitmap_fallback(
    data: &mut [u8],
    size: u32,
    chars: &[char],
    cx: f32,
    cy: f32,
    fg: [u8; 3],
    tray_mode: bool,
) {
    let count = chars.len() as u32;
    let (scale, char_gap): (u32, u32) = if tray_mode {
        if size >= 56 {
            if count == 1 { (3, 0) } else if count == 2 { (2, 2) } else { (2, 1) }
        } else {
            (1, 1)
        }
    } else if size >= 28 {
        match count {
            1 => (3, 0),
            2 => (2, 2),
            _ => (2, 1),
        }
    } else {
        (1, 1)
    };
    let char_width = |ch: char| -> u32 {
        if !tray_mode && count >= 3 && ch == '+' {
            3 * scale
        } else {
            5 * scale
        }
    };
    let glyph_h = 7 * scale;
    let text_w: u32 = chars.iter().map(|&c| char_width(c)).sum::<u32>()
        + count.saturating_sub(1) * char_gap;
    let mut cur_x = (cx - text_w as f32 * 0.5).round() as i32;
    let start_y = (cy - glyph_h as f32 * 0.5).round() as i32;

    for &ch in chars {
        let (rows, cols): ([u8; 7], u32) = if !tray_mode && count >= 3 && ch == '+' {
            ([0b000, 0b000, 0b010, 0b111, 0b010, 0b000, 0b000], 3)
        } else {
            (glyph_5x7(ch), 5)
        };
        for (ry, &mask) in rows.iter().enumerate() {
            for rx in 0..cols {
                if (mask >> (cols - 1 - rx)) & 1 == 1 {
                    for sy in 0..scale {
                        for sx in 0..scale {
                            let px = cur_x + (rx * scale + sx) as i32;
                            let py = start_y + (ry as u32 * scale + sy) as i32;
                            if px >= 0 && py >= 0 && (px as u32) < size && (py as u32) < size {
                                let idx = (((py as u32) * size + (px as u32)) * 4) as usize;
                                data[idx..idx + 4].copy_from_slice(&[fg[0], fg[1], fg[2], 255]);
                            }
                        }
                    }
                }
            }
        }
        cur_x += (cols * scale + char_gap) as i32;
    }
}

/// Decodes the embedded skull + telephone emblem at `size`x`size` RGBA8 with an optional top-right numeric unread badge.
pub fn generate_app_icon_with_badge_rgba(
    size: u32,
    unread_count: u32,
    badge: BadgePalette,
) -> (Vec<u8>, u32, u32) {
    let mut data = match image::load_from_memory(APP_ICON_PNG) {
        Ok(img) => {
            let resized = img.resize_exact(size, size, image::imageops::FilterType::Lanczos3);
            resized.to_rgba8().into_raw()
        }
        Err(_) => vec![20u8; (size * size * 4) as usize],
    };

    let Some(label) = format_badge_label(unread_count) else {
        return (data, size, size);
    };

    let chars: Vec<char> = label.chars().collect();
    let count = chars.len() as u32;
    let (pill_w, pill_h, margin_right, margin_top): (f32, f32, f32, f32) = if size >= 56 {
        match count {
            1 => (30.0, 30.0, 2.5, 2.5),
            2 => (38.0, 26.0, 2.5, 2.5),
            _ => (44.0, 26.0, 2.5, 2.5),
        }
    } else {
        match count {
            1 => (15.0, 15.0, 1.5, 1.5),
            2 => (19.0, 14.5, 1.5, 1.5),
            _ => (25.0, 14.5, 1.5, 1.5),
        }
    };

    let ring_thick = (size as f32 * 0.032).clamp(1.0, 2.5);
    let pill_cx = (size as f32 - margin_right - pill_w * 0.5).max(pill_w * 0.5);
    let pill_cy = margin_top + pill_h * 0.5;
    paint_badge_capsule_msaa(&mut data, size, pill_cx, pill_cy, pill_w, pill_h, ring_thick, badge);

    let (max_w, max_h) = match count {
        1 => (pill_w * 0.52, pill_h * 0.62),
        2 => (pill_w * 0.72, pill_h * 0.60),
        _ => (pill_w * 0.80, pill_h * 0.58),
    };
    if !draw_badge_label_ttf(&mut data, size, &label, pill_cx, pill_cy, max_w, max_h, badge.fg) {
        draw_badge_label_bitmap_fallback(&mut data, size, &chars, pill_cx, pill_cy, badge.fg, true);
    }

    (data, size, size)
}

/// Renders a standalone transparent `size`x`size` circular/pill badge RGBA8 for the Windows taskbar overlay.
pub fn generate_taskbar_overlay_badge_rgba(
    size: u32,
    unread_count: u32,
    badge: BadgePalette,
) -> Option<(Vec<u8>, u32, u32)> {
    let label = format_badge_label(unread_count)?;
    let mut data = vec![0u8; (size * size * 4) as usize];
    let chars: Vec<char> = label.chars().collect();
    let count = chars.len() as u32;

    let ring_thick = (size as f32 * 0.055).clamp(0.9, 2.0);
    let (pill_w, pill_h): (f32, f32) = if count <= 2 {
        let d = (size as f32 - ring_thick * 2.0 - 0.8).max(12.0);
        (d, d)
    } else {
        let pw = (size as f32 - ring_thick * 2.0 - 0.5).max(14.0);
        let ph = ((size as f32) * 0.82 - ring_thick * 2.0).max(12.0);
        (pw, ph)
    };
    let cx = size as f32 * 0.5;
    let cy = size as f32 * 0.5;
    paint_badge_capsule_msaa(&mut data, size, cx, cy, pill_w, pill_h, ring_thick, badge);

    let (max_w, max_h) = match count {
        1 => (pill_w * 0.54, pill_h * 0.62),
        2 => (pill_w * 0.76, pill_h * 0.56),
        _ => (pill_w * 0.84, pill_h * 0.56),
    };
    if !draw_badge_label_ttf(&mut data, size, &label, cx, cy, max_w, max_h, badge.fg) {
        draw_badge_label_bitmap_fallback(&mut data, size, &chars, cx, cy, badge.fg, false);
    }

    Some((data, size, size))
}

#[cfg(windows)]
mod taskbar_overlay {
    use super::{BadgePalette, format_badge_label, generate_taskbar_overlay_badge_rgba};
    use core::ffi::c_void;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicIsize, Ordering};

    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const CLSCTX_INPROC_SERVER: u32 = 0x1;
    const RPC_E_CHANGED_MODE: i32 = -2147417850;
    const GW_OWNER: u32 = 4;
    const GWL_EXSTYLE: i32 = -20;
    const WS_EX_TOOLWINDOW: isize = 0x0000_0080;
    const BI_RGB: u32 = 0;
    const DIB_RGB_COLORS: u32 = 0;
    const SW_SHOW: i32 = 5;
    const SW_RESTORE: i32 = 9;
    const HWND_TOPMOST: isize = -1;
    const HWND_NOTOPMOST: isize = -2;
    const SWP_NOSIZE: u32 = 0x0001;
    const SWP_NOMOVE: u32 = 0x0002;
    const SWP_SHOWWINDOW: u32 = 0x0040;
    const ASFW_ANY: u32 = 0xFFFF_FFFF;
    const WM_NULL: u32 = 0x0000;
    const SM_CXSMICON: i32 = 49;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    const CLSID_TASKBAR_LIST: Guid = Guid {
        data1: 0x56FD_F344,
        data2: 0xFD6D,
        data3: 0x11D0,
        data4: [0x95, 0x8A, 0x00, 0x60, 0x97, 0xC9, 0xA0, 0x90],
    };

    const IID_ITASKBAR_LIST3: Guid = Guid {
        data1: 0xEA1A_FB91,
        data2: 0x9E28,
        data3: 0x4B86,
        data4: [0x90, 0xE9, 0x9E, 0x9F, 0x8A, 0x5E, 0xEF, 0xAF],
    };

    #[repr(C)]
    struct IUnknownVtbl {
        query_interface: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
        add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
    }

    #[repr(C)]
    struct ITaskbarListVtbl {
        base: IUnknownVtbl,
        hr_init: unsafe extern "system" fn(*mut c_void) -> i32,
        add_tab: unsafe extern "system" fn(*mut c_void, isize) -> i32,
        delete_tab: unsafe extern "system" fn(*mut c_void, isize) -> i32,
        activate_tab: unsafe extern "system" fn(*mut c_void, isize) -> i32,
        set_active_alt: unsafe extern "system" fn(*mut c_void, isize) -> i32,
    }

    #[repr(C)]
    struct ITaskbarList2Vtbl {
        base: ITaskbarListVtbl,
        mark_fullscreen_window: unsafe extern "system" fn(*mut c_void, isize, i32) -> i32,
    }

    #[repr(C)]
    struct ITaskbarList3Vtbl {
        base: ITaskbarList2Vtbl,
        set_progress_value: unsafe extern "system" fn(*mut c_void, isize, u64, u64) -> i32,
        set_progress_state: unsafe extern "system" fn(*mut c_void, isize, u32) -> i32,
        register_tab: unsafe extern "system" fn(*mut c_void, isize, isize) -> i32,
        unregister_tab: unsafe extern "system" fn(*mut c_void, isize) -> i32,
        set_tab_order: unsafe extern "system" fn(*mut c_void, isize, isize) -> i32,
        set_tab_active: unsafe extern "system" fn(*mut c_void, isize, isize, u32) -> i32,
        thumb_bar_add_buttons: unsafe extern "system" fn(*mut c_void, isize, u32, *const c_void) -> i32,
        thumb_bar_update_buttons: unsafe extern "system" fn(*mut c_void, isize, u32, *const c_void) -> i32,
        thumb_bar_set_image_list: unsafe extern "system" fn(*mut c_void, isize, isize) -> i32,
        set_overlay_icon: unsafe extern "system" fn(*mut c_void, isize, isize, *const u16) -> i32,
        set_thumbnail_tooltip: unsafe extern "system" fn(*mut c_void, isize, *const u16) -> i32,
        set_thumbnail_clip: unsafe extern "system" fn(*mut c_void, isize, *const c_void) -> i32,
    }

    #[repr(C)]
    struct BitmapInfoHeader {
        bi_size: u32,
        bi_width: i32,
        bi_height: i32,
        bi_planes: u16,
        bi_bit_count: u16,
        bi_compression: u32,
        bi_size_image: u32,
        bi_x_pels_per_meter: i32,
        bi_y_pels_per_meter: i32,
        bi_clr_used: u32,
        bi_clr_important: u32,
    }

    #[repr(C)]
    struct BitmapInfo {
        bmi_header: BitmapInfoHeader,
        bmi_colors: [u32; 1],
    }

    #[repr(C)]
    struct IconInfo {
        f_icon: i32,
        x_hotspot: u32,
        y_hotspot: u32,
        hbm_mask: isize,
        hbm_color: isize,
    }

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(pvReserved: *mut c_void, dwCoInit: u32) -> i32;
        fn CoUninitialize();
        fn CoCreateInstance(
            rclsid: *const Guid,
            pUnkOuter: *mut c_void,
            dwClsContext: u32,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> i32;
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn EnumWindows(lpEnumFunc: unsafe extern "system" fn(isize, isize) -> i32, lParam: isize) -> i32;
        fn GetWindowThreadProcessId(hwnd: isize, lpdwProcessId: *mut u32) -> u32;
        fn IsWindowVisible(hwnd: isize) -> i32;
        fn IsWindow(hwnd: isize) -> i32;
        fn IsIconic(hwnd: isize) -> i32;
        fn ShowWindow(hwnd: isize, nCmdShow: i32) -> i32;
        fn SetForegroundWindow(hwnd: isize) -> i32;
        fn BringWindowToTop(hwnd: isize) -> i32;
        fn SetActiveWindow(hwnd: isize) -> isize;
        fn GetForegroundWindow() -> isize;
        fn AttachThreadInput(idAttach: u32, idAttachTo: u32, fAttach: i32) -> i32;
        fn AllowSetForegroundWindow(dwProcessId: u32) -> i32;
        fn SetWindowPos(
            hWnd: isize,
            hWndInsertAfter: isize,
            X: i32,
            Y: i32,
            cx: i32,
            cy: i32,
            uFlags: u32,
        ) -> i32;
        fn InvalidateRect(hWnd: isize, lpRect: *const c_void, bErase: i32) -> i32;
        fn PostMessageW(hWnd: isize, Msg: u32, wParam: usize, lParam: isize) -> i32;
        fn GetWindow(hwnd: isize, uCmd: u32) -> isize;
        fn GetWindowLongW(hwnd: isize, nIndex: i32) -> isize;
        fn GetClassNameW(hwnd: isize, lpClassName: *mut u16, nMaxCount: i32) -> i32;
        fn GetWindowTextW(hwnd: isize, lpString: *mut u16, nMaxCount: i32) -> i32;
        fn CreateIconIndirect(piconinfo: *const IconInfo) -> isize;
        fn DestroyIcon(hIcon: isize) -> i32;
        fn GetSystemMetrics(nIndex: i32) -> i32;
    }

    #[link(name = "gdi32")]
    unsafe extern "system" {
        fn CreateDIBSection(
            hdc: isize,
            pbmi: *const BitmapInfo,
            usage: u32,
            ppvBits: *mut *mut c_void,
            hSection: isize,
            offset: u32,
        ) -> isize;
        fn CreateBitmap(nWidth: i32, nHeight: i32, nPlanes: u32, nBitCount: u32, lpBits: *const c_void) -> isize;
        fn DeleteObject(ho: isize) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcessId() -> u32;
        fn GetCurrentThreadId() -> u32;
    }

    static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);

    #[repr(C)]
    struct FindMainParams {
        hwnd: isize,
        require_visible: bool,
    }

    unsafe fn matches_main_window(hwnd: isize, require_visible: bool) -> bool {
        unsafe {
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid != GetCurrentProcessId() {
                return false;
            }
            if require_visible && IsWindowVisible(hwnd) == 0 {
                return false;
            }
            if GetWindow(hwnd, GW_OWNER) != 0 {
                return false;
            }
            if (GetWindowLongW(hwnd, GWL_EXSTYLE) & WS_EX_TOOLWINDOW) != 0 {
                return false;
            }
            let mut cls_buf = [0u16; 64];
            let cls_len = GetClassNameW(hwnd, cls_buf.as_mut_ptr(), cls_buf.len() as i32);
            if cls_len > 0 {
                let cls = String::from_utf16_lossy(&cls_buf[..cls_len as usize]);
                if cls == "CinderThemedToastClass" {
                    return false;
                }
            }
            let mut title_buf = [0u16; 128];
            let title_len = GetWindowTextW(hwnd, title_buf.as_mut_ptr(), title_buf.len() as i32);
            if title_len > 0 {
                let title = String::from_utf16_lossy(&title_buf[..title_len as usize]);
                if title.contains("Cinder") {
                    return true;
                }
            }
            false
        }
    }

    unsafe extern "system" fn enum_find_main_window(hwnd: isize, lparam: isize) -> i32 {
        unsafe {
            let params = &mut *(lparam as *mut FindMainParams);
            if matches_main_window(hwnd, params.require_visible) {
                params.hwnd = hwnd;
                return 0;
            }
            1
        }
    }

    fn find_main_hwnd_with_visibility(require_visible: bool) -> isize {
        let cached = MAIN_HWND.load(Ordering::Relaxed);
        if cached != 0
            && unsafe { IsWindow(cached) } != 0
            && (!require_visible || unsafe { IsWindowVisible(cached) } != 0)
        {
            return cached;
        }
        let mut params = FindMainParams {
            hwnd: 0,
            require_visible,
        };
        unsafe {
            EnumWindows(
                enum_find_main_window,
                (&mut params as *mut FindMainParams) as isize,
            );
        }
        if params.hwnd != 0 {
            MAIN_HWND.store(params.hwnd, Ordering::Relaxed);
        }
        params.hwnd
    }

    fn find_main_hwnd() -> isize {
        find_main_hwnd_with_visibility(true)
    }

    fn find_main_hwnd_any() -> isize {
        find_main_hwnd_with_visibility(false)
    }

    /// Restores a hidden/minimized Cinder main window, brings it to the foreground, and wakes winit.
    pub(super) fn restore_and_focus_main_window() -> bool {
        let hwnd = find_main_hwnd_any();
        if hwnd == 0 {
            return false;
        }
        unsafe {
            if IsWindowVisible(hwnd) == 0 {
                ShowWindow(hwnd, SW_SHOW);
            }
            if IsIconic(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            }

            let cur_tid = GetCurrentThreadId();
            let fg_hwnd = GetForegroundWindow();
            let fg_tid = if fg_hwnd != 0 {
                GetWindowThreadProcessId(fg_hwnd, null_mut())
            } else {
                0
            };
            let target_tid = GetWindowThreadProcessId(hwnd, null_mut());

            let attached_fg =
                fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(cur_tid, fg_tid, 1) != 0;
            let attached_target = target_tid != 0
                && target_tid != cur_tid
                && target_tid != fg_tid
                && AttachThreadInput(cur_tid, target_tid, 1) != 0;

            AllowSetForegroundWindow(ASFW_ANY);
            BringWindowToTop(hwnd);
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
            );
            SetWindowPos(
                hwnd,
                HWND_NOTOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
            );
            SetForegroundWindow(hwnd);
            SetActiveWindow(hwnd);

            if attached_target {
                AttachThreadInput(cur_tid, target_tid, 0);
            }
            if attached_fg {
                AttachThreadInput(cur_tid, fg_tid, 0);
            }

            InvalidateRect(hwnd, null(), 0);
            PostMessageW(hwnd, WM_NULL, 0, 0);
        }
        true
    }

    pub(super) fn is_main_window_foreground() -> bool {
        let hwnd = find_main_hwnd();
        if hwnd == 0 {
            return false;
        }
        unsafe {
            IsWindowVisible(hwnd) != 0
                && IsIconic(hwnd) == 0
                && GetForegroundWindow() == hwnd
        }
    }

    unsafe fn rgba_to_hicon(rgba: &[u8], w: u32, h: u32) -> isize {
        let Some(byte_len) = w.checked_mul(h).and_then(|px| px.checked_mul(4)) else {
            return 0;
        };
        if w == 0 || h == 0 || rgba.len() != byte_len as usize {
            return 0;
        }
        let bmi = BitmapInfo {
            bmi_header: BitmapInfoHeader {
                bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                bi_width: w as i32,
                bi_height: -(h as i32),
                bi_planes: 1,
                bi_bit_count: 32,
                bi_compression: BI_RGB,
                bi_size_image: byte_len,
                bi_x_pels_per_meter: 0,
                bi_y_pels_per_meter: 0,
                bi_clr_used: 0,
                bi_clr_important: 0,
            },
            bmi_colors: [0],
        };
        let mut bits: *mut c_void = null_mut();
        unsafe {
            let hbm_color = CreateDIBSection(0, &bmi, DIB_RGB_COLORS, &mut bits, 0, 0);
            if hbm_color == 0 || bits.is_null() {
                if hbm_color != 0 {
                    DeleteObject(hbm_color);
                }
                return 0;
            }
            let dst = std::slice::from_raw_parts_mut(bits.cast::<u8>(), (w * h * 4) as usize);
            for (d, s) in dst.chunks_exact_mut(4).zip(rgba.chunks_exact(4)) {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = s[3];
            }
            let hbm_mask = CreateBitmap(w as i32, h as i32, 1, 1, null());
            if hbm_mask == 0 {
                DeleteObject(hbm_color);
                return 0;
            }
            let ii = IconInfo {
                f_icon: 1,
                x_hotspot: 0,
                y_hotspot: 0,
                hbm_mask,
                hbm_color,
            };
            let hicon = CreateIconIndirect(&ii);
            DeleteObject(hbm_color);
            DeleteObject(hbm_mask);
            hicon
        }
    }

    pub fn set_taskbar_unread_badge(unread_count: u32, badge: BadgePalette) -> bool {
        let hwnd = find_main_hwnd();
        if hwnd == 0 {
            return false;
        }
        unsafe {
            let hr_com = CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED);
            let need_uninit = hr_com >= 0;
            if hr_com < 0 && hr_com != RPC_E_CHANGED_MODE {
                return false;
            }

            let mut obj: *mut c_void = null_mut();
            let hr_create = CoCreateInstance(
                &CLSID_TASKBAR_LIST,
                null_mut(),
                CLSCTX_INPROC_SERVER,
                &IID_ITASKBAR_LIST3,
                &mut obj,
            );
            let mut applied = false;
            if hr_create >= 0 && !obj.is_null() {
                let vtbl = *(obj as *const *const ITaskbarList3Vtbl);
                if ((*vtbl).base.base.hr_init)(obj) >= 0 {
                    let sm_px = GetSystemMetrics(SM_CXSMICON);
                    let overlay_px = if sm_px > 0 {
                        (sm_px as u32).clamp(16, 64)
                    } else {
                        32
                    };
                    let hicon = if let Some((rgba, w, h)) =
                        generate_taskbar_overlay_badge_rgba(overlay_px, unread_count, badge)
                    {
                        rgba_to_hicon(&rgba, w, h)
                    } else {
                        0
                    };
                    let desc_w: Option<Vec<u16>> = format_badge_label(unread_count).map(|lbl| {
                        OsStr::new(&format!("{lbl} unread messages"))
                            .encode_wide()
                            .chain(Some(0))
                            .collect()
                    });
                    let desc_ptr = desc_w.as_ref().map_or(null(), |v| v.as_ptr());
                    let hr_set = ((*vtbl).set_overlay_icon)(obj, hwnd, hicon, desc_ptr);
                    if hicon != 0 {
                        DestroyIcon(hicon);
                    }
                    applied = hr_set >= 0;
                }
                ((*vtbl).base.base.base.release)(obj);
            }

            if need_uninit {
                CoUninitialize();
            }
            applied
        }
    }
}

/// Applies or clears the numeric unread badge directly on the Windows taskbar button.
pub fn set_taskbar_unread_badge(unread_count: u32, badge: BadgePalette) -> bool {
    #[cfg(windows)]
    {
        taskbar_overlay::set_taskbar_unread_badge(unread_count, badge)
    }
    #[cfg(not(windows))]
    {
        let _ = (unread_count, badge);
        true
    }
}

/// Restores a hidden or minimized Cinder main window and brings it to the foreground.
pub fn restore_and_focus_main_window() -> bool {
    #[cfg(windows)]
    {
        taskbar_overlay::restore_and_focus_main_window()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Returns `true` when Cinder's main window is visible, unminimized, and currently focused by the user.
pub fn is_main_window_foreground() -> bool {
    #[cfg(windows)]
    {
        taskbar_overlay::is_main_window_foreground()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Decodes the embedded skull + telephone emblem at `size`x`size` RGBA8 with an optional top-right unread dot.
pub fn generate_app_icon_rgba(size: u32, unread_dot: bool) -> (Vec<u8>, u32, u32) {
    let mut data = match image::load_from_memory(APP_ICON_PNG) {
        Ok(img) => {
            let resized = img.resize_exact(size, size, image::imageops::FilterType::Lanczos3);
            resized.to_rgba8().into_raw()
        }
        Err(_) => vec![20u8; (size * size * 4) as usize],
    };

    if unread_dot {
        let dot_cx = size as f32 * 0.80;
        let dot_cy = size as f32 * 0.20;
        let dot_r = (size as f32 * 0.19).max(2.0);
        let ring_r = dot_r + (size as f32 * 0.045).max(1.0);
        for y in 0..size {
            for x in 0..size {
                let d_dot = ((x as f32 - dot_cx).powi(2) + (y as f32 - dot_cy).powi(2)).sqrt();
                let idx = ((y * size + x) * 4) as usize;
                if d_dot <= dot_r {
                    data[idx..idx + 4].copy_from_slice(&[217, 45, 32, 255]);
                } else if d_dot <= ring_r {
                    data[idx..idx + 4].copy_from_slice(&[250, 249, 246, 255]);
                }
            }
        }
    }

    (data, size, size)
}

pub fn app_icon_color_image(size: u32) -> egui::ColorImage {
    let (rgba, w, h) = generate_app_icon_rgba(size, false);
    egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba)
}

/// Decodes the embedded skull + telephone emblem with its outer rounded-square border and exterior background removed.
pub fn generate_borderless_skull_rgba(size: u32, dark_mode: bool) -> (Vec<u8>, u32, u32) {
    use image::{ImageBuffer, Rgba};
    use std::collections::VecDeque;

    let Ok(decoded) = image::load_from_memory(APP_ICON_PNG) else {
        return (vec![0u8; (size * size * 4) as usize], size, size);
    };
    let mut rgba_img = decoded.to_rgba8();
    let w = rgba_img.width();
    let h = rgba_img.height();
    let n = (w as usize) * (h as usize);
    if w == 0 || h == 0 {
        return (vec![0u8; (size * size * 4) as usize], size, size);
    }

    let lum_at = |buf: &image::RgbaImage, x: u32, y: u32| -> (u8, u8) {
        let p = buf.get_pixel(x, y).0;
        let lum = ((p[0] as u32 * 299 + p[1] as u32 * 587 + p[2] as u32 * 114) / 1000) as u8;
        (lum, p[3])
    };

    // Pass 1: Flood-fill exterior corners & outer halo from image edges.
    let mut ext = vec![false; n];
    let mut q: VecDeque<(u32, u32)> = VecDeque::new();
    let try_ext = |x: u32, y: u32, q: &mut VecDeque<(u32, u32)>, ext: &mut [bool]| {
        let idx = (y * w + x) as usize;
        if ext[idx] {
            return;
        }
        let (lum, a) = lum_at(&rgba_img, x, y);
        if a < 128 || lum >= 200 {
            ext[idx] = true;
            q.push_back((x, y));
        }
    };
    for x in 0..w {
        try_ext(x, 0, &mut q, &mut ext);
        try_ext(x, h - 1, &mut q, &mut ext);
    }
    for y in 0..h {
        try_ext(0, y, &mut q, &mut ext);
        try_ext(w - 1, y, &mut q, &mut ext);
    }
    while let Some((x, y)) = q.pop_front() {
        for (dx, dy) in [(-1i32, 0), (1, 0), (0, -1), (0, 1)] {
            let nx = x as i32 + dx;
            let ny = y as i32 + dy;
            if nx >= 0 && ny >= 0 && nx < w as i32 && ny < h as i32 {
                try_ext(nx as u32, ny as u32, &mut q, &mut ext);
            }
        }
    }

    // Pass 2: Seed from outer border pixels touching `ext` and strip the connected outer frame.
    let mut border = vec![false; n];
    let mut bq: VecDeque<(u32, u32)> = VecDeque::new();
    for y in 0..h {
        for x in 0..w {
            let idx = (y * w + x) as usize;
            if ext[idx] {
                continue;
            }
            let (lum, a) = lum_at(&rgba_img, x, y);
            if a < 128 || lum >= 240 {
                continue;
            }
            let mut touches_ext = false;
            for dy in -1i32..=1 {
                for dx in -1i32..=1 {
                    let nx = x as i32 + dx;
                    let ny = y as i32 + dy;
                    if nx >= 0 && ny >= 0 && nx < w as i32 && ny < h as i32 {
                        if ext[(ny as u32 * w + nx as u32) as usize] {
                            touches_ext = true;
                        }
                    }
                }
            }
            if touches_ext {
                border[idx] = true;
                bq.push_back((x, y));
            }
        }
    }
    while let Some((x, y)) = bq.pop_front() {
        for dy in -1i32..=1 {
            for dx in -1i32..=1 {
                if dx == 0 && dy == 0 {
                    continue;
                }
                let nx = x as i32 + dx;
                let ny = y as i32 + dy;
                if nx >= 0 && ny >= 0 && nx < w as i32 && ny < h as i32 {
                    let ux = nx as u32;
                    let uy = ny as u32;
                    let nidx = (uy * w + ux) as usize;
                    if !ext[nidx] && !border[nidx] {
                        let (lum, a) = lum_at(&rgba_img, ux, uy);
                        if a >= 128 && lum < 240 {
                            border[nidx] = true;
                            bq.push_back((ux, uy));
                        }
                    }
                }
            }
        }
    }

    let mut cleared = vec![false; n];
    for y in 0..h {
        for x in 0..w {
            let idx = (y * w + x) as usize;
            if ext[idx] || border[idx] {
                cleared[idx] = true;
                rgba_img.put_pixel(x, y, Rgba([0, 0, 0, 0]));
            }
        }
    }

    // Pass 3: Flood-fill the surrounding moat between stripped border and enclosed skull/phone ink.
    let mut mq: VecDeque<(u32, u32)> = VecDeque::new();
    for y in 0..h {
        for x in 0..w {
            if cleared[(y * w + x) as usize] {
                mq.push_back((x, y));
            }
        }
    }
    while let Some((x, y)) = mq.pop_front() {
        for (dx, dy) in [(-1i32, 0), (1, 0), (0, -1), (0, 1)] {
            let nx = x as i32 + dx;
            let ny = y as i32 + dy;
            if nx >= 0 && ny >= 0 && nx < w as i32 && ny < h as i32 {
                let ux = nx as u32;
                let uy = ny as u32;
                let nidx = (uy * w + ux) as usize;
                if cleared[nidx] {
                    continue;
                }
                let (lum, a) = lum_at(&rgba_img, ux, uy);
                if a < 128 || lum >= 215 {
                    cleared[nidx] = true;
                    rgba_img.put_pixel(ux, uy, Rgba([0, 0, 0, 0]));
                    mq.push_back((ux, uy));
                }
            }
        }
    }

    // Soften 1px anti-aliased light halo next to cleared background.
    let mut min_x = w;
    let mut min_y = h;
    let mut max_x = 0u32;
    let mut max_y = 0u32;
    for y in 0..h {
        for x in 0..w {
            let idx = (y * w + x) as usize;
            if cleared[idx] {
                continue;
            }
            let (lum, _) = lum_at(&rgba_img, x, y);
            let touches_clear = [(-1i32, 0), (1, 0), (0, -1), (0, 1)]
                .iter()
                .any(|&(dx, dy)| {
                    let nx = x as i32 + dx;
                    let ny = y as i32 + dy;
                    nx < 0
                        || ny < 0
                        || nx >= w as i32
                        || ny >= h as i32
                        || cleared[(ny as u32 * w + nx as u32) as usize]
                });
            if touches_clear && lum >= 180 {
                let mut p = rgba_img.get_pixel(x, y).0;
                let edge_alpha = ((230u16.saturating_sub(lum as u16)) * 255 / 50).min(255) as u8;
                p[3] = p[3].min(edge_alpha);
                rgba_img.put_pixel(x, y, Rgba(p));
            }
            if rgba_img.get_pixel(x, y).0[3] > 16 {
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }
    }

    if max_x < min_x || max_y < min_y {
        return (vec![0u8; (size * size * 4) as usize], size, size);
    }

    let cw = max_x - min_x + 1;
    let ch = max_y - min_y + 1;
    let base_side = cw.max(ch);
    let pad = (base_side / 24).max(4);
    let sq_side = base_side + pad * 2;
    let mut square: ImageBuffer<Rgba<u8>, Vec<u8>> =
        ImageBuffer::from_pixel(sq_side, sq_side, Rgba([0, 0, 0, 0]));
    let off_x = (sq_side - cw) / 2;
    let off_y = (sq_side - ch) / 2;
    for y in 0..ch {
        for x in 0..cw {
            let p = *rgba_img.get_pixel(min_x + x, min_y + y);
            square.put_pixel(off_x + x, off_y + y, p);
        }
    }

    let mut out = image::DynamicImage::ImageRgba8(square)
        .resize_exact(size, size, image::imageops::FilterType::Lanczos3)
        .to_rgba8()
        .into_raw();

    if dark_mode {
        for px in out.chunks_exact_mut(4) {
            if px[3] > 0 {
                let t = ((px[0] as f32 * 0.299 + px[1] as f32 * 0.587 + px[2] as f32 * 0.114)
                    / 255.0)
                    .clamp(0.0, 1.0);
                px[0] = (244.0 + (26.0 - 244.0) * t).round() as u8;
                px[1] = (243.0 + (26.0 - 243.0) * t).round() as u8;
                px[2] = (238.0 + (29.0 - 238.0) * t).round() as u8;
            }
        }
    }

    (out, size, size)
}

pub fn app_icon_borderless_color_image(size: u32, dark_mode: bool) -> egui::ColorImage {
    let (rgba, w, h) = generate_borderless_skull_rgba(size, dark_mode);
    egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn borderless_skull_strips_outer_border_and_keeps_emblem() {
        let (rgba, w, h) = generate_borderless_skull_rgba(64, false);
        assert_eq!((w, h), (64, 64));
        let alpha_at = |x: u32, y: u32| rgba[((y * 64 + x) * 4 + 3) as usize];
        assert_eq!(alpha_at(0, 0), 0);
        assert_eq!(alpha_at(63, 0), 0);
        assert_eq!(alpha_at(0, 63), 0);
        assert_eq!(alpha_at(63, 63), 0);
        assert_eq!(alpha_at(32, 0), 0);
        assert_eq!(alpha_at(0, 32), 0);

        let has_ink = rgba
            .chunks_exact(4)
            .any(|p| p[3] > 200 && p[0] < 50 && p[1] < 50 && p[2] < 50);
        let has_bone = rgba
            .chunks_exact(4)
            .any(|p| p[3] > 200 && p[0] > 220 && p[1] > 220 && p[2] > 215);
        assert!(has_ink && has_bone, "Borderless skull must retain ink outline & bone interior");
    }

    #[test]
    fn skull_icon_rgba_decodes_with_non_empty_ink_and_unread_dot() {
        let (rgba, w, h) = generate_app_icon_rgba(64, false);
        assert_eq!((w, h), (64, 64));
        assert_eq!(rgba.len(), 64 * 64 * 4);
        let has_ink = rgba
            .chunks_exact(4)
            .any(|p| p[3] > 200 && p[0] < 40 && p[1] < 40 && p[2] < 40);
        let has_bone = rgba
            .chunks_exact(4)
            .any(|p| p[3] > 200 && p[0] > 235 && p[1] > 235 && p[2] > 230);
        assert!(has_ink && has_bone, "Embedded skull icon must have ink & bone pixels");

        let (badged, bw, bh) = generate_app_icon_rgba(32, true);
        assert_eq!((bw, bh), (32, 32));
        let has_red_dot = badged
            .chunks_exact(4)
            .any(|p| p[3] == 255 && p[0] > 180 && p[1] < 70 && p[2] < 70);
        assert!(has_red_dot, "Unread badge must render crimson dot in top-right corner");
    }

    #[test]
    fn badge_label_formatting_caps_at_99_plus() {
        assert_eq!(format_badge_label(0), None);
        assert_eq!(format_badge_label(1), Some("1".to_string()));
        assert_eq!(format_badge_label(9), Some("9".to_string()));
        assert_eq!(format_badge_label(38), Some("38".to_string()));
        assert_eq!(format_badge_label(99), Some("99".to_string()));
        assert_eq!(format_badge_label(100), Some("99+".to_string()));
        assert_eq!(format_badge_label(999), Some("99+".to_string()));
    }

    #[test]
    fn icon_with_unread_badge_renders_theme_colors_and_digits() {
        let base_64 = generate_app_icon_rgba(64, false).0;
        let pal = badge_colors_for_theme(ThemeStyle::IMessage, false, BubbleStyle::Default);
        let zero_64 = generate_app_icon_with_badge_rgba(64, 0, pal).0;
        assert_eq!(zero_64, base_64);

        let five_64 = generate_app_icon_with_badge_rgba(64, 5, pal).0;
        let thirty_eight_64 = generate_app_icon_with_badge_rgba(64, 38, pal).0;
        let overflow_64 = generate_app_icon_with_badge_rgba(64, 120, pal).0;
        assert_ne!(five_64, base_64);
        assert_ne!(five_64, thirty_eight_64);
        assert_ne!(thirty_eight_64, overflow_64);

        for img in [&five_64, &thirty_eight_64, &overflow_64] {
            let mut has_bg = false;
            let mut has_fg = false;
            for y in 0..32u32 {
                for x in 32..64u32 {
                    let i = ((y * 64 + x) * 4) as usize;
                    if img[i + 3] == 255
                        && img[i] == pal.bg[0]
                        && img[i + 1] == pal.bg[1]
                        && img[i + 2] == pal.bg[2]
                    {
                        has_bg = true;
                    }
                    if img[i + 3] == 255
                        && img[i] == pal.fg[0]
                        && img[i + 1] == pal.fg[1]
                        && img[i + 2] == pal.fg[2]
                    {
                        has_fg = true;
                    }
                }
            }
            assert!(has_bg && has_fg, "64x64 top-right quadrant must show badge bg & digit fg");
        }

        let pal_ladybug = badge_colors_for_theme(ThemeStyle::SkullIcon, true, BubbleStyle::Ladybug);
        let (tray_32, tw, th) = generate_app_icon_with_badge_rgba(32, 38, pal_ladybug);
        assert_eq!((tw, th), (32, 32));
        let has_tray_digit = (0..18u32).any(|y| {
            (12..32u32).any(|x| {
                let i = ((y * 32 + x) * 4) as usize;
                tray_32[i + 3] == 255
                    && tray_32[i] == pal_ladybug.fg[0]
                    && tray_32[i + 1] == pal_ladybug.fg[1]
                    && tray_32[i + 2] == pal_ladybug.fg[2]
            })
        });
        assert!(has_tray_digit, "32x32 tray badge must stamp crisp digit pixels");
    }

    #[test]
    fn badge_palettes_meet_wcag_aa_contrast() {
        fn rel_lum(c: [u8; 3]) -> f32 {
            fn ch(v: u8) -> f32 {
                let s = v as f32 / 255.0;
                if s <= 0.03928 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
            }
            0.2126 * ch(c[0]) + 0.7152 * ch(c[1]) + 0.0722 * ch(c[2])
        }
        fn contrast(a: [u8; 3], b: [u8; 3]) -> f32 {
            let la = rel_lum(a);
            let lb = rel_lum(b);
            (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
        }
        for style in [ThemeStyle::SkullIcon, ThemeStyle::IMessage] {
            for dark in [false, true] {
                for bubble in [
                    BubbleStyle::Default,
                    BubbleStyle::CharcoalCat,
                    BubbleStyle::BoneSkull,
                    BubbleStyle::Ladybug,
                    BubbleStyle::SketchNote,
                    BubbleStyle::Blossom,
                ] {
                    let bp = badge_colors_for_theme(style, dark, bubble);
                    assert!(
                        contrast(bp.fg, bp.bg) >= 4.5,
                        "Badge contrast failed for ({style:?}, {dark}, {bubble:?})"
                    );
                }
            }
        }
    }

    #[test]
    fn taskbar_overlay_badge_renders_crisp_standalone_circle_and_digits() {
        let pal = badge_colors_for_theme(ThemeStyle::IMessage, false, BubbleStyle::Ladybug);
        assert!(generate_taskbar_overlay_badge_rgba(32, 0, pal).is_none());

        let (b5, w5, h5) = generate_taskbar_overlay_badge_rgba(32, 5, pal).expect("5 badge");
        let (b24, w24, h24) = generate_taskbar_overlay_badge_rgba(32, 24, pal).expect("24 badge");
        let (b150, w150, h150) =
            generate_taskbar_overlay_badge_rgba(32, 150, pal).expect("99+ badge");
        assert_eq!((w5, h5), (32, 32));
        assert_eq!((w24, h24), (32, 32));
        assert_eq!((w150, h150), (32, 32));
        assert_ne!(b5, b24);
        assert_ne!(b24, b150);

        for img in [&b5, &b24, &b150] {
            assert_eq!(img[3], 0, "outer top-left pixel must be transparent");
            let has_bg = img.chunks_exact(4).any(|p| {
                p[3] == 255 && p[0] == pal.bg[0] && p[1] == pal.bg[1] && p[2] == pal.bg[2]
            });
            let has_fg = img.chunks_exact(4).any(|p| {
                p[3] == 255 && p[0] == pal.fg[0] && p[1] == pal.fg[1] && p[2] == pal.fg[2]
            });
            assert!(has_bg && has_fg, "taskbar overlay must contain fill bg and digit fg");
        }
    }

    #[test]
    fn taskbar_overlay_badge_uses_smooth_antialiased_truetype_across_dpi_sizes() {
        let pal = badge_colors_for_theme(ThemeStyle::SkullIcon, true, BubbleStyle::Ladybug);
        let has_ttf = badge_font_bytes().is_some();

        for size in [16u32, 20, 24, 32] {
            for unread in [5u32, 35, 150] {
                let (rgba, w, h) = generate_taskbar_overlay_badge_rgba(size, unread, pal)
                    .expect("badge must render");
                assert_eq!((w, h), (size, size));
                assert_eq!(rgba[3], 0, "outer corner must stay transparent at {size}px");

                let has_solid_bg = rgba.chunks_exact(4).any(|p| {
                    p[3] == 255 && p[0] == pal.bg[0] && p[1] == pal.bg[1] && p[2] == pal.bg[2]
                });
                let has_solid_fg = rgba.chunks_exact(4).any(|p| {
                    p[3] == 255 && p[0] == pal.fg[0] && p[1] == pal.fg[1] && p[2] == pal.fg[2]
                });
                assert!(
                    has_solid_bg && has_solid_fg,
                    "size={size} unread={unread}: must have solid bg and solid fg pixels"
                );

                if has_ttf {
                    let has_aa_transition = rgba.chunks_exact(4).any(|p| {
                        p[3] == 255
                            && p[0] > pal.bg[0] + 5
                            && p[0] < pal.fg[0] - 5
                            && p[1] > pal.bg[1] + 5
                            && p[1] < pal.fg[1] - 5
                    });
                    assert!(
                        has_aa_transition,
                        "size={size} unread={unread}: TrueType digits must produce smooth AA edge pixels"
                    );
                }
            }
        }
    }
}

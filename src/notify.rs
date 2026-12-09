use crate::model::{NotifySoundConfig, NotifyTheme};
use crate::prefs::{BubbleStyle, MascotStyle, ThemeStyle};
use crate::tray::generate_app_icon_rgba;
use crate::ui::bubble_style::resolve_bubble_visual;
use crate::ui::mascot::{CatPose, generate_mascot_rgba};
use crate::ui::theme::WaPalette;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotifyColors {
    pub bg: [u8; 3],
    pub border: [u8; 3],
    pub accent: [u8; 3],
    pub title: [u8; 3],
    pub body: [u8; 3],
    pub muted: [u8; 3],
}

fn rel_lum_rgb(c: [u8; 3]) -> f32 {
    fn ch(v: u8) -> f32 {
        let s = v as f32 / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    }
    0.2126 * ch(c[0]) + 0.7152 * ch(c[1]) + 0.0722 * ch(c[2])
}

fn contrast_rgb(a: [u8; 3], b: [u8; 3]) -> f32 {
    let la = rel_lum_rgb(a);
    let lb = rel_lum_rgb(b);
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

fn ensure_contrast_rgb(fg: [u8; 3], bg: [u8; 3], fallback: [u8; 3], min_ratio: f32) -> [u8; 3] {
    if contrast_rgb(fg, bg) >= min_ratio {
        return fg;
    }
    for step in 1..=10 {
        let t = step as f32 / 10.0;
        let cand = [
            (fg[0] as f32 * (1.0 - t) + fallback[0] as f32 * t).round() as u8,
            (fg[1] as f32 * (1.0 - t) + fallback[1] as f32 * t).round() as u8,
            (fg[2] as f32 * (1.0 - t) + fallback[2] as f32 * t).round() as u8,
        ];
        if contrast_rgb(cand, bg) >= min_ratio {
            return cand;
        }
    }
    fallback
}

pub fn resolve_notify_corner_radius(style: BubbleStyle) -> i32 {
    match style {
        BubbleStyle::Default => 12,
        BubbleStyle::SketchNote => 14,
        BubbleStyle::BoneSkull => 15,
        BubbleStyle::CharcoalCat => 16,
        BubbleStyle::Ladybug => 17,
        BubbleStyle::Blossom => 18,
    }
}

pub fn resolve_notify_colors(theme: NotifyTheme) -> NotifyColors {
    let pal = WaPalette::for_style(theme.theme_style, theme.dark_mode);
    if theme.bubble_style == BubbleStyle::Default {
        let accent_c = match theme.theme_style {
            ThemeStyle::IMessage => [pal.accent.r(), pal.accent.g(), pal.accent.b()],
            ThemeStyle::SkullIcon => {
                if theme.dark_mode {
                    [pal.accent_text.r(), pal.accent_text.g(), pal.accent_text.b()]
                } else {
                    [pal.accent.r(), pal.accent.g(), pal.accent.b()]
                }
            }
        };
        return NotifyColors {
            bg: [pal.bg_surface.r(), pal.bg_surface.g(), pal.bg_surface.b()],
            border: [pal.divider.r(), pal.divider.g(), pal.divider.b()],
            accent: accent_c,
            title: [pal.text_primary.r(), pal.text_primary.g(), pal.text_primary.b()],
            body: [pal.text_muted.r(), pal.text_muted.g(), pal.text_muted.b()],
            muted: [pal.text_muted.r(), pal.text_muted.g(), pal.text_muted.b()],
        };
    }

    let vis = resolve_bubble_visual(theme.bubble_style, &pal, true);
    let bg = [vis.bg.r(), vis.bg.g(), vis.bg.b()];
    let title = ensure_contrast_rgb(
        [vis.text.r(), vis.text.g(), vis.text.b()],
        bg,
        if rel_lum_rgb(bg) < 0.25 {
            [0xFF, 0xFF, 0xFF]
        } else {
            [0x14, 0x15, 0x18]
        },
        4.5,
    );
    let body = ensure_contrast_rgb(
        [vis.meta.r(), vis.meta.g(), vis.meta.b()],
        bg,
        title,
        4.5,
    );
    let border = match theme.bubble_style {
        BubbleStyle::BoneSkull => {
            if theme.dark_mode {
                [0x28, 0x2A, 0x30]
            } else {
                [0x48, 0x4B, 0x55]
            }
        }
        _ => [vis.stroke.color.r(), vis.stroke.color.g(), vis.stroke.color.b()],
    };
    let accent = match theme.bubble_style {
        BubbleStyle::Ladybug => {
            if theme.dark_mode {
                [0x74, 0xC9, 0x89]
            } else {
                [0x4E, 0xB3, 0x67]
            }
        }
        BubbleStyle::Blossom => {
            if theme.dark_mode {
                [0xF5, 0x9E, 0xBC]
            } else {
                [0xC2, 0x55, 0x7D]
            }
        }
        BubbleStyle::SketchNote => {
            if theme.dark_mode {
                [0x69, 0xA9, 0xD1]
            } else {
                [0x2B, 0x5C, 0x7E]
            }
        }
        BubbleStyle::CharcoalCat => {
            if theme.dark_mode {
                [0xF2, 0x9C, 0x8B]
            } else {
                [0xE0, 0x6D, 0x58]
            }
        }
        BubbleStyle::BoneSkull => [0xD9, 0x4E, 0x52],
        BubbleStyle::Default => unreachable!(),
    };
    NotifyColors {
        bg,
        border,
        accent,
        title,
        body,
        muted: body,
    }
}

struct ToastCanvas {
    w: i32,
    h: i32,
    bgra: Vec<u8>,
}

impl ToastCanvas {
    fn new(w: i32, h: i32, fill: [u8; 3]) -> Self {
        let w = w.max(1);
        let h = h.max(1);
        let mut bgra = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..(w * h) {
            bgra.push(fill[2]);
            bgra.push(fill[1]);
            bgra.push(fill[0]);
            bgra.push(255);
        }
        Self { w, h, bgra }
    }

    fn blend_px(&mut self, x: i32, y: i32, rgb: [u8; 3], cov: f32) {
        if x < 0 || y < 0 || x >= self.w || y >= self.h || cov <= 0.001 {
            return;
        }
        let a = cov.clamp(0.0, 1.0);
        let inv = 1.0 - a;
        let idx = ((y * self.w + x) * 4) as usize;
        self.bgra[idx] = (self.bgra[idx] as f32 * inv + rgb[2] as f32 * a)
            .round()
            .clamp(0.0, 255.0) as u8;
        self.bgra[idx + 1] = (self.bgra[idx + 1] as f32 * inv + rgb[1] as f32 * a)
            .round()
            .clamp(0.0, 255.0) as u8;
        self.bgra[idx + 2] = (self.bgra[idx + 2] as f32 * inv + rgb[0] as f32 * a)
            .round()
            .clamp(0.0, 255.0) as u8;
        self.bgra[idx + 3] = 255;
    }

    fn rounded_box_sdf(px: f32, py: f32, x0: f32, y0: f32, x1: f32, y1: f32, r: f32) -> f32 {
        let cx = (x0 + x1) * 0.5;
        let cy = (y0 + y1) * 0.5;
        let hw = ((x1 - x0) * 0.5 - r).max(0.0);
        let hh = ((y1 - y0) * 0.5 - r).max(0.0);
        let qx = (px - cx).abs() - hw;
        let qy = (py - cy).abs() - hh;
        qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
    }

    fn apply_rounded_card_border(&mut self, radius: f32, border: [u8; 3], stroke_w: f32) {
        let w_f = self.w as f32;
        let h_f = self.h as f32;
        let half = stroke_w * 0.5;
        for y in 0..self.h {
            let py = y as f32 + 0.5;
            for x in 0..self.w {
                let px = x as f32 + 0.5;
                let d = Self::rounded_box_sdf(px, py, 0.5, 0.5, w_f - 0.5, h_f - 0.5, radius);
                let stroke_cov = if d >= -half {
                    ((d + half + 0.75) / 1.5).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                if stroke_cov > 0.001 {
                    self.blend_px(x, y, border, stroke_cov);
                }
            }
        }
    }

    fn stroke_rounded_rect(
        &mut self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        radius: f32,
        color: [u8; 3],
        stroke_w: f32,
        alpha: f32,
    ) {
        let min_x = (x0 - stroke_w - 2.0).floor().max(0.0) as i32;
        let min_y = (y0 - stroke_w - 2.0).floor().max(0.0) as i32;
        let max_x = (x1 + stroke_w + 2.0).ceil().min((self.w - 1) as f32) as i32;
        let max_y = (y1 + stroke_w + 2.0).ceil().min((self.h - 1) as f32) as i32;
        let half = stroke_w * 0.5;
        for y in min_y..=max_y {
            let py = y as f32 + 0.5;
            for x in min_x..=max_x {
                let px = x as f32 + 0.5;
                let d = Self::rounded_box_sdf(px, py, x0, y0, x1, y1, radius).abs();
                let cov = ((half + 0.65 - d) / 1.3).clamp(0.0, 1.0) * alpha;
                self.blend_px(x, y, color, cov);
            }
        }
    }

    fn fill_rounded_rect(
        &mut self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        radius: f32,
        color: [u8; 3],
        alpha: f32,
    ) {
        let min_x = (x0 - 2.0).floor().max(0.0) as i32;
        let min_y = (y0 - 2.0).floor().max(0.0) as i32;
        let max_x = (x1 + 2.0).ceil().min((self.w - 1) as f32) as i32;
        let max_y = (y1 + 2.0).ceil().min((self.h - 1) as f32) as i32;
        for y in min_y..=max_y {
            let py = y as f32 + 0.5;
            for x in min_x..=max_x {
                let px = x as f32 + 0.5;
                let d = Self::rounded_box_sdf(px, py, x0, y0, x1, y1, radius);
                let cov = ((0.65 - d) / 1.3).clamp(0.0, 1.0) * alpha;
                self.blend_px(x, y, color, cov);
            }
        }
    }

    fn fill_circle(&mut self, cx: f32, cy: f32, r: f32, color: [u8; 3], alpha: f32) {
        if r <= 0.0 || alpha <= 0.001 {
            return;
        }
        let min_x = (cx - r - 2.0).floor().max(0.0) as i32;
        let min_y = (cy - r - 2.0).floor().max(0.0) as i32;
        let max_x = (cx + r + 2.0).ceil().min((self.w - 1) as f32) as i32;
        let max_y = (cy + r + 2.0).ceil().min((self.h - 1) as f32) as i32;
        for y in min_y..=max_y {
            let dy = y as f32 + 0.5 - cy;
            for x in min_x..=max_x {
                let dx = x as f32 + 0.5 - cx;
                let dist = dx.hypot(dy);
                let cov = ((r + 0.6 - dist) / 1.2).clamp(0.0, 1.0) * alpha;
                self.blend_px(x, y, color, cov);
            }
        }
    }

    fn stroke_circle(&mut self, cx: f32, cy: f32, r: f32, color: [u8; 3], stroke_w: f32, alpha: f32) {
        if r <= 0.0 || stroke_w <= 0.0 || alpha <= 0.001 {
            return;
        }
        let half = stroke_w * 0.5;
        let pad = r + half + 2.0;
        let min_x = (cx - pad).floor().max(0.0) as i32;
        let min_y = (cy - pad).floor().max(0.0) as i32;
        let max_x = (cx + pad).ceil().min((self.w - 1) as f32) as i32;
        let max_y = (cy + pad).ceil().min((self.h - 1) as f32) as i32;
        for y in min_y..=max_y {
            let dy = y as f32 + 0.5 - cy;
            for x in min_x..=max_x {
                let dx = x as f32 + 0.5 - cx;
                let d = (dx.hypot(dy) - r).abs();
                let cov = ((half + 0.6 - d) / 1.2).clamp(0.0, 1.0) * alpha;
                self.blend_px(x, y, color, cov);
            }
        }
    }

    fn draw_segment(
        &mut self,
        ax: f32,
        ay: f32,
        bx: f32,
        by: f32,
        width: f32,
        color: [u8; 3],
        alpha: f32,
    ) {
        let half = width * 0.5;
        let pad = half + 2.0;
        let min_x = (ax.min(bx) - pad).floor().max(0.0) as i32;
        let min_y = (ay.min(by) - pad).floor().max(0.0) as i32;
        let max_x = (ax.max(bx) + pad).ceil().min((self.w - 1) as f32) as i32;
        let max_y = (ay.max(by) + pad).ceil().min((self.h - 1) as f32) as i32;
        let vx = bx - ax;
        let vy = by - ay;
        let len_sq = vx * vx + vy * vy;
        for y in min_y..=max_y {
            let py = y as f32 + 0.5;
            for x in min_x..=max_x {
                let px = x as f32 + 0.5;
                let t = if len_sq > 1e-6 {
                    (((px - ax) * vx + (py - ay) * vy) / len_sq).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let dist = (px - (ax + vx * t)).hypot(py - (ay + vy * t));
                let cov = ((half + 0.6 - dist) / 1.2).clamp(0.0, 1.0) * alpha;
                self.blend_px(x, y, color, cov);
            }
        }
    }

    fn draw_polyline(&mut self, pts: &[(f32, f32)], width: f32, color: [u8; 3], alpha: f32) {
        for win in pts.windows(2) {
            self.draw_segment(win[0].0, win[0].1, win[1].0, win[1].1, width, color, alpha);
        }
    }

    fn draw_four_point_star(&mut self, cx: f32, cy: f32, radius: f32, color: [u8; 3], alpha: f32) {
        let w = radius * 0.28;
        let min_x = (cx - radius - 1.5).floor().max(0.0) as i32;
        let min_y = (cy - radius - 1.5).floor().max(0.0) as i32;
        let max_x = (cx + radius + 1.5).ceil().min((self.w - 1) as f32) as i32;
        let max_y = (cy + radius + 1.5).ceil().min((self.h - 1) as f32) as i32;
        for y in min_y..=max_y {
            let dy = (y as f32 + 0.5 - cy).abs();
            for x in min_x..=max_x {
                let dx = (x as f32 + 0.5 - cx).abs();
                let d_v = (dx / w + dy / radius) - 1.0;
                let d_h = (dx / radius + dy / w) - 1.0;
                let d = d_v.min(d_h) * w.min(radius);
                let cov = ((0.6 - d) / 1.2).clamp(0.0, 1.0) * alpha;
                self.blend_px(x, y, color, cov);
            }
        }
    }

    fn blit_rgba(&mut self, dx: i32, dy: i32, src_w: i32, src_h: i32, rgba: &[u8]) {
        if src_w <= 0 || src_h <= 0 || rgba.len() < (src_w * src_h * 4) as usize {
            return;
        }
        for sy in 0..src_h {
            let ty = dy + sy;
            if ty < 0 || ty >= self.h {
                continue;
            }
            for sx in 0..src_w {
                let tx = dx + sx;
                if tx < 0 || tx >= self.w {
                    continue;
                }
                let sidx = ((sy * src_w + sx) * 4) as usize;
                let a = rgba[sidx + 3];
                if a > 0 {
                    self.blend_px(
                        tx,
                        ty,
                        [rgba[sidx], rgba[sidx + 1], rgba[sidx + 2]],
                        a as f32 / 255.0,
                    );
                }
            }
        }
    }
}

fn draw_toast_mini_bone(
    c: &mut ToastCanvas,
    cx: f32,
    cy: f32,
    scale: f32,
    angle_rad: f32,
    fill: [u8; 3],
    outline: [u8; 3],
) {
    let (sin_a, cos_a) = angle_rad.sin_cos();
    let pt = |dx: f32, dy: f32| -> (f32, f32) {
        (
            cx + (dx * cos_a - dy * sin_a) * scale,
            cy + (dx * sin_a + dy * cos_a) * scale,
        )
    };
    let (ax, ay) = pt(-3.6, 0.0);
    let (bx, by) = pt(3.6, 0.0);
    c.draw_segment(ax, ay, bx, by, 3.0 * scale, outline, 1.0);
    c.draw_segment(ax, ay, bx, by, 1.9 * scale, fill, 1.0);
    for &(kx, ky) in &[(-4.2, -1.2), (-4.2, 1.2), (4.2, -1.2), (4.2, 1.2)] {
        let (px, py) = pt(kx, ky);
        c.fill_circle(px, py, 1.55 * scale, fill, 1.0);
        c.stroke_circle(px, py, 1.55 * scale, outline, 0.75 * scale, 1.0);
    }
    let (iax, iay) = pt(-3.3, 0.0);
    let (ibx, iby) = pt(3.3, 0.0);
    c.draw_segment(iax, iay, ibx, iby, 1.8 * scale, fill, 1.0);
}

fn draw_toast_cat_paw(
    c: &mut ToastCanvas,
    cx: f32,
    cy: f32,
    scale: f32,
    fill: [u8; 3],
    outline: [u8; 3],
) {
    let main_r = 2.55 * scale;
    c.fill_circle(cx, cy + 0.9 * scale, main_r, fill, 1.0);
    c.stroke_circle(cx, cy + 0.9 * scale, main_r, outline, 0.75 * scale, 1.0);
    for (dx, dy, r) in [
        (-2.5 * scale, -1.9 * scale, 1.08 * scale),
        (0.0, -2.75 * scale, 1.15 * scale),
        (2.5 * scale, -1.9 * scale, 1.08 * scale),
    ] {
        c.fill_circle(cx + dx, cy + dy, r, fill, 1.0);
        c.stroke_circle(cx + dx, cy + dy, r, outline, 0.65 * scale, 1.0);
    }
}

fn draw_toast_yarn_ball(
    c: &mut ToastCanvas,
    cx: f32,
    cy: f32,
    r: f32,
    base_col: [u8; 3],
    line_col: [u8; 3],
    tail_dir: f32,
) {
    c.fill_circle(cx, cy, r, base_col, 1.0);
    c.stroke_circle(cx, cy, r, line_col, 0.95, 1.0);
    c.draw_polyline(
        &[
            (cx - r * 0.72, cy - r * 0.28),
            (cx - r * 0.1, cy - r * 0.62),
            (cx + r * 0.72, cy - r * 0.15),
        ],
        0.8,
        line_col,
        0.85,
    );
    c.draw_polyline(
        &[
            (cx - r * 0.68, cy + r * 0.25),
            (cx + r * 0.05, cy - r * 0.08),
            (cx + r * 0.68, cy + r * 0.35),
        ],
        0.8,
        line_col,
        0.85,
    );
    c.draw_segment(
        cx - r * 0.35,
        cy + r * 0.68,
        cx + r * 0.35,
        cy + r * 0.65,
        0.75,
        line_col,
        0.75,
    );
    c.draw_polyline(
        &[
            (cx + tail_dir * r * 0.85, cy + r * 0.55),
            (cx + tail_dir * (r + 3.2), cy + r * 0.95),
            (cx + tail_dir * (r + 6.4), cy + r * 0.45),
        ],
        0.9,
        base_col,
        1.0,
    );
}

fn draw_toast_kawaii_daisy(
    c: &mut ToastCanvas,
    cx: f32,
    cy: f32,
    radius: f32,
    petal_col: [u8; 3],
    center_col: [u8; 3],
    outline_col: [u8; 3],
    rot: f32,
) {
    let petal_r = radius * 0.44;
    let orbit = radius * 0.62;
    for i in 0..5usize {
        let a = (i as f32) * std::f32::consts::TAU / 5.0 + rot;
        let px = cx + a.cos() * orbit;
        let py = cy + a.sin() * orbit;
        c.fill_circle(px, py, petal_r, petal_col, 1.0);
        c.stroke_circle(px, py, petal_r, outline_col, 0.6, 0.75);
    }
    c.fill_circle(cx, cy, radius * 0.36, center_col, 1.0);
    c.fill_circle(
        cx - radius * 0.11,
        cy - radius * 0.11,
        (radius * 0.10).max(0.5),
        [255, 255, 255],
        0.82,
    );
}

fn draw_toast_cute_ladybug(c: &mut ToastCanvas, cx: f32, cy: f32, scale: f32, angle_rad: f32) {
    let beetle_ink = [0x20, 0x10, 0x14];
    let shell_red = [0xF5, 0x33, 0x3E];
    let blush = [0xFF, 0x8F, 0xA3];
    let shell_r = 7.6 * scale;
    let (sin_a, cos_a) = angle_rad.sin_cos();
    let pt = |dx: f32, dy: f32| -> (f32, f32) {
        (
            cx + (dx * cos_a - dy * sin_a) * scale,
            cy + (dx * sin_a + dy * cos_a) * scale,
        )
    };

    for side in [-1.0_f32, 1.0_f32] {
        for &dy in &[-2.5_f32, 0.7, 3.8] {
            c.draw_polyline(
                &[
                    pt(side * 7.0, dy),
                    pt(side * 9.1, dy - 0.7),
                    pt(side * 10.3, dy + 1.2),
                ],
                1.05 * scale,
                beetle_ink,
                1.0,
            );
        }
    }

    let head_y = -6.4_f32;
    for side in [-1.0_f32, 1.0_f32] {
        let a0 = pt(side * 1.2, head_y - 2.6);
        let a1 = pt(side * 2.5, head_y - 4.3);
        let a2 = pt(side * 3.8, head_y - 5.0);
        c.draw_polyline(&[a0, a1, a2], 0.95 * scale, beetle_ink, 1.0);
        c.fill_circle(a2.0, a2.1, 1.0 * scale, beetle_ink, 1.0);
    }
    let head = pt(0.0, head_y);
    c.fill_circle(head.0, head.1, 3.8 * scale, beetle_ink, 1.0);
    for side in [-1.0_f32, 1.0_f32] {
        let eye_w = pt(side * 1.45, head_y - 0.6);
        let eye_p = pt(side * 1.45, head_y - 0.5);
        let cheek = pt(side * 2.4, head_y + 0.7);
        c.fill_circle(eye_w.0, eye_w.1, 1.1 * scale, [255, 255, 255], 1.0);
        c.fill_circle(eye_p.0, eye_p.1, 0.52 * scale, beetle_ink, 1.0);
        c.fill_circle(cheek.0, cheek.1, 0.75 * scale, blush, 1.0);
    }

    c.fill_circle(cx, cy, shell_r, shell_red, 1.0);
    c.stroke_circle(cx, cy, shell_r, beetle_ink, 1.25 * scale, 1.0);

    c.draw_polyline(
        &[pt(-3.6, -5.6), pt(0.0, -4.3), pt(3.6, -5.6)],
        1.1 * scale,
        beetle_ink,
        1.0,
    );
    let sp0 = pt(0.0, -4.3);
    let sp1 = pt(0.0, 7.0);
    c.draw_segment(sp0.0, sp0.1, sp1.0, sp1.1, 1.15 * scale, beetle_ink, 1.0);
    c.draw_polyline(
        &[pt(-1.4, 7.4), pt(0.0, 6.1), pt(1.4, 7.4)],
        1.0 * scale,
        beetle_ink,
        1.0,
    );
    for side in [-1.0_f32, 1.0_f32] {
        let s1 = pt(side * 3.5, -1.4);
        let s2 = pt(side * 2.8, 3.2);
        c.fill_circle(s1.0, s1.1, 1.65 * scale, beetle_ink, 1.0);
        c.fill_circle(s2.0, s2.1, 1.35 * scale, beetle_ink, 1.0);
    }

    let sh1 = pt(-4.3, -3.9);
    let sh2 = pt(-2.9, -4.7);
    c.fill_circle(sh1.0, sh1.1, 1.2 * scale, [255, 255, 255], 0.80);
    c.fill_circle(sh2.0, sh2.1, 0.65 * scale, [255, 255, 255], 0.72);
}

fn draw_toast_sakura_blossom(
    c: &mut ToastCanvas,
    cx: f32,
    cy: f32,
    scale: f32,
    petal_col: [u8; 3],
    leaf_col: [u8; 3],
    center_gold: [u8; 3],
    rot: f32,
    with_leaves: bool,
) {
    if with_leaves {
        c.fill_circle(cx - 5.5 * scale, cy + 1.8 * scale, 2.2 * scale, leaf_col, 1.0);
        c.fill_circle(cx + 5.5 * scale, cy + 1.8 * scale, 2.2 * scale, leaf_col, 1.0);
    }
    for idx in 0..5usize {
        let ang = (idx as f32) * std::f32::consts::TAU / 5.0 + rot;
        c.fill_circle(
            cx + ang.cos() * 4.0 * scale,
            cy + ang.sin() * 4.0 * scale,
            2.65 * scale,
            petal_col,
            1.0,
        );
    }
    c.fill_circle(cx, cy, 1.9 * scale, center_gold, 1.0);
    c.fill_circle(cx - 0.55 * scale, cy - 0.55 * scale, 0.55 * scale, [255, 255, 255], 0.78);
}

pub(crate) fn render_toast_card_bgra(w: i32, h: i32, dpi: i32, theme: NotifyTheme) -> Vec<u8> {
    let s = dpi.max(72) as f32 / 96.0;
    let colors = resolve_notify_colors(theme);
    let dark = theme.dark_mode;
    let bg_is_dark = rel_lum_rgb(colors.bg) < 0.25;
    let radius = resolve_notify_corner_radius(theme.bubble_style) as f32 * s;
    let mut canvas = ToastCanvas::new(w, h, colors.bg);

    match theme.bubble_style {
        BubbleStyle::Default => {
            let stripe_w = (4.0 * s).max(3.0);
            canvas.fill_rounded_rect(
                6.0 * s,
                10.0 * s,
                6.0 * s + stripe_w,
                h as f32 - 10.0 * s,
                stripe_w * 0.5,
                colors.accent,
                1.0,
            );
            let icon_sz = ((40.0 * s).round() as i32).max(24);
            let (rgba, iw, ih) = generate_app_icon_rgba(icon_sz as u32, false);
            canvas.blit_rgba(
                (14.0 * s + stripe_w).round() as i32,
                (h - icon_sz) / 2,
                iw as i32,
                ih as i32,
                &rgba,
            );
            canvas.apply_rounded_card_border(radius, colors.border, (1.0 * s).max(1.0));
        }
        BubbleStyle::BoneSkull => {
            let bone = [0xF7, 0xF3, 0xE8];
            let ink = [0x18, 0x19, 0x1D];
            let outline = if bg_is_dark { ink } else { [0x28, 0x2A, 0x30] };
            let ember = [0xD9, 0x4E, 0x52];
            let spark = if bg_is_dark {
                [0xE8, 0xE2, 0xD2]
            } else {
                [0x64, 0x66, 0x70]
            };

            let inner_frame = if bg_is_dark { bone } else { ink };
            canvas.stroke_rounded_rect(
                4.0 * s,
                4.0 * s,
                w as f32 - 4.0 * s,
                h as f32 - 4.0 * s,
                (radius - 3.0 * s).max(4.0),
                inner_frame,
                (0.9 * s).max(0.8),
                0.22,
            );

            // Hero BoneSkull sprite + diagonal bone behind shoulder
            draw_toast_mini_bone(
                &mut canvas,
                50.0 * s,
                56.0 * s,
                1.18 * s,
                0.62,
                bone,
                outline,
            );
            let sprite_sz = ((48.0 * s).round() as i32).max(28);
            let skull_rgba = generate_mascot_rgba(
                MascotStyle::Skull,
                CatPose::ChillLounge,
                bg_is_dark,
                sprite_sz as usize,
            );
            canvas.blit_rgba(
                (35.0 * s).round() as i32 - sprite_sz / 2,
                (44.0 * s).round() as i32 - sprite_sz / 2,
                sprite_sz,
                sprite_sz,
                &skull_rgba,
            );

            // Bottom-left crossed mini bones + 4-point editorial star + ember beads
            draw_toast_mini_bone(&mut canvas, 24.0 * s, 80.5 * s, 0.85 * s, 0.50, bone, outline);
            draw_toast_mini_bone(&mut canvas, 24.0 * s, 80.5 * s, 0.85 * s, -0.50, bone, outline);
            canvas.draw_four_point_star(38.0 * s, 80.5 * s, 3.6 * s, spark, 0.95);
            canvas.fill_circle(45.5 * s, 81.2 * s, 1.7 * s, ember, 1.0);
            canvas.fill_circle(51.0 * s, 81.2 * s, 1.2 * s, bone, 0.9);

            // Bottom-right bone charm + sparkle + ember accent
            draw_toast_mini_bone(&mut canvas, w as f32 - 36.0 * s, 80.5 * s, 0.78 * s, -0.35, bone, outline);
            canvas.draw_four_point_star(w as f32 - 22.0 * s, 79.8 * s, 3.1 * s, spark, 0.95);
            canvas.fill_circle(w as f32 - 14.5 * s, 80.5 * s, 1.5 * s, ember, 1.0);

            canvas.apply_rounded_card_border(radius, colors.border, (1.6 * s).max(1.2));
        }
        BubbleStyle::CharcoalCat => {
            let ink = if dark {
                [0xEF, 0xEC, 0xE4]
            } else {
                [0x1E, 0x1B, 0x18]
            };
            let paw_fill = if dark {
                [0xE8, 0xB8, 0xA8]
            } else {
                [0x2F, 0x2A, 0x25]
            };
            let yarn_col = if dark {
                [0xF2, 0x9C, 0x8B]
            } else {
                [0xE0, 0x6D, 0x58]
            };
            let gold_spark = if dark {
                [0xF5, 0xCA, 0x6A]
            } else {
                [0xDF, 0x9D, 0x28]
            };
            let outline = if dark {
                [0x18, 0x16, 0x14]
            } else {
                [0xFF, 0xFA, 0xF2]
            };

            let sprite_sz = ((48.0 * s).round() as i32).max(28);
            let cat_rgba = generate_mascot_rgba(
                MascotStyle::Cat,
                CatPose::GuardPeek,
                bg_is_dark,
                sprite_sz as usize,
            );
            canvas.blit_rgba(
                (35.0 * s).round() as i32 - sprite_sz / 2,
                (44.0 * s).round() as i32 - sprite_sz / 2,
                sprite_sz,
                sprite_sz,
                &cat_rgba,
            );
            for dx_off in [-8.0_f32, 8.0] {
                canvas.fill_circle((35.0 + dx_off) * s, 63.0 * s, 2.2 * s, ink, 1.0);
                canvas.stroke_circle((35.0 + dx_off) * s, 63.0 * s, 2.2 * s, outline, 0.8 * s, 1.0);
            }

            // Curled charcoal tail + yarn ball + paw steps along bottom-left
            canvas.draw_polyline(
                &[
                    (17.0 * s, 82.0 * s),
                    (11.5 * s, 83.2 * s),
                    (8.8 * s, 79.0 * s),
                    (10.8 * s, 74.5 * s),
                ],
                2.7 * s,
                ink,
                1.0,
            );
            draw_toast_yarn_ball(&mut canvas, 25.0 * s, 81.5 * s, 4.6 * s, yarn_col, ink, 1.0);
            draw_toast_cat_paw(&mut canvas, 39.0 * s, 80.5 * s, 0.85 * s, paw_fill, outline);
            draw_toast_cat_paw(&mut canvas, 50.0 * s, 81.5 * s, 0.68 * s, paw_fill, outline);

            // Bottom-right kitty paw charm + gold sparkle
            draw_toast_cat_paw(&mut canvas, w as f32 - 30.0 * s, 80.5 * s, 0.82 * s, paw_fill, outline);
            canvas.draw_four_point_star(w as f32 - 19.0 * s, 79.5 * s, 3.1 * s, gold_spark, 1.0);
            canvas.fill_circle(w as f32 - 13.5 * s, 80.8 * s, 1.3 * s, yarn_col, 1.0);

            canvas.apply_rounded_card_border(radius, colors.border, (1.6 * s).max(1.2));
        }
        BubbleStyle::Ladybug => {
            let sprout = if dark {
                [0x74, 0xC9, 0x89]
            } else {
                [0x4E, 0xB3, 0x67]
            };
            let sprout_dark = if dark {
                [0x36, 0x6E, 0x45]
            } else {
                [0x2B, 0x6E, 0x3C]
            };
            let daisy_white = [0xFF, 0xFA, 0xF4];
            let daisy_pink = [0xFF, 0xD2, 0xE0];
            let daisy_cream = [0xFF, 0xF1, 0xC6];
            let daisy_center = [0xFA, 0xC6, 0x48];

            // Top-left floral sprig
            canvas.fill_circle(16.0 * s, 11.5 * s, 2.5 * s, sprout, 1.0);
            canvas.fill_circle(25.5 * s, 11.2 * s, 2.1 * s, sprout, 1.0);
            draw_toast_kawaii_daisy(&mut canvas, 20.5 * s, 11.2 * s, 3.6 * s, daisy_white, daisy_center, sprout_dark, 0.25);
            draw_toast_kawaii_daisy(&mut canvas, 29.0 * s, 12.0 * s, 2.8 * s, daisy_pink, daisy_center, sprout_dark, -0.15);

            // Hero spotted ladybug perched on a clover leaf + daisies on left
            canvas.fill_circle(26.0 * s, 50.0 * s, 6.2 * s, sprout, 0.95);
            canvas.stroke_circle(26.0 * s, 50.0 * s, 6.2 * s, sprout_dark, 1.0 * s, 0.85);
            canvas.fill_circle(45.0 * s, 39.0 * s, 5.2 * s, sprout, 0.95);
            draw_toast_kawaii_daisy(&mut canvas, 48.0 * s, 35.0 * s, 5.0 * s, daisy_white, daisy_center, sprout_dark, 0.2);
            draw_toast_kawaii_daisy(&mut canvas, 24.0 * s, 55.0 * s, 4.4 * s, daisy_cream, daisy_center, sprout_dark, 0.4);
            draw_toast_cute_ladybug(&mut canvas, 35.0 * s, 45.0 * s, 1.62 * s, 0.36);

            // Bottom-left floral cluster
            canvas.fill_circle(15.0 * s, 79.0 * s, 2.8 * s, sprout, 1.0);
            canvas.fill_circle(27.0 * s, 81.5 * s, 2.6 * s, sprout, 1.0);
            draw_toast_kawaii_daisy(&mut canvas, 20.0 * s, 79.5 * s, 4.8 * s, daisy_white, daisy_center, sprout_dark, -0.2);
            draw_toast_kawaii_daisy(&mut canvas, 33.0 * s, 81.0 * s, 4.0 * s, daisy_cream, daisy_center, sprout_dark, 0.15);
            draw_toast_kawaii_daisy(&mut canvas, 44.5 * s, 80.5 * s, 3.3 * s, daisy_pink, daisy_center, sprout_dark, 0.45);

            // Bottom-right companion mini ladybug + flight trail + daisy
            let trail_col = [0xFF, 0xE0, 0xE2];
            for step in 0..4usize {
                let t = step as f32;
                canvas.fill_circle(
                    (w as f32 - 58.0 * s) + t * 5.2 * s,
                    81.5 * s - (t * 0.7).sin() * 1.4 * s,
                    (1.3 - t * 0.14).max(0.7) * s,
                    trail_col,
                    0.85,
                );
            }
            draw_toast_kawaii_daisy(&mut canvas, w as f32 - 34.0 * s, 80.5 * s, 3.2 * s, daisy_white, daisy_center, sprout_dark, 0.1);
            draw_toast_cute_ladybug(&mut canvas, w as f32 - 19.0 * s, 77.5 * s, 0.84 * s, -0.52);

            canvas.apply_rounded_card_border(radius, colors.border, (1.6 * s).max(1.2));
        }
        BubbleStyle::Blossom => {
            let petal = if dark {
                [0xF5, 0x9E, 0xBC]
            } else {
                [0xFF, 0x9C, 0xBE]
            };
            let leaf = if dark {
                [0x6E, 0xBA, 0x85]
            } else {
                [0x4E, 0x9C, 0x67]
            };
            let center_gold = [0xFA, 0xC8, 0x46];

            // Soft sakura halo + layered hero sakura blossom
            canvas.fill_circle(35.0 * s, 45.0 * s, 21.0 * s, petal, 0.22);
            draw_toast_sakura_blossom(
                &mut canvas,
                34.5 * s,
                44.0 * s,
                2.05 * s,
                petal,
                leaf,
                center_gold,
                -0.25,
                true,
            );
            draw_toast_sakura_blossom(
                &mut canvas,
                49.0 * s,
                57.0 * s,
                1.05 * s,
                petal,
                leaf,
                center_gold,
                0.35,
                false,
            );

            // Top-left & bottom corner blossoms + drifting petals
            draw_toast_sakura_blossom(&mut canvas, 19.0 * s, 14.0 * s, 0.95 * s, petal, leaf, center_gold, 0.1, true);
            draw_toast_sakura_blossom(&mut canvas, 21.0 * s, 79.0 * s, 1.15 * s, petal, leaf, center_gold, 0.0, true);
            canvas.fill_circle(37.0 * s, 80.5 * s, 2.2 * s, petal, 0.80);
            canvas.fill_circle(45.0 * s, 78.5 * s, 1.6 * s, petal, 0.70);

            draw_toast_sakura_blossom(&mut canvas, w as f32 - 22.0 * s, 78.5 * s, 1.05 * s, petal, leaf, center_gold, -0.3, true);
            canvas.fill_circle(w as f32 - 38.0 * s, 80.5 * s, 1.9 * s, petal, 0.78);

            canvas.apply_rounded_card_border(radius, colors.border, (1.5 * s).max(1.1));
        }
        BubbleStyle::SketchNote => {
            let pen = if dark {
                [0x8B, 0xC6, 0xEB]
            } else {
                [0x2B, 0x5C, 0x7E]
            };

            // Faint ruled notebook paper lines across the card
            for y_pt in [27.0_f32, 47.0, 67.0] {
                canvas.draw_segment(12.0 * s, y_pt * s, w as f32 - 12.0 * s, y_pt * s, 0.8 * s, pen, 0.10);
            }
            // Secondary hand-drawn offset inner frame
            canvas.stroke_rounded_rect(
                3.2 * s,
                3.2 * s,
                w as f32 - 2.0 * s,
                h as f32 - 2.0 * s,
                (radius - 2.0 * s).max(4.0),
                pen,
                (0.95 * s).max(0.8),
                0.50,
            );

            // Left framed Cinder badge with offset sketchy rings
            let icon_sz = ((32.0 * s).round() as i32).max(20);
            let (rgba, iw, ih) = generate_app_icon_rgba(icon_sz as u32, false);
            canvas.blit_rgba(
                (36.0 * s).round() as i32 - icon_sz / 2,
                (45.0 * s).round() as i32 - icon_sz / 2,
                iw as i32,
                ih as i32,
                &rgba,
            );
            canvas.stroke_circle(36.0 * s, 45.0 * s, 21.0 * s, pen, 1.15 * s, 0.85);
            canvas.stroke_circle(37.4 * s, 46.2 * s, 21.0 * s, pen, 0.9 * s, 0.45);

            // Hand-drawn doodle circles & `+` sparkles in bottom corners
            canvas.draw_segment(17.0 * s, 80.5 * s, 24.0 * s, 80.5 * s, 1.1 * s, pen, 0.80);
            canvas.draw_segment(20.5 * s, 77.0 * s, 20.5 * s, 84.0 * s, 1.1 * s, pen, 0.80);
            canvas.stroke_circle(33.0 * s, 80.5 * s, 3.8 * s, pen, 1.1 * s, 0.85);
            canvas.stroke_circle(37.0 * s, 81.5 * s, 2.5 * s, pen, 1.0 * s, 0.85);

            canvas.draw_segment(w as f32 - 23.0 * s, 79.5 * s, w as f32 - 16.0 * s, 79.5 * s, 1.1 * s, pen, 0.80);
            canvas.draw_segment(w as f32 - 19.5 * s, 76.0 * s, w as f32 - 19.5 * s, 83.0 * s, 1.1 * s, pen, 0.80);
            canvas.stroke_circle(w as f32 - 33.0 * s, 80.5 * s, 3.3 * s, pen, 1.1 * s, 0.85);

            canvas.apply_rounded_card_border(radius, colors.border, (1.4 * s).max(1.1));
        }
    }

    canvas.bgra
}

#[derive(Debug, Clone)]
pub(crate) struct NotifyPayload {
    pub title: String,
    pub body: String,
    pub theme: NotifyTheme,
    pub sound: NotifySoundConfig,
    pub chat_jid: Option<String>,
}

type ClickTargetSlot = (
    Arc<AtomicBool>,
    Arc<Mutex<Option<String>>>,
    Arc<Mutex<Option<egui::Context>>>,
);

static CLICK_TARGET: OnceLock<ClickTargetSlot> = OnceLock::new();

pub fn init_click_target(
    show_window_signal: Arc<AtomicBool>,
    open_chat_signal: Arc<Mutex<Option<String>>>,
    egui_ctx_slot: Arc<Mutex<Option<egui::Context>>>,
) {
    let _ = CLICK_TARGET.set((show_window_signal, open_chat_signal, egui_ctx_slot));
}

pub(crate) fn dispatch_click_target(
    sig: &AtomicBool,
    open_chat: &Mutex<Option<String>>,
    ctx_slot: &Mutex<Option<egui::Context>>,
    chat_jid: Option<String>,
) {
    if let Some(jid) = chat_jid
        && let Ok(mut guard) = open_chat.lock()
    {
        *guard = Some(jid);
    }
    sig.store(true, Ordering::SeqCst);
    if let Ok(guard) = ctx_slot.lock()
        && let Some(ctx) = guard.as_ref()
    {
        ctx.request_repaint();
    }
}

pub(crate) fn is_toast_close_hit(x: i32, y: i32, width: i32, dpi: i32) -> bool {
    let close_zone = ((30_i64 * dpi.max(72) as i64) + 48) as i32 / 96;
    x >= width - close_zone && y <= close_zone
}

pub(crate) fn should_activate_toast_click(
    pressed_inside: bool,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    dpi: i32,
) -> bool {
    pressed_inside
        && x >= 0
        && y >= 0
        && x < width
        && y < height
        && !is_toast_close_hit(x, y, width, dpi)
}

pub(crate) fn trigger_click_target(chat_jid: Option<String>) {
    if let Some((sig, open_chat, ctx_slot)) = CLICK_TARGET.get() {
        dispatch_click_target(sig, open_chat, ctx_slot, chat_jid);
    }
    let _ = crate::tray::restore_and_focus_main_window();
    if let Some((_, _, ctx_slot)) = CLICK_TARGET.get()
        && let Ok(guard) = ctx_slot.lock()
        && let Some(ctx) = guard.as_ref()
    {
        ctx.request_repaint();
    }
}

static QUEUE: OnceLock<Mutex<VecDeque<NotifyPayload>>> = OnceLock::new();

fn payload_queue() -> &'static Mutex<VecDeque<NotifyPayload>> {
    QUEUE.get_or_init(|| Mutex::new(VecDeque::new()))
}

pub(crate) fn pop_latest_queued() -> Option<NotifyPayload> {
    let Ok(mut q) = payload_queue().lock() else {
        return None;
    };
    let latest = q.pop_back();
    q.clear();
    latest
}

fn show_fallback_os_notif(title: &str, body: &str) {
    let _ = notify_rust::Notification::new()
        .appname("Cinder")
        .summary(title)
        .body(body)
        .show();
}

fn notif_signal_tx() -> &'static SyncSender<()> {
    static TX: OnceLock<SyncSender<()>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = sync_channel::<()>(4);
        let _ = std::thread::Builder::new()
            .name("wa-notify".into())
            .spawn(move || {
                while rx.recv().is_ok() {
                    let Some(payload) = pop_latest_queued() else {
                        continue;
                    };
                    #[cfg(windows)]
                    {
                        crate::audio::play_notification_sound(payload.sound.clone());
                        if !win_toast::show_toast(payload.clone()) {
                            show_fallback_os_notif(&payload.title, &payload.body);
                        }
                    }
                    #[cfg(not(windows))]
                    {
                        crate::audio::play_notification_sound(payload.sound.clone());
                        show_fallback_os_notif(&payload.title, &payload.body);
                    }
                }
            });
        tx
    })
}

pub(crate) fn normalize_notif_text(raw: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(max_chars));
    let mut last_was_space = true;
    let mut count = 0usize;
    for ch in raw.chars() {
        if ch.is_whitespace() || ch.is_control() {
            if !last_was_space && count < max_chars {
                out.push(' ');
                count += 1;
                last_was_space = true;
            }
        } else {
            if count >= max_chars {
                break;
            }
            out.push(ch);
            count += 1;
            last_was_space = false;
        }
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out
}

pub(crate) fn wrap_two_lines_with<F>(text: &str, max_width: i32, mut measure: F) -> (String, String)
where
    F: FnMut(&str) -> i32,
{
    if text.is_empty() || max_width <= 0 || measure(text) <= max_width {
        return (text.to_string(), String::new());
    }

    let mut offsets: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
    offsets.push(text.len());
    let mut lo = 1usize;
    let mut hi = offsets.len() - 1;
    let mut best_idx = 1usize;
    while lo <= hi {
        let mid = lo + (hi - lo) / 2;
        if measure(&text[..offsets[mid]]) <= max_width {
            best_idx = mid;
            lo = mid + 1;
        } else {
            hi = mid - 1;
        }
    }

    let cut1 = offsets[best_idx];
    let split1 = if let Some((ws_pos, _)) = text[..cut1]
        .char_indices()
        .rev()
        .find(|(_, ch)| ch.is_whitespace())
        && ws_pos * 100 >= cut1 * 35
    {
        ws_pos
    } else {
        cut1
    };
    let line1 = text[..split1].trim_end().to_string();
    let rest = text[split1..].trim_start();
    if rest.is_empty() || measure(rest) <= max_width {
        return (line1, rest.to_string());
    }

    let mut rest_offsets: Vec<usize> = rest.char_indices().map(|(i, _)| i).collect();
    rest_offsets.push(rest.len());
    let mut lo2 = 1usize;
    let mut hi2 = rest_offsets.len() - 1;
    let mut best_line2: Option<String> = None;
    while lo2 <= hi2 {
        let mid = lo2 + (hi2 - lo2) / 2;
        let prefix = rest[..rest_offsets[mid]].trim_end();
        if prefix.is_empty() {
            lo2 = mid + 1;
            continue;
        }
        let cand = format!("{prefix}...");
        if measure(&cand) <= max_width {
            best_line2 = Some(cand);
            lo2 = mid + 1;
        } else {
            hi2 = mid - 1;
        }
    }
    let line2 = best_line2.unwrap_or_else(|| "...".to_string());
    (line1, line2)
}

/// Sends a best-effort non-blocking themed desktop notification via a persistent worker.
pub fn notify_message(
    sender: &str,
    preview: &str,
    theme: NotifyTheme,
    sound: NotifySoundConfig,
    chat_jid: Option<String>,
) {
    let title = normalize_notif_text(sender, 80);
    let body = normalize_notif_text(preview, 240);
    if title.is_empty() || body.is_empty() {
        return;
    }
    let clean_jid = chat_jid
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if let Ok(mut q) = payload_queue().lock() {
        if q.len() >= 8 {
            q.pop_front();
        }
        q.push_back(NotifyPayload {
            title,
            body,
            theme,
            sound,
            chat_jid: clean_jid,
        });
    } else {
        return;
    }
    let _ = notif_signal_tx().try_send(());
}

#[cfg(windows)]
mod win_toast {
    use super::{
        NotifyPayload, pop_latest_queued, render_toast_card_bgra, resolve_notify_colors,
        resolve_notify_corner_radius, trigger_click_target, wrap_two_lines_with,
    };
    use std::cell::RefCell;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::{null, null_mut};
    use std::sync::OnceLock;
    use std::time::Instant;

    const WS_POPUP: u32 = 0x8000_0000;
    const WS_EX_TOPMOST: u32 = 0x0000_0008;
    const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
    const WS_EX_LAYERED: u32 = 0x0008_0000;
    const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
    const HWND_TOPMOST: isize = -1;
    const SWP_NOSIZE: u32 = 0x0001;
    const SWP_NOMOVE: u32 = 0x0002;
    const SWP_NOZORDER: u32 = 0x0004;
    const SWP_NOACTIVATE: u32 = 0x0010;
    const SWP_SHOWWINDOW: u32 = 0x0040;
    const SWP_HIDEWINDOW: u32 = 0x0080;
    const SWP_NOOWNERZORDER: u32 = 0x0200;
    const LWA_ALPHA: u32 = 0x0000_0002;
    const SPI_GETWORKAREA: u32 = 0x0030;
    const LOGPIXELSX: i32 = 88;
    const TRANSPARENT: i32 = 1;
    const FW_SEMIBOLD: i32 = 600;
    const FW_NORMAL: i32 = 400;
    const DEFAULT_CHARSET: u32 = 1;
    const CLEARTYPE_QUALITY: u32 = 5;
    const DT_LEFT: u32 = 0x0000_0000;
    const DT_RIGHT: u32 = 0x0000_0002;
    const DT_CENTER: u32 = 0x0000_0001;
    const DT_VCENTER: u32 = 0x0000_0004;
    const DT_SINGLELINE: u32 = 0x0000_0020;
    const DT_CALCRECT: u32 = 0x0000_0400;
    const DT_NOPREFIX: u32 = 0x0000_0800;
    const DT_END_ELLIPSIS: u32 = 0x0000_8000;
    const MA_NOACTIVATE: isize = 3;
    const WM_DESTROY: u32 = 0x0002;
    const WM_ACTIVATE: u32 = 0x0006;
    const WM_PAINT: u32 = 0x000F;
    const WM_CANCELMODE: u32 = 0x001F;
    const WM_SETCURSOR: u32 = 0x0020;
    const WM_MOUSEACTIVATE: u32 = 0x0021;
    const WM_NCACTIVATE: u32 = 0x0086;
    const WM_TIMER: u32 = 0x0113;
    const WM_LBUTTONDOWN: u32 = 0x0201;
    const WM_LBUTTONUP: u32 = 0x0202;
    const WM_RBUTTONUP: u32 = 0x0205;
    const IDC_HAND: usize = 32649;
    const SRCCOPY: u32 = 0x00CC_0020;
    const BI_RGB: u32 = 0;
    const DIB_RGB_COLORS: u32 = 0;
    const TIMER_ID: usize = 1;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Msg {
        hwnd: isize,
        message: u32,
        wparam: usize,
        lparam: isize,
        time: u32,
        pt: Point,
    }

    #[repr(C)]
    struct PaintStruct {
        hdc: isize,
        f_erase: i32,
        rc_paint: Rect,
        f_restore: i32,
        f_inc_update: i32,
        rgb_reserved: [u8; 32],
    }

    #[repr(C)]
    struct WndClassExW {
        cb_size: u32,
        style: u32,
        lpfn_wnd_proc: Option<unsafe extern "system" fn(isize, u32, usize, isize) -> isize>,
        cb_cls_extra: i32,
        cb_wnd_extra: i32,
        h_instance: isize,
        h_icon: isize,
        h_cursor: isize,
        hbr_background: isize,
        lpsz_menu_name: *const u16,
        lpsz_class_name: *const u16,
        h_icon_sm: isize,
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

    unsafe extern "system" {
        fn GetModuleHandleW(lpModuleName: *const u16) -> isize;
        fn RegisterClassExW(lpwcx: *const WndClassExW) -> u16;
        fn CreateWindowExW(
            dwExStyle: u32,
            lpClassName: *const u16,
            lpWindowName: *const u16,
            dwStyle: u32,
            X: i32,
            Y: i32,
            nWidth: i32,
            nHeight: i32,
            hWndParent: isize,
            hMenu: isize,
            hInstance: isize,
            lpParam: *mut core::ffi::c_void,
        ) -> isize;
        fn DestroyWindow(hWnd: isize) -> i32;
        fn SetWindowPos(
            hWnd: isize,
            hWndInsertAfter: isize,
            X: i32,
            Y: i32,
            cx: i32,
            cy: i32,
            uFlags: u32,
        ) -> i32;
        fn InvalidateRect(
            hWnd: isize,
            lpRect: *const core::ffi::c_void,
            bErase: i32,
        ) -> i32;
        fn GetMessageW(lpMsg: *mut Msg, hWnd: isize, wMsgFilterMin: u32, wMsgFilterMax: u32) -> i32;
        fn TranslateMessage(lpMsg: *const Msg) -> i32;
        fn DispatchMessageW(lpMsg: *const Msg) -> isize;
        fn PostQuitMessage(nExitCode: i32);
        fn DefWindowProcW(hWnd: isize, Msg: u32, wParam: usize, lParam: isize) -> isize;
        fn SetTimer(hWnd: isize, nIDEvent: usize, uElapse: u32, lpTimerFunc: isize) -> usize;
        fn KillTimer(hWnd: isize, uIDEvent: usize) -> i32;
        fn BeginPaint(hWnd: isize, lpPaint: *mut PaintStruct) -> isize;
        fn EndPaint(hWnd: isize, lpPaint: *const PaintStruct) -> i32;
        fn DrawTextW(
            hdc: isize,
            lpchText: *const u16,
            cchText: i32,
            lprc: *mut Rect,
            format: u32,
        ) -> i32;
        fn SetLayeredWindowAttributes(hwnd: isize, crKey: u32, bAlpha: u8, dwFlags: u32) -> i32;
        fn SetWindowRgn(hWnd: isize, hRgn: isize, bRedraw: i32) -> i32;
        fn SystemParametersInfoW(
            uiAction: u32,
            uiParam: u32,
            pvParam: *mut core::ffi::c_void,
            fWinIni: u32,
        ) -> i32;
        fn GetClientRect(hWnd: isize, lpRect: *mut Rect) -> i32;
        fn LoadCursorW(hInstance: isize, lpCursorName: *const u16) -> isize;
        fn SetCursor(hCursor: isize) -> isize;
        fn GetDC(hWnd: isize) -> isize;
        fn ReleaseDC(hWnd: isize, hDC: isize) -> i32;
        fn CreateCompatibleDC(hdc: isize) -> isize;
        fn DeleteDC(hdc: isize) -> i32;
        fn CreateCompatibleBitmap(hdc: isize, cx: i32, cy: i32) -> isize;
        fn SelectObject(hdc: isize, h: isize) -> isize;
        fn DeleteObject(ho: isize) -> i32;
        fn BitBlt(
            hdc: isize,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            hdcSrc: isize,
            x1: i32,
            y1: i32,
            rop: u32,
        ) -> i32;
        fn SetBkMode(hdc: isize, mode: i32) -> i32;
        fn SetTextColor(hdc: isize, color: u32) -> u32;
        fn CreateFontW(
            cHeight: i32,
            cWidth: i32,
            cEscapement: i32,
            cOrientation: i32,
            cWeight: i32,
            bItalic: u32,
            bUnderline: u32,
            bStrikeOut: u32,
            iCharSet: u32,
            iOutPrecision: u32,
            iClipPrecision: u32,
            iQuality: u32,
            iPitchAndFamily: u32,
            pszFaceName: *const u16,
        ) -> isize;
        fn GetDeviceCaps(hdc: isize, index: i32) -> i32;
        fn CreateRoundRectRgn(x1: i32, y1: i32, x2: i32, y2: i32, w: i32, h: i32) -> isize;
        fn StretchDIBits(
            hdc: isize,
            xDest: i32,
            yDest: i32,
            DestWidth: i32,
            DestHeight: i32,
            xSrc: i32,
            ySrc: i32,
            SrcWidth: i32,
            SrcHeight: i32,
            lpBits: *const core::ffi::c_void,
            lpbmi: *const BitmapInfo,
            iUsage: u32,
            rop: u32,
        ) -> i32;
    }

    struct ToastState {
        payload: NotifyPayload,
        shown_at: Instant,
        dpi: i32,
        card_bgra: Vec<u8>,
        card_w: i32,
        card_h: i32,
        last_alpha: u8,
        pressed_inside: bool,
        clicked: bool,
    }

    thread_local! {
        static TOAST_STATE: RefCell<Option<ToastState>> = const { RefCell::new(None) };
    }

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }

    fn rgb(c: [u8; 3]) -> u32 {
        (c[0] as u32) | ((c[1] as u32) << 8) | ((c[2] as u32) << 16)
    }

    fn scaled(px: i32, dpi: i32) -> i32 {
        ((px as i64 * dpi as i64) + 48) as i32 / 96
    }

    unsafe fn measure_single_line_w(hdc: isize, text: &str) -> i32 {
        if text.is_empty() {
            return 0;
        }
        let wide: Vec<u16> = text.encode_utf16().collect();
        let mut rc = Rect::default();
        unsafe {
            DrawTextW(
                hdc,
                wide.as_ptr(),
                wide.len() as i32,
                &mut rc,
                DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
            );
        }
        (rc.right - rc.left).max(0)
    }

    fn compute_alpha(elapsed_ms: u128) -> (u8, bool) {
        const FADE_IN_MS: u128 = 150;
        const HOLD_END_MS: u128 = 4350;
        const CLOSE_END_MS: u128 = 4600;
        if elapsed_ms < FADE_IN_MS {
            let a = ((elapsed_ms * 250) / FADE_IN_MS).clamp(16, 250) as u8;
            (a, false)
        } else if elapsed_ms <= HOLD_END_MS {
            (250, false)
        } else if elapsed_ms < CLOSE_END_MS {
            let rem = CLOSE_END_MS - elapsed_ms;
            let span = CLOSE_END_MS - HOLD_END_MS;
            let a = ((rem * 250) / span).clamp(0, 250) as u8;
            (a, false)
        } else {
            (0, true)
        }
    }

    fn paint_toast(hwnd: isize, state: &ToastState) {
        let mut ps = PaintStruct {
            hdc: 0,
            f_erase: 0,
            rc_paint: Rect::default(),
            f_restore: 0,
            f_inc_update: 0,
            rgb_reserved: [0; 32],
        };
        let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
        if hdc == 0 {
            return;
        }
        let mut rc = Rect::default();
        unsafe { GetClientRect(hwnd, &mut rc) };
        let w = (rc.right - rc.left).max(1);
        let h = (rc.bottom - rc.top).max(1);

        let colors = resolve_notify_colors(state.payload.theme);
        let dpi = state.dpi;
        let pad_y = scaled(12, dpi);

        unsafe {
            let mem_dc = CreateCompatibleDC(hdc);
            if mem_dc == 0 {
                EndPaint(hwnd, &ps);
                return;
            }
            let mem_bmp = CreateCompatibleBitmap(hdc, w, h);
            if mem_bmp == 0 {
                DeleteDC(mem_dc);
                EndPaint(hwnd, &ps);
                return;
            }
            let old_bmp = SelectObject(mem_dc, mem_bmp);

            let bmi = BitmapInfo {
                bmi_header: BitmapInfoHeader {
                    bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                    bi_width: state.card_w,
                    bi_height: -state.card_h,
                    bi_planes: 1,
                    bi_bit_count: 32,
                    bi_compression: BI_RGB,
                    bi_size_image: state.card_bgra.len() as u32,
                    bi_x_pels_per_meter: 0,
                    bi_y_pels_per_meter: 0,
                    bi_clr_used: 0,
                    bi_clr_important: 0,
                },
                bmi_colors: [0],
            };
            StretchDIBits(
                mem_dc,
                0,
                0,
                w,
                h,
                0,
                0,
                state.card_w,
                state.card_h,
                state.card_bgra.as_ptr() as *const core::ffi::c_void,
                &bmi,
                DIB_RGB_COLORS,
                SRCCOPY,
            );

            SetBkMode(mem_dc, TRANSPARENT);
            let face_w = to_wide("Segoe UI");
            let font_title = CreateFontW(
                -scaled(15, dpi),
                0,
                0,
                0,
                FW_SEMIBOLD,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                0,
                0,
                CLEARTYPE_QUALITY,
                0,
                face_w.as_ptr(),
            );
            let font_body = CreateFontW(
                -scaled(13, dpi),
                0,
                0,
                0,
                FW_NORMAL,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                0,
                0,
                CLEARTYPE_QUALITY,
                0,
                face_w.as_ptr(),
            );
            let font_meta = CreateFontW(
                -scaled(11, dpi),
                0,
                0,
                0,
                FW_SEMIBOLD,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                0,
                0,
                CLEARTYPE_QUALITY,
                0,
                face_w.as_ptr(),
            );

            let text_left = scaled(70, dpi);
            let right_pad = scaled(14, dpi);
            let meta_w = scaled(64, dpi);
            let max_body_w = (w - right_pad - text_left).max(scaled(40, dpi));

            let old_font = SelectObject(mem_dc, font_body);
            let (line1, line2) = wrap_two_lines_with(&state.payload.body, max_body_w, |s| {
                measure_single_line_w(mem_dc, s)
            });
            let single_line = line2.is_empty();
            let header_top = if single_line {
                pad_y + scaled(4, dpi)
            } else {
                pad_y - scaled(1, dpi)
            };

            // Top-right subtle "Cinder   x" label.
            SelectObject(mem_dc, font_meta);
            SetTextColor(mem_dc, rgb(colors.muted));
            let mut app_rc = Rect {
                left: w - right_pad - meta_w,
                top: header_top,
                right: w - right_pad - scaled(14, dpi),
                bottom: header_top + scaled(18, dpi),
            };
            let app_lbl: Vec<u16> = "Cinder".encode_utf16().collect();
            DrawTextW(
                mem_dc,
                app_lbl.as_ptr(),
                app_lbl.len() as i32,
                &mut app_rc,
                DT_RIGHT | DT_SINGLELINE | DT_NOPREFIX,
            );

            let mut close_rc = Rect {
                left: w - right_pad - scaled(12, dpi),
                top: header_top - scaled(1, dpi),
                right: w - right_pad + scaled(2, dpi),
                bottom: header_top + scaled(18, dpi),
            };
            let close_lbl: Vec<u16> = "x".encode_utf16().collect();
            DrawTextW(
                mem_dc,
                close_lbl.as_ptr(),
                close_lbl.len() as i32,
                &mut close_rc,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );

            // Bold sender / group title.
            SelectObject(mem_dc, font_title);
            SetTextColor(mem_dc, rgb(colors.title));
            let mut title_rc = Rect {
                left: text_left,
                top: header_top,
                right: w - right_pad - meta_w,
                bottom: header_top + scaled(22, dpi),
            };
            let title_u16: Vec<u16> = state.payload.title.encode_utf16().collect();
            DrawTextW(
                mem_dc,
                title_u16.as_ptr(),
                title_u16.len() as i32,
                &mut title_rc,
                DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );

            // Message preview body (exact 1 or 2 clean lines, never half-clipped).
            SelectObject(mem_dc, font_body);
            SetTextColor(mem_dc, rgb(colors.body));
            let line1_top = if single_line {
                pad_y + scaled(30, dpi)
            } else {
                pad_y + scaled(25, dpi)
            };
            let line_h = scaled(19, dpi);
            let mut body1_rc = Rect {
                left: text_left,
                top: line1_top,
                right: w - right_pad,
                bottom: line1_top + line_h,
            };
            let line1_u16: Vec<u16> = line1.encode_utf16().collect();
            DrawTextW(
                mem_dc,
                line1_u16.as_ptr(),
                line1_u16.len() as i32,
                &mut body1_rc,
                DT_LEFT | DT_SINGLELINE | DT_NOPREFIX,
            );
            if !single_line {
                let line2_top = line1_top + line_h;
                let mut body2_rc = Rect {
                    left: text_left,
                    top: line2_top,
                    right: w - right_pad,
                    bottom: line2_top + line_h,
                };
                let line2_u16: Vec<u16> = line2.encode_utf16().collect();
                DrawTextW(
                    mem_dc,
                    line2_u16.as_ptr(),
                    line2_u16.len() as i32,
                    &mut body2_rc,
                    DT_LEFT | DT_SINGLELINE | DT_NOPREFIX,
                );
            }

            SelectObject(mem_dc, old_font);
            DeleteObject(font_title);
            DeleteObject(font_body);
            DeleteObject(font_meta);

            BitBlt(hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
            SelectObject(mem_dc, old_bmp);
            DeleteObject(mem_bmp);
            DeleteDC(mem_dc);
            EndPaint(hwnd, &ps);
        }
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: isize,
        msg: u32,
        wparam: usize,
        lparam: isize,
    ) -> isize {
        match msg {
            WM_MOUSEACTIVATE => MA_NOACTIVATE,
            WM_ACTIVATE | WM_NCACTIVATE => 0,
            WM_CANCELMODE => {
                TOAST_STATE.with(|cell| {
                    if let Some(state) = cell.borrow_mut().as_mut() {
                        state.pressed_inside = false;
                    }
                });
                0
            }
            WM_SETCURSOR => {
                unsafe {
                    let cur = LoadCursorW(0, IDC_HAND as *const u16);
                    if cur != 0 {
                        SetCursor(cur);
                        return 1;
                    }
                    DefWindowProcW(hwnd, msg, wparam, lparam)
                }
            }
            WM_PAINT => {
                TOAST_STATE.with(|cell| {
                    if let Some(state) = cell.borrow().as_ref() {
                        paint_toast(hwnd, state);
                    }
                });
                0
            }
            WM_TIMER => {
                let mut should_close = false;
                let mut new_alpha: Option<u8> = None;
                let mut updated = false;
                let mut new_rgn_dims: Option<(i32, i32, i32)> = None;
                TOAST_STATE.with(|cell| {
                    let mut borrow = cell.borrow_mut();
                    let Some(state) = borrow.as_mut() else {
                        should_close = true;
                        return;
                    };
                    if let Some(next_payload) = pop_latest_queued() {
                        let style_changed =
                            state.payload.theme.bubble_style != next_payload.theme.bubble_style;
                        state.card_bgra = render_toast_card_bgra(
                            state.card_w,
                            state.card_h,
                            state.dpi,
                            next_payload.theme,
                        );
                        if style_changed {
                            let rad = scaled(
                                resolve_notify_corner_radius(next_payload.theme.bubble_style),
                                state.dpi,
                            );
                            new_rgn_dims = Some((state.card_w, state.card_h, rad));
                        }
                        state.payload = next_payload;
                        state.shown_at = Instant::now();
                        state.pressed_inside = false;
                        state.clicked = false;
                        updated = true;
                    }
                    let (a, done) = compute_alpha(state.shown_at.elapsed().as_millis());
                    if done {
                        should_close = true;
                    } else if a != state.last_alpha {
                        state.last_alpha = a;
                        new_alpha = Some(a);
                    }
                });
                if let Some((rw, rh, rad)) = new_rgn_dims {
                    unsafe {
                        let rgn = CreateRoundRectRgn(0, 0, rw + 1, rh + 1, rad * 2, rad * 2);
                        if rgn != 0 && SetWindowRgn(hwnd, rgn, 1) == 0 {
                            DeleteObject(rgn);
                        }
                    }
                }
                if let Some(a) = new_alpha {
                    unsafe {
                        SetLayeredWindowAttributes(hwnd, 0, a, LWA_ALPHA);
                    }
                }
                if updated {
                    unsafe {
                        InvalidateRect(hwnd, null(), 0);
                    }
                }
                if should_close {
                    dismiss_toast_quietly(hwnd);
                }
                0
            }
            WM_LBUTTONDOWN => {
                handle_left_down(hwnd, lparam);
                0
            }
            WM_LBUTTONUP => {
                handle_left_up(hwnd, lparam);
                0
            }
            WM_RBUTTONUP => {
                dismiss_toast_quietly(hwnd);
                0
            }
            WM_DESTROY => {
                unsafe {
                    KillTimer(hwnd, TIMER_ID);
                    PostQuitMessage(0);
                }
                0
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    fn dismiss_toast_quietly(hwnd: isize) {
        unsafe {
            SetWindowPos(
                hwnd,
                0,
                0,
                0,
                0,
                0,
                SWP_HIDEWINDOW
                    | SWP_NOACTIVATE
                    | SWP_NOMOVE
                    | SWP_NOSIZE
                    | SWP_NOZORDER
                    | SWP_NOOWNERZORDER,
            );
            DestroyWindow(hwnd);
        }
    }

    fn handle_left_down(hwnd: isize, lparam: isize) {
        let x = (lparam & 0xFFFF) as i16 as i32;
        let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
        let mut rc = Rect::default();
        unsafe { GetClientRect(hwnd, &mut rc) };
        if x >= 0 && y >= 0 && x < rc.right && y < rc.bottom {
            TOAST_STATE.with(|cell| {
                if let Some(state) = cell.borrow_mut().as_mut()
                    && !state.clicked
                {
                    state.pressed_inside = true;
                }
            });
        }
    }

    fn handle_left_up(hwnd: isize, lparam: isize) {
        let x = (lparam & 0xFFFF) as i16 as i32;
        let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
        let mut rc = Rect::default();
        unsafe { GetClientRect(hwnd, &mut rc) };

        let mut should_handle = false;
        let mut dpi = 96;
        let mut target_jid = None;
        TOAST_STATE.with(|cell| {
            let mut borrow = cell.borrow_mut();
            let Some(state) = borrow.as_mut() else {
                return;
            };
            let pressed = state.pressed_inside;
            state.pressed_inside = false;
            if !pressed || state.clicked || x < 0 || y < 0 || x >= rc.right || y >= rc.bottom {
                return;
            }
            state.clicked = true;
            dpi = state.dpi;
            target_jid = state.payload.chat_jid.clone();
            should_handle = true;
        });
        if !should_handle {
            return;
        }
        dismiss_toast_quietly(hwnd);
        if super::should_activate_toast_click(true, x, y, rc.right, rc.bottom, dpi) {
            trigger_click_target(target_jid);
        }
    }

    fn ensure_class_registered() -> bool {
        static REGISTERED: OnceLock<bool> = OnceLock::new();
        *REGISTERED.get_or_init(|| unsafe {
            let h_instance = GetModuleHandleW(null());
            let class_w = to_wide("CinderThemedToastClass");
            let wc = WndClassExW {
                cb_size: std::mem::size_of::<WndClassExW>() as u32,
                style: 0,
                lpfn_wnd_proc: Some(wnd_proc),
                cb_cls_extra: 0,
                cb_wnd_extra: 0,
                h_instance,
                h_icon: 0,
                h_cursor: LoadCursorW(0, IDC_HAND as *const u16),
                hbr_background: 0,
                lpsz_menu_name: null(),
                lpsz_class_name: class_w.as_ptr(),
                h_icon_sm: 0,
            };
            RegisterClassExW(&wc) != 0
        })
    }

    pub(super) fn show_toast(payload: NotifyPayload) -> bool {
        if !ensure_class_registered() {
            return false;
        }
        unsafe {
            let screen_dc = GetDC(0);
            let dpi = if screen_dc != 0 {
                let d = GetDeviceCaps(screen_dc, LOGPIXELSX);
                ReleaseDC(0, screen_dc);
                if d > 0 { d } else { 96 }
            } else {
                96
            };

            let w = scaled(364, dpi);
            let h = scaled(92, dpi);
            let margin = scaled(16, dpi);
            let mut work = Rect::default();
            if SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                (&mut work as *mut Rect).cast::<core::ffi::c_void>(),
                0,
            ) == 0
            {
                work = Rect {
                    left: 0,
                    top: 0,
                    right: 1280,
                    bottom: 720,
                };
            }
            let x = (work.right - w - margin).max(work.left + 8);
            let y = (work.bottom - h - margin).max(work.top + 8);

            let card_bgra = render_toast_card_bgra(w, h, dpi, payload.theme);
            let radius = scaled(resolve_notify_corner_radius(payload.theme.bubble_style), dpi);

            TOAST_STATE.with(|cell| {
                *cell.borrow_mut() = Some(ToastState {
                    payload,
                    shown_at: Instant::now(),
                    dpi,
                    card_bgra,
                    card_w: w,
                    card_h: h,
                    last_alpha: 16,
                    pressed_inside: false,
                    clicked: false,
                });
            });

            let h_instance = GetModuleHandleW(null());
            let class_w = to_wide("CinderThemedToastClass");
            let title_w = to_wide("Cinder Notification");
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_NOACTIVATE,
                class_w.as_ptr(),
                title_w.as_ptr(),
                WS_POPUP,
                x,
                y,
                w,
                h,
                0,
                0,
                h_instance,
                null_mut(),
            );
            if hwnd == 0 {
                TOAST_STATE.with(|cell| *cell.borrow_mut() = None);
                return false;
            }

            let rgn = CreateRoundRectRgn(0, 0, w + 1, h + 1, radius * 2, radius * 2);
            if rgn != 0 && SetWindowRgn(hwnd, rgn, 1) == 0 {
                DeleteObject(rgn);
            }
            SetLayeredWindowAttributes(hwnd, 0, 16, LWA_ALPHA);
            SetTimer(hwnd, TIMER_ID, 16, 0);
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                x,
                y,
                w,
                h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_NOOWNERZORDER,
            );

            let mut msg = Msg {
                hwnd: 0,
                message: 0,
                wparam: 0,
                lparam: 0,
                time: 0,
                pt: Point::default(),
            };
            while GetMessageW(&mut msg, 0, 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            TOAST_STATE.with(|cell| *cell.borrow_mut() = None);
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_notify_colors_meets_wcag_aa_across_all_themes_and_bubbles() {
        for style in [ThemeStyle::SkullIcon, ThemeStyle::IMessage] {
            for dark in [false, true] {
                let default_c = resolve_notify_colors(NotifyTheme {
                    dark_mode: dark,
                    theme_style: style,
                    bubble_style: BubbleStyle::Default,
                });
                for bubble in BubbleStyle::ALL {
                    let colors = resolve_notify_colors(NotifyTheme {
                        dark_mode: dark,
                        theme_style: style,
                        bubble_style: bubble,
                    });
                    assert!(
                        contrast_rgb(colors.title, colors.bg) >= 4.5,
                        "Title contrast failed for ({style:?}, {dark}, {bubble:?})"
                    );
                    assert!(
                        contrast_rgb(colors.body, colors.bg) >= 4.5,
                        "Body contrast failed for ({style:?}, {dark}, {bubble:?})"
                    );
                    assert!(
                        contrast_rgb(colors.muted, colors.bg) >= 4.5,
                        "Muted contrast failed for ({style:?}, {dark}, {bubble:?})"
                    );
                    if bubble != BubbleStyle::Default {
                        assert_ne!(
                            colors.bg, default_c.bg,
                            "{bubble:?} ({style:?}, {dark}) must use its themed bubble background"
                        );
                    }
                }
            }
        }

        let skull_light = resolve_notify_colors(NotifyTheme {
            dark_mode: false,
            theme_style: ThemeStyle::SkullIcon,
            bubble_style: BubbleStyle::Default,
        });
        let skull_dark = resolve_notify_colors(NotifyTheme {
            dark_mode: true,
            theme_style: ThemeStyle::SkullIcon,
            bubble_style: BubbleStyle::Default,
        });
        let imsg_light = resolve_notify_colors(NotifyTheme {
            dark_mode: false,
            theme_style: ThemeStyle::IMessage,
            bubble_style: BubbleStyle::Default,
        });
        assert_ne!(skull_light.bg, skull_dark.bg);
        assert_ne!(skull_light.accent, imsg_light.accent);
    }

    #[test]
    fn render_toast_card_bgra_draws_distinct_bubble_designs_across_all_styles_and_dpis() {
        for (dpi, w, h) in [(96_i32, 364_i32, 92_i32), (144, 546, 138)] {
            let s = dpi as f32 / 96.0;
            for dark in [false, true] {
                let mut rendered: Vec<(BubbleStyle, Vec<u8>)> = Vec::new();
                for style in BubbleStyle::ALL {
                    let theme = NotifyTheme {
                        dark_mode: dark,
                        theme_style: ThemeStyle::SkullIcon,
                        bubble_style: style,
                    };
                    let buf = render_toast_card_bgra(w, h, dpi, theme);
                    assert_eq!(buf.len(), (w * h * 4) as usize);

                    // Every pixel is opaque premultiplied/composited BGRA.
                    let center_idx = (((h / 2) * w + (w / 2)) * 4) as usize;
                    assert_eq!(buf[center_idx + 3], 255);

                    // Left artwork zone (x = 12*s .. 58*s) must contain visible non-background ornament/sprite strokes.
                    let bg = resolve_notify_colors(theme).bg;
                    let x0 = (12.0 * s).round() as i32;
                    let x1 = (58.0 * s).round() as i32;
                    let y0 = (10.0 * s).round() as i32;
                    let y1 = (h as f32 - 8.0 * s).round() as i32;
                    let mut art_pixels = 0usize;
                    for y in y0..y1 {
                        for x in x0..x1 {
                            let idx = ((y * w + x) * 4) as usize;
                            let diff = (buf[idx + 2] as i32 - bg[0] as i32).abs()
                                + (buf[idx + 1] as i32 - bg[1] as i32).abs()
                                + (buf[idx] as i32 - bg[2] as i32).abs();
                            if diff > 24 {
                                art_pixels += 1;
                            }
                        }
                    }
                    assert!(
                        art_pixels > (120.0 * s * s) as usize,
                        "Toast left zone for {style:?} (dpi={dpi}, dark={dark}) lacked visible design pixels ({art_pixels})"
                    );
                    rendered.push((style, buf));
                }

                for i in 0..rendered.len() {
                    for j in (i + 1)..rendered.len() {
                        assert_ne!(
                            rendered[i].1, rendered[j].1,
                            "{:?} and {:?} must render visually distinct cards (dpi={dpi}, dark={dark})",
                            rendered[i].0, rendered[j].0
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn normalize_notif_text_collapses_newlines_and_whitespace() {
        let got = normalize_notif_text("  @Rina   @Budi\n\n@Sari\t\thalo   semua  ", 120);
        assert_eq!(got, "@Rina @Budi @Sari halo semua");
        let capped = normalize_notif_text("abcdef", 4);
        assert_eq!(capped, "abcd");
    }

    #[test]
    fn wrap_two_lines_keeps_short_text_single_line_and_ellipsizes_long_text_cleanly() {
        let char_w = |s: &str| s.chars().count() as i32 * 8;

        let (l1, l2) = wrap_two_lines_with("aml: halo", 200, char_w);
        assert_eq!(l1, "aml: halo");
        assert!(l2.is_empty());

        let (l1, l2) = wrap_two_lines_with("@Rina @Budi ini pesan dua baris", 160, char_w);
        assert_eq!(l1, "@Rina @Budi ini");
        assert_eq!(l2, "pesan dua baris");

        let (l1, l2) = wrap_two_lines_with(
            "@Rina @Budi @Sari @Dito @Eko @Fajar rapat jam 8 malam di aula utama ya",
            160,
            char_w,
        );
        assert_eq!(l1, "@Rina @Budi @Sari");
        assert!(l2.ends_with("..."), "expected ellipsis on line 2: {l2}");
        assert!(!l2.ends_with(" ..."), "must trim space before ellipsis: {l2}");
        assert!(char_w(&l1) <= 160);
        assert!(char_w(&l2) <= 160);

        let (tok1, tok2) = wrap_two_lines_with(
            "superlongunbrokentokenwithoutanywhitespaceatall",
            120,
            char_w,
        );
        assert!(char_w(&tok1) <= 120);
        assert!(char_w(&tok2) <= 120);
        assert!(tok2.ends_with("..."));
    }

    #[test]
    fn notify_click_target_stores_chat_jid_and_signals_window_show() {
        let sig = AtomicBool::new(false);
        let open_chat: Mutex<Option<String>> = Mutex::new(None);
        let ctx_slot: Mutex<Option<egui::Context>> = Mutex::new(None);
        dispatch_click_target(
            &sig,
            &open_chat,
            &ctx_slot,
            Some("120363400000000099@g.us".to_string()),
        );
        assert!(sig.load(Ordering::SeqCst));
        assert_eq!(
            open_chat.lock().unwrap().as_deref(),
            Some("120363400000000099@g.us")
        );
    }

    #[test]
    fn toast_close_hit_matches_top_right_only_and_body_click_targets_chat() {
        // At 96 DPI, toast width is 364px and close zone is 30x30px at top-right.
        assert!(is_toast_close_hit(350, 12, 364, 96));
        assert!(is_toast_close_hit(334, 30, 364, 96));
        assert!(!is_toast_close_hit(333, 12, 364, 96));
        assert!(!is_toast_close_hit(350, 31, 364, 96));
        assert!(!is_toast_close_hit(180, 46, 364, 96));
        assert!(!is_toast_close_hit(24, 46, 364, 96));

        // At 120 DPI (125% scaling), close zone scales proportionally to 38px.
        let scaled_w = ((364_i64 * 120) + 48) as i32 / 96;
        assert!(is_toast_close_hit(scaled_w - 10, 10, scaled_w, 120));
        assert!(!is_toast_close_hit(scaled_w - 40, 10, scaled_w, 120));
    }

    #[test]
    fn toast_click_requires_press_inside_and_rejects_stray_release_or_close_hit() {
        assert!(!should_activate_toast_click(false, 120, 40, 364, 92, 96));
        assert!(!should_activate_toast_click(true, 350, 10, 364, 92, 96));
        assert!(!should_activate_toast_click(true, -2, 40, 364, 92, 96));
        assert!(!should_activate_toast_click(true, 120, 96, 364, 92, 96));
        assert!(should_activate_toast_click(true, 120, 45, 364, 92, 96));
    }
}

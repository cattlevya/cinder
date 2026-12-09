use crate::prefs::MascotStyle;
use crate::ui::theme::WaPalette;
use egui::{
    Color32, ColorImage, CornerRadius, CursorIcon, Painter, Pos2, Rect, Response, Sense, Stroke,
    TextureHandle, TextureOptions, Ui, Vec2, epaint::PathShape, pos2, vec2,
};

const SKULL_CHILL_PNG: &[u8] = include_bytes!("../../assets/mascots/skull_chill.png");
const SKULL_GUITAR_PNG: &[u8] = include_bytes!("../../assets/mascots/skull_guitar.png");
const SKULL_STARTLED_PNG: &[u8] = include_bytes!("../../assets/mascots/skull_startled.png");
const SKULL_PEEK_PNG: &[u8] = include_bytes!("../../assets/mascots/skull_peek.png");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CatPose {
    ChillLounge,
    GuitarJam,
    StartledJump,
    GuardPeek,
}

#[derive(Debug, Clone, Copy)]
pub struct CatAnimOpts {
    pub audio_level: f32,
    pub ringing: bool,
    pub startled_pulse: bool,
    pub interactive: bool,
    pub hover_tip: Option<&'static str>,
}

impl Default for CatAnimOpts {
    fn default() -> Self {
        Self {
            audio_level: 0.0,
            ringing: false,
            startled_pulse: false,
            interactive: true,
            hover_tip: None,
        }
    }
}

#[derive(Clone, Copy)]
struct EyeSpec {
    left_center: (f32, f32),
    right_center: (f32, f32),
    rx: f32,
    ry: f32,
    tilt: f32,
}

impl CatPose {
    const fn eye_spec(self) -> EyeSpec {
        match self {
            CatPose::ChillLounge => EyeSpec {
                left_center: (-0.23, -0.07),
                right_center: (0.09, -0.07),
                rx: 0.145,
                ry: 0.165,
                tilt: 0.0,
            },
            CatPose::GuitarJam => EyeSpec {
                left_center: (-0.30, -0.34),
                right_center: (-0.09, -0.35),
                rx: 0.085,
                ry: 0.125,
                tilt: 0.06,
            },
            CatPose::StartledJump => EyeSpec {
                left_center: (-0.30, -0.22),
                right_center: (-0.09, -0.22),
                rx: 0.078,
                ry: 0.118,
                tilt: 0.0,
            },
            CatPose::GuardPeek => EyeSpec {
                left_center: (-0.17, -0.02),
                right_center: (0.17, -0.02),
                rx: 0.135,
                ry: 0.155,
                tilt: 0.0,
            },
        }
    }

    pub fn cache_key_for(self, style: MascotStyle, dark_mode: bool) -> &'static str {
        match (style, self, dark_mode) {
            (MascotStyle::Cat, CatPose::ChillLounge, false) => "wa_cat_chill_light_v1",
            (MascotStyle::Cat, CatPose::ChillLounge, true) => "wa_cat_chill_dark_v1",
            (MascotStyle::Cat, CatPose::GuitarJam, false) => "wa_cat_guitar_light_v1",
            (MascotStyle::Cat, CatPose::GuitarJam, true) => "wa_cat_guitar_dark_v1",
            (MascotStyle::Cat, CatPose::StartledJump, false) => "wa_cat_jump_light_v1",
            (MascotStyle::Cat, CatPose::StartledJump, true) => "wa_cat_jump_dark_v1",
            (MascotStyle::Cat, CatPose::GuardPeek, false) => "wa_cat_guard_light_v1",
            (MascotStyle::Cat, CatPose::GuardPeek, true) => "wa_cat_guard_dark_v1",
            (MascotStyle::Skull, CatPose::ChillLounge, false) => "wa_skull_chill_light_v3",
            (MascotStyle::Skull, CatPose::ChillLounge, true) => "wa_skull_chill_dark_v3",
            (MascotStyle::Skull, CatPose::GuitarJam, false) => "wa_skull_guitar_light_v3",
            (MascotStyle::Skull, CatPose::GuitarJam, true) => "wa_skull_guitar_dark_v3",
            (MascotStyle::Skull, CatPose::StartledJump, false) => "wa_skull_jump_light_v3",
            (MascotStyle::Skull, CatPose::StartledJump, true) => "wa_skull_jump_dark_v3",
            (MascotStyle::Skull, CatPose::GuardPeek, false) => "wa_skull_guard_light_v3",
            (MascotStyle::Skull, CatPose::GuardPeek, true) => "wa_skull_guard_dark_v3",
            (MascotStyle::Off, _, _) => "wa_mascot_off",
        }
    }
}

fn mascot_texture(
    ctx: &egui::Context,
    style: MascotStyle,
    pose: CatPose,
    dark_mode: bool,
) -> TextureHandle {
    let key_name = pose.cache_key_for(style, dark_mode);
    let key = ctx.viewport_id().0.with(key_name);
    if let Some(tex) = ctx.data(|d| d.get_temp::<TextureHandle>(key)) {
        return tex;
    }
    let img = generate_charcoal_mascot_image(style, pose, dark_mode, 240);
    let tex = ctx.load_texture(key_name, img, TextureOptions::LINEAR);
    ctx.data_mut(|d| d.insert_temp(key, tex.clone()));
    tex
}

/// Paints Cinder's authentic hand-inked `GuardPeek` charcoal cat sprite (with pupils)
/// onto a custom chat bubble edge.
pub fn paint_bubble_cat_peek(painter: &Painter, center: Pos2, size: f32, dark_mode: bool) {
    let tex = mascot_texture(painter.ctx(), MascotStyle::Cat, CatPose::GuardPeek, dark_mode);
    let sprite_rect = Rect::from_center_size(center, Vec2::splat(size));
    painter.image(
        tex.id(),
        sprite_rect,
        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
        Color32::WHITE,
    );
    let spec = CatPose::GuardPeek.eye_spec();
    let pupil_col = if dark_mode {
        Color32::from_rgb(0xEF, 0xEC, 0xE4)
    } else {
        Color32::from_rgb(0x14, 0x14, 0x17)
    };
    for (ox, oy) in [spec.left_center, spec.right_center] {
        let eye_c = pos2(
            sprite_rect.center().x + ox * sprite_rect.width() * 0.5,
            sprite_rect.center().y + oy * sprite_rect.height() * 0.5,
        );
        let prx = (spec.rx * sprite_rect.width() * 0.5 * 0.42).max(1.1);
        let pry = (spec.ry * sprite_rect.height() * 0.5 * 0.44).max(1.3);
        paint_filled_ellipse(painter, eye_c, prx, pry, pupil_col);
    }
}

/// Paints Cinder's authentic hand-inked `GuardPeek` skull sprite onto a custom chat bubble edge.
pub fn paint_bubble_skull_peek(painter: &Painter, center: Pos2, size: f32, dark_mode: bool) {
    let tex = mascot_texture(painter.ctx(), MascotStyle::Skull, CatPose::GuardPeek, dark_mode);
    let sprite_rect = Rect::from_center_size(center, Vec2::splat(size));
    painter.image(
        tex.id(),
        sprite_rect,
        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
        Color32::WHITE,
    );
}

/// Paints the selected hand-inked mascot (`Cat` or `Skull`) into `rect` with live
/// style-specific reactions. Returns `None` when `style == MascotStyle::Off`.
pub fn paint_interactive_mascot(
    ui: &mut Ui,
    rect: Rect,
    pal: &WaPalette,
    style: MascotStyle,
    pose: CatPose,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    opts: CatAnimOpts,
) -> Option<Response> {
    if style == MascotStyle::Off || !ui.clip_rect().intersects(rect) {
        return None;
    }

    let dark_mode = pal.bg_surface.r() < 128;
    let base_id = ui.make_persistent_id(id_salt);
    let sense = if opts.interactive {
        Sense::click()
    } else {
        Sense::hover()
    };
    let mut resp = ui.interact(rect, base_id, sense);
    if opts.interactive {
        resp = resp.on_hover_cursor(CursorIcon::PointingHand);
        if let Some(tip) = opts.hover_tip {
            resp = resp.on_hover_text(tip);
        }
    }

    let ctx = ui.ctx();
    let now = ctx.input(|i| i.time);
    let pounce_key = base_id.with("pounce_at");
    let mut pounce_at = ctx.data(|d| d.get_temp::<f64>(pounce_key));
    if resp.clicked() || opts.startled_pulse {
        pounce_at = Some(now);
        ctx.data_mut(|d| d.insert_temp(pounce_key, now));
    }

    let action_dur = if style == MascotStyle::Skull { 0.62 } else { 0.55 };
    let pounce_elapsed = pounce_at.map(|t| (now - t) as f32).unwrap_or(10.0);
    let pounce_active = (0.0..action_dur).contains(&pounce_elapsed);
    let audio_lvl = opts.audio_level.clamp(0.0, 1.0);
    let pointer_pos = ctx.input(|i| i.pointer.latest_pos());

    let squish_cycle = now.rem_euclid(4.5) as f32;
    let idle_squish = (style == MascotStyle::Skull) && (4.30..4.48).contains(&squish_cycle);

    let (dx, dy, sx, sy) = if style == MascotStyle::Skull {
        let lean = if let Some(ptr) = pointer_pos {
            let delta = ptr - rect.center();
            let dist = delta.length();
            if dist > 2.0 {
                let reach = (dist / 220.0).min(1.0);
                (delta / dist) * (3.2 * reach)
            } else {
                Vec2::ZERO
            }
        } else {
            Vec2::ZERO
        };
        let rattle_x = if pounce_active {
            let u = pounce_elapsed / action_dur;
            (pounce_elapsed * 42.0).sin() * (1.0 - u) * 5.5
        } else if opts.ringing {
            ((now * 26.0).sin() as f32) * 2.8
        } else if pose == CatPose::GuitarJam {
            ((now * 4.2).cos() as f32) * (0.9 + audio_lvl * 2.8)
        } else {
            0.0
        };
        let hop_y = if pounce_active {
            let u = pounce_elapsed / action_dur;
            -((u * std::f32::consts::PI).sin()) * 5.0
        } else if opts.ringing {
            let s = (now * 8.4).sin() as f32;
            -(s.abs() * 3.0)
        } else if pose == CatPose::GuitarJam {
            ((now * 8.0).sin() as f32).abs() * -(1.2 + audio_lvl * 4.2)
        } else if resp.hovered() {
            ((now * 5.0).sin() as f32) * 1.4
        } else {
            0.0
        };
        let (scale_x, scale_y) = if pounce_active {
            let u = pounce_elapsed / action_dur;
            let k = (u * std::f32::consts::PI).sin();
            (1.0 + k * 0.08, 1.0 - k * 0.05)
        } else if idle_squish {
            let u = ((squish_cycle - 4.30) / 0.18).clamp(0.0, 1.0);
            let k = (u * std::f32::consts::PI).sin();
            (1.0 + k * 0.06, 1.0 - k * 0.07)
        } else if pose == CatPose::GuitarJam {
            let beat = ((now * 8.0).sin() as f32).abs() * audio_lvl * 0.06;
            (1.0 + beat, 1.0 - beat * 0.5)
        } else if resp.hovered() {
            (1.04, 1.04)
        } else {
            (1.0, 1.0)
        };
        (lean.x + rattle_x, lean.y + hop_y, scale_x, scale_y)
    } else {
        let pounce_hop = if pounce_active {
            let u = pounce_elapsed / action_dur;
            ((u * std::f32::consts::PI).sin()) * 9.0
        } else {
            0.0
        };
        let bob_y = if opts.ringing {
            let s = (now * 7.2).sin() as f32;
            -(s.abs() * 5.5) - pounce_hop
        } else if pose == CatPose::GuitarJam {
            ((now * 6.5).sin() as f32) * (1.2 + audio_lvl * 3.8) - pounce_hop
        } else {
            -pounce_hop
        };
        let sway_x = if pose == CatPose::GuitarJam {
            ((now * 3.25).cos() as f32) * (0.8 + audio_lvl * 2.4)
        } else {
            0.0
        };
        (sway_x, bob_y, 1.0, 1.0)
    };

    let active_pose = if pounce_active && pose == CatPose::ChillLounge {
        CatPose::StartledJump
    } else {
        pose
    };

    let moved_center = rect.center() + vec2(dx, dy);
    let sprite_rect = Rect::from_center_size(moved_center, vec2(rect.width() * sx, rect.height() * sy));
    let tex = mascot_texture(ctx, style, active_pose, dark_mode);

    // Draw ground shadow for jumping / startled pose so lift feels grounded.
    if active_pose == CatPose::StartledJump {
        let lift = (-dy).max(0.0);
        let shadow_scale = (1.0 - lift * 0.015).clamp(0.75, 1.0);
        let sh_cx = rect.center().x - if style == MascotStyle::Cat { rect.width() * 0.04 } else { 0.0 };
        let sh_cy = rect.bottom() - rect.height() * 0.14;
        let sh_rx = rect.width() * 0.21 * shadow_scale;
        let sh_ry = rect.height() * 0.036 * shadow_scale;
        let sh_col = if dark_mode {
            Color32::from_rgba_unmultiplied(0, 0, 0, 110)
        } else {
            Color32::from_rgb(0x14, 0x14, 0x17)
        };
        paint_filled_ellipse(ui.painter(), pos2(sh_cx, sh_cy), sh_rx, sh_ry, sh_col);
    }

    ui.painter().image(
        tex.id(),
        sprite_rect,
        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
        Color32::WHITE,
    );

    // Cat uses live blinking + cursor-tracking pupil overlay; Skull keeps its authentic logo art intact.
    if style == MascotStyle::Cat {
        paint_cat_eyes_overlay(
            ui.painter(),
            sprite_rect,
            active_pose,
            dark_mode,
            now,
            pointer_pos,
            pounce_active || opts.ringing,
        );
    }

    // Subtle hand-inked ambient accents around the mascot.
    let ink = if dark_mode {
        Color32::from_rgb(0xEF, 0xEC, 0xE4)
    } else {
        Color32::from_rgb(0x14, 0x14, 0x17)
    };
    match style {
        MascotStyle::Cat => match active_pose {
            CatPose::ChillLounge => {
                paint_chill_wisp(ui.painter(), sprite_rect, ink, now);
            }
            CatPose::GuitarJam => {
                paint_music_accents(ui.painter(), sprite_rect, ink, now, audio_lvl);
            }
            CatPose::StartledJump if opts.ringing => {
                paint_ring_arcs(ui.painter(), sprite_rect, ink, now);
            }
            _ => {}
        },
        MascotStyle::Skull => {
            if pounce_active {
                paint_skull_clink_sparks(
                    ui.painter(),
                    sprite_rect,
                    ink,
                    (pounce_elapsed / action_dur).clamp(0.0, 1.0),
                );
            }
            match active_pose {
                CatPose::GuitarJam => {
                    paint_music_accents(ui.painter(), sprite_rect, ink, now, audio_lvl);
                }
                CatPose::StartledJump if opts.ringing => {
                    paint_skull_shock_lines(ui.painter(), sprite_rect, ink, now);
                }
                _ => {}
            }
        }
        MascotStyle::Off => {}
    }

    let wide_eyed = pounce_active || opts.ringing;
    let cat_blinking = style == MascotStyle::Cat && !wide_eyed && (now.rem_euclid(4.1) > 3.96);
    let skull_hovered = style == MascotStyle::Skull && resp.hovered();
    if pounce_active
        || idle_squish
        || opts.ringing
        || (pose == CatPose::GuitarJam && audio_lvl > 0.03)
        || skull_hovered
    {
        ctx.request_repaint_after(std::time::Duration::from_millis(16));
    } else if cat_blinking {
        ctx.request_repaint_after(std::time::Duration::from_millis(40));
    }

    Some(resp)
}

/// Paints the hand-inked charcoal cat sprite into `rect` with live cursor-tracking eyes,
/// periodic blinking, click-to-pounce reaction, and subtle audio/ring motion.
#[allow(dead_code)]
pub fn paint_interactive_cat(
    ui: &mut Ui,
    rect: Rect,
    pal: &WaPalette,
    pose: CatPose,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    opts: CatAnimOpts,
) -> Response {
    paint_interactive_mascot(ui, rect, pal, MascotStyle::Cat, pose, id_salt, opts)
        .expect("Cat mascot always renders")
}

fn paint_filled_ellipse(painter: &Painter, center: Pos2, rx: f32, ry: f32, color: Color32) {
    let mut pts = Vec::with_capacity(24);
    for i in 0..24 {
        let a = (i as f32 / 24.0) * std::f32::consts::TAU;
        pts.push(pos2(center.x + rx * a.cos(), center.y + ry * a.sin()));
    }
    painter.add(PathShape::convex_polygon(pts, color, Stroke::NONE));
}

#[allow(clippy::too_many_arguments)]
fn paint_cat_eyes_overlay(
    painter: &Painter,
    rect: Rect,
    pose: CatPose,
    dark_mode: bool,
    now: f64,
    pointer_pos: Option<Pos2>,
    wide_eyed: bool,
) {
    let spec = pose.eye_spec();
    let half_w = rect.width() * 0.5;
    let half_h = rect.height() * 0.5;
    let map_pt = |(nx, ny): (f32, f32)| -> Pos2 {
        pos2(rect.center().x + nx * half_w, rect.center().y + ny * half_h)
    };
    let left_c = map_pt(spec.left_center);
    let right_c = map_pt(spec.right_center);
    let rx = spec.rx * half_w;
    let ry = spec.ry * half_h;

    let blink_cycle = now.rem_euclid(4.1);
    let blinking = !wide_eyed && blink_cycle > 3.96;

    let ink = if dark_mode {
        Color32::from_rgb(0xEF, 0xEC, 0xE4)
    } else {
        Color32::from_rgb(0x14, 0x14, 0x17)
    };
    let sclera = if dark_mode {
        Color32::from_rgb(0x18, 0x18, 0x1B)
    } else {
        Color32::from_rgb(0xFA, 0xF9, 0xF6)
    };
    let pupil_col = if dark_mode {
        Color32::from_rgb(0xFA, 0xF9, 0xF6)
    } else {
        Color32::from_rgb(0x14, 0x14, 0x17)
    };

    for eye_c in [left_c, right_c] {
        if blinking {
            paint_filled_ellipse(painter, eye_c, rx * 1.02, ry * 1.02, ink);
            painter.line_segment(
                [
                    pos2(eye_c.x - rx * 0.72, eye_c.y + ry * 0.1),
                    pos2(eye_c.x + rx * 0.72, eye_c.y + ry * 0.1),
                ],
                Stroke::new((ry * 0.26).max(1.8), sclera),
            );
            continue;
        }

        // Compute normalized pointer look offset inside the sclera ellipse.
        let look = if let Some(ptr) = pointer_pos {
            let delta = ptr - eye_c;
            let dist = delta.length();
            if dist > 1.0 {
                let reach = (dist / 140.0).min(1.0);
                let dir = delta / dist;
                vec2(dir.x * rx * 0.34 * reach, dir.y * ry * 0.34 * reach)
            } else {
                Vec2::ZERO
            }
        } else {
            Vec2::ZERO
        };

        let prx = (rx * if pose == CatPose::StartledJump { 0.34 } else { 0.42 }).max(2.2);
        let pry = (ry * if pose == CatPose::StartledJump { 0.36 } else { 0.44 }).max(2.6);
        paint_filled_ellipse(painter, eye_c + look, prx, pry, pupil_col);
    }
}

fn paint_chill_wisp(painter: &Painter, rect: Rect, color: Color32, now: f64) {
    let base = pos2(
        rect.left() + rect.width() * 0.21,
        rect.top() + rect.height() * 0.61,
    );
    let w = (rect.width() * 0.018).clamp(1.6, 2.8);
    let phase = (now * 1.6) as f32;
    let mut pts = Vec::with_capacity(14);
    for i in 0..14 {
        let t = i as f32 / 13.0;
        let x = base.x + (t * 5.5 - phase).sin() * (rect.width() * 0.022);
        let y = base.y - t * (rect.height() * 0.34);
        pts.push(pos2(x, y));
    }
    painter.add(PathShape::line(pts, Stroke::new(w, color)));
}

fn paint_music_accents(painter: &Painter, rect: Rect, color: Color32, now: f64, audio_level: f32) {
    let pulse = (0.35 + audio_level * 0.65).clamp(0.35, 1.0);
    let col = Color32::from_rgba_unmultiplied(
        color.r(),
        color.g(),
        color.b(),
        (170.0 * pulse) as u8,
    );
    let drift = ((now * 3.8).sin() as f32) * 3.5;
    let n1 = pos2(
        rect.right() - rect.width() * 0.14,
        rect.top() + rect.height() * 0.19 + drift,
    );
    let s = (rect.width() * 0.05).clamp(4.0, 7.0);
    painter.circle_filled(n1, s * 0.42, col);
    painter.line_segment(
        [pos2(n1.x + s * 0.36, n1.y), pos2(n1.x + s * 0.36, n1.y - s * 1.45)],
        Stroke::new(1.5, col),
    );
    painter.line_segment(
        [
            pos2(n1.x + s * 0.36, n1.y - s * 1.45),
            pos2(n1.x + s * 0.95, n1.y - s * 1.15),
        ],
        Stroke::new(1.5, col),
    );
}

fn paint_ring_arcs(painter: &Painter, rect: Rect, color: Color32, now: f64) {
    let phase = ((now * 2.2) % 1.0) as f32;
    let alpha = ((1.0 - phase) * 185.0).round() as u8;
    let stroke = Stroke::new(
        1.6,
        Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha),
    );
    for side in [-1.0_f32, 1.0_f32] {
        let base_cx = rect.center().x + side * rect.width() * (0.31 + phase * 0.08);
        let base_cy = rect.top() + rect.height() * 0.25;
        let r = rect.width() * (0.08 + phase * 0.06);
        let mut pts = Vec::with_capacity(9);
        for i in 0..=8 {
            let t = i as f32 / 8.0;
            let ang = if side < 0.0 {
                std::f32::consts::PI * (0.72 + t * 0.56)
            } else {
                std::f32::consts::PI * (-0.28 + t * 0.56)
            };
            pts.push(pos2(base_cx + r * ang.cos(), base_cy + r * ang.sin()));
        }
        painter.add(PathShape::line(pts, stroke));
    }
}

fn paint_skull_clink_sparks(painter: &Painter, rect: Rect, color: Color32, progress: f32) {
    let alpha = ((1.0 - progress) * 210.0).clamp(0.0, 210.0).round() as u8;
    let stroke = Stroke::new(
        1.7,
        Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha),
    );
    let r_in = rect.width() * (0.34 + progress * 0.07);
    let r_out = rect.width() * (0.41 + progress * 0.10);
    let c = pos2(rect.center().x, rect.center().y - rect.height() * 0.10);
    for ang_deg in [-142.0_f32, -90.0_f32, -38.0_f32] {
        let ang = ang_deg.to_radians();
        painter.line_segment(
            [
                pos2(c.x + r_in * ang.cos(), c.y + r_in * ang.sin()),
                pos2(c.x + r_out * ang.cos(), c.y + r_out * ang.sin()),
            ],
            stroke,
        );
    }
}

fn paint_skull_shock_lines(painter: &Painter, rect: Rect, color: Color32, now: f64) {
    let phase = ((now * 2.8) % 1.0) as f32;
    let alpha = ((1.0 - phase) * 190.0).round() as u8;
    let stroke = Stroke::new(
        1.6,
        Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha),
    );
    for side in [-1.0_f32, 1.0_f32] {
        let sx = rect.center().x + side * rect.width() * (0.30 + phase * 0.06);
        let sy = rect.top() + rect.height() * 0.22;
        let w = rect.width() * 0.06 * side;
        let h = rect.height() * 0.07;
        painter.add(PathShape::line(
            vec![
                pos2(sx, sy - h),
                pos2(sx + w * 0.9, sy - h * 0.25),
                pos2(sx + w * 0.2, sy + h * 0.15),
                pos2(sx + w, sy + h),
            ],
            stroke,
        ));
    }
}

/// Renders a simple geometric rounded bar meter for active voice activity.
pub fn paint_voice_bars(painter: &Painter, center: Pos2, level: f32, muted: bool, pal: &WaPalette) {
    let count = 5usize;
    let bar_w = 3.5;
    let gap = 4.0;
    let total_w = count as f32 * bar_w + (count - 1) as f32 * gap;
    let start_x = center.x - total_w * 0.5;
    let weights = [0.45, 0.78, 1.0, 0.78, 0.45];
    for (i, w_mul) in weights.iter().enumerate() {
        let h = if muted {
            4.0
        } else {
            (4.0 + level.clamp(0.0, 1.0) * 14.0 * w_mul).min(18.0)
        };
        let x = start_x + i as f32 * (bar_w + gap);
        let bar_rect = Rect::from_min_size(
            pos2(x, center.y - h * 0.5),
            Vec2::new(bar_w, h),
        );
        let col = if muted {
            pal.text_muted
        } else if level > 0.06 {
            pal.accent
        } else {
            pal.divider
        };
        painter.rect_filled(bar_rect, CornerRadius::same(2), col);
    }
}

/// Deterministic spatial hash in `0.0..1.0` for organic charcoal ink grain.
fn hash2d(ix: i32, iy: i32) -> f32 {
    let mut n = (ix.wrapping_mul(374_761_393))
        .wrapping_add(iy.wrapping_mul(668_265_263))
        .wrapping_add(0x5BD1_E995);
    n = (n ^ (n >> 13)).wrapping_mul(1_274_126_177);
    n ^= n >> 16;
    ((n as u32) & 0x00FF_FFFF) as f32 / 16_777_216.0
}

fn value_noise(x: f32, y: f32) -> f32 {
    let ix = x.floor() as i32;
    let iy = y.floor() as i32;
    let fx = x - ix as f32;
    let fy = y - iy as f32;
    let ux = fx * fx * (3.0 - 2.0 * fx);
    let uy = fy * fy * (3.0 - 2.0 * fy);

    let a = hash2d(ix, iy);
    let b = hash2d(ix + 1, iy);
    let c = hash2d(ix, iy + 1);
    let d = hash2d(ix + 1, iy + 1);

    let ab = a + (b - a) * ux;
    let cd = c + (d - c) * ux;
    ab + (cd - ab) * uy
}

fn charcoal_fbm(x: f32, y: f32) -> f32 {
    0.55 * value_noise(x * 16.0, y * 16.0)
        + 0.30 * value_noise(x * 38.0 + 7.1, y * 38.0 + 3.7)
        + 0.15 * value_noise(x * 84.0 + 19.3, y * 84.0 + 11.9)
}

fn sd_ellipse(p: (f32, f32), c: (f32, f32), rx: f32, ry: f32, angle: f32) -> f32 {
    let dx = p.0 - c.0;
    let dy = p.1 - c.1;
    let (s, cs) = angle.sin_cos();
    let lx = dx * cs + dy * s;
    let ly = -dx * s + dy * cs;
    let k0 = ((lx / rx).powi(2) + (ly / ry).powi(2)).sqrt();
    let k1 = ((lx / (rx * rx)).powi(2) + (ly / (ry * ry)).powi(2)).sqrt();
    if k1 > 1e-5 { k0 * (k0 - 1.0) / k1 } else { -rx.min(ry) }
}

fn sd_capsule(p: (f32, f32), a: (f32, f32), b: (f32, f32), r: f32) -> f32 {
    let pax = p.0 - a.0;
    let pay = p.1 - a.1;
    let bax = b.0 - a.0;
    let bay = b.1 - a.1;
    let h = ((pax * bax + pay * bay) / (bax * bax + bay * bay).max(1e-6)).clamp(0.0, 1.0);
    let dx = pax - bax * h;
    let dy = pay - bay * h;
    (dx * dx + dy * dy).sqrt() - r
}

fn sd_triangle(p: (f32, f32), p0: (f32, f32), p1: (f32, f32), p2: (f32, f32)) -> f32 {
    let edges = [(p0, p1), (p1, p2), (p2, p0)];
    let mut d2 = f32::MAX;
    let area = (p1.0 - p0.0) * (p2.1 - p0.1) - (p1.1 - p0.1) * (p2.0 - p0.0);
    let orient = if area >= 0.0 { 1.0 } else { -1.0 };

    for (a, b) in edges {
        let ex = b.0 - a.0;
        let ey = b.1 - a.1;
        let wx = p.0 - a.0;
        let wy = p.1 - a.1;
        let t = ((wx * ex + wy * ey) / (ex * ex + ey * ey).max(1e-6)).clamp(0.0, 1.0);
        let qx = wx - ex * t;
        let qy = wy - ey * t;
        d2 = d2.min(qx * qx + qy * qy);
    }
    // Exact winding inside check via barycentric half-planes:
    let d_ab = (p1.0 - p0.0) * (p.1 - p0.1) - (p1.1 - p0.1) * (p.0 - p0.0);
    let d_bc = (p2.0 - p1.0) * (p.1 - p1.1) - (p2.1 - p1.1) * (p.0 - p1.0);
    let d_ca = (p0.0 - p2.0) * (p.1 - p2.1) - (p0.1 - p2.1) * (p.0 - p2.0);
    let inside = if orient >= 0.0 {
        d_ab >= 0.0 && d_bc >= 0.0 && d_ca >= 0.0
    } else {
        d_ab <= 0.0 && d_bc <= 0.0 && d_ca <= 0.0
    };
    if inside { -d2.sqrt() } else { d2.sqrt() }
}

fn smin(a: f32, b: f32, k: f32) -> f32 {
    let h = (0.5 + 0.5 * (b - a) / k).clamp(0.0, 1.0);
    (b + (a - b) * h) - k * h * (1.0 - h)
}

fn pose_charcoal_sample(pose: CatPose, p: (f32, f32)) -> (f32, f32) {
    let eye = pose.eye_spec();
    match pose {
        CatPose::ChillLounge => {
            // Silhouette: wide-eyed sitting cat with tall curving tail on right
            let head = sd_ellipse(p, (-0.07, -0.10), 0.36, 0.30, 0.0);
            let ear_l = sd_triangle(p, (-0.43, -0.22), (-0.44, -0.74), (-0.12, -0.35));
            let ear_r = sd_triangle(p, (0.04, -0.35), (0.31, -0.74), (0.29, -0.20));
            let torso = sd_ellipse(p, (-0.01, 0.43), 0.28, 0.42, 0.0);
            let base_cut = (p.1 - 0.78).max(-1.0);
            let torso_clipped = torso.max(base_cut);
            let mut body = smin(head, torso_clipped, 0.06);
            body = smin(body, ear_l, 0.025);
            body = smin(body, ear_r, 0.025);

            // Tall curving tail rising from lower right hip
            let tail1 = sd_capsule(p, (0.22, 0.68), (0.48, 0.40), 0.085);
            let tail2 = sd_capsule(p, (0.48, 0.40), (0.56, -0.46), 0.082);
            body = smin(body, tail1, 0.05);
            body = smin(body, tail2, 0.05);

            // Negative cutouts: big white circular eyes, cute nose dot, whiskers, grin curl
            let eye_l = sd_ellipse(p, eye.left_center, eye.rx, eye.ry, eye.tilt);
            let eye_r = sd_ellipse(p, eye.right_center, eye.rx, eye.ry, eye.tilt);
            let nose = sd_ellipse(p, (-0.07, 0.14), 0.045, 0.036, 0.0);
            let w1 = sd_capsule(p, (-0.25, 0.13), (-0.39, 0.11), 0.014);
            let w2 = sd_capsule(p, (-0.24, 0.20), (-0.38, 0.23), 0.014);
            let w3 = sd_capsule(p, (0.10, 0.13), (0.25, 0.10), 0.014);
            let w4 = sd_capsule(p, (0.10, 0.20), (0.24, 0.23), 0.014);
            let cutout = eye_l
                .min(eye_r)
                .min(nose)
                .min(w1)
                .min(w2)
                .min(w3)
                .min(w4);
            (body, cutout)
        }
        CatPose::GuitarJam => {
            // Silhouette: rocking cat raising paws with negative-space electric guitar
            let head = sd_ellipse(p, (-0.19, -0.34), 0.26, 0.22, 0.04);
            let ear_l = sd_triangle(p, (-0.43, -0.36), (-0.46, -0.71), (-0.24, -0.51));
            let ear_r = sd_triangle(p, (-0.12, -0.52), (0.04, -0.78), (0.06, -0.38));
            let torso = sd_ellipse(p, (-0.08, 0.16), 0.24, 0.34, -0.10);
            let arm_l = sd_capsule(p, (-0.36, -0.14), (-0.54, -0.52), 0.105);
            let arm_r = sd_capsule(p, (0.06, -0.22), (0.26, -0.60), 0.11);
            let leg_l = sd_capsule(p, (-0.18, 0.38), (-0.32, 0.72), 0.105);
            let leg_r = sd_capsule(p, (0.04, 0.36), (0.18, 0.68), 0.105);
            let tail_base = sd_capsule(p, (0.12, 0.26), (0.48, -0.02), 0.14);
            let spike1 = sd_triangle(p, (0.34, 0.08), (0.64, -0.22), (0.44, -0.14));
            let spike2 = sd_triangle(p, (0.40, 0.18), (0.69, 0.01), (0.46, 0.02));
            let spike3 = sd_triangle(p, (0.36, 0.28), (0.65, 0.20), (0.42, 0.14));
            let guitar_halo = sd_ellipse(p, (-0.22, 0.18), 0.30, 0.24, -0.38)
                .min(sd_capsule(p, (-0.14, 0.14), (0.58, -0.44), 0.065));

            let mut body = smin(head, torso, 0.05);
            body = smin(body, ear_l, 0.02);
            body = smin(body, ear_r, 0.02);
            body = smin(body, arm_l, 0.05);
            body = smin(body, arm_r, 0.05);
            body = smin(body, leg_l, 0.04);
            body = smin(body, leg_r, 0.04);
            body = smin(body, tail_base, 0.06);
            body = body.min(spike1).min(spike2).min(spike3).min(guitar_halo);

            // Negative-space cutouts: eyes + white electric guitar silhouette & headstock
            let eye_l = sd_ellipse(p, eye.left_center, eye.rx, eye.ry, eye.tilt);
            let eye_r = sd_ellipse(p, eye.right_center, eye.rx, eye.ry, eye.tilt);
            let ear_in_l = sd_triangle(p, (-0.39, -0.42), (-0.42, -0.62), (-0.29, -0.49));
            let g_body_a = sd_ellipse(p, (-0.29, 0.24), 0.165, 0.145, -0.38);
            let g_body_b = sd_ellipse(p, (-0.16, 0.10), 0.125, 0.115, -0.38);
            let g_horn = sd_capsule(p, (-0.32, 0.10), (-0.22, 0.02), 0.042);
            let g_neck = sd_capsule(p, (-0.08, 0.06), (0.49, -0.39), 0.030);
            let g_head = sd_ellipse(p, (0.54, -0.43), 0.068, 0.036, -0.68);
            let guitar = smin(g_body_a, g_body_b, 0.06)
                .min(g_horn)
                .min(g_neck)
                .min(g_head);
            // Tiny dark pickguard detail inside white guitar body (keep positive ink)
            let pickguard = sd_ellipse(p, (-0.27, 0.22), 0.068, 0.052, -0.38);
            let final_guitar = guitar.max(-pickguard);
            let cutout = eye_l.min(eye_r).min(ear_in_l).min(final_guitar);
            (body, cutout)
        }
        CatPose::StartledJump => {
            // Silhouette: startled leaping cat with splayed paws and spiky tail
            let head = sd_ellipse(p, (-0.20, -0.22), 0.28, 0.23, 0.02);
            let ear_l = sd_triangle(p, (-0.43, -0.26), (-0.42, -0.58), (-0.21, -0.42));
            let ear_r = sd_triangle(p, (-0.14, -0.42), (0.04, -0.58), (0.03, -0.26));
            let torso = sd_capsule(p, (-0.16, -0.02), (0.20, 0.08), 0.18);
            let f_leg_l = sd_capsule(p, (-0.28, 0.02), (-0.54, 0.42), 0.072);
            let f_leg_r = sd_capsule(p, (-0.06, 0.04), (0.02, 0.46), 0.072);
            let b_leg = sd_capsule(p, (0.18, 0.10), (0.40, 0.44), 0.074);
            let paw1 = sd_ellipse(p, (-0.56, 0.44), 0.095, 0.062, -0.35);
            let paw2 = sd_ellipse(p, (0.01, 0.48), 0.095, 0.062, 0.10);
            let paw3 = sd_ellipse(p, (0.40, 0.46), 0.090, 0.060, 0.30);

            // Big spiky startled tail
            let tail_core = sd_capsule(p, (0.24, 0.02), (0.48, -0.34), 0.11);
            let ts1 = sd_triangle(p, (0.20, -0.14), (0.22, -0.50), (0.34, -0.24));
            let ts2 = sd_triangle(p, (0.28, -0.18), (0.46, -0.60), (0.44, -0.24));
            let ts3 = sd_triangle(p, (0.34, -0.10), (0.64, -0.46), (0.48, -0.14));
            let ts4 = sd_triangle(p, (0.34, -0.02), (0.63, -0.22), (0.42, 0.04));

            let mut body = smin(head, torso, 0.06);
            body = smin(body, ear_l, 0.02);
            body = smin(body, ear_r, 0.02);
            body = smin(body, f_leg_l, 0.05);
            body = smin(body, f_leg_r, 0.05);
            body = smin(body, b_leg, 0.05);
            body = smin(body, paw1, 0.03);
            body = smin(body, paw2, 0.03);
            body = smin(body, paw3, 0.03);
            body = smin(body, tail_core, 0.05)
                .min(ts1)
                .min(ts2)
                .min(ts3)
                .min(ts4);

            let eye_l = sd_ellipse(p, eye.left_center, eye.rx, eye.ry, eye.tilt);
            let eye_r = sd_ellipse(p, eye.right_center, eye.rx, eye.ry, eye.tilt);
            (body, eye_l.min(eye_r))
        }
        CatPose::GuardPeek => {
            // Compact peeking guard cat for Lock Screen
            let head = sd_ellipse(p, (0.0, 0.04), 0.44, 0.34, 0.0);
            let ear_l = sd_triangle(p, (-0.42, -0.08), (-0.46, -0.66), (-0.12, -0.26));
            let ear_r = sd_triangle(p, (0.12, -0.26), (0.46, -0.66), (0.42, -0.08));
            let paw_l = sd_ellipse(p, (-0.30, 0.48), 0.14, 0.10, -0.15);
            let paw_r = sd_ellipse(p, (0.30, 0.48), 0.14, 0.10, 0.15);
            let flat_bot = p.1 - 0.55;
            let mut body = smin(head, ear_l, 0.03);
            body = smin(body, ear_r, 0.03);
            body = body.max(flat_bot).min(paw_l).min(paw_r);

            let eye_l = sd_ellipse(p, eye.left_center, eye.rx, eye.ry, eye.tilt);
            let eye_r = sd_ellipse(p, eye.right_center, eye.rx, eye.ry, eye.tilt);
            let w1 = sd_capsule(p, (-0.28, 0.17), (-0.46, 0.15), 0.016);
            let w2 = sd_capsule(p, (-0.27, 0.25), (-0.45, 0.28), 0.016);
            let w3 = sd_capsule(p, (0.28, 0.17), (0.46, 0.15), 0.016);
            let w4 = sd_capsule(p, (0.27, 0.25), (0.45, 0.28), 0.016);
            (body, eye_l.min(eye_r).min(w1).min(w2).min(w3).min(w4))
        }
    }
}

/// Generates a square RGBA8 sprite for `style` + `pose`.
/// Skull uses the authentic embedded Cinder skull artwork; Cat uses procedural charcoal ink.
pub fn generate_charcoal_mascot_image(
    style: MascotStyle,
    pose: CatPose,
    dark_mode: bool,
    size: usize,
) -> ColorImage {
    if style == MascotStyle::Off {
        return ColorImage::from_rgba_unmultiplied([size, size], &vec![0u8; size * size * 4]);
    }
    if style == MascotStyle::Skull {
        let bytes = match pose {
            CatPose::ChillLounge => SKULL_CHILL_PNG,
            CatPose::GuitarJam => SKULL_GUITAR_PNG,
            CatPose::StartledJump => SKULL_STARTLED_PNG,
            CatPose::GuardPeek => SKULL_PEEK_PNG,
        };
        let Ok(decoded) = image::load_from_memory(bytes) else {
            return ColorImage::from_rgba_unmultiplied([size, size], &vec![0u8; size * size * 4]);
        };
        let target = size.max(1) as u32;
        let mut rgba = if decoded.width() != target || decoded.height() != target {
            decoded
                .resize_exact(target, target, image::imageops::FilterType::Lanczos3)
                .to_rgba8()
                .into_raw()
        } else {
            decoded.to_rgba8().into_raw()
        };
        for px in rgba.chunks_exact_mut(4) {
            if px[3] > 0 {
                let t = ((px[0] as f32 * 0.299 + px[1] as f32 * 0.587 + px[2] as f32 * 0.114)
                    / 255.0)
                    .clamp(0.0, 1.0);
                if dark_mode {
                    // Invert cleanly for Dark mode (matching src/tray.rs): warm bone ink outline + dark fill
                    px[0] = (244.0 + (26.0 - 244.0) * t).round() as u8;
                    px[1] = (243.0 + (26.0 - 243.0) * t).round() as u8;
                    px[2] = (238.0 + (29.0 - 238.0) * t).round() as u8;
                } else {
                    // Normalize to crisp Light mode ink & warm paper white
                    px[0] = (20.0 + (250.0 - 20.0) * t).round() as u8;
                    px[1] = (20.0 + (249.0 - 20.0) * t).round() as u8;
                    px[2] = (23.0 + (246.0 - 23.0) * t).round() as u8;
                }
            }
        }
        return ColorImage::from_rgba_unmultiplied([size, size], &rgba);
    }

    let mut rgba = vec![0u8; size * size * 4];
    let inv = 2.0 / (size.saturating_sub(1).max(1) as f32);
    let px_step = inv;

    let ink = if dark_mode {
        [0xEF_u8, 0xEC, 0xE4]
    } else {
        [0x14_u8, 0x14, 0x17]
    };
    let eye_bg = if dark_mode {
        [0x18_u8, 0x18, 0x1B]
    } else {
        [0xFA_u8, 0xF9, 0xF6]
    };

    for y in 0..size {
        let ny = y as f32 * inv - 1.0;
        for x in 0..size {
            let nx = x as f32 * inv - 1.0;
            let (body_sd, cutout_sd) = pose_charcoal_sample(pose, (nx, ny));
            let grain = (charcoal_fbm(nx + 2.5, ny + 2.5) - 0.5) * 0.036;
            let body_rough = body_sd + grain;
            let cutout_rough = cutout_sd + grain * 0.45;

            let idx = (y * size + x) * 4;
            let body_cov = ((px_step * 0.9 - body_rough) / (px_step * 1.8)).clamp(0.0, 1.0);
            if body_cov <= 0.001 {
                continue;
            }
            let cut_cov = ((px_step * 0.8 - cutout_rough) / (px_step * 1.6)).clamp(0.0, 1.0);

            if cutout_sd < 0.15 && cut_cov > 0.001 {
                // Inside eye socket / guitar negative space inside silhouette
                let r = (ink[0] as f32 * (1.0 - cut_cov) + eye_bg[0] as f32 * cut_cov).round() as u8;
                let g = (ink[1] as f32 * (1.0 - cut_cov) + eye_bg[1] as f32 * cut_cov).round() as u8;
                let b = (ink[2] as f32 * (1.0 - cut_cov) + eye_bg[2] as f32 * cut_cov).round() as u8;
                rgba[idx] = r;
                rgba[idx + 1] = g;
                rgba[idx + 2] = b;
                rgba[idx + 3] = (body_cov * 255.0).round() as u8;
            } else {
                // Subtle internal charcoal paper tooth variation so solids don't look plastic
                let tooth = 0.94 + 0.06 * value_noise(nx * 44.0, ny * 44.0);
                let alpha = (body_cov * tooth * 255.0).clamp(0.0, 255.0).round() as u8;
                rgba[idx] = ink[0];
                rgba[idx + 1] = ink[1];
                rgba[idx + 2] = ink[2];
                rgba[idx + 3] = alpha;
            }
        }
    }

    ColorImage::from_rgba_unmultiplied([size, size], &rgba)
}

/// Generates a flat RGBA8 sprite buffer for `style` + `pose`, including cat pupils when applicable.
pub fn generate_mascot_rgba(
    style: MascotStyle,
    pose: CatPose,
    dark_mode: bool,
    size: usize,
) -> Vec<u8> {
    let img = generate_charcoal_mascot_image(style, pose, dark_mode, size);
    let mut rgba: Vec<u8> = img.pixels().iter().flat_map(|c| c.to_array()).collect();
    if style == MascotStyle::Cat && size > 1 {
        let inv = 2.0 / (size.saturating_sub(1).max(1) as f32);
        let pupil_col: [f32; 3] = if dark_mode {
            [250.0, 249.0, 246.0]
        } else {
            [20.0, 20.0, 23.0]
        };
        let spec = pose.eye_spec();
        let prx = spec.rx * if pose == CatPose::StartledJump { 0.34 } else { 0.42 };
        let pry = spec.ry * if pose == CatPose::StartledJump { 0.36 } else { 0.44 };
        let aa_w = (inv / prx.min(pry)).max(0.02);

        for y in 0..size {
            let ny = y as f32 * inv - 1.0;
            for x in 0..size {
                let nx = x as f32 * inv - 1.0;
                let mut cov = 0.0_f32;
                for (cx, cy) in [spec.left_center, spec.right_center] {
                    let dx = (nx - cx) / prx;
                    let dy = (ny - cy) / pry;
                    let r = (dx * dx + dy * dy).sqrt();
                    let c = ((1.0 + aa_w * 0.5 - r) / aa_w).clamp(0.0, 1.0);
                    if c > cov {
                        cov = c;
                    }
                }
                if cov > 0.001 {
                    let idx = (y * size + x) * 4;
                    for ch in 0..3 {
                        let base = rgba[idx + ch] as f32;
                        rgba[idx + ch] = (base * (1.0 - cov) + pupil_col[ch] * cov)
                            .round()
                            .clamp(0.0, 255.0) as u8;
                    }
                    let a = ((cov * 255.0).round() as u8).max(rgba[idx + 3]);
                    rgba[idx + 3] = a;
                }
            }
        }
    }
    rgba
}

/// Generates a square RGBA8 hand-inked charcoal sprite for `pose` with organic stippled edges.
#[allow(dead_code)]
pub fn generate_charcoal_cat_image(pose: CatPose, dark_mode: bool, size: usize) -> ColorImage {
    generate_charcoal_mascot_image(MascotStyle::Cat, pose, dark_mode, size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_cat_poses_generate_non_empty_transparent_charcoal_sprites_for_light_and_dark() {
        for dark in [false, true] {
            for pose in [
                CatPose::ChillLounge,
                CatPose::GuitarJam,
                CatPose::StartledJump,
                CatPose::GuardPeek,
            ] {
                let img = generate_charcoal_cat_image(pose, dark, 128);
                assert_eq!((img.width(), img.height()), (128, 128));
                let opaque = img.pixels().iter().filter(|c| c.a() > 200).count();
                let transparent = img.pixels().iter().filter(|c| c.a() == 0).count();
                assert!(
                    opaque > 1500 && transparent > 4000,
                    "Pose {pose:?} dark={dark} lacks proper silhouette balance: opaque={opaque}, transparent={transparent}"
                );
                // Top corner must remain transparent outside the silhouette.
                assert_eq!(img.pixels()[0].a(), 0);
            }
        }
    }

    #[test]
    fn interactive_cat_stays_within_bounds_and_responds_to_click() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(320.0, 320.0));
        let target = Rect::from_center_size(pos2(160.0, 160.0), Vec2::splat(120.0));
        let mut clicked = false;

        for pressed in [None, Some(true), Some(false)] {
            let events = match pressed {
                Some(p) => vec![
                    egui::Event::PointerMoved(target.center()),
                    egui::Event::PointerButton {
                        pos: target.center(),
                        button: egui::PointerButton::Primary,
                        pressed: p,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                None => vec![egui::Event::PointerMoved(target.center())],
            };
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let r = paint_interactive_cat(
                        ui,
                        target,
                        &pal,
                        CatPose::ChillLounge,
                        "test_cat",
                        CatAnimOpts {
                            interactive: true,
                            ..Default::default()
                        },
                    );
                    if r.clicked() {
                        clicked = true;
                    }
                },
            );
            out.textures_delta.clear();
        }
        assert!(clicked, "Clicking interactive cat must trigger click response");
    }

    #[test]
    fn all_skull_poses_generate_non_empty_transparent_charcoal_sprites_for_light_and_dark() {
        for dark in [false, true] {
            for pose in [
                CatPose::ChillLounge,
                CatPose::GuitarJam,
                CatPose::StartledJump,
                CatPose::GuardPeek,
            ] {
                let img = generate_charcoal_mascot_image(MascotStyle::Skull, pose, dark, 128);
                assert_eq!((img.width(), img.height()), (128, 128));
                let opaque = img.pixels().iter().filter(|c| c.a() > 200).count();
                let transparent = img.pixels().iter().filter(|c| c.a() == 0).count();
                assert!(
                    opaque > 1400 && transparent > 4000,
                    "Skull pose {pose:?} dark={dark} lacks proper silhouette balance: opaque={opaque}, transparent={transparent}"
                );
                let dark_px = img
                    .pixels()
                    .iter()
                    .filter(|c| c.a() > 200 && c.r() < 80)
                    .count();
                let light_px = img
                    .pixels()
                    .iter()
                    .filter(|c| c.a() > 200 && c.r() > 180)
                    .count();
                assert!(
                    dark_px > 400 && light_px > 400,
                    "Cinder Skull pose {pose:?} dark={dark} must contain both ink outline and bone fill pixels (dark={dark_px}, light={light_px})"
                );
                assert_eq!(img.pixels()[0].a(), 0);
            }
        }
    }

    #[test]
    fn interactive_mascot_off_returns_none_and_skull_responds_to_click() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(320.0, 320.0));
        let target = Rect::from_center_size(pos2(160.0, 160.0), Vec2::splat(120.0));

        let mut out_off = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let res = paint_interactive_mascot(
                    ui,
                    target,
                    &pal,
                    MascotStyle::Off,
                    CatPose::ChillLounge,
                    "test_off",
                    CatAnimOpts::default(),
                );
                assert!(res.is_none(), "MascotStyle::Off must return None");
            },
        );
        out_off.textures_delta.clear();

        let mut clicked = false;
        for pressed in [None, Some(true), Some(false)] {
            let events = match pressed {
                Some(p) => vec![
                    egui::Event::PointerMoved(target.center()),
                    egui::Event::PointerButton {
                        pos: target.center(),
                        button: egui::PointerButton::Primary,
                        pressed: p,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                None => vec![egui::Event::PointerMoved(target.center())],
            };
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    if let Some(r) = paint_interactive_mascot(
                        ui,
                        target,
                        &pal,
                        MascotStyle::Skull,
                        CatPose::ChillLounge,
                        "test_skull",
                        CatAnimOpts {
                            interactive: true,
                            ..Default::default()
                        },
                    ) && r.clicked()
                    {
                        clicked = true;
                    }
                },
            );
            out.textures_delta.clear();
        }
        assert!(clicked, "Clicking interactive skull must trigger click response");
    }

    #[test]
    #[ignore]
    fn export_charcoal_cat_pose_sprites() {
        let out_dir = std::path::Path::new("docs/screenshots");
        std::fs::create_dir_all(out_dir).expect("create docs/screenshots");

        let poses = [
            (CatPose::ChillLounge, "cat_chill"),
            (CatPose::GuardPeek, "cat_peek"),
            (CatPose::GuitarJam, "cat_guitar"),
            (CatPose::StartledJump, "cat_startled"),
        ];
        let size = 240usize;
        for dark_mode in [false, true] {
            let suffix = if dark_mode { "dark" } else { "light" };
            for (pose, name) in poses {
                let rgba = generate_mascot_rgba(MascotStyle::Cat, pose, dark_mode, size);
                let out_path = out_dir.join(format!("{name}_{suffix}.png"));
                image::save_buffer(
                    &out_path,
                    &rgba,
                    size as u32,
                    size as u32,
                    image::ColorType::Rgba8,
                )
                .expect("save cat sprite png");
            }
        }
    }
}

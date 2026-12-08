use crate::prefs::BubbleStyle;
use crate::ui::theme::WaPalette;
use egui::{
    Color32, CornerRadius, FontId, Painter, Pos2, Rect, Stroke, Vec2, epaint::PathShape, pos2,
};

#[derive(Debug, Clone, Copy)]
pub struct BubbleVisual {
    pub bg: Color32,
    pub text: Color32,
    pub meta: Color32,
    pub stroke: Stroke,
    pub show_tail: bool,
    pub corner_radius: u8,
}

/// Returns relative sRGB luminance (`0.0` black .. `1.0` white) for adaptive bubble contrast.
pub fn bubble_luminance(c: Color32) -> f32 {
    fn ch(v: u8) -> f32 {
        let s = (v as f32) / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    }
    0.2126 * ch(c.r()) + 0.7152 * ch(c.g()) + 0.0722 * ch(c.b())
}

pub fn resolve_bubble_visual(style: BubbleStyle, pal: &WaPalette, from_me: bool) -> BubbleVisual {
    let dark = pal.bg_surface.r() < 128;
    match style {
        BubbleStyle::Default => BubbleVisual {
            bg: if from_me {
                pal.bubble_outgoing
            } else {
                pal.bubble_incoming
            },
            text: if from_me {
                pal.text_outgoing
            } else {
                pal.text_incoming
            },
            meta: if from_me {
                pal.text_outgoing_muted
            } else {
                pal.text_muted
            },
            stroke: Stroke::NONE,
            show_tail: true,
            corner_radius: 18,
        },
        BubbleStyle::CharcoalCat => {
            if !dark {
                if from_me {
                    BubbleVisual {
                        bg: Color32::from_rgb(0xFF, 0xF7, 0xEA),
                        text: Color32::from_rgb(0x1E, 0x1C, 0x1A),
                        meta: Color32::from_rgb(0x5C, 0x53, 0x49),
                        stroke: Stroke::new(1.25, Color32::from_rgb(0x2B, 0x26, 0x22)),
                        show_tail: true,
                        corner_radius: 16,
                    }
                } else {
                    BubbleVisual {
                        bg: Color32::from_rgb(0xF2, 0xEC, 0xE3),
                        text: Color32::from_rgb(0x1E, 0x1C, 0x1A),
                        meta: Color32::from_rgb(0x59, 0x50, 0x47),
                        stroke: Stroke::new(1.0, Color32::from_rgb(0xC8, 0xBE, 0xB0)),
                        show_tail: true,
                        corner_radius: 16,
                    }
                }
            } else if from_me {
                BubbleVisual {
                    bg: Color32::from_rgb(0x2F, 0x2A, 0x24),
                    text: Color32::from_rgb(0xF5, 0xEF, 0xE6),
                    meta: Color32::from_rgb(0xC4, 0xB8, 0xA8),
                    stroke: Stroke::new(1.15, Color32::from_rgb(0xD9, 0xCE, 0xBE)),
                    show_tail: true,
                    corner_radius: 16,
                }
            } else {
                BubbleVisual {
                    bg: Color32::from_rgb(0x23, 0x20, 0x1C),
                    text: Color32::from_rgb(0xEF, 0xE8, 0xDD),
                    meta: Color32::from_rgb(0xBD, 0xB2, 0xA2),
                    stroke: Stroke::new(1.0, Color32::from_rgb(0x5A, 0x51, 0x47)),
                    show_tail: true,
                    corner_radius: 16,
                }
            }
        }
        BubbleStyle::BoneSkull => {
            if !dark {
                if from_me {
                    BubbleVisual {
                        bg: Color32::from_rgb(0x18, 0x19, 0x1C),
                        text: Color32::from_rgb(0xF7, 0xF4, 0xEC),
                        meta: Color32::from_rgb(0xC2, 0xBD, 0xB0),
                        stroke: Stroke::new(1.25, Color32::from_rgb(0x34, 0x36, 0x3C)),
                        show_tail: true,
                        corner_radius: 15,
                    }
                } else {
                    BubbleVisual {
                        bg: Color32::from_rgb(0xEC, 0xE9, 0xE0),
                        text: Color32::from_rgb(0x18, 0x19, 0x1C),
                        meta: Color32::from_rgb(0x52, 0x4E, 0x45),
                        stroke: Stroke::new(1.1, Color32::from_rgb(0x9E, 0x99, 0x8E)),
                        show_tail: true,
                        corner_radius: 15,
                    }
                }
            } else if from_me {
                BubbleVisual {
                    bg: Color32::from_rgb(0xEC, 0xE8, 0xDE),
                    text: Color32::from_rgb(0x14, 0x15, 0x18),
                    meta: Color32::from_rgb(0x50, 0x4E, 0x47),
                    stroke: Stroke::new(1.2, Color32::from_rgb(0xB5, 0xAF, 0xA2)),
                    show_tail: true,
                    corner_radius: 15,
                }
            } else {
                BubbleVisual {
                    bg: Color32::from_rgb(0x24, 0x26, 0x2B),
                    text: Color32::from_rgb(0xF0, 0xED, 0xE4),
                    meta: Color32::from_rgb(0xB8, 0xBC, 0xC4),
                    stroke: Stroke::new(1.0, Color32::from_rgb(0x58, 0x5B, 0x63)),
                    show_tail: true,
                    corner_radius: 15,
                }
            }
        }
        BubbleStyle::Ladybug => {
            if !dark {
                if from_me {
                    BubbleVisual {
                        bg: Color32::from_rgb(0xC9, 0x2A, 0x32),
                        text: Color32::WHITE,
                        meta: Color32::from_rgb(0xFF, 0xF0, 0xF0),
                        stroke: Stroke::new(1.25, Color32::from_rgb(0x2A, 0x18, 0x1A)),
                        show_tail: true,
                        corner_radius: 17,
                    }
                } else {
                    BubbleVisual {
                        bg: Color32::from_rgb(0xE8, 0xF5, 0xEB),
                        text: Color32::from_rgb(0x18, 0x30, 0x1F),
                        meta: Color32::from_rgb(0x36, 0x59, 0x40),
                        stroke: Stroke::new(1.1, Color32::from_rgb(0x7B, 0xB0, 0x88)),
                        show_tail: true,
                        corner_radius: 17,
                    }
                }
            } else if from_me {
                BubbleVisual {
                    bg: Color32::from_rgb(0xB8, 0x25, 0x2D),
                    text: Color32::WHITE,
                    meta: Color32::from_rgb(0xFF, 0xEC, 0xED),
                    stroke: Stroke::new(1.25, Color32::from_rgb(0x3C, 0x1D, 0x20)),
                    show_tail: true,
                    corner_radius: 17,
                }
            } else {
                BubbleVisual {
                    bg: Color32::from_rgb(0x1D, 0x2E, 0x22),
                    text: Color32::from_rgb(0xE8, 0xF6, 0xEC),
                    meta: Color32::from_rgb(0xA8, 0xCC, 0xB2),
                    stroke: Stroke::new(1.1, Color32::from_rgb(0x4A, 0x78, 0x57)),
                    show_tail: true,
                    corner_radius: 17,
                }
            }
        }
        BubbleStyle::SketchNote => {
            if !dark {
                if from_me {
                    BubbleVisual {
                        bg: Color32::from_rgb(0xDB, 0xF1, 0xFF),
                        text: Color32::from_rgb(0x12, 0x26, 0x36),
                        meta: Color32::from_rgb(0x38, 0x57, 0x6E),
                        stroke: Stroke::new(1.2, Color32::from_rgb(0x2B, 0x5C, 0x7E)),
                        show_tail: true,
                        corner_radius: 14,
                    }
                } else {
                    BubbleVisual {
                        bg: Color32::from_rgb(0xFF, 0xF5, 0xD6),
                        text: Color32::from_rgb(0x2C, 0x24, 0x12),
                        meta: Color32::from_rgb(0x5E, 0x50, 0x30),
                        stroke: Stroke::new(1.1, Color32::from_rgb(0x9E, 0x84, 0x42)),
                        show_tail: true,
                        corner_radius: 14,
                    }
                }
            } else if from_me {
                BubbleVisual {
                    bg: Color32::from_rgb(0x1B, 0x33, 0x44),
                    text: Color32::from_rgb(0xE8, 0xF6, 0xFF),
                    meta: Color32::from_rgb(0xA2, 0xC7, 0xDF),
                    stroke: Stroke::new(1.15, Color32::from_rgb(0x69, 0xA9, 0xD1)),
                    show_tail: true,
                    corner_radius: 14,
                }
            } else {
                BubbleVisual {
                    bg: Color32::from_rgb(0x33, 0x2C, 0x1D),
                    text: Color32::from_rgb(0xFF, 0xF3, 0xD6),
                    meta: Color32::from_rgb(0xCB, 0xB9, 0x91),
                    stroke: Stroke::new(1.1, Color32::from_rgb(0xA6, 0x92, 0x5C)),
                    show_tail: true,
                    corner_radius: 14,
                }
            }
        }
        BubbleStyle::Blossom => {
            if !dark {
                if from_me {
                    BubbleVisual {
                        bg: Color32::from_rgb(0xFF, 0xDC, 0xE8),
                        text: Color32::from_rgb(0x3B, 0x15, 0x26),
                        meta: Color32::from_rgb(0x6B, 0x36, 0x4E),
                        stroke: Stroke::new(1.15, Color32::from_rgb(0xD9, 0x8A, 0xA7)),
                        show_tail: true,
                        corner_radius: 18,
                    }
                } else {
                    BubbleVisual {
                        bg: Color32::from_rgb(0xEE, 0xE8, 0xFA),
                        text: Color32::from_rgb(0x27, 0x1C, 0x3B),
                        meta: Color32::from_rgb(0x52, 0x43, 0x6E),
                        stroke: Stroke::new(1.1, Color32::from_rgb(0xB5, 0xA3, 0xDB)),
                        show_tail: true,
                        corner_radius: 18,
                    }
                }
            } else if from_me {
                BubbleVisual {
                    bg: Color32::from_rgb(0x4A, 0x23, 0x34),
                    text: Color32::from_rgb(0xFF, 0xEA, 0xF1),
                    meta: Color32::from_rgb(0xDB, 0xAE, 0xC0),
                    stroke: Stroke::new(1.15, Color32::from_rgb(0xC2, 0x76, 0x94)),
                    show_tail: true,
                    corner_radius: 18,
                }
            } else {
                BubbleVisual {
                    bg: Color32::from_rgb(0x2B, 0x24, 0x3B),
                    text: Color32::from_rgb(0xF0, 0xEB, 0xFA),
                    meta: Color32::from_rgb(0xB8, 0xAC, 0xDB),
                    stroke: Stroke::new(1.1, Color32::from_rgb(0x7D, 0x6B, 0xA6)),
                    show_tail: true,
                    corner_radius: 18,
                }
            }
        }
    }
}

fn paint_kawaii_daisy(
    painter: &Painter,
    center: Pos2,
    radius: f32,
    petal_col: Color32,
    center_col: Color32,
    outline_col: Color32,
    rot: f32,
) {
    let petal_r = radius * 0.44;
    let orbit = radius * 0.62;
    for i in 0..5usize {
        let a = (i as f32) * std::f32::consts::TAU / 5.0 + rot;
        let p = pos2(center.x + a.cos() * orbit, center.y + a.sin() * orbit);
        painter.circle_filled(p, petal_r, petal_col);
        painter.circle_stroke(p, petal_r, Stroke::new(0.55, outline_col));
    }
    painter.circle_filled(center, radius * 0.36, center_col);
    painter.circle_filled(
        pos2(center.x - radius * 0.11, center.y - radius * 0.11),
        (radius * 0.10).max(0.5),
        Color32::from_rgba_unmultiplied(255, 255, 255, 210),
    );
}

fn paint_cute_ladybug(painter: &Painter, shell_c: Pos2, scale: f32, angle_rad: f32) {
    let beetle_ink = Color32::from_rgb(0x20, 0x10, 0x14);
    let shell_red = Color32::from_rgb(0xF5, 0x33, 0x3E);
    let blush = Color32::from_rgb(0xFF, 0x8F, 0xA3);
    let shell_r = 7.6 * scale;
    let (sin_a, cos_a) = angle_rad.sin_cos();
    let pt = |dx: f32, dy: f32| -> Pos2 {
        pos2(
            shell_c.x + (dx * cos_a - dy * sin_a) * scale,
            shell_c.y + (dx * sin_a + dy * cos_a) * scale,
        )
    };

    // 6 crisp angled ladybug legs (3 left, 3 right)
    for side in [-1.0_f32, 1.0_f32] {
        for &dy in &[-2.5_f32, 0.7, 3.8] {
            painter.add(PathShape::line(
                vec![
                    pt(side * 7.0, dy),
                    pt(side * 9.1, dy - 0.7),
                    pt(side * 10.3, dy + 1.2),
                ],
                Stroke::new(1.05 * scale, beetle_ink),
            ));
        }
    }

    // Rounded dark head hood + graceful curved bobble antennae + kawaii eyes
    let head_y = -6.4_f32;
    for side in [-1.0_f32, 1.0_f32] {
        let a0 = pt(side * 1.2, head_y - 2.6);
        let a1 = pt(side * 2.5, head_y - 4.3);
        let a2 = pt(side * 3.8, head_y - 5.0);
        painter.add(PathShape::line(
            vec![a0, a1, a2],
            Stroke::new(0.95 * scale, beetle_ink),
        ));
        painter.circle_filled(a2, 1.0 * scale, beetle_ink);
    }
    painter.circle_filled(pt(0.0, head_y), 3.8 * scale, beetle_ink);
    for side in [-1.0_f32, 1.0_f32] {
        painter.circle_filled(pt(side * 1.45, head_y - 0.6), 1.1 * scale, Color32::WHITE);
        painter.circle_filled(pt(side * 1.45, head_y - 0.5), 0.52 * scale, beetle_ink);
        painter.circle_filled(pt(side * 2.4, head_y + 0.7), 0.75 * scale, blush);
    }

    // Plump glossy red shell overlapping the lower base of head & legs
    painter.circle_filled(shell_c, shell_r, shell_red);
    painter.circle_stroke(shell_c, shell_r, Stroke::new(1.25 * scale, beetle_ink));

    // Pronotum V-collar, vertical wing split, bottom wing V-notch & 4 clean spots
    painter.add(PathShape::line(
        vec![pt(-3.6, -5.6), pt(0.0, -4.3), pt(3.6, -5.6)],
        Stroke::new(1.1 * scale, beetle_ink),
    ));
    painter.line_segment(
        [pt(0.0, -4.3), pt(0.0, 7.0)],
        Stroke::new(1.15 * scale, beetle_ink),
    );
    painter.add(PathShape::line(
        vec![pt(-1.4, 7.4), pt(0.0, 6.1), pt(1.4, 7.4)],
        Stroke::new(1.0 * scale, beetle_ink),
    ));
    for side in [-1.0_f32, 1.0_f32] {
        painter.circle_filled(pt(side * 3.5, -1.4), 1.65 * scale, beetle_ink);
        painter.circle_filled(pt(side * 2.8, 3.2), 1.35 * scale, beetle_ink);
    }

    // Glossy white candy shine on upper-left wing
    painter.circle_filled(
        pt(-4.3, -3.9),
        1.2 * scale,
        Color32::from_rgba_unmultiplied(255, 255, 255, 205),
    );
    painter.circle_filled(
        pt(-2.9, -4.7),
        0.65 * scale,
        Color32::from_rgba_unmultiplied(255, 255, 255, 185),
    );
}

fn paint_cat_paw(painter: &Painter, center: Pos2, scale: f32, fill: Color32, outline: Color32) {
    let main_r = 2.55 * scale;
    painter.circle_filled(pos2(center.x, center.y + 0.9 * scale), main_r, fill);
    painter.circle_stroke(
        pos2(center.x, center.y + 0.9 * scale),
        main_r,
        Stroke::new(0.75 * scale, outline),
    );
    for (dx, dy, r) in [
        (-2.5 * scale, -1.9 * scale, 1.08 * scale),
        (0.0, -2.75 * scale, 1.15 * scale),
        (2.5 * scale, -1.9 * scale, 1.08 * scale),
    ] {
        let tc = pos2(center.x + dx, center.y + dy);
        painter.circle_filled(tc, r, fill);
        painter.circle_stroke(tc, r, Stroke::new(0.65 * scale, outline));
    }
}

fn paint_yarn_ball(
    painter: &Painter,
    center: Pos2,
    radius: f32,
    base_col: Color32,
    line_col: Color32,
    tail_dir: f32,
) {
    painter.circle_filled(center, radius, base_col);
    painter.circle_stroke(center, radius, Stroke::new(0.95, line_col));
    painter.add(PathShape::line(
        vec![
            pos2(center.x - radius * 0.72, center.y - radius * 0.28),
            pos2(center.x - radius * 0.1, center.y - radius * 0.62),
            pos2(center.x + radius * 0.72, center.y - radius * 0.15),
        ],
        Stroke::new(0.8, line_col.gamma_multiply(0.85)),
    ));
    painter.add(PathShape::line(
        vec![
            pos2(center.x - radius * 0.68, center.y + radius * 0.25),
            pos2(center.x + radius * 0.05, center.y - radius * 0.08),
            pos2(center.x + radius * 0.68, center.y + radius * 0.35),
        ],
        Stroke::new(0.8, line_col.gamma_multiply(0.85)),
    ));
    painter.add(PathShape::line(
        vec![
            pos2(center.x - radius * 0.35, center.y + radius * 0.68),
            pos2(center.x + radius * 0.35, center.y + radius * 0.65),
        ],
        Stroke::new(0.75, line_col.gamma_multiply(0.75)),
    ));
    // Trailing loose yarn strand
    painter.add(PathShape::line(
        vec![
            pos2(center.x + tail_dir * radius * 0.85, center.y + radius * 0.55),
            pos2(center.x + tail_dir * (radius + 3.2), center.y + radius * 0.95),
            pos2(center.x + tail_dir * (radius + 6.4), center.y + radius * 0.45),
        ],
        Stroke::new(0.9, base_col),
    ));
}

fn paint_mini_bone(
    painter: &Painter,
    center: Pos2,
    scale: f32,
    angle_rad: f32,
    fill: Color32,
    outline: Color32,
) {
    let (sin_a, cos_a) = angle_rad.sin_cos();
    let pt = |dx: f32, dy: f32| -> Pos2 {
        pos2(
            center.x + (dx * cos_a - dy * sin_a) * scale,
            center.y + (dx * sin_a + dy * cos_a) * scale,
        )
    };
    painter.line_segment(
        [pt(-3.6, 0.0), pt(3.6, 0.0)],
        Stroke::new(3.0 * scale, outline),
    );
    painter.line_segment(
        [pt(-3.6, 0.0), pt(3.6, 0.0)],
        Stroke::new(1.9 * scale, fill),
    );
    for &(kx, ky) in &[(-4.2, -1.2), (-4.2, 1.2), (4.2, -1.2), (4.2, 1.2)] {
        let p = pt(kx, ky);
        painter.circle_filled(p, 1.55 * scale, fill);
        painter.circle_stroke(p, 1.55 * scale, Stroke::new(0.75 * scale, outline));
    }
    // Repaint inner bone bar clean over inner joint strokes
    painter.line_segment(
        [pt(-3.3, 0.0), pt(3.3, 0.0)],
        Stroke::new(1.8 * scale, fill),
    );
}

fn paint_four_point_star(painter: &Painter, center: Pos2, radius: f32, fill: Color32) {
    let w = radius * 0.28;
    let v_diamond = vec![
        pos2(center.x, center.y - radius),
        pos2(center.x + w, center.y),
        pos2(center.x, center.y + radius),
        pos2(center.x - w, center.y),
    ];
    let h_diamond = vec![
        pos2(center.x - radius, center.y),
        pos2(center.x, center.y - w),
        pos2(center.x + radius, center.y),
        pos2(center.x, center.y + w),
    ];
    painter.add(PathShape::convex_polygon(v_diamond, fill, Stroke::NONE));
    painter.add(PathShape::convex_polygon(h_diamond, fill, Stroke::NONE));
}

/// Paints crisp vector character & accent ornaments on custom bubbles without hurting readability.
pub fn paint_bubble_decorations(
    painter: &Painter,
    rect: Rect,
    style: BubbleStyle,
    pal: &WaPalette,
    from_me: bool,
    show_character: bool,
) {
    if style == BubbleStyle::Default || rect.width() < 24.0 || rect.height() < 16.0 {
        return;
    }
    let dark = pal.bg_surface.r() < 128;
    match style {
        BubbleStyle::Default => {}
        BubbleStyle::CharcoalCat => {
            let ink = if dark {
                Color32::from_rgb(0xEF, 0xEC, 0xE4)
            } else {
                Color32::from_rgb(0x1E, 0x1B, 0x18)
            };
            let paw_fill = if dark {
                Color32::from_rgb(0xE8, 0xB8, 0xA8)
            } else {
                Color32::from_rgb(0x2F, 0x2A, 0x25)
            };
            let yarn_col = if dark {
                Color32::from_rgb(0xF2, 0x9C, 0x8B)
            } else {
                Color32::from_rgb(0xE0, 0x6D, 0x58)
            };
            let gold_spark = if dark {
                Color32::from_rgb(0xF5, 0xCA, 0x6A)
            } else {
                Color32::from_rgb(0xDF, 0x9D, 0x28)
            };
            let outline = if dark {
                Color32::from_rgb(0x18, 0x16, 0x14)
            } else {
                Color32::from_rgb(0xFF, 0xFA, 0xF2)
            };
            let inward = if from_me { 1.0_f32 } else { -1.0_f32 };
            let opp_inward = -inward;

            // 1. Bottom outer corner (opposite speech tail): curled charcoal tail + yarn ball + paw steps
            let corner_x = if from_me {
                rect.left() + 8.0
            } else {
                rect.right() - 8.0
            };
            let corner_y = rect.bottom() - 2.0;
            let tail_pts = vec![
                pos2(corner_x - inward * 1.5, corner_y),
                pos2(corner_x - inward * 6.5, corner_y + 1.4),
                pos2(corner_x - inward * 9.5, corner_y - 2.6),
                pos2(corner_x - inward * 7.5, corner_y - 6.8),
            ];
            painter.add(PathShape::line(tail_pts, Stroke::new(2.7, ink)));

            let yarn_r = if rect.height() < 30.0 { 3.7 } else { 4.5 };
            paint_yarn_ball(
                painter,
                pos2(corner_x + inward * 6.0, corner_y + 0.5),
                yarn_r,
                yarn_col,
                ink,
                inward,
            );
            paint_cat_paw(
                painter,
                pos2(corner_x + inward * 18.0, corner_y - 0.5),
                if rect.height() < 30.0 { 0.68 } else { 0.80 },
                paw_fill,
                outline,
            );
            if rect.width() >= 72.0 {
                paint_cat_paw(
                    painter,
                    pos2(corner_x + inward * 30.0, corner_y + 0.4),
                    0.62,
                    paw_fill.gamma_multiply(0.85),
                    outline,
                );
            }

            // 2. Opposite upper corner (top-right on outgoing, top-left on incoming): kitty paw charm + gold star
            let opp_x = if from_me {
                (rect.right() - 11.0).max(rect.center().x + 6.0)
            } else {
                (rect.left() + 11.0).min(rect.center().x - 6.0)
            };
            let opp_y = (rect.top() + 5.6).min(rect.center().y);
            paint_cat_paw(painter, pos2(opp_x, opp_y), 0.78, paw_fill, outline);
            if rect.width() >= 66.0 {
                paint_four_point_star(
                    painter,
                    pos2(opp_x + opp_inward * 9.0, rect.top() + 4.4),
                    3.0,
                    gold_spark,
                );
                painter.circle_filled(
                    pos2(opp_x + opp_inward * 14.2, rect.top() + 3.8),
                    1.1,
                    yarn_col,
                );
            }

            if show_character {
                // 3. Outer vertical shoulder: authentic GuardPeek charcoal cat sprite + gripping paws
                let sprite_size = if rect.height() < 30.0 { 21.0 } else { 26.0 };
                let cx = if from_me {
                    rect.left() - 2.0
                } else {
                    rect.right() + 2.0
                };
                let cy = (rect.top() + sprite_size * 0.52)
                    .min((rect.bottom() - sprite_size * 0.35).max(rect.top() + sprite_size * 0.50))
                    .max(rect.top() + sprite_size * 0.50);
                crate::ui::mascot::paint_bubble_cat_peek(painter, pos2(cx, cy), sprite_size, dark);
                // Tiny paws gripping the outer bubble edge right under chin
                for dy_off in [-3.5_f32, 3.5] {
                    let grip = pos2(cx + inward * 3.4, cy + sprite_size * 0.34 + dy_off * 0.15);
                    painter.circle_filled(grip, 1.55, ink);
                    painter.circle_stroke(grip, 1.55, Stroke::new(0.65, outline));
                }
            }
        }
        BubbleStyle::BoneSkull => {
            let bone = Color32::from_rgb(0xF7, 0xF3, 0xE8);
            let ink = Color32::from_rgb(0x18, 0x19, 0x1D);
            let outline = if dark {
                ink
            } else {
                Color32::from_rgb(0x28, 0x2A, 0x30)
            };
            let spark = if dark {
                Color32::from_rgb(0xE8, 0xE2, 0xD2)
            } else {
                Color32::from_rgb(0x64, 0x66, 0x70)
            };
            let ember = Color32::from_rgb(0xD9, 0x4E, 0x52);
            let inward = if from_me { 1.0_f32 } else { -1.0_f32 };
            let opp_inward = -inward;

            // 1. Bottom outer corner: crossed mini bones + 4-point editorial star + ember bead trail
            let corner_x = if from_me {
                rect.left() + 10.0
            } else {
                rect.right() - 10.0
            };
            let corner_y = rect.bottom() - 2.0;
            let bone_scale = if rect.height() < 30.0 { 0.68 } else { 0.80 };
            paint_mini_bone(painter, pos2(corner_x + inward * 3.0, corner_y), bone_scale, 0.50, bone, outline);
            paint_mini_bone(painter, pos2(corner_x + inward * 3.0, corner_y), bone_scale, -0.50, bone, outline);
            paint_four_point_star(
                painter,
                pos2(corner_x + inward * 15.5, corner_y - 0.5),
                3.4,
                if from_me && !dark { bone } else { spark },
            );
            if rect.width() >= 70.0 {
                for (step, r, col) in [
                    (22.0_f32, 1.45_f32, ember),
                    (27.0, 1.15, bone),
                    (31.5, 0.9, spark.gamma_multiply(0.8)),
                ] {
                    painter.circle_filled(pos2(corner_x + inward * step, corner_y + 0.5), r, col);
                }
            }

            // 2. Opposite upper corner (top-right on outgoing, top-left on incoming): mini bone charm + editorial stars
            let opp_x = if from_me {
                (rect.right() - 12.0).max(rect.center().x + 6.0)
            } else {
                (rect.left() + 12.0).min(rect.center().x - 6.0)
            };
            let opp_y = (rect.top() + 5.6).min(rect.center().y);
            paint_mini_bone(
                painter,
                pos2(opp_x, opp_y),
                0.70,
                opp_inward * 0.36,
                bone,
                outline,
            );
            if rect.width() >= 68.0 {
                let star_col = if from_me && !dark { bone } else { spark };
                paint_four_point_star(
                    painter,
                    pos2(opp_x + opp_inward * 10.2, rect.top() + 4.8),
                    3.2,
                    star_col,
                );
                paint_four_point_star(
                    painter,
                    pos2(opp_x + opp_inward * 15.8, rect.top() + 4.0),
                    2.0,
                    ember,
                );
            }

            if show_character {
                // 3. Outer vertical shoulder: Cinder authentic GuardPeek skull + angled bone behind shoulder
                let sprite_size = if rect.height() < 30.0 { 21.0 } else { 26.0 };
                let cx = if from_me {
                    rect.left() - 2.0
                } else {
                    rect.right() + 2.0
                };
                let cy = (rect.top() + sprite_size * 0.52)
                    .min((rect.bottom() - sprite_size * 0.35).max(rect.top() + sprite_size * 0.50))
                    .max(rect.top() + sprite_size * 0.50);
                paint_mini_bone(
                    painter,
                    pos2(cx + inward * 2.5, cy + 4.5),
                    0.74,
                    inward * 0.65,
                    bone,
                    outline,
                );
                crate::ui::mascot::paint_bubble_skull_peek(
                    painter,
                    pos2(cx, cy),
                    sprite_size,
                    dark,
                );
            }
        }
        BubbleStyle::Ladybug => {
            let sprout = if dark {
                Color32::from_rgb(0x74, 0xC9, 0x89)
            } else {
                Color32::from_rgb(0x4E, 0xB3, 0x67)
            };
            let sprout_dark = if dark {
                Color32::from_rgb(0x36, 0x6E, 0x45)
            } else {
                Color32::from_rgb(0x2B, 0x6E, 0x3C)
            };
            let daisy_white = Color32::from_rgb(0xFF, 0xFA, 0xF4);
            let daisy_pink = Color32::from_rgb(0xFF, 0xD2, 0xE0);
            let daisy_cream = Color32::from_rgb(0xFF, 0xF1, 0xC6);
            let daisy_center = Color32::from_rgb(0xFA, 0xC6, 0x48);
            let outline = sprout_dark.gamma_multiply(0.55);
            let inward = if from_me { 1.0_f32 } else { -1.0_f32 };

            // Delicate low-profile floral trim on top outer corner (stays strictly <= rect.top())
            let top_trim = if from_me {
                pos2((rect.left() + 14.0).min(rect.center().x), rect.top() + 3.4)
            } else {
                pos2((rect.right() - 14.0).max(rect.center().x), rect.top() + 3.4)
            };
            painter.circle_filled(pos2(top_trim.x - inward * 4.0, top_trim.y + 0.5), 1.9, sprout);
            painter.circle_stroke(
                pos2(top_trim.x - inward * 4.0, top_trim.y + 0.5),
                1.9,
                Stroke::new(0.55, sprout_dark),
            );
            painter.circle_filled(pos2(top_trim.x + inward * 3.8, top_trim.y + 0.4), 1.7, sprout);
            paint_kawaii_daisy(painter, top_trim, 2.3, daisy_white, daisy_center, outline, 0.25);
            if rect.width() >= 76.0 {
                paint_kawaii_daisy(
                    painter,
                    pos2(top_trim.x + inward * 8.2, rect.top() + 3.2),
                    1.9,
                    daisy_pink,
                    daisy_center,
                    outline,
                    -0.1,
                );
            }

            // Opposite upper corner (top-right on outgoing bubbles, top-left on incoming bubbles):
            // balanced blooming daisy sprig + leaves (kept at min_y >= rect.top() + 0.5)
            let opp_x = if from_me {
                (rect.right() - 10.0).max(rect.center().x + 6.0)
            } else {
                (rect.left() + 10.0).min(rect.center().x - 6.0)
            };
            let opp_inward = -inward;
            for (lx, ly, lr) in [
                (opp_x - opp_inward * 2.4, rect.top() + 4.8, 2.0_f32),
                (opp_x + opp_inward * 3.8, rect.top() + 3.9, 1.9_f32),
            ] {
                painter.circle_filled(pos2(lx, ly), lr, sprout);
                painter.circle_stroke(pos2(lx, ly), lr, Stroke::new(0.55, sprout_dark));
            }
            paint_kawaii_daisy(
                painter,
                pos2(opp_x, rect.top() + 4.6),
                3.3,
                daisy_white,
                daisy_center,
                outline,
                0.2,
            );
            if rect.height() >= 28.0 {
                paint_kawaii_daisy(
                    painter,
                    pos2(opp_x - opp_inward * 3.2, rect.top() + 10.0),
                    2.5,
                    daisy_pink,
                    daisy_center,
                    outline,
                    -0.3,
                );
            }
            if rect.width() >= 76.0 {
                paint_kawaii_daisy(
                    painter,
                    pos2(opp_x + opp_inward * 7.8, rect.top() + 3.6),
                    2.1,
                    daisy_cream,
                    daisy_center,
                    outline,
                    0.45,
                );
            }

            // Bottom outer corner: lush multi-flower daisy & blossom bouquet
            let corner_x = if from_me {
                rect.left() + 10.0
            } else {
                rect.right() - 10.0
            };
            let corner_y = rect.bottom() - 2.0;

            for (lx, ly, lr) in [
                (corner_x - inward * 5.2, corner_y - 1.2, 2.7_f32),
                (corner_x + inward * 4.4, corner_y - 2.2, 2.5_f32),
                (corner_x - inward * 2.2, corner_y + 2.0, 2.3_f32),
            ] {
                painter.circle_filled(pos2(lx, ly), lr, sprout);
                painter.circle_stroke(pos2(lx, ly), lr, Stroke::new(0.65, sprout_dark));
            }
            if rect.width() >= 54.0 {
                let leaf_r = pos2(corner_x + inward * 12.8, corner_y - 1.2);
                painter.circle_filled(leaf_r, 2.3, sprout);
                painter.circle_stroke(leaf_r, 2.3, Stroke::new(0.65, sprout_dark));
            }

            paint_kawaii_daisy(
                painter,
                pos2(corner_x, corner_y),
                4.6,
                daisy_white,
                daisy_center,
                outline,
                -0.25,
            );
            if rect.height() >= 26.0 {
                let f2 = pos2(corner_x - inward * 5.0, corner_y - 6.8);
                painter.circle_filled(pos2(f2.x - inward * 2.2, f2.y - 1.8), 1.9, sprout);
                paint_kawaii_daisy(painter, f2, 3.5, daisy_pink, daisy_center, outline, 0.35);
            }
            if rect.width() >= 54.0 {
                let f3 = pos2(corner_x + inward * 9.5, corner_y + 0.6);
                paint_kawaii_daisy(painter, f3, 3.9, daisy_cream, daisy_center, outline, 0.15);
            }
            if show_character && rect.width() >= 84.0 {
                let f4 = pos2(corner_x + inward * 18.0, corner_y + 1.0);
                painter.circle_filled(pos2(f4.x + inward * 2.6, f4.y - 0.8), 1.8, sprout);
                paint_kawaii_daisy(painter, f4, 3.1, daisy_pink, daisy_center, outline, 0.52);
            }
            if show_character && rect.height() >= 38.0 {
                let f5 = pos2(corner_x - inward * 6.4, corner_y - 13.0);
                paint_kawaii_daisy(painter, f5, 2.7, daisy_white, daisy_center, outline, -0.1);
            }

            if show_character {
                // Cute ladybugs along the outer vertical side edge & bottom floral garden (never above `rect.top()`):
                let scale = if rect.height() < 30.0 { 0.68 } else { 0.84 };
                let side_x = if from_me {
                    rect.left() - 1.5
                } else {
                    rect.right() + 1.5
                };
                // Hero ladybug perched sideways on the outer shoulder, facing inward/downward
                let hero_y = (rect.top() + 12.0 * scale)
                    .max(rect.top() + 11.2 * scale)
                    .min((rect.bottom() - 5.0).max(rect.top() + 11.2 * scale));
                let hero_angle = if from_me {
                    std::f32::consts::FRAC_PI_2 + 0.16
                } else {
                    -std::f32::consts::FRAC_PI_2 - 0.16
                };

                // Fresh green leaf peeking behind hero ladybug along the outer edge
                let leaf_c = pos2(side_x + inward * 2.5 * scale, hero_y + 4.5 * scale);
                painter.circle_filled(leaf_c, 3.0 * scale, sprout);
                painter.circle_stroke(leaf_c, 3.0 * scale, Stroke::new(0.75 * scale, sprout_dark));

                paint_cute_ladybug(painter, pos2(side_x, hero_y), scale, hero_angle);

                // Dotted flight trail sweeping softly along the lower-outer garden edge
                if rect.width() >= 68.0 {
                    let trail_col = if from_me {
                        Color32::from_rgba_unmultiplied(255, 224, 226, 175)
                    } else {
                        sprout_dark.gamma_multiply(0.75)
                    };
                    let trail_start = corner_x + inward * 24.0;
                    for step in 1..=4usize {
                        let t = step as f32;
                        let tx = trail_start + inward * (t * 4.5);
                        let ty = rect.bottom() + (1.4 * (t * 0.8).sin()).max(0.0);
                        painter.circle_filled(
                            pos2(tx, ty),
                            (1.25 - t * 0.14).max(0.65),
                            trail_col,
                        );
                    }
                }

                // Ladybug 2: Companion buddy nestled in the bottom-outer garden beside the daisies
                let garden_x = if rect.width() >= 90.0 {
                    corner_x + inward * 25.0
                } else {
                    corner_x + inward * 12.0
                };
                let garden_y = (rect.bottom() - 0.5).max(rect.top() + 12.0 * scale);
                paint_cute_ladybug(
                    painter,
                    pos2(garden_x, garden_y),
                    0.56 * scale,
                    hero_angle * 0.72,
                );

                // Ladybug 3: Tiny crawling friend higher along outer garden / lower-side corner on wider bubbles
                if rect.width() >= 84.0 {
                    let third_x = if from_me {
                        rect.left() + 4.0 * scale
                    } else {
                        rect.right() - 4.0 * scale
                    };
                    let third_y = (rect.bottom() - 10.5 * scale).max(rect.top() + 13.0 * scale);
                    paint_cute_ladybug(painter, pos2(third_x, third_y), 0.52 * scale, -hero_angle * 0.35);
                }
            }
        }
        BubbleStyle::SketchNote => {
            let pen = if dark {
                if from_me {
                    Color32::from_rgb(0x8B, 0xC6, 0xEB)
                } else {
                    Color32::from_rgb(0xD6, 0xBE, 0x7A)
                }
            } else if from_me {
                Color32::from_rgb(0x2B, 0x5C, 0x7E)
            } else {
                Color32::from_rgb(0x8C, 0x73, 0x35)
            };
            // Offset secondary sketch stroke for hand-drawn notebook look
            let sketch_rect = Rect::from_min_max(
                pos2(rect.left() + 1.5, rect.top() + 1.5),
                pos2(rect.right() + 1.5, rect.bottom() + 1.5),
            );
            painter.rect_stroke(
                sketch_rect,
                CornerRadius::same(14),
                Stroke::new(0.85, pen.gamma_multiply(0.55)),
                egui::StrokeKind::Outside,
            );
            // Tiny opposite-corner doodle sparkle
            let st = if from_me {
                pos2(rect.left() + 10.0, rect.bottom() - 4.0)
            } else {
                pos2(rect.right() - 10.0, rect.bottom() - 4.0)
            };
            painter.line_segment(
                [pos2(st.x - 3.0, st.y), pos2(st.x + 3.0, st.y)],
                Stroke::new(1.0, pen.gamma_multiply(0.75)),
            );
            painter.line_segment(
                [pos2(st.x, st.y - 3.0), pos2(st.x, st.y + 3.0)],
                Stroke::new(1.0, pen.gamma_multiply(0.75)),
            );
            if show_character {
                let dpos = if from_me {
                    pos2(rect.left() - 0.5, (rect.top() + 8.5).min(rect.center().y))
                } else {
                    pos2(rect.right() + 0.5, (rect.top() + 8.5).min(rect.center().y))
                };
                painter.circle_stroke(dpos, 3.6, Stroke::new(1.15, pen));
                painter.circle_stroke(pos2(dpos.x + 3.6, dpos.y + 0.8), 2.4, Stroke::new(1.1, pen));
            }
        }
        BubbleStyle::Blossom => {
            let petal = if dark {
                Color32::from_rgb(0xF5, 0x9E, 0xBC)
            } else {
                Color32::from_rgb(0xFF, 0x9C, 0xBE)
            };
            let leaf = if dark {
                Color32::from_rgb(0x6E, 0xBA, 0x85)
            } else {
                Color32::from_rgb(0x4E, 0x9C, 0x67)
            };
            let center_gold = Color32::from_rgb(0xFA, 0xC8, 0x46);

            // Drifting mini petal on opposite bottom edge
            let drift = if from_me {
                pos2(rect.left() + 20.0, rect.bottom() - 5.5)
            } else {
                pos2(rect.right() - 20.0, rect.bottom() - 5.5)
            };
            painter.circle_filled(drift, 1.7, petal.gamma_multiply(0.75));

            if show_character {
                // Perched on outer vertical shoulder so top petal stays >= `rect.top()`
                let fc = if from_me {
                    pos2(rect.left() + 0.5, (rect.top() + 8.5).min(rect.center().y))
                } else {
                    pos2(rect.right() - 0.5, (rect.top() + 8.5).min(rect.center().y))
                };
                // 2 tiny sage leaves peeking behind blossom
                painter.circle_filled(pos2(fc.x - 5.5, fc.y + 1.5), 2.1, leaf);
                painter.circle_filled(pos2(fc.x + 5.5, fc.y + 1.5), 2.1, leaf);
                for idx in 0..5usize {
                    let ang = (idx as f32) * std::f32::consts::TAU / 5.0 - 0.3;
                    let p = pos2(fc.x + ang.cos() * 4.0, fc.y + ang.sin() * 4.0);
                    painter.circle_filled(p, 2.5, petal);
                }
                painter.circle_filled(fc, 1.9, center_gold);

                // Companion mini blossom at bottom outer corner
                let fc2 = if from_me {
                    pos2(rect.left() + 10.0, rect.bottom() - 2.0)
                } else {
                    pos2(rect.right() - 10.0, rect.bottom() - 2.0)
                };
                for idx in 0..5usize {
                    let ang = (idx as f32) * std::f32::consts::TAU / 5.0;
                    let p = pos2(fc2.x + ang.cos() * 2.8, fc2.y + ang.sin() * 2.8);
                    painter.circle_filled(p, 1.9, petal);
                }
                painter.circle_filled(fc2, 1.4, center_gold);
            }
        }
    }
}

/// Renders a miniature centered bubble thumbnail for the Settings style grid.
pub fn paint_bubble_style_thumbnail(
    painter: &Painter,
    slot_rect: Rect,
    style: BubbleStyle,
    pal: &WaPalette,
) {
    let vis = resolve_bubble_visual(style, pal, true);
    let b_w = (slot_rect.width() - 24.0).clamp(44.0, 74.0);
    let b_h = 26.0;
    let b_rect = Rect::from_center_size(
        pos2(slot_rect.center().x + 4.0, slot_rect.center().y + 1.0),
        Vec2::new(b_w, b_h),
    );
    painter.rect_filled(b_rect, CornerRadius::same(vis.corner_radius.min(13)), vis.bg);
    if vis.stroke != Stroke::NONE {
        painter.rect_stroke(
            b_rect,
            CornerRadius::same(vis.corner_radius.min(13)),
            vis.stroke,
            egui::StrokeKind::Inside,
        );
    }
    if vis.show_tail {
        crate::ui::icons::paint_bubble_tail_with_stroke(painter, b_rect, true, vis.bg, vis.stroke);
    }
    // Two mini preview text bars inside thumbnail
    let bar_col = vis.text.gamma_multiply(0.55);
    painter.rect_filled(
        Rect::from_min_size(pos2(b_rect.left() + 9.0, b_rect.top() + 8.0), Vec2::new((b_w - 22.0).max(18.0), 3.0)),
        CornerRadius::same(2),
        bar_col,
    );
    painter.rect_filled(
        Rect::from_min_size(pos2(b_rect.left() + 9.0, b_rect.top() + 14.5), Vec2::new(((b_w - 22.0) * 0.62).max(12.0), 3.0)),
        CornerRadius::same(2),
        bar_col.gamma_multiply(0.75),
    );
    paint_bubble_decorations(painter, b_rect, style, pal, true, true);
}

/// Computes balanced, collision-free rects for the live incoming+outgoing preview pair.
pub(crate) fn compute_preview_pair_rects(
    area_rect: Rect,
    in_text_w: f32,
    out_text_w: f32,
) -> (Rect, Rect) {
    let pad_x = 22.0;
    let mascot_top_pad = 10.0;
    let compact = area_rect.height() < 106.0;
    let bubble_h = if compact { 28.0 } else { 32.0 };
    let bubble_gap = if compact { 14.0 } else { 16.0 };
    let bottom_pad = 10.0;

    let max_bubble_w = (area_rect.width() - pad_x * 2.0).max(60.0);
    let min_bubble_w = 88.0_f32.min(max_bubble_w);
    let in_w = (in_text_w + 22.0).clamp(min_bubble_w, max_bubble_w);
    let out_w = (out_text_w + 22.0).clamp(min_bubble_w, max_bubble_w);

    let total_h = mascot_top_pad + bubble_h + bubble_gap + bubble_h + bottom_pad;
    let extra_y = ((area_rect.height() - total_h) * 0.5).max(0.0);
    let in_top = area_rect.top() + extra_y + mascot_top_pad;
    let out_top = in_top + bubble_h + bubble_gap;

    let in_rect = Rect::from_min_size(pos2(area_rect.left() + pad_x, in_top), Vec2::new(in_w, bubble_h));
    let out_rect = Rect::from_min_size(
        pos2(area_rect.right() - pad_x - out_w, out_top),
        Vec2::new(out_w, bubble_h),
    );
    (in_rect, out_rect)
}

/// Paints a small live incoming+outgoing sample bubble pair for Settings -> Appearance.
pub fn paint_bubble_style_preview_pair(
    painter: &Painter,
    area_rect: Rect,
    style: BubbleStyle,
    pal: &WaPalette,
) {
    let in_vis = resolve_bubble_visual(style, pal, false);
    let out_vis = resolve_bubble_visual(style, pal, true);
    let font = FontId::proportional(11.5);
    let in_msg = "Hey! Love this style";
    let out_msg = "Now every chat matches!";

    let in_text_w = painter
        .layout_no_wrap(in_msg.to_owned(), font.clone(), in_vis.text)
        .size()
        .x;
    let out_text_w = painter
        .layout_no_wrap(out_msg.to_owned(), font.clone(), out_vis.text)
        .size()
        .x;
    let (in_rect, out_rect) = compute_preview_pair_rects(area_rect, in_text_w, out_text_w);
    let clipped_painter = painter.with_clip_rect(area_rect);

    for (rect, vis, msg, from_me) in [
        (in_rect, in_vis, in_msg, false),
        (out_rect, out_vis, out_msg, true),
    ] {
        clipped_painter.rect_filled(rect, CornerRadius::same(vis.corner_radius.min(14)), vis.bg);
        if vis.stroke != Stroke::NONE {
            clipped_painter.rect_stroke(
                rect,
                CornerRadius::same(vis.corner_radius.min(14)),
                vis.stroke,
                egui::StrokeKind::Inside,
            );
        }
        if vis.show_tail {
            crate::ui::icons::paint_bubble_tail_with_stroke(
                &clipped_painter,
                rect,
                from_me,
                vis.bg,
                vis.stroke,
            );
        }
        let clipped = crate::ui::icons::truncate_to_width(
            &clipped_painter,
            msg,
            &font,
            (rect.width() - 20.0).max(40.0),
        );
        let g = clipped_painter.layout_no_wrap(clipped, font.clone(), vis.text);
        clipped_painter.galley(
            pos2(
                rect.center().x - g.size().x * 0.5,
                rect.center().y - g.size().y * 0.5,
            ),
            g,
            vis.text,
        );
        paint_bubble_decorations(&clipped_painter, rect, style, pal, from_me, true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prefs::ThemeStyle;

    fn contrast_ratio(a: Color32, b: Color32) -> f32 {
        let la = bubble_luminance(a);
        let lb = bubble_luminance(b);
        let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
        (hi + 0.05) / (lo + 0.05)
    }

    #[test]
    fn all_bubble_styles_pass_wcag_aa_contrast_in_light_and_dark() {
        for pal in [
            WaPalette::for_style(ThemeStyle::SkullIcon, false),
            WaPalette::for_style(ThemeStyle::SkullIcon, true),
            WaPalette::for_style(ThemeStyle::IMessage, false),
            WaPalette::for_style(ThemeStyle::IMessage, true),
        ] {
            for style in BubbleStyle::ALL {
                for from_me in [false, true] {
                    let vis = resolve_bubble_visual(style, &pal, from_me);
                    assert!(
                        vis.show_tail,
                        "{:?} (from_me={from_me}) must keep speech tail enabled",
                        style
                    );
                    let txt_c = contrast_ratio(vis.text, vis.bg);
                    assert!(
                        txt_c >= 4.5,
                        "{:?} (from_me={from_me}) text contrast {txt_c:.2} below 4.5",
                        style
                    );
                    let meta_c = contrast_ratio(vis.meta, vis.bg);
                    assert!(
                        meta_c >= 4.2,
                        "{:?} (from_me={from_me}) meta contrast {meta_c:.2} too low",
                        style
                    );
                }
            }
        }
    }

    #[test]
    fn custom_bubble_decorations_paint_vectors_for_mascots_and_ladybug() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(400.0, 400.0))),
                ..Default::default()
            },
            |ui| {
                for (i, style) in BubbleStyle::ALL.iter().enumerate() {
                    let slot = Rect::from_min_size(pos2(10.0, (i as f32) * 50.0 + 10.0), Vec2::new(100.0, 38.0));
                    paint_bubble_style_thumbnail(ui.painter(), slot, *style, &pal);
                }
            },
        );
        assert!(!out.shapes.is_empty());

        let bug_out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(260.0, 120.0))),
                ..Default::default()
            },
            |ui| {
                let b_in = Rect::from_min_size(pos2(20.0, 20.0), Vec2::new(140.0, 38.0));
                paint_bubble_decorations(ui.painter(), b_in, BubbleStyle::Ladybug, &pal, false, true);
            },
        );
        let shape_count: usize = bug_out
            .shapes
            .iter()
            .map(|c| match &c.shape {
                egui::epaint::Shape::Vec(v) => v.len(),
                _ => 1,
            })
            .sum();
        assert!(
            shape_count >= 20,
            "Ladybug decorations should render rich multi-part artwork (got {shape_count} shapes)"
        );
    }

    #[test]
    fn ladybug_bubble_has_clean_backdrop_and_rich_corner_ladybugs_and_flowers() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();

        let bug_out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(260.0, 120.0))),
                ..Default::default()
            },
            |ui| {
                let b_in = Rect::from_min_size(pos2(20.0, 20.0), Vec2::new(160.0, 42.0));
                paint_bubble_decorations(ui.painter(), b_in, BubbleStyle::Ladybug, &pal, false, true);
            },
        );
        let shape_count: usize = bug_out
            .shapes
            .iter()
            .map(|c| match &c.shape {
                egui::epaint::Shape::Vec(v) => v.len(),
                _ => 1,
            })
            .sum();
        assert!(
            shape_count >= 60,
            "Ladybug decorations should render 3 top ladybugs and a floral corner cluster (got {shape_count} shapes)"
        );

        let cat_out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(260.0, 120.0))),
                ..Default::default()
            },
            |ui| {
                let b_in = Rect::from_min_size(pos2(20.0, 20.0), Vec2::new(160.0, 42.0));
                paint_bubble_decorations(ui.painter(), b_in, BubbleStyle::CharcoalCat, &pal, false, true);
            },
        );
        let mut cat_mesh = false;
        let mut cat_pupil_poly = false;
        let mut cat_shapes = 0usize;
        for c in &cat_out.shapes {
            fn scan_cat(s: &egui::epaint::Shape, saw_mesh: &mut bool, saw_poly: &mut bool, cnt: &mut usize) {
                match s {
                    egui::epaint::Shape::Vec(v) => {
                        for x in v {
                            scan_cat(x, saw_mesh, saw_poly, cnt);
                        }
                    }
                    egui::epaint::Shape::Mesh(_) => {
                        *saw_mesh = true;
                        *cnt += 1;
                    }
                    egui::epaint::Shape::Path(p) => {
                        if p.points.len() >= 12 {
                            *saw_poly = true;
                        }
                        *cnt += 1;
                    }
                    _ => *cnt += 1,
                }
            }
            scan_cat(&c.shape, &mut cat_mesh, &mut cat_pupil_poly, &mut cat_shapes);
        }
        assert!(cat_mesh, "CharcoalCat bubble must render authentic GuardPeek mascot sprite mesh");
        assert!(cat_pupil_poly, "CharcoalCat bubble must render GuardPeek eye pupils");
        assert!(cat_shapes >= 20, "CharcoalCat bubble must render yarn ball & paw charms (got {cat_shapes})");

        let skull_out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(260.0, 120.0))),
                ..Default::default()
            },
            |ui| {
                let b_in = Rect::from_min_size(pos2(20.0, 20.0), Vec2::new(160.0, 42.0));
                paint_bubble_decorations(ui.painter(), b_in, BubbleStyle::BoneSkull, &pal, false, true);
            },
        );
        let mut skull_mesh = false;
        let mut skull_shapes = 0usize;
        for c in &skull_out.shapes {
            fn scan_sk(s: &egui::epaint::Shape, saw_mesh: &mut bool, cnt: &mut usize) {
                match s {
                    egui::epaint::Shape::Vec(v) => {
                        for x in v {
                            scan_sk(x, saw_mesh, cnt);
                        }
                    }
                    egui::epaint::Shape::Mesh(_) => {
                        *saw_mesh = true;
                        *cnt += 1;
                    }
                    _ => *cnt += 1,
                }
            }
            scan_sk(&c.shape, &mut skull_mesh, &mut skull_shapes);
        }
        assert!(skull_mesh, "BoneSkull bubble must render authentic GuardPeek skull sprite mesh");
        assert!(skull_shapes >= 20, "BoneSkull bubble must render crossed bone & star charms (got {skull_shapes})");

        let b_out_rect = Rect::from_min_size(pos2(20.0, 20.0), Vec2::new(160.0, 42.0));
        let bug_out_side = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(260.0, 120.0))),
                ..Default::default()
            },
            |ui| {
                paint_bubble_decorations(
                    ui.painter(),
                    b_out_rect,
                    BubbleStyle::Ladybug,
                    &pal,
                    true,
                    true,
                );
            },
        );
        let mut saw_opp_top_right_flower = false;
        for c in &bug_out_side.shapes {
            fn scan_fl(s: &egui::epaint::Shape, b_rect: Rect, saw: &mut bool) {
                match s {
                    egui::epaint::Shape::Vec(v) => {
                        for x in v {
                            scan_fl(x, b_rect, saw);
                        }
                    }
                    egui::epaint::Shape::Circle(circ)
                        if circ.center.x >= b_rect.right() - 22.0
                            && circ.center.y <= b_rect.top() + 12.0 =>
                    {
                        *saw = true;
                    }
                    _ => {}
                }
            }
            scan_fl(&c.shape, b_out_rect, &mut saw_opp_top_right_flower);
        }
        assert!(
            saw_opp_top_right_flower,
            "Outgoing Ladybug bubble must render opposite top-right floral sprig"
        );
    }

    #[test]
    fn preview_pair_bubbles_never_collide_or_clip_borders() {
        for area in [
            Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(320.0, 112.0)),
            Rect::from_min_size(pos2(12.0, 24.0), Vec2::new(260.0, 200.0)),
            Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(190.0, 100.0)),
        ] {
            let (in_rect, out_rect) = compute_preview_pair_rects(area, 108.0, 132.0);
            assert!(
                in_rect.left() >= area.left() + 18.0 && in_rect.right() <= area.right() - 18.0,
                "incoming bubble {in_rect:?} too close to horizontal border of {area:?}"
            );
            assert!(
                out_rect.left() >= area.left() + 18.0 && out_rect.right() <= area.right() - 18.0,
                "outgoing bubble {out_rect:?} too close to horizontal border of {area:?}"
            );
            assert!(
                in_rect.top() >= area.top() + 8.0,
                "incoming bubble top {in_rect:?} too close to top border of {area:?}"
            );
            assert!(
                out_rect.top() - in_rect.bottom() >= 14.0,
                "vertical gap between bubbles too small: in={in_rect:?}, out={out_rect:?}"
            );
            assert!(
                area.bottom() - out_rect.bottom() >= 8.0,
                "outgoing bubble bottom {out_rect:?} too close to bottom edge of {area:?}"
            );
        }

        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let area = Rect::from_min_size(pos2(10.0, 10.0), Vec2::new(280.0, 140.0));
        let out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(340.0, 200.0))),
                ..Default::default()
            },
            |ui| {
                for style in BubbleStyle::ALL {
                    paint_bubble_style_preview_pair(ui.painter(), area, style, &pal);
                }
            },
        );
        assert!(!out.shapes.is_empty());
        for clipped in &out.shapes {
            assert!(
                clipped.clip_rect.min.x >= area.min.x - 0.5
                    && clipped.clip_rect.max.x <= area.max.x + 0.5
                    && clipped.clip_rect.min.y >= area.min.y - 0.5
                    && clipped.clip_rect.max.y <= area.max.y + 0.5,
                "preview pair shape clip rect {:?} escaped preview box {:?}",
                clipped.clip_rect,
                area
            );
        }
    }

    #[test]
    fn custom_bubble_decorations_never_protrude_above_bubble_top() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();

        fn min_shape_y(shape: &egui::epaint::Shape) -> Option<f32> {
            match shape {
                egui::epaint::Shape::Vec(v) => v.iter().filter_map(min_shape_y).reduce(f32::min),
                egui::epaint::Shape::Circle(c) => Some(c.center.y - c.radius),
                egui::epaint::Shape::Rect(r) => Some(r.rect.top()),
                egui::epaint::Shape::Path(p) => {
                    p.points.iter().map(|pt| pt.y).reduce(f32::min)
                }
                egui::epaint::Shape::LineSegment { points, .. } => {
                    Some(points[0].y.min(points[1].y))
                }
                egui::epaint::Shape::Mesh(m) => {
                    m.vertices.iter().map(|v| v.pos.y).reduce(f32::min)
                }
                _ => None,
            }
        }

        for style in BubbleStyle::ALL {
            if style == BubbleStyle::Default {
                continue;
            }
            for rect in [
                Rect::from_min_size(pos2(40.0, 40.0), Vec2::new(68.0, 26.0)),
                Rect::from_min_size(pos2(40.0, 40.0), Vec2::new(160.0, 42.0)),
            ] {
                for from_me in [false, true] {
                    let out = ctx.run_ui(
                        egui::RawInput {
                            screen_rect: Some(Rect::from_min_size(
                                pos2(0.0, 0.0),
                                Vec2::new(300.0, 140.0),
                            )),
                            ..Default::default()
                        },
                        |ui| {
                            paint_bubble_decorations(ui.painter(), rect, style, &pal, from_me, true);
                        },
                    );
                    let min_y = out
                        .shapes
                        .iter()
                        .filter_map(|c| min_shape_y(&c.shape))
                        .reduce(f32::min)
                        .expect("custom bubble style must emit shapes");
                    assert!(
                        min_y >= rect.top() - 2.0,
                        "{style:?} (from_me={from_me}, rect={rect:?}) had shape at y={min_y:.1} above rect.top={:.1}",
                        rect.top()
                    );
                }
            }
        }
    }
}

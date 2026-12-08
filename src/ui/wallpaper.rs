use crate::model::{atomic_write_with, decode_oriented_resized_image};
use crate::prefs::{AppPrefs, WallpaperFit};
use crate::ui::theme::WaPalette;
use egui::{Color32, ColorImage, Context, Painter, Rect, Stroke, TextureHandle, TextureOptions, Vec2, pos2};
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub struct WallpaperLayer {
    pub dest_rect: Rect,
    pub uv: Rect,
    pub tint_alpha: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WallpaperRenderPlan {
    pub ambient_cover: Option<WallpaperLayer>,
    pub primary_layers: Vec<WallpaperLayer>,
}

/// Computes cropped UV coordinates inside `[0..1]x[0..1]` so drawing an image into `pane_size`
/// preserves exact 1:1 aspect ratio without stretching, centered around `focal` (`0..=1`).
pub fn compute_cover_uv(pane_size: Vec2, img_size: Vec2, focal: [f32; 2]) -> Rect {
    if pane_size.x <= 0.0 || pane_size.y <= 0.0 || img_size.x <= 0.0 || img_size.y <= 0.0 {
        return Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    }
    let pane_ar = pane_size.x / pane_size.y;
    let img_ar = img_size.x / img_size.y;
    let fx = if focal[0].is_finite() { focal[0].clamp(0.0, 1.0) } else { 0.5 };
    let fy = if focal[1].is_finite() { focal[1].clamp(0.0, 1.0) } else { 0.5 };

    if pane_ar > img_ar {
        let vis_v = (img_ar / pane_ar).clamp(0.05, 1.0);
        let min_v = (1.0 - vis_v) * fy;
        Rect::from_min_max(pos2(0.0, min_v), pos2(1.0, min_v + vis_v))
    } else if img_ar > pane_ar {
        let vis_u = (pane_ar / img_ar).clamp(0.05, 1.0);
        let min_u = (1.0 - vis_u) * fx;
        Rect::from_min_max(pos2(min_u, 0.0), pos2(min_u + vis_u, 1.0))
    } else {
        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0))
    }
}

fn compute_contain_size(pane_size: Vec2, img_size: Vec2) -> Vec2 {
    if pane_size.x <= 0.0 || pane_size.y <= 0.0 || img_size.x <= 0.0 || img_size.y <= 0.0 {
        return pane_size;
    }
    let scale = (pane_size.x / img_size.x).min(pane_size.y / img_size.y);
    Vec2::new((img_size.x * scale).max(1.0), (img_size.y * scale).max(1.0))
}

/// Computes an aspect-ratio-adaptive wallpaper render plan for any chat pane dimensions.
pub fn compute_wallpaper_plan(
    pane: Rect,
    img_size: Vec2,
    fit: WallpaperFit,
    focal: [f32; 2],
) -> WallpaperRenderPlan {
    let unit_uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    if pane.width() <= 0.0 || pane.height() <= 0.0 || img_size.x <= 0.0 || img_size.y <= 0.0 {
        return WallpaperRenderPlan {
            ambient_cover: None,
            primary_layers: Vec::new(),
        };
    }

    match fit {
        WallpaperFit::Cover => WallpaperRenderPlan {
            ambient_cover: None,
            primary_layers: vec![WallpaperLayer {
                dest_rect: pane,
                uv: compute_cover_uv(pane.size(), img_size, focal),
                tint_alpha: 1.0,
            }],
        },
        WallpaperFit::Contain => {
            let contain_sz = compute_contain_size(pane.size(), img_size);
            let contain_rect = Rect::from_center_size(pane.center(), contain_sz);
            WallpaperRenderPlan {
                ambient_cover: Some(WallpaperLayer {
                    dest_rect: pane,
                    uv: compute_cover_uv(pane.size(), img_size, focal),
                    tint_alpha: 0.92,
                }),
                primary_layers: vec![WallpaperLayer {
                    dest_rect: contain_rect,
                    uv: unit_uv,
                    tint_alpha: 1.0,
                }],
            }
        }
        WallpaperFit::Smart => {
            let pane_ar = pane.width() / pane.height();
            let img_ar = img_size.x / img_size.y;
            let mismatch = (pane_ar / img_ar).max(img_ar / pane_ar);
            const BLEND_START: f32 = 1.75;
            const BLEND_END: f32 = 2.45;
            if mismatch <= BLEND_START {
                WallpaperRenderPlan {
                    ambient_cover: None,
                    primary_layers: vec![WallpaperLayer {
                        dest_rect: pane,
                        uv: compute_cover_uv(pane.size(), img_size, focal),
                        tint_alpha: 1.0,
                    }],
                }
            } else {
                let t = ((mismatch - BLEND_START) / (BLEND_END - BLEND_START)).clamp(0.0, 1.0);
                let s = t * t * (3.0 - 2.0 * t);
                let contain_sz = compute_contain_size(pane.size(), img_size);
                let dest_sz = Vec2::new(
                    pane.width() + (contain_sz.x - pane.width()) * s,
                    pane.height() + (contain_sz.y - pane.height()) * s,
                );
                let dest_rect = Rect::from_center_size(pane.center(), dest_sz);
                WallpaperRenderPlan {
                    ambient_cover: Some(WallpaperLayer {
                        dest_rect: pane,
                        uv: compute_cover_uv(pane.size(), img_size, focal),
                        tint_alpha: 0.95,
                    }),
                    primary_layers: vec![WallpaperLayer {
                        dest_rect,
                        uv: compute_cover_uv(dest_sz, img_size, focal),
                        tint_alpha: 1.0,
                    }],
                }
            }
        }
        WallpaperFit::Tile => {
            let img_ar = (img_size.x / img_size.y).max(0.1);
            let tile_w = img_size.x.clamp(120.0, 360.0);
            let tile_h = (tile_w / img_ar).max(48.0);
            let center = pane.center();
            let min_col = ((pane.left() - (center.x - tile_w * 0.5)) / tile_w).floor() as i32;
            let max_col = ((pane.right() - (center.x - tile_w * 0.5)) / tile_w).ceil() as i32;
            let min_row = ((pane.top() - (center.y - tile_h * 0.5)) / tile_h).floor() as i32;
            let max_row = ((pane.bottom() - (center.y - tile_h * 0.5)) / tile_h).ceil() as i32;

            let mut layers = Vec::new();
            for row in min_row..max_row {
                for col in min_col..max_col {
                    let x0 = center.x - tile_w * 0.5 + (col as f32) * tile_w;
                    let y0 = center.y - tile_h * 0.5 + (row as f32) * tile_h;
                    layers.push(WallpaperLayer {
                        dest_rect: Rect::from_min_size(pos2(x0, y0), Vec2::new(tile_w, tile_h)),
                        uv: unit_uv,
                        tint_alpha: 1.0,
                    });
                }
            }
            WallpaperRenderPlan {
                ambient_cover: None,
                primary_layers: layers,
            }
        }
    }
}

fn file_stamp(path: &Path) -> u64 {
    let Ok(meta) = std::fs::metadata(path) else {
        return 0;
    };
    let len = meta.len();
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    len ^ mtime.rotate_left(17)
}

#[derive(Default)]
pub struct WallpaperCache {
    loaded_key: Option<(PathBuf, u64)>,
    failed_key: Option<(PathBuf, u64)>,
    sharp_tex: Option<TextureHandle>,
    ambient_tex: Option<TextureHandle>,
    img_size: Vec2,
}

impl WallpaperCache {
    pub fn invalidate(&mut self) {
        self.loaded_key = None;
        self.failed_key = None;
        self.sharp_tex = None;
        self.ambient_tex = None;
        self.img_size = Vec2::ZERO;
    }

    pub fn ensure_loaded(&mut self, ctx: &Context, path: Option<&Path>) {
        let Some(path) = path else {
            if self.loaded_key.is_some() || self.sharp_tex.is_some() {
                self.invalidate();
            }
            return;
        };
        let key = (path.to_path_buf(), file_stamp(path));
        if self.loaded_key.as_ref() == Some(&key) || self.failed_key.as_ref() == Some(&key) {
            return;
        }
        let Ok(bytes) = std::fs::read(path) else {
            self.invalidate();
            self.failed_key = Some(key);
            return;
        };
        let Some(img) = decode_oriented_resized_image(&bytes, 1920) else {
            self.invalidate();
            self.failed_key = Some(key);
            return;
        };

        let rgba = img.to_rgba8();
        let w = rgba.width().max(1);
        let h = rgba.height().max(1);
        let color_img =
            ColorImage::from_rgba_unmultiplied([w as usize, h as usize], rgba.as_raw());
        let sharp = ctx.load_texture("wa_chat_wallpaper_sharp", color_img, TextureOptions::LINEAR);

        let small = img.resize(192, 192, image::imageops::FilterType::Triangle);
        let blurred = image::imageops::blur(&small.to_rgba8(), 7.5);
        let amb_img = ColorImage::from_rgba_unmultiplied(
            [blurred.width() as usize, blurred.height() as usize],
            blurred.as_raw(),
        );
        let ambient =
            ctx.load_texture("wa_chat_wallpaper_ambient", amb_img, TextureOptions::LINEAR);

        self.sharp_tex = Some(sharp);
        self.ambient_tex = Some(ambient);
        self.img_size = Vec2::new(w as f32, h as f32);
        self.loaded_key = Some(key);
        self.failed_key = None;
    }

    /// Imports and normalizes a user-chosen wallpaper into `data_dir/wallpaper_active.jpg`.
    pub fn import_wallpaper_file(src: &Path, data_dir: &Path) -> anyhow::Result<PathBuf> {
        let bytes = std::fs::read(src)?;
        let img = decode_oriented_resized_image(&bytes, 1920)
            .ok_or_else(|| anyhow::anyhow!("Unsupported or unreadable wallpaper image"))?;
        let rgb = img.to_rgb8();
        let mut encoded = Vec::with_capacity(128 * 1024);
        let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut encoded, 92);
        rgb.write_with_encoder(encoder)?;

        let dst = data_dir.join("wallpaper_active.jpg");
        atomic_write_with(&dst, |f| f.write_all(&encoded))?;
        Ok(dst)
    }

    /// Paints the configured chat wallpaper across `pane_rect` while adapting cleanly to any aspect ratio.
    pub fn paint_chat_wallpaper(
        &mut self,
        ctx: &Context,
        painter: &Painter,
        pane_rect: Rect,
        prefs: &AppPrefs,
        pal: &WaPalette,
    ) {
        self.ensure_loaded(ctx, prefs.wallpaper_path.as_deref());
        let Some(sharp) = self.sharp_tex.as_ref() else {
            return;
        };
        if pane_rect.width() <= 1.0 || pane_rect.height() <= 1.0 {
            return;
        }

        let clip = painter.with_clip_rect(pane_rect.intersect(painter.clip_rect()));
        let plan = compute_wallpaper_plan(pane_rect, self.img_size, prefs.wallpaper_fit, prefs.wallpaper_focal);

        if let Some(amb) = &plan.ambient_cover {
            let amb_tex = self.ambient_tex.as_ref().unwrap_or(sharp);
            let tint = Color32::from_white_alpha((amb.tint_alpha.clamp(0.0, 1.0) * 255.0).round() as u8);
            clip.image(amb_tex.id(), amb.dest_rect, amb.uv, tint);
            clip.rect_filled(pane_rect, 0.0, pal.bg_surface.gamma_multiply(0.20));
        }

        for layer in &plan.primary_layers {
            let tint = Color32::from_white_alpha((layer.tint_alpha.clamp(0.0, 1.0) * 255.0).round() as u8);
            clip.image(sharp.id(), layer.dest_rect, layer.uv, tint);
        }

        if plan.ambient_cover.is_some()
            && let Some(primary) = plan.primary_layers.first()
            && (primary.dest_rect.width() + 2.0 < pane_rect.width()
                || primary.dest_rect.height() + 2.0 < pane_rect.height())
        {
            clip.rect_stroke(
                primary.dest_rect,
                0.0,
                Stroke::new(1.0, pal.divider.gamma_multiply(0.35)),
                egui::StrokeKind::Inside,
            );
        }

        let dim = if prefs.wallpaper_dim.is_finite() {
            prefs.wallpaper_dim.clamp(0.0, 0.80)
        } else {
            0.28
        };
        if dim > 0.005 {
            clip.rect_filled(pane_rect, 0.0, pal.bg_surface.gamma_multiply(dim));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cover_uv_preserves_exact_aspect_ratio_and_respects_focal_anchor() {
        let img_portrait = Vec2::new(1000.0, 2000.0); // ar = 0.5
        let wide_pane = Vec2::new(1000.0, 500.0); // ar = 2.0

        let uv_top = compute_cover_uv(wide_pane, img_portrait, [0.5, 0.2]);
        let uv_center = compute_cover_uv(wide_pane, img_portrait, [0.5, 0.5]);
        let uv_bottom = compute_cover_uv(wide_pane, img_portrait, [0.5, 0.8]);

        assert!((uv_center.width() - 1.0).abs() < 1e-4);
        assert!((uv_center.height() - 0.25).abs() < 1e-4);
        assert!(uv_top.min.y < uv_center.min.y && uv_center.min.y < uv_bottom.min.y);
        assert!((uv_center.center().y - 0.5).abs() < 1e-4);

        let sampled_w = uv_center.width() * img_portrait.x;
        let sampled_h = uv_center.height() * img_portrait.y;
        assert!(((sampled_w / sampled_h) - (wide_pane.x / wide_pane.y)).abs() < 1e-4);

        let img_land = Vec2::new(1920.0, 1080.0);
        let tall_pane = Vec2::new(360.0, 720.0);
        let uv_tall = compute_cover_uv(tall_pane, img_land, [0.5, 0.5]);
        assert!((uv_tall.height() - 1.0).abs() < 1e-4);
        let sw = uv_tall.width() * img_land.x;
        let sh = uv_tall.height() * img_land.y;
        assert!(((sw / sh) - (tall_pane.x / tall_pane.y)).abs() < 1e-4);
    }

    #[test]
    fn smart_fit_uses_cover_for_close_ratios_and_ambient_blend_for_extreme_ratios() {
        let img = Vec2::new(1600.0, 900.0); // 16:9 (1.777)

        // Close ratio (mismatch ~1.33 <= 1.75): pure full-pane Cover, no ambient layer
        let close_pane = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(800.0, 600.0));
        let close_plan = compute_wallpaper_plan(close_pane, img, WallpaperFit::Smart, [0.5, 0.5]);
        assert!(close_plan.ambient_cover.is_none());
        assert_eq!(close_plan.primary_layers.len(), 1);
        assert_eq!(close_plan.primary_layers[0].dest_rect, close_pane);

        // Intermediate mismatch (pane ar = 0.846 -> 1.777/0.846 = 2.10 in [1.75..2.45])
        let mid_pane = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(423.0, 500.0));
        let mid_plan = compute_wallpaper_plan(mid_pane, img, WallpaperFit::Smart, [0.5, 0.5]);
        assert!(mid_plan.ambient_cover.is_some());
        let mr = mid_plan.primary_layers[0].dest_rect;
        assert!(mr.height() < mid_pane.height() && mr.height() > mid_pane.width() / (16.0 / 9.0));
        let m_uv = mid_plan.primary_layers[0].uv;
        let m_samp_ar = (m_uv.width() * img.x) / (m_uv.height() * img.y);
        assert!((m_samp_ar - (mr.width() / mr.height())).abs() < 1e-3);

        // Extreme mismatch (narrow vertical mobile pane 320x700 -> mismatch ~3.89 >= 2.45): full Contain uncropped + ambient blur
        let extreme_pane = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(320.0, 700.0));
        let ex_plan = compute_wallpaper_plan(extreme_pane, img, WallpaperFit::Smart, [0.5, 0.5]);
        assert!(ex_plan.ambient_cover.is_some());
        let ex_rect = ex_plan.primary_layers[0].dest_rect;
        assert!((ex_rect.width() - 320.0).abs() < 0.5);
        assert!((ex_rect.height() - 180.0).abs() < 0.5);
        let ex_uv = ex_plan.primary_layers[0].uv;
        assert!((ex_uv.width() - 1.0).abs() < 1e-4 && (ex_uv.height() - 1.0).abs() < 1e-4);
    }

    #[test]
    fn tile_fit_covers_entire_pane_without_stretching() {
        let img = Vec2::new(400.0, 300.0); // 4:3
        let pane = Rect::from_min_size(pos2(10.0, 20.0), Vec2::new(620.0, 480.0));
        let plan = compute_wallpaper_plan(pane, img, WallpaperFit::Tile, [0.5, 0.5]);
        assert!(plan.ambient_cover.is_none());
        assert!(!plan.primary_layers.is_empty());

        let min_x = plan.primary_layers.iter().map(|l| l.dest_rect.left()).fold(f32::INFINITY, f32::min);
        let max_x = plan.primary_layers.iter().map(|l| l.dest_rect.right()).fold(f32::NEG_INFINITY, f32::max);
        let min_y = plan.primary_layers.iter().map(|l| l.dest_rect.top()).fold(f32::INFINITY, f32::min);
        let max_y = plan.primary_layers.iter().map(|l| l.dest_rect.bottom()).fold(f32::NEG_INFINITY, f32::max);
        assert!(min_x <= pane.left() && max_x >= pane.right());
        assert!(min_y <= pane.top() && max_y >= pane.bottom());

        for l in &plan.primary_layers {
            let ar = l.dest_rect.width() / l.dest_rect.height();
            assert!((ar - (400.0 / 300.0)).abs() < 1e-3);
        }
    }
}

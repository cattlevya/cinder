use std::f32::consts::PI;
use std::sync::Arc;

use egui::epaint::text::{
    FontPriority, GlyphBitmap, GlyphRasterizer, GlyphRasterizerRequest, MAX_GLYPH_SIZE,
    RasterizedGlyph, has_emoji_presentation,
};
use egui::{Color32, ColorImage, vec2};
use skrifa::MetadataProvider as _;

/// Returns whether a grapheme cluster should be rasterized as a full-color iOS emoji.
///
/// UI text symbols (`✓`, `✔`, `→`, `♥`, ASCII, and explicit U+FE0E text-presentation clusters)
/// return `false` so standard vector fonts keep crisp theme-tinted outlines.
pub fn should_rasterize_ios_emoji(cluster: &str) -> bool {
    if cluster.is_empty() || cluster.is_ascii() || cluster.contains('\u{FE0E}') {
        return false;
    }
    if has_emoji_presentation(cluster) {
        return true;
    }
    matches!(
        cluster,
        "\u{2764}"
            | "\u{2763}"
            | "\u{263A}"
            | "\u{270C}"
            | "\u{2600}"
            | "\u{2601}"
            | "\u{2744}"
            | "\u{2708}"
            | "\u{2709}"
            | "\u{270F}"
            | "\u{2620}"
            | "\u{26A0}"
            | "\u{26A1}"
    )
}

/// Builds a high-priority `GlyphRasterizer` backed by `AppleColorEmoji.ttf` using
/// linear-light premultiplied separable Lanczos3 resampling for crisp HD rendering.
pub fn build_ios_emoji_rasterizer(font_bytes: Arc<[u8]>) -> Option<GlyphRasterizer> {
    skrifa::FontRef::new(font_bytes.as_ref()).ok()?;
    let blob_ref: Arc<dyn AsRef<[u8]> + Send + Sync> = Arc::new(Arc::clone(&font_bytes));
    let shaper_font = harfrust::Font::new(harfrust::font::Blob::from(blob_ref), 0)?;
    Some(
        GlyphRasterizer::new("cinder::ios_emoji_lanczos3", move |req| {
            rasterize_cluster(font_bytes.as_ref(), &shaper_font, req)
        })
        .with_priority(FontPriority::Highest),
    )
}

fn rasterize_cluster(
    font_bytes: &[u8],
    shaper_font: &harfrust::Font,
    req: &GlyphRasterizerRequest<'_>,
) -> Option<RasterizedGlyph> {
    if !should_rasterize_ios_emoji(req.cluster)
        || !req.font_size_px.is_finite()
        || req.font_size_px <= 0.0
    {
        return None;
    }

    let mut buffer = harfrust::Buffer::new();
    buffer.set_flags(harfrust::BufferFlags::BEGINNING_OF_TEXT | harfrust::BufferFlags::END_OF_TEXT);
    buffer.push_str(req.cluster);
    buffer.guess_segment_properties();
    let sf = harfrust::ShaperFont::new(shaper_font);
    harfrust::shape(&sf, &mut buffer, harfrust::ShapeOptions::new()).ok()?;
    let infos = buffer.glyph_infos();
    if infos.len() != 1 || infos[0].glyph_id == 0 {
        return None;
    }
    let glyph_id = skrifa::GlyphId::new(infos[0].glyph_id);

    let font_ref = skrifa::FontRef::new(font_bytes).ok()?;
    let bitmap = font_ref
        .bitmap_strikes()
        .glyph_for_size(skrifa::instance::Size::new(req.font_size_px), glyph_id)?;

    let (src_w, src_h, src_rgba) = decode_bitmap_rgba(&bitmap)?;
    if src_w == 0 || src_h == 0 {
        return None;
    }

    let ppem_x = bitmap.ppem_x.max(1.0);
    let ppem_y = bitmap.ppem_y.max(1.0);
    let scale_x = req.font_size_px / ppem_x;
    let scale_y = req.font_size_px / ppem_y;
    let max_side = MAX_GLYPH_SIZE as f32;
    let dst_w = (src_w as f32 * scale_x).round().clamp(1.0, max_side) as usize;
    let dst_h = (src_h as f32 * scale_y).round().clamp(1.0, max_side) as usize;

    let upem = font_ref
        .metrics(
            skrifa::instance::Size::unscaled(),
            skrifa::instance::LocationRef::default(),
        )
        .units_per_em as f32;
    let font_unit_scale = if upem > 0.0 {
        req.font_size_px / upem
    } else {
        0.0
    };

    let (offset_x, offset_y) = match bitmap.placement_origin {
        skrifa::bitmap::Origin::TopLeft => (
            (bitmap.inner_bearing_x * scale_x).round(),
            -(bitmap.inner_bearing_y * scale_y).round(),
        ),
        skrifa::bitmap::Origin::BottomLeft => (
            (bitmap.bearing_x * font_unit_scale + bitmap.inner_bearing_x * scale_x).round(),
            -(bitmap.bearing_y * font_unit_scale + bitmap.inner_bearing_y * scale_y).round()
                - dst_h as f32,
        ),
    };

    let raw_adv = bitmap.advance.map(|a| a * scale_x).unwrap_or_else(|| {
        font_ref
            .glyph_metrics(
                skrifa::instance::Size::unscaled(),
                skrifa::instance::LocationRef::default(),
            )
            .advance_width(glyph_id)
            .unwrap_or(upem)
            * font_unit_scale
    });
    let advance_px = raw_adv.max(dst_w as f32 + offset_x.max(0.0));

    let pixels = resample_rgba_lanczos3_premultiplied(&src_rgba, src_w, src_h, dst_w, dst_h);
    Some(RasterizedGlyph {
        bitmap: GlyphBitmap {
            image: ColorImage::new([dst_w, dst_h], pixels),
            offset_px: vec2(offset_x, offset_y),
            is_color: true,
        },
        advance_px,
    })
}

fn decode_bitmap_rgba(bitmap: &skrifa::bitmap::BitmapGlyph<'_>) -> Option<(usize, usize, Vec<u8>)> {
    match &bitmap.data {
        skrifa::bitmap::BitmapData::Png(png_bytes) => {
            let rgba =
                image::load_from_memory_with_format(png_bytes, image::ImageFormat::Png)
                    .ok()?
                    .to_rgba8();
            let (w, h) = rgba.dimensions();
            Some((w as usize, h as usize, rgba.into_raw()))
        }
        skrifa::bitmap::BitmapData::Bgra(bgra_bytes) => {
            let w = bitmap.width as usize;
            let h = bitmap.height as usize;
            if w == 0 || h == 0 || bgra_bytes.len() < w.saturating_mul(h).saturating_mul(4) {
                return None;
            }
            let mut rgba = Vec::with_capacity(w * h * 4);
            for px in bgra_bytes[..w * h * 4].chunks_exact(4) {
                rgba.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
            }
            Some((w, h, rgba))
        }
        _ => None,
    }
}

#[inline]
fn srgb_u8_to_linear(v: u8) -> f32 {
    let s = v as f32 / 255.0;
    if s <= 0.04045 {
        s / 12.92
    } else {
        ((s + 0.055) / 1.055).powf(2.4)
    }
}

#[inline]
fn linear_to_srgb(lin: f32) -> f32 {
    let c = lin.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

#[inline]
fn lanczos3(x: f32) -> f32 {
    let ax = x.abs();
    if ax < 1e-6 {
        1.0
    } else if ax >= 3.0 {
        0.0
    } else {
        let px = PI * ax;
        (px.sin() / px) * ((px / 3.0).sin() / (px / 3.0))
    }
}

/// Resamples straight sRGB RGBA8 pixels into premultiplied sRGB `Color32` using
/// linear-light premultiplied separable Lanczos3 filtering.
fn resample_rgba_lanczos3_premultiplied(
    src_rgba: &[u8],
    src_w: usize,
    src_h: usize,
    dst_w: usize,
    dst_h: usize,
) -> Vec<Color32> {
    if src_w == dst_w && src_h == dst_h {
        return src_rgba
            .chunks_exact(4)
            .map(|px| Color32::from_rgba_unmultiplied(px[0], px[1], px[2], px[3]))
            .collect();
    }

    let mut linear_pm = Vec::with_capacity(src_w * src_h);
    for px in src_rgba[..src_w * src_h * 4].chunks_exact(4) {
        let a = px[3] as f32 / 255.0;
        linear_pm.push([
            srgb_u8_to_linear(px[0]) * a,
            srgb_u8_to_linear(px[1]) * a,
            srgb_u8_to_linear(px[2]) * a,
            a,
        ]);
    }

    let horiz = if src_w == dst_w {
        linear_pm
    } else {
        let ratio_x = src_w as f32 / dst_w as f32;
        let filter_scale_x = ratio_x.max(1.0);
        let radius_x = 3.0 * filter_scale_x;
        let mut taps_x = Vec::with_capacity(dst_w);
        for d in 0..dst_w {
            let center = (d as f32 + 0.5) * ratio_x - 0.5;
            let start = ((center - radius_x).floor() as isize).max(0) as usize;
            let end = ((center + radius_x).ceil() as isize).min(src_w as isize - 1) as usize;
            let mut weights = Vec::with_capacity(end.saturating_sub(start) + 1);
            let mut w_sum = 0.0_f32;
            for s in start..=end {
                let w = lanczos3((s as f32 - center) / filter_scale_x);
                w_sum += w;
                weights.push(w);
            }
            if w_sum.abs() > 1e-6 {
                for w in &mut weights {
                    *w /= w_sum;
                }
            }
            taps_x.push((start, weights));
        }

        let mut tmp = vec![[0.0_f32; 4]; dst_w * src_h];
        for y in 0..src_h {
            let src_row = &linear_pm[y * src_w..(y + 1) * src_w];
            let dst_row = &mut tmp[y * dst_w..(y + 1) * dst_w];
            for (dx, (start, weights)) in taps_x.iter().enumerate() {
                let mut acc = [0.0_f32; 4];
                for (k, &w) in weights.iter().enumerate() {
                    let p = src_row[*start + k];
                    acc[0] += p[0] * w;
                    acc[1] += p[1] * w;
                    acc[2] += p[2] * w;
                    acc[3] += p[3] * w;
                }
                dst_row[dx] = acc;
            }
        }
        tmp
    };

    let out_linear = if src_h == dst_h {
        horiz
    } else {
        let ratio_y = src_h as f32 / dst_h as f32;
        let filter_scale_y = ratio_y.max(1.0);
        let radius_y = 3.0 * filter_scale_y;
        let mut out = vec![[0.0_f32; 4]; dst_w * dst_h];
        for dy in 0..dst_h {
            let center = (dy as f32 + 0.5) * ratio_y - 0.5;
            let start = ((center - radius_y).floor() as isize).max(0) as usize;
            let end = ((center + radius_y).ceil() as isize).min(src_h as isize - 1) as usize;
            let mut weights = Vec::with_capacity(end.saturating_sub(start) + 1);
            let mut w_sum = 0.0_f32;
            for sy in start..=end {
                let w = lanczos3((sy as f32 - center) / filter_scale_y);
                w_sum += w;
                weights.push(w);
            }
            let inv = if w_sum.abs() > 1e-6 {
                1.0 / w_sum
            } else {
                1.0
            };
            let dst_row = &mut out[dy * dst_w..(dy + 1) * dst_w];
            for (k, &raw_w) in weights.iter().enumerate() {
                let w = raw_w * inv;
                let src_row = &horiz[(start + k) * dst_w..(start + k + 1) * dst_w];
                for dx in 0..dst_w {
                    dst_row[dx][0] += src_row[dx][0] * w;
                    dst_row[dx][1] += src_row[dx][1] * w;
                    dst_row[dx][2] += src_row[dx][2] * w;
                    dst_row[dx][3] += src_row[dx][3] * w;
                }
            }
        }
        out
    };

    out_linear
        .into_iter()
        .map(|[rl, gl, bl, af]| {
            let a = af.clamp(0.0, 1.0);
            if a <= 1e-5 {
                return Color32::TRANSPARENT;
            }
            let a_u8 = (a * 255.0).round().clamp(0.0, 255.0) as u8;
            if a_u8 == 0 {
                return Color32::TRANSPARENT;
            }
            let r_srgb = linear_to_srgb(rl / a);
            let g_srgb = linear_to_srgb(gl / a);
            let b_srgb = linear_to_srgb(bl / a);
            let max_pm = a_u8 as f32;
            let r_pm = (r_srgb * a * 255.0).round().clamp(0.0, max_pm) as u8;
            let g_pm = (g_srgb * a * 255.0).round().clamp(0.0, max_pm) as u8;
            let b_pm = (b_srgb * a * 255.0).round().clamp(0.0, max_pm) as u8;
            Color32::from_rgba_premultiplied(r_pm, g_pm, b_pm, a_u8)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme::find_ios_emoji_font_path;
    use egui::FontFamily;

    #[test]
    fn lanczos3_ios_emoji_rasterizes_smooth_hd_pleading_and_compound_emojis() {
        let Some(font_path) = find_ios_emoji_font_path() else {
            return;
        };
        let bytes: Arc<[u8]> =
            Arc::from(std::fs::read(&font_path).expect("read AppleColorEmoji.ttf"));
        let rasterizer =
            build_ios_emoji_rasterizer(bytes).expect("valid AppleColorEmoji rasterizer");

        for cluster in ["A", "1", "✓", "✔", "→", "❤️\u{FE0E}"] {
            let req = GlyphRasterizerRequest {
                cluster,
                family: &FontFamily::Proportional,
                font_size_px: 22.0,
                subpixel_offset_px: 0.0,
            };
            assert!(
                (rasterizer.rasterize)(&req).is_none(),
                "Non-emoji cluster {cluster:?} should fall back to vector fonts"
            );
        }

        for cluster in ["🥺", "👍🏽", "❤️", "🇮🇩", "👨\u{200D}👩\u{200D}👧\u{200D}👦"]
        {
            let req = GlyphRasterizerRequest {
                cluster,
                family: &FontFamily::Proportional,
                font_size_px: 22.0,
                subpixel_offset_px: 0.0,
            };
            let glyph = (rasterizer.rasterize)(&req)
                .unwrap_or_else(|| panic!("Expected HD iOS emoji bitmap for {cluster:?}"));
            let bmp = &glyph.bitmap;
            assert!(bmp.is_color, "Expected full-color bitmap for {cluster:?}");
            assert!(
                bmp.image.width() >= 18 && bmp.image.height() >= 18,
                "Expected crisp >=18px glyph size for {cluster:?}, got {}x{}",
                bmp.image.width(),
                bmp.image.height()
            );
            assert_eq!(bmp.offset_px.x, bmp.offset_px.x.round());
            assert_eq!(bmp.offset_px.y, bmp.offset_px.y.round());
            assert!(
                glyph.advance_px >= bmp.image.width() as f32,
                "Expected advance_px ({}) >= glyph width ({}) for {cluster:?}",
                glyph.advance_px,
                bmp.image.width()
            );

            let mut aa_edge_pixels = 0_usize;
            for px in bmp.image.pixels() {
                assert!(
                    px.r() <= px.a() && px.g() <= px.a() && px.b() <= px.a(),
                    "Premultiplied RGBA invariant broken in {cluster:?}: {px:?}"
                );
                if (1..=254).contains(&px.a()) {
                    aa_edge_pixels += 1;
                }
            }
            assert!(
                aa_edge_pixels > 8,
                "Expected smooth Lanczos3 anti-aliased boundary pixels for {cluster:?} (got {aa_edge_pixels})"
            );
        }
    }
}

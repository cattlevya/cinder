use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static PASTE_SEQ: AtomicU64 = AtomicU64::new(0);

fn next_paste_png_path(media_dir: &Path) -> PathBuf {
    let _ = std::fs::create_dir_all(media_dir);
    let seq = PASTE_SEQ.fetch_add(1, Ordering::Relaxed);
    media_dir.join(format!(
        "paste_{}_{seq}.png",
        chrono::Utc::now().timestamp_millis()
    ))
}

fn save_rgba_png(media_dir: &Path, img: &image::RgbaImage) -> Option<PathBuf> {
    let dest = next_paste_png_path(media_dir);
    if img.save_with_format(&dest, image::ImageFormat::Png).is_ok() {
        Some(dest)
    } else {
        None
    }
}

/// Decodes an image file at full resolution with EXIF orientation applied for clipboard copy.
pub fn load_color_image_from_path(path: &Path) -> Result<egui::ColorImage, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("Failed to read image: {e}"))?;
    let dyn_img = crate::model::decode_oriented_resized_image(&bytes, 0)
        .ok_or_else(|| "Unsupported or corrupted image file".to_string())?;
    let rgba = dyn_img.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Ok(egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()))
}

/// Copies an image file directly into the OS clipboard (`CF_DIB` / PNG via `egui-winit`).
pub fn copy_image_file_to_clipboard(ctx: &egui::Context, path: &Path) -> Result<(), String> {
    let color_img = load_color_image_from_path(path)?;
    ctx.copy_image(color_img);
    Ok(())
}

/// Saves an `egui::ColorImage` pasted via `Event::PasteImage` into `media_dir` as PNG.
pub fn save_color_image_png(media_dir: &Path, img: &egui::ColorImage) -> Option<PathBuf> {
    let w = u32::try_from(img.width()).ok()?;
    let h = u32::try_from(img.height()).ok()?;
    if w == 0 || h == 0 {
        return None;
    }
    let mut raw = img.as_raw().to_vec();
    fix_unused_zero_alpha(&mut raw);
    let rgba = image::RgbaImage::from_raw(w, h, raw)?;
    save_rgba_png(media_dir, &rgba)
}

fn fix_unused_zero_alpha(rgba: &mut [u8]) {
    let all_zero_alpha = rgba.chunks_exact(4).all(|px| px[3] == 0);
    if all_zero_alpha && rgba.chunks_exact(4).any(|px| px[0] != 0 || px[1] != 0 || px[2] != 0) {
        for px in rgba.chunks_exact_mut(4) {
            px[3] = 255;
        }
    }
}

fn decode_dib_or_bmp(dib: &[u8]) -> Option<image::RgbaImage> {
    if let Some(rgba) = decode_dib_to_rgba(dib) {
        return Some(rgba);
    }
    let bmp_bytes = dib_to_bmp_bytes(dib)?;
    let img = image::load_from_memory(&bmp_bytes).ok()?;
    let mut rgba = img.to_rgba8();
    fix_unused_zero_alpha(rgba.as_mut());
    Some(rgba)
}

/// Reads copied files (`CF_HDROP`) or clipboard images (`PNG`, `CF_DIB`, `CF_DIBV5`) from the OS clipboard.
#[cfg(windows)]
pub fn read_clipboard_images_or_files(media_dir: &Path) -> Vec<PathBuf> {
    use core::ffi::c_void;

    const CF_DIB: u32 = 8;
    const CF_HDROP: u32 = 15;
    const CF_DIBV5: u32 = 17;
    const PNG_FMT_NAME: &[u16] = &[b'P' as u16, b'N' as u16, b'G' as u16, 0];

    #[link(name = "user32")]
    unsafe extern "system" {
        fn OpenClipboard(h_wnd_new_owner: *mut c_void) -> i32;
        fn CloseClipboard() -> i32;
        fn IsClipboardFormatAvailable(format: u32) -> i32;
        fn GetClipboardData(u_format: u32) -> *mut c_void;
        fn RegisterClipboardFormatW(lpsz_format: *const u16) -> u32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalLock(h_mem: *mut c_void) -> *const u8;
        fn GlobalUnlock(h_mem: *mut c_void) -> i32;
        fn GlobalSize(h_mem: *mut c_void) -> usize;
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn DragQueryFileW(h_drop: *mut c_void, i_file: u32, lpsz_file: *mut u16, cch: u32) -> u32;
    }

    struct ClipboardGuard;
    impl Drop for ClipboardGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseClipboard();
            }
        }
    }

    let mut opened = false;
    for attempt in 0..6 {
        if unsafe { OpenClipboard(core::ptr::null_mut()) } != 0 {
            opened = true;
            break;
        }
        if attempt < 5 {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
    if !opened {
        return Vec::new();
    }
    let guard = ClipboardGuard;

    if unsafe { IsClipboardFormatAvailable(CF_HDROP) } != 0 {
        let handle = unsafe { GetClipboardData(CF_HDROP) };
        if !handle.is_null() {
            let count = unsafe { DragQueryFileW(handle, u32::MAX, core::ptr::null_mut(), 0) };
            let mut paths = Vec::new();
            for i in 0..count {
                let mut buf = vec![0u16; 1024];
                let len =
                    unsafe { DragQueryFileW(handle, i, buf.as_mut_ptr(), buf.len() as u32) };
                if len > 0 && (len as usize) < buf.len() {
                    let path_str = String::from_utf16_lossy(&buf[..len as usize]);
                    let p = PathBuf::from(path_str);
                    if p.is_file() {
                        paths.push(p);
                    }
                }
            }
            if !paths.is_empty() {
                return paths;
            }
        }
    }

    let copy_clipboard_bytes = |fmt: u32| -> Option<Vec<u8>> {
        if unsafe { IsClipboardFormatAvailable(fmt) } == 0 {
            return None;
        }
        let handle = unsafe { GetClipboardData(fmt) };
        if handle.is_null() {
            return None;
        }
        let size = unsafe { GlobalSize(handle) };
        let ptr = unsafe { GlobalLock(handle) };
        if ptr.is_null() || size == 0 {
            if !ptr.is_null() {
                unsafe {
                    let _ = GlobalUnlock(handle);
                }
            }
            return None;
        }
        let bytes = unsafe { core::slice::from_raw_parts(ptr, size) }.to_vec();
        unsafe {
            let _ = GlobalUnlock(handle);
        }
        Some(bytes)
    };

    let png_fmt = unsafe { RegisterClipboardFormatW(PNG_FMT_NAME.as_ptr()) };
    let png_bytes = (png_fmt != 0).then(|| copy_clipboard_bytes(png_fmt)).flatten();
    let dibv5_bytes = copy_clipboard_bytes(CF_DIBV5);
    let dib_bytes = copy_clipboard_bytes(CF_DIB);
    drop(guard);

    if let Some(bytes) = png_bytes
        && let Ok(img) = image::load_from_memory(&bytes)
    {
        let mut rgba = img.to_rgba8();
        fix_unused_zero_alpha(rgba.as_mut());
        if let Some(dest) = save_rgba_png(media_dir, &rgba) {
            return vec![dest];
        }
    }

    for dib in [dibv5_bytes, dib_bytes].into_iter().flatten() {
        if let Some(rgba) = decode_dib_or_bmp(&dib)
            && let Some(dest) = save_rgba_png(media_dir, &rgba)
        {
            return vec![dest];
        }
    }

    Vec::new()
}

#[cfg(not(windows))]
pub fn read_clipboard_images_or_files(_media_dir: &Path) -> Vec<PathBuf> {
    Vec::new()
}

fn extract_masked_channel(px: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let shifted_mask = mask >> shift;
    let val = (px & mask) >> shift;
    if shifted_mask == 255 {
        val as u8
    } else if shifted_mask > 0 {
        ((val as u64 * 255) / (shifted_mask as u64)).min(255) as u8
    } else {
        0
    }
}

/// Decodes 24bpp and 32bpp Windows `CF_DIB` / `CF_DIBV5` buffers directly to `RgbaImage`,
/// handling both top-down and bottom-up scanlines plus unused-alpha 32bpp screenshots.
pub fn decode_dib_to_rgba(dib: &[u8]) -> Option<image::RgbaImage> {
    if dib.len() < 40 {
        return None;
    }
    let header_size = u32::from_le_bytes(dib[0..4].try_into().ok()?) as usize;
    if header_size < 40 || header_size > dib.len() {
        return None;
    }
    let width_i = i32::from_le_bytes(dib[4..8].try_into().ok()?);
    let height_i = i32::from_le_bytes(dib[8..12].try_into().ok()?);
    if width_i <= 0 || height_i == 0 {
        return None;
    }
    let width = width_i as usize;
    let top_down = height_i < 0;
    let height = height_i.unsigned_abs() as usize;
    if width > 16384 || height > 16384 {
        return None;
    }
    let bpp = u16::from_le_bytes(dib[14..16].try_into().ok()?);
    let compression = u32::from_le_bytes(dib[16..20].try_into().ok()?);
    let colors_used = u32::from_le_bytes(dib[32..36].try_into().ok()?) as usize;

    // 0 = BI_RGB, 3 = BI_BITFIELDS
    if !matches!(bpp, 24 | 32) || !matches!(compression, 0 | 3) {
        return None;
    }

    let (r_mask, g_mask, b_mask, a_mask, extra_masks) = if compression == 3 {
        let (r_off, mask_extra) = if header_size == 40 {
            if dib.len() < 52 {
                return None;
            }
            (40usize, 12usize)
        } else if header_size >= 56 {
            (40usize, 0usize)
        } else {
            return None;
        };
        let r = u32::from_le_bytes(dib[r_off..r_off + 4].try_into().ok()?);
        let g = u32::from_le_bytes(dib[r_off + 4..r_off + 8].try_into().ok()?);
        let b = u32::from_le_bytes(dib[r_off + 8..r_off + 12].try_into().ok()?);
        let a = if header_size >= 56 {
            u32::from_le_bytes(dib[52..56].try_into().ok()?)
        } else {
            0
        };
        (r, g, b, a, mask_extra)
    } else {
        (0x00FF_0000, 0x0000_FF00, 0x0000_00FF, 0xFF00_0000, 0)
    };

    let pixel_offset = header_size
        .checked_add(extra_masks)?
        .checked_add(colors_used.checked_mul(4)?)?;
    let row_bytes = width.checked_mul(usize::from(bpp / 8))?;
    let stride = (row_bytes + 3) & !3;
    let required = pixel_offset.checked_add(stride.checked_mul(height)?)?;
    if required > dib.len() {
        return None;
    }

    let mut out = vec![0u8; width.checked_mul(height)?.checked_mul(4)?];
    for y in 0..height {
        let src_row = if top_down { y } else { height - 1 - y };
        let row_start = pixel_offset + src_row * stride;
        let dst_row_start = y * width * 4;
        for x in 0..width {
            let src = row_start + x * usize::from(bpp / 8);
            let dst = dst_row_start + x * 4;
            if bpp == 24 {
                out[dst] = dib[src + 2];
                out[dst + 1] = dib[src + 1];
                out[dst + 2] = dib[src];
                out[dst + 3] = 255;
            } else {
                let px = u32::from_le_bytes(dib[src..src + 4].try_into().ok()?);
                out[dst] = extract_masked_channel(px, r_mask);
                out[dst + 1] = extract_masked_channel(px, g_mask);
                out[dst + 2] = extract_masked_channel(px, b_mask);
                out[dst + 3] = if a_mask == 0 {
                    255
                } else {
                    extract_masked_channel(px, a_mask)
                };
            }
        }
    }
    if bpp == 32 && a_mask != 0 {
        fix_unused_zero_alpha(&mut out);
    }
    image::RgbaImage::from_raw(width as u32, height as u32, out)
}

/// Converts a raw Windows `CF_DIB` buffer into a full `.bmp` byte stream with `BITMAPFILEHEADER`.
pub fn dib_to_bmp_bytes(dib: &[u8]) -> Option<Vec<u8>> {
    if dib.len() < 40 {
        return None;
    }
    let header_size = u32::from_le_bytes(dib[0..4].try_into().ok()?);
    if header_size < 40 || (header_size as usize) > dib.len() {
        return None;
    }
    let bpp = u16::from_le_bytes(dib[14..16].try_into().ok()?);
    let compression = u32::from_le_bytes(dib[16..20].try_into().ok()?);
    let colors_used = u32::from_le_bytes(dib[32..36].try_into().ok()?);

    let palette_entries: u32 = if bpp <= 8 {
        if colors_used > 0 {
            colors_used
        } else {
            1u32 << bpp
        }
    } else if header_size == 40 && compression == 3 {
        // BI_BITFIELDS carries 3x4 = 12 bytes of RGB bitmasks right after 40-byte BITMAPINFOHEADER
        3
    } else {
        colors_used
    };

    let palette_bytes = palette_entries.checked_mul(4)?;
    let pixel_offset = 14u32.checked_add(header_size)?.checked_add(palette_bytes)?;
    let dib_len = u32::try_from(dib.len()).ok()?;
    let total_size = 14u32.checked_add(dib_len)?;
    if pixel_offset > total_size {
        return None;
    }

    let mut out = Vec::with_capacity(total_size as usize);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&total_size.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&pixel_offset.to_le_bytes());
    out.extend_from_slice(dib);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dib_converts_to_valid_bmp() {
        let mut dib = Vec::new();
        // 40-byte BITMAPINFOHEADER for 2x2 32-bit BGRA
        dib.extend_from_slice(&40u32.to_le_bytes()); // biSize
        dib.extend_from_slice(&2i32.to_le_bytes()); // biWidth
        dib.extend_from_slice(&2i32.to_le_bytes()); // biHeight
        dib.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
        dib.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
        dib.extend_from_slice(&0u32.to_le_bytes()); // biCompression = BI_RGB
        dib.extend_from_slice(&16u32.to_le_bytes()); // biSizeImage
        dib.extend_from_slice(&[0u8; 16]); // remaining header zeros
        // 4 pixels (blue, green, red, white)
        dib.extend_from_slice(&[255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255]);

        let bmp = dib_to_bmp_bytes(&dib).unwrap();
        let img = image::load_from_memory(&bmp).expect("BMP bytes should decode cleanly");
        assert_eq!(img.width(), 2);
        assert_eq!(img.height(), 2);
    }

    #[test]
    fn save_color_image_png_writes_decodable_png() {
        let mut dir = std::env::temp_dir();
        dir.push(format!("wa_clip_test_{}", std::process::id()));
        let color = egui::ColorImage::filled([3, 2], egui::Color32::from_rgb(24, 144, 255));
        let path = save_color_image_png(&dir, &color).expect("Should write pasted ColorImage PNG");
        assert!(path.is_file());
        let decoded = image::open(&path).expect("Saved PNG must be valid");
        assert_eq!((decoded.width(), decoded.height()), (3, 2));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_color_image_from_path_decodes_png_accurately() {
        let mut dir = std::env::temp_dir();
        dir.push(format!("wa_clip_load_{}", std::process::id()));
        let color = egui::ColorImage::filled([5, 4], egui::Color32::from_rgb(200, 60, 40));
        let path = save_color_image_png(&dir, &color).expect("Should write PNG");
        let loaded = load_color_image_from_path(&path).expect("Should decode oriented ColorImage");
        assert_eq!(loaded.resolution(), [5, 4]);
        assert_eq!(loaded.pixels()[0], egui::Color32::from_rgb(200, 60, 40));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn decode_dib_handles_zero_alpha_32bpp_and_top_down_and_v5_bitfields() {
        // Bottom-up 32bpp BI_RGB with zero alpha in all pixels (typical Windows PrintScreen/Snip DIB)
        let mut dib = Vec::new();
        dib.extend_from_slice(&40u32.to_le_bytes());
        dib.extend_from_slice(&2i32.to_le_bytes());
        dib.extend_from_slice(&2i32.to_le_bytes());
        dib.extend_from_slice(&1u16.to_le_bytes());
        dib.extend_from_slice(&32u16.to_le_bytes());
        dib.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
        dib.extend_from_slice(&16u32.to_le_bytes());
        dib.extend_from_slice(&[0u8; 16]);
        // Bottom row (y=1): blue, green; Top row (y=0): red, white -- all with alpha = 0
        dib.extend_from_slice(&[
            255, 0, 0, 0, 0, 255, 0, 0,
            0, 0, 255, 0, 255, 255, 255, 0,
        ]);
        let rgba = decode_dib_to_rgba(&dib).expect("32bpp zero-alpha DIB should decode");
        assert_eq!(rgba.get_pixel(0, 0).0, [255, 0, 0, 255]);
        assert_eq!(rgba.get_pixel(1, 0).0, [255, 255, 255, 255]);
        assert_eq!(rgba.get_pixel(0, 1).0, [0, 0, 255, 255]);
        assert_eq!(rgba.get_pixel(1, 1).0, [0, 255, 0, 255]);

        // Top-down 24bpp (negative height, padded 3->4 byte stride for width=1)
        let mut dib24 = Vec::new();
        dib24.extend_from_slice(&40u32.to_le_bytes());
        dib24.extend_from_slice(&1i32.to_le_bytes());
        dib24.extend_from_slice(&(-2i32).to_le_bytes());
        dib24.extend_from_slice(&1u16.to_le_bytes());
        dib24.extend_from_slice(&24u16.to_le_bytes());
        dib24.extend_from_slice(&0u32.to_le_bytes());
        dib24.extend_from_slice(&8u32.to_le_bytes());
        dib24.extend_from_slice(&[0u8; 16]);
        dib24.extend_from_slice(&[10, 20, 30, 0, 40, 50, 60, 0]);
        let rgba24 = decode_dib_to_rgba(&dib24).expect("top-down 24bpp DIB should decode");
        assert_eq!(rgba24.get_pixel(0, 0).0, [30, 20, 10, 255]);
        assert_eq!(rgba24.get_pixel(0, 1).0, [60, 50, 40, 255]);

        // V5 32bpp BI_BITFIELDS (RGBA mask order)
        let mut dibv5 = vec![0u8; 124];
        dibv5[0..4].copy_from_slice(&124u32.to_le_bytes());
        dibv5[4..8].copy_from_slice(&1i32.to_le_bytes());
        dibv5[8..12].copy_from_slice(&(-1i32).to_le_bytes());
        dibv5[12..14].copy_from_slice(&1u16.to_le_bytes());
        dibv5[14..16].copy_from_slice(&32u16.to_le_bytes());
        dibv5[16..20].copy_from_slice(&3u32.to_le_bytes()); // BI_BITFIELDS
        dibv5[40..44].copy_from_slice(&0x0000_00FFu32.to_le_bytes()); // R
        dibv5[44..48].copy_from_slice(&0x0000_FF00u32.to_le_bytes()); // G
        dibv5[48..52].copy_from_slice(&0x00FF_0000u32.to_le_bytes()); // B
        dibv5[52..56].copy_from_slice(&0xFF00_0000u32.to_le_bytes()); // A
        dibv5.extend_from_slice(&[12, 34, 56, 255]);
        let rgbav5 = decode_dib_to_rgba(&dibv5).expect("V5 BITFIELDS DIB should decode");
        assert_eq!(rgbav5.get_pixel(0, 0).0, [12, 34, 56, 255]);
    }
}

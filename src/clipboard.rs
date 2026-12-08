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
    let rgba = image::RgbaImage::from_raw(w, h, img.as_raw().to_vec())?;
    save_rgba_png(media_dir, &rgba)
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

    if unsafe { OpenClipboard(core::ptr::null_mut()) } == 0 {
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
    let dib_bytes = if png_bytes.is_none() {
        copy_clipboard_bytes(CF_DIB).or_else(|| copy_clipboard_bytes(CF_DIBV5))
    } else {
        None
    };
    drop(guard);

    if let Some(bytes) = png_bytes
        && let Ok(img) = image::load_from_memory(&bytes)
        && let Some(dest) = save_rgba_png(media_dir, &img.to_rgba8())
    {
        return vec![dest];
    }

    if let Some(dib) = dib_bytes
        && let Some(bmp_bytes) = dib_to_bmp_bytes(&dib)
        && let Ok(img) = image::load_from_memory(&bmp_bytes)
        && let Some(dest) = save_rgba_png(media_dir, &img.to_rgba8())
    {
        return vec![dest];
    }

    Vec::new()
}

#[cfg(not(windows))]
pub fn read_clipboard_images_or_files(_media_dir: &Path) -> Vec<PathBuf> {
    Vec::new()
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
}

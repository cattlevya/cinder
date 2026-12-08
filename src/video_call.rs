use egui::ColorImage;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tracing::{info, warn};
use whatsapp_rust::wacore::voip_control::VideoFrame;

const TARGET_WIDTH: u32 = 640;
const TARGET_HEIGHT: u32 = 360;
const TARGET_FPS: u32 = 15;
const TARGET_BITRATE: u32 = 550_000;
const H264_PROFILE_BASELINE: u32 = 66;
const MF_VIDEO_INTERLACE_PROGRESSIVE: u32 = 2;

/// Pure-Rust NV12 (BT.601 studio swing) to tight RGBA converter with configurable destination size.
pub fn nv12_to_rgba(nv12: &[u8], width: usize, height: usize, stride: usize) -> Option<Vec<u8>> {
    if width == 0 || height == 0 || stride < width {
        return None;
    }
    let uv_offset = stride.checked_mul(height)?;
    let uv_rows = height / 2;
    let needed = uv_offset.checked_add(stride.checked_mul(uv_rows)?)?;
    if nv12.len() < needed {
        return None;
    }
    let mut rgba = vec![255u8; width * height * 4];
    let uv_stride_bytes = width.div_ceil(2) * 2;
    for y in 0..height {
        let y_row = &nv12[y * stride..y * stride + width];
        let uv_row_base = uv_offset + (y / 2) * stride;
        let uv_row = if uv_row_base < nv12.len() {
            &nv12[uv_row_base..(uv_row_base + uv_stride_bytes).min(nv12.len())]
        } else {
            &[]
        };
        for x in 0..width {
            let y_val = y_row[x] as i32;
            let uv_x = (x / 2) * 2;
            let u = uv_row.get(uv_x).copied().unwrap_or(128) as i32 - 128;
            let v = uv_row.get(uv_x + 1).copied().unwrap_or(128) as i32 - 128;
            let c = y_val - 16;
            let r = ((298 * c + 409 * v + 128) >> 8).clamp(0, 255) as u8;
            let g = ((298 * c - 100 * u - 208 * v + 128) >> 8).clamp(0, 255) as u8;
            let b = ((298 * c + 516 * u + 128) >> 8).clamp(0, 255) as u8;
            let di = (y * width + x) * 4;
            rgba[di] = r;
            rgba[di + 1] = g;
            rgba[di + 2] = b;
            rgba[di + 3] = 255;
        }
    }
    Some(rgba)
}

/// Converts BGRA32 input buffer into NV12 plane (stride == width).
#[cfg(test)]
pub fn bgra_to_nv12(bgra: &[u8], width: usize, height: usize, src_stride: usize) -> Option<Vec<u8>> {
    if width == 0 || height == 0 || src_stride < width * 4 {
        return None;
    }
    let abs_stride = src_stride;
    if bgra.len() < height * abs_stride {
        return None;
    }
    let y_len = width * height;
    let uv_len = width * (height / 2);
    let mut out = vec![128u8; y_len + uv_len];
    for y in 0..height {
        let srow = &bgra[y * abs_stride..y * abs_stride + width * 4];
        for x in 0..width {
            let b = srow[x * 4] as i32;
            let g = srow[x * 4 + 1] as i32;
            let r = srow[x * 4 + 2] as i32;
            let yv = (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16).clamp(16, 235) as u8;
            out[y * width + x] = yv;
            if y % 2 == 0 && x % 2 == 0 && y + 1 < height {
                let u = (((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128).clamp(16, 240) as u8;
                let v = (((112 * r - 94 * g - 18 * b + 128) >> 8) + 128).clamp(16, 240) as u8;
                let uvi = y_len + (y / 2) * width + x;
                out[uvi] = u;
                out[uvi + 1] = v;
            }
        }
    }
    Some(out)
}

/// Applies quarter-turn rotation (`orientation` 0..3 -> 0/90/180/270 deg CW) and returns `ColorImage`.
pub fn rotate_rgba_to_color_image(
    rgba: Vec<u8>,
    width: usize,
    height: usize,
    orientation: u8,
) -> ColorImage {
    let q = orientation & 3;
    if q == 0 {
        return ColorImage::from_rgba_unmultiplied([width, height], &rgba);
    }
    let (out_w, out_h) = if q == 1 || q == 3 {
        (height, width)
    } else {
        (width, height)
    };
    let mut rotated = vec![255u8; out_w * out_h * 4];
    for y in 0..height {
        for x in 0..width {
            let (dx, dy) = match q {
                1 => (height - 1 - y, x),
                2 => (width - 1 - x, height - 1 - y),
                _ => (y, width - 1 - x),
            };
            let si = (y * width + x) * 4;
            let di = (dy * out_w + dx) * 4;
            rotated[di..di + 4].copy_from_slice(&rgba[si..si + 4]);
        }
    }
    ColorImage::from_rgba_unmultiplied([out_w, out_h], &rotated)
}

pub struct CallVideoBridge {
    pub local_frame: Arc<Mutex<Option<ColorImage>>>,
    pub remote_frames: Arc<Mutex<HashMap<String, ColorImage>>>,
    pub camera_enabled: Arc<AtomicBool>,
    pub force_keyframe: Arc<AtomicBool>,
    pub has_camera: bool,
    tx_rx: async_channel::Receiver<Vec<u8>>,
    rx_tx: async_channel::Sender<VideoFrame>,
    stop: Arc<AtomicBool>,
    cap_thread: Option<JoinHandle<()>>,
    dec_thread: Option<JoinHandle<()>>,
}

impl CallVideoBridge {
    pub fn start(egui_ctx: Option<egui::Context>, start_camera: bool) -> Self {
        let local_frame = Arc::new(Mutex::new(None));
        let remote_frames = Arc::new(Mutex::new(HashMap::new()));
        let camera_enabled = Arc::new(AtomicBool::new(start_camera));
        let force_keyframe = Arc::new(AtomicBool::new(true));
        let stop = Arc::new(AtomicBool::new(false));
        let (tx_tx, tx_rx) = async_channel::bounded::<Vec<u8>>(16);
        let (rx_tx, rx_rx) = async_channel::bounded::<VideoFrame>(32);

        #[cfg(windows)]
        let (has_camera, cap_thread) = {
            let (cam_tx, cam_rx) = std::sync::mpsc::channel::<bool>();
            let lf = Arc::clone(&local_frame);
            let ce = Arc::clone(&camera_enabled);
            let fk = Arc::clone(&force_keyframe);
            let st = Arc::clone(&stop);
            let ctx_c = egui_ctx.clone();
            let jh = std::thread::Builder::new()
                .name("wa-call-vcap".to_string())
                .spawn(move || {
                    win_mf::capture_and_encode_loop(tx_tx, lf, ce, fk, st, ctx_c, cam_tx);
                })
                .ok();
            let detected = cam_rx.recv_timeout(Duration::from_secs(3)).unwrap_or(false);
            (detected, jh)
        };

        #[cfg(not(windows))]
        let (has_camera, cap_thread) = {
            let _ = (tx_tx, start_camera);
            (false, None)
        };

        #[cfg(windows)]
        let dec_thread = {
            let rf = Arc::clone(&remote_frames);
            let st = Arc::clone(&stop);
            std::thread::Builder::new()
                .name("wa-call-vdec".to_string())
                .spawn(move || {
                    win_mf::decode_loop(rx_rx, rf, st, egui_ctx);
                })
                .ok()
        };

        #[cfg(not(windows))]
        let dec_thread = {
            let _ = rx_rx;
            None
        };

        Self {
            local_frame,
            remote_frames,
            camera_enabled,
            force_keyframe,
            has_camera,
            tx_rx,
            rx_tx,
            stop,
            cap_thread,
            dec_thread,
        }
    }

    pub fn video_source(&self) -> async_channel::Receiver<Vec<u8>> {
        self.tx_rx.clone()
    }

    pub fn video_sink(&self) -> async_channel::Sender<VideoFrame> {
        self.rx_tx.clone()
    }

    pub fn set_camera_enabled(&self, enabled: bool) {
        let prev = self.camera_enabled.swap(enabled, Ordering::SeqCst);
        if !enabled {
            if let Ok(mut g) = self.local_frame.lock() {
                *g = None;
            }
        } else if !prev {
            self.force_keyframe.store(true, Ordering::SeqCst);
        }
    }

    pub fn request_keyframe(&self) {
        self.force_keyframe.store(true, Ordering::SeqCst);
    }
}

impl Drop for CallVideoBridge {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.rx_tx.close();
        self.tx_rx.close();
        if let Some(h) = self.cap_thread.take() {
            let _ = h.join();
        }
        if let Some(h) = self.dec_thread.take() {
            let _ = h.join();
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CameraPreviewStatus {
    Starting,
    Live,
    NoCamera,
    Error(String),
}

/// Lightweight webcam viewfinder session for snapping a photo into chat.
pub struct CameraPreviewHandle {
    latest_frame: Arc<Mutex<Option<ColorImage>>>,
    frame_seq: Arc<AtomicU64>,
    status: Arc<Mutex<CameraPreviewStatus>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl CameraPreviewHandle {
    pub fn start(egui_ctx: Option<egui::Context>) -> Self {
        let latest_frame = Arc::new(Mutex::new(None));
        let frame_seq = Arc::new(AtomicU64::new(0));
        let status = Arc::new(Mutex::new(CameraPreviewStatus::Starting));
        let stop = Arc::new(AtomicBool::new(false));

        #[cfg(windows)]
        let thread = {
            let lf = Arc::clone(&latest_frame);
            let seq = Arc::clone(&frame_seq);
            let st = Arc::clone(&status);
            let sp = Arc::clone(&stop);
            std::thread::Builder::new()
                .name("wa-cam-photo".to_string())
                .spawn(move || {
                    win_mf::camera_preview_loop(lf, seq, st, sp, egui_ctx);
                })
                .ok()
        };

        #[cfg(not(windows))]
        let thread = {
            let _ = egui_ctx;
            if let Ok(mut g) = status.lock() {
                *g = CameraPreviewStatus::Error(
                    "Camera capture is only available on Windows.".to_string(),
                );
            }
            None
        };

        Self {
            latest_frame,
            frame_seq,
            status,
            stop,
            thread,
        }
    }

    pub fn latest_frame(&self) -> Option<ColorImage> {
        self.latest_frame.lock().ok().and_then(|g| g.clone())
    }

    pub fn latest_frame_if_newer(&self, seen_seq: &mut u64) -> Option<ColorImage> {
        let cur = self.frame_seq.load(Ordering::Acquire);
        if cur == 0 || cur == *seen_seq {
            return None;
        }
        let img = self.latest_frame()?;
        *seen_seq = cur;
        Some(img)
    }

    pub fn status(&self) -> CameraPreviewStatus {
        self.status
            .lock()
            .map(|g| g.clone())
            .unwrap_or(CameraPreviewStatus::NoCamera)
    }
}

impl Drop for CameraPreviewHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}

/// Returns a horizontally mirrored copy of `img` so saved selfie captures match mirrored viewfinders.
pub fn flip_color_image_horizontal(img: &ColorImage) -> ColorImage {
    let [w, h] = img.resolution();
    if w <= 1 || h == 0 {
        return img.clone();
    }
    let px = img.pixels();
    let mut out = Vec::with_capacity(w * h);
    for y in 0..h {
        let row = &px[y * w..(y + 1) * w];
        for x in (0..w).rev() {
            out.push(row[x]);
        }
    }
    ColorImage::new([w, h], out)
}

/// Encodes `img` to a timestamped JPEG inside `dir` and returns the written file path.
pub fn save_color_image_jpeg(img: &ColorImage, dir: &Path) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir)
        .map_err(|e| format!("Failed to prepare camera directory: {e}"))?;
    let [w, h] = img.resolution();
    if w == 0 || h == 0 {
        return Err("Captured camera frame is empty.".to_string());
    }
    let mut rgb = Vec::with_capacity(w * h * 3);
    for px in img.pixels() {
        rgb.push(px.r());
        rgb.push(px.g());
        rgb.push(px.b());
    }
    let buf = image::RgbImage::from_raw(w as u32, h as u32, rgb)
        .ok_or_else(|| "Invalid captured image dimensions.".to_string())?;
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let path = dir.join(format!("camera_{millis}.jpg"));
    image::DynamicImage::ImageRgb8(buf)
        .save_with_format(&path, image::ImageFormat::Jpeg)
        .map_err(|e| format!("Failed to save camera photo: {e}"))?;
    Ok(path)
}

#[cfg(windows)]
mod win_mf {
    use super::*;
    use std::ffi::c_void;
    use std::ptr::null_mut;

    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const CLSCTX_INPROC_SERVER: u32 = 1;
    const MF_VERSION: u32 = 0x0002_0070;
    const MF_SOURCE_READER_FIRST_VIDEO_STREAM: u32 = 0xFFFF_FFFC;
    const MF_E_TRANSFORM_NEED_MORE_INPUT: i32 = 0xC00D_6D72_u32 as i32;
    const MF_E_TRANSFORM_STREAM_CHANGE: i32 = 0xC00D_6D61_u32 as i32;
    const MFT_OUTPUT_STREAM_PROVIDES_SAMPLES: u32 = 0x0000_0100;
    const MFT_MESSAGE_NOTIFY_BEGIN_STREAMING: u32 = 0x1000_0000;
    const MFT_MESSAGE_NOTIFY_START_OF_STREAM: u32 = 0x1000_0003;
    const MFT_MESSAGE_COMMAND_FLUSH: u32 = 0x0000_0000;

    #[repr(C)]
    #[derive(Clone, Copy, PartialEq, Eq)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    const CLSID_MS_H264_ENCODER_MFT: Guid = Guid {
        data1: 0x6ca5_0344,
        data2: 0x051a,
        data3: 0x4ded,
        data4: [0x97, 0x79, 0xa4, 0x33, 0x05, 0x16, 0x5e, 0x35],
    };
    const CLSID_MS_H264_DECODER_MFT: Guid = Guid {
        data1: 0x62ce_7e72,
        data2: 0x4c71,
        data3: 0x4d20,
        data4: [0xb1, 0x5d, 0x45, 0x28, 0x31, 0xa8, 0x7d, 0x9d],
    };
    const IID_IMF_TRANSFORM: Guid = Guid {
        data1: 0xbf94_c121,
        data2: 0x5b05,
        data3: 0x4e6f,
        data4: [0x80, 0x00, 0xba, 0x59, 0x89, 0x61, 0x41, 0x4d],
    };
    const IID_IMF_MEDIA_SOURCE: Guid = Guid {
        data1: 0x279a_808d,
        data2: 0xaec7,
        data3: 0x40c8,
        data4: [0x9c, 0x6b, 0xa6, 0xb4, 0x92, 0xc7, 0x8a, 0x66],
    };
    const MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE: Guid = Guid {
        data1: 0xc60a_c5fe,
        data2: 0x252a,
        data3: 0x478f,
        data4: [0xa0, 0xef, 0xbc, 0x8f, 0xa5, 0xf7, 0xca, 0xd3],
    };
    const MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID: Guid = Guid {
        data1: 0x8ac3_587a,
        data2: 0x4ae7,
        data3: 0x42d8,
        data4: [0x99, 0xe0, 0x0a, 0x60, 0x13, 0xee, 0xf9, 0x0f],
    };
    const MF_MEDIA_TYPE_VIDEO: Guid = Guid {
        data1: 0x7364_6976,
        data2: 0x0000,
        data3: 0x0010,
        data4: [0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71],
    };
    const MF_VIDEO_FORMAT_H264: Guid = Guid {
        data1: 0x3436_3248,
        data2: 0x0000,
        data3: 0x0010,
        data4: [0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71],
    };
    const MF_VIDEO_FORMAT_NV12: Guid = Guid {
        data1: 0x3231_564e,
        data2: 0x0000,
        data3: 0x0010,
        data4: [0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71],
    };
    const MF_MT_MAJOR_TYPE: Guid = Guid {
        data1: 0x48eb_a18e,
        data2: 0xf8c9,
        data3: 0x4687,
        data4: [0xbf, 0x11, 0x0a, 0x74, 0xc9, 0xf9, 0x6a, 0x8f],
    };
    const MF_MT_SUBTYPE: Guid = Guid {
        data1: 0xf7e3_4c9a,
        data2: 0x42e8,
        data3: 0x4714,
        data4: [0xb7, 0x4b, 0xcb, 0x29, 0xd7, 0x2c, 0x35, 0xe5],
    };
    const MF_MT_FRAME_SIZE: Guid = Guid {
        data1: 0x1652_c33d,
        data2: 0xd6b2,
        data3: 0x4012,
        data4: [0xb8, 0x34, 0x72, 0x03, 0x08, 0x49, 0xa3, 0x7d],
    };
    const MF_MT_FRAME_RATE: Guid = Guid {
        data1: 0xc459_a2e8,
        data2: 0x3d2c,
        data3: 0x4e44,
        data4: [0xb1, 0x32, 0xfe, 0xe5, 0x15, 0x6c, 0x7b, 0xb0],
    };
    const MF_MT_INTERLACE_MODE: Guid = Guid {
        data1: 0xe272_4bb8,
        data2: 0xe676,
        data3: 0x4806,
        data4: [0xb4, 0xb2, 0xa8, 0xd6, 0xef, 0xb4, 0x4c, 0xcd],
    };
    const MF_MT_AVG_BITRATE: Guid = Guid {
        data1: 0x2033_2624,
        data2: 0xfb0d,
        data3: 0x4d9e,
        data4: [0xbd, 0x0d, 0xcb, 0xf6, 0x78, 0x6c, 0x10, 0x2e],
    };
    const MF_MT_MPEG2_PROFILE: Guid = Guid {
        data1: 0xad76_a80b,
        data2: 0x2d5c,
        data3: 0x4e0b,
        data4: [0xb3, 0x75, 0x64, 0xe5, 0x20, 0x13, 0x70, 0x36],
    };
    const MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING: Guid = Guid {
        data1: 0xfb39_4f3d,
        data2: 0xccf1,
        data3: 0x42ee,
        data4: [0xbb, 0xb3, 0xf9, 0xb8, 0x45, 0xd5, 0x68, 0x1d],
    };

    #[repr(C)]
    struct ComObject {
        lp_vtbl: *const *const c_void,
    }

    #[repr(C)]
    struct MftOutputStreamInfo {
        dw_flags: u32,
        cb_size: u32,
        cb_alignment: u32,
    }

    #[repr(C)]
    struct MftOutputDataBuffer {
        dw_stream_id: u32,
        p_sample: *mut c_void,
        dw_status: u32,
        p_events: *mut c_void,
    }

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(pv_reserved: *mut c_void, dw_co_init: u32) -> i32;
        fn CoUninitialize();
        fn CoCreateInstance(
            rclsid: *const Guid,
            p_unk_outer: *mut c_void,
            dw_cls_context: u32,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> i32;
        fn CoTaskMemFree(pv: *mut c_void);
    }

    #[link(name = "mfplat")]
    unsafe extern "system" {
        fn MFStartup(version: u32, dw_flags: u32) -> i32;
        fn MFShutdown() -> i32;
        fn MFCreateAttributes(pp_attrs: *mut *mut c_void, c_initial_size: u32) -> i32;
        fn MFCreateMediaType(pp_mf_type: *mut *mut c_void) -> i32;
        fn MFCreateSample(pp_sample: *mut *mut c_void) -> i32;
        fn MFCreateMemoryBuffer(cb_max_len: u32, pp_buffer: *mut *mut c_void) -> i32;
    }

    #[link(name = "mf")]
    unsafe extern "system" {
        fn MFEnumDeviceSources(
            p_attrs: *mut c_void,
            ppp_source_activate: *mut *mut *mut c_void,
            pc_source_activate: *mut u32,
        ) -> i32;
    }

    #[link(name = "mfreadwrite")]
    unsafe extern "system" {
        fn MFCreateSourceReaderFromMediaSource(
            p_source: *mut c_void,
            p_attrs: *mut c_void,
            pp_source_reader: *mut *mut c_void,
        ) -> i32;
    }

    unsafe fn vtable(obj: *mut c_void) -> *const *const c_void {
        unsafe { (*(obj as *const ComObject)).lp_vtbl }
    }

    unsafe fn com_release(obj: *mut c_void) {
        if !obj.is_null() {
            unsafe {
                let f: unsafe extern "system" fn(*mut c_void) -> u32 =
                    std::mem::transmute(*vtable(obj).add(2));
                let _ = f(obj);
            }
        }
    }

    unsafe fn media_source_shutdown(source: *mut c_void) {
        if !source.is_null() {
            unsafe {
                // IMFMediaSource::Shutdown sits at vtable slot 12 (IUnknown 3 + IMFMediaEventGenerator 4 + 5)
                let f: unsafe extern "system" fn(*mut c_void) -> i32 =
                    std::mem::transmute(*vtable(source).add(12));
                let _ = f(source);
            }
        }
    }

    unsafe fn attr_get_uint64(obj: *mut c_void, key: &Guid, out: &mut u64) -> i32 {
        unsafe {
            let f: unsafe extern "system" fn(*mut c_void, *const Guid, *mut u64) -> i32 =
                std::mem::transmute(*vtable(obj).add(8));
            f(obj, key, out)
        }
    }

    unsafe fn attr_get_guid(obj: *mut c_void, key: &Guid, out: &mut Guid) -> i32 {
        unsafe {
            let f: unsafe extern "system" fn(*mut c_void, *const Guid, *mut Guid) -> i32 =
                std::mem::transmute(*vtable(obj).add(10));
            f(obj, key, out)
        }
    }

    unsafe fn attr_set_uint32(obj: *mut c_void, key: &Guid, val: u32) -> i32 {
        unsafe {
            let f: unsafe extern "system" fn(*mut c_void, *const Guid, u32) -> i32 =
                std::mem::transmute(*vtable(obj).add(21));
            f(obj, key, val)
        }
    }

    unsafe fn attr_set_uint64(obj: *mut c_void, key: &Guid, val: u64) -> i32 {
        unsafe {
            let f: unsafe extern "system" fn(*mut c_void, *const Guid, u64) -> i32 =
                std::mem::transmute(*vtable(obj).add(22));
            f(obj, key, val)
        }
    }

    unsafe fn attr_set_guid(obj: *mut c_void, key: &Guid, val: &Guid) -> i32 {
        unsafe {
            let f: unsafe extern "system" fn(*mut c_void, *const Guid, *const Guid) -> i32 =
                std::mem::transmute(*vtable(obj).add(24));
            f(obj, key, val)
        }
    }

    unsafe fn activate_object(act: *mut c_void, iid: &Guid, out: *mut *mut c_void) -> i32 {
        unsafe {
            let f: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32 =
                std::mem::transmute(*vtable(act).add(33));
            f(act, iid, out)
        }
    }

    unsafe fn sample_set_time(sample: *mut c_void, t: i64) -> i32 {
        unsafe {
            let f: unsafe extern "system" fn(*mut c_void, i64) -> i32 =
                std::mem::transmute(*vtable(sample).add(36));
            f(sample, t)
        }
    }

    unsafe fn sample_set_duration(sample: *mut c_void, d: i64) -> i32 {
        unsafe {
            let f: unsafe extern "system" fn(*mut c_void, i64) -> i32 =
                std::mem::transmute(*vtable(sample).add(38));
            f(sample, d)
        }
    }

    unsafe fn sample_to_contiguous_buffer(sample: *mut c_void, out: *mut *mut c_void) -> i32 {
        unsafe {
            let f: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
                std::mem::transmute(*vtable(sample).add(41));
            f(sample, out)
        }
    }

    unsafe fn sample_add_buffer(sample: *mut c_void, buf: *mut c_void) -> i32 {
        unsafe {
            let f: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32 =
                std::mem::transmute(*vtable(sample).add(42));
            f(sample, buf)
        }
    }

    unsafe fn buffer_lock(
        buf: *mut c_void,
        data: *mut *mut u8,
        max_len: *mut u32,
        cur_len: *mut u32,
    ) -> i32 {
        unsafe {
            let f: unsafe extern "system" fn(*mut c_void, *mut *mut u8, *mut u32, *mut u32) -> i32 =
                std::mem::transmute(*vtable(buf).add(3));
            f(buf, data, max_len, cur_len)
        }
    }

    unsafe fn buffer_unlock(buf: *mut c_void) -> i32 {
        unsafe {
            let f: unsafe extern "system" fn(*mut c_void) -> i32 =
                std::mem::transmute(*vtable(buf).add(4));
            f(buf)
        }
    }

    unsafe fn buffer_set_current_length(buf: *mut c_void, len: u32) -> i32 {
        unsafe {
            let f: unsafe extern "system" fn(*mut c_void, u32) -> i32 =
                std::mem::transmute(*vtable(buf).add(6));
            f(buf, len)
        }
    }

    unsafe fn reader_get_current_media_type(
        reader: *mut c_void,
        idx: u32,
        out: *mut *mut c_void,
    ) -> i32 {
        unsafe {
            let f: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32 =
                std::mem::transmute(*vtable(reader).add(6));
            f(reader, idx, out)
        }
    }

    unsafe fn reader_set_current_media_type(
        reader: *mut c_void,
        idx: u32,
        mt: *mut c_void,
    ) -> i32 {
        unsafe {
            let f: unsafe extern "system" fn(*mut c_void, u32, *mut u32, *mut c_void) -> i32 =
                std::mem::transmute(*vtable(reader).add(7));
            f(reader, idx, null_mut(), mt)
        }
    }

    unsafe fn reader_read_sample(
        reader: *mut c_void,
        idx: u32,
        flags: u32,
        actual_idx: *mut u32,
        sample_flags: *mut u32,
        timestamp: *mut i64,
        sample: *mut *mut c_void,
    ) -> i32 {
        unsafe {
            let f: unsafe extern "system" fn(
                *mut c_void,
                u32,
                u32,
                *mut u32,
                *mut u32,
                *mut i64,
                *mut *mut c_void,
            ) -> i32 = std::mem::transmute(*vtable(reader).add(9));
            f(reader, idx, flags, actual_idx, sample_flags, timestamp, sample)
        }
    }

    unsafe fn mft_get_output_stream_info(
        mft: *mut c_void,
        id: u32,
        info: *mut MftOutputStreamInfo,
    ) -> i32 {
        unsafe {
            let f: unsafe extern "system" fn(*mut c_void, u32, *mut MftOutputStreamInfo) -> i32 =
                std::mem::transmute(*vtable(mft).add(7));
            f(mft, id, info)
        }
    }

    unsafe fn mft_get_output_available_type(
        mft: *mut c_void,
        id: u32,
        type_idx: u32,
        out: *mut *mut c_void,
    ) -> i32 {
        unsafe {
            let f: unsafe extern "system" fn(*mut c_void, u32, u32, *mut *mut c_void) -> i32 =
                std::mem::transmute(*vtable(mft).add(14));
            f(mft, id, type_idx, out)
        }
    }

    unsafe fn mft_set_input_type(mft: *mut c_void, id: u32, mt: *mut c_void, flags: u32) -> i32 {
        unsafe {
            let f: unsafe extern "system" fn(*mut c_void, u32, *mut c_void, u32) -> i32 =
                std::mem::transmute(*vtable(mft).add(15));
            f(mft, id, mt, flags)
        }
    }

    unsafe fn mft_set_output_type(mft: *mut c_void, id: u32, mt: *mut c_void, flags: u32) -> i32 {
        unsafe {
            let f: unsafe extern "system" fn(*mut c_void, u32, *mut c_void, u32) -> i32 =
                std::mem::transmute(*vtable(mft).add(16));
            f(mft, id, mt, flags)
        }
    }

    unsafe fn mft_process_message(mft: *mut c_void, msg: u32, param: usize) -> i32 {
        unsafe {
            let f: unsafe extern "system" fn(*mut c_void, u32, usize) -> i32 =
                std::mem::transmute(*vtable(mft).add(23));
            f(mft, msg, param)
        }
    }

    unsafe fn mft_process_input(mft: *mut c_void, id: u32, sample: *mut c_void, flags: u32) -> i32 {
        unsafe {
            let f: unsafe extern "system" fn(*mut c_void, u32, *mut c_void, u32) -> i32 =
                std::mem::transmute(*vtable(mft).add(24));
            f(mft, id, sample, flags)
        }
    }

    unsafe fn mft_process_output(
        mft: *mut c_void,
        flags: u32,
        count: u32,
        bufs: *mut MftOutputDataBuffer,
        status: *mut u32,
    ) -> i32 {
        unsafe {
            let f: unsafe extern "system" fn(
                *mut c_void,
                u32,
                u32,
                *mut MftOutputDataBuffer,
                *mut u32,
            ) -> i32 = std::mem::transmute(*vtable(mft).add(25));
            f(mft, flags, count, bufs, status)
        }
    }

    fn pack_u32_pair(hi: u32, lo: u32) -> u64 {
        ((hi as u64) << 32) | (lo as u64)
    }

    unsafe fn make_video_media_type(
        subtype: &Guid,
        w: u32,
        h: u32,
        fps: u32,
        bitrate: Option<u32>,
        profile: Option<u32>,
    ) -> *mut c_void {
        let mut mt: *mut c_void = null_mut();
        if unsafe { MFCreateMediaType(&mut mt) } < 0 || mt.is_null() {
            return null_mut();
        }
        unsafe {
            let _ = attr_set_guid(mt, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO);
            let _ = attr_set_guid(mt, &MF_MT_SUBTYPE, subtype);
            let _ = attr_set_uint64(mt, &MF_MT_FRAME_SIZE, pack_u32_pair(w, h));
            let _ = attr_set_uint64(mt, &MF_MT_FRAME_RATE, pack_u32_pair(fps, 1));
            let _ = attr_set_uint32(mt, &MF_MT_INTERLACE_MODE, MF_VIDEO_INTERLACE_PROGRESSIVE);
            if let Some(br) = bitrate {
                let _ = attr_set_uint32(mt, &MF_MT_AVG_BITRATE, br);
            }
            if let Some(p) = profile {
                let _ = attr_set_uint32(mt, &MF_MT_MPEG2_PROFILE, p);
            }
        }
        mt
    }

    unsafe fn make_sample_with_bytes(data: &[u8], pts_100ns: i64, dur_100ns: i64) -> *mut c_void {
        if data.is_empty() || data.len() > u32::MAX as usize {
            return null_mut();
        }
        let mut buf: *mut c_void = null_mut();
        let mut smp: *mut c_void = null_mut();
        if unsafe { MFCreateMemoryBuffer(data.len() as u32, &mut buf) } < 0 || buf.is_null() {
            return null_mut();
        }
        if unsafe { MFCreateSample(&mut smp) } < 0 || smp.is_null() {
            unsafe { com_release(buf) };
            return null_mut();
        }
        let mut ptr: *mut u8 = null_mut();
        let mut max_l = 0u32;
        if unsafe { buffer_lock(buf, &mut ptr, &mut max_l, null_mut()) } < 0 || ptr.is_null() {
            unsafe {
                com_release(buf);
                com_release(smp);
            }
            return null_mut();
        }
        let copy_len = data.len().min(max_l as usize);
        unsafe {
            std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, copy_len);
            let _ = buffer_unlock(buf);
            let _ = buffer_set_current_length(buf, copy_len as u32);
        }
        let add_hr = unsafe { sample_add_buffer(smp, buf) };
        unsafe { com_release(buf) };
        if add_hr < 0 {
            unsafe { com_release(smp) };
            return null_mut();
        }
        unsafe {
            let _ = sample_set_time(smp, pts_100ns);
            let _ = sample_set_duration(smp, dur_100ns);
        }
        smp
    }

    unsafe fn extract_sample_bytes(sample: *mut c_void) -> Option<Vec<u8>> {
        let mut buf: *mut c_void = null_mut();
        if unsafe { sample_to_contiguous_buffer(sample, &mut buf) } < 0 || buf.is_null() {
            return None;
        }
        let mut ptr: *mut u8 = null_mut();
        let mut cur_len = 0u32;
        let out = if unsafe { buffer_lock(buf, &mut ptr, null_mut(), &mut cur_len) } >= 0 {
            let res = if !ptr.is_null() && cur_len > 0 {
                let slice = unsafe { std::slice::from_raw_parts(ptr, cur_len as usize) };
                Some(slice.to_vec())
            } else {
                None
            };
            unsafe {
                let _ = buffer_unlock(buf);
            }
            res
        } else {
            None
        };
        unsafe { com_release(buf) };
        out
    }

    unsafe fn open_first_camera_reader() -> Option<(*mut c_void, *mut c_void, u32, u32)> {
        let mut enum_attrs: *mut c_void = null_mut();
        if unsafe { MFCreateAttributes(&mut enum_attrs, 1) } < 0 || enum_attrs.is_null() {
            return None;
        }
        unsafe {
            let _ = attr_set_guid(
                enum_attrs,
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
            );
        }
        let mut devices: *mut *mut c_void = null_mut();
        let mut count: u32 = 0;
        let hr = unsafe { MFEnumDeviceSources(enum_attrs, &mut devices, &mut count) };
        unsafe { com_release(enum_attrs) };
        if hr < 0 || count == 0 || devices.is_null() {
            if !devices.is_null() {
                for i in 0..count as usize {
                    let act = unsafe { *devices.add(i) };
                    if !act.is_null() {
                        unsafe { com_release(act) };
                    }
                }
                unsafe { CoTaskMemFree(devices as *mut c_void) };
            }
            return None;
        }

        let mut source: *mut c_void = null_mut();
        let first_act = unsafe { *devices };
        if !first_act.is_null() {
            let _ = unsafe { activate_object(first_act, &IID_IMF_MEDIA_SOURCE, &mut source) };
        }
        for i in 0..count as usize {
            let act = unsafe { *devices.add(i) };
            if !act.is_null() {
                unsafe { com_release(act) };
            }
        }
        unsafe { CoTaskMemFree(devices as *mut c_void) };
        if source.is_null() {
            return None;
        }

        let mut reader_attrs: *mut c_void = null_mut();
        if unsafe { MFCreateAttributes(&mut reader_attrs, 1) } >= 0 && !reader_attrs.is_null() {
            unsafe {
                let _ = attr_set_uint32(reader_attrs, &MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1);
            }
        }
        let mut reader: *mut c_void = null_mut();
        let rhr =
            unsafe { MFCreateSourceReaderFromMediaSource(source, reader_attrs, &mut reader) };
        if !reader_attrs.is_null() {
            unsafe { com_release(reader_attrs) };
        }
        if rhr < 0 || reader.is_null() {
            unsafe {
                media_source_shutdown(source);
                com_release(source);
            }
            return None;
        }

        let want = unsafe {
            make_video_media_type(
                &MF_VIDEO_FORMAT_NV12,
                TARGET_WIDTH,
                TARGET_HEIGHT,
                TARGET_FPS,
                None,
                None,
            )
        };
        if !want.is_null() {
            let _ = unsafe {
                reader_set_current_media_type(reader, MF_SOURCE_READER_FIRST_VIDEO_STREAM, want)
            };
            unsafe { com_release(want) };
        }

        let mut cur: *mut c_void = null_mut();
        let mut w = TARGET_WIDTH;
        let mut h = TARGET_HEIGHT;
        if unsafe {
            reader_get_current_media_type(reader, MF_SOURCE_READER_FIRST_VIDEO_STREAM, &mut cur)
        } >= 0
            && !cur.is_null()
        {
            let mut sz = 0u64;
            if unsafe { attr_get_uint64(cur, &MF_MT_FRAME_SIZE, &mut sz) } >= 0 {
                let cw = (sz >> 32) as u32;
                let ch = (sz & 0xFFFF_FFFF) as u32;
                if cw > 0 && ch > 0 {
                    w = cw;
                    h = ch;
                }
            }
            unsafe { com_release(cur) };
        }

        Some((source, reader, w, h))
    }

    unsafe fn create_h264_encoder(w: u32, h: u32) -> *mut c_void {
        let mut mft: *mut c_void = null_mut();
        if unsafe {
            CoCreateInstance(
                &CLSID_MS_H264_ENCODER_MFT,
                null_mut(),
                CLSCTX_INPROC_SERVER,
                &IID_IMF_TRANSFORM,
                &mut mft,
            )
        } < 0
            || mft.is_null()
        {
            return null_mut();
        }
        let out_mt = unsafe {
            make_video_media_type(
                &MF_VIDEO_FORMAT_H264,
                w,
                h,
                TARGET_FPS,
                Some(TARGET_BITRATE),
                Some(H264_PROFILE_BASELINE),
            )
        };
        let in_mt = unsafe {
            make_video_media_type(&MF_VIDEO_FORMAT_NV12, w, h, TARGET_FPS, None, None)
        };
        let ok = !out_mt.is_null()
            && !in_mt.is_null()
            && unsafe { mft_set_output_type(mft, 0, out_mt, 0) } >= 0
            && unsafe { mft_set_input_type(mft, 0, in_mt, 0) } >= 0;
        if !out_mt.is_null() {
            unsafe { com_release(out_mt) };
        }
        if !in_mt.is_null() {
            unsafe { com_release(in_mt) };
        }
        if !ok {
            unsafe { com_release(mft) };
            return null_mut();
        }
        unsafe {
            let _ = mft_process_message(mft, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
            let _ = mft_process_message(mft, MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
        }
        mft
    }

    pub fn capture_and_encode_loop(
        tx_tx: async_channel::Sender<Vec<u8>>,
        local_frame: Arc<Mutex<Option<ColorImage>>>,
        camera_enabled: Arc<AtomicBool>,
        force_keyframe: Arc<AtomicBool>,
        stop: Arc<AtomicBool>,
        egui_ctx: Option<egui::Context>,
        cam_ready_tx: std::sync::mpsc::Sender<bool>,
    ) {
        let co_ok = unsafe { CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED) } >= 0;
        let mf_ok = unsafe { MFStartup(MF_VERSION, 0) } >= 0;

        let Some((source, reader, w, h)) = (unsafe { open_first_camera_reader() }) else {
            info!("No webcam detected for video call; continuing receive-only");
            let _ = cam_ready_tx.send(false);
            unsafe {
                if mf_ok {
                    let _ = MFShutdown();
                }
                if co_ok {
                    CoUninitialize();
                }
            }
            return;
        };

        let _ = cam_ready_tx.send(true);
        let encoder = unsafe { create_h264_encoder(w, h) };
        let frame_dur_100ns = 10_000_000i64 / TARGET_FPS as i64;
        let frame_interval = Duration::from_millis(1000 / TARGET_FPS as u64);
        let mut pts_100ns: i64 = 0;
        let mut next_tick = Instant::now();
        let mut read_failures = 0u32;

        while !stop.load(Ordering::Relaxed) {
            let now = Instant::now();
            if now < next_tick {
                std::thread::sleep((next_tick - now).min(Duration::from_millis(20)));
                continue;
            }
            next_tick += frame_interval;
            if now.saturating_duration_since(next_tick) > frame_interval * 3 {
                next_tick = now + frame_interval;
            }
            if !camera_enabled.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(40));
                continue;
            }

            let mut actual_idx = 0u32;
            let mut flags = 0u32;
            let mut ts = 0i64;
            let mut sample: *mut c_void = null_mut();
            let hr = unsafe {
                reader_read_sample(
                    reader,
                    MF_SOURCE_READER_FIRST_VIDEO_STREAM,
                    0,
                    &mut actual_idx,
                    &mut flags,
                    &mut ts,
                    &mut sample,
                )
            };
            if hr < 0 {
                if !sample.is_null() {
                    unsafe { com_release(sample) };
                }
                read_failures = read_failures.saturating_add(1);
                if read_failures > 45 {
                    break;
                }
                continue;
            }
            if sample.is_null() {
                continue;
            }
            read_failures = 0;

            let raw_opt = unsafe { extract_sample_bytes(sample) };
            unsafe { com_release(sample) };
            let Some(nv12) = raw_opt else {
                continue;
            };
            if let Some(rgba) = nv12_to_rgba(&nv12, w as usize, h as usize, w as usize) {
                let frame_img =
                    ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
                if let Ok(mut g) = local_frame.lock() {
                    *g = Some(frame_img);
                }
                if let Some(ref c) = egui_ctx {
                    c.request_repaint();
                }
            }

            if encoder.is_null() {
                continue;
            }
            if force_keyframe.swap(false, Ordering::SeqCst) {
                unsafe {
                    let _ = mft_process_message(encoder, MFT_MESSAGE_COMMAND_FLUSH, 0);
                    let _ = mft_process_message(encoder, MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
                }
            }

            let enc_in = unsafe { make_sample_with_bytes(&nv12, pts_100ns, frame_dur_100ns) };
            pts_100ns += frame_dur_100ns;
            if enc_in.is_null() {
                continue;
            }
            let in_hr = unsafe { mft_process_input(encoder, 0, enc_in, 0) };
            unsafe { com_release(enc_in) };
            if in_hr < 0 {
                continue;
            }

            loop {
                let mut osi = MftOutputStreamInfo {
                    dw_flags: 0,
                    cb_size: 0,
                    cb_alignment: 0,
                };
                if unsafe { mft_get_output_stream_info(encoder, 0, &mut osi) } < 0 {
                    break;
                }
                let mut out_sample: *mut c_void = null_mut();
                if (osi.dw_flags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES) == 0 {
                    let sz = osi.cb_size.max(65_536);
                    let mut obuf: *mut c_void = null_mut();
                    if unsafe { MFCreateMemoryBuffer(sz, &mut obuf) } < 0 || obuf.is_null() {
                        break;
                    }
                    if unsafe { MFCreateSample(&mut out_sample) } < 0 || out_sample.is_null() {
                        unsafe { com_release(obuf) };
                        break;
                    }
                    unsafe {
                        let _ = sample_add_buffer(out_sample, obuf);
                        com_release(obuf);
                    }
                }
                let mut odb = MftOutputDataBuffer {
                    dw_stream_id: 0,
                    p_sample: out_sample,
                    dw_status: 0,
                    p_events: null_mut(),
                };
                let mut status = 0u32;
                let out_hr = unsafe { mft_process_output(encoder, 0, 1, &mut odb, &mut status) };
                if !odb.p_events.is_null() {
                    unsafe { com_release(odb.p_events) };
                }
                if out_hr == MF_E_TRANSFORM_NEED_MORE_INPUT || out_hr < 0 {
                    if !odb.p_sample.is_null() {
                        unsafe { com_release(odb.p_sample) };
                    }
                    break;
                }
                if !odb.p_sample.is_null() {
                    if let Some(au) = unsafe { extract_sample_bytes(odb.p_sample) }
                        && !au.is_empty()
                    {
                        let _ = tx_tx.try_send(au);
                    }
                    unsafe { com_release(odb.p_sample) };
                }
            }
        }

        if !encoder.is_null() {
            unsafe { com_release(encoder) };
        }
        unsafe {
            com_release(reader);
            media_source_shutdown(source);
            com_release(source);
            if mf_ok {
                let _ = MFShutdown();
            }
            if co_ok {
                CoUninitialize();
            }
        }
    }

    struct PerSenderDecoder {
        mft: *mut c_void,
        width: usize,
        height: usize,
        pts: i64,
    }

    impl PerSenderDecoder {
        unsafe fn new() -> Option<Self> {
            let mut mft: *mut c_void = null_mut();
            if unsafe {
                CoCreateInstance(
                    &CLSID_MS_H264_DECODER_MFT,
                    null_mut(),
                    CLSCTX_INPROC_SERVER,
                    &IID_IMF_TRANSFORM,
                    &mut mft,
                )
            } < 0
                || mft.is_null()
            {
                return None;
            }
            let in_mt = unsafe {
                make_video_media_type(
                    &MF_VIDEO_FORMAT_H264,
                    TARGET_WIDTH,
                    TARGET_HEIGHT,
                    TARGET_FPS,
                    None,
                    None,
                )
            };
            if in_mt.is_null() || unsafe { mft_set_input_type(mft, 0, in_mt, 0) } < 0 {
                if !in_mt.is_null() {
                    unsafe { com_release(in_mt) };
                }
                unsafe { com_release(mft) };
                return None;
            }
            unsafe { com_release(in_mt) };
            let mut dec = Self {
                mft,
                width: TARGET_WIDTH as usize,
                height: TARGET_HEIGHT as usize,
                pts: 0,
            };
            unsafe { dec.select_nv12_output() };
            unsafe {
                let _ = mft_process_message(dec.mft, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
                let _ = mft_process_message(dec.mft, MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
            }
            Some(dec)
        }

        unsafe fn select_nv12_output(&mut self) {
            for idx in 0..16u32 {
                let mut mt: *mut c_void = null_mut();
                if unsafe { mft_get_output_available_type(self.mft, 0, idx, &mut mt) } < 0
                    || mt.is_null()
                {
                    break;
                }
                let mut sub = Guid {
                    data1: 0,
                    data2: 0,
                    data3: 0,
                    data4: [0; 8],
                };
                if unsafe { attr_get_guid(mt, &MF_MT_SUBTYPE, &mut sub) } >= 0
                    && sub == MF_VIDEO_FORMAT_NV12
                {
                    if unsafe { mft_set_output_type(self.mft, 0, mt, 0) } >= 0 {
                        let mut sz = 0u64;
                        if unsafe { attr_get_uint64(mt, &MF_MT_FRAME_SIZE, &mut sz) } >= 0 {
                            let w = (sz >> 32) as usize;
                            let h = (sz & 0xFFFF_FFFF) as usize;
                            if w > 0 && h > 0 {
                                self.width = w;
                                self.height = h;
                            }
                        }
                        unsafe { com_release(mt) };
                        return;
                    }
                }
                unsafe { com_release(mt) };
            }
        }

        unsafe fn decode_au(&mut self, data: &[u8]) -> Option<(Vec<u8>, usize, usize)> {
            let smp = unsafe { make_sample_with_bytes(data, self.pts, 666_666) };
            self.pts += 666_666;
            if smp.is_null() {
                return None;
            }
            let hr = unsafe { mft_process_input(self.mft, 0, smp, 0) };
            unsafe { com_release(smp) };
            if hr < 0 {
                return None;
            }
            let mut latest: Option<(Vec<u8>, usize, usize)> = None;
            for _ in 0..4 {
                let mut osi = MftOutputStreamInfo {
                    dw_flags: 0,
                    cb_size: 0,
                    cb_alignment: 0,
                };
                if unsafe { mft_get_output_stream_info(self.mft, 0, &mut osi) } < 0 {
                    break;
                }
                let mut out_sample: *mut c_void = null_mut();
                if (osi.dw_flags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES) == 0 {
                    let sz = osi.cb_size.max((self.width * self.height * 3 / 2) as u32);
                    let mut obuf: *mut c_void = null_mut();
                    if unsafe { MFCreateMemoryBuffer(sz, &mut obuf) } < 0 || obuf.is_null() {
                        break;
                    }
                    if unsafe { MFCreateSample(&mut out_sample) } < 0 || out_sample.is_null() {
                        unsafe { com_release(obuf) };
                        break;
                    }
                    unsafe {
                        let _ = sample_add_buffer(out_sample, obuf);
                        com_release(obuf);
                    }
                }
                let mut odb = MftOutputDataBuffer {
                    dw_stream_id: 0,
                    p_sample: out_sample,
                    dw_status: 0,
                    p_events: null_mut(),
                };
                let mut status = 0u32;
                let ohr = unsafe { mft_process_output(self.mft, 0, 1, &mut odb, &mut status) };
                if !odb.p_events.is_null() {
                    unsafe { com_release(odb.p_events) };
                }
                if ohr == MF_E_TRANSFORM_STREAM_CHANGE {
                    if !odb.p_sample.is_null() {
                        unsafe { com_release(odb.p_sample) };
                    }
                    unsafe { self.select_nv12_output() };
                    continue;
                }
                if ohr == MF_E_TRANSFORM_NEED_MORE_INPUT || ohr < 0 {
                    if !odb.p_sample.is_null() {
                        unsafe { com_release(odb.p_sample) };
                    }
                    break;
                }
                if !odb.p_sample.is_null() {
                    if let Some(nv12) = unsafe { extract_sample_bytes(odb.p_sample) } {
                        latest = Some((nv12, self.width, self.height));
                    }
                    unsafe { com_release(odb.p_sample) };
                }
            }
            latest
        }
    }

    impl Drop for PerSenderDecoder {
        fn drop(&mut self) {
            unsafe { com_release(self.mft) };
        }
    }

    pub fn decode_loop(
        rx_rx: async_channel::Receiver<VideoFrame>,
        remote_frames: Arc<Mutex<HashMap<String, ColorImage>>>,
        stop: Arc<AtomicBool>,
        egui_ctx: Option<egui::Context>,
    ) {
        let co_ok = unsafe { CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED) } >= 0;
        let mf_ok = unsafe { MFStartup(MF_VERSION, 0) } >= 0;
        let mut decoders: HashMap<String, PerSenderDecoder> = HashMap::new();
        while !stop.load(Ordering::Relaxed) {
            let Ok(frame) = rx_rx.recv_blocking() else {
                break;
            };
            if frame.data.is_empty() {
                continue;
            }
            let key = frame
                .sender
                .as_ref()
                .map(|j| j.to_non_ad_string())
                .unwrap_or_else(|| "peer".to_string());
            if !decoders.contains_key(&key) {
                match unsafe { PerSenderDecoder::new() } {
                    Some(d) => {
                        decoders.insert(key.clone(), d);
                    }
                    None => {
                        warn!("CMSH264DecoderMFT unavailable on this PC");
                        continue;
                    }
                }
            }
            let Some(dec) = decoders.get_mut(&key) else {
                continue;
            };
            if let Some((nv12, w, h)) = unsafe { dec.decode_au(&frame.data) }
                && let Some(rgba) = nv12_to_rgba(&nv12, w, h, w)
            {
                let img = rotate_rgba_to_color_image(rgba, w, h, frame.orientation);
                if let Ok(mut g) = remote_frames.lock() {
                    g.insert(key, img);
                }
                if let Some(ref c) = egui_ctx {
                    c.request_repaint();
                }
            }
        }
        drop(decoders);
        unsafe {
            if mf_ok {
                let _ = MFShutdown();
            }
            if co_ok {
                CoUninitialize();
            }
        }
    }

    pub fn camera_preview_loop(
        latest_frame: Arc<Mutex<Option<ColorImage>>>,
        frame_seq: Arc<AtomicU64>,
        status: Arc<Mutex<CameraPreviewStatus>>,
        stop: Arc<AtomicBool>,
        egui_ctx: Option<egui::Context>,
    ) {
        let co_ok = unsafe { CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED) } >= 0;
        let mf_ok = unsafe { MFStartup(MF_VERSION, 0) } >= 0;

        let Some((source, reader, w, h)) = (unsafe { open_first_camera_reader() }) else {
            if let Ok(mut g) = status.lock() {
                *g = CameraPreviewStatus::NoCamera;
            }
            if let Some(ref c) = egui_ctx {
                c.request_repaint();
            }
            unsafe {
                if mf_ok {
                    let _ = MFShutdown();
                }
                if co_ok {
                    CoUninitialize();
                }
            }
            return;
        };

        if let Ok(mut g) = status.lock() {
            *g = CameraPreviewStatus::Live;
        }
        if let Some(ref c) = egui_ctx {
            c.request_repaint();
        }

        let frame_interval = Duration::from_millis(40);
        let mut next_tick = Instant::now();
        let mut read_failures = 0u32;

        while !stop.load(Ordering::Relaxed) {
            let now = Instant::now();
            if now < next_tick {
                std::thread::sleep((next_tick - now).min(Duration::from_millis(16)));
                continue;
            }
            next_tick += frame_interval;
            if now.saturating_duration_since(next_tick) > frame_interval * 3 {
                next_tick = now + frame_interval;
            }

            let mut actual_idx = 0u32;
            let mut flags = 0u32;
            let mut ts = 0i64;
            let mut sample: *mut c_void = null_mut();
            let hr = unsafe {
                reader_read_sample(
                    reader,
                    MF_SOURCE_READER_FIRST_VIDEO_STREAM,
                    0,
                    &mut actual_idx,
                    &mut flags,
                    &mut ts,
                    &mut sample,
                )
            };
            if hr < 0 {
                if !sample.is_null() {
                    unsafe { com_release(sample) };
                }
                read_failures = read_failures.saturating_add(1);
                if read_failures > 45 {
                    if let Ok(mut g) = status.lock() {
                        *g = CameraPreviewStatus::Error(
                            "Camera disconnected or stopped responding.".to_string(),
                        );
                    }
                    if let Some(ref c) = egui_ctx {
                        c.request_repaint();
                    }
                    break;
                }
                continue;
            }
            if sample.is_null() {
                continue;
            }
            read_failures = 0;

            let raw_opt = unsafe { extract_sample_bytes(sample) };
            unsafe { com_release(sample) };
            let Some(nv12) = raw_opt else {
                continue;
            };
            if let Some(rgba) = nv12_to_rgba(&nv12, w as usize, h as usize, w as usize) {
                let frame_img = ColorImage::from_rgba_unmultiplied(
                    [w as usize, h as usize],
                    &rgba,
                );
                if let Ok(mut g) = latest_frame.lock() {
                    *g = Some(frame_img);
                }
                frame_seq.fetch_add(1, Ordering::Release);
                if let Some(ref c) = egui_ctx {
                    c.request_repaint();
                }
            }
        }

        unsafe {
            com_release(reader);
            media_source_shutdown(source);
            com_release(source);
            if mf_ok {
                let _ = MFShutdown();
            }
            if co_ok {
                CoUninitialize();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nv12_to_rgba_and_bgra_round_trip_luma() {
        let w = 4usize;
        let h = 4usize;
        let bgra = vec![180u8; w * h * 4];
        let nv12 = bgra_to_nv12(&bgra, w, h, w * 4).expect("nv12 encode");
        assert_eq!(nv12.len(), w * h + w * (h / 2));
        let rgba = nv12_to_rgba(&nv12, w, h, w).expect("nv12 decode");
        assert_eq!(rgba.len(), w * h * 4);
        assert!((rgba[0] as i32 - 180).abs() <= 4);
    }

    #[test]
    fn orientation_rotation_swaps_dimensions_on_90_and_270() {
        let img0 = rotate_rgba_to_color_image(vec![255; 4 * 2 * 4], 4, 2, 0);
        assert_eq!(img0.resolution(), [4, 2]);
        let img90 = rotate_rgba_to_color_image(vec![255; 4 * 2 * 4], 4, 2, 1);
        assert_eq!(img90.resolution(), [2, 4]);
        let img180 = rotate_rgba_to_color_image(vec![255; 4 * 2 * 4], 4, 2, 2);
        assert_eq!(img180.resolution(), [4, 2]);
        let img270 = rotate_rgba_to_color_image(vec![255; 4 * 2 * 4], 4, 2, 3);
        assert_eq!(img270.resolution(), [2, 4]);
    }

    #[test]
    fn flip_and_save_camera_jpeg_roundtrip() {
        let mut pixels = Vec::new();
        // 2x2 image: [Red, Green; Blue, White]
        pixels.push(egui::Color32::from_rgb(220, 20, 20));
        pixels.push(egui::Color32::from_rgb(20, 220, 20));
        pixels.push(egui::Color32::from_rgb(20, 20, 220));
        pixels.push(egui::Color32::from_rgb(240, 240, 240));
        let img = ColorImage::new([2, 2], pixels);
        let flipped = flip_color_image_horizontal(&img);
        assert_eq!(flipped.resolution(), [2, 2]);
        assert_eq!(flipped.pixels()[0], egui::Color32::from_rgb(20, 220, 20));
        assert_eq!(flipped.pixels()[1], egui::Color32::from_rgb(220, 20, 20));

        let dir = std::env::temp_dir().join(format!("wa_cam_save_{}", std::process::id()));
        let saved = save_color_image_jpeg(&flipped, &dir).expect("save jpeg");
        assert!(saved.is_file());
        assert_eq!(saved.extension().and_then(|s| s.to_str()), Some("jpg"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

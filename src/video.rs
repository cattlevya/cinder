use egui::{ColorImage, TextureHandle, TextureOptions};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
#[cfg(windows)]
use std::time::Duration;

const LIGHTBOX_VIDEO_MAX_EDGE: u32 = 1280;

#[derive(Debug, Clone, Default)]
pub struct VideoPlayerSnapshot {
    pub position_secs: f64,
    pub duration_secs: f64,
    pub is_playing: bool,
    pub is_muted: bool,
    pub has_audio: bool,
    pub is_ended: bool,
    pub is_ready: bool,
    pub video_size: Option<(u32, u32)>,
    pub error: Option<String>,
}

enum PlayerCommand {
    Play,
    Pause,
    SetMuted(bool),
    Seek(f64),
    Stop,
}

pub struct VideoPlayerHandle {
    path: PathBuf,
    state: Arc<Mutex<VideoPlayerSnapshot>>,
    frame_slot: Arc<Mutex<Option<ColorImage>>>,
    texture: Option<TextureHandle>,
    cmd_tx: Sender<PlayerCommand>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl VideoPlayerHandle {
    pub fn open(
        path: PathBuf,
        auto_play: bool,
        looped: bool,
        start_muted: bool,
        ctx: egui::Context,
    ) -> Self {
        let state = Arc::new(Mutex::new(VideoPlayerSnapshot {
            is_playing: auto_play,
            is_muted: start_muted,
            ..Default::default()
        }));
        let frame_slot = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let (cmd_tx, cmd_rx) = channel::<PlayerCommand>();

        let worker_path = path.clone();
        let worker_state = Arc::clone(&state);
        let worker_frames = Arc::clone(&frame_slot);
        let worker_stop = Arc::clone(&stop);

        let worker = std::thread::Builder::new()
            .name("wa-video-player".to_string())
            .spawn(move || {
                run_player_worker(
                    worker_path,
                    auto_play,
                    looped,
                    start_muted,
                    ctx,
                    worker_state,
                    worker_frames,
                    worker_stop,
                    cmd_rx,
                );
            })
            .ok();

        Self {
            path,
            state,
            frame_slot,
            texture: None,
            cmd_tx,
            stop,
            worker,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn snapshot(&self) -> VideoPlayerSnapshot {
        self.state
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn play(&self) {
        if let Ok(mut st) = self.state.lock() {
            if st.error.is_some() {
                return;
            }
            if st.is_ended {
                st.is_ended = false;
                st.position_secs = 0.0;
                drop(st);
                let _ = self.cmd_tx.send(PlayerCommand::Seek(0.0));
                let _ = self.cmd_tx.send(PlayerCommand::Play);
                return;
            }
            st.is_playing = true;
        }
        let _ = self.cmd_tx.send(PlayerCommand::Play);
    }

    pub fn pause(&self) {
        if let Ok(mut st) = self.state.lock() {
            st.is_playing = false;
        }
        let _ = self.cmd_tx.send(PlayerCommand::Pause);
    }

    pub fn toggle_play(&self) {
        let playing = self.state.lock().is_ok_and(|g| g.is_playing);
        if playing {
            self.pause();
        } else {
            self.play();
        }
    }

    pub fn set_muted(&self, muted: bool) {
        if let Ok(mut st) = self.state.lock() {
            st.is_muted = muted;
        }
        let _ = self.cmd_tx.send(PlayerCommand::SetMuted(muted));
    }

    pub fn toggle_muted(&self) {
        let muted = self.state.lock().is_ok_and(|g| g.is_muted);
        self.set_muted(!muted);
    }

    pub fn seek(&self, secs: f64) {
        let clamped = if secs.is_finite() {
            secs.max(0.0)
        } else {
            0.0
        };
        if let Ok(mut st) = self.state.lock() {
            st.position_secs = if st.duration_secs > 0.0 {
                clamped.min(st.duration_secs)
            } else {
                clamped
            };
            st.is_ended = false;
        }
        let _ = self.cmd_tx.send(PlayerCommand::Seek(clamped));
    }

    pub fn poll_texture(&mut self, ctx: &egui::Context) -> Option<&TextureHandle> {
        let next_img = self
            .frame_slot
            .lock()
            .ok()
            .and_then(|mut slot| slot.take());
        if let Some(img) = next_img {
            if let Some(tex) = self.texture.as_mut() {
                tex.set(img, TextureOptions::LINEAR);
            } else {
                let handle = ctx.load_texture(
                    format!("wa_vid_{}", self.path.display()),
                    img,
                    TextureOptions::LINEAR,
                );
                self.texture = Some(handle);
            }
        }
        self.texture.as_ref()
    }
}

impl Drop for VideoPlayerHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.cmd_tx.send(PlayerCommand::Stop);
        // Drop JoinHandle so UI never stalls waiting on synchronous Media Foundation teardown.
        let _ = self.worker.take();
    }
}

pub(crate) fn bgra_frame_to_color_image(
    raw: &[u8],
    width: u32,
    height: u32,
    stride: i32,
    rotation_deg: u32,
    max_edge: u32,
) -> Option<ColorImage> {
    if width == 0 || height == 0 {
        return None;
    }
    let abs_stride = if stride == 0 {
        (width as usize).checked_mul(4)?
    } else {
        stride.unsigned_abs() as usize
    };
    let min_row_bytes = (width as usize).checked_mul(4)?;
    if abs_stride < min_row_bytes {
        return None;
    }
    let needed = (height as usize)
        .checked_sub(1)?
        .checked_mul(abs_stride)?
        .checked_add(min_row_bytes)?;
    if raw.len() < needed {
        return None;
    }

    let rot = rotation_deg % 360;
    let (rot_w, rot_h) = if rot == 90 || rot == 270 {
        (height, width)
    } else {
        (width, height)
    };

    let cap = max_edge.max(1);
    let (out_w, out_h) = if rot_w.max(rot_h) > cap {
        let scale = cap as f64 / rot_w.max(rot_h) as f64;
        (
            ((rot_w as f64 * scale).round() as u32).max(1),
            ((rot_h as f64 * scale).round() as u32).max(1),
        )
    } else {
        (rot_w, rot_h)
    };

    let mut pixels = vec![egui::Color32::TRANSPARENT; (out_w as usize) * (out_h as usize)];
    let bottom_up = stride < 0;

    for oy in 0..out_h {
        let ry = ((oy as u64 * rot_h as u64) / out_h as u64) as u32;
        for ox in 0..out_w {
            let rx = ((ox as u64 * rot_w as u64) / out_w as u64) as u32;
            let (sx, sy) = match rot {
                90 => (ry, height - 1 - rx),
                180 => (width - 1 - rx, height - 1 - ry),
                270 => (width - 1 - ry, rx),
                _ => (rx, ry),
            };
            let src_row = if bottom_up { height - 1 - sy } else { sy };
            let src_off = src_row as usize * abs_stride + sx as usize * 4;
            pixels[oy as usize * out_w as usize + ox as usize] =
                egui::Color32::from_rgb(raw[src_off + 2], raw[src_off + 1], raw[src_off]);
        }
    }

    Some(ColorImage::new([out_w as usize, out_h as usize], pixels))
}

#[cfg(not(windows))]
#[allow(clippy::too_many_arguments)]
fn run_player_worker(
    _path: PathBuf,
    _auto_play: bool,
    _looped: bool,
    _start_muted: bool,
    ctx: egui::Context,
    state: Arc<Mutex<VideoPlayerSnapshot>>,
    _frame_slot: Arc<Mutex<Option<ColorImage>>>,
    _stop: Arc<AtomicBool>,
    _cmd_rx: std::sync::mpsc::Receiver<PlayerCommand>,
) {
    if let Ok(mut st) = state.lock() {
        st.is_playing = false;
        st.error = Some("In-app video playback is only supported on Windows.".to_string());
    }
    ctx.request_repaint();
}

#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
fn run_player_worker(
    path: PathBuf,
    auto_play: bool,
    looped: bool,
    start_muted: bool,
    ctx: egui::Context,
    state: Arc<Mutex<VideoPlayerSnapshot>>,
    frame_slot: Arc<Mutex<Option<ColorImage>>>,
    stop: Arc<AtomicBool>,
    cmd_rx: std::sync::mpsc::Receiver<PlayerCommand>,
) {
    mf_player::run(
        path,
        auto_play,
        looped,
        start_muted,
        ctx,
        state,
        frame_slot,
        stop,
        cmd_rx,
    );
}

#[cfg(windows)]
mod mf_player {
    use super::*;
    use core::ffi::c_void;
    use std::collections::VecDeque;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::{null, null_mut};
    use std::time::Instant;

    const MF_SDK_VERSION: u32 = 2;
    const MF_API_VERSION: u32 = 0x0070;
    const MF_VERSION: u32 = (MF_SDK_VERSION << 16) | MF_API_VERSION;
    const MFSTARTUP_LITE: u32 = 0x1;

    const MF_SOURCE_READER_MEDIASOURCE: u32 = 0xFFFF_FFFF;
    const MF_SOURCE_READERF_ERROR: u32 = 0x1;
    const MF_SOURCE_READERF_ENDOFSTREAM: u32 = 0x2;
    const MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED: u32 = 0x20;

    const VT_EMPTY: u16 = 0;
    const VT_I8: u16 = 20;
    const VT_UI8: u16 = 21;

    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const RPC_E_CHANGED_MODE: i32 = -2147417850_i32;

    #[repr(C)]
    #[derive(Clone, Copy, PartialEq, Eq)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    const GUID_NULL: Guid = Guid {
        data1: 0,
        data2: 0,
        data3: 0,
        data4: [0; 8],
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
    const MF_MT_DEFAULT_STRIDE: Guid = Guid {
        data1: 0x644b_4e48,
        data2: 0x1e02,
        data3: 0x4516,
        data4: [0xb0, 0xeb, 0xc0, 0x1c, 0xa9, 0xd4, 0x9a, 0xc6],
    };
    const MF_MT_VIDEO_ROTATION: Guid = Guid {
        data1: 0xc380_465d,
        data2: 0x2271,
        data3: 0x428c,
        data4: [0x9b, 0x83, 0xec, 0xea, 0x3b, 0x4a, 0x85, 0xc1],
    };
    const MF_MT_AUDIO_NUM_CHANNELS: Guid = Guid {
        data1: 0x37e4_8bf5,
        data2: 0x645e,
        data3: 0x4c5b,
        data4: [0x89, 0xde, 0xad, 0xa9, 0xe2, 0x9b, 0x69, 0x6a],
    };
    const MF_MT_AUDIO_SAMPLES_PER_SECOND: Guid = Guid {
        data1: 0x5fae_eae7,
        data2: 0x0290,
        data3: 0x4c31,
        data4: [0x9e, 0x8a, 0xc5, 0x34, 0xf6, 0x8d, 0x9d, 0xba],
    };
    const MF_MT_AUDIO_BITS_PER_SAMPLE: Guid = Guid {
        data1: 0xf2de_b57f,
        data2: 0x40fa,
        data3: 0x4764,
        data4: [0xaa, 0x33, 0xed, 0x4f, 0x2d, 0x1f, 0xf6, 0x69],
    };
    const MF_MEDIA_TYPE_VIDEO: Guid = Guid {
        data1: 0x7364_6976,
        data2: 0x0000,
        data3: 0x0010,
        data4: [0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71],
    };
    const MF_MEDIA_TYPE_AUDIO: Guid = Guid {
        data1: 0x7364_7561,
        data2: 0x0000,
        data3: 0x0010,
        data4: [0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71],
    };
    const MF_VIDEO_FORMAT_RGB32: Guid = Guid {
        data1: 22,
        data2: 0x0000,
        data3: 0x0010,
        data4: [0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71],
    };
    const MF_AUDIO_FORMAT_PCM: Guid = Guid {
        data1: 1,
        data2: 0x0000,
        data3: 0x0010,
        data4: [0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71],
    };
    const MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING: Guid = Guid {
        data1: 0xfb39_4f3d,
        data2: 0xccf1,
        data3: 0x42ee,
        data4: [0xbb, 0xb3, 0xf9, 0xb8, 0x45, 0xd5, 0x68, 0x1d],
    };
    const MF_PD_DURATION: Guid = Guid {
        data1: 0x6c99_0d33,
        data2: 0xbb8e,
        data3: 0x477a,
        data4: [0x85, 0x98, 0x0d, 0x5d, 0x96, 0xfc, 0xd8, 0x8a],
    };

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub(super) struct PropVariant {
        vt: u16,
        w_reserved1: u16,
        w_reserved2: u16,
        w_reserved3: u16,
        val_i64: i64,
        pad: u64,
    }

    impl PropVariant {
        fn empty() -> Self {
            Self {
                vt: VT_EMPTY,
                w_reserved1: 0,
                w_reserved2: 0,
                w_reserved3: 0,
                val_i64: 0,
                pad: 0,
            }
        }

        fn i8_val(v: i64) -> Self {
            Self {
                vt: VT_I8,
                w_reserved1: 0,
                w_reserved2: 0,
                w_reserved3: 0,
                val_i64: v,
                pad: 0,
            }
        }
    }

    #[repr(C)]
    struct ComObject {
        lp_vtbl: *const *const c_void,
    }

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(pv_reserved: *mut c_void, dw_co_init: u32) -> i32;
        fn CoUninitialize();
        fn PropVariantClear(pvar: *mut PropVariant) -> i32;
    }

    #[link(name = "mfplat")]
    unsafe extern "system" {
        fn MFStartup(version: u32, dw_flags: u32) -> i32;
        fn MFShutdown() -> i32;
        fn MFCreateAttributes(pp_attrs: *mut *mut c_void, c_initial_size: u32) -> i32;
        fn MFCreateMediaType(pp_mf_type: *mut *mut c_void) -> i32;
    }

    #[link(name = "mfreadwrite")]
    unsafe extern "system" {
        fn MFCreateSourceReaderFromURL(
            pwsz_url: *const u16,
            p_attributes: *mut c_void,
            pp_source_reader: *mut *mut c_void,
        ) -> i32;
    }

    unsafe fn vtable(obj: *mut c_void) -> *const *const c_void {
        unsafe { (*(obj as *const ComObject)).lp_vtbl }
    }

    unsafe fn com_release(obj: *mut c_void) {
        if obj.is_null() {
            return;
        }
        unsafe {
            let f: unsafe extern "system" fn(*mut c_void) -> u32 =
                std::mem::transmute(*vtable(obj).add(2));
            let _ = f(obj);
        }
    }

    // IMFAttributes vtable slots (0..2 IUnknown):
    // 7: GetUINT32, 8: GetUINT64, 10: GetGUID, 21: SetUINT32, 24: SetGUID
    unsafe fn attr_get_uint32(obj: *mut c_void, key: &Guid, out: &mut u32) -> i32 {
        unsafe {
            let f: unsafe extern "system" fn(*mut c_void, *const Guid, *mut u32) -> i32 =
                std::mem::transmute(*vtable(obj).add(7));
            f(obj, key, out)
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

    unsafe fn attr_set_guid(obj: *mut c_void, key: &Guid, val: &Guid) -> i32 {
        unsafe {
            let f: unsafe extern "system" fn(*mut c_void, *const Guid, *const Guid) -> i32 =
                std::mem::transmute(*vtable(obj).add(24));
            f(obj, key, val)
        }
    }

    // IMFSample inherits IUnknown (3) + IMFAttributes (30) = 33 slots:
    // 41: ConvertToContiguousBuffer
    unsafe fn sample_to_contiguous_buffer(
        sample: *mut c_void,
        out_buf: *mut *mut c_void,
    ) -> i32 {
        unsafe {
            let f: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
                std::mem::transmute(*vtable(sample).add(41));
            f(sample, out_buf)
        }
    }

    // IMFMediaBuffer inherits IUnknown (3):
    // 3: Lock, 4: Unlock
    unsafe fn buffer_lock(
        buf: *mut c_void,
        data: *mut *mut u8,
        max_len: *mut u32,
        cur_len: *mut u32,
    ) -> i32 {
        unsafe {
            let f: unsafe extern "system" fn(
                *mut c_void,
                *mut *mut u8,
                *mut u32,
                *mut u32,
            ) -> i32 = std::mem::transmute(*vtable(buf).add(3));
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

    // IMFSourceReader inherits IUnknown (3):
    // 4: SetStreamSelection, 5: GetNativeMediaType, 6: GetCurrentMediaType,
    // 7: SetCurrentMediaType, 8: SetCurrentPosition, 9: ReadSample,
    // 10: Flush, 12: GetPresentationAttribute
    unsafe fn reader_set_stream_selection(
        reader: *mut c_void,
        idx: u32,
        selected: i32,
    ) -> i32 {
        unsafe {
            let f: unsafe extern "system" fn(*mut c_void, u32, i32) -> i32 =
                std::mem::transmute(*vtable(reader).add(4));
            f(reader, idx, selected)
        }
    }

    unsafe fn reader_get_native_media_type(
        reader: *mut c_void,
        idx: u32,
        type_idx: u32,
        out_type: *mut *mut c_void,
    ) -> i32 {
        unsafe {
            let f: unsafe extern "system" fn(*mut c_void, u32, u32, *mut *mut c_void) -> i32 =
                std::mem::transmute(*vtable(reader).add(5));
            f(reader, idx, type_idx, out_type)
        }
    }

    unsafe fn reader_get_current_media_type(
        reader: *mut c_void,
        idx: u32,
        out_type: *mut *mut c_void,
    ) -> i32 {
        unsafe {
            let f: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32 =
                std::mem::transmute(*vtable(reader).add(6));
            f(reader, idx, out_type)
        }
    }

    unsafe fn reader_set_current_media_type(
        reader: *mut c_void,
        idx: u32,
        media_type: *mut c_void,
    ) -> i32 {
        unsafe {
            let f: unsafe extern "system" fn(*mut c_void, u32, *mut u32, *mut c_void) -> i32 =
                std::mem::transmute(*vtable(reader).add(7));
            f(reader, idx, null_mut(), media_type)
        }
    }

    unsafe fn reader_set_current_position(
        reader: *mut c_void,
        time_format: &Guid,
        position: &PropVariant,
    ) -> i32 {
        unsafe {
            let f: unsafe extern "system" fn(*mut c_void, *const Guid, *const PropVariant) -> i32 =
                std::mem::transmute(*vtable(reader).add(8));
            f(reader, time_format, position)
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

    unsafe fn reader_get_presentation_attribute(
        reader: *mut c_void,
        idx: u32,
        attr_guid: &Guid,
        out_var: *mut PropVariant,
    ) -> i32 {
        unsafe {
            let f: unsafe extern "system" fn(
                *mut c_void,
                u32,
                *const Guid,
                *mut PropVariant,
            ) -> i32 = std::mem::transmute(*vtable(reader).add(12));
            f(reader, idx, attr_guid, out_var)
        }
    }

    const WAVE_FORMAT_PCM: u16 = 1;
    const WAVE_MAPPER: u32 = 0xFFFF_FFFF;
    const CALLBACK_EVENT: u32 = 0x0005_0000;
    const WHDR_DONE: u32 = 0x0000_0001;
    const WHDR_PREPARED: u32 = 0x0000_0002;
    const MMSYSERR_NOERROR: u32 = 0;

    #[repr(C, packed(1))]
    #[derive(Clone, Copy)]
    struct WaveFormatEx {
        w_format_tag: u16,
        n_channels: u16,
        n_samples_per_sec: u32,
        n_avg_bytes_per_sec: u32,
        n_block_align: u16,
        w_bits_per_sample: u16,
        cb_size: u16,
    }

    #[repr(C)]
    struct WaveHdr {
        lp_data: *mut u8,
        dw_buffer_length: u32,
        dw_bytes_recorded: u32,
        dw_user: usize,
        dw_flags: u32,
        dw_loops: u32,
        lp_next: *mut WaveHdr,
        reserved: usize,
    }

    #[link(name = "winmm")]
    unsafe extern "system" {
        fn waveOutOpen(
            phwo: *mut isize,
            u_device_id: u32,
            pwfx: *const WaveFormatEx,
            dw_callback: usize,
            dw_instance: usize,
            fdw_open: u32,
        ) -> u32;
        fn waveOutPrepareHeader(hwo: isize, pwh: *mut WaveHdr, cbwh: u32) -> u32;
        fn waveOutUnprepareHeader(hwo: isize, pwh: *mut WaveHdr, cbwh: u32) -> u32;
        fn waveOutWrite(hwo: isize, pwh: *mut WaveHdr, cbwh: u32) -> u32;
        fn waveOutReset(hwo: isize) -> u32;
        fn waveOutClose(hwo: isize) -> u32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateEventW(
            lp_event_attributes: *mut c_void,
            b_manual_reset: i32,
            b_initial_state: i32,
            lp_name: *const u16,
        ) -> isize;
        fn WaitForSingleObject(h_handle: isize, dw_milliseconds: u32) -> u32;
        fn CloseHandle(h_object: isize) -> i32;
    }

    struct AudioSlot {
        hdr: *mut WaveHdr,
        buf: Vec<u8>,
        in_flight: bool,
    }

    impl Drop for AudioSlot {
        fn drop(&mut self) {
            if !self.hdr.is_null() {
                unsafe {
                    drop(Box::from_raw(self.hdr));
                }
                self.hdr = null_mut();
            }
        }
    }

    impl AudioSlot {
        fn new() -> Self {
            Self {
                hdr: Box::into_raw(Box::new(WaveHdr {
                    lp_data: null_mut(),
                    dw_buffer_length: 0,
                    dw_bytes_recorded: 0,
                    dw_user: 0,
                    dw_flags: 0,
                    dw_loops: 0,
                    lp_next: null_mut(),
                    reserved: 0,
                })),
                buf: Vec::new(),
                in_flight: false,
            }
        }

        fn hdr_ptr(&self) -> *mut WaveHdr {
            self.hdr
        }

        unsafe fn read_flags(&self) -> u32 {
            unsafe { std::ptr::read_volatile(std::ptr::addr_of!((*self.hdr).dw_flags)) }
        }
    }

    struct WaveOutDevice {
        hwo: isize,
        ev: isize,
        slots: Vec<AudioSlot>,
    }

    impl WaveOutDevice {
        fn open(channels: u16, sample_rate: u32, bits: u16) -> Option<Self> {
            let block_align = channels.saturating_mul(bits / 8).max(2);
            let fmt = WaveFormatEx {
                w_format_tag: WAVE_FORMAT_PCM,
                n_channels: channels,
                n_samples_per_sec: sample_rate,
                n_avg_bytes_per_sec: sample_rate.saturating_mul(u32::from(block_align)),
                n_block_align: block_align,
                w_bits_per_sample: bits,
                cb_size: 0,
            };
            let ev = unsafe { CreateEventW(null_mut(), 0, 0, null()) };
            let mut hwo: isize = 0;
            let res = unsafe {
                waveOutOpen(
                    &mut hwo,
                    WAVE_MAPPER,
                    &fmt,
                    ev as usize,
                    0,
                    if ev != 0 { CALLBACK_EVENT } else { 0 },
                )
            };
            if res != MMSYSERR_NOERROR || hwo == 0 {
                if ev != 0 {
                    unsafe {
                        let _ = CloseHandle(ev);
                    }
                }
                return None;
            }
            let slots = (0..12).map(|_| AudioSlot::new()).collect();
            Some(Self { hwo, ev, slots })
        }

        fn reclaim_done(&mut self) -> usize {
            let hdr_size = std::mem::size_of::<WaveHdr>() as u32;
            let mut busy = 0usize;
            for slot in &mut self.slots {
                if slot.in_flight {
                    let flags = unsafe { slot.read_flags() };
                    if (flags & WHDR_DONE) != 0 {
                        unsafe {
                            let _ = waveOutUnprepareHeader(
                                self.hwo,
                                slot.hdr_ptr(),
                                hdr_size,
                            );
                        }
                        slot.in_flight = false;
                    } else {
                        busy += 1;
                    }
                }
            }
            busy
        }

        fn can_queue_more(&mut self) -> bool {
            self.reclaim_done() < 8
        }

        fn wait_for_slot(&self, timeout_ms: u32) {
            if self.ev != 0 {
                let _ = unsafe { WaitForSingleObject(self.ev, timeout_ms) };
            } else {
                std::thread::sleep(Duration::from_millis(u64::from(timeout_ms.min(20))));
            }
        }

        fn write_pcm(&mut self, pcm: &[u8], muted: bool) {
            if pcm.is_empty() {
                return;
            }
            self.reclaim_done();
            let Some(slot) = self.slots.iter_mut().find(|s| !s.in_flight) else {
                return;
            };
            slot.buf.resize(pcm.len(), 0);
            if muted {
                slot.buf.fill(0);
            } else {
                slot.buf.copy_from_slice(pcm);
            }
            unsafe {
                let hdr = &mut *slot.hdr_ptr();
                hdr.lp_data = slot.buf.as_mut_ptr();
                hdr.dw_buffer_length = slot.buf.len() as u32;
                hdr.dw_bytes_recorded = 0;
                hdr.dw_flags = 0;
            }
            let hdr_size = std::mem::size_of::<WaveHdr>() as u32;
            unsafe {
                if waveOutPrepareHeader(self.hwo, slot.hdr_ptr(), hdr_size)
                    == MMSYSERR_NOERROR
                {
                    if waveOutWrite(self.hwo, slot.hdr_ptr(), hdr_size) == MMSYSERR_NOERROR
                    {
                        slot.in_flight = true;
                    } else {
                        let _ =
                            waveOutUnprepareHeader(self.hwo, slot.hdr_ptr(), hdr_size);
                    }
                }
            }
        }

        fn reset(&mut self) {
            let hdr_size = std::mem::size_of::<WaveHdr>() as u32;
            unsafe {
                let _ = waveOutReset(self.hwo);
            }
            for slot in &mut self.slots {
                let flags = unsafe { slot.read_flags() };
                if slot.in_flight || (flags & WHDR_PREPARED) != 0 {
                    unsafe {
                        let _ = waveOutUnprepareHeader(
                            self.hwo,
                            slot.hdr_ptr(),
                            hdr_size,
                        );
                    }
                }
                slot.in_flight = false;
            }
        }
    }

    impl Drop for WaveOutDevice {
        fn drop(&mut self) {
            self.reset();
            unsafe {
                let _ = waveOutClose(self.hwo);
                if self.ev != 0 {
                    let _ = CloseHandle(self.ev);
                }
            }
        }
    }

    struct SourceReaderGuard {
        ptr: *mut c_void,
    }

    impl Drop for SourceReaderGuard {
        fn drop(&mut self) {
            unsafe { com_release(self.ptr) };
        }
    }

    struct VideoStreamInfo {
        idx: u32,
        width: u32,
        height: u32,
        stride: i32,
        rotation: u32,
    }

    struct DecodedVideoFrame {
        pts_100ns: i64,
        img: ColorImage,
    }

    unsafe fn query_video_geometry(
        reader: *mut c_void,
        video_idx: u32,
    ) -> Option<(u32, u32, i32)> {
        let mut cur_type: *mut c_void = null_mut();
        if unsafe { reader_get_current_media_type(reader, video_idx, &mut cur_type) } < 0
            || cur_type.is_null()
        {
            return None;
        }
        let mut frame_size = 0u64;
        let ok = unsafe { attr_get_uint64(cur_type, &MF_MT_FRAME_SIZE, &mut frame_size) } >= 0;
        let mut stride_raw = 0u32;
        let has_stride =
            unsafe { attr_get_uint32(cur_type, &MF_MT_DEFAULT_STRIDE, &mut stride_raw) } >= 0;
        unsafe { com_release(cur_type) };
        if !ok {
            return None;
        }
        let width = (frame_size >> 32) as u32;
        let height = (frame_size & 0xFFFF_FFFF) as u32;
        if width == 0 || height == 0 {
            return None;
        }
        let stride = if has_stride {
            stride_raw as i32
        } else {
            (width * 4) as i32
        };
        Some((width, height, stride))
    }

    unsafe fn query_video_rotation(reader: *mut c_void, video_idx: u32) -> u32 {
        let mut native: *mut c_void = null_mut();
        if unsafe { reader_get_native_media_type(reader, video_idx, 0, &mut native) } < 0
            || native.is_null()
        {
            return 0;
        }
        let mut rot = 0u32;
        let _ = unsafe { attr_get_uint32(native, &MF_MT_VIDEO_ROTATION, &mut rot) };
        unsafe { com_release(native) };
        rot % 360
    }

    unsafe fn read_next_video_frame(
        reader: *mut c_void,
        vinfo: &mut VideoStreamInfo,
    ) -> Result<Option<DecodedVideoFrame>, String> {
        loop {
            let mut actual_idx = 0u32;
            let mut flags = 0u32;
            let mut pts_100ns = 0i64;
            let mut sample: *mut c_void = null_mut();
            let hr = unsafe {
                reader_read_sample(
                    reader,
                    vinfo.idx,
                    0,
                    &mut actual_idx,
                    &mut flags,
                    &mut pts_100ns,
                    &mut sample,
                )
            };
            if hr < 0 {
                if !sample.is_null() {
                    unsafe { com_release(sample) };
                }
                return Err(format!("Media Foundation read error (0x{:08X})", hr as u32));
            }
            if (flags & MF_SOURCE_READERF_ERROR) != 0 {
                if !sample.is_null() {
                    unsafe { com_release(sample) };
                }
                return Err("Video decoder stream error".to_string());
            }
            if (flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED) != 0
                && let Some((w, h, s)) = unsafe { query_video_geometry(reader, vinfo.idx) }
            {
                vinfo.width = w;
                vinfo.height = h;
                vinfo.stride = s;
            }
            if (flags & MF_SOURCE_READERF_ENDOFSTREAM) != 0 && sample.is_null() {
                return Ok(None);
            }
            if sample.is_null() {
                continue;
            }
            let mut buf: *mut c_void = null_mut();
            let conv_hr = unsafe { sample_to_contiguous_buffer(sample, &mut buf) };
            unsafe { com_release(sample) };
            if conv_hr < 0 || buf.is_null() {
                continue;
            }
            let mut data_ptr: *mut u8 = null_mut();
            let mut max_len = 0u32;
            let mut cur_len = 0u32;
            let lock_hr = unsafe { buffer_lock(buf, &mut data_ptr, &mut max_len, &mut cur_len) };
            let img = if lock_hr >= 0 && !data_ptr.is_null() && cur_len > 0 {
                let slice = unsafe { std::slice::from_raw_parts(data_ptr, cur_len as usize) };
                bgra_frame_to_color_image(
                    slice,
                    vinfo.width,
                    vinfo.height,
                    vinfo.stride,
                    vinfo.rotation,
                    LIGHTBOX_VIDEO_MAX_EDGE,
                )
            } else {
                None
            };
            if lock_hr >= 0 {
                unsafe {
                    let _ = buffer_unlock(buf);
                }
            }
            unsafe { com_release(buf) };
            if let Some(img) = img {
                return Ok(Some(DecodedVideoFrame { pts_100ns, img }));
            }
        }
    }

    unsafe fn read_next_audio_chunk(
        reader: *mut c_void,
        audio_idx: u32,
    ) -> Result<Option<(i64, Vec<u8>)>, ()> {
        loop {
            let mut actual_idx = 0u32;
            let mut flags = 0u32;
            let mut pts_100ns = 0i64;
            let mut sample: *mut c_void = null_mut();
            let hr = unsafe {
                reader_read_sample(
                    reader,
                    audio_idx,
                    0,
                    &mut actual_idx,
                    &mut flags,
                    &mut pts_100ns,
                    &mut sample,
                )
            };
            if hr < 0 || (flags & MF_SOURCE_READERF_ERROR) != 0 {
                if !sample.is_null() {
                    unsafe { com_release(sample) };
                }
                return Err(());
            }
            if (flags & MF_SOURCE_READERF_ENDOFSTREAM) != 0 && sample.is_null() {
                return Ok(None);
            }
            if sample.is_null() {
                continue;
            }
            let mut buf: *mut c_void = null_mut();
            let conv_hr = unsafe { sample_to_contiguous_buffer(sample, &mut buf) };
            unsafe { com_release(sample) };
            if conv_hr < 0 || buf.is_null() {
                continue;
            }
            let mut data_ptr: *mut u8 = null_mut();
            let mut max_len = 0u32;
            let mut cur_len = 0u32;
            let lock_hr = unsafe { buffer_lock(buf, &mut data_ptr, &mut max_len, &mut cur_len) };
            let bytes = if lock_hr >= 0 && !data_ptr.is_null() && cur_len > 0 {
                unsafe { std::slice::from_raw_parts(data_ptr, cur_len as usize) }.to_vec()
            } else {
                Vec::new()
            };
            if lock_hr >= 0 {
                unsafe {
                    let _ = buffer_unlock(buf);
                }
            }
            unsafe { com_release(buf) };
            if !bytes.is_empty() {
                return Ok(Some((pts_100ns, bytes)));
            }
        }
    }

    fn set_error(state: &Arc<Mutex<VideoPlayerSnapshot>>, ctx: &egui::Context, msg: String) {
        if let Ok(mut st) = state.lock() {
            st.is_playing = false;
            st.error = Some(msg);
        }
        ctx.request_repaint();
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn run(
        path: PathBuf,
        auto_play: bool,
        looped: bool,
        start_muted: bool,
        ctx: egui::Context,
        state: Arc<Mutex<VideoPlayerSnapshot>>,
        frame_slot: Arc<Mutex<Option<ColorImage>>>,
        stop: Arc<AtomicBool>,
        cmd_rx: std::sync::mpsc::Receiver<PlayerCommand>,
    ) {
        let co_hr = unsafe { CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED) };
        let should_co_uninit = co_hr >= 0;
        if co_hr < 0 && co_hr != RPC_E_CHANGED_MODE {
            set_error(&state, &ctx, format!("COM init failed (0x{:08X})", co_hr as u32));
            return;
        }
        struct CoGuard(bool);
        impl Drop for CoGuard {
            fn drop(&mut self) {
                if self.0 {
                    unsafe { CoUninitialize() };
                }
            }
        }
        let _co_guard = CoGuard(should_co_uninit);

        let mf_hr = unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE) };
        if mf_hr < 0 {
            set_error(
                &state,
                &ctx,
                format!("Media Foundation init failed (0x{:08X})", mf_hr as u32),
            );
            return;
        }
        struct MfGuard;
        impl Drop for MfGuard {
            fn drop(&mut self) {
                unsafe {
                    let _ = MFShutdown();
                }
            }
        }
        let _mf_guard = MfGuard;

        let mut attrs: *mut c_void = null_mut();
        let attr_hr = unsafe { MFCreateAttributes(&mut attrs, 1) };
        if attr_hr >= 0 && !attrs.is_null() {
            unsafe {
                let _ = attr_set_uint32(attrs, &MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1);
            }
        }

        let wide: Vec<u16> = OsStr::new(&path)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut reader_ptr: *mut c_void = null_mut();
        let create_hr = unsafe { MFCreateSourceReaderFromURL(wide.as_ptr(), attrs, &mut reader_ptr) };
        if !attrs.is_null() {
            unsafe { com_release(attrs) };
        }
        if create_hr < 0 || reader_ptr.is_null() {
            set_error(
                &state,
                &ctx,
                format!(
                    "Unable to decode video file (0x{:08X})",
                    create_hr as u32
                ),
            );
            return;
        }
        let reader_guard = SourceReaderGuard { ptr: reader_ptr };
        let reader = reader_guard.ptr;

        let mut duration_secs = 0.0_f64;
        let mut pv = PropVariant::empty();
        if unsafe {
            reader_get_presentation_attribute(
                reader,
                MF_SOURCE_READER_MEDIASOURCE,
                &MF_PD_DURATION,
                &mut pv,
            )
        } >= 0
            && (pv.vt == VT_UI8 || pv.vt == VT_I8)
            && pv.val_i64 > 0
        {
            duration_secs = pv.val_i64 as f64 / 10_000_000.0;
        }
        unsafe {
            let _ = PropVariantClear(&mut pv);
        }

        let mut video_idx: Option<u32> = None;
        let mut audio_idx: Option<u32> = None;
        for idx in 0..16u32 {
            let mut mt: *mut c_void = null_mut();
            let hr = unsafe { reader_get_native_media_type(reader, idx, 0, &mut mt) };
            if hr < 0 || mt.is_null() {
                continue;
            }
            let mut major = GUID_NULL;
            let _ = unsafe { attr_get_guid(mt, &MF_MT_MAJOR_TYPE, &mut major) };
            unsafe { com_release(mt) };
            if major == MF_MEDIA_TYPE_VIDEO && video_idx.is_none() {
                video_idx = Some(idx);
            } else if major == MF_MEDIA_TYPE_AUDIO && audio_idx.is_none() {
                audio_idx = Some(idx);
            }
        }

        if video_idx.is_none() && audio_idx.is_none() {
            set_error(
                &state,
                &ctx,
                "No supported video or audio stream found".to_string(),
            );
            return;
        }

        let mut vinfo_opt: Option<VideoStreamInfo> = None;
        if let Some(v_idx) = video_idx {
            let mut v_type: *mut c_void = null_mut();
            if unsafe { MFCreateMediaType(&mut v_type) } < 0 || v_type.is_null() {
                set_error(&state, &ctx, "Failed to allocate video media type".to_string());
                return;
            }
            unsafe {
                let _ = attr_set_guid(v_type, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO);
                let _ = attr_set_guid(v_type, &MF_MT_SUBTYPE, &MF_VIDEO_FORMAT_RGB32);
            }
            let set_v = unsafe { reader_set_current_media_type(reader, v_idx, v_type) };
            unsafe { com_release(v_type) };
            if set_v < 0 {
                set_error(
                    &state,
                    &ctx,
                    format!("Unsupported video codec (0x{:08X})", set_v as u32),
                );
                return;
            }

            let Some((width, height, stride)) = (unsafe { query_video_geometry(reader, v_idx) }) else {
                set_error(&state, &ctx, "Could not inspect video dimensions".to_string());
                return;
            };
            let rotation = unsafe { query_video_rotation(reader, v_idx) };
            let _ = unsafe { reader_set_stream_selection(reader, v_idx, 1) };
            vinfo_opt = Some(VideoStreamInfo {
                idx: v_idx,
                width,
                height,
                stride,
                rotation,
            });
        }

        let mut wave_out: Option<WaveOutDevice> = None;
        let mut active_audio_idx: Option<u32> = None;
        if let Some(a_idx) = audio_idx {
            let mut a_type: *mut c_void = null_mut();
            if unsafe { MFCreateMediaType(&mut a_type) } >= 0 && !a_type.is_null() {
                unsafe {
                    let _ = attr_set_guid(a_type, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_AUDIO);
                    let _ = attr_set_guid(a_type, &MF_MT_SUBTYPE, &MF_AUDIO_FORMAT_PCM);
                    let _ = attr_set_uint32(a_type, &MF_MT_AUDIO_BITS_PER_SAMPLE, 16);
                }
                let set_a = unsafe { reader_set_current_media_type(reader, a_idx, a_type) };
                unsafe { com_release(a_type) };
                if set_a >= 0 {
                    let mut cur_a: *mut c_void = null_mut();
                    if unsafe { reader_get_current_media_type(reader, a_idx, &mut cur_a) } >= 0
                        && !cur_a.is_null()
                    {
                        let mut ch = 2u32;
                        let mut sr = 44_100u32;
                        let mut bits = 16u32;
                        let _ = unsafe { attr_get_uint32(cur_a, &MF_MT_AUDIO_NUM_CHANNELS, &mut ch) };
                        let _ = unsafe {
                            attr_get_uint32(cur_a, &MF_MT_AUDIO_SAMPLES_PER_SECOND, &mut sr)
                        };
                        let _ = unsafe {
                            attr_get_uint32(cur_a, &MF_MT_AUDIO_BITS_PER_SAMPLE, &mut bits)
                        };
                        unsafe { com_release(cur_a) };
                        let _ = unsafe { reader_set_stream_selection(reader, a_idx, 1) };
                        wave_out = WaveOutDevice::open(
                            ch.clamp(1, 2) as u16,
                            sr.clamp(8_000, 192_000),
                            if bits == 8 || bits == 16 { bits as u16 } else { 16 },
                        );
                        active_audio_idx = Some(a_idx);
                    }
                }
            }
        }
        let video_size_meta = vinfo_opt.as_ref().map(|vinfo| {
            if vinfo.rotation == 90 || vinfo.rotation == 270 {
                (vinfo.height, vinfo.width)
            } else {
                (vinfo.width, vinfo.height)
            }
        });
        if let Ok(mut st) = state.lock() {
            st.duration_secs = duration_secs;
            st.has_audio = wave_out.is_some();
            st.video_size = video_size_meta;
            st.is_playing = auto_play;
            st.is_muted = start_muted;
        }

        let mut pending_frame: Option<DecodedVideoFrame> = None;
        let mut base_pts: Option<i64> = None;
        let mut play_origin = Instant::now();
        let mut is_playing = auto_play;
        let mut is_muted = start_muted;
        let mut video_eof = vinfo_opt.is_none();
        let mut audio_eof = active_audio_idx.is_none();
        let mut pending_audio: VecDeque<(i64, Vec<u8>)> = VecDeque::new();

        // Decode first poster frame immediately when video stream is present.
        if let Some(vinfo) = vinfo_opt.as_mut() {
            match unsafe { read_next_video_frame(reader, vinfo) } {
                Ok(Some(first)) => {
                    base_pts = Some(first.pts_100ns);
                    if let Ok(mut slot) = frame_slot.lock() {
                        *slot = Some(first.img);
                    }
                    if let Ok(mut st) = state.lock() {
                        st.is_ready = true;
                        st.position_secs = (first.pts_100ns.max(0) as f64) / 10_000_000.0;
                    }
                    ctx.request_repaint();
                }
                Ok(None) => {
                    video_eof = true;
                    if let Ok(mut st) = state.lock() {
                        st.is_ready = true;
                    }
                }
                Err(err) => {
                    set_error(&state, &ctx, err);
                    return;
                }
            }
        } else if let Ok(mut st) = state.lock() {
            st.is_ready = true;
            ctx.request_repaint();
        }

        while !stop.load(Ordering::Relaxed) {
            let mut drain_cmd = |cmd: PlayerCommand,
                             is_playing: &mut bool,
                             is_muted: &mut bool,
                             base_pts: &mut Option<i64>,
                             play_origin: &mut Instant,
                             pending_audio: &mut VecDeque<(i64, Vec<u8>)>,
                             pending_frame: &mut Option<DecodedVideoFrame>,
                             video_eof: &mut bool,
                             audio_eof: &mut bool,
                             wave_out: &mut Option<WaveOutDevice>| {
                match cmd {
                    PlayerCommand::Stop => {
                        stop.store(true, Ordering::SeqCst);
                    }
                    PlayerCommand::Play => {
                        if !*is_playing {
                            *is_playing = true;
                            *base_pts = None;
                            *play_origin = Instant::now();
                            if let Ok(mut st) = state.lock() {
                                st.is_playing = true;
                                st.is_ended = false;
                            }
                        }
                    }
                    PlayerCommand::Pause => {
                        if *is_playing {
                            *is_playing = false;
                            if let Some(wo) = wave_out.as_mut() {
                                wo.reset();
                            }
                            if let Ok(mut st) = state.lock() {
                                st.is_playing = false;
                            }
                        }
                    }
                    PlayerCommand::SetMuted(m) => {
                        *is_muted = m;
                    }
                    PlayerCommand::Seek(secs) => {
                        if let Some(wo) = wave_out.as_mut() {
                            wo.reset();
                        }
                        pending_audio.clear();
                        *pending_frame = None;
                        *video_eof = vinfo_opt.is_none();
                        *audio_eof = active_audio_idx.is_none();
                        let target = if duration_secs > 0.0 {
                            secs.clamp(0.0, duration_secs)
                        } else {
                            secs.max(0.0)
                        };
                        let seek_100ns = (target * 10_000_000.0).round() as i64;
                        let pos_var = PropVariant::i8_val(seek_100ns);
                        let _ = unsafe { reader_set_current_position(reader, &GUID_NULL, &pos_var) };
                        *base_pts = None;
                        *play_origin = Instant::now();
                        if let Some(vinfo) = vinfo_opt.as_mut() {
                            match unsafe { read_next_video_frame(reader, vinfo) } {
                                Ok(Some(frame)) => {
                                    *base_pts = Some(frame.pts_100ns);
                                    if let Ok(mut slot) = frame_slot.lock() {
                                        *slot = Some(frame.img);
                                    }
                                    if let Ok(mut st) = state.lock() {
                                        st.position_secs =
                                            (frame.pts_100ns.max(0) as f64) / 10_000_000.0;
                                        st.is_ended = false;
                                    }
                                    ctx.request_repaint();
                                }
                                Ok(None) => {
                                    *video_eof = true;
                                }
                                Err(err) => {
                                    set_error(&state, &ctx, err);
                                    stop.store(true, Ordering::SeqCst);
                                }
                            }
                        } else if let Ok(mut st) = state.lock() {
                            st.position_secs = target;
                            st.is_ended = false;
                            ctx.request_repaint();
                        }
                    }
                }
            };

            while let Ok(cmd) = cmd_rx.try_recv() {
                drain_cmd(
                    cmd,
                    &mut is_playing,
                    &mut is_muted,
                    &mut base_pts,
                    &mut play_origin,
                    &mut pending_audio,
                    &mut pending_frame,
                    &mut video_eof,
                    &mut audio_eof,
                    &mut wave_out,
                );
                if stop.load(Ordering::Relaxed) {
                    break;
                }
            }
            if stop.load(Ordering::Relaxed) {
                break;
            }

            if !is_playing {
                match cmd_rx.recv_timeout(Duration::from_millis(250)) {
                    Ok(cmd) => {
                        drain_cmd(
                            cmd,
                            &mut is_playing,
                            &mut is_muted,
                            &mut base_pts,
                            &mut play_origin,
                            &mut pending_audio,
                            &mut pending_frame,
                            &mut video_eof,
                            &mut audio_eof,
                            &mut wave_out,
                        );
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                }
                continue;
            }

            // Keep audio output queue gently topped up without pulling unboundedly ahead.
            if let (Some(a_idx), Some(wo)) = (active_audio_idx, wave_out.as_mut()) {
                while !audio_eof && wo.can_queue_more() {
                    if let Some((_apts, pcm)) = pending_audio.pop_front() {
                        wo.write_pcm(&pcm, is_muted);
                        continue;
                    }
                    match unsafe { read_next_audio_chunk(reader, a_idx) } {
                        Ok(Some((apts, pcm))) => {
                            let elapsed_100ns = (play_origin.elapsed().as_nanos() / 100) as i64;
                            if let Some(bp) = base_pts
                                && vinfo_opt.is_some()
                                && apts - (bp + elapsed_100ns) > 4_000_000
                            {
                                pending_audio.push_back((apts, pcm));
                                break;
                            }
                            if vinfo_opt.is_none()
                                && let Ok(mut st) = state.lock()
                            {
                                st.position_secs = (apts.max(0) as f64) / 10_000_000.0;
                            }
                            wo.write_pcm(&pcm, is_muted);
                            if vinfo_opt.is_none() {
                                ctx.request_repaint();
                            }
                        }
                        Ok(None) => {
                            audio_eof = true;
                        }
                        Err(()) => {
                            audio_eof = true;
                        }
                    }
                }
            } else {
                audio_eof = true;
            }

            if pending_frame.is_none()
                && !video_eof
                && let Some(vinfo) = vinfo_opt.as_mut()
            {
                match unsafe { read_next_video_frame(reader, vinfo) } {
                    Ok(Some(f)) => pending_frame = Some(f),
                    Ok(None) => video_eof = true,
                    Err(err) => {
                        set_error(&state, &ctx, err);
                        return;
                    }
                }
            }

            if let Some(frame) = pending_frame.take() {
                let bp = *base_pts.get_or_insert_with(|| {
                    play_origin = Instant::now();
                    frame.pts_100ns
                });
                let delta_100ns = (frame.pts_100ns - bp).max(0);
                let target_instant =
                    play_origin + Duration::from_nanos(delta_100ns as u64 * 100);
                let now = Instant::now();
                if target_instant > now {
                    let wait = (target_instant - now).min(Duration::from_millis(8));
                    pending_frame = Some(frame);
                    std::thread::sleep(wait);
                    continue;
                }
                let late = now.saturating_duration_since(target_instant);
                if late > Duration::from_millis(90) && !video_eof {
                    if let Ok(mut st) = state.lock() {
                        st.position_secs = (frame.pts_100ns.max(0) as f64) / 10_000_000.0;
                    }
                    continue;
                }
                if let Ok(mut slot) = frame_slot.lock() {
                    *slot = Some(frame.img);
                }
                if let Ok(mut st) = state.lock() {
                    st.position_secs = (frame.pts_100ns.max(0) as f64) / 10_000_000.0;
                }
                ctx.request_repaint();
            } else if video_eof && (vinfo_opt.is_some() || audio_eof) {
                if looped {
                    if let Some(wo) = wave_out.as_mut() {
                        wo.reset();
                    }
                    pending_audio.clear();
                    let pos_zero = PropVariant::i8_val(0);
                    let _ = unsafe { reader_set_current_position(reader, &GUID_NULL, &pos_zero) };
                    video_eof = vinfo_opt.is_none();
                    audio_eof = active_audio_idx.is_none();
                    base_pts = None;
                    play_origin = Instant::now();
                    continue;
                }
                let audio_busy = wave_out.as_mut().is_some_and(|wo| wo.reclaim_done() > 0);
                if audio_busy {
                    if let Some(wo) = wave_out.as_ref() {
                        wo.wait_for_slot(25);
                    } else {
                        std::thread::sleep(Duration::from_millis(15));
                    }
                    continue;
                }
                is_playing = false;
                if let Ok(mut st) = state.lock() {
                    st.is_playing = false;
                    st.is_ended = true;
                    if st.duration_secs > 0.0 {
                        st.position_secs = st.duration_secs;
                    }
                }
                ctx.request_repaint();
            } else if let Some(wo) = wave_out.as_ref() {
                // Audio-only playback with full WaveOut queue: wait on buffer completion event.
                wo.wait_for_slot(30);
            } else {
                std::thread::sleep(Duration::from_millis(12));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bgra_to_rgba_handles_positive_negative_stride_and_rotations() {
        // 2x1 pixels in BGRA: pixel0 = blue (B=255,G=0,R=0), pixel1 = green (B=0,G=255,R=0)
        let row0 = [255u8, 0, 0, 255, 0, 255, 0, 255];
        let img = bgra_frame_to_color_image(&row0, 2, 1, 8, 0, 1280).expect("convert 0 deg");
        assert_eq!(img.resolution(), [2, 1]);
        assert_eq!(img.pixels()[0], egui::Color32::from_rgb(0, 0, 255));
        assert_eq!(img.pixels()[1], egui::Color32::from_rgb(0, 255, 0));

        // 2x2 image with negative stride (bottom-up): bottom row = red, top row = white
        let bottom_up = [
            255u8, 255, 255, 255, 255, 255, 255, 255, // y_src=0 (rendered bottom) = white
            0, 0, 255, 255, 0, 0, 255, 255, // y_src=1 (rendered top) = red
        ];
        let img_bu =
            bgra_frame_to_color_image(&bottom_up, 2, 2, -8, 0, 1280).expect("convert bottom-up");
        assert_eq!(img_bu.pixels()[0], egui::Color32::from_rgb(255, 0, 0));
        assert_eq!(img_bu.pixels()[2], egui::Color32::from_rgb(255, 255, 255));

        // 90 deg rotation swaps 2x1 -> 1x2
        let img_90 =
            bgra_frame_to_color_image(&row0, 2, 1, 8, 90, 1280).expect("convert 90 deg");
        assert_eq!(img_90.resolution(), [1, 2]);
        assert_eq!(img_90.pixels()[0], egui::Color32::from_rgb(0, 0, 255));
        assert_eq!(img_90.pixels()[1], egui::Color32::from_rgb(0, 255, 0));
    }

    #[cfg(all(windows, target_pointer_width = "64"))]
    #[test]
    fn propvariant_size_matches_win64_abi() {
        assert_eq!(std::mem::size_of::<mf_player::PropVariant>(), 24);
    }
}

use crate::model::NotifyTheme;
use crate::prefs::{BubbleStyle, ThemeStyle};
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

pub fn resolve_notify_colors(theme: NotifyTheme) -> NotifyColors {
    let pal = WaPalette::for_style(theme.theme_style, theme.dark_mode);
    let accent_c = match theme.bubble_style {
        BubbleStyle::Ladybug => [0xC9, 0x2A, 0x32],
        BubbleStyle::Blossom => {
            if theme.dark_mode {
                [0xE8, 0x8F, 0xB1]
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
                [0xD9, 0xCE, 0xBE]
            } else {
                [0xB8, 0x4A, 0x18]
            }
        }
        BubbleStyle::BoneSkull => {
            if theme.dark_mode {
                [0xEC, 0xE8, 0xDE]
            } else {
                [0x18, 0x19, 0x1C]
            }
        }
        BubbleStyle::Default => match theme.theme_style {
            ThemeStyle::IMessage => [pal.accent.r(), pal.accent.g(), pal.accent.b()],
            ThemeStyle::SkullIcon => {
                if theme.dark_mode {
                    [pal.accent_text.r(), pal.accent_text.g(), pal.accent_text.b()]
                } else {
                    [pal.accent.r(), pal.accent.g(), pal.accent.b()]
                }
            }
        },
    };
    NotifyColors {
        bg: [pal.bg_surface.r(), pal.bg_surface.g(), pal.bg_surface.b()],
        border: [pal.divider.r(), pal.divider.g(), pal.divider.b()],
        accent: accent_c,
        title: [pal.text_primary.r(), pal.text_primary.g(), pal.text_primary.b()],
        body: [pal.text_muted.r(), pal.text_muted.g(), pal.text_muted.b()],
        muted: [pal.text_muted.r(), pal.text_muted.g(), pal.text_muted.b()],
    }
}

#[derive(Debug, Clone)]
pub(crate) struct NotifyPayload {
    pub title: String,
    pub body: String,
    pub theme: NotifyTheme,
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
                        if !win_toast::show_toast(payload.clone()) {
                            show_fallback_os_notif(&payload.title, &payload.body);
                        }
                    }
                    #[cfg(not(windows))]
                    {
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
pub fn notify_message(sender: &str, preview: &str, theme: NotifyTheme, chat_jid: Option<String>) {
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
        NotifyPayload, pop_latest_queued, resolve_notify_colors, trigger_click_target,
        wrap_two_lines_with,
    };
    use crate::prefs::BubbleStyle;
    use crate::tray::generate_app_icon_rgba;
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
    const PS_SOLID: i32 = 0;
    const NULL_BRUSH: i32 = 5;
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
        fn FillRect(hDC: isize, lprc: *const Rect, hbr: isize) -> i32;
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
        fn CreateSolidBrush(color: u32) -> isize;
        fn CreatePen(iStyle: i32, cWidth: i32, color: u32) -> isize;
        fn RoundRect(
            hdc: isize,
            left: i32,
            top: i32,
            right: i32,
            bottom: i32,
            width: i32,
            height: i32,
        ) -> i32;
        fn Ellipse(hdc: isize, left: i32, top: i32, right: i32, bottom: i32) -> i32;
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
        fn GetStockObject(i: i32) -> isize;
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
        icon_bgra: Vec<u8>,
        icon_size: i32,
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

    fn prepare_premultiplied_bgra_icon(size: u32, bg: [u8; 3]) -> Vec<u8> {
        let (rgba, w, h) = generate_app_icon_rgba(size, false);
        let mut bgra = Vec::with_capacity((w * h * 4) as usize);
        for px in rgba.chunks_exact(4) {
            let a = px[3] as u32;
            let inv = 255 - a;
            let r = (px[0] as u32 * a + bg[0] as u32 * inv) / 255;
            let g = (px[1] as u32 * a + bg[1] as u32 * inv) / 255;
            let b = (px[2] as u32 * a + bg[2] as u32 * inv) / 255;
            bgra.push(b as u8);
            bgra.push(g as u8);
            bgra.push(r as u8);
            bgra.push(255);
        }
        bgra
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
        let pad_x = scaled(14, dpi);
        let pad_y = scaled(12, dpi);
        let stripe_w = scaled(4, dpi).max(3);
        let radius = scaled(12, dpi);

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

            let bg_brush = CreateSolidBrush(rgb(colors.bg));
            FillRect(mem_dc, &rc, bg_brush);
            DeleteObject(bg_brush);

            // Left accent stripe inset nicely from top/bottom edges.
            let stripe_rect = Rect {
                left: scaled(6, dpi),
                top: scaled(10, dpi),
                right: scaled(6, dpi) + stripe_w,
                bottom: h - scaled(10, dpi),
            };
            let accent_brush = CreateSolidBrush(rgb(colors.accent));
            FillRect(mem_dc, &stripe_rect, accent_brush);
            DeleteObject(accent_brush);

            if state.payload.theme.bubble_style == BubbleStyle::Ladybug {
                let spot_brush = CreateSolidBrush(rgb([0x1E, 0x16, 0x18]));
                let null_pen = CreatePen(PS_SOLID, 1, rgb([0x1E, 0x16, 0x18]));
                let prev_b = SelectObject(mem_dc, spot_brush);
                let prev_p = SelectObject(mem_dc, null_pen);
                let sx = stripe_rect.left;
                let d = stripe_w.max(3);
                Ellipse(mem_dc, sx, stripe_rect.top + d, sx + d, stripe_rect.top + d * 2);
                Ellipse(
                    mem_dc,
                    sx,
                    stripe_rect.bottom - d * 2,
                    sx + d,
                    stripe_rect.bottom - d,
                );
                SelectObject(mem_dc, prev_b);
                SelectObject(mem_dc, prev_p);
                DeleteObject(spot_brush);
                DeleteObject(null_pen);
            }

            // Cinder app icon on the left.
            let icon_x = pad_x + stripe_w;
            let icon_y = (h - state.icon_size) / 2;
            let bmi = BitmapInfo {
                bmi_header: BitmapInfoHeader {
                    bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                    bi_width: state.icon_size,
                    bi_height: -state.icon_size,
                    bi_planes: 1,
                    bi_bit_count: 32,
                    bi_compression: BI_RGB,
                    bi_size_image: state.icon_bgra.len() as u32,
                    bi_x_pels_per_meter: 0,
                    bi_y_pels_per_meter: 0,
                    bi_clr_used: 0,
                    bi_clr_important: 0,
                },
                bmi_colors: [0],
            };
            StretchDIBits(
                mem_dc,
                icon_x,
                icon_y,
                state.icon_size,
                state.icon_size,
                0,
                0,
                state.icon_size,
                state.icon_size,
                state.icon_bgra.as_ptr() as *const core::ffi::c_void,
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

            let text_left = icon_x + state.icon_size + scaled(12, dpi);
            let right_pad = pad_x;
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

            // Crisp 1px theme-matched outer card border matching the rounded window region.
            let pen = CreatePen(PS_SOLID, 1, rgb(colors.border));
            let old_pen = SelectObject(mem_dc, pen);
            let old_brush = SelectObject(mem_dc, GetStockObject(NULL_BRUSH));
            RoundRect(mem_dc, 0, 0, w, h, radius * 2, radius * 2);
            SelectObject(mem_dc, old_brush);
            SelectObject(mem_dc, old_pen);
            DeleteObject(pen);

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
                TOAST_STATE.with(|cell| {
                    let mut borrow = cell.borrow_mut();
                    let Some(state) = borrow.as_mut() else {
                        should_close = true;
                        return;
                    };
                    if let Some(next_payload) = pop_latest_queued() {
                        let bg = resolve_notify_colors(next_payload.theme).bg;
                        state.icon_bgra = prepare_premultiplied_bgra_icon(
                            state.icon_size as u32,
                            bg,
                        );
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

            let icon_size = scaled(40, dpi).max(24);
            let bg = resolve_notify_colors(payload.theme).bg;
            let icon_bgra = prepare_premultiplied_bgra_icon(icon_size as u32, bg);

            TOAST_STATE.with(|cell| {
                *cell.borrow_mut() = Some(ToastState {
                    payload,
                    shown_at: Instant::now(),
                    dpi,
                    icon_bgra,
                    icon_size,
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

            let radius = scaled(12, dpi);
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

    fn rel_lum(c: [u8; 3]) -> f32 {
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

    fn contrast(a: [u8; 3], b: [u8; 3]) -> f32 {
        let la = rel_lum(a);
        let lb = rel_lum(b);
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

    #[test]
    fn resolve_notify_colors_meets_wcag_aa_across_all_themes_and_bubbles() {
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
                    let colors = resolve_notify_colors(NotifyTheme {
                        dark_mode: dark,
                        theme_style: style,
                        bubble_style: bubble,
                    });
                    assert!(
                        contrast(colors.title, colors.bg) >= 4.5,
                        "Title contrast failed for ({style:?}, {dark}, {bubble:?})"
                    );
                    assert!(
                        contrast(colors.body, colors.bg) >= 4.5,
                        "Body contrast failed for ({style:?}, {dark}, {bubble:?})"
                    );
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

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod applock;
mod audio;
mod backend;
mod cache;
mod clipboard;
mod doc_preview;
mod links;
mod model;
mod notify;
mod prefs;
mod tray;
mod ui;
mod video;
mod video_call;

use crate::applock::AppLockConfig;
use crate::backend::{BackendPaths, spawn_backend};
use crate::cache::UiCache;
use crate::links::link_from_cli_args;
use crate::model::{NotifyPolicy, NotifyTheme};
use crate::tray::{AppTray, generate_app_icon_rgba};
use crate::ui::app::CinderApp;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc as std_mpsc};
use tokio::sync::mpsc as tokio_mpsc;
use tracing::{error, warn};
use tracing_subscriber::EnvFilter;

const LAUNCH_WINDOW_SIZE: [f32; 2] = [1040.0, 660.0];
const MIN_WINDOW_SIZE: [f32; 2] = [360.0, 300.0];
const SINGLE_INSTANCE_MUTEX: &str = "Local\\CinderWhatsAppSingleInstanceMutex";
const SINGLE_INSTANCE_EVENT: &str = "Local\\CinderWhatsAppShowWindowEvent";

#[cfg(windows)]
mod single_instance {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::null_mut;

    const ERROR_ALREADY_EXISTS: u32 = 183;
    const EVENT_MODIFY_STATE: u32 = 0x0002;
    const WAIT_OBJECT_0: u32 = 0;

    unsafe extern "system" {
        fn CreateMutexW(lpMutexAttributes: *mut core::ffi::c_void, bInitialOwner: i32, lpName: *const u16) -> isize;
        fn GetLastError() -> u32;
        fn CreateEventW(
            lpEventAttributes: *mut core::ffi::c_void,
            bManualReset: i32,
            bInitialState: i32,
            lpName: *const u16,
        ) -> isize;
        fn OpenEventW(dwDesiredAccess: u32, bInheritHandle: i32, lpName: *const u16) -> isize;
        fn SetEvent(hEvent: isize) -> i32;
        fn WaitForSingleObject(hHandle: isize, dwMilliseconds: u32) -> u32;
        fn CloseHandle(hObject: isize) -> i32;
    }

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    pub struct SingleInstanceGuard {
        mutex_handle: isize,
        event_handle: isize,
    }

    pub enum InstanceAcquire {
        Primary(SingleInstanceGuard),
        DuplicateSignaled,
    }

    impl SingleInstanceGuard {
        pub fn acquire(mutex_name: &str, event_name: &str) -> InstanceAcquire {
            let m_wide = to_wide(mutex_name);
            let e_wide = to_wide(event_name);
            unsafe {
                let mutex = CreateMutexW(null_mut(), 0, m_wide.as_ptr());
                if mutex != 0 && GetLastError() == ERROR_ALREADY_EXISTS {
                    let ev = OpenEventW(EVENT_MODIFY_STATE, 0, e_wide.as_ptr());
                    if ev != 0 {
                        let _ = SetEvent(ev);
                        let _ = CloseHandle(ev);
                    }
                    let _ = CloseHandle(mutex);
                    return InstanceAcquire::DuplicateSignaled;
                }
                let event = CreateEventW(null_mut(), 0, 0, e_wide.as_ptr());
                InstanceAcquire::Primary(Self {
                    mutex_handle: mutex,
                    event_handle: event,
                })
            }
        }

        pub fn wait_show_requested(&self, timeout_ms: u32) -> bool {
            if self.event_handle == 0 {
                return false;
            }
            unsafe { WaitForSingleObject(self.event_handle, timeout_ms) == WAIT_OBJECT_0 }
        }
    }

    impl Drop for SingleInstanceGuard {
        fn drop(&mut self) {
            unsafe {
                if self.event_handle != 0 {
                    let _ = CloseHandle(self.event_handle);
                }
                if self.mutex_handle != 0 {
                    let _ = CloseHandle(self.mutex_handle);
                }
            }
        }
    }
}

#[cfg(not(windows))]
mod single_instance {
    pub struct SingleInstanceGuard;
    pub enum InstanceAcquire {
        Primary(SingleInstanceGuard),
        #[allow(dead_code)]
        DuplicateSignaled,
    }
    impl SingleInstanceGuard {
        pub fn acquire(_mutex_name: &str, _event_name: &str) -> InstanceAcquire {
            InstanceAcquire::Primary(Self)
        }
        pub fn wait_show_requested(&self, timeout_ms: u32) -> bool {
            std::thread::sleep(std::time::Duration::from_millis(timeout_ms as u64));
            false
        }
    }
}

use single_instance::{InstanceAcquire, SingleInstanceGuard};

fn parse_screenshot_window_size() -> Option<[f32; 2]> {
    std::env::var_os("CINDER_SCREENSHOT")?;
    let raw = std::env::var("CINDER_SCREENSHOT_SIZE").ok()?;
    let (w_s, h_s) = raw.trim().split_once('x').or_else(|| raw.trim().split_once('X'))?;
    let w = w_s.trim().parse::<f32>().ok()?.max(MIN_WINDOW_SIZE[0]);
    let h = h_s.trim().parse::<f32>().ok()?.max(MIN_WINDOW_SIZE[1]);
    Some([w, h])
}

fn build_native_options(icon_rgba: Vec<u8>, icon_w: u32, icon_h: u32) -> eframe::NativeOptions {
    let initial_size = parse_screenshot_window_size().unwrap_or(LAUNCH_WINDOW_SIZE);
    eframe::NativeOptions {
        centered: true,
        persist_window: false,
        viewport: egui::ViewportBuilder::default()
            .with_title("Cinder")
            .with_inner_size(initial_size)
            .with_min_inner_size(MIN_WINDOW_SIZE)
            .with_maximized(false)
            .with_icon(egui::IconData {
                rgba: icon_rgba,
                width: icon_w,
                height: icon_h,
            }),
        ..Default::default()
    }
}

fn is_dir_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".cinder_write_probe_{}", std::process::id()));
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

fn resolve_data_root_dir(exe_dir: Option<&Path>, local_app_data: Option<&Path>) -> PathBuf {
    if let Some(dir) = exe_dir {
        let is_cargo_target = dir
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| matches!(n, "release" | "debug" | "deps"))
            && dir
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                .is_some_and(|n| n == "target" || n == "release" || n == "debug");
        if is_cargo_target {
            return PathBuf::from("data");
        }
        let portable = dir.join("data");
        if (portable.exists() && is_dir_writable(&portable))
            || (!portable.exists() && is_dir_writable(dir))
        {
            return portable;
        }
    }
    if let Some(app_data) = local_app_data {
        return app_data.join("Cinder").join("data");
    }
    PathBuf::from("data")
}

fn data_root_dir() -> PathBuf {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(PathBuf::from));
    let local_app_data = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    resolve_data_root_dir(exe_dir.as_deref(), local_app_data.as_deref())
}

fn main() -> eframe::Result<()> {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();

    let show_window_signal = Arc::new(AtomicBool::new(false));
    let closing_signal = Arc::new(AtomicBool::new(false));
    let _single_instance = if std::env::var_os("CINDER_SCREENSHOT").is_some() {
        None
    } else {
        match SingleInstanceGuard::acquire(SINGLE_INSTANCE_MUTEX, SINGLE_INSTANCE_EVENT) {
            InstanceAcquire::DuplicateSignaled => return Ok(()),
            InstanceAcquire::Primary(guard) => Some(Arc::new(guard)),
        }
    };

    let data_dir = data_root_dir();
    let media_dir = data_dir.join("media");
    let avatars_dir = data_dir.join("avatars");
    let stickers_dir = data_dir.join("stickers");
    for dir in [&data_dir, &media_dir, &avatars_dir, &stickers_dir] {
        if let Err(e) = std::fs::create_dir_all(dir) {
            error!(path = %dir.display(), error = %e, "Failed to create Cinder data directory");
        }
    }

    let db_path = data_dir.join("whatsapp.db");
    let cache_path = data_dir.join("ui_cache.json");
    let lock_path = data_dir.join("app_lock.json");
    let mut cache = UiCache::load_or_default(&cache_path);
    cache.relink_local_stickers(&stickers_dir);
    let lock_cfg = AppLockConfig::load_or_default(&lock_path);
    let pending_startup_link = link_from_cli_args();

    let (chat_names, mention_names) = cache.notify_name_maps();
    let notify_policy = Arc::new(Mutex::new(NotifyPolicy {
        muted: cache.muted,
        quiet_hours: cache.prefs.quiet_hours,
        quiet_start: cache.prefs.quiet_start.clone(),
        quiet_end: cache.prefs.quiet_end.clone(),
        hide_notif_content: cache.prefs.privacy.enabled && cache.prefs.privacy.hide_notif_content,
        respect_muted_chats: cache.prefs.respect_muted_chats,
        notify_when_focused: cache.prefs.notify_when_focused,
        window_focused: true,
        muted_jids: cache.muted_chat_jids(),
        archived_jids: cache.archived_chat_jids(),
        chat_names,
        mention_names,
        theme: NotifyTheme {
            dark_mode: cache.dark_mode,
            theme_style: cache.prefs.theme_style,
            bubble_style: cache.prefs.bubble_style,
        },
        sound: cache.prefs.notif_sound,
        custom_sound_path: cache.prefs.notif_custom_sound_path.clone(),
        sound_volume: cache.prefs.notif_sound_volume,
    }));

    let (cmd_tx, cmd_rx) = tokio_mpsc::unbounded_channel();
    let (evt_tx, evt_rx) = std_mpsc::channel();
    let egui_ctx_slot: Arc<Mutex<Option<egui::Context>>> = Arc::new(Mutex::new(None));
    let open_chat_signal: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    crate::notify::init_click_target(
        Arc::clone(&show_window_signal),
        Arc::clone(&open_chat_signal),
        Arc::clone(&egui_ctx_slot),
    );

    if let Some(guard) = _single_instance.as_ref().map(Arc::clone) {
        let sig = Arc::clone(&show_window_signal);
        let closing = Arc::clone(&closing_signal);
        let ctx_slot = Arc::clone(&egui_ctx_slot);
        let _ = std::thread::Builder::new()
            .name("cinder-instance-wake".into())
            .spawn(move || {
                while !closing.load(Ordering::SeqCst) {
                    if guard.wait_show_requested(400) {
                        sig.store(true, Ordering::SeqCst);
                        let _ = crate::tray::restore_and_focus_main_window();
                        if let Ok(g) = ctx_slot.lock()
                            && let Some(ctx) = g.as_ref()
                        {
                            ctx.request_repaint();
                        }
                    }
                }
            });
    }

    let backend_handle = spawn_backend(
        BackendPaths {
            db_path,
            media_dir: media_dir.clone(),
            avatars_dir: avatars_dir.clone(),
            stickers_dir: stickers_dir.clone(),
        },
        cmd_rx,
        evt_tx,
        notify_policy.clone(),
        egui_ctx_slot.clone(),
    );

    let (icon_rgba, icon_w, icon_h) = generate_app_icon_rgba(64, false);
    let native_options = build_native_options(icon_rgba, icon_w, icon_h);

    let initial_muted = cache.muted;
    let initial_privacy = cache.prefs.privacy.enabled;
    let res = eframe::run_native(
        "Cinder",
        native_options,
        Box::new(move |cc| {
            let tray = match AppTray::new(initial_muted, initial_privacy) {
                Ok(t) => Some(t),
                Err(e) => {
                    warn!("System tray unavailable: {e}");
                    None
                }
            };
            Ok(Box::new(CinderApp::new(
                cc,
                cache_path,
                lock_path,
                avatars_dir,
                media_dir,
                stickers_dir,
                cache,
                lock_cfg,
                cmd_tx,
                evt_rx,
                notify_policy,
                pending_startup_link,
                egui_ctx_slot,
                show_window_signal,
                open_chat_signal,
                tray,
            )))
        }),
    );
    closing_signal.store(true, Ordering::SeqCst);
    if let Some(handle) = backend_handle {
        let _ = handle.join();
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tray::generate_app_icon_rgba;

    #[test]
    fn launch_options_are_medium_unmaximized_and_centered() {
        let (rgba, w, h) = generate_app_icon_rgba(64, false);
        let opts = build_native_options(rgba, w, h);
        assert!(opts.centered, "Cinder must open centered on screen");
        assert!(
            !opts.persist_window,
            "Cinder must not restore maximized/corner window placement on launch"
        );
        assert_eq!(opts.viewport.inner_size, Some(egui::vec2(1040.0, 660.0)));
        assert_eq!(opts.viewport.min_inner_size, Some(egui::vec2(360.0, 300.0)));
        assert_eq!(opts.viewport.maximized, Some(false));
    }

    #[cfg(windows)]
    #[test]
    fn single_instance_guard_signals_show_event_on_duplicate() {
        let suffix = format!(
            "{}_{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        );
        let m_name = format!("Local\\CinderTestMutex_{suffix}");
        let e_name = format!("Local\\CinderTestEvent_{suffix}");

        let primary = match SingleInstanceGuard::acquire(&m_name, &e_name) {
            InstanceAcquire::Primary(g) => g,
            InstanceAcquire::DuplicateSignaled => panic!("First acquire must succeed as Primary"),
        };

        let second = SingleInstanceGuard::acquire(&m_name, &e_name);
        assert!(
            matches!(second, InstanceAcquire::DuplicateSignaled),
            "Second acquire must detect primary instance and return DuplicateSignaled"
        );
        assert!(
            primary.wait_show_requested(100),
            "Primary instance show event must be signaled once when duplicate exits"
        );
        assert!(
            !primary.wait_show_requested(10),
            "Auto-reset show event should reset after being read"
        );
    }

    #[test]
    fn resolve_data_root_dir_handles_cargo_target_portable_and_installed_modes() {
        let cargo_target = PathBuf::from(r"C:\repo\target\release");
        let app_data = PathBuf::from(r"C:\Users\alice\AppData\Local");
        assert_eq!(
            resolve_data_root_dir(Some(&cargo_target), Some(&app_data)),
            PathBuf::from("data")
        );

        let cargo_deps = PathBuf::from(r"C:\repo\target\release\deps");
        assert_eq!(
            resolve_data_root_dir(Some(&cargo_deps), Some(&app_data)),
            PathBuf::from("data")
        );

        let tmp = std::env::temp_dir().join(format!("cinder_portable_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp);
        assert_eq!(
            resolve_data_root_dir(Some(&tmp), Some(&app_data)),
            tmp.join("data")
        );
        let _ = std::fs::remove_dir_all(&tmp);

        let missing_dir = std::env::temp_dir().join(format!(
            "cinder_unwritable_nonexistent_{}",
            std::process::id()
        ));
        assert_eq!(
            resolve_data_root_dir(Some(&missing_dir), Some(&app_data)),
            app_data.join("Cinder").join("data")
        );
    }
}

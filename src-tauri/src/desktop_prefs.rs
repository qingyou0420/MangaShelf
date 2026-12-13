//! Desktop integration preferences: system tray close-to-tray behavior and optional
//! Windows startup registration (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`).

use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, OnceLock,
    },
};

pub const AUTOSTART_ARG: &str = "--autostart";

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopIntegrationPrefs {
    #[serde(default = "default_true")]
    pub close_to_tray: bool,
    #[serde(default)]
    pub auto_start: bool,
    #[serde(default = "default_true")]
    pub start_minimized_to_tray: bool,
}

impl Default for DesktopIntegrationPrefs {
    fn default() -> Self {
        Self {
            close_to_tray: true,
            auto_start: false,
            start_minimized_to_tray: true,
        }
    }
}

static DESKTOP_PREFS_CACHE: OnceLock<Mutex<Option<DesktopIntegrationPrefs>>> = OnceLock::new();

fn prefs_file_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("APPDATA"))
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("MangaShelf").join("desktop-prefs.json")
}

fn load_prefs_from_path(path: &Path) -> DesktopIntegrationPrefs {
    fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<DesktopIntegrationPrefs>(&raw).ok())
        .unwrap_or_default()
}

fn save_prefs_to_path(path: &Path, prefs: &DesktopIntegrationPrefs) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("创建配置目录失败：{err}"))?;
    }
    let body = serde_json::to_string_pretty(prefs)
        .map_err(|err| format!("序列化桌面集成设置失败：{err}"))?;
    fs::write(path, body).map_err(|err| format!("写入桌面集成设置失败：{err}"))
}

pub fn format_autostart_command(exe_path: &Path, start_minimized: bool) -> String {
    let clean = crate::domain::strip_windows_verbatim_path(exe_path);
    let quoted = format!("\"{}\"", clean.to_string_lossy());
    if start_minimized {
        format!("{quoted} {AUTOSTART_ARG}")
    } else {
        quoted
    }
}

pub fn launched_with_autostart_flag() -> bool {
    std::env::args().any(|arg| arg == AUTOSTART_ARG || arg == "--minimized")
}

/// Process-wide single-instance guard backed by a Windows named kernel mutex + named
/// auto-reset wake event. Holding this guard prevents a second MangaShelf instance (and a
/// second system tray icon) from starting; secondary launches signal the wake event so the
/// existing instance restores and focuses its main window (even when hidden in the tray).
pub struct SingleInstanceGuard {
    #[cfg(target_os = "windows")]
    mutex_handle: isize,
    #[cfg(target_os = "windows")]
    wake_event_handle: isize,
    #[cfg(target_os = "windows")]
    stop_flag: Arc<AtomicBool>,
    #[cfg(target_os = "windows")]
    listener_thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

#[cfg(target_os = "windows")]
const SINGLE_INSTANCE_MUTEX_NAME: &str = "Local\\MangaShelf_SingleInstance_Mutex_v1";
#[cfg(target_os = "windows")]
const SINGLE_INSTANCE_WAKE_EVENT_NAME: &str = "Local\\MangaShelf_WakeMainWindow_Event_v1";

pub fn acquire_single_instance() -> Option<SingleInstanceGuard> {
    #[cfg(target_os = "windows")]
    {
        acquire_single_instance_named(
            SINGLE_INSTANCE_MUTEX_NAME,
            SINGLE_INSTANCE_WAKE_EVENT_NAME,
            !launched_with_autostart_flag(),
        )
    }
    #[cfg(not(target_os = "windows"))]
    {
        Some(SingleInstanceGuard {})
    }
}

#[cfg(target_os = "windows")]
fn acquire_single_instance_named(
    mutex_name: &str,
    event_name: &str,
    signal_existing: bool,
) -> Option<SingleInstanceGuard> {
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
    use windows_sys::Win32::System::Threading::{
        CreateEventW, CreateMutexW, OpenEventW, SetEvent, EVENT_MODIFY_STATE,
    };

    let mut mutex_wide: Vec<u16> = mutex_name.encode_utf16().collect();
    mutex_wide.push(0);
    let mut event_wide: Vec<u16> = event_name.encode_utf16().collect();
    event_wide.push(0);

    let mutex_handle = unsafe { CreateMutexW(std::ptr::null(), 1, mutex_wide.as_ptr()) };
    if mutex_handle.is_null() {
        // Fail open if OS refuses to create mutex so app stays usable
        return Some(SingleInstanceGuard {
            mutex_handle: 0,
            wake_event_handle: 0,
            stop_flag: Arc::new(AtomicBool::new(false)),
            listener_thread: Mutex::new(None),
        });
    }

    let last_err = unsafe { GetLastError() };
    if last_err == ERROR_ALREADY_EXISTS {
        unsafe {
            CloseHandle(mutex_handle);
        }
        if signal_existing {
            let existing_evt = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, event_wide.as_ptr()) };
            if !existing_evt.is_null() {
                unsafe {
                    SetEvent(existing_evt);
                    CloseHandle(existing_evt);
                }
            }
        }
        return None;
    }

    // Auto-reset event initially non-signaled
    let wake_event_handle = unsafe { CreateEventW(std::ptr::null(), 0, 0, event_wide.as_ptr()) };
    Some(SingleInstanceGuard {
        mutex_handle: mutex_handle as isize,
        wake_event_handle: wake_event_handle as isize,
        stop_flag: Arc::new(AtomicBool::new(false)),
        listener_thread: Mutex::new(None),
    })
}

impl SingleInstanceGuard {
    pub fn spawn_wake_listener<F>(&self, on_wake: F)
    where
        F: Fn() + Send + 'static,
    {
        #[cfg(target_os = "windows")]
        {
            if self.wake_event_handle == 0 {
                return;
            }
            let event_raw = self.wake_event_handle;
            let stop_flag = Arc::clone(&self.stop_flag);
            if let Ok(handle) = std::thread::Builder::new()
                .name("mangashelf-single-instance-wake".to_string())
                .spawn(move || {
                    use windows_sys::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
                    use windows_sys::Win32::System::Threading::{WaitForSingleObject, INFINITE};

                    loop {
                        let wait_res =
                            unsafe { WaitForSingleObject(event_raw as HANDLE, INFINITE) };
                        if stop_flag.load(Ordering::Acquire) {
                            break;
                        }
                        if wait_res == WAIT_OBJECT_0 {
                            on_wake();
                        } else {
                            break;
                        }
                    }
                })
            {
                if let Ok(mut slot) = self.listener_thread.lock() {
                    *slot = Some(handle);
                }
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = on_wake;
        }
    }
}

#[cfg(target_os = "windows")]
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
        use windows_sys::Win32::System::Threading::SetEvent;

        self.stop_flag.store(true, Ordering::SeqCst);
        if self.wake_event_handle != 0 {
            unsafe {
                SetEvent(self.wake_event_handle as HANDLE);
            }
        }
        if let Ok(mut slot) = self.listener_thread.lock() {
            if let Some(handle) = slot.take() {
                let _ = handle.join();
            }
        }
        if self.wake_event_handle != 0 {
            unsafe {
                CloseHandle(self.wake_event_handle as HANDLE);
            }
            self.wake_event_handle = 0;
        }
        if self.mutex_handle != 0 {
            unsafe {
                CloseHandle(self.mutex_handle as HANDLE);
            }
            self.mutex_handle = 0;
        }
    }
}

pub fn get_desktop_integration_prefs() -> DesktopIntegrationPrefs {
    let slot = DESKTOP_PREFS_CACHE.get_or_init(|| Mutex::new(None));
    let mut prefs = if let Ok(guard) = slot.lock() {
        if let Some(ref cached) = *guard {
            cached.clone()
        } else {
            load_prefs_from_path(&prefs_file_path())
        }
    } else {
        load_prefs_from_path(&prefs_file_path())
    };

    #[cfg(target_os = "windows")]
    {
        if let Some(reg_enabled) = read_windows_autostart_enabled() {
            prefs.auto_start = reg_enabled;
        }
    }

    if let Ok(mut guard) = slot.lock() {
        *guard = Some(prefs.clone());
    }
    prefs
}

pub fn should_close_to_tray() -> bool {
    let slot = DESKTOP_PREFS_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = slot.lock() {
        if let Some(ref cached) = *guard {
            return cached.close_to_tray;
        }
    }
    get_desktop_integration_prefs().close_to_tray
}

pub fn set_desktop_integration_prefs(
    prefs: DesktopIntegrationPrefs,
) -> Result<DesktopIntegrationPrefs, String> {
    #[cfg(target_os = "windows")]
    {
        sync_windows_autostart_registry(prefs.auto_start, prefs.start_minimized_to_tray)?;
    }

    save_prefs_to_path(&prefs_file_path(), &prefs)?;

    let slot = DESKTOP_PREFS_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = slot.lock() {
        *guard = Some(prefs.clone());
    }
    Ok(prefs)
}

#[cfg(target_os = "windows")]
const RUN_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run\0";
#[cfg(target_os = "windows")]
const RUN_VALUE_NAME: &str = "MangaShelf\0";

#[cfg(target_os = "windows")]
fn read_windows_autostart_enabled() -> Option<bool> {
    use windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND;
    use windows_sys::Win32::System::Registry::{
        RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ,
    };

    let subkey: Vec<u16> = RUN_SUBKEY.encode_utf16().collect();
    let value_name: Vec<u16> = RUN_VALUE_NAME.encode_utf16().collect();
    let mut buf = [0u16; 512];
    let mut buf_bytes = (buf.len() * std::mem::size_of::<u16>()) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            value_name.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr() as *mut std::ffi::c_void,
            &mut buf_bytes,
        )
    };
    if status == 0 {
        let u16_len = (buf_bytes as usize / 2).min(buf.len());
        let nul_pos = buf[..u16_len]
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(u16_len);
        let val = String::from_utf16_lossy(&buf[..nul_pos]);
        Some(!val.trim().is_empty())
    } else if status == ERROR_FILE_NOT_FOUND {
        Some(false)
    } else {
        None
    }
}

#[cfg(target_os = "windows")]
fn sync_windows_autostart_registry(enabled: bool, start_minimized: bool) -> Result<(), String> {
    use windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY,
        HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
    };

    let subkey: Vec<u16> = RUN_SUBKEY.encode_utf16().collect();
    let value_name: Vec<u16> = RUN_VALUE_NAME.encode_utf16().collect();

    if enabled {
        let exe = std::env::current_exe()
            .map_err(|err| format!("获取当前程序路径失败，无法设置开机自启：{err}"))?;
        let command = format_autostart_command(&exe, start_minimized);
        let mut command_wide: Vec<u16> = command.encode_utf16().collect();
        command_wide.push(0);

        let mut hkey: HKEY = std::ptr::null_mut();
        let open_status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                0,
                std::ptr::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                std::ptr::null(),
                &mut hkey,
                std::ptr::null_mut(),
            )
        };
        if open_status != 0 {
            return Err(format!("打开 Windows 开机启动注册表项失败（错误码 {open_status}）"));
        }

        let byte_len = (command_wide.len() * std::mem::size_of::<u16>()) as u32;
        let set_status = unsafe {
            RegSetValueExW(
                hkey,
                value_name.as_ptr(),
                0,
                REG_SZ,
                command_wide.as_ptr() as *const u8,
                byte_len,
            )
        };
        unsafe {
            RegCloseKey(hkey);
        }
        if set_status != 0 {
            return Err(format!("写入 Windows 开机启动项失败（错误码 {set_status}）"));
        }
        Ok(())
    } else {
        let mut hkey: HKEY = std::ptr::null_mut();
        let open_status = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                0,
                KEY_SET_VALUE,
                &mut hkey,
            )
        };
        if open_status == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        if open_status != 0 {
            return Err(format!("打开 Windows 开机启动注册表项失败（错误码 {open_status}）"));
        }

        let del_status = unsafe { RegDeleteValueW(hkey, value_name.as_ptr()) };
        unsafe {
            RegCloseKey(hkey);
        }
        if del_status != 0 && del_status != ERROR_FILE_NOT_FOUND {
            return Err(format!("移除 Windows 开机启动项失败（错误码 {del_status}）"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_prefs_default_and_roundtrip_persistence() {
        let temp = tempfile::tempdir().expect("tempdir");
        let path = temp.path().join("desktop-prefs.json");

        let defaults = load_prefs_from_path(&path);
        assert!(defaults.close_to_tray);
        assert!(!defaults.auto_start);
        assert!(defaults.start_minimized_to_tray);

        let updated = DesktopIntegrationPrefs {
            close_to_tray: false,
            auto_start: true,
            start_minimized_to_tray: false,
        };
        save_prefs_to_path(&path, &updated).expect("save prefs");
        assert_eq!(load_prefs_from_path(&path), updated);
    }

    #[test]
    fn formats_autostart_command_with_optional_minimized_flag() {
        let exe = Path::new(r"\\?\C:\Program Files\MangaShelf\MangaShelf.exe");
        assert_eq!(
            format_autostart_command(exe, true),
            "\"C:\\Program Files\\MangaShelf\\MangaShelf.exe\" --autostart"
        );
        assert_eq!(
            format_autostart_command(exe, false),
            "\"C:\\Program Files\\MangaShelf\\MangaShelf.exe\""
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn single_instance_blocks_second_launch_and_wakes_primary() {
        use std::sync::atomic::AtomicUsize;
        use std::time::Duration;

        let uniq = format!(
            "{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let mutex_name = format!("Local\\MangaShelf_TestMutex_{uniq}");
        let event_name = format!("Local\\MangaShelf_TestEvent_{uniq}");

        let primary = acquire_single_instance_named(&mutex_name, &event_name, true)
            .expect("first instance must acquire single-instance lock");
        let wakes = Arc::new(AtomicUsize::new(0));
        let wakes_clone = Arc::clone(&wakes);
        primary.spawn_wake_listener(move || {
            wakes_clone.fetch_add(1, Ordering::SeqCst);
        });

        // Second launch must fail to acquire and signal the primary wake listener
        let second = acquire_single_instance_named(&mutex_name, &event_name, true);
        assert!(second.is_none(), "second instance must be rejected");

        for _ in 0..40 {
            if wakes.load(Ordering::SeqCst) > 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        assert_eq!(wakes.load(Ordering::SeqCst), 1);

        // Once primary exits and drops guard, a subsequent launch can acquire the lock again
        drop(primary);
        let after_exit = acquire_single_instance_named(&mutex_name, &event_name, true);
        assert!(after_exit.is_some(), "new launch must succeed after primary exits");
    }
}

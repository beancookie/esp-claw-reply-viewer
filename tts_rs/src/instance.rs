//! Single-instance control.
//!
//! A named mutex marks "an ESP-Claw TTS instance is already running". A
//! duplicate launch posts `WM_APP_SHOW` to the existing tray window so it opens
//! the admin page, then exits. `--restart` waits (up to 15 seconds) for the old
//! instance to release the mutex before continuing startup.

#[cfg(windows)]
pub const WINDOW_CLASS: &str = "EspClawTtsTrayWindow";
/// Ask the existing instance to open the admin page.
#[cfg(windows)]
pub const WM_APP_SHOW: u32 = 0x8000 + 2;

#[cfg(windows)]
const MUTEX_NAME: &str = "Local\\EspClawTts.SingleInstance";

/// Returns `true` when this process becomes the unique instance; `false` means
/// an existing instance took over this launch (it was asked to open its page).
#[cfg(windows)]
pub fn acquire(restart: bool) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW};

    let name = wide(MUTEX_NAME);
    let class = wide(WINDOW_CLASS);

    if restart {
        // The tray "restart" item starts us while the old process is exiting;
        // wait up to 15 seconds for it to release the mutex.
        for _ in 0..75 {
            if let Some(handle) = create_mutex(&name) {
                // Keep the handle alive until process exit; intentionally not closed.
                let _ = handle;
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        return false;
    }

    if let Some(handle) = create_mutex(&name) {
        // Keep the handle alive until process exit; intentionally not closed.
        let _ = handle;
        return true;
    }

    // The window may still be starting up: retry briefly so a duplicate launch
    // reliably opens the page.
    for _ in 0..20 {
        let hwnd = unsafe { FindWindowW(class.as_ptr(), std::ptr::null()) };
        if !hwnd.is_null() {
            unsafe {
                PostMessageW(hwnd, WM_APP_SHOW, 0, 0);
            }
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    false
}

#[cfg(not(windows))]
pub fn acquire(_restart: bool) -> bool {
    true
}

#[cfg(windows)]
fn create_mutex(name: &[u16]) -> Option<windows_sys::Win32::Foundation::HANDLE> {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError};
    use windows_sys::Win32::System::Threading::CreateMutexW;

    let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
    if handle.is_null() {
        return None;
    }
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        unsafe {
            CloseHandle(handle);
        }
        None
    } else {
        Some(handle)
    }
}

#[cfg(windows)]
fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

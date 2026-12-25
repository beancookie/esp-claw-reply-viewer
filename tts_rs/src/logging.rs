//! Lightweight rotating file logging plus Windows console / message box helpers.
//!
//! Release builds use the Windows GUI subsystem (no console); logs go to
//! `<data_dir>/logs/tts.log` and rotate at about 2 MiB.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;

struct Logger {
    dir: PathBuf,
    console: bool,
    lock: Mutex<()>,
}

static LOGGER: OnceLock<Logger> = OnceLock::new();

/// Whether the process was started with `--console` (or is a debug build).
pub fn console_mode() -> bool {
    cfg!(debug_assertions) || std::env::args().any(|arg| arg == "--console")
}

/// Initialize the global logger. Best effort: a read-only data directory must
/// not prevent the service from starting.
pub fn init(dir: PathBuf, console: bool) {
    let _ = std::fs::create_dir_all(&dir);
    let _ = LOGGER.set(Logger {
        dir,
        console,
        lock: Mutex::new(()),
    });
}

pub fn log_path() -> Option<PathBuf> {
    LOGGER.get().map(|logger| logger.dir.join("tts.log"))
}

/// Append one log line. Safe to call before `init` (silently ignored).
pub fn log(level: &str, message: &str) {
    let Some(logger) = LOGGER.get() else {
        return;
    };
    let clean = message.replace(['\r', '\n'], " ");
    let line = format!("{} [{level}] {clean}", now());
    let _guard = logger
        .lock
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let path = logger.dir.join("tts.log");
    if std::fs::metadata(&path)
        .map(|meta| meta.len() > MAX_LOG_BYTES)
        .unwrap_or(false)
    {
        let rotated = logger.dir.join("tts.log.1");
        let _ = std::fs::remove_file(&rotated);
        if std::fs::rename(&path, &rotated).is_err() {
            let _ = std::fs::remove_file(&path);
        }
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = file.write_all(line.as_bytes());
        let _ = file.write_all(b"\n");
        let _ = file.flush();
    }
    if logger.console {
        println!("{line}");
    }
}

/// Report a startup failure: log it, then show a message box in GUI mode or
/// print to stderr in console mode.
pub fn startup_error(title: &str, message: &str) {
    log("ERROR", message);
    if console_mode() {
        eprintln!("{title}: {message}");
        return;
    }
    #[cfg(windows)]
    message_box(title, message);
    #[cfg(not(windows))]
    eprintln!("{title}: {message}");
}

#[cfg(windows)]
pub fn message_box(title: &str, text: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MessageBoxW,
    };

    let title: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let text: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONERROR | MB_SETFOREGROUND,
        );
    }
}

/// Attach to the console of the parent process and redirect standard output
/// and error to `CONOUT$` when launched from a terminal without redirected
/// handles.
#[cfg(windows)]
pub fn attach_console() {
    use std::ptr;
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_GENERIC_WRITE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
        SetStdHandle,
    };

    unsafe {
        let existing = GetStdHandle(STD_OUTPUT_HANDLE);
        if !existing.is_null() && existing != INVALID_HANDLE_VALUE {
            // Output is already redirected to a pipe/file; keep it as-is.
            return;
        }
    }

    let name: Vec<u16> = "CONOUT$\0".encode_utf16().collect();
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        let mut handle = CreateFileW(
            name.as_ptr(),
            FILE_GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            ptr::null(),
            OPEN_EXISTING,
            0,
            ptr::null_mut(),
        );
        if handle == INVALID_HANDLE_VALUE {
            // No parent console (for example double-clicked): fall back to NUL
            // so `println!` cannot fail.
            let nul: Vec<u16> = "NUL\0".encode_utf16().collect();
            handle = CreateFileW(
                nul.as_ptr(),
                FILE_GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                ptr::null(),
                OPEN_EXISTING,
                0,
                ptr::null_mut(),
            );
        }
        if handle != INVALID_HANDLE_VALUE {
            SetStdHandle(STD_OUTPUT_HANDLE, handle);
            SetStdHandle(STD_ERROR_HANDLE, handle);
        }
    }
}

#[cfg(not(windows))]
pub fn attach_console() {}

/// Write one line to a specific log file (used by startup paths before/without
/// the global data-dir logger, such as fatal bind failures).
pub fn append_to(dir: &Path, file_name: &str, level: &str, message: &str) {
    let _ = std::fs::create_dir_all(dir);
    let path = dir.join(file_name);
    let clean = message.replace(['\r', '\n'], " ");
    let line = format!("{} [{level}] {clean}\n", now());
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = file.write_all(line.as_bytes());
    }
}

#[cfg(windows)]
fn now() -> String {
    use windows_sys::Win32::Foundation::SYSTEMTIME;
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;

    let mut time: SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe { GetLocalTime(&mut time) };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
        time.wYear,
        time.wMonth,
        time.wDay,
        time.wHour,
        time.wMinute,
        time.wSecond,
        time.wMilliseconds
    )
}

#[cfg(not(windows))]
fn now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    format!("epoch {secs}")
}

//! Open URLs and folders with native Windows helpers.
//!
//! Adapted from the Milora pattern: resolve the default browser executable
//! from the registry and launch it directly (some machines have a broken URL
//! association hash where `cmd /C start` silently fails), then fall back to
//! common browser install paths, and only then to the shell association.

use std::path::Path;

/// Open `url` in the user's default browser. Best effort; failures are logged.
pub fn open(url: &str) {
    #[cfg(windows)]
    {
        open_windows(url);
    }
    #[cfg(not(windows))]
    {
        if let Err(error) = std::process::Command::new("xdg-open").arg(url).spawn() {
            crate::logging::log("WARN", &format!("启动浏览器失败：{error}"));
        }
    }
}

/// Open a folder in the system file manager. Returns whether the command was
/// spawned successfully.
pub fn open_folder(path: &Path) -> bool {
    #[cfg(windows)]
    {
        let _ = std::fs::create_dir_all(path);
        match std::process::Command::new("explorer.exe").arg(path).spawn() {
            Ok(_) => true,
            Err(error) => {
                crate::logging::log("WARN", &format!("打开文件夹失败：{error}"));
                false
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = std::fs::create_dir_all(path);
        std::process::Command::new("xdg-open")
            .arg(path)
            .spawn()
            .is_ok()
    }
}

#[cfg(windows)]
fn open_windows(url: &str) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let exe = default_browser_exe().or_else(common_browser_exe);
    if let Some(exe) = exe {
        match std::process::Command::new(&exe)
            .arg(url)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
        {
            Ok(child) => {
                crate::logging::log(
                    "INFO",
                    &format!("已用 {} 打开 {url}（pid {}）", exe.display(), child.id()),
                );
                return;
            }
            Err(error) => {
                crate::logging::log(
                    "WARN",
                    &format!("启动浏览器失败：{}（{error}）", exe.display()),
                );
            }
        }
    }

    let _ = std::process::Command::new("cmd")
        .args(["/C", "start", ""])
        .arg(url)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
    crate::logging::log("INFO", &format!("已请求系统打开 {url}"));
}

/// Resolve the `http` protocol default browser's executable from the registry.
#[cfg(windows)]
fn default_browser_exe() -> Option<std::path::PathBuf> {
    let prog_id = reg_string(
        windows_sys::Win32::System::Registry::HKEY_CURRENT_USER,
        r"Software\Microsoft\Windows\Shell\Associations\UrlAssociations\http\UserChoice",
        "ProgId",
    )?;
    let command = reg_string(
        windows_sys::Win32::System::Registry::HKEY_CLASSES_ROOT,
        &format!(r"{prog_id}\shell\open\command"),
        "",
    )?;
    browser_command_exe(&command)
}

/// Extract the executable from a `"...\chrome.exe" --single-argument %1` style
/// command.
#[cfg(windows)]
fn browser_command_exe(command: &str) -> Option<std::path::PathBuf> {
    let command = command.trim();
    let path = if let Some(rest) = command.strip_prefix('"') {
        rest.split('"').next().unwrap_or_default()
    } else {
        command.split_whitespace().next().unwrap_or_default()
    };
    let path = std::path::PathBuf::from(path);
    path.is_file().then_some(path)
}

/// Fallback browser locations when the registry association is unusable.
#[cfg(windows)]
fn common_browser_exe() -> Option<std::path::PathBuf> {
    let candidates = [
        ("ProgramFiles", r"Google\Chrome\Application\chrome.exe"),
        ("ProgramFiles(x86)", r"Google\Chrome\Application\chrome.exe"),
        ("LOCALAPPDATA", r"Google\Chrome\Application\chrome.exe"),
        (
            "ProgramFiles(x86)",
            r"Microsoft\Edge\Application\msedge.exe",
        ),
        ("ProgramFiles", r"Microsoft\Edge\Application\msedge.exe"),
        ("ProgramFiles", r"Mozilla Firefox\firefox.exe"),
        (
            "ProgramFiles",
            r"BraveSoftware\Brave-Browser\Application\brave.exe",
        ),
    ];
    candidates.into_iter().find_map(|(variable, rest)| {
        let base = std::env::var_os(variable)?;
        let path = std::path::PathBuf::from(base).join(rest);
        path.is_file().then_some(path)
    })
}

/// Read a `REG_SZ` registry value; returns `None` when missing/not a string.
#[cfg(windows)]
pub(crate) fn reg_string(
    root: windows_sys::Win32::System::Registry::HKEY,
    subkey: &str,
    value: &str,
) -> Option<String> {
    use windows_sys::Win32::System::Registry::{RRF_RT_REG_SZ, RegGetValueW};

    let subkey = wide(subkey);
    let value = wide(value);
    let mut bytes: u32 = 1024;
    loop {
        let mut buffer = vec![0u16; (bytes as usize) / 2];
        let mut size = bytes;
        let result = unsafe {
            RegGetValueW(
                root,
                subkey.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buffer.as_mut_ptr() as *mut _,
                &mut size,
            )
        };
        if result == 0 {
            let len = buffer
                .iter()
                .position(|&unit| unit == 0)
                .unwrap_or(buffer.len());
            return Some(String::from_utf16_lossy(&buffer[..len]));
        }
        // 234 = ERROR_MORE_DATA: grow to the reported size and retry.
        if result != 234 || size <= bytes || size > 1 << 20 {
            return None;
        }
        bytes = size;
    }
}

#[cfg(windows)]
pub(crate) fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

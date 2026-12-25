//! Windows current-user autostart via the `HKCU\...\Run` registry value.
//!
//! No administrator rights are needed. The value points at this executable with
//! `--no-open` (and the non-default data directory/port when applicable) so the
//! service starts quietly in the tray on login.

use std::path::Path;

use serde::Serialize;

use crate::config;

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE_NAME: &str = "EspClawTts";

#[derive(Debug, Clone, Serialize)]
pub struct AutostartStatus {
    pub supported: bool,
    pub enabled: bool,
    pub command: Option<String>,
}

/// Build the command line stored in the `Run` value.
pub fn expected_command(data_dir: &Path, port: u16) -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let mut command = format!("\"{}\" --no-open", exe.display());
    if data_dir != config::default_data_dir() {
        command.push_str(&format!(" --data-dir \"{}\"", data_dir.display()));
    }
    if port != config::DEFAULT_PORT {
        command.push_str(&format!(" --port {port}"));
    }
    Some(command)
}

pub fn status(data_dir: &Path, port: u16) -> AutostartStatus {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Registry::HKEY_CURRENT_USER;
        let value = crate::browser::reg_string(HKEY_CURRENT_USER, RUN_KEY, VALUE_NAME)
            .filter(|value| !value.trim().is_empty());
        let expected = expected_command(data_dir, port);
        // The Run entry is enabled whenever a non-empty command is present.
        // Keep `command` in the payload so the UI can show stale/moved paths.
        AutostartStatus {
            supported: true,
            enabled: value.is_some(),
            command: value.or(expected),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (data_dir, port);
        AutostartStatus {
            supported: false,
            enabled: false,
            command: None,
        }
    }
}

pub fn set_enabled(enabled: bool, data_dir: &Path, port: u16) -> Result<AutostartStatus, String> {
    #[cfg(windows)]
    {
        if enabled {
            let command = expected_command(data_dir, port)
                .ok_or_else(|| "无法确定当前可执行文件路径".to_string())?;
            write_run_value(Some(&command))?;
        } else {
            write_run_value(None)?;
        }
        Ok(status(data_dir, port))
    }
    #[cfg(not(windows))]
    {
        let _ = (enabled, data_dir, port);
        Err("当前平台不支持开机自启（仅支持 Windows）".to_string())
    }
}

#[cfg(windows)]
fn write_run_value(command: Option<&str>) -> Result<(), String> {
    use std::ptr;

    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegCreateKeyExW,
        RegDeleteValueW, RegOpenKeyExW, RegSetValueExW,
    };

    let subkey = crate::browser::wide(RUN_KEY);
    let value_name = crate::browser::wide(VALUE_NAME);

    if let Some(command) = command {
        let mut key: HKEY = ptr::null_mut();
        let mut disposition: u32 = 0;
        let code = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                0,
                ptr::null(),
                0,
                KEY_SET_VALUE,
                ptr::null(),
                &mut key,
                &mut disposition,
            )
        };
        if code != 0 {
            return Err(format!(
                "打开开机自启注册表项失败：{}",
                std::io::Error::from_raw_os_error(code as i32)
            ));
        }
        let wide_command: Vec<u16> = command.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = wide_command.len() * std::mem::size_of::<u16>();
        let code = unsafe {
            RegSetValueExW(
                key,
                value_name.as_ptr(),
                0,
                REG_SZ,
                wide_command.as_ptr() as *const u8,
                bytes as u32,
            )
        };
        unsafe {
            RegCloseKey(key);
        }
        if code != 0 {
            return Err(format!(
                "写入开机自启设置失败：{}",
                std::io::Error::from_raw_os_error(code as i32)
            ));
        }
        Ok(())
    } else {
        let mut key: HKEY = ptr::null_mut();
        let code = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                0,
                KEY_SET_VALUE,
                &mut key,
            )
        };
        // Missing key or missing value both mean autostart is already off.
        if code == 2 {
            return Ok(());
        }
        if code != 0 {
            return Err(format!(
                "打开开机自启注册表项失败：{}",
                std::io::Error::from_raw_os_error(code as i32)
            ));
        }
        let code = unsafe { RegDeleteValueW(key, value_name.as_ptr()) };
        unsafe {
            RegCloseKey(key);
        }
        // 2 = ERROR_FILE_NOT_FOUND: value already absent.
        if code != 0 && code != 2 {
            return Err(format!(
                "移除开机自启设置失败：{}",
                std::io::Error::from_raw_os_error(code as i32)
            ));
        }
        Ok(())
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn command_quotes_exe_and_flags() {
        let command = expected_command(Path::new(r"C:\nonexistent-data"), 5001).unwrap();
        assert!(command.starts_with('"'));
        assert!(command.contains("--no-open"));
        assert!(command.contains("--port 5001"));
        assert!(command.contains("--data-dir \"C:\\nonexistent-data\""));
    }
}

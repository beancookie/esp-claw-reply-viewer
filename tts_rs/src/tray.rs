//! Native Windows system tray icon for the background TTS service.
//!
//! Release builds have no console window; the tray is the persistent entry
//! point. Left click / double click opens the admin page, right click shows a
//! Chinese menu: open page, open data folder, restart service, exit service.
//! Only `windows-sys` is used; non-Windows builds compile to a no-op.

#[cfg(windows)]
use std::path::PathBuf;
#[cfg(windows)]
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
#[cfg(windows)]
use std::sync::{Arc, OnceLock};

#[cfg(windows)]
use tokio::sync::Notify;
#[cfg(windows)]
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
#[cfg(windows)]
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
#[cfg(windows)]
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_SETVERSION, NOTIFYICON_VERSION_4,
    NOTIFYICONDATAW, Shell_NotifyIconW,
};
#[cfg(windows)]
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GetCursorPos, GetMessageW, GetSystemMetrics, HICON, HMENU, IDI_APPLICATION,
    IMAGE_ICON, LR_DEFAULTCOLOR, LR_LOADFROMFILE, LoadIconW, LoadImageW, MF_SEPARATOR, MF_STRING,
    MSG, PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SM_CXSMICON,
    SM_CYSMICON, SetForegroundWindow, SetMenuDefaultItem, TPM_BOTTOMALIGN, TPM_LEFTALIGN,
    TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage, WM_APP,
    WM_CLOSE, WM_CONTEXTMENU, WM_DESTROY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP,
    WNDCLASSW,
};

#[cfg(windows)]
const WM_APP_TRAY: u32 = WM_APP + 1;
#[cfg(windows)]
const ICON_ID: u32 = 1;
#[cfg(windows)]
const CMD_OPEN: u32 = 1;
#[cfg(windows)]
const CMD_FOLDER: u32 = 2;
#[cfg(windows)]
const CMD_RESTART: u32 = 3;
#[cfg(windows)]
const CMD_EXIT: u32 = 4;

#[cfg(windows)]
static WINDOW: AtomicIsize = AtomicIsize::new(0);
#[cfg(windows)]
static ICON_ADDED: AtomicBool = AtomicBool::new(false);
#[cfg(windows)]
static CONTEXT: OnceLock<Context> = OnceLock::new();

#[cfg(windows)]
struct Context {
    url: String,
    data_dir: PathBuf,
    port: u16,
    icon_path: Option<PathBuf>,
    quit: Arc<Notify>,
    tooltip: String,
    taskbar_created: u32,
    icon_handle: AtomicIsize,
}

/// Start the tray thread. Returns `None` on non-Windows platforms.
pub fn spawn(
    url: String,
    data_dir: std::path::PathBuf,
    port: u16,
    icon_path: Option<std::path::PathBuf>,
    quit: Arc<Notify>,
) -> Option<std::thread::JoinHandle<()>> {
    #[cfg(windows)]
    {
        std::thread::Builder::new()
            .name("esp-claw-tts-tray".into())
            .spawn(move || unsafe { run(url, data_dir, port, icon_path, quit) })
            .ok()
    }
    #[cfg(not(windows))]
    {
        let _ = (url, data_dir, port, icon_path, quit);
        None
    }
}

/// Ask the tray thread to remove the icon and leave its message loop. The main
/// thread calls this after the HTTP service stops.
pub fn stop() {
    #[cfg(windows)]
    unsafe {
        let hwnd = WINDOW.load(Ordering::SeqCst) as HWND;
        if !hwnd.is_null() {
            // Remove from the notification area first so a blocked menu cannot
            // leave a ghost icon behind.
            remove_icon(hwnd);
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
        }
    }
}

/// Find a fallback icon next to the executable or in the source checkout.
pub fn find_icon() -> Option<std::path::PathBuf> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(std::path::Path::to_path_buf));
    let mut candidates = Vec::new();
    if let Some(dir) = exe_dir {
        candidates.push(dir.join("esp-claw-tts.ico"));
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("assets").join("esp-claw-tts.ico"));
    }
    candidates.into_iter().find(|path| path.is_file())
}

#[cfg(windows)]
unsafe fn run(
    url: String,
    data_dir: PathBuf,
    port: u16,
    icon_path: Option<PathBuf>,
    quit: Arc<Notify>,
) {
    crate::logging::log("INFO", "托盘线程启动");

    let taskbar_created = unsafe { RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) };
    let tooltip = format!("ESP-Claw TTS · {url}");
    let _ = CONTEXT.set(Context {
        url,
        data_dir,
        port,
        icon_path,
        quit,
        tooltip,
        taskbar_created,
        icon_handle: AtomicIsize::new(0),
    });
    let Some(ctx) = CONTEXT.get() else { return };

    let instance = unsafe { GetModuleHandleW(std::ptr::null()) };
    let class_name = wide(crate::instance::WINDOW_CLASS);
    let window_name = wide("ESP-Claw TTS");
    let class = WNDCLASSW {
        style: 0,
        lpfnWndProc: Some(wndproc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: instance,
        hIcon: unsafe { load_icon(ctx) },
        hCursor: std::ptr::null_mut(),
        hbrBackground: std::ptr::null_mut(),
        lpszMenuName: std::ptr::null(),
        lpszClassName: class_name.as_ptr(),
    };
    // Returns 0 if the class was already registered; window creation can still
    // proceed with the existing class.
    let atom = unsafe { RegisterClassW(&class) };
    if atom == 0 {
        let error = unsafe { windows_sys::Win32::Foundation::GetLastError() };
        crate::logging::log("WARN", &format!("RegisterClassW 失败：{error}"));
    }

    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class_name.as_ptr(),
            window_name.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        )
    };
    if hwnd.is_null() {
        let error = unsafe { windows_sys::Win32::Foundation::GetLastError() };
        crate::logging::log("WARN", &format!("创建托盘窗口失败：{error}"));
        return;
    }

    WINDOW.store(hwnd as isize, Ordering::SeqCst);
    let added = unsafe { add_icon(hwnd, ctx) };
    crate::logging::log(
        "INFO",
        if added {
            "托盘图标已添加"
        } else {
            "托盘图标添加失败"
        },
    );

    let mut message: MSG = unsafe { std::mem::zeroed() };
    loop {
        let result = unsafe { GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) };
        if result == 0 {
            crate::logging::log("INFO", "托盘消息循环收到 WM_QUIT");
            break;
        }
        if result == -1 {
            let error = unsafe { windows_sys::Win32::Foundation::GetLastError() };
            crate::logging::log("WARN", &format!("GetMessageW 失败：{error}"));
            break;
        }
        unsafe {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }

    WINDOW.store(0, Ordering::SeqCst);
    crate::logging::log("INFO", "托盘线程结束");
}

#[cfg(windows)]
unsafe extern "system" fn wndproc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let context = CONTEXT.get();

    if message == WM_APP_TRAY {
        // Version 4 notification: the low 16 bits of lParam are the mouse event.
        match (lparam as u32) & 0xFFFF {
            WM_LBUTTONUP | WM_LBUTTONDBLCLK => unsafe { open_page() },
            WM_RBUTTONUP | WM_CONTEXTMENU => unsafe { show_menu(hwnd) },
            _ => {}
        }
        return 0;
    }

    if message == crate::instance::WM_APP_SHOW {
        unsafe { open_page() };
        return 0;
    }

    if let Some(context) = context
        && message == context.taskbar_created
    {
        // Explorer restarted: re-add the notification icon.
        ICON_ADDED.store(false, Ordering::SeqCst);
        unsafe { add_icon(hwnd, context) };
        return 0;
    }

    match message {
        WM_CLOSE => {
            unsafe { DestroyWindow(hwnd) };
            0
        }
        WM_DESTROY => {
            unsafe {
                remove_icon(hwnd);
                WINDOW.store(0, Ordering::SeqCst);
                PostQuitMessage(0);
            }
            if let Some(context) = context {
                context.quit.notify_one();
            }
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

#[cfg(windows)]
unsafe fn add_icon(hwnd: HWND, context: &Context) -> bool {
    if ICON_ADDED.load(Ordering::SeqCst) {
        return true;
    }
    let mut data: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    data.hWnd = hwnd;
    data.uID = ICON_ID;
    data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    data.uCallbackMessage = WM_APP_TRAY;
    data.hIcon = context.icon_handle.load(Ordering::SeqCst) as HICON;
    copy_wide(&mut data.szTip, &context.tooltip);
    if unsafe { Shell_NotifyIconW(NIM_ADD, &data) } == 0 {
        return false;
    }
    ICON_ADDED.store(true, Ordering::SeqCst);
    data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
    unsafe {
        Shell_NotifyIconW(NIM_SETVERSION, &data);
    }
    true
}

#[cfg(windows)]
unsafe fn remove_icon(hwnd: HWND) {
    if !ICON_ADDED.swap(false, Ordering::SeqCst) {
        return;
    }
    let mut data: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    data.hWnd = hwnd;
    data.uID = ICON_ID;
    unsafe {
        Shell_NotifyIconW(NIM_DELETE, &data);
    }
}

#[cfg(windows)]
unsafe fn show_menu(hwnd: HWND) {
    let Some(context) = CONTEXT.get() else { return };
    let menu = unsafe { CreatePopupMenu() };
    if menu.is_null() {
        return;
    }

    unsafe {
        append(menu, "打开管理页面", CMD_OPEN);
        append(menu, "打开数据目录", CMD_FOLDER);
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        append(menu, "重启服务", CMD_RESTART);
        append(menu, "退出服务", CMD_EXIT);
        SetMenuDefaultItem(menu, CMD_OPEN, 0);

        let mut point = POINT { x: 0, y: 0 };
        GetCursorPos(&mut point);
        SetForegroundWindow(hwnd);
        let command = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_NONOTIFY,
            point.x,
            point.y,
            0,
            hwnd,
            std::ptr::null(),
        );
        DestroyMenu(menu);
        // Without this the menu can stay "stuck" on screen on some systems.
        PostMessageW(hwnd, WM_NULL, 0, 0);

        match command as u32 {
            CMD_OPEN => open_page(),
            CMD_FOLDER => open_folder(&context.data_dir),
            CMD_RESTART => restart(),
            CMD_EXIT => exit(),
            _ => {}
        }
    }
}

#[cfg(windows)]
unsafe fn append(menu: HMENU, label: &str, id: u32) {
    let text = wide(label);
    unsafe {
        AppendMenuW(menu, MF_STRING, id as usize, text.as_ptr());
    }
}

#[cfg(windows)]
unsafe fn open_page() {
    if let Some(context) = CONTEXT.get() {
        crate::browser::open(&context.url);
    }
}

#[cfg(windows)]
unsafe fn open_folder(path: &std::path::Path) {
    let _ = crate::browser::open_folder(path);
}

#[cfg(windows)]
unsafe fn restart() {
    let Some(context) = CONTEXT.get() else {
        return;
    };
    crate::logging::log("INFO", "托盘菜单：重启服务");
    if let Ok(exe) = std::env::current_exe() {
        let result = std::process::Command::new(exe)
            .arg("--restart")
            .arg("--no-open")
            .arg("--port")
            .arg(context.port.to_string())
            .arg("--data-dir")
            .arg(&context.data_dir)
            .spawn();
        if let Err(error) = result {
            crate::logging::log("WARN", &format!("启动新实例失败：{error}"));
        }
    }
    unsafe { exit() };
}

#[cfg(windows)]
unsafe fn exit() {
    if let Some(context) = CONTEXT.get() {
        crate::logging::log("INFO", "托盘菜单：退出服务");
        context.quit.notify_one();
    }
    let hwnd = WINDOW.load(Ordering::SeqCst) as HWND;
    if !hwnd.is_null() {
        unsafe {
            remove_icon(hwnd);
            DestroyWindow(hwnd);
        }
    }
}

#[cfg(windows)]
unsafe fn load_icon(context: &Context) -> HICON {
    let instance = unsafe { GetModuleHandleW(std::ptr::null()) };
    let width = unsafe { GetSystemMetrics(SM_CXSMICON) };
    let height = unsafe { GetSystemMetrics(SM_CYSMICON) };

    // Resource ID 1 is embedded by build.rs. MAKEINTRESOURCEW(1) is an integer
    // cast to a pointer, i.e. address 1 (not a dangling typed pointer).
    let embedded = unsafe {
        LoadImageW(
            instance,
            std::ptr::without_provenance::<u16>(ICON_ID as usize),
            IMAGE_ICON,
            width,
            height,
            LR_DEFAULTCOLOR,
        )
    };
    if !embedded.is_null() {
        let icon = embedded as HICON;
        context.icon_handle.store(icon as isize, Ordering::SeqCst);
        return icon;
    }

    if let Some(path) = &context.icon_path {
        let text = wide(&path.display().to_string());
        let loaded = unsafe {
            LoadImageW(
                std::ptr::null_mut(),
                text.as_ptr(),
                IMAGE_ICON,
                width,
                height,
                LR_LOADFROMFILE | LR_DEFAULTCOLOR,
            )
        };
        if !loaded.is_null() {
            let icon = loaded as HICON;
            context.icon_handle.store(icon as isize, Ordering::SeqCst);
            return icon;
        }
    }

    let fallback = unsafe { LoadIconW(std::ptr::null_mut(), IDI_APPLICATION) };
    context
        .icon_handle
        .store(fallback as isize, Ordering::SeqCst);
    fallback
}

#[cfg(windows)]
fn copy_wide(destination: &mut [u16], text: &str) {
    let source: Vec<u16> = text.encode_utf16().collect();
    let count = source.len().min(destination.len().saturating_sub(1));
    destination[..count].copy_from_slice(&source[..count]);
    destination[count] = 0;
}

#[cfg(windows)]
fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

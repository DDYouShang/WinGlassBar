use std::collections::HashMap;
use std::mem::size_of;
use std::sync::{Mutex, OnceLock};
use windows::core::PWSTR;
use windows::Win32::Foundation::{BOOL, CloseHandle, HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassLongPtrW, GetForegroundWindow, GetWindow, GetWindowLongW,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
    PostMessageW, SendMessageTimeoutW, SetForegroundWindow, ShowWindow, GCLP_HICON, GCLP_HICONSM,
    GWL_EXSTYLE, GW_OWNER, HICON, ICON_BIG, ICON_SMALL, ICON_SMALL2, SMTO_ABORTIFHUNG, SW_MINIMIZE,
    SW_RESTORE, WM_CLOSE, WM_GETICON, WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};

use crate::d2d::{file_path_icon_bgra, hicon_to_bgra, BgraImage};

#[derive(Clone)]
pub struct TaskbarApp {
    pub hwnd: isize,
    #[allow(dead_code)]
    pub title: String,
    pub short_label: String,
    pub icon: Option<BgraImage>,
    pub is_foreground: bool,
    pub is_minimized: bool,
}

static ICON_CACHE: OnceLock<Mutex<HashMap<isize, Option<BgraImage>>>> = OnceLock::new();
static WINDOW_ORDER: OnceLock<Mutex<Vec<isize>>> = OnceLock::new();

fn get_process_exe_path(hwnd: HWND) -> Option<String> {
    unsafe {
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        if ok && len > 0 {
            Some(String::from_utf16_lossy(&buf[..len as usize]))
        } else {
            None
        }
    }
}

fn extract_window_icon(hwnd: HWND) -> Option<BgraImage> {
    let raw = hwnd.0 as isize;
    let cache = ICON_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(g) = cache.lock() {
        if let Some(found) = g.get(&raw) {
            return found.clone();
        }
    }

    let mut img: Option<BgraImage> = None;

    // 1. Prefer high-res native .exe icon (128x128) via PrivateExtractIconsW so Dock icons are razor sharp!
    if let Some(exe) = get_process_exe_path(hwnd) {
        let wide: Vec<u16> = exe.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let mut path_buf = [0u16; 260];
            let copy_len = wide.len().min(259);
            path_buf[..copy_len].copy_from_slice(&wide[..copy_len]);
            let mut hicon = HICON::default();
            let mut icon_id: u32 = 0;
            let extracted = windows::Win32::UI::WindowsAndMessaging::PrivateExtractIconsW(
                &path_buf,
                0,
                128,
                128,
                Some(std::slice::from_mut(&mut hicon)),
                Some(&mut icon_id),
                0,
            );
            if extracted > 0 && !hicon.0.is_null() {
                img = hicon_to_bgra(hicon, 128);
                let _ = windows::Win32::UI::WindowsAndMessaging::DestroyIcon(hicon);
            }
            if img.is_none() {
                let mut large = HICON::default();
                let count = windows::Win32::UI::Shell::ExtractIconExW(
                    windows::core::PCWSTR(wide.as_ptr()),
                    0,
                    Some(&mut large),
                    None,
                    1,
                );
                if count > 0 && !large.0.is_null() {
                    img = hicon_to_bgra(large, 96);
                    let _ = windows::Win32::UI::WindowsAndMessaging::DestroyIcon(large);
                }
            }
        }
        if img.is_none() {
            img = file_path_icon_bgra(&exe, 96);
        }
    }

    // 2. Fallback to window ICON_BIG -> GCLP_HICON -> ICON_SMALL2 -> ICON_SMALL
    if img.is_none() {
        unsafe {
            for kind in [ICON_BIG, ICON_SMALL2, ICON_SMALL] {
                let mut res: usize = 0;
                let ok = SendMessageTimeoutW(
                    hwnd,
                    WM_GETICON,
                    WPARAM(kind as usize),
                    LPARAM(0),
                    SMTO_ABORTIFHUNG,
                    40,
                    Some(&mut res),
                );
                if ok.0 != 0 && res != 0 {
                    img = hicon_to_bgra(HICON(res as *mut _), 96);
                    if img.is_some() {
                        break;
                    }
                }
            }
            if img.is_none() {
                let cls_icon = GetClassLongPtrW(hwnd, GCLP_HICON);
                let cls_icon = if cls_icon == 0 {
                    GetClassLongPtrW(hwnd, GCLP_HICONSM)
                } else {
                    cls_icon
                };
                if cls_icon != 0 {
                    img = hicon_to_bgra(HICON(cls_icon as *mut _), 96);
                }
            }
        }
    }

    if let Ok(mut g) = cache.lock() {
        if g.len() > 128 {
            g.clear();
        }
        g.insert(raw, img.clone());
    }
    img
}

fn is_taskbar_window(hwnd: HWND) -> bool {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            return false;
        }
        let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if (ex_style & WS_EX_TOOLWINDOW.0) != 0 || (ex_style & WS_EX_NOACTIVATE.0) != 0 {
            return false;
        }
        let owner = GetWindow(hwnd, GW_OWNER).unwrap_or_default();
        if !owner.0.is_null() && (ex_style & WS_EX_APPWINDOW.0) == 0 {
            return false;
        }
        let mut cloaked: u32 = 0;
        let _ = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut _,
            size_of::<u32>() as u32,
        );
        if cloaked != 0 {
            return false;
        }
        let len = GetWindowTextLengthW(hwnd);
        len > 0
    }
}

pub fn list_taskbar_apps(self_hwnd: HWND) -> Vec<TaskbarApp> {
    struct Ctx {
        self_hwnd: isize,
        fg_hwnd: isize,
        items: Vec<TaskbarApp>,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut Ctx);
        let raw = hwnd.0 as isize;
        if raw == ctx.self_hwnd || !is_taskbar_window(hwnd) {
            return BOOL(1);
        }
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return BOOL(1);
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        let copied = GetWindowTextW(hwnd, &mut buf);
        if copied <= 0 {
            return BOOL(1);
        }
        let title = String::from_utf16_lossy(&buf[..copied as usize]);
        if title == "Program Manager" || title == "Windows Input Experience" {
            return BOOL(1);
        }
        let short_label = title.chars().take(2).collect::<String>();
        let is_minimized = IsIconic(hwnd).as_bool();
        let icon = extract_window_icon(hwnd);
        ctx.items.push(TaskbarApp {
            hwnd: raw,
            title,
            short_label,
            icon,
            is_foreground: raw == ctx.fg_hwnd,
            is_minimized,
        });
        BOOL(1)
    }

    unsafe {
        let fg = GetForegroundWindow();
        let mut ctx = Ctx {
            self_hwnd: self_hwnd.0 as isize,
            fg_hwnd: fg.0 as isize,
            items: Vec::new(),
        };
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut ctx as *mut Ctx as isize));

        // Maintain stable open order (like native macOS Dock / Windows taskbar) instead of Z-order
        let order_lock = WINDOW_ORDER.get_or_init(|| Mutex::new(Vec::new()));
        if let Ok(mut order) = order_lock.lock() {
            let live: std::collections::HashSet<isize> =
                ctx.items.iter().map(|it| it.hwnd).collect();
            order.retain(|h| live.contains(h));
            for it in &ctx.items {
                if !order.contains(&it.hwnd) {
                    order.push(it.hwnd);
                }
            }
            ctx.items.sort_by_key(|it| {
                order
                    .iter()
                    .position(|h| *h == it.hwnd)
                    .unwrap_or(usize::MAX)
            });
        }

        ctx.items
    }
}

pub fn toggle_window(hwnd_raw: isize) {
    unsafe {
        let hwnd = HWND(hwnd_raw as *mut _);
        let fg = GetForegroundWindow();
        if IsIconic(hwnd).as_bool() {
            force_foreground(hwnd, true);
        } else if fg == hwnd {
            let _ = ShowWindow(hwnd, SW_MINIMIZE);
        } else {
            force_foreground(hwnd, false);
        }
    }
}

/// Bypass Windows `SetForegroundWindow` focus lock cleanly (like Alt+Tab / native taskbar)
/// so WeGame, QQ, games, and background apps always jump to the foreground on a single click.
unsafe fn force_foreground(hwnd: HWND, restore: bool) {
    let mut target_pid: u32 = 0;
    let target_tid = GetWindowThreadProcessId(hwnd, Some(&mut target_pid));
    if target_pid != 0 {
        let _ = windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(target_pid);
    }

    let fg = GetForegroundWindow();
    let fg_tid = if !fg.0.is_null() {
        GetWindowThreadProcessId(fg, None)
    } else {
        0
    };
    let cur_tid = windows::Win32::System::Threading::GetCurrentThreadId();

    let attached_fg = fg_tid != 0 && fg_tid != cur_tid
        && windows::Win32::System::Threading::AttachThreadInput(cur_tid, fg_tid, true).as_bool();
    let attached_target = target_tid != 0 && target_tid != cur_tid && target_tid != fg_tid
        && windows::Win32::System::Threading::AttachThreadInput(cur_tid, target_tid, true).as_bool();

    if restore || IsIconic(hwnd).as_bool() {
        let _ = ShowWindow(hwnd, SW_RESTORE);
    }
    let _ = windows::Win32::UI::WindowsAndMessaging::BringWindowToTop(hwnd);
    let _ = SetForegroundWindow(hwnd);
    windows::Win32::UI::WindowsAndMessaging::SwitchToThisWindow(hwnd, true);

    if attached_target {
        let _ = windows::Win32::System::Threading::AttachThreadInput(cur_tid, target_tid, false);
    }
    if attached_fg {
        let _ = windows::Win32::System::Threading::AttachThreadInput(cur_tid, fg_tid, false);
    }
}

pub fn close_window(hwnd_raw: isize) {
    unsafe {
        let hwnd = HWND(hwnd_raw as *mut _);
        let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
    }
}

/// Focus an application window matching a notification's `app_name`:
/// 1) Match visible/minimized taskbar windows by title or process name.
/// 2) Fallback: match system tray icon (for tray-minimized apps like QQ / WeChat / MailMaster)
///    and send a double-left-click to restore it.
/// 3) Fallback: launch matching installed app entry from Quick Launch list.
pub fn focus_app_by_name(app_name: &str, launcher_apps: &[crate::launcher::AppEntry]) -> bool {
    let needle = app_name.trim().to_lowercase();
    if needle.is_empty() {
        return false;
    }

    // 1. Check open/minimized windows
    let wins = list_taskbar_apps(HWND::default());
    for w in &wins {
        let title_l = w.title.to_lowercase();
        let exe_l = w.short_label.to_lowercase();
        if title_l.contains(&needle) || needle.contains(&title_l) || (!exe_l.is_empty() && needle.contains(&exe_l)) {
            unsafe {
                force_foreground(HWND(w.hwnd as *mut _), true);
            }
            return true;
        }
    }

    // 2. Check system tray items (apps minimized to tray)
    let tray_items = crate::tray::list_tray_items();
    for t in &tray_items {
        let tn = t.name.to_lowercase();
        let stem = std::path::Path::new(&t.exe_path)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_lowercase();
        if tn.contains(&needle)
            || needle.contains(&tn)
            || (!stem.is_empty() && (needle.contains(&stem) || stem.contains(&needle)))
        {
            crate::tray::send_tray_click(t, crate::tray::TrayClick::DoubleLeft);
            return true;
        }
    }

    // 3. Fallback: launch matching Start Menu app
    for a in launcher_apps {
        let an = a.name.to_lowercase();
        if an == needle || an.contains(&needle) || needle.contains(&an) {
            crate::launcher::launch_app(&a.name, &a.path);
            return true;
        }
    }
    false
}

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
    unsafe {
        for kind in [ICON_SMALL2, ICON_SMALL, ICON_BIG] {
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
                img = hicon_to_bgra(HICON(res as *mut _), 24);
                if img.is_some() {
                    break;
                }
            }
        }
        if img.is_none() {
            let cls_icon = GetClassLongPtrW(hwnd, GCLP_HICONSM);
            let cls_icon = if cls_icon == 0 {
                GetClassLongPtrW(hwnd, GCLP_HICON)
            } else {
                cls_icon
            };
            if cls_icon != 0 {
                img = hicon_to_bgra(HICON(cls_icon as *mut _), 24);
            }
        }
    }

    if img.is_none() {
        if let Some(exe) = get_process_exe_path(hwnd) {
            img = file_path_icon_bgra(&exe, 24);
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
        ctx.items
    }
}

pub fn toggle_window(hwnd_raw: isize) {
    unsafe {
        let hwnd = HWND(hwnd_raw as *mut _);
        let fg = GetForegroundWindow();
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
            let _ = SetForegroundWindow(hwnd);
        } else if fg == hwnd {
            let _ = ShowWindow(hwnd, SW_MINIMIZE);
        } else {
            let _ = SetForegroundWindow(hwnd);
        }
    }
}

pub fn close_window(hwnd_raw: isize) {
    unsafe {
        let hwnd = HWND(hwnd_raw as *mut _);
        let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
    }
}

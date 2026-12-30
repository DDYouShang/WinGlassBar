use std::mem::size_of;
use windows::core::w;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
    KEY_READ, KEY_WRITE, REG_BINARY,
};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
use windows::Win32::UI::Shell::{
    SHAppBarMessage, ABM_REMOVE, ABM_SETSTATE, ABS_AUTOHIDE, APPBARDATA,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowExW, GetClassNameW, GetSystemMetrics, GetWindowLongW, GetWindowRect,
    GetWindowThreadProcessId, IsWindowVisible, IsZoomed, SetWindowPos, ShowWindow,
    SystemParametersInfoW, GWL_EXSTYLE, SM_CXSCREEN, SM_CYSCREEN, SPI_GETWORKAREA,
    SPI_SETWORKAREA, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE,
    SW_SHOW, WS_EX_TOPMOST,
};

fn find_explorer_tray_hwnd() -> Option<HWND> {
    unsafe {
        let my_pid = GetCurrentProcessId();
        let mut cur = HWND::default();
        loop {
            match FindWindowExW(HWND::default(), cur, w!("Shell_TrayWnd"), None) {
                Ok(found) if !found.0.is_null() => {
                    let mut pid: u32 = 0;
                    GetWindowThreadProcessId(found, Some(&mut pid));
                    if pid != my_pid {
                        return Some(found);
                    }
                    cur = found;
                }
                _ => return None,
            }
        }
    }
}

const STUCK_RECTS_PATH: windows::core::PCWSTR =
    w!("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StuckRects3");
const ADVANCED_PATH: windows::core::PCWSTR =
    w!("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced");

fn read_advanced_dword(name: windows::core::PCWSTR) -> Option<u32> {
    use windows::Win32::System::Registry::REG_DWORD;
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, ADVANCED_PATH, 0, KEY_READ, &mut hkey).is_err() {
            return None;
        }
        let mut buf = [0u8; 4];
        let mut len = 4u32;
        let mut ty = REG_DWORD;
        let ok = RegQueryValueExW(
            hkey,
            name,
            None,
            Some(&mut ty),
            Some(buf.as_mut_ptr()),
            Some(&mut len),
        )
        .is_ok()
            && len == 4;
        let _ = RegCloseKey(hkey);
        if ok {
            Some(u32::from_le_bytes(buf))
        } else {
            None
        }
    }
}

fn write_advanced_dword(name: windows::core::PCWSTR, value: u32) {
    use windows::Win32::System::Registry::REG_DWORD;
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, ADVANCED_PATH, 0, KEY_WRITE, &mut hkey).is_ok() {
            let bytes = value.to_le_bytes();
            let _ = RegSetValueExW(hkey, name, 0, REG_DWORD, Some(&bytes));
            let _ = RegCloseKey(hkey);
        }
    }
}

fn write_taskbar_location_dword(edge: u32) {
    write_advanced_dword(w!("TaskbarLocation"), edge);
}

fn read_taskbar_location_dword() -> Option<u32> {
    read_advanced_dword(w!("TaskbarLocation"))
}

/// Set native taskbar edge (`align_top=true` -> Top, `false` -> Bottom) and auto-hide state.
/// Updates both `StuckRects3` and Windows 11's `Explorer\Advanced\TaskbarLocation`.
/// In bottom Dock mode (`!align_top`), also sets `TaskbarAl = 1` (center) so minimize animations
/// shrink toward the bottom-center Dock instead of the bottom-left corner.
/// Returns `true` if any value changed.
pub fn set_native_taskbar_edge(align_top: bool, auto_hide: bool) -> bool {
    let mut changed = false;
    let target_edge = if align_top { 1u8 } else { 3u8 };

    if read_taskbar_location_dword() != Some(target_edge as u32) {
        write_taskbar_location_dword(target_edge as u32);
        changed = true;
    }

    if !align_top && read_advanced_dword(w!("TaskbarAl")) != Some(1) {
        write_advanced_dword(w!("TaskbarAl"), 1);
        changed = true;
    }

    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            STUCK_RECTS_PATH,
            0,
            KEY_READ | KEY_WRITE,
            &mut hkey,
        )
        .is_ok()
        {
            let mut buf = [0u8; 64];
            let mut len = buf.len() as u32;
            let mut reg_type = REG_BINARY;
            if RegQueryValueExW(
                hkey,
                w!("Settings"),
                None,
                Some(&mut reg_type),
                Some(buf.as_mut_ptr()),
                Some(&mut len),
            )
            .is_ok()
                && len >= 16
            {
                let target_hide = if auto_hide { 3u8 } else { 2u8 };
                if buf[8] != target_hide {
                    buf[8] = target_hide;
                    changed = true;
                }
                if buf[12] != target_edge {
                    buf[12] = target_edge;
                    changed = true;
                }
                if changed {
                    let _ = RegSetValueExW(
                        hkey,
                        w!("Settings"),
                        0,
                        REG_BINARY,
                        Some(&buf[..len as usize]),
                    );
                }
            }
            let _ = RegCloseKey(hkey);
        }
    }
    changed
}

/// Restart Explorer safely so Windows applies `StuckRects3` immediately without Explorer overwriting it.
pub fn apply_taskbar_edge_and_restart(align_top: bool, auto_hide: bool) {
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let _ = Command::new("taskkill")
        .args(["/F", "/IM", "explorer.exe"])
        .creation_flags(CREATE_NO_WINDOW)
        .status();
    std::thread::sleep(std::time::Duration::from_millis(350));
    let _ = set_native_taskbar_edge(align_top, auto_hide);
    let _ = Command::new("explorer.exe")
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
    std::thread::sleep(std::time::Duration::from_millis(1400));
}

/// Restart Explorer silently once so Windows applies top-aligned taskbar immediately on first run.
pub fn restart_explorer_once() {
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let _ = Command::new("taskkill")
        .args(["/F", "/IM", "explorer.exe"])
        .creation_flags(CREATE_NO_WINDOW)
        .status();
    std::thread::sleep(std::time::Duration::from_millis(400));
    let _ = Command::new("explorer.exe")
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
    std::thread::sleep(std::time::Duration::from_millis(1400));
}

pub fn hide_native_taskbar() {
    unsafe {
        if let Some(hwnd) = find_explorer_tray_hwnd() {
            if windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        }
        let mut sec = HWND::default();
        loop {
            match FindWindowExW(HWND::default(), sec, w!("Shell_SecondaryTrayWnd"), None) {
                Ok(found) if !found.0.is_null() => {
                    if windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(found).as_bool() {
                        let _ = ShowWindow(found, SW_HIDE);
                    }
                    sec = found;
                }
                _ => break,
            }
        }
    }
}

pub fn restore_native_taskbar() {
    write_taskbar_location_dword(3); // Bottom edge
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            STUCK_RECTS_PATH,
            0,
            KEY_READ | KEY_WRITE,
            &mut hkey,
        )
        .is_ok()
        {
            let mut buf = [0u8; 64];
            let mut len = buf.len() as u32;
            let mut reg_type = REG_BINARY;
            if RegQueryValueExW(
                hkey,
                w!("Settings"),
                None,
                Some(&mut reg_type),
                Some(buf.as_mut_ptr()),
                Some(&mut len),
            )
            .is_ok()
                && len >= 16
            {
                buf[8] = 2; // Auto-hide off
                buf[12] = 3; // Bottom edge
                let _ = RegSetValueExW(
                    hkey,
                    w!("Settings"),
                    0,
                    REG_BINARY,
                    Some(&buf[..len as usize]),
                );
            }
            let _ = RegCloseKey(hkey);
        }

        if let Some(hwnd) = find_explorer_tray_hwnd() {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let mut abd = APPBARDATA {
                cbSize: size_of::<APPBARDATA>() as u32,
                hWnd: hwnd,
                lParam: LPARAM(0),
                ..Default::default()
            };
            SHAppBarMessage(ABM_SETSTATE, &mut abd);
        }
        let mut sec = HWND::default();
        loop {
            match FindWindowExW(HWND::default(), sec, w!("Shell_SecondaryTrayWnd"), None) {
                Ok(found) if !found.0.is_null() => {
                    let _ = ShowWindow(found, SW_SHOW);
                    sec = found;
                }
                _ => break,
            }
        }
    }
}

pub fn set_taskbar_autohide_state(enable: bool) {
    unsafe {
        if let Some(hwnd) = find_explorer_tray_hwnd() {
            let mut abd = APPBARDATA {
                cbSize: size_of::<APPBARDATA>() as u32,
                hWnd: hwnd,
                lParam: LPARAM(if enable { ABS_AUTOHIDE as isize } else { 0 }),
                ..Default::default()
            };
            SHAppBarMessage(ABM_SETSTATE, &mut abd);
        }
    }
}

/// Restore the global Windows work area back to the full primary monitor if a previous
/// AppBar or earlier version left `rcWork.top > 0` (which shifts screenshot overlays like QQ NT).
pub fn restore_full_work_area(screen_w: i32, screen_h: i32) {
    unsafe {
        let mut wa = RECT::default();
        if SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut wa as *mut _ as *mut _),
            windows::Win32::UI::WindowsAndMessaging::SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
            && wa.top > 0
        {
            let full = RECT {
                left: 0,
                top: 0,
                right: screen_w.max(GetSystemMetrics(SM_CXSCREEN)),
                bottom: screen_h.max(GetSystemMetrics(SM_CYSCREEN)),
            };
            let _ = SystemParametersInfoW(
                SPI_SETWORKAREA,
                0,
                Some(&full as *const _ as *mut _),
                windows::Win32::UI::WindowsAndMessaging::SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            );
            let _ = windows::Win32::UI::WindowsAndMessaging::SendNotifyMessageW(
                windows::Win32::UI::WindowsAndMessaging::HWND_BROADCAST,
                windows::Win32::UI::WindowsAndMessaging::WM_SETTINGCHANGE,
                windows::Win32::Foundation::WPARAM(SPI_SETWORKAREA.0 as usize),
                LPARAM(0),
            );
        }
    }
}

/// Keep a single normal window (maximized or floating) on the primary monitor cleanly below
/// `min_top` without modifying the global Windows `rcWork` (so fullscreen apps and screenshot
/// overlays like QQ NT stay aligned to `(0, 0)` with zero double-bar shift).
pub fn clamp_single_maximized_window(hwnd: HWND, min_top: i32, exclude: &[HWND]) {
    unsafe {
        if hwnd.0.is_null() || exclude.iter().any(|&ex| ex == hwnd) {
            return;
        }
        if !IsWindowVisible(hwnd).as_bool() {
            return;
        }
        let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if (ex_style & WS_EX_TOPMOST.0) != 0 {
            return;
        }
        let mut cls = [0u16; 64];
        let n = GetClassNameW(hwnd, &mut cls);
        if n > 0 {
            let name = String::from_utf16_lossy(&cls[..n as usize]);
            if matches!(
                name.as_str(),
                "Progman"
                    | "WorkerW"
                    | "Shell_TrayWnd"
                    | "Shell_SecondaryTrayWnd"
                    | "#32768"
                    | "tooltips_class32"
            ) {
                return;
            }
        }
        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(hmon, &mut mi).as_bool()
            || mi.rcMonitor.left != 0
            || mi.rcMonitor.top != 0
        {
            return;
        }
        let mut wr = RECT::default();
        if GetWindowRect(hwnd, &mut wr).is_err() {
            return;
        }
        let mut frame = wr;
        let _ = DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut frame as *mut _ as *mut _,
            size_of::<RECT>() as u32,
        );
        if frame.top >= min_top - 1 {
            return;
        }
        let inset_top = (frame.top - wr.top).max(0);
        let target_top = min_top - inset_top;
        if IsZoomed(hwnd).as_bool() {
            let new_h = (wr.bottom - target_top).max(120);
            let _ = SetWindowPos(
                hwnd,
                HWND::default(),
                wr.left,
                target_top,
                wr.right - wr.left,
                new_h,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
            );
        } else {
            // Never fight active dragging while the left mouse button is held down.
            if (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0 {
                return;
            }
            // Skip fullscreen videos/games and unmaximized fullscreen overlays.
            let covers_width = frame.left <= 2 && frame.right >= mi.rcMonitor.right - 2;
            let covers_bottom = frame.bottom >= mi.rcMonitor.bottom - 2;
            if covers_width && covers_bottom {
                return;
            }
            if (frame.right - frame.left) < 120 || (frame.bottom - frame.top) < 80 {
                return;
            }
            let _ = SetWindowPos(
                hwnd,
                HWND::default(),
                wr.left,
                target_top,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
            );
        }
    }
}

struct ClampCtx {
    min_top: i32,
    exclude: [HWND; 4],
    exclude_len: usize,
}

unsafe extern "system" fn enum_clamp_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = &*(lparam.0 as *const ClampCtx);
    clamp_single_maximized_window(hwnd, ctx.min_top, &ctx.exclude[..ctx.exclude_len]);
    BOOL(1)
}

/// Clamp all visible maximized normal windows on the primary monitor below `min_top`.
pub fn clamp_maximized_windows(min_top: i32, exclude: &[HWND]) {
    let mut ctx = ClampCtx {
        min_top,
        exclude: [HWND::default(); 4],
        exclude_len: exclude.len().min(4),
    };
    for (i, &h) in exclude.iter().take(4).enumerate() {
        ctx.exclude[i] = h;
    }
    unsafe {
        let _ = EnumWindows(Some(enum_clamp_proc), LPARAM(&ctx as *const _ as isize));
    }
}

pub fn unregister_appbar(hwnd: HWND) {
    unsafe {
        let mut abd = APPBARDATA {
            cbSize: size_of::<APPBARDATA>() as u32,
            hWnd: hwnd,
            ..Default::default()
        };
        SHAppBarMessage(ABM_REMOVE, &mut abd);
        let full = RECT {
            left: 0,
            top: 0,
            right: GetSystemMetrics(SM_CXSCREEN),
            bottom: GetSystemMetrics(SM_CYSCREEN),
        };
        let _ = SystemParametersInfoW(
            SPI_SETWORKAREA,
            0,
            Some(&full as *const _ as *mut _),
            windows::Win32::UI::WindowsAndMessaging::SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        let _ = windows::Win32::UI::WindowsAndMessaging::SendNotifyMessageW(
            windows::Win32::UI::WindowsAndMessaging::HWND_BROADCAST,
            windows::Win32::UI::WindowsAndMessaging::WM_SETTINGCHANGE,
            windows::Win32::Foundation::WPARAM(SPI_SETWORKAREA.0 as usize),
            LPARAM(0),
        );
    }
}

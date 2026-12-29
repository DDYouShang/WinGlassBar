use std::mem::size_of;
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
    KEY_READ, KEY_WRITE, REG_BINARY,
};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Shell::{
    SHAppBarMessage, ABE_TOP, ABM_NEW, ABM_QUERYPOS, ABM_REMOVE, ABM_SETPOS, ABM_SETSTATE,
    ABS_AUTOHIDE, APPBARDATA,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetSystemMetrics, GetWindowThreadProcessId, ShowWindow, SystemParametersInfoW,
    SM_CXSCREEN, SM_CYSCREEN, SPI_GETWORKAREA, SPI_SETWORKAREA, SW_HIDE, SW_SHOW,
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

pub fn ensure_top_work_area(min_top: i32, screen_w: i32, screen_h: i32) {
    unsafe {
        let mut wa = RECT::default();
        if SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut wa as *mut _ as *mut _),
            windows::Win32::UI::WindowsAndMessaging::SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
        {
            if wa.top < min_top {
                let target = RECT {
                    left: 0,
                    top: min_top,
                    right: screen_w.max(GetSystemMetrics(SM_CXSCREEN)),
                    bottom: screen_h.max(GetSystemMetrics(SM_CYSCREEN)),
                };
                let _ = SystemParametersInfoW(
                    SPI_SETWORKAREA,
                    0,
                    Some(&target as *const _ as *mut _),
                    windows::Win32::UI::WindowsAndMessaging::SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
                );
            }
        }
    }
}

pub fn register_appbar(hwnd: HWND, width: i32, height: i32, callback_msg: u32) {
    unsafe {
        let mut abd = APPBARDATA {
            cbSize: size_of::<APPBARDATA>() as u32,
            hWnd: hwnd,
            uCallbackMessage: callback_msg,
            uEdge: ABE_TOP,
            rc: RECT {
                left: 0,
                top: 0,
                right: width,
                bottom: height,
            },
            lParam: LPARAM(0),
        };
        SHAppBarMessage(ABM_NEW, &mut abd);
        SHAppBarMessage(ABM_QUERYPOS, &mut abd);
        abd.rc.bottom = abd.rc.top + height;
        SHAppBarMessage(ABM_SETPOS, &mut abd);
        ensure_top_work_area(height, width, GetSystemMetrics(SM_CYSCREEN));
    }
}

pub fn update_appbar_height(hwnd: HWND, width: i32, height: i32) {
    unsafe {
        let mut abd = APPBARDATA {
            cbSize: size_of::<APPBARDATA>() as u32,
            hWnd: hwnd,
            uEdge: ABE_TOP,
            rc: RECT {
                left: 0,
                top: 0,
                right: width,
                bottom: height,
            },
            ..Default::default()
        };
        SHAppBarMessage(ABM_QUERYPOS, &mut abd);
        abd.rc.bottom = abd.rc.top + height;
        SHAppBarMessage(ABM_SETPOS, &mut abd);
        ensure_top_work_area(height, width, GetSystemMetrics(SM_CYSCREEN));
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

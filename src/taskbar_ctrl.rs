use std::mem::size_of;
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
    KEY_READ, KEY_WRITE, REG_BINARY,
};
use windows::Win32::UI::Shell::{
    SHAppBarMessage, ABE_TOP, ABM_NEW, ABM_REMOVE, ABM_SETPOS, ABM_SETSTATE, ABS_AUTOHIDE,
    APPBARDATA,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, FindWindowW, ShowWindow, SW_HIDE, SW_SHOW,
};

const STUCK_RECTS_PATH: windows::core::PCWSTR =
    w!("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StuckRects3");

pub fn align_native_taskbar_top_and_autohide(align_top: bool, auto_hide: bool) {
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
                let mut changed = false;
                let target_hide = if auto_hide { 3u8 } else { 2u8 };
                if buf[8] != target_hide {
                    buf[8] = target_hide;
                    changed = true;
                }
                if align_top && buf[12] != 1 {
                    buf[12] = 1; // Top edge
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
}

pub fn hide_native_taskbar() {
    unsafe {
        if let Ok(hwnd) = FindWindowW(w!("Shell_TrayWnd"), None) {
            if !hwnd.0.is_null() {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        }
        let mut sec = HWND::default();
        loop {
            match FindWindowExW(HWND::default(), sec, w!("Shell_SecondaryTrayWnd"), None) {
                Ok(found) if !found.0.is_null() => {
                    let _ = ShowWindow(found, SW_HIDE);
                    sec = found;
                }
                _ => break,
            }
        }
    }
}

pub fn restore_native_taskbar() {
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

        if let Ok(hwnd) = FindWindowW(w!("Shell_TrayWnd"), None) {
            if !hwnd.0.is_null() {
                let _ = ShowWindow(hwnd, SW_SHOW);
                let mut abd = APPBARDATA {
                    cbSize: size_of::<APPBARDATA>() as u32,
                    hWnd: hwnd,
                    lParam: LPARAM(0),
                    ..Default::default()
                };
                SHAppBarMessage(ABM_SETSTATE, &mut abd);
            }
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
        if let Ok(hwnd) = FindWindowW(w!("Shell_TrayWnd"), None) {
            if !hwnd.0.is_null() {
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
        SHAppBarMessage(ABM_SETPOS, &mut abd);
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
        SHAppBarMessage(ABM_SETPOS, &mut abd);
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
    }
}

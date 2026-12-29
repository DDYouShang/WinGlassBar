use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use windows::core::{w, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, ChangeWindowMessageFilterEx, CreateWindowExW, DefWindowProcW,
    DestroyWindow, DispatchMessageW, FindWindowExW, GetCursorPos, GetMessageW,
    GetWindowThreadProcessId, IsWindow, PostMessageW, PostQuitMessage, RegisterClassW,
    RegisterWindowMessageW, SendMessageW, SendNotifyMessageW, SetPropW, SetTimer, SetWindowPos,
    TranslateMessage, HICON, HWND_BROADCAST, HWND_TOPMOST, MSG, MSGFLT_ALLOW, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, WM_ACTIVATEAPP, WM_CLOSE, WM_COMMAND, WM_COPYDATA, WM_DESTROY,
    WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_RBUTTONDOWN,
    WM_RBUTTONUP, WM_TIMER, WM_USER, WNDCLASSW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::d2d::{file_path_icon_bgra, hicon_to_bgra, BgraImage};

const NIM_ADD: u32 = 0;
const NIM_MODIFY: u32 = 1;
const NIM_DELETE: u32 = 2;
const NIM_SETVERSION: u32 = 4;

const NIF_MESSAGE: u32 = 0x0001;
const NIF_ICON: u32 = 0x0002;
const NIF_TIP: u32 = 0x0004;
const NIF_STATE: u32 = 0x0008;
const NIF_GUID: u32 = 0x0020;
const NIS_HIDDEN: u32 = 0x0001;

const NIN_SELECT: u32 = 0x0400;
const NIN_CONTEXTMENU: u32 = 0x007B;

#[repr(C)]
#[derive(Clone, Copy)]
struct RawGuid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RawNotifyIconData {
    cb_size: u32,
    hwnd: u32,
    uid: u32,
    u_flags: u32,
    u_callback_message: u32,
    h_icon: u32,
    sz_tip: [u16; 128],
    dw_state: u32,
    dw_state_mask: u32,
    sz_info: [u16; 256],
    u_version_or_timeout: u32,
    sz_info_title: [u16; 64],
    dw_info_flags: u32,
    guid_item: RawGuid,
    h_balloon_icon: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ShellTrayData {
    magic_number: u32,
    message_type: u32,
    icon_data: RawNotifyIconData,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct WinNotifyIconIdentifier {
    magic_number: u32,
    message: u32,
    callback_size: u32,
    padding: u32,
    window_handle: u32,
    uid: u32,
    guid_item: RawGuid,
}

#[derive(Clone)]
pub struct TrayAppItem {
    pub key: String,
    pub name: String,
    #[allow(dead_code)]
    pub exe_path: String,
    pub hwnd: isize,
    pub uid: u32,
    pub callback_msg: u32,
    pub version: u32,
    pub hidden: bool,
    pub icon: Option<BgraImage>,
}

#[derive(Clone, Copy)]
pub enum TrayClick {
    Left,
    DoubleLeft,
    Right,
    Middle,
}

static TRAY_ITEMS: OnceLock<Mutex<Vec<TrayAppItem>>> = OnceLock::new();
static REAL_TRAY_HWND: OnceLock<Mutex<isize>> = OnceLock::new();
static TASKBAR_CREATED_MSG: OnceLock<u32> = OnceLock::new();

fn items_store() -> &'static Mutex<Vec<TrayAppItem>> {
    TRAY_ITEMS.get_or_init(|| Mutex::new(Vec::new()))
}

fn real_tray_store() -> &'static Mutex<isize> {
    REAL_TRAY_HWND.get_or_init(|| Mutex::new(0))
}

fn is_system_builtin_guid(g: &RawGuid) -> bool {
    // Volume, Network, Battery built-in Windows tray GUIDs (7820ae73/74/75-...)
    g.data1 == 0x7820ae73 || g.data1 == 0x7820ae74 || g.data1 == 0x7820ae75
}

fn pack_i32(lo: i32, hi: i32) -> isize {
    (((hi as u32) << 16) | ((lo as u32) & 0xFFFF)) as isize
}

fn utf16_slice_to_string(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len]).trim().to_string()
}

fn get_exe_path_for_hwnd(hwnd: HWND) -> String {
    unsafe {
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return String::new();
        }
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return String::new();
        };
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
            String::from_utf16_lossy(&buf[..len as usize])
        } else {
            String::new()
        }
    }
}

fn find_real_explorer_tray(exclude: HWND) -> HWND {
    unsafe {
        let my_pid = GetCurrentProcessId();
        let mut cur = HWND::default();
        loop {
            match FindWindowExW(HWND::default(), cur, w!("Shell_TrayWnd"), None) {
                Ok(found) if !found.0.is_null() => {
                    if found != exclude {
                        let mut pid: u32 = 0;
                        GetWindowThreadProcessId(found, Some(&mut pid));
                        if pid != my_pid {
                            return found;
                        }
                    }
                    cur = found;
                }
                _ => return HWND::default(),
            }
        }
    }
}

fn forward_to_real_tray(self_hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        let mut real = {
            let g = real_tray_store().lock().unwrap();
            HWND(*g as *mut _)
        };
        if real.0.is_null() || !IsWindow(real).as_bool() {
            real = find_real_explorer_tray(self_hwnd);
            if let Ok(mut g) = real_tray_store().lock() {
                *g = real.0 as isize;
            }
        }
        if !real.0.is_null() {
            if msg == WM_USER + 372 {
                let _ = PostMessageW(real, msg, wparam, lparam);
                return DefWindowProcW(self_hwnd, msg, wparam, lparam);
            }
            return SendMessageW(real, msg, wparam, lparam);
        }
        DefWindowProcW(self_hwnd, msg, wparam, lparam)
    }
}

unsafe extern "system" fn tray_monitor_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let tb_created = *TASKBAR_CREATED_MSG.get().unwrap_or(&0);
    if msg == WM_CLOSE {
        let _ = DestroyWindow(hwnd);
        return LRESULT(0);
    }
    if msg == WM_DESTROY {
        PostQuitMessage(0);
        return LRESULT(0);
    }
    if tb_created != 0 && msg == tb_created {
        let _ = SetPropW(
            hwnd,
            w!("TaskbandHWND"),
            windows::Win32::Foundation::HANDLE(hwnd.0),
        );
        return LRESULT(0);
    }
    if msg == WM_TIMER {
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
        return LRESULT(0);
    }
    if msg == WM_COPYDATA {
        let cds = &*(lparam.0 as *const COPYDATASTRUCT);
        if cds.cbData == 0 || cds.lpData.is_null() {
            return LRESULT(0);
        }
        if cds.dwData == 1 && (cds.cbData as usize) >= std::mem::size_of::<ShellTrayData>() {
            let td = &*(cds.lpData as *const ShellTrayData);
            let nid = &td.icon_data;
            let target_hwnd = HWND(nid.hwnd as usize as *mut _);
            let key = format!("{}:{}", nid.hwnd, nid.uid);

            if td.message_type == NIM_DELETE {
                if let Ok(mut list) = items_store().lock() {
                    list.retain(|it| it.key != key);
                }
            } else if matches!(td.message_type, NIM_ADD | NIM_MODIFY | NIM_SETVERSION)
                && IsWindow(target_hwnd).as_bool()
            {
                if (nid.u_flags & NIF_GUID) != 0 && is_system_builtin_guid(&nid.guid_item) {
                    return forward_to_real_tray(hwnd, msg, wparam, lparam);
                }
                let exe_path = get_exe_path_for_hwnd(target_hwnd);
                let exe_stem = std::path::Path::new(&exe_path)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_string();

                // Skip Windows Explorer / ShellHost internal icons
                let exe_l = exe_stem.to_lowercase();
                if exe_l == "explorer" || exe_l == "shellexperiencehost" {
                    return forward_to_real_tray(hwnd, msg, wparam, lparam);
                }

                let tip = if (nid.u_flags & NIF_TIP) != 0 {
                    utf16_slice_to_string(&nid.sz_tip)
                } else {
                    String::new()
                };
                let first_line_tip = tip.lines().next().unwrap_or("").trim().to_string();

                let new_icon = if (nid.u_flags & NIF_ICON) != 0 && nid.h_icon != 0 {
                    hicon_to_bgra(HICON(nid.h_icon as usize as *mut _), 48)
                } else {
                    None
                };

                if let Ok(mut list) = items_store().lock() {
                    if let Some(existing) = list.iter_mut().find(|it| it.key == key) {
                        if (nid.u_flags & NIF_MESSAGE) != 0 && nid.u_callback_message != 0 {
                            existing.callback_msg = nid.u_callback_message;
                        }
                        if td.message_type == NIM_SETVERSION
                            || nid.u_version_or_timeout == 3
                            || nid.u_version_or_timeout == 4
                        {
                            existing.version = nid.u_version_or_timeout;
                        }
                        if !first_line_tip.is_empty() {
                            existing.name = first_line_tip;
                        }
                        if (nid.u_flags & NIF_STATE) != 0 && (nid.dw_state_mask & NIS_HIDDEN) != 0 {
                            existing.hidden = (nid.dw_state & NIS_HIDDEN) != 0;
                        }
                        if let Some(ic) = new_icon {
                            existing.icon = Some(ic);
                        } else if existing.icon.is_none() && !exe_path.is_empty() {
                            existing.icon = file_path_icon_bgra(&exe_path, 48);
                        }
                    } else {
                        let name = if !first_line_tip.is_empty() {
                            first_line_tip
                        } else if !exe_stem.is_empty() {
                            exe_stem
                        } else {
                            format!("App {}", nid.uid)
                        };
                        let icon = new_icon.or_else(|| {
                            if !exe_path.is_empty() {
                                file_path_icon_bgra(&exe_path, 48)
                            } else {
                                None
                            }
                        });
                        let hidden = (nid.u_flags & NIF_STATE) != 0
                            && (nid.dw_state_mask & NIS_HIDDEN) != 0
                            && (nid.dw_state & NIS_HIDDEN) != 0;
                        list.push(TrayAppItem {
                            key,
                            name,
                            exe_path,
                            hwnd: target_hwnd.0 as isize,
                            uid: nid.uid,
                            callback_msg: if (nid.u_flags & NIF_MESSAGE) != 0 {
                                nid.u_callback_message
                            } else {
                                0
                            },
                            version: if td.message_type == NIM_SETVERSION
                                || nid.u_version_or_timeout == 3
                                || nid.u_version_or_timeout == 4
                            {
                                nid.u_version_or_timeout
                            } else {
                                0
                            },
                            hidden,
                            icon,
                        });
                    }
                }
            }
            return forward_to_real_tray(hwnd, msg, wparam, lparam);
        } else if cds.dwData == 3
            && (cds.cbData as usize) >= std::mem::size_of::<WinNotifyIconIdentifier>()
        {
            let ident = &*(cds.lpData as *const WinNotifyIconIdentifier);
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            return match ident.message {
                1 => LRESULT(pack_i32(pt.x, pt.y + 1)),
                2 => LRESULT(pack_i32(pt.x + 1, pt.y - 1)),
                _ => LRESULT(0),
            };
        }
        return forward_to_real_tray(hwnd, msg, wparam, lparam);
    }

    if msg == WM_ACTIVATEAPP || msg == WM_COMMAND || msg >= WM_USER {
        return forward_to_real_tray(hwnd, msg, wparam, lparam);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// Start the native `Shell_TrayWnd` proxy monitor thread so every running tray app
/// registers its real `NOTIFYICONDATA` and supports native left/right-click menus!
pub fn start_tray_monitor() {
    std::thread::spawn(|| unsafe {
        // CRITICAL: Never create our proxy `Shell_TrayWnd` before Explorer creates its own!
        // If `Shell_TrayWnd` already exists when `explorer.exe` initializes at logon,
        // Explorer assumes the shell is already running and SKIPS launching all HKCU\Run & Startup apps!
        let mut waited_for_explorer = false;
        for _ in 0..200 {
            if let Ok(found) = FindWindowExW(HWND::default(), HWND::default(), w!("Shell_TrayWnd"), None) {
                if !found.0.is_null() {
                    break;
                }
            }
            waited_for_explorer = true;
            std::thread::sleep(Duration::from_millis(100));
        }
        // During early boot/logon, give Explorer a brief window to finish launching HKCU\Run apps
        let uptime_ms = windows::Win32::System::SystemInformation::GetTickCount64();
        if waited_for_explorer || uptime_ms < 60_000 {
            std::thread::sleep(Duration::from_millis(3000));
        }

        let tb_msg = RegisterWindowMessageW(w!("TaskbarCreated"));
        let _ = TASKBAR_CREATED_MSG.set(tb_msg);

        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(tray_monitor_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: w!("Shell_TrayWnd"),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            w!("Shell_TrayWnd"),
            w!(""),
            WS_POPUP,
            0,
            0,
            0,
            0,
            HWND::default(),
            None,
            hinst,
            None,
        ) else {
            return;
        };

        // Allow lower-integrity (non-admin) apps to send tray NIM_* messages via WM_COPYDATA
        // when WinGlassBar runs elevated as Administrator.
        let _ = ChangeWindowMessageFilterEx(hwnd, WM_COPYDATA, MSGFLT_ALLOW, None);
        let _ = ChangeWindowMessageFilterEx(hwnd, 0x0049, MSGFLT_ALLOW, None); // WM_COPYGLOBALDATA
        let _ = ChangeWindowMessageFilterEx(hwnd, tb_msg, MSGFLT_ALLOW, None);

        let _ = SetPropW(
            hwnd,
            w!("TaskbandHWND"),
            windows::Win32::Foundation::HANDLE(hwnd.0),
        );
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
        SetTimer(hwnd, 1, 150, None);

        // Broadcast TaskbarCreated twice (at 350ms and 1300ms) so all running tray apps
        // reliably re-register even after an elevated restart or Explorer race.
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(350));
            let _ = SendNotifyMessageW(HWND_BROADCAST, tb_msg, WPARAM(0), LPARAM(0));
            std::thread::sleep(Duration::from_millis(950));
            let _ = SendNotifyMessageW(HWND_BROADCAST, tb_msg, WPARAM(0), LPARAM(0));
        });

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    });
}

pub fn list_tray_items() -> Vec<TrayAppItem> {
    let Ok(mut list) = items_store().lock() else {
        return Vec::new();
    };
    list.retain(|it| unsafe { IsWindow(HWND(it.hwnd as *mut _)).as_bool() });
    list.iter()
        .filter(|it| !it.hidden)
        .cloned()
        .collect()
}

fn send_notify(item: &TrayAppItem, message: u32) {
    if item.callback_msg == 0 {
        return;
    }
    unsafe {
        let hwnd = HWND(item.hwnd as *mut _);
        if !IsWindow(hwnd).as_bool() {
            return;
        }
        let (wparam, lparam) = if item.version > 3 {
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            (
                WPARAM(pack_i32(pt.x, pt.y) as usize),
                LPARAM(pack_i32(message as i32, item.uid as i32)),
            )
        } else {
            (
                WPARAM(item.uid as usize),
                LPARAM(pack_i32(message as i32, 0)),
            )
        };
        let _ = SendNotifyMessageW(hwnd, item.callback_msg, wparam, lparam);
    }
}

pub fn send_tray_click(item: &TrayAppItem, click: TrayClick) {
    unsafe {
        let hwnd = HWND(item.hwnd as *mut _);
        if !IsWindow(hwnd).as_bool() {
            return;
        }
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid != 0 {
            let _ = AllowSetForegroundWindow(pid);
        }
    }
    match click {
        TrayClick::Left => {
            send_notify(item, WM_LBUTTONDOWN);
            send_notify(item, WM_LBUTTONUP);
            if item.version >= 3 {
                send_notify(item, NIN_SELECT);
            }
        }
        TrayClick::DoubleLeft => {
            send_notify(item, WM_LBUTTONDOWN);
            send_notify(item, WM_LBUTTONUP);
            send_notify(item, WM_LBUTTONDBLCLK);
            send_notify(item, WM_LBUTTONUP);
            if item.version >= 3 {
                send_notify(item, NIN_SELECT);
            }
        }
        TrayClick::Right => {
            unsafe {
                let hwnd = HWND(item.hwnd as *mut _);
                let _ = windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow(hwnd);
            }
            send_notify(item, WM_RBUTTONDOWN);
            send_notify(item, WM_RBUTTONUP);
            if item.version >= 3 {
                send_notify(item, NIN_CONTEXTMENU);
            }
        }
        TrayClick::Middle => {
            send_notify(item, WM_MBUTTONDOWN);
            send_notify(item, WM_MBUTTONUP);
        }
    }
}

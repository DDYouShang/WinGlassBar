#![windows_subsystem = "windows"]

mod anim;
mod config;
mod control_center;
mod d2d;
mod launcher;
mod media;
mod notifications;
mod popups;
mod reminders;
mod system_info;
mod taskbar_ctrl;
mod tray;
mod window_list;

use chrono::Local;
use std::cell::RefCell;
use std::collections::HashMap;
use std::time::{Duration, Instant};
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, RegisterHotKey, ReleaseCapture, SetCapture, TrackMouseEvent,
    UnregisterHotKey, MOD_ALT, MOD_CONTROL, TME_LEAVE, TRACKMOUSEEVENT, VK_LBUTTON, VK_MENU,
    VK_RBUTTON, VK_SPACE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetClassNameW, GetCursorPos,
    GetForegroundWindow, GetMessageW, GetSystemMetrics, GetWindowRect, GetWindowThreadProcessId,
    IsZoomed, KillTimer, PostQuitMessage, RegisterClassW, SetTimer, ShowWindow, TranslateMessage,
    WindowFromPoint, CS_HREDRAW, CS_VREDRAW, MSG, SM_CXSCREEN, SM_CYSCREEN, SW_HIDE,
    SW_SHOWNOACTIVATE, WM_CAPTURECHANGED, WM_DESTROY, WM_HOTKEY, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MBUTTONDOWN, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_TIMER, WM_USER,
    WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const WM_MOUSELEAVE: u32 = 0x02A3;

use anim::{Spring, VsyncPacer};
use config::AppConfig;
use control_center::ControlCenterService;
use d2d::{
    draw_bgra_image, draw_circle, draw_rounded_box, draw_text, rect_contains, rgba, D2DContext,
    FontWeight, TextAlign,
};
use media::MediaService;
use notifications::NotificationService;
use popups::{PopupAction, PopupKind, PopupManager, LAST_CLICK};
use system_info::{CpuTracker, MemoryInfo, VolumeState};
use window_list::TaskbarApp;

const WM_ANIM_TICK: u32 = WM_USER + 102;
const TIMER_REFRESH: usize = 1;
const TIMER_TRAY_WATCH: usize = 2;
const TIMER_DOCK_WATCH: usize = 3;
const HOTKEY_QL: i32 = 1001;

#[derive(Clone)]
struct BarHit {
    rect: D2D_RECT_F,
    id: String,
    tooltip: String,
}

struct BarApp {
    hwnd: HWND,
    tooltip_hwnd: HWND,
    dock_hwnd: HWND,
    screen_w: i32,
    screen_h: i32,
    dock_hover_x: f32,
    dock_hover_y: f32,
    dock_tracking: bool,
    dock_hits: Vec<BarHit>,
    dock_scales: HashMap<isize, Spring>,
    dock_hide_spring: Spring,
    dock_revealed: bool,
    dock_leave_at: Option<Instant>,
    cfg: AppConfig,
    d2d: D2DContext,
    cpu: CpuTracker,
    mem: MemoryInfo,
    mem_show_percent: bool,
    ime: &'static str,
    vol: VolumeState,
    apps: Vec<TaskbarApp>,
    tray_items: Vec<tray::TrayAppItem>,
    tray_expanded: bool,
    tray_pill_rect: Option<D2D_RECT_F>,
    tray_drag_key: Option<String>,
    tray_drag_start_x: f32,
    tray_dragging: bool,
    tray_watch_was_down: bool,
    last_tray_rclick_pid: u32,
    last_tray_lclick: Option<(String, Instant)>,
    pill_rects: Vec<(String, D2D_RECT_F)>,
    pill_target_rects: Vec<(String, D2D_RECT_F)>,
    pill_drag_id: Option<String>,
    pill_drag_hit_id: Option<String>,
    pill_drag_start_x: f32,
    pill_drag_offset_x: f32,
    pill_drag_cur_x: f32,
    pill_dragging: bool,
    media: MediaService,
    notifs: NotificationService,
    cc: ControlCenterService,
    popups: PopupManager,
    hits: Vec<BarHit>,
    hover_x: f32,
    hover_y: f32,
    tracking_mouse: bool,
    vsync: VsyncPacer,
    last_anim_at: Instant,
    pill_anim_x: HashMap<String, Spring>,
    pill_anim_w: HashMap<String, Spring>,
    pill_hover_t: HashMap<String, Spring>,
    glass_strip: Vec<(f32, f32, f32)>,
    pill_tints: HashMap<String, (f32, f32, f32, f32)>,
    bar_light_polarity: f32,
    bar_global_rgb: (f32, f32, f32),
    bar_anim_needed: bool,
    dock_anim_needed: bool,
    bar_hidden_for_fs: bool,
    bar_hide_spring: Spring,
    tray_anim_x: HashMap<String, Spring>,
    tooltip_shown_at: Instant,
    tooltip_last_id: String,
    tooltip_visible: bool,
    last_minute: String,
    tick_count: u64,
}

thread_local! {
    static APP_PTR: RefCell<*mut BarApp> = const { RefCell::new(std::ptr::null_mut()) };
}

fn main() {
    if std::env::args().any(|a| a == "--uninstall") {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        config::uninstall_app(true);
        return;
    }

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);

        // Single-instance mutex
        let _mutex = CreateMutexW(None, true, w!("Local\\WinGlassBarSingleInstance"));
        if windows::Win32::Foundation::GetLastError()
            == windows::Win32::Foundation::ERROR_ALREADY_EXISTS
        {
            return;
        }
    }

    let mut cfg = AppConfig::load();
    if cfg.modules.control_center && !cfg.right_order.iter().any(|x| x == "control_center") {
        if let Some(pos) = cfg.right_order.iter().position(|x| x == "notifications") {
            cfg.right_order.insert(pos, "control_center".to_string());
        } else {
            cfg.right_order.push("control_center".to_string());
        }
    }
    config::apply_process_priority(cfg.high_priority);
    config::ensure_embedded_font();
    let want_top = !cfg.dock_mode && cfg.align_taskbar_top;
    if cfg.align_taskbar_top || cfg.hide_native_taskbar || cfg.dock_mode {
        let changed = taskbar_ctrl::set_native_taskbar_edge(want_top, cfg.hide_native_taskbar);
        let uptime_ms = unsafe { windows::Win32::System::SystemInformation::GetTickCount64() };
        if changed && uptime_ms > 45_000 {
            taskbar_ctrl::apply_taskbar_edge_and_restart(want_top, cfg.hide_native_taskbar);
        }
    }
    if cfg.hide_native_taskbar {
        taskbar_ctrl::set_taskbar_autohide_state(true);
        taskbar_ctrl::hide_native_taskbar();
    }

    popups::register_popup_classes();
    tray::start_tray_monitor();

    let d2d = match D2DContext::new() {
        Ok(ctx) => ctx,
        Err(_) => return,
    };

    let installed_apps = launcher::scan_installed_apps();
    let media = MediaService::start();
    let notifs = NotificationService::start();

    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(bar_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: w!("NiriBarMainWnd"),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let tip_wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(tip_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: w!("NiriBarTipWnd"),
            ..Default::default()
        };
        let _ = RegisterClassW(&tip_wc);

        let dock_wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(dock_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: w!("WinGlassDockWnd"),
            ..Default::default()
        };
        let _ = RegisterClassW(&dock_wc);

        let screen_w = GetSystemMetrics(SM_CXSCREEN);
        let screen_h = GetSystemMetrics(SM_CYSCREEN);
        let total_h_dip = cfg.bar_height + cfg.bar_padding_top;
        let total_h_phys = d2d.px(total_h_dip);

        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            w!("NiriBarMainWnd"),
            w!("WinGlassBar"),
            WS_POPUP,
            0,
            0,
            screen_w,
            total_h_phys,
            HWND::default(),
            None,
            hinst,
            None,
        )
        .unwrap_or_default();

        let tooltip_hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            w!("NiriBarTipWnd"),
            w!(""),
            WS_POPUP,
            0,
            0,
            10,
            10,
            HWND::default(),
            None,
            hinst,
            None,
        )
        .unwrap_or_default();

        let dock_hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            w!("WinGlassDockWnd"),
            w!(""),
            WS_POPUP,
            0,
            0,
            10,
            10,
            HWND::default(),
            None,
            hinst,
            None,
        )
        .unwrap_or_default();

        taskbar_ctrl::restore_full_work_area(screen_w, screen_h);
        if cfg.reserve_work_area {
            taskbar_ctrl::clamp_maximized_windows(total_h_phys, &[hwnd, tooltip_hwnd, dock_hwnd]);
        }
        let _ = RegisterHotKey(hwnd, HOTKEY_QL, MOD_CONTROL | MOD_ALT, VK_SPACE.0 as u32);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        SetTimer(hwnd, TIMER_REFRESH, 1000, None);
        SetTimer(hwnd, TIMER_DOCK_WATCH, 90, None);

        let dpi_scale = d2d.scale;
        let mut app = Box::new(BarApp {
            hwnd,
            tooltip_hwnd,
            dock_hwnd,
            screen_w,
            screen_h,
            dock_hover_x: -1.0,
            dock_hover_y: -1.0,
            dock_tracking: false,
            dock_hits: Vec::new(),
            dock_scales: HashMap::new(),
            dock_hide_spring: Spring::new(0.0, 560.0, 0.92),
            dock_revealed: false,
            dock_leave_at: None,
            cfg,
            d2d,
            cpu: CpuTracker::default(),
            mem: system_info::sample_memory(),
            mem_show_percent: false,
            ime: system_info::sample_ime_label(),
            vol: system_info::get_volume_state(),
            apps: window_list::list_taskbar_apps(hwnd),
            tray_items: tray::list_tray_items(),
            tray_expanded: false,
            tray_pill_rect: None,
            tray_drag_key: None,
            tray_drag_start_x: 0.0,
            tray_dragging: false,
            tray_watch_was_down: false,
            last_tray_rclick_pid: 0,
            last_tray_lclick: None,
            pill_rects: Vec::new(),
            pill_target_rects: Vec::new(),
            pill_drag_id: None,
            pill_drag_hit_id: None,
            pill_drag_start_x: 0.0,
            pill_drag_offset_x: 0.0,
            pill_drag_cur_x: 0.0,
            pill_dragging: false,
            media,
            notifs,
            cc: ControlCenterService::new(),
            popups: PopupManager::new(installed_apps, dpi_scale),
            hits: Vec::new(),
            hover_x: -1.0,
            hover_y: -1.0,
            tracking_mouse: false,
            vsync: VsyncPacer::start(hwnd, WM_ANIM_TICK),
            last_anim_at: Instant::now(),
            pill_anim_x: HashMap::new(),
            pill_anim_w: HashMap::new(),
            pill_hover_t: HashMap::new(),
            glass_strip: Vec::new(),
            pill_tints: HashMap::new(),
            bar_light_polarity: 0.0,
            bar_global_rgb: (20.0, 22.0, 30.0),
            bar_anim_needed: true,
            dock_anim_needed: true,
            bar_hidden_for_fs: false,
            bar_hide_spring: Spring::new(0.0, 560.0, 0.92),
            tray_anim_x: HashMap::new(),
            tooltip_shown_at: Instant::now(),
            tooltip_last_id: String::new(),
            tooltip_visible: false,
            last_minute: Local::now().format("%H:%M").to_string(),
            tick_count: 0,
        });

        let raw_ptr = &mut *app as *mut BarApp;
        APP_PTR.with(|c| *c.borrow_mut() = raw_ptr);

        app.popups.bind_global(Box::new(move || {
            let ptr = APP_PTR.with(|c| *c.borrow());
            if !ptr.is_null() {
                (*ptr).on_popup_event();
            }
        }));

        app.render();

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let _ = UnregisterHotKey(hwnd, HOTKEY_QL);
        taskbar_ctrl::unregister_appbar(hwnd);
    }
}

unsafe extern "system" fn tip_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn dock_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = APP_PTR.with(|c| *c.borrow());
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let app = &mut *ptr;

    match msg {
        WM_MOUSEMOVE => {
            if app.bar_hidden_for_fs {
                return LRESULT(0);
            }
            if !app.dock_tracking {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                if TrackMouseEvent(&mut tme).is_ok() {
                    app.dock_tracking = true;
                }
            }
            app.dock_leave_at = None;
            app.dock_hover_x = (lparam.0 & 0xFFFF) as i16 as f32 / app.d2d.scale;
            app.dock_hover_y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / app.d2d.scale;
            if app.render_dock(0.008) {
                app.dock_anim_needed = true;
            }
            app.ensure_anim();
            return LRESULT(0);
        }
        WM_MOUSELEAVE => {
            app.dock_tracking = false;
            app.dock_hover_x = -1.0;
            app.dock_hover_y = -1.0;
            app.dock_leave_at = Some(Instant::now());
            if app.render_dock(0.008) {
                app.dock_anim_needed = true;
            }
            app.ensure_anim();
            return LRESULT(0);
        }
        WM_LBUTTONDOWN | WM_RBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32 / app.d2d.scale;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / app.d2d.scale;
            if let Some(hit) = app.dock_hits.iter().find(|h| rect_contains(h.rect, x, y)).cloned() {
                if let Some(raw) = hit.id.strip_prefix("app:") {
                    if let Ok(hwnd_val) = raw.parse::<isize>() {
                        if msg == WM_RBUTTONDOWN {
                            window_list::close_window(hwnd_val);
                        } else {
                            window_list::toggle_window(hwnd_val);
                        }
                        app.apps = window_list::list_taskbar_apps(app.hwnd);
                        if app.render_dock(0.008) {
                app.dock_anim_needed = true;
            }
                        app.ensure_anim();
                    }
                }
            }
            return LRESULT(0);
        }
        _ => {}
    }

    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn bar_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = APP_PTR.with(|c| *c.borrow());
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let app = &mut *ptr;

    match msg {
        WM_ANIM_TICK => {
            app.vsync.ack_tick();
            app.on_anim_frame();
            return LRESULT(0);
        }
        WM_TIMER => {
            if wparam.0 == TIMER_TRAY_WATCH {
                app.check_tray_outside_click();
            } else if wparam.0 == TIMER_DOCK_WATCH {
                app.check_bar_fullscreen_hide();
                if app.cfg.reserve_work_area && !app.bar_hidden_for_fs {
                    let bar_bottom_px = app.d2d.px(app.cfg.bar_height + app.cfg.bar_padding_top);
                    taskbar_ctrl::clamp_single_maximized_window(
                        GetForegroundWindow(),
                        bar_bottom_px,
                        &[app.hwnd, app.dock_hwnd, app.popups.hwnd, app.tooltip_hwnd],
                    );
                }
                app.update_glass_strip();
                app.check_dock_auto_hide();
            } else {
                app.on_tick();
            }
            return LRESULT(0);
        }
        WM_HOTKEY => {
            if wparam.0 as i32 == HOTKEY_QL {
                app.popups.toggle(PopupKind::QuickLaunch, 0, 180, app.screen_w, &app.cfg);
                app.render_popup();
                app.ensure_anim();
            }
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            if !app.tracking_mouse {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                if TrackMouseEvent(&mut tme).is_ok() {
                    app.tracking_mouse = true;
                }
            }
            app.hover_x = (lparam.0 & 0xFFFF) as i16 as f32 / app.d2d.scale;
            app.hover_y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / app.d2d.scale;
            app.on_tray_drag_move(app.hover_x, app.hover_y);
            app.on_pill_drag_move(app.hover_x);
            app.render();
            app.render_tooltip();
            app.ensure_anim();
            return LRESULT(0);
        }
        WM_MOUSELEAVE => {
            app.tracking_mouse = false;
            if !app.tray_dragging && !app.pill_dragging {
                app.hover_x = -1.0;
                app.hover_y = -1.0;
                app.tooltip_visible = false;
                app.tooltip_last_id.clear();
                let _ = ShowWindow(app.tooltip_hwnd, SW_HIDE);
                app.render();
                app.ensure_anim();
            }
            return LRESULT(0);
        }
        WM_CAPTURECHANGED => {
            if app.tray_dragging || app.pill_dragging {
                let _ = app.cfg.save();
            }
            app.tray_drag_key = None;
            app.tray_dragging = false;
            app.pill_drag_id = None;
            app.pill_drag_hit_id = None;
            app.pill_dragging = false;
            app.render();
            app.ensure_anim();
            return LRESULT(0);
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as i16) as i32;
            if app.hit_at(app.hover_x, app.hover_y).map(|h| h.id.as_str()) == Some("volume") {
                system_info::adjust_volume(if delta > 0 { 4 } else { -4 });
                app.vol = system_info::get_volume_state();
                app.render();
            }
            return LRESULT(0);
        }
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32 / app.d2d.scale;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / app.d2d.scale;
            app.on_bar_click(x, y, msg);
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32 / app.d2d.scale;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / app.d2d.scale;
            app.on_tray_lbutton_up(x, y);
            app.on_pill_lbutton_up(x, y);
            let _ = ReleaseCapture();
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32 / app.d2d.scale;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / app.d2d.scale;
            app.on_tray_rbutton_up(x, y);
            return LRESULT(0);
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            return LRESULT(0);
        }
        _ => {}
    }

    DefWindowProcW(hwnd, msg, wparam, lparam)
}

impl BarApp {
    fn ensure_anim(&mut self) {
        self.last_anim_at = Instant::now();
        self.vsync.wake();
    }

    fn on_anim_frame(&mut self) {
        let now = Instant::now();
        let dt = now.duration_since(self.last_anim_at).as_secs_f32().clamp(0.001, 0.04);
        self.last_anim_at = now;

        let bar_dirty = if self.bar_anim_needed {
            let d = self.render_inner(dt);
            self.bar_anim_needed = d;
            d
        } else {
            false
        };
        let dock_dirty = if self.dock_anim_needed {
            let d = self.render_dock(dt);
            self.dock_anim_needed = d;
            d
        } else {
            false
        };
        let toast_dirty = self.popups.tick_toasts(&self.cfg, self.screen_w, &self.d2d, dt);
        let popup_dirty = self.popups.needs_anim();
        if popup_dirty && self.popups.kind != PopupKind::None {
            self.render_popup_dt(dt);
        }
        let tip_dirty = self.tooltip_visible && self.tooltip_shown_at.elapsed() < Duration::from_millis(120);
        if tip_dirty {
            self.render_tooltip();
        }
        if !bar_dirty && !dock_dirty && !toast_dirty && !popup_dirty && !tip_dirty {
            self.vsync.sleep();
        }
    }

    fn set_tray_expanded(&mut self, expanded: bool) {
        if self.tray_expanded == expanded {
            return;
        }
        self.tray_expanded = expanded;
        self.tray_watch_was_down = true;
        if !expanded {
            self.last_tray_rclick_pid = 0;
        }
        self.ensure_anim();
        unsafe {
            if expanded {
                SetTimer(self.hwnd, TIMER_TRAY_WATCH, 60, None);
            } else {
                let _ = KillTimer(self.hwnd, TIMER_TRAY_WATCH);
            }
        }
    }

    fn sort_tray_items(&mut self) {
        let order = &self.cfg.tray_order;
        if order.is_empty() {
            return;
        }
        self.tray_items.sort_by_key(|it| {
            let nl = it.name.to_lowercase();
            order
                .iter()
                .position(|o| o.to_lowercase() == nl)
                .unwrap_or(usize::MAX)
        });
    }

    fn on_tray_drag_move(&mut self, x: f32, y: f32) {
        let Some(drag_key) = self.tray_drag_key.clone() else {
            return;
        };
        if !self.tray_dragging && (x - self.tray_drag_start_x).abs() > 6.0 {
            self.tray_dragging = true;
        }
        if !self.tray_dragging {
            return;
        }
        let target_key = self
            .hit_at(x, y)
            .and_then(|h| h.id.strip_prefix("tray_app:"))
            .map(|s| s.to_string());
        if let Some(tkey) = target_key {
            if tkey != drag_key {
                let i1 = self.tray_items.iter().position(|t| t.key == drag_key);
                let i2 = self.tray_items.iter().position(|t| t.key == tkey);
                if let (Some(a), Some(b)) = (i1, i2) {
                    self.tray_items.swap(a, b);
                    self.cfg.tray_order = self.tray_items.iter().map(|t| t.name.clone()).collect();
                    // Also mirror pinned order if both are pinned
                    let n1 = self.tray_items[a].name.to_lowercase();
                    let n2 = self.tray_items[b].name.to_lowercase();
                    let p1 = self
                        .cfg
                        .pinned_tray_apps
                        .iter()
                        .position(|p| n1.contains(&p.to_lowercase()));
                    let p2 = self
                        .cfg
                        .pinned_tray_apps
                        .iter()
                        .position(|p| n2.contains(&p.to_lowercase()));
                    if let (Some(pa), Some(pb)) = (p1, p2) {
                        if pa != pb {
                            self.cfg.pinned_tray_apps.swap(pa, pb);
                        }
                    }
                }
            }
        }
    }

    fn on_tray_lbutton_up(&mut self, _x: f32, _y: f32) {
        let Some(drag_key) = self.tray_drag_key.take() else {
            return;
        };
        let was_dragging = self.tray_dragging;
        self.tray_dragging = false;
        if was_dragging {
            let _ = self.cfg.save();
            self.render();
            return;
        }
        let alt_down = unsafe { (GetKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0 };
        if let Some(item) = self.tray_items.iter().find(|t| t.key == drag_key).cloned() {
            if alt_down {
                if let Some(pos) = self
                    .cfg
                    .pinned_tray_apps
                    .iter()
                    .position(|p| item.name.to_lowercase().contains(&p.to_lowercase()))
                {
                    self.cfg.pinned_tray_apps.remove(pos);
                } else {
                    self.cfg.pinned_tray_apps.push(item.name.clone());
                }
                let _ = self.cfg.save();
            } else {
                let is_dbl = self
                    .last_tray_lclick
                    .as_ref()
                    .map(|(k, t)| k == &item.key && t.elapsed() < Duration::from_millis(450))
                    .unwrap_or(false);
                if is_dbl {
                    self.last_tray_lclick = None;
                    tray::send_tray_click(&item, tray::TrayClick::DoubleLeft);
                } else {
                    self.last_tray_lclick = Some((item.key.clone(), Instant::now()));
                    tray::send_tray_click(&item, tray::TrayClick::Left);
                }
                // Keep tray expanded so user can double-click icons that require it
            }
            self.render();
        }
    }

    fn on_tray_rbutton_up(&mut self, x: f32, y: f32) {
        if let Some(tkey) = self
            .hit_at(x, y)
            .and_then(|h| h.id.strip_prefix("tray_app:"))
            .map(|s| s.to_string())
        {
            if let Some(item) = self.tray_items.iter().find(|t| t.key == tkey).cloned() {
                unsafe {
                    let mut pid: u32 = 0;
                    GetWindowThreadProcessId(HWND(item.hwnd as *mut _), Some(&mut pid));
                    self.last_tray_rclick_pid = pid;
                }
                // Keep tray open so the app's native context menu is never cancelled
                tray::send_tray_click(&item, tray::TrayClick::Right);
            }
        }
    }

    fn check_tray_outside_click(&mut self) {
        if !self.tray_expanded {
            unsafe {
                let _ = KillTimer(self.hwnd, TIMER_TRAY_WATCH);
            }
            return;
        }
        unsafe {
            let ldown = (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0;
            let rdown = (GetAsyncKeyState(VK_RBUTTON.0 as i32) as u16 & 0x8000) != 0;
            let any_down = ldown || rdown;
            if !any_down {
                self.tray_watch_was_down = false;
                return;
            }
            // Only react on fresh press edge so holding down or releasing never misfires
            if self.tray_watch_was_down {
                return;
            }
            self.tray_watch_was_down = true;

            let mut pt = POINT::default();
            if GetCursorPos(&mut pt).is_ok() {
                let cx = pt.x as f32 / self.d2d.scale;
                let cy = pt.y as f32 / self.d2d.scale;
                let inside = self
                    .tray_pill_rect
                    .map(|r| rect_contains(r, cx, cy))
                    .unwrap_or(false);
                if inside {
                    return;
                }
                // If clicking inside a Win32 popup menu (#32768) or the right-clicked tray app's own menu,
                // keep the tray expanded so the user can quit/manage multiple tray apps smoothly.
                let hit_hwnd = WindowFromPoint(pt);
                if !hit_hwnd.0.is_null() {
                    let mut cls = [0u16; 64];
                    let n = GetClassNameW(hit_hwnd, &mut cls);
                    if n > 0 && String::from_utf16_lossy(&cls[..n as usize]) == "#32768" {
                        return;
                    }
                    if self.last_tray_rclick_pid != 0 {
                        let mut hit_pid: u32 = 0;
                        GetWindowThreadProcessId(hit_hwnd, Some(&mut hit_pid));
                        if hit_pid == self.last_tray_rclick_pid {
                            return;
                        }
                    }
                }
                self.set_tray_expanded(false);
                self.render();
            }
        }
    }

    fn on_tick(&mut self) {
        self.tick_count += 1;
        self.cpu.sample();
        self.mem = system_info::sample_memory();
        self.ime = system_info::sample_ime_label();
        self.vol = system_info::get_volume_state();
        self.apps = window_list::list_taskbar_apps(self.hwnd);
        if self.tick_count % 2 == 0 && !self.tray_dragging {
            self.tray_items = tray::list_tray_items();
            self.sort_tray_items();
        }

        if self.cfg.hide_native_taskbar {
            taskbar_ctrl::hide_native_taskbar();
        }
        if self.cfg.reserve_work_area && !self.bar_hidden_for_fs {
            let bar_bottom_px = self.d2d.px(self.cfg.bar_height + self.cfg.bar_padding_top);
            taskbar_ctrl::clamp_maximized_windows(
                bar_bottom_px,
                &[self.hwnd, self.dock_hwnd, self.popups.hwnd, self.tooltip_hwnd],
            );
        }

        // Drain new Windows notifications -> built-in smoked-glass Toast
        let new_toasts = self.notifs.drain_new_toasts();
        let had_new_toasts = !new_toasts.is_empty();
        for item in new_toasts {
            self.popups.show_toast(item, &self.cfg, self.screen_w, &self.d2d);
        }
        let toast_anim = self.popups.tick_toasts(&self.cfg, self.screen_w, &self.d2d, 0.016);
        if had_new_toasts || toast_anim {
            self.ensure_anim();
        }

        // Check due reminders every minute
        let cur_min = Local::now().format("%H:%M").to_string();
        if cur_min != self.last_minute {
            self.last_minute = cur_min;
            for rem in reminders::pop_due() {
                self.notifs
                    .push_internal_toast("备忘提醒", &format!("到点提醒 · {}", rem.time), &rem.text);
            }
        }

        // Periodically keep native taskbar hidden if configured
        if self.cfg.hide_native_taskbar && self.tick_count % 5 == 0 {
            taskbar_ctrl::hide_native_taskbar();
        }

        let bar_dirty = self.render_inner(0.016);
        let dock_dirty = self.render_dock(0.016);
        if bar_dirty {
            self.bar_anim_needed = true;
        }
        if dock_dirty {
            self.dock_anim_needed = true;
        }
        if bar_dirty || dock_dirty || self.popups.needs_anim() {
            self.ensure_anim();
        }
        if self.popups.kind != PopupKind::None {
            self.render_popup();
        }
    }

    fn on_popup_event(&mut self) {
        let click = LAST_CLICK.with(|c| c.borrow_mut().take());
        if let Some((tag, cx, right)) = click {
            self.popups.apply_click_with_services(
                &tag,
                cx,
                right,
                &mut self.cfg,
                &self.media,
                &self.notifs,
                &self.cc,
                self.screen_w,
            );
        }
        match self.popups.pending_action.clone() {
            PopupAction::ConfigChanged => {
                self.popups.pending_action = PopupAction::None;
                taskbar_ctrl::restore_full_work_area(self.screen_w, self.screen_h);
                if self.cfg.reserve_work_area {
                    let total_h = self.d2d.px(self.cfg.bar_height + self.cfg.bar_padding_top);
                    taskbar_ctrl::clamp_maximized_windows(
                        total_h,
                        &[self.hwnd, self.dock_hwnd, self.popups.hwnd, self.tooltip_hwnd],
                    );
                }
                self.render();
                let _ = self.render_dock(0.008);
            }
            PopupAction::DockModeChanged => {
                self.popups.pending_action = PopupAction::None;
                let want_top = !self.cfg.dock_mode;
                self.cfg.align_taskbar_top = want_top;
                let _ = self.cfg.save();
                taskbar_ctrl::apply_taskbar_edge_and_restart(want_top, self.cfg.hide_native_taskbar);
                taskbar_ctrl::restore_full_work_area(self.screen_w, self.screen_h);
                if self.cfg.reserve_work_area {
                    let total_h = self.d2d.px(self.cfg.bar_height + self.cfg.bar_padding_top);
                    taskbar_ctrl::clamp_maximized_windows(
                        total_h,
                        &[self.hwnd, self.dock_hwnd, self.popups.hwnd, self.tooltip_hwnd],
                    );
                }
                if self.cfg.hide_native_taskbar {
                    taskbar_ctrl::set_taskbar_autohide_state(true);
                    taskbar_ctrl::hide_native_taskbar();
                }
                self.render();
                let _ = self.render_dock(0.008);
            }
            PopupAction::ReloadConfig => {
                self.popups.pending_action = PopupAction::None;
                self.cfg = AppConfig::load();
                self.render();
            }
            PopupAction::ExitApp => {
                unsafe {
                    PostQuitMessage(0);
                }
                return;
            }
            PopupAction::None => {}
        }
        self.render_popup();
        self.ensure_anim();
    }

    fn render_popup(&mut self) {
        self.render_popup_dt(0.008);
    }

    fn render_popup_dt(&mut self, dt: f32) {
        self.popups.set_bar_theme(self.bar_global_rgb, self.bar_light_polarity);
        self.popups
            .render(&self.d2d, &mut self.cfg, &self.media, &self.notifs, &self.cc, dt);
    }

    fn hit_at(&self, x: f32, y: f32) -> Option<&BarHit> {
        self.hits.iter().find(|h| rect_contains(h.rect, x, y))
    }

    fn hit_to_pill_id(hit_id: &str) -> Option<&'static str> {
        if hit_id == "quick_launch" {
            Some("quick_launch")
        } else if hit_id.starts_with("app:") {
            Some("taskbar")
        } else if hit_id == "clock" {
            Some("clock")
        } else if matches!(hit_id, "media" | "media_prev" | "media_play" | "media_next") {
            Some("media")
        } else if hit_id == "cpu" {
            Some("cpu")
        } else if hit_id == "memory" {
            Some("memory")
        } else if hit_id == "language" {
            Some("language")
        } else if hit_id == "volume" {
            Some("volume")
        } else if hit_id == "systray_toggle" {
            Some("systray")
        } else if hit_id == "control_center" {
            Some("control_center")
        } else if hit_id == "notifications" {
            Some("notifications")
        } else if hit_id == "power" {
            Some("power")
        } else {
            None
        }
    }

    fn on_pill_drag_move(&mut self, x: f32) {
        let Some(drag_id) = self.pill_drag_id.clone() else {
            return;
        };
        if !self.pill_dragging && (x - self.pill_drag_start_x).abs() > 8.0 {
            self.pill_dragging = true;
        }
        if !self.pill_dragging {
            return;
        }
        let screen_w_dip = self.screen_w as f32 / self.d2d.scale;
        let pad_x = self.cfg.bar_padding_x as f32;
        let drag_w = self
            .pill_target_rects
            .iter()
            .find(|(id, _)| *id == drag_id)
            .map(|(_, r)| r.right - r.left)
            .unwrap_or(40.0);
        let new_x = (x - self.pill_drag_offset_x).clamp(pad_x, (screen_w_dip - pad_x - drag_w).max(pad_x));
        self.pill_drag_cur_x = new_x;

        if self.cfg.free_pill_layout {
            if self.cfg.free_pill_x.is_empty() {
                for (pid, rect) in &self.pill_target_rects {
                    self.cfg.free_pill_x.insert(pid.clone(), rect.left);
                }
            }
            self.cfg.free_pill_x.insert(drag_id, new_x);
        } else {
            // Compare dragged pill's leading edge against immediate neighbors' TARGET centers
            // so wide pills dragging over narrow pills swap immediately with zero overlap stall or ping-pong!
            let drag_left = new_x;
            let drag_right = new_x + drag_w;
            let try_reorder = |order: &mut Vec<String>, target_rects: &[(String, D2D_RECT_F)]| {
                let Some(pos) = order.iter().position(|s| s == &drag_id) else {
                    return;
                };
                if let Some(left_idx) = (0..pos).rev().find(|&i| target_rects.iter().any(|(id, _)| id == &order[i])) {
                    if let Some((_, lr)) = target_rects.iter().find(|(id, _)| id == &order[left_idx]) {
                        let left_center = (lr.left + lr.right) * 0.5;
                        if drag_left < left_center {
                            order.swap(pos, left_idx);
                            return;
                        }
                    }
                }
                if let Some(right_idx) = ((pos + 1)..order.len()).find(|&i| target_rects.iter().any(|(id, _)| id == &order[i])) {
                    if let Some((_, rr)) = target_rects.iter().find(|(id, _)| id == &order[right_idx]) {
                        let right_center = (rr.left + rr.right) * 0.5;
                        if drag_right > right_center {
                            order.swap(pos, right_idx);
                        }
                    }
                }
            };
            try_reorder(&mut self.cfg.right_order, &self.pill_target_rects);
            try_reorder(&mut self.cfg.left_order, &self.pill_target_rects);
        }
    }

    fn on_pill_lbutton_up(&mut self, x: f32, _y: f32) {
        let Some(_drag_id) = self.pill_drag_id.take() else {
            return;
        };
        let hit_id = self.pill_drag_hit_id.take();
        let was_dragging = self.pill_dragging;
        self.pill_dragging = false;
        if was_dragging {
            let _ = self.cfg.save();
            self.render();
            return;
        }
        if let Some(hid) = hit_id {
            self.execute_bar_action(&hid, x, WM_LBUTTONDOWN);
        }
    }

    fn on_bar_click(&mut self, x: f32, y: f32, msg: u32) {
        let hit = self.hit_at(x, y).cloned();
        let popup_y = self.d2d.px(self.cfg.bar_height + self.cfg.bar_padding_top + 6);
        let phys_x = (x * self.d2d.scale).round() as i32;

        let Some(h) = hit else {
            if self.tray_expanded {
                self.set_tray_expanded(false);
                self.render();
            }
            if msg == WM_RBUTTONDOWN {
                self.popups.toggle(
                    PopupKind::ContextMenu,
                    phys_x,
                    popup_y,
                    self.screen_w,
                    &self.cfg,
                );
                self.render_popup();
            }
            return;
        };

        if self.tray_expanded && h.id != "systray_toggle" && !h.id.starts_with("tray_app:") {
            self.set_tray_expanded(false);
        }

        if msg == WM_RBUTTONDOWN
            && !h.id.starts_with("app:")
            && !h.id.starts_with("tray_app:")
            && h.id != "cpu"
            && h.id != "memory"
            && h.id != "volume"
        {
            self.popups.toggle(
                PopupKind::ContextMenu,
                phys_x,
                popup_y,
                self.screen_w,
                &self.cfg,
            );
            self.render_popup();
            return;
        }

        if let Some(tkey) = h.id.strip_prefix("tray_app:") {
            if msg == WM_LBUTTONDOWN {
                self.tray_drag_key = Some(tkey.to_string());
                self.tray_drag_start_x = x;
                self.tray_dragging = false;
                unsafe {
                    SetCapture(self.hwnd);
                }
            } else if msg == WM_MBUTTONDOWN {
                if let Some(item) = self.tray_items.iter().find(|t| t.key == tkey).cloned() {
                    tray::send_tray_click(&item, tray::TrayClick::Middle);
                }
            }
            return;
        }

        if msg == WM_LBUTTONDOWN {
            if let Some(pid) = Self::hit_to_pill_id(&h.id) {
                let left_x = self
                    .pill_rects
                    .iter()
                    .find(|(id, _)| id == pid)
                    .map(|(_, r)| r.left)
                    .unwrap_or(x);
                self.pill_drag_id = Some(pid.to_string());
                self.pill_drag_hit_id = Some(h.id.clone());
                self.pill_drag_start_x = x;
                self.pill_drag_offset_x = x - left_x;
                self.pill_drag_cur_x = left_x;
                self.pill_dragging = false;
                unsafe {
                    SetCapture(self.hwnd);
                }
                return;
            }
        }

        self.execute_bar_action(&h.id, x, msg);
    }

    fn execute_bar_action(&mut self, hit_id: &str, x: f32, msg: u32) {
        let popup_y = self.d2d.px(self.cfg.bar_height + self.cfg.bar_padding_top + 6);
        let phys_x = (x * self.d2d.scale).round() as i32;

        if hit_id == "quick_launch" {
            self.popups.toggle(PopupKind::QuickLaunch, 0, 180, self.screen_w, &self.cfg);
        } else if let Some(raw) = hit_id.strip_prefix("app:") {
            if let Ok(hwnd_val) = raw.parse::<isize>() {
                if msg == WM_RBUTTONDOWN {
                    window_list::close_window(hwnd_val);
                } else {
                    window_list::toggle_window(hwnd_val);
                }
            }
        } else if hit_id == "clock" {
            self.popups.toggle(
                PopupKind::Calendar,
                (self.screen_w - self.d2d.px(400)) / 2,
                popup_y,
                self.screen_w,
                &self.cfg,
            );
        } else if hit_id == "media_prev" {
            self.media.prev_track();
        } else if hit_id == "media_play" {
            self.media.toggle_play_pause();
        } else if hit_id == "media_next" {
            self.media.next_track();
        } else if hit_id == "media" {
            if msg == WM_MBUTTONDOWN {
                self.media.toggle_play_pause();
            } else {
                self.popups.toggle(PopupKind::Media, phys_x - self.d2d.px(140), popup_y, self.screen_w, &self.cfg);
            }
        } else if hit_id == "cpu" {
            if msg == WM_RBUTTONDOWN {
                system_info::open_task_manager();
            }
        } else if hit_id == "memory" {
            if msg == WM_RBUTTONDOWN {
                system_info::open_task_manager();
            } else {
                self.mem_show_percent = !self.mem_show_percent;
            }
        } else if hit_id == "volume" {
            if msg == WM_RBUTTONDOWN {
                system_info::toggle_mute();
                self.vol = system_info::get_volume_state();
            } else {
                self.popups.toggle(PopupKind::Volume, phys_x - self.d2d.px(140), popup_y, self.screen_w, &self.cfg);
            }
        } else if hit_id == "systray_toggle" {
            let next = !self.tray_expanded;
            self.set_tray_expanded(next);
            if self.tray_expanded {
                self.tray_items = tray::list_tray_items();
                self.sort_tray_items();
            }
        } else if hit_id == "control_center" {
            self.cc.refresh_async();
            self.popups.toggle(
                PopupKind::ControlCenter,
                phys_x - self.d2d.px(140),
                popup_y,
                self.screen_w,
                &self.cfg,
            );
        } else if hit_id == "notifications" {
            self.popups.toggle(
                PopupKind::Notifications,
                self.screen_w - self.d2d.px(360),
                popup_y,
                self.screen_w,
                &self.cfg,
            );
        } else if hit_id == "power" {
            self.popups.toggle(PopupKind::Power, 0, 180, self.screen_w, &self.cfg);
        }

        self.render();
        self.render_popup();
        self.ensure_anim();
    }

    fn render_tooltip(&mut self) {
        if self.popups.kind != PopupKind::None {
            self.tooltip_visible = false;
            self.tooltip_last_id.clear();
            unsafe {
                let _ = ShowWindow(self.tooltip_hwnd, windows::Win32::UI::WindowsAndMessaging::SW_HIDE);
            }
            return;
        }
        let Some(hit) = self.hit_at(self.hover_x, self.hover_y).cloned() else {
            self.tooltip_visible = false;
            self.tooltip_last_id.clear();
            unsafe {
                let _ = ShowWindow(self.tooltip_hwnd, windows::Win32::UI::WindowsAndMessaging::SW_HIDE);
            }
            return;
        };
        if hit.tooltip.is_empty() {
            self.tooltip_visible = false;
            self.tooltip_last_id.clear();
            unsafe {
                let _ = ShowWindow(self.tooltip_hwnd, windows::Win32::UI::WindowsAndMessaging::SW_HIDE);
            }
            return;
        }
        if !self.tooltip_visible || self.tooltip_last_id != hit.id {
            self.tooltip_shown_at = Instant::now();
            self.tooltip_last_id = hit.id.clone();
            self.tooltip_visible = true;
        }
        let fade_t = (self.tooltip_shown_at.elapsed().as_secs_f32() / 0.11).clamp(0.0, 1.0);
        let tip_alpha = (fade_t * 255.0).round().clamp(1.0, 255.0) as u8;
        let fmt = self.d2d.make_format("Microsoft YaHei UI", 12.0, FontWeight::Medium, TextAlign::Left, true);
        let (tw, th) = self.d2d.measure_text(&hit.tooltip, &fmt, 280.0);
        let w_dip = (tw.ceil() as i32 + 20).clamp(60, 300);
        let h_dip = (th.ceil() as i32 + 12).clamp(28, 160);
        let w_phys = self.d2d.px(w_dip);
        let h_phys = self.d2d.px(h_dip);
        let mid_phys = ((hit.rect.left + hit.rect.right) * 0.5) * self.d2d.scale;
        let x = (mid_phys - w_phys as f32 * 0.5)
            .clamp(8.0, (self.screen_w - w_phys - 8) as f32) as i32;
        let y = self.d2d.px(self.cfg.bar_height + self.cfg.bar_padding_top + 6);
        unsafe {
            let _ = ShowWindow(self.tooltip_hwnd, SW_SHOWNOACTIVATE);
        }
        self.d2d.render_layered_alpha(self.tooltip_hwnd, x, y, w_phys, h_phys, tip_alpha, |rt| {
            draw_rounded_box(
                rt,
                D2D_RECT_F { left: 1.0, top: 1.0, right: w_dip as f32 - 1.0, bottom: h_dip as f32 - 1.0 },
                8.0,
                rgba(20, 22, 30, 0.80),
                Some((rgba(255, 255, 255, 0.10), 1.0)),
            );
            draw_text(
                rt,
                &hit.tooltip,
                &fmt,
                D2D_RECT_F { left: 10.0, top: 6.0, right: w_dip as f32 - 10.0, bottom: h_dip as f32 - 6.0 },
                rgba(245, 247, 250, 0.96),
            );
        });
    }

    fn render(&mut self) {
        if self.render_inner(0.008) {
            self.bar_anim_needed = true;
            self.ensure_anim();
        }
    }

    fn render_inner(&mut self, dt: f32) -> bool {
        let total_h = self.cfg.bar_height + self.cfg.bar_padding_top;
        let total_h_phys = self.d2d.px(total_h);
        let hide_anim_dirty = self.bar_hide_spring.step(dt, 0.004);
        let hide_p = self.bar_hide_spring.value.clamp(0.0, 1.0);
        if hide_p >= 0.99 {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            return hide_anim_dirty;
        }
        let bar_slide_y = -(hide_p * (total_h_phys + self.d2d.px(12)) as f32).round() as i32;
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
        }
        let screen_w_dip = self.screen_w as f32 / self.d2d.scale;
        let top = self.cfg.bar_padding_top as f32;
        let bottom = total_h as f32;
        let pad_x = self.cfg.bar_padding_x as f32;
        let r = self.cfg.pill_radius;
        let alpha = self.cfg.pill_alpha;
        let _hover_alpha = (alpha + 0.20).min(0.94);
        let hx = self.hover_x;
        let hy = self.hover_y;

        let fmt_mono = self.d2d.make_format("JetBrainsMono NFP", 12.0, FontWeight::Medium, TextAlign::Center, false);
        let fmt_icon = self.d2d.make_format("JetBrainsMono NFP", 13.0, FontWeight::Normal, TextAlign::Center, false);
        let fmt_ui = self.d2d.make_format("Microsoft YaHei UI", 12.0, FontWeight::Medium, TextAlign::Center, false);

        let mut new_hits: Vec<BarHit> = Vec::new();
        let mut new_pill_rects: Vec<(String, D2D_RECT_F)> = Vec::new();
        let mut tray_rect_out: Option<D2D_RECT_F> = None;
        let ms = self.media.snapshot();
        let today_rems = reminders::active_today();
        let now = Local::now();
        let clock_str = format!("\u{f017}  {}", now.format("%H:%M  %m/%d %a"));
        let cpu_str = format!("\u{f4bc} {:.1}%", self.cpu.percent);
        let mem_str = if self.mem_show_percent {
            format!("\u{efc5} {}%", self.mem.percent)
        } else {
            format!("\u{efc5} {:.1}G/{:.1}G", self.mem.used_gb, self.mem.total_gb)
        };
        let vol_icon = if self.vol.muted || self.vol.level == 0 {
            "\u{eee8}"
        } else if self.vol.level < 40 {
            "\u{f026}"
        } else if self.vol.level < 75 {
            "\u{f027}"
        } else {
            "\u{f028}"
        };
        let vol_str = format!("{vol_icon} {}%", self.vol.level);

        let visible_tray: Vec<tray::TrayAppItem> = if self.tray_expanded {
            self.tray_items.iter().take(24).cloned().collect()
        } else {
            self.tray_items
                .iter()
                .filter(|t| {
                    self.cfg
                        .pinned_tray_apps
                        .iter()
                        .any(|p| t.name.to_lowercase().contains(&p.to_lowercase()))
                })
                .take(12)
                .cloned()
                .collect()
        };

        // Precompute pill widths (fixed widths for CPU/Memory/Volume to eliminate digit-jump jitter)
        let title_short: String = ms.title.chars().take(12).collect();
        let media_cover_extra = if ms.cover.is_some() { 28.0 } else { 0.0 };
        let media_w = if self.cfg.modules.media && ms.active {
            let (tw, _) = self.d2d.measure_text(&title_short, &fmt_ui, 160.0);
            Some(tw + 86.0 + media_cover_extra)
        } else {
            None
        };
        let clock_extra = if today_rems.is_empty() { 0.0 } else { 14.0 };
        let clock_w = if self.cfg.modules.clock {
            let (cw, _) = self.d2d.measure_text(&clock_str, &fmt_mono, 260.0);
            Some(cw + 24.0 + clock_extra)
        } else {
            None
        };
        let tb_shown = self.apps.len().min(8);
        let pill_width_of = |id: &str| -> Option<f32> {
            match id {
                "quick_launch" if self.cfg.modules.quick_launch => Some(32.0),
                "taskbar" if self.cfg.modules.taskbar && !self.cfg.dock_mode && tb_shown > 0 => {
                    Some(8.0 + tb_shown as f32 * 30.0)
                }
                "clock" => clock_w,
                "media" => media_w,
                "cpu" if self.cfg.modules.cpu => Some(78.0),
                "memory" if self.cfg.modules.memory => Some(if self.mem_show_percent { 68.0 } else { 118.0 }),
                "language" if self.cfg.modules.language => Some(32.0),
                "volume" if self.cfg.modules.volume => Some(68.0),
                "systray" if self.cfg.modules.systray => {
                    Some(28.0 + visible_tray.len() as f32 * 24.0 + if visible_tray.is_empty() { 4.0 } else { 6.0 })
                }
                "control_center" if self.cfg.modules.control_center => Some(32.0),
                "notifications" if self.cfg.modules.notifications => Some(32.0),
                "power" if self.cfg.modules.power_menu => Some(32.0),
                _ => None,
            }
        };

        // Compute aligned positions first, then apply free_pill_x overrides if enabled
        let mut positioned: Vec<(String, f32, f32)> = Vec::new();
        let mut lx = pad_x;
        for id in &self.cfg.left_order {
            if let Some(w) = pill_width_of(id) {
                positioned.push((id.clone(), lx, w));
                lx += w + 6.0;
            }
        }
        if let Some(cw) = pill_width_of("clock") {
            positioned.push(("clock".into(), (screen_w_dip - cw) * 0.5, cw));
        }
        let island_group = |id: &str| -> Option<&'static str> {
            match id {
                "cpu" | "memory" => Some("res"),
                "language" | "volume" | "control_center" | "notifications" | "power" => Some("ctrl"),
                _ => None,
            }
        };
        let island_active = self.cfg.island_mode && !self.cfg.free_pill_layout;

        let mut rx = screen_w_dip - pad_x;
        let mut right_pos: Vec<(String, f32, f32)> = Vec::new();
        let mut prev_group: Option<&'static str> = None;
        for id in self.cfg.right_order.iter().rev() {
            if let Some(w) = pill_width_of(id) {
                let grp = if island_active { island_group(id) } else { None };
                if let Some(pg) = prev_group {
                    let gap = if grp.is_some() && grp == Some(pg) {
                        0.0
                    } else if island_active {
                        8.0
                    } else {
                        6.0
                    };
                    rx -= gap;
                }
                right_pos.push((id.clone(), rx - w, w));
                rx -= w;
                prev_group = grp.or(Some("__solo__"));
            }
        }
        right_pos.reverse();
        positioned.extend(right_pos);

        if self.cfg.free_pill_layout {
            for (id, x, w) in &mut positioned {
                if let Some(&saved_x) = self.cfg.free_pill_x.get(id) {
                    *x = saved_x.clamp(pad_x, (screen_w_dip - pad_x - *w).max(pad_x));
                }
            }
        }

        // Advance niri-style 2nd-order damped springs for pill positions, widths, and hover highlights
        let mut anim_dirty = hide_anim_dirty;
        let active_drag_id = if self.pill_dragging {
            self.pill_drag_id.as_deref()
        } else {
            None
        };
        let mut new_target_rects: Vec<(String, D2D_RECT_F)> = Vec::with_capacity(positioned.len());
        let mut draw_list: Vec<(String, f32, f32, f32)> = Vec::with_capacity(positioned.len());
        for (id, target_x, target_w) in &positioned {
            new_target_rects.push((
                id.clone(),
                D2D_RECT_F { left: *target_x, top, right: *target_x + *target_w, bottom },
            ));
            let sp_x = self
                .pill_anim_x
                .entry(id.clone())
                .or_insert_with(|| Spring::snappy(*target_x));
            let sp_w = self
                .pill_anim_w
                .entry(id.clone())
                .or_insert_with(|| Spring::snappy(*target_w));
            if active_drag_id == Some(id.as_str()) {
                // Dragged pill smoothly tracks the cursor directly instead of jumping back to slot
                sp_x.snap(self.pill_drag_cur_x);
                sp_w.snap(*target_w);
            } else {
                sp_x.set_target(*target_x);
                sp_w.set_target(*target_w);
                if sp_x.step(dt, 0.35) {
                    anim_dirty = true;
                }
                if sp_w.step(dt, 0.35) {
                    anim_dirty = true;
                }
            }
            let r_check = D2D_RECT_F { left: sp_x.value, top, right: sp_x.value + sp_w.value, bottom };
            let target_hov = if rect_contains(r_check, hx, hy) || active_drag_id == Some(id.as_str()) {
                1.0f32
            } else {
                0.0f32
            };
            let sp_hov = self
                .pill_hover_t
                .entry(id.clone())
                .or_insert_with(|| Spring::hover(target_hov));
            sp_hov.set_target(target_hov);
            if sp_hov.step(dt, 0.008) {
                anim_dirty = true;
            }
            draw_list.push((id.clone(), sp_x.value, sp_w.value, sp_hov.value.clamp(0.0, 1.0)));
        }
        // Draw dragged pill on top of neighbors
        if let Some(did) = active_drag_id {
            if let Some(pos) = draw_list.iter().position(|(id, _, _, _)| id == did) {
                let item = draw_list.remove(pos);
                draw_list.push(item);
            }
        }

        // Advance springs for tray icon X offsets inside the systray pill
        let mut tray_draw_xs: Vec<f32> = Vec::with_capacity(visible_tray.len());
        for (i, t) in visible_tray.iter().enumerate() {
            let target_off = 26.0 + i as f32 * 24.0;
            let sp_off = self
                .tray_anim_x
                .entry(t.key.clone())
                .or_insert_with(|| Spring::snappy(target_off));
            if self.tray_dragging && self.tray_drag_key.as_deref() == Some(t.key.as_str()) {
                sp_off.snap(target_off);
            } else {
                sp_off.set_target(target_off);
                if sp_off.step(dt, 0.30) {
                    anim_dirty = true;
                }
            }
            tray_draw_xs.push(sp_off.value);
        }

        self.d2d.render_layered(self.hwnd, 0, bar_slide_y, self.screen_w, total_h_phys, |rt| {
            let immersive = self.cfg.immersive_bar;
            let strip_ref = &self.glass_strip;
            let scale_x = self.d2d.scale;

            // Compute global average tone & unified light/dark polarity (with hysteresis)
            // so adjacent capsules always share harmonious brightness and text polarity.
            let (global_rgb, global_pol) = if immersive && !strip_ref.is_empty() {
                let (mut gr, mut gg, mut gb) = (0.0f32, 0.0f32, 0.0f32);
                for s in strip_ref {
                    gr += s.0;
                    gg += s.1;
                    gb += s.2;
                }
                let n = strip_ref.len() as f32;
                let g = (gr / n, gg / n, gb / n);
                let g_lum = 0.299 * g.0 + 0.587 * g.1 + 0.114 * g.2;
                let tgt_pol = if self.bar_light_polarity > 0.5 {
                    if g_lum < 128.0 { 0.0 } else { 1.0 }
                } else if g_lum > 154.0 {
                    1.0
                } else {
                    0.0
                };
                let k = 1.0 - (-dt * 12.0).exp();
                let dp = tgt_pol - self.bar_light_polarity;
                self.bar_light_polarity += dp * k;
                self.bar_global_rgb = g;
                if dp.abs() > 0.008 {
                    anim_dirty = true;
                }
                (g, self.bar_light_polarity.clamp(0.0, 1.0))
            } else {
                ((18.0, 20.0, 28.0), 0.0)
            };

            // When island_mode is ON, render one cohesive glass capsule per group ("res", "ctrl")
            // with subtle vertical dividers between adjacent sub-items.
            let mut drawn_groups: Vec<(&'static str, f32, f32)> = Vec::new();
            let draw_glass_capsule = |rect: D2D_RECT_F, hov_t: f32, px: f32, pw: f32| {
                if immersive && !strip_ref.is_empty() {
                    let n = strip_ref.len() as f32;
                    let i0 = ((px * scale_x / self.screen_w as f32) * n).floor().clamp(0.0, n - 1.0) as usize;
                    let i1 = (((px + pw) * scale_x / self.screen_w as f32) * n).ceil().clamp(0.0, n) as usize;
                    let (mut sr, mut sg, mut sb, mut cnt) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
                    for s in &strip_ref[i0..i1.max(i0 + 1).min(strip_ref.len())] {
                        sr += s.0;
                        sg += s.1;
                        sb += s.2;
                        cnt += 1.0;
                    }
                    let loc = if cnt > 0.0 { (sr / cnt, sg / cnt, sb / cnt) } else { global_rgb };
                    let er = loc.0 * 0.55 + global_rgb.0 * 0.45;
                    let eg = loc.1 * 0.55 + global_rgb.1 * 0.45;
                    let eb = loc.2 * 0.55 + global_rgb.2 * 0.45;
                    let p = global_pol;
                    let lerp = |a: f32, b: f32| a + (b - a) * p;
                    let fr = lerp(er * 0.58 + 14.0 * 0.42, er * 0.64 + 255.0 * 0.36).round().clamp(0.0, 255.0) as u8;
                    let fg = lerp(eg * 0.58 + 16.0 * 0.42, eg * 0.64 + 255.0 * 0.36).round().clamp(0.0, 255.0) as u8;
                    let fb = lerp(eb * 0.58 + 24.0 * 0.42, eb * 0.64 + 255.0 * 0.36).round().clamp(0.0, 255.0) as u8;
                    let fill_a = lerp(0.66, 0.64) + 0.14 * hov_t;
                    let rim_a = lerp(0.18 + 0.10 * hov_t, 0.72);
                    let rim_w = lerp(0.9, 1.0);
                    let sheen_a = lerp(0.14, 0.42);
                    draw_rounded_box(rt, rect, r, rgba(fr, fg, fb, fill_a.min(0.88)), Some((rgba(255, 255, 255, rim_a), rim_w)));
                    let sheen_r = D2D_RECT_F {
                        left: rect.left + r * 0.55,
                        top: rect.top + 1.2,
                        right: rect.right - r * 0.55,
                        bottom: rect.top + 2.3,
                    };
                    if sheen_r.right > sheen_r.left {
                        draw_rounded_box(rt, sheen_r, 0.55, rgba(255, 255, 255, sheen_a), None);
                    }
                } else {
                    let a = alpha + ((alpha + 0.20).min(0.94) - alpha) * hov_t;
                    draw_rounded_box(rt, rect, r, rgba(18, 20, 28, a), None);
                }
            };

            if island_active {
                // Sort by current X position and group ONLY contiguous same-group neighbors
                // so dragging one island between items of another never creates an overlapping box.
                let mut sorted: Vec<(&str, f32, f32)> = draw_list
                    .iter()
                    .map(|(id, px, pw, _)| (id.as_str(), *px, *px + *pw))
                    .collect();
                sorted.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));

                let mut prev_grp: Option<&'static str> = None;
                let mut prev_right: f32 = -1000.0;
                for (id, left, right) in sorted {
                    if let Some(grp) = island_group(id) {
                        if Some(grp) == prev_grp && (left - prev_right).abs() < 6.0 {
                            if let Some(last) = drawn_groups.last_mut() {
                                last.2 = last.2.max(right);
                                prev_right = last.2;
                                continue;
                            }
                        }
                        drawn_groups.push((grp, left, right));
                        prev_grp = Some(grp);
                        prev_right = right;
                    } else {
                        prev_grp = None;
                        prev_right = -1000.0;
                    }
                }
                for &(_, gl, gr) in &drawn_groups {
                    draw_glass_capsule(D2D_RECT_F { left: gl, top, right: gr, bottom }, 0.0, gl, gr - gl);
                }
            }

            for (id, px, pw, hov_t) in &draw_list {
                let rect = D2D_RECT_F { left: *px, top, right: *px + *pw, bottom };
                new_pill_rects.push((id.clone(), rect));
                let in_island = island_active && island_group(id).is_some();

                // Compute per-pill frosted glass fill (65% local + 35% global for smooth harmony)
                let (fg_col, fg_dim, fg_pow, pill_hov_bg, pill_act_bg, pill_act_bd) = if immersive && !strip_ref.is_empty() {
                    let n = strip_ref.len() as f32;
                    let i0 = ((*px * scale_x / self.screen_w as f32) * n).floor().clamp(0.0, n - 1.0) as usize;
                    let i1 = (((*px + *pw) * scale_x / self.screen_w as f32) * n).ceil().clamp(0.0, n) as usize;
                    let (mut sr, mut sg, mut sb, mut cnt) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
                    for s in &strip_ref[i0..i1.max(i0 + 1).min(strip_ref.len())] {
                        sr += s.0;
                        sg += s.1;
                        sb += s.2;
                        cnt += 1.0;
                    }
                    let loc = if cnt > 0.0 {
                        (sr / cnt, sg / cnt, sb / cnt)
                    } else {
                        global_rgb
                    };
                    // Blend local hue with global average to eliminate harsh jumps between neighbors
                    let tgt = (
                        loc.0 * 0.55 + global_rgb.0 * 0.45,
                        loc.1 * 0.55 + global_rgb.1 * 0.45,
                        loc.2 * 0.55 + global_rgb.2 * 0.45,
                    );
                    let entry = self.pill_tints.entry(id.clone()).or_insert_with(|| {
                        (tgt.0, tgt.1, tgt.2, global_pol)
                    });
                    let k = 1.0 - (-dt * 14.0).exp();
                    let dr = tgt.0 - entry.0;
                    let dg = tgt.1 - entry.1;
                    let db = tgt.2 - entry.2;
                    entry.0 += dr * k;
                    entry.1 += dg * k;
                    entry.2 += db * k;
                    entry.3 = global_pol;
                    if dr.abs() > 0.6 || dg.abs() > 0.6 || db.abs() > 0.6 {
                        anim_dirty = true;
                    }
                    let (er, eg, eb, p) = (entry.0, entry.1, entry.2, entry.3);
                    let lerp = |a: f32, b: f32| a + (b - a) * p;

                    if !in_island {
                        // Smoothly cross-fade between deep smoked glass (p=0) and light frosted quartz (p=1)
                        let base_r = lerp(er * 0.58 + 14.0 * 0.42, er * 0.64 + 255.0 * 0.36);
                        let base_g = lerp(eg * 0.58 + 16.0 * 0.42, eg * 0.64 + 255.0 * 0.36);
                        let base_b = lerp(eb * 0.58 + 24.0 * 0.42, eb * 0.64 + 255.0 * 0.36);
                        let fr = base_r.round().clamp(0.0, 255.0) as u8;
                        let fg = base_g.round().clamp(0.0, 255.0) as u8;
                        let fb = base_b.round().clamp(0.0, 255.0) as u8;
                        let fill_a = lerp(0.66, 0.64) + 0.16 * *hov_t;
                        let rim_a = lerp(0.18 + 0.10 * *hov_t, 0.72);
                        let rim_w = lerp(0.9, 1.0);
                        let sheen_a = lerp(0.14, 0.42);
                        draw_rounded_box(
                            rt,
                            rect,
                            r,
                            rgba(fr, fg, fb, fill_a.min(0.88)),
                            Some((rgba(255, 255, 255, rim_a), rim_w)),
                        );
                        let sheen_r = D2D_RECT_F {
                            left: rect.left + r * 0.55,
                            top: rect.top + 1.2,
                            right: rect.right - r * 0.55,
                            bottom: rect.top + 2.3,
                        };
                        if sheen_r.right > sheen_r.left {
                            draw_rounded_box(rt, sheen_r, 0.55, rgba(255, 255, 255, sheen_a), None);
                        }
                    } else if *hov_t > 0.01 {
                        let hc = lerp(255.0, 0.0).round() as u8;
                        let ha = lerp(0.16, 0.08) * *hov_t;
                        draw_rounded_box(
                            rt,
                            D2D_RECT_F { left: rect.left + 2.0, top: rect.top + 3.0, right: rect.right - 2.0, bottom: rect.bottom - 3.0 },
                            (r - 3.0).max(4.0),
                            rgba(hc, hc, hc, ha),
                            None,
                        );
                    }
                    let fg_r = lerp(245.0, 22.0).round() as u8;
                    let fg_g = lerp(247.0, 24.0).round() as u8;
                    let fg_b = lerp(252.0, 34.0).round() as u8;
                    let fd_r = lerp(245.0, 32.0).round() as u8;
                    let fd_g = lerp(247.0, 36.0).round() as u8;
                    let fd_b = lerp(252.0, 48.0).round() as u8;
                    let fp_r = lerp(255.0, 210.0).round() as u8;
                    let fp_g = lerp(154.0, 48.0).round() as u8;
                    let fp_b = lerp(162.0, 68.0).round() as u8;
                    let hv_c = lerp(255.0, 0.0).round() as u8;
                    let hv_a = lerp(0.15, 0.08);
                    (
                        rgba(fg_r, fg_g, fg_b, 0.96),
                        rgba(fd_r, fd_g, fd_b, lerp(0.82, 0.76)),
                        rgba(fp_r, fp_g, fp_b, 0.96),
                        rgba(hv_c, hv_c, hv_c, hv_a),
                        rgba(255, 255, 255, lerp(0.24, 0.55)),
                        rgba(255, 255, 255, lerp(0.42, 0.85)),
                    )
                } else {
                    if !in_island {
                        let a = alpha + ((alpha + 0.20).min(0.94) - alpha) * *hov_t;
                        draw_rounded_box(rt, rect, r, rgba(18, 20, 28, a), None);
                    } else if *hov_t > 0.01 {
                        draw_rounded_box(
                            rt,
                            D2D_RECT_F { left: rect.left + 2.0, top: rect.top + 3.0, right: rect.right - 2.0, bottom: rect.bottom - 3.0 },
                            (r - 3.0).max(4.0),
                            rgba(255, 255, 255, 0.14 * *hov_t),
                            None,
                        );
                    }
                    (
                        rgba(245, 247, 250, 0.96),
                        rgba(245, 247, 250, 0.85),
                        rgba(255, 154, 162, 0.98),
                        rgba(255, 255, 255, 0.14),
                        rgba(255, 255, 255, 0.24),
                        rgba(255, 255, 255, 0.42),
                    )
                };

                // Subtle vertical divider on left edge of non-first sub-items inside an island run
                if in_island {
                    if let Some(grp) = island_group(id) {
                        if let Some(&(_, gl, _)) = drawn_groups
                            .iter()
                            .find(|&&(g, gl, gr)| g == grp && rect.left >= gl - 2.0 && rect.right <= gr + 2.0)
                        {
                            if rect.left > gl + 2.0 {
                                let div_c = if global_pol > 0.5 { rgba(0, 0, 0, 0.12) } else { rgba(255, 255, 255, 0.14) };
                                draw_rounded_box(
                                    rt,
                                    D2D_RECT_F { left: rect.left, top: top + 9.0, right: rect.left + 1.0, bottom: bottom - 9.0 },
                                    0.5,
                                    div_c,
                                    None,
                                );
                            }
                        }
                    }
                }

                match id.as_str() {
                    "quick_launch" => {
                        draw_text(rt, "\u{f002}", &fmt_icon, rect, fg_col);
                        new_hits.push(BarHit { rect, id: "quick_launch".into(), tooltip: String::new() });
                    }
                    "taskbar" => {
                        for (i, app) in self.apps.iter().take(tb_shown).enumerate() {
                            let ax = rect.left + 4.0 + i as f32 * 30.0;
                            let ar = D2D_RECT_F { left: ax, top: top + 3.0, right: ax + 26.0, bottom: bottom - 3.0 };
                            if app.is_foreground {
                                draw_rounded_box(rt, ar, 7.0, pill_act_bg, Some((pill_act_bd, 1.0)));
                            } else if rect_contains(ar, hx, hy) {
                                draw_rounded_box(rt, ar, 7.0, pill_hov_bg, None);
                            }
                            if let Some(ref icon) = app.icon {
                                let ix = ar.left + 4.0;
                                let iy = (ar.top + ar.bottom) * 0.5 - 9.0;
                                draw_bgra_image(
                                    rt,
                                    icon,
                                    D2D_RECT_F { left: ix, top: iy, right: ix + 18.0, bottom: iy + 18.0 },
                                );
                            } else {
                                draw_text(rt, &app.short_label, &fmt_ui, ar, if app.is_minimized { fg_dim } else { fg_col });
                            }
                            new_hits.push(BarHit { rect: ar, id: format!("app:{}", app.hwnd), tooltip: String::new() });
                        }
                    }
                    "clock" => {
                        draw_text(
                            rt,
                            &clock_str,
                            &fmt_mono,
                            D2D_RECT_F { left: rect.left + 8.0, top, right: rect.right - 8.0 - clock_extra, bottom },
                            fg_col,
                        );
                        if !today_rems.is_empty() {
                            draw_circle(rt, rect.right - 12.0, (top + bottom) * 0.5, 3.5, rgba(255, 110, 125, 1.0));
                        }
                        let tip = if today_rems.is_empty() {
                            String::new()
                        } else {
                            let lines: Vec<String> = today_rems
                                .iter()
                                .take(4)
                                .map(|r| if r.time.is_empty() { format!("• {}", r.text) } else { format!("• {} {}", r.time, r.text) })
                                .collect();
                            format!("今日备忘（{}）：\n{}", today_rems.len(), lines.join("\n"))
                        };
                        new_hits.push(BarHit { rect, id: "clock".into(), tooltip: tip });
                    }
                    "power" => {
                        draw_text(rt, "\u{f011}", &fmt_icon, rect, fg_pow);
                        new_hits.push(BarHit { rect, id: "power".into(), tooltip: String::new() });
                    }
                    "control_center" => {
                        draw_text(rt, "\u{f1de}", &fmt_icon, rect, fg_col);
                        new_hits.push(BarHit { rect, id: "control_center".into(), tooltip: String::new() });
                    }
                    "notifications" => {
                        draw_text(rt, "\u{f0f3}", &fmt_icon, rect, fg_col);
                        new_hits.push(BarHit { rect, id: "notifications".into(), tooltip: String::new() });
                    }
                    "systray" => {
                        tray_rect_out = Some(rect);
                        let toggle_r = D2D_RECT_F { left: rect.left + 2.0, top, right: rect.left + 26.0, bottom };
                        draw_text(
                            rt,
                            if self.tray_expanded { "\u{f105}" } else { "\u{f104}" },
                            &fmt_icon,
                            toggle_r,
                            fg_dim,
                        );
                        new_hits.push(BarHit { rect: toggle_r, id: "systray_toggle".into(), tooltip: String::new() });
                        for (i, t) in visible_tray.iter().enumerate() {
                            let ix = rect.left + tray_draw_xs[i];
                            if ix + 20.0 > rect.right {
                                continue;
                            }
                            let ir = D2D_RECT_F { left: ix, top: top + 3.0, right: ix + 22.0, bottom: bottom - 3.0 };
                            if rect_contains(ir, hx, hy) {
                                draw_rounded_box(rt, ir, 6.0, pill_hov_bg, None);
                            }
                            if let Some(ref icon) = t.icon {
                                let cy = (top + bottom) * 0.5;
                                draw_bgra_image(
                                    rt,
                                    icon,
                                    D2D_RECT_F { left: ix + 3.0, top: cy - 8.0, right: ix + 19.0, bottom: cy + 8.0 },
                                );
                            } else {
                                let tag: String = t.name.chars().take(1).collect();
                                draw_text(rt, &tag, &fmt_ui, ir, fg_col);
                            }
                            new_hits.push(BarHit {
                                rect: ir,
                                id: format!("tray_app:{}", t.key),
                                tooltip: format!("{}（Alt+左键固定/取消）", t.name),
                            });
                        }
                    }
                    "volume" => {
                        draw_text(rt, &vol_str, &fmt_mono, rect, fg_col);
                        new_hits.push(BarHit { rect, id: "volume".into(), tooltip: String::new() });
                    }
                    "language" => {
                        draw_text(rt, self.ime, &fmt_ui, rect, fg_col);
                        new_hits.push(BarHit { rect, id: "language".into(), tooltip: String::new() });
                    }
                    "memory" => {
                        draw_text(rt, &mem_str, &fmt_mono, rect, fg_col);
                        new_hits.push(BarHit { rect, id: "memory".into(), tooltip: String::new() });
                    }
                    "cpu" => {
                        draw_text(rt, &cpu_str, &fmt_mono, rect, fg_col);
                        new_hits.push(BarHit { rect, id: "cpu".into(), tooltip: String::new() });
                    }
                    "media" => {
                        if let Some(ref cov) = ms.cover {
                            let cy = (top + bottom) * 0.5;
                            draw_bgra_image(
                                rt,
                                cov,
                                D2D_RECT_F {
                                    left: rect.left + 7.0,
                                    top: cy - 11.0,
                                    right: rect.left + 29.0,
                                    bottom: cy + 11.0,
                                },
                            );
                        }
                        let title_r = D2D_RECT_F { left: rect.left + 10.0 + media_cover_extra, top, right: rect.right - 68.0, bottom };
                        draw_text(rt, &title_short, &fmt_ui, title_r, fg_col);
                        let media_hit_r = D2D_RECT_F { left: rect.left, top, right: rect.right - 68.0, bottom };
                        new_hits.push(BarHit { rect: media_hit_r, id: "media".into(), tooltip: String::new() });

                        let p_r = D2D_RECT_F { left: rect.right - 66.0, top, right: rect.right - 46.0, bottom };
                        let t_r = D2D_RECT_F { left: rect.right - 46.0, top, right: rect.right - 26.0, bottom };
                        let n_r = D2D_RECT_F { left: rect.right - 26.0, top, right: rect.right - 6.0, bottom };
                        draw_text(rt, "\u{f048}", &fmt_icon, p_r, fg_dim);
                        draw_text(rt, if ms.is_playing { "\u{f04c}" } else { "\u{f04b}" }, &fmt_icon, t_r, fg_col);
                        draw_text(rt, "\u{f051}", &fmt_icon, n_r, fg_dim);
                        new_hits.push(BarHit { rect: p_r, id: "media_prev".into(), tooltip: String::new() });
                        new_hits.push(BarHit { rect: t_r, id: "media_play".into(), tooltip: String::new() });
                        new_hits.push(BarHit { rect: n_r, id: "media_next".into(), tooltip: String::new() });
                    }
                    _ => {}
                }
            }
        });

        self.pill_rects = new_pill_rects;
        self.pill_target_rects = new_target_rects;
        self.tray_pill_rect = tray_rect_out;
        self.hits = new_hits;
        anim_dirty
    }

    fn dock_foreground_obstructs(&self) -> bool {
        unsafe {
            let fg = GetForegroundWindow();
            if fg.0.is_null() || fg == self.hwnd || fg == self.dock_hwnd || fg == self.popups.hwnd {
                return false;
            }
            let mut cls = [0u16; 64];
            let n = GetClassNameW(fg, &mut cls);
            if n > 0 {
                let name = String::from_utf16_lossy(&cls[..n as usize]);
                if matches!(name.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd") {
                    return false;
                }
            }
            if IsZoomed(fg).as_bool() {
                return true;
            }
            let mut rc = windows::Win32::Foundation::RECT::default();
            if GetWindowRect(fg, &mut rc).is_ok() {
                let dock_zone_top = self.screen_h - self.d2d.px(88);
                return rc.bottom > dock_zone_top && rc.top < self.screen_h;
            }
            false
        }
    }

    fn check_bar_fullscreen_hide(&mut self) {
        let mut hide = false;
        unsafe {
            if let Ok(state) = windows::Win32::UI::Shell::SHQueryUserNotificationState() {
                if state == windows::Win32::UI::Shell::QUNS_RUNNING_D3D_FULL_SCREEN {
                    hide = true;
                }
            }
            let fg = GetForegroundWindow();
            if !hide
                && !fg.0.is_null()
                && fg != self.hwnd
                && fg != self.dock_hwnd
                && fg != self.popups.hwnd
            {
                let mut cls = [0u16; 64];
                let clen = windows::Win32::UI::WindowsAndMessaging::GetClassNameW(fg, &mut cls);
                let cname = String::from_utf16_lossy(&cls[..clen as usize]);
                if cname != "Progman" && cname != "WorkerW" && cname != "Shell_TrayWnd" {
                    let style = windows::Win32::UI::WindowsAndMessaging::GetWindowLongW(
                        fg,
                        windows::Win32::UI::WindowsAndMessaging::GWL_STYLE,
                    ) as u32;
                    let has_caption_or_frame = (style
                        & windows::Win32::UI::WindowsAndMessaging::WS_CAPTION.0)
                        == windows::Win32::UI::WindowsAndMessaging::WS_CAPTION.0
                        || (style & windows::Win32::UI::WindowsAndMessaging::WS_THICKFRAME.0) != 0;
                    let is_normal_maximized = IsZoomed(fg).as_bool() && has_caption_or_frame;
                    let mut fr = windows::Win32::Foundation::RECT::default();
                    if !is_normal_maximized && GetWindowRect(fg, &mut fr).is_ok() {
                        let cur_w = GetSystemMetrics(SM_CXSCREEN).max(1);
                        let cur_h = GetSystemMetrics(SM_CYSCREEN).max(1);
                        let bar_bottom_px = self.d2d.px(self.cfg.bar_height + self.cfg.bar_padding_top);
                        let covers_width = fr.left <= 2 && fr.right >= cur_w - 2;
                        let covers_bottom = fr.bottom >= cur_h - 2;
                        let is_true_fs = covers_width && fr.top <= 2 && covers_bottom;
                        // Also detect unmaximized fullscreen screenshot overlays (e.g. QQ / WeChat)
                        // that align their top edge to `rcWork.top` instead of `y = 0`.
                        let is_overlay_fs = covers_width
                            && covers_bottom
                            && !IsZoomed(fg).as_bool()
                            && fr.top >= 0
                            && fr.top <= bar_bottom_px + 6;
                        if is_true_fs || is_overlay_fs {
                            hide = true;
                        }
                    }
                }
            }
        }
        let target = if hide { 1.0 } else { 0.0 };
        if hide != self.bar_hidden_for_fs || (self.bar_hide_spring.target - target).abs() > 0.01 {
            self.bar_hidden_for_fs = hide;
            self.bar_hide_spring.set_target(target);
            self.bar_anim_needed = true;
            self.ensure_anim();
        }
    }

    fn update_glass_strip(&mut self) {
        if !self.cfg.immersive_bar || self.bar_hidden_for_fs {
            return;
        }
        let bar_bottom_px = self.d2d.px(self.cfg.bar_height + self.cfg.bar_padding_top + 2);
        let sample_y = (bar_bottom_px + 4).clamp(0, (self.screen_h - 16).max(0));
        let strip = sample_blurred_strip(self.screen_w, sample_y);
        if strip.is_empty() {
            return;
        }
        let mut changed = self.glass_strip.len() != strip.len();
        if !changed {
            for (cur, tgt) in self.glass_strip.iter().zip(strip.iter()) {
                if (cur.0 - tgt.0).abs() > 2.0
                    || (cur.1 - tgt.1).abs() > 2.0
                    || (cur.2 - tgt.2).abs() > 2.0
                {
                    changed = true;
                    break;
                }
            }
        }
        if changed {
            self.glass_strip = strip;
            self.bar_anim_needed = true;
            self.dock_anim_needed = true;
            self.ensure_anim();
        }
    }

    fn check_dock_auto_hide(&mut self) {
        if !self.cfg.dock_mode || !self.cfg.modules.taskbar || self.apps.is_empty() {
            return;
        }
        if self.bar_hidden_for_fs {
            self.dock_tracking = false;
            self.dock_hover_x = -1.0;
            self.dock_hover_y = -1.0;
            self.dock_leave_at = None;
            if self.dock_revealed
                || (self.dock_hide_spring.target - 1.0).abs() > 0.01
                || self.dock_hide_spring.value < 0.99
            {
                self.dock_revealed = false;
                self.dock_hide_spring.snap(1.0);
                self.dock_anim_needed = false;
                self.dock_hits.clear();
                unsafe {
                    let _ = ShowWindow(self.dock_hwnd, SW_HIDE);
                }
            }
            return;
        }
        let obstructed = self.dock_foreground_obstructs();
        let mut pt = POINT::default();
        let at_bottom_edge = unsafe {
            GetCursorPos(&mut pt).is_ok() && pt.y >= self.screen_h - 6
        };
        let hovering = self.dock_tracking;
        let grace_active = self
            .dock_leave_at
            .map(|t| t.elapsed() < Duration::from_millis(260))
            .unwrap_or(false);

        let should_show = if !obstructed {
            true
        } else {
            at_bottom_edge || hovering || grace_active
        };

        let target = if should_show { 0.0 } else { 1.0 };
        if (self.dock_hide_spring.target - target).abs() > 0.01 {
            self.dock_revealed = should_show;
            self.dock_hide_spring.set_target(target);
            self.dock_anim_needed = true;
            self.ensure_anim();
        }
    }

    /// Render the floating macOS-style bottom smoked-glass Dock when `cfg.dock_mode` is enabled.
    fn render_dock(&mut self, dt: f32) -> bool {
        if !self.cfg.dock_mode
            || !self.cfg.modules.taskbar
            || self.apps.is_empty()
            || self.bar_hidden_for_fs
        {
            unsafe {
                let _ = ShowWindow(self.dock_hwnd, SW_HIDE);
            }
            self.dock_hits.clear();
            return false;
        }

        let mut anim_dirty = self.dock_hide_spring.step(dt, 0.004);
        let hide_p = self.dock_hide_spring.value.clamp(0.0, 1.0);
        if hide_p >= 0.99 {
            unsafe {
                let _ = ShowWindow(self.dock_hwnd, SW_HIDE);
            }
            self.dock_hits.clear();
            return anim_dirty;
        }

        let shown = self.apps.len().min(16);
        let base_slot = 54.0f32;
        let pad_x = 14.0f32;
        let dock_w_dip = pad_x * 2.0 + shown as f32 * base_slot;
        let dock_h_dip = 100.0f32;
        let pill_top = 36.0f32;
        let pill_bot = 96.0f32;

        let dock_w_phys = self.d2d.px(dock_w_dip.ceil() as i32);
        let dock_h_phys = self.d2d.px(dock_h_dip.ceil() as i32);
        let x = (self.screen_w - dock_w_phys) / 2;
        let rest_y = self.screen_h - dock_h_phys - self.d2d.px(8);
        let slide_off = (hide_p * (dock_h_phys + self.d2d.px(16)) as f32).round() as i32;
        let y = rest_y + slide_off;

        unsafe {
            let _ = ShowWindow(self.dock_hwnd, SW_SHOWNOACTIVATE);
        }

        let mut scales = Vec::with_capacity(shown);
        let hx = self.dock_hover_x;
        let hy = self.dock_hover_y;
        let hovering_dock = hx >= 0.0 && hy >= 0.0 && hx <= dock_w_dip && hy <= dock_h_dip;

        let nearest_idx = if hovering_dock {
            let raw = ((hx - pad_x) / base_slot).floor() as isize;
            Some(raw.clamp(0, shown.saturating_sub(1) as isize) as usize)
        } else {
            None
        };
        for (i, app) in self.apps.iter().take(shown).enumerate() {
            let center_x = pad_x + i as f32 * base_slot + base_slot * 0.5;
            let target_scale = if let Some(ni) = nearest_idx {
                let dist = (hx - center_x).abs();
                let sigma = 24.0f32;
                let bell = (-(dist * dist) / (2.0 * sigma * sigma)).exp();
                let slot_weight = if i == ni {
                    1.0
                } else if (i as isize - ni as isize).abs() == 1 {
                    0.50
                } else {
                    0.20
                };
                1.0 + 0.30 * bell * slot_weight
            } else {
                1.0
            };
            let sp = self
                .dock_scales
                .entry(app.hwnd)
                .or_insert_with(|| Spring::new(1.0, 960.0, 0.90));
            sp.set_target(target_scale);
            if sp.step(dt, 0.004) {
                anim_dirty = true;
            }
            scales.push(sp.value.clamp(0.95, 1.34));
        }

        let alpha = self.cfg.pill_alpha;
        let master_alpha = ((1.0 - hide_p * 0.35) * 255.0).round().clamp(1.0, 255.0) as u8;
        let fmt_ui = self.d2d.make_format("Microsoft YaHei UI", 16.0, FontWeight::Medium, TextAlign::Center, false);
        let mut new_hits = Vec::with_capacity(shown);

        self.d2d.render_layered_alpha(self.dock_hwnd, x, y, dock_w_phys, dock_h_phys, master_alpha, |rt| {
            // Adaptive frosted macOS-style rounded glass shelf synced with the top bar theme
            let p_pol = if self.cfg.immersive_bar {
                self.bar_light_polarity.clamp(0.0, 1.0)
            } else {
                0.0
            };
            let lerp_d = |a: f32, b: f32| a + (b - a) * p_pol;
            let (er, eg, eb) = self.bar_global_rgb;
            let (shelf_bg, shelf_rim, sheen_a) = if self.cfg.immersive_bar {
                let dr = er * 0.52 + 16.0 * 0.48;
                let dg = eg * 0.52 + 18.0 * 0.48;
                let db = eb * 0.52 + 26.0 * 0.48;
                let lr = er * 0.58 + 255.0 * 0.42;
                let lg = eg * 0.58 + 255.0 * 0.42;
                let lb = eb * 0.58 + 255.0 * 0.42;
                (
                    rgba(
                        lerp_d(dr, lr).round().clamp(0.0, 255.0) as u8,
                        lerp_d(dg, lg).round().clamp(0.0, 255.0) as u8,
                        lerp_d(db, lb).round().clamp(0.0, 255.0) as u8,
                        lerp_d((alpha + 0.14).min(0.84), 0.64),
                    ),
                    rgba(255, 255, 255, lerp_d(0.18, 0.72)),
                    lerp_d(0.14, 0.42),
                )
            } else {
                (
                    rgba(22, 24, 34, (alpha + 0.14).min(0.84)),
                    rgba(255, 255, 255, 0.14),
                    0.0,
                )
            };
            let shelf_r = D2D_RECT_F { left: 1.0, top: pill_top, right: dock_w_dip - 1.0, bottom: pill_bot };
            draw_rounded_box(rt, shelf_r, 18.0, shelf_bg, Some((shelf_rim, 1.0)));
            if sheen_a > 0.01 {
                let sheen_r = D2D_RECT_F {
                    left: shelf_r.left + 12.0,
                    top: shelf_r.top + 1.2,
                    right: shelf_r.right - 12.0,
                    bottom: shelf_r.top + 2.4,
                };
                if sheen_r.right > sheen_r.left {
                    draw_rounded_box(rt, sheen_r, 0.6, rgba(255, 255, 255, sheen_a), None);
                }
            }

            for (i, app) in self.apps.iter().take(shown).enumerate() {
                let s = scales[i];
                let slot_left = pad_x + i as f32 * base_slot;
                let center_x = slot_left + base_slot * 0.5;
                let icon_sz = 40.0 * s;
                // Anchor icon near bottom of pill so magnification rises gracefully above the shelf
                let icon_bot = pill_bot - 11.0 - (s - 1.0) * 14.0;
                let ir = D2D_RECT_F {
                    left: center_x - icon_sz * 0.5,
                    top: icon_bot - icon_sz,
                    right: center_x + icon_sz * 0.5,
                    bottom: icon_bot,
                };
                let hit_r = D2D_RECT_F {
                    left: slot_left,
                    top: 0.0,
                    right: slot_left + base_slot,
                    bottom: dock_h_dip,
                };

                if let Some(ref icon) = app.icon {
                    draw_bgra_image(rt, icon, ir);
                } else {
                    draw_rounded_box(rt, ir, 10.0, rgba(255, 255, 255, 0.16), None);
                    draw_text(
                        rt,
                        &app.short_label,
                        &fmt_ui,
                        ir,
                        if app.is_minimized { rgba(245, 247, 250, 0.55) } else { rgba(245, 247, 250, 0.96) },
                    );
                }

                // Classic macOS indicator dot centered neatly beneath each running app
                let dot_r = if app.is_foreground { 2.6 } else { 1.8 };
                let dc = lerp_d(245.0, 24.0).round() as u8;
                let dot_col = if app.is_foreground {
                    rgba(dc, dc, dc, 0.96)
                } else if app.is_minimized {
                    rgba(dc, dc, dc, 0.35)
                } else {
                    rgba(dc, dc, dc, 0.65)
                };
                draw_circle(rt, center_x, pill_bot - 5.5, dot_r, dot_col);

                new_hits.push(BarHit {
                    rect: hit_r,
                    id: format!("app:{}", app.hwnd),
                    tooltip: String::new(),
                });
            }
        });

        self.dock_hits = new_hits;
        anim_dirty
    }
}

/// Sample a horizontal desktop strip just below the top bar, downscale to 64 buckets,
/// apply 3-pass Gaussian-like blur + saturation boost (1.75x) for crisp per-pill liquid glass.
fn sample_blurred_strip(screen_w: i32, sample_y: i32) -> Vec<(f32, f32, f32)> {
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
        ReleaseDC, SelectObject, SetStretchBltMode, StretchBlt, BITMAPINFO, BITMAPINFOHEADER,
        BI_RGB, DIB_RGB_COLORS, HALFTONE, SRCCOPY,
    };
    const W: usize = 64;
    const H: usize = 4;
    let mut raw = vec![0u8; W * H * 4];
    unsafe {
        let src_dc = GetDC(HWND::default());
        if src_dc.0.is_null() {
            return Vec::new();
        }
        let mem_dc = CreateCompatibleDC(src_dc);
        let bmp = CreateCompatibleBitmap(src_dc, W as i32, H as i32);
        let old = SelectObject(mem_dc, bmp);
        let _ = SetStretchBltMode(mem_dc, HALFTONE);
        let _ = StretchBlt(
            mem_dc,
            0,
            0,
            W as i32,
            H as i32,
            src_dc,
            0,
            sample_y,
            screen_w.max(1),
            16,
            SRCCOPY,
        );
        let mut bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: W as i32,
                biHeight: -(H as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let _ = GetDIBits(
            mem_dc,
            bmp,
            0,
            H as u32,
            Some(raw.as_mut_ptr() as *mut _),
            &mut bi,
            DIB_RGB_COLORS,
        );
        let _ = SelectObject(mem_dc, old);
        let _ = DeleteObject(bmp);
        let _ = DeleteDC(mem_dc);
        let _ = ReleaseDC(HWND::default(), src_dc);
    }

    let mut row = vec![(0.0f32, 0.0f32, 0.0f32); W];
    for x in 0..W {
        let (mut sr, mut sg, mut sb) = (0.0f32, 0.0f32, 0.0f32);
        for y in 0..H {
            let idx = (y * W + x) * 4;
            sb += raw[idx] as f32;
            sg += raw[idx + 1] as f32;
            sr += raw[idx + 2] as f32;
        }
        row[x] = (sr / H as f32, sg / H as f32, sb / H as f32);
    }

    // 8-pass wide separable horizontal box blur (silky smooth across adjacent capsules)
    for _ in 0..8 {
        let mut next = row.clone();
        for x in 0..W {
            let l = row[x.saturating_sub(1)];
            let c = row[x];
            let r = row[(x + 1).min(W - 1)];
            next[x] = (
                (l.0 + c.0 * 2.0 + r.0) * 0.25,
                (l.1 + c.1 * 2.0 + r.1) * 0.25,
                (l.2 + c.2 * 2.0 + r.2) * 0.25,
            );
        }
        row = next;
    }

    // Saturation boost (1.75x) so pastel/colorful wallpapers glow like frosted quartz
    for px in &mut row {
        let lum = 0.299 * px.0 + 0.587 * px.1 + 0.114 * px.2;
        let sat = 1.75;
        px.0 = (lum + (px.0 - lum) * sat).clamp(0.0, 255.0);
        px.1 = (lum + (px.1 - lum) * sat).clamp(0.0, 255.0);
        px.2 = (lum + (px.2 - lum) * sat).clamp(0.0, 255.0);
    }
    row
}

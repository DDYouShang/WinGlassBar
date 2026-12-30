use chrono::{Datelike, Local, NaiveDate};
use std::cell::RefCell;
use std::collections::HashMap;
use std::time::{Duration, Instant};
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::Ime::{
    ImmGetContext, ImmReleaseContext, ImmSetCandidateWindow, ImmSetCompositionWindow,
    CANDIDATEFORM, CFS_CANDIDATEPOS, CFS_POINT, COMPOSITIONFORM,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    VK_BACK, VK_DOWN, VK_ESCAPE, VK_RETURN, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, LoadCursorW, RegisterClassW, SetCursor,
    SetForegroundWindow, ShowWindow, CS_HREDRAW, CS_VREDRAW, IDC_ARROW, IDC_HAND, IDC_IBEAM,
    SW_HIDE, SW_SHOW, SW_SHOWNOACTIVATE, WM_CHAR, WM_IME_COMPOSITION, WM_IME_STARTCOMPOSITION,
    WM_KEYDOWN, WM_KILLFOCUS, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_RBUTTONDOWN, WM_SETCURSOR, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

use crate::anim::Spring;
use crate::config::AppConfig;
use crate::control_center::{self, ControlCenterService};
use crate::d2d::{
    draw_bgra_image, draw_circle, draw_rounded_box, draw_text, draw_toggle_switch_t, rect_contains,
    rgba, D2DContext, FontWeight, TextAlign,
};
use crate::launcher::{
    filter_apps_for_tab, get_app_icon_cached, has_frequent, has_pinned, hide_app, is_pinned,
    launch_app, launch_app_admin, open_app_location, open_uninstall_apps, preload_app_icons_async,
    remove_from_frequent, toggle_pin, AppEntry, LauncherTab,
};
use crate::media::MediaService;
use crate::notifications::{NotifItem, NotificationService};
use crate::reminders;
use crate::system_info::{self, AudioDeviceItem};
use crate::tray::{self, TrayAppItem};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CcPage {
    Main,
    Network,
    Bluetooth,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PopupKind {
    None,
    QuickLaunch,
    Calendar,
    Volume,
    Notifications,
    Media,
    Power,
    ControlCenter,
    ContextMenu,
    Settings,
    ConfirmUninstall,
    AddReminder(String), // YYYY-MM-DD
}

#[derive(Debug, Clone)]
pub enum PopupAction {
    None,
    ConfigChanged,
    DockModeChanged,
    ExitApp,
    ReloadConfig,
}

#[derive(Clone)]
struct HitZone {
    rect: D2D_RECT_F,
    tag: String,
}

pub struct ActiveToast {
    pub item: NotifItem,
    pub hwnd: HWND,
    pub created: Instant,
    pub dismissing: bool,
    pub slide_spring: Spring,
    pub y_spring: Spring,
    pub has_y: bool,
    pub width: i32,
    pub height: i32,
}

pub struct PopupManager {
    pub kind: PopupKind,
    pub hwnd: HWND,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub dpi_scale: f32,
    pub hover_x: f32,
    pub hover_y: f32,
    hits: Vec<HitZone>,
    // Quick Launch state
    pub apps: Vec<AppEntry>,
    pub query: String,
    pub selected_idx: usize,
    pub ql_tab: LauncherTab,
    pub ql_scroll: usize,
    pub ql_menu: Option<(usize, f32, f32)>,
    pub ql_tab_spring: Spring,
    pub ql_sel_spring: Spring,
    pub ql_focus_spring: Spring,
    pub ql_anim_dirty: bool,
    pub ql_caret_x: f32,
    pub ql_caret_y: f32,
    pub ql_caret_reset: Instant,
    // Calendar state
    pub cal_year: i32,
    pub cal_month: u32,
    pub selected_date: NaiveDate,
    pub add_rem_text: String,
    pub add_rem_time: String,
    pub add_rem_focus_time: bool,
    // Tray / Audio snapshots
    pub tray_items: Vec<TrayAppItem>,
    pub audio_devices: Vec<AudioDeviceItem>,
    // Settings backup for Cancel
    pub settings_backup: Option<AppConfig>,
    pub uninstall_delete_cfg: bool,
    bar_tint_rgb: (f32, f32, f32),
    bar_light_pol: f32,
    settings_tab: usize,
    settings_tab_spring: Spring,
    cc_page: CcPage,
    cc_page_spring: Spring,
    cc_vol_spring: Spring,
    cc_bright_spring: Spring,
    cc_anim_dirty: bool,
    cal_sel_x: Spring,
    cal_sel_y: Spring,
    cal_sel_inited: bool,
    cal_month_slide: Spring,
    cal_anim_dirty: bool,
    rem_caret_t0: Instant,
    last_move_redraw: Instant,
    ql_cached_list: Vec<AppEntry>,
    ql_cache_tab: LauncherTab,
    ql_cache_query: String,
    ql_cache_dirty: bool,
    // Toast stack
    pub toasts: Vec<ActiveToast>,
    pub pending_action: PopupAction,
    pub dragging_slider: Option<&'static str>,
    pub popup_spring: Spring,
    pub closing: bool,
    pub last_closed_kind: PopupKind,
    pub last_closed_at: Instant,
    pub switch_anim: HashMap<&'static str, Spring>,
    pub switch_anim_dirty: bool,
    pub notif_exit: HashMap<u32, Spring>,
    pub notif_group_y: HashMap<String, Spring>,
    pub notif_anim_dirty: bool,
}

thread_local! {
    static POPUP_PTR: RefCell<*mut PopupManager> = const { RefCell::new(std::ptr::null_mut()) };
    static REDRAW_CB: RefCell<Option<Box<dyn Fn()>>> = const { RefCell::new(None) };
}

pub fn register_popup_classes() {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(popup_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: w!("NiriBarPopupWnd"),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let twc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(toast_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: w!("NiriBarToastWnd"),
            ..Default::default()
        };
        let _ = RegisterClassW(&twc);
    }
}

unsafe extern "system" fn toast_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_LBUTTONDOWN || msg == WM_RBUTTONDOWN {
        let is_left = msg == WM_LBUTTONDOWN;
        let ptr = POPUP_PTR.with(|c| *c.borrow());
        if !ptr.is_null() {
            let pm = &mut *ptr;
            let mut jump_app: Option<String> = None;
            for t in &mut pm.toasts {
                if t.hwnd == hwnd && !t.dismissing {
                    t.dismissing = true;
                    t.slide_spring.set_target(1.0);
                    if is_left {
                        jump_app = Some(t.item.app_name.clone());
                    }
                }
            }
            if let Some(app_name) = jump_app {
                let apps_clone = pm.apps.clone();
                std::thread::spawn(move || {
                    let _ = crate::window_list::focus_app_by_name(&app_name, &apps_clone);
                });
            }
            trigger_redraw();
        } else {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn popup_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = POPUP_PTR.with(|c| *c.borrow());
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let pm = &mut *ptr;

    match msg {
        WM_SETCURSOR => {
            let cursor_id = match pm.kind {
                PopupKind::QuickLaunch => {
                    if pm.hover_y >= 14.0 && pm.hover_y <= 50.0 && pm.hover_x >= 14.0 && pm.hover_x <= pm.w as f32 - 14.0 {
                        IDC_IBEAM
                    } else if pm.hits.iter().any(|h| rect_contains(h.rect, pm.hover_x, pm.hover_y)) {
                        IDC_HAND
                    } else {
                        IDC_ARROW
                    }
                }
                PopupKind::AddReminder(_) => {
                    if pm.hover_y >= 48.0 && pm.hover_y <= 122.0 && pm.hover_x >= 16.0 && pm.hover_x <= pm.w as f32 - 16.0 {
                        IDC_IBEAM
                    } else if pm.hits.iter().any(|h| rect_contains(h.rect, pm.hover_x, pm.hover_y)) {
                        IDC_HAND
                    } else {
                        IDC_ARROW
                    }
                }
                _ => {
                    if pm.hits.iter().any(|h| rect_contains(h.rect, pm.hover_x, pm.hover_y)) {
                        IDC_HAND
                    } else {
                        IDC_ARROW
                    }
                }
            };
            if let Ok(cur) = LoadCursorW(None, cursor_id) {
                let _ = SetCursor(cur);
                return LRESULT(1);
            }
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        WM_IME_STARTCOMPOSITION | WM_IME_COMPOSITION => {
            pm.sync_ime_position();
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32 / pm.dpi_scale;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / pm.dpi_scale;
            pm.hover_x = x;
            pm.hover_y = y;
            if let Some(slider_tag) = pm.dragging_slider {
                LAST_CLICK.with(|c| {
                    *c.borrow_mut() = Some((slider_tag.to_string(), x, false));
                });
                trigger_redraw();
                return LRESULT(0);
            }
            if pm.kind == PopupKind::QuickLaunch {
                if let Some(hit) = pm.hits.iter().find(|h| rect_contains(h.rect, x, y)) {
                    if let Some(idx_s) = hit.tag.strip_prefix("launch:") {
                        if let Ok(idx) = idx_s.parse::<usize>() {
                            pm.selected_idx = idx;
                        }
                    } else if let Some(idx_s) = hit.tag.strip_prefix("ql_pin:") {
                        if let Ok(idx) = idx_s.parse::<usize>() {
                            pm.selected_idx = idx;
                        }
                    }
                }
            }
            if pm.last_move_redraw.elapsed() >= Duration::from_millis(8) {
                pm.last_move_redraw = Instant::now();
                trigger_redraw();
            }
            return LRESULT(0);
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as i16) as i32;
            match pm.kind {
                PopupKind::QuickLaunch => {
                    pm.ql_menu = None;
                    let total = filter_apps_for_tab(&pm.apps, pm.ql_tab, &pm.query).len();
                    let max_scroll = total.saturating_sub(9);
                    if delta > 0 {
                        pm.ql_scroll = pm.ql_scroll.saturating_sub(2);
                    } else {
                        pm.ql_scroll = (pm.ql_scroll + 2).min(max_scroll);
                    }
                    trigger_redraw();
                }
                PopupKind::Calendar => {
                    if delta > 0 {
                        if pm.cal_month == 1 {
                            pm.cal_month = 12;
                            pm.cal_year -= 1;
                        } else {
                            pm.cal_month -= 1;
                        }
                        pm.cal_month_slide.snap(-26.0);
                        pm.cal_month_slide.set_target(0.0);
                        pm.cal_anim_dirty = true;
                    } else if delta < 0 {
                        if pm.cal_month == 12 {
                            pm.cal_month = 1;
                            pm.cal_year += 1;
                        } else {
                            pm.cal_month += 1;
                        }
                        pm.cal_month_slide.snap(26.0);
                        pm.cal_month_slide.set_target(0.0);
                        pm.cal_anim_dirty = true;
                    }
                    trigger_redraw();
                }
                _ => {}
            }
            return LRESULT(0);
        }
        WM_KILLFOCUS => {
            // Keep Settings, ConfirmUninstall and AddReminder open until user explicitly saves/cancels
            if !matches!(
                pm.kind,
                PopupKind::Settings | PopupKind::ConfirmUninstall | PopupKind::AddReminder(_)
            ) {
                pm.close();
                trigger_redraw();
            }
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            if vk == VK_ESCAPE.0 {
                if pm.kind == PopupKind::QuickLaunch && pm.ql_menu.is_some() {
                    pm.ql_menu = None;
                    trigger_redraw();
                    return LRESULT(0);
                }
                pm.close();
                trigger_redraw();
                return LRESULT(0);
            }
            match &pm.kind {
                PopupKind::QuickLaunch => {
                    pm.ql_menu = None;
                    let filtered = filter_apps_for_tab(&pm.apps, pm.ql_tab, &pm.query);
                    if vk == VK_TAB.0 {
                        pm.ql_tab = match pm.ql_tab {
                            LauncherTab::Frequent => LauncherTab::Pinned,
                            LauncherTab::Pinned => LauncherTab::All,
                            LauncherTab::All => LauncherTab::Frequent,
                        };
                        pm.selected_idx = 0;
                        pm.ql_scroll = 0;
                        trigger_redraw();
                    } else if vk == VK_DOWN.0 {
                        if !filtered.is_empty() {
                            pm.selected_idx = (pm.selected_idx + 1).min(filtered.len() - 1);
                            if pm.selected_idx >= pm.ql_scroll + 9 {
                                pm.ql_scroll = pm.selected_idx + 1 - 9;
                            }
                        }
                        trigger_redraw();
                    } else if vk == VK_UP.0 {
                        pm.selected_idx = pm.selected_idx.saturating_sub(1);
                        if pm.selected_idx < pm.ql_scroll {
                            pm.ql_scroll = pm.selected_idx;
                        }
                        trigger_redraw();
                    } else if vk == VK_BACK.0 {
                        pm.query.pop();
                        pm.selected_idx = 0;
                        pm.ql_scroll = 0;
                        pm.ql_caret_reset = Instant::now();
                        pm.sync_ime_position();
                        trigger_redraw();
                    } else if vk == VK_RETURN.0 {
                        if let Some(app) = filtered.get(pm.selected_idx).or_else(|| filtered.first())
                        {
                            launch_app(&app.name, &app.path);
                        }
                        pm.close();
                        trigger_redraw();
                    }
                }
                PopupKind::AddReminder(date_str) => {
                    let date_clone = date_str.clone();
                    if vk == VK_BACK.0 {
                        if pm.add_rem_focus_time {
                            pm.add_rem_time.pop();
                        } else {
                            pm.add_rem_text.pop();
                        }
                        trigger_redraw();
                    } else if vk == VK_RETURN.0 {
                        if !pm.add_rem_text.trim().is_empty() {
                            reminders::add(&date_clone, &pm.add_rem_text, &pm.add_rem_time);
                        }
                        pm.add_rem_text.clear();
                        pm.add_rem_time.clear();
                        pm.kind = PopupKind::Calendar;
                        trigger_redraw();
                    }
                }
                _ => {}
            }
            return LRESULT(0);
        }
        WM_CHAR => {
            let ch = char::from_u32(wparam.0 as u32);
            if let Some(c) = ch {
                if !c.is_control() {
                    match pm.kind {
                        PopupKind::QuickLaunch => {
                            pm.ql_menu = None;
                            pm.query.push(c);
                            pm.selected_idx = 0;
                            pm.ql_scroll = 0;
                            pm.ql_caret_reset = Instant::now();
                            pm.sync_ime_position();
                            trigger_redraw();
                        }
                        PopupKind::AddReminder(_) => {
                            if pm.add_rem_focus_time {
                                if pm.add_rem_time.len() < 5
                                    && (c.is_ascii_digit() || c == ':')
                                {
                                    pm.add_rem_time.push(c);
                                }
                            } else {
                                pm.add_rem_text.push(c);
                            }
                            trigger_redraw();
                        }
                        _ => {}
                    }
                }
            }
            return LRESULT(0);
        }
        WM_LBUTTONDOWN | WM_RBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32 / pm.dpi_scale;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / pm.dpi_scale;
            let right_click = msg == WM_RBUTTONDOWN;
            if !right_click {
                if let Some(hit) = pm.hits.iter().find(|h| rect_contains(h.rect, x, y)) {
                    pm.dragging_slider = match hit.tag.as_str() {
                        "vol_slider" => Some("vol_slider"),
                        "media_seek" => Some("media_seek"),
                        "set_alpha" => Some("set_alpha"),
                        _ => None,
                    };
                }
            }
            pm.handle_click(x, y, right_click);
            trigger_redraw();
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            pm.dragging_slider = None;
            return LRESULT(0);
        }
        _ => {}
    }

    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn trigger_redraw() {
    REDRAW_CB.with(|c| {
        if let Some(ref f) = *c.borrow() {
            f();
        }
    });
}

impl PopupManager {
    pub fn new(apps: Vec<AppEntry>, dpi_scale: f32) -> Self {
        preload_app_icons_async(apps.clone());
        let today = Local::now().date_naive();
        unsafe {
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                w!("NiriBarPopupWnd"),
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

            Self {
                kind: PopupKind::None,
                hwnd,
                x: 0,
                y: 0,
                w: 360,
                h: 320,
                dpi_scale,
                hover_x: -1.0,
                hover_y: -1.0,
                hits: Vec::new(),
                apps,
                query: String::new(),
                selected_idx: 0,
                ql_tab: LauncherTab::All,
                ql_scroll: 0,
                ql_menu: None,
                ql_tab_spring: Spring::new(0.0, 1850.0, 0.92),
                ql_sel_spring: Spring::new(0.0, 2400.0, 0.94),
                ql_focus_spring: Spring::new(0.0, 1400.0, 0.95),
                ql_anim_dirty: false,
                ql_caret_x: 46.0,
                ql_caret_y: 44.0,
                ql_caret_reset: Instant::now(),
                cal_year: today.year(),
                cal_month: today.month(),
                selected_date: today,
                add_rem_text: String::new(),
                add_rem_time: String::new(),
                add_rem_focus_time: false,
                tray_items: Vec::new(),
                audio_devices: Vec::new(),
                settings_backup: None,
                uninstall_delete_cfg: false,
                bar_tint_rgb: (20.0, 22.0, 30.0),
                bar_light_pol: 0.0,
                settings_tab: 0,
                settings_tab_spring: Spring::snappy(0.0),
                cc_page: CcPage::Main,
                cc_page_spring: Spring::snappy(0.0),
                cc_vol_spring: Spring::snappy(50.0),
                cc_bright_spring: Spring::snappy(80.0),
                cc_anim_dirty: false,
                cal_sel_x: Spring::snappy(122.0),
                cal_sel_y: Spring::snappy(40.0),
                cal_sel_inited: false,
                cal_month_slide: Spring::snappy(0.0),
                cal_anim_dirty: false,
                rem_caret_t0: Instant::now(),
                last_move_redraw: Instant::now(),
                ql_cached_list: Vec::new(),
                ql_cache_tab: LauncherTab::Frequent,
                ql_cache_query: String::new(),
                ql_cache_dirty: true,
                toasts: Vec::new(),
                pending_action: PopupAction::None,
                dragging_slider: None,
                popup_spring: Spring::smooth(0.0),
                closing: false,
                last_closed_kind: PopupKind::None,
                last_closed_at: Instant::now() - Duration::from_secs(10),
                switch_anim: HashMap::new(),
                switch_anim_dirty: false,
                notif_exit: HashMap::new(),
                notif_group_y: HashMap::new(),
                notif_anim_dirty: false,
            }
        }
    }

    pub fn sync_ime_position(&self) {
        let (cx, cy) = match self.kind {
            PopupKind::QuickLaunch => (
                (self.ql_caret_x * self.dpi_scale).round() as i32,
                (self.ql_caret_y * self.dpi_scale).round() as i32,
            ),
            PopupKind::AddReminder(_) => (
                (30.0 * self.dpi_scale).round() as i32,
                ((if self.add_rem_focus_time { 122.0 } else { 80.0 }) * self.dpi_scale).round()
                    as i32,
            ),
            _ => return,
        };
        unsafe {
            let himc = ImmGetContext(self.hwnd);
            if himc.0.is_null() {
                return;
            }
            let comp = COMPOSITIONFORM {
                dwStyle: CFS_POINT,
                ptCurrentPos: POINT { x: cx, y: cy - (20.0 * self.dpi_scale).round() as i32 },
                ..Default::default()
            };
            let _ = ImmSetCompositionWindow(himc, &comp);
            let cand = CANDIDATEFORM {
                dwStyle: CFS_CANDIDATEPOS,
                ptCurrentPos: POINT { x: cx, y: cy + 4 },
                ..Default::default()
            };
            let _ = ImmSetCandidateWindow(himc, &cand);
            let _ = ImmReleaseContext(self.hwnd, himc);
        }
    }

    pub fn bind_global(&mut self, on_redraw: Box<dyn Fn()>) {
        POPUP_PTR.with(|c| *c.borrow_mut() = self as *mut PopupManager);
        REDRAW_CB.with(|c| *c.borrow_mut() = Some(on_redraw));
    }

    pub fn toggle(&mut self, kind: PopupKind, x: i32, y: i32, screen_w: i32, cfg: &AppConfig) {
        // Clicking the same pill while open (or right after WM_KILLFOCUS started closing it)
        // should close it cleanly instead of re-opening it!
        if self.kind == kind {
            if !self.closing {
                self.close();
            }
            return;
        }
        if self.last_closed_kind == kind && self.last_closed_at.elapsed() < Duration::from_millis(280) {
            self.last_closed_kind = PopupKind::None;
            return;
        }
        let was_closed = self.kind == PopupKind::None || self.closing;
        self.kind = kind.clone();
        self.closing = false;
        self.hover_x = -1.0;
        self.hover_y = -1.0;
        if was_closed {
            self.popup_spring = Spring::new(0.0, 1250.0, 0.94);
        }
        self.popup_spring.set_target(1.0);

        let (w, h) = match &kind {
            PopupKind::QuickLaunch => {
                self.query.clear();
                self.selected_idx = 0;
                self.ql_scroll = 0;
                self.ql_menu = None;
                self.ql_tab = if has_frequent() {
                    LauncherTab::Frequent
                } else if has_pinned() {
                    LauncherTab::Pinned
                } else {
                    LauncherTab::All
                };
                let tab_x = match self.ql_tab {
                    LauncherTab::Frequent => 14.0,
                    LauncherTab::Pinned => 90.0,
                    LauncherTab::All => 166.0,
                };
                self.ql_tab_spring.snap(tab_x);
                self.ql_sel_spring.snap(96.0);
                self.ql_focus_spring = Spring::new(0.0, 1400.0, 0.95);
                self.ql_focus_spring.set_target(1.0);
                self.ql_caret_reset = Instant::now();
                self.ql_anim_dirty = true;
                self.ql_cache_dirty = true;
                (620, 480)
            }
            PopupKind::Calendar => {
                let today = Local::now().date_naive();
                self.cal_year = today.year();
                self.cal_month = today.month();
                self.cal_sel_inited = false;
                self.cal_month_slide.snap(0.0);
                self.selected_date = today;
                let rems = reminders::list_for_date(&today.format("%Y-%m-%d").to_string());
                let extra = if rems.is_empty() { 0 } else { 40 + (rems.len().min(4) as i32) * 34 };
                (400, 276 + extra)
            }
            PopupKind::Volume => {
                self.audio_devices = system_info::list_audio_devices();
                let dev_rows = self.audio_devices.len().min(6) as i32;
                let h = if dev_rows == 0 { 66 } else { 84 + dev_rows * 34 };
                (320, h)
            }
            PopupKind::Notifications => (350, 380),
            PopupKind::Media => (340, 188),
            PopupKind::Power => (476, 264),
            PopupKind::ControlCenter => {
                self.cc_page = CcPage::Main;
                self.cc_page_spring.snap(0.0);
                self.cc_vol_spring.snap(system_info::get_volume_state().level as f32);
                (320, 268)
            }
            PopupKind::ContextMenu => (190, 178),
            PopupKind::Settings => {
                self.settings_backup = Some(cfg.clone());
                self.settings_tab = 0;
                self.settings_tab_spring.snap(0.0);
                (440, 480)
            }
            PopupKind::ConfirmUninstall => {
                self.uninstall_delete_cfg = false;
                (400, 206)
            }
            PopupKind::AddReminder(_) => {
                self.add_rem_text.clear();
                self.add_rem_time.clear();
                self.add_rem_focus_time = false;
                self.rem_caret_t0 = Instant::now();
                (380, 228)
            }
            PopupKind::None => (0, 0),
        };

        self.w = w;
        self.h = h;
        let phys_w = (w as f32 * self.dpi_scale).round() as i32;
        let phys_y_center = (160.0 * self.dpi_scale).round() as i32;
        self.x = match kind {
            PopupKind::QuickLaunch | PopupKind::Power | PopupKind::Settings | PopupKind::ConfirmUninstall | PopupKind::AddReminder(_) => {
                (screen_w - phys_w) / 2
            }
            _ => x.clamp(8, (screen_w - phys_w - 8).max(8)),
        };
        self.y = match kind {
            PopupKind::QuickLaunch | PopupKind::Power | PopupKind::Settings | PopupKind::ConfirmUninstall | PopupKind::AddReminder(_) => {
                phys_y_center
            }
            _ => y,
        };

        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(self.hwnd);
        }
    }

    pub fn close(&mut self) {
        if self.kind == PopupKind::None || self.closing {
            return;
        }
        self.last_closed_kind = self.kind.clone();
        self.last_closed_at = Instant::now();
        self.closing = true;
        self.hits.clear();
        self.dragging_slider = None;
        self.popup_spring.stiffness = 1600.0;
        self.popup_spring.damping_ratio = 1.0;
        self.popup_spring.set_target(0.0);
    }

    pub fn close_immediate(&mut self) {
        self.kind = PopupKind::None;
        self.closing = false;
        self.hits.clear();
        self.dragging_slider = None;
        self.popup_spring.snap(0.0);
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    pub fn show_toast(&mut self, item: NotifItem, cfg: &AppConfig, screen_w: i32, d2d: &D2DContext) {
        if !cfg.toast.enabled {
            return;
        }
        while self.toasts.len() >= cfg.toast.max_visible {
            let old = self.toasts.remove(0);
            unsafe {
                let _ = DestroyWindow(old.hwnd);
            }
        }
        unsafe {
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                w!("NiriBarToastWnd"),
                w!(""),
                WS_POPUP,
                0,
                0,
                cfg.toast.width,
                84,
                HWND::default(),
                None,
                hinst,
                None,
            )
            .unwrap_or_default();
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let mut slide = Spring::snappy(1.0);
            slide.set_target(0.0);
            self.toasts.push(ActiveToast {
                item,
                hwnd,
                created: Instant::now(),
                dismissing: false,
                slide_spring: slide,
                y_spring: Spring::smooth(0.0),
                has_y: false,
                width: cfg.toast.width,
                height: 84,
            });
        }
        self.render_toasts(cfg, screen_w, d2d, 0.008);
    }

    pub fn set_bar_theme(&mut self, rgb: (f32, f32, f32), light_pol: f32) {
        self.bar_tint_rgb = rgb;
        self.bar_light_pol = light_pol.clamp(0.0, 1.0);
    }

    pub fn needs_anim(&self) -> bool {
        if self.kind != PopupKind::None && !self.popup_spring.is_settled(0.004) {
            return true;
        }
        if self.closing {
            return true;
        }
        if self.kind == PopupKind::Calendar && self.cal_anim_dirty {
            return true;
        }
        if matches!(self.kind, PopupKind::AddReminder(_)) {
            return true;
        }
        if self.kind == PopupKind::ControlCenter && (self.switch_anim_dirty || self.cc_anim_dirty) {
            return true;
        }
        if self.kind == PopupKind::Settings && self.switch_anim_dirty {
            return true;
        }
        if self.kind == PopupKind::Notifications && (self.notif_anim_dirty || !self.notif_exit.is_empty()) {
            return true;
        }
        if self.kind == PopupKind::QuickLaunch {
            return true;
        }
        for t in &self.toasts {
            if t.dismissing || !t.slide_spring.is_settled(0.004) || !t.y_spring.is_settled(0.5) {
                return true;
            }
        }
        false
    }

    pub fn tick_toasts(&mut self, cfg: &AppConfig, screen_w: i32, d2d: &D2DContext, dt: f32) -> bool {
        if self.toasts.is_empty() {
            return false;
        }
        let ttl = Duration::from_millis(cfg.toast.duration_ms as u64);
        for t in &mut self.toasts {
            if !t.dismissing && t.created.elapsed() >= ttl {
                t.dismissing = true;
                t.slide_spring.stiffness = 460.0;
                t.slide_spring.damping_ratio = 0.98;
                t.slide_spring.set_target(1.0);
            }
        }
        let mut animating = self.render_toasts(cfg, screen_w, d2d, dt);
        self.toasts.retain(|t| {
            if t.dismissing && t.slide_spring.value >= 0.98 {
                unsafe {
                    let _ = DestroyWindow(t.hwnd);
                }
                animating = true;
                return false;
            }
            true
        });
        animating
    }

    fn render_toasts(&mut self, cfg: &AppConfig, screen_w: i32, d2d: &D2DContext, dt: f32) -> bool {
        let fmt_app = d2d.make_format("Microsoft YaHei UI", 11.0, FontWeight::Medium, TextAlign::Left, false);
        let fmt_title = d2d.make_format("Microsoft YaHei UI", 13.0, FontWeight::SemiBold, TextAlign::Left, false);
        let fmt_body = d2d.make_format("Microsoft YaHei UI", 12.0, FontWeight::Normal, TextAlign::Left, true);
        let fmt_close = d2d.make_format("Microsoft YaHei UI", 13.0, FontWeight::Medium, TextAlign::Center, false);

        let mut target_y = d2d.px(cfg.toast.offset_top) as f32;
        let mut any_anim = false;
        for t in &mut self.toasts {
            let pw = d2d.px(t.width);
            let ph = d2d.px(t.height);

            if !t.has_y {
                t.y_spring.snap(target_y);
                t.has_y = true;
            } else {
                t.y_spring.set_target(target_y);
                if t.y_spring.step(dt, 0.4) {
                    any_anim = true;
                }
            }
            if t.slide_spring.step(dt, 0.003) {
                any_anim = true;
            }

            let slide_norm = t.slide_spring.value;
            let slide_px = (slide_norm * (pw + d2d.px(28)) as f32).round() as i32;
            let x = screen_w - pw - d2d.px(cfg.toast.offset_right) + slide_px;
            let y = t.y_spring.value.round() as i32;
            let alpha = ((1.0 - slide_norm.clamp(0.0, 1.0)) * 255.0).round().clamp(1.0, 255.0) as u8;

            let w = t.width as f32;
            let h = t.height as f32;
            let dup_title = t.item.title.is_empty()
                || t.item.title.eq_ignore_ascii_case(&t.item.app_name);
            let fallback_icon = if t.item.icon.is_none() {
                self.apps
                    .iter()
                    .find(|a| a.name.eq_ignore_ascii_case(&t.item.app_name))
                    .and_then(|a| get_app_icon_cached(&a.path))
            } else {
                None
            };
            let toast_icon = t.item.icon.as_ref().or(fallback_icon.as_deref());
            let text_left = if toast_icon.is_some() { 50.0 } else { 14.0 };
            d2d.render_layered_alpha(t.hwnd, x, y, pw, ph, alpha, |rt| {
                draw_rounded_box(
                    rt,
                    D2D_RECT_F {
                        left: 1.0,
                        top: 1.0,
                        right: w - 1.0,
                        bottom: h - 1.0,
                    },
                    14.0,
                    rgba(18, 20, 28, 0.86),
                    Some((rgba(255, 255, 255, 0.08), 1.0)),
                );
                if let Some(ic) = toast_icon {
                    draw_bgra_image(
                        rt,
                        ic,
                        D2D_RECT_F { left: 14.0, top: (h - 28.0) * 0.5, right: 42.0, bottom: (h + 28.0) * 0.5 },
                    );
                }
                let close_r = D2D_RECT_F {
                    left: w - 30.0,
                    top: 10.0,
                    right: w - 10.0,
                    bottom: 30.0,
                };
                draw_rounded_box(rt, close_r, 6.0, rgba(255, 255, 255, 0.10), None);
                draw_text(rt, "×", &fmt_close, close_r, rgba(245, 247, 250, 0.85));

                if dup_title {
                    draw_text(
                        rt,
                        &t.item.app_name,
                        &fmt_title,
                        D2D_RECT_F { left: text_left, top: 12.0, right: w - 38.0, bottom: 34.0 },
                        rgba(255, 255, 255, 0.98),
                    );
                    draw_text(
                        rt,
                        &t.item.body,
                        &fmt_body,
                        D2D_RECT_F { left: text_left, top: 38.0, right: w - 14.0, bottom: h - 10.0 },
                        rgba(245, 247, 250, 0.82),
                    );
                } else {
                    draw_text(
                        rt,
                        &t.item.app_name,
                        &fmt_app,
                        D2D_RECT_F { left: text_left, top: 8.0, right: w - 38.0, bottom: 24.0 },
                        rgba(245, 247, 250, 0.62),
                    );
                    draw_text(
                        rt,
                        &t.item.title,
                        &fmt_title,
                        D2D_RECT_F { left: text_left, top: 24.0, right: w - 38.0, bottom: 44.0 },
                        rgba(255, 255, 255, 0.98),
                    );
                    draw_text(
                        rt,
                        &t.item.body,
                        &fmt_body,
                        D2D_RECT_F { left: text_left, top: 46.0, right: w - 14.0, bottom: h - 8.0 },
                        rgba(245, 247, 250, 0.82),
                    );
                }
            });
            target_y += (ph + d2d.px(cfg.toast.spacing)) as f32;
        }
        any_anim
    }

    pub fn render(
        &mut self,
        d2d: &D2DContext,
        cfg: &mut AppConfig,
        media: &MediaService,
        notifs: &NotificationService,
        cc: &ControlCenterService,
        dt: f32,
    ) {
        if self.kind == PopupKind::None {
            return;
        }
        let still_moving = self.popup_spring.step(dt, 0.004);
        if self.closing && (!still_moving || self.popup_spring.value <= 0.02) {
            self.close_immediate();
            return;
        }
        self.hits.clear();
        let w = self.w as f32;
        let h = self.h as f32;
        let hx = self.hover_x;
        let hy = self.hover_y;
        let kind = self.kind.clone();

        let fmt_title = d2d.make_format("Microsoft YaHei UI", 14.0, FontWeight::Bold, TextAlign::Left, false);
        let fmt_ui = d2d.make_format("Microsoft YaHei UI", 12.0, FontWeight::Medium, TextAlign::Left, false);
        let fmt_ui_c = d2d.make_format("Microsoft YaHei UI", 12.0, FontWeight::Medium, TextAlign::Center, false);
        let fmt_small = d2d.make_format("Microsoft YaHei UI", 11.0, FontWeight::Normal, TextAlign::Left, false);
        let fmt_small_c = d2d.make_format("Microsoft YaHei UI", 11.0, FontWeight::Medium, TextAlign::Center, false);
        let fmt_big = d2d.make_format("Microsoft YaHei UI", 42.0, FontWeight::Bold, TextAlign::Center, false);
        let fmt_icon = d2d.make_format("JetBrainsMono NFP", 22.0, FontWeight::Normal, TextAlign::Center, false);

        let mut new_hits: Vec<HitZone> = Vec::new();
        let phys_w = d2d.px(self.w);
        let phys_h = d2d.px(self.h);

        let p = self.popup_spring.value;
        let slide_y = ((1.0 - p) * -6.0 * d2d.scale).round() as i32;
        let scale_fx = (0.975 + 0.025 * p).clamp(0.95, 1.01);
        let master_alpha = (p.clamp(0.0, 1.0) * 255.0).round().clamp(1.0, 255.0) as u8;
        let mut sw_dirty = false;
        let mut sw_anim = std::mem::take(&mut self.switch_anim);
        let mut n_exit = std::mem::take(&mut self.notif_exit);
        let mut n_gy = std::mem::take(&mut self.notif_group_y);
        let mut n_dirty = false;
        let mut ql_dirty = false;
        let mut ql_tab_sp = self.ql_tab_spring;
        let mut set_tab_sp = self.settings_tab_spring;
        let mut set_dirty = false;
        let mut cc_page_sp = self.cc_page_spring;
        let mut cc_vol_sp = self.cc_vol_spring;
        let mut cc_bright_sp = self.cc_bright_spring;
        let mut cc_dirty = false;
        let mut cal_sx = self.cal_sel_x;
        let mut cal_sy = self.cal_sel_y;
        let mut cal_inited = self.cal_sel_inited;
        let mut cal_ms = self.cal_month_slide;
        let mut cal_dirty = false;
        let mut ql_sel_sp = self.ql_sel_spring;
        let mut ql_focus_sp = self.ql_focus_spring;
        let mut finished_notif_ids: Vec<u32> = Vec::new();
        for (&nid, sp) in n_exit.iter_mut() {
            if sp.step(dt, 0.008) {
                n_dirty = true;
            }
            if sp.value >= 0.92 {
                finished_notif_ids.push(nid);
            }
        }
        for nid in finished_notif_ids {
            n_exit.remove(&nid);
            notifs.remove_one(nid);
            n_dirty = true;
        }
        let mut step_switch = |key: &'static str, checked: bool| -> f32 {
            let target = if checked { 1.0f32 } else { 0.0f32 };
            let sp = sw_anim.entry(key).or_insert_with(|| Spring::smooth(target));
            sp.set_target(target);
            if sp.step(dt, 0.005) {
                sw_dirty = true;
            }
            sp.value
        };

        d2d.render_layered_fx(self.hwnd, self.x, self.y + slide_y, phys_w, phys_h, master_alpha, scale_fx, |rt| {
            // Adaptive outer card matching the top bar's current hue (full light/dark polarity on Calendar)
            let p_pol = if matches!(kind, PopupKind::Calendar | PopupKind::ControlCenter | PopupKind::Notifications | PopupKind::AddReminder(_)) && cfg.immersive_bar {
                self.bar_light_pol
            } else {
                0.0
            };
            let lerp_c = |a: f32, b: f32| a + (b - a) * p_pol;
            let (tr, tg, tb) = self.bar_tint_rgb;
            let (card_fill, card_border) = if cfg.immersive_bar {
                let dark_r = tr * 0.28 + 18.0 * 0.72;
                let dark_g = tg * 0.28 + 20.0 * 0.72;
                let dark_b = tb * 0.28 + 28.0 * 0.72;
                let light_r = tr * 0.42 + 248.0 * 0.58;
                let light_g = tg * 0.42 + 246.0 * 0.58;
                let light_b = tb * 0.42 + 250.0 * 0.58;
                (
                    rgba(
                        lerp_c(dark_r, light_r).round().clamp(0.0, 255.0) as u8,
                        lerp_c(dark_g, light_g).round().clamp(0.0, 255.0) as u8,
                        lerp_c(dark_b, light_b).round().clamp(0.0, 255.0) as u8,
                        lerp_c(0.95, 0.92),
                    ),
                    Some((rgba(255, 255, 255, lerp_c(0.14, 0.72)), 1.0)),
                )
            } else {
                (
                    rgba(20, 22, 30, 0.96),
                    Some((rgba(255, 255, 255, 0.14), 1.0)),
                )
            };
            draw_rounded_box(
                rt,
                D2D_RECT_F { left: 1.0, top: 1.0, right: w - 1.0, bottom: h - 1.0 },
                14.0,
                card_fill,
                card_border,
            );

            match &kind {
                PopupKind::QuickLaunch => {
                    // Animated search box focus border + subtle highlight fill + search icon
                    ql_focus_sp.set_target(1.0);
                    if ql_focus_sp.step(dt, 0.008) {
                        ql_dirty = true;
                    }
                    let f = ql_focus_sp.value.clamp(0.0, 1.0);
                    let search_r = D2D_RECT_F { left: 14.0, top: 14.0, right: w - 14.0, bottom: 50.0 };
                    let search_hov = rect_contains(search_r, hx, hy);
                    draw_rounded_box(
                        rt,
                        search_r,
                        10.0,
                        rgba(255, 255, 255, 0.07 + 0.04 * f + if search_hov { 0.02 } else { 0.0 }),
                        Some((rgba(255, 255, 255, 0.12 + 0.24 * f), 1.0 + 0.35 * f)),
                    );
                    let fmt_search_ic = d2d.make_format("JetBrainsMono NFP", 13.0, FontWeight::Normal, TextAlign::Center, false);
                    draw_text(
                        rt,
                        "\u{f002}",
                        &fmt_search_ic,
                        D2D_RECT_F { left: 20.0, top: 14.0, right: 44.0, bottom: 50.0 },
                        rgba(245, 247, 250, 0.55 + 0.30 * f),
                    );
                    let display = if self.query.is_empty() {
                        "输入关键词搜索应用"
                    } else {
                        &self.query
                    };
                    let col = if self.query.is_empty() {
                        rgba(245, 247, 250, 0.48)
                    } else {
                        rgba(255, 255, 255, 0.98)
                    };
                    draw_text(rt, display, &fmt_ui, D2D_RECT_F { left: 46.0, top: 14.0, right: w - 24.0, bottom: 50.0 }, col);
                    // Smooth blinking focus caret (stays solid for 550ms after typing, then blinks cleanly)
                    let caret_x = if self.query.is_empty() {
                        45.0
                    } else {
                        let (qw, _) = d2d.measure_text(&self.query, &fmt_ui, w - 80.0);
                        (47.0 + qw).min(w - 22.0)
                    };
                    self.ql_caret_x = caret_x;
                    self.ql_caret_y = 44.0;
                    let elapsed = self.ql_caret_reset.elapsed().as_secs_f32();
                    let cycle = elapsed % 1.06;
                    let blink_alpha = if cycle < 0.50 {
                        1.0
                    } else if cycle < 0.58 {
                        1.0 - (cycle - 0.50) / 0.08
                    } else if cycle < 0.98 {
                        0.0
                    } else {
                        (cycle - 0.98) / 0.08
                    };
                    if blink_alpha > 0.02 {
                        draw_rounded_box(
                            rt,
                            D2D_RECT_F { left: caret_x, top: 22.0, right: caret_x + 2.0, bottom: 42.0 },
                            1.0,
                            rgba(255, 255, 255, 0.96 * blink_alpha),
                            None,
                        );
                    }

                    // 3 Tabs: 常用 / 固定 / 全部 with sliding spring indicator
                    let tabs = [
                        (LauncherTab::Frequent, "常用", "ql_tab:frequent"),
                        (LauncherTab::Pinned, "固定", "ql_tab:pinned"),
                        (LauncherTab::All, "全部", "ql_tab:all"),
                    ];
                    let target_tab_x = match self.ql_tab {
                        LauncherTab::Frequent => 14.0,
                        LauncherTab::Pinned => 90.0,
                        LauncherTab::All => 166.0,
                    };
                    ql_tab_sp.set_target(target_tab_x);
                    if ql_tab_sp.step(dt, 0.35) {
                        ql_dirty = true;
                    }
                    // Base subtle pills
                    for (idx, (_t, _label, _tag)) in tabs.iter().enumerate() {
                        let tx = 14.0 + idx as f32 * 76.0;
                        let tr = D2D_RECT_F { left: tx, top: 58.0, right: tx + 68.0, bottom: 86.0 };
                        let hov = rect_contains(tr, hx, hy);
                        draw_rounded_box(
                            rt,
                            tr,
                            8.0,
                            if hov { rgba(255, 255, 255, 0.10) } else { rgba(255, 255, 255, 0.04) },
                            None,
                        );
                    }
                    // Sliding active indicator pill
                    if self.query.is_empty() {
                        let ind_r = D2D_RECT_F {
                            left: ql_tab_sp.value,
                            top: 58.0,
                            right: ql_tab_sp.value + 68.0,
                            bottom: 86.0,
                        };
                        draw_rounded_box(
                            rt,
                            ind_r,
                            8.0,
                            rgba(255, 255, 255, 0.22),
                            Some((rgba(255, 255, 255, 0.30), 1.0)),
                        );
                    }
                    for (idx, (t, label, tag)) in tabs.iter().enumerate() {
                        let tx = 14.0 + idx as f32 * 76.0;
                        let tr = D2D_RECT_F { left: tx, top: 58.0, right: tx + 68.0, bottom: 86.0 };
                        let active = self.query.is_empty() && self.ql_tab == *t;
                        draw_text(
                            rt,
                            label,
                            &fmt_ui_c,
                            tr,
                            if active { rgba(255, 255, 255, 0.98) } else { rgba(245, 247, 250, 0.72) },
                        );
                        new_hits.push(HitZone { rect: tr, tag: (*tag).into() });
                    }

                    if self.ql_cache_dirty || self.ql_cache_tab != self.ql_tab || self.ql_cache_query != self.query {
                        self.ql_cached_list = filter_apps_for_tab(&self.apps, self.ql_tab, &self.query);
                        self.ql_cache_tab = self.ql_tab;
                        self.ql_cache_query = self.query.clone();
                        self.ql_cache_dirty = false;
                    }
                    let filtered = &self.ql_cached_list;
                    let page_size = 9usize;
                    let scroll = self.ql_scroll.min(filtered.len().saturating_sub(page_size));
                    let fmt_pin = d2d.make_format("JetBrainsMono NFP", 12.0, FontWeight::Normal, TextAlign::Center, false);

                    if filtered.is_empty() {
                        let empty_msg = if !self.query.is_empty() {
                            "没有匹配的应用"
                        } else {
                            match self.ql_tab {
                                LauncherTab::Frequent => "暂无常用记录，在「全部」中启动应用后会自动置顶到这里",
                                LauncherTab::Pinned => "暂无固定应用，右键任意应用或点击右侧图钉即可固定",
                                LauncherTab::All => "未扫描到已安装应用",
                            }
                        };
                        draw_text(
                            rt,
                            empty_msg,
                            &fmt_ui_c,
                            D2D_RECT_F { left: 20.0, top: 220.0, right: w - 20.0, bottom: 260.0 },
                            rgba(245, 247, 250, 0.55),
                        );
                    } else {
                        // Sliding spring highlight behind the selected row
                        let vis_sel = if self.selected_idx >= scroll && self.selected_idx < scroll + page_size {
                            Some(self.selected_idx - scroll)
                        } else {
                            None
                        };
                        if let Some(sel_row) = vis_sel {
                            let target_ry = 96.0 + sel_row as f32 * 38.0;
                            ql_sel_sp.set_target(target_ry);
                            if ql_sel_sp.step(dt, 0.35) {
                                ql_dirty = true;
                            }
                            draw_rounded_box(
                                rt,
                                D2D_RECT_F {
                                    left: 14.0,
                                    top: ql_sel_sp.value,
                                    right: w - 14.0,
                                    bottom: ql_sel_sp.value + 34.0,
                                },
                                8.0,
                                rgba(255, 255, 255, 0.16),
                                None,
                            );
                        }
                        for (row, (abs_i, app)) in filtered.iter().enumerate().skip(scroll).take(page_size).enumerate() {
                            let ry = 96.0 + row as f32 * 38.0;
                            let r = D2D_RECT_F { left: 14.0, top: ry, right: w - 14.0, bottom: ry + 34.0 };
                            let active = abs_i == self.selected_idx;
                            if let Some(icon) = get_app_icon_cached(&app.path) {
                                draw_bgra_image(
                                    rt,
                                    &icon,
                                    D2D_RECT_F {
                                        left: 22.0,
                                        top: ry + 5.0,
                                        right: 46.0,
                                        bottom: ry + 29.0,
                                    },
                                );
                            }
                            draw_text(
                                rt,
                                &app.name,
                                &fmt_ui,
                                D2D_RECT_F { left: 56.0, top: ry, right: w - 54.0, bottom: ry + 34.0 },
                                rgba(245, 247, 250, 0.96),
                            );
                            let pinned = is_pinned(&app.name);
                            let pin_r = D2D_RECT_F { left: w - 46.0, top: ry + 3.0, right: w - 18.0, bottom: ry + 31.0 };
                            if pinned || active {
                                if rect_contains(pin_r, hx, hy) {
                                    draw_rounded_box(rt, pin_r, 6.0, rgba(255, 255, 255, 0.16), None);
                                }
                                draw_text(
                                    rt,
                                    "\u{f08d}",
                                    &fmt_pin,
                                    pin_r,
                                    if pinned { rgba(255, 154, 162, 0.98) } else { rgba(245, 247, 250, 0.42) },
                                );
                            }
                            new_hits.push(HitZone { rect: pin_r, tag: format!("ql_pin:{abs_i}") });
                            new_hits.push(HitZone { rect: r, tag: format!("launch:{abs_i}") });
                        }
                        if filtered.len() > page_size {
                            let info = format!("{}-{} / {}", scroll + 1, (scroll + page_size).min(filtered.len()), filtered.len());
                            draw_text(
                                rt,
                                &info,
                                &fmt_small_c,
                                D2D_RECT_F { left: 14.0, top: h - 28.0, right: w - 14.0, bottom: h - 8.0 },
                                rgba(245, 247, 250, 0.45),
                            );
                        }
                    }

                    // Inline right-click context menu for Quick Launch app item
                    if let Some((menu_idx, mx, my)) = self.ql_menu {
                        if let Some(app) = filtered.get(menu_idx) {
                            let pinned = is_pinned(&app.name);
                            let mut items: Vec<(&str, String, bool)> = vec![
                                (
                                    if pinned { "取消固定" } else { "固定到「固定」" },
                                    format!("ql_ctx:pin:{menu_idx}"),
                                    false,
                                ),
                                ("以管理员身份运行", format!("ql_ctx:admin:{menu_idx}"), false),
                                ("打开应用所在目录", format!("ql_ctx:dir:{menu_idx}"), false),
                            ];
                            if self.ql_tab == LauncherTab::Frequent && self.query.is_empty() {
                                items.push(("移出常用", format!("ql_ctx:unfreq:{menu_idx}"), false));
                            }
                            items.push(("从列表中删除", format!("ql_ctx:hide:{menu_idx}"), true));
                            items.push(("卸载应用", format!("ql_ctx:uninstall:{menu_idx}"), true));

                            let mw = 168.0f32;
                            let mh = 12.0 + items.len() as f32 * 30.0;
                            let cx = mx.clamp(16.0, w - mw - 16.0);
                            let cy = my.clamp(56.0, h - mh - 14.0);
                            let card_r = D2D_RECT_F { left: cx, top: cy, right: cx + mw, bottom: cy + mh };
                            draw_rounded_box(
                                rt,
                                card_r,
                                10.0,
                                rgba(18, 20, 28, 0.96),
                                Some((rgba(255, 255, 255, 0.24), 1.0)),
                            );

                            // Replace hit zones so menu captures clicks cleanly
                            new_hits.clear();
                            for (i, (label, tag, danger)) in items.into_iter().enumerate() {
                                let iy = cy + 6.0 + i as f32 * 30.0;
                                let ir = D2D_RECT_F { left: cx + 6.0, top: iy, right: cx + mw - 6.0, bottom: iy + 26.0 };
                                if rect_contains(ir, hx, hy) {
                                    draw_rounded_box(rt, ir, 6.0, rgba(255, 255, 255, 0.16), None);
                                }
                                draw_text(
                                    rt,
                                    label,
                                    &fmt_ui,
                                    D2D_RECT_F { left: ir.left + 10.0, top: ir.top, right: ir.right - 6.0, bottom: ir.bottom },
                                    if danger { rgba(255, 154, 162, 0.98) } else { rgba(245, 247, 250, 0.96) },
                                );
                                new_hits.push(HitZone { rect: ir, tag });
                            }
                            new_hits.push(HitZone {
                                rect: D2D_RECT_F { left: 0.0, top: 0.0, right: w, bottom: h },
                                tag: "ql_menu_dismiss".into(),
                            });
                        }
                    }
                }
                PopupKind::Calendar => {
                    let cal_fg = |a: f32| {
                        let r = lerp_c(245.0, 24.0).round() as u8;
                        let g = lerp_c(247.0, 26.0).round() as u8;
                        let b = lerp_c(250.0, 36.0).round() as u8;
                        rgba(r, g, b, a)
                    };
                    let cal_btn_bg = if p_pol > 0.5 {
                        rgba(0, 0, 0, 0.08)
                    } else {
                        rgba(255, 255, 255, 0.10)
                    };
                    let cal_hov_bg = if p_pol > 0.5 {
                        rgba(0, 0, 0, 0.10)
                    } else {
                        rgba(255, 255, 255, 0.12)
                    };
                    let cal_sel_bg = if p_pol > 0.5 {
                        rgba(28, 30, 42, 0.90)
                    } else {
                        rgba(245, 247, 250, 0.95)
                    };
                    let cal_sel_fg = if p_pol > 0.5 {
                        rgba(255, 255, 255, 0.98)
                    } else {
                        rgba(20, 22, 30, 1.0)
                    };
                    let cal_hol_col = |a: f32| {
                        let r = lerp_c(255.0, 200.0).round() as u8;
                        let g = lerp_c(154.0, 56.0).round() as u8;
                        let b = lerp_c(162.0, 82.0).round() as u8;
                        rgba(r, g, b, a)
                    };
                    let cal_rest_col = |a: f32| {
                        let r = lerp_c(110.0, 16.0).round() as u8;
                        let g = lerp_c(231.0, 132.0).round() as u8;
                        let b = lerp_c(183.0, 92.0).round() as u8;
                        rgba(r, g, b, a)
                    };
                    let cal_work_col = |a: f32| {
                        let r = lerp_c(251.0, 180.0).round() as u8;
                        let g = lerp_c(191.0, 108.0).round() as u8;
                        let b = lerp_c(36.0, 10.0).round() as u8;
                        rgba(r, g, b, a)
                    };

                    // Left sidebar
                    let wd = ["周一", "周二", "周三", "周四", "周五", "周六", "周日"]
                        [self.selected_date.weekday().num_days_from_monday() as usize];
                    draw_text(rt, wd, &fmt_ui_c, D2D_RECT_F { left: 10.0, top: 36.0, right: 112.0, bottom: 58.0 }, cal_fg(0.85));
                    draw_text(rt, &format!("{}年{}月", self.cal_year, self.cal_month), &fmt_small_c, D2D_RECT_F { left: 10.0, top: 60.0, right: 112.0, bottom: 80.0 }, cal_fg(0.65));
                    draw_text(rt, &self.selected_date.day().to_string(), &fmt_big, D2D_RECT_F { left: 10.0, top: 84.0, right: 112.0, bottom: 144.0 }, cal_fg(1.0));
                    if let Some(hol) = reminders::cn_holiday_name(self.selected_date) {
                        draw_text(rt, hol, &fmt_ui_c, D2D_RECT_F { left: 10.0, top: 150.0, right: 112.0, bottom: 172.0 }, cal_hol_col(0.98));
                    } else if cfg.clock.show_holidays {
                        match reminders::cn_day_status(self.selected_date) {
                            Some(reminders::CnDayStatus::Rest) => {
                                draw_text(rt, "法定休假", &fmt_small_c, D2D_RECT_F { left: 10.0, top: 150.0, right: 112.0, bottom: 172.0 }, cal_rest_col(0.95));
                            }
                            Some(reminders::CnDayStatus::Work) => {
                                draw_text(rt, "调休上班", &fmt_small_c, D2D_RECT_F { left: 10.0, top: 150.0, right: 112.0, bottom: 172.0 }, cal_work_col(0.95));
                            }
                            None => {}
                        }
                    }
                    // Prev / Next month buttons
                    let prev_r = D2D_RECT_F { left: 18.0, top: 196.0, right: 56.0, bottom: 222.0 };
                    let next_r = D2D_RECT_F { left: 64.0, top: 196.0, right: 102.0, bottom: 222.0 };
                    draw_rounded_box(rt, prev_r, 6.0, cal_btn_bg, None);
                    draw_rounded_box(rt, next_r, 6.0, cal_btn_bg, None);
                    draw_text(rt, "‹", &fmt_ui_c, prev_r, cal_fg(0.9));
                    draw_text(rt, "›", &fmt_ui_c, next_r, cal_fg(0.9));
                    new_hits.push(HitZone { rect: prev_r, tag: "cal_prev".into() });
                    new_hits.push(HitZone { rect: next_r, tag: "cal_next".into() });

                    // Weekday headers
                    let headers = ["一", "二", "三", "四", "五", "六", "日"];
                    for (c, hd) in headers.iter().enumerate() {
                        let cx = 122.0 + c as f32 * 36.0;
                        draw_text(rt, hd, &fmt_ui_c, D2D_RECT_F { left: cx, top: 14.0, right: cx + 34.0, bottom: 36.0 }, cal_fg(0.58));
                    }

                    // Advance Calendar month slide & selected-day glide springs
                    cal_ms.set_target(0.0);
                    if cal_ms.step(dt, 0.25) {
                        cal_dirty = true;
                    }
                    let ms_x = cal_ms.value;

                    // 6x7 date grid
                    let first = NaiveDate::from_ymd_opt(self.cal_year, self.cal_month, 1).unwrap();
                    let offset = first.weekday().num_days_from_monday() as i64;
                    let start = first - chrono::Duration::days(offset);
                    let rem_dates = reminders::dates_with_active_reminders();
                    let fmt_hol = d2d.make_format("Microsoft YaHei UI", 8.5, FontWeight::Medium, TextAlign::Center, false);

                    // Pre-locate selected date cell for smooth sliding highlight pill
                    let mut sel_visible = false;
                    for idx in 0..42 {
                        let d = start + chrono::Duration::days(idx);
                        if d == self.selected_date {
                            let row = (idx / 7) as f32;
                            let col = (idx % 7) as f32;
                            let tx = 122.0 + col * 36.0;
                            let ty = 40.0 + row * 36.0;
                            if !cal_inited {
                                cal_sx.snap(tx);
                                cal_sy.snap(ty);
                                cal_inited = true;
                            } else {
                                cal_sx.set_target(tx);
                                cal_sy.set_target(ty);
                                if cal_sx.step(dt, 0.25) {
                                    cal_dirty = true;
                                }
                                if cal_sy.step(dt, 0.25) {
                                    cal_dirty = true;
                                }
                            }
                            sel_visible = true;
                            break;
                        }
                    }
                    if sel_visible {
                        let sel_r = D2D_RECT_F {
                            left: cal_sx.value + ms_x,
                            top: cal_sy.value,
                            right: cal_sx.value + ms_x + 34.0,
                            bottom: cal_sy.value + 33.0,
                        };
                        draw_rounded_box(rt, sel_r, 8.0, cal_sel_bg, None);
                    }

                    for idx in 0..42 {
                        let d = start + chrono::Duration::days(idx);
                        let row = (idx / 7) as f32;
                        let col = (idx % 7) as f32;
                        let cx = 122.0 + col * 36.0 + ms_x;
                        let cy = 40.0 + row * 36.0;
                        let cell = D2D_RECT_F { left: cx, top: cy, right: cx + 34.0, bottom: cy + 33.0 };
                        let in_month = d.month() == self.cal_month;
                        let is_sel = d == self.selected_date;
                        let hol_name = if cfg.clock.show_holidays {
                            reminders::cn_holiday_name(d)
                        } else {
                            None
                        };
                        let day_status = if cfg.clock.show_holidays {
                            reminders::cn_day_status(d)
                        } else {
                            None
                        };
                        let is_hol = hol_name.is_some();
                        let dstr = d.format("%Y-%m-%d").to_string();
                        let has_rem = rem_dates.contains(&dstr);

                        if !is_sel && rect_contains(cell, hx, hy) {
                            draw_rounded_box(rt, cell, 8.0, cal_hov_bg, None);
                        }

                        let tcol = if is_sel {
                            cal_sel_fg
                        } else if !in_month {
                            if is_hol { cal_hol_col(0.45) } else { cal_fg(0.28) }
                        } else if is_hol {
                            cal_hol_col(0.98)
                        } else {
                            cal_fg(0.92)
                        };

                        if let Some(hol) = hol_name {
                            let num_right = if day_status.is_some() { cx + 28.0 } else { cx + 34.0 };
                            draw_text(
                                rt,
                                &d.day().to_string(),
                                &fmt_ui_c,
                                D2D_RECT_F { left: cx, top: cy + 1.0, right: num_right, bottom: cy + 18.0 },
                                tcol,
                            );
                            let short_hol: String = hol.chars().take(3).collect();
                            let hcol = if is_sel {
                                if p_pol > 0.5 { rgba(255, 200, 205, 0.96) } else { rgba(20, 22, 30, 0.85) }
                            } else if !in_month {
                                cal_hol_col(0.68)
                            } else {
                                cal_hol_col(0.96)
                            };
                            draw_text(
                                rt,
                                &short_hol,
                                &fmt_hol,
                                D2D_RECT_F { left: cx - 1.0, top: cy + 18.0, right: cx + 35.0, bottom: cy + 32.0 },
                                hcol,
                            );
                        } else if let Some(st) = day_status {
                            draw_text(
                                rt,
                                &d.day().to_string(),
                                &fmt_ui_c,
                                D2D_RECT_F { left: cx, top: cy + 1.0, right: cx + 34.0, bottom: cy + 18.0 },
                                tcol,
                            );
                            let (badge, bcol) = match st {
                                reminders::CnDayStatus::Rest => (
                                    "休",
                                    if is_sel {
                                        if p_pol > 0.5 { rgba(140, 245, 200, 0.98) } else { rgba(16, 130, 90, 0.95) }
                                    } else if !in_month {
                                        cal_rest_col(0.72)
                                    } else {
                                        cal_rest_col(0.98)
                                    },
                                ),
                                reminders::CnDayStatus::Work => (
                                    "班",
                                    if is_sel {
                                        if p_pol > 0.5 { rgba(255, 215, 110, 0.98) } else { rgba(180, 110, 10, 0.95) }
                                    } else if !in_month {
                                        cal_work_col(0.72)
                                    } else {
                                        cal_work_col(0.98)
                                    },
                                ),
                            };
                            draw_text(
                                rt,
                                badge,
                                &fmt_hol,
                                D2D_RECT_F { left: cx - 1.0, top: cy + 18.0, right: cx + 35.0, bottom: cy + 32.0 },
                                bcol,
                            );
                        } else {
                            draw_text(rt, &d.day().to_string(), &fmt_ui_c, cell, tcol);
                        }

                        // If a festival day is ALSO a statutory rest/work day, show tiny corner badge
                        if is_hol {
                            if let Some(st) = day_status {
                                let (badge, bcol) = match st {
                                    reminders::CnDayStatus::Rest => (
                                        "休",
                                        if is_sel {
                                            if p_pol > 0.5 { rgba(140, 245, 200, 0.98) } else { rgba(16, 130, 90, 0.95) }
                                        } else if !in_month {
                                            cal_rest_col(0.72)
                                        } else {
                                            cal_rest_col(0.98)
                                        },
                                    ),
                                    reminders::CnDayStatus::Work => (
                                        "班",
                                        if is_sel {
                                            if p_pol > 0.5 { rgba(255, 215, 110, 0.98) } else { rgba(180, 110, 10, 0.95) }
                                        } else if !in_month {
                                            cal_work_col(0.72)
                                        } else {
                                            cal_work_col(0.98)
                                        },
                                    ),
                                };
                                draw_text(
                                    rt,
                                    badge,
                                    &fmt_hol,
                                    D2D_RECT_F { left: cx + 23.0, top: cy + 1.0, right: cx + 35.0, bottom: cy + 13.0 },
                                    bcol,
                                );
                            }
                        }

                        if has_rem {
                            let dot = if is_sel { rgba(20, 22, 30, 0.9) } else { rgba(255, 154, 162, 1.0) };
                            if is_hol || day_status.is_some() {
                                draw_circle(rt, cx + 5.5, cy + 5.5, 2.2, dot);
                            } else {
                                draw_circle(rt, cx + 17.0, cy + 27.5, 2.2, dot);
                            }
                        }
                        new_hits.push(HitZone { rect: cell, tag: format!("cal_day:{dstr}") });
                    }

                    // Bottom reminders for selected date
                    let sel_str = self.selected_date.format("%Y-%m-%d").to_string();
                    let rems = reminders::list_for_date(&sel_str);
                    if !rems.is_empty() {
                        draw_text(rt, &format!("{sel_str} 备忘"), &fmt_small, D2D_RECT_F { left: 14.0, top: 262.0, right: w - 14.0, bottom: 282.0 }, rgba(245, 247, 250, 0.65));
                        for (i, r) in rems.iter().take(4).enumerate() {
                            let ry = 286.0 + i as f32 * 30.0;
                            let row_r = D2D_RECT_F { left: 14.0, top: ry, right: w - 14.0, bottom: ry + 26.0 };
                            draw_rounded_box(rt, row_r, 7.0, rgba(255, 255, 255, 0.08), None);
                            let chk_r = D2D_RECT_F { left: 18.0, top: ry + 3.0, right: 38.0, bottom: ry + 23.0 };
                            draw_rounded_box(rt, chk_r, 5.0, if r.done { rgba(245, 247, 250, 0.95) } else { rgba(255, 255, 255, 0.12) }, None);
                            if r.done {
                                draw_text(rt, "✓", &fmt_ui_c, chk_r, rgba(20, 22, 30, 1.0));
                            }
                            let label = if r.time.is_empty() { r.text.clone() } else { format!("{} {}", r.time, r.text) };
                            draw_text(rt, &label, &fmt_small, D2D_RECT_F { left: 46.0, top: ry + 4.0, right: w - 62.0, bottom: ry + 24.0 }, if r.done { rgba(245, 247, 250, 0.42) } else { rgba(245, 247, 250, 0.95) });
                            let del_r = D2D_RECT_F { left: w - 58.0, top: ry + 3.0, right: w - 18.0, bottom: ry + 23.0 };
                            draw_rounded_box(rt, del_r, 5.0, rgba(255, 154, 162, 0.18), None);
                            draw_text(rt, "删除", &fmt_small_c, del_r, rgba(255, 154, 162, 0.96));
                            new_hits.push(HitZone { rect: chk_r, tag: format!("rem_toggle:{}", r.id) });
                            new_hits.push(HitZone { rect: del_r, tag: format!("rem_del:{}", r.id) });
                        }
                    }
                }
                PopupKind::AddReminder(date_str) => {
                    let fmt_rem_ico = d2d.make_format("JetBrainsMono NFP", 13.0, FontWeight::Normal, TextAlign::Center, false);
                    let rem_fg = |a: f32| {
                        let r = lerp_c(245.0, 24.0).round() as u8;
                        let g = lerp_c(247.0, 26.0).round() as u8;
                        let b = lerp_c(250.0, 36.0).round() as u8;
                        rgba(r, g, b, a)
                    };
                    let field_bg = if p_pol > 0.5 { rgba(0, 0, 0, 0.06) } else { rgba(255, 255, 255, 0.08) };
                    let field_bd = if p_pol > 0.5 { rgba(0, 0, 0, 0.14) } else { rgba(255, 255, 255, 0.16) };
                    let focus_bd = if p_pol > 0.5 { rgba(28, 30, 42, 0.72) } else { rgba(255, 255, 255, 0.65) };
                    let chip_bg = if p_pol > 0.5 { rgba(0, 0, 0, 0.07) } else { rgba(255, 255, 255, 0.10) };
                    let pri_bg = if p_pol > 0.5 { rgba(28, 30, 42, 0.92) } else { rgba(245, 247, 250, 0.94) };
                    let pri_fg = if p_pol > 0.5 { rgba(255, 255, 255, 0.98) } else { rgba(20, 22, 30, 1.0) };

                    // Header: Title + rounded date badge
                    draw_text(rt, "新建备忘", &fmt_title, D2D_RECT_F { left: 18.0, top: 14.0, right: 160.0, bottom: 38.0 }, rem_fg(0.96));
                    let badge_r = D2D_RECT_F { left: w - 114.0, top: 15.0, right: w - 18.0, bottom: 37.0 };
                    draw_rounded_box(rt, badge_r, 8.0, chip_bg, None);
                    draw_text(rt, date_str, &fmt_small_c, badge_r, rem_fg(0.80));

                    // Field 1: Reminder text
                    let f1 = D2D_RECT_F { left: 18.0, top: 48.0, right: w - 18.0, bottom: 84.0 };
                    let f1_active = !self.add_rem_focus_time;
                    draw_rounded_box(rt, f1, 10.0, field_bg, Some((if f1_active { focus_bd } else { field_bd }, if f1_active { 1.3 } else { 1.0 })));
                    draw_text(rt, "\u{f044}", &fmt_rem_ico, D2D_RECT_F { left: 22.0, top: 48.0, right: 48.0, bottom: 84.0 }, rem_fg(if f1_active { 0.88 } else { 0.50 }));
                    let t1_x = 48.0f32;
                    if self.add_rem_text.is_empty() {
                        draw_text(rt, "输入备忘内容…", &fmt_ui, D2D_RECT_F { left: t1_x, top: 48.0, right: w - 26.0, bottom: 84.0 }, rem_fg(0.42));
                    } else {
                        draw_text(rt, &self.add_rem_text, &fmt_ui, D2D_RECT_F { left: t1_x, top: 48.0, right: w - 26.0, bottom: 84.0 }, rem_fg(0.95));
                    }

                    // Field 2: Time input
                    let f2 = D2D_RECT_F { left: 18.0, top: 94.0, right: w - 18.0, bottom: 130.0 };
                    let f2_active = self.add_rem_focus_time;
                    draw_rounded_box(rt, f2, 10.0, field_bg, Some((if f2_active { focus_bd } else { field_bd }, if f2_active { 1.3 } else { 1.0 })));
                    draw_text(rt, "\u{f017}", &fmt_rem_ico, D2D_RECT_F { left: 22.0, top: 94.0, right: 48.0, bottom: 130.0 }, rem_fg(if f2_active { 0.88 } else { 0.50 }));
                    if self.add_rem_time.is_empty() {
                        draw_text(rt, "提醒时间 HH:MM（可选）", &fmt_ui, D2D_RECT_F { left: t1_x, top: 94.0, right: w - 26.0, bottom: 130.0 }, rem_fg(0.42));
                    } else {
                        draw_text(rt, &self.add_rem_time, &fmt_ui, D2D_RECT_F { left: t1_x, top: 94.0, right: w - 26.0, bottom: 130.0 }, rem_fg(0.95));
                    }

                    // Smooth blinking caret in active field
                    let blink_phase = ((self.rem_caret_t0.elapsed().as_secs_f32() * std::f32::consts::PI * 2.0) / 1.06).cos();
                    let caret_a = if blink_phase >= -0.15 { 0.90 } else { 0.0 };
                    if caret_a > 0.01 {
                        let (active_str, cy_top) = if f1_active { (&self.add_rem_text, 57.0) } else { (&self.add_rem_time, 103.0) };
                        let tw = if active_str.is_empty() { 0.0 } else { d2d.measure_text(active_str, &fmt_ui, w - 76.0).0 };
                        let cx = (t1_x + tw + 1.0).min(w - 28.0);
                        draw_rounded_box(rt, D2D_RECT_F { left: cx, top: cy_top, right: cx + 1.6, bottom: cy_top + 18.0 }, 0.8, rem_fg(caret_a), None);
                    }

                    new_hits.push(HitZone { rect: f1, tag: "rem_focus_text".into() });
                    new_hits.push(HitZone { rect: f2, tag: "rem_focus_time".into() });

                    // Quick time preset chips
                    let presets = ["09:00", "14:00", "18:00", "20:00"];
                    let chip_w = 56.0f32;
                    for (i, p_str) in presets.iter().enumerate() {
                        let cx = 18.0 + i as f32 * (chip_w + 8.0);
                        let cr = D2D_RECT_F { left: cx, top: 138.0, right: cx + chip_w, bottom: 162.0 };
                        let is_picked = self.add_rem_time == *p_str;
                        let bg = if is_picked { pri_bg } else if rect_contains(cr, hx, hy) { field_bd } else { chip_bg };
                        draw_rounded_box(rt, cr, 7.0, bg, None);
                        draw_text(rt, p_str, &fmt_small_c, cr, if is_picked { pri_fg } else { rem_fg(0.80) });
                        new_hits.push(HitZone { rect: cr, tag: format!("rem_preset:{p_str}") });
                    }

                    // Footer buttons
                    let cancel_r = D2D_RECT_F { left: w - 172.0, top: h - 46.0, right: w - 104.0, bottom: h - 14.0 };
                    let save_r = D2D_RECT_F { left: w - 96.0, top: h - 46.0, right: w - 18.0, bottom: h - 14.0 };
                    draw_rounded_box(rt, cancel_r, 9.0, if rect_contains(cancel_r, hx, hy) { field_bd } else { chip_bg }, None);
                    draw_rounded_box(rt, save_r, 9.0, pri_bg, None);
                    draw_text(rt, "取消", &fmt_ui_c, cancel_r, rem_fg(0.88));
                    draw_text(rt, "保存", &fmt_ui_c, save_r, pri_fg);
                    new_hits.push(HitZone { rect: cancel_r, tag: "rem_cancel".into() });
                    new_hits.push(HitZone { rect: save_r, tag: format!("rem_save:{date_str}") });
                }
                PopupKind::Volume => {
                    let vol = system_info::get_volume_state();
                    let fmt_spkr = d2d.make_format("JetBrainsMono NFP", 15.0, FontWeight::Normal, TextAlign::Center, false);
                    let fmt_pct = d2d.make_format("JetBrainsMono NFP", 12.0, FontWeight::SemiBold, TextAlign::Right, false);

                    let mute_r = D2D_RECT_F { left: 14.0, top: 18.0, right: 44.0, bottom: 48.0 };
                    let mute_hov = rect_contains(mute_r, hx, hy);
                    draw_rounded_box(
                        rt,
                        mute_r,
                        8.0,
                        if vol.muted {
                            rgba(255, 154, 162, 0.22)
                        } else if mute_hov {
                            rgba(255, 255, 255, 0.14)
                        } else {
                            rgba(255, 255, 255, 0.06)
                        },
                        None,
                    );
                    let spkr_glyph = if vol.muted || vol.level == 0 {
                        "\u{eee8}"
                    } else if vol.level < 40 {
                        "\u{f026}"
                    } else if vol.level < 75 {
                        "\u{f027}"
                    } else {
                        "\u{f028}"
                    };
                    draw_text(
                        rt,
                        spkr_glyph,
                        &fmt_spkr,
                        mute_r,
                        if vol.muted { rgba(255, 154, 162, 0.98) } else { rgba(245, 247, 250, 0.96) },
                    );
                    new_hits.push(HitZone { rect: mute_r, tag: "vol_mute".into() });

                    let sl_left = 56.0f32;
                    let sl_right = w - 58.0;
                    let sl_w = (sl_right - sl_left).max(40.0);
                    let track = D2D_RECT_F { left: sl_left, top: 30.5, right: sl_right, bottom: 35.5 };
                    draw_rounded_box(rt, track, 2.5, rgba(255, 255, 255, 0.16), None);
                    let fill_w = sl_w * (vol.level as f32 / 100.0);
                    draw_rounded_box(
                        rt,
                        D2D_RECT_F { left: sl_left, top: 30.5, right: sl_left + fill_w, bottom: 35.5 },
                        2.5,
                        if vol.muted { rgba(245, 247, 250, 0.45) } else { rgba(245, 247, 250, 0.95) },
                        None,
                    );
                    draw_circle(rt, sl_left + fill_w, 33.0, 6.0, rgba(255, 255, 255, 1.0));
                    new_hits.push(HitZone {
                        rect: D2D_RECT_F { left: sl_left - 6.0, top: 18.0, right: sl_right + 6.0, bottom: 48.0 },
                        tag: "vol_slider".into(),
                    });

                    draw_text(
                        rt,
                        &format!("{}%", vol.level),
                        &fmt_pct,
                        D2D_RECT_F { left: w - 54.0, top: 18.0, right: w - 14.0, bottom: 48.0 },
                        rgba(245, 247, 250, 0.92),
                    );

                    if !self.audio_devices.is_empty() {
                        draw_rounded_box(
                            rt,
                            D2D_RECT_F { left: 16.0, top: 62.0, right: w - 16.0, bottom: 63.0 },
                            0.5,
                            rgba(255, 255, 255, 0.08),
                            None,
                        );
                        for (i, dev) in self.audio_devices.iter().take(6).enumerate() {
                            let ry = 74.0 + i as f32 * 34.0;
                            let dr = D2D_RECT_F { left: 12.0, top: ry, right: w - 12.0, bottom: ry + 30.0 };
                            let hov = rect_contains(dr, hx, hy);
                            draw_rounded_box(
                                rt,
                                dr,
                                8.0,
                                if dev.active {
                                    rgba(255, 255, 255, 0.14)
                                } else if hov {
                                    rgba(255, 255, 255, 0.08)
                                } else {
                                    rgba(255, 255, 255, 0.0)
                                },
                                None,
                            );
                            if dev.active {
                                draw_circle(rt, 24.0, ry + 15.0, 3.2, rgba(255, 154, 162, 0.98));
                            } else {
                                draw_circle(rt, 24.0, ry + 15.0, 2.5, rgba(255, 255, 255, 0.22));
                            }
                            draw_text(
                                rt,
                                &dev.name,
                                &fmt_ui,
                                D2D_RECT_F { left: 36.0, top: ry, right: w - 18.0, bottom: ry + 30.0 },
                                if dev.active { rgba(255, 255, 255, 0.98) } else { rgba(245, 247, 250, 0.72) },
                            );
                            new_hits.push(HitZone { rect: dr, tag: format!("vol_dev:{i}") });
                        }
                    }
                }
                PopupKind::Notifications => {
                    let ntf_fg = |a: f32| {
                        let r = lerp_c(245.0, 24.0).round() as u8;
                        let g = lerp_c(247.0, 26.0).round() as u8;
                        let b = lerp_c(250.0, 36.0).round() as u8;
                        rgba(r, g, b, a)
                    };
                    let ntf_card_bg = |ga: f32| {
                        if p_pol > 0.5 { rgba(0, 0, 0, 0.06 * ga) } else { rgba(255, 255, 255, 0.08 * ga) }
                    };
                    let ntf_card_bd = |ga: f32| {
                        if p_pol > 0.5 { rgba(255, 255, 255, 0.52 * ga) } else { rgba(255, 255, 255, 0.10 * ga) }
                    };
                    let ntf_hov = if p_pol > 0.5 { rgba(0, 0, 0, 0.08) } else { rgba(255, 255, 255, 0.12) };
                    let ntf_del_col = if p_pol > 0.5 { rgba(205, 52, 72, 0.96) } else { rgba(255, 154, 162, 0.98) };

                    draw_text(rt, "通知中心", &fmt_title, D2D_RECT_F { left: 16.0, top: 12.0, right: w - 54.0, bottom: 38.0 }, ntf_fg(0.96));
                    let clr_r = D2D_RECT_F { left: w - 42.0, top: 11.0, right: w - 14.0, bottom: 37.0 };
                    let clr_hov = rect_contains(clr_r, hx, hy);
                    let fmt_trash = d2d.make_format("JetBrainsMono NFP", 14.0, FontWeight::Normal, TextAlign::Center, false);
                    draw_rounded_box(
                        rt,
                        clr_r,
                        8.0,
                        if clr_hov { rgba(255, 120, 130, 0.24) } else { ntf_card_bg(1.0) },
                        None,
                    );
                    draw_text(
                        rt,
                        "\u{f1f8}",
                        &fmt_trash,
                        clr_r,
                        if clr_hov { ntf_del_col } else { ntf_fg(0.86) },
                    );
                    new_hits.push(HitZone { rect: clr_r, tag: "notif_clear".into() });

                    let list = notifs.snapshot();
                    if list.is_empty() {
                        draw_text(rt, "暂无新通知", &fmt_ui_c, D2D_RECT_F { left: 16.0, top: 150.0, right: w - 16.0, bottom: 190.0 }, ntf_fg(0.52));
                    } else {
                        let mut groups: Vec<(String, Vec<&NotifItem>)> = Vec::new();
                        for n in &list {
                            if let Some(g) = groups.iter_mut().find(|(name, _)| *name == n.app_name) {
                                g.1.push(n);
                            } else {
                                groups.push((n.app_name.clone(), vec![n]));
                            }
                        }

                        let mut target_cy = 48.0f32;
                        for (app_name, items) in groups {
                            let shown = items.len().min(4);
                            let card_h = 34.0 + shown as f32 * 28.0 + 6.0;
                            if target_cy + card_h > h - 10.0 {
                                break;
                            }
                            let sp_gy = n_gy
                                .entry(app_name.clone())
                                .or_insert_with(|| Spring::smooth(target_cy));
                            sp_gy.set_target(target_cy);
                            if sp_gy.step(dt, 0.4) {
                                n_dirty = true;
                            }
                            let cy = sp_gy.value;

                            // If every item in this group is exiting, slide the entire card right + fade
                            let all_exiting = items.iter().all(|it| n_exit.contains_key(&it.id));
                            let group_slide = if all_exiting {
                                items
                                    .iter()
                                    .filter_map(|it| n_exit.get(&it.id).map(|s| s.value))
                                    .fold(0.0f32, f32::max)
                            } else {
                                0.0
                            };
                            let gx_off = group_slide * (w - 20.0);
                            let ga = (1.0 - group_slide).clamp(0.0, 1.0);

                            let cr = D2D_RECT_F {
                                left: 14.0 + gx_off,
                                top: cy,
                                right: w - 14.0 + gx_off,
                                bottom: cy + card_h,
                            };
                            draw_rounded_box(
                                rt,
                                cr,
                                10.0,
                                ntf_card_bg(ga),
                                Some((ntf_card_bd(ga), 1.0)),
                            );

                            let fallback_ic = if items[0].icon.is_none() {
                                self.apps
                                    .iter()
                                    .find(|a| a.name.eq_ignore_ascii_case(&app_name))
                                    .and_then(|a| get_app_icon_cached(&a.path))
                            } else {
                                None
                            };
                            let g_icon = items[0].icon.as_ref().or(fallback_ic.as_deref());
                            let name_left = if let Some(ic) = g_icon {
                                if ga > 0.25 {
                                    draw_bgra_image(
                                        rt,
                                        ic,
                                        D2D_RECT_F {
                                            left: 22.0 + gx_off,
                                            top: cy + 8.0,
                                            right: 42.0 + gx_off,
                                            bottom: cy + 28.0,
                                        },
                                    );
                                }
                                48.0 + gx_off
                            } else {
                                24.0 + gx_off
                            };

                            let hdr_label = if items.len() > 1 {
                                format!("{}  ({})", app_name, items.len())
                            } else {
                                app_name.clone()
                            };
                            draw_text(
                                rt,
                                &hdr_label,
                                &fmt_ui,
                                D2D_RECT_F { left: name_left, top: cy + 6.0, right: w - 44.0 + gx_off, bottom: cy + 28.0 },
                                ntf_fg(0.96 * ga),
                            );

                            let gx_r = D2D_RECT_F { left: w - 40.0 + gx_off, top: cy + 7.0, right: w - 20.0 + gx_off, bottom: cy + 27.0 };
                            if rect_contains(gx_r, hx, hy) && !all_exiting {
                                draw_rounded_box(rt, gx_r, 5.0, ntf_hov, None);
                            }
                            draw_text(rt, "×", &fmt_ui_c, gx_r, ntf_fg(0.70 * ga));
                            if !all_exiting {
                                new_hits.push(HitZone { rect: gx_r, tag: format!("notif_del_app:{app_name}") });
                            }

                            for (idx, n) in items.iter().take(shown).enumerate() {
                                let row_slide = if all_exiting {
                                    0.0
                                } else {
                                    n_exit.get(&n.id).map(|s| s.value).unwrap_or(0.0)
                                };
                                let rx_off = gx_off + row_slide * (w - 30.0);
                                let ra = (ga * (1.0 - row_slide)).clamp(0.0, 1.0);
                                let ry = cy + 34.0 + idx as f32 * 28.0;
                                let rr = D2D_RECT_F { left: 20.0 + rx_off, top: ry, right: w - 20.0 + rx_off, bottom: ry + 24.0 };
                                let rhov = rect_contains(rr, hx, hy) && row_slide == 0.0 && !all_exiting;
                                if rhov {
                                    draw_rounded_box(rt, rr, 6.0, ntf_hov, None);
                                }
                                let line = if !n.title.is_empty()
                                    && !n.title.eq_ignore_ascii_case(&app_name)
                                    && !n.body.is_empty()
                                {
                                    format!("{} — {}", n.title, n.body)
                                } else if !n.body.is_empty() {
                                    n.body.clone()
                                } else {
                                    n.title.clone()
                                };
                                draw_text(
                                    rt,
                                    &line,
                                    &fmt_small,
                                    D2D_RECT_F { left: 26.0 + rx_off, top: ry, right: w - 40.0 + rx_off, bottom: ry + 24.0 },
                                    ntf_fg(0.76 * ra),
                                );
                                if rhov {
                                    draw_text(
                                        rt,
                                        "×",
                                        &fmt_small_c,
                                        D2D_RECT_F { left: w - 38.0 + rx_off, top: ry, right: w - 22.0 + rx_off, bottom: ry + 24.0 },
                                        ntf_fg(0.75),
                                    );
                                }
                                if row_slide == 0.0 && !all_exiting {
                                    let del_r = D2D_RECT_F { left: w - 38.0 + rx_off, top: ry, right: w - 20.0 + rx_off, bottom: ry + 24.0 };
                                    let open_r = D2D_RECT_F { left: 20.0 + rx_off, top: ry, right: w - 38.0 + rx_off, bottom: ry + 24.0 };
                                    new_hits.push(HitZone { rect: del_r, tag: format!("notif_del:{}", n.id) });
                                    new_hits.push(HitZone { rect: open_r, tag: format!("notif_open:{}", n.id) });
                                }
                            }

                            target_cy += card_h + 10.0;
                        }
                    }
                }
                PopupKind::Media => {
                    let ms = media.snapshot();
                    let text_left = if let Some(ref cov) = ms.cover {
                        draw_bgra_image(
                            rt,
                            cov,
                            D2D_RECT_F { left: 16.0, top: 16.0, right: 82.0, bottom: 82.0 },
                        );
                        94.0
                    } else {
                        18.0
                    };
                    draw_text(rt, if ms.title.is_empty() { "当前无媒体播放" } else { &ms.title }, &fmt_title, D2D_RECT_F { left: text_left, top: 18.0, right: w - 16.0, bottom: 44.0 }, rgba(255, 255, 255, 1.0));
                    draw_text(rt, &ms.artist, &fmt_ui, D2D_RECT_F { left: text_left, top: 46.0, right: w - 16.0, bottom: 70.0 }, rgba(245, 247, 250, 0.72));

                    let has_timeline = ms.duration_ms > 0;
                    let btn_top = if has_timeline {
                        let pos_ms = ms.current_position_ms();
                        let dur_ms = ms.duration_ms;
                        let fmt_mmss = |ms_val: i64| -> String {
                            let s = (ms_val / 1000).max(0);
                            format!("{:02}:{:02}", s / 60, s % 60)
                        };
                        let sl_l = 56.0f32;
                        let sl_r = w - 56.0;
                        let sl_w = (sl_r - sl_l).max(40.0);
                        let ratio = (pos_ms as f32 / dur_ms as f32).clamp(0.0, 1.0);
                        draw_text(rt, &fmt_mmss(pos_ms), &fmt_small_c, D2D_RECT_F { left: 12.0, top: 96.0, right: 52.0, bottom: 114.0 }, rgba(245, 247, 250, 0.65));
                        draw_text(rt, &fmt_mmss(dur_ms), &fmt_small_c, D2D_RECT_F { left: w - 52.0, top: 96.0, right: w - 12.0, bottom: 114.0 }, rgba(245, 247, 250, 0.65));
                        draw_rounded_box(rt, D2D_RECT_F { left: sl_l, top: 103.0, right: sl_r, bottom: 107.0 }, 2.0, rgba(255, 255, 255, 0.18), None);
                        let fw = sl_w * ratio;
                        draw_rounded_box(rt, D2D_RECT_F { left: sl_l, top: 103.0, right: sl_l + fw, bottom: 107.0 }, 2.0, rgba(245, 247, 250, 0.94), None);
                        draw_circle(rt, sl_l + fw, 105.0, 5.5, rgba(255, 255, 255, 1.0));
                        new_hits.push(HitZone {
                            rect: D2D_RECT_F { left: sl_l - 6.0, top: 92.0, right: sl_r + 6.0, bottom: 118.0 },
                            tag: "media_seek".into(),
                        });
                        132.0
                    } else {
                        draw_text(
                            rt,
                            "当前播放器未开放进度条接口",
                            &fmt_small_c,
                            D2D_RECT_F { left: 16.0, top: 96.0, right: w - 16.0, bottom: 114.0 },
                            rgba(245, 247, 250, 0.42),
                        );
                        126.0
                    };

                    let btns = [("media_prev", "\u{f048}"), ("media_play", if ms.is_playing { "\u{f04c}" } else { "\u{f04b}" }), ("media_next", "\u{f051}")];
                    for (i, (tag, glyph)) in btns.iter().enumerate() {
                        let bx = 66.0 + i as f32 * 76.0;
                        let br = D2D_RECT_F { left: bx, top: btn_top, right: bx + 56.0, bottom: btn_top + 38.0 };
                        draw_rounded_box(rt, br, 10.0, if rect_contains(br, hx, hy) { rgba(255, 255, 255, 0.20) } else { rgba(255, 255, 255, 0.10) }, None);
                        draw_text(rt, glyph, &fmt_icon, br, rgba(255, 255, 255, 0.95));
                        new_hits.push(HitZone { rect: br, tag: (*tag).into() });
                    }
                }
                PopupKind::Power => {
                    let cards = [
                        ("pwr_shutdown", "\u{f011}", "关机", true),
                        ("pwr_restart", "\u{ead2}", "重启", false),
                        ("pwr_signout", "\u{f0343}", "注销", false),
                        ("pwr_hibernate", "\u{f28e}", "休眠", false),
                        ("pwr_sleep", "\u{23fe}", "睡眠", false),
                        ("pwr_cancel", "\u{f00d}", "取消", false),
                    ];
                    for (i, (tag, icon, label, danger)) in cards.iter().enumerate() {
                        let col = (i % 3) as f32;
                        let row = (i / 3) as f32;
                        let cx = 18.0 + col * 150.0;
                        let cy = 18.0 + row * 120.0;
                        let r = D2D_RECT_F { left: cx, top: cy, right: cx + 140.0, bottom: cy + 108.0 };
                        let hov = rect_contains(r, hx, hy);
                        draw_rounded_box(
                            rt,
                            r,
                            14.0,
                            if hov { rgba(255, 255, 255, 0.16) } else { rgba(255, 255, 255, 0.08) },
                            Some((if hov { rgba(255, 255, 255, 0.36) } else { rgba(255, 255, 255, 0.14) }, 1.0)),
                        );
                        let ic = if *danger { rgba(255, 154, 162, 1.0) } else { rgba(245, 247, 250, 0.96) };
                        draw_text(rt, icon, &fmt_icon, D2D_RECT_F { left: cx, top: cy + 18.0, right: cx + 140.0, bottom: cy + 62.0 }, ic);
                        draw_text(rt, label, &fmt_ui_c, D2D_RECT_F { left: cx, top: cy + 66.0, right: cx + 140.0, bottom: cy + 94.0 }, rgba(245, 247, 250, 0.92));
                        new_hits.push(HitZone { rect: r, tag: (*tag).into() });
                    }
                }
                PopupKind::ContextMenu => {
                    let items = [
                        ("ctx_settings", "设置…"),
                        ("ctx_taskmgr", "任务管理器"),
                        ("ctx_reload", "重载状态栏"),
                        ("ctx_restore", if cfg.hide_native_taskbar { "恢复原生任务栏" } else { "隐藏原生任务栏" }),
                        ("ctx_exit", "退出"),
                    ];
                    for (i, (tag, label)) in items.iter().enumerate() {
                        let ry = 10.0 + i as f32 * 32.0;
                        let r = D2D_RECT_F { left: 8.0, top: ry, right: w - 8.0, bottom: ry + 28.0 };
                        if rect_contains(r, hx, hy) {
                            draw_rounded_box(rt, r, 7.0, rgba(255, 255, 255, 0.15), None);
                        }
                        draw_text(rt, label, &fmt_ui, D2D_RECT_F { left: 18.0, top: ry, right: w - 14.0, bottom: ry + 28.0 }, rgba(245, 247, 250, 0.94));
                        new_hits.push(HitZone { rect: r, tag: (*tag).into() });
                    }
                }
                PopupKind::ControlCenter => {
                    let st = cc.snapshot();
                    let vol = system_info::get_volume_state();
                    let fmt_cc_ico = d2d.make_format("JetBrainsMono NFP", 14.0, FontWeight::Normal, TextAlign::Center, false);

                    // Advance smooth springs for Control Center page slide & sliders
                    cc_page_sp.set_target(if self.cc_page == CcPage::Main { 0.0 } else { 1.0 });
                    if cc_page_sp.step(dt, 0.005) {
                        cc_dirty = true;
                    }
                    cc_vol_sp.set_target(vol.level as f32);
                    if cc_vol_sp.step(dt, 0.25) {
                        cc_dirty = true;
                    }
                    cc_bright_sp.set_target(st.brightness as f32);
                    if cc_bright_sp.step(dt, 0.25) {
                        cc_dirty = true;
                    }
                    let page_p = cc_page_sp.value.clamp(0.0, 1.0);
                    let sub_x = (1.0 - page_p) * 26.0;
                    let main_x = -page_p * 26.0;

                    let cc_fg = |a: f32| {
                        let r = lerp_c(245.0, 24.0).round() as u8;
                        let g = lerp_c(247.0, 26.0).round() as u8;
                        let b = lerp_c(250.0, 36.0).round() as u8;
                        rgba(r, g, b, a)
                    };
                    let tile_off_bg = if p_pol > 0.5 { rgba(0, 0, 0, 0.08) } else { rgba(255, 255, 255, 0.10) };
                    let tile_on_bg = if p_pol > 0.5 { rgba(28, 30, 42, 0.90) } else { rgba(245, 247, 250, 0.94) };
                    let tile_on_fg = if p_pol > 0.5 { rgba(255, 255, 255, 0.98) } else { rgba(20, 22, 30, 1.0) };
                    let track_bg = if p_pol > 0.5 { rgba(0, 0, 0, 0.14) } else { rgba(255, 255, 255, 0.20) };
                    let fill_col = if p_pol > 0.5 { rgba(28, 30, 42, 0.90) } else { rgba(245, 247, 250, 0.94) };
                    let div_col = if p_pol > 0.5 { rgba(0, 0, 0, 0.08) } else { rgba(255, 255, 255, 0.10) };

                    match self.cc_page {
                        CcPage::Network => {
                            let sx = sub_x;
                            let back_r = D2D_RECT_F { left: 10.0 + sx, top: 12.0, right: 38.0 + sx, bottom: 38.0 };
                            if rect_contains(back_r, hx, hy) {
                                draw_rounded_box(rt, back_r, 8.0, tile_off_bg, None);
                            }
                            draw_text(rt, "‹", &fmt_title, back_r, cc_fg(0.92));
                            new_hits.push(HitZone { rect: back_r, tag: "cc_back".into() });
                            draw_text(rt, "网络", &fmt_title, D2D_RECT_F { left: 42.0 + sx, top: 14.0, right: w - 70.0 + sx, bottom: 38.0 }, cc_fg(0.95));
                            if st.wifi_available {
                                draw_toggle_switch_t(rt, w - 54.0 + sx, 17.0, step_switch("cc_net_sw", st.wifi_on));
                                new_hits.push(HitZone { rect: D2D_RECT_F { left: w - 62.0, top: 12.0, right: w - 12.0, bottom: 38.0 }, tag: "cc_net".into() });
                            }

                            let mut ry = 48.0f32;
                            if st.ethernet_connected {
                                let er = D2D_RECT_F { left: 14.0 + sx, top: ry, right: w - 14.0 + sx, bottom: ry + 32.0 };
                                draw_rounded_box(rt, er, 9.0, tile_off_bg, None);
                                draw_circle(rt, 28.0 + sx, ry + 16.0, 3.4, rgba(52, 211, 153, 0.98));
                                draw_text(rt, "有线网络 · 已连接", &fmt_ui, D2D_RECT_F { left: 40.0 + sx, top: ry, right: w - 20.0 + sx, bottom: ry + 32.0 }, cc_fg(0.92));
                                ry += 38.0;
                            }
                            if !st.wifi_available {
                                draw_text(rt, "未检测到 Wi-Fi 网卡", &fmt_small, D2D_RECT_F { left: 18.0 + sx, top: ry + 8.0, right: w - 18.0 + sx, bottom: ry + 32.0 }, cc_fg(0.58));
                            } else if !st.wifi_on {
                                draw_text(rt, "Wi-Fi 已关闭", &fmt_small, D2D_RECT_F { left: 18.0 + sx, top: ry + 8.0, right: w - 18.0 + sx, bottom: ry + 32.0 }, cc_fg(0.58));
                            } else if st.wifi_networks.is_empty() {
                                draw_text(rt, "正在扫描 Wi-Fi 网络...", &fmt_small, D2D_RECT_F { left: 18.0 + sx, top: ry + 8.0, right: w - 18.0 + sx, bottom: ry + 32.0 }, cc_fg(0.58));
                            } else {
                                let max_rows = ((h - ry - 44.0) / 34.0).floor().max(1.0) as usize;
                                for (i, net) in st.wifi_networks.iter().take(max_rows).enumerate() {
                                    let nr = D2D_RECT_F { left: 14.0 + sx, top: ry, right: w - 14.0 + sx, bottom: ry + 30.0 };
                                    let bg = if net.connected { tile_on_bg } else if rect_contains(nr, hx, hy) { tile_off_bg } else { rgba(0, 0, 0, 0.0) };
                                    draw_rounded_box(rt, nr, 8.0, bg, None);
                                    let fg = if net.connected { tile_on_fg } else { cc_fg(0.92) };
                                    draw_text(rt, "\u{f1eb}", &fmt_cc_ico, D2D_RECT_F { left: 18.0 + sx, top: ry, right: 40.0 + sx, bottom: ry + 30.0 }, fg);
                                    draw_text(rt, &net.ssid, &fmt_ui, D2D_RECT_F { left: 42.0 + sx, top: ry, right: w - 74.0 + sx, bottom: ry + 30.0 }, fg);
                                    let right_lbl = if net.connected { "已连接" } else { net.signal.as_str() };
                                    draw_text(rt, right_lbl, &fmt_small, D2D_RECT_F { left: w - 72.0 + sx, top: ry, right: w - 20.0 + sx, bottom: ry + 30.0 }, if net.connected { tile_on_fg } else { cc_fg(0.58) });
                                    new_hits.push(HitZone { rect: nr, tag: format!("cc_wifi_conn:{i}") });
                                    ry += 34.0;
                                }
                            }
                            draw_rounded_box(rt, D2D_RECT_F { left: 14.0, top: h - 40.0, right: w - 14.0, bottom: h - 39.0 }, 0.0, div_col, None);
                            let more_r = D2D_RECT_F { left: 14.0, top: h - 36.0, right: w - 50.0, bottom: h - 8.0 };
                            if rect_contains(more_r, hx, hy) {
                                draw_rounded_box(rt, more_r, 7.0, tile_off_bg, None);
                            }
                            draw_text(rt, "更多网络设置 ›", &fmt_small, D2D_RECT_F { left: 20.0, top: h - 36.0, right: w - 54.0, bottom: h - 8.0 }, cc_fg(0.80));
                            new_hits.push(HitZone { rect: more_r, tag: "cc_open_net_settings".into() });
                            let ref_r = D2D_RECT_F { left: w - 42.0, top: h - 36.0, right: w - 14.0, bottom: h - 8.0 };
                            if rect_contains(ref_r, hx, hy) {
                                draw_rounded_box(rt, ref_r, 7.0, tile_off_bg, None);
                            }
                            draw_text(rt, "↻", &fmt_ui_c, ref_r, cc_fg(0.82));
                            new_hits.push(HitZone { rect: ref_r, tag: "cc_refresh".into() });
                        }
                        CcPage::Bluetooth => {
                            let sx = sub_x;
                            let back_r = D2D_RECT_F { left: 10.0 + sx, top: 12.0, right: 38.0 + sx, bottom: 38.0 };
                            if rect_contains(back_r, hx, hy) {
                                draw_rounded_box(rt, back_r, 8.0, tile_off_bg, None);
                            }
                            draw_text(rt, "‹", &fmt_title, back_r, cc_fg(0.92));
                            new_hits.push(HitZone { rect: back_r, tag: "cc_back".into() });
                            draw_text(rt, "蓝牙", &fmt_title, D2D_RECT_F { left: 42.0 + sx, top: 14.0, right: w - 70.0 + sx, bottom: 38.0 }, cc_fg(0.95));
                            if st.bt_available {
                                draw_toggle_switch_t(rt, w - 54.0 + sx, 17.0, step_switch("cc_bt_sw", st.bt_on));
                                new_hits.push(HitZone { rect: D2D_RECT_F { left: w - 62.0, top: 12.0, right: w - 12.0, bottom: 38.0 }, tag: "cc_bt".into() });
                            }

                            let mut ry = 48.0f32;
                            if !st.bt_available {
                                draw_text(rt, "未检测到蓝牙适配器", &fmt_small, D2D_RECT_F { left: 18.0 + sx, top: ry + 8.0, right: w - 18.0 + sx, bottom: ry + 32.0 }, cc_fg(0.58));
                            } else if !st.bt_on {
                                draw_text(rt, "蓝牙已关闭", &fmt_small, D2D_RECT_F { left: 18.0 + sx, top: ry + 8.0, right: w - 18.0 + sx, bottom: ry + 32.0 }, cc_fg(0.58));
                            } else if st.bt_devices.is_empty() {
                                draw_text(rt, "暂无已配对设备", &fmt_small, D2D_RECT_F { left: 18.0 + sx, top: ry + 8.0, right: w - 18.0 + sx, bottom: ry + 32.0 }, cc_fg(0.58));
                            } else {
                                let max_rows = ((h - ry - 44.0) / 38.0).floor().max(1.0) as usize;
                                for dev in st.bt_devices.iter().take(max_rows) {
                                    let dr = D2D_RECT_F { left: 14.0 + sx, top: ry, right: w - 14.0 + sx, bottom: ry + 34.0 };
                                    let bg = if dev.connected { tile_on_bg } else { tile_off_bg };
                                    draw_rounded_box(rt, dr, 9.0, bg, None);
                                    let fg_m = if dev.connected { tile_on_fg } else { cc_fg(0.92) };
                                    let fg_s = if dev.connected { if p_pol > 0.5 { rgba(255, 255, 255, 0.72) } else { rgba(20, 22, 30, 0.68) } } else { cc_fg(0.55) };
                                    draw_text(rt, "\u{f293}", &fmt_cc_ico, D2D_RECT_F { left: 18.0 + sx, top: ry, right: 40.0 + sx, bottom: ry + 34.0 }, fg_m);
                                    draw_text(rt, &dev.name, &fmt_ui, D2D_RECT_F { left: 42.0 + sx, top: ry, right: w - 72.0 + sx, bottom: ry + 34.0 }, fg_m);
                                    draw_text(rt, if dev.connected { "已连接" } else { "未连接" }, &fmt_small, D2D_RECT_F { left: w - 70.0 + sx, top: ry, right: w - 20.0 + sx, bottom: ry + 34.0 }, fg_s);
                                    ry += 38.0;
                                }
                            }
                            draw_rounded_box(rt, D2D_RECT_F { left: 14.0, top: h - 40.0, right: w - 14.0, bottom: h - 39.0 }, 0.0, div_col, None);
                            let more_r = D2D_RECT_F { left: 14.0, top: h - 36.0, right: w - 50.0, bottom: h - 8.0 };
                            if rect_contains(more_r, hx, hy) {
                                draw_rounded_box(rt, more_r, 7.0, tile_off_bg, None);
                            }
                            draw_text(rt, "更多蓝牙设置 ›", &fmt_small, D2D_RECT_F { left: 20.0, top: h - 36.0, right: w - 54.0, bottom: h - 8.0 }, cc_fg(0.80));
                            new_hits.push(HitZone { rect: more_r, tag: "cc_open_bt_settings".into() });
                            let ref_r = D2D_RECT_F { left: w - 42.0, top: h - 36.0, right: w - 14.0, bottom: h - 8.0 };
                            if rect_contains(ref_r, hx, hy) {
                                draw_rounded_box(rt, ref_r, 7.0, tile_off_bg, None);
                            }
                            draw_text(rt, "↻", &fmt_ui_c, ref_r, cc_fg(0.82));
                            new_hits.push(HitZone { rect: ref_r, tag: "cc_refresh".into() });
                        }
                        CcPage::Main => {
                            let mx = main_x;
                            draw_text(rt, "控制中心", &fmt_title, D2D_RECT_F { left: 16.0 + mx, top: 14.0, right: w - 96.0 + mx, bottom: 38.0 }, cc_fg(0.95));
                            let win_set_r = D2D_RECT_F { left: w - 92.0 + mx, top: 13.0, right: w - 16.0 + mx, bottom: 37.0 };
                            if rect_contains(win_set_r, hx, hy) {
                                draw_rounded_box(rt, win_set_r, 8.0, tile_off_bg, None);
                            }
                            draw_text(rt, "\u{f013}", &fmt_cc_ico, D2D_RECT_F { left: w - 88.0 + mx, top: 13.0, right: w - 68.0 + mx, bottom: 37.0 }, cc_fg(0.80));
                            draw_text(rt, "系统设置", &fmt_small, D2D_RECT_F { left: w - 68.0 + mx, top: 13.0, right: w - 16.0 + mx, bottom: 37.0 }, cc_fg(0.80));
                            new_hits.push(HitZone { rect: win_set_r, tag: "cc_open_win_settings".into() });

                            let tile_w = (w - 32.0 - 10.0) * 0.5;
                            let tile_h = 52.0;
                            let dnd_on = !cfg.toast.enabled;
                            let wifi_active = st.wifi_available && st.wifi_on;
                            let net_sub: String = if !st.wifi_available {
                                if st.ethernet_connected { "有线连接".to_string() } else { "不可用".to_string() }
                            } else if !st.wifi_on {
                                "已关闭".to_string()
                            } else if !st.wifi_ssid.is_empty() {
                                st.wifi_ssid.chars().take(10).collect()
                            } else {
                                "可用".to_string()
                            };
                            let bt_sub: String = if !st.bt_available {
                                "不可用".to_string()
                            } else if !st.bt_on {
                                "已关闭".to_string()
                            } else if !st.bt_detail.is_empty() {
                                st.bt_detail.chars().take(10).collect()
                            } else {
                                "未连接".to_string()
                            };
                            let tiles: [(&str, &str, &str, bool, &str); 4] = [
                                ("cc_net", "\u{f1eb}", "网络", wifi_active, &net_sub),
                                ("cc_bt", "\u{f293}", "蓝牙", st.bt_available && st.bt_on, &bt_sub),
                                ("cc_dnd", "\u{f1f6}", "勿扰模式", dnd_on, if dnd_on { "已开启" } else { "已关闭" }),
                                ("cc_settings", "\u{f013}", "状态栏设置", false, "外观与模块"),
                            ];
                            for (idx, (tag, ico, title, active, sub)) in tiles.iter().enumerate() {
                                let col = (idx % 2) as f32;
                                let row = (idx / 2) as f32;
                                let tx = 16.0 + mx + col * (tile_w + 10.0);
                                let ty = 46.0 + row * (tile_h + 10.0);
                                let tr = D2D_RECT_F { left: tx, top: ty, right: tx + tile_w, bottom: ty + tile_h };
                                let hov = rect_contains(tr, hx, hy);
                                let t_act = step_switch(tag, *active).clamp(0.0, 1.0);
                                let lerp_t = |a: f32, b: f32| a + (b - a) * t_act;
                                let bg = if p_pol > 0.5 {
                                    rgba(
                                        lerp_t(0.0, 28.0).round() as u8,
                                        lerp_t(0.0, 30.0).round() as u8,
                                        lerp_t(0.0, 42.0).round() as u8,
                                        lerp_t(0.08, 0.90),
                                    )
                                } else {
                                    rgba(
                                        lerp_t(255.0, 245.0).round() as u8,
                                        lerp_t(255.0, 247.0).round() as u8,
                                        lerp_t(255.0, 250.0).round() as u8,
                                        lerp_t(0.10, 0.94),
                                    )
                                };
                                draw_rounded_box(rt, tr, 12.0, bg, if hov { Some((cc_fg(0.28), 1.0)) } else { None });
                                let fg_main = if p_pol > 0.5 {
                                    let c = lerp_t(24.0, 255.0).round() as u8;
                                    rgba(c, c, lerp_t(36.0, 255.0).round() as u8, 0.96)
                                } else {
                                    let c = lerp_t(245.0, 20.0).round() as u8;
                                    rgba(c, c, lerp_t(250.0, 30.0).round() as u8, 0.96)
                                };
                                let fg_sub = if p_pol > 0.5 {
                                    let c = lerp_t(24.0, 255.0).round() as u8;
                                    rgba(c, c, lerp_t(36.0, 255.0).round() as u8, lerp_t(0.58, 0.74))
                                } else {
                                    let c = lerp_t(245.0, 20.0).round() as u8;
                                    rgba(c, c, lerp_t(250.0, 30.0).round() as u8, lerp_t(0.58, 0.70))
                                };
                                let has_chev = *tag == "cc_net" || *tag == "cc_bt";
                                let text_right = if has_chev { tx + tile_w - 28.0 } else { tx + tile_w - 8.0 };
                                draw_text(rt, ico, &fmt_icon, D2D_RECT_F { left: tx + 8.0, top: ty + 10.0, right: tx + 38.0, bottom: ty + 42.0 }, fg_main);
                                draw_text(rt, title, &fmt_ui, D2D_RECT_F { left: tx + 40.0, top: ty + 9.0, right: text_right, bottom: ty + 28.0 }, fg_main);
                                draw_text(rt, sub, &fmt_small, D2D_RECT_F { left: tx + 40.0, top: ty + 27.0, right: text_right, bottom: ty + 44.0 }, fg_sub);
                                if has_chev {
                                    let div_x = tx + tile_w - 26.0;
                                    draw_rounded_box(
                                        rt,
                                        D2D_RECT_F { left: div_x, top: ty + 12.0, right: div_x + 1.0, bottom: ty + tile_h - 12.0 },
                                        0.5,
                                        if t_act > 0.5 { if p_pol > 0.5 { rgba(255, 255, 255, 0.24) } else { rgba(20, 22, 30, 0.18) } } else { cc_fg(0.16) },
                                        None,
                                    );
                                    let chev_r = D2D_RECT_F { left: div_x + 1.0, top: ty, right: tx + tile_w, bottom: ty + tile_h };
                                    draw_text(rt, "›", &fmt_ui_c, chev_r, fg_sub);
                                    let main_r = D2D_RECT_F { left: tx, top: ty, right: div_x, bottom: ty + tile_h };
                                    new_hits.push(HitZone { rect: chev_r, tag: if *tag == "cc_net" { "cc_net_more".into() } else { "cc_bt_more".into() } });
                                    new_hits.push(HitZone { rect: main_r, tag: (*tag).into() });
                                } else {
                                    new_hits.push(HitZone { rect: tr, tag: (*tag).into() });
                                }
                            }

                            // Volume slider (animated knob & fill)
                            let vy = 172.0;
                            draw_text(rt, &format!("音量   {}%", vol.level), &fmt_small, D2D_RECT_F { left: 18.0 + mx, top: vy, right: w - 18.0 + mx, bottom: vy + 18.0 }, cc_fg(0.84));
                            let v_mute_r = D2D_RECT_F { left: 14.0 + mx, top: vy + 20.0, right: 42.0 + mx, bottom: vy + 44.0 };
                            let v_ico = if vol.muted || vol.level == 0 { "\u{eee8}" } else { "\u{f028}" };
                            draw_text(rt, v_ico, &fmt_cc_ico, v_mute_r, cc_fg(0.92));
                            new_hits.push(HitZone { rect: v_mute_r, tag: "cc_vol_mute".into() });
                            let sl_l = 48.0 + mx;
                            let sl_r = w - 20.0 + mx;
                            let sl_w = sl_r - sl_l;
                            draw_rounded_box(rt, D2D_RECT_F { left: sl_l, top: vy + 29.0, right: sl_r, bottom: vy + 35.0 }, 3.0, track_bg, None);
                            let v_fw = sl_w * (cc_vol_sp.value / 100.0).clamp(0.0, 1.0);
                            draw_rounded_box(rt, D2D_RECT_F { left: sl_l, top: vy + 29.0, right: sl_l + v_fw, bottom: vy + 35.0 }, 3.0, fill_col, None);
                            draw_circle(rt, sl_l + v_fw, vy + 32.0, 6.5, fill_col);
                            new_hits.push(HitZone { rect: D2D_RECT_F { left: sl_l - 4.0, top: vy + 18.0, right: sl_r + 4.0, bottom: vy + 46.0 }, tag: "cc_vol".into() });

                            // Brightness slider (animated knob & fill)
                            let by = 216.0;
                            let b_label = if st.brightness_available {
                                format!("亮度   {}%", st.brightness)
                            } else {
                                "亮度   当前显示器不支持 DDC".to_string()
                            };
                            draw_text(rt, &b_label, &fmt_small, D2D_RECT_F { left: 18.0 + mx, top: by, right: w - 18.0 + mx, bottom: by + 18.0 }, cc_fg(if st.brightness_available { 0.84 } else { 0.52 }));
                            let b_col = cc_fg(if st.brightness_available { 0.92 } else { 0.45 });
                            let scx = 28.0f32 + mx;
                            let scy = by + 32.0f32;
                            draw_circle(rt, scx, scy, 3.2, b_col);
                            for a_i in 0..8 {
                                let ang = a_i as f32 * std::f32::consts::FRAC_PI_4;
                                draw_circle(rt, scx + ang.cos() * 6.0, scy + ang.sin() * 6.0, 0.95, b_col);
                            }
                            draw_rounded_box(rt, D2D_RECT_F { left: sl_l, top: by + 29.0, right: sl_r, bottom: by + 35.0 }, 3.0, track_bg, None);
                            if st.brightness_available {
                                let b_fw = sl_w * (cc_bright_sp.value / 100.0).clamp(0.0, 1.0);
                                draw_rounded_box(rt, D2D_RECT_F { left: sl_l, top: by + 29.0, right: sl_l + b_fw, bottom: by + 35.0 }, 3.0, fill_col, None);
                                draw_circle(rt, sl_l + b_fw, by + 32.0, 6.5, fill_col);
                                new_hits.push(HitZone { rect: D2D_RECT_F { left: sl_l - 4.0, top: by + 18.0, right: sl_r + 4.0, bottom: by + 46.0 }, tag: "cc_bright".into() });
                            }
                        }
                    }
                }
                PopupKind::Settings => {
                    draw_text(rt, "状态栏设置", &fmt_title, D2D_RECT_F { left: 20.0, top: 16.0, right: w - 60.0, bottom: 42.0 }, rgba(255, 255, 255, 1.0));
                    let x_r = D2D_RECT_F { left: w - 46.0, top: 14.0, right: w - 18.0, bottom: 42.0 };
                    draw_rounded_box(rt, x_r, 8.0, rgba(255, 255, 255, 0.10), None);
                    draw_text(rt, "×", &fmt_ui_c, x_r, rgba(245, 247, 250, 0.9));
                    new_hits.push(HitZone { rect: x_r, tag: "set_cancel".into() });

                    // 3 animated tabs: 外观 / 模块 / 系统
                    set_tab_sp.set_target(self.settings_tab as f32);
                    if set_tab_sp.step(dt, 0.008) {
                        set_dirty = true;
                    }
                    let tab_w = (w - 40.0) / 3.0;
                    let tab_bar_r = D2D_RECT_F { left: 20.0, top: 50.0, right: w - 20.0, bottom: 80.0 };
                    draw_rounded_box(rt, tab_bar_r, 9.0, rgba(255, 255, 255, 0.07), None);
                    let ind_x = 22.0 + set_tab_sp.value * tab_w;
                    draw_rounded_box(rt, D2D_RECT_F { left: ind_x, top: 52.0, right: ind_x + tab_w - 4.0, bottom: 78.0 }, 7.0, rgba(255, 255, 255, 0.18), None);
                    for (i, label) in ["外观", "模块", "系统"].iter().enumerate() {
                        let tx = 20.0 + i as f32 * tab_w;
                        let tr = D2D_RECT_F { left: tx, top: 50.0, right: tx + tab_w, bottom: 80.0 };
                        let col = if self.settings_tab == i { rgba(255, 255, 255, 0.98) } else { rgba(245, 247, 250, 0.62) };
                        draw_text(rt, label, &fmt_ui_c, tr, col);
                        new_hits.push(HitZone { rect: tr, tag: format!("set_tab:{i}") });
                    }

                    match self.settings_tab {
                        0 => {
                            // 外观 (Appearance)
                            draw_text(rt, &format!("胶囊透明度   {}%", (cfg.pill_alpha * 100.0).round() as i32), &fmt_ui, D2D_RECT_F { left: 20.0, top: 96.0, right: w - 20.0, bottom: 118.0 }, rgba(245, 247, 250, 0.9));
                            let s_track = D2D_RECT_F { left: 20.0, top: 124.0, right: w - 20.0, bottom: 130.0 };
                            draw_rounded_box(rt, s_track, 3.0, rgba(255, 255, 255, 0.20), None);
                            let ratio = ((cfg.pill_alpha - 0.20) / 0.75).clamp(0.0, 1.0);
                            let fw = (w - 40.0) * ratio;
                            draw_rounded_box(rt, D2D_RECT_F { left: 20.0, top: 124.0, right: 20.0 + fw, bottom: 130.0 }, 3.0, rgba(245, 247, 250, 0.92), None);
                            draw_circle(rt, 20.0 + fw, 127.0, 6.5, rgba(255, 255, 255, 1.0));
                            new_hits.push(HitZone { rect: D2D_RECT_F { left: 16.0, top: 114.0, right: w - 16.0, bottom: 140.0 }, tag: "set_alpha".into() });

                            let row_y = 152.0;
                            draw_text(rt, &format!("顶栏高度: {} px", cfg.bar_height), &fmt_ui, D2D_RECT_F { left: 20.0, top: row_y, right: 150.0, bottom: row_y + 26.0 }, rgba(245, 247, 250, 0.9));
                            let hm = D2D_RECT_F { left: 155.0, top: row_y, right: 183.0, bottom: row_y + 26.0 };
                            let hp = D2D_RECT_F { left: 189.0, top: row_y, right: 217.0, bottom: row_y + 26.0 };
                            draw_rounded_box(rt, hm, 6.0, rgba(255, 255, 255, 0.12), None);
                            draw_rounded_box(rt, hp, 6.0, rgba(255, 255, 255, 0.12), None);
                            draw_text(rt, "-", &fmt_ui_c, hm, rgba(255, 255, 255, 0.95));
                            draw_text(rt, "+", &fmt_ui_c, hp, rgba(255, 255, 255, 0.95));
                            new_hits.push(HitZone { rect: hm, tag: "set_h_minus".into() });
                            new_hits.push(HitZone { rect: hp, tag: "set_h_plus".into() });

                            draw_text(rt, &format!("圆角: {} px", cfg.pill_radius as i32), &fmt_ui, D2D_RECT_F { left: 236.0, top: row_y, right: 344.0, bottom: row_y + 26.0 }, rgba(245, 247, 250, 0.9));
                            let rm = D2D_RECT_F { left: 350.0, top: row_y, right: 378.0, bottom: row_y + 26.0 };
                            let rp = D2D_RECT_F { left: 384.0, top: row_y, right: 412.0, bottom: row_y + 26.0 };
                            draw_rounded_box(rt, rm, 6.0, rgba(255, 255, 255, 0.12), None);
                            draw_rounded_box(rt, rp, 6.0, rgba(255, 255, 255, 0.12), None);
                            draw_text(rt, "-", &fmt_ui_c, rm, rgba(255, 255, 255, 0.95));
                            draw_text(rt, "+", &fmt_ui_c, rp, rgba(255, 255, 255, 0.95));
                            new_hits.push(HitZone { rect: rm, tag: "set_r_minus".into() });
                            new_hits.push(HitZone { rect: rp, tag: "set_r_plus".into() });

                            let toggles: [(&str, &str, bool); 5] = [
                                ("set_immersive_bar", "沉浸式胶囊变色", cfg.immersive_bar),
                                ("set_island_mode", "顶栏岛屿合并", cfg.island_mode),
                                ("set_dock_mode", "底部程序坞模式", cfg.dock_mode),
                                ("set_free_layout", "自由拖动胶囊位置", cfg.free_pill_layout),
                                ("set_reserve_wa", "防非全屏窗口遮挡顶栏", cfg.reserve_work_area),
                            ];
                            for (i, (tag, label, val)) in toggles.iter().enumerate() {
                                let ty = 198.0 + i as f32 * 38.0;
                                draw_text(rt, label, &fmt_ui, D2D_RECT_F { left: 20.0, top: ty, right: w - 70.0, bottom: ty + 24.0 }, rgba(245, 247, 250, 0.92));
                                draw_toggle_switch_t(rt, w - 58.0, ty + 3.0, step_switch(tag, *val));
                                new_hits.push(HitZone { rect: D2D_RECT_F { left: 20.0, top: ty, right: w - 20.0, bottom: ty + 24.0 }, tag: (*tag).into() });
                            }
                        }
                        1 => {
                            // 模块 (Modules)
                            let mods: [(&'static str, &str, bool); 12] = [
                                ("mod_ql", "快速启动", cfg.modules.quick_launch),
                                ("mod_tb", "任务栏", cfg.modules.taskbar),
                                ("mod_ck", "时钟与日历", cfg.modules.clock),
                                ("mod_md", "播放控制", cfg.modules.media),
                                ("mod_cpu", "CPU", cfg.modules.cpu),
                                ("mod_mem", "内存", cfg.modules.memory),
                                ("mod_ime", "输入法", cfg.modules.language),
                                ("mod_vol", "音量", cfg.modules.volume),
                                ("mod_tray", "系统托盘", cfg.modules.systray),
                                ("mod_cc", "控制中心", cfg.modules.control_center),
                                ("mod_ntf", "通知", cfg.modules.notifications),
                                ("mod_pwr", "电源菜单", cfg.modules.power_menu),
                            ];
                            for (i, (tag, lbl, val)) in mods.iter().enumerate() {
                                let col = (i % 2) as f32;
                                let row = (i / 2) as f32;
                                let mx = 20.0 + col * 204.0;
                                let my = 100.0 + row * 40.0;
                                draw_text(rt, lbl, &fmt_ui, D2D_RECT_F { left: mx, top: my, right: mx + 140.0, bottom: my + 24.0 }, rgba(245, 247, 250, 0.92));
                                draw_toggle_switch_t(rt, mx + 150.0, my + 3.0, step_switch(*tag, *val));
                                new_hits.push(HitZone { rect: D2D_RECT_F { left: mx, top: my, right: mx + 190.0, bottom: my + 26.0 }, tag: (*tag).into() });
                            }
                        }
                        _ => {
                            // 系统 (System)
                            let ty = 104.0;
                            draw_text(rt, "启用右上角通知横幅", &fmt_ui, D2D_RECT_F { left: 20.0, top: ty, right: w - 70.0, bottom: ty + 24.0 }, rgba(245, 247, 250, 0.92));
                            draw_toggle_switch_t(rt, w - 58.0, ty + 3.0, step_switch("set_toast", cfg.toast.enabled));
                            new_hits.push(HitZone { rect: D2D_RECT_F { left: 20.0, top: ty, right: w - 20.0, bottom: ty + 24.0 }, tag: "set_toast".into() });

                            let ay_opt = 148.0;
                            let auto_on = crate::config::is_autostart_enabled();
                            draw_text(rt, "开机自动启动", &fmt_ui, D2D_RECT_F { left: 20.0, top: ay_opt, right: w - 70.0, bottom: ay_opt + 24.0 }, rgba(245, 247, 250, 0.92));
                            draw_toggle_switch_t(rt, w - 58.0, ay_opt + 3.0, step_switch("set_autostart", auto_on));
                            new_hits.push(HitZone { rect: D2D_RECT_F { left: 20.0, top: ay_opt, right: w - 20.0, bottom: ay_opt + 24.0 }, tag: "set_autostart".into() });

                            let py_opt = 186.0;
                            let ey_opt = 222.0;
                            let sub_alpha = if auto_on { 0.85 } else { 0.35 };
                            draw_rounded_box(rt, D2D_RECT_F { left: 26.0, top: ay_opt + 24.0, right: 27.5, bottom: ey_opt + 13.0 }, 0.5, rgba(255, 255, 255, 0.24), None);
                            draw_rounded_box(rt, D2D_RECT_F { left: 26.0, top: py_opt + 11.5, right: 35.0, bottom: py_opt + 13.0 }, 0.5, rgba(255, 255, 255, 0.24), None);
                            draw_rounded_box(rt, D2D_RECT_F { left: 26.0, top: ey_opt + 11.5, right: 35.0, bottom: ey_opt + 13.0 }, 0.5, rgba(255, 255, 255, 0.24), None);
                            draw_text(rt, "优先启动以更快替换任务栏", &fmt_small, D2D_RECT_F { left: 40.0, top: py_opt, right: w - 70.0, bottom: py_opt + 24.0 }, rgba(245, 247, 250, sub_alpha));
                            draw_toggle_switch_t(rt, w - 58.0, py_opt + 3.0, step_switch("set_high_prio", auto_on && cfg.high_priority));
                            if auto_on {
                                new_hits.push(HitZone { rect: D2D_RECT_F { left: 40.0, top: py_opt, right: w - 20.0, bottom: py_opt + 24.0 }, tag: "set_high_prio".into() });
                            }
                            draw_text(rt, "以管理员权限启动", &fmt_small, D2D_RECT_F { left: 40.0, top: ey_opt, right: w - 70.0, bottom: ey_opt + 24.0 }, rgba(245, 247, 250, sub_alpha));
                            draw_toggle_switch_t(rt, w - 58.0, ey_opt + 3.0, step_switch("set_elevated", auto_on && cfg.elevated_autostart));
                            if auto_on {
                                new_hits.push(HitZone { rect: D2D_RECT_F { left: 40.0, top: ey_opt, right: w - 20.0, bottom: ey_opt + 24.0 }, tag: "set_elevated".into() });
                            }
                        }
                    }

                    // Footer: Reset / Uninstall / Cancel / Save
                    let fy = h - 48.0;
                    let reset_r = D2D_RECT_F { left: 20.0, top: fy, right: 118.0, bottom: fy + 32.0 };
                    let uninst_r = D2D_RECT_F { left: 126.0, top: fy, right: 184.0, bottom: fy + 32.0 };
                    let cancel_r = D2D_RECT_F { left: w - 180.0, top: fy, right: w - 114.0, bottom: fy + 32.0 };
                    let save_r = D2D_RECT_F { left: w - 106.0, top: fy, right: w - 20.0, bottom: fy + 32.0 };
                    draw_rounded_box(rt, reset_r, 8.0, rgba(255, 255, 255, 0.10), None);
                    draw_rounded_box(
                        rt,
                        uninst_r,
                        8.0,
                        if rect_contains(uninst_r, hx, hy) { rgba(255, 154, 162, 0.28) } else { rgba(255, 154, 162, 0.14) },
                        None,
                    );
                    draw_rounded_box(rt, cancel_r, 8.0, rgba(255, 255, 255, 0.10), None);
                    draw_rounded_box(rt, save_r, 8.0, rgba(245, 247, 250, 0.92), None);
                    draw_text(rt, "恢复默认设置", &fmt_ui_c, reset_r, rgba(245, 247, 250, 0.9));
                    draw_text(rt, "卸载", &fmt_ui_c, uninst_r, rgba(255, 154, 162, 0.98));
                    draw_text(rt, "取消", &fmt_ui_c, cancel_r, rgba(245, 247, 250, 0.9));
                    draw_text(rt, "保存并应用", &fmt_ui_c, save_r, rgba(20, 22, 30, 1.0));
                    new_hits.push(HitZone { rect: reset_r, tag: "set_reset".into() });
                    new_hits.push(HitZone { rect: uninst_r, tag: "set_uninstall".into() });
                    new_hits.push(HitZone { rect: cancel_r, tag: "set_cancel".into() });
                    new_hits.push(HitZone { rect: save_r, tag: "set_save".into() });
                }
                PopupKind::ConfirmUninstall => {
                    let fmt_wrap = d2d.make_format("Microsoft YaHei UI", 12.0, FontWeight::Normal, TextAlign::Left, true);
                    draw_text(
                        rt,
                        "卸载 WinGlassBar",
                        &fmt_title,
                        D2D_RECT_F { left: 22.0, top: 18.0, right: w - 22.0, bottom: 44.0 },
                        rgba(255, 154, 162, 0.98),
                    );
                    draw_text(
                        rt,
                        "将自动恢复系统底部任务栏、移除开机自启与字体注册，并在退出后删除程序文件。",
                        &fmt_wrap,
                        D2D_RECT_F { left: 22.0, top: 52.0, right: w - 22.0, bottom: 96.0 },
                        rgba(245, 247, 250, 0.86),
                    );

                    let opt_r = D2D_RECT_F { left: 22.0, top: 108.0, right: w - 22.0, bottom: 138.0 };
                    let chk_r = D2D_RECT_F { left: 22.0, top: 113.0, right: 40.0, bottom: 131.0 };
                    draw_rounded_box(
                        rt,
                        chk_r,
                        5.0,
                        if self.uninstall_delete_cfg { rgba(255, 154, 162, 0.92) } else { rgba(255, 255, 255, 0.14) },
                        None,
                    );
                    if self.uninstall_delete_cfg {
                        draw_text(rt, "✓", &fmt_ui_c, chk_r, rgba(20, 22, 30, 1.0));
                    }
                    draw_text(
                        rt,
                        "同时删除本地配置、备忘与常用记录",
                        &fmt_ui,
                        D2D_RECT_F { left: 48.0, top: 108.0, right: w - 22.0, bottom: 138.0 },
                        rgba(245, 247, 250, 0.92),
                    );
                    new_hits.push(HitZone { rect: opt_r, tag: "uninst_toggle_cfg".into() });

                    let fy = h - 48.0;
                    let cancel_r = D2D_RECT_F { left: w - 182.0, top: fy, right: w - 112.0, bottom: fy + 32.0 };
                    let ok_r = D2D_RECT_F { left: w - 104.0, top: fy, right: w - 22.0, bottom: fy + 32.0 };
                    draw_rounded_box(rt, cancel_r, 8.0, rgba(255, 255, 255, 0.10), None);
                    draw_rounded_box(
                        rt,
                        ok_r,
                        8.0,
                        if rect_contains(ok_r, hx, hy) { rgba(255, 130, 140, 1.0) } else { rgba(255, 154, 162, 0.92) },
                        None,
                    );
                    draw_text(rt, "取消", &fmt_ui_c, cancel_r, rgba(245, 247, 250, 0.92));
                    draw_text(rt, "确认卸载", &fmt_ui_c, ok_r, rgba(20, 22, 30, 1.0));
                    new_hits.push(HitZone { rect: cancel_r, tag: "uninst_cancel".into() });
                    new_hits.push(HitZone { rect: ok_r, tag: "uninst_confirm".into() });
                }
                PopupKind::None => {}
            }
        });

        self.switch_anim = sw_anim;
        self.switch_anim_dirty = sw_dirty || set_dirty;
        self.settings_tab_spring = set_tab_sp;
        self.cc_page_spring = cc_page_sp;
        self.cc_vol_spring = cc_vol_sp;
        self.cc_bright_spring = cc_bright_sp;
        self.cc_anim_dirty = cc_dirty;
        self.cal_sel_x = cal_sx;
        self.cal_sel_y = cal_sy;
        self.cal_sel_inited = cal_inited;
        self.cal_month_slide = cal_ms;
        self.cal_anim_dirty = cal_dirty;
        self.notif_exit = n_exit;
        self.notif_group_y = n_gy;
        self.notif_anim_dirty = n_dirty;
        self.ql_tab_spring = ql_tab_sp;
        self.ql_sel_spring = ql_sel_sp;
        self.ql_focus_spring = ql_focus_sp;
        self.ql_anim_dirty = ql_dirty;
        self.hits = new_hits;
    }

    pub fn apply_click_with_services(
        &mut self,
        tag: &str,
        click_x: f32,
        right_click: bool,
        cfg: &mut AppConfig,
        media: &MediaService,
        notifs: &NotificationService,
        cc: &ControlCenterService,
        screen_w: i32,
    ) {
        if tag == "ql_menu_dismiss" {
            self.ql_menu = None;
        } else if let Some(rest) = tag.strip_prefix("ql_ctx:") {
            self.ql_menu = None;
            let parts: Vec<&str> = rest.splitn(2, ':').collect();
            if parts.len() == 2 {
                if let Ok(i) = parts[1].parse::<usize>() {
                    let filtered = filter_apps_for_tab(&self.apps, self.ql_tab, &self.query);
                    if let Some(app) = filtered.get(i) {
                        match parts[0] {
                            "pin" => {
                                toggle_pin(&app.name);
                                self.ql_cache_dirty = true;
                            }
                            "admin" => {
                                launch_app_admin(&app.name, &app.path);
                                self.ql_cache_dirty = true;
                                self.close();
                            }
                            "dir" => {
                                open_app_location(&app.path);
                                self.close();
                            }
                            "unfreq" => {
                                remove_from_frequent(&app.name);
                                self.ql_cache_dirty = true;
                            }
                            "hide" => {
                                hide_app(&app.name);
                                self.ql_cache_dirty = true;
                            }
                            "uninstall" => {
                                open_uninstall_apps();
                                self.close();
                            }
                            _ => {}
                        }
                    }
                }
            }
        } else if tag == "ql_tab:frequent" {
            self.ql_menu = None;
            self.ql_tab = LauncherTab::Frequent;
            self.selected_idx = 0;
            self.ql_scroll = 0;
        } else if tag == "ql_tab:pinned" {
            self.ql_menu = None;
            self.ql_tab = LauncherTab::Pinned;
            self.selected_idx = 0;
            self.ql_scroll = 0;
        } else if tag == "ql_tab:all" {
            self.ql_menu = None;
            self.ql_tab = LauncherTab::All;
            self.selected_idx = 0;
            self.ql_scroll = 0;
        } else if let Some(idx_s) = tag.strip_prefix("ql_pin:") {
            self.ql_menu = None;
            if let Ok(i) = idx_s.parse::<usize>() {
                let filtered = filter_apps_for_tab(&self.apps, self.ql_tab, &self.query);
                if let Some(app) = filtered.get(i) {
                    toggle_pin(&app.name);
                    self.ql_cache_dirty = true;
                }
            }
        } else if let Some(idx_s) = tag.strip_prefix("launch:") {
            if let Ok(i) = idx_s.parse::<usize>() {
                let filtered = filter_apps_for_tab(&self.apps, self.ql_tab, &self.query);
                if let Some(app) = filtered.get(i) {
                    if right_click {
                        self.selected_idx = i;
                        self.ql_menu = Some((i, click_x, self.hover_y));
                        return;
                    }
                    self.ql_menu = None;
                    launch_app(&app.name, &app.path);
                }
            }
            self.close();
        } else if tag == "cal_prev" {
            if self.cal_month == 1 {
                self.cal_month = 12;
                self.cal_year -= 1;
            } else {
                self.cal_month -= 1;
            }
            self.cal_month_slide.snap(-26.0);
            self.cal_month_slide.set_target(0.0);
            self.cal_anim_dirty = true;
        } else if tag == "cal_next" {
            if self.cal_month == 12 {
                self.cal_month = 1;
                self.cal_year += 1;
            } else {
                self.cal_month += 1;
            }
            self.cal_month_slide.snap(26.0);
            self.cal_month_slide.set_target(0.0);
            self.cal_anim_dirty = true;
        } else if let Some(dstr) = tag.strip_prefix("cal_day:") {
            if let Ok(d) = NaiveDate::parse_from_str(dstr, "%Y-%m-%d") {
                self.selected_date = d;
                if right_click {
                    self.toggle(PopupKind::AddReminder(dstr.to_string()), 0, 180, screen_w, cfg);
                } else {
                    let rems = reminders::list_for_date(dstr);
                    self.h = 276 + if rems.is_empty() { 0 } else { 40 + (rems.len().min(4) as i32) * 34 };
                }
            }
        } else if let Some(id) = tag.strip_prefix("rem_toggle:") {
            reminders::toggle_done(id);
        } else if let Some(id) = tag.strip_prefix("rem_del:") {
            reminders::delete(id);
            let sel_str = self.selected_date.format("%Y-%m-%d").to_string();
            let rems = reminders::list_for_date(&sel_str);
            self.h = 276 + if rems.is_empty() { 0 } else { 40 + (rems.len().min(4) as i32) * 34 };
        } else if tag == "rem_focus_text" {
            self.add_rem_focus_time = false;
            self.rem_caret_t0 = Instant::now();
        } else if tag == "rem_focus_time" {
            self.add_rem_focus_time = true;
            self.rem_caret_t0 = Instant::now();
        } else if let Some(preset) = tag.strip_prefix("rem_preset:") {
            if self.add_rem_time == preset {
                self.add_rem_time.clear();
            } else {
                self.add_rem_time = preset.to_string();
            }
        } else if tag == "rem_cancel" {
            self.reopen_calendar(cfg, screen_w);
        } else if let Some(dstr) = tag.strip_prefix("rem_save:") {
            if !self.add_rem_text.trim().is_empty() {
                reminders::add(dstr, &self.add_rem_text, &self.add_rem_time);
            }
            self.add_rem_text.clear();
            self.add_rem_time.clear();
            self.reopen_calendar(cfg, screen_w);
        } else if tag == "vol_mute" {
            system_info::toggle_mute();
        } else if tag == "vol_slider" {
            let sl_left = 56.0f32;
            let sl_right = self.w as f32 - 58.0;
            let ratio = ((click_x - sl_left) / (sl_right - sl_left).max(40.0)).clamp(0.0, 1.0);
            system_info::set_volume_level((ratio * 100.0).round() as u32);
        } else if let Some(idx_s) = tag.strip_prefix("vol_dev:") {
            if let Ok(i) = idx_s.parse::<usize>() {
                if let Some(dev) = self.audio_devices.get(i) {
                    system_info::set_default_audio_device(&dev.id);
                    self.audio_devices = system_info::list_audio_devices();
                }
            }
        } else if tag == "notif_clear" {
            for n in notifs.snapshot() {
                let mut sp = Spring::new(0.0, 1100.0, 0.96);
                sp.set_target(1.0);
                self.notif_exit.insert(n.id, sp);
            }
            self.notif_anim_dirty = true;
        } else if let Some(app_name) = tag.strip_prefix("notif_del_app:") {
            for n in notifs.snapshot() {
                if n.app_name == app_name {
                    let mut sp = Spring::new(0.0, 1100.0, 0.96);
                    sp.set_target(1.0);
                    self.notif_exit.insert(n.id, sp);
                }
            }
            self.notif_anim_dirty = true;
        } else if let Some(id_s) = tag.strip_prefix("notif_open:") {
            if let Ok(id) = id_s.parse::<u32>() {
                if let Some(item) = notifs.snapshot().into_iter().find(|n| n.id == id) {
                    let app_name = item.app_name;
                    let apps_clone = self.apps.clone();
                    std::thread::spawn(move || {
                        let _ = crate::window_list::focus_app_by_name(&app_name, &apps_clone);
                    });
                }
                notifs.remove_one(id);
                self.close();
            }
        } else if let Some(id_s) = tag.strip_prefix("notif_del:") {
            if let Ok(id) = id_s.parse::<u32>() {
                let mut sp = Spring::new(0.0, 1100.0, 0.96);
                sp.set_target(1.0);
                self.notif_exit.insert(id, sp);
                self.notif_anim_dirty = true;
            }
        } else if tag == "media_prev" {
            media.prev_track();
        } else if tag == "media_play" {
            media.toggle_play_pause();
        } else if tag == "media_next" {
            media.next_track();
        } else if tag == "media_seek" {
            let ms = media.snapshot();
            if ms.duration_ms > 0 {
                let sl_l = 56.0f32;
                let sl_r = self.w as f32 - 56.0;
                let ratio = ((click_x - sl_l) / (sl_r - sl_l).max(40.0)).clamp(0.0, 1.0);
                let target_ms = (ms.duration_ms as f32 * ratio).round() as i64;
                media.seek_to_ms(target_ms);
            }
        } else if let Some(name) = tag.strip_prefix("tray_click:") {
            if let Some(item) = self.tray_items.iter().find(|t| t.name == name) {
                tray::send_tray_click(item, tray::TrayClick::Left);
            }
            self.close();
        } else if let Some(act) = tag.strip_prefix("pwr_") {
            if act != "cancel" {
                system_info::power_action(act);
            }
            self.close();
        } else if tag == "ctx_settings" {
            self.toggle(PopupKind::Settings, 0, 180, screen_w, cfg);
        } else if tag == "ctx_taskmgr" {
            system_info::open_task_manager();
            self.close();
        } else if tag == "ctx_reload" {
            self.pending_action = PopupAction::ReloadConfig;
            self.close();
        } else if tag == "ctx_restore" {
            if cfg.hide_native_taskbar {
                cfg.hide_native_taskbar = false;
                let _ = cfg.save();
                crate::taskbar_ctrl::restore_native_taskbar();
            } else {
                cfg.hide_native_taskbar = true;
                let _ = cfg.save();
                crate::taskbar_ctrl::set_taskbar_autohide_state(true);
                crate::taskbar_ctrl::hide_native_taskbar();
            }
            self.pending_action = PopupAction::ConfigChanged;
            self.close();
            self.close();
        } else if tag == "ctx_exit" {
            self.pending_action = PopupAction::ExitApp;
            self.close();
        } else if tag == "set_alpha" {
            let ratio = ((click_x - 20.0) / (self.w as f32 - 40.0)).clamp(0.0, 1.0);
            cfg.pill_alpha = (0.20 + ratio * 0.75).clamp(0.20, 0.95);
            self.pending_action = PopupAction::ConfigChanged;
        } else if tag == "set_h_minus" {
            cfg.bar_height = (cfg.bar_height - 2).clamp(28, 52);
            self.pending_action = PopupAction::ConfigChanged;
        } else if tag == "set_h_plus" {
            cfg.bar_height = (cfg.bar_height + 2).clamp(28, 52);
            self.pending_action = PopupAction::ConfigChanged;
        } else if tag == "set_r_minus" {
            cfg.pill_radius = (cfg.pill_radius - 1.0).clamp(4.0, 20.0);
            self.pending_action = PopupAction::ConfigChanged;
        } else if tag == "set_r_plus" {
            cfg.pill_radius = (cfg.pill_radius + 1.0).clamp(4.0, 20.0);
            self.pending_action = PopupAction::ConfigChanged;
        } else if tag == "set_toast" {
            cfg.toast.enabled = !cfg.toast.enabled;
            self.pending_action = PopupAction::ConfigChanged;
        } else if tag == "set_free_layout" {
            cfg.free_pill_layout = !cfg.free_pill_layout;
            self.pending_action = PopupAction::ConfigChanged;
        } else if tag == "set_autostart" {
            let cur = crate::config::is_autostart_enabled();
            let next = !cur;
            crate::config::set_autostart_enabled(next);
            if next && cfg.elevated_autostart {
                let _ = crate::config::sync_autostart_task(true, cfg.high_priority);
            }
            self.pending_action = PopupAction::ConfigChanged;
        } else if tag == "set_high_prio" {
            cfg.high_priority = !cfg.high_priority;
            crate::config::apply_process_priority(cfg.high_priority);
            if crate::config::is_autostart_enabled() {
                let _ = crate::config::sync_autostart_task(cfg.elevated_autostart, cfg.high_priority);
            }
            self.pending_action = PopupAction::ConfigChanged;
        } else if tag == "set_elevated" {
            cfg.elevated_autostart = !cfg.elevated_autostart;
            if crate::config::is_autostart_enabled() {
                let _ = crate::config::sync_autostart_task(cfg.elevated_autostart, cfg.high_priority);
            }
            self.pending_action = PopupAction::ConfigChanged;
        } else if let Some(t) = tag.strip_prefix("set_tab:") {
            if let Ok(idx) = t.parse::<usize>() {
                self.settings_tab = idx.min(2);
            }
        } else if tag == "cc_refresh" {
            cc.refresh_async();
        } else if tag == "cc_back" {
            self.cc_page = CcPage::Main;
        } else if tag == "cc_net_more" {
            cc.refresh_async();
            self.cc_page = CcPage::Network;
        } else if tag == "cc_bt_more" {
            cc.refresh_async();
            self.cc_page = CcPage::Bluetooth;
        } else if tag == "cc_open_win_settings" {
            control_center::open_uri("ms-settings:");
            self.close();
        } else if tag == "cc_open_net_settings" {
            control_center::open_uri("ms-settings:network");
            self.close();
        } else if tag == "cc_open_bt_settings" {
            control_center::open_uri("ms-settings:bluetooth");
            self.close();
        } else if let Some(idx_s) = tag.strip_prefix("cc_wifi_conn:") {
            if let Ok(i) = idx_s.parse::<usize>() {
                let st = cc.snapshot();
                if let Some(net) = st.wifi_networks.get(i) {
                    cc.connect_wifi(net.ssid.clone());
                }
            }
        } else if tag == "cc_net" {
            let st = cc.snapshot();
            if right_click || !st.wifi_available {
                self.cc_page = CcPage::Network;
                cc.refresh_async();
            } else {
                cc.toggle_wifi();
            }
        } else if tag == "cc_bt" {
            if right_click {
                control_center::open_uri("ms-settings:bluetooth");
                self.close();
            } else {
                cc.toggle_bluetooth();
            }
        } else if tag == "cc_dnd" {
            cfg.toast.enabled = !cfg.toast.enabled;
            self.pending_action = PopupAction::ConfigChanged;
        } else if tag == "cc_settings" {
            self.toggle(PopupKind::Settings, 0, 180, screen_w, cfg);
        } else if tag == "cc_vol_mute" {
            system_info::toggle_mute();
        } else if tag == "cc_vol" {
            let ratio = ((click_x - 48.0) / (self.w as f32 - 68.0)).clamp(0.0, 1.0);
            system_info::set_volume_level((ratio * 100.0).round() as u32);
        } else if tag == "cc_bright" {
            let ratio = ((click_x - 48.0) / (self.w as f32 - 68.0)).clamp(0.0, 1.0);
            cc.set_brightness((ratio * 100.0).round() as u32);
        } else if tag == "set_dock_mode" {
            cfg.dock_mode = !cfg.dock_mode;
            cfg.align_taskbar_top = !cfg.dock_mode;
            self.pending_action = PopupAction::DockModeChanged;
        } else if tag == "set_immersive_bar" {
            cfg.immersive_bar = !cfg.immersive_bar;
            self.pending_action = PopupAction::ConfigChanged;
        } else if tag == "set_island_mode" {
            cfg.island_mode = !cfg.island_mode;
            self.pending_action = PopupAction::ConfigChanged;
        } else if tag == "set_reserve_wa" {
            cfg.reserve_work_area = !cfg.reserve_work_area;
            self.pending_action = PopupAction::ConfigChanged;
        } else if tag.starts_with("mod_") {
            match tag {
                "mod_ql" => cfg.modules.quick_launch = !cfg.modules.quick_launch,
                "mod_tb" => cfg.modules.taskbar = !cfg.modules.taskbar,
                "mod_ck" => cfg.modules.clock = !cfg.modules.clock,
                "mod_md" => cfg.modules.media = !cfg.modules.media,
                "mod_cpu" => cfg.modules.cpu = !cfg.modules.cpu,
                "mod_mem" => cfg.modules.memory = !cfg.modules.memory,
                "mod_ime" => cfg.modules.language = !cfg.modules.language,
                "mod_vol" => cfg.modules.volume = !cfg.modules.volume,
                "mod_tray" => cfg.modules.systray = !cfg.modules.systray,
                "mod_cc" => cfg.modules.control_center = !cfg.modules.control_center,
                "mod_ntf" => cfg.modules.notifications = !cfg.modules.notifications,
                "mod_pwr" => cfg.modules.power_menu = !cfg.modules.power_menu,
                _ => {}
            }
            self.pending_action = PopupAction::ConfigChanged;
        } else if tag == "set_reset" {
            *cfg = AppConfig::default();
            self.pending_action = PopupAction::ConfigChanged;
        } else if tag == "set_uninstall" {
            self.toggle(PopupKind::ConfirmUninstall, 0, 180, screen_w, cfg);
        } else if tag == "uninst_toggle_cfg" {
            self.uninstall_delete_cfg = !self.uninstall_delete_cfg;
        } else if tag == "uninst_cancel" {
            self.close();
        } else if tag == "uninst_confirm" {
            let del_cfg = self.uninstall_delete_cfg;
            self.close_immediate();
            crate::config::uninstall_app(del_cfg);
            self.pending_action = PopupAction::ExitApp;
        } else if tag == "set_cancel" {
            if let Some(bak) = self.settings_backup.take() {
                *cfg = bak;
                self.pending_action = PopupAction::ConfigChanged;
            }
            self.close();
        } else if tag == "set_save" {
            let _ = cfg.save();
            self.settings_backup = None;
            self.pending_action = PopupAction::ConfigChanged;
            self.close();
        }
    }

    fn reopen_calendar(&mut self, cfg: &AppConfig, screen_w: i32) {
        let rems = reminders::list_for_date(&self.selected_date.format("%Y-%m-%d").to_string());
        let extra = if rems.is_empty() { 0 } else { 40 + (rems.len().min(4) as i32) * 34 };
        self.kind = PopupKind::Calendar;
        self.w = 400;
        self.h = 276 + extra;
        let phys_w = (self.w as f32 * self.dpi_scale).round() as i32;
        self.x = (screen_w - phys_w) / 2;
        self.y = ((cfg.bar_height + cfg.bar_padding_top + 6) as f32 * self.dpi_scale).round() as i32;
    }

    fn handle_click(&mut self, x: f32, y: f32, right_click: bool) {
        if let Some(hit) = self.hits.iter().find(|h| rect_contains(h.rect, x, y)).cloned() {
            LAST_CLICK.with(|c| {
                *c.borrow_mut() = Some((hit.tag, x, right_click));
            });
        }
    }
}

thread_local! {
    pub static LAST_CLICK: RefCell<Option<(String, f32, bool)>> = const { RefCell::new(None) };
}

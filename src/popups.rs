use chrono::{Datelike, Local, NaiveDate};
use std::cell::RefCell;
use std::time::{Duration, Instant};
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    VK_BACK, VK_DOWN, VK_ESCAPE, VK_RETURN, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, SetForegroundWindow,
    ShowWindow, CS_HREDRAW, CS_VREDRAW, SW_HIDE, SW_SHOW, SW_SHOWNOACTIVATE, WM_CHAR, WM_KEYDOWN,
    WM_KILLFOCUS, WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_RBUTTONDOWN, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::config::AppConfig;
use crate::d2d::{
    draw_circle, draw_rounded_box, draw_text, draw_toggle_switch, rect_contains, rgba, D2DContext,
    FontWeight, TextAlign,
};
use crate::launcher::{filter_apps, launch_app, AppEntry};
use crate::media::MediaService;
use crate::notifications::{NotifItem, NotificationService};
use crate::reminders;
use crate::system_info::{self, AudioDeviceItem};
use crate::tray::{self, TrayAppItem};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PopupKind {
    None,
    QuickLaunch,
    Calendar,
    Volume,
    Notifications,
    Media,
    Tray,
    Power,
    ContextMenu,
    Settings,
    AddReminder(String), // YYYY-MM-DD
}

#[derive(Debug, Clone)]
pub enum PopupAction {
    None,
    ConfigChanged,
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
    pub hover_x: f32,
    pub hover_y: f32,
    hits: Vec<HitZone>,
    // Quick Launch state
    pub apps: Vec<AppEntry>,
    pub query: String,
    pub selected_idx: usize,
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
    // Toast stack
    pub toasts: Vec<ActiveToast>,
    pub pending_action: PopupAction,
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
        let _ = ShowWindow(hwnd, SW_HIDE);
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
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            pm.hover_x = x;
            pm.hover_y = y;
            trigger_redraw();
            return LRESULT(0);
        }
        WM_KILLFOCUS => {
            // Keep Settings and AddReminder open until user explicitly saves/cancels
            if !matches!(pm.kind, PopupKind::Settings | PopupKind::AddReminder(_)) {
                pm.close();
                trigger_redraw();
            }
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            if vk == VK_ESCAPE.0 {
                pm.close();
                trigger_redraw();
                return LRESULT(0);
            }
            match &pm.kind {
                PopupKind::QuickLaunch => {
                    if vk == VK_DOWN.0 {
                        pm.selected_idx = pm.selected_idx.saturating_add(1).min(8);
                        trigger_redraw();
                    } else if vk == VK_UP.0 {
                        pm.selected_idx = pm.selected_idx.saturating_sub(1);
                        trigger_redraw();
                    } else if vk == VK_BACK.0 {
                        pm.query.pop();
                        pm.selected_idx = 0;
                        trigger_redraw();
                    } else if vk == VK_RETURN.0 {
                        let filtered = filter_apps(&pm.apps, &pm.query, 9);
                        if let Some(app) = filtered.get(pm.selected_idx).or_else(|| filtered.first())
                        {
                            launch_app(&app.path);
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
                            pm.query.push(c);
                            pm.selected_idx = 0;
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
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let right_click = msg == WM_RBUTTONDOWN;
            pm.handle_click(x, y, right_click);
            trigger_redraw();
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
    pub fn new(apps: Vec<AppEntry>) -> Self {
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
                hover_x: -1.0,
                hover_y: -1.0,
                hits: Vec::new(),
                apps,
                query: String::new(),
                selected_idx: 0,
                cal_year: today.year(),
                cal_month: today.month(),
                selected_date: today,
                add_rem_text: String::new(),
                add_rem_time: String::new(),
                add_rem_focus_time: false,
                tray_items: Vec::new(),
                audio_devices: Vec::new(),
                settings_backup: None,
                toasts: Vec::new(),
                pending_action: PopupAction::None,
            }
        }
    }

    pub fn bind_global(&mut self, on_redraw: Box<dyn Fn()>) {
        POPUP_PTR.with(|c| *c.borrow_mut() = self as *mut PopupManager);
        REDRAW_CB.with(|c| *c.borrow_mut() = Some(on_redraw));
    }

    pub fn toggle(&mut self, kind: PopupKind, x: i32, y: i32, screen_w: i32, cfg: &AppConfig) {
        if self.kind == kind {
            self.close();
            return;
        }
        self.kind = kind.clone();
        self.hover_x = -1.0;
        self.hover_y = -1.0;

        let (w, h) = match &kind {
            PopupKind::QuickLaunch => {
                self.query.clear();
                self.selected_idx = 0;
                (540, 400)
            }
            PopupKind::Calendar => {
                let rems = reminders::list_for_date(&self.selected_date.format("%Y-%m-%d").to_string());
                let extra = if rems.is_empty() { 0 } else { 36 + (rems.len().min(4) as i32) * 32 };
                (390, 260 + extra)
            }
            PopupKind::Volume => {
                self.audio_devices = system_info::list_audio_devices();
                (280, 90 + (self.audio_devices.len().min(4) as i32) * 34)
            }
            PopupKind::Notifications => (350, 380),
            PopupKind::Media => (340, 150),
            PopupKind::Tray => {
                self.tray_items = tray::list_tray_items();
                let rows = self.tray_items.len().clamp(1, 8) as i32;
                (240, 44 + rows * 34)
            }
            PopupKind::Power => (476, 264),
            PopupKind::ContextMenu => (190, 178),
            PopupKind::Settings => {
                self.settings_backup = Some(cfg.clone());
                (440, 520)
            }
            PopupKind::AddReminder(_) => {
                self.add_rem_text.clear();
                self.add_rem_time.clear();
                self.add_rem_focus_time = false;
                (340, 185)
            }
            PopupKind::None => (0, 0),
        };

        self.w = w;
        self.h = h;
        self.x = match kind {
            PopupKind::QuickLaunch | PopupKind::Power | PopupKind::Settings | PopupKind::AddReminder(_) => {
                (screen_w - w) / 2
            }
            _ => x.clamp(8, (screen_w - w - 8).max(8)),
        };
        self.y = match kind {
            PopupKind::QuickLaunch | PopupKind::Power | PopupKind::Settings | PopupKind::AddReminder(_) => {
                180
            }
            _ => y,
        };

        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(self.hwnd);
        }
    }

    pub fn close(&mut self) {
        self.kind = PopupKind::None;
        self.hits.clear();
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
            self.toasts.push(ActiveToast {
                item,
                hwnd,
                created: Instant::now(),
                width: cfg.toast.width,
                height: 84,
            });
        }
        self.render_toasts(cfg, screen_w, d2d);
    }

    pub fn tick_toasts(&mut self, cfg: &AppConfig, screen_w: i32, d2d: &D2DContext) {
        let ttl = Duration::from_millis(cfg.toast.duration_ms as u64);
        let before = self.toasts.len();
        self.toasts.retain(|t| {
            let expired = t.created.elapsed() >= ttl;
            if expired {
                unsafe {
                    let _ = DestroyWindow(t.hwnd);
                }
            }
            !expired
        });
        if self.toasts.len() != before && !self.toasts.is_empty() {
            self.render_toasts(cfg, screen_w, d2d);
        }
    }

    fn render_toasts(&self, cfg: &AppConfig, screen_w: i32, d2d: &D2DContext) {
        let fmt_app = d2d.make_format("Microsoft YaHei UI", 11.0, FontWeight::Medium, TextAlign::Left, false);
        let fmt_title = d2d.make_format("Microsoft YaHei UI", 13.0, FontWeight::SemiBold, TextAlign::Left, false);
        let fmt_body = d2d.make_format("Microsoft YaHei UI", 12.0, FontWeight::Normal, TextAlign::Left, true);

        let mut y = cfg.toast.offset_top;
        for t in &self.toasts {
            let x = screen_w - t.width - cfg.toast.offset_right;
            let w = t.width as f32;
            let h = t.height as f32;
            d2d.render_layered(t.hwnd, x, y, t.width, t.height, |rt| {
                draw_rounded_box(
                    rt,
                    D2D_RECT_F {
                        left: 1.0,
                        top: 1.0,
                        right: w - 1.0,
                        bottom: h - 1.0,
                    },
                    14.0,
                    rgba(18, 20, 28, 0.78),
                    Some((rgba(255, 255, 255, 0.22), 1.0)),
                );
                draw_text(
                    rt,
                    &t.item.app_name,
                    &fmt_app,
                    D2D_RECT_F { left: 14.0, top: 8.0, right: w - 14.0, bottom: 24.0 },
                    rgba(245, 247, 250, 0.65),
                );
                draw_text(
                    rt,
                    &t.item.title,
                    &fmt_title,
                    D2D_RECT_F { left: 14.0, top: 24.0, right: w - 14.0, bottom: 44.0 },
                    rgba(255, 255, 255, 0.98),
                );
                draw_text(
                    rt,
                    &t.item.body,
                    &fmt_body,
                    D2D_RECT_F { left: 14.0, top: 45.0, right: w - 14.0, bottom: h - 8.0 },
                    rgba(245, 247, 250, 0.82),
                );
            });
            y += t.height + cfg.toast.spacing;
        }
    }

    pub fn render(
        &mut self,
        d2d: &D2DContext,
        cfg: &mut AppConfig,
        media: &MediaService,
        notifs: &NotificationService,
    ) {
        if self.kind == PopupKind::None {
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
        let fmt_big = d2d.make_format("Microsoft YaHei UI", 42.0, FontWeight::Bold, TextAlign::Center, false);
        let fmt_icon = d2d.make_format("JetBrainsMono NFP", 22.0, FontWeight::Normal, TextAlign::Center, false);

        let mut new_hits: Vec<HitZone> = Vec::new();

        d2d.render_layered(self.hwnd, self.x, self.y, self.w, self.h, |rt| {
            // Smoked-glass outer card
            draw_rounded_box(
                rt,
                D2D_RECT_F { left: 1.0, top: 1.0, right: w - 1.0, bottom: h - 1.0 },
                14.0,
                rgba(20, 22, 30, 0.86),
                Some((rgba(255, 255, 255, 0.18), 1.0)),
            );

            match &kind {
                PopupKind::QuickLaunch => {
                    // Search bar
                    draw_rounded_box(
                        rt,
                        D2D_RECT_F { left: 14.0, top: 14.0, right: w - 14.0, bottom: 52.0 },
                        10.0,
                        rgba(255, 255, 255, 0.08),
                        Some((rgba(255, 255, 255, 0.16), 1.0)),
                    );
                    let display = if self.query.is_empty() {
                        "输入关键词搜索应用（回车启动，Esc 关闭）…"
                    } else {
                        &self.query
                    };
                    let col = if self.query.is_empty() {
                        rgba(245, 247, 250, 0.50)
                    } else {
                        rgba(255, 255, 255, 0.98)
                    };
                    draw_text(rt, display, &fmt_ui, D2D_RECT_F { left: 26.0, top: 14.0, right: w - 24.0, bottom: 52.0 }, col);

                    let filtered = filter_apps(&self.apps, &self.query, 9);
                    for (i, app) in filtered.iter().enumerate() {
                        let ry = 62.0 + i as f32 * 36.0;
                        let r = D2D_RECT_F { left: 14.0, top: ry, right: w - 14.0, bottom: ry + 32.0 };
                        let active = i == self.selected_idx || rect_contains(r, hx, hy);
                        if active {
                            draw_rounded_box(rt, r, 8.0, rgba(255, 255, 255, 0.14), None);
                        }
                        draw_text(rt, &app.name, &fmt_ui, D2D_RECT_F { left: 26.0, top: ry, right: w - 26.0, bottom: ry + 32.0 }, rgba(245, 247, 250, 0.95));
                        new_hits.push(HitZone { rect: r, tag: format!("launch:{i}") });
                    }
                }
                PopupKind::Calendar => {
                    // Left sidebar
                    let wd = ["周一", "周二", "周三", "周四", "周五", "周六", "周日"]
                        [self.selected_date.weekday().num_days_from_monday() as usize];
                    draw_text(rt, wd, &fmt_ui_c, D2D_RECT_F { left: 10.0, top: 36.0, right: 112.0, bottom: 58.0 }, rgba(245, 247, 250, 0.85));
                    draw_text(rt, &format!("{}年{}月", self.cal_year, self.cal_month), &fmt_small, D2D_RECT_F { left: 24.0, top: 60.0, right: 112.0, bottom: 80.0 }, rgba(245, 247, 250, 0.65));
                    draw_text(rt, &self.selected_date.day().to_string(), &fmt_big, D2D_RECT_F { left: 10.0, top: 84.0, right: 112.0, bottom: 144.0 }, rgba(255, 255, 255, 1.0));
                    if let Some(hol) = reminders::cn_holiday_name(self.selected_date) {
                        draw_text(rt, hol, &fmt_ui_c, D2D_RECT_F { left: 10.0, top: 150.0, right: 112.0, bottom: 172.0 }, rgba(255, 154, 162, 0.98));
                    }
                    // Prev / Next month buttons
                    let prev_r = D2D_RECT_F { left: 18.0, top: 196.0, right: 56.0, bottom: 222.0 };
                    let next_r = D2D_RECT_F { left: 64.0, top: 196.0, right: 102.0, bottom: 222.0 };
                    draw_rounded_box(rt, prev_r, 6.0, rgba(255, 255, 255, 0.10), None);
                    draw_rounded_box(rt, next_r, 6.0, rgba(255, 255, 255, 0.10), None);
                    draw_text(rt, "‹", &fmt_ui_c, prev_r, rgba(245, 247, 250, 0.9));
                    draw_text(rt, "›", &fmt_ui_c, next_r, rgba(245, 247, 250, 0.9));
                    new_hits.push(HitZone { rect: prev_r, tag: "cal_prev".into() });
                    new_hits.push(HitZone { rect: next_r, tag: "cal_next".into() });

                    // Weekday headers
                    let headers = ["一", "二", "三", "四", "五", "六", "日"];
                    for (c, hd) in headers.iter().enumerate() {
                        let cx = 122.0 + c as f32 * 36.0;
                        draw_text(rt, hd, &fmt_ui_c, D2D_RECT_F { left: cx, top: 14.0, right: cx + 34.0, bottom: 36.0 }, rgba(245, 247, 250, 0.58));
                    }

                    // 6x7 date grid
                    let first = NaiveDate::from_ymd_opt(self.cal_year, self.cal_month, 1).unwrap();
                    let offset = first.weekday().num_days_from_monday() as i64;
                    let start = first - chrono::Duration::days(offset);
                    let rem_dates = reminders::dates_with_active_reminders();

                    for idx in 0..42 {
                        let d = start + chrono::Duration::days(idx);
                        let row = (idx / 7) as f32;
                        let col = (idx % 7) as f32;
                        let cx = 122.0 + col * 36.0;
                        let cy = 42.0 + row * 33.0;
                        let cell = D2D_RECT_F { left: cx, top: cy, right: cx + 34.0, bottom: cy + 30.0 };
                        let in_month = d.month() == self.cal_month;
                        let is_sel = d == self.selected_date;
                        let is_hol = cfg.clock.show_holidays && reminders::cn_holiday_name(d).is_some();
                        let dstr = d.format("%Y-%m-%d").to_string();
                        let has_rem = rem_dates.contains(&dstr);

                        if is_sel {
                            draw_rounded_box(rt, cell, 8.0, rgba(245, 247, 250, 0.95), None);
                        } else if rect_contains(cell, hx, hy) {
                            draw_rounded_box(rt, cell, 8.0, rgba(255, 255, 255, 0.12), None);
                        }

                        let tcol = if is_sel {
                            rgba(20, 22, 30, 1.0)
                        } else if !in_month {
                            if is_hol { rgba(255, 154, 162, 0.35) } else { rgba(245, 247, 250, 0.24) }
                        } else if is_hol {
                            rgba(255, 154, 162, 0.98)
                        } else {
                            rgba(245, 247, 250, 0.92)
                        };
                        draw_text(rt, &d.day().to_string(), &fmt_ui_c, cell, tcol);

                        if has_rem {
                            let dot = if is_sel { rgba(20, 22, 30, 0.9) } else { rgba(255, 154, 162, 1.0) };
                            draw_circle(rt, cx + 17.0, cy + 25.0, 2.2, dot);
                        }
                        new_hits.push(HitZone { rect: cell, tag: format!("cal_day:{dstr}") });
                    }

                    // Bottom reminders for selected date
                    let sel_str = self.selected_date.format("%Y-%m-%d").to_string();
                    let rems = reminders::list_for_date(&sel_str);
                    if !rems.is_empty() {
                        draw_text(rt, &format!("{sel_str} 备忘（右键日期添加）"), &fmt_small, D2D_RECT_F { left: 14.0, top: 248.0, right: w - 14.0, bottom: 268.0 }, rgba(245, 247, 250, 0.65));
                        for (i, r) in rems.iter().take(4).enumerate() {
                            let ry = 272.0 + i as f32 * 30.0;
                            let row_r = D2D_RECT_F { left: 14.0, top: ry, right: w - 14.0, bottom: ry + 26.0 };
                            draw_rounded_box(rt, row_r, 7.0, rgba(255, 255, 255, 0.08), None);
                            let chk_r = D2D_RECT_F { left: 18.0, top: ry + 3.0, right: 38.0, bottom: ry + 23.0 };
                            draw_rounded_box(rt, chk_r, 5.0, if r.done { rgba(245, 247, 250, 0.95) } else { rgba(255, 255, 255, 0.12) }, None);
                            if r.done {
                                draw_text(rt, "✓", &fmt_ui_c, chk_r, rgba(20, 22, 30, 1.0));
                            }
                            let label = if r.time.is_empty() { r.text.clone() } else { format!("{} {}", r.time, r.text) };
                            draw_text(rt, &label, &fmt_small, D2D_RECT_F { left: 46.0, top: ry + 4.0, right: w - 62.0, bottom: ry + 24.0 }, if r.done { rgba(245, 247, 250, 0.42) } else { rgba(245, 247, 250, 0.95) });
                            let del_r = D2D_RECT_F { left: w - 56.0, top: ry + 3.0, right: w - 18.0, bottom: ry + 23.0 };
                            draw_rounded_box(rt, del_r, 5.0, rgba(255, 154, 162, 0.18), None);
                            draw_text(rt, "删除", &fmt_small, del_r, rgba(255, 154, 162, 0.95));
                            new_hits.push(HitZone { rect: chk_r, tag: format!("rem_toggle:{}", r.id) });
                            new_hits.push(HitZone { rect: del_r, tag: format!("rem_del:{}", r.id) });
                        }
                    }
                }
                PopupKind::AddReminder(date_str) => {
                    draw_text(rt, &format!("添加备忘 · {date_str}"), &fmt_title, D2D_RECT_F { left: 16.0, top: 14.0, right: w - 16.0, bottom: 38.0 }, rgba(255, 255, 255, 1.0));
                    let f1 = D2D_RECT_F { left: 16.0, top: 48.0, right: w - 16.0, bottom: 80.0 };
                    let f2 = D2D_RECT_F { left: 16.0, top: 90.0, right: w - 16.0, bottom: 122.0 };
                    draw_rounded_box(rt, f1, 8.0, rgba(255, 255, 255, 0.10), Some((if !self.add_rem_focus_time { rgba(255, 255, 255, 0.45) } else { rgba(255, 255, 255, 0.16) }, 1.0)));
                    draw_rounded_box(rt, f2, 8.0, rgba(255, 255, 255, 0.10), Some((if self.add_rem_focus_time { rgba(255, 255, 255, 0.45) } else { rgba(255, 255, 255, 0.16) }, 1.0)));
                    draw_text(rt, if self.add_rem_text.is_empty() { "输入备忘内容…" } else { &self.add_rem_text }, &fmt_ui, D2D_RECT_F { left: 26.0, top: 48.0, right: w - 26.0, bottom: 80.0 }, rgba(245, 247, 250, 0.92));
                    draw_text(rt, if self.add_rem_time.is_empty() { "提醒时间 HH:MM（可选）" } else { &self.add_rem_time }, &fmt_ui, D2D_RECT_F { left: 26.0, top: 90.0, right: w - 26.0, bottom: 122.0 }, rgba(245, 247, 250, 0.85));
                    new_hits.push(HitZone { rect: f1, tag: "rem_focus_text".into() });
                    new_hits.push(HitZone { rect: f2, tag: "rem_focus_time".into() });

                    let cancel_r = D2D_RECT_F { left: w - 156.0, top: 138.0, right: w - 90.0, bottom: 168.0 };
                    let save_r = D2D_RECT_F { left: w - 82.0, top: 138.0, right: w - 16.0, bottom: 168.0 };
                    draw_rounded_box(rt, cancel_r, 8.0, rgba(255, 255, 255, 0.10), None);
                    draw_rounded_box(rt, save_r, 8.0, rgba(245, 247, 250, 0.92), None);
                    draw_text(rt, "取消", &fmt_ui_c, cancel_r, rgba(245, 247, 250, 0.9));
                    draw_text(rt, "保存", &fmt_ui_c, save_r, rgba(20, 22, 30, 1.0));
                    new_hits.push(HitZone { rect: cancel_r, tag: "rem_cancel".into() });
                    new_hits.push(HitZone { rect: save_r, tag: format!("rem_save:{date_str}") });
                }
                PopupKind::Volume => {
                    let vol = system_info::get_volume_state();
                    draw_text(rt, &format!("系统音量  {}%", vol.level), &fmt_title, D2D_RECT_F { left: 16.0, top: 12.0, right: w - 70.0, bottom: 36.0 }, rgba(255, 255, 255, 1.0));
                    let mute_r = D2D_RECT_F { left: w - 64.0, top: 12.0, right: w - 14.0, bottom: 36.0 };
                    draw_rounded_box(rt, mute_r, 6.0, rgba(255, 255, 255, 0.12), None);
                    draw_text(rt, if vol.muted { "已静音" } else { "静音" }, &fmt_ui_c, mute_r, rgba(245, 247, 250, 0.9));
                    new_hits.push(HitZone { rect: mute_r, tag: "vol_mute".into() });

                    // Slider track
                    let track = D2D_RECT_F { left: 16.0, top: 52.0, right: w - 16.0, bottom: 58.0 };
                    draw_rounded_box(rt, track, 3.0, rgba(255, 255, 255, 0.20), None);
                    let fill_w = (w - 32.0) * (vol.level as f32 / 100.0);
                    draw_rounded_box(rt, D2D_RECT_F { left: 16.0, top: 52.0, right: 16.0 + fill_w, bottom: 58.0 }, 3.0, rgba(245, 247, 250, 0.92), None);
                    draw_circle(rt, 16.0 + fill_w, 55.0, 6.5, rgba(255, 255, 255, 1.0));
                    new_hits.push(HitZone { rect: D2D_RECT_F { left: 12.0, top: 40.0, right: w - 12.0, bottom: 70.0 }, tag: "vol_slider".into() });

                    for (i, dev) in self.audio_devices.iter().take(4).enumerate() {
                        let ry = 80.0 + i as f32 * 32.0;
                        let dr = D2D_RECT_F { left: 14.0, top: ry, right: w - 14.0, bottom: ry + 28.0 };
                        draw_rounded_box(rt, dr, 7.0, if dev.active { rgba(255, 255, 255, 0.16) } else { rgba(255, 255, 255, 0.05) }, None);
                        draw_text(rt, &dev.name, &fmt_ui, D2D_RECT_F { left: 24.0, top: ry, right: w - 24.0, bottom: ry + 28.0 }, rgba(245, 247, 250, 0.92));
                    }
                }
                PopupKind::Notifications => {
                    draw_text(rt, "通知中心", &fmt_title, D2D_RECT_F { left: 16.0, top: 12.0, right: w - 90.0, bottom: 38.0 }, rgba(255, 255, 255, 1.0));
                    let clr_r = D2D_RECT_F { left: w - 82.0, top: 12.0, right: w - 14.0, bottom: 36.0 };
                    draw_rounded_box(rt, clr_r, 8.0, rgba(255, 255, 255, 0.12), None);
                    draw_text(rt, "全部清除", &fmt_ui_c, clr_r, rgba(245, 247, 250, 0.92));
                    new_hits.push(HitZone { rect: clr_r, tag: "notif_clear".into() });

                    let list = notifs.snapshot();
                    if list.is_empty() {
                        draw_text(rt, "暂无新通知", &fmt_ui_c, D2D_RECT_F { left: 16.0, top: 150.0, right: w - 16.0, bottom: 190.0 }, rgba(245, 247, 250, 0.55));
                    } else {
                        for (i, n) in list.iter().take(5).enumerate() {
                            let ry = 48.0 + i as f32 * 64.0;
                            let cr = D2D_RECT_F { left: 14.0, top: ry, right: w - 14.0, bottom: ry + 58.0 };
                            draw_rounded_box(rt, cr, 10.0, rgba(255, 255, 255, 0.08), Some((rgba(255, 255, 255, 0.10), 1.0)));
                            draw_text(rt, &format!("{} · {}", n.app_name, n.title), &fmt_ui, D2D_RECT_F { left: 24.0, top: ry + 4.0, right: w - 24.0, bottom: ry + 26.0 }, rgba(255, 255, 255, 0.96));
                            draw_text(rt, &n.body, &fmt_small, D2D_RECT_F { left: 24.0, top: ry + 28.0, right: w - 24.0, bottom: ry + 52.0 }, rgba(245, 247, 250, 0.72));
                        }
                    }
                }
                PopupKind::Media => {
                    let ms = media.snapshot();
                    draw_text(rt, if ms.title.is_empty() { "当前无媒体播放" } else { &ms.title }, &fmt_title, D2D_RECT_F { left: 18.0, top: 18.0, right: w - 18.0, bottom: 44.0 }, rgba(255, 255, 255, 1.0));
                    draw_text(rt, &ms.artist, &fmt_ui, D2D_RECT_F { left: 18.0, top: 46.0, right: w - 18.0, bottom: 70.0 }, rgba(245, 247, 250, 0.72));

                    let btns = [("media_prev", "\u{f048}"), ("media_play", if ms.is_playing { "\u{f04c}" } else { "\u{f04b}" }), ("media_next", "\u{f051}")];
                    for (i, (tag, glyph)) in btns.iter().enumerate() {
                        let bx = 66.0 + i as f32 * 76.0;
                        let br = D2D_RECT_F { left: bx, top: 88.0, right: bx + 56.0, bottom: 128.0 };
                        draw_rounded_box(rt, br, 10.0, if rect_contains(br, hx, hy) { rgba(255, 255, 255, 0.20) } else { rgba(255, 255, 255, 0.10) }, None);
                        draw_text(rt, glyph, &fmt_icon, br, rgba(255, 255, 255, 0.95));
                        new_hits.push(HitZone { rect: br, tag: (*tag).into() });
                    }
                }
                PopupKind::Tray => {
                    draw_text(rt, "后台托盘应用", &fmt_title, D2D_RECT_F { left: 14.0, top: 10.0, right: w - 14.0, bottom: 34.0 }, rgba(255, 255, 255, 0.95));
                    if self.tray_items.is_empty() {
                        draw_text(rt, "未检测到托盘应用", &fmt_small, D2D_RECT_F { left: 14.0, top: 44.0, right: w - 14.0, bottom: 70.0 }, rgba(245, 247, 250, 0.55));
                    } else {
                        for (i, item) in self.tray_items.iter().take(8).enumerate() {
                            let ry = 40.0 + i as f32 * 32.0;
                            let r = D2D_RECT_F { left: 10.0, top: ry, right: w - 10.0, bottom: ry + 28.0 };
                            if rect_contains(r, hx, hy) {
                                draw_rounded_box(rt, r, 7.0, rgba(255, 255, 255, 0.14), None);
                            }
                            draw_text(rt, &item.name, &fmt_ui, D2D_RECT_F { left: 20.0, top: ry, right: w - 20.0, bottom: ry + 28.0 }, rgba(245, 247, 250, 0.92));
                            new_hits.push(HitZone { rect: r, tag: format!("tray_click:{}", item.name) });
                        }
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
                        ("ctx_restore", "恢复原生任务栏"),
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
                PopupKind::Settings => {
                    draw_text(rt, "状态栏设置", &fmt_title, D2D_RECT_F { left: 20.0, top: 16.0, right: w - 60.0, bottom: 42.0 }, rgba(255, 255, 255, 1.0));
                    let x_r = D2D_RECT_F { left: w - 46.0, top: 14.0, right: w - 18.0, bottom: 42.0 };
                    draw_rounded_box(rt, x_r, 8.0, rgba(255, 255, 255, 0.10), None);
                    draw_text(rt, "×", &fmt_ui_c, x_r, rgba(245, 247, 250, 0.9));
                    new_hits.push(HitZone { rect: x_r, tag: "set_cancel".into() });

                    // Opacity slider (live preview)
                    draw_text(rt, &format!("胶囊透明度   {}%", (cfg.pill_alpha * 100.0).round() as i32), &fmt_ui, D2D_RECT_F { left: 20.0, top: 54.0, right: w - 20.0, bottom: 76.0 }, rgba(245, 247, 250, 0.9));
                    let s_track = D2D_RECT_F { left: 20.0, top: 82.0, right: w - 20.0, bottom: 88.0 };
                    draw_rounded_box(rt, s_track, 3.0, rgba(255, 255, 255, 0.20), None);
                    let ratio = ((cfg.pill_alpha - 0.20) / 0.75).clamp(0.0, 1.0);
                    let fw = (w - 40.0) * ratio;
                    draw_rounded_box(rt, D2D_RECT_F { left: 20.0, top: 82.0, right: 20.0 + fw, bottom: 88.0 }, 3.0, rgba(245, 247, 250, 0.92), None);
                    draw_circle(rt, 20.0 + fw, 85.0, 6.5, rgba(255, 255, 255, 1.0));
                    new_hits.push(HitZone { rect: D2D_RECT_F { left: 16.0, top: 72.0, right: w - 16.0, bottom: 98.0 }, tag: "set_alpha".into() });

                    // Bar height & radius steppers
                    let row_y = 108.0;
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

                    // Toast toggle
                    let ty = 148.0;
                    draw_text(rt, "启用右上角通知横幅", &fmt_ui, D2D_RECT_F { left: 20.0, top: ty, right: w - 70.0, bottom: ty + 24.0 }, rgba(245, 247, 250, 0.92));
                    draw_toggle_switch(rt, w - 58.0, ty + 3.0, cfg.toast.enabled);
                    new_hits.push(HitZone { rect: D2D_RECT_F { left: 20.0, top: ty, right: w - 20.0, bottom: ty + 24.0 }, tag: "set_toast".into() });

                    // Modules 2-col switches
                    draw_text(rt, "顶栏模块", &fmt_small, D2D_RECT_F { left: 20.0, top: 184.0, right: w - 20.0, bottom: 204.0 }, rgba(245, 247, 250, 0.62));
                    let mods: [(&str, &str, bool); 11] = [
                        ("mod_ql", "快速启动", cfg.modules.quick_launch),
                        ("mod_tb", "任务栏", cfg.modules.taskbar),
                        ("mod_ck", "时钟与日历", cfg.modules.clock),
                        ("mod_md", "播放控制", cfg.modules.media),
                        ("mod_cpu", "CPU", cfg.modules.cpu),
                        ("mod_mem", "内存", cfg.modules.memory),
                        ("mod_ime", "输入法", cfg.modules.language),
                        ("mod_vol", "音量", cfg.modules.volume),
                        ("mod_tray", "系统托盘", cfg.modules.systray),
                        ("mod_ntf", "通知", cfg.modules.notifications),
                        ("mod_pwr", "电源菜单", cfg.modules.power_menu),
                    ];
                    for (i, (tag, lbl, val)) in mods.iter().enumerate() {
                        let col = (i % 2) as f32;
                        let row = (i / 2) as f32;
                        let mx = 20.0 + col * 204.0;
                        let my = 212.0 + row * 36.0;
                        draw_text(rt, lbl, &fmt_ui, D2D_RECT_F { left: mx, top: my, right: mx + 140.0, bottom: my + 24.0 }, rgba(245, 247, 250, 0.92));
                        draw_toggle_switch(rt, mx + 150.0, my + 3.0, *val);
                        new_hits.push(HitZone { rect: D2D_RECT_F { left: mx, top: my, right: mx + 190.0, bottom: my + 26.0 }, tag: (*tag).into() });
                    }

                    // Footer: Reset / Cancel / Save
                    let fy = h - 48.0;
                    let reset_r = D2D_RECT_F { left: 20.0, top: fy, right: 124.0, bottom: fy + 32.0 };
                    let cancel_r = D2D_RECT_F { left: w - 180.0, top: fy, right: w - 114.0, bottom: fy + 32.0 };
                    let save_r = D2D_RECT_F { left: w - 106.0, top: fy, right: w - 20.0, bottom: fy + 32.0 };
                    draw_rounded_box(rt, reset_r, 8.0, rgba(255, 255, 255, 0.10), None);
                    draw_rounded_box(rt, cancel_r, 8.0, rgba(255, 255, 255, 0.10), None);
                    draw_rounded_box(rt, save_r, 8.0, rgba(245, 247, 250, 0.92), None);
                    draw_text(rt, "恢复默认设置", &fmt_ui_c, reset_r, rgba(245, 247, 250, 0.9));
                    draw_text(rt, "取消", &fmt_ui_c, cancel_r, rgba(245, 247, 250, 0.9));
                    draw_text(rt, "保存并应用", &fmt_ui_c, save_r, rgba(20, 22, 30, 1.0));
                    new_hits.push(HitZone { rect: reset_r, tag: "set_reset".into() });
                    new_hits.push(HitZone { rect: cancel_r, tag: "set_cancel".into() });
                    new_hits.push(HitZone { rect: save_r, tag: "set_save".into() });
                }
                PopupKind::None => {}
            }
        });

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
        screen_w: i32,
    ) {
        if let Some(idx_s) = tag.strip_prefix("launch:") {
            if let Ok(i) = idx_s.parse::<usize>() {
                let filtered = filter_apps(&self.apps, &self.query, 9);
                if let Some(app) = filtered.get(i) {
                    launch_app(&app.path);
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
        } else if tag == "cal_next" {
            if self.cal_month == 12 {
                self.cal_month = 1;
                self.cal_year += 1;
            } else {
                self.cal_month += 1;
            }
        } else if let Some(dstr) = tag.strip_prefix("cal_day:") {
            if let Ok(d) = NaiveDate::parse_from_str(dstr, "%Y-%m-%d") {
                self.selected_date = d;
                if right_click {
                    self.toggle(PopupKind::AddReminder(dstr.to_string()), 0, 180, screen_w, cfg);
                } else {
                    let rems = reminders::list_for_date(dstr);
                    self.h = 260 + if rems.is_empty() { 0 } else { 36 + (rems.len().min(4) as i32) * 32 };
                }
            }
        } else if let Some(id) = tag.strip_prefix("rem_toggle:") {
            reminders::toggle_done(id);
        } else if let Some(id) = tag.strip_prefix("rem_del:") {
            reminders::delete(id);
        } else if tag == "rem_focus_text" {
            self.add_rem_focus_time = false;
        } else if tag == "rem_focus_time" {
            self.add_rem_focus_time = true;
        } else if tag == "rem_cancel" {
            self.kind = PopupKind::Calendar;
        } else if let Some(dstr) = tag.strip_prefix("rem_save:") {
            if !self.add_rem_text.trim().is_empty() {
                reminders::add(dstr, &self.add_rem_text, &self.add_rem_time);
            }
            self.add_rem_text.clear();
            self.add_rem_time.clear();
            self.kind = PopupKind::Calendar;
        } else if tag == "vol_mute" {
            system_info::toggle_mute();
        } else if tag == "vol_slider" {
            let ratio = ((click_x - 16.0) / (self.w as f32 - 32.0)).clamp(0.0, 1.0);
            system_info::set_volume_level((ratio * 100.0).round() as u32);
        } else if tag == "notif_clear" {
            notifs.clear_all();
        } else if tag == "media_prev" {
            media.prev_track();
        } else if tag == "media_play" {
            media.toggle_play_pause();
        } else if tag == "media_next" {
            media.next_track();
        } else if let Some(name) = tag.strip_prefix("tray_click:") {
            tray::invoke_tray_item(name);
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
            crate::taskbar_ctrl::restore_native_taskbar();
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
                "mod_ntf" => cfg.modules.notifications = !cfg.modules.notifications,
                "mod_pwr" => cfg.modules.power_menu = !cfg.modules.power_menu,
                _ => {}
            }
            self.pending_action = PopupAction::ConfigChanged;
        } else if tag == "set_reset" {
            *cfg = AppConfig::default();
            self.pending_action = PopupAction::ConfigChanged;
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

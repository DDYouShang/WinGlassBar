#![windows_subsystem = "windows"]

mod config;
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
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, VK_SPACE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, GetSystemMetrics,
    PostQuitMessage, RegisterClassW, SetTimer, ShowWindow, TranslateMessage, CS_HREDRAW,
    CS_VREDRAW, MSG, SM_CXSCREEN, SW_SHOWNOACTIVATE, WM_DESTROY, WM_HOTKEY, WM_LBUTTONDOWN,
    WM_MBUTTONDOWN, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONDOWN, WM_TIMER, WM_USER, WNDCLASSW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use config::AppConfig;
use d2d::{
    draw_circle, draw_rounded_box, draw_text, rect_contains, rgba, D2DContext, FontWeight,
    TextAlign,
};
use media::MediaService;
use notifications::NotificationService;
use popups::{PopupAction, PopupKind, PopupManager, LAST_CLICK};
use system_info::{CpuTracker, MemoryInfo, VolumeState};
use window_list::TaskbarApp;

const APPBAR_CALLBACK: u32 = WM_USER + 101;
const TIMER_REFRESH: usize = 1;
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
    screen_w: i32,
    cfg: AppConfig,
    d2d: D2DContext,
    cpu: CpuTracker,
    mem: MemoryInfo,
    mem_show_percent: bool,
    ime: &'static str,
    vol: VolumeState,
    apps: Vec<TaskbarApp>,
    media: MediaService,
    notifs: NotificationService,
    popups: PopupManager,
    hits: Vec<BarHit>,
    hover_x: f32,
    hover_y: f32,
    last_minute: String,
    tick_count: u64,
}

thread_local! {
    static APP_PTR: RefCell<*mut BarApp> = const { RefCell::new(std::ptr::null_mut()) };
}

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);

        // Single-instance mutex
        let _mutex = CreateMutexW(None, true, w!("Local\\NiriBarWinSingleInstance"));
        if windows::Win32::Foundation::GetLastError()
            == windows::Win32::Foundation::ERROR_ALREADY_EXISTS
        {
            return;
        }
    }

    let cfg = AppConfig::load();
    if cfg.align_taskbar_top || cfg.hide_native_taskbar {
        taskbar_ctrl::align_native_taskbar_top_and_autohide(
            cfg.align_taskbar_top,
            cfg.hide_native_taskbar,
        );
    }
    if cfg.hide_native_taskbar {
        taskbar_ctrl::set_taskbar_autohide_state(true);
        taskbar_ctrl::hide_native_taskbar();
    }

    popups::register_popup_classes();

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

        let screen_w = GetSystemMetrics(SM_CXSCREEN);
        let total_h = cfg.bar_height + cfg.bar_padding_top;

        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            w!("NiriBarMainWnd"),
            w!("niri-bar-win"),
            WS_POPUP,
            0,
            0,
            screen_w,
            total_h,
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

        taskbar_ctrl::register_appbar(hwnd, screen_w, total_h, APPBAR_CALLBACK);
        let _ = RegisterHotKey(hwnd, HOTKEY_QL, MOD_CONTROL | MOD_ALT, VK_SPACE.0 as u32);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        SetTimer(hwnd, TIMER_REFRESH, 1000, None);

        let mut app = Box::new(BarApp {
            hwnd,
            tooltip_hwnd,
            screen_w,
            cfg,
            d2d,
            cpu: CpuTracker::default(),
            mem: system_info::sample_memory(),
            mem_show_percent: false,
            ime: system_info::sample_ime_label(),
            vol: system_info::get_volume_state(),
            apps: window_list::list_taskbar_apps(hwnd),
            media,
            notifs,
            popups: PopupManager::new(installed_apps),
            hits: Vec::new(),
            hover_x: -1.0,
            hover_y: -1.0,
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
        WM_TIMER => {
            app.on_tick();
            return LRESULT(0);
        }
        WM_HOTKEY => {
            if wparam.0 as i32 == HOTKEY_QL {
                app.popups.toggle(PopupKind::QuickLaunch, 0, 180, app.screen_w, &app.cfg);
                app.render_popup();
            }
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            app.hover_x = (lparam.0 & 0xFFFF) as i16 as f32;
            app.hover_y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            app.render();
            app.render_tooltip();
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
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            app.on_bar_click(x, y, msg);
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
    fn on_tick(&mut self) {
        self.tick_count += 1;
        self.cpu.sample();
        self.mem = system_info::sample_memory();
        self.ime = system_info::sample_ime_label();
        self.vol = system_info::get_volume_state();
        self.apps = window_list::list_taskbar_apps(self.hwnd);

        // Drain new Windows notifications -> built-in smoked-glass Toast
        for item in self.notifs.drain_new_toasts() {
            self.popups.show_toast(item, &self.cfg, self.screen_w, &self.d2d);
        }
        self.popups.tick_toasts(&self.cfg, self.screen_w, &self.d2d);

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

        self.render();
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
                self.screen_w,
            );
        }
        match self.popups.pending_action.clone() {
            PopupAction::ConfigChanged => {
                self.popups.pending_action = PopupAction::None;
                let total_h = self.cfg.bar_height + self.cfg.bar_padding_top;
                taskbar_ctrl::update_appbar_height(self.hwnd, self.screen_w, total_h);
                self.render();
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
    }

    fn render_popup(&mut self) {
        self.popups
            .render(&self.d2d, &mut self.cfg, &self.media, &self.notifs);
    }

    fn hit_at(&self, x: f32, y: f32) -> Option<&BarHit> {
        self.hits.iter().find(|h| rect_contains(h.rect, x, y))
    }

    fn on_bar_click(&mut self, x: f32, y: f32, msg: u32) {
        let hit = self.hit_at(x, y).cloned();
        let popup_y = self.cfg.bar_height + self.cfg.bar_padding_top + 6;

        let Some(h) = hit else {
            if msg == WM_RBUTTONDOWN {
                self.popups.toggle(
                    PopupKind::ContextMenu,
                    x as i32,
                    popup_y,
                    self.screen_w,
                    &self.cfg,
                );
                self.render_popup();
            }
            return;
        };

        if msg == WM_RBUTTONDOWN && !h.id.starts_with("app:") && h.id != "cpu" && h.id != "memory" && h.id != "volume" {
            self.popups.toggle(
                PopupKind::ContextMenu,
                x as i32,
                popup_y,
                self.screen_w,
                &self.cfg,
            );
            self.render_popup();
            return;
        }

        if h.id == "quick_launch" {
            self.popups.toggle(PopupKind::QuickLaunch, 0, 180, self.screen_w, &self.cfg);
        } else if let Some(raw) = h.id.strip_prefix("app:") {
            if let Ok(hwnd_val) = raw.parse::<isize>() {
                if msg == WM_RBUTTONDOWN {
                    window_list::close_window(hwnd_val);
                } else {
                    window_list::toggle_window(hwnd_val);
                }
            }
        } else if h.id == "clock" {
            self.popups.toggle(
                PopupKind::Calendar,
                (self.screen_w - 390) / 2,
                popup_y,
                self.screen_w,
                &self.cfg,
            );
        } else if h.id == "media_prev" {
            self.media.prev_track();
        } else if h.id == "media_play" {
            self.media.toggle_play_pause();
        } else if h.id == "media_next" {
            self.media.next_track();
        } else if h.id == "media" {
            if msg == WM_MBUTTONDOWN {
                self.media.toggle_play_pause();
            } else {
                self.popups.toggle(PopupKind::Media, x as i32 - 140, popup_y, self.screen_w, &self.cfg);
            }
        } else if h.id == "cpu" {
            if msg == WM_RBUTTONDOWN {
                system_info::open_task_manager();
            }
        } else if h.id == "memory" {
            if msg == WM_RBUTTONDOWN {
                system_info::open_task_manager();
            } else {
                self.mem_show_percent = !self.mem_show_percent;
            }
        } else if h.id == "volume" {
            if msg == WM_RBUTTONDOWN {
                system_info::toggle_mute();
                self.vol = system_info::get_volume_state();
            } else {
                self.popups.toggle(PopupKind::Volume, x as i32 - 140, popup_y, self.screen_w, &self.cfg);
            }
        } else if h.id == "systray" {
            self.popups.toggle(PopupKind::Tray, x as i32 - 120, popup_y, self.screen_w, &self.cfg);
        } else if h.id == "notifications" {
            self.popups.toggle(
                PopupKind::Notifications,
                self.screen_w - 360,
                popup_y,
                self.screen_w,
                &self.cfg,
            );
        } else if h.id == "power" {
            self.popups.toggle(PopupKind::Power, 0, 180, self.screen_w, &self.cfg);
        }

        self.render();
        self.render_popup();
    }

    fn render_tooltip(&self) {
        let Some(hit) = self.hit_at(self.hover_x, self.hover_y) else {
            unsafe {
                let _ = ShowWindow(self.tooltip_hwnd, windows::Win32::UI::WindowsAndMessaging::SW_HIDE);
            }
            return;
        };
        if hit.tooltip.is_empty() {
            unsafe {
                let _ = ShowWindow(self.tooltip_hwnd, windows::Win32::UI::WindowsAndMessaging::SW_HIDE);
            }
            return;
        }
        let fmt = self.d2d.make_format("Microsoft YaHei UI", 12.0, FontWeight::Medium, TextAlign::Left, true);
        let (tw, th) = self.d2d.measure_text(&hit.tooltip, &fmt, 280.0);
        let w = (tw.ceil() as i32 + 20).clamp(60, 300);
        let h = (th.ceil() as i32 + 12).clamp(28, 160);
        let x = ((hit.rect.left + hit.rect.right) * 0.5 - w as f32 * 0.5)
            .clamp(8.0, (self.screen_w - w - 8) as f32) as i32;
        let y = self.cfg.bar_height + self.cfg.bar_padding_top + 6;
        unsafe {
            let _ = ShowWindow(self.tooltip_hwnd, SW_SHOWNOACTIVATE);
        }
        self.d2d.render_layered(self.tooltip_hwnd, x, y, w, h, |rt| {
            draw_rounded_box(
                rt,
                D2D_RECT_F { left: 1.0, top: 1.0, right: w as f32 - 1.0, bottom: h as f32 - 1.0 },
                8.0,
                rgba(20, 22, 30, 0.72),
                Some((rgba(255, 255, 255, 0.22), 1.0)),
            );
            draw_text(
                rt,
                &hit.tooltip,
                &fmt,
                D2D_RECT_F { left: 10.0, top: 6.0, right: w as f32 - 10.0, bottom: h as f32 - 6.0 },
                rgba(245, 247, 250, 0.96),
            );
        });
    }

    fn render(&mut self) {
        let total_h = self.cfg.bar_height + self.cfg.bar_padding_top;
        let top = self.cfg.bar_padding_top as f32;
        let bottom = total_h as f32;
        let pad_x = self.cfg.bar_padding_x as f32;
        let r = self.cfg.pill_radius;
        let alpha = self.cfg.pill_alpha;
        let hover_alpha = (alpha + 0.20).min(0.94);
        let hx = self.hover_x;
        let hy = self.hover_y;

        let fmt_mono = self.d2d.make_format("JetBrainsMono NFP", 12.0, FontWeight::Medium, TextAlign::Center, false);
        let fmt_icon = self.d2d.make_format("JetBrainsMono NFP", 13.0, FontWeight::Normal, TextAlign::Center, false);
        let fmt_ui = self.d2d.make_format("Microsoft YaHei UI", 12.0, FontWeight::Medium, TextAlign::Center, false);

        let mut new_hits: Vec<BarHit> = Vec::new();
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

        self.d2d.render_layered(self.hwnd, 0, 0, self.screen_w, total_h, |rt| {
            let draw_pill = |rect: D2D_RECT_F| {
                let hov = rect_contains(rect, hx, hy);
                draw_rounded_box(
                    rt,
                    rect,
                    r,
                    rgba(18, 20, 28, if hov { hover_alpha } else { alpha }),
                    Some((rgba(255, 255, 255, if hov { 0.36 } else { 0.22 }), 1.0)),
                );
            };

            // ===== LEFT GROUP =====
            let mut lx = pad_x;
            if self.cfg.modules.quick_launch {
                let rect = D2D_RECT_F { left: lx, top, right: lx + 32.0, bottom };
                draw_pill(rect);
                draw_text(rt, "\u{f002}", &fmt_icon, rect, rgba(245, 247, 250, 0.96));
                new_hits.push(BarHit { rect, id: "quick_launch".into(), tooltip: "快速启动 (Ctrl+Alt+Space)".into() });
                lx += 38.0;
            }
            if self.cfg.modules.taskbar && !self.apps.is_empty() {
                let shown = self.apps.len().min(8);
                let tb_w = 8.0 + shown as f32 * 30.0;
                let tb_rect = D2D_RECT_F { left: lx, top, right: lx + tb_w, bottom };
                draw_pill(tb_rect);
                for (i, app) in self.apps.iter().take(shown).enumerate() {
                    let ax = lx + 4.0 + i as f32 * 30.0;
                    let ar = D2D_RECT_F { left: ax, top: top + 3.0, right: ax + 26.0, bottom: bottom - 3.0 };
                    if app.is_foreground {
                        draw_rounded_box(rt, ar, 7.0, rgba(255, 255, 255, 0.24), Some((rgba(255, 255, 255, 0.42), 1.0)));
                    } else if rect_contains(ar, hx, hy) {
                        draw_rounded_box(rt, ar, 7.0, rgba(255, 255, 255, 0.14), None);
                    }
                    draw_text(rt, &app.short_label, &fmt_ui, ar, if app.is_minimized { rgba(245, 247, 250, 0.55) } else { rgba(245, 247, 250, 0.96) });
                    new_hits.push(BarHit { rect: ar, id: format!("app:{}", app.hwnd), tooltip: app.title.clone() });
                }
            }

            // ===== CENTER GROUP (Clock + Reminder Dot) =====
            if self.cfg.modules.clock {
                let (cw, _) = self.d2d.measure_text(&clock_str, &fmt_mono, 260.0);
                let extra = if today_rems.is_empty() { 0.0 } else { 14.0 };
                let pill_w = cw + 24.0 + extra;
                let cx = (self.screen_w as f32 - pill_w) * 0.5;
                let rect = D2D_RECT_F { left: cx, top, right: cx + pill_w, bottom };
                draw_pill(rect);
                draw_text(
                    rt,
                    &clock_str,
                    &fmt_mono,
                    D2D_RECT_F { left: cx + 8.0, top, right: cx + pill_w - 8.0 - extra, bottom },
                    rgba(245, 247, 250, 0.98),
                );
                if !today_rems.is_empty() {
                    draw_circle(rt, cx + pill_w - 12.0, (top + bottom) * 0.5, 3.5, rgba(255, 154, 162, 1.0));
                }
                let tip = if today_rems.is_empty() {
                    now.format("%Y年%m月%d日 %A").to_string()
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

            // ===== RIGHT GROUP (built right-to-left) =====
            let mut rx = self.screen_w as f32 - pad_x;

            if self.cfg.modules.power_menu {
                let rect = D2D_RECT_F { left: rx - 32.0, top, right: rx, bottom };
                draw_pill(rect);
                draw_text(rt, "\u{f011}", &fmt_icon, rect, rgba(255, 154, 162, 0.98));
                new_hits.push(BarHit { rect, id: "power".into(), tooltip: "电源菜单".into() });
                rx -= 38.0;
            }
            if self.cfg.modules.notifications {
                let rect = D2D_RECT_F { left: rx - 32.0, top, right: rx, bottom };
                draw_pill(rect);
                draw_text(rt, "\u{f0f3}", &fmt_icon, rect, rgba(245, 247, 250, 0.96));
                new_hits.push(BarHit { rect, id: "notifications".into(), tooltip: "通知中心".into() });
                rx -= 38.0;
            }
            if self.cfg.modules.systray {
                let rect = D2D_RECT_F { left: rx - 32.0, top, right: rx, bottom };
                draw_pill(rect);
                draw_text(rt, "\u{f104}", &fmt_icon, rect, rgba(245, 247, 250, 0.85));
                new_hits.push(BarHit { rect, id: "systray".into(), tooltip: "后台托盘应用".into() });
                rx -= 38.0;
            }
            if self.cfg.modules.volume {
                let (vw, _) = self.d2d.measure_text(&vol_str, &fmt_mono, 120.0);
                let pw = vw + 20.0;
                let rect = D2D_RECT_F { left: rx - pw, top, right: rx, bottom };
                draw_pill(rect);
                draw_text(rt, &vol_str, &fmt_mono, rect, rgba(245, 247, 250, 0.96));
                new_hits.push(BarHit { rect, id: "volume".into(), tooltip: "左键调节 · 滚轮增减 · 右键静音".into() });
                rx -= pw + 6.0;
            }
            if self.cfg.modules.language {
                let rect = D2D_RECT_F { left: rx - 32.0, top, right: rx, bottom };
                draw_pill(rect);
                draw_text(rt, self.ime, &fmt_ui, rect, rgba(245, 247, 250, 0.96));
                new_hits.push(BarHit { rect, id: "language".into(), tooltip: "输入法状态 (Shift 切换)".into() });
                rx -= 38.0;
            }
            if self.cfg.modules.memory {
                let (mw, _) = self.d2d.measure_text(&mem_str, &fmt_mono, 150.0);
                let pw = mw + 20.0;
                let rect = D2D_RECT_F { left: rx - pw, top, right: rx, bottom };
                draw_pill(rect);
                draw_text(rt, &mem_str, &fmt_mono, rect, rgba(245, 247, 250, 0.96));
                new_hits.push(BarHit { rect, id: "memory".into(), tooltip: "左键切换百分比 · 右键任务管理器".into() });
                rx -= pw + 6.0;
            }
            if self.cfg.modules.cpu {
                let (cw, _) = self.d2d.measure_text(&cpu_str, &fmt_mono, 110.0);
                let pw = cw + 20.0;
                let rect = D2D_RECT_F { left: rx - pw, top, right: rx, bottom };
                draw_pill(rect);
                draw_text(rt, &cpu_str, &fmt_mono, rect, rgba(245, 247, 250, 0.96));
                new_hits.push(BarHit { rect, id: "cpu".into(), tooltip: "右键打开任务管理器".into() });
                rx -= pw + 6.0;
            }
            if self.cfg.modules.media && ms.active {
                let title_short: String = ms.title.chars().take(12).collect();
                let (tw, _) = self.d2d.measure_text(&title_short, &fmt_ui, 160.0);
                let pw = tw + 86.0;
                let rect = D2D_RECT_F { left: rx - pw, top, right: rx, bottom };
                draw_pill(rect);
                let title_r = D2D_RECT_F { left: rect.left + 10.0, top, right: rect.right - 68.0, bottom };
                draw_text(rt, &title_short, &fmt_ui, title_r, rgba(245, 247, 250, 0.96));
                new_hits.push(BarHit { rect: title_r, id: "media".into(), tooltip: format!("{} - {}", ms.title, ms.artist) });

                let p_r = D2D_RECT_F { left: rect.right - 66.0, top, right: rect.right - 46.0, bottom };
                let t_r = D2D_RECT_F { left: rect.right - 46.0, top, right: rect.right - 26.0, bottom };
                let n_r = D2D_RECT_F { left: rect.right - 26.0, top, right: rect.right - 6.0, bottom };
                draw_text(rt, "\u{f048}", &fmt_icon, p_r, rgba(245, 247, 250, 0.92));
                draw_text(rt, if ms.is_playing { "\u{f04c}" } else { "\u{f04b}" }, &fmt_icon, t_r, rgba(245, 247, 250, 0.98));
                draw_text(rt, "\u{f051}", &fmt_icon, n_r, rgba(245, 247, 250, 0.92));
                new_hits.push(BarHit { rect: p_r, id: "media_prev".into(), tooltip: "上一曲".into() });
                new_hits.push(BarHit { rect: t_r, id: "media_play".into(), tooltip: "播放 / 暂停".into() });
                new_hits.push(BarHit { rect: n_r, id: "media_next".into(), tooltip: "下一曲".into() });
            }
        });

        self.hits = new_hits;
    }
}

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Gdi::AddFontResourceW;
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, SetPriorityClass, ABOVE_NORMAL_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS,
};
use windows::Win32::UI::WindowsAndMessaging::{SendNotifyMessageW, HWND_BROADCAST, WM_FONTCHANGE};

const EMBEDDED_MONO_FONT: &[u8] = include_bytes!("../assets/WinGlassBarMono.ttf");

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub bar_height: i32,
    pub bar_padding_top: i32,
    pub bar_padding_x: i32,
    pub pill_alpha: f32,
    pub pill_radius: f32,
    pub hide_native_taskbar: bool,
    pub align_taskbar_top: bool,
    pub high_priority: bool,
    pub modules: ModulesConfig,
    pub toast: ToastConfig,
    pub clock: ClockConfig,
    pub quick_launch_hotkey: String,
    pub pinned_tray_apps: Vec<String>,
    pub tray_order: Vec<String>,
    pub free_pill_layout: bool,
    pub left_order: Vec<String>,
    pub right_order: Vec<String>,
    pub free_pill_x: HashMap<String, f32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ModulesConfig {
    pub quick_launch: bool,
    pub taskbar: bool,
    pub clock: bool,
    pub media: bool,
    pub cpu: bool,
    pub memory: bool,
    pub language: bool,
    pub volume: bool,
    pub systray: bool,
    pub notifications: bool,
    pub power_menu: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ToastConfig {
    pub enabled: bool,
    pub duration_ms: u32,
    pub max_visible: usize,
    pub width: i32,
    pub offset_top: i32,
    pub offset_right: i32,
    pub spacing: i32,
    pub enable_windows_dnd: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ClockConfig {
    pub show_holidays: bool,
    pub show_24h: bool,
}

impl Default for ModulesConfig {
    fn default() -> Self {
        Self {
            quick_launch: true,
            taskbar: true,
            clock: true,
            media: true,
            cpu: true,
            memory: true,
            language: true,
            volume: true,
            systray: true,
            notifications: true,
            power_menu: true,
        }
    }
}

impl Default for ToastConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            duration_ms: 5000,
            max_visible: 4,
            width: 340,
            offset_top: 46,
            offset_right: 10,
            spacing: 8,
            enable_windows_dnd: true,
        }
    }
}

impl Default for ClockConfig {
    fn default() -> Self {
        Self {
            show_holidays: true,
            show_24h: true,
        }
    }
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            bar_height: 36,
            bar_padding_top: 6,
            bar_padding_x: 10,
            pill_alpha: 0.50,
            pill_radius: 12.0,
            hide_native_taskbar: true,
            align_taskbar_top: true,
            high_priority: true,
            modules: ModulesConfig::default(),
            toast: ToastConfig::default(),
            clock: ClockConfig::default(),
            quick_launch_hotkey: "ctrl+alt+space".to_string(),
            pinned_tray_apps: vec!["QQ".to_string(), "网易云音乐".to_string()],
            tray_order: Vec::new(),
            free_pill_layout: false,
            left_order: vec!["quick_launch".into(), "taskbar".into()],
            right_order: vec![
                "media".into(),
                "cpu".into(),
                "memory".into(),
                "language".into(),
                "volume".into(),
                "systray".into(),
                "notifications".into(),
                "power".into(),
            ],
            free_pill_x: HashMap::new(),
        }
    }
}

pub fn config_dir() -> PathBuf {
    let base = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    let new_dir = base.join(".config").join("WinGlassBar");
    if !new_dir.exists() {
        for legacy in ["glassbar", "niri-bar-win"] {
            let old_dir = base.join(".config").join(legacy);
            if old_dir.exists() {
                let _ = fs::create_dir_all(&new_dir);
                if let Ok(rd) = fs::read_dir(&old_dir) {
                    for entry in rd.flatten() {
                        let p = entry.path();
                        if p.is_file() {
                            if let Some(fname) = p.file_name() {
                                let _ = fs::copy(&p, new_dir.join(fname));
                            }
                        }
                    }
                }
                break;
            }
        }
    }
    new_dir
}

/// Ensure our subsetted JetBrainsMono NFP icon+mono font (67 KB) is registered for the current user
/// so icons render identically on any Windows 11 PC without installing any external fonts.
pub fn ensure_embedded_font() {
    let local_app = std::env::var("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| config_dir());
    let font_dir = local_app.join("WinGlassBar");
    let _ = fs::create_dir_all(&font_dir);
    let font_path = font_dir.join("WinGlassBarMono.ttf");

    let needs_write = match fs::metadata(&font_path) {
        Ok(m) => m.len() as usize != EMBEDDED_MONO_FONT.len(),
        Err(_) => true,
    };
    if needs_write {
        let _ = fs::write(&font_path, EMBEDDED_MONO_FONT);
    }

    let wide_path: Vec<u16> = font_path
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Fonts"),
            0,
            KEY_WRITE,
            &mut hkey,
        )
        .is_ok()
        {
            let bytes = std::slice::from_raw_parts(
                wide_path.as_ptr() as *const u8,
                wide_path.len() * 2,
            );
            let _ = RegSetValueExW(
                hkey,
                w!("JetBrainsMono NFP (WinGlassBar)"),
                0,
                REG_SZ,
                Some(bytes),
            );
            let _ = RegCloseKey(hkey);
        }
        if AddFontResourceW(PCWSTR(wide_path.as_ptr())) > 0 {
            let _ = SendNotifyMessageW(HWND_BROADCAST, WM_FONTCHANGE, WPARAM(0), LPARAM(0));
            let _ = HWND::default();
        }
    }
}

const RUN_KEY_PATH: PCWSTR = w!("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Run");
const RUN_VALUE_NAME: PCWSTR = w!("WinGlassBar");

pub fn is_autostart_enabled() -> bool {
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY_PATH, 0, KEY_READ, &mut hkey).is_err() {
            return false;
        }
        let mut len: u32 = 0;
        let exists = RegQueryValueExW(hkey, RUN_VALUE_NAME, None, None, None, Some(&mut len)).is_ok()
            && len > 2;
        let _ = RegCloseKey(hkey);
        exists
    }
}

pub fn set_autostart_enabled(enable: bool) {
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY_PATH, 0, KEY_WRITE, &mut hkey).is_err() {
            return;
        }
        if enable {
            if let Ok(exe) = std::env::current_exe() {
                let cmd = format!("\"{}\"", exe.to_string_lossy());
                let wide: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
                let bytes = std::slice::from_raw_parts(
                    wide.as_ptr() as *const u8,
                    wide.len() * 2,
                );
                let _ = RegSetValueExW(hkey, RUN_VALUE_NAME, 0, REG_SZ, Some(bytes));
            }
        } else {
            let _ = RegDeleteValueW(hkey, RUN_VALUE_NAME);
        }
        let _ = RegCloseKey(hkey);
    }
}

pub fn apply_process_priority(high: bool) {
    unsafe {
        let cls = if high {
            ABOVE_NORMAL_PRIORITY_CLASS
        } else {
            NORMAL_PRIORITY_CLASS
        };
        let _ = SetPriorityClass(GetCurrentProcess(), cls);
    }
}

/// Complete, zero-UAC uninstall: restores native bottom taskbar, removes autostart & font
/// registrations, cleans local data (optionally user config), and schedules silent exe self-delete.
pub fn uninstall_app(delete_config: bool) {
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    // 1. Restore native taskbar (bottom edge, auto-hide off)
    crate::taskbar_ctrl::restore_native_taskbar();

    // 2. Remove HKCU Run autostart entries & Scheduled Tasks
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY_PATH, 0, KEY_WRITE, &mut hkey).is_ok() {
            for val in [w!("WinGlassBar"), w!("GlassBar"), w!("NiriBarWin")] {
                let _ = RegDeleteValueW(hkey, val);
            }
            let _ = RegCloseKey(hkey);
        }

        // 3. Remove embedded font registration
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Fonts"),
            0,
            KEY_WRITE,
            &mut hkey,
        )
        .is_ok()
        {
            let _ = RegDeleteValueW(hkey, w!("JetBrainsMono NFP (WinGlassBar)"));
            let _ = RegCloseKey(hkey);
        }
        let _ = SendNotifyMessageW(HWND_BROADCAST, WM_FONTCHANGE, WPARAM(0), LPARAM(0));
    }

    for task in ["WinGlassBar", "GlassBar", "NiriBarWin"] {
        let _ = Command::new("schtasks")
            .args(["/Delete", "/TN", task, "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }

    // 4. Clean local data directory (font copy, etc.) & optionally user config directory
    if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
        let base = PathBuf::from(local_app);
        for d in ["WinGlassBar", "GlassBar"] {
            let p = base.join(d);
            if p.exists() {
                let _ = fs::remove_dir_all(&p);
            }
        }
    }
    if delete_config {
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
        let cfg_root = home.join(".config");
        for d in ["WinGlassBar", "glassbar", "niri-bar-win"] {
            let p = cfg_root.join(d);
            if p.exists() {
                let _ = fs::remove_dir_all(&p);
            }
        }
    }

    // 5. Restart Explorer so bottom taskbar returns cleanly
    crate::taskbar_ctrl::restart_explorer_once();

    // 6. Schedule silent self-delete of current executable after this process exits
    if let Ok(exe) = std::env::current_exe() {
        let exe_s = exe.to_string_lossy().to_string();
        let cmd = format!("ping 127.0.0.1 -n 2 > nul & del /F /Q \"{}\"", exe_s);
        let _ = Command::new("cmd")
            .args(["/C", &cmd])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
}

pub fn config_path() -> PathBuf {
    config_dir().join("config.toml")
}

pub fn reminders_path() -> PathBuf {
    config_dir().join("reminders.json")
}

impl AppConfig {
    pub fn load() -> Self {
        let path = config_path();
        if let Ok(content) = fs::read_to_string(&path) {
            if let Ok(cfg) = toml::from_str::<AppConfig>(&content) {
                return cfg;
            }
        }
        let cfg = Self::default();
        let _ = cfg.save();
        cfg
    }

    pub fn save(&self) -> Result<(), String> {
        let dir = config_dir();
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let text = toml::to_string_pretty(self).map_err(|e| e.to_string())?;
        fs::write(config_path(), text).map_err(|e| e.to_string())
    }
}

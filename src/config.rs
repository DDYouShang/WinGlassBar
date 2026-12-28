use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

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
    pub modules: ModulesConfig,
    pub toast: ToastConfig,
    pub clock: ClockConfig,
    pub quick_launch_hotkey: String,
    pub pinned_tray_apps: Vec<String>,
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
            modules: ModulesConfig::default(),
            toast: ToastConfig::default(),
            clock: ClockConfig::default(),
            quick_launch_hotkey: "ctrl+alt+space".to_string(),
            pinned_tray_apps: vec!["QQ".to_string(), "网易云音乐".to_string()],
        }
    }
}

pub fn config_dir() -> PathBuf {
    let base = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    base.join(".config").join("niri-bar-win")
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

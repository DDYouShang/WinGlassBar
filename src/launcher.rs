use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};
use windows::core::{w, Interface, PCWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER, STGM_READ,
};
use windows::Win32::UI::Shell::{ExtractIconExW, IShellLinkW, ShellExecuteW, ShellLink};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, HICON, SW_SHOWNORMAL};

use crate::config::config_dir;
use crate::d2d::{file_path_icon_bgra, hicon_to_bgra, BgraImage};

#[derive(Clone)]
pub struct AppEntry {
    pub name: String,
    pub path: PathBuf,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LauncherTab {
    Frequent,
    Pinned,
    All,
}

#[derive(Default, Clone, Serialize, Deserialize)]
struct UsageStat {
    count: u32,
    last_used: u64,
}

#[derive(Default, Clone, Serialize, Deserialize)]
struct LauncherState {
    #[serde(default)]
    usage: HashMap<String, UsageStat>,
    #[serde(default)]
    pinned: Vec<String>,
    #[serde(default)]
    hidden: Vec<String>,
}

static APP_ICON_CACHE: OnceLock<Mutex<HashMap<PathBuf, Option<Arc<BgraImage>>>>> = OnceLock::new();
static APP_ICON_LOADING: OnceLock<Mutex<std::collections::HashSet<PathBuf>>> = OnceLock::new();
static LAUNCHER_STATE: OnceLock<Mutex<LauncherState>> = OnceLock::new();

fn state_path() -> PathBuf {
    config_dir().join("launcher_state.json")
}

fn load_state_from_disk() -> LauncherState {
    fs::read_to_string(state_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_state_to_disk(st: &LauncherState) {
    let dir = config_dir();
    let _ = fs::create_dir_all(&dir);
    if let Ok(json) = serde_json::to_string_pretty(st) {
        let _ = fs::write(state_path(), json);
    }
}

fn state_lock() -> &'static Mutex<LauncherState> {
    LAUNCHER_STATE.get_or_init(|| Mutex::new(load_state_from_disk()))
}

fn key_of(name: &str) -> String {
    name.trim().to_lowercase()
}

pub fn is_pinned(name: &str) -> bool {
    let k = key_of(name);
    state_lock()
        .lock()
        .map(|g| g.pinned.iter().any(|p| p == &k))
        .unwrap_or(false)
}

pub fn toggle_pin(name: &str) -> bool {
    let k = key_of(name);
    let Ok(mut g) = state_lock().lock() else {
        return false;
    };
    let now_pinned = if let Some(pos) = g.pinned.iter().position(|p| p == &k) {
        g.pinned.remove(pos);
        false
    } else {
        g.pinned.push(k);
        true
    };
    save_state_to_disk(&g);
    now_pinned
}

pub fn hide_app(name: &str) {
    let k = key_of(name);
    if let Ok(mut g) = state_lock().lock() {
        if !g.hidden.iter().any(|h| h == &k) {
            g.hidden.push(k.clone());
        }
        g.pinned.retain(|p| p != &k);
        g.usage.remove(&k);
        save_state_to_disk(&g);
    }
}

pub fn remove_from_frequent(name: &str) {
    let k = key_of(name);
    if let Ok(mut g) = state_lock().lock() {
        g.usage.remove(&k);
        save_state_to_disk(&g);
    }
}

pub fn has_frequent() -> bool {
    state_lock()
        .lock()
        .map(|g| {
            g.usage
                .iter()
                .any(|(k, u)| u.count > 0 && !g.hidden.iter().any(|h| h == k))
        })
        .unwrap_or(false)
}

pub fn has_pinned() -> bool {
    state_lock()
        .lock()
        .map(|g| g.pinned.iter().any(|p| !g.hidden.iter().any(|h| h == p)))
        .unwrap_or(false)
}

fn record_launch(name: &str) {
    let k = key_of(name);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if let Ok(mut g) = state_lock().lock() {
        let entry = g.usage.entry(k).or_default();
        entry.count = entry.count.saturating_add(1);
        entry.last_used = now;
        save_state_to_disk(&g);
    }
}

fn expand_env_vars(s: &str) -> String {
    let mut out = s.to_string();
    for (k, v) in std::env::vars() {
        let pat = format!("%{k}%");
        if out.to_lowercase().contains(&pat.to_lowercase()) {
            let lower = out.to_lowercase();
            let pat_l = pat.to_lowercase();
            if let Some(pos) = lower.find(&pat_l) {
                out.replace_range(pos..pos + pat.len(), &v);
            }
        }
    }
    out
}

/// Resolve a `.lnk` file to `(target_exe_path, custom_icon_location_and_index)`.
fn resolve_lnk(lnk_path: &Path) -> (Option<PathBuf>, Option<(PathBuf, i32)>) {
    let wide: Vec<u16> = lnk_path
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let Ok(link): windows::core::Result<IShellLinkW> =
            CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
        else {
            return (None, None);
        };
        let Ok(pf): windows::core::Result<IPersistFile> = link.cast() else {
            return (None, None);
        };
        if pf.Load(PCWSTR(wide.as_ptr()), STGM_READ).is_err() {
            return (None, None);
        }

        let mut target_buf = [0u16; 1024];
        let target = if link
            .GetPath(&mut target_buf, std::ptr::null_mut(), 0)
            .is_ok()
        {
            let len = target_buf
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(target_buf.len());
            let s = String::from_utf16_lossy(&target_buf[..len]);
            let expanded = expand_env_vars(s.trim());
            if !expanded.is_empty() && Path::new(&expanded).exists() {
                Some(PathBuf::from(expanded))
            } else {
                None
            }
        } else {
            None
        };

        let mut icon_buf = [0u16; 1024];
        let mut icon_idx: i32 = 0;
        let icon_loc = if link.GetIconLocation(&mut icon_buf, &mut icon_idx).is_ok() {
            let len = icon_buf
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(icon_buf.len());
            let s = String::from_utf16_lossy(&icon_buf[..len]);
            let expanded = expand_env_vars(s.trim());
            if !expanded.is_empty() && Path::new(&expanded).exists() {
                Some((PathBuf::from(expanded), icon_idx))
            } else {
                None
            }
        } else {
            None
        };

        (target, icon_loc)
    }
}

fn extract_icon_from_file(path: &Path, idx: i32, size: i32) -> Option<BgraImage> {
    let wide: Vec<u16> = path
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        if wide.len() <= 260 {
            let mut path_arr = [0u16; 260];
            path_arr[..wide.len()].copy_from_slice(&wide);
            let mut hicon = HICON::default();
            let mut icon_id = 0u32;
            let n = windows::Win32::UI::WindowsAndMessaging::PrivateExtractIconsW(
                &path_arr,
                idx,
                size,
                size,
                Some(std::slice::from_mut(&mut hicon)),
                Some(&mut icon_id),
                0,
            );
            if n > 0 && !hicon.0.is_null() {
                let img = hicon_to_bgra(hicon, size);
                let _ = DestroyIcon(hicon);
                if img.is_some() {
                    return img;
                }
            }
        }
        let mut large = HICON::default();
        let count = ExtractIconExW(PCWSTR(wide.as_ptr()), idx, Some(&mut large), None, 1);
        if count > 0 && !large.0.is_null() {
            let img = hicon_to_bgra(large, size);
            let _ = DestroyIcon(large);
            return img;
        }
    }
    None
}

/// Non-blocking zero-copy icon lookup for 120Hz+ UI rendering:
/// returns an `Arc<BgraImage>` immediately from memory cache with zero byte copies.
pub fn get_app_icon_cached(path: &Path) -> Option<Arc<BgraImage>> {
    let cache = APP_ICON_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(g) = cache.lock() {
        if let Some(found) = g.get(path) {
            return found.clone();
        }
    }
    let loading = APP_ICON_LOADING.get_or_init(|| Mutex::new(std::collections::HashSet::new()));
    let should_spawn = loading
        .lock()
        .map(|mut s| s.insert(path.to_path_buf()))
        .unwrap_or(false);
    if should_spawn {
        let p = path.to_path_buf();
        std::thread::spawn(move || {
            let _ = get_app_icon(&p);
            if let Some(set) = APP_ICON_LOADING.get() {
                if let Ok(mut s) = set.lock() {
                    s.remove(&p);
                }
            }
        });
    }
    None
}

/// Preload all Start Menu app icons in a single low-impact background thread at startup
/// so opening Quick Launch and scrolling through "全部" is instant with zero frame drops.
pub fn preload_app_icons_async(apps: Vec<AppEntry>) {
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(800));
        for app in apps {
            let _ = get_app_icon(&app.path);
        }
    });
}

/// Get clean high-DPI (40x40) app icon WITHOUT the Windows `.lnk` shortcut arrow overlay.
pub fn get_app_icon(path: &Path) -> Option<Arc<BgraImage>> {
    let cache = APP_ICON_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(g) = cache.lock() {
        if let Some(found) = g.get(path) {
            return found.clone();
        }
    }

    let (target, icon_loc) = resolve_lnk(path);
    let img = icon_loc
        .as_ref()
        .and_then(|(p, idx)| extract_icon_from_file(p, *idx, 40))
        .or_else(|| {
            target
                .as_ref()
                .and_then(|t| extract_icon_from_file(t, 0, 40))
        })
        .or_else(|| {
            target
                .as_ref()
                .and_then(|t| file_path_icon_bgra(&t.to_string_lossy(), 40))
        })
        .or_else(|| file_path_icon_bgra(&path.to_string_lossy(), 40))
        .map(Arc::new);

    if let Ok(mut g) = cache.lock() {
        g.insert(path.to_path_buf(), img.clone());
    }
    img
}

pub fn scan_installed_apps() -> Vec<AppEntry> {
    let mut dirs_to_scan = Vec::new();
    if let Ok(pd) = std::env::var("PROGRAMDATA") {
        dirs_to_scan.push(PathBuf::from(pd).join("Microsoft\\Windows\\Start Menu\\Programs"));
    }
    if let Ok(ad) = std::env::var("APPDATA") {
        dirs_to_scan.push(PathBuf::from(ad).join("Microsoft\\Windows\\Start Menu\\Programs"));
    }

    let mut entries = Vec::new();
    for root in dirs_to_scan {
        collect_lnk(&root, &mut entries);
    }
    entries.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    entries.dedup_by(|a, b| a.name.eq_ignore_ascii_case(&b.name));
    entries
}

fn is_noisy_entry(name: &str) -> bool {
    let l = name.to_lowercase();
    let noisy = [
        "uninstall",
        "卸载",
        "help",
        "帮助",
        "文档",
        "网站",
        "说明书",
        "readme",
        "manual",
        "documentation",
        "website",
        "license",
        "release notes",
        "administrative tools",
        "ahk2exe",
        "window spy",
        "changelog",
    ];
    noisy.iter().any(|k| l.contains(k))
}

fn collect_lnk(dir: &Path, out: &mut Vec<AppEntry>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_lnk(&path, out);
        } else if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            if ext.eq_ignore_ascii_case("lnk") {
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                    if is_noisy_entry(stem) {
                        continue;
                    }
                    out.push(AppEntry {
                        name: stem.to_string(),
                        path,
                    });
                }
            }
        }
    }
}

pub fn filter_apps_for_tab(all: &[AppEntry], tab: LauncherTab, query: &str) -> Vec<AppEntry> {
    let st = state_lock().lock().map(|g| g.clone()).unwrap_or_default();
    let q = query.trim().to_lowercase();

    let is_hidden = |name: &str| {
        let k = key_of(name);
        st.hidden.iter().any(|h| h == &k)
    };

    if !q.is_empty() {
        let mut scored: Vec<(i32, bool, u32, u64, &AppEntry)> = all
            .iter()
            .filter(|a| !is_hidden(&a.name))
            .filter_map(|app| {
                let name_l = app.name.to_lowercase();
                let rank = if name_l == q {
                    0
                } else if name_l.starts_with(&q) {
                    1
                } else if name_l.contains(&q) {
                    2
                } else {
                    return None;
                };
                let pinned = st.pinned.iter().any(|p| p == &name_l);
                let stat = st.usage.get(&name_l).cloned().unwrap_or_default();
                Some((rank, pinned, stat.count, stat.last_used, app))
            })
            .collect();
        scored.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| b.2.cmp(&a.2))
                .then_with(|| b.3.cmp(&a.3))
                .then_with(|| a.4.name.to_lowercase().cmp(&b.4.name.to_lowercase()))
        });
        return scored.into_iter().map(|t| t.4.clone()).collect();
    }

    match tab {
        LauncherTab::Frequent => {
            let mut items: Vec<(u32, u64, &AppEntry)> = all
                .iter()
                .filter(|a| !is_hidden(&a.name))
                .filter_map(|app| {
                    let k = key_of(&app.name);
                    let stat = st.usage.get(&k)?;
                    if stat.count == 0 {
                        return None;
                    }
                    Some((stat.count, stat.last_used, app))
                })
                .collect();
            items.sort_by(|a, b| {
                b.0.cmp(&a.0)
                    .then_with(|| b.1.cmp(&a.1))
                    .then_with(|| a.2.name.to_lowercase().cmp(&b.2.name.to_lowercase()))
            });
            items.into_iter().map(|t| t.2.clone()).collect()
        }
        LauncherTab::Pinned => {
            let mut out = Vec::new();
            for pk in &st.pinned {
                if let Some(app) = all
                    .iter()
                    .find(|a| !is_hidden(&a.name) && key_of(&a.name) == *pk)
                {
                    out.push(app.clone());
                }
            }
            out
        }
        LauncherTab::All => all
            .iter()
            .filter(|a| !is_hidden(&a.name))
            .cloned()
            .collect(),
    }
}

pub fn launch_app(name: &str, path: &Path) {
    record_launch(name);
    let mut wide: Vec<u16> = path.to_string_lossy().encode_utf16().collect();
    wide.push(0);
    unsafe {
        ShellExecuteW(
            HWND::default(),
            w!("open"),
            PCWSTR(wide.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

pub fn launch_app_admin(name: &str, path: &Path) {
    record_launch(name);
    let mut wide: Vec<u16> = path.to_string_lossy().encode_utf16().collect();
    wide.push(0);
    unsafe {
        ShellExecuteW(
            HWND::default(),
            w!("runas"),
            PCWSTR(wide.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

pub fn open_app_location(path: &Path) {
    let (target, _) = resolve_lnk(path);
    let final_path = target.as_deref().unwrap_or(path);
    let args = format!("/select,\"{}\"", final_path.to_string_lossy());
    let mut wide_args: Vec<u16> = args.encode_utf16().collect();
    wide_args.push(0);
    unsafe {
        ShellExecuteW(
            HWND::default(),
            w!("open"),
            w!("explorer.exe"),
            PCWSTR(wide_args.as_ptr()),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

pub fn open_uninstall_apps() {
    unsafe {
        ShellExecuteW(
            HWND::default(),
            w!("open"),
            w!("ms-settings:appsfeatures"),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

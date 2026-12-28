use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone)]
pub struct AppEntry {
    pub name: String,
    pub path: PathBuf,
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

fn collect_lnk(dir: &Path, out: &mut Vec<AppEntry>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_lnk(&path, out);
        } else if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            if ext.eq_ignore_ascii_case("lnk") || ext.eq_ignore_ascii_case("url") {
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                    let lower = stem.to_lowercase();
                    if lower.contains("uninstall") || lower.contains("卸载") || lower.contains("help") {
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

pub fn filter_apps(all: &[AppEntry], query: &str, limit: usize) -> Vec<AppEntry> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return all.iter().take(limit).cloned().collect();
    }
    let mut scored: Vec<(i32, &AppEntry)> = all
        .iter()
        .filter_map(|app| {
            let name_l = app.name.to_lowercase();
            if name_l == q {
                Some((0, app))
            } else if name_l.starts_with(&q) {
                Some((1, app))
            } else if name_l.contains(&q) {
                Some((2, app))
            } else {
                None
            }
        })
        .collect();
    scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.name.cmp(&b.1.name)));
    scored.into_iter().take(limit).map(|(_, a)| a.clone()).collect()
}

pub fn launch_app(path: &Path) {
    let _ = Command::new("cmd")
        .args(["/C", "start", "", &path.to_string_lossy()])
        .spawn();
}

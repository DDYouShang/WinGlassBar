use chrono::{Datelike, Local, NaiveDate};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::config::reminders_path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Reminder {
    pub id: String,
    pub date: String, // YYYY-MM-DD
    pub time: String, // HH:MM or ""
    pub text: String,
    pub done: bool,
    pub notified: bool,
}

fn load_all() -> Vec<Reminder> {
    let path = reminders_path();
    if let Ok(content) = fs::read_to_string(&path) {
        if let Ok(list) = serde_json::from_str::<Vec<Reminder>>(&content) {
            return list;
        }
    }
    // Also migrate from legacy ~/.config/yasb/reminders.json if present on first load
    if let Some(home) = dirs::home_dir() {
        let legacy = home.join(".config").join("yasb").join("reminders.json");
        if let Ok(content) = fs::read_to_string(&legacy) {
            if let Ok(list) = serde_json::from_str::<Vec<Reminder>>(&content) {
                save_all(&list);
                return list;
            }
        }
    }
    Vec::new()
}

fn save_all(items: &[Reminder]) {
    let path = reminders_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(items) {
        let _ = fs::write(path, json);
    }
}

pub fn list_for_date(date_str: &str) -> Vec<Reminder> {
    let mut items: Vec<Reminder> = load_all()
        .into_iter()
        .filter(|r| r.date == date_str)
        .collect();
    items.sort_by(|a, b| {
        a.done.cmp(&b.done).then_with(|| {
            let ta = if a.time.is_empty() { "99:99" } else { &a.time };
            let tb = if b.time.is_empty() { "99:99" } else { &b.time };
            ta.cmp(tb)
        })
    });
    items
}

pub fn active_today() -> Vec<Reminder> {
    let today = Local::now().format("%Y-%m-%d").to_string();
    list_for_date(&today)
        .into_iter()
        .filter(|r| !r.done)
        .collect()
}

pub fn dates_with_active_reminders() -> HashSet<String> {
    load_all()
        .into_iter()
        .filter(|r| !r.done && !r.date.is_empty())
        .map(|r| r.date)
        .collect()
}

pub fn add(date_str: &str, text: &str, time_str: &str) -> Option<Reminder> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let item = Reminder {
        id: format!("{:x}", now_ms & 0xFFFF_FFFF),
        date: date_str.to_string(),
        time: time_str.trim().to_string(),
        text: text.to_string(),
        done: false,
        notified: false,
    };
    let mut all = load_all();
    all.push(item.clone());
    save_all(&all);
    Some(item)
}

pub fn toggle_done(id: &str) {
    let mut all = load_all();
    for r in &mut all {
        if r.id == id {
            r.done = !r.done;
            break;
        }
    }
    save_all(&all);
}

pub fn delete(id: &str) {
    let all: Vec<Reminder> = load_all().into_iter().filter(|r| r.id != id).collect();
    save_all(&all);
}

pub fn pop_due() -> Vec<Reminder> {
    let now = Local::now();
    let now_date = now.format("%Y-%m-%d").to_string();
    let now_time = now.format("%H:%M").to_string();
    let mut all = load_all();
    let mut due = Vec::new();
    let mut changed = false;

    for r in &mut all {
        if r.done || r.notified || r.time.trim().is_empty() {
            continue;
        }
        if r.date < now_date || (r.date == now_date && r.time.as_str() <= now_time.as_str()) {
            r.notified = true;
            due.push(r.clone());
            changed = true;
        }
    }
    if changed {
        save_all(&all);
    }
    due
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CnDayStatus {
    Rest, // 法定放假
    Work, // 调休上班
}

/// Official China State Council holiday & makeup workday schedule (2026–2027).
pub fn cn_day_status(d: NaiveDate) -> Option<CnDayStatus> {
    let (y, m, day) = (d.year(), d.month(), d.day());
    match (y, m, day) {
        // ===== 2026 放假 (休) =====
        (2026, 1, 1..=3) => Some(CnDayStatus::Rest),       // 元旦
        (2026, 2, 15..=23) => Some(CnDayStatus::Rest),     // 春节
        (2026, 4, 4..=6) => Some(CnDayStatus::Rest),       // 清明节
        (2026, 5, 1..=5) => Some(CnDayStatus::Rest),       // 劳动节
        (2026, 6, 19..=21) => Some(CnDayStatus::Rest),     // 端午节
        (2026, 9, 25..=27) => Some(CnDayStatus::Rest),     // 中秋节
        (2026, 10, 1..=7) => Some(CnDayStatus::Rest),      // 国庆节
        // ===== 2026 调休上班 (班) =====
        (2026, 1, 4)
        | (2026, 2, 14)
        | (2026, 2, 28)
        | (2026, 5, 9)
        | (2026, 9, 20)
        | (2026, 10, 10) => Some(CnDayStatus::Work),

        // ===== 2027 放假 (休) =====
        (2027, 1, 1..=3) => Some(CnDayStatus::Rest),       // 元旦
        (2027, 2, 5..=13) => Some(CnDayStatus::Rest),      // 春节
        (2027, 4, 3..=5) => Some(CnDayStatus::Rest),       // 清明节
        (2027, 5, 1..=5) => Some(CnDayStatus::Rest),       // 劳动节 (5天)
        (2027, 6, 9) => Some(CnDayStatus::Rest),           // 端午节
        (2027, 9, 15) => Some(CnDayStatus::Rest),          // 中秋节
        (2027, 10, 1..=7) => Some(CnDayStatus::Rest),      // 国庆节
        // ===== 2027 调休上班 (班) =====
        (2027, 1, 31)
        | (2027, 2, 14)
        | (2027, 5, 8)
        | (2027, 9, 26)
        | (2027, 10, 9) => Some(CnDayStatus::Work),

        _ => None,
    }
}

/// Built-in China statutory & major solar holidays (2025–2028)
pub fn cn_holiday_name(d: NaiveDate) -> Option<&'static str> {
    let (y, m, day) = (d.year(), d.month(), d.day());
    // Fixed solar holidays
    match (m, day) {
        (1, 1) => return Some("元旦"),
        (5, 1) | (5, 2) | (5, 3) => return Some("劳动节"),
        (10, 1) | (10, 2) | (10, 3) => return Some("国庆节"),
        _ => {}
    }
    // Lunar statutory holidays (2025–2028)
    match (y, m, day) {
        // 2025
        (2025, 1, 28) => Some("除夕"),
        (2025, 1, 29) | (2025, 1, 30) | (2025, 1, 31) => Some("春节"),
        (2025, 4, 4) => Some("清明节"),
        (2025, 5, 31) => Some("端午节"),
        (2025, 10, 6) => Some("中秋节"),
        // 2026
        (2026, 2, 16) => Some("除夕"),
        (2026, 2, 17) | (2026, 2, 18) | (2026, 2, 19) => Some("春节"),
        (2026, 4, 5) => Some("清明节"),
        (2026, 6, 19) => Some("端午节"),
        (2026, 9, 25) => Some("中秋节"),
        // 2027
        (2027, 2, 5) => Some("除夕"),
        (2027, 2, 6) | (2027, 2, 7) | (2027, 2, 8) => Some("春节"),
        (2027, 4, 5) => Some("清明节"),
        (2027, 6, 9) => Some("端午节"),
        (2027, 9, 15) => Some("中秋节"),
        // 2028
        (2028, 1, 25) => Some("除夕"),
        (2028, 1, 26) | (2028, 1, 27) | (2028, 1, 28) => Some("春节"),
        (2028, 4, 4) => Some("清明节"),
        (2028, 5, 28) => Some("端午节"),
        (2028, 10, 3) => Some("中秋节"),
        _ => None,
    }
}

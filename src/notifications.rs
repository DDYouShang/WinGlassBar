use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;
use windows::Foundation::Size;
use windows::Storage::Streams::{Buffer, DataReader, InputStreamOptions};
use windows::UI::Notifications::Management::{
    UserNotificationListener, UserNotificationListenerAccessStatus,
};
use windows::UI::Notifications::{KnownNotificationBindings, NotificationKinds, UserNotification};

use crate::d2d::{decode_image_bytes_bgra, BgraImage};

#[derive(Clone)]
pub struct NotifItem {
    pub id: u32,
    pub app_name: String,
    pub title: String,
    pub body: String,
    pub icon: Option<BgraImage>,
}

static NOTIF_ICON_CACHE: OnceLock<Mutex<HashMap<String, Option<BgraImage>>>> = OnceLock::new();

fn fetch_notif_icon(un: &UserNotification, app_name: &str) -> Option<BgraImage> {
    let cache = NOTIF_ICON_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(g) = cache.lock() {
        if let Some(found) = g.get(app_name) {
            return found.clone();
        }
    }

    let img = un
        .AppInfo()
        .ok()
        .and_then(|a| a.DisplayInfo().ok())
        .and_then(|d| d.GetLogo(Size { Width: 32.0, Height: 32.0 }).ok())
        .and_then(|stream_ref| stream_ref.OpenReadAsync().ok()?.get().ok())
        .and_then(|stream| {
            let sz = stream.Size().ok()?.min(1024 * 1024) as u32;
            if sz == 0 {
                return None;
            }
            let buf = Buffer::Create(sz).ok()?;
            let read_buf = stream
                .ReadAsync(&buf, sz, InputStreamOptions::None)
                .ok()?
                .get()
                .ok()?;
            let len = read_buf.Length().ok()? as usize;
            if len == 0 {
                return None;
            }
            let reader = DataReader::FromBuffer(&read_buf).ok()?;
            let mut bytes = vec![0u8; len];
            reader.ReadBytes(&mut bytes).ok()?;
            decode_image_bytes_bgra(&bytes)
        });

    if let Ok(mut g) = cache.lock() {
        g.insert(app_name.to_string(), img.clone());
    }
    img
}

#[derive(Clone)]
pub struct NotificationService {
    items: Arc<Mutex<Vec<NotifItem>>>,
    pending_toasts: Arc<Mutex<Vec<NotifItem>>>,
    dismissed_ids: Arc<Mutex<HashSet<u32>>>,
}

impl NotificationService {
    pub fn start() -> Self {
        let items = Arc::new(Mutex::new(Vec::new()));
        let pending_toasts = Arc::new(Mutex::new(Vec::new()));
        let dismissed_ids = Arc::new(Mutex::new(HashSet::new()));
        let items_bg = items.clone();
        let toasts_bg = pending_toasts.clone();
        let dismissed_bg = dismissed_ids.clone();

        thread::spawn(move || {
            let listener = match UserNotificationListener::Current() {
                Ok(l) => l,
                Err(_) => return,
            };
            let access = listener
                .RequestAccessAsync()
                .and_then(|op| op.get())
                .unwrap_or(UserNotificationListenerAccessStatus::Denied);
            if access != UserNotificationListenerAccessStatus::Allowed {
                return;
            }

            let mut seen_ids: Option<HashSet<u32>> = None;

            loop {
                if let Ok(list) = listener
                    .GetNotificationsAsync(NotificationKinds::Toast)
                    .and_then(|op| op.get())
                {
                    let dismissed = dismissed_bg
                        .lock()
                        .map(|g| g.clone())
                        .unwrap_or_default();

                    let mut current = Vec::new();
                    let mut current_ids = HashSet::new();
                    let count = list.Size().unwrap_or(0);
                    for i in 0..count {
                        if let Ok(un) = list.GetAt(i) {
                            let id = un.Id().unwrap_or(0);
                            current_ids.insert(id);
                            if dismissed.contains(&id) {
                                continue;
                            }
                            let app_name = un
                                .AppInfo()
                                .and_then(|a| a.DisplayInfo())
                                .and_then(|d| d.DisplayName())
                                .map(|s| s.to_string_lossy())
                                .unwrap_or_else(|_| "通知".to_string());

                            let icon = fetch_notif_icon(&un, &app_name);

                            let (mut title, mut body) = (String::new(), String::new());
                            if let Ok(notif) = un.Notification() {
                                if let Ok(visual) = notif.Visual() {
                                    if let Ok(binding) = visual
                                        .GetBinding(&KnownNotificationBindings::ToastGeneric().unwrap())
                                    {
                                        if let Ok(texts) = binding.GetTextElements() {
                                            let tc = texts.Size().unwrap_or(0);
                                            if tc >= 1 {
                                                title = texts
                                                    .GetAt(0)
                                                    .and_then(|t| t.Text())
                                                    .map(|s| s.to_string_lossy())
                                                    .unwrap_or_default();
                                            }
                                            if tc >= 2 {
                                                let mut parts = Vec::new();
                                                for j in 1..tc {
                                                    if let Ok(t) =
                                                        texts.GetAt(j).and_then(|x| x.Text())
                                                    {
                                                        let s = t.to_string_lossy();
                                                        if !s.trim().is_empty() {
                                                            parts.push(s);
                                                        }
                                                    }
                                                }
                                                body = parts.join(" ");
                                            }
                                        }
                                    }
                                }
                            }
                            if title.is_empty() && body.is_empty() {
                                title = app_name.clone();
                            }
                            current.push(NotifItem {
                                id,
                                app_name,
                                title,
                                body,
                                icon,
                            });
                        }
                    }

                    current.reverse(); // newest first
                    if let Some(ref prev) = seen_ids {
                        let mut fresh = Vec::new();
                        for it in &current {
                            if !prev.contains(&it.id) {
                                fresh.push(it.clone());
                            }
                        }
                        if !fresh.is_empty() {
                            if let Ok(mut q) = toasts_bg.lock() {
                                q.extend(fresh);
                            }
                        }
                    }
                    seen_ids = Some(current_ids);
                    if let Ok(mut g) = items_bg.lock() {
                        *g = current;
                    }
                }
                thread::sleep(Duration::from_millis(1200));
            }
        });

        Self {
            items,
            pending_toasts,
            dismissed_ids,
        }
    }

    pub fn snapshot(&self) -> Vec<NotifItem> {
        self.items.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn drain_new_toasts(&self) -> Vec<NotifItem> {
        if let Ok(mut q) = self.pending_toasts.lock() {
            let out = q.clone();
            q.clear();
            return out;
        }
        Vec::new()
    }

    pub fn push_internal_toast(&self, app_name: &str, title: &str, body: &str) {
        let item = NotifItem {
            id: 0,
            app_name: app_name.to_string(),
            title: title.to_string(),
            body: body.to_string(),
            icon: None,
        };
        if let Ok(mut q) = self.pending_toasts.lock() {
            q.push(item.clone());
        }
        if let Ok(mut g) = self.items.lock() {
            g.insert(0, item);
        }
    }

    pub fn remove_one(&self, id: u32) {
        if id != 0 {
            if let Ok(mut d) = self.dismissed_ids.lock() {
                d.insert(id);
            }
        }
        if let Ok(mut g) = self.items.lock() {
            g.retain(|n| n.id != id);
        }
        if id != 0 {
            thread::spawn(move || {
                if let Ok(listener) = UserNotificationListener::Current() {
                    let _ = listener.RemoveNotification(id);
                }
            });
        }
    }

    #[allow(dead_code)]
    pub fn remove_by_app(&self, app_name: &str) {
        let ids: Vec<u32> = if let Ok(mut g) = self.items.lock() {
            let mut removed = Vec::new();
            g.retain(|n| {
                if n.app_name == app_name {
                    if n.id != 0 {
                        removed.push(n.id);
                    }
                    false
                } else {
                    true
                }
            });
            removed
        } else {
            Vec::new()
        };
        if let Ok(mut d) = self.dismissed_ids.lock() {
            for &id in &ids {
                d.insert(id);
            }
        }
        if !ids.is_empty() {
            thread::spawn(move || {
                if let Ok(listener) = UserNotificationListener::Current() {
                    for id in ids {
                        let _ = listener.RemoveNotification(id);
                    }
                }
            });
        }
    }

    #[allow(dead_code)]
    pub fn clear_all(&self) {
        let ids: Vec<u32> = if let Ok(mut g) = self.items.lock() {
            let collected: Vec<u32> = g.iter().map(|n| n.id).filter(|&id| id != 0).collect();
            g.clear();
            collected
        } else {
            Vec::new()
        };
        if let Ok(mut d) = self.dismissed_ids.lock() {
            for &id in &ids {
                d.insert(id);
            }
        }
        thread::spawn(move || {
            if let Ok(listener) = UserNotificationListener::Current() {
                for id in ids {
                    let _ = listener.RemoveNotification(id);
                }
                let _ = listener.ClearNotifications();
            }
        });
    }
}

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use windows::UI::Notifications::Management::{
    UserNotificationListener, UserNotificationListenerAccessStatus,
};
use windows::UI::Notifications::{KnownNotificationBindings, NotificationKinds};

#[derive(Debug, Clone)]
pub struct NotifItem {
    pub id: u32,
    pub app_name: String,
    pub title: String,
    pub body: String,
}

#[derive(Clone)]
pub struct NotificationService {
    items: Arc<Mutex<Vec<NotifItem>>>,
    pending_toasts: Arc<Mutex<Vec<NotifItem>>>,
}

impl NotificationService {
    pub fn start() -> Self {
        let items = Arc::new(Mutex::new(Vec::new()));
        let pending_toasts = Arc::new(Mutex::new(Vec::new()));
        let items_bg = items.clone();
        let toasts_bg = pending_toasts.clone();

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
                    let mut current = Vec::new();
                    let mut current_ids = HashSet::new();
                    let count = list.Size().unwrap_or(0);
                    for i in 0..count {
                        if let Ok(un) = list.GetAt(i) {
                            let id = un.Id().unwrap_or(0);
                            current_ids.insert(id);
                            let app_name = un
                                .AppInfo()
                                .and_then(|a| a.DisplayInfo())
                                .and_then(|d| d.DisplayName())
                                .map(|s| s.to_string_lossy())
                                .unwrap_or_else(|_| "通知".to_string());

                            let (mut title, mut body) = (String::new(), String::new());
                            if let Ok(notif) = un.Notification() {
                                if let Ok(visual) = notif.Visual() {
                                    if let Ok(binding) =
                                        visual.GetBinding(&KnownNotificationBindings::ToastGeneric().unwrap())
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
                                                    if let Ok(t) = texts.GetAt(j).and_then(|x| x.Text()) {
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
        };
        if let Ok(mut q) = self.pending_toasts.lock() {
            q.push(item.clone());
        }
        if let Ok(mut g) = self.items.lock() {
            g.insert(0, item);
        }
    }

    pub fn clear_all(&self) {
        if let Ok(mut g) = self.items.lock() {
            g.clear();
        }
        thread::spawn(|| {
            if let Ok(listener) = UserNotificationListener::Current() {
                let _ = listener.ClearNotifications();
            }
        });
    }
}

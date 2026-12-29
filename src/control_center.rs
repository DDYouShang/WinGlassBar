use std::sync::{Arc, Mutex};
use windows::core::PCWSTR;
use windows::Devices::Radios::{Radio, RadioKind, RadioState};
use windows::Win32::Devices::Display::{
    DestroyPhysicalMonitors, GetMonitorBrightness, GetNumberOfPhysicalMonitorsFromHMONITOR,
    GetPhysicalMonitorsFromHMONITOR, SetMonitorBrightness, PHYSICAL_MONITOR,
};
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTOPRIMARY};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

#[derive(Debug, Clone)]
pub struct WifiNetwork {
    pub ssid: String,
    pub signal: String,
    pub connected: bool,
}

#[derive(Debug, Clone)]
pub struct BtDeviceItem {
    pub name: String,
    pub connected: bool,
}

#[derive(Debug, Clone)]
pub struct ControlCenterState {
    pub wifi_available: bool,
    pub wifi_on: bool,
    pub wifi_ssid: String,
    pub wifi_networks: Vec<WifiNetwork>,
    pub ethernet_connected: bool,
    pub bt_available: bool,
    pub bt_on: bool,
    pub bt_detail: String,
    pub bt_devices: Vec<BtDeviceItem>,
    pub brightness_available: bool,
    pub brightness: u32, // 0..=100
}

impl Default for ControlCenterState {
    fn default() -> Self {
        Self {
            wifi_available: false,
            wifi_on: false,
            wifi_ssid: String::new(),
            wifi_networks: Vec::new(),
            ethernet_connected: false,
            bt_available: false,
            bt_on: false,
            bt_detail: String::new(),
            bt_devices: Vec::new(),
            brightness_available: false,
            brightness: 80,
        }
    }
}

#[derive(Clone)]
pub struct ControlCenterService {
    state: Arc<Mutex<ControlCenterState>>,
}

impl ControlCenterService {
    pub fn new() -> Self {
        let svc = Self {
            state: Arc::new(Mutex::new(ControlCenterState::default())),
        };
        svc.refresh_async();
        svc
    }

    pub fn snapshot(&self) -> ControlCenterState {
        self.state.lock().map(|s| s.clone()).unwrap_or_default()
    }

    pub fn refresh_async(&self) {
        let st = self.state.clone();
        std::thread::spawn(move || {
            let mut next = ControlCenterState::default();
            if let Ok(radios) = Radio::GetRadiosAsync().and_then(|op| op.get()) {
                for r in radios {
                    let kind = r.Kind().unwrap_or(RadioKind::Other);
                    let is_on = r.State().unwrap_or(RadioState::Off) == RadioState::On;
                    if kind == RadioKind::WiFi {
                        next.wifi_available = true;
                        next.wifi_on = is_on;
                    } else if kind == RadioKind::Bluetooth {
                        next.bt_available = true;
                        next.bt_on = is_on;
                    }
                }
            }
            if let Some(b) = get_primary_brightness() {
                next.brightness_available = true;
                next.brightness = b;
            }
            if next.wifi_available && next.wifi_on {
                next.wifi_ssid = query_wifi_ssid();
                next.wifi_networks = query_wifi_networks(&next.wifi_ssid);
            }
            next.ethernet_connected = query_ethernet_connected();
            if next.bt_available && next.bt_on {
                next.bt_devices = query_bt_devices();
                next.bt_detail = summarize_bt_connected(&next.bt_devices);
            }
            if let Ok(mut guard) = st.lock() {
                *guard = next;
            }
        });
    }

    pub fn toggle_wifi(&self) {
        let st = self.state.clone();
        if let Ok(mut guard) = st.lock() {
            if guard.wifi_available {
                guard.wifi_on = !guard.wifi_on;
                if !guard.wifi_on {
                    guard.wifi_ssid.clear();
                }
            }
        }
        std::thread::spawn(move || {
            let _ = toggle_radio_kind(RadioKind::WiFi);
            std::thread::sleep(std::time::Duration::from_millis(200));
            let next_on = query_radio_on(RadioKind::WiFi);
            if let Ok(mut guard) = st.lock() {
                if let Some((avail, on)) = next_on {
                    guard.wifi_available = avail;
                    guard.wifi_on = on;
                    guard.wifi_ssid = if avail && on { query_wifi_ssid() } else { String::new() };
                    guard.wifi_networks = if avail && on { query_wifi_networks(&guard.wifi_ssid) } else { Vec::new() };
                }
            }
        });
    }

    pub fn connect_wifi(&self, ssid: String) {
        let st = self.state.clone();
        std::thread::spawn(move || {
            use std::os::windows::process::CommandExt;
            use std::process::Command;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            let _ = Command::new("netsh")
                .args(["wlan", "connect", &format!("name={ssid}")])
                .creation_flags(CREATE_NO_WINDOW)
                .status();
            std::thread::sleep(std::time::Duration::from_millis(900));
            let cur_ssid = query_wifi_ssid();
            let nets = query_wifi_networks(&cur_ssid);
            if let Ok(mut guard) = st.lock() {
                guard.wifi_ssid = cur_ssid;
                guard.wifi_networks = nets;
            }
        });
    }

    pub fn toggle_bluetooth(&self) {
        let st = self.state.clone();
        if let Ok(mut guard) = st.lock() {
            if guard.bt_available {
                guard.bt_on = !guard.bt_on;
                if !guard.bt_on {
                    guard.bt_detail.clear();
                }
            }
        }
        std::thread::spawn(move || {
            let _ = toggle_radio_kind(RadioKind::Bluetooth);
            std::thread::sleep(std::time::Duration::from_millis(200));
            let next_on = query_radio_on(RadioKind::Bluetooth);
            if let Ok(mut guard) = st.lock() {
                if let Some((avail, on)) = next_on {
                    guard.bt_available = avail;
                    guard.bt_on = on;
                    guard.bt_devices = if avail && on { query_bt_devices() } else { Vec::new() };
                    guard.bt_detail = summarize_bt_connected(&guard.bt_devices);
                }
            }
        });
    }

    pub fn set_brightness(&self, level: u32) {
        let clamped = level.clamp(0, 100);
        if let Ok(mut guard) = self.state.lock() {
            guard.brightness = clamped;
        }
        std::thread::spawn(move || {
            let _ = set_primary_brightness(clamped);
        });
    }
}

fn query_radio_on(target: RadioKind) -> Option<(bool, bool)> {
    let radios = Radio::GetRadiosAsync().ok()?.get().ok()?;
    for r in radios {
        if r.Kind().ok()? == target {
            let on = r.State().ok()? == RadioState::On;
            return Some((true, on));
        }
    }
    Some((false, false))
}

fn toggle_radio_kind(target: RadioKind) -> windows::core::Result<()> {
    let _ = Radio::RequestAccessAsync()?.get()?;
    let radios = Radio::GetRadiosAsync()?.get()?;
    for r in radios {
        if r.Kind()? == target {
            let cur = r.State()?;
            let next = if cur == RadioState::On {
                RadioState::Off
            } else {
                RadioState::On
            };
            let _ = r.SetStateAsync(next)?.get()?;
            break;
        }
    }
    Ok(())
}

fn get_primary_brightness() -> Option<u32> {
    unsafe {
        let hmon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut count: u32 = 0;
        if GetNumberOfPhysicalMonitorsFromHMONITOR(hmon, &mut count).is_err() || count == 0 {
            return None;
        }
        let mut mons = vec![PHYSICAL_MONITOR::default(); count as usize];
        if GetPhysicalMonitorsFromHMONITOR(hmon, &mut mons).is_err() {
            return None;
        }
        let mut min_b = 0u32;
        let mut cur_b = 0u32;
        let mut max_b = 0u32;
        let ok = GetMonitorBrightness(mons[0].hPhysicalMonitor, &mut min_b, &mut cur_b, &mut max_b) != 0;
        let _ = DestroyPhysicalMonitors(&mons);
        if ok && max_b > min_b {
            Some((((cur_b - min_b) as f32 / (max_b - min_b) as f32) * 100.0).round() as u32)
        } else {
            None
        }
    }
}

fn set_primary_brightness(level: u32) -> bool {
    unsafe {
        let hmon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut count: u32 = 0;
        if GetNumberOfPhysicalMonitorsFromHMONITOR(hmon, &mut count).is_err() || count == 0 {
            return false;
        }
        let mut mons = vec![PHYSICAL_MONITOR::default(); count as usize];
        if GetPhysicalMonitorsFromHMONITOR(hmon, &mut mons).is_err() {
            return false;
        }
        let mut min_b = 0u32;
        let mut cur_b = 0u32;
        let mut max_b = 0u32;
        let ok = if GetMonitorBrightness(mons[0].hPhysicalMonitor, &mut min_b, &mut cur_b, &mut max_b) != 0
            && max_b > min_b
        {
            let raw = min_b + (((max_b - min_b) as f32) * (level.clamp(0, 100) as f32 / 100.0)).round() as u32;
            SetMonitorBrightness(mons[0].hPhysicalMonitor, raw) != 0
        } else {
            false
        };
        let _ = DestroyPhysicalMonitors(&mons);
        ok
    }
}

fn query_ethernet_connected() -> bool {
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let ps = "if (Get-NetAdapter -Physical -ErrorAction SilentlyContinue | Where-Object { $_.Status -eq 'Up' -and $_.MediaType -match '802\\.3' }) { '1' } else { '0' }";
    let Ok(out) = Command::new("powershell")
        .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", ps])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    else {
        return false;
    };
    String::from_utf8_lossy(&out.stdout).trim() == "1"
}

fn query_wifi_ssid() -> String {
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let Ok(out) = Command::new("netsh")
        .args(["wlan", "show", "interfaces"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    else {
        return String::new();
    };
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("SSID") && !trimmed.starts_with("BSSID") {
            if let Some((_, val)) = trimmed.split_once(':') {
                let s = val.trim();
                if !s.is_empty() {
                    return s.to_string();
                }
            }
        }
    }
    String::new()
}

fn query_wifi_networks(current_ssid: &str) -> Vec<WifiNetwork> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let Ok(out) = Command::new("netsh")
        .args(["wlan", "show", "networks", "mode=bssid"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut list: Vec<WifiNetwork> = Vec::new();
    let mut cur_ssid = String::new();
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with("SSID") && !t.starts_with("BSSID") {
            if let Some((_, val)) = t.split_once(':') {
                let s = val.trim();
                if !s.is_empty() {
                    cur_ssid = s.to_string();
                    if !list.iter().any(|n| n.ssid == cur_ssid) {
                        list.push(WifiNetwork {
                            connected: cur_ssid == current_ssid,
                            ssid: cur_ssid.clone(),
                            signal: String::new(),
                        });
                    }
                }
            }
        } else if (t.starts_with("Signal") || t.starts_with("信号")) && !cur_ssid.is_empty() {
            if let Some((_, val)) = t.split_once(':') {
                if let Some(item) = list.iter_mut().find(|n| n.ssid == cur_ssid) {
                    if item.signal.is_empty() {
                        item.signal = val.trim().to_string();
                    }
                }
            }
        }
    }
    list.sort_by_key(|n| (!n.connected, n.ssid.to_lowercase()));
    list
}

fn summarize_bt_connected(devices: &[BtDeviceItem]) -> String {
    let conn: Vec<&str> = devices
        .iter()
        .filter(|d| d.connected)
        .map(|d| d.name.as_str())
        .collect();
    if conn.is_empty() {
        String::new()
    } else if conn.len() == 1 {
        conn[0].to_string()
    } else {
        format!("已连接 {} 个设备", conn.len())
    }
}

fn query_bt_devices() -> Vec<BtDeviceItem> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let ps = "[Console]::OutputEncoding=[System.Text.Encoding]::UTF8; \
              $seen = @{}; \
              Get-PnpDevice -Class Bluetooth -Status OK -ErrorAction SilentlyContinue | \
              Where-Object { ($_.InstanceId -like 'BTHENUM\\DEV_*' -or $_.InstanceId -like 'BTHLE\\DEV_*') -and $_.FriendlyName } | \
              ForEach-Object { \
                $n = $_.FriendlyName.Trim(); \
                $p = Get-PnpDeviceProperty -InstanceId $_.InstanceId -KeyName '{83DA6326-97A6-4088-9453-A1923F573B29} 15' -ErrorAction SilentlyContinue; \
                $c = ($p.Data -eq $true); \
                if (-not $seen.ContainsKey($n) -or $c) { $seen[$n] = $c } \
              }; \
              $seen.GetEnumerator() | ForEach-Object { \"$($_.Value)|$($_.Key)\" }";
    let Ok(out) = Command::new("powershell")
        .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", ps])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut list: Vec<BtDeviceItem> = text
        .lines()
        .filter_map(|line| {
            let (flag, name) = line.trim().split_once('|')?;
            let n = name.trim();
            if n.is_empty() {
                return None;
            }
            Some(BtDeviceItem {
                name: n.to_string(),
                connected: flag.eq_ignore_ascii_case("true"),
            })
        })
        .collect();
    list.sort_by_key(|d| (!d.connected, d.name.to_lowercase()));
    list
}

pub fn open_uri(uri: &str) {
    let w_uri: Vec<u16> = uri.encode_utf16().chain(std::iter::once(0)).collect();
    let w_open: Vec<u16> = "open\0".encode_utf16().collect();
    unsafe {
        let _ = ShellExecuteW(
            HWND::default(),
            PCWSTR(w_open.as_ptr()),
            PCWSTR(w_uri.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        );
    }
}

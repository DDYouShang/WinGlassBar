use std::mem::size_of;
use std::process::Command;
use windows::core::{GUID, PCWSTR};
use windows::Win32::Foundation::{FILETIME, HWND, LPARAM, WPARAM};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    eCommunications, eConsole, eMultimedia, eRender, ERole, IMMDeviceEnumerator,
    MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_APARTMENTTHREADED, STGM_READ,
};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;
use windows::Win32::UI::Input::Ime::ImmGetDefaultIMEWnd;
use windows::Win32::UI::Input::KeyboardAndMouse::GetKeyboardLayout;
use windows::Win32::UI::Shell::PropertiesSystem::PROPERTYKEY;
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowThreadProcessId, SendMessageW,
};

const PKEY_DEVICE_FRIENDLY_NAME: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
    pid: 14,
};

const CLSID_POLICY_CONFIG: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
const IID_POLICY_CONFIG: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);

#[derive(Debug, Clone, Default)]
pub struct CpuTracker {
    prev_idle: u64,
    prev_kernel: u64,
    prev_user: u64,
    pub percent: f32,
}

fn ft_to_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

impl CpuTracker {
    pub fn sample(&mut self) -> f32 {
        unsafe {
            let mut idle = FILETIME::default();
            let mut kernel = FILETIME::default();
            let mut user = FILETIME::default();
            if GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)).is_ok() {
                let i = ft_to_u64(idle);
                let k = ft_to_u64(kernel);
                let u = ft_to_u64(user);
                if self.prev_kernel > 0 {
                    let di = i.saturating_sub(self.prev_idle);
                    let dk = k.saturating_sub(self.prev_kernel);
                    let du = u.saturating_sub(self.prev_user);
                    let total = dk + du;
                    if total > 0 {
                        self.percent = ((total.saturating_sub(di)) as f32 / total as f32) * 100.0;
                    }
                }
                self.prev_idle = i;
                self.prev_kernel = k;
                self.prev_user = u;
            }
        }
        self.percent
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct MemoryInfo {
    pub used_gb: f64,
    pub total_gb: f64,
    pub percent: u32,
}

pub fn sample_memory() -> MemoryInfo {
    unsafe {
        let mut st = MEMORYSTATUSEX {
            dwLength: size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        if GlobalMemoryStatusEx(&mut st).is_ok() {
            let total_gb = st.ullTotalPhys as f64 / (1024.0 * 1024.0 * 1024.0);
            let avail_gb = st.ullAvailPhys as f64 / (1024.0 * 1024.0 * 1024.0);
            return MemoryInfo {
                used_gb: (total_gb - avail_gb).max(0.0),
                total_gb,
                percent: st.dwMemoryLoad,
            };
        }
    }
    MemoryInfo::default()
}

/// Detect active Chinese/English IME mode (returns "中", "英", or "EN").
pub fn sample_ime_label() -> &'static str {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return "中";
        }
        let tid = GetWindowThreadProcessId(hwnd, None);
        let hkl = GetKeyboardLayout(tid);
        let lang_id = (hkl.0 as usize) & 0xFFFF;
        // 0x0804 = zh-CN, 0x0404 = zh-TW, 0x0C04 = zh-HK
        if lang_id == 0x0804 || lang_id == 0x0404 || lang_id == 0x0C04 {
            let ime_hwnd: HWND = ImmGetDefaultIMEWnd(hwnd);
            if !ime_hwnd.0.is_null() {
                // WM_IME_CONTROL = 0x0283, IMC_GETCONVERSIONMODE = 0x0001, IME_CMODE_NATIVE = 0x0001
                let mode = SendMessageW(ime_hwnd, 0x0283, WPARAM(0x0001), LPARAM(0)).0;
                if (mode & 0x0001) != 0 {
                    return "中";
                } else {
                    return "英";
                }
            }
            return "中";
        }
        "EN"
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct VolumeState {
    pub level: u32, // 0..=100
    pub muted: bool,
}

#[derive(Debug, Clone)]
pub struct AudioDeviceItem {
    pub id: String,
    pub name: String,
    pub active: bool,
}

pub fn get_volume_state() -> VolumeState {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let enumerator: Result<IMMDeviceEnumerator, _> =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL);
        if let Ok(en) = enumerator {
            if let Ok(dev) = en.GetDefaultAudioEndpoint(eRender, eConsole) {
                if let Ok(vol) = dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) {
                    let scalar = vol.GetMasterVolumeLevelScalar().unwrap_or(0.0);
                    let muted = vol.GetMute().map(|b| b.as_bool()).unwrap_or(false);
                    return VolumeState {
                        level: (scalar * 100.0).round().clamp(0.0, 100.0) as u32,
                        muted,
                    };
                }
            }
        }
    }
    VolumeState::default()
}

pub fn set_volume_level(percent: u32) {
    let scalar = (percent.min(100) as f32) / 100.0;
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if let Ok(en) =
            CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
        {
            if let Ok(dev) = en.GetDefaultAudioEndpoint(eRender, eConsole) {
                if let Ok(vol) = dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) {
                    let _ = vol.SetMasterVolumeLevelScalar(scalar, std::ptr::null());
                    if percent > 0 {
                        let _ = vol.SetMute(false, std::ptr::null());
                    }
                }
            }
        }
    }
}

pub fn adjust_volume(delta: i32) {
    let st = get_volume_state();
    let next = (st.level as i32 + delta).clamp(0, 100) as u32;
    set_volume_level(next);
}

pub fn toggle_mute() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if let Ok(en) =
            CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
        {
            if let Ok(dev) = en.GetDefaultAudioEndpoint(eRender, eConsole) {
                if let Ok(vol) = dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) {
                    let muted = vol.GetMute().map(|b| b.as_bool()).unwrap_or(false);
                    let _ = vol.SetMute(!muted, std::ptr::null());
                }
            }
        }
    }
}

pub fn list_audio_devices() -> Vec<AudioDeviceItem> {
    let mut result = Vec::new();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if let Ok(en) =
            CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
        {
            let default_id = en
                .GetDefaultAudioEndpoint(eRender, eConsole)
                .ok()
                .and_then(|d| d.GetId().ok())
                .map(|p| p.to_string().unwrap_or_default())
                .unwrap_or_default();

            if let Ok(col) = en.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) {
                let count = col.GetCount().unwrap_or(0);
                for i in 0..count {
                    if let Ok(dev) = col.Item(i) {
                        let id = dev
                            .GetId()
                            .ok()
                            .map(|p| p.to_string().unwrap_or_default())
                            .unwrap_or_default();
                        let friendly = dev
                            .OpenPropertyStore(STGM_READ)
                            .ok()
                            .and_then(|st| st.GetValue(&PKEY_DEVICE_FRIENDLY_NAME).ok())
                            .map(|pv| pv.to_string())
                            .unwrap_or_default();
                        let name = if friendly.trim().is_empty() {
                            format!("输出设备 {}", i + 1)
                        } else {
                            friendly.trim().to_string()
                        };
                        let active = !id.is_empty() && id == default_id;
                        result.push(AudioDeviceItem { id, name, active });
                    }
                }
            }
        }
    }
    result
}

pub fn set_default_audio_device(device_id: &str) {
    if device_id.is_empty() {
        return;
    }
    let wide: Vec<u16> = device_id.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let Ok(unk): Result<windows::core::IUnknown, _> =
            CoCreateInstance(&CLSID_POLICY_CONFIG, None, CLSCTX_ALL)
        else {
            return;
        };
        let mut raw_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        let hr = (windows::core::Interface::vtable(&unk).QueryInterface)(
            windows::core::Interface::as_raw(&unk),
            &IID_POLICY_CONFIG,
            &mut raw_ptr,
        );
        if hr.is_err() || raw_ptr.is_null() {
            return;
        }
        let vtbl = *(raw_ptr as *const *const usize);
        let set_default: extern "system" fn(
            *mut std::ffi::c_void,
            PCWSTR,
            ERole,
        ) -> windows::core::HRESULT = std::mem::transmute(*vtbl.add(13));
        let release: extern "system" fn(*mut std::ffi::c_void) -> u32 =
            std::mem::transmute(*vtbl.add(2));

        let _ = set_default(raw_ptr, PCWSTR(wide.as_ptr()), eConsole);
        let _ = set_default(raw_ptr, PCWSTR(wide.as_ptr()), eMultimedia);
        let _ = set_default(raw_ptr, PCWSTR(wide.as_ptr()), eCommunications);
        let _ = release(raw_ptr);
    }
}

pub fn open_task_manager() {
    let _ = Command::new("taskmgr").spawn();
}

pub fn power_action(action: &str) {
    match action {
        "shutdown" => {
            let _ = Command::new("shutdown").args(["/s", "/t", "0"]).spawn();
        }
        "restart" => {
            let _ = Command::new("shutdown").args(["/r", "/t", "0"]).spawn();
        }
        "signout" => {
            let _ = Command::new("shutdown").args(["/l"]).spawn();
        }
        "hibernate" => {
            let _ = Command::new("shutdown").args(["/h"]).spawn();
        }
        "sleep" => {
            let _ = Command::new("rundll32.exe")
                .args(["powrprof.dll,SetSuspendState", "0,1,0"])
                .spawn();
        }
        _ => {}
    }
}

#[allow(dead_code)]
pub fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[allow(dead_code)]
pub fn wide_ptr(v: &[u16]) -> PCWSTR {
    PCWSTR(v.as_ptr())
}

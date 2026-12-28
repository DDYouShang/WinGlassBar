use windows::core::w;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationInvokePattern, TreeScope_Descendants,
    UIA_ButtonControlTypeId, UIA_ControlTypePropertyId, UIA_InvokePatternId,
};
use windows::Win32::UI::WindowsAndMessaging::FindWindowW;

#[derive(Debug, Clone)]
pub struct TrayAppItem {
    pub name: String,
    pub short_tag: String,
}

/// Pure UIA enumeration of tray buttons (ZERO Explorer DLL injection, ZERO native popup).
pub fn list_tray_items() -> Vec<TrayAppItem> {
    let mut out = Vec::new();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let Ok(uia): Result<IUIAutomation, _> =
            CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
        else {
            return out;
        };

        let cond = match uia.CreatePropertyCondition(
            UIA_ControlTypePropertyId,
            &windows::core::VARIANT::from(UIA_ButtonControlTypeId.0 as i32),
        ) {
            Ok(c) => c,
            Err(_) => return out,
        };

        for cls in [w!("Shell_TrayWnd"), w!("NotifyIconOverflowWindow")] {
            let Ok(hwnd) = FindWindowW(cls, None) else {
                continue;
            };
            if hwnd.0.is_null() {
                continue;
            }
            let Ok(root) = uia.ElementFromHandle(hwnd) else {
                continue;
            };
            let Ok(arr) = root.FindAll(TreeScope_Descendants, &cond) else {
                continue;
            };
            let len = arr.Length().unwrap_or(0);
            for i in 0..len {
                if let Ok(el) = arr.GetElement(i) {
                    let name = el
                        .CurrentName()
                        .map(|s| s.to_string())
                        .unwrap_or_default();
                    let trimmed = name.trim();
                    if trimmed.is_empty()
                        || trimmed.contains("开始")
                        || trimmed.contains("搜索")
                        || trimmed.contains("任务视图")
                        || trimmed.contains("小组件")
                        || trimmed.contains("显示隐藏的图标")
                        || trimmed.contains("显示桌面")
                        || trimmed.contains("网络")
                        || trimmed.contains("扬声器")
                        || trimmed.contains("系统时钟")
                        || trimmed.contains("通知")
                        || trimmed.contains("输入指示器")
                    {
                        continue;
                    }
                    let short_tag = trimmed.chars().take(2).collect::<String>();
                    if !out.iter().any(|x: &TrayAppItem| x.name == trimmed) {
                        out.push(TrayAppItem {
                            name: trimmed.to_string(),
                            short_tag,
                        });
                    }
                }
            }
        }
    }
    out
}

/// Invoke a tray button by name via UIA InvokePattern (zero native tray popup).
pub fn invoke_tray_item(target_name: &str) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let Ok(uia): Result<IUIAutomation, _> =
            CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
        else {
            return;
        };
        let Ok(cond) = uia.CreatePropertyCondition(
            UIA_ControlTypePropertyId,
            &windows::core::VARIANT::from(UIA_ButtonControlTypeId.0 as i32),
        ) else {
            return;
        };

        for cls in [w!("Shell_TrayWnd"), w!("NotifyIconOverflowWindow")] {
            let Ok(hwnd): Result<HWND, _> = FindWindowW(cls, None) else {
                continue;
            };
            if hwnd.0.is_null() {
                continue;
            }
            let Ok(root) = uia.ElementFromHandle(hwnd) else {
                continue;
            };
            let Ok(arr) = root.FindAll(TreeScope_Descendants, &cond) else {
                continue;
            };
            let len = arr.Length().unwrap_or(0);
            for i in 0..len {
                if let Ok(el) = arr.GetElement(i) {
                    if let Ok(name) = el.CurrentName() {
                        if name.to_string().trim() == target_name {
                            if let Ok(pat) = el.GetCurrentPatternAs::<IUIAutomationInvokePattern>(
                                UIA_InvokePatternId,
                            ) {
                                let _ = pat.Invoke();
                            }
                            return;
                        }
                    }
                }
            }
        }
    }
}

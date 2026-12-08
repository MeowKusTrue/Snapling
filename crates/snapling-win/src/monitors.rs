use snapling_core::i18n::tf;
use snapling_core::selection::Rect;
use windows::Win32::Devices::Display::{
    DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
    DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO,
    DISPLAYCONFIG_SOURCE_DEVICE_NAME, DISPLAYCONFIG_TARGET_DEVICE_NAME, DisplayConfigGetDeviceInfo,
    GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
};
use windows::Win32::Foundation::{LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplayMonitors, EnumDisplaySettingsW, GetMonitorInfoW,
    HDC, HMONITOR, MONITORINFO, MONITORINFOEXW,
};
use windows::core::{BOOL, PCWSTR};

#[derive(Debug, Clone)]
pub struct Monitor {
    pub n: u32,
    pub name: String,
    pub rect: RECT,
    pub hz: u32,
    pub primary: bool,
}

extern "system" fn on_monitor(h: HMONITOR, _: HDC, _: *mut RECT, out: LPARAM) -> BOOL {
    unsafe { (*(out.0 as *mut Vec<HMONITOR>)).push(h) };
    true.into()
}

fn wide(s: &[u16]) -> String {
    String::from_utf16_lossy(&s[..s.iter().position(|&c| c == 0).unwrap_or(s.len())])
}

fn info(h: HMONITOR) -> Option<MONITORINFOEXW> {
    let mut info = MONITORINFOEXW {
        monitorInfo: MONITORINFO {
            cbSize: size_of::<MONITORINFOEXW>() as u32,
            ..Default::default()
        },
        szDevice: [0; 32],
    };
    unsafe { GetMonitorInfoW(h, (&raw mut info).cast::<MONITORINFO>()) }
        .as_bool()
        .then_some(info)
}

fn hz(device: &[u16; 32]) -> u32 {
    let mut mode: DEVMODEW = unsafe { std::mem::zeroed() };
    mode.dmSize = size_of::<DEVMODEW>() as u16;
    let ok =
        unsafe { EnumDisplaySettingsW(PCWSTR(device.as_ptr()), ENUM_CURRENT_SETTINGS, &mut mode) };
    if ok.as_bool() {
        mode.dmDisplayFrequency
    } else {
        0
    }
}

pub(crate) fn hz_of(h: HMONITOR) -> u32 {
    info(h).map_or(0, |i| hz(&i.szDevice))
}

fn friendly_names() -> Vec<(String, String)> {
    let (mut np, mut nm) = (0u32, 0u32);
    if unsafe { GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm) }.0 != 0 {
        return Vec::new();
    }
    let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
    let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
    let queried = unsafe {
        QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut np,
            paths.as_mut_ptr(),
            &mut nm,
            modes.as_mut_ptr(),
            None,
        )
    };
    if queried.0 != 0 {
        return Vec::new();
    }
    paths.truncate(np as usize);
    paths
        .iter()
        .filter_map(|p| {
            let mut src = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                    size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                    adapterId: p.sourceInfo.adapterId,
                    id: p.sourceInfo.id,
                },
                ..Default::default()
            };
            if unsafe { DisplayConfigGetDeviceInfo((&raw mut src).cast()) } != 0 {
                return None;
            }
            let mut tgt = DISPLAYCONFIG_TARGET_DEVICE_NAME {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
                    size: size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32,
                    adapterId: p.targetInfo.adapterId,
                    id: p.targetInfo.id,
                },
                ..Default::default()
            };
            if unsafe { DisplayConfigGetDeviceInfo((&raw mut tgt).cast()) } != 0 {
                return None;
            }
            Some((
                wide(&src.viewGdiDeviceName),
                wide(&tgt.monitorFriendlyDeviceName),
            ))
        })
        .collect()
}

pub fn monitor_list() -> Vec<Monitor> {
    let mut handles: Vec<HMONITOR> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(on_monitor),
            LPARAM(&raw mut handles as isize),
        );
    }
    let names = friendly_names();
    let mut out: Vec<Monitor> = handles
        .into_iter()
        .filter_map(|h| {
            let i = info(h)?;
            let device = wide(&i.szDevice);
            let n = device
                .rsplit("DISPLAY")
                .next()
                .and_then(|d| d.parse().ok())
                .unwrap_or(0);
            let name = names
                .iter()
                .find(|(d, _)| *d == device)
                .map(|(_, f)| f.clone())
                .filter(|f| !f.is_empty())
                .unwrap_or_else(|| tf("Экран {n}", &[("n", &n)]));
            Some(Monitor {
                n,
                name,
                rect: i.monitorInfo.rcMonitor,
                hz: hz(&i.szDevice),
                primary: i.monitorInfo.dwFlags & 1 != 0,
            })
        })
        .collect();
    out.sort_by_key(|m| m.n);
    out
}

pub fn monitor_area(n: u32) -> Option<Rect> {
    let all = monitor_list();
    let m = all
        .iter()
        .find(|m| n != 0 && m.n == n)
        .or_else(|| all.iter().find(|m| m.primary))?;
    Some(Rect {
        left: m.rect.left,
        top: m.rect.top,
        width: m.rect.right - m.rect.left,
        height: m.rect.bottom - m.rect.top,
    })
}

/// Number (`Monitor::n`) of the monitor the foreground window is on; 0 = unknown.
pub fn foreground_monitor() -> u32 {
    use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromWindow};
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    let h = unsafe { MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTONEAREST) };
    info(h)
        .and_then(|i| wide(&i.szDevice).rsplit("DISPLAY").next()?.parse().ok())
        .unwrap_or(0)
}

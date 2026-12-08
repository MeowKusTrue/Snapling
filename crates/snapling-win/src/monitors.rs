use snapling_core::i18n::tf;
use snapling_core::selection::Rect;
use windows::Win32::Devices::Display::{
    DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL, DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
    DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, DISPLAYCONFIG_DEVICE_INFO_HEADER,
    DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SDR_WHITE_LEVEL,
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

fn active_paths() -> Vec<DISPLAYCONFIG_PATH_INFO> {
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
}

fn friendly_names() -> Vec<(String, String)> {
    active_paths()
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

pub(crate) fn handles() -> Vec<HMONITOR> {
    let mut handles: Vec<HMONITOR> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(on_monitor),
            LPARAM(&raw mut handles as isize),
        );
    }
    handles
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Hdr {
    pub on: bool,
    pub sdr_nits: f32,
    #[allow(dead_code)]
    pub max_nits: f32,
}

const DEFAULT_SDR_NITS: f32 = 200.0;

fn sdr_white(device: &str) -> f32 {
    for p in active_paths() {
        let mut src = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                adapterId: p.sourceInfo.adapterId,
                id: p.sourceInfo.id,
            },
            ..Default::default()
        };
        if unsafe { DisplayConfigGetDeviceInfo((&raw mut src).cast()) } != 0
            || wide(&src.viewGdiDeviceName) != device
        {
            continue;
        }
        let mut white = DISPLAYCONFIG_SDR_WHITE_LEVEL {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
                size: size_of::<DISPLAYCONFIG_SDR_WHITE_LEVEL>() as u32,
                adapterId: p.targetInfo.adapterId,
                id: p.targetInfo.id,
            },
            ..Default::default()
        };
        if unsafe { DisplayConfigGetDeviceInfo((&raw mut white).cast()) } == 0
            && white.SDRWhiteLevel > 0
        {
            return white.SDRWhiteLevel as f32 / 1000.0 * 80.0;
        }
        break;
    }
    DEFAULT_SDR_NITS
}

/// Monitors in Windows HDR mode (handle as `isize`): one pass over the outputs.
fn scan_hdr() -> Vec<(isize, Hdr)> {
    use windows::Win32::Graphics::Dxgi::Common::DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020;
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1, IDXGIOutput6};
    use windows::core::Interface;
    let mut out = Vec::new();
    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else {
        return out;
    };
    for a in 0.. {
        let Ok(adapter) = (unsafe { factory.EnumAdapters1(a) }) else {
            break;
        };
        for o in 0.. {
            let Ok(output) = (unsafe { adapter.EnumOutputs(o) }) else {
                break;
            };
            let Ok(desc) = output
                .cast::<IDXGIOutput6>()
                .and_then(|o| unsafe { o.GetDesc1() })
            else {
                continue;
            };
            if desc.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020 {
                out.push((
                    desc.Monitor.0 as isize,
                    Hdr {
                        on: true,
                        sdr_nits: sdr_white(&wide(&desc.DeviceName)),
                        max_nits: desc.MaxLuminance,
                    },
                ));
            }
        }
    }
    out
}

/// HDR monitors, rescanned at most every 2 s: an SDR system only pays for the cached check.
fn hdr_monitors() -> Vec<(isize, Hdr)> {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    type Scan = Vec<(isize, Hdr)>;
    static CACHE: Mutex<Option<(Instant, Scan)>> = Mutex::new(None);
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    match &*cache {
        Some((at, list)) if at.elapsed() < Duration::from_secs(2) => list.clone(),
        _ => {
            let list = scan_hdr();
            *cache = Some((Instant::now(), list.clone()));
            list
        }
    }
}

/// HDR monitors as handles.
pub(crate) fn hdr_handles() -> Vec<(HMONITOR, Hdr)> {
    hdr_monitors()
        .into_iter()
        .map(|(h, hdr)| (HMONITOR(h as *mut _), hdr))
        .collect()
}

pub(crate) fn hdr_of(h: HMONITOR) -> Hdr {
    hdr_monitors()
        .into_iter()
        .find(|m| m.0 == h.0 as isize)
        .map_or_else(Hdr::default, |m| m.1)
}

pub fn monitor_list() -> Vec<Monitor> {
    let names = friendly_names();
    let mut out: Vec<Monitor> = handles()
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

#[cfg(test)]
mod tests {
    /// `cargo test -p snapling-win hdr_info -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn hdr_info() {
        crate::set_dpi_aware();
        for m in super::monitor_list() {
            let h = super::handles()
                .into_iter()
                .find(|h| super::info(*h).is_some_and(|i| i.monitorInfo.rcMonitor == m.rect));
            let hdr = h.map(super::hdr_of).unwrap_or_default();
            println!(
                "{} #{}: HDR {}, SDR white {:.0} nits, max {:.0} nits",
                m.name,
                m.n,
                if hdr.on { "on" } else { "off" },
                hdr.sdr_nits,
                hdr.max_nits
            );
        }
    }
}

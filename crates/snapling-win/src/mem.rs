//! How much memory Windows can still promise, and who holds the most of it.

use snapling_core::i18n::{t, tf};
use snapling_core::mem::refusal;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::ProcessStatus::{
    GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
};

/// Left to the rest of the system by every check.
const MARGIN: u64 = 64 << 20;

/// RAM and page file together that are not promised to anyone. `u64::MAX` when unknown.
pub fn free() -> u64 {
    // `SNAP_FREE_MB` plays a full memory in a debug build.
    if cfg!(debug_assertions)
        && let Some(mb) = std::env::var("SNAP_FREE_MB")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
    {
        return mb << 20;
    }
    let mut m = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    match unsafe { GlobalMemoryStatusEx(&mut m) } {
        Ok(()) => m.ullAvailPageFile,
        Err(_) => u64::MAX,
    }
}

/// The other program that was promised the most memory in one process, without `.exe`.
fn hungriest() -> Option<(String, u64)> {
    let mut best: Option<(String, u64)> = None;
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
        let mut e = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let me = GetCurrentProcessId();
        let mut more = Process32FirstW(snap, &mut e).is_ok();
        while more {
            if e.th32ProcessID != me
                && let Ok(p) =
                    OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, e.th32ProcessID)
            {
                let mut c = PROCESS_MEMORY_COUNTERS_EX::default();
                let size = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
                let at = (&raw mut c).cast::<PROCESS_MEMORY_COUNTERS>();
                let got = GetProcessMemoryInfo(p, at, size).is_ok();
                let _ = CloseHandle(p);
                let used = c.PrivateUsage as u64;
                if got && best.as_ref().is_none_or(|b| b.1 < used) {
                    let len = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(0);
                    let name = String::from_utf16_lossy(&e.szExeFile[..len]);
                    let short = name.strip_suffix(".exe").unwrap_or(&name).to_string();
                    best = Some((short, used));
                }
            }
            more = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    best
}

/// «350 МБ», «1,1 ГБ».
pub fn size(bytes: u64) -> String {
    let mb = bytes >> 20;
    if mb < 1000 {
        return tf("{n} МБ", &[("n", &mb)]);
    }
    let gb = format!("{:.1}", bytes as f64 / f64::from(1 << 30));
    let gb = if t("МБ") == "МБ" {
        gb.replace('.', ",")
    } else {
        gb
    };
    tf("{n} ГБ", &[("n", &gb)])
}

/// «Занял python: 9,4 ГБ», or nothing.
pub fn blame() -> String {
    hungriest().map_or_else(String::new, |(name, used)| {
        tf("Занял {app}: {n}", &[("app", &name), ("n", &size(used))])
    })
}

/// Why `bytes` were refused with `free` left.
pub fn why(bytes: u64, free: u64) -> String {
    let have = tf(
        "Свободно {a} из нужных {b}.",
        &[("a", &size(free)), ("b", &size(bytes))],
    );
    refusal(format!("{have} {}", blame()).trim())
}

/// For `snapling_core::mem::set_probe`.
pub fn check(bytes: u64) -> Result<(), String> {
    let free = free();
    let bytes = bytes.saturating_add(MARGIN);
    if free >= bytes {
        return Ok(());
    }
    Err(why(bytes, free))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_system_is_asked() {
        assert!(free() > 0);
        assert!(hungriest().is_some_and(|(name, n)| !name.is_empty() && n > 0));
        assert!(check(0).is_ok() || free() < MARGIN);
        let e = check(1 << 50).unwrap_err();
        assert!(snapling_core::mem::details(&e).is_some(), "{e}");
    }

    #[test]
    fn sizes_read_well() {
        assert_eq!(size(350 << 20), "350 МБ");
        assert_eq!(size(1100 << 20), "1,1 ГБ");
    }
}

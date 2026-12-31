//! Last words of a crash that skips the panic hook: a failed allocation or a hardware exception.
//! Nothing here allocates, the heap may be what failed. A spare block is given back to the heap
//! first; when that is not enough, a process of its own tells the user what happened.

use std::alloc::{GlobalAlloc, Layout, System};
use std::fs::File;
use std::io::Write;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

static LOG: OnceLock<File> = OnceLock::new();

/// The open log file, shared with the crash notes.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn set_log(file: &File) {
    if let Ok(copy) = file.try_clone() {
        let _ = LOG.set(copy);
    }
}

fn write(parts: &[&[u8]]) {
    if let Some(mut f) = LOG.get() {
        for p in parts {
            let _ = f.write_all(p);
        }
        let _ = f.flush();
    }
}

fn digits(mut n: u64, radix: u64, buf: &mut [u8; 24]) -> &[u8] {
    let mut at = buf.len();
    loop {
        at -= 1;
        buf[at] = b"0123456789abcdef"[(n % radix) as usize];
        n /= radix;
        if n == 0 {
            break;
        }
    }
    &buf[at..]
}

fn stamp(buf: &mut [u8; 24]) -> &[u8] {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    digits(secs, 10, buf)
}

static FAILED: AtomicU32 = AtomicU32::new(0);

fn failed(size: usize) {
    if FAILED.fetch_add(1, Ordering::Relaxed) >= 20 {
        return;
    }
    let (mut a, mut b) = ([0; 24], [0; 24]);
    write(&[
        b"CRASH? unix time ",
        stamp(&mut a),
        b": memory allocation of ",
        digits(size as u64, 10, &mut b),
        b" bytes failed, fatal unless handled\n",
    ]);
}

/// The heap had nothing: one more try with the spare block, then the end of the process.
/// `null` goes only to callers that handle it.
#[cold]
fn rescue(size: usize, again: impl Fn() -> *mut u8) -> *mut u8 {
    failed(size);
    if snapling_core::mem::is_soft() {
        return std::ptr::null_mut();
    }
    #[cfg(windows)]
    {
        spare::release();
        let p = again();
        if !p.is_null() {
            return p;
        }
        spare::last_words();
    }
    #[cfg(not(windows))]
    let _ = again;
    std::ptr::null_mut()
}

/// The system allocator with [`rescue`] behind it.
pub struct Logged;

unsafe impl GlobalAlloc for Logged {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let take = || unsafe { System.alloc(layout) };
        let p = take();
        if p.is_null() {
            return rescue(layout.size(), take);
        }
        p
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let take = || unsafe { System.alloc_zeroed(layout) };
        let p = take();
        if p.is_null() {
            return rescue(layout.size(), take);
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let take = || unsafe { System.realloc(ptr, layout, new_size) };
        let p = take();
        if p.is_null() {
            return rescue(new_size, take);
        }
        p
    }
}

#[cfg(windows)]
pub use spare::{arm, dialog, refill, take_spent};

#[cfg(windows)]
mod spare {
    use super::write;
    use std::os::windows::ffi::OsStrExt;
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering};
    use windows::Win32::System::Memory::{
        MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree,
    };
    use windows::Win32::System::Threading::{
        CreateProcessW, GetCurrentProcess, PROCESS_CREATION_FLAGS, PROCESS_INFORMATION,
        STARTUPINFOW, Sleep, TerminateProcess,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        IDYES, MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MB_YESNO, MessageBoxW,
    };
    use windows::core::{HSTRING, PCWSTR, PWSTR};

    const SIZE: usize = 16 << 20;
    static BLOCK: AtomicPtr<std::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());
    static SPENT: AtomicBool = AtomicBool::new(false);
    static DYING: AtomicBool = AtomicBool::new(false);
    /// Threads giving the block back right now.
    static LEAVING: AtomicU32 = AtomicU32::new(0);
    /// Command line of the process that tells about the end of this one.
    static TELL: OnceLock<Vec<u16>> = OnceLock::new();

    fn take_block() {
        if BLOCK.load(Ordering::Acquire).is_null() {
            let p = unsafe { VirtualAlloc(None, SIZE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) };
            BLOCK.store(p, Ordering::Release);
        }
    }

    /// Puts the spare block by. `tray`: this process is the tray, not a window.
    pub fn arm(tray: bool) {
        take_block();
        if let Ok(exe) = std::env::current_exe() {
            let mut line: Vec<u16> = vec![u16::from(b'"')];
            line.extend(exe.as_os_str().encode_wide());
            let mode = if tray { "tray" } else { "window" };
            line.extend(format!("\" --oom {mode}\0").encode_utf16());
            let _ = TELL.set(line);
        }
    }

    /// Whether the spare block went since the last call.
    pub fn take_spent() -> bool {
        SPENT.swap(false, Ordering::Relaxed)
    }

    /// Puts the block by again once the system has plenty.
    pub fn refill() {
        if BLOCK.load(Ordering::Acquire).is_null() && snapling_win::mem::free() > 32 * SIZE as u64 {
            take_block();
        }
    }

    pub fn release() {
        LEAVING.fetch_add(1, Ordering::SeqCst);
        let p = BLOCK.swap(std::ptr::null_mut(), Ordering::SeqCst);
        if !p.is_null() {
            let _ = unsafe { VirtualFree(p, 0, MEM_RELEASE) };
            SPENT.store(true, Ordering::Relaxed);
        }
        LEAVING.fetch_sub(1, Ordering::SeqCst);
        // Another thread may be in the middle of the same.
        for _ in 0..100 {
            if LEAVING.load(Ordering::SeqCst) == 0 {
                break;
            }
            unsafe { Sleep(1) };
        }
    }

    /// Starts the process with the message and ends this one: an abort would only bring up the
    /// error window of Windows, which has no memory to start either.
    pub fn last_words() {
        let Some(tell) = TELL.get() else {
            return;
        };
        if DYING.swap(true, Ordering::AcqRel) {
            loop {
                unsafe { Sleep(1000) };
            }
        }
        write(&[b"out of memory: closing\n"]);
        let mut line = [0u16; 1024];
        unsafe {
            if let Some(room) = line.get_mut(..tell.len()) {
                room.copy_from_slice(tell);
                let start = STARTUPINFOW {
                    cb: size_of::<STARTUPINFOW>() as u32,
                    ..Default::default()
                };
                let mut info = PROCESS_INFORMATION::default();
                let _ = CreateProcessW(
                    PCWSTR::null(),
                    Some(PWSTR(line.as_mut_ptr())),
                    None,
                    None,
                    false,
                    PROCESS_CREATION_FLAGS(0),
                    None,
                    PCWSTR::null(),
                    &start,
                    &mut info,
                );
            }
            let _ = TerminateProcess(GetCurrentProcess(), 3);
        }
    }

    /// `--oom`: the message itself; the tray can be started again from it.
    pub fn dialog(mode: &str) {
        use snapling_core::i18n::t;
        let (text, buttons) = if mode == "crash-tray" {
            let text = t(
                "В Snapling случилась ошибка, и он закрылся.\nГотовые скриншоты и записи целы. Запустить снова?",
            );
            (text, MB_YESNO)
        } else if mode == "crash-window" {
            let text = t("В окне Snapling случилась ошибка, и оно закрылось.\nОткрой его снова.");
            (text, MB_OK)
        } else if mode == "tray" {
            let text = t(
                "Windows не дала памяти, и Snapling закрылся.\nГотовые скриншоты и записи целы. Запустить снова?",
            );
            (text, MB_YESNO)
        } else {
            let text = t(
                "Windows не дала памяти, и окно Snapling закрылось.\nЗакрой что-нибудь тяжёлое и открой его снова.",
            );
            (text, MB_OK)
        };
        let answer = unsafe {
            MessageBoxW(
                None,
                &HSTRING::from(text),
                &HSTRING::from(snapling_core::APP_NAME),
                buttons | MB_ICONERROR | MB_SETFOREGROUND,
            )
        };
        if answer == IDYES
            && let Ok(exe) = std::env::current_exe()
        {
            let _ = std::process::Command::new(exe).spawn();
        }
    }
}

/// Logs access violations and other fatal CPU exceptions with the module and offset they hit.
/// First chance: a driver may still handle one, so a line here is a lead, not a verdict.
#[cfg(windows)]
pub fn watch_exceptions() {
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::System::Diagnostics::Debug::{
        AddVectoredExceptionHandler, EXCEPTION_POINTERS,
    };
    use windows::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
        GetModuleFileNameW, GetModuleHandleExW,
    };
    use windows::core::PCWSTR;

    const FATAL: [u32; 6] = [
        0xC000_0005, // access violation
        0xC000_00FD, // stack overflow
        0xC000_001D, // illegal instruction
        0xC000_0094, // integer division by zero
        0xC000_0096, // privileged instruction
        0xC000_0374, // heap corruption
    ];
    static SEEN: AtomicU32 = AtomicU32::new(0);

    unsafe extern "system" fn on(info: *mut EXCEPTION_POINTERS) -> i32 {
        let Some(rec) =
            (unsafe { info.as_ref() }).and_then(|i| unsafe { i.ExceptionRecord.as_ref() })
        else {
            return 0;
        };
        let code = rec.ExceptionCode.0 as u32;
        if !FATAL.contains(&code) || SEEN.fetch_add(1, Ordering::Relaxed) >= 20 {
            return 0;
        }
        let at = rec.ExceptionAddress as usize;
        let mut module = HMODULE::default();
        let flags =
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
        let found = unsafe { GetModuleHandleExW(flags, PCWSTR(at as *const u16), &mut module) };
        let mut wide = [0u16; 260];
        let len = if found.is_ok() {
            unsafe { GetModuleFileNameW(Some(module), &mut wide) as usize }
        } else {
            0
        };
        let start = wide[..len]
            .iter()
            .rposition(|c| *c == u16::from(b'\\'))
            .map_or(0, |i| i + 1);
        let mut name = [0u8; 64];
        let mut n = 0;
        for c in &wide[start..len] {
            if n == name.len() {
                break;
            }
            name[n] = if *c < 0x80 { *c as u8 } else { b'?' };
            n += 1;
        }
        let offset = at.wrapping_sub(module.0 as usize);
        let (mut a, mut b, mut c) = ([0; 24], [0; 24], [0; 24]);
        write(&[
            b"CRASH? unix time ",
            stamp(&mut a),
            b": exception 0x",
            digits(u64::from(code), 16, &mut b),
            b" at ",
            &name[..n],
            b"+0x",
            digits(offset as u64, 16, &mut c),
            b" (first chance)\n",
        ]);
        0
    }

    unsafe {
        AddVectoredExceptionHandler(1, Some(on));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn digits_in_both_radixes() {
        let mut buf = [0; 24];
        assert_eq!(super::digits(0, 10, &mut buf), b"0");
        assert_eq!(super::digits(1234, 10, &mut buf), b"1234");
        assert_eq!(super::digits(0xc000_0005, 16, &mut buf), b"c0000005");
        assert_eq!(
            super::digits(u64::MAX, 10, &mut buf),
            b"18446744073709551615"
        );
    }
}

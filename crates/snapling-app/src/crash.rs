//! Last words of a crash that skips the panic hook: a failed allocation or a hardware exception.
//! Nothing here allocates, the heap may be what failed.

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

/// The system allocator, telling the log what size it could not give.
pub struct Logged;

unsafe impl GlobalAlloc for Logged {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(layout) };
        if p.is_null() {
            failed(layout.size());
        }
        p
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc_zeroed(layout) };
        if p.is_null() {
            failed(layout.size());
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let p = unsafe { System.realloc(ptr, layout, new_size) };
        if p.is_null() {
            failed(new_size);
        }
        p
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

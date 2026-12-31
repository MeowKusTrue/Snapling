//! Win+Shift+S without the Snipping Tool: Windows puts an invisible window over the screen and
//! waits for the missing app for two minutes. The mouse is dead all that time.

use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows::Win32::Storage::Packaging::Appx::GetPackagesByPackageFamily;
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
};
use windows::core::{PCWSTR, w};

const KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced");
/// Letters whose Win+… combos Explorer does not register; read when it starts.
const VALUE: PCWSTR = w!("DisabledHotkeys");

/// `Some(true)`: the combo is on and the app behind it is gone. `Some(false)`: the app is there
/// and the combo is off.
pub fn trouble() -> Option<bool> {
    if crate::audio::windows_build() < 22000 {
        return None;
    }
    let off = letters().ok()?.contains(['S', 's']);
    (installed() == off).then_some(!off)
}

fn installed() -> bool {
    let (mut count, mut len) = (0u32, 0u32);
    let family = w!("Microsoft.ScreenSketch_8wekyb3d8bbwe");
    let e = unsafe { GetPackagesByPackageFamily(family, &mut count, None, &mut len, None) };
    // An answer that failed for another reason is no ground to offer anything.
    count > 0 || !(e.is_ok() || e == windows::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER)
}

fn letters() -> Result<String, String> {
    let mut buf = [0u16; 128];
    let mut size = size_of_val(&buf) as u32;
    let e = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            KEY,
            VALUE,
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if e == ERROR_FILE_NOT_FOUND {
        return Ok(String::new());
    }
    // What cannot be read must not be written over.
    e.ok().map_err(|e| format!("Win+Shift+S: {e}"))?;
    let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    Ok(String::from_utf16_lossy(&buf[..end]))
}

fn with_s(letters: &str, off: bool) -> String {
    let mut rest = letters.replace(['S', 's'], "");
    if off {
        rest.push('S');
    }
    rest
}

/// Turns Win+Shift+S (and Win+S with it) off or back on, on the user's click. Works after the
/// next sign-in.
pub fn turn(off: bool) -> Result<(), String> {
    let new = with_s(&letters()?, off);
    let e = if new.is_empty() {
        let e = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, KEY, VALUE) };
        if e == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        e
    } else {
        let wide: Vec<u16> = new.encode_utf16().chain([0]).collect();
        let bytes = (wide.len() * 2) as u32;
        let data = Some(wide.as_ptr().cast());
        unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, KEY, VALUE, REG_SZ.0, data, bytes) }
    };
    e.ok().map_err(|e| format!("Win+Shift+S: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_letters_stay() {
        assert_eq!(with_s("", true), "S");
        assert_eq!(with_s("EsM", true), "EMS");
        assert_eq!(with_s("EMS", false), "EM");
        assert_eq!(with_s("S", false), "");
    }

    #[test]
    #[ignore = "reads this machine"]
    fn state_live() {
        println!("{:?} installed={} {:?}", trouble(), installed(), letters());
    }
}

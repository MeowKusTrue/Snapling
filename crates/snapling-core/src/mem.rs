//! Running out of memory as an ordinary error. The app installs what asks the system; without it
//! every request passes.

use crate::i18n::{n, t};
use std::cell::Cell;
use std::path::Path;
use std::sync::OnceLock;

/// Every refusal starts with this, translated.
const LOW: &str = n("Не хватает памяти.");

type Probe = fn(u64) -> Result<(), String>;
static PROBE: OnceLock<Probe> = OnceLock::new();

pub fn set_probe(f: Probe) {
    let _ = PROBE.set(f);
}

/// `Err` with the reason when the system cannot give `bytes` more.
pub fn need(bytes: u64) -> Result<(), String> {
    PROBE.get().map_or(Ok(()), |f| f(bytes))
}

/// The text of a refusal out of its details.
pub fn refusal(details: &str) -> String {
    format!("{} {details}", t(LOW))
}

/// The details when `e` is a refusal.
pub fn details(e: &str) -> Option<&str> {
    e.strip_prefix(t(LOW)).map(str::trim)
}

thread_local! {
    static SOFT: Cell<bool> = const { Cell::new(false) };
}

/// Runs `f`, whose failed allocations are handled and must not be taken for a crash.
pub fn soft<R>(f: impl FnOnce() -> R) -> R {
    let was = SOFT.replace(true);
    let r = f();
    SOFT.set(was);
    r
}

/// A file whose size nobody checked: too big is an error of the file, not the end of the app.
pub fn read(path: &Path) -> std::io::Result<Vec<u8>> {
    soft(|| std::fs::read(path))
}

/// A picture of any size, refused when there is no room for it and one copy.
pub fn open_image(path: &Path) -> Result<image::DynamicImage, String> {
    let of = |e: image::ImageError| format!("{}: {e}", path.display());
    let (w, h) = image::image_dimensions(path).map_err(of)?;
    need(u64::from(w) * u64::from(h) * 8)?;
    soft(|| image::open(path)).map_err(of)
}

/// Safe to call from the allocator.
pub fn is_soft() -> bool {
    SOFT.try_with(Cell::get).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_is_told_from_other_errors() {
        assert_eq!(details(&refusal("Свободно 1 МБ")), Some("Свободно 1 МБ"));
        assert_eq!(details("D3D11: device removed"), None);
        assert!(!is_soft());
        assert!(soft(is_soft));
        assert!(!is_soft());
    }
}

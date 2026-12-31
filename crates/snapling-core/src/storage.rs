//! Where and how captures are saved: folder validation, file name templates, unique names.
//! Folder checks follow the idea of EiSen `domain/path_guard.rs` (MIT, © 2026 Tran Trong Thuc),
//! fixed for Windows: EiSen rejected every first-level folder such as `E:\Photos`.

use crate::i18n::{t, tf};
use std::path::{Component, Path, PathBuf};

/// Local time parts, supplied by the platform layer (no date crate in core).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Stamp {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

#[cfg(windows)]
const DENIED: &[&str] = &[
    "Windows",
    "Program Files",
    "Program Files (x86)",
    "ProgramData",
];
#[cfg(not(windows))]
const DENIED: &[&str] = &[
    "/System", "/Library", "/usr", "/bin", "/sbin", "/etc", "/dev", "/proc", "/sys", "/boot",
];

/// Shape-only check (no disk access): absolute, not a drive/filesystem root, not a system folder.
pub fn shape_error(dir: &Path) -> Option<String> {
    if dir.as_os_str().is_empty() {
        return Some(t("папка не задана").into());
    }
    if !dir.is_absolute() {
        return Some(tf("{0}: нужен полный путь", &[("0", &dir.display())]));
    }
    let normal: Vec<_> = dir
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().to_string()),
            _ => None,
        })
        .collect();
    if dir.components().any(|c| c == Component::ParentDir) {
        return Some(tf(
            "{0}: «..» в пути не допускается",
            &[("0", &dir.display())],
        ));
    }
    if normal.is_empty() {
        return Some(tf(
            "{0}: корень диска не подходит, выбери папку",
            &[("0", &dir.display())],
        ));
    }
    #[cfg(windows)]
    let denied = DENIED.iter().any(|d| normal[0].eq_ignore_ascii_case(d));
    #[cfg(not(windows))]
    let denied = DENIED.iter().any(|d| dir.starts_with(d));
    denied.then(|| {
        tf(
            "{0}: системная папка, выбери другую",
            &[("0", &dir.display())],
        )
    })
}

/// `\\?\E:\x` → `E:\x`, `\\?\UNC\srv\x` → `\\srv\x`: canonicalize's verbatim form confuses users and some APIs.
pub fn strip_verbatim(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    match s.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        _ => p,
    }
}

/// Validates, creates if missing and returns the canonical folder.
pub fn prepare_dir(dir: &Path) -> Result<PathBuf, String> {
    if let Some(e) = shape_error(dir) {
        return Err(e);
    }
    std::fs::create_dir_all(dir).map_err(|e| {
        tf(
            "{0}: не удалось создать: {e}",
            &[("e", &e), ("0", &dir.display())],
        )
    })?;
    let canon = std::fs::canonicalize(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let canon = strip_verbatim(canon);
    // A symlink/junction may point somewhere forbidden.
    match shape_error(&canon) {
        Some(e) => Err(e),
        None => Ok(canon),
    }
}

fn clean_segment(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
        })
        .collect();
    cleaned
        .trim()
        .trim_end_matches('.')
        .chars()
        .take(60)
        .collect()
}

/// Relative path from a template like `{yyyy}-{MM}/Snapling_{HH}-{mm}-{ss}_{app}` (no extension).
/// `/` and `\` make subfolders; empty, `.` and `..` segments are dropped.
pub fn render_name(template: &str, t: Stamp, app: &str) -> PathBuf {
    let app = match clean_segment(app) {
        a if a.is_empty() => "Screen".to_string(),
        a => a,
    };
    let filled = template
        .replace("{yyyy}", &format!("{:04}", t.year))
        .replace("{MM}", &format!("{:02}", t.month))
        .replace("{dd}", &format!("{:02}", t.day))
        .replace("{HH}", &format!("{:02}", t.hour))
        .replace("{mm}", &format!("{:02}", t.minute))
        .replace("{ss}", &format!("{:02}", t.second))
        .replace("{app}", &app);
    let mut out = PathBuf::new();
    for seg in filled.split(['/', '\\']) {
        let seg = clean_segment(seg);
        if !seg.is_empty() && seg != "." && seg != ".." {
            out.push(seg);
        }
    }
    if out.as_os_str().is_empty() {
        out.push("Snapling");
    }
    out
}

/// `path` with `.ext` added to the whole name: dots inside it stay (`a.b` → `a.b.png`).
pub fn with_ext(path: &Path, ext: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(".");
    s.push(ext);
    PathBuf::from(s)
}

/// `name.png`, then `name (2).png`, … until free.
pub fn unique(path: PathBuf) -> PathBuf {
    (1..)
        .map(|n| numbered(&path, n))
        .find(|p| !p.exists())
        .unwrap_or_default()
}

/// `path` for 1, `name (n).ext` after.
fn numbered(path: &Path, n: u32) -> PathBuf {
    if n == 1 {
        return path.to_path_buf();
    }
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let name = match path.extension() {
        Some(e) => format!("{stem} ({n}).{}", e.to_string_lossy()),
        None => format!("{stem} ({n})"),
    };
    path.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: Stamp = Stamp {
        year: 2026,
        month: 10,
        day: 9,
        hour: 7,
        minute: 5,
        second: 3,
    };

    #[test]
    fn template_fills_and_makes_subfolders() {
        let p = render_name(
            "{yyyy}-{MM}/Snapling_{yyyy}-{MM}-{dd}_{HH}-{mm}-{ss}_{app}",
            T,
            "Discord",
        );
        assert_eq!(
            p,
            PathBuf::from("2026-10").join("Snapling_2026-10-09_07-05-03_Discord")
        );
    }

    #[test]
    fn template_cannot_escape_the_folder() {
        let p = render_name("../../{app}/./x", T, "a:b*c?");
        assert_eq!(p, PathBuf::from("abc").join("x"));
        assert_eq!(render_name("", T, ""), PathBuf::from("Snapling"));
        assert_eq!(render_name("{app}", T, "  "), PathBuf::from("Screen"));
    }

    #[cfg(windows)]
    #[test]
    fn windows_shapes() {
        assert_eq!(shape_error(Path::new(r"E:\Photos")), None, "the EiSen bug");
        assert_eq!(shape_error(Path::new(r"D:\Screens\2026")), None);
        assert!(shape_error(Path::new(r"E:\")).is_some());
        assert!(shape_error(Path::new(r"Photos")).is_some());
        assert!(shape_error(Path::new(r"C:\Windows\System32")).is_some());
        assert!(shape_error(Path::new(r"c:\program files\x")).is_some());
        assert!(shape_error(Path::new(r"E:\Photos\..\..")).is_some());
        assert!(shape_error(Path::new("")).is_some());
    }

    #[cfg(not(windows))]
    #[test]
    fn unix_shapes() {
        assert_eq!(shape_error(Path::new("/home/u/Pictures")), None);
        assert!(shape_error(Path::new("/")).is_some());
        assert!(shape_error(Path::new("/etc/x")).is_some());
        assert!(shape_error(Path::new("pics")).is_some());
    }

    #[test]
    fn verbatim_prefix_is_stripped() {
        assert_eq!(
            strip_verbatim(PathBuf::from(r"\\?\E:\Photos")),
            PathBuf::from(r"E:\Photos")
        );
        assert_eq!(
            strip_verbatim(PathBuf::from(r"\\?\UNC\nas\shots")),
            PathBuf::from(r"\\nas\shots")
        );
        assert_eq!(
            strip_verbatim(PathBuf::from("/home/u")),
            PathBuf::from("/home/u")
        );
    }

    #[test]
    fn prepare_creates_and_unique_counts() {
        let base = std::env::temp_dir().join(format!("snapling-storage-{}", std::process::id()));
        let dir = prepare_dir(&base.join("a").join("b")).unwrap();
        assert!(dir.is_dir());
        assert!(!dir.to_string_lossy().starts_with(r"\\?\"));
        let f = dir.join("x.png");
        assert_eq!(unique(f.clone()), f);
        std::fs::write(&f, b"1").unwrap();
        assert_eq!(unique(f.clone()), dir.join("x (2).png"));
        std::fs::write(dir.join("x (2).png"), b"1").unwrap();
        assert_eq!(unique(f), dir.join("x (3).png"));
        let _ = std::fs::remove_dir_all(base);
    }
}

/// Encodes top-down BGRA into `dir/name.<ext>` (unique name, parent folders created).
/// Written to `*.part` first and renamed, so a crash never leaves a half-written image.
/// Image file → BGRA, for copying or editing a saved shot.
pub fn load_bgra(path: &Path) -> Result<(Vec<u8>, u32, u32), String> {
    let img = crate::mem::open_image(path)?.into_rgba8();
    let (w, h) = img.dimensions();
    let mut px = img.into_raw();
    px.as_chunks_mut::<4>()
        .0
        .iter_mut()
        .for_each(|p| p.swap(0, 2));
    Ok((px, w, h))
}

/// Plays the frames of a GIF in a circle: `show` gets width, height, RGBA and how long the frame
/// stays, and ends it by returning false. One pass for a single frame. Blocking.
pub fn play_gif(
    path: &Path,
    mut show: impl FnMut(u32, u32, Vec<u8>, std::time::Duration) -> bool,
) -> Result<(), String> {
    loop {
        let (mut count, mut on) = (0, true);
        gif_frames(path, |w, h, px, wait| {
            count += 1;
            on = show(w, h, px, wait);
            on
        })?;
        if count < 2 || !on {
            return Ok(());
        }
    }
}

/// [`play_gif`] once.
pub fn gif_frames(
    path: &Path,
    mut show: impl FnMut(u32, u32, Vec<u8>, std::time::Duration) -> bool,
) -> Result<(), String> {
    use image::AnimationDecoder;
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let gif = image::codecs::gif::GifDecoder::new(std::io::BufReader::new(file))
        .map_err(|e| e.to_string())?;
    for frame in gif.into_frames() {
        let frame = frame.map_err(|e| e.to_string())?;
        let wait = gif_wait(std::time::Duration::from(frame.delay()).as_millis() as u64);
        let px = frame.into_buffer();
        if !show(px.width(), px.height(), px.into_raw(), wait) {
            break;
        }
    }
    Ok(())
}

/// Browsers show frames without a delay for a tenth of a second.
fn gif_wait(ms: u64) -> std::time::Duration {
    std::time::Duration::from_millis(if ms < 20 { 100 } else { ms })
}

/// Size of a GIF and how long each of its frames stays, without decoding the pictures.
pub fn gif_times(path: &Path) -> Result<(u32, u32, Vec<std::time::Duration>), String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut opts = gif::DecodeOptions::new();
    opts.skip_frame_decoding(true);
    let mut gif = opts
        .read_info(std::io::BufReader::new(file))
        .map_err(|e| e.to_string())?;
    let (w, h) = (u32::from(gif.width()), u32::from(gif.height()));
    let mut waits = Vec::new();
    while let Some(f) = gif.next_frame_info().map_err(|e| e.to_string())? {
        waits.push(gif_wait(u64::from(f.delay) * 10));
    }
    Ok((w, h, waits))
}

/// Small RGBA preview no larger than `max` on either side.
pub fn thumbnail(path: &Path, max: u32) -> Result<(Vec<u8>, u32, u32), String> {
    let img = crate::mem::open_image(path)?
        .thumbnail(max, max)
        .into_rgba8();
    let (w, h) = img.dimensions();
    Ok((img.into_raw(), w, h))
}

/// Cache file of a preview, keyed by path, mtime and size.
pub fn thumb_cache_file(dir: &Path, path: &Path) -> Option<std::path::PathBuf> {
    use std::hash::{Hash, Hasher};
    let m = std::fs::metadata(path).ok()?;
    let t = m
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    let mut p = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut p);
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (t, m.len()).hash(&mut h);
    Some(dir.join(format!("{:016x}-{:016x}.png", p.finish(), h.finish())))
}

/// Writes a preview into the cache and drops the older ones of the same source.
pub fn thumb_save(file: &Path, px: &[u8], w: u32, h: u32) {
    let Some(img) = image::RgbaImage::from_raw(w, h, px.to_vec()) else {
        return;
    };
    let Some(dir) = file.parent() else { return };
    let _ = std::fs::create_dir_all(dir);
    if let Some(prefix) = file
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.split('-').next())
        && let Ok(rd) = std::fs::read_dir(dir)
    {
        for old in rd.flatten() {
            let n = old.file_name();
            if n.to_string_lossy().starts_with(&format!("{prefix}-")) {
                let _ = std::fs::remove_file(old.path());
            }
        }
    }
    let _ = img.save(file);
}

/// A preview from the cache folder.
pub fn thumb_read(file: &Path) -> Option<(Vec<u8>, u32, u32)> {
    let img = crate::mem::open_image(file).ok()?.into_rgba8();
    let (w, h) = img.dimensions();
    Some((img.into_raw(), w, h))
}

/// Removes previews of the old naming that are older than 30 days.
pub fn thumbs_sweep(dir: &Path) {
    let limit = std::time::Duration::from_secs(30 * 86400);
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for f in rd.flatten() {
        let old = f
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > limit);
        if old && !f.file_name().to_string_lossy().contains('-') {
            let _ = std::fs::remove_file(f.path());
        }
    }
}

/// `thumbnail` that reads and fills the cache folder; the full file is decoded only on a miss.
pub fn thumbnail_cached(dir: &Path, path: &Path, max: u32) -> Result<(Vec<u8>, u32, u32), String> {
    let file = thumb_cache_file(dir, path);
    if let Some(hit) = file.as_deref().and_then(thumb_read) {
        return Ok(hit);
    }
    let (px, w, h) = thumbnail(path, max)?;
    if let Some(f) = file {
        thumb_save(&f, &px, w, h);
    }
    Ok((px, w, h))
}

/// The freeform selection left fully transparent pixels.
pub fn has_cutout(bgra: &[u8]) -> bool {
    bgra.as_chunks::<4>().0.iter().any(|p| p[3] == 0)
}

fn rgba(bgra: &[u8]) -> Vec<u8> {
    bgra.as_chunks::<4>()
        .0
        .iter()
        .flat_map(|p| [p[2], p[1], p[0], p[3]])
        .collect()
}

/// PNG in memory, for the clipboard.
pub fn encode_png(bgra: &[u8], width: u32, height: u32) -> Result<Vec<u8>, String> {
    use image::ImageEncoder;
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out)
        .write_image(&rgba(bgra), width, height, image::ExtendedColorType::Rgba8)
        .map_err(|e| e.to_string())?;
    Ok(out)
}

pub fn save_bgra(
    bgra: &[u8],
    width: u32,
    height: u32,
    dir: &Path,
    name: &Path,
    format: crate::config::Format,
    jpeg_quality: u8,
) -> Result<PathBuf, String> {
    // WebP ends at 16384 pixels a side, a long shot may be taller.
    let format = if format == crate::config::Format::Webp && width.max(height) > 16_384 {
        crate::config::Format::Png
    } else {
        format
    };
    let wanted = with_ext(&dir.join(name), format.ext());
    if let Some(parent) = wanted.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    let mut claimed = None;
    for n in 1..=10_000 {
        let p = numbered(&wanted, n);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&p)
        {
            Ok(_) => {
                claimed = Some(p);
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("{}: {e}", p.display())),
        }
    }
    let path = claimed.ok_or_else(|| {
        crate::i18n::tf(
            "{0}: слишком много файлов с таким именем",
            &[("0", &wanted.display())],
        )
    })?;
    if let Err(e) = write_bgra(bgra, width, height, &path, format, jpeg_quality) {
        let _ = std::fs::remove_file(&path);
        return Err(e);
    }
    Ok(path)
}

/// Encodes top-down BGRA into exactly `path`, replacing it; `*.part` first, then renamed.
pub fn write_bgra(
    bgra: &[u8],
    width: u32,
    height: u32,
    path: &Path,
    format: crate::config::Format,
    jpeg_quality: u8,
) -> Result<(), String> {
    use crate::config::Format;
    use image::ImageEncoder;

    let cut = has_cutout(bgra) && format != Format::Jpeg;
    let pixels: Vec<u8> = if cut {
        rgba(bgra)
    } else {
        bgra.as_chunks::<4>()
            .0
            .iter()
            .flat_map(|p| {
                if p[3] == 0 {
                    [255; 3]
                } else {
                    [p[2], p[1], p[0]]
                }
            })
            .collect()
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    let part = with_ext(path, "part");
    let file = std::fs::File::create(&part).map_err(|e| format!("{}: {e}", part.display()))?;
    let mut out = std::io::BufWriter::new(file);
    let color = if cut {
        image::ExtendedColorType::Rgba8
    } else {
        image::ExtendedColorType::Rgb8
    };
    let encoded = match format {
        Format::Png => image::codecs::png::PngEncoder::new(&mut out)
            .write_image(&pixels, width, height, color)
            .map_err(|e| e.to_string()),
        Format::Webp => image::codecs::webp::WebPEncoder::new_lossless(&mut out)
            .write_image(&pixels, width, height, color)
            .map_err(|e| e.to_string()),
        Format::Jpeg => {
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, jpeg_quality.clamp(1, 100))
                .write_image(&pixels, width, height, color)
                .map_err(|e| e.to_string())
        }
    }
    .and_then(|()| out.into_inner().map_err(|e| e.to_string()))
    .and_then(|f| f.sync_all().map_err(|e| e.to_string()));
    if let Err(e) = encoded {
        let _ = std::fs::remove_file(&part);
        return Err(format!("{}: {e}", path.display()));
    }
    std::fs::rename(&part, path).map_err(|e| {
        let _ = std::fs::remove_file(&part);
        format!("{}: {e}", path.display())
    })
}

#[cfg(test)]
mod save_tests {
    use super::*;
    use crate::config::Format;

    #[test]
    fn cutout_stays_transparent_in_png_and_white_in_jpeg() {
        let base = std::env::temp_dir().join(format!("snapling-cut-{}", std::process::id()));
        let bgra = [10, 20, 30, 255, 0, 0, 0, 0];
        let png = save_bgra(&bgra, 2, 1, &base, Path::new("a"), Format::Png, 90).unwrap();
        let img = image::open(&png).unwrap().into_rgba8();
        assert_eq!(img.get_pixel(0, 0).0, [30, 20, 10, 255]);
        assert_eq!(img.get_pixel(1, 0).0[3], 0);
        let jpg = save_bgra(&bgra, 2, 1, &base, Path::new("b"), Format::Jpeg, 100).unwrap();
        let img = image::open(&jpg).unwrap().into_rgb8();
        assert!(img.get_pixel(1, 0).0[0] > 200);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn saves_every_format_and_decodes_back() {
        let base = std::env::temp_dir().join(format!("snapling-save-{}", std::process::id()));
        let (w, h) = (3u32, 2u32);
        let mut bgra = Vec::new();
        for i in 0..(w * h) {
            bgra.extend_from_slice(&[10 * i as u8, 0, 200, 255]);
        }
        for f in [Format::Png, Format::Webp, Format::Jpeg] {
            let p = save_bgra(&bgra, w, h, &base, Path::new("sub/shot"), f, 90).unwrap();
            assert_eq!(p.extension().unwrap(), f.ext());
            let img = image::open(&p).unwrap().to_rgb8();
            assert_eq!(img.dimensions(), (w, h));
            if f != Format::Jpeg {
                assert_eq!(img.get_pixel(1, 0).0, [200, 0, 10], "BGRA → RGB order");
            }
        }
        let tall = vec![255; 2 * 17_000 * 4];
        let tall = save_bgra(&tall, 2, 17_000, &base, Path::new("t"), Format::Webp, 90).unwrap();
        assert!(tall.ends_with("t.png"));
        let again = save_bgra(&bgra, w, h, &base, Path::new("sub/shot"), Format::Png, 90).unwrap();
        assert!(again.ends_with("shot (2).png"));
        assert!(
            std::fs::read_dir(base.join("sub")).unwrap().all(|e| !e
                .unwrap()
                .path()
                .to_string_lossy()
                .ends_with(".part"))
        );
        let _ = std::fs::remove_dir_all(base);
    }
}

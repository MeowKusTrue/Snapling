//! Editable project next to a saved shot: `shot.png` → `shot.png.snapling.json`. Holds the
//! original pixels and the annotations, so the editor can move or change them later.

use crate::annotate::{Doc, Element, Kind, Pixmap, bounds, compose, hides};
use crate::config::Format;
use crate::i18n::tf;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const EXT: &str = ".snapling.json";
const VERSION: u32 = 2;

#[derive(Serialize, Deserialize)]
struct File {
    snapling_project: u32,
    app: String,
    /// The finished image this project belongs to, a file name in the same folder.
    image: String,
    width: u32,
    height: u32,
    #[serde(flatten)]
    doc: Doc,
    /// Original pixels as PNG, base64.
    original: String,
}

pub struct Project {
    pub base: Pixmap,
    pub app: String,
    pub doc: Doc,
    /// The finished image, saved over on the next save.
    pub image: PathBuf,
}

pub fn path_for(image: &Path) -> PathBuf {
    let name = image.file_name().unwrap_or_default().to_string_lossy();
    image.with_file_name(format!("{name}{EXT}"))
}

/// The project of `image`; the older `shot.snapling.json` counts only if it names this file.
pub fn find(image: &Path) -> Option<PathBuf> {
    let path = path_for(image);
    if path.exists() {
        return Some(path);
    }
    let stem = image.file_stem()?.to_string_lossy();
    let old = image.with_file_name(format!("{stem}{EXT}"));
    names(&old, image).then_some(old)
}

/// The project to edit `image` by; `None` also when another program changed the picture since:
/// a save would put the old one over it.
pub fn current(image: &Path) -> Option<PathBuf> {
    let project = find(image)?;
    let time = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    // The project is written right after its picture; a disk may keep even seconds only.
    let slack = std::time::Duration::from_secs(5);
    let newer = time(image)
        .zip(time(&project))
        .is_some_and(|(i, p)| i > p + slack);
    (!newer).then_some(project)
}

/// Whether `path` is a Snapling project of `image`.
fn names(path: &Path, image: &Path) -> bool {
    #[derive(Deserialize)]
    struct Head {
        #[serde(rename = "snapling_project")]
        _version: u32,
        image: String,
    }
    let Ok(data) = std::fs::read(path) else {
        return false;
    };
    let head = serde_json::from_slice::<Head>(&data);
    let name = image.file_name().and_then(|n| n.to_str());
    head.ok().zip(name).is_some_and(|(head, name)| {
        if cfg!(windows) {
            head.image.eq_ignore_ascii_case(name)
        } else {
            head.image == name
        }
    })
}

/// After a save of `image`: writes its project, or with `on` off or a failed write takes the old
/// one away. That one holds the clean original of a picture which may be painted over now.
pub fn keep(image: &Path, base: &Pixmap, app: &str, doc: &Doc, on: bool) -> Result<(), String> {
    let written = if on {
        save(image, base, app, doc).map(drop)
    } else {
        Ok(())
    };
    if !on || written.is_err() {
        while let Some(old) = find(image).filter(|p| names(p, image)) {
            std::fs::remove_file(&old).map_err(|e| {
                tf(
                    "Старый проект не удалён, в нём чистый оригинал: {e}",
                    &[("e", &format!("{}: {e}", old.display()))],
                )
            })?;
        }
    }
    written.map_err(|e| tf("Проект не записан: {e}", &[("e", &e)]))
}

pub fn is_project(path: &Path) -> bool {
    path.to_string_lossy().to_lowercase().ends_with(EXT)
}

/// The format a saved image was written in, by its extension.
pub fn format_of(image: &Path) -> Format {
    let ext = image.extension().unwrap_or_default().to_string_lossy();
    match ext.to_lowercase().as_str() {
        "jpg" | "jpeg" => Format::Jpeg,
        "webp" => Format::Webp,
        _ => Format::Png,
    }
}

/// Draws into the picture what hides, and whatever lies under that (or the order would break);
/// the rest stays editable. `None`: nothing hides.
fn bake(base: &Pixmap, doc: &Doc) -> Option<(Pixmap, Doc)> {
    let els = &doc.elements;
    let patch = |e: &Element| matches!(e.kind, Kind::Patch(..));
    let spot = |e: &Element| matches!(e.kind, Kind::Spotlight(..));
    // A blur also reads the pixels around it.
    let meets = |e: &Element, over: &Element| {
        let pad = 1.0
            + match over.kind {
                Kind::Blur(_, s) | Kind::BlurArea(.., s) => {
                    (s.amount() * if s.gauss { 3 } else { 1 }) as f32
                }
                _ => 0.0,
            };
        let ((a, b), (c, d)) = (bounds(e), bounds(over));
        a.x < d.x + pad && c.x - pad < b.x && a.y < d.y + pad && c.y - pad < b.y
    };
    let mut inside = vec![false; els.len()];
    for i in (0..els.len()).rev() {
        let e = &els[i];
        // Patches are drawn first whatever their place, so nothing lies under them.
        inside[i] = !spot(e)
            && (patch(e)
                || hides(&e.kind)
                || (i + 1..els.len()).any(|j| inside[j] && !patch(&els[j]) && meets(e, &els[j])));
    }
    if !inside.contains(&true) {
        return None;
    }
    // Spotlights darken before shapes are drawn: they go in too, or would darken twice.
    let dim = els.iter().zip(&inside).any(|(e, b)| *b && !patch(e));
    let (mut under, mut kept) = (Vec::new(), Vec::new());
    for (e, b) in els.iter().zip(inside) {
        if b || dim && spot(e) {
            under.push(e.clone());
        } else {
            kept.push(e.clone());
        }
    }
    let flat = compose(
        base,
        &Doc {
            elements: under,
            base: doc.base.clone(),
            ..Doc::default()
        },
    );
    let rest = Doc {
        elements: kept,
        crop: doc.crop,
        style: doc.style,
        ..Doc::default()
    };
    Some((flat, rest))
}

/// Writes the project for `image`; returns its path.
pub fn save(image: &Path, base: &Pixmap, app: &str, doc: &Doc) -> Result<PathBuf, String> {
    use image::ImageEncoder;
    // A project must not retain source pixels that an element hides.
    let baked = bake(base, doc);
    let (base, doc) = baked.as_ref().map_or((base, doc), |(p, d)| (p, d));
    let base = doc.image(base);
    let (w, h) = (base.width(), base.height());
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(base.data(), w, h, image::ExtendedColorType::Rgba8)
        .map_err(|e| e.to_string())?;
    let file = File {
        // Only Spotlight needs the new format; the rest stays readable by older versions.
        snapling_project: if doc
            .elements
            .iter()
            .any(|e| matches!(e.kind, Kind::Spotlight(..)))
        {
            VERSION
        } else {
            1
        },
        app: app.into(),
        image: image
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into(),
        width: w,
        height: h,
        doc: doc.clone(),
        original: b64(&png),
    };
    let json = serde_json::to_vec(&file).map_err(|e| e.to_string())?;
    let path = path_for(image);
    let part = path.with_extension(format!("json.{}.part", std::process::id()));
    std::fs::write(&part, json)
        .and_then(|()| std::fs::rename(&part, &path))
        .map_err(|e| {
            let _ = std::fs::remove_file(&part);
            format!("{}: {e}", path.display())
        })?;
    Ok(path)
}

pub fn load(path: &Path) -> Result<Project, String> {
    let name = path.display();
    let bad = || tf("{0}: проект повреждён", &[("0", &name)]);
    let data = crate::mem::read(path).map_err(|e| format!("{name}: {e}"))?;
    let file: File = serde_json::from_slice(&data).map_err(|_| bad())?;
    if file.snapling_project > VERSION {
        return Err(tf(
            "{0}: проект из более новой версии Snapling, обновите программу",
            &[("0", &name)],
        ));
    }
    let png = unb64(&file.original).ok_or_else(bad)?;
    crate::mem::need(u64::from(file.width) * u64::from(file.height) * 8)?;
    let img = crate::mem::soft(|| image::load_from_memory(&png))
        .map_err(|_| bad())?
        .into_rgba8();
    if img.dimensions() != (file.width, file.height) {
        return Err(bad());
    }
    let size = tiny_skia::IntSize::from_wh(file.width, file.height).ok_or_else(bad)?;
    let base = Pixmap::from_vec(img.into_raw(), size).ok_or_else(bad)?;
    let image = Path::new(&file.image);
    if image.components().count() != 1
        || !matches!(
            image.components().next(),
            Some(std::path::Component::Normal(_))
        )
    {
        return Err(bad());
    }
    Ok(Project {
        base,
        app: file.app,
        doc: file.doc,
        image: path.with_file_name(image),
    })
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn b64(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = u32::from(c[0]) << 16
            | u32::from(*c.get(1).unwrap_or(&0)) << 8
            | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= c.len() {
                out.push(B64[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn unb64(text: &str) -> Option<Vec<u8>> {
    let text = text.trim_end_matches('=').as_bytes();
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0);
    for &ch in text {
        acc = acc << 6 | B64.iter().position(|&b| b == ch)? as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::annotate::{ArrowStyle, BlurStyle, Pt};

    #[test]
    fn redacted_projects_discard_embedded_original_and_editable_annotations() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/testdata");
        std::fs::create_dir_all(&dir).unwrap();
        let image = dir.join(format!("redacted-project-{}.png", std::process::id()));
        let mut base = Pixmap::new(12, 8).unwrap();
        base.fill(tiny_skia::Color::from_rgba8(210, 180, 90, 255));
        let doc = Doc {
            elements: vec![Element {
                clear: 0,
                kind: Kind::Redact(Pt { x: 0.2, y: 0.3 }, Pt { x: 11.9, y: 7.8 }),
                color: [0; 3],
                size: 1.0,
            }],
            crop: None,
            style: None,
            base: Default::default(),
        };
        let path = save(&image, &base, "app", &doc).unwrap();
        let loaded = load(&path).unwrap();
        assert!(loaded.doc.elements.is_empty());
        assert_eq!(
            crate::annotate::export(&loaded.base, &loaded.doc),
            crate::annotate::export(&base, &doc)
        );
        assert!(
            loaded
                .base
                .data()
                .as_chunks::<4>()
                .0
                .iter()
                .all(|px| *px == [0, 0, 0, 255])
        );
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn only_what_is_hidden_is_baked_into_a_project() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/testdata");
        std::fs::create_dir_all(&dir).unwrap();
        let image = dir.join(format!("baked-project-{}.png", std::process::id()));
        let mut base = Pixmap::new(80, 40).unwrap();
        for (i, px) in base
            .data_mut()
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .enumerate()
        {
            let v = if (i % 80 + i / 80) % 2 == 0 { 0 } else { 255 };
            *px = [v, v, v, 255];
        }
        let pt = |x, y| Pt { x, y };
        let el = |kind| Element {
            clear: 0,
            kind,
            color: [255, 0, 0],
            size: 2.0,
        };
        let arrow = el(Kind::Arrow(
            pt(64.0, 10.0),
            pt(75.0, 30.0),
            ArrowStyle::default(),
        ));
        let doc = Doc {
            elements: vec![
                el(Kind::Text(
                    pt(8.0, 8.0),
                    "secret".into(),
                    "",
                    None,
                    Default::default(),
                )),
                arrow.clone(),
                el(Kind::BlurArea(
                    pt(4.0, 4.0),
                    pt(36.0, 36.0),
                    false,
                    BlurStyle::default(),
                )),
            ],
            ..Doc::default()
        };
        let path = save(&image, &base, "app", &doc).unwrap();
        assert!(!std::fs::read_to_string(&path).unwrap().contains("secret"));
        let loaded = load(&path).unwrap();
        assert_eq!(loaded.doc.elements, [arrow]);
        for y in 5..35 {
            for x in 5..35 {
                let c = loaded.base.pixel(x, y).unwrap();
                assert!(
                    c.green() != 0 && c.green() != 255,
                    "source pixel at {x},{y}"
                );
            }
        }
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn keep_off_removes_only_the_project_of_this_image() {
        let dir = std::env::temp_dir().join(format!("snapling-keep-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let image = dir.join("shot.png");
        let base = Pixmap::new(2, 2).unwrap();
        keep(&image, &base, "app", &Doc::default(), true).unwrap();
        assert!(path_for(&image).exists());
        keep(&image, &base, "app", &Doc::default(), false).unwrap();
        assert!(!path_for(&image).exists());
        std::fs::write(path_for(&image), b"{}").unwrap();
        keep(&image, &base, "app", &Doc::default(), false).unwrap();
        assert!(path_for(&image).exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_picture_changed_elsewhere_is_opened_itself() {
        let dir = std::env::temp_dir().join(format!("snapling-newer-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let image = dir.join("a.png");
        std::fs::write(&image, "picture").unwrap();
        std::fs::write(path_for(&image), "{}").unwrap();
        assert_eq!(current(&image), Some(path_for(&image)));
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
        let file = std::fs::File::options().write(true).open(&image).unwrap();
        file.set_modified(later).unwrap();
        assert_eq!(current(&image), None);
        assert_eq!(crate::history::files_of(&image).len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn base64_round_trips() {
        for n in 0..10 {
            let data: Vec<u8> = (0..n).map(|i: u8| i.wrapping_mul(37)).collect();
            assert_eq!(unb64(&b64(&data)).unwrap(), data);
        }
        assert_eq!(b64(b"Man"), "TWFu");
        assert_eq!(b64(b"Ma"), "TWE=");
    }

    #[test]
    fn project_round_trips_and_rejects_damage() {
        let dir = std::env::temp_dir().join(format!("snapling-proj-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let image = dir.join("shot.png");
        let mut base = Pixmap::new(3, 2).unwrap();
        base.fill(tiny_skia::Color::from_rgba8(10, 20, 30, 255));
        let pt = |x, y| Pt { x, y };
        let doc = Doc {
            elements: vec![
                Element {
                    clear: 0,
                    kind: Kind::Arrow(pt(0.0, 0.0), pt(2.0, 1.0), ArrowStyle::default()),
                    color: [255, 0, 0],
                    size: 5.0,
                },
                Element {
                    clear: 0,
                    kind: Kind::Text(
                        pt(1.0, 1.0),
                        "привет".into(),
                        "Arial",
                        Some((40.0, 20.0)),
                        Default::default(),
                    ),
                    color: [0, 0, 0],
                    size: 3.0,
                },
            ],
            crop: Some((pt(0.0, 0.0), pt(2.0, 2.0))),
            style: Some(crate::beautify::Style::default()),
            base: Default::default(),
        };
        let path = save(&image, &base, "app", &doc).unwrap();
        assert_eq!(path, dir.join("shot.png.snapling.json"));
        assert_ne!(path_for(&dir.join("shot.mp4")), path);
        assert_eq!(find(&image), Some(path.clone()));
        assert!(is_project(&path));
        let p = load(&path).unwrap();
        assert_eq!(p.doc, doc);
        assert_eq!(p.base.data(), base.data());
        assert_eq!(p.image, image);
        let mut json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        for invalid in ["../outside.png", "nested/shot.png", ""] {
            json["image"] = invalid.into();
            std::fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
            assert!(load(&path).is_err(), "accepted image path {invalid:?}");
        }
        json["image"] = dir
            .join("outside.png")
            .to_string_lossy()
            .into_owned()
            .into();
        std::fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
        assert!(load(&path).is_err(), "accepted an absolute image path");
        let old = dir.join("shot.snapling.json");
        json["image"] = "shot.png".into();
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&old, serde_json::to_vec(&json).unwrap()).unwrap();
        assert_eq!(find(&image), Some(old.clone()));
        assert_eq!(find(&dir.join("shot.jpg")), None);
        std::fs::write(&path, b"{\"snapling_project\":1").unwrap();
        assert!(load(&path).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[test]
fn old_text_without_frame_loads() {
    let k: crate::annotate::Kind =
        serde_json::from_str(r#"{"text":[{"x":1.0,"y":2.0},"a",""]}"#).unwrap();
    assert!(matches!(k, crate::annotate::Kind::Text(_, _, _, None, _)));
}

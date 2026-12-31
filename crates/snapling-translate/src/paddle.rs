//! PP-OCR on ONNX Runtime (PaddleOCR, Apache-2.0, ONNX export by monkt): a small text detector
//! and the East Slavic recognizer, which reads Russian and English on one line.
//! Sessions stay loaded for a short while after a call, see [`crate::keep`].

use crate::keep::Keep;
use crate::{Progress, Stop, err, fetch_file, go_on, session};
use ort::session::Session;
use ort::value::Tensor;
use snapling_core::i18n::t;
use snapling_core::ocr::{enlarge, resize, scale};
use snapling_core::table::Word;
use std::path::{Path, PathBuf};

pub const FOLDER: &str = "paddleocr";
pub const REPO: &str = "monkt/paddleocr-onnx";
pub const DOWNLOAD_MB: u32 = 11;

pub const FILES: [(&str, &str, &str); 3] = [
    (
        "det.onnx",
        "detection/v3/det.onnx",
        "ee40e80071ba3a320d4efda75f3e22047a7d049e9bf7bcaaf9daea23fc21b935",
    ),
    (
        "rec.onnx",
        "languages/eslav/rec.onnx",
        "dc6bf0e855247decce214ba6dae5bc135fa0ad725a5918a7fcfb59fad6c9cdee",
    ),
    (
        "dict.txt",
        "languages/eslav/dict.txt",
        "3e95f1581557162870cacdba5af91a4c6be2890710d395b0c3c7578e7ee5e6eb",
    ),
];

/// Longest side the detector sees; a full 4K screen is scaled down to it.
const DET_LIMIT: u32 = 2560;
const REC_HEIGHT: u32 = 48;
const DET_THRESHOLD: f32 = 0.3;
const BOX_THRESHOLD: f32 = 0.6;
const LINE_THRESHOLD: f32 = 0.5;

pub fn installed(models: &Path) -> bool {
    FILES
        .iter()
        .all(|(f, ..)| models.join(FOLDER).join(f).is_file())
}

/// Called only after the user agreed.
pub fn download(models: &Path, proxy: &[String], progress: &Progress) -> Result<(), String> {
    let root = models.join(FOLDER);
    std::fs::create_dir_all(&root).map_err(|e| format!("{}: {e}", root.display()))?;
    for (file, remote, sha) in FILES {
        let url = format!("https://huggingface.co/{REPO}/resolve/main/{remote}");
        fetch_file(&url, &root.join(file), sha, proxy, progress)?;
    }
    Ok(())
}

/// Text box in shot pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Area {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
}

/// Connected regions of the probability map as boxes, grown back by the amount the model
/// shrinks text. Axis-aligned: screen text is horizontal.
// ponytail: no rotated boxes, add min-area rectangles if photos of text ever matter.
fn boxes(map: &[f32], w: usize, h: usize) -> Vec<Area> {
    let mut seen = vec![false; w * h];
    let mut out = Vec::new();
    let mut stack = Vec::new();
    for start in 0..w * h {
        if seen[start] || map[start] < DET_THRESHOLD {
            continue;
        }
        seen[start] = true;
        stack.push(start);
        let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0, 0);
        let (mut sum, mut n) = (0.0, 0.0);
        while let Some(i) = stack.pop() {
            let (x, y) = (i % w, i / w);
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
            sum += map[i];
            n += 1.0;
            let near = [
                (x > 0).then(|| i - 1),
                (x + 1 < w).then(|| i + 1),
                (y > 0).then(|| i - w),
                (y + 1 < h).then(|| i + w),
            ];
            for j in near.into_iter().flatten() {
                if !seen[j] && map[j] >= DET_THRESHOLD {
                    seen[j] = true;
                    stack.push(j);
                }
            }
        }
        let (bw, bh) = ((x1 - x0 + 1) as f32, (y1 - y0 + 1) as f32);
        if sum / n < BOX_THRESHOLD || bh < 3.0 || bw < 3.0 {
            continue;
        }
        let grow = bw * bh * 1.5 / (2.0 * (bw + bh));
        let left = (x0 as f32 - grow).max(0.0);
        let top = (y0 as f32 - grow).max(0.0);
        let right = (x1 as f32 + 1.0 + grow).min(w as f32);
        let bottom = (y1 as f32 + 1.0 + grow).min(h as f32);
        out.push(Area {
            x: left as u32,
            y: top as u32,
            w: (right - left) as u32,
            h: (bottom - top) as u32,
        });
    }
    out
}

/// Parts of a tall picture, top to bottom: where each starts and ends, and the lines it answers
/// for. Shrunk as a whole its letters would be lost; a line on a seam is whole in one of two.
fn strips(w: u32, h: u32) -> Vec<(std::ops::Range<u32>, std::ops::Range<u32>)> {
    let tall = w.max(DET_LIMIT);
    let half = tall / 32;
    if h <= tall {
        return vec![(0..h, 0..h)];
    }
    let mut out = Vec::new();
    let (mut top, mut from) = (0, 0);
    loop {
        let end = (top + tall).min(h);
        let to = if end == h { h } else { end - half };
        out.push((top..end, from..to));
        if end == h {
            return out;
        }
        (top, from) = (to - half, to);
    }
}

fn detect(det: &mut Session, bgra: &[u8], w: u32, h: u32) -> Result<Vec<Area>, String> {
    let row = w as usize * 4;
    let mut out = Vec::new();
    for (part, own) in strips(w, h) {
        let px = &bgra[part.start as usize * row..part.end as usize * row];
        let found = detect_part(det, px, w, part.end - part.start)?;
        out.extend(found.into_iter().filter_map(|b| {
            let y = b.y + part.start;
            own.contains(&(y + b.h / 2)).then_some(Area { y, ..b })
        }));
    }
    Ok(out)
}

fn detect_part(det: &mut Session, bgra: &[u8], w: u32, h: u32) -> Result<Vec<Area>, String> {
    let k = (DET_LIMIT as f32 / w.max(h) as f32).min(1.0);
    let side = |v: u32| (((v as f32 * k) / 32.0).round() as u32).max(1) * 32;
    let (dw, dh) = (side(w), side(h));
    let small = resize(bgra, w, h, dw, dh);
    let n = (dw * dh) as usize;
    let mut input = vec![0f32; n * 3];
    const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
    const STD: [f32; 3] = [0.229, 0.224, 0.225];
    for (i, px) in small.as_chunks::<4>().0.iter().enumerate() {
        for c in 0..3 {
            input[c * n + i] = (f32::from(px[c]) / 255.0 - MEAN[c]) / STD[c];
        }
    }
    let shape = [1, 3, dh as usize, dw as usize];
    let out = det
        .run(ort::inputs![
            Tensor::from_array((shape, input)).map_err(err)?
        ])
        .map_err(err)?;
    let (_, map) = out[0].try_extract_tensor::<f32>().map_err(err)?;
    let (kx, ky) = (w as f32 / dw as f32, h as f32 / dh as f32);
    Ok(boxes(map, dw as usize, dh as usize)
        .into_iter()
        .map(|b| Area {
            x: (b.x as f32 * kx) as u32,
            y: (b.y as f32 * ky) as u32,
            w: ((b.w as f32 * kx) as u32).min(w - (b.x as f32 * kx) as u32),
            h: ((b.h as f32 * ky) as u32).min(h - (b.y as f32 * ky) as u32),
        })
        .filter(|b| b.w > 1 && b.h > 1)
        .collect())
}

/// CTC: repeats collapse, class 0 is the blank, the last class is a space.
fn decode(logits: &[f32], classes: usize, dict: &[String]) -> (String, f32) {
    let (mut text, mut last) = (String::new(), 0);
    let (mut sum, mut n) = (0.0, 0.0);
    for step in logits.chunks_exact(classes) {
        let (best, score) = step
            .iter()
            .copied()
            .enumerate()
            .fold((0, f32::MIN), |a, b| if b.1 > a.1 { b } else { a });
        if best != 0 && best != last {
            text.push_str(dict.get(best - 1).map_or(" ", String::as_str));
            sum += score;
            n += 1.0;
        }
        last = best;
    }
    (text, if n > 0.0 { sum / n } else { 0.0 })
}

fn read_line(
    rec: &mut Session,
    dict: &[String],
    bgra: &[u8],
    width: u32,
    b: Area,
) -> Result<(String, f32), String> {
    let stride = width as usize * 4;
    let mut crop = Vec::with_capacity((b.w * b.h * 4) as usize);
    for y in b.y..b.y + b.h {
        let at = y as usize * stride + b.x as usize * 4;
        crop.extend_from_slice(&bgra[at..at + b.w as usize * 4]);
    }
    let w = (b.w * REC_HEIGHT / b.h).max(16);
    let px = resize(&crop, b.w, b.h, w, REC_HEIGHT);
    let n = (w * REC_HEIGHT) as usize;
    let mut input = vec![0f32; n * 3];
    for (i, p) in px.as_chunks::<4>().0.iter().enumerate() {
        for c in 0..3 {
            input[c * n + i] = f32::from(p[c]) / 127.5 - 1.0;
        }
    }
    let shape = [1, 3, REC_HEIGHT as usize, w as usize];
    let out = rec
        .run(ort::inputs![
            Tensor::from_array((shape, input)).map_err(err)?
        ])
        .map_err(err)?;
    let (dims, logits) = out[0].try_extract_tensor::<f32>().map_err(err)?;
    let classes = *dims.last().ok_or("rec shape")? as usize;
    Ok(decode(logits, classes, dict))
}

/// Boxes on one level become one line, left to right; lines go top to bottom.
fn lines(mut found: Vec<(Area, String)>) -> String {
    found.sort_by_key(|(b, _)| (b.y + b.h / 2, b.x));
    let mut rows: Vec<Vec<(Area, String)>> = Vec::new();
    for item in found {
        let mid = item.0.y + item.0.h / 2;
        match rows.last_mut() {
            Some(row) if mid < row[0].0.y + row[0].0.h => row.push(item),
            _ => rows.push(vec![item]),
        }
    }
    for row in &mut rows {
        row.sort_by_key(|(b, _)| b.x);
    }
    columns(&rows).join("\n")
}

type Row = Vec<(Area, String)>;

/// A wide gap between two long stretches of a row: text columns, not the cells of a table.
fn gutter(row: &Row) -> Option<(u32, u32)> {
    let right = |b: &Area| b.x + b.w;
    row.windows(2).find_map(|pair| {
        let (a, b) = (pair[0].0, pair[1].0);
        let h = a.h.max(b.h);
        let left = right(&a).saturating_sub(row[0].0.x);
        let rest = right(&row[row.len() - 1].0).saturating_sub(b.x);
        let wide = b.x >= right(&a) + h * 3 / 2 && left >= h * 10 && rest >= h * 10;
        wide.then(|| (right(&a), b.x))
    })
}

/// Rows as lines of text; where one gap repeats in three rows or more, column by column.
fn columns(rows: &[Row]) -> Vec<String> {
    let line = |row: &Row| {
        let parts: Vec<&str> = row.iter().map(|(_, s)| s.trim()).collect();
        parts.join(" ")
    };
    let mut out = Vec::new();
    let mut i = 0;
    while i < rows.len() {
        let Some(mut gap) = gutter(&rows[i]) else {
            out.push(line(&rows[i]));
            i += 1;
            continue;
        };
        let (mut j, mut both) = (i + 1, 1);
        while j < rows.len() {
            match gutter(&rows[j]) {
                Some(next) if next.0 < gap.1 && gap.0 < next.1 => {
                    gap = (gap.0.max(next.0), gap.1.min(next.1));
                    both += 1;
                }
                _ if rows[j]
                    .iter()
                    .all(|(b, _)| b.x + b.w <= gap.1 || b.x >= gap.0) => {}
                _ => break,
            }
            j += 1;
        }
        if both < 3 {
            out.extend(rows[i..j].iter().map(line));
        } else {
            let mid = (gap.0 + gap.1) / 2;
            for first in [true, false] {
                let side: Vec<Row> = rows[i..j]
                    .iter()
                    .map(|row| {
                        row.iter()
                            .filter(|(b, _)| (b.x < mid) == first)
                            .cloned()
                            .collect::<Row>()
                    })
                    .filter(|row| !row.is_empty())
                    .collect();
                out.extend(columns(&side));
            }
        }
        i = j;
    }
    out
}

/// Recognized lines joined with `\n`, and every run of words with its place in the shot; empty
/// when there is no text. Blocks: call off the UI thread.
pub fn recognize(
    models: &Path,
    bgra: &[u8],
    width: u32,
    height: u32,
) -> Result<(String, Vec<Word>), String> {
    let (found, k) = read_all(models, bgra, width, height, &|| false)?;
    let words = found
        .iter()
        .map(|(b, text)| Word {
            text: text.trim().to_string(),
            at: [b.x, b.y, b.x + b.w, b.y + b.h].map(|v| v as f32 / k as f32),
        })
        .collect();
    Ok((lines(found), words))
}

/// Text and box `[x, y, w, h]` of every line, in the shot's own pixels. Blocks: call off the UI thread.
pub fn recognize_boxes(
    models: &Path,
    bgra: &[u8],
    width: u32,
    height: u32,
    stop: Stop,
) -> Result<Vec<(String, [u32; 4])>, String> {
    let (found, k) = read_all(models, bgra, width, height, stop)?;
    Ok(found
        .into_iter()
        .map(|(b, s)| {
            let (x, y) = (b.x / k, b.y / k);
            let w = (b.x + b.w).div_ceil(k) - x;
            let h = (b.y + b.h).div_ceil(k) - y;
            (s, [x, y, w, h])
        })
        .collect())
}

struct Reader {
    root: PathBuf,
    dict: Vec<String>,
    det: Session,
    rec: Session,
}

static READER: Keep<Reader> = Keep::new();

impl Reader {
    fn load(root: PathBuf) -> Result<Self, String> {
        let dict = std::fs::read_to_string(root.join(FILES[2].0)).map_err(err)?;
        Ok(Self {
            dict: dict.lines().map(str::to_string).collect(),
            det: session(&root.join(FILES[0].0))?,
            rec: session(&root.join(FILES[1].0))?,
            root,
        })
    }
}

fn read_all(
    models: &Path,
    bgra: &[u8],
    width: u32,
    height: u32,
    stop: Stop,
) -> Result<(Vec<(Area, String)>, u32), String> {
    if !installed(models) {
        return Err(t("Модель распознавания не установлена").into());
    }
    let root = models.join(FOLDER);
    go_on(stop)?;
    let k = scale(width, height, DET_LIMIT);
    let (big, w, h) = enlarge(bgra, width, height, k);
    READER.with(
        stop,
        || Reader::load(root.clone()),
        |r| {
            if r.root != root {
                *r = Reader::load(root.clone())?;
            }
            go_on(stop)?;
            let mut found = Vec::new();
            for b in detect(&mut r.det, &big, w, h)? {
                go_on(stop)?;
                let (text, score) = read_line(&mut r.rec, &r.dict, &big, w, b)?;
                if score >= LINE_THRESHOLD && !text.trim().is_empty() {
                    found.push((b, text));
                }
            }
            Ok((found, k))
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tall_picture_is_read_in_parts() {
        assert_eq!(strips(1200, 2000), [(0..2000, 0..2000)]);
        for (w, h) in [(1200, 2561), (1200, 12_000), (3000, 32_000)] {
            let all = strips(w, h);
            assert_eq!((all[0].1.start, all[all.len() - 1].1.end), (0, h));
            for pair in all.windows(2) {
                assert_eq!(pair[0].1.end, pair[1].1.start);
            }
            for (i, (part, own)) in all.iter().enumerate() {
                assert!(part.end - part.start <= w.max(DET_LIMIT) && own.start < own.end);
                assert!(i == 0 || own.start - part.start >= 80);
                assert!(part.end == h || part.end - own.end >= 80);
            }
        }
    }

    #[test]
    fn boxes_split_regions_and_drop_weak_ones() {
        let (w, h) = (40, 20);
        let mut map = vec![0.0; w * h];
        for y in 4..8 {
            for x in 4..16 {
                map[y * w + x] = 0.9;
            }
            for x in 24..36 {
                map[y * w + x] = 0.4;
            }
        }
        let found = boxes(&map, w, h);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].x < 4 && found[0].w > 12);
    }

    #[test]
    fn ctc_collapses_repeats_and_reads_the_space_class() {
        let dict = ["a".to_string(), "b".to_string()];
        let step = |c: usize| {
            let mut v = [0.0; 4];
            v[c] = 1.0;
            v
        };
        let logits: Vec<f32> = [1, 1, 0, 1, 3, 2].iter().flat_map(|&c| step(c)).collect();
        assert_eq!(decode(&logits, 4, &dict).0, "aa b");
    }

    #[test]
    fn lines_keep_reading_order() {
        let area = |x, y| Area { x, y, w: 50, h: 20 };
        let found = vec![
            (area(100, 2), "мир".to_string()),
            (area(0, 0), "привет".to_string()),
            (area(0, 40), "снизу".to_string()),
        ];
        assert_eq!(lines(found), "привет мир\nснизу");
    }

    #[test]
    fn columns_are_read_one_after_another_and_tables_by_rows() {
        let item = |x, y, w, s: &str| (Area { x, y, w, h: 20 }, s.to_string());
        let text: Vec<_> = (0..3)
            .flat_map(|i| [item(0, i * 30, 300, "l"), item(400, i * 30, 300, "r")])
            .collect();
        assert_eq!(lines(text), "l\nl\nl\nr\nr\nr");
        let table: Vec<_> = (0..3)
            .flat_map(|i| [item(0, i * 30, 60, "a"), item(400, i * 30, 60, "b")])
            .collect();
        assert_eq!(lines(table), "a b\na b\na b");
    }

    fn distance(a: &str, b: &str) -> usize {
        let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
        let mut row: Vec<usize> = (0..=b.len()).collect();
        for (i, ca) in a.iter().enumerate() {
            let mut prev = row[0];
            row[0] = i + 1;
            for (j, cb) in b.iter().enumerate() {
                let cur = row[j + 1];
                row[j + 1] = (prev + usize::from(ca != cb)).min(cur + 1).min(row[j] + 1);
                prev = cur;
            }
        }
        row[b.len()]
    }

    /// `SNAP_MODELS=<dir> cargo test --release -p snapling-translate long_shot_live -- --ignored`
    #[test]
    #[ignore]
    fn long_shot_live() {
        use snapling_core::annotate::{FontRef, Pixmap, Pt, text_path_in};
        use tiny_skia::{Color, FillRule, Paint, Transform};
        let models = std::path::PathBuf::from(std::env::var("SNAP_MODELS").expect("SNAP_MODELS"));
        let font = FontRef::try_from_slice(snapling_scene::FONT_REGULAR).unwrap();
        let (w, h) = (1200u32, 12_000u32);
        let mut pm = Pixmap::new(w, h).unwrap();
        pm.fill(Color::WHITE);
        let mut paint = Paint::default();
        paint.set_color_rgba8(20, 20, 20, 255);
        for i in 0..79 {
            let at = Pt {
                x: 40.0,
                y: 30.0 + i as f32 * 151.0,
            };
            let path = text_path_in(&font, &format!("mail{i}@example.com"), at, 14.0).unwrap();
            let id = Transform::identity();
            pm.fill_path(&path, &paint, FillRule::Winding, id, None);
        }
        let found = recognize_boxes(&models, pm.data(), w, h, &|| false).unwrap();
        let mails = snapling_core::private::find(&found).len();
        assert_eq!((found.len(), mails), (79, 79));
    }

    /// `SNAP_MODELS=<dir> cargo test --release -p snapling-translate paddle_quality -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn paddle_quality() {
        use snapling_core::annotate::{FontRef, Pixmap, Pt, text_path_in};
        use tiny_skia::{Color, FillRule, Paint, Transform};
        let models = std::path::PathBuf::from(std::env::var("SNAP_MODELS").expect("SNAP_MODELS"));
        let font = FontRef::try_from_slice(snapling_scene::FONT_REGULAR).unwrap();
        let texts = [
            "Настройки сохранены в папке пользователя",
            "Счёт на 2 400 рублей оплачен вчера в 14:30",
            "Съешь же ещё этих мягких французских булок",
            "The quick brown fox jumps over the lazy dog",
            "Invoice #2400 was paid on 12/03 at 14:30",
            "Settings are stored in the user folder",
            "Открой файл config.toml в папке Snapling",
        ];
        let themes = [
            ("light", [255u8, 255, 255], [30u8, 30, 30]),
            ("dark", [32, 34, 37], [220, 221, 222]),
            ("gray", [240, 240, 240], [120, 120, 120]),
        ];
        let (mut total, mut count) = (0.0, 0.0);
        for px in [10.0f32, 11.0, 12.0, 13.0, 14.0, 16.0, 20.0] {
            for (name, bg, fg) in themes {
                let mut line = 0.0;
                for text in texts {
                    let (w, h) = ((px * 34.0) as u32, (px * 2.4) as u32);
                    let mut pm = Pixmap::new(w, h).unwrap();
                    pm.fill(Color::from_rgba8(bg[0], bg[1], bg[2], 255));
                    let at = Pt { x: px, y: px * 0.6 };
                    let path = text_path_in(&font, text, at, px).unwrap();
                    let mut paint = Paint::default();
                    paint.set_color_rgba8(fg[0], fg[1], fg[2], 255);
                    let id = Transform::identity();
                    pm.fill_path(&path, &paint, FillRule::Winding, id, None);
                    let got = recognize(&models, pm.data(), w, h).unwrap();
                    if px == 14.0 && name == "light" {
                        println!("{got:?}");
                    }
                    let d = distance(got.0.trim(), text) as f32;
                    line += 1.0 - (d / text.chars().count() as f32).min(1.0);
                }
                println!("{px:>2} {name:<5} {:>6.1}%", line / 7.0 * 100.0);
                total += line;
                count += 7.0;
            }
        }
        println!("all {:>6.1}%", total / count * 100.0);
        let (w, h) = (1920u32, 1080u32);
        let mut pm = Pixmap::new(w, h).unwrap();
        pm.fill(Color::WHITE);
        let mut paint = Paint::default();
        paint.set_color_rgba8(20, 20, 20, 255);
        for row in 0..40 {
            let at = Pt {
                x: 20.0,
                y: row as f32 * 26.0,
            };
            let text = "Настройки сохранены в папке пользователя и ещё немного текста для строки";
            let path = text_path_in(&font, text, at, 14.0).unwrap();
            pm.fill_path(
                &path,
                &paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
        let t0 = std::time::Instant::now();
        let got = recognize(&models, pm.data(), w, h).unwrap();
        println!("1080p: {:?}, {} chars", t0.elapsed(), got.0.chars().count());
    }
}

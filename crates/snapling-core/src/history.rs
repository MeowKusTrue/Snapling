//! Capture history: one JSON object per line, append-only, local file.
//! Removing an entry later never deletes the image itself.

use crate::i18n::tf;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::Path;

/// The shot at `path` and what is kept beside it and has no use without it: all that exist.
pub fn files_of(path: &Path) -> Vec<String> {
    let mut all = vec![path.to_path_buf(), crate::project::path_for(path)];
    all.extend(crate::studio::side_files(path));
    all.iter()
        .filter(|p| p.is_file())
        .map(|p| p.to_string_lossy().into_owned())
        .collect()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// Local time, `YYYY-MM-DDTHH:MM:SS`.
    pub time: String,
    pub path: String,
    pub width: u32,
    pub height: u32,
    pub app: String,
    pub kind: String,
    /// Recognized text, searchable. Entries from OCR alone have an empty `path`.
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub fav: bool,
    #[serde(default)]
    pub tags: Vec<String>,
}

impl Entry {
    pub fn new(
        time: String,
        path: &str,
        size: (u32, u32),
        app: &str,
        kind: &str,
        text: &str,
    ) -> Self {
        Self {
            time,
            path: path.into(),
            width: size.0,
            height: size.1,
            app: app.into(),
            kind: kind.into(),
            text: text.into(),
            fav: false,
            tags: Vec::new(),
        }
    }

    /// The same shot, whatever was written on it since: another window may have added a tag.
    pub fn same(&self, other: &Self) -> bool {
        self.time == other.time && self.path == other.path && self.kind == other.kind
    }

    /// Adds a tag without spaces around it; one that is there in any case is not added twice.
    pub fn tag(&mut self, tag: &str) -> bool {
        let tag: String = tag
            .trim()
            .trim_start_matches('#')
            .chars()
            .take(32)
            .collect();
        let low = tag.to_lowercase();
        if tag.is_empty() || self.tags.iter().any(|x| x.to_lowercase() == low) {
            return false;
        }
        self.tags.push(tag);
        true
    }
}

const LOCK_TRIES: u32 = 400;
const LOCK_WAIT: std::time::Duration = std::time::Duration::from_millis(5);
/// A lock this old belongs to a process that died.
const LOCK_STALE: std::time::Duration = std::time::Duration::from_secs(5);

/// Runs `work` alone: the tray appends while the gallery rewrites the same file.
fn locked<T>(file: &Path, work: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let lock = file.with_extension("lock");
    for _ in 0..LOCK_TRIES {
        let taken = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock);
        match taken {
            Ok(_) => {
                let res = work();
                let _ = std::fs::remove_file(&lock);
                return res;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            Err(_) => {
                let age = std::fs::metadata(&lock)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.elapsed().ok());
                if age.is_some_and(|a| a > LOCK_STALE) {
                    let _ = std::fs::remove_file(&lock);
                }
                std::thread::sleep(LOCK_WAIT);
            }
        }
    }
    work()
}

pub fn time_string(t: crate::storage::Stamp) -> String {
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        t.year, t.month, t.day, t.hour, t.minute, t.second
    )
}

pub fn append(file: &Path, e: &Entry) -> Result<(), String> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|err| format!("{}: {err}", dir.display()))?;
    }
    let line = serde_json::to_string(e).map_err(|err| err.to_string())?;
    locked(file, || {
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(file)
            .map_err(|err| format!("{}: {err}", file.display()))?;
        writeln!(f, "{line}").map_err(|err| format!("{}: {err}", file.display()))
    })
}

/// All readable entries, oldest first; broken lines are skipped.
pub fn load(file: &Path) -> Vec<Entry> {
    read(file).unwrap_or_default()
}

/// An error, not an empty list, when the file is there but cannot be read: the answer is about to
/// be written over it.
fn read(file: &Path) -> Result<Vec<Entry>, String> {
    let bytes = match std::fs::read(file) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("{}: {e}", file.display())),
    };
    let lines = bytes.split(|b| *b == b'\n');
    Ok(lines
        .filter_map(|l| serde_json::from_slice(l).ok())
        .collect())
}

/// Drops the entry. The image file stays on disk.
pub fn remove(file: &Path, e: &Entry) -> Result<(), String> {
    locked(file, || {
        let mut entries = read(file)?;
        if let Some(i) = entries.iter().position(|x| x.same(e)) {
            entries.remove(i);
        }
        write_all(file, &entries)
    })
}

/// Changes the entry as it is in the file now.
pub fn change(file: &Path, e: &Entry, work: impl FnOnce(&mut Entry)) -> Result<(), String> {
    locked(file, || {
        let mut entries = read(file)?;
        if let Some(x) = entries.iter_mut().find(|x| x.same(e)) {
            work(x);
        }
        write_all(file, &entries)
    })
}

/// Drops entries older than `days`, but not the favourites; 0 keeps everything. Returns the dropped ones.
pub fn prune(file: &Path, now: &str, days: u32) -> Result<Vec<Entry>, String> {
    if days == 0 {
        return Ok(Vec::new());
    }
    locked(file, || {
        let (mut old, kept): (Vec<Entry>, Vec<Entry>) = read(file)?
            .into_iter()
            .partition(|e| !e.fav && days_ago(&e.time, now).is_some_and(|d| d > i64::from(days)));
        if !old.is_empty() {
            write_all(file, &kept)?;
        }
        // Saved again over itself: the file belongs to the entry that stays.
        old.retain(|e| e.path.is_empty() || !kept.iter().any(|k| k.path == e.path));
        Ok(old)
    })
}

fn write_all(file: &Path, entries: &[Entry]) -> Result<(), String> {
    let mut text = String::new();
    for x in entries {
        text += &serde_json::to_string(x).map_err(|err| err.to_string())?;
        text.push('\n');
    }
    let part = file.with_extension("jsonl.part");
    std::fs::File::create(&part)
        .and_then(|mut f| {
            std::io::Write::write_all(&mut f, text.as_bytes())?;
            f.sync_all()
        })
        .and_then(|()| std::fs::rename(&part, file))
        .map_err(|err| format!("{}: {err}", file.display()))
}

fn day(time: &str) -> Option<i64> {
    let (y, m, d): (i64, i64, i64) = (
        time.get(0..4)?.parse().ok()?,
        time.get(5..7)?.parse().ok()?,
        time.get(8..10)?.parse().ok()?,
    );
    let (y, m) = if m <= 2 { (y - 1, m + 12) } else { (y, m) };
    Some(365 * y + y / 4 - y / 100 + y / 400 + 153 * (m + 1) / 5 + d)
}

/// Whole days between two `time_string`s; `None` for a broken string.
pub fn days_ago(time: &str, now: &str) -> Option<i64> {
    Some(day(now)? - day(time)?)
}

/// «Сегодня, 14:21», «Вчера, 22:17» or «27.10».
pub fn when(time: &str, now: &str) -> String {
    let hm = time.get(11..16).unwrap_or("");
    match days_ago(time, now) {
        Some(0) => tf("Сегодня, {hm}", &[("hm", &hm)]),
        Some(1) => tf("Вчера, {hm}", &[("hm", &hm)]),
        _ => match (time.get(8..10), time.get(5..7)) {
            (Some(d), Some(m)) => format!("{d}.{m}"),
            _ => time.to_string(),
        },
    }
}

/// Case-insensitive search over the app, the file name, the tags and the recognized text.
/// `Some` holds the matching text line for the card (empty for other matches).
pub fn matches(e: &Entry, query: &str) -> Option<String> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Some(String::new());
    }
    if let Some(line) = e.text.lines().find(|l| l.to_lowercase().contains(&q)) {
        return Some(line.trim().chars().take(40).collect());
    }
    let tag = q.trim_start_matches('#');
    (e.tags.iter().any(|t| t.to_lowercase().contains(tag))
        || e.app.to_lowercase().contains(&q)
        || e.path.to_lowercase().contains(&q))
    .then(String::new)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn append_and_load_round_trip() {
        let f = std::env::temp_dir()
            .join(format!("snapling-history-{}", std::process::id()))
            .join("history.jsonl");
        let e = Entry {
            time: "2026-10-29T14:21:07".into(),
            path: r#"E:\Photos\a "b".png"#.into(),
            width: 10,
            height: 20,
            app: "Discord".into(),
            kind: "region".into(),
            text: String::new(),
            fav: false,
            tags: Vec::new(),
        };
        append(&f, &e).unwrap();
        std::fs::OpenOptions::new()
            .append(true)
            .open(&f)
            .unwrap()
            .write_all(b"{broken\n")
            .unwrap();
        append(&f, &e).unwrap();
        assert_eq!(load(&f), vec![e.clone(), e.clone()]);
        remove(&f, &e).unwrap();
        assert_eq!(load(&f), vec![e.clone()]);
        change(&f, &e, |x| x.text = "счёт".into()).unwrap();
        // Known only by the old look, still the same shot.
        change(&f, &e, |x| assert!(x.tag(" #Работа ") && !x.tag("работа"))).unwrap();
        let now = &load(&f)[0];
        assert_eq!((now.text.as_str(), now.tags.len()), ("счёт", 1));
        assert!(matches(now, "#раб").is_some() && matches(now, "игра").is_none());
        let _ = std::fs::remove_dir_all(f.parent().unwrap());
    }

    #[test]
    fn prune_drops_only_old_entries() {
        let f = std::env::temp_dir()
            .join(format!("snapling-prune-{}", std::process::id()))
            .join("history.jsonl");
        let at = |time: &str| Entry {
            time: time.into(),
            path: "p".into(),
            width: 1,
            height: 1,
            app: String::new(),
            kind: "region".into(),
            text: String::new(),
            fav: false,
            tags: Vec::new(),
        };
        let old = Entry {
            path: "old".into(),
            ..at("2026-01-01T10:00:00")
        };
        append(&f, &old).unwrap();
        // An older entry of a file that has a newer one: the file is not for the bin.
        append(&f, &at("2026-01-02T10:00:00")).unwrap();
        append(&f, &at("2026-10-29T10:00:00")).unwrap();
        append(&f, &at("not a date")).unwrap();
        let loved = Entry {
            fav: true,
            ..at("2025-01-01T10:00:00")
        };
        append(&f, &loved).unwrap();
        let now = "2026-10-30T10:00:00";
        assert!(prune(&f, now, 0).unwrap().is_empty());
        assert_eq!(prune(&f, now, 30).unwrap(), [old]);
        assert_eq!(load(&f).len(), 3, "a broken date and a favourite stay");
        let _ = std::fs::remove_dir_all(f.parent().unwrap());
    }

    #[test]
    fn writers_from_many_threads_lose_no_line() {
        let f = std::env::temp_dir()
            .join(format!("snapling-lock-{}", std::process::id()))
            .join("history.jsonl");
        let at = |n: u32| Entry::new(format!("t{n}"), "p", (1, 1), "", "region", "");
        let a = (0..20).map(|n| {
            let f = f.clone();
            std::thread::spawn(move || append(&f, &at(n)).unwrap())
        });
        for t in a.collect::<Vec<_>>() {
            t.join().unwrap();
        }
        remove(&f, &at(3)).unwrap();
        assert_eq!(load(&f).len(), 19);
        assert!(!f.with_extension("lock").exists());
        let _ = std::fs::remove_dir_all(f.parent().unwrap());
    }

    #[test]
    fn old_lines_without_text_load() {
        let l = r#"{"time":"t","path":"p","width":1,"height":2,"app":"a","kind":"k"}"#;
        assert_eq!(serde_json::from_str::<Entry>(l).unwrap().text, "");
    }

    #[test]
    fn when_counts_days_over_month_and_leap_day() {
        let now = "2024-03-01T09:00:00";
        assert_eq!(when("2024-03-01T08:05:00", now), "Сегодня, 08:05");
        assert_eq!(when("2024-02-29T22:17:00", now), "Вчера, 22:17");
        assert_eq!(when("2024-02-28T22:17:00", now), "28.02");
        assert_eq!(
            days_ago("2023-12-31T00:00:00", "2024-01-01T00:00:00"),
            Some(1)
        );
        assert_eq!(when("сломано", now), "сломано");
    }

    #[test]
    fn matches_finds_text_line_ignoring_case() {
        let e = Entry {
            time: String::new(),
            path: r"E:\a.png".into(),
            width: 1,
            height: 1,
            app: "Discord".into(),
            kind: "region".into(),
            text: "первая\nСчёт на 2 400".into(),
            fav: false,
            tags: Vec::new(),
        };
        assert_eq!(matches(&e, "счёт").as_deref(), Some("Счёт на 2 400"));
        assert_eq!(matches(&e, "disc").as_deref(), Some(""));
        assert_eq!(matches(&e, "нет"), None);
        assert_eq!(matches(&e, "  ").as_deref(), Some(""));
    }
}

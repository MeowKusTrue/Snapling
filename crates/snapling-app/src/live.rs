//! What the capture overlay reads in a finished selection: a QR code and, with live translation
//! on, its paragraphs one by one. Models are downloaded only after the button.

use crate::editor::{Placing, lookup_qr};
use snapling_core::i18n::{t, tf};
use snapling_scene::area::Seen;
use snapling_scene::live::{Act, Found, Lang, LangRow};
use snapling_scene::session::Lookup;
use snapling_translate::{Direction, LANGS, Progress, lang_name, paddle, route};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

type Tell<'a> = &'a dyn Fn(Found);
type Stop<'a> = snapling_translate::Stop<'a>;

/// A model that is not on this computer yet.
#[derive(Clone, Copy)]
enum Need {
    Reader,
    Pair(&'static Direction),
}

impl Need {
    fn key(self) -> String {
        match self {
            Self::Reader => paddle::FOLDER.into(),
            Self::Pair(d) => d.model(),
        }
    }

    fn mb(self) -> u32 {
        match self {
            Self::Reader => paddle::DOWNLOAD_MB,
            Self::Pair(d) => d.mb,
        }
    }
}

struct Job {
    key: String,
    progress: Progress,
    /// Set by its thread at the end.
    over: Mutex<Option<Result<(), String>>>,
}

/// On Windows a download goes on when the overlay closes, and the next one shows it.
static JOBS: Mutex<Vec<Arc<Job>>> = Mutex::new(Vec::new());
/// The one on screen.
static SHOWN: Mutex<Option<Arc<Job>>> = Mutex::new(None);

/// Ends the download on screen.
pub(crate) fn stop_fetch() {
    let shown = SHOWN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(job) = shown.as_ref() {
        job.progress.cancel();
    }
}

fn jobs<R>(work: impl FnOnce(&mut Vec<Arc<Job>>) -> R) -> R {
    work(
        &mut JOBS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    )
}

fn over(job: &Job) -> Option<Result<(), String>> {
    job.over
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

fn start(models: &Path, key: &str, needs: &[Need]) -> Arc<Job> {
    let job = Arc::new(Job {
        key: key.into(),
        progress: Progress::default(),
        over: Mutex::new(None),
    });
    jobs(|all| all.push(job.clone()));
    let (mine, models, needs) = (job.clone(), models.to_path_buf(), needs.to_vec());
    std::thread::spawn(move || {
        let via = (crate::text_hooks().get_proxy)();
        let got = needs.iter().try_for_each(|need| match need {
            Need::Reader => paddle::download(&models, &via, &mine.progress),
            Need::Pair(d) => snapling_translate::download(&models, d, &via, &mine.progress),
        });
        match &got {
            Ok(()) => tracing::info!("live translate: downloaded {}", mine.key),
            Err(e) => tracing::warn!("live translate: download {}: {e}", mine.key),
        }
        let mut over = mine
            .over
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *over = Some(got);
    });
    job
}

/// Has the models downloaded or follows the download; `false`: said why not.
fn obtain(models: &Path, needs: &[Need], act: Act, tell: Tell, stop: Stop) -> Result<bool, String> {
    let key = needs
        .iter()
        .map(|n| n.key())
        .collect::<Vec<_>>()
        .join(" + ");
    let missing = || {
        let what = match needs {
            [Need::Pair(d)] => tf(
                "Нужна модель: {a} → {b}",
                &[("a", &lang_name(d.from)), ("b", &lang_name(d.to))],
            ),
            [Need::Reader] => t("Нужна модель чтения текста").into(),
            _ => t("Нужны модели перевода").into(),
        };
        let mb = needs.iter().map(|n| n.mb()).sum();
        tell(Found::Missing { what, mb });
    };
    let running = || jobs(|all| all.iter().find(|j| j.key == key).cloned());
    // One that was cancelled still holds its file for a moment.
    while running().is_some_and(|j| j.progress.is_cancelled() && over(&j).is_none()) {
        if act != Act::Fetch {
            missing();
            return Ok(false);
        }
        wait(stop)?;
    }
    if act == Act::Fetch {
        jobs(|all| all.retain(|j| over(j).is_none()));
    }
    let job = match running() {
        Some(job) if !job.progress.is_cancelled() => job,
        _ if act == Act::Fetch => start(models, &key, needs),
        _ => {
            missing();
            return Ok(false);
        }
    };
    if let Ok(mut shown) = SHOWN.lock() {
        *shown = Some(job.clone());
    }
    loop {
        if job.progress.is_cancelled() && over(&job).is_none() {
            missing();
            return Ok(false);
        }
        if let Some(got) = over(&job) {
            jobs(|all| all.retain(|j| !Arc::ptr_eq(j, &job)));
            return match got {
                Ok(()) => Ok(true),
                Err(_) if job.progress.is_cancelled() => {
                    missing();
                    Ok(false)
                }
                Err(text) => {
                    tell(Found::Failed { text, fetch: true });
                    Ok(false)
                }
            };
        }
        tell(Found::Fetching {
            ratio: job.progress.ratio(),
            text: job.progress.text(),
        });
        wait(stop)?;
    }
}

fn wait(stop: Stop) -> Result<(), String> {
    if stop() {
        return Err("stopped".into());
    }
    std::thread::sleep(Duration::from_millis(150));
    Ok(())
}

fn lang(code: snapling_translate::Lang) -> Lang {
    Lang {
        code,
        name: lang_name(code),
    }
}

/// Languages a text in `from` can go to offline; with an empty code, all of them.
pub(crate) fn langs(from: &str) -> Vec<LangRow> {
    let models = crate::hooks().models;
    LANGS
        .iter()
        .map(|l| l.0)
        .filter(|&to| to != from)
        .filter_map(|to| {
            let from = match from {
                "" if to == "en" => "ru",
                "" => "en",
                from => from,
            };
            let way = route(from, to);
            let mb = way.iter().filter(|d| !d.installed(&models)).map(|d| d.mb);
            (!way.is_empty()).then(|| LangRow {
                lang: lang(to),
                mb: mb.sum(),
            })
        })
        .collect()
}

pub(crate) fn read(look: &Lookup, tell: Tell, stop: Stop) {
    tell(Found::Qr(lookup_qr(&look.bgra, look.width, look.height)));
    if !look.translate || stop() {
        return;
    }
    said(translate(look, None, tell, stop), tell, stop);
}

fn said(done: Result<(), String>, tell: Tell, stop: Stop) {
    if let Err(text) = done
        && !stop()
    {
        tracing::warn!("live translate: {text}");
        tell(Found::Failed { text, fetch: false });
    }
}

/// One more look at a place that is watched: silent while its text is the one in `seen`.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn follow(look: &Lookup, seen: &mut Seen, tell: Tell, stop: Stop) {
    said(translate(look, Some(seen), tell, stop), tell, stop);
}

/// Whether two reads show the same text in the same places; the reader slips on a moving picture.
fn same_text(a: &Seen, b: &Seen) -> bool {
    let near = |a: [u32; 4], b: [u32; 4]| a[0].abs_diff(b[0]) < 12 && a[1].abs_diff(b[1]) < 12;
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|((a, at), (b, bt))| near(*at, *bt) && same_line(a, b))
}

fn same_line(a: &str, b: &str) -> bool {
    let plain = |s: &str| -> Vec<char> {
        s.chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect()
    };
    let digits = |s: &[char]| {
        s.iter()
            .copied()
            .filter(|c| c.is_numeric())
            .collect::<Vec<_>>()
    };
    let (a, b) = (plain(a), plain(b));
    let long = a.len().max(b.len());
    let head = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let tail = a
        .iter()
        .rev()
        .zip(b.iter().rev())
        .take_while(|(x, y)| x == y);
    a == b || (digits(&a) == digits(&b) && (head + tail.count()) * 10 >= long * 9)
}

fn translate(look: &Lookup, seen: Option<&mut Seen>, tell: Tell, stop: Stop) -> Result<(), String> {
    let mut act = look.act;
    let models = crate::hooks().models;
    if !paddle::installed(&models) {
        if !obtain(&models, &[Need::Reader], act, tell, stop)? {
            return Ok(());
        }
        // The yes was for this one; the language model asks for itself.
        act = Act::Read;
    }
    let t0 = Instant::now();
    let (w, h) = (look.width, look.height);
    let found = paddle::recognize_boxes(&models, &look.bgra, w, h, stop)?;
    let read = t0.elapsed();
    if let Some(seen) = seen {
        let now: Seen = found
            .iter()
            .filter(|(s, _)| s.chars().any(char::is_alphabetic))
            .cloned()
            .collect();
        if !seen.is_empty() && same_text(seen, &now) {
            return Ok(());
        }
        *seen = now;
    }
    let mut placing = Placing::new(&look.bgra, w, h, found);
    let ways = snapling_translate::plan(&placing.texts, look.target);
    let Some((from, to)) = ways.iter().flatten().next().copied() else {
        tell(Found::Nothing);
        return Ok(());
    };
    if !look.force && !snapling_translate::foreign(&placing.texts, look.target) {
        tell(Found::Own { to: lang(to) });
        return Ok(());
    }
    let installed =
        |way: &[&Direction]| !way.is_empty() && way.iter().all(|d| d.installed(&models));
    let ready = |from, to| installed(&route(from, to));
    if !ways.iter().flatten().any(|&(from, to)| ready(from, to)) {
        let way = route(from, to);
        if way.is_empty() {
            return Err(tf(
                "Нет офлайн-перевода {a} → {b}",
                &[("a", &lang_name(from)), ("b", &lang_name(to))],
            ));
        }
        let needs: Vec<Need> = way
            .into_iter()
            .filter(|d| !d.installed(&models))
            .map(Need::Pair)
            .collect();
        if !obtain(&models, &needs, act, tell, stop)? {
            return Ok(());
        }
    }
    let shown = ways
        .iter()
        .flatten()
        .copied()
        .find(|&(from, to)| ready(from, to))
        .unwrap_or((from, to));
    tell(Found::Began {
        from: lang(shown.0),
        to: lang(shown.1),
        blocks: placing.texts.len(),
    });
    for (i, way) in ways.into_iter().enumerate() {
        let source = placing.texts[i].clone();
        let text = match way.filter(|&(from, to)| ready(from, to)) {
            Some((from, to)) => {
                snapling_translate::translate_one(&models, &source, from, to, stop)?
            }
            None => source.clone(),
        };
        let same = text.trim() == source;
        tell(Found::Block {
            patch: placing.put(i, &text),
            text: text.trim().into(),
            same,
        });
    }
    tracing::info!(
        "live translate: {} blocks, read in {} ms, all in {} ms",
        placing.texts.len(),
        read.as_millis(),
        t0.elapsed().as_millis()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::same_line;

    #[test]
    fn a_slip_of_the_reader_is_not_a_new_line() {
        let line = "The bridge is gone. We take the river.";
        assert!(same_line(line, "The bridge is gone, We take the river"));
        assert!(same_line(line, "The bridqe is gone. We take the river."));
        assert!(!same_line(line, "Stay close and keep the light low."));
        assert!(!same_line(
            "Wave 12 is coming, get ready now",
            "Wave 13 is coming, get ready now"
        ));
        assert!(!same_line("Yes", "No"));
    }
}

/// `SNAP_AREA=x,y,w,h cargo test -p snapling-app watch_live -- --ignored --nocapture`
#[cfg(all(test, windows))]
#[test]
#[ignore = "watches the real screen"]
fn watch_live() {
    use snapling_win::{live_area, overlay};
    let at: Vec<i32> = std::env::var("SNAP_AREA")
        .expect("SNAP_AREA")
        .split(',')
        .map(|v| v.parse().unwrap())
        .collect();
    let langs = |from: &str| langs(from);
    overlay::on_lookup(overlay::Reader {
        read,
        langs,
        copy: |_| false,
        stop_fetch,
    });
    overlay::set_translate(true, "ru");
    live_area::init(|look, seen, tell, stop| {
        let t0 = Instant::now();
        follow(
            look,
            seen,
            &|found| {
                println!("{found:?}");
                tell(found);
            },
            stop,
        );
        println!("look {} ms", t0.elapsed().as_millis());
    })
    .unwrap();
    live_area::start(snapling_core::selection::Rect {
        left: at[0],
        top: at[1],
        width: at[2],
        height: at[3],
    })
    .unwrap();
    use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, MSG, PM_REMOVE, PeekMessageW};
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(20) {
        let mut msg = MSG::default();
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            unsafe { DispatchMessageW(&msg) };
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    live_area::close();
}

//! Updates in the tray: finds a version, downloads it ahead when asked to, and walks the card in
//! the corner through the steps. `tick` runs on the tray thread, the network on threads of its own.

use crate::app_win::{models_dir, open_path, proxies, recording_busy, replay_running, run_update};
use crate::ui::{state_get_str, state_set_str};
use snapling_core::config::{Config, UpdateMode};
use snapling_core::i18n::{russian, t, tf};
use snapling_scene::{UpdateAsk, UpdateCard, UpdateStyle};
use snapling_translate::{Progress, Release};
use snapling_win::update_ui;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tracing::{info, warn};

/// The tray lives for days: it asks GitHub again after this many seconds, by the clock, so that
/// a computer that slept asks as soon as it wakes. GitHub allows 60 questions an hour.
const EVERY: u64 = 5 * 60;
/// A failed download is tried again after this long.
const RETRY: u64 = 30 * 60;
/// «Later» keeps quiet this long.
const LATER: u64 = 20 * 3600;
/// Nobody is at the computer.
const IDLE: Duration = Duration::from_secs(600);
/// Bullets on the card; the rest is on the page.
const NEWS: usize = 3;
/// State keys: the version to install on exit, and the one whose installer failed.
const AT_EXIT: &str = "update_at_exit";
const FAILED: &str = "update_failed";
const PAGES: &str = "https://github.com/MeowKusTrue/Snapling/releases/";

#[derive(Clone)]
enum Step {
    Found,
    Loading(Arc<Progress>),
    /// The installer and its SHA-256, checked again before it runs.
    Ready(PathBuf, String),
    /// Why, and when.
    Failed(String, u64),
}

struct Update {
    release: Release,
    step: Step,
    /// The user pressed something: the card follows the download.
    asked: bool,
    /// «Update» was pressed: installed as soon as it is here, without another question.
    go: bool,
    /// Cancelled by the user: not downloaded again without them.
    stopped: bool,
}

/// What the new version says about itself on its first start.
#[derive(Clone)]
struct News {
    tag: String,
    page: String,
    list: Vec<String>,
}

static UPDATE: Mutex<Option<Update>> = Mutex::new(None);

thread_local! {
    /// The card was closed at this step; it stays in the tray menu.
    static CLOSED: Cell<bool> = const { Cell::new(false) };
    /// Why a restart has to wait: shown until it passes.
    static WAIT: Cell<Option<&'static str>> = const { Cell::new(None) };
    /// A restart was put off: the card comes back when nothing is in the way.
    static WAITED: Cell<bool> = const { Cell::new(false) };
    /// When what a restart waited for was over: work may go on in a window for a while.
    static FREED: Cell<Option<Instant>> = const { Cell::new(None) };
    static ON_EXIT: Cell<bool> = const { Cell::new(false) };
    /// The version the flags above speak of, and whether it was ready then.
    static SEEN: RefCell<(String, bool)> = const { RefCell::new((String::new(), false)) };
    static UPDATED: RefCell<Option<News>> = const { RefCell::new(None) };
}

fn lock() -> MutexGuard<'static, Option<Update>> {
    UPDATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn number(tag: &str) -> &str {
    tag.trim_start_matches('v')
}

/// This version; debug builds take `SNAP_VERSION`, to see the card with a real release.
fn current() -> String {
    if cfg!(debug_assertions)
        && let Ok(v) = std::env::var("SNAP_VERSION")
    {
        return v;
    }
    snapling_core::VERSION.to_string()
}

fn mb(v: f64) -> String {
    let s = format!("{v:.1}");
    if russian() { s.replace('.', ",") } else { s }
}

fn update_dir() -> PathBuf {
    models_dir().join("update")
}

/// Each version in a folder of its own: two downloads never meet in one file.
fn version_dir(tag: &str) -> PathBuf {
    let name: String = tag
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '.')
        .collect();
    update_dir().join(format!("v-{name}"))
}

fn news_file() -> PathBuf {
    crate::app_dir("LOCALAPPDATA").join("updated.json")
}

pub fn portable() -> bool {
    std::env::current_exe().is_ok_and(|e| crate::portable_dir(&e).is_some())
}

/// Reads what the last update left and starts looking for the next one.
pub fn start() {
    if let Ok(text) = std::fs::read_to_string(news_file()) {
        let _ = std::fs::remove_file(news_file());
        let _ = std::fs::remove_dir_all(update_dir());
        let news = read_news(&text);
        if let Some(n) = news.as_ref().filter(|n| number(&n.tag) != current()) {
            warn!("update: {} did not get installed", n.tag);
            state_set_str(FAILED, &n.tag);
            snapling_win::warn(&tf(
                "Версия {v} не установилась, работает прежняя.\nПопробуй ещё раз в настройках: раздел обновлений.",
                &[("v", &number(&n.tag))],
            ));
        }
        UPDATED.set(news.filter(|n| number(&n.tag) == current()));
    }
    // It installs nothing: its card must not be taken for the one of the real program.
    if cfg!(debug_assertions) && std::env::var_os("SNAP_VERSION").is_none() {
        return;
    }
    std::thread::spawn(|| {
        let mut next = 0;
        loop {
            // An unreadable config allows nothing.
            if due(now(), next)
                && let Ok(cfg) = Config::load_or_create(&crate::ui::config_path())
                && cfg.ui.check_updates
            {
                if let Err(e) = find(cfg.ui.update_mode) {
                    warn!("update check: {e}");
                }
                next = now() + EVERY;
            }
            std::thread::sleep(Duration::from_secs(30));
        }
    });
}

/// A clock set back must not put the next look off for long.
fn due(now: u64, next: u64) -> bool {
    now >= next || next - now > EVERY
}

fn read_news(text: &str) -> Option<News> {
    let json: serde_json::Value = serde_json::from_str(text).ok()?;
    Some(News {
        tag: json["tag"].as_str()?.to_string(),
        page: json["page"].as_str()?.to_string(),
        list: json["news"]
            .as_array()?
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
    })
}

fn find(mode: UpdateMode) -> Result<(), String> {
    let Some(release) = snapling_translate::latest_release_with_proxy(&proxies())? else {
        return Ok(());
    };
    let release = if portable() {
        release.for_portable()
    } else {
        release
    };
    if !snapling_translate::is_newer(&release.tag, &current()) {
        let _ = std::fs::remove_dir_all(update_dir());
        return Ok(());
    }
    let skipped = state_get_str("update_skip").is_some_and(|tag| tag == release.tag);
    if skipped && !snapling_translate::is_important(&release.notes) {
        return Ok(());
    }
    let promised = state_get_str(AT_EXIT).is_some_and(|tag| tag == release.tag);
    let ahead = (mode != UpdateMode::Notify || promised) && release.setup.is_some();
    let mut slot = lock();
    let known = slot.as_ref().is_some_and(|u| {
        let start = ahead && !u.stopped;
        u.release.tag == release.tag
            && match u.step {
                Step::Found => !start,
                Step::Failed(_, at) => now().abs_diff(at) < RETRY,
                _ => true,
            }
    });
    if known {
        return Ok(());
    }
    info!("update: {} is out", release.tag);
    let old = slot.take();
    if let Some(Step::Loading(p)) = old.as_ref().map(|u| &u.step) {
        p.cancel();
    }
    let old = old.filter(|u| u.release.tag == release.tag);
    let asked = old.as_ref().is_some_and(|u| u.asked);
    let stopped = old.as_ref().is_some_and(|u| u.stopped);
    let again = asked && old.is_some_and(|u| matches!(u.step, Step::Failed(..)));
    *slot = Some(Update {
        release,
        step: Step::Found,
        asked,
        go: false,
        stopped,
    });
    drop(slot);
    if again || ahead && !stopped {
        download();
    }
    Ok(())
}

/// Downloads the found version on a thread; the step follows.
fn download() {
    let mut slot = lock();
    let Some(u) = slot.as_mut() else { return };
    let Some(setup) = u.release.setup.clone() else {
        return;
    };
    if matches!(u.step, Step::Loading(_) | Step::Ready(..)) {
        return;
    }
    let progress = Arc::<Progress>::default();
    u.step = Step::Loading(progress.clone());
    u.stopped = false;
    let tag = u.release.tag.clone();
    drop(slot);
    std::thread::spawn(move || {
        let got = snapling_translate::download_setup_with_proxy(
            &setup,
            &version_dir(&tag),
            &progress,
            &proxies(),
        )
        .and_then(|path| Ok((snapling_translate::file_sha256(&path)?, path)));
        let mut slot = lock();
        let Some(u) = slot.as_mut().filter(|u| u.release.tag == tag) else {
            return;
        };
        u.step = match got {
            Ok((sum, path)) => {
                info!("update: {tag} downloaded");
                Step::Ready(path, sum)
            }
            // The user stopped it: back to the news, on the menu only.
            Err(_) if progress.is_cancelled() => Step::Found,
            Err(e) => {
                warn!("update download: {e}");
                // Half an hour later the user is busy with something else.
                u.go = false;
                Step::Failed(e, now())
            }
        };
    });
}

/// Row of the tray menu and its button, while there is something to update to.
pub fn menu_line() -> Option<(String, String)> {
    if ON_EXIT.get() {
        return None;
    }
    // No card goes over a recording: the answer is here.
    if let Some(why) = WAIT.get() {
        let text = format!("{}. {why}", t("Обновлю позже"));
        return Some((text, t("Открыть").to_string()));
    }
    let slot = lock();
    let u = slot.as_ref()?;
    let v = number(&u.release.tag);
    Some(match &u.step {
        Step::Found => (
            tf("Вышла версия {v}", &[("v", &v)]),
            t("Обновить").to_string(),
        ),
        Step::Loading(p) => (
            tf(
                "Скачиваю {v}: {p} %",
                &[("v", &v), ("p", &percent(p.ratio()))],
            ),
            t("Открыть").to_string(),
        ),
        Step::Ready(..) => (
            tf("Версия {v} готова", &[("v", &v)]),
            t("Обновить").to_string(),
        ),
        Step::Failed(..) => (
            tf("Версия {v} не скачалась", &[("v", &v)]),
            t("Повторить").to_string(),
        ),
    })
}

fn percent(part: Option<f32>) -> u32 {
    (part.unwrap_or(0.0) * 100.0) as u32
}

/// The row of the tray menu was pressed.
pub fn open_card() {
    CLOSED.set(false);
    state_set_str("update_later", "0");
    set_asked(true);
    let fetch = lock().as_mut().is_some_and(|u| {
        // On a download the row only opens the card.
        u.go |= !matches!(u.step, Step::Loading(_));
        matches!(u.step, Step::Found | Step::Failed(..))
    });
    if fetch {
        download();
    }
}

fn set_asked(on: bool) {
    if let Some(u) = lock().as_mut() {
        u.asked = on;
        u.go &= on;
    }
}

/// Another version, or this one got ready: what was said about the old state is over.
fn forget_old() {
    let now = lock()
        .as_ref()
        .map(|u| (u.release.tag.clone(), matches!(u.step, Step::Ready(..))));
    let Some(now) = now else { return };
    let old = SEEN.replace(now.clone());
    if old.0 != now.0 {
        WAIT.set(None);
        WAITED.set(false);
        FREED.set(None);
        ON_EXIT.set(false);
    }
    // «On exit» was pressed, but Windows went down without one: it goes in now.
    if now.1
        && !ON_EXIT.get()
        && !snapling_win::window_open()
        && state_get_str(AT_EXIT).is_some_and(|tag| tag == now.0)
    {
        state_set_str(AT_EXIT, "");
        if let Some(u) = lock().as_mut() {
            u.go = true;
        }
    }
    if old.0 != now.0 || now.1 && !old.1 {
        CLOSED.set(false);
    }
}

/// «Later» was pressed and its time is not over.
fn later() -> bool {
    state_get_str("update_later")
        .and_then(|s| s.parse::<u64>().ok())
        .is_some_and(|until| now() < until)
}

/// Something was pressed on the card: `tick` answers now, not on the next timer.
pub fn pressed() -> bool {
    update_ui::is_asked()
}

/// Handles the buttons and keeps the card in step; every tick of the tray thread.
pub fn tick(cfg: &Config) {
    crate::ui::set_busy(
        recording_busy() || crate::app_win::holds_shots() || snapling_win::overlay::is_open(),
    );
    forget_old();
    if let Some(ask) = update_ui::asked() {
        answer(ask);
    }
    let card = card(cfg.ui.update_mode);
    // Asked for already: no second question. Work in progress is waited for.
    let go = lock()
        .as_ref()
        .filter(|u| u.go && matches!(u.step, Step::Ready(..)))
        .map(|u| number(&u.release.tag).to_string());
    let quiet = (card.is_some() || go.is_some())
        && (recording_busy()
            || snapling_win::toast::is_open()
            || snapling_win::overlay::is_open()
            || snapling_win::do_not_disturb()
            || snapling_win::game_in_front());
    if let Some(v) = go
        && !WAITED.get()
    {
        match busy() {
            Some(why) => {
                WAIT.set(Some(why));
                WAITED.set(true);
            }
            None if !quiet && settled() => {
                update_ui::show(installing_card(&v));
                return install(true);
            }
            None => {}
        }
    }
    match card {
        Some(card) if !quiet => update_ui::show(card),
        _ => update_ui::close(),
    }
    if cfg.ui.update_mode == UpdateMode::Auto
        && lock().as_ref().is_some_and(|u| {
            // One that did not go in once would only go round and round.
            let failed = state_get_str(FAILED).is_some_and(|tag| tag == u.release.tag);
            !u.asked && !failed && matches!(u.step, Step::Ready(..))
        })
        && snapling_win::idle_for() > IDLE
        && !replay_running()
        && !later()
        && !snapling_win::overlay::is_open()
        && !snapling_win::pin::any()
        && !snapling_win::game_in_front()
        && busy().is_none()
        && !snapling_win::do_not_disturb()
        && !snapling_win::window_open()
    {
        install(true);
    }
}

/// What a restart waited for has been over for a moment, and nothing was opened after it.
fn settled() -> bool {
    FREED
        .get()
        .is_none_or(|at| at.elapsed() > Duration::from_secs(5) && !snapling_win::window_open())
}

fn busy() -> Option<&'static str> {
    if recording_busy() {
        Some(t("Сейчас идёт запись"))
    } else if snapling_win::Busy::any() {
        Some(t("Есть несохранённая работа или идёт экспорт"))
    } else if snapling_win::pin::any() {
        Some(t("На экране есть закреплённые снимки"))
    } else {
        None
    }
}

fn answer(ask: UpdateAsk) {
    if let Some(news) = UPDATED.take() {
        if ask == UpdateAsk::Page {
            open_page(&news.page);
        }
        return;
    }
    if WAIT.take().is_some() {
        // Offered again once nothing is in the way.
        return CLOSED.set(true);
    }
    let Some((tag, page)) = lock()
        .as_ref()
        .map(|u| (u.release.tag.clone(), u.release.page.clone()))
    else {
        return;
    };
    match ask {
        UpdateAsk::Get | UpdateAsk::Retry => {
            set_asked(true);
            if let Some(u) = lock().as_mut() {
                u.go = true;
            }
            download();
        }
        UpdateAsk::Later => {
            set_asked(false);
            state_set_str("update_later", &(now() + LATER).to_string());
        }
        UpdateAsk::Skip => {
            state_set_str("update_skip", &tag);
            *lock() = None;
            let _ = std::fs::remove_dir_all(update_dir());
        }
        UpdateAsk::Cancel => {
            if let Some(u) = lock().as_mut() {
                (u.asked, u.go, u.stopped) = (false, false, true);
                if let Step::Loading(p) = &u.step {
                    p.cancel();
                }
            }
            CLOSED.set(true);
        }
        UpdateAsk::Restart => match busy() {
            Some(why) => {
                WAIT.set(Some(why));
                WAITED.set(true);
                if let Some(u) = lock().as_mut() {
                    u.go = true;
                }
            }
            None => {
                update_ui::show(installing_card(number(&tag)));
                install(true);
            }
        },
        UpdateAsk::OnExit => {
            ON_EXIT.set(true);
            state_set_str(AT_EXIT, &tag);
        }
        UpdateAsk::Page => open_page(&page),
        UpdateAsk::Close => {
            set_asked(false);
            CLOSED.set(true);
        }
    }
}

fn open_page(page: &str) {
    if page.starts_with(PAGES) {
        open_path(Path::new(page));
    }
}

/// The tray is closing: installs what waited for it.
pub fn on_exit() {
    // Shots pinned from the tray go with it anyway.
    if ON_EXIT.get() && !recording_busy() && !snapling_win::Busy::any() {
        state_set_str(AT_EXIT, "");
        install(false);
    }
}

/// For the next start: what went in, or what did not.
pub fn leave_news(release: &Release) {
    let news = serde_json::json!({
        "tag": release.tag,
        "page": release.page,
        "news": snapling_translate::release_notes(&release.notes, russian()),
    });
    let _ = std::fs::write(news_file(), news.to_string());
}

pub fn drop_news() {
    let _ = std::fs::remove_file(news_file());
}

/// Runs the installer and leaves; comes back only when that failed.
fn install(relaunch: bool) {
    let (release, path, sum) = match lock().as_ref() {
        Some(Update {
            release,
            step: Step::Ready(path, sum),
            ..
        }) => (release.clone(), path.clone(), sum.clone()),
        _ => return,
    };
    if cfg!(debug_assertions) {
        // As long as the real installer takes to start.
        std::thread::sleep(Duration::from_secs(1));
        set_asked(false);
        return info!("update: a debug build installs nothing");
    }
    let same = snapling_translate::file_sha256(&path).is_ok_and(|now| now == sum);
    let done = if same {
        leave_news(&release);
        run_update(&path, relaunch)
    } else {
        Err(t("Файл обновления изменился на диске, скачаю его заново").to_string())
    };
    if let Err(e) = done {
        warn!("update: {e}");
        drop_news();
        if let Some(u) = lock().as_mut() {
            u.step = Step::Failed(e, now());
            u.asked = true;
            u.go = false;
        }
    }
}

fn plain(ask: UpdateAsk, label: &str) -> (UpdateAsk, String, UpdateStyle) {
    (ask, label.to_string(), UpdateStyle::Plain)
}

fn primary(ask: UpdateAsk, label: &str) -> (UpdateAsk, String, UpdateStyle) {
    (ask, label.to_string(), UpdateStyle::Primary)
}

/// A card with the list of news and the link to the rest.
fn with_news(list: &[String]) -> UpdateCard {
    let rest = list.len().saturating_sub(NEWS);
    UpdateCard {
        news: list.iter().take(NEWS).cloned().collect(),
        more: match (rest, list.is_empty()) {
            (_, true) => t("Что нового").to_string(),
            (0, _) => String::new(),
            _ => tf("Ещё изменений: {n}", &[("n", &rest)]),
        },
        ..UpdateCard::default()
    }
}

/// The card this moment asks for; `None`: nothing to say.
fn card(mode: UpdateMode) -> Option<UpdateCard> {
    if let Some(card) = UPDATED.with_borrow(|n| n.as_ref().map(updated_card)) {
        return Some(card);
    }
    if WAITED.get() && busy().is_none() {
        WAITED.set(false);
        FREED.set(Some(Instant::now()));
        WAIT.set(None);
        CLOSED.set(false);
    }
    let slot = lock();
    let u = slot.as_ref()?;
    let v = number(&u.release.tag);
    if let Some(why) = WAIT.get() {
        return Some(UpdateCard {
            title: t("Обновлю позже").into(),
            sub: why.into(),
            text: tf(
                "Версия {v} уже скачана. Обновлюсь, как только закончите.",
                &[("v", &v)],
            ),
            buttons: vec![plain(UpdateAsk::Close, t("Понятно"))],
            ..UpdateCard::default()
        });
    }
    if CLOSED.get() || ON_EXIT.get() || later() {
        return None;
    }
    let important = snapling_translate::is_important(&u.release.notes);
    let mut card = with_news(&snapling_translate::release_notes(
        &u.release.notes,
        russian(),
    ));
    let yours = tf("У вас {0}", &[("0", &current())]);
    match &u.step {
        Step::Found => {
            let setup = u.release.setup.is_some();
            // On its way without a question.
            if setup && mode != UpdateMode::Notify && !u.asked {
                return None;
            }
            card.title = if important {
                tf("Важное исправление {v}", &[("v", &v)])
            } else {
                tf("Вышла версия {v}", &[("v", &v)])
            };
            card.sub = if setup && u.release.setup_size > 0 {
                let size = mb(u.release.setup_size as f64 / 1_048_576.0);
                format!("{yours}, {}", tf("загрузка {0} МБ", &[("0", &size)]))
            } else {
                yours
            };
            card.buttons = vec![
                if setup {
                    primary(UpdateAsk::Get, t("Обновить"))
                } else {
                    primary(UpdateAsk::Page, t("Скачать"))
                },
                plain(UpdateAsk::Later, t("Позже")),
            ];
            if !important {
                let skip = t("Пропустить").to_string();
                card.buttons
                    .push((UpdateAsk::Skip, skip, UpdateStyle::Quiet));
            }
        }
        Step::Loading(p) if u.asked => {
            card.title = tf("Скачиваю {v}", &[("v", &v)]);
            card.sub = if u.go {
                t("Обновлюсь и откроюсь сам")
            } else {
                t("Можно продолжать работу")
            }
            .into();
            let got = p.megabytes().map_or_else(
                || t("Скачиваю…").to_string(),
                |(done, all)| tf("{0} из {1} МБ", &[("0", &mb(done)), ("1", &mb(all))]),
            );
            let part = p.ratio();
            card.bar = Some((part.unwrap_or(0.0), got, format!("{} %", percent(part))));
            card.buttons = vec![plain(UpdateAsk::Cancel, t("Отменить"))];
        }
        Step::Ready(..)
            if u.asked
                || mode != UpdateMode::Auto
                || state_get_str(FAILED).is_some_and(|tag| tag == u.release.tag) =>
        {
            card.title = tf("Версия {v} готова", &[("v", &v)]);
            card.sub = t("Перезапуск займёт около 10 секунд").into();
            card.buttons = vec![
                primary(UpdateAsk::Restart, t("Обновить")),
                plain(UpdateAsk::OnExit, t("При выходе")),
            ];
            let (ask, label) = if u.asked || important {
                (UpdateAsk::Later, t("Позже"))
            } else {
                (UpdateAsk::Skip, t("Пропустить"))
            };
            card.buttons
                .push((ask, label.to_string(), UpdateStyle::Quiet));
        }
        Step::Failed(e, _) if u.asked => {
            return Some(UpdateCard {
                title: tf("Версия {v} не установлена", &[("v", &v)]),
                sub: t("Попробую ещё раз через полчаса").into(),
                text: e.clone(),
                buttons: vec![
                    primary(UpdateAsk::Retry, t("Повторить")),
                    plain(UpdateAsk::Page, t("Страница выпуска")),
                ],
                ..UpdateCard::default()
            });
        }
        _ => return None,
    }
    Some(card)
}

/// Stays on screen until the installer has started and this process leaves.
fn installing_card(v: &str) -> UpdateCard {
    UpdateCard {
        title: tf("Устанавливаю {v}", &[("v", &v)]),
        sub: t("Snapling сейчас откроется снова").into(),
        ..UpdateCard::default()
    }
}

fn updated_card(news: &News) -> UpdateCard {
    UpdateCard {
        title: tf("Snapling обновлён до {v}", &[("v", &number(&news.tag))]),
        sub: t("Настройки и снимки на месте").into(),
        buttons: vec![
            primary(UpdateAsk::Page, t("Что нового")),
            plain(UpdateAsk::Close, t("Закрыть")),
        ],
        // The button leads to the rest.
        more: String::new(),
        ..with_news(&news.list)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looks_again_by_the_clock() {
        assert!(due(1000, 0) && due(1000, 1000));
        assert!(!due(1000, 1000 + EVERY));
        // Slept through it, and the clock was set a day back.
        assert!(due(90_000, 1000 + EVERY) && due(1000, 87_400 + EVERY));
    }
}

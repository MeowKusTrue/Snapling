//! Offline ru↔en translation: OPUS-MT (Helsinki-NLP, CC-BY-4.0) exported to ONNX by Xenova,
//! run with ONNX Runtime. Greedy decoding without a KV cache: fine for OCR-sized texts.

mod keep;
mod models;
pub mod music;
pub mod paddle;
pub mod speech;
pub mod upload;

pub use models::{DIRECTIONS, Direction};

use ort::session::Session;
use ort::value::Tensor;
use snapling_core::config::Online;
use snapling_core::i18n::{n, t, tf};
use std::path::{Path, PathBuf};
use tokenizers::Tokenizer;

pub type Lang = &'static str;

/// Language code and name. Offline pairs are in [`DIRECTIONS`]; the rest needs an online service.
pub const LANGS: [(Lang, &str); 14] = [
    ("en", n("Английский")),
    ("ru", n("Русский")),
    ("de", n("Немецкий")),
    ("fr", n("Французский")),
    ("es", n("Испанский")),
    ("it", n("Итальянский")),
    ("pt", n("Португальский")),
    ("uk", n("Украинский")),
    ("pl", n("Польский")),
    ("nl", n("Нидерландский")),
    ("tr", n("Турецкий")),
    ("zh", n("Китайский")),
    ("ja", n("Японский")),
    ("ko", n("Корейский")),
];

pub fn lang_name(code: &str) -> &'static str {
    LANGS.iter().find(|l| l.0 == code).map_or("", |l| t(l.1))
}

/// The code as one of [`LANGS`]; an unknown one is Russian.
pub fn lang_code(code: &str) -> Lang {
    LANGS.iter().find(|l| l.0 == code).map_or("ru", |l| l.0)
}

/// Language by its alphabet. Latin scripts look alike, so they all read as English.
pub fn detect(text: &str) -> Lang {
    let (mut cyr, mut uk, mut lat, mut han, mut kana, mut hangul) = (0, 0, 0, 0, 0, 0);
    let (mut i, mut ru) = (0, false);
    for c in text.chars() {
        match c {
            'і' | 'І' => {
                cyr += 1;
                i += 1;
            }
            'ї' | 'є' | 'ґ' | 'Ї' | 'Є' | 'Ґ' => {
                cyr += 1;
                uk += 1;
            }
            'ы' | 'э' | 'ъ' | 'ё' | 'Ы' | 'Э' | 'Ъ' | 'Ё' => {
                cyr += 1;
                ru = true;
            }
            '\u{400}'..='\u{4FF}' => cyr += 1,
            'a'..='z' | 'A'..='Z' => lat += 1,
            '\u{3040}'..='\u{30FF}' => kana += 1,
            '\u{AC00}'..='\u{D7A3}' => hangul += 1,
            '\u{4E00}'..='\u{9FFF}' => han += 1,
            _ => {}
        }
    }
    // One «і» in a longer text is a typo or an OCR slip, not Ukrainian.
    if !ru && (i >= 2 || cyr < 12) {
        uk += i;
    }
    let top = [cyr, lat, han + kana, hangul]
        .into_iter()
        .max()
        .unwrap_or(0);
    match top {
        0 => "en",
        _ if hangul == top => "ko",
        _ if han + kana == top && kana > 0 => "ja",
        _ if han + kana == top => "zh",
        _ if cyr == top && uk > 0 => "uk",
        _ if cyr == top => "ru",
        _ => "en",
    }
}

/// Where a text in `from` goes: the wanted language, or English when it is already in it.
pub fn target_for(from: Lang, wanted: &str) -> Lang {
    let wanted = LANGS.iter().find(|l| l.0 == wanted).map_or("ru", |l| l.0);
    match (from == wanted, from) {
        (true, "en") => "ru",
        (true, _) => "en",
        _ => wanted,
    }
}

pub fn direction(from: &str, to: &str) -> Option<&'static Direction> {
    DIRECTIONS.iter().find(|d| d.from == from && d.to == to)
}

/// Models a pair needs: a direct one, or two through English. Empty: no offline way.
pub fn route(from: &str, to: &str) -> Vec<&'static Direction> {
    if let Some(d) = direction(from, to) {
        return vec![d];
    }
    match (direction(from, "en"), direction("en", to)) {
        (Some(a), Some(b)) => vec![a, b],
        _ => Vec::new(),
    }
}

/// Not to be translated: a link, an address, a path, a version or a date in digits.
fn literal(word: &str) -> bool {
    let w = word.trim_matches(|c| "()[]<>{}\"'«»,;.".contains(c));
    w.contains("://")
        || w.starts_with("www.")
        || w.split_once('@')
            .is_some_and(|(a, b)| !a.is_empty() && b.contains('.'))
        || w.contains('\\')
        || ["/", "~/", "./"]
            .iter()
            .any(|p| w.len() > p.len() && w.starts_with(p))
        || w.matches('/').count() >= 2
        || w.get(1..3) == Some(":/")
        || w.matches('.').count() >= 2
            && w.trim_start_matches(['v', 'V'])
                .bytes()
                .all(|b| b.is_ascii_digit() || b == b'.')
}

/// Runs of words, the literal ones apart from the rest.
fn pieces(text: &str) -> Vec<(bool, String)> {
    let mut out: Vec<(bool, String)> = Vec::new();
    for word in text.split_whitespace() {
        let kept = literal(word);
        match out.last_mut() {
            Some((k, run)) if *k == kept => {
                run.push(' ');
                run.push_str(word);
            }
            _ => out.push((kept, word.to_string())),
        }
    }
    out
}

/// Language of the words to translate; `None`: there are none.
fn line_lang(text: &str) -> Option<Lang> {
    let words: Vec<String> = pieces(text)
        .into_iter()
        .filter_map(|(kept, s)| (!kept).then_some(s))
        .collect();
    let words = words.join(" ");
    words
        .chars()
        .any(char::is_alphabetic)
        .then(|| detect(&words))
}

/// Which paragraphs to translate and into what; `None`: there is nothing to translate. Those already in the wanted language stay,
/// unless all of them are.
pub fn plan(lines: &[String], target: &str) -> Vec<Option<(Lang, Lang)>> {
    let wanted = LANGS.iter().find(|l| l.0 == target).map_or("ru", |l| l.0);
    let langs: Vec<Option<Lang>> = lines.iter().map(|l| line_lang(l)).collect();
    let foreign = langs.iter().flatten().any(|&l| l != wanted);
    langs
        .into_iter()
        .map(|from| {
            from.filter(|&f| !(foreign && f == wanted))
                .map(|f| (f, target_for(f, wanted)))
        })
        .collect()
}

/// Asked during long work; `true`: nobody needs the result any more, the work ends with an error.
pub type Stop<'a> = &'a dyn Fn() -> bool;

pub(crate) fn go_on(stop: Stop) -> Result<(), String> {
    if stop() {
        Err("stopped".into())
    } else {
        Ok(())
    }
}

/// Loaded models and paragraphs already translated, by the pair and the text. In memory only.
struct Translator {
    models: Vec<(PathBuf, Model)>,
    known: std::collections::HashMap<(Lang, Lang, String), String>,
}

static TRANSLATOR: keep::Keep<Translator> = keep::Keep::new();
const KNOWN: usize = 1000;

/// Some text is not in the wanted language yet: live translation leaves the rest alone.
pub fn foreign(lines: &[String], target: &str) -> bool {
    let wanted = LANGS.iter().find(|l| l.0 == target).map_or("ru", |l| l.0);
    lines
        .iter()
        .filter_map(|l| line_lang(l))
        .any(|l| l != wanted)
}

/// Each paragraph translated on its own with the offline models, so it can go back where it
/// was; one that needs no translation comes back as it is.
/// `target`: the wanted language from the settings. Blocks: call off the UI thread.
pub fn translate_lines(
    models: &Path,
    lines: &[String],
    target: &str,
    stop: Stop,
) -> Result<Vec<String>, String> {
    let mut out = lines.to_vec();
    let (mut done, mut failed) = (0, None);
    for (text, way) in out.iter_mut().zip(plan(lines, target)) {
        let Some((from, to)) = way else {
            continue;
        };
        let path = route(from, to);
        if path.is_empty() {
            failed.get_or_insert_with(|| {
                tf(
                    "Нет офлайн-перевода {a} → {b}",
                    &[("a", &lang_name(from)), ("b", &lang_name(to))],
                )
            });
            continue;
        }
        if path.iter().any(|d| !d.installed(models)) {
            failed = Some(t("Скачай модель перевода в окне «Текст и перевод»").into());
            continue;
        }
        *text = translate_one(models, text, from, to, stop)?;
        done += 1;
    }
    match failed {
        Some(e) if done == 0 => Err(e),
        _ => Ok(out),
    }
}

/// One paragraph with installed models. Blocks: call off the UI thread.
pub fn translate_one(
    models: &Path,
    source: &str,
    from: Lang,
    to: Lang,
    stop: Stop,
) -> Result<String, String> {
    let fresh = || {
        Ok(Translator {
            models: Vec::new(),
            known: std::collections::HashMap::new(),
        })
    };
    TRANSLATOR.with(stop, fresh, |kept| kept.one(models, source, from, to, stop))
}

impl Translator {
    fn one(
        &mut self,
        models: &Path,
        source: &str,
        from: Lang,
        to: Lang,
        stop: Stop,
    ) -> Result<String, String> {
        let key = (from, to, source.to_string());
        if let Some(known) = self.known.get(&key) {
            return Ok(known.clone());
        }
        let mut text = source.to_string();
        for d in route(from, to) {
            let root = models.join(d.model());
            if !self.models.iter().any(|(r, _)| *r == root) {
                if self.models.len() >= 2 {
                    self.models.remove(0);
                }
                go_on(stop)?;
                self.models.push((root.clone(), Model::load(models, d)?));
            }
            let (_, m) = self
                .models
                .iter_mut()
                .find(|(r, _)| *r == root)
                .expect("just loaded");
            text = m.translate(&text, stop)?;
        }
        // The model ends labels with a full stop of its own.
        if !source.trim_end().ends_with(['.', '…']) && text.ends_with('.') && !text.ends_with("..")
        {
            text.pop();
        }
        if self.known.len() >= KNOWN {
            self.known.clear();
        }
        self.known.insert(key, text.clone());
        Ok(text)
    }
}

/// Starts a list item: a bullet or a number.
fn list_item(line: &str) -> bool {
    if line.starts_with(['•', '▪', '◦', '‣']) {
        return true;
    }
    // OCR reads a small bullet as a full stop.
    if let Some(rest) = line.strip_prefix(['.', '·'])
        && rest.starts_with(|c: char| c == ' ' || c.is_uppercase())
    {
        return true;
    }
    let Some((head, _)) = line.split_once(' ') else {
        return false;
    };
    matches!(head, "·" | "*" | "-" | "–" | "—")
        || head.strip_suffix(['.', ')']).is_some_and(|n| {
            (1..=3).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit())
                || n.chars().count() == 1 && head.ends_with(')')
        })
}

/// A hyphen at the break that belongs to the word: «кто-то», «из-за», «по-русски».
fn compound(head: &str, line: &str) -> bool {
    let a = head
        .rsplit(|c: char| !c.is_alphabetic())
        .next()
        .unwrap_or("")
        .to_lowercase();
    let b: String = line
        .chars()
        .take_while(|c| c.is_alphabetic())
        .collect::<String>()
        .to_lowercase();
    const ASKING: &str = "кто что где как когда куда откуда какой какая какое какие какого какому \
                          каким каком каких какую чей чья чьё чьи почему зачем сколько кого кому \
                          чего чему кем чем";
    match b.as_str() {
        // Digits before the hyphen: a range.
        _ if a.is_empty() => true,
        "то" | "либо" | "нибудь" => ASKING.split_whitespace().any(|w| w == a),
        "таки" => true,
        "за" | "под" => a == "из",
        _ if a == "по" => {
            b.ends_with("ски")
                || b.ends_with("цки")
                || [
                    "моему",
                    "твоему",
                    "своему",
                    "нашему",
                    "вашему",
                    "новому",
                    "другому",
                ]
                .contains(&b.as_str())
        }
        _ => (a == "во" || a == "в") && (b.ends_with("ых") || b.ends_with("их")),
    }
}

/// Appends a wrapped line to `prev`, mending a word hyphenated at the break.
pub fn join_wrapped(prev: &mut String, line: &str) {
    match prev.strip_suffix('-') {
        Some(head) if head.ends_with(char::is_alphanumeric) => {
            // A capital after the hyphen: «Нью-Йорк», «Wi-Fi».
            if !compound(head, line) && !line.starts_with(char::is_uppercase) {
                prev.pop();
            }
        }
        _ => prev.push(' '),
    }
    prev.push_str(line);
}

/// The whole text as one line.
pub fn one_line(text: &str) -> String {
    let mut out = String::new();
    for line in text.lines() {
        let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if out.is_empty() {
            out = line;
        } else if !line.is_empty() {
            join_wrapped(&mut out, &line);
        }
    }
    out
}

/// OCR lines → sentences-ish: a line is glued to the next one when it does not end a
/// sentence and the next starts lowercase (a wrapped sentence), otherwise kept apart
/// (menus, labels, list items).
pub fn segments(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let glue = out.last().is_some_and(|prev| {
            !prev.ends_with(['.', '!', '?', ':', ';', '…'])
                && !list_item(line)
                && line.chars().next().is_some_and(char::is_lowercase)
        });
        match out.last_mut() {
            Some(prev) if glue => join_wrapped(prev, line),
            _ => out.push(line.to_string()),
        }
    }
    out
}

/// Line `i` goes on the paragraph made of `para`.
fn continues(lines: &[(String, [u32; 4])], para: &[usize], i: usize) -> bool {
    let rect = |i: usize| lines[i].1.map(|v| v as f32);
    let last = para[para.len() - 1];
    let ([x, y, w, h], [px, py, pw, ph]) = (rect(i), rect(last));
    let (prev, text) = (lines[last].0.trim(), lines[i].0.trim());
    let gap = y - (py + ph);
    let even = para.len() < 2 || {
        let before = rect(para[para.len() - 2])[1];
        ((y - py) - (py - before)).abs() <= ph * 0.35
    };
    // A full line wraps into the next one; buttons and menu items are short.
    let word = text.split_whitespace().next().unwrap_or("").chars().count() as f32;
    let word = w * word / text.chars().count().max(1) as f32;
    let widest = para.iter().map(|&i| rect(i)[2]).fold(w, f32::max);
    // The next word had no room left: separate rows of a list end anywhere.
    let full = pw >= ph * 12.0 && w <= pw * 1.15 && pw + word >= widest;
    let wraps = !prev.ends_with(['.', '!', '?', ':', ';', '…'])
        && (text.starts_with(char::is_lowercase) || full);
    h < ph * 1.3
        && ph < h * 1.3
        && (x - px).abs() <= ph * 0.6
        && gap > -ph * 0.5
        && gap <= ph.max(h)
        && even
        && !list_item(text)
        && wraps
}

/// OCR lines with boxes `[x, y, w, h]` → paragraphs as indices of lines, top to bottom.
/// Columns stay apart: their left edges differ.
pub fn paragraphs(lines: &[(String, [u32; 4])]) -> Vec<Vec<usize>> {
    let mut order: Vec<usize> = (0..lines.len()).collect();
    order.sort_by_key(|&i| (lines[i].1[1], lines[i].1[0]));
    let mut out: Vec<Vec<usize>> = Vec::new();
    for i in order {
        match out.iter().rposition(|p| continues(lines, p, i)) {
            Some(k) => out[k].push(i),
            None => out.push(vec![i]),
        }
    }
    out
}

/// The encoder takes 500 tokens: longer text goes in pieces of this many characters.
const CHUNK: usize = 400;

/// Cuts at the last sentence end that fits, else at a space.
fn chunks(text: &str, max: usize) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = text.trim();
    while let Some((cut, _)) = rest.char_indices().nth(max) {
        let head = &rest[..cut];
        let sentence = head.char_indices().rev().find_map(|(i, c)| {
            let end = i + c.len_utf8();
            let stop = "。！？".contains(c) || ".!?…".contains(c) && rest[end..].starts_with(' ');
            stop.then_some(end)
        });
        let end = sentence
            .or_else(|| head.rfind(char::is_whitespace))
            .filter(|&e| e > 0)
            .unwrap_or(cut);
        out.push(rest[..end].trim_end());
        rest = rest[end..].trim_start();
    }
    if !rest.is_empty() {
        out.push(rest);
    }
    out
}

/// Whether the full stop at the end of `head` belongs to a short form, not to a sentence.
fn short_form(head: &str) -> bool {
    const SHORT: &str = "mr mrs ms dr st vs no jr sr prof inc ltd co corp fig approx dept gen \
                         др пр ул им см стр рис гл тыс млн млрд руб акад проф гор обл";
    let Some(head) = head.strip_suffix('.') else {
        return false;
    };
    let word = head
        .rsplit(|c: char| c.is_whitespace() || "([«\"“".contains(c))
        .next()
        .unwrap_or("")
        .to_lowercase();
    // Initials, «т.е.», a number of a list item.
    word.chars().count() == 1 && word != "i"
        || word.contains('.')
        || !word.is_empty() && word.chars().all(|c| c.is_ascii_digit())
        || SHORT.split_whitespace().any(|w| w == word)
}

/// The models were taught on single sentences and silently drop the second one of a pair.
fn sentences(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    for (i, c) in text.char_indices() {
        let end = i + c.len_utf8();
        let rest = &text[end..];
        let stop = "。！？".contains(c)
            || ".!?…".contains(c)
                && rest.starts_with(char::is_whitespace)
                && !rest.trim_start().starts_with(char::is_lowercase)
                && !short_form(&text[start..end]);
        if stop && !rest.trim().is_empty() {
            out.push(text[start..end].trim());
            start = end;
        }
    }
    out.push(text[start..].trim());
    out
}

/// Files a model folder must contain.
pub const FILES: [&str; 3] = [
    "encoder_model_quantized.onnx",
    "decoder_model_quantized.onnx",
    "tokenizer.json",
];

impl Direction {
    /// Model folder name under the models directory, and its name on Hugging Face.
    pub fn model(&self) -> String {
        format!("opus-mt-{}-{}", self.from, self.to)
    }

    fn sha256(&self, file: &str) -> &'static str {
        match file {
            "encoder_model_quantized.onnx" => self.encoder,
            "decoder_model_quantized.onnx" => self.decoder,
            _ => self.tokenizer,
        }
    }

    fn url(&self, file: &str) -> String {
        let sub = if file.ends_with(".onnx") { "onnx/" } else { "" };
        format!(
            "https://huggingface.co/Xenova/{}/resolve/main/{sub}{file}",
            self.model()
        )
    }

    pub fn installed(&self, models: &Path) -> bool {
        let root = models.join(self.model());
        FILES.iter().all(|f| root.join(f).is_file())
    }
}

fn agent_via(proxy: Option<ureq::Proxy>) -> ureq::Agent {
    agent_for(proxy, Some(std::time::Duration::from_secs(20)))
}

fn agent_for(proxy: Option<ureq::Proxy>, limit: Option<std::time::Duration>) -> ureq::Agent {
    ureq::Agent::new_with_config(
        ureq::config::Config::builder()
            .proxy(proxy)
            .timeout_recv_response(Some(std::time::Duration::from_secs(30)))
            .tls_config(
                ureq::tls::TlsConfig::builder()
                    .provider(ureq::tls::TlsProvider::NativeTls)
                    .build(),
            )
            .timeout_global(limit)
            .timeout_connect(Some(std::time::Duration::from_secs(20)))
            .build(),
    )
}

/// Runs `send` through each proxy in order, next one only after a transport failure
/// (not an HTTP status). No proxies: direct, or the system proxy when `env`.
/// The outer error is an unreadable proxy address; nothing here repeats an address.
fn through<T>(
    proxies: &[String],
    env: bool,
    mut send: impl FnMut(Option<ureq::Proxy>) -> Result<T, ureq::Error>,
) -> Result<Result<T, ureq::Error>, String> {
    if proxies.is_empty() {
        return Ok(send(env.then(ureq::Proxy::try_from_env).flatten()));
    }
    let mut last = None;
    for p in proxies {
        match send(Some(parse_proxy(p)?)) {
            Err(e) if !matches!(e, ureq::Error::StatusCode(_)) => last = Some(e),
            done => return Ok(done),
        }
    }
    Ok(Err(last.expect("proxies not empty")))
}

/// GitHub leaves a request without an answer now and then, and the next one comes at once:
/// short tries first, a patient one last. An answer with an error is an answer.
fn patient<T>(
    mut send: impl FnMut(std::time::Duration) -> Result<Result<T, ureq::Error>, String>,
) -> Result<Result<T, ureq::Error>, String> {
    for limit in [4, 8] {
        match send(std::time::Duration::from_secs(limit))? {
            Err(e) if !matches!(e, ureq::Error::StatusCode(_)) => {}
            done => return Ok(done),
        }
    }
    send(std::time::Duration::from_secs(20))
}

fn ask_github(
    url: &str,
    proxies: &[String],
) -> Result<Result<ureq::http::Response<ureq::Body>, ureq::Error>, String> {
    patient(|limit| {
        through(proxies, true, |via| {
            agent_for(via, Some(limit))
                .get(url)
                .header("User-Agent", "Snapling")
                .call()
        })
    })
}

/// One proxy per line, blank lines skipped, each in `normalize_proxy` form;
/// an old single value is a list of one. The error names the bad line.
pub fn proxy_list(raw: &str) -> Result<Vec<String>, String> {
    normalize_proxies(&raw.lines().map(str::to_string).collect::<Vec<_>>())
}

pub fn normalize_proxies(list: &[String]) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for (i, raw) in list.iter().enumerate() {
        if !raw.trim().is_empty() {
            out.push(
                normalize_proxy(raw)
                    .map_err(|e| tf("Прокси {0}: {1}", &[("0", &(i + 1)), ("1", &e)]))?,
            );
        }
    }
    Ok(out)
}

/// `socks5://`, `socks4://`, `http://` or `https://`, login and password allowed.
/// The message never repeats the address: it may hold a password.
pub fn parse_proxy(url: &str) -> Result<ureq::Proxy, String> {
    let url = normalize_proxy(url)?;
    ureq::Proxy::new(&url).map_err(|_| t("Адрес прокси не распознан").to_string())
}

/// Any common way to write a proxy, as `scheme://[user:pass@]host:port`:
/// `host:port`, `host:port:user:pass`, `user:pass:host:port`, `user:pass@host:port`,
/// `socks5 host port`, Telegram `t.me/socks?server=…&port=…` links, with or without a scheme.
pub fn normalize_proxy(raw: &str) -> Result<String, String> {
    let bad = || t("Адрес прокси не распознан").to_string();
    let s = raw.trim().trim_end_matches('/');
    if let Some((_, query)) = s.split_once("/socks?").or_else(|| s.split_once("/proxy?")) {
        let kind = if s.contains("/socks?") {
            "socks5"
        } else {
            "http"
        };
        let get = |k: &str| {
            query
                .split('&')
                .find_map(|kv| kv.strip_prefix(k)?.strip_prefix('='))
                .unwrap_or("")
        };
        let (host, port) = (get("server"), get("port"));
        if host.is_empty() || port.is_empty() {
            return Err(bad());
        }
        let login = match (get("user"), get("pass")) {
            ("", _) => String::new(),
            (u, p) => format!("{u}:{p}@"),
        };
        return Ok(format!("{kind}://{login}{host}:{port}"));
    }
    let (scheme, rest) = match s.split_once("://") {
        Some((sch, rest)) => (sch.to_ascii_lowercase(), rest.to_string()),
        None => match s.split_once(char::is_whitespace) {
            Some((sch, rest))
                if ["http", "https", "socks", "socks4", "socks5", "socks5h"]
                    .contains(&sch.to_ascii_lowercase().as_str()) =>
            {
                let rest: Vec<&str> = rest.split_whitespace().collect();
                (sch.to_ascii_lowercase(), rest.join(":"))
            }
            _ => (
                "http".into(),
                s.split_whitespace().collect::<Vec<_>>().join(":"),
            ),
        },
    };
    let scheme = match scheme.as_str() {
        "socks" | "socks5h" => "socks5".to_string(),
        _ => scheme,
    };
    if !["http", "https", "socks4", "socks5"].contains(&scheme.as_str()) {
        return Err(bad());
    }
    let port = |p: &str| !p.is_empty() && p.len() <= 5 && p.bytes().all(|b| b.is_ascii_digit());
    let rest = if rest.contains('@') {
        rest
    } else {
        match rest.split(':').collect::<Vec<_>>()[..] {
            [h, p] if port(p) => format!("{h}:{p}"),
            [h, p, u, pw] if port(p) => format!("{u}:{pw}@{h}:{p}"),
            [u, pw, h, p] if port(p) => format!("{u}:{pw}@{h}:{p}"),
            _ => return Err(bad()),
        }
    };
    let host = rest.rsplit('@').next().unwrap_or("");
    match host.rsplit_once(':') {
        Some((h, p)) if !h.is_empty() && port(p) => Ok(format!("{scheme}://{rest}")),
        _ => Err(bad()),
    }
}

/// Header name and value.
type Auth = (&'static str, String);

/// Free-plan keys end with `:fx` and use a separate host.
pub fn deepl_host(key: &str) -> &'static str {
    if key.trim().ends_with(":fx") {
        "api-free.deepl.com"
    } else {
        "api.deepl.com"
    }
}

/// Url, auth header and JSON body of one request. The key travels in a header, never in the url.
fn request(
    service: Online,
    key: &str,
    text: &str,
    from: Lang,
    to: Lang,
) -> Option<(String, Auth, String)> {
    let key = key.trim();
    Some(match service {
        Online::Off | Online::Mymemory => return None,
        Online::Deepl => {
            let source = from.to_uppercase();
            let target = match to {
                "en" => "EN-US".to_string(),
                "pt" => "PT-BR".to_string(),
                _ => to.to_uppercase(),
            };
            (
                format!("https://{}/v2/translate", deepl_host(key)),
                ("Authorization", format!("DeepL-Auth-Key {key}")),
                serde_json::json!({ "text": [text], "source_lang": source, "target_lang": target })
                    .to_string(),
            )
        }
        Online::Yandex => (
            "https://translate.api.cloud.yandex.net/translate/v2/translate".into(),
            ("Authorization", format!("Api-Key {key}")),
            serde_json::json!({
                "texts": [text],
                "sourceLanguageCode": from,
                "targetLanguageCode": to,
            })
            .to_string(),
        ),
        Online::Google => (
            "https://translation.googleapis.com/language/translate/v2".into(),
            ("X-goog-api-key", key.to_string()),
            serde_json::json!({ "q": text, "source": from, "target": to, "format": "text" })
                .to_string(),
        ),
    })
}

fn reply(service: Online, json: &serde_json::Value) -> Option<String> {
    let text = match service {
        Online::Google => &json["data"]["translations"][0]["translatedText"],
        _ => &json["translations"][0]["text"],
    };
    text.as_str().map(str::to_string)
}

/// Online translation. Sends `text` to the service: call only on the user's explicit action.
/// Errors never contain the key or the proxy address.
pub fn online(
    service: Online,
    key: &str,
    text: &str,
    from: Lang,
    to: Lang,
    proxies: &[String],
) -> Result<String, String> {
    if service == Online::Mymemory {
        return mymemory(text, from, to, proxies);
    }
    let name = service.name();
    let (url, (header, auth), body) =
        request(service, key, text, from, to).ok_or(t("Онлайн-перевод выключен"))?;
    let json = ask(service, proxies, |agent| {
        agent
            .post(&url)
            .header(header, &auth)
            .content_type("application/json")
            .send(&body)
    })?;
    reply(service, &json).ok_or_else(|| tf("{0}: неожиданный ответ", &[("0", &name)]))
}

/// One question to a service and its JSON.
fn ask(
    service: Online,
    proxies: &[String],
    send: impl Fn(&ureq::Agent) -> Result<ureq::http::Response<ureq::Body>, ureq::Error>,
) -> Result<serde_json::Value, String> {
    let name = service.name();
    let through_proxy = !proxies.is_empty();
    let resp = through(proxies, false, |via| send(&agent_via(via)))?;
    let mut resp = match resp {
        Ok(r) => r,
        Err(ureq::Error::StatusCode(code)) => {
            return Err(match code {
                429 if service == Online::Mymemory => {
                    tf("{0}: бесплатный лимит на сегодня исчерпан", &[("0", &name)])
                }
                401 | 403 if service == Online::Mymemory => {
                    tf("{0}: ошибка сервера {c}", &[("0", &name), ("c", &code)])
                }
                401 | 403 => tf("{0}: ключ не подходит", &[("0", &name)]),
                // Google answers 400 to a wrong key; the body here is always well formed.
                400 if service == Online::Google => tf("{0}: ключ не подходит", &[("0", &name)]),
                456 => tf("{0}: исчерпан лимит символов", &[("0", &name)]),
                429 => tf(
                    "{0}: слишком много запросов, попробуйте позже",
                    &[("0", &name)],
                ),
                c => tf("{0}: ошибка сервера {c}", &[("0", &name), ("c", &c)]),
            });
        }
        Err(_) if through_proxy => return Err(tf("{0}: нет связи через прокси", &[("0", &name)])),
        Err(e) => return Err(tf("{0}: нет связи ({e})", &[("0", &name), ("e", &e)])),
    };
    serde_json::from_str(&resp.body_mut().read_to_string().map_err(err)?).map_err(err)
}

/// Letters MyMemory translates in a day for free.
const DAY: usize = 5000;

/// Letters MyMemory takes at once.
const PIECE: usize = 500;

/// Lines put together while they fit in `max` letters: fewer questions. A longer line is alone.
fn batches(text: &str, max: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        let n = line.chars().count();
        match out.last_mut() {
            Some(last) if last.chars().count() + 1 + n <= max => {
                last.push('\n');
                last.push_str(line);
            }
            _ => out.push(line.to_string()),
        }
    }
    out
}

/// MyMemory: free, no key, about 5000 letters a day for one address.
fn mymemory(text: &str, from: Lang, to: Lang, proxies: &[String]) -> Result<String, String> {
    // Half a text would spend the day's limit and still end in an error.
    if text.chars().count() > DAY {
        return Err(tf(
            "{0}: текст длиннее {n} символов, бесплатно столько за день не перевести",
            &[("0", &Online::Mymemory.name()), ("n", &DAY)],
        ));
    }
    let code = |l: Lang| if l == "zh" { "zh-CN" } else { l };
    let pair = format!("{}|{}", code(from), code(to));
    let space = if matches!(to, "zh" | "ja") { "" } else { " " };
    let mut out = Vec::new();
    for batch in batches(text, PIECE) {
        let mut parts = Vec::new();
        for part in chunks(&batch, PIECE) {
            let json = ask(Online::Mymemory, proxies, |agent| {
                // In the body, not in the address. Only the machine: the shared memory is full of
                // other people's mistakes.
                agent
                    .post("https://api.mymemory.translated.net/get")
                    .send_form([
                        ("q", part),
                        ("langpair", pair.as_str()),
                        ("mt", "1"),
                        ("onlyprivate", "1"),
                    ])
            })?;
            parts.push(mymemory_reply(&json)?);
        }
        out.push(parts.join(space));
    }
    Ok(out.join("\n"))
}

/// Its errors come as an answer too: with 200 and the reason in place of the translation.
fn mymemory_reply(json: &serde_json::Value) -> Result<String, String> {
    let name = Online::Mymemory.name();
    let status = &json["responseStatus"];
    let status = status
        .as_u64()
        .or_else(|| status.as_str().and_then(|s| s.parse().ok()));
    if json["quotaFinished"].as_bool() == Some(true) || status == Some(429) {
        return Err(tf(
            "{0}: бесплатный лимит на сегодня исчерпан",
            &[("0", &name)],
        ));
    }
    let text = json["responseData"]["translatedText"].as_str();
    match (status, text) {
        (Some(200), Some(t)) if !t.is_empty() => Ok(t.to_string()),
        _ => Err(tf("{0}: неожиданный ответ", &[("0", &name)])),
    }
}

const SETUP: &str = "Snapling-Setup.exe";
const PORTABLE: &str = "Snapling-portable.zip";
const RELEASES: &str = "https://api.github.com/repos/MeowKusTrue/Snapling/releases/latest";

/// `tag` is a later version than `current`; both like `v1.2.3`.
pub fn is_newer(tag: &str, current: &str) -> bool {
    type Pre = Vec<(bool, u64, String)>;
    let parts = |v: &str| -> (Vec<u32>, Option<Pre>) {
        let v = v
            .trim_start_matches('v')
            .split('+')
            .next()
            .unwrap_or_default();
        let (core, pre) = v.split_once('-').map_or((v, None), |(c, p)| (c, Some(p)));
        let mut nums: Vec<u32> = core.split('.').map(|p| p.parse().unwrap_or(0)).collect();
        nums.resize(nums.len().max(3), 0);
        let pre = pre.map(|p| {
            p.split('.')
                .flat_map(|s| {
                    let at = s.find(|c: char| c.is_ascii_digit()).unwrap_or(s.len());
                    let (word, num) = s.split_at(at);
                    let mut out = Vec::new();
                    if !word.is_empty() {
                        out.push((true, 0, word.to_string()));
                    }
                    if let Ok(n) = num.parse::<u64>() {
                        out.push((false, n, String::new()));
                    } else if !num.is_empty() {
                        out.push((true, 0, num.to_string()));
                    }
                    out
                })
                .collect()
        });
        (nums, pre)
    };
    let ((a, pa), (b, pb)) = (parts(tag), parts(current));
    a > b
        || a == b
            && match (pa, pb) {
                (None, Some(_)) => true,
                (Some(x), Some(y)) => x > y,
                _ => false,
            }
}

/// A published version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub tag: String,
    pub page: String,
    /// Address of the Windows installer and of its SHA-256 file.
    pub setup: Option<(String, String)>,
    /// Bytes of the installer, 0 when unknown.
    pub setup_size: u64,
    /// The same of the portable archive.
    pub portable: Option<(String, String)>,
    pub portable_size: u64,
    pub linux: Option<(String, String)>,
    /// Text of the release page, Markdown.
    pub notes: String,
}

impl Release {
    /// For a portable copy: its archive in place of the installer.
    pub fn for_portable(mut self) -> Self {
        self.setup = self.portable.clone();
        self.setup_size = self.portable_size;
        self
    }
}

/// What changed, for people: bullets under the heading of the language, or all of them when the
/// text has no such headings.
pub fn release_notes(body: &str, russian: bool) -> Vec<String> {
    let want = if russian { "русский" } else { "english" };
    let known = |s: &str| ["русский", "english"].contains(&s);
    let (mut section, mut split) = (String::new(), false);
    let mut out: Vec<(String, String)> = Vec::new();
    for line in body.lines().map(str::trim) {
        if line.starts_with('#') {
            section = line.trim_start_matches('#').trim().to_lowercase();
            split |= known(&section);
        } else if let Some(item) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
            let item = item.replace("**", "").replace('`', "");
            out.push((section.clone(), item.trim().to_string()));
        }
    }
    out.into_iter()
        .filter(|(s, item)| !item.is_empty() && (!split || s == want))
        .map(|(_, item)| item)
        .collect()
}

/// The release fixes something serious: it can be put off, not skipped.
pub fn is_important(body: &str) -> bool {
    body.contains("<!-- important -->")
}

pub fn linux_asset_name() -> Option<&'static str> {
    match std::env::consts::ARCH {
        "x86_64" => Some("snapling-linux-x86_64"),
        "aarch64" => Some("snapling-linux-aarch64"),
        _ => None,
    }
}

fn parse_release(json: &serde_json::Value) -> Option<Release> {
    let asset = |name: &str| {
        json["assets"]
            .as_array()?
            .iter()
            .find(|a| a["name"] == name)?["browser_download_url"]
            .as_str()
            .map(str::to_string)
    };
    let size = |name: &str| {
        json["assets"]
            .as_array()
            .and_then(|a| a.iter().find(|a| a["name"] == name)?["size"].as_u64())
            .unwrap_or(0)
    };
    Some(Release {
        tag: json["tag_name"].as_str()?.to_string(),
        page: json["html_url"].as_str()?.to_string(),
        setup: asset(SETUP).zip(asset(&format!("{SETUP}.sha256"))),
        setup_size: size(SETUP),
        portable: asset(PORTABLE).zip(asset(&format!("{PORTABLE}.sha256"))),
        portable_size: size(PORTABLE),
        linux: linux_asset_name()
            .and_then(|name| asset(name).zip(asset(&format!("{name}.sha256")))),
        notes: json["body"].as_str().unwrap_or_default().to_string(),
    })
}

/// Latest published version, `None` when nothing is published.
/// Sends nothing but the request itself; call only on the user's click.
pub fn latest_release() -> Result<Option<Release>, String> {
    latest_release_with_proxy(&[])
}

pub fn latest_release_with_proxy(proxies: &[String]) -> Result<Option<Release>, String> {
    let resp = ask_github(RELEASES, proxies)?;
    let mut resp = match resp {
        Ok(r) => r,
        Err(ureq::Error::StatusCode(404)) => return Ok(None),
        Err(e) => return Err(tf("Нет связи ({e})", &[("e", &e)])),
    };
    let json: serde_json::Value =
        serde_json::from_str(&resp.body_mut().read_to_string().map_err(err)?).map_err(err)?;
    Ok(parse_release(&json))
}

/// How far a download got, shared between its thread and the window showing it.
#[derive(Default)]
pub struct Progress(std::sync::Mutex<Fetched>, std::sync::atomic::AtomicBool);

#[derive(Default)]
struct Fetched {
    done: u64,
    total: u64,
    file: usize,
    files: usize,
    started: Option<std::time::Instant>,
}

impl Progress {
    pub fn cancel(&self) {
        self.1.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.1.load(std::sync::atomic::Ordering::Relaxed)
    }
    /// Sets how many files the whole download has.
    pub fn plan(&self, files: usize) {
        if let Ok(mut f) = self.0.lock() {
            f.files = files;
        }
    }

    fn begin(&self, total: u64) {
        if let Ok(mut f) = self.0.lock() {
            f.done = 0;
            f.total = total;
            f.started = Some(std::time::Instant::now());
        }
    }

    fn file_over(&self) {
        if let Ok(mut f) = self.0.lock() {
            f.file += 1;
        }
    }

    fn got(&self, bytes: usize) {
        if let Ok(mut f) = self.0.lock() {
            f.done += bytes as u64;
        }
    }

    /// Part of the current file; `None` while its size is unknown.
    pub fn ratio(&self) -> Option<f32> {
        let f = self.0.lock().ok()?;
        (f.total > 0).then(|| f.done as f32 / f.total as f32)
    }

    /// Megabytes done and whole; `None` before the first answer.
    pub fn megabytes(&self) -> Option<(f64, f64)> {
        let f = self.0.lock().ok()?;
        (f.total > 0).then(|| (f.done as f64 / 1_048_576.0, f.total as f64 / 1_048_576.0))
    }

    /// For example «Файл 2 из 3 · 45.2 из 117.0 МБ · 3.2 МБ/с».
    pub fn text(&self) -> String {
        let Ok(f) = self.0.lock() else {
            return String::new();
        };
        let Some(started) = f.started else {
            return t("Скачиваю…").into();
        };
        let mb = |v: u64| format!("{:.1}", v as f64 / 1_048_576.0);
        let per_second = f.done as f64 / started.elapsed().as_secs_f64().max(0.1);
        let done = if f.total > 0 {
            tf("{0} из {1} МБ", &[("0", &mb(f.done)), ("1", &mb(f.total))])
        } else {
            tf("{0} МБ", &[("0", &mb(f.done))])
        };
        let speed = tf("{0} МБ/с", &[("0", &mb(per_second as u64))]);
        if f.files > 1 {
            let n = (f.file + 1).min(f.files);
            let of = tf("Файл {0} из {1}", &[("0", &n), ("1", &f.files)]);
            format!("{of} · {done} · {speed}")
        } else {
            format!("{done} · {speed}")
        }
    }
}

/// Downloads the installer into `dir` and checks it against the SHA-256 file of the release.
// ponytail: both come from the same release page; signing the hash needs a key the user holds.
pub fn download_setup(
    setup: &(String, String),
    dir: &Path,
    progress: &Progress,
) -> Result<PathBuf, String> {
    download_setup_with_proxy(setup, dir, progress, &[])
}

pub fn download_setup_with_proxy(
    setup: &(String, String),
    dir: &Path,
    progress: &Progress,
    proxies: &[String],
) -> Result<PathBuf, String> {
    if progress.is_cancelled() {
        return Err(t("Загрузка отменена").into());
    }
    let prefix = "https://github.com/MeowKusTrue/Snapling/releases/download/";
    if !setup.0.starts_with(prefix) || !setup.1.starts_with(prefix) {
        return Err(t("Обновление должно быть из официального выпуска Snapling").into());
    }
    let mut sums = ask_github(&setup.1, proxies)?
        .map_err(|e| tf("Не удалось получить контрольную сумму ({e})", &[("e", &e)]))?;
    let text = sums.body_mut().read_to_string().map_err(err)?;
    let want = text
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_lowercase();
    if want.len() != 64 || !want.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(t("В выпуске нет верной контрольной суммы, обновление отменено").into());
    }
    std::fs::create_dir_all(dir).map_err(err)?;
    let name = if cfg!(target_os = "linux") {
        linux_asset_name().ok_or_else(|| t("Нет сборки для этой архитектуры").to_string())?
    } else if setup.0.ends_with(PORTABLE) {
        PORTABLE
    } else {
        SETUP
    };
    let dest = dir.join(name);
    if progress.is_cancelled() {
        return Err(t("Загрузка отменена").into());
    }
    // Downloaded before a restart: nothing to fetch again.
    if dest.is_file() && file_sha256(&dest).is_ok_and(|sum| sum == want) {
        return Ok(dest);
    }
    if dest.is_file() && std::fs::remove_file(&dest).is_err() {
        return Err(t("Старый файл обновления не удалось заменить").into());
    }
    let fetch = || fetch_file_with(&setup.0, &dest, &want, proxies, progress, true);
    if let Err(e) = fetch() {
        if progress.is_cancelled() {
            return Err(e);
        }
        fetch()?;
    }
    Ok(dest)
}

pub fn file_sha256(path: &Path) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    std::io::copy(&mut std::fs::File::open(path).map_err(err)?, &mut hash).map_err(err)?;
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Fetches the model files from Hugging Face, checking each against its pinned SHA-256.
/// The only network access of the offline translator; called only after the user agreed.
pub fn download(
    models: &Path,
    d: &Direction,
    proxies: &[String],
    progress: &Progress,
) -> Result<(), String> {
    let root = models.join(d.model());
    std::fs::create_dir_all(&root).map_err(|e| format!("{}: {e}", root.display()))?;
    for file in FILES {
        fetch_file(
            &d.url(file),
            &root.join(file),
            d.sha256(file),
            proxies,
            progress,
        )?;
    }
    Ok(())
}

/// Downloads `url` to `dest` unless it is there; a wrong SHA-256 discards the file.
pub(crate) fn fetch_file(
    url: &str,
    dest: &Path,
    want: &str,
    proxies: &[String],
    progress: &Progress,
) -> Result<(), String> {
    fetch_file_with(url, dest, want, proxies, progress, false)
}

fn fetch_file_with(
    url: &str,
    dest: &Path,
    want: &str,
    proxies: &[String],
    progress: &Progress,
    system_proxy: bool,
) -> Result<(), String> {
    use sha2::{Digest, Sha256};
    use std::io::{Read, Write};
    if dest.is_file() {
        progress.file_over();
        return Ok(());
    }
    let file = dest
        .file_name()
        .map_or_else(String::new, |f| f.to_string_lossy().to_string());
    // A cancelled download may still be closing its file when the next one starts.
    static TRY: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = TRY.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let part = dest.with_extension(format!("{}-{n}.part", std::process::id()));
    let fetch = || -> Result<(), String> {
        let resp = through(proxies, system_proxy, |via| {
            agent_for(via, None)
                .get(url)
                .config()
                // The roots of the system: archive.org is not signed by any of the built-in ones.
                // What comes is checked by its hash, and no key is sent here.
                .tls_config(
                    ureq::tls::TlsConfig::builder()
                        .provider(ureq::tls::TlsProvider::NativeTls)
                        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                        .build(),
                )
                .timeout_per_read(Some(std::time::Duration::from_secs(30)))
                .build()
                .call()
        })?
        .map_err(|e| format!("{file}: {e}"))?;
        progress.begin(resp.body().content_length().unwrap_or(0));
        let mut body = resp.into_body().into_reader();
        if progress.is_cancelled() {
            return Err(t("Загрузка отменена").into());
        }
        let mut out = std::fs::File::create(&part).map_err(err)?;
        let mut hash = Sha256::new();
        let (tx, rx) = std::sync::mpsc::sync_channel::<std::io::Result<Vec<u8>>>(4);
        std::thread::spawn(move || {
            let mut buf = vec![0u8; 1 << 16];
            loop {
                let read = match body.read(&mut buf) {
                    Ok(0) => return,
                    Ok(n) => Ok(buf[..n].to_vec()),
                    Err(e) => Err(e),
                };
                let failed = read.is_err();
                if tx.send(read).is_err() || failed {
                    return;
                }
            }
        });
        let mut last = std::time::Instant::now();
        loop {
            if progress.is_cancelled() {
                return Err(t("Загрузка отменена").into());
            }
            let chunk = match rx.recv_timeout(std::time::Duration::from_millis(500)) {
                Ok(chunk) => chunk.map_err(|e| format!("{file}: {e}"))?,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                    if last.elapsed().as_secs() < 30 =>
                {
                    continue;
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    return Err(tf(
                        "{file}: сервер не отвечает 30 секунд",
                        &[("file", &file)],
                    ));
                }
                Err(_) => break,
            };
            last = std::time::Instant::now();
            hash.update(&chunk);
            out.write_all(&chunk).map_err(err)?;
            progress.got(chunk.len());
        }
        let got: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if got != want {
            return Err(tf(
                "{file}: файл повреждён при загрузке (контрольная сумма не совпала), попробуй ещё раз",
                &[("file", &file)],
            ));
        }
        drop(out);
        std::fs::rename(&part, dest).map_err(err)
    };
    let res = fetch();
    progress.file_over();
    if res.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    res
}

pub struct Model {
    enc: Session,
    dec: Session,
    tok: Tokenizer,
    /// Also `decoder_start_token_id`; never generated (`bad_words_ids`).
    pad: i64,
    eos: i64,
}

pub(crate) fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// ONNX Runtime allows one environment per process.
fn env() -> Result<&'static ort::environment::Environment, String> {
    static ENV: std::sync::OnceLock<Result<ort::environment::Environment, String>> =
        std::sync::OnceLock::new();
    ENV.get_or_init(|| {
        ort::init()
            .with_name("snapling")
            .with_telemetry(false)
            .build()
            .map_err(err)
    })
    .as_ref()
    .map_err(Clone::clone)
}

pub(crate) fn session(file: &Path) -> Result<Session, String> {
    // The weights, and as much again for what the runtime makes of them.
    let size = std::fs::metadata(file).map_or(0, |m| m.len());
    snapling_core::mem::need(size * 2 + (32 << 20))?;
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get().min(4));
    Session::builder(env()?)
        .map_err(err)?
        .with_intra_threads(threads)
        .map_err(err)?
        // Every decoding step has a new shape: the arena and memory patterns only grow.
        .with_memory_pattern(false)
        .map_err(err)?
        .with_execution_providers([ort::ep::CPU::default().with_arena_allocator(false).build()])
        .map_err(err)?
        .commit_from_file(file)
        .map_err(|e| format!("{}: {e}", file.display()))
}

/// Xenova's export has `"precompiled_charsmap": null`, which `tokenizers` rejects;
/// an empty charsmap is a no-op normalizer, so drop it.
fn tokenizer(path: &Path) -> Result<Tokenizer, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut json: serde_json::Value = serde_json::from_str(&text).map_err(err)?;
    if json["normalizer"]["precompiled_charsmap"].is_null() {
        json["normalizer"] = serde_json::Value::Null;
    }
    Tokenizer::from_bytes(json.to_string()).map_err(err)
}

impl Model {
    pub fn load(models: &Path, d: &Direction) -> Result<Self, String> {
        let root: PathBuf = models.join(d.model());
        if !d.installed(models) {
            return Err(tf(
                "модель перевода не установлена: {0}",
                &[("0", &root.display())],
            ));
        }
        Ok(Self {
            enc: session(&root.join(FILES[0]))?,
            dec: session(&root.join(FILES[1]))?,
            tok: tokenizer(&root.join(FILES[2]))?,
            pad: d.pad,
            eos: d.eos,
        })
    }

    pub fn translate(&mut self, text: &str, stop: Stop) -> Result<String, String> {
        let mut out = Vec::new();
        for s in segments(text) {
            let mut done = Vec::new();
            for (kept, piece) in pieces(&s) {
                if kept || !piece.chars().any(char::is_alphabetic) {
                    done.push(piece);
                    continue;
                }
                for one in sentences(&piece) {
                    for chunk in chunks(one, CHUNK) {
                        done.push(self.sentence(chunk, stop)?);
                    }
                }
            }
            out.push(done.join(" "));
        }
        Ok(out.join("\n"))
    }

    fn sentence(&mut self, text: &str, stop: Stop) -> Result<String, String> {
        go_on(stop)?;
        let enc = self.tok.encode(text, true).map_err(err)?;
        let ids: Vec<i64> = enc
            .get_ids()
            .iter()
            .map(|&i| i64::from(i))
            .take(500)
            .collect();
        let n = ids.len();
        let mask = vec![1i64; n];
        let hidden = {
            let out = self
                .enc
                .run(ort::inputs![
                    "input_ids" => Tensor::from_array(([1, n], ids)).map_err(err)?,
                    "attention_mask" => Tensor::from_array(([1, n], mask.clone())).map_err(err)?,
                ])
                .map_err(err)?;
            let (shape, data) = out["last_hidden_state"]
                .try_extract_tensor::<f32>()
                .map_err(err)?;
            (shape.to_vec(), data.to_vec())
        };
        let mut out_ids = vec![self.pad];
        let max = (n * 2 + 16).min(512);
        while out_ids.len() < max {
            go_on(stop)?;
            let t = out_ids.len();
            let out = self
                .dec
                .run(ort::inputs![
                    "input_ids" => Tensor::from_array(([1, t], out_ids.clone())).map_err(err)?,
                    "encoder_attention_mask" => Tensor::from_array(([1, n], mask.clone())).map_err(err)?,
                    "encoder_hidden_states" => Tensor::from_array((hidden.0.clone(), hidden.1.clone())).map_err(err)?,
                ])
                .map_err(err)?;
            let (shape, logits) = out["logits"].try_extract_tensor::<f32>().map_err(err)?;
            let vocab = shape[2] as usize;
            let last = &logits[(t - 1) * vocab..t * vocab];
            let next = last
                .iter()
                .enumerate()
                .filter(|&(i, _)| i as i64 != self.pad)
                .max_by(|a, b| a.1.total_cmp(b.1))
                .map_or(self.eos, |(i, _)| i as i64);
            if next == self.eos {
                break;
            }
            out_ids.push(next);
        }
        let ids: Vec<u32> = out_ids[1..].iter().map(|&i| i as u32).collect();
        self.tok.decode(&ids, true).map_err(err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_silent_server_is_asked_again() {
        let mut n = 0;
        let got = patient(|_| {
            n += 1;
            Ok(if n < 3 {
                Err(ureq::Error::ConnectionFailed)
            } else {
                Ok(n)
            })
        });
        assert_eq!(got.unwrap().unwrap(), 3);
        let mut n = 0;
        let got = patient(|_| {
            n += 1;
            Ok(Err::<(), _>(ureq::Error::StatusCode(404)))
        });
        assert!(got.unwrap().is_err());
        assert_eq!(n, 1);
    }

    #[test]
    fn progress_counts_files_and_bytes() {
        let p = Progress::default();
        p.plan(3);
        assert_eq!(p.ratio(), None);
        p.file_over();
        p.begin(4 << 20);
        p.got(1 << 20);
        assert_eq!(p.ratio(), Some(0.25));
        let text = p.text();
        assert!(
            text.contains("2") && text.contains("3") && text.contains("1.0"),
            "{text}"
        );
    }

    #[test]
    fn the_wanted_language_is_left_alone() {
        let lines = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(!foreign(&lines(&["Привет, мир", "Сохранить", "42"]), "ru"));
        assert!(!foreign(&lines(&["Save the file"]), "en"));
        assert!(!foreign(&[], "ru"));
        assert!(foreign(&lines(&["Привет, мир", "Save the file"]), "ru"));
        assert!(foreign(&lines(&["Привет"]), "en"));
        assert!(foreign(&lines(&["Привіт, як справи? Її"]), "ru"));
    }

    #[test]
    fn proxy_errors_do_not_repeat_the_address() {
        assert!(parse_proxy("socks5://127.0.0.1:1080").is_ok());
        assert!(parse_proxy("http://user:pass@proxy.example:8080").is_ok());
        let e = parse_proxy("ftp://user:secret@host").err().unwrap();
        assert!(!e.contains("secret"));
    }

    #[test]
    fn proxy_in_any_form() {
        let n = |s: &str| normalize_proxy(s).unwrap();
        assert_eq!(n("1.2.3.4:8080"), "http://1.2.3.4:8080");
        assert_eq!(n(" socks5://h:1080/ "), "socks5://h:1080");
        assert_eq!(n("1.2.3.4:1080:bob:pw"), "http://bob:pw@1.2.3.4:1080");
        assert_eq!(n("bob:pw:1.2.3.4:1080"), "http://bob:pw@1.2.3.4:1080");
        assert_eq!(n("bob:pw@h:3128"), "http://bob:pw@h:3128");
        assert_eq!(n("SOCKS5 h 1080"), "socks5://h:1080");
        assert_eq!(n("socks5h://h:1080"), "socks5://h:1080");
        assert_eq!(
            n("https://t.me/socks?server=h&port=1080&user=a&pass=b"),
            "socks5://a:b@h:1080"
        );
        assert!(normalize_proxy("h").is_err());
        assert!(normalize_proxy("ftp://h:21").is_err());
        assert!(parse_proxy("1.2.3.4:1080:bob:pw").is_ok());
    }

    #[test]
    fn proxy_list_from_lines() {
        assert_eq!(proxy_list("1.2.3.4:8080").unwrap(), ["http://1.2.3.4:8080"]);
        assert_eq!(
            proxy_list("1.2.3.4:8080\n\n  \nsocks5://h:1080/\n").unwrap(),
            ["http://1.2.3.4:8080", "socks5://h:1080"]
        );
        assert!(proxy_list("").unwrap().is_empty());
        let e = proxy_list("h:1\nftp://user:secret@h:21").unwrap_err();
        assert!(e.contains('2') && !e.contains("secret"));
    }

    #[test]
    fn detects_the_alphabet() {
        assert_eq!(detect("Привет, мир"), "ru");
        assert_eq!(detect("Привіт, світе"), "uk");
        assert_eq!(detect("Hello, world"), "en");
        assert_eq!(detect("Открыть file"), "ru");
        assert_eq!(detect("123"), "en");
        assert_eq!(detect("你好世界"), "zh");
        assert_eq!(detect("こんにちは世界"), "ja");
        assert_eq!(detect("안녕하세요"), "ko");
    }

    #[test]
    fn a_pair_goes_direct_or_through_english() {
        assert_eq!(route("ru", "en").len(), 1);
        let two = route("de", "ru");
        assert_eq!((two[0].from, two[1].to), ("de", "ru"));
        assert_eq!(two[0].to, two[1].from);
        assert!(route("en", "ja").is_empty(), "no such model");
        assert!(route("pt", "en").is_empty());
        for (code, _) in LANGS {
            assert!(!lang_name(code).is_empty());
        }
    }

    #[test]
    fn target_never_equals_the_source() {
        assert_eq!(target_for("en", "ru"), "ru");
        assert_eq!(target_for("ru", "ru"), "en");
        assert_eq!(target_for("en", "en"), "ru");
        assert_eq!(target_for("de", "xx"), "ru");
    }

    #[test]
    fn a_release_finds_its_installer() {
        let json = serde_json::json!({
            "tag_name": "v0.1.0",
            "html_url": "https://github.com/x/y/releases/v0.1.0",
            "assets": [
                { "name": "Snapling-Setup.exe", "browser_download_url": "https://a/s.exe" },
                { "name": "Snapling-Setup.exe.sha256", "browser_download_url": "https://a/s.sha" },
            ],
        });
        let r = parse_release(&json).unwrap();
        assert_eq!(r.setup.unwrap().1, "https://a/s.sha");
        let bare = serde_json::json!({ "tag_name": "v1", "html_url": "https://h", "assets": [] });
        assert_eq!(parse_release(&bare).unwrap().setup, None);
        // A release from before the archive had its sum: a portable copy only shows the page.
        assert_eq!(parse_release(&json).unwrap().for_portable().setup, None);
    }

    #[test]
    fn linux_update_requires_matching_binary_and_checksum() {
        let Some(name) = linux_asset_name() else {
            return;
        };
        let mut json = serde_json::json!({
            "tag_name": "v1.2.2", "html_url": "https://github.com/MeowKusTrue/Snapling/releases/tag/v1.2.2",
            "assets": [{"name": name, "browser_download_url": "https://example/binary"}]
        });
        assert!(parse_release(&json).unwrap().linux.is_none());
        json["assets"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "name": format!("{name}.sha256"), "browser_download_url": "https://example/checksum"
            }));
        let release = parse_release(&json).unwrap();
        assert_eq!(
            release.linux,
            Some((
                "https://example/binary".into(),
                "https://example/checksum".into()
            ))
        );
        assert!(release.setup.is_none());
    }

    #[test]
    fn cancelled_download_does_not_start_network_request() {
        let progress = Progress::default();
        progress.cancel();
        let result = download_setup_with_proxy(
            &("invalid-url".into(), "invalid-checksum".into()),
            &std::env::temp_dir(),
            &progress,
            &[],
        );
        assert!(result.is_err());
        assert!(progress.is_cancelled());
    }

    #[test]
    fn versions_compare_as_numbers() {
        assert!(is_newer("v0.1.0", "0.0.1"));
        assert!(is_newer("0.0.10", "0.0.9"));
        assert!(!is_newer("v0.0.1", "0.0.1"));
        assert!(!is_newer("v0.0.1", "0.1.0"));
        assert!(is_newer("1.2.0", "1.2.0-rc1"));
        assert!(!is_newer("1.2.0-rc1", "1.2.0"));
        assert!(is_newer("1.2.0-rc2", "1.2.0-rc1"));
        assert!(is_newer("1.2.0-rc.10", "1.2.0-rc.2"));
        assert!(is_newer("1.2.0-rc10", "1.2.0-rc2"));
        assert!(!is_newer("1.2", "1.2.0"));
        assert!(is_newer("1.2.1", "1.2"));
    }

    #[test]
    fn glues_wrapped_lines_only() {
        assert_eq!(
            segments(
                "Auto-\nmatic save.\nЭто длинное предложение,\nкоторое перенеслось.\nФайл\nПравка"
            ),
            vec![
                "Automatic save.",
                "Это длинное предложение, которое перенеслось.",
                "Файл",
                "Правка"
            ]
        );
    }

    #[test]
    fn every_sentence_goes_alone() {
        let of = |s: &'static str| sentences(s);
        assert_eq!(
            of("The water is high. Please use the road! Why? Dr. Smith said so."),
            [
                "The water is high.",
                "Please use the road!",
                "Why?",
                "Dr. Smith said so."
            ]
        );
        assert_eq!(of("Version 1.5 is out"), ["Version 1.5 is out"]);
        assert_eq!(of("Он ушёл, т.е. Пётр."), ["Он ушёл, т.е. Пётр."]);
        assert_eq!(of("5. Начать. Wait... no"), ["5. Начать.", "Wait... no"]);
        assert_eq!(of("你好。再见。"), ["你好。", "再见。"]);
        assert_eq!(of(""), [""]);
    }

    #[test]
    fn long_text_is_cut_without_loss() {
        let text = "Первое предложение. ".repeat(60) + &"слово ".repeat(200);
        let cut = chunks(&text, CHUNK);
        assert!(cut.iter().all(|c| c.chars().count() <= CHUNK), "{cut:?}");
        assert_eq!(cut.join(" "), text.trim());
        assert!(cut[0].ends_with('.'));
    }

    #[test]
    fn hyphens_of_compounds_stay() {
        assert_eq!(
            one_line("кто-\nто из-\nза авто-\nмата"),
            "кто-то из-за автомата"
        );
        assert_eq!(one_line("по-\nрусски мес-\nто"), "по-русски место");
        assert_eq!(segments("• один\n• два").len(), 2);
    }

    #[test]
    fn wrapped_lines_make_a_paragraph_and_menus_do_not() {
        let line = |s: &str, x, y, w| (s.to_string(), [x, y, w, 20]);
        let lines = [
            line("This is a long line of running text", 10, 10, 320),
            line("that goes on here", 10, 34, 160),
            line("File", 500, 10, 40),
            line("Edit", 500, 34, 40),
        ];
        assert_eq!(paragraphs(&lines), [vec![0, 1], vec![2], vec![3]]);
        // Boxes hug the letters: the gap comes out as tall as the line.
        let tight = [
            ("The first column tells".to_string(), [261, 316, 173, 16]),
            ("about the weather. It".to_string(), [261, 345, 174, 15]),
            (".Open the settings".to_string(), [261, 374, 173, 16]),
        ];
        assert_eq!(paragraphs(&tight), [vec![0, 1], vec![2]]);
        assert!(literal("2.4.1,") && literal("v1.8.0") && !literal("2.4"));
        let chat = [
            line("The first message is a rather long one", 10, 10, 330),
            line("Then a second one, shorter", 10, 34, 250),
            line("A reply came later", 10, 58, 240),
        ];
        assert_eq!(paragraphs(&chat).last(), Some(&vec![2]));
    }

    #[test]
    fn each_paragraph_has_its_own_language() {
        let lines = ["Настройки", "Save file", "https://example.com/a", "42"].map(str::to_string);
        assert_eq!(plan(&lines, "ru"), [None, Some(("en", "ru")), None, None]);
        assert_eq!(plan(&lines[..1], "ru"), [Some(("ru", "en"))]);
        assert_eq!(detect("Настройки пріложения"), "ru");
        assert_eq!(detect("Привіт"), "uk");
        assert_eq!(one_line("Нью-\nЙорк"), "Нью-Йорк");
    }

    #[test]
    fn online_requests_keep_the_key_out_of_the_url() {
        for service in [Online::Deepl, Online::Yandex, Online::Google] {
            let (url, (_, auth), body) =
                request(service, " sec:fx\n", "привет", "ru", "en").unwrap();
            assert!(auth.ends_with("sec:fx"), "{auth}");
            assert!(
                !url.contains("sec") && !body.contains("sec"),
                "{url} {body}"
            );
            assert!(body.contains("привет"), "{body}");
        }
        assert!(request(Online::Off, "k", "t", "ru", "en").is_none());
    }

    #[test]
    fn long_text_goes_in_pieces_and_comes_back_whole() {
        let line = "слово ".repeat(150);
        let text = format!("Первая\nВторая\n\n{line}\nПоследняя");
        let got = batches(&text, 500);
        assert_eq!(got.len(), 3, "{got:?}");
        assert_eq!(got.join("\n"), text);
        let sent: Vec<_> = got.iter().flat_map(|b| chunks(b, 500)).collect();
        assert!(sent.iter().all(|p| p.chars().count() <= 500), "{sent:?}");
        assert_eq!(sent.len(), 4);
    }

    #[test]
    fn mymemory_errors_are_not_taken_for_a_translation() {
        let j = |status: serde_json::Value, text: &str, quota: bool| {
            serde_json::json!({ "responseData": { "translatedText": text },
                "responseStatus": status, "quotaFinished": quota })
        };
        assert_eq!(mymemory_reply(&j(200.into(), "hi", false)).unwrap(), "hi");
        assert!(mymemory_reply(&j("403".into(), "QUERY LENGTH LIMIT", false)).is_err());
        let spent = mymemory_reply(&j(429.into(), "MYMEMORY WARNING", true)).unwrap_err();
        assert!(spent.contains("MyMemory"), "{spent}");
    }

    /// Sends two harmless lines: `cargo test -p snapling-translate mymemory_live -- --ignored`.
    #[test]
    #[ignore]
    fn mymemory_live() {
        let text = format!("Файл не найден\n{}", "Настройки сохранены. ".repeat(40));
        let got = online(Online::Mymemory, "", &text, "ru", "en", &[]).unwrap();
        println!("{got}");
        assert!(got.starts_with("File not found\n"), "{got}");
    }

    #[test]
    fn online_replies_are_read() {
        let flat = serde_json::json!({ "translations": [{ "text": "hi" }] });
        let google =
            serde_json::json!({ "data": { "translations": [{ "translatedText": "hi" }] } });
        assert_eq!(reply(Online::Deepl, &flat).as_deref(), Some("hi"));
        assert_eq!(reply(Online::Yandex, &flat).as_deref(), Some("hi"));
        assert_eq!(reply(Online::Google, &google).as_deref(), Some("hi"));
        assert_eq!(reply(Online::Google, &flat), None);
    }

    #[test]
    fn notes_come_in_the_language_of_the_window() {
        let body = "<!-- important -->\n## Русский\n- **Новое** меню\n- Меньше `ошибок`\n## English\n* New menu\n\n**Full Changelog**: https://x";
        assert_eq!(release_notes(body, true), ["Новое меню", "Меньше ошибок"]);
        assert_eq!(release_notes(body, false), ["New menu"]);
        assert_eq!(
            release_notes("## What's Changed\n* a\n* b", true),
            ["a", "b"]
        );
        assert!(release_notes("**Full Changelog**: https://x", true).is_empty());
        assert!(is_important(body) && !is_important(""));
    }

    #[test]
    fn deepl_host_by_key_plan() {
        assert_eq!(deepl_host("abc:fx"), "api-free.deepl.com");
        assert_eq!(deepl_host("abc"), "api.deepl.com");
    }

    #[test]
    fn urls_and_hashes_cover_all_files() {
        for d in &DIRECTIONS {
            for f in FILES {
                assert_eq!(d.sha256(f).len(), 64);
                assert!(
                    d.url(f)
                        .starts_with("https://huggingface.co/Xenova/opus-mt-")
                );
            }
        }
        assert!(
            DIRECTIONS[0]
                .url("encoder_model_quantized.onnx")
                .ends_with("/resolve/main/onnx/encoder_model_quantized.onnx")
        );
    }

    /// Network, ~100 MB per direction:
    /// `SNAP_MODELS=<dir> cargo test --release -p snapling-translate pairs_translate -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn pairs_translate() {
        let models = PathBuf::from(std::env::var("SNAP_MODELS").expect("SNAP_MODELS"));
        for (from, to, text) in [
            (
                "ru",
                "en",
                "Сохранить снимок экрана в папку.
Отмена",
            ),
            (
                "en",
                "ru",
                "Save the screenshot to a folder.
Cancel",
            ),
            ("de", "ru", "Der Bildschirm wurde gespeichert."),
            ("en", "zh", "Save the screenshot to a folder."),
            ("zh", "en", "保存屏幕截图。"),
            ("ja", "en", "画面を保存しました。"),
            ("ko", "en", "화면을 저장했습니다."),
        ] {
            let mut text = text.to_string();
            let t0 = std::time::Instant::now();
            for d in route(from, to) {
                download(&models, d, &[], &Progress::default()).unwrap();
                text = Model::load(&models, d)
                    .unwrap()
                    .translate(&text, &|| false)
                    .unwrap();
            }
            println!("{from}-{to} {:?}: {text}", t0.elapsed());
            assert!(!text.is_empty());
        }
    }
}

#[cfg(test)]
mod place_tests {
    /// What keeping the models and the translations saves:
    /// `SNAP_MODELS=<models dir> cargo test --release -p snapling-translate kept_models -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn kept_models_live() {
        let dir = std::path::PathBuf::from(std::env::var("SNAP_MODELS").expect("SNAP_MODELS"));
        let time = |name: &str, work: &dyn Fn()| {
            let t0 = std::time::Instant::now();
            work();
            println!("{name}: {:?}", t0.elapsed());
        };
        let blank = vec![255; 800 * 400 * 4];
        let read = || {
            super::paddle::recognize_boxes(&dir, &blank, 800, 400, &|| false).unwrap();
        };
        time("read, models loaded", &read);
        time("read, models kept", &read);
        let translate = |text: &str| {
            super::translate_lines(&dir, &[text.to_string()], "ru", &|| false).unwrap();
        };
        time("text, model loaded", &|| translate("Save the file now"));
        time("text, model kept", &|| translate("Open the file now"));
        time("text, known", &|| translate("Open the file now"));
    }

    /// `SNAP_MODELS=<models dir> cargo test -p snapling-translate translate_lines -- --ignored`
    #[test]
    #[ignore]
    fn translate_lines_keeps_one_result_per_line() {
        let dir = std::path::PathBuf::from(std::env::var("SNAP_MODELS").expect("SNAP_MODELS"));
        let lines = ["Save file".to_string(), "Open settings".to_string()];
        let got = super::translate_lines(&dir, &lines, "ru", &|| false).unwrap();
        println!("{got:?}");
        assert_eq!(got.len(), 2);
        assert!(
            got.iter()
                .all(|s| s.chars().any(|c| ('а'..='я').contains(&c)))
        );
    }
}

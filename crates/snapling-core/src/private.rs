//! Private data in OCR lines: boxes to hide. Pure text matching, no OS code.

type Span = (usize, usize);

/// `lines`: text and its box `[x, y, w, h]` in shot pixels. Boxes to cover, same units.
/// A match inside a line gets a sub-box by character offsets (monospace guess).
pub fn find(lines: &[(String, [u32; 4])]) -> Vec<[f32; 4]> {
    let mut out = Vec::new();
    for (text, [x, y, w, h]) in lines {
        let c: Vec<char> = text.chars().collect();
        if c.is_empty() {
            continue;
        }
        let (x, y, w, h) = (*x as f32, *y as f32, *w as f32, *h as f32);
        let k = w / c.len() as f32;
        for (s, e) in spans(&c) {
            let (a, b) = if (e - s) * 5 >= c.len() * 4 {
                (0.0, w)
            } else {
                ((s as f32 - 1.0).max(0.0) * k, ((e + 1) as f32 * k).min(w))
            };
            out.push([x + a, y, b - a, h]);
        }
    }
    out
}

/// Translation moves words around: a box touching a translated patch covers all of it.
/// Both as `[x, y, w, h]`.
pub fn cover(boxes: &mut Vec<[f32; 4]>, patches: &[[f32; 4]]) {
    let touches = |a: &[f32; 4], b: &[f32; 4]| {
        a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3]
    };
    let hit: Vec<[f32; 4]> = patches
        .iter()
        .filter(|p| boxes.iter().any(|b| touches(b, p)))
        .copied()
        .collect();
    boxes.extend(hit);
}

fn spans(c: &[char]) -> Vec<Span> {
    let mut v = Vec::new();
    let toks = tokens(c);
    for &(s, e) in &toks {
        let t = &c[s..e];
        if email(t) || secret(t) || ipv4(t) {
            v.push((s, e));
        }
    }
    numbers(c, &mut v);
    iban(c, &toks, &mut v);
    labels(c, &mut v);
    v.sort_unstable();
    let mut merged: Vec<Span> = Vec::new();
    for (s, e) in v {
        match merged.last_mut() {
            Some(l) if s <= l.1 => l.1 = l.1.max(e),
            _ => merged.push((s, e)),
        }
    }
    merged
}

fn tokens(c: &[char]) -> Vec<Span> {
    let mut v = Vec::new();
    let mut i = 0;
    while i < c.len() {
        if c[i].is_whitespace() {
            i += 1;
            continue;
        }
        let s = i;
        while i < c.len() && !c[i].is_whitespace() {
            i += 1;
        }
        let (mut a, mut b) = (s, i);
        while a < b && "([{<\"'`,".contains(c[a]) {
            a += 1;
        }
        while b > a && ")]}>\"'`,;:.!?".contains(c[b - 1]) {
            b -= 1;
        }
        if a < b {
            v.push((a, b));
        }
    }
    v
}

fn email(t: &[char]) -> bool {
    let Some(at) = t.iter().position(|&c| c == '@') else {
        return false;
    };
    let (l, d) = (&t[..at], &t[at + 1..]);
    !l.is_empty()
        && d.contains(&'.')
        && l.iter()
            .all(|c| c.is_alphanumeric() || "._%+-".contains(*c))
        && d.iter().all(|c| c.is_alphanumeric() || ".-".contains(*c))
        && d.rsplit(|&c| c == '.')
            .next()
            .is_some_and(|tld| tld.len() >= 2 && tld.iter().all(|c| c.is_alphabetic()))
}

fn ipv4(t: &[char]) -> bool {
    let end = t
        .iter()
        .position(|&c| c == ':' || c == '/')
        .unwrap_or(t.len());
    let s: String = t[..end].iter().collect();
    let p: Vec<&str> = s.split('.').collect();
    p.len() == 4
        && p.iter().all(|x| {
            (1..=3).contains(&x.len())
                && x.bytes().all(|b| b.is_ascii_digit())
                && x.parse::<u16>().is_ok_and(|n| n <= 255)
        })
}

fn keyish(s: &str) -> bool {
    s.chars()
        .all(|c| c.is_ascii_alphanumeric() || "_-+=".contains(c))
}

fn secret(t: &[char]) -> bool {
    let s: String = t.iter().collect();
    let prefixed = ["sk-", "ghp_", "gho_", "github_pat_", "xoxb-", "xoxp-"]
        .iter()
        .any(|p| s.starts_with(p));
    if prefixed && s.len() >= 20 && keyish(&s) {
        return true;
    }
    if s.len() == 20
        && s.starts_with("AKIA")
        && s[4..]
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    {
        return true;
    }
    if s.starts_with("eyJ") {
        let p: Vec<&str> = s.split('.').collect();
        if p.len() == 3 && p.iter().all(|x| !x.is_empty() && keyish(x)) {
            return true;
        }
    }
    let uuid = s.len() == 36 && [8, 13, 18, 23].iter().all(|&i| s.as_bytes()[i] == b'-');
    s.len() >= 32
        && keyish(&s)
        && !uuid
        && s.chars().any(|c| c.is_ascii_digit())
        && s.chars().any(|c| c.is_ascii_alphabetic())
}

fn luhn(digits: &[u32]) -> bool {
    let sum: u32 = digits
        .iter()
        .rev()
        .enumerate()
        .map(|(i, &d)| {
            if i % 2 == 1 {
                let d = d * 2;
                if d > 9 { d - 9 } else { d }
            } else {
                d
            }
        })
        .sum();
    sum.is_multiple_of(10)
}

/// The first stretch of whole digit groups, 13-19 digits joined by spaces or dashes, that passes Luhn.
fn card_span(run: &[char]) -> Option<(usize, usize)> {
    let mut groups = Vec::new();
    let mut k = 0;
    while k < run.len() {
        if run[k].is_ascii_digit() {
            let s = k;
            while k < run.len() && run[k].is_ascii_digit() {
                k += 1;
            }
            groups.push((s, k));
        } else {
            k += 1;
        }
    }
    for a in 0..groups.len() {
        let mut digits = Vec::new();
        for b in a..groups.len() {
            if b > a
                && !run[groups[b - 1].1..groups[b].0]
                    .iter()
                    .all(|c| " -".contains(*c))
            {
                break;
            }
            digits.extend(
                run[groups[b].0..groups[b].1]
                    .iter()
                    .filter_map(|c| c.to_digit(10)),
            );
            if digits.len() > 19 {
                break;
            }
            if digits.len() >= 13 && luhn(&digits) {
                return Some((groups[a].0, groups[b].1));
            }
        }
    }
    None
}

/// Cards (Luhn) and phones: digit runs joined by spaces, dashes, brackets.
fn numbers(c: &[char], out: &mut Vec<Span>) {
    let mut i = 0;
    while i < c.len() {
        let starts = c[i].is_ascii_digit()
            || (matches!(c[i], '+' | '(') && c.get(i + 1).is_some_and(char::is_ascii_digit));
        if !starts || (i > 0 && c[i - 1].is_alphanumeric()) {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < c.len() && (c[j].is_ascii_digit() || " -()".contains(c[j])) {
            j += 1;
        }
        while matches!(c[j - 1], ' ' | '-' | '(') {
            j -= 1;
        }
        let run = &c[i..j];
        let digits: Vec<u32> = run.iter().filter_map(|c| c.to_digit(10)).collect();
        let groups: Vec<usize> = run
            .split(|c| !c.is_ascii_digit())
            .map(<[char]>::len)
            .filter(|&n| n > 0)
            .collect();
        if let Some((a, b)) = card_span(run) {
            out.push((i + a, i + b));
            i += b;
            continue;
        }
        let dated = run[0] != '+'
            && digits.len() <= 10
            && run.split(|c| !c.is_ascii_digit()).any(|g| {
                g.len() == 4 && (g.starts_with(&['1', '9']) || g.starts_with(&['2', '0']))
            })
            && groups.iter().filter(|&&n| n <= 2).count() >= 2;
        let ru = digits.len() == 11 && matches!(digits[0], 7 | 8);
        let phone = (10..=15).contains(&digits.len())
            && (run[0] == '+' || groups.len() > 1 || ru)
            && !dated;
        if phone {
            out.push((i, j));
        }
        i = j;
    }
}

fn iban_ok(s: &str) -> bool {
    let b = s.as_bytes();
    if !(15..=34).contains(&b.len()) {
        return false;
    }
    if !b
        .iter()
        .all(|c| c.is_ascii_digit() || c.is_ascii_uppercase())
    {
        return false;
    }
    b[4..].iter().chain(&b[..4]).fold(0u32, |r, &ch| {
        if ch.is_ascii_digit() {
            (r * 10 + u32::from(ch - b'0')) % 97
        } else {
            (r * 100 + u32::from(ch - b'A') + 10) % 97
        }
    }) == 1
}

/// Country code + check digits, then groups of up to four; mod-97 keeps ordinary words out.
fn iban(c: &[char], toks: &[Span], out: &mut Vec<Span>) {
    for (n, &(s, e)) in toks.iter().enumerate() {
        let t = &c[s..e];
        if t.len() < 4
            || !t[..2].iter().all(char::is_ascii_uppercase)
            || !t[2..4].iter().all(char::is_ascii_digit)
        {
            continue;
        }
        let mut acc: String = t.iter().collect();
        let mut best = iban_ok(&acc).then_some(e);
        for &(s2, e2) in &toks[n + 1..] {
            let g = &c[s2..e2];
            if g.len() > 4 || acc.len() + g.len() > 34 {
                break;
            }
            if !g
                .iter()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
            {
                break;
            }
            acc.extend(g);
            if iban_ok(&acc) {
                best = Some(e2);
            }
        }
        if let Some(end) = best {
            out.push((s, end));
        }
    }
}

const LABELS: [&str; 10] = [
    "пароль",
    "password",
    "passwd",
    "pwd",
    "token",
    "токен",
    "secret",
    "api key",
    "apikey",
    "api_key",
];

/// Text after «пароль:», «token=» and the like, to the end of the line.
fn labels(c: &[char], out: &mut Vec<Span>) {
    let low: Vec<char> = c
        .iter()
        .map(|c| c.to_lowercase().next().unwrap_or(*c))
        .collect();
    for label in LABELS {
        let l: Vec<char> = label.chars().collect();
        for i in 0..low.len() {
            if !low[i..].starts_with(&l) {
                continue;
            }
            let mut j = i + l.len();
            while low.get(j) == Some(&' ') {
                j += 1;
            }
            if !matches!(low.get(j), Some(':' | '=')) {
                continue;
            }
            j += 1;
            while low.get(j) == Some(&' ') {
                j += 1;
            }
            if j < c.len() {
                out.push((j, c.len()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(s: &str) -> bool {
        !spans(&s.chars().collect::<Vec<_>>()).is_empty()
    }

    fn part(s: &str) -> String {
        let c: Vec<char> = s.chars().collect();
        spans(&c)
            .iter()
            .map(|&(a, b)| c[a..b].iter().collect::<String>())
            .collect()
    }

    #[test]
    fn emails() {
        assert_eq!(part("write to john.doe@mail.ru now"), "john.doe@mail.ru");
        assert!(!hit("@username and a@b and x@y.z"));
    }

    #[test]
    fn phones() {
        assert!(hit("+7 (999) 123-45-67"));
        assert!(hit("8 999 123 45 67"));
        assert!(hit("+1 555 123 4567"));
        assert!(!hit("1234567890"));
        assert!(!hit("2024-01-15 10:30"));
        assert!(!hit("2024-01-15 10"));
        assert!(!hit("01-15-2024 10"));
        assert!(!hit("version 12 345"));
    }

    #[test]
    fn cards() {
        assert_eq!(part("card 4111 1111 1111 1111 ok"), "4111 1111 1111 1111");
        assert!(hit("4111-1111-1111-1111"));
        assert!(!hit("4111 1111 1111 1112"));
    }

    #[test]
    fn ibans() {
        assert_eq!(
            part("IBAN DE89 3704 0044 0532 0130 00 end"),
            "DE89 3704 0044 0532 0130 00"
        );
        assert!(hit("GB82WEST12345698765432"));
        assert!(!hit("DE89 3704 0044 0532 0130 02"));
        assert!(!hit("AB12 cd"));
        assert!(!iban_ok("DE89\u{e9}3704004405320130"));
        assert!(!iban_ok("de89370400440532013000"));
    }

    #[test]
    fn card_inside_a_longer_run() {
        assert_eq!(
            part("pay 12 4111 1111 1111 1111 now"),
            "4111 1111 1111 1111"
        );
        assert_eq!(part("4111 1111 1111 1111 99 7"), "4111 1111 1111 1111");
        assert!(!hit("1234 5678 9012 3456 7890 12"));
    }

    #[test]
    fn russian_phone_without_separators() {
        assert!(hit("call 89161234567 now"));
        assert!(hit("79161234567"));
        assert!(!hit("id 59161234567"));
        assert!(hit("+7 916 123 45 67"));
        assert!(hit("+1999 12 12 4567"));
    }

    #[test]
    fn ips() {
        assert!(hit("host 192.168.1.10:8080"));
        assert!(!hit("version 1.2.3"));
        assert!(!hit("300.1.1.1"));
    }

    #[test]
    fn keys() {
        assert!(hit("sk-abcdefghijklmnopqrstuvwx"));
        assert!(hit("ghp_abcdefghijklmnopqrstuvwxyz0123456789"));
        assert!(hit("github_pat_11ABCDEFG0abcdefghijkl"));
        assert!(hit("xoxb-1234567890-abcdefghijkl"));
        assert!(hit("AKIAIOSFODNN7EXAMPLE"));
        assert!(hit("eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0In0.abc_def-123"));
        assert!(hit("d41d8cd98f00b204e9800998ecf8427e"));
        assert!(!hit("123e4567-e89b-12d3-a456-426614174000"));
        assert!(!hit("internationalizationlocalizationwords"));
        assert!(!hit("sk-short"));
    }

    #[test]
    fn labels_hide_the_value() {
        assert_eq!(part("Пароль: hunter2"), "hunter2");
        assert_eq!(part("token = abc"), "abc");
        assert!(!hit("password reset"));
        assert!(!hit("password:"));
    }

    #[test]
    fn sub_box_is_proportional() {
        let line = (
            "0123456789 a@bc.de 0123456789".to_string(),
            [100, 20, 290, 10],
        );
        let b = find(&[line]);
        assert_eq!(b.len(), 1);
        assert!(b[0][0] > 100.0 && b[0][0] + b[0][2] < 390.0, "{b:?}");
        let whole = find(&[("a@bc.de".to_string(), [0, 0, 70, 10])]);
        assert_eq!(whole[0], [0.0, 0.0, 70.0, 10.0]);
    }
}

//! Shot upload by the user's explicit click: Imgur anonymous or a ShareX-style server.

use crate::{agent_for, through};
use snapling_core::config::{Upload, UploadHost};
use snapling_core::i18n::{t, tf};
use std::time::Duration;

const BOUNDARY: &str = "----SnaplingUpload7d4a1f";
const IMGUR: &str = "https://api.imgur.com/3/image";

fn multipart(field: &str, png: &[u8]) -> Vec<u8> {
    let mut body = format!(
        "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{field}\"; filename=\"shot.png\"\r\nContent-Type: image/png\r\n\r\n"
    )
    .into_bytes();
    body.extend_from_slice(png);
    body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
    body
}

/// `data.url`-style path into JSON; a plain-text reply that is a link is the link itself.
fn link_in(reply: &str, path: &str) -> Option<String> {
    let text = reply.trim();
    if text.starts_with("http") && !text.contains(char::is_whitespace) {
        return Some(text.to_string());
    }
    let json: serde_json::Value = serde_json::from_str(text).ok()?;
    let mut v = &json;
    for key in path.split('.').filter(|k| !k.is_empty()) {
        v = match key.parse::<usize>() {
            Ok(i) if v.is_array() => &v[i],
            _ => &v[key],
        };
    }
    v.as_str()
        .filter(|s| s.starts_with("http"))
        .map(str::to_string)
}

/// The body piece by piece: `watch` gets the percent handed over and stops it with `false`.
struct Watched<'a> {
    body: &'a [u8],
    at: usize,
    watch: &'a mut dyn FnMut(u8) -> bool,
}

impl std::io::Read for Watched<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = buf.len().min(16 * 1024).min(self.body.len() - self.at);
        if !(self.watch)(((self.at + n) * 100 / self.body.len().max(1)) as u8) {
            return Err(std::io::Error::other("cancelled"));
        }
        buf[..n].copy_from_slice(&self.body[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

/// Sends `png` to the host. Errors never contain the secret, the proxy or the reply.
pub fn upload(
    png: &[u8],
    cfg: &Upload,
    secret: Option<&str>,
    proxies: &[String],
    watch: &mut dyn FnMut(u8) -> bool,
) -> Result<String, String> {
    let (url, field, path, auth) = match cfg.host {
        UploadHost::Off => return Err(t("Загрузка выключена").into()),
        UploadHost::Imgur => (
            IMGUR,
            "image",
            "data.link",
            Some(format!(
                "Client-ID {}",
                secret.ok_or(t("Нет Client-ID Imgur"))?
            )),
        ),
        UploadHost::Custom => {
            if !cfg.url.starts_with("http") {
                return Err(t("Не задан адрес сервера").into());
            }
            let field = match cfg.field.trim() {
                "" => "file",
                f => f,
            };
            (
                cfg.url.as_str(),
                field,
                cfg.link_path.as_str(),
                secret
                    .filter(|s| !s.is_empty())
                    .map(|s| format!("Bearer {s}")),
            )
        }
    };
    let body = multipart(field, png);
    let resp = through(proxies, false, |via| {
        let mut req = agent_for(via, Some(Duration::from_secs(30)))
            .post(url)
            .content_type(format!("multipart/form-data; boundary={BOUNDARY}"))
            // Without it a reader goes chunked, which not every server takes.
            .header("Content-Length", body.len().to_string());
        if let Some(a) = &auth {
            req = req.header("Authorization", a);
        }
        req.send(ureq::SendBody::from_reader(&mut Watched {
            body: &body,
            at: 0,
            watch: &mut *watch,
        }))
    })?;
    let mut resp = match resp {
        Ok(r) => r,
        Err(ureq::Error::StatusCode(401 | 403)) => return Err(t("ключ не подходит").into()),
        Err(ureq::Error::StatusCode(429)) => {
            return Err(t("слишком много запросов, попробуйте позже").into());
        }
        Err(ureq::Error::StatusCode(c)) => return Err(tf("ошибка сервера {c}", &[("c", &c)])),
        Err(_) if !proxies.is_empty() => return Err(t("нет связи через прокси").into()),
        Err(_) => return Err(t("нет связи").into()),
    };
    let text = resp
        .body_mut()
        .read_to_string()
        .map_err(|_| t("неожиданный ответ").to_string())?;
    link_in(&text, path).ok_or_else(|| t("в ответе нет ссылки").into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multipart_wraps_the_file() {
        let body = multipart("file", b"PNG");
        let s = String::from_utf8(body).unwrap();
        assert!(s.starts_with(&format!("--{BOUNDARY}\r\n")));
        assert!(s.contains(
            "name=\"file\"; filename=\"shot.png\"\r\nContent-Type: image/png\r\n\r\nPNG\r\n"
        ));
        assert!(s.ends_with(&format!("\r\n--{BOUNDARY}--\r\n")));
    }

    #[test]
    fn a_cancelled_body_stops() {
        use std::io::Read;
        let body = [7u8; 40_000];
        let mut seen = Vec::new();
        let mut watch = |pct: u8| {
            seen.push(pct);
            pct < 80
        };
        let mut r = Watched {
            body: &body,
            at: 0,
            watch: &mut watch,
        };
        let mut buf = [0u8; 16 * 1024];
        assert_eq!(r.read(&mut buf).unwrap(), buf.len());
        assert!(r.read(&mut buf).is_err());
        assert_eq!(seen, [40, 81]);
    }

    #[test]
    fn links_are_found() {
        assert_eq!(
            link_in(
                r#"{"data":{"link":"https://i.imgur.com/a.png"}}"#,
                "data.link"
            )
            .as_deref(),
            Some("https://i.imgur.com/a.png")
        );
        assert_eq!(
            link_in(r#"{"files":[{"url":"https://x.io/1"}]}"#, "files.0.url").as_deref(),
            Some("https://x.io/1")
        );
        assert_eq!(
            link_in("https://x.io/2\n", "url").as_deref(),
            Some("https://x.io/2")
        );
        assert_eq!(link_in(r#"{"url":"ftp://x"}"#, "url"), None);
        assert_eq!(link_in("error page", "url"), None);
    }
}

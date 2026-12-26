use super::*;

/// Button of the update card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateAsk {
    /// Download the version that was found.
    Get,
    Later,
    Skip,
    Cancel,
    Restart,
    OnExit,
    Retry,
    /// Page of the release.
    Page,
    /// Close: the version stays in the tray menu.
    Close,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateStyle {
    Primary,
    Plain,
    /// Text without a plate.
    Quiet,
}

/// The card in the corner; one card goes through every step of an update.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UpdateCard {
    pub title: String,
    pub sub: String,
    /// What is new, as a list; `more` more are on the page.
    pub news: Vec<String>,
    pub more: String,
    /// A paragraph in place of the list.
    pub text: String,
    /// Part done, and the lines on the left and on the right above the bar.
    pub bar: Option<(f32, String, String)>,
    pub buttons: Vec<(UpdateAsk, String, UpdateStyle)>,
}

const W: f32 = 352.0;
const PAD: f32 = 16.0;
const GAP: f32 = 14.0;
const BUTTON: f32 = 34.0;
/// Room around the card for its shadow.
pub const UPDATE_SHADOW: f32 = 32.0;
const CARD: [u8; 4] = [0x18, 0x18, 0x1B, 255];
const HAIR: [u8; 4] = [255, 255, 255, 26];
const FG: [u8; 4] = [0xED, 0xED, 0xEF, 255];
const SOFT: [u8; 4] = [0xD4, 0xD4, 0xD8, 255];
const MUTED: [u8; 4] = [0xA1, 0xA1, 0xAA, 255];
const PLATE: [u8; 4] = [255, 255, 255, 20];
const OVER: [u8; 4] = [255, 255, 255, 33];

struct Placed {
    /// Top of the list, the paragraph and the bar.
    body: f32,
    news: Vec<Vec<String>>,
    text: Vec<String>,
    more: Option<Rect>,
    bar: f32,
    buttons: Vec<(UpdateAsk, Rect)>,
    height: f32,
}

/// Everything in pixels of the window, the shadow included.
fn place(c: &UpdateCard, s: f32) -> Placed {
    let f = fonts();
    let m = UPDATE_SHADOW * s;
    let (left, inner) = (m + PAD * s, (W - PAD * 2.0) * s);
    let px = 13.0 * s;
    let news: Vec<Vec<String>> = c
        .news
        .iter()
        .map(|n| dialog::wrap(&f.regular, n, px, inner - 15.0 * s))
        .collect();
    let text = if c.text.is_empty() {
        Vec::new()
    } else {
        dialog::wrap(&f.regular, &c.text, px, inner)
    };
    let body = m + (PAD + 38.0 + GAP) * s;
    let mut y = body;
    for lines in &news {
        y += (lines.len() as f32 * 18.0 + 8.0) * s;
    }
    if !news.is_empty() {
        y += (GAP - 8.0) * s;
    }
    let more = (!c.more.is_empty()).then(|| {
        let w = text_w(&f.regular, &c.more, 12.0 * s);
        let at = r(left, y - 2.0 * s, w, 20.0 * s);
        y += (16.0 + GAP) * s;
        at
    });
    if !text.is_empty() {
        y += (text.len() as f32 * 18.0 + GAP) * s;
    }
    let bar = y;
    if c.bar.is_some() {
        y += (28.0 + GAP) * s;
    }
    // Long labels share the line by their length.
    let pad = 14.0 * s;
    let gap = 8.0 * s;
    let wide: Vec<f32> = c
        .buttons
        .iter()
        .map(|b| text_w(&f.regular, &b.1, px) + pad * 2.0)
        .collect();
    let room = inner - gap * (wide.len().max(1) - 1) as f32;
    let k = (room / wide.iter().sum::<f32>().max(1.0)).min(1.0);
    let mut x = left;
    let mut buttons: Vec<(UpdateAsk, Rect)> = c
        .buttons
        .iter()
        .zip(&wide)
        .map(|(b, w)| {
            let at = r(x, y, w * k, BUTTON * s);
            x += w * k + gap;
            (b.0, at)
        })
        .collect();
    if !buttons.is_empty() {
        y += BUTTON * s;
    }
    let cross = r(m + (W - PAD - 30.0) * s, m + PAD * s, 30.0 * s, 30.0 * s);
    buttons.push((UpdateAsk::Close, cross));
    Placed {
        body,
        news,
        text,
        more,
        bar,
        buttons,
        height: y + PAD * s - m,
    }
}

pub fn update_size(c: &UpdateCard, s: f32) -> (u32, u32) {
    let side = |v: f32| (v + UPDATE_SHADOW * 2.0 * s).ceil() as u32;
    (side(W * s), side(place(c, s).height))
}

pub fn update_at(c: &UpdateCard, s: f32, p: Point) -> Option<UpdateAsk> {
    let at = place(c, s);
    if at.more.is_some_and(|m| m.contains(p)) {
        return Some(UpdateAsk::Page);
    }
    at.buttons
        .iter()
        .find(|(_, b)| b.contains(p))
        .map(|(a, _)| *a)
}

/// The card into a transparent BGRA buffer, premultiplied.
pub fn draw_update(pm: &mut PixmapMut<'_>, c: &UpdateCard, s: f32, hover: Option<UpdateAsk>) {
    let f = fonts();
    let id = Transform::identity();
    let at = place(c, s);
    let m = UPDATE_SHADOW * s;
    let (w, left) = (W * s, m + PAD * s);
    let right = m + w - PAD * s;
    let fill = |pm: &mut PixmapMut<'_>, p: Option<Path>, c: [u8; 4]| {
        if let Some(p) = p {
            pm.fill_path(&p, &paint(c), FillRule::Winding, id, None);
        }
    };
    if let Some(mut layer) = Pixmap::new(pm.width(), pm.height()) {
        if let Some(p) = rrect(m, m + 8.0 * s, w, at.height, 16.0 * s) {
            layer.fill_path(&p, &paint([0, 0, 0, 115]), FillRule::Winding, id, None);
        }
        annotate::box_blur(&mut layer, (8.0 * s) as usize);
        let plain = tiny_skia::PixmapPaint::default();
        pm.draw_pixmap(0, 0, layer.as_ref(), &plain, id, None);
    }
    if let Some(p) = rrect(m + 0.5, m + 0.5, w - 1.0, at.height - 1.0, 16.0 * s) {
        pm.fill_path(&p, &paint(CARD), FillRule::Winding, id, None);
        pm.stroke_path(&p, &paint(HAIR), &stroke(1.0), id, None);
    }
    let top = m + PAD * s;
    let logo = [ORANGE[0], ORANGE[1], ORANGE[2], 36];
    fill(pm, rrect(left, top, 36.0 * s, 36.0 * s, 10.0 * s), logo);
    let (cx, cy) = (left + 18.0 * s, top + 18.0 * s);
    icon(pm, &SELECT, cx, cy, 20.0 * s, ORANGE);
    let tx = left + 48.0 * s;
    let room = right - 38.0 * s - tx;
    let title = fit_text(&f.semibold, &c.title, 15.0 * s, room);
    text(pm, &f.semibold, &title, tx, top + 10.0 * s, 15.0 * s, FG);
    let sub = fit_text(&f.regular, &c.sub, 12.0 * s, room);
    text(pm, &f.regular, &sub, tx, top + 30.0 * s, 12.0 * s, MUTED);

    let mut y = at.body;
    for lines in &at.news {
        let dot = PathBuilder::from_circle(left + 2.5 * s, y + 9.0 * s, 2.5 * s);
        fill(pm, dot, ORANGE);
        for line in lines {
            let tx = left + 15.0 * s;
            text(pm, &f.regular, line, tx, y + 9.0 * s, 13.0 * s, SOFT);
            y += 18.0 * s;
        }
        y += 8.0 * s;
    }
    if let Some(b) = at.more {
        let c2 = if hover == Some(UpdateAsk::Page) {
            FG
        } else {
            ORANGE
        };
        let cy = b.top as f32 + b.height as f32 / 2.0;
        text(pm, &f.regular, &c.more, left, cy, 12.0 * s, c2);
        y = b.bottom() as f32 + (GAP - 2.0) * s;
    } else if !at.news.is_empty() {
        y += (GAP - 8.0) * s;
    }
    for line in &at.text {
        text(pm, &f.regular, line, left, y + 9.0 * s, 13.0 * s, SOFT);
        y += 18.0 * s;
    }
    if let Some((part, l, rt)) = &c.bar {
        let cy = at.bar + 8.0 * s;
        text(pm, &f.regular, l, left, cy, 12.0 * s, MUTED);
        let rw = text_w(&f.mono, rt, 12.0 * s);
        text(pm, &f.mono, rt, right - rw, cy, 12.0 * s, FG);
        let (y, h, w) = (at.bar + 24.0 * s, 4.0 * s, right - left);
        fill(pm, rrect(left, y, w, h, h / 2.0), PLATE);
        let done = w * part.clamp(0.0, 1.0);
        if done > 0.0 {
            fill(pm, rrect(left, y, done.max(h), h, h / 2.0), ORANGE);
        }
    }
    for (ask, b) in &at.buttons {
        let on = hover == Some(*ask);
        let (cx, cy) = (
            b.left as f32 + b.width as f32 / 2.0,
            b.top as f32 + b.height as f32 / 2.0,
        );
        let own = c.buttons.iter().find(|o| o.0 == *ask);
        let is_cross = b.top as f32 <= top + 1.0;
        let Some((_, label, style)) = own.filter(|_| !is_cross) else {
            if on {
                fill(pm, rr(*b, 8.0 * s), PLATE);
            }
            let c = if on { FG } else { MUTED };
            icon(pm, icon_data(Button::Cancel), cx, cy, 16.0 * s, c);
            continue;
        };
        let (plate, ink) = match style {
            UpdateStyle::Primary if on => ([0xFF, 0xA0, 0x4D, 255], CARD),
            UpdateStyle::Primary => (ORANGE, CARD),
            UpdateStyle::Plain => (if on { OVER } else { PLATE }, FG),
            UpdateStyle::Quiet => (if on { PLATE } else { [0; 4] }, MUTED),
        };
        if plate[3] > 0 {
            fill(pm, rr(*b, 9.0 * s), plate);
        }
        let font = if *style == UpdateStyle::Primary {
            &f.semibold
        } else {
            &f.regular
        };
        let label = fit_text(font, label, 13.0 * s, b.width as f32 - 8.0 * s);
        let lw = text_w(font, &label, 13.0 * s);
        text(pm, font, &label, cx - lw / 2.0, cy, 13.0 * s, ink);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card() -> UpdateCard {
        UpdateCard {
            title: "Вышла версия 1.9.0".into(),
            sub: "У вас 1.8.0, загрузка 12,6 МБ".into(),
            news: vec![
                "Плашка под словом движется десятью способами".into(),
                "Субтитры можно двигать прямо на видео".into(),
            ],
            more: "Ещё 4 изменения".into(),
            buttons: vec![
                (UpdateAsk::Get, "Обновить".into(), UpdateStyle::Primary),
                (UpdateAsk::Later, "Позже".into(), UpdateStyle::Plain),
                (UpdateAsk::Skip, "Пропустить".into(), UpdateStyle::Quiet),
            ],
            ..UpdateCard::default()
        }
    }

    fn loading() -> UpdateCard {
        UpdateCard {
            title: "Скачиваю 1.9.0".into(),
            sub: "Можно продолжать работу".into(),
            bar: Some((0.46, "Скачано 5,8 из 12,6 МБ".into(), "46 %".into())),
            buttons: vec![(UpdateAsk::Cancel, "Отменить".into(), UpdateStyle::Plain)],
            ..card()
        }
    }

    fn installing() -> UpdateCard {
        UpdateCard {
            title: "Устанавливаю 1.12.0".into(),
            sub: "Snapling сейчас откроется снова".into(),
            ..UpdateCard::default()
        }
    }

    fn failed() -> UpdateCard {
        UpdateCard {
            title: "Не удалось скачать".into(),
            sub: "Нет связи с GitHub".into(),
            text: "Попробую ещё раз через час, или нажмите «Повторить».".into(),
            buttons: vec![
                (UpdateAsk::Retry, "Повторить".into(), UpdateStyle::Primary),
                (
                    UpdateAsk::Page,
                    "Страница выпуска".into(),
                    UpdateStyle::Plain,
                ),
            ],
            ..UpdateCard::default()
        }
    }

    #[test]
    fn every_button_is_found_inside_the_card() {
        for (c, s) in [(card(), 1.0), (loading(), 1.5), (failed(), 2.0)] {
            let (w, h) = update_size(&c, s);
            let at = place(&c, s);
            for (ask, b) in &at.buttons {
                let mid = Point {
                    x: b.left + b.width / 2,
                    y: b.top + b.height / 2,
                };
                assert_eq!(update_at(&c, s, mid), Some(*ask));
                assert!(b.right() < w as i32 && b.bottom() < h as i32);
            }
            let row = &at.buttons[..at.buttons.len() - 1];
            assert!(row.windows(2).all(|p| p[0].1.right() < p[1].1.left));
        }
        let mut long = card();
        for b in &mut long.buttons {
            b.1 = "A rather long button label".into();
        }
        let edge = ((UPDATE_SHADOW + W - PAD) + 1.0) as i32;
        let at = place(&long, 1.0);
        assert!(at.buttons.iter().all(|b| b.1.right() <= edge));
    }

    /// `SNAP_PREVIEW=<dir> cargo test -p snapling-scene render_updates -- --ignored`
    #[test]
    #[ignore]
    fn render_updates() {
        let dir = std::path::PathBuf::from(std::env::var("SNAP_PREVIEW").expect("SNAP_PREVIEW"));
        for (name, c, hover) in [
            ("found", card(), None),
            ("loading", loading(), Some(UpdateAsk::Cancel)),
            ("failed", failed(), Some(UpdateAsk::Close)),
            ("installing", installing(), None),
        ] {
            let (w, h) = update_size(&c, 2.0);
            let mut pm = Pixmap::new(w, h).unwrap();
            draw_update(&mut pm.as_mut(), &c, 2.0, hover);
            let png = snapling_core::storage::encode_png(pm.data(), w, h).unwrap();
            std::fs::write(dir.join(format!("update_{name}.png")), png).unwrap();
        }
    }
}

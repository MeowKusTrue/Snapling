use super::*;

fn scene(sel: Option<Rect>, confirmed: bool) -> Scene<'static> {
    let mon = Rect {
        left: 0,
        top: 0,
        width: 1440,
        height: 900,
    };
    Scene {
        scale: 1.0,
        monitor: mon,
        cursor_monitor: mon,
        selection: sel,
        confirmed,
        dragging: false,
        hover: None,
        hover_button: None,
        loupe: None,
        tools: None,
    }
}

#[test]
fn toolbar_matches_mockup_geometry() {
    let sel = Rect {
        left: 368,
        top: 210,
        width: 488,
        height: 214,
    };
    let lay = layout(&scene(Some(sel), true));
    let bar = lay.toolbar.unwrap();
    assert_eq!((bar.left, bar.top, bar.height), (368, 438, 46));
    assert_eq!(lay.buttons.len(), 14);
    assert!(
        lay.buttons
            .iter()
            .any(|(_, c)| *c == Control::Action(Button::Qr))
    );
    assert_eq!(lay.buttons[0].1, Control::Action(Button::Copy));
    let pill = lay.size_pill.as_ref().unwrap();
    assert_eq!((pill.0.left, pill.0.top), (368, 182));
    assert_eq!(pill.1, "488 × 214");
    let p = Point {
        x: lay.buttons[1].0.left + 5,
        y: lay.buttons[1].0.top + 5,
    };
    assert_eq!(button_at(&lay, p), Some(Control::Action(Button::Save)));
}

#[test]
fn toolbar_flips_above_at_screen_bottom() {
    let sel = Rect {
        left: 100,
        top: 500,
        width: 300,
        height: 390,
    };
    let bar = layout(&scene(Some(sel), true)).toolbar.unwrap();
    assert!(bar.bottom() <= sel.top, "{bar:?}");
}

#[test]
fn toolbar_stays_on_screen_under_a_taller_selection() {
    let sel = Rect {
        left: 100,
        top: 100,
        width: 1600,
        height: 1600,
    };
    let bar = layout(&scene(Some(sel), true)).toolbar.unwrap();
    assert!(bar.bottom() <= 900, "{bar:?}");
}

#[test]
fn hover_labels_fit_monitor_and_do_not_capture_clicks() {
    for scale in [1.0, 1.5, 2.0] {
        let mut sc = scene(
            Some(Rect {
                left: -700,
                top: 150,
                width: 300,
                height: 200,
            }),
            true,
        );
        sc.scale = scale;
        sc.monitor.left = -1440;
        sc.monitor.top = -100;
        sc.cursor_monitor = sc.monitor;
        let plain = layout(&sc);
        assert!(plain.tooltip.is_none());
        for (_, control) in &plain.buttons {
            sc.hover_button = Some(*control);
            let lay = layout(&sc);
            let (tip, label) = lay.tooltip.as_ref().expect("each button has a label");
            assert!(!label.is_empty());
            assert!(tip.left >= sc.monitor.left && tip.right() <= sc.monitor.right());
            assert!(tip.top >= sc.monitor.top && tip.bottom() <= sc.monitor.bottom());
            assert_eq!(
                lay.buttons, plain.buttons,
                "a tooltip must not alter hit targets"
            );
            assert!(lay.bounds.unwrap().left <= tip.left);
        }
        sc.dragging = true;
        assert!(layout(&sc).tooltip.is_none());
        sc.dragging = false;
        sc.hover_button = None;
        assert!(layout(&sc).tooltip.is_none());
    }
}

#[test]
fn draws_into_bgra_buffer() {
    let (w, h) = (1440u32, 900u32);
    let mut buf = vec![40u8; (w * h * 4) as usize];
    let sel = Rect {
        left: 368,
        top: 210,
        width: 488,
        height: 214,
    };
    let sc = scene(Some(sel), true);
    let lay = layout(&sc);
    let mut pm = PixmapMut::from_bytes(&mut buf, w, h).unwrap();
    draw(&mut pm, &sc, &lay);
    let px = |x: u32, y: u32| {
        let i = ((y * w + x) * 4) as usize;
        [buf[i], buf[i + 1], buf[i + 2]]
    };
    let copy = lay.buttons[0].0;
    assert_eq!(
        px(copy.left as u32 + 4, copy.top as u32 + 20),
        [0xE8, 0x5B, 0x29],
        "blue as BGRA"
    );
    assert_eq!(
        px(sel.left as u32, sel.top as u32 + 8),
        [255, 255, 255],
        "white corner"
    );
    assert_ne!(
        px(sel.left as u32, sel.top as u32 + 80),
        [255, 255, 255],
        "only a hairline between corners"
    );
}

#[test]
fn loupe_stays_on_the_monitor_and_shows_the_pixel() {
    let (w, h) = (400u32, 300u32);
    let mon = Rect {
        left: 0,
        top: 0,
        width: 400,
        height: 300,
    };
    let mut frame = [10u8, 20, 30, 255].repeat((w * h) as usize);
    let i = ((295 * w + 395) * 4) as usize;
    frame[i..i + 4].copy_from_slice(&[0x33, 0x22, 0x11, 255]);
    let at = Point { x: 395, y: 295 };
    let sc = Scene {
        scale: 1.0,
        monitor: mon,
        cursor_monitor: mon,
        selection: None,
        confirmed: false,
        dragging: false,
        hover: None,
        hover_button: None,
        loupe: Some(Loupe {
            at,
            frame: &frame,
            width: w,
            height: h,
            format: ColorFormat::Hex,
        }),
        tools: None,
    };
    let lay = layout(&sc);
    let panel = lay.loupe.unwrap();
    assert!(panel.right() < at.x && panel.bottom() < at.y, "{panel:?}");
    let mut buf = vec![0u8; (w * h * 4) as usize];
    let mut pm = PixmapMut::from_bytes(&mut buf, w, h).unwrap();
    draw(&mut pm, &sc, &lay);
    let c = loupe_cell(1.0) as i32;
    let (x, y) = (
        panel.left + 6 + 5 * c + c / 2,
        panel.top + 6 + 5 * c + c / 2,
    );
    let i = ((y as u32 * w + x as u32) * 4) as usize;
    assert_eq!(
        buf[i..i + 3],
        [0x33, 0x22, 0x11],
        "the middle cell is the pixel"
    );
    assert_eq!(
        color_text(&[0x33, 0x22, 0x11, 255], ColorFormat::Hex),
        "#112233"
    );
    assert_eq!(
        color_text(&[0x1F, 0x8A, 0xFF, 255], ColorFormat::Rgb),
        "rgb(255, 138, 31)"
    );
    let near = Point { x: 10, y: 10 };
    let sc = Scene {
        loupe: sc.loupe.map(|l| Loupe { at: near, ..l }),
        ..sc
    };
    let panel = layout(&sc).loupe.unwrap();
    assert!(panel.left > near.x && panel.top > near.y, "{panel:?}");
}

#[test]
fn cached_glass_follows_what_is_under_it() {
    let (w, h) = (300u32, 200u32);
    let at = Rect {
        left: 100,
        top: 80,
        width: 100,
        height: 40,
    };
    let run = |buf: &mut [u8]| {
        let mut pm = PixmapMut::from_bytes(buf, w, h).unwrap();
        glass(&mut pm, at, 8.0, GLASS, 24.0, true);
    };
    drop_cache();
    let plain = [90u8, 90, 90, 255].repeat((w * h) as usize);
    let mut first = plain.clone();
    run(&mut first);
    let mut again = plain.clone();
    run(&mut again);
    assert_eq!(first, again, "a hit paints the same pixels");
    let mut other = plain.clone();
    let i = ((100 * w + 150) * 4) as usize;
    other[i..i + 40].fill(255);
    run(&mut other);
    assert_ne!(first, other, "a change under the panel is seen");
    drop_cache();
    assert_eq!(CACHE.with(|c| c.borrow().len()), 0);
}

/// The three states of the mockup: usual, recording, update with the replay on.
pub(crate) fn menu_states() -> [Vec<MenuRow>; 3] {
    use MenuIcon as I;
    let item = |i, a: &str, b: &str| MenuRow::Item(i, a.into(), b.into());
    let head = |status: &str, rec| MenuRow::Head(status.into(), rec);
    let last = || {
        let age = "2 мин назад".into();
        MenuRow::Last("Последний".into(), age, None, LastKind::Shot)
    };
    let tiles = || {
        MenuRow::Tiles(vec![
            (I::Region, "Область".into(), "PrtScn".into()),
            (I::Window, "Окно".into(), "Alt+PrtScn".into()),
            (I::Screen, "Экран".into(), "Shift+PrtScn".into()),
        ])
    };
    let replay = |on| MenuRow::Switch(I::Replay, "Повтор, 5 минут".into(), on);
    let end = || {
        [
            MenuRow::Line,
            item(I::Text, "Скопировать текст", ""),
            item(I::Translate, "Перевести", ""),
            MenuRow::Line,
            MenuRow::Foot(vec![
                (I::History, "Галерея".into()),
                (I::Folder, "Папка".into()),
                (I::Settings, "Настройки".into()),
                (I::Quit, "Выход".into()),
            ]),
        ]
    };
    let usual = |on: bool| {
        let mut v = vec![
            last(),
            tiles(),
            MenuRow::Delay("С задержкой".into(), 3),
            item(I::Repeat, "Та же область", "Ctrl+PrtScn"),
            item(I::Scroll, "Длинный снимок", ""),
            MenuRow::Line,
            MenuRow::Format("Запись области".into(), false),
            MenuRow::More(I::RecordScreen, "Запись экрана".into(), String::new()),
            MenuRow::Chips(
                [
                    ("Звук".into(), true),
                    ("Микр.".into(), false),
                    ("Камера".into(), false),
                ],
                false,
            ),
            MenuRow::Line,
            replay(on),
        ];
        if on {
            let save = "Сохранить последние 5 минут".into();
            v.push(MenuRow::Button(I::SaveReplay, save));
        }
        v.extend(end());
        v
    };
    let mut a = vec![head("", false)];
    a.extend(usual(false));
    let names = ["Остановить".into(), "Пауза".into(), "Удалить".into()];
    let mut b = vec![
        head("Идёт запись", true),
        MenuRow::Card("02:47".into(), "84 МБ".into(), names),
        tiles(),
        MenuRow::Line,
        replay(false),
    ];
    b.extend(end());
    let mut c = vec![
        head("Повтор пишется", false),
        MenuRow::Update("Версия 1.9.0 готова".into(), "Обновить".into()),
    ];
    c.extend(usual(true));
    [a, b, c]
}

#[test]
fn menu_heights_of_the_three_states() {
    let heights = menu_states().map(|rows| menu_size(&rows, 1.0).1 - 64);
    assert_eq!(heights, [608, 424, 702]);
}

#[test]
fn menu_parts_are_hit_and_do_not_overlap() {
    for rows in menu_states() {
        let (w, h) = menu_size(&rows, 1.0);
        let mut seen: Vec<[f32; 4]> = Vec::new();
        for (i, (row, b)) in rows.iter().zip(menu_boxes(&rows).0).enumerate() {
            for (k, p) in menu_parts(row, b).into_iter().enumerate() {
                let [x, y, pw, ph] = p;
                assert!(x >= b[0] && x + pw <= b[0] + b[2] && y >= b[1] && y + ph <= b[1] + b[3]);
                for o in &seen {
                    let apart =
                        x >= o[0] + o[2] || o[0] >= x + pw || y >= o[1] + o[3] || o[1] >= y + ph;
                    assert!(apart, "row {i} part {k}: {p:?} over {o:?}");
                }
                seen.push(p);
                let center = Point {
                    x: (x + pw / 2.0 + MENU_SHADOW) as i32,
                    y: (y + ph / 2.0 + MENU_SHADOW) as i32,
                };
                assert_eq!(
                    menu_at(&rows, 1.0, center),
                    menu_pick(row, k).map(|_| (i, k))
                );
            }
        }
        assert_eq!(
            menu_at(&rows, 1.0, Point { x: 2, y: 40 }),
            None,
            "the shadow"
        );
        let mut buf = vec![0u8; (w * h * 4) as usize];
        let mut pm = PixmapMut::from_bytes(&mut buf, w, h).unwrap();
        draw_menu(&mut pm, &rows, 1.0, Some((2, 0)), false);
        assert_eq!(buf[3], 0, "corners stay transparent");
    }
}

#[test]
fn menu_last_actions_follow_the_file() {
    use MenuIcon as I;
    let picks = |file: &str| {
        let kind = LastKind::of(std::path::Path::new(file)).unwrap();
        let row = MenuRow::Last("Последний".into(), String::new(), None, kind);
        (1..8)
            .filter_map(|k| menu_pick(&row, k))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        picks("a.PNG"),
        [I::LastCopy, I::LastEdit, I::LastTranslate, I::LastPin]
    );
    assert_eq!(
        picks("a.mp4"),
        [I::LastPlay, I::LastCopy, I::LastCut, I::LastFolder]
    );
    assert_eq!(picks("a.gif"), [I::LastPlay, I::LastCopy, I::LastFolder]);
    assert_eq!(LastKind::of(std::path::Path::new("a.txt")), None);
}

#[test]
fn menu_keys_walk_rows_and_parts() {
    let [a, ..] = menu_states();
    let mut at = None;
    let mut rows = Vec::new();
    loop {
        at = menu_step(&a, at, true);
        let (i, k) = at.unwrap();
        assert_eq!(k, 0);
        if rows.contains(&i) {
            break;
        }
        rows.push(i);
    }
    let lines = a.iter().filter(|r| matches!(r, MenuRow::Line)).count();
    assert_eq!(
        rows.len(),
        a.len() - 1 - lines,
        "all but the head and lines"
    );
    assert_eq!(menu_step(&a, None, false), Some((a.len() - 1, 0)));
    let delay = a
        .iter()
        .position(|r| matches!(r, MenuRow::Delay(..)))
        .unwrap();
    assert_eq!(menu_side(&a, Some((delay, 0)), true), Some((delay, 1)));
    assert_eq!(menu_side(&a, Some((delay, 0)), false), Some((delay, 3)));
    assert_eq!(
        menu_pick(&a[delay], 3),
        Some(MenuIcon::Seconds(10)),
        "the last segment"
    );
    let gif = [MenuRow::Chips(
        [("a".into(), true), ("b".into(), true), ("c".into(), true)],
        true,
    )];
    assert_eq!(
        menu_step(&gif, None, true),
        Some((0, 2)),
        "no sound in a GIF"
    );
    assert_eq!(menu_side(&gif, Some((0, 2)), true), Some((0, 2)));
}

fn video(more: bool) -> ToastKind {
    ToastKind::Video {
        clip: true,
        bytes: 24_000_000,
        secs: Some(30),
        more,
        warn: false,
    }
}

fn draw_kind(
    kind: ToastKind,
    s: f32,
    title: &str,
    sub: &str,
    shot: Option<(&[u8], u32, u32)>,
) -> Vec<u8> {
    let (w, h) = toast_size(s, kind, title, sub);
    let mut buf = vec![0u8; (w * h * 4) as usize];
    let mut pm = PixmapMut::from_bytes(&mut buf, w, h).unwrap();
    let tt = Toast {
        scale: s,
        title,
        sub,
        shot,
        hover: toast_buttons(s, kind).first().map(|b| b.action),
        kind,
    };
    draw_toast(&mut pm, &tt);
    assert_eq!(buf[3], 0, "{kind:?}: corners stay transparent");
    buf
}

#[test]
fn toast_draws_a_shot_and_finds_its_tiles() {
    let kind = ToastKind::Shot { file: true };
    let long = "очень длинное имя файла ".repeat(10);
    let shot = [200u8, 200, 200, 255].repeat(40 * 20);
    let w = toast_size(1.0, kind, "", &long).0;
    let buf = draw_kind(kind, 1.0, "Снимок скопирован", &long, Some((&shot, 40, 20)));
    let at = |x: u32, y: u32| buf[((y * w + x) * 4) as usize];
    assert_eq!(at(48, 36), 200, "the shot fills the thumbnail");
    let tiles = toast_buttons(1.0, kind);
    assert_eq!(tiles.len(), 7);
    assert_eq!(tiles[2].action, ToastAction::Translate);
    let b = tiles[1].rect;
    let p = Point {
        x: b.left + 2,
        y: b.top + 2,
    };
    assert_eq!(tiles[1].action, ToastAction::Text);
    assert_eq!(toast_at(1.0, kind, p), Some(ToastAction::Text));
    assert_eq!(toast_at(1.0, kind, Point { x: 5, y: 5 }), None);
    let thumb = Point { x: 48, y: 36 };
    assert_eq!(toast_at(1.0, kind, thumb), Some(ToastAction::Editor));
    for kind in [ToastKind::File { warn: true }, video(false)] {
        assert_eq!(toast_at(1.0, kind, thumb), Some(ToastAction::Open));
    }
    let cut = fit_text(&fonts().regular, &long, 12.0, 200.0);
    assert!(cut.ends_with('…') && text_w(&fonts().regular, &cut, 12.0) <= 200.0);
}

#[test]
fn toast_buttons_fit_the_toast() {
    for s in [1.0, 2.0] {
        for (kind, n) in [
            (ToastKind::Shot { file: false }, 6),
            (ToastKind::Shot { file: true }, 7),
            (ToastKind::NotCopied, 2),
            (ToastKind::Deleted, 2),
            (ToastKind::Uploaded, 2),
            (video(false), 4),
            (video(true), 6),
            (ToastKind::File { warn: false }, 4),
            (
                ToastKind::Progress {
                    pct: Some(40),
                    clip: true,
                },
                1,
            ),
            (
                ToastKind::Progress {
                    pct: None,
                    clip: false,
                },
                1,
            ),
            (ToastKind::Error { retry: true }, 3),
            (ToastKind::Error { retry: false }, 2),
            (ToastKind::Memory(MemoryCard::Failed), 3),
            (ToastKind::Memory(MemoryCard::Low), 2),
            (ToastKind::Memory(MemoryCard::ShortReplay), 3),
        ] {
            let buttons = toast_buttons(s, kind);
            assert_eq!(buttons.len(), n, "{kind:?}");
            let (w, h) = toast_size(s, kind, "", "");
            for b in &buttons {
                assert!(
                    b.rect.left >= 0 && b.rect.right() <= w as i32,
                    "{kind:?} at {s}"
                );
                assert!(b.rect.bottom() <= h as i32, "{kind:?} at {s}");
            }
            let thumb = Point {
                x: (40.0 * s) as i32,
                y: (30.0 * s) as i32,
            };
            let opens = match kind {
                ToastKind::Shot { .. } => Some(ToastAction::Editor),
                ToastKind::Video { .. } | ToastKind::File { .. } => Some(ToastAction::Open),
                _ => None,
            };
            assert_eq!(toast_at(s, kind, thumb), opens);
        }
        for file in [false, true] {
            let kind = ToastKind::Shot { file };
            let tiles = toast_buttons(s, kind);
            let w = toast_size(s, kind, "", "").0 as i32;
            let right = tiles.last().unwrap().rect.right();
            assert!(
                (w - (12.0 * s) as i32 - right).abs() <= 2,
                "tiles fill the width at {s}"
            );
            assert!(tiles.iter().all(|t| t.rect.width == tiles[0].rect.width));
            for t in &tiles {
                let lw = text_w(&fonts().semibold, &t.label, 11.5 * s);
                assert!(
                    lw + 8.0 * s <= t.rect.width as f32,
                    "{} fits at {s}",
                    t.label
                );
            }
        }
    }
}

#[test]
fn small_kinds_stay_small() {
    let (w, h) = toast_size(1.0, ToastKind::Pill, "Скопировано", "");
    assert!(w < 160 && h == 36, "{w}×{h}");
    assert!(toast_buttons(1.0, ToastKind::Pill).is_empty());
    for kind in [ToastKind::Warn, ToastKind::Message { error: true }] {
        assert!(toast_buttons(1.0, kind).is_empty(), "{kind:?}");
        assert!(toast_size(1.0, kind, "Коротко", "").1 < 60);
    }
    let count = ToastKind::Countdown {
        left: 2,
        total: 3,
        ring: 667,
        video: false,
    };
    let (w, h) = toast_size(1.0, count, "", "");
    assert!(w < 260 && h == 36, "{w}×{h}");
    let cancel = toast_buttons(1.0, count);
    assert_eq!(cancel.len(), 1);
    assert_eq!(cancel[0].action, ToastAction::Cancel);
    assert!(cancel[0].rect.right() <= w as i32);
    let error = toast_buttons(1.0, ToastKind::Error { retry: true });
    let actions: Vec<_> = error.iter().map(|b| b.action).collect();
    assert_eq!(
        actions,
        [ToastAction::Retry, ToastAction::Log, ToastAction::Close]
    );
    let kind = ToastKind::Message { error: true };
    assert_eq!(toast_size(1.0, kind, "Коротко", ""), (280, 58));
    let long = "очень длинная строка ".repeat(20);
    assert_eq!(toast_size(1.0, kind, &long, &long).0, 490);
}

#[test]
fn every_kind_draws() {
    let shot = [90u8, 120, 160, 255].repeat(64 * 36);
    let frame = Some((&shot[..], 64, 36));
    for s in [1.0, 2.0] {
        draw_kind(
            ToastKind::Shot { file: false },
            s,
            "Снимок",
            "1920 × 1080",
            frame,
        );
        draw_kind(video(true), s, "Клип в буфере", "replay.mp4", frame);
        draw_kind(video(false), s, "Повтор сохранён", "replay.mp4", None);
        draw_kind(
            ToastKind::File { warn: true },
            s,
            "GIF готов",
            "replay.gif",
            None,
        );
        let progress = ToastKind::Progress {
            pct: Some(64),
            clip: true,
        };
        draw_kind(progress, s, "Сжимаю до 10 МБ…", "replay.mp4", frame);
        let status = ToastKind::Progress {
            pct: None,
            clip: false,
        };
        draw_kind(status, s, "Делаю GIF…", "", None);
        draw_kind(ToastKind::Pill, s, "Путь скопирован", "", None);
        for left in [3, 1, 0] {
            draw_kind(
                ToastKind::Countdown {
                    left,
                    total: 3,
                    ring: u16::from(left) * 333,
                    video: true,
                },
                s,
                "",
                "",
                None,
            );
        }
        draw_kind(
            ToastKind::Error { retry: true },
            s,
            "Повтор остановлен",
            "Видеокарта",
            None,
        );
        draw_kind(
            ToastKind::Warn,
            s,
            "Сначала остановите запись",
            "Ctrl+Alt+R",
            None,
        );
        draw_kind(ToastKind::Message { error: false }, s, "Готово", "", None);
    }
}

#[test]
fn paint_region_copies_inside_the_outline_only() {
    let (w, h) = (20u32, 20u32);
    let src = vec![200u8; (w * h * 4) as usize];
    let mut buf = vec![10u8; (w * h * 4) as usize];
    let pt = |x, y| Pt { x, y };
    let pts = [pt(5.0, 5.0), pt(15.0, 5.0), pt(15.0, 15.0), pt(5.0, 15.0)];
    let from = PixmapRef::from_bytes(&src, w, h).unwrap();
    let mut pm = PixmapMut::from_bytes(&mut buf, w, h).unwrap();
    paint_region(&mut pm, from, &pts);
    let at = |x: u32, y: u32| buf[((y * w + x) * 4) as usize];
    assert_eq!(at(10, 10), 200);
    assert_eq!(at(2, 2), 10);
}

#[test]
fn rail_leaves_room_for_a_selection_on_the_left() {
    let mon = Rect {
        left: 0,
        top: 0,
        width: 1440,
        height: 900,
    };
    let draw = |tool| Draw {
        monitor: mon,
        rail_at: None,
        rail_hidden: false,
        lasso_mode: false,
        lasso: None,
        tool,
        panel: tool,
        own: None,
        fonts: None,
        number: 1,
        blur: annotate::BlurStyle::default(),
        style: annotate::DrawStyle::default(),
        can_undo: false,
        can_redo: false,
        live: None,
        mark: None,
        caret: None,
        picker: false,
        color_format: ColorFormat::Hex,
        translate: false,
        qr: false,
    };
    let mut sc = scene(None, false);
    sc.tools = Some(draw(Some(Tool::Arrow)));
    let lay = layout(&sc);
    assert_eq!(lay.strip.unwrap().left, 24);
    assert!(lay.options.is_some());
    assert_eq!(lay.buttons[0].1, Control::Select);
    for tool in TOOLS {
        sc.tools = Some(draw(Some(tool)));
        for (_, control) in layout(&sc).buttons {
            sc.hover_button = Some(control);
            let lay = layout(&sc);
            let (tip, label) = lay.tooltip.as_ref().expect("rail and options have labels");
            assert!(!label.is_empty());
            assert!(tip.left >= mon.left && tip.right() <= mon.right());
            assert!(tip.top >= mon.top && tip.bottom() <= mon.bottom());
        }
    }
    let sel = Rect {
        left: 60,
        top: 200,
        width: 300,
        height: 200,
    };
    let mut sc = scene(Some(sel), true);
    sc.tools = Some(draw(None));
    let rail = layout(&sc).strip.unwrap();
    assert_eq!(rail.right(), 1440 - 24);
}

#[test]
fn svg_subset_parses_all_icons() {
    for b in [
        Button::Copy,
        Button::Save,
        Button::Edit,
        Button::Text,
        Button::Translate,
        Button::Place,
        Button::Qr,
        Button::Color,
        Button::Pin,
        Button::Record,
        Button::Scroll,
        Button::Draw,
        Button::Blur,
        Button::Cancel,
    ] {
        for d in icon_data(b) {
            assert!(svg_path(d, 0.0, 0.0, 1.0).is_some(), "{b:?}: {d}");
        }
    }
    for t in TOOLS {
        let more = UNDO
            .iter()
            .chain(&REDO)
            .chain(&DROP)
            .chain(&SELECT)
            .chain(&LASSO);
        for d in tool_icon(t).iter().chain(more) {
            assert!(svg_path(d, 0.0, 0.0, 1.0).is_some(), "{t:?}: {d}");
        }
    }
}

use super::*;

#[test]
#[ignore]
fn render_loupe() {
    let dir = std::path::PathBuf::from(std::env::var("SNAP_PREVIEW").expect("SNAP_PREVIEW"));
    let (w, h) = (420u32, 300u32);
    let mon = Rect {
        left: 0,
        top: 0,
        width: 420,
        height: 300,
    };
    let mut frame = [54u8, 36, 26, 255].repeat((w * h) as usize);
    for y in 60..180u32 {
        for x in 80..300u32 {
            let i = ((y * w + x) * 4) as usize;
            let v = if (x + y) % 9 < 3 { 250 } else { 49 };
            frame[i..i + 4].copy_from_slice(&[v, v / 2 + 40, 255 - v / 2, 255]);
        }
    }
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
            at: Point { x: 120, y: 90 },
            frame: &frame,
            width: w,
            height: h,
            format: ColorFormat::Hex,
        }),
        tools: None,
    };
    let lay = layout(&sc);
    let mut buf = frame.clone();
    let mut pm = PixmapMut::from_bytes(&mut buf, w, h).unwrap();
    draw(&mut pm, &sc, &lay);
    snapling_core::storage::save_bgra(
        &buf,
        w,
        h,
        &dir,
        std::path::Path::new("loupe"),
        snapling_core::config::Format::Png,
        90,
    )
    .unwrap();
}

#[test]
#[ignore]
fn render_tray_menu() {
    let dir = std::path::PathBuf::from(std::env::var("SNAP_PREVIEW").expect("SNAP_PREVIEW"));
    for (state, rows) in ["usual", "recording", "update"]
        .into_iter()
        .zip(crate::tests::menu_states())
    {
        for (theme, light, scale) in [("dark", false, 1.0), ("light", true, 1.5)] {
            let (w, h) = menu_size(&rows, scale);
            let mut pm = tiny_skia::Pixmap::new(w, h).unwrap();
            pm.fill(tiny_skia::Color::from_rgba8(26, 36, 54, 255));
            draw_menu(&mut pm.as_mut(), &rows, scale, Some((2, 0)), light);
            let path = snapling_core::storage::save_bgra(
                pm.data(),
                w,
                h,
                &dir,
                std::path::Path::new(&format!("menu_{state}_{theme}")),
                snapling_core::config::Format::Png,
                90,
            )
            .unwrap();
            println!("{}", path.display());
        }
    }
}

#[test]
#[ignore]
fn render_mockup_scene() {
    let dir = std::path::PathBuf::from(std::env::var("SNAP_PREVIEW").expect("SNAP_PREVIEW"));
    if let Ok(lang) = std::env::var("SNAP_LANG") {
        snapling_core::i18n::set(&lang, "en", std::path::Path::new("."));
    }
    let (w, h) = (1440u32, 900u32);
    let sel = Rect {
        left: 368,
        top: 210,
        width: 488,
        height: 214,
    };
    let mut orig = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            let panel = (96..856).contains(&x) && (80..640).contains(&y);
            let light = (900..1360).contains(&x) && (160..760).contains(&y);
            let stripe = ((x / 40 + y / 40) % 2) as u8 * 18;
            let (r, g, b) = if light {
                (247, 249, 252)
            } else if panel {
                (49 + stripe, 51, 56)
            } else {
                (26, 36, 54)
            };
            orig[i..i + 4].copy_from_slice(&[b, g, r, 255]);
        }
    }
    let mut buf = orig.clone();
    for y in 0..h as i32 {
        for x in 0..w as i32 {
            if !sel.contains(Point { x, y }) {
                let i = ((y as u32 * w + x as u32) * 4) as usize;
                for (c, k) in [(0, 16u32), (1, 8), (2, 4)] {
                    buf[i + c] = ((u32::from(buf[i + c]) + k) / 2) as u8;
                }
            }
        }
    }
    let mon = Rect {
        left: 0,
        top: 0,
        width: 1440,
        height: 900,
    };
    let live = annotate::Element {
        clear: 0,
        kind: annotate::Kind::Arrow(
            Pt { x: 420.0, y: 380.0 },
            Pt { x: 700.0, y: 280.0 },
            annotate::ArrowStyle::default(),
        ),
        color: COLORS[0],
        size: SIZES[1],
    };
    for (name, sc) in [
        (
            "selection",
            Scene {
                scale: 1.0,
                monitor: mon,
                cursor_monitor: mon,
                selection: Some(sel),
                confirmed: true,
                dragging: false,
                hover: None,
                hover_button: Some(Control::Action(Button::Edit)),
                loupe: None,
                tools: Some(Draw {
                    monitor: mon,
                    rail_at: None,
                    rail_hidden: false,
                    lasso_mode: false,
                    lasso: None,
                    tool: Some(Tool::Blur),
                    panel: Some(Tool::Blur),
                    own: None,
                    fonts: None,
                    number: 1,
                    blur: annotate::BlurStyle {
                        gauss: true,
                        strength: 1,
                    },
                    style: annotate::DrawStyle::default(),
                    can_undo: true,
                    can_redo: false,
                    live: Some(&live),
                    mark: None,
                    caret: Some((Pt { x: 400.0, y: 230.0 }, "Hello")),
                    picker: false,
                    color_format: ColorFormat::Hex,
                    translate: false,
                    qr: false,
                }),
            },
        ),
        (
            "hover",
            Scene {
                scale: 1.0,
                monitor: mon,
                cursor_monitor: mon,
                selection: None,
                confirmed: false,
                dragging: false,
                hover: Some(Hover {
                    rect: Rect {
                        left: 900,
                        top: 160,
                        width: 460,
                        height: 600,
                    },
                    target: Target::Window,
                    app: "Firefox",
                }),
                hover_button: None,
                loupe: None,
                tools: None,
            },
        ),
    ] {
        let mut b = buf.clone();
        let lay = layout(&sc);
        let mut pm = PixmapMut::from_bytes(&mut b, w, h).unwrap();
        draw(&mut pm, &sc, &lay);
        let path = snapling_core::storage::save_bgra(
            &b,
            w,
            h,
            &dir,
            std::path::Path::new(name),
            snapling_core::config::Format::Png,
            90,
        )
        .unwrap();
        println!("{}", path.display());
    }
}

#[test]
#[ignore]
fn render_replay_badge() {
    let dir = std::path::PathBuf::from(std::env::var("SNAP_PREVIEW").expect("SNAP_PREVIEW"));
    let b = Badge {
        since: "21:27",
        span: "2:00",
        of: "из 5:00",
        fill: 0.84,
        title: "Повтор",
        save: "Сохранить",
        keys: "Ctrl+Alt+F10",
        saved: false,
        over: Some(BadgeSpot::Settings),
    };
    for (name, open) in [("badge_dot", 0.0), ("badge_half", 0.5), ("badge_full", 1.0)] {
        let (w, h) = badge_size(1.0, 2.0);
        let mut pm = tiny_skia::Pixmap::new(w, h).unwrap();
        pm.fill(tiny_skia::Color::from_rgba8(40, 60, 90, 255));
        draw_badge(&mut pm.as_mut(), &b, open, true, 2.0);
        snapling_core::storage::save_bgra(
            pm.data(),
            w,
            h,
            &dir,
            std::path::Path::new(name),
            snapling_core::config::Format::Png,
            90,
        )
        .unwrap();
    }
}

#[test]
#[ignore]
fn render_translate_in_place() {
    use annotate::{Element, Kind, Pt};
    let dir = std::path::PathBuf::from(std::env::var("SNAP_PREVIEW").expect("SNAP_PREVIEW"));
    let (w, h) = (420u32, 150u32);
    let lines = [
        (
            "Save file",
            "Сохранить файл",
            [24.0, 24.0, 120.0, 22.0],
            [0x23, 0x23, 0x27],
            [0xE6, 0xE6, 0xEA],
        ),
        (
            "Open settings",
            "Открыть настройки",
            [24.0, 64.0, 150.0, 22.0],
            [0x23, 0x23, 0x27],
            [0xE6, 0xE6, 0xEA],
        ),
        (
            "Warning: disk is full",
            "Внимание: диск заполнен",
            [24.0, 104.0, 230.0, 24.0],
            [0xFF, 0xF4, 0xD6],
            [0x8A, 0x4B, 0x00],
        ),
    ];
    let mut pm = tiny_skia::Pixmap::new(w, h).unwrap();
    pm.fill(tiny_skia::Color::from_rgba8(0x23, 0x23, 0x27, 255));
    let patch = |pm: &mut tiny_skia::Pixmap, t: &str, a: [f32; 4], bg: [u8; 3], ink: [u8; 3]| {
        let e = Element {
            clear: 0,
            kind: Kind::Patch(
                Pt { x: a[0], y: a[1] },
                Pt {
                    x: a[0] + a[2],
                    y: a[1] + a[3],
                },
                t.into(),
                ink,
            ),
            color: bg,
            size: 5.0,
        };
        annotate::draw(&mut pm.as_mut(), &e);
    };
    for (en, _, a, bg, ink) in lines {
        let wide = [a[0] - 8.0, a[1] - 5.0, a[2] + 16.0, a[3] + 10.0];
        patch(&mut pm, "", wide, bg, ink);
        patch(&mut pm, en, a, bg, ink);
    }
    let save = |pm: &tiny_skia::Pixmap, name: &str| {
        let mut bgra = pm.data().to_vec();
        for p in bgra.as_chunks_mut::<4>().0 {
            p.swap(0, 2);
        }
        snapling_core::storage::save_bgra(
            &bgra,
            w,
            h,
            &dir,
            std::path::Path::new(name),
            snapling_core::config::Format::Png,
            90,
        )
        .unwrap();
        bgra
    };
    let before = save(&pm, "place_before");
    for (_, ru, a, _, _) in lines {
        let b = [a[0] as u32, a[1] as u32, a[2] as u32, a[3] as u32];
        let (bg, ink) = annotate::patch_colors(&before, w, h, b);
        let a = [a[0] - 2.0, a[1] - 2.0, a[2] + 4.0, a[3] + 4.0];
        patch(&mut pm, ru, a, bg, ink);
    }
    save(&pm, "place_after");
}

#[test]
#[ignore]
fn render_toasts() {
    let dir = std::path::PathBuf::from(std::env::var("SNAP_PREVIEW").expect("SNAP_PREVIEW"));
    let mut shot = Vec::new();
    for y in 0..90u32 {
        for x in 0..160u32 {
            shot.extend_from_slice(&[(x * 255 / 160) as u8, (y * 255 / 90) as u8, 140, 255]);
        }
    }
    let video = |share_mb, clip, more| ToastKind::Video {
        clip,
        bytes: 24_000_000,
        secs: Some(30),
        share_mb,
        more,
        warn: false,
    };
    let cases = [
        (
            "toast_shot",
            ToastKind::Shot { file: false },
            "Снимок скопирован",
            "1920 × 1080",
            None,
            true,
        ),
        (
            "toast_shot_file",
            ToastKind::Shot { file: true },
            "Снимок сохранён",
            "Firefox · 1920 × 1080",
            Some(ToastAction::Text),
            true,
        ),
        (
            "toast_video",
            video(Some(10), true, false),
            "Клип в буфере",
            "replay-2026-12-09.mp4",
            None,
            true,
        ),
        (
            "toast_video_file",
            video(None, false, false),
            "Повтор сохранён: 30 с",
            "replay-2026-12-09.mp4",
            Some(ToastAction::Gif),
            false,
        ),
        (
            "toast_video_more",
            video(Some(10), true, true),
            "Клип в буфере",
            "replay-2026-12-09.mp4",
            Some(ToastAction::CopyPath),
            true,
        ),
        (
            "toast_video_progress",
            ToastKind::Progress {
                pct: Some(64),
                clip: true,
            },
            "Сжимаю до 10 МБ…",
            "replay-2026-12-09.mp4",
            None,
            true,
        ),
        (
            "toast_file",
            ToastKind::File { warn: false },
            "GIF готов: 4.2 МБ",
            "replay-2026-12-09.gif",
            None,
            false,
        ),
        (
            "toast_progress",
            ToastKind::Progress {
                pct: Some(41),
                clip: false,
            },
            "Делаю GIF…",
            "",
            None,
            false,
        ),
        (
            "toast_progress_unknown",
            ToastKind::Progress {
                pct: None,
                clip: false,
            },
            "Сжимаю…",
            "",
            None,
            false,
        ),
        (
            "toast_pill",
            ToastKind::Pill,
            "Путь скопирован",
            "",
            None,
            false,
        ),
        (
            "toast_countdown",
            ToastKind::Countdown {
                left: 2,
                total: 3,
                video: false,
            },
            "",
            "",
            Some(ToastAction::Cancel),
            false,
        ),
        (
            "toast_error",
            ToastKind::Error { retry: true },
            "Повтор остановлен",
            "Видеокарта сбросилась. Обычно помогает перезапуск повтора.",
            Some(ToastAction::Retry),
            false,
        ),
        (
            "toast_memory",
            ToastKind::Memory(MemoryCard::Failed),
            "Скриншот не сделан: не хватает памяти",
            "Свободно 40 МБ из нужных 130 МБ. Занял python: 9,4 ГБ",
            None,
            false,
        ),
        (
            "toast_memory_low",
            ToastKind::Memory(MemoryCard::Low),
            "Память почти кончилась",
            "Закрой что-нибудь тяжёлое. Занял python: 9,4 ГБ",
            None,
            false,
        ),
        (
            "toast_memory_replay",
            ToastKind::Memory(MemoryCard::ShortReplay),
            "Повтор короче: 2 мин из 5 мин",
            "Памяти на всю длину не хватило. Занял python: 9,4 ГБ",
            Some(ToastAction::Retry),
            false,
        ),
        (
            "toast_error_plain",
            ToastKind::Error { retry: false },
            "Не удалось обработать видео",
            "Что-то пошло не так",
            None,
            false,
        ),
        (
            "toast_warn",
            ToastKind::Warn,
            "Сначала остановите запись",
            "Ctrl+Alt+R",
            None,
            false,
        ),
        (
            "toast_message",
            ToastKind::Message { error: true },
            "Похоже, в видео есть личные данные",
            "replay-2026-12-09.mp4",
            None,
            false,
        ),
    ];
    for (name, kind, title, sub, hover, has_shot) in cases {
        let s = 2.0;
        let (w, h) = toast_size(s, kind, title, sub);
        let mut pm = tiny_skia::Pixmap::new(w, h).unwrap();
        let tt = Toast {
            scale: s,
            title,
            sub,
            shot: has_shot.then_some((&shot[..], 160, 90)),
            hover,
            kind,
        };
        draw_toast(&mut pm.as_mut(), &tt);
        snapling_core::storage::save_bgra(
            pm.data(),
            w,
            h,
            &dir,
            std::path::Path::new(name),
            snapling_core::config::Format::Png,
            90,
        )
        .unwrap();
    }
}

/// `SNAP_PREVIEW=<dir> cargo test -p snapling-scene bars_preview`: the bar of a long shot and the
/// keys of a recording.
#[test]
fn bars_preview() {
    let s = 2.0;
    let size = ((LONG_SIZE.0 * s) as u32, (LONG_SIZE.1 * s) as u32);
    let mut out: Vec<(String, Vec<u8>, u32, u32)> = Vec::new();
    for (name, label, mode, lost) in [
        ("long_auto", "Прокручиваю", "Вручную", false),
        ("long_hand", "Крути колесо, я склею", "Авто", false),
        (
            "long_lost",
            "Слишком быстро, прокрути чуть назад",
            "Авто",
            true,
        ),
    ] {
        let mut pm = tiny_skia::Pixmap::new(size.0, size.1).unwrap();
        draw_long(
            &mut pm.as_mut(),
            label,
            "12640 px",
            [mode, "Готово"],
            lost,
            s,
        );
        out.push((name.into(), pm.data().to_vec(), size.0, size.1));
    }
    let combo = ["Ctrl", "Shift", "S"].map(String::from);
    let typed = ["Привет, мир".to_string()];
    for (name, caps, typing) in [
        ("keys_combo", &combo[..], false),
        ("keys_typed", &typed, true),
    ] {
        let (px, w, h) = draw_keys(caps, typing, 36.0).unwrap();
        assert_eq!(px.len(), (w * h * 4) as usize);
        out.push((name.into(), px, w, h));
    }
    assert_eq!(long_button(LONG_SIZE.0 - 20.0, 1.0), Some(1));
    assert_eq!(long_button(LONG_SIZE.0 - 120.0, 1.0), Some(0));
    assert_eq!(long_button(40.0, 1.0), None);
    let Some(dir) = std::env::var_os("SNAP_PREVIEW") else {
        return;
    };
    for (name, px, w, h) in out {
        let (dir, name) = (std::path::Path::new(&dir), std::path::Path::new(&name));
        let png = snapling_core::config::Format::Png;
        snapling_core::storage::save_bgra(&px, w, h, dir, name, png, 90).unwrap();
    }
}

use super::*;

impl Control {
    pub(crate) fn label(self) -> String {
        match self {
            Self::Action(b) => t(match b {
                Button::Copy => n("Копировать снимок (Enter / C)"),
                Button::Save => n("Сохранить снимок (S)"),
                Button::Edit => n("Открыть редактор (E)"),
                Button::Text => n("Распознать текст (O)"),
                Button::Translate => n("Распознать и перевести (R)"),
                Button::Place => n("Перевод прямо в выделении (T)"),
                Button::Qr => n("Прочитать QR-код (Q)"),
                Button::Color => n("Пипетка: копировать цвет (I)"),
                Button::Pin => n("Закрепить поверх окон (P)"),
                Button::Record => n("Записать область экрана (G)"),
                Button::Scroll => n("Длинный снимок с прокруткой (D)"),
                Button::Draw => n("Показать инструменты рисования"),
                Button::Blur => n("Размыть часть снимка"),
                Button::Cancel => n("Отменить захват (Esc)"),
            })
            .into(),
            Self::Tool(tool) => t(match tool {
                Tool::Arrow => n("Стрелка (1)"),
                Tool::Line => n("Линия (2)"),
                Tool::Rect => n("Прямоугольник (3)"),
                Tool::Ellipse => n("Эллипс (4)"),
                Tool::Pen => n("Перо (5)"),
                Tool::Marker => n("Маркер (6)"),
                Tool::Text => n("Текстовая надпись (7)"),
                Tool::Step => n("Нумерация (8)"),
                Tool::Blur => n("Размытие кистью (9)"),
                Tool::Redact => n("Сплошное скрытие данных (H)"),
            })
            .into(),
            Self::Select => t("Выделить прямоугольную область (V)").into(),
            Self::Lasso => t("Выделить произвольную область (L)").into(),
            Self::Undo => t("Отменить пометку (Ctrl+Z)").into(),
            Self::Redo => t("Вернуть пометку (Ctrl+Y)").into(),
            Self::Color(i) => {
                let [r, g, b] = COLORS[i];
                format!("{} #{r:02X}{g:02X}{b:02X}", t("Цвет"))
            }
            Self::Size(i) => format!("{}: {}", t("Толщина"), SIZES[i]),
            Self::Gauss(false) => t("Размытие: кубики").into(),
            Self::Gauss(true) => t("Размытие: гаусс").into(),
            Self::Strength(i) => format!("{}: {}", t("Сила"), i + 1),
            Self::Picker => t("Пипетка: копировать цвет (I)").into(),
            Self::ColorFormat(i) => {
                format!("{}: {}", t("Формат цвета"), ColorFormat::ALL[i].label())
            }
            Self::Own => t("Свой цвет").into(),
            Self::Slide(s) => t(match s {
                Slide::Size => n("Размер"),
                Slide::Clear => n("Непрозрачность"),
                Slide::Hue => n("Оттенок"),
                Slide::Shade => n("Яркость"),
            })
            .into(),
            Self::Head(i) => Head::ENDS[i].label().into(),
            Self::Tail(i) => format!("{}: {}", t("Начало стрелки"), Head::STARTS[i].label()),
            Self::Dash(i) => Dash::EVERY[i].label().into(),
            Self::Route(i) => Route::EVERY
                .get(i)
                .map_or_else(|| t("От руки"), |r| r.label())
                .into(),
            Self::StepStyle(i) => StepStyle::EVERY[i].label().into(),
            Self::Count(i) => Count::EVERY[i].label().into(),
            Self::Number(true) => t("Следующее число").into(),
            Self::Number(false) => t("Предыдущее число").into(),
            Self::TextStyle(i) => TextStyle::EVERY[i].label().into(),
            Self::Bold => t("Жирный").into(),
            Self::Italic => t("Курсив").into(),
            Self::Align(i) => Align::EVERY[i].label().into(),
            Self::Fonts => t("Шрифт").into(),
            // Their panel says it in words.
            _ => String::new(),
        }
    }
}

/// Mockup icons (24-unit grid, 2-unit round strokes) as SVG path data.
pub(crate) const UNDO: [&str; 2] = [
    "M 9 14 L 4 9 L 9 4",
    "M 4 9 H 15 C 18 9 20 11 20 14 C 20 17 18 19 15 19 H 12",
];
pub(crate) const REDO: [&str; 2] = [
    "M 15 14 L 20 9 L 15 4",
    "M 20 9 H 9 C 6 9 4 11 4 14 C 4 17 6 19 9 19 H 12",
];
pub(crate) const CUBES: [&str; 5] = [
    "M 5 5 H 9 V 9 H 5 Z",
    "M 15 5 H 19 V 9 H 15 Z",
    "M 10 10 H 14 V 14 H 10 Z",
    "M 5 15 H 9 V 19 H 5 Z",
    "M 15 15 H 19 V 19 H 15 Z",
];
pub(crate) const SELECT: [&str; 4] = [
    "M 4 8 V 5 H 7",
    "M 17 5 H 20 V 8",
    "M 20 16 V 19 H 17",
    "M 7 19 H 4 V 16",
];
pub(crate) const LASSO: [&str; 2] = [
    "M 12 4 C 17 4 20 6.2 20 9.5 C 20 12.8 16 15 12 15 C 8 15 4 12.8 4 9.5 C 4 6.2 7 4 12 4 Z",
    "M 7 14 C 6 16 6 18 8 19 C 9.5 19.7 11 19 11 17.5",
];
pub(crate) const PIPETTE: [&str; 3] = [
    "M 14 6 L 18 10",
    "M 16 4 C 17 3 19 3 20 4 C 21 5 21 7 20 8 L 17 11 L 13 7 Z",
    "M 14 9 L 6 17 L 5 20 L 8 19 L 16 11",
];
pub(crate) const SHAPE_HAND: [&str; 1] = ["M 4 19 C 8 9 12 21 20 5"];
pub(crate) const MINUS: [&str; 1] = ["M 6 12 H 18"];
pub(crate) const PLUS: [&str; 2] = ["M 6 12 H 18", "M 12 6 V 18"];
pub(crate) const DOWN: [&str; 1] = ["M 6 9 L 12 15 L 18 9"];
pub(crate) const UP: [&str; 1] = ["M 6 15 L 12 9 L 18 15"];
pub(crate) const ALIGNS: [[&str; 3]; 3] = [
    ["M 4 6 H 20", "M 4 12 H 13", "M 4 18 H 17"],
    ["M 4 6 H 20", "M 8 12 H 16", "M 6 18 H 18"],
    ["M 4 6 H 20", "M 11 12 H 20", "M 7 18 H 20"],
];
pub(crate) const DROP: [&str; 1] =
    ["M 12 4 C 12 4 6 11 6 15 C 6 18.3 8.7 21 12 21 C 15.3 21 18 18.3 18 15 C 18 11 12 4 12 4 Z"];

pub(crate) fn tool_icon(t: Tool) -> &'static [&'static str] {
    match t {
        Tool::Arrow => &["M 5 19 L 19 5", "M 10 5 H 19 V 14"],
        Tool::Line => &["M 5 19 L 19 5"],
        Tool::Rect => {
            &["M 7 5 H 17 Q 19 5 19 7 V 17 Q 19 19 17 19 H 7 Q 5 19 5 17 V 7 Q 5 5 7 5 Z"]
        }
        Tool::Ellipse => &[
            "M 12 5 C 15.9 5 19 8.1 19 12 C 19 15.9 15.9 19 12 19 C 8.1 19 5 15.9 5 12 C 5 8.1 8.1 5 12 5 Z",
        ],
        Tool::Pen => &[
            "M 4 20 L 8 19 L 19 8 L 16 5 L 5 16 L 4 20 Z",
            "M 14 7 L 17 10",
        ],
        Tool::Marker => &[
            "M 4 21 H 20",
            "M 6 18 L 7.5 13.5 L 15 6 L 19 10 L 11.5 17.5 Z",
            "M 11 9.5 L 15 13.5",
        ],
        Tool::Text => &["M 6 6 H 18", "M 12 6 V 19", "M 9 19 H 15"],
        Tool::Step => &[
            "M 12 4 C 16.4 4 20 7.6 20 12 C 20 16.4 16.4 20 12 20 C 7.6 20 4 16.4 4 12 C 4 7.6 7.6 4 12 4 Z",
            "M 10.5 9.5 L 12.5 8 V 16",
        ],
        Tool::Blur => &CUBES,
        Tool::Redact => &[
            "M 3 8 H 21 V 16 H 3 Z",
            "M 7 16 L 11 8",
            "M 12 16 L 16 8",
            "M 17 16 L 20 10",
        ],
    }
}

pub(crate) fn icon_data(b: Button) -> &'static [&'static str] {
    match b {
        Button::Color => &PIPETTE,
        Button::Draw => &[
            "M 3 19 C 6 14 8 22 11 17",
            "M 13 15 L 20 8 L 17 5 L 10 12 L 9.5 15.5 Z",
        ],
        Button::Qr => &[
            "M 3 3 H 10 V 10 H 3 Z",
            "M 6 6 H 7 V 7 H 6 Z",
            "M 14 3 H 21 V 10 H 14 Z",
            "M 17 6 H 18 V 7 H 17 Z",
            "M 3 14 H 10 V 21 H 3 Z",
            "M 6 17 H 7 V 18 H 6 Z",
            "M 14 14 H 16",
            "M 19 14 H 21 V 16",
            "M 17 17 H 18",
            "M 14 18 V 21 H 17",
            "M 20 19 V 21",
        ],
        Button::Copy => &[
            "M 10.5 8 H 17.5 Q 20 8 20 10.5 V 17.5 Q 20 20 17.5 20 H 10.5 Q 8 20 8 17.5 V 10.5 Q 8 8 10.5 8 Z",
            "M 16 8 V 6 Q 16 4 14 4 H 6 Q 4 4 4 6 V 14 Q 4 16 6 16 H 8",
        ],
        Button::Save => &[
            "M 4 3 H 17 L 21 7 V 21 H 3 V 3 Z",
            "M 7 3 V 9 H 16 V 3",
            "M 7 21 V 14 H 17 V 21",
        ],
        Button::Edit => &[
            "M 11 4 H 6 Q 4 4 4 6 V 18 Q 4 20 6 20 H 18 Q 20 20 20 18 V 13",
            "M 18 3 L 21 6 L 13 14 L 9.5 14.5 L 10 11 Z",
        ],
        Button::Text => &[
            "M 4 8 V 5 H 7",
            "M 17 5 H 20 V 8",
            "M 20 16 V 19 H 17",
            "M 7 19 H 4 V 16",
            "M 8 9 H 16",
            "M 8 12 H 16",
            "M 8 15 H 13",
        ],
        Button::Translate => &[
            "M 3 5 H 11",
            "M 7 3 V 5",
            "M 9 5 Q 8.5 10 3.5 12.5",
            "M 5 7.5 Q 7 11 11 12.5",
            "M 13 21 L 17 11 L 21 21",
            "M 14.5 17.5 H 19.5",
        ],
        Button::Place => &[
            "M 4 3 H 20 Q 22 3 22 5 V 19 Q 22 21 20 21 H 4 Q 2 21 2 19 V 5 Q 2 3 4 3 Z",
            "M 5 7 H 11",
            "M 8 5.5 V 7",
            "M 10 7 Q 9.5 10.5 5.5 12.5",
            "M 6.5 9 Q 8 11.5 11 12.5",
            "M 13 18.5 L 16 11.5 L 19 18.5",
            "M 14 16 H 18",
        ],
        Button::Pin => &[
            "M 15 3 L 21 9",
            "M 16 4 L 10 10 L 6 10 L 14 18 L 14 14 L 20 8",
            "M 9 15 L 4 20",
        ],
        Button::Record => &["M 3 6 H 15 V 18 H 3 Z", "M 15 10 L 22 6 V 18 L 15 14"],
        Button::Scroll => &[
            "M 8 3 H 16 Q 18 3 18 5 V 19 Q 18 21 16 21 H 8 Q 6 21 6 19 V 5 Q 6 3 8 3 Z",
            "M 12 7 V 17",
            "M 9 14 L 12 17 L 15 14",
        ],
        Button::Blur => &[
            "M 12 4 C 16.4 4 20 7.6 20 12 C 20 16.4 16.4 20 12 20 Z",
            "M 12 4 V 20",
            "M 7.5 7.5 H 8.5",
            "M 5 12 H 6",
            "M 7.5 16.5 H 8.5",
            "M 9.5 10 H 10",
            "M 9.5 14 H 10",
        ],
        Button::Cancel => &["M 6 6 L 18 18", "M 18 6 L 6 18"],
    }
}

/// Parses the absolute M/L/H/V/C/Q/Z subset used by [`icon_data`].
pub(crate) fn svg_path(d: &str, x: f32, y: f32, k: f32) -> Option<Path> {
    let mut pb = PathBuilder::new();
    let mut toks = d.split_whitespace().peekable();
    let (mut cx, mut cy) = (0.0f32, 0.0f32);
    let mut cmd = 'M';
    let num = |t: &mut std::iter::Peekable<std::str::SplitWhitespace<'_>>| -> f32 {
        t.next().and_then(|v| v.parse().ok()).unwrap_or(0.0)
    };
    while let Some(&t) = toks.peek() {
        if let Some(c) = t.chars().next().filter(char::is_ascii_alphabetic) {
            cmd = c;
            toks.next();
            if cmd == 'Z' {
                pb.close();
                continue;
            }
        }
        match cmd {
            'M' => {
                cx = num(&mut toks);
                cy = num(&mut toks);
                pb.move_to(x + cx * k, y + cy * k);
                cmd = 'L';
            }
            'L' => {
                cx = num(&mut toks);
                cy = num(&mut toks);
                pb.line_to(x + cx * k, y + cy * k);
            }
            'H' => {
                cx = num(&mut toks);
                pb.line_to(x + cx * k, y + cy * k);
            }
            'V' => {
                cy = num(&mut toks);
                pb.line_to(x + cx * k, y + cy * k);
            }
            'Q' => {
                let (x1, y1) = (num(&mut toks), num(&mut toks));
                cx = num(&mut toks);
                cy = num(&mut toks);
                pb.quad_to(x + x1 * k, y + y1 * k, x + cx * k, y + cy * k);
            }
            'C' => {
                let (x1, y1, x2, y2) = (
                    num(&mut toks),
                    num(&mut toks),
                    num(&mut toks),
                    num(&mut toks),
                );
                cx = num(&mut toks);
                cy = num(&mut toks);
                pb.cubic_to(
                    x + x1 * k,
                    y + y1 * k,
                    x + x2 * k,
                    y + y2 * k,
                    x + cx * k,
                    y + cy * k,
                );
            }
            _ => {
                toks.next();
            }
        }
    }
    pb.finish()
}

pub(crate) fn icon(
    pm: &mut PixmapMut<'_>,
    paths: &[&str],
    cx: f32,
    cy: f32,
    size: f32,
    c: [u8; 4],
) {
    let k = size / 24.0;
    let (x, y) = (cx - size / 2.0, cy - size / 2.0);
    for d in paths {
        if let Some(p) = svg_path(d, x, y, k) {
            pm.stroke_path(&p, &paint(c), &stroke(2.0 * k), Transform::identity(), None);
        }
    }
}

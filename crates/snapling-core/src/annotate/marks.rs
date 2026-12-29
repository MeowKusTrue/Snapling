//! Looks of arrows, labels and numbers: what can be chosen, and how it is painted.

use super::*;
use crate::i18n::{n, t};
use tiny_skia::{Path, StrokeDash};

/// A closed list of looks: its key goes to the config and projects, its label to the panels.
macro_rules! choices {
    ($(#[$m:meta])* $name:ident { $($(#[$v:meta])* $var:ident = $key:literal, $label:expr;)* }) => {
        $(#[$m])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
        pub enum $name { $($(#[$v])* #[serde(rename = $key)] $var,)* }

        impl $name {
            pub const EVERY: &'static [$name] = &[$($name::$var,)*];

            pub fn key(self) -> &'static str {
                match self { $($name::$var => $key,)* }
            }

            pub fn label(self) -> &'static str {
                t(match self { $($name::$var => $label,)* })
            }
        }
    };
}

choices! {
    /// End of an arrow.
    Head {
        #[default]
        Sharp = "sharp", n("Острый наконечник");
        /// Open chevron with round ends.
        Soft = "soft", n("Мягкий наконечник");
        Hollow = "hollow", n("Полый наконечник");
        /// The line itself grows towards the tip.
        Wedge = "wedge", n("Клин");
        Dot = "dot", n("Точка");
        Bar = "bar", n("Черта");
        None = "none", n("Без наконечника");
        /// Sharp on both ends, in files of old versions.
        Double = "double", n("Двойной наконечник");
    }
}

impl Head {
    /// What the panels offer at the end of an arrow, and at its start.
    pub const ENDS: [Head; 7] = [
        Head::Sharp,
        Head::Soft,
        Head::Hollow,
        Head::Wedge,
        Head::Dot,
        Head::Bar,
        Head::None,
    ];
    pub const STARTS: [Head; 4] = [Head::None, Head::Sharp, Head::Dot, Head::Bar];
}

choices! {
    Dash {
        #[default]
        Solid = "solid", n("Сплошная линия");
        Dash = "dash", n("Штрихи");
        Dots = "dots", n("Точки");
    }
}

choices! {
    /// Way of an arrow between its two ends.
    Route {
        #[default]
        Line = "line", n("Прямая");
        Arc = "arc", n("Дуга");
        Elbow = "elbow", n("Уголок");
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ArrowStyle {
    pub head: Head,
    /// Old versions kept only this: the head is where the drag began.
    pub to_start: bool,
    pub tail: Head,
    pub dash: Dash,
    pub route: Route,
    /// How far the middle of an arc is from the straight line, in thousandths of its length.
    pub bend: i16,
}

impl ArrowStyle {
    pub const NEW: Self = Self {
        head: Head::Sharp,
        to_start: false,
        tail: Head::None,
        dash: Dash::Solid,
        route: Route::Line,
        bend: 220,
    };

    /// The same look without the fields of old versions.
    pub fn plain(mut self) -> Self {
        if self.head == Head::Double {
            (self.head, self.tail) = (Head::Sharp, Head::Sharp);
        } else if self.to_start {
            std::mem::swap(&mut self.head, &mut self.tail);
        }
        self.to_start = false;
        self
    }
}

impl Default for ArrowStyle {
    fn default() -> Self {
        Self::NEW
    }
}

choices! {
    TextStyle {
        #[default]
        Outline = "outline", n("Обводка");
        Plain = "plain", n("Простой");
        Plate = "plate", n("Плашка");
        Light = "light", n("Светлая плашка");
        Frame = "frame", n("Рамка");
        Shadow = "shadow", n("Тень");
        Marker = "marker", n("Маркер");
        /// Speech bubble with a tail.
        Bubble = "bubble", n("Выноска");
    }
}

choices! {
    Align {
        #[default]
        Left = "left", n("По левому краю");
        Center = "center", n("По центру");
        Right = "right", n("По правому краю");
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TextLook {
    pub style: TextStyle,
    pub bold: bool,
    pub italic: bool,
    pub align: Align,
}

choices! {
    /// Look of a numbered badge.
    StepStyle {
        /// Filled circle with a contrasting ring.
        #[default]
        Solid = "solid", n("Контрастный круг");
        /// Colored ring around a contrasting fill.
        Ring = "ring", n("Кольцо");
        /// Filled circle over a soft shadow.
        Shadow = "shadow", n("С тенью");
        Square = "square", n("Квадрат");
        /// Map pin pointing down.
        Pin = "pin", n("Метка");
        Diamond = "diamond", n("Ромб");
        Label = "label", n("Плашка");
        Outline = "outline", n("Светлый квадрат");
        Hex = "hex", n("Шестиугольник");
        Bubble = "bubble", n("Выноска");
        /// A ring apart from the circle.
        Target = "target", n("Мишень");
        /// The number alone.
        Bare = "bare", n("Без фона");
    }
}

choices! {
    /// How numbers are written.
    Count {
        #[default]
        Digits = "digits", n("Цифры: 1, 2, 3");
        Letters = "letters", n("Буквы: A, B, C");
        Roman = "roman", n("Римские: I, II, III");
    }
}

impl Count {
    pub fn show(self, n: u32) -> String {
        match self {
            Count::Letters if n > 0 => {
                let mut out = Vec::new();
                let mut n = n;
                while n > 0 {
                    out.push(b'A' + ((n - 1) % 26) as u8);
                    n = (n - 1) / 26;
                }
                out.iter().rev().map(|&b| char::from(b)).collect()
            }
            Count::Roman if (1..4000).contains(&n) => {
                const SIGNS: [(u32, &str); 13] = [
                    (1000, "M"),
                    (900, "CM"),
                    (500, "D"),
                    (400, "CD"),
                    (100, "C"),
                    (90, "XC"),
                    (50, "L"),
                    (40, "XL"),
                    (10, "X"),
                    (9, "IX"),
                    (5, "V"),
                    (4, "IV"),
                    (1, "I"),
                ];
                let mut n = n;
                let mut out = String::new();
                for (value, sign) in SIGNS {
                    while n >= value {
                        out.push_str(sign);
                        n -= value;
                    }
                }
                out
            }
            _ => n.to_string(),
        }
    }
}

/// Tools with a look of their own, in the order of the overlay's rail.
pub const TOOL_KEYS: [&str; 10] = [
    "arrow", "line", "rect", "ellipse", "pen", "marker", "text", "step", "blur", "redact",
];

/// Index in `TOOL_KEYS` of the tool that draws `kind`.
pub fn tool_of(kind: &Kind) -> Option<usize> {
    Some(match kind {
        Kind::Arrow(..) | Kind::Curve(..) => 0,
        Kind::Line(..) => 1,
        Kind::Rect(..) => 2,
        Kind::Ellipse(..) => 3,
        Kind::Pen(..) => 4,
        Kind::Marker(..) => 5,
        Kind::Text(..) => 6,
        Kind::Step(..) => 7,
        Kind::Blur(..) | Kind::BlurArea(..) => 8,
        Kind::Redact(..) => 9,
        Kind::Pixelate(..) | Kind::Patch(..) | Kind::Spotlight(..) => return None,
    })
}

pub const SIZE_RANGE: (f32, f32) = (1.0, 16.0);
/// Most a drawing can be seen through, percent.
pub const MAX_CLEAR: u8 = 80;

/// What a tool last drew with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Look {
    pub color: [u8; 3],
    pub size: f32,
    pub clear: u8,
}

impl Look {
    pub const NEW: Self = Self {
        color: [255, 59, 48],
        size: 4.0,
        clear: 0,
    };
}

pub type Looks = [Look; TOOL_KEYS.len()];

/// `arrow=ff3b30/4/0 text=…`: only what differs from a new tool.
pub fn looks_to_string(looks: &Looks) -> String {
    let changed = TOOL_KEYS
        .iter()
        .zip(looks)
        .filter(|(_, l)| **l != Look::NEW);
    changed
        .map(|(key, l)| {
            let [r, g, b] = l.color;
            format!("{key}={r:02x}{g:02x}{b:02x}/{}/{}", l.size, l.clear)
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// What cannot be read stays as in a new tool.
pub fn looks_from_str(s: &str) -> Looks {
    let mut out = [Look::NEW; TOOL_KEYS.len()];
    for part in s.split_whitespace() {
        let one = || {
            let (key, rest) = part.split_once('=')?;
            let i = TOOL_KEYS.iter().position(|k| *k == key)?;
            let mut rest = rest.split('/');
            let hex = rest.next().filter(|h| h.len() == 6)?;
            let [_, r, g, b] = u32::from_str_radix(hex, 16).ok()?.to_be_bytes();
            let size: f32 = rest.next()?.parse().ok()?;
            let clear: u8 = rest.next()?.parse().ok()?;
            let look = Look {
                color: [r, g, b],
                size: size.clamp(SIZE_RANGE.0, SIZE_RANGE.1),
                clear: clear.min(MAX_CLEAR),
            };
            size.is_finite().then_some((i, look))
        };
        if let Some((i, look)) = one() {
            out[i] = look;
        }
    }
    out
}

/// What new shapes look like, `[draw]` in the config.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrawStyle {
    pub arrow: ArrowStyle,
    /// The arrow follows the hand instead of a straight line.
    pub free: bool,
    pub step: StepStyle,
    pub count: Count,
    /// Font family of new text, `""`: bundled.
    pub font: &'static str,
    pub text: TextLook,
    pub looks: Looks,
}

impl DrawStyle {
    pub const NEW: Self = Self {
        arrow: ArrowStyle::NEW,
        free: false,
        step: StepStyle::Solid,
        count: Count::Digits,
        font: "",
        text: TextLook {
            style: TextStyle::Outline,
            bold: false,
            italic: false,
            align: Align::Left,
        },
        looks: [Look::NEW; TOOL_KEYS.len()],
    };

    /// A new arrow starting at `at`.
    pub fn new_arrow(self, at: Pt) -> Kind {
        if self.free {
            Kind::Curve(vec![at], self.arrow)
        } else {
            Kind::Arrow(at, at, self.arrow)
        }
    }

    /// Takes over how `e` looks, for the panels to show it and the next drawing to match it.
    pub fn learn(&mut self, e: &Element) {
        if let Some(i) = tool_of(&e.kind) {
            self.looks[i] = Look {
                color: e.color,
                size: e.size,
                clear: e.clear,
            };
        }
        match &e.kind {
            Kind::Arrow(_, _, s) => (self.arrow, self.free) = (s.plain(), false),
            Kind::Curve(_, s) => (self.arrow, self.free) = (s.plain(), true),
            Kind::Text(_, _, font, _, look) => (self.font, self.text) = (font, *look),
            Kind::Step(_, _, s, count, _) => (self.step, self.count) = (*s, *count),
            _ => {}
        }
    }

    /// Gives `e` this look; its place, words and number stay.
    pub fn dress(&self, e: &mut Element) {
        if let Some(i) = tool_of(&e.kind) {
            let l = self.looks[i];
            (e.color, e.size, e.clear) = (l.color, l.size, l.clear);
        }
        if let Kind::Curve(pts, s) = &e.kind
            && !self.free
            && let [a, .., b] = pts[..]
        {
            e.kind = Kind::Arrow(a, b, *s);
        }
        match &mut e.kind {
            Kind::Arrow(_, _, s) | Kind::Curve(_, s) => *s = self.arrow,
            Kind::Text(_, _, font, _, look) => (*font, *look) = (self.font, self.text),
            Kind::Step(_, _, s, count, _) => (*s, *count) = (self.step, self.count),
            _ => {}
        }
    }
}

impl Default for DrawStyle {
    fn default() -> Self {
        Self::NEW
    }
}

/// Middle of an arc from `a` to `b`.
pub(super) fn arc_middle(a: Pt, b: Pt, bend: i16) -> Pt {
    let k = f32::from(bend) / 1000.0;
    Pt {
        x: (a.x + b.x) / 2.0 + (b.y - a.y) * k,
        y: (a.y + b.y) / 2.0 - (b.x - a.x) * k,
    }
}

/// The bend that brings the middle of the arc closest to `p`.
pub(super) fn bend_to(a: Pt, b: Pt, p: Pt) -> i16 {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len = (dx * dx + dy * dy).max(1.0);
    let off = (p.x - (a.x + b.x) / 2.0) * dy - (p.y - (a.y + b.y) / 2.0) * dx;
    (off / len * 1000.0).clamp(-2000.0, 2000.0) as i16
}

/// Points an arrow between two ends goes through.
pub fn route(a: Pt, b: Pt, style: ArrowStyle) -> Vec<Pt> {
    match style.route {
        Route::Line => vec![a, b],
        Route::Elbow => vec![a, Pt { x: b.x, y: a.y }, b],
        Route::Arc => {
            let m = arc_middle(a, b, style.bend);
            let q = Pt {
                x: 2.0 * m.x - (a.x + b.x) / 2.0,
                y: 2.0 * m.y - (a.y + b.y) / 2.0,
            };
            (0..=32)
                .map(|i| {
                    let k = i as f32 / 32.0;
                    let u = 1.0 - k;
                    Pt {
                        x: u * u * a.x + 2.0 * u * k * q.x + k * k * b.x,
                        y: u * u * a.y + 2.0 * u * k * q.y + k * k * b.y,
                    }
                })
                .collect()
        }
    }
}

/// A piece of an arrow, for the export and for the live preview alike.
#[derive(Debug, Clone, PartialEq)]
pub enum Ink {
    Stroke(Vec<Pt>, f32),
    Dashed(Vec<Pt>, f32, Dash),
    /// A convex shape.
    Fill(Vec<Pt>),
    /// A line of changing thickness: points with half of it.
    Taper(Vec<(Pt, f32)>),
}

/// On and off lengths of a dashed line, its round caps not counted.
pub fn dash_steps(width: f32, dash: Dash) -> [f32; 2] {
    match dash {
        Dash::Dots => [0.01, width * 2.1],
        _ => [width * 2.6, width * 2.4],
    }
}

/// Everything an arrow along `pts` is made of. A stroke's head follows the last stretch of it,
/// not the jitter of its final pixels.
pub fn arrow_ink(pts: &[Pt], size: f32, style: ArrowStyle) -> Vec<Ink> {
    let style = style.plain();
    let mut shaft = pts.to_vec();
    if pts.len() < 2 {
        return vec![Ink::Stroke(shaft, size)];
    }
    let dist = |a: Pt, b: Pt| (a.x - b.x).hypot(a.y - b.y);
    let mut heads = Vec::new();
    let mut finish = |shaft: &mut Vec<Pt>, head: Head| {
        let grown = if head == Head::Wedge {
            size * 1.35
        } else {
            size
        };
        let len = arrow_head_len(grown);
        let tip = shaft[shaft.len() - 1];
        let tail = shaft.iter().rev().find(|p| dist(**p, tip) >= len);
        let tail = tail.copied().unwrap_or(shaft[0]);
        let [_, l, r] = arrow_head(tail, tip, grown);
        let mid = |a: Pt, b: Pt| Pt {
            x: (a.x + b.x) / 2.0,
            y: (a.y + b.y) / 2.0,
        };
        let base = mid(l, r);
        match head {
            Head::Sharp | Head::Wedge | Head::Double => heads.push(Ink::Fill(vec![tip, l, r])),
            Head::Soft => heads.push(Ink::Stroke(vec![l, tip, r], size)),
            Head::Hollow => heads.push(Ink::Stroke(vec![tip, l, r, tip], size * 0.7)),
            Head::Dot => heads.push(Ink::Fill(circle(tip, (size * 1.5).max(4.0), 28))),
            Head::Bar => {
                let off = |p: Pt| Pt {
                    x: tip.x + p.x - base.x,
                    y: tip.y + p.y - base.y,
                };
                heads.push(Ink::Stroke(vec![off(l), off(r)], size));
            }
            Head::None => {}
        }
        if matches!(
            head,
            Head::Sharp | Head::Wedge | Head::Double | Head::Hollow
        ) {
            while shaft.len() > 1 && dist(shaft[shaft.len() - 1], tip) < dist(base, tip) {
                shaft.pop();
            }
            shaft.push(base);
        }
    };
    finish(&mut shaft, style.head);
    shaft.reverse();
    finish(&mut shaft, style.tail);
    shaft.reverse();
    let body = if style.head == Head::Wedge {
        let total: f32 = shaft.windows(2).map(|w| dist(w[0], w[1])).sum();
        let mut gone = 0.0;
        let mut last = shaft[0];
        let points = shaft.into_iter().map(|p| {
            gone += dist(last, p);
            last = p;
            (p, size * (0.12 + 0.63 * gone / total.max(1.0)))
        });
        Ink::Taper(points.collect())
    } else if style.dash == Dash::Solid {
        Ink::Stroke(shaft, size)
    } else {
        Ink::Dashed(shaft, size, style.dash)
    };
    heads.insert(0, body);
    heads
}

fn circle(c: Pt, r: f32, n: usize) -> Vec<Pt> {
    (0..n)
        .map(|i| {
            let (sin, cos) = (i as f32 / n as f32 * std::f32::consts::TAU).sin_cos();
            Pt {
                x: c.x + r * cos,
                y: c.y + r * sin,
            }
        })
        .collect()
}

/// Edges of a tapering line at each of its points: left and right.
pub fn taper_edges(points: &[(Pt, f32)]) -> Vec<[Pt; 2]> {
    (0..points.len())
        .map(|i| {
            let (c, half) = points[i];
            let a = points[i.saturating_sub(1)].0;
            let b = points[(i + 1).min(points.len() - 1)].0;
            let len = (b.x - a.x).hypot(b.y - a.y).max(0.001);
            let (nx, ny) = (-(b.y - a.y) / len * half, (b.x - a.x) / len * half);
            let side = |s: f32| Pt {
                x: c.x + nx * s,
                y: c.y + ny * s,
            };
            [side(1.0), side(-1.0)]
        })
        .collect()
}

pub(super) fn draw_arrow(pm: &mut PixmapMut<'_>, pts: &[Pt], e: &Element, style: ArrowStyle) {
    let id = Transform::identity();
    let solid = paint(e.color, 255);
    for ink in arrow_ink(pts, e.size, style) {
        match ink {
            Ink::Stroke(pts, w) => {
                if let Some(p) = polyline(&pts) {
                    pm.stroke_path(&p, &solid, &stroke(w), id, None);
                }
            }
            Ink::Dashed(pts, w, dash) => {
                if let Some(p) = polyline(&pts) {
                    let mut line = stroke(w);
                    line.dash = StrokeDash::new(dash_steps(w, dash).to_vec(), 0.0);
                    pm.stroke_path(&p, &solid, &line, id, None);
                }
            }
            Ink::Fill(pts) => {
                if let Some(p) = polygon(&pts) {
                    pm.fill_path(&p, &solid, FillRule::Winding, id, None);
                    if pts.len() == 3 {
                        pm.stroke_path(&p, &solid, &stroke(e.size * 0.5), id, None);
                    }
                }
            }
            Ink::Taper(points) => {
                let edges = taper_edges(&points);
                let left = edges.iter().map(|e| e[0]);
                let around: Vec<Pt> = left.chain(edges.iter().rev().map(|e| e[1])).collect();
                if let Some(p) = polygon(&around) {
                    pm.fill_path(&p, &solid, FillRule::Winding, id, None);
                }
            }
        }
    }
}

/// Box with corners of radius `r`.
fn rounded(a: Pt, b: Pt, r: f32) -> Option<Path> {
    outline(a, b, r, None)
}

/// The same, with a tail from the bottom edge if its size is given.
fn outline(a: Pt, b: Pt, r: f32, tail: Option<f32>) -> Option<Path> {
    let (x0, y0, x1, y1) = (a.x, a.y, b.x, b.y);
    let mut pb = PathBuilder::new();
    pb.move_to(x0 + r, y0);
    pb.line_to(x1 - r, y0);
    pb.quad_to(x1, y0, x1, y0 + r);
    pb.line_to(x1, y1 - r);
    pb.quad_to(x1, y1, x1 - r, y1);
    if let Some(s) = tail {
        let from = x0 + ((x1 - x0) * 0.22).max(r);
        pb.line_to((from + s * 0.8).min(x1 - r), y1);
        pb.line_to(from - s * 0.25, y1 + s);
        pb.line_to(from, y1);
    }
    pb.line_to(x0 + r, y1);
    pb.quad_to(x0, y1, x0, y1 - r);
    pb.line_to(x0, y0 + r);
    pb.quad_to(x0, y0, x0 + r, y0);
    pb.close();
    pb.finish()
}

/// Place of a label's words, without the room its style adds around them.
pub fn text_rect(e: &Element) -> Option<(Pt, Pt)> {
    let Kind::Text(at, s, family, frame, _) = &e.kind else {
        return None;
    };
    let px = text_px(e.size);
    let lines = laid_out(family, s, px, frame.map(|f| f.0));
    let (w, h) = text_size_family(family, &lines, px);
    let (w, h) = frame.map_or((w, h), |f| (f.0, h.max(f.1)));
    let end = Pt {
        x: at.x + w,
        y: at.y + h,
    };
    Some((*at, end))
}

/// Room around the words: left and right, above, below.
pub(super) fn text_room(px: f32, look: TextLook) -> [f32; 3] {
    let slant = if look.italic { px * 0.25 } else { 0.0 };
    match look.style {
        TextStyle::Outline | TextStyle::Plain | TextStyle::Shadow => {
            let edge = (px * 0.12).max(2.0);
            [edge + slant, edge, edge]
        }
        TextStyle::Bubble => [px * 0.47 + slant, px * 0.3, px * 0.95],
        _ => [px * 0.47 + slant, px * 0.3, px * 0.3],
    }
}

/// Glyphs of all lines, aligned in the box and slanted if need be.
fn label_path(
    family: &str,
    text: &str,
    (at, end): (Pt, Pt),
    px: f32,
    look: TextLook,
) -> Option<Path> {
    let line = text_size_family(family, "", px).1;
    let mut all = PathBuilder::new();
    for (i, s) in text.split('\n').enumerate() {
        let free = end.x - at.x - text_size_family(family, s, px).0;
        let shift = match look.align {
            Align::Left => 0.0,
            Align::Center => free / 2.0,
            Align::Right => free,
        };
        let from = Pt {
            x: at.x + shift,
            y: at.y + i as f32 * line,
        };
        let Some(path) = with_family(family, |fonts| text_path_fonts(fonts, s, from, px)) else {
            continue;
        };
        // ponytail: a slant and a thicker stroke stand in for the family's own faces.
        let slant = Transform::from_row(1.0, 0.0, -0.2, 1.0, 0.2 * (from.y + line * 0.78), 0.0);
        match look.italic.then(|| path.clone().transform(slant)).flatten() {
            Some(p) => all.push_path(&p),
            None => all.push_path(&path),
        }
    }
    all.finish()
}

pub(super) fn draw_label(pm: &mut PixmapMut<'_>, e: &Element) {
    let Kind::Text(_, s, family, frame, look) = &e.kind else {
        return;
    };
    let Some((at, end)) = text_rect(e) else {
        return;
    };
    let id = Transform::identity();
    let px = text_px(e.size);
    let lines = laid_out(family, s, px, frame.map(|f| f.0));
    let Some(path) = label_path(family, &lines, (at, end), px, *look) else {
        return;
    };
    let other = contrast(e.color);
    let grown = |x: f32, y: f32| {
        let (a, b) = (at, end);
        let from = Pt {
            x: a.x - x,
            y: a.y - y,
        };
        let to = Pt {
            x: b.x + x,
            y: b.y + y,
        };
        (from, to)
    };
    let (a, b) = grown(px * 0.42, px * 0.25);
    let plate = |pm: &mut PixmapMut<'_>, path: Option<Path>, color: [u8; 3]| {
        if let Some(p) = path {
            pm.fill_path(&p, &paint(color, 255), FillRule::Winding, id, None);
        }
    };
    let mut ink = e.color;
    match look.style {
        TextStyle::Plain => {}
        TextStyle::Outline => {
            let halo = px * if look.bold { 0.24 } else { 0.16 };
            pm.stroke_path(&path, &paint(other, 230), &stroke(halo), id, None);
        }
        TextStyle::Plate => {
            plate(pm, rounded(a, b, px * 0.3), e.color);
            ink = other;
        }
        TextStyle::Light => plate(pm, rounded(a, b, px * 0.3), other),
        TextStyle::Frame => {
            if let Some(p) = rounded(a, b, px * 0.3) {
                let line = stroke((px * 0.1).max(1.5));
                pm.stroke_path(&p, &paint(e.color, 255), &line, id, None);
            }
        }
        TextStyle::Shadow => {
            let t = Transform::from_translate(px * 0.07, px * 0.09);
            let shade = paint([0; 3], 130);
            pm.fill_path(&path, &shade, FillRule::Winding, t, None);
            pm.stroke_path(&path, &shade, &stroke(px * 0.1), t, None);
        }
        TextStyle::Marker => {
            // The highlighter shows the picture through; under white letters it has to be denser.
            let dense = if other == [255; 3] { 225 } else { 160 };
            let (a, b) = grown(px * 0.3, 0.0);
            let a = Pt {
                x: a.x,
                y: a.y + px * 0.08,
            };
            if let Some(p) = rounded(a, b, px * 0.1) {
                pm.fill_path(&p, &paint(e.color, dense), FillRule::Winding, id, None);
            }
            ink = other;
        }
        TextStyle::Bubble => {
            plate(pm, outline(a, b, px * 0.3, Some(px * 0.6)), e.color);
            ink = other;
        }
    }
    pm.fill_path(&path, &paint(ink, 255), FillRule::Winding, id, None);
    let weight = stroke(px * if look.bold { 0.12 } else { 0.045 });
    pm.stroke_path(&path, &paint(ink, 255), &weight, id, None);
}

/// Radius of a badge; a longer sign makes it bigger.
pub fn step_radius(size: f32, n: u32, count: Count) -> f32 {
    let more = count.show(n).chars().count() as f32 - 1.0;
    let per = if count == Count::Roman { 0.14 } else { 0.32 };
    (10.0 + size * 2.5) * (1.0 + per * more)
}

/// How far from its center a badge is painted.
pub(super) fn step_reach(size: f32, n: u32, style: StepStyle, count: Count) -> f32 {
    let k = match style {
        StepStyle::Pin | StepStyle::Bubble => 1.8,
        _ => 1.45,
    };
    step_radius(size, n, count) * k
}

/// Circle of radius `r` around `c` that narrows to a point below it.
fn pin(c: Pt, r: f32) -> Option<Path> {
    const K: f32 = 0.5523;
    let (tx, ty) = (c.x, c.y + r * 1.8);
    let mut pb = PathBuilder::new();
    pb.move_to(tx, ty);
    pb.cubic_to(
        c.x - 0.4 * r,
        c.y + 1.25 * r,
        c.x - r,
        c.y + 0.7 * r,
        c.x - r,
        c.y,
    );
    pb.cubic_to(c.x - r, c.y - K * r, c.x - K * r, c.y - r, c.x, c.y - r);
    pb.cubic_to(c.x + K * r, c.y - r, c.x + r, c.y - K * r, c.x + r, c.y);
    pb.cubic_to(
        c.x + r,
        c.y + 0.7 * r,
        c.x + 0.4 * r,
        c.y + 1.25 * r,
        tx,
        ty,
    );
    pb.close();
    pb.finish()
}

/// Corners of the pointer from a badge of radius `r` at `c`.
pub fn pointer(c: Pt, to: Pt, r: f32) -> [Pt; 3] {
    let len = (to.x - c.x).hypot(to.y - c.y).max(0.001);
    let (nx, ny) = (-(to.y - c.y) / len, (to.x - c.x) / len);
    let side = |s: f32| Pt {
        x: c.x + nx * r * 0.55 * s,
        y: c.y + ny * r * 0.55 * s,
    };
    [side(1.0), to, side(-1.0)]
}

pub(super) fn draw_step(pm: &mut PixmapMut<'_>, e: &Element) {
    let Kind::Step(c, n, style, count, to) = &e.kind else {
        return;
    };
    let c = *c;
    let id = Transform::identity();
    let r = step_radius(e.size, *n, *count);
    let other = contrast(e.color);
    if let Some(to) = to
        && let Some(p) = polygon(&pointer(c, *to, r))
    {
        let edge = stroke((r * 0.2).max(3.0));
        pm.stroke_path(&p, &paint(other, 255), &edge, id, None);
        pm.fill_path(&p, &paint(e.color, 255), FillRule::Winding, id, None);
    }
    let circle = PathBuilder::from_circle(c.x, c.y, r);
    let thin = Some((other, (r * 0.1).max(1.5)));
    let square = |x: f32, y: f32, corner: f32| {
        let a = Pt {
            x: c.x - x,
            y: c.y - y,
        };
        let b = Pt {
            x: c.x + x,
            y: c.y + y,
        };
        (a, b, corner)
    };
    let (path, fill, ring, ink) = match style {
        StepStyle::Solid => {
            if let Some(p) = PathBuilder::from_circle(c.x, c.y, r + 2.5) {
                pm.stroke_path(&p, &paint([0, 0, 0], 210), &stroke(2.0), id, None);
            }
            (
                circle,
                e.color,
                Some(([255; 3], (r * 0.14).max(2.5))),
                other,
            )
        }
        StepStyle::Ring => (circle, other, Some((e.color, (r * 0.2).max(2.5))), e.color),
        StepStyle::Shadow => {
            for (grow, alpha) in [(1.34, 22), (1.22, 30), (1.1, 44)] {
                if let Some(p) = PathBuilder::from_circle(c.x, c.y + r * 0.14, r * grow) {
                    pm.fill_path(&p, &paint([0, 0, 0], alpha), FillRule::Winding, id, None);
                }
            }
            (circle, e.color, None, other)
        }
        StepStyle::Square => {
            let (a, b, k) = square(r * 0.92, r * 0.92, r * 0.32);
            (rounded(a, b, k), e.color, thin, other)
        }
        StepStyle::Pin => (pin(c, r), e.color, thin, other),
        StepStyle::Diamond => {
            let corners = super::marks::circle(c, r * 1.2, 4);
            (polygon(&corners), e.color, thin, other)
        }
        StepStyle::Label => (
            Rect::from_xywh(c.x - r * 1.25, c.y - r * 0.85, r * 2.5, r * 1.7)
                .map(PathBuilder::from_rect),
            e.color,
            Some((other, 3.0)),
            other,
        ),
        StepStyle::Outline => {
            let (a, b, k) = square(r * 0.92, r * 0.92, r * 0.25);
            (rounded(a, b, k), [255; 3], Some((e.color, 3.0)), [17; 3])
        }
        StepStyle::Hex => {
            let corners = super::marks::circle(c, r * 1.12, 6);
            (polygon(&corners), e.color, thin, other)
        }
        StepStyle::Bubble => {
            let (a, b, k) = square(r * 1.1, r * 0.92, r * 0.4);
            (outline(a, b, k, Some(r * 0.6)), e.color, thin, other)
        }
        StepStyle::Target => {
            if let Some(p) = PathBuilder::from_circle(c.x, c.y, r * 1.2) {
                let (under, over) = ((r * 0.24).max(3.5), (r * 0.12).max(1.8));
                pm.stroke_path(&p, &paint(other, 255), &stroke(under), id, None);
                pm.stroke_path(&p, &paint(e.color, 255), &stroke(over), id, None);
            }
            let inner = PathBuilder::from_circle(c.x, c.y, r * 0.92);
            (inner, e.color, None, other)
        }
        StepStyle::Bare => (None, e.color, None, e.color),
    };
    if let Some(p) = path {
        pm.fill_path(&p, &paint(fill, 255), FillRule::Winding, id, None);
        if let Some((color, width)) = ring {
            pm.stroke_path(&p, &paint(color, 255), &stroke(width), id, None);
        }
    }
    let bare = *style == StepStyle::Bare;
    let grow = if bare { 1.35 } else { 1.0 };
    let px = r * 1.3 * grow;
    let Some(p) = text_path(&count.show(*n), Pt::default(), px) else {
        return;
    };
    // Center visible glyphs, not the font's line box; keep long signs inside the badge.
    let b = p.bounds();
    let k = (r * 1.35 * grow / b.width()).min(r * 1.25 * grow / b.height());
    let fit = Transform::from_scale(k.min(1.0), k.min(1.0));
    let Some(p) = p.transform(fit) else {
        return;
    };
    let b = p.bounds();
    let center = Transform::from_translate(
        c.x - (b.left() + b.right()) / 2.0,
        c.y - (b.top() + b.bottom()) / 2.0,
    );
    let Some(p) = p.transform(center) else {
        return;
    };
    if bare {
        pm.stroke_path(&p, &paint(other, 255), &stroke(px * 0.26), id, None);
    }
    pm.fill_path(&p, &paint(ink, 255), FillRule::Winding, id, None);
    let weight = stroke(px * if bare { 0.1 } else { 0.06 });
    pm.stroke_path(&p, &paint(ink, 255), &weight, id, None);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(x: f32, y: f32) -> Pt {
        Pt { x, y }
    }

    fn el(kind: Kind) -> Element {
        Element {
            clear: 0,
            kind,
            color: [255, 59, 48],
            size: 4.0,
        }
    }

    fn text(s: &str, look: TextLook) -> Kind {
        Kind::Text(p(60.0, 40.0), s.into(), "", None, look)
    }

    fn painted(e: &Element) -> Option<(u32, u32, u32, u32)> {
        let mut pm = Pixmap::new(400, 200).unwrap();
        draw(&mut pm.as_mut(), e);
        let w = pm.width();
        let on = |i: &usize| pm.data()[i * 4 + 3] > 8;
        let at: Vec<usize> = (0..pm.data().len() / 4).filter(on).collect();
        let x = |i: &usize| *i as u32 % w;
        Some((
            at.iter().map(x).min()?,
            *at.first()? as u32 / w,
            at.iter().map(x).max()?,
            *at.last()? as u32 / w,
        ))
    }

    /// Repaints and see-through drawings rely on it.
    #[test]
    fn nothing_is_painted_outside_the_bounds() {
        let mut all = Vec::new();
        for &style in TextStyle::EVERY {
            for italic in [false, true] {
                let look = TextLook {
                    style,
                    italic,
                    bold: italic,
                    align: Align::Center,
                };
                all.push(text("Wjg\nи ещё", look));
            }
        }
        for &style in StepStyle::EVERY {
            for to in [None, Some(p(300.0, 150.0))] {
                all.push(Kind::Step(p(90.0, 70.0), 18, style, Count::Roman, to));
            }
        }
        for &head in Head::EVERY {
            for &route in Route::EVERY {
                let style = ArrowStyle {
                    head,
                    route,
                    tail: Head::Bar,
                    bend: -400,
                    ..ArrowStyle::NEW
                };
                all.push(Kind::Arrow(p(80.0, 90.0), p(260.0, 110.0), style));
            }
        }
        for kind in all {
            let e = el(kind);
            let (a, b) = bounds(&e);
            let (x0, y0, x1, y1) = painted(&e).expect("something is painted");
            assert!(
                x0 as f32 >= a.x - 1.0
                    && y0 as f32 >= a.y - 1.0
                    && x1 as f32 <= b.x + 1.0
                    && y1 as f32 <= b.y + 1.0,
                "{:?}: {:?} outside {a:?} {b:?}",
                e.kind,
                (x0, y0, x1, y1)
            );
        }
    }

    #[test]
    fn looks_differ_from_each_other() {
        let shot = |kind: Kind| {
            let mut pm = Pixmap::new(400, 200).unwrap();
            pm.fill(tiny_skia::Color::from_rgba8(90, 120, 90, 255));
            draw(&mut pm.as_mut(), &el(kind));
            pm.data().to_vec()
        };
        let mut seen = Vec::new();
        for &style in TextStyle::EVERY {
            let look = TextLook {
                style,
                ..TextLook::default()
            };
            seen.push(shot(text("a\nbcd", look)));
        }
        for &style in StepStyle::EVERY {
            seen.push(shot(Kind::Step(
                p(90.0, 70.0),
                1,
                style,
                Count::Digits,
                None,
            )));
        }
        for head in Head::ENDS {
            let style = ArrowStyle {
                head,
                ..ArrowStyle::NEW
            };
            seen.push(shot(Kind::Arrow(p(30.0, 50.0), p(200.0, 90.0), style)));
        }
        for &dash in &Dash::EVERY[1..] {
            let style = ArrowStyle {
                dash,
                ..ArrowStyle::NEW
            };
            seen.push(shot(Kind::Arrow(p(30.0, 50.0), p(200.0, 90.0), style)));
        }
        for i in 0..seen.len() {
            assert!(!seen[..i].contains(&seen[i]), "look {i} repeats another");
        }
    }

    #[test]
    fn old_arrows_keep_their_heads() {
        let read = |s: &str| serde_json::from_str::<ArrowStyle>(s).unwrap().plain();
        let one = read(r#"{"head":"soft","to_start":true}"#);
        assert_eq!((one.head, one.tail), (Head::None, Head::Soft));
        let two = read(r#"{"head":"double","to_start":false}"#);
        assert_eq!((two.head, two.tail), (Head::Sharp, Head::Sharp));
        let plain = read(r#"{"head":"sharp","to_start":false}"#);
        assert_eq!((plain.head, plain.tail), (Head::Sharp, Head::None));
        let step: Kind = serde_json::from_str(r#"{"step":[{"x":1.0,"y":2.0},3,"pin"]}"#).unwrap();
        assert_eq!(
            step,
            Kind::Step(p(1.0, 2.0), 3, StepStyle::Pin, Count::Digits, None)
        );
    }

    #[test]
    fn the_middle_grip_bends_an_arc() {
        let style = ArrowStyle {
            route: Route::Arc,
            ..ArrowStyle::NEW
        };
        let mut k = Kind::Arrow(p(10.0, 50.0), p(110.0, 50.0), style);
        drag_handle(&mut k, 2, p(75.0, 90.0), false);
        let mid = handles(&k)[2];
        assert!((mid.y - 90.0).abs() < 0.2 && (mid.x - 60.0).abs() < 0.2);
        let on = p(60.0, 90.0);
        assert!(on_ink(&el(k.clone()), on, 1.0));
        assert!(!on_ink(&el(k), p(60.0, 50.0), 1.0));
    }

    #[test]
    fn numbers_in_letters_and_roman() {
        let show = |c: Count, n: &[u32]| n.iter().map(|n| c.show(*n)).collect::<Vec<_>>();
        assert_eq!(
            show(Count::Letters, &[1, 26, 27, 52, 703]),
            ["A", "Z", "AA", "AZ", "AAA"]
        );
        assert_eq!(
            show(Count::Roman, &[1, 4, 9, 14, 49, 1994]),
            ["I", "IV", "IX", "XIV", "XLIX", "MCMXCIV"]
        );
        assert_eq!(show(Count::Letters, &[0]), ["0"]);
    }

    #[test]
    fn looks_survive_the_config() {
        let mut looks = [Look::NEW; TOOL_KEYS.len()];
        assert_eq!(looks_to_string(&looks), "");
        looks[6] = Look {
            color: [1, 2, 250],
            size: 7.5,
            clear: 40,
        };
        assert_eq!(looks_from_str(&looks_to_string(&looks)), looks);
        let odd = looks_from_str("text=zzzzzz/1/1 pen=ff00ff/900/200 step=я/3/3 arrow line=ff");
        assert_eq!(odd[6], Look::NEW);
        assert_eq!((odd[4].size, odd[4].clear), (16.0, MAX_CLEAR));
    }

    #[test]
    fn a_see_through_drawing_lets_the_picture_show() {
        let shade = |clear| {
            let mut pm = Pixmap::new(60, 60).unwrap();
            pm.fill(tiny_skia::Color::BLACK);
            let look = Element {
                clear,
                ..el(Kind::Line(p(5.0, 30.0), p(55.0, 30.0)))
            };
            draw(&mut pm.as_mut(), &look);
            pm.pixel(30, 30).unwrap().red()
        };
        assert_eq!(shade(0), 255);
        assert!((120..=135).contains(&shade(50)));
    }
}

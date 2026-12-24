//! What a studio video looks like: background, cursor, click effect, format and subtitles.

use crate::i18n::n;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Bg {
    None,
    Solid([u8; 3]),
    Relief,
    Blinds,
    Dots,
    Strings,
    Water,
    /// The video itself, blurred.
    Blur,
    Blueprint,
    Halftone,
    Terrazzo,
    Paper,
    Canyon,
    Image(String),
}

impl Bg {
    pub const LIVE: [Bg; 6] = [
        Bg::Relief,
        Bg::Blinds,
        Bg::Dots,
        Bg::Strings,
        Bg::Water,
        Bg::Blur,
    ];
    pub const STILL: [Bg; 5] = [
        Bg::Blueprint,
        Bg::Halftone,
        Bg::Terrazzo,
        Bg::Paper,
        Bg::Canyon,
    ];
    pub const SOLID: [[u8; 3]; 9] = [
        [0x1C, 0x1D, 0x20],
        [0xF1, 0xEE, 0xE7],
        [0xCD, 0xB8, 0x91],
        [0xB0, 0x56, 0x3B],
        [0x4C, 0x5B, 0x3C],
        [0x1F, 0x3B, 0x34],
        [0x1B, 0x2A, 0x41],
        [0x4A, 0x2A, 0x3C],
        [0xFF, 0x8A, 0x1F],
    ];

    /// Moves by itself or with the video.
    pub fn live(&self) -> bool {
        Self::LIVE.contains(self)
    }

    pub fn title(&self) -> &'static str {
        match self {
            Bg::None => n("Нет"),
            Bg::Solid(_) => n("Цвет"),
            Bg::Relief => n("Рельеф"),
            Bg::Blinds => n("Жалюзи"),
            Bg::Dots => n("Точки"),
            Bg::Strings => n("Струны"),
            Bg::Water => n("Вода"),
            Bg::Blur => n("Размытый кадр"),
            Bg::Blueprint => n("Чертёж"),
            Bg::Halftone => n("Растр"),
            Bg::Terrazzo => n("Терраццо"),
            Bg::Paper => n("Бумага"),
            Bg::Canyon => n("Каньон"),
            Bg::Image(_) => n("Своя картинка"),
        }
    }
}

macro_rules! choice {
    ($(#[$m:meta])* $name:ident {
        $f:ident = $ft:expr,
        $($(#[$vm:meta])* $v:ident = $t:expr),+ $(,)?
    }) => {
        $(#[$m])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
        pub enum $name {
            #[default]
            $f,
            $($(#[$vm])* $v),+
        }

        impl $name {
            pub const ALL: &'static [$name] = &[$name::$f, $($name::$v),+];

            pub fn title(self) -> &'static str {
                match self {
                    $name::$f => $ft,
                    $($name::$v => $t),+
                }
            }
        }
    };
}

choice!(CursorStyle {
    Classic = n("Классика"),
    Black = n("Чёрный"),
    Soft = n("Мягкий"),
    Tinted = n("Цветной"),
    Pixel = n("Пиксель"),
    Touch = n("Касание"),
    Marker = n("Маркер"),
    Cross = n("Прицел"),
    Outline = n("Контур"),
    Trail = n("Со шлейфом"),
    /// Leans the way it moves.
    Lively = n("Живой"),
    /// Darker around the cursor.
    Spotlight = n("Прожектор"),
});

choice!(ClickFx {
    Ring = n("Кольцо"),
    Ripple = n("Рябь"),
    Sparks = n("Искры"),
    Confetti = n("Конфетти"),
    Flash = n("Вспышка"),
    Press = n("Нажатие"),
    None = n("Нет"),
});

choice!(Format {
    Wide = n("Экран"),
    Tall = n("TikTok 9:16"),
    Square = n("Квадрат 1:1"),
});

choice!(
    /// Where the screen goes in a `Tall` or `Square` picture.
    Layout {
        Follow = n("За курсором"),
        Fit = n("Целиком"),
        /// The camera above, the screen following the cursor below.
        CamTop = n("Камера сверху"),
    }
);

choice!(CapStyle {
    Box = n("Плашка на слове"),
    Karaoke = n("Караоке"),
    Single = n("По одному слову"),
    Plate = n("Подложка"),
    Typed = n("Печать"),
    Quiet = n("Тихие"),
});

choice!(
    /// How a subtitle line comes in.
    CapMotion {
        Pop = n("Подпрыгивает"),
        Rise = n("Всплывает"),
        Drop = n("Падает сверху"),
        Slide = n("Выезжает сбоку"),
        Zoom = n("Наезжает"),
        Swing = n("Качается"),
        Words = n("Слово за словом"),
        Letters = n("По буквам"),
        Fade = n("Проявляется"),
        Still = n("Без анимации"),
    }
);

choice!(
    /// How the plate of `CapStyle::Box` gets from word to word.
    PlateFx {
        Glide = n("Скользит"),
        /// The front edge runs ahead, the back one catches up.
        Stretch = n("Тянется"),
        /// Over an arc, squashed on landing.
        Jump = n("Прыгает"),
        /// A new one bursts under every word.
        Burst = n("Выскакивает"),
        /// Fills the word from left to right while it is said.
        Fill = n("Заливает"),
        /// Turns over from word to word.
        Flip = n("Переворачивается"),
        /// Swept in like a felt-tip pen, slightly askew.
        Marker = n("Маркер"),
        /// Only a line below the word.
        Under = n("Подчёркивает"),
        /// Only an outline around the word.
        Frame = n("Рамка"),
        /// Stays behind every word already said.
        Trail = n("Оставляет след"),
    }
);

choice!(
    /// Corners of the plate.
    PlateShape {
        Round = n("Скруглённая"),
        Pill = n("Капсула"),
        Square = n("Прямая"),
        Slant = n("Наклонная"),
    }
);

choice!(
    /// What the word being said does by itself.
    WordFx {
        None = n("Ничего"),
        Grow = n("Растёт"),
        Hop = n("Подскакивает"),
        Tilt = n("Наклоняется"),
        Shake = n("Дрожит"),
    }
);

/// A spoken word, seconds of the recording.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Word {
    pub start: f64,
    pub end: f64,
    pub text: String,
    /// Place of the line this word begins, instead of `Caps::x` and `Caps::y`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<(f32, f32)>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Caps {
    pub on: bool,
    pub style: CapStyle,
    pub motion: CapMotion,
    pub plate: PlateFx,
    pub shape: PlateShape,
    pub word: WordFx,
    /// 0.5..2 times the usual size.
    pub size: f32,
    /// Words shown at once, 1..8.
    pub words: u32,
    /// Centre of the text, share of the width from the left, 0.05..0.95.
    pub x: f32,
    /// Centre of the text, share of the height from the top, 0.05..0.95.
    pub y: f32,
    /// Turn of the text in degrees, -30..30.
    pub angle: f32,
    pub tint: [u8; 3],
}

impl Default for Caps {
    fn default() -> Self {
        Self {
            on: true,
            style: CapStyle::default(),
            motion: CapMotion::default(),
            plate: PlateFx::default(),
            shape: PlateShape::default(),
            word: WordFx::default(),
            size: 1.0,
            words: 4,
            x: 0.5,
            y: 0.72,
            angle: 0.0,
            tint: [0xFF, 0x8A, 0x1F],
        }
    }
}

/// The camera picture as a circle over the screen.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Cam {
    pub on: bool,
    /// Centre, share of the picture.
    pub x: f32,
    pub y: f32,
    /// Diameter, share of the shorter side, 0.1..0.6.
    pub size: f32,
}

impl Default for Cam {
    fn default() -> Self {
        Self {
            on: true,
            x: 0.86,
            y: 0.16,
            size: 0.26,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Look {
    pub bg: Bg,
    /// Live backgrounds stand still when off.
    pub alive: bool,
    /// Empty margin around the picture, % of each side, 0..20.
    pub pad: f32,
    /// Corner radius in pixels of a 1080-high picture, 0..48.
    pub radius: f32,
    pub shadow: bool,
    pub style: CursorStyle,
    /// 1..3 times the cursor of the screen.
    pub cursor: f32,
    /// Colour of `CursorStyle::Tinted`.
    pub tint: [u8; 3],
    pub smooth: bool,
    /// The cursor fades out after 2 s without moving.
    pub hide_idle: bool,
    pub click: ClickFx,
    pub click_tint: [u8; 3],
    /// Size of the click effect, 0.5..2.
    pub click_power: f32,
    pub zoom: bool,
    /// 1.25..4.
    pub level: f32,
    pub format: Format,
    pub layout: Layout,
    pub cam: Cam,
    pub caps: Caps,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            bg: Bg::Relief,
            alive: true,
            pad: 6.0,
            radius: 14.0,
            shadow: true,
            style: CursorStyle::default(),
            cursor: 1.5,
            tint: [0xFF, 0x8A, 0x1F],
            smooth: true,
            hide_idle: false,
            click: ClickFx::default(),
            click_tint: [0xFF, 0x8A, 0x1F],
            click_power: 1.0,
            zoom: true,
            level: 2.0,
            format: Format::default(),
            layout: Layout::default(),
            cam: Cam::default(),
            caps: Caps::default(),
        }
    }
}

impl Look {
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// Out-of-range numbers are brought back.
    pub fn from_json(s: &str) -> Option<Self> {
        let mut l: Self = serde_json::from_str(s).ok()?;
        l.pad = l.pad.clamp(0.0, 20.0);
        l.radius = l.radius.clamp(0.0, 48.0);
        l.cursor = l.cursor.clamp(1.0, 3.0);
        l.click_power = l.click_power.clamp(0.5, 2.0);
        l.level = l.level.clamp(1.25, 4.0);
        l.cam.x = l.cam.x.clamp(0.0, 1.0);
        l.cam.y = l.cam.y.clamp(0.0, 1.0);
        l.cam.size = l.cam.size.clamp(0.1, 0.6);
        l.caps.size = l.caps.size.clamp(0.5, 2.0);
        l.caps.words = l.caps.words.clamp(1, 8);
        l.caps.x = l.caps.x.clamp(0.05, 0.95);
        l.caps.y = l.caps.y.clamp(0.05, 0.95);
        l.caps.angle = l.caps.angle.clamp(-30.0, 30.0);
        Some(l)
    }

    /// The size of the finished video for a recording of `w`×`h`.
    pub fn out_size(&self, w: u32, h: u32) -> (u32, u32) {
        match self.format {
            Format::Wide => (w & !1, h & !1),
            Format::Tall => (1080, 1920),
            Format::Square => (1080, 1080),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_round_trips_and_clamps() {
        let mut l = Look {
            bg: Bg::Image("a.png".into()),
            format: Format::Tall,
            ..Look::default()
        };
        assert_eq!(Look::from_json(&l.to_json()), Some(l.clone()));
        l.pad = 90.0;
        assert_eq!(Look::from_json(&l.to_json()).unwrap().pad, 20.0);
        assert_eq!(Look::from_json("{}"), Some(Look::default()));
        assert_eq!(Look::from_json("x"), None);
    }

    #[test]
    fn sizes_follow_the_format() {
        let l = |format| Look {
            format,
            ..Look::default()
        };
        assert_eq!(l(Format::Wide).out_size(1367, 769), (1366, 768));
        assert_eq!(l(Format::Tall).out_size(2560, 1440), (1080, 1920));
    }
}

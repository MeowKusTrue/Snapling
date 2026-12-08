//! One-click sets of recording options.

use crate::config::{KeysMode, Record, RecordFormat, Scale};
use crate::i18n::t;

/// The limit of the chat preset; the other presets drop it.
const CHAT_SECONDS: u32 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preset {
    Bug,
    Game,
    Tutorial,
    Chat,
}

impl Preset {
    pub const ALL: [Preset; 4] = [Preset::Bug, Preset::Game, Preset::Tutorial, Preset::Chat];

    pub fn title(self) -> &'static str {
        match self {
            Preset::Bug => t("Баг-репорт"),
            Preset::Game => t("Игра"),
            Preset::Tutorial => t("Туториал"),
            Preset::Chat => t("GIF для чата"),
        }
    }

    pub fn apply(self, r: &mut Record) {
        let keep = if r.max_seconds == CHAT_SECONDS {
            0
        } else {
            r.max_seconds
        };
        let (format, fps, system, mic, clicks, keys, quality, scale, max) = match self {
            Preset::Bug => (
                RecordFormat::Mp4,
                30,
                false,
                true,
                true,
                KeysMode::Shortcuts,
                1,
                Scale::Source,
                keep,
            ),
            Preset::Game => (
                RecordFormat::Mp4,
                60,
                true,
                false,
                false,
                KeysMode::Off,
                2,
                Scale::Source,
                keep,
            ),
            Preset::Tutorial => (
                RecordFormat::Mp4,
                30,
                true,
                true,
                true,
                KeysMode::Shortcuts,
                r.quality,
                Scale::P1080,
                keep,
            ),
            Preset::Chat => (
                RecordFormat::Gif,
                15,
                false,
                false,
                true,
                KeysMode::Off,
                r.quality,
                r.scale,
                CHAT_SECONDS,
            ),
        };
        *r = Record {
            format,
            fps,
            system_audio: system,
            mic,
            clicks,
            keys,
            quality,
            scale,
            max_seconds: max,
            ..*r
        };
    }

    /// The record options the preset sets, as `[record]` keys.
    pub fn pairs(self, base: Record) -> Vec<(&'static str, toml::Value)> {
        let mut r = base;
        self.apply(&mut r);
        vec![
            ("format", r.format.extension().into()),
            ("fps", i64::from(r.fps).into()),
            ("max_seconds", i64::from(r.max_seconds).into()),
            ("quality", i64::from(r.quality).into()),
            ("system_audio", r.system_audio.into()),
            ("mic", r.mic.into()),
            ("scale", r.scale.key().into()),
            ("clicks", r.clicks.into()),
            ("keys", r.keys.key().into()),
        ]
    }

    pub fn matches(self, r: &Record) -> bool {
        let mut x = *r;
        self.apply(&mut x);
        if self != Preset::Chat {
            x.max_seconds = r.max_seconds;
        }
        x == *r
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn apply_sets_values_and_matches() {
        let mut r = Record::default();
        Preset::Chat.apply(&mut r);
        assert_eq!(
            (r.format, r.fps, r.max_seconds),
            (RecordFormat::Gif, 15, 10)
        );
        assert!(!r.system_audio && !r.mic && r.clicks && r.keys == KeysMode::Off);
        assert!(Preset::Chat.matches(&r) && !Preset::Game.matches(&r));
        Preset::Game.apply(&mut r);
        assert_eq!((r.fps, r.quality, r.max_seconds), (60, 2, 0));
        assert!(r.system_audio && !r.mic && !r.clicks);
        r.max_seconds = 60;
        Preset::Bug.apply(&mut r);
        assert_eq!(r.max_seconds, 60);
        assert!(Preset::Bug.matches(&r));
        Preset::Tutorial.apply(&mut r);
        assert!(r.scale == Scale::P1080 && r.system_audio && r.mic);
        Preset::Bug.apply(&mut r);
        assert!(Preset::Bug.matches(&r) && r.mic && !r.system_audio && r.scale == Scale::Source);
    }

    #[test]
    fn update_many_keeps_comments() {
        let dir = std::env::temp_dir().join(format!("snapling-preset-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("config.toml");
        Config::load_or_create(&path).unwrap();
        let base = Record::default();
        Config::update_many(&path, "record", &Preset::Game.pairs(base)).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("# Формат записи"));
        let cfg = Config::load_or_create(&path).unwrap();
        assert!(Preset::Game.matches(&cfg.record));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

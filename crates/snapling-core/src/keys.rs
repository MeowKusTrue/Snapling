use crate::config::KeysMode;
use crate::hotkey::Hotkey;

const MAX_CHARS: usize = 24;

#[derive(Clone, Copy, Default)]
pub struct Mods {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
}

pub enum Key {
    Char(char),
    Named(String),
}

/// What the key pill shows right now.
#[derive(Default)]
pub struct Typed {
    pub text: String,
    typing: bool,
    /// Combos of the app itself: never shown.
    pub hide: Vec<Hotkey>,
}

impl Typed {
    pub fn hiding(hide: Vec<Hotkey>) -> Self {
        Self {
            hide,
            ..Self::default()
        }
    }

    pub fn reset(&mut self) {
        self.text.clear();
        self.typing = false;
    }

    /// Takes one key press; whether the text changed.
    pub fn press(&mut self, mode: KeysMode, m: Mods, key: Key) -> bool {
        if mode == KeysMode::Off {
            return false;
        }
        let shortcut = m.ctrl || m.alt || m.win;
        match key {
            Key::Char(c) if !shortcut => {
                if mode != KeysMode::All {
                    return false;
                }
                if !self.typing {
                    self.text.clear();
                    self.typing = true;
                }
                self.text.push(c);
                while self.text.chars().count() > MAX_CHARS {
                    self.text.remove(0);
                }
            }
            key => {
                let name = match key {
                    Key::Char(' ') => "Space".to_string(),
                    Key::Char(c) => c.to_uppercase().collect(),
                    Key::Named(n) => n,
                };
                self.text.clear();
                for (on, s) in [
                    (m.ctrl, "Ctrl+"),
                    (m.alt, "Alt+"),
                    (m.shift, "Shift+"),
                    (m.win, "Win+"),
                ] {
                    if on {
                        self.text.push_str(s);
                    }
                }
                self.text.push_str(&name);
                self.typing = false;
                if !self.hide.is_empty()
                    && Hotkey::parse(&self.text).is_ok_and(|h| self.hide.contains(&h))
                {
                    self.text.clear();
                    return false;
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Mods = Mods {
        ctrl: false,
        alt: false,
        shift: false,
        win: false,
    };

    #[test]
    fn shortcuts_hide_plain_chars() {
        let mut t = Typed::default();
        assert!(!t.press(KeysMode::Shortcuts, NONE, Key::Char('a')));
        assert!(t.text.is_empty());
        assert!(!t.press(KeysMode::Off, NONE, Key::Named("Esc".into())));
    }

    #[test]
    fn shortcut_label() {
        let mut t = Typed::default();
        let m = Mods {
            ctrl: true,
            shift: true,
            ..NONE
        };
        assert!(t.press(KeysMode::Shortcuts, m, Key::Char('s')));
        assert_eq!(t.text, "Ctrl+Shift+S");
        assert!(t.press(KeysMode::Shortcuts, NONE, Key::Named("Esc".into())));
        assert_eq!(t.text, "Esc");
        let win = Mods { win: true, ..NONE };
        t.press(KeysMode::Shortcuts, win, Key::Char(' '));
        assert_eq!(t.text, "Win+Space");
    }

    #[test]
    fn all_accumulates_and_trims() {
        let mut t = Typed::default();
        for c in "hello".chars() {
            t.press(KeysMode::All, NONE, Key::Char(c));
        }
        assert_eq!(t.text, "hello");
        t.press(KeysMode::All, NONE, Key::Named("Enter".into()));
        assert_eq!(t.text, "Enter");
        t.press(KeysMode::All, NONE, Key::Char('x'));
        assert_eq!(t.text, "x");
        for _ in 0..40 {
            t.press(KeysMode::All, NONE, Key::Char('a'));
        }
        assert_eq!(t.text.chars().count(), MAX_CHARS);
    }

    #[test]
    fn reset_starts_a_new_text() {
        let mut t = Typed::default();
        t.press(KeysMode::All, NONE, Key::Char('a'));
        t.press(KeysMode::All, NONE, Key::Char('b'));
        t.reset();
        t.press(KeysMode::All, NONE, Key::Char('c'));
        assert_eq!(t.text, "c");
    }

    #[test]
    fn altgr_char_is_plain() {
        let mut t = Typed::default();
        assert!(!t.press(KeysMode::Shortcuts, NONE, Key::Char('@')));
        assert!(t.press(KeysMode::All, NONE, Key::Char('@')));
        assert_eq!(t.text, "@");
    }

    #[test]
    fn own_hotkey_is_hidden() {
        let mut t = Typed {
            hide: vec![
                Hotkey::parse("Ctrl+Alt+F10").unwrap(),
                Hotkey::parse("PrintScreen").unwrap(),
            ],
            ..Typed::default()
        };
        let m = Mods {
            ctrl: true,
            alt: true,
            ..NONE
        };
        assert!(!t.press(KeysMode::Shortcuts, m, Key::Named("F10".into())));
        assert!(t.text.is_empty());
        assert!(!t.press(KeysMode::All, NONE, Key::Named("PrtScn".into())));
        assert!(t.press(KeysMode::All, NONE, Key::Named("F10".into())));
    }
}

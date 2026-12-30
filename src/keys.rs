//! What Roshot can do and the keyboard shortcuts for it. No platform code, so `cargo test` runs anywhere.

use std::fmt;

/// Something a menu item and a shortcut can start. To add one, add it here and to [`ACTIONS`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    Area,
    Window,
    Screen,
    Text,
    Repeat,
    RecordArea,
    RecordScreen,
}

pub struct Info {
    pub action: Action,
    /// Part of the name the shortcut is stored under, so never change it.
    pub id: &'static str,
    pub title: &'static str,
    /// An SF Symbol.
    pub icon: &'static str,
    /// The virtual key code of the default shortcut, which is pressed with Option and Shift.
    pub key: Option<u16>,
}

/// Every action, in the order of the menu and of the Shortcuts settings.
pub const ACTIONS: &[Info] = &[
    Info { action: Action::Area, id: "area", title: "Capture Area", icon: "rectangle.dashed", key: Some(21) },
    Info { action: Action::Window, id: "window", title: "Capture Window", icon: "macwindow", key: Some(23) },
    Info { action: Action::Screen, id: "screen", title: "Capture Screen", icon: "display", key: Some(20) },
    Info { action: Action::Text, id: "text", title: "Copy Text from Screen", icon: "text.viewfinder", key: Some(22) },
    Info { action: Action::Repeat, id: "repeat", title: "Repeat Last Area", icon: "arrow.clockwise", key: None },
    Info { action: Action::RecordArea, id: "recordArea", title: "Record Area", icon: "record.circle", key: Some(26) },
    Info {
        action: Action::RecordScreen,
        id: "recordScreen",
        title: "Record Screen",
        icon: "menubar.dock.rectangle.badge.record",
        key: Some(28),
    },
];

impl Action {
    pub fn info(self) -> &'static Info {
        ACTIONS.iter().find(|i| i.action == self).expect("every action is in the table")
    }
}

/// Modifier keys, as a set.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct Mods(u8);

impl Mods {
    pub const CONTROL: Mods = Mods(1);
    pub const OPTION: Mods = Mods(2);
    pub const SHIFT: Mods = Mods(4);
    pub const COMMAND: Mods = Mods(8);
    /// In the order Apple writes them.
    const ALL: [(Mods, char, &str); 4] = [
        (Self::CONTROL, '⌃', "control"),
        (Self::OPTION, '⌥', "option"),
        (Self::SHIFT, '⇧', "shift"),
        (Self::COMMAND, '⌘', "command"),
    ];

    pub const fn with(self, other: Mods) -> Mods {
        Mods(self.0 | other.0)
    }

    pub fn has(self, other: Mods) -> bool {
        self.0 & other.0 == other.0
    }
}

impl fmt::Display for Mods {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        Self::ALL.iter().filter(|m| self.has(m.0)).try_for_each(|m| write!(f, "{}", m.1))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Shortcut {
    /// Virtual key code: a place on the keyboard, whatever the layout prints there.
    pub code: u16,
    pub mods: Mods,
}

impl Shortcut {
    /// The form kept in the preferences, for example `option+shift+21`.
    pub fn store(self) -> String {
        let mods = Mods::ALL.iter().filter(|m| self.mods.has(m.0)).map(|m| format!("{}+", m.2));
        mods.collect::<String>() + &self.code.to_string()
    }

    /// Reads [`Self::store`]. Anything else, including the empty text of a cleared shortcut, is `None`.
    pub fn parse(s: &str) -> Option<Self> {
        let mut parts = s.split('+').rev();
        let code = parts.next()?.parse().ok().filter(|c| *c < 128)?;
        let mods = parts.try_fold(Mods::default(), |all, p| {
            Mods::ALL.iter().find(|m| m.2 == p).map(|m| all.with(m.0)) // Unknown words make it invalid.
        })?;
        Some(Self { code, mods })
    }

    /// Whether it can be pressed without getting in the way of typing.
    pub fn is_safe(self) -> bool {
        is_function_key(self.code) || self.mods.0 & !Mods::SHIFT.0 != 0
    }

    /// The caps to press, one by one. `typed` is what the user's keyboard layout puts on the key.
    pub fn caps(self, typed: Option<char>) -> Vec<String> {
        let mods = Mods::ALL.iter().filter(|m| self.mods.has(m.0)).map(|m| m.1.to_string());
        mods.chain([key_name(self.code, typed)]).collect()
    }

    /// For example `⌥⇧4`.
    pub fn label(self, typed: Option<char>) -> String {
        self.caps(typed).concat()
    }
}

/// The shortcut an action starts with. Older versions could switch all of them to Command and Shift.
pub fn default(action: Action, command: bool) -> Option<Shortcut> {
    let mods = Mods::SHIFT.with(if command { Mods::COMMAND } else { Mods::OPTION });
    action.info().key.map(|code| Shortcut { code, mods })
}

/// The other action that already has this shortcut.
pub fn taken_by(s: Shortcut, by: Action, get: impl Fn(Action) -> Option<Shortcut>) -> Option<Action> {
    ACTIONS.iter().map(|i| i.action).find(|a| *a != by && get(*a) == Some(s))
}

fn is_function_key(code: u16) -> bool {
    special(code).is_some_and(|(name, _)| name.len() > 1 && name.starts_with('F'))
}

/// Keys that read the same on every layout: their name and the character a menu item needs to show them.
fn special(code: u16) -> Option<(&'static str, char)> {
    Some(match code {
        36 => ("↩", '\r'),
        48 => ("⇥", '\t'),
        49 => ("Space", ' '),
        51 => ("⌫", '\u{8}'),
        53 => ("⎋", '\u{1b}'),
        76 => ("⌤", '\u{3}'),
        115 => ("↖", '\u{f729}'),
        116 => ("⇞", '\u{f72c}'),
        117 => ("⌦", '\u{f728}'),
        119 => ("↘", '\u{f72b}'),
        121 => ("⇟", '\u{f72d}'),
        123 => ("←", '\u{f702}'),
        124 => ("→", '\u{f703}'),
        125 => ("↓", '\u{f701}'),
        126 => ("↑", '\u{f700}'),
        122 => ("F1", '\u{f704}'),
        120 => ("F2", '\u{f705}'),
        99 => ("F3", '\u{f706}'),
        118 => ("F4", '\u{f707}'),
        96 => ("F5", '\u{f708}'),
        97 => ("F6", '\u{f709}'),
        98 => ("F7", '\u{f70a}'),
        100 => ("F8", '\u{f70b}'),
        101 => ("F9", '\u{f70c}'),
        109 => ("F10", '\u{f70d}'),
        103 => ("F11", '\u{f70e}'),
        111 => ("F12", '\u{f70f}'),
        105 => ("F13", '\u{f710}'),
        107 => ("F14", '\u{f711}'),
        113 => ("F15", '\u{f712}'),
        106 => ("F16", '\u{f713}'),
        64 => ("F17", '\u{f714}'),
        79 => ("F18", '\u{f715}'),
        80 => ("F19", '\u{f716}'),
        90 => ("F20", '\u{f717}'),
        _ => return None,
    })
}

/// What a US keyboard prints on the key, for when the layout cannot be read.
fn us(code: u16) -> Option<char> {
    // Codes 0 to 50, with a space where there is no printing key.
    const KEYS: &str = "asdfhgzxcv§bqweryt123465=97-80]ou[ip lj'k;\\,/nm.  `";
    const PAD: [(u16, char); 16] = [
        (65, '.'),
        (67, '*'),
        (69, '+'),
        (75, '/'),
        (78, '-'),
        (81, '='),
        (82, '0'),
        (83, '1'),
        (84, '2'),
        (85, '3'),
        (86, '4'),
        (87, '5'),
        (88, '6'),
        (89, '7'),
        (91, '8'),
        (92, '9'),
    ];
    KEYS.chars().nth(code as usize).filter(|c| *c != ' ').or_else(|| PAD.iter().find(|p| p.0 == code).map(|p| p.1))
}

fn printed(code: u16, typed: Option<char>) -> Option<char> {
    typed.filter(|c| !c.is_control() && !c.is_whitespace()).or_else(|| us(code))
}

fn key_name(code: u16, typed: Option<char>) -> String {
    match (special(code), printed(code, typed)) {
        (Some((name, _)), _) => name.into(),
        // Some letters, such as ß, become two in upper case.
        (_, Some(c)) if c.to_uppercase().count() == 1 => c.to_uppercase().collect(),
        (_, Some(c)) => c.into(),
        _ => format!("Key {code}"),
    }
}

/// The key equivalent of a menu item with this shortcut.
pub fn menu_key(code: u16, typed: Option<char>) -> Option<char> {
    special(code).map(|s| s.1).or_else(|| printed(code, typed))
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Shortcut = Shortcut { code: 21, mods: Mods::OPTION.with(Mods::SHIFT) };

    #[test]
    fn labels() {
        assert_eq!(AREA.label(None), "⌥⇧4");
        assert_eq!(AREA.caps(Some('$')), ["⌥", "⇧", "$"]);
        let all = Mods::COMMAND.with(Mods::SHIFT).with(Mods::CONTROL).with(Mods::OPTION);
        assert_eq!(Shortcut { code: 0, mods: all }.label(Some('q')), "⌃⌥⇧⌘Q");
        assert_eq!(Shortcut { code: 1, mods: Mods::COMMAND }.label(Some('ß')), "⌘ß");
        assert_eq!(Shortcut { code: 96, mods: Mods::default() }.label(Some('\u{10}')), "F5");
        assert_eq!(Shortcut { code: 49, mods: Mods::CONTROL }.label(Some(' ')), "⌃Space");
        assert_eq!(Shortcut { code: 127, mods: Mods::CONTROL }.label(None), "⌃Key 127");
    }

    #[test]
    fn fallback_keys_match_the_keyboard() {
        for (code, c) in [(0, 'a'), (12, 'q'), (20, '3'), (21, '4'), (22, '6'), (23, '5'), (31, 'o'), (35, 'p')] {
            assert_eq!(us(code), Some(c));
        }
        for (code, c) in [(37, 'l'), (38, 'j'), (43, ','), (46, 'm'), (47, '.'), (50, '`'), (86, '4')] {
            assert_eq!(us(code), Some(c));
        }
        assert_eq!((us(36), us(48), us(127)), (None, None, None));
    }

    #[test]
    fn stored_text_round_trips() {
        assert_eq!(AREA.store(), "option+shift+21");
        for bits in 0..16 {
            let s = Shortcut { code: bits as u16 * 7, mods: Mods(bits) };
            assert_eq!(Shortcut::parse(&s.store()), Some(s));
        }
        for bad in ["", "option+", "option+shift", "hyper+21", "+21", "21+option", "option+128", "option+-1"] {
            assert_eq!(Shortcut::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn typing_is_never_a_shortcut() {
        let safe = |code, mods| Shortcut { code, mods }.is_safe();
        assert!(!safe(0, Mods::default()) && !safe(0, Mods::SHIFT) && !safe(49, Mods::SHIFT));
        assert!(safe(0, Mods::CONTROL) && safe(0, Mods::OPTION) && safe(0, Mods::COMMAND.with(Mods::SHIFT)));
        assert!(safe(96, Mods::default()) && safe(111, Mods::SHIFT));
        assert!(!safe(3, Mods::default()), "the letter F is not a function key");
    }

    #[test]
    fn finds_the_action_in_the_way() {
        let get = |a| default(a, false);
        assert_eq!(taken_by(AREA, Action::Repeat, get), Some(Action::Area));
        assert_eq!(taken_by(AREA, Action::Area, get), None);
        assert_eq!(taken_by(Shortcut { code: 0, mods: Mods::COMMAND }, Action::Area, get), None);
    }

    #[test]
    fn the_table_is_sound() {
        for i in ACTIONS {
            assert_eq!(ACTIONS.iter().filter(|o| o.id == i.id || o.action == i.action).count(), 1, "{}", i.id);
            for command in [false, true] {
                if let Some(s) = default(i.action, command) {
                    assert!(s.is_safe());
                    assert_eq!(taken_by(s, i.action, |a| default(a, command)), None);
                }
            }
        }
        assert_eq!(default(Action::Area, true).unwrap().label(None), "⇧⌘4");
        assert_eq!(default(Action::Repeat, false), None);
    }

    #[test]
    fn menu_keys() {
        assert_eq!(menu_key(21, None), Some('4'));
        assert_eq!(menu_key(0, Some('q')), Some('q'));
        assert_eq!(menu_key(122, None), Some('\u{f704}'));
        assert_eq!(menu_key(127, None), None);
    }
}

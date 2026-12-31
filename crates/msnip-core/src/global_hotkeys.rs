//! Global hotkey model, canonical keystroke strings, Qt `QKeySequence` integer
//! conversion (for KDE `KGlobalAccel` D-Bus), and physical keycode mapping.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GlobalHotkeyAction {
    Snip,
    Paste,
    TogglePins,
    FullScreen,
    DelaySnip,
    RepeatLast,
    QuickOcr,
    ToggleClickThrough,
    RestoreClickThrough,
    ToggleShelf,
}

impl GlobalHotkeyAction {
    pub const ALL: [Self; 10] = [
        Self::Snip,
        Self::Paste,
        Self::TogglePins,
        Self::FullScreen,
        Self::DelaySnip,
        Self::RepeatLast,
        Self::QuickOcr,
        Self::ToggleClickThrough,
        Self::RestoreClickThrough,
        Self::ToggleShelf,
    ];

    pub const fn key_id(self) -> &'static str {
        match self {
            Self::Snip => "snip",
            Self::Paste => "paste",
            Self::TogglePins => "togglePins",
            Self::FullScreen => "fullScreen",
            Self::DelaySnip => "delaySnip",
            Self::RepeatLast => "repeatLast",
            Self::QuickOcr => "quickOcr",
            Self::ToggleClickThrough => "toggleClickThrough",
            Self::RestoreClickThrough => "restoreClickThrough",
            Self::ToggleShelf => "toggleShelf",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Snip => "区域截图",
            Self::Paste => "剪贴板贴图",
            Self::TogglePins => "贴图显隐",
            Self::FullScreen => "全屏截图",
            Self::DelaySnip => "延时截图",
            Self::RepeatLast => "重截上次",
            Self::QuickOcr => "快捷识字",
            Self::ToggleClickThrough => "切换鼠标穿透",
            Self::RestoreClickThrough => "解除全部穿透",
            Self::ToggleShelf => "顶部暂存架",
        }
    }

    /// Snipaste-aligned default trigger (F1 snip, F3 paste, Shift+F3 toggle pins).
    pub const fn default_hotkey(self) -> &'static str {
        match self {
            Self::Snip => "f1",
            Self::Paste => "f3",
            Self::TogglePins => "shift+f3",
            Self::FullScreen => "printscreen",
            Self::DelaySnip => "shift+f1",
            Self::RepeatLast => "ctrl+alt+a",
            Self::QuickOcr => "ctrl+alt+o",
            Self::ToggleClickThrough => "alt+p",
            Self::RestoreClickThrough => "alt+shift+p",
            Self::ToggleShelf => "alt+q",
        }
    }

    /// Optional secondary alias so existing MSnip muscle memory keeps working
    /// while the primary (customizable) hotkey defaults to Snipaste's F1/F3.
    pub const fn alias_hotkey(self) -> Option<&'static str> {
        match self {
            Self::Snip => Some("alt+a"),
            Self::TogglePins => Some("alt+t"),
            _ => None,
        }
    }

    pub fn from_key_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.key_id() == id)
    }

    pub fn default_map() -> HashMap<String, String> {
        Self::ALL
            .into_iter()
            .map(|a| (a.key_id().to_owned(), a.default_hotkey().to_owned()))
            .collect()
    }
}

/// Normalizes a keystroke string (`"Ctrl+Shift+F3"`, `"mod+a"`, `"shift+f3"`,
/// `"print"`, `"esc"`) into canonical lowercase NSH/QKeySequence-compatible text:
/// modifiers in `ctrl`, `alt`, `shift`, `super` order followed by the key token.
pub fn normalize_hotkey(raw: &str) -> Option<String> {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty() || lower.contains(char::is_whitespace) {
        return None;
    }

    // The `+` key itself is written `plus` or `++`.
    let (mods_part, key_raw) = if lower == "+" {
        ("", "=")
    } else if let Some(rest) = lower.strip_suffix("++") {
        (rest.strip_suffix('+').unwrap_or(rest), "=")
    } else {
        let mut parts: Vec<&str> = lower.split('+').collect();
        let key = parts.pop().filter(|k| !k.is_empty())?;
        let mods = parts.join("+");
        let key_norm = normalize_key_token(key)?;
        return finish_normalize(&mods, &key_norm);
    };

    let key_norm = normalize_key_token(key_raw)?;
    finish_normalize(mods_part, &key_norm)
}

fn finish_normalize(mods_part: &str, key_norm: &str) -> Option<String> {
    let (mut ctrl, mut alt, mut shift, mut sup) = (false, false, false, false);
    if !mods_part.is_empty() {
        for token in mods_part.split('+') {
            match token.trim() {
                "ctrl" | "control" | "mod" | "cmdorctrl" | "commandorcontrol" => {
                    if ctrl {
                        return None;
                    }
                    ctrl = true;
                }
                "alt" | "option" | "opt" => {
                    if alt {
                        return None;
                    }
                    alt = true;
                }
                "shift" => {
                    if shift {
                        return None;
                    }
                    shift = true;
                }
                "super" | "meta" | "cmd" | "command" | "win" => {
                    if sup {
                        return None;
                    }
                    sup = true;
                }
                _ => return None,
            }
        }
    }
    let mut out = String::new();
    for (on, name) in [
        (ctrl, "ctrl"),
        (alt, "alt"),
        (shift, "shift"),
        (sup, "super"),
    ] {
        if on {
            out.push_str(name);
            out.push('+');
        }
    }
    out.push_str(key_norm);
    Some(out)
}

fn normalize_key_token(key: &str) -> Option<String> {
    if key.is_empty() {
        return None;
    }
    let named = match key {
        "esc" | "escape" => Some("escape"),
        "return" | "enter" => Some("enter"),
        "space" => Some("space"),
        "tab" => Some("tab"),
        "backspace" => Some("backspace"),
        "delete" | "del" => Some("delete"),
        "insert" | "ins" => Some("insert"),
        "up" | "arrowup" => Some("up"),
        "down" | "arrowdown" => Some("down"),
        "left" | "arrowleft" => Some("left"),
        "right" | "arrowright" => Some("right"),
        "home" => Some("home"),
        "end" => Some("end"),
        "pageup" | "pgup" => Some("pageup"),
        "pagedown" | "pgdown" | "pgdn" => Some("pagedown"),
        "printscreen" | "print" | "prtsc" => Some("printscreen"),
        "plus" => Some("="),
        "minus" => Some("-"),
        _ => None,
    };
    if let Some(n) = named {
        return Some(n.to_owned());
    }
    if let Some(num) = key.strip_prefix('f') {
        if !num.starts_with('0') && let Ok(n) = num.parse::<u8>() && (1..=24).contains(&n) {
            return Some(format!("f{n}"));
        }
        return None;
    }
    let mut chars = key.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        return None;
    };
    if c.is_ascii_alphanumeric() {
        return Some(c.to_ascii_lowercase().to_string());
    }
    if matches!(
        c,
        ',' | '.' | '-' | '=' | '/' | ';' | '\'' | '[' | ']' | '`' | '\\'
    ) {
        return Some(c.to_string());
    }
    // Shifted US characters (`!`, `<`, `>`) resolve to their base key position.
    let base = match c {
        '!' => '1',
        '@' => '2',
        '#' => '3',
        '$' => '4',
        '%' => '5',
        '^' => '6',
        '&' => '7',
        '*' => '8',
        '(' => '9',
        ')' => '0',
        '_' => '-',
        '{' => '[',
        '}' => ']',
        ':' => ';',
        '"' => '\'',
        '<' => ',',
        '>' => '.',
        '?' => '/',
        '~' => '`',
        '|' => '\\',
        '+' => '=',
        _ => return None,
    };
    Some(base.to_string())
}

/// Pretty display label such as `"Shift+F3"` or `"Ctrl+F1"` on Linux.
pub fn hotkey_label(raw: &str) -> String {
    let Some(norm) = normalize_hotkey(raw) else {
        return raw.to_owned();
    };
    let mut parts: Vec<&str> = norm.split('+').collect();
    let key = parts.pop().unwrap_or("");
    let mut out = String::new();
    for m in parts {
        out.push_str(match m {
            "ctrl" => "Ctrl+",
            "alt" => "Alt+",
            "shift" => "Shift+",
            "super" => "Super+",
            _ => "",
        });
    }
    let key_label = match key {
        "space" => "Space".to_owned(),
        "enter" => "Enter".to_owned(),
        "escape" => "Esc".to_owned(),
        "tab" => "Tab".to_owned(),
        "backspace" => "Backspace".to_owned(),
        "delete" => "Del".to_owned(),
        "insert" => "Ins".to_owned(),
        "printscreen" => "PrtSc".to_owned(),
        "up" => "↑".to_owned(),
        "down" => "↓".to_owned(),
        "left" => "←".to_owned(),
        "right" => "→".to_owned(),
        k if k.starts_with('f') && k[1..].parse::<u8>().is_ok() => k.to_ascii_uppercase(),
        k if k.chars().count() == 1 => k.to_ascii_uppercase(),
        other => other.to_owned(),
    };
    out.push_str(&key_label);
    out
}

// Qt::KeyboardModifier values (qnamespace.h).
const QT_SHIFT: i32 = 0x0200_0000;
const QT_CONTROL: i32 = 0x0400_0000;
const QT_ALT: i32 = 0x0800_0000;
const QT_META: i32 = 0x1000_0000;

/// Converts canonical/normalizable hotkey text into a Qt `QKeySequence` int
/// (`QKeySequence` combines `Qt::KeyboardModifier` flags with `Qt::Key`).
pub fn hotkey_to_qt_key(raw: &str) -> Option<i32> {
    let norm = normalize_hotkey(raw)?;
    let (mods_part, key_part) = match norm.rsplit_once('+') {
        Some((m, k)) => (m, k),
        None => ("", norm.as_str()),
    };
    let mut key_code = match key_part {
        "escape" => 0x0100_0000,
        "tab" => 0x0100_0001,
        "backspace" => 0x0100_0003,
        "enter" => 0x0100_0004,
        "insert" => 0x0100_0006,
        "delete" => 0x0100_0007,
        "printscreen" => 0x0100_0009,
        "home" => 0x0100_0010,
        "end" => 0x0100_0011,
        "left" => 0x0100_0012,
        "up" => 0x0100_0013,
        "right" => 0x0100_0014,
        "down" => 0x0100_0015,
        "pageup" => 0x0100_0016,
        "pagedown" => 0x0100_0017,
        "space" => 0x20,
        kp => {
            if let Some(fnum) = kp.strip_prefix('f').and_then(|n| n.parse::<i32>().ok())
                && (1..=24).contains(&fnum)
            {
                0x0100_0030 + (fnum - 1)
            } else {
                let ch = kp.chars().next()?;
                if ch.is_ascii_alphabetic() {
                    ch.to_ascii_uppercase() as i32
                } else {
                    ch as i32
                }
            }
        }
    };

    if !mods_part.is_empty() {
        for m in mods_part.split('+') {
            key_code |= match m {
                "ctrl" => QT_CONTROL,
                "alt" => QT_ALT,
                "shift" => QT_SHIFT,
                "super" => QT_META,
                _ => 0,
            };
        }
    }
    Some(key_code)
}

/// Converts a list of Qt key integers (e.g. from `KGlobalAccel.shortcut`)
/// back into a canonical hotkey string.
pub fn qt_keys_to_hotkey(keys: &[i32]) -> Option<String> {
    let &key = keys.iter().find(|&&k| k != 0)?;
    let ctrl = key & QT_CONTROL != 0;
    let alt = key & QT_ALT != 0;
    let shift = key & QT_SHIFT != 0;
    let sup = key & QT_META != 0;
    let base = key & !(QT_SHIFT | QT_CONTROL | QT_ALT | QT_META);

    let base_str = match base {
        0x0100_0000 => "escape".to_owned(),
        0x0100_0001 => "tab".to_owned(),
        0x0100_0003 => "backspace".to_owned(),
        0x0100_0004 | 0x0100_0005 => "enter".to_owned(),
        0x0100_0006 => "insert".to_owned(),
        0x0100_0007 => "delete".to_owned(),
        0x0100_0009 => "printscreen".to_owned(),
        0x0100_0010 => "home".to_owned(),
        0x0100_0011 => "end".to_owned(),
        0x0100_0012 => "left".to_owned(),
        0x0100_0013 => "up".to_owned(),
        0x0100_0014 => "right".to_owned(),
        0x0100_0015 => "down".to_owned(),
        0x0100_0016 => "pageup".to_owned(),
        0x0100_0017 => "pagedown".to_owned(),
        0x20 => "space".to_owned(),
        b if (0x0100_0030..=0x0100_0047).contains(&b) => {
            format!("f{}", b - 0x0100_0030 + 1)
        }
        b if (0x41..=0x5A).contains(&b) => ((b as u8) as char).to_ascii_lowercase().to_string(),
        b if (0x30..=0x39).contains(&b) => (b as u8 as char).to_string(),
        b if b > 0 && b < 128 => (b as u8 as char).to_string(),
        _ => return None,
    };
    let mut s = String::new();
    if ctrl {
        s.push_str("ctrl+");
    }
    if alt {
        s.push_str("alt+");
    }
    if shift {
        s.push_str("shift+");
    }
    if sup {
        s.push_str("super+");
    }
    s.push_str(&base_str);
    normalize_hotkey(&s)
}

/// Maps a Linux XKB hardware keycode (evdev + 8, as delivered by GDK4's
/// `connect_key_pressed` `keycode`) to its US physical unshifted character.
/// Returns `None` for non-character keys (arrows/modifiers/F-keys handled via keyval).
pub fn physical_char_from_keycode(keycode: u32) -> Option<char> {
    // Linux input-event-codes.h numbers, each offset by +8 for XKB keycodes.
    let evdev = keycode.checked_sub(8)?;
    let ch = match evdev {
        2..=10 => (b'1' + (evdev - 2) as u8) as char,
        11 => '0',
        12 => '-',
        13 => '=',
        16..=25 => b"qwertyuiop"[(evdev - 16) as usize] as char,
        26 => '[',
        27 => ']',
        30..=38 => b"asdfghjkl"[(evdev - 30) as usize] as char,
        39 => ';',
        40 => '\'',
        41 => '`',
        43 => '\\',
        44..=50 => b"zxcvbnm"[(evdev - 44) as usize] as char,
        51 => ',',
        52 => '.',
        53 => '/',
        57 => ' ',
        _ => return None,
    };
    Some(ch)
}

/// Physical character key string for canvas/snip single-key dispatch. Falls back
/// to `logical` (the GDK keyval's unicode char) when the hardware keycode is unknown.
pub fn physical_key_token(keycode: u32, logical: Option<char>) -> Option<String> {
    if let Some(ch) = physical_char_from_keycode(keycode) {
        return Some(if ch == ' ' { "space".into() } else { ch.to_string() });
    }
    let ch = logical?;
    if ch.is_control() {
        return None;
    }
    if ch.is_ascii_alphabetic() || ch.is_ascii_digit() || ",.-=[]\\;/'` ".contains(ch) {
        let lower = ch.to_ascii_lowercase();
        return Some(if lower == ' ' { "space".into() } else { lower.to_string() });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotkey_normalization_and_labels() {
        assert_eq!(normalize_hotkey("Ctrl+Shift+F3"), Some("ctrl+shift+f3".into()));
        assert_eq!(normalize_hotkey("F1"), Some("f1".into()));
        assert_eq!(normalize_hotkey("Mod+A"), Some("ctrl+a".into()));
        assert_eq!(normalize_hotkey("Cmd+K"), Some("super+k".into()));
        assert_eq!(normalize_hotkey("Print"), Some("printscreen".into()));
        assert_eq!(normalize_hotkey("Ctrl++"), Some("ctrl+=".into()));
        assert_eq!(normalize_hotkey("Escape"), Some("escape".into()));
        assert_eq!(normalize_hotkey(""), None);
        assert_eq!(normalize_hotkey("Ctrl+"), None);
        assert_eq!(normalize_hotkey("ctrl+ctrl+a"), None);
        assert_eq!(hotkey_label("shift+f3"), "Shift+F3");
        assert_eq!(hotkey_label("ctrl+alt+a"), "Ctrl+Alt+A");
        assert_eq!(hotkey_label("f1"), "F1");
    }

    #[test]
    fn qt_key_roundtrip() {
        for s in [
            "f1",
            "f3",
            "shift+f3",
            "ctrl+f1",
            "alt+f1",
            "ctrl+alt+a",
            "ctrl+f3",
            "alt+p",
            "alt+shift+p",
            "alt+q",
            "printscreen",
            "space",
            ",",
        ] {
            let qt = hotkey_to_qt_key(s).unwrap();
            assert_eq!(qt_keys_to_hotkey(&[qt]).as_deref(), Some(s), "roundtrip {s}");
        }
        assert_eq!(hotkey_to_qt_key("f1"), Some(0x0100_0030));
        assert_eq!(hotkey_to_qt_key("shift+f3"), Some(0x0200_0000 | 0x0100_0032));
        assert_eq!(
            hotkey_to_qt_key("ctrl+alt+a"),
            Some(0x0400_0000 | 0x0800_0000 | 0x41)
        );
        assert_eq!(hotkey_to_qt_key("printscreen"), Some(0x0100_0009));
    }

    #[test]
    fn physical_keycode_matches_us_positions() {
        // QWERTY physical positions regardless of logical layout character.
        assert_eq!(physical_char_from_keycode(25), Some('w')); // evdev 17 + 8
        assert_eq!(physical_char_from_keycode(38), Some('a')); // evdev 30 + 8
        assert_eq!(physical_char_from_keycode(39), Some('s')); // evdev 31 + 8
        assert_eq!(physical_char_from_keycode(40), Some('d')); // evdev 32 + 8
        assert_eq!(physical_char_from_keycode(54), Some('c')); // evdev 46 + 8
        assert_eq!(physical_char_from_keycode(59), Some(','));
        assert_eq!(physical_char_from_keycode(60), Some('.'));
        assert_eq!(physical_key_token(59, Some('，')), Some(",".into()));
        assert_eq!(physical_key_token(25, Some('ц')), Some("w".into()));
    }

    #[test]
    fn default_hotkeys_cover_required_actions() {
        assert_eq!(GlobalHotkeyAction::Snip.default_hotkey(), "f1");
        assert_eq!(GlobalHotkeyAction::Paste.default_hotkey(), "f3");
        assert_eq!(GlobalHotkeyAction::TogglePins.default_hotkey(), "shift+f3");
        let map = GlobalHotkeyAction::default_map();
        for a in GlobalHotkeyAction::ALL {
            assert!(map.contains_key(a.key_id()));
        }
    }
}

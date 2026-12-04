//! Key names used in the config file.
//!
//! Every key the SDK can read is identified by a USB HID usage code. To swallow
//! the key's normal keystroke we also need its evdev (Linux) code, so the table
//! below pairs the two. Names are case-insensitive and ignore `_`, `-` and a
//! leading `KEY`, so `ScrollLock`, `scroll_lock` and `KEY_SCROLLLOCK` all match.
//!
//! Keys not in the table can be given as a raw HID code (`"0x68"`), but those
//! can't be swallowed (set `swallow = false` on the binding).

use evdev::KeyCode;
use std::str::FromStr;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyDef {
    /// USB HID usage code, as used by the Wooting Analog SDK.
    pub hid: u16,
    /// Matching evdev key, when known.
    pub evdev: Option<KeyCode>,
}

use KeyCode as K;

const LETTERS: [KeyCode; 26] = [
    K::KEY_A, K::KEY_B, K::KEY_C, K::KEY_D, K::KEY_E, K::KEY_F, K::KEY_G, K::KEY_H, K::KEY_I,
    K::KEY_J, K::KEY_K, K::KEY_L, K::KEY_M, K::KEY_N, K::KEY_O, K::KEY_P, K::KEY_Q, K::KEY_R,
    K::KEY_S, K::KEY_T, K::KEY_U, K::KEY_V, K::KEY_W, K::KEY_X, K::KEY_Y, K::KEY_Z,
];

/// "1".."9" then "0", matching HID order 0x1E..=0x27.
const DIGITS: [KeyCode; 10] = [
    K::KEY_1, K::KEY_2, K::KEY_3, K::KEY_4, K::KEY_5, K::KEY_6, K::KEY_7, K::KEY_8, K::KEY_9,
    K::KEY_0,
];

const FKEYS: [KeyCode; 12] = [
    K::KEY_F1, K::KEY_F2, K::KEY_F3, K::KEY_F4, K::KEY_F5, K::KEY_F6, K::KEY_F7, K::KEY_F8,
    K::KEY_F9, K::KEY_F10, K::KEY_F11, K::KEY_F12,
];

/// (normalised name, HID code, evdev key)
const NAMED: &[(&str, u16, KeyCode)] = &[
    ("enter", 0x28, K::KEY_ENTER),
    ("return", 0x28, K::KEY_ENTER),
    ("escape", 0x29, K::KEY_ESC),
    ("esc", 0x29, K::KEY_ESC),
    ("backspace", 0x2A, K::KEY_BACKSPACE),
    ("tab", 0x2B, K::KEY_TAB),
    ("space", 0x2C, K::KEY_SPACE),
    ("minus", 0x2D, K::KEY_MINUS),
    ("equal", 0x2E, K::KEY_EQUAL),
    ("leftbrace", 0x2F, K::KEY_LEFTBRACE),
    ("rightbrace", 0x30, K::KEY_RIGHTBRACE),
    ("backslash", 0x31, K::KEY_BACKSLASH),
    ("semicolon", 0x33, K::KEY_SEMICOLON),
    ("apostrophe", 0x34, K::KEY_APOSTROPHE),
    ("grave", 0x35, K::KEY_GRAVE),
    ("comma", 0x36, K::KEY_COMMA),
    ("dot", 0x37, K::KEY_DOT),
    ("slash", 0x38, K::KEY_SLASH),
    ("capslock", 0x39, K::KEY_CAPSLOCK),
    ("printscreen", 0x46, K::KEY_SYSRQ),
    ("scrolllock", 0x47, K::KEY_SCROLLLOCK),
    ("pause", 0x48, K::KEY_PAUSE),
    ("insert", 0x49, K::KEY_INSERT),
    ("home", 0x4A, K::KEY_HOME),
    ("pageup", 0x4B, K::KEY_PAGEUP),
    ("delete", 0x4C, K::KEY_DELETE),
    ("end", 0x4D, K::KEY_END),
    ("pagedown", 0x4E, K::KEY_PAGEDOWN),
    ("right", 0x4F, K::KEY_RIGHT),
    ("left", 0x50, K::KEY_LEFT),
    ("down", 0x51, K::KEY_DOWN),
    ("up", 0x52, K::KEY_UP),
    ("leftctrl", 0xE0, K::KEY_LEFTCTRL),
    ("leftshift", 0xE1, K::KEY_LEFTSHIFT),
    ("leftalt", 0xE2, K::KEY_LEFTALT),
    ("leftmeta", 0xE3, K::KEY_LEFTMETA),
    ("rightctrl", 0xE4, K::KEY_RIGHTCTRL),
    ("rightshift", 0xE5, K::KEY_RIGHTSHIFT),
    ("rightalt", 0xE6, K::KEY_RIGHTALT),
    ("rightmeta", 0xE7, K::KEY_RIGHTMETA),
];

/// Mouse buttons: usable as an *output* only.
const MOUSE_BUTTONS: &[(&str, KeyCode)] = &[
    ("mouseleft", K::BTN_LEFT),
    ("mouseright", K::BTN_RIGHT),
    ("mousemiddle", K::BTN_MIDDLE),
    ("mouse4", K::BTN_SIDE),
    ("mouse5", K::BTN_EXTRA),
];

fn normalise(name: &str) -> String {
    let s: String = name
        .chars()
        .filter(|c| !matches!(c, '_' | '-' | ' '))
        .collect::<String>()
        .to_lowercase();
    match s.strip_prefix("key") {
        Some(rest) if !rest.is_empty() => rest.to_string(),
        _ => s,
    }
}

/// Look up an *input* key by name (or raw `0x..` HID code).
pub fn lookup(name: &str) -> Option<KeyDef> {
    let n = normalise(name);

    if let Some(hex) = n.strip_prefix("0x") {
        let hid = u16::from_str_radix(hex, 16).ok()?;
        return Some(KeyDef { hid, evdev: None });
    }

    let bytes = n.as_bytes();
    if bytes.len() == 1 {
        let c = bytes[0];
        if c.is_ascii_lowercase() {
            let i = (c - b'a') as usize;
            return Some(KeyDef { hid: 0x04 + i as u16, evdev: Some(LETTERS[i]) });
        }
        if c.is_ascii_digit() {
            // "1".."9" -> 0..8, "0" -> 9
            let i = if c == b'0' { 9 } else { (c - b'1') as usize };
            return Some(KeyDef { hid: 0x1E + i as u16, evdev: Some(DIGITS[i]) });
        }
    }
    if let Some(num) = n.strip_prefix('f').and_then(|r| r.parse::<usize>().ok()) {
        if (1..=12).contains(&num) {
            return Some(KeyDef { hid: 0x3A + (num as u16 - 1), evdev: Some(FKEYS[num - 1]) });
        }
    }
    NAMED
        .iter()
        .find(|(nm, _, _)| *nm == n)
        .map(|&(_, hid, ev)| KeyDef { hid, evdev: Some(ev) })
}

/// Look up an *output* key: anything `lookup` knows, mouse buttons, or a raw
/// evdev name such as `KEY_VOLUMEUP` / `BTN_LEFT`.
pub fn parse_output(name: &str) -> Option<KeyCode> {
    let n = normalise(name);
    if let Some(&(_, code)) = MOUSE_BUTTONS.iter().find(|(nm, _)| *nm == n) {
        return Some(code);
    }
    if let Some(KeyDef { evdev: Some(code), .. }) = lookup(name) {
        return Some(code);
    }
    KeyCode::from_str(&name.trim().to_uppercase()).ok()
}

/// True for codes that belong on the virtual *mouse* (BTN_LEFT..BTN_TASK).
pub fn is_mouse_button(code: KeyCode) -> bool {
    (0x110..=0x117).contains(&code.code())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_and_digits() {
        assert_eq!(lookup("I"), Some(KeyDef { hid: 0x0C, evdev: Some(K::KEY_I) }));
        assert_eq!(lookup("l").unwrap().hid, 0x0F);
        assert_eq!(lookup("1").unwrap().hid, 0x1E);
        assert_eq!(lookup("0").unwrap().hid, 0x27);
        assert_eq!(lookup("0").unwrap().evdev, Some(K::KEY_0));
    }

    #[test]
    fn names_and_aliases() {
        for n in ["ScrollLock", "scroll_lock", "KEY_SCROLLLOCK", "scroll-lock"] {
            assert_eq!(lookup(n).unwrap().hid, 0x47, "{n}");
        }
        assert_eq!(lookup("F5").unwrap().hid, 0x3E);
        assert_eq!(lookup("F12").unwrap().evdev, Some(K::KEY_F12));
        assert_eq!(lookup("Up").unwrap().evdev, Some(K::KEY_UP));
        assert!(lookup("F13").is_none());
        assert!(lookup("nonsense").is_none());
    }

    #[test]
    fn raw_hid_has_no_evdev() {
        assert_eq!(lookup("0x68"), Some(KeyDef { hid: 0x68, evdev: None }));
    }

    #[test]
    fn output_names() {
        assert_eq!(parse_output("MouseLeft"), Some(K::BTN_LEFT));
        assert_eq!(parse_output("LeftShift"), Some(K::KEY_LEFTSHIFT));
        assert_eq!(parse_output("KEY_VOLUMEUP"), Some(K::KEY_VOLUMEUP));
        assert_eq!(parse_output("BTN_RIGHT"), Some(K::BTN_RIGHT));
        assert!(parse_output("whatever").is_none());
        assert!(is_mouse_button(K::BTN_LEFT));
        assert!(!is_mouse_button(K::KEY_A));
    }
}

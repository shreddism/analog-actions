//! Config file loading and turning `[[binding]]` tables into live actions.

use crate::actions::{Action, Params, REGISTRY};
use crate::keys;
use evdev::KeyCode;
use serde::Deserialize;

#[derive(Deserialize, Default)]
pub struct Config {
    #[serde(default)]
    pub settings: Settings,
    #[serde(default, rename = "binding")]
    pub bindings: Vec<RawBinding>,
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// How often to poll the keyboard, in milliseconds.
    pub poll_interval_ms: u64,
    /// Key that turns the whole thing on/off. Empty string = no toggle key.
    pub toggle_key: String,
    /// evdev device to grab, e.g. "/dev/input/event5". Omit to auto-detect.
    pub keyboard: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { poll_interval_ms: 1, toggle_key: "ScrollLock".into(), keyboard: None }
    }
}

#[derive(Deserialize)]
pub struct RawBinding {
    pub key: String,
    pub action: String,
    /// Hide the key's normal keystroke from the system (default true).
    #[serde(default = "yes")]
    pub swallow: bool,
    /// Everything else is passed to the action.
    #[serde(flatten)]
    pub params: toml::Table,
}

fn yes() -> bool {
    true
}

/// A ready-to-run binding.
pub struct Binding {
    pub name: String,
    pub hid: u16,
    pub action: Box<dyn Action>,
    pub prev: f32,
    /// evdev key to hide from the system, if `swallow` is on.
    pub swallow: Option<KeyCode>,
}

pub fn load(path: &std::path::Path) -> Result<Config, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
}

pub fn build_bindings(cfg: Config) -> Result<Vec<Binding>, String> {
    let mut out = Vec::new();
    for (i, raw) in cfg.bindings.into_iter().enumerate() {
        let ctx = |msg: String| format!("binding #{} (key = \"{}\", action = \"{}\"): {msg}", i + 1, raw.key, raw.action);

        let key = keys::lookup(&raw.key).ok_or_else(|| ctx("unknown key name".into()))?;
        let builder = REGISTRY
            .iter()
            .find(|(name, _)| *name == raw.action)
            .map(|(_, b)| *b)
            .ok_or_else(|| {
                let names: Vec<&str> = REGISTRY.iter().map(|(n, _)| *n).collect();
                ctx(format!("unknown action (available: {})", names.join(", ")))
            })?;

        let swallow = if raw.swallow {
            Some(key.evdev.ok_or_else(|| {
                ctx("raw HID codes can't be swallowed; add `swallow = false`".into())
            })?)
        } else {
            None
        };

        let mut params = Params::new(raw.params, key.evdev);
        let action = builder(&mut params).map_err(&ctx)?;
        params.finish().map_err(&ctx)?;

        out.push(Binding { name: raw.key, hid: key.hid, action, prev: 0.0, swallow });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &str) -> Result<Vec<Binding>, String> {
        build_bindings(toml::from_str::<Config>(s).map_err(|e| e.to_string())?)
    }

    #[test]
    fn bundled_example_config_is_valid() {
        let cfg: Config = toml::from_str(include_str!("../config.toml")).unwrap();
        let n = cfg.bindings.len();
        assert!(n >= 4);
        assert_eq!(build_bindings(cfg).unwrap().len(), n);
    }

    #[test]
    fn errors_name_the_binding() {
        let e = parse("[[binding]]\nkey = \"I\"\naction = \"nope\"").err().unwrap();
        assert!(e.contains("binding #1") && e.contains("unknown action") && e.contains("mouse_move"), "{e}");
        let e = parse("[[binding]]\nkey = \"???\"\naction = \"debug\"").err().unwrap();
        assert!(e.contains("unknown key name"), "{e}");
        let e = parse("[[binding]]\nkey = \"I\"\naction = \"mouse_move\"\nspede = 3").err().unwrap();
        assert!(e.contains("unknown parameter `spede`"), "{e}");
    }

    #[test]
    fn raw_hid_requires_swallow_false() {
        assert!(parse("[[binding]]\nkey = \"0x68\"\naction = \"debug\"").is_err());
        assert!(parse("[[binding]]\nkey = \"0x68\"\naction = \"debug\"\nswallow = false").is_ok());
    }

    #[test]
    fn swallow_is_reported_per_binding() {
        let b = parse("[[binding]]\nkey = \"I\"\naction = \"debug\"\nswallow = false\n[[binding]]\nkey = \"J\"\naction = \"debug\"").unwrap();
        assert_eq!(b[0].swallow, None);
        assert_eq!(b[1].swallow, Some(KeyCode::KEY_J));
    }

    #[test]
    fn typos_in_settings_are_rejected() {
        assert!(toml::from_str::<Config>("[settings]\npoll_interval = 3").is_err());
    }
}

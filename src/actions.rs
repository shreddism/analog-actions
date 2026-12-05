//! Actions: what a bound key *does* with its analog pressure.
//!
//! # Adding a new action
//!
//! 1. Write it. Either a plain function (stateless):
//!
//!    ```ignore
//!    fn my_action(key: &KeyState, out: &mut Output) {
//!        if key.pressure > 0.8 { out.key(KeyCode::KEY_SPACE, true); }
//!        else { out.key(KeyCode::KEY_SPACE, false); }
//!    }
//!    ```
//!
//!    or a struct implementing [`Action`] when you need state or parameters
//!    (see `MouseMove` / `KeyAction` below for templates).
//!
//! 2. Register it by adding ONE line to [`REGISTRY`]:
//!
//!    ```ignore
//!    ("my_action", |_| Ok(Box::new(FnAction(my_action)))),       // plain function
//!    ("my_other",  MyOther::build),                              // struct
//!    ```
//!
//! 3. Use it in config.toml:
//!
//!    ```toml
//!    [[binding]]
//!    key = "H"
//!    action = "my_action"
//!    ```
//!
//! Any extra keys in the binding table are handed to the action's `build`
//! through [`Params`]. Unknown or mistyped parameters are rejected at startup.

use crate::keys;
use crate::output::Output;
use evdev::KeyCode;
use toml::Value;

/// Snapshot of one bound key for one tick.
pub struct KeyState {
    /// Current pressure, 0.0 (up) ..= 1.0 (fully down).
    pub pressure: f32,
    /// Pressure on the previous tick.
    pub prev: f32,
    /// Seconds since the previous tick.
    pub dt: f32,
    /// HID usage code of the key (handy for debugging).
    pub hid: u16,
}

/// Something that reacts to a key's pressure every tick.
pub trait Action {
    fn update(&mut self, key: &KeyState, out: &mut Output);
}

/// Adapter so a plain function can be used as an action.
pub struct FnAction(pub fn(&KeyState, &mut Output));

impl Action for FnAction {
    fn update(&mut self, key: &KeyState, out: &mut Output) {
        (self.0)(key, out)
    }
}

pub type Builder = fn(&mut Params) -> Result<Box<dyn Action>, String>;

/// Every action the config file can name.
pub const REGISTRY: &[(&str, Builder)] = &[
    ("mouse_move", MouseMove::build),
    ("scroll", Scroll::build),
    ("key", KeyAction::build),
    ("debug", |_| Ok(Box::new(FnAction(debug_print)))),
    // ("my_action", |_| Ok(Box::new(FnAction(my_action)))),
];

// ------------------------------------------------------------------ parameters

/// The extra fields of a `[[binding]]` table. Each `take`-style getter removes
/// what it reads, so [`Params::finish`] can reject leftovers (typos).
pub struct Params {
    table: toml::Table,
    /// evdev key of the bound input key, if it has one.
    pub input: Option<KeyCode>,
}

impl Params {
    pub fn new(table: toml::Table, input: Option<KeyCode>) -> Self {
        Params { table, input }
    }

    pub fn f32(&mut self, name: &str, default: f32) -> Result<f32, String> {
        match self.table.remove(name) {
            None => Ok(default),
            Some(Value::Float(f)) => Ok(f as f32),
            Some(Value::Integer(i)) => Ok(i as f32),
            Some(other) => Err(format!("`{name}` must be a number, not {}", other.type_str())),
        }
    }

    pub fn bool(&mut self, name: &str, default: bool) -> Result<bool, String> {
        match self.table.remove(name) {
            None => Ok(default),
            Some(Value::Boolean(b)) => Ok(b),
            Some(other) => Err(format!("`{name}` must be true or false, not {}", other.type_str())),
        }
    }

    pub fn string(&mut self, name: &str) -> Result<Option<String>, String> {
        match self.table.remove(name) {
            None => Ok(None),
            Some(Value::String(s)) => Ok(Some(s)),
            Some(other) => Err(format!("`{name}` must be a string, not {}", other.type_str())),
        }
    }

    /// Fails if any parameter was never read.
    pub fn finish(self) -> Result<(), String> {
        match self.table.keys().next() {
            Some(k) => Err(format!("unknown parameter `{k}`")),
            None => Ok(()),
        }
    }
}

// --------------------------------------------------------------------- helpers

/// Map pressure to 0..=1 "effort": ignore the deadzone, rescale the rest and
/// apply a response curve (gamma 1 = linear, 2 = gentle start).
fn effort(pressure: f32, deadzone: f32, gamma: f32) -> f32 {
    if pressure <= deadzone {
        return 0.0;
    }
    ((pressure - deadzone) / (1.0 - deadzone)).clamp(0.0, 1.0).powf(gamma)
}

fn check_range(name: &str, v: f32, lo: f32, hi: f32) -> Result<f32, String> {
    if (lo..=hi).contains(&v) { Ok(v) } else { Err(format!("`{name}` must be between {lo} and {hi}, got {v}")) }
}

// ------------------------------------------------------------------ mouse_move

/// Move the pointer in a direction, faster the harder the key is pressed.
///
/// ```toml
/// action = "mouse_move"
/// dx = 0.0         # direction (screen coordinates: +x right, +y down)
/// dy = -1.0
/// speed = 2000     # pixels/second at full press
/// deadzone = 0.04
/// gamma = 2.0
/// ```
struct MouseMove {
    dx: f32,
    dy: f32,
    speed: f32,
    deadzone: f32,
    gamma: f32,
}

impl MouseMove {
    fn build(p: &mut Params) -> Result<Box<dyn Action>, String> {
        Ok(Box::new(MouseMove {
            dx: p.f32("dx", 0.0)?,
            dy: p.f32("dy", 0.0)?,
            speed: p.f32("speed", 2000.0)?,
            deadzone: check_range("deadzone", p.f32("deadzone", 0.04)?, 0.0, 0.99)?,
            gamma: p.f32("gamma", 2.0)?,
        }))
    }
}

impl Action for MouseMove {
    fn update(&mut self, key: &KeyState, out: &mut Output) {
        let v = self.speed * effort(key.pressure, self.deadzone, self.gamma) * key.dt;
        if v != 0.0 {
            out.mouse_move(self.dx * v, self.dy * v);
        }
    }
}

// ---------------------------------------------------------------------- scroll

/// Scroll the wheel, faster the harder the key is pressed.
///
/// ```toml
/// action = "scroll"
/// direction = 1.0  # +1 = up, -1 = down
/// speed = 15       # notches/second at full press
/// deadzone = 0.04
/// gamma = 2.0
/// ```
struct Scroll {
    direction: f32,
    speed: f32,
    deadzone: f32,
    gamma: f32,
}

impl Scroll {
    fn build(p: &mut Params) -> Result<Box<dyn Action>, String> {
        Ok(Box::new(Scroll {
            direction: p.f32("direction", 1.0)?,
            speed: p.f32("speed", 15.0)?,
            deadzone: check_range("deadzone", p.f32("deadzone", 0.04)?, 0.0, 0.99)?,
            gamma: p.f32("gamma", 2.0)?,
        }))
    }
}

impl Action for Scroll {
    fn update(&mut self, key: &KeyState, out: &mut Output) {
        let v = self.speed * effort(key.pressure, self.deadzone, self.gamma) * key.dt;
        if v != 0.0 {
            out.scroll(self.direction * v);
        }
    }
}

// ------------------------------------------------------------------------ key

/// A digital key with custom actuation: choose where it presses and releases,
/// and optionally enable rapid trigger.
///
/// ```toml
/// action = "key"
/// output = "Space"        # key/button to send (default: the bound key itself)
/// actuation = 0.5         # pressure at which it presses
/// release = 0.4           # pressure at which it releases (default: actuation - 0.1)
/// rapid_trigger = true    # release as soon as you let up by `sensitivity`,
/// sensitivity = 0.08      # re-press as soon as you push down by `sensitivity`
/// ```
///
/// `output` accepts the names in keys.rs (`A`, `LeftShift`, `MouseLeft`, ...)
/// or any evdev name (`KEY_VOLUMEUP`).
struct KeyAction {
    output: KeyCode,
    actuation: f32,
    release: f32,
    rapid: bool,
    downsensitivity: f32,
    upsensitivity: f32,
    rt_lowerdeadzone: f32,
    rt_upperdeadzone: f32,
    speed: bool,
    speed_threshold: f32,
    speed_actuation: f32,
    speed_release: f32,
    speed_downsensitivity: f32,
    speed_upsensitivity: f32,
    down: bool,
    /// After a rapid-trigger release, the key stays "live" until it returns to `release`.
    rt_live: bool,
    /// Highest pressure while down / lowest while up (rapid trigger reference).
    extreme: f32,
    adj_actuation: f32,
    adj_release: f32,
    adj_downsensitivity: f32,
    adj_upsensitivity: f32,
    freq: bool,
    freq_minticks: f32,
    freq_maxticks: f32,
    freq_factor: f32,
    fr_ticks: f32,
}

impl KeyAction {
    fn build(p: &mut Params) -> Result<Box<dyn Action>, String> {
        let output = match p.string("output")? {
            Some(name) => keys::parse_output(&name).ok_or(format!("unknown output key `{name}`"))?,
            None => p.input.ok_or("no `output` given and the bound key has no evdev equivalent")?,
        };
        let actuation = check_range("actuation", p.f32("actuation", 0.5)?, 0.01, 1.0)?;
        let release = check_range("release", p.f32("release", (actuation - 0.1).max(0.0))?, 0.0, actuation)?;
        let rapid = p.bool("rapid_trigger", false)?;
        let downsensitivity = check_range("downsensitivity", p.f32("downsensitivity", 0.08)?, 0.01, 1.0)?;
        let upsensitivity = check_range("upsensitivity", p.f32("upsensitivity", 0.08)?, 0.01, 1.0)?;
        let speed = p.bool("speed_adjust", false)?;
        let speed_threshold = check_range("speed_threshold", p.f32("speed_threshold", 0.10)?, 0.01, 1.0)?;
        let speed_actuation = check_range("speed_actuation", p.f32("speed_actuation", actuation)?, 0.01, 1.0)?;
        let speed_release = check_range("speed_release", p.f32("speed_release", (speed_actuation - 0.1).max(0.0))?, 0.0, speed_actuation)?;
        let speed_downsensitivity = check_range("speed_downsensitivity", p.f32("speed_downsensitivity", downsensitivity)?, 0.01, 1.0)?;
        let speed_upsensitivity = check_range("speed_upsensitivity", p.f32("speed_upsensitivity", upsensitivity)?, 0.01, 1.0)?;
        let freq = p.bool("frequency_adjust", false)?;
        let freq_factor = p.f32("freq_factor", 1.0)?;
        let freq_minticks = p.f32("freq_minticks", 0.0)?;
        let freq_maxticks = (p.f32("freq_maxticks", 0.0)?).max(freq_minticks + 0.01);

        let rt_lowerdeadzone = check_range("rt_lowerdeadzone", p.f32("rt_lowerdeadzone", 1.0)?, 0.01, 1.0)?;
        let rt_upperdeadzone = check_range("rt_upperdeadzone", p.f32("rt_upperdeadzone", 0.0)?, 0.0, release.min(speed_release))?;
        Ok(Box::new(KeyAction {
            output,
            actuation,
            release,
            rapid,
            downsensitivity,
            upsensitivity,
            rt_lowerdeadzone,
            rt_upperdeadzone,
            speed,
            speed_threshold,
            speed_actuation,
            speed_release,
            speed_downsensitivity,
            speed_upsensitivity,
            down: false,
            rt_live: false,
            extreme: 0.0,
            adj_actuation: actuation,
            adj_release: release,
            adj_downsensitivity: downsensitivity,
            adj_upsensitivity: upsensitivity,
            freq,
            freq_factor,
            freq_minticks,
            freq_maxticks,
            fr_ticks: 0.0,
        }))
    }
}

impl Action for KeyAction {
    fn update(&mut self, key: &KeyState, out: &mut Output) {
        let p = key.pressure;

        if self.speed {
            let currdelta: f32 = (p - key.prev).abs();
            let scale: f32 = (currdelta / self.speed_threshold).clamp(0.0, 1.0);
            self.adj_actuation = ((1.0 - scale) * self.actuation) + (scale * self.speed_actuation);
            self.adj_release = ((1.0 - scale) * self.release) + (scale * self.speed_release);
            self.adj_downsensitivity = ((1.0 - scale) * self.downsensitivity) + (scale * self.speed_downsensitivity);
            self.adj_upsensitivity = ((1.0 - scale) * self.upsensitivity) + (scale * self.speed_upsensitivity);
        }
        else {
            self.adj_actuation = self.actuation;
            self.adj_release = self.release;
            self.adj_downsensitivity = self.downsensitivity;
            self.adj_upsensitivity = self.upsensitivity;
        }

        if self.freq {
            self.fr_ticks += 1.0;
            let scale: f32 = 1.0 - ((self.fr_ticks - self.freq_minticks) / (self.freq_maxticks - self.freq_minticks)).clamp(0.0, 1.0);
            let scaled_factor: f32 = (1.0 - scale) * 1.0 + (scale) * (self.freq_factor);
            self.adj_downsensitivity *= scaled_factor;
            self.adj_upsensitivity *= scaled_factor;
        }


        if self.down {
            self.extreme = self.extreme.max(p);
            let hard_release = (!self.rapid && p <= self.release) || (self.rapid && p <= self.rt_upperdeadzone);
            let rt_release = self.rapid && p <= self.extreme - self.adj_upsensitivity;
            if hard_release || rt_release {
                if self.down {
                    self.fr_ticks = 0.0;
                }
                self.down = false;
                self.rt_live = rt_release && !hard_release;
                self.extreme = p;
                out.key(self.output, false);
            }
        } else if self.rt_live {
            self.extreme = self.extreme.min(p);
            if p <= self.rt_upperdeadzone {
                self.rt_live = false;
            } else if p >= self.extreme + self.adj_downsensitivity || p >= self.rt_lowerdeadzone {
                if !self.down {
                    self.fr_ticks = 0.0;
                }
                self.down = true;
                self.extreme = p;
                out.key(self.output, true);
            }
        } else if p >= self.adj_actuation || (self.rapid && p >= self.rt_lowerdeadzone) {
            self.down = true;
            self.extreme = p;
            self.rt_live = self.rapid;
            self.fr_ticks = 0.0;
            out.key(self.output, true);
        }
    }
}

// ----------------------------------------------------------------------- debug

/// Prints the key's pressure whenever it changes noticeably. Handy for finding
/// good thresholds. Doesn't output anything.
fn debug_print(key: &KeyState, _out: &mut Output) {
    if (key.pressure - key.prev).abs() >= 0.05 || (key.pressure == 0.0) != (key.prev == 0.0) {
        eprintln!("[debug] hid 0x{:02X}: {:.2}", key.hid, key.pressure);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::output::Drained;

    fn build(action: &str, toml_src: &str) -> Result<Box<dyn Action>, String> {
        let table: toml::Table = toml::from_str(toml_src).unwrap();
        let mut params = Params::new(table, Some(KeyCode::KEY_A));
        let builder = REGISTRY.iter().find(|(n, _)| *n == action).unwrap().1;
        let a = builder(&mut params)?;
        params.finish()?;
        Ok(a)
    }

    fn run(action: &mut dyn Action, pressures: &[f32], dt: f32) -> Vec<Drained> {
        let mut out = Output::default();
        let mut prev = 0.0;
        pressures
            .iter()
            .map(|&p| {
                action.update(&KeyState { pressure: p, prev, dt, hid: 0 }, &mut out);
                prev = p;
                out.drain()
            })
            .collect()
    }

    fn transitions(d: &[Drained]) -> Vec<bool> {
        d.iter().flat_map(|x| x.keys.iter().map(|k| k.1)).collect()
    }

    #[test]
    fn mouse_move_scales_with_pressure() {
        let mut a = build("mouse_move", "dx = 1.0\nspeed = 1000.0\ndeadzone = 0.0\ngamma = 1.0").unwrap();
        let d = run(a.as_mut(), &[0.0, 0.5, 1.0], 0.01);
        assert_eq!(d.iter().map(|x| x.dx).collect::<Vec<_>>(), vec![0, 5, 10]);
        assert!(d.iter().all(|x| x.dy == 0));
    }

    #[test]
    fn mouse_move_ignores_deadzone() {
        let mut a = build("mouse_move", "dy = -1.0\ndeadzone = 0.1").unwrap();
        let d = run(a.as_mut(), &[0.05, 0.1], 0.01);
        assert!(d.iter().all(|x| x.dx == 0 && x.dy == 0));
    }

    #[test]
    fn scroll_moves_wheel() {
        let mut a = build("scroll", "speed = 10.0\ndeadzone = 0.0\ngamma = 1.0").unwrap();
        let d = run(a.as_mut(), &[1.0; 10], 0.1); // 10 notches/s for 1 s
        assert_eq!(d.iter().map(|x| x.wheel).sum::<i32>(), 10);
    }

    #[test]
    fn key_plain_actuation_with_hysteresis() {
        let mut a = build("key", "actuation = 0.5\nrelease = 0.4").unwrap();
        let d = run(a.as_mut(), &[0.2, 0.6, 0.45, 0.55, 0.35, 0.6], 0.01);
        // press at .6, stays down through .45/.55, release at .35, press at .6
        assert_eq!(transitions(&d), vec![true, false, true]);
    }

    #[test]
    fn key_rapid_trigger() {
        let mut a = build("key", "actuation = 0.5\nrelease = 0.1\nrapid_trigger = true\nsensitivity = 0.1").unwrap();
        // press, climb to .8, back off to .65 (>=0.1 from peak) -> release,
        // push to .76 (>=0.1 above trough .65) -> press again, then fully up.
        let d = run(a.as_mut(), &[0.6, 0.8, 0.65, 0.7, 0.76, 0.05], 0.01);
        assert_eq!(transitions(&d), vec![true, false, true, false]);
    }

    #[test]
    fn key_rapid_trigger_requires_actuation_after_full_release() {
        let mut a = build("key", "actuation = 0.5\nrelease = 0.1\nrapid_trigger = true\nsensitivity = 0.1").unwrap();
        // After going back to the top (<= release), small presses below actuation do nothing.
        let d = run(a.as_mut(), &[0.6, 0.05, 0.3, 0.45], 0.01);
        assert_eq!(transitions(&d), vec![true, false]);
    }

    #[test]
    fn key_defaults_to_bound_key_and_can_target_buttons() {
        let mut a = build("key", "output = \"MouseLeft\"\nactuation = 0.3").unwrap();
        let d = run(a.as_mut(), &[0.4], 0.01);
        assert_eq!(d[0].keys, vec![(KeyCode::BTN_LEFT, true)]);
        let mut a = build("key", "").unwrap();
        let d = run(a.as_mut(), &[0.9], 0.01);
        assert_eq!(d[0].keys, vec![(KeyCode::KEY_A, true)]);
    }

    #[test]
    fn bad_parameters_are_rejected() {
        assert!(build("mouse_move", "spede = 5").err().unwrap().contains("unknown parameter `spede`"));
        assert!(build("mouse_move", "speed = \"fast\"").err().unwrap().contains("must be a number"));
        assert!(build("key", "output = \"NotAKey\"").is_err());
        assert!(build("key", "actuation = 0.3\nrelease = 0.6").is_err());
    }
}

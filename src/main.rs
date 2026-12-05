//! analog-actions: configurable actions driven by Wooting analog key pressure (Linux).
//!
//! Layout:
//!   config.rs   config file -> bindings
//!   actions.rs  the Action trait, built-in actions and the registry (add yours here)
//!   output.rs   what actions can do (mouse, scroll, keys), device-free
//!   keys.rs     key-name table (config name <-> HID <-> evdev)
//!   hid.rs      reads the keyboard's analog interface directly (report-synchronous)
//!   main.rs     devices, keyboard grab and the main loop

mod actions;
mod config;
mod hid;
mod keys;
mod output;

use actions::KeyState;
use config::Binding;
use evdev::{
    uinput::VirtualDevice, AttributeSet, Device, EventType, InputEvent, KeyCode, RelativeAxisCode,
};
use output::Output;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const USAGE: &str = "usage: analog-actions [--config FILE] [--keyboard /dev/input/eventN] \
[--analog-device /dev/hidrawN]\n       analog-actions --list-actions | --list-devices | --probe";

#[derive(Default)]
struct Args {
    config: Option<PathBuf>,
    keyboard: Option<String>,
    analog_device: Option<String>,
    probe: bool,
}

fn parse_args() -> Result<Args> {
    let mut args = Args::default();
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--config" | "-c" => args.config = Some(it.next().ok_or(USAGE)?.into()),
            "--keyboard" | "-k" => args.keyboard = Some(it.next().ok_or(USAGE)?),
            "--analog-device" | "-a" => args.analog_device = Some(it.next().ok_or(USAGE)?),
            "--probe" => args.probe = true,
            "--list-actions" => {
                for (name, _) in actions::REGISTRY {
                    println!("{name}");
                }
                std::process::exit(0);
            }
            "--list-devices" => {
                list_devices();
                std::process::exit(0);
            }
            _ => return Err(USAGE.into()),
        }
    }
    Ok(args)
}

fn list_devices() {
    let all = hid::enumerate();
    let wooting: Vec<_> = all.iter().filter(|c| c.vid == hid::WOOTING_VID || c.flavor.is_some()).collect();
    if wooting.is_empty() {
        println!("no Wooting HID interfaces found under /sys/class/hidraw");
        return;
    }
    for c in wooting {
        let kind = match c.flavor {
            Some(hid::Flavor::V2) => "analog v2  <- usable",
            Some(hid::Flavor::V1 { .. }) => "analog v1  <- usable",
            None => "other interface",
        };
        println!(
            "{}  {:04x}:{:04x}  usage page 0x{:04X}  {}  [{}]",
            c.node.display(),
            c.vid,
            c.pid,
            c.usage_page,
            kind,
            c.name
        );
    }
}

/// Show what the keyboard really sends: reports per second and the gaps between them.
/// Hold a key half-pressed to see whether reports keep coming while nothing changes.
fn probe(mut dev: hid::AnalogDevice) -> Result<()> {
    eprintln!("Probing {} ({}). Press and hold keys; Ctrl+C stops.", dev.node.display(), dev.name);
    let running = Arc::new(AtomicBool::new(true));
    {
        let running = running.clone();
        ctrlc::set_handler(move || running.store(false, Ordering::SeqCst))?;
    }
    let mut snap = hid::Snapshot::default();
    let mut last_report: Option<Instant> = None;
    let (mut reports, mut gaps) = (0u32, 0u32);
    let (mut gap_sum, mut gap_min, mut gap_max) = (Duration::ZERO, Duration::MAX, Duration::ZERO);
    let mut window = Instant::now();
    while running.load(Ordering::SeqCst) {
        if dev.wait(Duration::from_millis(50), &mut snap)? == hid::Wake::Report {
            let now = Instant::now();
            if let Some(prev) = last_report {
                let g = now.duration_since(prev);
                gap_sum += g;
                gap_min = gap_min.min(g);
                gap_max = gap_max.max(g);
                gaps += 1;
            }
            last_report = Some(now);
            reports += 1;
        }
        if window.elapsed() >= Duration::from_secs(1) {
            let pressed: Vec<String> = snap.pressed().map(|(k, v)| format!("0x{k:02X}={v:.2}")).collect();
            let gap_text = if gaps > 0 {
                format!(
                    "gap min/avg/max {}/{}/{} us",
                    gap_min.as_micros(),
                    (gap_sum / gaps).as_micros(),
                    gap_max.as_micros()
                )
            } else {
                "gap n/a".to_string()
            };
            println!("{reports:>5} reports/s  {gap_text:<40}  pressed: [{}]", pressed.join(" "));
            reports = 0;
            gaps = 0;
            gap_sum = Duration::ZERO;
            gap_min = Duration::MAX;
            gap_max = Duration::ZERO;
            window = Instant::now();
        }
    }
    Ok(())
}

fn find_config(explicit: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(p) = explicit {
        return Ok(p);
    }
    let mut candidates = vec![PathBuf::from("config.toml")];
    if let Some(dir) = std::env::var_os("XDG_CONFIG_HOME") {
        candidates.push(PathBuf::from(dir).join("analog-actions/config.toml"));
    } else if let Some(home) = std::env::var_os("HOME") {
        candidates.push(PathBuf::from(home).join(".config/analog-actions/config.toml"));
    }
    candidates
        .into_iter()
        .find(|p| p.exists())
        .ok_or_else(|| "no config file found (looked for ./config.toml and ~/.config/analog-actions/config.toml); use --config".into())
}

/// Open the keyboard to grab: an explicit path, or the Wooting node that has letter keys.
fn open_keyboard(path: Option<&str>) -> Result<Device> {
    if let Some(p) = path {
        return Ok(Device::open(p)?);
    }
    for (_, dev) in evdev::enumerate() {
        let wooting = dev.name().unwrap_or("").to_lowercase().contains("wooting");
        let letters = dev
            .supported_keys()
            .is_some_and(|k| k.contains(KeyCode::KEY_A) && k.contains(KeyCode::KEY_I));
        if wooting && letters {
            return Ok(dev);
        }
    }
    Err("no Wooting keyboard found under /dev/input (set `keyboard` in the config or use --keyboard)".into())
}

/// Sends drained `Output` to the virtual devices.
struct Sink {
    kbd: Arc<Mutex<VirtualDevice>>,
    mouse: VirtualDevice,
}

impl Sink {
    fn flush(&mut self, out: &mut Output) -> std::io::Result<()> {
        let d = out.drain();
        let mut kbd_ev = Vec::new();
        let mut mouse_ev = Vec::new();

        for (code, down) in d.keys {
            let ev = InputEvent::new(EventType::KEY.0, code.code(), down as i32);
            if keys::is_mouse_button(code) { mouse_ev.push(ev) } else { kbd_ev.push(ev) }
        }
        let rel = |axis: RelativeAxisCode, v: i32| InputEvent::new(EventType::RELATIVE.0, axis.0, v);
        if d.dx != 0 { mouse_ev.push(rel(RelativeAxisCode::REL_X, d.dx)); }
        if d.dy != 0 { mouse_ev.push(rel(RelativeAxisCode::REL_Y, d.dy)); }
        if d.wheel_hi != 0 { mouse_ev.push(rel(RelativeAxisCode::REL_WHEEL_HI_RES, d.wheel_hi)); }
        if d.wheel != 0 { mouse_ev.push(rel(RelativeAxisCode::REL_WHEEL, d.wheel)); }

        if !kbd_ev.is_empty() {
            self.kbd.lock().unwrap().emit(&kbd_ev)?;
        }
        if !mouse_ev.is_empty() {
            self.mouse.emit(&mouse_ev)?;
        }
        Ok(())
    }
}

fn main() -> Result<()> {
    let args = parse_args()?;

    if args.probe {
        return probe(hid::AnalogDevice::open(args.analog_device.as_deref())?);
    }

    let config_path = find_config(args.config)?;
    let cfg = config::load(&config_path)?;
    let settings_keyboard = cfg.settings.keyboard.clone();
    let settings_analog = cfg.settings.analog_device.clone();
    let idle_tick = Duration::from_millis(cfg.settings.idle_tick_ms.max(1));
    let realtime = cfg.settings.realtime_priority.min(99);
    let toggle = match cfg.settings.toggle_key.as_str() {
        "" => None,
        name => Some(
            keys::lookup(name)
                .and_then(|k| k.evdev)
                .ok_or_else(|| format!("settings.toggle_key: unknown key `{name}`"))?,
        ),
    };
    let mut bindings: Vec<Binding> = config::build_bindings(cfg)?;
    if bindings.is_empty() {
        return Err("config has no [[binding]] entries".into());
    }
    eprintln!("Loaded {} binding(s) from {}", bindings.len(), config_path.display());

    let mut dev = hid::AnalogDevice::open(args.analog_device.as_deref().or(settings_analog.as_deref()))?;
    eprintln!("Reading analog data from {} ({})", dev.node.display(), dev.name);

    let mut kbd = open_keyboard(args.keyboard.as_deref().or(settings_keyboard.as_deref()))?;
    eprintln!("Using keyboard: {}", kbd.name().unwrap_or("?"));

    // Virtual keyboard: everything the real one has, plus the standard key range
    // so actions can emit keys the physical board lacks.
    let mut keyset: AttributeSet<KeyCode> = AttributeSet::new();
    if let Some(k) = kbd.supported_keys() {
        for key in k.iter() {
            keyset.insert(key);
        }
    }
    for code in 1..=248u16 {
        keyset.insert(KeyCode::new(code));
    }
    let vkbd = Arc::new(Mutex::new(
        VirtualDevice::builder()?.name("analog-actions virtual keyboard").with_keys(&keyset)?.build()?,
    ));

    // Virtual mouse.
    let mut buttons = AttributeSet::<KeyCode>::new();
    for code in 0x110..=0x117u16 {
        buttons.insert(KeyCode::new(code));
    }
    let mut axes = AttributeSet::<RelativeAxisCode>::new();
    for a in [
        RelativeAxisCode::REL_X,
        RelativeAxisCode::REL_Y,
        RelativeAxisCode::REL_WHEEL,
        RelativeAxisCode::REL_WHEEL_HI_RES,
    ] {
        axes.insert(a);
    }
    let vmouse = VirtualDevice::builder()?
        .name("analog-actions virtual mouse")
        .with_keys(&buttons)?
        .with_relative_axes(&axes)?
        .build()?;
    let mut sink = Sink { kbd: vkbd.clone(), mouse: vmouse };

    let active = Arc::new(AtomicBool::new(true));
    let running = Arc::new(AtomicBool::new(true));
    {
        let running = running.clone();
        ctrlc::set_handler(move || running.store(false, Ordering::SeqCst))?;
    }

    // Grab last, so config/device errors above never leave the keyboard grabbed.
    kbd.grab()?;
    {
        let swallowed: HashSet<u16> = bindings.iter().filter_map(|b| b.swallow).map(|k| k.code()).collect();
        let toggle_code = toggle.map(|k| k.code());
        let active = active.clone();
        std::thread::spawn(move || {
            loop {
                let events: Vec<InputEvent> = match kbd.fetch_events() {
                    Ok(e) => e.collect(),
                    Err(e) => {
                        eprintln!("keyboard read error: {e}");
                        std::process::exit(1);
                    }
                };
                let mut forward = Vec::new();
                for ev in events {
                    if ev.event_type() != EventType::KEY {
                        continue;
                    }
                    if Some(ev.code()) == toggle_code {
                        if ev.value() == 1 {
                            let now = !active.load(Ordering::SeqCst);
                            active.store(now, Ordering::SeqCst);
                            eprintln!("analog-actions {}", if now { "ON" } else { "OFF" });
                        }
                        continue;
                    }
                    if active.load(Ordering::SeqCst) && swallowed.contains(&ev.code()) {
                        continue;
                    }
                    forward.push(ev);
                }
                if !forward.is_empty() {
                    let _ = vkbd.lock().unwrap().emit(&forward);
                }
            }
        });
    }

    if realtime > 0 {
        match hid::set_realtime(i32::from(realtime)) {
            Ok(()) => eprintln!("Real-time scheduling enabled (SCHED_FIFO, priority {realtime})"),
            Err(e) => eprintln!(
                "warning: could not enable real-time scheduling ({e}); continuing normally. \
                 It needs root, CAP_SYS_NICE or a raised `rtprio` limit."
            ),
        }
    }

    eprintln!(
        "Running. {}Ctrl+C quits.",
        if toggle.is_some() { "Toggle key switches on/off. " } else { "" }
    );

    // Main loop: sleep inside the kernel until the keyboard sends a report, then
    // run every action on it immediately. If no report arrives within `idle_tick`
    // the actions still run once on the last known state, so time-based actions
    // (mouse movement, scrolling) keep going while a key is held steady.
    let mut out = Output::default();
    let mut snap = hid::Snapshot::default();
    let mut was_active = true;
    let mut last = Instant::now();
    let mut device_error = None;
    while running.load(Ordering::SeqCst) {
        if let Err(e) = dev.wait(idle_tick, &mut snap) {
            device_error = Some(e);
            break;
        }
        let now = Instant::now();
        let dt = now.duration_since(last).as_secs_f32();
        last = now;

        let is_active = active.load(Ordering::SeqCst);
        if !is_active {
            if was_active {
                // Just switched off: let go of anything actions are holding.
                out.release_all();
                for b in &mut bindings {
                    b.prev = 0.0;
                }
            }
        } else {
            for b in &mut bindings {
                let pressure = snap.pressure(b.hid);
                b.action.update(&KeyState { pressure, prev: b.prev, dt, hid: b.hid }, &mut out);
                b.prev = pressure;
            }
        }
        was_active = is_active;
        sink.flush(&mut out)?;
    }

    eprintln!("Shutting down.");
    out.release_all();
    sink.flush(&mut out)?;
    // The keyboard grab is released automatically when the process exits.
    match device_error {
        Some(e) => Err(format!("lost the keyboard's analog interface: {e}").into()),
        None => Ok(()),
    }
}

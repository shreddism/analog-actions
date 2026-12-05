//! Direct, report-synchronous access to a Wooting keyboard's analog interface.
//!
//! The Wooting Analog SDK runs a thread that blocks on the keyboard's HID
//! interface and copies each report into a cache that callers poll. This module
//! does the same blocking read, but in *our* loop: `AnalogDevice::wait` returns
//! the moment the keyboard sends a report, so there is no second polling clock
//! between the device and the actions.
//!
//! Report layouts and constants are taken from the SDK's own plugin
//! (wooting-analog-sdk/src/plugin/wooting.rs and device.rs):
//!
//! * Analog interface v1 (HID usage page 0xFF54): repeated 3-byte entries
//!   `[code_hi, code_lo, value]`, value 0..=255.
//! * Analog interface v2 (usage page 0xFF53): repeated 4-byte entries
//!   `[matrix_pos, key, packed, value]`; `packed` holds `actuated` (bit 0), a
//!   key namespace (bits 2..=5) and the 2 low bits of a 10-bit value (bits 6..=7).
//!
//! Every report is a full snapshot of the keys currently pressed (anything
//! absent is at 0). Only the plain-HID namespace (0) is used, which is what the
//! SDK's `read_analog(hid_code)` matched.
//!
//! No system libraries are needed: devices are found through sysfs and read
//! through `/dev/hidrawN` with `poll(2)` + `read(2)`.

use std::fs::File;
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const WOOTING_VID: u16 = 0x31E3;
const LEGACY_WOOTING_VID: u16 = 0x03EB;
const USAGE_PAGE_V1: u16 = 0xFF54;
const USAGE_PAGE_V2: u16 = 0xFF53;

/// Which report layout a device speaks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Flavor {
    /// 3-byte entries. `gain` is 1.2 on the original Wooting One/Two, else 1.0.
    V1 { gain: f32 },
    /// 4-byte entries with 10-bit values and a namespace.
    V2,
}

impl Flavor {
    /// Decide from IDs whether this hidraw node is a Wooting analog interface.
    pub fn detect(vid: u16, pid: u16, usage_page: u16) -> Option<Flavor> {
        match (vid, usage_page) {
            (WOOTING_VID, USAGE_PAGE_V2) => Some(Flavor::V2),
            (WOOTING_VID, USAGE_PAGE_V1) => Some(Flavor::V1 { gain: 1.0 }),
            (LEGACY_WOOTING_VID, USAGE_PAGE_V1) if pid == 0xFF01 || pid == 0xFF02 => {
                Some(Flavor::V1 { gain: 1.2 })
            }
            _ => None,
        }
    }

    /// Replace `snap` with the contents of one report.
    pub fn parse(self, report: &[u8], snap: &mut Snapshot) {
        snap.values.fill(0.0);
        match self {
            Flavor::V1 { gain } => {
                for e in report.chunks_exact(3) {
                    let code = u16::from_be_bytes([e[0], e[1]]);
                    if e[2] == 0 || code > 0xFF {
                        continue;
                    }
                    let v = (f32::from(e[2]) * gain / 255.0).min(1.0);
                    let slot = &mut snap.values[code as usize];
                    *slot = slot.max(v);
                }
            }
            Flavor::V2 => {
                for e in report.chunks_exact(4) {
                    let (key, packed, hi) = (e[1], e[2], e[3]);
                    let namespace = (packed >> 2) & 0x0F;
                    if namespace != 0 {
                        continue;
                    }
                    let raw = (u16::from(hi) << 2) | u16::from((packed >> 6) & 0x03);
                    if raw == 0 {
                        continue;
                    }
                    let v = (f32::from(raw) / 1023.0).min(1.0);
                    let slot = &mut snap.values[key as usize];
                    *slot = slot.max(v);
                }
            }
        }
    }
}

/// Latest pressure of every key, indexed by HID usage code.
pub struct Snapshot {
    values: [f32; 256],
}

impl Default for Snapshot {
    fn default() -> Self {
        Snapshot { values: [0.0; 256] }
    }
}

impl Snapshot {
    /// Pressure 0.0..=1.0 for a HID usage code (0 for anything unknown).
    pub fn pressure(&self, hid: u16) -> f32 {
        self.values.get(hid as usize).copied().unwrap_or(0.0)
    }

    /// Keys currently pressed, as (HID code, pressure).
    pub fn pressed(&self) -> impl Iterator<Item = (u8, f32)> + '_ {
        self.values.iter().enumerate().filter(|(_, v)| **v > 0.0).map(|(i, v)| (i as u8, *v))
    }
}

// ------------------------------------------------------------------ discovery

#[derive(Debug, Clone)]
pub struct Candidate {
    pub node: PathBuf,
    pub vid: u16,
    pub pid: u16,
    pub usage_page: u16,
    pub name: String,
    pub flavor: Option<Flavor>,
}

/// Top-level usage page of a HID report descriptor: the first Usage Page item.
pub fn usage_page_of(descriptor: &[u8]) -> Option<u16> {
    let mut i = 0;
    while i < descriptor.len() {
        let prefix = descriptor[i];
        if prefix == 0xFE {
            // Long item: [0xFE, data_len, tag, data...]
            i += 3 + *descriptor.get(i + 1)? as usize;
            continue;
        }
        let size = match prefix & 0x03 {
            3 => 4,
            n => n as usize,
        };
        if prefix & 0xFC == 0x04 {
            // Global item, tag 0: Usage Page (little-endian value)
            let data = descriptor.get(i + 1..i + 1 + size)?;
            return Some(data.iter().rev().fold(0u32, |acc, b| (acc << 8) | u32::from(*b)) as u16);
        }
        i += 1 + size;
    }
    None
}

/// Parse `HID_ID=0003:000031E3:00001234` and `HID_NAME=...` out of a uevent file.
fn parse_uevent(text: &str) -> Option<(u16, u16, String)> {
    let mut ids = None;
    let mut name = String::new();
    for line in text.lines() {
        if let Some(v) = line.strip_prefix("HID_ID=") {
            let mut parts = v.split(':');
            let _bus = parts.next()?;
            let vid = u32::from_str_radix(parts.next()?, 16).ok()?;
            let pid = u32::from_str_radix(parts.next()?, 16).ok()?;
            ids = Some((vid as u16, pid as u16));
        } else if let Some(v) = line.strip_prefix("HID_NAME=") {
            name = v.to_string();
        }
    }
    ids.map(|(v, p)| (v, p, name))
}

/// Look through `<sys_class>/hidrawN` for HID nodes. `dev_dir` is where the
/// matching device nodes live (`/dev`). Sorted by node number.
pub fn enumerate_in(sys_class: &Path, dev_dir: &Path) -> Vec<Candidate> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(sys_class) else { return out };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("hidraw") {
            continue;
        }
        let dir = entry.path().join("device");
        let Ok(uevent) = std::fs::read_to_string(dir.join("uevent")) else { continue };
        let Some((vid, pid, dev_name)) = parse_uevent(&uevent) else { continue };
        let usage_page = std::fs::read(dir.join("report_descriptor"))
            .ok()
            .and_then(|d| usage_page_of(&d))
            .unwrap_or(0);
        out.push(Candidate {
            node: dev_dir.join(&name),
            vid,
            pid,
            usage_page,
            name: dev_name,
            flavor: Flavor::detect(vid, pid, usage_page),
        });
    }
    out.sort_by_key(|c| {
        c.node
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.trim_start_matches("hidraw").parse::<u32>().ok())
            .unwrap_or(u32::MAX)
    });
    out
}

pub fn enumerate() -> Vec<Candidate> {
    enumerate_in(Path::new("/sys/class/hidraw"), Path::new("/dev"))
}

/// Wooting analog interfaces only, best first (v2 before v1).
pub fn analog_candidates(all: Vec<Candidate>) -> Vec<Candidate> {
    let mut v: Vec<Candidate> = all.into_iter().filter(|c| c.flavor.is_some()).collect();
    v.sort_by_key(|c| matches!(c.flavor, Some(Flavor::V1 { .. })));
    v
}

// --------------------------------------------------------------------- device

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Wake {
    /// A report arrived and the snapshot was updated.
    Report,
    /// The timeout passed (or a signal interrupted the wait); snapshot unchanged.
    Timeout,
}

pub struct AnalogDevice {
    file: File,
    flavor: Flavor,
    buf: [u8; 256],
    pub node: PathBuf,
    pub name: String,
}

impl AnalogDevice {
    /// Open the given hidraw node, or the best Wooting analog interface found.
    pub fn open(requested: Option<&str>) -> Result<Self, String> {
        let candidates = analog_candidates(enumerate());
        let chosen = match requested {
            Some(path) => candidates
                .iter()
                .find(|c| c.node == Path::new(path))
                .ok_or_else(|| format!("{path} is not a Wooting analog interface (see --list-devices)"))?,
            None => candidates.first().ok_or(
                "no Wooting analog interface found under /sys/class/hidraw \
                 (is the keyboard plugged in? try --list-devices)",
            )?,
        };
        if requested.is_none() && candidates.len() > 1 {
            eprintln!(
                "note: {} analog interfaces found, using {} (set `analog_device` in the config to choose; see --list-devices)",
                candidates.len(),
                chosen.node.display()
            );
        }
        let file = File::open(&chosen.node).map_err(|e| {
            format!("cannot open {}: {e} (needs read access; Wooting's udev rules normally grant it)", chosen.node.display())
        })?;
        Ok(Self::from_file(file, chosen.flavor.expect("filtered"), chosen.node.clone(), chosen.name.clone()))
    }

    pub fn from_file(file: File, flavor: Flavor, node: PathBuf, name: String) -> Self {
        AnalogDevice { file, flavor, buf: [0; 256], node, name }
    }

    /// Block until a report arrives (updating `snap`) or `timeout` passes.
    /// Errors mean the device is gone or unreadable.
    pub fn wait(&mut self, timeout: Duration, snap: &mut Snapshot) -> io::Result<Wake> {
        let mut pfd = libc::pollfd { fd: self.file.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // Round up so a sub-millisecond timeout doesn't become a busy loop.
        let ms = timeout.as_micros().div_ceil(1000).min(i32::MAX as u128) as i32;
        let r = unsafe { libc::poll(&mut pfd, 1, ms) };
        if r < 0 {
            let e = io::Error::last_os_error();
            return if e.kind() == io::ErrorKind::Interrupted { Ok(Wake::Timeout) } else { Err(e) };
        }
        if r == 0 {
            return Ok(Wake::Timeout);
        }
        let n = self.file.read(&mut self.buf)?;
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "analog interface closed"));
        }
        self.flavor.parse(&self.buf[..n], snap);
        Ok(Wake::Report)
    }
}

/// Ask for real-time FIFO scheduling for the calling thread (needs privileges).
pub fn set_realtime(priority: i32) -> Result<(), String> {
    let param = libc::sched_param { sched_priority: priority };
    if unsafe { libc::sched_setscheduler(0, libc::SCHED_FIFO, &param) } != 0 {
        return Err(io::Error::last_os_error().to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::fd::FromRawFd;

    // ---- report builders, written from the layouts documented above

    fn v1_entry(code: u16, value: u8) -> [u8; 3] {
        [(code >> 8) as u8, code as u8, value]
    }

    fn v2_entry(key: u8, namespace: u8, actuated: bool, value10: u16) -> [u8; 4] {
        let packed = (actuated as u8) | (namespace << 2) | (((value10 & 3) as u8) << 6);
        [0x21, key, packed, (value10 >> 2) as u8]
    }

    fn report(entries: &[&[u8]], total: usize) -> Vec<u8> {
        let mut r: Vec<u8> = entries.iter().flat_map(|e| e.iter().copied()).collect();
        r.resize(total, 0);
        r
    }

    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn v1_parses_codes_and_scales() {
        let mut s = Snapshot::default();
        let r = report(&[&v1_entry(0x0C, 255), &v1_entry(0x0D, 51)], 48);
        Flavor::V1 { gain: 1.0 }.parse(&r, &mut s);
        assert!(approx(s.pressure(0x0C), 1.0));
        assert!(approx(s.pressure(0x0D), 0.2));
        assert_eq!(s.pressure(0x0E), 0.0);
        // legacy One/Two scale by 1.2 and clamp
        Flavor::V1 { gain: 1.2 }.parse(&r, &mut s);
        assert!(approx(s.pressure(0x0C), 1.0));
        assert!(approx(s.pressure(0x0D), 0.24));
    }

    #[test]
    fn v1_ignores_non_hid_codes() {
        let mut s = Snapshot::default();
        let r = report(&[&v1_entry(0x010C, 200)], 48); // code with a nonzero high byte
        Flavor::V1 { gain: 1.0 }.parse(&r, &mut s);
        assert_eq!(s.pressed().count(), 0);
    }

    #[test]
    fn v2_parses_10_bit_values() {
        let mut s = Snapshot::default();
        let r = report(&[&v2_entry(0x0C, 0, true, 1023), &v2_entry(0x0D, 0, false, 512), &v2_entry(0x0E, 0, false, 1)], 64);
        Flavor::V2.parse(&r, &mut s);
        assert!(approx(s.pressure(0x0C), 1.0));
        assert!(approx(s.pressure(0x0D), 512.0 / 1023.0));
        assert!(approx(s.pressure(0x0E), 1.0 / 1023.0));
    }

    #[test]
    fn v2_only_uses_the_plain_hid_namespace() {
        let mut s = Snapshot::default();
        let r = report(&[&v2_entry(0x0C, 5, true, 800), &v2_entry(0x0D, 3, true, 800), &v2_entry(0x0E, 0, true, 800)], 64);
        Flavor::V2.parse(&r, &mut s);
        assert_eq!(s.pressed().map(|(k, _)| k).collect::<Vec<_>>(), vec![0x0E]);
    }

    #[test]
    fn each_report_replaces_the_previous_one() {
        let mut s = Snapshot::default();
        Flavor::V2.parse(&report(&[&v2_entry(0x0C, 0, true, 900)], 64), &mut s);
        assert!(s.pressure(0x0C) > 0.8);
        Flavor::V2.parse(&report(&[], 64), &mut s); // everything released
        assert_eq!(s.pressure(0x0C), 0.0);
    }

    #[test]
    fn short_or_ragged_reports_dont_panic() {
        let mut s = Snapshot::default();
        Flavor::V2.parse(&[1, 2, 3], &mut s);
        Flavor::V1 { gain: 1.0 }.parse(&[1, 2], &mut s);
        Flavor::V2.parse(&[], &mut s);
        assert_eq!(s.pressure(9999), 0.0);
    }

    #[test]
    fn detects_flavors() {
        assert_eq!(Flavor::detect(0x31E3, 0x1234, 0xFF53), Some(Flavor::V2));
        assert_eq!(Flavor::detect(0x31E3, 0x1234, 0xFF54), Some(Flavor::V1 { gain: 1.0 }));
        assert_eq!(Flavor::detect(0x03EB, 0xFF01, 0xFF54), Some(Flavor::V1 { gain: 1.2 }));
        assert_eq!(Flavor::detect(0x03EB, 0x1111, 0xFF54), None);
        assert_eq!(Flavor::detect(0x31E3, 0x1234, 0x0001), None);
        assert_eq!(Flavor::detect(0x046D, 0xC52B, 0xFF53), None);
    }

    #[test]
    fn usage_page_from_descriptor() {
        // Usage Page (0xFF53), Usage (1), Collection (Application) ...
        assert_eq!(usage_page_of(&[0x06, 0x53, 0xFF, 0x09, 0x01, 0xA1, 0x01]), Some(0xFF53));
        // one-byte usage page (Generic Desktop) after a long item
        assert_eq!(usage_page_of(&[0xFE, 0x02, 0x10, 0xAA, 0xBB, 0x05, 0x01]), Some(0x0001));
        // a Usage item (0x09) must not be mistaken for a Usage Page
        assert_eq!(usage_page_of(&[0x09, 0x06, 0x05, 0x0C]), Some(0x000C));
        assert_eq!(usage_page_of(&[0x09, 0x01]), None);
        assert_eq!(usage_page_of(&[0x06, 0x53]), None); // truncated
    }

    #[test]
    fn uevent_parsing() {
        let t = "DRIVER=hid-generic\nHID_ID=0003:000031E3:00001400\nHID_NAME=Wooting Wooting 60HE\n";
        assert_eq!(parse_uevent(t), Some((0x31E3, 0x1400, "Wooting Wooting 60HE".to_string())));
        assert_eq!(parse_uevent("HID_NAME=x\n"), None);
    }

    fn scratch_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("analog-actions-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn fake_hidraw(root: &Path, n: u32, vid: u16, pid: u16, name: &str, descriptor: &[u8]) {
        let d = root.join(format!("hidraw{n}/device"));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("uevent"), format!("HID_ID=0003:{vid:08X}:{pid:08X}\nHID_NAME={name}\n")).unwrap();
        std::fs::write(d.join("report_descriptor"), descriptor).unwrap();
    }

    #[test]
    fn enumerates_a_fake_sysfs_tree() {
        let root = scratch_dir("enum");
        fake_hidraw(&root, 2, 0x046D, 0xC52B, "Logitech receiver", &[0x05, 0x01]);
        fake_hidraw(&root, 10, 0x31E3, 0x1400, "Wooting 60HE", &[0x06, 0x54, 0xFF]); // v1 interface
        fake_hidraw(&root, 3, 0x31E3, 0x1400, "Wooting 60HE", &[0x06, 0x53, 0xFF]); // v2 interface
        fake_hidraw(&root, 4, 0x31E3, 0x1400, "Wooting 60HE", &[0x05, 0x01]); // normal keyboard interface
        std::fs::create_dir_all(root.join("not-a-hidraw")).unwrap();

        let all = enumerate_in(&root, Path::new("/dev"));
        assert_eq!(all.len(), 4);
        // numeric ordering: hidraw2, 3, 4, 10
        assert_eq!(all.iter().map(|c| c.node.to_str().unwrap()).collect::<Vec<_>>(), ["/dev/hidraw2", "/dev/hidraw3", "/dev/hidraw4", "/dev/hidraw10"]);

        let analog = analog_candidates(all);
        // v2 first even though the v1 node is... numbered higher; the plain keyboard interface is excluded
        assert_eq!(analog.iter().map(|c| c.node.to_str().unwrap()).collect::<Vec<_>>(), ["/dev/hidraw3", "/dev/hidraw10"]);
        assert_eq!(analog[0].flavor, Some(Flavor::V2));
        let _ = std::fs::remove_dir_all(&root);
    }

    // ---- wait(): exercised on a pipe, which behaves like hidraw for poll/read

    fn pipe() -> (File, File) {
        let mut fds = [0i32; 2];
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        unsafe { (File::from_raw_fd(fds[0]), File::from_raw_fd(fds[1])) }
    }

    fn device_on(read_end: File, flavor: Flavor) -> AnalogDevice {
        AnalogDevice::from_file(read_end, flavor, PathBuf::from("/dev/test"), "test".into())
    }

    #[test]
    fn wait_times_out_then_wakes_on_report() {
        let (r, mut w) = pipe();
        let mut dev = device_on(r, Flavor::V2);
        let mut snap = Snapshot::default();

        assert_eq!(dev.wait(Duration::from_millis(5), &mut snap).unwrap(), Wake::Timeout);
        assert_eq!(snap.pressed().count(), 0);

        w.write_all(&report(&[&v2_entry(0x0C, 0, true, 1023)], 64)).unwrap();
        assert_eq!(dev.wait(Duration::from_millis(500), &mut snap).unwrap(), Wake::Report);
        assert!(approx(snap.pressure(0x0C), 1.0));

        // timeouts keep the last known state
        assert_eq!(dev.wait(Duration::from_millis(1), &mut snap).unwrap(), Wake::Timeout);
        assert!(approx(snap.pressure(0x0C), 1.0));

        w.write_all(&report(&[], 64)).unwrap();
        assert_eq!(dev.wait(Duration::from_millis(500), &mut snap).unwrap(), Wake::Report);
        assert_eq!(snap.pressure(0x0C), 0.0);
    }

    #[test]
    fn wait_reports_a_closed_device_as_an_error() {
        let (r, w) = pipe();
        let mut dev = device_on(r, Flavor::V2);
        drop(w);
        let e = dev.wait(Duration::from_millis(50), &mut Snapshot::default()).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn wait_wakes_promptly_when_a_report_arrives_mid_wait() {
        let (r, mut w) = pipe();
        let mut dev = device_on(r, Flavor::V1 { gain: 1.0 });
        let writer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            w.write_all(&report(&[&v1_entry(0x0C, 128)], 48)).unwrap();
            std::time::Instant::now()
        });
        let mut snap = Snapshot::default();
        let wake = dev.wait(Duration::from_secs(2), &mut snap).unwrap();
        let woke_at = std::time::Instant::now();
        let sent_at = writer.join().unwrap();
        assert_eq!(wake, Wake::Report);
        // Far below the 2 s timeout; the real figure is printed by the latency check.
        assert!(woke_at.duration_since(sent_at) < Duration::from_millis(50));
        eprintln!("wake latency after write: {:?}", woke_at.duration_since(sent_at));
    }
}

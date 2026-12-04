//! Minimal runtime binding to the Wooting Analog SDK's C API.

use libloading::{Library, Symbol};

pub struct Sdk {
    _lib: Library,
    read_analog: unsafe extern "C" fn(u16) -> f32,
    uninitialise: unsafe extern "C" fn() -> i32,
}

impl Sdk {
    pub fn load() -> Result<Self, Box<dyn std::error::Error>> {
        let names = ["libwooting_analog_wrapper.so", "libwooting_analog_sdk.so"];
        let lib = names
            .iter()
            .find_map(|n| unsafe { Library::new(n).ok() })
            .ok_or("could not load libwooting_analog_wrapper.so / libwooting_analog_sdk.so (is the Wooting Analog SDK installed?)")?;
        unsafe {
            let init: Symbol<unsafe extern "C" fn() -> i32> = lib.get(b"wooting_analog_initialise")?;
            let set_mode: Symbol<unsafe extern "C" fn(u32) -> i32> =
                lib.get(b"wooting_analog_set_keycode_mode")?;
            let read: Symbol<unsafe extern "C" fn(u16) -> f32> = lib.get(b"wooting_analog_read_analog")?;
            let uninit: Symbol<unsafe extern "C" fn() -> i32> = lib.get(b"wooting_analog_uninitialise")?;

            let devices = init();
            if devices < 0 {
                return Err(format!(
                    "wooting_analog_initialise failed (code {devices}); is the Wooting Analog plugin installed?"
                )
                .into());
            }
            eprintln!("Wooting Analog SDK initialised, {devices} device(s)");
            let r = set_mode(0); // 0 = USB HID keycodes
            if r != 1 {
                return Err(format!("set_keycode_mode(HID) failed (code {r})").into());
            }
            let (read_analog, uninitialise) = (*read, *uninit);
            Ok(Sdk { _lib: lib, read_analog, uninitialise })
        }
    }

    /// Pressure 0.0..=1.0, or the SDK's negative error code
    /// (e.g. -1999 no devices, -1998 disconnected, -1993 no mapping).
    pub fn read(&self, hid: u16) -> Result<f32, i32> {
        let v = unsafe { (self.read_analog)(hid) };
        if v < 0.0 { Err(v as i32) } else { Ok(v.min(1.0)) }
    }
}

impl Drop for Sdk {
    fn drop(&mut self) {
        unsafe { (self.uninitialise)() };
    }
}

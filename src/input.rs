//! Input devices through evdev: finding them, waiting for events, and vibration.
use crate::sys;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;

pub const EV_KEY: u16 = 1;
pub const EV_ABS: u16 = 3;
pub const EV_SW: u16 = 5;
pub const SW_LID: u16 = 0;
pub const SW_NEAR: u16 = 11;
const EV_FF: u16 = 0x15;
const FF_RUMBLE: usize = 0x50;
pub const ABS_MT_SLOT: usize = 0x2f;
pub const ABS_MT_POSITION_X: usize = 0x35;
pub const SW_HEADPHONE: u16 = 2;
pub const SW_MICROPHONE: u16 = 4;

pub struct Device {
    /// The event node, /dev/input/eventN.
    pub node: PathBuf,
    pub name: String,
    caps: PathBuf,
}

/// Input devices built into the phone. Bluetooth ones carry the name of somebody's computer.
pub fn devices() -> Vec<Device> {
    under(|dir| !dir.starts_with("/sys/devices/virtual"))
}

fn under(keep: impl Fn(&std::path::Path) -> bool) -> Vec<Device> {
    sys::list("/sys/class/input", "event")
        .into_iter()
        .filter(|p| std::fs::canonicalize(p).is_ok_and(|r| keep(&r)))
        .map(|p| Device {
            node: PathBuf::from("/dev/input").join(sys::name(&p)),
            name: sys::read(p.join("device/name")).unwrap_or_default(),
            caps: p.join("device/capabilities"),
        })
        .collect()
}

/// Bit `n` of a capability file: 64-bit hex words, highest first.
fn bit(text: &str, n: usize) -> bool {
    text.split_whitespace().rev().nth(n / 64).and_then(|w| u64::from_str_radix(w, 16).ok()).is_some_and(|w| w >> (n % 64) & 1 == 1)
}

impl Device {
    /// `kind` is `key`, `abs`, `ff` or `sw`.
    pub fn has(&self, kind: &str, code: usize) -> bool {
        sys::read(self.caps.join(kind)).is_some_and(|t| bit(&t, code))
    }
    /// Every key code it can send.
    pub fn keys(&self) -> Vec<u16> {
        let t = sys::read(self.caps.join("key")).unwrap_or_default();
        (1..0x2ff).filter(|k| bit(&t, *k as usize)).collect()
    }
    pub fn open(&self) -> Result<Events, String> {
        let f = OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(&self.node);
        f.map(Events).map_err(|e| format!("{} ({}): {e}", self.node.display(), self.name))
    }
}

pub fn touchscreen() -> Option<Device> {
    devices().into_iter().find(|d| d.has("abs", ABS_MT_POSITION_X))
}

pub struct Events(File);

pub struct Event {
    pub kind: u16,
    pub code: u16,
    pub value: i32,
}

impl Events {
    /// Events that are waiting now.
    pub fn read(&mut self) -> Vec<Event> {
        let mut buf = [0u8; 24 * 64];
        let mut v = Vec::new();
        while let Ok(n) = self.0.read(&mut buf) {
            for e in buf[..n].as_chunks::<24>().0 {
                v.push(Event {
                    kind: u16::from_ne_bytes([e[16], e[17]]),
                    code: u16::from_ne_bytes([e[18], e[19]]),
                    value: i32::from_ne_bytes([e[20], e[21], e[22], e[23]]),
                });
            }
            if n == 0 {
                break;
            }
        }
        v
    }
    /// (minimum, maximum) of an absolute axis.
    pub fn range(&self, axis: usize) -> Option<(i32, i32)> {
        let mut a = [0i32; 6];
        // EVIOCGABS(axis) = _IOR('E', 0x40 + axis, struct input_absinfo)
        let r = unsafe { libc::ioctl(self.0.as_raw_fd(), (0x8018_4540 + axis) as _, a.as_mut_ptr()) };
        (r >= 0).then_some((a[1], a[2]))
    }
    /// State of a switch, such as "headphones plugged in".
    pub fn switch(&self, code: u16) -> bool {
        let mut b = [0u8; 8];
        // EVIOCGSW(8) = _IOR('E', 0x1b, char[8])
        let r = unsafe { libc::ioctl(self.0.as_raw_fd(), 0x8008_451bu32 as _, b.as_mut_ptr()) };
        r >= 0 && b[code as usize / 8] >> (code % 8) & 1 == 1
    }
}

pub struct Motor(File, i16);

pub fn motor_device() -> Option<Device> {
    // Some drivers register the motor without its chip as parent, which makes it "virtual". Bluetooth gamepads sit below uhid.
    under(|dir| !dir.to_string_lossy().contains("/uhid/")).into_iter().find(|d| d.has("ff", FF_RUMBLE))
}

impl Motor {
    /// Load a full-strength vibration of `ms` milliseconds into the driver.
    pub fn open(ms: u16) -> Result<Motor, String> {
        let d = motor_device().ok_or("no vibration motor")?;
        let mut f = OpenOptions::new().read(true).write(true).open(&d.node).map_err(|e| format!("{}: {e}", d.node.display()))?;
        // struct ff_effect: type, id, direction, trigger[2], replay{length, delay}, union at 16
        let mut e = [0u8; 48];
        for (at, v) in [(0, FF_RUMBLE as u16), (2, u16::MAX), (10, ms), (16, 0xffff), (18, 0xffff)] {
            e[at..at + 2].copy_from_slice(&v.to_ne_bytes());
        }
        // EVIOCSFF = _IOW('E', 0x80, struct ff_effect)
        if unsafe { libc::ioctl(f.as_raw_fd(), 0x4030_4580 as _, e.as_mut_ptr()) } < 0 {
            return Err(format!("the motor driver refused the effect: {}", std::io::Error::last_os_error()));
        }
        let _ = f.flush();
        Ok(Motor(f, i16::from_ne_bytes([e[2], e[3]])))
    }
    pub fn play(&mut self) -> Result<(), String> {
        let mut e = [0u8; 24];
        e[16..18].copy_from_slice(&EV_FF.to_ne_bytes());
        e[18..20].copy_from_slice(&self.1.to_ne_bytes());
        e[20..24].copy_from_slice(&1i32.to_ne_bytes());
        self.0.write_all(&e).map_err(|e| format!("vibration start: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn capability_bits() {
        // The Pixel 4a touch panel: ABS_MT_POSITION_X is bit 0x35.
        let abs = format!("{:x}", 1u64 << 0x35 | 1);
        assert!(bit(&abs, 0x35) && bit(&abs, 0) && !bit(&abs, 1));
        assert!(bit("10000 0", 0x50) && !bit("10000 0", 0x10));
        assert!(!bit("", 5));
    }
}

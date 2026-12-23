//! The kernel's own NFC interface (generic netlink), for phones without the neard service.
//! Numbers from include/uapi/linux/nfc.h and genetlink.h. Everything but looking needs root.
use std::io::{Error, Result};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

const GET_FAMILY: u8 = 3;
const FAMILY_ID: u16 = 1;
const FAMILY_NAME: u16 = 2;
const DUMP: u16 = 0x300;

const GET_DEVICE: u8 = 1;
const DEV_UP: u8 = 2;
const DEV_DOWN: u8 = 3;
const START_POLL: u8 = 6;
const STOP_POLL: u8 = 7;
const GET_TARGET: u8 = 8;
const INDEX: u16 = 1;
const PROTOCOLS: u16 = 3;
const POWERED: u16 = 12;

/// The kernel's names for the bits of a protocol mask.
const CARDS: &[(u32, &str)] = &[(1, "Jewel"), (2, "MIFARE"), (3, "FeliCa"), (4, "ISO 14443 A"), (5, "NFC-DEP"), (6, "ISO 14443 B"), (7, "ISO 15693")];

pub fn cards(mask: u32) -> Vec<&'static str> {
    CARDS.iter().filter(|c| mask & (1 << c.0) != 0).map(|c| c.1).collect()
}

/// The first NFC chip.
pub struct Nfc {
    fd: OwnedFd,
    family: u16,
    dev: u32,
    pub protocols: u32,
    pub powered: bool,
}

fn attr(kind: u16, v: &[u8]) -> Vec<u8> {
    let mut a = [(v.len() as u16 + 4).to_ne_bytes(), kind.to_ne_bytes()].concat();
    a.extend(v);
    a.resize(a.len().next_multiple_of(4), 0);
    a
}

fn u32_at(b: &[u8], i: usize) -> Option<u32> {
    b.get(i..i + 4).map(|x| u32::from_ne_bytes(x.try_into().unwrap()))
}

/// Value of one attribute.
fn find(mut b: &[u8], kind: u16) -> Option<&[u8]> {
    while b.len() >= 4 {
        let n = u16::from_ne_bytes([b[0], b[1]]) as usize;
        if n < 4 || n > b.len() {
            return None;
        }
        if u16::from_ne_bytes([b[2], b[3]]) & 0x3fff == kind {
            return Some(&b[4..n]);
        }
        b = b.get(n.next_multiple_of(4)..).unwrap_or_default();
    }
    None
}

/// Split what the socket gave into the attributes of each message. The end is marked by an error code, 0 for success.
fn split(mut b: &[u8], out: &mut Vec<Vec<u8>>) -> Option<i32> {
    while let Some(n) = u32_at(b, 0).map(|n| n as usize).filter(|n| (16..=b.len()).contains(n)) {
        match u16::from_ne_bytes([b[4], b[5]]) {
            2 => return Some(-(u32_at(&b[..n], 16).unwrap_or(0) as i32)),
            3 => return Some(0),
            _ => out.push(b.get(20..n).unwrap_or_default().to_vec()),
        }
        b = b.get(n.next_multiple_of(4)..).unwrap_or_default();
    }
    None
}

fn ask(fd: &OwnedFd, family: u16, cmd: u8, flags: u16, attrs: &[u8]) -> Result<Vec<Vec<u8>>> {
    // Request, and for a single answer also a confirmation, so that every exchange has an end.
    let flags = 1 | if flags == 0 { 4 } else { flags };
    let mut m = (attrs.len() as u32 + 20).to_ne_bytes().to_vec();
    m.extend([family.to_ne_bytes(), flags.to_ne_bytes()].concat());
    m.extend([0; 8]);
    m.extend([cmd, 1, 0, 0]);
    m.extend(attrs);
    if unsafe { libc::send(fd.as_raw_fd(), m.as_ptr().cast(), m.len(), 0) } < 0 {
        return Err(Error::last_os_error());
    }
    let (mut all, mut buf) = (Vec::new(), vec![0u8; 32768]);
    loop {
        let n = unsafe { libc::recv(fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len(), 0) };
        if n < 0 {
            return Err(Error::last_os_error());
        }
        match split(&buf[..n as usize], &mut all) {
            Some(0) => return Ok(all),
            Some(e) => return Err(Error::from_raw_os_error(e)),
            None => {}
        }
    }
}

impl Nfc {
    pub fn open() -> Result<Nfc> {
        let fd = unsafe { libc::socket(libc::AF_NETLINK, libc::SOCK_RAW | libc::SOCK_CLOEXEC, libc::NETLINK_GENERIC) };
        if fd < 0 {
            return Err(Error::last_os_error());
        }
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        // Switching on can include loading firmware.
        let limit = libc::timeval { tv_sec: 15, tv_usec: 0 };
        unsafe { libc::setsockopt(fd.as_raw_fd(), libc::SOL_SOCKET, libc::SO_RCVTIMEO, (&raw const limit).cast(), size_of_val(&limit) as u32) };
        let gone = || Error::from_raw_os_error(libc::ENODEV);
        let r = ask(&fd, 0x10, GET_FAMILY, 0, &attr(FAMILY_NAME, b"nfc\0"))?;
        let family = r.first().and_then(|m| find(m, FAMILY_ID)).and_then(|v| Some(u16::from_ne_bytes(v.try_into().ok()?))).ok_or_else(gone)?;
        let all = ask(&fd, family, GET_DEVICE, DUMP, &[])?;
        let d = all.first().ok_or_else(gone)?;
        let n = |k| find(d, k).and_then(|v| u32_at(v, 0));
        let powered = find(d, POWERED).is_some_and(|v| v.first() == Some(&1));
        Ok(Nfc { dev: n(INDEX).ok_or_else(gone)?, protocols: n(PROTOCOLS).unwrap_or(0), powered, fd, family })
    }
    fn tell(&self, cmd: u8, more: &[u8]) -> Result<()> {
        ask(&self.fd, self.family, cmd, 0, &[&attr(INDEX, &self.dev.to_ne_bytes()), more].concat()).map(|_| ())
    }
    /// Switch on and look for cards.
    pub fn start(&self) -> Result<()> {
        if !self.powered {
            self.tell(DEV_UP, &[])?;
        }
        self.tell(START_POLL, &attr(PROTOCOLS, &self.protocols.to_ne_bytes()))
    }
    /// Fails if the chip had stopped looking by itself.
    pub fn stop(&self) -> Result<()> {
        self.tell(STOP_POLL, &[])
    }
    pub fn off(&self) {
        let _ = self.stop();
        if !self.powered {
            let _ = self.tell(DEV_DOWN, &[]);
        }
    }
    /// Protocol masks of the cards in the field. No number or content is read from them.
    pub fn targets(&self) -> Vec<u32> {
        let r = ask(&self.fd, self.family, GET_TARGET, DUMP, &attr(INDEX, &self.dev.to_ne_bytes())).unwrap_or_default();
        r.iter().filter_map(|m| find(m, PROTOCOLS).and_then(|v| u32_at(v, 0))).collect()
    }
}

#[cfg(test)]
mod check {
    use super::*;

    #[test]
    fn messages() {
        let mut attrs = attr(2, b"nfc0\0");
        attrs.extend(attr(PROTOCOLS, &0x5eu32.to_ne_bytes()));
        assert_eq!(attrs.len(), 20);
        assert_eq!(find(&attrs, PROTOCOLS).and_then(|v| u32_at(v, 0)), Some(0x5e));
        assert_eq!(find(&attrs, 9), None);
        assert_eq!(cards(0x5e), ["Jewel", "MIFARE", "FeliCa", "ISO 14443 A", "ISO 14443 B"]);
        let msg = |kind: u16, body: &[u8]| [&(16 + body.len() as u32).to_ne_bytes()[..], &kind.to_ne_bytes(), &[0; 10], body].concat();
        let mut out = Vec::new();
        assert_eq!(split(&msg(30, &[&[0; 4][..], &attrs].concat()), &mut out), None);
        assert_eq!(out, [attrs]);
        assert_eq!(split(&msg(2, &(-16i32).to_ne_bytes()), &mut out), Some(16));
        assert_eq!(split(&msg(3, &[0; 4]), &mut out), Some(0));
        // A cut message ends the reading instead of a crash.
        assert_eq!(split(&[200, 0, 0, 0, 30, 0], &mut out), None);
    }
}

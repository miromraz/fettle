//! Client for the Qualcomm Sensor Core, the DSP that owns the sensors on most Snapdragon phones.
//! Talks QMI service 400 over QRTR sockets; the payload is protobuf. Message layouts follow
//! libssc (GPL-3.0-or-later), https://codeberg.org/DylanVanAssche/libssc
use crate::sys;
use std::collections::HashMap;
use std::io;
use std::mem::size_of;
use std::time::{Duration, Instant};

const AF_QIPCRTR: i32 = 42;
const SERVICE: u32 = 400;
const LOOKUP: Uid = (0xabab_abab_abab_abab, 0xabab_abab_abab_abab);

const REQ_ATTRIBUTES: u32 = 1;
const REQ_DISABLE: u32 = 10;
const REQ_SUID: u32 = 512;
const REQ_CONTINUOUS: u32 = 513;
const REQ_ON_CHANGE: u32 = 514;
const RESP_ATTRIBUTES: u32 = 128;
const RESP_SUID: u32 = 768;
const EVENT_PROXIMITY: u32 = 769;
const EVENT: u32 = 1025;

type Uid = (u64, u64);

// --- protobuf ---

fn varint(b: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        b.push(v as u8 | 0x80);
        v >>= 7;
    }
    b.push(v as u8);
}
fn put_int(b: &mut Vec<u8>, field: u64, v: u64) {
    varint(b, field << 3);
    varint(b, v);
}
fn put_f32(b: &mut Vec<u8>, field: u64, bits: u32) {
    varint(b, field << 3 | 5);
    b.extend(bits.to_le_bytes());
}
fn put_bytes(b: &mut Vec<u8>, field: u64, v: &[u8]) {
    varint(b, field << 3 | 2);
    varint(b, v.len() as u64);
    b.extend(v);
}
fn uid_bytes(u: Uid) -> Vec<u8> {
    let mut b = vec![1 << 3 | 1];
    b.extend(u.0.to_le_bytes());
    b.push(2 << 3 | 1);
    b.extend(u.1.to_le_bytes());
    b
}

#[derive(Debug, PartialEq)]
enum Val<'a> {
    Int(u64),
    Bytes(&'a [u8]),
    F32(f32),
}

/// (field number, value) of every field. Stops at the first malformed byte.
fn fields(mut p: &[u8]) -> Vec<(u64, Val<'_>)> {
    fn var(p: &mut &[u8]) -> Option<u64> {
        let mut v = 0;
        for shift in (0..64).step_by(7) {
            let (&c, rest) = p.split_first()?;
            *p = rest;
            v |= ((c & 0x7f) as u64) << shift;
            if c & 0x80 == 0 {
                return Some(v);
            }
        }
        None
    }
    fn take<'a>(p: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
        let (a, b) = p.split_at_checked(n)?;
        *p = b;
        Some(a)
    }
    fn one<'a>(p: &mut &'a [u8]) -> Option<(u64, Val<'a>)> {
        let key = var(p)?;
        let v = match key & 7 {
            0 => Val::Int(var(p)?),
            1 => Val::Int(u64::from_le_bytes(take(p, 8)?.try_into().unwrap())),
            2 => {
                let n = var(p)?;
                Val::Bytes(take(p, n.try_into().ok()?)?)
            }
            5 => Val::F32(f32::from_le_bytes(take(p, 4)?.try_into().unwrap())),
            _ => return None,
        };
        Some((key >> 3, v))
    }
    let mut out = Vec::new();
    while !p.is_empty() {
        let Some(f) = one(&mut p) else { break };
        out.push(f);
    }
    out
}

fn parse_uid(b: &[u8]) -> Uid {
    let mut u = (0, 0);
    for f in fields(b) {
        match f {
            (1, Val::Int(v)) => u.0 = v,
            (2, Val::Int(v)) => u.1 = v,
            _ => {}
        }
    }
    u
}

/// Numbers of a measurement: a repeated float in field 1, or the integers of a proximity report.
fn numbers(b: &[u8]) -> Vec<f32> {
    let mut v = Vec::new();
    for f in fields(b) {
        match f {
            (1, Val::F32(x)) => v.push(x),
            (1, Val::Bytes(p)) => v.extend(p.as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c))),
            (1 | 2, Val::Int(x)) if v.len() < 2 => v.push(x as f32),
            _ => {}
        }
    }
    v
}

/// QMI request 0x20: the protobuf in TLV 1, and large reports asked for in TLV 0x10.
fn qmi(txn: u16, pb: &[u8]) -> Vec<u8> {
    let mut b = vec![0];
    for v in [txn, 0x20, (3 + 2 + pb.len() + 4) as u16] {
        b.extend(v.to_le_bytes());
    }
    b.push(1);
    b.extend((pb.len() as u16 + 2).to_le_bytes());
    b.extend((pb.len() as u16).to_le_bytes());
    b.extend(pb);
    b.extend([0x10, 1, 0, 1]);
    b
}

/// The protobuf inside a QMI indication.
fn indication(d: &[u8]) -> Option<&[u8]> {
    let le = |i: usize| Some(u16::from_le_bytes([*d.get(i)?, *d.get(i + 1)?]) as usize);
    if *d.first()? != 4 || !matches!(le(3)?, 0x21 | 0x22) {
        return None;
    }
    let mut p = 7;
    while let (Some(&t), Some(len)) = (d.get(p), le(p + 1)) {
        if t == 2 && len >= 2 {
            return d.get(p + 5..p + 5 + le(p + 3)?);
        }
        p += 3 + len;
    }
    None
}

// --- socket ---

#[repr(C)]
#[derive(Clone, Copy)]
struct Addr {
    family: u16,
    node: u32,
    port: u32,
}

struct Socket(i32);
impl Drop for Socket {
    fn drop(&mut self) {
        unsafe { libc::close(self.0) };
    }
}

impl Socket {
    fn new() -> io::Result<Socket> {
        match unsafe { libc::socket(AF_QIPCRTR, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0) } {
            -1 => Err(io::Error::last_os_error()),
            fd => Ok(Socket(fd)),
        }
    }
    fn recv(&self, buf: &mut [u8], ms: i32) -> io::Result<usize> {
        let mut p = libc::pollfd { fd: self.0, events: libc::POLLIN, revents: 0 };
        if unsafe { libc::poll(&mut p, 1, ms) } <= 0 {
            return Err(io::ErrorKind::TimedOut.into());
        }
        match unsafe { libc::recv(self.0, buf.as_mut_ptr().cast(), buf.len(), 0) } {
            -1 => Err(io::Error::last_os_error()),
            n => Ok(n as usize),
        }
    }
}

/// Ask the QRTR name service where the sensor core listens and connect to it.
fn connect() -> Result<Socket, String> {
    let e = |what: &str| format!("{what}: {}", io::Error::last_os_error());
    let s = Socket::new().map_err(|e| format!("no QRTR socket: {e}"))?;
    let mut me = Addr { family: 0, node: 0, port: 0 };
    let mut len = size_of::<Addr>() as u32;
    unsafe { libc::getsockname(s.0, (&raw mut me).cast(), &mut len) };
    // struct qrtr_ctrl_pkt { cmd = NEW_LOOKUP, service, instance, node, port }
    let ask: [u32; 5] = [10, SERVICE, 0, 0, 0];
    let ctrl = Addr { family: AF_QIPCRTR as u16, node: me.node, port: 0xffff_fffe };
    let n = unsafe { libc::sendto(s.0, ask.as_ptr().cast(), 20, 0, (&raw const ctrl).cast(), size_of::<Addr>() as u32) };
    if n < 0 {
        return Err(e("QRTR lookup"));
    }
    let mut buf = [0u8; 64];
    loop {
        let n = s.recv(&mut buf, 2000).map_err(|_| "the sensor core did not answer the lookup".to_string())?;
        let w = |i: usize| u32::from_le_bytes(buf[i * 4..i * 4 + 4].try_into().unwrap());
        if n < 20 || w(0) != 4 {
            continue; // not NEW_SERVER
        }
        if w(1) == 0 && w(3) == 0 {
            return Err("the sensor core service is not running (hexagonrpcd, ADSP)".into());
        }
        let peer = Addr { family: AF_QIPCRTR as u16, node: w(3), port: w(4) };
        let s = Socket::new().map_err(|e| e.to_string())?;
        if unsafe { libc::connect(s.0, (&raw const peer).cast(), size_of::<Addr>() as u32) } < 0 {
            return Err(e("QRTR connect"));
        }
        return Ok(s);
    }
}

#[derive(Clone, Debug, Default)]
pub struct Sensor {
    uid: Uid,
    pub kind: String,
    pub name: String,
    pub vendor: String,
    pub available: bool,
    pub rates: Vec<f32>,
    /// Reports only when the value changes, such as light and proximity.
    pub on_change: bool,
}

pub struct Hub {
    socket: Socket,
    txn: u16,
    buf: Vec<u8>,
}

impl Hub {
    pub fn open() -> Result<Hub, String> {
        Ok(Hub { socket: connect()?, txn: 1, buf: vec![0; 65536] })
    }

    fn send(&mut self, uid: Uid, msg: u32, payload: &[u8]) -> Result<(), String> {
        let (mut config, mut body, mut pb) = (Vec::new(), Vec::new(), Vec::new());
        put_int(&mut config, 1, 1); // for the application processor
        put_int(&mut config, 2, 0); // may wake it
        if !payload.is_empty() {
            put_bytes(&mut body, 2, payload);
        }
        put_bytes(&mut pb, 1, &uid_bytes(uid));
        put_f32(&mut pb, 2, msg);
        put_bytes(&mut pb, 3, &config);
        put_bytes(&mut pb, 4, &body);
        let m = qmi(self.txn, &pb);
        self.txn = self.txn.wrapping_add(1).max(1);
        match unsafe { libc::send(self.socket.0, m.as_ptr().cast(), m.len(), 0) } {
            n if n == m.len() as isize => Ok(()),
            _ => Err(format!("sensor core send: {}", io::Error::last_os_error())),
        }
    }

    /// Messages of one packet: (sensor, message id, payload). Empty after `ms` without one.
    fn recv(&mut self, ms: i32) -> Result<Vec<(Uid, u32, Vec<u8>)>, String> {
        let n = match self.socket.recv(&mut self.buf, ms) {
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::TimedOut => return Ok(vec![]),
            Err(e) => return Err(format!("sensor core: {e}")),
        };
        let Some(pb) = indication(&self.buf[..n]) else { return Ok(vec![]) };
        let (mut uid, mut out) = ((0, 0), Vec::new());
        for f in fields(pb) {
            match f {
                (1, Val::Bytes(b)) => uid = parse_uid(b),
                (2, Val::Bytes(b)) => {
                    let (mut id, mut msg) = (0, Vec::new());
                    for g in fields(b) {
                        match g {
                            (1, Val::F32(v)) => id = v.to_bits(),
                            (3, Val::Bytes(m)) => msg = m.to_vec(),
                            _ => {}
                        }
                    }
                    out.push((uid, id, msg));
                }
                _ => {}
            }
        }
        Ok(out)
    }

    /// Every sensor of one kind, or of all kinds when `kind` is empty, with its attributes.
    pub fn sensors(&mut self, kinds: &[&str]) -> Result<Vec<Sensor>, String> {
        for kind in kinds {
            let mut q = Vec::new();
            put_bytes(&mut q, 1, kind.as_bytes());
            put_int(&mut q, 2, 0);
            put_int(&mut q, 3, u64::from(!kind.is_empty())); // the default one only
            self.send(LOOKUP, REQ_SUID, &q)?;
        }
        let mut found: HashMap<Uid, Sensor> = HashMap::new();
        let mut asked = 0;
        let mut quiet = Instant::now();
        // The core answers within a few milliseconds; half a second of silence is the end.
        while quiet.elapsed() < Duration::from_millis(500) {
            sys::checkpoint();
            for (uid, id, msg) in self.recv(100)? {
                quiet = Instant::now();
                if uid == LOOKUP && id == RESP_SUID {
                    for f in fields(&msg) {
                        if let (2, Val::Bytes(b)) = f {
                            let u = parse_uid(b);
                            if found.insert(u, Sensor { uid: u, ..Default::default() }).is_none() {
                                self.send(u, REQ_ATTRIBUTES, &[0x10, 0])?;
                                asked += 1;
                            }
                        }
                    }
                } else if let (RESP_ATTRIBUTES, Some(s)) = (id, found.get_mut(&uid)) {
                    attributes(&msg, s);
                    asked -= 1;
                }
            }
            if asked == 0 && !found.is_empty() && kinds.len() == found.len() {
                break;
            }
        }
        let mut v: Vec<Sensor> = found.into_values().filter(|s| !s.kind.is_empty()).collect();
        v.sort_by(|a, b| a.kind.cmp(&b.kind));
        Ok(v)
    }

    /// Start a sensor at the lowest rate that is at least `hz`.
    pub fn start(&mut self, s: &Sensor, hz: f32) -> Result<f32, String> {
        if s.on_change || s.rates.is_empty() {
            self.send(s.uid, REQ_ON_CHANGE, &[])?;
            return Ok(0.0);
        }
        let max = s.rates.iter().copied().fold(0.0, f32::max);
        let rate = s.rates.iter().copied().filter(|r| *r >= hz).fold(max, f32::min);
        let mut p = Vec::new();
        put_f32(&mut p, 1, rate.to_bits());
        self.send(s.uid, REQ_CONTINUOUS, &p)?;
        Ok(rate)
    }

    pub fn stop(&mut self, s: &Sensor) {
        let _ = self.send(s.uid, REQ_DISABLE, &[]);
    }

    /// Measurements that arrived within `ms`: (index into `of`, numbers).
    pub fn poll(&mut self, of: &[Sensor], ms: i32) -> Result<Vec<(usize, Vec<f32>)>, String> {
        let msgs = self.recv(ms)?;
        Ok(msgs
            .into_iter()
            .filter(|(_, id, _)| matches!(*id, EVENT | EVENT_PROXIMITY))
            .filter_map(|(u, _, m)| Some((of.iter().position(|s| s.uid == u)?, numbers(&m))))
            .filter(|(_, v)| !v.is_empty() && v.iter().all(|x| x.is_finite()))
            .collect())
    }
}

fn attributes(msg: &[u8], s: &mut Sensor) {
    for f in fields(msg) {
        let (1, Val::Bytes(attr)) = f else { continue };
        let (mut id, mut values) = (u64::MAX, Vec::new());
        for g in fields(attr) {
            match g {
                (1, Val::Int(v)) => id = v,
                (2, Val::Bytes(a)) => {
                    values = fields(a).into_iter().filter_map(|(_, v)| if let Val::Bytes(b) = v { Some(b) } else { None }).collect()
                }
                _ => {}
            }
        }
        let first = values.first().map(|b| fields(b)).unwrap_or_default();
        let text = || match first.first() {
            Some((2, Val::Bytes(b))) => String::from_utf8_lossy(b).trim_end_matches('\0').to_string(),
            _ => String::new(),
        };
        let int = || match first.first() {
            Some((_, Val::Int(v))) => *v,
            _ => 0,
        };
        match id {
            0 => s.name = text(),
            1 => s.vendor = text(),
            2 => s.kind = text(),
            3 => s.available = int() != 0,
            6 => {
                s.rates = values.iter().flat_map(|b| fields(b)).filter_map(|(n, v)| match v {
                    Val::F32(r) if n == 3 && r > 0.0 => Some(r),
                    _ => None,
                }).collect()
            }
            16 => s.on_change = int() == 1,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn protobuf_round_trip() {
        let mut b = Vec::new();
        put_int(&mut b, 3, 300);
        put_f32(&mut b, 1, 9.81f32.to_bits());
        put_bytes(&mut b, 2, b"gyro");
        assert_eq!(fields(&b), [(3, Val::Int(300)), (1, Val::F32(9.81)), (2, Val::Bytes(b"gyro"))]);
        assert_eq!(parse_uid(&uid_bytes((7, u64::MAX))), (7, u64::MAX));
        assert!(fields(&[0x12, 0xff]).is_empty(), "a truncated length must not panic");
    }
    #[test]
    fn measurements_packed_or_not() {
        let mut a = Vec::new();
        [1f32, 2.0, 3.0].iter().for_each(|x| put_f32(&mut a, 1, x.to_bits()));
        put_int(&mut a, 2, 3); // accuracy, not a number of the measurement
        assert_eq!(numbers(&a), [1.0, 2.0, 3.0]);
        let mut p = Vec::new();
        put_bytes(&mut p, 1, &[1f32, 2.0].iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<_>>());
        assert_eq!(numbers(&p), [1.0, 2.0]);
        let mut near = Vec::new();
        put_int(&mut near, 1, 1);
        put_int(&mut near, 2, 5);
        put_int(&mut near, 3, 3);
        assert_eq!(numbers(&near), [1.0, 5.0]);
    }
    #[test]
    fn indication_finds_the_payload() {
        let mut d = vec![4, 1, 0, 0x22, 0, 9, 0, 0x02, 6, 0, 4, 0];
        d.extend(b"abcd");
        assert_eq!(indication(&d), Some(&b"abcd"[..]));
        assert_eq!(indication(&d[..12]), None);
        assert_eq!(indication(&[]), None);
    }
}

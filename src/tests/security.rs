use crate::sys::{self, Bus::System, read};
use crate::{Ctx, Kind, R, Test, fail, skip, warn};
use std::io::{BufRead, BufReader};
use std::os::fd::AsRawFd;
use std::process::Stdio;

pub const TESTS: &[Test] = &[
    Test::new("security.reader", "Fingerprint reader", 3, reader, "Checks that the reader has a driver and is offered to the lock screen.").part("fingerprint"),
    Test::new("security.finger", "Fingerprint match", 40, finger, "Asks for an enrolled finger. Passes if it is recognised.").part("fingerprint").kind(Kind::Hands),
    Test::new("security.tee", "Secure world", 1, tee, "Checks that the protected system beside Linux answers to its driver."),
    Test::new("security.crypto", "Encryption hardware", 2, crypto, "Lists the encryption that the processor, the crypto engine and the storage controller offer."),
    Test::new("security.titan", "Security chip", 1, titan, "Asks the separate security chip for its state. Passes if the answer arrives intact. Nothing in the chip is changed.").part("titan").needs(&["/dev/citadel"]),
];

const F: &str = "net.reactivated.Fprint";

fn device(c: &Ctx) -> Result<String, crate::Stop> {
    let v = sys::call(System, F, "/net/reactivated/Fprint/Manager", "net.reactivated.Fprint.Manager", "GetDevices", &[]).map_err(|e| format!("The fingerprint service does not answer: {e}"))?;
    v[0].as_array().and_then(|a| a.first()?.as_str().map(String::from)).ok_or_else(|| c.absent("No fingerprint reader is offered to apps"))
}

fn reader(c: &Ctx) -> R {
    let d = device(c)?;
    let g = |p: &str| sys::prop(System, F, &d, "net.reactivated.Fprint.Device", p).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
    c.read("Name", g("name"));
    c.read("Use", g("scan-type"));
    let me = sys::call(System, F, &d, "net.reactivated.Fprint.Device", "ListEnrolledFingers", &["s", ""]);
    let n = me.ok().and_then(|v| v[0].as_array().map(|a| a.len())).unwrap_or(0);
    c.read("Enrolled fingers", n.to_string());
    warn!("{} is ready, {n} fingers enrolled. No finger was read", g("name"))
}

fn finger(c: &Ctx) -> R {
    device(c)?;
    if !sys::which("fprintd-verify") {
        skip!("fprintd-verify is not installed (package fprintd)");
    }
    let mut p = sys::spawn(&["fprintd-verify"], Stdio::null(), Stdio::piped(), Stdio::piped()).map_err(|e| e.to_string())?;
    let out = p.0.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || BufReader::new(out).lines().map_while(Result::ok).for_each(|l| { let _ = tx.send(l); }));
    c.step("Put an enrolled finger on the reader");
    let mut last = String::new();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(35);
    while std::time::Instant::now() < end {
        sys::checkpoint();
        match rx.recv_timeout(std::time::Duration::from_millis(200)) {
            Ok(l) if l.contains("verify-match") => return Ok("The finger was recognised".into()),
            Ok(l) if l.contains("verify-no-match") => fail!("The finger was read but not recognised"),
            Ok(l) if l.contains("verify-") => {
                c.step("Read badly. Try again");
                last = l;
            }
            Ok(l) => last = l,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(_) => break,
        }
    }
    if last.contains("no fingers") || last.contains("NoEnrolledPrints") {
        skip!("No finger is enrolled. Add one in the settings first");
    }
    skip!("No finger was read. {last}")
}

fn tee(c: &Ctx) -> R {
    let drivers = ["qcom_scm", "qcom_qseecom", "qcom-qseecom", "optee", "arm-ffa"];
    let mut found: Vec<String> = sys::list("/sys/class/tee", "tee").iter().map(|p| format!("{} ({})", sys::name(p), read(p.join("implementation_id")).unwrap_or_default())).collect();
    for bus in ["platform", "auxiliary"] {
        for d in sys::list(format!("/sys/bus/{bus}/devices"), "") {
            if let Some(n) = sys::driver(&d).filter(|n| drivers.iter().any(|x| n.contains(x))) {
                found.push(format!("{} ({n})", sys::name(&d)));
            }
        }
    }
    for x in &found {
        c.read("Interface", x.as_str());
    }
    if found.is_empty() {
        skip!("Linux sees no secure world");
    }
    Ok(format!("{} interfaces answer. No protected program was started", found.len()))
}

fn crypto(c: &Ctx) -> R {
    let cpu = read("/proc/cpuinfo").unwrap_or_default();
    let flags: Vec<&str> = cpu.lines().find(|l| l.starts_with("Features") || l.starts_with("flags")).map(|l| l.split_whitespace().filter(|f| ["aes", "pmull", "sha1", "sha2", "sha512", "crc32", "sha_ni"].contains(f)).collect()).unwrap_or_default();
    c.read("Processor", if flags.is_empty() { "none".into() } else { flags.join(", ") });
    let all = read("/proc/crypto").unwrap_or_default();
    let engine: Vec<&str> = all.lines().filter(|l| l.starts_with("driver")).filter_map(|l| l.split(": ").nth(1)).filter(|d| ["qce", "-ce-", "mtk", "caam", "safexcel"].iter().any(|k| d.contains(k)) && !d.ends_with("-ce") || d.ends_with("-qce")).collect();
    c.read("Crypto engine", if engine.is_empty() { "no driver".into() } else { format!("{} methods", engine.len()) });
    let slots = sys::list("/sys/block", "sd").into_iter().chain(sys::list("/sys/block", "mmcblk")).find_map(|b| read(b.join("queue/crypto/num_keyslots")));
    c.read("Storage controller", slots.clone().map_or("no inline encryption".into(), |s| format!("{s} keys at a time")));
    if !flags.contains(&"aes") && slots.is_none() && engine.is_empty() {
        fail!("Everything is encrypted in software");
    }
    let mut parts = vec![format!("processor ({})", flags.join(", "))];
    if !engine.is_empty() {
        parts.push("crypto engine".into());
    }
    if let Some(s) = slots {
        parts.push(format!("storage controller with {s} keys"));
    }
    Ok(format!("Available: {}", parts.join(", ")))
}

fn titan(c: &Ctx) -> R {
    let dev = sys::list("/sys/bus/spi/devices", "").into_iter().find(|d| read(d.join("of_node/compatible")).is_some_and(|x| x.contains("citadel") || x.contains("h1") || x.contains("cr50") || x.contains("titan")));
    match dev.and_then(|d| sys::driver(&d)) {
        Some(d) => {
            c.read("Driver", d.as_str());
            let Ok(chip) = std::fs::File::options().read(true).write(true).open("/dev/citadel0") else {
                warn!("Has a driver ({d}), but no device to ask it through")
            };
            let t = std::time::Instant::now();
            // A record can be damaged on the way. Google's library asks up to five times as well.
            let version = (0..4).find_map(|_| titan_state(&chip).ok()).map_or_else(|| titan_state(&chip), Ok).map_err(|e| format!("The security chip has a driver, but {e}"))?;
            c.read("Protocol", version.to_string());
            Ok(format!("Answers after {} ms, checksum correct", t.elapsed().as_millis()))
        }
        None => Err(c.absent("No driver for the security chip")),
    }
}

/// Reads the state of the chip's first program, as Google's libnos does, and gives the protocol version. A pure read.
fn titan_state(chip: &std::fs::File) -> Result<u16, String> {
    const READ_STATE: u32 = 1 << 31 | 1 << 30;
    let mut b = [0u8; 255];
    // struct citadel_ioc_tpm_datagram: u64 buffer, u32 length, u32 command
    let mut arg = [b.as_mut_ptr() as u64, (READ_STATE as u64) << 32 | b.len() as u64];
    let sent = sys::wait(2.0, || {
        // CITADEL_IOC_TPM_DATAGRAM = _IOW('c', 1, struct citadel_ioc_tpm_datagram)
        let r = unsafe { libc::ioctl(chip.as_raw_fd(), 0x4010_6301u32 as _, arg.as_mut_ptr()) };
        let e = std::io::Error::last_os_error();
        // It sleeps between commands and needs a moment to wake.
        (r >= 0 || !matches!(e.raw_os_error(), Some(libc::EAGAIN | libc::EBUSY))).then_some(if r < 0 { Err(e) } else { Ok(()) })
    });
    sent.ok_or("it does not wake up")?.map_err(|e| format!("it does not answer: {e}"))?;
    titan_answer(&b).ok_or("its answer is damaged".into())
}

/// Version from a state record: u32 state, then u16 reply length, record length, version, flags, checksum, reply checksum.
fn titan_answer(b: &[u8]) -> Option<u16> {
    let at = |i: usize| Some(u16::from_le_bytes([*b.get(i)?, *b.get(i + 1)?]));
    let mut record = b.get(..at(6)? as usize).filter(|r| r.len() >= 16)?.to_vec();
    record[12..14].fill(0);
    (crc16(&record) == at(12)?).then_some(at(8)?)
}

/// The variant of Google's firmware: polynomial 0x8005 with a reflected table, but shifted forwards.
fn crc16(data: &[u8]) -> u16 {
    data.iter().fold(0, |crc: u16, b| {
        let first = (crc >> 8) ^ *b as u16;
        (0..8).fold(first, |c, _| if c & 1 == 1 { c >> 1 ^ 0xa001 } else { c >> 1 }) ^ crc << 8
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn titan_checksum() {
        assert_eq!(crc16(b"123456789"), 0x9540);
        let mut b = vec![0u8; 255];
        b[6] = 16;
        b[8] = 1;
        let crc = crc16(&b[..16]).to_le_bytes();
        b[12..14].copy_from_slice(&crc);
        assert_eq!(titan_answer(&b), Some(1));
        b[0] ^= 1;
        assert_eq!(titan_answer(&b), None);
        assert_eq!(titan_answer(&[0; 255]), None);
    }
}

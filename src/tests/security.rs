use crate::sys::{self, Bus::System, read};
use crate::{Ctx, Kind, R, Test, fail, skip, warn};
use std::io::{BufRead, BufReader};
use std::process::Stdio;

pub const TESTS: &[Test] = &[
    Test::new("security.reader", "Fingerprint reader", 3, reader, "Checks that the reader has a driver and is offered to the lock screen.").part("fingerprint"),
    Test::new("security.finger", "Fingerprint match", 40, finger, "Asks for an enrolled finger. Passes if it is recognised.").part("fingerprint").kind(Kind::Hands),
    Test::new("security.tee", "Secure world", 1, tee, "Checks that the protected system beside Linux answers to its driver."),
    Test::new("security.crypto", "Encryption hardware", 2, crypto, "Lists the encryption that the processor, the crypto engine and the storage controller offer."),
    Test::new("security.titan", "Security chip", 1, titan, "Checks for a driver for the separate security chip.").part("titan"),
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
            warn!("Has a driver ({d}). No command was sent to it")
        }
        None => Err(c.absent("No driver for the security chip")),
    }
}

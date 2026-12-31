use crate::sys::{self, num, read};
use crate::{Ctx, Kind, R, Test, fail, skip, warn};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::time::Instant;

const LOGS: &[&str] = &["ufs", "mmc", "sd card", "i/o error", "btrfs", "ext4", "f2fs", "msdc"];

pub const TESTS: &[Test] = &[
    Test::new("storage.disk", "Storage", 10, disk, "Writes 256 MB, reads them back from the chip and compares every byte. Measures both speeds. The file is deleted.").logs(LOGS),
    Test::new("storage.link", "Storage connection", 3, link, "Reads from the storage chip for two seconds and checks how fast the connection to it runs. Passes if it uses the fastest mode of its kind. Nothing is written.").root().logs(LOGS),
    Test::new("storage.wear", "Storage wear", 1, wear, "Reads how much of its life the storage chip has used. Passes while it reports no warning."),
    Test::new("storage.card", "Memory card", 2, card, "Checks the card slot and reads from an inserted card. Nothing is written to it.").part("sd").logs(LOGS),
    Test::new("storage.usb", "USB to a computer", 1, usb, "Checks that a connected computer sees the phone, and how fast the link is."),
    Test::new("storage.host", "USB devices", 40, host, "Waits for you to plug in a USB stick, mouse or hub with an adapter. Passes when it is recognised.").kind(Kind::Hands),
];

/// Memory aligned to 4096 bytes, as direct I/O needs.
#[repr(align(4096))]
#[derive(Clone)]
struct Page([u8; 4096]);

fn disk(c: &Ctx) -> R {
    const MB: usize = 256;
    let dir = crate::store::dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join("disk-test");
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    let cpath = std::ffi::CString::new(dir.to_string_lossy().as_bytes()).unwrap();
    unsafe { libc::statvfs(cpath.as_ptr(), &mut s) };
    let mut kind: libc::statfs = unsafe { std::mem::zeroed() };
    unsafe { libc::statfs(cpath.as_ptr(), &mut kind) };
    if kind.f_type as i64 == libc::TMPFS_MAGIC {
        skip!("The folder for results is in memory, not on the storage chip");
    }
    let free = (s.f_bavail as u64 * s.f_frsize as u64) >> 20;
    c.read("Free", format!("{:.1} GB", free as f64 / 1024.0));
    if free < 4 * MB as u64 {
        skip!("Only {free} MB are free. The test needs {}", 4 * MB);
    }
    let _rm = sys::Guard(|| { let _ = std::fs::remove_file(&path); });
    // Numbers that a compressing file system cannot shrink.
    let mut x = 0x9e37_79b9_7f4a_7c15u64;
    let mut block = vec![Page([0; 4096]); 1024];
    for w in block.iter_mut().flat_map(|p| p.0.chunks_exact_mut(8)) {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        w.copy_from_slice(&x.to_le_bytes());
    }
    let bytes = |b: &mut Vec<Page>| unsafe { std::slice::from_raw_parts_mut(b.as_mut_ptr().cast::<u8>(), b.len() * 4096) };
    c.step("Writing");
    let direct = |w: bool| {
        let open = |flags| {
            let mut o = OpenOptions::new();
            if w { o.write(true).create(true).truncate(true) } else { o.read(true) };
            o.custom_flags(flags).open(&path)
        };
        open(libc::O_DIRECT).or_else(|_| open(0))
    };
    let mut f = direct(true).map_err(|e| format!("Cannot create a file: {e}"))?;
    let t = Instant::now();
    for i in 0..MB / 4 {
        block[0].0[..8].copy_from_slice(&(i as u64).to_le_bytes());
        f.write_all(bytes(&mut block)).map_err(|e| format!("Writing failed after {} MB: {e}", i * 4))?;
        sys::checkpoint();
    }
    f.sync_all().map_err(|e| format!("The storage did not confirm the data: {e}"))?;
    let write = MB as f64 / t.elapsed().as_secs_f64();
    unsafe { libc::posix_fadvise(f.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) };
    drop(f);
    c.step("Reading back");
    let mut f = direct(false).map_err(|e| e.to_string())?;
    let mut got = vec![Page([0; 4096]); 1024];
    let (mut busy, mut bad) = (0.0, 0);
    for i in 0..MB / 4 {
        let t = Instant::now();
        f.read_exact(bytes(&mut got)).map_err(|e| format!("Reading failed after {} MB: {e}", i * 4))?;
        busy += t.elapsed().as_secs_f64();
        block[0].0[..8].copy_from_slice(&(i as u64).to_le_bytes());
        bad += usize::from(bytes(&mut got) != bytes(&mut block));
        sys::checkpoint();
    }
    let read_speed = MB as f64 / busy;
    c.read("Write", format!("{write:.0} MB/s"));
    c.read("Read", format!("{read_speed:.0} MB/s"));
    if bad > 0 {
        fail!("{bad} of {} blocks came back changed", MB / 4);
    }
    Ok(format!("256 MB came back unchanged. Writes {write:.0}, reads {read_speed:.0} MB/s"))
}

fn link(c: &Ctx) -> R {
    // Keep the chip busy: it slows its connection down at rest.
    let ufs = sys::list("/sys/bus/platform/devices", "").into_iter().find(|d| d.join("power_info/gear").exists());
    let disk = if ufs.is_some() { "sda" } else { "mmcblk0" };
    let mut f = OpenOptions::new().read(true).custom_flags(libc::O_DIRECT).open(format!("/dev/{disk}")).map_err(|e| format!("Cannot read {disk}: {e}"))?;
    let mut buf = vec![Page([0; 4096]); 1024];
    let bytes = unsafe { std::slice::from_raw_parts_mut(buf.as_mut_ptr().cast::<u8>(), buf.len() * 4096) };
    let state = || -> Vec<(&str, String)> {
        match &ufs {
            Some(d) => ["gear", "lane", "rate", "mode"].iter().map(|k| (*k, read(d.join("power_info").join(k)).unwrap_or_default())).collect(),
            None => {
                let ios = read("/sys/kernel/debug/mmc0/ios").unwrap_or_default();
                let get = |k: &str| ios.lines().find(|l| l.starts_with(k)).and_then(|l| l.split_once(':')).map(|x| x.1.trim().to_string()).unwrap_or_default();
                vec![("timing", get("timing spec")), ("clock", get("clock")), ("width", get("bus width"))]
            }
        }
    };
    c.step("Reading");
    let (t, mut n, mut best) = (Instant::now(), 0, state());
    while t.elapsed().as_secs_f64() < 2.0 {
        f.read_exact(bytes).map_err(|e| format!("Reading failed after {} MB: {e}", n * 4))?;
        n += 1;
        if n % 16 == 0 {
            best = best.max(state());
        }
        sys::checkpoint();
    }
    let speed = n as f64 * 4.0 / t.elapsed().as_secs_f64();
    for (k, v) in &best {
        c.read(*k, v.as_str());
    }
    c.read("Read", format!("{speed:.0} MB/s"));
    let g = |k: &str| best.iter().find(|x| x.0 == k).map_or("", |x| x.1.as_str());
    let (good, what) = if ufs.is_some() {
        (g("gear") >= "HS_GEAR3" && g("mode").starts_with("FAST"), format!("UFS {} {}, {} lane", g("gear").replace("HS_GEAR", "high-speed gear "), g("rate").replace("HS_RATE_", "series "), g("lane")))
    } else if g("timing").is_empty() {
        skip!("The kernel does not show the mode of the storage connection. It reads {speed:.0} MB/s");
    } else {
        (g("timing").contains("HS400"), format!("eMMC {}", g("timing").split_once('(').map_or(g("timing"), |x| x.1).trim_end_matches(')')))
    };
    if !good {
        warn!("{what}: not the fastest mode. Reads {speed:.0} MB/s");
    }
    Ok(format!("{what}, reads {speed:.0} MB/s"))
}

fn wear(c: &Ctx) -> R {
    let hex = |v: String| i64::from_str_radix(v.trim_start_matches("0x"), 16).ok();
    for d in sys::list("/sys/bus/platform/devices", "") {
        let g = |f: &str| read(d.join("health_descriptor").join(f)).and_then(hex);
        let (Some(eol), Some(a)) = (g("eol_info"), g("life_time_estimation_a")) else { continue };
        let b = g("life_time_estimation_b").unwrap_or(0);
        let level = |v: i64| if v == 0 { "unknown".to_string() } else { format!("{}–{}% used", (v - 1) * 10, v * 10) };
        c.read("Fast cells", level(a));
        c.read("Main cells", level(b));
        c.read("Reserve", ["unknown", "normal", "80% used", "90% used"].get(eol as usize).copied().unwrap_or("unknown"));
        if eol > 1 || a.max(b) > 9 {
            warn!("The storage chip is close to the end of its life");
        }
        return Ok(format!("{} of its life, reserve normal", level(a.max(b))));
    }
    for d in sys::list("/sys/class/mmc_host", "mmc").iter().flat_map(|h| sys::list(h, "mmc")) {
        if let Some(l) = read(d.join("life_time")) {
            let v: Vec<i64> = l.split_whitespace().filter_map(|x| hex(x.into())).collect();
            let m = v.iter().copied().max().unwrap_or(0);
            c.read("Life used", format!("up to {}%", m * 10));
            if m > 9 {
                warn!("The storage chip is close to the end of its life");
            }
            return Ok(format!("Up to {}% of its life used", m * 10));
        }
    }
    skip!("The storage chip does not report its wear")
}

fn card(c: &Ctx) -> R {
    let hosts = sys::list("/sys/class/mmc_host", "mmc");
    if hosts.is_empty() {
        return Err(c.absent("No driver for a card slot"));
    }
    let Some(d) = hosts.iter().flat_map(|h| sys::list(h, "mmc")).find(|d| read(d.join("type")).as_deref() == Some("SD")) else { skip!("The slot has a driver. No card is inserted") };
    c.read("Card", read(d.join("name")).unwrap_or_default());
    let Some(b) = sys::list(d.join("block"), "mmcblk").into_iter().next() else { fail!("A card is noticed but offers no storage") };
    let gb = num(b.join("size")).unwrap_or(0) as f64 * 512.0 / 1e9;
    c.read("Size", format!("{gb:.0} GB"));
    let mut buf = vec![0u8; 1 << 20];
    match File::open(format!("/dev/{}", sys::name(&b))).and_then(|mut f| f.read_exact(&mut buf)) {
        Ok(()) => Ok(format!("{gb:.0} GB card answers and can be read")),
        // Raw access is for the disk group; the size came from the card itself.
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => Ok(format!("{gb:.0} GB card answers")),
        Err(e) => fail!("The card cannot be read: {e}"),
    }
}

fn usb(c: &Ctx) -> R {
    let Some(u) = sys::list("/sys/class/udc", "").into_iter().next() else { fail!("No driver for USB to a computer") };
    let g = |f: &str| read(u.join(f)).unwrap_or_default();
    c.read("Controller", sys::name(&u));
    c.read("State", g("state"));
    c.read("Speed", format!("{}, at most {}", g("current_speed"), g("maximum_speed")));
    match g("state").as_str() {
        "configured" if g("current_speed") == "full-speed" => warn!("A computer sees the phone, but only at 12 Mbit/s"),
        "configured" => Ok(format!("A computer sees the phone at {}", g("current_speed"))),
        s => skip!("No computer is connected ({s})"),
    }
}

/// USB devices other than the hubs of the phone itself.
fn attached() -> Vec<(String, String)> {
    sys::list("/sys/bus/usb/devices", "")
        .into_iter()
        .filter(|p| !sys::name(p).starts_with("usb") && !sys::name(p).contains(':'))
        .map(|p| (read(p.join("product")).unwrap_or("USB device".into()), read(p.join("speed")).unwrap_or_default()))
        .collect()
}

fn host(c: &Ctx) -> R {
    let before = attached().len();
    c.step("Plug in a USB device with a USB-C adapter");
    let new = sys::wait(40.0, || attached().into_iter().nth(before));
    let Some((name, speed)) = new else {
        let role = sys::list("/sys/class/typec", "port").first().and_then(|p| read(p.join("data_role"))).unwrap_or_default();
        c.read("Role of the port", sys::chosen(&role));
        if sys::chosen(&role) == "host" {
            fail!("The port switched to host mode, but no device appeared");
        }
        skip!("Nothing was plugged in");
    };
    c.read("Device", name.as_str());
    c.read("Speed", format!("{speed} Mbit/s"));
    Ok(format!("Recognised {name} at {speed} Mbit/s"))
}

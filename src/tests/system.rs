use crate::sys::{self, read};
use crate::{skip, Ctx, R, Test, fail, warn};
use std::collections::BTreeMap;
use std::path::Path;

pub const TESTS: &[Test] = &[
    Test::new("system.boot", "Startup", 2, boot, "Reads how long the last start took and whether every service came up. Passes if no service failed."),
    Test::new("system.log", "Kernel log", 2, log, "Counts the errors the kernel logged since it started, by driver. Passes if there are none."),
    Test::new("system.blocks", "Chip blocks with a driver", 2, blocks, "Compares the hardware the device tree describes with the drivers that took it. Passes if every block that is switched on has a driver."),
    Test::new("system.crash", "Crash records", 2, crash, "Looks for records of earlier kernel crashes and checks that a place to store one is ready.").root(),
    Test::new("system.clock", "Clock chip", 3, clock, "Reads the clock that runs while the phone is off, checks that it advances and compares it with the system time. Passes within 2 seconds."),
    Test::new("system.watchdog", "Watchdog", 1, watchdog, "Checks that the timer that restarts a frozen phone has a driver. It is not started, so this does not prove that a restart works."),
];

fn boot(c: &Ctx) -> R {
    let up = sys::clock_ms(libc::CLOCK_BOOTTIME) / 1000;
    c.read("Kernel", sys::kernel());
    c.read("System", crate::store::os());
    c.read("Running for", format!("{} h {} min", up / 3600, up / 60 % 60));
    let t = sys::run(8.0, &["systemd-analyze", "time"]).out;
    let total = t.lines().next().and_then(|l| l.rsplit_once("= ")).map(|x| x.1.trim().to_string());
    if let Some(l) = t.lines().next() {
        c.read("Startup time", l.trim_start_matches("Startup finished in "));
    }
    let failed = sys::run(8.0, &["systemctl", "--failed", "--plain", "--no-legend", "--no-pager"]);
    let names: Vec<&str> = failed.out.lines().filter_map(|l| l.split_whitespace().next()).collect();
    for n in &names {
        c.read("Failed service", *n);
    }
    if !failed.ok {
        fail!("Could not ask systemd: {}", failed.why());
    }
    if !names.is_empty() {
        warn!("{} failed: {}", if names.len() == 1 { "A service".into() } else { format!("{} services", names.len()) }, names.join(", "));
    }
    Ok(total.map_or("Every service is running".into(), |t| format!("Every service is running. Started in {t}")))
}

/// Device tree nodes that a driver took, with the name of the driver.
pub fn taken() -> std::collections::HashMap<std::path::PathBuf, String> {
    let devices = sys::list("/sys/bus", "").into_iter().flat_map(|b| sys::list(b.join("devices"), ""));
    devices.filter_map(|d| Some((std::fs::canonicalize(d.join("of_node")).ok()?, sys::driver(&d)?))).collect()
}

/// `driver` of a message such as "qcom_camss ac65000.isp: text", or its first word.
fn source(m: &str) -> &str {
    let head = m.split(": ").next().unwrap_or(m);
    let word = head.split_whitespace().next().unwrap_or(m);
    word.trim_end_matches(':').split('[').next().unwrap_or(word)
}

fn log(c: &Ctx) -> R {
    let Some(mut k) = sys::Kmsg::from_boot() else { skip!("The kernel log is not readable for this user") };
    let mut by: BTreeMap<String, (usize, String)> = BTreeMap::new();
    let mut bugs = 0;
    for (level, text) in k.drain() {
        if text.starts_with("WARNING: ") || text.starts_with("BUG: ") || text.contains("Oops") {
            bugs += 1;
        } else if level > 3 {
            continue;
        }
        let e = by.entry(source(&text).to_string()).or_insert((0, text));
        e.0 += 1;
    }
    let total: usize = by.values().map(|v| v.0).sum();
    let mut list: Vec<_> = by.into_iter().collect();
    list.sort_by_key(|(_, (n, _))| std::cmp::Reverse(*n));
    for (who, (n, first)) in &list {
        c.read(format!("{who} · {n}×"), first.as_str());
    }
    if bugs > 0 {
        fail!("{bugs} kernel bug reports and {} other errors", total - bugs);
    }
    match list.first() {
        None => Ok("No errors since the start".into()),
        Some((who, (n, _))) => warn!("{total} errors from {} drivers. Most from {who} ({n})", list.len()),
    }
}

fn blocks(c: &Ctx) -> R {
    // These describe wiring, memory or firmware interfaces and never get a driver of their own.
    const PASSIVE: &[&str] = &["simple-bus", "simple-mfd", "syscon", "mmio-sram", "simple-framebuffer", "arm,armv8-timer", "arm,armv7-timer-mem", "arm,psci", "operating-points", "thermal-zones", "shared-dma-pool", "arm,gic", "interrupt-controller", "arm,armv8-pmuv3", "arm,idle-state", "domain-idle-state", "gpio-leds", "smem", "simple-battery", "pil-reloc-info",
        // Driven by the driver of a neighbour, on purpose: graphics, display and scaler parts.
        "adreno-gmu", "disp-od", "disp-dither", "disp-ufoe", "mdp3-"];
    let (mut bound, mut idle) = (0, Vec::new());
    let mut drivers = std::collections::BTreeSet::new();
    // Power domains and processor cores are entries of the kernel, not hardware that waits for a driver.
    for bus in sys::list("/sys/bus", "").into_iter().filter(|b| !["genpd", "cpu"].contains(&sys::name(b).as_str())) {
        for dev in sys::list(bus.join("devices"), "") {
            let Some(comp) = read(dev.join("of_node/compatible")) else { continue };
            if let Some(d) = sys::driver(&dev) {
                bound += 1;
                drivers.insert(d);
                continue;
            }
            // Part 0 of a SLIMbus chip (maker:product:part:instance) is its control side. The driver of the audio part uses it.
            if sys::name(&bus) == "slimbus" && sys::name(&dev).split(':').nth(2) == Some("0") {
                continue;
            }
            // Class-like children (I2C adapters, SPMI buses) carry the node of a parent that is bound.
            let node = std::fs::canonicalize(dev.join("of_node")).ok();
            let real = std::fs::canonicalize(&dev).unwrap_or(dev.clone());
            let same = |p: &Path| std::fs::canonicalize(p.join("of_node")).ok() == node && sys::driver(p).is_some();
            if real.ancestors().skip(1).take(4).any(same) || comp.split('\0').any(|x| PASSIVE.iter().any(|p| x.contains(p))) {
                continue;
            }
            idle.push((sys::name(&dev), comp.split('\0').next().unwrap_or("").to_string()));
        }
    }
    if bound == 0 {
        crate::skip!("This machine has no device tree");
    }
    let mut kinds: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (dev, comp) in &idle {
        kinds.entry(comp.clone()).or_default().push(dev.clone());
    }
    c.read("With a driver", format!("{bound} blocks, {} different drivers", drivers.len()));
    for (comp, devs) in &kinds {
        c.read(format!("No driver · {comp}"), devs.join(", "));
    }
    if idle.is_empty() {
        return Ok(format!("All {bound} blocks have a driver"));
    }
    warn!("{bound} blocks have a driver, {} do not: {}", idle.len(), kinds.keys().map(|k| k.split_once(',').map_or(k.as_str(), |x| x.1)).collect::<Vec<_>>().join(", "))
}

fn crash(c: &Ctx) -> R {
    let mut dumps = Vec::new();
    for file in ["/sys/fs/pstore", "/var/lib/systemd/pstore"].iter().flat_map(|d| sys::list(d, "")) {
        // The console log of the last run is kept after every restart. It counts only if it ends in a crash.
        let console = sys::name(&file).starts_with("console-");
        let log = std::fs::read(&file).unwrap_or_default();
        if !console || ["Kernel panic", "Internal error", "Unable to handle kernel"].iter().any(|w| String::from_utf8_lossy(&log).contains(w)) {
            dumps.push(file.display().to_string());
        }
    }
    let core = sys::list("/sys/class/devcoredump", "devcd").len();
    let backend = read("/sys/module/pstore/parameters/backend").filter(|b| b != "(null)" && !b.is_empty());
    c.read("Crash storage", backend.clone().unwrap_or("none".into()));
    c.read("Firmware crash dumps", core.to_string());
    for d in &dumps {
        c.read("Record", d.as_str());
    }
    if !dumps.is_empty() {
        warn!("{} crash records are stored", dumps.len());
    }
    match backend {
        Some(b) => Ok(format!("No crash records. Storage is ready ({b})")),
        None => warn!("No crash records, but a crash would leave none: no storage is set up"),
    }
}

fn clock(c: &Ctx) -> R {
    let Some(rtc) = sys::list("/sys/class/rtc", "rtc").into_iter().next() else { fail!("There is no clock chip") };
    c.read("Driver", read(rtc.join("name")).unwrap_or_default());
    let get = || sys::num(rtc.join("since_epoch"));
    let Some(first) = get() else { fail!("The clock chip does not answer") };
    // Catch the moment it ticks: only then is the comparison better than a second.
    let Some(tick) = sys::wait(2.5, || get().filter(|t| *t != first)) else { fail!("The clock chip stands still at {first}") };
    let off = sys::clock_ms(libc::CLOCK_REALTIME) as f64 / 1000.0 - tick as f64;
    c.read("Difference to system time", format!("{off:+.2} s"));
    if tick < 1_500_000_000 {
        warn!("Runs, but does not know the date: it counts from {}. The system time comes from elsewhere", 1970 + tick / 31_556_952);
    }
    if off.abs() > 2.0 {
        warn!("Runs, but is {:.0} s {} the system time", off.abs(), if off > 0.0 { "behind" } else { "ahead of" });
    }
    Ok(format!("Runs and is within {:.2} s of the system time", off.abs()))
}

fn watchdog(c: &Ctx) -> R {
    let Some(w) = sys::list("/sys/class/watchdog", "watchdog").into_iter().next() else { fail!("No watchdog driver. A frozen phone stays frozen") };
    let get = |f: &str| read(w.join(f));
    let who = get("identity").or_else(|| sys::driver(&w.join("device"))).unwrap_or("a watchdog".into());
    c.read("Driver", who.as_str());
    for (label, f) in [("State", "state"), ("Restarts after", "timeout"), ("Cause of the last start", "bootstatus")] {
        if let Some(v) = get(f) {
            c.read(label, if f == "timeout" { format!("{v} s") } else { v });
        }
    }
    Ok(format!("{who} is present{}", get("state").map(|s| format!(", {s}")).unwrap_or_default()))
}

#[cfg(test)]
mod tests {
    #[test]
    fn message_source() {
        assert_eq!(super::source("qcom_camss ac65000.isp: overflow"), "qcom_camss");
        assert_eq!(super::source("Bluetooth: hci0: bad"), "Bluetooth");
        assert_eq!(super::source("msm_dpu ae01000.display-controller: [drm:x] y"), "msm_dpu");
    }
}

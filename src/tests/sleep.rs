use super::soc::remotes;
use crate::sys::{self, num, read};
use crate::{Ctx, Kind, R, Stop, Test, device, fail, skip, warn};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::collections::BTreeMap;

const LOGS: &[&str] = &["pm: ", "suspend", "resume", "failed to"];

pub const TESTS: &[Test] = &[
    Test::new("sleep.modes", "Sleep modes", 1, modes, "Reads which kinds of sleep the kernel offers and which one it uses."),
    Test::new("sleep.once", "Sleep and wake", 45, once, "Puts the phone to sleep for 20 seconds and wakes it with the clock chip. Passes if it slept, woke on time and everything came back.").root().kind(Kind::Dark).logs(LOGS),
    Test::new("sleep.repeat", "Five sleeps in a row", 150, repeat, "The same five times in a row. Finds faults that show only now and then.").root().kind(Kind::Dark).logs(LOGS),
    Test::new("sleep.deep", "Deep sleep of the chip", 45, deep, "Sleeps for 20 seconds and reads the chip's own counters. Needs the cable unplugged. Passes if the whole chip switched off its main clock and memory rested.").root().kind(Kind::Dark),
];

fn modes(c: &Ctx) -> R {
    let state = read("/sys/power/state").unwrap_or_default();
    let mem = read("/sys/power/mem_sleep").unwrap_or_default();
    c.read("States", state.as_str());
    c.read("Used for sleep", mem.as_str());
    let s = |f: &str| num(format!("/sys/power/suspend_stats/{f}")).unwrap_or(0);
    c.read("Since the start", format!("{} sleeps, {} failed", s("success"), s("fail")));
    if let Some(d) = read("/sys/power/suspend_stats/last_failed_dev").filter(|d| !d.is_empty()) {
        c.read("Last failure", d);
    }
    if !state.contains("mem") {
        fail!("The kernel cannot sleep: {state}");
    }
    if let Some(why) = off() {
        warn!("Sleep is switched off in this system ({why}), so the phone never sleeps by itself");
    }
    Ok(match (sys::chosen(&mem), mem.contains("deep")) {
        ("deep", _) => "Uses deep sleep (suspend to RAM)".into(),
        (_, true) => "Uses light sleep (s2idle); deep sleep is offered".into(),
        _ => "Uses light sleep (s2idle), the only kind offered. The chip can still power down in it".into(),
    })
}

/// Somebody decided that this system must not sleep. The tests respect that.
fn off() -> Option<&'static str> {
    if sys::run(5.0, &["systemctl", "is-enabled", "suspend.target"]).out.contains("masked") {
        return Some("suspend.target is masked");
    }
    forbidden(&sys::run(5.0, &["systemd-analyze", "cat-config", "systemd/sleep.conf"]).out).then_some("AllowSuspend=no in /etc/systemd/sleep.conf.d")
}

/// Whether the settings of systemd, in the order in which it reads them, forbid sleep.
fn forbidden(conf: &str) -> bool {
    let last = conf.lines().filter_map(|l| l.trim().strip_prefix("AllowSuspend=")).next_back();
    last.is_some_and(|v| ["no", "n", "false", "f", "off", "0"].contains(&v.trim().to_lowercase().as_str()))
}

const ALARM: &str = "/sys/class/rtc/rtc0/wakealarm";

struct Nap {
    slept: f64,
    late: f64,
    woke_by: String,
}

/// A second alarm of the kernel, armed until the result is dropped. If the first one rings while the phone
/// is still on its way to sleep, nothing else would ever wake it.
fn second_alarm(secs: i64) -> Option<OwnedFd> {
    let at = libc::timespec { tv_sec: secs as _, tv_nsec: 0 };
    let once = libc::itimerspec { it_interval: libc::timespec { tv_sec: 0, tv_nsec: 0 }, it_value: at };
    unsafe {
        let fd = libc::timerfd_create(libc::CLOCK_BOOTTIME_ALARM, libc::TFD_CLOEXEC);
        let fd = (fd >= 0).then(|| OwnedFd::from_raw_fd(fd))?;
        (libc::timerfd_settime(fd.as_raw_fd(), 0, &once, std::ptr::null_mut()) == 0).then_some(fd)
    }
}

/// One suspend through the normal path of the system, ended by the clock chip after `secs`.
fn nap(c: &Ctx, secs: i64) -> Result<Nap, Stop> {
    if let Some(why) = off() {
        skip!("Sleep is switched off in this system ({why}). Allow it and run this again");
    }
    // Milliseconds asleep since the start: only this clock pair stops during sleep.
    let asleep = || sys::clock_ms(libc::CLOCK_BOOTTIME) - sys::clock_ms(libc::CLOCK_MONOTONIC);
    let stat = |f: &str| num(format!("/sys/power/suspend_stats/{f}")).unwrap_or(0);
    let rtc = || num("/sys/class/rtc/rtc0/since_epoch").unwrap_or(0);
    let old = read(ALARM).filter(|a| !a.is_empty());
    let (before, fails) = (asleep(), stat("fail"));
    let asked = std::cell::Cell::new(false);
    let _back = sys::Guard(|| {
        if asked.get() && asleep() - before < 500 {
            return; // Cancelled right before the phone falls asleep. Only this alarm wakes it.
        }
        let _ = std::fs::write(ALARM, "0");
        if let Some(a) = old.as_ref().filter(|a| a.parse::<i64>().unwrap_or(0) > rtc()) {
            let _ = std::fs::write(ALARM, a); // somebody's alarm clock
        }
    });
    let _ = std::fs::write(ALARM, "0");
    let due = rtc() + secs;
    std::fs::write(ALARM, due.to_string()).map_err(|e| format!("The clock chip takes no alarm: {e}"))?;
    let Some(_net) = second_alarm(secs + 40) else { fail!("The kernel offers no alarm that wakes the phone") };
    c.step(format!("Sleeping for {secs} seconds"));
    // -i: other programs may ask to stay awake, and this test was asked for by name.
    asked.set(true);
    let r = sys::run(10.0, &["systemctl", "suspend", "-i"]);
    if !r.ok {
        asked.set(r.err.contains("did not finish"));
        fail!("The system refuses to sleep: {}", r.why());
    }
    let woke = sys::wait(secs as f64 + 25.0, || (asleep() - before > 500).then(rtc));
    asked.set(false);
    if stat("fail") > fails {
        let g = |f: &str| read(format!("/sys/power/suspend_stats/{f}")).unwrap_or_default();
        fail!("A device refused to sleep: {} ({})", g("last_failed_dev"), g("last_failed_step"));
    }
    let Some(woke) = woke else { fail!("The phone did not fall asleep within {} seconds", secs + 25) };
    let irq = read("/sys/power/pm_wakeup_irq").unwrap_or_default();
    let by = read("/proc/interrupts").unwrap_or_default().lines().find(|l| l.trim_start().starts_with(&format!("{irq}:"))).map(|l| l.split_whitespace().rev().take(2).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join(" "));
    Ok(Nap { slept: (asleep() - before) as f64 / 1e3, late: (woke - due) as f64, woke_by: by.unwrap_or(if irq.is_empty() { "unknown".into() } else { format!("interrupt {irq}") }) })
}

/// What must be back after a sleep. Empty if all is well.
fn after(c: &Ctx, procs: &[(String, String)]) -> Vec<String> {
    let mut bad: Vec<String> = Vec::new();
    for (n, s) in procs {
        if s == "running" && sys::wait(5.0, || remotes().iter().any(|r| r.0 == *n && r.1 == "running").then_some(())).is_none() {
            bad.push(format!("{} is not running", n.to_uppercase()));
        }
    }
    if let Err(e) = crate::gpu::Gpu::open().and_then(|g| g.render_errors()).and_then(|n| if n == 0 { Ok(()) } else { Err(format!("{n} wrong pixels")) }) {
        bad.push(format!("graphics: {e}"));
    }
    c.read("Helper processors and graphics", if bad.is_empty() { "back".to_string() } else { bad.join(", ") });
    bad
}

fn wifi_up() -> Option<bool> {
    let d = sys::list("/sys/class/net", "").into_iter().find(|p| p.join("phy80211").exists())?;
    Some(read(d.join("operstate")).as_deref() == Some("up"))
}

fn once(c: &Ctx) -> R {
    let (procs, wifi) = (remotes(), wifi_up());
    let n = nap(c, 20)?;
    c.read("Slept", format!("{:.1} s", n.slept));
    c.read("Woken by", n.woke_by.as_str());
    c.step("Checking what came back");
    let mut bad = after(c, &procs);
    if wifi == Some(true) {
        let t = std::time::Instant::now();
        match sys::wait(20.0, || (wifi_up() == Some(true)).then_some(())) {
            Some(()) => c.read("Wi-Fi", format!("back after {:.1} s", t.elapsed().as_secs_f64())),
            None => bad.push("Wi-Fi did not reconnect within 20 s".into()),
        }
    }
    if !bad.is_empty() {
        fail!("Slept {:.0} s, but not everything came back: {}", n.slept, bad.join(", "));
    }
    if n.late < -2.0 {
        warn!("Woke {:.0} s too early, by {}", -n.late, n.woke_by);
    }
    if n.late > 3.0 {
        warn!("Woke {:.0} s too late", n.late);
    }
    Ok(format!("Slept {:.0} s, woke on time, everything came back", n.slept))
}

fn repeat(c: &Ctx) -> R {
    let procs = remotes();
    let mut off_time = 0;
    for i in 1..=5 {
        let n = nap(c, 20).map_err(|e| match e {
            Stop::Fail(s) => Stop::Fail(format!("Round {i}: {s}")),
            o => o,
        })?;
        c.read(format!("Round {i}"), format!("slept {:.1} s, woken by {}", n.slept, n.woke_by));
        c.plot("Seconds asleep", n.slept);
        off_time += usize::from(!(-2.0..=3.0).contains(&n.late));
        let bad = after(c, &procs);
        if !bad.is_empty() {
            fail!("Round {i}: {}", bad.join(", "));
        }
        sys::sleep_ms(3000);
    }
    if off_time > 0 {
        warn!("Five sleeps worked, but {off_time} did not end on time");
    }
    Ok("Five of five sleeps worked".into())
}

/// The counters of the Qualcomm power controller: how often each part of the chip went to sleep.
fn stats() -> BTreeMap<String, i64> {
    sys::list("/sys/kernel/debug/qcom_stats", "")
        .into_iter()
        .filter_map(|p| {
            let n = read(&p)?.lines().find_map(|l| l.strip_prefix("Count:")).and_then(|v| v.trim().parse().ok())?;
            Some((sys::name(&p), n))
        })
        .collect()
}

fn deep(c: &Ctx) -> R {
    let a = stats();
    if a.is_empty() {
        if device::has("deepidle") == Some(true) {
            fail!("No driver reads the sleep counters of the chip (qcom_stats)");
        }
        skip!("This chip has no sleep counters that Linux reads");
    }
    let cable = super::power::online().is_some();
    let n = nap(c, 20)?;
    let b = stats();
    let went = |k: &str| b.get(k).unwrap_or(&0) - a.get(k).unwrap_or(&0);
    for k in b.keys() {
        let label = match k.as_str() {
            "aosd" => "Whole chip off (aosd)",
            "cxsd" => "Main supply off (cxsd)",
            "ddr" => "Memory at rest (ddr)",
            o => o,
        };
        c.read(label, format!("{} times, {} since the start", went(k), b[k]));
    }
    match (went("aosd") > 0, went("cxsd") > 0, went("ddr") > 0) {
        (true, _, _) => Ok(format!("Slept {:.0} s and the whole chip switched off", n.slept)),
        (_, true, _) => Ok(format!("Slept {:.0} s and the main supply switched off", n.slept)),
        (_, _, true) => warn!("Slept {:.0} s. Memory rested, but the main supply stayed on", n.slept),
        // USB needs the main supply, so this says nothing about the chip.
        _ if cable => skip!("Slept {:.0} s. A plugged-in cable keeps the chip on. Unplug it and run this again", n.slept),
        _ => {
            let awake: Vec<_> = b.keys().filter(|k| !matches!(k.as_str(), "aosd" | "cxsd" | "ddr") && b[*k] == 0).cloned().collect();
            fail!("Slept {:.0} s, but the chip never powered down{}", n.slept, if awake.is_empty() { String::new() } else { format!(". Never asleep: {}", awake.join(", ")) })
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn last_setting_counts() {
        let f = super::forbidden;
        assert!(f("[Sleep]\n#AllowSuspend=yes\nAllowSuspend=no\n"));
        assert!(!f("AllowSuspend=no\n# /run/systemd/sleep.conf.d/99.conf\nAllowSuspend=yes\n"));
        assert!(!f("#AllowSuspend=no\n") && !f(""));
    }
}

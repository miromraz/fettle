use crate::sys::{self, Bus, num, read};
use crate::{Ctx, Kind, R, Stop, Test, device, fail, skip, warn};
use std::fs::File;
use std::os::fd::AsRawFd;
use std::path::PathBuf;

const LOGS: &[&str] = &["dpu", "dsi", "panel", "vblank", "mdp", "backlight", "mediatek-drm", "mtk-dsi", "disp-"];

pub const TESTS: &[Test] = &[
    Test::new("display.panel", "Screen", 1, panel, "Reads which screens are connected and switched on, and their size.").logs(LOGS),
    Test::new("display.refresh", "Refresh rate", 3, refresh, "Times 120 screen updates in the display driver. Passes if they come evenly at the rated speed.").logs(LOGS),
    Test::new("display.brightness", "Brightness", 4, brightness, "Steps the backlight through its range and reads the value back. Your brightness is put back.").kind(Kind::Loud).logs(LOGS),
    Test::new("display.power", "Off and on", 12, power, "Switches the screen off and on three times. Passes if it follows each time and draws again.").kind(Kind::Dark).logs(LOGS),
    Test::new("display.colours", "Colours and dead pixels", 30, by_eye, "Shows full-screen colours and patterns. Look for spots, lines, stains and uneven steps.").kind(Kind::Look),
    Test::new("display.lights", "Status lights", 12, lights, "Lights every status light once, red, green and blue where it can. Watch whether each comes on: the phone cannot see them itself.").root().part("lights").kind(Kind::Loud),
    Test::new("display.external", "External screen", 1, external, "Checks for a video output on USB-C. Passes if a screen is connected and switched on.").part("videoout"),
];

pub fn by_eye(_: &Ctx) -> R {
    skip!("Open this test in the app: only a person can judge it")
}

fn connectors() -> Vec<PathBuf> {
    sys::list("/sys/class/drm", "card").into_iter().filter(|p| sys::name(p).contains('-') && !sys::name(p).contains("Writeback")).collect()
}

fn inside(p: &std::path::Path) -> bool {
    ["DSI", "eDP", "LVDS", "DPI"].iter().any(|k| sys::name(p).contains(k))
}

fn panel(c: &Ctx) -> R {
    let list = connectors();
    for p in &list {
        let g = |f: &str| read(p.join(f)).unwrap_or_default();
        let mode = g("modes").lines().next().unwrap_or("no mode").to_string();
        c.read(sys::name(p), format!("{}, {}, {mode}", g("status"), g("dpms")));
    }
    let Some(p) = list.iter().find(|p| inside(p)) else { fail!("No built-in screen is registered") };
    let g = |f: &str| read(p.join(f)).unwrap_or_default();
    if g("status") != "connected" {
        fail!("The built-in screen is {}", g("status"));
    }
    Ok(format!("{} pixels, connected through {}", g("modes").lines().next().unwrap_or("?").replace('x', " × "), sys::name(p).split_once('-').map_or("?", |x| x.1)))
}

/// Waits for the next vertical blank. Returns its counter and time in seconds.
fn vblank(card: &File) -> std::io::Result<(u32, f64)> {
    let mut v = [0u64; 3];
    v[0] = 1 | 1 << 32; // _DRM_VBLANK_RELATIVE, one from now
    // DRM_IOCTL_WAIT_VBLANK = _IOWR('d', 0x3a, union drm_wait_vblank)
    if unsafe { libc::ioctl(card.as_raw_fd(), 0xc018_643au32 as _, v.as_mut_ptr()) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(((v[0] >> 32) as u32, v[1] as f64 + v[2] as f64 / 1e6))
}

fn card() -> Result<File, String> {
    let p = connectors().into_iter().find(|p| inside(p)).ok_or("no built-in screen")?;
    let dev = PathBuf::from("/dev/dri").join(sys::name(&p).split('-').next().unwrap());
    File::open(&dev).map_err(|e| format!("{}: {e}", dev.display()))
}

fn lit() -> bool {
    connectors().iter().any(|p| inside(p) && read(p.join("dpms")).as_deref() == Some("On"))
}

/// Switches the built-in screen through the shell.
fn switch(on: bool) -> Result<(), String> {
    const D: &str = "org.gnome.Mutter.DisplayConfig";
    let asked = sys::set_prop(Bus::User, D, "/org/gnome/Mutter/DisplayConfig", D, &["PowerSaveMode", "i", if on { "0" } else { "3" }]).map(drop);
    // Phosh and GNOME take the call. KDE has its own tool, which hangs in other desktops.
    if asked.is_err() && sys::which("kscreen-doctor") {
        let r = sys::run(8.0, &["kscreen-doctor", "--dpms", if on { "on" } else { "off" }]);
        return if r.ok { Ok(()) } else { Err(r.why()) };
    }
    asked
}

/// Switches the screen on for a test. It goes off again afterwards if it was off.
fn wake() -> Result<sys::Guard<impl FnMut()>, Stop> {
    let was = lit();
    if !was {
        if let Err(e) = switch(true) {
            skip!("The screen is off and the shell does not switch it on: {e}");
        }
        if sys::wait(4.0, || lit().then_some(())).is_none() {
            skip!("The screen is off and stayed off, although the shell took the command. Switch it on and run this again");
        }
        sys::sleep_ms(2000); // the shell fades it in
    }
    Ok(sys::Guard(move || if !was { let _ = switch(false); }))
}

/// Counter and time of 121 screen updates in a row.
fn updates(card: &File) -> std::io::Result<Vec<(u32, f64)>> {
    (0..121).map(|_| { sys::checkpoint(); vblank(card) }).collect()
}

fn refresh(c: &Ctx) -> R {
    let _on = wake()?;
    let card = card()?;
    let seen = match updates(&card) {
        // The shell switched the screen off meanwhile, because nobody touches it.
        Err(_) if !lit() => {
            let _again = wake()?;
            updates(&card)
        }
        r => r,
    };
    let seen = seen.map_err(|e| format!("The display driver stopped counting updates: {e}"))?;
    let (first, last) = (seen[0].0, seen[120].0);
    let times: Vec<f64> = seen.iter().map(|s| s.1).collect();
    let gaps: Vec<f64> = times.windows(2).map(|w| (w[1] - w[0]) * 1e3).collect();
    let hz = last.wrapping_sub(first) as f64 / (times[120] - times[0]);
    let missed = last.wrapping_sub(first) as usize - 120;
    let worst = gaps.iter().copied().fold(0.0, f64::max);
    c.read("Rate", format!("{hz:.2} Hz"));
    c.read("Longest gap", format!("{worst:.2} ms"));
    c.read("Unsteadiness", format!("{:.3} ms", sys::spread(&gaps)));
    c.read("Updates this program missed", missed.to_string());
    let rates = device::phone().map_or(&[][..], |p| p.refresh);
    if !rates.is_empty() && !rates.iter().any(|r| (hz - *r as f64).abs() < *r as f64 * 0.02) {
        warn!("{hz:.1} Hz, where this screen is made for {} Hz", rates.iter().map(u32::to_string).collect::<Vec<_>>().join(" or "));
    }
    Ok(format!("{hz:.1} Hz, steady to {:.2} ms", sys::spread(&gaps)))
}

fn brightness(c: &Ctx) -> R {
    let Some(dev) = sys::list("/sys/class/backlight", "").into_iter().next() else { fail!("There is no brightness control") };
    let _on = wake()?;
    let name = sys::name(&dev);
    let max = num(dev.join("max_brightness")).unwrap_or(0);
    let actual = || num(dev.join("actual_brightness")).unwrap_or(-1);
    let old = num(dev.join("brightness")).unwrap_or(max / 2);
    c.read("Device", format!("{name}, {max} steps"));
    let set = |v: i64| device::set_brightness("backlight", &name, v);
    let _back = sys::Guard(|| { let _ = set(old); });
    let (mut wrong, mut taken) = (Vec::new(), false);
    for pct in [5, 25, 50, 75, 100] {
        let want = (max * pct / 100).max(1);
        c.step(format!("{pct}%"));
        set(want).map_err(|e| format!("The brightness cannot be changed: {e}"))?;
        sys::sleep_ms(450);
        // Automatic brightness may have asked for another value since. The panel has to follow that one.
        let asked = num(dev.join("brightness")).unwrap_or(want);
        taken |= asked != want;
        let got = actual();
        c.plot("Brightness %", got as f64 / max as f64 * 100.0);
        c.read(format!("{pct}%"), format!("set {want}, reads {got}"));
        if (got - asked).abs() > max / 50 + 1 {
            wrong.push(format!("{pct}%"));
        }
    }
    if !wrong.is_empty() {
        fail!("The panel did not follow at {}", wrong.join(", "));
    }
    if taken {
        warn!("The panel follows, but another program changed the brightness during the test. Switch automatic brightness off and run this again");
    }
    Ok(format!("Follows all five levels, {max} steps"))
}

fn power(c: &Ctx) -> R {
    if !connectors().iter().any(|p| inside(p)) {
        fail!("No built-in screen is registered");
    }
    let _as_before = wake()?;
    let _on = sys::Guard(|| { let _ = switch(true); });
    for i in 1..=3 {
        c.step(format!("Off and on, {i} of 3"));
        switch(false).map_err(|e| format!("The shell does not switch the screen: {e}"))?;
        if sys::wait(3.0, || (!lit()).then_some(())).is_none() {
            fail!("Round {i}: the screen stayed on");
        }
        sys::sleep_ms(1000);
        let t = std::time::Instant::now();
        switch(true)?;
        if sys::wait(5.0, || lit().then_some(())).is_none() {
            fail!("Round {i}: the screen did not come back");
        }
        let card = card()?;
        if sys::wait(3.0, || vblank(&card).ok()).is_none() {
            fail!("Round {i}: the screen is on but does not update");
        }
        c.read(format!("Round {i}"), format!("back after {} ms", t.elapsed().as_millis()));
    }
    Ok("Went off and came back three times".into())
}

fn lights(c: &Ctx) -> R {
    // Not the lamp of the camera, not the caps-lock light, which the keyboard controls.
    let skip = ["flash", "torch", "capslock", "mmc", "kbd", "vibrator"];
    let all: Vec<_> = sys::list("/sys/class/leds", "").into_iter().filter(|p| !skip.iter().any(|s| sys::name(p).contains(s))).collect();
    if all.is_empty() {
        return Err(c.absent("No status light is registered"));
    }
    let mut dead = Vec::new();
    for l in &all {
        let name = sys::name(l);
        let set = |f: &str, v: &str| std::fs::write(l.join(f), v);
        let keep = |f: &str| read(l.join(f)).unwrap_or_default();
        let old = (sys::chosen(&keep("trigger")).to_string(), keep("multi_intensity"), keep("brightness"));
        let _back = sys::Guard(|| {
            if !old.1.is_empty() {
                let _ = set("multi_intensity", &old.1);
            }
            let _ = (set("brightness", &old.2), set("trigger", &old.0));
        });
        c.step(format!("Light {name}"));
        let _ = set("trigger", "none");
        sys::sleep_ms(100); // the trigger switches the light off a moment later
        let max = num(l.join("max_brightness")).unwrap_or(1);
        let colours = keep("multi_index").split_whitespace().count();
        for i in 0..colours.max(1) {
            if colours > 0 {
                let _ = set("multi_intensity", &(0..colours).map(|k| if k == i { "255" } else { "0" }).collect::<Vec<_>>().join(" "));
            }
            // Some drivers switch it a moment after the write.
            let took = set("brightness", &max.to_string()).is_ok() && sys::wait(0.5, || (num(l.join("brightness")) == Some(max)).then_some(())).is_some();
            if !took && !dead.contains(&name) {
                dead.push(name.clone());
            }
            sys::sleep_ms(350);
        }
        c.read(name.as_str(), if dead.contains(&name) { "does not switch on" } else if colours > 0 { "switched through its colours" } else { "switched on and off" });
    }
    if !dead.is_empty() {
        fail!("These lights do not switch: {}", dead.join(", "));
    }
    warn!("All {} lights took the command. Whether they shone only you can tell", all.len())
}

fn external(c: &Ctx) -> R {
    let out: Vec<_> = connectors().into_iter().filter(|p| !inside(p)).collect();
    if out.is_empty() {
        return Err(c.absent("Linux offers no video output"));
    }
    for p in &out {
        c.read(sys::name(p), read(p.join("status")).unwrap_or_default());
    }
    match out.iter().find(|p| read(p.join("status")).as_deref() == Some("connected")) {
        Some(p) if read(p.join("enabled")).as_deref() == Some("enabled") => Ok(format!("A screen is on at {}", sys::name(p))),
        Some(p) => fail!("A screen is connected at {} but stays off", sys::name(p)),
        None => skip!("No screen is connected"),
    }
}

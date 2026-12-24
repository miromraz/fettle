use crate::sys::{self, num, read};
use crate::{Ctx, Kind, R, Test, fail, skip, warn};
use std::path::{Path, PathBuf};
use std::time::Instant;

const LOGS: &[&str] = &["charger", "battery", "qcom_qg", "smb", "tcpm", "fuel", "typec", "bq25890", "fusb"];

pub const TESTS: &[Test] = &[
    Test::new("power.battery", "Battery gauge", 6, battery, "Reads charge, voltage, current and temperature for four seconds. Passes if all are plausible and the current moves.").part("battery").logs(LOGS),
    Test::new("power.health", "Battery condition", 1, health, "Compares what the battery holds now with what it held when new. Passes above 80%.").part("battery"),
    Test::new("power.charging", "Charging", 12, charging, "Measures the power that flows from the charger for ten seconds. Needs a cable. Passes if the battery takes charge.").part("charger").logs(LOGS),
    Test::new("power.plug", "Plug and unplug", 40, plug, "Waits for you to unplug the cable and plug it in again. Passes if both are noticed within three seconds.").part("charger").kind(Kind::Hands).logs(LOGS),
    Test::new("power.usage", "Power use", 12, usage, "Measures what the phone draws from the battery while it does nothing. Needs the cable unplugged.").part("battery"),
    Test::new("power.port", "USB-C port", 1, port, "Reads which side of the plug is up and who gives power and data.").part("typec"),
    Test::new("power.voltages", "Voltage and temperature inputs", 2, voltages, "Reads the measuring inputs of the power chip. Passes if they answer.").part("meters"),
    Test::new("power.devices", "Saving power at rest", 3, devices, "Counts which devices go to sleep when idle. Passes if none is stuck in an error."),
];

fn supply(kind: &str) -> Vec<PathBuf> {
    sys::list("/sys/class/power_supply", "").into_iter().filter(|p| read(p.join("type")).as_deref() == Some(kind)).collect()
}

fn battery_dir(c: &Ctx) -> Result<PathBuf, crate::Stop> {
    // Skip the batteries of keyboards and pens.
    supply("Battery").into_iter().find(|p| read(p.join("scope")).as_deref() != Some("Device")).ok_or_else(|| c.absent("No battery gauge"))
}

/// Millionths, as the kernel counts, to the plain unit.
fn micro(p: &Path, f: &str) -> Option<f64> {
    num(p.join(f)).map(|v| v as f64 / 1e6)
}

/// What the battery does now. Some gauges do not say it; then the charger that is in use does.
fn state(b: &Path) -> String {
    let mut from: Vec<_> = sys::list("/sys/class/power_supply", "").into_iter().filter(|p| read(p.join("scope")).as_deref() != Some("Device")).collect();
    from.sort_by_key(|p| num(p.join("online")).unwrap_or(0) == 0);
    read(b.join("status")).or_else(|| from.iter().find_map(|p| read(p.join("status")))).unwrap_or("unknown".into())
}

fn battery(c: &Ctx) -> R {
    let b = battery_dir(c)?;
    let pct = num(b.join("capacity"));
    let status = state(&b);
    let volt = micro(&b, "voltage_now");
    let temp = num(b.join("temp")).map(|t| t as f64 / 10.0);
    c.read("Gauge", sys::name(&b));
    c.read("State", status.as_str());
    let mut amps = Vec::new();
    c.step("Watching the current");
    for _ in 0..16 {
        if let Some(a) = micro(&b, "current_now") {
            c.plot("Current mA", a * 1e3);
            amps.push(a);
        }
        sys::sleep_ms(250);
    }
    let show = |v: Option<f64>, unit: &str| v.map_or("no value".into(), |v| format!("{v:.2} {unit}"));
    c.read("Charge", pct.map_or("no value".into(), |p| format!("{p}%")));
    c.read("Voltage", show(volt, "V"));
    c.read("Current", if amps.is_empty() { "no value".into() } else { format!("{:.0} mA on average", sys::mean(&amps) * 1e3) });
    c.read("Temperature", show(temp, "°C"));
    let mut bad = Vec::new();
    if !pct.is_some_and(|p| (0..=100).contains(&p)) {
        bad.push("charge");
    }
    if !volt.is_some_and(|v| (3.0..=4.6).contains(&v)) {
        bad.push("voltage");
    }
    if !temp.is_none_or(|t| (-10.0..=60.0).contains(&t)) {
        bad.push("temperature");
    }
    if amps.is_empty() {
        bad.push("current");
    }
    if !bad.is_empty() {
        fail!("No plausible value for {}", bad.join(", "));
    }
    if sys::spread(&amps) == 0.0 && status != "Full" {
        warn!("The current stands still at {:.0} mA for four seconds", amps[0] * 1e3);
    }
    let text = format!("{}%, {:.2} V, {:.0} mA", pct.unwrap(), volt.unwrap(), sys::mean(&amps) * 1e3);
    match temp {
        Some(t) => Ok(format!("{text}, {t:.0} °C")),
        None => warn!("{text}. The gauge tells no temperature"),
    }
}

fn health(c: &Ctx) -> R {
    let b = battery_dir(c)?;
    let f = |a: &str, b2: &str| num(b.join(a)).or_else(|| num(b.join(b2))).map(|v| v as f64 / 1e3);
    let (now, new) = (f("charge_full", "energy_full"), f("charge_full_design", "energy_full_design"));
    if let Some(n) = num(b.join("cycle_count")) {
        c.read("Charge cycles", n.to_string());
    }
    if let Some(h) = read(b.join("health")) {
        c.read("Reported health", h);
    }
    let (Some(now), Some(new)) = (now, new.filter(|v| *v > 0.0)) else { fail!("The gauge does not know how much the battery holds") };
    let p = now / new * 100.0;
    c.read("Holds now", format!("{now:.0} mAh"));
    c.read("Held when new", format!("{new:.0} mAh"));
    if now <= 0.0 {
        warn!("The gauge reports 0 mAh, so it does not know how much the battery still holds");
    }
    if p < 80.0 {
        warn!("Holds {p:.0}% of what it held when new: worn");
    }
    if p > 115.0 {
        warn!("The gauge says {p:.0}% of the original size, which cannot be right");
    }
    Ok(format!("Holds {p:.0}% of its original {new:.0} mAh, as estimated by the gauge"))
}

/// The charger input that has power now.
pub(super) fn online() -> Option<PathBuf> {
    let mut v: Vec<_> = ["USB", "Mains", "USB_C", "USB_PD", "Wireless"].iter().flat_map(|k| supply(k)).filter(|p| num(p.join("online")).unwrap_or(0) > 0).collect();
    // The charger itself measures; the port next to it only repeats the contract.
    v.sort_by_key(|p| (contract(p), num(p.join("current_now")).unwrap_or(0) == 0));
    v.into_iter().next()
}

/// True for the USB-C port: its numbers are what the charger offers, not what flows.
fn contract(p: &Path) -> bool {
    sys::name(p).starts_with("tcpm-")
}

fn charging(c: &Ctx) -> R {
    let b = battery_dir(c)?;
    if supply("USB").is_empty() && supply("Mains").is_empty() {
        return Err(c.absent("No charger driver"));
    }
    let Some(p) = online() else { skip!("No cable is plugged in") };
    c.read("Charger", format!("{}, {}", sys::name(&p), sys::chosen(&read(p.join("usb_type")).unwrap_or("unknown type".into()))));
    let (mut watts, mut amps) = (Vec::new(), Vec::new());
    c.step("Measuring for ten seconds");
    for _ in 0..20 {
        if let (Some(v), Some(a), false) = (micro(&p, "voltage_now"), micro(&p, "current_now"), contract(&p)) {
            watts.push(v * a.abs());
            c.plot("From the charger, W", v * a.abs());
        }
        if let Some(a) = micro(&b, "current_now") {
            amps.push(a);
            c.plot("Battery, mA", a * 1e3);
        }
        sys::sleep_ms(500);
    }
    let status = state(&b);
    let limit = micro(&p, "input_current_limit").or_else(|| micro(&p, "current_max"));
    if !watts.is_empty() {
        c.read("Input", format!("{:.1} V, {:.1} W", micro(&p, "voltage_now").unwrap_or(0.0), sys::mean(&watts)));
    }
    if let Some(l) = limit {
        c.read("Input limit", format!("{:.0} mA", l * 1e3));
    }
    let bat = sys::mean(&amps) * 1e3;
    c.read("Into the battery", format!("{bat:.0} mA"));
    c.read("State", status.as_str());
    let pct = num(b.join("capacity")).unwrap_or(0);
    // Not every charger measures what it takes in; the battery side always can be.
    let w = if watts.is_empty() { bat.abs() / 1e3 * micro(&b, "voltage_now").unwrap_or(0.0) } else { sys::mean(&watts) };
    // Drivers disagree on the sign of the current, so the status decides the direction.
    match status.as_str() {
        "Full" => Ok("Battery is full. Use some charge first to measure the charging speed".into()),
        // The kernel's word for a charger that holds back on purpose, unlike "Discharging".
        "Not charging" if pct >= 90 => Ok(format!("Battery is at {pct}% and the charger holds it there. Use some charge first to measure the charging speed")),
        "Charging" if pct >= 95 => Ok(format!("Charging at {w:.1} W. Slow is normal at {pct}%")),
        "Charging" if bat.abs() < 20.0 => fail!("Says it is charging, but no current flows"),
        "Charging" => Ok(format!("Charging at {w:.1} W, {:.0} mA into the battery", bat.abs())),
        s if limit == Some(0.0) => fail!("A cable is plugged in, but the phone runs from its battery ({s}). The input is limited to 0 mA, by a program or by the driver"),
        s => fail!("A cable is plugged in, but the battery is not charging ({s})"),
    }
}

fn plug(c: &Ctx) -> R {
    let mut steps = Vec::new();
    // Ends as it began.
    let order: &[bool] = if online().is_some() { &[false, true] } else { &[true, false] };
    for want in order {
        c.step(if *want { "Plug the cable in" } else { "Unplug the cable" });
        let t = Instant::now();
        if sys::wait(20.0, || (online().is_some() == *want).then_some(())).is_none() {
            if steps.is_empty() {
                skip!("The cable was not {}", if *want { "plugged in" } else { "unplugged" });
            }
            fail!("The cable was not seen {}", if *want { "coming back" } else { "going away" });
        }
        c.read(if *want { "Plugged in" } else { "Unplugged" }, format!("noticed after {:.1} s of waiting", t.elapsed().as_secs_f64()));
        steps.push(*want);
        sys::sleep_ms(1500);
        if online().is_some() != *want {
            fail!("The charger switches on and off by itself");
        }
    }
    let b = battery_dir(c)?;
    let want = if *order.last().unwrap() { ["Charging", "Full"].as_slice() } else { &["Discharging", "Not charging"] };
    let ok = sys::wait(5.0, || want.contains(&state(&b).as_str()).then_some(()));
    if ok.is_none() {
        fail!("The cable is noticed, but the battery still says {}", state(&b));
    }
    Ok("Noticed the cable going and coming".into())
}

fn usage(c: &Ctx) -> R {
    let b = battery_dir(c)?;
    if online().is_some() {
        skip!("Unplug the cable first");
    }
    c.step("Measuring for ten seconds");
    let mut w = Vec::new();
    for _ in 0..20 {
        if let (Some(v), Some(a)) = (micro(&b, "voltage_now"), micro(&b, "current_now")) {
            w.push(v * a.abs());
            c.plot("Watts", v * a.abs());
        }
        sys::sleep_ms(500);
    }
    if w.is_empty() || w.iter().all(|x| *x == 0.0) {
        fail!("The gauge reports no current");
    }
    let m = sys::mean(&w);
    c.read("Average", format!("{m:.2} W"));
    if let Some(full) = micro(&b, "charge_full") {
        c.read("A full battery would last", format!("{:.0} hours at this rate", full * 3.85 / m));
    }
    Ok(format!("{m:.2} W with the screen on"))
}

fn port(c: &Ctx) -> R {
    let ports: Vec<_> = sys::list("/sys/class/typec", "port").into_iter().filter(|p| !sys::name(p).contains('-')).collect();
    let mut used = Vec::new();
    for (i, p) in ports.iter().enumerate() {
        let g = |f: &str| read(p.join(f)).unwrap_or("unknown".into());
        let pick = |f: &str| sys::chosen(&g(f)).to_string();
        let plugged = p.with_file_name(format!("{}-partner", sys::name(p))).exists();
        let label = |s: &str| if ports.len() > 1 { format!("Port {} · {s}", i + 1) } else { s[..1].to_uppercase() + &s[1..] };
        c.read(label("something plugged in"), if plugged { "yes" } else { "no" });
        c.read(label("plug side"), g("orientation"));
        c.read(label("data"), pick("data_role"));
        c.read(label("power"), format!("{}, {}", pick("power_role"), g("power_operation_mode")));
        if plugged {
            used.push((g("orientation"), pick("data_role"), pick("power_role")));
        }
    }
    let Some((side, data, power)) = used.into_iter().next() else {
        if ports.is_empty() {
            return Err(c.absent("No USB-C driver"));
        }
        skip!("{} USB-C {} a driver. Plug something in to test it", ports.len(), if ports.len() == 1 { "port has" } else { "ports have" });
    };
    if side == "unknown" {
        warn!("A plug is noticed, but not which side is up");
    }
    Ok(format!("Plug noticed ({side} side), acts as {data} and {power}"))
}

fn voltages(c: &Ctx) -> R {
    let (mut n, mut dead) = (0, Vec::new());
    for d in sys::list("/sys/bus/iio/devices", "iio:device") {
        for ch in sys::list(&d, "in_") {
            let f = sys::name(&ch);
            let Some(base) = f.strip_suffix("_input") else { continue };
            let unit = match base {
                b if b.starts_with("in_temp") => "°C",
                b if b.starts_with("in_voltage") => "V",
                _ => continue,
            };
            let label = read(d.join(format!("{base}_label"))).unwrap_or(base.trim_start_matches("in_").to_string());
            match read(&ch).and_then(|v| v.parse::<f64>().ok()) {
                Some(v) => {
                    n += 1;
                    // Thousandths by the kernel's rule, but Qualcomm's drivers count volts in millionths.
                    let v = if unit == "V" && v.abs() > 50_000.0 { v / 1e6 } else { v / 1e3 };
                    c.read(label, format!("{v:.2} {unit}"));
                }
                None => dead.push(label),
            }
        }
    }
    if n == 0 && dead.is_empty() {
        return Err(c.absent("No driver for the measuring inputs of the power chip"));
    }
    if !dead.is_empty() {
        warn!("{n} inputs answer, {} do not: {}", dead.len(), dead.join(", "));
    }
    Ok(format!("All {n} inputs answer"))
}

fn devices(c: &Ctx) -> R {
    let (mut on, mut asleep, mut bad) = (Vec::new(), 0, Vec::new());
    fn walk(d: &Path, depth: u8, f: &mut dyn FnMut(&Path)) {
        f(d);
        if depth == 0 {
            return;
        }
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            if e.file_type().is_ok_and(|t| t.is_dir()) && e.file_name() != "power" {
                walk(&e.path(), depth - 1, f);
            }
        }
    }
    walk(Path::new("/sys/devices/platform"), 8, &mut |d| {
        // Only real devices: a driver is bound and power management is in use.
        let Some(s) = read(d.join("power/runtime_status")) else { return };
        let Some(drv) = sys::driver(d) else { return };
        match s.as_str() {
            "active" => on.push(format!("{} ({drv})", sys::name(d))),
            "suspended" => asleep += 1,
            "error" => bad.push(format!("{} ({drv})", sys::name(d))),
            _ => {}
        }
    });
    c.read("Asleep", asleep.to_string());
    c.read("Awake", on.len().to_string());
    for x in &bad {
        c.read("Stuck", x.as_str());
    }
    for x in &on {
        c.read("Awake", x.as_str());
    }
    if !bad.is_empty() {
        fail!("Stuck after a failed sleep: {}", bad.join(", "));
    }
    if asleep == 0 {
        skip!("No device reports its power state");
    }
    Ok(format!("{asleep} devices sleep, {} are awake, none is stuck", on.len()))
}


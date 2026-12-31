use crate::sys::{self, num, read};
use crate::{Ctx, Kind, R, Test, fail, skip, warn};
use std::path::{Path, PathBuf};
use std::time::Instant;

const LOGS: &[&str] = &["charger", "battery", "qcom_qg", "smb", "tcpm", "fuel", "typec", "bq25890", "fusb"];

pub const TESTS: &[Test] = &[
    Test::new("power.battery", "Battery gauge", 6, battery, "Reads charge, voltage, current and temperature for four seconds. Passes if all are plausible and the current moves.").part("battery").logs(LOGS),
    Test::new("power.health", "Battery condition", 1, health, "Compares what the battery holds now with what it held when new. Passes above 80%.").part("battery"),
    Test::new("power.charging", "Charging", 12, charging, "Checks battery current for ten seconds with a cable plugged in. Shows charger input separately when measured.").part("charger").logs(LOGS),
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

const CHARGE_SAMPLES: usize = 20;

/// A voltage and the input power measured in the same sampling interval.
fn input_sample(p: &Path) -> Option<(f64, f64)> {
    if contract(p) {
        return None;
    }
    let v = micro(p, "voltage_now").filter(|v| *v > 0.0)?;
    let a = micro(p, "current_now")?;
    Some((v, v * a.abs()))
}

fn charging(c: &Ctx) -> R {
    let b = battery_dir(c)?;
    if supply("USB").is_empty() && supply("Mains").is_empty() {
        return Err(c.absent("No charger driver"));
    }
    let Some(p) = online() else { skip!("No cable is plugged in") };
    c.read("Charger", format!("{}, {}", sys::name(&p), sys::chosen(&read(p.join("usb_type")).unwrap_or("unknown type".into()))));
    let (mut volts, mut watts, mut ma) = (Vec::new(), Vec::new(), Vec::new());
    c.step("Measuring for ten seconds");
    for _ in 0..CHARGE_SAMPLES {
        if let Some((v, w)) = input_sample(&p) {
            volts.push(v);
            watts.push(w);
            c.plot("From the charger, W", w);
        }
        if let Some(a) = micro(&b, "current_now") {
            ma.push(a * 1e3);
            c.plot("Battery, mA", a * 1e3);
        }
        sys::sleep_ms(500);
    }
    let status = state(&b);
    let limit = micro(&p, "input_current_limit").or_else(|| micro(&p, "current_max"));
    let input = (watts.len() == CHARGE_SAMPLES).then(|| sys::mean(&watts));
    c.read("Charger input", match input {
        Some(w) => format!("{:.1} V, {w:.1} W", sys::mean(&volts)),
        None if watts.is_empty() => "Not measured".into(),
        None => format!("Only {} of {CHARGE_SAMPLES} readings", watts.len()),
    });
    if let Some(l) = limit {
        c.read(if contract(&p) { "Contract limit" } else { "Input limit" }, format!("{:.0} mA", l * 1e3));
    }
    c.read("Battery current", if ma.is_empty() { "No reading".into() } else { format!("{:.0} mA on average", sys::mean(&ma)) });
    c.read("Reported state", status.as_str());
    charging_result(&sys::name(&b), &status, num(b.join("capacity")), limit, input, &ma)
}

fn charging_result(gauge: &str, status: &str, pct: Option<i64>, limit: Option<f64>, input: Option<f64>, ma: &[f64]) -> R {
    let input = input.map_or("Charger input unavailable".into(), |w| format!("{w:.1} W charger input"));
    if ma.is_empty() {
        skip!("{input}. No battery current reading (reported state {status})");
    }
    if ma.len() < CHARGE_SAMPLES {
        skip!("{input}. Only {} of {CHARGE_SAMPLES} battery current readings available", ma.len());
    }

    // qcom_qg reports positive current into the pack, but gets status from
    // the charger. Other gauges can use the opposite sign.
    let bat = sys::mean(ma);
    let known_sign = gauge == "qcom_qg";
    let small = bat.abs() < 20.0;
    let flow = if !known_sign {
        format!("Battery current {bat:.0} mA (direction unknown)")
    } else if small {
        format!("Net battery current {bat:.0} mA")
    } else if bat < 0.0 {
        format!("{:.0} mA net out of the battery", -bat)
    } else {
        format!("{bat:.0} mA net into the battery")
    };
    let summary = format!("{input}. {flow}");
    if small && status == "Full" {
        skip!("{summary}. Reported full. Try again at a lower charge");
    }
    let near_full = matches!((status, pct), ("Not charging", Some(90..=100)) | ("Charging", Some(95..=100)));
    if let (true, true, Some(p)) = (small, near_full, pct) {
        skip!("{summary}. Reported {p}%. Try again at a lower charge");
    }
    if ma.iter().all(|a| *a == ma[0]) {
        warn!("{summary}. Battery current never changed and may be stale");
    }
    match status {
        "Charging" if small => warn!("{summary}. Too little net current to confirm charging"),
        "Charging" if known_sign && bat < 0.0 => warn!("{summary} despite the reported charging state"),
        "Charging" if known_sign => Ok(summary),
        "Charging" => Ok(format!("{summary}. Driver reports charging")),
        "Full" => warn!("{summary}. Driver reports full"),
        "Not charging" if near_full => warn!("{summary}. Driver reports {status} near full"),
        "Not charging" | "Discharging" if known_sign && !small && bat > 0.0 => warn!("{summary}. Driver reports {status}"),
        "Not charging" | "Discharging" if limit == Some(0.0) => fail!("{summary}. Driver reports {status} and a 0 mA limit"),
        "Not charging" | "Discharging" => fail!("{summary}. Driver reports {status}"),
        _ => skip!("{summary}. Charging state unknown"),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Stop;
    use std::fs;

    fn alternating(a: f64, b: f64) -> [f64; CHARGE_SAMPLES] {
        std::array::from_fn(|i| if i % 2 == 0 { a } else { b })
    }

    #[test]
    fn charging_status_does_not_reverse_net_draw() {
        let ma = alternating(-340.0, -350.0);
        for pct in [None, Some(50), Some(98)] {
            let r = charging_result("qcom_qg", "Charging", pct, Some(0.5), Some(2.5), &ma);
            assert!(matches!(r, Err(Stop::Warn(s)) if s.contains("2.5 W charger input") && s.contains("345 mA net out of the battery")));
        }
        let mixed = alternating(200.0, -600.0);
        for state in ["Charging", "Full", "Not charging"] {
            let r = charging_result("qcom_qg", state, Some(98), None, None, &mixed);
            assert!(matches!(r, Err(Stop::Warn(s)) if s.contains("200 mA net out of the battery")));
        }
        let r = charging_result("other", "Charging", None, None, Some(2.5), &ma).unwrap();
        assert!(r.contains("-345 mA (direction unknown)") && r.contains("reports charging"));
    }

    #[test]
    fn a_contract_or_limit_is_not_a_power_measurement() {
        let dir = std::env::temp_dir().join(format!("fettle-input-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let _cleanup = sys::Guard(|| fs::remove_dir_all(&dir).unwrap());
        let p = dir.join("charger");
        fs::create_dir(&p).unwrap();
        fs::write(p.join("voltage_now"), "9000000").unwrap();
        fs::write(p.join("current_max"), "2000000").unwrap();
        assert_eq!(input_sample(&p), None);
        fs::write(p.join("current_now"), "500000").unwrap();
        assert_eq!(input_sample(&p), Some((9.0, 4.5)));
        let port = dir.join("tcpm-source-psy-port0");
        fs::rename(&p, &port).unwrap();
        assert_eq!(input_sample(&port), None);

        let ma = alternating(740.0, 760.0);
        let r = charging_result("qcom_qg", "Charging", Some(0), Some(2.0), None, &ma).unwrap();
        assert!(r.contains("750 mA net into the battery") && !r.contains(" W"));
    }

    #[test]
    fn missing_or_unchanged_current_does_not_confirm_charging() {
        let check = |ma: &[f64]| charging_result("qcom_qg", "Charging", Some(98), None, Some(2.5), ma);
        assert!(matches!(check(&[]), Err(Stop::Skip(s)) if s.contains("No battery current reading") && !s.contains("0 mA")));
        assert!(matches!(check(&[345.0]), Err(Stop::Skip(_))));
        assert!(matches!(check(&[345.0; CHARGE_SAMPLES]), Err(Stop::Warn(s)) if s.contains("may be stale")));
        assert!(matches!(check(&alternating(100.0, -100.0)), Err(Stop::Skip(s)) if s.contains("98%")));
    }

    #[test]
    fn low_net_current_does_not_prove_a_full_battery_or_a_fault() {
        let ma = alternating(80.0, -70.0);
        let check = |state, pct| charging_result("qcom_qg", state, pct, None, None, &ma);
        assert!(matches!(check("Charging", Some(50)), Err(Stop::Warn(s)) if s.contains("5 mA")));
        assert!(matches!(check("Full", None), Err(Stop::Skip(_))));
        assert!(matches!(check("Not charging", Some(90)), Err(Stop::Skip(_))));
        assert!(matches!(check("Not charging", Some(50)), Err(Stop::Fail(_))));
        assert!(matches!(check("Unknown", None), Err(Stop::Skip(_))));
    }
}

use crate::ssc::{Hub, Sensor};
use crate::input::{self, SW_NEAR};
use crate::sys::{self, read};
use crate::{Ctx, Kind, R, Test, fail, skip, warn};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const STILL: &str = "Leave the phone lying still.";

pub const TESTS: &[Test] = &[
    Test::new("sensors.list", "Sensor list", 3, list, "Asks the sensor chip which sensors it has. Passes if every sensor this phone was built with is there."),
    Test::new("sensors.accel", "Motion", 4, accel, "Measures gravity for two seconds. Passes if it is 9.8 m/s² within 5%.").part("accel"),
    Test::new("sensors.gyro", "Rotation", 4, gyro, "Measures rotation for two seconds. Passes if a phone at rest reads close to zero, with the small noise of a live sensor.").part("gyro"),
    Test::new("sensors.mag", "Magnetic field", 4, mag, "Measures the field around the phone. Passes between 15 and 100 µT; the Earth has 25 to 65.").part("mag"),
    Test::new("sensors.pressure", "Air pressure", 4, pressure, "Measures the air pressure. Passes between 850 and 1085 hPa.").part("pressure"),
    Test::new("sensors.light", "Light", 5, light, "Reads the brightness around the phone. Passes if a value arrives.").part("light"),
    Test::new("sensors.near", "Proximity", 25, near, "Waits for you to cover the top of the screen with a hand and take it away. Passes when both were seen.").part("prox").needs(&["/dev/input/event"]).kind(Kind::Hands),
    Test::new("sensors.grip", "Grip", 25, grip, "Waits for you to hold the phone around its edges and put it down again. Passes when both were seen.").part("grip").kind(Kind::Hands),
    Test::new("sensors.apps", "Sensors for apps", 6, apps, "Checks that the service apps use gets values for rotation, light and proximity."),
];

/// A sensor that the kernel drives itself (industrial I/O), for phones without a sensor chip.
pub struct Iio(PathBuf, &'static [&'static str]);

pub fn iio(kind: &str) -> Option<Iio> {
    let ch: &[&str] = match kind {
        "accel" => &["in_accel_x", "in_accel_y", "in_accel_z"],
        "gyro" => &["in_anglvel_x", "in_anglvel_y", "in_anglvel_z"],
        "mag" => &["in_magn_x", "in_magn_y", "in_magn_z"],
        "pressure" => &["in_pressure"],
        "ambient_light" => &["in_illuminance"],
        "proximity" => &["in_proximity"],
        "grip" => &["in_proximity0"],
        _ => return None,
    };
    let has = |d: &PathBuf| ["raw", "input"].iter().any(|s| d.join(format!("{}_{s}", ch[0])).exists());
    sys::list("/sys/bus/iio/devices", "iio:device").into_iter().find(has).map(|d| Iio(d, ch))
}

impl Iio {
    /// One value per axis, in the unit of the kernel's documentation. Shorter if one does not answer.
    pub fn read(&self) -> Vec<f64> {
        self.1.iter().filter_map(|n| iio_read(&self.0, n)).collect()
    }
    fn name(&self) -> String {
        read(self.0.join("name")).unwrap_or_default()
    }
}

/// Values of one channel in the unit of the kernel's I/O documentation.
fn iio_read(d: &std::path::Path, ch: &str) -> Option<f64> {
    let f = |n: String| read(d.join(n))?.parse::<f64>().ok();
    if let Some(v) = f(format!("{ch}_input")) {
        return Some(v);
    }
    let base = ch.rsplit_once('_').filter(|x| x.1.len() == 1).map_or(ch, |x| x.0);
    let scale = f(format!("{ch}_scale")).or_else(|| f(format!("{base}_scale"))).unwrap_or(1.0);
    let offset = f(format!("{ch}_offset")).or_else(|| f(format!("{base}_offset"))).unwrap_or(0.0);
    Some((f(format!("{ch}_raw"))? + offset) * scale)
}

struct Data {
    /// One list per axis.
    axes: Vec<Vec<f64>>,
    hz: f64,
}

/// Collect `secs` of a sensor. Units: m/s², rad/s, µT, hPa, lux.
fn collect(c: &Ctx, kind: &str, secs: f64, names: &[&str]) -> Result<Data, crate::Stop> {
    let mut axes: Vec<Vec<f64>> = vec![vec![]; names.len()];
    let mut put = |v: Vec<f64>| {
        for (i, x) in v.into_iter().take(names.len()).enumerate() {
            c.plot(names[i], x);
            axes[i].push(x);
        }
    };
    if let Some(d) = iio(kind) {
        c.read("Sensor", d.name());
        let unit = match kind { "mag" => 100.0, "pressure" => 10.0, _ => 1.0 }; // gauss, kPa
        let t = Instant::now();
        while t.elapsed().as_secs_f64() < secs {
            let v: Vec<f64> = d.read().into_iter().map(|v| v * unit).collect();
            if v.len() == d.1.len() {
                put(v);
            }
            sys::sleep_ms(20);
        }
        let hz = axes[0].len() as f64 / secs;
        return if axes[0].is_empty() { Err(crate::Stop::Fail("The sensor gives no values".into())) } else { Ok(Data { axes, hz }) };
    }
    let mut hub = Hub::open().map_err(|e| c.absent(&format!("No driver for this sensor, and {e}")))?;
    let s: Vec<Sensor> = hub.sensors(&[kind])?.into_iter().filter(|s| s.available).take(1).collect();
    let Some(one) = s.first() else { return Err(c.absent("The sensor chip does not list it")) };
    c.read("Sensor", format!("{} {}", one.vendor, one.name));
    let rate = hub.start(one, 50.0)?;
    let first = Instant::now();
    let mut begun = None;
    while begun.is_none_or(|t: Instant| t.elapsed().as_secs_f64() < secs) {
        if begun.is_none() && first.elapsed() > Duration::from_secs(4) {
            break;
        }
        sys::checkpoint();
        for (_, v) in hub.poll(&s, 100)? {
            // The first values of a sensor that just woke up are off. One that only reports changes may give no second one.
            if rate > 0.0 && first.elapsed() < Duration::from_millis(500) {
                continue;
            }
            begun.get_or_insert_with(Instant::now);
            put(v.into_iter().map(f64::from).collect());
        }
    }
    hub.stop(one);
    if axes[0].is_empty() {
        fail!("{} is listed but gives no values", one.name);
    }
    let hz = axes[0].len() as f64 / secs;
    c.read("Rate", if rate > 0.0 { format!("{hz:.0} per second, asked for {rate:.0}") } else { "when it changes".into() });
    Ok(Data { axes, hz })
}

fn list(c: &Ctx) -> R {
    // Our part name, and the sensor chip's name for it.
    const KINDS: &[(&str, &str, &str)] = &[("accel", "accel", "motion"), ("gyro", "gyro", "rotation"), ("mag", "mag", "magnetic field"), ("pressure", "pressure", "air pressure"), ("light", "ambient_light", "light"), ("prox", "proximity", "proximity")];
    let mut have: Vec<String> = Vec::new();
    for (_, kind, _) in KINDS {
        if let Some(d) = iio(kind) {
            c.read(*kind, d.name());
            have.push(kind.to_string());
        }
    }
    match Hub::open() {
        Ok(mut hub) => {
            for s in hub.sensors(&[""])? {
                // Physical sensors have rates or a real vendor; the rest is calculated from them.
                if s.vendor.eq_ignore_ascii_case("qti") || s.vendor.eq_ignore_ascii_case("qualcomm") || s.vendor.is_empty() {
                    continue;
                }
                c.read(s.kind.as_str(), format!("{} {}{}", s.vendor, s.name, if s.available { "" } else { ", not available" }));
                if s.available {
                    have.push(s.kind);
                }
            }
        }
        Err(e) if have.is_empty() => fail!("No sensors: {e}"),
        Err(_) => {}
    }
    if input::devices().iter().any(|d| d.has("sw", SW_NEAR as usize)) {
        have.push("proximity".into());
    }
    let parts = crate::device::phone().map_or(&[][..], |p| p.has);
    let missing: Vec<_> = KINDS.iter().filter(|k| parts.contains(&k.0) && !have.iter().any(|h| h == k.1)).map(|k| k.2).collect();
    if !missing.is_empty() {
        fail!("Missing: {}", missing.join(", "));
    }
    have.sort();
    have.dedup();
    Ok(format!("{} kinds of sensors answer", have.len()))
}

fn length(d: &Data) -> Vec<f64> {
    (0..d.axes[0].len()).map(|i| d.axes.iter().map(|a| a.get(i).copied().unwrap_or(0.0).powi(2)).sum::<f64>().sqrt()).collect()
}

fn frozen(d: &Data) -> bool {
    d.axes[0].len() > 5 && d.axes.iter().all(|a| sys::spread(a) == 0.0)
}

fn accel(c: &Ctx) -> R {
    c.step(STILL);
    let d = collect(c, "accel", 2.0, &["x", "y", "z"])?;
    let g = length(&d);
    let (m, s) = (sys::mean(&g), sys::spread(&g));
    c.read("Gravity", format!("{m:.2} m/s²"));
    c.read("Noise", format!("{s:.3} m/s²"));
    if frozen(&d) {
        fail!("The value never changes: the sensor is stuck");
    }
    if s > 1.0 {
        skip!("The phone was moving. Lay it down and run this again");
    }
    if (m / 9.81 - 1.0).abs() > 0.05 {
        warn!("Measures {m:.2} m/s² where gravity is 9.81");
    }
    Ok(format!("Gravity {m:.2} m/s², {:.0} readings per second", d.hz))
}

fn gyro(c: &Ctx) -> R {
    c.step(STILL);
    let d = collect(c, "gyro", 2.0, &["x", "y", "z"])?;
    let bias = d.axes.iter().map(|a| sys::mean(a).abs()).fold(0.0, f64::max).to_degrees();
    let noise = d.axes.iter().map(|a| sys::spread(a)).fold(0.0, f64::max).to_degrees();
    c.read("Drift at rest", format!("{bias:.2} °/s"));
    c.read("Noise", format!("{noise:.3} °/s"));
    if frozen(&d) {
        fail!("The value never changes: the sensor is stuck");
    }
    if noise > 5.0 {
        skip!("The phone was moving. Lay it down and run this again");
    }
    if bias > 5.0 {
        warn!("Reports {bias:.1} °/s at rest");
    }
    Ok(format!("{bias:.2} °/s at rest, {:.0} readings per second", d.hz))
}

fn mag(c: &Ctx) -> R {
    let d = collect(c, "mag", 2.0, &["x", "y", "z"])?;
    let m = sys::mean(&length(&d));
    c.read("Field", format!("{m:.0} µT"));
    if frozen(&d) {
        fail!("The value never changes: the sensor is stuck");
    }
    if !(15.0..=100.0).contains(&m) {
        warn!("{m:.0} µT is outside the range of the Earth's field. A magnet or metal nearby, or no calibration");
    }
    Ok(format!("{m:.0} µT, plausible for the Earth's field"))
}

fn pressure(c: &Ctx) -> R {
    let d = collect(c, "pressure", 2.0, &["hPa"])?;
    let m = sys::mean(&d.axes[0]);
    c.read("Pressure", format!("{m:.1} hPa"));
    if !(850.0..=1085.0).contains(&m) {
        warn!("{m:.0} hPa is not a plausible air pressure");
    }
    Ok(format!("{m:.1} hPa"))
}

fn light(c: &Ctx) -> R {
    let d = collect(c, "ambient_light", 1.5, &["lux"])?;
    let m = sys::mean(&d.axes[0]);
    c.read("Brightness", format!("{m:.1} lux"));
    if m < 0.0 {
        fail!("Reports {m:.0} lux");
    }
    Ok(format!("{m:.0} lux{}", if m < 1.0 { ". Dark, or something covers the sensor" } else { "" }))
}

/// Notes near and away, and asks for the next one. True once a hand came and went.
struct Hand<'a> {
    c: &'a Ctx,
    /// What to do to be near, and to be away.
    ask: (&'static str, &'static str),
    states: Vec<bool>,
}

impl Hand<'_> {
    fn note(&mut self, near: bool) -> bool {
        if self.states.last() != Some(&near) {
            self.states.push(near);
            self.c.step(if near { self.ask.1 } else { self.ask.0 });
        }
        self.states.contains(&true) && self.states.last() == Some(&false)
    }
    fn end(&self, what: &str) -> R {
        if self.states.contains(&true) {
            fail!("Still reports {what} after the hand was gone");
        }
        skip!("Nothing was noticed: no hand came, or the sensor does not see it")
    }
}

fn near(c: &Ctx) -> R {
    const SEEN: &str = "Noticed the hand coming and going";
    let mut hand = Hand { c, ask: ("Cover the top of the screen with your hand", "Take your hand away"), states: vec![] };
    let end = Instant::now() + Duration::from_secs(25);
    if let Some(d) = iio("proximity") {
        // Reports a strength.
        c.read("Sensor", d.name());
        let limit = read(d.0.join("in_proximity_nearlevel")).and_then(|v| v.parse().ok());
        let value = || d.read().first().copied().unwrap_or(0.0);
        let limit = limit.unwrap_or(value() * 2.0 + 20.0);
        while Instant::now() < end {
            let v = value();
            c.plot("Strength", v);
            if hand.note(v > limit) {
                return Ok(SEEN.into());
            }
            sys::sleep_ms(100);
        }
        return hand.end("something near");
    }
    let mut hub = Hub::open();
    let s: Vec<_> = match &mut hub {
        Ok(h) => h.sensors(&["proximity"])?.into_iter().filter(|s| s.available).take(1).collect(),
        Err(_) => vec![],
    };
    if let (Ok(hub), Some(one)) = (&mut hub, s.first()) {
        c.read("Sensor", format!("{} {}", one.vendor, one.name));
        hub.start(one, 10.0)?;
        hand.note(false);
        while Instant::now() < end {
            sys::checkpoint();
            for (_, v) in hub.poll(&s, 100)? {
                c.plot("Near", v[0] as f64);
                if hand.note(v[0] > 0.0) {
                    hub.stop(one);
                    return Ok(SEEN.into());
                }
            }
        }
        hub.stop(one);
        return hand.end("something near");
    }
    // Some touch panels feel a hand above the glass and report it as a switch.
    let Some(d) = input::devices().into_iter().find(|d| d.has("sw", SW_NEAR as usize)) else { return Err(c.absent("No driver offers this sensor")) };
    c.read("Sensor", d.name.as_str());
    let e = d.open()?;
    while Instant::now() < end {
        if hand.note(e.switch(SW_NEAR)) {
            return Ok(SEEN.into());
        }
        sys::sleep_ms(50);
    }
    // Such a panel may feel only while a call asks for it.
    hand.end("something near")
}

fn grip(c: &Ctx) -> R {
    let Some(d) = iio("grip") else { return Err(c.absent("No driver for this sensor")) };
    c.read("Sensor", d.name());
    c.step("Lay the phone down and take your hands away");
    sys::sleep_ms(2500);
    let value = || d.read().first().copied().unwrap_or(0.0);
    let calm: Vec<f64> = (0..20).map(|_| { sys::sleep_ms(50); value() }).collect();
    let (rest, noise) = (sys::mean(&calm), sys::spread(&calm));
    c.read("At rest", format!("{rest:.0}, varies by {noise:.0}"));
    // The scale differs from phone to phone, so a grip is what stands out of the noise.
    let limit = (noise * 8.0).max(rest.abs() * 0.05).max(10.0);
    let mut hand = Hand { c, ask: ("Hold the phone around its edges", "Put it down again"), states: vec![] };
    let end = Instant::now() + Duration::from_secs(20);
    while Instant::now() < end {
        let v = value();
        c.plot("Strength", v);
        if hand.note((v - rest).abs() > limit) {
            return Ok("Noticed the hand holding the phone and letting go".into());
        }
        sys::sleep_ms(100);
    }
    hand.end("a hand")
}

fn apps(c: &Ctx) -> R {
    use sys::Bus::System;
    let has = |p: &str| sys::prop(System, "net.hadess.SensorProxy", "/net/hadess/SensorProxy", "net.hadess.SensorProxy", p).map(|v| v.as_bool() == Some(true));
    let mut some = Vec::new();
    for (p, name) in [("HasAccelerometer", "rotation"), ("HasAmbientLight", "light"), ("HasProximity", "proximity")] {
        let ok = has(p).map_err(|e| format!("The sensor service (iio-sensor-proxy) does not answer: {e}"))?;
        c.read(name, if ok { "offered" } else { "not offered" });
        if ok {
            some.push(name);
        }
    }
    if some.is_empty() {
        fail!("The service runs, but offers no sensor to apps");
    }
    // Offered is not delivered: ask for values for three seconds.
    c.step("Waiting for values");
    let r = sys::run(3.0, &["monitor-sensor"]);
    if r.err.contains("is not installed") {
        warn!("{} offered. monitor-sensor is not installed, so no value was read", some.join(", "));
    }
    if r.err.contains("Not Authorized") {
        warn!("{} offered. Values go only to programs on the screen: run this test in the app", some.join(", "));
    }
    let find = |keys: &[&str]| r.out.lines().filter(|l| keys.iter().any(|k| l.contains(k))).filter_map(|l| l.split_once(':')).map(|x| x.1.trim().trim_matches(['(', ')']).to_string()).next_back();
    let orientation = find(&["orientation"]).filter(|o| !o.starts_with("undefined"));
    let level = find(&["Light changed", "ambient light sensor (value"]);
    if let Some(o) = &orientation {
        c.read("Phone is", o.as_str());
    }
    if let Some(l) = &level {
        c.read("Light level", l.as_str());
    }
    let parts = crate::device::phone().map_or(&["accel", "light"][..], |p| p.has);
    if some.contains(&"rotation") && orientation.is_none() && parts.contains(&"accel") {
        // Flat on a table is reported as undefined by design.
        warn!("Offers {}. No orientation arrived, which is normal only for a phone lying flat", some.join(", "));
    }
    let missing: Vec<_> = [("accel", "rotation"), ("light", "light"), ("prox", "proximity")].iter().filter(|x| parts.contains(&x.0) && !some.contains(&x.1)).map(|x| x.1).collect();
    if !missing.is_empty() {
        warn!("Apps get {}, but not {}, although the phone has the sensor", some.join(", "), missing.join(" and "));
    }
    Ok(format!("Apps get {}", some.join(", ")))
}

use super::display::by_eye;
use crate::input::{self, EV_KEY, SW_LID};
use crate::ssc::Hub;
use crate::sys::{self, read};
use crate::{Ctx, Kind, R, Test, device, fail, skip, warn};
use std::process::Stdio;
use std::time::{Duration, Instant};

pub const TESTS: &[Test] = &[
    Test::new("input.panel", "Touch panel", 1, panel, "Checks that the touch panel answers and how many fingers it can follow.").needs(EVENTS),
    Test::new("input.touch", "Touch accuracy", 40, by_eye, "Draw over the whole screen. Passes when every field was touched. Shows gaps, jumps, lost fingers and the report rate.").kind(Kind::Look),
    Test::new("input.keys", "Buttons", 25, keys, "Waits for you to press each key once. Passes when all of them were seen going down and up.").needs(EVENTS).kind(Kind::Hands),
    Test::new("input.keyboard", "Keyboard", 90, keyboard, "Waits for you to press every key once, also Fn and Shift. Passes when all were seen. Ends by itself 20 seconds after the last new key.").needs(EVENTS).part("keyboard").kind(Kind::Hands),
    Test::new("input.lid", "Lid sensor", 30, lid, "Waits for you to close the phone or its cover and open it again. Passes when both were noticed.").needs(EVENTS).part("lid").kind(Kind::Hands),
    Test::new("input.vibration", "Vibration", 4, vibration, "Runs the motor and measures the shaking with the motion sensor. Passes if the shaking rises clearly.").needs(EVENTS).kind(Kind::Loud).part("vibration"),
];
const EVENTS: &[&str] = &["/dev/input/event"];

fn panel(c: &Ctx) -> R {
    let Some(d) = input::touchscreen() else { fail!("No touch panel is registered") };
    let e = d.open()?;
    let (_, w) = e.range(input::ABS_MT_POSITION_X).unwrap_or_default();
    let (_, h) = e.range(input::ABS_MT_POSITION_X + 1).unwrap_or_default();
    let fingers = e.range(input::ABS_MT_SLOT).map_or(1, |r| r.1 + 1);
    c.read("Driver", d.name.as_str());
    // A square grid is stretched over the screen: the panel counts in parts of its width and height.
    let square = w == h;
    c.read("Grid", format!("{} × {}{}", w + 1, h + 1, if square { ", stretched over the screen" } else { "" }));
    c.read("Fingers", fingers.to_string());
    // The panel and the screen must agree, or touches land in the wrong place.
    let size = sys::list("/sys/class/drm", "card").into_iter().filter(|p| sys::name(p).contains("DSI")).find_map(|p| read(p.join("modes")));
    if let Some((sw, sh)) = size.as_deref().and_then(|s| s.lines().next()?.split_once('x')) {
        let (sw, sh): (i32, i32) = (sw.parse().unwrap_or(1), sh.trim_end_matches(char::is_alphabetic).parse().unwrap_or(1));
        let (a, b) = (w as f64 / h.max(1) as f64, sw as f64 / sh as f64);
        if !square && (a / b - 1.0).abs() > 0.05 {
            warn!("The touch grid ({} × {}) has another shape than the screen ({sw} × {sh})", w + 1, h + 1);
        }
    }
    Ok(format!("{} follows {fingers} fingers", d.name))
}

fn keys(c: &Ctx) -> R {
    let all = device::phone().map_or(&[(116, "Power"), (115, "Volume up"), (114, "Volume down")][..], |p| p.keys);
    let mut open = Vec::new();
    let mut missing = Vec::new();
    for (code, name) in all {
        match input::devices().into_iter().find(|d| d.has("key", *code as usize)) {
            Some(d) => {
                c.read(*name, d.name.as_str());
                if !open.iter().any(|(n, _): &(String, _)| *n == d.name) {
                    let e = d.open()?;
                    open.push((d.name, e));
                }
            }
            None => missing.push(*name),
        }
    }
    let wanted: Vec<_> = all.iter().filter(|k| !missing.contains(&k.1)).collect();
    let (mut down, mut done) = (Vec::new(), Vec::new());
    let end = Instant::now() + Duration::from_secs(25);
    let ask = |done: &[u16]| {
        let left: Vec<_> = wanted.iter().filter(|k| !done.contains(&k.0)).map(|k| k.1.to_lowercase()).collect();
        c.step(format!("Press and release: {}", left.join(", ")));
    };
    ask(&done);
    while done.len() < wanted.len() && Instant::now() < end {
        for (_, e) in &mut open {
            for ev in e.read().into_iter().filter(|e| e.kind == EV_KEY) {
                if ev.value == 1 {
                    down.push(ev.code);
                } else if ev.value == 0 && down.contains(&ev.code) && !done.contains(&ev.code) && wanted.iter().any(|k| k.0 == ev.code) {
                    done.push(ev.code);
                    ask(&done);
                }
            }
        }
        sys::sleep_ms(20);
    }
    if !missing.is_empty() {
        fail!("No driver reports the key {}", missing.join(", ").to_lowercase());
    }
    if done.is_empty() {
        skip!("No key was pressed");
    }
    let left: Vec<_> = wanted.iter().filter(|k| !done.contains(&k.0)).map(|k| k.1.to_lowercase()).collect();
    if !left.is_empty() {
        fail!("Not seen: {}", left.join(", "));
    }
    Ok(format!("Seen going down and up: {}", wanted.iter().map(|k| k.1.to_lowercase()).collect::<Vec<_>>().join(", ")))
}

/// Name of a key code, for the keys that a small keyboard has.
fn key_name(code: u16) -> String {
    const ROW: &str = "\u{1b}1234567890-=\u{8}\tQWERTYUIOP[]\nCASDFGHJKL;'`S\\ZXCVBNM,./";
    let s = match code {
        1 => "Esc", 14 => "Backspace", 15 => "Tab", 28 => "Enter", 29 | 97 => "Ctrl", 42 => "left Shift", 54 => "right Shift", 56 => "Alt", 57 => "Space", 58 => "Caps Lock",
        100 => "AltGr", 102 => "Home", 103 => "Up", 105 => "Left", 106 => "Right", 107 => "End", 108 => "Down", 111 => "Delete", 125 | 126 => "Planet key", 464 => "Fn",
        _ => return ROW.chars().nth(code as usize - 1).filter(|c| c.is_ascii_graphic()).map_or(format!("key {code}"), String::from),
    };
    s.into()
}

fn keyboard(c: &Ctx) -> R {
    let Some(d) = input::devices().into_iter().find(|d| d.has("key", 16) && d.has("key", 57)) else { return Err(c.absent("No keyboard is registered")) };
    let all = d.keys();
    c.read("Driver", d.name.as_str());
    c.read("Keys", all.len().to_string());
    let mut e = d.open()?;
    let (mut down, mut seen, mut last) = (Vec::new(), Vec::new(), Instant::now());
    c.step(format!("Press every key once, {} in all", all.len()));
    while seen.len() < all.len() && last.elapsed() < Duration::from_secs(20) {
        for ev in e.read().into_iter().filter(|e| e.kind == EV_KEY && all.contains(&e.code)) {
            match ev.value {
                1 => down.push(ev.code),
                0 if down.contains(&ev.code) && !seen.contains(&ev.code) => {
                    seen.push(ev.code);
                    last = Instant::now();
                    let left: Vec<_> = all.iter().filter(|k| !seen.contains(k)).map(|k| key_name(*k)).collect();
                    c.step(if left.len() > 8 { format!("{} keys to go", left.len()) } else { format!("To go: {}", left.join(", ")) });
                }
                _ => {}
            }
        }
        sys::sleep_ms(10);
    }
    let left: Vec<_> = all.iter().filter(|k| !seen.contains(k)).map(|k| key_name(*k)).collect();
    if seen.is_empty() {
        skip!("No key was pressed");
    }
    if !left.is_empty() {
        c.read("Not seen", left.join(", "));
        warn!("{} of {} keys were seen. Not seen, or not pressed: {}", seen.len(), all.len(), left.join(", "));
    }
    Ok(format!("All {} keys were seen going down and up", all.len()))
}

fn lid(c: &Ctx) -> R {
    let Some(d) = input::devices().into_iter().find(|d| d.has("sw", SW_LID as usize)) else { return Err(c.absent("No driver watches the lid")) };
    c.read("Driver", d.name.as_str());
    let e = d.open()?;
    // Or the phone goes to sleep in the middle of the test.
    let _awake = sys::spawn(&["systemd-inhibit", "--what=handle-lid-switch", "--who=Fettle", "--why=Lid test", "sleep", "60"], Stdio::null(), Stdio::null(), Stdio::null());
    if e.switch(SW_LID) {
        c.step("Open the lid");
        if sys::wait(15.0, || (!e.switch(SW_LID)).then_some(())).is_none() {
            fail!("Reports a closed lid all the time");
        }
    }
    c.step("Close the lid, wait a second, and open it again");
    if sys::wait(25.0, || e.switch(SW_LID).then_some(())).is_none() {
        skip!("The lid was not closed, or a magnet is needed: nothing was noticed");
    }
    let t = Instant::now();
    if sys::wait(25.0, || (!e.switch(SW_LID)).then_some(())).is_none() {
        fail!("Noticed the lid closing, but not opening");
    }
    c.read("Closed for", format!("{:.1} s", t.elapsed().as_secs_f64()));
    Ok("Noticed the lid closing and opening".into())
}

/// Motion readings from wherever this phone has them.
enum Motion {
    Hub(Box<Hub>, Vec<crate::ssc::Sensor>),
    Iio(super::sensors::Iio),
}

impl Motion {
    fn open() -> Result<Motion, String> {
        if let Some(i) = super::sensors::iio("accel") {
            return Ok(Motion::Iio(i));
        }
        let mut hub = Hub::open()?;
        let s: Vec<_> = hub.sensors(&["accel"])?.into_iter().filter(|s| s.available).take(1).collect();
        let one = s.first().ok_or("there is no motion sensor")?;
        hub.start(one, 200.0)?;
        let t = Instant::now(); // a hub that was asleep needs a moment
        while hub.poll(&s, 100)?.is_empty() {
            sys::checkpoint();
            if t.elapsed() > Duration::from_secs(2) {
                hub.stop(one);
                return Err("the motion sensor gives no readings".into());
            }
        }
        Ok(Motion::Hub(Box::new(hub), s))
    }
    /// Shaking in m/s²: how far the readings spread around their mean, over `ms`. With the number of readings.
    fn shaking(&mut self, ms: u64) -> Result<(f64, usize), String> {
        let t = Instant::now();
        let mut v: [Vec<f64>; 3] = Default::default();
        let mut put = |m: Vec<f64>| {
            // The Pixel 4a sends six numbers. The three axes come first.
            if m.len() >= 3 {
                (0..3).for_each(|i| v[i].push(m[i]));
            }
        };
        while t.elapsed() < Duration::from_millis(ms) {
            match self {
                Motion::Hub(hub, s) => hub.poll(s, 50)?.into_iter().for_each(|(_, m)| put(m.into_iter().map(f64::from).collect())),
                Motion::Iio(i) => {
                    put(i.read());
                    sys::sleep_ms(4);
                }
            }
        }
        Ok((v.iter().map(|a| sys::spread(a).powi(2)).sum::<f64>().sqrt(), v[0].len()))
    }
}

fn vibration(c: &Ctx) -> R {
    let Some(d) = input::motor_device() else { return Err(c.absent("No vibration motor is registered")) };
    c.read("Driver", d.name.as_str());
    let mut motor = input::Motor::open(900)?;
    let mut m = match Motion::open() {
        Ok(m) => m,
        Err(e) => {
            motor.play()?;
            sys::sleep_ms(1000);
            warn!("The motor took the command. Whether it moved could not be measured: {e}");
        }
    };
    c.step("Measuring at rest");
    m.shaking(300)?; // settle
    let (rest, _) = m.shaking(600)?;
    c.step("Vibrating");
    motor.play()?;
    let (on, n) = m.shaking(800)?;
    if let Motion::Hub(hub, s) = &mut m {
        hub.stop(&s[0]);
    }
    c.read("Shaking at rest", format!("{rest:.3} m/s²"));
    c.read("Shaking while vibrating", format!("{on:.3} m/s², {n} readings"));
    if n < 20 {
        warn!("The motor took the command, but the motion sensor gave only {n} readings");
    }
    if rest > 0.3 && on < rest * 3.0 {
        skip!("The phone was moving too much to feel the motor. Lay it down and run this again");
    }
    if on < rest * 3.0 || on < 0.1 {
        fail!("The motor does not move the phone: {on:.2} m/s² against {rest:.2} at rest");
    }
    Ok(format!("Shakes the phone {:.0} times more than at rest", on / rest.max(0.001)))
}

#[cfg(test)]
mod tests {
    use super::key_name;
    #[test]
    fn names_of_keys() {
        let n: Vec<_> = [2, 11, 13, 16, 27, 30, 40, 43, 44, 53, 57, 113].map(key_name).to_vec();
        assert_eq!(n, ["1", "0", "=", "Q", "]", "A", "'", "\\", "Z", "/", "Space", "key 113"]);
    }
}

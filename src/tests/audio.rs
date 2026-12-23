use super::display::by_eye;
use crate::input::{self, SW_HEADPHONE, SW_MICROPHONE};
use crate::sys::{self, read};
use crate::{Ctx, Kind, R, Stop, Test, device, fail, skip, warn};
use serde_json::Value;
use std::f64::consts::TAU;
use std::io::{Read, Write};
use std::process::Stdio;

const LOGS: &[&str] = &["cs35l41", "q6", "asoc", "wcd", "rt5514", "snd", "swr", "audio", "mt6797-afe", "mt6351", "tas25", "aw87"];
const RATE: f64 = 48000.0;
/// Test tone. Phone speakers and microphones are both good here, and hum and fans are not.
const TONE: f64 = 1500.0;

pub const TESTS: &[Test] = &[
    Test::new("audio.card", "Sound chip", 2, card, "Checks that the sound card has a driver and that apps get an output and an input.").logs(LOGS),
    Test::new("audio.speaker", "Speakers", 7, speaker, "Plays a short tone on the left and on the right and listens with the microphones. Passes if both are heard.").kind(Kind::Loud).part("speaker").logs(LOGS),
    Test::new("audio.mic", "Microphones", 10, mic, "Plays a tone and compares what each microphone hears with silence. Passes if every microphone hears it.").kind(Kind::Loud).part("mic").logs(LOGS),
    Test::new("audio.earpiece", "Earpiece", 6, earpiece, "Plays a tone in the speaker for calls and listens with a microphone. Passes if it is heard.").kind(Kind::Loud).part("earpiece").logs(LOGS),
    Test::new("audio.listen", "Sound by ear", 30, by_eye, "Plays left, right and a rising sweep, records your voice and plays it back. Listen for rattling and noise.").kind(Kind::Look),
    Test::new("audio.jack", "Headphone socket", 30, jack, "Waits for you to plug in a headset. Passes when the phone notices it. Tells headphones and headsets apart.").needs(&["/dev/input/event"]).kind(Kind::Hands).part("jack").logs(LOGS),
];

fn pactl(what: &str) -> Result<Vec<Value>, Stop> {
    if sys::is_root() && device::session().is_none() {
        skip!("Nobody is logged in on the screen, so there is no sound service to ask");
    }
    let r = device::run_in_session(6.0, &["pactl", "-f", "json", "list", what]);
    if !r.ok {
        fail!("The sound service does not answer: {}", r.why());
    }
    Ok(serde_json::from_str::<Value>(&r.out).ok().and_then(|v| v.as_array().cloned()).unwrap_or_default())
}

/// Name of the first built-in device whose active port is of this type.
fn port(what: &str, kind: &str) -> Result<Option<String>, Stop> {
    Ok(pactl(what)?.iter().filter(|s| s["name"].as_str().is_some_and(|n| n.starts_with("alsa_"))).find(|s| port_type(s).is_some_and(|t| t == kind)).and_then(|s| s["name"].as_str().map(String::from)))
}

/// Type of the active port, such as `speaker`.
fn port_type(s: &Value) -> Option<String> {
    let p = s["ports"].as_array()?.iter().find(|p| p["name"] == s["active_port"])?;
    Some(p["type"].as_str()?.to_lowercase())
}

fn card(c: &Ctx) -> R {
    let cards: Vec<_> = read("/proc/asound/cards").unwrap_or_default().lines().filter(|l| l.contains("]:")).map(|l| l.trim().to_string()).collect();
    for x in &cards {
        c.read("Card", x.as_str());
    }
    if cards.is_empty() {
        fail!("No sound card. Its driver did not start");
    }
    let mut n = [0, 0];
    for (i, what) in ["sinks", "sources"].into_iter().enumerate() {
        for s in pactl(what)? {
            let name = s["name"].as_str().unwrap_or("");
            if name.ends_with(".monitor") || !name.starts_with("alsa_") {
                continue;
            }
            n[i] += 1;
            c.read(["Output", "Input"][i], s["description"].as_str().unwrap_or(name));
        }
    }
    if n[0] == 0 || n[1] == 0 {
        fail!("Apps get {} outputs and {} inputs", n[0], n[1]);
    }
    Ok(format!("Apps get {} outputs and {} inputs", n[0], n[1]))
}

/// Level of one frequency in dB relative to full scale (Goertzel).
fn level(x: &[f64], hz: f64) -> f64 {
    let k = 2.0 * (TAU * hz / RATE).cos();
    let (mut a, mut b) = (0.0, 0.0);
    for v in x {
        (a, b) = (v + k * a - b, a);
    }
    let power = (a * a + b * b - k * a * b) / (x.len() as f64 / 2.0).powi(2);
    10.0 * power.max(1e-14).log10()
}

/// How far the tone stands out of its surroundings, in dB.
fn stands_out(x: &[f64]) -> f64 {
    // Whole tenths of a second hold whole periods of all of these.
    let around: Vec<f64> = [-170.0, -110.0, -70.0, 70.0, 110.0, 170.0].iter().map(|d| 10f64.powf(level(x, TONE + d) / 10.0)).collect();
    level(x, TONE) - 10.0 * sys::mean(&around).log10()
}

/// Stereo samples: silence, then the tone on the channels named in each part.
fn tones(parts: &[(bool, bool)], secs: f64) -> Vec<u8> {
    let n = (secs * RATE) as usize;
    let mut v = Vec::new();
    for (l, r) in parts {
        for i in 0..n {
            // Soft edges, or the speaker clicks.
            let edge = (i.min(n - i) as f64 / (RATE * 0.02)).min(1.0);
            let s = (0.35 * edge * (TAU * TONE * i as f64 / RATE).sin() * 32767.0) as i16;
            v.extend((if *l { s } else { 0 }).to_le_bytes());
            v.extend((if *r { s } else { 0 }).to_le_bytes());
        }
    }
    v
}

/// Play `parts` of `secs` each and record at the same time. Returns the recording per channel.
fn loopback(c: &Ctx, kind: &str, inp: &str, parts: &[(bool, bool)], secs: f64) -> Result<Vec<Vec<f64>>, Stop> {
    if !sys::which("pw-cat") {
        skip!("pw-cat is not installed (package pipewire-bin)");
    }
    let Some(out) = port("sinks", kind)? else { fail!("The sound service offers no {kind}") };
    // A known volume. The user's own comes back afterwards.
    let volume = |what: &str, name: &str| -> Option<(Vec<String>, bool)> {
        let s = pactl(&format!("{what}s")).ok()?.into_iter().find(|s| s["name"] == name)?;
        // One number for each channel.
        Some((s["volume"].as_object()?.values().map(|c| c["value"].to_string()).collect(), s["mute"] == true))
    };
    let set = |what: &str, name: &str, v: &[String], mute: bool| {
        let (volume, muted) = (format!("set-{what}-volume"), format!("set-{what}-mute"));
        sys::run(4.0, &["pactl", &volume, name].into_iter().chain(v.iter().map(String::as_str)).collect::<Vec<_>>());
        sys::run(4.0, &["pactl", &muted, name, if mute { "1" } else { "0" }]);
    };
    let old = [("sink", out.as_str()), ("source", inp)].map(|(w, n)| (w, n.to_string(), volume(w, n)));
    let _back = sys::Guard(|| {
        for (w, n, v) in &old {
            if let Some((v, mute)) = v {
                set(w, n, v, *mute);
            }
        }
    });
    set("sink", &out, &[format!("{}%", device::phone().map_or(50, |p| p.volume))], false);
    set("source", inp, &["100%".into()], false);
    c.read("Speaker device", out.as_str());
    c.read("Microphone device", inp);

    let cat = |mode: &'static str, target: &str, stdin, stdout| {
        let mut a = vec!["pw-cat", mode, "--target", target];
        a.extend(PLAIN);
        a.push("-");
        sys::spawn(&a, stdin, stdout, Stdio::null()).map_err(|e| format!("pw-cat: {e}"))
    };
    let mut rec = cat("--record", inp, Stdio::null(), Stdio::piped())?;
    let mut src = rec.0.stdout.take().unwrap();
    // Recording starts after a second or so; wait for the first sound before playing.
    let mut head = [0u8; 4];
    if !sys::readable(&src, 6.0) || src.read_exact(&mut head).is_err() {
        fail!("The microphone gives no data");
    }
    let total = ((parts.len() as f64 * secs + 1.2) * RATE) as usize * 4;
    let reader = std::thread::spawn(move || {
        let mut v = vec![0u8; total];
        let mut n = 0;
        while n < total {
            match src.read(&mut v[n..]) {
                Ok(0) | Err(_) => break,
                Ok(k) => n += k,
            }
        }
        v.truncate(n);
        v
    });
    let mut play = cat("--playback", &out, Stdio::piped(), Stdio::null())?;
    let sound = tones(parts, secs);
    let mut to = play.0.stdin.take().unwrap();
    // On the side: a dead speaker takes nothing, and this thread has to put the volume back.
    let writer = std::thread::spawn(move || to.write_all(&sound));
    let limit = parts.len() as f64 * secs + 6.0;
    if sys::wait(limit, || reader.is_finished().then_some(())).is_none() {
        fail!("The recording stopped before the end");
    }
    if !writer.is_finished() || writer.join().is_ok_and(|r| r.is_err()) {
        fail!("The speaker takes no data");
    }
    let v = reader.join().unwrap();
    let ch = |i: usize| v.as_chunks::<4>().0.iter().map(|f| i16::from_le_bytes([f[i], f[i + 1]]) as f64 / 32768.0).collect::<Vec<_>>();
    Ok(vec![ch(0), ch(2)])
}

/// Loudness of the tone over time, in steps of a tenth of a second.
fn curve(x: &[f64]) -> Vec<f64> {
    x.as_chunks::<4800>().0.iter().map(|w| stands_out(w)).collect()
}

/// Longest stretch in which the tone stands out by 10 dB, starting at `from`. (start, length)
fn heard(curve: &[f64], from: usize) -> (usize, usize) {
    let mut best = (from, 0);
    let mut i = from;
    while i < curve.len() {
        let n = curve[i..].iter().take_while(|d| **d > 10.0).count();
        if n > best.1 {
            best = (i, n);
        }
        i += n + 1;
    }
    best
}

fn speaker(c: &Ctx) -> R {
    // left, pause, right: the pause separates the two in the recording.
    c.step("Playing left, then right");
    let Some(inp) = port("sources", "mic")? else { fail!("The sound service offers no built-in microphone") };
    let ch = loopback(c, "speaker", &inp, &[(false, false), (true, false), (false, false), (false, true)], 0.7)?;
    let best = ch.iter().map(|x| curve(x)).max_by(|a, b| a.iter().sum::<f64>().total_cmp(&b.iter().sum::<f64>())).unwrap();
    best.iter().for_each(|d| c.plot("Tone above noise dB", *d));
    let mut bursts = Vec::new();
    let mut at = 0;
    while at < best.len() {
        let n = best[at..].iter().take_while(|d| **d > 10.0).count();
        if n >= 4 {
            bursts.push((at, sys::mean(&best[at..at + n])));
        }
        at += n + 1;
    }
    for (at, db) in &bursts {
        c.read(format!("Tone after {:.1} s", *at as f64 / 10.0), format!("{db:.0} dB above the noise"));
    }
    match bursts[..] {
        [] => fail!("No tone was heard. Either the speakers or the microphones do not work"),
        // The recording starts at an unknown moment, so one burst alone cannot be named.
        [_] => fail!("Only one of the two speakers was heard"),
        [(_, l), (_, r), ..] => {
            if (l - r).abs() > 25.0 {
                warn!("Both are heard, but one is much weaker: left {l:.0} dB, right {r:.0} dB");
            }
            Ok(format!("Left and right are heard, {l:.0} and {r:.0} dB above the noise"))
        }
    }
}

/// A microphone or speaker of the sound card, and the profile of the card that has it together with another kind.
struct Port {
    card: String,
    title: String,
    profile: String,
}

/// Every port of one kind. The card may offer only one of them at a time, each in a profile of its own.
fn ports(cards: &[Value], kind: &str, with: &str) -> Vec<Port> {
    let mut found = Vec::new();
    for card in cards.iter().filter(|c| c["name"].as_str().is_some_and(|n| n.starts_with("alsa_"))) {
        let all: Vec<&Value> = card["ports"].as_object().into_iter().flat_map(|p| p.values()).filter(|p| p["availability"] != "not available").collect();
        let of = |k: &'static str, p: &Value| p[k].as_str().unwrap_or("").to_lowercase();
        let profiles = |p: &Value| p["profiles"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect::<Vec<_>>();
        let other: Vec<String> = all.iter().filter(|p| of("type", p) == with).flat_map(|p| profiles(p)).collect();
        for p in all.iter().filter(|p| of("type", p) == kind) {
            let best = profiles(p).into_iter().filter(|x| other.contains(x)).max_by_key(|x| (*x == card["active_profile"], card["profiles"][x]["priority"].as_i64()));
            if let Some(profile) = best {
                found.push(Port { card: card["name"].as_str().unwrap_or("").into(), title: p["description"].as_str().unwrap_or(kind).into(), profile });
            }
        }
    }
    found
}

/// Puts the card into the profile it has now and its devices back to their ports, however the test ends.
fn keep_profiles(cards: &[Value]) -> sys::Guard<impl FnMut()> {
    // (kind, device, active port)
    let ports = || -> Vec<(&str, String, String)> {
        let of = |w: &'static str| pactl(&format!("{w}s")).unwrap_or_default().into_iter().filter_map(move |s| Some((w, s["name"].as_str()?.to_string(), s["active_port"].as_str()?.to_string())));
        of("sink").chain(of("source")).collect()
    };
    let before = ports();
    let old: Vec<_> = cards.iter().filter_map(|c| Some((c["name"].as_str()?.to_string(), c["active_profile"].as_str()?.to_string()))).collect();
    sys::Guard(move || {
        for (card, profile) in &old {
            if pactl("cards").is_ok_and(|all| all.iter().any(|c| c["name"] == card.as_str() && c["active_profile"] != profile.as_str())) {
                device::run_in_session(5.0, &["pactl", "set-card-profile", card, profile]);
            }
        }
        for (w, name, port) in ports().iter().filter_map(|now| before.iter().find(|b| (b.0, &b.1) == (now.0, &now.1) && b.2 != now.2)) {
            device::run_in_session(5.0, &["pactl", &format!("set-{w}-port"), name, port]);
        }
    })
}

/// Switch the card to this port and wait for the device apps would see.
fn device_of(p: &Port, what: &str, kind: &str) -> Result<String, String> {
    device::run_in_session(5.0, &["pactl", "set-card-profile", &p.card, &p.profile]);
    let is_it = |s: &Value| s["ports"].as_array().is_some_and(|all| all.iter().any(|x| x["description"] == p.title.as_str())) && !s["name"].as_str().unwrap_or("").ends_with(".monitor");
    let Some((name, port)) = sys::wait(4.0, || {
        let s = pactl(what).ok()?.into_iter().find(is_it)?;
        let port = s["ports"].as_array()?.iter().find(|x| x["description"] == p.title.as_str())?["name"].as_str()?.to_string();
        Some((s["name"].as_str()?.to_string(), port))
    }) else {
        return Err(format!("The sound service lists the {}, but does not offer it", p.title.to_lowercase()));
    };
    // One device can hold several ports.
    device::run_in_session(5.0, &["pactl", if kind == "mic" { "set-source-port" } else { "set-sink-port" }, &name, &port]);
    sys::sleep_ms(300);
    Ok(name)
}

fn mic(c: &Ctx) -> R {
    let cards = pactl("cards")?;
    let mics = ports(&cards, "mic", "speaker");
    if mics.is_empty() {
        fail!("The sound service offers no built-in microphone");
    }
    let _back = keep_profiles(&cards);
    let mut heard_by: Vec<(String, f64)> = Vec::new();
    let mut twins = false;
    for m in &mics {
        c.step(format!("Playing a tone for the {}", m.title.to_lowercase()));
        let source = device_of(m, "sources", "mic")?;
        let channels = pactl("sources")?.iter().find(|s| s["name"] == source.as_str()).and_then(|s| Some(s["channel_map"].as_str()?.split(',').count())).unwrap_or(1).min(2);
        let ch = loopback(c, "speaker", &source, &[(false, false), (true, true), (true, true)], 0.7)?;
        for (i, x) in ch.iter().take(channels).enumerate() {
            let name = if channels == 1 { m.title.clone() } else { format!("{} {}", m.title, i + 1) };
            let k = curve(x);
            k.iter().for_each(|d| c.plot(&format!("{name} dB"), *d));
            let (at, n) = heard(&k, 0);
            let v = if n >= 4 { sys::mean(&k[at..at + n]) } else { 0.0 };
            // The very first samples hold the click of the microphone switching on.
            let quiet = x.get(9600..24000).unwrap_or(x);
            let noise = 20.0 * sys::spread(quiet).max(1e-7).log10();
            c.read(name.as_str(), format!("tone {v:.0} dB above the noise, silence at {noise:.0} dB"));
            heard_by.push((name, v));
        }
        twins |= channels == 2 && ch[0] == ch[1];
    }
    let deaf: Vec<_> = heard_by.iter().filter(|x| x.1 == 0.0).map(|x| x.0.to_lowercase()).collect();
    if deaf.len() == heard_by.len() {
        fail!("No microphone hears the tone. Either the microphones or the speakers do not work");
    }
    if !deaf.is_empty() {
        fail!("Hears nothing: {}", deaf.join(", "));
    }
    // Two copies of one signal would hide a dead second microphone.
    if twins {
        warn!("Hears the tone, but both channels carry the same signal: one microphone may be missing");
    }
    let db = heard_by.iter().map(|x| format!("{:.0}", x.1)).collect::<Vec<_>>().join(" and ");
    Ok(match heard_by.len() {
        1 => format!("The microphone hears the tone, {db} dB above the noise"),
        n => format!("All {n} microphones hear the tone, {db} dB above the noise"),
    })
}

fn earpiece(c: &Ctx) -> R {
    let cards = pactl("cards")?;
    let Some(p) = ports(&cards, "earpiece", "mic").into_iter().next() else { return Err(c.absent("The sound service offers no earpiece of its own")) };
    let _back = keep_profiles(&cards);
    c.step("Playing a tone in the earpiece");
    device_of(&p, "sinks", "earpiece")?;
    let Some(inp) = port("sources", "mic")? else { fail!("The sound service offers no built-in microphone") };
    let ch = loopback(c, "earpiece", &inp, &[(false, false), (true, true), (true, true)], 0.7)?;
    let k = curve(&ch[0]);
    k.iter().for_each(|d| c.plot("Tone above noise dB", *d));
    let (at, n) = heard(&k, 0);
    if n < 4 {
        fail!("The tone was not heard");
    }
    Ok(format!("The tone is heard, {:.0} dB above the noise", sys::mean(&k[at..at + n])))
}

fn jack(c: &Ctx) -> R {
    let Some(d) = input::devices().into_iter().find(|d| d.has("sw", SW_HEADPHONE as usize)) else { return Err(c.absent("No driver watches the headphone socket")) };
    c.read("Driver", d.name.as_str());
    let e = d.open()?;
    if e.switch(SW_HEADPHONE) {
        c.step("Unplug the headset, then plug it in again");
        if sys::wait(15.0, || (!e.switch(SW_HEADPHONE)).then_some(())).is_none() {
            warn!("A plug was reported all the time. Is something plugged in?");
        }
    }
    c.step("Plug in a headset");
    if sys::wait(30.0, || e.switch(SW_HEADPHONE).then_some(())).is_none() {
        skip!("Nothing was plugged in");
    }
    sys::sleep_ms(1500); // the microphone is measured after the plug
    let kind = if e.switch(SW_MICROPHONE) { "a headset with a microphone" } else { "headphones without a microphone" };
    c.read("Recognised as", kind);
    let default = device::run_in_session(5.0, &["pactl", "get-default-sink"]).out.trim().to_string();
    match pactl("sinks")?.iter().find(|s| s["name"] == default.as_str()).and_then(port_type).as_deref() {
        Some("headphones" | "headset") => Ok(format!("Noticed {kind}, and the sound goes there")),
        Some(other) => warn!("Noticed {kind}, but the sound still goes to the {other}"),
        None => warn!("Noticed {kind}. The sound goes through a filter, so listen where it comes out"),
    }
}

const PLAIN: [&str; 7] = ["--raw", "--rate", "48000", "--channels", "2", "--format", "s16"];

/// For the page in the app: play the tone on these channels, or a sweep from low to high.
pub fn play(left: bool, right: bool, sweep: bool) -> Result<(), String> {
    let mut p = sys::spawn(&[&["pw-cat", "--playback"][..], &PLAIN, &["-"]].concat(), Stdio::piped(), Stdio::null(), Stdio::null()).map_err(|e| format!("pw-cat: {e}"))?;
    let data = if sweep {
        let (n, mut phase) = ((3.0 * RATE) as usize, 0.0f64);
        (0..n).flat_map(|i| {
            phase += TAU * 100.0 * 80f64.powf(i as f64 / n as f64) / RATE; // 100 Hz to 8 kHz
            let s = ((0.3 * phase.sin() * (i.min(n - i) as f64 / 960.0).min(1.0)) * 32767.0) as i16;
            let b = s.to_le_bytes();
            [b[0], b[1], b[0], b[1]]
        }).collect()
    } else {
        tones(&[(left, right)], 1.2)
    };
    p.0.stdin.take().unwrap().write_all(&data).map_err(|e| e.to_string())?;
    let _ = sys::wait(5.0, || p.0.try_wait().ok().flatten());
    Ok(())
}

/// Record `secs` from the default microphone, then play it.
pub fn echo(secs: f64, recorded: impl FnOnce()) -> Result<(), String> {
    let mut rec = sys::spawn(&[&["pw-cat", "--record"][..], &PLAIN, &["-"]].concat(), Stdio::null(), Stdio::piped(), Stdio::null()).map_err(|e| format!("pw-cat: {e}"))?;
    let mut v = vec![0u8; (secs * RATE) as usize * 4];
    let mut from = rec.0.stdout.take().unwrap();
    if !sys::readable(&from, 6.0) || from.read_exact(&mut v).is_err() {
        return Err("The microphone gives no data".into());
    }
    rec.stop(3.0);
    recorded();
    let mut p = sys::spawn(&[&["pw-cat", "--playback"][..], &PLAIN, &["-"]].concat(), Stdio::piped(), Stdio::null(), Stdio::null()).map_err(|e| format!("pw-cat: {e}"))?;
    p.0.stdin.take().unwrap().write_all(&v).map_err(|e| e.to_string())?;
    let _ = sys::wait(secs + 3.0, || p.0.try_wait().ok().flatten());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn mono(b: &[u8], left: bool) -> Vec<f64> {
        let o = if left { 0 } else { 2 };
        b.as_chunks::<4>().0.iter().map(|f| i16::from_le_bytes([f[o], f[o + 1]]) as f64 / 32768.0).collect()
    }
    #[test]
    fn microphones_in_profiles() {
        let port = |kind: &str, title: &str, profiles: &[&str]| serde_json::json!({"type": kind, "description": title, "availability": "availability unknown", "profiles": profiles});
        let cards = [serde_json::json!({
            "name": "alsa_card.x", "active_profile": "top",
            "profiles": {"top": {"priority": 1}, "bottom": {"priority": 3}, "call": {"priority": 2}},
            "ports": {
                "a": port("Mic", "Bottom", &["bottom", "call"]), "b": port("Mic", "Top", &["top"]),
                "s": port("Speaker", "Speaker", &["top", "bottom"]), "e": port("Earpiece", "Earpiece", &["call"]),
            },
        })];
        let got = |a, b| ports(&cards, a, b).into_iter().map(|p| (p.title, p.profile)).collect::<Vec<_>>();
        let pair = |a: &str, b: &str| (a.to_string(), b.to_string());
        assert_eq!(got("mic", "speaker"), [pair("Bottom", "bottom"), pair("Top", "top")]);
        assert_eq!(got("earpiece", "mic"), [pair("Earpiece", "call")]);
    }

    #[test]
    fn the_tone_is_found_and_silence_is_not() {
        let b = tones(&[(false, false), (true, false), (false, false), (false, true)], 0.7);
        let l = curve(&mono(&b, true));
        assert_eq!(heard(&l, 0), (7, 7));
        assert_eq!(heard(&l, 14).1, 0, "the left channel is silent while the right one plays");
        assert_eq!(heard(&curve(&mono(&b, false)), 0).0, 21);
        assert!((level(&[0.5f64; 4800].iter().enumerate().map(|(i, a)| a * (TAU * TONE * i as f64 / RATE).sin()).collect::<Vec<_>>(), TONE) + 6.0).abs() < 0.1);
    }
    #[test]
    fn noise_alone_is_not_a_tone() {
        let mut x = 1u32;
        let n: Vec<f64> = (0..48000).map(|_| { x = x.wrapping_mul(1664525).wrapping_add(1013904223); (x >> 16) as f64 / 65536.0 - 0.5 }).collect();
        assert!(heard(&curve(&n), 0).1 < 4);
    }
}

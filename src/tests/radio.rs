use crate::input::{self, SW_HEADPHONE};
use crate::nfc::{self as kernel, Nfc};
use crate::sys::{self, Bus::System, Guard, objects, prop, read};
use crate::{Ctx, Kind, R, Test, fail, skip, warn};
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::time::{Duration, Instant};

pub const TESTS: &[Test] = &[
    Test::new("radio.wifi", "Wi-Fi connection", 5, wifi, "Checks the connection and sends 20 packets to the router. Passes if at most one is lost.").part("wifi").logs(&["ath1", "ath10k", "wcn", "mt76", "wlan", "wmt", "firmware crashed"]),
    Test::new("radio.scan", "Wi-Fi networks", 10, scan, "Looks for networks. Passes if some are found; tells which bands were heard.").part("wifi"),
    Test::new("radio.bluetooth", "Bluetooth", 14, bluetooth, "Switches the radio on and looks for devices for ten seconds. Passes if it hears at least one.").part("bluetooth").logs(&["bluetooth", "hci"]),
    Test::new("radio.nfc", "NFC reader", 4, nfc, "Switches the NFC field on and off. Passes if the chip follows.").part("nfc").root().logs(&["nfc"]),
    Test::new("radio.tag", "NFC tag", 30, tag, "Waits for you to hold a bank card, pass or tag to the back. Passes when it is noticed. Nothing is read from it.").part("nfc").root().kind(Kind::Hands),
    Test::new("radio.gps", "Satellite reception", 45, gps, "Starts the receiver and counts satellites. Works best near a window or outside. Your position is not shown or stored.").part("gnss").needs(&["/dev/gnss", "/run/gps-share.sock"]),
    Test::new("radio.fm", "FM radio", 25, fm, "Tunes through the whole band and measures the signal. Passes if at least one station is found. The cable of plugged-in headphones is the antenna. Nothing is played.").part("fm").needs(&["/dev/radio"]).logs(&["fm", "wmt"]),
];

/// Whether the user switched a radio off. `kind` is a word of the kernel, such as `wlan`.
fn switched_off(kind: &str) -> bool {
    sys::list("/sys/class/rfkill", "rfkill").iter().any(|p| read(p.join("type")).as_deref() == Some(kind) && read(p.join("soft")).as_deref() == Some("1"))
}

fn wifi(c: &Ctx) -> R {
    let Some(dev) = sys::list("/sys/class/net", "").into_iter().find(|p| p.join("phy80211").exists()) else { return Err(c.absent("No Wi-Fi driver")) };
    let name = sys::name(&dev);
    c.read("Device", format!("{name}, {}", sys::driver(&dev.join("device")).unwrap_or_default()));
    if switched_off("wlan") {
        skip!("Wi-Fi is switched off in the settings");
    }
    if read(dev.join("operstate")).as_deref() != Some("up") {
        skip!("Not connected to a network. Connect first and run this again");
    }
    let link = sys::run(5.0, &["iw", "dev", &name, "link"]);
    if !link.ok {
        fail!("Cannot read the connection: {}", link.why());
    }
    let link = link.out;
    let get = |k: &str| link.lines().find_map(|l| l.trim().strip_prefix(k)).map(|v| v.trim().to_string());
    let (freq, signal) = (get("freq:").unwrap_or_default(), get("signal:").unwrap_or_default());
    c.read("Frequency", format!("{} MHz", freq.trim_end_matches(".0")));
    c.read("Signal", signal.as_str());
    for (k, l) in [("rx bitrate:", "Receive rate"), ("tx bitrate:", "Send rate")] {
        if let Some(v) = get(k) {
            c.read(l, v);
        }
    }
    let route = sys::run(5.0, &["ip", "-4", "route", "show", "default", "dev", &name]).out;
    let Some(gw) = route.split_whitespace().skip_while(|w| *w != "via").nth(1) else { fail!("Connected, but there is no route to the internet") };
    c.step("Sending 20 packets to the router");
    let p = sys::run(12.0, &["ping", "-n", "-q", "-c", "20", "-i", "0.2", "-W", "1", gw]);
    let loss: f64 = p.out.split(',').find(|s| s.contains("packet loss")).and_then(|s| s.trim().split('%').next()?.parse().ok()).unwrap_or(100.0);
    let avg = p.out.lines().find(|l| l.contains("min/avg")).and_then(|l| l.split('=').nth(1)?.split('/').nth(1)?.parse::<f64>().ok()).map_or("?".into(), |v| format!("{v:.0}"));
    c.read("Lost packets", format!("{loss:.0}%"));
    c.read("Reply after", format!("{avg} ms"));
    if loss >= 100.0 {
        // Some routers do not answer; a finished ARP exchange still proves both directions.
        let arp = sys::run(4.0, &["ip", "neigh", "show", gw, "dev", &name]).out;
        if arp.contains("lladdr") && !arp.contains("FAILED") {
            warn!("Connected at {signal}. The router does not answer to ping, so losses are unknown");
        }
        fail!("Connected, but the router does not answer");
    }
    if loss > 5.0 {
        warn!("{loss:.0}% of the packets are lost at {signal}");
    }
    Ok(format!("{} at {signal}, router answers in {avg} ms", band(freq.parse::<f64>().unwrap_or(0.0))))
}

fn band(mhz: f64) -> &'static str {
    match mhz as u32 {
        2400..=2500 => "2.4 GHz",
        4900..=5924 => "5 GHz",
        5925..=7125 => "6 GHz",
        _ => "Unknown band",
    }
}

fn scan(c: &Ctx) -> R {
    if switched_off("wlan") {
        skip!("Wi-Fi is switched off in the settings");
    }
    c.step("Looking for networks");
    let r = sys::run(20.0, &["nmcli", "-t", "-f", "FREQ,SIGNAL", "device", "wifi", "list", "--rescan", "yes"]);
    if !r.ok {
        fail!("The scan failed: {}", r.why());
    }
    let mut n = std::collections::BTreeMap::new();
    for l in r.out.lines() {
        let Some((f, s)) = l.split_once(':') else { continue };
        let f: f64 = f.trim_end_matches(" MHz").parse().unwrap_or(0.0);
        let e = n.entry(band(f)).or_insert((0, 0));
        e.0 += 1;
        e.1 = e.1.max(s.parse::<i32>().unwrap_or(0));
    }
    if n.is_empty() {
        fail!("No network was heard");
    }
    for (b, (k, best)) in &n {
        c.read(*b, format!("{k} networks, strongest {best}%"));
    }
    let list = n.iter().map(|(b, x)| format!("{} on {b}", x.0)).collect::<Vec<_>>().join(", ");
    if n.len() == 1 {
        warn!("Networks heard: {list}. Nothing on the other band, which may be true for this place");
    }
    Ok(format!("Networks heard: {list}"))
}

fn bluetooth(c: &Ctx) -> R {
    const A: &str = "org.bluez.Adapter1";
    let Some(path) = objects("org.bluez", "/").map_err(|e| format!("The Bluetooth service does not answer: {e}"))?.into_iter().find(|(_, v)| v.get(A).is_some()).map(|x| x.0) else {
        return Err(c.absent("No Bluetooth adapter"));
    };
    if switched_off("bluetooth") {
        skip!("Bluetooth is switched off in the settings");
    }
    let get = |p: &str| prop(System, "org.bluez", &path, A, p);
    let power = |on: &str| sys::set_prop(System, "org.bluez", &path, A, &["Powered", "b", on]);
    let was = get("Powered")?.as_bool() == Some(true);
    let _back = Guard(|| if !was { let _ = power("false"); });
    if !was {
        power("true").map_err(|e| format!("The radio cannot be switched on: {e}"))?;
    }
    c.step("Looking for devices for ten seconds");
    // bluetoothctl keeps the discovery alive; it ends when the caller disconnects.
    let scan = sys::run(13.0, &["bluetoothctl", "--timeout", "10", "scan", "on"]);
    let near = objects("org.bluez", "/")?.values().filter(|v| v["org.bluez.Device1"]["RSSI"]["data"].is_number()).count();
    let heard = scan.out.lines().filter(|l| l.contains("NEW") && l.contains("Device")).count().max(near);
    c.read("Devices heard", heard.to_string());
    if scan.out.contains("Failed to start discovery") || scan.err.contains("Failed") {
        fail!("The search does not start: {}", scan.why());
    }
    if heard == 0 {
        warn!("The radio is on, but no device was heard. Is there one nearby?");
    }
    Ok(format!("The radio works, {heard} devices heard. No device was paired"))
}

const NFC: &str = "org.neard.Adapter";

/// Who drives the NFC chip.
enum Reader {
    /// The service neard; the path of its adapter.
    Service(String),
    /// No service, so this program talks to the kernel.
    Kernel(Rc<Nfc>),
}

type Off = Guard<Box<dyn Fn()>>;

/// The NFC chip, switched on and searching. The guard puts the power and the field back.
fn nfc_on(c: &Ctx) -> Result<(Reader, Off), crate::Stop> {
    if switched_off("nfc") {
        skip!("NFC is switched off in the settings");
    }
    let Some(dev) = sys::list("/sys/class/nfc", "nfc").into_iter().next() else { return Err(c.absent("No NFC driver")) };
    let path = format!("/org/neard/{}", sys::name(&dev));
    let Ok(was) = prop(System, "org.neard", &path, NFC, "Powered") else {
        let n = Rc::new(Nfc::open().map_err(|e| format!("The chip does not answer: {e}"))?);
        let off = n.clone();
        let guard = Guard(Box::new(move || off.off()) as Box<dyn Fn()>);
        n.start().map_err(|e| format!("The field does not switch on: {e}"))?;
        return Ok((Reader::Kernel(n), guard));
    };
    let was = was.as_bool() == Some(true);
    let polling = was && prop(System, "org.neard", &path, NFC, "Polling")?.as_bool() == Some(true);
    let p = path.clone();
    let guard = Guard(Box::new(move || {
        if !polling {
            let _ = sys::call(System, "org.neard", &p, NFC, "StopPollLoop", &[]);
        }
        if !was {
            let _ = sys::set_prop(System, "org.neard", &p, NFC, &["Powered", "b", "false"]);
        }
    }) as Box<dyn Fn()>);
    if !was {
        sys::set_prop(System, "org.neard", &path, NFC, &["Powered", "b", "true"]).map_err(|e| format!("The chip does not switch on: {e}"))?;
    }
    if prop(System, "org.neard", &path, NFC, "Polling")?.as_bool() != Some(true) {
        sys::call(System, "org.neard", &path, NFC, "StartPollLoop", &["s", "Initiator"]).map_err(|e| format!("The field does not switch on: {e}"))?;
    }
    Ok((Reader::Service(path), guard))
}

fn nfc(c: &Ctx) -> R {
    let (reader, _g) = nfc_on(c)?;
    let on = match &reader {
        Reader::Service(path) => {
            let modes = prop(System, "org.neard", path, NFC, "Protocols")?;
            let modes: Vec<_> = modes.as_array().into_iter().flatten().filter_map(|x| x.as_str()).collect();
            c.read("Card types", modes.join(", "));
            sys::sleep_ms(1500);
            prop(System, "org.neard", path, NFC, "Polling")?.as_bool() == Some(true)
        }
        Reader::Kernel(n) => {
            c.read("Card types", kernel::cards(n.protocols).join(", "));
            sys::sleep_ms(1500);
            n.stop().is_ok()
        }
    };
    if !on {
        fail!("The field went off by itself");
    }
    Ok("The field switches on and the reader is searching. No card was read".into())
}

fn tag(c: &Ctx) -> R {
    let (reader, _g) = nfc_on(c)?;
    c.step("Hold a card or tag to the back of the phone");
    let seen = sys::wait(30.0, || {
        sys::sleep_ms(200);
        match &reader {
            Reader::Service(path) => {
                let all = objects("org.neard", "/").ok()?;
                let (_, v) = all.into_iter().find(|(p, v)| p.starts_with(path) && v.get("org.neard.Tag").is_some())?;
                Some(v["org.neard.Tag"]["Type"]["data"].as_str().unwrap_or("unknown type").to_string())
            }
            Reader::Kernel(n) => n.targets().first().map(|m| kernel::cards(*m).join(", ")),
        }
    });
    match seen {
        Some(kind) => {
            c.read("Type", kind.as_str());
            Ok(format!("Noticed a card ({kind})"))
        }
        None => skip!("No card came near"),
    }
}

/// Satellites in the NMEA text: (in view, best signal in dB-Hz, number with a signal).
fn satellites(nmea: &str) -> (usize, u32, usize) {
    let mut sats = std::collections::HashMap::new();
    for l in nmea.lines().filter(|l| l.contains("GSV,")) {
        let body = l.trim().split('*').next().unwrap_or("");
        let f: Vec<&str> = body.split(',').collect();
        for s in f.get(4..).unwrap_or_default().chunks(4).filter(|s| s.len() == 4) {
            let e = sats.entry((f[0].to_string(), s[0].to_string())).or_insert(0);
            *e = (*e).max(s[3].parse::<u32>().unwrap_or(0));
        }
    }
    (sats.len(), sats.values().copied().max().unwrap_or(0), sats.values().filter(|v| **v > 0).count())
}

fn gps(c: &Ctx) -> R {
    if let Some(p) = nmea_socket() {
        c.step("Starting the receiver");
        return gps_at(c, UnixStream::connect(&p).map_err(|e| format!("The satellite service does not answer: {e}"))?);
    }
    if sys::list("/dev", "gnss").is_empty() { gps_in_modem(c) } else { gps_alone(c) }
}

/// Where the location service of the desktop gets its satellite data, as on the A52. Connecting starts the receiver.
fn nmea_socket() -> Option<String> {
    let mut files = sys::list("/etc/geoclue/conf.d", "");
    files.push("/etc/geoclue/geoclue.conf".into());
    files.iter().filter_map(read).find_map(|t| t.lines().find_map(|l| Some(l.trim().strip_prefix("nmea-socket=")?.to_string()))).filter(|p| std::path::Path::new(p).exists())
}

fn gps_in_modem(c: &Ctx) -> R {
    if !sys::which("mmcli") {
        skip!("mmcli is not installed (package modemmanager)");
    }
    let mm = |a: &[&str]| sys::run(10.0, &[&["mmcli", "-m", "any"], a].concat());
    let status = mm(&["--location-status"]);
    if !status.ok {
        return Err(c.absent(&format!("No receiver: {}", status.why())));
    }
    if !status.out.contains("gps-nmea") {
        return Err(c.absent("The modem offers no satellite receiver"));
    }
    let enabled = status.out.lines().find(|l| l.contains("enabled:")).is_some_and(|l| l.contains("gps-nmea"));
    let on = mm(&["--location-enable-gps-nmea"]);
    if !on.ok {
        fail!("The receiver does not start: {}", on.why());
    }
    let _off = Guard(|| if !enabled { let _ = sys::run(10.0, &["mmcli", "-m", "any", "--location-disable-gps-nmea"]); });
    listen(c, || {
        sys::sleep_ms(1000);
        mm(&["--location-get"]).out
    })
}

/// A receiver outside the modem whose raw data a service turns into text, as on the Gemini.
fn gps_alone(c: &Ctx) -> R {
    let unit = ["/etc/systemd/system", "/usr/lib/systemd/system"].iter().flat_map(|d| sys::list(d, "gnss-")).map(|p| sys::name(&p)).find_map(|n| n.strip_suffix(".service").map(String::from));
    let Some(unit) = unit else { warn!("The receiver has a driver, but no service that turns its data into positions") };
    c.read("Service", unit.as_str());
    let was = sys::run(5.0, &["systemctl", "is-active", "--quiet", &unit]).ok;
    let _off = Guard(|| if !was { let _ = sys::run(15.0, &["systemctl", "stop", &unit]); });
    c.step("Starting the receiver");
    let on = sys::run(30.0, &["systemctl", "start", &unit]);
    if !on.ok {
        fail!("The receiver does not start: {}", on.why());
    }
    let Some(s) = sys::wait(15.0, || UnixStream::connect(format!("/run/{unit}/nmea.sock")).ok()) else { fail!("The receiver started, but its service offers no data") };
    gps_at(c, s)
}

fn gps_at(c: &Ctx, mut s: UnixStream) -> R {
    let _ = s.set_read_timeout(Some(Duration::from_millis(100)));
    listen(c, || {
        let (t, mut text, mut buf) = (Instant::now(), Vec::new(), [0u8; 4096]);
        while t.elapsed() < Duration::from_secs(1) {
            sys::checkpoint();
            match std::io::Read::read(&mut s, &mut buf) {
                Ok(0) => sys::sleep_ms(100),
                Ok(n) => text.extend(&buf[..n]),
                Err(_) => {}
            }
        }
        String::from_utf8_lossy(&text).into_owned()
    })
}

/// Judge NMEA text for up to 40 seconds. `next` takes about a second and gives what is new.
fn listen(c: &Ctx, mut next: impl FnMut() -> String) -> R {
    let t = Instant::now();
    let (mut best, mut text) = ((0, 0, 0), false);
    let mut fix = false;
    c.step("Listening for satellites for up to 40 seconds");
    while t.elapsed() < Duration::from_secs(40) && !(best.2 >= 4 && fix) {
        let r = next();
        text |= r.contains("$G");
        // GGA field 6 is the kind of fix; the position itself is not looked at.
        fix |= r.lines().filter(|l| l.contains("GGA,")).any(|l| l.split(',').nth(6).is_some_and(|q| q != "0" && !q.is_empty()));
        let s = satellites(&r);
        best = (best.0.max(s.0), best.1.max(s.1), best.2.max(s.2));
        c.plot("Satellites with signal", s.2 as f64);
    }
    c.read("Satellites in view", best.0.to_string());
    c.read("With a signal", best.2.to_string());
    c.read("Best signal", format!("{} dB-Hz", best.1));
    c.read("Position found", if fix { "yes" } else { "no" });
    if !text {
        fail!("The start was accepted, but the receiver sent nothing in 40 seconds");
    }
    if best.2 == 0 {
        skip!("The receiver runs, but hears no satellite here. Try it outside");
    }
    if !fix {
        warn!("{} satellites heard, best {} dB-Hz, no position in 40 seconds", best.2, best.1);
    }
    Ok(format!("Position found with {} satellites, best {} dB-Hz", best.2, best.1))
}

/// Stations in a list of (kHz, signal): peaks well above the middle of all values.
fn stations(v: &[(u32, u32)]) -> Vec<(u32, u32)> {
    let mut sorted: Vec<u32> = v.iter().map(|x| x.1).collect();
    sorted.sort();
    // The kernel gives the signal on a scale to 65535; a tenth of it is 6 dB on the MT6631.
    let limit = sorted.get(sorted.len() / 2).map_or(0, |m| m + 6500);
    (0..v.len()).filter(|&i| {
        let near = |k: Option<usize>| k.and_then(|k| v.get(k)).map_or(0, |x| x.1);
        v[i].1 > limit && v[i].1 > near(i.checked_sub(1)) && v[i].1 >= near(Some(i + 1))
    }).map(|i| v[i]).collect()
}

/// Distance in kHz of peaks that stand at even distances, six or more in a row. Real stations never do;
/// it is the chip's own noise, heard when no antenna is there.
fn comb(found: &[(u32, u32)]) -> Option<u32> {
    let gaps: Vec<u32> = found.windows(2).map(|w| w[1].0 - w[0].0).collect();
    // The steps are 100 kHz wide, so even distances can differ by one step.
    gaps.windows(5).find(|g| g.iter().all(|x| x.abs_diff(g[0]) <= 100)).map(|g| g.iter().sum::<u32>() / 5)
}

fn fm(c: &Ctx) -> R {
    use std::os::fd::AsRawFd;
    let Some(dev) = sys::list("/dev", "radio").into_iter().next() else { return Err(c.absent("No driver for a radio receiver")) };
    c.read("Driver", read(format!("/sys/class/video4linux/{}/name", sys::name(&dev))).unwrap_or_default());
    let f = std::fs::OpenOptions::new().read(true).write(true).open(&dev).map_err(|e| format!("The receiver does not start: {e}"))?;
    let call = |request: u32, data: &mut [u32]| if unsafe { libc::ioctl(f.as_raw_fd(), request as _, data.as_mut_ptr()) } < 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) };
    // struct v4l2_tuner: 10 is capability, 13 the received channels, 15 the signal. VIDIOC_G_TUNER.
    let tuner = || { let mut t = [0u32; 21]; call(0xc054_561d, &mut t).map(|_| t) };
    let low = tuner().map_err(|e| format!("The receiver does not answer: {e}"))?[10] & 1 == 1;
    let unit = |khz: u32| if low { khz * 16 } else { khz * 2 / 125 };
    let mut seen = Vec::new();
    c.step("Tuning from 87.5 to 108 MHz");
    for khz in (87_500..=108_000).step_by(100) {
        // struct v4l2_frequency: tuner, type 1 for radio, frequency. VIDIOC_S_FREQUENCY and VIDIOC_G_FREQUENCY.
        let mut q = [0u32; 11];
        (q[1], q[2]) = (1, unit(khz));
        call(0x402c_5639, &mut q).map_err(|e| format!("Does not tune to {:.1} MHz: {e}", khz as f64 / 1e3))?;
        sys::sleep_ms(40);
        let mut now = [0u32; 11];
        now[1] = 1;
        call(0xc02c_5638, &mut now).map_err(|e| e.to_string())?;
        if now[2].abs_diff(unit(khz)) > unit(50) {
            fail!("Was asked for {:.1} MHz and tuned to something else", khz as f64 / 1e3);
        }
        let signal = tuner().map_err(|e| e.to_string())?[15];
        c.plot("Signal", signal as f64 / 655.35);
        seen.push((khz, signal));
    }
    if seen.iter().all(|x| x.1 == seen[0].1) {
        fail!("Tunes, but the signal never changes");
    }
    let found = stations(&seen);
    for (khz, s) in &found {
        c.read(format!("{:.1} MHz", *khz as f64 / 1e3), format!("{:.0}%", *s as f64 / 655.35));
    }
    let plugged = input::devices().into_iter().find(|d| d.has("sw", SW_HEADPHONE as usize)).and_then(|d| Some(d.open().ok()?.switch(SW_HEADPHONE)));
    if plugged == Some(false) {
        skip!("Tunes through the whole band. Plug in headphones to look for stations: their cable is the antenna");
    }
    if let Some(gap) = comb(&found) {
        warn!("Tunes through the band, but hears noise every {:.1} MHz instead of stations. Is the antenna (headphones) plugged in?", gap as f64 / 1e3);
    }
    match found.len() {
        0 => skip!("Tunes through the band, but hears no station. Plug in headphones: their cable is the antenna"),
        n => Ok(format!("Tunes through the band and finds {n} stations. Nothing was played")),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn satellites_are_counted_once() {
        let n = "$GPGSV,2,1,05,02,45,120,33,05,10,200,,12,60,010,41,25,30,300,28*7A\n$GPGSV,2,2,05,29,05,050,*4B\n$GPGSV,1,1,01,02,45,120,35*70\n$GLGSV,1,1,01,02,45,120,20*70\nnoise";
        assert_eq!(super::satellites(n), (6, 41, 4));
        assert_eq!(super::satellites("$GPGSV,1,1,00*79"), (0, 0, 0));
    }
    #[test]
    fn even_distances_are_noise() {
        let at = |v: &[u32]| v.iter().map(|k| (*k, 20_000)).collect::<Vec<_>>();
        assert_eq!(super::comb(&at(&[88_000, 91_900, 92_700, 94_100, 95_600, 97_000, 98_500, 99_900, 101_400])), Some(1_440));
        assert_eq!(super::comb(&at(&[88_300, 89_800, 91_300, 94_600, 95_300, 98_100, 102_500, 105_000])), None);
    }
    #[test]
    fn stations_are_peaks() {
        let v: Vec<(u32, u32)> = [900, 1000, 9000, 20000, 20000, 1100, 1000, 950, 1200, 8000].iter().enumerate().map(|(i, s)| (i as u32, *s)).collect();
        assert_eq!(super::stations(&v), [(3, 20000), (9, 8000)]);
        assert!(super::stations(&[(1, 5), (2, 5)]).is_empty() && super::stations(&[]).is_empty());
    }
}

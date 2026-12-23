use super::display::by_eye;
use crate::m2m::{self, Format};
use crate::media::{self, Pipe};
use crate::sys::{self, read};
use crate::{Ctx, Kind, R, Test, device, fail, skip, warn};
use std::path::PathBuf;
use std::time::Instant;

const LOGS: &[&str] = &["camss", "csiphy", "csid", "vfe", "cci", "imx", "s5k", "gc5035", "icp", "camera", "hi556", "seninf", "camsv", "-dip"];

pub const TESTS: &[Test] = &[
    Test::new("camera.list", "Camera detection", 4, list, "Checks that every camera of this phone has a driver and appears to apps.").logs(LOGS),
    Test::new("camera.back", "Back camera", 8, |c| stream(c, "back"), WHAT).part("back").logs(LOGS),
    Test::new("camera.front", "Front camera", 8, |c| stream(c, "front"), WHAT).part("front").logs(LOGS),
    Test::new("camera.wide", "Wide camera", 8, |c| stream(c, "wide"), WHAT).part("wide").logs(LOGS),
    Test::new("camera.depth", "Depth camera", 8, |c| stream(c, "depth"), WHAT).part("depth").logs(LOGS),
    Test::new("camera.macro", "Close-up camera", 8, |c| stream(c, "macro"), WHAT).part("macro").logs(LOGS),
    Test::new("camera.restart", "Start and stop", 60, restart, "Starts and stops each camera three times. Passes if a picture arrives every time.").logs(LOGS),
    Test::new("camera.light", "Camera light", 8, light, "Switches the light on while the back camera runs. Passes if the picture gets brighter.").part("torch").kind(Kind::Loud).logs(LOGS),
    Test::new("camera.focus", "Focus", 14, focus, "Moves the lens between far and near under the camera light. Passes if the sharpness changes.").part("back").kind(Kind::Loud).logs(LOGS),
    Test::new("camera.processor", "Picture processor", 3, processor, "Sends a known picture through the engine that improves camera pictures, with every improvement off. Passes if it comes back unchanged.").part("icp").needs(VIDEO).logs(LOGS),
    Test::new("camera.motion", "Motion engine", 3, motion, "Gives the engine that finds movement between two pictures a pair with a known shift. Passes if it measures that shift.").part("lrme").needs(VIDEO).logs(LOGS),
    Test::new("camera.view", "Picture by eye", 30, by_eye, "Shows the live picture of each camera. Look for wrong colours, stripes, blur and a picture on its side.").kind(Kind::Look),
];
const VIDEO: &[&str] = &["/dev/video"];
const WHAT: &str = "Streams for four seconds and checks the frames. Passes if they keep coming, change from one to the next and are not empty. Picture quality is not judged.";

/// One camera that apps can use.
#[derive(Clone)]
pub struct Found {
    /// Name in libcamera: its place in the device tree.
    pub id: String,
    pub part: &'static str,
    pub size: (u32, u32),
    pub turn: u32,
    /// GStreamer element that delivers its picture.
    pub source: String,
}

/// (libcamera name, description, GStreamer source) of every camera.
fn cameras() -> Result<Vec<(String, String, String)>, String> {
    let r = sys::run(12.0, &["cam", "-l"]);
    if !r.err.contains("is not installed") {
        // "1: Internal back camera (/base/soc@0/...)"
        return Ok(r.out
            .lines()
            .filter_map(|l| {
                let (n, rest) = l.split_once(": ")?;
                n.trim().parse::<u32>().ok()?;
                let (what, id) = rest.rsplit_once(" (")?;
                let id = id.trim_end_matches(')').to_string();
                Some((id.clone(), what.to_string(), format!("libcamerasrc camera-name={id}")))
            })
            .collect());
    }
    // Without the tool, ask the service that apps use.
    let r = device::run_in_session(8.0, &["pw-dump"]);
    if r.err.contains("is not installed") {
        return Err("cam is not installed (package libcamera-tools)".into());
    }
    let all: serde_json::Value = serde_json::from_str(&r.out).map_err(|_| format!("PipeWire does not answer: {}", r.why()))?;
    Ok(all.as_array().into_iter().flatten().filter_map(|o| {
        let p = &o["info"]["props"];
        let text = |k: &str| p[k].as_str().map(String::from);
        (p["media.class"] == "Video/Source").then_some(())?;
        let what = [text("node.description"), text("api.libcamera.location")].into_iter().flatten().collect::<Vec<_>>().join(" ").to_lowercase();
        Some((text("api.libcamera.path")?, what, format!("pipewiresrc target-object={}", text("node.name")?)))
    }).collect())
}

/// Cameras that apps can use, matched with the parts list of this phone.
pub fn found() -> Result<Vec<Found>, String> {
    let known = device::phone().map_or(&[][..], |p| p.cameras);
    let mut used = Vec::new();
    Ok(cameras()?
        .into_iter()
        .map(|(id, what, source)| {
            let hit = known.iter().find(|k| !used.contains(&k.part) && id.contains(k.find));
            let part = hit.map_or(if what.contains("front") { "front" } else { "back" }, |k| k.part);
            used.push(part);
            Found { id, part, size: hit.map_or((1280, 720), |k| k.size), turn: hit.map_or(0, |k| k.turn), source }
        })
        .collect())
}

fn list(c: &Ctx) -> R {
    let known = device::phone().map_or(&[][..], |p| p.cameras);
    let mut sensors: Vec<String> = sys::list("/sys/class/video4linux", "v4l-subdev").iter().filter_map(|p| read(p.join("name"))).collect();
    sensors.retain(|n| n.split_whitespace().nth(1).is_some_and(|a| a.contains('-')));
    for s in &sensors {
        c.read("Driver", s.as_str());
    }
    let cams = found()?;
    for f in &cams {
        c.read(format!("Offered to apps · {}", f.part), f.id.as_str());
    }
    let missing: Vec<_> = known.iter().filter(|k| !sensors.iter().any(|s| s.contains(k.sensor))).map(|k| format!("{} ({})", k.part, k.sensor.trim())).collect();
    if !missing.is_empty() {
        fail!("No driver for the camera: {}", missing.join(", "));
    }
    if cams.is_empty() {
        fail!("The drivers are there, but no camera is offered to apps");
    }
    if cams.len() < known.len() {
        warn!("{} of {} cameras are offered to apps", cams.len(), known.len());
    }
    Ok(format!("{} cameras are available", cams.len()))
}

fn pick(c: &Ctx, part: &str) -> Result<Found, crate::Stop> {
    match found()?.into_iter().find(|f| f.part == part) {
        Some(f) => Ok(f),
        None => Err(c.absent(&format!("The {part} camera is not offered to apps"))),
    }
}

/// Exposure and lens can only be set at the camera itself, not through PipeWire.
fn direct(f: Found) -> Result<Found, crate::Stop> {
    if !f.source.starts_with("libcamerasrc") {
        skip!("cam is not installed (package libcamera-tools)");
    }
    Ok(f)
}

/// Counts the pictures where they leave the camera. What follows may skip some: copying them out for
/// a look is slow, because the memory cameras write to is often not cached.
const COUNT: &str = "! identity name=count ! queue leaky=downstream max-size-buffers=1";

/// GStreamer line up to a picture in NV12. `extra` are settings of `libcamerasrc`.
pub fn pipeline(f: &Found, extra: &str) -> String {
    let (w, h) = f.size;
    // Cameras without a picture processor of their own deliver RGB, so the format is left open.
    format!("{} {extra} ! video/x-raw,width={w},height={h} {COUNT} ! videoconvert ! video/x-raw,format=NV12", f.source)
}

fn open(f: &Found, extra: &str) -> Result<Pipe, String> {
    Pipe::open(&format!("{} ! fdsink fd=1", pipeline(f, extra)))
}

/// Text that tells a camera in use by an app from a broken one.
fn why(e: String) -> String {
    if e.contains("busy") || e.contains("acquire") { format!("Another app is using the camera ({e})") } else { e }
}

struct Seen {
    fps: f64,
    light: f64,
    change: f64,
    first_ms: u128,
}

fn watch(c: &Ctx, f: &Found, secs: f64, extra: &str) -> Result<Seen, String> {
    let (w, h) = f.size;
    let t = Instant::now();
    let mut p = open(f, extra)?;
    let mut buf = vec![0; media::nv12(w, h)];
    let mut old = Vec::new();
    let (mut times, mut light, mut diff) = (Vec::new(), Vec::new(), Vec::new());
    let mut first_ms = 0;
    while times.first().is_none_or(|s: &Instant| s.elapsed().as_secs_f64() < secs) {
        // A camera with autofocus and exposure programs of its own can take seconds to start.
        if !p.frame(&mut buf, if times.is_empty() { 20.0 } else { 5.0 }) {
            let e = p.finish();
            return Err(match times.len() {
                0 => why(format!("no picture arrived: {e}")),
                n => format!("the stream stopped after {n} frames: {e}"),
            });
        }
        if times.is_empty() {
            first_ms = t.elapsed().as_millis();
        }
        times.push(Instant::now());
        let (l, _) = media::look(&buf, w as usize, h as usize);
        light.push(l);
        if !old.is_empty() {
            diff.push(media::change(&buf, &old));
        }
        c.plot("Brightness", l);
        old.clone_from(&buf);
    }
    let fps = p.rate().unwrap_or(0.0);
    Ok(Seen { fps, light: sys::mean(&light[light.len() / 2..]), change: sys::mean(&diff), first_ms })
}

fn stream(c: &Ctx, part: &str) -> R {
    let f = pick(c, part)?;
    c.step("Streaming");
    let s = watch(c, &f, 4.0, "")?;
    c.read("Picture", format!("{} × {}", f.size.0, f.size.1));
    c.read("First picture after", format!("{} ms", s.first_ms));
    c.read("Frames per second", format!("{:.1}", s.fps));
    c.read("Brightness", format!("{:.0} of 255", s.light));
    c.read("Change between frames", format!("{:.2}", s.change));
    if s.change == 0.0 {
        fail!("Every frame is the same: the picture is frozen");
    }
    if s.first_ms > 5000 {
        warn!("{:.0} frames per second, but the first picture took {:.1} s", s.fps, s.first_ms as f64 / 1000.0);
    }
    if s.fps < 10.0 {
        warn!("Only {:.1} frames per second", s.fps);
    }
    let dark = if s.light < 20.0 { ". The picture is almost black: covered or dark?" } else { "" };
    Ok(format!("{:.0} frames per second at {} × {}{dark}", s.fps, f.size.0, f.size.1))
}

fn restart(c: &Ctx) -> R {
    let cams = found()?;
    if cams.is_empty() {
        fail!("No camera is offered to apps");
    }
    let mut slow: u128 = 0;
    for f in &cams {
        for i in 1..=3 {
            c.step(format!("{} camera, start {i} of 3", f.part));
            let s = watch(c, f, 0.3, "").map_err(|e| format!("The {} camera failed at start {i}: {e}", f.part))?;
            c.read(format!("{} · start {i}", f.part), format!("picture after {} ms", s.first_ms));
            slow = slow.max(s.first_ms);
        }
    }
    Ok(format!("{} starts in a row worked, slowest {:.1} s", cams.len() * 3, slow as f64 / 1000.0))
}

fn led() -> Option<PathBuf> {
    sys::list("/sys/class/leds", "").into_iter().find(|p| p.join("flash_brightness").exists() || sys::name(p).contains("torch"))
}

/// Switches the camera light. Off again when dropped.
struct Light(PathBuf);
impl Light {
    fn on(led: PathBuf) -> Result<Light, String> {
        let l = Light(led);
        let max = sys::num(l.0.join("max_brightness")).unwrap_or(1);
        l.set((max / 2).max(1)).map_err(|e| format!("The light cannot be switched: {e}"))?;
        Ok(l)
    }
    fn set(&self, v: i64) -> Result<(), String> {
        std::fs::write(self.0.join("brightness"), v.to_string()).or_else(|_| device::set_brightness("leds", &sys::name(&self.0), v))
    }
}
impl Drop for Light {
    fn drop(&mut self) {
        sys::restore(|| { let _ = self.set(0); });
    }
}

fn light(c: &Ctx) -> R {
    let Some(led) = led() else { return Err(c.absent("No camera light is registered")) };
    c.read("Device", sys::name(&led));
    let f = direct(pick(c, "back")?)?;
    let (w, h) = f.size;
    // Fixed exposure, or the camera would hide the difference.
    let mut p = open(&f, "ae-enable=false exposure-time=10000 analogue-gain=4")?;
    let mut buf = vec![0; media::nv12(w, h)];
    let mut level = |c: &Ctx, n: usize| -> Option<f64> {
        let mut v = Vec::new();
        for _ in 0..n {
            if !p.frame(&mut buf, 20.0) {
                return None;
            }
            v.push(media::look(&buf, w as usize, h as usize).0);
            c.plot("Brightness", *v.last().unwrap());
        }
        Some(sys::mean(&v[n / 2..]))
    };
    c.step("Light off");
    let off = level(c, 20);
    let mut lit = Err(String::new());
    let on = off.and_then(|_| {
        c.step("Light on");
        lit = Light::on(led.clone());
        lit.as_ref().ok()?;
        level(c, 20)
    });
    if let (Some(_), Err(e)) = (off, &lit) {
        fail!("{e}");
    }
    drop(lit);
    let (Some(off), Some(on)) = (off, on) else { fail!("The camera stopped: {}", why(p.finish())) };
    p.finish();
    c.read("Picture without light", format!("{off:.1} of 255"));
    c.read("Picture with light", format!("{on:.1} of 255"));
    if on < off + 3.0 {
        if off > 200.0 {
            skip!("The picture is already too bright to see the light");
        }
        fail!("The picture did not get brighter ({off:.0} → {on:.0} of 255)");
    }
    Ok(format!("Lights the picture: {off:.0} → {on:.0} of 255"))
}

fn focus(c: &Ctx) -> R {
    let f = direct(pick(c, "back")?)?;
    let (w, h) = f.size;
    let _l = led().map(Light::on).transpose()?;
    let mut seen: Vec<(f64, f64, f64)> = Vec::new();
    for d in device::phone().map_or(&[0.0, 3.0, 6.0, 9.0][..], |p| p.focus).iter().copied() {
        c.step(if d == 0.0 { "Lens at far".to_string() } else { format!("Lens at {:.0} cm", 100.0 / d) });
        let mut p = open(&f, &format!("af-mode=manual lens-position={d}"))?;
        let mut buf = vec![0; media::nv12(w, h)];
        let mut v = Vec::new();
        for _ in 0..18 {
            if !p.frame(&mut buf, 20.0) {
                fail!("The camera stopped: {}", why(p.finish()));
            }
            v.push(media::look(&buf, w as usize, h as usize));
        }
        p.finish();
        let last = &v[10..];
        let (l, s) = (sys::mean(&last.iter().map(|x| x.0).collect::<Vec<_>>()), sys::mean(&last.iter().map(|x| x.1).collect::<Vec<_>>()));
        c.plot("Sharpness", s);
        c.read(if d == 0.0 { "Far".to_string() } else { format!("{:.0} cm", 100.0 / d) }, format!("sharpness {s:.2}"));
        seen.push((d, s, l));
    }
    if seen.iter().all(|x| x.2 < 12.0) {
        skip!("Too dark to judge. Point the camera at something with detail");
    }
    let (min, max) = seen.iter().fold((f64::MAX, 0f64), |a, x| (a.0.min(x.1), a.1.max(x.1)));
    if max < min * 1.15 {
        warn!("The sharpness hardly changes ({min:.2} to {max:.2}). The lens may be stuck, or the view has no detail");
    }
    let best = seen.iter().max_by(|a, b| a.1.total_cmp(&b.1)).unwrap().0;
    Ok(format!("The lens moves: sharpest {}, {:.1}× sharper than the worst", if best == 0.0 { "at far".into() } else { format!("at {:.0} cm", 100.0 / best) }, max / min))
}


/// Copy rows of an NV12 picture to another distance between rows.
fn repitch(p: &[u8], w: usize, h: usize, from: usize, to: usize) -> Vec<u8> {
    let mut v = vec![0; to * h * 3 / 2];
    for (a, b) in p.chunks(from).zip(v.chunks_mut(to)).take(h * 3 / 2) {
        b[..w].copy_from_slice(&a[..w]);
    }
    v
}

fn processor(c: &Ctx) -> R {
    let Some(dev) = m2m::find("qcom-icp-ipe") else { return Err(c.absent("No driver for the picture processor")) };
    c.read("Engine", dev.as_str());
    let nv12 = |size| Format { fourcc: *b"NV12", size, stride: 0 };
    let mut sent = Vec::new();
    c.step("Processing a picture");
    let (got, f, time) = m2m::job(&dev, false, nv12((1440, 1080)), nv12((1440, 1080)), |f| {
        sent = media::pattern(f.size.0, f.size.1, 0);
        vec![repitch(&sent, f.size.0 as usize, f.size.1 as usize, f.size.0 as usize, f.stride as usize)]
    })?;
    let (w, h) = f.size;
    if got.len() < (f.stride * h * 3 / 2) as usize {
        fail!("The result is too short: {} bytes", got.len());
    }
    let db = media::psnr(&sent, &repitch(&got, w as usize, h as usize, f.stride as usize, w as usize), w, h);
    c.read("Picture", format!("{w} × {h}"));
    c.read("Likeness", format!("{db:.1} dB"));
    c.read("Time", format!("{} ms, start-up included", time.as_millis()));
    if db < 30.0 {
        fail!("The picture comes back wrong: {db:.0} dB, 30 is needed");
    }
    Ok(format!("The picture comes back right, {db:.0} dB"))
}

/// Pictures the motion engine compares: 360 × 270 in 10 bits, packed in groups of 2 × 2 pixels.
const MOTION: (usize, usize) = (360, 270);
const MOTION_ROW: usize = 1536;

/// Brightness (0-1023) of an irregular pattern without repeats, so that every spot has only one match.
fn texture(x: i32, y: i32) -> u16 {
    let dot = |x: i32, y: i32, k: i32| {
        let mut n = (x.wrapping_mul(374_761_393) ^ y.wrapping_mul(668_265_263) ^ k.wrapping_mul(1_274_126_177)) as u32;
        n = (n ^ (n >> 13)).wrapping_mul(1_274_126_177);
        ((n ^ (n >> 16)) & 1023) as f64
    };
    let layer = |cell: i32| {
        let (cx, cy) = (x.div_euclid(cell), y.div_euclid(cell));
        let (fx, fy) = (x.rem_euclid(cell) as f64 / cell as f64, y.rem_euclid(cell) as f64 / cell as f64);
        let row = |r| dot(cx, r, cell) * (1.0 - fx) + dot(cx + 1, r, cell) * fx;
        row(cy) * (1.0 - fy) + row(cy + 1) * fy
    };
    (layer(4) * 0.5 + layer(9) * 0.5) as u16
}

/// The pattern moved by (dx, dy) pixels, in the engine's packing, without colour.
fn packed(dx: i32, dy: i32) -> Vec<u8> {
    let mut v = vec![0; MOTION_ROW * (MOTION.1 / 2 + 1)];
    for by in 0..MOTION.1 / 2 {
        for bx in 0..MOTION.0 / 2 {
            let at = |c: usize, r: usize| texture((bx * 2 + c) as i32 - dx, (by * 2 + r) as i32 - dy);
            let four = [at(0, 0), at(0, 1), at(1, 0), at(1, 1)];
            let cell = &mut v[by * MOTION_ROW + bx * 8..][..8];
            for (i, p) in four.iter().enumerate() {
                cell[i] = (p >> 2) as u8;
                cell[6] |= ((p & 3) as u8) << (2 * i);
            }
            (cell[4], cell[5]) = (128, 128);
        }
    }
    v
}

/// (valid, correct) of the measured vectors: three 16-bit numbers each, x and y in 1/16 pixel and a mark.
fn vectors(out: &[u8], (dx, dy): (i32, i32)) -> (usize, usize) {
    let n = |b: &[u8], i: usize| i16::from_le_bytes([b[i], b[i + 1]]) as i32;
    let valid: Vec<_> = out.as_chunks::<6>().0.iter().take(30 * 34).filter(|v| u16::from_le_bytes([v[4], v[5]]) > 1).collect();
    let right = valid.iter().filter(|v| (n(&v[..], 0) - dx * 16).abs() <= 8 && (n(&v[..], 2) - dy * 16).abs() <= 8).count();
    (valid.len(), right)
}

fn motion(c: &Ctx) -> R {
    let Some(dev) = m2m::find("qcom-lrme") else { return Err(c.absent("No driver for the motion engine")) };
    c.read("Engine", dev.as_str());
    let shift = (6, -4);
    c.step("Measuring a known movement");
    let size = (MOTION.0 as u32, MOTION.1 as u32);
    let (out, _, time) = m2m::job(&dev, true, Format { fourcc: *b"QLPD", size, stride: 0 }, Format { fourcc: *b"QLMV", size, stride: 0 }, |_| vec![packed(0, 0), packed(shift.0, shift.1)])?;
    let (valid, right) = vectors(&out, shift);
    c.read("Movement given", format!("{} to the right, {} up", shift.0, -shift.1));
    c.read("Spots measured", format!("{valid} of 1020"));
    c.read("Of these right", right.to_string());
    c.read("Time", format!("{:.1} ms", time.as_secs_f64() * 1e3));
    if valid < 300 {
        fail!("The engine found movement in only {valid} of 1020 spots");
    }
    if right * 10 < valid * 8 {
        fail!("Only {right} of {valid} measured movements are right");
    }
    Ok(format!("{right} of {valid} measured movements are right"))
}

#[cfg(test)]
mod check {
    use super::*;

    #[test]
    fn motion_numbers() {
        // Moving the picture by a whole group moves the packed bytes by one group.
        let (a, b) = (packed(0, 0), packed(2, 2));
        assert_eq!(a.len(), 208_896);
        assert_eq!(a[MOTION_ROW * 9 + 80..][..800], b[MOTION_ROW * 10 + 88..][..800]);
        let v = |x: i16, y: i16, mark: i16| [x, y, mark].map(i16::to_le_bytes).concat();
        assert_eq!(vectors(&[v(96, -64, 9), v(90, -60, 9), v(0, 0, 9), v(96, -64, 1)].concat(), (6, -4)), (3, 2));
    }
    #[test]
    fn rows() {
        let p: Vec<u8> = (0..24).collect(); // 4 × 4 in NV12
        let wide = repitch(&p, 4, 4, 4, 7);
        assert_eq!(wide.len(), 42);
        assert_eq!(repitch(&wide, 4, 4, 7, 4), p);
    }
}

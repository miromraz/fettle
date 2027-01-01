//! Fettle engine: the list of tests, how one runs, and where results are kept.
//!
//! Every test runs in its own process (`fettle exec <id>`). A driver that hangs or a library that
//! crashes takes down that process only, and the caller still gets a result.
pub mod device;
pub mod gpu;
pub mod gst;
pub mod input;
pub mod m2m;
pub mod media;
pub mod nfc;
pub mod ssc;
pub mod store;
pub mod sys;
pub mod tests;

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::CommandExt;
use std::process::Stdio;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    Pass,
    /// Works, with a defect or a limit that was measured.
    Warn,
    Fail,
    /// Could not be tested here: no SIM, no cable, hardware not fitted.
    Skip,
}

impl Status {
    pub fn key(self) -> &'static str {
        match self {
            Status::Pass => "pass",
            Status::Warn => "warn",
            Status::Fail => "fail",
            Status::Skip => "skip",
        }
    }
    pub fn parse(s: &str) -> Option<Status> {
        [Status::Pass, Status::Warn, Status::Fail, Status::Skip].into_iter().find(|x| x.key() == s)
    }
    pub fn label(self) -> &'static str {
        match self {
            Status::Pass => "Works",
            Status::Warn => "Works partly",
            Status::Fail => "Does not work",
            Status::Skip => "Not tested",
        }
    }
}

/// Why a test ended without a pass. The text is shown to the user as is.
#[derive(Debug)]
pub enum Stop {
    Warn(String),
    Fail(String),
    Skip(String),
}

/// `Ok` carries the measured result in one line.
pub type R = Result<String, Stop>;

#[macro_export]
macro_rules! fail { ($($t:tt)*) => { return Err($crate::Stop::Fail(format!($($t)*))) } }
#[macro_export]
macro_rules! skip { ($($t:tt)*) => { return Err($crate::Stop::Skip(format!($($t)*))) } }
#[macro_export]
macro_rules! warn { ($($t:tt)*) => { return Err($crate::Stop::Warn(format!($($t)*))) } }

/// A plain error string from a helper means the test failed.
impl From<String> for Stop {
    fn from(s: String) -> Stop {
        Stop::Fail(s)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// Runs alone and nobody notices.
    Auto,
    /// Runs alone, but makes a sound, vibrates or lights up.
    Loud,
    /// Runs alone, but the screen goes dark for a while.
    Dark,
    /// Waits for a person to do something, then decides alone.
    Hands,
    /// Only a person can judge it. The app has a page for it.
    Look,
}

pub struct Test {
    /// `group.name`
    pub id: &'static str,
    pub title: &'static str,
    /// What is measured and what counts as a pass.
    pub what: &'static str,
    pub kind: Kind,
    /// Usual duration. The test is killed after four times this plus 20 s.
    pub secs: u32,
    /// Needs root; started through pkexec when the caller is a normal user.
    pub root: bool,
    /// Device files it opens, as the start of their path. Without the right to use them it needs root as well.
    pub needs: &'static [&'static str],
    /// The part of the phone or chip it needs, as named in `device`. Empty for tests every phone gets.
    pub part: &'static str,
    /// Kernel errors that contain one of these words turn a pass into a partial pass.
    pub logs: &'static [&'static str],
    pub run: fn(&Ctx) -> R,
}

impl Test {
    pub const fn new(id: &'static str, title: &'static str, secs: u32, run: fn(&Ctx) -> R, what: &'static str) -> Test {
        Test { id, title, what, kind: Kind::Auto, secs, root: false, needs: &[], part: "", logs: &[], run }
    }
    pub const fn kind(self, kind: Kind) -> Test {
        Test { kind, ..self }
    }
    pub const fn root(self) -> Test {
        Test { root: true, ..self }
    }
    pub const fn needs(self, needs: &'static [&'static str]) -> Test {
        Test { needs, ..self }
    }
    pub const fn part(self, part: &'static str) -> Test {
        Test { part, ..self }
    }
    pub const fn logs(self, logs: &'static [&'static str]) -> Test {
        Test { logs, ..self }
    }
    /// True if this user cannot run it alone.
    fn locked(&self) -> bool {
        let shut = |p: &&str| sys::starting_with(p).iter().any(|f| !sys::may_use(f));
        !sys::is_root() && (self.root || self.needs.iter().any(shut))
    }
    pub fn group(&self) -> &'static str {
        self.id.split('.').next().unwrap()
    }
}

/// Group key, title, icon name.
pub const GROUPS: &[(&str, &str)] = &[
    ("system", "System"),
    ("soc", "Processor, memory"),
    ("gpu", "Graphics"),
    ("display", "Display"),
    ("input", "Touch and keys"),
    ("camera", "Cameras"),
    ("video", "Video engine"),
    ("audio", "Sound"),
    ("sensors", "Sensors"),
    ("radio", "Wireless"),
    ("cellular", "Modem"),
    ("power", "Battery"),
    ("sleep", "Sleep"),
    ("storage", "Storage and USB"),
    ("security", "Security hardware"),
];

/// Tests for this phone. Parts that the model is known not to have are left out.
pub fn all() -> &'static [&'static Test] {
    static ALL: LazyLock<Vec<&'static Test>> = LazyLock::new(|| {
        let fits = |t: &&Test| t.part.is_empty() || device::has(t.part) != Some(false);
        tests::ALL.iter().flat_map(|m| m.iter()).filter(fits).collect()
    });
    &ALL
}

pub fn find(id: &str) -> Option<&'static Test> {
    all().iter().find(|t| t.id == id).copied()
}

/// What a running test reports. One JSON line each on the wire.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// What it is doing, or what the person should do now.
    Step(String),
    Reading(String, String),
    /// One point of a live curve: name, value.
    Sample(String, f64),
    Done(Outcome),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Outcome {
    pub status: Status,
    pub summary: String,
    /// Kernel errors that appeared while the test ran.
    pub kernel: Vec<String>,
}

impl Event {
    pub fn to_json(&self) -> Value {
        match self {
            Event::Step(s) => json!({"step": s}),
            Event::Reading(k, v) => json!({"read": [k, v]}),
            Event::Sample(k, v) => json!({"plot": [k, v]}),
            Event::Done(o) => json!({"done": o.status.key(), "summary": o.summary, "kernel": o.kernel}),
        }
    }
    pub fn from_json(v: &Value) -> Option<Event> {
        let text = |v: &Value| v.as_str().map(str::to_string);
        if let Some(s) = v.get("step") {
            return Some(Event::Step(text(s)?));
        }
        if let Some(r) = v.get("read") {
            return Some(Event::Reading(text(&r[0])?, text(&r[1])?));
        }
        if let Some(r) = v.get("plot") {
            return Some(Event::Sample(text(&r[0])?, r[1].as_f64()?));
        }
        let kernel = v["kernel"].as_array().map(|a| a.iter().filter_map(text).collect()).unwrap_or_default();
        Some(Event::Done(Outcome { status: Status::parse(v["done"].as_str()?)?, summary: text(&v["summary"])?, kernel }))
    }
}

/// Handed to a running test.
pub struct Ctx {
    test: &'static Test,
}

impl Ctx {
    fn emit(&self, e: Event) {
        sys::checkpoint();
        let mut out = std::io::stdout().lock();
        if writeln!(out, "{}", e.to_json()).and_then(|_| out.flush()).is_err() {
            // The caller is gone. Unwind so that guards restore the settings.
            std::panic::resume_unwind(Box::new("cancelled"));
        }
    }
    pub fn step(&self, s: impl Into<String>) {
        self.emit(Event::Step(s.into()));
    }
    pub fn read(&self, label: impl Into<String>, value: impl Into<String>) {
        self.emit(Event::Reading(label.into(), value.into()));
    }
    pub fn plot(&self, name: &str, y: f64) {
        self.emit(Event::Sample(name.into(), y));
    }
    /// The answer for hardware that Linux does not show: a failure if this model has it.
    pub fn absent(&self, msg: &str) -> Stop {
        match device::has(self.test.part) {
            Some(true) => Stop::Fail(format!("{msg}, but this phone has one")),
            _ => Stop::Skip(format!("{msg}. There is no parts list for this phone, so it may not have one")),
        }
    }
}

/// Body of `fettle exec <id>`: run the test here and print its events.
pub fn exec(test: &'static Test) {
    if sys::is_root() {
        device::session(); // looked up once, and a cancel must not end that halfway
    }
    let _ = writeln!(std::io::stdout(), "{{}}"); // the clock starts here, not at the question for the password
    sys::unwind_on_signal();
    // Also when cancelled and when the app is gone: only a dead phone leaves the note behind.
    let _note = sys::Guard(store::clear_running);
    let ctx = &Ctx { test };
    let mut log = sys::Kmsg::from_now();
    let (mut status, mut summary) = match (test.run)(ctx) {
        Ok(s) => (Status::Pass, s),
        Err(Stop::Warn(s)) => (Status::Warn, s),
        // Says nothing about the hardware.
        Err(Stop::Fail(s)) if s.contains(" is not installed") => (Status::Skip, s),
        Err(Stop::Fail(s)) if ["Access denied", "AccessDenied", "authentication required"].iter().any(|w| s.contains(w)) => (Status::Skip, format!("{s}. Run it in the app")),
        Err(Stop::Fail(s)) => (Status::Fail, s),
        Err(Stop::Skip(s)) => (Status::Skip, s),
    };
    let kernel = log.as_mut().map(|l| l.errors()).unwrap_or_default();
    let own = kernel.iter().find(|m| test.logs.iter().any(|w| m.to_lowercase().contains(w)));
    if let (Status::Pass, Some(m)) = (status, own) {
        status = Status::Warn;
        summary = format!("{summary}. The driver logged an error: {m}");
    }
    ctx.emit(Event::Done(Outcome { status, summary, kernel }));
}

/// Stops a running test from another thread.
#[derive(Clone, Default)]
pub struct Cancel(Arc<Mutex<(bool, i32)>>);

impl Cancel {
    pub fn cancel(&self) {
        let mut g = self.0.lock().unwrap();
        g.0 = true;
        if g.1 > 0 {
            // Fails for a root child. That one ends when `run` closes its input.
            unsafe { libc::kill(-g.1, libc::SIGTERM) };
        }
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.lock().unwrap().0
    }
}

/// A Flatpak cannot bring a password rule, so every test would ask again. The first test that runs as root
/// leaves this program and its rule here until the next start of the phone. The installed program would not
/// do: the user may write to it, and could swap it while the password is remembered.
const KEPT: &str = "/run/fettle/fettle";

fn in_flatpak(engine: &str) -> bool {
    engine.contains("/app/io.github.miromraz.Fettle/")
}

/// Called with administrator rights.
pub fn keep_rights() -> std::io::Result<()> {
    use std::{fs, os::unix::fs::PermissionsExt};
    if !in_flatpak(&engine()) {
        return Ok(());
    }
    let rules = "/run/polkit-1/actions";
    let rule = include_str!("../data/io.github.miromraz.Fettle.policy.in").replace("@BINDIR@", "/run/fettle");
    let put = |path: &str, mode| {
        fs::set_permissions(format!("{path}.new"), fs::Permissions::from_mode(mode))?;
        fs::rename(format!("{path}.new"), path)
    };
    for dir in ["/run/fettle", "/run/polkit-1", rules] {
        fs::create_dir_all(dir)?;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o755))?;
    }
    fs::copy("/proc/self/exe", format!("{KEPT}.new"))?;
    put(KEPT, 0o755)?;
    let file = format!("{rules}/io.github.miromraz.Fettle.policy");
    fs::write(format!("{file}.new"), rule)?;
    put(&file, 0o644)
}

/// Run one test here, after the question for the password if it needs one.
pub fn ask(test: &'static Test) {
    if !test.locked() {
        return exec(test);
    }
    let own = engine();
    let same = in_flatpak(&own) && std::fs::read(KEPT).is_ok_and(|kept| std::fs::read(&own).is_ok_and(|b| b == kept));
    // Only the window of the desktop asks. On a console, pkexec would wait for a terminal it does not own.
    let e = std::process::Command::new("pkexec").args(["--disable-internal-agent", if same { KEPT } else { &own }, "exec", test.id]).exec();
    eprintln!("{}", if e.kind() == std::io::ErrorKind::NotFound { "pkexec is not installed".into() } else { format!("pkexec: {e}") });
    std::process::exit(127);
}

/// Print the motion sensors as they come, one JSON line each, until nobody reads them.
pub fn motion() -> Result<(), String> {
    let mut hub = ssc::Hub::open()?;
    let all: Vec<_> = hub.sensors(&["accel", "gyro", "mag", "pressure", "ambient_light"])?.into_iter().filter(|s| s.available).collect();
    for s in &all {
        let _ = hub.start(s, 25.0);
    }
    while let Ok(v) = hub.poll(&all, 200) {
        // The empty line finds out whether somebody still reads.
        let text: String = v.iter().map(|(i, m)| json!([all[*i].kind, m]).to_string() + "\n").collect();
        if writeln!(std::io::stdout(), "{text}").is_err() {
            break;
        }
    }
    all.iter().for_each(|s| hub.stop(s));
    Ok(())
}

/// The engine binary: next to this program, or from PATH.
pub fn engine() -> String {
    if let Some(app) = sys::sandbox() {
        return format!("{app}/bin/fettle");
    }
    std::env::current_exe()
        .ok()
        .map(|p| p.with_file_name("fettle"))
        .filter(|p| p.exists())
        .map_or("fettle".into(), |p| p.to_string_lossy().into_owned())
}

/// Run one test in a child process, pass its events on, store and return the result.
/// `None` if it was cancelled.
pub fn run(test: &'static Test, cancel: &Cancel, mut on: impl FnMut(&Event)) -> Option<Outcome> {
    let mut started = Instant::now();
    let limit = Duration::from_secs((test.secs * 4 + 20) as u64);
    let bin = engine();
    // A sandbox does not show who may use which device, so there the engine finds out.
    let ask = sys::sandbox().is_some() || test.locked();
    let mut argv = vec![bin.as_str(), if ask { "ask" } else { "exec" }, test.id];
    let user = sys::is_root().then(device::session).flatten();
    let env: Vec<String>;
    if let (false, true, Some(u)) = (test.root || !test.needs.is_empty(), sys::is_root(), user) {
        // Over SSH as root: sound, cameras and the display belong to the logged-in user.
        env = u.as_user();
        argv.splice(0..0, env.iter().map(String::as_str));
    }
    store::mark_running(test.id);
    let mut readings = Vec::new();
    let mut done = None;
    let end = |s: &str| Some(Outcome { status: Status::Fail, summary: s.into(), kernel: vec![] });
    match sys::spawn(&argv, Stdio::piped(), Stdio::piped(), Stdio::piped()) {
        Err(e) => done = end(&format!("Could not start the test: {e}")),
        Ok(mut child) => {
            cancel.0.lock().unwrap().1 = child.0.id() as i32;
            let hold = child.0.stdin.take(); // see `sys::abandoned`
            let (tx, rx) = std::sync::mpsc::channel();
            let out = child.0.stdout.take().unwrap();
            std::thread::spawn(move || {
                for line in BufReader::new(out).lines().map_while(Result::ok) {
                    if tx.send(line).is_err() {
                        break;
                    }
                }
            });
            let mut err = child.0.stderr.take().unwrap();
            let err = std::thread::spawn(move || {
                let mut s = Vec::new();
                let _ = std::io::Read::read_to_end(&mut err, &mut s);
                String::from_utf8_lossy(&s).lines().last().unwrap_or("").to_string()
            });
            let mut begun = false;
            loop {
                match rx.recv_timeout(Duration::from_millis(100)) {
                    Ok(line) => {
                        if !std::mem::replace(&mut begun, true) {
                            started = Instant::now();
                        }
                        let Some(e) = serde_json::from_str(&line).ok().and_then(|v| Event::from_json(&v)) else { continue };
                        on(&e);
                        match e {
                            Event::Reading(k, v) => readings.push((k, v)),
                            Event::Done(o) => {
                                done = Some(o);
                                break;
                            }
                            _ => {}
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) if cancel.is_cancelled() => break,
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) if ask && !begun => {
                        if started.elapsed().as_secs() >= 120 {
                            let summary = "Needs administrator rights, and nobody answered the question for the password".into();
                            done = Some(Outcome { status: Status::Skip, summary, kernel: vec![] });
                            break;
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) if started.elapsed() < limit => {}
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                        done = end(&format!("Hung: no result after {} s. The driver may be stuck", limit.as_secs()));
                        break;
                    }
                    Err(_) => break,
                }
            }
            if done.is_none() && !cancel.is_cancelled() {
                let status = sys::wait(2.0, || child.0.try_wait().ok().flatten());
                let why = if status.is_some() { err.join().unwrap_or_default() } else { String::new() };
                done = match status.and_then(|s| s.code()) {
                    Some(126 | 127) if ask => Some(Outcome {
                        status: Status::Skip,
                        summary: format!("Needs administrator rights. {why}"),
                        kernel: vec![],
                    }),
                    _ => end(&format!("The test crashed. {why}")),
                };
            }
            drop(hold);
            child.stop(8.0);
            cancel.0.lock().unwrap().1 = 0;
        }
    }
    store::clear_running();
    let done = done?;
    store::save(test.id, &done, &readings, started.elapsed().as_millis() as i64);
    Some(done)
}

#[cfg(test)]
mod check {
    use super::*;
    #[test]
    fn registry_is_consistent() {
        for (i, t) in all().iter().enumerate() {
            assert!(GROUPS.iter().any(|g| g.0 == t.group()), "{}", t.id);
            assert!(all()[..i].iter().all(|o| o.id != t.id), "duplicate {}", t.id);
            assert!(t.secs > 0);
        }
        for g in GROUPS {
            assert!(all().iter().any(|t| t.group() == g.0), "empty group {}", g.0);
        }
    }
    #[test]
    fn events_survive_the_wire() {
        let o = Outcome { status: Status::Warn, summary: "a \"b\"\n".into(), kernel: vec!["x".into()] };
        for e in [Event::Step("s".into()), Event::Reading("k".into(), "v".into()), Event::Sample("t".into(), 1.5), Event::Done(o)] {
            let v: Value = serde_json::from_str(&e.to_json().to_string()).unwrap();
            assert_eq!(Event::from_json(&v), Some(e));
        }
        assert_eq!(Event::from_json(&json!({"other": 1})), None);
    }
}

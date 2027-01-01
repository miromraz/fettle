//! Results on disk: the latest result of every test for each kernel it ran on.
use crate::{Outcome, Status, device, sys};
use serde_json::{Map, Value, json};
use std::fs;
use std::io::Write;
use std::path::PathBuf;

/// Kernels to remember. Older ones are dropped.
const KEEP: usize = 12;

pub fn dir() -> PathBuf {
    let own = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|p| p.is_absolute());
    let base = own.unwrap_or_else(|| {
        // A test with administrator rights still belongs to the user on the screen.
        let home = sys::is_root().then(device::session).flatten().map(|s| s.home.clone().into());
        PathBuf::from(home.or(std::env::var_os("HOME")).unwrap_or("/tmp".into())).join(".local/share")
    });
    base.join("fettle")
}

/// Do file work as the owner of the home folder: root must not follow links that this user made.
fn as_owner<T>(f: impl FnOnce() -> T) -> T {
    let own = !sys::is_root() || std::env::var_os("XDG_DATA_HOME").is_some();
    let Some(s) = (!own).then(device::session).flatten() else { return f() };
    // For this thread and for files only.
    unsafe { (libc::setfsgid(s.gid), libc::setfsuid(s.uid)) };
    let r = f();
    unsafe { (libc::setfsuid(0), libc::setfsgid(0)) };
    r
}

fn text(name: &str) -> Option<String> {
    as_owner(|| fs::read_to_string(dir().join(name)).ok())
}

/// Write a file so that a crash leaves either the old or the new content.
fn write(name: &str, text: &str) -> std::io::Result<()> {
    as_owner(|| write_here(&dir(), name, text))
}

fn write_here(d: &std::path::Path, name: &str, text: &str) -> std::io::Result<()> {
    fs::create_dir_all(d)?;
    let tmp = d.join(format!("{name}.tmp"));
    let mut f = fs::File::create(&tmp)?;
    f.write_all(text.as_bytes())?;
    f.sync_all()?;
    fs::rename(&tmp, d.join(name))?;
    fs::File::open(d)?.sync_all()
}

/// Note which test is about to run. If the phone dies, the note is still there after the reboot.
pub fn mark_running(id: &str) {
    let _ = write("running", &json!({"id": id, "boot": sys::boot_id(), "kernel": sys::kernel()}).to_string());
}

pub fn clear_running() {
    let _ = as_owner(|| fs::remove_file(dir().join("running")));
}

#[derive(Clone, Debug)]
pub struct Record {
    pub outcome: Outcome,
    pub readings: Vec<(String, String)>,
    /// Seconds since 1970.
    pub time: i64,
    pub ms: i64,
}

/// kernel release -> test id -> record. The newest kernel is last.
#[derive(Default)]
pub struct Results(Map<String, Value>);

fn record(v: &Value) -> Option<Record> {
    let text = |v: &Value| v.as_str().unwrap_or("").to_string();
    Some(Record {
        outcome: Outcome {
            status: Status::parse(v["status"].as_str()?)?,
            summary: text(&v["summary"]),
            kernel: v["kernel"].as_array().map(|a| a.iter().map(text).collect()).unwrap_or_default(),
        },
        readings: v["readings"].as_array().map(|a| a.iter().map(|r| (text(&r[0]), text(&r[1]))).collect()).unwrap_or_default(),
        time: v["time"].as_i64().unwrap_or(0),
        ms: v["ms"].as_i64().unwrap_or(0),
    })
}

impl Results {
    pub fn load() -> Results {
        let mut r = Results(text("results.json").and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default());
        let note = text("running").and_then(|t| serde_json::from_str::<Value>(&t).ok());
        if let Some(note) = note.filter(|n| n["boot"].as_str() != Some(&sys::boot_id())) {
            if let (Some(id), Some(kernel)) = (note["id"].as_str(), note["kernel"].as_str()) {
                let o = Outcome { status: Status::Fail, summary: "The phone crashed or restarted during this test".into(), kernel: vec![] };
                r.put(kernel, id, &o, &[], 0);
                let _ = r.flush();
            }
            clear_running();
        }
        r
    }
    fn put(&mut self, kernel: &str, id: &str, o: &Outcome, readings: &[(String, String)], ms: i64) {
        let time = sys::clock_ms(libc::CLOCK_REALTIME) / 1000;
        // Take the kernel out and put it back so that the newest one stays last.
        let mut tests = self.0.shift_remove(kernel).and_then(|v| v.as_object().cloned()).unwrap_or_default();
        tests.insert(id.into(), json!({"status": o.status.key(), "summary": o.summary, "kernel": o.kernel, "readings": readings, "time": time, "ms": ms}));
        self.0.insert(kernel.into(), Value::Object(tests));
        while self.0.len() > KEEP {
            let oldest = self.0.keys().next().unwrap().clone();
            self.0.shift_remove(&oldest);
        }
    }
    fn flush(&self) -> std::io::Result<()> {
        write("results.json", &serde_json::to_string(&self.0)?)
    }
    /// Latest result on the running kernel.
    pub fn get(&self, id: &str) -> Option<Record> {
        record(self.0.get(&sys::kernel())?.get(id)?)
    }
    /// Results on other kernels, newest first.
    pub fn earlier(&self, id: &str) -> Vec<(String, Record)> {
        let now = sys::kernel();
        self.0.iter().rev().filter(|(k, _)| **k != now).filter_map(|(k, v)| Some((k.clone(), record(v.get(id)?)?))).collect()
    }
    /// It works on another kernel but not on this one.
    pub fn regressed(&self, id: &str) -> Option<String> {
        let now = self.get(id)?.outcome.status;
        if !matches!(now, Status::Fail | Status::Warn) {
            return None;
        }
        self.earlier(id).into_iter().find(|(_, r)| r.outcome.status == Status::Pass).map(|(k, _)| k)
    }
}

/// Store one result. Reads the file again first: the app and a shell may both be running tests.
pub fn save(id: &str, o: &Outcome, readings: &[(String, String)], ms: i64) {
    let mut r = Results(text("results.json").and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default());
    r.put(&sys::kernel(), id, o, readings, ms);
    if let Err(e) = r.flush() {
        eprintln!("fettle: could not save the result: {e}");
    }
}

/// The whole result as Markdown, for a bug report or a feature table.
pub fn report(r: &Results) -> String {
    let count = |s| crate::all().iter().filter(|t| r.get(t.id).map(|x| x.outcome.status) == s).count();
    let mut out = format!(
        "# {} · hardware check\n\nKernel `{}` · {}\n\n{} work · {} partly · {} do not · {} not tested\n",
        device::model(), sys::kernel(), os(),
        count(Some(Status::Pass)), count(Some(Status::Warn)), count(Some(Status::Fail)), count(Some(Status::Skip)) + count(None),
    );
    for (key, title) in crate::GROUPS {
        let tests: Vec<_> = crate::all().iter().filter(|t| t.group() == *key).collect();
        if tests.is_empty() {
            continue;
        }
        out += &format!("\n## {title}\n\n| Feature | Result | Measured |\n|-|-|-|\n");
        for t in tests {
            let (label, mut text) = match r.get(t.id) {
                Some(x) => (x.outcome.status.label(), x.outcome.summary),
                None => ("Not run", String::new()),
            };
            if let Some(k) = r.regressed(t.id) {
                text += &format!(" (worked on {k})");
            }
            out += &format!("| {} | {label} | {} |\n", t.title, text.replace('|', "/").replace('\n', " "));
        }
    }
    out
}

pub fn os() -> String {
    let t = sys::read("/run/host/os-release").or_else(|| sys::read("/etc/os-release")).unwrap_or_default();
    let get = |k: &str| t.lines().find_map(|l| l.strip_prefix(k)).map(|v| v.trim_matches('"').to_string());
    let name = get("PRETTY_NAME=").unwrap_or("Linux".into());
    get("IMAGE_VERSION=").map(|v| format!("{name} {v}")).unwrap_or(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn out(status: Status) -> Outcome {
        Outcome { status, summary: "x".into(), kernel: vec![] }
    }
    #[test]
    fn a_pass_on_another_kernel_is_a_regression() {
        let mut r = Results::default();
        r.put("1.0-old", "gpu.render", &out(Status::Pass), &[("a".into(), "b".into())], 5);
        r.put(&sys::kernel(), "gpu.render", &out(Status::Fail), &[], 5);
        assert_eq!(r.regressed("gpu.render").as_deref(), Some("1.0-old"));
        assert_eq!(r.earlier("gpu.render")[0].1.readings, [("a".to_string(), "b".to_string())]);
        r.put(&sys::kernel(), "gpu.render", &out(Status::Pass), &[], 5);
        assert_eq!(r.regressed("gpu.render"), None);
    }
    #[test]
    fn the_oldest_kernel_is_dropped() {
        let mut r = Results::default();
        for i in 0..KEEP + 3 {
            r.put(&format!("k{i}"), "t", &out(Status::Pass), &[], 1);
        }
        r.put("k3", "t", &out(Status::Pass), &[], 1);
        r.put("new", "t", &out(Status::Pass), &[], 1);
        assert_eq!(r.0.len(), KEEP);
        assert!(r.0.contains_key("k3") && !r.0.contains_key("k4"));
    }
}

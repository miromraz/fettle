//! Small helpers around sysfs, processes, D-Bus (through busctl) and the kernel log.
use serde_json::Value;
use std::cell::Cell;
use std::fs;
use std::io::{ErrorKind, Read};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

pub fn read(path: impl AsRef<Path>) -> Option<String> {
    let raw = fs::read(path).ok()?;
    Some(String::from_utf8_lossy(&raw).trim_matches(['\n', ' ', '\0']).to_string())
}

pub fn num(path: impl AsRef<Path>) -> Option<i64> {
    read(path)?.parse().ok()
}

pub fn name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Entries of `dir` that start with `prefix`, in natural order (event2 before event10).
pub fn list(dir: impl AsRef<Path>, prefix: &str) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = fs::read_dir(dir)
        .map(|d| d.flatten().map(|e| e.path()).filter(|p| name(p).starts_with(prefix)).collect())
        .unwrap_or_default();
    v.sort_by_key(|p| {
        let n = name(p);
        let stem = n.trim_end_matches(|c: char| c.is_ascii_digit());
        (stem.to_string(), n[stem.len()..].parse::<u64>().unwrap_or(0))
    });
    v
}

/// Whole groups of `N`. The `as_chunks` of the standard library needs a newer Rust than Debian 13 has.
pub fn groups<const N: usize, T>(v: &[T]) -> impl Iterator<Item = &[T; N]> {
    v.chunks_exact(N).map(|c| c.try_into().unwrap())
}

/// Files whose path starts with `path`.
pub fn starting_with(path: &str) -> Vec<PathBuf> {
    let (dir, prefix) = path.rsplit_once('/').unwrap_or((".", path));
    list(dir, prefix)
}

/// Whether this user may read and write a device file.
pub fn may_use(path: &Path) -> bool {
    std::ffi::CString::new(path.to_string_lossy().as_bytes()).is_ok_and(|p| unsafe { libc::access(p.as_ptr(), libc::R_OK | libc::W_OK) == 0 })
}

/// Name of the driver bound to a sysfs device.
pub fn driver(dev: &Path) -> Option<String> {
    fs::read_link(dev.join("driver")).ok().map(|p| name(&p))
}

/// The value in brackets of a sysfs choice such as "host [device]".
pub fn chosen(text: &str) -> &str {
    text.split_once('[').and_then(|(_, r)| r.split_once(']')).map_or(text, |(v, _)| v)
}

pub fn boot_id() -> String {
    read("/proc/sys/kernel/random/boot_id").unwrap_or_default()
}

pub fn kernel() -> String {
    read("/proc/sys/kernel/osrelease").unwrap_or_default()
}

pub fn is_root() -> bool {
    unsafe { libc::geteuid() == 0 }
}

pub fn which(tool: &str) -> bool {
    ["/usr/bin", "/usr/sbin", "/usr/local/bin", "/bin"].iter().any(|d| Path::new(d).join(tool).exists())
}

pub fn clock_ms(id: libc::clockid_t) -> i64 {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_gettime(id, &mut t) };
    t.tv_sec * 1000 + t.tv_nsec / 1_000_000
}

static CANCELLED: AtomicBool = AtomicBool::new(false);
static ARMED: AtomicBool = AtomicBool::new(false);

/// In a test process: turn SIGTERM and SIGINT into an unwind of the running test, so that guards
/// put brightness, volume and clocks back.
pub fn unwind_on_signal() {
    extern "C" fn note(_: libc::c_int) {
        CANCELLED.store(true, Ordering::Relaxed);
    }
    ARMED.store(true, Ordering::Relaxed);
    for s in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        unsafe { libc::signal(s, note as *const () as libc::sighandler_t) };
    }
}

/// The app holds the other end of this process's stdin and lets go to cancel, or when it dies.
/// Unlike a signal, that also reaches a test that runs as root.
fn abandoned() -> bool {
    static PIPE: LazyLock<bool> = LazyLock::new(|| unsafe {
        let mut s: libc::stat = std::mem::zeroed();
        libc::fstat(0, &mut s) == 0 && s.st_mode & libc::S_IFMT == libc::S_IFIFO
    });
    let mut p = libc::pollfd { fd: 0, events: 0, revents: 0 };
    ARMED.load(Ordering::Relaxed) && *PIPE && unsafe { libc::poll(&mut p, 1, 0) } == 1 && p.revents & libc::POLLHUP != 0
}

thread_local! {
    static RESTORING: Cell<bool> = const { Cell::new(false) };
}

/// Put a setting back. A cancel that arrives meanwhile has to wait.
pub fn restore(f: impl FnOnce()) {
    let outer = RESTORING.replace(true);
    f();
    RESTORING.set(outer);
}

/// End the test now if it was cancelled. Every wait in this file comes through here.
pub fn checkpoint() {
    if !RESTORING.get() && !std::thread::panicking() && (CANCELLED.load(Ordering::Relaxed) || abandoned()) {
        std::panic::resume_unwind(Box::new("cancelled"));
    }
}

pub fn sleep_ms(ms: u64) {
    let end = Instant::now() + Duration::from_millis(ms);
    loop {
        checkpoint();
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return;
        }
        std::thread::sleep(left.min(Duration::from_millis(50)));
    }
}

/// Runs its closure when dropped: puts a changed setting back however the test ends.
pub struct Guard<F: FnMut()>(pub F);
impl<F: FnMut()> Drop for Guard<F> {
    fn drop(&mut self) {
        restore(|| (self.0)());
    }
}

/// Waits until heat protection leaves the clocks alone. Until then the limits in sysfs are not the
/// user's, and putting them back would make them permanent. `kind` is `cpufreq` or `devfreq`.
pub fn cool(kind: &str) -> bool {
    let limits = || list("/sys/class/thermal", "cooling_device").iter().any(|d| read(d.join("type")).is_some_and(|t| t.contains(kind)) && num(d.join("cur_state")).unwrap_or(0) > 0);
    wait(20.0, || (!limits()).then_some(())).is_some()
}

/// Poll `f` until it gives a value or the time is up: often at first, then every 50 ms.
pub fn wait<T>(secs: f64, mut f: impl FnMut() -> Option<T>) -> Option<T> {
    let end = Instant::now() + Duration::from_secs_f64(secs);
    let mut step = 1;
    loop {
        if let Some(v) = f() {
            return Some(v);
        }
        if Instant::now() >= end {
            return None;
        }
        sleep_ms(step);
        step = (step * 2).min(50);
    }
}

/// Wait until there is something to read or the other end is gone. False after `secs`.
pub fn readable(f: &impl AsRawFd, secs: f64) -> bool {
    let end = Instant::now() + Duration::from_secs_f64(secs);
    loop {
        checkpoint();
        let mut p = libc::pollfd { fd: f.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        if unsafe { libc::poll(&mut p, 1, 100) } > 0 {
            return true;
        }
        if Instant::now() >= end {
            return false;
        }
    }
}

pub struct Out {
    pub ok: bool,
    pub out: String,
    pub err: String,
}

impl Out {
    /// Last useful line of the error output, for a one-line message.
    pub fn why(&self) -> String {
        let text = if self.err.trim().is_empty() { &self.out } else { &self.err };
        let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.contains(" INFO ")).collect();
        let line = lines.iter().find(|l| l.contains("ERROR") || l.contains("rror:")).or(lines.last());
        line.unwrap_or(&"no output").chars().take(200).collect()
    }
}

/// A child in its own process group that is killed, with everything it started, when dropped.
pub struct Proc(pub Child);

impl Proc {
    /// A process stuck inside a driver cannot be killed; give up on it after two seconds.
    pub fn kill(&mut self) {
        unsafe { libc::kill(-(self.0.id() as i32), libc::SIGKILL) };
        let end = Instant::now() + Duration::from_secs(2);
        while matches!(self.0.try_wait(), Ok(None)) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    /// Ask politely first: capture pipelines release their hardware on SIGINT, tests put settings back.
    pub fn stop(&mut self, secs: f64) {
        unsafe { libc::kill(-(self.0.id() as i32), libc::SIGINT) };
        if wait(secs, || self.0.try_wait().ok().flatten()).is_none() {
            self.kill();
        }
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            self.kill();
        }
    }
}

/// In the sandbox of a Flatpak: the folder of this app as the phone itself sees it.
pub fn sandbox() -> Option<&'static str> {
    static S: LazyLock<Option<String>> = LazyLock::new(|| {
        fs::read_to_string("/.flatpak-info").ok()?.lines().find_map(|l| l.strip_prefix("app-path=")).map(String::from)
    });
    S.as_deref()
}

/// Start a program of the phone, from a sandbox as well.
pub fn spawn(argv: &[&str], stdin: Stdio, stdout: Stdio, stderr: Stdio) -> std::io::Result<Proc> {
    let data = format!("--env=XDG_DATA_HOME={}", std::env::var("XDG_DATA_HOME").unwrap_or_default());
    let mut argv = argv.to_vec();
    if sandbox().is_some() {
        argv.splice(0..0, ["flatpak-spawn", "--host", "--watch-bus", "--env=LC_ALL=C.UTF-8", &data]);
    }
    let mut c = Command::new(argv[0]);
    // Debian leaves the system tools (iw) out of a normal user's path.
    let path = std::env::var("PATH").unwrap_or_default() + ":/usr/sbin:/sbin";
    c.args(&argv[1..]).env("LC_ALL", "C.UTF-8").env("PATH", path).stdin(stdin).stdout(stdout).stderr(stderr).process_group(0);
    c.spawn().map(Proc)
}

/// Everything a child writes, sent when it closes its end.
fn collect(mut from: impl Read + Send + 'static) -> std::sync::mpsc::Receiver<String> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut s = Vec::new();
        let _ = from.read_to_end(&mut s);
        tx.send(String::from_utf8_lossy(&s).into_owned())
    });
    rx
}

/// Run a command to the end, or kill it after `secs`.
pub fn run(secs: f64, argv: &[&str]) -> Out {
    let fail = |err: String| Out { ok: false, out: String::new(), err };
    let mut p = match spawn(argv, Stdio::null(), Stdio::piped(), Stdio::piped()) {
        Ok(p) => p,
        Err(e) if e.kind() == ErrorKind::NotFound => return fail(format!("{} is not installed", argv[0])),
        Err(e) => return fail(format!("{}: {e}", argv[0])),
    };
    let (out, err) = (collect(p.0.stdout.take().unwrap()), collect(p.0.stderr.take().unwrap()));
    let end = wait(secs, || p.0.try_wait().ok().flatten());
    if end.is_none() {
        p.kill();
    }
    // Not for ever: a process stuck in a driver keeps its end open.
    let text = |r: std::sync::mpsc::Receiver<String>| r.recv_timeout(Duration::from_secs(2)).unwrap_or_default();
    let mut r = Out { ok: end.is_some_and(|s| s.success()), out: text(out), err: text(err) };
    if sandbox().is_some() && r.err.contains("Failed to execute child process") {
        return fail(format!("{} is not installed", argv[0]));
    }
    if end.is_none() {
        r.err.push_str(&format!("\n{} did not finish within {secs} s", argv[0]));
    }
    r
}

/// Which bus: the machine's or the logged-in user's.
#[derive(Clone, Copy, PartialEq)]
pub enum Bus {
    System,
    User,
}

fn busctl(bus: Bus, secs: f64, args: &[&str]) -> Result<Value, String> {
    let limit = format!("--timeout={secs}");
    let mut argv = vec!["busctl", if bus == Bus::System { "--system" } else { "--user" }, "--json=short", &limit];
    argv.extend(args);
    let r = run(secs + 2.0, &argv);
    if !r.ok {
        return Err(r.why());
    }
    Ok(serde_json::from_str::<Value>(&r.out).map(|v| v["data"].clone()).unwrap_or(Value::Null))
}

pub fn prop(bus: Bus, dest: &str, path: &str, iface: &str, prop: &str) -> Result<Value, String> {
    busctl(bus, 5.0, &["get-property", dest, path, iface, prop])
}

/// Call a method. `args` is the busctl form: signature first, then the values.
pub fn call(bus: Bus, dest: &str, path: &str, iface: &str, method: &str, args: &[&str]) -> Result<Value, String> {
    let mut a = vec!["call", dest, path, iface, method];
    a.extend(args);
    busctl(bus, 25.0, &a)
}

pub fn set_prop(bus: Bus, dest: &str, path: &str, iface: &str, args: &[&str]) -> Result<Value, String> {
    let mut a = vec!["set-property", dest, path, iface];
    a.extend(args);
    busctl(bus, 25.0, &a)
}

/// All objects of a service that has an object manager: path -> interface -> property.
pub fn objects(dest: &str, root: &str) -> Result<serde_json::Map<String, Value>, String> {
    let v = call(Bus::System, dest, root, "org.freedesktop.DBus.ObjectManager", "GetManagedObjects", &[])?;
    v[0].as_object().cloned().ok_or_else(|| "unexpected answer".into())
}

/// Reads kernel messages that arrive after it was opened.
pub struct Kmsg(fs::File);

impl Kmsg {
    pub fn from_now() -> Option<Kmsg> {
        let k = Kmsg::from_boot()?;
        unsafe { libc::lseek(k.0.as_raw_fd(), 0, libc::SEEK_END) };
        Some(k)
    }
    pub fn from_boot() -> Option<Kmsg> {
        fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open("/dev/kmsg").ok().map(Kmsg)
    }
    /// (level, text) of every message so far, without hardware addresses.
    pub fn drain(&mut self) -> Vec<(u8, String)> {
        let mut buf = [0u8; 8192];
        let mut v = Vec::new();
        loop {
            match self.0.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let s = String::from_utf8_lossy(&buf[..n]);
                    let Some((head, text)) = s.split_once(';') else { continue };
                    let prio: u32 = head.split(',').next().and_then(|p| p.parse().ok()).unwrap_or(6);
                    // Facility 0 is the kernel; others are programs writing to /dev/kmsg.
                    if prio >> 3 == 0 {
                        v.push(((prio & 7) as u8, without_macs(text.lines().next().unwrap_or(""))));
                    }
                }
                Err(e) if e.raw_os_error() == Some(libc::EPIPE) => continue, // overwritten, go on
                Err(_) => break,
            }
        }
        v
    }
    /// Distinct error messages since the last call.
    pub fn errors(&mut self) -> Vec<String> {
        let mut v: Vec<String> = Vec::new();
        for (level, text) in self.drain() {
            if level <= 3 && !v.contains(&text) {
                v.push(text);
            }
        }
        v
    }
}

/// Hides hardware addresses of radios nearby: reports get shared.
fn without_macs(s: &str) -> String {
    let b = s.as_bytes();
    let mac = |i: usize| b.len() >= i + 17 && (0..17).all(|k| if k % 3 == 2 { b[i + k] == b':' } else { b[i + k].is_ascii_hexdigit() });
    let (mut out, mut i) = (Vec::with_capacity(b.len()), 0);
    while i < b.len() {
        let hide = mac(i);
        out.extend_from_slice(if hide { b"<address>" } else { &b[i..=i] });
        i += if hide { 17 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Run the calling thread on one CPU only. False if that CPU is offline.
pub fn pin(cpu: usize) -> bool {
    unsafe {
        let mut set: libc::cpu_set_t = std::mem::zeroed();
        libc::CPU_SET(cpu, &mut set);
        libc::sched_setaffinity(0, size_of::<libc::cpu_set_t>(), &set) == 0
    }
}

/// CPU numbers from a list such as "0-5,7".
pub fn cpus(list: &str) -> Vec<usize> {
    list.split([',', ' '])
        .filter(|s| !s.is_empty())
        .flat_map(|part| {
            let (a, b) = part.split_once('-').unwrap_or((part, part));
            a.parse::<usize>().unwrap_or(0)..=b.parse().unwrap_or(0)
        })
        .collect()
}

pub fn mean(v: &[f64]) -> f64 {
    if v.is_empty() { 0.0 } else { v.iter().sum::<f64>() / v.len() as f64 }
}

/// Standard deviation.
pub fn spread(v: &[f64]) -> f64 {
    let m = mean(v);
    mean(&v.iter().map(|x| (x - m).powi(2)).collect::<Vec<_>>()).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parsing() {
        assert_eq!(cpus("0-2,5"), [0, 1, 2, 5]);
        assert_eq!(cpus("6 7"), [6, 7]);
        assert_eq!(chosen("host [device]"), "device");
        assert_eq!(chosen("none"), "none");
        assert_eq!(without_macs("wlan0: lost 00:1a:2B:3c:4d:5e at 10:20:30 °"), "wlan0: lost <address> at 10:20:30 °");
        assert_eq!(spread(&[1.0, 3.0]), 1.0);
    }
    #[test]
    fn a_hung_command_is_killed() {
        let t = Instant::now();
        let r = run(0.3, &["sleep", "20"]);
        assert!(!r.ok && r.err.contains("did not finish") && t.elapsed().as_secs() < 5);
        assert!(run(5.0, &["no-such-tool"]).err.contains("not installed"));
    }
}

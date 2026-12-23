use crate::sys::{self, num, read};
use crate::{Ctx, R, Test, device, fail, skip, warn};
use std::path::PathBuf;
use std::time::{Duration, Instant};

pub const TESTS: &[Test] = &[
    Test::new("soc.cores", "Processor cores", 6, cores, "Runs the same calculation on every core in turn. Passes if all cores are on and give the same answer."),
    Test::new("soc.speed", "Speed under load", 6, speed, "Loads one core of each group and measures its real clock with the cycle counter. Passes within 5% of the speed the chip is rated for."),
    Test::new("soc.steps", "Every speed step", 25, steps, "Sets each processor speed in turn and measures the clock that results. Passes if every step is within 5%.").root(),
    Test::new("soc.idle", "Idle states", 4, idle, "Lets the phone rest for three seconds. Passes if every core used its deepest sleep state."),
    Test::new("soc.counters", "Performance counters", 1, counters, "Counts cycles and instructions of a known loop. Passes if the instruction count is right."),
    Test::new("soc.memory", "Memory", 15, memory, "Fills up to 512 MB with patterns and reads them back. Passes if every word is right. Also measures the speed."),
    Test::new("soc.heat", "Temperature sensors", 8, heat, "Reads every temperature sensor, then loads one core. Passes if all values are plausible and the loaded core gets warmer."),
    Test::new("soc.processors", "Helper processors", 2, processors, "Checks that the audio, compute and modem processors are running and did not crash.").part("helpers"),
    Test::new("soc.dsp", "Compute DSP access", 1, dsp, "Checks that programs can reach the compute DSP. No program is run on it.").part("dsp"),
    Test::new("soc.npu", "Neural processor", 1, npu, "Checks that programs can reach the neural processor. No model is run on it.").part("npu"),
    Test::new("soc.random", "Random number generator", 3, random, "Reads 64 KB from the hardware generator. Passes if the values look evenly spread and do not repeat.").root(),
    Test::new("soc.bus", "Memory and bus speed", 6, bus, "Reads the speed of the memory and of the connections inside the chip, at rest and while two cores copy data. Passes if it rises with the load.").root(),
    Test::new("soc.blocks", "Functions of the chip", 2, blocks, "Goes through everything this chip can do, and checks that Linux has a driver for it. Names the test that uses each function."),
    Test::new("soc.modes", "Power profiles", 6, modes, "Switches through the power profiles that the system offers and back."),
];

const CPU: &str = "/sys/devices/system/cpu";

/// A fixed amount of integer and floating-point work with one right answer.
fn work() -> u64 {
    let (mut x, mut f) = (0x1234_5678_9abc_def0u64, 1.0f64);
    for i in 0..3_000_000u64 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x = x.wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left((i & 31) as u32);
        f = (f + (x >> 40) as f64).sqrt() + 1.0;
    }
    std::hint::black_box(x ^ f.to_bits())
}

fn core_name(cpu: usize) -> String {
    let midr = read(format!("{CPU}/cpu{cpu}/regs/identification/midr_el1")).unwrap_or_default();
    let v = u64::from_str_radix(midr.trim_start_matches("0x"), 16).unwrap_or(0);
    match ((v >> 24) & 0xff, (v >> 4) & 0xfff) {
        (0x41, 0xd03) => "Cortex-A53".into(),
        (0x41, 0xd08) => "Cortex-A72".into(),
        (0x51, 0x804) => "Kryo 4xx Gold".into(),
        (0x51, 0x805) => "Kryo 4xx Silver".into(),
        (0, 0) => "Core".into(),
        (a, b) => format!("Core {a:02x}:{b:03x}"),
    }
}

fn cores(c: &Ctx) -> R {
    let list = |f: &str| sys::cpus(&read(format!("{CPU}/{f}")).unwrap_or_default());
    let (present, online) = (list("present"), list("online"));
    let mut right = None;
    let mut bad = Vec::new();
    for &cpu in &online {
        c.step(format!("Core {cpu}"));
        if !sys::pin(cpu) {
            fail!("Core {cpu} does not accept work");
        }
        work(); // let the clock rise first
        let t = Instant::now();
        let r = work();
        let ms = t.elapsed().as_secs_f64() * 1e3;
        c.read(format!("Core {cpu} · {}", core_name(cpu)), format!("{ms:.1} ms"));
        if *right.get_or_insert(r) != r {
            bad.push(cpu.to_string());
        }
    }
    if !bad.is_empty() {
        fail!("Core {} calculates wrong results", bad.join(", "));
    }
    let built = device::chip().map_or(present.len(), |s| s.cores.iter().map(|g| g.count).sum());
    if online.len() < built {
        fail!("{} of {built} cores are on", online.len());
    }
    Ok(format!("All {} cores are on and agree", online.len()))
}

/// Counts cycles and instructions of this thread in user mode.
struct Pmu(i32, i32);
impl Drop for Pmu {
    fn drop(&mut self) {
        unsafe { (libc::close(self.0), libc::close(self.1)) };
    }
}
impl Pmu {
    /// Counters for a thread on this core. Chips with two kinds of core can have a counting unit for each.
    fn open(cpu: usize) -> Option<Pmu> {
        let unit = sys::list("/sys/bus/event_source/devices", "").into_iter().find(|d| read(d.join("cpus")).is_some_and(|l| sys::cpus(&l).contains(&cpu))).and_then(|d| num(d.join("type"))).unwrap_or(0) as u64;
        let one = |event: u64| unsafe {
            let mut a = [0u8; 128]; // struct perf_event_attr
            a[4..8].copy_from_slice(&128u32.to_ne_bytes());
            a[8..16].copy_from_slice(&(unit << 32 | event).to_ne_bytes());
            a[40..48].copy_from_slice(&(1u64 << 5 | 1 << 6).to_ne_bytes()); // exclude kernel, hypervisor
            libc::syscall(libc::SYS_perf_event_open, a.as_ptr(), 0, -1, -1, 0) as i32
        };
        let (cycles, instructions) = (one(0), one(1));
        (cycles >= 0 && instructions >= 0).then(|| Pmu(cycles, instructions))
    }
    fn read(&self) -> (u64, u64) {
        let one = |fd| {
            let mut v = [0u8; 8];
            unsafe { libc::read(fd, v.as_mut_ptr().cast(), 8) };
            u64::from_ne_bytes(v)
        };
        (one(self.0), one(self.1))
    }
}

/// Clock in MHz of the core this thread runs on, measured over `ms` of full load. Best of slices of
/// 20 ms, against the time this thread really ran: other programs take turns on the same core.
fn real_mhz(pmu: &Pmu, ms: u64) -> f64 {
    let ran = || {
        let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut t) };
        t.tv_sec as f64 * 1e6 + t.tv_nsec as f64 / 1e3
    };
    (0..(ms / 20).max(1)).map(|_| {
        let (a, t) = (pmu.read().0, ran());
        spin(20);
        (pmu.read().0 - a) as f64 / (ran() - t)
    }).fold(0.0, f64::max)
}

fn spin(ms: u64) {
    let t = Instant::now();
    let mut x = 1u64;
    while t.elapsed() < Duration::from_millis(ms) {
        for _ in 0..5_000 {
            x = std::hint::black_box(x.wrapping_mul(6364136223846793005).wrapping_add(1));
        }
    }
}

fn policies() -> Vec<(PathBuf, usize)> {
    sys::list(format!("{CPU}/cpufreq"), "policy")
        .into_iter()
        .filter_map(|p| {
            let cpu = *sys::cpus(&read(p.join("affected_cpus"))?).last()?;
            Some((p, cpu))
        })
        .collect()
}

fn speed(c: &Ctx) -> R {
    let ps = policies();
    if ps.is_empty() {
        fail!("The processor speed cannot be changed: no cpufreq driver");
    }
    let mut measured = true;
    let (mut slow, mut parts) = (Vec::new(), Vec::new());
    for (i, (p, cpu)) in ps.into_iter().enumerate() {
        let max = num(p.join("cpuinfo_max_freq")).unwrap_or(0) as f64 / 1e3;
        let cap = num(p.join("scaling_max_freq")).unwrap_or(0) as f64 / 1e3;
        c.step(format!("Loading core {cpu}"));
        sys::pin(cpu);
        let pmu = Pmu::open(cpu);
        measured &= pmu.is_some();
        let t = Instant::now();
        let mut top = 0f64;
        while t.elapsed() < Duration::from_millis(1200) {
            let set = num(p.join("scaling_cur_freq")).unwrap_or(0) as f64 / 1e3;
            let mhz = pmu.as_ref().map_or_else(|| { work(); set }, |m| real_mhz(m, 60));
            c.plot(&format!("Core {cpu} MHz"), mhz);
            top = top.max(mhz);
        }
        let group = read(p.join("affected_cpus")).unwrap_or_default();
        c.read(format!("Cores {group} · {}", core_name(cpu)), format!("{top:.0} of {max:.0} MHz, {}", read(p.join("scaling_governor")).unwrap_or_default()));
        parts.push(format!("{top:.0} MHz"));
        let rated = device::chip().and_then(|s| s.cores.get(i)).map_or(0.0, |g| g.mhz as f64);
        if max < rated * 0.99 {
            slow.push(format!("the driver stops cores {group} at {max:.0} MHz, the chip is made for {rated:.0}"));
        } else if cap < max {
            slow.push(format!("cores {group} are limited to {cap:.0} MHz"));
        } else if top < max * 0.95 {
            slow.push(format!("cores {group} reach {top:.0} of {max:.0} MHz"));
        }
    }
    if !slow.is_empty() {
        warn!("Slower than it should be: {}", slow.join(", "));
    }
    Ok(format!("Full speed under load: {}{}", parts.join(" and "), if measured { ", measured" } else { " as reported" }))
}

fn steps(c: &Ctx) -> R {
    if !sys::cool("cpufreq") {
        skip!("Too hot: heat protection limits the clocks. Try again when the phone is cool");
    }
    let (mut bad, mut n) = (Vec::new(), 0);
    for (p, cpu) in policies() {
        let file = |f: &str| p.join(f);
        let old = (read(file("scaling_min_freq")).unwrap_or_default(), read(file("scaling_max_freq")).unwrap_or_default());
        let set = |f: &str, v: &str| std::fs::write(file(f), v);
        // Widen first: the kernel refuses a minimum above the maximum.
        let _back = sys::Guard(|| {
            let _ = (set("scaling_min_freq", &read(file("cpuinfo_min_freq")).unwrap_or_default()), set("scaling_max_freq", &old.1), set("scaling_min_freq", &old.0));
        });
        let freqs: Vec<i64> = read(file("scaling_available_frequencies")).unwrap_or_default().split_whitespace().filter_map(|f| f.parse().ok()).collect();
        if freqs.is_empty() {
            skip!("The driver does not list its speed steps");
        }
        sys::pin(cpu);
        let Some(pmu) = Pmu::open(cpu) else { fail!("No cycle counter to measure the clock of core {cpu} with") };
        for f in freqs {
            let v = f.to_string();
            // Going up in order: raise the maximum, then the minimum.
            if let Err(e) = set("scaling_max_freq", &v).and_then(|_| set("scaling_min_freq", &v)) {
                fail!("Could not set {} MHz: {e}", f / 1000);
            }
            real_mhz(&pmu, 40);
            let want = f as f64 / 1e3;
            let off = |mhz: f64| (mhz / want - 1.0).abs() > 0.05;
            // Up to three tries: other work on the core can spoil one.
            let mut mhz = real_mhz(&pmu, 100);
            for _ in 0..2 {
                if off(mhz) {
                    mhz = real_mhz(&pmu, 100);
                }
            }
            c.plot(&format!("Core {cpu} MHz"), mhz);
            c.read(format!("Core {cpu} · {want:.0} MHz"), format!("{mhz:.0} MHz"));
            n += 1;
            if off(mhz) {
                bad.push(format!("{want:.0} → {mhz:.0}"));
            }
        }
    }
    if !bad.is_empty() {
        warn!("{} of {n} steps run at another speed: {} MHz", bad.len(), bad.join(", "));
    }
    Ok(format!("All {n} speed steps give the right clock"))
}

fn idle(c: &Ctx) -> R {
    let states = |cpu: usize| -> Vec<(String, i64, i64)> {
        sys::list(format!("{CPU}/cpu{cpu}/cpuidle"), "state")
            .iter()
            .map(|s| (read(s.join("name")).unwrap_or_default(), num(s.join("usage")).unwrap_or(0), num(s.join("time")).unwrap_or(0)))
            .collect()
    };
    let cpus = sys::cpus(&read(format!("{CPU}/online")).unwrap_or_default());
    let before: Vec<_> = cpus.iter().map(|&n| states(n)).collect();
    if before.iter().all(|s| s.len() < 2) {
        // Every ARM core can at least pause until the next interrupt.
        let msg = "The cores only pause when idle. No deeper idle state is offered";
        if device::has("deepidle") == Some(true) {
            fail!("{msg}, but this chip has some");
        }
        warn!("{msg}");
    }
    c.step("Resting for three seconds");
    let t = Instant::now();
    sys::sleep_ms(3000);
    let us = t.elapsed().as_micros() as f64;
    let (mut never, mut off, mut deep) = (Vec::new(), Vec::new(), Vec::new());
    for (i, &cpu) in cpus.iter().enumerate() {
        let now = states(cpu);
        let share = |s: usize| (now[s].2 - before[i][s].2) as f64 / us * 100.0;
        c.read(format!("Core {cpu}"), (0..now.len()).map(|s| format!("{} {:.0}%", now[s].0, share(s))).collect::<Vec<_>>().join(", "));
        let last = now.len() - 1;
        deep.push(share(last));
        if num(format!("{CPU}/cpu{cpu}/cpuidle/state{last}/disable")).unwrap_or(0) != 0 {
            off.push(cpu.to_string());
        } else if now[last].1 == before[i][last].1 {
            never.push(cpu.to_string());
        }
    }
    if !off.is_empty() {
        warn!("The deepest state is switched off for core {}", off.join(", "));
    }
    if !never.is_empty() {
        warn!("Core {} did not reach the deepest state", never.join(", "));
    }
    Ok(format!("Every core used its deepest state, {:.0}% of the time on average", sys::mean(&deep)))
}

fn counters(c: &Ctx) -> R {
    const N: u64 = 10_000_000;
    let mut worst = 0;
    // One core of each kind: they can have counting units of their own.
    for cpu in policies().into_iter().map(|p| p.1).chain(policies().is_empty().then_some(0)) {
        sys::pin(cpu);
        let Some(p) = Pmu::open(cpu) else { fail!("The counters of core {cpu} do not answer: {}", std::io::Error::last_os_error()) };
        let a = p.read();
        #[cfg(target_arch = "aarch64")]
        unsafe { std::arch::asm!("2: subs {0}, {0}, #1", "b.ne 2b", inout(reg) N => _) };
        #[cfg(target_arch = "x86_64")]
        unsafe { std::arch::asm!("2: dec {0}", "jnz 2b", inout(reg) N => _) };
        let b = p.read();
        let (cycles, instructions) = (b.0 - a.0, b.1 - a.1);
        c.read(format!("Core {cpu}"), format!("{instructions} instructions in {cycles} cycles, {} ran", 2 * N));
        if instructions.abs_diff(2 * N) > N / 50 || cycles == 0 {
            fail!("Core {cpu} counted {instructions} instructions where {} ran", 2 * N);
        }
        worst = worst.max(instructions.abs_diff(2 * N));
    }
    Ok(format!("Counted {} million instructions on each kind of core, off by {worst} at most", 2 * N / 1_000_000))
}

fn memory(c: &Ctx) -> R {
    let info = read("/proc/meminfo").unwrap_or_default();
    let mb = |k: &str| info.lines().find(|l| l.starts_with(k)).and_then(|l| l.split_whitespace().nth(1)?.parse::<usize>().ok()).unwrap_or(0) / 1024;
    c.read("Installed", format!("{} MB usable", mb("MemTotal")));
    c.read("Free", format!("{} MB", mb("MemAvailable")));
    // A quarter of what is free, so that no app gets killed for this.
    let size = (mb("MemAvailable") / 4).clamp(16, 512);
    let n = size * (1 << 20) / 8;
    let mut v = vec![0u64; n];
    let mut errors = 0usize;
    let (mut wrote, mut checked) = (0f64, 0f64);
    for (pass, seed) in [0x5555_5555_5555_5555u64, 0xaaaa_aaaa_aaaa_aaaa, 0x0123_4567_89ab_cdef].into_iter().enumerate() {
        c.step(format!("Pattern {} of 3 on {size} MB", pass + 1));
        let t = Instant::now();
        for (i, w) in v.iter_mut().enumerate() {
            *w = seed ^ i as u64;
        }
        std::hint::black_box(&mut v);
        wrote = wrote.max(size as f64 / 1024.0 / t.elapsed().as_secs_f64());
        let t = Instant::now();
        errors += v.iter().enumerate().map(|(i, w)| usize::from(*w != seed ^ i as u64)).sum::<usize>();
        checked = checked.max(size as f64 / 1024.0 / t.elapsed().as_secs_f64());
        sys::checkpoint();
    }
    c.read("Write", format!("{wrote:.1} GB/s"));
    c.read("Read and compare", format!("{checked:.1} GB/s"));
    if errors > 0 {
        fail!("{errors} wrong words in {size} MB");
    }
    Ok(format!("{size} MB checked three times without an error, {checked:.1} GB/s"))
}

/// Every thermal zone: name and temperature in °C.
pub fn zones() -> Vec<(String, Option<f64>)> {
    sys::list("/sys/class/thermal", "thermal_zone")
        .iter()
        .map(|z| (read(z.join("type")).unwrap_or_default(), num(z.join("temp")).map(|t| t as f64 / 1000.0)))
        .collect()
}

fn heat(c: &Ctx) -> R {
    let before = zones();
    if before.is_empty() {
        fail!("No temperature sensors");
    }
    let mut bad = Vec::new();
    for (name, t) in &before {
        c.read(name.trim_end_matches("-thermal"), t.map_or("no answer".into(), |t| format!("{t:.1} °C")));
        if !t.is_some_and(|t| (-10.0..=105.0).contains(&t) && t != 0.0) {
            bad.push(name.clone());
        }
    }
    let hottest = |z: &[(String, Option<f64>)]| z.iter().filter(|(n, _)| n.contains("cpu")).filter_map(|x| x.1).fold(f64::MIN, f64::max);
    // How far each processor sensor moves by itself, up under load or down after it. An earlier test
    // may have left the chip hot, and the core that works need not be the hottest one.
    let mut span: Vec<(f64, f64)> = Vec::new();
    if let Some((_, cpu)) = policies().last() {
        c.step(format!("Loading core {cpu} for four seconds, then resting for three"));
        sys::pin(*cpu);
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(7) {
            if t.elapsed() < Duration::from_secs(4) {
                work();
            } else {
                sys::sleep_ms(200);
            }
            let now = zones();
            c.plot("Hottest core °C", hottest(&now));
            let cores = now.iter().filter(|x| x.0.contains("cpu")).filter_map(|x| x.1);
            if span.is_empty() {
                span = cores.map(|t| (t, t)).collect();
            } else {
                span.iter_mut().zip(cores).for_each(|(s, t)| *s = (s.0.min(t), s.1.max(t)));
            }
        }
    }
    let swing = span.iter().map(|s| s.1 - s.0).fold(f64::NEG_INFINITY, f64::max);
    if !bad.is_empty() {
        warn!("{} of {} sensors give no plausible value: {}", bad.len(), before.len(), bad.join(", "));
    }
    if swing.is_finite() && swing < 0.5 {
        warn!("{} sensors answer, but the processor sensors did not react to load", before.len());
    }
    let max = before.iter().filter_map(|x| x.1).fold(f64::MIN, f64::max);
    Ok(format!("{} sensors, warmest {max:.0} °C{}", before.len(), if swing.is_finite() { format!(", processor moves by {swing:.0} °C with the load") } else { String::new() }))
}

/// (name, state) of every helper processor.
pub fn remotes() -> Vec<(String, String)> {
    sys::list("/sys/class/remoteproc", "remoteproc").iter().map(|r| (read(r.join("name")).unwrap_or_default(), read(r.join("state")).unwrap_or_default())).collect()
}

fn processors(c: &Ctx) -> R {
    let list = remotes();
    if list.is_empty() {
        return Err(c.absent("No driver starts the helper processors"));
    }
    let mut crashes = Vec::new();
    if let Some(mut k) = sys::Kmsg::from_boot() {
        crashes.extend(k.drain().into_iter().map(|m| m.1).filter(|m| m.contains("remoteproc") && m.contains("crash") || m.contains("fatal error received")));
    }
    for (name, state) in &list {
        c.read(name.to_uppercase(), state.as_str());
    }
    for m in &crashes {
        c.read("Crash", m.as_str());
    }
    let down: Vec<_> = list.iter().filter(|x| x.1 != "running" && x.1 != "attached").map(|x| x.0.to_uppercase()).collect();
    if !down.is_empty() {
        fail!("{} is not running", down.join(", "));
    }
    let names = list.iter().map(|x| x.0.to_uppercase()).collect::<Vec<_>>().join(", ");
    if !crashes.is_empty() {
        warn!("{names} are running, after {} crash messages", crashes.len());
    }
    Ok(format!("{names} are running"))
}

fn dsp(c: &Ctx) -> R {
    let nodes: Vec<_> = sys::list("/dev", "fastrpc-").iter().map(|p| sys::name(p)).collect();
    c.read("Device files", if nodes.is_empty() { "none".into() } else { nodes.join(", ") });
    let state = remotes().into_iter().find(|r| r.0.starts_with("cdsp")).map(|r| r.1);
    c.read("CDSP", state.clone().unwrap_or("not found".into()));
    if !nodes.iter().any(|n| n.starts_with("fastrpc-cdsp")) {
        return Err(c.absent("Programs cannot reach the compute DSP"));
    }
    if state.as_deref() != Some("running") {
        fail!("The compute DSP is not running");
    }
    warn!("Running and reachable. Nothing was calculated on it")
}

fn npu(c: &Ctx) -> R {
    let accel: Vec<_> = sys::list("/sys/class/accel", "").into_iter().filter_map(|p| sys::driver(&p.join("device"))).collect();
    let bound = sys::list("/sys/bus/platform/devices", "").into_iter().filter(|p| read(p.join("of_node/compatible")).is_some_and(|c| c.split('\0').any(|x| device::is_block(x, "npu")))).find_map(|p| sys::driver(&p));
    c.read("Driver", bound.clone().unwrap_or("none".into()));
    c.read("Device for programs", if accel.is_empty() { "none".into() } else { accel.join(", ") });
    match (accel.first(), bound) {
        (Some(d), _) => warn!("Reachable through {d}. No model was run"),
        (None, Some(d)) => fail!("The {d} driver is loaded, but programs cannot use it yet"),
        (None, None) => Err(c.absent("No driver for a neural processor")),
    }
}

fn random(c: &Ctx) -> R {
    let who = read("/sys/class/misc/hw_random/rng_current").unwrap_or("none".into());
    c.read("Generator", who.as_str());
    if who == "none" {
        fail!("No hardware generator");
    }
    let mut buf = vec![0u8; 1 << 16];
    let t = Instant::now();
    std::fs::File::open("/dev/hwrng").and_then(|mut f| std::io::Read::read_exact(&mut f, &mut buf)).map_err(|e| format!("{who} gives no data: {e}"))?;
    let kbs = 64.0 / t.elapsed().as_secs_f64();
    let ones = buf.iter().map(|b| b.count_ones()).sum::<u32>() as f64 / (buf.len() * 8) as f64 * 100.0;
    let mut blocks: Vec<&[u8]> = buf.chunks(16).collect();
    blocks.sort();
    let repeats = blocks.windows(2).filter(|w| w[0] == w[1]).count();
    c.read("Bits that are one", format!("{ones:.2}%"));
    c.read("Repeated blocks", repeats.to_string());
    c.read("Speed", format!("{kbs:.0} KB/s"));
    // 524288 fair bits stay within 0.5% practically always (7 sigma).
    if (ones - 50.0).abs() > 0.5 || repeats > 0 {
        fail!("The numbers are not random: {ones:.2}% ones, {repeats} repeats");
    }
    Ok(format!("{who} gives evenly spread numbers at {kbs:.0} KB/s"))
}

fn modes(c: &Ctx) -> R {
    use sys::Bus::System;
    const WHO: (&str, &str, &str) = ("org.freedesktop.UPower.PowerProfiles", "/org/freedesktop/UPower/PowerProfiles", "org.freedesktop.UPower.PowerProfiles");
    let get = |p: &str| sys::prop(System, WHO.0, WHO.1, WHO.2, p);
    let set = |v: &str| sys::set_prop(System, WHO.0, WHO.1, WHO.2, &["ActiveProfile", "s", v]);
    let Ok(old) = get("ActiveProfile") else { skip!("No power profile service is installed") };
    let old = old.as_str().unwrap_or("balanced").to_string();
    let list = get("Profiles")?;
    let names: Vec<(String, String)> = list.as_array().into_iter().flatten().map(|p| {
        let s = |k: &str| p[k]["data"].as_str().unwrap_or("").to_string();
        (s("Profile"), [s("CpuDriver"), s("PlatformDriver"), s("Driver")].into_iter().find(|d| !d.is_empty()).unwrap_or_default())
    }).collect();
    let _back = sys::Guard(|| { let _ = set(&old); });
    let limits = || policies().iter().map(|(p, _)| format!("{} {} MHz", read(p.join("scaling_governor")).unwrap_or_default(), num(p.join("scaling_max_freq")).unwrap_or(0) / 1000)).collect::<Vec<_>>().join(", ");
    let mut seen = Vec::new();
    for (name, driver) in &names {
        c.step(format!("Profile {name}"));
        set(name).map_err(|e| format!("Could not switch to {name}: {e}"))?;
        sys::sleep_ms(400);
        if get("ActiveProfile")?.as_str() != Some(name) {
            fail!("The system did not switch to {name}");
        }
        let l = limits();
        c.read(format!("{name} · {driver}"), l.as_str());
        seen.push(l);
    }
    let list = names.iter().map(|n| n.0.as_str()).collect::<Vec<_>>().join(", ");
    if names.iter().all(|n| n.1 == "placeholder") {
        warn!("{list} can be chosen, but no driver acts on them");
    }
    Ok(format!("Switched through {list}"))
}

/// Speeds of memory and internal connections that the kernel shows. All only ever rise with more speed.
fn speeds() -> Vec<(String, f64, &'static str)> {
    let mut v = Vec::new();
    if let Some(d) = sys::list("/sys/class/devfreq", "").into_iter().find(|p| sys::name(p) == "cci") {
        v.push(("Core connection".into(), num(d.join("cur_freq")).unwrap_or(0) as f64 / 1e6, "MHz"));
    }
    // MediaTek: "dram_rate 1600 top 1600 ..."
    if let Some(r) = read("/sys/kernel/debug/mt6797-vcorefs") {
        let rate = r.split_whitespace().skip_while(|w| *w != "dram_rate").nth(1).and_then(|x| x.parse().ok());
        v.extend(rate.map(|r| ("Memory".to_string(), r, "MT/s")));
    }
    // Qualcomm: what is asked of each connection. Name, average and peak in KB/s.
    for l in read("/sys/kernel/debug/interconnect/interconnect_summary").unwrap_or_default().lines().filter(|l| !l.starts_with(' ')) {
        let f: Vec<&str> = l.split_whitespace().collect();
        let label = match f.first() {
            Some(n) if n.starts_with("ebi") => "Memory, asked for",
            Some(n) if n.starts_with("llcc") || n.ends_with("llcc") => "System cache, asked for",
            Some(n) if n.contains("osm_l3") || n.contains("osm-l3") => "Core cache, asked for",
            _ => continue,
        };
        if let Some(peak) = f.last().and_then(|x| x.parse::<f64>().ok()) {
            v.push((label.into(), peak / 1e6, "GB/s"));
        }
    }
    v
}

fn bus(c: &Ctx) -> R {
    // Highest value of each speed over a while.
    let watch = |secs: f64, top: bool| {
        let (t, mut best) = (Instant::now(), Vec::<(String, f64, &str)>::new());
        while t.elapsed().as_secs_f64() < secs {
            for s in speeds() {
                match best.iter_mut().find(|b| b.0 == s.0) {
                    Some(b) => b.1 = if top { b.1.max(s.1) } else { b.1.min(s.1) },
                    None => best.push(s),
                }
            }
            sys::sleep_ms(50);
        }
        best
    };
    if speeds().is_empty() {
        skip!("The kernel does not show these speeds");
    }
    c.step("At rest");
    let rest = watch(2.0, false);
    c.step("Copying memory on two cores");
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let _stop = sys::Guard(|| stop.store(true, std::sync::atomic::Ordering::Relaxed));
    let work: Vec<_> = policies().iter().rev().take(2).map(|x| x.1).map(|cpu| {
        let stop = stop.clone();
        std::thread::spawn(move || {
            sys::pin(cpu);
            // Far bigger than every cache.
            let (from, mut to) = (vec![1u8; 48 << 20], vec![0u8; 48 << 20]);
            let (t, mut n) = (Instant::now(), 0usize);
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                to.copy_from_slice(&from);
                std::hint::black_box(&mut to);
                n += 1;
            }
            n as f64 * 48.0 / 1024.0 / t.elapsed().as_secs_f64()
        })
    }).collect();
    let load = watch(2.5, true);
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let copied: f64 = work.into_iter().map(|w| w.join().unwrap_or(0.0)).sum();
    c.read("Copied", format!("{copied:.1} GB/s on two cores"));
    let mut risen = Vec::new();
    for (name, top, unit) in &load {
        let low = rest.iter().find(|r| r.0 == *name).map_or(0.0, |r| r.1);
        c.read(name.as_str(), format!("{low:.0} → {top:.0} {unit}").replace("0 → 0", "always 0"));
        if *top > low * 1.02 {
            risen.push(name.trim_end_matches(", asked for").to_lowercase());
        }
    }
    // The kernel asks for i32::MAX KB/s everywhere until each device that uses the connections has a working driver.
    if rest.iter().any(|r| r.2 == "GB/s" && r.1 > 2147.0) {
        let log = sys::Kmsg::from_boot().map(|mut k| k.drain()).unwrap_or_default();
        let mut late: Vec<&str> = log.iter().filter(|l| l.1.contains("interconnect")).filter_map(|l| l.1.split("sync_state() pending due to ").nth(1)).map(str::trim).collect();
        late.sort();
        late.dedup();
        let late = if late.is_empty() { "a device whose driver has not started".into() } else { late.join(", ") };
        warn!("All connections are held at full speed, which costs battery. The kernel waits for {late}");
    }
    if risen.is_empty() {
        warn!("No speed rose under load. {copied:.1} GB/s were copied");
    }
    Ok(format!("Rises under load: {}. Two cores copy {copied:.1} GB/s", risen.join(", ")))
}

/// (path, names, switched on) of every node of the device tree.
fn nodes() -> Vec<(PathBuf, Vec<String>, bool)> {
    fn walk(dir: PathBuf, on: bool, v: &mut Vec<(PathBuf, Vec<String>, bool)>) {
        let on = on && read(dir.join("status")).is_none_or(|s| s == "okay" || s == "ok");
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())) {
            walk(e.path(), on, v);
        }
        if let Some(c) = read(dir.join("compatible")) {
            v.push((dir, c.split('\0').map(String::from).collect(), on));
        }
    }
    let mut v = Vec::new();
    walk("/sys/firmware/devicetree/base".into(), true, &mut v);
    v
}

fn blocks(c: &Ctx) -> R {
    let Some(chip) = device::chip() else { skip!("There is no list of functions for this chip") };
    let (nodes, taken) = (nodes(), super::system::taken());
    let (mut good, mut bad, mut unused) = (0, Vec::new(), 0);
    for b in chip.blocks.iter().flat_map(|l| l.iter()) {
        let mine: Vec<_> = nodes.iter().filter(|n| n.1.iter().any(|x| device::is_block(x, b.of))).collect();
        let driver = mine.iter().find_map(|n| taken.get(&n.0));
        let state = match driver {
            Some(d) => d.clone(),
            None if mine.is_empty() => "not described for Linux".into(),
            None if mine.iter().any(|n| n.2) => "no driver".into(),
            None => "switched off".into(),
        };
        let needed = b.part.is_empty() || device::has(b.part) != Some(false);
        let test = crate::find(b.test).map_or("no test uses it".into(), |t| format!("used by “{}”", t.title));
        c.read(b.name, match (driver, needed) {
            (Some(_), _) => format!("{state}, {test}"),
            (None, true) => state.clone(),
            (None, false) => format!("{state}. This phone does not need it"),
        });
        match (driver, needed) {
            (Some(_), _) => good += 1,
            (None, true) => bad.push(format!("{} ({state})", b.name.to_lowercase())),
            (None, false) => unused += 1,
        }
    }
    if unused > 0 {
        c.read("Not needed on this phone", unused.to_string());
    }
    if bad.is_empty() {
        return Ok(format!("All {good} functions of the {} have a driver", chip.name));
    }
    warn!("{good} functions of the {} have a driver, {} do not: {}", chip.name, bad.len(), bad.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn work_has_one_answer() {
        assert_eq!(work(), work());
    }
}

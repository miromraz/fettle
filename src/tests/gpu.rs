use crate::gpu::Gpu;
use crate::sys::{self, num, read};
use crate::{Ctx, R, Test, device, fail, skip, warn};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const LOGS: &[&str] = &["adreno", "a6xx", "a5xx", "msm_gpu", "gpu fault", "hangcheck", "gmu", "panfrost", "mali", "powervr", "drm:"];

pub const TESTS: &[Test] = &[
    Test::new("gpu.draw", "Drawing", 3, draw, "Draws a full screen of calculated colours and compares every pixel with the right value.").logs(LOGS),
    Test::new("gpu.compute", "Calculating", 3, compute, "Runs a million calculations in a compute shader and compares each result with the processor's.").logs(LOGS),
    Test::new("gpu.speed", "Speed under load", 9, speed, "Keeps the graphics chip busy for six seconds. Passes if it reaches its top clock, falls back afterwards and makes no error.").logs(LOGS),
    Test::new("gpu.steps", "Every speed step", 15, steps, "Holds the graphics chip at each of its clocks and measures how fast it draws. Passes if a higher clock is always faster.").root().logs(LOGS),
    Test::new("gpu.vulkan", "Vulkan", 4, vulkan, "Checks that Vulkan programs find the graphics chip and not a software replacement.").part("vulkan"),
];

fn open(c: &Ctx) -> Result<Gpu, crate::Stop> {
    let g = Gpu::open()?;
    c.read("Chip", g.renderer.as_str());
    c.read("Driver", g.version.as_str());
    if g.software() {
        fail!("No graphics driver: the processor draws everything ({})", g.renderer);
    }
    Ok(g)
}

fn draw(c: &Ctx) -> R {
    let g = open(c)?;
    let total = (crate::gpu::W * crate::gpu::H) as usize;
    for i in 0..5 {
        c.step(format!("Screen {} of 5", i + 1));
        let wrong = g.render_errors()?;
        if wrong > 0 {
            fail!("{wrong} of {total} pixels are wrong");
        }
    }
    Ok(format!("{} drew 5 screens without a wrong pixel", g.renderer))
}

fn compute(c: &Ctx) -> R {
    let g = open(c)?;
    let mut best = 0f64;
    for i in 0..10 {
        c.step(format!("Run {} of 10", i + 1));
        let (wrong, rate) = g.compute_errors()?;
        if wrong > 0 {
            fail!("{wrong} of 1048576 results are wrong");
        }
        best = best.max(rate);
    }
    c.read("Speed", format!("{:.1} billion hash rounds per second", best / 1e3));
    Ok(format!("10 million results are right, {:.1} billion rounds per second", best / 1e3))
}

fn devfreq() -> Option<PathBuf> {
    sys::list("/sys/class/devfreq", "").into_iter().find(|p| sys::name(p).contains("gpu") || sys::name(p).contains("mali"))
}

fn clocks(d: &Path) -> Vec<i64> {
    let mut v: Vec<i64> = read(d.join("available_frequencies")).unwrap_or_default().split_whitespace().filter_map(|f| f.parse().ok()).collect();
    v.sort();
    v
}

fn warmth() -> Option<f64> {
    super::soc::zones().into_iter().filter(|z| z.0.contains("gpu")).filter_map(|z| z.1).reduce(f64::max)
}

fn speed(c: &Ctx) -> R {
    let g = open(c)?;
    let dev = devfreq();
    let clock = || dev.as_ref().and_then(|d| num(d.join("cur_freq"))).map(|f| f as f64 / 1e6);
    let mut frame = g.load()?;
    let start = warmth();
    let (t, mut frames, mut top) = (Instant::now(), Vec::new(), 0f64);
    c.step("Drawing for six seconds");
    let mut shown = Instant::now();
    while t.elapsed() < Duration::from_secs(6) {
        frames.push(frame()?);
        if shown.elapsed() > Duration::from_millis(150) {
            shown = Instant::now();
            if let Some(f) = clock() {
                top = top.max(f);
                c.plot("GPU MHz", f);
            }
        }
        sys::checkpoint();
    }
    // The second half: the clock has settled by then.
    let half = &frames[frames.len() / 2..];
    let fps = 1.0 / sys::mean(half);
    c.read("Heavy full screens", format!("{fps:.0} per second"));
    if let (Some(a), Some(b)) = (start, warmth()) {
        c.read("Temperature", format!("{a:.0} → {b:.0} °C"));
    }
    let Some(d) = dev.as_ref() else { warn!("Draws {fps:.0} heavy screens per second. The clock cannot be read: no devfreq driver") };
    let list = clocks(d);
    let (Some(&low), Some(&max)) = (list.first(), list.last()) else { warn!("Draws {fps:.0} heavy screens per second. The driver lists no clocks") };
    let max = max as f64 / 1e6;
    c.step("Waiting for it to rest");
    // Some drivers go on naming the last clock after they switched the chip off.
    let off = || read(d.join("device/power/runtime_status")).as_deref() == Some("suspended");
    let rest = sys::wait(4.0, || if off() { Some("switched itself off") } else { clock().filter(|f| *f <= low as f64 / 1e6 * 1.05).map(|_| "slowed down") });
    c.read("Top clock", format!("{top:.0} of {max:.0} MHz"));
    c.read("Afterwards", rest.map_or(format!("still at {:.0} MHz", clock().unwrap_or(0.0)), String::from));
    if top < max * 0.99 {
        warn!("Reached {top:.0} of {max:.0} MHz under full load");
    }
    let rated = device::chip().map_or(0.0, |s| s.gpu as f64);
    if max < rated * 0.99 {
        warn!("The driver stops at {max:.0} MHz, the chip is made for {rated:.0}");
    }
    let Some(rest) = rest else { warn!("Reached {max:.0} MHz but did not slow down afterwards") };
    Ok(format!("Reached {max:.0} MHz, {fps:.0} heavy screens per second, then {rest}"))
}

fn steps(c: &Ctx) -> R {
    let Some(d) = devfreq() else { fail!("The graphics clock cannot be controlled: no devfreq driver") };
    if !sys::cool("devfreq") {
        skip!("Too hot: heat protection limits the clock. Try again when the phone is cool");
    }
    let g = open(c)?;
    let list = clocks(&d);
    let (Some(low), Some(high)) = (list.first(), list.last()) else { skip!("The driver lists no clocks") };
    let set = |f: &str, v: &str| std::fs::write(d.join(f), v);
    let old = (read(d.join("min_freq")).unwrap_or_default(), read(d.join("max_freq")).unwrap_or_default());
    let _back = sys::Guard(|| {
        let _ = (set("min_freq", &low.to_string()), set("max_freq", &high.to_string()), set("max_freq", &old.1), set("min_freq", &old.0));
    });
    let mut frame = g.load()?;
    let mut rates: Vec<(f64, f64)> = Vec::new();
    for f in &list {
        let mhz = *f as f64 / 1e6;
        c.step(format!("{mhz:.0} MHz"));
        if let Err(e) = set("min_freq", &low.to_string()).and_then(|_| set("max_freq", &f.to_string())).and_then(|_| set("min_freq", &f.to_string())) {
            fail!("Could not set {mhz:.0} MHz: {e}");
        }
        let warm = Instant::now();
        while warm.elapsed() < Duration::from_millis(300) {
            frame()?;
        }
        let (t, mut n) = (Instant::now(), 0);
        while t.elapsed() < Duration::from_millis(900) {
            frame()?;
            n += 1;
        }
        let fps = n as f64 / t.elapsed().as_secs_f64();
        c.plot("Screens per second", fps);
        c.read(format!("{mhz:.0} MHz"), format!("{fps:.1} screens per second"));
        rates.push((mhz, fps));
    }
    let bad: Vec<_> = rates.windows(2).filter(|w| w[1].1 < w[0].1 * 1.02).map(|w| format!("{:.0} MHz", w[1].0)).collect();
    if !bad.is_empty() {
        warn!("{} brings no gain over the step below", bad.join(", "));
    }
    let (a, b) = (rates[0], rates[rates.len() - 1]);
    Ok(format!("All {} clocks work: {:.1}× the clock gives {:.1}× the speed", rates.len(), b.0 / a.0, b.1 / a.1))
}

fn vulkan(c: &Ctx) -> R {
    // The library itself: the tool `vulkaninfo` is missing on most phones.
    type Ptr = *mut libc::c_void;
    let mut gpus = Vec::new();
    unsafe {
        let h = libc::dlopen(c"libvulkan.so.1".as_ptr(), libc::RTLD_NOW);
        if h.is_null() {
            skip!("Vulkan is not installed (package libvulkan1)");
        }
        let create: unsafe extern "C" fn(*const u64, Ptr, *mut Ptr) -> i32 = std::mem::transmute(libc::dlsym(h, c"vkCreateInstance".as_ptr()));
        let list: unsafe extern "C" fn(Ptr, *mut u32, *mut Ptr) -> i32 = std::mem::transmute(libc::dlsym(h, c"vkEnumeratePhysicalDevices".as_ptr()));
        let about: unsafe extern "C" fn(Ptr, *mut u32) = std::mem::transmute(libc::dlsym(h, c"vkGetPhysicalDeviceProperties".as_ptr()));
        // VkInstanceCreateInfo: its type number, everything else empty.
        let mut instance: Ptr = std::ptr::null_mut();
        let r = create([1u64, 0, 0, 0, 0, 0, 0, 0].as_ptr(), std::ptr::null_mut(), &mut instance);
        if r != 0 {
            fail!("Vulkan does not start (error {r})");
        }
        let (mut n, mut all) = (8u32, [std::ptr::null_mut(); 8]);
        list(instance, &mut n, all.as_mut_ptr());
        for d in &all[..n as usize] {
            // VkPhysicalDeviceProperties: version, driver, maker, device, type, then a name of 256 bytes.
            let mut p = [0u32; 256];
            about(*d, p.as_mut_ptr());
            let name = std::ffi::CStr::from_ptr(p[5..].as_ptr().cast()).to_string_lossy().into_owned();
            let version = format!("{}.{}", p[0] >> 22 & 0x7f, p[0] >> 12 & 0x3ff);
            c.read(name.as_str(), format!("Vulkan {version}{}", if p[4] == 4 { ", on the processor" } else { "" }));
            gpus.push((name, version, p[4] != 4));
        }
    }
    match gpus.iter().find(|g| g.2) {
        Some((name, version, _)) => Ok(format!("{name} offers Vulkan {version}")),
        None if gpus.is_empty() => Err(c.absent("No graphics chip offers Vulkan")),
        None => fail!("Only the software renderer is available"),
    }
}

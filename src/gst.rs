//! Runs GStreamer pipelines: `checkup pipe <line>`. The library is opened at run time, because
//! many phones have it and its plugins, but not the `gst-launch-1.0` tool.
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::ptr::null_mut;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

type Ptr = *mut c_void;

#[repr(C)]
struct GError {
    domain: u32,
    code: c_int,
    message: *const c_char,
}

struct Gst {
    parse: unsafe extern "C" fn(*const c_char, *mut *mut GError) -> Ptr,
    bus: unsafe extern "C" fn(Ptr) -> Ptr,
    state: unsafe extern "C" fn(Ptr, c_int) -> c_int,
    /// Nanoseconds to wait, kinds of message to return.
    pop: unsafe extern "C" fn(Ptr, u64, c_int) -> Ptr,
    error: unsafe extern "C" fn(Ptr, *mut *mut GError, *mut *mut c_char),
    find: unsafe extern "C" fn(*const c_char) -> Ptr,
    make: unsafe extern "C" fn(*const c_char, *const c_char) -> Ptr,
    get: unsafe extern "C" fn(Ptr, *const c_char, ...),
    child: unsafe extern "C" fn(Ptr, *const c_char) -> Ptr,
    pad: unsafe extern "C" fn(Ptr, *const c_char) -> Ptr,
    probe: unsafe extern "C" fn(Ptr, c_int, extern "C" fn(Ptr, Ptr, Ptr) -> c_int, Ptr, Ptr) -> libc::c_ulong,
}

const NULL: c_int = 1;
const PLAYING: c_int = 4;
const EOS: c_int = 1;
const ERROR: c_int = 2;

#[allow(clippy::missing_transmute_annotations)] // the fields of `Gst` give the types
fn lib() -> Result<&'static Gst, String> {
    static LIB: OnceLock<Option<Gst>> = OnceLock::new();
    LIB.get_or_init(|| unsafe {
        let h = libc::dlopen(c"libgstreamer-1.0.so.0".as_ptr(), libc::RTLD_NOW);
        if h.is_null() {
            return None;
        }
        // Also finds what the library itself links, such as GObject.
        macro_rules! get {
            ($name:literal) => {{
                let p = libc::dlsym(h, $name.as_ptr());
                if p.is_null() {
                    return None;
                }
                std::mem::transmute(p)
            }};
        }
        let init: unsafe extern "C" fn(*mut c_int, *mut Ptr) = get!(c"gst_init");
        init(null_mut(), null_mut());
        Some(Gst {
            parse: get!(c"gst_parse_launch"),
            bus: get!(c"gst_element_get_bus"),
            state: get!(c"gst_element_set_state"),
            pop: get!(c"gst_bus_timed_pop_filtered"),
            error: get!(c"gst_message_parse_error"),
            find: get!(c"gst_element_factory_find"),
            make: get!(c"gst_element_factory_make"),
            get: get!(c"g_object_get"),
            child: get!(c"gst_bin_get_by_name"),
            pad: get!(c"gst_element_get_static_pad"),
            probe: get!(c"gst_pad_add_probe"),
        })
    })
    .as_ref()
    .ok_or_else(|| "GStreamer is not installed".into())
}

fn text(p: *const c_char) -> String {
    if p.is_null() { String::new() } else { unsafe { CStr::from_ptr(p) }.to_string_lossy().trim().to_string() }
}

/// Whether GStreamer offers this element. For video engines it asks the driver.
pub fn has(element: &str) -> Result<bool, String> {
    let name = CString::new(element).unwrap();
    Ok(unsafe { !(lib()?.find)(name.as_ptr()).is_null() })
}

/// The device file behind an element, for example `/dev/video3`.
pub fn device(element: &str) -> Option<String> {
    let (g, name) = (lib().ok()?, CString::new(element).unwrap());
    let mut dev: *mut c_char = null_mut();
    unsafe {
        let e = (g.make)(name.as_ptr(), std::ptr::null());
        if e.is_null() {
            return None;
        }
        (g.get)(e, c"device".as_ptr(), &mut dev as *mut *mut c_char, std::ptr::null::<c_char>());
    }
    Some(text(dev)).filter(|d| !d.is_empty())
}

/// Pictures that passed the element named `count`, and when the first and the last did.
static SEEN: [AtomicI64; 3] = [const { AtomicI64::new(0) }; 3];

extern "C" fn count(_: Ptr, _: Ptr, _: Ptr) -> c_int {
    let now = crate::sys::clock_ms(libc::CLOCK_MONOTONIC);
    if SEEN[0].fetch_add(1, Ordering::Relaxed) == 0 {
        SEEN[1].store(now, Ordering::Relaxed);
    }
    SEEN[2].store(now, Ordering::Relaxed);
    1 // let it pass
}

/// Run a pipeline until it ends, fails or this process gets SIGINT.
/// With an element named `count` it writes "COUNT <pictures> <milliseconds>" to stderr at the end.
pub fn run(line: &str) -> Result<(), String> {
    static STOP: AtomicBool = AtomicBool::new(false);
    extern "C" fn stop(_: c_int) {
        STOP.store(true, Ordering::Relaxed);
    }
    for s in [libc::SIGINT, libc::SIGTERM] {
        unsafe { libc::signal(s, stop as *const () as libc::sighandler_t) };
    }
    let (g, line) = (lib()?, CString::new(line).map_err(|e| e.to_string())?);
    unsafe {
        let mut e: *mut GError = null_mut();
        let p = (g.parse)(line.as_ptr(), &mut e);
        if let Some(e) = e.as_ref() {
            return Err(text(e.message));
        }
        let counter = (g.child)(p, c"count".as_ptr());
        if !counter.is_null() {
            const BUFFER: c_int = 1 << 4;
            (g.probe)((g.pad)(counter, c"src".as_ptr()), BUFFER, count, null_mut(), null_mut());
        }
        let bus = (g.bus)(p);
        // A failed start puts its reason on the bus.
        let started = (g.state)(p, PLAYING) != 0;
        let mut result = Ok(());
        while !STOP.load(Ordering::Relaxed) {
            let m = (g.pop)(bus, 50_000_000, EOS | ERROR);
            if m.is_null() {
                if !started {
                    result = Err("The pipeline does not start".into());
                    break;
                }
                continue;
            }
            // GstMessage: 64 bytes of GstMiniObject, then the kind. Part of the stable 1.x interface.
            if *m.byte_add(64).cast::<c_int>() == ERROR {
                let (mut e, mut detail): (*mut GError, *mut c_char) = (null_mut(), null_mut());
                (g.error)(m, &mut e, &mut detail);
                // First the place in the source, then, on its own line, the reason.
                let detail = text(detail);
                let why = detail.lines().skip(1).map(str::trim).find(|l| !l.is_empty());
                result = Err(text((*e).message) + &why.map(|w| format!(" ({w})")).unwrap_or_default());
            }
            break;
        }
        let seen = SEEN.each_ref().map(|s| s.load(Ordering::Relaxed));
        if seen[0] > 1 {
            eprintln!("COUNT {} {}", seen[0], seen[2] - seen[1]);
        }
        (g.state)(p, NULL);
        result
    }
}

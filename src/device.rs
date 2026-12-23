//! What each phone model is made of, and who is logged in on it.
use crate::sys;
use std::sync::LazyLock;

pub struct Camera {
    /// Part name: `back`, `front`, `wide`, `depth`, `macro`.
    pub part: &'static str,
    /// Text that identifies it in the libcamera name.
    pub find: &'static str,
    pub sensor: &'static str,
    pub size: (u32, u32),
    /// Clockwise turn that makes the picture upright when the phone is held upright.
    pub turn: u32,
}

pub struct Phone {
    pub compatible: &'static str,
    pub name: &'static str,
    /// Parts fitted by the maker, whether or not Linux drives them yet. Functions of the chip are in `Soc`.
    pub has: &'static [&'static str],
    pub cameras: &'static [Camera],
    pub refresh: &'static [u32],
    /// Buttons beside the screen: key code, name.
    pub keys: &'static [(u16, &'static str)],
    /// Speaker volume in percent for the sound tests.
    pub volume: u32,
    /// Lens positions in dioptres for the focus test.
    pub focus: &'static [f64],
}

const PHONES: &[Phone] = &[
    Phone {
        compatible: "google,sunfish",
        name: "Google Pixel 4a",
        has: &[
            "back", "front", "torch", "ois", "accel", "gyro", "mag", "light", "prox", "pressure", "nfc", "fingerprint",
            "vibration", "modem", "gnss", "jack", "titan", "typec", "wifi", "bluetooth", "speaker", "mic", "battery",
            "charger", "meters",
        ],
        cameras: &[
            Camera { part: "back", find: "ac4a000/i2c-bus@0/camera@1a", sensor: "imx363", size: (2016, 1512), turn: 90 },
            Camera { part: "front", find: "ac4a000/i2c-bus@1/camera@1a", sensor: "imx355", size: (1920, 1080), turn: 90 },
        ],
        refresh: &[60],
        keys: &[(116, "Power"), (115, "Volume up"), (114, "Volume down")],
        volume: 70,
        focus: &[0.0, 3.0, 6.0, 9.0],
    },
    Phone {
        compatible: "samsung,a52q",
        name: "Samsung Galaxy A52",
        has: &[
            "back", "front", "wide", "depth", "macro", "torch", "ois", "accel", "gyro", "mag", "light", "prox", "grip",
            "lid", "nfc", "fingerprint", "vibration", "modem", "gnss", "jack", "typec", "sd", "wifi", "bluetooth",
            "speaker", "earpiece", "mic", "battery", "charger", "meters",
        ],
        cameras: &[
            Camera { part: "back", find: "ac4a000/i2c-bus@0/camera@2d", sensor: "s5kgw1", size: (1440, 1080), turn: 90 },
            Camera { part: "wide", find: "ac4a000/i2c-bus@1/camera@2d", sensor: "s5k3l6", size: (1920, 1080), turn: 90 },
            Camera { part: "front", find: "ac4b000/i2c-bus@0/camera@1a", sensor: "imx616", size: (1920, 1080), turn: 90 },
            Camera { part: "depth", find: "ac4b000/i2c-bus@0/camera@37", sensor: "gc5035 ", size: (1600, 1200), turn: 90 },
            Camera { part: "macro", find: "ac4b000/i2c-bus@0/camera@3f", sensor: "gc5035_macro", size: (1600, 1200), turn: 90 },
        ],
        refresh: &[60, 90],
        keys: &[(116, "Power"), (115, "Volume up"), (114, "Volume down")],
        // The small speaker is loud, and the lens must stay inside the range its maker calibrated.
        volume: 30,
        focus: &[1.0, 3.0, 5.0],
    },
    Phone {
        compatible: "planet,gemini-pda",
        name: "Planet Computers Gemini PDA",
        has: &[
            "front", "accel", "gyro", "light", "prox", "keyboard", "lid", "lights", "vibration", "modem", "gnss", "fm",
            "jack", "typec", "sd", "videoout", "wifi", "bluetooth", "speaker", "mic", "battery", "charger", "meters",
        ],
        cameras: &[Camera { part: "front", find: "camera@20", sensor: "hi556", size: (1280, 720), turn: 0 }],
        refresh: &[54],
        keys: &[(116, "Power"), (102, "Home")],
        volume: 50,
        focus: &[],
    },
];

/// A group of equal processor cores, slowest group first.
pub struct Cores {
    pub count: usize,
    /// Rated top speed. 0 if it differs from one chip of this type to the next.
    pub mhz: u32,
}

/// One function of a chip.
pub struct Block {
    pub name: &'static str,
    /// End, start or whole of the device tree name, without the maker.
    pub of: &'static str,
    /// The test that uses it. Empty if none does.
    pub test: &'static str,
    /// Part of the phone it is good for. Without that part it may stay switched off.
    pub part: &'static str,
}

const fn b(name: &'static str, of: &'static str, test: &'static str) -> Block {
    Block { name, of, test, part: "" }
}
const fn p(part: &'static str, name: &'static str, of: &'static str, test: &'static str) -> Block {
    Block { name, of, test, part }
}

pub struct Soc {
    pub compatible: &'static str,
    pub name: &'static str,
    pub cores: &'static [Cores],
    /// Rated top clock of the graphics chip in MHz.
    pub gpu: u32,
    /// Functions that tests ask for, whether or not Linux drives them yet.
    pub has: &'static [&'static str],
    /// Video formats it can record. The ones it can play are in `has`.
    pub record: &'static [&'static str],
    pub blocks: &'static [&'static [Block]],
}

const SOCS: &[Soc] = &[
    Soc {
        compatible: "qcom,sm7125",
        name: "Snapdragon 720G",
        cores: &[Cores { count: 6, mhz: 1804 }, Cores { count: 2, mhz: 2323 }],
        gpu: 750,
        has: &["deepidle", "helpers", "dsp", "npu", "icp", "lrme", "vulkan", "h264", "hevc", "vp8", "vp9", "jpeg", "scaler"],
        record: &["h264", "hevc", "vp8"],
        blocks: &[SNAPDRAGON_7],
    },
    Soc {
        compatible: "qcom,sm7150",
        name: "Snapdragon 730G",
        cores: &[Cores { count: 6, mhz: 1804 }, Cores { count: 2, mhz: 2208 }],
        gpu: 700,
        has: &["deepidle", "helpers", "dsp", "npu", "icp", "lrme", "vulkan", "h264", "hevc", "vp8", "vp9", "jpeg", "scaler"],
        record: &["h264", "hevc", "vp8"],
        blocks: &[SNAPDRAGON_7, &[b("Face detection", "fd", "")]],
    },
    Soc {
        compatible: "mediatek,mt6797",
        name: "Helio X20 series",
        // Its firmware offers no idle state below a plain pause, and its graphics have no Vulkan driver.
        cores: &[Cores { count: 4, mhz: 1547 }, Cores { count: 4, mhz: 2002 }, Cores { count: 2, mhz: 0 }],
        gpu: 900,
        has: &["helpers", "h264", "hevc", "vp8", "vp9", "jpeg", "scaler"],
        record: &["h264"],
        blocks: &[HELIO_X20],
    },
];

/// Common to SM7125 and SM7150.
const SNAPDRAGON_7: &[Block] = &[
    b("Processor clocks", "cpufreq-hw", "soc.steps"),
    b("Shared cache clock", "osm-l3", "soc.bus"),
    b("Memory bandwidth monitor", "cpu-bwmon", "soc.bus"),
    b("System cache", "llcc", "soc.bus"),
    b("Temperature sensors", "tsens", "soc.heat"),
    b("Random number generator", "trng", "soc.random"),
    b("Watchdog", "wdt", "system.watchdog"),
    b("Power controller", "rpmh-stats", "sleep.deep"),
    b("Wake-up controller", "pdc", "sleep.once"),
    b("Graphics", "adreno-618.0", "gpu.draw"),
    b("Display", "dpu", "display.refresh"),
    b("Display link", "dsi-ctrl", "display.panel"),
    p("videoout", "DisplayPort", "dp", "display.external"),
    b("Rotator and scaler", "mdss-rotator", "video.scale"),
    b("Video engine", "venus", "video.h264"),
    b("Camera input", "camss", "camera.list"),
    b("Camera control bus", "cci", "camera.list"),
    b("Camera image processor", "icp", "camera.processor"),
    b("Camera motion estimation", "lrme", "camera.motion"),
    b("Photo compression", "jpeg-enc", "video.jpeg"),
    b("Sensor and audio processor", "adsp-pas", "sensors.list"),
    b("Compute processor", "cdsp-pas", "soc.dsp"),
    b("Neural processor", "npu", "soc.npu"),
    b("Sound output", "lpass-rx-macro", "audio.speaker"),
    b("Sound input", "lpass-tx-macro", "audio.mic"),
    p("modem", "Modem", "mpss-pas", "cellular.modem"),
    p("modem", "Mobile data path", "ipa", "cellular.data"),
    b("Wi-Fi", "wcn3990-wifi", "radio.wifi"),
    b("Storage", "ufshc", "storage.disk"),
    b("Storage encryption", "inline-crypto-engine", "security.crypto"),
    p("sd", "Memory card", "sdhci", "storage.card"),
    b("USB", "dwc3", "storage.usb"),
    b("USB 3 link", "qmp-usb3-dp-phy", "storage.usb"),
    b("Encryption engine", "qce", "security.crypto"),
    b("Secure world", "scm", "security.tee"),
    b("I²C buses", "geni-i2c", "input.panel"),
    b("Serial ports", "geni-uart", "radio.bluetooth"),
    b("DMA engine", "gpi-dma", ""),
];

const HELIO_X20: &[Block] = &[
    b("Processor clocks", "mcumixed", "soc.steps"),
    b("Core connection", "cci", "soc.bus"),
    b("Memory speed control", "vcorefs", "soc.bus"),
    b("Temperature sensors", "thermal", "soc.heat"),
    b("Random number generator", "rng", "soc.random"),
    b("Watchdog", "wdt", "system.watchdog"),
    b("Sleep controller", "spm", "sleep.once"),
    b("Graphics", "mali", "gpu.draw"),
    b("Display layers", "disp-ovl", "display.refresh"),
    b("Display link", "dsi", "display.panel"),
    b("Colour and contrast", "disp-color", "display.colours"),
    b("Adaptive contrast", "disp-aal", "display.colours"),
    b("Backlight", "disp-pwm", "display.brightness"),
    p("videoout", "Video output", "dpi", "display.external"),
    b("Scaler", "mdp3-rdma", "video.scale"),
    b("Video player", "vcodec-dec", "video.h264"),
    b("Video recorder", "vcodec-enc", "video.h264"),
    b("Photo compression", "jpgenc", "video.jpeg"),
    b("Photo opening", "jpgdec", "video.jpeg"),
    b("In-between pictures", "mjc", ""),
    b("Camera input", "seninf", "camera.front"),
    b("Camera image processor", "cam", "camera.front"),
    b("Camera picture finishing", "dip", ""),
    b("Sound", "mt6797-audio", "audio.speaker"),
    b("Bluetooth voice", "btcvsd-snd", ""),
    b("Sensor processor", "scp", ""),
    p("modem", "Modem", "md1", "cellular.modem"),
    b("Wireless subsystem", "consys", "radio.bluetooth"),
    b("Wi-Fi", "wlan", "radio.wifi"),
    b("Storage and memory card", "mmc", "storage.disk"),
    b("USB", "mtu3", "storage.usb"),
    b("Second USB port", "usb11", "storage.host"),
    b("I²C buses", "i2c", "input.panel"),
    b("Command engine", "gce", ""),
];

/// True if a device tree name such as `qcom,sc7180-camss` means the block `camss`.
pub fn is_block(compatible: &str, of: &str) -> bool {
    let s = compatible.split_once(',').map_or(compatible, |x| x.1);
    s == of || s.strip_suffix(of).is_some_and(|r| r.ends_with('-')) || s.strip_prefix(of).is_some_and(|r| r.starts_with('-'))
}

fn listed<T>(list: &'static [T], name: fn(&T) -> &'static str) -> Option<&'static T> {
    let c = sys::read("/proc/device-tree/compatible")?;
    list.iter().find(|t| c.split('\0').any(|x| x == name(t)))
}

pub fn phone() -> Option<&'static Phone> {
    static P: LazyLock<Option<&'static Phone>> = LazyLock::new(|| listed(PHONES, |p| p.compatible));
    *P
}

pub fn chip() -> Option<&'static Soc> {
    static S: LazyLock<Option<&'static Soc>> = LazyLock::new(|| listed(SOCS, |s| s.compatible));
    *S
}

/// Whether the maker put this part into the phone or its chip. None if nobody wrote that down.
pub fn has(part: &str) -> Option<bool> {
    if phone().is_some_and(|p| p.has.contains(&part)) || chip().is_some_and(|s| s.has.contains(&part)) {
        return Some(true);
    }
    phone().map(|_| false)
}

/// Name of this machine for people.
pub fn model() -> String {
    phone().map(|p| p.name.to_string()).or_else(|| sys::read("/proc/device-tree/model")).or_else(|| sys::read("/sys/class/dmi/id/product_name")).unwrap_or("Unknown device".into())
}

/// The chip for people, for example `Snapdragon 730G`.
pub fn soc() -> String {
    let c = sys::read("/proc/device-tree/compatible").unwrap_or_default();
    let id = c.split('\0').rfind(|s| !s.is_empty()).map(|s| s.split(',').next_back().unwrap().to_uppercase());
    match (chip(), id) {
        (Some(s), Some(id)) => format!("{} ({id})", s.name),
        (_, Some(id)) => id,
        _ => std::env::consts::ARCH.into(),
    }
}

/// The user with a running graphical session.
pub struct Session {
    pub uid: u32,
    pub gid: u32,
    pub user: String,
    pub home: String,
    pub display: String,
}

impl Session {
    /// Prefix that runs a command as this user, inside the session. Started by the user's own service
    /// manager, like an app, or cameras, brightness and sensors would refuse it.
    pub fn as_user(&self) -> Vec<String> {
        let rt = format!("/run/user/{}", self.uid);
        let mut v: Vec<String> = ["runuser", "-u", &self.user, "--", "env"].map(String::from).to_vec();
        v.extend([format!("DBUS_SESSION_BUS_ADDRESS=unix:path={rt}/bus"), format!("XDG_RUNTIME_DIR={rt}")]);
        v.extend(["systemd-run", "--user", "--pipe", "--wait", "--quiet", "--collect"].map(String::from));
        v.extend([format!("--setenv=WAYLAND_DISPLAY={}", self.display), "--setenv=LC_ALL=C.UTF-8".into()]);
        v.extend(std::env::var("XDG_DATA_HOME").map(|d| format!("--setenv=XDG_DATA_HOME={d}")));
        v.push("--".into());
        v
    }
}

pub fn session() -> Option<&'static Session> {
    static S: LazyLock<Option<Session>> = LazyLock::new(|| {
        for dir in sys::list("/run/user", "") {
            let Ok(uid) = sys::name(&dir).parse::<u32>() else { continue };
            let Some(sock) = sys::list(&dir, "wayland-").into_iter().find(|p| !sys::name(p).ends_with(".lock")) else { continue };
            // getent, not /etc/passwd: homed users are not listed there.
            let out = sys::run(5.0, &["getent", "passwd", &uid.to_string()]).out;
            let f: Vec<&str> = out.trim().split(':').collect();
            if f.len() >= 6 {
                return Some(Session { uid, gid: f[3].parse().ok()?, user: f[0].into(), home: f[5].into(), display: sys::name(&sock) });
            }
        }
        None
    });
    S.as_ref()
}

/// Run a program inside the user's session, also from a test that runs as root.
pub fn run_in_session(secs: f64, argv: &[&str]) -> sys::Out {
    match session().filter(|_| sys::is_root()) {
        Some(s) => {
            let env = s.as_user();
            sys::run(secs, &env.iter().map(String::as_str).chain(argv.iter().copied()).collect::<Vec<_>>())
        }
        None => sys::run(secs, argv),
    }
}

/// Set a backlight or an LED through logind, which lets the logged-in user do it. `kind` is `backlight` or `leds`.
pub fn set_brightness(kind: &str, name: &str, v: i64) -> Result<(), String> {
    use sys::Bus::System;
    const L: &str = "org.freedesktop.login1";
    let uid = if sys::is_root() { session().map_or(0, |s| s.uid) } else { unsafe { libc::getuid() } };
    // Apps are started outside the session scope, so ask for this user's display session.
    let at = sys::prop(System, L, &format!("/org/freedesktop/login1/user/_{uid}"), "org.freedesktop.login1.User", "Display")?;
    let at = at[1].as_str().filter(|s| *s != "/").ok_or("this user has no session on the screen")?;
    sys::call(System, L, at, "org.freedesktop.login1.Session", "SetBrightness", &["ssu", kind, name, &v.to_string()]).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn block_names() {
        assert!(is_block("qcom,sc7180-camss", "camss") && is_block("arm,mali-t880", "mali") && is_block("qcom,adreno-618.0", "adreno-618.0"));
        assert!(!is_block("qcom,sc7180-npu-noc", "npu") && !is_block("mediatek,mt6797-camsv", "cam") && !is_block("qcom,sc7180-qmp-usb3-dp-phy", "dp"));
        assert!(!is_block("mediatek,mt6797-scpsys", "scp") && is_block("mediatek,mt6797-scp", "scp"));
    }
    #[test]
    fn every_block_names_a_real_test() {
        let tests: Vec<_> = crate::tests::ALL.iter().flat_map(|m| m.iter()).collect();
        for b in SOCS.iter().flat_map(|s| s.blocks.iter()).flat_map(|l| l.iter()) {
            assert!(b.test.is_empty() || tests.iter().any(|t| t.id == b.test), "{}: {}", b.name, b.test);
        }
        // A part in a table that no test asks for is a spelling mistake, apart from these.
        let parts = PHONES.iter().flat_map(|p| p.has).chain(SOCS.iter().flat_map(|s| s.has.iter().chain(s.record)));
        for p in parts.filter(|p| !["ois", "deepidle"].contains(p)) {
            assert!(tests.iter().any(|t| t.part == *p), "no test for {p}");
        }
    }
}

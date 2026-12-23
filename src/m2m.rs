//! One job for a memory-to-memory video engine, straight through its V4L2 device: picture in, result out.
//! For engines that GStreamer does not know. Layouts from include/uapi/linux/videodev2.h, 64-bit.
use crate::sys;
use std::fs::{File, OpenOptions};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::ptr::null_mut;
use std::time::{Duration, Instant};

const S_FMT: u32 = 0xc0d0_5605;
const REQBUFS: u32 = 0xc014_5608;
const QUERYBUF: u32 = 0xc058_5609;
const QBUF: u32 = 0xc058_560f;
const DQBUF: u32 = 0xc058_5611;
const STREAMON: u32 = 0x4004_5612;
const MMAP: u32 = 1;

pub struct Format {
    pub fourcc: [u8; 4],
    pub size: (u32, u32),
    /// Bytes from one row to the next, as the driver wants them.
    pub stride: u32,
}

/// Memory of a kernel structure, read and written by position.
struct Raw<const N: usize>([u64; N]);
impl<const N: usize> Raw<N> {
    fn new() -> Self {
        Raw([0; N])
    }
    fn ptr(&mut self) -> *mut u8 {
        self.0.as_mut_ptr().cast()
    }
    fn set(&mut self, at: usize, v: u32) {
        assert!(at + 4 <= N * 8);
        unsafe { self.ptr().add(at).cast::<u32>().write_unaligned(v) }
    }
    fn get(&mut self, at: usize) -> u32 {
        assert!(at + 4 <= N * 8);
        unsafe { self.ptr().add(at).cast::<u32>().read_unaligned() }
    }
    fn call(&mut self, f: &File, request: u32, what: &str) -> Result<(), String> {
        let r = unsafe { libc::ioctl(f.as_raw_fd(), request as _, self.ptr()) };
        if r < 0 { Err(format!("{what}: {}", std::io::Error::last_os_error())) } else { Ok(()) }
    }
}

struct Map(*mut u8, usize);
impl Map {
    fn bytes(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.0, self.1) }
    }
}
impl Drop for Map {
    fn drop(&mut self) {
        unsafe { libc::munmap(self.0.cast(), self.1) };
    }
}

/// One of the two queues of an engine: `dir` 0 takes its result, 1 gives it work.
struct Queue<'a> {
    f: &'a File,
    kind: u32,
    planes: usize,
    maps: Vec<Map>,
}

impl<'a> Queue<'a> {
    fn new(f: &'a File, multi: bool, dir: u32, want: &mut Format) -> Result<Queue<'a>, String> {
        let kind = if multi { 9 + dir } else { 1 + dir };
        let mut fmt = Raw::<26>::new();
        fmt.set(0, kind);
        fmt.set(8, want.size.0);
        fmt.set(12, want.size.1);
        fmt.set(16, u32::from_le_bytes(want.fourcc));
        fmt.set(20, 1); // whole pictures, not half ones
        fmt.call(f, S_FMT, "The engine takes no format")?;
        if fmt.get(16) != u32::from_le_bytes(want.fourcc) {
            return Err(format!("The engine does not know the format {}", String::from_utf8_lossy(&want.fourcc)));
        }
        want.size = (fmt.get(8), fmt.get(12));
        want.stride = if multi { fmt.get(32) } else { fmt.get(24) };
        let planes = if multi { (fmt.get(188) & 0xff) as usize } else { 1 };
        let mut q = Queue { f, kind, planes, maps: Vec::new() };
        let mut req = Raw::<3>::new();
        req.set(0, 1);
        req.set(4, kind);
        req.set(8, MMAP);
        req.call(f, REQBUFS, "The engine gives no memory")?;
        let (_, sizes) = q.buffer(QUERYBUF, "The engine describes no memory", &[])?;
        for (offset, len) in sizes {
            let p = unsafe { libc::mmap(null_mut(), len, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, f.as_raw_fd(), offset as libc::off_t) };
            if p == libc::MAP_FAILED {
                return Err(format!("Cannot use the engine's memory: {}", std::io::Error::last_os_error()));
            }
            q.maps.push(Map(p.cast(), len));
        }
        Ok(q)
    }
    /// A buffer call for buffer 0. Gives its flags and, per plane, offset and length.
    fn buffer(&self, request: u32, what: &str, used: &[usize]) -> Result<(u32, Vec<(u32, usize)>), String> {
        let (mut b, mut planes) = (Raw::<11>::new(), Raw::<64>::new());
        b.set(4, self.kind);
        b.set(60, MMAP);
        let multi = self.kind >= 9;
        if multi {
            b.0[8] = planes.ptr() as u64;
            b.set(72, self.planes as u32);
            used.iter().enumerate().for_each(|(i, n)| planes.set(i * 64, *n as u32));
        } else if let Some(n) = used.first() {
            b.set(8, *n as u32);
        }
        b.call(self.f, request, what)?;
        let at = (0..self.planes).map(|i| if multi { (planes.get(i * 64 + 8), planes.get(i * 64 + 4) as usize) } else { (b.get(64), b.get(72) as usize) }).collect();
        Ok((b.get(12), at))
    }
    fn start(&self) -> Result<(), String> {
        let mut k = Raw::<1>::new();
        k.set(0, self.kind);
        k.call(self.f, STREAMON, "The engine does not start")
    }
}

/// Run one job. `fill` gets the format the driver chose and gives one block of data per plane.
/// Returns the result, its format and how long the engine took.
pub fn job(dev: &str, multi: bool, mut work: Format, mut result: Format, fill: impl FnOnce(&Format) -> Vec<Vec<u8>>) -> Result<(Vec<u8>, Format, Duration), String> {
    let f = OpenOptions::new().read(true).write(true).custom_flags(libc::O_NONBLOCK).open(dev).map_err(|e| format!("{dev}: {e}"))?;
    let mut give = Queue::new(&f, multi, 1, &mut work)?;
    let mut take = Queue::new(&f, multi, 0, &mut result)?;
    let data = fill(&work);
    if data.len() != give.planes || data.iter().zip(&give.maps).any(|(d, m)| d.len() > m.1) {
        return Err("The engine wants another layout of the picture".into());
    }
    for (d, m) in data.iter().zip(&mut give.maps) {
        m.bytes()[..d.len()].copy_from_slice(d);
    }
    take.buffer(QBUF, "The engine takes no buffer", &[])?;
    give.buffer(QBUF, "The engine takes no work", &data.iter().map(Vec::len).collect::<Vec<_>>())?;
    let t = Instant::now();
    give.start()?;
    take.start()?;
    let mut p = libc::pollfd { fd: f.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    if sys::wait(5.0, || (unsafe { libc::poll(&mut p, 1, 20) } > 0).then_some(())).is_none() {
        return Err("The engine did not finish within 5 s".into());
    }
    let (flags, _) = take.buffer(DQBUF, "The engine failed", &[])?;
    let time = t.elapsed();
    if flags & 0x40 != 0 {
        return Err("The engine reported an error".into());
    }
    let out = take.maps[0].bytes().to_vec();
    Ok((out, result, time))
}

/// The device of the engine with this name.
pub fn find(name: &str) -> Option<String> {
    sys::list("/sys/class/video4linux", "video").into_iter().find(|p| sys::read(p.join("name")).as_deref() == Some(name)).map(|p| format!("/dev/{}", sys::name(&p)))
}

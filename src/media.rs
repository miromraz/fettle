//! Raw video in and out of GStreamer child processes, and numbers about pictures.
use crate::sys::{self, Proc};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::process::{ChildStdin, ChildStdout, Stdio};

/// A picture in NV12: luma, then interleaved colour at half size.
pub type Frame = Vec<u8>;

pub fn nv12(w: u32, h: u32) -> usize {
    (w * h * 3 / 2) as usize
}

/// A running `fettle pipe <pipeline>`, connected through its stdin or stdout.
pub struct Pipe {
    proc: Proc,
    pub out: ChildStdout,
    err: std::process::ChildStderr,
}

impl Pipe {
    pub fn open(pipeline: &str) -> Result<Pipe, String> {
        let (p, _) = Pipe::launch(pipeline, false)?;
        Ok(p)
    }
    /// The same with its stdin, for `fdsrc`.
    pub fn both(pipeline: &str) -> Result<(Pipe, ChildStdin), String> {
        let (p, i) = Pipe::launch(pipeline, true)?;
        Ok((p, i.unwrap()))
    }
    fn launch(pipeline: &str, input: bool) -> Result<(Pipe, Option<ChildStdin>), String> {
        let stdin = if input { Stdio::piped() } else { Stdio::null() };
        let mut proc = sys::spawn(&[&crate::engine(), "pipe", pipeline], stdin, Stdio::piped(), Stdio::piped()).map_err(|e| format!("fettle: {e}"))?;
        let out = proc.0.stdout.take().unwrap();
        let err = proc.0.stderr.take().unwrap();
        let stdin = proc.0.stdin.take();
        // A frame is megabytes; the default 64 KiB pipe would switch tasks hundreds of times for it.
        for fd in [Some(out.as_raw_fd()), stdin.as_ref().map(|s| s.as_raw_fd())].into_iter().flatten() {
            unsafe { libc::fcntl(fd, libc::F_SETPIPE_SZ, 1 << 20) };
        }
        Ok((Pipe { proc, out, err }, stdin))
    }
    /// Next `n` bytes, or false at the end of the stream or after `secs` without data.
    pub fn frame(&mut self, buf: &mut [u8], secs: f64) -> bool {
        let mut done = 0;
        while done < buf.len() {
            if !sys::readable(&self.out, secs) {
                return false;
            }
            match self.out.read(&mut buf[done..]) {
                Ok(0) | Err(_) => return false,
                Ok(n) => done += n,
            }
        }
        true
    }
    /// Stop it and return what it wrote.
    fn stop(mut self) -> String {
        self.proc.stop(3.0);
        // A process stuck in a driver never closes its end: take what is there.
        unsafe { libc::fcntl(self.err.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) };
        let mut s = Vec::new();
        let _ = self.err.read_to_end(&mut s);
        String::from_utf8_lossy(&s).into()
    }
    /// Stop it and return what it complained about.
    pub fn finish(self) -> String {
        sys::Out { ok: false, out: String::new(), err: self.stop() }.why()
    }
    /// Stop it and return how many pictures per second passed the element named `count`.
    pub fn rate(self) -> Option<f64> {
        let text = self.stop();
        let mut n = text.lines().find_map(|l| l.strip_prefix("COUNT "))?.split(' ').map_while(|v| v.parse::<f64>().ok());
        let (pictures, ms) = (n.next()?, n.next()?);
        (ms > 0.0).then_some((pictures - 1.0) * 1000.0 / ms)
    }
}

/// Run a pipeline to its end. `feed` is written to its stdin.
pub fn encode(pipeline: &str, feed: Vec<Frame>, secs: f64) -> Result<(), String> {
    let (mut p, mut stdin) = Pipe::both(pipeline)?;
    let writer = std::thread::spawn(move || {
        for f in feed {
            if stdin.write_all(&f).is_err() {
                break;
            }
        }
    });
    let end = sys::wait(secs, || p.proc.0.try_wait().ok().flatten());
    if end.is_some_and(|s| s.success()) {
        let _ = writer.join();
        return Ok(());
    }
    let why = p.finish();
    Err(if end.is_none() { format!("stuck after {secs} s: {why}") } else { why })
}

/// Test picture number `n`: gradients, a moving bright square and moving colour. Soft enough that
/// a codec keeps it well, different enough that a wrong or repeated frame shows.
pub fn pattern(w: u32, h: u32, n: u32) -> Frame {
    let (wu, hu) = (w as usize, h as usize);
    let mut f = vec![0u8; nv12(w, h)];
    let (luma, chroma) = f.split_at_mut(wu * hu);
    let side = (h / 4) as usize;
    let (bx, by) = ((n as usize * 12) % (wu - side), (n as usize * 8) % (hu - side));
    for (y, row) in luma.chunks_exact_mut(wu).enumerate() {
        for (x, p) in row.iter_mut().enumerate() {
            *p = if (bx..bx + side).contains(&x) && (by..by + side).contains(&y) { 220 } else { (32 + (x * 80 / wu) + (y * 80 / hu)) as u8 };
        }
    }
    for (y, row) in chroma.chunks_exact_mut(wu).enumerate() {
        for (x, p) in row.chunks_exact_mut(2).enumerate() {
            p.copy_from_slice(&[(64 + (x * 2 * 128 / wu)) as u8, (64 + (y * 2 + n as usize * 6) % 128) as u8]);
        }
    }
    f
}

/// Peak signal-to-noise ratio of luma in dB, over every fourth pixel. 99 for identical pictures.
pub fn psnr(a: &[u8], b: &[u8], w: u32, h: u32) -> f64 {
    let n = (w * h) as usize;
    let sum: u64 = a[..n].iter().zip(&b[..n]).step_by(4).map(|(a, b)| (a.abs_diff(*b) as u64).pow(2)).sum();
    if sum == 0 { 99.0 } else { 10.0 * (255.0f64.powi(2) / (sum as f64 / (n / 4) as f64)).log10() }
}

/// Mean brightness (0-255) and sharpness (mean step between neighbours in the middle) of luma.
pub fn look(luma: &[u8], w: usize, h: usize) -> (f64, f64) {
    let (mut sum, mut n) = (0u64, 0u64);
    for row in luma[..w * h].chunks_exact(w).step_by(8) {
        for p in row.iter().step_by(8) {
            sum += *p as u64;
            n += 1;
        }
    }
    let (mut steps, mut m) = (0u64, 0u64);
    for row in luma[..w * h].chunks_exact(w).skip(h / 4).take(h / 2).step_by(2) {
        for p in row[w / 4..w * 3 / 4].windows(3).step_by(2) {
            steps += p[0].abs_diff(p[2]) as u64;
            m += 1;
        }
    }
    (sum as f64 / n as f64, steps as f64 / m as f64)
}

/// Mean absolute difference of two pictures over a sparse grid; zero means the same picture.
pub fn change(a: &[u8], b: &[u8]) -> f64 {
    let n = a.len().min(b.len()) / 31;
    a.iter().zip(b).step_by(31).map(|(a, b)| a.abs_diff(*b) as u64).sum::<u64>() as f64 / n as f64
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn picture_numbers() {
        let (w, h) = (320, 240);
        let (a, b) = (pattern(w, h, 0), pattern(w, h, 5));
        assert_eq!(a.len(), nv12(w, h));
        assert_eq!(psnr(&a, &a, w, h), 99.0);
        assert!(psnr(&a, &b, w, h) < 25.0, "a wrong frame must not look right");
        let off: Frame = a.iter().map(|p| p + 1).collect();
        assert!((psnr(&a, &off, w, h) - 48.1).abs() < 0.1);
        assert_eq!(change(&a, &a), 0.0);
        assert!(change(&a, &b) > 1.0);
        assert_eq!(look(&vec![7; 320 * 240], 320, 240), (7.0, 0.0));
    }
}

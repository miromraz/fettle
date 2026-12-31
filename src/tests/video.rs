use crate::media::{self, Frame, Pipe};
use crate::sys::{self, read};
use crate::{Ctx, R, Stop, Test, device, fail, gst, warn};
use std::path::PathBuf;
use std::time::Instant;

const LOGS: &[&str] = &["venus", "vidc", "iris", "jpeg", "rotator", "vcodec", "mdp3", "jpg", "vpu"];

pub const TESTS: &[Test] = &[
    Test::new("video.engines", "Video hardware", 1, engines, "Lists the video, photo and scaling engines that have a driver.").logs(LOGS),
    Test::new("video.h264", "H.264", 14, |c| codec(c, &H264), CODEC).part("h264").logs(LOGS),
    Test::new("video.hevc", "HEVC", 14, |c| codec(c, &HEVC), CODEC).part("hevc").logs(LOGS),
    Test::new("video.vp8", "VP8", 14, |c| codec(c, &VP8), CODEC).part("vp8").logs(LOGS),
    Test::new("video.vp9", "VP9", 8, |c| codec(c, &VP9), CODEC).part("vp9").logs(LOGS),
    Test::new("video.jpeg", "Photo compression", 8, jpeg, "Compresses a 12-megapixel picture on the photo engine and opens it again. Passes if it looks like the original.").part("jpeg").logs(LOGS),
    Test::new("video.scale", "Scaling and turning", 6, scale, "Shrinks a full-HD picture to half its size and turns it by 90° on the scaling engine. Passes if both results are right.").part("scaler").logs(LOGS),
];
const CODEC: &str = "Plays a short clip on the video engine and compares every picture with the original. If the chip can record this format, it also records 60 full-HD pictures and plays them. Passes if all come back close to the original (30 dB or better).";

struct Codec {
    part: &'static str,
    name: &'static str,
    /// Name in GStreamer elements.
    gst: &'static str,
    caps: &'static str,
    parse: &'static str,
    /// 30 pictures of `media::pattern`, made with a software encoder by `tools/clips.py`.
    clip: &'static [u8],
}
const H264: Codec = Codec { part: "h264", name: "H.264", gst: "h264", caps: "video/x-h264,level=(string)4", parse: "h264parse", clip: include_bytes!("../../data/clips/h264.mkv") };
const HEVC: Codec = Codec { part: "hevc", name: "HEVC", gst: "h265", caps: "video/x-h265,level=(string)4", parse: "h265parse", clip: include_bytes!("../../data/clips/hevc.mkv") };
const VP8: Codec = Codec { part: "vp8", name: "VP8", gst: "vp8", caps: "video/x-vp8", parse: "identity", clip: include_bytes!("../../data/clips/vp8.mkv") };
const VP9: Codec = Codec { part: "vp9", name: "VP9", gst: "vp9", caps: "video/x-vp9", parse: "vp9parse", clip: include_bytes!("../../data/clips/vp9.mkv") };
const CLIP: ((u32, u32), u32) = ((640, 384), 30);

/// Names of the video devices that convert, compress or decompress.
fn nodes() -> Vec<String> {
    let known = ["venus", "iris", "jpeg", "rotator", "ipe", "icp", "enc", "dec", "vcodec", "mdp", "scaler", "convert", "-fd", "lrme", "dip"];
    sys::list("/sys/class/video4linux", "video").iter().filter_map(|p| read(p.join("name"))).filter(|n| known.iter().any(|k| n.to_lowercase().contains(k))).collect()
}

fn engines(c: &Ctx) -> R {
    let n = nodes();
    for x in &n {
        c.read("Engine", x.as_str());
    }
    if !n.iter().any(|x| x.contains("dec") || x.contains("venus") || x.contains("iris")) {
        fail!("No video engine has a driver. Video plays on the processor");
    }
    Ok(format!("{} engines have a driver", n.len()))
}

fn temp(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("fettle-{}-{name}", std::process::id()))
}

const RAW: &str = "rawvideoparse format=nv12 framerate=30/1";

/// Decode `file` on the hardware and compare each picture with `pattern`. (mean dB, worst dB, fps)
fn play(c: &Ctx, file: &str, demux: &str, decoder: &str, (w, h): (u32, u32), n: u32) -> Result<(f64, f64), crate::Stop> {
    c.step("Playing");
    let mut p = Pipe::open(&format!("filesrc location={file} ! {demux} ! {decoder} ! videoconvert ! video/x-raw,format=NV12 ! fdsink fd=1"))?;
    let mut buf = vec![0; media::nv12(w, h)];
    let mut db = Vec::new();
    for i in 0..n {
        if !p.frame(&mut buf, 8.0) {
            fail!("playing stopped after {i} of {n} pictures: {}", p.finish());
        }
        db.push(media::psnr(&media::pattern(w, h, i), &buf, w, h));
        c.plot("Likeness dB", *db.last().unwrap());
    }
    p.finish();
    let worst = db.iter().copied().fold(f64::MAX, f64::min);
    Ok((sys::mean(&db), worst))
}

/// Report one clip. Gives the worst likeness in dB.
fn judge(c: &Ctx, what: &str, (avg, worst): (f64, f64)) -> Result<f64, Stop> {
    c.read(what, format!("{avg:.1} dB on average, {worst:.1} dB at worst"));
    if worst < 30.0 {
        fail!("pictures come back wrong: {worst:.0} dB at worst, 30 is needed");
    }
    Ok(worst)
}

fn codec(c: &Ctx, k: &Codec) -> R {
    // Engines that keep the state of a stream themselves, and those that leave it to the program.
    let names = [format!("v4l2{}dec", k.gst), format!("v4l2sl{}dec", k.gst)];
    let mut dec = None;
    for n in names {
        if dec.is_none() && gst::has(&n)? {
            dec = Some(n);
        }
    }
    let Some(dec) = dec else { return Err(c.absent(&format!("No video engine plays {}", k.name))) };
    c.read("Player", dec.as_str());
    let file = temp(k.part);
    let _rm = sys::Guard(|| { let _ = std::fs::remove_file(&file); });
    std::fs::write(&file, k.clip).map_err(|e| format!("Cannot write the clip: {e}"))?;
    let demux = format!("matroskademux ! {}", k.parse);
    let clip = play(c, &file.display().to_string(), &demux, &dec, CLIP.0, CLIP.1).and_then(|r| judge(c, "Finished clip", r));
    let enc = format!("v4l2{}enc", k.gst);
    let can = gst::has(&enc)?;
    let should = device::chip().map_or(can, |s| s.record.contains(&k.part));
    if !should {
        return clip.map(|db| format!("Plays correctly, {db:.0} dB at worst. This chip does not record {}", k.name));
    }
    let own = if can { record(c, k, &enc, &dec, &file.display().to_string()) } else { Err(Stop::Fail(format!("no driver records {}", k.name))) };
    match (clip, own) {
        (Ok(a), Ok(b)) => Ok(format!("Plays and records correctly, {:.0} dB at worst", a.min(b))),
        (Ok(_), Err(Stop::Fail(e))) => warn!("Plays correctly. Recording: {e}"),
        (Err(Stop::Fail(e)), Ok(_)) => warn!("Plays its own recordings, but not a finished clip: {e}"),
        (Err(e), _) | (_, Err(e)) => Err(e),
    }
}

/// Record full HD, play it, compare.
fn record(c: &Ctx, k: &Codec, enc: &str, dec: &str, f: &str) -> Result<f64, Stop> {
    const N: u32 = 60;
    // 1088 lines: the size of the coded picture, so that no decoder adds padding.
    let size = (1920, 1088);
    c.step("Recording");
    let frames = (0..N).map(|i| media::pattern(size.0, size.1, i)).collect();
    let t = Instant::now();
    media::encode(&format!("fdsrc ! {RAW} width={} height={} ! {enc} extra-controls=encode,video_bitrate=12000000 ! {} ! {} ! matroskamux ! filesink location={f}", size.0, size.1, k.caps, k.parse), frames, 20.0)
        .map_err(|e| format!("it failed: {e}"))?;
    c.read("Recorded", format!("{} KB in {:.1} s", std::fs::metadata(f).map_or(0, |m| m.len() / 1024), t.elapsed().as_secs_f64()));
    // Once without looking at the pictures, for the speed of the engine alone.
    let t = Instant::now();
    media::encode(&format!("filesrc location={f} ! matroskademux ! {} ! {dec} ! fakesink", k.parse), vec![], 15.0).map_err(|e| format!("playing it failed: {e}"))?;
    c.read("Playing speed", format!("{:.0} full HD pictures per second, start-up included", N as f64 / t.elapsed().as_secs_f64()));
    let r = play(c, f, &format!("matroskademux ! {}", k.parse), dec, size, N)?;
    judge(c, "Own recording", r)
}

fn jpeg(c: &Ctx) -> R {
    if !gst::has("v4l2jpegenc")? {
        return Err(c.absent("No driver for a photo engine"));
    }
    let file = temp("jpg");
    let _rm = sys::Guard(|| { let _ = std::fs::remove_file(&file); });
    let f = file.display().to_string();
    // The picture and the milliseconds it took.
    let take = |(w, h): (u32, u32)| -> Result<(Frame, u128), Stop> {
        c.step(format!("Compressing {} megapixels", w * h / 1_000_000));
        let (original, t) = (media::pattern(w, h, 0), Instant::now());
        media::encode(&format!("fdsrc ! {RAW} width={w} height={h} ! v4l2jpegenc ! filesink location={f}"), vec![original.clone()], 15.0)
            .map_err(|e| format!("Compressing failed: {e}"))?;
        let ms = t.elapsed().as_millis();
        c.read(format!("{w} × {h}"), format!("{} KB, {ms} ms with start-up", std::fs::metadata(&file).map_or(0, |m| m.len() / 1024)));
        Ok((original, ms))
    };
    let open = |name: &str, dec: &str, original: &Frame, (w, h): (u32, u32)| -> Result<f64, Stop> {
        c.step(format!("Opening it on the {name}"));
        let mut p = Pipe::open(&format!("filesrc location={f} ! jpegparse ! {dec} ! videoconvert ! video/x-raw,format=NV12 ! fdsink fd=1"))?;
        let mut buf = vec![0; media::nv12(w, h)];
        if !p.frame(&mut buf, 8.0) {
            fail!("The photo does not open on the {name}: {}", p.finish());
        }
        p.finish();
        let db = media::psnr(original, &buf, w, h);
        c.read(format!("{w} × {h} opened on the {name}"), format!("{db:.1} dB"));
        if db < 30.0 {
            fail!("The photo comes back wrong on the {name}: {db:.0} dB, 30 is needed");
        }
        Ok(db)
    };
    let (big, small) = ((4032, 3024), (1920, 1088));
    let (photo, ms) = take(big)?;
    let db = open("processor", "jpegdec", &photo, big)?;
    let both = gst::has("v4l2jpegdec")?;
    if both {
        if let Err(Stop::Fail(e)) = open("photo engine", "v4l2jpegdec", &photo, big) {
            // GStreamer hands a file above 256 KB over in pieces, which some drivers do not put together.
            let (photo, _) = take(small)?;
            open("photo engine", "v4l2jpegdec", &photo, small)?;
            warn!("Compresses 12 megapixels correctly. The photo engine opens a photo of 2 megapixels, but not that one: {e}");
        }
    }
    if ms > 5000 {
        warn!("Works, but took {:.1} s", ms as f64 / 1000.0);
    }
    Ok(format!("12 megapixels compressed{} correctly, {db:.0} dB", if both { " and opened" } else { "" }))
}

/// Luma of a picture at half size: the mean of each four pixels.
fn half(p: &[u8], w: usize, h: usize) -> Vec<u8> {
    let at = |x: usize, y: usize| p[y * w + x] as u32;
    (0..h / 2).flat_map(|y| (0..w / 2).map(move |x| (x * 2, y * 2))).map(|(x, y)| ((at(x, y) + at(x + 1, y) + at(x, y + 1) + at(x + 1, y + 1) + 2) / 4) as u8).collect()
}

/// Luma of a picture turned by 90°, clockwise or the other way.
fn turned(p: &[u8], w: usize, h: usize, clockwise: bool) -> Vec<u8> {
    (0..w).flat_map(|y| (0..h).map(move |x| (x, y))).map(|(x, y)| if clockwise { p[(h - 1 - x) * w + y] } else { p[x * w + w - 1 - y] }).collect()
}

fn scale(c: &Ctx) -> R {
    let kinds = ["rotator", "mdp3", "scaler", "vpc"];
    let nodes: Vec<_> = sys::list("/sys/class/video4linux", "video").into_iter().filter(|p| read(p.join("name")).is_some_and(|n| kinds.iter().any(|k| n.contains(k)))).collect();
    let Some(node) = nodes.first() else { return Err(c.absent("No driver for a scaler or rotator")) };
    let dev = format!("/dev/{}", sys::name(node));
    c.read("Engine", read(node.join("name")).unwrap_or_default());
    // GStreamer calls the first one it finds v4l2convert, the others v4l2videoNconvert.
    let names = std::iter::once("v4l2convert".to_string()).chain((0..64).map(|i| format!("v4l2video{i}convert")));
    let mut element = None;
    for n in names {
        if gst::has(&n)? && gst::device(&n).as_deref() == Some(&dev) {
            element = Some(n);
            break;
        }
    }
    let Some(element) = element else { fail!("The scaler has a driver ({dev}), but GStreamer cannot use it") };
    let (w, h) = (1920u32, 1088u32);
    let source = media::pattern(w, h, 0);
    let go = |what: &str, extra: &str, (ow, oh): (u32, u32)| -> Result<(Vec<u8>, u128), String> {
        c.step(what);
        let (file, t) = (temp("scaled"), Instant::now());
        let _rm = sys::Guard(|| { let _ = std::fs::remove_file(&file); });
        media::encode(&format!("fdsrc ! {RAW} width={w} height={h} ! {element} {extra} ! video/x-raw,format=NV12,width={ow},height={oh} ! filesink location={}", file.display()), vec![source.clone()], 10.0)?;
        let got = std::fs::read(&file).map_err(|e| e.to_string())?;
        if got.len() < (ow * oh) as usize {
            return Err("it returned no picture".into());
        }
        Ok((got, t.elapsed().as_millis()))
    };
    let small = go("Shrinking", "", (w / 2, h / 2)).map(|(p, ms)| (media::psnr(&half(&source, w as usize, h as usize), &p, w / 2, h / 2), ms));
    c.read("Half the size", small.as_ref().map_or_else(|e| e.clone(), |(db, ms)| format!("{db:.1} dB, {ms} ms with start-up")));
    let side = go("Turning", "extra-controls=c,rotate=90", (h, w)).map(|(p, ms)| {
        let like = |cw| media::psnr(&turned(&source, w as usize, h as usize, cw), &p, h, w);
        (like(true).max(like(false)), ms)
    });
    c.read("Turned by 90°", side.as_ref().map_or_else(|e| e.clone(), |(db, ms)| format!("{db:.1} dB, {ms} ms with start-up")));
    let good = |r: &Result<(f64, u128), String>| r.as_ref().is_ok_and(|x| x.0 >= 30.0);
    match (good(&small), good(&side)) {
        (true, true) => Ok("Shrinks and turns pictures correctly".into()),
        (true, false) => warn!("Shrinks pictures correctly, but does not turn them"),
        (false, true) => warn!("Turns pictures correctly, but does not shrink them"),
        _ => fail!("Neither shrinking nor turning gives the right picture"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn small_and_turned_pictures() {
        let p = [1, 3, 10, 10, 5, 7, 20, 20]; // 4 × 2
        assert_eq!(half(&p, 4, 2), [4, 15]);
        assert_eq!(turned(&p, 4, 2, true), [5, 1, 7, 3, 20, 10, 20, 10]);
        assert_eq!(turned(&p, 4, 2, false), [10, 20, 10, 20, 3, 7, 1, 5]);
    }
}

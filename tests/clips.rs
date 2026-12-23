//! The real path of a video test, with software decoders: clip, `checkup pipe`, comparison.
use checkup::media;
use std::process::Command;

fn pipe(line: &str) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_checkup")).args(["pipe", line]).env_remove("PKEXEC_UID").output().unwrap()
}

#[test]
fn clips_show_the_pattern() {
    let (w, h) = (640, 384);
    for (clip, dec) in [("vp8", "vp8dec"), ("vp9", "vp9dec")] {
        let file = format!("{}/data/clips/{clip}.mkv", env!("CARGO_MANIFEST_DIR"));
        let o = pipe(&format!("filesrc location={file} ! matroskademux ! {dec} ! videoconvert ! video/x-raw,format=NV12 ! fdsink fd=1"));
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        let frames: Vec<_> = o.stdout.chunks_exact(media::nv12(w, h)).collect();
        assert_eq!(frames.len(), 30, "{clip}");
        for (i, f) in frames.iter().enumerate() {
            let db = media::psnr(&media::pattern(w, h, i as u32), f, w, h);
            assert!(db > 33.0, "{clip} picture {i}: {db:.1} dB");
        }
    }
}

#[test]
fn counts_pictures() {
    let o = pipe("videotestsrc num-buffers=30 is-live=true ! video/x-raw,framerate=30/1 ! identity name=count ! fakesink");
    let e = String::from_utf8_lossy(&o.stderr);
    let n: Vec<u32> = e.lines().find_map(|l| l.strip_prefix("COUNT ")).unwrap().split(' ').map(|v| v.parse().unwrap()).collect();
    assert!(n[0] == 30 && (850..1300).contains(&n[1]), "{e}");
}

#[test]
fn a_failing_pipeline_says_why() {
    let o = pipe("filesrc location=/no/such/file ! fakesink");
    let e = String::from_utf8_lossy(&o.stderr);
    assert!(!o.status.success() && e.starts_with("ERROR: ") && e.contains("No such file"), "{e}");
    let o = pipe("nosuchelement ! fakesink");
    assert!(!o.status.success() && String::from_utf8_lossy(&o.stderr).contains("nosuchelement"));
}

"""Makes the reference clips in data/clips: the picture `media::pattern` draws, 640 x 384, 30 pictures.
They test playing on chips whose video engine cannot record that format. Needs ffmpeg.
    python3 tools/clips.py data/clips"""
import subprocess, sys
W, H, N = 640, 384, 30

def pattern(n):
    side = H // 4
    bx, by = (n * 12) % (W - side), (n * 8) % (H - side)
    luma = bytearray()
    for y in range(H):
        row = bytearray((32 + x * 80 // W + y * 80 // H) for x in range(W))
        if by <= y < by + side:
            row[bx:bx + side] = b"\xdc" * side
        luma += row
    for y in range(H // 2):
        v = 64 + (y * 2 + n * 6) % 128
        for x in range(W // 2):
            luma += bytes((64 + x * 2 * 128 // W, v))
    return bytes(luma)

raw = b"".join(map(pattern, range(N)))
for name, args in {
    "hevc.mkv": ["libx265", "-crf", "18", "-x265-params", "log-level=error:info=0"],
    "vp8.mkv": ["libvpx", "-b:v", "3M", "-crf", "8"],
    "vp9.mkv": ["libvpx-vp9", "-crf", "20", "-b:v", "0"],
    "h264.mkv": ["libx264", "-crf", "16"],
}.items():
    subprocess.run(["ffmpeg", "-y", "-loglevel", "error", "-f", "rawvideo", "-pix_fmt", "nv12", "-s", f"{W}x{H}", "-r", "30", "-i", "-",
                    "-pix_fmt", "yuv420p", "-fflags", "+bitexact", "-flags:v", "+bitexact", "-map_metadata", "-1", "-c:v", *args, f"{sys.argv[1]}/{name}"], input=raw, check=True)

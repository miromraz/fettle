"""Invented results that fill the pages for a look at the layout. Never use them as evidence."""
import json, os, random, subprocess, time
random.seed(4)
listing = subprocess.run(["/work/target/debug/checkup", "list"], capture_output=True, text=True).stdout
ids = [l.split()[0] for l in listing.splitlines() if l.startswith("  ")]
words = {"pass": "Demo: works as measured, 60 per second", "warn": "Demo: reached 652 of 700 MHz under full load",
         "fail": "Demo: the driver gives no data within five seconds. The device exists but every read returns an error", "skip": "Demo: no card in the slot"}
def rec(s):
    return {"status": s, "summary": words[s], "kernel": ["demo 5000000.gpu: timeout, status 0x00800005"] if s == "fail" else [],
            "readings": [["Top clock", "652 of 700 MHz"], ["Heavy full screens", "41 per second"], ["Driver", "/sys/devices/platform/soc@0/5000000.gpu/devfreq/5000000.gpu"]],
            "time": int(time.time()), "ms": 6400}
pick = lambda: random.choices(["pass", "warn", "fail", "skip"], [70, 9, 9, 6])[0]
now = {i: rec(pick()) for i in ids if random.random() < 0.94}
d = os.path.expanduser("~/.local/share/checkup"); os.makedirs(d, exist_ok=True)
json.dump({"7.4.0-older": {i: rec("pass") for i in ids}, os.uname().release: now}, open(d + "/results.json", "w"))

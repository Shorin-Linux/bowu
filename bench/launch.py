"""How long until a window is there, for each program given: python3 bench/launch.py [folder] program..."""
import subprocess as s, json, time, threading, statistics, sys
seen = {}
p = s.Popen(["niri", "msg", "-j", "event-stream"], stdout=s.PIPE, text=True)
def read():
    for l in p.stdout:
        n = time.time(); w = json.loads(l).get("WindowOpenedOrChanged")
        if w: seen.setdefault(w["window"]["pid"], n)
threading.Thread(target=read, daemon=True).start(); time.sleep(.5)
folder, *programs = sys.argv[1:] or ["/usr/share", "bowu", "thunar"]
if any(x.endswith("thunar") for x in programs) and s.run(["pgrep", "-xi", "thunar"], capture_output=True).returncode == 0: raise SystemExit("Thunar is already running, which would only add a window to it")
def rss(pid): return int(next(l for l in open(f"/proc/{pid}/status") if l.startswith("VmRSS")).split()[1]) / 1024
res = {}
for i in range(9):
    for c in programs:
        t = time.time(); q = s.Popen([c, folder], stdout=s.DEVNULL, stderr=s.DEVNULL)
        while q.pid not in seen and time.time() - t < 10: time.sleep(.001)
        time.sleep(.5); m = rss(q.pid)
        # The first one of each only fills the disk cache.
        if i and q.pid in seen: res.setdefault(c, []).append(((seen[q.pid] - t) * 1e3, m))
        q.terminate(); q.wait(); time.sleep(.3)
p.terminate()
for c, v in res.items(): a = [x[0] for x in v]; print(f"{c}: median {statistics.median(a):.1f} ms ({min(a):.1f}-{max(a):.1f}), RSS after 0.5 s {statistics.median(x[1] for x in v):.0f} MiB")

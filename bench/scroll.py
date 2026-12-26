"""Scrolls a folder for 5 s through niri's agent seat and reports frames, CPU and GPU, for mifm and Thunar.
Frames are the main surface's wl_surface.commit calls, from WAYLAND_DEBUG. The seat pauses between scrolls, so gaps over 150 ms are left out."""
import subprocess as s, os, sys, re, time, json, glob, threading, collections
exe=os.path.dirname(os.path.dirname(os.path.abspath(__file__)))+"/target/release/mifm"
SECS=5
def gpu(pid):
    r={}
    for f in glob.glob(f"/proc/{pid}/fdinfo/*"):
        try: t=open(f).read()
        except OSError: continue
        for m in re.finditer(r"drm-(engine-gfx|resident-vram|resident-gtt):\s+(\d+)",t): r[m[1]]=max(r.get(m[1],0),int(m[2]))
    return r
def cpu(pid): return sum(map(int,open(f"/proc/{pid}/stat").read().rsplit(")",1)[1].split()[11:13]))*10
def pss(pid): return next(int(l.split()[1]) for l in open(f"/proc/{pid}/smaps_rollup") if l.startswith("Pss:"))/1024
def run(name,cmd,d):
    log=f"/tmp/wl-{name}.log"
    s.run(["niri","msg","agent","launch","--","sh","-c",f"echo $$ >/tmp/bench.pid; WAYLAND_DEBUG=1 XDG_CONFIG_HOME={'/tmp/bcfg' if name=='mifm' else os.path.expanduser('~/.config')} exec {cmd} '{d}' 2>{log}"],stdout=s.DEVNULL)
    pid=int(open("/tmp/bench.pid").read()); time.sleep(4)
    wid=str(max(w["id"] for w in json.loads(s.check_output(["niri","msg","-j","windows"])) if w["pid"]==pid))
    size=os.path.getsize(log); c,g,t=cpu(pid),gpu(pid),time.time()
    def w():
        while time.time()-t<SECS: s.run(["niri","msg","agent","scroll","--id",wid,"600","400","--dy","90"],stdout=s.DEVNULL,stderr=s.DEVNULL)
    ts=[threading.Thread(target=w) for _ in range(8)]
    [x.start() for x in ts]; [x.join() for x in ts]
    dt=time.time()-t; c2,g2,m=cpu(pid),gpu(pid),pss(pid)
    f=open(log,errors="replace"); f.seek(size); by=collections.defaultdict(list)
    for l in f:
        x=re.search(r"\[(\d+):(\d+):([\d.]+)\].*?wl_surface[@#](\d+)\.commit",l)
        if x: by[x[4]].append((int(x[1])*3600+int(x[2])*60+float(x[3]))*1000)
    v=max(by.values(),key=len,default=[]); gap=sorted(b-a for a,b in zip(v,v[1:]) if b-a<150) or [0]
    q=lambda p:gap[min(len(gap)-1,int(len(gap)*p))]
    print(f"{os.path.basename(d):7} {name:7} {len(v):5} frames  frame ms p50 {q(.5):5.1f} p95 {q(.95):5.1f} p99 {q(.99):5.1f} max {gap[-1]:6.1f}  cpu {(c2-c)/dt/10:4.0f}%  gpu {(g2.get('engine-gfx',0)-g.get('engine-gfx',0))/dt/1e7:4.1f}%  vram {g2.get('resident-vram',0)/1024:3.0f} MiB  pss {m:4.0f} MiB",flush=True)
    os.kill(pid,15); time.sleep(.5)
for d in sys.argv[1:]:
    for n,c in (("thunar","thunar"),("mifm",exe)): run(n,c,os.path.expanduser(d))

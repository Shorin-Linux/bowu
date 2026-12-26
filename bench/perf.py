"""Compares bowu and Thunar on launch, big folders and memory. Opens windows in the normal session.
"settled" is when the process last used CPU, watched until 0.6 s pass without any."""
import subprocess as s, json, time, threading, os, statistics as st
if s.run(["pgrep","-xi","thunar|bowu"],capture_output=True).returncode==0: raise SystemExit("a file manager is already running")
seen={}
p=s.Popen(["niri","msg","-j","event-stream"],stdout=s.PIPE,text=True)
def rd():
    for l in p.stdout:
        n=time.time(); w=json.loads(l).get("WindowOpenedOrChanged")
        if w: seen.setdefault(w["window"]["pid"],n)
threading.Thread(target=rd,daemon=True).start(); time.sleep(.5)
exe=os.path.dirname(os.path.dirname(os.path.abspath(__file__)))+"/target/release/bowu"
def cpu(pid):
    # The whole process, threads that have ended too. Counts in 10 ms steps.
    f=open(f"/proc/{pid}/stat").read().rsplit(")",1)[1].split()
    return (int(f[11])+int(f[12]))*1000/os.sysconf("SC_CLK_TCK")
def pss(pid): return next(int(l.split()[1]) for l in open(f"/proc/{pid}/smaps_rollup") if l.startswith("Pss:"))/1024
b=os.path.expanduser("~/.cache/bowu-bench/")
for d,runs in (("/usr/share",7),(b+"d1000",4),(b+"d10000",4),(b+"d50000",3)):
    res={}
    for i in range(runs):
        for k,c in (("thunar","thunar"),("bowu",exe)):
            env=dict(os.environ, **({"XDG_CONFIG_HOME":"/tmp/bcfg"} if k=="bowu" else {}))
            t=time.time(); q=s.Popen([c,d],stdout=s.DEVNULL,stderr=s.DEVNULL,env=env)
            last,at=0,t
            while time.time()-t<60:
                time.sleep(.01)
                c1=cpu(q.pid)
                if c1-last>1.5: at=time.time()
                last=c1
                if q.pid in seen and time.time()-max(at,seen[q.pid])>.6: break
            r=((seen.get(q.pid,t)-t)*1e3,(at-t)*1e3,last,pss(q.pid))
            q.terminate(); q.wait(); time.sleep(.3)
            if i: res.setdefault(k,[]).append(r)
    for k,v in res.items():
        m=[st.median(x) for x in zip(*v)]
        print(f"{os.path.basename(d):8} {k:7} window {m[0]:7.0f} ms (max {max(x[0] for x in v):5.0f})  settled {m[1]:7.0f} ms  cpu {m[2]:7.0f} ms  pss {m[3]:6.1f} MiB",flush=True)
p.terminate()

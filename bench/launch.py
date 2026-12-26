import subprocess as s,json,time,threading,os,signal,statistics
if s.run(["pgrep","-xi","thunar"],capture_output=True).returncode==0: raise SystemExit("thunar already running")
seen={}
p=s.Popen(["niri","msg","-j","event-stream"],stdout=s.PIPE,text=True)
def rd():
    for l in p.stdout:
        n=time.time();w=json.loads(l).get("WindowOpenedOrChanged")
        if w: seen.setdefault(w["window"]["pid"],n)
threading.Thread(target=rd,daemon=True).start();time.sleep(.5)
B=os.path.dirname(os.path.dirname(os.path.abspath(__file__)))+"/target/release/"
res={}
for i in range(6):
    for k,c in (("thunar","thunar"),("rune",B+"mifm-rune"),("slint",B+"mifm-slint")):
        t=time.time();q=s.Popen([c,"/usr/share"],stdout=s.DEVNULL,stderr=s.DEVNULL)
        while q.pid not in seen and time.time()-t<10: time.sleep(.002)
        ms=(seen[q.pid]-t)*1e3 if q.pid in seen else None
        time.sleep(.5);q.terminate();q.wait();time.sleep(.3)
        print(i,k,ms and round(ms,1),flush=True)
        if i and ms: res.setdefault(k,[]).append(ms)
p.terminate()
for k,v in res.items(): print(k,"median",round(statistics.median(v),1),"min",round(min(v),1),"max",round(max(v),1))

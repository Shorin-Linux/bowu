//! Drives as lsblk tells of them, and making a whole one ready to be pulled out.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::Ordering::SeqCst;
use std::sync::{Condvar, Mutex};
use std::time::Duration;

use qingqi_core::lang::tr;
use crate::ops::Progress;

/// A drive that can be taken out, and where anything on it is mounted. `id` tells it from another that gets its name.
#[derive(Clone, Debug, PartialEq)]
pub struct Drive { pub device: String, pub id: String, pub mounts: Vec<PathBuf> }

/// A line of lsblk: a drive, a partition, or what an encrypted one holds.
#[derive(Default, Debug)]
pub(crate) struct Row { pub name: String, /** What the kernel calls it. */ pub kernel: String, pub uuid: String, pub serial: String, /** The kernel's number for a drive, which no other gets until the next start. */ pub seq: String, /** Something on this drive is on others too, or there's no telling. */ pub tied: bool, pub parent: String, pub label: String, pub size: String, pub fs: String, pub mounts: Vec<String>, /** Removable, or on a bus things are plugged into. */ pub loose: bool, pub kind: String, pub part: String }

impl Row {
    pub fn title(&self) -> String { if self.label.trim().is_empty() { trf!("{} volume", "{} 卷", self.size.trim()) } else { self.label.trim().to_owned() } }
}

/// What a drive called `title` is remembered by. It's the same in both languages, also for those that are called by their size.
pub(crate) fn lasting(title: &str) -> String {
    match title.strip_suffix(" volume") { Some(s) if s.ends_with(['B', 'K', 'M', 'G', 'T', 'P']) && s.starts_with(|c: char| c.is_ascii_digit()) && !s.contains(' ') => format!("{s} 卷"), _ => title.to_owned() }
}

pub(crate) const LSBLK: [&str; 3] = ["lsblk", "-Ppno", "NAME,PKNAME,LABEL,SIZE,FSTYPE,MOUNTPOINTS,RM,HOTPLUG,TYPE,PARTTYPENAME,KNAME,UUID,SERIAL"];

pub(crate) fn rows(s: &str) -> Vec<Row> {
    s.lines().filter(|l| l.starts_with("NAME=\"")).map(|l| {
        let get = |k: &str| {
            let from = if l.starts_with(&format!("{k}=\"")) { k.len() + 2 } else { l.find(&format!(" {k}=\""))? + k.len() + 3 };
            l[from..].split('"').next()
        };
        let text = |k: &str| unescape(get(k).unwrap_or(""));
        Row {
            name: text("NAME"), parent: text("PKNAME"), label: text("LABEL"), size: text("SIZE"), fs: text("FSTYPE"), kind: text("TYPE"), part: text("PARTTYPENAME"),
            kernel: text("KNAME"), uuid: text("UUID"), serial: text("SERIAL"), seq: String::new(), tied: false,
            mounts: text("MOUNTPOINTS").split('\n').filter(|m| !m.is_empty()).map(str::to_owned).collect(), loose: get("RM") == Some("1") || get("HOTPLUG") == Some("1"),
        }
    }).collect()
}

/// Undoes lsblk's `\\xHH`, which it writes for each byte it won't print.
pub(crate) fn unescape(s: &str) -> String {
    let (b, mut out, mut i) = (s.as_bytes(), Vec::new(), 0);
    while i < b.len() {
        if b[i..].starts_with(b"\\x") && let Some(h) = s.get(i + 2..i + 4).and_then(|h| u8::from_str_radix(h, 16).ok()) { out.push(h); i += 4; } else { out.push(b[i]); i += 1; }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Undoes the kernel's `\040`, which it writes for spaces and the like in a list of mounts.
pub(crate) fn octal(s: &str) -> std::path::PathBuf {
    let (b, mut out, mut i) = (s.as_bytes(), Vec::new(), 0);
    while i < b.len() {
        if b[i] == b'\\' && let Some(c) = s.get(i + 1..i + 4).and_then(|o| u8::from_str_radix(o, 8).ok()) { out.push(c); i += 4; } else { out.push(b[i]); i += 1; }
    }
    <std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(out).into()
}

/// The drives there are, and what the kernel knows of them.
pub(crate) fn listing() -> Vec<Row> { call(&LSBLK).map(|r| listed(&r.1, Path::new("/"))).unwrap_or_default() }
fn listed(s: &str, root: &Path) -> Vec<Row> {
    let mut v = rows(s);
    tie(&mut v, root);
    v
}

/// Finds the loose drives that belong together with others. lsblk shows an array under one of its drives only, and the
/// mount of a btrfs on several at one of them. `root` is where /sys and /run are.
fn tie(v: &mut [Row], root: &Path) {
    let names: Vec<String> = v.iter().map(|r| r.kernel.trim_start_matches("/dev/").replace('/', "!")).collect();
    let at = |i: usize| root.join("sys/class/block").join(&names[i]);
    let word = |f: PathBuf| std::fs::read_to_string(f).ok().map(|s| s.trim().to_owned());
    let list = |d: PathBuf| std::fs::read_dir(d).ok()?.map(|e| e.ok().map(|e| e.file_name().to_string_lossy().into_owned())).collect::<Option<Vec<_>>>();
    let pools: Vec<Vec<String>> = std::fs::read_dir(root.join("sys/fs/btrfs")).into_iter().flatten().flatten().filter_map(|e| list(e.path().join("devices"))).collect();
    // Which one of a filesystem's devices it is. A copy of a whole stick says the same as the first.
    let sub = |i: usize| { let s = word(root.join("run/udev/data").join(format!("b{}", word(at(i).join("dev"))?)))?; s.lines().find_map(|l| l.strip_prefix("E:ID_FS_UUID_SUB=")).map(str::to_owned) };
    let index = |r: &Row| v.iter().position(|o| o.name == r.name);
    let loose: Vec<(usize, Vec<usize>)> = (0..v.len()).filter(|&i| v[i].loose && v[i].parent.is_empty()).map(|i| (i, on(v, &v[i].name).into_iter().filter_map(index).collect())).collect();
    let used = |i: usize| !v[i].mounts.is_empty() || pools.iter().any(|p| p.contains(&names[i])) || !loose.iter().any(|l| l.1.contains(&i)) || list(at(i).join("holders")).is_none_or(|h| !h.is_empty());
    let found: Vec<(usize, String, bool)> = loose.iter().map(|(top, all)| {
        let only = |n: &[String]| n.iter().all(|n| all.iter().any(|&i| names[i] == *n));
        let tied = all.iter().any(|&i| {
            let r = &v[i];
            if !list(at(i).join("holders")).is_some_and(|h| only(&h)) || r.kind != "part" && !list(at(i).join("slaves")).is_some_and(|s| only(&s)) { return true; }
            let mut pool = pools.iter().filter(|p| p.contains(&names[i])).peekable();
            if r.fs == "btrfs" && !r.mounts.is_empty() && pool.peek().is_none() || pool.any(|p| !only(p)) { return true; }
            if !matches!(&*r.fs, "btrfs" | "bcachefs" | "linux_raid_member") { return false; }
            r.uuid.is_empty() || (0..v.len()).any(|j| !all.contains(&j) && v[j].uuid == r.uuid && used(j) && sub(i).is_none_or(|s| sub(j) != Some(s)))
        });
        (*top, word(at(*top).join("diskseq")).unwrap_or_default(), tied)
    }).collect();
    for (i, seq, tied) in found { (v[i].seq, v[i].tied) = (seq, tied); }
}

/// Where drives are mounted for the user. The rest is the system's.
pub(crate) fn ours(m: &str) -> bool { m.starts_with("/run/media/") || m.starts_with("/media/") || m.starts_with("/mnt") }

/// A device and all that's on it, each after what it's on.
fn on<'a>(v: &'a [Row], name: &str) -> Vec<&'a Row> {
    let mut out: Vec<&Row> = v.iter().find(|r| r.name == name).into_iter().collect();
    let mut i = 0;
    while let Some(n) = out.get(i).map(|r| &r.name) {
        let more: Vec<&Row> = v.iter().filter(|r| r.parent == *n && !out.iter().any(|o| o.name == r.name)).collect();
        out.extend(more);
        i += 1;
    }
    out
}

/// The drive this is on, if it may be taken out. Never one the system uses, or one of several that belong together.
pub(crate) fn drive(v: &[Row], name: &str) -> Option<Drive> {
    let (mut up, mut tops, mut i) = (vec![name], vec![], 0);
    while let Some(&n) = up.get(i) {
        let above: Vec<&str> = v.iter().filter(|r| r.name == n && !r.parent.is_empty()).map(|r| r.parent.as_str()).collect();
        if above.is_empty() { tops.push(n); }
        for a in above { if !up.contains(&a) { up.push(a); } }
        i += 1;
    }
    let [top] = tops[..] else { return None };
    let all = on(v, top);
    // What else there may be, such as an array or a group of volumes, udisks can't close.
    if !all.first().is_some_and(|r| r.loose && !r.tied && matches!(&*r.kind, "disk" | "rom")) || !all[1..].iter().all(|r| matches!(&*r.kind, "part" | "crypt")) { return None; }
    if all.iter().any(|r| matches!(&*r.fs, "LVM2_member" | "zfs_member" | "bcache") || r.fs == "swap" && !r.mounts.is_empty() || !r.mounts.iter().all(|m| ours(m))) { return None; }
    Some(Drive { device: top.into(), id: id(v, top)?, mounts: all.iter().flat_map(|r| &r.mounts).map(PathBuf::from).collect() })
}

/// What tells this drive from another. Nothing if it isn't there.
fn id(v: &[Row], device: &str) -> Option<String> {
    let all = on(v, device);
    let top = all.first()?;
    if !top.seq.is_empty() { return Some(top.seq.clone()); }
    Some(std::iter::once(&top.serial).chain(all.iter().filter(|r| r.kind != "crypt").map(|r| &r.uuid)).map(|s| format!("{s}\n")).collect())
}

/// Why it stopped.
#[derive(Debug, PartialEq)]
enum Halt { Cancelled, Busy, Gone, Other(String) }
/// Runs a program. Whether it succeeded, and what it said.
type Run<'a> = &'a mut dyn FnMut(&[&str]) -> Result<(bool, String), Halt>;

/// udisks goes on with what it was asked for even if its program is killed. So that is always waited for, and it doesn't
/// end with us or by a key in our terminal either.
fn call(a: &[&str]) -> Result<(bool, String), Halt> {
    use std::os::unix::process::CommandExt;
    let mut c = Command::new(a[0]);
    c.args(&a[1..]).stdin(std::process::Stdio::null()).process_group(0);
    // Its words are looked at. lsblk needs to know the letters, though.
    if a[0] != LSBLK[0] { c.env("LC_ALL", "C"); }
    let o = c.output().map_err(|e| Halt::Other(if e.kind() == io::ErrorKind::NotFound { trf!("{} is not installed", "未安装 {}", a[0]) } else { e.to_string() }))?;
    Ok((o.status.success(), format!("{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))))
}

fn failed(said: &str) -> Halt {
    if said.contains("part of the same device is in use") { return Halt::Other(tr("Another card in the reader is in use", "读卡器中的其他卡正在使用").into()); }
    // The end may be in the system's language, since it's the daemon's.
    if ["DeviceBusy", "resource busy", "is busy", "in use", "资源忙", "目标忙"].iter().any(|b| said.contains(b)) { return Halt::Busy; }
    if said.contains("Error looking up object") { return Halt::Other(tr("Drive not found", "找不到驱动器").into()); }
    if said.contains("Error.NotAuthorized") { return Halt::Other(tr("Permission denied", "没有权限").into()); }
    // "Error …: GDBus.Error:org.freedesktop.UDisks2.Error.NotMounted: …"
    Halt::Other(said.trim().to_owned())
}
fn udisks(run: Run, what: &str, device: &str) -> Result<(), Halt> {
    let (ok, said) = run(&["udisksctl", what, "--no-user-interaction", "-b", device])?;
    if ok { Ok(()) } else { Err(failed(&said)) }
}
fn plain(e: &str) -> String { e.rsplit_once("UDisks2.Error.").and_then(|e| e.1.split_once(": ")).map_or(e, |e| e.1).to_owned() }

fn go_on(p: &Progress) -> Result<(), Halt> { if p.cancel.load(SeqCst) { Err(Halt::Cancelled) } else { Ok(()) } }
/// From here on it can't be cancelled.
fn settle(p: &Progress) -> Result<(), Halt> {
    p.settled.store(true, SeqCst);
    go_on(p).inspect_err(|_| p.settled.store(false, SeqCst))
}

/// Previews and the like let go of a file soon, so a busy one gets a moment. False if it wasn't mounted any more.
fn unmount_one(run: Run, p: &Progress, device: &str) -> Result<bool, Halt> {
    for wait in [100, 200, 400, 800, 0] {
        go_on(p)?;
        match udisks(run, "unmount", device) {
            Err(Halt::Busy) if wait > 0 => std::thread::sleep(Duration::from_millis(if cfg!(test) { 0 } else { wait })),
            Err(Halt::Other(e)) if e.contains("Error.NotMounted") => return Ok(false),
            r => return r.map(|()| true),
        }
    }
    Err(Halt::Busy)
}

fn tell(r: Result<(), Halt>, title: &str) -> Result<bool, String> {
    match r { Ok(()) => Ok(true), Err(Halt::Cancelled) => Ok(false), Err(Halt::Busy) => Err(trf!("“{title}” is in use", "“{title}”正在使用")), Err(Halt::Gone) => Err(tr("The drive was unplugged", "驱动器已拔出").into()), Err(Halt::Other(e)) => Err(plain(&e)) }
}

/// Mounts a drive and returns where.
pub fn mount(device: &str) -> Result<PathBuf, String> {
    // It may have been asked for twice.
    match udisks(&mut call, "mount", device) { Err(Halt::Other(e)) if e.contains("Error.AlreadyMounted") => {} r => drop(tell(r, device)?) }
    let s = call(&["lsblk", LSBLK[1], LSBLK[2], device]).map_or(String::new(), |r| r.1);
    rows(&s).into_iter().find(|r| r.name == device).and_then(|r| r.mounts.into_iter().next()).map(PathBuf::from).ok_or_else(|| tr("Mounted, but the location wasn't found", "挂载后没有找到位置").into())
}

static GOING: (Mutex<usize>, Condvar) = (Mutex::new(0), Condvar::new());
/// As long as there's one, `finish` waits.
pub struct Going(());
impl Going { #[allow(clippy::new_without_default)] pub fn new() -> Self { *GOING.0.lock().unwrap() += 1; Going(()) } }
impl Drop for Going { fn drop(&mut self) { *GOING.0.lock().unwrap() -= 1; GOING.1.notify_all(); } }
/// Waits until no drive is halfway, for the end of the program. Not forever, as udisks may hang.
pub fn finish() { drop(GOING.1.wait_timeout_while(GOING.0.lock().unwrap(), Duration::from_secs(60), |n| *n > 0)); }

/// `device` is a block device or a gvfs address, and `title` what it's called. `on` is the drive it was on when it was
/// chosen. False if it was cancelled, and then it's mounted again.
pub fn unmount(device: &str, title: &str, on: Option<&Drive>, p: &Progress) -> Result<bool, String> {
    if device.contains("://") { return crate::remote::unmount(device).map(|()| true); }
    unmount_by(&mut call, Path::new("/"), p, device, title, on)
}
fn unmount_by(run: Run, root: &Path, p: &Progress, device: &str, title: &str, on: Option<&Drive>) -> Result<bool, String> {
    let mut go = || {
        if let Some(d) = on && id(&listed(&run(&LSBLK)?.1, root), &d.device).as_ref() != Some(&d.id) { return Err(Halt::Gone); }
        let was = unmount_one(run, p, device)?;
        settle(p).inspect_err(|_| if was { udisks(run, "mount", device).ok(); })
    };
    tell(go(), title)
}

/// Unmounts everything on the drive, locks what's encrypted and turns it off. If one part won't, the others are mounted
/// again, but not once it was to be turned off. `title` is what was chosen on it. False if it was cancelled.
pub fn take_out(d: &Drive, title: &str, p: &Progress) -> Result<bool, String> { take_out_by(&mut call, Path::new("/"), p, d, title) }

/// Whether udisks can turn it off. Not if it's one of a reader's slots and another one is in use, since they only go off together.
fn turns_off(run: Run, v: &[Row], device: &str) -> Result<bool, Halt> {
    let mut ask = |by, what: &str, key: &str| match run(&["udisksctl", "info", by, what])? {
        (true, s) => s.lines().find_map(|l| l.trim().strip_prefix(key)).map(|v| v.trim().trim_matches('\'').to_owned()).ok_or_else(|| Halt::Other(tr("The state of the drive is unknown", "驱动器状态未知").into())),
        (_, s) => Err(failed(&s)),
    };
    let mut drive = |device: &str, key| { let d = ask("-b", device, "Drive:")?; ask("-p", d.trim_start_matches("/org/freedesktop/UDisks2/"), key) };
    match &*drive(device, "CanPowerOff:")? { "true" => {} "false" => return Ok(false), _ => return Err(Halt::Other(tr("The state of the drive is unknown", "驱动器状态未知").into())) }
    let mut others = v.iter().filter(|r| r.loose && r.parent.is_empty() && r.name != device && on(v, &r.name).iter().any(|r| !r.mounts.is_empty() || r.kind == "crypt")).peekable();
    if others.peek().is_none() { return Ok(true); }
    let own = drive(device, "SiblingId:").unwrap_or_default();
    Ok(own.is_empty() || !others.any(|r| drive(&r.name, "SiblingId:").is_ok_and(|s| s == own)))
}

fn take_out_by(run: Run, root: &Path, p: &Progress, d: &Drive, title: &str) -> Result<bool, String> {
    // By now another drive may have the name, or the system may use this one.
    let look = |run: Run| {
        let v = listed(&run(&LSBLK)?.1, root);
        if id(&v, &d.device).as_ref() != Some(&d.id) { return Err(Halt::Gone); }
        if drive(&v, &d.device).is_none() { Err(Halt::Busy) } else { Ok(v) }
    };
    let (mut about, mut done, mut asked) = (title.to_owned(), vec![], false);
    let mut go = || -> Result<(), Halt> {
        let v = look(run)?;
        let all = on(&v, &d.device);
        let (disc, off) = if all[0].kind == "rom" { (true, false) } else { (false, turns_off(run, &v, &d.device)?) };
        // One may be mounted in another.
        let mut mounts: Vec<(usize, &Row)> = all.iter().rev().flat_map(|r| r.mounts.iter().map(|m| (Path::new(m).components().count(), *r))).collect();
        mounts.sort_by_key(|m| std::cmp::Reverse(m.0));
        for (_, r) in mounts { about = r.title(); if unmount_one(run, p, &r.name)? { done.push(r.name.clone()); } }
        go_on(p)?;
        about = title.to_owned();
        // What's locked can't be opened again, so all has to be free before.
        let v = look(run)?;
        let all = on(&v, &d.device);
        if let Some(r) = all.iter().find(|r| !r.mounts.is_empty()) { about = r.title(); return Err(Halt::Busy); }
        settle(p)?;
        for r in all.iter().rev().filter(|r| r.kind == "crypt") {
            about = r.title();
            udisks(run, "lock", &r.parent).map_err(|e| match e { Halt::Other(e) if e.contains("Error") => Halt::Other(trf!("“{about}” couldn't be locked", "“{about}”无法锁定")), e => e })?;
        }
        (about, asked) = (title.to_owned(), true);
        if off { return udisks(run, "power-off", &d.device); }
        let e = match run(&["eject", "-m", "-M", &d.device]) { Ok((true, _)) => return Ok(()), Ok((_, said)) => failed(&said), Err(e) => e };
        // A card's reader has nothing to open, and nothing is left to do for it.
        if disc || e == Halt::Busy || on(&look(run)?, &d.device).iter().any(|r| !r.mounts.is_empty()) { Err(e) } else { Ok(()) }
    };
    let r = go();
    if r.is_ok() || r == Err(Halt::Gone) { return tell(r, title); }
    // Pulled out in the middle of it, maybe.
    let same = run(&LSBLK).map(|(_, s)| id(&listed(&s, root), &d.device).as_ref() == Some(&d.id));
    if same == Ok(false) && r != Err(Halt::Cancelled) { return tell(Err(Halt::Gone), title); }
    if same == Ok(true) && !asked { for d in done.iter().rev() { udisks(run, "mount", d).ok(); } }
    tell(r, &about)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// Name, what it's on, kind, type, where it's mounted, whether it's loose, and what its filesystem is known by.
    type Line = [&'static str; 7];
    fn line([name, parent, kind, fs, mounts, loose, uuid]: Line, now: &[&str]) -> String {
        let dev = |n: &str| if n.is_empty() { String::new() } else { format!("/dev/{n}") };
        let mounts: Vec<&str> = if now.is_empty() { vec![] } else { mounts.split(' ').filter(|m| now.contains(m)).collect() };
        format!("NAME=\"{}\" PKNAME=\"{}\" LABEL=\"{}\" SIZE=\"1G\" FSTYPE=\"{fs}\" MOUNTPOINTS=\"{}\" RM=\"{loose}\" HOTPLUG=\"{loose}\" TYPE=\"{kind}\" PARTTYPENAME=\"\" KNAME=\"{}\" UUID=\"{uuid}\" SERIAL=\"\"\n", dev(name), dev(parent), if fs.is_empty() { "" } else { name }, mounts.join("\\x0a"), dev(name))
    }
    const STICK: [Line; 3] = [["sdx", "", "disk", "", "", "1", ""], ["sdx1", "sdx", "part", "exfat", "/run/media/me/a", "1", "A"], ["sdx2", "sdx", "part", "vfat", "/run/media/me/b", "1", "B"]];
    const TWO: [Line; 5] = [["sdx", "", "disk", "", "", "1", ""], ["sdx1", "sdx", "part", "crypto_LUKS", "", "1", "A"], ["l1", "sdx1", "crypt", "ext4", "/run/media/me/a", "0", ""], ["sdx2", "sdx", "part", "crypto_LUKS", "", "1", "B"], ["l2", "sdx2", "crypt", "ext4", "/run/media/me/b", "0", ""]];

    /// A computer of files: what lsblk and the kernel say, with everything mounted at first.
    struct Fake { v: Vec<Line>, mounted: Vec<&'static str>, off: &'static str, root: tempfile::TempDir, p: Progress, log: Vec<String> }
    impl Fake {
        fn new(v: &[Line]) -> Self {
            let f = Fake { v: v.to_vec(), mounted: v.iter().flat_map(|l| l[4].split(' ')).filter(|m| !m.is_empty()).collect(), off: "true", root: tempfile::tempdir().unwrap(), p: Progress::default(), log: vec![] };
            for (i, l) in v.iter().enumerate() {
                for d in if l[2] == "part" { &["holders"][..] } else { &["holders", "slaves"] } { fs::create_dir_all(f.block(l[0]).join(d)).unwrap(); }
                fs::write(f.block(l[0]).join("dev"), format!("8:{i}\n")).unwrap();
                if l[1].is_empty() { fs::write(f.block(l[0]).join("diskseq"), format!("{}\n", i + 50)).unwrap(); } else if l[2] != "part" { f.hold(l[1], l[0]); }
            }
            f
        }
        fn block(&self, n: &str) -> PathBuf { self.root.path().join("sys/class/block").join(n) }
        fn hold(&self, below: &str, above: &str) { for p in [self.block(below).join("holders").join(above), self.block(above).join("slaves").join(below)] { fs::write(p, "").unwrap(); } }
        fn pool(&self, id: &str, of: &[&str]) { let d = self.root.path().join("sys/fs/btrfs").join(id).join("devices"); fs::create_dir_all(&d).unwrap(); for n in of { fs::write(d.join(n), "").unwrap(); } }
        fn sub(&self, n: &str, sub: &str) { let d = self.root.path().join("run/udev/data"); fs::create_dir_all(&d).unwrap(); fs::write(d.join(format!("b{}", fs::read_to_string(self.block(n).join("dev")).unwrap().trim())), format!("E:ID_FS_UUID=x\nE:ID_FS_UUID_SUB={sub}\n")).unwrap(); }
        fn says(&self) -> String { self.v.iter().map(|l| line(*l, &self.mounted)).collect() }
        fn drive(&self, n: &str) -> Option<Drive> { drive(&listed(&self.says(), self.root.path()), &format!("/dev/{n}")) }
        fn answer(&mut self, a: &[&str]) -> (bool, String) {
            let n = a.last().unwrap().trim_start_matches("/dev/");
            if a[0] == "lsblk" { return (true, self.says()); }
            if a[1] == "info" { return (true, if a[2] == "-b" { format!("/org/x:\n  org.freedesktop.UDisks2.Block:\n    Drive:   '/org/freedesktop/UDisks2/drives/{n}'\n") } else { let n = n.strip_prefix("drives/").unwrap(); format!("    CanPowerOff:   {}\n    SiblingId:    {}\n", self.off, if n.starts_with("card") { "/sys/devices/usb/reader" } else { n }) }); }
            self.log.push(format!("{} {n}", if a[0] == "eject" { a[0] } else { a[1] }));
            let l = self.v.iter().find(|l| l[0] == n).copied();
            match (a[1], l) {
                ("unmount", Some(l)) => match self.mounted.iter().position(|m| l[4].split(' ').any(|o| o == *m)) { Some(i) => drop(self.mounted.remove(i)), None => return no("NotMounted") },
                ("mount", Some(l)) => self.mounted.extend(l[4].split(' ').next()),
                ("lock", Some(_)) => { self.v.retain(|l| l[1] != n); fs::remove_dir_all(self.block(n).join("holders")).and_then(|()| fs::create_dir(self.block(n).join("holders"))).unwrap(); }
                (_, None) => return no("Failed"),
                _ => {}
            }
            (true, String::new())
        }
        /// Takes sdx out, or what else is first. `odd` answers what doesn't just succeed.
        fn go(&mut self, odd: impl FnMut(&mut Fake, &str) -> Option<(bool, String)>) -> (Result<bool, String>, String) { let d = self.drive(self.v[0][0]).unwrap(); self.go_for(&d, odd) }
        fn go_for(&mut self, d: &Drive, mut odd: impl FnMut(&mut Fake, &str) -> Option<(bool, String)>) -> (Result<bool, String>, String) {
            let (root, p) = (self.root.path().to_owned(), std::mem::take(&mut self.p));
            let r = take_out_by(&mut |a| {
                let s = format!("{} {}", if a[0] == "udisksctl" { a[1] } else { a[0] }, a.last().unwrap().trim_start_matches("/dev/"));
                if let Some(r) = odd(self, &s) { if a[0] != "lsblk" { self.log.push(s); } if self.p.cancel.load(SeqCst) { p.cancel.store(true, SeqCst); } return Ok(r); }
                let r = self.answer(a);
                if self.p.cancel.load(SeqCst) { p.cancel.store(true, SeqCst); }
                self.p.settled.store(p.settled.load(SeqCst), SeqCst);
                Ok(r)
            }, &root, &p, d, "x");
            (r, std::mem::take(&mut self.log).join(", "))
        }
    }
    fn no(s: &str) -> (bool, String) { (false, format!("Error x: GDBus.Error:org.freedesktop.UDisks2.Error.{s}: why")) }
    fn busy() -> Result<bool, String> { Err("“x”正在使用".into()) }

    #[test]
    fn a_drive_is_remembered_alike_in_both_languages() {
        if !qingqi_core::lang::in_english("drives::tests::a_drive_is_remembered_alike_in_both_languages") { return assert_eq!(lasting(&Row { size: "16G".into(), ..Row::default() }.title()), "16G 卷"); }
        assert_eq!(Row { size: " 1.8T".into(), ..Row::default() }.title(), "1.8T volume");
        assert_eq!(["16G volume", "1.8T volume", "My volume", "4 big volume", "volume", "USB"].map(lasting), ["16G 卷", "1.8T 卷", "My volume", "4 big volume", "volume", "USB"]);
    }
    #[test]
    fn a_whole_drive_goes() {
        assert_eq!(Fake::new(&STICK).go(|_, _| None), (Ok(true), "unmount sdx2, unmount sdx1, power-off sdx".into()));
        assert_eq!(Fake::new(&TWO).go(|_, _| None), (Ok(true), "unmount l2, unmount l1, lock sdx2, lock sdx1, power-off sdx".into()));
        // Mounted twice.
        let mut v = STICK;
        v[2][4] = "/run/media/me/b /mnt/b";
        assert_eq!(Fake::new(&v).go(|_, _| None).1, "unmount sdx2, unmount sdx1, unmount sdx2, power-off sdx");
        let disc = [["sr0", "", "rom", "iso9660", "/run/media/me/d", "1", "D"]];
        assert_eq!(Fake::new(&disc).go(|_, _| None), (Ok(true), "unmount sr0, eject sr0".into()));
        assert_eq!(Fake::new(&disc).go(|_, s| s.starts_with("eject").then(|| (false, "eject: unable to eject".into()))).0, Err("eject: unable to eject".into()));
        // One that can't be turned off, whose reader may have nothing to open.
        for opens in [true, false] {
            let mut f = Fake::new(&STICK);
            f.off = "false";
            assert_eq!(f.go(|_, s| (!opens && s.starts_with("eject")).then(|| (false, "eject: unable to eject".into()))), (Ok(true), "unmount sdx2, unmount sdx1, eject sdx".into()));
        }
    }

    #[test]
    fn a_reader_with_two_cards() {
        const CARDS: [Line; 5] = [["card1", "", "disk", "", "", "1", ""], ["card1p1", "card1", "part", "vfat", "/run/media/me/1", "1", "A"], ["card2", "", "disk", "", "", "1", ""], ["card2p1", "card2", "part", "vfat", "/run/media/me/2", "1", "B"], ["sdx", "", "disk", "vfat", "/run/media/me/x", "1", "C"]];
        // The other card is in use, so the reader stays on and this one can be taken out.
        let mut f = Fake::new(&CARDS);
        assert_eq!((f.go(|_, _| None), f.mounted.len()), ((Ok(true), "unmount card1p1, eject card1".into()), 2));
        f.mounted.retain(|m| *m != "/run/media/me/2");
        assert_eq!(f.go(|_, _| None), (Ok(true), "power-off card1".into()));
        // It came into use since.
        let r = Fake::new(&CARDS[..2]).go(|_, s| s.starts_with("power").then(|| (false, "Error: GDBus.Error:org.freedesktop.UDisks2.Error.DeviceBusy: A drive that is part of the same device is in use: Device /dev/card2p1 is mounted".into())));
        assert_eq!(r.0, Err("读卡器中的其他卡正在使用".into()));
        let r = Fake::new(&STICK).go(|_, s| s.starts_with("info").then(|| (false, "Error looking up object for device /dev/sdx".into())));
        assert_eq!(r, (Err("找不到驱动器".into()), "info sdx".into()));
    }

    #[test]
    fn the_deepest_is_unmounted_first() {
        let mut v = STICK;
        (v[1][4], v[2][4]) = ("/run/media/me/b/in/it", "/run/media/me/b");
        let mut f = Fake::new(&v);
        assert_eq!(f.go(|_, s| (s == "unmount sdx2").then(|| no("DeviceBusy"))), (Err("“sdx2”正在使用".into()), ["unmount sdx1", "unmount sdx2, unmount sdx2, unmount sdx2, unmount sdx2, unmount sdx2", "mount sdx1"].join(", ")));
        assert_eq!(f.go(|_, _| None).1, "unmount sdx1, unmount sdx2, power-off sdx");
        // And comes back last.
        let r = Fake::new(&v).go(|f, s| { if s == "unmount sdx2" { f.p.cancel.store(true, SeqCst); } None });
        assert_eq!(r, (Ok(false), "unmount sdx1, unmount sdx2, mount sdx2, mount sdx1".into()));
    }

    #[test]
    fn what_stops_it() {
        // In use: the other part comes back, and nothing is turned off.
        let mut f = Fake::new(&STICK);
        let (r, log) = f.go(|_, s| (s == "unmount sdx1").then(|| no("DeviceBusy")));
        assert!(r == Err("“sdx1”正在使用".into()) && log.ends_with("unmount sdx1, mount sdx2") && !log.contains("power") && f.mounted.len() == 2, "{log}");
        // Only for a moment.
        let mut n = 0;
        assert_eq!(Fake::new(&STICK).go(|_, s| (s == "unmount sdx1" && n < 3).then(|| { n += 1; no("DeviceBusy") })).0, Ok(true));
        // Someone else was faster.
        assert_eq!(Fake::new(&STICK).go(|f, s| s.starts_with("unmount").then(|| { f.mounted.clear(); no("NotMounted") })).0, Ok(true));
        // Someone mounted it again.
        assert_eq!(Fake::new(&STICK).go(|f, s| { if s == "unmount sdx1" { f.mounted.push("/run/media/me/b"); } None }).0, Err("“sdx2”正在使用".into()));
        // There's no telling whether it can be turned off, so nothing is touched.
        let mut f = Fake::new(&STICK);
        f.off = "";
        assert_eq!(f.go(|_, _| None), (Err("驱动器状态未知".into()), String::new()));
        let mut f = Fake::new(&STICK);
        let (d, root) = (f.drive("sdx").unwrap(), f.root.path().to_owned());
        assert_eq!(take_out_by(&mut |a| if a[0] == "lsblk" { Ok(f.answer(a)) } else { Err(Halt::Other("未安装 udisksctl".into())) }, &root, &Progress::default(), &d, "x"), Err("未安装 udisksctl".into()));
        // Pulled out in the middle.
        let r = Fake::new(&STICK).go(|f, s| (s == "unmount sdx1").then(|| { f.v.clear(); no("Failed") }));
        assert_eq!(r, (Err("驱动器已拔出".into()), "unmount sdx2, unmount sdx1".into()));
    }

    #[test]
    fn once_it_is_turned_off_theres_no_way_back() {
        // Cancelled while it's being turned off, which comes too late.
        let mut f = Fake::new(&STICK);
        let r = f.go(|f, s| { if s.starts_with("power") { f.p.cancel.store(true, SeqCst); } None });
        assert_eq!((r, f.p.settled.load(SeqCst)), ((Ok(true), "unmount sdx2, unmount sdx1, power-off sdx".into()), true));
        // It fails: that's no success, nothing is ejected instead, and nothing is mounted again.
        let open = "Error powering off drive: GDBus.Error:org.freedesktop.UDisks2.Error.Failed: Error opening /dev/sdx: ";
        for (said, r) in [(no("DeviceBusy").1, busy()), (format!("{open}Device or resource busy"), busy()), (format!("{open}设备或资源忙"), busy()), (no("NotAuthorized").1, Err("没有权限".into())), (no("Failed").1, Err("why".into()))] {
            for cancel in [false, true] {
                let went = Fake::new(&STICK).go(|f, s| s.starts_with("power").then(|| { f.p.cancel.store(cancel, SeqCst); (false, said.clone()) }));
                assert_eq!(went, (r.clone(), "unmount sdx2, unmount sdx1, power-off sdx".into()));
            }
        }
        // One that can't be turned off but is in use isn't ready either, nor if something is mounted.
        for said in ["eject: Device or resource busy", "eject: unable to eject"] {
            let mut f = Fake::new(&STICK);
            f.off = "false";
            assert!(f.go(|f, s| s.starts_with("eject").then(|| { f.mounted.push("/run/media/me/a"); (false, said.into()) })).0.is_err());
        }
    }

    #[test]
    fn cancelled_all_is_as_before() {
        // During each step before it's turned off. What's going on then is waited for and taken back too.
        for (at, log) in [("lsblk", ""), ("info", ""), ("unmount sdx2", "unmount sdx2, mount sdx2"), ("unmount sdx1", "unmount sdx2, unmount sdx1, mount sdx1, mount sdx2")] {
            let mut f = Fake::new(&STICK);
            let r = f.go(|f, s| { if s.starts_with(at) { f.p.cancel.store(true, SeqCst); } None });
            assert_eq!((r, f.mounted.len(), f.p.settled.load(SeqCst)), ((Ok(false), log.into()), 2, false), "{at}");
        }
        // While it waits for one in use.
        assert_eq!(Fake::new(&STICK).go(|f, s| (s == "unmount sdx1").then(|| { f.p.cancel.store(true, SeqCst); no("DeviceBusy") })), (Ok(false), "unmount sdx2, unmount sdx1, mount sdx2".into()));
        // The same for a single one.
        let mut f = Fake::new(&STICK);
        let (root, p, d) = (f.root.path().to_owned(), Progress::default(), f.drive("sdx"));
        assert_eq!(unmount_by(&mut |a| { if a[1] == "unmount" { p.cancel.store(true, SeqCst); } Ok(f.answer(a)) }, &root, &p, "/dev/sdx1", "x", d.as_ref()), Ok(false));
        assert_eq!((f.log.join(", ").as_str(), f.mounted.len()), ("unmount sdx1, mount sdx1", 2));
    }

    #[test]
    fn another_stick_with_the_name_stays() {
        let mut f = Fake::new(&STICK);
        let d = f.drive("sdx").unwrap();
        assert_eq!(d.id, "50");
        fs::write(f.block("sdx/diskseq"), "51\n").unwrap();
        assert_eq!(f.go_for(&d, |_, _| None), (Err("驱动器已拔出".into()), String::new()));
        let root = f.root.path().to_owned();
        assert_eq!(unmount_by(&mut |a| Ok(f.answer(a)), &root, &Progress::default(), "/dev/sdx1", "x", Some(&d)), Err("驱动器已拔出".into()));
        assert!(f.log.is_empty());
        // It came in the middle, so it isn't touched, not even to mount things again.
        let mut f = Fake::new(&STICK);
        let r = f.go(|f, s| { if s == "unmount sdx2" { fs::write(f.block("sdx/diskseq"), "51").unwrap(); f.p.cancel.store(true, SeqCst); } None });
        assert_eq!(r, (Ok(false), "unmount sdx2".into()));
        // An older kernel doesn't number them.
        let mut f = Fake::new(&STICK);
        fs::remove_file(f.block("sdx/diskseq")).unwrap();
        let d = f.drive("sdx").unwrap();
        f.v[2][6] = "C";
        assert_eq!(f.go_for(&d, |_, _| None).0, Err("驱动器已拔出".into()));
        f.v[2][6] = "B";
        assert_eq!(f.go_for(&d, |_, _| None).0, Ok(true));
    }

    #[test]
    fn nothing_is_locked_before_all_is_free() {
        // One is held by something that isn't mounted, or mounted again by then.
        let r = Fake::new(&TWO).go(|f, s| { if s == "unmount l1" { fs::write(f.block("l1/holders/dm-9"), "").unwrap(); } None });
        assert_eq!(r, (busy(), "unmount l2, unmount l1, mount l1, mount l2".into()));
        let r = Fake::new(&TWO).go(|f, s| { if s == "unmount l1" { f.mounted.push("/run/media/me/b"); } None });
        assert_eq!((r.0, r.1.contains("lock")), (Err("“l2”正在使用".into()), false));
        // Locking fails all the same.
        for (why, says) in [("Failed", "“l1”无法锁定"), ("DeviceBusy", "“l1”正在使用"), ("NotAuthorized", "没有权限")] {
            let r = Fake::new(&TWO).go(|_, s| (s == "lock sdx1").then(|| no(why)));
            assert!(r.0 == Err(says.into()) && r.1.contains("lock sdx1, mount l1") && !r.1.contains("power"), "{r:?}");
        }
    }

    #[test]
    fn the_systems_drives_stay() {
        let with = |m: &'static str, fs| { let mut f = Fake::new(&[&STICK[..], &[["sdx3", "sdx", "part", fs, m, "1", "C"]]].concat()); (f.drive("sdx1").is_some(), f.v.pop()).0 };
        assert!(with("", "ext4") && with("/run/media/me/c", "ext4") && with("", "swap"));
        for m in ["/", "/boot", "/efi", "/home", "/home /", "/run/media/me/c /var"] { assert!(!with(m, "ext4"), "{m}"); }
        assert!(!with("[SWAP]", "swap"));
        // What's on it counts too, and running it anyway does nothing.
        let mut f = Fake::new(&TWO);
        let d = f.drive("sdx").unwrap();
        (f.v[2][4], f.mounted) = ("/", vec!["/"]);
        assert_eq!((f.drive("sdx1"), f.go_for(&d, |_, _| None)), (None, (busy(), String::new())));
        // Built in.
        let mut v = STICK;
        for l in &mut v { l[5] = "0"; }
        assert_eq!(Fake::new(&v).drive("sdx1"), None);
        assert_eq!(Fake::new(&STICK).drive("sdx2"), Some(Drive { device: "/dev/sdx".into(), id: "50".into(), mounts: vec!["/run/media/me/a".into(), "/run/media/me/b".into()] }));
    }

    #[test]
    fn drives_that_belong_together_stay() {
        const INNER: Line = ["nvme0n1", "", "disk", "", "", "0", ""];
        // Half of an array, which lsblk shows on the other half, and a partition that isn't in it.
        for (kind, fs) in [("raid1", "linux_raid_member"), ("lvm", "LVM2_member"), ("dm", ""), ("disk", "bcache"), ("crypt", "ext4")] {
            let f = Fake::new(&[STICK[0], STICK[1], ["sdx2", "sdx", "part", fs, "", "1", "R"], INNER, ["nvme0n1p1", "nvme0n1", "part", fs, "", "0", "R"], ["md0", "nvme0n1p1", kind, "ext4", "/mnt/m", "0", "M"]]);
            f.hold("sdx2", "md0");
            assert_eq!((f.drive("sdx1"), f.drive("sdx2")), (None, None), "{kind}");
        }
        // The same if it's shown on this half.
        let f = Fake::new(&[STICK[0], ["sdx1", "sdx", "part", "", "", "1", ""], ["l", "sdx1", "crypt", "ext4", "/mnt/m", "0", "M"], INNER]);
        assert!(f.drive("sdx").is_some());
        f.hold("nvme0n1", "l");
        assert_eq!(f.drive("sdx"), None);

        // A btrfs on several, mounted at one of them.
        let two = |b: &'static str, loose, fs| Fake::new(&[STICK[0], ["sdx1", "sdx", "part", fs, "", "1", "P"], ["sdy", "", "disk", "", "", loose, ""], ["sdy1", "sdy", "part", fs, b, loose, "P"]]);
        let f = two("/mnt/p", "1", "btrfs");
        f.pool("P", &["sdx1", "sdy1"]);
        assert_eq!((f.drive("sdx"), f.drive("sdy")), (None, None));
        // One of it that isn't there for the kernel yet.
        for (at, loose, goes) in [("/mnt/p", "1", false), ("", "0", false), ("", "1", true)] {
            for fs in ["btrfs", "bcachefs", "linux_raid_member"] {
                let f = two(at, loose, fs);
                if !at.is_empty() { f.pool("P", &["sdy1"]); }
                assert_eq!(f.drive("sdx").is_some(), goes, "{at} {loose} {fs}");
                (f.sub("sdx1", "1"), f.sub("sdy1", "2"));
                assert_eq!(f.drive("sdx").is_some(), goes);
                // A copy of the whole stick.
                f.sub("sdy1", "1");
                assert!(f.drive("sdx").is_some());
            }
        }
        // Other types are on one device each, so one with the same id is a copy.
        let f = two("/mnt/p", "1", "ext4");
        assert!(f.drive("sdx").is_some() && f.drive("sdy").is_some());
        // All of it on this one.
        let f = Fake::new(&[STICK[0], ["sdx1", "sdx", "part", "btrfs", "/mnt/p", "1", "P"], ["sdx2", "sdx", "part", "btrfs", "", "1", "P"]]);
        // Mounted, but the kernel doesn't say on what.
        assert_eq!(f.drive("sdx"), None);
        f.pool("P", &["sdx1", "sdx2"]);
        assert!(f.drive("sdx").is_some());
        fs::remove_dir_all(f.block("sdx1/holders")).unwrap();
        assert_eq!(f.drive("sdx"), None);
    }

    #[test]
    fn the_end_waits_for_a_drive_halfway() {
        let (going, done) = (Going::new(), std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)));
        let d = done.clone();
        std::thread::spawn(move || { std::thread::sleep(Duration::from_millis(50)); d.store(true, SeqCst); drop(going); });
        finish();
        assert!(done.load(SeqCst));
        // Its program lives on when the job is cancelled, and is a group of its own.
        assert_eq!(call(&["sh", "-c", "echo $LC_ALL; ps -o pgid= -p $$ | tr -d ' ' | grep -qx $$ && echo own"]).unwrap().1.split_whitespace().collect::<Vec<_>>(), ["C", "own"]);
        assert_eq!(call(&["no-such-program"]), Err(Halt::Other("未安装 no-such-program".into())));
    }
}

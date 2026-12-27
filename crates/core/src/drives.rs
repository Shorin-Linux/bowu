//! Drives as lsblk tells of them, and making a whole one ready to be pulled out.

use std::io;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use crate::ops::Progress;
use crate::process;

/// A drive that can be taken out, and where anything on it is mounted.
#[derive(Clone, Debug, PartialEq)]
pub struct Drive { pub device: String, pub mounts: Vec<PathBuf> }

/// A line of lsblk: a drive, a partition, or what an encrypted one holds.
#[derive(Default, Debug)]
pub(crate) struct Row { pub name: String, pub parent: String, pub label: String, pub size: String, pub fs: String, pub mounts: Vec<String>, /** Removable, or on a bus things are plugged into. */ pub loose: bool, pub kind: String, pub bus: String, pub part: String }

impl Row {
    pub fn title(&self) -> String { if self.label.trim().is_empty() { format!("{} 卷", self.size.trim()) } else { self.label.trim().to_owned() } }
}

pub(crate) const LSBLK: [&str; 3] = ["lsblk", "-Ppno", "NAME,PKNAME,LABEL,SIZE,FSTYPE,MOUNTPOINTS,RM,HOTPLUG,TYPE,TRAN,PARTTYPENAME"];

pub(crate) fn rows(s: &str) -> Vec<Row> {
    s.lines().filter(|l| l.starts_with("NAME=\"")).map(|l| {
        let get = |k: &str| {
            let from = if l.starts_with(&format!("{k}=\"")) { k.len() + 2 } else { l.find(&format!(" {k}=\""))? + k.len() + 3 };
            l[from..].split('"').next()
        };
        let text = |k: &str| unescape(get(k).unwrap_or(""));
        Row {
            name: text("NAME"), parent: text("PKNAME"), label: text("LABEL"), size: text("SIZE"), fs: text("FSTYPE"), kind: text("TYPE"), bus: text("TRAN"), part: text("PARTTYPENAME"),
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
    if !all.first().is_some_and(|r| r.loose && matches!(&*r.kind, "disk" | "rom")) || all.iter().any(|r| r.fs == "swap" && !r.mounts.is_empty() || !r.mounts.iter().all(|m| ours(m))) { return None; }
    Some(Drive { device: top.into(), mounts: all.iter().flat_map(|r| &r.mounts).map(PathBuf::from).collect() })
}

/// Why it stopped.
#[derive(Debug, PartialEq)]
enum Halt { Cancelled, Busy, Other(String) }
/// Runs a program. Whether it succeeded, and what it said.
type Run<'a> = &'a mut dyn FnMut(&[&str]) -> Result<(bool, String), Halt>;

fn runner(p: &Progress) -> impl FnMut(&[&str]) -> Result<(bool, String), Halt> {
    move |a| {
        // Mounting again what was unmounted comes after that.
        let own = Progress::default();
        let p = if a[1] == "mount" { &own } else { p };
        if p.cancel.load(Relaxed) { return Err(Halt::Cancelled); }
        let r = process::run(Command::new(a[0]).args(&a[1..]), "", p, |_| (), |_| ());
        if p.cancel.load(Relaxed) { return Err(Halt::Cancelled); }
        r.map_err(|e| Halt::Other(if e.kind() == io::ErrorKind::NotFound { format!("未安装 {}", a[0]) } else { e.to_string() }))
    }
}

fn udisks(run: Run, what: &str, device: &str) -> Result<(), Halt> {
    let (ok, said) = run(&["udisksctl", what, "--no-user-interaction", "-b", device])?;
    if ok { return Ok(()); }
    if said.contains("DeviceBusy") || said.contains("target is busy") { return Err(Halt::Busy); }
    // "Error …: GDBus.Error:org.freedesktop.UDisks2.Error.NotMounted: …"
    Err(Halt::Other(said.trim().to_owned()))
}
fn plain(e: &str) -> String { e.rsplit_once("UDisks2.Error.").and_then(|e| e.1.split_once(": ")).map_or(e, |e| e.1).to_owned() }

/// Previews and the like let go of a file soon, so a busy one gets a moment.
fn unmount_one(run: Run, device: &str) -> Result<(), Halt> {
    for wait in [100, 200, 400, 800, 0] {
        match udisks(run, "unmount", device) {
            Err(Halt::Busy) if wait > 0 => std::thread::sleep(Duration::from_millis(if cfg!(test) { 0 } else { wait })),
            Err(Halt::Other(e)) if e.contains("Error.NotMounted") => return Ok(()),
            r => return r,
        }
    }
    Err(Halt::Busy)
}

fn tell(r: Result<(), Halt>, title: &str) -> Result<bool, String> {
    match r { Ok(()) => Ok(true), Err(Halt::Cancelled) => Ok(false), Err(Halt::Busy) => Err(format!("“{title}”正在使用")), Err(Halt::Other(e)) => Err(plain(&e)) }
}

/// Mounts a drive and returns where.
pub fn mount(device: &str) -> Result<PathBuf, String> {
    let p = Progress::default();
    let mut run = runner(&p);
    // It may have been asked for twice.
    match udisks(&mut run, "mount", device) { Err(Halt::Other(e)) if e.contains("Error.AlreadyMounted") => {} r => drop(tell(r, device)?) }
    let s = run(&["lsblk", LSBLK[1], LSBLK[2], device]).map_or(String::new(), |r| r.1);
    rows(&s).into_iter().find(|r| r.name == device).and_then(|r| r.mounts.into_iter().next()).map(PathBuf::from).ok_or_else(|| "挂载后没有找到位置".into())
}

/// `device` is a block device or a gvfs address, and `title` what it's called. False if it was cancelled.
pub fn unmount(device: &str, title: &str, p: &Progress) -> Result<bool, String> {
    if device.contains("://") { return crate::remote::unmount(device).map(|()| true); }
    tell(unmount_one(&mut runner(p), device), title)
}

/// Unmounts everything on the drive, locks what's encrypted and turns it off. If one part won't, the others are mounted
/// again. `key` is a place on it, which tells whether it's still the same drive. False if it was cancelled.
pub fn take_out(device: &str, key: &str, p: &Progress) -> Result<bool, String> { take_out_by(&mut runner(p), device, key) }

const GONE: &str = "驱动器已拔出";

fn take_out_by(run: Run, device: &str, key: &str) -> Result<bool, String> {
    let v = match run(&LSBLK) { Ok((_, s)) => rows(&s), Err(e) => return tell(Err(e), "") };
    // By now another drive may have the name, or the system may use this one.
    let Some(place) = crate::places::from_rows(&v).into_iter().find(|p| p.key() == key && p.drive.as_ref().is_some_and(|d| d.device == device)) else { return Err(GONE.into()) };
    let all = on(&v, device);
    let (mut title, mut done, mut out) = (place.label, vec![], false);
    let mut go = || -> Result<(), Halt> {
        for r in all.iter().rev() {
            for _ in &r.mounts { title = r.title(); unmount_one(run, &r.name)?; done.push(r.name.as_str()); }
        }
        for r in all.iter().rev().filter(|r| r.fs == "crypto_LUKS" && v.iter().any(|c| c.parent == r.name)) { title = r.title(); udisks(run, "lock", &r.name)?; }
        out = true;
        let (top, eject) = (all[0], ["eject", "-m", "-M", device]);
        if top.kind == "rom" { let (ok, said) = run(&eject)?; return if ok { Ok(()) } else { Err(Halt::Other(said.trim().to_owned())) }; }
        // A card in a reader of its own can't be turned off, and nothing is left to do for it.
        if top.bus != "usb" { run(&eject).ok(); return Ok(()); }
        match udisks(run, "power-off", device) {
            Err(Halt::Other(e)) if !run(&eject).is_ok_and(|r| r.0) => Err(Halt::Other(e)),
            Err(Halt::Other(_)) => Ok(()),
            r => r,
        }
    };
    let r = go();
    if r.is_ok() { return Ok(true); }
    // Pulled out in the middle of it.
    if matches!(r, Err(Halt::Other(_))) && run(&LSBLK).is_ok_and(|(_, s)| !s.is_empty() && !rows(&s).iter().any(|r| r.name == device)) { return if out { Ok(true) } else { Err(GONE.into()) }; }
    for d in done { udisks(run, "mount", d).ok(); }
    tell(r, &title)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Name, what it's on, kind, type, where it's mounted, whether it's loose, and the bus.
    fn line([name, parent, kind, fs, mounts, loose, bus]: [&str; 7]) -> String { format!("NAME=\"/dev/{name}\" PKNAME=\"{}\" LABEL=\"{}\" SIZE=\"1G\" FSTYPE=\"{fs}\" MOUNTPOINTS=\"{mounts}\" RM=\"{loose}\" HOTPLUG=\"{loose}\" TYPE=\"{kind}\" TRAN=\"{bus}\" PARTTYPENAME=\"\"\n", if parent.is_empty() { String::new() } else { format!("/dev/{parent}") }, if fs.is_empty() { "" } else { name }) }
    fn stick() -> String { [["sdx", "", "disk", "", "", "1", "usb"], ["sdx1", "sdx", "part", "exfat", "/run/media/me/a", "1", ""], ["sdx2", "sdx", "part", "vfat", "/run/media/me/b", "1", ""]].map(line).concat() }
    /// What's run for a drive like this. `odd` answers what doesn't just succeed.
    fn runs(disks: &str, device: &str, key: &str, mut odd: impl FnMut(&str) -> Option<Result<(bool, String), Halt>>) -> (Result<bool, String>, Vec<String>) {
        let mut log = vec![];
        let r = take_out_by(&mut |a| {
            let s = a.iter().filter(|a| !a.starts_with('-')).map(|a| a.trim_start_matches("/dev/")).collect::<Vec<_>>().join(" ").replace("udisksctl ", "");
            if a[0] != "lsblk" { log.push(s.clone()); }
            odd(&s).unwrap_or_else(|| Ok((true, if a[0] == "lsblk" { disks.into() } else { String::new() })))
        }, device, key);
        (r, log)
    }
    fn no(s: &str) -> Option<Result<(bool, String), Halt>> { Some(Ok((false, format!("Error x: GDBus.Error:org.freedesktop.UDisks2.Error.{s}: why")))) }

    #[test]
    fn a_whole_drive_goes() {
        let (r, log) = runs(&stick(), "/dev/sdx", "drive:sdx1", |_| None);
        assert_eq!((r, log.join(", ").as_str()), (Ok(true), "unmount sdx2, unmount sdx1, power-off sdx"));
        // Something encrypted, and something mounted twice.
        let s = [["sdx", "", "disk", "", "", "1", "usb"], ["sdx1", "sdx", "part", "crypto_LUKS", "", "1", ""], ["mapper/l", "sdx1", "crypt", "ext4", "/run/media/me/l\\x0a/mnt/l", "0", ""], ["sdx2", "sdx", "part", "crypto_LUKS", "", "1", ""]].map(line).concat();
        let (r, log) = runs(&s, "/dev/sdx", "drive:mapper/l", |_| None);
        assert_eq!((r, log.join(", ").as_str()), (Ok(true), "unmount mapper/l, unmount mapper/l, lock sdx1, power-off sdx"));
        let disc = line(["sr0", "", "rom", "iso9660", "/run/media/me/d", "1", "sata"]);
        assert_eq!(runs(&disc, "/dev/sr0", "drive:sr0", |_| None).1, ["unmount sr0", "eject sr0"]);
        // A card, whose reader has nothing to turn off or open.
        let card = [["mmcblk0", "", "disk", "", "", "1", "mmc"], ["mmcblk0p1", "mmcblk0", "part", "vfat", "", "1", ""]].map(line).concat();
        assert_eq!(runs(&card, "/dev/mmcblk0", "drive:mmcblk0p1", |s| s.starts_with("eject").then(|| Err(Halt::Other("x".into())))), (Ok(true), vec!["eject mmcblk0".into()]));
    }

    #[test]
    fn what_stops_it() {
        // In use: the other part comes back, and nothing is turned off.
        let (r, log) = runs(&stick(), "/dev/sdx", "drive:sdx1", |s| (s == "unmount sdx1").then(|| no("DeviceBusy").unwrap()));
        assert_eq!((r, log.last().unwrap().as_str(), log.iter().any(|l| l.contains("power") || l.contains("eject"))), (Err("“sdx1”正在使用".into()), "mount sdx2", false));
        // Only for a moment.
        let mut n = 0;
        assert_eq!(runs(&stick(), "/dev/sdx", "drive:sdx1", |s| if s == "unmount sdx1" && n < 3 { n += 1; no("DeviceBusy") } else { None }).0, Ok(true));
        // Someone else was faster.
        assert_eq!(runs(&stick(), "/dev/sdx", "drive:sdx1", |s| if s.starts_with("unmount") { no("NotMounted") } else { None }).0, Ok(true));
        // It can't be turned off, and maybe not ejected either.
        assert_eq!(runs(&stick(), "/dev/sdx", "drive:sdx1", |s| if s.starts_with("power") { no("Failed") } else { None }).0, Ok(true));
        let (r, log) = runs(&stick(), "/dev/sdx", "drive:sdx1", |s| if s.starts_with("power") || s.starts_with("eject") { no("NotAuthorized") } else { None });
        assert_eq!((r, &log[log.len() - 2..]), (Err("why".into()), &["mount sdx2".to_owned(), "mount sdx1".into()][..]));
        // In use all of a sudden: it isn't ejected instead.
        assert!(!runs(&stick(), "/dev/sdx", "drive:sdx1", |s| if s.starts_with("power") { no("DeviceBusy") } else { None }).1.iter().any(|l| l.starts_with("eject")));
        assert_eq!(runs(&stick(), "/dev/sdx", "drive:sdx1", |s| (s == "unmount sdx1").then_some(Err(Halt::Cancelled))).0, Ok(false));
        assert_eq!(runs(&stick(), "/dev/sdx", "drive:sdx1", |s| (s != "lsblk" && !s.starts_with("lsblk")).then(|| Err(Halt::Other("未安装 udisksctl".into())))).0, Err("未安装 udisksctl".into()));
        // Pulled out: before it began, and in the middle.
        assert_eq!(runs(&stick(), "/dev/sdx", "drive:other", |_| None), (Err(GONE.into()), vec![]));
        let mut n = 0;
        let (r, log) = runs(&stick(), "/dev/sdx", "drive:sdx1", |s| if s.starts_with("lsblk") { n += 1; (n > 1).then(|| Ok((true, line(["nvme0n1", "", "disk", "", "", "0", "nvme"])))) } else if s.ends_with("sdx1") { no("Failed") } else { None });
        assert_eq!((r, log), (Err(GONE.into()), vec!["unmount sdx2".into(), "unmount sdx1".into()]));
    }

    #[test]
    fn the_systems_drives_stay() {
        let with = |m: &str, fs: &str| { let v = rows(&(stick() + &line(["sdx3", "sdx", "part", fs, m, "1", ""]))); drive(&v, "/dev/sdx1").is_some() };
        assert!(with("", "ext4") && with("/run/media/me/c", "ext4") && with("", "swap"));
        for m in ["/", "/boot", "/efi", "/home", "/home\\x0a/", "/run/media/me/c\\x0a/var"] { assert!(!with(m, "ext4"), "{m}"); }
        assert!(!with("[SWAP]", "swap"));
        // What's on it counts too, and running it anyway does nothing.
        let s = stick() + &line(["sdx3", "sdx", "part", "crypto_LUKS", "", "1", ""]) + &line(["mapper/root", "sdx3", "crypt", "ext4", "/", "0", ""]);
        assert_eq!((drive(&rows(&s), "/dev/sdx1"), runs(&s, "/dev/sdx", "drive:sdx1", |_| None).1.len()), (None, 0));
        // Built in, or spread over two.
        let v = rows(&[["sdy", "", "disk", "", "", "0", "sata"], ["sdy1", "sdy", "part", "ext4", "/mnt/y", "0", ""], ["sdx", "", "disk", "", "", "1", "usb"], ["md0", "sdy", "raid1", "ext4", "/mnt/m", "0", ""], ["md0", "sdx", "raid1", "ext4", "/mnt/m", "0", ""]].map(line).concat());
        assert_eq!((drive(&v, "/dev/sdy1"), drive(&v, "/dev/md0")), (None, None));
        assert_eq!(drive(&rows(&stick()), "/dev/sdx2"), Some(Drive { device: "/dev/sdx".into(), mounts: vec!["/run/media/me/a".into(), "/run/media/me/b".into()] }));
    }
}

//! Getting files onto the disk itself. `write` only fills memory, and the disk gets it whenever it can: a slow stick
//! would still be busy minutes after everything is "copied", and what goes wrong then is told to nobody who doesn't ask.

use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, IntoRawFd};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::time::{Duration, Instant};

use crate::ops::Progress;

const MB: u64 = 1 << 20;
/// How much may be on its way to the disk, in what it writes in about half a second. Waiting for that can't be broken off.
const ROOM: (u64, u64) = (2 * MB, 64 * MB);
/// What making a file costs besides its bytes, roughly.
const FILE: u64 = 64 << 10;
/// Files from this size on are out of the memory again once they're written.
const LARGE: u64 = 256 * MB;
/// As if this much had been written.
const ALL: u64 = 2048 * MB;

/// What's made sure of together.
#[derive(Default)]
struct Batch { cost: u64, bytes: u64, made: Vec<PathBuf> }

/// A place files are written to, and what isn't known to be on its disk yet.
pub(crate) struct Disk<'a> {
    p: &'a Progress,
    /// Whether `p` hears how far it is.
    counts: bool,
    /// The folder, open since before anything was written: the kernel tells of an error once for each time a file is opened.
    top: Option<File>,
    /// Served by a program. What it was given it may still hold back, so it has to be asked.
    fuse: bool,
    /// Over the network and the like: only asking for each file on its own tells anything.
    each: bool,
    room: u64,
    /// What's there so far. Sticks take the first bit fast and get slow then, so how much may be on its way only grows with this.
    there: u64,
    /// How much `cost` is saved up before the disk is made to write it. Asking for every small file takes ages on a stick.
    limit: u64,
    now: Batch,
    /// The one before, on its way to the disk while the next is filled.
    before: Option<(Batch, Answer, Instant)>,
    cloned: bool,
    /// How many batches were sent, how many are there, and whether one was lost.
    pub sent: u32,
    pub safe: u32,
    pub lost: bool,
    until: Option<Instant>,
    buf: Vec<u8>,
}

/// What kind of file system `f` is on, and what that is on. By the mount's number, as btrfs gives files other ones than its mounts.
fn mounted(f: &File) -> Option<(String, String)> {
    let i = fs::read_to_string(format!("/proc/self/fdinfo/{}", f.as_raw_fd())).ok()?;
    mount(&fs::read_to_string("/proc/self/mountinfo").ok()?, i.lines().find_map(|l| l.strip_prefix("mnt_id:"))?.trim())
}
fn mount(all: &str, id: &str) -> Option<(String, String)> {
    let mut w = all.lines().find(|l| l.split(' ').next() == Some(id))?.split_once(" - ")?.1.split(' ');
    Some((w.next()?.into(), w.next()?.into()))
}
/// Whether that's a solid disk inside the computer, which has written anything at once.
fn quick(source: &str) -> bool {
    fn all(d: &Path) -> bool {
        let below: Vec<PathBuf> = fs::read_dir(d.join("slaves")).into_iter().flatten().flatten().filter_map(|e| e.path().canonicalize().ok()).collect();
        if !below.is_empty() { return below.iter().all(|d| all(d)); }
        let own = |d: &Path| fs::read_to_string(d.join("queue/rotational")).is_ok_and(|s| s.trim() == "0");
        let inside = d.iter().filter_map(|c| c.to_str()).any(|c| c.starts_with("nvme") || c.starts_with("ata"));
        inside && (own(d) || d.parent().is_some_and(own))
    }
    Path::new(source).canonicalize().ok().and_then(|d| Path::new("/sys/class/block").join(d.file_name()?).canonicalize().ok()).is_some_and(|d| all(&d))
}

/// Whether nothing says when files are really there: these take them in and send them later, or all at once at the end.
fn blind(kind: &str, dir: &Path) -> bool {
    const TELL: [&str; 7] = ["smb-share", "sftp", "mtp", "nfs", "ftp", "ftps", "afp-volume"];
    match kind {
        "fuse.rclone" => true,
        "fuse.gvfsd-fuse" => dir.iter().find_map(|c| c.to_str()?.split_once(':')).is_some_and(|(k, _)| !TELL.contains(&k)),
        _ => false,
    }
}

/// Some can't be asked at all, which is no failure.
fn told(r: i32) -> io::Result<()> {
    if r == 0 { return Ok(()); }
    let e = io::Error::last_os_error();
    if matches!(e.raw_os_error(), Some(libc::EINVAL | libc::ENOSYS | libc::EOPNOTSUPP)) { Ok(()) } else { Err(e) }
}
// SAFETY: all of these are system calls on a file that's open.
fn sync(f: &File) -> io::Result<()> { loop { match told(unsafe { libc::fdatasync(f.as_raw_fd()) }) { Err(e) if e.kind() == io::ErrorKind::Interrupted => {} r => return r } } }
fn range(f: &File, at: u64, n: u64, how: u32) -> io::Result<()> { told(unsafe { libc::sync_file_range(f.as_raw_fd(), at as i64, n as i64, how) }) }
fn close(f: File) -> io::Result<()> { match told(unsafe { libc::close(f.into_raw_fd()) }) { Err(e) if e.kind() == io::ErrorKind::Interrupted => Ok(()), r => r } }

type Answer = Receiver<io::Result<()>>;
/// Has a thread ask, since the answer may take its time.
fn ask(f: &File, how: fn(&File) -> i32) -> io::Result<Answer> {
    let (f, (tx, rx)) = (f.try_clone()?, mpsc::channel());
    std::thread::spawn(move || tx.send(told(how(&f))));
    Ok(rx)
}
/// Waits for the answer, but not much longer once the job is cancelled.
fn hear(rx: &Answer, p: &Progress, until: &mut Option<Instant>) -> io::Result<()> {
    loop {
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(r) => return r,
            Err(RecvTimeoutError::Disconnected) => return Err(io::Error::other("无法确认已写入磁盘")),
            Err(RecvTimeoutError::Timeout) => if p.cancel.load(Relaxed) && *until.get_or_insert_with(|| Instant::now() + Duration::from_millis(500)) <= Instant::now() { return p.check(); }
        }
    }
}
#[cfg(not(test))]
fn whole(f: &File) -> i32 { unsafe { libc::syncfs(f.as_raw_fd()) } }
#[cfg(test)]
fn whole(f: &File) -> i32 {
    // Stands for a disk that breaks: the name of its folder says at which batch.
    let p = fs::read_link(format!("/proc/self/fd/{}", f.as_raw_fd())).unwrap_or_default();
    let n = p.file_name().and_then(|n| n.to_str()?.strip_prefix("breaks-")?.parse::<usize>().ok());
    static SEEN: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(vec![]);
    if let Some(n) = n { let mut s = SEEN.lock().unwrap(); s.push(p.clone()); if s.iter().filter(|x| **x == p).count() == n { unsafe { *libc::__errno_location() = libc::EIO; } return -1; } }
    unsafe { libc::syncfs(f.as_raw_fd()) }
}

/// Makes sure that what another program wrote below `dir` is on the disk. `dir` has to be open since before.
pub(crate) fn settle(dir: &File, p: &Progress) -> io::Result<()> { wait(dir, p, whole) }
/// The same for one file.
pub(crate) fn written(f: &Path, p: &Progress) -> io::Result<()> { wait(&File::open(f)?, p, |f| unsafe { libc::fsync(f.as_raw_fd()) }) }
fn wait(f: &File, p: &Progress, how: fn(&File) -> i32) -> io::Result<()> {
    p.blind.store(true, Relaxed);
    let r = ask(f, how).and_then(|rx| hear(&rx, p, &mut None));
    p.blind.store(false, Relaxed);
    r
}

impl<'a> Disk<'a> {
    pub fn new(dir: &Path, p: &'a Progress) -> Self { Self::with(dir, p, true) }
    /// For something on the side of the job.
    pub fn quiet(dir: &Path, p: &'a Progress) -> Self { Self::with(dir, p, false) }
    fn with(dir: &Path, p: &'a Progress, counts: bool) -> Self {
        let top = File::open(dir).ok();
        let magic = top.as_ref().and_then(|f| rustix::fs::fstatfs(f).ok()).map_or(0, |s| s.f_type as u32);
        let fuse = magic == 0x6573_5546;
        // NFS, SMB in its three kinds, Plan 9, Ceph, AFS and Coda.
        let mut each = top.is_none() || fuse || [0x6969, 0xff53_4d42, 0xfe53_4d42, 0x517b, 0x0102_1997, 0x00c3_6400, 0x5346_414f, 0x7375_7245].contains(&magic);
        let (kind, source) = top.as_ref().and_then(mounted).unwrap_or_default();
        // On a disk of its own, which the kernel knows.
        if kind == "fuseblk" { each = false; }
        let (dark, quick) = (blind(&kind, dir), !each && quick(&source) && !(cfg!(test) && dir.to_string_lossy().contains("breaks-")));
        if counts { p.blind.store(dark, Relaxed); }
        Disk { p, counts, top, fuse, each, room: if quick { ROOM.1 } else { ROOM.0 }, there: if quick { ALL } else { 0 }, limit: if quick { ROOM.1 } else { ROOM.0 }, now: Batch::default(), before: None, cloned: false, sent: 0, safe: 0, lost: false, until: None, buf: vec![] }
    }

    pub fn check(&self) -> io::Result<()> { self.p.check() }
    pub fn progress(&self) -> &'a Progress { self.p }
    fn count(&self, n: u64) { if self.counts { self.p.done.fetch_add(n, Relaxed); } }
    /// A folder or a link was made.
    pub fn made(&mut self) { self.now.cost += FILE; }
    /// Shares its data with the original, which is there already. The disk keeps such steps in their order by itself.
    pub fn cloned(&mut self, n: u64) { self.cloned = true; self.count(n); }

    /// Fills the new file `to`, and counts what's on the disk of it. `last` sets what else there is to a file.
    pub fn write(&mut self, src: &mut File, dst: File, to: &Path, len: u64, last: impl FnOnce(&File)) -> io::Result<()> {
        self.buf.resize(MB as usize, 0);
        // Written, on its way, and there.
        let (mut at, mut sent, mut sure) = (0, 0, 0);
        std::thread::scope(|s| -> io::Result<()> {
            let mut other: Option<(mpsc::Sender<u64>, Receiver<io::Result<(u64, f64)>>)> = None;
            loop {
                self.p.check()?;
                let n = match src.read(&mut self.buf) { Ok(n) => n, Err(e) if e.kind() == io::ErrorKind::Interrupted => continue, Err(e) => return Err(e) };
                if n == 0 { break; }
                (&dst).write_all(&self.buf[..n])?;
                at += n as u64;
                if at - sent < (self.room / 4).max(MB) { continue; }
                let (tx, rx) = other.get_or_insert_with(|| {
                    let ((tx, todo), (say, rx)) = (mpsc::channel(), mpsc::channel());
                    let (dst, p, fuse) = (&dst, self.p, self.fuse);
                    s.spawn(move || follow(dst, p, fuse, len >= LARGE, &todo, &say));
                    (tx, rx)
                });
                tx.send(at - sent).ok();
                sent = at;
                while let Some(r) = if at - sure >= self.room { rx.recv().ok() } else { rx.try_recv().ok() } {
                    let (n, speed) = r?;
                    sure += n;
                    if self.counts { self.p.done.fetch_add(n, Relaxed); }
                    self.there += n;
                    self.room = ((self.room as f64 + speed * 0.5) / 2.0).clamp(ROOM.0 as f64, (self.there / 6).clamp(ROOM.0, ROOM.1) as f64) as u64;
                }
            }
            if let Some((tx, rx)) = other { drop(tx); for r in rx { let (n, _) = r?; sure += n; self.count(n); } }
            self.p.check()
        })?;
        last(&dst);
        let rest = at - sure;
        if self.each {
            sync(&dst)?;
            // Some only send it now.
            close(dst)?;
            if self.fuse && to.symlink_metadata()?.len() < at { return Err(io::Error::other("没有完整写入")); }
            self.count(rest);
            return Ok(());
        }
        if sure > 0 { sync(&dst)?; self.count(rest); } else { self.now.bytes += at; self.now.cost += at; }
        self.now.cost += FILE;
        self.now.made.push(to.to_owned());
        Ok(())
    }

    /// Sends off what's saved up once that's enough, after the last batch is there.
    pub fn step(&mut self) -> io::Result<()> {
        if let Some((_, rx, _)) = &self.before { match rx.try_recv() { Err(TryRecvError::Empty) => {} r => self.arrived(r.unwrap_or_else(|_| Err(io::Error::other("无法确认已写入磁盘"))))? } }
        if self.each || self.now.cost >= self.limit || self.now.bytes >= (self.there / 6).clamp(ROOM.0, ROOM.1) { self.send()?; }
        Ok(())
    }
    /// Makes sure everything so far is on the disk. The files that aren't get removed.
    pub fn flush(&mut self) -> io::Result<()> { self.send()?; self.wait() }

    fn send(&mut self) -> io::Result<()> {
        self.wait()?;
        let b = std::mem::take(&mut self.now);
        self.sent += 1;
        // Folders and links beside files that share their data are as safe as those.
        if self.each || b.cost == 0 || self.cloned && b.made.is_empty() { self.safe += 1; return Ok(()); }
        match self.top.as_ref().map(|f| ask(f, whole)) {
            Some(Ok(rx)) => { self.before = Some((b, rx, Instant::now())); Ok(()) }
            r => { self.now = b; self.lose(r.and_then(Result::err).unwrap_or(io::ErrorKind::NotFound.into())) }
        }
    }
    fn wait(&mut self) -> io::Result<()> {
        let Some((_, rx, _)) = &self.before else { return Ok(()) };
        let r = hear(rx, self.p, &mut self.until);
        self.arrived(r)
    }
    fn arrived(&mut self, r: io::Result<()>) -> io::Result<()> {
        let Some((b, _, t)) = self.before.take() else { return Ok(()) };
        if let Err(e) = r { self.now.made.extend(b.made); return self.lose(e); }
        self.count(b.bytes);
        self.safe += 1;
        let fits = b.cost as f64 * 0.5 / t.elapsed().as_secs_f64().max(1e-6);
        self.there += b.cost;
        self.limit = fits.clamp(ROOM.0 as f64, (self.there / 3).clamp(ROOM.0, 512 * MB) as f64) as u64;
        Ok(())
    }
    fn lose(&mut self, e: io::Error) -> io::Result<()> {
        for f in std::mem::take(&mut self.now).made { fs::remove_file(f).ok(); }
        self.lost = true;
        Err(e)
    }
    /// Goes on after a loss, once those it hit are dealt with.
    pub fn go_on(&mut self) { (self.safe, self.lost) = (self.sent, false); }
}

/// Sends a growing file to the disk piece by piece, and says for each when it's there and how many bytes a second that made.
fn follow(f: &File, p: &Progress, fuse: bool, large: bool, todo: &Receiver<u64>, say: &mpsc::Sender<io::Result<(u64, f64)>>) {
    const START: u32 = libc::SYNC_FILE_RANGE_WRITE;
    const WAIT: u32 = libc::SYNC_FILE_RANGE_WAIT_BEFORE | libc::SYNC_FILE_RANGE_WRITE | libc::SYNC_FILE_RANGE_WAIT_AFTER;
    let (mut way, mut end, mut sure, mut t) = (VecDeque::new(), 0, 0, Instant::now());
    while !p.cancel.load(Relaxed) {
        let next = if way.is_empty() { t = Instant::now(); todo.recv().ok() } else { todo.try_recv().ok() };
        let r = if let Some(n) = next {
            way.push_back(n);
            end += n;
            if fuse { continue; }
            range(f, end - n, n, START).map(|()| None)
        } else {
            let Some(n) = (if fuse { way.drain(..).reduce(|a, b| a + b) } else { way.pop_front() }) else { return };
            let r = if fuse { sync(f) } else { range(f, sure, n, WAIT) };
            if large && !fuse { unsafe { libc::posix_fadvise(f.as_raw_fd(), sure as i64, n as i64, libc::POSIX_FADV_DONTNEED); } }
            sure += n;
            let s = t.elapsed().as_secs_f64().max(1e-6);
            t = Instant::now();
            r.map(|()| Some((n, n as f64 / s)))
        };
        match r { Ok(None) => {} Ok(Some(x)) => if say.send(Ok(x)).is_err() { return; }, Err(e) => { say.send(Err(e)).ok(); return; } }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_that_cannot_tell() {
        let m = "36 35 98:0 / /a rw - ext4 /dev/x rw\n40 35 0:52 / /run/user/1/gvfs rw,nosuid - fuse.gvfsd-fuse gvfsd-fuse rw\n41 35 0:53 / /m rw shared:3 - fuseblk /dev/y rw";
        let kind = |id: &str| mount(m, id).map(|m| m.0);
        assert_eq!((kind("40").as_deref(), kind("41").as_deref(), kind("4")), (Some("fuse.gvfsd-fuse"), Some("fuseblk"), None));
        assert!(mounted(&File::open("/proc").unwrap()).is_some_and(|m| m.0 == "proc") && !quick("tmpfs"));
        let g = |d: &str| blind("fuse.gvfsd-fuse", &Path::new("/run/user/1/gvfs").join(d));
        assert!(!g("smb-share:server=a,share=b/x") && !g("mtp:host=x/y") && g("dav:host=a/x") && g("google-drive:host=a/x"));
        assert!(blind("fuse.rclone", Path::new("/m")) && !blind("fuse.sshfs", Path::new("/m")));
    }
}

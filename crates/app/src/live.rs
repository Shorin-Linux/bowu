//! bowu's side of `player`: films, documents and moving pictures, each with a helper that ends when it's dropped.
//!
//! What a helper makes comes in as `Msg::Live`. Nothing gets ahead of what's on screen: a moving picture's next one is
//! asked for once the last has been drawn, a document's pages only while they're in sight, and a film has room for
//! three frames.

use std::io::{BufReader, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::cell::Cell;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bowu_core::peek;
use bowu_ui::paint::{Apart, Bytes, Pixels};

use crate::pictures::{Drawn, Timed, answer, cut, hex, reply};
use crate::player::{self, SAID, SLOT, SLOTS};

/// As long as opening a file or drawing a page may take.
const LIMIT: Duration = Duration::from_secs(10);
/// The most pages that can be reached. Anyone can write a file that says it has millions.
pub const PAGES: usize = 20_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sort { /** With a picture or without. */ Film, Pages }
/// What shows a type of file, if one of these does.
pub fn sort(mime: &str) -> Option<Sort> {
    match mime {
        "application/pdf" => Some(Sort::Pages),
        "application/ogg" | "application/mxf" | "application/vnd.rn-realmedia" | "application/x-matroska" => Some(Sort::Film),
        // Notes, not sound.
        "audio/midi" | "audio/x-mpegurl" | "audio/x-scpls" => None,
        _ => (mime.starts_with("video/") || mime.starts_with("audio/")).then_some(Sort::Film),
    }
}
/// Whether a picture may have more than one frame. Starting a helper only to find out would be a waste for most.
pub fn moves(p: &Path) -> bool {
    let mut b = [0; 32];
    let n = peek::open(p).and_then(|mut f| f.read(&mut b)).unwrap_or(0);
    match &b[..n] { [b'G', b'I', b'F', b'8', ..] => true, [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', b'V', b'P', b'8', b'X', _, _, _, _, how, ..] => how & 2 != 0, _ => false }
}

/// News from a helper.
pub enum Said {
    /** The library for it isn't there. */ Lacks, Failed, Locked,
    Size { w: u32, h: u32, sound: bool, cover: bool, long: f64 }, /** With where the film is, and the number of the last seek that's over. */ Frame(Frame, f64, u32), Time(f64, u32), State { paused: bool, ended: bool },
    /** How big each page is, and how many there are. */ Document(Vec<[f32; 2]>, usize), Page(usize, Drawn),
    /** The next of a moving picture, and whether it's the last. */ Move(Drawn, bool),
}

/// Ends the helper at once when dropped. Whoever reads from it sees that and clears up.
struct Leash(Arc<Mutex<Child>>);
impl Drop for Leash { fn drop(&mut self) { /* Whoever holds this is ending it already, and may have to wait for that. */ if let Ok(mut c) = self.0.try_lock() { c.kill().ok(); } } }

fn helper(what: &str, more: Option<&OwnedFd>) -> std::io::Result<(Child, ChildStdin, ChildStdout)> {
    use std::os::unix::process::CommandExt;
    let mut c = Command::new("/proc/self/exe");
    c.args(["--show", what]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    if let Some(fd) = more {
        let fd = fd.as_raw_fd();
        c.arg(fd.to_string());
        // SAFETY: one system call, so that this descriptor stays open in the new program.
        unsafe { c.pre_exec(move || if libc::fcntl(fd, libc::F_SETFD, 0) == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }); }
    }
    let mut c = c.spawn()?;
    let (i, o) = (c.stdin.take().unwrap(), c.stdout.take().unwrap());
    Ok((c, i, o))
}

/// One that answers each line. Used from a thread of its own.
struct Asked { child: Arc<Mutex<Child>>, to: ChildStdin, from: BufReader<Timed> }
impl Asked {
    fn start(what: &str) -> std::io::Result<Self> { let (c, to, from) = helper(what, None)?; Ok(Asked { child: Arc::new(Mutex::new(c)), to, from: BufReader::new(Timed::new(from)) }) }
    fn ask(&mut self, l: &str) -> std::io::Result<Drawn> {
        self.say(l)?;
        answer(&mut self.from, false)
    }
    fn say(&mut self, l: &str) -> std::io::Result<()> { self.from.get_mut().start(LIMIT, None); writeln!(self.to, "{l}") }
    /// Opens a document. The answer is how many pages there are, how that went, and their sizes.
    fn open(&mut self, file: &str) -> std::io::Result<Drawn> { self.say(file)?; reply(&mut self.from) }
}
impl Drop for Asked { fn drop(&mut self) { let mut c = self.child.lock().unwrap(); c.kill().ok(); c.wait().ok(); } }

/// Starts a helper on another thread, which goes on with `then`. The slot holds what ends it.
fn begin(what: &'static str, then: impl FnOnce(Asked, &Hold) + Send + 'static, failed: impl FnOnce() + Send + 'static) -> Holder {
    let hold = Holder::default();
    let h = Hold(hold.0.0.clone());
    std::thread::spawn(move || {
        // It has to be this thread that starts it: the helper ends with the thread it comes from.
        let Ok(a) = Asked::start(what) else { return failed() };
        if !h.take(&a) { return; }
        then(a, &h);
        h.0.lock().unwrap().0 = None;
    });
    hold
}
/// The helper once it's there, and whether nobody wants it any more.
#[derive(Default)]
struct Hold(Arc<Mutex<(Option<Leash>, bool)>>);
impl Hold { /** False if it isn't wanted. */ fn take(&self, a: &Asked) -> bool { let mut h = self.0.lock().unwrap(); if !h.1 { h.0 = Some(Leash(a.child.clone())); } !h.1 } }
#[derive(Default)]
struct Holder(Hold);
impl Drop for Holder { fn drop(&mut self) { let mut h = self.0.0.lock().unwrap(); h.1 = true; h.0 = None; } }

// Documents

/// Pages and the sizes they're wanted in.
type Wish = Vec<(usize, [u32; 2])>;
pub struct Pages { pub sizes: Vec<[f32; 2]>, pub count: usize, /** Those drawn, their size asked for, and nothing if one can't be. */ drawn: Vec<(usize, [u32; 2], Option<Rc<Pixels>>)>, asked: Wish, tx: Sender<Wish>, _hold: Holder }
impl Pages {
    pub fn open(file: &Path, say: impl Fn(Said) + Send + Clone + 'static) -> Self {
        let (tx, rx) = channel::<Wish>();
        let (file, fail) = (hex(file), say.clone());
        let hold = begin("pages", move |a, h| page_through(a, &file, &rx, &say, h), move || fail(Said::Failed));
        Pages { sizes: vec![], count: 0, drawn: vec![], asked: vec![], tx, _hold: hold }
    }
    pub fn size(&self, i: usize) -> [f32; 2] { self.sizes.get(i).or(self.sizes.last()).copied().filter(|s| s.iter().all(|v| (0.1..1e5).contains(v))).unwrap_or([595.0, 842.0]) }
    /// A page as it was drawn last, or `Some(None)` if it can't be.
    pub fn page(&self, i: usize) -> Option<Option<Rc<Pixels>>> { self.drawn.iter().find(|d| d.0 == i).map(|d| d.2.clone()) }
    /// Has these pages drawn, in these sizes, and forgets the others.
    pub fn want(&mut self, v: Wish) {
        let v: Vec<_> = v.into_iter().map(|(i, s)| (i, cut(s))).collect();
        self.drawn.retain(|d| v.iter().any(|w| w.0 == d.0));
        let missing: Vec<_> = v.into_iter().filter(|w| !self.drawn.iter().any(|d| (d.0, d.1) == *w)).collect();
        if missing == self.asked { return; }
        self.asked = missing.clone();
        self.tx.send(missing).ok();
    }
    pub fn got(&mut self, id: u32, i: usize, (w, h, _, d): Drawn) {
        let size = self.asked.iter().find(|a| a.0 == i).map_or([w, h], |a| a.1);
        // One that's late may no longer be in sight.
        if !self.asked.iter().any(|a| a.0 == i) { return; }
        self.asked.retain(|a| a.0 != i || !d.is_empty() && a.1 != [w, h]);
        self.drawn.retain(|d| d.0 != i);
        let p = (!d.is_empty()).then(|| Rc::new(Pixels { id, w, h, mask: false, data: d.into(), apart: Some(Apart { row: w, solid: true }) }));
        self.drawn.push((i, if p.is_some() { [w, h] } else { size }, p));
    }
}
/// The sizes sent for, and how many pages there are. Never more than can be reached.
fn document(d: &[u8], n: u32) -> (Vec<[f32; 2]>, usize) { let n = (n as usize).min(PAGES); (d.as_chunks::<8>().0.iter().take(n).map(|b| [0, 4].map(|i| f32::from_ne_bytes(b[i..i + 4].try_into().unwrap()))).collect(), n) }
fn page_through(mut a: Asked, file: &str, rx: &Receiver<Wish>, say: &impl Fn(Said), held: &Hold) {
    match a.open(file) {
        Ok((n, player::FINE, _, d)) if n > 0 => { let (v, n) = document(&d, n); say(Said::Document(v, n)); }
        Ok((_, how, ..)) => return say(match how { player::LOCKED => Said::Locked, player::NO_LIB => Said::Lacks, _ => Said::Failed }),
        Err(_) => return say(Said::Failed),
    }
    let mut todo = vec![];
    loop {
        if todo.is_empty() { match rx.recv() { Ok(v) => todo = v, Err(_) => return } }
        // Only what's in sight now counts.
        if let Some(v) = rx.try_iter().last() { todo = v; }
        if todo.is_empty() { continue; }
        let (i, [w, h]) = todo.remove(0);
        let r = a.ask(&format!("{i} {w} {h}"));
        let alive = r.is_ok();
        say(Said::Page(i, r.unwrap_or_default()));
        if alive { continue; }
        // A page that crashed it or took too long costs only itself.
        let Ok(b) = Asked::start("pages") else { return };
        if !held.take(&b) { return; }
        a = b;
        if !matches!(a.open(file), Ok((n, player::FINE, ..)) if n > 0) { return; }
    }
}

// Moving pictures

pub struct Moves { tx: Sender<[u32; 2]>, /** Whether the last one was drawn, so that the next may come. */ pub seen: bool, pub done: bool, _hold: Holder }
impl Moves {
    pub fn open(file: &Path, say: impl Fn(Said) + Send + 'static) -> Self {
        let (tx, rx) = channel();
        let file = hex(file);
        let hold = begin("moves", move |mut a, _| { if writeln!(a.to, "{file}").is_ok() { keep_time(&rx, |[w, h]| a.ask(&format!("{w} {h}")).ok(), say); } }, || {});
        Moves { tx, seen: false, done: false, _hold: hold }
    }
    /// The last one is on screen, and the next may come in this size.
    pub fn next(&mut self, size: [u32; 2]) { if !self.seen && !self.done { self.seen = true; self.tx.send(size).ok(); } }
}
/// Gets each picture as soon as the one before is on screen, and hands it over when that one's time is up.
fn keep_time(rx: &Receiver<[u32; 2]>, mut ask: impl FnMut([u32; 2]) -> Option<Drawn>, say: impl Fn(Said)) {
    let mut due = None;
    while let Ok(size) = rx.recv() {
        let Some(d) = ask(size).filter(|d| !d.3.is_empty()) else { return };
        let (now, stays) = (Instant::now(), d.2.0);
        // After a pause it goes on from here, and doesn't hurry to catch up.
        let at = due.filter(|t| *t + Duration::from_millis(100) > now).unwrap_or(now);
        while let Some(left) = at.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()) { match rx.recv_timeout(left) { Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return, _ => continue } }
        let last = stays == player::FOR_EVER;
        say(Said::Move(d, last));
        if last { return; }
        due = Some(at + Duration::from_millis(stays.max(10) as u64));
    }
}

// Films

/// The memory a film's frames are in.
struct Shared { at: *mut u8, fd: OwnedFd }
// SAFETY: only bytes to look at. The helper doesn't write to a frame before it got it back.
unsafe impl Send for Shared {}
unsafe impl Sync for Shared {}
impl Shared {
    fn new() -> std::io::Result<Self> {
        // SAFETY: a new file of our own, sized before it's mapped. Sealed, so the helper can't make it any shorter under us.
        unsafe {
            let fd = libc::memfd_create(c"bowu-film".as_ptr(), libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING);
            if fd < 0 { return Err(std::io::Error::last_os_error()); }
            let fd = OwnedFd::from_raw_fd(fd);
            if libc::ftruncate(fd.as_raw_fd(), (SLOT * SLOTS) as i64) != 0 || libc::fcntl(fd.as_raw_fd(), libc::F_ADD_SEALS, libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_SEAL) != 0 { return Err(std::io::Error::last_os_error()); }
            let at = libc::mmap(std::ptr::null_mut(), SLOT * SLOTS, libc::PROT_READ, libc::MAP_SHARED, fd.as_raw_fd(), 0);
            if at == libc::MAP_FAILED { return Err(std::io::Error::last_os_error()); }
            Ok(Shared { at: at.cast(), fd })
        }
    }
}
impl Drop for Shared { fn drop(&mut self) { unsafe { libc::munmap(self.at.cast(), SLOT * SLOTS); } } }

/// One frame, which goes back to the helper when it's dropped.
pub struct Frame { memory: Arc<Shared>, to: Arc<Mutex<ChildStdin>>, slot: usize, w: u32, h: u32 }
impl AsRef<[u8]> for Frame { fn as_ref(&self) -> &[u8] { unsafe { std::slice::from_raw_parts(self.memory.at.add(self.slot * SLOT), player::stride(self.w) as usize * self.h as usize * 4) } } }
impl Drop for Frame { fn drop(&mut self) { tell(&self.to, &format!("free {}", self.slot)); } }
impl Frame { fn pixels(self, id: u32) -> Rc<Pixels> { let (w, h) = (self.w, self.h); Rc::new(Pixels { id, w, h, mask: false, data: Bytes::Lent(Box::new(self)), apart: Some(Apart { row: player::stride(w), solid: true }) }) } }

fn tell(to: &Mutex<ChildStdin>, l: &str) { to.lock().unwrap().write_all(format!("{l}\n").as_bytes()).ok(); }

/// Where a film is, as it's shown. Between what the helper says it moves on by the clock, and it never steps back for a trifle.
pub struct Place {
    /// What was said last or asked for, and when.
    at: f64, when: Instant,
    /// The number of the last seek. Until that's over, whatever the helper says is about somewhere else.
    asked: u32, waits: bool,
    shown: Cell<f64>,
}
impl Place {
    /// Less than this is a trifle: a picture isn't at the very place asked for, and what's said comes a little early or late.
    const NEAR: f64 = 0.3;
    fn new() -> Self { Place { at: 0.0, when: Instant::now(), asked: 0, waits: true, shown: Cell::new(0.0) } }
    /// Goes somewhere else. The answer is that seek's number.
    fn go(&mut self, to: f64) -> u32 { self.asked = self.asked.wrapping_add(1); (self.at, self.waits) = (to, true); self.shown.set(to); self.asked }
    /// It's about to stop or go on, from where it's shown.
    fn turn(&mut self, now: Instant, plays: bool, long: f64) { (self.at, self.when) = (self.now(now, plays, long), now); }
    fn told(&mut self, at: f64, n: u32, now: Instant, plays: bool) {
        if n != self.asked { return; }
        // What the clock says already is only led towards what's said, so that it moves evenly.
        let by = if plays && !self.waits { self.at + (now - self.when).as_secs_f64() } else { at };
        self.at = if (at - by).abs() < Self::NEAR { by + (at - by) * 0.1 } else { at };
        (self.when, self.waits) = (now, false);
    }
    /// Where it's shown at this moment.
    pub fn now(&self, now: Instant, plays: bool, long: f64) -> f64 {
        // If nothing's said for a while, it isn't going on either.
        let mut t = self.at + if plays && !self.waits { (now - self.when).as_secs_f64().min(Self::NEAR) } else { 0.0 };
        if (0.0..Self::NEAR).contains(&(self.shown.get() - t)) { t = self.shown.get(); }
        if long > 0.0 { t = t.min(long); }
        self.shown.set(t);
        t
    }
}

pub struct Film {
    to: Arc<Mutex<ChildStdin>>, _leash: Leash,
    /// The picture's own size, or 0. Known once `ready`.
    pub w: u32, pub h: u32, pub sound: bool, pub cover: bool, pub ready: bool,
    pub frame: Option<Rc<Pixels>>, place: Place, pub long: f64, pub paused: bool, pub ended: bool,
    size: [u32; 2], hidden: bool, /** It was playing when it went out of sight. */ halted: bool, /** Whether it has the speakers. */ loud: bool,
}
impl Film {
    pub fn open(file: &Path, loud: bool, volume: u8, say: impl Fn(Said) + Send + 'static) -> std::io::Result<Self> {
        let memory = Arc::new(Shared::new()?);
        let (tx, rx) = channel();
        let m = memory.clone();
        std::thread::spawn(move || {
            let (child, to, from) = match helper("film", Some(&m.fd)) { Ok(h) => h, Err(e) => { tx.send(Err(e)).ok(); return; } };
            // SAFETY: only makes sure that a helper that hangs can't hold us up when its pipe is full.
            unsafe { libc::fcntl(to.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK); }
            let (child, to) = (Arc::new(Mutex::new(child)), Arc::new(Mutex::new(to)));
            let c = child.clone();
            if tx.send(Ok((child, to.clone()))).is_err() { c.lock().unwrap().kill().ok(); }
            listen(from, &m, &to, &say);
            let mut c = c.lock().unwrap();
            c.kill().ok();
            c.wait().ok();
        });
        let (child, to) = rx.recv().map_err(|_| std::io::ErrorKind::Other)??;
        // Before the first of it is heard.
        tell(&to, &format!("volume {volume}"));
        if loud { tell(&to, "sound 1"); }
        tell(&to, &format!("open {}", hex(file)));
        Ok(Film { to, _leash: Leash(child), w: 0, h: 0, sound: false, cover: false, ready: false, frame: None, place: Place::new(), long: 0.0, paused: false, ended: false, size: [0; 2], hidden: false, halted: false, loud })
    }
    fn tell(&self, l: &str) { tell(&self.to, l); }
    /// Has frames come in this size.
    pub fn resize(&mut self, [w, h]: [u32; 2]) { if self.size != [w, h] && w > 0 && h > 0 { self.size = [w, h]; self.tell(&format!("size {w} {h}")); } }
    pub fn pause(&mut self) { self.turn(); self.paused = !self.paused; self.halted = false; self.tell(if self.paused { "pause 1" } else { "pause 0" }); if !self.paused && self.ended { self.ended = false; self.to(0.0, false); } }
    pub fn hear(&mut self, on: bool) { if std::mem::replace(&mut self.loud, on) != on { self.tell(if on { "sound 1" } else { "sound 0" }); } }
    pub fn volume(&self, v: u8) { self.tell(&format!("volume {v}")); }
    fn plays(&self) -> bool { !self.paused && !self.ended && !self.hidden }
    fn turn(&mut self) { self.place.turn(Instant::now(), self.plays(), self.long); }
    /// Where it's shown.
    pub fn at(&self) -> f64 { self.place.now(Instant::now(), self.plays(), self.long) }
    /// The place nearest to this that there is. The very end would be over at once.
    pub fn within(&self, s: f64) -> f64 { s.min(self.long - 0.05).max(0.0) }
    pub fn by(&mut self, s: f64) {
        if self.long > 0.0 { return self.to(self.at() + s, false); }
        let n = self.place.go(self.at());
        self.tell(&format!("by {n} {s}"));
    }
    /// Goes to a place. While a hand drags along it's enough to be near.
    pub fn to(&mut self, s: f64, near: bool) {
        let s = self.within(s);
        let n = self.place.go(s);
        self.tell(&format!("{} {n} {s:.3}", if near { "near" } else { "to" }));
    }
    /// Nobody sees it. What can't be heard either stops.
    pub fn hide(&mut self, on: bool, loud: bool) {
        if self.hidden == on { return; }
        self.turn();
        self.hidden = on;
        self.tell(if on { "hide 1" } else { "hide 0" });
        if on && !self.paused && !(loud && self.sound) { self.halted = true; self.tell("pause 1"); } else if !on && std::mem::take(&mut self.halted) { self.tell("pause 0"); }
    }
    pub fn heard(&mut self, id: u32, m: Said) {
        let (now, plays) = (Instant::now(), self.plays());
        match m {
            Said::Size { w, h, sound, cover, long } => (self.w, self.h, self.sound, self.cover, self.long, self.ready) = (w, h, sound, cover, long, true),
            Said::Frame(f, at, n) => { self.frame = Some(f.pixels(id)); self.place.told(at, n, now, plays); }
            Said::Time(at, n) => self.place.told(at, n, now, plays),
            Said::State { paused, ended } => { self.turn(); (self.paused, self.ended) = (paused && !self.halted, ended); }
            _ => {}
        }
    }
}

/// Passes on what a film's helper says, until it's gone.
fn listen(from: ChildStdout, memory: &Arc<Shared>, to: &Arc<Mutex<ChildStdin>>, say: &impl Fn(Said)) {
    let mut from = Timed::new(from);
    let mut known = false;
    loop {
        // It says something soon, or never. Paused later on, it may be silent for days.
        from.start(if known { Duration::from_secs(1 << 30) } else { LIMIT }, None);
        let mut b = [0; SAID];
        if from.read_exact(&mut b).is_err() { return say(Said::Failed); }
        let n = |i: usize| u32::from_ne_bytes(b[i * 4..][..4].try_into().unwrap());
        let t = |i: usize| Some(f64::from_ne_bytes(b[16 + i * 8..][..8].try_into().unwrap())).filter(|v| v.is_finite()).unwrap_or(0.0).max(0.0);
        match n(0) {
            player::LACKS => return say(Said::Lacks),
            player::FAILED => return say(Said::Failed),
            player::SIZE => { known = true; say(Said::Size { w: n(1), h: n(2), sound: n(3) & 1 != 0, cover: n(3) & 2 != 0, long: t(0) }); }
            player::FRAME if (n(1) as usize) < SLOTS && n(2) > 0 && n(3) > 0 && n(2) <= 1 << 14 && n(3) <= 1 << 14 && player::stride(n(2)) as usize * n(3) as usize * 4 <= SLOT => say(Said::Frame(Frame { memory: memory.clone(), to: to.clone(), slot: n(1) as usize, w: n(2), h: n(3) }, t(0), t(1) as u32)),
            player::TIME => say(Said::Time(t(0), t(1) as u32)),
            player::STATE => say(Said::State { paused: n(1) != 0, ended: n(2) != 0 }),
            _ => return say(Said::Failed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn what_shows_what() {
        assert_eq!(["application/pdf", "video/mp4", "audio/mpeg", "audio/x-mpegurl", "image/gif", "text/plain"].map(sort), [Some(Sort::Pages), Some(Sort::Film), Some(Sort::Film), None, None, None]);
        let f = std::env::current_exe().unwrap().with_file_name("bowu-moves");
        let test = |b: &[u8]| { std::fs::write(&f, b).unwrap(); moves(&f) };
        assert!(test(b"GIF89a.") && test(b"RIFF....WEBPVP8X....\x02") && !test(b"RIFF....WEBPVP8X....\x10") && !test(b"RIFF....WEBPVP8 ....\x02") && !test(b"") && !test(b"RIFF"));
        std::fs::remove_file(&f).unwrap();
        assert!(!moves(&f) && !moves(Path::new("/dev/zero")));
    }

    #[test]
    fn pages_stay_small() {
        assert_eq!([cut([800, 1000]), cut([0, 0])], [[800, 1000], [1, 1]]);
        let [w, h] = cut([10_000, 14_000]);
        assert!(w as usize * h as usize * 4 <= 64 << 20 && (h as f32 / w as f32 - 1.4).abs() < 0.01);
        assert!(cut([100, 1_000_000])[1] <= 8000);
    }

    /// One without a helper, and what it would be told.
    fn pages() -> (Pages, Receiver<Wish>) { let (tx, rx) = channel(); (Pages { sizes: vec![[10.0, 20.0], [0.0, 0.0]], count: 9, drawn: vec![], asked: vec![], tx, _hold: Holder::default() }, rx) }

    #[test]
    fn only_pages_in_sight() {
        let (mut p, rx) = pages();
        p.want(vec![(0, [2, 2]), (1, [2, 2])]);
        p.want(vec![(0, [2, 2]), (1, [2, 2])]);
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [vec![(0, [2, 2]), (1, [2, 2])]]);
        p.got(1, 0, (2, 2, (0, 0), vec![255; 16]));
        // One that couldn't be drawn isn't asked for again.
        p.got(2, 1, Default::default());
        p.want(vec![(0, [2, 2]), (1, [2, 2])]);
        assert!(rx.try_recv().is_err() && p.page(0).flatten().is_some() && p.page(1) .is_some_and(|p| p.is_none()));
        // Further on, those are forgotten. A late one doesn't come back.
        p.want(vec![(5, [2, 2])]);
        assert_eq!(rx.try_recv().unwrap(), [(5, [2, 2])]);
        p.got(3, 0, (2, 2, (0, 0), vec![255; 16]));
        assert!(p.page(0).is_none());
        // In a new size the old one is shown until it's there.
        p.got(4, 5, (2, 2, (0, 0), vec![255; 16]));
        p.want(vec![(5, [4, 4])]);
        assert!(rx.try_recv().unwrap() == [(5, [4, 4])] && p.page(5).flatten().is_some_and(|p| p.w == 2));
        assert_eq!([p.size(0), p.size(1), p.size(7)], [[10.0, 20.0], [595.0, 842.0], [595.0, 842.0]]);
    }

    #[test]
    fn documents_say_too_much() {
        let d: Vec<u8> = [10.0f32, 20.0, 30.0, 40.0].iter().flat_map(|v| v.to_ne_bytes()).collect();
        assert_eq!(document(&d, 2), (vec![[10.0, 20.0], [30.0, 40.0]], 2));
        assert_eq!(document(&d, 1), (vec![[10.0, 20.0]], 1));
        assert_eq!(document(&d[..13], u32::MAX), (vec![[10.0, 20.0]], PAGES));
        let (mut p, _rx) = pages();
        p.sizes = vec![[f32::NAN, 1.0], [f32::INFINITY, 1.0], [1e30, 1.0], [-1.0, 1.0]];
        assert!((0..4).all(|i| p.size(i) == [595.0, 842.0]));
    }

    /// A helper that can't be ended yet mustn't hold up the window.
    #[test]
    fn letting_go_never_waits() {
        let c = Arc::new(Mutex::new(Command::new("sleep").arg("9").spawn().unwrap()));
        let mut held = c.lock().unwrap();
        drop(Leash(c.clone()));
        held.kill().unwrap();
        held.wait().unwrap();
    }

    #[test]
    fn moving_pictures_keep_time() {
        let (tx, rx) = channel();
        let (told, left) = (RefCell::new(vec![]), RefCell::new(vec![player::FOR_EVER, 30, 60]));
        let start = Instant::now();
        tx.send([1, 1]).unwrap();
        keep_time(&rx, |_| left.borrow_mut().pop().map(|t| (1, 1, (t, 0), vec![0; 4])), |m| if let Said::Move(_, last) = m { tx.send([1, 1]).unwrap(); told.borrow_mut().push((start.elapsed().as_millis(), last)); });
        let v = told.take();
        assert_eq!(v.iter().map(|t| t.1).collect::<Vec<_>>(), [false, false, true]);
        assert!(v[0].0 < 50 && v[1].0 >= 59 && v[2].0 >= 89, "{v:?}");
    }

    #[test]
    fn a_film_stays_where_its_put() {
        let (start, mut p) = (Instant::now(), Place::new());
        p.told(0.0, 0, start, true);
        let ms = |t: u64| start + Duration::from_millis(t);
        // Playing evenly, although what's said comes early or late.
        let mut last = 0.0;
        for i in 1..50u64 {
            let t = i * 40;
            p.told(t as f64 / 1000.0 + [0.0, 0.03, -0.03][i as usize % 3], 0, ms(t), true);
            let v = p.now(ms(t), true, 100.0);
            assert!(i < 3 || (0.03..0.05).contains(&(v - last)), "{i} {v} {last}");
            last = v;
        }
        // Somewhere else: nothing about the old place counts, and time stands still until it's there.
        let (a, b) = (p.go(50.0), p.go(60.0));
        p.told(2.0, 0, ms(2000), true);
        p.told(48.0, a, ms(2100), true);
        assert_eq!(p.now(ms(2200), true, 100.0), 60.0);
        // It arrives a little before that place, and goes on once it's past it.
        p.told(59.9, b, ms(2300), true);
        assert_eq!(p.now(ms(2310), true, 100.0), 60.0);
        assert!((60.05..60.15).contains(&p.now(ms(2500), true, 100.0)));
        // Paused it stays. What's silent for long isn't going on, and nothing goes past the end.
        assert_eq!(p.now(ms(9000), false, 100.0), p.now(ms(9999), false, 100.0));
        assert!(p.now(ms(9999), true, 100.0) < 60.5 && p.now(ms(9999), true, 60.0) == 60.0);
        // Back to the start on its own, and a seek that led nowhere.
        p.told(0.02, b, ms(10_000), true);
        assert!(p.now(ms(10_000), true, 100.0) < 0.1);
        let c = p.go(80.0);
        p.told(0.5, c, ms(10_500), true);
        assert_eq!(p.now(ms(10_500), true, 100.0), 0.5);
    }

    #[test]
    fn films_are_not_trusted() {
        let said = |script: &str| {
            let mut c = Command::new("sh").args(["-c", script]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
            let (to, v) = (Arc::new(Mutex::new(c.stdin.take().unwrap())), RefCell::new(vec![]));
            listen(c.stdout.take().unwrap(), &Arc::new(Shared::new().unwrap()), &to, &|m| v.borrow_mut().push(match m {
                Said::Lacks => "lacks".to_owned(), Said::Failed => "failed".into(), Said::Size { w, h, sound, cover, long } => format!("{w} {h} {sound} {cover} {long}"),
                Said::Frame(f, ..) => { assert_eq!(f.as_ref().len(), 16 * 2 * 4); format!("frame {}", f.slot) } _ => "other".into(),
            }));
            c.wait().unwrap();
            v.take().join(", ")
        };
        let n = |v: [u32; 4], long: f64| v.iter().flat_map(|v| v.to_ne_bytes()).chain(long.to_ne_bytes()).chain([0; 8]).map(|b| format!("\\{b:03o}")).collect::<String>();
        let size = n([player::SIZE, 9, 2, 1], 1.5);
        assert_eq!(said("true"), "failed");
        assert_eq!(said(&format!("printf '{}'", n([player::LACKS, 0, 0, 0], 0.0))), "lacks");
        assert_eq!(said(&format!("printf '{size}{}'", n([player::FRAME, 2, 9, 2], 0.0))), "9 2 true false 1.5, frame 2, failed");
        // A slot that isn't there, a frame that doesn't fit, and nonsense.
        for bad in [[player::FRAME, 3, 9, 2], [player::FRAME, 0, 16000, 16000], [player::FRAME, 0, u32::MAX, 1], [player::FRAME, 0, 0, 5], [77, 0, 0, 0]] { assert_eq!(said(&format!("printf '{size}{}'", n(bad, 0.0))), "9 2 true false 1.5, failed", "{bad:?}"); }
        assert!(said(&format!("printf '{}'", n([player::SIZE, 9, 2, 1], f64::NAN))).starts_with("9 2 true false 0"));
    }
}

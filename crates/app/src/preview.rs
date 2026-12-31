//! A look at one file or folder in a given space: its picture, its text or what's in it, and a few facts.
//!
//! Whoever has a place for it calls `App::look_at` once a frame, before anything is drawn, and `draw` then
//! gives what goes there. Reading and decoding happen on other threads. There's one for beside the files, and one for
//! the large preview over the window, which `quick` draws: each previews one thing at a time.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex, TryLockError};
use std::time::{Duration, Instant, SystemTime};

use qingqi::lang::tr;
use bowu_core::list::{Entry, SortBy};
use bowu_core::mime::{describe, is_a};
use bowu_core::office::{End, kind as office_kind};
use bowu_core::peek::{self, Folder, Pack, Text};
use bowu_core::archive::{self, UNSIZED};
use crate::cover;
use qingqi::human_size;
use qingqi::el::{Cut, col, el, picture, row, text};
use qingqi::font::Style;
use qingqi::paint::{Painter, Pixels};

use crate::columns;
use crate::input::Act;
use crate::kept::{For, Stamp};
use crate::inside::{self, Seen};
use crate::pictures::{self, Got, Pictures, Want};
use crate::live::{self, Sort};
use crate::office;
use crate::state::{App, Loc, Msg, Turn, Watcher};
use crate::view::{El, Look, a, note, row_picture, shut, when};

/// Someone who has moved on again within this moves through the files, and doesn't stop at each.
const QUICK: Duration = Duration::from_millis(120);
/// How long the old preview may stay when the new one isn't ready.
const HOLD: Duration = Duration::from_millis(220);
/// The shortest time between two looks at the same file while it changes.
const AGAIN: Duration = Duration::from_millis(200);
/// As many of a folder's entries as are listed.
pub const MOST: usize = 500;
pub const EDGE: f32 = 12.0;
const ICON: f32 = 96.0;
/// A picture higher than this many pixels would need four times the room in the atlas.
const HIGH: f32 = 1900.0;

/// What another thread made of a file.
pub enum Loaded { /** Nothing but its icon. */ Plain, /** Why there's nothing to see. */ Note(&'static str), /** A folder that can't be opened, and why. */ Shut(String), Text(Text), Folder(Folder), Picture(Got), /** A picture of which there are more to come. */ Moving(Got), /** Something `live` shows, page by page or as it plays. */ Live(Sort), /** What was made of it before is still right. */ Kept(u64) }
/// The two places something is previewed in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Spot { Side, Over }

pub enum Content { /** Not known yet. */ Wait, Plain, Note(&'static str), Shut(String), Text { text: Text, rows: Vec<(u32, u32)>, /** The room and size those are for. */ of: [u32; 2], line: f32 }, Folder(Folder), Picture(Rc<Pixels>, /** Its own size, if known. */ (u32, u32), /** Whether it moves. */ bool), Live(Sort) }

/// What's on screen. It may be of the file before, for a moment.
pub struct Shown { pub entry: Entry, pub content: Content, /** Tells one file from the next, so each starts at its top. */ pub turn: u64, /** How high the facts below are, and for which width and size. */ foot: f32, of: [u32; 2] }

/// Everything a preview depends on.
#[derive(Clone, PartialEq)]
struct Key { path: PathBuf, modified: Option<SystemTime>, size: u64, mode: u32, order: Option<(SortBy, bool, bool)>, room: [u32; 2] }

#[derive(Default)]
pub struct Preview {
    want: Option<(Key, Entry)>,
    pub shown: Option<Shown>,
    /// When to start loading, when the file being shown stopped being the right one, and when the last one was turned to.
    due: Option<Instant>, late: Option<Instant>, turned: Option<Instant>,
    /// The load going on: older answers are dropped, and it ends early once `stop` is set.
    serial: u64, stop: Arc<AtomicBool>, began: Option<Instant>,
    /// How long the last load took. A big folder that keeps changing is read that much less often.
    took: Duration,
    turns: u64,
    eyes: Option<Eyes>,
    /// Tells when what's shown changes, where the folder on screen wouldn't.
    pub watch: Option<i32>, pub stale: bool,
    /// The tab and arrangement the entry is from.
    pub at: (u64, u64),
    /// Why the file can't be played or paged through, so that something simpler is shown.
    pub poor: Option<&'static str>,
}

impl Preview {
    /// Shows something simpler from now on, and says why.
    pub fn settle_for(&mut self, why: Option<&'static str>) { (self.poor, self.due) = (why, Some(Instant::now())); if let Some(s) = &mut self.shown { s.content = Content::Wait; } }
    /// What was asked for last.
    pub fn wanted(&self) -> Option<&Entry> { self.want.as_ref().map(|w| &w.1) }
    #[cfg(test)]
    pub fn moved(&mut self) { self.turned = Some(Instant::now()); }
    /// When the cursor will have been where it is for long enough to look around.
    pub fn rests_at(&self) -> Option<Instant> { self.turned.map(|t| t + QUICK) }
    /// When there's something to do even if nothing happens.
    pub fn next(&self) -> Option<Instant> { self.due.into_iter().chain(self.late.map(|t| t + HOLD)).min() }
}

/// A decoder of its own, so a preview never waits for a folder full of thumbnails. One picture at a time.
#[derive(Clone)]
struct Eyes(Arc<Mutex<(Pictures, Receiver<Got>)>>);
impl Eyes {
    fn new() -> Self { Self::with(|done| pictures::new(done)) }
    fn with(make: impl FnOnce(Box<dyn Fn(Got) + Send>) -> Pictures) -> Self { let (tx, rx) = channel(); Eyes(Arc::new(Mutex::new((make(Box::new(move |g| { tx.send(g).ok(); })), rx)))) }
    /// None if it can't be read, or nobody wants it any more.
    fn see(&self, file: &Path, room: [u32; 2], stop: &Arc<AtomicBool>) -> Option<Got> {
        // Another picture may take its time, and by then this one may not be wanted either.
        let g = loop {
            match self.0.try_lock() { Ok(g) => break g, Err(TryLockError::Poisoned(e)) => break e.into_inner(), Err(TryLockError::WouldBlock) => {} }
            if stop.load(Relaxed) { return None; }
            std::thread::sleep(Duration::from_millis(15));
        };
        if stop.load(Relaxed) { return None; }
        g.0.ask(Want { id: 0, file: file.into(), px: room[0].max(1), high: room[1].max(1), mask: false, stop: Some(stop.clone()) });
        g.1.recv().ok().filter(|g| !g.data.is_empty())
    }
}

struct Ask { entry: Entry, room: [u32; 2], order: (SortBy, bool, bool), eyes: Eyes, stop: Arc<AtomicBool>, /** Whether there's room for more than a first look. */ live: bool, /** What was made of it before, and of which state of it. */ had: Option<(u64, Stamp)> }

fn why(e: std::io::Error) -> &'static str {
    use std::io::ErrorKind::*;
    match e.kind() { PermissionDenied => tr("No permission to read", "没有权限读取"), NotFound => tr("File not found", "文件不存在"), _ => tr("Couldn't read", "读取失败") }
}

/// A program is started for each, and some take seconds. So no more than two at once.
fn thumbnail(e: &Entry, stop: &Arc<AtomicBool>) -> Option<PathBuf> {
    static SLOTS: [Mutex<()>; 2] = [Mutex::new(()), Mutex::new(())];
    let _slot = loop {
        if let Some(g) = SLOTS.iter().find_map(|m| m.try_lock().ok()) { break g; }
        std::thread::sleep(Duration::from_millis(40));
        if stop.load(Relaxed) { return None; }
    };
    let p = crate::state::itself(&e.path);
    let name = crate::state::thumb_name(&p);
    cover::get(&p, e.mime, e.modified, &name, true, stop).or_else(|| if cover::draws(e.mime) { None } else { cover::get(&p, e.mime, e.modified, &name, false, stop) })
}

/// Looks at a file, on another thread. None when it was told to stop.
fn load(q: &Ask) -> Option<(Entry, Loaded)> {
    let stop = &q.stop;
    let old = &q.entry;
    // It may have changed since it was listed. In the trash it has another name than on screen.
    let e = match Entry::read(old.path.clone()) { Ok(e) => Entry { name: old.name.clone(), ..e }, Err(x) => return Some((old.clone(), if old.is_dir { Loaded::Shut(x.to_string()) } else { Loaded::Note(why(x)) })) };
    let far = e.far;
    let one = |l| Some((e.clone(), l));
    if e.is_dir {
        let (by, down, hidden) = q.order;
        return match peek::folder(&e.path, by, down, hidden, MOST, stop) { Ok(f) => one(Loaded::Folder(f?)), Err(x) => one(Loaded::Shut(x.to_string())) };
    }
    match kind(&e) { FILE => {} LINK => return one(Loaded::Note(tr("The link target doesn't exist", "链接目标不存在"))), _ => return one(Loaded::Plain) }
    // Closed again at once: the picture may take a while, and is read by someone else.
    if let Err(x) = peek::open(&e.path) { return one(Loaded::Note(why(x))); }
    let image = e.mime.starts_with("image/");
    if e.size > 0 {
        if let Some((id, s)) = &q.had && Stamp::of(&e.path).as_ref() == Some(s) { return one(Loaded::Kept(*id)); }
        if !far && let Some(k) = office_kind(e.mime) { match office::look(&e, k, stop)? { Ok(t) => return one(Loaded::Text(t)), Err(End::Locked) => return one(Loaded::Note(tr("Encrypted", "已加密"))), Err(End::Missing) => {} Err(_) => return one(Loaded::Note(tr("Couldn't read", "无法读取"))) } }
        if !far && (archive::is_archive(e.mime) || archive::is_package(e.mime)) {
            match inside::list(&e, (q.order.0, q.order.1), stop)? { Seen::List(f) => return one(Loaded::Folder(f)), Seen::Locked => return one(Loaded::Note(tr("Encrypted", "已加密"))), Seen::Failed => return one(Loaded::Note(tr("Couldn't read", "无法读取"))), Seen::Missing => {} }
        }
        // What would play has to be read from end to end. Not all that's called ".ts" is a film, nor is a playlist.
        if q.live && !far && let Some(s) = live::sort(e.mime) && (s == Sort::Pages || !peek::open(&e.path).and_then(|f| peek::text(f, false)).is_ok_and(|t| t.is_some())) { return one(Loaded::Live(s)); }
        // Every byte of a remote file comes over the wire, so there it's only pictures that aren't too big, as in the folder.
        if image && e.size <= if far { 20 << 20 } else { 64 << 20 } && let Some(g) = q.eyes.see(&e.path, q.room, stop) { return one(if q.live && live::moves(&e.path) { Loaded::Moving(g) } else { Loaded::Picture(g) }); }
        if stop.load(Relaxed) { return None; }
        if !far && !e.mime.starts_with("text/") && cover::supported(e.mime) && let Some(g) = thumbnail(&e, stop).and_then(|t| q.eyes.see(&t, q.room, stop)) { return one(Loaded::Picture(Got { full: (0, 0), ..g })); }
        if stop.load(Relaxed) { return None; }
    }
    // Names can mislead: ".ts" is a video to the type database. So whatever is left is tried as text.
    let sure = !image && is_a(e.mime, "text/plain");
    if far && !sure { return one(Loaded::Plain); }
    match peek::open(&e.path).and_then(|f| peek::text(f, sure)) { Ok(Some(t)) => one(Loaded::Text(t)), Ok(None) => one(Loaded::Plain), Err(x) => one(Loaded::Note(why(x))) }
}

/// What's said of one without anything in it.
pub fn nothing(f: &Folder) -> &'static str { if f.pack.is_some() { tr("The archive is empty", "压缩包是空的") } else { crate::view::EMPTY.get() } }

const FILE: u32 = 0o100000;
const LINK: u32 = 0o120000;
pub fn kind(e: &Entry) -> u32 { e.mode & 0o170000 }

impl App {
    pub fn spot(&mut self, at: Spot) -> &mut Preview { match at { Spot::Side => &mut self.preview, Spot::Over => &mut self.over } }

    /// Has the preview show `want` in a space this wide and high, in points, or nothing. To be called for every frame.
    pub fn look_at(&mut self, p: &mut Painter, want: Option<Entry>, room: [f32; 2]) {
        let k = self.scale.get();
        self.look_in(Spot::Side, p, want, room[0], [(room[0] - EDGE * 2.0) * k, (room[1] * 2.0 * k).min(HIGH)].map(|v| v.max(1.0).round() as u32));
    }
    /// The same in either place. `wide` is for text, and `px` for pictures.
    pub fn look_in(&mut self, at: Spot, p: &mut Painter, want: Option<Entry>, wide: f32, px: [u32; 2]) {
        let Some(e) = want else { return self.look_away(at) };
        let (now, k) = (Instant::now(), self.scale.get());
        let key = Key { path: e.path.clone(), modified: e.modified, size: e.size, mode: e.mode, order: (e.is_dir || archive::is_packed(e.mime)).then(|| self.order_for(&e)), room: px };
        // Finding out whether that's still right takes no time, so there's nothing to wait for. Far away it can take for ever.
        let known = !e.far && self.spot(at).want.as_ref().is_none_or(|w| w.0.path != e.path) && self.previews.find(&e, &self.made_for(&e, at, px, at == Spot::Over)).is_some();
        let v = self.spot(at);
        // Only pictures are made for the room there is.
        if let (Some((k, _)), Some(s)) = (&mut v.want, &v.shown) && v.late.is_none() && !matches!(s.content, Content::Wait | Content::Picture(..)) { k.room = px; }
        if v.stale || v.want.as_ref().is_none_or(|w| w.0 != key) {
            let same = v.want.as_ref().is_some_and(|w| w.0.path == key.path);
            v.stop.store(true, Relaxed);
            v.due = if same { v.due.or(Some(now + AGAIN.max(v.took * 5))) } else { Some(if known || v.turned.is_none_or(|t| now - t > QUICK) { now } else { now + QUICK }) };
            if !same || v.want.as_ref().is_some_and(|w| w.0.modified != key.modified || w.0.size != key.size) { v.poor = None; }
            if !same { v.turned = Some(now); v.took = Duration::ZERO; v.late = v.late.or(Some(now)); }
            (v.want, v.stale) = (Some((key, e.clone())), false);
        }
        // Back at the one that's still there.
        if v.shown.as_ref().is_some_and(|s| s.entry.path == e.path && !matches!(s.content, Content::Wait)) { v.late = None; }
        if let Some(late) = v.late && (now - late >= HOLD || matches!(v.shown, Some(Shown { content: Content::Wait, .. }))) {
            v.show(e.clone(), Content::Wait);
        }
        if v.due.is_some_and(|d| d <= now) {
            let slow = matches!(v.shown, Some(Shown { content: Content::Picture(..) | Content::Live(_) | Content::Folder(Folder { pack: Some(_), .. }), ref entry, .. }) if entry.path == e.path) || office_kind(e.mime).is_some() && v.shown.as_ref().is_some_and(|s| s.entry.path == e.path && matches!(s.content, Content::Text { .. } | Content::Note(_)));
            // One that's still being written would be decoded over and over.
            if slow && self.busy(&e) { self.spot(at).due = Some(now + Duration::from_millis(500)); } else { self.start_look(at, e, px); }
        }
        let l = crate::view::look(self);
        self.spot(at).lay(p, wide, k, l);
    }

    /// Shows nothing, and lets go of what was shown.
    pub fn look_away(&mut self, at: Spot) {
        let v = self.spot(at);
        if v.want.is_none() && v.shown.is_none() { return; }
        v.stop.store(true, Relaxed);
        let watch = v.watch.take();
        // The next one is turned to from nothing, but as quickly as from another.
        *v = Preview { serial: v.serial, turns: v.turns, turned: v.turned, eyes: v.eyes.take().filter(|_| at == Spot::Side), ..Preview::default() };
        self.unwatch(watch);
    }

    pub fn start_look(&mut self, at: Spot, e: Entry, room: [u32; 2]) {
        self.spot(at).due = None;
        // The addresses of a place only gvfs can list aren't files.
        if matches!(self.tab().loc, Loc::Net(_)) { return self.spot(at).show(e, Content::Plain); }
        // The folder on screen is watched already.
        let watch = !e.far && (e.is_dir || e.path.parent() != self.dir().as_deref() || self.tab().search.is_some());
        // Otherwise the old one goes when the new one is there.
        if !watch { let old = self.spot(at).watch.take(); self.unwatch(old); }
        let (watcher, send) = (self.watcher.clone(), self.sender());
        let order = self.order_for(&e);
        let live = at == Spot::Over && self.over.poor.is_none();
        let made_for = self.made_for(&e, at, room, live);
        let had = self.previews.find(&e, &made_for);
        let v = self.spot(at);
        v.serial += 1;
        v.stop = Arc::default();
        v.began = Some(Instant::now());
        let (serial, q) = (v.serial, Ask { entry: e, room, order, eyes: v.eyes.get_or_insert_with(Eyes::new).clone(), stop: v.stop.clone(), live, had });
        self.spawn(move || {
            // Even this waits for ever on a drive that's gone.
            if watch { send(Msg::Watched { wd: watcher.add(&q.entry.path), path: q.entry.path.clone(), by: if at == Spot::Side { Watcher::Side } else { Watcher::Over } }); }
            let (was, now) = (Stamp::for_entry(&q.entry), SystemTime::now());
            let (e, l) = load(&q)?;
            // Changed meanwhile, it may be of neither state.
            let was = was.filter(|s| s.settled(now) && Stamp::of(&e.path).as_ref() == Some(s));
            Some(Msg::Preview(at, serial, e, l, was, made_for))
        });
    }

    /// How what's in it is shown: by what, whether it's the other way round, and with hidden files or not.
    fn order_for(&self, e: &Entry) -> (SortBy, bool, bool) { let (by, down) = if e.is_dir { self.order_in(&e.path) } else { (self.prefs.sort, self.prefs.desc) }; (by, down, self.prefs.hidden) }
    fn made_for(&self, e: &Entry, at: Spot, room: [u32; 2], live: bool) -> For { let o = self.order_for(e); For { order: (o.0, o.1), at, room, live } }

    /// Another thread's answer.
    pub fn looked(&mut self, at: Spot, serial: u64, e: Entry, l: Loaded, stamp: Option<Stamp>, made_for: For) {
        let id = self.ui.next_id();
        let v = self.spot(at);
        if v.serial != serial || v.stop.load(Relaxed) { return; }
        v.took = v.began.map_or(Duration::ZERO, |t| t.elapsed());
        let picture = |g: Got| Rc::new(if at == Spot::Over { Pixels::apart(id, g.w, g.h, g.data) } else { Pixels { id, w: g.w, h: g.h, mask: false, data: g.data.into(), apart: None } });
        let content = match l {
            Loaded::Plain => Content::Plain,
            Loaded::Note(s) => Content::Note(s),
            Loaded::Shut(s) => Content::Shut(s),
            Loaded::Text(text) => Content::Text { text, rows: vec![], of: [0; 2], line: 0.0 },
            Loaded::Folder(f) => Content::Folder(f),
            Loaded::Picture(g) => { let full = g.full; Content::Picture(picture(g), full, false) }
            Loaded::Moving(g) => { let full = g.full; Content::Picture(picture(g), full, true) }
            Loaded::Live(s) => Content::Live(s),
            Loaded::Kept(id) => match self.previews.take(id) {
                Some(c) => return self.spot(at).show(e, c),
                // Something else has taken its room in the meantime.
                None => return self.spot(at).due = Some(Instant::now()),
            },
        };
        self.previews.put(&e, stamp, made_for, &content);
        self.spot(at).show(e, content);
    }
}

impl Preview {
    /// The folder on screen here and what's listed of it, if it is one. Nothing can be done with what's in an archive.
    pub fn folder(&self) -> Option<(&Entry, &Folder)> { match &self.shown { Some(Shown { entry, content: Content::Folder(f), .. }) if f.pack.is_none() => Some((entry, f)), _ => None } }
    /// Shows a folder that's known already. It's read again all the same once it's asked for.
    pub fn seed(&mut self, e: Entry, f: Folder) { self.stop.store(true, Relaxed); self.show(e, Content::Folder(f)); }

    fn show(&mut self, entry: Entry, content: Content) {
        self.late = None;
        if self.shown.as_ref().is_none_or(|s| s.entry.path != entry.path) { self.turns += 1; }
        self.shown = Some(Shown { entry, content, turn: self.turns, foot: 0.0, of: [0; 2] });
    }

    /// Works out what depends on the fonts, if that isn't done.
    fn lay(&mut self, p: &mut Painter, w: f32, k: f32, l: Look) {
        let Some(s) = &mut self.shown else { return };
        let of = [(w * k).to_bits(), (l.size * k).to_bits()];
        let st = |size: f32, mono: bool| Style { size: (size * k * 64.0) as i32, bold: !mono, mono };
        if s.of != of {
            s.of = of;
            let lines = qingqi::el::fit(p, &s.entry.name, st(l.size, false), (w - EDGE * 2.0) * k, Cut::Wrap(3)).len();
            s.foot = 1.0 + 10.0 + lines as f32 * name_line(&l) + 6.0 + facts(s).len() as f32 * fact_line(&l) + 10.0;
        }
        if let Content::Text { text, rows, of: had, line } = &mut s.content && *had != of {
            *had = of;
            let st = st(l.small, true);
            let (one, two) = (p.line("0000000000", st).width / 10.0, p.line("国国国国", st).width / 4.0);
            *rows = wrap(&text.text, (w - EDGE * 2.0) * k, one, two.max(one), text.flat);
            *line = (p.fonts.line(st).1 / k * 1.12).round();
        }
    }
}

/// Splits text into rows that fit, as ranges of bytes: at spaces where that leaves no big gap, otherwise anywhere.
/// With `flat`, what doesn't fit is left out, with room for a mark that says so. The widths are those of a letter and of a Chinese character, which is all that a fixed-width font has.
fn wrap(s: &str, room: f32, one: f32, two: f32, flat: bool) -> Vec<(u32, u32)> {
    let wide = |c: char| match peek::columns(c) { 0 => 0.0, 1 => one, _ => two };
    let (mut out, mut start) = (vec![], 0);
    for l in s.split('\n') {
        let (mut from, mut x, mut space, mut fits, mut end) = (0, 0.0, 0, 0, l.len());
        for (i, c) in l.char_indices() {
            let w = wide(c);
            if x + two <= room { fits = i; }
            // Chinese can be split before and after each character. A space at the end may stick out.
            if w > one { space = i; }
            if x + w > room && i > from && c != ' ' {
                if flat { end = fits; break; }
                let at = if space > from && (space - from) * 2 > i - from { space } else { i };
                out.push(((start + from) as u32, (start + at) as u32));
                x = l[at..i].chars().map(wide).sum();
                from = at;
            }
            x += w;
            if c == ' ' || w > one { space = i + c.len_utf8(); }
        }
        out.push(((start + from) as u32, (start + end) as u32));
        start += l.len() + 1;
    }
    out.shrink_to_fit();
    out
}

/// The line after what's listed of a folder.
pub fn rest(f: &Folder) -> Option<String> { if f.pack.as_ref().is_some_and(|p| p.cut) { Some("…".into()) } else { (f.more > 0).then(|| trf!("{} more", "还有 {} 项", f.more)) } }
/// How many files are in an archive, and how large they are, if all of it was read.
pub fn sums(p: &Pack) -> Option<String> { (!p.cut).then(|| match p.size.map(human_size) { Some(s) => count!(p.files, "{} file, {s}", "{} files, {s}", "{} 个文件：{s}", p.files), None => count!(p.files, "{} file", "{} files", "{} 个文件", p.files) }) }
/// How large something in a list is, if it says so.
pub fn size_of(e: &Entry) -> String { if e.is_dir || e.size == UNSIZED { String::new() } else { human_size(e.size) } }

/// Where to shorten a name in a list. Only what a package has comes with its path.
pub fn shorten(name: &str) -> Cut { if name.starts_with('/') { Cut::Path } else { Cut::Middle } }

/// A row of text. A heading is in the interface's own font, as the other one has no bold.
pub fn written(l: &Look, t: &Text, (a, b): (u32, u32), line: f32) -> El {
    let head = t.heads.binary_search_by(|h| if h.1 <= a { std::cmp::Ordering::Less } else if h.0 > a { std::cmp::Ordering::Greater } else { std::cmp::Ordering::Equal }).is_ok();
    let s = &t.text[a as usize..b as usize];
    // Half an amount would look like another one.
    let cut = t.flat && !matches!(t.text.as_bytes().get(b as usize), None | Some(b'\n'));
    let words = if cut { text(format!("{s}…"), l.small, l.text) } else { text(s, l.small, l.text) };
    row().h(line).w_full().pl(EDGE).child(if head { words.bold() } else { words.mono() })
}

fn name_line(l: &Look) -> f32 { (l.size * 1.35).round() }
fn fact_line(l: &Look) -> f32 { (l.small * 1.6).round() }

fn facts(s: &Shown) -> Vec<(&'static str, String)> {
    let e = &s.entry;
    let mut v = vec![(tr("Type", "类型"), match kind(e) { 0o010000 => tr("Pipe", "管道"), 0o140000 => tr("Socket", "套接字"), 0o020000 | 0o060000 => tr("Device", "设备"), _ => describe(e.mime) }.to_owned())];
    match &s.content {
        Content::Folder(Folder { pack: Some(p), .. }) => { v.push((tr("Size", "大小"), human_size(e.size))); v.extend(sums(p).map(|t| (tr("Contents", "内容"), t))); }
        Content::Folder(f) => v.push((tr("Contents", "内容"), { let n = f.entries.len() + f.more; count!(n, "{n} item", "{n} items", "{n} 项") })),
        _ if e.is_dir || e.modified.is_none() => {}
        _ => v.push((tr("Size", "大小"), human_size(e.size))),
    }
    if let Content::Picture(_, (w, h), _) = s.content && w > 0 { v.push((tr("Dimensions", "尺寸"), format!("{w} × {h}"))); }
    if e.modified.is_some() { v.push((tr("Modified", "修改"), when(e))); }
    v
}

/// Words in the middle of the space, for when there's no one file to show.
pub fn hint(l: &Look, [w, h]: [f32; 2], title: Option<&str>, t: &str) -> El {
    col().size(w, h).px(EDGE).gap(6.0).center().children(title.map(|t| l.t(t).bold())).child(l.s(t).text_center().cut(Cut::Wrap(4)))
}

/// Rows of equal height, of which only those in sight are made. `edge` is the room above and below them.
pub fn rows(key: String, at: f32, h: f32, n: usize, line: f32, edge: f32, one: impl Fn(usize) -> El) -> El {
    let at = at.clamp(0.0, (n as f32 * line + edge * 2.0 - h).max(0.0));
    let first = (((at - edge) / line).max(0.0) as usize).min(n);
    let last = (((at - edge + h) / line).ceil().max(0.0) as usize).min(n);
    col().key(key).w_full().h(h).py(edge).scroll(at).child(el().h(first as f32 * line)).children((first..last).map(one)).child(el().h((n - last) as f32 * line))
}

fn scroll_key(v: &Shown) -> String { format!("preview-{}", v.turn) }
/// What scrolls in the preview: its key, how far it's scrolled, how much of it is in sight, and how high all of it is.
pub fn extent(s: &App, [w, h]: [f32; 2]) -> Option<(String, f32, f32, f32)> {
    let v = s.preview.shown.as_ref()?;
    let (key, high) = (scroll_key(v), (h - v.foot).max(0.0));
    let total = match &v.content {
        Content::Text { text, rows, line, .. } => (rows.len() + text.more as usize) as f32 * line + EDGE * 2.0,
        Content::Folder(f) => { let n = (f.entries.len() + rest(f).is_some() as usize) as f32; if s.columns() { n * columns::ROW + columns::EDGE * 2.0 } else { n * 28.0 + EDGE * 2.0 } }
        Content::Picture(p, ..) => p.h as f32 / fit(s, p, w) + EDGE * 2.0,
        _ => 0.0,
    };
    let at = s.ui.scrolls.get(&key).copied().unwrap_or(0.0).clamp(0.0, (total - high).max(0.0));
    Some((key, at, high, total))
}
/// How many of a picture's pixels make a point. It's as wide as asked for, unless the pane has just changed.
fn fit(s: &App, p: &Pixels, w: f32) -> f32 { s.scale.get().max((p.w as f32 / (w - EDGE * 2.0)).max(0.1)) }

/// The preview `App::look_at` was asked for, in the same space. It has no ground of its own.
pub fn draw(s: &App, l: &Look, [w, h]: [f32; 2]) -> El {
    let all = col().key("preview").label(tr("Preview", "预览")).size(w, h);
    let Some(v) = &s.preview.shown else { return all };
    let e = &v.entry;
    let high = (h - v.foot).max(0.0);
    let key = scroll_key(v);
    let at = s.ui.scrolls.get(&key).copied().unwrap_or(0.0);
    let plain = |note: &str| {
        let c = col().w_full().h(high).px(EDGE).gap(14.0).center().child(picture(s.file_icon(e, ICON), ICON, [255; 4]));
        if note.is_empty() { c } else { c.child(l.s(note).text_center().cut(Cut::Wrap(3))) }
    };
    // As it's said in the folder itself, and in the same place.
    let words = |t: &str| col().w_full().h(high).child(note(l, t));
    // The old one may still be here while the cursor moves on.
    let ask = if s.preview.late.is_none() { Turn::Later } else { Turn::Never };
    let quiet = |n: usize, line: f32, t: String| row().h(line).w_full().px(EDGE).center_y().child(l.s(t)).key(format!("rest-{n}"));
    let body = match &v.content {
        Content::Wait | Content::Plain | Content::Live(_) => plain(""),
        Content::Note(t) => plain(t),
        Content::Text { text, .. } if text.text.is_empty() => plain(tr("Empty file", "空文件")),
        Content::Text { text: t, rows: r, line, .. } => rows(key, at, high, r.len() + t.more as usize, *line, EDGE, |i| match r.get(i) {
            Some(&at) => written(l, t, at, *line),
            None => quiet(i, *line, tr("Only the beginning is shown", "仅显示开头").into()),
        }),
        Content::Shut(e) => words(&shut(e)),
        Content::Folder(f) if f.entries.is_empty() => words(nothing(f)),
        Content::Folder(f) => {
            let (rest, columns, pack) = (rest(f), s.columns(), f.pack.is_some());
            // What's in an archive has no file to make a picture of, and can't be pressed.
            let ask = if pack { Turn::Never } else { ask };
            let (line, edge) = if columns { (columns::ROW, columns::EDGE) } else { (28.0, EDGE) };
            rows(key, at, high, f.entries.len() + rest.is_some() as usize, line, edge, |i| match f.entries.get(i) {
                Some(e) if columns => columns::line(l, format!("under-{i}"), (!pack).then_some(Act::Under(i)), row_picture(s, e, ask), e.name.clone(), !s.usable(e), pack.then(|| size_of(e)), s.lit_beside(&e.path)),
                Some(e) => row().h(28.0).w_full().px(EDGE).gap(9.0).center_y().child(row_picture(s, e, ask)).child(l.t(e.name.clone()).grow(1.0).cut(shorten(&e.name))).children(pack.then(|| l.s(size_of(e)))),
                None => quiet(i, line, rest.clone().unwrap_or_default()),
            })
        }
        Content::Picture(p, ..) => {
            let k = fit(s, p, w);
            col().key(key).w_full().h(high).py(EDGE).scroll(at).center().child(picture(Some(p.clone()), 0.0, [255; 4]).size(p.w as f32 / k, p.h as f32 / k).children(crate::view::paper_edge(l, &v.entry).map(|c| el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).border(c))))
        }
    };
    let fact = |(k, t): (&str, String)| row().w_full().h(fact_line(l)).gap(10.0).center_y().child(l.s(k)).child(text(t, l.small, a(l.text, 0.85)).grow(1.0).cut(Cut::Middle));
    all.child(body).child(row().w_full().h(1.0).px(EDGE).child(el().grow(1.0).h(1.0).fill(l.rule(0.6))))
        .child(col().w_full().px(EDGE).pt(10.0).child(text(e.name.clone(), l.size, l.text).bold().w_full().cut(Cut::Wrap(3)).line(name_line(l)).pb(6.0)).children(facts(v).into_iter().map(fact)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_lines_are_split_at_spaces_or_anywhere() {
        let f = |s: &str, room| wrap(s, room, 1.0, 2.0, false).into_iter().map(|(a, b)| s[a as usize..b as usize].to_owned()).collect::<Vec<_>>();
        assert_eq!(f("one two three", 8.0), ["one two ", "three"]);
        assert_eq!(wrap("¥128,000\n中文字\nab", 5.0, 1.0, 2.0, true), [(0, 4), (10, 13), (20, 22)]);
        assert_eq!(f("abcdefghij", 4.0), ["abcd", "efgh", "ij"]);
        assert_eq!(f("a bcdefgh", 6.0), ["a bcde", "fgh"]);
        assert_eq!(f("中文字很多", 5.0), ["中文", "字很", "多"]);
        assert_eq!(f("中文ab cd", 6.0), ["中文ab ", "cd"]);
        assert_eq!(f("ab cd ef", 5.0), ["ab cd ", "ef"]);
        assert_eq!(f("a\n\nb", 5.0), ["a", "", "b"]);
        // Nothing fits, and it still comes to an end.
        assert_eq!(f("中文", 0.5), ["中", "文"]);
        assert_eq!(f("", 9.0), [""]);
        // Whatever the room, nothing gets lost.
        let s = "fn main() { println!(\"你好 world\"); }\n\n    let x = 1;";
        for room in 1..40 { assert_eq!(f(s, room as f32).concat(), s.replace('\n', "")); }
    }

    #[test]
    fn a_slow_picture_holds_nobody_up() {
        // Answers "quick" with one pixel, and never answers anything else.
        let helper = || { let mut c = std::process::Command::new("sh"); c.args(["-c", r#"while read -r a b c hex; do case $hex in 717569636b) printf '\1\0\0\0\1\0\0\0\4\0\0\0\0\0\0\0\0\0\0\0abcd';; *) exec sleep 100;; esac; done"#]); c };
        let (limit, flag) = (Duration::from_millis(900), Arc::<AtomicBool>::default);
        let eyes = Eyes::with(|done| Pictures::with(helper, move |_| limit, done));
        let see = |file: &str, stop: &Arc<AtomicBool>| { let t = Instant::now(); (eyes.see(Path::new(file), [1, 1], stop).map(|g| g.data), t.elapsed()) };
        assert_eq!(see("quick", &flag()).0.unwrap(), b"abcd");
        // Too slow, though still wanted.
        let (got, took) = see("slow", &flag());
        assert!(got.is_none() && took >= limit && took < limit * 3, "{took:?}");
        assert!(see("quick", &flag()).0.is_some());
        // No longer wanted: neither it nor one behind it waits for the end.
        let stop = flag();
        std::thread::scope(|s| {
            let a = s.spawn(|| see("slow", &stop));
            std::thread::sleep(Duration::from_millis(60));
            let b = s.spawn(|| see("quick", &stop));
            std::thread::sleep(Duration::from_millis(60));
            stop.store(true, Relaxed);
            let (a, b) = (a.join().unwrap(), b.join().unwrap());
            assert!(a.0.is_none() && b.0.is_none() && a.1 < limit && b.1 < Duration::from_millis(250), "{:?} {:?}", a.1, b.1);
        });
        assert!(see("quick", &flag()).0.is_some());
    }

    #[test]
    fn a_look_inside_says_what_it_is() {
        let d = std::env::temp_dir().join(format!("bowu-look-{}", std::process::id()));
        std::fs::create_dir_all(d.join("dir")).unwrap();
        for (n, b) in [("a.txt", &b"x\r\ny"[..]), ("bin.txt", b"\0\x01"), ("empty.zip", b""), ("dir/in", b"")] { std::fs::write(d.join(n), b).unwrap(); }
        std::os::unix::fs::symlink("nowhere", d.join("link")).ok();
        let look = |n: &str| load(&Ask { entry: Entry::read(d.join(n)).unwrap(), room: [9, 9], order: (SortBy::Name, false, false), eyes: Eyes::new(), stop: Arc::default(), live: false, had: None }).unwrap().1;
        assert!(matches!(look("a.txt"), Loaded::Text(t) if t.text == "x\ny"));
        assert!(matches!(look("empty.zip"), Loaded::Text(t) if t.text.is_empty()));
        assert!(matches!(look("bin.txt"), Loaded::Plain));
        assert!(matches!(look("dir"), Loaded::Folder(f) if f.entries.len() == 1 && f.more == 0));
        assert!(matches!(look("link"), Loaded::Note(_)));
        // What can't be opened says the same here as once it was entered.
        let shut = Entry { is_dir: true, ..Entry::read(d.join("dir")).unwrap() };
        std::fs::remove_dir_all(d.join("dir")).unwrap();
        let why = bowu_core::list::list(&d.join("dir")).err().unwrap().to_string();
        assert!(matches!(load(&Ask { entry: shut, room: [9, 9], order: (SortBy::Name, false, false), eyes: Eyes::new(), stop: Arc::default(), live: false, had: None }).unwrap().1, Loaded::Shut(e) if e == why));
        let gone = Entry::read(d.join("a.txt")).unwrap();
        std::fs::remove_dir_all(&d).unwrap();
        assert!(matches!(load(&Ask { entry: gone, room: [9, 9], order: (SortBy::Name, false, false), eyes: Eyes::new(), stop: Arc::default(), live: false, had: None }).unwrap().1, Loaded::Note(_)));
    }
}

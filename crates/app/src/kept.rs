//! The last previews that took time to make, to show at once when someone comes back to them. Only in memory, as what's
//! in archives and documents can be private.

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use bowu_core::archive;
use bowu_core::list::{Entry, SortBy};
use bowu_core::mime::is_a;
use bowu_core::office::kind as office_kind;
use bowu_core::remote::is_remote;

use crate::preview::{Content, Spot};

/// As many bytes as are kept in all. That's three pictures as large as a window on a screen of 2560x1440, and next to it
/// nothing else counts.
const LIMIT: usize = 32 << 20;
/// Unused for this long, it goes.
const LONG: Duration = Duration::from_secs(300);
/// A list or text that time ran out for may get longer with more luck.
const CUT: Duration = Duration::from_secs(60);
/// Changed this shortly before it was read, a file may change again without its times telling.
const FRESH: Duration = Duration::from_secs(2);

/// Tells one state of a file from any other. Nobody can set the time of the last change to it by hand.
#[derive(Clone, PartialEq, Debug)]
pub struct Stamp { file: (u64, u64), size: u64, written: (i64, i64), changed: (i64, i64) }
impl Stamp {
    /// What nothing is kept of isn't asked for one, as each is a trip over the network where the file is far away.
    pub fn for_entry(e: &Entry) -> Option<Self> {
        let image = e.mime.starts_with("image/");
        let worth = !e.is_dir && (image || !is_remote(&e.path) && (office_kind(e.mime).is_some() || !is_a(e.mime, "text/plain")));
        worth.then(|| Self::of(&e.path)).flatten()
    }
    /// None where one file doesn't say it all. Not to be called where waiting matters.
    pub fn of(p: &Path) -> Option<Self> {
        let m = p.metadata().ok().filter(|_| archive::volumes(p).len() == 1)?;
        Some(Stamp { file: (m.dev(), m.ino()), size: m.size(), written: (m.mtime(), m.mtime_nsec()), changed: (m.ctime(), m.ctime_nsec()) })
    }
    /// Whether it had been left alone by then.
    pub fn settled(&self, by: SystemTime) -> bool {
        by.checked_sub(FRESH).and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok()).is_some_and(|t| [self.written.0, self.changed.0].iter().all(|s| *s < t.as_secs() as i64))
    }
}

/// What it was made for: a list for an order, a picture for a place, its room, and whether it may move there.
#[derive(Clone, Copy, PartialEq)]
pub struct For { pub order: (SortBy, bool), pub at: Spot, pub room: [u32; 2], pub live: bool }

struct One { id: u64, path: PathBuf, stamp: Stamp, made_for: For, content: Content, bytes: usize, made: Instant, used: Instant }
impl One {
    fn suits(&self, e: &Entry, f: &For) -> bool {
        self.path == e.path && match &self.content {
            Content::Folder(l) => (!archive::is_packed(e.mime) || self.made_for.order == f.order) && (l.pack.as_ref().is_none_or(|p| !p.cut) || self.made.elapsed() < CUT),
            Content::Picture(..) => For { order: f.order, ..self.made_for } == *f,
            // It doesn't say whether that's for its length or for the time.
            Content::Text { text, .. } => !text.more || self.made.elapsed() < CUT,
            _ => true,
        }
    }
}

/// The one used last is the last.
#[derive(Default)]
pub struct Kept { v: Vec<One>, next: u64 }
impl Kept {
    /// What there is for `e`. Whether it's still right, only the file can tell.
    pub fn find(&self, e: &Entry, f: &For) -> Option<(u64, Stamp)> { self.v.iter().rfind(|k| k.suits(e, f)).map(|k| (k.id, k.stamp.clone())) }
    pub fn take(&mut self, id: u64) -> Option<Content> {
        let mut k = self.v.remove(self.v.iter().position(|k| k.id == id)?);
        k.used = Instant::now();
        let c = again(&k.content);
        self.v.push(k);
        c
    }
    /// Remembers what was just made of `e`, if it's worth that. Without a stamp it can't be, and what was there is wrong too.
    pub fn put(&mut self, e: &Entry, stamp: Option<Stamp>, made_for: For, c: &Content) {
        self.v.retain(|k| k.path != e.path || Some(&k.stamp) == stamp.as_ref());
        let worth = match c { Content::Folder(f) => f.pack.is_some(), Content::Text { .. } => office_kind(e.mime).is_some(), Content::Picture(..) => true, _ => false };
        let (Some(stamp), true, bytes) = (stamp, worth, bytes(c)) else { return };
        if bytes > LIMIT { return; }
        // One of each kind and place is enough: while a window changes its size there's a new one all the time.
        self.v.retain(|k| k.path != e.path || std::mem::discriminant(&k.content) != std::mem::discriminant(c) || matches!(c, Content::Picture(..)) && (k.made_for.at, k.made_for.live) != (made_for.at, made_for.live));
        let mut left = LIMIT - bytes;
        let first = self.v.iter().rposition(|k| { let fits = k.bytes <= left; left = left.saturating_sub(k.bytes); !fits }).map_or(0, |i| i + 1);
        self.v.drain(..first);
        let Some(content) = again(c) else { return };
        self.next += 1;
        let now = Instant::now();
        self.v.push(One { id: self.next, path: e.path.clone(), stamp, made_for, content, bytes, made: now, used: now });
    }
    /// When all of it will have gone unused for too long. None if there's nothing.
    pub fn until(&self) -> Option<Instant> { self.v.last().map(|k| k.used + LONG) }
    /// Once the window comes to rest, and then once more when it's time. When the large preview isn't `open`, only the last of its pictures stays, as they're the big ones.
    pub fn rest(&mut self, open: bool) {
        let large = |k: &One| k.made_for.at == Spot::Over && matches!(k.content, Content::Picture(..));
        let last = self.v.iter().rfind(|k| large(k)).map(|k| k.id);
        self.v.retain(|k| k.used.elapsed() < LONG && (open || !large(k) || Some(k.id) == last));
        self.v.shrink_to_fit();
    }
}

/// The same once more, for what can be kept. Pictures are shared.
fn again(c: &Content) -> Option<Content> {
    Some(match c {
        Content::Folder(f) => Content::Folder(f.clone()),
        Content::Text { text, .. } => Content::Text { text: text.clone(), rows: vec![], of: [0; 2], line: 0.0 },
        Content::Picture(p, full, moves) => Content::Picture(p.clone(), *full, *moves),
        _ => return None,
    })
}
fn bytes(c: &Content) -> usize {
    match c {
        Content::Folder(f) => f.entries.iter().map(|e| size_of::<Entry>() + e.name.capacity() + e.path.capacity()).sum(),
        Content::Text { text, .. } => text.text.capacity() + text.heads.capacity() * 8,
        Content::Picture(p, ..) => p.data.len(),
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;
    use bowu_core::peek::{Folder, Pack, Text};
    use bowu_ui::paint::Pixels;
    use bowu_ui::window::Waker;
    use crate::state::App;

    fn picture(bytes: usize) -> Content { Content::Picture(Rc::new(Pixels { id: 1, w: 1, h: 1, mask: false, data: vec![0; bytes].into(), apart: None }), (1, 1), false) }
    fn list(cut: bool) -> Content { Content::Folder(Folder { pack: Some(Pack { cut, files: 7, size: None }), ..Folder::default() }) }
    fn text(s: &str) -> Content { Content::Text { text: Text { text: s.into(), ..Text::default() }, rows: vec![(0, 1)], of: [1; 2], line: 1.0 } }
    const FOR: For = For { order: (SortBy::Name, false), at: Spot::Side, room: [9, 9], live: false };
    const OVER: For = For { at: Spot::Over, room: [99, 99], live: true, ..FOR };
    fn put(k: &mut Kept, e: &Entry, f: For, c: Content) { k.put(e, Stamp::of(&e.path), f, &c); }

    #[test]
    fn only_what_fits_is_found() {
        let d = std::env::temp_dir().join(format!("bowu-kept-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let file = |n: &str| { std::fs::write(d.join(n), "12345").unwrap(); Entry::read(d.join(n)).unwrap() };
        let (zip, deb, doc, png, txt) = (file("a.zip"), file("a.deb"), file("a.docx"), file("a.png"), file("a.txt"));
        let mut k = Kept::default();
        // Lists and documents are the same in both places, unless there's another order.
        for e in [&zip, &deb] { put(&mut k, e, FOR, list(false)); }
        put(&mut k, &doc, FOR, text("x"));
        let down = For { order: (SortBy::Name, true), ..OVER };
        assert_eq!([&zip, &deb, &doc].map(|e| (k.find(e, &OVER).is_some(), k.find(e, &down).is_some())), [(true, false), (true, true), (true, true)]);
        let id = k.find(&doc, &OVER).unwrap().0;
        assert!(matches!(k.take(id), Some(Content::Text { text, rows, .. }) if text.text == "x" && rows.is_empty()));
        // A picture is for its place, and there's one for each.
        put(&mut k, &png, FOR, picture(4));
        assert!(k.find(&png, &FOR).is_some() && k.find(&png, &OVER).is_none());
        put(&mut k, &png, OVER, picture(4));
        for room in [[1, 2], [3, 4]] { put(&mut k, &png, For { room, ..FOR }, picture(4)); }
        assert_eq!([FOR, OVER, For { room: [3, 4], ..FOR }, For { live: false, ..OVER }].map(|f| k.find(&png, &f).is_some()), [false, true, true, false]);
        // Nothing that's quick, or says why there's nothing.
        for c in [text("x"), Content::Plain, Content::Note("已加密"), Content::Folder(Folder::default())] { put(&mut k, &txt, FOR, c); assert!(k.find(&txt, &FOR).is_none()); }
        // Time ran out for this one, so it's only good for a while.
        put(&mut k, &zip, FOR, list(true));
        assert!(k.find(&zip, &FOR).is_some());
        k.v.last_mut().unwrap().made -= CUT;
        assert!(k.find(&zip, &FOR).is_none());
        // Without a stamp nothing of it is right.
        k.put(&png, None, FOR, &picture(4));
        assert!(k.find(&png, &OVER).is_none());
        // What's in several files isn't told by one of them.
        let part = file("b.7z.001");
        assert!(Stamp::of(&part.path).is_some());
        file("b.7z.002");
        assert!(Stamp::of(&part.path).is_none());
        // The one that hasn't been used for longest goes first.
        let mut k = Kept::default();
        let v: Vec<Entry> = (0..5).map(|i| file(&format!("{i}.png"))).collect();
        for e in &v[..4] { put(&mut k, e, FOR, picture(LIMIT / 4)); }
        let id = k.find(&v[0], &FOR).unwrap().0;
        k.take(id).unwrap();
        put(&mut k, &v[4], FOR, picture(LIMIT / 4 + 1));
        assert_eq!([0, 1, 2, 3, 4].map(|i| k.find(&v[i], &FOR).is_some()), [true, false, false, true, true]);
        put(&mut k, &zip, FOR, picture(LIMIT + 1));
        assert_eq!(k.v.len(), 3);
        put(&mut k, &zip, FOR, picture(LIMIT));
        assert_eq!(k.v.len(), 1);
        k.rest(true);
        assert_eq!(k.v.len(), 1);
        k.v[0].used -= LONG;
        k.rest(true);
        assert_eq!((k.v.len(), k.until()), (0, None));
        // It's time once for all of them: when the one used last is due, which needn't be the one made last.
        for e in &v[..3] { put(&mut k, e, FOR, picture(4)); }
        for (i, k) in k.v.iter_mut().enumerate() { k.used -= LONG / (i as u32 + 2); }
        let id = k.v[0].id;
        k.take(id);
        assert_eq!(k.until(), Some(k.v.iter().map(|k| k.used).max().unwrap() + LONG));
        for k in &mut k.v { k.used -= LONG; }
        assert!(k.until().unwrap() <= Instant::now());
        k.rest(true);
        assert_eq!(k.until(), None);
        // A document that was cut is only good for a while too.
        for more in [false, true] {
            put(&mut k, &doc, FOR, Content::Text { text: Text { text: "x".into(), more, ..Text::default() }, rows: vec![], of: [0; 2], line: 0.0 });
            assert!(k.find(&doc, &FOR).is_some());
            k.v[0].made -= CUT;
            assert_eq!(k.find(&doc, &FOR).is_some(), !more);
        }
        // Of the large ones only the last stays when that preview is closed, and it really lets go of the others.
        let mut k = Kept::default();
        let c = picture(4);
        let Content::Picture(p, ..) = &c else { panic!() };
        for e in &v[..3] { put(&mut k, e, FOR, picture(4)); k.put(e, Stamp::of(&e.path), OVER, &c); }
        put(&mut k, &doc, OVER, text("x"));
        k.rest(true);
        assert_eq!((k.v.len(), Rc::strong_count(p)), (7, 4));
        k.rest(false);
        assert_eq!((k.v.len(), Rc::strong_count(p)), (5, 2));
        assert!(k.find(&v[2], &OVER).is_some() && k.find(&v[1], &OVER).is_none() && k.find(&v[1], &FOR).is_some() && k.find(&doc, &OVER).is_some());
        // Only what may be kept is asked for.
        std::fs::create_dir_all(d.join("dir")).unwrap();
        assert_eq!([&zip, &deb, &doc, &png, &txt, &Entry::read(d.join("dir")).unwrap()].map(|e| Stamp::for_entry(e).is_some()), [true, true, true, true, false, false]);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_file_that_changed_shows_nothing_old() {
        let d = std::env::temp_dir().join(format!("bowu-back-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("a.docx");
        std::fs::write(&p, "12345").unwrap();
        let e = Entry::read(p.clone()).unwrap();
        let was = Stamp::of(&p).unwrap();
        assert!(!was.settled(SystemTime::now()) && was.settled(SystemTime::now() + FRESH * 2));
        let mut s = App::new(bowu_core::theme::load(), Waker::idle(), None, vec![d.clone().into()]);
        // Whether the old one is on screen, once the file has been looked at.
        let look = |s: &mut App, at: Spot| {
            s.previews = Kept::default();
            s.previews.put(&e, Some(was.clone()), FOR, &text("old"));
            s.spot(at).shown = None;
            s.start_look(at, e.clone(), [9, 9]);
            let until = Instant::now() + Duration::from_secs(20);
            while s.spot(at).shown.is_none() { assert!(Instant::now() < until); s.await_over(Duration::from_millis(20), |s| (if at == Spot::Side { &s.preview } else { &s.over }).shown.is_some()); }
            let old = matches!(&s.spot(at).shown, Some(x) if matches!(&x.content, Content::Text { text, .. } if text.text == "old"));
            assert_eq!(old, s.previews.find(&e, &FOR).is_some());
            old
        };
        assert!(look(&mut s, Spot::Side) && look(&mut s, Spot::Over));
        // Gone between being found and being fetched, it's made anew, once.
        s.previews = Kept::default();
        s.spot(Spot::Side).shown = None;
        s.previews.put(&e, Some(was.clone()), FOR, &text("old"));
        s.start_look(Spot::Side, e.clone(), [9, 9]);
        s.previews = Kept::default();
        s.await_over(Duration::from_secs(20), |s| s.preview.next().is_some());
        s.start_look(Spot::Side, e.clone(), [9, 9]);
        s.await_over(Duration::from_secs(20), |s| s.preview.shown.is_some());
        assert!(s.preview.shown.is_some() && s.preview.next().is_none());
        // As long as before, and even with its time set back.
        std::fs::write(&p, "54321").unwrap();
        assert!(std::process::Command::new("touch").arg("-d").arg(format!("@{}.{:09}", was.written.0, was.written.1)).arg(&p).status().unwrap().success());
        let now = Entry::read(p.clone()).unwrap();
        assert_eq!((now.modified, now.size), (e.modified, e.size));
        assert!(!look(&mut s, Spot::Side));
        // Another in its place, and none.
        std::fs::rename(&p, d.join("b.docx")).unwrap();
        assert!(!look(&mut s, Spot::Side));
        std::fs::write(&p, "12345").unwrap();
        assert!(!look(&mut s, Spot::Over));
        std::fs::remove_dir_all(&d).unwrap();
    }
}

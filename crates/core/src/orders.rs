//! Folders that have an order of their own. All windows share one file, with the one used last at the end.

use std::collections::HashSet;
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use crate::list::SortBy;

/// So many folders are remembered.
const MOST: usize = 500;
/// More than that many of them never take.
const LARGEST: u64 = 8 << 20;

/// By what, and whether it's the other way round.
pub type Order = (SortBy, bool);

/// The folders with theirs.
type List = Vec<(PathBuf, Order)>;
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Orders { all: List, /** What couldn't be written down so far. With none, the folder has no order any more. */ own: Vec<(PathBuf, Option<Order>)> }

fn file() -> PathBuf { crate::config_dir().join("bowu/orders") }

/// What's in the file, if all of it can be read. Nothing is if there's none.
fn load(f: &Path) -> io::Result<List> {
    // Something that isn't a file could keep the window waiting.
    let f = match File::options().read(true).custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32).open(f) { Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]), f => f? };
    if !f.metadata()?.is_file() { return Err(io::ErrorKind::InvalidInput.into()); }
    let mut b = vec![];
    f.take(LARGEST).read_to_end(&mut b)?;
    Ok(read(&String::from_utf8_lossy(&b)))
}
/// Lines that say nothing are left out.
fn read(s: &str) -> List {
    let mut v = vec![];
    for l in s.lines() {
        let mut w = l.splitn(3, ' ');
        let (Some(by), Some(down), Some(p)) = (w.next().and_then(SortBy::of), w.next(), w.next().and_then(crate::from_uri)) else { continue };
        if ["up", "down"].contains(&down) { put(&mut v, p, (by, down == "down")); }
    }
    v
}
fn text(v: &List) -> String { v.iter().map(|(p, (by, down))| format!("{} {} {}\n", by.key(), if *down { "down" } else { "up" }, crate::to_uri(p))).collect() }

fn of(v: &List, d: &Path) -> Option<Order> { v.iter().find(|o| o.0 == d).map(|o| o.1) }
fn put(v: &mut List, d: PathBuf, o: Order) {
    v.retain(|x| x.0 != d);
    v.push((d, o));
    v.drain(..v.len().saturating_sub(MOST));
}
fn lay(v: &mut List, own: &[(PathBuf, Option<Order>)]) { for (d, o) in own { match o { Some(o) => put(v, d.clone(), *o), None => v.retain(|x| x.0 != *d) } } }
/// What makes one of the other.
fn between(a: &List, b: &List) -> Vec<(PathBuf, Option<Order>)> {
    let gone = a.iter().filter(|o| of(b, &o.0).is_none()).map(|o| (o.0.clone(), None));
    gone.chain(b.iter().filter(|o| of(a, &o.0) != Some(o.1)).map(|o| (o.0.clone(), Some(o.1)))).collect()
}

/// Folders have another name or place now, in the order that was done. There may be very many of them.
fn follow(v: &mut List, moves: &[(PathBuf, PathBuf)]) {
    let ways = |v: &List| v.iter().flat_map(|o| o.0.ancestors().map(Path::to_owned)).collect::<HashSet<_>>();
    let mut known = ways(v);
    for (a, b) in moves {
        // None of them is in there.
        if !known.contains(a) && !known.contains(b) { continue; }
        // What was there before isn't any more.
        v.retain(|o| o.0.starts_with(a) || !o.0.starts_with(b));
        for (p, _) in &mut *v { if let Ok(r) = p.strip_prefix(a) { *p = if r.as_os_str().is_empty() { b.clone() } else { b.join(r) }; } }
        known = ways(v);
    }
}

impl Orders {
    pub fn load() -> Self { let mut v = Self::default(); v.reload(); v }
    /// Another window has changed the file. True if that changes anything here.
    pub fn reload(&mut self) -> bool { self.reload_from(&file()) }
    fn reload_from(&mut self, f: &Path) -> bool {
        // What can't be read stays as it was.
        let Ok(mut v) = load(f) else { return false };
        lay(&mut v, &self.own);
        std::mem::replace(&mut self.all, v) != self.all
    }
    pub fn of(&self, d: &Path) -> Option<Order> { of(&self.all, d) }

    /// Changes what's in the file, which other windows may have changed since, and takes over what they have. Whatever can't be
    /// written down stays in force here, and goes along the next time.
    fn change(&mut self, f: &Path, how: impl FnOnce(&mut List)) -> io::Result<()> {
        let dir = f.parent().unwrap();
        let turn = std::fs::create_dir_all(dir).and_then(|()| File::open(dir));
        // Nobody else writes meanwhile. Where that can't be had, it goes without.
        if let Ok(t) = &turn { t.lock().ok(); }
        let there = load(f);
        if let Ok(v) = &there { self.all.clone_from(v); lay(&mut self.all, &self.own); }
        let was = self.all.clone();
        how(&mut self.all);
        match there {
            Ok(v) => {
                let r = if self.all == v { Ok(()) } else { crate::places::replace(f, &text(&self.all)) };
                self.own = if r.is_ok() { vec![] } else { between(&v, &self.all) };
                r
            }
            // Nothing is written over what nobody knows.
            Err(e) => {
                for (d, o) in between(&was, &self.all) { self.own.retain(|x| x.0 != d); self.own.push((d, o)); }
                self.own.drain(..self.own.len().saturating_sub(MOST * 2));
                Err(e)
            }
        }
    }
    /// Has a folder keep this order, or with none follow the general one again.
    pub fn set(&mut self, d: &Path, o: Option<Order>) -> io::Result<()> { self.set_in(&file(), d, o) }
    fn set_in(&mut self, f: &Path, d: &Path, o: Option<Order>) -> io::Result<()> { self.change(f, |v| lay(v, &[(d.to_owned(), o)])) }
    /// A folder is opened. That's written down only once so many others have been used since that it matters.
    pub fn used(&mut self, d: &Path) -> io::Result<()> { self.used_in(&file(), d) }
    fn used_in(&mut self, f: &Path, d: &Path) -> io::Result<()> {
        if self.all.iter().rev().take(MOST / 2).any(|o| o.0 == d) { return Ok(()); }
        let Some(o) = self.of(d) else { return Ok(()) };
        self.change(f, |v| { let o = of(v, d).unwrap_or(o); put(v, d.to_owned(), o); })
    }
    /// Folders have another name or place now, in the order that was done. What's in them went along.
    pub fn follow(&mut self, moves: &[(PathBuf, PathBuf)]) -> io::Result<()> { self.follow_in(&file(), moves) }
    fn follow_in(&mut self, f: &Path, moves: &[(PathBuf, PathBuf)]) -> io::Result<()> {
        if self.all.is_empty() || moves.is_empty() { return Ok(()); }
        self.change(f, |v| follow(v, moves))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use SortBy::*;
    const NEW: Order = (Modified, true);
    fn p(s: &str) -> PathBuf { s.into() }
    fn load_from(f: &Path) -> Orders { let mut v = Orders::default(); v.reload_from(f); v }

    #[test]
    fn a_damaged_file_is_no_trouble() {
        let v = read("modified down file:///a\nsize up file:///b%20%0Ac\n\nsize up\nsize side file:///x\nweight up file:///x\nname up http://x\nname up /x\n\u{0}\u{fffd}\nmodified up file:///a\n");
        assert_eq!(v, [(p("/b \nc"), (Size, false)), (p("/a"), (Modified, false))]);
        assert_eq!(read(&text(&v)), v);
        let d = tempfile::tempdir().unwrap();
        for b in [&[0xff, 0xfe, 0, 10][..], &[b'x'; 9 << 20], b""] {
            let f = d.path().join("orders");
            std::fs::write(&f, b).unwrap();
            let mut v = load_from(&f);
            assert_eq!(v, Orders::default());
            v.set_in(&f, &p("/a"), Some(NEW)).unwrap();
            assert_eq!(std::fs::read_to_string(&f).unwrap(), "modified down file:///a\n");
        }
        // Not even a file.
        assert_eq!(load_from(d.path()), Orders::default());
    }
    #[test]
    fn windows_dont_overwrite_each_others() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("new/orders");
        std::thread::scope(|s| for n in 0..8 { let f = &f; s.spawn(move || { let mut v = Orders::default(); for i in 0..20 { v.set_in(f, &p(&format!("/{n}/{i}")), Some(NEW)).unwrap(); } }); });
        let mut v = load_from(&f);
        assert_eq!(v.all.len(), 160);
        // One that knows nothing of the others' yet.
        Orders::default().set_in(&f, &p("/0/0"), None).unwrap();
        v.set_in(&f, &p("/0/1"), Some((Type, false))).unwrap();
        assert!(v.all.len() == 159 && v.of(&p("/0/0")).is_none() && v.of(&p("/0/1")) == Some((Type, false)) && v == load_from(&f));
        assert_eq!(std::fs::read_dir(f.parent().unwrap()).unwrap().count(), 1);
    }
    #[test]
    fn those_longest_unused_go() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("orders");
        let mut v = Orders { all: (0..MOST).map(|i| (p(&format!("/{i}")), NEW)).collect(), own: vec![] };
        std::fs::write(&f, text(&v.all)).unwrap();
        // Lately used, or without an order: nothing's written.
        let was = f.metadata().unwrap().modified().unwrap();
        for d in ["/499", "/250", "/none"] { v.used_in(&f, &p(d)).unwrap(); }
        assert_eq!(f.metadata().unwrap().modified().unwrap(), was);
        v.used_in(&f, &p("/0")).unwrap();
        v.set_in(&f, &p("/new"), Some(NEW)).unwrap();
        assert!(v.all.len() == MOST && v.of(&p("/0")).is_some() && v.of(&p("/1")).is_none() && v.of(&p("/2")).is_some() && v == load_from(&f));
    }
    #[test]
    fn they_go_where_the_folder_goes() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("orders");
        let mut v = Orders::default();
        for (n, o) in [("/a", NEW), ("/a/in", (Size, false)), ("/ab", (Type, true)), ("/z", (Name, true)), ("/z/in", NEW)] { v.set_in(&f, &p(n), Some(o)).unwrap(); }
        // By way of another name, and where there had been one with an order.
        v.follow_in(&f, &[(p("/a"), p("/tmp")), (p("/tmp"), p("/z")), (p("/file"), p("/other"))]).unwrap();
        assert_eq!(v.all, [(p("/z"), NEW), (p("/z/in"), (Size, false)), (p("/ab"), (Type, true))]);
        assert_eq!(v, load_from(&f));
    }
    #[test]
    fn what_cant_be_written_is_kept() {
        let d = tempfile::tempdir().unwrap();
        let (f, away) = (d.path().join("orders"), d.path().join("away"));
        let all = |v: &Orders, n: &[&str]| n.iter().all(|n| v.of(&p(n)) == Some(NEW)) && v.all.len() == n.len();
        let mut v = Orders::default();
        for n in ["/old", "/less"] { v.set_in(&f, &p(n), Some(NEW)).unwrap(); }
        // It can be read, but nobody can write it: a folder is where the new one would go.
        let part = d.path().join(format!(".orders.{}", std::process::id()));
        std::fs::create_dir(&part).unwrap();
        for n in ["/a", "/b"] { assert!(v.set_in(&f, &p(n), Some(NEW)).is_err()); }
        assert!(v.set_in(&f, &p("/less"), None).is_err() && v.follow_in(&f, &[(p("/b"), p("/c"))]).is_err());
        assert!(all(&v, &["/old", "/a", "/c"]) && load_from(&f).all.len() == 2);
        // Another window's change leaves it in force.
        std::fs::write(&f, "modified down file:///old\nmodified down file:///less\nmodified down file:///theirs\n").unwrap();
        assert!(v.reload_from(&f) && !v.reload_from(&f) && all(&v, &["/old", "/theirs", "/a", "/c"]));
        // Once it can be written all of it is.
        std::fs::remove_dir(&part).unwrap();
        v.set_in(&f, &p("/d"), Some(NEW)).unwrap();
        assert!(all(&v, &["/old", "/theirs", "/a", "/c", "/d"]) && v == load_from(&f));
        // A disk that fails as it's read. Nothing's written then.
        std::fs::rename(&f, &away).unwrap();
        std::os::unix::fs::symlink("/proc/self/mem", &f).unwrap();
        assert!(load(&f).is_err() && !v.reload_from(&f));
        let mut late = load_from(&f);
        for v in [&mut v, &mut late] { assert!(v.set_in(&f, &p("/e"), Some(NEW)).is_err() && v.set_in(&f, &p("/a"), None).is_err()); }
        assert!(all(&v, &["/old", "/theirs", "/c", "/d", "/e"]) && all(&late, &["/e"]) && f.is_symlink());
        std::fs::rename(&away, &f).unwrap();
        late.set_in(&f, &p("/f"), Some(NEW)).unwrap();
        // It had never heard of the one it was to forget.
        assert!(all(&late, &["/old", "/theirs", "/a", "/c", "/d", "/e", "/f"]) && late == load_from(&f));
    }
    #[test]
    fn many_moves_take_no_time() {
        let mut v: List = (0..MOST).map(|i| (p(&format!("/home/me/some/folder/{i}/in")), NEW)).collect();
        let mut m: Vec<_> = (0..100_000).map(|i| (p(&format!("/home/me/from/here/{i}.txt")), p(&format!("/home/me/to/there/{i}.txt")))).collect();
        m.push((p("/home/me/some/folder/7"), p("/home/me/to/7")));
        let t = std::time::Instant::now();
        follow(&mut v, &m);
        eprintln!("{:?}", t.elapsed());
        assert!(v.len() == MOST && v[7].0 == p("/home/me/to/7/in") && v[8].0 == p("/home/me/some/folder/8/in"));
        // Comparing each with each takes a hundred times as long.
        assert!(t.elapsed() < std::time::Duration::from_secs(5));
    }
}

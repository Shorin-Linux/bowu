//! Folders that have an order of their own. All windows share one file, with the one used last at the end.

use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use crate::list::SortBy;

/// So many folders are remembered.
const MOST: usize = 500;
/// More than that many of them never take.
const LARGEST: u64 = 4 << 20;

/// By what, and whether it's the other way round.
pub type Order = (SortBy, bool);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Orders(Vec<(PathBuf, Order)>);

fn file() -> PathBuf { crate::config_dir().join("bowu/orders") }

impl Orders {
    pub fn load() -> Self { Self::load_from(&file()) }
    fn load_from(f: &Path) -> Self {
        let mut b = vec![];
        if let Ok(f) = File::open(f) && f.metadata().is_ok_and(|m| m.is_file()) { f.take(LARGEST).read_to_end(&mut b).ok(); }
        Self::read(&String::from_utf8_lossy(&b))
    }
    /// Lines that say nothing are left out.
    fn read(s: &str) -> Self {
        let mut v = Orders::default();
        for l in s.lines() {
            let mut w = l.splitn(3, ' ');
            let (Some(by), Some(down), Some(p)) = (w.next().and_then(SortBy::of), w.next(), w.next().and_then(crate::from_uri)) else { continue };
            if ["up", "down"].contains(&down) { v.put(p, (by, down == "down")); }
        }
        v
    }
    fn text(&self) -> String { self.0.iter().map(|(p, (by, down))| format!("{} {} {}\n", by.key(), if *down { "down" } else { "up" }, crate::to_uri(p))).collect() }

    pub fn of(&self, d: &Path) -> Option<Order> { self.0.iter().find(|o| o.0 == d).map(|o| o.1) }
    fn put(&mut self, d: PathBuf, o: Order) {
        self.0.retain(|x| x.0 != d);
        self.0.push((d, o));
        self.0.drain(..self.0.len().saturating_sub(MOST));
    }

    /// Changes what's in the file, which other windows may have changed since, and takes over what they have.
    fn change(&mut self, f: &Path, how: impl FnOnce(&mut Self)) -> io::Result<()> {
        let dir = f.parent().unwrap();
        let turn = std::fs::create_dir_all(dir).and_then(|()| File::open(dir));
        // Nobody else writes meanwhile. Where that can't be had, it goes without.
        if let Ok(t) = &turn { t.lock().ok(); }
        *self = Self::load_from(f);
        let was = self.clone();
        how(self);
        if *self == was { Ok(()) } else { crate::places::replace(f, &self.text()) }
    }
    /// Has a folder keep this order, or with none follow the general one again.
    pub fn set(&mut self, d: &Path, o: Option<Order>) -> io::Result<()> { self.set_in(&file(), d, o) }
    fn set_in(&mut self, f: &Path, d: &Path, o: Option<Order>) -> io::Result<()> {
        self.change(f, |v| match o { Some(o) => v.put(d.to_owned(), o), None => v.0.retain(|x| x.0 != d) })
    }
    /// A folder is opened. That's written down only once so many others have been used since that it matters.
    pub fn used(&mut self, d: &Path) -> io::Result<()> { self.used_in(&file(), d) }
    fn used_in(&mut self, f: &Path, d: &Path) -> io::Result<()> {
        if self.0.iter().rev().take(MOST / 2).any(|o| o.0 == d) { return Ok(()); }
        let Some(o) = self.of(d) else { return Ok(()) };
        self.change(f, |v| { let o = v.of(d).unwrap_or(o); v.put(d.to_owned(), o); })
    }
    /// Folders have another name or place now, in the order that was done. What's in them went along.
    pub fn follow(&mut self, moves: &[(PathBuf, PathBuf)]) -> io::Result<()> { self.follow_in(&file(), moves) }
    fn follow_in(&mut self, f: &Path, moves: &[(PathBuf, PathBuf)]) -> io::Result<()> {
        if self.0.is_empty() || moves.is_empty() { return Ok(()); }
        self.change(f, |v| for (a, b) in moves {
            // What was there before isn't any more.
            v.0.retain(|o| o.0.starts_with(a) || !o.0.starts_with(b));
            for (p, _) in &mut v.0 { if let Ok(r) = p.strip_prefix(a) { *p = if r.as_os_str().is_empty() { b.clone() } else { b.join(r) }; } }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use SortBy::*;
    const NEW: Order = (Modified, true);
    fn p(s: &str) -> PathBuf { s.into() }

    #[test]
    fn a_damaged_file_is_no_trouble() {
        let v = Orders::read("modified down file:///a\nsize up file:///b%20%0Ac\n\nsize up\nsize side file:///x\nweight up file:///x\nname up http://x\nname up /x\n\u{0}\u{fffd}\nmodified up file:///a\n");
        assert_eq!(v.0, [(p("/b \nc"), (Size, false)), (p("/a"), (Modified, false))]);
        assert_eq!(Orders::read(&v.text()), v);
        let d = tempfile::tempdir().unwrap();
        for b in [&[0xff, 0xfe, 0, 10][..], &[b'x'; 9 << 20], b""] {
            let f = d.path().join("orders");
            std::fs::write(&f, b).unwrap();
            let mut v = Orders::load_from(&f);
            assert_eq!(v, Orders::default());
            v.set_in(&f, &p("/a"), Some(NEW)).unwrap();
            assert_eq!(std::fs::read_to_string(&f).unwrap(), "modified down file:///a\n");
        }
        // Not even a file.
        assert_eq!(Orders::load_from(d.path()), Orders::default());
    }
    #[test]
    fn windows_dont_overwrite_each_others() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("new/orders");
        std::thread::scope(|s| for n in 0..8 { let f = &f; s.spawn(move || { let mut v = Orders::default(); for i in 0..20 { v.set_in(f, &p(&format!("/{n}/{i}")), Some(NEW)).unwrap(); } }); });
        let mut v = Orders::load_from(&f);
        assert_eq!(v.0.len(), 160);
        // One that knows nothing of the others' yet.
        Orders::default().set_in(&f, &p("/0/0"), None).unwrap();
        v.set_in(&f, &p("/0/1"), Some((Type, false))).unwrap();
        assert!(v.0.len() == 159 && v.of(&p("/0/0")).is_none() && v.of(&p("/0/1")) == Some((Type, false)) && v == Orders::load_from(&f));
        assert_eq!(std::fs::read_dir(f.parent().unwrap()).unwrap().count(), 1);
    }
    #[test]
    fn those_longest_unused_go() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("orders");
        let mut v = Orders((0..MOST).map(|i| (p(&format!("/{i}")), NEW)).collect());
        std::fs::write(&f, v.text()).unwrap();
        // Lately used, or without an order: nothing's written.
        let was = f.metadata().unwrap().modified().unwrap();
        for d in ["/499", "/250", "/none"] { v.used_in(&f, &p(d)).unwrap(); }
        assert_eq!(f.metadata().unwrap().modified().unwrap(), was);
        v.used_in(&f, &p("/0")).unwrap();
        v.set_in(&f, &p("/new"), Some(NEW)).unwrap();
        assert!(v.0.len() == MOST && v.of(&p("/0")).is_some() && v.of(&p("/1")).is_none() && v.of(&p("/2")).is_some() && v == Orders::load_from(&f));
    }
    #[test]
    fn they_go_where_the_folder_goes() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("orders");
        let mut v = Orders::default();
        for (n, o) in [("/a", NEW), ("/a/in", (Size, false)), ("/ab", (Type, true)), ("/z", (Name, true)), ("/z/in", NEW)] { v.set_in(&f, &p(n), Some(o)).unwrap(); }
        // By way of another name, and where there had been one with an order.
        v.follow_in(&f, &[(p("/a"), p("/tmp")), (p("/tmp"), p("/z")), (p("/file"), p("/other"))]).unwrap();
        assert_eq!(v.0, [(p("/z"), NEW), (p("/z/in"), (Size, false)), (p("/ab"), (Type, true))]);
        assert_eq!(v, Orders::load_from(&f));
    }
}

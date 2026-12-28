//! Copy, move, rename, trash. Nothing here overwrites a file: names are claimed atomically, and
//! "replace" sends the old file to the trash first.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

use rustix::fs::{CWD, RenameFlags, renameat_with};
use rustix::io::Errno;

use crate::disk::Disk;

#[derive(Default)]
pub struct Progress {
    pub done: AtomicU64,
    pub total: AtomicU64,
    pub cancel: AtomicBool,
    /// It's too late to cancel.
    pub settled: AtomicBool,
    /// Nothing tells how much is really written.
    pub blind: AtomicBool,
}

impl Progress {
    pub(crate) fn check(&self) -> io::Result<()> {
        if self.cancel.load(Relaxed) { Err(io::Error::new(io::ErrorKind::Interrupted, "已取消")) } else { Ok(()) }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conflict { KeepBoth, Skip, Replace }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind { Copy, Move, Link }

#[derive(Default, Debug)]
pub struct Report {
    /// What was made: source and result.
    pub made: Vec<(PathBuf, PathBuf)>,
    /// What went to the trash to make room.
    pub replaced: Vec<TrashItem>,
    pub errors: Vec<String>,
    pub cancelled: bool,
}

/// `name (n).ext`, keeping double endings like `.tar.gz` together.
pub fn numbered(name: &str, n: u32, is_dir: bool) -> String {
    if n == 0 { return name.to_owned(); }
    let dot = if is_dir { None } else { name.char_indices().skip(1).filter(|c| c.1 == '.').map(|c| c.0).last() };
    let dot = dot.map(|d| name[..d].strip_suffix(".tar").filter(|s| !s.is_empty()).map_or(d, str::len));
    match dot {
        Some(d) => format!("{} ({n}){}", &name[..d], &name[d..]),
        None => format!("{name} ({n})"),
    }
}

/// Tries `make` on free names until one isn't taken.
fn claim<T>(dir: &Path, name: &str, is_dir: bool, make: impl Fn(&Path) -> io::Result<T>) -> io::Result<(PathBuf, T)> {
    for n in 0..10_000 {
        let to = dir.join(numbered(name, n, is_dir));
        match make(&to) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
            Ok(t) => return Ok((to, t)),
        }
    }
    Err(io::Error::other("重名的文件太多"))
}

fn exists(p: &Path) -> bool { p.symlink_metadata().is_ok() }

/// Names in `sources` that `dir` already has, not counting the files themselves.
pub fn conflicts(sources: &[PathBuf], dir: &Path) -> Vec<String> {
    sources.iter().filter(|s| s.parent() != Some(dir)).filter_map(|s| s.file_name()).filter(|n| exists(&dir.join(n))).map(|n| n.to_string_lossy().into_owned()).collect()
}

/// Renames without ever replacing the target.
fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    match renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE) {
        // Some file systems (NTFS, some FUSE ones) can't do that in one step.
        Err(Errno::INVAL | Errno::NOSYS | Errno::OPNOTSUPP) => {
            if exists(to) { return Err(io::ErrorKind::AlreadyExists.into()); }
            fs::rename(from, to)
        }
        r => r.map_err(Into::into),
    }
}

/// Moves a finished `from` to a free name like `name` in `dir`, on the same file system.
pub(crate) fn place(from: &Path, dir: &Path, name: &str) -> io::Result<PathBuf> {
    let m = from.symlink_metadata()?;
    // Moving a folder writes to it, which an archive's own permissions may forbid.
    let locked = m.is_dir() && m.mode() & 0o200 == 0;
    if locked { fs::set_permissions(from, fs::Permissions::from_mode(m.mode() & 0o7777 | 0o700))?; }
    let to = claim(dir, name, m.is_dir(), |to| rename_new(from, to))?.0;
    if locked { fs::set_permissions(&to, m.permissions()).ok(); }
    Ok(to)
}

/// Writes a new file, with a number in its name if that's taken.
pub fn save_new(dir: &Path, name: &str, data: &[u8]) -> io::Result<PathBuf> {
    let (to, mut f) = claim(dir, name, false, |p| OpenOptions::new().write(true).create_new(true).open(p))?;
    if let Err(e) = f.write_all(data).and_then(|()| f.sync_all()) { fs::remove_file(&to).ok(); return Err(e); }
    Ok(to)
}

pub fn valid_name(name: &str) -> io::Result<()> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\0']) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "名称不能为空，也不能包含 /"));
    }
    Ok(())
}

pub fn rename(from: &Path, name: &str) -> io::Result<PathBuf> {
    valid_name(name)?;
    let to = from.with_file_name(name);
    if to == from { return Ok(to); }
    rename_new(from, &to).map_err(|e| if e.kind() == io::ErrorKind::AlreadyExists { io::Error::new(e.kind(), format!("“{name}”已存在")) } else { e })?;
    Ok(to)
}

pub fn new_dir(dir: &Path, name: &str) -> io::Result<PathBuf> {
    valid_name(name)?;
    claim(dir, name, true, |p| fs::create_dir(p)).map(|r| r.0)
}

/// An empty file, or a copy of `template`.
pub fn new_file(dir: &Path, name: &str, template: Option<&Path>) -> io::Result<PathBuf> {
    valid_name(name)?;
    let (to, mut f) = claim(dir, name, false, |p| OpenOptions::new().write(true).create_new(true).open(p))?;
    if let Some(t) = template {
        let r = File::open(t).and_then(|mut s| { io::copy(&mut s, &mut f)?; f.set_permissions(s.metadata()?.permissions()) });
        if let Err(e) = r { fs::remove_file(&to).ok(); return Err(e); }
    }
    Ok(to)
}

/// Bytes in files under `p`, not following links.
pub fn total_size(p: &Path, stop: &AtomicBool) -> (u64, u64) {
    let Ok(m) = p.symlink_metadata() else { return (0, 0) };
    if !m.is_dir() { return (m.len(), 1); }
    let mut sum = (0, 1);
    for e in fs::read_dir(p).into_iter().flatten().flatten() {
        if stop.load(Relaxed) { break; }
        let (b, n) = total_size(&e.path(), stop);
        sum = (sum.0 + b, sum.1 + n);
    }
    sum
}

fn copy_data(from: &Path, to: &Path, m: &fs::Metadata, d: &mut Disk) -> io::Result<()> {
    let mut src = File::open(from)?;
    // Private until it's complete; the real mode comes last.
    let dst = OpenOptions::new().write(true).create_new(true).mode(0o600).open(to)?;
    let r = if rustix::fs::ioctl_ficlone(&dst, &src).is_ok() { d.cloned(m.len()); finish(&dst, m); Ok(()) } else { d.write(&mut src, dst, to, m.len(), |f| finish(f, m)) };
    // Only ever removes the unfinished file made above.
    if r.is_err() { fs::remove_file(to).ok(); }
    r
}

fn finish(f: &File, m: &fs::Metadata) {
    // FAT and some network drives keep neither, which isn't worth failing for.
    f.set_permissions(fs::Permissions::from_mode(m.mode() & 0o777)).ok();
    if let (Ok(a), Ok(t)) = (m.accessed(), m.modified()) { f.set_times(fs::FileTimes::new().set_accessed(a).set_modified(t)).ok(); }
}

/// Copies to exactly `to`, which must not exist. `copied` gets every source in the order it can be removed.
fn copy_tree(from: &Path, to: &Path, d: &mut Disk, copied: &mut Vec<PathBuf>) -> io::Result<()> {
    d.check()?;
    // Only what's before this one, so that what a transfer brings last is always in the batch that's still open.
    d.step()?;
    let m = from.symlink_metadata()?;
    let kind = m.file_type();
    if kind.is_symlink() {
        std::os::unix::fs::symlink(fs::read_link(from)?, to)?;
        d.made();
    } else if kind.is_dir() {
        fs::DirBuilder::new().mode(0o700).create(to)?;
        for e in fs::read_dir(from)? {
            let e = e?;
            copy_tree(&e.path(), &to.join(e.file_name()), d, copied).map_err(|x| if x.kind() == io::ErrorKind::Interrupted { x } else { with_path(x, &e.path()) })?;
        }
        finish(&File::open(to)?, &m);
        d.made();
    } else if kind.is_file() {
        copy_data(from, to, &m, d)?;
    } else {
        return Err(io::Error::other("不是普通文件，不能复制"));
    }
    copied.push(from.to_owned());
    Ok(())
}

fn with_path(e: io::Error, p: &Path) -> io::Error {
    let s = e.to_string();
    // "Input/output error" isn't one.
    if s.starts_with('/') || s.contains("：/") { e } else { io::Error::new(e.kind(), format!("{}：{s}", p.display())) }
}

/// What a transfer brings and what it has made, by path and by what's there: a linked folder gives a file a second path,
/// and some file systems don't tell capitals apart.
#[derive(Default)]
struct Ours { from: Vec<(PathBuf, PathBuf, Option<(u64, u64)>)>, made: Vec<Option<(u64, u64)>> }
impl Ours {
    fn id(p: &Path) -> Option<(u64, u64)> { p.symlink_metadata().ok().map(|m| (m.dev(), m.ino())) }
    /// Without links on the way there. The last part may be one itself.
    fn real(p: &Path) -> PathBuf { match (p.parent().and_then(|d| d.canonicalize().ok()), p.file_name()) { (Some(d), Some(n)) => d.join(n), _ => p.to_owned() } }
    fn new(sources: &[PathBuf]) -> Self { Ours { from: sources.iter().map(|s| (s.clone(), Self::real(s), Self::id(s))).collect(), made: vec![] } }
    /// Whether `target` was made by this same transfer or is still to be handled by it, or has such a file inside. It isn't "the old one" then.
    fn has(&self, target: &Path, from: &Path) -> bool {
        let (real, id) = (Self::real(target), Self::id(target));
        id.is_some() && self.made.contains(&id) || self.from.iter().any(|(s, r, i)| s != from && (s.starts_with(target) || r.starts_with(&real) || i.is_some() && *i == id))
    }
}

/// Brings one thing. If it was copied, there's a list of what was, and nothing says yet that it's on the disk.
fn one(kind: Kind, from: &Path, dir: &Path, how: Conflict, d: &mut Disk, ours: impl Fn(&Path) -> bool, old: &mut Option<TrashItem>) -> io::Result<Option<(PathBuf, Option<Vec<PathBuf>>)>> {
    let name = from.file_name().ok_or_else(|| io::Error::other("不能操作这个位置"))?;
    let name = name.to_str().ok_or_else(|| io::Error::other("文件名不是有效的 UTF-8"))?;
    let m = from.symlink_metadata()?;
    let same_dir = from.parent() == Some(dir);
    if kind == Kind::Move && same_dir { return Ok(None); }
    if m.is_dir() && kind != Kind::Link {
        let (src, dst) = (from.canonicalize()?, dir.canonicalize()?);
        if dst.starts_with(&src) { return Err(io::Error::other("不能把文件夹放进自身")); }
    }
    let target = dir.join(name);
    if !same_dir && exists(&target) {
        match how {
            Conflict::Skip => return Ok(None),
            Conflict::KeepBoth => {}
            Conflict::Replace if ours(&target) => {}
            Conflict::Replace => {
                // A hard link or another path to the same file: trashing the target would lose the source.
                let t = target.symlink_metadata()?;
                if (t.dev(), t.ino()) == (m.dev(), m.ino()) { return Ok(None); }
                if from.canonicalize()?.starts_with(target.canonicalize().unwrap_or_else(|_| target.clone())) {
                    return Err(io::Error::other("要替换的文件夹里包含正在操作的文件"));
                }
                *old = Some(crate::trash::delete(&target, d.progress()).map_err(|e| io::Error::other(format!("旧文件无法移到回收站，未替换：{e}")))?);
            }
        }
    }
    match kind {
        Kind::Link => claim(dir, name, m.is_dir(), |to| std::os::unix::fs::symlink(from, to)).map(|r| Some((r.0, None))),
        Kind::Copy => copy_new(from, dir, name, &m, d).map(|r| Some((r.0, Some(r.1)))),
        Kind::Move => match claim(dir, name, m.is_dir(), |to| rename_new(from, to)) {
            Ok((to, ())) => Ok(Some((to, None))),
            Err(e) if e.kind() == io::ErrorKind::CrossesDevices => copy_new(from, dir, name, &m, d).map(|r| Some((r.0, Some(r.1)))),
            Err(e) => Err(e),
        },
    }
}

/// Removes just what was copied, so a file added meanwhile stays, and its folder with it.
fn remove(copied: &[PathBuf]) -> io::Result<()> {
    for c in copied {
        let r = c.symlink_metadata().and_then(|m| if m.is_dir() { fs::remove_dir(c) } else { fs::remove_file(c) });
        r.map_err(|e| io::Error::new(e.kind(), format!("已复制，但无法删除原文件：{}：{e}", c.display())))?;
    }
    Ok(())
}

/// Removes folders with nothing in them.
fn remove_empty(d: &Path) {
    if !d.symlink_metadata().is_ok_and(|m| m.is_dir()) { return; }
    for e in fs::read_dir(d).into_iter().flatten().flatten() { remove_empty(&e.path()); }
    fs::remove_dir(d).ok();
}

fn copy_new(from: &Path, dir: &Path, name: &str, m: &fs::Metadata, d: &mut Disk) -> io::Result<(PathBuf, Vec<PathBuf>)> {
    for n in 0..10_000 {
        let to = dir.join(numbered(name, n, m.is_dir()));
        if exists(&to) { continue; }
        let mut copied = Vec::new();
        match copy_tree(from, &to, d, &mut copied) {
            // Someone took the name first; nothing of ours is there.
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && copied.is_empty() => {}
            Err(e) => { if d.lost { remove_empty(&to); } return Err(e); }
            Ok(()) => return Ok((to, copied)),
        }
    }
    Err(io::Error::other("重名的文件太多"))
}

/// Copied, but maybe not on the disk yet.
struct Due { from: PathBuf, to: PathBuf, copied: Vec<PathBuf>, old: Option<TrashItem>, /** What of it was made last goes to the disk with this one. */ batch: u32 }

/// Ends what's known to be on the disk, or known not to be if there's an error.
fn settle(due: &mut Vec<Due>, disk: &mut Disk, lost: Option<&io::Error>, kind: Kind, r: &mut Report) {
    let safe = disk.safe;
    if lost.is_some() { disk.go_on(); }
    if lost.is_none() && due.iter().all(|d| d.batch >= safe) { return; }
    for d in std::mem::take(due) {
        let ok = match lost {
            _ if d.batch < safe => if kind == Kind::Move { remove(&d.copied) } else { Ok(()) },
            Some(e) => { remove_empty(&d.to); put_back(d.old, r); if e.kind() != io::ErrorKind::Interrupted { r.errors.push(format!("{}：{e}", d.from.display())); } continue; }
            None => { due.push(d); continue; }
        };
        r.replaced.extend(d.old);
        match ok { Ok(()) => r.made.push((d.from, d.to)), Err(e) => r.errors.push(with_path(e, &d.from).to_string()) }
    }
}
/// Nothing came to take its place, so the old one goes back.
fn put_back(old: Option<TrashItem>, r: &mut Report) { if let Some(i) = old && crate::trash::restore(&i, &Progress::default()).is_err() { r.replaced.push(i); } }

pub fn transfer(kind: Kind, sources: &[PathBuf], dir: &Path, how: Conflict, p: &Progress) -> Report {
    let mut r = Report::default();
    let sizes: Vec<u64> = if kind == Kind::Link { vec![] } else { sources.iter().map(|s| total_size(s, &p.cancel).0).collect() };
    // Another transfer may have counted here before.
    if kind != Kind::Link { p.total.store(p.done.load(Relaxed) + sizes.iter().sum::<u64>(), Relaxed); }
    let mut ours = if how == Conflict::Replace { Ours::new(sources) } else { Ours::default() };
    let (mut d, mut due) = (Disk::new(dir, p), Vec::<Due>::new());
    let mut waiting = HashSet::new();
    for (i, s) in sources.iter().enumerate() {
        if p.cancel.load(Relaxed) { r.cancelled = true; break; }
        // What's inside one that's about to go, or around it, has to see it gone.
        if kind == Kind::Move && !due.is_empty() && (s.ancestors().any(|a| waiting.contains(a)) || s.is_dir() && due.iter().any(|d| d.from.starts_with(s))) {
            let e = d.flush().err();
            settle(&mut due, &mut d, e.as_ref(), kind, &mut r);
        }
        if due.is_empty() { waiting.clear(); }
        let mut old = None;
        let done = one(kind, s, dir, how, &mut d, |t| ours.has(t, s), &mut old);
        let lost = done.as_ref().err().filter(|_| d.lost);
        settle(&mut due, &mut d, lost, kind, &mut r);
        match done {
            Ok(Some((to, copied))) => {
                if how == Conflict::Replace { ours.made.push(Ours::id(&to)); }
                if let Some(copied) = copied { if kind == Kind::Move { waiting.insert(s.clone()); } due.push(Due { from: s.clone(), to, copied, old, batch: d.sent }); }
                else { r.replaced.extend(old); p.done.fetch_add(sizes.get(i).copied().unwrap_or(0), Relaxed); r.made.push((s.clone(), to)); }
                { let e = d.step().err(); settle(&mut due, &mut d, e.as_ref(), kind, &mut r); }
            }
            Ok(None) => { p.done.fetch_add(sizes.get(i).copied().unwrap_or(0), Relaxed); }
            Err(e) => { put_back(old, &mut r); if p.cancel.load(Relaxed) { r.cancelled = true; break; } r.errors.push(with_path(e, s).to_string()); }
        }
    }
    let e = d.flush().err();
    settle(&mut due, &mut d, e.as_ref(), kind, &mut r);
    r.cancelled |= e.is_some_and(|e| e.kind() == io::ErrorKind::Interrupted);
    r
}

pub fn to_trash(paths: &[PathBuf], p: &Progress) -> (Vec<TrashItem>, Vec<String>) {
    let (mut gone, mut errors) = (vec![], vec![]);
    for f in paths { if p.cancel.load(Relaxed) { break; } match crate::trash::delete(f, p) { Ok(i) => gone.push(i), Err(_) if p.cancel.load(Relaxed) => break, Err(e) => errors.push(format!("{}：{e}", f.display())) } }
    (gone, errors)
}

/// Deletes for good. The caller asks first.
pub fn delete(paths: &[PathBuf], p: &Progress) -> Vec<String> {
    paths.iter().take_while(|_| !p.cancel.load(Relaxed)).filter_map(|p| {
        let r = p.symlink_metadata().and_then(|m| if m.is_dir() { fs::remove_dir_all(p) } else { fs::remove_file(p) });
        r.err().map(|e| format!("{}：{e}", p.display()))
    }).collect()
}

pub use crate::trash::TrashItem;

pub fn trash_list() -> Result<Vec<TrashItem>, String> { Ok(crate::trash::list()) }
pub fn trash_file(i: &TrashItem) -> Option<PathBuf> { i.file() }
fn each(v: Vec<TrashItem>, p: &Progress, f: impl Fn(&TrashItem) -> io::Result<()>) -> Result<(), String> {
    let bad: Vec<String> = v.iter().take_while(|_| !p.cancel.load(Relaxed)).filter_map(|i| f(i).err().map(|e| format!("{}：{e}", i.name.to_string_lossy()))).collect();
    if bad.is_empty() { Ok(()) } else { Err(bad.join("\n")) }
}
pub fn restore(items: Vec<TrashItem>, p: &Progress) -> Result<(), String> { each(items, p, |i| crate::trash::restore(i, p)) }
pub fn purge(items: Vec<TrashItem>, p: &Progress) -> Result<(), String> { each(items, p, crate::trash::purge) }

/// Moves to exactly `to`, which mustn't exist, copying if it's on another disk.
pub(crate) fn move_new(from: &Path, to: &Path, p: &Progress) -> io::Result<()> {
    match rename_new(from, to) { Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {} r => return r }
    if exists(to) { return Err(io::ErrorKind::AlreadyExists.into()); }
    let (mut copied, mut d) = (vec![], Disk::quiet(to.parent().unwrap_or(to), p));
    if let Err(e) = copy_tree(from, to, &mut d, &mut copied).and_then(|()| d.flush()) {
        // Someone else's, if they took the name just now. Otherwise it's our own half copy.
        if e.kind() != io::ErrorKind::AlreadyExists && let Ok(m) = to.symlink_metadata() { if m.is_dir() { fs::remove_dir_all(to).ok(); } else { fs::remove_file(to).ok(); } }
        return Err(e);
    }
    remove(&copied)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(p: &Path, s: &str) -> PathBuf { fs::write(p, s).unwrap(); p.to_owned() }
    fn r(p: PathBuf) -> String { fs::read_to_string(p).unwrap() }
    fn go(k: Kind, s: &[PathBuf], d: &Path, c: Conflict) -> Report { transfer(k, s, d, c, &Progress::default()) }

    #[test]
    fn numbers_go_before_the_ending() {
        assert_eq!(numbered("a.txt", 1, false), "a (1).txt");
        assert_eq!(numbered("a.tar.gz", 2, false), "a (2).tar.gz");
        assert_eq!(numbered(".bashrc", 1, false), ".bashrc (1)");
        assert_eq!(numbered("v1.2", 1, true), "v1.2 (1)");
        assert_eq!(numbered(".tar.gz", 1, false), ".tar (1).gz");
    }

    #[test]
    fn nothing_is_overwritten() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        fs::create_dir(&a).unwrap(); fs::create_dir(&b).unwrap();
        let src = w(&a.join("x.txt"), "new");
        w(&b.join("x.txt"), "old");
        assert_eq!(conflicts(&[src.clone()], &b), ["x.txt"]);
        go(Kind::Copy, &[src.clone()], &b, Conflict::Skip);
        assert_eq!(fs::read_dir(&b).unwrap().count(), 1);
        go(Kind::Copy, &[src.clone()], &b, Conflict::KeepBoth);
        go(Kind::Move, &[src.clone()], &b, Conflict::KeepBoth);
        assert_eq!((r(b.join("x.txt")), r(b.join("x (1).txt")), r(b.join("x (2).txt"))), ("old".into(), "new".into(), "new".into()));
        assert!(!src.exists());
        assert!(rename(&b.join("x.txt"), "x (1).txt").is_err());
        assert!(rename(&b.join("x.txt"), "../y").is_err());
        assert_eq!(r(b.join("x (1).txt")), "new");
    }

    #[test]
    fn copies_keep_links_modes_and_times() {
        let t = tempfile::tempdir().unwrap();
        let (d, out) = (t.path().join("d"), t.path().join("out"));
        fs::create_dir_all(d.join("sub")).unwrap(); fs::create_dir(&out).unwrap();
        let f = w(&d.join("sub/run.sh"), "hi");
        fs::set_permissions(&f, fs::Permissions::from_mode(0o750)).unwrap();
        std::os::unix::fs::symlink("nowhere", d.join("broken")).unwrap();
        let rep = go(Kind::Copy, &[d.clone()], &out, Conflict::KeepBoth);
        assert!(rep.errors.is_empty(), "{:?}", rep.errors);
        let (m, n) = (f.metadata().unwrap(), out.join("d/sub/run.sh").metadata().unwrap());
        assert_eq!((m.mode(), m.modified().unwrap()), (n.mode(), n.modified().unwrap()));
        assert_eq!(fs::read_link(out.join("d/broken")).unwrap(), Path::new("nowhere"));
        // Duplicating in place gets a new name.
        go(Kind::Copy, &[d.clone()], t.path(), Conflict::Replace);
        assert!(t.path().join("d (1)/sub/run.sh").exists() && d.exists());
    }

    #[test]
    fn a_folder_cannot_go_into_itself() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join("d");
        fs::create_dir_all(d.join("in")).unwrap();
        for k in [Kind::Copy, Kind::Move] {
            assert_eq!(go(k, &[d.clone()], &d.join("in"), Conflict::KeepBoth).errors.len(), 1);
        }
        assert_eq!(fs::read_dir(d.join("in")).unwrap().count(), 0);
    }

    #[test]
    fn moves_across_file_systems() {
        // /dev/shm and the build folder are different file systems on Linux desktops.
        let (Ok(a), Ok(b)) = (tempfile::tempdir_in("/dev/shm"), tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))) else { return };
        fs::create_dir(a.path().join("d")).unwrap();
        w(&a.path().join("d/f"), "data");
        assert_ne!(a.path().metadata().unwrap().dev(), b.path().metadata().unwrap().dev());
        let rep = go(Kind::Move, &[a.path().join("d")], b.path(), Conflict::KeepBoth);
        assert!(rep.errors.is_empty(), "{:?}", rep.errors);
        assert_eq!(r(b.path().join("d/f")), "data");
        assert!(!a.path().join("d").exists());
    }

    /// Files on another file system, and two folders to bring them to: one that works, and one whose disk breaks at its second batch.
    fn apart() -> Option<(tempfile::TempDir, tempfile::TempDir)> {
        let (a, b) = (tempfile::tempdir_in("/dev/shm").ok()?, tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).ok()?);
        for i in 0..150 { w(&a.path().join(format!("{i:03}")), &format!("{i}").repeat(9000)); }
        for d in ["in", "breaks-2"] { fs::create_dir(b.path().join(d)).unwrap(); }
        Some((a, b))
    }
    fn names(d: &Path) -> HashSet<PathBuf> { fs::read_dir(d).unwrap().flatten().map(|e| e.file_name().into()).collect() }

    #[test]
    fn nothing_goes_before_its_copy_is_on_the_disk() {
        let Some((a, b)) = apart() else { return };
        let all: Vec<PathBuf> = (0..150).map(|i| a.path().join(format!("{i:03}"))).collect();
        let bad = b.path().join("breaks-2");
        let rep = go(Kind::Move, &all, &bad, Conflict::KeepBoth);
        // Each is at exactly one of the two places, and every one that isn't over has its error.
        let (left, over) = (names(a.path()), names(&bad));
        assert!(!rep.errors.is_empty() && !rep.made.is_empty(), "{} {}", rep.errors.len(), rep.made.len());
        assert!(left.is_disjoint(&over) && left.len() + over.len() == 150, "{} {} {:?} {}", left.len(), over.len(), left.intersection(&over).collect::<Vec<_>>(), rep.errors.join("; "));
        assert_eq!((rep.errors.len(), rep.made.len()), (left.len(), over.len()));
        // The same for a folder as a whole: it stays, and what isn't safe over there is gone.
        let d = a.path().join("d");
        fs::create_dir(&d).unwrap();
        for i in 0..150 { w(&d.join(format!("{i}")), &"x".repeat(30000)); }
        fs::create_dir(b.path().join("breaks-1")).unwrap();
        let rep = go(Kind::Move, &[d.clone()], &b.path().join("breaks-1"), Conflict::KeepBoth);
        assert_eq!((rep.errors.len(), rep.made.len(), names(&d).len(), names(&b.path().join("breaks-1")).len()), (1, 0, 150, 0), "{:?}", rep.errors);
        // And where the disk works.
        let p = Progress::default();
        let rep = transfer(Kind::Move, &[d.clone()], &b.path().join("in"), Conflict::KeepBoth, &p);
        assert_eq!((rep.errors.len(), rep.made.len(), d.exists(), names(&b.path().join("in/d")).len()), (0, 1, false, 150));
        assert_eq!((p.done.into_inner(), p.total.into_inner()), (150 * 30000, 150 * 30000));
    }

    #[test]
    fn a_failed_replacement_brings_the_old_one_back() {
        let Some((a, b)) = apart() else { return };
        let bad = b.path().join("breaks-1");
        fs::create_dir(&bad).unwrap();
        w(&bad.join("000"), "old");
        // Its own trash isn't touched here: replacing goes through `one`, which needs a home. Only the end is looked at.
        let old = crate::trash::tests::bin(&bad.join("000"), &b.path().join("Trash"));
        let mut r = Report::default();
        let mut due = vec![Due { from: a.path().join("000"), to: bad.join("000"), copied: vec![a.path().join("000")], old: Some(old), batch: 0 }];
        let p = Progress::default();
        settle(&mut due, &mut Disk::new(&bad, &p), Some(&io::Error::other("x")), Kind::Move, &mut r);
        assert_eq!((r.errors.len(), r.made.len(), r.replaced.len(), fs::read_to_string(bad.join("000")).unwrap().as_str(), a.path().join("000").exists()), (1, 0, 0, "old", true));
    }

    #[test]
    fn cancelling_leaves_whole_files_only() {
        let Some((a, b)) = apart() else { return };
        let big = a.path().join("big");
        fs::write(&big, vec![7u8; 80 << 20]).unwrap();
        for kind in [Kind::Copy, Kind::Move] {
            let p = Progress::default();
            let all: Vec<PathBuf> = (0..150).map(|i| a.path().join(format!("{i:03}"))).chain([big.clone()]).collect();
            let rep = std::thread::scope(|s| {
                s.spawn(|| { while p.done.load(Relaxed) < 12 << 20 { std::thread::yield_now(); } p.cancel.store(true, Relaxed); });
                transfer(kind, &all, &b.path().join("in"), Conflict::KeepBoth, &p)
            });
            assert!(rep.errors.is_empty(), "{:?}", rep.errors);
            if !rep.cancelled { continue; }
            assert!(big.exists() && !b.path().join("in/big").exists());
            for n in names(&b.path().join("in")) { assert_eq!(b.path().join("in").join(&n).metadata().unwrap().len() % 9000, 0); }
            for (from, to) in &rep.made { assert!(to.exists() && from.exists() == (kind == Kind::Copy)); }
            assert_eq!(names(&b.path().join("in")).len(), rep.made.len());
            fs::remove_dir_all(b.path().join("in")).unwrap(); fs::create_dir(b.path().join("in")).unwrap();
        }
    }

    #[test]
    fn cancelling_a_move_keeps_the_source() {
        let (Ok(a), Ok(b)) = (tempfile::tempdir_in("/dev/shm"), tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))) else { return };
        let f = w(&a.path().join("f"), "data");
        let p = Progress::default();
        p.cancel.store(true, Relaxed);
        assert!(one(Kind::Move, &f, b.path(), Conflict::KeepBoth, &mut Disk::new(b.path(), &p), |_| false, &mut None).is_err());
        assert_eq!(r(f), "data");
        assert_eq!(fs::read_dir(b.path()).unwrap().count(), 0);
    }
}

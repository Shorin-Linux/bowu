//! Copy, move, rename, trash. Nothing here overwrites a file: names are claimed atomically, and
//! "replace" sends the old file to the trash first.

use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hasher};
use std::os::fd::AsRawFd;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

use qingqi_core::lang::{Tr, about, tr};
use rustix::fs::{CWD, RenameFlags, renameat_with};
use rustix::io::Errno;

use crate::disk::{Disk, Made};

/// How far a transfer is. What every job has comes first.
#[derive(Default)]
pub struct Progress {
    job: crate::process::Progress,
    /// It's too late to cancel.
    pub settled: AtomicBool,
    /// `total` is for several transfers.
    planned: AtomicBool,
    /// How much of what was moved has been compared, and how much there is of that.
    pub looked: AtomicU64,
    pub to_look: AtomicU64,
    /// Nothing tells how much is really written.
    pub blind: AtomicBool,
}
impl std::ops::Deref for Progress { type Target = crate::process::Progress; fn deref(&self) -> &Self::Target { &self.job } }

impl Progress {
    pub(crate) fn check(&self) -> io::Result<()> {
        if self.cancel.load(Relaxed) { Err(io::Error::new(io::ErrorKind::Interrupted, tr("Canceled", "已取消"))) } else { Ok(()) }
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
    Err(io::Error::other(tr("Too many files with the same name", "重名的文件太多")))
}

/// Whether `claim` will find a name like this one, asked before there's anything to put there. The disk says which are too long.
pub(crate) fn free_name(dir: &Path, name: &str) -> io::Result<()> {
    for n in 0..10_000 { match dir.join(numbered(name, n, false)).symlink_metadata() { Ok(_) => {} Err(e) if e.kind() == io::ErrorKind::NotFound => break, Err(e) => return Err(e) } }
    Ok(())
}

fn exists(p: &Path) -> bool { p.symlink_metadata().is_ok() }

/// Tells which file or folder a path leads to.
pub fn identity(p: &Path) -> Option<(u64, u64)> { p.metadata().ok().map(|m| (m.dev(), m.ino())) }
/// Whether the file is in this folder, even if its path gets there another way.
fn is_in(f: &Path, dir: &Path) -> bool { f.parent().is_some_and(|p| p == dir || identity(p).is_some_and(|p| identity(dir) == Some(p))) }

/// Names in `sources` that `dir` already has, not counting the files themselves.
pub fn conflicts(sources: &[PathBuf], dir: &Path) -> Vec<String> {
    sources.iter().filter_map(|s| s.file_name().map(|n| (s, n))).filter(|(s, n)| s.parent() != Some(dir) && exists(&dir.join(n)) && !is_in(s, dir)).map(|(_, n)| n.to_string_lossy().into_owned()).collect()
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
        return Err(io::Error::new(io::ErrorKind::InvalidInput, tr("The name can't be empty or contain /", "名称不能为空，也不能包含 /")));
    }
    Ok(())
}

pub fn rename(from: &Path, name: &str) -> io::Result<PathBuf> {
    valid_name(name)?;
    let to = from.with_file_name(name);
    if to == from { return Ok(to); }
    rename_new(from, &to).map_err(|e| if e.kind() == io::ErrorKind::AlreadyExists { io::Error::new(e.kind(), trf!("“{name}” already exists", "“{name}”已存在")) } else { e })?;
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

/// A source as it was when it was copied.
struct Seen {
    path: PathBuf, to: PathBuf, id: (u64, u64), kind: fs::FileType, size: u64, times: [(i64, i64); 2], at: Instant,
    /// Its number may be another one by now.
    loose: bool,
    /// Its times may be those of a later version too.
    vague: bool,
    /// It changed while it was read.
    torn: bool,
    /// Still open. As long as it is, its number is its own, so there's no need to look inside.
    held: Option<File>,
    /// What was read of it.
    sum: Option<u64>,
    /// Whoever serves it has a clock of its own.
    far: bool,
    /// The copy.
    made: Option<Rc<Made>>,
}
impl Seen {
    fn new(path: &Path, to: &Path, m: &fs::Metadata, d: &mut Disk) -> Self {
        // Whoever serves the file may have a clock that's off, and what replaces it may have been written long before.
        let near = coarse(m) && age(m).is_none_or(|a| a < Duration::from_secs(600));
        Seen { path: path.to_owned(), to: to.to_owned(), id: (m.dev(), m.ino()), kind: m.file_type(), size: m.len(), times: times(m), at: Instant::now(), loose: d.ways(m, path).0, vague: near, torn: false, held: None, sum: None, far: d.ways(m, path).1, made: None }
    }
    /// Whether that's still what's there, or None if only a look inside can tell. A folder only has to be the same one,
    /// since it's never removed with anything in it.
    fn is(&self, m: &fs::Metadata, cut: &HashSet<(u64, u64)>) -> Option<bool> {
        if self.torn || m.dev() != self.id.0 || (!self.loose || self.held.is_some()) && m.ino() != self.id.1 || m.file_type() != self.kind { return Some(false); }
        if m.is_dir() { return Some(true); }
        let [t, c] = times(m);
        if m.len() != self.size || t != self.times[0] { return Some(false); }
        // FAT only remembers the first as long as the file is in memory.
        if c != self.times[1] && !cut.contains(&self.id) { return if self.loose && self.held.is_none() && c == t { None } else { Some(false) }; }
        if self.vague && self.held.is_none() { None } else { Some(true) }
    }
    /// Looks inside. `tell` hears how much was read.
    fn same_inside(&self, far: bool, p: &Progress, tell: &mut dyn FnMut(u64)) -> io::Result<bool> {
        if self.kind.is_symlink() { return Ok(fs::read_link(&self.path)? == fs::read_link(&self.to)?); }
        let Ok(mut a) = File::open(&self.path) else { return Ok(false) };
        // What's remembered of it could be old where others write too.
        if far { unsafe { libc::posix_fadvise(a.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED); } }
        let mut b = if self.sum.is_none() { match File::open(&self.to) { Ok(b) => Some(b), Err(_) => return Ok(false) } } else { None };
        let (mut x, mut y, mut sum) = (vec![0; 1 << 20], vec![0; 1 << 20], DefaultHasher::new());
        let mut left = self.size;
        while left > 0 {
            p.check()?;
            let n = left.min(x.len() as u64) as usize;
            if a.read_exact(&mut x[..n]).is_err() { return Ok(false); }
            match &mut b { Some(b) => if b.read_exact(&mut y[..n]).is_err() || x[..n] != y[..n] { return Ok(false); }, None => sum.write(&x[..n]) }
            left -= n as u64;
            tell(n as u64);
        }
        Ok(self.sum.is_none_or(|s| s == sum.finish()))
    }
}

pub(crate) fn times(m: &fs::Metadata) -> [(i64, i64); 2] { [(m.mtime(), m.mtime_nsec()), (m.ctime(), m.ctime_nsec())] }
/// Whether its times are whole seconds.
fn coarse(m: &fs::Metadata) -> bool { m.mtime_nsec() == 0 && m.ctime_nsec() == 0 }
/// How long ago it changed. None if that's yet to come.
fn age(m: &fs::Metadata) -> Option<Duration> {
    let [a, b] = times(m);
    let last = a.max(b);
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.checked_sub(Duration::new(last.0.max(0) as u64, last.1 as u32))
}
/// Opens a file that's moved. A change right after the last one can have the same time, on FAT for two seconds, so it has
/// to be a little older than that. It's only opened then, as it may be replaced meanwhile. False if it never came to rest.
fn open(from: &Path) -> io::Result<(File, fs::Metadata, bool)> {
    let mut n = 0;
    loop {
        let long = |m: &fs::Metadata| age(m).and_then(|a| Duration::from_millis(if coarse(m) { 2000 } else { 20 }).checked_sub(a));
        if let Some(left) = long(&from.metadata()?) { std::thread::sleep(left); }
        let f = File::open(from)?;
        let m = f.metadata()?;
        let calm = long(&m).is_none() && same(from, &m);
        n += 1;
        if calm || n == 5 { return Ok((f, m, calm)); }
    }
}
/// Whether the open file `m` is still the one at `p`, and as it was. As long as it's open its number stays.
fn same(p: &Path, m: &fs::Metadata) -> bool { p.symlink_metadata().is_ok_and(|n| (n.dev(), n.ino(), n.len()) == (m.dev(), m.ino(), m.len()) && times(&n) == times(m)) }

fn copy_data(from: &Path, to: &Path, d: &mut Disk) -> io::Result<Seen> {
    let (mut src, m, calm) = if d.moves() { open(from)? } else { let f = File::open(from)?; let m = f.metadata()?; (f, m, true) };
    let mut seen = Seen::new(from, to, &m, d);
    if d.moves() && seen.vague {
        // Small ones are looked at faster than there's anything to gain, and only so many can be open.
        if m.len() >= 1 << 20 && !d.ways(&m, from).1 && d.open < 200 { seen.held = src.try_clone().ok(); d.open += 1; } else { d.sum = Some(DefaultHasher::new()); }
    }
    d.watch(to.parent());
    // Private until it's complete; the real mode comes last.
    let dst = OpenOptions::new().write(true).create_new(true).mode(0o600).open(to);
    let dst = d.target(dst)?;
    d.born(to);
    let own = dst.metadata().ok().map(|m| (m.dev(), m.ino()));
    let shared = rustix::fs::ioctl_ficlone(&dst, &src).is_ok();
    let r = if shared { finish(&dst, &m); d.cloned(&dst, from, to, m.len()) } else { d.write(&mut src, dst, (from, to), m.len(), |f| finish(f, &m)) };
    seen.sum = d.sum.take().filter(|_| !shared).map(|h| h.finish());
    // Only ever removes the unfinished file made above.
    if r.is_err() && Ours::id(to) == own { fs::remove_file(to).ok(); }
    seen.torn = d.moves() && !(calm && src.metadata().is_ok_and(|n| times(&n) == times(&m)) && same(from, &m));
    seen.made = Some(r?);
    Ok(seen)
}

fn finish(f: &File, m: &fs::Metadata) {
    // FAT and some network drives keep neither, which isn't worth failing for.
    f.set_permissions(fs::Permissions::from_mode(m.mode() & 0o777)).ok();
    if let (Ok(a), Ok(t)) = (m.accessed(), m.modified()) { f.set_times(fs::FileTimes::new().set_accessed(a).set_modified(t)).ok(); }
}

/// Copies to exactly `to`, which must not exist. `copied` gets every source in the order it can be removed, also if it fails.
fn copy_tree(from: &Path, to: &Path, d: &mut Disk, copied: &mut Vec<Seen>) -> io::Result<()> {
    d.check()?;
    // Only what's before this one, so that what a transfer brings last is always in the batch that's still open.
    d.step()?;
    let m = from.symlink_metadata()?;
    let kind = m.file_type();
    let seen = if kind.is_symlink() {
        d.watch(to.parent());
        let r = std::os::unix::fs::symlink(fs::read_link(from)?, to);
        // Many places have none, and say so in all kinds of ways.
        if let Err(e) = r { return if matches!(e.raw_os_error(), Some(libc::ENOSPC | libc::EDQUOT)) { d.target(Err(e)) } else { Err(e) }; }
        d.born(to);
        let made = to.symlink_metadata().ok().map(|n| d.mark(from, to, &n));
        d.made(made.clone());
        Seen { made, ..Seen::new(from, to, &m, d) }
    } else if kind.is_dir() {
        let r = fs::DirBuilder::new().mode(0o700).create(to);
        d.target(r)?;
        d.enter(to);
        let seen = Seen { made: to.symlink_metadata().ok().map(|n| d.mark(from, to, &n)), ..Seen::new(from, to, &m, d) };
        let mut inside = || {
            for e in fs::read_dir(from)? {
                let e = e?;
                copy_tree(&e.path(), &to.join(e.file_name()), d, copied).map_err(|x| if x.kind() == io::ErrorKind::Interrupted { x } else { with_path(x, &e.path()) })?;
            }
            Ok(())
        };
        // A half one is told of too, as it may have to go again.
        if let Err(e) = inside() { copied.push(seen); return Err(e); }
        if let Ok(f) = File::open(to) { finish(&f, &m); }
        d.made(None);
        seen
    } else if kind.is_file() {
        copy_data(from, to, d)?
    } else {
        return Err(io::Error::other(tr("Not a regular file, can't be copied", "不是普通文件，不能复制")));
    };
    copied.push(seen);
    Ok(())
}

fn with_path(e: io::Error, p: &Path) -> io::Error {
    let s = e.to_string();
    // "Input/output error" isn't one.
    if s.starts_with('/') || s.contains(tr(": /", "：/")) || s.starts_with(crate::UNWRITTEN.get()) { e } else { io::Error::new(e.kind(), about(p.display(), s)) }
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

/// Whether the folder `id` is somewhere below `p`.
fn holds(p: &Path, id: (u64, u64), d: &Disk) -> io::Result<bool> {
    d.check()?;
    for e in fs::read_dir(p).into_iter().flatten().flatten() {
        if e.file_type().is_ok_and(|t| t.is_dir()) && (e.metadata().is_ok_and(|m| (m.dev(), m.ino()) == id) || holds(&e.path(), id, d)?) { return Ok(true); }
    }
    Ok(false)
}

/// Moves what `from` is to replace to the trash. None if that's the same file: a hard link or another path to it, and
/// trashing it would lose the source.
fn aside(from: &Path, target: &Path, d: &Disk) -> io::Result<Option<TrashItem>> {
    if Ours::id(from) == Ours::id(target) { return Ok(None); }
    if from.canonicalize()?.starts_with(target.canonicalize().unwrap_or_else(|_| target.to_owned())) {
        return Err(io::Error::other(tr("The folder to replace contains the files being copied or moved", "要替换的文件夹里包含正在操作的文件")));
    }
    crate::trash::delete(target, d.progress()).map(Some).map_err(|e| io::Error::other(trf!("The old file couldn't be moved to Trash, so it wasn't replaced: {e}", "旧文件无法移到回收站，未替换：{e}")))
}

/// Brings one thing. If it was copied, there's a list of what was, and nothing says yet that it's on the disk.
fn one(kind: Kind, from: &Path, dir: &Path, how: Conflict, d: &mut Disk, ours: impl Fn(&Path) -> bool, old: &mut Option<TrashItem>) -> io::Result<Option<(PathBuf, Option<Vec<Seen>>)>> {
    let name = from.file_name().ok_or_else(|| io::Error::other(tr("This location can't be changed", "不能操作这个位置")))?;
    let name = name.to_str().ok_or_else(|| io::Error::other(tr("The file name isn't valid UTF-8", "文件名不是有效的 UTF-8")))?;
    let m = from.symlink_metadata()?;
    let same_dir = from.parent() == Some(dir);
    if kind == Kind::Move && is_in(from, dir) { return Ok(None); }
    if m.is_dir() && kind != Kind::Link {
        let (src, dst) = (from.canonicalize()?, dir.canonicalize()?);
        let id = |m: &fs::Metadata| (m.dev(), m.ino());
        // Another mount may show the folder at a second place, or just something inside it.
        if dst.starts_with(&src) || dst.ancestors().any(|a| a.metadata().is_ok_and(|a| id(&a) == id(&m))) || crate::disk::twice(&src, &dst) && holds(&src, id(&dst.metadata()?), d)? { return Err(io::Error::other(tr("A folder can't be put into itself", "不能把文件夹放进自身"))); }
    }
    let target = dir.join(name);
    if !same_dir && exists(&target) {
        match how {
            Conflict::Skip => return Ok(None),
            Conflict::KeepBoth => {}
            Conflict::Replace if old.is_some() || ours(&target) => {}
            Conflict::Replace => { *old = aside(from, &target, d)?; if old.is_none() { return Ok(None); } }
        }
    }
    match kind {
        Kind::Link => claim(dir, name, m.is_dir(), |to| std::os::unix::fs::symlink(from, to)).map(|r| Some((r.0, None))),
        Kind::Copy => copy_new(from, dir, name, &m, old.is_some(), d).map(|r| Some((r.0, Some(r.1)))),
        Kind::Move => match claim(dir, name, m.is_dir(), |to| rename_new(from, to)) {
            Ok((to, ())) => Ok(Some((to, None))),
            Err(e) if e.kind() == io::ErrorKind::CrossesDevices => copy_new(from, dir, name, &m, old.is_some(), d).map(|r| Some((r.0, Some(r.1)))),
            Err(e) => Err(e),
        },
    }
}

/// Removes just what was copied and is still the same. What was changed or added meanwhile stays, and its folder with it.
/// All of it is looked at before anything goes, so that nothing has happened yet if it's cancelled.
/// Says which ones stayed.
fn remove(copied: &[Seen], d: &mut Disk) -> io::Result<Vec<PathBuf>> {
    let p = d.progress();
    let mut kept: HashSet<&Path> = HashSet::new();
    // What was looked inside, and which file that was.
    let mut known: HashMap<&Path, (u64, [(i64, i64); 2])> = HashMap::new();
    for c in copied {
        let Ok(m) = c.path.symlink_metadata() else { continue };
        if c.is(&m, &d.cut).is_some() { continue; }
        // From here on a change shows in its times, whatever clock those are from. With this computer's it was waited for before.
        while c.far && let Some(t) = Duration::from_secs(2).checked_sub(c.at.elapsed()) { p.check()?; std::thread::sleep(t.min(Duration::from_millis(50))); }
        if !c.same_inside(c.far, p, &mut |n| { p.looked.fetch_add(n, Relaxed); })? { kept.insert(&c.path); }
        known.insert(&c.path, (m.ino(), times(&m)));
    }
    for c in copied {
        let r = c.path.symlink_metadata().and_then(|m| {
            if kept.contains(&*c.path) || c.is(&m, &d.cut) == Some(false) { kept.insert(&c.path); return Ok(()); }
            // Another one took its place since, or it only got another number. It's just this one, so that isn't cancelled any more.
            if c.is(&m, &d.cut).is_none() && known.get(&*c.path) != Some(&(m.ino(), times(&m))) && !c.same_inside(c.far, &Progress::default(), &mut |_| ())? { kept.insert(&c.path); return Ok(()); }
            if m.is_dir() { return fs::remove_dir(&c.path); }
            if m.nlink() > 1 { d.cut.insert(c.id); }
            fs::remove_file(&c.path)
        });
        match r {
            Err(e) if e.kind() == io::ErrorKind::DirectoryNotEmpty => if !kept.iter().any(|k| k.starts_with(&c.path)) { kept.insert(&c.path); },
            // Someone else was faster.
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            r => r.map_err(|e| io::Error::new(e.kind(), trf!("Copied, but the original couldn't be deleted: {}: {e}", "已复制，但无法删除原文件：{}：{e}", c.path.display())))?,
        }
    }
    Ok(copied.iter().filter(|c| kept.contains(&*c.path)).map(|c| c.path.clone()).collect())
}
const KEPT: Tr = Tr("It changed while being moved, so the original was kept", "移动时有改动，原文件已保留");
/// Says how much `remove` has to look at, if that takes long enough to be told.
fn weigh<'a>(all: impl Iterator<Item = &'a Seen>, d: &Disk) {
    let n = all.filter(|c| c.path.symlink_metadata().is_ok_and(|m| c.is(&m, &d.cut).is_none())).map(|c| c.size).sum::<u64>();
    d.progress().looked.store(0, Relaxed);
    d.progress().to_look.store(if n >= 16 << 20 { n } else { 0 }, Relaxed);
}
/// Removes the copies, but never of what's no longer there to copy again, and none that was worked on since. From here on
/// their names mean nothing any more, so something else can take them.
fn give_up(copied: &[Seen], d: &mut Disk) {
    for c in copied {
        let Some(made) = &c.made else { continue };
        made.gone.set(true);
        if c.path.symlink_metadata().is_ok_and(|m| m.is_dir() || c.is(&m, &d.cut) != Some(false)) { made.remove(&mut d.spare); }
    }
}

/// With `instead` of an old one that goes back if this fails.
fn copy_new(from: &Path, dir: &Path, name: &str, m: &fs::Metadata, instead: bool, d: &mut Disk) -> io::Result<(PathBuf, Vec<Seen>)> {
    for n in 0..10_000 {
        let to = dir.join(numbered(name, n, m.is_dir()));
        if exists(&to) { continue; }
        let mut copied = Vec::new();
        match copy_tree(from, &to, d, &mut copied) {
            // Someone took the name first; nothing of ours is there.
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && copied.is_empty() => {}
            Err(e) => {
                if e.kind() == io::ErrorKind::Interrupted { give_up(&copied, d); }
                // What was in them went when the disk was lost.
                else if d.lost { for c in copied.iter().filter(|c| c.kind.is_dir()) { if let Some(m) = &c.made { m.remove(&mut Duration::default()); } } }
                // The old one gets its name again.
                if instead { for m in copied.iter().filter_map(|c| c.made.as_ref()) { m.gone.set(true); } d.half = copied.last().and_then(|c| c.made.clone()); }
                return Err(e);
            }
            Ok(()) => return Ok((to, copied)),
        }
    }
    Err(io::Error::other(tr("Too many files with the same name", "重名的文件太多")))
}

/// Copied, but maybe not on the disk yet.
struct Due { from: PathBuf, to: PathBuf, copied: Vec<Seen>, old: Option<TrashItem>, /** What of it was made last goes to the disk with this one. */ batch: u32, /** When its originals can be told from later ones that were changed at once, by a clock that isn't ours. */ ripe: Option<Instant> }

impl Due { fn half(&self) -> Option<Rc<Made>> { self.copied.last().and_then(|c| c.made.clone()) } }

/// Ends what's known to be on the disk. If the disk failed, the rest is given up: its sources stay. `last` says that nothing more is written.
fn settle(due: &mut Vec<Due>, disk: &mut Disk, kind: Kind, r: &mut Report, back: &mut Back, last: bool) {
    let wait = kind == Kind::Move && disk.frail;
    if !disk.lost && (wait && !last || due.iter().all(|d| d.batch >= disk.safe)) { return; }
    let (safe, lost) = (disk.safe, disk.lost);
    let (ready, rest): (Vec<_>, Vec<_>) = std::mem::take(due).into_iter().partition(|d| d.batch < safe && !(lost && wait) && (last || lost || d.ripe.is_none_or(|t| t <= Instant::now())));
    if lost { for d in rest { give_up(&d.copied, disk); let half = d.half(); back.put(d.old, half, r); } } else { *due = rest; }
    if kind == Kind::Move { weigh(ready.iter().flat_map(|d| &d.copied), disk); }
    for d in ready {
        let ok = if kind == Kind::Move { remove(&d.copied, disk) } else { Ok(vec![]) };
        disk.open -= d.copied.iter().filter(|c| c.held.is_some()).count();
        match ok {
            // As if it had been cancelled while it was copied.
            Err(e) if e.kind() == io::ErrorKind::Interrupted => { give_up(&d.copied, disk); let half = d.half(); back.put(d.old, half, r); continue; }
            Ok(v) if v.is_empty() => r.made.push((d.from, d.to)),
            Ok(v) => { back.of += 1; back.kept.extend(v.iter().map(|p| about(p.display(), KEPT))); }
            Err(e) => { back.of += 1; back.kept.push(with_path(e, &d.from).to_string()); }
        }
        r.replaced.extend(d.old);
    }
    disk.progress().to_look.store(0, Relaxed);
}
/// Old ones that went back because nothing came to take their place, and how many couldn't.
#[derive(Default)]
struct Back { put: usize, stuck: usize, /** What's said of originals that stayed, and how many sources that is about. */ kept: Vec<String>, of: usize }
impl Back {
    /// If a new folder couldn't go again as a whole, what's left of it makes room.
    fn put(&mut self, old: Option<TrashItem>, half: Option<Rc<Made>>, r: &mut Report) {
        let Some(i) = old else { return };
        if let Some(h) = half.filter(|h| h.stands()) && let (Some(d), Some(n)) = (h.path().parent(), h.path().file_name().and_then(|n| n.to_str())) && let Ok((to, ())) = claim(d, n, true, |to| rename_new(h.path(), to)) {
            self.kept.push(trf!("{}: incomplete", "{}：不完整", to.display()));
        }
        if crate::trash::restore(&i, &Progress::default()).is_ok() { self.put += 1; } else { self.stuck += 1; r.replaced.push(i); }
    }
    /// How many may still be in the trash: a disk that was pulled out still takes everything, but only in memory.
    fn left(&self, d: &Disk) -> usize { self.stuck + if self.put > 0 && d.lost && !d.works() { self.put } else { 0 } }
}

/// Counts what several transfers will bring, so that `p` doesn't start anew with each.
pub fn plan(all: &[PathBuf], p: &Progress) {
    p.total.store(all.iter().map(|s| total_size(s, &p.cancel).0).sum(), Relaxed);
    p.planned.store(true, Relaxed);
}

pub fn transfer(kind: Kind, sources: &[PathBuf], dir: &Path, how: Conflict, p: &Progress) -> Report {
    let mut r = Report::default();
    let sizes: Vec<u64> = if kind == Kind::Link { vec![] } else { sources.iter().map(|s| total_size(s, &p.cancel).0).collect() };
    // Another transfer may have counted here before.
    if kind != Kind::Link && !p.planned.load(Relaxed) { p.total.store(p.done.load(Relaxed) + sizes.iter().sum::<u64>(), Relaxed); }
    let mut ours = if how == Conflict::Replace { Ours::new(sources) } else { Ours::default() };
    let (mut d, mut due) = (Disk::new(dir, p).moving(kind == Kind::Move), Vec::<Due>::new());
    let mut waiting = HashSet::new();
    let (mut failed, mut skipped, mut back) = (None, 0, Back::default());
    // Without a journal the disk can lose the old ones too if it fails while new ones are written, so they're safe in the trash before that.
    let mut olds = HashMap::new();
    if how == Conflict::Replace && d.frail && kind != Kind::Link {
        for (i, s) in sources.iter().enumerate() {
            if p.cancel.load(Relaxed) { break; }
            let Some(t) = s.file_name().filter(|_| s.parent() != Some(dir)).map(|n| dir.join(n)).filter(|t| exists(t) && !ours.has(t, s)) else { continue };
            // What can't be is told when it's that one's turn.
            if let Ok(Some(o)) = aside(s, &t, &d) { olds.insert(i, o); }
        }
        if !olds.is_empty() { failed = d.renamed().err(); }
    }
    for (i, s) in sources.iter().enumerate() {
        if p.cancel.load(Relaxed) || d.over() { break; }
        // What's inside one that's about to go, or around it, has to see it gone. And nothing waits behind a big one to go.
        if kind == Kind::Move && !due.is_empty() && (sizes[i] >= d.long() && !d.frail || s.ancestors().any(|a| waiting.contains(a)) || s.is_dir() && due.iter().any(|d| d.from.starts_with(s))) {
            failed = d.flush().err();
            settle(&mut due, &mut d, kind, &mut r, &mut back, true);
            if d.over() { break; }
        }
        if due.is_empty() { waiting.clear(); }
        let mut old = olds.remove(&i);
        let done = one(kind, s, dir, how, &mut d, |t| ours.has(t, s), &mut old);
        settle(&mut due, &mut d, kind, &mut r, &mut back, false);
        match done {
            Ok(Some((to, copied))) => {
                if how == Conflict::Replace { ours.made.push(Ours::id(&to)); }
                if let Some(copied) = copied { if kind == Kind::Move { waiting.insert(s.clone()); } let ripe = if kind == Kind::Move { copied.iter().filter(|c| c.far && !c.kind.is_dir()).map(|c| c.at + Duration::from_secs(2)).max() } else { None }; due.push(Due { from: s.clone(), to, copied, old, batch: d.sent, ripe }); }
                else { r.replaced.extend(old); p.done.fetch_add(sizes.get(i).copied().unwrap_or(0), Relaxed); r.made.push((s.clone(), to)); }
                failed = d.step().err();
                settle(&mut due, &mut d, kind, &mut r, &mut back, false);
            }
            Ok(None) => { back.put(old, None, &mut r); skipped += 1; p.done.fetch_add(sizes.get(i).copied().unwrap_or(0), Relaxed); }
            Err(e) => { back.put(old, d.half.take(), &mut r); if d.over() { failed = Some(if e.kind() == io::ErrorKind::Interrupted { e } else { with_path(e, s) }); } else if !p.cancel.load(Relaxed) { r.errors.push(with_path(e, s).to_string()); } }
        }
        if d.over() { break; }
    }
    if !d.lost { let e = d.flush().err(); failed = failed.or(e); settle(&mut due, &mut d, kind, &mut r, &mut back, true); }
    for (_, o) in olds { back.put(Some(o), None, &mut r); }
    r.cancelled = failed.as_ref().is_some_and(|e| e.kind() == io::ErrorKind::Interrupted) || p.cancel.load(Relaxed) && r.made.len() + r.errors.len() + back.of + skipped < sources.len();
    // What it was comes before what became of single files.
    let mut said = vec![];
    if let Some(e) = failed && !r.cancelled {
        let s = e.to_string();
        said.push(if s.starts_with(crate::UNWRITTEN.get()) { s } else { crate::unwritten(s) });
        let rest = sources.len() - r.made.len() - skipped;
        if rest > 0 && sources.len() > 1 { let n = r.made.len(); said.push(if kind == Kind::Move { trf!("{n} moved, {rest} not moved", "已移动 {n} 项，{rest} 项未移动") } else { trf!("{n} copied, {rest} not copied", "已复制 {n} 项，{rest} 项未复制") }); }
    }
    match back.left(&d) { 0 => {} n => said.push(count!(n, "{n} old file may still be in Trash", "{n} old files may still be in Trash", "{n} 个旧文件可能还在回收站里")) }
    // Nor does what may have to be looked after get lost among many others.
    said.append(&mut back.kept);
    r.errors.splice(0..0, said);
    r
}

pub fn to_trash(paths: &[PathBuf], p: &Progress) -> (Vec<TrashItem>, Vec<String>) {
    let (mut gone, mut errors) = (vec![], vec![]);
    for f in paths { if p.cancel.load(Relaxed) { break; } match crate::trash::delete(f, p) { Ok(i) => gone.push(i), Err(_) if p.cancel.load(Relaxed) => break, Err(e) => errors.push(about(f.display(), e)) } }
    (gone, errors)
}

/// Deletes for good. The caller asks first.
pub fn delete(paths: &[PathBuf], p: &Progress) -> Vec<String> {
    paths.iter().take_while(|_| !p.cancel.load(Relaxed)).filter_map(|p| {
        let r = p.symlink_metadata().and_then(|m| if m.is_dir() { fs::remove_dir_all(p) } else { fs::remove_file(p) });
        r.err().map(|e| about(p.display(), e))
    }).collect()
}

pub use crate::trash::TrashItem;

pub fn trash_list() -> Result<Vec<TrashItem>, String> { Ok(crate::trash::list()) }
pub fn trash_file(i: &TrashItem) -> Option<PathBuf> { i.file() }
fn each(v: Vec<TrashItem>, p: &Progress, f: impl Fn(&TrashItem) -> io::Result<()>) -> Vec<String> {
    v.iter().take_while(|_| !p.cancel.load(Relaxed)).filter_map(|i| f(i).err().map(|e| about(i.name.to_string_lossy(), e))).collect()
}
pub fn restore(items: Vec<TrashItem>, p: &Progress) -> Vec<String> { each(items, p, |i| crate::trash::restore(i, p)) }
pub fn purge(items: Vec<TrashItem>, p: &Progress) -> Vec<String> { each(items, p, crate::trash::purge) }

/// Moves to exactly `to`, which mustn't exist, copying if it's on another disk.
pub(crate) fn move_new(from: &Path, to: &Path, p: &Progress) -> io::Result<()> {
    match rename_new(from, to) { Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {} r => return r }
    if exists(to) { return Err(io::ErrorKind::AlreadyExists.into()); }
    let (mut copied, mut d) = (vec![], Disk::quiet(to.parent().unwrap_or(to), p));
    if let Err(e) = copy_tree(from, to, &mut d, &mut copied).and_then(|()| d.flush()) { give_up(&copied, &mut d); return Err(e); }
    weigh(copied.iter(), &d);
    let r = remove(&copied, &mut d);
    p.to_look.store(0, Relaxed);
    match r {
        Ok(v) => match &v[..] { [] => Ok(()), [k] => Err(io::Error::other(about(k.display(), KEPT))), [k, ..] => Err(io::Error::other({ let (k, n, more) = (k.display(), v.len(), v.len() - 1); trf!("{k} and {more} more: {KEPT}", "{k} 等 {n} 项：{KEPT}") })) },
        Err(e) => { if e.kind() == io::ErrorKind::Interrupted { give_up(&copied, &mut d); } Err(e) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(p: &Path, s: &str) -> PathBuf { fs::write(p, s).unwrap(); p.to_owned() }
    fn r(p: PathBuf) -> String { fs::read_to_string(p).unwrap() }
    fn go(k: Kind, s: &[PathBuf], d: &Path, c: Conflict) -> Report { transfer(k, s, d, c, &Progress::default()) }

    #[test]
    fn the_same_folder_by_another_way() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path();
        for n in ["real", "far"] { fs::create_dir(d.join(n)).unwrap(); }
        std::os::unix::fs::symlink(d.join("real"), d.join("link")).unwrap();
        let v = [w(&d.join("real/f1"), "one"), w(&d.join("far/f2"), "two")];
        let link = d.join("link");
        assert!(conflicts(&v, &link).is_empty());
        for how in [Conflict::KeepBoth, Conflict::Replace, Conflict::Skip] {
            let x = go(Kind::Move, &v[..1], &link, how);
            assert!(x.made.is_empty() && x.errors.is_empty() && x.replaced.is_empty());
        }
        let x = go(Kind::Move, &v, &link, Conflict::KeepBoth);
        assert_eq!((x.made.len(), r(d.join("real/f1")), r(d.join("real/f2")), fs::read_dir(d.join("real")).unwrap().count()), (1, "one".into(), "two".into(), 2));
        // Another file of that name still counts.
        w(&d.join("far/f1"), "other");
        assert_eq!(conflicts(&[d.join("far/f1")], &link), ["f1"]);
    }
    #[test]
    fn errors_name_their_file_once_in_english() {
        if !qingqi_core::lang::in_english("ops::tests::errors_name_their_file_once_in_english") { return; }
        let of = |s: &str| with_path(io::Error::other(s), Path::new("/d/x")).to_string();
        assert_eq!(["No space", "/a: No space", "“b”: /c", "Couldn't write: No space", "Couldn't write to “b”"].map(of), ["/d/x: No space", "/a: No space", "“b”: /c", "Couldn't write: No space", "/d/x: Couldn't write to “b”"]);
    }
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
        let (p, id) = (Progress::default(), |p: &Path| p.metadata().map(|m| (m.dev(), m.ino())).unwrap());
        fs::create_dir(t.path().join("other")).unwrap();
        assert!(holds(&d, id(&d.join("in")), &Disk::new(&d, &p)).unwrap() && !holds(&d, id(&t.path().join("other")), &Disk::new(&d, &p)).unwrap());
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
        // Each is at exactly one of the two places, and the first failure ended it.
        let (left, over) = (names(a.path()), names(&bad));
        assert!(!rep.errors.is_empty() && !rep.made.is_empty(), "{} {}", rep.errors.len(), rep.made.len());
        assert!(left.is_disjoint(&over) && left.len() + over.len() == 150, "{} {} {:?} {}", left.len(), over.len(), left.intersection(&over).collect::<Vec<_>>(), rep.errors.join("; "));
        assert_eq!((rep.errors.len(), rep.made.len()), (2, over.len()));
        assert_eq!(rep.errors[1], format!("已移动 {} 项，{} 项未移动", over.len(), left.len()));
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
        assert_eq!((p.done.load(Relaxed), p.total.load(Relaxed)), (150 * 30000, 150 * 30000));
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
        let p = Progress::default();
        let mut d = Disk::new(&bad, &p).moving(true);
        d.lost = true;
        let mut due = vec![Due { from: a.path().join("000"), to: bad.join("000"), copied: vec![seen(&a.path().join("000"), &bad.join("000"), &mut d)], old: Some(old), batch: 0, ripe: None }];
        settle(&mut due, &mut d, Kind::Move, &mut r, &mut Back::default(), false);
        assert_eq!((r.errors.len(), r.made.len(), r.replaced.len(), fs::read_to_string(bad.join("000")).unwrap().as_str(), a.path().join("000").exists()), (0, 0, 0, "old", true));
    }

    fn seen(p: &Path, to: &Path, d: &mut Disk) -> Seen { Seen::new(p, to, &p.symlink_metadata().unwrap(), d) }

    #[test]
    fn what_changed_since_it_was_copied_stays() {
        let (Ok(a), Ok(b)) = (tempfile::tempdir_in("/dev/shm"), tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))) else { return };
        let d = a.path().join("d");
        fs::create_dir_all(d.join("in")).unwrap();
        for n in ["same", "saved", "swapped", "gone", "twin", "in/f"] { w(&d.join(n), "old"); }
        fs::hard_link(d.join("twin"), d.join("twin 2")).unwrap();
        for n in ["link", "link 2"] { std::os::unix::fs::symlink("x", d.join(n)).unwrap(); }
        let p = Progress::default();
        let (mut disk, mut copied) = (Disk::new(b.path(), &p).moving(true), vec![]);
        copy_tree(&d, &b.path().join("d"), &mut disk, &mut copied).unwrap();
        disk.flush().unwrap();
        // As long as before and with the time it had.
        let t = d.join("saved").metadata().unwrap().modified().unwrap();
        w(&d.join("saved"), "new");
        File::options().write(true).open(d.join("saved")).unwrap().set_times(fs::FileTimes::new().set_modified(t)).unwrap();
        // How editors save.
        w(&d.join(".part"), "new"); fs::rename(d.join(".part"), d.join("swapped")).unwrap();
        fs::remove_file(d.join("gone")).unwrap();
        fs::remove_file(d.join("link 2")).unwrap(); std::os::unix::fs::symlink("y", d.join("link 2")).unwrap();
        w(&d.join("in/added"), "new");
        assert_eq!(remove(&copied, &mut disk).unwrap().len(), 4);
        assert_eq!(names(&d), ["saved", "swapped", "link 2", "in"].map(PathBuf::from).into());
        assert_eq!(names(&d.join("in")), ["added".into()].into());
        // The two names of one file both went, though losing one changes the other.
        assert!(b.path().join("d/twin").exists() && b.path().join("d/twin 2").exists());
        // Where the times say too little, what's in it does, be it the first version or a link.
        let (v, copy) = (d.join("saved"), b.path().join("d/saved"));
        for (new, same) in [("old", true), ("new", false)] {
            w(&v, new);
            let m = v.symlink_metadata().unwrap();
            assert_eq!(Seen { vague: true, ..seen(&v, &copy, &mut disk) }.same_inside(true, &p, &mut |_| ()).unwrap(), same);
            // FAT forgets when a file last changed in any other way.
            let s = seen(&v, &copy, &mut disk);
            let late = Seen { loose: true, times: [times(&m)[1], (1, 0)], ..s };
            assert_eq!(late.is(&m, &disk.cut), if times(&m)[0] == times(&m)[1] { None } else { Some(false) });
        }
        let l = d.join("link 2");
        assert!(!Seen { vague: true, ..seen(&l, &b.path().join("d/link 2"), &mut disk) }.same_inside(true, &p, &mut |_| ()).unwrap());
        assert_eq!(Seen { torn: true, ..seen(&v, &copy, &mut disk) }.is(&v.symlink_metadata().unwrap(), &disk.cut), Some(false));
        // Replaced while it's open.
        let (f, m, calm) = open(&v).unwrap();
        assert!(calm && same(&v, &m) && f.metadata().unwrap().len() == 3);
        w(&d.join(".part"), "neu"); fs::rename(d.join(".part"), &v).unwrap();
        assert!(!same(&v, &m));
        // One that's another file system's by now isn't it either.
        let f = seen(&d.join("saved"), b.path(), &mut disk);
        assert_eq!(Seen { id: (f.id.0 + 1, f.id.1), ..f }.is(&d.join("saved").symlink_metadata().unwrap(), &disk.cut), Some(false));
    }

    #[test]
    fn cancelling_on_a_slow_disk_keeps_what_was_to_be_replaced() {
        let Some((a, b)) = apart() else { return };
        let (d, to) = (a.path().join("d"), b.path().join("slow"));
        for f in [d.clone(), to.join("d")] { fs::create_dir_all(f).unwrap(); }
        for i in 0..40 { w(&to.join(format!("d/{i}")), "old"); File::create(d.join(i.to_string())).unwrap().set_len(3 << 20).unwrap(); }
        for kind in [Kind::Copy, Kind::Move] {
            let p = Progress::default();
            let r = std::thread::scope(|s| {
                s.spawn(|| { while fs::read_dir(to.join("d")).map_or(0, |d| d.flatten().filter(|e| e.metadata().is_ok_and(|m| m.len() == 3 << 20)).count()) < 10 { std::thread::sleep(Duration::from_millis(1)); } p.cancel.store(true, Relaxed); });
                transfer(kind, &[d.clone()], &to, Conflict::Replace, &p)
            });
            assert_eq!((r.cancelled, r.errors.len(), r.replaced.len(), names(&d).len()), (true, 0, 0, 40), "{:?}", r.errors);
            for i in 0..40 { assert_eq!(fs::read_to_string(to.join(format!("d/{i}"))).unwrap(), "old"); }
        }
    }

    #[test]
    fn cancelling_while_it_compares_leaves_the_source_whole() {
        let Some((a, b)) = apart() else { return };
        let (d, to) = (a.path().join("d"), b.path().join("in/d"));
        fs::create_dir(&d).unwrap();
        for i in 0..9 { w(&d.join(i.to_string()), &"x".repeat(3 << 19)); }
        let p = Progress::default();
        let mut disk = Disk::new(b.path(), &p).moving(true);
        let mut go = |cancel: bool, change: bool| {
            let mut copied = vec![];
            copy_tree(&d, &to, &mut disk, &mut copied).unwrap();
            disk.flush().unwrap();
            for c in &mut copied { c.vague = !c.kind.is_dir(); }
            if change { fs::remove_file(d.join("3")).unwrap(); }
            p.cancel.store(cancel, Relaxed);
            weigh(copied.iter(), &disk);
            let (mut r, mut back) = (Report::default(), Back::default());
            settle(&mut vec![Due { from: d.clone(), to: to.clone(), copied, old: None, batch: 0, ripe: None }], &mut disk, Kind::Move, &mut r, &mut back, true);
            p.cancel.store(false, Relaxed);
            (r.made.len(), r.errors.len(), d.exists().then(|| names(&d).len()), to.exists().then(|| names(&to).len()))
        };
        assert_eq!(go(true, false), (0, 0, Some(9), None));
        // The only one left of what someone removed meanwhile stays.
        assert_eq!(go(true, true), (0, 0, Some(8), Some(1)));
        fs::remove_dir_all(&to).unwrap();
        assert_eq!(go(false, false), (1, 0, None, Some(8)));
        // A copy goes, but not what someone made of it or put in its place.
        let (one, two) = (w(&a.path().join("one"), "old"), b.path().join("two"));
        std::os::unix::fs::symlink("one", a.path().join("link")).unwrap();
        let after = |from: &Path, change: &dyn Fn(&Path)| {
            let (mut d, mut copied) = (Disk::new(b.path(), &p), vec![]);
            copy_tree(from, &two, &mut d, &mut copied).unwrap();
            std::thread::sleep(Duration::from_millis(20));
            change(&two);
            // The disk fails before or after that.
            for lost in [false, true] { if lost { d.target::<()>(Err(io::Error::from_raw_os_error(libc::EIO))).unwrap_err(); } else { give_up(&copied, &mut d); } }
            let left = two.symlink_metadata().is_ok();
            fs::remove_file(&two).ok();
            left
        };
        let timed = |p: &Path| { let m = one.metadata().unwrap(); File::options().write(true).open(p).unwrap().set_times(fs::FileTimes::new().set_modified(m.modified().unwrap())).unwrap(); };
        assert!(!after(&one, &|_| ()) && !after(&a.path().join("link"), &|_| ()));
        assert!(after(&one, &|p| { w(p, "new"); timed(p); }));
        assert!(after(&one, &|p| { fs::remove_file(p).unwrap(); w(p, "new"); timed(p); }));
        for l in ["link", "one"] { assert!(after(&a.path().join(l), &|p| { fs::remove_file(p).unwrap(); std::os::unix::fs::symlink("else", p).unwrap(); })); }
        assert!(after(&one, &|p| { fs::rename(p, b.path().join("three")).unwrap(); w(p, "old"); }) && b.path().join("three").exists());
        // Kept open there's nothing to look at, and what was summed up while it was read is known again.
        let f = w(&a.path().join("f"), "old");
        let s = |what: &str| { let mut h = DefaultHasher::new(); for b in what.as_bytes() { h.write(&[*b]); } Some(h.finish()) };
        let one = Seen { vague: true, sum: s("old"), ..seen(&f, Path::new("/none"), &mut disk) };
        assert!(one.same_inside(true, &p, &mut |_| ()).unwrap() && one.is(&f.symlink_metadata().unwrap(), &disk.cut).is_none());
        let one = Seen { held: File::open(&f).ok(), sum: s("new"), ..one };
        assert!(!one.same_inside(true, &p, &mut |_| ()).unwrap() && one.is(&f.symlink_metadata().unwrap(), &disk.cut) == Some(true));
    }

    #[test]
    fn what_was_made_is_known_where_times_say_too_little() {
        let Some((a, b)) = apart() else { return };
        let (p, from, dir) = (Progress::default(), a.path().join("f"), b.path().join("in"));
        // Too much to read in no time.
        File::create(&from).unwrap().set_len(3 << 20).unwrap();
        let long_ago = std::time::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        let set = |p: &Path| File::options().write(true).open(p).unwrap().set_modified(long_ago).unwrap();
        set(&from);
        let after = |time: Duration, change: &dyn Fn(&Path)| {
            let (to, mut d, mut copied) = (dir.join("f"), Disk::new(&dir, &p).like_fat(&dir), vec![]);
            d.spare = time;
            copy_tree(&from, &to, &mut d, &mut copied).unwrap();
            change(&to);
            give_up(&copied, &mut d);
            let left = exists(&to);
            fs::remove_file(&to).ok();
            left
        };
        let (none, some) = (Duration::ZERO, Duration::from_secs(3));
        // Nothing has to be read of what nobody touched, whatever else happens beside it.
        assert!(!after(none, &|_| ()) && !after(none, &|p| { w(&p.with_file_name("other"), "x"); fs::read(p).unwrap(); }));
        // An edit that puts the time back, another file, and one that was away meanwhile.
        let edit = |p: &Path| { use std::os::unix::fs::FileExt; File::options().write(true).open(p).unwrap().write_at(b"x", 9).unwrap(); set(p); };
        assert!(after(some, &edit) && after(none, &edit));
        assert!(after(some, &|p| { fs::remove_file(p).unwrap(); fs::copy(&from, p).unwrap(); set(p); }));
        assert!(after(some, &|p| { fs::rename(p, p.with_file_name("x")).unwrap(); fs::copy(&from, p).unwrap(); set(p); }));
        // Its folder is another one.
        assert!(after(some, &|p| { let d = p.parent().unwrap(); fs::rename(d, d.with_file_name("moved")).unwrap(); fs::create_dir(d).unwrap(); fs::copy(&from, p).unwrap(); set(p); }));
        // Only touched, it's looked inside if there's time.
        assert!(!after(some, &set) && after(none, &set));
    }

    #[test]
    fn what_happens_while_it_is_written_counts_too() {
        let Some((a, b)) = apart() else { return };
        use std::os::unix::fs::FileExt;
        let (p, dir) = (Progress::default(), b.path().join("in"));
        let long_ago = std::time::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        let (from, to) = (a.path().join("f"), dir.join("f"));
        File::create(&from).unwrap().set_len(3 << 20).unwrap();
        let after = |fat: bool, young: bool, time: Duration, meanwhile: &dyn Fn(), then: &dyn Fn()| {
            File::options().write(true).open(&from).unwrap().set_modified(if young { std::time::SystemTime::now() } else { long_ago }).unwrap();
            let mut d = Disk::new(&dir, &p);
            if fat { d = d.like_fat(&dir); }
            d.spare = time;
            // As `copy_data` does it.
            d.watch(to.parent());
            let dst = OpenOptions::new().write(true).create_new(true).open(&to).unwrap();
            d.born(&to);
            let made = d.write(&mut File::open(&from).unwrap(), dst, (&from, &to), 3 << 20, |f| { meanwhile(); finish(f, &from.metadata().unwrap()); }).unwrap();
            then();
            made.remove(&mut d.spare);
            let left = exists(&to);
            fs::remove_file(&to).ok();
            left
        };
        let (none, some, quiet) = (Duration::ZERO, Duration::from_secs(3), || ());
        let like = |p: &Path| { fs::copy(&from, p).unwrap(); File::options().write(true).open(p).unwrap().set_modified(from.metadata().unwrap().modified().unwrap()).unwrap(); };
        for fat in [true, false] {
            assert!(!after(fat, false, none, &quiet, &quiet));
            // Another one of the same size and time comes over it, or it goes and comes back.
            assert!(after(fat, false, some, &|| { let o = dir.join("other"); like(&o); fs::rename(&o, &to).unwrap(); }, &quiet));
            assert!(after(fat, false, some, &|| { fs::rename(&to, dir.join("away")).unwrap(); fs::rename(dir.join("away"), &to).unwrap(); }, &quiet));
            // Someone writes to it, or only reads it.
            assert!(after(fat, false, some, &|| { File::options().write(true).open(&to).unwrap().write_at(b"x", 9).unwrap(); }, &quiet));
            assert!(!after(fat, false, some, &|| { fs::read(&to).unwrap(); }, &quiet));
        }
        // Through the memory nothing is heard, and the time of a new one may stay the same.
        let mapped = || {
            let f = File::options().read(true).write(true).open(&to).unwrap();
            // SAFETY: it's as long as that, and nothing else uses it.
            unsafe { let m = libc::mmap(std::ptr::null_mut(), 4096, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, f.as_raw_fd(), 0); assert!(m != libc::MAP_FAILED); *m.cast::<u8>() = b'x'; libc::msync(m, 4096, libc::MS_SYNC); libc::munmap(m, 4096); }
            f.set_modified(from.metadata().unwrap().modified().unwrap()).unwrap();
        };
        assert!(after(true, true, some, &quiet, &mapped) && after(true, true, none, &quiet, &quiet) && !after(true, true, some, &quiet, &quiet));
    }

    #[test]
    fn what_is_left_of_a_new_one_makes_room_for_the_old_one() {
        let Some((a, b)) = apart() else { return };
        let (d, dir) = (a.path().join("d"), b.path().join("in"));
        for f in [d.clone(), dir.join("d")] { fs::create_dir(f).unwrap(); }
        for i in 0..5 { w(&d.join(i.to_string()), "new"); w(&dir.join(format!("d/{i}")), "old"); }
        // One can't be read, or someone puts something of their own into the new folder.
        for refused in [true, false] {
            if refused && rustix::process::getuid().is_root() { continue; }
            let p = Progress::default();
            let mut disk = Disk::new(&dir, &p);
            let mut old = aside(&d, &dir.join("d"), &disk).unwrap();
            if refused { fs::set_permissions(d.join("3"), fs::Permissions::from_mode(0o0)).unwrap(); }
            let (mut r, mut back) = (Report::default(), Back::default());
            let done = one(Kind::Copy, &d, &dir, Conflict::Replace, &mut disk, |_| false, &mut old);
            if refused { assert!(done.is_err()); back.put(old, disk.half.take(), &mut r); fs::set_permissions(d.join("3"), fs::Permissions::from_mode(0o600)).unwrap(); }
            else {
                let (to, copied) = done.unwrap().unwrap();
                w(&to.join("mine"), "mine");
                disk.lost = true;
                settle(&mut vec![Due { from: d.clone(), to, copied: copied.unwrap(), old, batch: 9, ripe: None }], &mut disk, Kind::Copy, &mut r, &mut back, true);
                assert_eq!(fs::read_to_string(dir.join("d (1)/mine")).unwrap(), "mine");
            }
            disk.target::<()>(Err(io::Error::from_raw_os_error(libc::EIO))).unwrap_err();
            for i in 0..5 { assert_eq!(fs::read_to_string(dir.join(format!("d/{i}"))).unwrap(), "old"); }
            assert_eq!((back.put, back.stuck, back.kept), (1, 0, vec![format!("{}：不完整", dir.join("d (1)").display())]));
            fs::remove_dir_all(dir.join("d (1)")).unwrap();
        }
    }

    #[test]
    fn a_failure_of_the_target_ends_it_and_one_of_a_source_does_not() {
        let Some((a, b)) = apart() else { return };
        let p = Progress::default();
        let mut d = Disk::new(b.path(), &p);
        for (n, lost, full) in [(libc::EFBIG, false, false), (libc::ENAMETOOLONG, false, false), (libc::ENOSPC, false, true), (libc::EIO, true, true)] {
            assert!(d.target::<()>(Err(io::Error::from_raw_os_error(n))).is_err());
            assert_eq!((d.lost, d.full), (lost, full));
        }
        fs::set_permissions(a.path().join("003"), fs::Permissions::from_mode(0o0)).unwrap();
        let all: Vec<PathBuf> = (0..6).map(|i| a.path().join(if i == 1 { "missing".into() } else { format!("{i:03}") })).collect();
        if rustix::process::getuid().is_root() { return; }
        let rep = go(Kind::Move, &all, &b.path().join("in"), Conflict::KeepBoth);
        assert_eq!((rep.errors.len(), rep.made.len()), (2, 4), "{:?}", rep.errors);
        // No room for more.
        if let Ok(full) = OpenOptions::new().write(true).open("/dev/full") {
            let mut d = Disk::new(b.path(), &p);
            assert!(d.write(&mut File::open(a.path().join("149")).unwrap(), full, (Path::new("/none"), Path::new("/dev/full")), 0, |_| ()).is_err());
            assert!(d.full && !d.lost && d.over());
        }
    }

    #[test]
    fn cancelling_leaves_whole_files_only() {
        let Some((a, b)) = apart() else { return };
        let big = a.path().join("big");
        // Containers often have only 64 MB there.
        if rustix::fs::statvfs(a.path()).is_ok_and(|v| v.f_bavail * v.f_frsize < 200 << 20) { return; }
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

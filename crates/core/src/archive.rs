//! Packing and unpacking. 7-Zip does most formats; libarchive's bsdtar does tar files, in one step
//! and with their permissions, and stands in for 7-Zip where that's missing.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::fs;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant, SystemTime};

use qingqi_core::lang::{Tr, about, tr};
use crate::front::{self, Front};
use crate::list::{self, Entry, SortBy};
use crate::ops::{self, Progress};
use crate::peek::{Folder, Pack};
use crate::process::{self, TempDir};

const TARS: [&str; 12] = ["application/x-tar", "application/x-compressed-tar", "application/x-xz-compressed-tar", "application/x-bzip-compressed-tar", "application/x-bzip1-compressed-tar", "application/x-bzip2-compressed-tar", "application/x-zstd-compressed-tar", "application/x-lzma-compressed-tar", "application/x-lzip-compressed-tar", "application/x-lz4-compressed-tar", "application/x-cpio", "application/x-cpio-compressed"];
/// One compressed file, without a name list of its own.
const SINGLE: [&str; 7] = ["application/gzip", "application/x-xz", "application/zstd", "application/x-bzip", "application/x-bzip1", "application/x-bzip2", "application/x-lzma"];
const PACKS: [&str; 8] = ["application/zip", "application/x-7z-compressed", "application/vnd.rar", "application/x-rar", "application/x-lha", "application/x-arj", "application/vnd.ms-cab-compressed", "application/x-zip-compressed"];
/// Can be unpacked, but is usually opened as what it is.
const ALSO: [&str; 6] = ["application/vnd.efi.iso", "application/x-iso9660-image", "application/x-cd-image", "application/java-archive", "application/vnd.comicbook+zip", "application/vnd.comicbook-rar"];

/// What an installer takes. Only what it would install is listed, and opening one stays the installer's.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Package { Deb, Rpm, Arch }
const PACKAGES: [(&str, Package); 5] = [("application/vnd.debian.binary-package", Package::Deb), ("application/x-deb", Package::Deb), ("application/x-rpm", Package::Rpm), ("application/x-redhat-package-manager", Package::Rpm), ("application/x-alpm-package", Package::Arch)];
/// What an Arch package says about itself, beside what's in it. Every one has the first.
pub const ABOUT: [&[u8]; 5] = [b".PKGINFO", b".BUILDINFO", b".MTREE", b".INSTALL", b".CHANGELOG"];
pub fn is_package(mime: &str) -> bool { PACKAGES.iter().any(|p| p.0 == mime) }
/// Not every system knows Arch's by type. There they're only tar files.
pub fn package(name: &str) -> Option<Package> {
    let mime = crate::mime::of_name(name);
    PACKAGES.iter().find(|p| p.0 == mime).map(|p| p.1).or_else(|| (is_tar(mime) && stem(name).to_ascii_lowercase().ends_with(".pkg")).then_some(Package::Arch))
}

pub fn seven() -> Option<PathBuf> { ["7z", "7zz", "7za"].iter().find_map(|n| crate::find_program(n)) }
fn bsdtar() -> Option<PathBuf> { crate::find_program("bsdtar") }

/// All that a double click unpacks. The desktop file names the same.
pub fn types() -> impl Iterator<Item = &'static str> { PACKS.iter().chain(&TARS).chain(&SINGLE).copied() }
/// Whether a double click unpacks this type.
pub fn is_archive(mime: &str) -> bool { is_packed(mime) && available() }
/// The same, whatever is installed.
pub fn is_packed(mime: &str) -> bool { types().any(|t| t == mime) }
pub fn is_tar(mime: &str) -> bool { TARS.contains(&mime) }
pub fn is_single(mime: &str) -> bool { SINGLE.contains(&mime) }
pub fn can_extract(mime: &str) -> bool { is_archive(mime) || ALSO.contains(&mime) && available() }
pub fn available() -> bool { seven().is_some() || bsdtar().is_some() }

/// "README" for "README.zip", "README.tar.gz", "README.7z.001" and "README.part1.rar".
pub fn stem(name: &str) -> &str {
    let cut = |s: &'_ str| s.rfind('.').filter(|&i| i > 0).unwrap_or(s.len());
    let mut s = &name[..cut(name)];
    let last = &name[s.len()..];
    if last.len() == 4 && last[1..].bytes().all(|b| b.is_ascii_digit()) { s = &s[..cut(s)]; }
    let end = s[cut(s)..].to_ascii_lowercase();
    if end == ".tar" || end.strip_prefix(".part").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())) { s = &s[..cut(s)]; }
    s
}

/// All the parts of an archive that's in several files, from the first on, or only the file itself.
pub fn volumes(p: &Path) -> Vec<PathBuf> {
    let one = vec![p.to_owned()];
    let Some(name) = p.file_name().and_then(|n| n.to_str()) else { return one };
    let lower = name.to_ascii_lowercase();
    // "a.7z.001", and "a.part1.rar" or "a.part01.rar".
    let (head, tail) = if lower.ends_with(".rar") { name.split_at(name.len() - 4) } else { (name, "") };
    let digits = head.bytes().rev().take_while(u8::is_ascii_digit).count();
    let start = &head[..head.len() - digits];
    if digits == 0 || digits > 5 || !(if tail.is_empty() { digits == 3 && start.ends_with('.') } else { start.to_ascii_lowercase().ends_with(".part") }) { return one; }
    let v: Vec<PathBuf> = (1..1000).map(|i| p.with_file_name(format!("{start}{i:0digits$}{tail}"))).take_while(|p| p.is_file()).collect();
    if v.iter().any(|f| f == p) { v } else { one }
}

/// What's been found in an archive so far. Only what's at its top is kept, or in the one folder that's there, and of
/// everything else how large it is.
#[derive(Default)]
pub struct Found { top: HashMap<Vec<u8>, Item>, under: HashMap<Vec<u8>, Item>, /** By a hash of the path, as one that comes again replaces the first. */ files: HashMap<u64, Option<u64>>, /** Names that aren't UTF-8, which show what they are. */ odd: Vec<u8>, kept: usize, /** One compressed file, not a list. */ pub single: bool, /** For a package, what's put where. */ paths: Option<Paths>, /** And what it says about that itself. */ pub front: Front }
/// The first files by their whole paths, and the folders for as long as there are only those.
#[derive(Default)]
struct Paths { most: usize, files: BTreeMap<Way, Item>, dirs: BTreeMap<Way, Item> }
/// Programs come first, then what's in menus, settings, and the rest.
#[derive(PartialEq, Eq)]
struct Way { rank: u8, path: Vec<u8> }
impl Way {
    fn new(path: Vec<u8>) -> Self {
        let opt = || path.strip_prefix(b"/opt/").is_some_and(|p| { let mut p = p.split(|b| *b == b'/').skip(1); matches!(p.next(), Some(b"bin" | b"sbin")) && p.next().is_some() });
        let rank = if PROGRAMS.iter().any(|d| path.starts_with(d)) || opt() { 0 } else if MENUS.iter().any(|d| path.starts_with(d)) && path.ends_with(b".desktop") { 1 } else if path.starts_with(b"/etc/") { 2 } else { 3 };
        Way { rank, path }
    }
}
impl Ord for Way {
    fn cmp(&self, o: &Self) -> Ordering {
        // Most have many folders in common, which are the same either way.
        let same = self.path.iter().zip(&o.path).take_while(|(a, b)| a == b).count();
        let from = self.path[..same].iter().rposition(|b| *b == b'/').unwrap_or(0);
        self.rank.cmp(&o.rank).then_with(|| list::natural(&String::from_utf8_lossy(&self.path[from..]), &String::from_utf8_lossy(&o.path[from..]))).then_with(|| self.path.cmp(&o.path))
    }
}
impl PartialOrd for Way { fn partial_cmp(&self, o: &Self) -> Option<Ordering> { Some(self.cmp(o)) } }
const PROGRAMS: [&[u8]; 8] = [b"/usr/bin/", b"/usr/sbin/", b"/usr/local/bin/", b"/usr/local/sbin/", b"/bin/", b"/sbin/", b"/usr/games/", b"/usr/local/games/"];
const MENUS: [&[u8]; 2] = [b"/usr/share/applications/", b"/usr/local/share/applications/"];
impl Paths {
    fn add(&mut self, path: Vec<u8>, i: Item) {
        let (m, w) = if i.is_dir() { if !self.files.is_empty() { return; } (&mut self.dirs, Way::new(path)) } else { self.dirs.clear(); (&mut self.files, Way::new(path)) };
        // Only so many are ever shown, however many there are.
        if m.len() >= self.most && m.last_key_value().is_some_and(|l| w > *l.0) { return; }
        m.insert(w, i);
        if m.len() > self.most { m.pop_last(); }
    }
    fn list(self) -> Vec<(Vec<u8>, Item)> {
        if !self.files.is_empty() { return self.files.into_iter().map(|(w, i)| (w.path, i)).collect(); }
        // Those that lead to others say nothing more.
        let v: Vec<_> = self.dirs.into_iter().map(|(w, i)| (w.path, i)).collect();
        v.iter().filter(|(d, _)| !v.iter().any(|(o, _)| o.strip_prefix(&d[..]).is_some_and(|r| r.starts_with(b"/")))).cloned().collect()
    }
}
#[derive(Clone, Copy)]
struct Item { mode: u32, size: Option<u64>, time: Option<i64> }
const DIR: u32 = 0o040000;
impl Item { fn is_dir(&self) -> bool { self.mode & 0o170000 == DIR } }

/// As many bytes of names as are kept, and as many files as are counted.
const NAMES: usize = 32 << 20;
const FILES: usize = 4 << 20;
/// No file system takes a longer name, nor a longer path.
const LONG: usize = 255;
const FAR: usize = 4096;
/// Stands for a size that isn't known.
pub const UNSIZED: u64 = u64::MAX;

impl Found {
    /// For the files of a package. Only the `most` first by their paths are kept, and how many there are.
    pub fn package(most: usize) -> Self { Found { paths: Some(Paths { most, ..Paths::default() }), ..Self::default() } }
    pub fn is_empty(&self) -> bool { self.top.is_empty() && self.paths.as_ref().is_none_or(|p| p.files.is_empty() && p.dirs.is_empty()) }
    /// False once there's too much of it.
    pub fn add(&mut self, path: &[u8], mode: u32, size: Option<u64>, time: Option<i64>) -> bool { self.put(path, Item { mode, size, time }, true) }
    /// Adds what the package's front tells of beside what's been found, for as long as `until`. True if that's everything.
    pub fn fill(&mut self, until: Instant) -> bool {
        let front = std::mem::take(&mut self.front);
        let mut missed = false;
        let mut all = |v: &mut dyn Iterator<Item = Option<front::One>>| v.enumerate().all(|(i, o)| {
            missed |= o.is_none();
            o.is_none_or(|(path, mode, size, time)| self.put(&path, Item { mode, size, time }, false)) && (i % 256 != 0 || Instant::now() < until)
        });
        match front {
            Front::None => false,
            // Links aren't in it.
            Front::Sums(b) => { all(&mut front::sums(&b).map(Some)); false }
            Front::Header(b, n) => front::header(&b, n).is_some_and(|mut v| all(&mut v)) && !missed,
        }
    }
    /// With `over` it replaces what was at the same path.
    fn put(&mut self, path: &[u8], item: Item, over: bool) -> bool {
        use std::hash::{DefaultHasher, Hash, Hasher};
        // Nothing leads out of it, as when it's unpacked.
        let mut parts = path.split(|b| *b == b'/').filter(|p| !p.is_empty() && *p != b"." && *p != b"..").map(|p| &p[..p.len().min(LONG)]);
        let Some(first) = parts.next() else { return true };
        // It may never be mentioned itself.
        let way = Item { mode: DIR | 0o755, size: None, time: None };
        let mut h = DefaultHasher::new();
        first.hash(&mut h);
        if std::str::from_utf8(path).is_err() && self.odd.len() < 64 << 10 { for p in path.split(|b| *b == b'/').filter(|p| std::str::from_utf8(p).is_err()) { self.odd.extend(p); self.odd.push(b'\n'); } }
        if let Some(p) = &mut self.paths {
            let mut whole = [b"/", first].concat();
            for p in parts { p.hash(&mut h); if whole.len() + p.len() < FAR { whole.push(b'/'); whole.extend(p); } }
            let h = h.finish();
            if !over && self.files.contains_key(&h) { return true; }
            p.add(whole, item);
            if !item.is_dir() { self.files.insert(h, item.size); }
            return self.files.len() < FILES;
        }
        let second = parts.next();
        self.kept += put(&mut self.top, first, if second.is_some() { way } else { item });
        if let Some(second) = second {
            second.hash(&mut h);
            let mut deep = false;
            for p in parts { p.hash(&mut h); deep = true; }
            if self.top.len() == 1 { self.kept += put(&mut self.under, second, if deep { way } else { item }); }
        }
        if self.top.len() > 1 && !self.under.is_empty() { self.under = HashMap::new(); }
        if !item.is_dir() { self.files.insert(h.finish(), item.size); }
        self.kept < NAMES && self.files.len() < FILES
    }
    /// Sorted, and no more than `most` of it, as `Folder::unpack` takes it.
    pub fn pack(self, by: SortBy, descending: bool, most: usize, cut: bool) -> Vec<u8> {
        let list = if self.top.len() == 1 && self.top.values().all(Item::is_dir) { self.under } else { self.top };
        let code = (!self.odd.is_empty()).then(|| guess(&self.odd));
        let name = |b: &[u8]| shown(&String::from_utf8(b.to_vec()).ok().or_else(|| convert(b, code?)).unwrap_or_else(|| String::from_utf8_lossy(b).into_owned()));
        // Those are in order.
        let flat = self.paths.map(Paths::list);
        let (ordered, all) = (flat.is_some(), self.files.len());
        let list: Vec<_> = flat.unwrap_or_else(|| list.into_iter().collect());
        let mut v: Vec<Entry> = list.into_iter().map(|(n, i)| { let name = name(&n); entry(name, i.mode, i.size.unwrap_or(if i.is_dir() { 0 } else { UNSIZED }), i.time, by == SortBy::Type) }).collect();
        // Putting hundreds of thousands in order takes seconds, and only the first are shown.
        let more = if ordered { all.saturating_sub(v.len()) } else { v.len().saturating_sub(most) };
        if more > 0 && !ordered { v.select_nth_unstable_by(most, list::order(by, descending)); v.truncate(most); }
        if !ordered { list::sort(&mut v, by, descending); }
        let sum = self.files.values().try_fold(0u64, |a, s| Some(a.saturating_add((*s)?)));
        let mut out = vec![];
        for n in [cut as u64, self.files.len() as u64, sum.unwrap_or(UNSIZED), more as u64] { out.extend(n.to_ne_bytes()); }
        for e in v {
            let t = e.modified.and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
            for n in [e.mode as u64, e.size, t, e.name.len() as u64] { out.extend(n.to_ne_bytes()); }
            out.extend(e.name.as_bytes());
        }
        out
    }
}
/// The answer is how much more there is to keep now.
fn put(m: &mut HashMap<Vec<u8>, Item>, name: &[u8], i: Item) -> usize {
    if let Some(old) = m.get_mut(name) { if i.time.is_some() || !old.is_dir() { *old = Item { mode: if old.is_dir() { old.mode } else { i.mode }, ..i }; } return 0; }
    m.insert(name.to_vec(), i);
    name.len() + 80
}
/// What can't be seen, or turns around what comes after it, shows as something odd.
fn shown(s: &str) -> String { s.chars().map(|c| if c.is_control() || matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') { '\u{fffd}' } else { c }).collect() }
fn entry(name: String, mode: u32, size: u64, time: Option<i64>, sort: bool) -> Entry {
    let (is_dir, is_link) = (mode & 0o170000 == DIR, mode & 0o170000 == 0o120000);
    // Every link may be run, which says nothing about what it leads to.
    let mode = if is_link { 0o120644 } else { mode };
    let mime = if is_dir { "inode/directory" } else if sort { crate::mime::of_name(name.rsplit('/').next().unwrap_or_default()) } else { "" };
    Entry { path: PathBuf::new(), is_dir, is_link, far: false, size, modified: time.filter(|t| *t > 0).and_then(|t| SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(t as u64))), mode, mime, name }
}
impl Folder {
    /// What `Found::pack` made, for the archive at `at`. None if it isn't that.
    pub fn unpack(mut b: &[u8], at: &Path, most: usize) -> Option<Self> {
        let four = |b: &mut &[u8]| { let (h, rest) = b.split_at_checked(32)?; *b = rest; Some([0, 1, 2, 3].map(|i| u64::from_ne_bytes(h[i * 8..][..8].try_into().unwrap()))) };
        let [cut, files, size, more] = four(&mut b)?;
        let mut entries = vec![];
        while !b.is_empty() && entries.len() < most {
            let [mode, size, time, n] = four(&mut b)?;
            let (name, rest) = b.split_at_checked(usize::try_from(n).ok()?)?;
            b = rest;
            let name = shown(std::str::from_utf8(name).ok()?);
            // There's nothing at this path, and never will be: the archive is a file.
            let path = at.join(name.replace('/', "_"));
            entries.push(Entry { path, ..entry(name, mode as u32, size, Some(time as i64), true) });
        }
        Some(Folder { entries, more: more as usize, pack: Some(Pack { cut: cut != 0, files, size: (size != UNSIZED).then_some(size) }) })
    }
}

pub enum Failed { /** Wants a password; true when the one given was wrong. */ Password(bool), Other(String) }

/// The lines of the tool's output that say what went wrong.
fn reason(out: &str) -> String {
    let v: Vec<&str> = out.lines().map(str::trim).filter(|l| l.starts_with("ERROR") || l.starts_with("bsdtar:") || l.contains("Cannot") || l.contains("Can't") || l.contains("rror :")).take(4).collect();
    if v.is_empty() { out.lines().map(str::trim).rfind(|l| !l.is_empty()).unwrap_or(tr("Unknown reason", "未知原因")).into() } else { v.join("\n") }
}

/// Unpacks next to the archive: into a folder named after it, or with `here` straight into its
/// folder. Never writes over anything. Returns what it made, which can be something even on failure.
pub fn extract(a: &Path, here: bool, password: Option<&str>, p: &Progress) -> (Vec<PathBuf>, Option<Failed>) {
    let other = |e: String| (vec![], Some(Failed::Other(e)));
    // What a link without a name of its own leads to: how it's unpacked goes by that, and so does what comes of it.
    let from = crate::mime::named(a);
    let (Some(dir), Some(name), a) = (a.parent(), from.file_name(), &*from) else { return other(tr("This location can't be extracted", "不能解压这个位置").into()) };
    let name = name.to_string_lossy().into_owned();
    let mime = crate::mime::of_name(&name);
    let single = SINGLE.contains(&mime);
    let tmp = match TempDir::new(dir) { Ok(t) => t, Err(e) => return other(trf!("Couldn't write to “{}”: {e}", "不能写入“{}”：{e}", dir.display())) };
    let disk = fs::File::open(dir);
    let mut c;
    match (seven(), bsdtar()) {
        (s, Some(b)) if TARS.contains(&mime) || s.is_none() && !single => { c = Command::new(b); c.arg("-xf").arg(a).arg("-C").arg(tmp.path()); }
        (Some(s), _) => {
            let mut to = OsString::from("-o");
            to.push(tmp.path());
            c = Command::new(s);
            // A password goes in through stdin, where other users' `ps` can't see it.
            c.args(["x", "-y", "-spd", "-bsp0", "-sccUTF-8"]).arg(to).arg("--").arg(a);
        }
        _ => return other(tr("7zip is not installed", "需要安装 7zip").into()),
    }
    let base = p.done.load(Relaxed);
    let size = a.metadata().map_or(0, |m| m.len());
    let r = process::run(c.env("LC_ALL", "C.UTF-8"), &password.map(|w| format!("{w}\n")).unwrap_or_default(), p, |pid| p.done.store(base + process::bytes_read(pid).min(size), Relaxed), |_| {});
    p.done.store(base + size, Relaxed);
    let (ok, out) = match r { Ok(r) => r, Err(e) => return other(e.to_string()) };
    if p.cancel.load(Relaxed) { return (vec![], None); }
    if !ok && ["Enter password", "Wrong password"].iter().any(|w| out.contains(w)) { return (vec![], Some(Failed::Password(password.is_some()))); }
    fix_names(tmp.path());
    let inside: Vec<PathBuf> = fs::read_dir(tmp.path()).into_iter().flatten().flatten().map(|e| e.path()).collect();
    if inside.is_empty() && !ok { return other(reason(&out)); }
    let mut failed = (!ok).then(|| Failed::Other(trf!("Some of it couldn't be extracted:\n{}", "部分内容解压失败：\n{}", reason(&out))));
    if let Err(e) = disk.and_then(|d| crate::disk::settle(&d, p)) { return if p.cancel.load(Relaxed) { (vec![], None) } else { other(crate::unwritten(e)) }; }
    let folder = stem(&name);
    let moves: Vec<(PathBuf, String)> = match &inside[..] {
        _ if here || single => inside.iter().map(|f| (f.clone(), f.file_name().unwrap_or_default().to_string_lossy().into_owned())).collect(),
        // README.zip holding just README/ shouldn't make README/README.
        [one] if one.is_dir() && !one.is_symlink() && one.file_name().is_some_and(|n| n == folder) => vec![(one.clone(), folder.into())],
        _ => vec![(tmp.path().to_owned(), folder.into())],
    };
    let mut made = vec![];
    for (from, name) in moves {
        match ops::place(&from, dir, &name) { Ok(to) => made.push(to), Err(e) => failed = Some(Failed::Other(about(name, e))) }
    }
    (made, failed)
}

/// Old Windows zips keep names in the local code page, which comes out as invalid UTF-8.
fn fix_names(root: &Path) {
    fn walk(d: &Path, out: &mut Vec<PathBuf>) {
        for e in fs::read_dir(d).into_iter().flatten().flatten() {
            if e.file_type().is_ok_and(|t| t.is_dir()) { walk(&e.path(), out); }
            if e.file_name().to_str().is_none() { out.push(e.path()); }
        }
    }
    // Folders come after what's in them, so the paths stay right.
    let mut bad = vec![];
    walk(root, &mut bad);
    let names: Vec<&[u8]> = bad.iter().filter_map(|p| p.file_name()).map(|n| n.as_bytes()).collect();
    let new = decode(&names);
    for (p, n) in bad.iter().zip(new) { if let Some(d) = p.parent() { ops::place(p, d, &n.replace(['/', '\0'], "_")).ok(); } }
}

/// All names of an archive are in one encoding, and together they show which.
fn decode(names: &[&[u8]]) -> Vec<String> {
    if names.is_empty() { return vec![]; }
    let e = guess(&names.join(&b'\n'));
    names.iter().map(|n| convert(n, e).unwrap_or_else(|| String::from_utf8_lossy(n).into_owned())).collect()
}

/// Which encoding these names are likely in. Short names don't tell much, so Chinese wins a tie.
fn guess(all: &[u8]) -> &'static std::ffi::CStr {
    let high = |b: u8| b >= 0x80;
    let runs: Vec<&[u8]> = all.split(|b| !high(*b)).filter(|r| !r.is_empty()).collect();
    let gbk = convert(all, c"GB18030");
    // How much of it is the everyday part of the Chinese set.
    let (mut common, mut pairs, mut korean, mut i) = (0, 0, 0, 0);
    while i + 1 < all.len() { if !high(all[i]) { i += 1; continue; } let (a, b) = (all[i], all[i + 1]); pairs += 1; if (0xa1..=0xf7).contains(&a) && b >= 0xa1 { common += 1; } if (0xb0..=0xc8).contains(&a) && b >= 0xa1 { korean += 1; } i += 2; }
    if gbk.is_some() && common * 10 >= pairs * 8 { return if pairs >= 10 && korean == pairs && convert(all, c"CP949").is_some() { c"CP949" } else { c"GB18030" }; }
    let japanese = convert(all, c"CP932");
    if japanese.as_ref().is_some_and(|s| s.chars().any(|c| ('\u{3041}'..='\u{30fa}').contains(&c))) { return c"CP932"; }
    if runs.iter().all(|r| r.len() == 1) { return c"CP850"; }
    if all.iter().filter(|b| high(**b)).all(|b| matches!(b, 0x80..=0xaf | 0xe0..=0xf1)) && runs.iter().any(|r| r.len() > 2) { return c"CP866"; }
    if japanese.is_some() && all.iter().any(|b| (0x81..=0x9f).contains(b)) { return c"CP932"; }
    if convert(all, c"BIG5-HKSCS").is_some() { return c"BIG5-HKSCS"; }
    if gbk.is_some() { c"GB18030" } else { c"CP850" }
}

/// Text in another encoding, by the C library. None if it isn't valid in it.
fn convert(b: &[u8], from: &std::ffi::CStr) -> Option<String> { crate::convert(b, from, false) }

/// Ending, what it's good for, and whether it takes a password.
pub const FORMATS: [(&str, Tr, bool); 5] = [("zip", Tr("Works on any system", "各系统通用"), true), ("7z", Tr("Smaller", "体积较小"), true), ("tar.zst", Tr("Fast, common on Linux", "速度快，Linux 常用"), false), ("tar.gz", Tr("Works on any Linux", "Linux 通用"), false), ("tar.xz", Tr("Small, slow", "体积小，速度慢"), false)];

/// Formats this machine can make.
pub fn formats() -> Vec<usize> { (0..FORMATS.len()).filter(|&i| if FORMATS[i].2 { seven().is_some() } else { bsdtar().is_some() }).collect() }

pub fn create(files: &[PathBuf], dir: &Path, name: &str, format: usize, password: &str, p: &Progress) -> Result<Option<PathBuf>, String> {
    let ending = FORMATS[format].0;
    let sum = files.iter().map(|f| ops::total_size(f, &p.cancel).0).sum::<u64>().max(1);
    p.total.store(sum, Relaxed);
    let tmp = TempDir::new(dir).map_err(|e| trf!("Couldn't write to “{}”: {e}", "不能写入“{}”：{e}", dir.display()))?;
    let out = tmp.path().join(format!("out.{ending}"));
    // 7-Zip refuses these for zip with a meaningless message, and other programs read them differently.
    if ending == "zip" && !password.bytes().all(|b| (0x20..0x7f).contains(&b)) { return Err(tr("ZIP passwords can only contain English letters, digits and symbols", "ZIP 密码只支持英文字母、数字和符号").into()); }
    let mut c;
    let mut input = String::new();
    if FORMATS[format].2 {
        c = Command::new(seven().ok_or(tr("7zip is not installed", "需要安装 7zip"))?);
        c.args(["a", "-y", "-spd", "-snl", "-bsp0", "-sccUTF-8", if ending == "zip" { "-tzip" } else { "-t7z" }]);
        if !password.is_empty() {
            c.args(["-p", if ending == "zip" { "-mem=AES256" } else { "-mhe=on" }]);
            input = format!("{password}\n{password}\n");
        }
        c.arg("--").arg(&out).args(files);
    } else {
        c = Command::new(bsdtar().ok_or(tr("libarchive is not installed", "需要安装 libarchive"))?);
        c.arg("-caf").arg(&out);
        if let Some(o) = match ending { "tar.zst" => Some("zstd:threads=0"), "tar.xz" => Some("xz:threads=0"), _ => None } { c.args(["--options", o]); }
        for f in files {
            let (Some(d), Some(n)) = (f.parent(), f.file_name()) else { continue };
            // A name like "-x" or "@y" would mean something else.
            let n = if n.as_bytes().starts_with(b"-") || n.as_bytes().starts_with(b"@") { OsString::from_vec([b"./", n.as_bytes()].concat()) } else { n.to_owned() };
            c.arg("-C").arg(d).arg(n);
        }
    }
    let (ok, text) = process::run(c.env("LC_ALL", "C.UTF-8"), &input, p, |pid| p.done.store(process::bytes_read(pid).min(sum), Relaxed), |_| {}).map_err(|e| e.to_string())?;
    if p.cancel.load(Relaxed) { return Ok(None); }
    // An archive with something missing would look complete, so there's none at all.
    if !ok { return Err(reason(&text)); }
    if let Err(e) = crate::disk::written(&out, p) { return if p.cancel.load(Relaxed) { Ok(None) } else { Err(crate::unwritten(e)) }; }
    ops::place(&out, dir, &format!("{name}.{ending}")).map(Some).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_get_the_archive_name() {
        for (a, b) in [("README.zip", "README"), ("a.b.tar.gz", "a.b"), ("x.7z.001", "x"), ("x.part12.rar", "x"), ("v1.2.zip", "v1.2"), (".zip", ".zip"), ("plain", "plain"), ("资料.TAR.XZ", "资料"), ("a.part.zip", "a.part")] { assert_eq!(stem(a), b); }
    }

    #[test]
    fn what_is_found_makes_a_list() {
        let d = Path::new("/a.zip");
        let list = |v: &[(&[u8], u32, u64)], most, cut| { let mut f = Found::default(); for (n, m, s) in v { assert!(f.add(n, *m, Some(*s), None)); } Folder::unpack(&f.pack(SortBy::Name, false, most, cut), d, most).unwrap() };
        let names = |f: &Folder| f.entries.iter().map(|e| format!("{}{}", e.name, if e.is_dir { "/" } else { "" })).collect::<Vec<_>>().join(" ");
        const F: u32 = 0o100644;
        // Those shown are the first of all, whichever way they're ordered.
        for (by, down) in [(SortBy::Name, false), (SortBy::Name, true), (SortBy::Size, false)] {
            let all = |most| { let mut f = Found::default(); for i in 0..2000u64 { f.add(format!("f{i}{}", if i % 7 == 0 { "/x" } else { "" }).as_bytes(), F, Some(i * 37 % 50), None); } Folder::unpack(&f.pack(by, down, most, false), d, most).unwrap() };
            let (some, whole) = (all(300), all(5000));
            assert_eq!((names(&some), some.more), (whole.entries[..300].iter().map(|e| format!("{}{}", e.name, if e.is_dir { "/" } else { "" })).collect::<Vec<_>>().join(" "), 1700));
        }
        // Folders that are only on the way to something, twice the same file, and nothing that leads out.
        let f = list(&[(b"b.txt", F, 3), (b"a/b/c.txt", F, 5), (b"./b.txt", F, 4), (b"../../up", F, 1), (b"/abs/x", F, 1), (b"/", DIR, 0)], 9, false);
        assert_eq!((names(&f).as_str(), f.pack.as_ref().unwrap()), ("a/ abs/ b.txt up", &Pack { cut: false, files: 4, size: Some(11) }));
        assert_eq!((f.entries[2].size, f.entries[2].mime, f.entries[2].path.as_path()), (4, "text/plain", Path::new("/a.zip/b.txt")));
        // The one folder at the top is left out, but only if it's the one.
        assert_eq!(names(&list(&[(b"p/", DIR, 0), (b"p/x/y", F, 1), (b"p/z", F, 1)], 9, false)), "x/ z");
        assert_eq!(names(&list(&[(b"p/x/y", F, 1), (b"p/z", F, 1), (b"q", F, 1)], 9, false)), "p/ q");
        assert_eq!(names(&list(&[(b"p/", DIR, 0)], 9, false)), "");
        assert_eq!(names(&list(&[(b"p", F, 0)], 9, false)), "p");
        // More than there's room for, and one that ended early.
        let f = list(&[(b"3", F, 1), (b"10", F, 1), (b"2", F, 1)], 2, true);
        assert!(names(&f) == "2 3" && f.more == 1 && f.pack.unwrap().cut);
        // From Windows, and made to mislead.
        assert_eq!(names(&list(&[(b"\xd7\xca\xc1\xcf/\xcb\xb5\xc3\xf7\xca\xe9.txt", F, 1), (b"\xd7\xca\xc1\xcf/\xd5\xd5\xc6\xac/1", F, 1)], 9, false)), "照片/ 说明书.txt");
        assert_eq!(names(&list(&[("a\nb".as_bytes(), F, 1), ("\u{202e}gpj.exe".as_bytes(), F, 1), (&[b'x'; 5000], F, 1)], 9, false)), format!("a\u{fffd}b {} \u{fffd}gpj.exe", "x".repeat(255)));
        for b in [&b""[..], &[0; 31], &[9; 64], &[0xff; 200]] { assert!(Folder::unpack(b, d, 9).is_none()); }
    }

    #[test]
    fn parts_are_found() {
        let t = tempfile::tempdir().unwrap();
        for n in ["a.7z.001", "a.7z.002", "a.7z.004", "b.part01.rar", "b.part02.rar", "c.part2.rar", "2024.rar", "d.001"] { fs::write(t.path().join(n), "").unwrap(); }
        for (n, all) in [("a.7z.001", "a.7z.001 a.7z.002"), ("a.7z.002", "a.7z.001 a.7z.002"), ("a.7z.004", "a.7z.004"), ("b.part02.rar", "b.part01.rar b.part02.rar"), ("c.part2.rar", "c.part2.rar"), ("2024.rar", "2024.rar"), ("d.001", "d.001"), ("none.zip", "none.zip")] {
            assert_eq!(volumes(&t.path().join(n)).iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect::<Vec<_>>().join(" "), all);
        }
    }

    #[test]
    fn old_names_are_decoded() {
        let raw: [(&str, &[&str]); 9] = [("GBK", &["资料", "说明书.txt", "中文测试.txt"]), ("CP932", &["テスト", "日本語の説明.txt", "はじめに.txt"]), ("GBK", &["合同.doc"; 3]), ("GBK", &["照片"]), ("CP932", &["写真.jpg"]),
            ("BIG5", &["說明書.txt", "臺灣旅遊.jpg"]), ("CP949", &["사용 설명서.txt", "가족 사진 모음.zip"]), ("CP850", &["café.txt", "Übung.doc"]), ("CP866", &["Отчет.doc", "Фото"])];
        for (e, s) in raw {
            let bytes: Vec<Vec<u8>> = s.iter().map(|s| {
                let mut c = Command::new("iconv").args(["-f", "UTF-8", "-t", e]).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).spawn().unwrap();
                std::io::Write::write_all(&mut c.stdin.take().unwrap(), s.as_bytes()).unwrap();
                c.wait_with_output().unwrap().stdout
            }).collect();
            assert_eq!(decode(&bytes.iter().map(Vec::as_slice).collect::<Vec<_>>()), s, "{e}");
        }
    }

    /// Whoever downloads one can have it shown here.
    #[test]
    fn the_desktop_file_names_all_archives() {
        let s = include_str!("../../../data/bowu.desktop");
        let v: Vec<&str> = s.lines().find_map(|l| l.strip_prefix("MimeType=")).unwrap().split_terminator(';').collect();
        assert_eq!(v, ["inode/directory"].into_iter().chain(types()).collect::<Vec<_>>());
    }
    #[test]
    fn archives_round_trip() {
        if seven().is_none() || bsdtar().is_none() { return; }
        let t = tempfile::tempdir().unwrap();
        let d = t.path();
        fs::create_dir_all(d.join("资料/空")).unwrap();
        fs::write(d.join("资料/a.txt"), "hello").unwrap();
        fs::write(d.join("-x*"), "dash").unwrap();
        std::os::unix::fs::symlink("a.txt", d.join("资料/link")).unwrap();
        let p = Progress::default();
        for (i, f) in FORMATS.iter().enumerate() {
            let word = match f.0 { "zip" => "a b'1", "7z" => "密 码'1", _ => "" };
            let a = create(&[d.join("资料"), d.join("-x*")], d, "包", i, word, &p).unwrap().unwrap();
            assert_eq!(a, d.join(format!("包.{}", f.0)));
            if f.2 {
                assert!(matches!(extract(&a, false, None, &p).1, Some(Failed::Password(false))));
                assert!(matches!(extract(&a, false, Some("no"), &p).1, Some(Failed::Password(true))));
            }
            let (made, e) = extract(&a, false, f.2.then_some(word), &p);
            assert!(e.is_none() && made == [d.join("包")], "{made:?}");
            assert_eq!(fs::read_to_string(made[0].join("资料/a.txt")).unwrap(), "hello");
            assert_eq!(fs::read_to_string(made[0].join("-x*")).unwrap(), "dash");
            assert_eq!(fs::read_link(made[0].join("资料/link")).unwrap(), Path::new("a.txt"));
            assert!(made[0].join("资料/空").is_dir());
            fs::remove_dir_all(&made[0]).unwrap();
        }
        // Here: nothing is replaced. In a folder: no doubled name.
        let (made, _) = extract(&create(&[d.join("资料")], d, "资料", 0, "", &p).unwrap().unwrap(), true, None, &p);
        assert_eq!(made, [d.join("资料 (1)")]);
        let (made, _) = extract(&d.join("资料.zip"), false, None, &p);
        assert_eq!(made, [d.join("资料 (2)")]);
        assert!(made[0].join("a.txt").exists());
        fs::write(d.join("坏.zip"), "not a zip").unwrap();
        let (made, e) = extract(&d.join("坏.zip"), false, None, &p);
        assert!(made.is_empty() && matches!(e, Some(Failed::Other(_))));
        assert!(!fs::read_dir(d).unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with(".bowu")));
    }

    #[test]
    fn packages_arent_archives() {
        use Package::*;
        for (n, p) in [("a.deb", Some(Deb)), ("A.DEB", Some(Deb)), ("a.rpm", Some(Rpm)), ("a-1:2-3-any.pkg.tar.zst", Some(Arch)), ("a.pkg.tar.xz", Some(Arch)), ("a.pkg.tar", Some(Arch)), ("a.tar.zst", None), ("pkg.tar.zst", None), ("a.pkg.zip", None), ("deb", None), ("a.deb.zip", None), ("a.src.rpm", None)] { assert_eq!(package(n), p, "{n}"); }
        for m in PACKAGES { assert!(!is_packed(m.0) && !can_extract(m.0)); }
    }

    #[test]
    fn the_paths_of_a_package_are_in_order() {
        const F: u32 = 0o100755;
        let list = |v: &[&[u8]], most, mode| { let mut f = Found::package(most); for n in v { assert!(f.add(n, mode, Some(1), None)); } let l = Folder::unpack(&f.pack(SortBy::Size, true, most, false), Path::new("/a"), most).unwrap(); (l.entries.iter().map(|e| e.name.clone()).collect::<Vec<_>>(), l.more, l.pack.unwrap().files) };
        let v: [&[u8]; 13] = [b"./opt/x/lib/a", b"opt/x/bin/run", b"opt/bin", b"usr/lib/b10", b"usr/lib/b9", b"usr/share/applications/z.desktop", b"usr/share/applications/mimeinfo.cache", b"etc/x.conf", b"/usr/bin/../bin/b", b"usr/bin/A", b"sbin/c", b"usr/binary/d", b"usr/lib/b9"];
        let want = ["/opt/x/bin/run", "/sbin/c", "/usr/bin/A", "/usr/bin/bin/b", "/usr/share/applications/z.desktop", "/etc/x.conf", "/opt/bin", "/opt/x/lib/a", "/usr/binary/d", "/usr/lib/b9", "/usr/lib/b10", "/usr/share/applications/mimeinfo.cache"];
        let (got, more, files) = list(&v, 99, F);
        assert_eq!((got, more, files), (want.map(str::to_owned).to_vec(), 0, 12));
        // Whatever order they come in, and with room for only a few, it's the first ones.
        for turn in 0..v.len() { let mut v = v; v.rotate_left(turn); let (g, more, _) = list(&v, 5, F); assert_eq!((g, more), (want[..5].iter().map(|s| s.to_string()).collect(), 7)); }
        // What can't be seen in a name shows, and what isn't UTF-8 is guessed as elsewhere.
        assert_eq!(list(&[b"usr/share/a\n\xe2\x80\xaeb"], 9, F).0, ["/usr/share/a\u{fffd}\u{fffd}b"]);
        // Only folders, and then a file.
        let d: [&[u8]; 4] = [b"var", b"var/lib", b"var/lib/x", b"var/log"];
        assert_eq!(list(&d, 9, 0o040755), (vec!["/var/lib/x".into(), "/var/log".into()], 0, 0));
        let mut f = Found::package(9);
        for (n, m) in [(&b"usr"[..], 0o040755), (b"usr/a", F), (b"usr/b", 0o040755)] { f.add(n, m, None, None); }
        assert_eq!(Folder::unpack(&f.pack(SortBy::Name, false, 9, true), Path::new("/a"), 9).unwrap().entries.iter().map(|e| (e.name.as_str(), e.is_dir)).collect::<Vec<_>>(), [("/usr/a", false)]);
        // Very long ones, and more than anybody would keep.
        assert!(list(&[&b"abc/".repeat(1 << 18)], 9, F).0[0].len() <= FAR);
        let mut f = Found::package(9);
        for i in (0..200_000u32).rev() { f.add(format!("usr/share/d{}/{i}", i % 100).as_bytes(), F, Some(1), None); }
        f.add(b"usr/bin/last", F, Some(1), None);
        assert!(f.kept == 0 && f.paths.as_ref().unwrap().files.len() == 9);
        let l = Folder::unpack(&f.pack(SortBy::Name, false, 9, false), Path::new("/a"), 9).unwrap();
        assert_eq!((l.entries[0].name.as_str(), l.entries[1].name.as_str(), l.more), ("/usr/bin/last", "/usr/share/d0/0", 199_992));
    }

    #[test]
    fn a_link_unpacks_as_what_it_leads_to() {
        if seven().is_none() && bsdtar().is_none() { return; }
        let t = tempfile::tempdir().unwrap();
        let d = t.path().canonicalize().unwrap();
        for f in ["away/资料/a.txt", "here/x"] { let f = d.join(f); fs::create_dir_all(f.parent().unwrap()).unwrap(); fs::write(f, "x").unwrap(); }
        if !Command::new("tar").arg("-czf").arg(d.join("away/new.tar.gz")).arg("-C").arg(d.join("away")).arg("资料").status().is_ok_and(|s| s.success()) { return; }
        std::os::unix::fs::symlink("../away/new.tar.gz", d.join("here/latest")).unwrap();
        // All the way, not only to the tar, next to the link and named after the archive.
        let (made, e) = extract(&d.join("here/latest"), false, None, &Progress::default());
        assert!(e.is_none() && made == [d.join("here/new")] && d.join("here/new/资料/a.txt").is_file(), "{made:?}");
        assert!(d.join("here/latest").is_symlink());
    }
    #[test]
    fn what_a_package_says_fills_the_gaps() {
        let h = "0123456789abcdef0123456789abcdef";
        let look = |f: Found, most| { let l = Folder::unpack(&f.pack(SortBy::Name, false, most, true), Path::new("/a"), most).unwrap(); (l.entries.iter().map(|e| format!("{} {}", e.name, if e.size == UNSIZED { "?".into() } else { e.size.to_string() })).collect::<Vec<_>>().join(", "), l.pack.unwrap().files) };
        let later = || Instant::now() + Duration::from_secs(60);
        let with = |lines: &str| { let mut f = Found::package(9); f.add(b"./opt/x", 0o100755, Some(5), None); f.front = Front::Sums(lines.as_bytes().to_vec()); f };
        // What was read stays, and the rest has no size.
        let mut f = with(&format!("{h}  opt/x\n{h}  usr/bin/x\n{h}  /etc/y\n{h}  usr/bin/x\n"));
        assert!(!f.fill(later()));
        assert_eq!(look(f, 9), ("/usr/bin/x ?, /etc/y ?, /opt/x 5".into(), 3));
        // Nothing leads out, or shows as something else.
        let mut f = with(&format!("{h}  ../../usr/bin/./a\n{h}  ..\n{h}  etc/\u{202e}b\u{7}\n{h}  {}\n", "l".repeat(9000)));
        f.fill(later());
        let v = look(f, 9);
        assert!(v.0.starts_with("/usr/bin/a ?, /etc/\u{fffd}b\u{fffd} ?, /lll") && v.0.len() < 400 && v.1 == 4, "{v:?}");
        // However many there are, it ends.
        let mut f = with(&(0..300_000).map(|i| format!("{h}  usr/share/{i}\n")).collect::<String>());
        let at = Instant::now();
        f.fill(at + Duration::from_millis(50));
        assert!(at.elapsed() < Duration::from_secs(1));
        assert_eq!(look(f, 9).0.split(", ").count(), 9);
        // With nothing said it's as it was.
        let mut f = with("");
        assert!(!f.fill(later()) && look(f, 9) == ("/opt/x 5".into(), 1));
        let mut f = Found::package(9);
        f.front = Front::Header(vec![0; 40], 2);
        assert!(!f.fill(later()) && f.is_empty());
    }
}

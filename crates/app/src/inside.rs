//! What's in an archive: only a list, made by a helper that can do nothing but read. It's this program run with `--list`.
//!
//! libarchive knows nearly all of them, and gives names as they are, whatever is in them. 7-Zip helps out with the few it
//! doesn't know. Both get so much time, and then what's been found until then has to do.

use std::ffi::{CStr, CString, OsStr, c_char, c_int, c_void};
use std::io::{BufRead, BufReader, Read, Seek};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bowu_core::archive::{self, ABOUT, Found, Package};
use bowu_core::front::{self, Front};
use bowu_core::list::{Entry, SortBy};
use bowu_core::peek::Folder;
use qingqi::process;

use crate::pictures::{Drawn, Lib, P, Timed, call, confine, give, reply};
use crate::preview::MOST;
use qingqi::shut::{Needs, shut_in};

/// As long as it may read. Some have to be unpacked from end to end to find out.
pub const LIMIT: Duration = Duration::from_millis(1500);
/// For starting, and for sorting what was found.
const MORE: Duration = Duration::from_millis(1500);
/// Of the time for reading, for what a deb says about itself.
const ABOUT_IT: Duration = Duration::from_millis(300);
/// Of the time after that, for adding what a package said.
const FILL: Duration = Duration::from_millis(500);
/// The most memory it may take. What xz and zstd want at most unless someone insists is far below.
const MEMORY: u64 = 1 << 30;
const ORDERS: [SortBy; 4] = [SortBy::Name, SortBy::Size, SortBy::Type, SortBy::Modified];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum End { /** All of it was read. */ Whole, /** It goes on, or is damaged from there. */ Cut, Locked, /** Neither the list nor any of it. */ Failed, /** There's no library to read it. */ Missing }
const ENDS: [End; 5] = [End::Whole, End::Cut, End::Locked, End::Failed, End::Missing];

pub enum Seen { List(Folder), Locked, Failed, /** Nothing here can read it. */ Missing }

/// Lists what's in `e`. None once nobody wants it any more.
pub fn list(e: &Entry, (by, down): (SortBy, bool), stop: &Arc<AtomicBool>) -> Option<Seen> {
    let (end, mut last) = (Instant::now() + LIMIT, Seen::Failed);
    for with in ["lib", "7z"] {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() || with == "7z" && (/* It would only find the tar in it. */ archive::is_tar(e.mime) || archive::is_single(e.mime) || /* Or whatever else goes by that name. */ archive::is_package(e.mime) || archive::seven().is_none()) { break; }
        let r = ask(with, e, by, down, left, stop);
        if stop.load(Relaxed) { return None; }
        match r {
            Some((End::Locked, _)) => return Some(Seen::Locked),
            Some((End::Whole | End::Cut, d)) if let Some(f) = Folder::unpack(&d, &e.path, MOST) => return Some(Seen::List(f)),
            Some((End::Missing, _)) => last = Seen::Missing,
            _ => last = Seen::Failed,
        }
    }
    Some(last)
}

fn ask(with: &str, e: &Entry, by: SortBy, down: bool, left: Duration, stop: &Arc<AtomicBool>) -> Option<(End, Vec<u8>)> {
    let r = run(&["--list", with, &ORDERS.iter().position(|o| *o == by)?.to_string(), &(down as u8).to_string(), &left.as_millis().to_string()], &bowu_core::mime::named(&e.path), left, stop);
    r.and_then(|r| Some((*ENDS.get(r.0 as usize)?, r.3)))
}
/// Has a helper look at `file`, and gives its one answer. It's ended at once when nobody wants that any more.
pub fn run(how: &[&str], file: &Path, left: Duration, stop: &Arc<AtomicBool>) -> Option<Drawn> {
    let mut c = Command::new("/proc/self/exe").args(how).arg(file).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let mut from = Timed::new(c.stdout.take()?);
    from.start(left + MORE, Some((stop.clone(), Duration::ZERO)));
    let r = reply(&mut from).ok();
    c.kill().ok();
    c.wait().ok();
    r
}
/// For such a helper, before it does anything.
pub fn begin() {
    confine();
    let most = libc::rlimit { rlim_cur: MEMORY, rlim_max: MEMORY };
    // SAFETY: only tells the kernel.
    unsafe { libc::setrlimit(libc::RLIMIT_AS, &most); }
}

/// The helper's side.
pub fn serve() {
    begin();
    let a: Vec<_> = std::env::args_os().skip(2).collect();
    let [with, by, down, ms, file] = &a[..] else { return };
    let number = |s: &OsStr| s.to_str().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
    let (by, down, file) = (ORDERS[number(by) as usize % 4], number(down) == 1, Path::new(file));
    let (lib, ms) = (with == "lib", Duration::from_millis(number(ms)));
    shut_in(if lib { Needs::Nothing } else { Needs::Reader });
    let found = Arc::new(Mutex::new(Found::default()));
    let send = move |f: &mut Found, how: End| -> ! {
        let how = match how { End::Cut if f.is_empty() => End::Failed, h => h };
        let d = if matches!(how, End::Whole | End::Cut) { std::mem::take(f).pack(by, down, MOST, how == End::Cut) } else { vec![] };
        give(&mut std::io::stdout(), &(ENDS.iter().position(|e| *e == how).unwrap() as u32, 0, (0, 0), d)).ok();
        std::process::exit(0)
    };
    // However deep a library is in something, time's up when it's up. Whoever is first sends, and nobody gets the list after that.
    let f = found.clone();
    std::thread::spawn(move || {
        std::thread::sleep(ms);
        let mut f = f.lock().unwrap();
        // The one file in it is all there is, whatever its size.
        let how = if f.single || f.fill(Instant::now() + FILL) { End::Whole } else { End::Cut };
        send(&mut f, how)
    });
    let how = if lib { by_library(file, &found).unwrap_or(End::Missing) } else { by_seven(file, &found).unwrap_or(End::Failed) };
    let mut f = found.lock().unwrap();
    let how = mend(&mut f, how);
    send(&mut f, how)
}
/// When a package is damaged, what it said at its front still tells what should be in it.
fn mend(f: &mut Found, how: End) -> End {
    if !matches!(how, End::Cut | End::Failed) || matches!(f.front, Front::None) { return how; }
    f.fill(Instant::now() + FILL);
    if f.is_empty() { how } else { End::Cut }
}

fn by_library(file: &Path, found: &Mutex<Found>) -> Option<End> {
    // Names in UTF-16 come out as UTF-8 then. Only this thread is told.
    // SAFETY: what's made is never freed, and there's one for each run.
    unsafe { libc::uselocale(libc::newlocale(libc::LC_CTYPE_MASK, c"C.UTF-8".as_ptr(), null_mut())); }
    let package = archive::package(&file.file_name()?.to_string_lossy());
    if package.is_some() { *found.lock().unwrap() = Found::package(MOST); }
    let how = read(file, found, package, c"archive_read_support_format_zip_seekable")?;
    if package.is_some() { return Some(how); }
    // The list is at the end of a zip. Without that it can still be read from the start, but nothing tells whether that's all.
    if how == End::Cut && found.lock().unwrap().is_empty() && read(file, found, None, c"archive_read_support_format_zip_streamable")? == End::Locked { return Some(End::Locked); }
    Some(how)
}
/// What's read from the one archive in another, a piece at a time.
struct Inner { from: P, data: unsafe extern "C" fn(P, *mut c_void, usize) -> isize, buf: Vec<u8> }
unsafe extern "C" fn more(_: P, i: *mut c_void, to: *mut *const c_void) -> isize {
    // SAFETY: it's what was given along with this, and only used here.
    unsafe { let i = &mut *i.cast::<Inner>(); *to = i.buf.as_ptr().cast(); (i.data)(i.from, i.buf.as_mut_ptr().cast(), i.buf.len()).max(-1) }
}

/// An rpm's header. It comes after a lead of a fixed length and the signatures, which are kept in the same way.
fn header(file: &Path) -> Option<Front> {
    let mut f = std::fs::File::open(file).ok()?;
    let start = |f: &mut std::fs::File| { let mut b = [0; 16]; f.read_exact(&mut b).ok()?; let n = |i: usize| u32::from_be_bytes(b[i..i + 4].try_into().unwrap()) as usize; (b[..4] == [0x8e, 0xad, 0xe8, 1]).then_some((n(8), n(8) * 16 + n(12))) };
    f.seek(std::io::SeekFrom::Start(96)).ok()?;
    let (_, long) = start(&mut f)?;
    f.seek_relative(long.next_multiple_of(8) as i64).ok()?;
    let (n, long) = start(&mut f)?;
    let mut b = vec![0; Some(long).filter(|l| *l <= front::MOST)?];
    f.read_exact(&mut b).ok()?;
    Some(Front::Header(b, n))
}

fn read(file: &Path, found: &Mutex<Found>, package: Option<Package>, zip: &CStr) -> Option<End> {
    let l = Lib::open(c"libarchive.so.13")?;
    let single = archive::is_single(bowu_core::mime::of_name(&file.file_name()?.to_string_lossy()));
    // Any archive passes for the inside of one of these.
    if package == Some(Package::Rpm) {
        let mut b = [0; 4];
        if std::fs::File::open(file).and_then(|mut f| f.read_exact(&mut b)).is_err() || b != [0xed, 0xab, 0xee, 0xdb] { return Some(End::Failed); }
        if let Some(f) = header(file) { found.lock().unwrap().front = f; }
    }
    let parts: Vec<CString> = archive::volumes(file).iter().filter_map(|p| CString::new(p.as_os_str().as_bytes()).ok()).collect();
    let paths: Vec<*const c_char> = parts.iter().map(|p| p.as_ptr()).chain([null()]).collect();
    // SAFETY: the types are those in archive.h and archive_entry.h. An entry and its name are used only until the next one is asked for.
    unsafe {
        let mut a = call!(l, c"archive_read_new", () -> P,);
        if a.is_null() { return None; }
        // Only those that need no other program and look at no other file.
        let with = |a: P, n: &CStr| { if let Some(f) = l.get::<unsafe extern "C" fn(P) -> c_int>(n) { f(a); } };
        let filters = |a: P| for n in [c"archive_read_support_filter_gzip", c"archive_read_support_filter_bzip2", c"archive_read_support_filter_xz", c"archive_read_support_filter_lzma", c"archive_read_support_filter_zstd", c"archive_read_support_filter_lzip", c"archive_read_support_filter_lz4", c"archive_read_support_filter_compress"] { with(a, n); };
        if package != Some(Package::Deb) { filters(a); }
        if let Some(p) = package {
            for n in match p { Package::Deb => [c"archive_read_support_format_ar"].as_slice(), Package::Rpm => &[c"archive_read_support_filter_rpm", c"archive_read_support_format_cpio"], Package::Arch => &[c"archive_read_support_format_tar"] } { with(a, n); }
        } else if single { with(a, c"archive_read_support_format_raw"); } else {
            for n in [c"archive_read_support_format_tar", c"archive_read_support_format_cpio", zip, c"archive_read_support_format_7zip", c"archive_read_support_format_rar", c"archive_read_support_format_rar5", c"archive_read_support_format_lha", c"archive_read_support_format_cab", c"archive_read_support_format_empty"] { with(a, n); }
        }
        // What it holds goes with this process, which reads one archive.
        let next = l.get::<unsafe extern "C" fn(P, *mut P) -> c_int>(c"archive_read_next_header")?;
        let name = l.get::<unsafe extern "C" fn(P) -> *const c_char>(c"archive_entry_pathname")?;
        let mode = l.get::<unsafe extern "C" fn(P) -> u32>(c"archive_entry_mode")?;
        let size = l.get::<unsafe extern "C" fn(P) -> i64>(c"archive_entry_size")?;
        let sized = l.get::<unsafe extern "C" fn(P) -> c_int>(c"archive_entry_size_is_set")?;
        let time = l.get::<unsafe extern "C" fn(P) -> i64>(c"archive_entry_mtime")?;
        let timed = l.get::<unsafe extern "C" fn(P) -> c_int>(c"archive_entry_mtime_is_set")?;
        let locked = |a: P| Some(call!(l, c"archive_read_has_encrypted_entries", (P) -> c_int, a) > 0 || { let e = call!(l, c"archive_error_string", (P) -> *const c_char, a); !e.is_null() && CStr::from_ptr(e).to_bytes().windows(5).any(|w| w == b"crypt") });
        let failed = |a: P| Some(if found.lock().unwrap().is_empty() && locked(a)? { End::Locked } else { End::Cut });
        // It isn't one it knows. Asking anything about it now would crash.
        if call!(l, c"archive_read_open_filenames", (P, *const *const c_char, usize) -> c_int, a, paths.as_ptr(), 1 << 16) != 0 { return Some(End::Cut); }
        if package == Some(Package::Deb) {
            type Data = unsafe extern "C" fn(P, *mut c_void, usize) -> isize;
            type More = unsafe extern "C" fn(P, *mut c_void, *mut *const c_void) -> isize;
            let data = l.get::<Data>(c"archive_read_data")?;
            // The tar file that comes next in it.
            let inner = |from: P| {
                let i = Box::leak(Box::new(Inner { from, data, buf: vec![0; 1 << 16] }));
                let a = call!(l, c"archive_read_new", () -> P,);
                if a.is_null() { return None; }
                filters(a);
                with(a, c"archive_read_support_format_tar");
                Some((call!(l, c"archive_read_open", (P, *mut c_void, *const c_void, More, *const c_void) -> c_int, a, (&raw mut *i).cast(), null(), more, null()) == 0).then_some(a))
            };
            // What it says about itself comes first, and what's to be installed after that.
            let sums = |a: P| -> Option<Vec<u8>> {
                let (until, mut room, mut e) = (Instant::now() + ABOUT_IT, front::MOST as i64, null_mut());
                while Instant::now() < until && matches!(next(a, &mut e), 0 | -20) {
                    // Everything before it has to be unpacked too.
                    room = room.checked_sub(size(e).max(0)).filter(|r| *r >= 0)?;
                    let n = name(e);
                    if n.is_null() || !matches!(CStr::from_ptr(n).to_bytes(), b"md5sums" | b"./md5sums") { continue; }
                    let (mut b, mut at) = (vec![0; size(e).max(0) as usize], 0);
                    while at < b.len() && Instant::now() < until { match data(a, b[at..].as_mut_ptr().cast(), (b.len() - at).min(1 << 16)) { n @ 1.. => at += n as usize, _ => break } }
                    b.truncate(at);
                    return Some(b);
                }
                None
            };
            let is = |n: &[u8], what: &[u8]| n.strip_prefix(what).is_some_and(|r| r.is_empty() || r[0] == b'.');
            loop {
                let mut e = null_mut();
                if next(a, &mut e) != 0 { return Some(End::Failed); }
                let n = name(e);
                let n = if n.is_null() { b"" } else { CStr::from_ptr(n).to_bytes() };
                if is(n, b"data.tar") { break; }
                if is(n, b"control.tar") && matches!(found.lock().unwrap().front, Front::None) && let Some(b) = inner(a)?.and_then(sums) { found.lock().unwrap().front = Front::Sums(b); }
            }
            let Some(i) = inner(a)? else { return Some(End::Cut) };
            a = i;
        }
        let mut known = package != Some(Package::Arch);
        // What an Arch package says about itself comes first in it. Without that it's a tar file like any other.
        let tar = || { *found.lock().unwrap() = Found::default(); read(file, found, None, zip) };
        loop {
            let mut e = null_mut();
            match next(a, &mut e) {
                1 if known => return Some(End::Whole),
                1 => return tar(),
                // It can go on after these.
                0 | -10 | -20 if !e.is_null() => {}
                _ => return failed(a),
            }
            let n = name(e);
            let n = if n.is_null() { "\u{fffd}".as_bytes() } else { CStr::from_ptr(n).to_bytes() };
            // A link may not say how long it is.
            let (s, t) = (if sized(e) != 0 { Some(size(e).max(0) as u64) } else if mode(e) & 0o170000 == 0o120000 { Some(0) } else { None }, (timed(e) != 0).then(|| time(e)));
            if package == Some(Package::Arch) {
                let n = n.strip_prefix(b"./").unwrap_or(n);
                known |= n == ABOUT[0];
                if ABOUT.contains(&n) { continue; }
                if !known { return tar(); }
            }
            if !single {
                if !found.lock().unwrap().add(n, mode(e), s, t) { return Some(End::Cut); }
                continue;
            }
            // Anything at all passes for one that isn't compressed.
            if call!(l, c"archive_filter_count", (P) -> c_int, a) < 2 { return Some(End::Cut); }
            // Its own name isn't in most of them, and how long it is only shows once it's been read.
            let own = archive::stem(file.file_name()?.to_str().unwrap_or("\u{fffd}")).as_bytes();
            let n = if n == b"data" { own } else { n };
            { let mut f = found.lock().unwrap(); f.add(n, 0o100644, None, t); f.single = true; }
            let block = l.get::<unsafe extern "C" fn(P, *mut P, *mut usize, *mut i64) -> c_int>(c"archive_read_data_block")?;
            let (mut at, mut len, mut from, mut sum) = (null_mut(), 0, 0, 0u64);
            loop { match block(a, &mut at, &mut len, &mut from) { 0 | -10 | -20 => sum = from as u64 + len as u64, 1 => break, _ => return Some(if sum == 0 { *found.lock().unwrap() = Found::default(); End::Failed } else { End::Whole }) } }
            found.lock().unwrap().add(n, 0o100644, Some(sum), t);
            return Some(End::Whole);
        }
    }
}

/// The empty password keeps it from asking for one.
fn by_seven(file: &Path, found: &Mutex<Found>) -> Option<End> {
    let (from, to) = std::io::pipe().ok()?;
    let mut c = Command::new(archive::seven()?);
    c.args(["l", "-slt", "-ba", "-spd", "-sccUTF-8", "-p", "--"]).arg(file).env("LC_ALL", "C.UTF-8").stdin(Stdio::null()).stderr(to.try_clone().ok()?).stdout(to);
    process::die_with_us(&mut c);
    let mut child = c.spawn().ok()?;
    // It has the other ends of the pipe.
    drop(c);
    let (mut from, mut l, mut locked) = (BufReader::new(from), vec![], false);
    let (mut name, mut mode, mut size) = (vec![], 0, None);
    loop {
        l.clear();
        // No line is longer than a path can be.
        let n = Read::take(&mut from, 1 << 16).read_until(b'\n', &mut l).ok()?;
        let s = l.trim_ascii_end();
        if s.is_empty() {
            if !name.is_empty() && !found.lock().unwrap().add(&name, mode, size, None) { return Some(End::Cut); }
            (name, mode, size) = (vec![], 0o100644, None);
            if n == 0 { break; }
        }
        if let Some(v) = s.strip_prefix(b"Path = ") { name = v.to_vec(); }
        else if s == b"Folder = +" || s.starts_with(b"Attributes = D") { mode = 0o040755; }
        else if let Some(v) = s.strip_prefix(b"Size = ") { size = std::str::from_utf8(v).ok().and_then(|v| v.parse().ok()); }
        else if s.starts_with(b"ERROR") && s.windows(8).any(|w| w == b"password") { locked = true; }
    }
    let well = child.wait().is_ok_and(|s| s.success());
    Some(if well { End::Whole } else if locked && found.lock().unwrap().is_empty() { End::Locked } else { End::Cut })
}

#[cfg(test)]
mod tests {
    use super::*;
    use bowu_core::ops::Progress;

    #[test]
    fn both_ways_find_the_same() {
        if archive::seven().is_none() || Lib::open(c"libarchive.so.13").is_none() { return; }
        let d = std::env::temp_dir().join(format!("bowu-inside-{}", std::process::id()));
        std::fs::create_dir_all(d.join("资料/空")).unwrap();
        for (n, b) in [("资料/a.txt", "hello"), ("资料/空/b", ""), ("one.txt", "12345678")] { std::fs::write(d.join(n), b).unwrap(); }
        let p = Progress::default();
        let look = |by: fn(&Path, &Mutex<Found>) -> Option<End>, f: &Path| {
            let found = Mutex::default();
            let end = by(f, &found).unwrap();
            let l = Folder::unpack(&found.into_inner().unwrap().pack(SortBy::Name, false, 9, end != End::Whole), f, 9).unwrap();
            let pack = l.pack.unwrap();
            (end, l.entries.iter().map(|e| format!("{} {} {}", e.name, e.is_dir, e.size)).collect::<Vec<_>>().join(", "), pack.files, pack.size)
        };
        for (i, f) in archive::FORMATS.iter().enumerate() {
            let a = archive::create(&[d.join("资料")], &d, "a", i, "", &p).unwrap().unwrap();
            let want = (End::Whole, "空 true 0, a.txt false 5".to_owned(), 2, Some(5));
            assert_eq!(look(by_library, &a), want, "{}", f.0);
            if !f.0.starts_with("tar") { assert_eq!(look(by_seven, &a), want, "{}", f.0); }
            // Without its end there's less, or nothing.
            let b = std::fs::read(&a).unwrap();
            let half = d.join(format!("half.{}", f.0));
            std::fs::write(&half, &b[..b.len() / 2]).unwrap();
            assert_eq!(look(by_library, &half).0, End::Cut, "{}", f.0);
        }
        // Everything is behind the password, and only what's in the files.
        let a = archive::create(&[d.join("one.txt")], &d, "locked", 1, "x", &p).unwrap().unwrap();
        assert_eq!((look(by_library, &a).0, look(by_seven, &a).0), (End::Locked, End::Locked));
        let a = archive::create(&[d.join("one.txt")], &d, "locked", 0, "x", &p).unwrap().unwrap();
        assert_eq!(look(by_library, &a).1, "one.txt false 8");
        // One compressed file has only itself in it.
        assert!(Command::new("gzip").arg("-kn").arg(d.join("one.txt")).status().unwrap().success());
        assert_eq!(look(by_library, &d.join("one.txt.gz")), (End::Whole, "one.txt false 8".into(), 1, Some(8)));
        std::fs::write(d.join("bad.gz"), "words").unwrap();
        assert_eq!(look(by_library, &d.join("bad.gz")).1, "");
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// As dpkg makes them, only without a word about who made what.
    fn deb(parts: &[(&str, &[u8])]) -> Vec<u8> {
        let mut v = b"!<arch>\n".to_vec();
        for (n, b) in parts { v.extend(format!("{n:<16}{:<12}{:<6}{:<6}{:<8}{:<10}`\n", 0, 0, 0, 100644, b.len()).bytes()); v.extend(*b); if b.len() % 2 == 1 { v.push(b'\n'); } }
        v
    }
    /// The same for rpm: a lead, two headers with nothing in them, and the files.
    fn rpm(files: &[u8]) -> Vec<u8> {
        let mut v = vec![0; 96];
        v[..6].copy_from_slice(&[0xed, 0xab, 0xee, 0xdb, 3, 0]);
        for _ in 0..2 { v.extend([0x8e, 0xad, 0xe8, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]); }
        v.extend(files);
        v
    }

    #[test]
    fn packages_show_what_they_install() {
        if Lib::open(c"libarchive.so.13").is_none() || qingqi::find_program("bsdtar").is_none() { return; }
        let d = std::env::temp_dir().join(format!("bowu-packages-{}", std::process::id()));
        for n in ["usr/bin", "etc", "empty"] { std::fs::create_dir_all(d.join(n)).unwrap(); }
        for (n, b) in [("usr/bin/a", "hello"), ("usr/.PKGINFO", "mine"), ("etc/名字", "x"), (".PKGINFO", "pkgname = a"), (".MTREE", "?"), (".INSTALL", "post_install() { :; }")] { std::fs::write(d.join(n), b).unwrap(); }
        std::os::unix::fs::symlink("a", d.join("usr/bin/b")).unwrap();
        // Into a pipe it would add zeros at the end, which zstd takes for more.
        let tar = |how: &[&str], what: &[&str]| { let f = d.join("made"); assert!(Command::new("bsdtar").current_dir(&d).arg("-cf").arg(&f).args(how).args(what).status().unwrap().success()); std::fs::read(f).unwrap() };
        let look = |name: &str, b: &[u8]| {
            let f = d.join(name);
            std::fs::write(&f, b).unwrap();
            let found = Mutex::default();
            let end = by_library(&f, &found).unwrap();
            let l = Folder::unpack(&found.into_inner().unwrap().pack(SortBy::Name, false, 9, end != End::Whole), &f, 9).unwrap();
            (end, l.entries.iter().map(|e| e.name.clone()).collect::<Vec<_>>().join(" "), l.pack.unwrap().files)
        };
        let all = (End::Whole, "/usr/bin/a /usr/bin/b /etc/名字 /usr/.PKGINFO".to_owned(), 4);
        for (z, n) in [("", ""), ("--gzip", ".gz"), ("--xz", ".xz"), ("--zstd", ".zst"), ("--bzip2", ".bz2")] {
            let how: Vec<&str> = [z].into_iter().filter(|z| !z.is_empty()).collect();
            let data = tar(&how, &["./usr", "./etc"]);
            let (about, inner) = (tar(&["--gzip"], &["./.MTREE"]), format!("data.tar{n}"));
            assert_eq!(look("a.deb", &deb(&[("debian-binary", b"2.0\n"), ("control.tar.gz", &about), (&inner, &data)])), all, "{n}");
            assert_eq!(look("a.pkg.tar.zst", &tar(&how, &[".MTREE", "./.PKGINFO", ".INSTALL", "usr", "etc"])), all, "{n}");
            assert_eq!(look("a.rpm", &rpm(&tar(&[&how[..], &["--format=newc"]].concat(), &["./usr", "./etc"]))), all, "{n}");
        }
        // What it says about itself is only kept for when there's no time for the rest.
        std::fs::write(d.join("md5sums"), format!("{}  usr/bin/other\n", "0".repeat(32))).unwrap();
        for n in ["md5sums", "./md5sums"] {
            let f = d.join("s.deb");
            std::fs::write(&f, deb(&[("debian-binary", b"2.0\n"), ("control.tar.xz", &tar(&["--xz"], &[".PKGINFO", n])), ("data.tar.gz", &tar(&["--gzip"], &["./usr", "./etc"]))])).unwrap();
            assert_eq!(look("s.deb", &std::fs::read(&f).unwrap()), all);
            let found = Mutex::default();
            by_library(&f, &found).unwrap();
            let mut found = found.into_inner().unwrap();
            assert!(matches!(&found.front, Front::Sums(b) if b.ends_with(b"  usr/bin/other\n")) && !found.fill(Instant::now() + LIMIT));
            assert_eq!(Folder::unpack(&found.pack(SortBy::Name, false, 9, true), &f, 9).unwrap().entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["/usr/bin/a", "/usr/bin/b", "/usr/bin/other", "/etc/名字", "/usr/.PKGINFO"]);
        }
        // Damaged, or not all there, it still shows what should be in it, but never as the whole.
        let b = std::fs::read(d.join("s.deb")).unwrap();
        let mut broken = b.clone();
        let at = b.windows(8).position(|w| w == b"data.tar").unwrap() + 60;
        broken[at + 20..].fill(0x55);
        for b in [&b[..at - 60], &b[..at + 40], &broken] {
            std::fs::write(d.join("half.deb"), b).unwrap();
            let found = Mutex::default();
            let how = by_library(&d.join("half.deb"), &found).unwrap();
            let mut found = found.into_inner().unwrap();
            assert_eq!(mend(&mut found, how), End::Cut);
            assert!(Folder::unpack(&found.pack(SortBy::Name, false, 9, true), &d, 9).unwrap().entries.iter().any(|e| e.name == "/usr/bin/other"));
        }
        assert_eq!(look("t.deb", &deb(&[("debian-binary", b"2.0\n"), ("control.tar.xz", b"words"), ("data.tar.gz", &tar(&["--gzip"], &["./usr", "./etc"]))])), all);
        let (whole, zip) = (tar(&["--gzip"], &["usr"]), tar(&["--format=zip"], &["usr"]));
        // Cut off anywhere there's less, or nothing, and no more than that.
        for (n, b) in [("c.deb", deb(&[("debian-binary", b"2.0\n"), ("data.tar.gz", &whole)])), ("c.rpm", rpm(&tar(&["--gzip", "--format=newc"], &["usr"]))), ("c.pkg.tar.gz", tar(&["--gzip"], &[".PKGINFO", "usr"]))] {
            assert_eq!(look(n, &b).0, End::Whole);
            for i in (0..b.len() - 40).step_by(7) { let (e, _, files) = look(n, &b[..i]); assert!(e != End::Whole && files <= 3, "{n} {i}"); }
        }
        // Nothing in it isn't the same as not being one.
        std::fs::create_dir_all(d.join("none")).unwrap();
        assert_eq!(look("e.deb", &deb(&[("debian-binary", b"2.0\n"), ("data.tar", &tar(&[], &["-C", "none", "."]))])), (End::Whole, String::new(), 0));
        assert_eq!(look("e.pkg.tar", &tar(&[], &[".PKGINFO"])), (End::Whole, String::new(), 0));
        for n in ["z.deb", "z.rpm", "z.pkg.tar.zst"] { for b in [&zip[..], b"words", b"!<arch>\n", &[0; 5000], &rpm(&zip)[..], &deb(&[("debian-binary", b"2.0\n"), ("data.tar", &zip)])] {
            let (e, names, _) = look(n, b);
            // Nothing but zeros is a tar file with nothing in it.
            assert!(names.is_empty() && (e != End::Whole || n == "z.pkg.tar.zst" && b[0] == 0), "{n}: {e:?} {names}");
        } }
        // Any other tar file goes on as it was, and so does one that only sounds like a package.
        assert_eq!(look("a.tar.gz", &tar(&["--gzip"], &[".PKGINFO", "usr"])).1, "usr .PKGINFO");
        assert_eq!(look("b.pkg.tar.gz", &whole), (End::Whole, "bin .PKGINFO".into(), 3));
        assert_eq!(look("b.pkg.tar", &tar(&[], &[".MTREE"])), (End::Whole, ".MTREE".into(), 1));
        std::fs::remove_dir_all(&d).unwrap();
    }
}

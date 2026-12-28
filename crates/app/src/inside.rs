//! What's in an archive: only a list, made by a helper that can do nothing but read. It's this program run with `--list`.
//!
//! libarchive knows nearly all of them, and gives names as they are, whatever is in them. 7-Zip helps out with the few it
//! doesn't know. Both get so much time, and then what's been found until then has to do.

use std::ffi::{CStr, CString, OsStr, c_char, c_int};
use std::io::{BufRead, BufReader};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bowu_core::archive::{self, Found};
use bowu_core::list::{Entry, SortBy};
use bowu_core::peek::Folder;
use bowu_core::process;

use crate::pictures::{Drawn, Lib, P, Timed, call, confine, give, reply};
use crate::preview::MOST;
use crate::shut::{Needs, shut_in};

/// As long as it may read. Some have to be unpacked from end to end to find out.
pub const LIMIT: Duration = Duration::from_millis(1500);
/// For starting, and for sorting what was found.
const MORE: Duration = Duration::from_millis(1500);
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
        if left.is_zero() || with == "7z" && (/* It would only find the tar in it. */ archive::is_tar(e.mime) || archive::is_single(e.mime) || archive::seven().is_none()) { break; }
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
    let r = run(&["--list", with, &ORDERS.iter().position(|o| *o == by)?.to_string(), &(down as u8).to_string(), &left.as_millis().to_string()], &e.path, left, stop);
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
        let how = if f.single { End::Whole } else { End::Cut };
        send(&mut f, how)
    });
    let how = if lib { by_library(file, &found).unwrap_or(End::Missing) } else { by_seven(file, &found).unwrap_or(End::Failed) };
    send(&mut found.lock().unwrap(), how)
}

fn by_library(file: &Path, found: &Mutex<Found>) -> Option<End> {
    // Names in UTF-16 come out as UTF-8 then. Only this thread is told.
    // SAFETY: what's made is never freed, and there's one for each run.
    unsafe { libc::uselocale(libc::newlocale(libc::LC_CTYPE_MASK, c"C.UTF-8".as_ptr(), null_mut())); }
    let how = read(file, found, c"archive_read_support_format_zip_seekable")?;
    // The list is at the end of a zip. Without that it can still be read from the start, but nothing tells whether that's all.
    if how == End::Cut && found.lock().unwrap().is_empty() && read(file, found, c"archive_read_support_format_zip_streamable")? == End::Locked { return Some(End::Locked); }
    Some(how)
}
fn read(file: &Path, found: &Mutex<Found>, zip: &CStr) -> Option<End> {
    let l = Lib::open(c"libarchive.so.13")?;
    let single = archive::is_single(bowu_core::mime::of_name(&file.file_name()?.to_string_lossy()));
    let parts: Vec<CString> = archive::volumes(file).iter().filter_map(|p| CString::new(p.as_os_str().as_bytes()).ok()).collect();
    let paths: Vec<*const c_char> = parts.iter().map(|p| p.as_ptr()).chain([null()]).collect();
    // SAFETY: the types are those in archive.h and archive_entry.h. An entry and its name are used only until the next one is asked for.
    unsafe {
        let a = call!(l, c"archive_read_new", () -> P,);
        if a.is_null() { return None; }
        // Only those that need no other program and look at no other file.
        let with = |n: &CStr| { if let Some(f) = l.get::<unsafe extern "C" fn(P) -> c_int>(n) { f(a); } };
        for n in [c"archive_read_support_filter_gzip", c"archive_read_support_filter_bzip2", c"archive_read_support_filter_xz", c"archive_read_support_filter_lzma", c"archive_read_support_filter_zstd", c"archive_read_support_filter_lzip", c"archive_read_support_filter_lz4", c"archive_read_support_filter_compress"] { with(n); }
        if single { with(c"archive_read_support_format_raw"); } else {
            for n in [c"archive_read_support_format_tar", c"archive_read_support_format_cpio", zip, c"archive_read_support_format_7zip", c"archive_read_support_format_rar", c"archive_read_support_format_rar5", c"archive_read_support_format_lha", c"archive_read_support_format_cab", c"archive_read_support_format_empty"] { with(n); }
        }
        // What it holds goes with this process, which reads one archive.
        let next = l.get::<unsafe extern "C" fn(P, *mut P) -> c_int>(c"archive_read_next_header")?;
        let name = l.get::<unsafe extern "C" fn(P) -> *const c_char>(c"archive_entry_pathname")?;
        let mode = l.get::<unsafe extern "C" fn(P) -> u32>(c"archive_entry_mode")?;
        let size = l.get::<unsafe extern "C" fn(P) -> i64>(c"archive_entry_size")?;
        let sized = l.get::<unsafe extern "C" fn(P) -> c_int>(c"archive_entry_size_is_set")?;
        let time = l.get::<unsafe extern "C" fn(P) -> i64>(c"archive_entry_mtime")?;
        let timed = l.get::<unsafe extern "C" fn(P) -> c_int>(c"archive_entry_mtime_is_set")?;
        let locked = || Some(call!(l, c"archive_read_has_encrypted_entries", (P) -> c_int, a) > 0 || { let e = call!(l, c"archive_error_string", (P) -> *const c_char, a); !e.is_null() && CStr::from_ptr(e).to_bytes().windows(5).any(|w| w == b"crypt") });
        let failed = || Some(if found.lock().unwrap().is_empty() && locked()? { End::Locked } else { End::Cut });
        // It isn't one it knows. Asking anything about it now would crash.
        if call!(l, c"archive_read_open_filenames", (P, *const *const c_char, usize) -> c_int, a, paths.as_ptr(), 1 << 16) != 0 { return Some(End::Cut); }
        loop {
            let mut e = null_mut();
            match next(a, &mut e) {
                1 => return Some(End::Whole),
                // It can go on after these.
                0 | -10 | -20 if !e.is_null() => {}
                _ => return failed(),
            }
            let n = name(e);
            let n = if n.is_null() { "\u{fffd}".as_bytes() } else { CStr::from_ptr(n).to_bytes() };
            // A link may not say how long it is.
            let (s, t) = (if sized(e) != 0 { Some(size(e).max(0) as u64) } else if mode(e) & 0o170000 == 0o120000 { Some(0) } else { None }, (timed(e) != 0).then(|| time(e)));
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
        let n = std::io::Read::take(&mut from, 1 << 16).read_until(b'\n', &mut l).ok()?;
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
}

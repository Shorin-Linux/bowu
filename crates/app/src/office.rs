//! The words in office files, read by a helper that can do nothing else: this program run with `--read`. libarchive gets the
//! parts out of the zip one at a time, and `bowu_core::office` makes text of them.

use std::ffi::{CStr, CString, c_char, c_int};
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bowu_core::list::Entry;
use bowu_core::office::{self, Doc, End, Kind, Parts};
use bowu_core::peek::Text;

use crate::inside::{LIMIT, begin, run};
use crate::pictures::{Lib, P, call, give};
use qingqi::shut::{Needs, shut_in};

const KINDS: [Kind; 4] = [Kind::Words, Kind::Sheets, Kind::Slides, Kind::Open];
const ENDS: [End; 4] = [End::Read, End::Locked, End::Failed, End::Missing];

/// What's written in `e`, or why it can't be told. None once nobody wants it any more.
pub fn look(e: &Entry, kind: Kind, stop: &Arc<AtomicBool>) -> Option<Result<Text, End>> {
    let r = run(&["--read", &KINDS.iter().position(|k| *k == kind)?.to_string(), &LIMIT.as_millis().to_string()], &e.path, LIMIT, stop);
    if stop.load(Relaxed) { return None; }
    let (how, _, _, d) = r.unwrap_or((2, 0, (0, 0), vec![]));
    Some(match ENDS.get(how as usize) { Some(End::Read) => unpack(&d).ok_or(End::Failed), e => Err(e.copied().unwrap_or(End::Failed)) })
}
fn pack(t: &Text) -> Vec<u8> { [t.more as u32, t.flat as u32, t.heads.len() as u32].into_iter().chain(t.heads.iter().flat_map(|h| [h.0, h.1])).flat_map(u32::to_ne_bytes).chain(t.text.bytes()).collect() }
fn unpack(b: &[u8]) -> Option<Text> {
    let n = |i: usize| b.get(i * 4..i * 4 + 4).map(|b| u32::from_ne_bytes(b.try_into().unwrap()));
    let (more, flat, heads) = (n(0)? != 0, n(1)? != 0, n(2)? as usize);
    let text = String::from_utf8(b.get(12usize.checked_add(heads.checked_mul(8)?)?..)?.to_vec()).ok()?;
    let heads = (0..heads).map(|i| Some((n(3 + i * 2)?, n(4 + i * 2)?))).collect::<Option<_>>()?;
    Some(Text { text, more, heads, flat })
}

/// The helper's side.
pub fn serve() {
    begin();
    let a: Vec<_> = std::env::args_os().skip(2).collect();
    let [kind, ms, file] = &a[..] else { return };
    let number = |s: &std::ffi::OsStr| s.to_str().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
    let (kind, ms, file) = (KINDS[number(kind) as usize % 4], Duration::from_millis(number(ms)), Path::new(file));
    shut_in(Needs::Nothing);
    let doc = Arc::new(Mutex::new(Doc::default()));
    let send = |d: &mut Doc, how: End, cut: bool| -> ! {
        let how = if cut && d.is_empty() { End::Failed } else { how };
        let d = if how == End::Read { pack(&std::mem::take(d).finish(cut)) } else { vec![] };
        give(&mut std::io::stdout(), &(ENDS.iter().position(|e| *e == how).unwrap() as u32, 0, (0, 0), d)).ok();
        std::process::exit(0)
    };
    // As with archives: when time's up, what there is has to do.
    let d = doc.clone();
    std::thread::spawn(move || { std::thread::sleep(ms); send(&mut d.lock().unwrap(), End::Read, true) });
    let (how, broken) = read(file, kind, &doc);
    send(&mut doc.lock().unwrap(), how, broken)
}

/// Also whether something in it couldn't be read to its end.
fn read(file: &Path, kind: Kind, doc: &Mutex<Doc>) -> (End, bool) {
    if let Some(e) = older(file) { return (e, false); }
    let (Some(lib), Ok(path)) = (Lib::open(c"libarchive.so.13"), CString::new(file.as_os_str().as_bytes())) else { return (End::Missing, false) };
    let mut z = Zip { lib, path, broken: false, missing: false };
    let how = office::read(kind, &mut z, doc);
    (if z.missing { End::Missing } else { how }, z.broken)
}
/// Before there were zips, everything was in another kind of file. One with a password still is, with all of it in one stream.
fn older(file: &Path) -> Option<End> {
    let mut f = std::fs::File::open(file).ok()?;
    let mut head = [0; 512];
    f.read_exact(&mut head).ok()?;
    if head[..8] != [0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1] { return None; }
    let name: Vec<u8> = "EncryptedPackage".encode_utf16().flat_map(u16::to_le_bytes).collect();
    // The list of what's in it is where the head says, in pieces that usually follow one another.
    let size = 1u64 << u16::from_le_bytes([head[30], head[31]]).min(12);
    let at = (u32::from_le_bytes(head[48..52].try_into().unwrap()) as u64 + 1) * size;
    let mut b = vec![];
    f.seek(SeekFrom::Start(at)).ok()?;
    f.take(64 << 10).read_to_end(&mut b).ok()?;
    Some(if b.windows(name.len()).any(|w| w == name) { End::Locked } else { End::Failed })
}

struct Zip { lib: Lib, path: CString, broken: bool, /** The library lacks something. */ missing: bool }
/// One part as it's unpacked.
struct Part<'a> { a: P, get: unsafe extern "C" fn(P, *mut u8, usize) -> isize, broken: &'a mut bool }
impl Read for Part<'_> {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        // SAFETY: the archive is open while this is there, and the buffer is as long as it's said to be.
        let n = unsafe { (self.get)(self.a, b.as_mut_ptr(), b.len()) };
        if n < 0 { *self.broken = true; return Err(std::io::ErrorKind::InvalidData.into()); }
        Ok(n as usize)
    }
}
impl Zip {
    fn go(&mut self, want: &dyn Fn(&str) -> bool, with: &mut dyn FnMut(&str, &mut dyn Read) -> bool) -> Option<()> {
        let l = &self.lib;
        // SAFETY: the types are those in archive.h. A name is copied before the next entry is asked for.
        unsafe {
            let next = l.get::<unsafe extern "C" fn(P, *mut P) -> c_int>(c"archive_read_next_header")?;
            let name = l.get::<unsafe extern "C" fn(P) -> *const c_char>(c"archive_entry_pathname")?;
            let get = l.get::<unsafe extern "C" fn(P, *mut u8, usize) -> isize>(c"archive_read_data")?;
            let a = call!(l, c"archive_read_new", () -> P,);
            if a.is_null() { return None; }
            call!(l, c"archive_read_support_format_zip_seekable", (P) -> c_int, a);
            if call!(l, c"archive_read_open_filename", (P, *const c_char, usize) -> c_int, a, self.path.as_ptr(), 1 << 16) == 0 {
                loop {
                    let mut e = null_mut();
                    match next(a, &mut e) { 0 | -10 | -20 if !e.is_null() => {} 1 => break, _ => { self.broken = true; break; } }
                    let n = name(e);
                    if n.is_null() { continue; }
                    let n = CStr::from_ptr(n).to_string_lossy().replace('\\', "/");
                    if want(&n) && !with(&n, &mut Part { a, get, broken: &mut self.broken }) { break; }
                }
            }
            call!(l, c"archive_read_free", (P) -> c_int, a);
        }
        Some(())
    }
}
impl Parts for Zip { fn each(&mut self, want: &dyn Fn(&str) -> bool, with: &mut dyn FnMut(&str, &mut dyn Read) -> bool) { if self.go(want, with).is_none() { self.missing = true; } } }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_comes_over_as_it_was() {
        let t = Text { text: "标题\nwords".into(), more: true, heads: vec![(0, 6)], flat: true };
        assert_eq!(unpack(&pack(&t)), Some(t));
        for b in [&[][..], &[0; 11], &[1; 12], &[0xff; 40]] { assert!(unpack(b).is_none()); }
    }
}

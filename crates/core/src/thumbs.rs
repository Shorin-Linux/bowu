//! Previews, made by whichever thumbnailers are installed (/usr/share/thumbnailers).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::time::SystemTime;

struct Maker { exec: Vec<String>, mimes: Vec<String> }

static MAKERS: LazyLock<Vec<Maker>> = LazyLock::new(|| {
    let mut files: Vec<PathBuf> = crate::data_dirs().iter().flat_map(|d| std::fs::read_dir(d.join("thumbnailers")).into_iter().flatten().flatten().map(|e| e.path())).collect();
    files.sort();
    files.iter().filter_map(|f| parse(&std::fs::read_to_string(f).ok()?)).collect()
});

fn parse(s: &str) -> Option<Maker> {
    let get = |k: &str| s.lines().find_map(|l| l.strip_prefix(k)?.trim_start().strip_prefix('=')).map(str::trim);
    let exec: Vec<String> = get("Exec")?.split_whitespace().map(str::to_owned).collect();
    let there = |p: &str| if p.starts_with('/') { crate::is_executable(Path::new(p)) } else { crate::find_program(p).is_some() };
    if !there(exec.first()?) || get("TryExec").is_some_and(|t| !there(t)) { return None; }
    Some(Maker { exec, mimes: get("MimeType")?.split(';').filter(|m| !m.is_empty() && *m != "inode/directory").map(str::to_owned).collect() })
}

pub fn supported(mime: &str) -> bool { MAKERS.iter().any(|m| m.mimes.iter().any(|x| x == mime)) }

/// What comes of asking someone else first.
pub enum First { /** A PNG. */ Made(Vec<u8>), /** There can't be one, so a thumbnailer needn't try. */ Never, /** It's up to the thumbnailers. */ Pass }

/// What the preview of a file is called, in the shared cache too.
pub fn name(p: &Path) -> String { format!("{:x}.png", md5::compute(crate::to_uri(p))) }
/// The preview there already is, best a small one.
pub fn ready(p: &Path) -> Option<PathBuf> {
    let (cache, name, time) = (crate::cache_dir(), name(p), p.metadata().and_then(|m| m.modified()).ok());
    found(&cache, &name, time, false).or_else(|| found(&cache, &name, time, true))
}
fn found(cache: &Path, name: &str, modified: Option<SystemTime>, large: bool) -> Option<PathBuf> {
    let current = |f: &Path| f.metadata().and_then(|m| m.modified()).ok().zip(modified).is_some_and(|(t, m)| t >= m);
    ["large", "x-large", "xx-large"][large as usize..].iter().map(|s| cache.join("thumbnails").join(s).join(name)).chain([own(cache, name, large)]).find(|f| current(f))
}
fn own(cache: &Path, name: &str, large: bool) -> PathBuf { cache.join("bowu/thumbnails").join(if large { format!("512-{name}") } else { name.into() }) }

/// A preview no older than the file, from the shared cache or our own, or made now. Can take seconds.
/// `large` ones are up to 512 pixels wide and high, the others 256. `first` is asked for one of that size before any thumbnailer.
pub fn get(p: &Path, mime: &str, modified: Option<SystemTime>, name: &str, large: bool, first: impl Fn(u32) -> First) -> Option<PathBuf> { get_in(&crate::cache_dir(), p, mime, modified, name, large, first) }
fn get_in(cache: &Path, p: &Path, mime: &str, modified: Option<SystemTime>, name: &str, large: bool, first: impl Fn(u32) -> First) -> Option<PathBuf> {
    if let Some(f) = found(cache, name, modified, large) { return Some(f); }
    let (dir, f) = (cache.join("bowu/thumbnails"), own(cache, name, large));
    std::fs::create_dir_all(&dir).ok()?;
    // Written aside first, so a half-made preview is never picked up. Two links to one file may have it made at the same time.
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let part = dir.join(format!("{name}.{}-{}.png", std::process::id(), NEXT.fetch_add(1, Relaxed)));
    let thumbnailer = || MAKERS.iter().filter(|m| m.mimes.iter().any(|x| x == mime)).any(|m| {
        let mut c = Command::new("timeout");
        c.args(["20", &m.exec[0]]);
        for a in &m.exec[1..] {
            match a.as_str() { "%i" => c.arg(p), "%o" => c.arg(&part), "%u" => c.arg(crate::to_uri(p)), "%s" => c.arg(if large { "512" } else { "256" }), a => c.arg(a) };
        }
        c.stdin(std::process::Stdio::null()).output().is_ok_and(|o| o.status.success()) && part.metadata().is_ok_and(|m| m.len() > 0)
    });
    let made = match first(if large { 512 } else { 256 }) { First::Made(b) => std::fs::write(&part, b).is_ok(), First::Never => false, First::Pass => thumbnailer() };
    // Made of what has been replaced since, it would pass for one of the new file.
    let same = || p.metadata().and_then(|m| m.modified()).ok() == modified;
    if made && same() && std::fs::rename(&part, &f).is_ok() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| prune(&dir, 64 << 20));
        return Some(f);
    }
    std::fs::remove_file(&part).ok();
    None
}

/// Once the previews take more than `most` bytes, deletes the oldest until a quarter of that is free again.
fn prune(dir: &Path, most: u64) {
    let mut v: Vec<(SystemTime, u64, PathBuf)> = std::fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|e| { let m = e.metadata().ok()?; m.is_file().then_some((m.modified().ok()?, m.len(), e.path())) }).collect();
    let mut sum: u64 = v.iter().map(|f| f.1).sum();
    if sum <= most { return; }
    v.sort();
    for (_, n, p) in v { if sum <= most / 4 * 3 { break; } if std::fs::remove_file(p).is_ok() { sum -= n; } }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn old_previews_make_room() {
        let d = tempfile::tempdir().unwrap();
        for i in 0..8u64 { let p = d.path().join(i.to_string()); std::fs::write(&p, [0; 100]).unwrap(); std::fs::File::open(p).unwrap().set_modified(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(i)).unwrap(); }
        prune(d.path(), 800);
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 8);
        prune(d.path(), 700);
        assert!(!d.path().join("2").exists() && d.path().join("3").exists());
    }
    #[test]
    fn someone_else_goes_first() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("a.x");
        std::fs::write(&f, "x").unwrap();
        let time = || f.metadata().unwrap().modified().ok();
        let made = |px: u32| First::Made(px.to_string().into_bytes());
        for (large, n) in [(false, "256"), (true, "512")] { assert_eq!(std::fs::read_to_string(get_in(d.path(), &f, "no/such", time(), "n.png", large, made).unwrap()).unwrap(), n); }
        // What's there is taken, and nothing is left of what can't be made.
        assert!(get_in(d.path(), &f, "no/such", time(), "n.png", false, |_| panic!()).is_some());
        for no in [|_| First::Never, |_| First::Pass] { assert!(get_in(d.path(), &f, "no/such", time(), "other.png", false, no).is_none()); }
        // Replaced while it was drawn.
        let old = time();
        let turn = |px| { std::fs::File::open(&f).unwrap().set_modified(SystemTime::now() + std::time::Duration::from_secs(60)).unwrap(); made(px) };
        assert!(get_in(d.path(), &f, "no/such", old, "third.png", false, turn).is_none());
        assert_eq!(std::fs::read_dir(d.path().join("bowu/thumbnails")).unwrap().count(), 2);
    }
    #[test]
    fn entries_need_their_program() {
        let m = parse("[Thumbnailer Entry]\nTryExec=sh\nExec=sh -s %s %i %o\nMimeType=a/b;inode/directory;c/d;\n").unwrap();
        assert_eq!((m.exec.len(), m.mimes), (5, vec!["a/b".to_owned(), "c/d".to_owned()]));
        assert!(parse("Exec=no-such-program %i\nMimeType=a/b;\n").is_none());
    }
}

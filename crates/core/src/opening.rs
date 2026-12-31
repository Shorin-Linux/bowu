//! Opening files with the program the system has for them, but never with bowu itself, which is registered for archives.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed}};

use crate::apps::{self, App, Busy, Focus, Started};
use crate::mime::{Names, UNKNOWN, is_a, named, of_name};
use crate::{archive, icons, remote::{self, out}};

/// bowu's own desktop file.
pub const OWN: &str = "bowu.desktop";

fn by_name(p: &Path) -> &'static str { of_name(&p.file_name().unwrap_or_default().to_string_lossy()) }

/// Whether the system might hand such a file back to bowu. A type without a program goes to the one for what it's a kind of: a document to the one for zip.
fn doubtful(mime: &str) -> bool { mime == UNKNOWN || archive::types().any(|t| is_a(mime, t)) }
/// Whether a file can be handed to the system as it is, without finding out more. A link that says nothing itself is opened as what it leads to.
fn plain(p: &Path, link: bool, mime: &str) -> bool { !doubtful(mime) && (!link || by_name(p) != UNKNOWN) }

/// A file to open: whether it's a link, and its type as far as bowu knows.
pub struct ToOpen { pub path: PathBuf, pub link: bool, pub mime: &'static str }

/// What does it for a type.
#[derive(Clone, Debug, PartialEq)]
enum With { System, Default(App), Program(App), /** Only the user can say. */ Unknown }

/// The default program in what `gio mime` says, and all the others, best first.
fn parse(s: &str) -> (Option<&str>, impl Iterator<Item = &str>) {
    (s.lines().next().filter(|l| l.starts_with("Default ")).and_then(|l| l.rsplit_once(": ")).map(|l| l.1.trim()), s.lines().filter_map(|l| l.strip_prefix('\t')).map(str::trim))
}

/// The type as the system sees it, which looks inside where the name says nothing, or not enough.
fn inside(p: &Path) -> Result<String, String> {
    let s = out([OsStr::new("info"), "-a".as_ref(), "standard::content-type".as_ref(), p.as_os_str()])?;
    // A name with a line break in it may look like the answer, but comes before it.
    Ok(s.lines().rev().find_map(|l| l.trim().strip_prefix("standard::content-type: ")).unwrap_or(UNKNOWN).to_owned())
}

/// Gives each file to its program, whose window may come to the front as `focus` allows. Where there's none, `say` gets the file and its type for the user to choose one, and what went wrong too.
/// `apps` may be out of date, or empty. Slow, but no file waits for another, and `busy` ends once all are on their way.
pub fn open(mut files: Vec<ToOpen>, apps: &[App], focus: &Focus, busy: Busy, say: impl Fn(Result<(PathBuf, &'static str), String>) + Sync) {
    const AT_ONCE: usize = 16;
    sort(&mut files);
    let o = Opener { apps, focus, known: Mutex::default(), names: OnceLock::new(), new: AtomicBool::new(false), handled: apps::for_mime(apps, "x-scheme-handler/file").first().copied() };
    let (next, say) = (AtomicUsize::new(0), &say);
    std::thread::scope(|s| {
        let work = || while let Some(f) = files.get(next.fetch_add(1, Relaxed)) {
            match o.open(f) {
                Ok(Given::Away(r)) => { s.spawn(move || if let Err(e) = r.outcome() { say(Err(e)); }); }
                Ok(Given::Back(p, mime)) => say(Ok((p, mime))),
                Err(e) => say(Err(e)),
            }
        };
        let all: Vec<_> = (0..files.len().min(AT_ONCE)).map(|_| s.spawn(work)).collect();
        for t in all { t.join().ok(); }
        drop(busy);
        if o.new.load(Relaxed) { icons::tidy(); }
    });
}
/// What has to be looked into may be slow to answer.
fn sort(files: &mut [ToOpen]) { files.sort_by_key(|f| by_name(&f.path) == UNKNOWN); }

enum Given { Away(Started), Back(PathBuf, &'static str) }
type Known = Mutex<HashMap<String, Arc<OnceLock<Result<With, String>>>>>;
struct Opener<'a> { apps: &'a [App], focus: &'a Focus, known: Known, names: OnceLock<Names>, /** An entry with an icon was written. */ new: AtomicBool, /** What takes files of every type, before anything that's for theirs. */ handled: Option<&'a App> }

impl Opener<'_> {
    fn with(&self, mime: &str) -> Result<With, String> {
        let one = self.known.lock().unwrap().entry(mime.to_owned()).or_default().clone();
        one.get_or_init(|| self.ask(mime)).clone()
    }
    fn ask(&self, mime: &str) -> Result<With, String> {
        let said = out(["mime", mime])?;
        let (default, others) = parse(&said);
        let others: Vec<&str> = others.filter(|id| *id != OWN).collect();
        let first = |v: &[App]| others.iter().find_map(|id| v.iter().find(|a| a.id == *id).cloned());
        Ok(match default {
            Some(OWN) if others.is_empty() => With::Unknown,
            Some(OWN) => first(self.apps).or_else(|| first(&apps::installed())).map_or(With::Unknown, With::Program),
            // Only a program that's started over D-Bus has to be known.
            Some(d) => self.apps.iter().find(|a| a.id == d && a.bus_name().is_some()).cloned().map_or(With::System, With::Default),
            None if archive::is_archive(mime) => With::Unknown,
            None => With::System,
        })
    }
    /// Whether one of the programs for it is started over D-Bus. `gio` can't pass on that its window may come to the front.
    fn over_bus(&self, mime: &str) -> bool { self.apps.iter().any(|a| a.mimes.iter().any(|m| is_a(mime, m)) && a.bus_name().is_some()) }

    /// The type of a file whose name leaves no choice. An empty one is of another, and what's elsewhere is as it's called there.
    fn only(&self, p: &Path) -> Option<String> {
        if remote::is_remote(p) || p.starts_with(qingqi_core::home().join(".gvfs")) { return None; }
        std::fs::metadata(p).ok().filter(|m| m.is_file() && m.len() > 0)?;
        self.names.get_or_init(Names::read).only(p.file_name()?.to_str()?).map(str::to_owned)
    }

    /// Has the user see what starts: the file itself if it's a program with an icon, or else what opens it, which is `app` if that's known for sure and a good guess otherwise.
    fn show(&self, f: &Path, mime: &str, app: Option<&App>) {
        self.focus.ask(|| {
            if icons::runs(mime) && let Some((id, new)) = icons::entry(f, icons::By::System) { self.new.fetch_or(new, Relaxed); return id; }
            let not_own = |a: &&App| a.id != OWN;
            let kin = || self.apps.iter().filter(not_own).find(|a| a.mimes.iter().any(|m| m != UNKNOWN && is_a(mime, m)));
            app.or(self.handled).or_else(|| apps::for_mime(self.apps, mime).into_iter().find(not_own)).or_else(kin).map(|a| a.short_id().to_owned()).unwrap_or_default()
        });
    }

    fn open(&self, f: &ToOpen) -> Result<Given, String> {
        if self.handled.is_some() || plain(&f.path, f.link, f.mime) && !self.over_bus(f.mime) { self.show(&f.path, f.mime, None); return self.focus.open(std::slice::from_ref(&f.path)).map(Given::Away); }
        let p = named(&f.path);
        // By the system's judgement: many endings stand for several types. Only where one doesn't, it needn't be asked.
        let mime = match self.only(&p) { Some(m) => m, None => inside(&p)? };
        match if doubtful(&mime) || self.over_bus(&mime) { self.with(&mime)? } else { With::System } {
            With::System => { self.show(&f.path, &mime, None); self.focus.open(&[p]) }.map(Given::Away),
            With::Default(a) => { self.show(&f.path, &mime, Some(&a)); self.focus.open_by_default(&a, &p) }.map(Given::Away),
            With::Program(a) => { self.show(&f.path, &mime, Some(&a)); self.focus.open_with(&a, &[p]) }.map(Given::Away),
            // Types are kept for the whole run, like those from the system's lists.
            With::Unknown => { let name = by_name(&p); Ok(Given::Back(p, if name == mime { name } else { archive::types().find(|t| *t == mime).unwrap_or_else(|| mime.leak()) })) }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_gio_says() {
        let read = |s| { let (d, o) = parse(s); (d, o.collect::<Vec<_>>()) };
        let all = "Default application for “application/zip”: bowu.desktop\nRegistered applications:\n\tbowu.desktop\n\torg.kde.ark.desktop\nRecommended applications:\n\tbowu.desktop\n\torg.kde.ark.desktop\n";
        assert_eq!(read(all), (Some(OWN), vec![OWN, "org.kde.ark.desktop", OWN, "org.kde.ark.desktop"]));
        assert_eq!(read("Default application for “application/x: y”: a b.desktop\nRegistered applications:\n\ta b.desktop\nNo recommended applications\n"), (Some("a b.desktop"), vec!["a b.desktop"]));
        // One only added by hand is listed without being the default.
        assert_eq!(read("No default applications for “application/zip”\n"), (None, vec![]));
        assert_eq!(read(""), (None, vec![]));
    }

    #[test]
    fn only_archives_are_looked_into() {
        let ask = |n: &str, link| !plain(Path::new(n), link, of_name(n));
        for n in ["a.zip", "a.7z", "a.tar.gz", "a.docx", "a.odt", "a.jar", "a.epub", "a.svgz", "a.pkg.tar.zst", "bare"] { assert!(ask(n, false), "{n}"); }
        for n in ["a.txt", "a.pdf", "a.png", "a.mp4", "a.html"] { assert!(!ask(n, false) && !ask(n, true), "{n}"); }
        // What bowu found inside the target doesn't tell the system anything.
        assert!(plain(Path::new("bare"), false, "text/plain") && !plain(Path::new("bare"), true, "text/plain"));
    }

    #[test]
    fn silent_names_come_last() {
        let mut v = ["bare", "a.zip", "other", "b.txt"].map(|n| ToOpen { path: n.into(), link: false, mime: UNKNOWN });
        sort(&mut v);
        assert_eq!(v.map(|f| f.path), ["a.zip", "b.txt", "bare", "other"].map(PathBuf::from));
    }
}

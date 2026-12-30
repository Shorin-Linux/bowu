//! Opening files with the program the system has for them, but never with bowu itself, which is registered for archives.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use crate::apps::{self, App, Focus};
use crate::mime::{UNKNOWN, is_a, named, of_name};
use crate::{archive, remote::out};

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
enum With { System, Program(App), /** Only the user can say. */ Unknown }

/// The default program in what `gio mime` says, and all the others, best first.
fn parse(s: &str) -> (Option<&str>, impl Iterator<Item = &str>) {
    (s.lines().next().filter(|l| l.starts_with("Default ")).and_then(|l| l.rsplit_once(": ")).map(|l| l.1.trim()), s.lines().filter_map(|l| l.strip_prefix('\t')).map(str::trim))
}

/// The type as the system sees it, which looks inside where the name says nothing.
fn inside(p: &Path) -> Result<String, String> {
    let s = out([OsStr::new("info"), "-a".as_ref(), "standard::content-type".as_ref(), p.as_os_str()])?;
    // A name with a line break in it may look like the answer, but comes before it.
    Ok(s.lines().rev().find_map(|l| l.trim().strip_prefix("standard::content-type: ")).unwrap_or(UNKNOWN).to_owned())
}

/// Gives each file to its program, whose window may come to the front as `focus` allows. Where there's none, `say` gets the file and its type for the user to choose one, and what went wrong too.
/// `apps` may be out of date, or empty. Slow.
pub fn open(mut files: Vec<ToOpen>, apps: &[App], focus: &Focus, mut say: impl FnMut(Result<(PathBuf, &'static str), String>)) {
    sort(&mut files);
    let mut o = Opener { apps, focus, known: HashMap::new() };
    for f in files { if let Some(r) = o.open(&f).transpose() { say(r); } }
}
/// What has to be looked into may be slow to answer, and nothing should wait for that.
fn sort(files: &mut [ToOpen]) { files.sort_by_key(|f| by_name(&f.path) == UNKNOWN); }

struct Opener<'a> { apps: &'a [App], focus: &'a Focus, known: HashMap<String, With> }

impl Opener<'_> {
    fn with(&mut self, mime: &str) -> Result<With, String> {
        if let Some(w) = self.known.get(mime) { return Ok(w.clone()); }
        let said = out(["mime", mime])?;
        let (default, others) = parse(&said);
        let others: Vec<&str> = match default { Some(d) if d != OWN => vec![d], _ => others.filter(|id| *id != OWN).collect() };
        let first = |v: &[App]| others.iter().find_map(|id| v.iter().find(|a| a.id == *id).cloned());
        let w = match default {
            Some(OWN) if others.is_empty() => With::Unknown,
            None if archive::is_archive(mime) => With::Unknown,
            None => With::System,
            Some(d) => first(self.apps).or_else(|| first(&apps::installed())).map_or(if d == OWN { With::Unknown } else { With::System }, With::Program),
        };
        self.known.insert(mime.to_owned(), w.clone());
        Ok(w)
    }

    /// Whether one of the programs for it is started over D-Bus. `gio` can't pass on that its window may come to the front, so which program it is has to be known then.
    fn over_bus(&self, mime: &str) -> bool { self.apps.is_empty() || self.apps.iter().any(|a| a.mimes.iter().any(|m| is_a(mime, m)) && a.bus_name().is_some()) }

    fn open(&mut self, f: &ToOpen) -> Result<Option<(PathBuf, &'static str)>, String> {
        if plain(&f.path, f.link, f.mime) && !self.over_bus(f.mime) { return self.focus.open(std::slice::from_ref(&f.path)).map(|()| None); }
        let p = named(&f.path);
        let name = by_name(&p);
        let mime = if name == UNKNOWN { inside(&p)? } else { name.to_owned() };
        match if doubtful(&mime) || self.over_bus(&mime) { self.with(&mime)? } else { With::System } {
            With::System => self.focus.open(&[p]).map(|()| None),
            With::Program(a) => self.focus.open_with(&a, &[p]).map(|()| None),
            // Types are kept for the whole run, like those from the system's lists.
            With::Unknown => Ok(Some((p, archive::types().find(|t| *t == mime).unwrap_or_else(|| if name == UNKNOWN { mime.leak() } else { name })))),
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

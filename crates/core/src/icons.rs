//! Desktop entries for Windows programs and AppImages, which come without one. While something starts, a shell may show its icon, and goes by the name of its entry to find that.
//! They last, as shells read all their entries anew whenever one changes. No menu shows them, and as they name no types, nothing is opened with them.

use std::path::{Path, PathBuf};

use crate::{data_dir, mime::is_a, remote, thumbs};

/// Says that an entry is ours, and whose it is.
const MARK: &str = "X-Bowu-File";

/// Whether the preview of such a file is its own icon, and opening it runs it.
pub fn runs(mime: &str) -> bool { is_a(mime, "application/x-msdownload") || mime == "application/x-dosexec" }

/// How it's started: by the system's program for it, or by itself.
#[derive(Clone, Copy)]
pub enum By { System, Itself }

/// The id of the entry with a program's own icon, and whether it had to be written. None if there's no preview of it yet: that isn't waited for.
/// None either for what comes and goes, on a server or a drive that can be taken out: entries would pile up, or be removed and written over and over.
pub fn entry(p: &Path, by: By) -> Option<(String, bool)> { entry_in(&data_dir().join("applications"), p, by, &thumbs::ready(p)?) }

fn entry_in(dir: &Path, p: &Path, by: By, icon: &Path) -> Option<(String, bool)> {
    let real = p.canonicalize().ok()?;
    if ["/run", "/media"].iter().any(|d| real.starts_with(d)) || remote::is_far(real.parent()?) { return None; }
    let id = format!("bowu-{}", thumbs::name(p).strip_suffix(".png")?);
    let (f, text) = (dir.join(format!("{id}.desktop")), text(p, by, icon)?);
    let old = std::fs::read_to_string(&f);
    if old.as_ref().is_ok_and(|o| *o == text) { return Some((id, false)); }
    // Whatever else has that name isn't ours to replace.
    if old.map_or(f.symlink_metadata().is_ok(), |o| whose(&o).is_none()) { return None; }
    std::fs::create_dir_all(dir).ok()?;
    let part = dir.join(format!(".{id}.{}", std::process::id()));
    if std::fs::write(&part, text).and_then(|()| std::fs::rename(&part, &f)).is_err() { std::fs::remove_file(&part).ok(); return None; }
    Some((id, true))
}

fn text(p: &Path, by: By, icon: &Path) -> Option<String> {
    let (path, icon) = (p.to_str()?, icon.to_str()?);
    // GLib takes such a program for one that isn't there, and with it the entry.
    if matches!(by, By::Itself) && path.contains('%') { return None; }
    let name: String = p.file_name()?.to_str()?.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    // First for the command, then for the file.
    let quoted: String = path.chars().flat_map(|c| [matches!(c, '"' | '`' | '$' | '\\').then_some('\\'), (c == '%').then_some('%'), Some(c)]).flatten().collect();
    let exec = format!("{}\"{quoted}\"", match by { By::System => "gio open ", By::Itself => "" });
    Some(format!("[Desktop Entry]\nType=Application\nName={}\nExec={}\nIcon={}\nNoDisplay=true\n{MARK}={}\n", value(&name), value(&exec), value(icon), value(path)))
}
/// Text as a value in such a file.
fn value(s: &str) -> String {
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() { match c { '\\' => out.push_str("\\\\"), '\n' => out.push_str("\\n"), '\r' => out.push_str("\\r"), '\t' => out.push_str("\\t"), ' ' if i == 0 => out.push_str("\\s"), c => out.push(c) } }
    out
}
/// The file an entry of ours is for.
fn whose(text: &str) -> Option<PathBuf> {
    let v = text.lines().find_map(|l| l.strip_prefix(MARK)?.strip_prefix('='))?;
    let (mut out, mut it) = (String::new(), v.chars());
    while let Some(c) = it.next() { out.push(if c != '\\' { c } else { match it.next()? { 'n' => '\n', 'r' => '\r', 't' => '\t', 's' => ' ', c => c } }); }
    Some(out.into())
}

/// Removes the entries whose program is gone. To be called once one was written, after the start.
pub fn tidy() { tidy_in(&data_dir().join("applications")); }
fn tidy_in(dir: &Path) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let n = e.file_name();
        let ours = n.to_str().and_then(|n| n.strip_prefix("bowu-")?.strip_suffix(".desktop")).is_some_and(|h| h.len() == 32 && h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
        if !ours || !e.file_type().is_ok_and(|t| t.is_file()) { continue; }
        let gone = |p: PathBuf| format!("bowu-{}", thumbs::name(&p)).strip_suffix(".png") == n.to_str().and_then(|n| n.strip_suffix(".desktop")) && p.symlink_metadata().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
        if std::fs::read_to_string(e.path()).ok().and_then(|s| whose(&s)).is_some_and(gone) { std::fs::remove_file(e.path()).ok(); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn entries_last_as_long_as_their_program() {
        let t = tempfile::tempdir().unwrap();
        let (dir, icon) = (t.path().join("share/applications"), t.path().join("i.png"));
        let odd = ["a b.exe", " %f \"q\" `x` $HOME \\n ;=#.exe", "line\nbreak\t[x].exe", "程序.EXE", "'.exe"];
        let files = odd.map(|n| { let p = t.path().join(n); fs::write(&p, "MZ").unwrap(); p });
        let mut ids = vec![];
        for p in &files {
            let (id, new) = entry_in(&dir, p, By::System, &icon).unwrap();
            let f = dir.join(format!("{id}.desktop"));
            let s = fs::read_to_string(&f).unwrap();
            assert!(new && s.lines().count() == 7 && whose(&s).as_deref() == Some(p), "{s}");
            // Nothing changes, not even the file.
            use std::os::unix::fs::MetadataExt;
            let ino = f.metadata().unwrap().ino();
            assert_eq!((entry_in(&dir, p, By::System, &icon), f.metadata().unwrap().ino()), (Some((id.clone(), false)), ino));
            ids.push(id);
        }
        // Only its icon has moved.
        assert!(entry_in(&dir, &files[0], By::System, &t.path().join("j.png")).unwrap().1);
        let theirs = [("bowu-x.desktop", "X-Bowu-File=/gone\n"), ("other.desktop", "X-Bowu-File=/gone\n"), ("bowu-0123456789abcdef0123456789abcdef.desktop", "X-Bowu-File=/gone\n"), ("bowu-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.desktop", "[Desktop Entry]\n")];
        for (n, s) in theirs { fs::write(dir.join(n), s).unwrap(); }
        for p in &files[1..3] { fs::remove_file(p).unwrap(); }
        tidy_in(&dir);
        let there = |n: &String| dir.join(format!("{n}.desktop")).exists();
        assert_eq!(ids.iter().map(there).collect::<Vec<_>>(), [true, false, false, true, true]);
        assert!(theirs.iter().all(|t| dir.join(t.0).exists()) && fs::read_dir(&dir).unwrap().count() == 7);
        // GLib would refuse this one.
        let p = t.path().join("50%.AppImage");
        fs::write(&p, "x").unwrap();
        assert!(entry_in(&dir, &p, By::Itself, &icon).is_none());
        // Something else by that name stays as it is, and there's none for what's gone.
        fs::write(dir.join(format!("{}.desktop", ids[3])), "[Desktop Entry]\nName=mine\n").unwrap();
        assert_eq!([&files[3], &files[1]].map(|p| entry_in(&dir, p, By::System, &icon)), [None, None]);
        assert!(fs::read_to_string(dir.join(format!("{}.desktop", ids[3]))).unwrap().contains("mine"));
    }
    #[test]
    fn only_windows_programs_run_when_opened() {
        assert!(runs("application/x-msdownload") && runs("application/vnd.microsoft.portable-executable") && !runs("application/vnd.appimage") && !runs("text/plain") && !runs(crate::mime::UNKNOWN));
    }
}

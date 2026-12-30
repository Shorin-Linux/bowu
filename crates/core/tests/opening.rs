//! Opens files with the real `gio`, among programs that only write down what they got. The environment is this program's own, so everything is one test.

use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use qingqi_core::apps::Focus;
use bowu_core::{mime::of_name, opening::{ToOpen, open}};

fn given(v: &[PathBuf]) -> Vec<ToOpen> { v.iter().map(|p| ToOpen { path: p.clone(), link: p.is_symlink(), mime: of_name(&p.file_name().unwrap().to_string_lossy()) }).collect() }

/// Settings, programs and files in a folder.
struct Desk(PathBuf);

impl Desk {
    fn new(dir: &Path, name: &str) -> Desk {
        let d = dir.join(name);
        for n in ["data/applications", "config", "share", "files"] { std::fs::create_dir_all(d.join(n)).unwrap(); }
        symlink("/usr/share/mime", d.join("share/mime")).unwrap();
        // SAFETY: there's no other thread.
        unsafe { for (k, n) in [("HOME", ""), ("XDG_DATA_HOME", "data"), ("XDG_CONFIG_HOME", "config"), ("XDG_CONFIG_DIRS", "none"), ("XDG_DATA_DIRS", "share")] { std::env::set_var(k, d.join(n)); } }
        let desk = Desk(d);
        // As it's installed.
        let own = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/bowu.desktop")).unwrap();
        let types = own.lines().find_map(|l| l.strip_prefix("MimeType=")).unwrap();
        desk.program("bowu", types);
        desk
    }
    fn program(&self, name: &str, types: &str) {
        let (sh, out) = (self.0.join(name), self.0.join("got"));
        // One write for each start, so nothing mixes.
        std::fs::write(&sh, format!("#!/bin/sh\nprintf '%s\\n' \"{name} ${{1##*/}}\" >> '{}'\n", out.display())).unwrap();
        std::fs::set_permissions(&sh, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(self.0.join(format!("data/applications/{name}.desktop")), format!("[Desktop Entry]\nType=Application\nName={name}\nExec=\"{}\" %f\nMimeType={types}\n", sh.display())).unwrap();
        assert!(std::process::Command::new("update-desktop-database").arg(self.0.join("data/applications")).status().unwrap().success());
    }
    fn settings(&self, s: &str) { std::fs::write(self.0.join("config/mimeapps.list"), s).unwrap(); }
    fn file(&self, name: &str) -> PathBuf {
        let p = self.0.join("files").join(name);
        std::fs::write(&p, if name.starts_with("seven") { &b"7z\xbc\xaf\x27\x1c\0\x04"[..] } else { b"PK\x03\x04" }).unwrap();
        p
    }
    /// What each program got, and what the user is asked about.
    fn open(&self, files: &[PathBuf]) -> (Vec<String>, Vec<(String, &'static str)>) {
        let (log, mut ask) = (self.0.join("got"), vec![]);
        std::fs::remove_file(&log).ok();
        open(given(files), &[], &Focus::default(), |r| { let (p, m) = r.unwrap(); ask.push((p.file_name().unwrap().to_string_lossy().into_owned(), m)); });
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let mut got: Vec<String> = std::fs::read_to_string(&log).unwrap_or_default().lines().map(str::to_owned).collect();
            if got.len() + ask.len() >= files.len() || Instant::now() > end { got.sort(); return (got, ask); }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

const NAMES: [&str; 5] = ["a.docx", "a.jar", "a.epub", "a.svgz", "a.pkg.tar.zst"];
fn all(program: &str, names: &[&str]) -> Vec<String> { let mut v: Vec<_> = names.iter().map(|n| format!("{program} {n}")).collect(); v.sort(); v }

#[test]
fn no_file_comes_back() {
    let dir = tempfile::tempdir().unwrap();
    let files = |d: &Desk| NAMES.map(|n| d.file(n)).to_vec();

    // The user has File Roller for archives, and so for what's made like them.
    let d = Desk::new(dir.path(), "chosen");
    d.program("org.gnome.FileRoller", "application/zip;application/zstd;application/gzip;application/x-tar;application/x-zstd-compressed-tar;");
    d.settings("[Default Applications]\napplication/zip=org.gnome.FileRoller.desktop\napplication/gzip=org.gnome.FileRoller.desktop\napplication/zstd=org.gnome.FileRoller.desktop\napplication/x-tar=org.gnome.FileRoller.desktop\napplication/x-zstd-compressed-tar=org.gnome.FileRoller.desktop\n");
    assert_eq!(d.open(&files(&d)), (all("org.gnome.FileRoller", &NAMES), vec![]));

    // Another program for archives, and nothing says which is the default.
    let d = Desk::new(dir.path(), "ark");
    d.program("ark", "application/zip;application/x-7z-compressed;application/zstd;application/gzip;application/x-compressed-tar;application/x-tar;application/x-zstd-compressed-tar;");
    let v: Vec<_> = files(&d).into_iter().chain(["b.7z", "b.tar.gz", "b.zip"].map(|n| d.file(n))).collect();
    assert_eq!(d.open(&v), (all("ark", &[&NAMES[..], &["b.7z", "b.tar.gz", "b.zip"]].concat()), vec![]));
    // It was taken off zip, which leaves nothing for documents.
    d.settings("[Removed Associations]\napplication/zip=ark.desktop;\n");
    assert_eq!(d.open(&[d.file("a.docx"), d.file("b.zip"), d.file("b.7z")]), (all("ark", &["b.7z"]), vec![("a.docx".into(), of_name("a.docx")), ("b.zip".into(), of_name("b.zip"))]));

    // Nothing but bowu. What's inside counts where the name says nothing, and a link is opened as what it leads to.
    let d = Desk::new(dir.path(), "alone");
    let (seven, link) = (d.file("seven"), d.0.join("files/link"));
    symlink(d.file("a.docx"), &link).unwrap();
    let (got, ask) = d.open(&[seven.clone(), link.clone(), d.file("a.odt"), d.file("b.zip"), d.file("c.docx")]);
    assert!(got.is_empty());
    assert_eq!(ask, [("a.odt", "a.odt"), ("b.zip", "b.zip"), ("c.docx", "c.docx"), ("seven", "a.7z"), ("a.docx", "a.docx")].map(|(n, like)| (n.to_owned(), of_name(like))));
    // Then there's something for both.
    d.program("ark", "application/x-7z-compressed;");
    d.program("office", &format!("{};{};", of_name("a.docx"), of_name("a.odt")));
    assert_eq!(d.open(&[seven, link, d.file("a.odt"), d.file("b.zip")]), (vec!["ark seven".into(), "office a.docx".into(), "office a.odt".into()], vec![("b.zip".into(), of_name("b.zip"))]));

    // Not even bowu has them.
    std::fs::remove_file(d.0.join("data/applications/bowu.desktop")).unwrap();
    assert!(std::process::Command::new("update-desktop-database").arg(d.0.join("data/applications")).status().unwrap().success());
    assert_eq!(d.open(&[d.file("b.zip")]), (vec![], vec![("b.zip".into(), of_name("b.zip"))]));
    // One that's gone is told about.
    let mut said = vec![];
    open(given(&[d.0.join("files/gone")]), &[], &Focus::default(), |r| said.push(r));
    assert!(matches!(&said[..], [Err(e)] if !e.is_empty()));
}

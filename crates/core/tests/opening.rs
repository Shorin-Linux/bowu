//! Opens files with the real `gio`, among programs that only write down what they got. The environment is this program's own, so everything is one test.

use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use qingqi_core::apps::{App, Busy, Focus, installed};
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
    fn program(&self, name: &str, types: &str) { self.program_with(name, types, ""); }
    fn program_with(&self, name: &str, types: &str, more: &str) {
        let (sh, out) = (self.0.join(name), self.0.join("got"));
        // One write for each start, so nothing mixes.
        std::fs::write(&sh, format!("#!/bin/sh\nprintf '%s\\n' \"{name} ${{1##*/}}\" >> '{}'\n", out.display())).unwrap();
        std::fs::set_permissions(&sh, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(self.0.join(format!("data/applications/{name}.desktop")), format!("[Desktop Entry]\nType=Application\nName={name}\nExec=\"{}\" %f\nMimeType={types}\n{more}\n", sh.display())).unwrap();
        assert!(std::process::Command::new("update-desktop-database").arg(self.0.join("data/applications")).status().unwrap().success());
    }
    fn settings(&self, s: &str) { std::fs::write(self.0.join("config/mimeapps.list"), s).unwrap(); }
    fn file(&self, name: &str) -> PathBuf {
        let p = self.0.join("files").join(name);
        std::fs::write(&p, if name.starts_with("seven") { &b"7z\xbc\xaf\x27\x1c\0\x04"[..] } else { b"PK\x03\x04" }).unwrap();
        p
    }
    /// The same with programs that are known.
    fn takes(&self, apps: &[App], file: &Path) -> Vec<String> { self.got(|| open(given(&[file.into()]), apps, &Focus::default(), Busy::new(), |r| panic!("{:?}", r.map(|r| r.1)))) }
    fn got(&self, f: impl FnOnce()) -> Vec<String> {
        let log = self.0.join("got");
        std::fs::remove_file(&log).ok();
        f();
        for _ in 0..300 { if let Ok(s) = std::fs::read_to_string(&log) && s.ends_with('\n') { return s.lines().map(str::to_owned).collect(); } std::thread::sleep(Duration::from_millis(10)); }
        vec![]
    }
    /// What each program got, and what the user is asked about.
    fn open(&self, files: &[PathBuf]) -> (Vec<String>, Vec<(String, &'static str)>) {
        let (log, ask) = (self.0.join("got"), std::sync::Mutex::new(vec![]));
        std::fs::remove_file(&log).ok();
        open(given(files), &[], &Focus::default(), Busy::new(), |r| { let (p, m) = r.unwrap(); ask.lock().unwrap().push((p.file_name().unwrap().to_string_lossy().into_owned(), m)); });
        assert!(!Busy::any());
        // Whichever was found out first.
        let mut ask = ask.into_inner().unwrap();
        ask.sort();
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

/// Endings that stand for several types, wrong ones, none, and nothing inside, among programs of which one is started over D-Bus.
fn the_system_decides(dir: &Path) {
    let d = Desk::new(dir, "same");
    d.program_with("org.x.Text", "text/plain;", "DBusActivatable=true");
    for (n, t) in [("film", "video/mp2t;video/ogg;video/x-theora+ogg;audio/ogg;audio/x-vorbis+ogg;application/ogg;"), ("office", "application/vnd.ms-publisher;application/vnd.ms-powerpoint;application/x-ole-storage;"), ("picture", "image/png;"), ("songs", "audio/x-mpegurl;application/vnd.apple.mpegurl;"), ("model", "model/obj;application/x-tgif;"), ("linguist", "text/vnd.trolltech.linguist;"), ("rest", "application/octet-stream;application/x-zerosize;")] { d.program(n, t); }
    let packets = { let mut v = vec![0xffu8; 188 * 8]; for p in v.chunks_mut(188) { p[0] = 0x47; } v };
    let ole = { let mut v = vec![0u8; 2048]; v[..8].copy_from_slice(b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1"); v };
    let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
    let vorbis = b"OggS\0\x02\0\0\0\0\0\0\0\0\x01\x02\x03\x04\0\0\0\0\x05\x06\x07\x08\x01\x1e\x01vorbis".to_vec();
    let theora = b"OggS\0\x02\0\0\0\0\0\0\0\0\x01\x02\x03\x04\0\0\0\0\x05\x06\x07\x08\x01\x2a\x80theora".to_vec();
    let files = [
        ("film.ts", packets.clone()), ("words.ts", b"<?xml version=\"1.0\"?>\n<!DOCTYPE TS>\n<TS version=\"2.1\"></TS>\n".to_vec()), ("code.ts", b"let a: number = 1;\n".to_vec()),
        ("song.ogg", vorbis), ("film.ogg", theora), ("slides.pot", ole.clone()), ("words.pot", b"msgid \"\"\nmsgstr \"\"\n".to_vec()), ("key.pub", b"ssh-ed25519 AAAA me\n".to_vec()), ("page.pub", ole),
        ("cube.obj", b"v 0 0 0\nv 1 0 0\nf 1 2 3\n".to_vec()), ("list.m3u8", b"#EXTM3U\na.mp3\n".to_vec()), ("stream.m3u8", b"#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:9\n".to_vec()),
        ("bare", b"just text\n".to_vec()), ("barefilm", packets.clone()), ("barebytes", vec![0, 1, 2, 3, 255]), ("picture.txt", png.clone()), ("film.txt", packets), ("text.png", b"just text\n".to_vec()), ("empty.txt", vec![]), ("empty", vec![]), ("empty.ts", vec![]), ("odd.nosuchending", png),
    ].map(|(n, b)| { let p = d.0.join("files").join(n); std::fs::write(&p, b).unwrap(); p });
    let (apps, mut by) = (installed(), std::collections::BTreeSet::new());
    assert!(apps.iter().any(|a| a.bus_name().as_deref() == Some("org.x.Text")));
    for f in files {
        let gio = d.got(|| { std::process::Command::new("gio").arg("open").arg(&f).status().unwrap(); });
        assert_eq!((d.takes(&apps, &f), d.takes(&[], &f)), (gio.clone(), gio.clone()), "{f:?}");
        by.extend(gio.iter().map(|g| g.split(' ').next().unwrap().to_owned()));
    }
    assert!(by.len() > 4 && by.contains("org.x.Text") && by.contains("film"), "{by:?}");
}

#[test]
fn no_file_comes_back() {
    let dir = tempfile::tempdir().unwrap();
    // SAFETY: there's no other thread. No bus, so that what's started over it runs its command.
    unsafe { std::env::set_var("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent"); }
    the_system_decides(dir.path());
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
    assert_eq!(ask, [("a.docx", "a.docx"), ("a.odt", "a.odt"), ("b.zip", "b.zip"), ("c.docx", "c.docx"), ("seven", "a.7z")].map(|(n, like)| (n.to_owned(), of_name(like))));
    // Then there's something for both.
    d.program("ark", "application/x-7z-compressed;");
    d.program("office", &format!("{};{};", of_name("a.docx"), of_name("a.odt")));
    assert_eq!(d.open(&[seven, link, d.file("a.odt"), d.file("b.zip")]), (vec!["ark seven".into(), "office a.docx".into(), "office a.odt".into()], vec![("b.zip".into(), of_name("b.zip"))]));

    // Not even bowu has them.
    std::fs::remove_file(d.0.join("data/applications/bowu.desktop")).unwrap();
    assert!(std::process::Command::new("update-desktop-database").arg(d.0.join("data/applications")).status().unwrap().success());
    assert_eq!(d.open(&[d.file("b.zip")]), (vec![], vec![("b.zip".into(), of_name("b.zip"))]));
    // One that's gone is told about.
    let said = std::sync::Mutex::new(vec![]);
    open(given(&[d.0.join("files/gone")]), &[], &Focus::default(), Busy::new(), |r| said.lock().unwrap().push(r));
    assert!(matches!(&said.into_inner().unwrap()[..], [Err(e)] if !e.is_empty()));
}

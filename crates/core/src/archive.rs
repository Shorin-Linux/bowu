//! Packing and unpacking. 7-Zip does most formats; libarchive's bsdtar does tar files, in one step
//! and with their permissions, and stands in for 7-Zip where that's missing.

use std::ffi::OsString;
use std::fs;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::Ordering::Relaxed;

use crate::ops::{self, Progress};
use crate::process::{self, TempDir};

const TARS: [&str; 12] = ["application/x-tar", "application/x-compressed-tar", "application/x-xz-compressed-tar", "application/x-bzip-compressed-tar", "application/x-bzip1-compressed-tar", "application/x-bzip2-compressed-tar", "application/x-zstd-compressed-tar", "application/x-lzma-compressed-tar", "application/x-lzip-compressed-tar", "application/x-lz4-compressed-tar", "application/x-cpio", "application/x-cpio-compressed"];
/// One compressed file, without a name list of its own.
const SINGLE: [&str; 7] = ["application/gzip", "application/x-xz", "application/zstd", "application/x-bzip", "application/x-bzip1", "application/x-bzip2", "application/x-lzma"];
const PACKS: [&str; 8] = ["application/zip", "application/x-7z-compressed", "application/vnd.rar", "application/x-rar", "application/x-lha", "application/x-arj", "application/vnd.ms-cab-compressed", "application/x-zip-compressed"];
/// Can be unpacked, but is usually opened as what it is.
const ALSO: [&str; 6] = ["application/vnd.efi.iso", "application/x-iso9660-image", "application/x-cd-image", "application/java-archive", "application/vnd.comicbook+zip", "application/vnd.comicbook-rar"];

fn seven() -> Option<PathBuf> { ["7z", "7zz", "7za"].iter().find_map(|n| crate::find_program(n)) }
fn bsdtar() -> Option<PathBuf> { crate::find_program("bsdtar") }

/// Whether a double click unpacks this type.
pub fn is_archive(mime: &str) -> bool { (TARS.contains(&mime) || SINGLE.contains(&mime) || PACKS.contains(&mime)) && available() }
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

pub enum Failed { /** Wants a password; true when the one given was wrong. */ Password(bool), Other(String) }

/// The lines of the tool's output that say what went wrong.
fn reason(out: &str) -> String {
    let v: Vec<&str> = out.lines().map(str::trim).filter(|l| l.starts_with("ERROR") || l.starts_with("bsdtar:") || l.contains("Cannot") || l.contains("Can't") || l.contains("rror :")).take(4).collect();
    if v.is_empty() { out.lines().map(str::trim).rfind(|l| !l.is_empty()).unwrap_or("没有说明原因").into() } else { v.join("\n") }
}

/// Unpacks next to the archive: into a folder named after it, or with `here` straight into its
/// folder. Never writes over anything. Returns what it made, which can be something even on failure.
pub fn extract(a: &Path, here: bool, password: Option<&str>, p: &Progress) -> (Vec<PathBuf>, Option<Failed>) {
    let other = |e: String| (vec![], Some(Failed::Other(e)));
    let (Some(dir), Some(name)) = (a.parent(), a.file_name()) else { return other("不能解压这个位置".into()) };
    let name = name.to_string_lossy().into_owned();
    let mime = crate::mime::of_name(&name);
    let single = SINGLE.contains(&mime);
    let tmp = match TempDir::new(dir) { Ok(t) => t, Err(e) => return other(format!("不能写入“{}”：{e}", dir.display())) };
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
        _ => return other("需要安装 7zip".into()),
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
    let mut failed = (!ok).then(|| Failed::Other(format!("有些内容没能解压：\n{}", reason(&out))));
    let folder = stem(&name);
    let moves: Vec<(PathBuf, String)> = match &inside[..] {
        _ if here || single => inside.iter().map(|f| (f.clone(), f.file_name().unwrap_or_default().to_string_lossy().into_owned())).collect(),
        // README.zip holding just README/ shouldn't make README/README.
        [one] if one.is_dir() && !one.is_symlink() && one.file_name().is_some_and(|n| n == folder) => vec![(one.clone(), folder.into())],
        _ => vec![(tmp.path().to_owned(), folder.into())],
    };
    let mut made = vec![];
    for (from, name) in moves {
        match ops::place(&from, dir, &name) { Ok(to) => made.push(to), Err(e) => failed = Some(Failed::Other(format!("{name}：{e}"))) }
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
fn convert(b: &[u8], from: &std::ffi::CStr) -> Option<String> {
    let mut out = vec![0u8; b.len() * 4 + 16];
    // SAFETY: both buffers outlive the call, which is told how long they are.
    unsafe {
        let c = libc::iconv_open(c"UTF-8".as_ptr(), from.as_ptr());
        if c as isize == -1 { return None; }
        let (mut i, mut n, mut o, mut left) = (b.as_ptr() as *mut libc::c_char, b.len(), out.as_mut_ptr().cast::<libc::c_char>(), out.len());
        let r = libc::iconv(c, &mut i, &mut n, &mut o, &mut left);
        libc::iconv_close(c);
        if r == usize::MAX || n > 0 { return None; }
        let used = out.len() - left;
        out.truncate(used);
    }
    String::from_utf8(out).ok()
}

/// Ending, what it's good for, and whether it takes a password.
pub const FORMATS: [(&str, &str, bool); 5] = [("zip", "所有系统都能打开", true), ("7z", "通常体积更小", true), ("tar.zst", "速度快，适合 Linux", false), ("tar.gz", "Linux 通用", false), ("tar.xz", "体积小，但比较慢", false)];

/// Formats this machine can make.
pub fn formats() -> Vec<usize> { (0..FORMATS.len()).filter(|&i| if FORMATS[i].2 { seven().is_some() } else { bsdtar().is_some() }).collect() }

pub fn create(files: &[PathBuf], dir: &Path, name: &str, format: usize, password: &str, p: &Progress) -> Result<Option<PathBuf>, String> {
    let ending = FORMATS[format].0;
    let sum = files.iter().map(|f| ops::total_size(f, &p.cancel).0).sum::<u64>().max(1);
    p.total.store(sum, Relaxed);
    let tmp = TempDir::new(dir).map_err(|e| format!("不能写入“{}”：{e}", dir.display()))?;
    let out = tmp.path().join(format!("out.{ending}"));
    // 7-Zip refuses these for zip with a meaningless message, and other programs read them differently.
    if ending == "zip" && !password.bytes().all(|b| (0x20..0x7f).contains(&b)) { return Err("ZIP 的密码只能用英文字母、数字和符号。想用中文密码可以选 7z。".into()); }
    let mut c;
    let mut input = String::new();
    if FORMATS[format].2 {
        c = Command::new(seven().ok_or("需要安装 7zip")?);
        c.args(["a", "-y", "-spd", "-snl", "-bsp0", "-sccUTF-8", if ending == "zip" { "-tzip" } else { "-t7z" }]);
        if !password.is_empty() {
            c.args(["-p", if ending == "zip" { "-mem=AES256" } else { "-mhe=on" }]);
            input = format!("{password}\n{password}\n");
        }
        c.arg("--").arg(&out).args(files);
    } else {
        c = Command::new(bsdtar().ok_or("需要安装 libarchive")?);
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
}

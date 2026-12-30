//! The trash, as freedesktop.org describes it: `files/x` is the thing, `info/x.trashinfo` says where it was.
//! The note is written first and nothing is ever replaced, so a failure leaves the file where it was.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::ffi::OsString;

use qingqi_core::lang::tr;
use crate::ops::{self, Progress};

#[derive(Clone, Debug, PartialEq)]
pub struct TrashItem { pub info: PathBuf, pub name: OsString, original: PathBuf, /** Local time, written so that it sorts. */ deleted: String }
impl TrashItem {
    pub fn original_path(&self) -> PathBuf { self.original.clone() }
    pub fn file(&self) -> Option<PathBuf> { Some(self.info.parent()?.parent()?.join("files").join(self.info.file_stem()?)) }
}

fn home() -> PathBuf {
    // Beside the test program.
    if cfg!(test) { return std::env::current_exe().unwrap().with_file_name("bowu-core-tests").join("Trash"); }
    crate::data_dir().join("Trash")
}

/// Where things are mounted, deepest first.
fn mounts() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = fs::read("/proc/self/mounts").unwrap_or_default().split(|b| *b == b'\n').filter_map(|l| {
        let (mut f, mut out) = (l.split(|b| *b == b' ').nth(1)?, vec![]);
        while let Some((&b, rest)) = f.split_first() {
            // Spaces and the like are written as \040.
            if b == b'\\' && rest.len() >= 3 && let Some(n) = std::str::from_utf8(&rest[..3]).ok().and_then(|s| u8::from_str_radix(s, 8).ok()) { out.push(n); f = &rest[3..]; } else { out.push(b); f = rest; }
        }
        Some(OsString::from_vec(out).into())
    }).collect();
    v.sort_by_key(|p| std::cmp::Reverse(p.as_os_str().len()));
    v.dedup();
    v
}

/// The trash folders a mounted disk has for this user.
fn on_disk(top: &Path) -> Vec<PathBuf> {
    let uid = rustix::process::getuid().as_raw();
    let mine = |p: &PathBuf| p.symlink_metadata().is_ok_and(|m| m.is_dir() && m.uid() == uid);
    let shared = top.join(".Trash");
    // One for everybody has to be a real folder where nobody can remove what others put there.
    let ok = shared.symlink_metadata().is_ok_and(|m| m.is_dir() && m.mode() & 0o1000 != 0);
    [ok.then(|| shared.join(uid.to_string())), Some(top.join(format!(".Trash-{uid}")))].into_iter().flatten().filter(mine).collect()
}

/// Moves a file to the trash. A disk's own is used where there can be one, otherwise the user's.
pub fn delete(p: &Path, job: &Progress) -> io::Result<TrashItem> { delete_with(p, &home(), &mounts(), job) }

fn delete_with(p: &Path, home: &Path, mounts: &[PathBuf], job: &Progress) -> io::Result<TrashItem> {
    let name = p.file_name().ok_or_else(|| io::Error::other(tr("This location can't be changed", "不能操作这个位置")))?;
    // Only the folder: a link itself goes to the trash, not what it points to.
    let p = p.parent().unwrap_or(Path::new("/")).canonicalize()?.join(name);
    p.symlink_metadata()?;
    fs::create_dir_all(home.parent().unwrap_or(home))?;
    let home = home.parent().unwrap_or(home).canonicalize()?.join(home.file_name().unwrap_or_default());
    if home.starts_with(&p) || p.starts_with(&home) { return Err(io::Error::other(tr("This location can't be moved to Trash", "这个位置不能移到回收站"))); }
    let top = |p: &Path| mounts.iter().find(|m| p.starts_with(m)).cloned();
    let t = top(&p);
    if t.as_deref() == Some(&p) { return Err(io::Error::other(tr("A mount point can't be moved to Trash", "磁盘的挂载位置不能移到回收站"))); }
    if let Some(t) = t.filter(|t| Some(t) != top(&home).as_ref()) {
        let own = on_disk(&t).into_iter().next().map(Ok).unwrap_or_else(|| {
            let d = t.join(format!(".Trash-{}", rustix::process::getuid().as_raw()));
            fs::DirBuilder::new().mode(0o700).create(&d).map(|()| d)
        });
        match own {
            Ok(d) => return put(&p, &d, p.strip_prefix(&t).unwrap_or(&p), job),
            // No trash can be made there, so it's copied over.
            Err(e) if matches!(e.kind(), io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem | io::ErrorKind::AlreadyExists) => {}
            Err(e) => return Err(e),
        }
    }
    put(&p, &home, &p, job)
}

fn put(p: &Path, trash: &Path, original: &Path, job: &Progress) -> io::Result<TrashItem> {
    let (files, infos) = (trash.join("files"), trash.join("info"));
    for d in [&files, &infos] { fs::DirBuilder::new().recursive(true).mode(0o700).create(d)?; }
    let name = p.file_name().unwrap_or_default().as_bytes();
    let deleted = crate::local(std::time::SystemTime::now(), "T", true);
    let note = format!("[Trash Info]\nPath={}\nDeletionDate={deleted}\n", crate::escape(original.as_os_str().as_bytes()));
    // The note's name is longer than the file's, which may already be as long as it gets.
    let short = &name[..name.len().min(230)];
    let short = std::str::from_utf8(name).map_or(short, |s| { let mut n = short.len(); while !s.is_char_boundary(n) { n -= 1; } &name[..n] });
    for n in 1..10_000 {
        let mut as_ = short.to_vec();
        if n > 1 { as_.extend(format!(".{n}").bytes()); }
        let to = files.join(OsString::from_vec(as_.clone()));
        as_.extend(b".trashinfo");
        let info = infos.join(OsString::from_vec(as_));
        let mut f = match OpenOptions::new().write(true).create_new(true).mode(0o600).open(&info) { Ok(f) => f, Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue, Err(e) => return Err(e) };
        match f.write_all(note.as_bytes()).and_then(|()| ops::move_new(p, &to, job)) {
            Ok(()) => return Ok(TrashItem { info, name: p.file_name().unwrap_or_default().into(), original: p.to_owned(), deleted }),
            Err(e) => {
                // If it did get there, only the original couldn't be removed: keep the note.
                if to.symlink_metadata().is_err() || e.kind() == io::ErrorKind::AlreadyExists { fs::remove_file(&info).ok(); }
                if e.kind() != io::ErrorKind::AlreadyExists { return Err(e); }
            }
        }
    }
    Err(io::Error::other(tr("Too many files with the same name in Trash", "回收站里重名的文件太多")))
}

/// Everything in every trash, newest first.
pub fn list() -> Vec<TrashItem> {
    let mut v = read(&home(), &crate::data_dir());
    for m in mounts() { for t in on_disk(&m) { v.extend(read(&t, &m)); } }
    v.sort_by(|a, b| b.deleted.cmp(&a.deleted));
    v
}

fn read(trash: &Path, base: &Path) -> Vec<TrashItem> {
    fs::read_dir(trash.join("info")).into_iter().flatten().flatten().filter_map(|e| {
        let info = e.path();
        if info.extension()? != "trashinfo" || !e.file_type().ok()?.is_file() { return None; }
        let s = fs::read_to_string(&info).ok()?;
        let mut l = s.lines();
        if l.next()?.trim() != "[Trash Info]" { return None; }
        let get = |k: &str| s.lines().find_map(|l| l.strip_prefix(k)?.trim_start().strip_prefix('=')).map(str::trim);
        let p = PathBuf::from(OsString::from_vec(percent_encoding::percent_decode_str(get("Path")?).collect()));
        // A note mustn't lead out of its own disk.
        if p.as_os_str().as_bytes().contains(&0) || p.components().any(|c| c == Component::ParentDir) { return None; }
        let original = if p.is_absolute() { p } else { base.join(p) };
        Some(TrashItem { name: original.file_name()?.into(), info, original, deleted: get("DeletionDate").unwrap_or_default().into() })
    }).collect()
}

/// Puts one back where it was, never over something else.
pub fn restore(i: &TrashItem, job: &Progress) -> io::Result<()> {
    let from = i.file().ok_or(io::ErrorKind::NotFound)?;
    from.symlink_metadata()?;
    if let Some(d) = i.original.parent() { fs::create_dir_all(d)?; }
    ops::move_new(&from, &i.original, job).map_err(|e| if e.kind() == io::ErrorKind::AlreadyExists { io::Error::new(e.kind(), trf!("A file with this name already exists at the original location: {}", "原位置已有同名文件：{}", i.original.display())) } else { e })?;
    fs::remove_file(&i.info)
}

/// Deletes one for good.
pub fn purge(i: &TrashItem) -> io::Result<()> {
    let f = i.file().ok_or(io::ErrorKind::NotFound)?;
    let r = f.symlink_metadata().and_then(|m| if m.is_dir() { fs::remove_dir_all(&f) } else { fs::remove_file(&f) });
    if let Err(e) = r && e.kind() != io::ErrorKind::NotFound { return Err(e); }
    fs::remove_file(&i.info)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn bin(p: &Path, trash: &Path) -> TrashItem { delete_with(p, trash, &[], &Progress::default()).unwrap() }

    #[test]
    fn goes_and_comes_back() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().canonicalize().unwrap();
        let (trash, long) = (d.join("data/Trash"), "长".repeat(80) + ".txt");
        for n in ["a b%.txt", &long] {
            for text in ["one", "two"] { fs::write(d.join(n), text).unwrap(); delete_with(&d.join(n), &trash, &[], &Progress::default()).unwrap(); }
            assert!(!d.join(n).exists());
        }
        fs::create_dir(d.join("dir")).unwrap();
        fs::write(d.join("dir/in"), "in").unwrap();
        std::os::unix::fs::symlink("dir", d.join("link")).unwrap();
        delete_with(&d.join("link"), &trash, &[], &Progress::default()).unwrap();
        delete_with(&d.join("dir"), &trash, &[], &Progress::default()).unwrap();
        let all = read(&trash, &d);
        assert_eq!(all.len(), 6);
        let two = all.iter().find(|i| i.info.ends_with("a b%.txt.2.trashinfo")).unwrap();
        assert_eq!((two.original_path(), two.deleted.len()), (d.join("a b%.txt"), 19));
        restore(two, &Progress::default()).unwrap();
        assert_eq!(fs::read_to_string(d.join("a b%.txt")).unwrap(), "two");
        // The other one stays: its place is taken.
        let one = all.iter().find(|i| i.info.ends_with("a b%.txt.trashinfo")).unwrap();
        assert_eq!(restore(one, &Progress::default()).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(one.file().unwrap()).unwrap(), "one");
        purge(one).unwrap();
        for n in ["dir", "link", &long] { restore(all.iter().find(|i| i.name == n).unwrap(), &Progress::default()).unwrap(); }
        assert_eq!((fs::read_to_string(d.join("dir/in")).unwrap(), fs::read_link(d.join("link")).unwrap()), ("in".into(), "dir".into()));
        assert_eq!(read(&trash, &d).len(), 1);
    }

    #[test]
    fn copies_over_where_a_disk_has_no_trash() {
        let (Ok(a), Ok(b)) = (tempfile::tempdir_in("/dev/shm"), tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))) else { return };
        let f = a.path().join("d");
        fs::create_dir(&f).unwrap();
        fs::write(f.join("x"), "data").unwrap();
        // Not a mount, but as unwilling as a read-only one: the name is taken by a file.
        fs::write(a.path().join(format!(".Trash-{}", rustix::process::getuid().as_raw())), "").unwrap();
        delete_with(&f, &b.path().join("Trash"), &[a.path().canonicalize().unwrap()], &Progress::default()).unwrap();
        assert!(!f.exists());
        assert_eq!(fs::read_to_string(b.path().join("Trash/files/d/x")).unwrap(), "data");
        fs::write(&f, "y").unwrap();
        fs::remove_file(a.path().join(format!(".Trash-{}", rustix::process::getuid().as_raw()))).unwrap();
        delete_with(&f, &b.path().join("Trash"), &[a.path().canonicalize().unwrap()], &Progress::default()).unwrap();
        let own = read(&on_disk(&a.path().canonicalize().unwrap())[0], a.path());
        assert_eq!(own[0].original_path(), f);
    }

    #[test]
    fn refuses_what_would_break() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().canonicalize().unwrap();
        let trash = d.join("data/Trash");
        fs::create_dir_all(&trash).unwrap();
        for p in [d.join("data"), trash.clone(), d.join("nothing")] { assert!(delete_with(&p, &trash, &[], &Progress::default()).is_err()); }
        assert!(delete_with(&d.join("data"), &d.join("else/Trash"), &[d.join("data")], &Progress::default()).is_err());
        assert!(trash.is_dir());
    }
}

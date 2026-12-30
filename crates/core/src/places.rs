//! The sidebar: user folders, GTK bookmarks and drives.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::drives::{self, Drive};

#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Dir(PathBuf),
    Trash,
    Recent,
    /// smb://, sftp:// and so on, mounted through gvfs when opened.
    Remote(String),
    /// A drive that isn't mounted: its device.
    Device(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub label: String,
    pub icon: &'static str,
    pub target: Target,
    /// The device to unmount.
    pub eject: Option<String>,
    /// The drive it's on, if that can be taken out.
    pub drive: Option<Drive>,
}

impl Place {
    /// What the sidebar settings call it. Stays the same when a drive is mounted.
    pub fn key(&self) -> String {
        match (&self.eject, &self.target) {
            // /dev/sdb1 is another stick tomorrow.
            (Some(d), _) | (_, Target::Device(d)) if d.starts_with("/dev/") => format!("drive:{}", self.label),
            (Some(d), _) => d.clone(),
            (_, Target::Dir(p)) => crate::to_uri(p),
            (_, Target::Trash) => "trash:///".into(),
            (_, Target::Recent) => "recent:///".into(),
            (_, Target::Remote(u)) => crate::remote::address(u).uri,
            (_, Target::Device(u)) => u.clone(),
        }
    }
}

fn place(label: impl Into<String>, icon: &'static str, target: Target) -> Place {
    Place { label: label.into(), icon, target, eject: None, drive: None }
}

/// What the user's language calls one of their folders, if that still has the name it came with.
fn called(name: &str) -> Option<String> {
    static WORDS: OnceLock<Vec<(String, String)>> = OnceLock::new();
    if !["Desktop", "Documents", "Downloads", "Music", "Pictures", "Public", "Templates", "Videos"].contains(&name) { return None; }
    let words = WORDS.get_or_init(|| {
        let var = |v: &str| std::env::var(v).ok().filter(|s| !s.is_empty());
        languages(["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|v| var(v)).as_deref(), var("LANGUAGE").as_deref()).iter()
            .find_map(|l| crate::data_dirs().iter().find_map(|d| std::fs::read(d.join("locale").join(l).join("LC_MESSAGES/xdg-user-dirs.mo")).ok())).map(|b| catalogue(&b)).unwrap_or_default()
    });
    words.iter().find(|w| w.0 == name).map(|w| w.1.clone()).filter(|s| !s.is_empty())
}

/// The languages to look for, up to English, which needs no translation.
fn languages(locale: Option<&str>, wished: Option<&str>) -> Vec<String> {
    let bare = |s: &str| s.split(['.', '@']).next().unwrap_or("").to_owned();
    let own = bare(locale.unwrap_or("C"));
    if own == "C" || own == "POSIX" { return vec![]; }
    wished.map_or_else(|| vec![own], |w| w.split(':').map(bare).collect()).into_iter().filter(|l| !l.is_empty() && !l.contains('/'))
        .take_while(|l| l != "en" && !l.starts_with("en_")).flat_map(|l| match l.split_once('_') { Some((s, _)) => vec![l.clone(), s.to_owned()], None => vec![l] }).collect()
}

/// What a gettext file translates, in plain UTF-8. Nothing if it's damaged.
fn catalogue(b: &[u8]) -> Vec<(String, String)> {
    let little = match b.get(..4) { Some([0xde, 0x12, 0x04, 0x95]) => true, Some([0x95, 0x04, 0x12, 0xde]) => false, _ => return vec![] };
    let n = |at: usize| b.get(at..at.checked_add(4)?).map(|v| { let v = v.try_into().unwrap(); (if little { u32::from_le_bytes(v) } else { u32::from_be_bytes(v) }) as usize });
    let word = |table: usize, i: usize| { let at = table.checked_add(i * 8)?; let from = n(at + 4)?; std::str::from_utf8(b.get(from..from.checked_add(n(at)?)?)?).ok().map(str::to_owned) };
    let (Some(count), Some(from), Some(to)) = (n(8), n(12), n(16)) else { return vec![] };
    (0..count.min(b.len() / 16)).filter_map(|i| Some((word(from, i)?, word(to, i)?))).collect()
}

/// Name in user-dirs.dirs, full-size icon, sidebar icon.
const USER_DIRS: [(&str, &str, &str); 8] = [
    ("DESKTOP", "user-desktop", "user-desktop-symbolic"),
    ("DOCUMENTS", "folder-documents", "folder-documents-symbolic"),
    ("DOWNLOAD", "folder-download", "folder-download-symbolic"),
    ("MUSIC", "folder-music", "folder-music-symbolic"),
    ("PICTURES", "folder-pictures", "folder-pictures-symbolic"),
    ("PUBLICSHARE", "folder-publicshare", "folder-publicshare-symbolic"),
    ("TEMPLATES", "folder-templates", "folder-templates-symbolic"),
    ("VIDEOS", "folder-videos", "folder-videos-symbolic"),
];

/// Folders with their own icons: the path, its icon and its sidebar icon.
pub fn special_dirs() -> Vec<(PathBuf, &'static str, &'static str)> {
    let home = crate::home();
    let s = std::fs::read_to_string(crate::config_dir().join("user-dirs.dirs")).unwrap_or_default();
    let mut v = vec![(home.clone(), "user-home", "user-home-symbolic")];
    for l in s.lines() {
        let Some((k, p)) = l.trim().strip_prefix("XDG_").and_then(|l| l.split_once("_DIR=")) else { continue };
        let p = p.trim_matches('"');
        let p = p.strip_prefix("$HOME").map_or_else(|| PathBuf::from(p), |r| home.join(r.trim_start_matches('/')));
        // "$HOME/" means the folder is turned off.
        if p != home && let Some(&(_, icon, small)) = USER_DIRS.iter().find(|d| d.0 == k) { v.push((p, icon, small)); }
    }
    v
}

pub fn bookmarks_file() -> PathBuf { crate::config_dir().join("gtk-3.0/bookmarks") }

/// How the user mixed the bookmarks with the rest, once they have. Bookmarks among themselves are in the order of their own file.
fn order_file() -> PathBuf { crate::config_dir().join("bowu/places") }

pub fn places(special: &[(PathBuf, &'static str, &'static str)]) -> Vec<Place> {
    let v = plain(special, &std::fs::read_to_string(bookmarks_file()).unwrap_or_default());
    arrange(v, &std::fs::read_to_string(order_file()).unwrap_or_default()).into_iter().map(|p| p.0).collect()
}

/// A place, and for a bookmark the line it's on.
type Lined = (Place, Option<usize>);

/// Without an order of the user's.
fn plain(special: &[(PathBuf, &'static str, &'static str)], bookmarks: &str) -> Vec<Lined> {
    let home = crate::home();
    let mut v = vec![place("计算机", "computer-symbolic", Target::Remote("computer:///".into())), place(home.file_name().unwrap_or_default().to_string_lossy(), "user-home-symbolic", Target::Dir(home.clone()))];
    if let Some((p, _, icon)) = special.iter().find(|d| d.1 == "user-desktop").filter(|d| d.0.is_dir()) {
        let name = p.file_name().unwrap_or_default().to_string_lossy();
        v.push(place(called(&name).unwrap_or_else(|| name.into_owned()), icon, Target::Dir(p.clone())));
    }
    v.push(place("最近访问", "document-open-recent-symbolic", Target::Recent));
    v.push(place("回收站", "user-trash-symbolic", Target::Trash));
    let mut v: Vec<Lined> = v.into_iter().map(|p| (p, None)).collect();
    for (n, l) in bookmarks.lines().enumerate() {
        let (uri, label) = l.split_once(' ').map_or((l, None), |(u, n)| (u, Some(n)));
        if uri.is_empty() { continue; }
        v.push((match crate::from_uri(uri) {
            Some(p) => {
                let name = p.file_name().unwrap_or(p.as_os_str()).to_string_lossy();
                let known = special.iter().find(|d| d.0 == p);
                // Some write the folder's name as its label, which is no name the user gave it.
                let label = match label { Some(l) if l != name => l.to_owned(), _ => known.and_then(|_| called(&name)).unwrap_or_else(|| name.into_owned()) };
                let icon = known.map_or("folder-symbolic", |d| d.2);
                place(label, icon, Target::Dir(p))
            }
            None => place(label.map_or_else(|| crate::remote::address(uri).uri, str::to_owned), "folder-remote-symbolic", Target::Remote(uri.into())),
        }, Some(n)));
    }
    v
}

/// What the order calls it. A folder can be a bookmark besides being there anyway.
fn name(p: &Lined) -> String { format!("{}{}", if p.1.is_none() { "*" } else { "" }, p.0.key()) }

/// Puts them in the saved order. What it doesn't know goes after what it would be after without one.
fn arrange(v: Vec<Lined>, saved: &str) -> Vec<Lined> {
    if saved.trim().is_empty() { return v; }
    let mut slots: Vec<(&str, bool)> = saved.lines().map(|l| (l, false)).collect();
    // Bookmarks keep the order of their file, which others may have changed, and share the places they had.
    let (mut own, mut known, mut new) = (vec![], std::collections::VecDeque::new(), vec![]);
    for p in v.iter().cloned() {
        let n = name(&p);
        let slot = slots.iter_mut().find(|s| s.0 == n && !s.1).map(|s| s.1 = true);
        if slot.is_none() { new.push(p); } else if p.1.is_none() { own.push((n, p)); } else { known.push_back(p); }
    }
    let mut out: Vec<Lined> = slots.into_iter().filter(|s| s.1).filter_map(|(s, _)| if s.starts_with('*') { own.iter().find(|o| o.0 == s).map(|o| o.1.clone()) } else { known.pop_front() }).collect();
    for p in new {
        let at = v.iter().position(|q| *q == p).unwrap_or(0);
        let like = |q: &&Lined| q.1.is_some() == p.1.is_some();
        let before = v[..at].iter().rev().filter(like).find_map(|q| out.iter().position(|o| o == q)).map(|i| i + 1);
        let after = || v[at + 1..].iter().filter(like).find_map(|q| out.iter().position(|o| o == q));
        let i = before.or_else(after).unwrap_or(out.len());
        out.insert(i, p);
    }
    out
}

/// Tells places apart: what `key` says, and which one with that it is.
pub type Id = (String, usize);
pub fn ids<'a>(v: impl IntoIterator<Item = &'a Place>) -> Vec<Id> {
    let mut out: Vec<Id> = vec![];
    for p in v { let k = p.key(); let n = out.iter().filter(|i| i.0 == k).count(); out.push((k, n)); }
    out
}

/// Moves a place to right behind another, or else to right before one. Does nothing if they've gone.
pub fn move_place(special: &[(PathBuf, &'static str, &'static str)], what: &Id, behind: Option<&Id>, before: Option<&Id>) -> std::io::Result<()> {
    // Another program may have changed them since they were shown.
    let text = std::fs::read_to_string(bookmarks_file()).unwrap_or_default();
    let v = arrange(plain(special, &text), &std::fs::read_to_string(order_file()).unwrap_or_default());
    let Some((new, order)) = moved(v, &text, what, behind, before) else { return Ok(()) };
    if let Some(s) = new { write_bookmarks(&s)?; }
    let f = order_file();
    if order.is_empty() { return match std::fs::remove_file(f) { Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e), _ => Ok(()) }; }
    std::fs::create_dir_all(f.parent().unwrap())?;
    replace(&f, &order)
}

/// The bookmarks if they change, and the order to save. That's empty when it's the one there is without.
fn moved(mut v: Vec<Lined>, bookmarks: &str, what: &Id, behind: Option<&Id>, before: Option<&Id>) -> Option<(Option<String>, String)> {
    let all = ids(v.iter().map(|p| &p.0));
    let at = |i: &Id| all.iter().position(|a| a == i);
    let from = at(what)?;
    let to = behind.and_then(at).map(|i| i + 1).or_else(|| before.and_then(at))?;
    let p = v.remove(from);
    let to = if to > from { to - 1 } else { to };
    let line = p.1;
    v.insert(to, p);
    let new = line.and_then(|n| {
        let (up, down) = (v[..to].iter().rev().find_map(|p| p.1), v[to + 1..].iter().find_map(|p| p.1));
        // Only this line moves. Whatever else is in there stays as it is.
        if up.is_none_or(|u| u < n) && down.is_none_or(|d| d > n) { return None; }
        let mut lines: Vec<&str> = bookmarks.lines().collect();
        let l = lines.remove(n);
        let i = up.map(|u| u + 1).or(down)?;
        lines.insert(if i > n { i - 1 } else { i }, l);
        Some(lines.into_iter().flat_map(|l| [l, "\n"]).collect())
    });
    let own: Vec<String> = v.iter().take_while(|p| p.1.is_none()).map(name).collect();
    let usual = v[own.len()..].iter().all(|p| p.1.is_some()) && own.iter().map(|n| rank(n)).is_sorted();
    Some((new, if usual { String::new() } else { v.iter().flat_map(|p| [name(p), "\n".into()]).collect() }))
}
/// Where the ones that aren't bookmarks are without an order.
fn rank(name: &str) -> usize { match name { "*computer:///" => 0, "*recent:///" => 3, "*trash:///" => 4, n if *n == format!("*{}", crate::to_uri(&crate::home())) => 1, _ => 2 } }

/// Writes a file so that it's never seen half done, unless only the file itself may be written. If that fails, what's there stays as it is.
pub(crate) fn replace(f: &Path, s: &str) -> std::io::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    // A link stays one.
    let f = f.canonicalize().unwrap_or_else(|_| f.to_owned());
    let mode = match std::fs::OpenOptions::new().write(true).open(&f) { Ok(o) => Some(o.metadata()?.permissions()), Err(e) if e.kind() == std::io::ErrorKind::NotFound => None, Err(e) => return Err(e) };
    let part = f.with_file_name(format!(".{}.{}", f.file_name().unwrap_or_default().to_string_lossy(), std::process::id()));
    let write = || { let mut o = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(mode.as_ref().map_or(0o666, |m| m.mode() & 0o777)).open(&part)?; o.write_all(s.as_bytes())?; if let Some(m) = mode { o.set_permissions(m)?; } o.sync_all() };
    let r = write().and_then(|()| std::fs::rename(&part, &f));
    let Err(e) = r else { return Ok(()) };
    std::fs::remove_file(&part).ok();
    use std::io::ErrorKind as K;
    // A folder that takes no new files, or a file that's a mount of its own.
    if matches!(e.kind(), K::PermissionDenied | K::ReadOnlyFilesystem | K::ResourceBusy | K::CrossesDevices) && f.is_file() { in_place(&std::fs::OpenOptions::new().read(true).write(true).open(&f)?, s) } else { Err(e) }
}

/// Writes over what's in a file, once there's room for all of it. What was there comes back if that fails.
fn in_place(mut f: &std::fs::File, s: &str) -> std::io::Result<()> {
    use std::os::unix::fs::FileExt;
    let mut old = vec![];
    f.read_to_end(&mut old)?;
    let (was, len) = (old.len() as u64, s.len() as u64);
    let room = || match rustix::fs::fallocate(f, rustix::fs::FallocateFlags::KEEP_SIZE, 0, len.max(1)) {
        Err(rustix::io::Errno::OPNOTSUPP | rustix::io::Errno::NOSYS) if len > was => f.write_all_at(&vec![b'\n'; (len - was) as usize], was).and_then(|()| f.sync_data()),
        Err(rustix::io::Errno::OPNOTSUPP | rustix::io::Errno::NOSYS) => Ok(()),
        r => r.map_err(Into::into),
    };
    // What's left of the longer one is only empty lines, should it end before the cut.
    let put = |b: &[u8]| f.write_all_at(&filled(b, was.max(len) as usize), 0).and_then(|()| f.set_len(b.len() as u64)).and_then(|()| f.sync_all());
    room().inspect_err(|_| { f.set_len(was).ok(); })?;
    put(s.as_bytes()).inspect_err(|_| { put(&old).ok(); })
}
fn filled(b: &[u8], len: usize) -> Vec<u8> { let mut v = b.to_vec(); v.resize(len.max(b.len()), b'\n'); v }
fn write_bookmarks(s: &str) -> std::io::Result<()> { replace(&bookmarks_file(), s) }

/// Whether this bookmark is for `uri`, which has no password. Another program may have put one in the bookmark.
fn is_for(line: &str, uri: &str) -> bool { line.split(' ').next().is_some_and(|u| u == uri || u.contains('@') && crate::remote::address(u).uri == uri) }

pub fn add_bookmark(p: &Path) -> std::io::Result<()> {
    let mut s = match std::fs::read_to_string(bookmarks_file()) { Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(), r => r? };
    let uri = crate::to_uri(p);
    if s.lines().any(|l| is_for(l, &uri)) { return Ok(()); }
    if !s.is_empty() && !s.ends_with('\n') { s.push('\n'); }
    s.push_str(&uri);
    s.push('\n');
    write_bookmarks(&s)
}

pub fn remove_bookmark(uri: &str) -> std::io::Result<()> {
    let s = std::fs::read_to_string(bookmarks_file())?;
    let kept: String = s.lines().filter(|l| !is_for(l, uri)).flat_map(|l| [l, "\n"]).collect();
    write_bookmarks(&kept)
}

pub fn is_bookmark(uri: &str) -> bool { std::fs::read_to_string(bookmarks_file()).unwrap_or_default().lines().any(|l| is_for(l, uri)) }

/// Rewrites the bookmarks as whole lines, so labels and unknown entries survive.
fn edit_bookmarks(uri: &str, f: impl FnOnce(&mut Vec<String>, usize)) -> std::io::Result<()> {
    let mut v: Vec<String> = std::fs::read_to_string(bookmarks_file())?.lines().map(str::to_owned).collect();
    if let Some(i) = v.iter().position(|l| is_for(l, uri)) { f(&mut v, i); }
    write_bookmarks(&v.iter().flat_map(|l| [l.as_str(), "\n"]).collect::<String>())
}
pub fn rename_bookmark(uri: &str, label: &str) -> std::io::Result<()> {
    let label = label.replace('\n', " ");
    edit_bookmarks(uri, |v, i| v[i] = if label.trim().is_empty() { uri.to_owned() } else { format!("{uri} {}", label.trim()) })
}

/// Files other programs opened lately, newest first.
pub fn recent() -> Vec<crate::list::Entry> { parse_recent(&std::fs::read_to_string(crate::data_dir().join("recently-used.xbel")).unwrap_or_default()).into_iter().filter_map(|p| crate::list::Entry::read(p).ok()).take(200).collect() }

fn parse_recent(s: &str) -> Vec<PathBuf> {
    let mut v: Vec<(&str, PathBuf)> = s.split("<bookmark ").skip(1).filter_map(|b| {
        let get = |k: &str| b.split('>').next()?.split_once(&format!("{k}=\""))?.1.split('"').next();
        Some((get("modified")?, crate::from_uri(&get("href")?.replace("&apos;", "'").replace("&amp;", "&"))?))
    }).collect();
    v.sort_by(|a, b| b.0.cmp(a.0));
    v.into_iter().map(|x| x.1).collect()
}

/// Drives a user can open, from lsblk. Takes a process, so call it off the UI thread.
pub fn devices() -> Vec<Place> {
    from_rows(&drives::listing())
}

pub(crate) fn from_rows(all: &[drives::Row]) -> Vec<Place> {
    let mut v = Vec::new();
    for r in all {
        if matches!(&*r.fs, "" | "swap" | "crypto_LUKS" | "LVM2_member" | "zfs_member" | "linux_raid_member") || r.kind == "loop" { continue; }
        if matches!(&*r.part, "EFI System" | "Microsoft reserved" | "Windows recovery environment") { continue; }
        // The system's own mounts belong to "File System".
        let mount = r.mounts.iter().find(|m| drives::ours(m));
        if !r.mounts.is_empty() && mount.is_none() { continue; }
        // An internal partition that isn't mounted stays out, as in Thunar.
        let drive = drives::drive(all, &r.name);
        let removable = r.loose || drive.is_some();
        if !removable && mount.is_none() { continue; }
        let icon = if removable { "drive-removable-media-symbolic" } else { "drive-harddisk-symbolic" };
        let target = mount.map_or_else(|| Target::Device(r.name.clone()), |m| Target::Dir(m.into()));
        v.push(Place { label: r.title(), icon, target, eject: mount.map(|_| r.name.clone()), drive });
    }
    v
}

/// Calls `changed` when a drive or USB device comes or goes, from the kernel's own notices.
pub fn watch_devices(changed: impl Fn() + Send + 'static) {
    use rustix::net::{AddressFamily, RecvFlags, SocketFlags, SocketType, bind, netlink, recv, socket_with};
    let Ok(fd) = socket_with(AddressFamily::NETLINK, SocketType::DGRAM, SocketFlags::CLOEXEC, Some(netlink::KOBJECT_UEVENT)) else { return };
    if bind(&fd, &netlink::SocketAddrNetlink::new(0, 1)).is_err() { return; }
    std::thread::spawn(move || {
        let mut b = [0u8; 8192];
        let mut next = |wait| match recv(&fd, &mut b[..], if wait { RecvFlags::empty() } else { RecvFlags::DONTWAIT }) {
            Ok((n, _)) => Some(b[..n].split(|c| *c == 0).any(|l| l == b"SUBSYSTEM=block" || l == b"SUBSYSTEM=usb")),
            Err(rustix::io::Errno::INTR | rustix::io::Errno::NOBUFS) => Some(true),
            Err(_) => None,
        };
        while let Some(ours) = next(true) {
            if !ours { continue; }
            // udisks and gvfs need a moment, phones a longer one.
            for wait in [1200, 3000] {
                std::thread::sleep(std::time::Duration::from_millis(wait));
                changed();
            }
            while next(false).is_some() {}
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    fn devices(s: &str) -> Vec<Place> { from_rows(&drives::rows(s)) }
    #[test]
    fn recent_files_newest_first() {
        let s = r#"<xbel><bookmark href="file:///a%20b" added="1" modified="2026-01-01T00:00:00Z"><info/></bookmark><bookmark href="https://x/" modified="2027"></bookmark><bookmark href="file:///c&amp;d" modified="2026-02-01T00:00:00Z">"#;
        assert_eq!(parse_recent(s), [Path::new("/c&d"), Path::new("/a b")]);
    }
    #[test]
    fn folders_are_called_what_the_language_calls_them() {
        let l = |a, b| languages(a, b).join(" ");
        assert_eq!(l(Some("zh_CN.UTF-8"), None), "zh_CN zh");
        assert_eq!(l(Some("de_AT.UTF-8@euro"), Some("fr:zh_TW:en:ja")), "fr zh_TW zh");
        assert_eq!([l(Some("en_US.UTF-8"), None), l(Some("C.UTF-8"), Some("zh_CN")), l(None, None), l(Some("zh_CN"), Some("en_US:zh_CN")), l(Some("../x"), None)], ["", "", "", "", ""]);
        // Two words in either byte order, and nothing but what's whole when it's cut off anywhere.
        for big in [false, true] {
            let n = |v: u32| if big { v.to_be_bytes() } else { v.to_le_bytes() };
            let mut b: Vec<u8> = [0x9504_12de, 0, 2, 28, 44, 0, 0, 5, 60, 7, 66, 6, 74, 6, 81].into_iter().flat_map(n).collect();
            b.extend("Music\0Desktop\0音乐\0桌面\0".bytes());
            let all = [("Music", "音乐"), ("Desktop", "桌面")].map(|(a, b)| (a.to_owned(), b.to_owned()));
            assert_eq!(catalogue(&b), all);
            for i in 0..b.len() - 1 { assert!(catalogue(&b[..i]).iter().all(|w| all.contains(w))); }
            for i in 0..60 { let mut b = b.clone(); b[i] = 255; catalogue(&b); }
        }
        assert_eq!(called("Photos"), None);
    }
    /// The places as short names, bookmarks in small letters.
    fn seen(v: &[Lined]) -> String { v.iter().map(|(p, n)| match (n, &p.target) { (Some(_), Target::Dir(d)) => d.display().to_string().replace('/', ""), (Some(_), _) => "net".into(), (_, Target::Remote(_)) => "PC".into(), (_, Target::Dir(_)) => "HOME".into(), (_, Target::Recent) => "RECENT".into(), _ => "TRASH".into() }).collect::<Vec<_>>().join(" ") }
    /// Moves the one at `from` to before the one at `to`, as if by hand. The files after that.
    fn shift(marks: &str, order: &str, from: usize, to: usize) -> (String, String, String) {
        let v = arrange(plain(&[], marks), order);
        let i = ids(v.iter().map(|p| &p.0));
        let (new, order) = moved(v, marks, &i[from], to.checked_sub(1).map(|t| &i[t]), i.get(to)).unwrap();
        let marks = new.unwrap_or_else(|| marks.into());
        (seen(&arrange(plain(&[], &marks), &order)), marks, order)
    }
    #[test]
    fn places_go_where_theyre_put() {
        let m = "file:///a\nfile:///b B b\n\nsmb://bob:pw@h/s N\nfile:///c\n";
        assert_eq!(seen(&plain(&[], m)), "PC HOME RECENT TRASH a b net c");
        // Bookmarks among themselves need no order of ours, and only the one line moves.
        let (s, marks, order) = shift(m, "", 7, 5);
        assert_eq!((&*s, &*marks, &*order), ("PC HOME RECENT TRASH a c b net", "file:///a\nfile:///c\nfile:///b B b\n\nsmb://bob:pw@h/s N\n", ""));
        let (s, marks, order) = shift(m, "", 3, 8);
        assert_eq!((&*s, &*marks), ("PC HOME RECENT a b net c TRASH", m));
        assert!(!order.contains("pw"));
        // First to last and back.
        let (s, marks, order) = shift(m, &order, 0, 8);
        assert_eq!((&*s, &*marks), ("HOME RECENT a b net c TRASH PC", m));
        let (s, marks, order) = shift(&marks, &order, 7, 0);
        assert_eq!((&*s, &*marks), ("PC HOME RECENT a b net c TRASH", m));
        let (s, marks, order) = shift(&marks, &order, 7, 3);
        assert_eq!((&*s, &*marks, &*order), ("PC HOME RECENT TRASH a b net c", m, ""));
        let (s, marks, order) = shift(m, "", 7, 0);
        assert_eq!((&*s, &*marks), ("c PC HOME RECENT TRASH a b net", "file:///c\nfile:///a\nfile:///b B b\n\nsmb://bob:pw@h/s N\n"));
        assert_eq!(shift(&marks, &order, 0, 8).0, "PC HOME RECENT TRASH a b net c");
        // Twice the same, and home as a bookmark too.
        let twice = format!("file:///a\n{}\nfile:///a x\n", crate::to_uri(&crate::home()));
        assert_eq!(shift(&twice, "", 6, 4).1, format!("file:///a x\nfile:///a\n{}\n", crate::to_uri(&crate::home())));
        // Gone meanwhile.
        assert!(moved(plain(&[], m), m, &("file:///x".into(), 0), Some(&("trash:///".into(), 0)), None).is_none());
    }
    #[test]
    fn a_saved_order_puts_up_with_changes() {
        let home = crate::to_uri(&crate::home());
        let order = format!("*{home}\nfile:///a\n*trash:///\nfile:///b\nfile:///gone\n*recent:///\nnonsense\n");
        let with = |m: &str| seen(&arrange(plain(&[], m), &order));
        // This computer isn't in it, and has nothing to go behind.
        assert_eq!(with("file:///a\nfile:///b\n"), "PC HOME a TRASH b RECENT");
        // Another program put them in another order, added some and took some away.
        assert_eq!(with("file:///b\nfile:///a\n"), "PC HOME b TRASH a RECENT");
        assert_eq!(with("file:///new\nfile:///a\nfile:///b\nfile:///end\n"), "PC HOME new a TRASH b end RECENT");
        assert_eq!(with("file:///b\n"), "PC HOME TRASH b RECENT");
        assert_eq!(with(""), "PC HOME TRASH RECENT");
        assert_eq!(with("file:///x\n"), "PC HOME TRASH RECENT x");
    }
    #[test]
    fn a_file_is_replaced_with_care() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let (f, l) = (d.path().join("real/f"), d.path().join("link"));
        std::fs::create_dir(d.path().join("real")).unwrap();
        std::fs::write(&f, "old").unwrap();
        std::os::unix::fs::symlink(&f, &l).unwrap();
        let mode = |m| std::fs::set_permissions(&f, std::fs::Permissions::from_mode(m)).unwrap();
        mode(0o600);
        replace(&l, "new").unwrap();
        assert!(l.is_symlink() && std::fs::read_to_string(&f).unwrap() == "new" && f.metadata().unwrap().permissions().mode() & 0o777 == 0o600);
        mode(0o400);
        assert!(replace(&l, "no").is_err() && std::fs::read_to_string(&f).unwrap() == "new");
        assert_eq!(std::fs::read_dir(d.path().join("real")).unwrap().count(), 1);
        replace(&d.path().join("first"), "x").unwrap();
        // No room for the new one, or none may be made there: the old one is as it was.
        mode(0o600);
        let part = f.with_file_name(format!(".f.{}", std::process::id()));
        std::os::unix::fs::symlink("/dev/full", &part).unwrap();
        assert!(replace(&l, "no").is_err() && std::fs::read_to_string(&f).unwrap() == "new" && !part.is_symlink());
        let dir = |m| std::fs::set_permissions(f.parent().unwrap(), std::fs::Permissions::from_mode(m)).unwrap();
        // A folder that takes no new files: the file itself is written, longer and shorter.
        dir(0o500);
        for s in ["much longer than before", "short", ""] { replace(&l, s).unwrap(); assert_eq!(std::fs::read_to_string(&f).unwrap(), s); }
        assert!(replace(&d.path().join("real/none"), "x").is_err());
        dir(0o700);
        assert_eq!([filled(b"a\n", 5), filled(b"abc", 2), filled(b"", 1)], [&b"a\n\n\n\n"[..], b"abc", b"\n"]);
        // One that can't be written after all: what's there stays.
        std::fs::write(&f, "old").unwrap();
        assert!(in_place(&std::fs::File::open(&f).unwrap(), "longer").is_err() && std::fs::read_to_string(&f).unwrap() == "old");
    }
    #[test]
    fn labels_come_back_from_lsblk() {
        assert_eq!(drives::unescape(r"荣\xe2\x80\x80a\x5cx\x2"), "荣\u{2000}a\\x\\x2");
        let v = devices(r#"NAME="/dev/sr0" LABEL="Suite\xe2\x80\x80\xe2\x80\x80" SIZE="7M" FSTYPE="iso9660" MOUNTPOINTS="/run/media/me/Suite\xe2\x80\x80\xe2\x80\x80" RM="1" HOTPLUG="1" TYPE="rom" PARTTYPENAME="""#);
        assert_eq!((v[0].label.as_str(), &v[0].target), ("Suite", &Target::Dir("/run/media/me/Suite\u{2000}\u{2000}".into())));
    }
    #[test]
    fn only_drives_worth_showing() {
        let s = r#"NAME="/dev/nvme0n1p1" LABEL="" SIZE="1G" FSTYPE="vfat" MOUNTPOINTS="/boot" RM="0" HOTPLUG="0" TYPE="part" PARTTYPENAME="EFI System"
NAME="/dev/nvme0n1p2" LABEL="arch" SIZE="1T" FSTYPE="btrfs" MOUNTPOINTS="/home" RM="0" HOTPLUG="0" TYPE="part" PARTTYPENAME="Linux filesystem"
NAME="/dev/nvme1n1p3" LABEL="" SIZE="931G" FSTYPE="ntfs" MOUNTPOINTS="" RM="0" HOTPLUG="0" TYPE="part" PARTTYPENAME="Microsoft basic data"
NAME="/dev/sda1" LABEL="USB" SIZE="32G" FSTYPE="exfat" MOUNTPOINTS="/run/media/me/USB" RM="1" HOTPLUG="1" TYPE="part" PARTTYPENAME=""
NAME="/dev/sdb1" LABEL="" SIZE="16G" FSTYPE="vfat" MOUNTPOINTS="" RM="1" HOTPLUG="1" TYPE="part" PARTTYPENAME="""#;
        let v = devices(s);
        assert_eq!(v.iter().map(|p| p.label.as_str()).collect::<Vec<_>>(), ["USB", "16G 卷"]);
        assert_eq!(v[1].target, Target::Device("/dev/sdb1".into()));
        assert_eq!(v[0].eject.as_deref(), Some("/dev/sda1"));
    }
}

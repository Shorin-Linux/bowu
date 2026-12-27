//! The sidebar: user folders, GTK bookmarks and drives.

use std::path::{Path, PathBuf};
use std::process::Command;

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

pub fn places(special: &[(PathBuf, &'static str, &'static str)]) -> Vec<Place> {
    let home = crate::home();
    let mut v = vec![place("计算机", "computer-symbolic", Target::Remote("computer:///".into())), place(home.file_name().unwrap_or_default().to_string_lossy(), "user-home-symbolic", Target::Dir(home.clone()))];
    if let Some((p, _, icon)) = special.iter().find(|d| d.1 == "user-desktop").filter(|d| d.0.is_dir()) {
        v.push(place(p.file_name().unwrap_or_default().to_string_lossy(), icon, Target::Dir(p.clone())));
    }
    v.push(place("最近访问", "document-open-recent-symbolic", Target::Recent));
    v.push(place("回收站", "user-trash-symbolic", Target::Trash));
    for l in std::fs::read_to_string(bookmarks_file()).unwrap_or_default().lines() {
        let (uri, label) = l.split_once(' ').map_or((l, None), |(u, n)| (u, Some(n)));
        if uri.is_empty() { continue; }
        match crate::from_uri(uri) {
            Some(p) => {
                let label = label.map_or_else(|| p.file_name().unwrap_or(p.as_os_str()).to_string_lossy().into_owned(), str::to_owned);
                let icon = special.iter().find(|d| d.0 == p).map_or("folder-symbolic", |d| d.2);
                v.push(place(label, icon, Target::Dir(p)));
            }
            None => v.push(place(label.map_or_else(|| crate::remote::address(uri).uri, str::to_owned), "folder-remote-symbolic", Target::Remote(uri.into()))),
        }
    }
    v
}

/// Whether this bookmark is for `uri`, which has no password. Another program may have put one in the bookmark.
fn is_for(line: &str, uri: &str) -> bool { line.split(' ').next().is_some_and(|u| u == uri || u.contains('@') && crate::remote::address(u).uri == uri) }

pub fn add_bookmark(p: &Path) -> std::io::Result<()> {
    let file = bookmarks_file();
    let mut s = std::fs::read_to_string(&file).unwrap_or_default();
    let uri = crate::to_uri(p);
    if s.lines().any(|l| is_for(l, &uri)) { return Ok(()); }
    if !s.is_empty() && !s.ends_with('\n') { s.push('\n'); }
    s.push_str(&uri);
    s.push('\n');
    std::fs::write(file, s)
}

pub fn remove_bookmark(uri: &str) -> std::io::Result<()> {
    let file = bookmarks_file();
    let s = std::fs::read_to_string(&file)?;
    let kept: String = s.lines().filter(|l| !is_for(l, uri)).flat_map(|l| [l, "\n"]).collect();
    std::fs::write(file, kept)
}

pub fn is_bookmark(uri: &str) -> bool { std::fs::read_to_string(bookmarks_file()).unwrap_or_default().lines().any(|l| is_for(l, uri)) }

/// Rewrites the bookmarks as whole lines, so labels and unknown entries survive.
fn edit_bookmarks(uri: &str, f: impl FnOnce(&mut Vec<String>, usize)) -> std::io::Result<()> {
    let file = bookmarks_file();
    let mut v: Vec<String> = std::fs::read_to_string(&file)?.lines().map(str::to_owned).collect();
    if let Some(i) = v.iter().position(|l| is_for(l, uri)) { f(&mut v, i); }
    std::fs::write(file, v.iter().flat_map(|l| [l.as_str(), "\n"]).collect::<String>())
}
pub fn rename_bookmark(uri: &str, label: &str) -> std::io::Result<()> {
    let label = label.replace('\n', " ");
    edit_bookmarks(uri, |v, i| v[i] = if label.trim().is_empty() { uri.to_owned() } else { format!("{uri} {}", label.trim()) })
}
pub fn move_bookmark(uri: &str, down: bool) -> std::io::Result<()> {
    edit_bookmarks(uri, |v, i| { let j = if down { i + 1 } else { i.wrapping_sub(1) }; if j < v.len() { v.swap(i, j); } })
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
    let out = Command::new(drives::LSBLK[0]).args(&drives::LSBLK[1..]).output();
    out.map(|o| from_rows(&drives::rows(&String::from_utf8_lossy(&o.stdout)))).unwrap_or_default()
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

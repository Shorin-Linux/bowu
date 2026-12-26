//! The sidebar: user folders, GTK bookmarks and drives.

use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Dir(PathBuf),
    Trash,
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
    /// The device to unmount with the eject button.
    pub eject: Option<String>,
}

fn place(label: impl Into<String>, icon: &'static str, target: Target) -> Place {
    Place { label: label.into(), icon, target, eject: None }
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
    let mut v = Vec::new();
    if let Some((p, _, icon)) = special.iter().find(|d| d.1 == "user-desktop").filter(|d| d.0.is_dir()) {
        v.push(place(p.file_name().unwrap_or_default().to_string_lossy(), icon, Target::Dir(p.clone())));
    }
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
            None => v.push(place(label.unwrap_or(uri), "folder-remote-symbolic", Target::Remote(uri.into()))),
        }
    }
    v
}

pub fn add_bookmark(p: &Path) -> std::io::Result<()> {
    let file = bookmarks_file();
    let mut s = std::fs::read_to_string(&file).unwrap_or_default();
    let uri = crate::to_uri(p);
    if s.lines().any(|l| l.split(' ').next() == Some(&uri)) { return Ok(()); }
    if !s.is_empty() && !s.ends_with('\n') { s.push('\n'); }
    s.push_str(&uri);
    s.push('\n');
    std::fs::write(file, s)
}

pub fn remove_bookmark(uri: &str) -> std::io::Result<()> {
    let file = bookmarks_file();
    let s = std::fs::read_to_string(&file)?;
    let kept: String = s.lines().filter(|l| l.split(' ').next() != Some(uri)).flat_map(|l| [l, "\n"]).collect();
    std::fs::write(file, kept)
}

/// Drives a user can open, from lsblk. Takes a process, so call it off the UI thread.
pub fn devices() -> Vec<Place> {
    let out = Command::new("lsblk").args(["-Ppno", "NAME,LABEL,SIZE,FSTYPE,MOUNTPOINT,RM,HOTPLUG,TYPE,PARTTYPENAME"]).output();
    out.map(|o| parse_devices(&String::from_utf8_lossy(&o.stdout))).unwrap_or_default()
}

fn parse_devices(s: &str) -> Vec<Place> {
    let mut v = Vec::new();
    for l in s.lines() {
        let get = |k: &str| {
            let from = if l.starts_with(&format!("{k}=\"")) { k.len() + 2 } else { l.find(&format!(" {k}=\""))? + k.len() + 3 };
            l[from..].split('"').next()
        };
        let (name, fs, mount) = (get("NAME").unwrap_or(""), get("FSTYPE").unwrap_or(""), get("MOUNTPOINT").unwrap_or(""));
        let kind = get("PARTTYPENAME").unwrap_or("");
        let removable = get("RM") == Some("1") || get("HOTPLUG") == Some("1");
        if matches!(fs, "" | "swap" | "crypto_LUKS" | "LVM2_member" | "zfs_member" | "linux_raid_member") || get("TYPE") == Some("loop") { continue; }
        if matches!(kind, "EFI System" | "Microsoft reserved" | "Windows recovery environment") { continue; }
        // The system's own mounts belong to "File System".
        let ours = mount.starts_with("/run/media/") || mount.starts_with("/media/") || mount.starts_with("/mnt");
        if !mount.is_empty() && !ours { continue; }
        // An internal partition that isn't mounted stays out, as in Thunar.
        if !removable && !ours { continue; }
        let label = get("LABEL").filter(|l| !l.is_empty()).map_or_else(|| format!("{} 卷", get("SIZE").unwrap_or("").trim()), |l| l.replace("\\x20", " "));
        let icon = if removable { "drive-removable-media-symbolic" } else { "drive-harddisk-symbolic" };
        let target = if mount.is_empty() { Target::Device(name.into()) } else { Target::Dir(mount.replace("\\x20", " ").into()) };
        v.push(Place { label, icon, target, eject: (!mount.is_empty()).then(|| name.to_owned()) });
    }
    v
}

fn run(cmd: &mut Command) -> Result<String, String> {
    let o = cmd.output().map_err(|e| e.to_string())?;
    if o.status.success() { Ok(String::from_utf8_lossy(&o.stdout).into_owned()) } else { Err(String::from_utf8_lossy(&o.stderr).trim().to_owned()) }
}

/// Mounts a drive and returns where.
pub fn mount(device: &str) -> Result<PathBuf, String> {
    run(Command::new("udisksctl").args(["mount", "--no-user-interaction", "-b", device]))?;
    let out = run(Command::new("lsblk").args(["-no", "MOUNTPOINT", device]))?;
    out.lines().map(str::trim).find(|l| !l.is_empty()).map(PathBuf::from).ok_or_else(|| "挂载后没有找到位置".into())
}

pub fn unmount(device: &str) -> Result<(), String> {
    run(Command::new("udisksctl").args(["unmount", "--no-user-interaction", "-b", device])).map(drop)
}

/// Mounts a gvfs address and returns its folder under /run/user.
pub fn mount_remote(uri: &str) -> Result<PathBuf, String> {
    let local = || {
        let o = run(Command::new("gio").args(["info", "-a", "standard::name", uri])).ok()?;
        o.lines().find_map(|l| l.trim().strip_prefix("local path: ").map(PathBuf::from))
    };
    if let Some(p) = local() { return Ok(p); }
    // No terminal to ask for a password on, so this fails instead of waiting.
    run(Command::new("gio").args(["mount", uri]).stdin(std::process::Stdio::null()))?;
    local().ok_or_else(|| "这个位置没有本机路径，可能没有安装 gvfs-fuse".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_drives_worth_showing() {
        let s = r#"NAME="/dev/nvme0n1p1" LABEL="" SIZE="1G" FSTYPE="vfat" MOUNTPOINT="/boot" RM="0" HOTPLUG="0" TYPE="part" PARTTYPENAME="EFI System"
NAME="/dev/nvme0n1p2" LABEL="arch" SIZE="1T" FSTYPE="btrfs" MOUNTPOINT="/home" RM="0" HOTPLUG="0" TYPE="part" PARTTYPENAME="Linux filesystem"
NAME="/dev/nvme1n1p3" LABEL="" SIZE="931G" FSTYPE="ntfs" MOUNTPOINT="" RM="0" HOTPLUG="0" TYPE="part" PARTTYPENAME="Microsoft basic data"
NAME="/dev/sda1" LABEL="USB" SIZE="32G" FSTYPE="exfat" MOUNTPOINT="/run/media/me/USB" RM="1" HOTPLUG="1" TYPE="part" PARTTYPENAME=""
NAME="/dev/sdb1" LABEL="" SIZE="16G" FSTYPE="vfat" MOUNTPOINT="" RM="1" HOTPLUG="1" TYPE="part" PARTTYPENAME="""#;
        let v = parse_devices(s);
        assert_eq!(v.iter().map(|p| p.label.as_str()).collect::<Vec<_>>(), ["USB", "16G 卷"]);
        assert_eq!(v[1].target, Target::Device("/dev/sdb1".into()));
        assert_eq!(v[0].eject.as_deref(), Some("/dev/sda1"));
    }
}

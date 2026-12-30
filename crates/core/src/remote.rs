//! Network shares and phones, through gvfs. Everything here can be slow, so call it off the UI thread.

use std::ffi::OsStr;
use std::io::{Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use qingqi_core::lang::tr;
use crate::list::Entry;
use crate::places::{Place, Target};

/// `gio` with output that doesn't depend on the user's language, and that can't hang for good.
fn gio(args: impl IntoIterator<Item: AsRef<OsStr>>) -> Command {
    let mut c = Command::new("timeout");
    c.args(["30", "gio"]).args(args).env("LC_ALL", "C.UTF-8").env_remove("LANGUAGE").stdin(Stdio::null());
    c
}
pub(crate) fn out(args: impl IntoIterator<Item: AsRef<OsStr>>) -> Result<String, String> {
    let o = gio(args).output().map_err(|e| e.to_string())?;
    if o.status.success() { Ok(String::from_utf8_lossy(&o.stdout).into_owned()) } else { Err(String::from_utf8_lossy(&o.stderr).trim().to_owned()) }
}

/// Files gvfs shows through FUSE. Reading one can mean a trip over the network.
pub fn is_remote(p: &Path) -> bool { p.starts_with("/run/user") }

/// Whether a folder's files come over the network, or from a phone. Reads the kernel's list of mounts, so ask once per folder.
pub fn is_far(dir: &Path) -> bool {
    let Ok(m) = dir.metadata() else { return false };
    let dev = format!("{}:{}", rustix::fs::major(m.dev()), rustix::fs::minor(m.dev()));
    is_remote(dir) || far_mount(&std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default(), &dev)
}
fn far_mount(mounts: &str, dev: &str) -> bool {
    // Programs may provide a file system too, and most of those get it from elsewhere.
    const NEAR: [&str; 9] = ["mergerfs", "bindfs", "gocryptfs", "encfs", "cryfs", "portal", "ntfs-3g", "fuse-overlayfs", "squashfuse"];
    mounts.lines().filter(|l| l.split(' ').nth(2) == Some(dev)).filter_map(|l| l.split_once(" - ")?.1.split(' ').next())
        .any(|t| ["nfs", "nfs4", "cifs", "smb3", "smbfs", "ceph", "afs", "9p", "fuse"].contains(&t) || t.strip_prefix("fuse.").is_some_and(|t| !NEAR.contains(&t)))
}

/// Tells whether folders are there without waiting for a network that may be gone.
pub struct Near { /** Where something far away begins, or what's mounted once somebody looks. */ far: Vec<PathBuf> }
impl Near {
    pub fn now() -> Self { Self::of(&std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default(), &crate::home()) }
    fn of(mounts: &str, home: &Path) -> Self {
        let far = |l: &&str| { let dev = l.split(' ').nth(2).unwrap_or(""); far_mount(l, dev) || l.contains(" - autofs ") };
        let n = Near { far: mounts.lines().filter(far).filter_map(|l| Some(crate::drives::octal(l.split(' ').nth(4)?))).collect() };
        // With a home that's far away itself nothing works without it.
        if n.is_far(home) { Near { far: vec![] } } else { n }
    }
    /// Follows the links by hand, and stops before anything far away is touched.
    fn is_far(&self, p: &Path) -> bool {
        if self.far.is_empty() { return false; }
        let mut left: Vec<std::ffi::OsString> = p.components().rev().map(|c| c.as_os_str().into()).collect();
        let (mut at, mut links) = (PathBuf::new(), 0);
        while let Some(c) = left.pop() {
            if c == ".." { at.pop(); continue; }
            at.push(c);
            if self.far.contains(&at) { return true; }
            let Ok(to) = std::fs::read_link(&at) else { continue };
            links += 1;
            if links > 40 { return false; }
            at.pop();
            left.extend(to.components().rev().map(|c| c.as_os_str().to_owned()));
        }
        false
    }
    /// One that's far away counts as there, as bookmarks do.
    pub fn there(&self, dir: &Path) -> bool { self.is_far(dir) || dir.is_dir() }
}

/// An address the way it's kept and shown: the scheme in small letters, and no password.
#[derive(Debug, PartialEq)]
pub struct Address { pub uri: String, pub user: Option<String>, pub password: Option<String>, /** False with a control character in it, which is left out of `uri`. */ pub sound: bool }
pub fn address(s: &str) -> Address {
    let mut uri = lower(&s.chars().filter(|c| !c.is_control()).collect::<String>());
    let mut sound = uri.len() == s.len();
    let (mut user, mut password) = (None, None);
    if let Some(from) = uri.find("://").map(|i| i + 3) {
        let end = uri[from..].find('/').map_or(uri.len(), |i| from + i);
        // A password may have an "@" of its own.
        if let Some(at) = uri[from..end].rfind('@').map(|i| from + i) {
            let plain = |s: &str| percent_encoding::percent_decode_str(s).decode_utf8_lossy().into_owned();
            let colon = uri[from..at].find(':').map_or(at, |i| from + i);
            // Windows shares may have a domain before the name.
            user = Some(plain(uri[from..colon].rsplit(';').next().unwrap_or(""))).filter(|u| !u.is_empty());
            password = uri.get(colon + 1..at).map(plain).filter(|p| !p.is_empty());
            uri.replace_range(if colon == from { from..at + 1 } else { colon..at }, "");
        }
    }
    sound &= !user.iter().chain(&password).any(|t| t.contains(char::is_control));
    Address { uri, user, password, sound }
}
/// With the scheme in small letters, if it's an address.
pub fn lower(s: &str) -> String {
    match s.split_once(':') {
        Some((a, r)) if !a.is_empty() && a.bytes().all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b)) && (r.starts_with("//") || ["file", "trash", "recent", "network", "computer"].iter().any(|k| a.eq_ignore_ascii_case(k))) => format!("{}:{r}", a.to_ascii_lowercase()),
        _ => s.into(),
    }
}

pub enum Opened { Dir(PathBuf), /** Only gvfs can list it: a server's shares, or the network. */ Listing(String) }
#[derive(Debug)]
pub enum Failed { /** Wants a name and password; true when the ones given were wrong. */ Password(bool), Other(String) }

fn local(uri: &str) -> Option<PathBuf> {
    out(&["info", "-a", "standard::name", uri]).ok()?.lines().find_map(|l| l.trim().strip_prefix("local path: ").map(PathBuf::from))
}

fn lists_only(uri: &str) -> bool {
    uri.starts_with("network:") || uri.starts_with("computer:") || uri.strip_prefix("smb://").is_some_and(|r| !r.trim_end_matches('/').contains('/'))
}

/// Mounts `uri` when needed and says where to look.
pub fn open(uri: &str, login: Option<(&str, &str)>) -> Result<Opened, Failed> {
    if uri.starts_with("network:") || uri.starts_with("computer:") { return Ok(Opened::Listing(uri.into())); }
    if let Some(p) = local(uri) { return Ok(Opened::Dir(p)); }
    ensure(uri, login)?;
    if lists_only(uri) { return Ok(Opened::Listing(uri.into())); }
    local(uri).map(Opened::Dir).ok_or_else(|| Failed::Other(tr("Connected, but there is no local path. gvfs may not be installed", "已连接，但没有本机路径，可能未安装 gvfs").into()))
}

/// gvfs reports "already mounted" in its own language, so ask whether the place answers instead.
fn ensure(uri: &str, login: Option<(&str, &str)>) -> Result<(), Failed> {
    let there = || out(&["info", "-a", "standard::name", uri]).is_ok();
    if there() { return Ok(()); }
    match mount(gio(&["mount", uri]), login) { Err(Failed::Other(e)) => if there() { Ok(()) } else { Err(Failed::Other(e)) }, r => r }
}

/// Answers gio's prompts, which come without a line end.
fn mount(mut c: Command, login: Option<(&str, &str)>) -> Result<(), Failed> {
    let other = |e: std::io::Error| Failed::Other(e.to_string());
    let mut child = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(other)?;
    let (mut input, mut output) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
    let (mut line, mut b, mut sent) = (String::new(), [0u8; 256], false);
    while let Ok(n) = output.read(&mut b) && n > 0 {
        line.push_str(&String::from_utf8_lossy(&b[..n]));
        if !line.ends_with(": ") { continue; }
        let ask = line.lines().last().unwrap_or("").to_owned();
        line.clear();
        let answer = match login {
            Some((user, _)) if ask.starts_with("User") && !sent => user,
            // Enter takes the domain offered.
            Some(_) if ask.starts_with("Domain") && !sent => "",
            Some((_, password)) if ask.starts_with("Password") && !sent => { sent = true; password }
            _ => {
                child.kill().ok();
                child.wait().ok();
                return Err(if ["User", "Domain", "Password"].iter().any(|p| ask.starts_with(p)) { Failed::Password(sent) } else { Failed::Other(trf!("Needs to be confirmed in a terminal: gio mount\n{ask}", "需要在终端里确认：gio mount\n{ask}")) });
            }
        };
        if writeln!(input, "{answer}").is_err() { break; }
    }
    drop(input);
    let o = child.wait_with_output().map_err(other)?;
    let e = String::from_utf8_lossy(&o.stderr).trim().to_owned();
    if o.status.success() { Ok(()) }
    else if o.status.code() == Some(124) { Err(Failed::Other(tr("No response for 30 seconds", "30 秒无响应").into())) }
    else { Err(Failed::Other(e)) }
}

/// What gvfs lists at `uri`. Each entry's path is the address it opens.
pub fn list(uri: &str) -> Result<Vec<Entry>, String> {
    if !uri.starts_with("network:") && !uri.starts_with("computer:") { ensure(uri, None).map_err(|e| match e { Failed::Other(e) => e, Failed::Password(_) => tr("You need to sign in again", "需要重新登录").into() })?; }
    Ok(parse_list(&out(&["list", "-l", "-a", "standard::display-name,standard::target-uri", uri])?))
}

fn parse_list(s: &str) -> Vec<Entry> {
    s.lines().filter_map(|l| {
        let (_, attrs) = l.split_once("standard::display-name=")?;
        let (name, target) = attrs.split_once(" standard::target-uri=")?;
        Some(Entry { name: name.into(), path: target.trim().into(), is_dir: true, is_link: false, far: true, size: 0, modified: None, mode: 0, mime: "inode/directory" })
    }).collect()
}

pub fn unmount(uri: &str) -> Result<(), String> { out(&["mount", "-u", uri]).map(drop) }

/// Phones and cameras, and the network places that are connected.
pub fn mounts() -> (Vec<Place>, Vec<Place>) {
    let s = out(&["mount", "-li"]).unwrap_or_default();
    let shares = parse_shares(&s).into_iter().filter_map(|(label, uri)| {
        Some(Place { label, icon: "folder-remote-symbolic", eject: Some(uri.clone()), drive: None, target: if lists_only(&uri) { Target::Remote(uri) } else { Target::Dir(local(&uri)?) } })
    }).collect();
    (phones(&s), shares)
}

fn parse_shares(s: &str) -> Vec<(String, String)> {
    s.lines().filter(|l| l.starts_with("Mount(")).filter_map(|l| l.split_once("): ")?.1.rsplit_once(" -> "))
        .filter(|(_, u)| ["smb:", "sftp:", "ftp:", "ftps:", "dav:", "davs:", "nfs:", "afp:", "google-drive:", "onedrive:"].iter().any(|p| u.starts_with(p))).map(|(n, u)| (n.trim().into(), u.trim().into())).collect()
}

fn phones(s: &str) -> Vec<Place> {
    parse_phones(s).into_iter().map(|(label, uri, mounted)| {
        // A mounted one is an ordinary folder, with an eject button.
        let dir = if mounted { local(&uri) } else { None };
        let icon = if uri.starts_with("gphoto2:") { "camera-photo-symbolic" } else { "phone-symbolic" };
        Place { label, icon, eject: dir.is_some().then(|| uri.clone()), drive: None, target: dir.map_or(Target::Remote(uri), Target::Dir) }
    }).collect()
}

fn parse_phones(s: &str) -> Vec<(String, String, bool)> {
    let mut v: Vec<(String, String, bool)> = vec![];
    let mut name = String::new();
    for l in s.lines() {
        let t = l.trim_start();
        let entry = |k: &str| t.strip_prefix(k).and_then(|r| r.split_once("): ")).filter(|(n, _)| n.bytes().all(|b| b.is_ascii_digit())).map(|(_, r)| r);
        if entry("Drive(").is_some() { name.clear(); }
        else if let Some(n) = entry("Volume(") { name = n.trim().into(); }
        else if let Some(m) = entry("Mount(") {
            if let Some((_, uri)) = m.rsplit_once(" -> ") && let Some(x) = v.iter_mut().find(|x| x.1 == uri) { x.2 = true; }
        } else if let Some(uri) = t.strip_prefix("activation_root=") && !name.is_empty() && ["mtp:", "gphoto2:", "afc:"].iter().any(|p| uri.starts_with(p)) {
            v.push((std::mem::take(&mut name), uri.into(), false));
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_far_away_is_looked_at() {
        let d = tempfile::tempdir().unwrap();
        let d = d.path().canonicalize().unwrap();
        for n in ["near", "na s"] { std::fs::create_dir(d.join(n)).unwrap(); }
        for (to, l) in [("na s/films", "link"), ("link", "again"), ("round", "round"), ("../x", "near/up"), ("/", "root")] { std::os::unix::fs::symlink(to, d.join(l)).unwrap(); }
        let at = |n: &str| format!("{}/{n}", d.display()).replace(' ', "\\040");
        let m = format!("1 0 0:1 / / rw - btrfs a rw\n2 1 0:2 / {} rw - cifs //h/x rw\n3 1 0:3 / {} rw - autofs s rw\n4 1 0:4 / {} rw - tmpfs t rw\n", at("na s"), at("auto"), at("near"));
        let n = Near::of(&m, &d.join("near"));
        // None of these is there, but the first ones may be.
        assert_eq!(["na s", "na s/films", "link/x", "again", "auto/x", "near/../na s", "near/none", "none", "round", "near/up", "root", "near"].map(|p| (n.is_far(&d.join(p)), n.there(&d.join(p)))),
            [(true, true), (true, true), (true, true), (true, true), (true, true), (true, true), (false, false), (false, false), (false, false), (false, false), (false, true), (false, true)]);
        // With such a home it's asked for as ever.
        assert!(!Near::of(&m, &d.join("na s/me")).there(&d.join("auto/x")));
    }
    #[test]
    fn phones_and_shares_are_found() {
        let s = "Drive(0): Disk\n  Type: X\n  Volume(0): CD      \n    Type: Y\nVolume(0): 荣耀Power2\n  Type: GProxyVolume\n  activation_root=mtp://HONOR_1/\n  Mount(0): 荣耀Power2 -> mtp://HONOR_1/\n    Type: Z\nVolume(1): Cam\n  activation_root=gphoto2://c/\nMount(2): g -> smb://h/g/\n";
        assert_eq!(parse_phones(s), [("荣耀Power2".into(), "mtp://HONOR_1/".into(), true), ("Cam".into(), "gphoto2://c/".into(), false)]);
        assert_eq!(parse_shares(s), [("g".into(), "smb://h/g/".into())]);
        let v = parse_list("G\t0\t(mountable)\tstandard::display-name=My G standard::target-uri=smb://h/G\nx\t0\t(regular)\n");
        assert_eq!((v.len(), v[0].name.as_str(), v[0].path.to_str()), (1, "My G", Some("smb://h/G")));
        assert!(lists_only("smb://h/") && lists_only("smb://h") && !lists_only("smb://h/g/"));
    }

    #[test]
    fn addresses_lose_their_password() {
        let of = |s: &str| { let a = address(s); (a.uri, a.user.unwrap_or_default(), a.password.unwrap_or_default(), a.sound) };
        let is = |u: &str, n: &str, p: &str| (u.to_string(), n.to_string(), p.to_string(), true);
        assert_eq!(of("SMB://bob:s3cret@H/G"), is("smb://bob@H/G", "bob", "s3cret"));
        assert_eq!(of("sftp://a%20b:p%40%3a@h:22/x:y@z"), is("sftp://a%20b@h:22/x:y@z", "a b", "p@:"));
        assert_eq!(of("smb://W;bob:p@#:@h"), is("smb://W;bob@h", "bob", "p@#:"));
        assert_eq!((of("ftp://:pw@h/"), of("ftp://bob:@h/"), of("ftp://bob@h/")), (is("ftp://h/", "", "pw"), is("ftp://bob@h/", "bob", ""), is("ftp://bob@h/", "bob", "")));
        for s in ["smb://h:445/a@b", "sftp://[::1]:22/", "network:///", "computer:", "/a:b@c", "Notes: a@b"] { assert_eq!(of(s), is(s, "", "")); }
        assert_eq!((lower("Computer:"), lower("TRASH:///X"), lower("A:b")), ("computer:".into(), "trash:///X".into(), "A:b".into()));
        // What's shown of a refused one has no password either.
        let a = address("smb://bob:s3\ncret@h/\r\n*file:///etc");
        assert_eq!((a.uri.as_str(), a.sound), ("smb://bob@h/*file:///etc", false));
        assert!(!address("smb://bob:a%0Ab@h/").sound && address("smb://h/a%0Ab").sound);
    }

    #[test]
    fn mounts_from_elsewhere_are_known() {
        let s = "22 1 0:31 /@ / rw shared:1 - btrfs /dev/a rw\n30 22 0:50 / /nas rw - nfs4 h:/x rw\n31 22 0:51 / /m\\040y rw shared:2 master:1 - fuse.sshfs h: rw\n32 22 0:52 / /p rw - fuse.mergerfs a rw\n33 22 8:1 / /w rw - fuseblk /dev/b rw\n34 22 0:5 / /dav rw - fuse h rw\n";
        assert_eq!(["0:31", "0:50", "0:51", "0:52", "8:1", "0:5", "0:99"].map(|d| far_mount(s, d)), [false, true, true, false, false, true, false]);
        assert!(!is_far(Path::new("/")) && !is_far(Path::new("/gone")));
    }

    #[test]
    fn prompts_get_answers() {
        let ask = |right: &str| { let mut c = Command::new("sh"); c.args(["-c", &format!("printf 'Enter password for x\\nUser [me]: '; read u; printf 'Domain [W]: '; read d; printf 'Password: '; read p; [ \"$u-$d-$p\" = '{right}' ] && exit 0; printf 'User [me]: '; read u; exit 1")]); c };
        assert!(mount(ask("bob--pw"), Some(("bob", "pw"))).is_ok());
        assert!(matches!(mount(ask("bob--pw"), Some(("bob", "no"))), Err(Failed::Password(true))));
        assert!(matches!(mount(ask("bob--pw"), None), Err(Failed::Password(false))));
    }
}

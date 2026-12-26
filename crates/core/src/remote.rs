//! Network shares and phones, through gvfs. Everything here can be slow, so call it off the UI thread.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::list::Entry;
use crate::places::{Place, Target};

/// `gio` with output that doesn't depend on the user's language, and that can't hang for good.
fn gio(args: &[&str]) -> Command {
    let mut c = Command::new("timeout");
    c.args(["30", "gio"]).args(args).env("LC_ALL", "C.UTF-8").env_remove("LANGUAGE").stdin(Stdio::null());
    c
}
fn out(args: &[&str]) -> Result<String, String> {
    let o = gio(args).output().map_err(|e| e.to_string())?;
    if o.status.success() { Ok(String::from_utf8_lossy(&o.stdout).into_owned()) } else { Err(String::from_utf8_lossy(&o.stderr).trim().to_owned()) }
}

/// Files gvfs shows through FUSE. Reading one can mean a trip over the network.
pub fn is_remote(p: &Path) -> bool { p.starts_with("/run/user") }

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
    local(uri).map(Opened::Dir).ok_or_else(|| Failed::Other("连接成功，但没有得到本机路径。请确认安装了 gvfs。".into()))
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
                return Err(if ["User", "Domain", "Password"].iter().any(|p| ask.starts_with(p)) { Failed::Password(sent) } else { Failed::Other(format!("需要在终端里确认：gio mount\n{ask}")) });
            }
        };
        if writeln!(input, "{answer}").is_err() { break; }
    }
    drop(input);
    let o = child.wait_with_output().map_err(other)?;
    let e = String::from_utf8_lossy(&o.stderr).trim().to_owned();
    if o.status.success() { Ok(()) }
    else if o.status.code() == Some(124) { Err(Failed::Other("等了 30 秒没有回应".into())) }
    else { Err(Failed::Other(e)) }
}

/// What gvfs lists at `uri`. Each entry's path is the address it opens.
pub fn list(uri: &str) -> Result<Vec<Entry>, String> {
    if !uri.starts_with("network:") && !uri.starts_with("computer:") { ensure(uri, None).map_err(|e| match e { Failed::Other(e) => e, Failed::Password(_) => "需要重新登录，请从侧栏或路径栏打开".into() })?; }
    Ok(parse_list(&out(&["list", "-l", "-a", "standard::display-name,standard::target-uri", uri])?))
}

fn parse_list(s: &str) -> Vec<Entry> {
    s.lines().filter_map(|l| {
        let (_, attrs) = l.split_once("standard::display-name=")?;
        let (name, target) = attrs.split_once(" standard::target-uri=")?;
        Some(Entry { name: name.into(), path: target.trim().into(), is_dir: true, is_link: false, size: 0, modified: None, mode: 0, mime: "inode/directory" })
    }).collect()
}

pub fn unmount(uri: &str) -> Result<(), String> { out(&["mount", "-u", uri]).map(drop) }

/// Phones and cameras, and the network places that are connected.
pub fn mounts() -> (Vec<Place>, Vec<Place>) {
    let s = out(&["mount", "-li"]).unwrap_or_default();
    let shares = parse_shares(&s).into_iter().filter_map(|(label, uri)| {
        Some(Place { label, icon: "folder-remote-symbolic", eject: Some(uri.clone()), target: if lists_only(&uri) { Target::Remote(uri) } else { Target::Dir(local(&uri)?) } })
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
        Place { label, icon, eject: dir.is_some().then(|| uri.clone()), target: dir.map_or(Target::Remote(uri), Target::Dir) }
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
    fn phones_and_shares_are_found() {
        let s = "Drive(0): Disk\n  Type: X\n  Volume(0): CD      \n    Type: Y\nVolume(0): 荣耀Power2\n  Type: GProxyVolume\n  activation_root=mtp://HONOR_1/\n  Mount(0): 荣耀Power2 -> mtp://HONOR_1/\n    Type: Z\nVolume(1): Cam\n  activation_root=gphoto2://c/\nMount(2): g -> smb://h/g/\n";
        assert_eq!(parse_phones(s), [("荣耀Power2".into(), "mtp://HONOR_1/".into(), true), ("Cam".into(), "gphoto2://c/".into(), false)]);
        assert_eq!(parse_shares(s), [("g".into(), "smb://h/g/".into())]);
        let v = parse_list("G\t0\t(mountable)\tstandard::display-name=My G standard::target-uri=smb://h/G\nx\t0\t(regular)\n");
        assert_eq!((v.len(), v[0].name.as_str(), v[0].path.to_str()), (1, "My G", Some("smb://h/G")));
        assert!(lists_only("smb://h/") && lists_only("smb://h") && !lists_only("smb://h/g/"));
    }

    #[test]
    fn prompts_get_answers() {
        let ask = |right: &str| { let mut c = Command::new("sh"); c.args(["-c", &format!("printf 'Enter password for x\\nUser [me]: '; read u; printf 'Domain [W]: '; read d; printf 'Password: '; read p; [ \"$u-$d-$p\" = '{right}' ] && exit 0; printf 'User [me]: '; read u; exit 1")]); c };
        assert!(mount(ask("bob--pw"), Some(("bob", "pw"))).is_ok());
        assert!(matches!(mount(ask("bob--pw"), Some(("bob", "no"))), Err(Failed::Password(true))));
        assert!(matches!(mount(ask("bob--pw"), None), Err(Failed::Password(false))));
    }
}

//! The user's own menu entries, in the format of Thunar's custom actions (uca.xml).

use crate::apps::{Focus, Started};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::Command;

use qingqi_core::lang::Tr;
use crate::list::Entry;

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Action {
    pub name: String,
    pub command: String,
    pub icon: String,
    pub submenu: String,
    /// Like "*.txt;*.md".
    pub patterns: String,
    /// How many files, like "2-5"; "*" or nothing for any number.
    pub range: String,
    pub description: String,
    /// In the order of `TYPES`.
    pub types: [bool; 6],
}

pub const TYPES: [(&str, Tr); 6] = [("directories", Tr("Folders", "文件夹")), ("audio-files", Tr("Audio", "音频")), ("image-files", Tr("Images", "图片")), ("text-files", Tr("Text", "文本")), ("video-files", Tr("Video", "视频")), ("other-files", Tr("Other files", "其他文件"))];

fn file() -> PathBuf { crate::config_dir().join("bowu/actions.xml") }

/// Ours, or Thunar's until something is changed here.
pub fn load() -> Vec<Action> {
    std::fs::read_to_string(file()).or_else(|_| std::fs::read_to_string(crate::config_dir().join("Thunar/uca.xml"))).map(|s| parse(&s)).unwrap_or_default()
}

pub fn save(v: &[Action]) -> std::io::Result<()> {
    let f = file();
    std::fs::create_dir_all(f.parent().unwrap())?;
    // Whole or not at all.
    let part = f.with_extension("part");
    std::fs::write(&part, write(v))?;
    std::fs::File::open(&part)?.sync_all()?;
    std::fs::rename(part, f)
}

fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let end = rest.find(';').unwrap_or(0);
        let c = match rest.get(1..end).unwrap_or("") {
            "lt" => Some('<'), "gt" => Some('>'), "amp" => Some('&'), "quot" => Some('"'), "apos" => Some('\''),
            n => n.strip_prefix('#').and_then(|n| n.strip_prefix('x').map_or_else(|| n.parse().ok(), |h| u32::from_str_radix(h, 16).ok())).and_then(char::from_u32),
        };
        match c { Some(c) => { out.push(c); rest = &rest[end + 1..]; } None => { out.push('&'); rest = &rest[1..]; } }
    }
    out + rest
}
fn escape(s: &str) -> String { s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;") }

fn parse(s: &str) -> Vec<Action> {
    s.split("<action>").skip(1).filter_map(|a| {
        let a = a.split("</action>").next()?;
        let get = |t: &str| a.split_once(&format!("<{t}>")).and_then(|(_, r)| r.split_once(&format!("</{t}>"))).map(|(v, _)| unescape(v.trim())).unwrap_or_default();
        let has = |t: &str| a.contains(&format!("<{t}/>")) || a.contains(&format!("<{t}>")) || a.contains(&format!("<{t} />"));
        let v = Action { name: get("name"), command: get("command"), icon: get("icon"), submenu: get("submenu"), patterns: get("patterns"), range: get("range"), description: get("description"), types: TYPES.map(|t| has(t.0)) };
        (!v.name.is_empty() && !v.command.is_empty()).then_some(v)
    }).collect()
}

fn write(v: &[Action]) -> String {
    let mut s = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<actions>\n");
    for a in v {
        s.push_str("<action>\n");
        for (k, x) in [("icon", &a.icon), ("name", &a.name), ("submenu", &a.submenu), ("command", &a.command), ("description", &a.description), ("range", &a.range), ("patterns", &a.patterns)] { s.push_str(&format!("\t<{k}>{}</{k}>\n", escape(x))); }
        for (t, on) in TYPES.iter().zip(a.types) { if on { s.push_str(&format!("\t<{}/>\n", t.0)); } }
        s.push_str("</action>\n");
    }
    s + "</actions>\n"
}

/// `*` and `?`, and `;` between alternatives. Nothing matches everything.
pub fn matches(patterns: &str, name: &str) -> bool {
    fn glob(p: &[char], n: &[char]) -> bool {
        let (mut i, mut j, mut star) = (0, 0, None);
        while j < n.len() {
            if p.get(i) == Some(&'*') { star = Some((i, j)); i += 1; }
            else if p.get(i).is_some_and(|c| *c == '?' || *c == n[j]) { i += 1; j += 1; }
            else if let Some((a, b)) = star { i = a + 1; j = b + 1; star = Some((a, b + 1)); }
            else { return false; }
        }
        p[i..].iter().all(|c| *c == '*')
    }
    let n: Vec<char> = name.to_lowercase().chars().collect();
    let mut any = false;
    for p in patterns.split(';').map(str::trim).filter(|p| !p.is_empty()) {
        any = true;
        if glob(&p.to_lowercase().chars().collect::<Vec<_>>(), &n) { return true; }
    }
    !any
}

fn uses(command: &str, codes: &str) -> bool {
    let mut c = command.chars();
    while let Some(x) = c.next() { if x == '%' && c.next().is_some_and(|x| codes.contains(x)) { return true; } }
    false
}

impl Action {
    /// Whether to offer it for these files. The open folder counts as one selected folder.
    pub fn fits(&self, files: &[Entry]) -> bool {
        let n = files.len();
        // A command that takes one file, like "%f", isn't meant for several.
        if n == 0 || n > 1 && uses(&self.command, "fdnu") && !uses(&self.command, "FDNU") { return false; }
        if let Some((a, b)) = self.range.split_once('-') { if a.trim().parse().is_ok_and(|a: usize| n < a) || b.trim().parse().is_ok_and(|b: usize| n > b) { return false; } }
        else if self.range.trim().parse().is_ok_and(|a: usize| a != n) { return false; }
        files.iter().all(|f| {
            let t = if f.is_dir { 0 } else { ["", "audio/", "image/", "text/", "video/"].iter().skip(1).position(|t| f.mime.starts_with(t)).map_or(5, |i| i + 1) };
            self.types[t] && matches(&self.patterns, &f.name)
        })
    }

    pub fn run(&self, files: &[PathBuf], dir: &Path, focus: &Focus) -> Result<Started, String> {
        focus.spawn(Command::new("sh").arg("-c").arg(std::ffi::OsString::from_vec(expand(&self.command, files))).current_dir(dir), "")
    }
}

/// Puts the files into the command, quoted for the shell.
fn expand(command: &str, files: &[PathBuf]) -> Vec<u8> {
    let quote = |b: &[u8]| -> Vec<u8> { let mut v = vec![b'\'']; for c in b { if *c == b'\'' { v.extend(b"'\\''"); } else { v.push(*c); } } v.push(b'\''); v };
    let part = |c: char, p: &PathBuf| match c {
        'f' => quote(p.as_os_str().as_bytes()),
        'd' => quote(p.parent().unwrap_or(p).as_os_str().as_bytes()),
        'n' => quote(p.file_name().unwrap_or_default().as_bytes()),
        _ => quote(crate::to_uri(p).as_bytes()),
    };
    let (mut out, mut c) = (Vec::new(), command.chars());
    while let Some(x) = c.next() {
        if x != '%' { out.extend(x.encode_utf8(&mut [0; 4]).as_bytes()); continue; }
        match c.next() {
            Some(k @ ('f' | 'd' | 'n' | 'u')) => if let Some(p) = files.first() { out.extend(part(k, p)); },
            Some(k @ ('F' | 'D' | 'N' | 'U')) => out.extend(files.iter().map(|p| part(k.to_ascii_lowercase(), p)).collect::<Vec<_>>().join(&b' ')),
            Some('%') | None => out.push(b'%'),
            Some(k) => { out.push(b'%'); out.extend(k.encode_utf8(&mut [0; 4]).as_bytes()); }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thunar_files_are_read_and_written() {
        let s = "<?xml version=\"1.0\"?>\n<actions>\n<action>\n\t<icon>x</icon>\n\t<name>打开 &amp; 看</name>\n\t<submenu></submenu>\n\t<unique-id>1-1</unique-id>\n\t<command>cat %F &gt; &apos;a&#39;</command>\n\t<description/>\n\t<range>*</range>\n\t<patterns>*.txt;*.md</patterns>\n\t<text-files/>\n\t<directories/>\n</action>\n</actions>";
        let v = parse(s);
        assert_eq!((v.len(), v[0].name.as_str(), v[0].command.as_str(), v[0].types), (1, "打开 & 看", "cat %F > 'a'", [true, false, false, true, false, false]));
        assert_eq!(parse(&write(&v)), v);
        assert!(parse("<actions/>").is_empty());
    }

    #[test]
    fn shown_only_where_it_fits() {
        let e = |name: &str, mime: &'static str| Entry { name: name.into(), path: format!("/x/{name}").into(), is_dir: mime == "inode/directory", is_link: false, far: false, size: 0, modified: None, mode: 0, mime };
        let mut a = Action { command: "x %f".into(), patterns: "*.TXT; r?.md".into(), types: [false, false, false, true, false, false], ..Default::default() };
        let (t, m, d) = (e("a.txt", "text/plain"), e("r1.md", "text/markdown"), e("a.txt", "inode/directory"));
        assert!(a.fits(&[t.clone()]) && a.fits(&[m.clone()]) && !a.fits(&[d]) && !a.fits(&[e("a.c", "text/x-c")]) && !a.fits(&[]));
        assert!(!a.fits(&[t.clone(), m.clone()]));
        a.command = "x %F".into();
        assert!(a.fits(&[t.clone(), m.clone()]));
        a.range = "3-9".into();
        assert!(!a.fits(&[t, m]));
    }

    #[test]
    fn names_cannot_break_out_of_the_command() {
        let f = [PathBuf::from("/a b/it's; rm.txt"), PathBuf::from("/c")];
        assert_eq!(expand("run %f %n -- %D 100%%", &f), b"run '/a b/it'\\''s; rm.txt' 'it'\\''s; rm.txt' -- '/a b' '/' 100%");
        let o = Command::new("sh").arg("-c").arg(std::ffi::OsStr::from_bytes(&expand("printf '%%s|' %F", &f))).output().unwrap();
        assert_eq!(o.stdout, b"/a b/it's; rm.txt|/c|");
    }
}

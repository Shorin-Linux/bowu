//! What a program wants chosen and what came of it, as passed between the portal service and the chooser.
//!
//! Both are lines of a word and escaped fields, so any file name fits.

use std::path::{Path, PathBuf};

use bowu_core::list::Entry;

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum Kind { #[default] Open, Save, /** A folder for several files with given names. */ SaveFiles }

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Rule { Glob(String), Mime(String) }
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct Filter { pub name: String, pub rules: Vec<Rule> }
/// Something else the program asks. Without options it's a yes or no: "true" or "false".
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct Choice { pub id: String, pub label: String, pub options: Vec<(String, String)>, pub value: String }

#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct Request {
    pub kind: Kind, pub title: String, /** What the main button says. */ pub accept: String, /** The program's window. */ pub parent: String,
    pub multiple: bool, pub directory: bool, pub folder: Option<PathBuf>, pub name: String, pub files: Vec<PathBuf>,
    pub filters: Vec<Filter>, pub filter: usize, pub choices: Vec<Choice>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Answer { Cancelled, Chosen { uris: Vec<String>, filter: usize, choices: Vec<(String, String)> } }

fn bytes(p: &Path) -> &[u8] { use std::os::unix::ffi::OsStrExt; p.as_os_str().as_bytes() }
pub fn path(b: Vec<u8>) -> PathBuf { use std::os::unix::ffi::OsStringExt; std::ffi::OsString::from_vec(b).into() }

#[derive(Default)]
struct Out(String);
impl Out {
    fn line(&mut self, word: &str, fields: &[&[u8]]) {
        self.0.push_str(word);
        for f in fields { self.0.push(' '); self.0.push_str(&bowu_core::escape(f)); }
        self.0.push('\n');
    }
}
/// The word of each line and its fields.
fn lines(s: &str) -> impl Iterator<Item = (&str, Vec<Vec<u8>>)> {
    s.lines().map(|l| { let mut p = l.split(' '); (p.next().unwrap_or(""), p.map(unescape).collect()) })
}
fn unescape(s: &str) -> Vec<u8> {
    let (mut out, mut b) = (vec![], s.as_bytes());
    while let [c, rest @ ..] = b {
        if *c == b'%' && let Some(n) = rest.get(..2).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok()) { out.push(n); b = &rest[2..]; } else { out.push(*c); b = rest; }
    }
    out
}

impl Request {
    pub fn write(&self) -> String {
        let mut o = Out::default();
        o.line(match self.kind { Kind::Open => "open", Kind::Save => "save", Kind::SaveFiles => "save-files" }, &[]);
        for (k, v) in [("title", &self.title), ("accept", &self.accept), ("parent", &self.parent), ("name", &self.name)] { o.line(k, &[v.as_bytes()]); }
        if self.multiple { o.line("multiple", &[]); }
        if self.directory { o.line("directory", &[]); }
        if let Some(f) = &self.folder { o.line("folder", &[bytes(f)]); }
        for f in &self.files { o.line("file", &[bytes(f)]); }
        for f in &self.filters {
            o.line("filter", &[f.name.as_bytes()]);
            for r in &f.rules { match r { Rule::Glob(g) => o.line("glob", &[g.as_bytes()]), Rule::Mime(m) => o.line("mime", &[m.as_bytes()]) } }
        }
        o.line("current", &[self.filter.to_string().as_bytes()]);
        for c in &self.choices {
            o.line("choice", &[c.id.as_bytes(), c.label.as_bytes(), c.value.as_bytes()]);
            for (i, l) in &c.options { o.line("option", &[i.as_bytes(), l.as_bytes()]); }
        }
        o.0
    }

    pub fn read(s: &str) -> Self {
        let mut r = Request::default();
        for (word, f) in lines(s) {
            let raw = |i: usize| f.get(i).cloned().unwrap_or_default();
            let text = |i: usize| String::from_utf8_lossy(&raw(i)).into_owned();
            match word {
                "save" => r.kind = Kind::Save, "save-files" => r.kind = Kind::SaveFiles,
                "title" => r.title = text(0), "accept" => r.accept = text(0), "parent" => r.parent = text(0), "name" => r.name = text(0),
                "multiple" => r.multiple = true, "directory" => r.directory = true,
                "folder" => r.folder = Some(path(raw(0))), "file" => r.files.push(path(raw(0))),
                "filter" => r.filters.push(Filter { name: text(0), rules: vec![] }),
                "glob" => if let Some(l) = r.filters.last_mut() { l.rules.push(Rule::Glob(text(0))); },
                "mime" => if let Some(l) = r.filters.last_mut() { l.rules.push(Rule::Mime(text(0))); },
                "current" => r.filter = text(0).parse().unwrap_or(0),
                "choice" => r.choices.push(Choice { id: text(0), label: text(1), value: text(2), options: vec![] }),
                "option" => if let Some(c) = r.choices.last_mut() { c.options.push((text(0), text(1))); },
                _ => {}
            }
        }
        r
    }
}

impl Answer {
    pub fn write(&self) -> String {
        let mut o = Out::default();
        match self {
            Answer::Cancelled => o.line("cancelled", &[]),
            Answer::Chosen { uris, filter, choices } => {
                for u in uris { o.line("uri", &[u.as_bytes()]); }
                o.line("filter", &[filter.to_string().as_bytes()]);
                for (i, v) in choices { o.line("choice", &[i.as_bytes(), v.as_bytes()]); }
                o.line("chosen", &[]);
            }
        }
        o.0
    }
    /// None when it broke off, as after a crash.
    pub fn read(s: &str) -> Option<Self> {
        let (mut uris, mut filter, mut choices) = (vec![], 0, vec![]);
        for (word, f) in lines(s) {
            let mut f = f.into_iter().map(|b| String::from_utf8_lossy(&b).into_owned());
            let mut next = || f.next().unwrap_or_default();
            match word {
                "cancelled" => return Some(Answer::Cancelled),
                "uri" => uris.push(next()), "filter" => filter = next().parse().unwrap_or(0), "choice" => choices.push((next(), next())),
                "chosen" => return Some(Answer::Chosen { uris, filter, choices }),
                _ => {}
            }
        }
        None
    }
}

impl Filter {
    pub fn takes(&self, e: &Entry) -> bool {
        self.rules.is_empty() || self.rules.iter().any(|r| match r { Rule::Glob(g) => glob(g, &e.name), Rule::Mime(m) => bowu_core::mime::is_a(e.mime, m) })
    }
}

/// Like the shell's, but ignoring case, since "*.jpg" is hardly meant to leave out "A.JPG". Programs spell
/// that out too, as in "*.[jJ][pP][gG]".
fn glob(pattern: &str, name: &str) -> bool {
    let low = |s: &str| s.chars().flat_map(char::to_lowercase).collect::<Vec<char>>();
    let (p, n) = (low(pattern), low(name));
    /// Whether one character fits what's at the start of the pattern, and how long that is.
    fn one(p: &[char], c: char) -> Option<usize> {
        match p {
            ['?', ..] => Some(1),
            ['[', rest @ ..] => {
                let not = matches!(rest.first(), Some('!' | '^'));
                let set = &rest[not as usize..];
                // A bracket right at the start is one of the set.
                let Some(end) = set.iter().skip(1).position(|c| *c == ']').map(|i| i + 1) else { return (c == '[').then_some(1) };
                let (mut i, mut hit, s) = (0, false, &set[..end]);
                while i < s.len() { if i + 2 < s.len() && s[i + 1] == '-' { hit |= s[i] <= c && c <= s[i + 2]; i += 3; } else { hit |= s[i] == c; i += 1; } }
                (hit != not).then_some(end + 2 + not as usize)
            }
            [x, ..] if *x == c => Some(1),
            _ => None,
        }
    }
    let (mut i, mut j, mut star) = (0, 0, None);
    while j < n.len() {
        if p.get(i) == Some(&'*') { i += 1; star = Some((i, j)); }
        else if let Some(l) = one(&p[i..], n[j]) { i += l; j += 1; }
        else if let Some((a, b)) = star { i = a; j = b + 1; star = Some((a, b + 1)); }
        else { return false; }
    }
    p[i..].iter().all(|c| *c == '*')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_and_answers_survive_the_trip() {
        let r = Request {
            kind: Kind::Save, title: "另存为 100%\nx".into(), accept: String::new(), parent: "wayland:a b".into(), multiple: true, directory: true,
            folder: Some(path(b"/tmp/\xff \n".to_vec())), name: "a b.txt".into(), files: vec!["x y".into()],
            filters: vec![Filter { name: "图片".into(), rules: vec![Rule::Glob("*.png".into()), Rule::Mime("image/*".into())] }, Filter::default()], filter: 1,
            choices: vec![Choice { id: "e".into(), label: "编码".into(), value: "u".into(), options: vec![("u".into(), "UTF-8".into()), ("".into(), "".into())] }],
        };
        assert_eq!(Request::read(&r.write()), r);
        let a = Answer::Chosen { uris: vec!["file:///a%20b".into()], filter: 3, choices: vec![("e".into(), "".into())] };
        assert_eq!(Answer::read(&a.write()), Some(a.clone()));
        assert_eq!(Answer::read(&Answer::Cancelled.write()), Some(Answer::Cancelled));
        assert_eq!(Answer::read(a.write().trim_end_matches("chosen\n")), None);
    }

    #[test]
    fn globs() {
        for (p, n) in [("*.png", "a.PNG"), ("*.[pP][nN][gG]", "a.b.png"), ("*", ""), ("a?c*", "abcd"), ("[!a-c]x", "dx"), ("[]]", "]"), ("a[b", "a[b"), ("*.tar.*", "x.tar.gz")] { assert!(glob(p, n), "{p} {n}"); }
        for (p, n) in [("*.png", "png"), ("[!a-c]x", "bx"), ("?", ""), ("*.jpg", "a.jpg.txt"), ("[ab]", "ab")] { assert!(!glob(p, n), "{p} {n}"); }
    }
}

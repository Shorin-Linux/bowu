use std::path::{Path, PathBuf};
use std::time::SystemTime;
use std::{cmp::Ordering, fs, io};

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub is_link: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub mode: u32,
    pub mime: &'static str,
}

impl Entry {
    pub fn hidden(&self) -> bool { self.name.starts_with('.') || self.name.ends_with('~') }

    pub fn read(path: PathBuf) -> io::Result<Self> {
        use std::os::unix::fs::PermissionsExt;
        let own = fs::symlink_metadata(&path)?;
        let is_link = own.file_type().is_symlink();
        // A link to a folder opens as one; a broken link still shows up as a file.
        let m = if is_link { fs::metadata(&path).unwrap_or(own) } else { own };
        let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned();
        let mime = if m.is_dir() { "inode/directory" } else { crate::mime::of_file(&path, &name, &m) };
        Ok(Entry { is_dir: m.is_dir(), is_link, size: m.len(), modified: m.modified().ok(), mode: m.permissions().mode(), mime, name, path })
    }
}

/// Every entry of `dir`, hidden ones too, unsorted.
pub fn list(dir: &Path) -> io::Result<Vec<Entry>> {
    let mut out = Vec::new();
    for e in fs::read_dir(dir)? {
        // A file can vanish between being listed and being read.
        if let Ok(e) = Entry::read(e?.path()) { out.push(e); }
    }
    Ok(out)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortBy { Name, Size, Type, Modified }
impl SortBy {
    /// What files call it.
    pub fn key(self) -> &'static str { match self { SortBy::Name => "name", SortBy::Size => "size", SortBy::Type => "type", SortBy::Modified => "modified" } }
    pub fn of(key: &str) -> Option<Self> { [SortBy::Name, SortBy::Size, SortBy::Type, SortBy::Modified].into_iter().find(|b| b.key() == key) }
}

pub fn sort(v: &mut [Entry], by: SortBy, descending: bool) { v.sort_by(order(by, descending)); }
/// Which of two comes first.
pub fn order(by: SortBy, descending: bool) -> impl Fn(&Entry, &Entry) -> Ordering {
    move |a, b| {
        let o = match by {
            SortBy::Name => Ordering::Equal,
            SortBy::Size => a.size.cmp(&b.size),
            SortBy::Type => a.mime.cmp(b.mime),
            SortBy::Modified => a.modified.cmp(&b.modified),
        }.then_with(|| natural(&a.name, &b.name));
        b.is_dir.cmp(&a.is_dir).then(if descending { o.reverse() } else { o })
    }
}

/// Ignores case and compares runs of digits as numbers, so "2" comes before "10".
pub fn natural(a: &str, b: &str) -> Ordering {
    let (mut x, mut y) = (a.chars().flat_map(char::to_lowercase).peekable(), b.chars().flat_map(char::to_lowercase).peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(p), Some(q)) if p.is_ascii_digit() && q.is_ascii_digit() => {
                fn number(i: &mut std::iter::Peekable<impl Iterator<Item = char>>) -> String {
                    let mut s = String::new();
                    while let Some(c) = i.next_if(char::is_ascii_digit) {
                        if !(s.is_empty() && c == '0') { s.push(c); }
                    }
                    s
                }
                let (m, n) = (number(&mut x), number(&mut y));
                let o = m.len().cmp(&n.len()).then_with(|| m.cmp(&n));
                if o.is_ne() { return o; }
            }
            (Some(p), Some(q)) if p != q => return p.cmp(&q),
            _ => { x.next(); y.next(); }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn numbers_sort_as_numbers() {
        let mut v = vec!["b10", "B2", "a", "b02x", "b2"];
        v.sort_by(|a, b| natural(a, b));
        assert_eq!(v, ["a", "B2", "b2", "b02x", "b10"]);
    }
}

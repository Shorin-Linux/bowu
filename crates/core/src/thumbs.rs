//! Previews, made by whichever thumbnailers are installed (/usr/share/thumbnailers).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;
use std::time::SystemTime;

struct Maker { exec: Vec<String>, mimes: Vec<String> }

static MAKERS: LazyLock<Vec<Maker>> = LazyLock::new(|| {
    let mut files: Vec<PathBuf> = crate::data_dirs().iter().flat_map(|d| std::fs::read_dir(d.join("thumbnailers")).into_iter().flatten().flatten().map(|e| e.path())).collect();
    files.sort();
    files.iter().filter_map(|f| parse(&std::fs::read_to_string(f).ok()?)).collect()
});

fn parse(s: &str) -> Option<Maker> {
    let get = |k: &str| s.lines().find_map(|l| l.strip_prefix(k)?.trim_start().strip_prefix('=')).map(str::trim);
    let exec: Vec<String> = get("Exec")?.split_whitespace().map(str::to_owned).collect();
    let there = |p: &str| if p.starts_with('/') { crate::is_executable(Path::new(p)) } else { crate::find_program(p).is_some() };
    if !there(exec.first()?) || get("TryExec").is_some_and(|t| !there(t)) { return None; }
    Some(Maker { exec, mimes: get("MimeType")?.split(';').filter(|m| !m.is_empty() && *m != "inode/directory").map(str::to_owned).collect() })
}

pub fn supported(mime: &str) -> bool { MAKERS.iter().any(|m| m.mimes.iter().any(|x| x == mime)) }

/// A preview no older than the file, from the shared cache or our own, or made now. Can take seconds.
pub fn get(p: &Path, mime: &str, modified: Option<SystemTime>, name: &str) -> Option<PathBuf> {
    let current = |f: &Path| f.metadata().and_then(|m| m.modified()).ok().zip(modified).is_some_and(|(t, m)| t >= m);
    let cache = crate::cache_dir();
    let dir = cache.join("bowu/thumbnails");
    let f = dir.join(name);
    if let Some(f) = ["large", "x-large", "xx-large"].iter().map(|s| cache.join("thumbnails").join(s).join(name)).chain([f.clone()]).find(|f| current(f)) { return Some(f); }
    std::fs::create_dir_all(&dir).ok()?;
    // Written aside first, so a half-made preview is never picked up.
    let part = dir.join(format!("{name}.{}.png", std::process::id()));
    let made = MAKERS.iter().filter(|m| m.mimes.iter().any(|x| x == mime)).any(|m| {
        let mut c = Command::new("timeout");
        c.args(["20", &m.exec[0]]);
        for a in &m.exec[1..] {
            match a.as_str() { "%i" => c.arg(p), "%o" => c.arg(&part), "%u" => c.arg(crate::to_uri(p)), "%s" => c.arg("256"), a => c.arg(a) };
        }
        c.stdin(std::process::Stdio::null()).output().is_ok_and(|o| o.status.success()) && part.metadata().is_ok_and(|m| m.len() > 0)
    });
    if made && std::fs::rename(&part, &f).is_ok() { return Some(f); }
    std::fs::remove_file(&part).ok();
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn entries_need_their_program() {
        let m = parse("[Thumbnailer Entry]\nTryExec=sh\nExec=sh -s %s %i %o\nMimeType=a/b;inode/directory;c/d;\n").unwrap();
        assert_eq!((m.exec.len(), m.mimes), (5, vec!["a/b".to_owned(), "c/d".to_owned()]));
        assert!(parse("Exec=no-such-program %i\nMimeType=a/b;\n").is_none());
    }
}

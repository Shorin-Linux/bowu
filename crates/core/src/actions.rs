//! Context menu actions from thunar-smart-actions, under the same conditions, run by its own scripts.

use std::collections::HashSet;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::list::Entry;

const HELPER: &str = "/usr/lib/thunar-smart-actions/action";
const PASTE: &str = "/usr/lib/thunar-smart-actions/paste.py";

#[derive(Clone, Debug, PartialEq)]
pub struct Action {
    pub label: String,
    pub icon: &'static str,
    pub argv: Vec<PathBuf>,
    pub cwd: PathBuf,
}

impl Action {
    pub fn run(&self) -> Result<(), String> { crate::apps::spawn(Command::new(&self.argv[0]).args(&self.argv[1..]).current_dir(&self.cwd)) }
}

fn has(name: &str) -> bool { crate::find_program(name).is_some() || crate::is_executable(&Path::new("/usr/lib/shorin-contrib").join(name)) }
fn writable(d: &Path) -> bool { rustix::fs::access(d, rustix::fs::Access::WRITE_OK | rustix::fs::Access::EXEC_OK).is_ok() }

fn builtin(label: &str, icon: &'static str, mode: &str, cwd: &Path, paths: &[PathBuf]) -> Action {
    let argv = [PathBuf::from(HELPER), mode.into()].into_iter().chain(paths.iter().cloned()).collect();
    Action { label: label.into(), icon, argv, cwd: cwd.into() }
}

/// Whether the clipboard can be pasted as links and as images. Runs up to 0.65 s, so not on the UI thread.
pub fn probe_paste(dir: &Path) -> (bool, bool) {
    if !Path::new(PASTE).exists() || !writable(dir) { return (false, false); }
    let o = Command::new("timeout").args(["-k", "0.1", "0.65", "/usr/bin/python3", PASTE, "probe"]).arg(dir).stdin(Stdio::null()).output();
    let s = o.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    (s.contains("link"), s.contains("image"))
}

pub fn paste_actions(dir: &Path, link: bool, image: bool) -> Vec<Action> {
    let d = [dir.to_owned()];
    let mut v = Vec::new();
    if link { v.push(builtin("粘贴为链接", "insert-link-symbolic", "link", dir, &d)); }
    if image { v.push(builtin("粘贴为图片", "insert-image-symbolic", "image", dir, &d)); }
    v
}

/// For the selected `files`, or for `dir` itself when there are none.
pub fn actions(dir: &Path, files: &[Entry]) -> Vec<Action> {
    let background = files.is_empty();
    let paths: Vec<PathBuf> = if background { vec![dir.to_owned()] } else { files.iter().map(|f| f.path.clone()).collect() };
    let mut v = Vec::new();
    if Path::new(HELPER).exists() {
        let is = |f: &Entry, t: &str| f.mime.starts_with(t);
        let folders = files.iter().all(|f| f.is_dir);
        let videos = !background && files.iter().all(|f| is(f, "video/"));
        let media = files.len() == 1 && (is(&files[0], "video/") || is(&files[0], "audio/"));
        let png = !background && files.iter().all(|f| {
            let n = f.name.to_lowercase();
            is(f, "image/") && f.mime != "image/png" && !n.ends_with(".png") && !n.ends_with(".apng")
                && rustix::fs::access(&f.path, rustix::fs::Access::READ_OK).is_ok() && f.path.parent().is_some_and(writable)
        });
        let mut outputs = HashSet::new();
        let gif = videos && files.iter().all(|f| {
            let out = f.path.with_extension("gif");
            f.path.extension().is_some() && f.path.parent().is_some_and(writable) && out.symlink_metadata().is_err() && outputs.insert(out)
        });
        let own = rustix::process::getuid().as_raw();
        let meta: Vec<_> = files.iter().map(|f| f.path.symlink_metadata().ok().filter(|m| !m.is_symlink()).map(|m| m.uid())).collect();
        let foreign = meta.iter().all(Option::is_some) && meta.iter().flatten().any(|u| *u != own);
        let terminal = has("kitty") || has("foot");
        let mut add = |on: bool, label: &str, icon: &'static str, mode: &str| if on { v.push(builtin(label, icon, mode, dir, &paths)); };
        add(folders && has("code"), "在此处打开 VSCode", "format-text-code-symbolic", "code");
        add(folders && paths.len() == 1 && (terminal || has("xdg-terminal-exec")), "在此处打开终端", "utilities-terminal-symbolic", "terminal");
        add(true, "复制路径", "copy-path-symbolic", "paths");
        add(png, "图片转 PNG", "image-x-generic-symbolic", "png");
        add(gif && terminal && has("video2gif") && has("ffmpeg"), "视频转 GIF", "video-x-generic-symbolic", "gif");
        add(videos && terminal && has("compressvideos") && has("ffmpeg"), "压缩视频", "view-restore-symbolic", "compress");
        add(media && terminal && has("media-info") && has("ffmpeg"), "多媒体信息", "dialog-information-symbolic", "info");
        add(foreign && has("getown") && has("pkexec"), "获取所有权", "changes-prevent-symbolic", "owner");
    }
    let place = if background { "background" } else if files.iter().all(|f| f.is_dir) { "folder" } else { "file" };
    v.extend(scripts(&crate::config_dir().join("Thunar/actions"), place, dir, &paths));
    v
}

/// The user's own scripts, with the same header comments as in the Thunar extension.
fn scripts(from: &Path, place: &str, cwd: &Path, paths: &[PathBuf]) -> Vec<Action> {
    let mut names: Vec<String> = std::fs::read_dir(from).into_iter().flatten().flatten().filter_map(|e| e.file_name().into_string().ok()).filter(|n| !n.starts_with('.') && !n.ends_with('~')).collect();
    names.sort();
    let mut offered = None;
    names.into_iter().filter_map(|n| {
        let p = from.join(&n);
        if !crate::is_executable(&p) { return None; }
        let head = std::fs::read(&p).ok()?;
        let head = String::from_utf8_lossy(&head[..head.len().min(1022)]).into_owned();
        let words = |k: &str| head.lines().find_map(|l| l.strip_prefix(&format!("# {k}:"))).map(|w| w.split_whitespace().collect::<Vec<_>>());
        if !words("Show-On").unwrap_or_else(|| vec!["background"]).contains(&place) { return None; }
        if words("Needs").is_some_and(|w| w.iter().any(|x| crate::find_program(x).is_none())) { return None; }
        if let Some(w) = words("Clipboard") {
            let types = offered.get_or_insert_with(|| Command::new("timeout").args(["0.3", "wl-paste", "-l"]).output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default());
            if !types.lines().any(|t| w.iter().any(|x| t.starts_with(x))) { return None; }
        }
        let rest = n.trim_start_matches(|c: char| c.is_ascii_digit());
        let label = rest.strip_prefix('-').filter(|_| rest.len() < n.len()).unwrap_or(&n).to_owned();
        Some(Action { label, icon: "application-x-executable-symbolic", argv: std::iter::once(p).chain(paths.iter().cloned()).collect(), cwd: cwd.into() })
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn scripts_follow_their_header() {
        let t = tempfile::tempdir().unwrap();
        for (n, s) in [("2-乙", "#!/bin/sh\n# Show-On: file folder\n"), ("1-甲", "#!/bin/sh\n# Show-On: file\n# Needs: sh\n"), ("空白", "#!/bin/sh\n"), ("3-无", "#!/bin/sh\n# Show-On: file\n# Needs: no-such-program\n"), ("旧~", "#!/bin/sh\n# Show-On: file\n")] {
            let p = t.path().join(n);
            std::fs::write(&p, s).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let labels = |place| scripts(t.path(), place, Path::new("/"), &[]).into_iter().map(|a| a.label).collect::<Vec<_>>();
        assert_eq!(labels("file"), ["甲", "乙"]);
        assert_eq!(labels("folder"), ["乙"]);
        assert_eq!(labels("background"), ["空白"]);
    }
}

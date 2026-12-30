//! What can be said on the command line.

use std::ffi::OsString;
use std::os::unix::fs::MetadataExt;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use qingqi::lang::Tr;
use qingqi::window::Waker;

/// Packages give the exact one.
pub const VERSION: &str = match option_env!("BOWU_VERSION") { Some(v) => v, None => env!("CARGO_PKG_VERSION") };

const HELP: Tr = Tr("\
bowu, a fast file manager

Usage:
  bowu [OPTIONS] [LOCATION…]

A location can be a folder, a file (opens its folder and selects it), a file:// address, trash:///, recent:///,
or an address gvfs supports, such as smb://, sftp://, mtp:// or network:///.
Several locations open in a tab each. Without one, the tabs from last time are restored.

Options:
  -q, --quit     Close all bowu windows and remember their tabs. Windows with unfinished file operations ask first
  -h, --help     Show this help
  -V, --version  Show the version
  --             Take everything after it as a location, for names that start with -
", "\
bowu，极速文件管理器

用法：
  bowu [选项] [位置…]

位置可以是文件夹、文件（打开所在文件夹并选中它）、file:// 地址、trash:///、recent:///，
或 smb://、sftp://、mtp://、network:/// 等 gvfs 支持的地址。
给出多个位置时，每个位置各开一个标签页。不给位置时，恢复上次的标签页。

选项：
  -q, --quit     关闭所有 bowu 窗口，并记住标签页。还有文件操作没完成的窗口会先询问
  -h, --help     显示这份帮助
  -V, --version  显示版本
  --             后面的内容都当作位置，用于以 - 开头的名字
");

#[derive(Debug, PartialEq)]
pub enum Command { Open(Vec<OsString>), Help, Version, Quit, /** There's no such option. */ Unknown(String) }

pub fn parse(args: impl Iterator<Item = OsString>) -> Command {
    let (mut at, mut only) = (vec![], false);
    for a in args {
        match a.to_str() {
            _ if only => at.push(a),
            Some("--") => only = true,
            Some("-h" | "--help") => return Command::Help,
            Some("-V" | "--version") => return Command::Version,
            Some("-q" | "--quit") => return Command::Quit,
            _ if a.as_encoded_bytes().starts_with(b"-") => return Command::Unknown(a.to_string_lossy().into_owned()),
            _ => at.push(a),
        }
    }
    Command::Open(at)
}

/// The places to open, or what to exit with.
pub fn run() -> Result<Vec<OsString>, i32> {
    use std::io::Write;
    // Whoever reads this may stop early.
    let say = |s: &str| { std::io::stdout().write_all(s.as_bytes()).ok(); Err(0) };
    match parse(std::env::args_os().skip(1)) {
        Command::Open(v) => Ok(v),
        Command::Help => say(HELP.get()),
        Command::Version => say(&format!("bowu {}\n", VERSION)),
        Command::Quit => Err(quit()),
        Command::Unknown(a) => { eprintln!("bowu: {}", trf!("no such option: {a}\nSee bowu --help for how to use it.", "没有这个选项：{a}\n用 bowu --help 查看用法。")); Err(2) }
    }
}

/// This user's other windows. Choosers belong to the programs that asked, and the helpers end by themselves.
fn windows() -> Vec<i32> {
    let own = unsafe { libc::getuid() };
    std::fs::read_dir("/proc").into_iter().flatten().flatten().filter_map(|e| {
        let (pid, dir) = (e.file_name().to_str()?.parse::<i32>().ok()?, e.path());
        if pid == std::process::id() as i32 || e.metadata().ok()?.uid() != own || std::fs::read(dir.join("comm")).ok()? != b"bowu\n" { return None; }
        let args = std::fs::read(dir.join("cmdline")).ok()?;
        let first = args.split(|b| *b == 0).nth(1).unwrap_or_default();
        (!args.is_empty() && ![&b"--portal"[..], b"--choose", b"--pictures", b"--show"].contains(&first)).then_some(pid)
    }).collect()
}

/// The signal would end a program that doesn't expect it, and whatever it was copying.
fn listens(pid: i32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/status")).ok().and_then(|s| u64::from_str_radix(s.lines().find_map(|l| l.strip_prefix("SigCgt:"))?.trim(), 16).ok()).is_some_and(|m| m >> (libc::SIGUSR1 - 1) & 1 == 1)
}

fn quit() -> i32 {
    let (ask, deaf): (Vec<i32>, Vec<i32>) = windows().into_iter().partition(|p| listens(*p));
    for p in &ask { unsafe { libc::kill(*p, libc::SIGUSR1); } }
    let until = Instant::now() + Duration::from_secs(3);
    let mut left = ask;
    while !left.is_empty() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
        let open = windows();
        left.retain(|p| open.contains(p));
    }
    if !left.is_empty() { eprintln!("bowu: {}", count!(left.len(), "{n} window didn't close, it may have unfinished file operations.", "{n} windows didn't close, they may have unfinished file operations.", "{n} 个窗口没有关闭，可能还有文件操作没完成。", n = left.len())); }
    if !deaf.is_empty() { eprintln!("bowu: {}", count!(deaf.len(), "{n} window is an older version or still starting, please close it yourself.", "{n} windows are older versions or still starting, please close them yourself.", "{n} 个窗口是旧版本或正在启动，请手动关闭。", n = deaf.len())); }
    (!left.is_empty() || !deaf.is_empty()) as i32
}

static ASKED: AtomicBool = AtomicBool::new(false);
static ENDED: AtomicBool = AtomicBool::new(false);
static WAKER: OnceLock<Waker> = OnceLock::new();

/// From now on `bowu -q` can close this window, unless it's one to choose in. What's told to end tidies up first.
pub fn listen(w: Waker, chooser: bool) {
    extern "C" fn asked(n: libc::c_int) {
        // SAFETY: only an atomic and `write`, and errno is as it was.
        unsafe { let e = *libc::__errno_location(); if n == libc::SIGUSR1 { &ASKED } else { &ENDED }.store(true, Ordering::Relaxed); if let Some(w) = WAKER.get() { w.wake(); } *libc::__errno_location() = e; }
    }
    WAKER.set(w).ok();
    // SAFETY: an empty mask is all zeroes.
    unsafe {
        let mut a: libc::sigaction = std::mem::zeroed();
        (a.sa_sigaction, a.sa_flags) = (asked as *const () as usize, libc::SA_RESTART);
        if !chooser { libc::sigaction(libc::SIGUSR1, &a, std::ptr::null_mut()); }
        for n in [libc::SIGTERM, libc::SIGHUP, libc::SIGINT] {
            let mut old: libc::sigaction = std::mem::zeroed();
            // `nohup` and the like stay as they are.
            if libc::sigaction(n, std::ptr::null(), &mut old) == 0 && old.sa_sigaction != libc::SIG_IGN { libc::sigaction(n, &a, std::ptr::null_mut()); }
        }
    }
}
/// Whether `bowu -q` was run since the last time.
pub fn asked() -> bool { ASKED.swap(false, Ordering::Relaxed) }
/// Whether the system or a terminal wants the program to end.
pub fn ended() -> bool { ENDED.load(Ordering::Relaxed) }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn options_and_places() {
        let p = |v: &[&str]| parse(v.iter().map(OsString::from));
        assert_eq!(p(&[]), Command::Open(vec![]));
        assert_eq!(p(&["/a", "b c"]), Command::Open(vec!["/a".into(), "b c".into()]));
        assert_eq!(p(&["--", "-q"]), Command::Open(vec!["-q".into()]));
        assert_eq!((p(&["-h"]), p(&["-V"]), p(&["/a", "--quit"])), (Command::Help, Command::Version, Command::Quit));
        assert_eq!(p(&["--nope"]), Command::Unknown("--nope".into()));
    }
}

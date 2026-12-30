//! What the user sets by hand, in a file that's only ever read here. What the window remembers is in `prefs`.

use std::cell::RefCell;
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use qingqi::design::{self, Design};

/// In the folder for settings.
const FILE: &str = "bowu/design.conf";
/// Nobody writes more than this by hand, nor wants to be told of more mistakes.
const MOST: u64 = 64 << 10;
const TOLD: usize = 20;

/// A key, the least and the most it can be, what it's divided by, and where it goes. One with four numbers has four places.
type Key = (&'static str, f32, f32, f32, fn(&mut Design) -> &mut [f32]);
const KEYS: [Key; 9] = [
    ("corner-smoothing", 0.0, 1.0, 1.0, |d| std::slice::from_mut(&mut d.smoothing)),
    ("menu-open-ms", 0.0, 1000.0, 1000.0, |d| std::slice::from_mut(&mut d.open)),
    ("menu-open-scale", 0.5, 1.0, 1.0, |d| std::slice::from_mut(&mut d.open_from)),
    // Past 0 or 1 it would be larger than the room it has.
    ("menu-open-curve", 0.0, 1.0, 1.0, |d| &mut d.open_ease),
    ("menu-text-ms", 0.0, 1000.0, 1000.0, |d| std::slice::from_mut(&mut d.ink)),
    ("menu-text-from", 0.0, 1.0, 1.0, |d| std::slice::from_mut(&mut d.ink_from)),
    ("menu-close-ms", 0.0, 1000.0, 1000.0, |d| std::slice::from_mut(&mut d.close)),
    ("menu-close-scale", 0.5, 1.0, 1.0, |d| std::slice::from_mut(&mut d.close_to)),
    ("menu-background-opacity", 0.0, 1.0, 1.0, |d| std::slice::from_mut(&mut d.ground)),
];

/// Takes what `s` says into `d`. Says what's wrong with it, by line.
fn read(s: &str, d: &mut Design) -> Vec<(usize, String)> {
    let mut wrong = vec![];
    for (i, l) in s.trim_start_matches('\u{feff}').lines().enumerate() {
        let l = l.split('#').next().unwrap_or_default().trim();
        if l.is_empty() { continue; }
        let short = |s: &str| s.escape_debug().take(40).collect::<String>();
        let Some((k, v)) = l.split_once('=').map(|(k, v)| (k.trim(), v.trim())) else { wrong.push((i + 1, format!("应为“名称 = 值”：{}", short(l)))); continue };
        let Some((_, low, high, per, at)) = KEYS.iter().find(|x| x.0 == k) else { wrong.push((i + 1, format!("没有这一项：{}", short(k)))); continue };
        let to = at(d);
        let n: Option<Vec<f32>> = v.split_whitespace().map(|n| n.parse().ok().filter(|n| (*low..=*high).contains(n)).map(|n: f32| n / per)).collect();
        if let Some(n) = n.filter(|n| n.len() == to.len()) { to.copy_from_slice(&n); continue; }
        wrong.push((i + 1, format!("{k} 应为 {}{low} 到 {high} 之间的数字，已使用默认值", if to.len() > 1 { format!("{} 个 ", to.len()) } else { String::new() })));
        to.copy_from_slice(at(&mut Design::default()));
    }
    wrong
}

/// What's in it, and what's wrong with it as a whole. Nothing is if there's none.
fn text(p: &Path) -> (String, Option<String>) {
    // Something that isn't a file could keep the window waiting.
    let f = match std::fs::File::options().read(true).custom_flags(libc::O_NONBLOCK).open(p) { Ok(f) => f, Err(e) => return (String::new(), (e.kind() != ErrorKind::NotFound).then(|| e.to_string())) };
    if !f.metadata().is_ok_and(|m| m.is_file()) { return (String::new(), Some("不是文件".into())); }
    let mut v = vec![];
    if let Err(e) = f.take(MOST + 1).read_to_end(&mut v) { return (String::new(), Some(e.to_string())); }
    let long = v.len() as u64 > MOST;
    // The last line may have been cut in two.
    if long { v.truncate(v[..MOST as usize].iter().rposition(|b| *b == b'\n').unwrap_or(0)); }
    (String::from_utf8_lossy(&v).into_owned(), long.then(|| "超过 64 KiB，后面的内容已忽略".into()))
}

/// The folders it leads to, if it's only a link. Changes there aren't heard of in its own.
pub fn elsewhere() -> Vec<PathBuf> { along(qingqi::config_dir().join(FILE)) }
fn along(mut p: PathBuf) -> Vec<PathBuf> {
    let mut v = vec![];
    // No system follows more links than that.
    for _ in 0..40 {
        let Ok(to) = p.read_link() else { break };
        p = p.parent().unwrap_or(&p).join(to);
        // What isn't there yet comes to the nearest folder that is. Any other trouble may be a dead server's, which isn't asked twice.
        for d in p.ancestors().skip(1) {
            match d.metadata() { Ok(m) if m.is_dir() => { v.push(d.to_owned()); break; } Ok(_) => {} Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {} Err(_) => return v }
        }
    }
    v
}

/// Draws as the file says from now on. It's fine to ask again whenever it may have changed.
pub fn load() {
    thread_local! { static LAST: RefCell<Option<(String, Option<String>)>> = const { RefCell::new(None) }; }
    let p = qingqi::config_dir().join(FILE);
    let now = text(&p);
    if LAST.with_borrow(|l| l.as_ref() == Some(&now)) { return; }
    let mut d = Design::default();
    let wrong = read(&now.0, &mut d);
    design::set(d);
    // Nobody has to listen.
    let mut err = std::io::stderr().lock();
    if let Some(e) = &now.1 { writeln!(err, "bowu: {}: {e}", p.display()).ok(); }
    for (l, e) in wrong.iter().take(TOLD) { writeln!(err, "bowu: {}:{l}: {e}", p.display()).ok(); }
    LAST.set(Some(now));
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Nothing that can be set is as it is by default.
    fn odd() -> Design { Design { smoothing: 0.9, open: 0.9, open_from: 0.6, open_ease: [0.9, 0.1, 0.9, 0.1], ink: 0.9, ink_from: 0.9, close: 0.9, close_to: 0.6, ground: 0.6, ..Default::default() } }
    fn of(s: &str) -> (Design, Vec<usize>) { let mut d = Design::default(); let w = read(s, &mut d); (d, w.into_iter().map(|w| w.0).collect()) }

    #[test]
    fn the_example_says_the_defaults() {
        let s = include_str!("../../../data/design.conf");
        // As it is it changes nothing.
        assert_eq!(of(s), (Design::default(), vec![]));
        let on: Vec<_> = s.lines().filter_map(|l| l.strip_prefix('#')).filter(|l| !l.starts_with(' ')).collect();
        assert_eq!(on.iter().map(|l| l.split(" = ").next().unwrap()).collect::<Vec<_>>(), KEYS.map(|k| k.0));
        let mut d = odd();
        assert_eq!((read(&on.join("\n"), &mut d), d), (vec![], Design::default()));
        // The ranges it names are the real ones.
        for (k, low, high, ..) in KEYS { let up = s.split_once(&format!("#{k} = ")).unwrap().0.rsplit("\n\n").next().unwrap(); assert!(up.contains(&format!("{low} 到 {high}")), "{k}"); }
    }
    #[test]
    fn each_key_stands_on_its_own() {
        let base = Design::default();
        assert_eq!(of("corner-smoothing=0\r\nmenu-open-ms = 200 # slow\r\n\r\n#menu-close-ms = 5\r\n"), (Design { smoothing: 0.0, open: 0.2, ..base }, vec![]));
        assert_eq!(of("\u{feff}menu-open-curve = 0  0.5\t1 1\nwhat = 1\nmenu-close-ms\nmenu-text-from = x\nmenu-close-scale = 0.5"), (Design { open_ease: [0.0, 0.5, 1.0, 1.0], close_to: 0.5, ..base }, vec![2, 3, 4]));
        // A mistake doesn't leave what came before it.
        assert_eq!(of("menu-open-ms = 300\nmenu-open-ms = fast\nmenu-text-ms = 0"), (Design { ink: 0.0, ..base }, vec![2]));
        assert_eq!(of("menu-open-curve = 0 0 1\nmenu-open-curve = 0 0 1 1 1\nmenu-open-curve = 0 0 1 1.1\nmenu-open-ms = 1 2\nmenu-open-ms =\n= 3\n=\nMenu-Open-Ms = 4"), (base, (1..=8).collect()));
    }
    #[test]
    fn only_numbers_in_range_count() {
        for (k, low, high, per, at) in KEYS {
            let n = at(&mut Design::default()).len();
            let try_ = |v: &str| { let mut d = odd(); let w = read(&format!("{k} = {}", vec![v; n].join(" ")), &mut d); (at(&mut d).to_vec(), w.len()) };
            for v in [low, high] { assert_eq!(try_(&v.to_string()), (vec![v / per; n], 0), "{k} {v}"); }
            for v in ["NaN", "nan", "inf", "-inf", "infinity", "1e99", "-1e99", "-0.001", "1000.1", "0x1", "1,5", "½"] { assert_eq!(try_(v), (at(&mut Design::default()).to_vec(), 1), "{k} {v}"); }
        }
    }
    #[test]
    fn links_are_followed_to_where_they_lead() {
        use std::os::unix::fs::symlink;
        let dir = std::env::temp_dir().join(format!("bowu-links-{}", std::process::id()));
        for d in ["a", "b", "c"] { std::fs::create_dir_all(dir.join(d)).unwrap(); }
        let look = |n: &str| along(dir.join(n)).iter().map(|d| d.canonicalize().unwrap().strip_prefix(dir.canonicalize().unwrap()).unwrap().display().to_string()).collect::<Vec<_>>();
        std::fs::write(dir.join("c/f"), "").unwrap();
        symlink("../b/f", dir.join("a/f")).unwrap();
        // It isn't there yet, and then it's a link itself.
        assert_eq!(look("a/f"), ["b"]);
        symlink(dir.join("c/f"), dir.join("b/f")).unwrap();
        assert_eq!((look("a/f"), look("c/f"), look("c/none")), (vec!["b".into(), "c".into()], vec![], vec![]));
        symlink(dir.join("c/no/where/f"), dir.join("a/g")).unwrap();
        assert_eq!(look("a/g"), ["c"]);
        symlink("h", dir.join("a/h")).unwrap();
        assert_eq!(look("a/h").len(), 40);
        std::fs::remove_dir_all(&dir).unwrap();
    }
    #[test]
    fn whatever_is_in_its_place_is_survived() {
        let dir = std::env::temp_dir().join(format!("bowu-config-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("f");
        assert_eq!(text(&p), (String::new(), None));
        std::fs::create_dir(&p).unwrap();
        assert!(text(&p).1.is_some());
        std::fs::remove_dir(&p).unwrap();
        for (v, there) in [(&b""[..], ""), (b"corner-smoothing = 0\xff\n", "corner-smoothing = 0\u{fffd}\n"), (b"\0\0", "\0\0")] { std::fs::write(&p, v).unwrap(); assert_eq!(text(&p), (there.into(), None)); of(there); }
        std::fs::write(&p, "corner-smoothing = 0\n".repeat(1 << 20)).unwrap();
        let (s, e) = text(&p);
        assert!(s.len() as u64 <= MOST && s.ends_with(" = 0") && e.is_some());
        std::fs::write(&p, vec![b'x'; 1 << 20]).unwrap();
        assert_eq!(text(&p).0, "");
        for odd in ["/dev/zero", "/dev/tty", "/proc/self/mem"] { std::fs::remove_file(&p).ok(); std::os::unix::fs::symlink(odd, &p).unwrap(); let (s, e) = text(&p); assert!(s.is_empty() && e.is_some(), "{odd}"); }
        std::fs::remove_file(&p).unwrap();
        assert!(std::process::Command::new("mkfifo").arg(&p).status().unwrap().success());
        assert!(text(&p).1.is_some());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

//! What the context menu can do with files besides moving them around.

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, PoisonError};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::Duration;

use crate::find_program;
use crate::list::Entry;
use crate::ops::{self, Progress, Report};
use crate::process::{self, TempDir};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool { Terminal, CopyPath, Code, Winc, Png, Upscale, Gif, Compress, Info, Own }

pub fn writable(d: &Path) -> bool { rustix::fs::access(d, rustix::fs::Access::WRITE_OK | rustix::fs::Access::EXEC_OK).is_ok() }

/// What applies to the selected `files`, or to the open folder when there are none.
pub fn offers(files: &[Entry]) -> Vec<(Tool, &'static str, &'static str)> {
    let is = |t: &str| !files.is_empty() && files.iter().all(|f| f.mime.starts_with(t));
    let folders = files.iter().all(|f| f.is_dir);
    let place = files.iter().all(|f| f.path.parent().is_some_and(writable));
    let png = is("image/") && files.iter().all(|f| f.mime != "image/png" && f.mime != "image/apng" && !["eps", "cgm", "xfig"].iter().any(|t| f.mime.ends_with(t)));
    let has = |p: &str| find_program(p).is_some();
    let mut v = vec![];
    let mut add = |on: bool, t, label, icon| if on { v.push((t, label, icon)); };
    add(folders && files.len() <= 1 && terminal().is_some(), Tool::Terminal, "在此处打开终端", "utilities-terminal-symbolic");
    add(true, Tool::CopyPath, "复制路径", "copy-path-symbolic");
    add(folders && has("code"), Tool::Code, "在此处打开 VSCode", "format-text-code-symbolic");
    add(folders && has("winc"), Tool::Winc, "在此处打开 Winc", "winc-symbolic");
    add(png && place && has("magick"), Tool::Png, "图片转 PNG", "image-x-generic-symbolic");
    add(files.iter().all(|f| STILL.contains(&f.mime)) && !files.is_empty() && place && has("realesrgan-ncnn-vulkan") && has("magick"), Tool::Upscale, "超分辨率", "view-fullscreen-symbolic");
    let video = is("video/");
    add(video && place && has("ffmpeg"), Tool::Gif, "视频转 GIF", "video-x-generic-symbolic");
    add(video && place && has("ffmpeg"), Tool::Compress, "压缩视频", "view-restore-symbolic");
    add(files.len() == 1 && (video || is("audio/")) && has("ffprobe"), Tool::Info, "多媒体信息", "dialog-information-symbolic");
    add(!files.is_empty() && foreign(files) && has("pkexec"), Tool::Own, "获取所有权", "changes-prevent-symbolic");
    v
}

// Terminal

fn terminal() -> Option<PathBuf> {
    let own = std::env::var("TERMINAL").ok().filter(|t| !t.is_empty());
    // xdg-terminal-exec follows the terminal chosen for the desktop.
    std::iter::once("xdg-terminal-exec").chain(own.as_deref()).chain(["kitty", "foot", "ghostty", "alacritty", "wezterm", "konsole", "gnome-terminal", "xfce4-terminal", "xterm"]).find_map(find_program)
}
pub fn open_terminal(dir: &Path) -> Result<(), String> {
    let t = terminal().ok_or("没有找到终端程序")?;
    let mut c = Command::new(&t);
    c.current_dir(dir);
    // A terminal that's already running may ignore the folder it's started from, so name it.
    let mut arg = std::ffi::OsString::from(match t.file_name().and_then(|n| n.to_str()) { Some("xdg-terminal-exec") => "--dir=", Some("ghostty" | "gnome-terminal" | "xfce4-terminal") => "--working-directory=", _ => "" });
    if !arg.is_empty() { arg.push(dir); c.arg(arg); }
    crate::apps::spawn(&mut c)
}

// Pictures and video

/// Which pictures ImageMagick may read, by where it says so inside. Left to find out itself, it would run whatever is in there,
/// so that PostScript named .png starts Ghostscript. Nothing that ends up there is listed.
const KINDS: [(usize, &[u8], &str); 80] = [
    (0, b"\x89PNG\r\n\x1a\n", "png"), (0, b"\xff\xd8\xff", "jpeg"), (8, b"WEBP", "webp"), (0, b"GIF8", "gif"),
    (4, b"ftypavif", "avif"), (4, b"ftypavis", "avif"), (4, b"ftypavci", "avci"), (4, b"ftypheic", "heic"), (4, b"ftypheix", "heic"), (4, b"ftyphevc", "heic"), (4, b"ftypheim", "heic"), (4, b"ftypheis", "heic"), (4, b"ftyphevm", "heic"), (4, b"ftyphevs", "heic"), (4, b"ftypmif1", "heic"), (4, b"ftypmsf1", "heic"),
    (0, b"\0\0\0\x0cJXL \r\n\x87\n", "jxl"), (0, b"\xff\x0a", "jxl"), (0, b"BM", "bmp"), (0, b"BA", "bmp"), (0, b"CI", "bmp"), (0, b"CP", "bmp"), (0, b"IC", "bmp"), (0, b"PT", "bmp"),
    // Raw photos first, as some of them begin like a TIFF. Canon's CR2 goes as one: that gives the finished picture in there.
    (4, b"ftypcrx ", "cr3"), (0, b"II\x1a\0\0\0HEAPCCDR", "crw"), (0, b"\0MRM", "mrw"), (0, b"IIRO\x08\0\0\0", "orf"), (0, b"FUJIFILMCCD-RAW ", "raf"), (0, b"IIU\0\x18\0\0\0", "rw2"), (0, b"IIU\0\x08\0\0\0", "raw"), (0, b"MM\0*\0\0\0\x12APPLEDNG", "raw"),
    (0, b"II*\0", "tiff"), (0, b"MM\0*", "tiff"), (0, b"II+\0\x08\0\0\0", "tiff64"), (0, b"MM\0+\0\x08\0\0", "tiff64"),
    (1, b"?xml", "svg"), (1, b"?XML", "svg"), (1, b"svg", "svg"), (1, b"SVG", "svg"),
    (0, b"8BPS", "psd"), (0, b"8BPB", "psb"), (0, b"gimp xcf", "xcf"), (0, b"\0\0\0\x0cjP  \r\n\x87\n", "jp2"), (0, b"\xff\x4f\xff\x51", "j2k"), (0, b"\r\n\x87\n", "jpc"),
    (0, b"v/1\x01", "exr"), (0, b"#?RADIANCE", "hdr"), (0, b"#?RGBE", "hdr"), (0, b"DDS ", "dds"), (0, b"qoif", "qoi"), (0, b"farbfeld", "farbfeld"),
    (0, b"P1", "pbm"), (0, b"P4", "pbm"), (0, b"P2", "pgm"), (0, b"P5", "pgm"), (0, b"P3", "ppm"), (0, b"P6", "ppm"), (0, b"P7", "pam"), (0, b"PF", "pfm"), (0, b"Pf", "pfm"), (0, b"PH", "phm"), (0, b"Ph", "phm"),
    (0, b"\n\x02", "pcx"), (0, b"\n\x05", "pcx"), (0, b"\x01\xda", "sgi"), (0, b"\x59\xa6\x6a\x95", "sun"), (0, b"R\xcc", "rle"), (0, b"#define", "xbm"), (1, b"* XPM *", "xpm"),
    (0, b"SDPX", "dpx"), (0, b"XPDS", "dpx"), (0, b"\x80\x2a\x5f\xd7", "cin"), (0, b"SIMPLE", "fits"), (0, b"\xab\x01", "viff"), (0, b"\x8bJNG\r\n\x1a\n", "jng"), (0, b"\x8aMNG\r\n\x1a\n", "mng"), (0, b"AT&TFORM", "djvu"), (2048, b"PCD_", "pcd"), (8, b"ILBM", "ilbm"),
];

/// What a picture really is, whatever its name says.
fn kind(f: &File) -> Result<&'static str, String> {
    let mut b = [0; 2052];
    let n = f.read_at(&mut b, 0).map_err(plain)?;
    KINDS.iter().find(|(at, m, _)| b[..n].get(*at..).is_some_and(|b| b.starts_with(m))).map(|k| k.2).ok_or("无法读取图片".into())
}

const SRGB: &[u8] = include_bytes!("srgb.icc");
/// Tells ImageMagick to turn the colours into sRGB, by the picture's own profile if it has one. That can't go with what they become.
fn to_srgb(icc: &str) -> Vec<&str> { vec!["-intent", "relative", "-profile", icc, "-colorspace", "sRGB", "+profile", "icc"] }

/// A file that's nowhere on the disk.
fn in_memory(b: &[u8]) -> io::Result<File> {
    let mut f = File::from(rustix::fs::memfd_create("bowu", rustix::fs::MemfdFlags::CLOEXEC)?);
    f.write_all(b)?;
    Ok(f)
}

/// What's in a packed picture, like .svgz, or the file as it is. ImageMagick would unpack it too, and then run whatever comes out.
fn unpacked(f: File, most: u64) -> Result<File, String> {
    let mut b = [0; 3];
    let n = f.read_at(&mut b, 0).map_err(plain)?;
    if !b[..n].starts_with(b"\x1f\x8b") && &b[..n] != b"BZh" { return Ok(f); }
    // Each unpacks one layer and starts nothing for what's in there.
    let mut c = Command::new(if b[0] == 0x1f { "gzip" } else { "bzip2" });
    c.arg("-dc");
    process::die_with_us(&mut c);
    let mut c = c.stdin(f).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|_| "无法读取图片")?;
    let r = in_memory(b"").and_then(|mut to| Ok((io::copy(&mut c.stdout.take().unwrap().take(most + 1), &mut to)?, to)));
    // A few bytes can unpack to any number of them.
    let whole = r.as_ref().is_ok_and(|r| r.0 <= most);
    if !whole { c.kill().ok(); }
    let ok = c.wait().is_ok_and(|s| s.success());
    let (_, to) = r.map_err(plain)?;
    if !whole { Err("图片太大".into()) } else if ok { Ok(to) } else { Err("无法读取图片".into()) }
}

/// An open file for ImageMagick, which could read something into the file's own name. It stays readable when that's deleted.
fn named(kind: &str, f: &File) -> String { format!("{kind}:/proc/{}/fd/{}", std::process::id(), f.as_raw_fd()) }

/// Why something couldn't be read or written, in a few words.
fn plain(e: io::Error) -> String {
    use io::ErrorKind::*;
    match e.kind() {
        StorageFull | QuotaExceeded => "磁盘空间不足", PermissionDenied | ReadOnlyFilesystem => "没有权限", InvalidFilename => "文件名太长", NotFound => "文件不存在",
        // Those are our own words.
        _ if e.get_ref().is_some() => return e.to_string(),
        _ => "读写失败",
    }.into()
}

/// The first frame of each picture as a PNG beside it, a few at a time.
pub fn to_png(files: &[PathBuf], p: &Progress) -> Report {
    p.total.store(files.len() as u64, Relaxed);
    let (next, r) = (AtomicUsize::new(0), Mutex::new(Report::default()));
    let one = |f: &PathBuf| -> Result<PathBuf, String> {
        let input = unpacked(File::open(f).map_err(plain)?, 256 << 20)?;
        let from = named(kind(&input)?, &input);
        let first = format!("{from}[0]");
        let colours = Command::new("magick").args(["identify", "-ping", "-format", "%[colorspace]", &first]).stdin(Stdio::null()).output().map_err(plain)?.stdout;
        // Colours for print, and greys with a profile of their own, become what the screen shows. Others keep their profile.
        let srgb = if [&b"CMYK"[..], b"Gray"].contains(&&colours[..]) { Some(in_memory(SRGB).map_err(plain)?) } else { None };
        let icc = srgb.as_ref().map(|f| named("icc", f));
        let turn = icc.as_ref().map_or(vec![], |i| to_srgb(i));
        // PNG has no rotation tag, so turn the picture itself.
        let o = Command::new("magick").args(["-background", "none", &from, "-delete", "1--1", "-auto-orient"]).args(turn).arg("png:-").stdin(Stdio::null()).output().map_err(|e| e.to_string())?;
        if !o.status.success() || o.stdout.is_empty() { return Err("转换失败".into()); }
        ops::save_new(f.parent().unwrap_or(Path::new("/")), &format!("{}.png", stem(f)), &o.stdout).map_err(plain)
    };
    std::thread::scope(|s| for _ in 0..files.len().min(4) {
        s.spawn(|| while !p.cancel.load(Relaxed) && let Some(f) = files.get(next.fetch_add(1, Relaxed)) {
            let x = one(f);
            let mut r = r.lock().unwrap();
            match x { Ok(to) => r.made.push((f.clone(), to)), Err(e) => r.errors.push(format!("{}：{e}", f.display())) }
            p.done.fetch_add(1, Relaxed);
        });
    });
    r.into_inner().unwrap()
}

fn stem(f: &Path) -> String { f.file_stem().unwrap_or_default().to_string_lossy().into_owned() }

fn ffmpeg() -> Command { let mut c = Command::new("ffmpeg"); c.args(["-hide_banner", "-v", "error", "-nostats", "-progress", "pipe:1", "-y"]); c }

/// Runs ffmpeg, moving the bar from `from` to `to`, in thousandths of one file.
fn encode(c: &mut Command, seconds: f64, base: u64, from: f64, to: f64, p: &Progress) -> Result<(), String> {
    let line = |l: &str| if let Some(t) = l.strip_prefix("out_time_us=").and_then(|t| t.parse::<f64>().ok()) && seconds > 0.0 {
        p.done.store(base + (from + (to - from) * (t / 1e6 / seconds).clamp(0.0, 1.0)) as u64, Relaxed);
    };
    let (ok, out) = process::run(c, "", p, |_| {}, line).map_err(|e| e.to_string())?;
    if ok { return Ok(()); }
    let e: Vec<&str> = out.lines().filter(|l| !l.trim().is_empty() && !l.split_once('=').is_some_and(|(k, _)| k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))).collect();
    Err(e.iter().take(3).copied().collect::<Vec<_>>().join("\n"))
}

/// Makes one file from each, named like it with another `ending`, in a folder that's cleaned up whatever happens.
fn each(files: &[PathBuf], ending: &str, p: &Progress, make: impl Fn(&Path, &Path, u64) -> Result<PathBuf, String>) -> Report {
    p.total.store(files.len() as u64 * 1000, Relaxed);
    let mut r = Report::default();
    for (i, f) in files.iter().enumerate() {
        let base = i as u64 * 1000;
        p.done.store(base, Relaxed);
        let (dir, name) = (f.parent().unwrap_or(Path::new("/")), format!("{}{ending}", stem(f)));
        let x = ops::free_name(dir, &name).and_then(|()| TempDir::new(dir)).map_err(plain).and_then(|t| {
            let from = make(f, t.path(), base)?;
            crate::disk::written(&from, p).and_then(|()| ops::place(&from, dir, &name)).map_err(plain)
        });
        // Cancelled too late for this one, it's there and counts.
        let stop = p.cancel.load(Relaxed);
        match x { Ok(to) => r.made.push((f.clone(), to)), Err(_) if stop => { r.cancelled = true; break; } Err(e) => r.errors.push(format!("{}：{e}", f.file_name().unwrap_or_default().to_string_lossy())) }
        if stop { r.cancelled = i + 1 < files.len(); break; }
    }
    r
}

fn seconds(f: &Path) -> f64 { probe(f).map_or(0.0, |i| i.seconds) }

/// Name, width, frames a second and colours. GIF barely compresses, so these decide its size.
pub const GIFS: [(&str, u32, u32, u32); 3] = [("小", 360, 10, 128), ("标准", 480, 15, 128), ("清晰", 720, 25, 256)];

pub fn to_gif(files: &[PathBuf], (_, width, fps, colours): (&str, u32, u32, u32), p: &Progress) -> Report {
    each(files, ".gif", p, |f, tmp, base| {
        let seconds = seconds(f);
        let scale = format!("fps=min({fps}\\,source_fps),scale=min({width}\\,iw):-1:flags=lanczos");
        let (palette, out) = (tmp.join("palette.png"), tmp.join("out.gif"));
        // Finding the colours first and drawing in a second run needs little memory however long the video is.
        encode(ffmpeg().arg("-i").arg(f).args(["-vf", &format!("{scale},palettegen=max_colors={colours}:stats_mode=diff"), "-frames:v", "1", "-update", "1"]).arg(&palette), seconds, base, 0.0, 400.0, p)?;
        encode(ffmpeg().arg("-i").arg(f).arg("-i").arg(&palette).args(["-lavfi", &format!("{scale}[v];[v][1:v]paletteuse=dither=bayer:bayer_scale=5:diff_mode=rectangle")]).arg(&out), seconds, base, 400.0, 1000.0, p)?;
        Ok(out)
    })
}

/// Names and quality numbers for "compress video"; higher is smaller.
pub const LEVELS: [(&str, u8); 3] = [("清晰", 26), ("均衡", 30), ("体积最小", 35)];

fn vaapi() -> Option<PathBuf> {
    fs::read_dir("/sys/class/drm").ok()?.flatten().filter(|e| e.file_name().to_string_lossy().starts_with("renderD")).find(|e| {
        fs::read_link(e.path().join("device/driver")).is_ok_and(|d| d.file_name().is_some_and(|n| ["amdgpu", "i915", "xe"].iter().any(|x| n == *x)))
    }).map(|e| Path::new("/dev/dri").join(e.file_name()))
}

/// H.264 in MP4, which plays everywhere. Uses the first graphics card that can, or else the processor.
pub fn compress(files: &[PathBuf], level: u8, p: &Progress) -> Report {
    each(files, "_compressed.mp4", p, |f, tmp, base| {
        let seconds = seconds(f);
        let out = tmp.join("out.mp4");
        let q = level.to_string();
        const EVEN: &str = "scale=trunc(iw/2)*2:trunc(ih/2)*2";
        let gpu = vaapi();
        let mut last = Err("没有可用的编码器".into());
        for how in 0..3 {
            let mut c = ffmpeg();
            match (how, &gpu) {
                (0, _) if Path::new("/dev/nvidia0").exists() => { c.arg("-i").arg(f).args(["-vf", EVEN, "-c:v", "h264_nvenc", "-preset", "p5", "-cq", &q, "-b:v", "0", "-pix_fmt", "yuv420p"]); }
                (1, Some(d)) => { c.arg("-vaapi_device").arg(d).arg("-i").arg(f).args(["-vf", &format!("{EVEN},format=nv12,hwupload"), "-c:v", "h264_vaapi", "-qp", &q]); }
                (2, _) => { c.arg("-i").arg(f).args(["-vf", EVEN, "-c:v", "libx264", "-preset", "medium", "-crf", &q, "-pix_fmt", "yuv420p"]); }
                _ => continue,
            }
            c.args(["-map", "0:v:0", "-map", "0:a?", "-c:a", "aac", "-b:a", "128k", "-movflags", "+faststart"]).arg(&out);
            last = encode(&mut c, seconds, base, 0.0, 1000.0, p);
            if last.is_ok() || p.cancel.load(Relaxed) { break; }
        }
        last?;
        let (new, old) = (out.metadata().map_or(0, |m| m.len()), f.metadata().map_or(0, |m| m.len()));
        if new >= old { return Err(format!("压缩后没有变小（{} → {}），未保留", crate::human_size(old), crate::human_size(new))); }
        Ok(out)
    })
}

/// Pictures that are one still image made of pixels.
const STILL: [&str; 9] = ["image/jpeg", "image/png", "image/webp", "image/heif", "image/heic", "image/avif", "image/jxl", "image/bmp", "image/tiff"];

/// Name, model and factor for "super resolution".
pub const SCALES: [(&str, &str, u32); 4] = [("照片 2 倍", "realesrgan-x4plus", 2), ("照片 4 倍", "realesrgan-x4plus", 4), ("插画 2 倍", "realesrgan-x4plus-anime", 2), ("插画 4 倍", "realesrgan-x4plus-anime", 4)];

/// The most pixels a picture may have, about what a camera makes. That's minutes and 4 GB of memory, and not much more fits the 2 GB the backend can count.
const MOST: u64 = 27_000_000;

/// A place in the line of enlargements, given up when dropped.
struct Turn(u64);
static LINE: Mutex<(u64, Vec<u64>)> = Mutex::new((0, vec![]));
impl Turn {
    fn take() -> Turn {
        let mut l = LINE.lock().unwrap_or_else(PoisonError::into_inner);
        l.0 += 1;
        let n = l.0;
        l.1.push(n);
        Turn(n)
    }
    fn now(&self) -> bool { LINE.lock().unwrap_or_else(PoisonError::into_inner).1.first() == Some(&self.0) }
}
impl Drop for Turn { fn drop(&mut self) { LINE.lock().unwrap_or_else(PoisonError::into_inner).1.retain(|n| *n != self.0); } }

/// Draws each picture larger, as a PNG beside it.
pub fn upscale(files: &[PathBuf], how: (&str, &str, u32), p: &Progress) -> Report { enlarge(files, how, "realesrgan-ncnn-vulkan", p) }
fn enlarge(files: &[PathBuf], (_, model, by): (&str, &str, u32), backend: &str, p: &Progress) -> Report {
    // One at a time, as each takes all of the graphics card and much memory. The total is what makes a waiting one show as at the start.
    p.total.store(files.len() as u64 * 1000, Relaxed);
    let turn = Turn::take();
    while !turn.now() {
        if p.cancel.load(Relaxed) { return Report { cancelled: true, ..Report::default() }; }
        std::thread::sleep(Duration::from_millis(100));
    }
    each(files, &format!("_{by}x.png"), p, |f, tmp, base| {
        let bar = |n: f64| p.done.store(base + n as u64, Relaxed);
        // Working in there with plain names, no path can be taken for an option or a pattern, or show up in what's printed.
        let run = |program: &str, args: &[&str], line: &(dyn Fn(&str) + Sync)| process::run(Command::new(program).current_dir(tmp).env("MAGICK_TEMPORARY_PATH", ".").args(args), "", p, |_| {}, line).map_err(|_| "处理失败".to_owned());
        let space = || crate::free_space(tmp).map_or(u64::MAX, |s| s.0);
        // Whatever stops for want of space leaves next to none.
        let failed = |why: &str| if space() < 16 << 20 { "磁盘空间不足".into() } else { why.to_owned() };
        let open = File::open(f).map_err(plain)?;
        let kind = kind(&open).ok().filter(|k| ["png", "jpeg", "webp", "avif", "heic", "jxl", "bmp", "tiff", "tiff64"].contains(k)).ok_or("无法读取图片")?;
        let from = named(kind, &open);
        let (_, about) = run("magick", &["identify", "-ping", "-format", "%w %h %n %A %[colorspace]\n", &from], &|_| {})?;
        let about: Vec<&str> = about.lines().next().unwrap_or("").split(' ').collect();
        let &[w, h, frames, alpha, colours] = &about[..] else { return Err("无法读取图片".into()) };
        let (Ok(w), Ok(h)) = (w.parse::<u64>(), h.parse::<u64>()) else { return Err("无法读取图片".into()) };
        if kind == "webp" && frames != "1" { return Err("不支持动态图片".into()); }
        if w * h > MOST { return Err("图片太大".into()); }
        // No more channels than needed. A TIFF doesn't tell before it's read.
        let clear = alpha != "Undefined" || kind.starts_with("tiff");
        let to = if clear { "PNG32" } else { "PNG24" };
        // ImageMagick keeps the large picture, the small one and one between, at 4 bytes a channel. What's over the limit goes to a file in there.
        let needs = w * h * 28 * if clear { 16 } else { 12 };
        let share = || { let limit = available() / 2; (limit, if by != 4 && needs > limit { needs } else { 0 }) };
        let (limit, over) = share();
        // PNGs of photos take about 2 bytes a pixel; noise can take more, and then it stops half-way. The last one is there twice for a moment if it has a colour profile.
        let files = w * h * if by == 4 { 4 + 32 + 32 } else { 4 + 32 + 8 + 8 };
        if space() < files + over { return Err("磁盘空间不足".into()); }
        let mut args = vec!["-limit".into(), "memory".into(), limit.to_string(), format!("{from}[0]"), "-auto-orient".into()];
        // Its own profile says what the colours are, and it can't go with the RGB they become.
        if colours != "sRGB" {
            fs::write(tmp.join("srgb.icc"), SRGB).map_err(plain)?;
            args.extend(to_srgb("icc:srgb.icc").into_iter().map(Into::into));
        }
        // Upright, as PNG has no rotation tag.
        args.extend(["-depth".into(), "8".into(), format!("{to}:in.png")]);
        let (ok, _) = run("magick", &args.iter().map(String::as_str).collect::<Vec<_>>(), &|_| {})?;
        let Some((w, h)) = png_size(&tmp.join("in.png")).filter(|_| ok) else { return Err(failed("无法读取图片")) };
        bar(20.0);
        // The backend takes the graphics card down with a side this short, and there's nothing to see in there anyway.
        let tiny = w.min(h) <= 10;
        if !tiny {
            // These models only know 4: asked for 2, the tiles end up in the wrong places.
            let (ok, said) = run(backend, &["-i", "in.png", "-o", "big.png", "-n", model, "-s", "4"], &|l| if let Some(n) = l.trim().strip_suffix('%').and_then(|n| n.parse::<f64>().ok()) { bar(20.0 + 9.3 * n.clamp(0.0, 100.0)); })?;
            // It also ends well after drawing nothing at all.
            if !ok || said.contains("failed") || png_size(&tmp.join("big.png")) != Some((w * 4, h * 4)) {
                return Err(failed(if said.contains("invalid gpu") { "没有可用的显卡" } else if said.contains("vkAllocateMemory failed") { "显存不足" } else { "处理失败" }));
            }
        }
        bar(950.0);
        let mut out = "big.png";
        if by != 4 || tiny {
            // Minutes may have passed, and other programs taken their part.
            let (limit, over) = share();
            if !tiny && space() < over { return Err("磁盘空间不足".into()); }
            let (w, h) = (w * by, h * by);
            let (ok, _) = run("magick", &["-limit", "memory", &limit.to_string(), if tiny { "png:in.png" } else { "png:big.png" }, "-filter", "Lanczos", "-resize", &format!("{w}x{h}!"), "-quality", "45", "-define", "png:exclude-chunks=all", &format!("{to}:small.png")], &|_| {})?;
            if !ok || png_size(&tmp.join("small.png")) != Some((w, h)) { return Err(failed("处理失败")); }
            out = "small.png";
        }
        same_colours(&tmp.join("in.png"), tmp.join(out)).map_err(plain)
    })
}

/// How much memory programs can still take, in bytes.
fn available() -> u64 {
    let s = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    s.lines().find_map(|l| l.strip_prefix("MemAvailable:")?.trim().strip_suffix(" kB")?.parse::<u64>().ok()).map_or(2 << 30, |k| k << 10)
}

/// Width and height of a PNG that's all there.
fn png_size(f: &Path) -> Option<(u32, u32)> {
    let mut f = File::open(f).ok()?;
    let (mut a, mut z) = ([0; 24], [0; 8]);
    f.read_exact(&mut a).ok()?;
    f.seek(SeekFrom::End(-8)).ok()?;
    f.read_exact(&mut z).ok()?;
    let n = |i: usize| u32::from_be_bytes(a[i..i + 4].try_into().unwrap());
    (a.starts_with(b"\x89PNG\r\n\x1a\n") && z.starts_with(b"IEND")).then(|| (n(16), n(20)))
}

/// Gives one PNG the colour profile of another, if that has one. Much quicker than having ImageMagick draw it again.
fn same_colours(from: &Path, to: PathBuf) -> io::Result<PathBuf> {
    // After the signature and the size, which always come first.
    const START: u64 = 33;
    let mut f = File::open(from)?;
    f.seek(SeekFrom::Start(START))?;
    let mut head = [0; 8];
    while f.read_exact(&mut head).is_ok() && &head[4..] != b"IDAT" {
        let n = u32::from_be_bytes(head[..4].try_into().unwrap()) as u64 + 4;
        if &head[4..] != b"iCCP" { f.seek(SeekFrom::Current(n as i64))?; continue; }
        let new = to.with_file_name("coloured.png");
        let (mut old, mut out) = (File::open(&to)?, File::create_new(&new)?);
        io::copy(&mut (&mut old).take(START), &mut out)?;
        out.write_all(&head)?;
        io::copy(&mut f.take(n), &mut out)?;
        io::copy(&mut old, &mut out)?;
        return Ok(new);
    }
    Ok(to)
}

pub struct Info { pub seconds: f64, pub lines: Vec<(&'static str, String)> }

pub fn probe(f: &Path) -> Result<Info, String> {
    let o = Command::new("ffprobe").args(["-v", "error", "-show_format", "-show_streams", "-i"]).arg(f).stdin(Stdio::null()).output().map_err(|e| e.to_string())?;
    if !o.status.success() { return Err(String::from_utf8_lossy(&o.stderr).trim().to_owned()); }
    Ok(parse_probe(&String::from_utf8_lossy(&o.stdout)))
}

fn parse_probe(s: &str) -> Info {
    let rate = |b: Option<&str>| b.and_then(|b| b.parse::<f64>().ok()).filter(|b| *b > 0.0).map(|b| if b >= 1e6 { format!("{:.1} Mb/s", b / 1e6) } else { format!("{:.0} kb/s", b / 1e3) });
    let (mut lines, mut head, mut seconds) = (vec![], vec![], 0f64);
    for part in s.split("[/STREAM]").flat_map(|p| p.split("[/FORMAT]")) {
        let get = |k: &str| part.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix('=')).map(str::trim).filter(|v| !v.is_empty() && *v != "N/A" && *v != "unknown");
        let join = |v: Vec<Option<String>>| v.into_iter().flatten().collect::<Vec<_>>().join("  ·  ");
        let lang = get("TAG:language").filter(|l| *l != "und").map(str::to_owned);
        let codec = get("codec_name").map(str::to_uppercase);
        if part.contains("[FORMAT]") {
            seconds = get("duration").and_then(|d| d.parse().ok()).unwrap_or(0.0);
            for (k, t) in [("标题", "title"), ("艺术家", "artist"), ("专辑", "album")] { if let Some(v) = get(&format!("TAG:{t}")).or_else(|| get(&format!("TAG:{}", t.to_uppercase()))) { head.push((k, v.to_owned())); } }
            if seconds > 0.0 { let t = seconds.round() as u64; head.push(("时长", if t >= 3600 { format!("{}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60) } else { format!("{}:{:02}", t / 60, t % 60) })); }
            if let Some(r) = rate(get("bit_rate")) { head.push(("总码率", r)); }
        } else { match get("codec_type") {
            Some("video") => {
                let size = get("width").zip(get("height")).map(|(w, h)| format!("{w}×{h}"));
                let cover = get("DISPOSITION:attached_pic") == Some("1");
                let fps = get("avg_frame_rate").and_then(|f| f.split_once('/')).and_then(|(a, b)| Some(a.parse::<f64>().ok()? / b.parse::<f64>().ok()?)).filter(|f| f.is_finite() && *f > 0.0 && !cover).map(|f| format!("{} fps", (f * 100.0).round() / 100.0));
                let hdr = matches!(get("color_transfer"), Some("smpte2084" | "arib-std-b67")).then(|| "HDR".to_owned());
                lines.push((if cover { "封面" } else { "视频" }, join(vec![codec, size, fps, rate(get("bit_rate")).filter(|_| !cover), hdr])));
            }
            Some("audio") => {
                let ch = get("channels").map(|c| match c { "1" => "单声道".into(), "2" => "双声道".into(), "6" => "5.1 声道".into(), "8" => "7.1 声道".into(), c => format!("{c} 声道") });
                lines.push(("音频", join(vec![codec, get("sample_rate").and_then(|r| r.parse::<f64>().ok()).map(|r| format!("{} kHz", r / 1e3)), ch, rate(get("bit_rate")), lang])));
            }
            Some("subtitle") => lines.push(("字幕", join(vec![codec, lang, get("TAG:title").map(str::to_owned)]))),
            _ => {}
        } }
    }
    head.extend(lines);
    Info { seconds, lines: head }
}

// Ownership

/// Taking these over would break sudo, systemd or pacman.
fn protected(p: &Path) -> bool {
    let Ok(p) = p.canonicalize() else { return true };
    if !p.is_dir() || p.starts_with("/usr/local") { return false; }
    ["/", "/home", "/opt", "/root", "/run", "/tmp", "/var", "/var/lib", "/var/cache", "/var/log", "/mnt", "/media"].iter().any(|d| p == Path::new(d))
        || ["/usr", "/etc", "/boot", "/efi", "/dev", "/proc", "/sys", "/var/lib/pacman", "/var/lib/systemd"].iter().any(|d| p.starts_with(d))
}

fn foreign(files: &[Entry]) -> bool {
    let own = rustix::process::getuid().as_raw();
    let meta: Vec<_> = files.iter().filter_map(|f| f.path.symlink_metadata().ok()).collect();
    meta.len() == files.len() && meta.iter().all(|m| !m.is_symlink()) && meta.iter().any(|m| m.uid() != own) && !files.iter().any(|f| protected(&f.path))
}

/// Asks for the administrator's password through polkit.
pub fn take_ownership(files: &[PathBuf]) -> Vec<String> {
    if let Some(f) = files.iter().find(|f| protected(f)) { return vec![format!("{} 是系统文件夹，不能更改所有者", f.display())]; }
    let who = format!("{}:{}", rustix::process::getuid().as_raw(), rustix::process::getgid().as_raw());
    match Command::new("pkexec").args(["/usr/bin/chown", "-hR", &who, "--"]).args(files).stdin(Stdio::null()).output() {
        // 126: the password window was closed.
        Ok(o) if o.status.success() || o.status.code() == Some(126) => vec![],
        Ok(o) => vec![String::from_utf8_lossy(&o.stderr).trim().to_owned()],
        Err(e) => vec![e.to_string()],
    }
}

/// A program or script the user may start.
pub fn runnable(e: &Entry) -> bool {
    !e.is_dir && e.mode & 0o111 != 0 && (program(e) || ["shellscript", "python", "perl", "ruby"].iter().any(|t| e.mime.contains(t)))
}
/// A binary, which no other program could open.
pub fn program(e: &Entry) -> bool { !e.is_dir && e.mode & 0o111 != 0 && ["application/x-executable", "application/x-pie-executable", "application/vnd.appimage", "application/x-iso9660-appimage"].contains(&e.mime) }
pub fn start(f: &Path) -> Result<(), String> { crate::apps::spawn(Command::new(f).current_dir(f.parent().unwrap_or(Path::new("/")))) }

/// Changes what one group of people may do: nothing, read, or read and write. Opening a folder also
/// takes the "execute" bit, and a program stays one for those who may read it.
pub fn access(mode: u32, shift: u32, level: usize, dir: bool) -> u32 {
    let run = level > 0 && (dir || mode & 0o111 != 0);
    mode & !(7 << shift) | ([0, 4, 6][level] | run as u32) << shift
}

pub fn set_mode(f: &Path, mode: u32) -> std::io::Result<()> { fs::set_permissions(f, fs::Permissions::from_mode(mode & 0o7777)) }

/// "shorin, users" for the properties window.
pub fn owner(f: &Path) -> String {
    let Ok(m) = f.metadata() else { return String::new() };
    let name = |file: &str, id: u32| fs::read_to_string(file).ok().and_then(|s| s.lines().find(|l| l.split(':').nth(2) == Some(&id.to_string())).and_then(|l| l.split(':').next()).map(str::to_owned)).unwrap_or_else(|| id.to_string());
    format!("{}，群组 {}", name("/etc/passwd", m.uid()), name("/etc/group", m.gid()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn access_levels() {
        assert_eq!([access(0o644, 3, 2, false), access(0o755, 0, 0, false), access(0o750, 0, 1, false), access(0o700, 3, 1, true), access(0o4755, 6, 1, false)], [0o664, 0o750, 0o755, 0o750, 0o4555]);
    }
    #[test]
    fn media_details() {
        let i = parse_probe("[STREAM]\ncodec_name=h264\ncodec_type=video\nwidth=1920\nheight=1080\navg_frame_rate=30000/1001\nbit_rate=2500000\n[/STREAM]\n[STREAM]\ncodec_name=aac\ncodec_type=audio\nsample_rate=48000\nchannels=2\nbit_rate=N/A\nTAG:language=jpn\n[/STREAM]\n[FORMAT]\nduration=3725.4\nbit_rate=900000\nTAG:title=片\n[/FORMAT]\n");
        assert_eq!(i.lines, [("标题", "片".into()), ("时长", "1:02:05".into()), ("总码率", "900 kb/s".into()), ("视频", "H264  ·  1920×1080  ·  29.97 fps  ·  2.5 Mb/s".into()), ("音频", "AAC  ·  48 kHz  ·  双声道  ·  jpn".into())]);
    }

    #[test]
    fn system_folders_are_protected() {
        for p in ["/", "/usr/share", "/etc", "/bin", "/no/such/place"] { assert!(protected(Path::new(p)), "{p}"); }
        assert!(!protected(Path::new(env!("CARGO_MANIFEST_DIR"))));
    }

    #[test]
    fn videos_and_pictures_convert() {
        if ["ffmpeg", "ffprobe", "magick"].iter().any(|p| find_program(p).is_none()) { return; }
        let t = tempfile::tempdir().unwrap();
        let v = t.path().join("a 'b.mkv");
        assert!(Command::new("ffmpeg").args(["-v", "error", "-f", "lavfi", "-i", "testsrc2=s=641x361:r=30:d=1", "-c:v", "libx264", "-crf", "1", "-pix_fmt", "yuv444p"]).arg(&v).status().unwrap().success());
        let p = Progress::default();
        let g = to_gif(&[v.clone()], GIFS[1], &p);
        assert!(g.errors.is_empty(), "{:?}", g.errors);
        assert_eq!(g.made[0].1, t.path().join("a 'b.gif"));
        let c = compress(&[v.clone()], 35, &p);
        assert!(c.errors.is_empty(), "{:?}", c.errors);
        assert!(probe(&c.made[0].1).unwrap().lines.iter().any(|l| l.1.starts_with("H264  ·  640×360")));
        let r = to_png(&[g.made[0].1.clone(), t.path().join("none.jpg")], &p);
        assert_eq!((r.made[0].1.clone(), r.errors.len()), (t.path().join("a 'b.png"), 1));
        assert_eq!(fs::read_dir(t.path()).unwrap().count(), 4);
    }

    /// A folder for a stand-in backend that runs `sh`, and one with a picture of 30×20.
    fn stand_in(sh: &str) -> Option<(tempfile::TempDir, String, tempfile::TempDir, PathBuf)> {
        find_program("magick")?;
        let (b, t) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (x, f) = (b.path().join("backend"), t.path().join("-a %d [0].jpg"));
        // Written by another program: one that's started from a test beside this could still hold it open, and then it can't be run.
        let text = format!("#!/bin/sh\nset -e\necho \"$*\" > \"$0.args\"\n{sh}\n");
        assert!(Command::new("sh").args(["-c", "printf %s \"$1\" > \"$0\"; chmod 755 \"$0\""]).arg(&x).arg(text).status().unwrap().success());
        assert!(Command::new("magick").args(["-size", "30x20", "gradient:red-blue", "jpg:-"]).stdout(File::create(&f).unwrap()).status().unwrap().success());
        Some((b, x.to_str().unwrap().into(), t, f))
    }
    fn left(d: &Path) -> usize { fs::read_dir(d).unwrap().count() }

    #[test]
    fn pictures_grow() {
        let Some((b, x, t, f)) = stand_in("echo 0.00% >&2; echo 50.00% >&2; magick in.png -scale 400% \"$4\"") else { return };
        let p = Progress::default();
        for (how, size, name) in [(SCALES[0], (60, 40), "-a %d [0]_2x.png"), (SCALES[3], (120, 80), "-a %d [0]_4x.png"), (SCALES[3], (120, 80), "-a %d [0]_4x (1).png")] {
            let before = fs::read(&f).unwrap();
            let r = enlarge(&[f.clone()], how, &x, &p);
            assert!(r.errors.is_empty(), "{:?}", r.errors);
            assert_eq!((r.made[0].1.clone(), png_size(&r.made[0].1)), (t.path().join(name), Some(size)));
            assert_eq!(fs::read(&f).unwrap(), before);
            // Never 2, which these models get wrong.
            assert_eq!(fs::read_to_string(format!("{x}.args")).unwrap(), format!("-i in.png -o big.png -n {} -s 4\n", how.1));
        }
        // Another kind than its name says, a name that isn't text, and one that's gone.
        use std::os::unix::ffi::OsStrExt;
        let odd = t.path().join(std::ffi::OsStr::from_bytes(b"\xff.jpg"));
        fs::copy(t.path().join("-a %d [0]_4x.png"), &odd).unwrap();
        let r = enlarge(&[odd, t.path().join("gone.png"), f], SCALES[1], &x, &p);
        assert_eq!((r.made.len(), &r.errors[..], r.cancelled), (2, &["gone.png：文件不存在".to_owned()][..], false));
        assert_eq!((left(t.path()), left(b.path())), (7, 2));
    }

    #[test]
    fn colours_and_turning_survive() {
        let Some((_b, x, t, f)) = stand_in("magick in.png -strip -scale 400% -define png:exclude-chunks=all big.png") else { return };
        let icc = Path::new("/usr/share/ghostscript/iccprofiles/a98.icc");
        let tiff = t.path().join("a.tiff");
        let mut c = Command::new("magick");
        c.args(["-size", "30x20", "gradient:red-#00f8", "-orient", "RightTop"]);
        if icc.exists() { c.arg("-profile").arg(icc); }
        assert!(c.arg(&tiff).status().unwrap().success());
        let r = enlarge(&[tiff, f], SCALES[0], &x, &Progress::default());
        assert!(r.errors.is_empty(), "{:?}", r.errors);
        assert_eq!([0, 1].map(|i| png_size(&r.made[i].1)), [Some((40, 60)), Some((60, 40))]);
        // With transparency only where there was some.
        let b = [0, 1].map(|i| fs::read(&r.made[i].1).unwrap());
        assert_eq!([b[0][25], b[1][25]], [6, 2]);
        assert_eq!([&b[0], &b[1]].map(|b| &b[37..41] == b"iCCP"), [icc.exists(), false]);
        assert!(Command::new("magick").arg("identify").arg("-regard-warnings").arg(&r.made[0].1).stdout(Stdio::null()).status().unwrap().success());
    }

    #[test]
    fn a_failed_enlargement_leaves_nothing() {
        for (sh, said) in [
            ("exit 1", "处理失败"), ("exit 0", "处理失败"), ("magick in.png -scale 200% big.png", "处理失败"),
            ("magick in.png -scale 400% big.png; echo 'fopen models/x.param failed' >&2", "处理失败"),
            ("magick in.png -scale 400% png:- | head -c 200 > big.png", "处理失败"),
            ("echo 'invalid gpu device' >&2; exit 255", "没有可用的显卡"), ("echo 'vkAllocateMemory failed -2' >&2", "显存不足"),
        ] {
            let Some((_b, x, t, f)) = stand_in(sh) else { return };
            let r = enlarge(&[f], SCALES[0], &x, &Progress::default());
            assert!(r.made.is_empty() && r.errors.len() == 1 && r.errors[0].ends_with(&format!("：{said}")), "{sh}: {r:?}");
            assert_eq!(left(t.path()), 1, "{sh}");
        }
        let Some((b, x, t, f)) = stand_in("") else { return };
        let make = |a: &[&str], n: &str| { let to = t.path().join(n); assert!(Command::new("magick").args(a).arg(&to).status().unwrap().success()); to };
        let huge = make(&["-size", "9000x3001", "xc:red"], "huge.png");
        let moving = make(&["-size", "9x9", "xc:red", "xc:blue"], "moving.webp");
        fs::write(&f, "no picture").unwrap();
        let r = enlarge(&[huge, moving, f], SCALES[0], &x, &Progress::default());
        assert_eq!(r.errors, ["huge.png：图片太大", "moving.webp：不支持动态图片", "-a %d [0].jpg：无法读取图片"]);
        // It wasn't even started.
        assert_eq!((left(b.path()), left(t.path())), (1, 3));
    }

    #[test]
    fn enlarging_stops_when_told() {
        let Some((b, x, t, f)) = stand_in("echo $$ > \"$0.pid\"; echo 50.00% >&2; exec sleep 60") else { return };
        let p = Progress::default();
        let r = std::thread::scope(|s| {
            let job = s.spawn(|| enlarge(&[f.clone(), f.clone()], SCALES[0], &x, &p));
            while p.done.load(Relaxed) != 485 { assert!(!job.is_finished()); std::thread::sleep(Duration::from_millis(5)); }
            p.cancel.store(true, Relaxed);
            job.join().unwrap()
        });
        assert!(r.cancelled && r.made.is_empty() && r.errors.is_empty(), "{r:?}");
        assert_eq!(left(t.path()), 1);
        let pid = fs::read_to_string(b.path().join("backend.pid")).unwrap();
        assert!(!Path::new("/proc").join(pid.trim()).exists());
    }

    #[test]
    fn no_other_program_reads_a_picture() {
        let Some((b, x, t, f)) = stand_in("exit 1") else { return };
        // Never ends if it's run.
        let bad: Vec<PathBuf> = [("a.png", &b"%!PS\n{ } loop\n"[..]), ("b.png", b"\x04%!PS\n{ } loop\n"), ("c.png", b"%PDF-1.4\n"), ("d.png", b"\xc5\xd0\xd3\xc6"), ("e.png", b""), ("f.png", b"push graphic-context\n")].iter().map(|(n, s)| { let f = t.path().join(n); fs::write(&f, s).unwrap(); f }).collect();
        let r = [enlarge(&bad, SCALES[0], &x, &Progress::default()), to_png(&bad, &Progress::default())];
        for r in r { assert!(r.made.is_empty() && r.errors.len() == bad.len() && r.errors.iter().all(|e| e.ends_with("：无法读取图片")), "{r:?}"); }
        // Drawn by one, not by the other.
        let svg = t.path().join("g.png");
        fs::write(&svg, "<svg xmlns='http://www.w3.org/2000/svg' width='20' height='20'><rect width='20' height='20'/></svg>").unwrap();
        assert_eq!(enlarge(&[svg], SCALES[0], &x, &Progress::default()).errors, ["g.png：无法读取图片"]);
        // What they really are counts.
        let png = t.path().join("h.jpg");
        assert!(Command::new("magick").arg("jpeg:-").arg("png:-").stdin(File::open(&f).unwrap()).stdout(File::create(&png).unwrap()).status().unwrap().success());
        assert!(to_png(&[png, f], &Progress::default()).errors.is_empty());
        assert!(!b.path().join("backend.args").exists());
    }

    #[test]
    fn tiny_pictures_stay_off_the_card() {
        let Some((b, x, t, _)) = stand_in("magick in.png -scale 400% big.png") else { return };
        for (w, h, ran) in [(1, 1, false), (10, 40, false), (40, 10, false), (11, 11, true)] {
            let f = t.path().join(format!("{w}.{h}.png"));
            assert!(Command::new("magick").args(["-size", &format!("{w}x{h}"), "gradient:red-#00f8"]).arg(&f).status().unwrap().success());
            for how in [SCALES[0], SCALES[1]] {
                let r = enlarge(&[f.clone()], how, &x, &Progress::default());
                assert_eq!(r.made.iter().map(|m| png_size(&m.1)).collect::<Vec<_>>(), [Some((w * how.2, h * how.2))], "{:?}", r.errors);
            }
            assert_eq!(b.path().join("backend.args").exists(), ran, "{w}x{h}");
        }
    }

    #[test]
    fn printed_colours_become_screen_ones() {
        let Some((_b, x, t, _)) = stand_in("magick in.png -scale 400% big.png") else { return };
        let icc = Path::new("/usr/share/ghostscript/iccprofiles");
        if !icc.exists() { return; }
        let f = t.path().join("a.jpg");
        let run = |c: &mut Command| { let o = c.output().unwrap(); assert!(o.status.success(), "{o:?}"); String::from_utf8(o.stdout).unwrap() };
        run(Command::new("magick").args(["-size", "30x20", "xc:rgb(132,84,78)", "-profile"]).arg(icc.join("srgb.icc")).arg("-profile").arg(icc.join("default_cmyk.icc")).args(["-quality", "100"]).arg(&f));
        let r = enlarge(&[f], SCALES[0], &x, &Progress::default());
        let s = run(Command::new("magick").arg(&r.made[0].1).args(["-format", "%[fx:255*mean.r] %[fx:255*mean.g] %[fx:255*mean.b]", "info:"]));
        let v: Vec<f64> = s.split(' ').map(|n| n.parse().unwrap()).collect();
        assert!(v.iter().zip([132.0, 84.0, 78.0]).all(|(a, b)| (a - b).abs() < 4.0), "{s}");
    }

    #[test]
    fn a_png_has_the_right_colours() {
        let icc = Path::new("/usr/share/ghostscript/iccprofiles");
        if find_program("magick").is_none() || !icc.exists() { return; }
        let t = tempfile::tempdir().unwrap();
        let run = |c: &mut Command| { let o = c.output().unwrap(); assert!(o.status.success(), "{o:?}"); String::from_utf8(o.stdout).unwrap() };
        let look = |f: &Path| run(Command::new("magick").arg(f).args(["-format", "%[fx:255*mean.r] %#", "info:"]));
        for (profile, red) in [("default_cmyk.icc", Some(132.0)), ("sgray.icc", Some(97.0)), ("a98.icc", None)] {
            let f = t.path().join(format!("{profile}.tiff"));
            run(Command::new("magick").args(["-size", "30x20", "xc:rgb(132,84,78)", "-profile"]).arg(icc.join("srgb.icc")).arg("-profile").arg(icc.join(profile)).arg(&f));
            let r = to_png(&[f.clone()], &Progress::default());
            let (png, there) = (&r.made[0].1, look(&r.made[0].1));
            let kept = fs::read(png).unwrap().windows(4).any(|w| w == b"iCCP");
            match red { Some(n) => assert!(!kept && (there.split(' ').next().unwrap().parse::<f64>().unwrap() - n).abs() < 4.0, "{profile}: {there}"), None => assert!(kept && there == look(&f), "{profile}: {there}") }
        }
    }

    #[test]
    fn packed_pictures_are_looked_into() {
        if ["magick", "gzip", "bzip2"].iter().any(|p| find_program(p).is_none()) { return; }
        let t = tempfile::tempdir().unwrap();
        let pack = |with: &str, n: &str, b: &[u8]| { let (a, f) = (t.path().join("in"), t.path().join(n)); fs::write(&a, b).unwrap(); assert!(Command::new(with).arg("-c").stdin(File::open(&a).unwrap()).stdout(File::create(&f).unwrap()).status().unwrap().success()); f };
        let svg = b"<svg xmlns='http://www.w3.org/2000/svg' width='20' height='10'><rect width='9' height='9'/></svg>";
        let r = to_png(&[pack("gzip", "a.svgz", svg), pack("bzip2", "b.svgz", svg)], &Progress::default());
        assert_eq!(r.made.iter().map(|m| png_size(&m.1)).collect::<Vec<_>>(), [Some((20, 10)); 2], "{:?}", r.errors);
        let half = t.path().join("half.svgz");
        fs::write(&half, &fs::read(t.path().join("a.svgz")).unwrap()[..40]).unwrap();
        let r = to_png(&[pack("gzip", "c.svgz", b"%!PS\n{ } loop\n"), half], &Progress::default());
        assert!(r.made.is_empty() && r.errors.len() == 2 && r.errors.iter().all(|e| e.ends_with("：无法读取图片")), "{r:?}");
        let big = pack("gzip", "d.svgz", &vec![b' '; 5_000_000]);
        let of = |most| unpacked(File::open(&big).unwrap(), most).map(|f| f.metadata().unwrap().len());
        assert_eq!((of(5_000_000), of(4_999_999)), (Ok(5_000_000), Err("图片太大".into())));
        // What ImageMagick says stays out of it.
        let bad = t.path().join("e.jpg");
        fs::write(&bad, b"\xff\xd8\xffnothing").unwrap();
        assert!(to_png(&[bad], &Progress::default()).errors[0].ends_with("e.jpg：转换失败"));
    }

    #[test]
    fn the_line_keeps_its_order() {
        // Other tests stand in it too.
        let (a, b, c) = (Turn::take(), Turn::take(), Turn::take());
        while !a.now() { std::thread::sleep(Duration::from_millis(5)); }
        assert!(!b.now() && !c.now());
        drop(b);
        assert!(a.now() && !c.now());
        drop(a);
        assert!(c.now());
    }

    #[test]
    fn enlargements_take_turns() {
        let Some((b, x, _t, f)) = stand_in("echo 50.00% >&2; exec sleep 60") else { return };
        let Some((b2, x2, t2, f2)) = stand_in("magick in.png -scale 400% big.png") else { return };
        let (p, q, last) = (Progress::default(), Progress::default(), Progress::default());
        let nap = || std::thread::sleep(Duration::from_millis(5));
        std::thread::scope(|s| {
            let one = s.spawn(|| enlarge(&[f], SCALES[0], &x, &p));
            while p.done.load(Relaxed) != 485 { assert!(!one.is_finished()); nap(); }
            let two = s.spawn(|| enlarge(&[f2.clone()], SCALES[0], &x2, &q));
            let three = s.spawn(|| enlarge(&[f2.clone()], SCALES[0], &x2, &last));
            while last.total.load(Relaxed) == 0 || q.total.load(Relaxed) == 0 { nap(); }
            std::thread::sleep(Duration::from_millis(250));
            assert!(!two.is_finished() && !three.is_finished() && left(b2.path()) == 1 && left(t2.path()) == 1);
            q.cancel.store(true, Relaxed);
            let r = two.join().unwrap();
            assert!(r.cancelled && r.made.is_empty() && !one.is_finished());
            p.cancel.store(true, Relaxed);
            assert!(one.join().unwrap().cancelled);
            assert_eq!(three.join().unwrap().made.len(), 1);
        });
        assert_eq!(left(b.path()), 2);
    }

    #[test]
    fn reasons_are_plain() {
        let of = |n| plain(io::Error::from_raw_os_error(n));
        assert_eq!([libc::ENOSPC, libc::EDQUOT, libc::EACCES, libc::EROFS, libc::ENAMETOOLONG, libc::ENOENT, libc::EIO].map(of), ["磁盘空间不足", "磁盘空间不足", "没有权限", "没有权限", "文件名太长", "文件不存在", "读写失败"]);
        let Some((b, x, t, f)) = stand_in("exit 1") else { return };
        // Fits as it is, but not with what's added.
        let long = t.path().join(format!("{}.jpg", "a".repeat(250)));
        fs::copy(&f, &long).unwrap();
        // And one that fits until the name gets a number.
        let taken = t.path().join(format!("{}.jpg", "b".repeat(248)));
        fs::copy(&f, &taken).unwrap();
        fs::write(t.path().join(format!("{}_2x.png", "b".repeat(248))), "").unwrap();
        let r = enlarge(&[long, taken], SCALES[0], &x, &Progress::default());
        assert!(r.errors.len() == 2 && r.errors.iter().all(|e| e.ends_with("：文件名太长")), "{r:?}");
        assert!(!b.path().join("backend.args").exists());
        if rustix::process::getuid().is_root() { return; }
        set_mode(t.path(), 0o555).unwrap();
        let r = [enlarge(&[f.clone()], SCALES[0], &x, &Progress::default()), to_png(&[f], &Progress::default())];
        set_mode(t.path(), 0o755).unwrap();
        assert!(r.iter().all(|r| r.errors.len() == 1 && r.errors[0].ends_with("：没有权限")), "{r:?}");
    }

    #[test]
    fn cancelled_too_late_counts_as_done() {
        let t = tempfile::tempdir().unwrap();
        let f = [t.path().join("a"), t.path().join("b")];
        for n in [1, 2] {
            let p = Progress::default();
            let r = each(&f[..n], ".x", &p, |_, tmp, _| { let o = tmp.join("o"); fs::write(&o, "").unwrap(); p.cancel.store(true, Relaxed); Ok(o) });
            let there = left(t.path());
            assert_eq!((r.made.len(), r.cancelled), (there, there < n), "{r:?}");
            for m in r.made { fs::remove_file(m.1).unwrap(); }
        }
    }

    #[test]
    fn only_still_pictures_grow() {
        let t = tempfile::tempdir().unwrap();
        let entry = |n: &str| { let f = t.path().join(n); fs::write(&f, "").unwrap(); Entry::read(f).unwrap() };
        let there = find_program("realesrgan-ncnn-vulkan").is_some() && find_program("magick").is_some();
        let has = |n: &[&str]| offers(&n.iter().map(|n| entry(n)).collect::<Vec<_>>()).iter().any(|o| o.0 == Tool::Upscale);
        assert_eq!([has(&["a.png"]), has(&["a.JPG", "b.webp", "c.heic", "d.avif", "e.tif", "f.bmp", "g.jxl"])], [there; 2]);
        assert!(!["a.gif", "a.svg", "a.apng", "a.mp4", "a.txt"].iter().any(|n| has(&["b.png", n])) && !has(&[]));
    }
}

//! What plays films, pages through documents and moves pictures, in a helper process of its own.
//!
//! The helper is this program run with `--show` and what it's for. A broken file can only take the helper down. It gets
//! commands as lines, and `live` is the other side of all this. Documents and moving pictures answer each command with
//! a header and pixels, as in `pictures`. A film goes on by itself: it draws into memory shared with bowu, where there's
//! room for a few frames, and says when one is ready. bowu gives each back once another one is on screen.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::io::{BufRead, Read, Write};
use std::os::fd::IntoRawFd;
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

use bowu_core::peek;

use crate::pictures::{Drawn, Lib, P, bytes, call, confine, give, surface, unhex};
use qingqi::shut::{Needs, shut_in};

/// The frames there's room for: one on screen, one that's next and one being drawn.
pub const SLOTS: usize = 3;
/// The most bytes in one. The kernel only sets aside what's used.
pub const SLOT: usize = 3840 * 2400 * 4;
/// Pixels from one row of a frame to the next. The scaler wants its rows on even addresses.
pub fn stride(w: u32) -> u32 { w.div_ceil(16) * 16 }

/// What a film's helper says: a number for what it is, three more, and two times in seconds.
pub const SAID: usize = 32;
pub const LACKS: u32 = 1;
pub const FAILED: u32 = 2;
/// Width, height, and 1 if it has sound plus 2 if the picture is only a cover. Then how long it is.
pub const SIZE: u32 = 3;
/// Which slot, its width and height. Then where in the film that is.
pub const FRAME: u32 = 4;
pub const TIME: u32 = 5;
/// Whether it's paused, and whether that's because it ended.
pub const STATE: u32 = 6;

/// How a document is, in place of a height in the first answer.
pub const FINE: u32 = 0;
pub const LOCKED: u32 = 1;
pub const BROKEN: u32 = 2;
pub const NO_LIB: u32 = 3;
/// As many pages as there are sizes sent for. The rest is taken to be like the last of them.
const SIZES: i32 = 3000;
/// How long a picture stays that nothing follows.
pub const FOR_EVER: u32 = u32::MAX;

/// A film that gets nowhere in this time is given up.
const STUCK: Duration = Duration::from_secs(12);
/// One shorter than this starts over at its end.
const SHORT: f64 = 30.0;

pub fn serve() {
    confine();
    let mut a = std::env::args().skip(2);
    match (a.next().as_deref(), a.next().and_then(|n| n.parse().ok())) {
        (Some("film"), Some(fd)) => { shut_in(Needs::Sound); if film(fd).is_none() { say(LACKS, [0; 3], [0.0; 2]); } }
        (Some("pages"), _) => { know_fonts(); shut_in(Needs::Nothing); pages(); }
        (Some("cover"), Some(px)) => { if std::env::args_os().nth(4).is_some_and(|a| a == "fonts") { know_fonts(); } shut_in(Needs::Nothing); cover(px as u32); }
        (Some("moves"), _) => { shut_in(Needs::Programs); moves(); }
        _ => {}
    }
}

/// Has the list of fonts brought up to date beside the document, if there are new ones. Going through them takes a while,
/// and whoever is shut in can't keep what it finds, so it would for every document.
fn know_fonts() {
    // SAFETY: there's only this thread yet. The other process lets go of the pipes, does this one thing and ends.
    unsafe {
        if libc::fork() != 0 { return; }
        for f in 0..2 { libc::close(f); }
        if let Some(l) = Lib::open(c"libfontconfig.so.1") && let Some(f) = l.get::<unsafe extern "C" fn() -> c_int>(c"FcInit") { f(); }
        libc::_exit(0);
    }
}

fn lines() -> impl Iterator<Item = String> { std::io::stdin().lock().lines().map_while(Result::ok) }
/// The numbers in a command.
fn numbers(l: &str) -> Vec<u32> { l.split(' ').filter_map(|n| n.parse().ok()).collect() }

// Documents

#[repr(C)]
struct GError { domain: u32, code: c_int, message: *const c_char }

/// The first line is the file, and each one after it a page and the size it's wanted in.
fn pages() -> Option<()> {
    let (mut out, mut lines) = (std::io::stdout().lock(), lines());
    let file = unhex(&lines.next()?);
    let fail = |how| { give(&mut std::io::stdout(), &(0, how, (0, 0), vec![])).ok(); None };
    drop(out);
    let (Some(p), Some(c), Some(g)) = (Lib::open(c"libpoppler-glib.so.8"), Lib::open(c"libcairo.so.2"), Lib::open(c"libgobject-2.0.so.0")) else { return fail(NO_LIB) };
    let Ok(f) = peek::open(&file) else { return fail(BROKEN) };
    // SAFETY: the types are those in poppler's and cairo's headers, and results are checked before use.
    unsafe {
        let mut e: *mut GError = null_mut();
        let doc = call!(p, c"poppler_document_new_from_fd", (c_int, *const c_char, *mut *mut GError) -> P, f.into_raw_fd(), null(), &mut e);
        if doc.is_null() { return fail(if e.as_ref().is_some_and(|e| e.code == 1) { LOCKED } else { BROKEN }); }
        let n = call!(p, c"poppler_document_get_n_pages", (P) -> c_int, doc);
        if n <= 0 { return fail(BROKEN); }
        let page = |i: c_int| -> Option<(P, f64, f64)> {
            let (at, mut w, mut h) = (call!(p, c"poppler_document_get_page", (P, c_int) -> P, doc, i), 0.0, 0.0);
            if at.is_null() { return None; }
            call!(p, c"poppler_page_get_size", (P, *mut f64, *mut f64), at, &mut w, &mut h);
            Some((at, w, h))
        };
        let mut sizes = vec![];
        for i in 0..n.min(SIZES) {
            let (at, w, h) = page(i).unwrap_or((null_mut(), 0.0, 0.0));
            if !at.is_null() { call!(g, c"g_object_unref", (P), at); }
            for v in [w, h] { sizes.extend((v as f32).to_ne_bytes()); }
        }
        out = std::io::stdout().lock();
        give(&mut out, &(n as u32, FINE, (0, 0), sizes)).ok()?;
        for l in lines {
            let [i, w, h] = numbers(&l)[..] else { return None };
            let draw = || -> Option<Drawn> {
                let page = page(i as c_int)?;
                let s = paper(&p, &c, page, [w, h])?;
                let d = surface(&c, s, w, h);
                call!(c, c"cairo_surface_destroy", (P), s);
                call!(g, c"g_object_unref", (P), page.0);
                Some((w, h, (0, 0), d?))
            };
            give(&mut out, &draw().unwrap_or_default()).ok()?;
        }
    }
    Some(())
}

/// A page of this size in points on white paper of that many pixels: a cairo surface without transparency.
/// # Safety
/// The page is one of poppler's, and it has to be there still.
unsafe fn paper(p: &Lib, c: &Lib, (at, pw, ph): (P, f64, f64), [w, h]: [u32; 2]) -> Option<P> {
    // SAFETY: the types are those in poppler's and cairo's headers.
    unsafe {
        let s = call!(c, c"cairo_image_surface_create", (c_int, c_int, c_int) -> P, 1, w as c_int, h as c_int);
        let cr = call!(c, c"cairo_create", (P) -> P, s);
        call!(c, c"cairo_set_source_rgb", (P, f64, f64, f64), cr, 1.0, 1.0, 1.0);
        call!(c, c"cairo_paint", (P), cr);
        if pw > 0.0 && ph > 0.0 {
            call!(c, c"cairo_scale", (P, f64, f64), cr, w as f64 / pw, h as f64 / ph);
            call!(p, c"poppler_page_render", (P, P), at, cr);
        }
        call!(c, c"cairo_surface_flush", (P), s);
        call!(c, c"cairo_destroy", (P), cr);
        Some(s)
    }
}

/// The first page of the document named last, `px` pixels at its longer side, as a PNG. Then this is over.
fn cover(px: u32) -> Option<()> {
    let say = |how, d| { give(&mut std::io::stdout(), &(0, how, (0, 0), d)).ok() };
    let (Some(p), Some(c)) = (Lib::open(c"libpoppler-glib.so.8"), Lib::open(c"libcairo.so.2")) else { return say(NO_LIB, vec![]) };
    let draw = || -> Option<Vec<u8>> {
        let f = peek::open(std::path::Path::new(&std::env::args_os().next_back()?)).ok()?;
        // SAFETY: the types are those in poppler's and cairo's headers. What's made goes with this process.
        unsafe {
            let doc = call!(p, c"poppler_document_new_from_fd", (c_int, *const c_char, *mut *mut GError) -> P, f.into_raw_fd(), null(), null_mut());
            if doc.is_null() || call!(p, c"poppler_document_get_n_pages", (P) -> c_int, doc) <= 0 { return None; }
            let (at, mut w, mut h) = (call!(p, c"poppler_document_get_page", (P, c_int) -> P, doc, 0), 0.0, 0.0);
            if at.is_null() { return None; }
            call!(p, c"poppler_page_get_size", (P, *mut f64, *mut f64), at, &mut w, &mut h);
            let s = paper(&p, &c, (at, w, h), whole([w, h], px)?)?;
            extern "C" fn more(to: P, d: *const u8, n: u32) -> c_int {
                // SAFETY: it's the vector given along, and cairo's own bytes.
                unsafe { (*to.cast::<Vec<u8>>()).extend_from_slice(std::slice::from_raw_parts(d, n as usize)); }
                0
            }
            let mut out: Vec<u8> = vec![];
            let ok = call!(c, c"cairo_surface_write_to_png_stream", (P, extern "C" fn(P, *const u8, u32) -> c_int, P) -> c_int, s, more, (&raw mut out).cast());
            (ok == 0).then_some(out)
        }
    };
    match draw() { Some(d) => say(FINE, d), None => say(BROKEN, vec![]) }
}
/// A page's size in pixels when its longer side has `px`. None if it has no size.
fn whole(size: [f64; 2], px: u32) -> Option<[u32; 2]> {
    let k = px as f64 / size[0].max(size[1]);
    (size.iter().all(|v| v.is_finite() && *v > 0.0) && k.is_finite()).then(|| size.map(|v| ((v * k).round() as u32).clamp(1, px)))
}

// Moving pictures

/// The first line is the file. Each one after it asks for the next picture in a size. Its own size in the answer is
/// how many thousandths of a second it stays. Nothing comes back if the file has only one.
fn moves() -> Option<()> {
    let (mut out, mut lines) = (std::io::stdout().lock(), lines());
    let f = peek::open(&unhex(&lines.next()?)).ok()?.into_raw_fd();
    let path = CString::new(format!("/proc/self/fd/{f}")).ok()?;
    let (p, g) = (Lib::open(c"libgdk_pixbuf-2.0.so.0")?, Lib::open(c"libgobject-2.0.so.0")?);
    // SAFETY: as above, for gdk-pixbuf. The two numbers are a GTimeVal.
    unsafe {
        let a = call!(p, c"gdk_pixbuf_animation_new_from_file", (*const c_char, P) -> P, path.as_ptr(), null_mut());
        if a.is_null() || call!(p, c"gdk_pixbuf_animation_is_static_image", (P) -> c_int, a) != 0 { return None; }
        // Its clock is only ours, so a slow machine leaves nothing out.
        let mut now = [1i64, 0];
        let it = call!(p, c"gdk_pixbuf_animation_get_iter", (P, *const i64) -> P, a, now.as_ptr());
        if it.is_null() { return None; }
        for l in lines {
            let [w, h] = numbers(&l)[..] else { return None };
            let b = call!(p, c"gdk_pixbuf_animation_iter_get_pixbuf", (P) -> P, it);
            if b.is_null() { return None; }
            let (bw, bh) = (call!(p, c"gdk_pixbuf_get_width", (P) -> c_int, b), call!(p, c"gdk_pixbuf_get_height", (P) -> c_int, b));
            let small = if (bw as u32, bh as u32) == (w, h) { null_mut() } else { call!(p, c"gdk_pixbuf_scale_simple", (P, c_int, c_int, c_int) -> P, b, w as c_int, h as c_int, 2) };
            let d = bytes(&p, if small.is_null() { b } else { small });
            if !small.is_null() { call!(g, c"g_object_unref", (P), small); }
            let wait = call!(p, c"gdk_pixbuf_animation_iter_get_delay_time", (P) -> c_int, it);
            let (w, h, d) = d?;
            give(&mut out, &(w, h, (u32::try_from(wait).unwrap_or(FOR_EVER), 0), d)).ok()?;
            let us = now[1] + wait.max(0) as i64 * 1000;
            now = [now[0] + us / 1_000_000, us % 1_000_000];
            call!(p, c"gdk_pixbuf_animation_iter_advance", (P, *const i64) -> c_int, it, now.as_ptr());
        }
    }
    Some(())
}

// Films and music

fn say(what: u32, n: [u32; 3], t: [f64; 2]) -> bool {
    let mut b = [0; SAID];
    for (i, v) in [what, n[0], n[1], n[2]].iter().enumerate() { b[i * 4..][..4].copy_from_slice(&v.to_ne_bytes()); }
    for (i, v) in t.iter().enumerate() { b[16 + i * 8..][..8].copy_from_slice(&v.to_ne_bytes()); }
    let mut out = std::io::stdout().lock();
    out.write_all(&b).and_then(|()| out.flush()).is_ok()
}

#[repr(C)]
struct MpvEvent { id: c_int, error: c_int, user: u64, data: P }
#[repr(C)]
struct MpvProperty { name: *const c_char, format: c_int, data: P }
#[repr(C)]
struct MpvParam { kind: c_int, data: P }

/// How mpv is set up. It reads none of the user's settings, opens nothing but the one file, and shows nothing itself.
const OPTIONS: &[(&CStr, &CStr)] = &[
    (c"config", c"no"), (c"load-scripts", c"no"), (c"ytdl", c"no"), (c"terminal", c"no"), (c"input-default-bindings", c"no"), (c"osd-level", c"0"), (c"vo", c"libmpv"), (c"idle", c"yes"), (c"keep-open", c"yes"),
    // Lists of other files and films made of several aren't followed. The one file is already open when mpv gets it.
    (c"demuxer", c"lavf"), (c"demuxer-lavf-o", c"protocol_whitelist=fd"), (c"access-references", c"no"), (c"load-unsafe-playlists", c"no"), (c"ordered-chapters", c"no"), (c"autoload-files", c"no"), (c"sub-auto", c"no"), (c"audio-file-auto", c"no"), (c"cover-art-auto", c"no"), (c"embeddedfonts", c"no"),
    (c"save-position-on-quit", c"no"), (c"resume-playback", c"no"), (c"stop-screensaver", c"no"),
    // The graphics card's decoder saves a fifth of the work at most, but takes five times as long to start and may wake a sleeping card.
    (c"hwdec", c"no"), (c"vd-lavc-threads", c"4"), (c"demuxer-max-bytes", c"32MiB"), (c"demuxer-max-back-bytes", c"4MiB"), (c"sws-scaler", c"bicubic"), (c"audio-fallback-to-null", c"yes"), (c"audio-client-name", c"bowu"),
];

fn film(shared: c_int) -> Option<()> {
    let mut input = Input { rest: vec![], open: true };
    let m = Lib::open(c"libmpv.so.2")?;
    // SAFETY: the types are those in mpv's headers, and results are checked before use. The shared memory is as big as `live` makes it.
    unsafe {
        let h = call!(m, c"mpv_create", () -> P,);
        if h.is_null() { return None; }
        for (k, v) in OPTIONS { call!(m, c"mpv_set_option_string", (P, *const c_char, *const c_char) -> c_int, h, k.as_ptr(), v.as_ptr()); }
        // Until there's something to hear, nobody has to open the speakers.
        let set = |k: &CStr, v: &CStr| -> Option<c_int> { Some(call!(m, c"mpv_set_property_string", (P, *const c_char, *const c_char) -> c_int, h, k.as_ptr(), v.as_ptr())) };
        let get = |k: &CStr| -> Option<f64> { let mut v = 0.0f64; (call!(m, c"mpv_get_property", (P, *const c_char, c_int, *mut c_void) -> c_int, h, k.as_ptr(), 5, (&raw mut v).cast()) >= 0).then_some(v) };
        let flag = |k: &CStr| -> Option<bool> { let mut v: c_int = 0; (call!(m, c"mpv_get_property", (P, *const c_char, c_int, *mut c_void) -> c_int, h, k.as_ptr(), 3, (&raw mut v).cast()) >= 0).then_some(v != 0) };
        let run_as = |id: u64, a: &[&str]| -> Option<()> {
            let a: Vec<CString> = a.iter().filter_map(|s| CString::new(*s).ok()).collect();
            let v: Vec<*const c_char> = a.iter().map(|s| s.as_ptr()).chain([null()]).collect();
            call!(m, c"mpv_command_async", (P, u64, *const *const c_char) -> c_int, h, id, v.as_ptr());
            Some(())
        };
        let run = |a: &[&str]| run_as(0, a);
        // From here on nothing may wait for mpv, which itself waits for its frames to be drawn.
        let hear = |on: bool| { run(&["set", "ao", if on { "" } else { "null" }]); run(&["set", "mute", if on { "no" } else { "yes" }]); };
        (set(c"ao", c"null"), set(c"mute", c"yes"));
        if call!(m, c"mpv_initialize", (P) -> c_int, h) < 0 { return None; }
        let wake = libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC);
        unsafe extern "C" fn ring(fd: P) { let n = 1u64; unsafe { libc::write(fd as usize as c_int, (&raw const n).cast(), 8); } }
        call!(m, c"mpv_set_wakeup_callback", (P, unsafe extern "C" fn(P), P), h, ring, wake as usize as P);
        let (mut r, api) = (null_mut(), [MpvParam { kind: 1, data: c"sw".as_ptr() as P }, MpvParam { kind: 0, data: null_mut() }]);
        if call!(m, c"mpv_render_context_create", (*mut P, P, *const MpvParam) -> c_int, &mut r, h, api.as_ptr()) < 0 { return None; }
        call!(m, c"mpv_render_context_set_update_callback", (P, unsafe extern "C" fn(P), P), r, ring, wake as usize as P);
        for (k, format) in [(c"time-pos", 5), (c"pause", 3), (c"eof-reached", 3), (c"dwidth", 5), (c"dheight", 5)] { call!(m, c"mpv_observe_property", (P, u64, *const c_char, c_int) -> c_int, h, 0, k.as_ptr(), format); }
        let at = libc::mmap(null_mut(), SLOT * SLOTS, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, shared, 0);
        if at == libc::MAP_FAILED { say(FAILED, [0; 3], [0.0; 2]); return Some(()); }

        let (mut busy, mut size, mut due, mut fresh, mut hidden) = ([false; SLOTS], [0u32; 2], false, false, false);
        let (mut pos, mut long, mut paused, mut ended, mut loaded, mut dims, mut told) = (0.0f64, 0.0f64, false, false, false, [0.0f64; 2], (0u32, 0u32, 0u32));
        let (mut film, mut cover, mut sound) = (false, false, false);
        let (mut moved, mut spoke) = (Instant::now(), Instant::now());
        let (mut seeks, mut can, mut told_at) = (Seeks::default(), true, 0);
        loop {
            let going = !(loaded && paused);
            input.wait(wake, if going || seeks.on.is_some() { Some(Duration::from_secs(1)) } else { None });
            while let Some(l) = input.line() {
                let (word, rest) = l.split_once(' ').unwrap_or((&l, ""));
                let on = rest == "1";
                match word {
                    "open" => { let Ok(f) = peek::open(&unhex(rest)) else { say(FAILED, [0; 3], [0.0; 2]); return Some(()) }; moved = Instant::now(); run(&["loadfile", &format!("fd://{}", f.into_raw_fd())]); }
                    "size" => if let [w, h] = numbers(rest)[..] && w > 0 && h > 0 && stride(w) as usize * h as usize * 4 <= SLOT { size = [w, h]; due = true; },
                    "free" => if let Some(b) = rest.parse().ok().and_then(|i: usize| busy.get_mut(i)) { *b = false; },
                    "pause" => { run(&["set", "pause", if on { "yes" } else { "no" }]); }
                    // The sound comes back where the film is now.
                    "sound" => { hear(on); run(&["ao-reload"]); }
                    // mpv takes the third power of it, so that it's heard to rise evenly.
                    "volume" => if let Ok(n @ 0..=100) = rest.parse::<u32>() { run(&["set", "volume", &n.to_string()]); },
                    "hide" => { hidden = on; due |= !on; }
"to" | "near" | "by" => if let Some((n, to)) = rest.split_once(' ') && let (Ok(n), Ok(to)) = (n.parse(), to.parse()) {
                        if ended { run(&["set", "pause", "no"]); }
                        seeks.ask(Seek { n, to, how: match word { "to" => How::Exact, "near" => How::Near, _ => How::By } });
                    },
                    _ => {}
                }
            }
            if !input.open { return Some(()); }
            let mut state = false;
            // What's been arrived at, with the place that is once mpv has told.
            let mut here = seeks.lost();
            loop {
                let e = call!(m, c"mpv_wait_event", (P, f64) -> *const MpvEvent, h, 0.0);
                match (*e).id {
                    0 => break,
                    1 => return Some(()),
                    // The end of a file: whether it went wrong comes first in what there's to know.
                    // How the command went, that it has begun, and that the film goes on from there.
                    5 if (*e).user == SEEK => here |= seeks.answered((*e).error >= 0),
                    20 => seeks.begun(),
                    21 => if seeks.arrived() && seeks.next.is_none() { call!(m, c"mpv_get_property_async", (P, u64, *const c_char, c_int) -> c_int, h, SEEK, c"time-pos".as_ptr(), 5); },
                    3 => {
                        let v = (*e).data as *const MpvProperty;
                        if (*e).error >= 0 && !v.is_null() && (*v).format == 5 { pos = *((*v).data as *const f64); }
                        here = true;
                    }
                    7 => if *((*e).data as *const c_int) == 4 { say(FAILED, [0; 3], [0.0; 2]); return Some(()); },
                    8 => {
                        (loaded, moved) = (true, Instant::now());
                        // It hasn't got to the first frame yet, so these are answered at once.
                        long = get(c"duration").unwrap_or(0.0);
                        (film, cover, sound) = (get(c"current-tracks/video/id").is_some(), flag(c"current-tracks/video/albumart") == Some(true), get(c"current-tracks/audio/id").is_some());
                        // A cover takes its time, but its size is known.
                        if cover { dims = [c"current-tracks/video/demux-w", c"current-tracks/video/demux-h"].map(|k| get(k).unwrap_or(0.0)); }
                        can = flag(c"seekable") != Some(false) || flag(c"partially-seekable") == Some(true);
                        if long > 0.0 && long < SHORT { run(&["set", "loop-file", "inf"]); }
                    }
                    22 => {
                        let v = &*((*e).data as *const MpvProperty);
                        let name = CStr::from_ptr(v.name).to_bytes();
                        let number = if v.format == 5 { *(v.data as *const f64) } else { 0.0 };
                        let yes = v.format == 3 && *(v.data as *const c_int) != 0;
                        match name { b"time-pos" => if v.format == 5 { if number != pos { moved = Instant::now(); } pos = number; }, b"pause" => { state |= paused != yes; paused = yes; } b"eof-reached" => { state |= ended != yes; ended = yes; } b"dwidth" => dims[0] = number, b"dheight" => dims[1] = number, _ => {} }
                    }
                    _ => {}
                }
            }
            if loaded && let Some((to, how)) = seeks.go(can) { moved = Instant::now(); run_as(SEEK, &["seek", &to, how]); }
            // One that can't be done is over at once.
            here |= !can && seeks.done != told_at;
            if here && seeks.on.is_none() { (spoke, told_at) = (Instant::now(), seeks.done); if !say(TIME, [0; 3], [pos, told_at as f64]) { return Some(()); } }
            if state { moved = Instant::now(); if !say(STATE, [paused as u32, ended as u32, 0], [pos, long]) { return Some(()); } }
            if loaded {
                let now = (dims[0] as u32, dims[1] as u32, sound as u32 | (cover as u32) << 1);
                if !film && !sound { say(FAILED, [0; 3], [0.0; 2]); return Some(()); }
                if now != told && (!film || now.0 > 0 && now.1 > 0) { told = now; if !say(SIZE, [now.0, now.1, now.2], [long, 0.0]) { return Some(()); } }
            }
            if call!(m, c"mpv_render_context_update", (P) -> u64, r) & 1 != 0 { (due, fresh) = (true, true); }
            // Out of sight the film goes on, but nobody draws it. Neither does it wait to be told how large it should be.
            let free = busy.iter().position(|b| !b);
            let blind = hidden || size[0] == 0 || told.0 == 0;
            if if blind { fresh } else { due && free.is_some() } {
                let [w, high] = if blind { [16; 2] } else { size };
                let i = free.unwrap_or(0);
                let (mut area, mut row) = ([w as c_int, high as c_int], stride(w) as usize * 4);
                // A new one waits for its time, one that's only drawn again doesn't.
                let (mut skip, mut wait) = (blind as c_int, fresh as c_int);
                let v = [MpvParam { kind: 17, data: area.as_mut_ptr().cast() }, MpvParam { kind: 18, data: c"bgr0".as_ptr() as P }, MpvParam { kind: 19, data: (&raw mut row).cast() }, MpvParam { kind: 20, data: at.add(i * SLOT) },
                    MpvParam { kind: 13, data: (&raw mut skip).cast() }, MpvParam { kind: 12, data: (&raw mut wait).cast() }, MpvParam { kind: 0, data: null_mut() }];
                let ok = call!(m, c"mpv_render_context_render", (P, *const MpvParam) -> c_int, r, v.as_ptr()) >= 0;
                (due, fresh) = (blind, false);
                if ok && !blind { busy[i] = true; spoke = Instant::now(); if !say(FRAME, [i as u32, w, high], [pos, told_at as f64]) { return Some(()); } }
            }
            // Between frames that stay for long, and in music.
            if loaded && spoke.elapsed() > Duration::from_millis(200) && !hidden { spoke = Instant::now(); if !say(TIME, [0; 3], [pos, told_at as f64]) { return Some(()); } }
            if going && moved.elapsed() > STUCK { say(FAILED, [0; 3], [0.0; 2]); return Some(()); }
        }
    }
}

/// Marks what's asked of mpv for a seek.
const SEEK: u64 = 1;
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum How { Exact, /** The nearest picture that can be had quickly. */ Near, By }
#[derive(Clone, Copy, PartialEq, Debug)]
struct Seek { n: u32, to: f64, how: How }
/// Goes to one place at a time. Of those asked for meanwhile, while a hand drags along, only the last counts.
#[derive(Default)]
struct Seeks {
    /// The one that's going on, how far it is, and since when.
    on: Option<(Seek, Stage, Instant)>,
    next: Option<Seek>,
    /// The number of the last one that's over.
    done: u32,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Stage { Asked, Taken, Begun }
impl Seeks {
    fn ask(&mut self, mut s: Seek) {
        // Steps add up.
        if s.how == How::By && let Some(o) = self.next && o.how == How::By { s.to += o.to; }
        self.next = Some(s);
    }
    /// What to ask mpv for now. If the file `can`'t be sought, it's over without that.
    fn go(&mut self, can: bool) -> Option<(String, &'static str)> {
        if self.on.is_some() { return None; }
        let s = self.next.take()?;
        if !can { self.done = s.n; return None; }
        let r = (format!("{:.3}", s.to), match s.how { How::Exact => "absolute+exact", How::Near => "absolute+keyframes", How::By => "relative+exact" });
        self.on = Some((s, Stage::Asked, Instant::now()));
        Some(r)
    }
    /// Whether it's over, as mpv didn't take it.
    fn answered(&mut self, well: bool) -> bool { if let Some(s) = &mut self.on && well { if s.1 == Stage::Asked { s.1 = Stage::Taken; } return false; } self.end() }
    /// mpv also goes back to the start by itself, but not between an answer and what follows from it.
    fn begun(&mut self) { if let Some(s) = &mut self.on && s.1 == Stage::Taken { s.1 = Stage::Begun; } }
    fn arrived(&mut self) -> bool { self.on.as_ref().is_some_and(|s| s.1 == Stage::Begun) && self.end() }
    /// Whether mpv dropped it without a word, so that nobody waits for ever.
    fn lost(&mut self) -> bool { self.on.as_ref().is_some_and(|s| s.1 != Stage::Begun && s.2.elapsed() > Duration::from_secs(2)) && self.end() }
    fn end(&mut self) -> bool {
        let Some((s, ..)) = self.on.take() else { return false };
        self.done = s.n;
        // Where the hand rests, it's to be the picture of that very place.
        if s.how == How::Near && self.next.is_none() { self.next = Some(Seek { how: How::Exact, ..s }); }
        true
    }
}

/// Commands, read without waiting for them alone.
struct Input { rest: Vec<u8>, open: bool }
impl Input {
    /// Until there's a command or mpv has something to say.
    fn wait(&mut self, wake: c_int, most: Option<Duration>) {
        if self.rest.contains(&b'\n') { return; }
        let mut f = [0, wake].map(|fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 });
        // SAFETY: two descriptors, both open. The counter behind the second is eight bytes.
        unsafe {
            libc::poll(f.as_mut_ptr(), 2, most.map_or(-1, |t| t.as_millis() as c_int));
            if f[1].revents != 0 { let mut n = 0u64; libc::read(wake, (&raw mut n).cast(), 8); }
        }
        if f[0].revents != 0 {
            let mut b = [0; 4096];
            // Not through the standard library's buffer, which `poll` knows nothing of.
            match (&mut std::mem::ManuallyDrop::new(unsafe { <std::fs::File as std::os::fd::FromRawFd>::from_raw_fd(0) }) as &mut std::fs::File).read(&mut b) { Ok(n) if n > 0 => self.rest.extend(&b[..n]), _ => self.open = false }
        }
    }
    fn line(&mut self) -> Option<String> {
        let n = self.rest.iter().position(|b| *b == b'\n')?;
        let l = self.rest.drain(..=n).take(n).collect();
        String::from_utf8(l).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn covers_have_the_shape_of_the_page() {
        assert_eq!([[595.0, 842.0], [842.0, 595.0], [2384.0, 3370.0], [14400.0, 3.0], [1.0, 1.0]].map(|s| whole(s, 256)), [Some([181, 256]), Some([256, 181]), Some([181, 256]), Some([256, 1]), Some([256, 256])]);
        assert_eq!([[0.0, 5.0], [-1.0, 5.0], [f64::NAN, 5.0], [f64::INFINITY, 5.0]].map(|s| whole(s, 256)), [None; 4]);
    }
    #[test]
    fn one_place_at_a_time() {
        let mut s = Seeks::default();
        let at = |n: u32, how| Seek { n, to: n as f64, how };
        s.ask(at(1, How::Near));
        assert_eq!(s.go(true), Some(("1.000".into(), "absolute+keyframes")));
        // What comes meanwhile waits, and only the last of it counts. What mpv did before it took this one isn't about it.
        for n in 2..5 { s.ask(at(n, How::Near)); }
        s.begun();
        assert!(s.go(true).is_none() && !s.arrived() && !s.answered(true));
        s.begun();
        assert!(s.arrived() && s.done == 1);
        assert_eq!(s.go(true), Some(("4.000".into(), "absolute+keyframes")));
        (s.answered(true), s.begun());
        // The hand rests, so the very picture follows.
        assert!(s.arrived() && s.done == 4);
        assert_eq!(s.go(true), Some(("4.000".into(), "absolute+exact")));
        // One that's refused, one mpv says nothing about, and a file that can't be sought.
        assert!(s.answered(false) && s.on.is_none() && s.next.is_none());
        (s.ask(at(4, How::By)), s.ask(at(5, How::By)));
        assert!(s.go(true) == Some(("9.000".into(), "relative+exact")) && !s.lost());
        s.on.as_mut().unwrap().2 -= Duration::from_secs(3);
        assert!(s.lost() && s.done == 5);
        s.ask(at(6, How::Exact));
        assert!(s.go(false).is_none() && s.done == 6 && s.on.is_none());
    }
}

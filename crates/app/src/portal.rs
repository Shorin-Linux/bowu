//! The file chooser for other programs, as a backend of xdg-desktop-portal.
//!
//! D-Bus starts this when it's needed. Every request gets a chooser of its own, this program run with
//! `--choose`, so nothing of a window ever loads here. It ends once there's been nothing to do for a while.

use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use qingqi::bus::{Bus, Msg, Took, Watch};
use crate::request::{Answer, Choice, Filter, Kind, Request, Rule, path};

const NAME: &std::ffi::CStr = c"org.freedesktop.impl.portal.desktop.bowu";
const PATH: &std::ffi::CStr = c"/org/freedesktop/portal/desktop";
const CHOOSER: &str = "org.freedesktop.impl.portal.FileChooser";
const IDLE: Duration = Duration::from_secs(30);

struct Open { call: Msg, handle: String, request: Request, child: Child, out: Vec<u8>, /** On whoever asked. */ caller: Option<Watch> }
struct Service { open: Vec<Open>, last: Instant }

pub fn serve() {
    if let Err(e) = run() { eprintln!("bowu: {e}"); std::process::exit(1); }
}

fn run() -> Result<(), String> {
    let mut bus = Bus::new(PATH, Service { open: vec![], last: Instant::now() }, Service::on)?;
    bus.own(NAME)?;
    let mut leaving = false;
    loop {
        bus.process()?;
        for i in 0..bus.state().open.len() { if bus.state().open[i].caller.is_none() { let from = bus.state().open[i].call.sender(); let w = bus.watch(&from); bus.state().open[i].caller = w; } }
        let s = bus.state();
        if s.open.is_empty() {
            if leaving { bus.flush(); return Ok(()); }
            // Calls that came before the name was given up still get their answer. Later ones start another of us.
            if s.last.elapsed() >= IDLE { bus.disown(NAME); leaving = true; continue; }
        }
        let mut fds: Vec<libc::pollfd> = s.open.iter().map(|o| libc::pollfd { fd: o.child.stdout.as_ref().map_or(-1, |f| f.as_raw_fd()), events: libc::POLLIN, revents: 0 }).collect();
        let idle = if s.open.is_empty() { (IDLE.saturating_sub(s.last.elapsed())).as_millis() as i64 + 1 } else { i64::MAX };
        let (fd, until) = bus.wants();
        fds.push(fd);
        let wait = if until == u64::MAX { i64::MAX } else { (until.saturating_sub(now()) / 1000) as i64 + (until > now()) as i64 }.min(idle);
        // SAFETY: the list is live and as long as said.
        unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, if wait == i64::MAX { -1 } else { wait.min(i32::MAX as i64) as i32 }); }
        let s = bus.state();
        for i in (0..s.open.len()).rev() { if fds[i].revents != 0 && s.open[i].read() { let o = s.open.remove(i); o.finish(); s.last = Instant::now(); } }
    }
}

fn now() -> u64 { let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 }; unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t); } t.tv_sec as u64 * 1_000_000 + t.tv_nsec as u64 / 1000 }

impl Service {
    fn on(&mut self, m: Msg) -> Took {
        self.last = Instant::now();
        match (m.interface().as_str(), m.member().as_str()) {
            (CHOOSER, member) => {
                let kind = match member { "OpenFile" => Kind::Open, "SaveFile" => Kind::Save, "SaveFiles" => Kind::SaveFiles, _ => return Took::No };
                let Some((handle, request)) = parse(&m, kind) else { return Took::Bad };
                match start(&request) {
                    Ok(child) => self.open.push(Open { call: m, handle, request, child, out: vec![], caller: None }),
                    Err(e) => { eprintln!("bowu: {}", trf!("couldn't open the chooser: {e}", "打不开选择器：{e}")); respond(&m, &request, None); }
                }
                Took::Yes
            }
            ("org.freedesktop.impl.portal.Request", "Close") => {
                let (path, from) = (m.path(), m.sender());
                let Some(i) = self.open.iter().position(|o| o.handle == path && o.call.sender() == from) else { return Took::No };
                let mut o = self.open.remove(i);
                o.child.kill().ok();
                o.child.wait().ok();
                m.reply(|_| {});
                respond(&o.call, &o.request, None);
                Took::Yes
            }
            // Nobody is left to get the answer.
            ("org.freedesktop.DBus", "NameOwnerChanged") => {
                let Some(name) = m.text() else { return Took::Bad };
                for mut o in self.open.extract_if(.., |o| o.call.sender() == name) { o.child.kill().ok(); o.child.wait().ok(); }
                Took::Yes
            }
            // Whoever connects asks for these first. There are none.
            ("org.freedesktop.DBus.Properties", "GetAll") => { m.reply(|r| r.put_list(c"{sv}", || {})); Took::Yes }
            _ => Took::No,
        }
    }
}

fn start(r: &Request) -> std::io::Result<Child> {
    // Not by its path: an update may have put another version there.
    let mut c = Command::new("/proc/self/exe");
    qingqi::process::die_with_us(&mut c);
    let mut child = c.arg("--choose").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
    // It reads all of this before anything else.
    if let Err(e) = child.stdin.take().unwrap().write_all(r.write().as_bytes()) { child.kill().ok(); child.wait().ok(); return Err(e); }
    Ok(child)
}

impl Open {
    /// Takes in what the chooser says. True once it's through.
    fn read(&mut self) -> bool {
        let mut b = [0; 65536];
        match self.child.stdout.as_mut().map(|o| o.read(&mut b)) { Some(Ok(n)) if n > 0 => { self.out.extend_from_slice(&b[..n]); false } Some(Err(e)) if e.kind() == std::io::ErrorKind::Interrupted => false, _ => true }
    }
    fn finish(mut self) {
        self.child.wait().ok();
        respond(&self.call, &self.request, Answer::read(&String::from_utf8_lossy(&self.out)));
    }
}

fn respond(call: &Msg, r: &Request, a: Option<Answer>) {
    call.reply(|m| {
        m.put_number(match a { Some(Answer::Chosen { .. }) => 0, Some(Answer::Cancelled) => 1, None => 2 });
        m.put_list(c"{sv}", || {
            let Some(Answer::Chosen { uris, filter, choices }) = &a else { return };
            m.put_option("uris", c"as", || m.put_list(c"s", || for u in uris { m.put_text(u); }));
            if !choices.is_empty() { m.put_option("choices", c"a(ss)", || m.put_list(c"(ss)", || for (i, v) in choices { m.put_tuple(c"ss", || { m.put_text(i); m.put_text(v); }); })); }
            if let Some(f) = r.filters.get(*filter) {
                m.put_option("current_filter", c"(sa(us))", || m.put_tuple(c"sa(us)", || {
                    m.put_text(&f.name);
                    m.put_list(c"(us)", || for x in &f.rules { let (n, s) = match x { Rule::Glob(s) => (0, s), Rule::Mime(s) => (1, s) }; m.put_tuple(c"us", || { m.put_number(n); m.put_text(s); }); });
                }));
            }
            if r.kind == Kind::Open { m.put_option("writable", c"b", || m.put_flag(true)); }
        });
    });
}

fn filter(m: &Msg) -> Option<Filter> {
    m.tuple(c"sa(us)", || Some(Filter { name: m.text()?, rules: m.list(c"(us)", || m.tuple(c"us", || { let (n, s) = (m.number()?, m.text()?); Some(if n == 1 { Rule::Mime(s) } else { Rule::Glob(s) }) }))? }))
}
fn choice(m: &Msg) -> Option<Choice> {
    m.tuple(c"ssa(ss)s", || {
        let (id, label) = (m.text()?, m.text()?);
        let options = m.list(c"(ss)", || m.tuple(c"ss", || Some((m.text()?, m.text()?))))?;
        let value = m.text()?;
        // An answer has to be one of those offered.
        let value = if options.is_empty() { if value == "true" { value } else { "false".into() } } else if options.iter().any(|o| o.0 == value) { value } else { options[0].0.clone() };
        Some(Choice { id, label, options, value })
    })
}

/// The path of the request's own object, and what it asks for.
fn parse(m: &Msg, kind: Kind) -> Option<(String, Request)> {
    let handle = m.text_of(b'o')?;
    m.text()?;
    let mut r = Request { kind, parent: m.text()?, title: m.text()?, ..Default::default() };
    let (mut current, mut file) = (None, None);
    m.options(|k, t| {
        match (k, t) {
            ("accept_label", "s") => r.accept = m.text()?,
            ("multiple", "b") => r.multiple = m.flag()?,
            ("directory", "b") => r.directory = m.flag()?,
            ("current_name", "s") => r.name = m.text()?,
            ("current_folder", "ay") => r.folder = Some(path(m.bytes()?)),
            ("current_file", "ay") => file = Some(path(m.bytes()?)),
            ("files", "aay") => r.files = m.list(c"ay", || m.bytes())?.into_iter().map(path).collect(),
            ("filters", "a(sa(us))") => r.filters = m.list(c"(sa(us))", || filter(m))?,
            ("current_filter", "(sa(us))") => current = Some(filter(m)?),
            ("choices", "a(ssa(ss)s)") => r.choices = m.list(c"(ssa(ss)s)", || choice(m))?,
            _ => return Some(false),
        }
        Some(true)
    })?;
    if let Some(c) = current { r.filter = r.filters.iter().position(|f| *f == c).unwrap_or_else(|| { r.filters.push(c); r.filters.len() - 1 }); }
    if let Some(f) = file && kind == Kind::Save && let (Some(d), Some(n)) = (f.parent(), f.file_name()) { r.name = n.to_string_lossy().into_owned(); r.folder = Some(d.into()); }
    Some((handle, r))
}

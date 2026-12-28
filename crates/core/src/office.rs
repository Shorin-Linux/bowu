//! The words in office files, without how they look: documents, sheets as a grid, and slides one after the other.
//!
//! All of these are XML in a zip. Someone else gets the parts out, and may stop at any time: what's been found by then is
//! in `Doc`. The files come from many programs, so whatever isn't known is passed over, and nothing is taken for granted.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::rc::Rc;
use std::sync::Mutex;

use crate::numbers;
use crate::peek::{TEXT, Text, columns, tidy};
use crate::xml::{Event, Reader};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind { Words, Sheets, Slides, /** Any of the three from LibreOffice and others. It says itself which. */ Open }
/// What's in a file of this type, if it can be read.
pub fn kind(mime: &str) -> Option<Kind> {
    let m = mime.strip_prefix("application/vnd.")?;
    if let Some(m) = m.strip_prefix("oasis.opendocument.") { return ["text", "spreadsheet", "presentation"].contains(&m.strip_suffix("-template").unwrap_or(m)).then_some(Kind::Open); }
    match m {
        "openxmlformats-officedocument.wordprocessingml.document" | "openxmlformats-officedocument.wordprocessingml.template" | "ms-word.document.macroEnabled.12" | "ms-word.template.macroEnabled.12" => Some(Kind::Words),
        "openxmlformats-officedocument.spreadsheetml.sheet" | "openxmlformats-officedocument.spreadsheetml.template" | "ms-excel.sheet.macroEnabled.12" | "ms-excel.template.macroEnabled.12" => Some(Kind::Sheets),
        "openxmlformats-officedocument.presentationml.presentation" | "openxmlformats-officedocument.presentationml.template" | "openxmlformats-officedocument.presentationml.slideshow"
            | "ms-powerpoint.presentation.macroEnabled.12" | "ms-powerpoint.template.macroEnabled.12" | "ms-powerpoint.slideshow.macroEnabled.12" => Some(Kind::Slides),
        _ => None,
    }
}

/// Where the parts come from. Each call goes through the file once.
pub trait Parts {
    /// Hands over the parts whose names `want` takes, in the order they're in, until `with` says that's enough.
    fn each(&mut self, want: &dyn Fn(&str) -> bool, with: &mut dyn FnMut(&str, &mut dyn Read) -> bool);
    /// Hands over one part. False if it isn't there.
    fn one(&mut self, name: &str, with: &mut dyn FnMut(&mut dyn Read)) -> bool { let mut there = false; self.each(&|n| same(n, name), &mut |_, r| { there = true; with(r); false }); there }
}
/// Capitals don't count, nor does where it's said to start.
fn same(a: &str, b: &str) -> bool { a.trim_start_matches('/').eq_ignore_ascii_case(b.trim_start_matches('/')) }

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum End { Read, Locked, /** It isn't what it says it is. */ Failed, /** There's nothing to get its parts out with. */ Missing }

/// What's been found so far.
#[derive(Default)]
pub struct Doc { out: String, heads: Vec<(u32, u32)>, grids: Vec<Grid>, words: HashMap<u32, String>, /** There's more than is kept. */ full: bool }
#[derive(Default)]
struct Grid { name: String, rows: Vec<(u32, Vec<(u32, Cell)>)>, cells: usize }
struct Cell { text: String, /** Where its text is, if that comes later. */ word: Option<u32>, right: bool }

/// No more cells than are ever shown, how much of one is kept, how wide a column gets, and a line.
const CELLS: usize = 20_000;
const CELL: usize = 200;
const WIDE: usize = 24;
const LINE: usize = 400;
/// As deep as paragraphs, tables and lists may be in one another.
const DEEP: usize = 64;

impl Doc {
    /// Adds a line, unless that's enough. Never more than one empty line in a row.
    fn line(&mut self, s: &str, head: bool) -> bool {
        if self.out.len() >= TEXT { self.full = true; return false; }
        let mut s = tidy(s);
        s.truncate(s.trim_end().len());
        if s.is_empty() { if !self.out.is_empty() && !self.out.ends_with("\n\n") { self.out.push('\n'); } return true; }
        let from = self.out.len() as u32;
        self.out.push_str(&s);
        if head { self.heads.push((from, self.out.len() as u32)); }
        self.out.push('\n');
        true
    }
    /// The text to show. `cut` if not all of it was read.
    pub fn finish(mut self, cut: bool) -> Text {
        let (grids, words) = (std::mem::take(&mut self.grids), std::mem::take(&mut self.words));
        let flat = !grids.is_empty();
        for g in &grids {
            if grids.len() > 1 { if !self.line("", false) || !self.line(&g.name, true) { break; } }
            if !g.lines(&words, |s| self.line(s, false)) { break; }
        }
        let end = self.out.trim_end().len();
        let end = if end > TEXT { self.out.floor_char_boundary(TEXT) } else { end };
        self.full |= end < self.out.trim_end().len();
        self.out.truncate(end);
        self.heads.retain_mut(|h| { h.1 = h.1.min(end as u32); h.0 < h.1 });
        Text { text: self.out, more: self.full || cut, heads: self.heads, flat }
    }
    pub fn is_empty(&self) -> bool { self.out.is_empty() && self.grids.iter().all(|g| g.rows.is_empty()) }
}

impl Grid {
    /// Each row as a line, with the columns below one another. Columns without anything are left out.
    fn lines(&self, words: &HashMap<u32, String>, mut say: impl FnMut(&str) -> bool) -> bool {
        // Without its text there, reading ended before it came. How wide "…" is depends on the font.
        let text = |c: &Cell| c.word.map_or_else(|| c.text.clone(), |w| words.get(&w).cloned().unwrap_or("..".into()));
        let long = |s: &str| s.chars().map(columns).sum::<usize>();
        // A title over the whole table goes past its column.
        let alone = |r: &[(u32, Cell)]| r.len() == 1 && !r[0].1.right;
        let mut wide: BTreeMap<u32, usize> = BTreeMap::new();
        for (_, r) in self.rows.iter().filter(|r| !alone(&r.1)) { for (i, c) in r { let w = wide.entry(*i).or_default(); *w = (*w).max(long(&text(c)).min(WIDE)); } }
        let mut before = self.rows.first().map_or(0, |r| r.0);
        for (n, r) in &self.rows {
            if *n > before + 1 && !say("") { return false; }
            before = *n;
            if alone(r) { if !say(&text(&r[0].1)) { return false; } continue; }
            let (mut line, mut at, mut cells) = (String::new(), 0, r.iter().peekable());
            for (i, w) in &wide {
                if cells.peek().is_none() || at > LINE { break; }
                let Some((_, c)) = cells.next_if(|c| c.0 == *i) else { line.extend(std::iter::repeat_n(' ', w + 2)); at += w + 2; continue };
                let mut s = text(c);
                if long(&s) > *w { let mut n = 2; s = s.chars().take_while(|c| { n += columns(*c); n <= *w }).chain(['.', '.']).collect(); }
                let gap = std::iter::repeat_n(' ', w.saturating_sub(long(&s)));
                if c.right { line.extend(gap); line.push_str(&s); } else { line.push_str(&s); line.extend(gap); }
                line.push_str("  ");
                at += w + 2;
            }
            if !say(&line) { return false; }
        }
        true
    }
    fn add(&mut self, row: u32, mut cells: Vec<(u32, Cell)>) {
        cells.retain(|c| c.1.word.is_some() || !c.1.text.is_empty());
        if cells.is_empty() { return; }
        // One that lies about its order still gets every column in its place.
        cells.sort_by_key(|c| c.0);
        cells.dedup_by_key(|c| c.0);
        self.cells += cells.len();
        self.rows.push((row, cells));
    }
}
fn cell(s: &str) -> String { let s = tidy(s).replace('\n', " "); let s = s.trim(); s[..s.floor_char_boundary(CELL)].into() }

/// Reads as much as is shown.
pub fn read(kind: Kind, p: &mut dyn Parts, doc: &Mutex<Doc>) -> End {
    let r = match kind { Kind::Words => words(p, doc), Kind::Sheets => sheets(p, doc), Kind::Slides => slides(p, doc), Kind::Open => return open(p, doc) };
    if r.is_some() { End::Read } else { End::Failed }
}

/// What a part is linked to: by each link's name where that is, and what kind of thing it is.
fn links(p: &mut dyn Parts, part: &str) -> HashMap<String, (String, String)> {
    let (dir, name) = part.rsplit_once('/').unwrap_or(("", part));
    let mut v = HashMap::new();
    p.one(&format!("{dir}/_rels/{name}.rels"), &mut |r| {
        let mut r = Reader::new(r);
        loop {
            match r.next() {
                Event::Start if r.name == "Relationship" => if let (Some(id), Some(to), Some(what)) = (r.attr("Id"), r.attr("Target"), r.attr("Type")) && v.len() < 100_000 { v.insert(id.to_owned(), (path(dir, to), what.rsplit('/').next().unwrap_or("").to_owned())); },
                Event::Over => break,
                _ => {}
            }
        }
    });
    v
}
/// Where something is that's named from inside `dir`.
fn path(dir: &str, to: &str) -> String {
    if to.starts_with('/') { return to.trim_start_matches('/').into(); }
    let mut v: Vec<&str> = dir.split('/').filter(|s| !s.is_empty()).collect();
    for s in to.split('/') { match s { "" | "." => {} ".." => { v.pop(); } s => v.push(s) } }
    v.join("/")
}
/// The part everything starts from.
fn main(p: &mut dyn Parts, usual: &str) -> String { links(p, "").into_values().find(|l| l.1 == "officeDocument").map_or(usual.into(), |l| l.0) }
fn linked(l: &HashMap<String, (String, String)>, what: &str) -> Option<String> { l.values().find(|l| l.1 == what).map(|l| l.0.clone()) }
/// Something is only on if it doesn't say it's off.
fn on(v: Option<&str>) -> bool { !matches!(v, Some("0" | "false" | "off")) }

/// Paragraphs and tables, whichever way they're in one another. A table's row becomes a line, and whatever is in its cells is on it.
#[derive(Default)]
struct Flow { paras: Vec<Para>, rows: Vec<Row>, /** Done, with whether each is a heading. */ lines: Vec<(String, bool)> }
#[derive(Default)]
struct Para { text: String, style: String, list: Option<String>, level: Option<usize>, head: bool, /** Whether its last bit was above or below the line. */ set: Set }
#[derive(Default)]
struct Row { cells: Vec<String>, now: Vec<String> }
/// The sign for being above the line or below it.
type Set = Option<char>;
/// What keeps the next bit apart where it would look like more of the same number: 10⁵ isn't 105.
fn apart<'a>(to: &mut String, s: &'a str, set: Set, was: &mut Set) -> &'a str {
    let Some(c) = s.chars().next() else { return s };
    // One number above a slash and one below it are a fraction, and not a power.
    if set == Some('_') && c.is_ascii_digit() && to.ends_with(['/', '⁄']) && let Some(at) = to.rfind('^') && to[at + 1..].trim_end_matches(['/', '⁄']).bytes().all(|b| b.is_ascii_digit()) { to.replace_range(at..=at, " "); }
    let last = to.chars().last().unwrap_or(' ');
    if *was != set {
        match set {
            Some('^') if (c.is_ascii_digit() || "+-–−±".contains(c)) && !last.is_whitespace() => { to.push('^'); if "–−".contains(c) { to.push('-'); *was = set; return &s[c.len_utf8()..]; } }
            Some(m) if c.is_ascii_digit() && last.is_ascii_digit() => to.push(m),
            None if c.is_ascii_digit() && (last.is_ascii_digit() || *was == Some('=') && !last.is_whitespace()) => to.push(' '),
            _ => {}
        }
    }
    *was = set;
    s
}
fn above(v: Option<&str>) -> Set { match v { Some("superscript") => Some('^'), Some("subscript") => Some('_'), _ => None } }
impl Flow {
    fn bit(&mut self, s: &str, set: Set) { if let Some(p) = self.paras.last_mut() && p.text.len() <= TEXT { let s = apart(&mut p.text, s, set, &mut p.set); p.text.push_str(s); } }
    fn formula(&mut self, s: &str) { if let Some(p) = self.paras.last_mut() && p.text.len() <= TEXT { beside(&mut p.text, s); p.set = Some('='); } }
    fn text(&mut self, s: &str) { if let Some(p) = self.paras.last_mut() && p.text.len() <= TEXT { p.text.push_str(s); } }
    fn begin(&mut self) { if self.paras.len() < DEEP { self.paras.push(Para::default()); } }
    fn line(&mut self, s: String, head: bool) { match self.rows.last_mut() { Some(r) => if !s.trim().is_empty() { r.now.push(s.trim().replace('\n', " ")); }, None => self.lines.push((s, head)) } }
    fn row(&mut self) { if self.rows.len() < DEEP { self.rows.push(Row::default()); } }
    fn cell(&mut self) { if let Some(r) = self.rows.last_mut() { let s = std::mem::take(&mut r.now).join(" "); r.cells.push(s); } }
    fn row_over(&mut self) { if let Some(r) = self.rows.pop() && r.cells.iter().any(|c| !c.is_empty()) { self.line(r.cells.join(" | "), false); } }
    /// Hands on what's done. False once that's enough.
    fn give(&mut self, doc: &Mutex<Doc>) -> bool { if self.lines.is_empty() { return true; } let mut d = doc.lock().unwrap(); self.lines.drain(..).all(|(s, h)| d.line(&s, h)) }
}

// Formulas

/// Adds something that's more than letters, so that it doesn't run into those before it.
fn beside(to: &mut String, s: &str) { if to.ends_with(|c: char| c.is_ascii_alphanumeric()) && s.starts_with(|c: char| c.is_ascii_alphanumeric()) { to.push(' '); } to.push_str(s); }
/// In brackets, if it's more than one thing.
fn held(s: &str) -> String {
    let mut deep = 0;
    let whole = s.starts_with('(') && s.ends_with(')') && s.char_indices().all(|(i, c)| { deep += (c == '(') as i32 - (c == ')') as i32; deep > 0 || i + 1 == s.len() });
    if whole || s.chars().all(|c| c.is_alphanumeric() || c == '.') { s.into() } else { format!("({s})") }
}
/// The formula that has just started, on one line, if that can be done without changing what it says.
fn formula(r: &mut Reader) -> String { let mut ok = true; let s = math(r, 0, &mut ok); if ok { s } else { "…".into() } }
fn math(r: &mut Reader, deep: usize, ok: &mut bool) -> String {
    let (mut out, mut built) = (String::new(), false);
    loop {
        match r.next() {
            Event::Start => {}
            Event::Text => continue,
            Event::End | Event::Over => return out,
        }
        if deep > 30 || out.len() > TEXT { *ok = false; r.skip(); continue; }
        let name = r.name.clone();
        let s = match name.as_str() {
            "r" => {
                let mut s = String::new();
                loop { match r.next() { Event::Start if r.name == "t" => while let Event::Text = r.next() { s.push_str(&r.text); }, Event::Start => r.skip(), Event::Text => {} Event::End | Event::Over => break } }
                if built { beside(&mut out, &s); } else { out.push_str(&s); }
                built = false;
                continue;
            }
            "oMath" | "box" | "borderBox" | "e" | "ins" | "smartTag" | "hyperlink" | "sdt" | "sdtContent" => math(r, deep + 1, ok),
            n if n.ends_with("Pr") || n.starts_with("bookmark") || n == "proofErr" || PASSED.contains(&n) => { r.skip(); continue; }
            "f" | "sSup" | "sSub" | "sSubSup" | "rad" | "d" | "func" => {
                let (mut v, mut how) = (HashMap::<String, Vec<String>>::new(), HashMap::<String, String>::new());
                loop {
                    match r.next() {
                        Event::Start if r.name.ends_with("Pr") => { let mut n = 0; loop { match r.next() { Event::Start => { n += 1; how.insert(r.name.clone(), r.attr("val").unwrap_or("").into()); } Event::End if n == 0 => break, Event::End => n -= 1, Event::Over => break, _ => {} } } }
                        Event::Start => { let n = r.name.clone(); let s = math(r, deep + 1, ok).trim().to_owned(); v.entry(n).or_default().push(s); }
                        Event::Text => {}
                        Event::End | Event::Over => break,
                    }
                }
                let mut part = |n: &str| { let s = v.get(n).map_or(String::new(), |v| v.join(" ")); if s.is_empty() { *ok = false; } s };
                match name.as_str() {
                    "f" => { let s = format!("{}/{}", held(&part("num")), held(&part("den"))); if how.get("type").is_some_and(|t| t == "noBar") { *ok = false; } s }
                    "sSup" => format!("{}^{}", held(&part("e")), held(&part("sup"))),
                    "sSub" => format!("{}_{}", held(&part("e")), held(&part("sub"))),
                    "sSubSup" => format!("{}_{}^{}", held(&part("e")), held(&part("sub")), held(&part("sup"))),
                    "rad" => { let s = format!("√{}", held(&part("e"))); if v.get("deg").is_some_and(|d| d.iter().any(|d| !d.is_empty())) { *ok = false; } s }
                    "func" => { let s = part("fName"); let e = part("e"); if e.starts_with('(') { s + &e } else { format!("{s} {e}") } }
                    _ => { let sign = |n: &str, usual: &str| how.get(n).cloned().unwrap_or(usual.into()); part("e"); format!("{}{}{}", sign("begChr", "("), v.get("e").map_or(String::new(), |v| v.join(&sign("sepChr", "|"))), sign("endChr", ")")) }
                }
            }
            // Sums, matrices and what stands above one another have no line of their own.
            _ => { *ok = false; r.skip(); continue; }
        };
        beside(&mut out, &s);
        built = true;
    }
}

// Word

#[derive(Default)]
struct Style { based: String, head: Option<bool>, list: Option<String>, level: Option<usize>, hidden: Option<bool>, set: Option<char> }
fn styles(r: &mut dyn Read) -> HashMap<String, Style> {
    let (mut r, mut v, mut id) = (Reader::new(r), HashMap::<String, Style>::new(), String::new());
    loop {
        match r.next() {
            Event::Start => {
                if r.name == "style" { id = r.attr("styleId").unwrap_or("").into(); if v.len() < 20_000 { v.insert(id.clone(), Style::default()); } continue; }
                let Some(s) = v.get_mut(&id) else { continue };
                let val = r.attr("val");
                match r.name.as_str() {
                    "name" => if val.is_some_and(|n| n.eq_ignore_ascii_case("title") || n.to_lowercase().starts_with("heading ")) { s.head = Some(true); },
                    "basedOn" => s.based = val.unwrap_or("").into(),
                    "outlineLvl" => s.head = Some(val.and_then(|n| n.parse().ok()).is_some_and(|n: u8| n < 9)),
                    "numId" => s.list = val.map(Into::into),
                    "ilvl" => s.level = val.and_then(|n| n.parse().ok()),
                    "vanish" => s.hidden = Some(on(val)),
                    "vertAlign" => s.set = above(val),
                    // How a table's first row looks isn't about the style.
                    "tblStylePr" => r.skip(),
                    _ => {}
                }
            }
            Event::End if r.name == "style" => id.clear(),
            Event::Over => return v,
            _ => {}
        }
    }
}
/// What a style says of something, or the one it's based on.
fn says<T>(v: &HashMap<String, Style>, id: &str, what: impl Fn(&Style) -> Option<T>) -> Option<T> {
    let mut id = id;
    for _ in 0..12 { let s = v.get(id)?; if let Some(t) = what(s) { return Some(t); } id = &s.based; }
    None
}

#[derive(Clone)]
struct Level { kind: String, text: String, from: u32 }
/// The marks of lists, by the number each list has, and where each has got to.
#[derive(Default)]
struct Lists { kinds: HashMap<String, Vec<Level>>, of: HashMap<String, String>, at: HashMap<String, Vec<u32>>, /** Where a list starts again, for each level, until it has. */ again: HashMap<String, Vec<(usize, u32)>> }
impl Lists {
    fn read(r: &mut dyn Read) -> Self {
        let (mut r, mut v, mut kind, mut num, mut level) = (Reader::new(r), Lists::default(), String::new(), String::new(), usize::MAX);
        loop {
            let e = r.next();
            if e == Event::Over { return v; }
            if e != Event::Start { continue; }
            let val = r.attr("val").unwrap_or("");
            match r.name.as_str() {
                "abstractNum" => { kind = r.attr("abstractNumId").unwrap_or("").into(); if v.kinds.len() < 20_000 { v.kinds.insert(kind.clone(), vec![Level { kind: "decimal".into(), text: String::new(), from: 1 }; 9]); } }
                "num" => num = r.attr("numId").unwrap_or("").into(),
                "abstractNumId" => { if v.of.len() < 20_000 { v.of.insert(num.clone(), val.into()); } }
                "lvlOverride" => { level = r.attr("ilvl").and_then(|n| n.parse().ok()).unwrap_or(usize::MAX); kind.clear(); }
                "startOverride" => if level < 9 && let Ok(n) = val.parse() && v.again.len() < 20_000 { v.again.entry(num.clone()).or_default().push((level, n)); },
                "lvl" => level = r.attr("ilvl").and_then(|n| n.parse().ok()).unwrap_or(usize::MAX),
                n @ ("numFmt" | "lvlText" | "start") => if let Some(l) = v.kinds.get_mut(&kind).and_then(|k| k.get_mut(level)) { match n { "numFmt" => l.kind = val.into(), "lvlText" => l.text = val.into(), _ => l.from = val.parse().unwrap_or(1) } },
                _ => {}
            }
        }
    }
    /// What goes before the next one in it.
    fn mark(&mut self, list: &str, level: usize) -> Option<String> {
        if list == "0" { return None; }
        let Some((kind, levels)) = self.of.get(list).and_then(|k| Some((k, self.kinds.get(k)?))) else { return Some("• ".into()) };
        let level = level.min(8);
        let at = self.at.entry(kind.clone()).or_default();
        for (l, n) in self.again.remove(list).unwrap_or_default() { if at.len() > l { at[l] = u32::saturating_sub(n, 1); at.truncate(l + 1); } else if l == at.len() { at.push(u32::saturating_sub(n, 1)); } }
        // Those further in start again, and those further out have at least begun.
        at.truncate(level + 1);
        while at.len() <= level { at.push(levels[at.len()].from.saturating_sub((at.len() == level) as u32)); }
        at[level] = at[level].saturating_add(1);
        let l = &levels[level];
        if l.kind == "bullet" { return Some("• ".into()); }
        if l.kind == "none" { return None; }
        let mut s = l.text.clone();
        for (i, n) in at.iter().enumerate() { s = s.replace(&format!("%{}", i + 1), &numbers::counted(*n, &levels[i].kind)); }
        (!s.trim().is_empty()).then(|| spaced(s.trim()))
    }
}

/// A Chinese mark has its room already.
fn spaced(s: &str) -> String { if s.ends_with(['、', '）', '．']) { s.into() } else { format!("{s} ") } }

/// What was taken out, what's there a second time for older programs, what something looked like before, and how a word is said.
const PASSED: [&str; 11] = ["del", "moveFrom", "Fallback", "rt", "pPrChange", "rPrChange", "tblPrChange", "trPrChange", "tcPrChange", "sectPrChange", "numberingChange"];

fn words(p: &mut dyn Parts, doc: &Mutex<Doc>) -> Option<()> {
    let part = main(p, "word/document.xml");
    let near = links(p, &part);
    let (mut style, mut lists) = (HashMap::new(), Lists::default());
    if let Some(f) = linked(&near, "styles") { p.one(&f, &mut |r| style = styles(r)); }
    if let Some(f) = linked(&near, "numbering") { p.one(&f, &mut |r| lists = Lists::read(r)); }
    let mut well = false;
    p.one(&part, &mut |r| {
        let (mut r, mut f) = (Reader::new(r), Flow::default());
        // For each field that's open, whether this is still what it's made from.
        let mut fields: Vec<bool> = vec![];
        let (mut run, mut word, mut hidden, mut set) = (false, false, false, None);
        loop {
            match r.next() {
                Event::Start => match r.name.as_str() {
                    "body" => well = true,
                    n if PASSED.contains(&n) => r.skip(),
                    // In a box, it may be in another one's run.
                    "p" => { run = false; f.begin(); }
                    "r" => (run, hidden, set) = (true, false, None),
                    "oMath" => { let s = formula(&mut r); if !fields.contains(&true) { f.formula(&s); } }
                    "vertAlign" if run => set = above(r.attr("val")),
                    "t" => word = true,
                    "tr" => f.row(),
                    "vanish" if run => hidden = on(r.attr("val")),
                    "rStyle" if run => { let id = r.attr("val").unwrap_or(""); hidden |= says(&style, id, |s| s.hidden).unwrap_or(false); set = says(&style, id, |s| s.set); }
                    "fldChar" => match r.attr("fldCharType") { Some("begin") => if fields.len() < DEEP { fields.push(true); }, Some("separate") => if let Some(l) = fields.last_mut() { *l = false; }, Some("end") => { fields.pop(); } _ => {} },
                    n @ ("tab" | "ptab" | "br" | "cr" | "noBreakHyphen") if run && !hidden && !fields.contains(&true) => { let s = match n { "tab" | "ptab" => "\t", "noBreakHyphen" => "-", _ => "\n" }; f.text(s); }
                    n if !run => if let Some(q) = f.paras.last_mut() {
                        let val = r.attr("val");
                        match n { "pStyle" => q.style = val.unwrap_or("").into(), "numId" => q.list = val.map(Into::into), "ilvl" => q.level = val.and_then(|n| n.parse().ok()), "outlineLvl" => q.head = val.and_then(|n| n.parse().ok()).is_some_and(|n: u8| n < 9), _ => {} }
                    },
                    _ => {}
                },
                Event::Text if word && !hidden && !fields.contains(&true) => f.bit(&r.text, set),
                Event::End => match r.name.as_str() {
                    "t" => word = false,
                    "r" => (run, hidden) = (false, false),
                    "tc" => f.cell(),
                    "tr" => f.row_over(),
                    "p" => if let Some(q) = f.paras.pop() {
                        let head = q.head || says(&style, &q.style, |s| s.head).unwrap_or(false);
                        let level = q.level.or_else(|| says(&style, &q.style, |s| s.level)).unwrap_or(0).min(8);
                        let list = q.list.or_else(|| says(&style, &q.style, |s| s.list.clone()));
                        let mark = if q.text.trim().is_empty() { None } else { list.and_then(|l| lists.mark(&l, level)) };
                        let s = match mark { Some(m) if head => m + &q.text, Some(m) => "  ".repeat(level) + &m + &q.text, None => q.text };
                        f.line(s, head);
                    },
                    _ => {}
                },
                Event::Over => break,
                _ => {}
            }
            if !f.give(doc) { return; }
        }
        // The end of it may be missing.
        while let Some(q) = f.paras.pop() { f.line(q.text, false); }
        while !f.rows.is_empty() { f.cell(); f.row_over(); }
        f.give(doc);
    });
    well.then_some(())
}

// PowerPoint

/// A slide's number, with its title if it has one, and what's on it.
fn slide(n: usize, title: &str, lines: Vec<(String, bool)>) -> Vec<(String, bool)> { [(String::new(), false), (format!("{n}  {}", title.replace('\n', " ").trim()), true)].into_iter().chain(lines).collect() }

fn slides(p: &mut dyn Parts, doc: &Mutex<Doc>) -> Option<()> {
    let part = main(p, "ppt/presentation.xml");
    let (mut order, mut well) = (vec![], false);
    p.one(&part, &mut |r| {
        let mut r = Reader::new(r);
        loop { match r.next() { Event::Start => match r.name.as_str() { "presentation" => well = true, "sldId" => if let Some(id) = r.linked("id") && order.len() < 20_000 { order.push(id.to_owned()); }, _ => {} }, Event::Over => break, _ => {} } }
    });
    if !well { return None; }
    let near = links(p, &part);
    let place: HashMap<String, usize> = order.iter().enumerate().filter_map(|(i, id)| Some((near.get(id)?.0.to_lowercase(), i))).collect();
    let at = |n: &str| place.get(n.trim_start_matches('/').to_lowercase().as_str()).copied();
    // They're in the file in any order, and wait here for those before them.
    let (mut ready, mut next, mut kept) = (BTreeMap::new(), 0, 0);
    p.each(&|n| at(n).is_some(), &mut |n, r| {
        let i = at(n).unwrap_or(0);
        let Some((title, lines)) = one_slide(r) else { ready.insert(i, vec![]); return true };
        kept += title.len() + lines.iter().map(|l| l.0.len()).sum::<usize>();
        ready.insert(i, slide(i + 1, &title, lines));
        while let Some(v) = ready.remove(&next) {
            next += 1;
            let mut d = doc.lock().unwrap();
            if !v.iter().all(|(s, h)| d.line(s, *h)) { return false; }
        }
        kept < 8 << 20
    });
    // One may be missing.
    let mut d = doc.lock().unwrap();
    for (s, h) in ready.into_values().flatten() { if !d.line(&s, h) { break; } }
    Some(())
}
/// Nothing if it isn't shown.
fn one_slide(r: &mut dyn Read) -> Option<(String, Vec<(String, bool)>)> {
    let (mut r, mut f, mut title) = (Reader::new(r), Flow::default(), String::new());
    let (mut word, mut is_title, mut size, mut set) = (false, false, 0, None);
    loop {
        match r.next() {
            Event::Start => match r.name.as_str() {
                "sld" if !on(r.attr("show").or(Some("1"))) => return None,
                "Fallback" => r.skip(),
                "r" => set = None,
                "rPr" => set = r.attr("baseline").and_then(|n| n.trim_end_matches('%').parse::<f64>().ok()).and_then(|n| if n > 0.0 { Some('^') } else if n < 0.0 { Some('_') } else { None }),
                "oMath" => { let s = formula(&mut r); size += s.len(); f.formula(&s); }
                "sp" => is_title = false,
                // Its own number is said already, and the rest is on every slide.
                "ph" => match r.attr("type") { Some("title" | "ctrTitle") => is_title = true, Some("sldNum" | "dt" | "ftr" | "hdr") => while !matches!((r.next(), r.name.as_str()), (Event::End, "sp") | (Event::Over, _)) {}, _ => {} },
                "fld" if r.attr("type") == Some("slidenum") => r.skip(),
                "p" => f.begin(),
                "t" => word = true,
                "br" => f.text("\n"),
                "tr" => f.row(),
                _ => {}
            },
            Event::Text if word => { size += r.text.len(); f.bit(&r.text, set); }
            Event::End => match r.name.as_str() {
                "t" => word = false,
                "tc" => f.cell(),
                "tr" => f.row_over(),
                "p" => if let Some(q) = f.paras.pop() {
                    if is_title && f.rows.is_empty() { if !title.is_empty() { title.push(' '); } title.push_str(&q.text); }
                    else if !q.text.trim().is_empty() { f.line(q.text, false); }
                },
                _ => {}
            },
            Event::Over => break,
            _ => {}
        }
        if size > TEXT { break; }
    }
    Some((title, f.lines))
}

// Excel

/// "BC12" is column 54 in row 12, counted from 0 and 1.
fn place(s: &str) -> Option<(u32, u32)> {
    let n = s.bytes().take_while(u8::is_ascii_alphabetic).count();
    let c = s[..n].bytes().fold(0u32, |c, b| c.saturating_mul(26).saturating_add((b.to_ascii_uppercase() - b'A') as u32 + 1));
    Some((c.checked_sub(1)?, s[n..].parse().ok()?))
}

fn sheets(p: &mut dyn Parts, doc: &Mutex<Doc>) -> Option<()> {
    let part = main(p, "xl/workbook.xml");
    let (mut list, mut old, mut well) = (vec![], false, false);
    p.one(&part, &mut |r| {
        let mut r = Reader::new(r);
        loop {
            match r.next() {
                Event::Start => match r.name.as_str() {
                    "workbook" => well = true,
                    "workbookPr" => old = r.attr("date1904").is_some() && on(r.attr("date1904")),
                    "sheet" => if !matches!(r.attr("state"), Some("hidden" | "veryHidden")) && list.len() < 1000 { list.push((r.attr("name").unwrap_or("").to_owned(), r.linked("id").unwrap_or("").to_owned())); },
                    _ => {}
                },
                Event::Over => break,
                _ => {}
            }
        }
    });
    if !well { return None; }
    let near = links(p, &part);
    let mut looks = vec![];
    if let Some(f) = linked(&near, "styles") { p.one(&f, &mut |r| looks = formats(r)); }
    let (mut left, mut need) = (CELLS, HashSet::new());
    for (name, id) in list {
        if left == 0 { doc.lock().unwrap().full = true; break; }
        doc.lock().unwrap().grids.push(Grid { name, ..Grid::default() });
        let Some((f, _)) = near.get(&id) else { continue };
        p.one(f, &mut |r| sheet(r, &looks, old, &mut left, &mut need, doc));
    }
    // Only now it's known which of them are needed.
    let last = need.iter().max().copied();
    if let (Some(f), Some(last)) = (linked(&near, "sharedStrings"), last) {
        p.one(&f, &mut |r| {
            let (mut r, mut n, mut s, mut word, mut set, mut was) = (Reader::new(r), 0u32, String::new(), false, None, None);
            while n <= last {
                match r.next() {
                    Event::Start => match r.name.as_str() { "t" => word = true, "rPh" => r.skip(), "si" => { s.clear(); (set, was) = (None, None); } "r" => set = None, "vertAlign" => set = above(r.attr("val")), _ => {} },
                    Event::Text if word && s.len() < CELL * 4 => { let t = apart(&mut s, &r.text, set, &mut was); s.push_str(t); }
                    Event::End => match r.name.as_str() { "t" => word = false, "si" => { if need.contains(&n) { doc.lock().unwrap().words.insert(n, cell(&lines(&s))); } n += 1; } _ => {} },
                    Event::Over => break,
                    _ => {}
                }
            }
        });
    }
    Some(())
}
/// Excel's own way to write what XML can't hold.
fn lines(s: &str) -> String { s.replace("_x000D_", "").replace("_x000d_", "") }

fn sheet(r: &mut dyn Read, looks: &[Rc<str>], old: bool, left: &mut usize, need: &mut HashSet<u32>, doc: &Mutex<Doc>) {
    let mut r = Reader::new(r);
    let (mut row, mut col, mut cells, mut hidden) = (0u32, 0u32, vec![], vec![]);
    let (mut kind, mut look, mut value, mut inside, mut set, mut was) = (String::new(), 0usize, String::new(), false, None, None);
    loop {
        match r.next() {
            Event::Start => match r.name.as_str() {
                "col" => if r.attr("hidden").is_some() && on(r.attr("hidden")) && hidden.len() < 1000 { let n = |k| r.attr(k).and_then(|v| v.parse::<u32>().ok()).unwrap_or(0); hidden.push(n("min")..=n("max")); },
                "row" => {
                    row = r.attr("r").and_then(|n| n.parse().ok()).unwrap_or(row.saturating_add(1));
                    (col, cells) = (0, vec![]);
                    if r.attr("hidden").is_some() && on(r.attr("hidden")) { r.skip(); }
                }
                "c" => {
                    if let Some((c, _)) = r.attr("r").and_then(place) { col = c; }
                    kind = r.attr("t").unwrap_or("n").into();
                    look = r.attr("s").and_then(|n| n.parse().ok()).unwrap_or(0);
                    value.clear();
                    (set, was) = (None, None);
                }
                "r" => set = None,
                "vertAlign" => set = above(r.attr("val")),
                // What it's worked out from, and how it's said.
                "f" | "rPh" | "extLst" => r.skip(),
                "v" | "t" => inside = true,
                _ => {}
            },
            Event::Text if inside && value.len() < CELL * 4 => { let t = apart(&mut value, &r.text, set, &mut was); value.push_str(t); }
            Event::End => match r.name.as_str() {
                "v" | "t" => inside = false,
                "c" => {
                    let v = value.trim();
                    let as_number = |n: f64| numbers::shown(looks.get(look).map_or("General", |s| s), n, old);
                    let (text, word, right) = match kind.as_str() {
                        "s" => (String::new(), v.parse().ok(), false),
                        "b" => (if v == "1" || v == "true" { "TRUE" } else { "FALSE" }.into(), None, false),
                        "n" => match v.parse() { Ok(n) => (as_number(n), None, true), Err(_) => (cell(v), None, false) },
                        // Without a look of its own, it's as it's written.
                        "d" => (numbers::written(v, old).filter(|_| looks.get(look).is_some_and(|l| &**l != "General")).map_or_else(|| cell(v), as_number), None, true),
                        _ => (cell(&lines(&value)), None, false),
                    };
                    if !hidden.iter().any(|h| h.contains(&col.saturating_add(1))) && (word.is_some() || !v.is_empty()) && *left > 0 { need.extend(word); *left -= 1; cells.push((col, Cell { text, word, right })); }
                    col = col.saturating_add(1);
                }
                "row" => {
                    let mut d = doc.lock().unwrap();
                    if let Some(g) = d.grids.last_mut() { g.add(row, std::mem::take(&mut cells)); }
                    if *left == 0 { d.full = true; return; }
                }
                "sheetData" => return,
                _ => {}
            },
            Event::Over => { if let Some(g) = doc.lock().unwrap().grids.last_mut() { g.add(row, cells); } return; }
            _ => {}
        }
    }
}
/// How numbers look, for each kind of cell.
fn formats(r: &mut dyn Read) -> Vec<Rc<str>> {
    let (mut r, mut own, mut v, mut on) = (Reader::new(r), HashMap::<u32, Rc<str>>::new(), vec![], false);
    loop {
        match r.next() {
            Event::Start => match r.name.as_str() {
                "numFmt" => if let (Some(id), Some(code)) = (r.attr("numFmtId").and_then(|n| n.parse().ok()), r.attr("formatCode")) && own.len() < 5000 { own.insert(id, code.into()); },
                "cellXfs" => on = true,
                "xf" if on && v.len() < 100_000 => { let id = r.attr("numFmtId").and_then(|n| n.parse().ok()).unwrap_or(0); v.push(own.get(&id).cloned().unwrap_or_else(|| numbers::usual(id).into())); }
                _ => {}
            },
            Event::End if r.name == "cellXfs" => return v,
            Event::Over => return v,
            _ => {}
        }
    }
}

// OpenDocument

/// What its styles say that matters here. Lists have what goes before each level.
#[derive(Default)]
struct Looks { /** What cells look like: how numbers do, and the one it's based on. */ cells: HashMap<String, (String, String)>, numbers: HashMap<String, Numbers>, hidden: HashSet<String>, /** Above or below the line. */ set: HashMap<String, char>, titles: HashSet<String>, lists: HashMap<String, Vec<Option<[String; 3]>>> }
/// How numbers look, as far as it takes to tell whether only a colour says that one is negative.
#[derive(Default)]
struct Numbers { coloured: bool, like: String, /** Others for some of them. */ others: Vec<(String, String)> }
impl Looks {
    fn lost_minus(&self, cell: &str, v: f64) -> bool {
        let (mut id, mut name) = (cell, "");
        for _ in 0..12 { let Some((n, up)) = self.cells.get(id) else { break }; if !n.is_empty() { name = n; break; } id = up; }
        let Some(main) = self.numbers.get(name) else { return false };
        let holds = |c: &str| {
            let c = c.trim().trim_start_matches("value()").trim();
            ["<=", ">=", "!=", "<", ">", "="].into_iter().find_map(|op| Some((op, c.strip_prefix(op)?.trim().parse::<f64>().ok()?))).is_some_and(|(op, n)| match op { "<=" => v <= n, ">=" => v >= n, "!=" => v != n, "<" => v < n, ">" => v > n, _ => v == n })
        };
        let all: Vec<&Numbers> = main.others.iter().filter_map(|o| self.numbers.get(&o.1)).chain([main]).collect();
        let it = main.others.iter().find(|o| holds(&o.0)).map_or(Some(main), |o| self.numbers.get(&o.1));
        v < 0.0 && it.is_some_and(|it| all.iter().any(|o| !std::ptr::eq(*o, it) && (it.coloured || o.coloured) && o.like == it.like))
    }
    /// Up to where the text begins.
    fn read(&mut self, r: &mut Reader) -> bool {
        let (mut name, mut list, mut number) = (String::new(), String::new(), String::new());
        loop {
            let e = r.next();
            if e == Event::Start && ["number-style", "currency-style", "percentage-style"].contains(&r.name.as_str()) { number = r.attr("name").unwrap_or("").into(); if self.numbers.len() < 20_000 { self.numbers.insert(number.clone(), Numbers::default()); } continue; }
            if e == Event::End && ["number-style", "currency-style", "percentage-style"].contains(&r.name.as_str()) { number.clear(); continue; }
            if !number.is_empty() && e != Event::Over {
                let Some(n) = self.numbers.get_mut(&number) else { continue };
                match e {
                    Event::Start if r.name == "text-properties" => n.coloured |= r.attr("color").is_some(),
                    Event::Start if r.name == "map" => if n.others.len() < 10 { n.others.push((r.attr("condition").unwrap_or("").into(), r.attr("apply-style-name").unwrap_or("").into())); },
                    Event::Start if r.name != "text" && r.name != "currency-symbol" => { n.like.push_str(&r.name); for k in ["decimal-places", "min-integer-digits", "grouping", "display-factor", "min-exponent-digits"] { n.like.push(' '); n.like.push_str(r.attr(k).unwrap_or("")); } }
                    Event::Text => n.like.push_str(r.text.trim()),
                    _ => {}
                }
                continue;
            }
            match e {
                Event::Start => match r.name.as_str() {
                    "body" => return true,
                    "style" => { name = r.attr("name").unwrap_or("").into(); if r.attr("family") == Some("table-cell") && self.cells.len() < 100_000 { self.cells.insert(name.clone(), (r.attr("data-style-name").unwrap_or("").into(), r.attr("parent-style-name").unwrap_or("").into())); } if name == "Title" || r.attr("parent-style-name").is_some_and(|p| self.titles.contains(p)) { self.titles.insert(name.clone()); } }
                    "drawing-page-properties" => if r.attr("visibility") == Some("hidden") { self.hidden.insert(name.clone()); },
                    "text-properties" | "section-properties" | "table-properties" => if r.attr("display").is_some_and(|d| d == "none" || d == "false") { self.hidden.insert(name.clone()); } else if let Some(p) = r.attr("text-position") {
                        let p = p.split(' ').next().unwrap_or("");
                        let n = p.trim_end_matches('%').parse().unwrap_or(0.0);
                        if p == "super" || n > 0.0 { self.set.insert(name.clone(), '^'); } else if p == "sub" || n < 0.0 { self.set.insert(name.clone(), '_'); }
                    },
                    "list-style" => { list = r.attr("name").unwrap_or("").into(); self.lists.insert(list.clone(), vec![None; 10]); }
                    n @ ("list-level-style-number" | "list-level-style-bullet") => if let Some(l) = r.attr("level").and_then(|n| n.parse::<usize>().ok()).and_then(|n| self.lists.get_mut(&list)?.get_mut(n.wrapping_sub(1))) {
                        *l = (n == "list-level-style-number").then(|| ["num-prefix", "num-format", "num-suffix"].map(|k| r.attr(k).unwrap_or("").to_owned()));
                    },
                    _ => {}
                },
                Event::Over => return false,
                _ => {}
            }
        }
    }
}
struct List { style: String, at: u32, /** The next paragraph is the first of its item. */ new: bool }

fn open(p: &mut dyn Parts, doc: &Mutex<Doc>) -> End {
    let mut locked = p.one("encrypted-package", &mut |_| {});
    p.one("META-INF/manifest.xml", &mut |r| { let mut r = Reader::new(r); loop { match r.next() { Event::Start if r.name == "encryption-data" => { locked = true; break; } Event::Over => break, _ => {} } } });
    if locked { return End::Locked; }
    let mut looks = Looks::default();
    p.one("styles.xml", &mut |r| { looks.read(&mut Reader::new(r)); });
    let mut well = false;
    p.one("content.xml", &mut |r| {
        let mut r = Reader::new(r);
        if !looks.read(&mut r) { return; }
        loop {
            match r.next() {
                Event::Start => match r.name.as_str() {
                    "spreadsheet" => { well = true; return open_sheets(&mut r, &looks, doc); }
                    "text" | "presentation" => { well = true; return open_text(&mut r, &looks, doc); }
                    _ => r.skip(),
                },
                Event::Over => return,
                _ => {}
            }
        }
    });
    if well { End::Read } else { End::Failed }
}
/// Not part of the text: remarks, what was taken out, notes, what's written small above a word, and descriptions of pictures.
const ASIDE: [&str; 13] = ["annotation", "tracked-changes", "note", "ruby-text", "forms", "notes", "hidden-text", "hidden-paragraph", "title", "desc", "event-listeners", "shapes", "sequence-decls"];
/// What may be in a paragraph besides words. `true` if that was it.
fn piece(r: &Reader, to: &mut String) -> bool {
    match r.name.as_str() {
        "s" => to.extend(std::iter::repeat_n(' ', r.attr("c").and_then(|n| n.parse().ok()).unwrap_or(1).min(200))),
        "tab" => to.push('\t'),
        "line-break" => to.push('\n'),
        _ => return false,
    }
    true
}
/// Spaces and line breaks count as one space there.
fn squeezed(s: &str, to: &mut String) { for c in s.chars() { if !c.is_ascii_whitespace() { to.push(c); } else if !to.is_empty() && !to.ends_with([' ', '\n', '\t']) { to.push(' '); } } }

fn open_text(r: &mut Reader, looks: &Looks, doc: &Mutex<Doc>) {
    let (mut f, mut lists, mut counts) = (Flow::default(), Vec::<List>::new(), HashMap::<String, u32>::new());
    // The slide this is on, its title, and whether this is the title.
    let (mut page, mut title, mut is_title) = (None::<usize>, String::new(), false);
    let mut sets: Vec<Set> = vec![];
    loop {
        match r.next() {
            Event::Start => {
                let style = r.attr("style-name").unwrap_or("");
                match r.name.as_str() {
                    n if ASIDE.contains(&n) => r.skip(),
                    "span" | "section" | "table" | "p" | "h" if looks.hidden.contains(style) || r.attr("display") == Some("none") => r.skip(),
                    "span" => { let s = looks.set.get(style).copied().or(sets.last().copied().flatten()); if sets.len() < 1000 { sets.push(s); } }
                    "page" if looks.hidden.contains(style) => { page = Some(page.unwrap_or(0) + 1); r.skip(); }
                    n @ ("p" | "h") => { sets.clear(); let head = n == "h" || looks.titles.contains(style); f.begin(); if let Some(q) = f.paras.last_mut() { q.head = head; } }
                    "list" => {
                        let style = if style.is_empty() { lists.last().map_or(String::new(), |l| l.style.clone()) } else { style.to_owned() };
                        let at = if r.attr("continue-numbering") == Some("true") || r.attr("continue-list").is_some() { counts.get(&style).copied().unwrap_or(0) } else { 0 };
                        if lists.len() < DEEP { lists.push(List { style, at, new: false }); }
                    }
                    "list-item" => { let from = r.attr("start-value").and_then(|n| n.parse::<u32>().ok()); if let Some(l) = lists.last_mut() { l.at = from.unwrap_or(l.at.saturating_add(1)); l.new = true; } }
                    "table-row" => f.row(),
                    "page" => (page, title) = (Some(page.unwrap_or(0) + 1), String::new()),
                    "frame" => match r.attr("class") { Some("title") => is_title = true, Some("footer" | "header" | "date-time" | "page-number") => r.skip(), _ => {} },
                    _ => if let Some(q) = f.paras.last_mut() { piece(r, &mut q.text); }
                }
            }
            Event::Text => if let Some(q) = f.paras.last_mut() && q.text.len() <= TEXT { let t = apart(&mut q.text, &r.text, sets.last().copied().flatten(), &mut q.set); squeezed(t, &mut q.text); },
            Event::End => match r.name.as_str() {
                "span" => { sets.pop(); }
                "p" | "h" => if let Some(q) = f.paras.pop() {
                    if is_title && page.is_some() { if !title.is_empty() { title.push(' '); } title.push_str(&q.text); }
                    else if page.is_none() || !q.text.trim().is_empty() {
                        let deep = lists.len();
                        let mark = lists.last_mut().filter(|l| l.new && !q.text.trim().is_empty()).map(|l| {
                            l.new = false;
                            match looks.lists.get(&l.style).and_then(|v| v.get(deep - 1)?.as_ref()) {
                                Some([_, how, _]) if how.is_empty() => String::new(),
                                Some([before, how, after]) => spaced(&format!("{before}{}{after}", numbers::counted(l.at, how))),
                                None => "• ".into(),
                            }
                        });
                        let mark = if q.head { None } else { mark };
                        f.line("  ".repeat(if q.head { 0 } else { deep.saturating_sub(1) }) + &mark.unwrap_or_default() + &q.text, q.head);
                    }
                },
                "list" => if let Some(l) = lists.pop() && counts.len() < 10_000 { counts.insert(l.style, l.at); },
                "table-cell" | "covered-table-cell" => f.cell(),
                "table-row" => f.row_over(),
                "frame" => is_title = false,
                "page" => { let v = slide(page.unwrap_or(1), &title, std::mem::take(&mut f.lines)); f.lines = v; }
                _ => {}
            },
            Event::Over => break,
        }
        // A slide waits for its title.
        if (page.is_none() || r.name == "page") && !f.give(doc) { return; }
        if f.lines.len() > 50_000 { break; }
    }
    if let Some(n) = page && !f.lines.is_empty() { let v = slide(n, &title, std::mem::take(&mut f.lines)); f.lines = v; }
    while let Some(q) = f.paras.pop() { f.line(q.text, false); }
    while !f.rows.is_empty() { f.cell(); f.row_over(); }
    f.give(doc);
}

fn open_sheets(r: &mut Reader, looks: &Looks, doc: &Mutex<Doc>) {
    let (mut left, mut row, mut col, mut rows, mut times) = (CELLS, 0u32, 0u32, 1u32, 1u32);
    let (mut cells, mut text, mut value, mut right, mut deep) = (vec![], String::new(), None, false, 0u32);
    // Cells that don't say what they look like have it from their row or column.
    let (mut columns, mut of_row, mut style) = (Vec::<(u32, String)>::new(), String::new(), String::new());
    let (mut sets, mut was) = (Vec::<Set>::new(), None);
    let many = |r: &Reader, k| r.attr(k).and_then(|n| n.parse::<u32>().ok()).unwrap_or(1).max(1);
    loop {
        match r.next() {
            Event::Start => match r.name.as_str() {
                n if ASIDE.contains(&n) => r.skip(),
                "table" => {
                    if looks.hidden.contains(r.attr("style-name").unwrap_or("")) { r.skip(); continue; }
                    if left == 0 { doc.lock().unwrap().full = true; return; }
                    row = 0;
                    columns.clear();
                    doc.lock().unwrap().grids.push(Grid { name: r.attr("name").unwrap_or("").into(), ..Grid::default() });
                }
                "table-column" => if columns.len() < 20_000 { let to = columns.last().map_or(0, |c| c.0).saturating_add(many(r, "number-columns-repeated")); columns.push((to, r.attr("default-cell-style-name").unwrap_or("").into())); },
                "table-row" => {
                    of_row = r.attr("default-cell-style-name").unwrap_or("").into();
                    (rows, col, cells) = (many(r, "number-rows-repeated"), 0, vec![]);
                    if matches!(r.attr("visibility"), Some("collapse" | "filter")) { row = row.saturating_add(rows); rows = 0; r.skip(); }
                }
                "table-cell" | "covered-table-cell" => {
                    times = many(r, "number-columns-repeated");
                    right = matches!(r.attr("value-type"), Some("float" | "percentage" | "currency" | "date" | "time"));
                    value = r.attr("value").and_then(|v| v.parse::<f64>().ok());
                    style = r.attr("style-name").unwrap_or("").into();
                    text.clear();
                }
                "p" => { deep += 1; sets.clear(); was = None; if !text.is_empty() { text.push('\n'); } }
                "span" if deep > 0 => { let s = looks.set.get(r.attr("style-name").unwrap_or("")).copied().or(sets.last().copied().flatten()); if sets.len() < 1000 { sets.push(s); } }
                _ if deep > 0 => { piece(r, &mut text); }
                _ => {}
            },
            Event::Text if deep > 0 && text.len() < CELL * 4 => { let t = apart(&mut text, &r.text, sets.last().copied().flatten(), &mut was); squeezed(t, &mut text); }
            Event::End => match r.name.as_str() {
                "p" => deep = deep.saturating_sub(1),
                "span" => { sets.pop(); }
                "table-cell" | "covered-table-cell" => {
                    // It nearly always says how it's shown.
                    let s = if text.is_empty() { value.map_or(String::new(), |v| numbers::shown("General", v, false)) } else { cell(&text) };
                    let s = if value.is_some_and(|v| v < 0.0 && !s.contains(['-', '−', '(']) && {
                        let own = if !style.is_empty() { &style } else if !of_row.is_empty() { &of_row } else { let i = columns.partition_point(|c| c.0 <= col); columns.get(i).map_or(&style, |c| &c.1) };
                        looks.lost_minus(own, v)
                    }) { format!("-{s}") } else { s };
                    if !s.is_empty() { for i in 0..times.min(100) { if left == 0 { break; } left -= 1; cells.push((col.saturating_add(i), Cell { text: s.clone(), word: None, right })); } }
                    col = col.saturating_add(times);
                }
                "table-row" => {
                    let mut d = doc.lock().unwrap();
                    if let Some(g) = d.grids.last_mut() && !cells.is_empty() {
                        for i in 1..rows.min(100) { if left < cells.len() { break; } left -= cells.len(); g.add(row.saturating_add(i), cells.iter().map(|(n, c)| (*n, Cell { text: c.text.clone(), word: None, right: c.right })).collect()); }
                        g.add(row.saturating_add(rows.min(100)), std::mem::take(&mut cells));
                    }
                    row = row.saturating_add(rows);
                    if left == 0 { d.full = true; return; }
                }
                _ => {}
            },
            Event::Over => { if let Some(g) = doc.lock().unwrap().grids.last_mut() { g.add(row.saturating_add(1), cells); } return; }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Mem(Vec<(&'static str, String)>);
    impl Parts for Mem {
        fn each(&mut self, want: &dyn Fn(&str) -> bool, with: &mut dyn FnMut(&str, &mut dyn Read) -> bool) { for (n, s) in &self.0 { if want(n) && !with(n, &mut s.as_bytes()) { break; } } }
    }
    fn got(kind: Kind, v: &[(&'static str, &str)]) -> (End, Text) {
        let d = Mutex::new(Doc::default());
        let e = read(kind, &mut Mem(v.iter().map(|(n, s)| (*n, s.to_string())).collect()), &d);
        (e, d.into_inner().unwrap().finish(false))
    }
    fn link(v: &[(&str, &str, &str)]) -> String { v.iter().map(|(i, t, to)| format!(r#"<Relationship Id="{i}" Type="http://x/{t}" Target="{to}"/>"#)).collect() }

    #[test]
    fn only_what_is_read_in_a_document() {
        let body = r#"<w:document><w:body>
            <w:p><w:pPr><w:pStyle w:val="h"/></w:pPr><w:r><w:t>标</w:t></w:r><w:r><w:t>题</w:t></w:r></w:p>
            <w:p><w:r><w:t>留</w:t></w:r><w:del><w:r><w:t>删</w:t></w:r></w:del><w:r><w:rPr><w:vanish/></w:rPr><w:t>藏</w:t></w:r><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:t>码</w:t></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>果</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>
            <w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr><w:r><w:t>甲</w:t></w:r></w:p>
            <w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr><w:r><w:t>乙</w:t></w:r></w:p>
            <w:tbl><w:tr><w:tc><w:p><w:r><w:t>a</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>b</w:t></w:r></w:p></w:tc></w:tr></w:tbl></w:body></w:document>"#;
        let (e, t) = got(Kind::Words, &[("_rels/.rels", &link(&[("1", "officeDocument", "/word/d.xml")])), ("word/_rels/d.xml.rels", &link(&[("1", "styles", "s.xml"), ("2", "numbering", "n.xml")])),
            ("word/s.xml", r#"<s><w:style w:styleId="h"><w:basedOn w:val="g"/></w:style><w:style w:styleId="g"><w:name w:val="heading 1"/></w:style></s>"#),
            ("word/n.xml", r#"<n><w:abstractNum w:abstractNumId="5"><w:lvl w:ilvl="0"><w:numFmt w:val="lowerLetter"/><w:lvlText w:val="%1)"/></w:lvl></w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="5"/><w:lvlOverride w:ilvl="0"><w:startOverride w:val="3"/></w:lvlOverride></w:num></n>"#), ("WORD/D.xml", body)]);
        assert_eq!((e, t.text.as_str(), t.heads), (End::Read, "标题\n留果\nc) 甲\nd) 乙\na | b", vec![(0, 6)]));
        assert_eq!(got(Kind::Words, &[]).0, End::Failed);
    }

    #[test]
    fn formulas_say_the_same_on_one_line() {
        let t = |s: &str| format!("<m:r><w:rPr/><m:t>{s}</m:t></m:r>");
        let up = |a: &str, b: &str| format!("<m:sSup><m:sSupPr><m:ctrlPr/></m:sSupPr><m:e>{a}</m:e><m:sup>{b}</m:sup></m:sSup>");
        let part = |a: &str, b: &str| format!("<m:f><m:num>{a}</m:num><m:den>{b}</m:den></m:f>");
        for (m, want) in [
            (up(&t("10"), &t("5")), "共 10^5 3"), (part(&t("1"), &t("2")), "共 1/2 3"), (t("1") + &part(&t("1"), &t("2")), "共 1 1/2 3"), (up(&t("10"), &t("-5")) + &t("m"), "共 10^(-5)m 3"),
            (part(&t("a+b"), &up(&t("c"), &t("2"))), "共 (a+b)/(c^2) 3"), (up(&format!("<m:d><m:e>{}</m:e></m:d>", t("a+b")), &t("2")), "共 (a+b)^2 3"), (format!("<m:rad><m:radPr><m:degHide/></m:radPr><m:deg/><m:e>{}</m:e></m:rad>", t("2")), "共 √2 3"),
            (format!("<m:nary><m:e>{}</m:e></m:nary>", t("5")) + &t("7"), "共 … 3"), (format!("<m:f><m:fPr><m:type m:val=\"noBar\"/></m:fPr><m:num>{0}</m:num><m:den>{0}</m:den></m:f>", t("5")), "共 … 3"), (part("", &t("2")), "共 … 3"), (t("x=1"), "共 x=1 3"),
        ] {
            let b = format!("<w:document><w:body><w:p><w:r><w:t>共 </w:t></w:r><m:oMathPara><m:oMath>{m}</m:oMath></m:oMathPara><w:r><w:t>3</w:t></w:r></w:p></w:body></w:document>");
            assert_eq!(got(Kind::Words, &[("word/document.xml", &b)]).1.text, want);
        }
        let run = |s: &str, how: &str| format!("<w:r><w:rPr><w:vertAlign w:val=\"{how}\"/></w:rPr><w:t>{s}</w:t></w:r>");
        let b = [("10", ""), ("5", "superscript"), ("0", "superscript"), ("3 m", ""), ("2", "superscript"), (" H", ""), ("2", "subscript"), ("O 5", ""), ("th", "superscript")].map(|(s, h)| run(s, h)).concat();
        let b2 = [("5", ""), ("1", "superscript"), ("/", ""), ("2", "subscript"), (" 10", ""), ("−", "superscript"), ("3", "superscript"), (" 10", ""), ("–3", "superscript")].map(|(s, h)| run(s, h)).concat() + r#"<w:r><w:rPr><w:rStyle w:val="up"/></w:rPr><w:t>4</w:t></w:r><w:r><w:t> 7</w:t></w:r><w:r><w:rPr><w:rStyle w:val="up"/></w:rPr><w:t>2</w:t></w:r>"#;
        let parts = [("word/_rels/document.xml.rels", link(&[("1", "styles", "s.xml")])), ("word/s.xml", r#"<s><w:style w:styleId="up"><w:rPr><w:vertAlign w:val="superscript"/></w:rPr></w:style></s>"#.into()), ("word/document.xml", format!("<w:document><w:body><w:p>{b2}</w:p></w:body></w:document>"))];
        assert_eq!(got(Kind::Words, &parts.each_ref().map(|(n, s)| (*n, s.as_str()))).1.text, "5 1/2 10^-3 10^-34 7^2");
        assert_eq!(got(Kind::Words, &[("word/document.xml", &format!("<w:document><w:body><w:p>{b}</w:p></w:body></w:document>"))]).1.text, "10^50 3 m^2 H2O 5th");
    }

    #[test]
    fn a_sheet_is_a_grid() {
        let sheet = r#"<worksheet><sheetData><row r="1"><c r="A1" t="s"><v>1</v></c></row><row r="2"><c r="A2" s="1"><v>45321</v></c><c r="C2"><f>1+1</f><v>2</v></c></row><row r="3" hidden="1"><c r="A3"><v>9</v></c></row><row r="5"><c r="A5" t="inlineStr"><is><t>尾</t></is></c><c r="C5"><v>12</v></c></row></sheetData></worksheet>"#;
        let (e, t) = got(Kind::Sheets, &[("xl/_rels/workbook.xml.rels", &link(&[("a", "worksheet", "s1.xml"), ("b", "styles", "st.xml"), ("c", "sharedStrings", "ss.xml")])), ("xl/workbook.xml", r#"<workbook><sheet name="一" r:id="a"/><sheet name="二" state="hidden" r:id="a"/></workbook>"#),
            ("xl/s1.xml", sheet), ("xl/st.xml", r#"<s><cellXfs><xf numFmtId="0"/><xf numFmtId="14"/></cellXfs></s>"#), ("xl/ss.xml", "<sst><si><t>x</t></si><si><r><t>很长的</t></r><r><t>标题一行</t></r><rPh><t>y</t></rPh></si></sst>")]);
        assert_eq!((e, t.text.as_str(), t.flat), (End::Read, "很长的标题一行\n2024/1/30   2\n\n尾         12", true));
    }

    #[test]
    fn slides_come_in_their_order() {
        let s = |t: &str| format!(r#"<p:sld><p:sp><p:ph type="title"/><a:p><a:t>{t}</a:t></a:p></p:sp><p:sp><a:p><a:t>文</a:t></a:p></p:sp><p:sp><p:ph type="sldNum"/><a:p><a:t>7</a:t></a:p></p:sp></p:sld>"#);
        let (_, t) = got(Kind::Slides, &[("ppt/slides/slide1.xml", &s("后")), ("ppt/slides/slide2.xml", &s("先")), ("ppt/presentation.xml", r#"<p:presentation><p:sldId id="1" r:id="b"/><p:sldId id="2" r:id="a"/></p:presentation>"#), ("ppt/_rels/presentation.xml.rels", &link(&[("a", "slide", "slides/slide1.xml"), ("b", "slide", "slides/slide2.xml")]))]);
        assert_eq!(t.text, "1  先\n文\n\n2  后\n文");
    }

    #[test]
    fn hidden_slides_stay_out() {
        let s = |t: &str, how: &str| format!(r#"<p:sld {how}><p:sp><a:p><a:r><a:rPr/><a:t>{t}</a:t></a:r><a:r><a:rPr baseline="30000"/><a:t>2</a:t></a:r></a:p></p:sp></p:sld>"#);
        let (_, t) = got(Kind::Slides, &[("ppt/slides/slide1.xml", &s("甲", "")), ("ppt/slides/slide2.xml", &s("乙", r#"show="0""#)), ("ppt/slides/slide3.xml", &s("丙", r#"show="1""#)), ("ppt/presentation.xml", r#"<p:presentation><p:sldId r:id="a"/><p:sldId r:id="b"/><p:sldId r:id="c"/></p:presentation>"#),
            ("ppt/_rels/presentation.xml.rels", &link(&[("a", "slide", "slides/slide1.xml"), ("b", "slide", "slides/slide2.xml"), ("c", "slide", "slides/slide3.xml")]))]);
        assert_eq!(t.text, "1\n甲^2\n\n3\n丙^2");
        let c = r#"<o:document-content><s:style s:name="h"><s:drawing-page-properties p:visibility="hidden"/></s:style><s:style s:name="u"><s:text-properties s:text-position="super 58%"/></s:style><o:body><o:presentation><d:page d:style-name="h"><t:p>藏</t:p></d:page><d:page><t:p>10<t:span t:style-name="u">5</t:span>8</t:p></d:page></o:presentation></o:body></o:document-content>"#;
        assert_eq!(got(Kind::Open, &[("content.xml", c)]).1.text, "2\n10^5 8");
    }

    #[test]
    fn dates_count_from_where_the_file_says() {
        let of = |old: &str| got(Kind::Sheets, &[("xl/_rels/workbook.xml.rels", &link(&[("a", "worksheet", "s1.xml"), ("b", "styles", "st.xml")])), ("xl/workbook.xml", &format!(r#"<workbook><workbookPr date1904="{old}"/><sheet name="一" r:id="a"/></workbook>"#)), ("xl/st.xml", r#"<s><cellXfs><xf numFmtId="0"/><xf numFmtId="14"/></cellXfs></s>"#),
            ("xl/s1.xml", r#"<worksheet><sheetData><row><c s="1" t="d"><v>2024-01-30</v></c><c t="d"><v>2024-01-30</v></c><c s="1"><v>1</v></c><c t="inlineStr"><is><r><t>10</t></r><r><rPr><vertAlign val="superscript"/></rPr><t>5</t></r></is></c></row></sheetData></worksheet>"#)]).1.text;
        assert_eq!((of("0").as_str(), of("1").as_str()), ("2024/1/30  2024-01-30  1900/1/1  10^5", "2024/1/30  2024-01-30  1904/1/2  10^5"));
    }

    #[test]
    fn red_alone_is_said_with_a_minus() {
        let num = |name: &str, inner: &str| format!(r#"<n:number-style s:name="{name}">{inner}</n:number-style>"#);
        let (n, red) = (r#"<n:number n:decimal-places="2" n:min-integer-digits="1"/>"#, r##"<s:text-properties f:color="#ff0000"/>"##);
        let map = |to: &str| format!(r#"<s:map s:condition="value()&gt;=0" s:apply-style-name="{to}"/>"#);
        let st = |name: &str, of: &str| format!(r#"<s:style s:name="{name}" s:family="table-cell" s:data-style-name="{of}"/>"#);
        let all = num("P", n) + &num("N1", &format!("{red}{n}{}", map("P"))) + &num("N2", &format!("{red}<n:text>亏</n:text>{n}{}", map("P"))) + &num("N3", &format!("{n}{}", map("P"))) + &st("a", "N1") + &st("b", "N2") + &st("c", "N3");
        let c = |style: &str, v: &str, t: &str| format!(r#"<t:table-cell {style} o:value-type="float" o:value="{v}"><x:p>{t}</x:p></t:table-cell>"#);
        let rows = c("", "-5", "5.00") + &c(r#"t:style-name="a""#, "5", "5.00") + &c(r#"t:style-name="b""#, "-5", "亏5.00") + &c(r#"t:style-name="c""#, "-5", "5.00") + &c(r#"t:style-name="a""#, "-6", "6.00");
        let doc = format!(r#"<o:document-content><o:automatic-styles>{all}</o:automatic-styles><o:body><o:spreadsheet><t:table><t:table-column t:default-cell-style-name="a"/><t:table-column t:number-columns-repeated="9"/><t:table-row>{rows}</t:table-row></t:table></o:spreadsheet></o:body></o:document-content>"#);
        assert_eq!(got(Kind::Open, &[("content.xml", &doc)]).1.text, "-5.00  5.00  亏5.00  5.00  -6.00");
    }

    #[test]
    fn open_documents_too() {
        let c = |b: &str| format!("<o:document-content><o:body>{b}</o:body></o:document-content>");
        assert_eq!(got(Kind::Open, &[("content.xml", &c(r#"<o:text><t:h>头</t:h><t:list><t:list-item><t:p>一<t:s t:c="2"/>二</t:p></t:list-item></t:list><t:p>a <o:annotation><t:p>注</t:p></o:annotation>
            b</t:p></o:text>"#))]).1.text, "头\n• 一  二\na b");
        assert_eq!(got(Kind::Open, &[("content.xml", &c(r#"<o:spreadsheet><table:table><table:table-row table:number-rows-repeated="2"><table:table-cell table:number-columns-repeated="3"><t:p>x</t:p></table:table-cell></table:table-row><table:table-row table:number-rows-repeated="1000000"><table:table-cell table:number-columns-repeated="99999"/></table:table-row></table:table></o:spreadsheet>"#))]).1.text, "x  x  x\nx  x  x");
        assert_eq!(got(Kind::Open, &[("META-INF/manifest.xml", "<m:manifest><m:encryption-data/></m:manifest>"), ("content.xml", "junk")]).0, End::Locked);
    }

    #[test]
    fn enough_is_enough() {
        let (_, t) = got(Kind::Words, &[("word/document.xml", &format!("<w:document><w:body>{}", "<w:p><w:r><w:t>很多字</w:t></w:r></w:p>".repeat(20_000)))]);
        assert!(t.more && t.text.len() <= TEXT && t.text.len() > TEXT - 20);
    }
}

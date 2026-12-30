//! Numbers as a spreadsheet shows them, and as lists count.

use qingqi_core::lang::tr;

/// The formats every program knows by their number alone. Dates are those of a Chinese Excel.
pub fn usual(id: u32) -> &'static str {
    match id {
        1 => "0", 2 => "0.00", 3 => "#,##0", 4 => "#,##0.00", 5 | 6 => "¥#,##0;¥-#,##0", 7 | 8 => "¥#,##0.00;¥-#,##0.00", 9 => "0%", 10 => "0.00%", 11 => "0.00E+00", 12 | 13 => "# ?/?",
        14 => "yyyy/m/d", 15 => "d-mmm-yy", 16 => "d-mmm", 17 => "mmm-yy", 18 => "h:mm AM/PM", 19 => "h:mm:ss AM/PM", 20 => "h:mm", 21 => "h:mm:ss", 22 => "yyyy/m/d h:mm",
        27 | 36 | 50 | 52 | 57 => "yyyy\"年\"m\"月\"", 28 | 29 | 51 | 53 | 54 | 58 => "m\"月\"d\"日\"", 30 => "m-d-yy", 31 => "yyyy\"年\"m\"月\"d\"日\"", 32 => "h\"时\"mm\"分\"", 33 => "h\"时\"mm\"分\"ss\"秒\"",
        34 | 55 => "上午/下午h\"时\"mm\"分\"", 35 | 56 => "上午/下午h\"时\"mm\"分\"ss\"秒\"",
        37 | 38 => "#,##0;-#,##0", 39 | 40 => "#,##0.00;-#,##0.00", 41 => "#,##0;-#,##0;\"-\"", 42 => "¥#,##0;¥-#,##0;¥\"-\"", 43 => "#,##0.00;-#,##0.00;\"-\"", 44 => "¥#,##0.00;¥-#,##0.00;¥\"-\"", 45 => "mm:ss", 46 => "[h]:mm:ss", 47 => "mm:ss.0", 48 => "##0.0E+0",
        _ => "General",
    }
}

#[derive(Clone, PartialEq, Debug)]
enum Piece { Words(String), /** The same letter so many times. */ Letter(char, usize), /** Time that goes on past a day. */ Whole(char, usize), Half([&'static str; 2]), /** Where a digit goes, a point, a comma or a percent sign. */ Mark(char), Slash, /** An "E" as it's written, with a plus sign if there's no minus. */ Power(char, bool), /** The number as it is without a format. */ Plain }

/// One of the up to four parts of a format, which are for different numbers.
#[derive(Default)]
struct Part { pieces: Vec<Piece>, /** Only for numbers that are so. */ only: Option<(&'static str, f64)>, /** For text. */ text: bool, /** In numerals or a calendar of its own. */ other: bool, /** In a colour. */ coloured: bool, /** With Chinese names for days. */ chinese: bool, /** What the system says a date or a time looks like. */ system: bool, /** Something in it isn't known. */ odd: bool }

fn parts(code: &str) -> Vec<Part> {
    let (mut all, mut p, mut rest) = (vec![], Part::default(), code);
    let say = |p: &mut Part, s: &str| if let Some(Piece::Words(w)) = p.pieces.last_mut() { w.push_str(s) } else { p.pieces.push(Piece::Words(s.into())) };
    while let Some(c) = rest.chars().next() {
        let after = &rest[c.len_utf8()..];
        if let Some((n, h)) = [("AM/PM", ["AM", "PM"]), ("A/P", ["A", "P"]), ("上午/下午", ["上午", "下午"])].into_iter().find(|(n, _)| rest.get(..n.len()).is_some_and(|r| r.eq_ignore_ascii_case(n))) { p.pieces.push(Piece::Half(if rest.starts_with("a/p") { ["a", "p"] } else { h })); rest = &rest[n.len()..]; continue; }
        if let Some(n) = ["General", "G/通用格式", "通用格式"].into_iter().find(|n| rest.get(..n.len()).is_some_and(|r| r.eq_ignore_ascii_case(n))) { p.pieces.push(Piece::Plain); rest = &rest[n.len()..]; continue; }
        rest = after;
        let next = after.chars().next().map_or(0, char::len_utf8);
        match c {
            ';' => all.push(std::mem::take(&mut p)),
            '"' => { let (s, r) = after.split_once('"').unwrap_or((after, "")); say(&mut p, s); rest = r; }
            '\\' | '!' => { say(&mut p, &after[..next]); rest = &after[next..]; }
            // Room as wide as that one, and one that fills what's left.
            '_' | '*' => { if c == '_' { say(&mut p, " "); } rest = &after[next..]; }
            '[' => {
                let (s, r) = after.split_once(']').unwrap_or((after, ""));
                rest = r;
                let first = s.chars().next().unwrap_or(' ').to_ascii_lowercase();
                if "hms".contains(first) && s.chars().all(|c| c.to_ascii_lowercase() == first) { p.pieces.push(Piece::Whole(first, s.len())); }
                // "[$¥-804]": after the dash comes whose it is, with a calendar and numerals before that.
                else if let Some(s) = s.strip_prefix('$') {
                    let (s, whose) = s.rsplit_once('-').unwrap_or((s, ""));
                    say(&mut p, s);
                    let n = u32::from_str_radix(whose.split(',').next().unwrap_or(""), 16).unwrap_or(0);
                    p.system |= matches!(n, 0xf800 | 0xf400);
                    p.chinese |= matches!(n & 0xffff, 0x804 | 0x404 | 0xc04 | 0x1004);
                    // In Taiwan and Japan, "e" counts years of its own.
                    p.other |= !matches!(n >> 16, 0 | 1) || matches!(n & 0xffff, 0x404 | 0x411) && code.contains(['e', 'E']);
                }
                else if let Some(op) = ["<=", ">=", "<>", "<", ">", "="].into_iter().find(|op| s.starts_with(op)) { match s[op.len()..].trim().parse() { Ok(n) => p.only = Some((op, n)), Err(_) => p.odd = true } }
                else if s.to_ascii_lowercase().starts_with("dbnum") { p.other = true; }
                else if ["black", "blue", "cyan", "green", "magenta", "red", "white", "yellow"].contains(&s.to_ascii_lowercase().as_str()) || s.to_ascii_lowercase().starts_with("color") || s.contains('色') { p.coloured = true; }
                else { p.odd = true; }
            }
            'E' | 'e' if after.starts_with(['+', '-']) => { p.pieces.push(Piece::Power(c, after.starts_with('+'))); rest = &after[1..]; }
            '0' | '#' | '?' | '.' | ',' | '%' => p.pieces.push(Piece::Mark(c)),
            '/' => p.pieces.push(Piece::Slash),
            '@' => p.text = true,
            _ if "ymdhsaebgYMDHSAEBG".contains(c) => { let c = c.to_ascii_lowercase(); if let Some(Piece::Letter(l, n)) = p.pieces.last_mut() && *l == c { *n += 1; } else { p.pieces.push(Piece::Letter(c, 1)); } }
            c => { p.odd |= c.is_ascii_alphanumeric(); say(&mut p, c.encode_utf8(&mut [0; 4])); }
        }
    }
    all.push(p);
    all
}

/// A number the way its format has it, or as it is where that can't be followed. `old` when days are counted from 1904.
pub fn shown(code: &str, v: f64, old: bool) -> String {
    // Excel has none that are longer.
    if !v.is_finite() || code.is_empty() || code.len() > 1024 { return general(v); }
    let all = parts(code);
    // What's for text is last. If that's all there is, it says nothing about numbers.
    let n = if all.len() == 4 || all.last().is_some_and(|p| p.text) { all.len() - 1 } else { all.len() };
    if n == 0 || n > 3 { return general(v); }
    let all = &all[..n];
    let holds = |(op, n): (&str, f64)| match op { "<" => v < n, "<=" => v <= n, ">" => v > n, ">=" => v >= n, "=" => v == n, _ => v != n };
    let only: Vec<_> = if all.iter().any(|p| p.only.is_some()) {
        // The rest is for the last one, except that among three the second is for what's negative.
        all.iter().enumerate().map(|(i, p)| p.only.or(match (i, n) { (0, 2 | 3) => Some((if n == 2 { ">=" } else { ">" }, 0.0)), (1, 3) => Some(("<", 0.0)), _ => None })).collect()
    } else { match n { 1 => vec![None], 2 => vec![Some((">=", 0.0)), None], _ => vec![Some((">", 0.0)), Some(("<", 0.0)), None] } };
    let Some(i) = only.iter().position(|o| o.is_none_or(holds)) else { return general(v) };
    // One that's only for negative numbers says so itself.
    let below = |o: (&str, f64)| matches!(o.0, "<" if o.1 <= 0.0) || matches!(o.0, "<=" | "=" if o.1 < 0.0);
    let own = v < 0.0 && match only[i] { Some(o) => below(o), None => n == 2 && matches!(only[0], Some((">=" | ">", b)) if b <= 0.0) };
    let p = &all[i];
    if p.odd || p.text { return general(v); }
    if p.pieces.iter().any(|p| matches!(p, Piece::Letter(..) | Piece::Whole(..) | Piece::Half(_))) { return date(p, v, old).unwrap_or_else(|| general(v)); }
    if p.other { return general(v); }
    // Colours don't show. Where that's all that tells the two apart, the minus has to.
    let alone = own && all.iter().enumerate().any(|(j, q)| j != i && (p.coloured || q.coloured) && number(&q.pieces, -v) == number(&p.pieces, -v));
    let own = own && !alone;
    let v = if own { -v } else { v };
    number(&p.pieces, v).unwrap_or_else(|| general(if own { -v } else { v }))
}

/// All a number holds in Excel: its first 15 digits, and how many of them are before the point.
fn digits(v: f64) -> (String, i32) {
    let s = format!("{:.14e}", v.abs());
    let (d, e) = s.split_once('e').unwrap_or((&s, "0"));
    (d.replace('.', ""), if v == 0.0 { 0 } else { e.parse::<i32>().unwrap_or(0) + 1 })
}
/// What's before the point and what's after it, with halves going up. Nothing is before it when that's zero.
fn rounded((d, at): &(String, i32), places: usize) -> (String, String) {
    let keep = at + places as i32;
    let mut b: Vec<u8> = (0..keep.max(0)).map(|i| *d.as_bytes().get(i as usize).unwrap_or(&b'0')).collect();
    // Those right after the point, if it's a small one.
    let short = places.saturating_sub(b.len());
    b.splice(0..0, std::iter::repeat_n(b'0', short));
    if keep >= 0 && d.as_bytes().get(keep as usize).is_some_and(|c| *c >= b'5') {
        let mut i = b.len();
        loop { if i == 0 { b.insert(0, b'1'); break; } i -= 1; if b[i] == b'9' { b[i] = b'0'; } else { b[i] += 1; break; } }
    }
    let after = String::from_utf8(b.split_off(b.len() - places)).unwrap_or_default();
    (String::from_utf8(b).unwrap_or_default().trim_start_matches('0').into(), after)
}

fn number(p: &[Piece], v: f64) -> Option<String> {
    let digit = |p: &Piece| matches!(p, Piece::Mark('0' | '#' | '?'));
    let mark = |c| move |p: &Piece| *p == Piece::Mark(c);
    let minus = |s: String| { let s = s.trim(); if v < 0.0 && s.bytes().any(|b| (b'1'..=b'9').contains(&b)) { format!("-{s}") } else { s.into() } };
    if !p.iter().any(digit) {
        // Only words, or the number itself among them.
        let mut out = String::new();
        for p in p { match p { Piece::Words(s) => out.push_str(s), Piece::Plain => out.push_str(&general(v.abs())), Piece::Slash => out.push('/'), _ => return None } }
        return Some(if p.contains(&Piece::Plain) { minus(out) } else if v < 0.0 && !out.trim().is_empty() { format!("-{}", out.trim()) } else { out.trim().into() });
    }
    // Fractions are more trouble than they're worth.
    if p.iter().any(|p| matches!(p, Piece::Slash | Piece::Plain)) || p.iter().filter(|p| mark('.')(p)).count() > 1 || p.iter().filter(|p| matches!(p, Piece::Power(..))).count() > 1 { return None; }
    let end = p.iter().position(|p| matches!(p, Piece::Power(..))).unwrap_or(p.len());
    let point = p.iter().position(mark('.')).unwrap_or(end);
    if point > end || end < p.len() && p.contains(&Piece::Mark('%')) { return None; }
    let (whole, part) = (p[..point].iter().filter(|p| digit(p)).count(), p[point..end].iter().filter(|p| digit(p)).count());
    let (mut d, mut thousands, mut out) = (digits(v), false, String::new());
    d.1 += 2 * p.iter().filter(|p| mark('%')(p)).count() as i32;
    for (i, _) in p.iter().enumerate().filter(|(_, p)| mark(',')(p)) {
        // Between digits it sets thousands apart, and after the last ones it leaves three away.
        if i == 0 || i > end || !(digit(&p[i - 1]) || mark(',')(&p[i - 1])) { return None; }
        if p[i..if i < point { point } else { end }].iter().any(digit) { if i > point { return None; } thousands = true; } else if end < p.len() { return None; } else if v != 0.0 { d.1 -= 3; }
    }
    // Where every digit would have to be made up.
    if d.1 > 30 && end == p.len() || part > 30 { return None; }
    let mut tens = 0;
    if end < p.len() {
        // It goes in steps of as many digits as there are places before the point.
        let step = whole as i32;
        if step == 0 { return None; }
        if v != 0.0 {
            let down = |at: i32| (at - 1).div_euclid(step) * step;
            tens = down(d.1);
            // Rounding may make it one longer.
            let s = rounded(&(d.0.clone(), d.1 - tens), part).0;
            if s.len() as i32 > step { tens += step; }
            d.1 -= tens;
        }
    }
    let (i, f) = rounded(&d, part);
    // From the right, each place takes one digit, and the first takes all that are left.
    let (mut left, mut n, mut places) = (i.as_bytes(), 0, whole);
    let mut back: Vec<String> = vec![];
    for q in p[..point].iter().rev() {
        match q {
            Piece::Words(s) => back.push(s.clone()),
            Piece::Mark('%') => back.push("%".into()),
            Piece::Mark(',') => {}
            Piece::Mark(c) => {
                places -= 1;
                // Zero fills every place there is with an exponent.
                let c = if end < p.len() && v == 0.0 { &'0' } else { c };
                let mut s = String::new();
                loop {
                    let (rest, one) = match left { [r @ .., d] => (r, Some(*d as char)), [] => (left, match c { '0' if s.is_empty() => Some('0'), '?' if s.is_empty() => Some(' '), _ => None }) };
                    left = rest;
                    let Some(one) = one else { break };
                    if thousands && n > 0 && n % 3 == 0 { s.insert(0, if one == ' ' { ' ' } else { ',' }); }
                    s.insert(0, one);
                    n += 1;
                    if places > 0 || left.is_empty() { break; }
                }
                back.push(s);
            }
            _ => return None,
        }
    }
    out.extend(back.into_iter().rev());
    // There may be no place before the point, and it's still said.
    if whole == 0 { out.push_str(&i); }
    let used = f.trim_end_matches('0').len();
    let mut at = 0;
    for q in &p[point..end] {
        match q {
            Piece::Words(s) => out.push_str(s),
            Piece::Mark(',') => {}
            Piece::Mark(c @ ('.' | '%')) => out.push(*c),
            // Only zeros are left, and it may not want those.
            Piece::Mark(c) => { if at < used || *c == '0' || p[point..end].iter().filter(|p| digit(p)).skip(at).any(mark('0')) { out.push(f.as_bytes()[at] as char); } else if *c == '?' { out.push(' '); } at += 1; }
            _ => return None,
        }
    }
    if let Some(Piece::Power(e, plus)) = p.get(end) {
        let zeros = p[end..].iter().filter(|p| mark('0')(p)).count();
        if !p[end..].iter().any(digit) { return None; }
        out.push(*e);
        // Its sign is right before its digits.
        let mut n = Some(format!("{}{:0zeros$}", if tens < 0 { "-" } else if *plus { "+" } else { "" }, tens.abs()));
        for q in &p[end + 1..] { match q { Piece::Words(s) => out.push_str(s), Piece::Mark('0' | '#' | '?') => if let Some(n) = n.take() { out.push_str(&n); }, _ => return None } }
        return Some(if v < 0.0 { format!("-{}", out.trim()) } else { out.trim().into() });
    }
    // Zero has no sign, whatever it was before it was rounded.
    Some(if v < 0.0 && !(i.is_empty() && used == 0) { format!("-{}", out.trim()) } else { out.trim().into() })
}

/// The day a number stands for: year, month and day.
fn day(n: i64) -> (i64, usize, i64) {
    // Days since 1970, by the Gregorian calendar in years that begin in March.
    let z = n - 25569 + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + (m <= 2) as i64, m as usize, doy - (153 * mp + 2) / 5 + 1)
}

fn date(p: &Part, v: f64, old: bool) -> Option<String> {
    const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
    const WEEK: [&str; 7] = ["日", "一", "二", "三", "四", "五", "六"];
    // Only time that goes on can be less than none.
    if v < 0.0 && p.pieces.iter().any(|p| matches!(p, Piece::Whole(..))) && !p.pieces.iter().any(|p| matches!(p, Piece::Letter('y' | 'd' | 'e' | 'a' | 'b' | 'g', _))) { return date(p, -v, old).map(|s| format!("-{s}")); }
    if !(0.0..2_958_466.0 - if old { 1462.0 } else { 0.0 }).contains(&v) { return None; }
    let known = !p.pieces.iter().any(|p| matches!(p, Piece::Letter('b' | 'g', _) | Piece::Letter('a', 1 | 2) | Piece::Power(..) | Piece::Plain | Piece::Mark('#' | '?' | '%')));
    let time = |p: &Piece| match p { Piece::Letter(c @ ('h' | 's' | 'm'), _) | Piece::Whole(c, _) => Some(*c), Piece::Letter(..) => Some('x'), _ => None };
    let minute = |p: &[Piece], i: usize| matches!(p[i], Piece::Letter('m', 1..=2)) && { let next = p[i + 1..].iter().find_map(time); next == Some('s') || match p[..i].iter().rev().find_map(time) { Some('h') => true, Some('s') => next != Some('x'), _ => false } };
    let own;
    let pieces = if p.other && !known || p.other && p.pieces.iter().any(|p| matches!(p, Piece::Letter('e', _))) || p.system || !known {
        // It's still the day it is, in the usual way.
        let days = p.pieces.iter().enumerate().any(|(i, q)| matches!(q, Piece::Letter('y' | 'm' | 'd' | 'e' | 'a' | 'b' | 'g', _)) && !minute(&p.pieces, i));
        let hours = p.pieces.iter().any(|q| matches!(q, Piece::Letter('h', _) | Piece::Whole(..)));
        own = parts(match (days, hours) { (true, false) if p.system => tr("mmmm d, yyyy", "yyyy\"年\"m\"月\"d\"日\""), (true, false) => "yyyy/m/d", (true, true) => "yyyy/m/d h:mm", _ => "h:mm:ss" }).remove(0).pieces;
        &own
    } else { &p.pieces };
    // Parts of a second are only kept if they're asked for.
    let small = (0..pieces.len()).find(|i| pieces[*i] == Piece::Mark('.') && pieces.get(i + 1) == Some(&Piece::Mark('0'))).map_or(0, |i| pieces[i + 1..].iter().take_while(|p| **p == Piece::Mark('0')).count());
    if small > 3 { return None; }
    let unit = 10i64.pow(small as u32);
    let all = (v * 86400.0 * unit as f64).round() as i64;
    // A day goes on to its very end.
    let timed = pieces.iter().enumerate().any(|(i, p)| matches!(p, Piece::Letter('h' | 's', _) | Piece::Whole(..)) || minute(pieces, i));
    let (secs, part) = if timed { (all / unit, all % unit) } else { (v.floor() as i64 * 86400, 0) };
    let (n, t) = (secs / 86400 + if old { 1462 } else { 0 }, secs % 86400);
    // There was no 29 February 1900, but the first spreadsheets thought so, and began with a day before the first.
    let (y, m, d) = match n { 0 => (1900, 1, 0), 60 => (1900, 2, 29), 1..60 => day(n + 1), _ => day(n) };
    let w = ((n + 6) % 7) as usize;
    let (h, min, s) = (t / 3600, t / 60 % 60, t % 60);
    let goes_on = |c: char| pieces.iter().any(|p| matches!(p, Piece::Whole(w, _) if *w == c));
    let half = pieces.iter().any(|p| matches!(p, Piece::Half(_)));
    let pad = |v: i64, n: usize| if n > 1 { format!("{v:02}") } else { v.to_string() };
    let (mut out, mut skip) = (String::new(), 0);
    for (i, q) in pieces.iter().enumerate() {
        if skip > 0 { skip -= 1; continue; }
        match q {
            Piece::Words(s) => out.push_str(s),
            Piece::Slash => out.push('/'),
            Piece::Half(v) => out.push_str(v[(h >= 12) as usize]),
            Piece::Whole('h', n) | Piece::Letter('h', n) if matches!(q, Piece::Whole(..)) || goes_on('h') => out.push_str(&format!("{:0n$}", secs / 3600)),
            Piece::Whole('m', n) | Piece::Letter('m', n) if matches!(q, Piece::Whole(..)) || goes_on('m') && minute(pieces, i) => out.push_str(&format!("{:0n$}", secs / 60)),
            Piece::Whole(_, n) | Piece::Letter('s', n) if matches!(q, Piece::Whole(..)) || goes_on('s') => out.push_str(&format!("{:0n$}", secs)),
            Piece::Letter('h', n) => out.push_str(&pad(if half { (h + 11) % 12 + 1 } else { h }, *n)),
            Piece::Letter('s', n) => out.push_str(&pad(s, *n)),
            // Minutes beside hours or seconds, otherwise months.
            Piece::Letter('m', n) if minute(pieces, i) => out.push_str(&pad(min, *n)),
            Piece::Letter('m', n) => match n { 1 | 2 => out.push_str(&pad(m as i64, *n)), 3 => out.push_str(&MONTHS[m - 1][..3]), 5 => out.push_str(&MONTHS[m - 1][..1]), _ => out.push_str(MONTHS[m - 1]) },
            Piece::Letter('y', 1..=2) => out.push_str(&format!("{:02}", y % 100)),
            Piece::Letter('y' | 'e', _) => out.push_str(&y.to_string()),
            Piece::Letter('d', n) => match n { 1 | 2 => out.push_str(&pad(d, *n)), _ if p.chinese => { out.push_str(if *n == 3 { "周" } else { "星期" }); out.push_str(WEEK[w]); } 3 => out.push_str(&DAYS[w][..3]), _ => out.push_str(DAYS[w]) },
            Piece::Letter('a', n) => { if *n > 3 { out.push_str("星期"); } out.push_str(WEEK[w]); }
            Piece::Mark('.') if small > 0 && pieces.get(i + 1) == Some(&Piece::Mark('0')) => {
                if !matches!(pieces[..i].iter().rev().find_map(time), Some('s')) { return None; }
                out.push_str(&format!(".{part:0small$}"));
                skip = small;
            }
            Piece::Mark(c @ ('.' | ',')) => out.push(*c),
            _ => return None,
        }
    }
    Some(out.trim().into())
}

/// Without a format: no more digits than anyone wants to see.
fn general(v: f64) -> String {
    if !v.is_finite() { return v.to_string(); }
    let sign = if v < 0.0 { "-" } else { "" };
    if v == 0.0 { return "0".into(); }
    if v == v.trunc() && v.abs() < 1e15 { return format!("{v:.0}"); }
    let d = digits(v);
    if !(1e-4..1e11).contains(&v.abs()) {
        let (mut i, f) = rounded(&(d.0, 1), 5);
        let e = d.1 - 1 + (i.len() > 1) as i32;
        i.truncate(1);
        return format!("{sign}{}E{}{:02}", format!("{i}.{f}").trim_end_matches('0').trim_end_matches('.'), if e < 0 { '-' } else { '+' }, e.abs());
    }
    let (i, f) = rounded(&d, (10 - d.1).clamp(0, 9) as usize);
    format!("{sign}{}.{f}", if i.is_empty() { "0" } else { &i }).trim_end_matches('0').trim_end_matches('.').into()
}

/// The number for "2026-12-28" or "2026-12-28T09:30:00".
pub fn written(s: &str, old: bool) -> Option<f64> {
    let (d, t) = s.split_once('T').unwrap_or((s, "0"));
    let mut v = d.splitn(3, '-').map(|n| n.parse::<i64>().ok());
    let (y, m, d) = (v.next()??, v.next()??, v.next()??);
    if !(1900..=9999).contains(&y) || !(1..=12).contains(&m) || !(1..=31).contains(&d) { return None; }
    let (from, mp) = (if m <= 2 { y - 1 } else { y }, (m + 9) % 12);
    let n = from * 365 + from / 4 - from / 100 + from / 400 + (153 * mp + 2) / 5 + d - 1 - 719468 + 25569;
    if day(n) != (y, m as usize, d) { return None; }
    let n = if old { n - 1462 } else if n < 61 { n - 1 } else { n };
    let (mut secs, mut unit) = (0.0, 3600.0);
    for part in t.trim_end_matches('Z').splitn(3, ':') { secs += part.parse::<f64>().ok().filter(|n| (0.0..60.0).contains(n))? * unit; unit /= 60.0; }
    (n >= 0).then_some(n as f64 + secs / 86400.0)
}

/// The `n`th of a list that counts this way, by the names Word or OpenDocument has for it.
pub fn counted(n: u32, how: &str) -> String {
    let letter = |a: u8| if n == 0 { String::new() } else { ((a + ((n - 1) % 26) as u8) as char).to_string().repeat(((n - 1) / 26 + 1).min(9) as usize) };
    match how {
        "lowerLetter" | "a" => letter(b'a'),
        "upperLetter" | "A" => letter(b'A'),
        "lowerRoman" | "i" => roman(n).to_lowercase(),
        "upperRoman" | "I" => roman(n),
        "decimalZero" => format!("{n:02}"),
        "none" => String::new(),
        "decimalEnclosedCircle" | "decimalEnclosedCircleChinese" | "①, ②, ③, ..." if (1..=20).contains(&n) => char::from_u32(0x245f + n).unwrap().into(),
        h if h.starts_with("chineseCounting") || ["ideographDigital", "japaneseCounting", "taiwaneseCounting", "taiwaneseCountingThousand", "一, 二, 三, ..."].contains(&h) => chinese(n),
        _ => n.to_string(),
    }
}
fn roman(mut n: u32) -> String {
    if n > 3999 { return n.to_string(); }
    let mut s = String::new();
    for (v, t) in [(1000, "M"), (900, "CM"), (500, "D"), (400, "CD"), (100, "C"), (90, "XC"), (50, "L"), (40, "XL"), (10, "X"), (9, "IX"), (5, "V"), (4, "IV"), (1, "I")] { while n >= v { s.push_str(t); n -= v; } }
    s
}
fn chinese(n: u32) -> String {
    const DIGITS: [&str; 10] = ["零", "一", "二", "三", "四", "五", "六", "七", "八", "九"];
    if n == 0 || n > 9999 { return n.to_string(); }
    let (mut s, mut gap) = (String::new(), false);
    for (v, t) in [(1000, "千"), (100, "百"), (10, "十"), (1, "")] {
        let d = n / v % 10;
        if d == 0 { gap = !s.is_empty(); continue; }
        if gap { s.push_str("零"); gap = false; }
        if !(d == 1 && v == 10 && s.is_empty()) { s.push_str(DIGITS[d as usize]); }
        s.push_str(t);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_look_as_in_a_spreadsheet() {
        for (code, v, want) in [
            ("General", 0.30000000000000004, "0.3"), ("General", 1234567.0, "1234567"), ("General", -2.5, "-2.5"), ("General", 1.0 / 3.0, "0.333333333"), ("General", 1.5e20, "1.5E+20"), ("General", 0.00001, "1E-05"), ("@", 7.0, "7"),
            ("0", 2.6, "3"), ("0.00", 3.0, "3.00"), ("#,##0.00", 1234567.891, "1,234,567.89"), ("#,##0", 999.0, "999"), ("#,##0", -1234.0, "-1,234"), ("0%", 0.256, "26%"), ("0.00%", 0.1234, "12.34%"), ("0.00E+00", 12345.0, "1.23E+04"),
            ("\"¥\"#,##0.00", 88.5, "¥88.50"), ("[$¥-804]#,##0;[Red]\\-[$¥-804]#,##0", -1200.0, "-¥1,200"), ("0.00_);[Red]\\(0.00\\)", -3.0, "(3.00)"), ("0.0#", 1.25, "1.25"), ("0.0#", 1.5, "1.5"), ("#", 0.0, ""), ("000", 7.0, "007"), ("0.0,\"千\"", 12345.0, "12.3千"),
            ("0\"件\"", 5.0, "5件"), ("0;-0;\"-\"", 0.0, "-"), ("#,##0.00", -0.001, "0.00"), ("_ ¥* #,##0.00_ ;_ ¥* -#,##0.00_ ;_ ¥* \"-\"??_ ;_ @_ ", 12.0, "¥12.00"), ("", 4.0, "4"),
            // Words among the digits, counted from the right.
            ("0!.0,\"万\"", 123456.0, "12.3万"), ("0\\.0,\"万\"", 123456.0, "12.3万"), ("0\\.0,\"万\"", -123456.0, "-12.3万"), ("#!.0000\"万\"", 123456.0, "12.3456万"), ("#!.0000\"万\"", 5.0, ".0005万"), ("000-0000", 5551234.0, "555-1234"), ("000-0000", 5.0, "000-0005"), ("000\\-0000\\-0000", 13800138000.0, "138-0013-8000"), ("0000\"-\"00\"-\"00", 20261228.0, "2026-12-28"), ("#,##0\"元\"0", 12345.0, "12,34元5"), ("0.0\"x\"0", 1.25, "1.2x5"),
            // Which part is for which numbers.
            ("[>=1000000]0.0,,\"M\";[>=1000]0.0,\"K\";0", 2_500_000.0, "2.5M"), ("[>=1000000]0.0,,\"M\";[>=1000]0.0,\"K\";0", 1500.0, "1.5K"), ("[>=1000000]0.0,,\"M\";[>=1000]0.0,\"K\";0", 12.0, "12"), ("[>=1000000]0.0,,\"M\";[>=1000]0.0,\"K\";0", -1500.0, "-1500"),
            ("[>=10000]0.00,\"k\";0.00", 12345.0, "12.35k"), ("[>=10000]0.00,\"k\";0.00", 99.0, "99.00"), ("[Red][<60]0.0;[Blue]0", 59.0, "59.0"), ("[Red][<60]0.0;[蓝色]0", 60.0, "60"), ("[<0]\"亏\"0;0", -5.0, "亏5"), ("[=1]\"是\";[=0]\"否\";0", 0.0, "否"), ("[>5]0", 1.5, "1.5"), ("0;", -5.0, ""), (";;;", 5.0, ""), ("0;-0;;@", 0.0, ""), ("0;@", -5.0, "-5"),
            // Halves go up, by the 15 digits it has.
            ("#,##0", 1234.5, "1,235"), ("0%", 0.125, "13%"), ("0.00", 2.675, "2.68"), ("0.00", 1.005, "1.01"), ("0", -2.5, "-3"), ("0.0", 9.95, "10.0"), ("0.00E+00", 9.999, "1.00E+01"), ("0", 0.5, "1"), ("0.00", 0.004, "0.00"), ("0.0", 0.05, "0.1"), ("##0.0E+0", 123456.0, "123.5E+3"), ("##0.0E+0", 999999.5, "1.0E+6"), ("0.0E-0", 1500.0, "1.5E3"),
            ("#,##0,.00\"K\"", 1234567.0, "1,234.57K"), ("0.00,,", 1234567.0, "1.23"), ("#,##0,,\"M\"", 1.5e9, "1,500M"), ("0.##", 3.0, "3."), ("#.##", 0.5, ".5"), (".00", 1.5, "1.50"),
            ("\"合计 \"General", 12.5, "合计 12.5"), ("General\"元\"", -3.0, "-3元"), ("G/通用格式\"人\"", 7.0, "7人"), ("General;\"负\"General", -3.0, "负3"),
            (usual(41), 0.0, "-"), (usual(44), -5.0, "¥-5.00"),
            // Nothing is made up where it's more than this can do.
            // Only a colour says it's negative.
            ("0.00;[Red]0.00", -5.0, "-5.00"), ("#,##0.00;[红色]#,##0.00", -1234.5, "-1,234.50"), ("0.00%;[Red]0.00%", -0.05, "-5.00%"), ("0.00_ ;[Color 3]0.00\\ ", -5.0, "-5.00"), ("0.00_);[颜色 3]0.00", -5.0, "-5.00"), ("\"¥\"#,##0;[Red]\"¥\"#,##0;0", -5.0, "-¥5"), ("[Red][<0]0.0;0.0", -5.0, "-5.0"), ("General;[Red]General", -5.0, "-5"), ("0.00;[Red]0.00", 5.0, "5.00"),
            ("0.00;[Red]-0.00", -5.0, "-5.00"), ("0.00;[Red](0.00)", -5.0, "(5.00)"), ("0.00;[Red]\"亏\"0.00", -5.0, "亏5.00"), ("↑0;[Red]↓0", -5.0, "↓5"), ("0;0", -5.0, "5"),
            // From the tables that Apache POI has of what Excel shows.
            ("|####.####|e-|#|", 123456.789, "|12.3457|e|4|"), ("|0,000000.0000|e+|0|", 123456.789, "|0,123,456.7890|e|+0|"), ("|#.#|E+|#|", 1.23456789e-5, "|1.2|E|-5|"), ("|####.####|e-|#|", 0.0, "|0000.|e|0|"),
            ("# ?/?", 0.5, "0.5"), ("0.0.0", 7.25, "7.25"), ("0x0", 7.0, "7"), ("[DBNum2][$-804]0", 123.0, "123"), ("[what]0.0", 7.25, "7.25"), ("0", 1e40, "1E+40"), ("0/100", 7.25, "7.25"), ("0;0;0;0;0", 7.25, "7.25"),
        ] { assert_eq!(shown(code, v, false), want, "{code} {v}"); }
    }

    #[test]
    #[allow(clippy::approx_constant)] // As the examples have it, with just these digits.
    fn dates_are_dates() {
        for (code, v, want) in [
            (usual(14), 45321.0, "2024/1/30"), (usual(31), 46384.0, "2026年12月28日"), (usual(57), 46384.0, "2026年12月"), (usual(58), 46384.0, "12月28日"), (usual(22), 46384.5, "2026/12/28 12:00"), (usual(20), 0.375, "9:00"), (usual(46), 1.5, "36:00:00"), (usual(45), 0.001, "01:26"),
            ("yyyy-mm-dd", 45321.0, "2024-01-30"), ("yyyy\\-mm\\-dd\\ hh:mm:ss", 45321.75, "2024-01-30 18:00:00"), ("[$-804]yyyy\"年\"m\"月\"d\"日\" aaaa;@", 46384.0, "2026年12月28日 星期一"), ("m/d/yy h:mm AM/PM", 45321.75, "1/30/24 6:00 PM"), ("上午/下午h\"时\"mm\"分\"", 0.25, "上午6时00分"),
            ("d-mmm-yy", 45321.0, "30-Jan-24"), ("yyyy/m/d", 1.0, "1900/1/1"), ("yyyy/m/d", 60.0, "1900/2/29"), ("yyyy/m/d", 61.0, "1900/3/1"), ("yyyy/m/d", -5.0, "-5"), ("dddd", 46384.0, "Monday"), ("h:mm", 0.99999999, "0:00"), ("mm:ss.0", 0.0000126, "00:01.1"), ("h:mm:ss.00", 0.123456, "2:57:46.60"), ("yyyy-mm-dd hh:mm:ss.000", 46384.123456, "2026-12-28 02:57:46.598"), ("ss.0000", 0.5, "0.5"),
            ("s:m\" @ hour \"[hh]", 3.14159, "53:23 @ hour 75"), ("\"It was \"[h]\" [yes, \"h\"] hours and \"mm:ss", 3.14159, "It was 75 [yes, 75] hours and 23:53"), ("[s]\" [yes, \"ss\"] seconds\"", 3.14159, "271433 [yes, 271433] seconds"), ("[h]:m:s.000", -3.14159, "-75:23:53.376"), ("hh:mm:ss a/p", 0.6, "02:24:00 p"), ("h:mm:ss m/d", 45321.5, "12:00:00 1/30"),
            ("yyyy/m/d", 0.0, "1900/1/0"), ("h:mm", 0.0, "0:00"), ("yyyy/m/d", 45321.999999, "2024/1/30"), ("yyyy.m.d", 45321.0, "2024.1.30"), ("yyyy/m/d aaaa", 45321.0, "2024/1/30 星期二"), ("[mm]:ss", 0.0625, "90:00"), ("[Red]yyyy/m/d;@", 45321.0, "2024/1/30"),
            ("[$-804]dddd", 46384.0, "星期一"), ("[$-804]ddd", 46384.0, "周一"),
            // Another calendar, or what the system has: still the day it is.
            ("[$-404]e/m/d", 45321.0, "2024/1/30"), ("ggge\"年\"", 45321.0, "2024/1/30"), ("[$-F800]dddd\\, mmmm dd\\, yyyy", 45321.0, "2024年1月30日"), ("[$-F400]h:mm:ss AM/PM", 0.4, "9:36:00"), ("[DBNum1][$-804]m\"月\"d\"日\"", 45321.0, "1月30日"),
        ] { assert_eq!(shown(code, v, false), want, "{code} {v}"); }
        for (code, v, want) in [("yyyy/m/d", 43859.0, "2024/1/30"), ("[h]:mm", 1.5, "36:00"), ("[mm]", 1.5, "2160"), ("[ss]", 0.001, "86"), ("yyyy/m/d", 0.0, "1904/1/1"), ("m/d h:mm", 43859.5, "1/30 12:00")] { assert_eq!(shown(code, v, true), want, "{code} {v}"); }
        assert_eq!([written("2024-01-30", true), written("1900-01-01", false), written("1900-03-01", false), written("2024-01-30T12:00:00+08:00", false)], [Some(43859.0), Some(1.0), Some(61.0), None]);
        assert_eq!(["2024-01-30", "2024-01-30T18:00:00Z", "x", "2024-02-30"].map(|s| written(s, false)), [Some(45321.0), Some(45321.75), None, None]);
        // No format makes it fall over.
        for code in ["[", "[h", "\"", "\\", "_", ";;;;;;", ";", "E+", "0E+", ".", "%", ",,,", "yyyyyyyyyyyyyy", "?/?", "mmmmmmm", "0.0.0.0", "[$", "[]", "*", "b", "ggge", "00:00", "s.000", "#.", ".00", "0/0"] { for v in [0.0, -1.5, 45321.3, 1e300, 1e-300, f64::NAN, f64::INFINITY] { shown(code, v, false); } }
    }

    #[test]
    fn lists_count() {
        for (n, how, want) in [(3, "decimal", "3"), (2, "lowerLetter", "b"), (28, "A", "BB"), (14, "lowerRoman", "xiv"), (1, "chineseCounting", "一"), (10, "chineseCountingThousand", "十"), (21, "chineseCounting", "二十一"), (105, "chineseCounting", "一百零五"), (2, "decimalEnclosedCircle", "②"), (0, "a", "")] { assert_eq!(counted(n, how), want); }
    }
}

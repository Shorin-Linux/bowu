//! Numbers as a spreadsheet shows them, and as lists count.

/// The formats every program knows by their number alone. Dates are those of a Chinese Excel.
pub fn usual(id: u32) -> &'static str {
    match id {
        1 => "0", 2 => "0.00", 3 => "#,##0", 4 => "#,##0.00", 5 | 6 => "¥#,##0;¥-#,##0", 7 | 8 => "¥#,##0.00;¥-#,##0.00", 9 => "0%", 10 => "0.00%", 11 => "0.00E+00", 12 | 13 => "# ?/?",
        14 => "yyyy/m/d", 15 => "d-mmm-yy", 16 => "d-mmm", 17 => "mmm-yy", 18 => "h:mm AM/PM", 19 => "h:mm:ss AM/PM", 20 => "h:mm", 21 => "h:mm:ss", 22 => "yyyy/m/d h:mm",
        27 | 36 | 50 | 52 | 57 => "yyyy\"年\"m\"月\"", 28 | 29 | 51 | 53 | 54 | 58 => "m\"月\"d\"日\"", 30 => "m-d-yy", 31 => "yyyy\"年\"m\"月\"d\"日\"", 32 => "h\"时\"mm\"分\"", 33 => "h\"时\"mm\"分\"ss\"秒\"",
        34 | 55 => "上午/下午h\"时\"mm\"分\"", 35 | 56 => "上午/下午h\"时\"mm\"分\"ss\"秒\"",
        37 | 38 => "#,##0;-#,##0", 39 | 40 => "#,##0.00;-#,##0.00", 41 => "#,##0", 42 => "¥#,##0", 43 => "#,##0.00", 44 => "¥#,##0.00", 45 => "mm:ss", 46 => "[h]:mm:ss", 47 => "mm:ss.0", 48 => "##0.0E+0",
        _ => "General",
    }
}

#[derive(Clone, PartialEq, Debug)]
enum Piece { Words(String), /** The same letter so many times. */ Letter(char, usize), /** Time that goes on past a day. */ Whole(char, usize), Half([&'static str; 2]), /** Where a digit goes, a point, a comma or a percent sign. */ Mark(char), Power }

fn pieces(code: &str) -> Vec<Vec<Piece>> {
    let (mut all, mut v, mut rest) = (vec![], vec![], code);
    let say = |v: &mut Vec<Piece>, s: &str| if let Some(Piece::Words(w)) = v.last_mut() { w.push_str(s) } else { v.push(Piece::Words(s.into())) };
    while let Some(c) = rest.chars().next() {
        let after = &rest[c.len_utf8()..];
        if let Some((n, h)) = [("AM/PM", ["AM", "PM"]), ("am/pm", ["AM", "PM"]), ("A/P", ["A", "P"]), ("上午/下午", ["上午", "下午"])].into_iter().find(|(n, _)| rest.starts_with(n)) { v.push(Piece::Half(h)); rest = &rest[n.len()..]; continue; }
        rest = after;
        match c {
            ';' => { all.push(std::mem::take(&mut v)); if all.len() == 4 { return all; } }
            '"' => { let (s, r) = after.split_once('"').unwrap_or((after, "")); say(&mut v, s); rest = r; }
            '\\' | '!' => { let n = after.chars().next().map_or(0, char::len_utf8); say(&mut v, &after[..n]); rest = &after[n..]; }
            // Room as wide as that one, and one that fills what's left.
            '_' | '*' => { let n = after.chars().next().map_or(0, char::len_utf8); if c == '_' { say(&mut v, " "); } rest = &after[n..]; }
            '[' => {
                let (s, r) = after.split_once(']').unwrap_or((after, ""));
                rest = r;
                let first = s.chars().next().unwrap_or(' ').to_ascii_lowercase();
                if "hms".contains(first) && s.chars().all(|c| c.to_ascii_lowercase() == first) { v.push(Piece::Whole(first, s.len())); }
                // "[$¥-804]": what comes after the dash is only whose it is.
                else if let Some(s) = s.strip_prefix('$') { say(&mut v, s.split('-').next().unwrap_or("")); }
            }
            'E' | 'e' if after.starts_with(['+', '-']) => { v.push(Piece::Power); rest = &after[1..]; }
            '0' | '#' | '?' | '.' | ',' | '%' => v.push(Piece::Mark(c)),
            _ if "ymdhsaebgYMDHS".contains(c) => { let c = c.to_ascii_lowercase(); if let Some(Piece::Letter(l, n)) = v.last_mut() && *l == c { *n += 1; } else { v.push(Piece::Letter(c, 1)); } }
            '@' => {}
            c => say(&mut v, c.encode_utf8(&mut [0; 4])),
        }
    }
    all.push(v);
    all
}

/// A number the way its format has it. `old` when days are counted from 1904.
pub fn shown(code: &str, v: f64, old: bool) -> String {
    if !v.is_finite() { return general(v); }
    if code.is_empty() || code.contains("General") || code.contains("通用格式") || code == "@" { return general(v); }
    let all = pieces(code);
    let own = v < 0.0 && all.len() > 1 && !all[1].is_empty();
    let p = &all[if own { 1 } else if v == 0.0 && all.len() > 2 { 2 } else { 0 }];
    if p.iter().any(|p| matches!(p, Piece::Letter(..) | Piece::Whole(..) | Piece::Half(_))) { return date(p, v, old).unwrap_or_else(|| general(v)); }
    if !p.iter().any(|p| matches!(p, Piece::Mark('0' | '#' | '?'))) { let s: String = p.iter().filter_map(|p| if let Piece::Words(s) = p { Some(s.as_str()) } else { None }).collect(); return if s.trim().is_empty() && !own && v != 0.0 { general(v) } else { s.trim().into() }; }
    number(p, if own { v.abs() } else { v })
}

fn number(p: &[Piece], v: f64) -> String {
    let digit = |p: &Piece| matches!(p, Piece::Mark('0' | '#' | '?'));
    // Fractions are more trouble than they're worth.
    if p.iter().any(|p| matches!(p, Piece::Words(s) if s.contains('/'))) { return general(v); }
    let (first, last) = (p.iter().position(digit).unwrap(), p.iter().rposition(digit).unwrap());
    let point = p.iter().position(|p| *p == Piece::Mark('.'));
    let power = p.iter().position(|p| *p == Piece::Power);
    let whole = point.or(power).unwrap_or(last + 1);
    let end = power.unwrap_or(p.len());
    let after = |c: Option<char>| point.map_or(0, |i| p[i..end].iter().filter(|p| digit(p) && c.is_none_or(|c| **p == Piece::Mark(c))).count());
    let (most, least) = (after(None).min(20), after(Some('0')));
    let mut v = v * 100f64.powi(p.iter().filter(|p| **p == Piece::Mark('%')).count() as i32);
    // Commas at the end leave out thousands.
    if power.is_none() { v /= 1000f64.powi(p[last + 1..].iter().take_while(|p| **p == Piece::Mark(',')).count() as i32); }
    let mut tens = 0;
    if power.is_some() && v != 0.0 { tens = v.abs().log10().floor() as i32; v /= 10f64.powi(tens); if format!("{:.*}", most, v.abs()).starts_with("10") { v /= 10.0; tens += 1; } }
    let s = format!("{:.*}", most, v.abs());
    let (i, d) = s.split_once('.').unwrap_or((&s, ""));
    let mut d = d.to_owned();
    while d.len() > least && d.ends_with('0') { d.pop(); }
    let zeros = p[first.min(whole)..whole].iter().filter(|p| **p == Piece::Mark('0')).count();
    let mut i = if zeros == 0 && i == "0" { String::new() } else { format!("{i:0>zeros$}") };
    if whole > first && p[first..whole].windows(2).any(|w| w[0] == Piece::Mark(',') && digit(&w[1])) { let mut n = i.len(); while n > 3 { n -= 3; i.insert(n, ','); } }
    let none = v == 0.0 || s.bytes().all(|b| b == b'0' || b == b'.');
    let mut out = String::new();
    if v < 0.0 && !none { out.push('-'); }
    let words = |p: &[Piece], out: &mut String| for p in p { match p { Piece::Words(s) => out.push_str(s), Piece::Mark('%') => out.push('%'), _ => {} } };
    let begin = first.min(point.unwrap_or(first));
    words(&p[..begin], &mut out);
    out.push_str(&i);
    if point.is_some() && !(d.is_empty() && least == 0) { out.push('.'); out.push_str(&d); }
    // What's among the digits, as in a phone number, isn't kept in its place.
    if power.is_some() { out.push_str(&format!("E{}{:02}", if tens < 0 { '-' } else { '+' }, tens.abs())); }
    words(&p[begin..], &mut out);
    out.trim().into()
}

/// The day a number stands for: year, month, day and day of the week from Sunday.
fn day(n: i64) -> (i64, usize, i64, usize) {
    // Days since 1970, by the Gregorian calendar in years that begin in March.
    let z = n - 25569 + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + (m <= 2) as i64, m as usize, doy - (153 * mp + 2) / 5 + 1, (n - 1).rem_euclid(7) as usize)
}

fn date(p: &[Piece], v: f64, old: bool) -> Option<String> {
    const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
    const WEEK: [&str; 7] = ["日", "一", "二", "三", "四", "五", "六"];
    if !(0.0..2_958_466.0).contains(&v) { return None; }
    let v = v + if old { 1462.0 } else { 0.0 };
    // Tenths are only kept if they're asked for.
    let tenths = p.iter().any(|p| *p == Piece::Mark('0'));
    let secs = if tenths { (v * 864_000.0).round() as i64 / 10 } else { (v * 86400.0).round() as i64 };
    let (n, t) = (secs.div_euclid(86400), secs.rem_euclid(86400));
    // There was no 29 February 1900, but the first spreadsheets thought so.
    let (y, m, d, w) = if n == 60 && !old { (1900, 2, 29, 3) } else { day(if n < 60 && !old { n + 1 } else { n }) };
    let (h, min, s) = (t / 3600, t / 60 % 60, t % 60);
    let half = p.iter().any(|p| matches!(p, Piece::Half(_)));
    let pad = |v: i64, n: usize| if n > 1 { format!("{v:02}") } else { v.to_string() };
    let mut out = String::new();
    let time = |p: &Piece| match p { Piece::Letter(c @ ('h' | 's' | 'm'), _) | Piece::Whole(c, _) => Some(*c), Piece::Letter(..) => Some('x'), _ => None };
    for (i, q) in p.iter().enumerate() {
        match q {
            Piece::Words(s) => out.push_str(s),
            Piece::Half(v) => out.push_str(v[(h >= 12) as usize]),
            Piece::Whole('h', n) => out.push_str(&format!("{:0n$}", secs / 3600)),
            Piece::Whole('m', n) => out.push_str(&format!("{:0n$}", secs / 60)),
            Piece::Whole(_, n) => out.push_str(&format!("{:0n$}", secs)),
            Piece::Letter('h', n) => out.push_str(&pad(if half { (h + 11) % 12 + 1 } else { h }, *n)),
            Piece::Letter('s', n) => out.push_str(&pad(s, *n)),
            // Minutes beside hours or seconds, otherwise months.
            Piece::Letter('m', 1..=2) if p[..i].iter().rev().find_map(time) == Some('h') || p[i + 1..].iter().find_map(time) == Some('s') => { let Piece::Letter(_, n) = q else { unreachable!() }; out.push_str(&pad(min, *n)) }
            Piece::Letter('m', n) => match n { 1 | 2 => out.push_str(&pad(m as i64, *n)), 3 => out.push_str(&MONTHS[m - 1][..3]), 5 => out.push_str(&MONTHS[m - 1][..1]), _ => out.push_str(MONTHS[m - 1]) },
            Piece::Letter('y', 1..=2) => out.push_str(&format!("{:02}", y % 100)),
            Piece::Letter('y' | 'e', _) => out.push_str(&y.to_string()),
            Piece::Letter('d', n) => match n { 1 | 2 => out.push_str(&pad(d, *n)), 3 => out.push_str(&DAYS[w][..3]), _ => out.push_str(DAYS[w]) },
            Piece::Letter('a', n) => { if *n > 3 { out.push_str("星期"); } out.push_str(WEEK[w]); }
            Piece::Letter(..) => return None,
            Piece::Mark('0') => if !out.ends_with(|c: char| c.is_ascii_digit()) || p[i - 1] == Piece::Mark('.') { out.push_str(&((v * 864_000.0).round() as i64 % 10).to_string()); } else { out.push('0'); },
            Piece::Mark(c) => out.push(*c),
            Piece::Power => {}
        }
    }
    Some(out.trim().into())
}

/// Without a format: no more digits than anyone wants to see.
fn general(v: f64) -> String {
    if v == 0.0 { return "0".into(); }
    if v == v.trunc() && v.abs() < 1e15 { return format!("{v:.0}"); }
    if !(1e-4..1e11).contains(&v.abs()) { let s = format!("{v:.5e}"); let (n, e) = s.split_once('e').unwrap_or((&s, "0")); let e: i32 = e.parse().unwrap_or(0); return format!("{}E{}{:02}", n.trim_end_matches('0').trim_end_matches('.'), if e < 0 { '-' } else { '+' }, e.abs()); }
    let s = format!("{:.*}", (9 - v.abs().log10().floor() as i32).clamp(0, 13) as usize, v);
    if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').into() } else { s }
}

/// The number for "2026-12-28" or "2026-12-28T09:30:00".
pub fn written(s: &str) -> Option<f64> {
    let (d, t) = s.split_once('T').unwrap_or((s, ""));
    let mut v = d.splitn(3, '-').map(|n| n.parse::<i64>().ok());
    let (y, m, d) = (v.next()??, v.next()??, v.next()??);
    if !(1900..=9999).contains(&y) || !(1..=12).contains(&m) || !(1..=31).contains(&d) { return None; }
    let (y, mp) = (if m <= 2 { y - 1 } else { y }, (m + 9) % 12);
    let n = y * 365 + y / 4 - y / 100 + y / 400 + (153 * mp + 2) / 5 + d - 1 - 719468 + 25569;
    let mut t = t.trim_end_matches('Z').splitn(3, ':').map(|n| n.parse::<f64>().unwrap_or(0.0));
    let mut next = || t.next().unwrap_or(0.0);
    Some(n as f64 + (next() * 3600.0 + next() * 60.0 + next()) / 86400.0)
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
            ("General", 0.30000000000000004, "0.3"), ("General", 1234567.0, "1234567"), ("General", -2.5, "-2.5"), ("General", 1.0 / 3.0, "0.3333333333"), ("General", 1.5e20, "1.5E+20"), ("General", 0.00001, "1E-05"), ("@", 7.0, "7"),
            ("0", 2.6, "3"), ("0.00", 3.0, "3.00"), ("#,##0.00", 1234567.891, "1,234,567.89"), ("#,##0", 999.0, "999"), ("#,##0", -1234.0, "-1,234"), ("0%", 0.256, "26%"), ("0.00%", 0.1234, "12.34%"), ("0.00E+00", 12345.0, "1.23E+04"),
            ("\"¥\"#,##0.00", 88.5, "¥88.50"), ("[$¥-804]#,##0;[Red]\\-[$¥-804]#,##0", -1200.0, "-¥1,200"), ("0.00_);[Red]\\(0.00\\)", -3.0, "(3.00)"), ("0.0#", 1.25, "1.25"), ("0.0#", 1.5, "1.5"), ("#", 0.0, ""), ("000", 7.0, "007"), ("0.0,\"千\"", 12345.0, "12.3千"),
            ("0\"件\"", 5.0, "5件"), ("0;-0;\"-\"", 0.0, "-"), ("#,##0.00", -0.001, "0.00"), ("_ ¥* #,##0.00_ ;_ ¥* -#,##0.00_ ;_ ¥* \"-\"??_ ;_ @_ ", 12.0, "¥12.00"), ("", 4.0, "4"),
        ] { assert_eq!(shown(code, v, false), want, "{code} {v}"); }
    }

    #[test]
    fn dates_are_dates() {
        for (code, v, want) in [
            (usual(14), 45321.0, "2024/1/30"), (usual(31), 46384.0, "2026年12月28日"), (usual(57), 46384.0, "2026年12月"), (usual(58), 46384.0, "12月28日"), (usual(22), 46384.5, "2026/12/28 12:00"), (usual(20), 0.375, "9:00"), (usual(46), 1.5, "36:00:00"), (usual(45), 0.001, "01:26"),
            ("yyyy-mm-dd", 45321.0, "2024-01-30"), ("yyyy\\-mm\\-dd\\ hh:mm:ss", 45321.75, "2024-01-30 18:00:00"), ("[$-804]yyyy\"年\"m\"月\"d\"日\" aaaa;@", 46384.0, "2026年12月28日 星期一"), ("m/d/yy h:mm AM/PM", 45321.75, "1/30/24 6:00 PM"), ("上午/下午h\"时\"mm\"分\"", 0.25, "上午6时00分"),
            ("d-mmm-yy", 45321.0, "30-Jan-24"), ("yyyy/m/d", 1.0, "1900/1/1"), ("yyyy/m/d", 60.0, "1900/2/29"), ("yyyy/m/d", 61.0, "1900/3/1"), ("yyyy/m/d", -5.0, "-5"), ("dddd", 46384.0, "Monday"), ("h:mm", 0.99999999, "0:00"), ("mm:ss.0", 0.0000126, "00:01.1"),
        ] { assert_eq!(shown(code, v, false), want, "{code} {v}"); }
        assert_eq!(shown("yyyy/m/d", 43859.0, true), "2024/1/30");
        assert_eq!([written("2024-01-30"), written("2024-01-30T18:00:00Z"), written("x"), written("2024-13-01")], [Some(45321.0), Some(45321.75), None, None]);
        // No format makes it fall over.
        for code in ["[", "[h", "\"", "\\", "_", ";;;;;;", ";", "E+", "0E+", ".", "%", ",,,", "yyyyyyyyyyyyyy", "?/?", "mmmmmmm", "0.0.0.0", "[$", "[]", "*", "b", "ggge", "00:00", "s.000", "#.", ".00", "0/0"] { for v in [0.0, -1.5, 45321.3, 1e300, 1e-300, f64::NAN, f64::INFINITY] { shown(code, v, false); } }
    }

    #[test]
    fn lists_count() {
        for (n, how, want) in [(3, "decimal", "3"), (2, "lowerLetter", "b"), (28, "A", "BB"), (14, "lowerRoman", "xiv"), (1, "chineseCounting", "一"), (10, "chineseCountingThousand", "十"), (21, "chineseCounting", "二十一"), (105, "chineseCounting", "一百零五"), (2, "decimalEnclosedCircle", "②"), (0, "a", "")] { assert_eq!(counted(n, how), want); }
    }
}

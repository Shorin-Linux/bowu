//! What a package says at its front about the files in it. Those themselves can take long to unpack.

use std::collections::HashMap;

/// A file as it's told of: where it goes, and its mode, size and time.
pub type One = (Vec<u8>, u32, Option<u64>, Option<i64>);
/// No more than this is read of it.
pub const MOST: usize = 64 << 20;
const FILES: usize = 1 << 20;

#[derive(Default)]
pub enum Front { #[default] None, /** A deb's `md5sums`: most files, but neither links nor sizes. */ Sums(Vec<u8>), /** An rpm's header, from its index on, and how many entries that has: everything. */ Header(Vec<u8>, usize) }

/// The files in `md5sums`. Lines that aren't like the others are left out.
pub fn sums(b: &[u8]) -> impl Iterator<Item = One> {
    // One that was cut off would name another file.
    let whole = b.iter().rposition(|c| *c == b'\n').map_or(0, |i| i + 1);
    b[..whole].split(|c| *c == b'\n').filter_map(|l| {
        let (sum, path) = l.split_at_checked(34)?;
        (sum[..32].iter().all(u8::is_ascii_hexdigit) && matches!(&sum[32..], b"  " | b" *") && !path.is_empty() && !path.ends_with(b"/")).then(|| (path.to_vec(), 0o100644, None, None))
    })
}

/// The files in an rpm's header, with None for each that isn't told of rightly. None if it isn't one, or doesn't say.
pub fn header(b: &[u8], entries: usize) -> Option<impl Iterator<Item = Option<One>>> {
    let (index, store) = b.split_at_checked(entries.checked_mul(16)?)?;
    let four = |b: &[u8], i: usize| Some(u32::from_be_bytes(b.get(i..)?.first_chunk().copied()?));
    // Where a list is, and how long.
    let find = |tag: u32, kind: u32| index.as_chunks::<16>().0.iter().find(|e| four(&e[..], 0) == Some(tag) && four(&e[..], 4) == Some(kind)).and_then(|e| Some((store.get(four(e, 8)? as usize..)?, four(e, 12)? as usize)));
    let words = |tag| find(tag, 8).map(|(b, n)| (b.split(|c| *c == 0).take(n), n));
    let number = |tag, kind, wide: usize| { let l = find(tag, kind); move |i: usize| { let (b, n) = l?; (i < n).then_some(())?; Some(b.get(i * wide..)?.get(..wide)?.iter().fold(0u64, |a, c| a << 8 | *c as u64)) } };
    let ((mut names, n), (dirs, folders)) = (words(1117)?, words(1118)?);
    if n > FILES || folders > n { return None; }
    let dirs: Vec<&[u8]> = dirs.map(|d| &d[..d.len().min(4096)]).collect();
    let (dir, mode, time, flags, inode, device) = (number(1116, 4, 4), number(1030, 3, 2), number(1034, 4, 4), number(1037, 4, 4), number(1096, 4, 4), number(1095, 4, 4));
    let (small, large) = (number(1028, 4, 4), number(5008, 5, 8));
    let file = move |i: usize| (mode(i).is_some_and(|m| m & 0o170000 == 0o100000)).then(|| Some((device(i)?, inode(i).filter(|n| *n != 0)?))).flatten();
    // One file with several names is in it once, with the last of them.
    let mut last = HashMap::new();
    for i in 0..n { if let Some(f) = file(i) { last.insert(f, i); } }
    Some((0..n).filter_map(move |i| {
        let name = names.next();
        // Some are only named, for whoever makes them later.
        if flags(i).unwrap_or(0) & 64 != 0 { return None; }
        let size = if file(i).is_some_and(|f| last[&f] != i) { Some(0) } else { large(i).or_else(|| small(i)) };
        let one = || {
            let (dir, name, mode) = (dirs.get(dir(i)? as usize)?, name?, mode(i)? as u32);
            // Only the root has none.
            (!name.is_empty() || mode & 0o170000 == 0o040000).then(|| ([dir, &name[..name.len().min(4096)]].concat(), mode, size, time(i).map(|t| t as i64)))
        };
        Some(one())
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_right_lines_of_sums_count() {
        let h = "0123456789abcdef0123456789ABCDEF";
        let s = format!("{h}  usr/bin/a\n{h} */etc/b\n{h}  ../../c\nwords\n\n{h}\n{h}  \n{h}  d/\n{}  e\n{h}\tusr/f\n{h}  名 字\n{h}  cut o", &h[1..]);
        assert_eq!(sums(s.as_bytes()).map(|o| String::from_utf8(o.0).unwrap()).collect::<Vec<_>>(), ["usr/bin/a", "/etc/b", "../../c", "名 字"]);
        for b in [&b""[..], b"\n", &[0; 100], &[b'a'; 100]] { assert_eq!(sums(b).count(), 0); }
    }

    /// A header with these lists: tag, kind, how many and what.
    pub fn made(lists: &[(u32, u32, u32, Vec<u8>)]) -> Vec<u8> {
        let (mut index, mut store) = (vec![], vec![]);
        for (tag, kind, n, b) in lists { for v in [*tag, *kind, store.len() as u32, *n] { index.extend(v.to_be_bytes()); } store.extend(b); }
        [index, store].concat()
    }
    #[test]
    fn a_header_tells_of_every_file() {
        let four = |v: &[u32]| v.iter().flat_map(|v| v.to_be_bytes()).collect::<Vec<u8>>();
        let good = vec![
            (1117, 8, 5, b"a\0b\0ghost\0c\0dir\0".to_vec()), (1118, 8, 2, b"/usr/bin/\0/etc/\0".to_vec()), (1116, 4, 5, four(&[0, 0, 1, 1, 1])), (1028, 4, 5, four(&[7, 7, 9, 3, 0])),
            (1030, 3, 5, [0o100755u16, 0o100755, 0o100644, 0o120777, 0o040755].iter().flat_map(|v| v.to_be_bytes()).collect()), (1034, 4, 5, four(&[1; 5])), (1037, 4, 5, four(&[0, 0, 64, 1, 0])), (1095, 4, 5, four(&[1; 5])), (1096, 4, 5, four(&[5, 5, 6, 7, 8]))];
        let look = |l: &[(u32, u32, u32, Vec<u8>)]| header(&made(l), l.len()).map(|v| v.map(|o| o.map_or("?".into(), |o| format!("{} {:o} {:?}", String::from_utf8_lossy(&o.0), o.1, o.2))).collect::<Vec<_>>());
        assert_eq!(look(&good).unwrap(), ["/usr/bin/a 100755 Some(0)", "/usr/bin/b 100755 Some(7)", "/etc/c 120777 Some(3)", "/etc/dir 40755 Some(0)"]);
        // One without a folder, a mode or a name is missed.
        for (i, bad) in [(0, b"a\0b\0ghost\0\0dir\0".to_vec()), (2, four(&[0, 0, 1, 9, 1])), (4, good[4].3[..6].to_vec())] {
            let mut l = good.clone();
            l[i].3 = bad;
            if i == 4 { l.swap(4, 8); }
            assert!(look(&l).unwrap().contains(&"?".into()), "{i}");
        }
        // Whatever it claims, and wherever it ends, it's only read where there is something.
        let b = made(&good);
        for n in 0..b.len() { for e in [0, 1, 9, 10, usize::MAX] { if let Some(v) = header(&b[..n], e) { assert!(v.count() <= 5); } } }
        for i in 0..good.len() { for bad in [0, 1, 6, FILES as u32, u32::MAX] {
            let mut l = good.clone();
            l[i].2 = bad;
            if let Some(v) = look(&l) { assert!(v.len() <= FILES); }
            l[i].2 = 5;
            l[i].3 = vec![0xff; l[i].3.len()];
            look(&l);
        } }
        for i in 0..b.len() { let mut b = b.clone(); b[i] ^= 0xff; if let Some(v) = header(&b, 9) { v.count(); } }
        assert!(look(&good[1..]).is_none());
    }
}

//! What a file is.

pub use qingqi_core::mime::*;

/// By name, or by a first look inside when the name says nothing.
pub fn of_file(path: &std::path::Path, name: &str, m: &std::fs::Metadata) -> &'static str {
    use std::io::Read;
    let by_name = of_name(name);
    // Only regular files: opening a pipe would hang. Remote files would each cost a round trip.
    if by_name != UNKNOWN || !m.is_file() || m.len() == 0 || crate::remote::is_remote(path) { return by_name; }
    let mut b = [0u8; 512];
    let Ok(n) = std::fs::File::open(path).and_then(|mut f| f.read(&mut b)) else { return by_name };
    let b = &b[..n];
    let text = !b.contains(&0) && match std::str::from_utf8(b) { Ok(_) => true, Err(e) => e.error_len().is_none() && n == 512 };
    match b {
        [0x7f, b'E', b'L', b'F', ..] => "application/x-executable",
        [0x89, b'P', b'N', b'G', ..] => "image/png",
        [0xff, 0xd8, 0xff, ..] => "image/jpeg",
        [b'%', b'P', b'D', b'F', ..] => "application/pdf",
        [b'P', b'K', 3, 4, ..] => "application/zip",
        [b'#', b'!', ..] if text => of_name("a.sh"),
        _ if text => "text/plain",
        _ => by_name,
    }
}

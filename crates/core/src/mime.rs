//! What a file is.

use std::io::Read;
use std::path::{Path, PathBuf};

use rustix::fs::OFlags;

pub use qingqi_core::mime::*;

/// By name, then by that of the file a link leads to in the end, which is `real`, and then by a first look inside.
pub fn of_file(path: &Path, name: &str, real: Option<&Path>, m: &std::fs::Metadata) -> &'static str {
    use std::os::unix::fs::OpenOptionsExt;
    let by_name = of_name(name);
    if by_name != UNKNOWN || !m.is_file() { return by_name; }
    let by_name = real.and_then(Path::file_name).map_or(UNKNOWN, |n| of_name(&n.to_string_lossy()));
    // Remote files would each cost a round trip.
    if by_name != UNKNOWN || m.len() == 0 || crate::remote::is_remote(real.unwrap_or(path)) { return by_name; }
    let mut b = [0u8; 512];
    // It may have become a pipe since, and opening one would hang.
    let f = std::fs::File::options().read(true).custom_flags((OFlags::NONBLOCK | OFlags::NOCTTY).bits() as i32).open(path);
    let Ok(n) = f.and_then(|mut f| f.read(&mut b)) else { return UNKNOWN };
    of_start(&b[..n], n == b.len())
}

/// By how it begins. `more` is whether it goes on.
fn of_start(b: &[u8], more: bool) -> &'static str {
    let text = !b.contains(&0) && match std::str::from_utf8(b) { Ok(_) => true, Err(e) => e.error_len().is_none() && more };
    match b {
        [0x7f, b'E', b'L', b'F', ..] => "application/x-executable",
        [b'%', b'P', b'D', b'F', ..] => "application/pdf",
        [b'P', b'K', 3, 4, ..] => "application/zip",
        [b'#', b'!', ..] if text => of_name("a.sh"),
        _ if text => "text/plain",
        // What the system calls a file with that ending.
        _ => media(b).map_or(UNKNOWN, |e| of_name(&format!("a.{e}"))),
    }
}

/// The usual ending of a picture, film or sound that begins like this. It isn't text.
fn media(b: &[u8]) -> Option<&'static str> {
    let at = |i: usize, m: &[u8]| b.get(i..).is_some_and(|b| b.starts_with(m));
    let has = |m: &[u8]| b[..b.len().min(128)].windows(m.len()).any(|w| w == m);
    // Two letters could begin anything, so most of the table wouldn't do here.
    let picture = picture(b).filter(|k| match *k {
        "webp" => at(0, b"RIFF"),
        "bmp" => at(0, b"BM") && at(6, &[0; 4]),
        k => ["png", "jpeg", "gif", "avif", "avci", "heic", "jxl", "cr3", "tiff", "psd", "xcf", "jp2", "exr", "qoi", "dds"].contains(&k),
    });
    if picture.is_some() { return picture; }
    Some(match b {
        [_, _, _, _, b'f', b't', b'y', b'p', kind @ ..] => match kind { [b'q', b't', ..] => "mov", [b'M', b'4', b'A' | b'B', ..] => "m4a", [b'3', b'g', ..] => "3gp", _ => "mp4" },
        // From before QuickTime said so.
        [_, _, _, _, b'm', b'o', b'o', b'v', ..] | [_, _, _, _, b'm', b'd', b'a', b't', ..] | [_, _, _, _, b'w', b'i', b'd', b'e', ..] => "mov",
        [0x1a, 0x45, 0xdf, 0xa3, ..] => if has(b"webm") { "webm" } else { "mkv" },
        [b'R', b'I', b'F', b'F', ..] if at(8, b"AVI ") => "avi",
        [b'R', b'I', b'F', b'F', ..] if at(8, b"WAVE") => "wav",
        [b'O', b'g', b'g', b'S', ..] => if has(b"\x80theora") || has(b"\x01video") { "ogv" } else { "ogg" },
        [b'f', b'L', b'a', b'C', ..] => "flac",
        [b'I', b'D', b'3', ..] => "mp3",
        // A frame of sound: which kind, and a rate that exists.
        [0xff, 0xf1 | 0xf9, ..] => "aac",
        [0xff, 0xe2 | 0xe3 | 0xf2 | 0xf3 | 0xfa | 0xfb, r, ..] if r >> 4 != 15 && r >> 4 != 0 && r >> 2 & 3 != 3 => "mp3",
        [b'F', b'O', b'R', b'M', ..] if at(8, b"AIF") => "aiff",
        [b'F', b'L', b'V', 1, ..] => "flv",
        [0x30, 0x26, 0xb2, 0x75, 0x8e, 0x66, 0xcf, 0x11, ..] => "wmv",
        [0, 0, 1, 0xba | 0xb3, ..] => "mpg",
        [0x47, ..] if at(188, b"G") && at(376, b"G") => "mts",
        _ => return None,
    })
}

/// Which pictures ImageMagick may read, by where it says so inside. Left to find out itself, it would run whatever is in there,
/// so that PostScript named .png starts Ghostscript. Nothing that ends up there is listed.
static KINDS: [(usize, &[u8], &str); 80] = [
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

/// What ImageMagick calls a picture that begins like this.
pub(crate) fn picture(b: &[u8]) -> Option<&'static str> { KINDS.iter().find(|(at, m, _)| b.get(*at..).is_some_and(|b| b.starts_with(m))).map(|k| k.2) }

/// The file whose name says what `p` is: the one at the end of a link that says nothing itself.
pub fn named(p: &Path) -> PathBuf {
    let silent = p.file_name().is_some_and(|n| of_name(&n.to_string_lossy()) == UNKNOWN) && p.is_symlink();
    silent.then(|| crate::list::follow(p).ok()?.1).flatten().unwrap_or_else(|| p.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn films_sounds_and_pictures_are_known_by_their_start() {
        let long = |b: &[u8]| { let mut v = b.to_vec(); v.resize(512, 0); v };
        let packets = { let mut v = vec![0xffu8; 512]; for i in [0, 188, 376] { v[i] = 0x47; } v };
        for (b, like) in [
            (&b"\0\0\0\x20ftypisom\0\0\x02\0"[..], "mp4"), (b"\0\0\0\x14ftypqt  \0", "mov"), (b"\0\0\0\x20ftypM4A \0", "m4a"), (b"\0\0\x10\0moov\0", "mov"),
            (b"\x1a\x45\xdf\xa3\x9f\x42\x86\x81\x01\x42\x82\x84webm", "webm"), (b"\x1a\x45\xdf\xa3\xa3\x42\x82\x88matroska", "mkv"), (b"RIFF\x01\0\0\0AVI LIST", "avi"), (b"FLV\x01\x05\0", "flv"), (b"\0\0\x01\xba\x44", "mpg"),
            (b"ID3\x04\0\0", "mp3"), (b"\xff\xfb\x90\x64\0", "mp3"), (b"fLaC\0\0\0\x22", "flac"), (b"RIFF\x01\0\0\0WAVEfmt ", "wav"),
            (b"OggS\0\x02\0\0\0\0\0\0\0\0\x01\x02\x03\x04\0\0\0\0\x05\x06\x07\x08\x01\x1e\x01vorbis", "ogg"), (b"OggS\0\x02\0\0\0\0\0\0\0\0\x01\x02\x03\x04\0\0\0\0\x05\x06\x07\x08\x01\x2a\x80theora", "ogv"),
            (b"\x89PNG\r\n\x1a\n\0", "png"), (b"\xff\xd8\xff\xe0\0", "jpeg"), (b"RIFF\x01\0\0\0WEBPVP8 ", "webp"), (b"GIF89a\x01\0", "gif"), (b"\0\0\0\x1cftypavif\0", "avif"), (b"\0\0\0\x18ftypheic\0", "heic"), (b"\xff\x0a\xfa\x1f", "jxl"), (b"\0\0\0\x0cJXL \r\n\x87\n", "jxl"), (b"BM\x36\x10\0\0\0\0\0\0\x36", "bmp"), (b"II*\0\x08\0", "tiff"),
        ] { assert_eq!((like, of_start(&long(b), true)), (like, of_name(&format!("a.{like}")))); assert_ne!(of_start(&long(b), true), UNKNOWN, "{like}"); }
        assert_eq!(of_start(&packets, true), of_name("a.mts"));
        assert_eq!([&b"\x7fELF\x02\x01"[..], b"%PDF-1.4\n", b"PK\x03\x04\x14\0", b"#!/bin/sh\n"].map(|b| of_start(b, false)), ["application/x-executable", "application/pdf", "application/zip", of_name("a.sh")]);
        // Words that a table of signatures would take for something, and bytes that are nothing.
        for t in ["#define X 1\n", "BMW\n", "P1 is first\n", "GIF89a is a format\n", "ID3 tags\n", "OggS\n", "SIMPLE\n", "文字"] { assert_eq!(of_start(t.as_bytes(), false), "text/plain", "{t}"); }
        for b in [&b"BMW\0abcdefgh"[..], b"P1\0\x01", b"\xff\xfb\xff\0", b"RIFF\0\0\0\0ABCD", b"\x47\0\0", b"\0", b"\xff"] { assert_eq!(of_start(b, false), UNKNOWN, "{b:?}"); }
    }
}

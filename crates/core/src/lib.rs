//! Everything only bowu needs that isn't drawing: listing, file operations, archives and documents, drives, places, menu actions.

#[macro_use]
extern crate qingqi_core;

pub mod actions;
pub mod archive;
pub mod custom;
mod disk;
pub mod drives;
pub mod front;
pub mod icons;
pub mod list;
pub mod mime;
mod numbers;
pub mod office;
pub mod opening;
pub mod ops;
pub mod orders;
pub mod peek;
pub mod places;
pub mod remote;
pub mod thumbs;
pub mod trash;

use qingqi_core::lang::Tr;
use qingqi_core::{apps, cache_dir, config_dir, data_dir, data_dirs, escape, find_program, free_space, from_uri, home, human_size, is_executable, local, process, to_uri, xml};

qingqi_core::tests_in_chinese!();

/// What a failure to write begins with.
pub(crate) const UNWRITTEN: Tr = Tr("Couldn't write: ", "写入失败：");
pub(crate) fn unwritten(e: impl std::fmt::Display) -> String { format!("{UNWRITTEN}{e}") }

/// Text in another encoding, by the C library. None if it isn't valid in it. With `cut`, the last character may be incomplete.
pub(crate) fn convert(b: &[u8], from: &std::ffi::CStr, cut: bool) -> Option<String> {
    let mut out = vec![0u8; b.len() * 4 + 16];
    // SAFETY: both buffers outlive the call, which is told how long they are.
    unsafe {
        let c = libc::iconv_open(c"UTF-8".as_ptr(), from.as_ptr());
        if c as isize == -1 { return None; }
        let (mut i, mut n, mut o, mut left) = (b.as_ptr() as *mut libc::c_char, b.len(), out.as_mut_ptr().cast::<libc::c_char>(), out.len());
        let r = libc::iconv(c, &mut i, &mut n, &mut o, &mut left);
        let short = r == usize::MAX && std::io::Error::last_os_error().raw_os_error() == Some(libc::EINVAL);
        libc::iconv_close(c);
        if !(cut && short && n < 4) && (r == usize::MAX || n > 0) { return None; }
        let used = out.len() - left;
        out.truncate(used);
    }
    String::from_utf8(out).ok()
}

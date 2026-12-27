//! `file:///home/me/a%20b.c` and `/home/me/a b.c`.

use std::ffi::OsString;
use std::fmt::Write as _;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use gen_lsp_types::Uri;

pub fn from_path(path: &Path) -> Uri {
    let mut uri = String::from("file://");
    for &byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
            uri.push(byte.into());
        } else {
            let _ = write!(uri, "%{byte:02X}");
        }
    }
    Uri(uri)
}

/// `None` when it isn't a file of this computer.
pub fn to_path(uri: &Uri) -> Option<PathBuf> {
    let rest = uri.0.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest).as_bytes();
    if !rest.starts_with(b"/") {
        return None;
    }
    let mut path = Vec::with_capacity(rest.len());
    let mut at = 0;
    while let Some(&byte) = rest.get(at) {
        let code = rest.get(at + 1..at + 3).filter(|_| byte == b'%');
        let code = code.and_then(|code| std::str::from_utf8(code).ok());
        match code.and_then(|code| u8::from_str_radix(code, 16).ok()) {
            Some(byte) => {
                path.push(byte);
                at += 3;
            }
            None => {
                path.push(byte);
                at += 1;
            }
        }
    }
    Some(OsString::from_vec(path).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_and_back() {
        for (path, uri) in [
            ("/home/me/a.c", "file:///home/me/a.c"),
            ("/a b/50%/c++.h", "file:///a%20b/50%25/c%2B%2B.h"),
            ("/é.c", "file:///%C3%A9.c"),
        ] {
            assert_eq!(from_path(Path::new(path)).0, uri);
            assert_eq!(to_path(&uri.into()), Some(path.into()));
        }
        // Each editor writes some of them as they are.
        assert_eq!(to_path(&"file:///c++/é.h".into()), Some("/c++/é.h".into()));
        assert_eq!(to_path(&"file:///50%".into()), Some("/50%".into()));
        assert_eq!(to_path(&"file://localhost/a.c".into()), Some("/a.c".into()));
        assert_eq!(to_path(&"untitled:a.c".into()), None);
        assert_eq!(to_path(&"file://other/a.c".into()), None);
    }
}

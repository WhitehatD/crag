//! The one spelling of a path crag stores and compares: forward slashes.
//!
//! A separator is a spelling of the host, not a fact about the file. Every
//! path that lands in the ledger, a receipt, a fingerprint or a comparison is
//! written with `/`, so the same file reads the same on Windows and Linux.

use std::ffi::OsStr;
use std::path::Path;

/// `p` with every backslash turned into a forward slash, as text. Anything
/// that is not valid Unicode is replaced, as `Path::to_string_lossy` does.
pub fn slash(p: impl AsRef<OsStr>) -> String {
    Path::new(p.as_ref()).to_string_lossy().replace('\\', "/")
}

/// `path` without a slash before its drive: Cursor names a folder on Windows
/// `/c:/work`, the way an address does.
pub fn without_slash(path: &str) -> &str {
    match path.as_bytes() {
        [b'/', drive, b':', rest @ ..]
            if drive.is_ascii_alphabetic() && matches!(rest, [] | [b'/' | b'\\', ..]) =>
        {
            &path[1..]
        }
        _ => path,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slash_before_a_drive_is_no_part_of_the_path() {
        for (given, path) in [
            ("/c:/work", "c:/work"),
            (r"/D:\work", r"D:\work"),
            ("/c:", "c:"),
            ("/c:x", "/c:x"),
            ("/c/work", "/c/work"),
            ("c:/work", "c:/work"),
            ("/", "/"),
        ] {
            assert_eq!(without_slash(given), path);
        }
    }

    #[test]
    fn every_backslash_becomes_a_slash_and_nothing_else_changes() {
        assert_eq!(slash(r"D:\a\b c\d.md"), "D:/a/b c/d.md");
        assert_eq!(slash("src/main.rs"), "src/main.rs");
        assert_eq!(slash(Path::new(r"x\y")), "x/y");
        assert_eq!(
            slash(std::path::PathBuf::from(r"\\server\share")),
            "//server/share"
        );
        assert_eq!(slash(""), "");
    }
}

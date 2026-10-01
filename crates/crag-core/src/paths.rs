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

#[cfg(test)]
mod tests {
    use super::*;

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

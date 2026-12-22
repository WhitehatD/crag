//! The names of a log's files: C2SP tlog-tiles, "Merkle Tree" and "Log
//! entries". <https://c2sp.org/tlog-tiles@v1.0.0>
//!
//! The hashes of the tree are cut into tiles 256 wide. Level 0 is the leaf
//! hashes; each hash at level `l + 1` is the root of one full tile at level
//! `l`. The leaves themselves are in entry bundles, one for each level 0 tile.

use crate::checkpoint::decimal;
use crate::merkle::Hash;
use std::fmt;

/// How many hashes a full tile holds: a subtree of height 8.
pub(super) const WIDTH: u64 = 256;

/// One tile, or one entry bundle, of a given width.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Tile {
    /// `None` for an entry bundle.
    level: Option<u32>,
    index: u64,
    /// 1 to 256. Below 256 the tile is partial.
    width: u64,
}

/// How many hashes level `level` has in a tree of `size` leaves:
/// `floor(size / 256**level)`.
pub(super) fn hashes_at(level: u32, size: u64) -> u64 {
    size.checked_shr(8 * level).unwrap_or(0)
}

impl Tile {
    /// The tile that holds hash number `hash` of a level, or the bundle that
    /// holds that leaf, in a tree of `size` leaves. `None` when the tree has
    /// no such hash.
    pub(super) fn holding(level: Option<u32>, hash: u64, size: u64) -> Option<Tile> {
        let up_to_it = Tile {
            level,
            index: hash / WIDTH,
            width: hash % WIDTH + 1,
        };
        up_to_it.in_tree(size)
    }

    /// The same tile as wide as a tree of `size` leaves makes it. `None` when
    /// that is narrower than this one.
    pub(super) fn in_tree(self, size: u64) -> Option<Tile> {
        let hashes = hashes_at(self.level.unwrap_or(0), size);
        let width = hashes
            .checked_sub(self.index.checked_mul(WIDTH)?)?
            .min(WIDTH);
        (width >= self.width).then_some(Tile { width, ..self })
    }

    pub(super) fn is_partial(&self) -> bool {
        self.width < WIDTH
    }

    /// This tile's bytes, from those of the same tile at this width or wider.
    /// `None` if they are not a tile that wide.
    ///
    /// A tile only ever grows at its end, so the narrower one is a prefix.
    pub(super) fn cut(&self, mut wider: Vec<u8>) -> Option<Vec<u8>> {
        let end = match self.level {
            Some(_) => self.width as usize * size_of::<Hash>(),
            None => {
                let mut rest = &wider[..];
                for _ in 0..self.width {
                    rest = split_entry(rest)?.1;
                }
                wider.len() - rest.len()
            }
        };
        (end <= wider.len()).then(|| {
            wider.truncate(end);
            wider
        })
    }

    /// Reads a path as [`Tile`]'s `Display` writes it, and in no other
    /// spelling.
    pub(super) fn parse(path: &str) -> Option<Tile> {
        let (level, rest) = path.strip_prefix("tile/")?.split_once('/')?;
        let level = match level {
            "entries" => None,
            // "A decimal ASCII integer between 0 and 63."
            level => Some(decimal(level).filter(|l| *l <= 63)? as u32),
        };
        let (index, width) = match rest.split_once(".p/") {
            Some((index, width)) => (index, decimal(width).filter(|w| *w < WIDTH && *w > 0)?),
            None => (rest, WIDTH),
        };
        let mut number: u64 = 0;
        for element in index.split('/') {
            let digits = element.strip_prefix('x').unwrap_or(element);
            if digits.len() != 3 || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            number = number
                .checked_mul(1000)?
                .checked_add(digits.parse().ok()?)?;
        }
        let tile = Tile {
            level,
            index: number,
            width,
        };
        // An `x` too many or too few, or a leading `x000`.
        (tile.to_string() == path).then_some(tile)
    }
}

/// `tile/<L>/<N>[.p/<W>]`, or `tile/entries/<N>[.p/<W>]`: index 1234067 is
/// `x001/x234/067`.
impl fmt::Display for Tile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.level {
            Some(level) => write!(f, "tile/{level}")?,
            None => write!(f, "tile/entries")?,
        }
        let digits = self.index.to_string();
        let digits = format!(
            "{digits:0>width$}",
            width = digits.len().next_multiple_of(3)
        );
        let last = digits.len() - 3;
        for at in (0..last).step_by(3) {
            write!(f, "/x{}", &digits[at..at + 3])?;
        }
        write!(f, "/{}", &digits[last..])?;
        if self.width < WIDTH {
            write!(f, ".p/{}", self.width)?;
        }
        Ok(())
    }
}

/// The first entry of a bundle and what follows it. An entry is its length in
/// two big-endian bytes, then its bytes ("Log entries").
pub(super) fn split_entry(bundle: &[u8]) -> Option<(&[u8], &[u8])> {
    let (length, rest) = bundle.split_first_chunk::<2>()?;
    rest.split_at_checked(u16::from_be_bytes(*length).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tile(level: Option<u32>, index: u64, width: u64) -> Tile {
        Tile {
            level,
            index,
            width,
        }
    }

    /// The paths of Go's `sumdb/tlog` TestTilePath, less the tile height that
    /// Go puts first and tlog-tiles leaves out, and with "entries" for "data".
    #[test]
    fn a_path_names_one_tile() {
        for (path, expected) in [
            ("tile/0/001", tile(Some(0), 1, 256)),
            ("tile/0/001.p/5", tile(Some(0), 1, 5)),
            ("tile/5/x123/x456/078", tile(Some(5), 123_456_078, 256)),
            ("tile/5/x123/x456/078.p/2", tile(Some(5), 123_456_078, 2)),
            ("tile/0/x003/x057/500", tile(Some(0), 3_057_500, 256)),
            ("tile/entries/x003/x057/500", tile(None, 3_057_500, 256)),
            // The example in the spec.
            ("tile/63/x001/x234/067", tile(Some(63), 1_234_067, 256)),
            ("tile/entries/000.p/255", tile(None, 0, 255)),
            (
                "tile/0/x018/x446/x744/x073/x709/x551/615",
                tile(Some(0), u64::MAX, 256),
            ),
        ] {
            assert_eq!(expected.to_string(), path);
            assert_eq!(Tile::parse(path), Some(expected));
        }
    }

    #[test]
    fn a_path_has_one_spelling() {
        for path in [
            "tile/5/123/456/078",
            "tile/-1/123/456/078",
            "tile/0/x000/001",
            "tile/0/x001",
            "tile/0/1",
            "tile/0/0001",
            "tile/0/+01",
            "tile/00/001",
            "tile/64/001",
            "tile/data/001",
            "tile/0/001.p/0",
            "tile/0/001.p/05",
            "tile/0/001.p/256",
            "tile/0/001.p/",
            "tile/0/001.p/1.p/1",
            "tile/0/001/",
            "tile/0/../checkpoint",
            "tile/0/",
            "tile/0",
            "/tile/0/001",
            "tile/0/x018/x446/x744/x073/x709/x551/616",
            "",
        ] {
            assert_eq!(Tile::parse(path), None, "{path}");
        }
    }

    /// The two examples in the spec, "Partial Tiles".
    #[test]
    fn a_tree_has_the_tiles_the_spec_counts() {
        let widths = |level, size| {
            let last = hashes_at(level, size).checked_sub(1)?;
            let tile = Tile::holding(Some(level), last, size)?;
            Some((tile.index, tile.width))
        };
        assert_eq!(widths(0, 70_000), Some((273, 112)));
        assert_eq!(widths(1, 70_000), Some((1, 17)));
        assert_eq!(widths(2, 70_000), Some((0, 1)));
        assert_eq!(widths(3, 70_000), None);
        assert_eq!(widths(0, 256), Some((0, 256)));
        assert_eq!(widths(1, 256), Some((0, 1)));
        assert_eq!(widths(7, u64::MAX), Some((0, 255)));
        assert_eq!(widths(8, u64::MAX), None);
        assert_eq!(Tile::holding(Some(0), 5, 5), None);
        assert_eq!(tile(Some(0), u64::MAX, 256).in_tree(u64::MAX), None);
    }

    #[test]
    fn a_narrower_tile_is_a_prefix() {
        let hashes = vec![7; 3 * 32];
        assert_eq!(tile(Some(0), 0, 2).cut(hashes.clone()), Some(vec![7; 64]));
        assert_eq!(tile(Some(0), 0, 4).cut(hashes), None);
        let bundle = b"\0\x01a\0\0\0\x02bc".to_vec();
        for (width, expected) in [
            (1, Some(&b"\0\x01a"[..])),
            (2, Some(b"\0\x01a\0\0")),
            (3, Some(b"\0\x01a\0\0\0\x02bc")),
            (4, None),
        ] {
            let cut = tile(None, 0, width).cut(bundle.clone());
            assert_eq!(cut.as_deref(), expected);
        }
        assert_eq!(tile(None, 0, 1).cut(b"\0\x02a".to_vec()), None);
    }
}

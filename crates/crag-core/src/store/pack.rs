//! Bytes made small, and back. Whatever is kept packed in the ledger is packed
//! here, so that one reader reads all of it.

use anyhow::{Context, Result};

/// How hard to try: packing runs beside other work, reading must be quick.
const LEVEL: i32 = 9;

pub fn pack(bytes: &[u8]) -> Result<Vec<u8>> {
    Ok(zstd::bulk::compress(bytes, LEVEL)?)
}

pub fn unpack(packed: &[u8]) -> Result<Vec<u8>> {
    let size = zstd::zstd_safe::get_frame_content_size(packed)
        .ok()
        .flatten()
        .context("a packed block that does not say its size")?;
    Ok(zstd::bulk::decompress(packed, usize::try_from(size)?)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_packed_comes_back_and_is_smaller() {
        let text = "the kettle listens on port 5433\n".repeat(400);
        let packed = pack(text.as_bytes()).unwrap();
        assert!(packed.len() * 10 < text.len(), "{}", packed.len());
        assert_eq!(unpack(&packed).unwrap(), text.as_bytes());
        assert_eq!(unpack(&pack(b"").unwrap()).unwrap(), b"");
        assert!(unpack(b"not packed").is_err());
    }
}

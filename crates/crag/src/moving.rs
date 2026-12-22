//! What an older crag left on this machine beside its ledger: a service, and a
//! model. The ledger itself is moved by [`crag_core::moving`].

use anyhow::Result;
use std::path::Path;

/// Stop the service an older `crag init` registered and remove it, the
/// registration first: launchd restarts whatever exits. Whether there was one.
/// `crag daemon`, which that registration starts, becomes a call of this. A
/// daemon somebody started another way is left alone.
#[allow(dead_code, reason = "step 6 calls it from `crag daemon` and from tidy")]
pub(crate) fn end_service(home: &Path) -> Result<bool> {
    Ok(crate::service::uninstall(home))
}

/// Whether a daemon of an older crag still has the ledger at `db` open. Until it
/// is gone the ledger is not packed, and `crag status` says so.
#[allow(dead_code, reason = "step 6 calls it from tidy and from status")]
pub(crate) fn daemon_left(_db: &Path) -> Result<bool> {
    Err(crag_core::not_built(6, "looking for an older daemon"))
}

/// Delete the model an older crag downloaded into its own home. A folder named
/// by `CRAG_MODELS` is left alone: others may use it. Whether there was one.
#[allow(
    dead_code,
    reason = "step 6 calls it once the encoder has read everything"
)]
pub(crate) fn remove_model(_crag_home: &Path) -> Result<bool> {
    Err(crag_core::not_built(6, "removing the old model"))
}

/// `crag unpack <new file> [--db <path>]`: a copy of the ledger that an older
/// crag can read.
pub(crate) fn unpack(db: &Path, to: Option<&str>) -> Result<()> {
    let Some(to) = to.filter(|t| !t.starts_with("--")) else {
        anyhow::bail!("crag unpack <new file> [--db <path>]");
    };
    let to = Path::new(to);
    anyhow::ensure!(!to.exists(), "{} is there already", to.display());
    crag_core::moving::unpack(db, to)
}

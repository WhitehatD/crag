//! The program `crag`. All it does is in `crag-app`.
//!
//! It is a crate of its own for one reason: how hard the whole program is
//! optimised at the end is taken from the crate that has `main`. The others ask for
//! small code and get it, function by function; the encoder's sums need what only the
//! highest level does, and take twice as long without.

fn main() -> anyhow::Result<()> {
    crag_app::main()
}

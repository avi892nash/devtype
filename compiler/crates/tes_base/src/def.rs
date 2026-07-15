//! [`DefId`] — a stable, compact identity for a declared name.
//!
//! A `DefId` is an index into the resolver's flat table of definitions (M3).
//! It is the seam the M4 type checker builds on: a resolved reference points at
//! a `DefId`, and the checker attaches a type/kind to each `DefId`.
//!
//! It lives in `tes_base` (rather than the resolver) so that the type
//! representation in `tes_types` — [`crate`]'s downstream `Ty` — can key its
//! nominal heads on a `DefId` without depending on the checker crate. The
//! resolver re-exports it (`tes_check::DefId`) for source compatibility.

/// A stable identity for a declared name (the M4 checker seam).
///
/// The low ids `0..N` are the resolver's real definitions; the checker may
/// allocate additional *synthetic* ids above that range for compiler builtin
/// types that no source module declares (see `tes_check`'s builtin table).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DefId(pub u32);

impl DefId {
    /// The raw index.
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

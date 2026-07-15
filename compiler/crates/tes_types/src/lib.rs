//! `tes_types` — tes's interface (`.tei`) data model and, in later
//! milestones, its type representation and kind system.
//!
//! ## M3 — `.tei` interface files
//!
//! [`tei`] holds the interface-file machinery: the [`Interface`] data model,
//! the syntactic [`derive_interface`] projection (public surface, bodies
//! erased), the reader [`parse_interface`] (which reuses the shared parser via
//! `tes_syntax::parse_interface` — no second grammar), and the blake3
//! [`interface_hash`]. This is usable **without** the checker: M3 derives
//! interfaces directly from the parsed AST.
//!
//! ## Future role
//!
//! Interned types, kinds, and the higher-kinded machinery behind the `E-KIND-*`
//! diagnostics. Depends on [`tes_base`] for spans/symbols/diagnostics and on
//! `tes_syntax` for the AST it projects.

#![forbid(unsafe_code)]

pub mod tei;
pub mod ty;

pub use tei::{
    annotate_reexport, derive_block_interface, derive_block_interface_parts, derive_interface,
    derive_interface_parts, interface_hash, parse_interface, Interface, InterfaceParseError,
    REEXPORT_SIG_MARKER,
};
pub use ty::{
    unify, CtorParamId, Kind, Subst, Ty, TyPrinter, TyVarId, TypeError, TypeErrorKind, Unifier,
};

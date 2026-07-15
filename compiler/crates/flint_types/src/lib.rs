//! `flint_types` — Flint's interface (`.fli`) data model and, in later
//! milestones, its type representation and kind system.
//!
//! ## M3 — `.fli` interface files
//!
//! [`fli`] holds the interface-file machinery: the [`Interface`] data model,
//! the syntactic [`derive_interface`] projection (public surface, bodies
//! erased), the reader [`parse_interface`] (which reuses the shared parser via
//! `flint_syntax::parse_interface` — no second grammar), and the blake3
//! [`interface_hash`]. This is usable **without** the checker: M3 derives
//! interfaces directly from the parsed AST.
//!
//! ## Future role
//!
//! Interned types, kinds, and the higher-kinded machinery behind the `E-KIND-*`
//! diagnostics. Depends on [`flint_base`] for spans/symbols/diagnostics and on
//! `flint_syntax` for the AST it projects.

#![forbid(unsafe_code)]

pub mod fli;
pub mod ty;

pub use fli::{
    annotate_reexport, derive_block_interface, derive_block_interface_parts, derive_interface,
    derive_interface_parts, interface_hash, parse_interface, Interface, InterfaceParseError,
    REEXPORT_SIG_MARKER,
};
pub use ty::{
    unify, CtorParamId, Kind, Subst, Ty, TyPrinter, TyVarId, TypeError, TypeErrorKind, Unifier,
};

//! `devtype_types` — DevType's interface (`.dti`) data model and, in later
//! milestones, its type representation and kind system.
//!
//! ## M3 — `.dti` interface files
//!
//! [`dti`] holds the interface-file machinery: the [`Interface`] data model,
//! the syntactic [`derive_interface`] projection (public surface, bodies
//! erased), the reader [`parse_interface`] (which reuses the shared parser via
//! `devtype_syntax::parse_interface` — no second grammar), and the blake3
//! [`interface_hash`]. This is usable **without** the checker: M3 derives
//! interfaces directly from the parsed AST.
//!
//! ## Future role
//!
//! Interned types, kinds, and the higher-kinded machinery behind the `E-KIND-*`
//! diagnostics. Depends on [`devtype_base`] for spans/symbols/diagnostics and on
//! `devtype_syntax` for the AST it projects.

#![forbid(unsafe_code)]

pub mod dti;
pub mod ty;

pub use dti::{
    annotate_reexport, derive_block_interface, derive_block_interface_parts, derive_interface,
    derive_interface_parts, interface_hash, parse_interface, Interface, InterfaceParseError,
    REEXPORT_SIG_MARKER,
};
pub use ty::{
    unify, CtorParamId, Kind, Subst, Ty, TyPrinter, TyVarId, TypeError, TypeErrorKind, Unifier,
};

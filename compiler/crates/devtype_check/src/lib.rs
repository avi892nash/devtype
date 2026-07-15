//! `devtype_check` — the DevType resolver (M3) and, later, the type checker.
//!
//! ## M3 — module graph, name resolution, sealing, `.dti` derivation
//!
//! - [`config`] — `devtype.json` loading (aliases, sealed, entries; unknown keys
//!   warn). Config lives here because the resolver is its primary consumer.
//! - [`graph`] — module discovery (scan alias roots, index by declared header
//!   path, register `module` blocks; `E-MOD-DUP`) and the module graph.
//! - [`resolve`] — [`DefId`]-based two-pass name resolution, sealing
//!   (`E-SEALED-IMPORT`), private-leak (`E-PRIVATE-LEAK`), value-init cycles
//!   (`E-INIT-CYCLE`), and import cycles (reported in the `E-PARSE` family, as
//!   the spec assigns no dedicated code to *import*-level cycles — `E-INIT-CYCLE`
//!   is reserved for *value* cycles, §j).
//! - [`prelude`] — the built-in type name set (M3 stand-in; M4 replaces it).
//! - [`api`] — the [`api::analyze`] convenience entry point tying it together.
//!
//! ## Future role
//!
//! Type inference, effect/purity checking, coherence, and derivation build on
//! the [`resolve::DefId`] seam. Depends on [`devtype_base`], `devtype_syntax`, and
//! `devtype_types`.

#![forbid(unsafe_code)]

pub mod api;
mod body;
pub mod check;
pub mod config;
pub mod foreign;
pub mod graph;
pub mod hir;
pub mod prelude;
pub mod resolve;

pub use api::{analyze, Analysis};
pub use check::{
    check_types, check_types_with_skip, FnSig, GenericInfo, InstanceRow, InstanceTable, SigTable,
    Signature, TraitSig, TypeInfo,
};
pub use config::{Config, ConfigError, ConfigWarning};
pub use foreign::{verify_foreign, verify_foreign_sourced, CompanionSource};
pub use graph::{Module, ModuleGraph, ModuleId};
pub use hir::{
    AwaitInfo, DeferKind, DeferredSite, DictReq, DoKind, HirTables, LitVal, QMarkTarget,
    Resolution, TypedDecl, TypedMethod, TypedProject,
};
pub use resolve::{DefId, DefInfo, DefKind, Res, Resolved};

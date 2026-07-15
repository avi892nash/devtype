//! `devtype_codegen` — JavaScript emission from the checked tree (M7).
//!
//! Lowers checked DevType modules to readable, dependency-free ES modules per
//! `docs/reference/js-output.md`. Slice A covered the effect-free core; slice B adds
//! the EFFECT lowerings — `do` blocks (the four flat forms + the user-monad
//! dictionary chain), `?` propagation, the `throws`/`try` fences, the `async`
//! calling convention, foreign normalization glue, and trait-dictionary
//! threading for bound-polymorphic calls.
//!
//! ## Entry points
//!
//! - [`emit_module`] — one module to a JS string.
//! - [`emit_project`] — every discovered module, keyed by module path.
//!
//! Both take the M3 [`Analysis`] and the M4–M6 [`TypeInfo`] (whose
//! `reassociated` ASTs share `ExprId`s with the typed HIR tables) plus the
//! shared [`Interner`].

#![forbid(unsafe_code)]

mod emit;
mod names;
pub mod refs;

use std::collections::BTreeMap;

use devtype_base::Interner;
use devtype_check::{Analysis, ModuleId, TypeInfo};

pub use emit::Emitter;
pub use refs::{DeclRef, ImportEdge, ModuleRefs, ProjectRefs, ReexportEdge};

/// Produce the whole-project reference sidecar (M9) — the structured artifact
/// the bundler consumes so it never reparses emitted JS. See [`refs`].
pub fn emit_refs(a: &Analysis, ti: &TypeInfo, itn: &Interner) -> ProjectRefs {
    Emitter::new(a, ti, itn).emit_refs()
}

/// Emit one checked module to a JavaScript ES-module string.
pub fn emit_module(a: &Analysis, ti: &TypeInfo, itn: &Interner, module: ModuleId) -> String {
    Emitter::new(a, ti, itn).emit_module(module)
}

/// Emit every discovered module, keyed by its dotted module path.
pub fn emit_project(a: &Analysis, ti: &TypeInfo, itn: &Interner) -> BTreeMap<String, String> {
    Emitter::new(a, ti, itn).emit_project()
}

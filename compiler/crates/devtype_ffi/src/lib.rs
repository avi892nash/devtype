//! `devtype_ffi` — foreign-function companion verification.
//!
//! Parses `.ffi.js` companion files with a hand-written, **shape-only** scanner
//! (never full JavaScript, never evaluation, never type inference), matches
//! their ESM exports against a module's declared `foreign` value members, and
//! lints companion top levels so the tree-shaking theorem
//! (`docs/reference/bundling.md`, tree-shaking) still holds. Owns the `E-FFI-*` / `W-FFI-*` diagnostic
//! family defined in `docs/guide/16-ffi.md`.
//!
//! Two layers:
//! - [`scan`] — tokenize + walk one file's top-level statement shape, producing
//!   an [`FfiScan`] (exports with kind/arity/async, classified imports, lint
//!   diagnostics, and a content [`FfiScan::digest`] fingerprint for the M10
//!   incremental cache key).
//! - [`verify_companion`] — the set comparison of declared foreign members
//!   against a companion scan (`E-FFI-MISSING` / `W-FFI-EXTRA` / `W-FFI-ARITY`
//!   and the presence codes), plus the transitive relative-helper closure lint.

#![forbid(unsafe_code)]

mod lexer;
mod scan;
mod verify;

use devtype_base::Span;

pub use scan::scan;
pub use verify::{
    verify_companion, CompanionInputs, DeclaredMember, ExtraExports, ForeignKind, HelperFile,
    VerifyConfig,
};

/// The syntactic classification of a companion export.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportKind {
    /// `export function f` / `export const f = <arrow|function expr>`.
    Fn,
    /// `export const f = <non-function initializer>`.
    Const,
    /// `export class C`.
    Class,
    /// A re-exported local binding (`export { x }`) or a re-export from another
    /// module (`export { x } from "..."`) whose kind is not locally known.
    Reexport,
}

impl ExportKind {
    /// The stable fingerprint token for this kind.
    pub fn token(self) -> &'static str {
        match self {
            ExportKind::Fn => "fn",
            ExportKind::Const => "const",
            ExportKind::Class => "class",
            ExportKind::Reexport => "reexport",
        }
    }
}

/// The scanned parameter arity of an export.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arity {
    /// A definite parameter count from one of the two blessed syntactic shapes
    /// (`export function f(...)` / `export const f = <arrow|function expr>`),
    /// with `rest`/`default` params flagged (they suppress `W-FFI-ARITY`).
    Known {
        count: u32,
        has_rest_or_default: bool,
    },
    /// Any other initializer shape — the stable fingerprint token `"unknown"`;
    /// suppresses `W-FFI-ARITY`.
    Unknown,
}

/// One companion export.
#[derive(Debug, Clone)]
pub struct Export {
    pub name: String,
    pub kind: ExportKind,
    pub arity: Arity,
    pub is_async: bool,
    /// Span of the exported *name* (for diagnostics).
    pub span: Span,
}

/// The class of a companion `import` / re-export specifier
/// (`docs/guide/16-ffi.md`, companion imports).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportClass {
    /// A relative `./`/`../` specifier (helper `.js`, or a std companion such as
    /// `./prim.ffi.js`). Followed transitively and lint-scanned.
    Relative,
    /// A bare / `node:` / package specifier — governed by `devtype.json`
    /// `externals`, recorded but not scanned.
    Bare,
}

/// One companion `import` (or `export ... from`) declaration.
#[derive(Debug, Clone)]
pub struct Import {
    /// The raw specifier text, unquoted (e.g. `./prim.ffi.js`, `react`).
    pub spec: String,
    pub class: ImportClass,
    /// Whether this arose from an `export { ... } from` re-export.
    pub is_reexport: bool,
    /// Span of the specifier string literal.
    pub span: Span,
}

/// The result of scanning one companion (or helper) file.
#[derive(Debug, Clone)]
pub struct FfiScan {
    pub exports: Vec<Export>,
    pub imports: Vec<Import>,
    /// Diagnostics produced by the single-file scan (companion-form, top-level
    /// purity, TLA, eval, opt-out, and re-export codes). Does **not** include
    /// the export set comparison — that is [`verify_companion`]'s job.
    pub lints: Vec<devtype_base::Diagnostic>,
    /// `true` iff `eval` / `Function`-as-callee-or-ctor / `with` appears
    /// anywhere (bodies included) — disables member-level shaking
    /// (`W-FFI-EVAL`).
    pub has_eval: bool,
    /// Whether the first line carries the
    /// `/* devtype-ffi: allow-unsafe-top-level */` pragma.
    pub has_optout_pragma: bool,
    /// A blake3 fingerprint of the file's lint-relevant *shape* (sorted export
    /// names + kinds + arities + async bits, sorted import specifiers, and the
    /// `eval`/optout flags). Body-only edits that do not change the top-level
    /// shape leave this stable; a shape change (export added/removed, arity
    /// change, `eval` introduced) rolls it. Deterministic: same input bytes →
    /// same digest.
    pub digest: [u8; 32],
}

impl FfiScan {
    /// The digest rendered as a lowercase hex string.
    pub fn digest_hex(&self) -> String {
        use std::fmt::Write;
        let mut s = String::with_capacity(64);
        for b in self.digest {
            let _ = write!(s, "{b:02x}");
        }
        s
    }

    /// The export with the given name, if any.
    pub fn export(&self, name: &str) -> Option<&Export> {
        self.exports.iter().find(|e| e.name == name)
    }
}

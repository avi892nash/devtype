//! The per-module **reference sidecar** (`M9`).
//!
//! The bundler ([`devtype_bundle`]) must build the chunk graph, run the
//! declaration-granularity tree-shaking walk, and materialize depth-aware
//! paths **without ever reparsing the emitted JavaScript**. This module is the
//! structured artifact that makes that possible: for every module it records
//!
//! - which top-level declarations exist, whether each is `export`ed, and which
//!   module-level names each one references (the liveness edges — sound because
//!   a module top level only *binds* names, the tree-shaking theorem, §f);
//! - the module's runtime `import` edges **after type-only erasure** (exactly
//!   the edges the emitter actually prints), keyed by dotted `ModulePath`;
//! - its `export … from` re-export edges (the facade surface);
//! - the prelude/kernel/loader specifiers it pulls (`./std/*.js`,
//!   `./std/prim.ffi.js`, `./runtime.js`) so the bundler can compute the std
//!   deploy closure and the loader dependency.
//!
//! The sidecar is a **separate artifact**: producing it does not change a single
//! byte of the emitted JS (it re-runs the emitter's own resolution-aware
//! lowering into a throwaway buffer and snapshots the reference sets).

use std::collections::{BTreeMap, BTreeSet};

/// The whole-project sidecar: per-module records plus the global set of
/// `import(P)` split-point targets (the async chunk roots).
#[derive(Debug, Clone, Default)]
pub struct ProjectRefs {
    /// Dotted `ModulePath` → its sidecar record.
    pub modules: BTreeMap<String, ModuleRefs>,
    /// Every dotted `ModulePath` named by an `import(P)` site anywhere in the
    /// project (each is an async chunk root, §f).
    pub dyn_targets: BTreeSet<String>,
}

/// One module's reference sidecar.
#[derive(Debug, Clone, Default)]
pub struct ModuleRefs {
    pub path: String,
    /// Whether this module is a nested `module { … }` block.
    pub is_block: bool,
    /// Whether the module declares `foreign` members (so its emit imports a
    /// sibling `./<Base>.ffi.js` companion that must be deployed alongside it).
    pub has_companion: bool,
    /// Top-level declarations, in source order.
    pub decls: Vec<DeclRef>,
    /// Runtime static-import edges, post type-only erasure (exactly the edges
    /// the emitter prints as `import { … } from "<mirror>"`).
    pub value_imports: Vec<ImportEdge>,
    /// `export … from <M>` re-export edges (and local `export { x }` upgrades,
    /// whose `from_module` is `None`).
    pub reexports: Vec<ReexportEdge>,
    /// Prelude/kernel/loader specifiers referenced (`./std/console.js`,
    /// `./std/prim.ffi.js`, `./runtime.js`, …).
    pub std_specs: BTreeSet<String>,
    /// `import(P)` split-point targets whose site lies in this module (attributed
    /// to the file primary, since block sites share the file arena). Drives which
    /// async chunks an entry actually reaches.
    pub dyn_targets: BTreeSet<String>,
}

/// One top-level declaration's liveness record.
#[derive(Debug, Clone)]
pub struct DeclRef {
    /// The JS binding / export name (`mount`, `Circle`, `Area_Shape`).
    pub name: String,
    /// Whether the source marked it `export`.
    pub exported: bool,
    /// Whether it must be kept regardless of references (enum constructors,
    /// trait-instance dictionaries, foreign members): dropping these is not
    /// obviously sound by a name walk, so they are conservatively retained.
    pub always_live: bool,
    /// Module-level names this declaration references (local or imported).
    pub refs: BTreeSet<String>,
}

/// A runtime static-import edge to another module.
#[derive(Debug, Clone)]
pub struct ImportEdge {
    /// The imported module's dotted `ModulePath`.
    pub module: String,
    /// The local names actually used at runtime (empty for a namespace import).
    pub names: Vec<String>,
}

/// An `export … from` (or local `export { x }`) edge.
#[derive(Debug, Clone)]
pub struct ReexportEdge {
    /// The name this module re-exports it as.
    pub exported_name: String,
    /// The source module (dotted path), or `None` for a local `export { x }`.
    pub from_module: Option<String>,
    /// The name in the source module.
    pub source_name: String,
    /// Whether it is a type-only (`export { type X }`) re-export — erased, so
    /// it contributes no runtime edge.
    pub is_type: bool,
}

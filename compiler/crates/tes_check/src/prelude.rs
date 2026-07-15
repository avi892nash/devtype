//! The built-in prelude name set (M3 stand-in).
//!
//! With no type checker and no bundled standard library yet, name resolution
//! needs a fixed set of always-in-scope built-in **type** names (and the primitive
//! constructors) so that example signatures resolve. This is a documented M3
//! placeholder: **M4 replaces it** with real prelude `DefId`s sourced from the
//! actual standard library. Nothing here is normative.
//!
//! Only *type-position* names are enforced (a signature's type heads must
//! resolve). Value-position identifiers are not checked in M3 (they may be
//! locals, params, UFCS methods, or prelude functions — a judgement that needs
//! the checker), so there is no prelude *value* set to gate against.

/// The built-in type constructors and primitive types always in scope.
const PRELUDE_TYPES: &[&str] = &[
    // Primitives.
    "Int",
    "Number",
    "String",
    "Bool",
    "Char",
    "Unit",
    // Core containers / effects.
    "Option",
    "Result",
    "Array",
    "Map",
    "Set",
    "Effect",
    "Promise",
    "Ref",
    // Interop / platform types used across the examples.
    "Dom",
    "Json",
    "JsError",
    "Unknown",
    // Module<P> view + import machinery types.
    "Module",
    "ModuleMeta",
    "ModuleEnv",
    "ImportError",
];

/// Whether `name` is a built-in prelude type.
pub fn is_prelude_type(name: &str) -> bool {
    PRELUDE_TYPES.contains(&name)
}

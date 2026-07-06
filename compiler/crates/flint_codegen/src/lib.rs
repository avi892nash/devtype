//! `flint_codegen` — JavaScript emission from the checked tree.
//!
//! Future role: lowers checked Flint modules to ES modules per
//! `docs/compile-to-js.md`, preserving the purity and coloring contracts.
//! Depends on [`flint_base`] and the check/type crates. Not yet implemented.

#![forbid(unsafe_code)]

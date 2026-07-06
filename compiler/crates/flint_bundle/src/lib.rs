//! `flint_bundle` — chunking, tree-shaking, and manifest emission.
//!
//! Future role: assembles emitted modules and companions into content-hashed
//! chunks per `docs/modules-and-bundling.md`, enforcing split-point agreement
//! (`E-CHUNK-CONFLICT`) and the load-time purity theorem. Depends on
//! [`flint_base`] and `flint_codegen`. Not yet implemented.

#![forbid(unsafe_code)]

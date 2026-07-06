//! `flint_ffi` — foreign-function companion verification.
//!
//! Future role: parses `.ffi.js` companion files, matches their ESM exports
//! against declared `foreign` members, and lints companion top levels for the
//! tree-shaking theorem. Owns the `E-FFI-*` / `W-FFI-*` diagnostic family
//! defined in `docs/foreign-functions.md`. Depends on [`flint_base`]. Not yet
//! implemented.

#![forbid(unsafe_code)]

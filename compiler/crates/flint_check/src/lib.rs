//! `flint_check` — the Flint type checker and coherence/effect analyses.
//!
//! Future role: name resolution, type inference, effect/purity checking
//! (`E-THROWS-CTX`, `E-QMARK-CTX`, ...), coherence (`E-COHERENCE-DUP`),
//! derivation (`E-DERIVE-*`), and initialization-cycle detection
//! (`E-INIT-CYCLE`). Depends on [`flint_base`], `flint_syntax`, and
//! `flint_types`. Not yet implemented.

#![forbid(unsafe_code)]

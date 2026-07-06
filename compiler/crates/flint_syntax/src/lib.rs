//! `flint_syntax` — the Flint lexer and parser.
//!
//! Future role: turns source text (via [`flint_base::SourceMap`]) into tokens
//! and an untyped syntax tree, emitting `E-PARSE` and parser-owned diagnostics
//! (e.g. `E-KIND-NEST`, `E-COHERENCE-HEAD` for non-nominal targets). Not yet
//! implemented — M0 ships only the diagnostic and source-map foundations in
//! [`flint_base`].

#![forbid(unsafe_code)]

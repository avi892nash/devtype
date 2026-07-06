//! `flint_syntax` — the Flint lexer and parser.
//!
//! Turns source text (via [`flint_base::SourceMap`]) into tokens and, in a later
//! milestone, an untyped syntax tree, emitting `E-PARSE` and parser-owned
//! diagnostics (e.g. `E-KIND-NEST`, `E-COHERENCE-HEAD` for non-nominal targets).
//!
//! ## M1 — the lexer
//!
//! [`lex`] is the entry point: it takes a [`flint_base::FileId`], the source
//! text, and an [`flint_base::Interner`], and returns the full token stream plus
//! any diagnostics. See [`token`] for the token model and [`lexer`] for the
//! implementation and its documented lexical decisions (escapes, number forms,
//! maximal munch, interpolation).

#![forbid(unsafe_code)]

pub mod lexer;
pub mod token;

pub use lexer::lex;
pub use token::{Token, TokenFlags, TokenKind};

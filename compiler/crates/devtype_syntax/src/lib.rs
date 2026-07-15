//! `devtype_syntax` — the DevType lexer and parser.
//!
//! Turns source text (via [`devtype_base::SourceMap`]) into tokens and, in a later
//! milestone, an untyped syntax tree, emitting `E-PARSE` and parser-owned
//! diagnostics (e.g. `E-KIND-NEST`, `E-COHERENCE-HEAD` for non-nominal targets).
//!
//! ## M1 — the lexer
//!
//! [`lex`] is the entry point: it takes a [`devtype_base::FileId`], the source
//! text, and an [`devtype_base::Interner`], and returns the full token stream plus
//! any diagnostics. See [`token`] for the token model and [`lexer`] for the
//! implementation and its documented lexical decisions (escapes, number forms,
//! maximal munch, interpolation).

#![forbid(unsafe_code)]

pub mod ast;
pub mod debug;
pub mod fixity;
pub mod lexer;
pub mod parser;
pub mod printer;
pub mod token;

pub use ast::{Ast, DeclId, ExprId, File, PatId, TypeId};
pub use lexer::lex;
pub use parser::{parse_file, parse_interface, ParseResult, Parser};
pub use token::{Token, TokenFlags, TokenKind};

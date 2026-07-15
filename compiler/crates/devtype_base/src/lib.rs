//! `devtype_base` — foundational types shared across the DevType compiler.
//!
//! This crate is the M0 deliverable. It provides:
//!
//! - [`Span`] / [`FileId`] — byte-offset source locations.
//! - [`SourceMap`] — a file registry with line/column lookup and snippets.
//! - [`Interner`] / [`Symbol`] — a sharded, thread-safe string interner.
//! - [`ErrCode`] — the single source of truth for every diagnostic code.
//! - [`Diagnostic`] — a code + message + spans/labels/notes/helps, with a
//!   builder API, and a rustc-style [`render`] function.
//!
//! Every later compiler crate depends on this one.

#![forbid(unsafe_code)]

mod def;
mod diagnostic;
mod err_code;
mod intern;
mod render;
mod source_map;
mod span;

pub use def::DefId;
pub use diagnostic::{Diagnostic, Label};
pub use err_code::{ErrCode, Severity};
pub use intern::{Interner, Symbol};
pub use render::{render, Style};
pub use source_map::{LineCol, SourceMap};
pub use span::{FileId, Span};

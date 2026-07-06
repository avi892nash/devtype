//! The [`Diagnostic`] value and its builder API.

use crate::err_code::{ErrCode, Severity};
use crate::span::Span;

/// A single label attached to a span: an underlined region with a message.
#[derive(Debug, Clone)]
pub struct Label {
    pub span: Span,
    pub message: String,
}

/// A fully-built diagnostic, ready to render.
///
/// The `primary` span is where the caret/`-->` header points. Additional
/// `labels` may point at the same or other spans (including other files, which
/// the renderer shows with a `:::` secondary header). `notes` and `helps`
/// become trailing `= note:` / `= help:` lines.
#[derive(Debug, Clone)]
pub struct Diagnostic {
    pub code: ErrCode,
    pub message: String,
    pub primary: Span,
    pub labels: Vec<Label>,
    pub notes: Vec<String>,
    pub helps: Vec<String>,
}

impl Diagnostic {
    /// Begin building a diagnostic with its code, primary span, and headline
    /// message.
    pub fn new(code: ErrCode, primary: Span, message: impl Into<String>) -> Diagnostic {
        Diagnostic {
            code,
            message: message.into(),
            primary,
            labels: Vec::new(),
            notes: Vec::new(),
            helps: Vec::new(),
        }
    }

    /// The severity of this diagnostic (from its code).
    pub fn severity(&self) -> Severity {
        self.code.severity()
    }

    /// Attach a label to a span. Chainable.
    pub fn label(mut self, span: Span, message: impl Into<String>) -> Diagnostic {
        self.labels.push(Label {
            span,
            message: message.into(),
        });
        self
    }

    /// Add a `= note:` line. Chainable.
    pub fn note(mut self, note: impl Into<String>) -> Diagnostic {
        self.notes.push(note.into());
        self
    }

    /// Add a `= help:` line. Chainable.
    pub fn help(mut self, help: impl Into<String>) -> Diagnostic {
        self.helps.push(help.into());
        self
    }
}

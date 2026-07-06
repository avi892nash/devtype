//! Rustc-style plain-text rendering of [`Diagnostic`]s.
//!
//! The output format mirrors the diagnostic examples in
//! `docs/foreign-functions.md`:
//!
//! ```text
//! error[E-FFI-MISSING]: foreign member `currentPosition` has no implementation in companion file
//!   --> examples/ffi/Geo.flint:12:18
//!    |
//! 12 | foreign function currentPosition(timeoutMs: Int) -> Coords throws JsError
//!    |                  ^^^^^^^^^^^^^^^ declared here
//!    |
//!    = note: expected export `currentPosition` in Geo.ffi.js
//!    = help: add `export function currentPosition(...) { ... }` to the companion
//! ```
//!
//! v1 is intentionally colorless. The [`Style`] hook exists so a later
//! milestone can add ANSI coloring without touching the layout code.

use crate::diagnostic::{Diagnostic, Label};
use crate::source_map::SourceMap;
use crate::span::Span;

/// Rendering style. v1 has a single plain variant; the enum is the hook for
/// future ANSI-colored output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Style {
    /// No escape codes. The only supported style in M0.
    #[default]
    Plain,
}

/// Render a diagnostic against its source map, returning the full text block.
///
/// The output ends with a trailing newline, matching how a terminal writer
/// would flush it and how the conformance snapshots are stored.
pub fn render(diag: &Diagnostic, sources: &SourceMap, _style: Style) -> String {
    let mut out = String::new();

    // --- Header: `error[CODE]: message` ---------------------------------
    out.push_str(diag.severity().as_str());
    out.push('[');
    out.push_str(diag.code.code_str());
    out.push_str("]: ");
    out.push_str(&diag.message);
    out.push('\n');

    // Collect the spans that will be shown as underlined snippet lines: the
    // primary span plus every label that lives in the primary span's file.
    // Labels in *other* files are shown as `:::` secondary references without a
    // snippet (matching the doc's compact secondary-file style).
    let file = diag.primary.file;

    // The gutter width is driven by the largest line number we will print.
    let max_line = snippet_line_numbers(diag, sources, file)
        .into_iter()
        .max()
        .unwrap_or(1);
    let gutter = decimal_width(max_line);
    let pad = " ".repeat(gutter);

    // --- Location header: `  --> path:line:col` -------------------------
    let start = sources.start_of(diag.primary);
    out.push_str(&pad);
    out.push_str("--> ");
    out.push_str(sources.path(file));
    out.push(':');
    out.push_str(&start.line.to_string());
    out.push(':');
    out.push_str(&start.column.to_string());
    out.push('\n');

    // Opening gutter separator line: `   |`
    push_gutter_bar(&mut out, gutter);

    // --- Snippet lines with underlines ----------------------------------
    // The primary span is rendered first, then any same-file labels in source
    // order. Each is one source line with a caret/underline row beneath it.
    let mut rendered_lines: Vec<RenderedLine> = Vec::new();
    rendered_lines.push(RenderedLine {
        span: diag.primary,
        message: primary_label_message(diag),
        is_primary: true,
    });
    for label in &diag.labels {
        // A label on the exact primary span is already rendered as the primary
        // underline (its message was picked up by `primary_label_message`), so
        // skip it here to avoid printing the same source line twice.
        if label.span.file == file && label.span != diag.primary {
            rendered_lines.push(RenderedLine {
                span: label.span,
                message: Some(label.message.clone()),
                is_primary: false,
            });
        }
    }

    for rl in &rendered_lines {
        render_snippet_line(&mut out, rl, sources, gutter);
    }

    // --- Cross-file secondary references (`:::`) ------------------------
    for label in &diag.labels {
        if label.span.file != file {
            render_secondary_ref(&mut out, label, sources, gutter);
        }
    }

    // Closing gutter separator before notes/helps, if any exist.
    if !diag.notes.is_empty() || !diag.helps.is_empty() {
        push_gutter_bar(&mut out, gutter);
    }

    // --- Notes and helps: `   = note:` / `   = help:` -------------------
    for note in &diag.notes {
        push_eq_line(&mut out, gutter, "note", note);
    }
    for help in &diag.helps {
        push_eq_line(&mut out, gutter, "help", help);
    }

    out
}

/// One source line to render with an underline beneath it.
struct RenderedLine {
    span: Span,
    message: Option<String>,
    is_primary: bool,
}

/// The message shown on the primary span's underline. If a label points at the
/// exact primary span, its text is reused so the primary line is not duplicated.
fn primary_label_message(diag: &Diagnostic) -> Option<String> {
    diag.labels
        .iter()
        .find(|l| l.span == diag.primary)
        .map(|l| l.message.clone())
}

/// The set of 1-based line numbers that will appear in the gutter, used to size
/// its width.
fn snippet_line_numbers(
    diag: &Diagnostic,
    sources: &SourceMap,
    file: crate::span::FileId,
) -> Vec<u32> {
    let mut lines = vec![sources.start_of(diag.primary).line];
    for label in &diag.labels {
        if label.span.file == file {
            lines.push(sources.start_of(label.span).line);
        }
    }
    lines
}

/// Render one source line and its caret underline. For multi-line spans only
/// the first line is underlined (to its end), and a truncation note is appended.
fn render_snippet_line(out: &mut String, rl: &RenderedLine, sources: &SourceMap, gutter: usize) {
    let file = rl.span.file;
    let start = sources.start_of(rl.span);
    let line_index = start.line - 1;
    let line_text = sources.line_text(file, line_index);

    // Number gutter + source line: `12 | <source>`
    let num = start.line.to_string();
    out.push_str(&" ".repeat(gutter - num.len()));
    out.push_str(&num);
    out.push_str(" | ");
    out.push_str(line_text);
    out.push('\n');

    // Underline row. Column offset is in `char`s from the line start.
    let caret_col = (start.column - 1) as usize;

    // How many carets: span length in chars, clamped to this line's remainder.
    // Use the *untrimmed* line end (including any trailing `\r`) so a CRLF `\r`
    // is not mistaken for the span running onto the next line.
    let line_end_off = sources.line_end_offset(file, line_index);
    let span_end_on_line = rl.span.end.min(line_end_off);
    let multiline = rl.span.end > line_end_off;

    // Char count between the span start and its (clamped) end on this line.
    let underline_chars = sources
        .text(file)
        .get(rl.span.start as usize..span_end_on_line as usize)
        .map(|s| s.chars().count())
        .unwrap_or(0)
        .max(1); // always show at least one caret

    let caret = if rl.is_primary { '^' } else { '-' };

    let pad = " ".repeat(gutter);
    out.push_str(&pad);
    out.push_str(" | ");
    out.push_str(&" ".repeat(caret_col));
    out.push_str(&caret.to_string().repeat(underline_chars));
    if let Some(msg) = &rl.message {
        out.push(' ');
        out.push_str(msg);
    }
    out.push('\n');

    if multiline {
        // Note the truncation so a multi-line span reads honestly.
        out.push_str(&pad);
        out.push_str(" | ");
        out.push_str(&" ".repeat(caret_col));
        out.push_str("... (span continues onto later lines)");
        out.push('\n');
    }
}

/// Render a label that lives in a different file than the primary span, as a
/// compact `:::`-prefixed secondary reference (no snippet body).
fn render_secondary_ref(out: &mut String, label: &Label, sources: &SourceMap, gutter: usize) {
    let pos = sources.start_of(label.span);
    let pad = " ".repeat(gutter);
    out.push_str(&pad);
    out.push_str("::: ");
    out.push_str(sources.path(label.span.file));
    out.push(':');
    out.push_str(&pos.line.to_string());
    out.push(':');
    out.push_str(&pos.column.to_string());
    if !label.message.is_empty() {
        out.push_str(" — ");
        out.push_str(&label.message);
    }
    out.push('\n');
}

/// Push a bare gutter separator line: `<pad> |`.
fn push_gutter_bar(out: &mut String, gutter: usize) {
    out.push_str(&" ".repeat(gutter));
    out.push_str(" |");
    out.push('\n');
}

/// Push a `<pad> = kind: text` line.
fn push_eq_line(out: &mut String, gutter: usize, kind: &str, text: &str) {
    out.push_str(&" ".repeat(gutter));
    out.push_str(" = ");
    out.push_str(kind);
    out.push_str(": ");
    out.push_str(text);
    out.push('\n');
}

/// Number of decimal digits in `n` (at least 1).
fn decimal_width(n: u32) -> usize {
    n.to_string().len()
}

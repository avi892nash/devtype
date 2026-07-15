//! The DevType lexer (M1).
//!
//! Turns UTF-8 source text into a flat `Vec<Token>` terminated by
//! [`TokenKind::Eof`], plus a `Vec<Diagnostic>` of any lex errors. The lexer:
//!
//! - **never panics** on any byte sequence — malformed input yields a
//!   [`TokenKind::Error`] token and/or a diagnostic and lexing continues (error
//!   recovery skips the offending unit and resynchronizes);
//! - emits **no newline tokens**: it records newline significance on the token
//!   *after* a run of line terminators via [`TokenFlags`];
//! - handles **string interpolation** with an explicit mode stack, so
//!   interpolations nest arbitrarily (a string inside `${...}` inside a string);
//! - performs **maximal munch** over operator characters, then reclassifies a
//!   run that exactly equals a reserved/structural token.
//!
//! ## Escapes (in string and char literals)
//!
//! `\n \r \t \0 \\ \" \' \$` and `\u{HEX}` (1–6 hex digits, a valid scalar).
//! Any other escape is a diagnostic (`bad escape`); recovery keeps the literal
//! byte after the backslash and continues.
//!
//! ## Number forms
//!
//! `NumberLit` requires digits on both sides of the dot (grammar), so `1.`
//! lexes as `IntLit(1)` then `.` (a `Dot` token), and `.5` lexes as `.` then
//! `IntLit(5)` — the `.` here is produced by the operator path. Exponents are
//! `(e|E)(+|-)?Digit+`. A trailing `e` with no exponent digits (`1.5e`) stops
//! the number before the `e`, which then lexes as an identifier.

use devtype_base::{Diagnostic, ErrCode, FileId, Interner, Span};
use unicode_ident::{is_xid_continue, is_xid_start};

use crate::token::{Token, TokenFlags, TokenKind};

/// Lex `text` (the contents of file `file`), interning identifier and operator
/// text into `interner`.
///
/// Returns the full token stream (ending in [`TokenKind::Eof`]) and every
/// diagnostic produced. A clean source yields an empty diagnostic vector.
pub fn lex(file: FileId, text: &str, interner: &Interner) -> (Vec<Token>, Vec<Diagnostic>) {
    Lexer::new(file, text, interner).run()
}

/// What the lexer is currently lexing. Pushed/popped as interpolation nests.
#[derive(Debug, Clone, Copy)]
enum Mode {
    /// Normal token lexing. `brace_depth` counts `{`…`}` nesting *within the
    /// current interpolation*; when it would go below zero on a `}`, that `}`
    /// closes the interpolation and we resume the enclosing string.
    Normal { brace_depth: u32 },
    /// Inside a string, after an interpolation's `}` closed — the next scan
    /// continues the string body and will emit `StrMid` or `StrEnd`.
    ///
    /// `open` is the byte offset of the enclosing string's opening `"` (used to
    /// span an unterminated-string diagnostic if EOF is hit inside the
    /// interpolation). `resume` is the byte offset of the `}` that closed the
    /// interpolation, so the next `StrMid`/`StrEnd` span is delimiter-inclusive
    /// (it starts at that `}`). `delim` is the enclosing string's closing
    /// delimiter byte (`"` for a quoted string, `` ` `` for a backtick
    /// template), so resumption picks the right token kinds and escape rules.
    InString {
        open: usize,
        resume: usize,
        delim: u8,
    },
}

struct Lexer<'a> {
    file: FileId,
    src: &'a [u8],
    text: &'a str,
    interner: &'a Interner,
    /// Current byte offset.
    pos: usize,
    tokens: Vec<Token>,
    diags: Vec<Diagnostic>,
    /// The mode stack. The bottom is always `Normal { brace_depth: 0 }`.
    modes: Vec<Mode>,
    /// Pending newline flag for the next token (set while skipping trivia).
    pending_newline: bool,
    /// Whether the next token would be the first non-whitespace on its line.
    at_line_start: bool,
}

impl<'a> Lexer<'a> {
    fn new(file: FileId, text: &'a str, interner: &'a Interner) -> Self {
        Lexer {
            file,
            src: text.as_bytes(),
            text,
            interner,
            pos: 0,
            tokens: Vec::new(),
            diags: Vec::new(),
            modes: vec![Mode::Normal { brace_depth: 0 }],
            pending_newline: false,
            // The very first token of a file starts its line, but by convention
            // does NOT get NEWLINE_BEFORE (nothing precedes it).
            at_line_start: true,
        }
    }

    // ---- low-level cursor -------------------------------------------------

    fn peek(&self) -> Option<u8> {
        self.src.get(self.pos).copied()
    }

    fn peek2(&self) -> Option<u8> {
        self.src.get(self.pos + 1).copied()
    }

    fn span(&self, start: usize, end: usize) -> Span {
        Span::new(self.file, start as u32, end as u32)
    }

    /// Decode the UTF-8 char at `pos` and return `(char, byte_len)`. Assumes
    /// `pos` is on a char boundary (always true: we only advance by whole chars
    /// through non-ASCII, and byte-at-a-time only over ASCII).
    fn char_at(&self, pos: usize) -> Option<(char, usize)> {
        self.text[pos..].chars().next().map(|c| (c, c.len_utf8()))
    }

    // ---- diagnostics ------------------------------------------------------

    fn error(&mut self, span: Span, msg: impl Into<String>) {
        self.diags
            .push(Diagnostic::new(ErrCode::Parse, span, msg.into()));
    }

    // ---- token emission ---------------------------------------------------

    /// Emit a token spanning `[start, self.pos)`, consuming the pending
    /// newline/line-start flags.
    fn emit(&mut self, kind: TokenKind, start: usize) {
        self.emit_sym(kind, start, None);
    }

    fn emit_sym(&mut self, kind: TokenKind, start: usize, sym: Option<devtype_base::Symbol>) {
        let mut flags = TokenFlags::EMPTY;
        if self.pending_newline {
            flags.insert(TokenFlags::NEWLINE_BEFORE);
        }
        if self.at_line_start {
            flags.insert(TokenFlags::STARTS_LINE);
        }
        self.pending_newline = false;
        self.at_line_start = false;
        self.tokens.push(Token {
            kind,
            span: self.span(start, self.pos),
            flags,
            sym,
        });
    }

    // ---- driver -----------------------------------------------------------

    fn run(mut self) -> (Vec<Token>, Vec<Diagnostic>) {
        loop {
            match *self.modes.last().expect("mode stack never empties") {
                Mode::InString { resume, delim, .. } => {
                    // Resume a string body after an interpolation closed. The
                    // span starts at the closing `}` (delimiter-inclusive).
                    self.modes.pop();
                    self.continue_string(resume, delim);
                }
                Mode::Normal { .. } => {
                    if !self.scan_normal() {
                        break;
                    }
                }
            }
        }

        // If we broke out of the loop at EOF while the mode stack is still
        // deeper than the base `Normal` frame, an interpolation (and its
        // enclosing string) was left open — e.g. `"a ${x`. Report each open
        // string once, spanned from its opening `"`, and emit an Error token so
        // the stream still covers the input.
        if self.modes.len() > 1 {
            let open = self
                .modes
                .iter()
                .find_map(|m| match m {
                    Mode::InString { open, .. } => Some(*open),
                    Mode::Normal { .. } => None,
                })
                .unwrap_or(self.pos);
            // The *diagnostic* points back at the opening `"` for a good
            // message. The Error *token*, however, must stay monotonic: any
            // interpolation-body tokens were already emitted, so the Error only
            // covers the unconsumed tail from the last token's end to EOF.
            let span = self.span(open, self.pos);
            self.error(span, "unterminated string literal");
            let tok_start = self.tokens.last().map_or(open, |t| t.span.end as usize);
            self.emit(TokenKind::Error, tok_start);
            self.modes.truncate(1);
        }

        let start = self.pos;
        self.emit(TokenKind::Eof, start);
        (self.tokens, self.diags)
    }

    /// Scan one unit in Normal mode. Returns `false` at EOF (caller stops).
    fn scan_normal(&mut self) -> bool {
        self.skip_trivia();
        let start = self.pos;
        let Some(b) = self.peek() else {
            return false;
        };

        match b {
            b'"' => self.lex_string(start),
            b'`' => self.lex_template(start),
            b'\'' => self.lex_char(start),
            b'0'..=b'9' => self.lex_number(start),
            b'(' => self.punct(TokenKind::LParen, start),
            b')' => self.punct(TokenKind::RParen, start),
            b'{' => self.lex_lbrace(start),
            b'}' => self.lex_rbrace(start),
            b'[' => self.punct(TokenKind::LBracket, start),
            b']' => self.punct(TokenKind::RBracket, start),
            b',' => self.punct(TokenKind::Comma, start),
            b':' => self.lex_colon(start),
            _ if is_op_char(b) => self.lex_op(start),
            _ => self.lex_ident_or_error(start),
        }
        true
    }

    /// A single-byte structural token.
    fn punct(&mut self, kind: TokenKind, start: usize) {
        self.pos += 1;
        self.emit(kind, start);
    }

    // ---- braces (interpolation-aware) -------------------------------------

    fn lex_lbrace(&mut self, start: usize) {
        self.pos += 1;
        if let Mode::Normal { brace_depth } = self.modes.last_mut().unwrap() {
            *brace_depth += 1;
        }
        self.emit(TokenKind::LBrace, start);
    }

    fn lex_rbrace(&mut self, start: usize) {
        // If this `}` closes an interpolation (brace_depth == 0 in the current
        // Normal frame and there is an enclosing string), pop back to the
        // string body instead of emitting an RBrace.
        let closes_interp = matches!(self.modes.last(), Some(Mode::Normal { brace_depth: 0 }))
            && self.modes.len() > 1;

        if closes_interp {
            self.pos += 1; // consume `}`
            self.modes.pop(); // leave the interpolation's Normal frame
                              // The frame below is the InString marker we pushed
                              // when the interpolation opened; record where this
                              // `}` sits so the resumed StrMid/StrEnd span is
                              // delimiter-inclusive, then run() resumes the
                              // string via continue_string().
            if let Some(Mode::InString { resume, .. }) = self.modes.last_mut() {
                *resume = start;
            }
            // The `}` that closes an interpolation is INSIDE a string literal;
            // any newline seen while lexing the interpolation must NOT leak a
            // statement break onto the resumed string piece (`"${x\n}tail"`).
            self.pending_newline = false;
            self.at_line_start = false;
            return;
        }

        self.pos += 1;
        if let Some(Mode::Normal { brace_depth }) = self.modes.last_mut() {
            *brace_depth = brace_depth.saturating_sub(1);
        }
        self.emit(TokenKind::RBrace, start);
    }

    fn lex_colon(&mut self, start: usize) {
        // `:` is not an OpChar, so `::` and `:` are their own punctuation.
        self.pos += 1;
        if self.peek() == Some(b':') {
            self.pos += 1;
            self.emit(TokenKind::ColonColon, start);
        } else {
            self.emit(TokenKind::Colon, start);
        }
    }

    // ---- operators (maximal munch + reclassification) ---------------------

    fn lex_op(&mut self, start: usize) {
        while self.peek().is_some_and(is_op_char) {
            // COMMENTS WIN (grammar): `//` and `/*` begin a comment even mid-run,
            // so the maximal munch stops before either two-char opener. A lone
            // `/` (e.g. in `+/-` or a trailing `/`) stays part of the run.
            if self.peek() == Some(b'/') && matches!(self.peek2(), Some(b'/' | b'*')) {
                break;
            }
            self.pos += 1;
        }
        let run = &self.text[start..self.pos];
        if let Some(kind) = structural_op(run) {
            self.emit(kind, start);
        } else {
            let sym = self.interner.intern(run);
            self.emit_sym(TokenKind::OpSym, start, Some(sym));
        }
    }

    // ---- identifiers & keywords -------------------------------------------

    fn lex_ident_or_error(&mut self, start: usize) {
        let Some((c, len)) = self.char_at(self.pos) else {
            return;
        };
        if !is_xid_start(c) && c != '_' {
            // Not an identifier start and not any known token: invalid char.
            self.pos += len;
            let span = self.span(start, self.pos);
            self.error(
                span,
                format!("invalid character `{}` in source", c.escape_default()),
            );
            self.emit(TokenKind::Error, start);
            return;
        }

        let first = c;
        self.pos += len;
        while let Some((c, len)) = self.char_at(self.pos) {
            if is_xid_continue(c) || c == '_' {
                self.pos += len;
            } else {
                break;
            }
        }
        let ident = &self.text[start..self.pos];

        if let Some(kw) = TokenKind::keyword(ident) {
            self.emit(kw, start);
            return;
        }

        // A lone `_` is the wildcard token, NOT an identifier (grammar: the
        // `Ident` production requires at least one trailing char after a leading
        // `_`). Underscore-led names like `_tmp` fall through to `Ident` below.
        if ident == "_" {
            self.emit(TokenKind::Underscore, start);
            return;
        }

        // Case split: Upper if the first letter is uppercase, else Ident.
        // `_foo` (underscore-led) is treated as an Ident (lowercase family).
        let kind = if first.is_uppercase() {
            TokenKind::Upper
        } else {
            TokenKind::Ident
        };
        let sym = self.interner.intern(ident);
        self.emit_sym(kind, start, Some(sym));
    }

    // ---- numbers ----------------------------------------------------------

    fn lex_number(&mut self, start: usize) {
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.pos += 1;
        }
        // A NumberLit needs `. Digit`; `1.` (dot not followed by a digit) stays
        // an IntLit and the `.` lexes separately.
        let is_number =
            self.peek() == Some(b'.') && self.peek2().is_some_and(|b| b.is_ascii_digit());

        if is_number {
            self.pos += 1; // '.'
            while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                self.pos += 1;
            }
            self.lex_exponent();
            self.emit(TokenKind::NumberLit, start);
        } else {
            // Optional exponent on an integer mantissa is NOT NumberLit per the
            // grammar (NumberLit requires a fractional part), so we stop here.
            self.emit(TokenKind::IntLit, start);
        }
    }

    /// Consume an optional `(e|E)(+|-)?Digit+`. If the `e`/`E` is not followed
    /// by a valid exponent, consume nothing (leaving it to lex as an ident).
    fn lex_exponent(&mut self) {
        let save = self.pos;
        if !matches!(self.peek(), Some(b'e' | b'E')) {
            return;
        }
        self.pos += 1;
        if matches!(self.peek(), Some(b'+' | b'-')) {
            self.pos += 1;
        }
        if !self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.pos = save; // not a real exponent; back off
            return;
        }
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.pos += 1;
        }
    }

    // ---- char literals ----------------------------------------------------

    fn lex_char(&mut self, start: usize) {
        self.pos += 1; // opening `'`
        match self.peek() {
            None => {
                let span = self.span(start, self.pos);
                self.error(span, "unterminated character literal");
                self.emit(TokenKind::Error, start);
                return;
            }
            Some(b'\'') => {
                // empty char literal `''`
                self.pos += 1;
                let span = self.span(start, self.pos);
                self.error(span, "empty character literal");
                self.emit(TokenKind::Error, start);
                return;
            }
            Some(b'\\') => {
                self.pos += 1;
                self.lex_escape(start);
            }
            Some(b'\n') => {
                let span = self.span(start, self.pos);
                self.error(span, "unterminated character literal");
                self.emit(TokenKind::Error, start);
                return;
            }
            Some(_) => {
                if let Some((_, len)) = self.char_at(self.pos) {
                    self.pos += len;
                }
            }
        }
        // Expect the closing quote.
        if self.peek() == Some(b'\'') {
            self.pos += 1;
            self.emit(TokenKind::CharLit, start);
        } else {
            let span = self.span(start, self.pos);
            self.error(
                span,
                "unterminated character literal (expected closing `'`)",
            );
            self.emit(TokenKind::Error, start);
        }
    }

    // ---- string literals & interpolation ----------------------------------

    /// Lex from an opening `"`. Emits either a `StrLit` (no interpolation) or a
    /// `StrBegin` and pushes the interpolation modes. `start` is the offset of
    /// the opening `"` — also the offset carried into the `InString` frame so an
    /// unterminated-string diagnostic can span back to it.
    fn lex_string(&mut self, start: usize) {
        self.pos += 1; // opening `"`
        self.string_body(start, start, b'"', TokenKind::StrLit, TokenKind::StrBegin);
    }

    /// Lex from an opening backtick. Mirrors [`Lexer::lex_string`] but with the
    /// backtick delimiter and the `Template*` token kinds (grammar
    /// `TemplateLit`). Interpolation `${...}` reuses the same mode-stack
    /// machinery.
    fn lex_template(&mut self, start: usize) {
        self.pos += 1; // opening backtick
        self.string_body(
            start,
            start,
            b'`',
            TokenKind::TemplateStr,
            TokenKind::TemplateBegin,
        );
    }

    /// Resume a string body after an interpolation's `}`. `resume` is the offset
    /// of that `}` (the span's delimiter-inclusive start). `delim` selects the
    /// quoted-string vs backtick-template token kinds. Emits `StrMid`/
    /// `TemplateMid` (if another interpolation follows) or `StrEnd`/
    /// `TemplateEnd` (at the closing delimiter).
    fn continue_string(&mut self, resume: usize, delim: u8) {
        let (end, mid) = if delim == b'`' {
            (TokenKind::TemplateEnd, TokenKind::TemplateMid)
        } else {
            (TokenKind::StrEnd, TokenKind::StrMid)
        };
        self.string_body(resume, resume, delim, end, mid);
    }

    /// Shared string-body scanner. `delim` is the closing delimiter byte (`"`
    /// or `` ` ``). `whole` is the kind to emit if the body runs to the closing
    /// delimiter with no interpolation on THIS segment (`StrLit`/`TemplateStr`
    /// for a fresh string, `StrEnd`/`TemplateEnd` when resuming). `begin` is the
    /// kind to emit when an interpolation `${` is hit (`StrBegin`/`TemplateBegin`
    /// for a fresh string, `StrMid`/`TemplateMid` when resuming). On hitting
    /// `${`, pushes an `InString` marker and a fresh `Normal` frame for the
    /// embedded expression.
    fn string_body(
        &mut self,
        open: usize,
        start: usize,
        delim: u8,
        whole: TokenKind,
        begin: TokenKind,
    ) {
        let template = delim == b'`';
        loop {
            match self.peek() {
                None => {
                    let span = self.span(open, self.pos);
                    self.error(span, "unterminated string literal");
                    self.emit(TokenKind::Error, start);
                    return;
                }
                Some(c) if c == delim => {
                    self.pos += 1;
                    self.emit(whole, start);
                    return;
                }
                Some(b'\\') => {
                    self.pos += 1;
                    self.lex_string_escape(template);
                }
                Some(b'$') if template && self.peek2() == Some(b'{') => {
                    // Interpolation lives ONLY in backtick templates (grammar
                    // revision 2026-07-08). In a plain `"…"` string a `${` is
                    // inert text — it falls through to the ordinary-char arm
                    // below and is copied verbatim into the `StrLit`.
                    // Consume `${` so the emitted segment is delimiter-inclusive
                    // (TemplateBegin/TemplateMid ends at the `${`, both bytes included).
                    self.pos += 2; // consume `${`
                    self.emit(begin, start);
                    // Enter interpolation: mark the enclosing string (recording
                    // its opening delimiter offset for EOF diagnostics), then a
                    // fresh Normal frame. `resume` is filled in when the matching
                    // `}` closes.
                    self.modes.push(Mode::InString {
                        open,
                        resume: self.pos,
                        delim,
                    });
                    self.modes.push(Mode::Normal { brace_depth: 0 });
                    return;
                }
                Some(b'\n') => {
                    // Newlines are allowed inside strings (multi-line strings);
                    // track them so a following token still sees NEWLINE_BEFORE
                    // is NOT our concern here — we're inside a literal. Just
                    // consume.
                    self.pos += 1;
                }
                Some(_) => {
                    if let Some((_, len)) = self.char_at(self.pos) {
                        self.pos += len;
                    } else {
                        self.pos += 1;
                    }
                }
            }
        }
    }

    /// Lex an escape inside a string (backslash already consumed). Errors are
    /// diagnostics; recovery consumes the offending char and continues the
    /// string. `template` enables the extra `` \` `` escape (backtick
    /// templates only, grammar `TemplateChar` escapes).
    fn lex_string_escape(&mut self, template: bool) {
        let esc_start = self.pos - 1;
        self.lex_escape_ctx(esc_start, template);
    }

    /// Shared escape lexer for strings and chars. `esc_start` is the offset of
    /// the backslash (for error spans). The backslash has already been consumed.
    fn lex_escape(&mut self, esc_start: usize) {
        self.lex_escape_ctx(esc_start, false);
    }

    /// The escape body. When `template`, the backtick escape `` \` `` is also
    /// accepted (it is meaningless — and thus a "bad escape" — in quoted
    /// strings and char literals).
    fn lex_escape_ctx(&mut self, esc_start: usize, template: bool) {
        // `` \` `` and `\$` are TEMPLATE-only escapes (grammar revision
        // 2026-07-08): `\$` suppresses interpolation in a backtick template. In
        // a plain `"…"` string neither is meaningful — `\$` is now an ordinary
        // unknown escape (there is no interpolation to suppress), handled by the
        // bad-escape arm below exactly like any other unknown escape.
        if template && matches!(self.peek(), Some(b'`') | Some(b'$')) {
            self.pos += 1;
            return;
        }
        match self.peek() {
            None => {
                let span = self.span(esc_start, self.pos);
                self.error(span, "unterminated escape at end of input");
            }
            Some(b'n' | b'r' | b't' | b'0' | b'\\' | b'"' | b'\'') => {
                self.pos += 1;
            }
            Some(b'u') => {
                self.pos += 1;
                self.lex_unicode_escape(esc_start);
            }
            Some(_) => {
                // Bad escape: consume the char, emit a diagnostic, keep going.
                let bad_start = self.pos;
                if let Some((c, len)) = self.char_at(self.pos) {
                    self.pos += len;
                    let span = self.span(esc_start, self.pos);
                    self.error(span, format!("unknown escape `\\{}`", c.escape_default()));
                } else {
                    self.pos += 1;
                    let span = self.span(esc_start, bad_start + 1);
                    self.error(span, "invalid escape");
                }
            }
        }
    }

    /// `\u{HEX}` — 1–6 hex digits forming a valid Unicode scalar. The `\u` is
    /// already consumed.
    fn lex_unicode_escape(&mut self, esc_start: usize) {
        if self.peek() != Some(b'{') {
            let span = self.span(esc_start, self.pos);
            self.error(span, "expected `{` after `\\u` in unicode escape");
            return;
        }
        self.pos += 1; // `{`
        let hex_start = self.pos;
        while self.peek().is_some_and(|b| b.is_ascii_hexdigit()) {
            self.pos += 1;
        }
        let hex = &self.text[hex_start..self.pos];
        let closed = self.peek() == Some(b'}');
        if closed {
            self.pos += 1;
        }
        if hex.is_empty() || hex.len() > 6 || !closed {
            let span = self.span(esc_start, self.pos);
            self.error(
                span,
                "malformed unicode escape (expected `\\u{H..H}` with 1–6 hex digits)",
            );
            return;
        }
        match u32::from_str_radix(hex, 16).ok().and_then(char::from_u32) {
            Some(_) => {}
            None => {
                let span = self.span(esc_start, self.pos);
                self.error(
                    span,
                    format!("`\\u{{{hex}}}` is not a valid Unicode scalar"),
                );
            }
        }
    }

    // ---- trivia (whitespace, comments) ------------------------------------

    /// Skip whitespace and comments. Sets `pending_newline`/`at_line_start` when
    /// a line terminator is crossed (including inside or after a comment). Never
    /// emits tokens.
    fn skip_trivia(&mut self) {
        loop {
            match self.peek() {
                Some(b'\n') => {
                    self.pos += 1;
                    self.pending_newline = true;
                    self.at_line_start = true;
                }
                Some(b'\r') => {
                    // CRLF or lone CR both count as one line terminator.
                    self.pos += 1;
                    if self.peek() == Some(b'\n') {
                        self.pos += 1;
                    }
                    self.pending_newline = true;
                    self.at_line_start = true;
                }
                Some(b' ' | b'\t' | 0x0c | 0x0b) => {
                    self.pos += 1;
                }
                Some(b'/') if self.peek2() == Some(b'/') => {
                    self.skip_line_comment();
                }
                Some(b'/') if self.peek2() == Some(b'*') => {
                    self.skip_block_comment();
                }
                _ => {
                    // Also consume non-ASCII Unicode whitespace.
                    if let Some((c, len)) = self.char_at(self.pos) {
                        if c.is_whitespace() {
                            self.pos += len;
                            continue;
                        }
                    }
                    return;
                }
            }
        }
    }

    fn skip_line_comment(&mut self) {
        // `//` … up to (not including) the newline.
        self.pos += 2;
        while let Some(b) = self.peek() {
            if b == b'\n' || b == b'\r' {
                break;
            }
            self.pos += 1;
        }
    }

    fn skip_block_comment(&mut self) {
        let start = self.pos;
        self.pos += 2; // `/*`
        let mut depth = 1u32;
        while depth > 0 {
            match self.peek() {
                None => {
                    let span = self.span(start, self.pos);
                    self.error(span, "unterminated block comment");
                    return;
                }
                Some(b'/') if self.peek2() == Some(b'*') => {
                    self.pos += 2;
                    depth += 1;
                }
                Some(b'*') if self.peek2() == Some(b'/') => {
                    self.pos += 2;
                    depth -= 1;
                }
                Some(b'\n') => {
                    self.pos += 1;
                    self.pending_newline = true;
                    self.at_line_start = true;
                }
                Some(b'\r') => {
                    self.pos += 1;
                    if self.peek() == Some(b'\n') {
                        self.pos += 1;
                    }
                    self.pending_newline = true;
                    self.at_line_start = true;
                }
                Some(_) => {
                    if let Some((_, len)) = self.char_at(self.pos) {
                        self.pos += len;
                    } else {
                        self.pos += 1;
                    }
                }
            }
        }
    }
}

/// Whether `b` is an OpChar (grammar `OpChar`): `! # $ % & * + - . / < = > ? @ ^ | ~`.
fn is_op_char(b: u8) -> bool {
    matches!(
        b,
        b'!' | b'#'
            | b'$'
            | b'%'
            | b'&'
            | b'*'
            | b'+'
            | b'-'
            | b'.'
            | b'/'
            | b'<'
            | b'='
            | b'>'
            | b'?'
            | b'@'
            | b'^'
            | b'|'
            | b'~'
    )
}

/// If an OpChar run exactly equals a reserved/structural token, its kind; else
/// `None` (→ `OpSym`). The authoritative list is the grammar `OpSym` block:
/// `= -> <- => .. ... | ? ! ++ == != < <= > >= + - * / %` plus the lone `.`.
fn structural_op(run: &str) -> Option<TokenKind> {
    Some(match run {
        "=" => TokenKind::Eq,
        "->" => TokenKind::Arrow,
        "<-" => TokenKind::LArrow,
        "=>" => TokenKind::FatArrow,
        ".." => TokenKind::DotDot,
        "..." => TokenKind::DotDotDot,
        "|" => TokenKind::Pipe,
        "?" => TokenKind::Question,
        "!" => TokenKind::Bang,
        "++" => TokenKind::PlusPlus,
        "==" => TokenKind::EqEq,
        "!=" => TokenKind::NotEq,
        "<" => TokenKind::Lt,
        "<=" => TokenKind::Le,
        ">" => TokenKind::Gt,
        ">=" => TokenKind::Ge,
        "+" => TokenKind::Plus,
        "-" => TokenKind::Minus,
        "*" => TokenKind::Star,
        "/" => TokenKind::Slash,
        "%" => TokenKind::Percent,
        "." => TokenKind::Dot,
        _ => return None,
    })
}

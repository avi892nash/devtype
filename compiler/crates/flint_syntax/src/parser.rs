//! The Flint recursive-descent parser (M2, slice A).
//!
//! Hand-written, LL(2)-max recursive descent over the flat `Vec<Token>` the M1
//! lexer produces. This slice parses **types, patterns, expressions,
//! statements, and blocks**; declarations/imports/modules are slice B, which
//! layers on top via the public helper methods exposed here.
//!
//! ## Newline-significant terminators
//!
//! Flint has no semicolons; a statement/declaration terminator is a newline
//! (recorded by the lexer as [`TokenFlags::NEWLINE_BEFORE`] on the *next*
//! token), a closing `}`, or EOF. [`Parser::at_terminator`] implements exactly
//! that (grammar top-of-file notes).
//!
//! ## Gt-splitting
//!
//! `>>`, `>>=`, `>=`, … lex as one token, but wherever the parser expects a `>`
//! to *close* generics/type-args (and, in slice B, `Generics`/`CtorHoles`/
//! `ImplArgs`) it must split a leading-`>` token: consume one `>` and put the
//! remainder back. [`Parser::eat_close_angle`] is the single, reusable helper
//! (grammar `OpSym` / GT-SPLITTING block, normative ruling).
//!
//! ## Error recovery
//!
//! On a parse error the parser emits an `E-PARSE` [`Diagnostic`] and, at
//! statement level, synchronizes to the next line leader (a token with
//! `NEWLINE_BEFORE`) or a closing brace. Every synchronization consumes at
//! least one token, so the parser can neither panic nor loop forever.

use flint_base::{Diagnostic, ErrCode, FileId, Interner, Span, Symbol};

use crate::ast::*;
use crate::token::{Token, TokenFlags, TokenKind};

/// The maximum recursion depth for the mutually-recursive `parse_expr` /
/// `parse_type` / `parse_pattern` descents. On a source with pathological
/// nesting (`(((…`, `- - -…`, `Int -> Int -> …`, deeply nested `[`, or nested
/// string interpolation) an unbounded recursive-descent parser would exhaust
/// the native stack and abort the process. We instead cap the descent at this
/// depth: on breach we emit a single `E-PARSE` diagnostic and return an `Error`
/// node without descending further, so the parser always terminates cleanly.
///
/// The printer and debug printer recurse over the *same* tree, so they can only
/// reach a depth the parser already permitted; giving them a matching guard
/// (see [`crate::printer`] / [`crate::debug`]) is therefore sufficient to keep
/// rendering stack-safe as well.
pub const MAX_PARSE_DEPTH: u32 = 1000;

/// The parser state: the token stream, an in-progress [`Ast`] arena, the
/// interner (for the Gt-split remainder re-classification and for reading
/// contextual keywords), and accumulated diagnostics.
pub struct Parser<'a> {
    tokens: Vec<Token>,
    pos: usize,
    ast: Ast,
    interner: &'a Interner,
    /// The full source text of `file`, used to intern the exact bytes of
    /// literal tokens (which carry no symbol from the lexer) and to slice
    /// operator-remainder text during Gt-splitting.
    src: &'a str,
    file: FileId,
    diags: Vec<Diagnostic>,
    /// When set, a bare `Upper { .. }` record construction is disabled so the
    /// `{` opens a block/arms instead — the header-expression rule of
    /// `if`/`match`/`for..in` (grammar PrimaryExpr note).
    no_struct_literal: bool,
    /// Current recursion depth of the mutually-recursive expr/type/pattern
    /// descent, bounded by [`MAX_PARSE_DEPTH`] to keep pathological nesting from
    /// overflowing the native stack.
    depth: u32,
    /// Set once a depth breach has been reported, so we emit exactly ONE
    /// "nesting too deep" diagnostic per parse rather than one per over-deep
    /// frame.
    depth_exceeded: bool,
    /// Interface (`.fli`) mode: function/impl-method bodies and module-scope
    /// `let` initializers are ABSENT (erased in the interface). When set, a
    /// missing body/initializer is accepted and stored as an `Error` sentinel
    /// expression that interface rendering never prints. This is how the
    /// single shared parser reads `.fli` files (no second grammar).
    interface_mode: bool,
}

/// The result of a parse entry point: the produced root id plus the full arena
/// and diagnostics. Slice B's `parse_file` will return a module root instead.
pub struct ParseResult<T> {
    pub root: T,
    pub ast: Ast,
    pub diags: Vec<Diagnostic>,
}

/// A recovered parse error marker, used to unwind to the nearest
/// synchronization point. Opaque: a diagnostic was already recorded when it was
/// produced. Public so the [`Parser`]'s `pub` helper methods (used by slice B)
/// can name it in their `PResult` return type.
#[derive(Debug)]
pub struct ParseError;

/// The internal parse result: `Ok(node)` or a recovered [`ParseError`].
pub type PResult<T> = Result<T, ParseError>;

impl<'a> Parser<'a> {
    /// Create a parser over `tokens` (the M1 stream, ending in `Eof`) with the
    /// file's `src` text (needed to intern literal token bytes).
    pub fn new(
        tokens: Vec<Token>,
        interner: &'a Interner,
        src: &'a str,
        file: FileId,
    ) -> Parser<'a> {
        Parser {
            tokens,
            pos: 0,
            ast: Ast::new(),
            interner,
            src,
            file,
            diags: Vec::new(),
            no_struct_literal: false,
            depth: 0,
            depth_exceeded: false,
            interface_mode: false,
        }
    }

    /// Put the parser into interface (`.fli`) mode: bodyless function/impl-method
    /// signatures and initializer-less module `let`s are accepted (see
    /// [`Parser::interface_mode`]).
    pub fn set_interface_mode(&mut self, on: bool) {
        self.interface_mode = on;
    }

    // ------------------------------------------------------------------
    // Public entry points
    // ------------------------------------------------------------------

    /// Parse a single expression and return it with the arena and diagnostics.
    pub fn parse_expr_entry(mut self) -> ParseResult<Option<ExprId>> {
        let root = self.parse_expr().ok();
        self.finish(root)
    }

    /// Parse a single type.
    pub fn parse_type_entry(mut self) -> ParseResult<Option<TypeId>> {
        let root = self.parse_type().ok();
        self.finish(root)
    }

    /// Parse a single pattern.
    pub fn parse_pattern_entry(mut self) -> ParseResult<Option<PatId>> {
        let root = self.parse_pattern().ok();
        self.finish(root)
    }

    /// Parse a block `{ .. }`.
    pub fn parse_block_entry(mut self) -> ParseResult<Option<Block>> {
        let root = self.parse_block().ok();
        self.finish(root)
    }

    /// Lex `src` and parse a single expression from it, returning the arena and
    /// combined lex+parse diagnostics. A convenience for callers and tests.
    pub fn parse_expr_str(
        src: &str,
        interner: &'a Interner,
        file: FileId,
    ) -> ParseResult<Option<ExprId>> {
        let (tokens, mut diags) = crate::lex(file, src, interner);
        let mut p = Parser::new(tokens, interner, src, file);
        let root = p.parse_expr().ok();
        diags.append(&mut p.diags);
        ParseResult {
            root,
            ast: p.ast,
            diags,
        }
    }

    /// Lex `src` and parse a single type from it.
    pub fn parse_type_str(
        src: &str,
        interner: &'a Interner,
        file: FileId,
    ) -> ParseResult<Option<TypeId>> {
        let (tokens, mut diags) = crate::lex(file, src, interner);
        let mut p = Parser::new(tokens, interner, src, file);
        let root = p.parse_type().ok();
        diags.append(&mut p.diags);
        ParseResult {
            root,
            ast: p.ast,
            diags,
        }
    }

    /// Lex `src` and parse a single pattern from it.
    pub fn parse_pattern_str(
        src: &str,
        interner: &'a Interner,
        file: FileId,
    ) -> ParseResult<Option<PatId>> {
        let (tokens, mut diags) = crate::lex(file, src, interner);
        let mut p = Parser::new(tokens, interner, src, file);
        let root = p.parse_pattern().ok();
        diags.append(&mut p.diags);
        ParseResult {
            root,
            ast: p.ast,
            diags,
        }
    }

    /// Borrow the diagnostics accumulated so far. Slice B reads these after
    /// driving `parse_*` helpers manually (the `*_entry`/`*_str` wrappers
    /// return them in the [`ParseResult`] instead).
    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diags
    }

    /// Consume the parser, yielding the finished arena and diagnostics.
    pub fn into_parts(self) -> (Ast, Vec<Diagnostic>) {
        (self.ast, self.diags)
    }

    fn finish<T>(self, root: T) -> ParseResult<T> {
        ParseResult {
            root,
            ast: self.ast,
            diags: self.diags,
        }
    }

    // ------------------------------------------------------------------
    // Token cursor
    // ------------------------------------------------------------------

    fn peek(&self) -> Token {
        self.tokens[self.pos]
    }

    fn peek_kind(&self) -> TokenKind {
        self.tokens[self.pos].kind
    }

    fn peek2_kind(&self) -> TokenKind {
        self.tokens
            .get(self.pos + 1)
            .map_or(TokenKind::Eof, |t| t.kind)
    }

    fn at(&self, kind: TokenKind) -> bool {
        self.peek_kind() == kind
    }

    fn is_eof(&self) -> bool {
        self.at(TokenKind::Eof)
    }

    /// Advance, returning the token just consumed.
    fn bump(&mut self) -> Token {
        let t = self.tokens[self.pos];
        if t.kind != TokenKind::Eof {
            self.pos += 1;
        }
        t
    }

    /// Consume a token of `kind` if present.
    fn eat(&mut self, kind: TokenKind) -> bool {
        if self.at(kind) {
            self.bump();
            true
        } else {
            false
        }
    }

    /// Resolve an interned symbol to its text.
    fn text(&self, sym: Symbol) -> std::sync::Arc<str> {
        self.interner.resolve(sym)
    }

    fn span_here(&self) -> Span {
        self.peek().span
    }

    /// The symbol carried by the current token, if any.
    fn cur_sym(&self) -> Option<Symbol> {
        self.peek().sym
    }

    // ------------------------------------------------------------------
    // Diagnostics & recovery
    // ------------------------------------------------------------------

    fn err(&mut self, span: Span, msg: impl Into<String>) -> ParseError {
        self.diags
            .push(Diagnostic::new(ErrCode::Parse, span, msg.into()));
        ParseError
    }

    fn err_here(&mut self, msg: impl Into<String>) -> ParseError {
        let span = self.span_here();
        self.err(span, msg)
    }

    /// Expect a specific token kind; consume it or emit an error.
    fn expect(&mut self, kind: TokenKind, what: &str) -> PResult<Token> {
        if self.at(kind) {
            Ok(self.bump())
        } else {
            let found = self.peek_kind().name();
            Err(self.err_here(format!("expected {what}, found `{found}`")))
        }
    }

    /// A statement/declaration terminator: a newline before the next token, a
    /// closing `}`, or EOF (grammar Newline+ terminators).
    fn at_terminator(&self) -> bool {
        self.is_eof()
            || self.at(TokenKind::RBrace)
            || self.peek().flags.contains(TokenFlags::NEWLINE_BEFORE)
    }

    /// Require a terminator, else emit an error (recoverable — the caller keeps
    /// its already-built node).
    fn expect_terminator(&mut self) {
        if !self.at_terminator() {
            let found = self.peek_kind().name();
            self.err_here(format!("expected end of line, found `{found}`"));
            // Best-effort: swallow to the next line leader so we don't cascade.
            self.sync_to_line_leader();
        }
    }

    /// Synchronize after an error: skip tokens until the next line leader (a
    /// token with `NEWLINE_BEFORE`), a closing `}`, or EOF. Always makes
    /// progress (consumes the current token first).
    fn sync_to_line_leader(&mut self) {
        // Never consume a closing `}` while syncing: it delimits the enclosing
        // block/body, so eating it would let a statement-level error swallow the
        // block's closer AND the declaration that follows (the review's fn-body
        // recovery bug). If we are already sitting on a `}`, stop immediately —
        // the caller's loop tests `RBrace` and will close the block; that is our
        // progress. Otherwise bump at least one token, then skip to the next
        // line leader, still stopping before any `}`.
        if self.at(TokenKind::RBrace) {
            return;
        }
        if !self.is_eof() {
            self.bump();
        }
        while !self.is_eof()
            && !self.at(TokenKind::RBrace)
            && !self.peek().flags.contains(TokenFlags::NEWLINE_BEFORE)
        {
            self.bump();
        }
    }

    // ------------------------------------------------------------------
    // Recursion-depth guard (stack-overflow protection)
    // ------------------------------------------------------------------

    /// Enter one level of recursive descent. Returns `Ok(())` when the depth is
    /// still within [`MAX_PARSE_DEPTH`]; on breach it emits ONE `E-PARSE`
    /// diagnostic (the first time only) and returns `Err`, so the caller returns
    /// an `Error` node without descending further. Every `Ok` return MUST be
    /// paired with [`Parser::leave_depth`] (the `parse_expr`/`parse_type`/
    /// `parse_pattern` entry points do this).
    fn enter_depth(&mut self) -> PResult<()> {
        self.depth += 1;
        if self.depth > MAX_PARSE_DEPTH {
            // Do NOT hold the level: back it out immediately so a caller that
            // ignores the Err (there are none, but be defensive) cannot leave
            // the counter pinned above the limit forever.
            self.depth -= 1;
            if !self.depth_exceeded {
                self.depth_exceeded = true;
                self.err_here("expression nesting too deep");
            }
            return Err(ParseError);
        }
        Ok(())
    }

    /// Leave one level of recursive descent (pairs with [`Parser::enter_depth`]).
    fn leave_depth(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    /// Build a fresh `Error` expression node at the current position, used when a
    /// recursion-depth breach unwinds a descent.
    fn error_expr(&mut self) -> ExprId {
        let span = self.span_here();
        self.ast.push_expr(Expr {
            kind: ExprKind::Error,
            span,
        })
    }

    /// Build a fresh `Error` type node at the current position.
    fn error_type(&mut self) -> TypeId {
        let span = self.span_here();
        self.ast.push_type(Type {
            kind: TypeKind::Error,
            span,
        })
    }

    /// Build a fresh `Error` pattern node at the current position.
    fn error_pat(&mut self) -> PatId {
        let span = self.span_here();
        self.ast.push_pat(Pat {
            kind: PatKind::Error,
            span,
        })
    }

    // ------------------------------------------------------------------
    // Gt-splitting (normative ruling)
    // ------------------------------------------------------------------

    /// Consume a closing `>` for generics/type-args, splitting a leading-`>`
    /// token when necessary (grammar GT-SPLITTING block).
    ///
    /// Cases:
    /// - a plain `Gt` (`>`) is consumed directly;
    /// - a `Ge` (`>=`), or an `OpSym` whose text starts with `>` (`>>`, `>>=`,
    ///   …) has exactly one `>` char stripped from its front; the one-byte-
    ///   shorter remainder is re-classified by the same structural-vs-OpSym
    ///   rule the lexer uses and written back in place, with `span.start` bumped
    ///   by one byte.
    ///
    /// This is the single reusable helper slice B will call for
    /// `Generics`/`CtorHoles`/`ImplArgs` closers as well.
    ///
    /// Returns the source byte offset just PAST the consumed `>`, so callers can
    /// extend an App/Generics span to actually cover the closing angle(s) —
    /// otherwise diagnostics on `A<B>` under-cover, stopping at `B`.
    pub fn eat_close_angle(&mut self) -> PResult<u32> {
        match self.peek_kind() {
            TokenKind::Gt => {
                let end = self.bump().span.end;
                Ok(end)
            }
            TokenKind::Ge => {
                // `>=` -> consume one `>`, leave `=` (an `Eq` token).
                Ok(self.split_leading_gt())
            }
            TokenKind::OpSym if self.op_starts_with_gt() => Ok(self.split_leading_gt()),
            _ => {
                let found = self.peek_kind().name();
                Err(self.err_here(format!("expected `>`, found `{found}`")))
            }
        }
    }

    /// Whether the current `OpSym` token's text begins with `>`.
    fn op_starts_with_gt(&self) -> bool {
        self.cur_sym()
            .map(|s| self.text(s))
            .is_some_and(|t| t.starts_with('>'))
    }

    /// Strip one leading `>` char from the current leading-`>` token, replacing
    /// it in place with the re-classified remainder (span.start + 1 byte).
    /// Returns the source byte offset just past the consumed `>`.
    fn split_leading_gt(&mut self) -> u32 {
        let tok = self.peek();
        // The remainder text is the token's source minus its first byte (`>`).
        // We reconstruct it: for `Ge` the source is `>=`, for OpSym it's the
        // interned text. Either way it is ASCII `>`-led, so byte 0 is `>`.
        let src: String = match tok.kind {
            TokenKind::Ge => ">=".to_string(),
            TokenKind::OpSym => tok
                .sym
                .map(|s| self.text(s).to_string())
                // An `OpSym` token ALWAYS carries its interned text (the lexer
                // sets `sym` for every operator run); `eat_close_angle` only
                // reaches here for a `>`-led OpSym, which by definition has a
                // symbol. A missing symbol would be a lexer invariant break.
                .expect("OpSym token carries its interned text"),
            // eat_close_angle only calls us on Ge / >-led OpSym.
            _ => unreachable!("split_leading_gt on non-`>`-led token"),
        };
        let remainder = &src[1..];
        let new_start = tok.span.start + 1;
        let new_span = Span::new(self.file, new_start, tok.span.end);

        // Re-run the structural-vs-OpSym classification on the remainder.
        let (kind, sym) = classify_op(remainder, self.interner);
        // The replacement token inherits nothing from the newline flags: it is
        // mid-expression, never a line leader.
        self.tokens[self.pos] = Token {
            kind,
            span: new_span,
            flags: TokenFlags::EMPTY,
            sym,
        };
        // Note: we do NOT advance `pos` — the remainder token stays as the new
        // lookahead. The single `>` we "consumed" is reflected by the shortened
        // span and the reclassified kind. The consumed `>` occupied the byte at
        // the OLD start, so it ends at `new_start` (old start + 1).
        new_start
    }

    // ==================================================================
    // Types
    // ==================================================================

    /// Parse a `Type` (grammar `Type = FnType`).
    ///
    /// Guarded by [`MAX_PARSE_DEPTH`]. Nested type args (`A<B<C<…`), parenthesis
    /// nesting (`((((T`), and arrow chains all re-enter here, so bounding it
    /// bounds the whole type descent.
    pub fn parse_type(&mut self) -> PResult<TypeId> {
        if self.enter_depth().is_err() {
            return Ok(self.error_type());
        }
        let r = self.parse_fn_type();
        self.leave_depth();
        r
    }

    /// grammar `FnType`.
    ///
    /// Guarded by [`MAX_PARSE_DEPTH`]: the right-nested arrow chain
    /// (`Int -> Int -> …`) recurses through `parse_fn_type` directly (not via
    /// [`Parser::parse_type`]), so it needs its own depth fuse.
    fn parse_fn_type(&mut self) -> PResult<TypeId> {
        if self.enter_depth().is_err() {
            return Ok(self.error_type());
        }
        let r = self.parse_fn_type_inner();
        self.leave_depth();
        r
    }

    fn parse_fn_type_inner(&mut self) -> PResult<TypeId> {
        let start = self.span_here();

        // Nullary `() -> T`: LL(2) — `(` immediately followed by `)`.
        if self.at(TokenKind::LParen) && self.peek2_kind() == TokenKind::RParen {
            self.bump(); // (
            self.bump(); // )
            self.expect(TokenKind::Arrow, "`->` in nullary function type")?;
            let ret = self.parse_fn_type()?;
            let throws = self.parse_throws()?;
            let end = self.ast.type_(ret).span;
            let span = start.to(end);
            return Ok(self.ast.push_type(Type {
                kind: TypeKind::Fn {
                    params: Vec::new(),
                    ret,
                    throws,
                },
                span,
            }));
        }

        let head = self.parse_app_type()?;
        if self.at(TokenKind::Arrow) {
            self.bump(); // ->
            let ret = self.parse_fn_type()?;
            let throws = self.parse_throws()?;
            let end = self.ast.type_(ret).span;
            let span = start.to(end);
            Ok(self.ast.push_type(Type {
                kind: TypeKind::Fn {
                    params: vec![head],
                    ret,
                    throws,
                },
                span,
            }))
        } else {
            Ok(head)
        }
    }

    /// grammar `Throws = "throws" Type` (binds to the nearest arrow).
    fn parse_throws(&mut self) -> PResult<Option<TypeId>> {
        if self.eat(TokenKind::Throws) {
            Ok(Some(self.parse_type()?))
        } else {
            Ok(None)
        }
    }

    /// grammar `AppType` — a dotted `Upper` path with optional `<...>`, or a
    /// `TypeAtom`.
    fn parse_app_type(&mut self) -> PResult<TypeId> {
        if self.at(TokenKind::Upper) {
            let start = self.span_here();
            let head = self.parse_upper_path();
            let mut end = head.last().unwrap().span;
            let mut args = Vec::new();
            if self.at(TokenKind::Lt) {
                let (parsed, close_end) = self.parse_type_args()?;
                args = parsed;
                // Extend the App span to cover the consumed closing `>`(s), so a
                // diagnostic on `A<B>` spans the whole application (not just up
                // through `B`).
                end = Span::new(self.file, start.start, close_end);
            }
            let span = start.to(end);
            Ok(self.ast.push_type(Type {
                kind: TypeKind::App { head, args },
                span,
            }))
        } else {
            self.parse_type_atom()
        }
    }

    /// grammar `TypeArgs = "<" Type ("," Type)* ">"`. Returns the parsed args
    /// and the source byte offset just past the closing `>` (so the caller's
    /// App/Ctor span can cover the consumed angle bracket(s)).
    fn parse_type_args(&mut self) -> PResult<(Vec<TypeId>, u32)> {
        self.expect(TokenKind::Lt, "`<`")?;
        let mut args = vec![self.parse_type()?];
        while self.eat(TokenKind::Comma) {
            // Allow trailing comma tolerance? Grammar has none; require a type.
            args.push(self.parse_type()?);
        }
        let close_end = self.eat_close_angle()?;
        Ok((args, close_end))
    }

    /// grammar `TypeAtom`.
    fn parse_type_atom(&mut self) -> PResult<TypeId> {
        let start = self.span_here();
        match self.peek_kind() {
            TokenKind::LParen => {
                self.bump(); // (
                let first = self.parse_type()?;
                if self.at(TokenKind::Comma) {
                    // TupleType: (A, B, ...)
                    let mut elems = vec![first];
                    while self.eat(TokenKind::Comma) {
                        if self.at(TokenKind::RParen) {
                            // Trailing comma disallowed in tuple types (grammar
                            // TupleType note): arity >= 2, no trailing comma.
                            self.err_here(
                                "trailing comma in tuple type: not a 1-tuple; \
                                 remove the comma or add an element",
                            );
                            break;
                        }
                        elems.push(self.parse_type()?);
                    }
                    let close = self.expect(TokenKind::RParen, "`)` to close tuple type")?;
                    let span = start.to(close.span);
                    Ok(self.ast.push_type(Type {
                        kind: TypeKind::Tuple(elems),
                        span,
                    }))
                } else {
                    // Parenthesized type `(T)`.
                    let close = self.expect(TokenKind::RParen, "`)` to close type")?;
                    // Re-span to include the parens.
                    let span = start.to(close.span);
                    let inner = self.ast.type_(first).clone();
                    Ok(self.ast.push_type(Type {
                        kind: inner.kind,
                        span,
                    }))
                }
            }
            TokenKind::LBrace => self.parse_record_type(),
            TokenKind::Ident => {
                let sym = self.cur_sym().unwrap();
                let span = self.span_here();
                self.bump();
                Ok(self.ast.push_type(Type {
                    kind: TypeKind::Var(sym),
                    span,
                }))
            }
            _ => {
                let e = self.err_here("expected a type");
                Err(e)
            }
        }
    }

    /// grammar `RecordType`.
    fn parse_record_type(&mut self) -> PResult<TypeId> {
        let start = self.expect(TokenKind::LBrace, "`{`")?.span;
        let mut fields = Vec::new();
        let mut row_tail = None;

        while !self.at(TokenKind::RBrace) && !self.at(TokenKind::Pipe) && !self.is_eof() {
            let fstart = self.span_here();
            let exported = self.eat(TokenKind::Export);
            let name = self.expect_ident("record field name")?;
            self.expect(TokenKind::Colon, "`:` after record field name")?;
            let ty = self.parse_type()?;
            let fspan = fstart.to(self.ast.type_(ty).span);
            fields.push(RecordTypeField {
                exported,
                name,
                ty,
                span: fspan,
            });
            if !self.eat(TokenKind::Comma) {
                break;
            }
        }

        if self.eat(TokenKind::Pipe) {
            // RowTail = "|" Ident
            row_tail = Some(self.expect_ident("row-tail type variable")?);
        }

        let end = self
            .expect(TokenKind::RBrace, "`}` to close record type")?
            .span;
        let span = start.to(end);
        Ok(self.ast.push_type(Type {
            kind: TypeKind::Record { fields, row_tail },
            span,
        }))
    }

    // ==================================================================
    // Patterns
    // ==================================================================

    /// grammar `Pattern`.
    ///
    /// Guarded by [`MAX_PARSE_DEPTH`]: nested variant/tuple/array/record
    /// patterns all re-enter here.
    pub fn parse_pattern(&mut self) -> PResult<PatId> {
        if self.enter_depth().is_err() {
            return Ok(self.error_pat());
        }
        let r = self.parse_pattern_inner();
        self.leave_depth();
        r
    }

    fn parse_pattern_inner(&mut self) -> PResult<PatId> {
        let start = self.span_here();
        match self.peek_kind() {
            TokenKind::Underscore => {
                self.bump();
                Ok(self.ast.push_pat(Pat {
                    kind: PatKind::Wildcard,
                    span: start,
                }))
            }
            TokenKind::Ident => {
                let sym = self.cur_sym().unwrap();
                self.bump();
                Ok(self.ast.push_pat(Pat {
                    kind: PatKind::Bind(sym),
                    span: start,
                }))
            }
            TokenKind::Upper => {
                let sym = self.cur_sym().unwrap();
                self.bump();
                let mut payload = Vec::new();
                let mut end = start;
                if self.at(TokenKind::LParen) {
                    self.bump(); // (
                    payload.push(self.parse_pattern()?);
                    while self.eat(TokenKind::Comma) {
                        if self.at(TokenKind::RParen) {
                            break;
                        }
                        payload.push(self.parse_pattern()?);
                    }
                    end = self
                        .expect(TokenKind::RParen, "`)` to close variant payload")?
                        .span;
                }
                let span = start.to(end);
                Ok(self.ast.push_pat(Pat {
                    kind: PatKind::Variant { name: sym, payload },
                    span,
                }))
            }
            TokenKind::LBrace => self.parse_record_pat(),
            TokenKind::LBracket => self.parse_array_pat(),
            TokenKind::LParen => self.parse_tuple_or_paren_pat(),
            _ if self.at_literal() => {
                let lit = self.parse_literal_pat()?;
                Ok(lit)
            }
            _ => {
                let e = self.err_here("expected a pattern");
                Err(e)
            }
        }
    }

    fn at_literal(&self) -> bool {
        matches!(
            self.peek_kind(),
            TokenKind::IntLit
                | TokenKind::NumberLit
                | TokenKind::StrLit
                | TokenKind::CharLit
                | TokenKind::True
                | TokenKind::False
        )
    }

    fn parse_literal_pat(&mut self) -> PResult<PatId> {
        let span = self.span_here();
        let lit = self.parse_simple_lit()?;
        Ok(self.ast.push_pat(Pat {
            kind: PatKind::Lit(lit),
            span,
        }))
    }

    /// grammar `RecordPat`.
    fn parse_record_pat(&mut self) -> PResult<PatId> {
        let start = self.expect(TokenKind::LBrace, "`{`")?.span;
        let mut fields = Vec::new();
        let mut has_rest = false;
        while !self.at(TokenKind::RBrace) && !self.is_eof() {
            if self.at(TokenKind::DotDot) {
                self.bump();
                has_rest = true;
                break;
            }
            let fstart = self.span_here();
            let name = self.expect_ident("record-pattern field name")?;
            let pat = if self.eat(TokenKind::Colon) {
                Some(self.parse_pattern()?)
            } else {
                None
            };
            let fspan = match pat {
                Some(p) => fstart.to(self.ast.pat(p).span),
                None => fstart,
            };
            fields.push(FieldPat {
                name,
                pat,
                span: fspan,
            });
            if !self.eat(TokenKind::Comma) {
                break;
            }
        }
        let end = self
            .expect(TokenKind::RBrace, "`}` to close record pattern")?
            .span;
        let span = start.to(end);
        Ok(self.ast.push_pat(Pat {
            kind: PatKind::Record { fields, has_rest },
            span,
        }))
    }

    /// grammar `ArrayPat`.
    fn parse_array_pat(&mut self) -> PResult<PatId> {
        let start = self.expect(TokenKind::LBracket, "`[`")?.span;
        let mut elems = Vec::new();
        let mut has_rest = false;
        while !self.at(TokenKind::RBracket) && !self.is_eof() {
            if self.at(TokenKind::DotDot) {
                self.bump();
                has_rest = true;
                break;
            }
            elems.push(self.parse_pattern()?);
            if !self.eat(TokenKind::Comma) {
                break;
            }
        }
        let end = self
            .expect(TokenKind::RBracket, "`]` to close array pattern")?
            .span;
        let span = start.to(end);
        Ok(self.ast.push_pat(Pat {
            kind: PatKind::Array { elems, has_rest },
            span,
        }))
    }

    /// grammar `TuplePat` (arity >= 2) or a parenthesized single pattern.
    fn parse_tuple_or_paren_pat(&mut self) -> PResult<PatId> {
        let start = self.expect(TokenKind::LParen, "`(`")?.span;
        let first = self.parse_pattern()?;
        if self.at(TokenKind::Comma) {
            let mut elems = vec![first];
            while self.eat(TokenKind::Comma) {
                if self.at(TokenKind::RParen) {
                    // Trailing comma disallowed in tuple patterns (grammar
                    // TupleType note): arity >= 2, no trailing comma.
                    self.err_here(
                        "trailing comma in tuple pattern: not a 1-tuple; \
                         remove the comma or add an element",
                    );
                    break;
                }
                elems.push(self.parse_pattern()?);
            }
            let end = self
                .expect(TokenKind::RParen, "`)` to close tuple pattern")?
                .span;
            let span = start.to(end);
            Ok(self.ast.push_pat(Pat {
                kind: PatKind::Tuple(elems),
                span,
            }))
        } else {
            // Parenthesized single pattern: return it, widening the span.
            let end = self.expect(TokenKind::RParen, "`)` to close pattern")?.span;
            let inner = self.ast.pat(first).clone();
            let span = start.to(end);
            Ok(self.ast.push_pat(Pat {
                kind: inner.kind,
                span,
            }))
        }
    }

    // ==================================================================
    // Expressions — the precedence tower
    // ==================================================================

    /// grammar `Expr = OpExpr`.
    ///
    /// Guarded by [`MAX_PARSE_DEPTH`]: this is the re-entry point for every
    /// nested expression form (parens, arrays, call args, interpolation, block
    /// bodies, …), so bounding it bounds the whole expression descent. On a
    /// depth breach we emit one diagnostic and return an `Error` node without
    /// recursing, then let the caller's normal recovery resynchronize.
    pub fn parse_expr(&mut self) -> PResult<ExprId> {
        if self.enter_depth().is_err() {
            return Ok(self.error_expr());
        }
        let r = self.parse_or_expr();
        self.leave_depth();
        r
    }

    /// The operator symbol of the current token when it may open (or continue) an
    /// `OpExpr` link: a user [`TokenKind::OpSym`] (carrying its interned symbol),
    /// or one of the seven operator-eligible structural tokens
    /// (`== != < <= > >= ++`, grammar revision 2026-07-08) whose glyph is
    /// interned on demand. Everything else yields `None`.
    ///
    /// The seven structural tokens are still lexed as their own kinds (`<`/`>`
    /// remain the generics delimiters; Gt-splitting is unchanged), but in
    /// expression position they enter the flat `OpExpr` chain as ordinary
    /// operator symbols, resolved through the fixities in scope like any user
    /// operator — std defines all seven (Eq / Ord / Semigroup).
    fn op_expr_sym(&self) -> Option<Symbol> {
        let tok = self.peek();
        match tok.kind {
            TokenKind::OpSym => Some(tok.sym.expect("OpSym carries a symbol")),
            TokenKind::EqEq => Some(self.interner.intern("==")),
            TokenKind::NotEq => Some(self.interner.intern("!=")),
            TokenKind::Lt => Some(self.interner.intern("<")),
            TokenKind::Le => Some(self.interner.intern("<=")),
            TokenKind::Gt => Some(self.interner.intern(">")),
            TokenKind::Ge => Some(self.interner.intern(">=")),
            TokenKind::PlusPlus => Some(self.interner.intern("++")),
            _ => None,
        }
    }

    /// grammar `OpExpr = AddExpr (OpSym AddExpr)*` — kept FLAT.
    ///
    /// The user-operator level sits BETWEEN `and`/`or` (looser) and arithmetic
    /// (tighter). It is a single flat [`ExprKind::OpChain`] over the seven
    /// operator-eligible structural tokens AND user `OpSym`s; the M2 fixity pass
    /// reassociates it per the fixities in scope. Line-continuation: a leading
    /// operator (structural or user) CONTINUES the previous line (pipeline
    /// style) — the loop deliberately does not break on `NEWLINE_BEFORE`, so all
    /// seven participate, exactly like `|>`.
    fn parse_op_expr(&mut self) -> PResult<ExprId> {
        let first = self.parse_add_expr()?;
        let Some(op) = self.op_expr_sym() else {
            return Ok(first);
        };
        let start = self.ast.expr(first).span;
        let mut rest = Vec::new();
        let mut op = Some(op);
        while let Some(sym) = op {
            let op_tok = self.bump();
            let rhs = self.parse_add_expr()?;
            rest.push(OpLink {
                op: sym,
                op_span: op_tok.span,
                rhs,
            });
            op = self.op_expr_sym();
        }
        let end = self.ast.expr(rest.last().unwrap().rhs).span;
        let span = start.to(end);
        Ok(self.ast.push_expr(Expr {
            kind: ExprKind::OpChain { first, rest },
            span,
        }))
    }

    /// A left-associative binary level. `next` parses the tighter level;
    /// `matches` maps the current token to a [`BinOp`] (and whether to accept
    /// it at this level).
    fn parse_binary_level(
        &mut self,
        next: fn(&mut Self) -> PResult<ExprId>,
        matches: fn(TokenKind) -> Option<BinOp>,
    ) -> PResult<ExprId> {
        let mut lhs = next(self)?;
        while let Some(op) = matches(self.peek_kind()) {
            // Line-continuation rule (grammar Expr note): a built-in binary
            // operator at the START of a new physical line does NOT continue the
            // previous expression — only a user `OpSym` does (pipeline style).
            // So `f(x)\n-g(y)` is `f(x)` then a new `-g(y)` statement, never a
            // subtraction. A trailing operator (`a +\n b`) still continues,
            // because THAT operator has no NEWLINE_BEFORE.
            if self.peek().flags.contains(TokenFlags::NEWLINE_BEFORE) {
                break;
            }
            self.bump();
            let rhs = next(self)?;
            let span = self.ast.expr(lhs).span.to(self.ast.expr(rhs).span);
            lhs = self.ast.push_expr(Expr {
                kind: ExprKind::Binary { op, lhs, rhs },
                span,
            });
        }
        Ok(lhs)
    }

    fn parse_or_expr(&mut self) -> PResult<ExprId> {
        self.parse_binary_level(Self::parse_and_expr, |k| match k {
            TokenKind::Or => Some(BinOp::Or),
            _ => None,
        })
    }

    fn parse_and_expr(&mut self) -> PResult<ExprId> {
        self.parse_binary_level(Self::parse_op_expr, |k| match k {
            TokenKind::And => Some(BinOp::And),
            _ => None,
        })
    }

    fn parse_add_expr(&mut self) -> PResult<ExprId> {
        self.parse_binary_level(Self::parse_mul_expr, |k| match k {
            TokenKind::Plus => Some(BinOp::Add),
            TokenKind::Minus => Some(BinOp::Sub),
            _ => None,
        })
    }

    fn parse_mul_expr(&mut self) -> PResult<ExprId> {
        self.parse_binary_level(Self::parse_unary_expr, |k| match k {
            TokenKind::Star => Some(BinOp::Mul),
            TokenKind::Slash => Some(BinOp::Div),
            TokenKind::Percent => Some(BinOp::Rem),
            _ => None,
        })
    }

    /// grammar `UnaryExpr = ("-" | "not")? PostfixExpr`.
    fn parse_unary_expr(&mut self) -> PResult<ExprId> {
        let start = self.span_here();
        let op = match self.peek_kind() {
            TokenKind::Minus => Some(UnOp::Neg),
            TokenKind::Not => Some(UnOp::Not),
            _ => None,
        };
        if let Some(op) = op {
            self.bump();
            // At most ONE prefix operator per operand (grammar `UnaryExpr`):
            // `- -x` / `not not x` are parse errors — parenthesize as `-(-x)`.
            // Only a prefix op DIRECTLY on another prefix op is rejected; a
            // binary minus whose operand happens to be a unary (`a - -b`) is
            // fine, because that unary is reached via the binary level, not
            // here. We still self-recurse (so the error path can consume the
            // inner operand and recover), guarded against stack overflow.
            let chained = matches!(self.peek_kind(), TokenKind::Minus | TokenKind::Not);
            if chained {
                let span = self.span_here();
                self.diags.push(
                    Diagnostic::new(
                        ErrCode::Parse,
                        span,
                        "at most one prefix operator per operand",
                    )
                    .help("parenthesize: `-(-x)` / `not (not x)`"),
                );
            }
            if self.enter_depth().is_err() {
                return Ok(self.error_expr());
            }
            let operand = self.parse_unary_expr();
            self.leave_depth();
            let operand = operand?;
            if chained {
                // Return an Error node so the malformed `- -x` does not silently
                // print as a valid double-negation, but keep the tree well-formed.
                return Ok(self.error_expr());
            }
            let span = start.to(self.ast.expr(operand).span);
            Ok(self.ast.push_expr(Expr {
                kind: ExprKind::Unary { op, operand },
                span,
            }))
        } else {
            self.parse_postfix_expr()
        }
    }

    /// grammar `PostfixExpr = PrimaryExpr Postfix*`.
    ///
    /// A postfix operator does NOT continue across a newline: Flint is
    /// newline-significant at statement level, so a `(`/`[`/`.`/`?`/`!` that
    /// begins a new physical line starts a new statement rather than extending
    /// the previous expression (`(try f(x)).g()?` on one line; a following
    /// `(try h(y))...` on the next line is its own statement).
    fn parse_postfix_expr(&mut self) -> PResult<ExprId> {
        let mut base = self.parse_primary_expr()?;
        loop {
            if self.peek().flags.contains(TokenFlags::NEWLINE_BEFORE) {
                break;
            }
            base = match self.peek_kind() {
                TokenKind::Question => {
                    self.bump();
                    let span = self.ast.expr(base).span.to(self.tokens[self.pos - 1].span);
                    self.ast.push_expr(Expr {
                        kind: ExprKind::Try(base),
                        span,
                    })
                }
                TokenKind::Bang => {
                    self.bump();
                    let span = self.ast.expr(base).span.to(self.tokens[self.pos - 1].span);
                    self.ast.push_expr(Expr {
                        kind: ExprKind::Unwrap(base),
                        span,
                    })
                }
                TokenKind::LParen => {
                    let (args, end) = self.parse_call_args()?;
                    let span = self.ast.expr(base).span.to(end);
                    self.ast.push_expr(Expr {
                        kind: ExprKind::Call { callee: base, args },
                        span,
                    })
                }
                TokenKind::Dot => {
                    self.bump();
                    let name = self.expect_ident("field name after `.`")?;
                    let span = self.ast.expr(base).span.to(self.tokens[self.pos - 1].span);
                    self.ast.push_expr(Expr {
                        kind: ExprKind::Field { base, name },
                        span,
                    })
                }
                TokenKind::LBracket => {
                    self.bump();
                    let index = self.parse_expr_allow_struct()?;
                    let end = self.expect(TokenKind::RBracket, "`]` to close index")?.span;
                    let span = self.ast.expr(base).span.to(end);
                    self.ast.push_expr(Expr {
                        kind: ExprKind::Index { base, index },
                        span,
                    })
                }
                _ => break,
            };
        }
        Ok(base)
    }

    /// Parse `( Args? )` for a call; returns the args and the closing-paren
    /// span. Struct literals are re-enabled inside the argument list.
    fn parse_call_args(&mut self) -> PResult<(Vec<ExprId>, Span)> {
        self.expect(TokenKind::LParen, "`(`")?;
        let mut args = Vec::new();
        if !self.at(TokenKind::RParen) {
            args.push(self.parse_expr_allow_struct()?);
            while self.eat(TokenKind::Comma) {
                if self.at(TokenKind::RParen) {
                    break;
                }
                args.push(self.parse_expr_allow_struct()?);
            }
        }
        let end = self.expect(TokenKind::RParen, "`)` to close call")?.span;
        Ok((args, end))
    }

    /// Parse an expression with `no_struct_literal` temporarily cleared (used
    /// inside parens/brackets/args, where `Upper { .. }` construction is again
    /// permitted — grammar: "Parenthesized construction re-allowed inside the
    /// header parens").
    fn parse_expr_allow_struct(&mut self) -> PResult<ExprId> {
        let saved = self.no_struct_literal;
        self.no_struct_literal = false;
        let r = self.parse_expr();
        self.no_struct_literal = saved;
        r
    }

    // ==================================================================
    // Primary expressions
    // ==================================================================

    /// grammar `PrimaryExpr`.
    fn parse_primary_expr(&mut self) -> PResult<ExprId> {
        let start = self.span_here();
        match self.peek_kind() {
            // Literals -----------------------------------------------------
            TokenKind::IntLit
            | TokenKind::NumberLit
            | TokenKind::StrLit
            | TokenKind::CharLit
            | TokenKind::True
            | TokenKind::False => {
                let lit = self.parse_simple_lit()?;
                Ok(self.ast.push_expr(Expr {
                    kind: ExprKind::Lit(lit),
                    span: start,
                }))
            }
            TokenKind::StrBegin => self.parse_interp_string(),
            TokenKind::TemplateStr => {
                // A backtick template with no interpolation: one literal run.
                let tok = self.bump();
                let parts = vec![StrPart::Str(self.slice_sym(tok.span))];
                Ok(self.ast.push_expr(Expr {
                    kind: ExprKind::Template(parts),
                    span: tok.span,
                }))
            }
            TokenKind::TemplateBegin => self.parse_template_string(),

            // Names --------------------------------------------------------
            TokenKind::Ident => {
                let sym = self.cur_sym().unwrap();
                self.bump();
                Ok(self.ast.push_expr(Expr {
                    kind: ExprKind::Ident(sym),
                    span: start,
                }))
            }
            TokenKind::Upper => self.parse_ctor_expr(),

            // Grouping / tuple / unit / arrow lambda -----------------------
            // JS arrow lambda (revision 2026-07-08): a `(` whose matching `)`
            // is followed by `=>` is a lambda parameter list, not a
            // parenthesized/tuple/unit expression (the TS cover grammar). The
            // one-token lookahead to the matching `)` keeps this decision LL.
            TokenKind::LParen if self.paren_is_arrow_lambda() => self.parse_arrow_lambda(),
            TokenKind::LParen => self.parse_paren_or_tuple_or_unit(),

            // Record literal, array ----------------------------------------
            TokenKind::LBrace => {
                let (fields, spread, end) = self.parse_record_body()?;
                let span = start.to(end);
                Ok(self.ast.push_expr(Expr {
                    kind: ExprKind::Record {
                        ctor: None,
                        fields,
                        spread,
                    },
                    span,
                }))
            }
            TokenKind::LBracket => self.parse_array_expr(),

            // Compound forms -----------------------------------------------
            TokenKind::If => self.parse_if_expr(),
            TokenKind::Match => self.parse_match_expr(),
            TokenKind::Do => self.parse_do_expr(),
            TokenKind::Pure => self.parse_pure_expr(),
            TokenKind::Try => self.parse_try_expr(),
            TokenKind::Await => {
                let (operand, span) = self.parse_await(start)?;
                Ok(self.ast.push_expr(Expr {
                    kind: ExprKind::Await(operand),
                    span,
                }))
            }
            TokenKind::Import => self.parse_dyn_import(),
            TokenKind::Pipe => self.parse_lambda(),
            // `||` lexes as an OpSym (M1). An empty-param lambda therefore
            // begins with OpSym("||"): special-case it here (documented choice).
            TokenKind::OpSym if self.cur_op_is("||") => self.parse_lambda_empty(),

            _ => {
                let e = self.err_here("expected an expression");
                Err(e)
            }
        }
    }

    fn cur_op_is(&self, s: &str) -> bool {
        self.cur_sym().map(|sy| self.text(sy)).as_deref() == Some(s)
    }

    /// grammar `Literal` minus interpolated strings.
    fn parse_simple_lit(&mut self) -> PResult<Lit> {
        let tok = self.peek();
        let lit = match tok.kind {
            TokenKind::IntLit => Lit::Int(self.slice_sym(tok.span)),
            TokenKind::NumberLit => Lit::Number(self.slice_sym(tok.span)),
            TokenKind::StrLit => Lit::Str(self.slice_sym(tok.span)),
            TokenKind::CharLit => Lit::Char(self.slice_sym(tok.span)),
            TokenKind::True => Lit::Bool(true),
            TokenKind::False => Lit::Bool(false),
            _ => return Err(self.err_here("expected a literal")),
        };
        self.bump();
        Ok(lit)
    }

    /// Intern the raw source text covered by `span` (used for literal tokens,
    /// which carry no symbol from the lexer). The interned symbol is faithful
    /// source text, so later passes and the test printer resolve it directly.
    fn slice_sym(&self, span: Span) -> Symbol {
        let (s, e) = (span.start as usize, span.end as usize);
        let text = self.src.get(s..e).unwrap_or("");
        self.interner.intern(text)
    }

    /// grammar `Upper ("." Upper)* TypeArgs? RecordExpr?` in expression
    /// position — a ctor reference, optionally with type args, optionally
    /// constructing a record (same-line rule + no_struct_literal mode).
    fn parse_ctor_expr(&mut self) -> PResult<ExprId> {
        let start = self.span_here();
        let path = self.parse_upper_path();
        let mut end = path.last().unwrap().span;

        let mut type_args = Vec::new();
        let mut type_args_end: Option<u32> = None;
        if self.at(TokenKind::Lt) {
            // `Upper <` in expression position ALWAYS commits to TypeArgs
            // (grammar PrimaryExpr note). If that commit then fails to parse a
            // well-formed `<...>`, the user most likely meant a comparison
            // against a bare constructor; point them at the parenthesized form.
            match self.parse_type_args() {
                Ok((args, close_end)) => {
                    type_args = args;
                    type_args_end = Some(close_end);
                }
                Err(e) => {
                    if let Some(last) = self.diags.last_mut() {
                        last.helps
                            .push("parenthesize to compare: `(Max) < count`".to_string());
                    }
                    return Err(e);
                }
            }
        }

        // Same-line RecordExpr rule: `Upper { .. }` only if the `{` is on the
        // same line (no NEWLINE_BEFORE) AND struct literals are enabled in this
        // context (not an if/match/for header).
        if self.at(TokenKind::LBrace)
            && !self.peek().flags.contains(TokenFlags::NEWLINE_BEFORE)
            && !self.no_struct_literal
        {
            let (fields, spread, rend) = self.parse_record_body()?;
            let span = start.to(rend);
            return Ok(self.ast.push_expr(Expr {
                kind: ExprKind::Record {
                    ctor: Some(path),
                    fields,
                    spread,
                },
                span,
            }));
        }

        if let Some(close_end) = type_args_end {
            // Cover the consumed closing `>`(s) in the Ctor span.
            end = Span::new(self.file, start.start, close_end);
        }
        let span = start.to(end);
        Ok(self.ast.push_expr(Expr {
            kind: ExprKind::Ctor { path, type_args },
            span,
        }))
    }

    /// A dotted `Upper` path, one or more segments.
    fn parse_upper_path(&mut self) -> Vec<PathSeg> {
        let mut path = Vec::new();
        let tok = self.bump(); // Upper (caller checked)
        path.push(PathSeg {
            name: tok.sym.expect("Upper carries a symbol"),
            span: tok.span,
        });
        while self.at(TokenKind::Dot) && self.peek2_kind() == TokenKind::Upper {
            self.bump(); // .
            let seg = self.bump(); // Upper
            path.push(PathSeg {
                name: seg.sym.expect("Upper carries a symbol"),
                span: seg.span,
            });
        }
        path
    }

    /// Parse a record literal/construction body `{ fields ..spread? }` from the
    /// `{`. Returns fields, optional spread, and the closing-brace span.
    fn parse_record_body(&mut self) -> PResult<(Vec<FieldInit>, Option<ExprId>, Span)> {
        self.expect(TokenKind::LBrace, "`{`")?;
        let mut fields = Vec::new();
        let mut spread = None;
        // Grammar `RecordExpr`: a functional-update spread is LEADING-ONLY and
        // there may be AT MOST ONE — `{ ..a, x: 1 }` is legal; `{ x: 1, ..a }`
        // (non-leading) and `{ ..a, ..b }` (duplicate) are parse errors.
        let mut seen_field = false;
        while !self.at(TokenKind::RBrace) && !self.is_eof() {
            if self.at(TokenKind::DotDot) {
                let span = self.span_here();
                self.bump();
                let e = self.parse_expr_allow_struct()?;
                if spread.is_some() {
                    self.err(span, "duplicate spread: a record may have at most one `..`");
                } else if seen_field {
                    self.err(
                        span,
                        "spread must come first: place `..` before the record fields",
                    );
                } else {
                    spread = Some(e);
                }
                if !self.eat(TokenKind::Comma) {
                    break;
                }
                continue;
            }
            seen_field = true;
            let fstart = self.span_here();
            let name = self.expect_ident("record field name")?;
            let value = if self.eat(TokenKind::Colon) {
                Some(self.parse_expr_allow_struct()?)
            } else {
                None
            };
            let fspan = match value {
                Some(v) => fstart.to(self.ast.expr(v).span),
                None => fstart,
            };
            fields.push(FieldInit {
                name,
                value,
                span: fspan,
            });
            if !self.eat(TokenKind::Comma) {
                break;
            }
        }
        let end = self.expect(TokenKind::RBrace, "`}` to close record")?.span;
        Ok((fields, spread, end))
    }

    /// grammar `"(" Expr ")"` / `TupleExpr` / `UnitLit`.
    fn parse_paren_or_tuple_or_unit(&mut self) -> PResult<ExprId> {
        let start = self.expect(TokenKind::LParen, "`(`")?.span;
        // Unit literal `()`.
        if self.at(TokenKind::RParen) {
            let end = self.bump().span;
            let span = start.to(end);
            return Ok(self.ast.push_expr(Expr {
                kind: ExprKind::Lit(Lit::Unit),
                span,
            }));
        }
        let first = self.parse_expr_allow_struct()?;
        if self.at(TokenKind::Comma) {
            let mut elems = vec![first];
            while self.eat(TokenKind::Comma) {
                if self.at(TokenKind::RParen) {
                    // Trailing comma: tuples require arity >= 2 and NO trailing
                    // comma (grammar TupleType note) — `(a,)` is not a 1-tuple.
                    self.err_here(
                        "trailing comma in tuple: not a 1-tuple; remove the comma or add an element",
                    );
                    break;
                }
                elems.push(self.parse_expr_allow_struct()?);
            }
            let end = self.expect(TokenKind::RParen, "`)` to close tuple")?.span;
            let span = start.to(end);
            Ok(self.ast.push_expr(Expr {
                kind: ExprKind::Tuple(elems),
                span,
            }))
        } else {
            let end = self
                .expect(TokenKind::RParen, "`)` to close parenthesized expression")?
                .span;
            let span = start.to(end);
            Ok(self.ast.push_expr(Expr {
                kind: ExprKind::Paren(first),
                span,
            }))
        }
    }

    /// grammar `ArrayExpr`.
    fn parse_array_expr(&mut self) -> PResult<ExprId> {
        let start = self.expect(TokenKind::LBracket, "`[`")?.span;
        let mut elems = Vec::new();
        if !self.at(TokenKind::RBracket) {
            elems.push(self.parse_expr_allow_struct()?);
            while self.eat(TokenKind::Comma) {
                if self.at(TokenKind::RBracket) {
                    break;
                }
                elems.push(self.parse_expr_allow_struct()?);
            }
        }
        let end = self.expect(TokenKind::RBracket, "`]` to close array")?.span;
        let span = start.to(end);
        Ok(self.ast.push_expr(Expr {
            kind: ExprKind::Array(elems),
            span,
        }))
    }

    /// grammar `IfExpr`. The condition is parsed in `no_struct_literal` mode so
    /// `if x { }` reads the `{` as the then-block.
    fn parse_if_expr(&mut self) -> PResult<ExprId> {
        let start = self.expect(TokenKind::If, "`if`")?.span;
        let cond = self.parse_header_expr()?;
        let then_block = self.parse_block()?;
        let mut end = then_block.span;
        let else_ = if self.eat(TokenKind::Else) {
            let e = if self.at(TokenKind::If) {
                self.parse_if_expr()?
            } else {
                let b = self.parse_block()?;
                let bspan = b.span;
                self.ast.push_expr(Expr {
                    kind: ExprKind::Block(b),
                    span: bspan,
                })
            };
            end = self.ast.expr(e).span;
            Some(e)
        } else {
            None
        };
        let span = start.to(end);
        Ok(self.ast.push_expr(Expr {
            kind: ExprKind::If {
                cond,
                then_block,
                else_,
            },
            span,
        }))
    }

    /// Parse a header expression (of `if`/`match`/`for..in`) with struct
    /// literals disabled.
    fn parse_header_expr(&mut self) -> PResult<ExprId> {
        let saved = self.no_struct_literal;
        self.no_struct_literal = true;
        let r = self.parse_expr();
        self.no_struct_literal = saved;
        r
    }

    /// grammar `MatchExpr` with `MatchArm+`.
    fn parse_match_expr(&mut self) -> PResult<ExprId> {
        let start = self.expect(TokenKind::Match, "`match`")?.span;
        let scrutinee = self.parse_header_expr()?;
        self.expect(TokenKind::LBrace, "`{` to open match arms")?;
        let mut arms = Vec::new();
        while !self.at(TokenKind::RBrace) && !self.is_eof() {
            let arm = self.parse_match_arm()?;
            arms.push(arm);
        }
        if arms.is_empty() {
            // A match must have at least one arm (grammar `MatchArm+`).
            self.err(start, "`match` expression has no arms");
        }
        let end = self.expect(TokenKind::RBrace, "`}` to close match")?.span;
        let span = start.to(end);
        Ok(self.ast.push_expr(Expr {
            kind: ExprKind::Match { scrutinee, arms },
            span,
        }))
    }

    /// grammar `MatchArm = Pattern ("if" Expr)? "=>" (Expr | Block) ","?`.
    fn parse_match_arm(&mut self) -> PResult<MatchArm> {
        let start = self.span_here();
        let pat = self.parse_pattern()?;
        let guard = if self.eat(TokenKind::If) {
            // The guard is a full expression; struct literals allowed here (it
            // is delimited by `=>`, not a following `{`).
            Some(self.parse_expr_allow_struct()?)
        } else {
            None
        };
        self.expect(TokenKind::FatArrow, "`=>` in match arm")?;
        let body = self.parse_arm_body()?;
        self.eat(TokenKind::Comma);
        let span = start.to(self.ast.expr(body).span);
        Ok(MatchArm {
            pat,
            guard,
            body,
            span,
        })
    }

    /// The `(Expr | Block)` on the right of `=>` (match arm) / else branch.
    fn parse_arm_body(&mut self) -> PResult<ExprId> {
        if self.at(TokenKind::LBrace) {
            let b = self.parse_block()?;
            let span = b.span;
            Ok(self.ast.push_expr(Expr {
                kind: ExprKind::Block(b),
                span,
            }))
        } else {
            self.parse_expr_allow_struct()
        }
    }

    /// grammar `DoExpr = "do" "{" DoStmt* Expr "}"`.
    fn parse_do_expr(&mut self) -> PResult<ExprId> {
        let start = self.expect(TokenKind::Do, "`do`")?.span;
        self.expect(TokenKind::LBrace, "`{` to open do block")?;
        let mut stmts = Vec::new();
        let mut trailing = None;

        while !self.at(TokenKind::RBrace) && !self.is_eof() {
            match self.parse_do_stmt() {
                Ok(DoItem::Stmt(s)) => stmts.push(s),
                Ok(DoItem::Trailing(e)) => {
                    trailing = Some(e);
                    break;
                }
                Err(_) => self.sync_to_line_leader(),
            }
        }

        let trailing = match trailing {
            Some(e) => e,
            None => {
                // A do block requires a trailing result expression.
                let e = self.err(start, "`do` block must end with a result expression");
                // Recover with an error node so the tree stays well-formed.
                let span = self.span_here();
                let placeholder = self.ast.push_expr(Expr {
                    kind: ExprKind::Error,
                    span,
                });
                let _ = e;
                placeholder
            }
        };

        let end = self
            .expect(TokenKind::RBrace, "`}` to close do block")?
            .span;
        let span = start.to(end);
        Ok(self.ast.push_expr(Expr {
            kind: ExprKind::Do { stmts, trailing },
            span,
        }))
    }

    /// Parse one do-block item. Dispatch (grammar note):
    /// - `let Pattern <- Expr` (bind) vs `let Pattern = Expr` (pure let):
    ///   decided at the `<-`/`=` token after the pattern;
    /// - `for` => ForStmt;
    /// - otherwise an expression, which becomes either a statement (if followed
    ///   by more) or the trailing result. We treat an expression as trailing
    ///   iff the next token after it closes the block (`}`); else it is an
    ///   `Expr` statement.
    fn parse_do_stmt(&mut self) -> PResult<DoItem> {
        match self.peek_kind() {
            TokenKind::Let => {
                let start = self.bump().span; // let
                let pat = self.parse_pattern()?;
                if self.eat(TokenKind::LArrow) {
                    let value = self.parse_expr()?;
                    let span = start.to(self.ast.expr(value).span);
                    self.expect_terminator();
                    Ok(DoItem::Stmt(DoStmt::Bind { pat, value, span }))
                } else if self.eat(TokenKind::Eq) {
                    let value = self.parse_expr()?;
                    let span = start.to(self.ast.expr(value).span);
                    self.expect_terminator();
                    Ok(DoItem::Stmt(DoStmt::Let { pat, value, span }))
                } else {
                    Err(self.err_here("expected `<-` or `=` in do-block let"))
                }
            }
            TokenKind::For => {
                let (pat, iter, body, span) = self.parse_for_common()?;
                Ok(DoItem::Stmt(DoStmt::For {
                    pat,
                    iter,
                    body,
                    span,
                }))
            }
            _ => {
                let e = self.parse_expr()?;
                if self.at(TokenKind::RBrace) {
                    Ok(DoItem::Trailing(e))
                } else {
                    self.expect_terminator();
                    Ok(DoItem::Stmt(DoStmt::Expr(e)))
                }
            }
        }
    }

    /// grammar `PureExpr = "pure" "(" Expr ")"`.
    fn parse_pure_expr(&mut self) -> PResult<ExprId> {
        let start = self.expect(TokenKind::Pure, "`pure`")?.span;
        self.expect(TokenKind::LParen, "`(` after `pure`")?;
        let inner = self.parse_expr_allow_struct()?;
        let end = self.expect(TokenKind::RParen, "`)` to close `pure`")?.span;
        let span = start.to(end);
        Ok(self.ast.push_expr(Expr {
            kind: ExprKind::Pure(inner),
            span,
        }))
    }

    /// grammar `TryExpr = "try" (AwaitExpr | TryOperand)`. `TryOperand` is a
    /// primary with await-style postfixes only (no trailing `?`/`!`).
    fn parse_try_expr(&mut self) -> PResult<ExprId> {
        let start = self.expect(TokenKind::Try, "`try`")?.span;
        // Dispatch (revision 2026-07-08): a `{` immediately after `try` commits
        // to the block-expression `TryCatchExpr`; anything else is the old
        // `TryExpr` operand form. One-token, LL(1).
        if self.at(TokenKind::LBrace) {
            return self.parse_try_catch(start);
        }
        // TryExpr = "try" (AwaitExpr | TryOperand). The operand is either a
        // full `await ...` expression or a primary with await-style postfixes
        // (no trailing `?`/`!`). Either way, a trailing `?`/`!` after the whole
        // `try ...` is picked up by the enclosing PostfixExpr.
        let operand = if self.at(TokenKind::Await) {
            let awstart = self.span_here();
            let (aw_operand, aw_span) = self.parse_await(awstart)?;
            self.ast.push_expr(Expr {
                kind: ExprKind::Await(aw_operand),
                span: aw_span,
            })
        } else {
            self.parse_try_operand(start)?
        };
        let span = start.to(self.ast.expr(operand).span);
        Ok(self.ast.push_expr(Expr {
            kind: ExprKind::TryExpr(operand),
            span,
        }))
    }

    /// grammar `TryCatchExpr = "try" Block "catch" "(" Ident ":" Type ")" Block`
    /// (revision 2026-07-08). The leading `try` has already been consumed; the
    /// caller committed to this form on seeing `{`.
    fn parse_try_catch(&mut self, start: Span) -> PResult<ExprId> {
        let try_block = self.parse_block()?;
        self.expect(TokenKind::Catch, "`catch` after the `try` block")?;
        self.expect(TokenKind::LParen, "`(` to open the catch binder")?;
        let binder = self.expect_ident("the catch binder name")?;
        self.expect(TokenKind::Colon, "`:` before the catch error type")?;
        let catch_ty = self.parse_type()?;
        self.expect(TokenKind::RParen, "`)` to close the catch binder")?;
        let catch_block = self.parse_block()?;
        let span = start.to(catch_block.span);
        Ok(self.ast.push_expr(Expr {
            kind: ExprKind::TryCatch {
                try_block,
                binder,
                catch_ty,
                catch_block,
            },
            span,
        }))
    }

    /// grammar `TryOperand = PrimaryExpr AwaitPostfix*` (no `?`/`!`).
    fn parse_try_operand(&mut self, _start: Span) -> PResult<ExprId> {
        let base = self.parse_primary_expr()?;
        self.parse_await_postfixes(base)
    }

    /// grammar `AwaitExpr = "await" AwaitOperand`, where
    /// `AwaitOperand = PrimaryExpr AwaitPostfix*` and `AwaitPostfix` excludes
    /// `?`/`!`. Returns the operand id and the full `await ...` span.
    fn parse_await(&mut self, start: Span) -> PResult<(ExprId, Span)> {
        self.expect(TokenKind::Await, "`await`")?;
        let base = self.parse_primary_expr()?;
        let operand = self.parse_await_postfixes(base)?;
        let span = start.to(self.ast.expr(operand).span);
        Ok((operand, span))
    }

    /// grammar `AwaitPostfix = "(" Args? ")" | "." Ident | "[" Expr "]"` —
    /// call/field/index only, NOT `?`/`!` (those are picked up by the enclosing
    /// PostfixExpr, giving `(await f(x))?`).
    fn parse_await_postfixes(&mut self, mut base: ExprId) -> PResult<ExprId> {
        loop {
            if self.peek().flags.contains(TokenFlags::NEWLINE_BEFORE) {
                break;
            }
            base = match self.peek_kind() {
                TokenKind::LParen => {
                    let (args, end) = self.parse_call_args()?;
                    let span = self.ast.expr(base).span.to(end);
                    self.ast.push_expr(Expr {
                        kind: ExprKind::Call { callee: base, args },
                        span,
                    })
                }
                TokenKind::Dot => {
                    self.bump();
                    let name = self.expect_ident("field name after `.`")?;
                    let span = self.ast.expr(base).span.to(self.tokens[self.pos - 1].span);
                    self.ast.push_expr(Expr {
                        kind: ExprKind::Field { base, name },
                        span,
                    })
                }
                TokenKind::LBracket => {
                    self.bump();
                    let index = self.parse_expr_allow_struct()?;
                    let end = self.expect(TokenKind::RBracket, "`]` to close index")?.span;
                    let span = self.ast.expr(base).span.to(end);
                    self.ast.push_expr(Expr {
                        kind: ExprKind::Index { base, index },
                        span,
                    })
                }
                _ => break,
            };
        }
        Ok(base)
    }

    /// grammar `DynImportExpr = "import" "(" ModulePath ")"`.
    fn parse_dyn_import(&mut self) -> PResult<ExprId> {
        let start = self.expect(TokenKind::Import, "`import`")?.span;
        self.expect(TokenKind::LParen, "`(` after `import`")?;
        if !self.at(TokenKind::Upper) {
            return Err(self.err_here("expected a module path in `import(...)`"));
        }
        let path = self.parse_upper_path();
        let end = self
            .expect(TokenKind::RParen, "`)` to close `import(...)`")?
            .span;
        let span = start.to(end);
        Ok(self.ast.push_expr(Expr {
            kind: ExprKind::DynImport(path),
            span,
        }))
    }

    /// grammar `LambdaExpr = "|" LambdaParams? "|" (Expr | Block)`.
    fn parse_lambda(&mut self) -> PResult<ExprId> {
        let start = self.expect(TokenKind::Pipe, "`|`")?.span;
        let mut params = Vec::new();
        if !self.at(TokenKind::Pipe) {
            params.push(self.parse_lambda_param()?);
            while self.eat(TokenKind::Comma) {
                params.push(self.parse_lambda_param()?);
            }
        }
        self.expect(TokenKind::Pipe, "`|` to close lambda params")?;
        self.parse_lambda_body(start, params)
    }

    /// Scan from a `(` at the cursor to its matching `)`, returning whether that
    /// `)` is immediately followed by `=>` — the cover-grammar signal that the
    /// paren group is a lambda parameter list (grammar `LambdaExpr`,
    /// revision 2026-07-08). Only `()`/`[]`/`{}` nesting affects the balance;
    /// `<`/`>` never do (they are comparison ops / type delimiters, not
    /// structural to paren matching). This is pure lookahead — no tokens are
    /// consumed and no diagnostics are emitted.
    fn paren_is_arrow_lambda(&self) -> bool {
        debug_assert!(self.at(TokenKind::LParen));
        let mut depth: i32 = 0;
        let mut i = self.pos;
        while i < self.tokens.len() {
            match self.tokens[i].kind {
                TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace => depth += 1,
                TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace => {
                    depth -= 1;
                    if depth == 0 {
                        return self.tokens.get(i + 1).map_or(TokenKind::Eof, |t| t.kind)
                            == TokenKind::FatArrow;
                    }
                }
                TokenKind::Eof => return false,
                _ => {}
            }
            i += 1;
        }
        false
    }

    /// grammar `LambdaExpr = "(" LambdaParams? ")" "=>" (Expr | Block)` — the JS
    /// arrow form (revision 2026-07-08). The caller has already confirmed via
    /// [`Self::paren_is_arrow_lambda`] that a `=>` follows the matching `)`, so
    /// the paren group is parsed directly as a parameter list (each element an
    /// `Ident`/`_` with an optional `: Type` — [`Self::parse_lambda_param`]
    /// gives a targeted error otherwise). Reuses the existing lambda AST node.
    fn parse_arrow_lambda(&mut self) -> PResult<ExprId> {
        let start = self.expect(TokenKind::LParen, "`(`")?.span;
        let mut params = Vec::new();
        if !self.at(TokenKind::RParen) {
            params.push(self.parse_lambda_param()?);
            while self.eat(TokenKind::Comma) {
                // A trailing comma before `)` is not a parameter.
                if self.at(TokenKind::RParen) {
                    break;
                }
                params.push(self.parse_lambda_param()?);
            }
        }
        self.expect(TokenKind::RParen, "`)` to close lambda parameters")?;
        self.expect(TokenKind::FatArrow, "`=>` in lambda")?;
        self.parse_lambda_body(start, params)
    }

    /// The empty-param lambda `|| body`: the `||` lexed as a single OpSym, so
    /// we consume that OpSym in place of the two `|` delimiters (documented
    /// choice — see module docs / grammar Lambda note).
    fn parse_lambda_empty(&mut self) -> PResult<ExprId> {
        let start = self.bump().span; // consume OpSym("||")
        self.parse_lambda_body(start, Vec::new())
    }

    fn parse_lambda_body(&mut self, start: Span, params: Vec<LambdaParam>) -> PResult<ExprId> {
        let body = if self.at(TokenKind::LBrace) {
            let b = self.parse_block()?;
            let span = b.span;
            self.ast.push_expr(Expr {
                kind: ExprKind::Block(b),
                span,
            })
        } else {
            self.parse_expr()?
        };
        let span = start.to(self.ast.expr(body).span);
        Ok(self.ast.push_expr(Expr {
            kind: ExprKind::Lambda { params, body },
            span,
        }))
    }

    /// grammar `LambdaParam = (Ident | "_") (":" Type)?`.
    fn parse_lambda_param(&mut self) -> PResult<LambdaParam> {
        let start = self.span_here();
        let name = match self.peek_kind() {
            TokenKind::Underscore => {
                self.bump();
                None
            }
            TokenKind::Ident => {
                let s = self.cur_sym().unwrap();
                self.bump();
                Some(s)
            }
            _ => return Err(self.err_here("expected a lambda parameter")),
        };
        let ty = if self.eat(TokenKind::Colon) {
            Some(self.parse_type()?)
        } else {
            None
        };
        let end = match ty {
            Some(t) => self.ast.type_(t).span,
            None => start,
        };
        Ok(LambdaParam {
            name,
            ty,
            span: start.to(end),
        })
    }

    /// grammar interpolated `StringLit`: `StrBegin (expr StrMid)* expr StrEnd`.
    fn parse_interp_string(&mut self) -> PResult<ExprId> {
        let start = self.span_here();
        let mut parts = Vec::new();

        let begin = self.bump(); // StrBegin
        parts.push(StrPart::Str(self.slice_sym(begin.span)));

        loop {
            // An interpolation expression follows a StrBegin/StrMid.
            let e = self.parse_expr_allow_struct()?;
            parts.push(StrPart::Expr(e));
            match self.peek_kind() {
                TokenKind::StrMid => {
                    let mid = self.bump();
                    parts.push(StrPart::Str(self.slice_sym(mid.span)));
                }
                TokenKind::StrEnd => {
                    let end = self.bump();
                    parts.push(StrPart::Str(self.slice_sym(end.span)));
                    let span = start.to(end.span);
                    return Ok(self.ast.push_expr(Expr {
                        kind: ExprKind::InterpStr(parts),
                        span,
                    }));
                }
                _ => {
                    return Err(
                        self.err_here("expected string continuation or end of interpolation")
                    );
                }
            }
        }
    }

    /// grammar interpolated `TemplateLit`:
    /// `TemplateBegin (expr TemplateMid)* expr TemplateEnd`.
    fn parse_template_string(&mut self) -> PResult<ExprId> {
        let start = self.span_here();
        let mut parts = Vec::new();

        let begin = self.bump(); // TemplateBegin
        parts.push(StrPart::Str(self.slice_sym(begin.span)));

        loop {
            let e = self.parse_expr_allow_struct()?;
            parts.push(StrPart::Expr(e));
            match self.peek_kind() {
                TokenKind::TemplateMid => {
                    let mid = self.bump();
                    parts.push(StrPart::Str(self.slice_sym(mid.span)));
                }
                TokenKind::TemplateEnd => {
                    let end = self.bump();
                    parts.push(StrPart::Str(self.slice_sym(end.span)));
                    let span = start.to(end.span);
                    return Ok(self.ast.push_expr(Expr {
                        kind: ExprKind::Template(parts),
                        span,
                    }));
                }
                _ => {
                    return Err(
                        self.err_here("expected template continuation or end of interpolation")
                    );
                }
            }
        }
    }

    // ==================================================================
    // Statements & blocks
    // ==================================================================

    /// grammar `Block = "{" Statement* Expr? "}"`.
    pub fn parse_block(&mut self) -> PResult<Block> {
        let start = self.expect(TokenKind::LBrace, "`{` to open block")?.span;
        let mut stmts = Vec::new();
        let mut trailing = None;

        while !self.at(TokenKind::RBrace) && !self.is_eof() {
            match self.parse_stmt() {
                Ok(StmtItem::Stmt(s)) => stmts.push(s),
                Ok(StmtItem::Trailing(e)) => {
                    trailing = Some(e);
                    break;
                }
                Err(_) => self.sync_to_line_leader(),
            }
        }

        let end = self.expect(TokenKind::RBrace, "`}` to close block")?.span;
        let span = start.to(end);
        Ok(Block {
            stmts,
            trailing,
            span,
        })
    }

    /// grammar `Statement`. An expression is the trailing value iff it is
    /// immediately followed by the block's closing `}`.
    fn parse_stmt(&mut self) -> PResult<StmtItem> {
        match self.peek_kind() {
            TokenKind::Let => {
                let start = self.bump().span;
                let pat = self.parse_pattern()?;
                let ty = if self.eat(TokenKind::Colon) {
                    Some(self.parse_type()?)
                } else {
                    None
                };
                self.expect(TokenKind::Eq, "`=` in let binding")?;
                let value = self.parse_expr()?;
                let span = start.to(self.ast.expr(value).span);
                self.expect_terminator();
                Ok(StmtItem::Stmt(Stmt::Let {
                    pat,
                    ty,
                    value,
                    span,
                }))
            }
            TokenKind::For => {
                let (pat, iter, body, span) = self.parse_for_common()?;
                Ok(StmtItem::Stmt(Stmt::For {
                    pat,
                    iter,
                    body,
                    span,
                }))
            }
            TokenKind::Return => {
                let start = self.bump().span;
                let value = if self.at_terminator() {
                    None
                } else {
                    Some(self.parse_expr()?)
                };
                let span = match value {
                    Some(v) => start.to(self.ast.expr(v).span),
                    None => start,
                };
                self.expect_terminator();
                Ok(StmtItem::Stmt(Stmt::Return { value, span }))
            }
            _ => {
                let e = self.parse_expr()?;
                if self.at(TokenKind::RBrace) {
                    Ok(StmtItem::Trailing(e))
                } else {
                    self.expect_terminator();
                    Ok(StmtItem::Stmt(Stmt::Expr(e)))
                }
            }
        }
    }

    /// grammar `ForStmt = "for" Pattern "in" Expr Block`. The iterable is
    /// parsed in `no_struct_literal` mode (header rule).
    fn parse_for_common(&mut self) -> PResult<(PatId, ExprId, Block, Span)> {
        let start = self.expect(TokenKind::For, "`for`")?.span;
        let pat = self.parse_pattern()?;
        self.expect(TokenKind::In, "`in` in for-loop")?;
        let iter = self.parse_header_expr()?;
        let body = self.parse_block()?;
        let span = start.to(body.span);
        Ok((pat, iter, body, span))
    }

    // ------------------------------------------------------------------
    // Small helpers
    // ------------------------------------------------------------------

    fn expect_ident(&mut self, what: &str) -> PResult<Symbol> {
        if self.at(TokenKind::Ident) {
            Ok(self.bump().sym.expect("Ident carries a symbol"))
        } else {
            let found = self.peek_kind().name();
            Err(self.err_here(format!("expected {what}, found `{found}`")))
        }
    }

    fn expect_upper(&mut self, what: &str) -> PResult<(Symbol, Span)> {
        if self.at(TokenKind::Upper) {
            let t = self.bump();
            Ok((t.sym.expect("Upper carries a symbol"), t.span))
        } else {
            let found = self.peek_kind().name();
            Err(self.err_here(format!("expected {what}, found `{found}`")))
        }
    }

    /// Whether the current token is the contextual keyword `text` (an `Ident`
    /// whose text matches). Used for `from` / `with`.
    fn at_contextual(&self, text: &str) -> bool {
        self.at(TokenKind::Ident) && self.cur_sym().map(|s| self.text(s)).as_deref() == Some(text)
    }

    // ==================================================================
    // Declarations, imports, modules (slice B)
    // ==================================================================

    /// Parse a whole module file (grammar `Module`). Errors are recovered at
    /// declaration granularity: following declarations still parse.
    pub fn parse_file(&mut self) -> File {
        // Module header: `module ModulePath Newline+`.
        let header_start = self.span_here();
        let (module_path, module_span) = if self.eat(TokenKind::Module) {
            match self.parse_module_path() {
                Ok(path) => {
                    let end = path.last().map(|s| s.span).unwrap_or(header_start);
                    // The module header is `Newline+`-terminated (grammar
                    // `Module`): `module A import B` on ONE line is E-PARSE.
                    self.expect_terminator();
                    (path, header_start.to(end))
                }
                Err(_) => {
                    self.sync_to_line_leader();
                    (Vec::new(), header_start)
                }
            }
        } else {
            self.err_here("expected `module` header at start of file");
            (Vec::new(), header_start)
        };

        // Imports come before declarations (grammar: `Import* Declaration*`).
        let mut imports = Vec::new();
        while self.at(TokenKind::Import) && self.peek2_kind() != TokenKind::LParen {
            match self.parse_import() {
                Ok(imp) => imports.push(imp),
                Err(_) => self.sync_to_line_leader(),
            }
        }

        let mut decls = Vec::new();
        while !self.is_eof() {
            // A stray top-level `}` has no enclosing block to consume it;
            // `sync_to_line_leader` deliberately stops BEFORE a `}`, so skip it
            // here to guarantee forward progress (avoids an infinite loop on a
            // dangling closer at file scope).
            if self.at(TokenKind::RBrace) {
                self.err_here("unexpected `}` at top level");
                self.bump();
                continue;
            }
            match self.parse_declaration() {
                Ok(d) => decls.push(d),
                Err(_) => self.sync_to_line_leader(),
            }
        }

        File {
            module_path,
            module_span,
            imports,
            decls,
        }
    }

    /// grammar `ModulePath = Upper ("." Upper)*`.
    fn parse_module_path(&mut self) -> PResult<Vec<PathSeg>> {
        if !self.at(TokenKind::Upper) {
            return Err(self.err_here("expected a module path (`Upper.Upper`)"));
        }
        Ok(self.parse_upper_path())
    }

    /// grammar `Import`.
    fn parse_import(&mut self) -> PResult<Import> {
        let start = self.expect(TokenKind::Import, "`import`")?.span;
        let path = self.parse_module_path()?;
        let mut end = path.last().unwrap().span;

        let tail = if self.at(TokenKind::As) {
            self.bump();
            let (alias, aspan) = self.expect_upper("namespace alias after `as`")?;
            end = aspan;
            Some(ImportTail::Alias(alias))
        } else if self.at(TokenKind::LParen) {
            self.bump();
            let mut items = Vec::new();
            items.push(self.parse_import_item()?);
            while self.eat(TokenKind::Comma) {
                if self.at(TokenKind::RParen) {
                    break;
                }
                items.push(self.parse_import_item()?);
            }
            end = self
                .expect(TokenKind::RParen, "`)` to close import list")?
                .span;
            Some(ImportTail::Items(items))
        } else {
            None
        };

        // Optional `with { key: "str", .. }` attrs (contextual `with`).
        let mut attrs = Vec::new();
        if self.at_contextual("with") {
            self.bump(); // with
            self.expect(TokenKind::LBrace, "`{` after `with`")?;
            attrs.push(self.parse_import_attr()?);
            while self.eat(TokenKind::Comma) {
                if self.at(TokenKind::RBrace) {
                    break;
                }
                attrs.push(self.parse_import_attr()?);
            }
            end = self
                .expect(TokenKind::RBrace, "`}` to close import attributes")?
                .span;
        }

        self.expect_terminator();
        Ok(Import {
            path,
            tail,
            attrs,
            span: start.to(end),
        })
    }

    /// grammar `ImportItem = (Ident | Upper) ("as" (Ident | Upper))?`.
    fn parse_import_item(&mut self) -> PResult<ImportItem> {
        let start = self.span_here();
        let name = self.expect_ident_or_upper("an imported item name")?;
        let mut end = start;
        let alias = if self.eat(TokenKind::As) {
            let a = self.span_here();
            let alias = self.expect_ident_or_upper("a rename after `as`")?;
            end = a;
            Some(alias)
        } else {
            None
        };
        Ok(ImportItem {
            name,
            alias,
            span: start.to(end),
        })
    }

    /// grammar `AttrItem = Ident ":" StringLit`. The value must be a string
    /// literal (E-PARSE otherwise).
    fn parse_import_attr(&mut self) -> PResult<ImportAttr> {
        let start = self.span_here();
        // The grammar's `AttrItem` key is an `Ident`, but the canonical asset
        // attribute key is `type` (a reserved word); accept it here by slicing
        // the keyword's source text as the key symbol.
        let key = if self.at(TokenKind::Type) {
            let t = self.bump();
            self.slice_sym(t.span)
        } else {
            self.expect_ident("an attribute key")?
        };
        self.expect(TokenKind::Colon, "`:` after attribute key")?;
        if !self.at(TokenKind::StrLit) {
            return Err(self.err_here("import attribute value must be a string literal"));
        }
        let vtok = self.bump();
        let value = self.slice_sym(vtok.span);
        Ok(ImportAttr {
            key,
            value,
            span: start.to(vtok.span),
        })
    }

    fn expect_ident_or_upper(&mut self, what: &str) -> PResult<Symbol> {
        match self.peek_kind() {
            TokenKind::Ident | TokenKind::Upper => {
                Ok(self.bump().sym.expect("Ident/Upper carries a symbol"))
            }
            _ => {
                let found = self.peek_kind().name();
                Err(self.err_here(format!("expected {what}, found `{found}`")))
            }
        }
    }

    /// grammar `Declaration = ExportDecl | Visibility? DeclBody`. Returns the
    /// [`DeclId`] of the parsed declaration.
    fn parse_declaration(&mut self) -> PResult<DeclId> {
        let start = self.span_here();

        // `export` dispatch (LL(2)): `{`/`*` => re-export; else exported body.
        if self.at(TokenKind::Export) {
            match self.peek2_kind() {
                TokenKind::LBrace | TokenKind::Star => {
                    self.bump(); // export
                    let re = self.parse_re_export(start)?;
                    let span = re.span;
                    return Ok(self.ast.push_decl(Decl {
                        kind: DeclKind::ReExport(re),
                        exported: false,
                        span,
                    }));
                }
                _ => {
                    self.bump(); // export
                    let kind = self.parse_decl_body()?;
                    let span = start.to(self.prev_span());
                    return Ok(self.ast.push_decl(Decl {
                        kind,
                        exported: true,
                        span,
                    }));
                }
            }
        }

        let kind = self.parse_decl_body()?;
        let span = start.to(self.prev_span());
        Ok(self.ast.push_decl(Decl {
            kind,
            exported: false,
            span,
        }))
    }

    /// The span of the most recently consumed token (for declaration end
    /// spans). Falls back to the current span at position 0.
    fn prev_span(&self) -> Span {
        if self.pos == 0 {
            self.span_here()
        } else {
            self.tokens[self.pos - 1].span
        }
    }

    /// grammar `DeclBody` — one-token dispatch on the declaration leader.
    fn parse_decl_body(&mut self) -> PResult<DeclKind> {
        match self.peek_kind() {
            TokenKind::Type => self.parse_type_or_record_decl(),
            TokenKind::Enum => self.parse_enum_decl(),
            TokenKind::Trait => self.parse_trait_decl(),
            TokenKind::Impl => self.parse_impl_decl(),
            TokenKind::Async | TokenKind::Function => {
                let f = self.parse_fn_decl()?;
                Ok(DeclKind::Fn(f))
            }
            TokenKind::Let => self.parse_let_decl(),
            TokenKind::Foreign => self.parse_foreign_decl(),
            TokenKind::Derive => self.parse_derive_decl(),
            TokenKind::Infixl | TokenKind::Infixr | TokenKind::Infix => self.parse_fixity_decl(),
            TokenKind::Module => self.parse_module_block(),
            _ => {
                let found = self.peek_kind().name();
                Err(self.err_here(format!("expected a declaration, found `{found}`")))
            }
        }
    }

    /// grammar `TypeAlias` / `RecordDecl` — both begin `type Upper Generics? =`;
    /// the RHS decides (a `{`-led `RecordType` => RecordDecl).
    fn parse_type_or_record_decl(&mut self) -> PResult<DeclKind> {
        let type_kw = self.expect(TokenKind::Type, "`type`")?.span;
        let (name, _) = self.expect_upper("a type name")?;
        let generics = self.parse_generics()?;
        // Interface abstract type: `type Name<G>` with no `= Body` is an opaque
        // (name + kind + arity only) type. Represent it as an empty record body
        // so the interface deriver renders it identically (no exported field =>
        // abstract).
        if self.interface_mode && !self.at(TokenKind::Eq) {
            self.expect_terminator();
            let body = self.ast.push_type(Type {
                kind: TypeKind::Record {
                    fields: Vec::new(),
                    row_tail: None,
                },
                span: type_kw,
            });
            return Ok(DeclKind::Record {
                name,
                generics,
                body,
            });
        }
        self.expect(TokenKind::Eq, "`=` in type declaration")?;
        if self.at(TokenKind::LBrace) {
            let body = self.parse_record_type()?;
            self.expect_terminator();
            Ok(DeclKind::Record {
                name,
                generics,
                body,
            })
        } else {
            let ty = self.parse_type()?;
            self.expect_terminator();
            Ok(DeclKind::TypeAlias { name, generics, ty })
        }
    }

    /// grammar `EnumDecl`.
    fn parse_enum_decl(&mut self) -> PResult<DeclKind> {
        self.expect(TokenKind::Enum, "`enum`")?;
        let (name, _) = self.expect_upper("an enum name")?;
        let generics = self.parse_generics()?;
        // Interface abstract enum: `enum Name<G>` with no `{ .. }` is opaque
        // (name + kind + arity only) — no constructible/matchable variants.
        if self.interface_mode && !self.at(TokenKind::LBrace) {
            self.expect_terminator();
            return Ok(DeclKind::Enum {
                name,
                generics,
                variants: Vec::new(),
            });
        }
        self.expect(TokenKind::LBrace, "`{` to open enum body")?;
        let mut variants = Vec::new();
        while !self.at(TokenKind::RBrace) && !self.is_eof() {
            variants.push(self.parse_variant()?);
            if !self.eat(TokenKind::Comma) {
                break;
            }
        }
        self.expect(TokenKind::RBrace, "`}` to close enum body")?;
        self.expect_terminator();
        Ok(DeclKind::Enum {
            name,
            generics,
            variants,
        })
    }

    /// grammar `Variant = "export"? Upper VariantPayload?`.
    fn parse_variant(&mut self) -> PResult<Variant> {
        let start = self.span_here();
        let exported = self.eat(TokenKind::Export);
        let (name, nspan) = self.expect_upper("a variant name")?;
        let mut end = nspan;
        let payload = if self.at(TokenKind::LParen) {
            self.bump();
            let mut tys = vec![self.parse_type()?];
            while self.eat(TokenKind::Comma) {
                if self.at(TokenKind::RParen) {
                    break;
                }
                tys.push(self.parse_type()?);
            }
            end = self
                .expect(TokenKind::RParen, "`)` to close variant payload")?
                .span;
            VariantPayload::Tuple(tys)
        } else if self.at(TokenKind::LBrace) {
            let rec = self.parse_record_type()?;
            end = self.ast.type_(rec).span;
            VariantPayload::Record(rec)
        } else {
            VariantPayload::None
        };
        Ok(Variant {
            exported,
            name,
            payload,
            span: start.to(end),
        })
    }

    /// grammar `TraitDecl`.
    fn parse_trait_decl(&mut self) -> PResult<DeclKind> {
        self.expect(TokenKind::Trait, "`trait`")?;
        let (name, _) = self.expect_upper("a trait name")?;
        let generics = self.parse_trait_generics()?;
        self.expect(TokenKind::LBrace, "`{` to open trait body")?;
        let mut items = Vec::new();
        while !self.at(TokenKind::RBrace) && !self.is_eof() {
            match self.parse_trait_item() {
                Ok(it) => items.push(it),
                Err(_) => self.sync_to_line_leader(),
            }
        }
        self.expect(TokenKind::RBrace, "`}` to close trait body")?;
        self.expect_terminator();
        Ok(DeclKind::Trait {
            name,
            generics,
            items,
        })
    }

    /// grammar `TraitItem`.
    fn parse_trait_item(&mut self) -> PResult<TraitItem> {
        let start = self.span_here();
        self.expect(TokenKind::Function, "`function` in trait item")?;
        let name = self.parse_method_name()?;
        let generics = self.parse_generics()?;
        let params = self.parse_params()?;
        self.expect(TokenKind::Arrow, "`->` before return type")?;
        let ret = self.parse_type()?;
        let throws = self.parse_throws()?;
        // Optional default body: a block or `= Expr`.
        let default = if self.at(TokenKind::LBrace) {
            let b = self.parse_block()?;
            let span = b.span;
            Some(self.ast.push_expr(Expr {
                kind: ExprKind::Block(b),
                span,
            }))
        } else if self.eat(TokenKind::Eq) {
            Some(self.parse_expr()?)
        } else {
            None
        };
        self.expect_terminator();
        Ok(TraitItem {
            name,
            generics,
            params,
            ret,
            throws,
            default,
            span: start.to(self.prev_span()),
        })
    }

    /// grammar `ImplDecl`. Parses the nominal-head target, raising
    /// E-COHERENCE-HEAD for a non-nominal target and E-KIND-NEST for a `_`
    /// nested inside a type argument, both at PARSE time (grammar ruling).
    fn parse_impl_decl(&mut self) -> PResult<DeclKind> {
        self.expect(TokenKind::Impl, "`impl`")?;
        let generics = self.parse_generics()?;
        let (trait_name, _) = self.expect_upper("a trait name in `impl`")?;
        self.expect(TokenKind::Lt, "`<` after impl trait")?;
        let target = self.parse_impl_target()?;
        self.eat_close_angle()?;
        self.expect(TokenKind::LBrace, "`{` to open impl body")?;
        let mut items = Vec::new();
        while !self.at(TokenKind::RBrace) && !self.is_eof() {
            match self.parse_fn_decl() {
                Ok(f) => items.push(f),
                Err(_) => self.sync_to_line_leader(),
            }
        }
        self.expect(TokenKind::RBrace, "`}` to close impl body")?;
        self.expect_terminator();
        Ok(DeclKind::Impl {
            generics,
            trait_name,
            target,
            items,
        })
    }

    /// grammar `ImplTarget = Upper ImplArgs?`. A non-nominal head (the target
    /// does not begin with an `Upper`) is E-COHERENCE-HEAD.
    fn parse_impl_target(&mut self) -> PResult<ImplTarget> {
        let start = self.span_here();
        if !self.at(TokenKind::Upper) {
            // Non-nominal coherence key: tuple/record/function-type target.
            let span = self.span_here();
            self.diags.push(Diagnostic::new(
                ErrCode::CoherenceHead,
                span,
                "impl target must be a nominal type (a named head constructor)",
            ));
            // Recover: consume the offending target type so the `>` still closes.
            let _ = self.parse_type();
            return Ok(ImplTarget {
                head: self.error_symbol(),
                args: Vec::new(),
                span,
            });
        }
        let (head, hspan) = self.expect_upper("a nominal impl target head")?;
        let mut end = hspan;
        let mut args = Vec::new();
        if self.at(TokenKind::Lt) {
            self.bump(); // <
            args.push(self.parse_impl_arg()?);
            while self.eat(TokenKind::Comma) {
                args.push(self.parse_impl_arg()?);
            }
            self.eat_close_angle()?;
            end = self.prev_span();
        }
        Ok(ImplTarget {
            head,
            args,
            span: start.to(end),
        })
    }

    /// grammar `ImplArg = "_" | Type`. A `_` is a hole (legal only here); a `_`
    /// nested inside a `Type` cannot parse (`_` is not a Type) and is
    /// E-KIND-NEST.
    fn parse_impl_arg(&mut self) -> PResult<ImplArg> {
        if self.at(TokenKind::Underscore) {
            self.bump();
            return Ok(ImplArg::Hole);
        }
        // A leading `_` inside a nested type position surfaces here as a type
        // that begins with Underscore only within args — detect a nested hole:
        // parse a Type; if that Type contains an Underscore token it would have
        // failed in parse_type. We pre-scan for the nested-hole shape
        // `Head<..., _, ...>` to give the E-KIND-NEST code specifically.
        if self.type_arg_contains_nested_hole() {
            let span = self.span_here();
            self.diags.push(Diagnostic::new(
                ErrCode::KindNest,
                span,
                "`_` may not be nested inside a type argument (holes are top-level only)",
            ));
            let _ = self.parse_type();
            return Ok(ImplArg::Type(self.ast.push_type(Type {
                kind: TypeKind::Error,
                span,
            })));
        }
        Ok(ImplArg::Type(self.parse_type()?))
    }

    /// Look ahead for a nested `_` hole inside the upcoming type argument
    /// (`Head<_>` where this arg is itself `Upper<..., _, ...>`), which is
    /// E-KIND-NEST. Scans tokens balancing `<`/`>` until the comma or the
    /// impl-args closer at this nesting depth.
    fn type_arg_contains_nested_hole(&self) -> bool {
        // Only relevant when the arg is a nominal application `Upper<...>`.
        if !self.at(TokenKind::Upper) {
            return false;
        }
        let mut i = self.pos;
        // Skip the head path `Upper (. Upper)*`.
        while i < self.tokens.len() && self.tokens[i].kind == TokenKind::Upper {
            i += 1;
            if i < self.tokens.len() && self.tokens[i].kind == TokenKind::Dot {
                i += 1;
            } else {
                break;
            }
        }
        if i >= self.tokens.len() || self.tokens[i].kind != TokenKind::Lt {
            return false;
        }
        // Now scan the `<...>` for a top-of-this-application `_` hole.
        let mut depth = 0i32;
        while i < self.tokens.len() {
            match self.tokens[i].kind {
                TokenKind::Lt => depth += 1,
                TokenKind::Gt | TokenKind::Ge => {
                    depth -= 1;
                    if depth <= 0 {
                        return false;
                    }
                }
                TokenKind::OpSym if self.op_at_starts_with_gt(i) => {
                    depth -= 1;
                    if depth <= 0 {
                        return false;
                    }
                }
                TokenKind::Underscore if depth >= 1 => return true,
                TokenKind::Eof => return false,
                _ => {}
            }
            i += 1;
        }
        false
    }

    fn op_at_starts_with_gt(&self, i: usize) -> bool {
        self.tokens
            .get(i)
            .and_then(|t| t.sym)
            .map(|s| self.text(s))
            .is_some_and(|t| t.starts_with('>'))
    }

    fn error_symbol(&self) -> Symbol {
        self.interner.intern("<error>")
    }

    /// grammar `FnDecl` / `ImplFn`.
    fn parse_fn_decl(&mut self) -> PResult<FnDecl> {
        let start = self.span_here();
        let is_async = self.eat(TokenKind::Async);
        self.expect(TokenKind::Function, "`function`")?;
        let name = self.parse_method_name()?;
        let generics = self.parse_generics()?;
        let params = self.parse_params()?;
        self.expect(TokenKind::Arrow, "`->` before return type")?;
        let ret = self.parse_type()?;
        let throws = self.parse_throws()?;
        let body = self.parse_fn_body()?;
        Ok(FnDecl {
            is_async,
            name,
            generics,
            params,
            ret,
            throws,
            body,
            span: start.to(self.prev_span()),
        })
    }

    /// grammar `FnBody = Block | "=" Expr Newline+`.
    fn parse_fn_body(&mut self) -> PResult<ExprId> {
        if self.at(TokenKind::LBrace) {
            let b = self.parse_block()?;
            let span = b.span;
            Ok(self.ast.push_expr(Expr {
                kind: ExprKind::Block(b),
                span,
            }))
        } else if self.eat(TokenKind::Eq) {
            let e = self.parse_expr()?;
            self.expect_terminator();
            Ok(e)
        } else if self.interface_mode {
            // Interface signatures carry no body; store an Error sentinel that
            // interface rendering never prints.
            self.expect_terminator();
            Ok(self.error_expr_here())
        } else {
            Err(self.err_here("expected a function body (`{ .. }` or `= expr`)"))
        }
    }

    /// A placeholder `Error` expression node at the current position, used as a
    /// body/initializer sentinel in interface mode.
    fn error_expr_here(&mut self) -> ExprId {
        let span = self.span_here();
        self.ast.push_expr(Expr {
            kind: ExprKind::Error,
            span,
        })
    }

    /// grammar `MethodName = Ident | "pure"`.
    fn parse_method_name(&mut self) -> PResult<MethodName> {
        match self.peek_kind() {
            TokenKind::Ident => Ok(MethodName::Ident(
                self.bump().sym.expect("Ident carries a symbol"),
            )),
            TokenKind::Pure => {
                self.bump();
                Ok(MethodName::Pure)
            }
            _ => {
                let found = self.peek_kind().name();
                Err(self.err_here(format!("expected a method name, found `{found}`")))
            }
        }
    }

    /// grammar `LetDecl = "let" Ident ":" Type "=" Expr` — module scope: a
    /// single Ident with a MANDATORY annotation.
    fn parse_let_decl(&mut self) -> PResult<DeclKind> {
        self.expect(TokenKind::Let, "`let`")?;
        let name = self.expect_ident("a binding name")?;
        if !self.at(TokenKind::Colon) {
            return Err(self.err_here("module-scope `let` requires a `: Type` annotation"));
        }
        self.bump(); // :
        let ty = self.parse_type()?;
        // Interface `let` lines carry a type but no initializer.
        if self.interface_mode && !self.at(TokenKind::Eq) {
            self.expect_terminator();
            let value = self.error_expr_here();
            return Ok(DeclKind::Let { name, ty, value });
        }
        self.expect(TokenKind::Eq, "`=` in let declaration")?;
        let value = self.parse_expr()?;
        self.expect_terminator();
        Ok(DeclKind::Let { name, ty, value })
    }

    /// grammar `ForeignDecl`.
    fn parse_foreign_decl(&mut self) -> PResult<DeclKind> {
        self.expect(TokenKind::Foreign, "`foreign`")?;
        match self.peek_kind() {
            TokenKind::Async | TokenKind::Function => {
                let is_async = self.eat(TokenKind::Async);
                self.expect(TokenKind::Function, "`function` in foreign declaration")?;
                let name = self.expect_ident("a foreign function name")?;
                let generics = self.parse_generics()?;
                let params = self.parse_params()?;
                self.expect(TokenKind::Arrow, "`->` before return type")?;
                let ret = self.parse_type()?;
                let throws = self.parse_throws()?;
                self.expect_terminator();
                Ok(DeclKind::Foreign(ForeignDecl::Fn {
                    is_async,
                    name,
                    generics,
                    params,
                    ret,
                    throws,
                }))
            }
            TokenKind::Let => {
                self.bump();
                let name = self.expect_ident("a foreign binding name")?;
                self.expect(TokenKind::Colon, "`:` in foreign let")?;
                let ty = self.parse_type()?;
                self.expect_terminator();
                Ok(DeclKind::Foreign(ForeignDecl::Let { name, ty }))
            }
            TokenKind::Type => {
                self.bump();
                let (name, _) = self.expect_upper("a foreign type name")?;
                let generics = self.parse_generics()?;
                self.expect_terminator();
                Ok(DeclKind::Foreign(ForeignDecl::Type { name, generics }))
            }
            _ => {
                let found = self.peek_kind().name();
                Err(self.err_here(format!(
                    "expected `function`, `let`, or `type` after `foreign`, found `{found}`"
                )))
            }
        }
    }

    /// grammar `DeriveDecl = "derive" "impl" Upper "<" Upper ">"`.
    fn parse_derive_decl(&mut self) -> PResult<DeclKind> {
        self.expect(TokenKind::Derive, "`derive`")?;
        self.expect(TokenKind::Impl, "`impl` after `derive`")?;
        let (trait_name, _) = self.expect_upper("a trait name in `derive impl`")?;
        self.expect(TokenKind::Lt, "`<` in `derive impl`")?;
        let (ty_name, _) = self.expect_upper("a type name in `derive impl`")?;
        self.eat_close_angle()?;
        self.expect_terminator();
        Ok(DeclKind::Derive {
            trait_name,
            ty_name,
        })
    }

    /// grammar `FixityDecl = (infixl|infixr|infix) IntLit Ident "as" OpSym`.
    fn parse_fixity_decl(&mut self) -> PResult<DeclKind> {
        let assoc = match self.peek_kind() {
            TokenKind::Infixl => FixityAssoc::Left,
            TokenKind::Infixr => FixityAssoc::Right,
            TokenKind::Infix => FixityAssoc::None,
            _ => return Err(self.err_here("expected a fixity keyword")),
        };
        self.bump();
        if !self.at(TokenKind::IntLit) {
            return Err(self.err_here("fixity precedence must be an integer literal"));
        }
        let prec_tok = self.bump();
        let prec = self.slice_sym(prec_tok.span);
        // Precedence must be a single digit 0..=9 (grammar `FixityDecl` note:
        // "IntLit must be 0..9 — enforced at PARSE time"). `infixl 10 f as <*>`
        // is E-PARSE.
        let prec_text = self.text(prec);
        let in_range = prec_text.parse::<u32>().map(|n| n <= 9).unwrap_or(false);
        if !in_range {
            self.err(
                prec_tok.span,
                "fixity precedence must be a single digit 0..=9",
            );
        }
        let function = self.expect_ident("the aliased function name")?;
        // grammar `FixityTarget = Ident HoleMarker?`,
        // `HoleMarker = "(" "_" "," "..." ")"`. The hole marker states that the
        // left operand splices into the RHS call's first argument slot.
        let has_hole = if self.at(TokenKind::LParen) {
            self.bump(); // `(`
            self.expect(TokenKind::Underscore, "`_` in fixity hole marker")?;
            self.expect(TokenKind::Comma, "`,` in fixity hole marker")?;
            self.expect(TokenKind::DotDotDot, "`...` in fixity hole marker")?;
            self.expect(TokenKind::RParen, "`)` to close fixity hole marker")?;
            true
        } else {
            false
        };
        self.expect(TokenKind::As, "`as` in fixity declaration")?;
        // The operator may be a user `OpSym` OR one of the seven
        // operator-eligible structural tokens (`== != < <= > >= ++`, grammar
        // revision 2026-07-08) — std declares those seven this way.
        let Some(op) = self.op_expr_sym() else {
            return Err(self.err_here("fixity declaration must define an operator symbol"));
        };
        self.bump();
        self.expect_terminator();
        Ok(DeclKind::Fixity {
            assoc,
            prec,
            function,
            has_hole,
            op,
        })
    }

    /// grammar `ModuleBlock = "module" Upper "{" Declaration* "}"`.
    fn parse_module_block(&mut self) -> PResult<DeclKind> {
        self.expect(TokenKind::Module, "`module`")?;
        let (name, _) = self.expect_upper("a module block name")?;
        self.expect(TokenKind::LBrace, "`{` to open module block")?;
        let mut decls = Vec::new();
        while !self.at(TokenKind::RBrace) && !self.is_eof() {
            match self.parse_declaration() {
                Ok(d) => decls.push(d),
                Err(_) => self.sync_to_line_leader(),
            }
        }
        self.expect(TokenKind::RBrace, "`}` to close module block")?;
        self.expect_terminator();
        Ok(DeclKind::ModuleBlock { name, decls })
    }

    /// grammar `ExportSpec` — the tail after `export` when it opens a re-export
    /// (`{`/`*` already confirmed by the caller's LL(2) dispatch).
    fn parse_re_export(&mut self, start: Span) -> PResult<ReExport> {
        if self.eat(TokenKind::Star) {
            // `export * from ModulePath`.
            let from = self.parse_export_from()?;
            let from =
                Some(from.ok_or_else(|| {
                    self.err_here("`export *` requires a `from ModulePath` source")
                })?);
            self.expect_terminator();
            return Ok(ReExport {
                items: Vec::new(),
                star: true,
                from,
                span: start.to(self.prev_span()),
            });
        }
        self.expect(TokenKind::LBrace, "`{` in re-export")?;
        let mut items = Vec::new();
        if self.at(TokenKind::RBrace) {
            // `export { }` is empty — the grammar requires at least one item
            // (`ExportSpec = "{" ExportItem ("," ExportItem)* "}" ...`).
            self.err_here("`export { }` must list at least one item");
        } else {
            items.push(self.parse_export_item()?);
            while self.eat(TokenKind::Comma) {
                if self.at(TokenKind::RBrace) {
                    break;
                }
                items.push(self.parse_export_item()?);
            }
        }
        self.expect(TokenKind::RBrace, "`}` to close re-export list")?;
        let from = self.parse_export_from()?;
        self.expect_terminator();
        Ok(ReExport {
            items,
            star: false,
            from,
            span: start.to(self.prev_span()),
        })
    }

    /// grammar `ExportFrom = "from" ModulePath` (contextual `from`).
    fn parse_export_from(&mut self) -> PResult<Option<Vec<PathSeg>>> {
        if self.at_contextual("from") {
            self.bump(); // from
            Ok(Some(self.parse_module_path()?))
        } else {
            Ok(None)
        }
    }

    /// grammar `ExportItem = (Ident|Upper) ("as" (Ident|Upper))? | "type" Upper ("as" Upper)?`.
    fn parse_export_item(&mut self) -> PResult<ExportItem> {
        let start = self.span_here();
        if self.at(TokenKind::Type) {
            self.bump(); // type
            let (name, nspan) = self.expect_upper("a type name in `export { type .. }`")?;
            let mut end = nspan;
            let alias = if self.eat(TokenKind::As) {
                let (a, aspan) = self.expect_upper("a rename after `as`")?;
                end = aspan;
                Some(a)
            } else {
                None
            };
            return Ok(ExportItem {
                name,
                alias,
                is_type: true,
                span: start.to(end),
            });
        }
        let name = self.expect_ident_or_upper("an exported name")?;
        let mut end = start;
        let alias = if self.eat(TokenKind::As) {
            let a = self.span_here();
            let alias = self.expect_ident_or_upper("a rename after `as`")?;
            end = a;
            Some(alias)
        } else {
            None
        };
        Ok(ExportItem {
            name,
            alias,
            is_type: false,
            span: start.to(end),
        })
    }

    // ------------------------------------------------------------------
    // Generics / params (shared by many decl forms)
    // ------------------------------------------------------------------

    /// grammar `Generics = "<" GenericParam ("," GenericParam)* ">"` — optional.
    fn parse_generics(&mut self) -> PResult<Vec<GenericParam>> {
        if !self.at(TokenKind::Lt) {
            return Ok(Vec::new());
        }
        self.bump(); // <
        let mut params = vec![self.parse_generic_param()?];
        while self.eat(TokenKind::Comma) {
            params.push(self.parse_generic_param()?);
        }
        self.eat_close_angle()?;
        Ok(params)
    }

    /// grammar `GenericParam = Upper (":" TraitBound)?`.
    fn parse_generic_param(&mut self) -> PResult<GenericParam> {
        let (name, start) = self.expect_upper("a generic parameter")?;
        let mut end = start;
        let mut bounds = Vec::new();
        if self.eat(TokenKind::Colon) {
            let (b, bspan) = self.expect_upper("a trait bound")?;
            bounds.push(b);
            end = bspan;
            while self.eat(TokenKind::Plus) {
                let (b, bspan) = self.expect_upper("a trait bound after `+`")?;
                bounds.push(b);
                end = bspan;
            }
        }
        Ok(GenericParam {
            name,
            bounds,
            span: start.to(end),
        })
    }

    /// grammar `TraitGenerics = "<" TraitGenericParam ("," ..)* ">"` — optional.
    fn parse_trait_generics(&mut self) -> PResult<Vec<TraitGenericParam>> {
        if !self.at(TokenKind::Lt) {
            return Ok(Vec::new());
        }
        self.bump(); // <
        let mut params = vec![self.parse_trait_generic_param()?];
        while self.eat(TokenKind::Comma) {
            params.push(self.parse_trait_generic_param()?);
        }
        self.eat_close_angle()?;
        Ok(params)
    }

    /// grammar `TraitGenericParam = Upper CtorHoles? (":" TraitBound)?`,
    /// `CtorHoles = "<" "_" ("," "_")* ">"`.
    fn parse_trait_generic_param(&mut self) -> PResult<TraitGenericParam> {
        let (name, start) = self.expect_upper("a trait generic parameter")?;
        let mut end = start;
        let mut holes = 0u32;
        if self.at(TokenKind::Lt) {
            self.bump(); // <
            self.expect(TokenKind::Underscore, "`_` hole in `M<_>`")?;
            holes = 1;
            while self.eat(TokenKind::Comma) {
                self.expect(TokenKind::Underscore, "`_` hole in `M<_, _>`")?;
                holes += 1;
            }
            self.eat_close_angle()?;
            end = self.prev_span();
        }
        let mut bounds = Vec::new();
        if self.eat(TokenKind::Colon) {
            let (b, bspan) = self.expect_upper("a trait bound")?;
            bounds.push(b);
            end = bspan;
            while self.eat(TokenKind::Plus) {
                let (b, bspan) = self.expect_upper("a trait bound after `+`")?;
                bounds.push(b);
                end = bspan;
            }
        }
        Ok(TraitGenericParam {
            name,
            holes,
            bounds,
            span: start.to(end),
        })
    }

    /// grammar `"(" Params? ")"`, `Params = Param ("," Param)*`,
    /// `Param = Ident ":" Type`.
    fn parse_params(&mut self) -> PResult<Vec<Param>> {
        self.expect(TokenKind::LParen, "`(` to open parameter list")?;
        let mut params = Vec::new();
        if !self.at(TokenKind::RParen) {
            params.push(self.parse_param()?);
            while self.eat(TokenKind::Comma) {
                if self.at(TokenKind::RParen) {
                    break;
                }
                params.push(self.parse_param()?);
            }
        }
        self.expect(TokenKind::RParen, "`)` to close parameter list")?;
        Ok(params)
    }

    fn parse_param(&mut self) -> PResult<Param> {
        let start = self.span_here();
        let name = self.expect_ident("a parameter name")?;
        self.expect(TokenKind::Colon, "`:` after parameter name")?;
        let ty = self.parse_type()?;
        Ok(Param {
            name,
            ty,
            span: start.to(self.ast.type_(ty).span),
        })
    }
}

/// Lex and parse a whole module file, returning the [`File`] root, its arena,
/// and combined lex+parse diagnostics. The milestone exit gate asserts ZERO
/// diagnostics for every well-formed repo example.
pub fn parse_file(src: &str, interner: &Interner, file: FileId) -> ParseResult<crate::ast::File> {
    let (tokens, mut diags) = crate::lex(file, src, interner);
    let mut p = Parser::new(tokens, interner, src, file);
    let root = p.parse_file();
    diags.append(&mut p.diags);
    ParseResult {
        root,
        ast: p.ast,
        diags,
    }
}

/// Parse a `.fli` interface file. An interface file is source syntax with two
/// differences: the header keyword is `interface` (not `module`), and an
/// optional bare `sealed` line may follow the header (the config-derived seal
/// bit, §a). Everything below is ordinary `Import* Declaration*`, so we reuse
/// [`parse_file`] by rewriting the header to `module` and stripping the `sealed`
/// line, then record whether the seal marker was present.
///
/// This is the "interface entry point" M3 requires: it does NOT introduce a
/// second grammar — the shared parser does all the work. Returns the parsed
/// [`File`], its arena, diagnostics, and the seal flag.
pub fn parse_interface(
    src: &str,
    interner: &Interner,
    file: FileId,
) -> (ParseResult<crate::ast::File>, bool) {
    // Rewrite the leading `interface` keyword to `module` and drop the seal
    // marker line, preserving byte layout so spans stay meaningful. The rewrite
    // keeps the module path at the same column by padding `module` to the width
    // of `interface`; a `sealed` marker line becomes blank.
    //
    // BYTE-OFFSET-PRESERVATION GUARD: the header rewrite substitutes
    // `interface` (9 bytes) with `module` + 3 spaces (also 9 bytes) IN PLACE, so
    // every byte after the header keeps its offset and diagnostic spans remain
    // accurate. This invariant is checked at compile time below.
    const _: () = assert!("interface".len() == "module   ".len());

    let mut sealed = false;
    let mut rewritten = String::with_capacity(src.len());
    let mut header_done = false;
    // Whether any non-blank content line has appeared after the header. The seal
    // marker is only valid as the FIRST non-blank line after the header (blank
    // lines between the header and `sealed` are permitted, matching the
    // canonical `interface X\n\nsealed\n...` rendering).
    let mut seen_body = false;
    let mut extra_diags: Vec<Diagnostic> = Vec::new();
    let mut offset: u32 = 0;
    for line in src.split_inclusive('\n') {
        let line_start = offset;
        offset += line.len() as u32;
        let trimmed = line.trim_start();
        if !header_done && trimmed.starts_with("interface") {
            let indent_len = line.len() - trimmed.len();
            rewritten.push_str(&line[..indent_len]);
            // `module` + 3 spaces == same width as `interface` (guarded above).
            rewritten.push_str("module   ");
            rewritten.push_str(&trimmed["interface".len()..]);
            header_done = true;
            continue;
        }
        let no_nl = trimmed.trim_end();
        if no_nl == "sealed" {
            if header_done && !seen_body {
                // The seal marker in its only legal position.
                sealed = true;
                seen_body = true; // it occupies the seal slot
                for ch in line.chars() {
                    rewritten.push(if ch == '\n' { '\n' } else { ' ' });
                }
                continue;
            }
            // A `sealed` line anywhere else (before the header, or after real
            // content) is a parse error, not a seal marker.
            let content_len = trimmed.trim_end().len() as u32;
            let seal_start = line_start + (line.len() - trimmed.len()) as u32;
            extra_diags.push(Diagnostic::new(
                ErrCode::Parse,
                Span::new(file, seal_start, seal_start + content_len),
                "`sealed` marker must be the first line after the interface header",
            ));
            // Blank the offending line so the parser does not also stumble over a
            // stray `sealed` identifier (avoids a confusing second diagnostic).
            for ch in line.chars() {
                rewritten.push(if ch == '\n' { '\n' } else { ' ' });
            }
            continue;
        }
        if !no_nl.is_empty() {
            seen_body = true;
        }
        rewritten.push_str(line);
    }
    let (tokens, mut diags) = crate::lex(file, &rewritten, interner);
    diags.extend(extra_diags);
    let mut p = Parser::new(tokens, interner, &rewritten, file);
    p.set_interface_mode(true);
    let root = p.parse_file();
    diags.append(&mut p.diags);
    (
        ParseResult {
            root,
            ast: p.ast,
            diags,
        },
        sealed,
    )
}

/// Internal: a block item is either a statement or the trailing value.
enum StmtItem {
    Stmt(Stmt),
    Trailing(ExprId),
}

/// Internal: a do-block item.
enum DoItem {
    Stmt(DoStmt),
    Trailing(ExprId),
}

/// Re-classify an operator remainder (after Gt-splitting) using the same
/// structural-vs-OpSym rule as the lexer. Returns the token kind and, for an
/// `OpSym`, its interned symbol.
fn classify_op(run: &str, interner: &Interner) -> (TokenKind, Option<Symbol>) {
    if let Some(kind) = structural_op_kind(run) {
        (kind, None)
    } else {
        (TokenKind::OpSym, Some(interner.intern(run)))
    }
}

/// Mirror of the lexer's `structural_op`: which structural/punctuation token an
/// OpChar run exactly equals, if any.
fn structural_op_kind(run: &str) -> Option<TokenKind> {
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

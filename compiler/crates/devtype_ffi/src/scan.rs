//! The top-level statement-shape walker over a companion's token stream.
//!
//! It never builds an AST or evaluates anything. It classifies each top-level
//! statement, extracts the export set (with kind / arity / async), classifies
//! imports, and lints the top level for the tree-shaking theorem
//! (`docs/guide/16-ffi.md`, companion shape).
//!
//! ## What the scanner deliberately does NOT handle (limitations)
//! - It does not type-check or evaluate; purity is a *token-shape* judgment.
//! - Deep `InitExpr` validation is best-effort: a top-level `const` initializer
//!   is judged pure iff it is an arrow/function/class expression, or a data
//!   expression free of member access (`.`), calls, `new`, computed indexing,
//!   assignment, or `await`. Accessor (`get`/`set`) properties and a nested
//!   `spread-of-call` inside an object literal are only partially detected; a
//!   pathological initializer may slip through (documented, not pretended away).
//! - ASI is approximated with a newline-before-statement-starter heuristic;
//!   exotic semicolon-free continuations may mis-split, but companion files are
//!   developer-owned ESM where this is not observed.

use devtype_base::{Diagnostic, ErrCode, FileId, Span};

use crate::lexer::{tokenize, Punct, Tok, Token};
use crate::{Arity, Export, ExportKind, FfiScan, Import, ImportClass};

/// Scan a companion (or helper) file's source into an [`FfiScan`].
pub fn scan(file: FileId, src: &str) -> FfiScan {
    let tokens = tokenize(src);
    let mut s = Scanner {
        file,
        src,
        toks: &tokens,
        exports: Vec::new(),
        imports: Vec::new(),
        lints: Vec::new(),
        has_eval: false,
    };
    s.detect_eval();
    s.detect_rel_dynimport();
    if let Some(sp) = s.unbalanced() {
        s.push(
            Diagnostic::new(
                ErrCode::FfiParse,
                sp,
                "companion does not parse as an ES module — unbalanced brackets",
            )
            .help("companions are plain ESM; check for a missing `}`, `)`, or `]`"),
        );
    } else {
        let mut pos = 0;
        while pos < s.toks.len() {
            let next = s.top_statement(pos);
            // Hard progress guarantee: no statement-walker bug may ever hang
            // the pipeline. If a walker path returns without consuming at
            // least one token, force one-token progress.
            pos = next.max(pos + 1);
        }
    }
    let has_optout_pragma = optout_pragma(src);
    let digest = compute_digest(&s.exports, &s.imports, s.has_eval, has_optout_pragma);
    FfiScan {
        exports: s.exports,
        imports: s.imports,
        lints: s.lints,
        has_eval: s.has_eval,
        has_optout_pragma,
        digest,
    }
}

/// Whether the first line carries the opt-out pragma.
fn optout_pragma(src: &str) -> bool {
    let first_line = src.lines().next().unwrap_or("");
    first_line.contains("devtype-ffi: allow-unsafe-top-level")
}

struct Scanner<'a> {
    file: FileId,
    src: &'a str,
    toks: &'a [Token],
    exports: Vec<Export>,
    imports: Vec<Import>,
    lints: Vec<Diagnostic>,
    has_eval: bool,
}

impl<'a> Scanner<'a> {
    fn text(&self, t: Token) -> &'a str {
        &self.src[t.start as usize..t.end as usize]
    }

    fn span(&self, t: Token) -> Span {
        Span::new(self.file, t.start, t.end)
    }

    fn is_kw(&self, i: usize, kw: &str) -> bool {
        self.toks
            .get(i)
            .is_some_and(|t| t.kind == Tok::Ident && self.text(*t) == kw)
    }

    fn is_ident(&self, i: usize) -> bool {
        self.toks.get(i).is_some_and(|t| t.kind == Tok::Ident)
    }

    fn is_punct(&self, i: usize, p: Punct) -> bool {
        self.toks.get(i).is_some_and(|t| t.kind == Tok::Punct(p))
    }

    /// The text of the operator token at `i`, if it is a generic `Op` punct.
    fn op_text(&self, i: usize) -> Option<&'a str> {
        match self.toks.get(i) {
            Some(t) if t.kind == Tok::Punct(Punct::Op) => Some(self.text(*t)),
            _ => None,
        }
    }

    fn newline_between(&self, a: usize, b: usize) -> bool {
        let (Some(ta), Some(tb)) = (self.toks.get(a), self.toks.get(b)) else {
            return false;
        };
        self.src[ta.end as usize..tb.start as usize].contains('\n')
    }

    fn push(&mut self, d: Diagnostic) {
        self.lints.push(d);
    }

    // ---- eval / Function / with detection (bodies included) --------------

    fn detect_eval(&mut self) {
        for i in 0..self.toks.len() {
            // A member call `m.eval(x)` / `interp.Function(1)` (incl. optional
            // chaining `m?.eval(x)`) is an ordinary method on a user object —
            // only the BARE global `eval` / `Function` reaches the dynamic
            // scope that defeats the local reference graph.
            let is_member =
                i > 0 && (self.is_punct(i - 1, Punct::Dot) || self.op_text(i - 1) == Some("?."));
            let hit = !is_member
                && ((self.is_kw(i, "eval") && self.is_punct(i + 1, Punct::LParen))
                    || (self.is_kw(i, "with") && self.is_punct(i + 1, Punct::LParen))
                    || (self.is_kw(i, "Function")
                        && (self.is_punct(i + 1, Punct::LParen)
                            || (i > 0 && self.is_kw(i - 1, "new")))));
            if hit {
                self.has_eval = true;
                let sp = self.span(self.toks[i]);
                self.push(
                    Diagnostic::new(
                        ErrCode::FfiEval,
                        sp,
                        "`eval`/`Function`/`with` disables member-level tree-shaking for this companion",
                    )
                    .note("a live export could reach a syntactically-unreferenced sibling dynamically, which a local reference graph cannot see")
                    .help("the file ships whole (import-level shaking of the module's other declarations is unaffected)"),
                );
                return;
            }
        }
    }

    /// `W-FFI-REL-DYNIMPORT`: a relative dynamic `import("./x")` inside a
    /// function/class body (brace depth ≥ 1). A top-level dynamic import is a
    /// separate `E-FFI-TOPLEVEL` ruling handled by the statement walker.
    fn detect_rel_dynimport(&mut self) {
        let mut brace_depth = 0i32;
        for i in 0..self.toks.len() {
            match self.toks[i].kind {
                Tok::Punct(Punct::LBrace) => brace_depth += 1,
                Tok::Punct(Punct::RBrace) => brace_depth -= 1,
                _ => {}
            }
            if brace_depth >= 1
                && self.is_kw(i, "import")
                && self.is_punct(i + 1, Punct::LParen)
                && self.toks.get(i + 2).is_some_and(|t| t.kind == Tok::Str)
            {
                let lit = self.text(self.toks[i + 2]);
                if lit.starts_with("\"./")
                    || lit.starts_with("'./")
                    || lit.starts_with("\"../")
                    || lit.starts_with("'../")
                {
                    let sp = self.span(self.toks[i]);
                    self.push(
                        Diagnostic::new(
                            ErrCode::FfiRelDynimport,
                            sp,
                            "relative dynamic `import()` inside a companion body cannot be rebased once concatenated into a chunk",
                        )
                        .help("import the helper statically at the top level instead"),
                    );
                }
            }
        }
    }

    /// If the whole token stream has unbalanced structural brackets, return the
    /// span of the last stray bracket (or EOF) for an `E-FFI-PARSE`.
    fn unbalanced(&self) -> Option<Span> {
        let mut stack: Vec<usize> = Vec::new();
        for (i, t) in self.toks.iter().enumerate() {
            match t.kind {
                Tok::Punct(Punct::LParen | Punct::LBracket | Punct::LBrace) => stack.push(i),
                Tok::Punct(Punct::RParen | Punct::RBracket | Punct::RBrace) => {
                    if stack.pop().is_none() {
                        return Some(self.span(*t));
                    }
                }
                _ => {}
            }
        }
        stack.last().map(|&i| self.span(self.toks[i]))
    }

    // ---- top-level statement dispatch ------------------------------------

    /// Parse one top-level statement starting at token `pos`; return the index
    /// just past it.
    fn top_statement(&mut self, pos: usize) -> usize {
        let Some(&t) = self.toks.get(pos) else {
            return pos + 1;
        };
        match t.kind {
            Tok::Punct(Punct::Semi) => pos + 1,
            Tok::Ident => {
                let w = self.text(t);
                match w {
                    "import" => self.parse_import(pos),
                    "export" => self.parse_export(pos),
                    "const" => self.parse_const(pos, false),
                    "let" | "var" => {
                        self.push(toplevel_letvar(self.span(t), w));
                        self.stmt_end(pos)
                    }
                    "function" => self.skip_func_or_class(pos),
                    "async" if self.is_kw(pos + 1, "function") => self.skip_func_or_class(pos + 1),
                    "class" => {
                        self.lint_class(pos);
                        self.skip_func_or_class(pos)
                    }
                    "await" => {
                        self.push(tla(self.span(t)));
                        self.stmt_end(pos)
                    }
                    "require" if self.is_punct(pos + 1, Punct::LParen) => {
                        self.push(cjs(self.span(t), "require(...)"));
                        self.stmt_end(pos)
                    }
                    "module" if self.is_punct(pos + 1, Punct::Dot) => {
                        self.push(cjs(self.span(t), "module.exports"));
                        self.stmt_end(pos)
                    }
                    "exports" if self.is_punct(pos + 1, Punct::Dot) => {
                        self.push(cjs(self.span(t), "exports.x = ..."));
                        self.stmt_end(pos)
                    }
                    // Statements that unconditionally run something at load.
                    "if" | "for" | "while" | "switch" | "do" | "try" | "with" | "throw"
                    | "return" | "new" | "delete" | "void" | "yield" => {
                        self.push(toplevel_expr(self.span(t)));
                        self.stmt_end(pos)
                    }
                    // A bare expression statement (call / assignment / IIFE):
                    // walk the evaluated region for the first concrete violation.
                    _ => {
                        let end = self.stmt_end(pos);
                        if !self.scan_evaluated(pos, end) {
                            self.push(toplevel_expr(self.span(t)));
                        }
                        end
                    }
                }
            }
            // Leading punctuation (an IIFE `(...)`, array, etc.) is an
            // expression statement.
            _ => {
                let end = self.stmt_end(pos);
                if !self.scan_evaluated(pos, end) {
                    self.push(toplevel_expr(self.span(t)));
                }
                end
            }
        }
    }

    // ---- imports ---------------------------------------------------------

    fn parse_import(&mut self, pos: usize) -> usize {
        // `import(...)` at top level is a dynamic import expression statement.
        if self.is_punct(pos + 1, Punct::LParen) {
            self.push(
                Diagnostic::new(
                    ErrCode::FfiToplevel,
                    self.span(self.toks[pos]),
                    "top-level dynamic `import(...)` executes on load, defeating the tree-shaking theorem",
                )
                .note(TOPLEVEL_NOTE),
            );
            return self.stmt_end(pos);
        }
        let end = self.stmt_end(pos);
        if let Some((spec, span)) = self.import_specifier(pos, end) {
            let class = classify_spec(&spec);
            self.imports.push(Import {
                spec,
                class,
                is_reexport: false,
                span,
            });
        }
        end
    }

    /// Find the specifier string of an `import`/`export ... from` statement in
    /// `[pos, end)`: the string after a `from` keyword, else (side-effect
    /// import) the lone string.
    fn import_specifier(&self, pos: usize, end: usize) -> Option<(String, Span)> {
        let mut from_at = None;
        for i in pos..end {
            if self.is_kw(i, "from") {
                from_at = Some(i);
            }
        }
        let search_from = from_at.map(|f| f + 1).unwrap_or(pos);
        for i in search_from..end {
            if self.toks[i].kind == Tok::Str {
                let t = self.toks[i];
                return Some((unquote(self.text(t)), self.span(t)));
            }
        }
        None
    }

    // ---- exports ---------------------------------------------------------

    fn parse_export(&mut self, pos: usize) -> usize {
        let export_kw = self.toks[pos];
        // `export default ...`
        if self.is_kw(pos + 1, "default") {
            self.push(
                Diagnostic::new(
                    ErrCode::FfiDefault,
                    self.span(export_kw),
                    "companion `export default` is rejected — foreign members are named and a `.dti` needs stable names",
                )
                .help("consume an npm default inside the companion (`import pkg from \"pkg\"`) and re-export a named shim"),
            );
            return self.stmt_end(pos);
        }
        // `export * from ...` / `export * as ns from ...`
        if self.op_text(pos + 1) == Some("*") {
            self.push(
                Diagnostic::new(
                    ErrCode::FfiExportStar,
                    self.span(export_kw),
                    "companion `export * from` is rejected — the export set must be computable from the single file",
                )
                .help("name each re-exported binding explicitly: `export { a, b } from \"./helper.js\"`"),
            );
            return self.stmt_end(pos);
        }
        // `export { a, b as c }` (optionally `from "..."`).
        if self.is_punct(pos + 1, Punct::LBrace) {
            return self.parse_export_list(pos);
        }
        match self.toks.get(pos + 1).map(|t| self.text(*t)) {
            Some("const") => self.parse_const(pos + 1, true),
            Some("let") | Some("var") => {
                let w = self.text(self.toks[pos + 1]);
                self.push(toplevel_letvar(self.span(self.toks[pos + 1]), w));
                self.stmt_end(pos)
            }
            Some("function") => self.parse_fn_export(pos + 1, false),
            Some("async") if self.is_kw(pos + 2, "function") => self.parse_fn_export(pos + 2, true),
            Some("class") => {
                self.lint_class(pos + 1);
                let name_idx = pos + 2;
                if self.is_ident(name_idx) {
                    let nt = self.toks[name_idx];
                    self.exports.push(Export {
                        name: self.text(nt).to_string(),
                        kind: ExportKind::Class,
                        arity: Arity::Unknown,
                        is_async: false,
                        span: self.span(nt),
                    });
                }
                self.skip_func_or_class(pos + 1)
            }
            _ => self.stmt_end(pos),
        }
    }

    fn parse_export_list(&mut self, pos: usize) -> usize {
        // pos = `export`, pos+1 = `{`. Collect exported names until `}`.
        let end = self.stmt_end(pos);
        // Locate the closing brace index.
        let mut close = pos + 1;
        let mut depth = 0;
        for i in (pos + 1)..end {
            match self.toks[i].kind {
                Tok::Punct(Punct::LBrace) => depth += 1,
                Tok::Punct(Punct::RBrace) => {
                    depth -= 1;
                    if depth == 0 {
                        close = i;
                        break;
                    }
                }
                _ => {}
            }
        }
        // Re-export source, if any.
        let has_from = (close + 1..end).any(|i| self.is_kw(i, "from"));
        let spec = if has_from {
            self.import_specifier(close, end)
        } else {
            None
        };
        // A bare-specifier re-export is rejected.
        if let Some((ref sp, span)) = spec {
            if classify_spec(sp) == ImportClass::Bare {
                self.push(
                    Diagnostic::new(
                        ErrCode::FfiReexportBare,
                        span,
                        format!("re-export from the bare specifier `{sp}` is rejected — pass it through a named shim you wrote"),
                    )
                    .help("import the binding inside the companion and `export const` a shim, so the surface you trust is code you own"),
                );
                return end;
            }
            self.imports.push(Import {
                spec: sp.clone(),
                class: ImportClass::Relative,
                is_reexport: true,
                span,
            });
        }
        // Parse `a, b as c` specifiers: the EXPORTED name is the one after `as`,
        // else the identifier itself.
        let mut i = pos + 2;
        while i < close {
            if !self.is_ident(i) {
                i += 1;
                continue;
            }
            let first = self.toks[i];
            let (name_tok, next) = if self.is_kw(i + 1, "as") && self.is_ident(i + 2) {
                (self.toks[i + 2], i + 3)
            } else {
                (first, i + 1)
            };
            self.exports.push(Export {
                name: self.text(name_tok).to_string(),
                kind: ExportKind::Reexport,
                arity: Arity::Unknown,
                is_async: false,
                span: self.span(name_tok),
            });
            // Advance past the comma.
            i = next;
            while i < close && !self.is_punct(i, Punct::Comma) {
                i += 1;
            }
            i += 1;
        }
        end
    }

    fn parse_fn_export(&mut self, fn_kw: usize, is_async: bool) -> usize {
        // fn_kw = `function`. Optional `*` (generator), then name, then params.
        let mut name_idx = fn_kw + 1;
        if self.op_text(name_idx) == Some("*") {
            name_idx += 1;
        }
        if self.is_ident(name_idx) {
            let nt = self.toks[name_idx];
            let lparen = self.next_lparen(name_idx + 1);
            let arity = lparen
                .map(|lp| self.count_params(lp))
                .unwrap_or(Arity::Unknown);
            self.exports.push(Export {
                name: self.text(nt).to_string(),
                kind: ExportKind::Fn,
                arity,
                is_async,
                span: self.span(nt),
            });
        }
        self.skip_func_or_class(fn_kw)
    }

    // ---- const / initializer ---------------------------------------------

    fn parse_const(&mut self, pos: usize, exported: bool) -> usize {
        // pos = `const`. Handle `const NAME = INIT`; destructuring is linted
        // only (its RHS is evaluated data).
        let name_idx = pos + 1;
        let end = self.stmt_end(pos);
        if !self.is_ident(name_idx) {
            // Destructuring `const { a } = expr` / `const [a] = arr`. Not in
            // the doc's allowed top-level forms: destructuring EVALUATES
            // property gets / iteration on its RHS at chunk load, and for an
            // `export` the export set would not be syntactically enumerable —
            // downstream it would surface as a misleading `E-FFI-MISSING`.
            // Reject it explicitly at the declaration instead.
            let sp = self
                .toks
                .get(name_idx)
                .map(|t| self.span(*t))
                .unwrap_or_else(|| self.span(self.toks[pos]));
            self.push(
                Diagnostic::new(
                    ErrCode::FfiToplevel,
                    sp,
                    if exported {
                        "destructured `export const` cannot back foreign members — export named bindings"
                    } else {
                        "top-level destructuring runs property gets / iteration at chunk load"
                    },
                )
                .note(TOPLEVEL_NOTE)
                .help("bind each name explicitly: `const a = ...;` (and `export` the ones the module declares `foreign`)"),
            );
            return end;
        }
        let name_tok = self.toks[name_idx];
        let Some(eq) = self.find_eq(name_idx + 1, end) else {
            return end;
        };
        let init = eq + 1;
        let (kind, arity, is_async, is_fn) = self.classify_init(init, end);
        if exported {
            self.exports.push(Export {
                name: self.text(name_tok).to_string(),
                kind,
                arity,
                is_async,
                span: self.span(name_tok),
            });
        }
        // A function/class-expression initializer is load-time pure; only a
        // DATA initializer is scanned for purity.
        if !is_fn {
            self.scan_evaluated(init, end);
        }
        end
    }

    /// Classify a `const` initializer at `[start, end)`.
    fn classify_init(&self, start: usize, end: usize) -> (ExportKind, Arity, bool, bool) {
        // async function / async arrow
        if self.is_kw(start, "async") {
            if self.is_kw(start + 1, "function") {
                let a = self.fn_arity(start + 1);
                return (ExportKind::Fn, a, true, true);
            }
            if let Some(a) = self.arrow_arity(start + 1, end) {
                return (ExportKind::Fn, a, true, true);
            }
        }
        if self.is_kw(start, "function") {
            let a = self.fn_arity(start);
            return (ExportKind::Fn, a, false, true);
        }
        if self.is_kw(start, "class") {
            return (ExportKind::Class, Arity::Unknown, false, true);
        }
        if let Some(a) = self.arrow_arity(start, end) {
            return (ExportKind::Fn, a, false, true);
        }
        (ExportKind::Const, Arity::Unknown, false, false)
    }

    /// Arity of a `function name?(params)` starting at the `function` keyword.
    fn fn_arity(&self, fn_kw: usize) -> Arity {
        let mut i = fn_kw + 1;
        if self.op_text(i) == Some("*") {
            i += 1;
        }
        if self.is_ident(i) {
            i += 1;
        }
        self.next_lparen(i)
            .map(|lp| self.count_params(lp))
            .unwrap_or(Arity::Unknown)
    }

    /// If `[start, end)` begins with an arrow function, return its arity.
    /// Forms: `(params) => ...`, `ident => ...`.
    fn arrow_arity(&self, start: usize, end: usize) -> Option<Arity> {
        // Single-identifier arrow: `x => ...`
        if self.is_ident(start) && self.is_punct(start + 1, Punct::Arrow) {
            return Some(Arity::Known {
                count: 1,
                has_rest_or_default: false,
            });
        }
        // Parenthesized arrow: `( ... ) => ...`
        if self.is_punct(start, Punct::LParen) {
            let close = self.matching(start, end)?;
            // The token after `)` must be `=>`.
            if self.is_punct(close + 1, Punct::Arrow) {
                return Some(self.count_params(start));
            }
        }
        None
    }

    /// Count parameters inside the parenthesized list opening at `lparen`.
    ///
    /// Parameters are the NON-EMPTY depth-0 comma segments, so a trailing
    /// comma (`(a, b,)`) does not inflate the count. A destructured parameter
    /// (`({a, b})` / `([x])`) counts as ONE parameter — arity is the JS
    /// positional slot count, matching `Function.length` semantics — and its
    /// inner commas are at depth > 0 so they never split. Default values flag
    /// `has_rest_or_default` (suppressing `W-FFI-ARITY`), as does a rest param.
    fn count_params(&self, lparen: usize) -> Arity {
        let Some(close) = self.matching(lparen, self.toks.len()) else {
            return Arity::Unknown;
        };
        let mut count = 0u32;
        let mut seg_has_content = false;
        let mut has_rest_or_default = false;
        let mut depth = 0i32;
        for i in (lparen + 1)..close {
            match self.toks[i].kind {
                Tok::Punct(Punct::LParen | Punct::LBracket | Punct::LBrace) => {
                    depth += 1;
                    seg_has_content = true;
                }
                Tok::Punct(Punct::RParen | Punct::RBracket | Punct::RBrace) => depth -= 1,
                Tok::Punct(Punct::Comma) if depth == 0 => {
                    if seg_has_content {
                        count += 1;
                    }
                    seg_has_content = false;
                }
                Tok::Punct(Punct::Spread) if depth == 0 => {
                    has_rest_or_default = true;
                    seg_has_content = true;
                }
                Tok::Punct(Punct::Eq) if depth == 0 => has_rest_or_default = true,
                _ => seg_has_content = true,
            }
        }
        if seg_has_content {
            count += 1;
        }
        Arity::Known {
            count,
            has_rest_or_default,
        }
    }

    // ---- purity of an evaluated (data) region ----------------------------

    /// Walk the evaluated region `[start, end)`, skipping function/class/arrow
    /// expressions (whose bodies run nothing at load). Emit the FIRST concrete
    /// top-level purity violation found, if any. Returns whether a diagnostic
    /// was emitted (so an expression-statement caller does not also emit the
    /// generic "top-level call" message).
    fn scan_evaluated(&mut self, start: usize, end: usize) -> bool {
        let mut i = start;
        // Track the previous *value-producing* token, to tell a call `f(` from
        // a grouping `(` and a computed `x[` from an array literal `[`.
        let mut prev_value = false;
        // Container-kind stack, so a `[` right after `{` or `,` INSIDE AN
        // OBJECT literal is recognized as a computed key (banned) while the
        // same shape inside an array literal is just a nested array.
        #[derive(PartialEq)]
        enum Container {
            Obj,
            Arr,
            Paren,
        }
        let mut containers: Vec<Container> = Vec::new();
        while i < end {
            // Skip function / class / arrow expressions wholesale.
            if self.is_kw(i, "function") || self.is_kw(i, "class") {
                i = self.skip_func_or_class(i);
                prev_value = true;
                continue;
            }
            if self.is_kw(i, "async") && self.is_kw(i + 1, "function") {
                i = self.skip_func_or_class(i + 1);
                prev_value = true;
                continue;
            }
            let t = self.toks[i];
            match t.kind {
                Tok::Punct(Punct::Arrow) => {
                    i = self.skip_arrow_body(i + 1, end);
                    prev_value = true;
                    continue;
                }
                Tok::Punct(Punct::Dot) => {
                    self.push(toplevel_member(self.span(t)));
                    return true;
                }
                Tok::Punct(Punct::Eq) => {
                    self.push(toplevel_assign(self.span(t)));
                    return true;
                }
                Tok::Punct(Punct::LParen) if prev_value => {
                    self.push(toplevel_call(self.span(t)));
                    return true;
                }
                Tok::Punct(Punct::LBracket) if prev_value => {
                    self.push(toplevel_index(self.span(t)));
                    return true;
                }
                // A computed key `{ ["k"]: v }` smuggles evaluation (and a
                // computed `__proto__`) into "plain data" — the doc bans it.
                Tok::Punct(Punct::LBracket)
                    if containers.last() == Some(&Container::Obj)
                        && i > start
                        && (self.is_punct(i - 1, Punct::LBrace)
                            || self.is_punct(i - 1, Punct::Comma)) =>
                {
                    self.push(
                        Diagnostic::new(
                            ErrCode::FfiToplevel,
                            self.span(t),
                            "a computed object key evaluates at chunk load — identifier/string keys only",
                        )
                        .note(TOPLEVEL_NOTE),
                    );
                    return true;
                }
                // A `__proto__` key sets the prototype, letting a lint-clean
                // const carry inherited getters — the doc bans it by name.
                Tok::Ident | Tok::Str
                    if self.is_punct(i + 1, Punct::Colon)
                        && containers.last() == Some(&Container::Obj)
                        && is_proto_key(self.text(t)) =>
                {
                    self.push(
                        Diagnostic::new(
                            ErrCode::FfiToplevel,
                            self.span(t),
                            "a `__proto__` key sets the prototype of a \"plain data\" literal",
                        )
                        .note(TOPLEVEL_NOTE),
                    );
                    return true;
                }
                // A tagged template `tag`...`` is a CALL at load time.
                Tok::Template if prev_value => {
                    self.push(
                        Diagnostic::new(
                            ErrCode::FfiToplevel,
                            self.span(t),
                            "a tagged template invokes its tag function at chunk load",
                        )
                        .note(TOPLEVEL_NOTE),
                    );
                    return true;
                }
                Tok::Ident if self.text(t) == "require" && self.is_punct(i + 1, Punct::LParen) => {
                    self.push(cjs(self.span(t), "require(...)"));
                    return true;
                }
                Tok::Ident if self.text(t) == "new" => {
                    self.push(toplevel_new(self.span(t)));
                    return true;
                }
                Tok::Ident if self.text(t) == "await" => {
                    self.push(tla(self.span(t)));
                    return true;
                }
                Tok::Ident if self.text(t) == "import" && self.is_punct(i + 1, Punct::LParen) => {
                    self.push(
                        Diagnostic::new(
                            ErrCode::FfiToplevel,
                            self.span(t),
                            "top-level dynamic `import(...)` executes on load, defeating the tree-shaking theorem",
                        )
                        .note(TOPLEVEL_NOTE),
                    );
                    return true;
                }
                _ => {}
            }
            match t.kind {
                Tok::Punct(Punct::LBrace) => containers.push(Container::Obj),
                Tok::Punct(Punct::LBracket) => containers.push(Container::Arr),
                Tok::Punct(Punct::LParen) => containers.push(Container::Paren),
                Tok::Punct(Punct::RBrace | Punct::RBracket | Punct::RParen) => {
                    containers.pop();
                }
                _ => {}
            }
            prev_value = matches!(
                t.kind,
                Tok::Ident | Tok::Str | Tok::Template | Tok::Num | Tok::Regex
            ) || matches!(t.kind, Tok::Punct(Punct::RParen | Punct::RBracket));
            i += 1;
        }
        false
    }

    /// Skip an arrow body starting just after `=>`. A braced body is balanced;
    /// a concise-expression body runs to the enclosing `,`/`)`/`]`/`}` or the
    /// region end.
    fn skip_arrow_body(&self, from: usize, end: usize) -> usize {
        if self.is_punct(from, Punct::LBrace) {
            return self.matching(from, end).map(|c| c + 1).unwrap_or(end);
        }
        let mut depth = 0i32;
        let mut i = from;
        while i < end {
            match self.toks[i].kind {
                Tok::Punct(Punct::LParen | Punct::LBracket | Punct::LBrace) => depth += 1,
                Tok::Punct(Punct::RParen | Punct::RBracket | Punct::RBrace) => {
                    if depth == 0 {
                        return i;
                    }
                    depth -= 1;
                }
                Tok::Punct(Punct::Comma) if depth == 0 => return i,
                _ => {}
            }
            i += 1;
        }
        end
    }

    // ---- class linting ---------------------------------------------------

    /// Lint a class declaration/expression head+body starting at the `class`
    /// keyword: reject a heritage *expression*, computed member names, static
    /// blocks, and decorators (all execute at definition time).
    fn lint_class(&mut self, class_kw: usize) {
        // Find the class body `{`.
        let mut i = class_kw + 1;
        // Optional name.
        if self.is_ident(i) && !self.is_kw(i, "extends") {
            i += 1;
        }
        // `extends <heritage>`: must be absent or a bare identifier.
        if self.is_kw(i, "extends") {
            let base = i + 1;
            // A bare `extends Base {` is fine; anything else (call, member
            // access, expression) executes at definition time.
            let ok_bare = self.is_ident(base)
                && (self.is_punct(base + 1, Punct::LBrace) || self.newline_before_brace(base + 1));
            if !ok_bare {
                let sp = self
                    .toks
                    .get(base)
                    .map(|t| self.span(*t))
                    .unwrap_or(self.span(self.toks[i]));
                self.push(
                    Diagnostic::new(
                        ErrCode::FfiToplevel,
                        sp,
                        "a class `extends` heritage expression evaluates at definition time",
                    )
                    .note(TOPLEVEL_NOTE)
                    .help("`extends` must be absent or a bare reference to an earlier top-level class declaration"),
                );
            }
            i = base;
        }
        let Some(open) = self.find_brace_from(i) else {
            return;
        };
        let Some(close) = self.matching(open, self.toks.len()) else {
            return;
        };
        // Walk class members at body depth 1 for banned forms.
        let mut depth = 0i32;
        let mut j = open;
        while j < close {
            let tk = self.toks[j];
            match tk.kind {
                Tok::Punct(Punct::LBrace) => depth += 1,
                Tok::Punct(Punct::RBrace) => depth -= 1,
                Tok::Punct(Punct::LBracket) if depth == 1 => {
                    self.push(
                        Diagnostic::new(
                            ErrCode::FfiToplevel,
                            self.span(tk),
                            "a computed class member name evaluates at definition time",
                        )
                        .note(TOPLEVEL_NOTE),
                    );
                    return;
                }
                Tok::Punct(Punct::Op) if self.text(tk) == "@" && depth <= 1 => {
                    self.push(
                        Diagnostic::new(
                            ErrCode::FfiToplevel,
                            self.span(tk),
                            "a class decorator evaluates at definition time",
                        )
                        .note(TOPLEVEL_NOTE),
                    );
                    return;
                }
                Tok::Ident
                    if depth == 1
                        && self.text(tk) == "static"
                        && self.is_punct(j + 1, Punct::LBrace) =>
                {
                    self.push(
                        Diagnostic::new(
                            ErrCode::FfiToplevel,
                            self.span(tk),
                            "a class static initializer block executes at definition time",
                        )
                        .note(TOPLEVEL_NOTE),
                    );
                    return;
                }
                _ => {}
            }
            j += 1;
        }
    }

    fn newline_before_brace(&self, from: usize) -> bool {
        // Heuristic: an `extends Base` with the body brace on the next line.
        (from..self.toks.len())
            .take(3)
            .any(|i| self.is_punct(i, Punct::LBrace))
    }

    fn find_brace_from(&self, from: usize) -> Option<usize> {
        (from..self.toks.len()).find(|&i| self.is_punct(i, Punct::LBrace))
    }

    // ---- structural helpers ----------------------------------------------

    /// Skip a `function`/`class` declaration or expression: header + balanced
    /// `{ body }`. Returns the index just past the closing brace.
    ///
    /// The body-brace search is HEADER-AWARE: for a `function` the parameter
    /// list may itself contain `{` (destructured params `f({a})`, default
    /// params `f(a = {})`, class-expression defaults), so the search first
    /// skips past the parameter list's matching `)` and only then takes the
    /// body `{` — never a brace inside the params.
    fn skip_func_or_class(&self, kw: usize) -> usize {
        let open = if self.is_kw(kw, "function") {
            self.fn_body_brace(kw)
        } else {
            self.find_brace_from(kw)
        };
        let Some(open) = open else {
            return self.stmt_end_pure(kw);
        };
        self.matching(open, self.toks.len())
            .map(|c| c + 1)
            .unwrap_or(self.toks.len())
    }

    /// The body `{` of a `function` starting at its keyword: skip the optional
    /// `*`, the optional name, then the balanced `( params )`, then expect the
    /// body brace.
    fn fn_body_brace(&self, fn_kw: usize) -> Option<usize> {
        let mut i = fn_kw + 1;
        if self.op_text(i) == Some("*") {
            i += 1;
        }
        if self.is_ident(i) {
            i += 1;
        }
        if self.is_punct(i, Punct::LParen) {
            let close = self.matching(i, self.toks.len())?;
            i = close + 1;
        }
        if self.is_punct(i, Punct::LBrace) {
            Some(i)
        } else {
            // Malformed header: fall back to the next brace (the progress
            // guarantee in the scan loop bounds any residual damage).
            self.find_brace_from(i)
        }
    }

    fn next_lparen(&self, from: usize) -> Option<usize> {
        (from..self.toks.len()).find(|&i| self.is_punct(i, Punct::LParen))
    }

    fn find_eq(&self, from: usize, end: usize) -> Option<usize> {
        let mut depth = 0i32;
        for i in from..end {
            match self.toks[i].kind {
                Tok::Punct(Punct::LParen | Punct::LBracket | Punct::LBrace) => depth += 1,
                Tok::Punct(Punct::RParen | Punct::RBracket | Punct::RBrace) => depth -= 1,
                Tok::Punct(Punct::Eq) if depth == 0 => return Some(i),
                _ => {}
            }
        }
        None
    }

    /// The index of the bracket matching the opener at `open` (any of
    /// `(`/`[`/`{`), searching up to `limit`.
    fn matching(&self, open: usize, limit: usize) -> Option<usize> {
        let mut depth = 0i32;
        for i in open..limit.min(self.toks.len()) {
            match self.toks[i].kind {
                Tok::Punct(Punct::LParen | Punct::LBracket | Punct::LBrace) => depth += 1,
                Tok::Punct(Punct::RParen | Punct::RBracket | Punct::RBrace) => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(i);
                    }
                }
                _ => {}
            }
        }
        None
    }

    /// End of the statement starting at `pos`: the index just past a depth-0
    /// `;`, or an ASI boundary (a newline before a statement-starter), or EOF.
    fn stmt_end(&self, pos: usize) -> usize {
        self.stmt_end_pure(pos)
    }

    fn stmt_end_pure(&self, pos: usize) -> usize {
        let mut depth = 0i32;
        let mut i = pos;
        let n = self.toks.len();
        while i < n {
            match self.toks[i].kind {
                Tok::Punct(Punct::LParen | Punct::LBracket | Punct::LBrace) => depth += 1,
                Tok::Punct(Punct::RParen | Punct::RBracket | Punct::RBrace) => {
                    if depth == 0 {
                        return i;
                    }
                    depth -= 1;
                }
                Tok::Punct(Punct::Semi) if depth == 0 => return i + 1,
                _ => {}
            }
            if depth == 0 {
                if i + 1 >= n {
                    return n;
                }
                if self.newline_between(i, i + 1) && self.starts_statement(i + 1) {
                    return i + 1;
                }
            }
            i += 1;
        }
        n
    }

    fn starts_statement(&self, i: usize) -> bool {
        self.toks.get(i).is_some_and(|t| {
            t.kind == Tok::Ident
                && matches!(
                    self.text(*t),
                    "import"
                        | "export"
                        | "const"
                        | "let"
                        | "var"
                        | "function"
                        | "async"
                        | "class"
                        | "return"
                        | "if"
                        | "for"
                        | "while"
                        | "switch"
                        | "try"
                        | "throw"
                        | "do"
                        | "break"
                        | "continue"
                )
        })
    }
}

// ---- specifier classification ------------------------------------------

fn classify_spec(spec: &str) -> ImportClass {
    if spec.starts_with("./") || spec.starts_with("../") {
        ImportClass::Relative
    } else {
        ImportClass::Bare
    }
}

/// Whether an object-key token text (identifier or quoted string) names
/// `__proto__`.
fn is_proto_key(text: &str) -> bool {
    text == "__proto__" || text == "\"__proto__\"" || text == "'__proto__'"
}

fn unquote(s: &str) -> String {
    let bytes = s.as_bytes();
    if bytes.len() >= 2 {
        let q = bytes[0];
        if (q == b'"' || q == b'\'' || q == b'`') && bytes[bytes.len() - 1] == q {
            return s[1..s.len() - 1].to_string();
        }
    }
    s.to_string()
}

// ---- diagnostic constructors -------------------------------------------

const TOPLEVEL_NOTE: &str = "allowed at top level: import; export; (async) function declarations; `const` with a pure initializer (literal / array / object / arrow / function expression; imported names only as bare aliases); class declarations without computed names, static blocks, decorators, or an `extends` expression";

fn toplevel_expr(span: Span) -> Diagnostic {
    Diagnostic::new(
        ErrCode::FfiToplevel,
        span,
        "companion top level must only declare and export — this statement runs at chunk load",
    )
    .note(TOPLEVEL_NOTE)
    .help("expose it as an Effect and sequence it from `main`, or opt out via devtype.json `ffi.allowUnsafeTopLevel` + the first-line pragma")
}

fn toplevel_call(span: Span) -> Diagnostic {
    Diagnostic::new(
        ErrCode::FfiToplevel,
        span,
        "top-level call — executes on import, defeating the tree-shaking theorem",
    )
    .note(TOPLEVEL_NOTE)
    .help("expose it as an Effect and sequence it from `main`")
}

fn toplevel_new(span: Span) -> Diagnostic {
    Diagnostic::new(
        ErrCode::FfiToplevel,
        span,
        "top-level `new` allocates at chunk load",
    )
    .note(TOPLEVEL_NOTE)
}

fn toplevel_member(span: Span) -> Diagnostic {
    Diagnostic::new(
        ErrCode::FfiToplevel,
        span,
        "member access is never a pure initializer — it invokes getters / `valueOf` at chunk load",
    )
    .note(TOPLEVEL_NOTE)
}

fn toplevel_index(span: Span) -> Diagnostic {
    Diagnostic::new(
        ErrCode::FfiToplevel,
        span,
        "computed indexing is never a pure initializer — it runs at chunk load",
    )
    .note(TOPLEVEL_NOTE)
}

fn toplevel_assign(span: Span) -> Diagnostic {
    Diagnostic::new(
        ErrCode::FfiToplevel,
        span,
        "top-level assignment mutates at chunk load",
    )
    .note(TOPLEVEL_NOTE)
}

fn toplevel_letvar(span: Span, kw: &str) -> Diagnostic {
    Diagnostic::new(
        ErrCode::FfiToplevel,
        span,
        format!("top-level `{kw}` is banned — a module-mutable binding is the hidden-state footgun"),
    )
    .note(TOPLEVEL_NOTE)
    .help("use a load-time-pure `const` object whose properties are mutated only inside exported `Effect` thunks")
}

fn tla(span: Span) -> Diagnostic {
    Diagnostic::new(
        ErrCode::FfiTla,
        span,
        "top-level `await` in a companion makes the whole chunk async and breaks loader-dedup soundness",
    )
    .note("top-level await is not covered by the `ffi.allowUnsafeTopLevel` opt-out — DevType modules cannot have it, and companions cannot either")
}

fn cjs(span: Span, what: &str) -> Diagnostic {
    Diagnostic::new(
        ErrCode::FfiCjs,
        span,
        format!("`{what}` — companions are ES modules, not CommonJS"),
    )
    .help("import the CJS package with an ESM `import` statement and let the host interop rules apply")
}

// ---- digest ------------------------------------------------------------

fn compute_digest(
    exports: &[Export],
    imports: &[Import],
    has_eval: bool,
    optout: bool,
) -> [u8; 32] {
    use std::fmt::Write;
    let mut lines: Vec<String> = Vec::new();
    for e in exports {
        let arity = match e.arity {
            Arity::Known {
                count,
                has_rest_or_default,
            } => format!("{count}{}", if has_rest_or_default { "+" } else { "" }),
            Arity::Unknown => "unknown".to_string(),
        };
        lines.push(format!(
            "E {} {} {} {}",
            e.name,
            e.kind.token(),
            arity,
            e.is_async as u8
        ));
    }
    for im in imports {
        lines.push(format!(
            "I {} {} {}",
            im.spec,
            if im.class == ImportClass::Relative {
                "rel"
            } else {
                "bare"
            },
            im.is_reexport as u8
        ));
    }
    lines.sort();
    let mut buf = String::new();
    for l in &lines {
        let _ = writeln!(buf, "{l}");
    }
    let _ = writeln!(buf, "eval {}", has_eval as u8);
    let _ = writeln!(buf, "optout {}", optout as u8);
    *blake3::hash(buf.as_bytes()).as_bytes()
}

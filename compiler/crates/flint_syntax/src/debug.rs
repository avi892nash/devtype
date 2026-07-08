//! A tiny S-expression printer over the [`crate::ast`] arena, for tests.
//!
//! This is deliberately NOT the language pretty-printer (slice B owns that): it
//! renders the *shape* of a parsed node as a parenthesized S-expression so
//! table-driven tests can assert structure (precedence nesting, OpChain
//! flatness, record-vs-block dispatch, …) without depending on source
//! formatting. Spans are omitted; identifier text is resolved through the
//! interner.

use flint_base::Interner;

use crate::ast::*;

/// Recursion cap for the debug S-expression printer, matching the parser's
/// [`crate::parser::MAX_PARSE_DEPTH`]. Like the canonical printer, the debug
/// walker only ever sees trees the parser already built (bounded by the parse
/// limit), so a matching cap keeps rendering stack-safe; on breach it emits a
/// `(too-deep)` placeholder instead of recursing.
const MAX_DEBUG_DEPTH: u32 = crate::parser::MAX_PARSE_DEPTH + 16;

/// Render an expression node as an S-expression string.
pub fn expr_sexp(ast: &Ast, interner: &Interner, id: ExprId) -> String {
    let mut p = Printer {
        ast,
        interner,
        rec_depth: 0,
    };
    let mut out = String::new();
    p.expr(&mut out, id);
    out
}

/// Render a type node as an S-expression string.
pub fn type_sexp(ast: &Ast, interner: &Interner, id: TypeId) -> String {
    let mut p = Printer {
        ast,
        interner,
        rec_depth: 0,
    };
    let mut out = String::new();
    p.ty(&mut out, id);
    out
}

/// Render a pattern node as an S-expression string.
pub fn pat_sexp(ast: &Ast, interner: &Interner, id: PatId) -> String {
    let mut p = Printer {
        ast,
        interner,
        rec_depth: 0,
    };
    let mut out = String::new();
    p.pat(&mut out, id);
    out
}

/// Render a block as an S-expression string.
pub fn block_sexp(ast: &Ast, interner: &Interner, block: &Block) -> String {
    let mut p = Printer {
        ast,
        interner,
        rec_depth: 0,
    };
    let mut out = String::new();
    p.block(&mut out, block);
    out
}

/// Render a whole file as an S-expression string (module header, imports,
/// declarations). Span-insensitive: used both for AST snapshots and as the
/// structural-equality oracle for the round-trip property test.
pub fn file_sexp(ast: &Ast, interner: &Interner, file: &File) -> String {
    let mut p = Printer {
        ast,
        interner,
        rec_depth: 0,
    };
    let mut out = String::new();
    p.file(&mut out, file);
    out
}

/// Render a single declaration as an S-expression string.
pub fn decl_sexp(ast: &Ast, interner: &Interner, id: DeclId) -> String {
    let mut p = Printer {
        ast,
        interner,
        rec_depth: 0,
    };
    let mut out = String::new();
    p.decl(&mut out, id);
    out
}

struct Printer<'a> {
    ast: &'a Ast,
    interner: &'a Interner,
    rec_depth: u32,
}

impl Printer<'_> {
    fn sym(&self, s: flint_base::Symbol) -> String {
        self.interner.resolve(s).to_string()
    }

    fn path(&self, segs: &[PathSeg]) -> String {
        segs.iter()
            .map(|s| self.sym(s.name))
            .collect::<Vec<_>>()
            .join(".")
    }

    fn expr(&mut self, out: &mut String, id: ExprId) {
        if self.rec_depth >= MAX_DEBUG_DEPTH {
            out.push_str("(too-deep)");
            return;
        }
        self.rec_depth += 1;
        self.expr_inner(out, id);
        self.rec_depth -= 1;
    }

    fn expr_inner(&mut self, out: &mut String, id: ExprId) {
        match &self.ast.expr(id).kind {
            ExprKind::Lit(l) => self.lit(out, l),
            ExprKind::InterpStr(parts) => {
                out.push_str("(interp");
                for part in parts {
                    match part {
                        StrPart::Str(s) => {
                            out.push_str(" (str ");
                            out.push_str(&quote(&self.sym(*s)));
                            out.push(')');
                        }
                        StrPart::Expr(e) => {
                            out.push(' ');
                            self.expr(out, *e);
                        }
                    }
                }
                out.push(')');
            }
            ExprKind::Template(parts) => {
                out.push_str("(template");
                for part in parts {
                    match part {
                        StrPart::Str(s) => {
                            out.push_str(" (str ");
                            out.push_str(&quote(&self.sym(*s)));
                            out.push(')');
                        }
                        StrPart::Expr(e) => {
                            out.push(' ');
                            self.expr(out, *e);
                        }
                    }
                }
                out.push(')');
            }
            ExprKind::Ident(s) => {
                out.push_str("(id ");
                out.push_str(&self.sym(*s));
                out.push(')');
            }
            ExprKind::Ctor { path, type_args } => {
                out.push_str("(ctor ");
                out.push_str(&self.path(path));
                for t in type_args {
                    out.push_str(" <");
                    self.ty(out, *t);
                    out.push('>');
                }
                out.push(')');
            }
            ExprKind::OpChain { first, rest } => {
                out.push_str("(opchain ");
                self.expr(out, *first);
                for link in rest {
                    out.push_str(" [");
                    out.push_str(&self.sym(link.op));
                    out.push(' ');
                    self.expr(out, link.rhs);
                    out.push(']');
                }
                out.push(')');
            }
            ExprKind::Binary { op, lhs, rhs } => {
                out.push('(');
                out.push_str(op.name());
                out.push(' ');
                self.expr(out, *lhs);
                out.push(' ');
                self.expr(out, *rhs);
                out.push(')');
            }
            ExprKind::Unary { op, operand } => {
                out.push('(');
                out.push_str(op.name());
                out.push(' ');
                self.expr(out, *operand);
                out.push(')');
            }
            ExprKind::Try(e) => self.unary_form(out, "try?", *e),
            ExprKind::Unwrap(e) => self.unary_form(out, "unwrap!", *e),
            ExprKind::Call { callee, args } => {
                out.push_str("(call ");
                self.expr(out, *callee);
                for a in args {
                    out.push(' ');
                    self.expr(out, *a);
                }
                out.push(')');
            }
            ExprKind::Field { base, name } => {
                out.push_str("(field ");
                self.expr(out, *base);
                out.push(' ');
                out.push_str(&self.sym(*name));
                out.push(')');
            }
            ExprKind::Index { base, index } => {
                out.push_str("(index ");
                self.expr(out, *base);
                out.push(' ');
                self.expr(out, *index);
                out.push(')');
            }
            ExprKind::Paren(e) => self.unary_form(out, "paren", *e),
            ExprKind::Tuple(elems) => {
                out.push_str("(tuple");
                for e in elems {
                    out.push(' ');
                    self.expr(out, *e);
                }
                out.push(')');
            }
            ExprKind::Record {
                ctor,
                fields,
                spread,
            } => {
                out.push_str("(record");
                if let Some(path) = ctor {
                    out.push_str(" :ctor ");
                    out.push_str(&self.path(path));
                }
                for f in fields {
                    out.push_str(" (");
                    out.push_str(&self.sym(f.name));
                    match f.value {
                        Some(v) => {
                            out.push(' ');
                            self.expr(out, v);
                        }
                        None => out.push_str(" :shorthand"),
                    }
                    out.push(')');
                }
                if let Some(s) = spread {
                    out.push_str(" (spread ");
                    self.expr(out, *s);
                    out.push(')');
                }
                out.push(')');
            }
            ExprKind::Array(elems) => {
                out.push_str("(array");
                for e in elems {
                    out.push(' ');
                    self.expr(out, *e);
                }
                out.push(')');
            }
            ExprKind::If {
                cond,
                then_block,
                else_,
            } => {
                out.push_str("(if ");
                self.expr(out, *cond);
                out.push(' ');
                self.block(out, then_block);
                if let Some(e) = else_ {
                    out.push_str(" (else ");
                    self.expr(out, *e);
                    out.push(')');
                }
                out.push(')');
            }
            ExprKind::Match { scrutinee, arms } => {
                out.push_str("(match ");
                self.expr(out, *scrutinee);
                for arm in arms {
                    out.push_str(" (arm ");
                    self.pat(out, arm.pat);
                    if let Some(g) = arm.guard {
                        out.push_str(" :if ");
                        self.expr(out, g);
                    }
                    out.push_str(" => ");
                    self.expr(out, arm.body);
                    out.push(')');
                }
                out.push(')');
            }
            ExprKind::Do { stmts, trailing } => {
                out.push_str("(do");
                for s in stmts {
                    out.push(' ');
                    self.do_stmt(out, s);
                }
                out.push_str(" (result ");
                self.expr(out, *trailing);
                out.push(')');
                out.push(')');
            }
            ExprKind::Pure(e) => self.unary_form(out, "pure", *e),
            ExprKind::TryExpr(e) => self.unary_form(out, "try", *e),
            ExprKind::TryCatch {
                try_block,
                binder,
                catch_ty,
                catch_block,
            } => {
                out.push_str("(try-catch ");
                self.block(out, try_block);
                out.push_str(" (catch ");
                out.push_str(&self.sym(*binder));
                out.push_str(": ");
                self.ty(out, *catch_ty);
                out.push(' ');
                self.block(out, catch_block);
                out.push(')');
                out.push(')');
            }
            ExprKind::Await(e) => self.unary_form(out, "await", *e),
            ExprKind::Lambda { params, body } => {
                out.push_str("(lambda (");
                for (i, p) in params.iter().enumerate() {
                    if i > 0 {
                        out.push(' ');
                    }
                    match p.name {
                        Some(n) => out.push_str(&self.sym(n)),
                        None => out.push('_'),
                    }
                    if let Some(t) = p.ty {
                        out.push_str(": ");
                        self.ty(out, t);
                    }
                }
                out.push_str(") ");
                self.expr(out, *body);
                out.push(')');
            }
            ExprKind::DynImport(path) => {
                out.push_str("(import ");
                out.push_str(&self.path(path));
                out.push(')');
            }
            ExprKind::Block(b) => self.block(out, b),
            ExprKind::Error => out.push_str("(error)"),
        }
    }

    fn unary_form(&mut self, out: &mut String, tag: &str, e: ExprId) {
        out.push('(');
        out.push_str(tag);
        out.push(' ');
        self.expr(out, e);
        out.push(')');
    }

    fn lit(&self, out: &mut String, l: &Lit) {
        match l {
            Lit::Int(s) => {
                out.push_str("(int ");
                out.push_str(&self.sym(*s));
                out.push(')');
            }
            Lit::Number(s) => {
                out.push_str("(num ");
                out.push_str(&self.sym(*s));
                out.push(')');
            }
            Lit::Str(s) => {
                out.push_str("(strlit ");
                out.push_str(&self.sym(*s));
                out.push(')');
            }
            Lit::Char(s) => {
                out.push_str("(char ");
                out.push_str(&self.sym(*s));
                out.push(')');
            }
            Lit::Bool(b) => {
                out.push_str(if *b { "(bool true)" } else { "(bool false)" });
            }
            Lit::Unit => out.push_str("(unit)"),
        }
    }

    fn do_stmt(&mut self, out: &mut String, s: &DoStmt) {
        match s {
            DoStmt::Bind { pat, value, .. } => {
                out.push_str("(bind ");
                self.pat(out, *pat);
                out.push_str(" <- ");
                self.expr(out, *value);
                out.push(')');
            }
            DoStmt::Let { pat, value, .. } => {
                out.push_str("(let ");
                self.pat(out, *pat);
                out.push_str(" = ");
                self.expr(out, *value);
                out.push(')');
            }
            DoStmt::For {
                pat, iter, body, ..
            } => {
                out.push_str("(for ");
                self.pat(out, *pat);
                out.push_str(" in ");
                self.expr(out, *iter);
                out.push(' ');
                self.block(out, body);
                out.push(')');
            }
            DoStmt::Expr(e) => {
                out.push_str("(expr ");
                self.expr(out, *e);
                out.push(')');
            }
        }
    }

    fn block(&mut self, out: &mut String, b: &Block) {
        out.push_str("(block");
        for s in &b.stmts {
            out.push(' ');
            self.stmt(out, s);
        }
        if let Some(t) = b.trailing {
            out.push_str(" (result ");
            self.expr(out, t);
            out.push(')');
        }
        out.push(')');
    }

    fn stmt(&mut self, out: &mut String, s: &Stmt) {
        match s {
            Stmt::Let { pat, ty, value, .. } => {
                out.push_str("(let ");
                self.pat(out, *pat);
                if let Some(t) = ty {
                    out.push_str(" : ");
                    self.ty(out, *t);
                }
                out.push_str(" = ");
                self.expr(out, *value);
                out.push(')');
            }
            Stmt::For {
                pat, iter, body, ..
            } => {
                out.push_str("(for ");
                self.pat(out, *pat);
                out.push_str(" in ");
                self.expr(out, *iter);
                out.push(' ');
                self.block(out, body);
                out.push(')');
            }
            Stmt::Return { value, .. } => {
                out.push_str("(return");
                if let Some(v) = value {
                    out.push(' ');
                    self.expr(out, *v);
                }
                out.push(')');
            }
            Stmt::Expr(e) => {
                out.push_str("(expr ");
                self.expr(out, *e);
                out.push(')');
            }
        }
    }

    fn ty(&mut self, out: &mut String, id: TypeId) {
        if self.rec_depth >= MAX_DEBUG_DEPTH {
            out.push_str("(too-deep)");
            return;
        }
        self.rec_depth += 1;
        self.ty_inner(out, id);
        self.rec_depth -= 1;
    }

    fn ty_inner(&mut self, out: &mut String, id: TypeId) {
        match &self.ast.type_(id).kind {
            TypeKind::Fn {
                params,
                ret,
                throws,
            } => {
                out.push_str("(fn (");
                for (i, p) in params.iter().enumerate() {
                    if i > 0 {
                        out.push(' ');
                    }
                    self.ty(out, *p);
                }
                out.push_str(") -> ");
                self.ty(out, *ret);
                if let Some(t) = throws {
                    out.push_str(" throws ");
                    self.ty(out, *t);
                }
                out.push(')');
            }
            TypeKind::App { head, args } => {
                out.push_str("(app ");
                out.push_str(&self.path(head));
                for a in args {
                    out.push(' ');
                    self.ty(out, *a);
                }
                out.push(')');
            }
            TypeKind::Record { fields, row_tail } => {
                out.push_str("(rec");
                for f in fields {
                    out.push_str(" (");
                    if f.exported {
                        out.push_str("export ");
                    }
                    out.push_str(&self.sym(f.name));
                    out.push_str(": ");
                    self.ty(out, f.ty);
                    out.push(')');
                }
                if let Some(r) = row_tail {
                    out.push_str(" | ");
                    out.push_str(&self.sym(*r));
                }
                out.push(')');
            }
            TypeKind::Tuple(elems) => {
                out.push_str("(tup");
                for e in elems {
                    out.push(' ');
                    self.ty(out, *e);
                }
                out.push(')');
            }
            TypeKind::Var(s) => {
                out.push_str("(var ");
                out.push_str(&self.sym(*s));
                out.push(')');
            }
            TypeKind::Error => out.push_str("(error)"),
        }
    }

    fn pat(&mut self, out: &mut String, id: PatId) {
        if self.rec_depth >= MAX_DEBUG_DEPTH {
            out.push_str("(too-deep)");
            return;
        }
        self.rec_depth += 1;
        self.pat_inner(out, id);
        self.rec_depth -= 1;
    }

    fn pat_inner(&mut self, out: &mut String, id: PatId) {
        match &self.ast.pat(id).kind {
            PatKind::Wildcard => out.push('_'),
            PatKind::Lit(l) => self.lit(out, l),
            PatKind::Bind(s) => {
                out.push_str("(bind ");
                out.push_str(&self.sym(*s));
                out.push(')');
            }
            PatKind::Variant { name, payload } => {
                out.push_str("(variant ");
                out.push_str(&self.sym(*name));
                for p in payload {
                    out.push(' ');
                    self.pat(out, *p);
                }
                out.push(')');
            }
            PatKind::Record { fields, has_rest } => {
                out.push_str("(recpat");
                for f in fields {
                    out.push_str(" (");
                    out.push_str(&self.sym(f.name));
                    if let Some(p) = f.pat {
                        out.push_str(": ");
                        self.pat(out, p);
                    }
                    out.push(')');
                }
                if *has_rest {
                    out.push_str(" ..");
                }
                out.push(')');
            }
            PatKind::Array { elems, has_rest } => {
                out.push_str("(arrpat");
                for p in elems {
                    out.push(' ');
                    self.pat(out, *p);
                }
                if *has_rest {
                    out.push_str(" ..");
                }
                out.push(')');
            }
            PatKind::Tuple(elems) => {
                out.push_str("(tuppat");
                for p in elems {
                    out.push(' ');
                    self.pat(out, *p);
                }
                out.push(')');
            }
            PatKind::Error => out.push_str("(error)"),
        }
    }

    // ---- declarations / imports / modules --------------------------------

    fn file(&mut self, out: &mut String, file: &File) {
        out.push_str("(file (module ");
        out.push_str(&self.path(&file.module_path));
        out.push(')');
        for imp in &file.imports {
            out.push(' ');
            self.import(out, imp);
        }
        for &d in &file.decls {
            out.push(' ');
            self.decl(out, d);
        }
        out.push(')');
    }

    fn import(&mut self, out: &mut String, imp: &Import) {
        out.push_str("(import ");
        out.push_str(&self.path(&imp.path));
        match &imp.tail {
            Some(ImportTail::Alias(a)) => {
                out.push_str(" (as ");
                out.push_str(&self.sym(*a));
                out.push(')');
            }
            Some(ImportTail::Items(items)) => {
                out.push_str(" (items");
                for it in items {
                    out.push_str(" (");
                    out.push_str(&self.sym(it.name));
                    if let Some(a) = it.alias {
                        out.push_str(" as ");
                        out.push_str(&self.sym(a));
                    }
                    out.push(')');
                }
                out.push(')');
            }
            None => {}
        }
        for a in &imp.attrs {
            out.push_str(" (attr ");
            out.push_str(&self.sym(a.key));
            out.push(' ');
            out.push_str(&self.sym(a.value));
            out.push(')');
        }
        out.push(')');
    }

    fn decl(&mut self, out: &mut String, id: DeclId) {
        let decl = self.ast.decl(id);
        let exported = decl.exported;
        let kind = decl.kind.clone();
        out.push('(');
        if exported {
            out.push_str("export ");
        }
        self.decl_kind(out, &kind);
        out.push(')');
    }

    fn method_name(&self, name: MethodName) -> String {
        match name {
            MethodName::Ident(s) => self.sym(s),
            MethodName::Pure => "pure".to_string(),
        }
    }

    fn generics(&mut self, out: &mut String, generics: &[GenericParam]) {
        if generics.is_empty() {
            return;
        }
        out.push_str(" (generics");
        for g in generics {
            out.push(' ');
            out.push_str(&self.sym(g.name));
            for b in &g.bounds {
                out.push(':');
                out.push_str(&self.sym(*b));
            }
        }
        out.push(')');
    }

    fn params(&mut self, out: &mut String, params: &[Param]) {
        out.push_str(" (params");
        for p in params {
            out.push_str(" (");
            out.push_str(&self.sym(p.name));
            out.push(' ');
            self.ty(out, p.ty);
            out.push(')');
        }
        out.push(')');
    }

    fn fn_decl(&mut self, out: &mut String, f: &FnDecl) {
        out.push_str("fn ");
        if f.is_async {
            out.push_str("async ");
        }
        out.push_str(&self.method_name(f.name));
        self.generics(out, &f.generics);
        self.params(out, &f.params);
        out.push_str(" -> ");
        self.ty(out, f.ret);
        if let Some(t) = f.throws {
            out.push_str(" throws ");
            self.ty(out, t);
        }
        out.push_str(" (body ");
        self.expr(out, f.body);
        out.push(')');
    }

    fn decl_kind(&mut self, out: &mut String, kind: &DeclKind) {
        match kind {
            DeclKind::TypeAlias { name, generics, ty } => {
                out.push_str("typealias ");
                out.push_str(&self.sym(*name));
                self.generics(out, generics);
                out.push_str(" = ");
                self.ty(out, *ty);
            }
            DeclKind::Record {
                name,
                generics,
                body,
            } => {
                out.push_str("record ");
                out.push_str(&self.sym(*name));
                self.generics(out, generics);
                out.push_str(" = ");
                self.ty(out, *body);
            }
            DeclKind::Enum {
                name,
                generics,
                variants,
            } => {
                out.push_str("enum ");
                out.push_str(&self.sym(*name));
                self.generics(out, generics);
                for v in variants {
                    out.push_str(" (variant ");
                    if v.exported {
                        out.push_str("export ");
                    }
                    out.push_str(&self.sym(v.name));
                    match &v.payload {
                        VariantPayload::None => {}
                        VariantPayload::Tuple(tys) => {
                            for t in tys {
                                out.push(' ');
                                self.ty(out, *t);
                            }
                        }
                        VariantPayload::Record(r) => {
                            out.push(' ');
                            self.ty(out, *r);
                        }
                    }
                    out.push(')');
                }
            }
            DeclKind::Trait {
                name,
                generics,
                items,
            } => {
                out.push_str("trait ");
                out.push_str(&self.sym(*name));
                self.trait_generics(out, generics);
                for it in items {
                    out.push_str(" (item ");
                    out.push_str(&self.method_name(it.name));
                    self.generics(out, &it.generics);
                    self.params(out, &it.params);
                    out.push_str(" -> ");
                    self.ty(out, it.ret);
                    if let Some(t) = it.throws {
                        out.push_str(" throws ");
                        self.ty(out, t);
                    }
                    if let Some(b) = it.default {
                        out.push_str(" (default ");
                        self.expr(out, b);
                        out.push(')');
                    }
                    out.push(')');
                }
            }
            DeclKind::Impl {
                generics,
                trait_name,
                target,
                items,
            } => {
                out.push_str("impl");
                self.generics(out, generics);
                out.push(' ');
                out.push_str(&self.sym(*trait_name));
                out.push('<');
                self.impl_target(out, target);
                out.push('>');
                for f in items {
                    out.push_str(" (");
                    self.fn_decl(out, f);
                    out.push(')');
                }
            }
            DeclKind::Fn(f) => self.fn_decl(out, f),
            DeclKind::Let { name, ty, value } => {
                out.push_str("let ");
                out.push_str(&self.sym(*name));
                out.push_str(" : ");
                self.ty(out, *ty);
                out.push_str(" = ");
                self.expr(out, *value);
            }
            DeclKind::Foreign(fd) => self.foreign(out, fd),
            DeclKind::Derive {
                trait_name,
                ty_name,
            } => {
                out.push_str("derive ");
                out.push_str(&self.sym(*trait_name));
                out.push('<');
                out.push_str(&self.sym(*ty_name));
                out.push('>');
            }
            DeclKind::Fixity {
                assoc,
                prec,
                function,
                has_hole,
                op,
            } => {
                out.push_str(match assoc {
                    FixityAssoc::Left => "infixl ",
                    FixityAssoc::Right => "infixr ",
                    FixityAssoc::None => "infix ",
                });
                out.push_str(&self.sym(*prec));
                out.push(' ');
                out.push_str(&self.sym(*function));
                if *has_hole {
                    out.push_str("(_, ...)");
                }
                out.push_str(" as ");
                out.push_str(&self.sym(*op));
            }
            DeclKind::ModuleBlock { name, decls } => {
                out.push_str("module ");
                out.push_str(&self.sym(*name));
                for &d in decls {
                    out.push(' ');
                    self.decl(out, d);
                }
            }
            DeclKind::ReExport(re) => {
                out.push_str("reexport");
                if re.star {
                    out.push_str(" *");
                }
                for it in &re.items {
                    out.push_str(" (");
                    if it.is_type {
                        out.push_str("type ");
                    }
                    out.push_str(&self.sym(it.name));
                    if let Some(a) = it.alias {
                        out.push_str(" as ");
                        out.push_str(&self.sym(a));
                    }
                    out.push(')');
                }
                if let Some(from) = &re.from {
                    out.push_str(" from ");
                    out.push_str(&self.path(from));
                }
            }
            DeclKind::Error => out.push_str("error"),
        }
    }

    fn trait_generics(&mut self, out: &mut String, generics: &[TraitGenericParam]) {
        if generics.is_empty() {
            return;
        }
        out.push_str(" (generics");
        for g in generics {
            out.push(' ');
            out.push_str(&self.sym(g.name));
            if g.holes > 0 {
                out.push('<');
                for h in 0..g.holes {
                    if h > 0 {
                        out.push(',');
                    }
                    out.push('_');
                }
                out.push('>');
            }
            for b in &g.bounds {
                out.push(':');
                out.push_str(&self.sym(*b));
            }
        }
        out.push(')');
    }

    fn impl_target(&mut self, out: &mut String, target: &ImplTarget) {
        out.push_str(&self.sym(target.head));
        if !target.args.is_empty() {
            out.push('<');
            for (i, a) in target.args.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                match a {
                    ImplArg::Hole => out.push('_'),
                    ImplArg::Type(t) => self.ty(out, *t),
                }
            }
            out.push('>');
        }
    }

    fn foreign(&mut self, out: &mut String, fd: &ForeignDecl) {
        out.push_str("foreign ");
        match fd {
            ForeignDecl::Fn {
                is_async,
                name,
                generics,
                params,
                ret,
                throws,
            } => {
                out.push_str("fn ");
                if *is_async {
                    out.push_str("async ");
                }
                out.push_str(&self.sym(*name));
                self.generics(out, generics);
                self.params(out, params);
                out.push_str(" -> ");
                self.ty(out, *ret);
                if let Some(t) = throws {
                    out.push_str(" throws ");
                    self.ty(out, *t);
                }
            }
            ForeignDecl::Let { name, ty } => {
                out.push_str("let ");
                out.push_str(&self.sym(*name));
                out.push_str(" : ");
                self.ty(out, *ty);
            }
            ForeignDecl::Type { name, generics } => {
                out.push_str("type ");
                out.push_str(&self.sym(*name));
                self.generics(out, generics);
            }
        }
    }
}

/// Wrap a string in double quotes with inner quotes escaped, for the printer.
fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        if c == '"' || c == '\\' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

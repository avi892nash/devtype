//! The canonical Flint pretty-printer (M2 slice B).
//!
//! Renders an [`Ast`] back to canonical Flint source: deterministic,
//! minimal-but-readable, 2-space indentation (matching the repo examples).
//! Parenthesization respects operator precedence so a reparse produces a
//! structurally equal tree (the round-trip property the tests enforce).
//!
//! ## API for M3's `.fli` printer
//!
//! Printing is exposed at several granularities so the interface-file printer
//! (M3) can reuse the exact rendering for a single declaration or signature
//! without re-deriving formatting:
//!
//! - [`print_file`] — a whole module file (header, imports, declarations).
//! - [`print_decl`] — a single top-level declaration by [`DeclId`].
//! - [`print_type`] / [`print_expr`] — a single type / expression.
//! - [`Printer`] — the reusable engine; construct one with [`Printer::new`] and
//!   call its `write_*` methods to compose custom output (e.g. signature-only
//!   rendering for `.fli`).
//!
//! Every public function is pure over `(ast, interner)` and returns a `String`.

use flint_base::{Interner, Symbol};

use crate::ast::*;

const INDENT: &str = "  ";

/// Recursion cap for the pretty-printer, matching the parser's
/// [`crate::parser::MAX_PARSE_DEPTH`]. The printer walks the *same* arena the
/// parser built, and the parser refuses to build a tree deeper than its own
/// limit, so a printer that reaches this depth is walking a pathological tree;
/// we emit a `/*…too deep*/` placeholder rather than recurse into a native
/// stack overflow. A small margin above the parser limit keeps well-formed
/// trees (always <= the parser limit) unaffected.
const MAX_PRINT_DEPTH: u32 = crate::parser::MAX_PARSE_DEPTH + 16;

/// Render a whole module file to canonical Flint source.
pub fn print_file(ast: &Ast, interner: &Interner, file: &File) -> String {
    let mut p = Printer::new(ast, interner);
    p.write_file(file);
    p.finish()
}

/// Render a single top-level declaration to source (no trailing newline).
pub fn print_decl(ast: &Ast, interner: &Interner, id: DeclId) -> String {
    let mut p = Printer::new(ast, interner);
    p.write_decl(id);
    p.finish()
}

/// Render a single type to source.
pub fn print_type(ast: &Ast, interner: &Interner, id: TypeId) -> String {
    let mut p = Printer::new(ast, interner);
    p.write_type(id);
    p.finish()
}

/// Render a single expression to source.
pub fn print_expr(ast: &Ast, interner: &Interner, id: ExprId) -> String {
    let mut p = Printer::new(ast, interner);
    p.write_expr(id);
    p.finish()
}

/// The reusable pretty-printing engine over one arena.
pub struct Printer<'a> {
    ast: &'a Ast,
    interner: &'a Interner,
    out: String,
    depth: usize,
    /// Recursion depth of the expr/type/pattern walk, capped by
    /// [`MAX_PRINT_DEPTH`] so a pathologically deep tree cannot overflow the
    /// stack while rendering.
    rec_depth: u32,
}

impl<'a> Printer<'a> {
    /// Create a printer over `ast`, resolving symbols through `interner`.
    pub fn new(ast: &'a Ast, interner: &'a Interner) -> Printer<'a> {
        Printer {
            ast,
            interner,
            out: String::new(),
            depth: 0,
            rec_depth: 0,
        }
    }

    /// Consume the printer, returning the accumulated source.
    pub fn finish(self) -> String {
        self.out
    }

    // ---- public composition API (for the `.fli` deriver in flint_types) --
    //
    // The interface-file printer (M3) reuses this engine to render single
    // signatures with bodies erased. These thin wrappers expose the private
    // building blocks it needs without duplicating any formatting logic.

    /// Append a raw string to the output.
    pub fn write_str(&mut self, s: &str) {
        self.push(s);
    }

    /// Append a resolved interned symbol.
    pub fn write_sym(&mut self, s: Symbol) {
        let t = self.sym(s);
        self.push(&t);
    }

    /// Write a method/function name (`Ident` or the reserved `pure`).
    pub fn write_method_name(&mut self, name: MethodName) {
        self.method_name(name);
    }

    /// Write a generics clause `<A, B: Bound>` (empty clause prints nothing).
    pub fn write_generics_pub(&mut self, generics: &[GenericParam]) {
        self.write_generics(generics);
    }

    /// Write a trait-head generics clause (with constructor holes).
    pub fn write_trait_generics_pub(&mut self, generics: &[TraitGenericParam]) {
        self.write_trait_generics(generics);
    }

    /// Write a parameter list `(a: T, b: U)`.
    pub fn write_params_pub(&mut self, params: &[Param]) {
        self.write_params(params);
    }

    /// Write an impl target `Head<Arg, _>`.
    pub fn write_impl_target_pub(&mut self, target: &ImplTarget) {
        self.write_impl_target(target);
    }

    /// Write a whole `import` line in canonical form.
    pub fn write_import_pub(&mut self, imp: &Import) {
        self.write_import(imp);
    }

    /// Write the exported *surface* of an enum body: only variants marked
    /// individually `export`, with the abstract ones omitted. Prints the
    /// `{ .. }` block. Used by the `.fli` deriver.
    pub fn write_enum_surface(&mut self, variants: &[Variant]) {
        self.push(" {");
        self.depth += 1;
        for v in variants.iter().filter(|v| v.exported) {
            self.newline();
            self.write_variant(v);
            self.push(",");
        }
        self.depth -= 1;
        self.newline();
        self.push("}");
    }

    /// Write the exported *surface* of a record type: only fields marked
    /// individually `export` (the interface hides the rest, spec §a). `body`
    /// must be a [`TypeKind::Record`]; returns `false` (writing nothing) if it
    /// has no exported field, letting the caller emit the abstract form.
    pub fn write_record_surface(&mut self, body: TypeId) -> bool {
        let TypeKind::Record { fields, row_tail } = &self.ast.type_(body).kind else {
            return false;
        };
        let fields: Vec<RecordTypeField> = fields.iter().filter(|f| f.exported).cloned().collect();
        let row_tail = *row_tail;
        if fields.is_empty() {
            return false;
        }
        self.push("{ ");
        for (i, f) in fields.iter().enumerate() {
            if i > 0 {
                self.push(", ");
            }
            self.push("export ");
            let n = self.sym(f.name);
            self.push(&n);
            self.push(": ");
            self.write_type(f.ty);
        }
        if let Some(r) = row_tail {
            self.push(" | ");
            let t = self.sym(r);
            self.push(&t);
        }
        self.push(" }");
        true
    }

    /// Emit a newline followed by `n` levels of indentation, independent of the
    /// printer's own depth counter. Lets the `.fli` deriver control block
    /// indentation for signatures it assembles itself.
    pub fn write_newline_indent(&mut self, n: usize) {
        self.out.push('\n');
        for _ in 0..n {
            self.out.push_str(INDENT);
        }
    }

    // ---- low-level output helpers ------------------------------------

    fn sym(&self, s: Symbol) -> std::sync::Arc<str> {
        self.interner.resolve(s)
    }

    fn push(&mut self, s: &str) {
        self.out.push_str(s);
    }

    fn newline(&mut self) {
        self.out.push('\n');
        for _ in 0..self.depth {
            self.out.push_str(INDENT);
        }
    }

    fn path(&mut self, segs: &[PathSeg]) {
        for (i, s) in segs.iter().enumerate() {
            if i > 0 {
                self.push(".");
            }
            let t = self.sym(s.name);
            self.push(&t);
        }
    }

    fn method_name(&mut self, name: MethodName) {
        match name {
            MethodName::Ident(s) => {
                let t = self.sym(s);
                self.push(&t);
            }
            MethodName::Pure => self.push("pure"),
        }
    }

    // ==================================================================
    // File / declarations
    // ==================================================================

    /// Write the whole file: `module` header, blank line, imports, declarations.
    pub fn write_file(&mut self, file: &File) {
        self.push("module ");
        self.path(&file.module_path);
        self.push("\n");

        if !file.imports.is_empty() {
            self.push("\n");
            for imp in &file.imports {
                self.write_import(imp);
                self.push("\n");
            }
        }

        for &d in &file.decls {
            self.push("\n");
            self.write_decl(d);
            self.push("\n");
        }
    }

    fn write_import(&mut self, imp: &Import) {
        self.push("import ");
        self.path(&imp.path);
        match &imp.tail {
            Some(ImportTail::Alias(a)) => {
                self.push(" as ");
                let t = self.sym(*a);
                self.push(&t);
            }
            Some(ImportTail::Items(items)) => {
                self.push(" (");
                for (i, it) in items.iter().enumerate() {
                    if i > 0 {
                        self.push(", ");
                    }
                    let n = self.sym(it.name);
                    self.push(&n);
                    if let Some(a) = it.alias {
                        self.push(" as ");
                        let a = self.sym(a);
                        self.push(&a);
                    }
                }
                self.push(")");
            }
            None => {}
        }
        if !imp.attrs.is_empty() {
            self.push(" with { ");
            for (i, a) in imp.attrs.iter().enumerate() {
                if i > 0 {
                    self.push(", ");
                }
                let k = self.sym(a.key);
                self.push(&k);
                self.push(": ");
                let v = self.sym(a.value);
                self.push(&v);
            }
            self.push(" }");
        }
    }

    /// Write a single declaration (no trailing newline).
    pub fn write_decl(&mut self, id: DeclId) {
        let decl = self.ast.decl(id);
        if decl.exported {
            self.push("export ");
        }
        // Clone the kind out to avoid holding an immutable borrow of `self.ast`
        // across the mutable `self` writes below.
        let kind = decl.kind.clone();
        self.write_decl_kind(&kind);
    }

    fn write_decl_kind(&mut self, kind: &DeclKind) {
        match kind {
            DeclKind::TypeAlias { name, generics, ty } => {
                self.push("type ");
                let n = self.sym(*name);
                self.push(&n);
                self.write_generics(generics);
                self.push(" = ");
                self.write_type(*ty);
            }
            DeclKind::Record {
                name,
                generics,
                body,
            } => {
                self.push("type ");
                let n = self.sym(*name);
                self.push(&n);
                self.write_generics(generics);
                self.push(" = ");
                self.write_type(*body);
            }
            DeclKind::Enum {
                name,
                generics,
                variants,
            } => {
                self.push("enum ");
                let n = self.sym(*name);
                self.push(&n);
                self.write_generics(generics);
                self.push(" {");
                self.depth += 1;
                for v in variants {
                    self.newline();
                    self.write_variant(v);
                    self.push(",");
                }
                self.depth -= 1;
                self.newline();
                self.push("}");
            }
            DeclKind::Trait {
                name,
                generics,
                items,
            } => {
                self.push("trait ");
                let n = self.sym(*name);
                self.push(&n);
                self.write_trait_generics(generics);
                self.push(" {");
                self.depth += 1;
                for it in items {
                    self.newline();
                    self.write_trait_item(it);
                }
                self.depth -= 1;
                self.newline();
                self.push("}");
            }
            DeclKind::Impl {
                generics,
                trait_name,
                target,
                items,
            } => {
                self.push("impl");
                self.write_generics(generics);
                self.push(" ");
                let n = self.sym(*trait_name);
                self.push(&n);
                self.push("<");
                self.write_impl_target(target);
                self.push("> {");
                self.depth += 1;
                for f in items {
                    self.newline();
                    self.write_fn_decl(f);
                }
                self.depth -= 1;
                self.newline();
                self.push("}");
            }
            DeclKind::Fn(f) => self.write_fn_decl(f),
            DeclKind::Let { name, ty, value } => {
                self.push("let ");
                let n = self.sym(*name);
                self.push(&n);
                self.push(": ");
                self.write_type(*ty);
                self.push(" = ");
                self.write_expr(*value);
            }
            DeclKind::Foreign(fd) => self.write_foreign(fd),
            DeclKind::Derive {
                trait_name,
                ty_name,
            } => {
                self.push("derive impl ");
                let t = self.sym(*trait_name);
                self.push(&t);
                self.push("<");
                let ty = self.sym(*ty_name);
                self.push(&ty);
                self.push(">");
            }
            DeclKind::Fixity {
                assoc,
                prec,
                function,
                has_hole,
                op,
            } => {
                self.push(match assoc {
                    FixityAssoc::Left => "infixl ",
                    FixityAssoc::Right => "infixr ",
                    FixityAssoc::None => "infix ",
                });
                let p = self.sym(*prec);
                self.push(&p);
                self.push(" ");
                let f = self.sym(*function);
                self.push(&f);
                if *has_hole {
                    self.push("(_, ...)");
                }
                self.push(" as ");
                let o = self.sym(*op);
                self.push(&o);
            }
            DeclKind::ModuleBlock { name, decls } => {
                self.push("module ");
                let n = self.sym(*name);
                self.push(&n);
                self.push(" {");
                self.depth += 1;
                for &d in decls {
                    self.newline();
                    self.write_decl(d);
                }
                self.depth -= 1;
                self.newline();
                self.push("}");
            }
            DeclKind::ReExport(re) => self.write_re_export(re),
            DeclKind::Error => self.push("/* parse error */"),
        }
    }

    fn write_variant(&mut self, v: &Variant) {
        if v.exported {
            self.push("export ");
        }
        let n = self.sym(v.name);
        self.push(&n);
        match &v.payload {
            VariantPayload::None => {}
            VariantPayload::Tuple(tys) => {
                self.push("(");
                for (i, t) in tys.iter().enumerate() {
                    if i > 0 {
                        self.push(", ");
                    }
                    self.write_type(*t);
                }
                self.push(")");
            }
            VariantPayload::Record(r) => {
                self.push(" ");
                self.write_type(*r);
            }
        }
    }

    fn write_trait_item(&mut self, it: &TraitItem) {
        self.push("function ");
        self.method_name(it.name);
        self.write_generics(&it.generics);
        self.write_params(&it.params);
        self.push(" -> ");
        self.write_type(it.ret);
        if let Some(t) = it.throws {
            self.push(" throws ");
            self.write_type(t);
        }
        if let Some(body) = it.default {
            self.write_body(body);
        }
    }

    fn write_fn_decl(&mut self, f: &FnDecl) {
        if f.is_async {
            self.push("async ");
        }
        self.push("function ");
        self.method_name(f.name);
        self.write_generics(&f.generics);
        self.write_params(&f.params);
        self.push(" -> ");
        self.write_type(f.ret);
        if let Some(t) = f.throws {
            self.push(" throws ");
            self.write_type(t);
        }
        self.write_body(f.body);
    }

    /// Write a function/trait-item body. A block body is printed as `{ .. }`;
    /// any other expression is printed as `= expr`.
    fn write_body(&mut self, body: ExprId) {
        if let ExprKind::Block(b) = &self.ast.expr(body).kind {
            let b = b.clone();
            self.push(" ");
            self.write_block(&b);
        } else {
            self.push(" = ");
            self.write_expr(body);
        }
    }

    fn write_foreign(&mut self, fd: &ForeignDecl) {
        self.push("foreign ");
        match fd {
            ForeignDecl::Fn {
                is_async,
                name,
                generics,
                params,
                ret,
                throws,
            } => {
                if *is_async {
                    self.push("async ");
                }
                self.push("function ");
                let n = self.sym(*name);
                self.push(&n);
                self.write_generics(generics);
                self.write_params(params);
                self.push(" -> ");
                self.write_type(*ret);
                if let Some(t) = throws {
                    self.push(" throws ");
                    self.write_type(*t);
                }
            }
            ForeignDecl::Let { name, ty } => {
                self.push("let ");
                let n = self.sym(*name);
                self.push(&n);
                self.push(": ");
                self.write_type(*ty);
            }
            ForeignDecl::Type { name, generics } => {
                self.push("type ");
                let n = self.sym(*name);
                self.push(&n);
                self.write_generics(generics);
            }
        }
    }

    fn write_re_export(&mut self, re: &ReExport) {
        self.push("export ");
        if re.star {
            self.push("*");
        } else {
            self.push("{ ");
            for (i, it) in re.items.iter().enumerate() {
                if i > 0 {
                    self.push(", ");
                }
                if it.is_type {
                    self.push("type ");
                }
                let n = self.sym(it.name);
                self.push(&n);
                if let Some(a) = it.alias {
                    self.push(" as ");
                    let a = self.sym(a);
                    self.push(&a);
                }
            }
            self.push(" }");
        }
        if let Some(from) = &re.from {
            self.push(" from ");
            self.path(from);
        }
    }

    fn write_generics(&mut self, generics: &[GenericParam]) {
        if generics.is_empty() {
            return;
        }
        self.push("<");
        for (i, g) in generics.iter().enumerate() {
            if i > 0 {
                self.push(", ");
            }
            let n = self.sym(g.name);
            self.push(&n);
            self.write_bounds(&g.bounds);
        }
        self.push(">");
    }

    fn write_trait_generics(&mut self, generics: &[TraitGenericParam]) {
        if generics.is_empty() {
            return;
        }
        self.push("<");
        for (i, g) in generics.iter().enumerate() {
            if i > 0 {
                self.push(", ");
            }
            let n = self.sym(g.name);
            self.push(&n);
            if g.holes > 0 {
                self.push("<");
                for h in 0..g.holes {
                    if h > 0 {
                        self.push(", ");
                    }
                    self.push("_");
                }
                self.push(">");
            }
            self.write_bounds(&g.bounds);
        }
        self.push(">");
    }

    fn write_bounds(&mut self, bounds: &[Symbol]) {
        for (i, b) in bounds.iter().enumerate() {
            self.push(if i == 0 { ": " } else { " + " });
            let t = self.sym(*b);
            self.push(&t);
        }
    }

    fn write_impl_target(&mut self, target: &ImplTarget) {
        let h = self.sym(target.head);
        self.push(&h);
        if !target.args.is_empty() {
            self.push("<");
            for (i, a) in target.args.iter().enumerate() {
                if i > 0 {
                    self.push(", ");
                }
                match a {
                    ImplArg::Hole => self.push("_"),
                    ImplArg::Type(t) => self.write_type(*t),
                }
            }
            self.push(">");
        }
    }

    fn write_params(&mut self, params: &[Param]) {
        self.push("(");
        for (i, p) in params.iter().enumerate() {
            if i > 0 {
                self.push(", ");
            }
            let n = self.sym(p.name);
            self.push(&n);
            self.push(": ");
            self.write_type(p.ty);
        }
        self.push(")");
    }

    // ==================================================================
    // Types
    // ==================================================================

    /// Write a type.
    pub fn write_type(&mut self, id: TypeId) {
        if self.rec_depth >= MAX_PRINT_DEPTH {
            self.push("/*type too deep*/");
            return;
        }
        self.rec_depth += 1;
        self.write_type_inner(id);
        self.rec_depth -= 1;
    }

    fn write_type_inner(&mut self, id: TypeId) {
        match &self.ast.type_(id).kind {
            TypeKind::Fn {
                params,
                ret,
                throws,
            } => {
                let params = params.clone();
                let ret = *ret;
                let throws = *throws;
                self.push("(");
                for (i, p) in params.iter().enumerate() {
                    if i > 0 {
                        self.push(", ");
                    }
                    self.write_type(*p);
                }
                self.push(") -> ");
                // `throws` binds to the NEAREST arrow (grammar FnType note). If
                // this Fn carries a `throws` AND its return type is itself a Fn,
                // printing `(A) -> (B) -> C throws E` would reparse with `throws`
                // attached to the INNER arrow — a different tree. Parenthesize
                // the inner Fn so the `throws` unambiguously binds to THIS arrow:
                // `(A) -> ((B) -> C) throws E`.
                let ret_is_fn = matches!(self.ast.type_(ret).kind, TypeKind::Fn { .. });
                if throws.is_some() && ret_is_fn {
                    self.push("(");
                    self.write_type(ret);
                    self.push(")");
                } else {
                    self.write_type(ret);
                }
                if let Some(t) = throws {
                    self.push(" throws ");
                    self.write_type(t);
                }
            }
            TypeKind::App { head, args } => {
                let head = head.clone();
                let args = args.clone();
                self.path(&head);
                if !args.is_empty() {
                    self.push("<");
                    for (i, a) in args.iter().enumerate() {
                        if i > 0 {
                            self.push(", ");
                        }
                        self.write_type(*a);
                    }
                    self.push(">");
                }
            }
            TypeKind::Record { fields, row_tail } => {
                let fields = fields.clone();
                let row_tail = *row_tail;
                self.push("{ ");
                for (i, f) in fields.iter().enumerate() {
                    if i > 0 {
                        self.push(", ");
                    }
                    if f.exported {
                        self.push("export ");
                    }
                    let n = self.sym(f.name);
                    self.push(&n);
                    self.push(": ");
                    self.write_type(f.ty);
                }
                if let Some(r) = row_tail {
                    if !fields.is_empty() {
                        self.push(" ");
                    }
                    self.push("| ");
                    let t = self.sym(r);
                    self.push(&t);
                }
                self.push(" }");
            }
            TypeKind::Tuple(elems) => {
                let elems = elems.clone();
                self.push("(");
                for (i, e) in elems.iter().enumerate() {
                    if i > 0 {
                        self.push(", ");
                    }
                    self.write_type(*e);
                }
                self.push(")");
            }
            TypeKind::Var(s) => {
                let t = self.sym(*s);
                self.push(&t);
            }
            TypeKind::Error => self.push("/*error*/"),
        }
    }

    // ==================================================================
    // Expressions
    // ==================================================================

    /// Write an expression at the lowest precedence context.
    pub fn write_expr(&mut self, id: ExprId) {
        self.write_expr_prec(id, 0);
    }

    /// Write `id` in a context requiring at least binding power `min` around
    /// binary/unary forms; if the node binds looser it is parenthesized so the
    /// reparse regroups identically.
    fn write_expr_prec(&mut self, id: ExprId, min: u8) {
        if self.rec_depth >= MAX_PRINT_DEPTH {
            self.push("/*expr too deep*/");
            return;
        }
        self.rec_depth += 1;
        self.write_expr_prec_inner(id, min);
        self.rec_depth -= 1;
    }

    fn write_expr_prec_inner(&mut self, id: ExprId, min: u8) {
        let kind = self.ast.expr(id).kind.clone();
        match kind {
            ExprKind::Lit(l) => self.write_lit(&l),
            ExprKind::InterpStr(parts) => self.write_interp(&parts),
            // A backtick template stores its literal runs delimiter-inclusive
            // (backtick to `${`, `}` to backtick), so the interp writer
            // reconstructs the source verbatim.
            ExprKind::Template(parts) => self.write_interp(&parts),
            ExprKind::Ident(s) => {
                let t = self.sym(s);
                self.push(&t);
            }
            ExprKind::Ctor { path, type_args } => {
                self.path(&path);
                if !type_args.is_empty() {
                    self.push("<");
                    for (i, t) in type_args.iter().enumerate() {
                        if i > 0 {
                            self.push(", ");
                        }
                        self.write_type(*t);
                    }
                    self.push(">");
                }
            }
            ExprKind::OpChain { first, rest } => {
                // Flat form (pre-reassociation): print `a op b op c` verbatim.
                // User operators bind looser than any built-in, so parenthesize
                // whenever a tighter context is expected.
                let wrap = min > PREC_OPCHAIN;
                if wrap {
                    self.push("(");
                }
                self.write_expr_prec(first, PREC_OPCHAIN + 1);
                for link in &rest {
                    self.push(" ");
                    let o = self.sym(link.op);
                    self.push(&o);
                    self.push(" ");
                    self.write_expr_prec(link.rhs, PREC_OPCHAIN + 1);
                }
                if wrap {
                    self.push(")");
                }
            }
            ExprKind::Binary { op, lhs, rhs } => {
                let prec = binop_prec(op);
                let wrap = prec < min;
                if wrap {
                    self.push("(");
                }
                // Left-associative: lhs at this level, rhs one tighter.
                self.write_expr_prec(lhs, prec);
                self.push(" ");
                self.push(op.name());
                self.push(" ");
                self.write_expr_prec(rhs, prec + 1);
                if wrap {
                    self.push(")");
                }
            }
            ExprKind::Unary { op, operand } => {
                let wrap = PREC_UNARY < min;
                if wrap {
                    self.push("(");
                }
                self.push(match op {
                    UnOp::Neg => "-",
                    UnOp::Not => "not ",
                });
                // Defensive parenthesization: a prefix op directly on another
                // prefix op (`Unary(Neg, Unary(Neg, ..))`) must print `-(-x)`,
                // never `--x` — the grammar forbids chained prefixes, so the
                // bare form would not reparse. This can only arise from a
                // hand-built AST (the parser rejects `- -x`), but the printer
                // must stay round-trip-safe regardless.
                let operand_is_unary =
                    matches!(self.ast.expr(operand).kind, ExprKind::Unary { .. });
                if operand_is_unary {
                    self.push("(");
                    self.write_expr(operand);
                    self.push(")");
                } else {
                    self.write_expr_prec(operand, PREC_UNARY);
                }
                if wrap {
                    self.push(")");
                }
            }
            ExprKind::Try(e) => {
                self.write_expr_prec(e, PREC_POSTFIX);
                self.push("?");
            }
            ExprKind::Unwrap(e) => {
                self.write_expr_prec(e, PREC_POSTFIX);
                self.push("!");
            }
            ExprKind::Call { callee, args } => {
                self.write_expr_prec(callee, PREC_POSTFIX);
                self.push("(");
                for (i, a) in args.iter().enumerate() {
                    if i > 0 {
                        self.push(", ");
                    }
                    self.write_expr(*a);
                }
                self.push(")");
            }
            ExprKind::Field { base, name } => {
                self.write_expr_prec(base, PREC_POSTFIX);
                self.push(".");
                let t = self.sym(name);
                self.push(&t);
            }
            ExprKind::Index { base, index } => {
                self.write_expr_prec(base, PREC_POSTFIX);
                self.push("[");
                self.write_expr(index);
                self.push("]");
            }
            ExprKind::Paren(e) => {
                self.push("(");
                self.write_expr(e);
                self.push(")");
            }
            ExprKind::Tuple(elems) => {
                self.push("(");
                for (i, e) in elems.iter().enumerate() {
                    if i > 0 {
                        self.push(", ");
                    }
                    self.write_expr(*e);
                }
                self.push(")");
            }
            ExprKind::Record {
                ctor,
                fields,
                spread,
            } => self.write_record(&ctor, &fields, spread),
            ExprKind::Array(elems) => {
                self.push("[");
                for (i, e) in elems.iter().enumerate() {
                    if i > 0 {
                        self.push(", ");
                    }
                    self.write_expr(*e);
                }
                self.push("]");
            }
            ExprKind::If {
                cond,
                then_block,
                else_,
            } => self.write_if(cond, &then_block, else_),
            ExprKind::Match { scrutinee, arms } => self.write_match(scrutinee, &arms),
            ExprKind::Do { stmts, trailing } => self.write_do(&stmts, trailing),
            ExprKind::Pure(e) => {
                self.push("pure(");
                self.write_expr(e);
                self.push(")");
            }
            ExprKind::TryExpr(e) => {
                self.push("try ");
                self.write_expr_prec(e, PREC_POSTFIX);
            }
            ExprKind::TryCatch {
                try_block,
                binder,
                catch_ty,
                catch_block,
            } => {
                self.push("try ");
                self.write_block(&try_block);
                self.push(" catch (");
                let b = self.sym(binder);
                self.push(&b);
                self.push(": ");
                self.write_type(catch_ty);
                self.push(") ");
                self.write_block(&catch_block);
            }
            ExprKind::Await(e) => {
                self.push("await ");
                self.write_expr_prec(e, PREC_POSTFIX);
            }
            ExprKind::Lambda { params, body } => self.write_lambda(&params, body),
            ExprKind::DynImport(path) => {
                self.push("import(");
                self.path(&path);
                self.push(")");
            }
            ExprKind::Block(b) => self.write_block(&b),
            ExprKind::Error => self.push("/*error*/"),
        }
    }

    fn write_record(
        &mut self,
        ctor: &Option<Vec<PathSeg>>,
        fields: &[FieldInit],
        spread: Option<ExprId>,
    ) {
        if let Some(path) = ctor {
            self.path(path);
            self.push(" ");
        }
        self.push("{");
        let mut first = true;
        // The spread is LEADING-ONLY (grammar `RecordExpr`), so it must print
        // BEFORE the fields for the output to reparse.
        if let Some(s) = spread {
            self.push(" ..");
            first = false;
            self.write_expr(s);
        }
        for f in fields {
            self.push(if first { " " } else { ", " });
            first = false;
            let n = self.sym(f.name);
            self.push(&n);
            if let Some(v) = f.value {
                self.push(": ");
                self.write_expr(v);
            }
        }
        if first {
            self.push("}");
        } else {
            self.push(" }");
        }
    }

    fn write_if(&mut self, cond: ExprId, then_block: &Block, else_: Option<ExprId>) {
        self.push("if ");
        self.write_expr(cond);
        self.push(" ");
        self.write_block(then_block);
        if let Some(e) = else_ {
            self.push(" else ");
            // An else-if chain prints the nested `if` inline; a block else
            // prints its block.
            if let ExprKind::If { .. } = &self.ast.expr(e).kind {
                self.write_expr(e);
            } else if let ExprKind::Block(b) = &self.ast.expr(e).kind {
                let b = b.clone();
                self.write_block(&b);
            } else {
                self.write_expr(e);
            }
        }
    }

    fn write_match(&mut self, scrutinee: ExprId, arms: &[MatchArm]) {
        self.push("match ");
        self.write_expr(scrutinee);
        self.push(" {");
        self.depth += 1;
        for arm in arms {
            self.newline();
            self.write_pat(arm.pat);
            if let Some(g) = arm.guard {
                self.push(" if ");
                self.write_expr(g);
            }
            self.push(" => ");
            // Block bodies print inline; other exprs get a trailing comma.
            if let ExprKind::Block(b) = &self.ast.expr(arm.body).kind {
                let b = b.clone();
                self.write_block(&b);
                self.push(",");
            } else {
                self.write_expr(arm.body);
                self.push(",");
            }
        }
        self.depth -= 1;
        self.newline();
        self.push("}");
    }

    fn write_do(&mut self, stmts: &[DoStmt], trailing: ExprId) {
        self.push("do {");
        self.depth += 1;
        for s in stmts {
            self.newline();
            self.write_do_stmt(s);
        }
        self.newline();
        self.write_expr(trailing);
        self.depth -= 1;
        self.newline();
        self.push("}");
    }

    fn write_do_stmt(&mut self, s: &DoStmt) {
        match s {
            DoStmt::Bind { pat, value, .. } => {
                self.push("let ");
                self.write_pat(*pat);
                self.push(" <- ");
                self.write_expr(*value);
            }
            DoStmt::Let { pat, value, .. } => {
                self.push("let ");
                self.write_pat(*pat);
                self.push(" = ");
                self.write_expr(*value);
            }
            DoStmt::For {
                pat, iter, body, ..
            } => {
                self.push("for ");
                self.write_pat(*pat);
                self.push(" in ");
                self.write_expr(*iter);
                self.push(" ");
                let body = body.clone();
                self.write_block(&body);
            }
            DoStmt::Expr(e) => self.write_expr(*e),
        }
    }

    fn write_lambda(&mut self, params: &[LambdaParam], body: ExprId) {
        // Prints the NEW JS arrow form `(a, b) => body` (revision 2026-07-08),
        // even for lambdas that were written with the old `|a, b|` surface —
        // both parse to the same node.
        self.push("(");
        for (i, p) in params.iter().enumerate() {
            if i > 0 {
                self.push(", ");
            }
            match p.name {
                Some(n) => {
                    let t = self.sym(n);
                    self.push(&t);
                }
                None => self.push("_"),
            }
            if let Some(t) = p.ty {
                self.push(": ");
                self.write_type(t);
            }
        }
        self.push(") => ");
        if let ExprKind::Block(b) = &self.ast.expr(body).kind {
            let b = b.clone();
            self.write_block(&b);
        } else {
            self.write_expr(body);
        }
    }

    // ==================================================================
    // Statements & blocks
    // ==================================================================

    /// Write a block `{ .. }`, indenting its statements.
    pub fn write_block(&mut self, b: &Block) {
        if b.stmts.is_empty() && b.trailing.is_none() {
            self.push("{ }");
            return;
        }
        self.push("{");
        self.depth += 1;
        for s in &b.stmts {
            self.newline();
            self.write_stmt(s);
        }
        if let Some(t) = b.trailing {
            self.newline();
            self.write_expr(t);
        }
        self.depth -= 1;
        self.newline();
        self.push("}");
    }

    fn write_stmt(&mut self, s: &Stmt) {
        match s {
            Stmt::Let { pat, ty, value, .. } => {
                self.push("let ");
                self.write_pat(*pat);
                if let Some(t) = ty {
                    self.push(": ");
                    self.write_type(*t);
                }
                self.push(" = ");
                self.write_expr(*value);
            }
            Stmt::For {
                pat, iter, body, ..
            } => {
                self.push("for ");
                self.write_pat(*pat);
                self.push(" in ");
                self.write_expr(*iter);
                self.push(" ");
                let body = body.clone();
                self.write_block(&body);
            }
            Stmt::Return { value, .. } => {
                self.push("return");
                if let Some(v) = value {
                    self.push(" ");
                    self.write_expr(*v);
                }
            }
            Stmt::Expr(e) => self.write_expr(*e),
        }
    }

    // ==================================================================
    // Patterns
    // ==================================================================

    /// Write a pattern.
    pub fn write_pat(&mut self, id: PatId) {
        if self.rec_depth >= MAX_PRINT_DEPTH {
            self.push("/*pat too deep*/");
            return;
        }
        self.rec_depth += 1;
        self.write_pat_inner(id);
        self.rec_depth -= 1;
    }

    fn write_pat_inner(&mut self, id: PatId) {
        match &self.ast.pat(id).kind {
            PatKind::Wildcard => self.push("_"),
            PatKind::Lit(l) => {
                let l = l.clone();
                self.write_lit(&l);
            }
            PatKind::Bind(s) => {
                let t = self.sym(*s);
                self.push(&t);
            }
            PatKind::Variant { name, payload } => {
                let name = *name;
                let payload = payload.clone();
                let n = self.sym(name);
                self.push(&n);
                if !payload.is_empty() {
                    self.push("(");
                    for (i, p) in payload.iter().enumerate() {
                        if i > 0 {
                            self.push(", ");
                        }
                        self.write_pat(*p);
                    }
                    self.push(")");
                }
            }
            PatKind::Record { fields, has_rest } => {
                let fields = fields.clone();
                let has_rest = *has_rest;
                self.push("{ ");
                for (i, f) in fields.iter().enumerate() {
                    if i > 0 {
                        self.push(", ");
                    }
                    let n = self.sym(f.name);
                    self.push(&n);
                    if let Some(p) = f.pat {
                        self.push(": ");
                        self.write_pat(p);
                    }
                }
                if has_rest {
                    if !fields.is_empty() {
                        self.push(", ");
                    }
                    self.push("..");
                }
                self.push(" }");
            }
            PatKind::Array { elems, has_rest } => {
                let elems = elems.clone();
                let has_rest = *has_rest;
                self.push("[");
                for (i, p) in elems.iter().enumerate() {
                    if i > 0 {
                        self.push(", ");
                    }
                    self.write_pat(*p);
                }
                if has_rest {
                    if !elems.is_empty() {
                        self.push(", ");
                    }
                    self.push("..");
                }
                self.push("]");
            }
            PatKind::Tuple(elems) => {
                let elems = elems.clone();
                self.push("(");
                for (i, p) in elems.iter().enumerate() {
                    if i > 0 {
                        self.push(", ");
                    }
                    self.write_pat(*p);
                }
                self.push(")");
            }
            PatKind::Error => self.push("/*error*/"),
        }
    }

    // ==================================================================
    // Literals / interpolation
    // ==================================================================

    fn write_lit(&mut self, l: &Lit) {
        match l {
            Lit::Int(s) | Lit::Number(s) | Lit::Str(s) | Lit::Char(s) => {
                let t = self.sym(*s);
                self.push(&t);
            }
            Lit::Bool(b) => self.push(if *b { "true" } else { "false" }),
            Lit::Unit => self.push("()"),
        }
    }

    /// Reconstruct an interpolated string. The literal pieces are stored
    /// delimiter-inclusive as the lexer produced them (e.g. `"a ${`, `} b"`), so
    /// concatenating pieces with their embedded expressions reproduces the
    /// source exactly.
    fn write_interp(&mut self, parts: &[StrPart]) {
        for part in parts {
            match part {
                StrPart::Str(s) => {
                    let t = self.sym(*s);
                    self.push(&t);
                }
                StrPart::Expr(e) => self.write_expr(*e),
            }
        }
    }
}

// ---- precedence levels for parenthesization -------------------------------
//
// Higher binds tighter. These mirror the parser's tower (`parse_or_expr` ..
// `parse_mul_expr`, then unary, then postfix). The user-operator level
// (`OpExpr`, grammar revision 2026-07-08) sits BETWEEN `and`/`or` (looser) and
// arithmetic (tighter): a flat `OpChain` (parse time) and the seven built-in
// structural operators it lowers to (`== != < <= > >= ++`) all share this band.
// The `Eq < Cmp < Concat` order within the band matches their std fixity
// precedences (4 < 5 < 6) so a reassociated tree reparses identically.

const PREC_OPCHAIN: u8 = 30;
const PREC_UNARY: u8 = 90;
const PREC_POSTFIX: u8 = 100;

/// The binding power of a built-in binary operator (matches the parser tower and
/// the std operator fixities for the `OpExpr`-band operators).
fn binop_prec(op: BinOp) -> u8 {
    match op {
        BinOp::Or => 10,
        BinOp::And => 20,
        // The `OpExpr` band (between `and`/`or` and arithmetic).
        BinOp::Eq | BinOp::Ne => 30,
        BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => 32,
        BinOp::Concat => 34,
        // Arithmetic (tighter than the whole user-operator band).
        BinOp::Add | BinOp::Sub => 40,
        BinOp::Mul | BinOp::Div | BinOp::Rem => 50,
    }
}

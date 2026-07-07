//! The M4 slice-B **body checker**: bidirectional type-checking of every
//! `function`/`let`/impl-method body, producing the typed [`crate::hir`].
//!
//! ## Design
//!
//! One [`BodyChecker`] runs per declaration. It owns a [`flint_types::Unifier`]
//! (the growing substitution + fresh-variable supply), a lexical environment of
//! `name -> Ty` bindings (parameters, `let`s, pattern binds, lambda params), the
//! declaration's expected return type, and the generic-parameter bounds in
//! scope. `check(expr, expected)` and `infer(expr)` walk every [`ExprKind`].
//!
//! ## Permissiveness (important)
//!
//! Signatures are mandatory but bodies mention many names with no declared
//! signature — prelude functions (`println`, `intToString`), foreign helpers,
//! and UFCS methods imported only by receiver convention. Consistent with M3's
//! stance ("an unknown lowercase identifier is assumed local/param/UFCS/prelude
//! and is NOT an error"), the checker is **permissive**: an unresolved name is
//! typed as a fresh variable and never diagnosed. A diagnostic is emitted only
//! when a *known* signature or type is contradicted. This is what lets the full
//! std + examples corpus check with zero diagnostics while still catching real
//! mismatches against known signatures.
//!
//! ## M5-deferred constructs
//!
//! `do`/`?`/`!`/`try`/`await`/`pure`/`match`-exhaustiveness and the effect
//! `for`-spine are typed permissively behind `defer_effects` (default true):
//! the operand is checked (so ill-typed operands still diagnose), the result is
//! a fresh variable unified with the expected type, and the site is tagged in
//! the HIR as a [`crate::hir::DeferredSite`] so M5 can find every one.

use std::collections::{BTreeMap, HashMap, HashSet};

use flint_base::{DefId, Diagnostic, ErrCode, Interner, Span, Symbol};
use flint_syntax::ast::*;
use flint_types::ty::{CtorParamId, Ty, TyPrinter, TyVarId, TypeError, TypeErrorKind, Unifier};

use crate::check::{FnSig, GenericInfo, Signature};
use crate::graph::ModuleId;
use crate::hir::*;
use crate::resolve::Res;

/// Read-only context shared by every per-declaration body check: the resolved
/// program plus the slice-A signature/kind/coherence tables and a few
/// precomputed indices for UFCS resolution.
pub(crate) struct BodyCx<'a> {
    pub analysis: &'a crate::api::Analysis,
    pub interner: &'a Interner,
    pub sigs: &'a BTreeMap<DefId, Signature>,
    pub instances: &'a BTreeMap<(DefId, DefId), crate::check::InstanceRow>,
    pub prelude: &'a HashMap<Symbol, DefId>,
    /// Prelude **value** names (auto-imported constructors + functions): `Some`,
    /// `None`, `Ok`, `Err`, `applyTo`, `println`, `parseInt`, `intToString`,
    /// `numberToString`. Consulted as a fallback after the module's own value
    /// scope, so every module may use them without an explicit import.
    pub prelude_values: &'a HashMap<Symbol, DefId>,
    pub curated: &'a HashMap<Symbol, DefId>,
    /// Type-alias table: alias `DefId` -> (parameter vars, unexpanded body). Used
    /// to make unification alias-transparent (`Except<T>` == `Result<T, JsError>`).
    pub aliases: &'a HashMap<DefId, (Vec<TyVarId>, Ty)>,
    pub module_of: &'a HashMap<DefId, ModuleId>,
    pub names: &'a BTreeMap<DefId, String>,
    /// Value functions indexed by name (for global UFCS receiver search).
    pub fns_by_name: HashMap<Symbol, Vec<DefId>>,
    /// Trait methods indexed by name: `name -> [(trait_def, item_index)]`.
    pub methods_by_name: HashMap<Symbol, Vec<(DefId, usize)>>,
    /// Each module's `Module`-kind DefId (for `import(P)` typing).
    pub module_def: HashMap<ModuleId, DefId>,
}

impl<'a> BodyCx<'a> {
    /// A builtin/prelude nullary type by name (`Int`, `String`, `Bool`, …).
    fn prim(&self, name: &str) -> Ty {
        match self.prelude.get(&self.interner.intern(name)) {
            Some(&d) => Ty::ctor0(d),
            None => Ty::Error,
        }
    }
    fn prim_head(&self, name: &str) -> Option<DefId> {
        self.prelude.get(&self.interner.intern(name)).copied()
    }
    fn head_name(&self, d: DefId) -> String {
        self.names
            .get(&d)
            .cloned()
            .unwrap_or_else(|| format!("?{}", d.0))
    }
    fn is_scalar(&self, head: DefId) -> bool {
        ["Int", "Number", "String", "Char", "Bool", "Unit"]
            .iter()
            .any(|n| self.prim_head(n) == Some(head))
    }

    /// Fully expand every top-level and nested type-alias application in `ty`
    /// (`Except<T>` -> `Result<T, JsError>`), so unification and instance lookup
    /// are alias-transparent. Depth-guarded against a pathological alias cycle
    /// (aliases cannot legally recurse, but the guard keeps checking bounded).
    fn expand_aliases(&self, ty: &Ty) -> Ty {
        self.expand_aliases_rec(ty, 0)
    }

    fn expand_aliases_rec(&self, ty: &Ty, depth: u32) -> Ty {
        if depth > 64 {
            return ty.clone();
        }
        match ty {
            Ty::Ctor { head, args } => {
                let eargs: Vec<Ty> = args
                    .iter()
                    .map(|a| self.expand_aliases_rec(a, depth + 1))
                    .collect();
                if let Some((params, body)) = self.aliases.get(head) {
                    let map: HashMap<TyVarId, Ty> =
                        params.iter().copied().zip(eargs.iter().cloned()).collect();
                    let substituted = subst_map(body, &map);
                    return self.expand_aliases_rec(&substituted, depth + 1);
                }
                Ty::Ctor {
                    head: *head,
                    args: eargs,
                }
            }
            Ty::CtorParam { param, args } => Ty::CtorParam {
                param: *param,
                args: args
                    .iter()
                    .map(|a| self.expand_aliases_rec(a, depth + 1))
                    .collect(),
            },
            Ty::Fn {
                params,
                ret,
                throws,
            } => Ty::Fn {
                params: params
                    .iter()
                    .map(|p| self.expand_aliases_rec(p, depth + 1))
                    .collect(),
                ret: Box::new(self.expand_aliases_rec(ret, depth + 1)),
                throws: throws
                    .as_ref()
                    .map(|t| Box::new(self.expand_aliases_rec(t, depth + 1))),
            },
            Ty::Tuple(es) => Ty::Tuple(
                es.iter()
                    .map(|e| self.expand_aliases_rec(e, depth + 1))
                    .collect(),
            ),
            Ty::Record { fields, row } => Ty::Record {
                fields: fields
                    .iter()
                    .map(|(n, t)| (*n, self.expand_aliases_rec(t, depth + 1)))
                    .collect(),
                row: *row,
            },
            Ty::Var(_) | Ty::Error => ty.clone(),
        }
    }
}

/// The output of checking one body: its diagnostics and its typed tables.
pub(crate) struct BodyResult {
    pub diags: Vec<Diagnostic>,
    pub tables: HirTables,
}

/// One per-declaration checker instance.
pub(crate) struct BodyChecker<'a, 'b> {
    cx: &'b BodyCx<'a>,
    mid: ModuleId,
    u: Unifier,
    /// Lexical scope stack of `name -> Ty`.
    scopes: Vec<HashMap<Symbol, Ty>>,
    /// Expected return type of the enclosing declaration.
    ret: Ty,
    /// Generic-parameter trait bounds in scope (rigid var -> trait defs).
    bounds: HashMap<TyVarId, Vec<DefId>>,
    /// The declaration's generic-parameter variables, held **rigid** inside the
    /// body: a universally-quantified parameter may not unify with a concrete
    /// type (`let y: T = 3` with `T` generic is a mismatch). See [`Self::unify`].
    rigid: HashSet<TyVarId>,
    /// Declaration generic-parameter name -> its variable, so a local annotation
    /// naming a generic (`let y: T = x`) lowers to that parameter's var.
    generic_env: HashMap<Symbol, TyVarId>,
    /// When set, an unannotated lambda parameter in infer position is NOT a hard
    /// error (the enclosing call is permissive/unresolved, so no expected type
    /// is available and none is required).
    lenient: bool,
    diags: Vec<Diagnostic>,
    tables: HirTables,
}

impl<'a, 'b> BodyChecker<'a, 'b> {
    /// Check a function/impl-method body. `params` are the already-lowered
    /// parameter names+types, `generics` supply rigid vars and their bounds,
    /// `ret` is the expected body type, and `body` is the body expression.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn check_fn(
        cx: &'b BodyCx<'a>,
        mid: ModuleId,
        ast: &Ast,
        params: &[(Symbol, Ty)],
        generics: &[GenericInfo],
        ret: &Ty,
        body: ExprId,
    ) -> BodyResult {
        let seed = seed_of(params, generics, ret);
        let mut ck = BodyChecker {
            cx,
            mid,
            u: Unifier::new(seed),
            scopes: vec![HashMap::new()],
            ret: ret.clone(),
            bounds: generics
                .iter()
                .filter(|g| !g.bounds.is_empty())
                .map(|g| (g.var, g.bounds.clone()))
                .collect(),
            rigid: generics.iter().map(|g| g.var).collect(),
            generic_env: generics.iter().map(|g| (g.name, g.var)).collect(),
            lenient: false,
            diags: Vec::new(),
            tables: HirTables::default(),
        };
        for (n, t) in params {
            ck.bind(*n, t.clone());
        }
        let expected = ret.clone();
        ck.check(ast, body, &expected);
        ck.finish()
    }

    /// Zonk every recorded expression type and return the result.
    fn finish(mut self) -> BodyResult {
        let subst = self.u.subst().clone();
        for t in self.tables.expr_ty.values_mut() {
            *t = subst.apply(t);
        }
        for r in &mut self.tables.dict_reqs {
            r.ty = subst.apply(&r.ty);
        }
        for a in self.tables.instantiations.values_mut() {
            for t in a.iter_mut() {
                *t = subst.apply(t);
            }
        }
        BodyResult {
            diags: self.diags,
            tables: self.tables,
        }
    }

    // ---- environment ---------------------------------------------------

    fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
    }
    fn pop_scope(&mut self) {
        self.scopes.pop();
    }
    fn bind(&mut self, name: Symbol, ty: Ty) {
        if let Some(s) = self.scopes.last_mut() {
            s.insert(name, ty);
        }
    }
    fn lookup(&self, name: Symbol) -> Option<Ty> {
        for s in self.scopes.iter().rev() {
            if let Some(t) = s.get(&name) {
                return Some(t.clone());
            }
        }
        None
    }
    fn fresh(&mut self) -> Ty {
        Ty::Var(self.u.fresh_pub())
    }
    /// Infer a list of argument expressions in lenient mode (used for the
    /// arguments of an unknown/permissive callee, where no expected types are
    /// available and an unannotated lambda parameter must not be an error).
    fn infer_lenient(&mut self, ast: &Ast, args: &[ExprId]) {
        let prev = self.lenient;
        self.lenient = true;
        for a in args {
            self.infer(ast, *a);
        }
        self.lenient = prev;
    }
    fn zonk(&self, t: &Ty) -> Ty {
        self.u.subst().apply(t)
    }

    // ---- diagnostics ---------------------------------------------------

    fn print(&self, t: &Ty) -> String {
        let head = |d: DefId| self.cx.head_name(d);
        let var = |_v: TyVarId| None;
        let cp = |c: CtorParamId| format!("M{}", c.0);
        let p = TyPrinter::new(self.cx.interner, &head, &var, &cp);
        p.print(&self.zonk(t))
    }
    fn emit(&mut self, code: ErrCode, span: Span, msg: String) {
        self.diags.push(Diagnostic::new(code, span, msg));
    }

    /// Unify `a` with `b`, emitting a diagnostic at `span` on failure. By
    /// convention `a` is the *expected* type and `b` the *found* type (the
    /// unifier labels its first argument "expected").
    fn unify(&mut self, a: &Ty, b: &Ty, span: Span) {
        // Make unification alias-transparent: expand any type-alias applications
        // (`Except<T>` -> `Result<T, JsError>`) on both sides first.
        let a = &self.cx.expand_aliases(a);
        let b = &self.cx.expand_aliases(b);
        // A rigid generic parameter behaves as a skolem inside its body: it may
        // not be bound to a concrete type. Catch that before the (binding)
        // unifier would silently accept it.
        if let Some((expected, found)) = self.rigid_clash(a, b) {
            self.emit(
                ErrCode::TypeMismatch,
                span,
                format!(
                    "type mismatch: expected `{}`, found `{}`",
                    self.print(&expected),
                    self.print(&found)
                ),
            );
            return;
        }
        if let Err(e) = self.u.unify(a, b) {
            self.report_type_error(&e, span);
        }
    }

    /// If exactly one side prunes to a rigid generic variable and the other to a
    /// concrete (non-variable) type, they cannot unify — return the clashing
    /// (expected, found) pair, preserving `a` as the expected orientation.
    fn rigid_clash(&self, a: &Ty, b: &Ty) -> Option<(Ty, Ty)> {
        let pa = self.u.subst().prune(a);
        let pb = self.u.subst().prune(b);
        let is_rigid = |t: &Ty| matches!(t, Ty::Var(v) if self.rigid.contains(v));
        let concrete = |t: &Ty| !matches!(t, Ty::Var(_) | Ty::Error);
        if is_rigid(&pa) && concrete(&pb) {
            return Some((pa, pb));
        }
        if is_rigid(&pb) && concrete(&pa) {
            return Some((pa, pb));
        }
        None
    }
    fn report_type_error(&mut self, e: &TypeError, span: Span) {
        let (code, msg) = match &e.kind {
            TypeErrorKind::Arity {
                expected_arity,
                found_arity,
                ..
            } => (
                ErrCode::Arity,
                format!("expected {expected_arity} element(s), but found {found_arity}"),
            ),
            TypeErrorKind::Mismatch { expected, found } => (
                ErrCode::TypeMismatch,
                format!(
                    "type mismatch: expected `{}`, found `{}`",
                    self.print(expected),
                    self.print(found)
                ),
            ),
            TypeErrorKind::ThrowsPresence { .. } => (
                ErrCode::TypeMismatch,
                "type mismatch: functions disagree on their `throws` effect".to_string(),
            ),
            TypeErrorKind::Occurs { .. } => (
                ErrCode::TypeMismatch,
                "type mismatch: an infinite type would be required".to_string(),
            ),
            TypeErrorKind::MissingField { field, .. } => (
                ErrCode::TypeMismatch,
                format!("missing field `{}`", self.cx.interner.resolve(*field)),
            ),
            TypeErrorKind::ExtraField { field, .. } => (
                ErrCode::TypeMismatch,
                format!("unknown field `{}`", self.cx.interner.resolve(*field)),
            ),
        };
        let path = if e.path.is_empty() {
            String::new()
        } else {
            let names: Vec<String> = e
                .path
                .iter()
                .map(|s| self.cx.interner.resolve(*s).to_string())
                .collect();
            format!(" (in field `{}`)", names.join("."))
        };
        self.emit(code, span, format!("{msg}{path}"));
    }

    fn record_ty(&mut self, e: ExprId, t: Ty) {
        self.tables.expr_ty.insert(e, t);
    }

    // ================================================================
    // Bidirectional entry points
    // ================================================================

    /// Check `e` against `expected`. Special-cases the shapes that benefit from
    /// an expected type (lambdas, records, arrays, `if`/`match`/`do`/blocks);
    /// otherwise infers and unifies.
    fn check(&mut self, ast: &Ast, e: ExprId, expected: &Ty) {
        let span = ast.expr(e).span;
        let kind = ast.expr(e).kind.clone();
        match kind {
            ExprKind::Paren(inner) => {
                self.check(ast, inner, expected);
                let t = self.expr_ty(inner);
                self.record_ty(e, t);
            }
            ExprKind::Lambda { params, body } => {
                let t = self.check_lambda(ast, e, &params, body, Some(expected), span);
                self.record_ty(e, t);
            }
            ExprKind::If {
                cond,
                then_block,
                else_,
            } => {
                let t = self.check_if(ast, cond, &then_block, else_, Some(expected));
                self.record_ty(e, t.clone());
                // `unify(expected, found)`: arg1 is labeled "expected" by the
                // unifier, so passing the expected type first makes the message
                // read "expected `X`, found `Y`" the right way round.
                self.unify(expected, &t, span);
            }
            ExprKind::Match { scrutinee, arms } => {
                self.check_match(ast, e, scrutinee, &arms, Some(expected));
                self.record_ty(e, expected.clone());
            }
            ExprKind::Block(b) => {
                let t = self.check_block(ast, &b, Some(expected));
                self.record_ty(e, t.clone());
                self.unify(expected, &t, b.span);
            }
            ExprKind::Do { stmts, trailing } => {
                self.check_do(ast, e, &stmts, trailing, expected);
                self.record_ty(e, expected.clone());
            }
            ExprKind::Pure(inner) => {
                self.defer(e, DeferKind::Pure);
                self.infer(ast, inner);
                self.record_ty(e, expected.clone());
            }
            ExprKind::Array(elems) => {
                let elem = self.array_elem_expected(expected);
                for el in &elems {
                    self.check(ast, *el, &elem);
                }
                let arr = self.array_of(elem);
                self.record_ty(e, arr.clone());
                self.unify(expected, &arr, span);
            }
            ExprKind::Record {
                ctor,
                fields,
                spread,
            } => {
                let t = self.check_record(ast, e, ctor.as_deref(), &fields, spread, Some(expected));
                self.record_ty(e, t.clone());
                self.unify(expected, &t, span);
            }
            _ => {
                let t = self.infer(ast, e);
                self.unify(expected, &t, span);
            }
        }
    }

    fn expr_ty(&self, e: ExprId) -> Ty {
        self.tables.expr_ty.get(&e).cloned().unwrap_or(Ty::Error)
    }

    /// Infer the type of `e`.
    fn infer(&mut self, ast: &Ast, e: ExprId) -> Ty {
        let span = ast.expr(e).span;
        let kind = ast.expr(e).kind.clone();
        let t = match kind {
            ExprKind::Lit(l) => self.infer_lit(e, &l),
            ExprKind::InterpStr(parts) => {
                let string = self.cx.prim("String");
                for p in &parts {
                    if let StrPart::Expr(pe) = p {
                        self.check(ast, *pe, &string);
                    }
                }
                self.tables.literals.insert(e, LitVal::Str(String::new()));
                string
            }
            ExprKind::Ident(name) => self.infer_ident(e, name, span),
            ExprKind::Ctor { path, type_args } => self.infer_ctor(e, &path, &type_args),
            ExprKind::Paren(inner) => self.infer(ast, inner),
            ExprKind::Tuple(es) => {
                let ts: Vec<Ty> = es.iter().map(|el| self.infer(ast, *el)).collect();
                Ty::Tuple(ts)
            }
            ExprKind::Array(es) => {
                let elem = self.fresh();
                for el in &es {
                    self.check(ast, *el, &elem);
                }
                self.array_of(elem)
            }
            ExprKind::Binary { op, lhs, rhs } => self.infer_binary(ast, op, lhs, rhs, span),
            ExprKind::Unary { op, operand } => self.infer_unary(ast, op, operand, span),
            ExprKind::OpChain { first, rest } => self.infer_opchain(ast, first, &rest),
            ExprKind::Call { callee, args } => self.infer_call(ast, e, callee, &args, span),
            ExprKind::Field { base, name } => self.infer_field(ast, e, base, name, span),
            ExprKind::Index { base, index } => self.infer_index(ast, base, index, span),
            ExprKind::If {
                cond,
                then_block,
                else_,
            } => self.check_if(ast, cond, &then_block, else_, None),
            ExprKind::Match { scrutinee, arms } => {
                let r = self.fresh();
                self.check_match(ast, e, scrutinee, &arms, Some(&r));
                r
            }
            ExprKind::Block(b) => self.check_block(ast, &b, None),
            ExprKind::Record {
                ctor,
                fields,
                spread,
            } => self.check_record(ast, e, ctor.as_deref(), &fields, spread, None),
            ExprKind::Do { stmts, trailing } => {
                let r = self.fresh();
                self.check_do(ast, e, &stmts, trailing, &r);
                r
            }
            ExprKind::Pure(inner) => {
                self.defer(e, DeferKind::Pure);
                self.infer(ast, inner);
                self.fresh()
            }
            ExprKind::Lambda { params, body } => {
                self.check_lambda(ast, e, &params, body, None, span)
            }
            ExprKind::Try(inner) => {
                self.defer(e, DeferKind::Try);
                self.infer(ast, inner);
                self.fresh()
            }
            ExprKind::Unwrap(inner) => {
                self.defer(e, DeferKind::Unwrap);
                self.infer(ast, inner);
                self.fresh()
            }
            ExprKind::TryExpr(inner) => {
                self.defer(e, DeferKind::TryExpr);
                self.infer(ast, inner);
                self.fresh()
            }
            ExprKind::Await(inner) => {
                self.defer(e, DeferKind::Await);
                self.infer(ast, inner);
                self.fresh()
            }
            ExprKind::DynImport(path) => self.infer_dyn_import(&path),
            ExprKind::Error => Ty::Error,
        };
        self.record_ty(e, t.clone());
        t
    }

    // ---- literals ------------------------------------------------------

    fn infer_lit(&mut self, e: ExprId, l: &Lit) -> Ty {
        let (ty, val) = match l {
            Lit::Int(s) => {
                let raw = self.cx.interner.resolve(*s);
                (self.cx.prim("Int"), LitVal::Int(parse_int(&raw)))
            }
            Lit::Number(s) => {
                let raw = self.cx.interner.resolve(*s);
                (self.cx.prim("Number"), LitVal::Number(parse_number(&raw)))
            }
            Lit::Str(s) => {
                let raw = self.cx.interner.resolve(*s);
                (self.cx.prim("String"), LitVal::Str(unescape_str(&raw)))
            }
            Lit::Char(s) => {
                let raw = self.cx.interner.resolve(*s);
                (self.cx.prim("Char"), LitVal::Char(unescape_char(&raw)))
            }
            Lit::Bool(b) => (self.cx.prim("Bool"), LitVal::Bool(*b)),
            Lit::Unit => (self.cx.prim("Unit"), LitVal::Unit),
        };
        self.tables.literals.insert(e, val);
        ty
    }

    // ---- names & constructors -----------------------------------------

    fn infer_ident(&mut self, e: ExprId, name: Symbol, span: Span) -> Ty {
        if let Some(t) = self.lookup(name) {
            self.tables.resolutions.insert(e, Resolution::Local);
            return t;
        }
        match self.scope_value(name) {
            Some(d) => match self.cx.sigs.get(&d).cloned() {
                Some(Signature::Fn(sig)) | Some(Signature::Ctor(sig)) => {
                    self.tables.resolutions.insert(e, Resolution::Direct(d));
                    self.instantiate_fn_ty(e, &sig)
                }
                Some(Signature::Let(t)) => {
                    self.tables.resolutions.insert(e, Resolution::Direct(d));
                    t
                }
                _ => {
                    self.tables.resolutions.insert(e, Resolution::Direct(d));
                    self.fresh()
                }
            },
            None => {
                // An identifier that resolves nowhere. It may still be a name we
                // deliberately type permissively: a global function reachable as
                // a bare call, or a trait method used UFCS-style as a plain call
                // (`area(s)`). Those stay `Unknown` (typed as a fresh var, no
                // error). A name that is known nowhere at all is a genuine
                // unresolved-value error, reported in M3's unresolved-name family
                // (`E-PARSE`, the same code M3 uses for an unresolved type).
                self.tables.resolutions.insert(e, Resolution::Unknown);
                if !self.name_is_known_value(name) {
                    self.emit(
                        ErrCode::Parse,
                        span,
                        format!("unresolved name `{}`", self.cx.interner.resolve(name)),
                    );
                }
                self.fresh()
            }
        }
    }

    /// Whether `name` is known *somewhere* as a value, so an unresolved lookup
    /// stays permissive rather than becoming an error. This holds when the name
    /// is bound in the module's value scope with a non-`Def` resolution (an asset
    /// import, a builtin, a namespace, or a poisoned import — all already
    /// diagnosed at their root if wrong), a prelude value, a global function
    /// reachable as a bare call, or a trait method used UFCS-style (`area(s)`).
    fn name_is_known_value(&self, name: Symbol) -> bool {
        self.cx.analysis.resolved.scopes[self.mid.0 as usize]
            .values
            .contains_key(&name)
            || self.cx.prelude_values.contains_key(&name)
            || self.cx.fns_by_name.contains_key(&name)
            || self.cx.methods_by_name.contains_key(&name)
    }

    /// Resolve a value name through the module scope to a `DefId`, falling back
    /// to the auto-imported prelude values.
    fn scope_value(&self, name: Symbol) -> Option<DefId> {
        match self.cx.analysis.resolved.scopes[self.mid.0 as usize]
            .values
            .get(&name)
            .copied()
        {
            Some(Res::Def(d)) => Some(d),
            _ => self.cx.prelude_values.get(&name).copied(),
        }
    }

    fn infer_ctor(&mut self, e: ExprId, path: &[PathSeg], _targs: &[TypeId]) -> Ty {
        let Some(d) = self.resolve_ctor_path(path) else {
            self.tables.resolutions.insert(e, Resolution::Unknown);
            return self.fresh();
        };
        match self.cx.sigs.get(&d).cloned() {
            Some(Signature::Ctor(sig)) => {
                self.tables.resolutions.insert(e, Resolution::Ctor(d));
                let fn_ty = self.instantiate_fn_ty(e, &sig);
                // Nullary constructor used bare => its result type.
                if sig.params.is_empty() {
                    if let Ty::Fn { ret, .. } = &fn_ty {
                        return (**ret).clone();
                    }
                }
                fn_ty
            }
            Some(Signature::Fn(sig)) => {
                self.tables.resolutions.insert(e, Resolution::Direct(d));
                self.instantiate_fn_ty(e, &sig)
            }
            Some(Signature::Let(t)) => {
                self.tables.resolutions.insert(e, Resolution::Direct(d));
                t
            }
            _ => {
                self.tables.resolutions.insert(e, Resolution::Unknown);
                self.fresh()
            }
        }
    }

    fn resolve_ctor_path(&self, path: &[PathSeg]) -> Option<DefId> {
        if path.is_empty() {
            return None;
        }
        if path.len() == 1 {
            return self.scope_value(path[0].name);
        }
        // Qualified `P.Member`: namespace-import qualifier.
        let scope = &self.cx.analysis.resolved.scopes[self.mid.0 as usize];
        if let Some(&target) = scope.namespaces.get(&path[0].name) {
            // Look up the member's value DefId in the target module.
            return self
                .cx
                .analysis
                .resolved
                .scopes
                .get(target.0 as usize)
                .and_then(|s| match s.values.get(&path[1].name).copied() {
                    Some(Res::Def(d)) => Some(d),
                    _ => None,
                });
        }
        None
    }

    // ---- generic instantiation ----------------------------------------

    /// Instantiate a generic function signature with fresh variables, record the
    /// instantiation + bound obligations under `site`, and return its `Ty::Fn`.
    fn instantiate_fn_ty(&mut self, site: ExprId, sig: &FnSig) -> Ty {
        let (fn_ty, _obl) = self.instantiate_fn(site, sig);
        fn_ty
    }

    fn instantiate_fn(&mut self, site: ExprId, sig: &FnSig) -> (Ty, Vec<(TyVarId, Vec<DefId>)>) {
        let mut map: HashMap<TyVarId, Ty> = HashMap::new();
        let mut inst_args = Vec::new();
        let mut obligations = Vec::new();
        for g in &sig.generics {
            let fv = self.u.fresh_pub();
            map.insert(g.var, Ty::Var(fv));
            inst_args.push(Ty::Var(fv));
            if !g.bounds.is_empty() {
                obligations.push((fv, g.bounds.clone()));
            }
        }
        if !inst_args.is_empty() {
            self.tables.instantiations.insert(site, inst_args);
        }
        let fn_ty = Ty::Fn {
            params: sig.params.iter().map(|p| subst_map(p, &map)).collect(),
            ret: Box::new(subst_map(&sig.ret, &map)),
            throws: sig.throws.as_ref().map(|t| Box::new(subst_map(t, &map))),
        };
        (fn_ty, obligations)
    }

    /// Discharge bound obligations after a generic call's arguments unified.
    fn discharge_obligations(&mut self, site: ExprId, obl: &[(TyVarId, Vec<DefId>)], span: Span) {
        for (v, traits) in obl {
            let ty = self.zonk(&Ty::Var(*v));
            for &tr in traits {
                match self.has_instance(tr, &ty) {
                    InstanceCheck::Yes | InstanceCheck::Bound => {}
                    InstanceCheck::Unknown => {
                        self.tables.dict_reqs.push(DictReq {
                            site,
                            trait_def: tr,
                            ty: ty.clone(),
                        });
                    }
                    InstanceCheck::No => {
                        self.emit(
                            ErrCode::NoInstance,
                            span,
                            format!(
                                "the type `{}` does not implement `{}`",
                                self.print(&ty),
                                self.cx.head_name(tr)
                            ),
                        );
                    }
                }
            }
        }
    }

    // ---- operators -----------------------------------------------------

    fn infer_binary(&mut self, ast: &Ast, op: BinOp, lhs: ExprId, rhs: ExprId, span: Span) -> Ty {
        let lt = self.infer(ast, lhs);
        let rt = self.infer(ast, rhs);
        match op {
            BinOp::And | BinOp::Or => {
                let b = self.cx.prim("Bool");
                self.unify(&lt, &b, ast.expr(lhs).span);
                self.unify(&rt, &b, ast.expr(rhs).span);
                b
            }
            BinOp::Eq | BinOp::Ne => {
                self.unify(&lt, &rt, span);
                self.require_class(&lt, "Eq", span);
                self.cx.prim("Bool")
            }
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                self.unify(&lt, &rt, span);
                self.require_class(&lt, "Ord", span);
                self.cx.prim("Bool")
            }
            BinOp::Concat => {
                self.unify(&lt, &rt, span);
                self.require_concat(&lt, span);
                self.zonk(&lt)
            }
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem => {
                self.unify(&lt, &rt, span);
                self.require_numeric(&lt, span);
                self.zonk(&lt)
            }
        }
    }

    fn infer_unary(&mut self, ast: &Ast, op: UnOp, operand: ExprId, span: Span) -> Ty {
        let t = self.infer(ast, operand);
        match op {
            UnOp::Neg => {
                self.require_numeric(&t, span);
                self.zonk(&t)
            }
            UnOp::Not => {
                let b = self.cx.prim("Bool");
                self.unify(&t, &b, span);
                b
            }
        }
    }

    /// A residual user-operator chain. Every `OpChain` is rewritten into nested
    /// two-argument calls by the M2 fixity pass ([`flint_syntax::fixity`]) which
    /// runs over each declaration's AST *before* body checking (see
    /// `crate::check`), so a well-formed body never reaches here. This arm is a
    /// defensive fallback only: it checks the operands leniently and yields a
    /// fresh var. There is no hardcoded `|>` handling — pipelines flow through
    /// `applyTo` like any other fixity alias, and an operator with no declared
    /// fixity is reported `E-OP-UNKNOWN` by the fixity pass, not here.
    fn infer_opchain(&mut self, ast: &Ast, first: ExprId, rest: &[OpLink]) -> Ty {
        self.infer(ast, first);
        for link in rest {
            self.infer_lenient(ast, &[link.rhs]);
        }
        self.fresh()
    }

    // ---- classes / operator constraints -------------------------------

    fn require_class(&mut self, t: &Ty, class: &str, span: Span) {
        let Some(&trait_def) = self.cx.curated.get(&self.cx.interner.intern(class)) else {
            return;
        };
        if let InstanceCheck::No = self.has_instance(trait_def, t) {
            self.emit(
                ErrCode::NoInstance,
                span,
                format!(
                    "the type `{}` does not implement `{class}` (required by this operator)",
                    self.print(t)
                ),
            );
        }
    }

    fn require_numeric(&mut self, t: &Ty, span: Span) {
        let z = self.zonk(t);
        match z {
            Ty::Var(_) | Ty::Error => {}
            Ty::Ctor { head, .. }
                if self.cx.prim_head("Int") == Some(head)
                    || self.cx.prim_head("Number") == Some(head) => {}
            _ => self.emit(
                ErrCode::TypeMismatch,
                span,
                format!(
                    "arithmetic operator requires `Int` or `Number`, found `{}`",
                    self.print(&z)
                ),
            ),
        }
    }

    fn require_concat(&mut self, t: &Ty, span: Span) {
        let z = self.zonk(t);
        match z {
            Ty::Var(_) | Ty::Error => {}
            Ty::Ctor { head, .. }
                if self.cx.prim_head("String") == Some(head)
                    || self.cx.prim_head("Array") == Some(head) => {}
            _ => self.emit(
                ErrCode::TypeMismatch,
                span,
                format!(
                    "`++` requires `String` or `Array<T>`, found `{}`",
                    self.print(&z)
                ),
            ),
        }
    }

    /// Whether `ty` has an instance of `trait_def`.
    ///
    /// The four structural classes (`Eq`/`Ord`/`Show`/`Hash`) resolve
    /// **recursively**: a composite has the class iff every component does.
    /// This covers scalars (no components → yes), tuples/records (field-wise),
    /// and the conditional std/derived instances (`Eq<Option<A>>` needs
    /// `A: Eq`, `Eq<Result<A, E>>` needs both, `Eq<Array<A>>` needs `A: Eq`),
    /// which are keyed by head but only hold when their type arguments do. Other
    /// classes (`Monad`, user traits, …) are nominal: the presence of the
    /// `(trait, head)` instance row is sufficient and unconditional.
    fn has_instance(&self, trait_def: DefId, ty: &Ty) -> InstanceCheck {
        let z = self.u.subst().apply(ty);
        let structural = self.is_structural_class(trait_def);
        match &z {
            Ty::Error => InstanceCheck::Yes,
            Ty::Var(v) => {
                if let Some(bs) = self.bounds.get(v) {
                    if bs.contains(&trait_def) {
                        return InstanceCheck::Bound;
                    }
                }
                InstanceCheck::Unknown
            }
            Ty::Tuple(es) => {
                if structural {
                    self.all_have(trait_def, es)
                } else {
                    InstanceCheck::No
                }
            }
            Ty::Record { fields, .. } => {
                if structural {
                    let ftys: Vec<Ty> = fields.iter().map(|(_, t)| t.clone()).collect();
                    self.all_have(trait_def, &ftys)
                } else {
                    InstanceCheck::No
                }
            }
            Ty::Fn { .. } | Ty::CtorParam { .. } => InstanceCheck::No,
            Ty::Ctor { head, args } => {
                if self.cx.instances.contains_key(&(trait_def, *head)) {
                    // A concrete/std/derived instance for this head. Structural
                    // classes are conditional on the type arguments; others hold
                    // unconditionally.
                    if structural {
                        return self.all_have(trait_def, args);
                    }
                    return InstanceCheck::Yes;
                }
                if structural && self.cx.is_scalar(*head) {
                    return InstanceCheck::Yes;
                }
                InstanceCheck::No
            }
        }
    }

    /// Combine the instance-checks of several component types: any missing
    /// (`No`) fails the whole; else any still-unknown (`Unknown`) is unknown;
    /// else all present (`Yes`/`Bound`).
    fn all_have(&self, trait_def: DefId, tys: &[Ty]) -> InstanceCheck {
        let mut result = InstanceCheck::Yes;
        for t in tys {
            match self.has_instance(trait_def, t) {
                InstanceCheck::No => return InstanceCheck::No,
                InstanceCheck::Unknown => result = InstanceCheck::Unknown,
                InstanceCheck::Yes | InstanceCheck::Bound => {}
            }
        }
        result
    }

    fn is_structural_class(&self, trait_def: DefId) -> bool {
        ["Eq", "Ord", "Show", "Hash"]
            .iter()
            .any(|n| self.cx.curated.get(&self.cx.interner.intern(n)) == Some(&trait_def))
    }

    // ---- calls & methods ----------------------------------------------

    fn infer_call(
        &mut self,
        ast: &Ast,
        e: ExprId,
        callee: ExprId,
        args: &[ExprId],
        span: Span,
    ) -> Ty {
        // Pipeline lowering. The M2 fixity pass rewrites `x |> g(a…)` into
        // `applyTo(x, g(a…))` (reverse application). Flint is uncurried, so a
        // pipe whose right operand is itself a call must lower **pipe-first** —
        // `g(x, a…)` — for it to be well-typed. The compiler recognises `applyTo`
        // (the prelude pipeline primitive, resolved by DefId, not by matching the
        // `|>` glyph) and performs that splice here; `applyTo(x, g)` on a bare
        // (non-call) `g` keeps its `g(x)` reverse-application meaning.
        if args.len() == 2 && self.is_applyto_callee(ast, callee) {
            if let ExprKind::Call {
                callee: inner,
                args: inner_args,
            } = ast.expr(args[1]).kind.clone()
            {
                let mut all = vec![args[0]];
                all.extend(inner_args.iter().copied());
                self.tables.resolutions.insert(e, Resolution::Unknown);
                let inner_span = ast.expr(args[1]).span;
                return self.apply_callee(ast, args[1], inner, &all, inner_span, None);
            }
        }
        // A `Field` callee is either a qualified module-member call
        // (`Ref.new(x)`) or a UFCS/method call (`xs.map(f)`).
        if let ExprKind::Field { base, name } = ast.expr(callee).kind.clone() {
            if let Some(d) = self.resolve_qualified(ast, base, name) {
                return self.apply_direct(ast, e, callee, d, args, span);
            }
            return self.infer_method_call(ast, e, callee, base, name, args, span);
        }
        self.apply_callee(ast, e, callee, args, span, None)
    }

    /// Whether `callee` is a plain reference to the prelude `applyTo` (the
    /// pipeline primitive) — an identifier that is not shadowed by a local and
    /// resolves to the `applyTo` value `DefId`.
    fn is_applyto_callee(&self, ast: &Ast, callee: ExprId) -> bool {
        let ExprKind::Ident(name) = ast.expr(callee).kind else {
            return false;
        };
        if self.lookup(name).is_some() {
            return false;
        }
        let applyto = self
            .cx
            .prelude_values
            .get(&self.cx.interner.intern("applyTo"));
        applyto.is_some() && self.scope_value(name) == applyto.copied()
    }

    /// Resolve `Qualifier.member` where `Qualifier` is a namespace import or a
    /// type name, to the value `DefId` of `member` in the qualified module.
    fn resolve_qualified(&self, ast: &Ast, base: ExprId, member: Symbol) -> Option<DefId> {
        let seg = match &ast.expr(base).kind {
            ExprKind::Ident(s) => *s,
            ExprKind::Ctor { path, .. } if path.len() == 1 => path[0].name,
            _ => return None,
        };
        let scope = &self.cx.analysis.resolved.scopes[self.mid.0 as usize];
        // Namespace import qualifier.
        let target = if let Some(&t) = scope.namespaces.get(&seg) {
            Some(t)
        } else {
            // A type name qualifies its home module's value members.
            match scope.types.get(&seg).copied() {
                Some(Res::Def(td)) => self.cx.module_of.get(&td).copied(),
                _ => None,
            }
        }?;
        match self
            .cx
            .analysis
            .resolved
            .scopes
            .get(target.0 as usize)?
            .values
            .get(&member)
            .copied()
        {
            Some(Res::Def(d)) => Some(d),
            _ => None,
        }
    }

    /// A direct (non-UFCS) call to a resolved value `DefId`.
    fn apply_direct(
        &mut self,
        ast: &Ast,
        site: ExprId,
        callee: ExprId,
        d: DefId,
        args: &[ExprId],
        span: Span,
    ) -> Ty {
        let (res, fn_ty, obl) = match self.cx.sigs.get(&d).cloned() {
            Some(Signature::Fn(sig)) => {
                let (t, o) = self.instantiate_fn(site, &sig);
                (Resolution::Direct(d), t, o)
            }
            Some(Signature::Ctor(sig)) => {
                let (t, o) = self.instantiate_fn(site, &sig);
                (Resolution::Ctor(d), t, o)
            }
            Some(Signature::Let(t)) => (Resolution::Direct(d), t, Vec::new()),
            _ => {
                self.infer_lenient(ast, args);
                self.tables.resolutions.insert(site, Resolution::Unknown);
                return self.fresh();
            }
        };
        self.tables.resolutions.insert(callee, res.clone());
        self.tables.resolutions.insert(site, res);
        let ret = self.apply_fn(&fn_ty, args, ast, span);
        self.discharge_obligations(site, &obl, span);
        ret
    }

    /// Apply an ordinary callee expression to positional args. A callee that
    /// resolves to a declared generic function/constructor is applied through
    /// [`Self::apply_direct`] so its bound obligations are discharged.
    fn apply_callee(
        &mut self,
        ast: &Ast,
        site: ExprId,
        callee: ExprId,
        args: &[ExprId],
        span: Span,
        _first_known: Option<Ty>,
    ) -> Ty {
        let resolved = match &ast.expr(callee).kind {
            ExprKind::Ident(name) if self.lookup(*name).is_none() => self.scope_value(*name),
            ExprKind::Ctor { path, .. } => self.resolve_ctor_path(path),
            _ => None,
        };
        if let Some(d) = resolved {
            if matches!(
                self.cx.sigs.get(&d),
                Some(Signature::Fn(_)) | Some(Signature::Ctor(_))
            ) {
                return self.apply_direct(ast, site, callee, d, args, span);
            }
        }
        let f = self.infer(ast, callee);
        self.apply_fn(&f, args, ast, span)
    }

    /// Apply a function type to argument expressions, checking arity and each
    /// argument against the corresponding parameter type.
    fn apply_fn(&mut self, f: &Ty, args: &[ExprId], ast: &Ast, span: Span) -> Ty {
        let fz = self.zonk(f);
        match fz {
            Ty::Fn { params, ret, .. } => {
                let params = normalize_params(params);
                if params.len() != args.len() {
                    self.emit(
                        ErrCode::Arity,
                        span,
                        format!(
                            "this call passes {} argument(s), but the function takes {}",
                            args.len(),
                            params.len()
                        ),
                    );
                    for a in args {
                        self.infer(ast, *a);
                    }
                    return *ret;
                }
                for (a, p) in args.iter().zip(params.iter()) {
                    self.check(ast, *a, p);
                }
                *ret
            }
            Ty::Var(_) | Ty::Error => {
                // Unknown callee: infer args permissively, result unknown.
                self.infer_lenient(ast, args);
                self.fresh()
            }
            other => {
                self.emit(
                    ErrCode::TypeMismatch,
                    span,
                    format!("this is not callable: `{}`", self.print(&other)),
                );
                self.infer_lenient(ast, args);
                self.fresh()
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn infer_method_call(
        &mut self,
        ast: &Ast,
        site: ExprId,
        field_node: ExprId,
        base: ExprId,
        name: Symbol,
        args: &[ExprId],
        span: Span,
    ) -> Ty {
        let base_ty = self.infer(ast, base);
        let bz = self.zonk(&base_ty);

        // (1) Record field of function type.
        if let Some((fty, is_field)) = self.record_field_fn(&bz, name) {
            if is_field {
                self.tables
                    .resolutions
                    .insert(field_node, Resolution::FieldCall(name));
                self.tables
                    .resolutions
                    .insert(site, Resolution::FieldCall(name));
                return self.apply_fn(&fty, args, ast, span);
            }
        }

        // Only a *concrete* receiver (nominal ctor or record) drives UFCS /
        // trait-method resolution. An unknown receiver (a fresh var, a `throws`
        // hole, a trait constructor parameter, a tuple, …) stays permissive so
        // module-member calls (`m.mount(...)`) and deferred receivers do not
        // spuriously mis-resolve.
        if !matches!(bz, Ty::Ctor { .. } | Ty::Record { .. }) {
            self.infer_lenient(ast, args);
            self.tables.resolutions.insert(site, Resolution::Unknown);
            return self.fresh();
        }

        // (2)+(3) Global function (UFCS) or trait-method candidate search.
        let cands = self.method_candidates(&bz, name);
        match cands.len() {
            1 => {
                let c = &cands[0].clone();
                let res = c.resolution();
                self.tables.resolutions.insert(field_node, res.clone());
                self.tables.resolutions.insert(site, res);
                let (fn_ty, obl) = self.instantiate_fn(site, &c.sig);
                let ret = self.apply_fn_receiver(&fn_ty, base, &base_ty, args, ast, span);
                self.discharge_obligations(site, &obl, span);
                ret
            }
            0 => {
                // No candidate. Only a *known concrete* receiver with no field is
                // a hard error; otherwise stay permissive.
                self.infer_lenient(ast, args);
                if self.is_concrete_head(&bz) && !self.has_any_field(&bz, name) {
                    self.emit(
                        ErrCode::UnknownField,
                        span,
                        format!(
                            "no method or field `{}` on type `{}`",
                            self.cx.interner.resolve(name),
                            self.print(&bz)
                        ),
                    );
                }
                self.tables.resolutions.insert(site, Resolution::Unknown);
                self.fresh()
            }
            _ => {
                self.infer_lenient(ast, args);
                self.emit(
                    ErrCode::AmbiguousMethod,
                    span,
                    format!(
                        "ambiguous method `{}` on `{}`: multiple candidates",
                        self.cx.interner.resolve(name),
                        self.print(&bz)
                    ),
                );
                self.tables.resolutions.insert(site, Resolution::Unknown);
                self.fresh()
            }
        }
    }

    /// Apply a UFCS function type, unifying its first parameter with the
    /// receiver and the rest with `args`.
    fn apply_fn_receiver(
        &mut self,
        f: &Ty,
        _base: ExprId,
        base_ty: &Ty,
        args: &[ExprId],
        ast: &Ast,
        span: Span,
    ) -> Ty {
        let fz = self.zonk(f);
        match fz {
            Ty::Fn { params, ret, .. } => {
                let params = normalize_params(params);
                if params.is_empty() {
                    self.emit(ErrCode::Arity, span, "method takes no receiver".to_string());
                    return *ret;
                }
                self.unify(base_ty, &params[0], span);
                let rest = &params[1..];
                if rest.len() != args.len() {
                    self.emit(
                        ErrCode::Arity,
                        span,
                        format!(
                            "this method call passes {} argument(s), but expects {}",
                            args.len(),
                            rest.len()
                        ),
                    );
                    for a in args {
                        self.infer(ast, *a);
                    }
                    return *ret;
                }
                for (a, p) in args.iter().zip(rest.iter()) {
                    self.check(ast, *a, p);
                }
                *ret
            }
            _ => {
                for a in args {
                    self.infer(ast, *a);
                }
                self.fresh()
            }
        }
    }

    /// Collect UFCS + trait-method candidates for `name` on receiver `bz`.
    fn method_candidates(&self, bz: &Ty, name: Symbol) -> Vec<MethodCand> {
        let mut out: Vec<MethodCand> = Vec::new();
        let base_head = bz.head_ctor();
        // Global functions named `name` whose first param matches the receiver.
        if let Some(defs) = self.cx.fns_by_name.get(&name) {
            for &d in defs {
                if let Some(Signature::Fn(sig)) = self.cx.sigs.get(&d) {
                    if self.first_param_matches(sig, base_head) {
                        out.push(MethodCand {
                            sig: sig.clone(),
                            kind: MethodKind::Direct(d),
                        });
                    }
                }
            }
        }
        // Trait methods named `name`, when an instance exists for the receiver
        // head or the receiver is a bound generic variable.
        if let Some(ms) = self.cx.methods_by_name.get(&name) {
            for &(trait_def, idx) in ms {
                if let Some(Signature::Trait(tsig)) = self.cx.sigs.get(&trait_def) {
                    if let Some(item) = tsig.items.get(idx) {
                        let (has, inst, bidx) = self.trait_applies(trait_def, bz, base_head);
                        if has {
                            out.push(MethodCand {
                                sig: item.sig.clone(),
                                kind: MethodKind::Trait {
                                    trait_def,
                                    method: item.name,
                                    instance: inst,
                                    bound_index: bidx,
                                },
                            });
                        }
                    }
                }
            }
        }
        // De-duplicate a trait method that is also reachable as a plain function
        // is not possible here (distinct sources); keep as-is.
        out
    }

    fn first_param_matches(&self, sig: &FnSig, base_head: Option<DefId>) -> bool {
        let Some(p0) = sig.params.first() else {
            return false;
        };
        match p0 {
            Ty::Var(_) | Ty::Error => true,
            Ty::Ctor { head, .. } => match base_head {
                Some(h) => h == *head,
                None => true, // receiver unknown: allow
            },
            Ty::Tuple(_) | Ty::Record { .. } | Ty::Fn { .. } | Ty::CtorParam { .. } => {
                base_head.is_none()
            }
        }
    }

    /// Whether `trait_def` applies to receiver `bz`, returning the concrete
    /// instance key and/or the satisfying bound index.
    fn trait_applies(
        &self,
        trait_def: DefId,
        bz: &Ty,
        base_head: Option<DefId>,
    ) -> (bool, Option<(DefId, DefId)>, Option<usize>) {
        if let Some(h) = base_head {
            if self.cx.instances.contains_key(&(trait_def, h)) {
                return (true, Some((trait_def, h)), None);
            }
            if self.is_structural_class(trait_def) && self.cx.is_scalar(h) {
                return (true, None, None);
            }
        }
        if let Ty::Var(v) = bz {
            if let Some(bs) = self.bounds.get(v) {
                if let Some(i) = bs.iter().position(|t| *t == trait_def) {
                    return (true, None, Some(i));
                }
            }
        }
        (false, None, None)
    }

    fn is_concrete_head(&self, t: &Ty) -> bool {
        matches!(t, Ty::Ctor { .. })
    }

    fn record_field_fn(&self, bz: &Ty, name: Symbol) -> Option<(Ty, bool)> {
        let fields = self.record_fields(bz)?;
        for (fname, fty, _vis) in fields {
            if fname == name {
                let is_fn = matches!(self.zonk(&fty), Ty::Fn { .. } | Ty::Var(_));
                return Some((fty, is_fn));
            }
        }
        None
    }

    fn has_any_field(&self, bz: &Ty, name: Symbol) -> bool {
        self.record_fields(bz)
            .map(|fs| fs.iter().any(|(n, _, _)| *n == name))
            .unwrap_or(false)
    }

    // ---- field access & index -----------------------------------------

    fn infer_field(&mut self, ast: &Ast, e: ExprId, base: ExprId, name: Symbol, span: Span) -> Ty {
        let base_ty = self.infer(ast, base);
        let bz = self.zonk(&base_ty);
        if let Some(fields) = self.record_fields(&bz) {
            for (fname, fty, exported) in fields {
                if fname == name {
                    // Cross-module private-field access check.
                    if !exported {
                        if let Some(head) = bz.head_ctor() {
                            let owner = self.cx.module_of.get(&head).copied();
                            if owner != Some(self.mid) {
                                self.emit(
                                    ErrCode::PrivateField,
                                    span,
                                    format!(
                                        "field `{}` of `{}` is private to its module",
                                        self.cx.interner.resolve(name),
                                        self.print(&bz)
                                    ),
                                );
                            }
                        }
                    }
                    self.tables.resolutions.insert(e, Resolution::Field(name));
                    return fty;
                }
            }
            // Known record, unknown field.
            self.emit(
                ErrCode::UnknownField,
                span,
                format!(
                    "no field `{}` on `{}`",
                    self.cx.interner.resolve(name),
                    self.print(&bz)
                ),
            );
            return self.fresh();
        }
        // Unknown / non-record base: permissive.
        self.tables.resolutions.insert(e, Resolution::Field(name));
        self.fresh()
    }

    fn infer_index(&mut self, ast: &Ast, base: ExprId, index: ExprId, span: Span) -> Ty {
        let bt = self.infer(ast, base);
        let it = self.infer(ast, index);
        let int = self.cx.prim("Int");
        self.unify(&it, &int, ast.expr(index).span);
        let elem = self.fresh();
        let arr = self.array_of(elem.clone());
        // Only enforce Array-ness when the base is a concrete non-array type.
        let bz = self.zonk(&bt);
        match &bz {
            Ty::Var(_) | Ty::Error => {}
            Ty::Ctor { head, .. } if self.cx.prim_head("Array") == Some(*head) => {
                self.unify(&bt, &arr, span);
            }
            _ => {
                self.emit(
                    ErrCode::TypeMismatch,
                    span,
                    format!("cannot index into `{}` (not an `Array`)", self.print(&bz)),
                );
            }
        }
        elem
    }

    // ---- if / match / block / do --------------------------------------

    fn check_if(
        &mut self,
        ast: &Ast,
        cond: ExprId,
        then_block: &Block,
        else_: Option<ExprId>,
        expected: Option<&Ty>,
    ) -> Ty {
        let b = self.cx.prim("Bool");
        self.check(ast, cond, &b);
        let result = expected.cloned().unwrap_or_else(|| self.fresh());
        let then_ty = self.check_block(ast, then_block, Some(&result));
        self.unify(&then_ty, &result, then_block.span);
        match else_ {
            Some(els) => {
                self.check(ast, els, &result);
            }
            None => {
                // No else => the whole `if` is Unit.
                let unit = self.cx.prim("Unit");
                self.unify(&result, &unit, then_block.span);
            }
        }
        result
    }

    fn check_match(
        &mut self,
        ast: &Ast,
        e: ExprId,
        scrutinee: ExprId,
        arms: &[MatchArm],
        expected: Option<&Ty>,
    ) {
        self.defer(e, DeferKind::Match);
        let st = self.infer(ast, scrutinee);
        let result = expected.cloned().unwrap_or_else(|| self.fresh());
        let b = self.cx.prim("Bool");
        for arm in arms {
            self.push_scope();
            self.bind_pattern(ast, arm.pat, &st);
            if let Some(g) = arm.guard {
                self.check(ast, g, &b);
            }
            self.check(ast, arm.body, &result);
            self.pop_scope();
        }
    }

    fn check_block(&mut self, ast: &Ast, b: &Block, expected: Option<&Ty>) -> Ty {
        self.push_scope();
        for s in &b.stmts {
            self.check_stmt(ast, s);
        }
        let ty = match b.trailing {
            Some(t) => {
                let exp = expected.cloned().unwrap_or_else(|| self.fresh());
                self.check(ast, t, &exp);
                exp
            }
            None => self.cx.prim("Unit"),
        };
        self.pop_scope();
        ty
    }

    fn check_stmt(&mut self, ast: &Ast, s: &Stmt) {
        match s {
            Stmt::Let { pat, ty, value, .. } => {
                let vt = match ty {
                    Some(tid) => {
                        let ann = self.lower_local_type(ast, *tid);
                        self.check(ast, *value, &ann);
                        ann
                    }
                    None => self.infer(ast, *value),
                };
                self.bind_pattern(ast, *pat, &vt);
            }
            Stmt::For {
                pat, iter, body, ..
            } => {
                self.defer(*iter, DeferKind::ForSpine);
                let it = self.infer(ast, *iter);
                let elem = self.fresh();
                let arr = self.array_of(elem.clone());
                // Permissive except for a concrete non-`Array` iterable, which
                // is a real error (`for` iterates arrays).
                let iz = self.zonk(&it);
                match &iz {
                    Ty::Ctor { head, .. } if self.cx.prim_head("Array") == Some(*head) => {
                        self.unify(&it, &arr, ast.expr(*iter).span);
                    }
                    Ty::Ctor { .. } | Ty::Tuple(_) | Ty::Record { .. } => {
                        self.emit(
                            ErrCode::TypeMismatch,
                            ast.expr(*iter).span,
                            format!("`for` requires an `Array`, found `{}`", self.print(&iz)),
                        );
                    }
                    _ => {}
                }
                self.push_scope();
                self.bind_pattern(ast, *pat, &elem);
                let _ = self.check_block(ast, body, None);
                self.pop_scope();
            }
            Stmt::Return { value, span } => {
                let ret = self.ret.clone();
                match value {
                    Some(v) => self.check(ast, *v, &ret),
                    None => {
                        let unit = self.cx.prim("Unit");
                        self.unify(&ret, &unit, *span);
                    }
                }
            }
            Stmt::Expr(e) => {
                self.infer(ast, *e);
            }
        }
    }

    fn check_do(
        &mut self,
        ast: &Ast,
        e: ExprId,
        stmts: &[DoStmt],
        trailing: ExprId,
        expected: &Ty,
    ) {
        self.defer(e, DeferKind::Do);
        self.push_scope();
        for s in stmts {
            match s {
                DoStmt::Bind { pat, value, .. } => {
                    // M5 owns the monadic unwrap; bind the pattern to a fresh var.
                    self.infer(ast, *value);
                    let v = self.fresh();
                    self.bind_pattern(ast, *pat, &v);
                }
                DoStmt::Let { pat, value, .. } => {
                    let vt = self.infer(ast, *value);
                    self.bind_pattern(ast, *pat, &vt);
                }
                DoStmt::For {
                    pat, iter, body, ..
                } => {
                    self.infer(ast, *iter);
                    let elem = self.fresh();
                    self.push_scope();
                    self.bind_pattern(ast, *pat, &elem);
                    let _ = self.check_block(ast, body, None);
                    self.pop_scope();
                }
                DoStmt::Expr(ex) => {
                    self.infer(ast, *ex);
                }
            }
        }
        // The trailing expression's value is the block's result; typed
        // permissively (M5 relates it to the block's monad).
        self.infer(ast, trailing);
        self.pop_scope();
        let _ = expected;
    }

    // ---- lambdas & records --------------------------------------------

    fn check_lambda(
        &mut self,
        ast: &Ast,
        _e: ExprId,
        params: &[LambdaParam],
        body: ExprId,
        expected: Option<&Ty>,
        span: Span,
    ) -> Ty {
        let expected_fn = expected.map(|t| normalize_fn(&self.zonk(t)));
        let (param_types, ret_expected): (Vec<Ty>, Option<Ty>) = match &expected_fn {
            Some(Ty::Fn {
                params: ps, ret, ..
            }) if ps.len() == params.len() => (ps.clone(), Some((**ret).clone())),
            _ => {
                // Infer param types from annotations, else fresh; a bare
                // unannotated param with NO expected type is a hard error.
                let mut pts = Vec::new();
                for p in params {
                    match p.ty {
                        Some(tid) => pts.push(self.lower_local_type(ast, tid)),
                        None => {
                            if expected.is_none() && !self.lenient {
                                self.emit(
                                    ErrCode::LambdaInfer,
                                    p.span,
                                    "cannot infer the type of this lambda parameter; annotate it or give the lambda an expected type".to_string(),
                                );
                            }
                            pts.push(self.fresh());
                        }
                    }
                }
                (pts, None)
            }
        };
        self.push_scope();
        for (p, t) in params.iter().zip(param_types.iter()) {
            if let Some(name) = p.name {
                self.bind(name, t.clone());
            }
        }
        let body_ty = match &ret_expected {
            Some(r) => {
                self.check(ast, body, r);
                r.clone()
            }
            None => self.infer(ast, body),
        };
        self.pop_scope();
        let ft = Ty::Fn {
            params: param_types,
            ret: Box::new(body_ty),
            throws: None,
        };
        // Unify against the *normalized* expected (an `(A, B) -> C` type parses
        // as a single tuple parameter; expand it before matching).
        if let Some(exp) = &expected_fn {
            self.unify(&ft, exp, span);
        }
        ft
    }

    fn check_record(
        &mut self,
        ast: &Ast,
        e: ExprId,
        ctor: Option<&[PathSeg]>,
        fields: &[FieldInit],
        spread: Option<ExprId>,
        expected: Option<&Ty>,
    ) -> Ty {
        // Constructor form `Name { .. }`: resolve to a nominal record type.
        if let Some(path) = ctor {
            if let Some(head) = self.resolve_type_head(path) {
                match self.cx.sigs.get(&head).cloned() {
                    Some(Signature::Record {
                        params,
                        fields: decl,
                    }) => {
                        return self
                            .check_record_ctor(ast, e, head, &params, &decl, fields, spread, path);
                    }
                    Some(Signature::Enum { .. }) => {
                        self.emit(
                            ErrCode::TypeMismatch,
                            path.last().map(|s| s.span).unwrap_or(ast.expr(e).span),
                            format!(
                                "`{}` is an enum, not a record type; use a variant constructor",
                                self.cx.head_name(head)
                            ),
                        );
                    }
                    _ => {}
                }
            }
        }
        // Bare structural record literal.
        let mut fs: Vec<(Symbol, Ty)> = Vec::new();
        for f in fields {
            let ft = match f.value {
                Some(v) => self.infer(ast, v),
                None => self.lookup(f.name).unwrap_or_else(|| self.fresh()),
            };
            fs.push((f.name, ft));
        }
        if let Some(s) = spread {
            self.infer(ast, s);
        }
        let _ = expected;
        Ty::record(fs, None, self.cx.interner)
    }

    #[allow(clippy::too_many_arguments)]
    fn check_record_ctor(
        &mut self,
        ast: &Ast,
        e: ExprId,
        head: DefId,
        params: &[GenericInfo],
        decl_fields: &[(Symbol, Ty)],
        fields: &[FieldInit],
        spread: Option<ExprId>,
        path: &[PathSeg],
    ) -> Ty {
        // Instantiate the record type's parameters with fresh vars.
        let mut map: HashMap<TyVarId, Ty> = HashMap::new();
        let mut args = Vec::new();
        for g in params {
            let fv = self.u.fresh_pub();
            map.insert(g.var, Ty::Var(fv));
            args.push(Ty::Var(fv));
        }
        let result = Ty::ctor(head, args);
        self.tables.resolutions.insert(e, Resolution::Ctor(head));
        let field_map: HashMap<Symbol, Ty> = decl_fields
            .iter()
            .map(|(n, t)| (*n, subst_map(t, &map)))
            .collect();
        // Spread base must be the same nominal type.
        if let Some(s) = spread {
            let st = self.infer(ast, s);
            self.unify(&st, &result, ast.expr(s).span);
        }
        let mut provided: Vec<Symbol> = Vec::new();
        for f in fields {
            provided.push(f.name);
            match field_map.get(&f.name) {
                Some(fty) => match f.value {
                    Some(v) => self.check(ast, v, fty),
                    None => {
                        // Shorthand `{ x }`: `x` must be in scope with the field type.
                        let vt = self.lookup(f.name).unwrap_or_else(|| self.fresh());
                        self.unify(&vt, fty, f.span);
                    }
                },
                None => {
                    self.emit(
                        ErrCode::UnknownField,
                        f.span,
                        format!(
                            "`{}` has no field `{}`",
                            self.cx.head_name(head),
                            self.cx.interner.resolve(f.name)
                        ),
                    );
                    if let Some(v) = f.value {
                        self.infer(ast, v);
                    }
                }
            }
        }
        // Missing fields (only when there is no spread base to supply them).
        if spread.is_none() {
            for (n, _) in decl_fields {
                if !provided.contains(n) {
                    self.emit(
                        ErrCode::TypeMismatch,
                        path.last().map(|s| s.span).unwrap_or(ast.expr(e).span),
                        format!(
                            "missing field `{}` in `{}` construction",
                            self.cx.interner.resolve(*n),
                            self.cx.head_name(head)
                        ),
                    );
                }
            }
        }
        result
    }

    // ---- dynamic import ------------------------------------------------

    fn infer_dyn_import(&mut self, path: &[PathSeg]) -> Ty {
        let module_arg = self.dyn_import_module_ty(path);
        let module_view = match self.cx.prim_head("Module") {
            Some(m) => Ty::ctor(m, vec![module_arg]),
            None => Ty::Error,
        };
        let import_err = match self.cx.prim_head("ImportError") {
            Some(d) => Ty::ctor0(d),
            None => Ty::Error,
        };
        let result = match self.cx.prim_head("Result") {
            Some(d) => Ty::ctor(d, vec![module_view, import_err]),
            None => Ty::Error,
        };
        match self.cx.prim_head("Promise") {
            Some(d) => Ty::ctor(d, vec![result]),
            None => Ty::Error,
        }
    }

    fn dyn_import_module_ty(&self, path: &[PathSeg]) -> Ty {
        let full = path
            .iter()
            .map(|s| self.cx.interner.resolve(s.name).to_string())
            .collect::<Vec<_>>()
            .join(".");
        if let Some(&mid) = self.cx.analysis.graph.by_path.get(&full) {
            if let Some(&d) = self.cx.module_def.get(&mid) {
                return Ty::ctor0(d);
            }
        }
        Ty::Error
    }

    // ---- patterns ------------------------------------------------------

    /// Check `pat` against the scrutinee/binding type `ty`, adding bindings.
    fn bind_pattern(&mut self, ast: &Ast, pat: PatId, ty: &Ty) {
        let node = ast.pat(pat).clone();
        let span = node.span;
        match node.kind {
            PatKind::Wildcard => {}
            PatKind::Bind(name) => self.bind(name, ty.clone()),
            PatKind::Lit(l) => {
                let lt = self.lit_ty(&l);
                self.unify(&lt, ty, span);
            }
            PatKind::Variant { name, payload } => {
                self.bind_variant_pattern(ast, name, &payload, ty, span);
            }
            PatKind::Tuple(elems) => {
                let ets: Vec<Ty> = (0..elems.len()).map(|_| self.fresh()).collect();
                self.unify(&Ty::Tuple(ets.clone()), ty, span);
                for (p, et) in elems.iter().zip(ets.iter()) {
                    self.bind_pattern(ast, *p, et);
                }
            }
            PatKind::Array { elems, has_rest } => {
                let elem = self.fresh();
                let arr = self.array_of(elem.clone());
                // Permissive: only pin if the scrutinee is a concrete array.
                if matches!(self.zonk(ty), Ty::Ctor { head, .. } if self.cx.prim_head("Array") == Some(head))
                {
                    self.unify(&arr, ty, span);
                }
                let _ = has_rest;
                for p in &elems {
                    self.bind_pattern(ast, *p, &elem);
                }
            }
            PatKind::Record { fields, .. } => {
                let recfields = self.record_fields(&self.zonk(ty));
                for fp in &fields {
                    let fty = recfields
                        .as_ref()
                        .and_then(|fs| fs.iter().find(|(n, _, _)| *n == fp.name))
                        .map(|(_, t, _)| t.clone())
                        .unwrap_or_else(|| self.fresh());
                    match fp.pat {
                        Some(p) => self.bind_pattern(ast, p, &fty),
                        None => self.bind(fp.name, fty),
                    }
                }
            }
            PatKind::Error => {}
        }
    }

    fn bind_variant_pattern(
        &mut self,
        ast: &Ast,
        name: Symbol,
        payload: &[PatId],
        ty: &Ty,
        span: Span,
    ) {
        // Resolve the variant constructor's signature.
        let Some(d) = self.scope_value(name) else {
            // Unknown constructor: bind payload permissively.
            for p in payload {
                let f = self.fresh();
                self.bind_pattern(ast, *p, &f);
            }
            return;
        };
        let Some(Signature::Ctor(sig)) = self.cx.sigs.get(&d).cloned() else {
            for p in payload {
                let f = self.fresh();
                self.bind_pattern(ast, *p, &f);
            }
            return;
        };
        // Instantiate the constructor: payload param types + result enum type.
        let mut map: HashMap<TyVarId, Ty> = HashMap::new();
        for g in &sig.generics {
            let fv = self.u.fresh_pub();
            map.insert(g.var, Ty::Var(fv));
        }
        let ret = subst_map(&sig.ret, &map);
        self.unify(&ret, ty, span);
        if sig.params.len() != payload.len() {
            self.emit(
                ErrCode::Arity,
                span,
                format!(
                    "pattern `{}` binds {} field(s), but the variant has {}",
                    self.cx.interner.resolve(name),
                    payload.len(),
                    sig.params.len()
                ),
            );
        }
        for (p, pty) in payload.iter().zip(sig.params.iter()) {
            let pt = subst_map(pty, &map);
            self.bind_pattern(ast, *p, &pt);
        }
    }

    fn lit_ty(&self, l: &Lit) -> Ty {
        match l {
            Lit::Int(_) => self.cx.prim("Int"),
            Lit::Number(_) => self.cx.prim("Number"),
            Lit::Str(_) => self.cx.prim("String"),
            Lit::Char(_) => self.cx.prim("Char"),
            Lit::Bool(_) => self.cx.prim("Bool"),
            Lit::Unit => self.cx.prim("Unit"),
        }
    }

    // ---- helpers -------------------------------------------------------

    fn array_of(&self, elem: Ty) -> Ty {
        match self.cx.prim_head("Array") {
            Some(d) => Ty::ctor(d, vec![elem]),
            None => Ty::Error,
        }
    }
    fn array_elem_expected(&mut self, expected: &Ty) -> Ty {
        match self.zonk(expected) {
            Ty::Ctor { head, args }
                if self.cx.prim_head("Array") == Some(head) && args.len() == 1 =>
            {
                args[0].clone()
            }
            _ => self.fresh(),
        }
    }

    fn defer(&mut self, site: ExprId, kind: DeferKind) {
        self.tables.deferred.push(DeferredSite { site, kind });
    }

    /// The lowered fields of a nominal record type, with per-field visibility.
    fn record_fields(&self, ty: &Ty) -> Option<Vec<(Symbol, Ty, bool)>> {
        match ty {
            Ty::Record { fields, .. } => {
                Some(fields.iter().map(|(n, t)| (*n, t.clone(), true)).collect())
            }
            Ty::Ctor { head, args } => {
                let head = *head;
                // Nominal record: substitute its params by the applied args and
                // read visibility from the AST decl.
                let Some(Signature::Record { params, fields }) = self.cx.sigs.get(&head) else {
                    return None;
                };
                let mut map: HashMap<TyVarId, Ty> = HashMap::new();
                for (g, a) in params.iter().zip(args.iter()) {
                    map.insert(g.var, a.clone());
                }
                let vis = self.record_field_vis(head);
                Some(
                    fields
                        .iter()
                        .map(|(n, t)| {
                            let exported = vis.get(n).copied().unwrap_or(true);
                            (*n, subst_map(t, &map), exported)
                        })
                        .collect(),
                )
            }
            _ => None,
        }
    }

    /// Read per-field `export` flags for a nominal record type from the AST.
    fn record_field_vis(&self, head: DefId) -> HashMap<Symbol, bool> {
        let mut out = HashMap::new();
        let Some(&mid) = self.cx.module_of.get(&head) else {
            return out;
        };
        let ast = self.cx.analysis.graph.ast_of(mid);
        let want = self.cx.head_name(head);
        for id in self.cx.analysis.graph.modules[mid.0 as usize].decls.clone() {
            if let DeclKind::Record { name, body, .. } = &ast.decl(id).kind {
                if self.cx.interner.resolve(*name).as_ref() == want {
                    if let TypeKind::Record { fields, .. } = &ast.type_(*body).kind {
                        for f in fields {
                            out.insert(f.name, f.exported);
                        }
                    }
                }
            }
        }
        out
    }

    /// Resolve a type-position head path to a nominal `DefId`.
    fn resolve_type_head(&self, path: &[PathSeg]) -> Option<DefId> {
        if path.is_empty() {
            return None;
        }
        let scope = &self.cx.analysis.resolved.scopes[self.mid.0 as usize];
        if path.len() == 1 {
            return match scope.types.get(&path[0].name).copied() {
                Some(Res::Def(d)) => Some(d),
                _ => self.cx.prelude.get(&path[0].name).copied(),
            };
        }
        None
    }

    /// Lower a `TypeId` appearing in a body (annotation, lambda param type)
    /// using a fresh, empty variable environment.
    fn lower_local_type(&mut self, ast: &Ast, id: TypeId) -> Ty {
        let mut env: HashMap<Symbol, TyVarId> = HashMap::new();
        self.lower_type_rec(ast, id, &mut env)
    }

    fn lower_type_rec(&mut self, ast: &Ast, id: TypeId, env: &mut HashMap<Symbol, TyVarId>) -> Ty {
        let node = ast.type_(id).clone();
        match node.kind {
            TypeKind::Fn {
                params,
                ret,
                throws,
            } => Ty::Fn {
                params: params
                    .iter()
                    .map(|p| self.lower_type_rec(ast, *p, env))
                    .collect(),
                ret: Box::new(self.lower_type_rec(ast, ret, env)),
                throws: throws.map(|t| Box::new(self.lower_type_rec(ast, t, env))),
            },
            TypeKind::App { head, args } => {
                let arg_tys: Vec<Ty> = args
                    .iter()
                    .map(|a| self.lower_type_rec(ast, *a, env))
                    .collect();
                // A bare single-segment head naming one of the enclosing
                // declaration's generic parameters resolves to that parameter's
                // (rigid) variable, so `let y: T = x` type-checks against `x: T`
                // while `let y: T = 3` is a mismatch.
                if head.len() == 1 && arg_tys.is_empty() {
                    if let Some(&v) = self.generic_env.get(&head[0].name) {
                        return Ty::Var(v);
                    }
                }
                match self.resolve_type_head(&head) {
                    Some(d) => Ty::ctor(d, arg_tys),
                    // An unresolved head (not a nominal type, not a generic in
                    // scope) yields the error placeholder so checking continues.
                    None => Ty::Error,
                }
            }
            TypeKind::Record { fields, row_tail } => {
                let mut fs: Vec<(Symbol, Ty)> = fields
                    .iter()
                    .map(|f| (f.name, self.lower_type_rec(ast, f.ty, env)))
                    .collect();
                fs.sort_by(|a, b| {
                    self.cx
                        .interner
                        .resolve(a.0)
                        .cmp(&self.cx.interner.resolve(b.0))
                });
                let row = row_tail.map(|r| *env.entry(r).or_insert_with(|| self.u.fresh_pub()));
                Ty::Record { fields: fs, row }
            }
            TypeKind::Tuple(elems) => Ty::Tuple(
                elems
                    .iter()
                    .map(|e| self.lower_type_rec(ast, *e, env))
                    .collect(),
            ),
            TypeKind::Var(s) => {
                let v = *env.entry(s).or_insert_with(|| self.u.fresh_pub());
                Ty::Var(v)
            }
            TypeKind::Error => Ty::Error,
        }
    }
}

/// A UFCS / trait-method candidate for a method call.
#[derive(Clone)]
struct MethodCand {
    sig: FnSig,
    kind: MethodKind,
}
#[derive(Clone)]
enum MethodKind {
    Direct(DefId),
    Trait {
        trait_def: DefId,
        method: Symbol,
        instance: Option<(DefId, DefId)>,
        bound_index: Option<usize>,
    },
}
impl MethodCand {
    fn resolution(&self) -> Resolution {
        match &self.kind {
            MethodKind::Direct(d) => Resolution::Direct(*d),
            MethodKind::Trait {
                trait_def,
                method,
                instance,
                bound_index,
            } => Resolution::TraitMethod {
                trait_def: *trait_def,
                method: *method,
                instance: *instance,
                bound_index: *bound_index,
            },
        }
    }
}

/// The result of an instance lookup.
enum InstanceCheck {
    /// A concrete instance (or builtin/structural) exists.
    Yes,
    /// Satisfied by a generic bound in scope.
    Bound,
    /// The type is still unknown; record a dictionary obligation.
    Unknown,
    /// No instance exists — a hard error.
    No,
}

/// Expand a function type's lone tuple parameter into a real parameter list:
/// the grammar parses `(A, B) -> C` as a one-parameter function whose parameter
/// is the tuple `(A, B)`, but Flint functions are n-ary, so `f(a, b)` and a
/// two-parameter lambda `|a, b|` must match it. A single non-tuple parameter is
/// left untouched (`(A) -> C` is genuinely 1-ary).
fn normalize_params(params: Vec<Ty>) -> Vec<Ty> {
    if params.len() == 1 {
        if let Ty::Tuple(ts) = &params[0] {
            if ts.len() >= 2 {
                return ts.clone();
            }
        }
    }
    params
}

/// Normalize a whole function type's top-level parameter list (see
/// [`normalize_params`]).
fn normalize_fn(t: &Ty) -> Ty {
    match t {
        Ty::Fn {
            params,
            ret,
            throws,
        } => Ty::Fn {
            params: normalize_params(params.clone()),
            ret: ret.clone(),
            throws: throws.clone(),
        },
        other => other.clone(),
    }
}

/// Substitute variables per `map` throughout `t`.
fn subst_map(t: &Ty, map: &HashMap<TyVarId, Ty>) -> Ty {
    match t {
        Ty::Var(v) => map.get(v).cloned().unwrap_or_else(|| t.clone()),
        Ty::Ctor { head, args } => Ty::Ctor {
            head: *head,
            args: args.iter().map(|a| subst_map(a, map)).collect(),
        },
        Ty::CtorParam { param, args } => Ty::CtorParam {
            param: *param,
            args: args.iter().map(|a| subst_map(a, map)).collect(),
        },
        Ty::Fn {
            params,
            ret,
            throws,
        } => Ty::Fn {
            params: params.iter().map(|p| subst_map(p, map)).collect(),
            ret: Box::new(subst_map(ret, map)),
            throws: throws.as_ref().map(|t| Box::new(subst_map(t, map))),
        },
        Ty::Tuple(es) => Ty::Tuple(es.iter().map(|e| subst_map(e, map)).collect()),
        Ty::Record { fields, row } => Ty::Record {
            fields: fields
                .iter()
                .map(|(n, ft)| (*n, subst_map(ft, map)))
                .collect(),
            row: *row,
        },
        Ty::Error => Ty::Error,
    }
}

/// A safe fresh-variable seed above every variable in the signature.
fn seed_of(params: &[(Symbol, Ty)], generics: &[GenericInfo], ret: &Ty) -> u32 {
    let mut max = ret.max_var_plus_one_pub();
    for (_, t) in params {
        max = max.max(t.max_var_plus_one_pub());
    }
    for g in generics {
        max = max.max(g.var.0 + 1);
    }
    max
}

// ---- literal decoding utilities ---------------------------------------

/// Parse an `Int` literal's digit text (already validated by M1). Underscores
/// are stripped; out-of-range falls back to `0` (typing does not depend on it).
fn parse_int(raw: &str) -> i128 {
    let cleaned: String = raw.chars().filter(|c| *c != '_').collect();
    cleaned.parse::<i128>().unwrap_or(0)
}

/// Parse a `Number` literal's float text.
fn parse_number(raw: &str) -> f64 {
    let cleaned: String = raw.chars().filter(|c| *c != '_').collect();
    cleaned.parse::<f64>().unwrap_or(0.0)
}

/// Decode a non-interpolated string literal's *inner* text (quotes stripped,
/// escapes decoded). M1 already validated escapes, so this is a pure decode.
fn unescape_str(raw: &str) -> String {
    let inner = raw
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(raw);
    decode_escapes(inner)
}

/// Decode a char literal to its code point.
fn unescape_char(raw: &str) -> char {
    let inner = raw
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
        .unwrap_or(raw);
    decode_escapes(inner).chars().next().unwrap_or('\0')
}

fn decode_escapes(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some('"') => out.push('"'),
            Some('\'') => out.push('\''),
            Some('0') => out.push('\0'),
            Some('$') => out.push('$'),
            Some('u') => {
                // \u{XXXX}
                if chars.peek() == Some(&'{') {
                    chars.next();
                    let mut hex = String::new();
                    for h in chars.by_ref() {
                        if h == '}' {
                            break;
                        }
                        hex.push(h);
                    }
                    if let Ok(n) = u32::from_str_radix(&hex, 16) {
                        if let Some(ch) = char::from_u32(n) {
                            out.push(ch);
                        }
                    }
                }
            }
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

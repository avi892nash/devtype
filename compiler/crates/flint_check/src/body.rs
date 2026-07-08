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
//! ## Effects (M5)
//!
//! `do`/`?`/`!`/`try`/`await`/`pure`/`match`-exhaustiveness and the effect
//! `for`-spine are checked for real here (`docs/monads-and-effects.md`): the
//! declaration's `async`/`throws` color threads through the call paths; each
//! `?` targets the innermost propagation boundary on the [`Boundary`] stack per
//! the C1–C9 table; `do` blocks are classified against the four compiler-known
//! monads (else the `(Monad, head)` instance) and their spine typed; and every
//! site's real resolution (do-kind, `?`-target, try-shape, await run-position)
//! is recorded in the HIR for M7 codegen. `match` exhaustiveness + usefulness
//! use Maranget's algorithm.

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
    /// The declaration's declared `async` color (`docs/monads-and-effects.md`
    /// §5). Governs `await` legality and async-call typing.
    is_async: bool,
    /// The declaration's declared `throws E` color, if any (§3.4). Governs
    /// direct-call coloring and the `?` rule C9.
    throws: Option<Ty>,
    /// The `?`-propagation boundary stack (§6): the declaration body, each
    /// `do` block, and each lambda are hard barriers, innermost last.
    boundaries: Vec<Boundary>,
    /// Depth of enclosing `try` operands: while > 0 a directly-discharged
    /// `throws` call is legal (its color is being fenced), not `E-THROWS-CTX`.
    in_try: u32,
    /// Stack of enclosing `try { } catch (e: T) { }` TRY blocks (innermost
    /// last). While checking a try block, a throwable effect (a sync `throws`
    /// call, an `await` of an async-`throws` callee, or a `?` unwrap-or-throw)
    /// is legal iff its error type equals the frame's catch type (after alias
    /// expansion, no widening) — else `E-CATCH-TYPE`. Popped before the catch
    /// block is checked (the catch block is NOT fenced).
    /// `docs/proposals/generalized-effects.md` §1.
    catch_frames: Vec<CatchFrame>,
    /// The `(is_async, throws)` effect of every resolved call site, so `await` /
    /// `try` can read the callee's color off the operand call node.
    call_effects: HashMap<ExprId, (bool, Option<Ty>)>,
    diags: Vec<Diagnostic>,
    tables: HirTables,
}

/// One active `try { } catch (e: T) { }` fence
/// (`docs/proposals/generalized-effects.md` §1). Lives on
/// `BodyChecker::catch_frames` for the duration of the TRY block only.
#[derive(Clone)]
struct CatchFrame {
    /// The declared catch type `T` (lowered).
    catch_ty: Ty,
    /// The span of the catch type annotation, for the `E-CATCH-TYPE`
    /// secondary label ("the catch binds `T` here").
    ty_span: Span,
    /// Whether ANY throwable effect was discharged against this frame (a sync
    /// `throws` call, an `await` of an async-`throws` callee, or a catch-form
    /// `?`). A try block that saw none is `E-TRY-PURE`.
    saw_throwable: bool,
}

/// One `?`-propagation boundary on the stack (`docs/monads-and-effects.md` §6).
/// `?` targets the innermost boundary and never falls through it.
#[derive(Clone)]
enum Boundary {
    /// The enclosing declaration body — classified by `self.ret` / `is_async`
    /// / `throws` (contexts C1/C2/C3/C9).
    Function,
    /// An enclosing `do` block over the given monad (contexts C4–C7).
    Do(MonadShape),
    /// An enclosing lambda whose checked return type is `ret` (context C8).
    Lambda(Ty),
}

/// The recognized monad of a `do` block, for `?` classification and spine
/// typing.
#[derive(Clone)]
enum MonadShape {
    /// `Option<_>`.
    Option,
    /// `Result<_, E>` (the fixed error type).
    Result(Ty),
    /// `Effect<_>`.
    Effect,
    /// `Promise<_>`.
    Promise,
    /// A user monad (dictionary path, carrying its head ctor) — `?` is
    /// `E-QMARK-CTX`.
    Dict(DefId),
    /// An unrecognized / ambiguous monad (already diagnosed) — the spine is
    /// typed permissively.
    Unknown,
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
        is_async: bool,
        throws: Option<Ty>,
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
            is_async,
            throws,
            boundaries: vec![Boundary::Function],
            in_try: 0,
            catch_frames: Vec::new(),
            call_effects: HashMap::new(),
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
            ExprKind::TryCatch {
                try_block,
                binder,
                catch_ty,
                catch_block,
            } => {
                let t = self.check_trycatch(
                    ast,
                    &try_block,
                    binder,
                    catch_ty,
                    &catch_block,
                    Some(expected),
                    span,
                );
                self.record_ty(e, t.clone());
                self.unify(expected, &t, span);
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
                self.check_pure(ast, e, inner, Some(expected), span);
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
            ExprKind::InterpStr(parts) | ExprKind::Template(parts) => {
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
                self.check_pure(ast, e, inner, None, span);
                self.fresh()
            }
            ExprKind::Lambda { params, body } => {
                self.check_lambda(ast, e, &params, body, None, span)
            }
            ExprKind::Try(inner) => {
                self.defer(e, DeferKind::Try);
                let ot = self.infer(ast, inner);
                self.qmark_target(e, &ot, span)
            }
            ExprKind::Unwrap(inner) => {
                self.defer(e, DeferKind::Unwrap);
                let ot = self.infer(ast, inner);
                self.unwrap_bang(&ot, span)
            }
            ExprKind::TryExpr(inner) => {
                self.defer(e, DeferKind::TryExpr);
                self.infer_tryexpr(ast, e, inner, span)
            }
            ExprKind::TryCatch {
                try_block,
                binder,
                catch_ty,
                catch_block,
            } => self.check_trycatch(ast, &try_block, binder, catch_ty, &catch_block, None, span),
            ExprKind::Await(inner) => {
                self.defer(e, DeferKind::Await);
                self.infer_await(ast, e, inner, span)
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
                    self.instantiate_fn_value(e, &sig)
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

    /// The type of a function referenced as a first-class *value* (stored,
    /// passed, returned). Per `docs/monads-and-effects.md` §5, an `async`
    /// function's value type folds the `async` calling-convention bit into the
    /// return type — its value is uniformly `(A) -> Promise<T>` — so a
    /// stored/passed async function stays `Promise`-typed when later applied
    /// through a value-position call. The `throws` color of an async function
    /// is carried by that `Promise` (discharged at `try await`), so it is
    /// cleared from the value's `Fn` type to keep an indirect call from being
    /// spuriously flagged `E-THROWS-CTX` at the call site.
    fn instantiate_fn_value(&mut self, site: ExprId, sig: &FnSig) -> Ty {
        let ty = self.instantiate_fn_ty(site, sig);
        if sig.is_async {
            if let Ty::Fn { params, ret, .. } = ty {
                return Ty::Fn {
                    params,
                    ret: Box::new(self.make_promise(*ret)),
                    throws: None,
                };
            }
        }
        ty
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
    /// The six derivable classes (`Eq`/`Ord`/`Show`/`Hash`/`Encode`/`Decode`)
    /// resolve **recursively**: a composite has the class iff every component
    /// does. This covers scalars (the std primitive instances → yes),
    /// tuples/records (field-wise) and — crucially — every `(trait, head)`
    /// instance row *conditionally on its type arguments*: a row records, per
    /// argument position, the trait(s) that argument must itself satisfy
    /// (`InstanceRow::auto_bounds`). A derived `Encode<Pair<A, B>>` records
    /// `Encode` on both positions, so `Pair<(Int) -> Int, Int>` fails because
    /// the function-typed argument has no `Encode`; a hand-written
    /// `impl<A: Eq> Eq<Option<A>>` records `Eq` on position 0, so
    /// `Option<NoEq>` fails — both through this ROW path, not a structural
    /// fallback. Positions with no recorded bound add no constraint, which is
    /// exactly how nominal/unconditional instances (`Monad`, user traits,
    /// concrete-argument impls, `_` holes) resolve.
    fn has_instance(&self, trait_def: DefId, ty: &Ty) -> InstanceCheck {
        let z = self.u.subst().apply(ty);
        let derivable = self.is_derivable_class(trait_def);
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
                if derivable {
                    self.all_have(trait_def, es)
                } else {
                    InstanceCheck::No
                }
            }
            Ty::Record { fields, .. } => {
                if derivable {
                    let ftys: Vec<Ty> = fields.iter().map(|(_, t)| t.clone()).collect();
                    self.all_have(trait_def, &ftys)
                } else {
                    InstanceCheck::No
                }
            }
            Ty::Fn { .. } | Ty::CtorParam { .. } => InstanceCheck::No,
            Ty::Ctor { head, args } => {
                if let Some(row) = self.cx.instances.get(&(trait_def, *head)) {
                    // A concrete/std/derived instance for this head applies only
                    // when each type argument satisfies the bound(s) the row
                    // records for that position — the conditional-resolution
                    // path (`auto_bounds`). This is sound for structural and
                    // codec derives alike, and reduces to unconditional for a
                    // row with no recorded bounds (nominal instances).
                    return self.check_row_bounds(&row.auto_bounds, args);
                }
                // Scalars are the structural base case for every derivable
                // class, including the std `Encode`/`Decode` primitives.
                if derivable && self.cx.is_scalar(*head) {
                    return InstanceCheck::Yes;
                }
                InstanceCheck::No
            }
        }
    }

    /// Discharge a matched instance row's per-argument bounds: type argument `i`
    /// must satisfy every trait in `bounds[i]` (recursively). Any missing → No,
    /// any still-unknown → Unknown, else present. Positions beyond `bounds`
    /// carry no constraint.
    fn check_row_bounds(&self, bounds: &[Vec<DefId>], args: &[Ty]) -> InstanceCheck {
        let mut result = InstanceCheck::Yes;
        for (i, arg) in args.iter().enumerate() {
            let Some(bs) = bounds.get(i) else { continue };
            for &b in bs {
                match self.has_instance(b, arg) {
                    InstanceCheck::No => return InstanceCheck::No,
                    InstanceCheck::Unknown => result = InstanceCheck::Unknown,
                    InstanceCheck::Yes | InstanceCheck::Bound => {}
                }
            }
        }
        result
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

    /// The six curated derivable traits. All resolve structurally (scalars,
    /// tuples/records, and conditional instance rows); other traits are nominal.
    /// `Encode`/`Decode` join the four structural classes here because the std
    /// scalar codec instances make primitives encodable/decodable — so
    /// `has_instance` and the derive-time field check give scalars the same
    /// (satisfying) answer.
    fn is_derivable_class(&self, trait_def: DefId) -> bool {
        ["Eq", "Ord", "Show", "Hash", "Encode", "Decode"]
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
        let (res, fn_ty, obl, is_async) = match self.cx.sigs.get(&d).cloned() {
            Some(Signature::Fn(sig)) => {
                let (t, o) = self.instantiate_fn(site, &sig);
                (Resolution::Direct(d), t, o, sig.is_async)
            }
            Some(Signature::Ctor(sig)) => {
                let (t, o) = self.instantiate_fn(site, &sig);
                (Resolution::Ctor(d), t, o, false)
            }
            Some(Signature::Let(t)) => (Resolution::Direct(d), t, Vec::new(), false),
            _ => {
                self.infer_lenient(ast, args);
                self.tables.resolutions.insert(site, Resolution::Unknown);
                return self.fresh();
            }
        };
        self.tables.resolutions.insert(callee, res.clone());
        self.tables.resolutions.insert(site, res);
        let throws = match &fn_ty {
            Ty::Fn { throws, .. } => throws.as_deref().cloned(),
            _ => None,
        };
        let ret = self.apply_fn_impl(&fn_ty, args, ast, span, false);
        self.finish_call(site, is_async, throws, span);
        self.discharge_obligations(site, &obl, span);
        // §5: a call of an async function types as its `Promise`-wrapped value;
        // run positions (`await`, do-bind over Promise) unwrap it.
        if is_async {
            self.make_promise(ret)
        } else {
            ret
        }
    }

    /// Record a resolved call's `(async, throws)` effect and apply the `throws`
    /// coloring rule (`docs/monads-and-effects.md` §3.4). A synchronous `throws`
    /// call outside a matching color and outside a `try` fence is `E-THROWS-CTX`.
    fn finish_call(&mut self, site: ExprId, is_async: bool, throws: Option<Ty>, span: Span) {
        let throws_z = throws.map(|t| self.zonk(&t));
        self.call_effects.insert(site, (is_async, throws_z.clone()));
        // Async `throws` colors are carried by the Promise and discharged at
        // `await` / `try await`; only synchronous `throws` colors the call here.
        if !is_async {
            self.check_call_color(&throws_z, span);
        }
    }

    /// The synchronous `throws` coloring check (`docs/monads-and-effects.md`
    /// §3.4): a direct call of a `throws E'` callee is legal iff the caller is
    /// `throws E` with `E == E'` (after alias expansion), or the call is fenced
    /// by an enclosing `try`.
    fn check_call_color(&mut self, throws: &Option<Ty>, span: Span) {
        let Some(callee_e) = throws else {
            return;
        };
        // A bare-variable throws type is a still-unresolved generic effect;
        // stay permissive rather than guess.
        if matches!(self.zexp(callee_e), Ty::Var(_) | Ty::Error) {
            return;
        }
        if self.in_try > 0 {
            return;
        }
        // Inside a `try { } catch (e: T) { }` block, the catch is the handler:
        // the throwing call is legal iff its error type equals `T` (after alias
        // expansion, no widening), and either way it is discharged HERE — it
        // never colors the enclosing function.
        if self.catch_frame_discharge(callee_e, span, "this call throws") {
            return;
        }
        match self.throws.clone() {
            Some(caller_e) if self.err_eq(&caller_e, callee_e) => {}
            Some(caller_e) => self.emit(
                ErrCode::ThrowsCtx,
                span,
                format!(
                    "this call throws `{}`, but the enclosing function is colored `throws {}`; the error types must match (convert with `.mapErr` inside a `try`)",
                    self.print(callee_e),
                    self.print(&caller_e)
                ),
            ),
            None => self.emit(
                ErrCode::ThrowsCtx,
                span,
                format!(
                    "this call throws `{}`, but the enclosing function is not `throws`-colored; discharge it by wrapping the call in `try`",
                    self.print(callee_e)
                ),
            ),
        }
    }

    /// Discharge a throwable effect against the innermost `try`/`catch` frame,
    /// if one is active. The frame records that the try block saw a throwable
    /// (so it is not `E-TRY-PURE`), and a mismatch between the effect's error
    /// type and the frame's catch type is the rich `E-CATCH-TYPE` (secondary
    /// label on the catch type annotation, plus note/help). `raises` names the
    /// effect for the headline ("this call throws" / "awaiting this call
    /// re-raises" / "this `?` would throw"). Returns whether a frame handled
    /// the effect — the caller then skips the function-color rules, because
    /// inside the try block the catch is the handler, never the signature.
    fn catch_frame_discharge(&mut self, callee_e: &Ty, span: Span, raises: &str) -> bool {
        let Some(frame) = self.catch_frames.last_mut() else {
            return false;
        };
        frame.saw_throwable = true;
        let (catch_ty, ty_span) = (frame.catch_ty.clone(), frame.ty_span);
        if !self.err_eq(&catch_ty, callee_e) {
            let thrown = self.print(callee_e);
            let caught = self.print(&catch_ty);
            self.diags.push(
                Diagnostic::new(
                    ErrCode::CatchType,
                    span,
                    format!(
                        "{raises} `{thrown}`, but the enclosing `catch` binds `{caught}`; the error types must match exactly (no widening)"
                    ),
                )
                .label(ty_span, format!("the catch binds `{caught}` here"))
                .note("a try/catch catches exactly one error type; `throws E` is not widened")
                .help(format!(
                    "change the catch to `catch (e: {thrown})`, or convert with `.mapErr` inside the try"
                )),
            );
        }
        true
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
        self.apply_fn_impl(f, args, ast, span, true)
    }

    /// Apply a function *value* to arguments. `color` governs whether the
    /// callee's `throws` effect is enforced here (`docs/monads-and-effects.md`
    /// §3.4): a call through a first-class function value (stored / passed /
    /// returned — `let g = thrower; g()`) must enforce the color identically to
    /// a direct call, so an indirect call cannot launder a `throws` color. The
    /// resolved-signature paths ([`Self::apply_direct`]) pass `color = false`
    /// because they apply the color via [`Self::finish_call`] (which also knows
    /// the `async` bit — an async `throws` color is carried by the `Promise`,
    /// not discharged at the call site). An async function used first-class is
    /// already `Promise`-typed at the reference (§5, [`Self::instantiate_fn_value`]),
    /// so its value type carries `throws = None` and this check stays quiet.
    fn apply_fn_impl(&mut self, f: &Ty, args: &[ExprId], ast: &Ast, span: Span, color: bool) -> Ty {
        let fz = self.zonk(f);
        match fz {
            Ty::Fn {
                params,
                ret,
                throws,
            } => {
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
                if color {
                    let throws_z = throws.map(|t| self.zonk(&t));
                    self.check_call_color(&throws_z, span);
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
                let throws = match &fn_ty {
                    Ty::Fn { throws, .. } => throws.as_deref().cloned(),
                    _ => None,
                };
                let ret = self.apply_fn_receiver(&fn_ty, base, &base_ty, args, ast, span);
                self.finish_call(site, c.sig.is_async, throws, span);
                self.discharge_obligations(site, &obl, span);
                // A trait method resolves by the presence of a `(trait, head)`
                // row, but that row is CONDITIONAL on the receiver's type
                // arguments (`auto_bounds`). The trait item's own signature does
                // not carry those bounds (they live on the instance, not the
                // method), so verify them here: a derived `Encode<Pair>` provides
                // `.encode()` on every `Pair<_, _>`, but `Pair<(Int) -> Int, Int>`
                // has no instance because its function-typed argument is not
                // `Encode`.
                if let MethodKind::Trait { trait_def, .. } = c.kind {
                    let recv = self.zonk(&base_ty);
                    if let InstanceCheck::No = self.has_instance(trait_def, &recv) {
                        self.emit(
                            ErrCode::NoInstance,
                            span,
                            format!(
                                "the type `{}` does not implement `{}`",
                                self.print(&recv),
                                self.cx.head_name(trait_def)
                            ),
                        );
                    }
                }
                if c.sig.is_async {
                    self.make_promise(ret)
                } else {
                    ret
                }
            }
            0 => {
                // No candidate. A *record* receiver missing the named field, or
                // a *scalar* receiver (`Int`, `String`, …), is a hard error; on
                // enums / foreign / opaque nominal types (`Json`, `Module<P>`, …)
                // UFCS methods are a foreign/prelude convention with no Flint
                // signature, so stay permissive.
                self.infer_lenient(ast, args);
                let scalar_recv = matches!(&bz, Ty::Ctor { head, .. } if self.cx.is_scalar(*head));
                if (self.record_fields(&bz).is_some() || scalar_recv)
                    && !self.has_any_field(&bz, name)
                {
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
            if self.is_derivable_class(trait_def) && self.cx.is_scalar(h) {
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
        // Exhaustiveness + usefulness (Maranget), over the zonked scrutinee type.
        let sty = self.zexp(&st);
        self.check_match_coverage(ast, arms, &sty, ast.expr(scrutinee).span);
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
        let span = ast.expr(e).span;
        // Recognize the block's monad bidirectionally from the expected type:
        // follow alias→ctor chains to the monad head (`Except` -> `Result`), but
        // keep a user monad's nominal head.
        let (shape, mty) = match self.do_head(expected) {
            Some((head, args)) if !args.is_empty() => {
                let mty = Ty::ctor(head, args.clone());
                match self.recognize_monad(head, &args) {
                    Some((dokind, shape)) => {
                        self.tables.do_kinds.insert(e, dokind);
                        (shape, mty)
                    }
                    None => {
                        self.emit(
                            ErrCode::NoMonad,
                            span,
                            format!(
                                "no `Monad` instance for `{}` — `do` requires one",
                                self.print(&mty)
                            ),
                        );
                        (MonadShape::Unknown, mty)
                    }
                }
            }
            _ => {
                let z = self.zonk(expected);
                if matches!(z, Ty::Var(_) | Ty::Error) {
                    self.emit(
                        ErrCode::DoAmbig,
                        span,
                        "cannot determine the monad of this `do` block; annotate its type"
                            .to_string(),
                    );
                } else {
                    self.emit(
                        ErrCode::NoMonad,
                        span,
                        format!(
                            "no `Monad` instance for `{}` — `do` requires one",
                            self.print(&z)
                        ),
                    );
                }
                // Permissive fallback: no wrapping constraints.
                (MonadShape::Unknown, z)
            }
        };
        let exp = mty;
        self.boundaries.push(Boundary::Do(shape.clone()));
        self.push_scope();
        for s in stmts {
            match s {
                DoStmt::Bind { pat, value, .. } => {
                    // `let p <- e`: e checks against `M<A>` (A fresh); p types as A.
                    let a = self.fresh();
                    match &shape {
                        MonadShape::Unknown => {
                            self.infer(ast, *value);
                        }
                        _ => {
                            let mv = self.wrap_monad(&shape, a.clone());
                            self.check(ast, *value, &mv);
                        }
                    }
                    self.bind_pattern(ast, *pat, &a);
                }
                DoStmt::Let { pat, value, .. } => {
                    let vt = self.infer(ast, *value);
                    self.bind_pattern(ast, *pat, &vt);
                }
                DoStmt::For {
                    pat, iter, body, ..
                } => {
                    self.check_do_for(ast, &shape, *pat, *iter, body, span);
                }
                DoStmt::Expr(ex) => {
                    match &shape {
                        MonadShape::Unknown => {
                            self.infer(ast, *ex);
                        }
                        _ => {
                            // A spine expression statement sequences an `M<Unit>`.
                            let unit = self.cx.prim("Unit");
                            let munit = self.wrap_monad(&shape, unit);
                            self.check(ast, *ex, &munit);
                        }
                    }
                }
            }
        }
        // The trailing expression is the block's result: it checks against the
        // whole `M<T>` (with `pure(x)` elaborating via the monad's `pure`).
        match &shape {
            MonadShape::Unknown => {
                self.infer(ast, trailing);
            }
            _ => self.check(ast, trailing, &exp),
        }
        self.pop_scope();
        self.boundaries.pop();
    }

    /// A `for` spine statement in a `do` block — legal only over `Effect`
    /// (`docs/monads-and-effects.md` §3.2, grammar `DoStmt`). Its body is
    /// `Effect<Unit>`.
    fn check_do_for(
        &mut self,
        ast: &Ast,
        shape: &MonadShape,
        pat: PatId,
        iter: ExprId,
        body: &Block,
        span: Span,
    ) {
        self.defer(iter, DeferKind::ForSpine);
        // Legal only over `Effect`; an already-diagnosed ambiguous do stays
        // permissive.
        if !matches!(shape, MonadShape::Effect | MonadShape::Unknown) {
            self.emit(
                ErrCode::TypeMismatch,
                span,
                "a `for` spine statement is only allowed in a `do` block over `Effect`".to_string(),
            );
        }
        let it = self.infer(ast, iter);
        let elem = self.fresh();
        let arr = self.array_of(elem.clone());
        match self.zonk(&it) {
            Ty::Ctor { head, .. } if self.cx.prim_head("Array") == Some(head) => {
                self.unify(&it, &arr, ast.expr(iter).span);
            }
            Ty::Ctor { .. } | Ty::Tuple(_) | Ty::Record { .. } => self.emit(
                ErrCode::TypeMismatch,
                ast.expr(iter).span,
                format!("`for` requires an `Array`, found `{}`", self.print(&it)),
            ),
            _ => {}
        }
        self.push_scope();
        self.bind_pattern(ast, pat, &elem);
        let effect_unit = self.make_effect(self.cx.prim("Unit"));
        let _ = self.check_block(ast, body, Some(&effect_unit));
        self.pop_scope();
    }

    // ================================================================
    // Effects: coloring, `?`, `!`, `try`, `await`, `pure`, monads
    // ================================================================

    /// Zonk then fully expand type aliases (`Except<T>` -> `Result<T, JsError>`).
    fn zexp(&self, t: &Ty) -> Ty {
        self.cx.expand_aliases(&self.zonk(t))
    }

    /// The monad head of an expected `do`/`pure` type: zonk, then follow only
    /// alias→constructor chains (`Except<T>` -> `Result<T, JsError>`), stopping
    /// at a record-bodied alias so a user monad (`Writer<T> = { … }`) keeps its
    /// nominal head (`docs/monads-and-effects.md` §1). Returns `(head, args)`.
    fn do_head(&self, t: &Ty) -> Option<(DefId, Vec<Ty>)> {
        let mut cur = self.zonk(t);
        for _ in 0..64 {
            let Ty::Ctor { head, args } = &cur else {
                return None;
            };
            match self.cx.aliases.get(head) {
                Some((params, body @ Ty::Ctor { .. })) => {
                    let map: HashMap<TyVarId, Ty> =
                        params.iter().copied().zip(args.iter().cloned()).collect();
                    cur = subst_map(body, &map);
                }
                // Not an alias, or an alias to a non-constructor (record) body:
                // this nominal head is the monad head.
                _ => return Some((*head, args.clone())),
            }
        }
        None
    }

    fn make_result(&self, t: Ty, e: Ty) -> Ty {
        match self.cx.prim_head("Result") {
            Some(d) => Ty::ctor(d, vec![t, e]),
            None => Ty::Error,
        }
    }
    fn make_option(&self, t: Ty) -> Ty {
        match self.cx.prim_head("Option") {
            Some(d) => Ty::ctor(d, vec![t]),
            None => Ty::Error,
        }
    }
    fn make_effect(&self, t: Ty) -> Ty {
        match self.cx.prim_head("Effect") {
            Some(d) => Ty::ctor(d, vec![t]),
            None => Ty::Error,
        }
    }
    fn make_promise(&self, t: Ty) -> Ty {
        match self.cx.prim_head("Promise") {
            Some(d) => Ty::ctor(d, vec![t]),
            None => t,
        }
    }

    /// Whether `t` is a concrete type that is definitely not awaitable (so
    /// `await t` is a type error). `Promise<_>` is awaitable; an unresolved
    /// variable, `Error`, or an opaque/foreign nominal (e.g. `Json`, a bare
    /// enum whose runtime may be a thunk) stays permissive and returns `false`.
    /// Only clearly-concrete scalars, tuples, and records are rejected.
    fn is_concrete_nonawaitable(&self, t: &Ty) -> bool {
        match self.zexp(t) {
            Ty::Ctor { head, .. } if self.cx.prim_head("Promise") == Some(head) => false,
            Ty::Ctor { head, .. } => self.cx.is_scalar(head),
            Ty::Tuple(_) | Ty::Record { .. } => true,
            _ => false,
        }
    }

    /// Strip one `Promise<_>` layer, if present; else leave the type unchanged
    /// (a call to an async function already returns its payload in run position,
    /// and an unknown operand stays permissive).
    fn unwrap_promise(&self, t: &Ty) -> Ty {
        match self.zexp(t) {
            Ty::Ctor { head, args }
                if self.cx.prim_head("Promise") == Some(head) && args.len() == 1 =>
            {
                args[0].clone()
            }
            _ => t.clone(),
        }
    }

    /// The `(T, E)` of a `Result<T, E>` operand (after alias expansion), if the
    /// head is nominally `Result`.
    fn as_result(&self, t: &Ty) -> Option<(Ty, Ty)> {
        match self.zexp(t) {
            Ty::Ctor { head, args }
                if self.cx.prim_head("Result") == Some(head) && args.len() == 2 =>
            {
                Some((args[0].clone(), args[1].clone()))
            }
            _ => None,
        }
    }
    /// The `T` of an `Option<T>` operand.
    fn as_option(&self, t: &Ty) -> Option<Ty> {
        match self.zexp(t) {
            Ty::Ctor { head, args }
                if self.cx.prim_head("Option") == Some(head) && args.len() == 1 =>
            {
                Some(args[0].clone())
            }
            _ => None,
        }
    }

    /// Exact error-type equality for `?`/coloring (`docs/monads-and-effects.md`
    /// §6: no implicit `From`). Permissive when either side is still an
    /// unresolved variable (avoids false positives on generic effect types).
    fn err_eq(&self, a: &Ty, b: &Ty) -> bool {
        let a = self.zexp(a);
        let b = self.zexp(b);
        matches!(a, Ty::Var(_) | Ty::Error) || matches!(b, Ty::Var(_) | Ty::Error) || a == b
    }

    fn throws_matches(&self, e: &Ty) -> bool {
        match &self.throws {
            Some(ce) => self.err_eq(ce, e),
            None => false,
        }
    }

    /// The `(is_async, throws)` effect of a call operand (peeling `Paren`),
    /// read from the effect recorded when the call resolved. `None` means the
    /// operand is not a resolved call (unknown/permissive) — callers stay
    /// permissive rather than diagnose.
    fn effect_of_expr(&self, ast: &Ast, e: ExprId) -> Option<(bool, Option<Ty>)> {
        match &ast.expr(e).kind {
            ExprKind::Paren(i) => self.effect_of_expr(ast, *i),
            _ => self.call_effects.get(&e).cloned(),
        }
    }

    /// Recognize the monad of a `do` block from its expected head + args:
    /// nominal identity against std `Option`/`Result`/`Effect`/`Promise`, else
    /// a `(Monad, head)` instance lookup, else `None` (`E-NO-MONAD`).
    fn recognize_monad(&self, head: DefId, args: &[Ty]) -> Option<(DoKind, MonadShape)> {
        if self.cx.prim_head("Option") == Some(head) {
            return Some((DoKind::OptionResult, MonadShape::Option));
        }
        if self.cx.prim_head("Result") == Some(head) {
            let e = args.get(1).cloned().unwrap_or(Ty::Error);
            return Some((DoKind::OptionResult, MonadShape::Result(e)));
        }
        if self.cx.prim_head("Effect") == Some(head) {
            return Some((DoKind::Effect, MonadShape::Effect));
        }
        if self.cx.prim_head("Promise") == Some(head) {
            return Some((DoKind::Promise, MonadShape::Promise));
        }
        let monad = self
            .cx
            .curated
            .get(&self.cx.interner.intern("Monad"))
            .copied()?;
        if self.cx.instances.contains_key(&(monad, head)) {
            return Some((
                DoKind::Dict {
                    trait_def: monad,
                    head,
                },
                MonadShape::Dict(head),
            ));
        }
        None
    }

    /// Build `M<inner>` for the do block's monad.
    fn wrap_monad(&self, shape: &MonadShape, inner: Ty) -> Ty {
        match shape {
            MonadShape::Option => self.make_option(inner),
            MonadShape::Result(e) => self.make_result(inner, e.clone()),
            MonadShape::Effect => self.make_effect(inner),
            MonadShape::Promise => self.make_promise(inner),
            MonadShape::Dict(head) => Ty::ctor(*head, vec![inner]),
            MonadShape::Unknown => Ty::Error,
        }
    }

    /// `pure(e)`: inside a `do` block it is checked against the block's `M<T>`
    /// (so `expected` is concrete); elsewhere the expected type's instance
    /// decides (`E-PURE-AMBIG` if undeterminable).
    fn check_pure(
        &mut self,
        ast: &Ast,
        e: ExprId,
        inner: ExprId,
        expected: Option<&Ty>,
        span: Span,
    ) {
        self.defer(e, DeferKind::Pure);
        let payload = expected
            .and_then(|t| self.do_head(t))
            .and_then(|(head, args)| {
                if !args.is_empty() && self.recognize_monad(head, &args).is_some() {
                    Some(args[0].clone())
                } else {
                    None
                }
            });
        match payload {
            Some(p) => self.check(ast, inner, &p),
            None => {
                self.emit(
                    ErrCode::PureAmbig,
                    span,
                    "cannot determine the monad of `pure`; give it an expected type (e.g. a `let` ascription)".to_string(),
                );
                self.infer(ast, inner);
            }
        }
    }

    fn record_qmark(&mut self, site: ExprId, target: QMarkTarget) {
        self.tables.qmark_targets.insert(site, target);
    }

    /// Classify a `?` against the innermost propagation boundary (the C1–C9
    /// table, `docs/monads-and-effects.md` §6). Boundaries never fall through.
    fn qmark_target(&mut self, site: ExprId, ot: &Ty, span: Span) -> Ty {
        let op = self.zexp(ot);
        let boundary = self
            .boundaries
            .last()
            .cloned()
            .unwrap_or(Boundary::Function);
        // Fully-unknown operand: stay permissive (record a best-effort target).
        if matches!(op, Ty::Var(_) | Ty::Error) {
            let tgt = match &boundary {
                Boundary::Function if self.throws.is_some() => QMarkTarget::Throw,
                Boundary::Function if self.is_async => QMarkTarget::AsyncReturn,
                Boundary::Function => QMarkTarget::FnReturn,
                Boundary::Do(_) => QMarkTarget::DoBlock,
                Boundary::Lambda(_) => QMarkTarget::Lambda,
            };
            self.record_qmark(site, tgt);
            return self.fresh();
        }
        match boundary {
            Boundary::Function => self.qmark_function(site, &op, span),
            Boundary::Do(shape) => self.qmark_do(site, &shape, &op, span),
            Boundary::Lambda(ret) => self.qmark_lambda(site, &ret, &op, span),
        }
    }

    fn qmark_function(&mut self, site: ExprId, op: &Ty, span: Span) -> Ty {
        let ret = self.zexp(&self.ret.clone());
        let ret_res = self.as_result(&ret);
        let ret_opt = self.as_option(&ret);
        let throws = self.throws.clone().map(|t| self.zexp(&t));
        let has_ctx = ret_res.is_some() || ret_opt.is_some() || throws.is_some();
        // C9 (catch-frame form, ruling 2026-07-08): inside a `try` block, `?`
        // on `Result<T, E>` where E equals the catch type unwraps-or-throws —
        // legal even in an otherwise uncolored function, because the thrown
        // `FlintRaise` physically lands in the enclosing catch. The frame
        // DOMINATES the function color here for the same reason: the throw
        // happens inside the native try, so only the catch can receive it. A
        // mismatched E is the precise `E-CATCH-TYPE` (via the shared discharge,
        // which also counts the `?` toward the frame's throwable tally).
        if !self.catch_frames.is_empty() {
            if let Some((t, oe)) = self.as_result(op) {
                self.catch_frame_discharge(&oe, span, "this `?` would throw");
                self.record_qmark(site, QMarkTarget::Throw);
                return t;
            }
        }
        // C9 (function-color form): inside `throws E`, `?` on `Result<T, E>`
        // unwraps or throws.
        if let Some(te) = &throws {
            if let Some((t, oe)) = self.as_result(op) {
                if self.err_eq(&oe, te) {
                    self.record_qmark(site, QMarkTarget::Throw);
                    return t;
                }
            }
        }
        // C1 / C3: fn returns `Result<U, E>`, operand `Result<T, E>` (exact E).
        if let Some((_, re)) = &ret_res {
            if let Some((t, oe)) = self.as_result(op) {
                if self.err_eq(&oe, re) {
                    let tgt = if self.is_async {
                        QMarkTarget::AsyncReturn
                    } else {
                        QMarkTarget::FnReturn
                    };
                    self.record_qmark(site, tgt);
                    return t;
                }
            }
        }
        // C2: fn returns `Option<U>`, operand `Option<T>`.
        if ret_opt.is_some() {
            if let Some(t) = self.as_option(op) {
                let tgt = if self.is_async {
                    QMarkTarget::AsyncReturn
                } else {
                    QMarkTarget::FnReturn
                };
                self.record_qmark(site, tgt);
                return t;
            }
        }
        self.qmark_fail(has_ctx, op, span)
    }

    fn qmark_do(&mut self, site: ExprId, shape: &MonadShape, op: &Ty, span: Span) -> Ty {
        match shape {
            MonadShape::Option => {
                if let Some(t) = self.as_option(op) {
                    self.record_qmark(site, QMarkTarget::DoBlock);
                    return t;
                }
                self.qmark_fail(true, op, span)
            }
            MonadShape::Result(re) => {
                if let Some((t, oe)) = self.as_result(op) {
                    if self.err_eq(&oe, re) {
                        self.record_qmark(site, QMarkTarget::DoBlock);
                        return t;
                    }
                }
                self.qmark_fail(true, op, span)
            }
            // C6 / C7: `do` over Promise/Effect whose result nests Result/Option.
            MonadShape::Effect | MonadShape::Promise => {
                if let Some((t, _)) = self.as_result(op) {
                    self.record_qmark(site, QMarkTarget::DoBlock);
                    return t;
                }
                if let Some(t) = self.as_option(op) {
                    self.record_qmark(site, QMarkTarget::DoBlock);
                    return t;
                }
                self.qmark_fail(true, op, span)
            }
            // A user-monad do block admits no `?` (no generic MonadError).
            MonadShape::Dict(_) => {
                self.emit(
                    ErrCode::QMarkCtx,
                    span,
                    "`?` is not allowed in a `do` block over a user monad; use `match`/`bind`"
                        .to_string(),
                );
                self.fresh()
            }
            // An already-diagnosed ambiguous do block: stay permissive.
            MonadShape::Unknown => {
                self.record_qmark(site, QMarkTarget::DoBlock);
                self.fresh()
            }
        }
    }

    fn qmark_lambda(&mut self, site: ExprId, ret: &Ty, op: &Ty, span: Span) -> Ty {
        let ret = self.zexp(ret);
        let ret_res = self.as_result(&ret);
        let ret_opt = self.as_option(&ret);
        let has_ctx = ret_res.is_some() || ret_opt.is_some();
        if let Some((_, re)) = &ret_res {
            if let Some((t, oe)) = self.as_result(op) {
                if self.err_eq(&oe, re) {
                    self.record_qmark(site, QMarkTarget::Lambda);
                    return t;
                }
            }
        }
        if ret_opt.is_some() {
            if let Some(t) = self.as_option(op) {
                self.record_qmark(site, QMarkTarget::Lambda);
                return t;
            }
        }
        self.qmark_fail(has_ctx, op, span)
    }

    /// Emit the right `?` diagnostic: `E-QMARK-TYPE` when the boundary admits
    /// `?` but the operand doesn't fit; `E-QMARK-CTX` when no context applies.
    fn qmark_fail(&mut self, has_ctx: bool, op: &Ty, span: Span) -> Ty {
        if has_ctx {
            self.emit(
                ErrCode::QMarkType,
                span,
                format!(
                    "the `?` operand `{}` does not match the enclosing context's error/option type",
                    self.print(op)
                ),
            );
        } else {
            self.emit(
                ErrCode::QMarkCtx,
                span,
                "`?` is not allowed here: the enclosing function returns neither `Result` nor `Option` and is not `throws`-colored".to_string(),
            );
        }
        self.fresh()
    }

    /// `!` — unwrap-or-panic on `Option<T>` / `Result<T, E>` -> `T`.
    fn unwrap_bang(&mut self, ot: &Ty, span: Span) -> Ty {
        if let Some(t) = self.as_option(ot) {
            return t;
        }
        if let Some((t, _)) = self.as_result(ot) {
            return t;
        }
        // Permissive for a still-unknown operand.
        if matches!(self.zexp(ot), Ty::Var(_) | Ty::Error) {
            return self.fresh();
        }
        self.emit(
            ErrCode::TypeMismatch,
            span,
            format!(
                "`!` requires an `Option` or `Result`, found `{}`",
                self.print(ot)
            ),
        );
        self.fresh()
    }

    /// `try e` / `try await e`: discharge a `throws E` color into
    /// `Result<T, E>`. `E-TRY-PURE` if the operand is not a throwing call.
    fn infer_tryexpr(&mut self, ast: &Ast, node: ExprId, operand: ExprId, span: Span) -> Ty {
        self.in_try += 1;
        let (payload, eff, shape) = match ast.expr(operand).kind.clone() {
            ExprKind::Await(inner) => {
                // `try await e`: the await's rejection is caught into `Err`.
                let it = self.infer(ast, inner);
                let eff = self.effect_of_expr(ast, inner);
                (self.unwrap_promise(&it), eff, TryShape::Await)
            }
            _ => {
                let ot = self.infer(ast, operand);
                let eff = self.effect_of_expr(ast, operand);
                (ot, eff, TryShape::Sync)
            }
        };
        self.in_try -= 1;
        self.tables.try_shapes.insert(node, shape);
        match eff {
            // A resolved throwing call: discharge its color into `Result<T, E>`.
            Some((_, Some(er))) => {
                let e = self.zexp(&er);
                self.make_result(payload, e)
            }
            // A resolved, genuinely non-throwing call: `E-TRY-PURE`.
            Some((_, None)) => {
                self.emit(
                    ErrCode::TryPure,
                    span,
                    "`try` operand is not a throwing call; there is no `throws` color to discharge"
                        .to_string(),
                );
                payload
            }
            // An unresolved / permissive operand: the callee has no recorded
            // effect because it resolved to nothing with a Flint `throws`
            // signature. This is the case for a *foreign* callee (its effects
            // live in the companion `.js`, not yet modelled here) or a
            // *derive-generated* callee (synthesized without a body). We stay
            // permissive BY DESIGN rather than emit `E-TRY-PURE`: assuming such
            // a callee is non-throwing would wrongly reject legitimate
            // `try foreignThatThrows()`. Revisited at M8, when companion
            // verification makes foreign effect signatures total and this arm
            // can distinguish a genuinely-pure foreign callee from a throwing
            // one; until then `try` on an unresolved callee discharges into a
            // fresh error type.
            None => {
                let e = self.fresh();
                self.make_result(payload, e)
            }
        }
    }

    /// `try { .. } catch (e: T) { .. }` (grammar `TryCatchExpr`). Shaped like
    /// `if`/`else`: both blocks produce the same type. The try block is a
    /// handler fence — a throwable call inside it is legal even in an uncolored
    /// function, provided its error type equals `T` after alias expansion (no
    /// widening), else `E-CATCH-TYPE`; a try block with no throwable call is
    /// `E-TRY-PURE`. The catch binds `binder: T` and is NOT fenced.
    /// `docs/proposals/generalized-effects.md` §1, §5.
    #[allow(clippy::too_many_arguments)]
    fn check_trycatch(
        &mut self,
        ast: &Ast,
        try_block: &Block,
        binder: Symbol,
        catch_ty_id: TypeId,
        catch_block: &Block,
        expected: Option<&Ty>,
        span: Span,
    ) -> Ty {
        let catch_ty = self.lower_local_type(ast, catch_ty_id);
        let result = expected.cloned().unwrap_or_else(|| self.fresh());
        // The try block: install a catch frame so throwable effects discharge
        // against `catch_ty` rather than coloring the enclosing function.
        self.catch_frames.push(CatchFrame {
            catch_ty: catch_ty.clone(),
            ty_span: ast.type_(catch_ty_id).span,
            saw_throwable: false,
        });
        let try_ty = self.check_block(ast, try_block, Some(&result));
        let frame = self.catch_frames.pop().expect("frame pushed above");
        self.unify(&result, &try_ty, try_block.span);
        if !frame.saw_throwable {
            self.emit(
                ErrCode::TryPure,
                span,
                "this `try` block contains no throwable effect (a `throws` call, an `await` of a throwing async function, or a `?`); there is nothing for the `catch` to handle".to_string(),
            );
        }
        // The catch block: bind the typed error, check against the same result
        // type. Not fenced — a throwable call here colors the enclosing function.
        self.push_scope();
        self.bind(binder, catch_ty);
        let catch_block_ty = self.check_block(ast, catch_block, Some(&result));
        self.pop_scope();
        self.unify(&result, &catch_block_ty, catch_block.span);
        result
    }

    /// `await e`: legal only inside `async`. Unwraps `Promise<U>`; an
    /// async-`throws` callee reifies into `Result<U, E>` unless the caller
    /// shares the color (then it propagates) or an enclosing `try`/`catch`
    /// frame handles it (then the plain payload flows and the catch receives
    /// the rejection).
    fn infer_await(&mut self, ast: &Ast, node: ExprId, inner: ExprId, span: Span) -> Ty {
        if !self.is_async && self.in_try == 0 {
            self.emit(
                ErrCode::TypeMismatch,
                span,
                "`await` is only allowed inside an `async` function (or a `try await` discharge)"
                    .to_string(),
            );
        }
        let inner_ty = self.infer(ast, inner);
        let (callee_async, callee_throws) =
            self.effect_of_expr(ast, inner).unwrap_or((false, None));
        // `await` on a value that is neither a `Promise<_>` nor an async call is
        // a type error when the operand's type is *concrete* and known not to be
        // awaitable (`await 5`). An unresolved / opaque / foreign operand (a
        // fresh var, `Json`, a nominal without a statically-known shape) stays
        // permissive — the same foreign/Json convention `try` uses — since its
        // runtime value may legitimately be a thunked `Promise`.
        if !callee_async && self.is_concrete_nonawaitable(&inner_ty) {
            self.emit(
                ErrCode::TypeMismatch,
                span,
                format!(
                    "type mismatch: `await` expects a `Promise<...>`, found `{}`",
                    self.print(&inner_ty)
                ),
            );
        }
        let payload = self.unwrap_promise(&inner_ty);
        let (result, reified) = match &callee_throws {
            Some(er) if callee_async => {
                // Inside a `try { } catch (e: T) { }` block, the awaited
                // rejection is handled by the catch: register the throwable
                // against the frame (E must equal T, else `E-CATCH-TYPE`) and
                // yield the plain payload — at runtime the rejection arrives as
                // a thrown `FlintRaise` inside the native try, so the emitted
                // fence already routes it to the catch. A still-unresolved
                // error type stays permissive (same rule as call coloring),
                // and a legacy `try` operand keeps its own discharge.
                let er_z = self.zexp(er);
                let concrete = !matches!(er_z, Ty::Var(_) | Ty::Error);
                let frame_handled = concrete
                    && self.in_try == 0
                    && self.catch_frame_discharge(er, span, "awaiting this call re-raises");
                if frame_handled || self.throws_matches(er) {
                    (payload, false)
                } else {
                    let e = self.zexp(er);
                    (self.make_result(payload, e), true)
                }
            }
            _ => (payload, false),
        };
        self.tables.awaits.insert(
            node,
            AwaitInfo {
                direct_async_callee: callee_async,
                reified,
            },
        );
        result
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
        // A lambda is a hard `?`-propagation barrier (§6, C8): a `?` inside it
        // targets the lambda's OWN return type, never the enclosing function.
        let lam_ret = ret_expected.clone().unwrap_or_else(|| self.fresh());
        self.boundaries.push(Boundary::Lambda(lam_ret.clone()));
        // A lambda is ALSO a hard `throws` boundary: an enclosing `try`/`catch`
        // does NOT reach into a nested lambda body (a throwable call there is
        // E-THROWS-CTX against the lambda's own — uncolored — signature). Fence
        // the try state off for the duration of the body, restoring after.
        let saved_in_try = std::mem::take(&mut self.in_try);
        let saved_catch = std::mem::take(&mut self.catch_frames);
        let body_ty = match &ret_expected {
            Some(r) => {
                self.check(ast, body, r);
                r.clone()
            }
            None => self.infer(ast, body),
        };
        self.in_try = saved_in_try;
        self.catch_frames = saved_catch;
        self.boundaries.pop();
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

    // ================================================================
    // Match exhaustiveness + usefulness (Maranget)
    // ================================================================

    /// Check a `match`'s arms for exhaustiveness (`E-MATCH-EXHAUST`, with a
    /// witness pattern) and for unreachable arms (`W-MATCH-UNREACHABLE`).
    /// Guarded arms do not contribute to exhaustiveness (their guard may fail).
    fn check_match_coverage(&mut self, ast: &Ast, arms: &[MatchArm], sty: &Ty, span: Span) {
        // Arrays get a dedicated length-class analysis.
        if let Ty::Ctor { head, args } = sty {
            if self.cx.prim_head("Array") == Some(*head) && args.len() == 1 {
                let elem = args[0].clone();
                self.array_coverage(ast, arms, &elem, span);
                return;
            }
        }
        // Only diagnose over a type whose constructor set we know; an unknown
        // (variable / foreign / unresolved) scrutinee stays permissive.
        if !self.is_coverable(sty) {
            return;
        }
        let rows: Vec<Vec<RPat>> = arms
            .iter()
            .filter(|a| a.guard.is_none())
            .map(|a| vec![lower_rpat(ast, a.pat, self.cx.interner)])
            .collect();
        let types = vec![sty.clone()];
        if let Some(w) = self.useful(&rows, &[RPat::Wild], &types) {
            let witness = self.render_rpat(w.first().unwrap_or(&RPat::Wild), sty);
            self.emit(
                ErrCode::MatchExhaust,
                span,
                format!("this `match` is not exhaustive: this case is not covered: {witness}"),
            );
        }
        // Unreachable arms: an arm not useful w.r.t. the prior UNGUARDED arms.
        let mut prior: Vec<Vec<RPat>> = Vec::new();
        for arm in arms {
            let row = vec![lower_rpat(ast, arm.pat, self.cx.interner)];
            if self.useful(&prior, &row, &types).is_none() {
                self.emit(
                    ErrCode::MatchUnreachable,
                    ast.pat(arm.pat).span,
                    "this match arm is unreachable: earlier arms already cover it".to_string(),
                );
            }
            if arm.guard.is_none() {
                prior.push(row);
            }
        }
    }

    /// Whether the scrutinee type has a constructor set we analyze.
    fn is_coverable(&self, ty: &Ty) -> bool {
        match self.zexp(ty) {
            Ty::Tuple(_) | Ty::Record { .. } => true,
            Ty::Ctor { head, .. } => {
                matches!(self.cx.sigs.get(&head), Some(Signature::Enum { .. }))
                    || matches!(self.cx.sigs.get(&head), Some(Signature::Record { .. }))
                    || self.cx.is_scalar(head)
            }
            _ => false,
        }
    }

    /// The constructor signature of a column type: the complete set of
    /// constructors (finite), or `Infinite` (scalars / unknown — needs a
    /// wildcard). Arrays as a *nested* column are treated as `Infinite`.
    fn col_signature(&self, ty: &Ty) -> ColSig {
        let z = self.zexp(ty);
        if let Ty::Tuple(es) = &z {
            return ColSig::Complete(vec![CtorKey::Tuple(es.len())]);
        }
        if let Ty::Record { .. } = &z {
            return ColSig::Complete(vec![CtorKey::Record]);
        }
        if let Ty::Ctor { head, .. } = &z {
            if self.cx.prim_head("Bool") == Some(*head) {
                return ColSig::Complete(vec![CtorKey::Bool(true), CtorKey::Bool(false)]);
            }
            if self.cx.prim_head("Unit") == Some(*head) {
                return ColSig::Complete(vec![CtorKey::Unit]);
            }
            if let Some(Signature::Enum { variants, .. }) = self.cx.sigs.get(head) {
                return ColSig::Complete(
                    variants.iter().map(|(n, _)| CtorKey::Variant(*n)).collect(),
                );
            }
            if matches!(self.cx.sigs.get(head), Some(Signature::Record { .. })) {
                return ColSig::Complete(vec![CtorKey::Record]);
            }
        }
        ColSig::Infinite
    }

    /// The argument sub-types of a constructor applied to `col_ty`.
    fn ctor_arg_types(&self, col_ty: &Ty, ck: &CtorKey) -> Vec<Ty> {
        match ck {
            CtorKey::Bool(_) | CtorKey::Unit | CtorKey::Lit(_) => Vec::new(),
            CtorKey::Tuple(n) => match self.zexp(col_ty) {
                Ty::Tuple(es) => es,
                _ => vec![Ty::Error; *n],
            },
            CtorKey::Record => self
                .record_fields(&self.zexp(col_ty))
                .map(|fs| fs.into_iter().map(|(_, t, _)| t).collect())
                .unwrap_or_default(),
            CtorKey::Variant(name) => self.variant_payload_types(col_ty, *name),
        }
    }

    /// The payload types of an enum variant, substituting the enum's type
    /// parameters by the applied arguments.
    fn variant_payload_types(&self, col_ty: &Ty, name: Symbol) -> Vec<Ty> {
        let Ty::Ctor { head, args } = self.zexp(col_ty) else {
            return Vec::new();
        };
        let Some(Signature::Enum { params, variants }) = self.cx.sigs.get(&head) else {
            return Vec::new();
        };
        let Some((_, payload)) = variants.iter().find(|(n, _)| *n == name) else {
            return Vec::new();
        };
        let map: HashMap<TyVarId, Ty> = params
            .iter()
            .map(|g| g.var)
            .zip(args.iter().cloned())
            .collect();
        payload.iter().map(|t| subst_map(t, &map)).collect()
    }

    /// The record field names of a record column type, in canonical (sorted)
    /// order.
    fn record_field_names(&self, ty: &Ty) -> Vec<Symbol> {
        self.record_fields(&self.zexp(ty))
            .map(|fs| fs.into_iter().map(|(n, _, _)| n).collect())
            .unwrap_or_default()
    }

    /// Maranget usefulness with a witness: is `q` useful against matrix `P`
    /// (does some value match `q` but no row of `P`)? Returns the witness row
    /// if so. Exhaustiveness = `!useful(arms, [_])`.
    fn useful(&self, matrix: &[Vec<RPat>], q: &[RPat], types: &[Ty]) -> Option<Vec<RPat>> {
        if types.is_empty() {
            // 0 columns: useful iff no row remains (no row matches ()).
            return if matrix.is_empty() {
                Some(Vec::new())
            } else {
                None
            };
        }
        // Defensive width invariant: the query and every matrix row must have as
        // many columns as `types`. `rpat_args` keeps this true even for
        // ill-arity source patterns, but a future lowering change must not be
        // able to abort the checker worker by desyncing the widths — fail the
        // debug build loudly, and in release skip this (already-diagnosed)
        // `match` gracefully rather than index out of bounds.
        debug_assert_eq!(q.len(), types.len(), "usefulness query/column width desync");
        if q.len() != types.len() || matrix.iter().any(|r| r.len() != types.len()) {
            return None;
        }
        let col_ty = &types[0];
        match &q[0] {
            RPat::Wild => self.useful_wild(matrix, q, types, col_ty),
            other => {
                let ck = self.rpat_ctor(other);
                match ck {
                    // A structural constructor (variant/tuple/record/bool/unit).
                    Some(ck) => {
                        let arg_ts = self.ctor_arg_types(col_ty, &ck);
                        let mut sub_types = arg_ts.clone();
                        sub_types.extend_from_slice(&types[1..]);
                        let spec = self.specialize(matrix, &ck, col_ty);
                        let qargs = self.rpat_args(other, col_ty, &ck);
                        let mut qq = qargs;
                        qq.extend_from_slice(&q[1..]);
                        self.useful(&spec, &qq, &sub_types)
                            .map(|w| self.rebuild(&ck, &arg_ts, w))
                    }
                    // A literal / array pattern: an "infinite" constructor.
                    None => {
                        let def = self.default_matrix(matrix);
                        self.useful(&def, &q[1..], &types[1..]).map(|mut w| {
                            w.insert(0, RPat::Wild);
                            w
                        })
                    }
                }
            }
        }
    }

    fn useful_wild(
        &self,
        matrix: &[Vec<RPat>],
        q: &[RPat],
        types: &[Ty],
        col_ty: &Ty,
    ) -> Option<Vec<RPat>> {
        match self.col_signature(col_ty) {
            ColSig::Complete(ctors) => {
                let present = self.present_roots(matrix);
                let missing: Vec<&CtorKey> =
                    ctors.iter().filter(|c| !present.contains(*c)).collect();
                if missing.is_empty() {
                    // All constructors used: recurse into each.
                    for ck in &ctors {
                        let arg_ts = self.ctor_arg_types(col_ty, ck);
                        let mut sub_types = arg_ts.clone();
                        sub_types.extend_from_slice(&types[1..]);
                        let spec = self.specialize(matrix, ck, col_ty);
                        let mut qq = vec![RPat::Wild; arg_ts.len()];
                        qq.extend_from_slice(&q[1..]);
                        if let Some(w) = self.useful(&spec, &qq, &sub_types) {
                            return Some(self.rebuild(ck, &arg_ts, w));
                        }
                    }
                    None
                } else {
                    // Some constructor missing: default matrix on the rest.
                    let def = self.default_matrix(matrix);
                    self.useful(&def, &q[1..], &types[1..]).map(|w_rest| {
                        let ck = missing[0].clone();
                        let arity = self.ctor_arg_types(col_ty, &ck).len();
                        let head = RPat::Ctor(ck, vec![RPat::Wild; arity]);
                        let mut out = vec![head];
                        out.extend(w_rest);
                        out
                    })
                }
            }
            ColSig::Infinite => {
                let def = self.default_matrix(matrix);
                self.useful(&def, &q[1..], &types[1..]).map(|mut w| {
                    w.insert(0, RPat::Wild);
                    w
                })
            }
        }
    }

    /// The set of root constructors appearing in column 0 of the matrix.
    fn present_roots(&self, matrix: &[Vec<RPat>]) -> Vec<CtorKey> {
        let mut out: Vec<CtorKey> = Vec::new();
        for row in matrix {
            if let Some(ck) = row.first().and_then(|p| self.rpat_ctor(p)) {
                if !out.contains(&ck) {
                    out.push(ck);
                }
            }
        }
        out
    }

    /// Specialize the matrix by constructor `ck`: keep wildcard rows (expanding
    /// to `arity` wildcards) and rows whose head is `ck` (splicing its args).
    fn specialize(&self, matrix: &[Vec<RPat>], ck: &CtorKey, col_ty: &Ty) -> Vec<Vec<RPat>> {
        let arity = self.ctor_arg_types(col_ty, ck).len();
        let mut out = Vec::new();
        for row in matrix {
            // Defensive: an empty row cannot be specialized (see the width
            // invariant in `useful`). Skip it rather than panic on `unwrap`.
            let Some((head, rest)) = row.split_first() else {
                continue;
            };
            match head {
                RPat::Wild => {
                    let mut r = vec![RPat::Wild; arity];
                    r.extend_from_slice(rest);
                    out.push(r);
                }
                _ if self.rpat_ctor(head).as_ref() == Some(ck) => {
                    let mut r = self.rpat_args(head, col_ty, ck);
                    r.extend_from_slice(rest);
                    out.push(r);
                }
                _ => {}
            }
        }
        out
    }

    /// The default matrix: rows whose column 0 is a wildcard, minus that column.
    fn default_matrix(&self, matrix: &[Vec<RPat>]) -> Vec<Vec<RPat>> {
        matrix
            .iter()
            .filter(|r| matches!(r.first(), Some(RPat::Wild)))
            .map(|r| r[1..].to_vec())
            .collect()
    }

    /// The constructor key of a reduced pattern, if it is a structural
    /// constructor (not a wildcard, literal, or array).
    fn rpat_ctor(&self, p: &RPat) -> Option<CtorKey> {
        match p {
            RPat::Ctor(ck, _) => Some(ck.clone()),
            RPat::Rec(_) => Some(CtorKey::Record),
            // A decoded literal is a nullary constructor: it participates in
            // reachability (a repeated `0` arm is unreachable) but its column
            // type stays `Infinite`, so exhaustiveness still requires a wildcard.
            RPat::Lit(v) => Some(CtorKey::Lit(v.clone())),
            _ => None,
        }
    }

    /// The sub-patterns of a constructor pattern, in the column type's canonical
    /// argument order.
    fn rpat_args(&self, p: &RPat, col_ty: &Ty, ck: &CtorKey) -> Vec<RPat> {
        // Every branch returns exactly the constructor's *declared* arity of
        // sub-patterns. A source pattern with the wrong number of fields
        // (already reported `E-ARITY`) must NOT desync the matrix row width from
        // the column-type width the usefulness recursion expects, or a later
        // `q[0]` / `split_first` would index an empty row and abort the worker.
        let arity = self.ctor_arg_types(col_ty, ck).len();
        match p {
            RPat::Ctor(_, args) => {
                let mut out: Vec<RPat> = args.iter().take(arity).cloned().collect();
                out.resize(arity, RPat::Wild);
                out
            }
            RPat::Rec(map) => {
                // Re-order named record sub-patterns positionally; missing
                // fields (and `..` rest) become wildcards.
                self.record_field_names(col_ty)
                    .iter()
                    .map(|n| {
                        map.iter()
                            .find(|(fn_, _)| fn_ == n)
                            .map(|(_, p)| p.clone())
                            .unwrap_or(RPat::Wild)
                    })
                    .collect()
            }
            _ => vec![RPat::Wild; arity],
        }
    }

    /// Rebuild a witness by wrapping the first `arity` witness columns under
    /// constructor `ck`.
    fn rebuild(&self, ck: &CtorKey, arg_ts: &[Ty], mut w: Vec<RPat>) -> Vec<RPat> {
        let n = arg_ts.len();
        let rest = w.split_off(n.min(w.len()));
        let mut args = w;
        while args.len() < n {
            args.push(RPat::Wild);
        }
        let mut out = vec![RPat::Ctor(ck.clone(), args)];
        out.extend(rest);
        out
    }

    /// Render a witness pattern for a diagnostic message.
    fn render_rpat(&self, p: &RPat, ty: &Ty) -> String {
        match p {
            RPat::Wild | RPat::Lit(_) => "_".to_string(),
            RPat::Ctor(CtorKey::Lit(_), _) => "_".to_string(),
            RPat::Ctor(CtorKey::Bool(b), _) => b.to_string(),
            RPat::Ctor(CtorKey::Unit, _) => "()".to_string(),
            RPat::Ctor(CtorKey::Tuple(_), args) => {
                let elem_ts = match self.zexp(ty) {
                    Ty::Tuple(es) => es,
                    _ => vec![Ty::Error; args.len()],
                };
                let parts: Vec<String> = args
                    .iter()
                    .enumerate()
                    .map(|(i, a)| self.render_rpat(a, elem_ts.get(i).unwrap_or(&Ty::Error)))
                    .collect();
                format!("({})", parts.join(", "))
            }
            RPat::Ctor(CtorKey::Record, _) => "{ .. }".to_string(),
            RPat::Ctor(CtorKey::Variant(name), args) => {
                let nm = self.cx.interner.resolve(*name).to_string();
                if args.is_empty() {
                    nm
                } else {
                    let arg_ts = self.variant_payload_types(ty, *name);
                    let parts: Vec<String> = args
                        .iter()
                        .enumerate()
                        .map(|(i, a)| self.render_rpat(a, arg_ts.get(i).unwrap_or(&Ty::Error)))
                        .collect();
                    format!("{}({})", nm, parts.join(", "))
                }
            }
            RPat::Rec(_) => "{ .. }".to_string(),
            RPat::Arr { elems, rest } => {
                let mut parts: Vec<String> = elems.iter().map(|_| "_".to_string()).collect();
                if *rest {
                    parts.push("..".to_string());
                }
                format!("[{}]", parts.join(", "))
            }
        }
    }

    /// Dedicated array exhaustiveness, element-aware, over length classes
    /// (`docs/monads-and-effects.md` — array patterns with rest).
    ///
    /// Each length class runs the Maranget usefulness over the *element*
    /// columns, so a gap that is hidden by matching lengths but exposed by the
    /// element patterns (`[true]` present but `[false]` missing) is reported
    /// with a naming witness (`[false]`). A fixed-length pattern `[p0, …, pn]`
    /// contributes its element patterns at length `n+1`; a rest pattern
    /// `[p0, …, pk, ..]` contributes its prefix (padded with wildcards) at every
    /// length `>= k`, and covers all lengths above the analysed bound iff its
    /// prefix columns are themselves exhaustive.
    fn array_coverage(&mut self, ast: &Ast, arms: &[MatchArm], elem: &Ty, span: Span) {
        let mut fixed: Vec<Vec<RPat>> = Vec::new(); // exact-length element rows
        let mut rests: Vec<Vec<RPat>> = Vec::new(); // rest-prefix element rows
        let mut catch_all = false;
        for arm in arms.iter().filter(|a| a.guard.is_none()) {
            match lower_rpat(ast, arm.pat, self.cx.interner) {
                RPat::Wild => catch_all = true,
                RPat::Arr { elems, rest: false } => fixed.push(elems),
                RPat::Arr { elems, rest: true } => rests.push(elems),
                // A non-array, non-wildcard pattern can't occur on an array; be
                // conservative and treat it as covering nothing.
                _ => {}
            }
        }
        if catch_all {
            return;
        }
        let max_fixed = fixed.iter().map(|e| e.len()).max().unwrap_or(0);
        let max_rest = rests.iter().map(|e| e.len()).max().unwrap_or(0);
        let bound = max_fixed.max(max_rest);
        // Concrete length classes 0..=bound: within each, the applicable rows
        // are the exact-length fixed patterns plus every rest pattern whose
        // prefix fits (padded with wildcards to this length).
        for len in 0..=bound {
            let mut matrix: Vec<Vec<RPat>> = Vec::new();
            for e in &fixed {
                if e.len() == len {
                    matrix.push(e.clone());
                }
            }
            for p in &rests {
                if p.len() <= len {
                    let mut row = p.clone();
                    row.resize(len, RPat::Wild);
                    matrix.push(row);
                }
            }
            let types = vec![elem.clone(); len];
            let q = vec![RPat::Wild; len];
            if let Some(w) = self.useful(&matrix, &q, &types) {
                self.emit_array_gap(&w, elem, false, span);
                return;
            }
        }
        // Lengths strictly above `bound`. With no rest pattern, every such
        // length is entirely uncovered. Otherwise the only applicable rows are
        // the rest patterns (their prefixes padded with wildcards); coverage of
        // the unbounded tail reduces to the usefulness of the prefix columns.
        if rests.is_empty() {
            self.emit_array_gap(&vec![RPat::Wild; max_fixed + 1], elem, true, span);
        } else {
            let mut matrix: Vec<Vec<RPat>> = Vec::new();
            for p in &rests {
                let mut row = p.clone();
                row.resize(max_rest, RPat::Wild);
                matrix.push(row);
            }
            let types = vec![elem.clone(); max_rest];
            let q = vec![RPat::Wild; max_rest];
            if let Some(w) = self.useful(&matrix, &q, &types) {
                self.emit_array_gap(&w, elem, true, span);
            }
        }
    }

    /// Emit `E-MATCH-EXHAUST` for an uncovered array shape, rendering the
    /// element witness columns as `[w0, w1, …]` (with a trailing `..` when the
    /// gap stands for all longer arrays).
    fn emit_array_gap(&mut self, elems: &[RPat], elem_ty: &Ty, more: bool, span: Span) {
        let mut parts: Vec<String> = elems.iter().map(|w| self.render_rpat(w, elem_ty)).collect();
        if more {
            parts.push("..".to_string());
        }
        let witness = format!("[{}]", parts.join(", "));
        self.emit(
            ErrCode::MatchExhaust,
            span,
            format!("this `match` is not exhaustive: this case is not covered: {witness}"),
        );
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

// ============================================================================
// Match-coverage reduced patterns (Maranget)
// ============================================================================

/// A reduced pattern for exhaustiveness/usefulness analysis (structure only;
/// bindings and wildcards collapse to [`RPat::Wild`]).
#[derive(Clone)]
enum RPat {
    /// `_` / a binding — matches anything.
    Wild,
    /// A structural constructor (enum variant / tuple / bool / unit) with its
    /// sub-patterns.
    Ctor(CtorKey, Vec<RPat>),
    /// A record pattern, as a field-name → sub-pattern association.
    Rec(Vec<(Symbol, RPat)>),
    /// A non-`Bool`/`Unit` literal (an infinite-domain constant), carrying its
    /// decoded value so equal literals collapse and distinct literals stay
    /// distinct in the usefulness matrix (`W-MATCH-UNREACHABLE` on a repeated
    /// arm). The domain stays infinite, so exhaustiveness still needs a wildcard.
    Lit(LitKey),
    /// An array pattern with an optional trailing rest.
    Arr { elems: Vec<RPat>, rest: bool },
}

/// A decoded literal value used as a nullary constructor key for usefulness.
/// (`Number` is keyed by its IEEE-754 bit pattern so the key is `Eq`.)
#[derive(Clone, PartialEq, Eq)]
enum LitKey {
    Int(i128),
    Num(u64),
    Str(String),
    Char(char),
}

/// A structural constructor key identifying one case of a finite type.
#[derive(Clone, PartialEq, Eq)]
enum CtorKey {
    /// An enum variant, by name.
    Variant(Symbol),
    /// A boolean case.
    Bool(bool),
    /// The unit value.
    Unit,
    /// A tuple of the given arity (a single constructor).
    Tuple(usize),
    /// A record (a single constructor; fields resolved from the type).
    Record,
    /// A decoded non-`Bool`/`Unit` literal (a nullary constructor drawn from an
    /// infinite domain — participates in reachability, never in exhaustiveness).
    Lit(LitKey),
}

/// The constructor signature of a column type.
enum ColSig {
    /// A finite, complete constructor set.
    Complete(Vec<CtorKey>),
    /// An infinite domain (scalars, unknown types, nested arrays) — coverage
    /// requires a wildcard.
    Infinite,
}

/// Lower an AST pattern to a reduced pattern for coverage analysis.
fn lower_rpat(ast: &Ast, pat: PatId, interner: &Interner) -> RPat {
    match &ast.pat(pat).kind {
        PatKind::Wildcard | PatKind::Bind(_) | PatKind::Error => RPat::Wild,
        PatKind::Lit(l) => match l {
            Lit::Bool(b) => RPat::Ctor(CtorKey::Bool(*b), Vec::new()),
            Lit::Unit => RPat::Ctor(CtorKey::Unit, Vec::new()),
            // Carry the decoded value (M4 literal decoding) so equal literals
            // collapse and distinct ones stay distinct for reachability.
            Lit::Int(s) => RPat::Lit(LitKey::Int(parse_int(&interner.resolve(*s)))),
            Lit::Number(s) => RPat::Lit(LitKey::Num(parse_number(&interner.resolve(*s)).to_bits())),
            Lit::Str(s) => RPat::Lit(LitKey::Str(unescape_str(&interner.resolve(*s)))),
            Lit::Char(s) => RPat::Lit(LitKey::Char(unescape_char(&interner.resolve(*s)))),
        },
        PatKind::Variant { name, payload } => RPat::Ctor(
            CtorKey::Variant(*name),
            payload
                .iter()
                .map(|p| lower_rpat(ast, *p, interner))
                .collect(),
        ),
        PatKind::Tuple(elems) => RPat::Ctor(
            CtorKey::Tuple(elems.len()),
            elems
                .iter()
                .map(|p| lower_rpat(ast, *p, interner))
                .collect(),
        ),
        PatKind::Record { fields, .. } => {
            // Positional by field-name map; missing fields become wildcards when
            // re-ordered against the record type at specialization.
            RPat::Rec(
                fields
                    .iter()
                    .map(|f| {
                        (
                            f.name,
                            f.pat
                                .map(|p| lower_rpat(ast, p, interner))
                                .unwrap_or(RPat::Wild),
                        )
                    })
                    .collect(),
            )
        }
        PatKind::Array { elems, has_rest } => RPat::Arr {
            elems: elems
                .iter()
                .map(|p| lower_rpat(ast, *p, interner))
                .collect(),
            rest: *has_rest,
        },
    }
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

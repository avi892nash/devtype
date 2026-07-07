//! The M4 type-system **infrastructure** (slice A).
//!
//! This layer sits on the M3 resolver ([`crate::resolve`]) and builds the
//! machinery a later body checker (slice B) consumes:
//!
//! - **Signature lowering** — every declaration signature in every module is
//!   lowered from its AST types to [`flint_types::Ty`], producing a
//!   [`SigTable`] (`DefId -> Signature`). Type-alias RHS are stored *unexpanded*
//!   with a memoised head expander ([`TypeCk::expand_alias_head`]).
//! - **Kinds** — every type `DefId` gets a [`Kind`] (arity from its declared
//!   generics), and every type *application site* is checked: `E-KIND-ARITY`,
//!   `E-KIND-UNAPPLIED`, `E-KIND-BOUND`.
//! - **Coherence** — an [`InstanceTable`] keyed by `(trait, head-ctor)` built
//!   from every `impl`/`derive`, with duplicate, orphan, arity, item-conformance,
//!   and `export`-visibility checks.
//!
//! Bodies are **not** checked here (that is slice B). The unifier and the type
//! printer live in [`flint_types::ty`] so they are usable without this crate.
//!
//! ## Builtin / std split (documented)
//!
//! Nominal heads are [`DefId`]s. Most builtins are **real std declarations**
//! (prelude-visible, so they need no import) and get their `DefId` from the
//! resolved def table: `Option` (`Std.Option`), `Result` (`Std.Result`),
//! `Array` (`Std.Array`), `Effect`, `Promise`, `Ref`, `Unknown`, `Json`,
//! `ImportError`, `ModuleMeta`/`ModuleEnv`, plus the `Except` alias. The
//! remaining primitives and interop scalars have **no source declaration** and
//! are assigned *synthetic* `DefId`s above the resolved range: `Int`, `Number`,
//! `String`, `Char`, `Bool`, `Unit`, `JsError`, `Dom`, `Map`, `Set`, and the
//! compiler-magic `Module<P>` view. Coherence keys on either kind uniformly.

use std::collections::{BTreeMap, HashMap, HashSet};

use flint_base::{DefId, Diagnostic, ErrCode, Interner, Span, Symbol};
use flint_syntax::ast::*;

use crate::api::Analysis;
use crate::graph::ModuleId;
use crate::resolve::{DefKind, Res};

use flint_types::ty::{CtorParamId, Kind, Ty, TyVarId, Unifier};

// ============================================================================
// Public output types
// ============================================================================

/// The result of M4 slice-A checking: the lowered signatures, the kind table,
/// the coherence table, and every diagnostic produced.
#[derive(Debug)]
pub struct TypeInfo {
    /// `DefId -> Signature` for every lowered declaration.
    pub sigs: SigTable,
    /// `DefId -> Kind` for every type/trait constructor (real + synthetic).
    pub kinds: BTreeMap<DefId, Kind>,
    /// `(trait, head-ctor) -> InstanceRow`.
    pub instances: InstanceTable,
    /// Every head `DefId` (real declaration or synthetic builtin) -> its
    /// printable name. Slice B feeds this to [`flint_types::TyPrinter`].
    pub names: BTreeMap<DefId, String>,
    /// All diagnostics (slice-A kind + coherence, plus slice-B body checks), in
    /// a deterministic order.
    pub diags: Vec<Diagnostic>,
    /// The typed HIR produced by slice-B body checking.
    pub typed: crate::hir::TypedProject,
}

impl TypeInfo {
    /// The error-severity diagnostics only.
    pub fn errors(&self) -> impl Iterator<Item = &Diagnostic> {
        self.diags
            .iter()
            .filter(|d| d.severity() == flint_base::Severity::Error)
    }
}

/// `DefId -> Signature`.
pub type SigTable = BTreeMap<DefId, Signature>;

/// A lowered declaration signature (one variant per declaration kind).
#[derive(Debug, Clone)]
pub enum Signature {
    /// A `function` / `foreign function` signature.
    Fn(FnSig),
    /// A module-level `let` / `foreign let`: its annotated type.
    Let(Ty),
    /// A `type A = …` alias, stored **unexpanded**.
    Alias { params: Vec<GenericInfo>, body: Ty },
    /// A record type declaration.
    Record {
        params: Vec<GenericInfo>,
        fields: Vec<(Symbol, Ty)>,
    },
    /// An `enum` declaration (variant payload types).
    Enum {
        params: Vec<GenericInfo>,
        variants: Vec<(Symbol, Vec<Ty>)>,
    },
    /// A `trait` declaration.
    Trait(TraitSig),
    /// A `foreign type` (opaque, no fields).
    ForeignType { params: Vec<GenericInfo> },
    /// An enum-variant constructor as a function `payload… -> Enum<…>`.
    Ctor(FnSig),
}

/// A lowered function signature.
#[derive(Debug, Clone)]
pub struct FnSig {
    pub generics: Vec<GenericInfo>,
    pub params: Vec<Ty>,
    pub ret: Ty,
    pub throws: Option<Ty>,
    pub is_async: bool,
}

/// A generic parameter after lowering: its source name, its bound variable, and
/// its trait bounds resolved to trait `DefId`s (slice B consumes this).
#[derive(Debug, Clone)]
pub struct GenericInfo {
    pub name: Symbol,
    pub var: TyVarId,
    pub bounds: Vec<DefId>,
}

/// A lowered trait declaration.
#[derive(Debug, Clone)]
pub struct TraitSig {
    /// The trait's parameters (curated traits have exactly one).
    pub params: Vec<TraitParam>,
    /// The trait's method signatures.
    pub items: Vec<TraitItemSig>,
}

/// A trait head parameter.
#[derive(Debug, Clone)]
pub struct TraitParam {
    pub name: Symbol,
    /// `Type` for a first-order parameter (`Eq<T>`), `Ctor(n)` for a
    /// constructor parameter (`Monad<M<_>>` is `Ctor(1)`).
    pub kind: Kind,
    /// The variable a first-order parameter lowers to (used for substitution
    /// when checking impl conformance); `None` for a constructor parameter.
    pub var: Option<TyVarId>,
    /// The constructor-parameter id, for a `Ctor` parameter.
    pub ctor: Option<CtorParamId>,
}

/// One trait method signature.
#[derive(Debug, Clone)]
pub struct TraitItemSig {
    pub name: Symbol,
    pub sig: FnSig,
    pub has_default: bool,
}

/// `(trait, head-ctor) -> InstanceRow`.
pub type InstanceTable = BTreeMap<(DefId, DefId), InstanceRow>;

/// One coherence row: an `impl` or `derive` instance.
#[derive(Debug, Clone)]
pub struct InstanceRow {
    pub trait_def: DefId,
    /// The head constructor after top-level alias expansion (the coherence key).
    pub head: DefId,
    pub module: ModuleId,
    pub is_derive: bool,
    pub span: Span,
    /// The impl-provided method signatures (empty for a `derive`).
    pub methods: Vec<(Symbol, FnSig)>,
    /// The number of `_` holes in the impl target (`impl Monad<Result<_, E>>`
    /// has one).
    pub hole_count: u32,
}

// ============================================================================
// Entry point
// ============================================================================

/// Run M4 slice-A checking over a resolved project.
///
/// Runs on a dedicated 64 MiB-stack worker (see [`crate::api::on_big_stack`]):
/// the body checker's `infer`/`check` recursion is bounded by the parser's
/// `MAX_PARSE_DEPTH` but that bound (1000 frames) can still exceed the default
/// main-thread stack, so the deep work is moved off it.
pub fn check_types(analysis: &Analysis, interner: &Interner) -> TypeInfo {
    crate::api::on_big_stack(|| check_types_inner(analysis, interner))
}

fn check_types_inner(analysis: &Analysis, interner: &Interner) -> TypeInfo {
    let mut ck = TypeCk::new(analysis, interner);
    ck.build_maps();
    ck.assign_builtins();
    ck.compute_kinds();
    ck.build_prelude();
    ck.lower_all();
    ck.check_coherence();
    // Build the printable-name map (all real defs + synthetic builtins) before
    // body checking, which needs it for diagnostic type printing.
    let mut names = BTreeMap::new();
    for (i, d) in ck.analysis.resolved.defs.iter().enumerate() {
        names.insert(DefId(i as u32), ck.sym(d.name));
    }
    for (i, s) in ck.synth.iter().enumerate() {
        names.insert(DefId(ck.synth_base + i as u32), s.name.to_string());
    }
    // Run the M2 fixity pass over each module's AST BEFORE body checking, so a
    // user-operator chain (`a |> f`) is a real `applyTo(a, f)` call tree by the
    // time the body checker sees it. Its `E-OP-UNKNOWN` / `E-OP-ASSOC`
    // diagnostics are merged in here.
    let (reassoc, op_diags) = ck.build_reassociated();
    ck.diags.extend(op_diags);
    // Slice B: check every function/let/impl-method body.
    let (body_diags, typed) = ck.check_bodies(&names, &reassoc);
    ck.diags.extend(body_diags);
    ck.diags
        .sort_by(|a, b| crate::resolve::diag_sort_key(a).cmp(&crate::resolve::diag_sort_key(b)));
    TypeInfo {
        sigs: ck.sigs,
        kinds: ck.kinds,
        instances: ck.instances,
        names,
        diags: ck.diags,
        typed,
    }
}

// ============================================================================
// The checker
// ============================================================================

/// A synthetic builtin type (no source declaration). Its kind is recorded in
/// [`TypeCk::kinds`]; only the name is needed for printing.
struct SynthDef {
    name: &'static str,
}

struct TypeCk<'a> {
    analysis: &'a Analysis,
    interner: &'a Interner,

    /// (owner module, name) -> type/trait DefId.
    type_def: HashMap<(ModuleId, Symbol), DefId>,
    /// (owner module, name) -> value DefId (enum variant ctors etc.).
    value_def: HashMap<(ModuleId, Symbol), DefId>,
    /// DefId -> owning module (real defs only).
    module_of: HashMap<DefId, ModuleId>,

    /// Synthetic builtins, indexed by `id - synth_base`.
    synth: Vec<SynthDef>,
    synth_base: u32,

    /// Prelude type name -> DefId (real std or synthetic).
    prelude: HashMap<Symbol, DefId>,
    /// Prelude value name -> DefId (auto-imported constructors + functions).
    prelude_values: HashMap<Symbol, DefId>,
    /// Curated derivable/std trait name -> trait DefId.
    curated: HashMap<Symbol, DefId>,

    kinds: BTreeMap<DefId, Kind>,
    /// Trait DefId -> its lowered head parameters (for coherence).
    trait_params: HashMap<DefId, Vec<TraitParam>>,
    /// Alias DefId -> its (params, body) for head expansion.
    aliases: HashMap<DefId, (Vec<TyVarId>, Ty)>,

    sigs: SigTable,
    instances: InstanceTable,
    diags: Vec<Diagnostic>,
    /// Body-check jobs collected during lowering + coherence.
    body_jobs: Vec<BodyJob>,
}

/// A body-checking job collected during signature lowering / coherence: the
/// lexical inputs a per-declaration body check needs (see `crate::body`).
struct BodyJob {
    mid: ModuleId,
    target: JobTarget,
    /// Parameter names paired with their lowered types.
    params: Vec<(Symbol, Ty)>,
    generics: Vec<GenericInfo>,
    ret: Ty,
    body: ExprId,
    /// The body's declared `async` color (`docs/monads-and-effects.md` §5).
    is_async: bool,
    /// The body's declared `throws E` color, if any (§3.4).
    throws: Option<Ty>,
}

/// What a [`BodyJob`] belongs to.
enum JobTarget {
    /// A `function`/`let` declaration (has a stable value `DefId`).
    Decl(DefId),
    /// An `impl` method or trait default-method body.
    Method {
        trait_def: DefId,
        head: DefId,
        method: Symbol,
    },
}

/// The result of resolving a type-application head.
enum HeadRes {
    Nominal(DefId),
    Var(TyVarId),
    CtorParam(CtorParamId, u32),
    Error,
}

/// Per-signature lowering context: the generic/variable environment.
struct Sctx {
    mid: ModuleId,
    /// Upper-case generic name -> its kind in this signature.
    generics: HashMap<Symbol, GenKind>,
    /// Lower-case type-var / row-var name -> its variable.
    vars: HashMap<Symbol, TyVarId>,
    next_var: u32,
}

#[derive(Clone, Copy)]
enum GenKind {
    Var(TyVarId),
    Ctor(CtorParamId, u32),
}

impl Sctx {
    fn new(mid: ModuleId) -> Sctx {
        Sctx {
            mid,
            generics: HashMap::new(),
            vars: HashMap::new(),
            next_var: 0,
        }
    }
    fn fresh(&mut self) -> TyVarId {
        let v = TyVarId(self.next_var);
        self.next_var += 1;
        v
    }
    /// Lower-case var (type var or row var), allocated on first sight.
    fn var_for(&mut self, name: Symbol) -> TyVarId {
        if let Some(v) = self.vars.get(&name) {
            return *v;
        }
        let v = self.fresh();
        self.vars.insert(name, v);
        v
    }
}

impl<'a> TypeCk<'a> {
    fn new(analysis: &'a Analysis, interner: &'a Interner) -> TypeCk<'a> {
        TypeCk {
            analysis,
            interner,
            type_def: HashMap::new(),
            value_def: HashMap::new(),
            module_of: HashMap::new(),
            synth: Vec::new(),
            synth_base: 0,
            prelude: HashMap::new(),
            prelude_values: HashMap::new(),
            curated: HashMap::new(),
            kinds: BTreeMap::new(),
            trait_params: HashMap::new(),
            aliases: HashMap::new(),
            sigs: BTreeMap::new(),
            instances: BTreeMap::new(),
            diags: Vec::new(),
            body_jobs: Vec::new(),
        }
    }

    fn sym(&self, s: Symbol) -> String {
        self.interner.resolve(s).to_string()
    }
    fn intern(&self, s: &str) -> Symbol {
        self.interner.intern(s)
    }

    // ---- reverse maps --------------------------------------------------

    fn build_maps(&mut self) {
        for (i, d) in self.analysis.resolved.defs.iter().enumerate() {
            let id = DefId(i as u32);
            self.module_of.insert(id, d.module);
            match d.kind {
                DefKind::Type | DefKind::Trait => {
                    self.type_def.insert((d.module, d.name), id);
                }
                DefKind::Value => {
                    self.value_def.insert((d.module, d.name), id);
                }
                DefKind::Module => {}
            }
        }
    }

    // ---- synthetic builtins --------------------------------------------

    fn assign_builtins(&mut self) {
        self.synth_base = self.analysis.resolved.defs.len() as u32;
        let table: &[(&'static str, Kind)] = &[
            ("Int", Kind::Type),
            ("Number", Kind::Type),
            ("String", Kind::Type),
            ("Char", Kind::Type),
            ("Bool", Kind::Type),
            ("Unit", Kind::Type),
            ("JsError", Kind::Type),
            ("Dom", Kind::Type),
            ("Map", Kind::Ctor(2)),
            ("Set", Kind::Ctor(1)),
            ("Module", Kind::Ctor(1)),
        ];
        for (name, kind) in table {
            let id = DefId(self.synth_base + self.synth.len() as u32);
            self.synth.push(SynthDef { name });
            self.kinds.insert(id, *kind);
        }
    }

    /// A printable name for any head (real or synthetic).
    fn head_name(&self, id: DefId) -> String {
        if id.0 >= self.synth_base {
            let i = (id.0 - self.synth_base) as usize;
            self.synth
                .get(i)
                .map(|s| s.name.to_string())
                .unwrap_or_else(|| format!("?{}", id.0))
        } else {
            self.sym(self.analysis.resolved.defs[id.0 as usize].name)
        }
    }

    // ---- kinds ---------------------------------------------------------

    fn compute_kinds(&mut self) {
        for mi in 0..self.analysis.graph.modules.len() {
            let mid = ModuleId(mi as u32);
            let ast = self.analysis.graph.ast_of(mid);
            let decls = self.analysis.graph.modules[mi].decls.clone();
            for id in decls {
                let (name, kind) = match &ast.decl(id).kind {
                    DeclKind::TypeAlias { name, generics, .. } => {
                        (*name, Kind::Ctor(generics.len() as u32))
                    }
                    DeclKind::Record { name, generics, .. } => (*name, ctor_kind(generics.len())),
                    DeclKind::Enum { name, generics, .. } => (*name, ctor_kind(generics.len())),
                    DeclKind::Foreign(ForeignDecl::Type { name, generics }) => {
                        (*name, ctor_kind(generics.len()))
                    }
                    DeclKind::Trait { name, generics, .. } => (*name, ctor_kind(generics.len())),
                    _ => continue,
                };
                if let Some(&d) = self.type_def.get(&(mid, name)) {
                    self.kinds.insert(d, kind);
                }
            }
        }
    }

    // ---- prelude + curated traits --------------------------------------

    fn build_prelude(&mut self) {
        // Std-declared, prelude-visible types: (name, module-path).
        let std_types: &[(&str, &str)] = &[
            ("Option", "Std.Option"),
            ("Result", "Std.Result"),
            ("Array", "Std.Array"),
            ("Effect", "Std.Effect"),
            ("Promise", "Std.Promise"),
            ("Ref", "Std.Ref"),
            ("Unknown", "Std.Unknown"),
            ("Json", "Std.Json"),
            ("ImportError", "Std.Import"),
            ("ModuleMeta", "Std.Meta"),
            ("ModuleEnv", "Std.Meta"),
        ];
        for (name, path) in std_types {
            if let Some(d) = self.lookup_type(path, name) {
                let s = self.intern(name);
                self.prelude.insert(s, d);
            }
        }
        // Synthetic builtins are prelude-visible too.
        for i in 0..self.synth.len() {
            let name = self.synth[i].name;
            let s = self.intern(name);
            let id = DefId(self.synth_base + i as u32);
            self.prelude.entry(s).or_insert(id);
        }
        // Curated derivable / std traits: (name, module-path).
        let curated: &[(&str, &str)] = &[
            ("Eq", "Std.Control"),
            ("Ord", "Std.Control"),
            ("Show", "Std.Control"),
            ("Hash", "Std.Control"),
            ("Functor", "Std.Control"),
            ("Monad", "Std.Control"),
            ("Encode", "Std.Json"),
            ("Decode", "Std.Json"),
        ];
        for (name, path) in curated {
            if let Some(d) = self.lookup_type(path, name) {
                let s = self.intern(name);
                self.curated.insert(s, d);
            }
        }
        // Prelude VALUES: the auto-imported constructors + functions every module
        // may use without an import (the constructors of Option/Result, the
        // pipeline function `applyTo`, and the item-7 std entry points). Resolved
        // to their value `DefId`s so the body checker types calls to them.
        let std_values: &[(&str, &str)] = &[
            ("Some", "Std.Option"),
            ("None", "Std.Option"),
            ("Ok", "Std.Result"),
            ("Err", "Std.Result"),
            ("applyTo", "Std.Function"),
            ("println", "Std.Console"),
            ("parseInt", "Std.Number"),
            ("intToString", "Std.Number"),
            ("numberToString", "Std.Number"),
        ];
        for (name, path) in std_values {
            if let Some(d) = self.lookup_value(path, name) {
                let s = self.intern(name);
                self.prelude_values.insert(s, d);
            }
        }
    }

    fn lookup_type(&self, module_path: &str, name: &str) -> Option<DefId> {
        let mid = *self.analysis.graph.by_path.get(module_path)?;
        let s = self.intern(name);
        self.type_def.get(&(mid, s)).copied()
    }

    fn lookup_value(&self, module_path: &str, name: &str) -> Option<DefId> {
        let mid = *self.analysis.graph.by_path.get(module_path)?;
        let s = self.intern(name);
        self.value_def.get(&(mid, s)).copied()
    }

    // ================================================================
    // Signature lowering
    // ================================================================

    fn lower_all(&mut self) {
        for mi in 0..self.analysis.graph.modules.len() {
            let mid = ModuleId(mi as u32);
            let decls = self.analysis.graph.modules[mi].decls.clone();
            for id in decls {
                self.lower_decl(mid, id);
            }
        }
    }

    fn lower_decl(&mut self, mid: ModuleId, id: DeclId) {
        let ast = self.analysis.graph.ast_of(mid);
        let decl = ast.decl(id).clone();
        match &decl.kind {
            DeclKind::Fn(f) => {
                let sig = self.lower_fn(mid, f);
                if let Some(d) = self.fn_def(mid, f.name) {
                    let params = param_pairs(&f.params, &sig.params);
                    self.body_jobs.push(BodyJob {
                        mid,
                        target: JobTarget::Decl(d),
                        params,
                        generics: sig.generics.clone(),
                        ret: sig.ret.clone(),
                        body: f.body,
                        is_async: sig.is_async,
                        throws: sig.throws.clone(),
                    });
                    self.sigs.insert(d, Signature::Fn(sig));
                }
            }
            DeclKind::Let { name, ty, value } => {
                let mut sctx = Sctx::new(mid);
                let t = self.lower_type(*ty, &mut sctx);
                if let Some(&d) = self.value_def.get(&(mid, *name)) {
                    self.body_jobs.push(BodyJob {
                        mid,
                        target: JobTarget::Decl(d),
                        params: Vec::new(),
                        generics: Vec::new(),
                        ret: t.clone(),
                        body: *value,
                        is_async: false,
                        throws: None,
                    });
                    self.sigs.insert(d, Signature::Let(t));
                }
            }
            DeclKind::TypeAlias { name, generics, ty } => {
                let mut sctx = Sctx::new(mid);
                let params = self.bind_generics(&mut sctx, generics);
                let body = self.lower_type(*ty, &mut sctx);
                if let Some(&d) = self.type_def.get(&(mid, *name)) {
                    let var_ids: Vec<TyVarId> = params.iter().map(|g| g.var).collect();
                    self.aliases.insert(d, (var_ids, body.clone()));
                    self.sigs.insert(d, Signature::Alias { params, body });
                }
            }
            DeclKind::Record {
                name,
                generics,
                body,
            } => {
                let mut sctx = Sctx::new(mid);
                let params = self.bind_generics(&mut sctx, generics);
                let fields = self.lower_record_fields(*body, &mut sctx);
                if let Some(&d) = self.type_def.get(&(mid, *name)) {
                    self.sigs.insert(d, Signature::Record { params, fields });
                }
            }
            DeclKind::Enum {
                name,
                generics,
                variants,
            } => {
                let head = self.type_def.get(&(mid, *name)).copied();
                let mut sctx = Sctx::new(mid);
                let params = self.bind_generics(&mut sctx, generics);
                let mut vs = Vec::new();
                for v in variants {
                    let tys = self.lower_variant_payload(&v.payload, &mut sctx);
                    vs.push((v.name, tys.clone()));
                    // Register the constructor's function signature.
                    if let (Some(hd), Some(cd)) =
                        (head, self.value_def.get(&(mid, v.name)).copied())
                    {
                        let ret = Ty::ctor(hd, params.iter().map(|g| Ty::Var(g.var)).collect());
                        self.sigs.insert(
                            cd,
                            Signature::Ctor(FnSig {
                                generics: params.clone(),
                                params: tys,
                                ret,
                                throws: None,
                                is_async: false,
                            }),
                        );
                    }
                }
                if let Some(d) = head {
                    self.sigs.insert(
                        d,
                        Signature::Enum {
                            params,
                            variants: vs,
                        },
                    );
                }
            }
            DeclKind::Trait {
                name,
                generics,
                items,
            } => {
                let sig = self.lower_trait(mid, generics, items);
                if let Some(&d) = self.type_def.get(&(mid, *name)) {
                    // Default-method bodies are checked like impl methods.
                    for (ast_item, sig_item) in items.iter().zip(sig.items.iter()) {
                        if let Some(body) = ast_item.default {
                            let params = param_pairs(&ast_item.params, &sig_item.sig.params);
                            self.body_jobs.push(BodyJob {
                                mid,
                                target: JobTarget::Method {
                                    trait_def: d,
                                    head: d,
                                    method: sig_item.name,
                                },
                                params,
                                generics: sig_item.sig.generics.clone(),
                                ret: sig_item.sig.ret.clone(),
                                body,
                                is_async: sig_item.sig.is_async,
                                throws: sig_item.sig.throws.clone(),
                            });
                        }
                    }
                    self.trait_params.insert(d, sig.params.clone());
                    self.sigs.insert(d, Signature::Trait(sig));
                }
            }
            DeclKind::Foreign(fd) => self.lower_foreign(mid, fd),
            // Impls / derives are handled in the coherence pass; module blocks,
            // re-exports, fixity, derive carry no lowerable signature here.
            _ => {}
        }
    }

    fn fn_def(&self, mid: ModuleId, name: MethodName) -> Option<DefId> {
        match name {
            MethodName::Ident(s) => self.value_def.get(&(mid, s)).copied(),
            MethodName::Pure => None,
        }
    }

    /// Bind a list of first-order generic params, returning their info.
    fn bind_generics(&mut self, sctx: &mut Sctx, generics: &[GenericParam]) -> Vec<GenericInfo> {
        let mut out = Vec::new();
        for g in generics {
            let v = sctx.fresh();
            sctx.generics.insert(g.name, GenKind::Var(v));
            out.push(GenericInfo {
                name: g.name,
                var: v,
                bounds: self.resolve_bounds(sctx.mid, &g.bounds),
            });
        }
        out
    }

    fn resolve_bounds(&self, mid: ModuleId, bounds: &[Symbol]) -> Vec<DefId> {
        bounds
            .iter()
            .filter_map(|b| self.resolve_trait_name(mid, *b))
            .collect()
    }

    /// Resolve a trait name to its `DefId` via the module scope or the curated
    /// std traits.
    fn resolve_trait_name(&self, mid: ModuleId, name: Symbol) -> Option<DefId> {
        if let Some(Res::Def(d)) = self.analysis.resolved.scopes[mid.0 as usize]
            .types
            .get(&name)
            .copied()
        {
            return Some(d);
        }
        self.curated.get(&name).copied()
    }

    fn lower_fn(&mut self, mid: ModuleId, f: &FnDecl) -> FnSig {
        self.lower_fn_in(mid, f, &[])
    }

    /// Lower a function signature, with `outer` generics (e.g. the enclosing
    /// `impl<…>` parameters) additionally in scope. The returned `generics` list
    /// is the function's *own* generics; `outer` names resolve to variables but
    /// are not repeated in the list.
    fn lower_fn_in(&mut self, mid: ModuleId, f: &FnDecl, outer: &[GenericParam]) -> FnSig {
        let mut sctx = Sctx::new(mid);
        let _ = self.bind_generics(&mut sctx, outer);
        let generics = self.bind_generics(&mut sctx, &f.generics);
        let params = f
            .params
            .iter()
            .map(|p| self.lower_type(p.ty, &mut sctx))
            .collect();
        let ret = self.lower_type(f.ret, &mut sctx);
        let throws = f.throws.map(|t| self.lower_type(t, &mut sctx));
        FnSig {
            generics,
            params,
            ret,
            throws,
            is_async: f.is_async,
        }
    }

    fn lower_foreign(&mut self, mid: ModuleId, fd: &ForeignDecl) {
        match fd {
            ForeignDecl::Fn {
                is_async,
                name,
                generics,
                params,
                ret,
                throws,
            } => {
                let mut sctx = Sctx::new(mid);
                let gs = self.bind_generics(&mut sctx, generics);
                let ps = params
                    .iter()
                    .map(|p| self.lower_type(p.ty, &mut sctx))
                    .collect();
                let r = self.lower_type(*ret, &mut sctx);
                let th = throws.map(|t| self.lower_type(t, &mut sctx));
                if let Some(&d) = self.value_def.get(&(mid, *name)) {
                    self.sigs.insert(
                        d,
                        Signature::Fn(FnSig {
                            generics: gs,
                            params: ps,
                            ret: r,
                            throws: th,
                            is_async: *is_async,
                        }),
                    );
                }
            }
            ForeignDecl::Let { name, ty } => {
                let mut sctx = Sctx::new(mid);
                let t = self.lower_type(*ty, &mut sctx);
                if let Some(&d) = self.value_def.get(&(mid, *name)) {
                    self.sigs.insert(d, Signature::Let(t));
                }
            }
            ForeignDecl::Type { name, generics } => {
                let mut sctx = Sctx::new(mid);
                let params = self.bind_generics(&mut sctx, generics);
                if let Some(&d) = self.type_def.get(&(mid, *name)) {
                    self.sigs.insert(d, Signature::ForeignType { params });
                }
            }
        }
    }

    fn lower_trait(
        &mut self,
        mid: ModuleId,
        generics: &[TraitGenericParam],
        items: &[TraitItem],
    ) -> TraitSig {
        let mut sctx = Sctx::new(mid);
        let mut params = Vec::new();
        let mut next_ctor = 0u32;
        for g in generics {
            if g.holes > 0 {
                // A constructor parameter (`M<_>`). No trait bounds allowed.
                if !g.bounds.is_empty() {
                    self.emit(
                        ErrCode::KindBound,
                        g.span,
                        format!(
                            "constructor parameter `{}` may not carry a trait bound",
                            self.sym(g.name)
                        ),
                    );
                }
                let cid = CtorParamId(next_ctor);
                next_ctor += 1;
                sctx.generics.insert(g.name, GenKind::Ctor(cid, g.holes));
                params.push(TraitParam {
                    name: g.name,
                    kind: Kind::Ctor(g.holes),
                    var: None,
                    ctor: Some(cid),
                });
            } else {
                let v = sctx.fresh();
                sctx.generics.insert(g.name, GenKind::Var(v));
                params.push(TraitParam {
                    name: g.name,
                    kind: Kind::Type,
                    var: Some(v),
                    ctor: None,
                });
            }
        }
        let mut item_sigs = Vec::new();
        for it in items {
            // Item generics extend the trait-head environment.
            let saved = sctx.generics.clone();
            let gs = self.bind_generics(&mut sctx, &it.generics);
            let ps = it
                .params
                .iter()
                .map(|p| self.lower_type(p.ty, &mut sctx))
                .collect();
            let ret = self.lower_type(it.ret, &mut sctx);
            let throws = it.throws.map(|t| self.lower_type(t, &mut sctx));
            let name = method_sym(it.name, self.interner);
            item_sigs.push(TraitItemSig {
                name,
                sig: FnSig {
                    generics: gs,
                    params: ps,
                    ret,
                    throws,
                    is_async: false,
                },
                has_default: it.default.is_some(),
            });
            sctx.generics = saved;
        }
        TraitSig {
            params,
            items: item_sigs,
        }
    }

    fn lower_record_fields(&mut self, body: TypeId, sctx: &mut Sctx) -> Vec<(Symbol, Ty)> {
        let ast = self.analysis.graph.ast_of(sctx.mid);
        if let TypeKind::Record { fields, .. } = &ast.type_(body).kind {
            let fields = fields.clone();
            let mut out: Vec<(Symbol, Ty)> = fields
                .iter()
                .map(|f| (f.name, self.lower_type(f.ty, sctx)))
                .collect();
            out.sort_by(|a, b| self.interner.resolve(a.0).cmp(&self.interner.resolve(b.0)));
            out
        } else {
            Vec::new()
        }
    }

    fn lower_variant_payload(&mut self, payload: &VariantPayload, sctx: &mut Sctx) -> Vec<Ty> {
        match payload {
            VariantPayload::None => Vec::new(),
            VariantPayload::Tuple(tys) => tys.iter().map(|t| self.lower_type(*t, sctx)).collect(),
            VariantPayload::Record(r) => vec![self.lower_record_ty(*r, sctx)],
        }
    }

    // ---- the core type lowering ----------------------------------------

    fn lower_type(&mut self, id: TypeId, sctx: &mut Sctx) -> Ty {
        let ast = self.analysis.graph.ast_of(sctx.mid);
        let node = ast.type_(id).clone();
        match node.kind {
            TypeKind::Fn {
                params,
                ret,
                throws,
            } => {
                let ps = params.iter().map(|p| self.lower_type(*p, sctx)).collect();
                let r = Box::new(self.lower_type(ret, sctx));
                let th = throws.map(|t| Box::new(self.lower_type(t, sctx)));
                Ty::Fn {
                    params: ps,
                    ret: r,
                    throws: th,
                }
            }
            TypeKind::App { head, args } => {
                let hr = self.resolve_head(sctx, &head);
                let arg_tys: Vec<Ty> = args.iter().map(|a| self.lower_type(*a, sctx)).collect();
                self.apply_head(hr, arg_tys, node.span)
            }
            TypeKind::Record { .. } => self.lower_record_ty(id, sctx),
            TypeKind::Tuple(elems) => {
                Ty::Tuple(elems.iter().map(|e| self.lower_type(*e, sctx)).collect())
            }
            TypeKind::Var(s) => Ty::Var(sctx.var_for(s)),
            TypeKind::Error => Ty::Error,
        }
    }

    fn lower_record_ty(&mut self, id: TypeId, sctx: &mut Sctx) -> Ty {
        let ast = self.analysis.graph.ast_of(sctx.mid);
        let (fields, row_tail) = match &ast.type_(id).kind {
            TypeKind::Record { fields, row_tail } => (fields.clone(), *row_tail),
            _ => return Ty::Error,
        };
        let mut out: Vec<(Symbol, Ty)> = fields
            .iter()
            .map(|f| (f.name, self.lower_type(f.ty, sctx)))
            .collect();
        out.sort_by(|a, b| self.interner.resolve(a.0).cmp(&self.interner.resolve(b.0)));
        let row = row_tail.map(|r| sctx.var_for(r));
        Ty::Record { fields: out, row }
    }

    /// Resolve a type-application head to a nominal DefId, a generic variable,
    /// or a trait constructor parameter.
    fn resolve_head(&self, sctx: &Sctx, head: &[PathSeg]) -> HeadRes {
        let first = head[0].name;
        if head.len() > 1 {
            // Qualified `P.Name`: look the member up in the namespaced module.
            if let Some(&target) = self.analysis.resolved.scopes[sctx.mid.0 as usize]
                .namespaces
                .get(&first)
            {
                let member = head[1].name;
                if let Some(&d) = self.type_def.get(&(target, member)) {
                    return HeadRes::Nominal(d);
                }
            }
            return HeadRes::Error;
        }
        // Single segment: generic param, scope type, or prelude.
        if let Some(gk) = sctx.generics.get(&first) {
            return match *gk {
                GenKind::Var(v) => HeadRes::Var(v),
                GenKind::Ctor(c, holes) => HeadRes::CtorParam(c, holes),
            };
        }
        match self.analysis.resolved.scopes[sctx.mid.0 as usize]
            .types
            .get(&first)
            .copied()
        {
            Some(Res::Def(d)) => HeadRes::Nominal(d),
            Some(Res::Error) => HeadRes::Error,
            _ => {
                if let Some(&d) = self.prelude.get(&first) {
                    HeadRes::Nominal(d)
                } else {
                    HeadRes::Error
                }
            }
        }
    }

    /// Apply a resolved head to `args`, running the kind check and building the
    /// resulting [`Ty`].
    fn apply_head(&mut self, hr: HeadRes, args: Vec<Ty>, span: Span) -> Ty {
        match hr {
            HeadRes::Nominal(d) => {
                self.check_kind(d, args.len(), span);
                Ty::Ctor { head: d, args }
            }
            HeadRes::Var(v) => {
                if !args.is_empty() {
                    // A first-order generic applied to arguments (arity 0).
                    self.emit(
                        ErrCode::KindArity,
                        span,
                        format!(
                            "type parameter `t{}` takes no type arguments (kind `Type`), but {} given",
                            v.0,
                            args.len()
                        ),
                    );
                }
                Ty::Var(v)
            }
            HeadRes::CtorParam(c, holes) => {
                if args.is_empty() && holes > 0 {
                    self.emit(
                        ErrCode::KindUnapplied,
                        span,
                        format!(
                            "constructor parameter must be applied to {holes} argument(s); it cannot be used bare"
                        ),
                    );
                } else if args.len() as u32 != holes {
                    self.emit(
                        ErrCode::KindArity,
                        span,
                        format!(
                            "constructor parameter expects {holes} type argument(s), but {} given",
                            args.len()
                        ),
                    );
                }
                Ty::CtorParam { param: c, args }
            }
            HeadRes::Error => Ty::Error,
        }
    }

    /// Kind-check a nominal application: `E-KIND-UNAPPLIED` (a constructor used
    /// bare where a type is expected) and `E-KIND-ARITY` (wrong argument count).
    fn check_kind(&mut self, head: DefId, nargs: usize, span: Span) {
        let arity = self.kinds.get(&head).map(|k| k.arity()).unwrap_or(0);
        let name = self.head_name(head);
        if nargs == 0 && arity > 0 {
            self.emit(
                ErrCode::KindUnapplied,
                span,
                format!(
                    "`{name}` is a type constructor of kind `{}` and must be applied to {arity} argument(s)",
                    Kind::Ctor(arity)
                ),
            );
        } else if nargs != arity as usize {
            self.emit(
                ErrCode::KindArity,
                span,
                format!("`{name}` expects {arity} type argument(s), but {nargs} given"),
            );
        }
    }

    // ---- alias head expansion ------------------------------------------

    /// Expand the top-level alias head of `head` (repeatedly) until a non-alias
    /// constructor is reached, following alias bodies. Cycle-guarded. Returns
    /// the final head `DefId` (the coherence key).
    fn expand_alias_head(&self, head: DefId) -> DefId {
        let mut cur = head;
        let mut seen = HashSet::new();
        while seen.insert(cur) {
            match self.aliases.get(&cur) {
                Some((_, Ty::Ctor { head: h, .. })) => cur = *h,
                _ => return cur,
            }
        }
        cur
    }

    // ================================================================
    // Coherence
    // ================================================================

    fn check_coherence(&mut self) {
        for mi in 0..self.analysis.graph.modules.len() {
            let mid = ModuleId(mi as u32);
            let decls = self.analysis.graph.modules[mi].decls.clone();
            for id in decls {
                let ast = self.analysis.graph.ast_of(mid);
                let decl = ast.decl(id).clone();
                match &decl.kind {
                    DeclKind::Impl {
                        generics,
                        trait_name,
                        target,
                        items,
                    } => self.check_impl(mid, &decl, generics, *trait_name, target, items),
                    DeclKind::Derive {
                        trait_name,
                        ty_name,
                    } => self.check_derive(mid, &decl, *trait_name, *ty_name),
                    _ => {}
                }
            }
        }
    }

    fn check_impl(
        &mut self,
        mid: ModuleId,
        decl: &Decl,
        generics: &[GenericParam],
        trait_name: Symbol,
        target: &ImplTarget,
        items: &[FnDecl],
    ) {
        if decl.exported {
            self.emit(
                ErrCode::CoherenceDup,
                decl.span,
                "`export impl` is not allowed — impl visibility is derived from its trait/head type"
                    .to_string(),
            );
        }
        let Some(trait_def) = self.resolve_trait_name(mid, trait_name) else {
            return; // unresolved trait — M3 would have flagged the name
        };

        // Resolve the target head constructor (raw), then its coherence key.
        let raw_head = match self.resolve_head(
            &Sctx::new(mid),
            &[PathSeg {
                name: target.head,
                span: target.span,
            }],
        ) {
            HeadRes::Nominal(d) => d,
            _ => return,
        };
        let key_head = self.expand_alias_head(raw_head);

        // Impl-head hole count vs the trait's constructor-parameter arity.
        let hole_count = target
            .args
            .iter()
            .filter(|a| matches!(a, ImplArg::Hole))
            .count() as u32;
        let trait_arity = self
            .trait_params
            .get(&trait_def)
            .and_then(|ps| ps.first())
            .map(|p| p.kind.arity())
            .unwrap_or(0);
        if hole_count != trait_arity {
            self.emit(
                ErrCode::KindArity,
                decl.span,
                format!(
                    "impl of `{}` expects {trait_arity} constructor hole(s) in its head, but {hole_count} written",
                    self.head_name(trait_def)
                ),
            );
        }

        // Orphan rule: the impl must live in the trait's or the head's module.
        self.check_orphan(mid, decl.span, trait_def, key_head, false);

        // Lower the impl's method signatures (impl-level generics in scope).
        let mut methods = Vec::new();
        for f in items {
            let sig = self.lower_fn_in(mid, f, generics);
            methods.push((method_sym(f.name, self.interner), sig));
        }

        // Item conformance (names, and — for first-order traits — signatures).
        self.check_impl_items(mid, decl.span, trait_def, target, generics, &methods);
        // HKT (constructor-parameter trait) item-signature conformance.
        self.check_hkt_conformance(mid, decl.span, trait_def, target, generics, &methods);

        // Collect a body-check job for every impl method.
        for (f, (mname, sig)) in items.iter().zip(methods.iter()) {
            let params = param_pairs(&f.params, &sig.params);
            self.body_jobs.push(BodyJob {
                mid,
                target: JobTarget::Method {
                    trait_def,
                    head: key_head,
                    method: *mname,
                },
                params,
                generics: sig.generics.clone(),
                ret: sig.ret.clone(),
                body: f.body,
                is_async: sig.is_async,
                throws: sig.throws.clone(),
            });
        }

        self.insert_instance(
            (trait_def, key_head),
            InstanceRow {
                trait_def,
                head: key_head,
                module: mid,
                is_derive: false,
                span: decl.span,
                methods,
                hole_count,
            },
        );
    }

    fn check_derive(&mut self, mid: ModuleId, decl: &Decl, trait_name: Symbol, ty_name: Symbol) {
        if decl.exported {
            self.emit(
                ErrCode::CoherenceDup,
                decl.span,
                "`export derive` is not allowed — a derived impl's visibility is derived"
                    .to_string(),
            );
        }
        // The trait must be in the curated derivable set.
        let derivable = ["Eq", "Ord", "Show", "Hash", "Encode", "Decode"];
        let tname = self.sym(trait_name);
        if !derivable.contains(&tname.as_str()) {
            self.emit(
                ErrCode::DeriveUnsupported,
                decl.span,
                format!("trait `{tname}` is not derivable (derivable: Eq, Ord, Show, Hash, Encode, Decode)"),
            );
            return;
        }
        let Some(trait_def) = self.curated.get(&trait_name).copied() else {
            return;
        };
        // The type must be defined in THIS module (needs full structure).
        let ty_def = self.analysis.resolved.scopes[mid.0 as usize]
            .types
            .get(&ty_name)
            .copied();
        let head = match ty_def {
            Some(Res::Def(d)) if self.module_of.get(&d) == Some(&mid) => d,
            _ => {
                self.emit(
                    ErrCode::DeriveOrphan,
                    decl.span,
                    format!(
                        "`derive impl {tname}<{}>` must appear in the module defining `{}`",
                        self.sym(ty_name),
                        self.sym(ty_name)
                    ),
                );
                return;
            }
        };
        let key_head = self.expand_alias_head(head);
        // NOTE (M6 hook): E-DERIVE-FIELD (a field/payload type lacking the
        // needed instance) is NOT checked here — it needs per-field instance
        // resolution over the (curated) std codec instances, which slice A does
        // not build. The coherence row is still recorded.
        self.insert_instance(
            (trait_def, key_head),
            InstanceRow {
                trait_def,
                head: key_head,
                module: mid,
                is_derive: true,
                span: decl.span,
                methods: Vec::new(),
                hole_count: 0,
            },
        );
    }

    fn check_orphan(
        &mut self,
        mid: ModuleId,
        span: Span,
        trait_def: DefId,
        head: DefId,
        _is_derive: bool,
    ) {
        let trait_mod = self.module_of.get(&trait_def).copied();
        let head_mod = self.module_of.get(&head).copied();
        let ok = trait_mod == Some(mid) || head_mod == Some(mid);
        if !ok {
            // No dedicated impl-orphan code exists; the coherence family
            // (E-COHERENCE-DUP) is the documented catch-all for instance-rule
            // violations the spec leaves un-coded.
            self.emit(
                ErrCode::CoherenceDup,
                span,
                format!(
                    "orphan impl: `impl {}<{}>` must live in the module defining the trait or the head type",
                    self.head_name(trait_def),
                    self.head_name(head)
                ),
            );
        }
    }

    /// Check the impl provides exactly the trait's items, with matching
    /// signatures for first-order traits (constructor-parameter traits get a
    /// name+arity check only — full HKT substitution is deferred to slice B).
    fn check_impl_items(
        &mut self,
        mid: ModuleId,
        span: Span,
        trait_def: DefId,
        target: &ImplTarget,
        impl_generics: &[GenericParam],
        methods: &[(Symbol, FnSig)],
    ) {
        let Some(Signature::Trait(tsig)) = self.sigs.get(&trait_def).cloned() else {
            return;
        };
        let trait_name = self.head_name(trait_def);

        // Missing / extra items.
        for it in &tsig.items {
            if it.has_default {
                continue; // a defaulted method may be omitted
            }
            if !methods.iter().any(|(n, _)| *n == it.name) {
                self.emit(
                    ErrCode::CoherenceDup,
                    span,
                    format!(
                        "impl of `{trait_name}` is missing method `{}`",
                        self.sym(it.name)
                    ),
                );
            }
        }
        for (n, _) in methods {
            if !tsig.items.iter().any(|it| it.name == *n) {
                self.emit(
                    ErrCode::CoherenceDup,
                    span,
                    format!(
                        "impl of `{trait_name}` provides `{}`, which is not a method of the trait",
                        self.sym(*n)
                    ),
                );
            }
        }

        // Signature matching — first-order traits only.
        let first_order = tsig
            .params
            .first()
            .map(|p| p.var.is_some())
            .unwrap_or(false);
        if !first_order {
            return;
        }
        let Some(param_var) = tsig.params.first().and_then(|p| p.var) else {
            return;
        };
        // Build the concrete target type `Head<impl-generics…>`.
        let target_ty = self.lower_impl_target(mid, target, impl_generics);

        for it in &tsig.items {
            let Some((_, impl_sig)) = methods.iter().find(|(n, _)| *n == it.name) else {
                continue;
            };
            // Generic-parameter arity must agree before pairing.
            if it.sig.generics.len() != impl_sig.generics.len() {
                self.emit(
                    ErrCode::CoherenceDup,
                    span,
                    format!(
                        "impl method `{}` has {} generic parameter(s), but `{trait_name}` declares {}",
                        self.sym(it.name),
                        impl_sig.generics.len(),
                        it.sig.generics.len()
                    ),
                );
                continue;
            }
            // Pair trait-method generic `i` with impl-method generic `i` as the
            // SAME rigid skolem constant (a reserved-`DefId` ctor that unifies
            // only with itself). Without this the two sides' generics are
            // independent flexible vars, so a swapped return (`->A` vs `->B`) or
            // permuted parameters would unify away and pass.
            let (tmap, imap) = skolem_pair(&it.sig.generics, &impl_sig.generics);
            let expected = subst_vars_map(
                &subst_var(&fn_sig_ty(&it.sig), param_var, &target_ty),
                &tmap,
            );
            let found = subst_vars_map(&fn_sig_ty(impl_sig), &imap);
            let mut u = Unifier::new(fresh_seed(&expected, &found));
            if u.unify(&expected, &found).is_err() {
                self.emit(
                    ErrCode::CoherenceDup,
                    span,
                    format!(
                        "impl method `{}` does not match the signature declared by `{trait_name}`",
                        self.sym(it.name)
                    ),
                );
            }
        }
    }

    /// Lower an impl target `Head<Arg…>` to a `Ty` (holes become fresh vars).
    fn lower_impl_target(
        &mut self,
        mid: ModuleId,
        target: &ImplTarget,
        impl_generics: &[GenericParam],
    ) -> Ty {
        let mut sctx = Sctx::new(mid);
        let _ = self.bind_generics(&mut sctx, impl_generics);
        let head = match self.resolve_head(
            &sctx,
            &[PathSeg {
                name: target.head,
                span: target.span,
            }],
        ) {
            HeadRes::Nominal(d) => d,
            _ => return Ty::Error,
        };
        let args = target
            .args
            .iter()
            .map(|a| match a {
                ImplArg::Hole => Ty::Var(sctx.fresh()),
                ImplArg::Type(t) => self.lower_type(*t, &mut sctx),
            })
            .collect();
        Ty::Ctor { head, args }
    }

    fn insert_instance(&mut self, key: (DefId, DefId), row: InstanceRow) {
        if let Some(prev) = self.instances.get(&key) {
            let a = if row.is_derive { "derive" } else { "impl" };
            let b = if prev.is_derive { "derive" } else { "impl" };
            self.emit(
                ErrCode::CoherenceDup,
                row.span,
                format!(
                    "duplicate instance `{}<{}>`: this {a} collides with an existing {b} (one instance per (trait, head) program-wide)",
                    self.head_name(row.trait_def),
                    self.head_name(row.head)
                ),
            );
            return;
        }
        self.instances.insert(key, row);
    }

    /// Constructor-parameter (HKT) trait item conformance: substitute the impl
    /// target's head (with its holes filled) into each trait item's signature
    /// and unify against the impl method's signature. Slice A handled only the
    /// first-order case; this completes the Monad-style case.
    fn check_hkt_conformance(
        &mut self,
        mid: ModuleId,
        span: Span,
        trait_def: DefId,
        target: &ImplTarget,
        impl_generics: &[GenericParam],
        methods: &[(Symbol, FnSig)],
    ) {
        const HOLE_BASE: u32 = 1_000_000;

        let Some(Signature::Trait(tsig)) = self.sigs.get(&trait_def).cloned() else {
            return;
        };
        let Some(param0) = tsig.params.first() else {
            return;
        };
        let Some(ctor_id) = param0.ctor else {
            return; // first-order trait — handled elsewhere
        };

        // Build the impl-target template `Head<…>` with holes as marker vars.
        let mut sctx = Sctx::new(mid);
        let _ = self.bind_generics(&mut sctx, impl_generics);
        let head = match self.resolve_head(
            &sctx,
            &[PathSeg {
                name: target.head,
                span: target.span,
            }],
        ) {
            HeadRes::Nominal(d) => d,
            _ => return,
        };
        let mut hole_vars = Vec::new();
        let mut targs = Vec::new();
        let mut hole_i = 0u32;
        for a in &target.args {
            match a {
                ImplArg::Hole => {
                    let hv = TyVarId(HOLE_BASE + hole_i);
                    hole_i += 1;
                    hole_vars.push(hv);
                    targs.push(Ty::Var(hv));
                }
                ImplArg::Type(t) => targs.push(self.lower_type(*t, &mut sctx)),
            }
        }
        let template = Ty::Ctor { head, args: targs };

        for it in &tsig.items {
            let Some((_, impl_sig)) = methods.iter().find(|(n, _)| *n == it.name) else {
                continue; // missing item already diagnosed
            };
            // Generic-parameter arity must agree before pairing.
            if it.sig.generics.len() != impl_sig.generics.len() {
                self.emit(
                    ErrCode::CoherenceDup,
                    span,
                    format!(
                        "impl method `{}` has {} generic parameter(s), but `{}` declares {}",
                        self.sym(it.name),
                        impl_sig.generics.len(),
                        self.head_name(trait_def),
                        it.sig.generics.len()
                    ),
                );
                continue;
            }
            // Skolemize the paired method generics (same rigid constant per
            // index on both sides), then plug the trait item's constructor
            // parameter `M<Y…>` with the impl target's head template. The impl
            // generics and hole vars stay flexible so they still bind.
            let (tmap, imap) = skolem_pair(&it.sig.generics, &impl_sig.generics);
            let item_ty = subst_vars_map(&fn_sig_ty(&it.sig), &tmap);
            let expected = subst_ctor_param(&item_ty, ctor_id, &template, &hole_vars);
            let found = subst_vars_map(&fn_sig_ty(impl_sig), &imap);
            let mut u = Unifier::new(HOLE_BASE + 1_000_000);
            if u.unify(&expected, &found).is_err() {
                self.emit(
                    ErrCode::CoherenceDup,
                    span,
                    format!(
                        "impl method `{}` does not match the signature declared by `{}`",
                        self.sym(it.name),
                        self.head_name(trait_def)
                    ),
                );
            }
        }
    }

    // ---- fixity / reassociation ----------------------------------------

    /// Build a per-module fixity environment from (1) the auto-imported prelude
    /// (`infixl 1 applyTo as |>`), (2) the module's own `FixityDecl`s, and
    /// (3) exported `FixityDecl`s of the modules it imports. Local declarations
    /// win over imported ones, which win over the prelude.
    fn fixity_env(&self, mid: ModuleId) -> flint_syntax::fixity::FixityEnv {
        use flint_syntax::fixity::{Assoc, FixityEnv, OpInfo};
        let mut env: FixityEnv = HashMap::new();
        // (3) imported modules' exported fixity decls (lowest priority).
        let file = self.analysis.graph.file_of(mid);
        for imp in &file.imports {
            let path = imp
                .path
                .iter()
                .map(|s| self.sym(s.name))
                .collect::<Vec<_>>()
                .join(".");
            if let Some(&target) = self.analysis.graph.by_path.get(&path) {
                self.collect_fixity(target, true, &mut env);
            }
        }
        // (1) prelude `|>` (overridable by an import or a local decl below only
        // if they redefine `|>`, which no std module does).
        env.entry(self.intern("|>")).or_insert(OpInfo {
            assoc: Assoc::Left,
            prec: 1,
            function: self.intern("applyTo"),
        });
        // (2) this module's own fixity decls (highest priority).
        self.collect_fixity(mid, false, &mut env);
        env
    }

    /// Insert `mid`'s `FixityDecl`s into `env`. When `exported_only`, skip
    /// non-exported declarations (used for imported modules). Local declarations
    /// overwrite; imported ones use `or_insert` so locals/prelude are not lost.
    fn collect_fixity(
        &self,
        mid: ModuleId,
        exported_only: bool,
        env: &mut flint_syntax::fixity::FixityEnv,
    ) {
        use flint_syntax::fixity::{Assoc, OpInfo};
        let ast = self.analysis.graph.ast_of(mid);
        for id in self.analysis.graph.modules[mid.0 as usize].decls.clone() {
            let decl = ast.decl(id);
            if let DeclKind::Fixity {
                assoc,
                prec,
                function,
                op,
            } = &decl.kind
            {
                if exported_only && !decl.exported {
                    continue;
                }
                let a = match assoc {
                    FixityAssoc::Left => Assoc::Left,
                    FixityAssoc::Right => Assoc::Right,
                    FixityAssoc::None => Assoc::None,
                };
                let p = self.sym(*prec).parse::<u8>().unwrap_or(0);
                let info = OpInfo {
                    assoc: a,
                    prec: p,
                    function: *function,
                };
                if exported_only {
                    env.entry(*op).or_insert(info);
                } else {
                    env.insert(*op, info);
                }
            }
        }
    }

    /// Clone each module's AST and run the M2 fixity reassociation over it with
    /// that module's fixity environment, returning the per-module rewritten ASTs
    /// and the merged (de-duplicated) `E-OP-*` diagnostics. Modules sharing a
    /// file arena reassociate independent clones; identical diagnostics from the
    /// shared regions are de-duplicated by `(code, span)`.
    fn build_reassociated(&self) -> (HashMap<ModuleId, Ast>, Vec<Diagnostic>) {
        let mut out = HashMap::new();
        let mut diags = Vec::new();
        let mut seen: HashSet<(ErrCode, u32, u32)> = HashSet::new();
        for mi in 0..self.analysis.graph.modules.len() {
            let mid = ModuleId(mi as u32);
            let env = self.fixity_env(mid);
            let mut ast = self.analysis.graph.ast_of(mid).clone();
            for d in flint_syntax::fixity::reassociate(&mut ast, &env) {
                if seen.insert((d.code, d.primary.start, d.primary.end)) {
                    diags.push(d);
                }
            }
            out.insert(mid, ast);
        }
        (out, diags)
    }

    // ---- body checking (slice B) ---------------------------------------

    /// Run the slice-B body checker over every collected [`BodyJob`], returning
    /// the merged body diagnostics and the typed HIR.
    fn check_bodies(
        &self,
        names: &BTreeMap<DefId, String>,
        reassoc: &HashMap<ModuleId, Ast>,
    ) -> (Vec<Diagnostic>, crate::hir::TypedProject) {
        use crate::body::{BodyChecker, BodyCx};

        // UFCS / method-resolution indices.
        let mut fns_by_name: HashMap<Symbol, Vec<DefId>> = HashMap::new();
        let mut module_def: HashMap<ModuleId, DefId> = HashMap::new();
        for (i, d) in self.analysis.resolved.defs.iter().enumerate() {
            let id = DefId(i as u32);
            if matches!(d.kind, DefKind::Module) {
                module_def.entry(d.module).or_insert(id);
            }
            if matches!(self.sigs.get(&id), Some(Signature::Fn(_))) {
                fns_by_name.entry(d.name).or_default().push(id);
            }
        }
        let mut methods_by_name: HashMap<Symbol, Vec<(DefId, usize)>> = HashMap::new();
        for (id, sig) in &self.sigs {
            if let Signature::Trait(tsig) = sig {
                for (idx, it) in tsig.items.iter().enumerate() {
                    methods_by_name.entry(it.name).or_default().push((*id, idx));
                }
            }
        }

        let cx = BodyCx {
            analysis: self.analysis,
            interner: self.interner,
            sigs: &self.sigs,
            instances: &self.instances,
            prelude: &self.prelude,
            prelude_values: &self.prelude_values,
            curated: &self.curated,
            aliases: &self.aliases,
            module_of: &self.module_of,
            names,
            fns_by_name,
            methods_by_name,
            module_def,
        };

        let mut diags = Vec::new();
        let mut typed = crate::hir::TypedProject::default();
        for job in &self.body_jobs {
            // Use the fixity-reassociated AST for this module (operator chains
            // rewritten to calls); every module has an entry.
            let ast = &reassoc[&job.mid];
            let res = BodyChecker::check_fn(
                &cx,
                job.mid,
                ast,
                &job.params,
                &job.generics,
                &job.ret,
                job.body,
                job.is_async,
                job.throws.clone(),
            );
            let n = res.diags.len();
            diags.extend(res.diags);
            match &job.target {
                JobTarget::Decl(d) => typed.decls.push(crate::hir::TypedDecl {
                    def: *d,
                    module: job.mid,
                    body_diags: n,
                    tables: res.tables,
                }),
                JobTarget::Method {
                    trait_def,
                    head,
                    method,
                } => typed.methods.push(crate::hir::TypedMethod {
                    module: job.mid,
                    trait_def: *trait_def,
                    head: *head,
                    method: *method,
                    body_diags: n,
                    tables: res.tables,
                }),
            }
        }
        (diags, typed)
    }

    // ---- diagnostics ---------------------------------------------------

    fn emit(&mut self, code: ErrCode, span: Span, msg: String) {
        self.diags.push(Diagnostic::new(code, span, msg));
    }
}

// ============================================================================
// Free helpers
// ============================================================================

/// Pair parameter names (from the AST) with their lowered types (from the
/// signature), truncating to the shorter of the two for safety.
fn param_pairs(params: &[Param], tys: &[Ty]) -> Vec<(Symbol, Ty)> {
    params
        .iter()
        .zip(tys.iter())
        .map(|(p, t)| (p.name, t.clone()))
        .collect()
}

/// A reserved `DefId` range for **skolem constants** — rigid, universally
/// quantified generic parameters materialised as nullary ctors during impl/trait
/// conformance. Their heads only unify with themselves, so paired trait/impl
/// generics (skolem `i` on both sides) must line up exactly. The base is far
/// above any real or synthetic head id, so there is no collision.
const SKOLEM_BASE: u32 = 0xF000_0000;

/// The skolem constant for generic index `i`: `Ty::ctor0(DefId(SKOLEM_BASE+i))`.
fn skolem_ty(i: usize) -> Ty {
    Ty::ctor0(DefId(SKOLEM_BASE + i as u32))
}

/// Build the paired substitutions mapping trait-method generic `i` and
/// impl-method generic `i` both to skolem constant `i` (callers pre-check that
/// the two generic lists have equal length).
fn skolem_pair(
    trait_gens: &[GenericInfo],
    impl_gens: &[GenericInfo],
) -> (HashMap<TyVarId, Ty>, HashMap<TyVarId, Ty>) {
    let mut tmap = HashMap::new();
    let mut imap = HashMap::new();
    for (i, (tg, ig)) in trait_gens.iter().zip(impl_gens.iter()).enumerate() {
        tmap.insert(tg.var, skolem_ty(i));
        imap.insert(ig.var, skolem_ty(i));
    }
    (tmap, imap)
}

/// Substitute a trait constructor parameter `M<Y…>` with the impl target's head
/// template, filling the template's hole variables with the `Y…` arguments.
fn subst_ctor_param(t: &Ty, cid: CtorParamId, template: &Ty, holes: &[TyVarId]) -> Ty {
    match t {
        Ty::CtorParam { param, args } if *param == cid => {
            let sub_args: Vec<Ty> = args
                .iter()
                .map(|a| subst_ctor_param(a, cid, template, holes))
                .collect();
            let map: HashMap<TyVarId, Ty> = holes.iter().copied().zip(sub_args).collect();
            subst_vars_map(template, &map)
        }
        Ty::CtorParam { param, args } => Ty::CtorParam {
            param: *param,
            args: args
                .iter()
                .map(|a| subst_ctor_param(a, cid, template, holes))
                .collect(),
        },
        Ty::Ctor { head, args } => Ty::Ctor {
            head: *head,
            args: args
                .iter()
                .map(|a| subst_ctor_param(a, cid, template, holes))
                .collect(),
        },
        Ty::Fn {
            params,
            ret,
            throws,
        } => Ty::Fn {
            params: params
                .iter()
                .map(|p| subst_ctor_param(p, cid, template, holes))
                .collect(),
            ret: Box::new(subst_ctor_param(ret, cid, template, holes)),
            throws: throws
                .as_ref()
                .map(|t| Box::new(subst_ctor_param(t, cid, template, holes))),
        },
        Ty::Tuple(es) => Ty::Tuple(
            es.iter()
                .map(|e| subst_ctor_param(e, cid, template, holes))
                .collect(),
        ),
        Ty::Record { fields, row } => Ty::Record {
            fields: fields
                .iter()
                .map(|(n, ft)| (*n, subst_ctor_param(ft, cid, template, holes)))
                .collect(),
            row: *row,
        },
        Ty::Var(_) | Ty::Error => t.clone(),
    }
}

/// Substitute variables per `map` throughout `t`.
fn subst_vars_map(t: &Ty, map: &HashMap<TyVarId, Ty>) -> Ty {
    match t {
        Ty::Var(v) => map.get(v).cloned().unwrap_or_else(|| t.clone()),
        Ty::Ctor { head, args } => Ty::Ctor {
            head: *head,
            args: args.iter().map(|a| subst_vars_map(a, map)).collect(),
        },
        Ty::CtorParam { param, args } => Ty::CtorParam {
            param: *param,
            args: args.iter().map(|a| subst_vars_map(a, map)).collect(),
        },
        Ty::Fn {
            params,
            ret,
            throws,
        } => Ty::Fn {
            params: params.iter().map(|p| subst_vars_map(p, map)).collect(),
            ret: Box::new(subst_vars_map(ret, map)),
            throws: throws.as_ref().map(|t| Box::new(subst_vars_map(t, map))),
        },
        Ty::Tuple(es) => Ty::Tuple(es.iter().map(|e| subst_vars_map(e, map)).collect()),
        Ty::Record { fields, row } => Ty::Record {
            fields: fields
                .iter()
                .map(|(n, ft)| (*n, subst_vars_map(ft, map)))
                .collect(),
            row: *row,
        },
        Ty::Error => Ty::Error,
    }
}

fn ctor_kind(n: usize) -> Kind {
    if n == 0 {
        Kind::Type
    } else {
        Kind::Ctor(n as u32)
    }
}

fn method_sym(name: MethodName, interner: &Interner) -> Symbol {
    match name {
        MethodName::Ident(s) => s,
        MethodName::Pure => interner.intern("pure"),
    }
}

/// A function signature as a single `Ty::Fn` (for unification).
fn fn_sig_ty(sig: &FnSig) -> Ty {
    Ty::Fn {
        params: sig.params.clone(),
        ret: Box::new(sig.ret.clone()),
        throws: sig.throws.clone().map(Box::new),
    }
}

/// Substitute every `Var(v)` in `t` with `repl`.
fn subst_var(t: &Ty, v: TyVarId, repl: &Ty) -> Ty {
    match t {
        Ty::Var(x) if *x == v => repl.clone(),
        Ty::Var(_) => t.clone(),
        Ty::Ctor { head, args } => Ty::Ctor {
            head: *head,
            args: args.iter().map(|a| subst_var(a, v, repl)).collect(),
        },
        Ty::CtorParam { param, args } => Ty::CtorParam {
            param: *param,
            args: args.iter().map(|a| subst_var(a, v, repl)).collect(),
        },
        Ty::Fn {
            params,
            ret,
            throws,
        } => Ty::Fn {
            params: params.iter().map(|p| subst_var(p, v, repl)).collect(),
            ret: Box::new(subst_var(ret, v, repl)),
            throws: throws.as_ref().map(|t| Box::new(subst_var(t, v, repl))),
        },
        Ty::Tuple(es) => Ty::Tuple(es.iter().map(|e| subst_var(e, v, repl)).collect()),
        Ty::Record { fields, row } => Ty::Record {
            fields: fields
                .iter()
                .map(|(n, ft)| (*n, subst_var(ft, v, repl)))
                .collect(),
            row: *row,
        },
        Ty::Error => Ty::Error,
    }
}

fn fresh_seed(a: &Ty, b: &Ty) -> u32 {
    let mut vs = Vec::new();
    a.free_vars(&mut vs);
    b.free_vars(&mut vs);
    vs.into_iter().map(|v| v.0 + 1).max().unwrap_or(0)
}

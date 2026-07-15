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

use flint_base::{DefId, Diagnostic, ErrCode, FileId, Interner, Span, Symbol};
use flint_syntax::ast::*;

use crate::api::Analysis;
use crate::graph::ModuleId;
use crate::resolve::{DefKind, Res};

use flint_types::ty::{CtorParamId, Kind, Ty, TyPrinter, TyVarId, Unifier};

/// The auto-imported prelude operators backed by std traits (grammar revision
/// 2026-07-08): glyph, associativity, precedence. Precedences mirror the std
/// `FixityDecl`s (std/Control.flint) and preserve the old grammar level order —
/// `++` (6) tighter than the comparisons (5), tighter than `==`/`!=` (4). See
/// [`Checker::fixity_env`]. `|>` is injected separately (it is a hole-marker
/// operator, not a built-in Binary).
const PRELUDE_OPS: &[(&str, flint_syntax::fixity::Assoc, u8)] = &[
    ("==", flint_syntax::fixity::Assoc::None, 4),
    ("!=", flint_syntax::fixity::Assoc::None, 4),
    ("<", flint_syntax::fixity::Assoc::None, 5),
    ("<=", flint_syntax::fixity::Assoc::None, 5),
    (">", flint_syntax::fixity::Assoc::None, 5),
    (">=", flint_syntax::fixity::Assoc::None, 5),
    ("++", flint_syntax::fixity::Assoc::Right, 6),
];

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
    /// The slice-B **body** diagnostics only, attributed to the module whose
    /// body produced each (duplicates entries of [`TypeInfo::diags`]). The M10
    /// driver caches these per module so a skipped body's diagnostics replay.
    pub body_diags: Vec<(ModuleId, Diagnostic)>,
    /// The typed HIR produced by slice-B body checking.
    pub typed: crate::hir::TypedProject,
    /// Per-module fixity-**reassociated** ASTs — the exact arenas the body
    /// checker walked, so their [`ExprId`]s line up with [`crate::hir::HirTables`]
    /// (M7 codegen consumes both). User-operator chains (`a |> f`) are already
    /// rewritten to `applyTo(a, f)` call trees here.
    pub reassociated: std::collections::HashMap<ModuleId, flint_syntax::ast::Ast>,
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
    /// Per-**argument-position** trait bounds the instance is conditional on:
    /// argument `i` of a concrete `Head<…>` must itself satisfy every trait in
    /// `auto_bounds[i]` for this row to apply (read back by
    /// `body::BodyChecker::has_instance`). A `derive` over `type Pair<A, B>`
    /// records the derived trait on every parameter — `derive impl Encode<Pair>`
    /// → `[[Encode], [Encode]]`, standing for the generated
    /// `impl<A: Encode, B: Encode> Encode<Pair<A, B>>`. A hand-written generic
    /// impl records its generics' declared bounds at the position each generic
    /// occupies in the head — `impl<A: Eq> Eq<Option<A>>` → `[[Eq]]`. Positions
    /// with no bound (`_` holes, concrete arguments, non-generic derived types)
    /// hold `[]`, i.e. add no constraint — so a nominal instance (`Monad`, a
    /// user trait) resolves unconditionally. (`docs/type-system-and-errors.md`
    /// derive §, grammar `DeriveDecl`.)
    pub auto_bounds: Vec<Vec<DefId>>,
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
    let empty = std::collections::BTreeSet::new();
    crate::api::on_big_stack(|| check_types_inner(analysis, interner, &empty))
}

/// Like [`check_types`], but *body* checking is skipped for the modules in
/// `skip_bodies` — the M10 incremental driver's work-skipping seam.
///
/// The language guarantees this is sound: per-declaration checking means a
/// body's verdict depends only on the module's own source and its imports'
/// *interfaces* (never their bodies), so a module whose incremental inputs are
/// unchanged has an unchanged body verdict — the driver replays its cached
/// diagnostics instead. Signature lowering, kinds, coherence, derives, and
/// fixity still run whole-program (they build the shared tables everything
/// consumes, and are cheap relative to bodies). Skipped modules contribute **no
/// typed HIR** — callers must not emit them (the driver reuses cached JS).
pub fn check_types_with_skip(
    analysis: &Analysis,
    interner: &Interner,
    skip_bodies: &std::collections::BTreeSet<ModuleId>,
) -> TypeInfo {
    crate::api::on_big_stack(|| check_types_inner(analysis, interner, skip_bodies))
}

fn check_types_inner(
    analysis: &Analysis,
    interner: &Interner,
    skip_bodies: &std::collections::BTreeSet<ModuleId>,
) -> TypeInfo {
    let mut ck = TypeCk::new(analysis, interner);
    ck.build_maps();
    ck.assign_builtins();
    ck.compute_kinds();
    ck.build_prelude();
    ck.lower_all();
    ck.check_coherence();
    // M6: with every coherence row (hand impls + derives) in place, discharge
    // each derive's per-field instance obligations (E-DERIVE-FIELD) and generate
    // its typed-HIR impl method(s).
    ck.finish_derives();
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
    // user-operator chain (`a |> f`) is a real `f(a)` call tree by the time the
    // body checker sees it. Its `E-OP-UNKNOWN` / `E-OP-ASSOC` /
    // `E-OP-RESERVED` / `E-OP-DUP` diagnostics are merged in here.
    let (reassoc, op_diags) = ck.build_reassociated();
    ck.diags.extend(op_diags);
    // Slice B: check every function/let/impl-method body (minus the driver's
    // skip set — see [`check_types_with_skip`]).
    let (body_diags, typed) = ck.check_bodies(&names, &reassoc, skip_bodies);
    ck.diags.extend(body_diags.iter().map(|(_, d)| d.clone()));
    ck.diags
        .sort_by(|a, b| crate::resolve::diag_sort_key(a).cmp(&crate::resolve::diag_sort_key(b)));
    TypeInfo {
        sigs: ck.sigs,
        kinds: ck.kinds,
        instances: ck.instances,
        names,
        diags: ck.diags,
        body_diags,
        typed,
        reassociated: reassoc,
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
    /// Standalone AST arenas holding compiler-generated derive method bodies.
    /// A [`BodyJob::gen_ast`] indexes this vector.
    derived_asts: Vec<Ast>,
    /// Derives awaiting their field check + code generation, collected during
    /// coherence and processed by [`TypeCk::finish_derives`] once every row
    /// exists.
    pending_derives: Vec<PendingDerive>,
}

/// A `derive impl Trait<Type>` whose coherence row is recorded, awaiting the
/// per-field instance check and impl-method generation.
struct PendingDerive {
    mid: ModuleId,
    span: Span,
    trait_def: DefId,
    /// The derived type's head constructor (coherence key).
    head: DefId,
    ty_name: Symbol,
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
    /// For a **compiler-generated** derive method body: the index into
    /// [`TypeCk::derived_asts`] of the standalone AST arena holding the generated
    /// expression tree (`body` indexes into *that* arena, not the module's). The
    /// generated AST is run through the very same [`crate::body::BodyChecker`] as
    /// hand-written code — no second checking path. `None` for ordinary bodies.
    gen_ast: Option<usize>,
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
            derived_asts: Vec::new(),
            pending_derives: Vec::new(),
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
            // M6 derive-runtime combinators the generated impls call. Prelude so a
            // generated impl in any module resolves them without an import.
            ("thenCmp", "Std.Control"),
            ("cmpEqual", "Std.Control"),
            ("hashCombine", "Std.Control"),
            ("cmpField", "Std.Derive"),
            ("showField", "Std.Derive"),
            ("hashField", "Std.Derive"),
            ("variantHash", "Std.Derive"),
            ("jsonEmptyObject", "Std.Derive"),
            ("jsonInsert", "Std.Derive"),
            ("encodeField", "Std.Derive"),
            ("decodeField", "Std.Derive"),
            ("decodeTag", "Std.Derive"),
            ("failDecode", "Std.Derive"),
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
                        gen_ast: None,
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
                        gen_ast: None,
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
                                gen_ast: None,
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
                gen_ast: None,
            });
        }

        // Capture the impl's per-argument bounds so instance resolution stays
        // conditional on the type arguments (`impl<A: Eq> Eq<Option<A>>` must
        // reject `Option<NoEq>` through this row, not only a structural
        // fallback). See `InstanceRow::auto_bounds`.
        let auto_bounds = self.impl_arg_bounds(mid, generics, target);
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
                auto_bounds,
            },
        );
    }

    /// Per-argument-position trait bounds for a hand-written `impl`'s head. A
    /// bare generic-variable argument carries that generic's declared bounds
    /// (`impl<A: Eq> Eq<Option<A>>` → `[[Eq]]`); a `_` hole or any non-bare
    /// (concrete or nested) argument carries none. Bare-variable head arguments
    /// are the coherent head-normal form every std conditional instance uses.
    fn impl_arg_bounds(
        &self,
        mid: ModuleId,
        generics: &[GenericParam],
        target: &ImplTarget,
    ) -> Vec<Vec<DefId>> {
        let ast = self.analysis.graph.ast_of(mid);
        target
            .args
            .iter()
            .map(|arg| {
                let ImplArg::Type(tid) = arg else {
                    return Vec::new();
                };
                if let TypeKind::App { head, args } = &ast.type_(*tid).kind {
                    if args.is_empty() && head.len() == 1 {
                        let name = head[0].name;
                        if let Some(g) = generics.iter().find(|g| g.name == name) {
                            return self.resolve_bounds(mid, &g.bounds);
                        }
                    }
                }
                Vec::new()
            })
            .collect()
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
        // RULING (M6): a derive TARGET may not be a type alias. Coherence and
        // ownership are keyed on the alias-EXPANDED head, but the orphan check
        // above only sees the UNEXPANDED alias — so `import Other (Base); type
        // Alias = Base; derive impl Eq<Alias>` would mint an `Eq<Base>` row
        // owned by the aliasing module (an orphan bypass), and lets an
        // alias-to-record derive silently while alias-to-scalar errored. Reject
        // every alias target uniformly and direct the user to derive the
        // underlying record/enum in its defining module.
        if self.aliases.contains_key(&head) {
            self.emit(
                ErrCode::DeriveUnsupported,
                decl.span,
                format!(
                    "cannot derive `{tname}` for the type alias `{}`: derive the underlying record or enum in the module that defines it",
                    self.sym(ty_name)
                ),
            );
            return;
        }
        let key_head = self.expand_alias_head(head);
        // Auto-bounds: every type parameter of the derived type gets the derived
        // trait as a bound (`docs/type-system-and-errors.md` derive §: "auto-add
        // bounds per parameter" — `derive impl Encode<Pair>` over `Pair<A, B>`
        // generates `impl<A: Encode, B: Encode> Encode<Pair<A, B>>`). This is the
        // literal per-parameter rule the spec states (no phantom-usage carve-out).
        let n_params = self.type_param_count(key_head);
        let auto_bounds: Vec<Vec<DefId>> = (0..n_params).map(|_| vec![trait_def]).collect();
        // Record the coherence row now (before the field check), so mutually- and
        // self-recursive derives all see each other's rows when their field
        // obligations are discharged in `finish_derives` (a fixpoint by
        // construction: assume every derive holds, then verify each field).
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
                auto_bounds,
            },
        );
        // Defer the per-field/variant instance check (E-DERIVE-FIELD) and code
        // generation to `finish_derives`, which runs after ALL coherence rows
        // (including sibling derives) exist.
        self.pending_derives.push(PendingDerive {
            mid,
            span: decl.span,
            trait_def,
            head: key_head,
            ty_name,
        });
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
    /// Map one of the seven operator-eligible structural glyphs to the built-in
    /// [`BinOp`] it lowers to; any other operator symbol yields `None` (an
    /// ordinary function-aliasing fixity). Keyed off the glyph, never a `DefId`.
    fn builtin_binop(&self, op: Symbol) -> Option<BinOp> {
        match &*self.sym(op) {
            "==" => Some(BinOp::Eq),
            "!=" => Some(BinOp::Ne),
            "<" => Some(BinOp::Lt),
            "<=" => Some(BinOp::Le),
            ">" => Some(BinOp::Gt),
            ">=" => Some(BinOp::Ge),
            "++" => Some(BinOp::Concat),
            _ => None,
        }
    }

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
        // (1) The auto-imported prelude operators. These mirror the std
        // `FixityDecl`s (documented in std/Function.flint and std/Control.flint)
        // and are injected here so EVERY module can use them without an explicit
        // import — exactly as the language spec requires. `or_insert` means a
        // local/imported decl of the same glyph still wins.
        //
        // `|>` is now a general hole-marker operator (`applyTo(_, ...)`): the
        // reassociation pass performs the pipe splice via `has_hole`, so there is
        // no DefId-based check-time special case any more.
        env.entry(self.intern("|>")).or_insert(OpInfo {
            assoc: Assoc::Left,
            prec: 1,
            function: self.intern("applyTo"),
            has_hole: true,
            builtin: None,
        });
        // `== != < <= > >= ++` — ordinary std fixity aliases backed by the
        // Eq / Ord / Semigroup traits (std/Control.flint). Their precedences are
        // library-defined and documented there; they lower to the built-in
        // `Binary` nodes the checker/emitter already handle (see
        // `flint_syntax::fixity::OpInfo::builtin`). Old grammar level order is
        // preserved: `++` (6) binds tighter than the comparisons (5), which bind
        // tighter than `==`/`!=` (4); arithmetic (built-in `AddExpr`) is tighter
        // still, `and`/`or` looser.
        for (glyph, assoc, prec) in PRELUDE_OPS {
            let function = match *glyph {
                "==" => "eq",
                "!=" => "notEq",
                "<" => "lt",
                "<=" => "le",
                ">" => "gt",
                ">=" => "ge",
                "++" => "append",
                _ => glyph,
            };
            env.entry(self.intern(glyph)).or_insert(OpInfo {
                assoc: *assoc,
                prec: *prec,
                function: self.intern(function),
                has_hole: false,
                builtin: self.builtin_binop(self.intern(glyph)),
            });
        }
        // (2) this module's own fixity decls (highest priority).
        self.collect_fixity(mid, false, &mut env);
        env
    }

    /// Insert `mid`'s `FixityDecl`s into `env`. When `exported_only`, skip
    /// non-exported declarations (used for imported modules). Local declarations
    /// overwrite; imported ones use `or_insert` so locals/prelude are not lost.
    ///
    /// A non-std declaration of a RESERVED glyph (`== != < <= > >= ++`) is
    /// skipped entirely: it is diagnosed `E-OP-RESERVED` by
    /// [`Checker::validate_fixity_decls`], and honoring it (even partially —
    /// stamping the builtin lowering while taking the user's precedence) would
    /// be the half-shadow hijack. The prelude entry stays in force.
    fn collect_fixity(
        &self,
        mid: ModuleId,
        exported_only: bool,
        env: &mut flint_syntax::fixity::FixityEnv,
    ) {
        use flint_syntax::fixity::{Assoc, OpInfo};
        let is_std = {
            let path = &self.analysis.graph.module(mid).path;
            path == "Std" || path.starts_with("Std.")
        };
        let ast = self.analysis.graph.ast_of(mid);
        for id in self.analysis.graph.modules[mid.0 as usize].decls.clone() {
            let decl = ast.decl(id);
            if let DeclKind::Fixity {
                assoc,
                prec,
                function,
                has_hole,
                op,
            } = &decl.kind
            {
                if exported_only && !decl.exported {
                    continue;
                }
                if !is_std && self.builtin_binop(*op).is_some() {
                    continue; // E-OP-RESERVED (validate_fixity_decls)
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
                    has_hole: *has_hole,
                    builtin: self.builtin_binop(*op),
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
            for d in self.validate_fixity_decls(mid) {
                if seen.insert((d.code, d.primary.start, d.primary.end)) {
                    diags.push(d);
                }
            }
            let env = self.fixity_env(mid);
            let mut ast = self.analysis.graph.ast_of(mid).clone();
            for d in flint_syntax::fixity::reassociate(&mut ast, &env, self.interner) {
                if seen.insert((d.code, d.primary.start, d.primary.end)) {
                    diags.push(d);
                }
            }
            out.insert(mid, ast);
        }
        (out, diags)
    }

    /// Validate `mid`'s own `FixityDecl`s (each declaration is checked once, in
    /// its DEFINING module — an imported bad declaration was already diagnosed
    /// where it was declared):
    ///
    /// - `E-OP-RESERVED`: the seven operator-eligible structural glyphs
    ///   (`== != < <= > >= ++`) are RESERVED operator symbols — they are defined
    ///   by the standard library (Eq / Ord / Semigroup, std/Control.flint) and
    ///   may not be redeclared by user code. Std itself must keep declaring
    ///   them: modules are not otherwise flagged as "standard library", so the
    ///   gate keys on the prelude module NAMESPACE — a dotted path under `Std`
    ///   (the roots `analyze` loads `compiler/std/` under). `|>` is NOT
    ///   reserved: only the seven built-in-lowered glyphs are.
    /// - `E-OP-DUP`: two `FixityDecl`s in one module aliasing the same glyph
    ///   would otherwise silently last-win.
    fn validate_fixity_decls(&self, mid: ModuleId) -> Vec<Diagnostic> {
        let mut diags = Vec::new();
        let is_std = {
            let path = &self.analysis.graph.module(mid).path;
            path == "Std" || path.starts_with("Std.")
        };
        let ast = self.analysis.graph.ast_of(mid);
        let mut declared: HashMap<Symbol, ()> = HashMap::new();
        for id in self.analysis.graph.modules[mid.0 as usize].decls.clone() {
            let decl = ast.decl(id);
            let DeclKind::Fixity { op, .. } = &decl.kind else {
                continue;
            };
            let glyph = self.sym(*op);
            if !is_std && self.builtin_binop(*op).is_some() {
                diags.push(
                    Diagnostic::new(
                        ErrCode::OpReserved,
                        decl.span,
                        format!(
                            "the operator `{glyph}` is defined by the standard library \
                             and cannot be redeclared"
                        ),
                    )
                    .note(
                        "`== != < <= > >= ++` are reserved operator symbols backed by \
                         the std Eq / Ord / Semigroup traits",
                    ),
                );
            }
            if declared.insert(*op, ()).is_some() {
                diags.push(Diagnostic::new(
                    ErrCode::OpDup,
                    decl.span,
                    format!("duplicate fixity declaration for operator `{glyph}` in this module"),
                ));
            }
        }
        diags
    }

    // ---- body checking (slice B) ---------------------------------------

    /// Run the slice-B body checker over every collected [`BodyJob`], returning
    /// the merged body diagnostics and the typed HIR.
    fn check_bodies(
        &self,
        names: &BTreeMap<DefId, String>,
        reassoc: &HashMap<ModuleId, Ast>,
        skip_bodies: &std::collections::BTreeSet<ModuleId>,
    ) -> (Vec<(ModuleId, Diagnostic)>, crate::hir::TypedProject) {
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

        let mut diags: Vec<(ModuleId, Diagnostic)> = Vec::new();
        let mut typed = crate::hir::TypedProject::default();
        for job in &self.body_jobs {
            // M10 incremental skip: a module whose cache inputs are unchanged
            // has an unchanged body verdict (per-declaration checking), so the
            // driver replays its cached diagnostics and JS instead of
            // re-checking here. Skipped jobs contribute no typed HIR.
            if skip_bodies.contains(&job.mid) {
                continue;
            }
            // A compiler-generated derive body lives in its own arena; ordinary
            // bodies use the fixity-reassociated module AST (operator chains
            // rewritten to calls). Either way it flows through the SAME checker.
            let ast = match job.gen_ast {
                Some(i) => &self.derived_asts[i],
                None => &reassoc[&job.mid],
            };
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
            diags.extend(res.diags.into_iter().map(|d| (job.mid, d)));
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

    // ================================================================
    // M6: derive — field obligations + typed-HIR generation
    //
    // A `derive impl Trait<Type>` becomes a real instance: the type's structure
    // is traversed at derive time (records field-wise, enums variant/payload-
    // wise) to (a) discharge each component's `Trait` obligation (E-DERIVE-FIELD)
    // and (b) GENERATE the impl method as an AST, run through the SAME body
    // checker as hand-written code — the checker validates the generator, there
    // is no second checking path. All coherence rows exist before this runs, so
    // recursive and mutually-recursive derives resolve by construction (a
    // coinductive fixpoint: every derive is assumed to hold while its own fields
    // are checked). Auto-bounds follow the spec literally: every type parameter
    // gets the derived trait as a bound (recorded on the instance row).
    // ================================================================

    /// Number of type parameters of a nominal head, `0` if unknown.
    fn type_param_count(&self, head: DefId) -> usize {
        match self.sigs.get(&head) {
            Some(Signature::Record { params, .. }) => params.len(),
            Some(Signature::Enum { params, .. }) => params.len(),
            Some(Signature::Alias { params, .. }) => params.len(),
            Some(Signature::ForeignType { params }) => params.len(),
            _ => self
                .kinds
                .get(&head)
                .map(|k| k.arity() as usize)
                .unwrap_or(0),
        }
    }

    /// Discharge every pending derive's field obligations, then generate its
    /// impl method(s). Runs after all coherence rows are recorded.
    ///
    /// Field checking runs as a **fixpoint over row removal**. All rows were
    /// seeded (in `check_derive`) before any field is checked, so a self- or
    /// mutually-recursive derive sees its own/its sibling's in-progress row. But
    /// a derive whose obligations fail must not leave a dangling method-less row
    /// that `has_instance`/M7 would treat as present — so on failure its row is
    /// REMOVED. Removal can invalidate another derive that only passed because it
    /// saw the now-removed row, so we iterate: re-check every still-valid derive
    /// against the shrinking table until no row is removed. Only then do we emit
    /// the `E-DERIVE-FIELD` diagnostics (against the final table, so a dependent
    /// of a failed derive reports its own cascade error) and generate the impl
    /// methods for the survivors.
    fn finish_derives(&mut self) {
        let pending = std::mem::take(&mut self.pending_derives);
        // Precompute each derive's structure (records/enums only). A non-record/
        // enum head (foreign/trait; aliases were already rejected at the derive
        // site) is reported once here and takes no further part.
        let infos: Vec<Option<DeriveInfo>> = pending
            .iter()
            .map(|pd| self.derive_shape_info(pd))
            .collect();
        let mut valid: Vec<bool> = infos.iter().map(|i| i.is_some()).collect();
        // Fixpoint: drop any derive whose fields fail against the current table,
        // removing its row; repeat until stable.
        loop {
            let mut changed = false;
            for (i, pd) in pending.iter().enumerate() {
                if !valid[i] {
                    continue;
                }
                let info = infos[i].as_ref().unwrap();
                if !self.derive_field_failures(pd, info).is_empty() {
                    valid[i] = false;
                    self.instances.remove(&(pd.trait_def, pd.head));
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        // Emit field errors for the failed derives and generate methods for the
        // survivors, both against the final (post-removal) instance table.
        for (i, pd) in pending.iter().enumerate() {
            let Some(info) = &infos[i] else {
                continue;
            };
            if valid[i] {
                self.generate_derive_method(pd, &info.params, &info.shape);
            } else {
                for (where_, ty, missing) in self.derive_field_failures(pd, info) {
                    let trait_name = self.head_name(pd.trait_def);
                    self.emit(
                        ErrCode::DeriveField,
                        pd.span,
                        format!(
                            "cannot derive `{trait_name}` for `{}`: {where_} (of type `{}`) has no `{trait_name}<{}>` instance",
                            self.sym(pd.ty_name),
                            self.print_derive_ty(&ty, &info.params),
                            self.print_derive_ty(&missing, &info.params),
                        ),
                    );
                }
            }
        }
    }

    /// Resolve a pending derive's structure (generic params, generator shape,
    /// and the per-component field-obligation list). Records and enums only —
    /// any other head is reported `E-DERIVE-UNSUPPORTED` once and yields `None`.
    fn derive_shape_info(&mut self, pd: &PendingDerive) -> Option<DeriveInfo> {
        match self.sigs.get(&pd.head).cloned() {
            Some(Signature::Record { params, fields }) => {
                let names = fields.iter().map(|(n, _)| *n).collect();
                let field_check = fields
                    .iter()
                    .map(|(n, t)| (format!("field `{}`", self.sym(*n)), t.clone()))
                    .collect();
                Some(DeriveInfo {
                    params,
                    shape: DeriveShape::Record(names),
                    field_check,
                })
            }
            Some(Signature::Enum { params, variants }) => {
                let vs = variants.iter().map(|(n, tys)| (*n, tys.len())).collect();
                let mut field_check = Vec::new();
                for (n, tys) in &variants {
                    for (i, t) in tys.iter().enumerate() {
                        field_check.push((
                            format!("variant `{}` payload #{i}", self.sym(*n)),
                            t.clone(),
                        ));
                    }
                }
                Some(DeriveInfo {
                    params,
                    shape: DeriveShape::Enum(vs),
                    field_check,
                })
            }
            _ => {
                let trait_name = self.head_name(pd.trait_def);
                self.emit(
                    ErrCode::DeriveUnsupported,
                    pd.span,
                    format!(
                        "cannot derive `{trait_name}` for `{}`: only records and enums have derivable structure",
                        self.sym(pd.ty_name)
                    ),
                );
                None
            }
        }
    }

    /// Every field/payload of `pd` that lacks the derived instance under the
    /// CURRENT instance table, as `(where, field-type, missing-sub-type)`.
    /// Empty ⇒ the derive is satisfiable. A bare type parameter is covered by
    /// its auto-bound (`derive_missing`).
    fn derive_field_failures(
        &self,
        pd: &PendingDerive,
        info: &DeriveInfo,
    ) -> Vec<(String, Ty, Ty)> {
        let param_vars: HashSet<TyVarId> = info.params.iter().map(|g| g.var).collect();
        let mut out = Vec::new();
        for (where_, ty) in &info.field_check {
            if let Some(missing) = self.derive_missing(pd.trait_def, ty, &param_vars) {
                out.push((where_.clone(), ty.clone(), missing));
            }
        }
        out
    }

    /// The innermost sub-type of `ty` that lacks a `trait_def` instance, or
    /// `None` if the whole type is derivable. All six derivable traits resolve
    /// structurally here (scalar base cases, tuple/record/args field-wise) plus
    /// the recorded instance rows (std + sibling derives). A bare type parameter
    /// is satisfied by its auto-bound.
    fn derive_missing(
        &self,
        trait_def: DefId,
        ty: &Ty,
        param_vars: &HashSet<TyVarId>,
    ) -> Option<Ty> {
        let ty = self.expand_ty_full(ty, 0);
        match &ty {
            Ty::Error => None,
            Ty::Var(_) => {
                // A parameter variable (the only vars a well-formed field type
                // carries) is covered by the derived type's auto-bound; any other
                // variable stays permissive. Either way: satisfied.
                let _ = param_vars;
                None
            }
            Ty::Tuple(es) => es
                .iter()
                .find_map(|e| self.derive_missing(trait_def, e, param_vars)),
            Ty::Record { fields, .. } => fields
                .iter()
                .find_map(|(_, t)| self.derive_missing(trait_def, t, param_vars)),
            Ty::Fn { .. } | Ty::CtorParam { .. } => Some(ty.clone()),
            Ty::Ctor { head, args } => {
                if self.instances.contains_key(&(trait_def, *head)) {
                    return args
                        .iter()
                        .find_map(|a| self.derive_missing(trait_def, a, param_vars));
                }
                if self.is_scalar_head(*head) {
                    return None;
                }
                Some(ty.clone())
            }
        }
    }

    /// Fully expand type-alias applications throughout `ty` (top-level and
    /// nested), so instance keying is alias-transparent.
    fn expand_ty_full(&self, ty: &Ty, depth: u32) -> Ty {
        if depth > 64 {
            return ty.clone();
        }
        match ty {
            Ty::Ctor { head, args } => {
                let eargs: Vec<Ty> = args
                    .iter()
                    .map(|a| self.expand_ty_full(a, depth + 1))
                    .collect();
                if let Some((pvars, body)) = self.aliases.get(head) {
                    let map: HashMap<TyVarId, Ty> =
                        pvars.iter().copied().zip(eargs.iter().cloned()).collect();
                    return self.expand_ty_full(&subst_vars_map(body, &map), depth + 1);
                }
                Ty::Ctor {
                    head: *head,
                    args: eargs,
                }
            }
            Ty::Tuple(es) => Ty::Tuple(
                es.iter()
                    .map(|e| self.expand_ty_full(e, depth + 1))
                    .collect(),
            ),
            Ty::Record { fields, row } => Ty::Record {
                fields: fields
                    .iter()
                    .map(|(n, t)| (*n, self.expand_ty_full(t, depth + 1)))
                    .collect(),
                row: *row,
            },
            Ty::Fn {
                params,
                ret,
                throws,
            } => Ty::Fn {
                params: params
                    .iter()
                    .map(|p| self.expand_ty_full(p, depth + 1))
                    .collect(),
                ret: Box::new(self.expand_ty_full(ret, depth + 1)),
                throws: throws
                    .as_ref()
                    .map(|t| Box::new(self.expand_ty_full(t, depth + 1))),
            },
            Ty::CtorParam { param, args } => Ty::CtorParam {
                param: *param,
                args: args
                    .iter()
                    .map(|a| self.expand_ty_full(a, depth + 1))
                    .collect(),
            },
            Ty::Var(_) | Ty::Error => ty.clone(),
        }
    }

    fn is_scalar_head(&self, head: DefId) -> bool {
        ["Int", "Number", "String", "Char", "Bool", "Unit"]
            .iter()
            .any(|n| self.prelude.get(&self.intern(n)) == Some(&head))
    }

    /// Print a `Ty` for an E-DERIVE-FIELD message, naming the derived type's
    /// parameter variables by their source names.
    fn print_derive_ty(&self, ty: &Ty, params: &[GenericInfo]) -> String {
        let vn: HashMap<TyVarId, String> =
            params.iter().map(|g| (g.var, self.sym(g.name))).collect();
        let head = |d: DefId| self.head_name(d);
        let var = |v: TyVarId| vn.get(&v).cloned();
        let cp = |c: CtorParamId| format!("M{}", c.0);
        let p = TyPrinter::new(self.interner, &head, &var, &cp);
        p.print(ty)
    }

    /// Generate the impl method for one derive as an AST and enqueue a
    /// [`BodyJob`] over it (checked by the ordinary body checker).
    fn generate_derive_method(
        &mut self,
        pd: &PendingDerive,
        params: &[GenericInfo],
        shape: &DeriveShape,
    ) {
        let trait_name = self.head_name(pd.trait_def);
        let Some(Signature::Trait(tsig)) = self.sigs.get(&pd.trait_def).cloned() else {
            return;
        };
        let Some(item) = tsig.items.first().cloned() else {
            return;
        };
        let Some(tparam) = tsig.params.first().and_then(|p| p.var) else {
            return;
        };
        // The concrete head type `Head<paramvars…>` and the substituted method
        // param / return / throws types.
        let head_ty = Ty::ctor(pd.head, params.iter().map(|g| Ty::Var(g.var)).collect());
        let m_params: Vec<Ty> = item
            .sig
            .params
            .iter()
            .map(|p| subst_var(p, tparam, &head_ty))
            .collect();
        let ret = subst_var(&item.sig.ret, tparam, &head_ty);
        let throws = item
            .sig
            .throws
            .as_ref()
            .map(|t| subst_var(t, tparam, &head_ty));
        // The method's generics = the type's parameters, each carrying the
        // derived trait as its auto-bound.
        let generics: Vec<GenericInfo> = params
            .iter()
            .map(|g| GenericInfo {
                name: g.name,
                var: g.var,
                bounds: vec![pd.trait_def],
            })
            .collect();

        let self_s = self.intern("self");
        let other_s = self.intern("other");
        let u_s = self.intern("u");
        let mut ast = Ast::new();
        let mut b = AstBuilder {
            ast: &mut ast,
            interner: self.interner,
        };
        let (names, body) = match trait_name.as_str() {
            "Eq" => (vec![self_s, other_s], b.gen_eq(self_s, other_s, shape)),
            "Ord" => (vec![self_s, other_s], b.gen_ord(self_s, other_s, shape)),
            "Show" => (
                vec![self_s],
                b.gen_show(self_s, &self.sym(pd.ty_name), shape),
            ),
            "Hash" => (vec![self_s], b.gen_hash(self_s, shape)),
            "Encode" => (vec![self_s], b.gen_encode(self_s, shape)),
            "Decode" => (
                vec![u_s],
                b.gen_decode(u_s, pd.ty_name, &self.sym(pd.ty_name), shape),
            ),
            _ => return,
        };
        let pairs: Vec<(Symbol, Ty)> = names.into_iter().zip(m_params).collect();
        let idx = self.derived_asts.len();
        self.derived_asts.push(ast);
        self.body_jobs.push(BodyJob {
            mid: pd.mid,
            target: JobTarget::Method {
                trait_def: pd.trait_def,
                head: pd.head,
                method: item.name,
            },
            params: pairs,
            generics,
            ret,
            body,
            is_async: false,
            throws,
            gen_ast: Some(idx),
        });
    }

    // ---- diagnostics ---------------------------------------------------

    fn emit(&mut self, code: ErrCode, span: Span, msg: String) {
        self.diags.push(Diagnostic::new(code, span, msg));
    }
}

/// A pending derive's resolved structure: its generic parameters, the shape the
/// generators consume, and the per-component field-obligation list.
struct DeriveInfo {
    params: Vec<GenericInfo>,
    shape: DeriveShape,
    field_check: Vec<(String, Ty)>,
}

/// The derivable structure of a type, as needed by the generators (types are
/// consulted only by the field-obligation check, not here).
enum DeriveShape {
    /// Record field names, in canonical (sorted) order.
    Record(Vec<Symbol>),
    /// Enum variants as `(name, payload arity)`, in declaration order.
    Enum(Vec<(Symbol, usize)>),
}

/// A tiny AST-emitting helper: it pushes nodes into a fresh arena and returns
/// their ids. Every generated derive body is built through this and then run
/// through the ordinary [`crate::body::BodyChecker`].
struct AstBuilder<'x> {
    ast: &'x mut Ast,
    interner: &'x Interner,
}

impl AstBuilder<'_> {
    fn sp(&self) -> Span {
        Span::new(FileId(0), 0, 0)
    }
    fn e(&mut self, k: ExprKind) -> ExprId {
        let span = self.sp();
        self.ast.push_expr(Expr { kind: k, span })
    }
    fn p(&mut self, k: PatKind) -> PatId {
        let span = self.sp();
        self.ast.push_pat(Pat { kind: k, span })
    }
    fn ident(&mut self, name: Symbol) -> ExprId {
        self.e(ExprKind::Ident(name))
    }
    fn ident_str(&mut self, name: &str) -> ExprId {
        let s = self.interner.intern(name);
        self.ident(s)
    }
    fn field(&mut self, base: ExprId, name: Symbol) -> ExprId {
        self.e(ExprKind::Field { base, name })
    }
    fn call(&mut self, callee: ExprId, args: Vec<ExprId>) -> ExprId {
        self.e(ExprKind::Call { callee, args })
    }
    /// `helper(args…)` — a call to a prelude function.
    fn prelude_call(&mut self, name: &str, args: Vec<ExprId>) -> ExprId {
        let f = self.ident_str(name);
        self.call(f, args)
    }
    fn binary(&mut self, op: BinOp, lhs: ExprId, rhs: ExprId) -> ExprId {
        self.e(ExprKind::Binary { op, lhs, rhs })
    }
    fn bool_lit(&mut self, v: bool) -> ExprId {
        self.e(ExprKind::Lit(Lit::Bool(v)))
    }
    fn int_lit(&mut self, n: i64) -> ExprId {
        let s = self.interner.intern(&n.to_string());
        self.e(ExprKind::Lit(Lit::Int(s)))
    }
    /// A string literal whose *value* is `content` (the arena stores the source
    /// text with surrounding quotes, as the lexer would).
    fn str_lit(&mut self, content: &str) -> ExprId {
        let s = self.interner.intern(&format!("\"{content}\""));
        self.e(ExprKind::Lit(Lit::Str(s)))
    }
    fn str_pat(&mut self, content: &str) -> PatId {
        let s = self.interner.intern(&format!("\"{content}\""));
        self.p(PatKind::Lit(Lit::Str(s)))
    }
    fn path_of(&mut self, name: Symbol) -> Vec<PathSeg> {
        let span = self.sp();
        vec![PathSeg { name, span }]
    }
    fn ctor_ref(&mut self, name: Symbol) -> ExprId {
        let path = self.path_of(name);
        self.e(ExprKind::Ctor {
            path,
            type_args: Vec::new(),
        })
    }
    fn variant_ctor(&mut self, name: Symbol, args: Vec<ExprId>) -> ExprId {
        if args.is_empty() {
            self.ctor_ref(name)
        } else {
            let c = self.ctor_ref(name);
            self.call(c, args)
        }
    }
    fn record_ctor(&mut self, name: Symbol, fields: Vec<FieldInit>) -> ExprId {
        let path = self.path_of(name);
        self.e(ExprKind::Record {
            ctor: Some(path),
            fields,
            spread: None,
        })
    }
    fn field_init(&mut self, name: Symbol, value: ExprId) -> FieldInit {
        let span = self.sp();
        FieldInit {
            name,
            value: Some(value),
            span,
        }
    }
    fn match_e(&mut self, scrutinee: ExprId, arms: Vec<MatchArm>) -> ExprId {
        self.e(ExprKind::Match { scrutinee, arms })
    }
    fn arm(&mut self, pat: PatId, body: ExprId) -> MatchArm {
        let span = self.sp();
        MatchArm {
            pat,
            guard: None,
            body,
            span,
        }
    }
    fn bind_pat(&mut self, name: Symbol) -> PatId {
        self.p(PatKind::Bind(name))
    }
    fn wild_pat(&mut self) -> PatId {
        self.p(PatKind::Wildcard)
    }
    /// A variant pattern whose payload elements are all wildcards (arity fixed),
    /// for match arms that only need to identify the variant.
    fn variant_wild_pat(&mut self, name: Symbol, arity: usize) -> PatId {
        let payload = (0..arity).map(|_| self.wild_pat()).collect();
        self.p(PatKind::Variant { name, payload })
    }
    /// `match scrut { V0 _.. -> 0, V1 _.. -> 1, … }` — the DECLARATION-ORDER
    /// index of `scrut`'s variant, used to order values of different variants in
    /// a derived `Ord`. Exhaustive over the enum's variants.
    fn variant_index_expr(&mut self, scrut: Symbol, variants: &[(Symbol, usize)]) -> ExprId {
        let mut arms = Vec::new();
        for (i, (vname, arity)) in variants.iter().enumerate() {
            let pat = self.variant_wild_pat(*vname, *arity);
            let idx = self.int_lit(i as i64);
            arms.push(self.arm(pat, idx));
        }
        let s = self.ident(scrut);
        self.match_e(s, arms)
    }
    fn variant_pat(&mut self, name: Symbol, arity: usize) -> (PatId, Vec<Symbol>) {
        let mut binds = Vec::new();
        let mut pats = Vec::new();
        for i in 0..arity {
            let s = self.interner.intern(&format!("p{i}"));
            binds.push(s);
            pats.push(self.bind_pat(s));
        }
        (
            self.p(PatKind::Variant {
                name,
                payload: pats,
            }),
            binds,
        )
    }

    // ---- per-trait generators -----------------------------------------

    fn gen_eq(&mut self, self_s: Symbol, other_s: Symbol, shape: &DeriveShape) -> ExprId {
        match shape {
            DeriveShape::Record(fields) => {
                let f = fields.clone();
                self.eq_of_fields(self_s, other_s, &f)
            }
            DeriveShape::Enum(variants) => {
                let variants = variants.clone();
                let mut arms = Vec::new();
                for (vname, arity) in &variants {
                    let (lpat, lbinds) = self.variant_pat(*vname, *arity);
                    // inner match on `other`
                    let (rpat, rbinds) = self.variant_pat(*vname, *arity);
                    let mut acc: Option<ExprId> = None;
                    for (lb, rb) in lbinds.iter().zip(rbinds.iter()) {
                        let l = self.ident(*lb);
                        let r = self.ident(*rb);
                        let eq = self.binary(BinOp::Eq, l, r);
                        acc = Some(match acc {
                            None => eq,
                            Some(a) => self.binary(BinOp::And, a, eq),
                        });
                    }
                    let same = acc.unwrap_or_else(|| self.bool_lit(true));
                    let same_arm = self.arm(rpat, same);
                    let wild = self.wild_pat();
                    let f = self.bool_lit(false);
                    let wild_arm = self.arm(wild, f);
                    let other = self.ident(other_s);
                    let inner = self.match_e(other, vec![same_arm, wild_arm]);
                    arms.push(self.arm(lpat, inner));
                }
                let scrut = self.ident(self_s);
                self.match_e(scrut, arms)
            }
        }
    }

    fn eq_of_fields(&mut self, self_s: Symbol, other_s: Symbol, fields: &[Symbol]) -> ExprId {
        let mut acc: Option<ExprId> = None;
        for fname in fields {
            let s = self.ident(self_s);
            let sf = self.field(s, *fname);
            let o = self.ident(other_s);
            let of = self.field(o, *fname);
            let eq = self.binary(BinOp::Eq, sf, of);
            acc = Some(match acc {
                None => eq,
                Some(a) => self.binary(BinOp::And, a, eq),
            });
        }
        acc.unwrap_or_else(|| self.bool_lit(true))
    }

    fn gen_ord(&mut self, self_s: Symbol, other_s: Symbol, shape: &DeriveShape) -> ExprId {
        match shape {
            DeriveShape::Record(fields) => {
                let f = fields.clone();
                self.cmp_of_fields(self_s, other_s, &f)
            }
            DeriveShape::Enum(variants) => {
                let variants = variants.clone();
                let mut arms = Vec::new();
                for (vname, arity) in &variants {
                    let (lpat, lbinds) = self.variant_pat(*vname, *arity);
                    let (rpat, rbinds) = self.variant_pat(*vname, *arity);
                    // same-variant: lexicographic payload compare.
                    let mut acc: Option<ExprId> = None;
                    for (lb, rb) in lbinds.iter().zip(rbinds.iter()).rev() {
                        let r = self.ident(*rb);
                        let l = self.ident(*lb);
                        let c = self.prelude_call("cmpField", vec![l, r]);
                        acc = Some(match acc {
                            None => c,
                            Some(rest) => self.prelude_call("thenCmp", vec![c, rest]),
                        });
                    }
                    let same = acc.unwrap_or_else(|| self.prelude_call("cmpEqual", vec![]));
                    let same_arm = self.arm(rpat, same);
                    // Different variant: compare by DECLARATION-ORDER index. The
                    // index is emitted here as generated, checker-verified code
                    // (a `match` yielding each variant's 0-based position), so the
                    // declaration-order semantics live in Flint, not a JS stub.
                    let wild = self.wild_pat();
                    let si = self.variant_index_expr(self_s, &variants);
                    let oi = self.variant_index_expr(other_s, &variants);
                    let dflt = self.prelude_call("cmpField", vec![si, oi]);
                    let wild_arm = self.arm(wild, dflt);
                    let other = self.ident(other_s);
                    let inner = self.match_e(other, vec![same_arm, wild_arm]);
                    arms.push(self.arm(lpat, inner));
                }
                let scrut = self.ident(self_s);
                self.match_e(scrut, arms)
            }
        }
    }

    fn cmp_of_fields(&mut self, self_s: Symbol, other_s: Symbol, fields: &[Symbol]) -> ExprId {
        let mut acc: Option<ExprId> = None;
        for fname in fields.iter().rev() {
            let s = self.ident(self_s);
            let sf = self.field(s, *fname);
            let o = self.ident(other_s);
            let of = self.field(o, *fname);
            let c = self.prelude_call("cmpField", vec![sf, of]);
            acc = Some(match acc {
                None => c,
                Some(rest) => self.prelude_call("thenCmp", vec![c, rest]),
            });
        }
        acc.unwrap_or_else(|| self.prelude_call("cmpEqual", vec![]))
    }

    fn gen_show(&mut self, self_s: Symbol, ty_name: &str, shape: &DeriveShape) -> ExprId {
        match shape {
            DeriveShape::Record(fields) => {
                if fields.is_empty() {
                    return self.str_lit(ty_name);
                }
                let fields = fields.clone();
                let mut parts: Vec<ExprId> = Vec::new();
                parts.push(self.str_lit(&format!("{ty_name} {{ ")));
                for (i, fname) in fields.iter().enumerate() {
                    if i > 0 {
                        parts.push(self.str_lit(", "));
                    }
                    let label = self.str_lit(&format!("{}: ", self.resolve(*fname)));
                    parts.push(label);
                    let s = self.ident(self_s);
                    let sf = self.field(s, *fname);
                    let shown = self.prelude_call("showField", vec![sf]);
                    parts.push(shown);
                }
                parts.push(self.str_lit(" }"));
                self.concat_all(parts)
            }
            DeriveShape::Enum(variants) => {
                let variants = variants.clone();
                let mut arms = Vec::new();
                for (vname, arity) in &variants {
                    let (pat, binds) = self.variant_pat(*vname, *arity);
                    let vstr = self.resolve(*vname);
                    let body = if *arity == 0 {
                        self.str_lit(&vstr)
                    } else {
                        let mut parts: Vec<ExprId> = Vec::new();
                        parts.push(self.str_lit(&format!("{vstr}(")));
                        for (i, bnd) in binds.iter().enumerate() {
                            if i > 0 {
                                parts.push(self.str_lit(", "));
                            }
                            let x = self.ident(*bnd);
                            let shown = self.prelude_call("showField", vec![x]);
                            parts.push(shown);
                        }
                        parts.push(self.str_lit(")"));
                        self.concat_all(parts)
                    };
                    arms.push(self.arm(pat, body));
                }
                let scrut = self.ident(self_s);
                self.match_e(scrut, arms)
            }
        }
    }

    fn concat_all(&mut self, parts: Vec<ExprId>) -> ExprId {
        let mut it = parts.into_iter();
        let mut acc = it.next().expect("non-empty");
        for p in it {
            acc = self.binary(BinOp::Concat, acc, p);
        }
        acc
    }

    fn gen_hash(&mut self, self_s: Symbol, shape: &DeriveShape) -> ExprId {
        match shape {
            DeriveShape::Record(fields) => {
                let fields = fields.clone();
                let mut acc = self.int_lit(17);
                for fname in &fields {
                    let s = self.ident(self_s);
                    let sf = self.field(s, *fname);
                    let h = self.prelude_call("hashField", vec![sf]);
                    acc = self.prelude_call("hashCombine", vec![acc, h]);
                }
                acc
            }
            DeriveShape::Enum(variants) => {
                let variants = variants.clone();
                let mut arms = Vec::new();
                for (vname, arity) in &variants {
                    let (pat, binds) = self.variant_pat(*vname, *arity);
                    let s = self.ident(self_s);
                    let mut acc = self.prelude_call("variantHash", vec![s]);
                    for bnd in &binds {
                        let x = self.ident(*bnd);
                        let h = self.prelude_call("hashField", vec![x]);
                        acc = self.prelude_call("hashCombine", vec![acc, h]);
                    }
                    arms.push(self.arm(pat, acc));
                }
                let scrut = self.ident(self_s);
                self.match_e(scrut, arms)
            }
        }
    }

    fn gen_encode(&mut self, self_s: Symbol, shape: &DeriveShape) -> ExprId {
        match shape {
            DeriveShape::Record(fields) => {
                let fields = fields.clone();
                let mut acc = self.prelude_call("jsonEmptyObject", vec![]);
                for fname in &fields {
                    let key = self.str_lit(&self.resolve(*fname));
                    let s = self.ident(self_s);
                    let sf = self.field(s, *fname);
                    let val = self.prelude_call("encodeField", vec![sf]);
                    acc = self.prelude_call("jsonInsert", vec![acc, key, val]);
                }
                acc
            }
            DeriveShape::Enum(variants) => {
                let variants = variants.clone();
                let mut arms = Vec::new();
                for (vname, arity) in &variants {
                    let (pat, binds) = self.variant_pat(*vname, *arity);
                    let mut acc = self.prelude_call("jsonEmptyObject", vec![]);
                    // {"tag": "<Variant>"}
                    let tag_key = self.str_lit("tag");
                    let vstr = self.resolve(*vname);
                    let tag_val_s = self.str_lit(&vstr);
                    let tag_val = self.prelude_call("encodeField", vec![tag_val_s]);
                    acc = self.prelude_call("jsonInsert", vec![acc, tag_key, tag_val]);
                    for (i, bnd) in binds.iter().enumerate() {
                        let key = self.str_lit(&format!("_{i}"));
                        let x = self.ident(*bnd);
                        let val = self.prelude_call("encodeField", vec![x]);
                        acc = self.prelude_call("jsonInsert", vec![acc, key, val]);
                    }
                    arms.push(self.arm(pat, acc));
                }
                let scrut = self.ident(self_s);
                self.match_e(scrut, arms)
            }
        }
    }

    fn gen_decode(
        &mut self,
        u_s: Symbol,
        ty_name_sym: Symbol,
        ty_name: &str,
        shape: &DeriveShape,
    ) -> ExprId {
        match shape {
            DeriveShape::Record(fields) => {
                let fields = fields.clone();
                let mut inits = Vec::new();
                for fname in &fields {
                    let u = self.ident(u_s);
                    let key = self.str_lit(&self.resolve(*fname));
                    let val = self.prelude_call("decodeField", vec![u, key]);
                    inits.push(self.field_init(*fname, val));
                }
                self.record_ctor(ty_name_sym, inits)
            }
            DeriveShape::Enum(variants) => {
                let variants = variants.clone();
                let mut arms = Vec::new();
                for (vname, arity) in &variants {
                    let vstr = self.resolve(*vname);
                    let pat = self.str_pat(&vstr);
                    let mut args = Vec::new();
                    for i in 0..*arity {
                        let u = self.ident(u_s);
                        let key = self.str_lit(&format!("_{i}"));
                        args.push(self.prelude_call("decodeField", vec![u, key]));
                    }
                    let body = self.variant_ctor(*vname, args);
                    arms.push(self.arm(pat, body));
                }
                // `_ => failDecode("unknown tag for <Ty>")`
                let wild = self.wild_pat();
                let msg = self.str_lit(&format!("unknown tag for {ty_name}"));
                let fail = self.prelude_call("failDecode", vec![msg]);
                arms.push(self.arm(wild, fail));
                let u = self.ident(u_s);
                let tag = self.prelude_call("decodeTag", vec![u]);
                self.match_e(tag, arms)
            }
        }
    }

    fn resolve(&self, s: Symbol) -> String {
        self.interner.resolve(s).to_string()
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

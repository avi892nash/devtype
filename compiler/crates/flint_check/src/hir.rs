//! The typed high-level IR (HIR) produced by the M4 slice-B body checker.
//!
//! For every checked `function` / `let` declaration the checker emits a
//! [`TypedDecl`]: expression-indexed tables that M7 codegen consumes and that
//! M5 (the effects milestone) fills the deferred holes of. Nothing here does
//! any checking; it is the pure output shape.
//!
//! ## What is recorded
//!
//! - [`HirTables::expr_ty`] — the final (zonked) [`Ty`] of every expression node
//!   the checker visited, keyed by [`ExprId`].
//! - [`HirTables::resolutions`] — how each *call*/*method*/*ident*/*ctor* site
//!   resolved ([`Resolution`]): a direct `DefId`, a record field call, a trait
//!   method (with the concrete instance or the bound index), or `Unknown` for a
//!   permissively-typed prelude/foreign name.
//! - [`HirTables::instantiations`] — the fresh type arguments a generic
//!   function/constructor was instantiated with at a site (for monomorphisation).
//! - [`HirTables::dict_reqs`] — the trait-dictionary obligations of a
//!   bound-polymorphic call (which `(trait, type)` a dictionary must be threaded
//!   for).
//! - [`HirTables::deferred`] — every `do` / `?` / `!` / `try` / `await` / `pure`
//!   / `match` site tagged with a [`DeferKind`], so M5 can find each one.
//! - [`HirTables::literals`] — decoded literal values (unescaped strings, parsed
//!   numbers) for codegen.

use std::collections::HashMap;

use flint_base::{DefId, Symbol};
use flint_syntax::ast::ExprId;
use flint_types::ty::Ty;

use crate::graph::ModuleId;

/// The typed HIR of a whole project: one [`TypedDecl`] per checked body.
#[derive(Debug, Default)]
pub struct TypedProject {
    /// One entry per `function`/`let` declaration whose body was checked, in
    /// declaration order.
    pub decls: Vec<TypedDecl>,
    /// One entry per checked `impl` method / trait default-method body (these
    /// have no stable value `DefId`, so they are tracked separately).
    pub methods: Vec<TypedMethod>,
}

/// The typed HIR of one `impl` method or trait default-method body.
#[derive(Debug)]
pub struct TypedMethod {
    /// The module the `impl`/`trait` lives in.
    pub module: ModuleId,
    /// The trait being implemented (or the trait itself, for a default method).
    pub trait_def: DefId,
    /// The impl target's head constructor (or the trait, for a default method).
    pub head: DefId,
    /// The method name.
    pub method: Symbol,
    /// The number of body diagnostics this method produced.
    pub body_diags: usize,
    /// The expression-indexed typed tables.
    pub tables: HirTables,
}

/// The typed HIR of one `function` / `let` body.
#[derive(Debug)]
pub struct TypedDecl {
    /// The declaration this body belongs to.
    pub def: DefId,
    /// The module the declaration lives in.
    pub module: ModuleId,
    /// The number of body diagnostics this declaration produced (they are also
    /// merged into the top-level diagnostic stream).
    pub body_diags: usize,
    /// The expression-indexed typed tables.
    pub tables: HirTables,
}

/// The expression-indexed output tables of one checked body.
#[derive(Debug, Default)]
pub struct HirTables {
    /// Final zonked type of every visited expression.
    pub expr_ty: HashMap<ExprId, Ty>,
    /// Resolution of every call/method/ident/ctor site.
    pub resolutions: HashMap<ExprId, Resolution>,
    /// Fresh type arguments a generic site was instantiated with.
    pub instantiations: HashMap<ExprId, Vec<Ty>>,
    /// Trait-dictionary obligations of bound-polymorphic calls.
    pub dict_reqs: Vec<DictReq>,
    /// `do`/`?`/`!`/`try`/`await`/`pure`/`match` sites, for M5.
    pub deferred: Vec<DeferredSite>,
    /// Decoded literal values.
    pub literals: HashMap<ExprId, LitVal>,
}

/// How a call / method / ident / ctor site resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolution {
    /// A direct reference to a declared value (`DefId` of the function/let).
    Direct(DefId),
    /// An enum-variant constructor.
    Ctor(DefId),
    /// A record field access `e.field`.
    Field(Symbol),
    /// A record field of function type, called `e.field(args)`.
    FieldCall(Symbol),
    /// A trait method, resolved through a concrete instance or a generic bound.
    TraitMethod {
        /// The trait the method belongs to.
        trait_def: DefId,
        /// The method name.
        method: Symbol,
        /// The concrete instance `(trait, head)` when the receiver type is
        /// known; `None` when resolved through a generic bound (see
        /// `bound_index`).
        instance: Option<(DefId, DefId)>,
        /// The index of the satisfying bound on the enclosing declaration's
        /// generic parameter, when resolved through a bound rather than a
        /// concrete instance.
        bound_index: Option<usize>,
    },
    /// A local binding (parameter, `let`, pattern, or lambda parameter).
    Local,
    /// A permissively-typed unresolved name (a prelude/foreign convention name
    /// that has no declared signature). Typed as a fresh variable; no error.
    Unknown,
}

/// A trait-dictionary obligation of a bound-polymorphic call: the site needs a
/// dictionary witnessing `trait_def` for `ty`.
#[derive(Debug, Clone)]
pub struct DictReq {
    /// The call site the obligation arose at.
    pub site: ExprId,
    /// The required trait.
    pub trait_def: DefId,
    /// The type the dictionary is for (may still contain variables).
    pub ty: Ty,
}

/// One `do`/`?`/`!`/`try`/`await`/`pure`/`match` site, tagged for M5.
#[derive(Debug, Clone)]
pub struct DeferredSite {
    /// The expression node.
    pub site: ExprId,
    /// Which deferred construct it is.
    pub kind: DeferKind,
}

/// The kind of an M5-deferred construct.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeferKind {
    /// A `do { … }` block.
    Do,
    /// The `?` propagation operator.
    Try,
    /// The `!` unwrap-or-panic operator.
    Unwrap,
    /// A `try e` exception-discharge expression.
    TryExpr,
    /// An `await e` expression.
    Await,
    /// A `pure(e)` expression outside a `do` block.
    Pure,
    /// A `match` scrutinee (exhaustiveness is M5's).
    Match,
    /// An effect-only `for` spine statement.
    ForSpine,
}

/// A decoded literal value, for codegen.
#[derive(Debug, Clone, PartialEq)]
pub enum LitVal {
    /// A parsed integer (the source digits; stored as `i128` to hold the safe
    /// range without loss).
    Int(i128),
    /// A parsed float.
    Number(f64),
    /// An unescaped string (quotes removed, escapes decoded).
    Str(String),
    /// A decoded character.
    Char(char),
    /// A boolean.
    Bool(bool),
    /// The unit value.
    Unit,
}

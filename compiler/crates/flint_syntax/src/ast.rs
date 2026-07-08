//! The untyped abstract syntax tree for Flint (M2).
//!
//! ## Arena design
//!
//! The tree is stored in a per-file [`Ast`] arena. Nodes are addressed by
//! typed, copyable indices — [`ExprId`], [`TypeId`], [`PatId`] — each a `u32`
//! index into the corresponding `Vec` inside the [`Ast`]. This keeps nodes
//! flat (no `Box`/heap-per-node), cheap to copy, and cache-friendly, and it
//! lets a child point back at a parent-owned buffer without lifetime noise.
//!
//! Every node stores its own [`Span`]. Identifier text is interned: the tree
//! carries [`Symbol`]s, resolved back to text through the same
//! [`flint_base::Interner`] the lexer used.
//!
//! ## Slice B seam
//!
//! Milestone slice A (this module) covers **types, patterns, expressions,
//! statements, and blocks**. Slice B adds declarations, imports, and modules.
//! That extension is purely *additive*: slice B introduces a `DeclId` index and
//! a `decls: Vec<Decl>` arena field on [`Ast`] (plus `push_decl`/`decl`
//! accessors mirroring the ones here) without touching any existing variant.
//! The expression/type/pattern arenas and their node shapes are frozen.

use flint_base::{Span, Symbol};

/// Index of an [`Expr`] in an [`Ast`]'s expression arena.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ExprId(pub u32);

/// Index of a [`Type`] in an [`Ast`]'s type arena.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TypeId(pub u32);

/// Index of a [`Pat`] in an [`Ast`]'s pattern arena.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PatId(pub u32);

/// Index of a [`Decl`] in an [`Ast`]'s declaration arena (slice B).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DeclId(pub u32);

/// The per-file syntax arena.
///
/// Owns the flat storage for every expression, type, and pattern node parsed
/// from one file. Indices returned by the `push_*` methods are stable for the
/// arena's lifetime (the vectors only ever grow).
#[derive(Debug, Default, Clone)]
pub struct Ast {
    exprs: Vec<Expr>,
    types: Vec<Type>,
    pats: Vec<Pat>,
    decls: Vec<Decl>,
}

impl Ast {
    /// A fresh, empty arena.
    pub fn new() -> Ast {
        Ast::default()
    }

    /// Append an expression node, returning its stable id.
    pub fn push_expr(&mut self, e: Expr) -> ExprId {
        let id = ExprId(self.exprs.len() as u32);
        self.exprs.push(e);
        id
    }

    /// Append a type node, returning its stable id.
    pub fn push_type(&mut self, t: Type) -> TypeId {
        let id = TypeId(self.types.len() as u32);
        self.types.push(t);
        id
    }

    /// Append a pattern node, returning its stable id.
    pub fn push_pat(&mut self, p: Pat) -> PatId {
        let id = PatId(self.pats.len() as u32);
        self.pats.push(p);
        id
    }

    /// Borrow an expression node by id.
    pub fn expr(&self, id: ExprId) -> &Expr {
        &self.exprs[id.0 as usize]
    }

    /// Overwrite an expression node in place (used by the fixity pass to replace
    /// a flat `OpChain` with its reassociated tree without invalidating any
    /// existing [`ExprId`] that referenced the chain).
    pub fn set_expr(&mut self, id: ExprId, e: Expr) {
        self.exprs[id.0 as usize] = e;
    }

    /// Borrow a type node by id.
    pub fn type_(&self, id: TypeId) -> &Type {
        &self.types[id.0 as usize]
    }

    /// Borrow a pattern node by id.
    pub fn pat(&self, id: PatId) -> &Pat {
        &self.pats[id.0 as usize]
    }

    /// Number of expression nodes.
    pub fn expr_count(&self) -> usize {
        self.exprs.len()
    }

    /// Number of type nodes.
    pub fn type_count(&self) -> usize {
        self.types.len()
    }

    /// Number of pattern nodes.
    pub fn pat_count(&self) -> usize {
        self.pats.len()
    }

    /// Append a declaration node, returning its stable id.
    pub fn push_decl(&mut self, d: Decl) -> DeclId {
        let id = DeclId(self.decls.len() as u32);
        self.decls.push(d);
        id
    }

    /// Borrow a declaration node by id.
    pub fn decl(&self, id: DeclId) -> &Decl {
        &self.decls[id.0 as usize]
    }

    /// Number of declaration nodes.
    pub fn decl_count(&self) -> usize {
        self.decls.len()
    }
}

// ============================================================================
// Types
// ============================================================================

/// A type expression (grammar `Type` / `FnType` / `AppType` / `TypeAtom`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Type {
    pub kind: TypeKind,
    pub span: Span,
}

/// The shape of a [`Type`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeKind {
    /// A function type `Params -> Ret throws? E`.
    ///
    /// `params` is empty for the nullary form `() -> T`. `throws` is the
    /// exception effect bound to *this* arrow (grammar: "binds to the nearest
    /// arrow; parenthesize for other groupings").
    Fn {
        params: Vec<TypeId>,
        ret: TypeId,
        throws: Option<TypeId>,
    },
    /// A nominal type application: a dotted, module-qualified head followed by
    /// optional type arguments — `Result<Option<Int>, E>`, `Types.Waypoint`.
    ///
    /// `head` is a non-empty path of `Upper` segments (`["Std", "Array"]`);
    /// `args` is empty when there are no `<...>`.
    App {
        head: Vec<PathSeg>,
        args: Vec<TypeId>,
    },
    /// A record type `{ x: Int, export y: String | r }`.
    Record {
        fields: Vec<RecordTypeField>,
        /// The row-polymorphic tail `| r` (grammar `RowTail`), if present.
        row_tail: Option<Symbol>,
    },
    /// A tuple type `(A, B, ...)` (arity >= 2).
    Tuple(Vec<TypeId>),
    /// A lowercase type variable (grammar `Ident` in type position).
    Var(Symbol),
    /// A parse error placeholder, so recovery can keep a well-formed tree.
    Error,
}

/// One segment of a dotted `Upper` path, with its own span.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PathSeg {
    pub name: Symbol,
    pub span: Span,
}

/// A field of a [`TypeKind::Record`] (grammar `RecordFieldT`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordTypeField {
    /// Per-field `export` marker (grammar: makes the record abstract).
    pub exported: bool,
    pub name: Symbol,
    pub ty: TypeId,
    pub span: Span,
}

// ============================================================================
// Patterns
// ============================================================================

/// A pattern (grammar `Pattern`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pat {
    pub kind: PatKind,
    pub span: Span,
}

/// The shape of a [`Pat`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatKind {
    /// The wildcard `_`.
    Wildcard,
    /// A literal pattern.
    Lit(Lit),
    /// A binding pattern: `x` binds a name (grammar `Ident`).
    Bind(Symbol),
    /// An enum-variant pattern `Upper` with an optional tuple payload
    /// `Upper(p1, ..)`.
    Variant { name: Symbol, payload: Vec<PatId> },
    /// A record pattern `{ x, y: p, .. }`.
    Record {
        fields: Vec<FieldPat>,
        /// Trailing `..` rest.
        has_rest: bool,
    },
    /// An array pattern `[p1, p2, ..]`.
    Array {
        elems: Vec<PatId>,
        /// Trailing `..` rest.
        has_rest: bool,
    },
    /// A tuple pattern `(p1, p2, ...)` (arity >= 2).
    Tuple(Vec<PatId>),
    /// A parse error placeholder.
    Error,
}

/// A field of a record pattern (grammar `FieldPat`): `x` (shorthand) or
/// `x: pat`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldPat {
    pub name: Symbol,
    /// `None` for the shorthand `{ x }` (binds `x`); `Some` for `{ x: pat }`.
    pub pat: Option<PatId>,
    pub span: Span,
}

// ============================================================================
// Literals
// ============================================================================

/// A literal value (grammar `Literal`), minus interpolated strings which are an
/// [`ExprKind`] because they contain sub-expressions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lit {
    /// `IntLit` — the interned digit text (kept as text; numeric parsing is a
    /// later concern).
    Int(Symbol),
    /// `NumberLit` — the interned float text.
    Number(Symbol),
    /// A non-interpolated `StrLit` — the interned source text *including* the
    /// surrounding quotes (raw; unescaping is a later concern).
    Str(Symbol),
    /// `CharLit` — the interned source text including the quotes.
    Char(Symbol),
    /// `true` / `false`.
    Bool(bool),
    /// The unit literal `()`.
    Unit,
}

// ============================================================================
// Expressions
// ============================================================================

/// An expression (grammar `Expr` and everything below it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

/// A single link in a flat operator chain: the operator symbol plus the operand
/// to its right.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpLink {
    pub op: Symbol,
    pub op_span: Span,
    pub rhs: ExprId,
}

/// The built-in binary operators, ordered by the precedence tower (grammar
/// `OrExpr` .. `MulExpr`). Each level is kept as its own left-associative
/// [`ExprKind::Binary`] node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    /// `or`
    Or,
    /// `and`
    And,
    /// `==`
    Eq,
    /// `!=`
    Ne,
    /// `<`
    Lt,
    /// `<=`
    Le,
    /// `>`
    Gt,
    /// `>=`
    Ge,
    /// `++`
    Concat,
    /// `+`
    Add,
    /// `-`
    Sub,
    /// `*`
    Mul,
    /// `/`
    Div,
    /// `%`
    Rem,
}

impl BinOp {
    /// A short stable name for the debug printer / tests.
    pub fn name(self) -> &'static str {
        match self {
            BinOp::Or => "or",
            BinOp::And => "and",
            BinOp::Eq => "==",
            BinOp::Ne => "!=",
            BinOp::Lt => "<",
            BinOp::Le => "<=",
            BinOp::Gt => ">",
            BinOp::Ge => ">=",
            BinOp::Concat => "++",
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::Rem => "%",
        }
    }
}

/// Prefix unary operators (grammar `UnaryExpr`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnOp {
    /// `-x`
    Neg,
    /// `not x`
    Not,
}

impl UnOp {
    /// A short stable name for the debug printer / tests.
    pub fn name(self) -> &'static str {
        match self {
            UnOp::Neg => "neg",
            UnOp::Not => "not",
        }
    }
}

/// A piece of an interpolated string literal (grammar `StringLit` with
/// `Interp`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StrPart {
    /// A literal text run (the interned source text of a `StrBegin`/`StrMid`/
    /// `StrEnd` piece, delimiters included as the lexer produced them).
    Str(Symbol),
    /// An interpolated `${expr}`.
    Expr(ExprId),
}

/// A record-construction / record-literal field (grammar `RecordAssign`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldInit {
    pub name: Symbol,
    /// `None` for shorthand `{ x }` (means `{ x: x }`); `Some` for `{ x: e }`.
    pub value: Option<ExprId>,
    pub span: Span,
}

/// The shape of an [`Expr`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExprKind {
    // ---- literals & names --------------------------------------------------
    /// A simple literal.
    Lit(Lit),
    /// An interpolated string `"a ${x} b"`.
    InterpStr(Vec<StrPart>),
    /// A backtick template literal `` `a ${x} b` `` (grammar `TemplateLit`).
    /// Like [`ExprKind::InterpStr`] it interleaves literal text runs with
    /// interpolated `${expr}`s, but the literal runs carry the raw source text
    /// (delimiters included) and the emitter reproduces them byte-for-byte as a
    /// JS template literal. A template with no interpolation is a single
    /// [`StrPart::Str`] part.
    Template(Vec<StrPart>),
    /// A lowercase identifier reference (grammar `Ident`).
    Ident(Symbol),
    /// A dotted `Upper` path used as a value: a variant/constructor reference,
    /// optionally with type arguments — `None`, `Some`, `Editor.Doc`,
    /// `Vec<Int>` (as a value head). Record construction attaches via
    /// [`ExprKind::Record`]'s `ctor` field, not here.
    Ctor {
        path: Vec<PathSeg>,
        type_args: Vec<TypeId>,
    },

    // ---- operators ---------------------------------------------------------
    /// A FLAT user-operator chain (grammar `OpExpr`): `first op1 e1 op2 e2 ...`.
    /// Kept flat and re-associated later by the in-scope fixities.
    OpChain { first: ExprId, rest: Vec<OpLink> },
    /// A built-in binary operator application (one tower level, left-assoc).
    Binary { op: BinOp, lhs: ExprId, rhs: ExprId },
    /// A prefix unary operator.
    Unary { op: UnOp, operand: ExprId },

    // ---- postfix -----------------------------------------------------------
    /// `e?` — propagate Result/Option.
    Try(ExprId),
    /// `e!` — unwrap-or-panic.
    Unwrap(ExprId),
    /// A call `e(args)`.
    Call { callee: ExprId, args: Vec<ExprId> },
    /// Field access / UFCS method `e.field`.
    Field { base: ExprId, name: Symbol },
    /// Index `e[i]`.
    Index { base: ExprId, index: ExprId },

    // ---- compound / primary ------------------------------------------------
    /// A parenthesized expression `(e)`. Kept as its own node so the printer
    /// and later passes can see the grouping.
    Paren(ExprId),
    /// A tuple `(a, b, ...)` (arity >= 2).
    Tuple(Vec<ExprId>),
    /// A record literal `{ x: 1, y }` or record construction `Upper { .. }`.
    Record {
        /// `Some(path)` for constructor form `User { .. }`; `None` for a bare
        /// record literal `{ .. }`.
        ctor: Option<Vec<PathSeg>>,
        fields: Vec<FieldInit>,
        /// Functional-update spread `..base`, if present.
        spread: Option<ExprId>,
    },
    /// An array `[a, b, ...]`.
    Array(Vec<ExprId>),
    /// `if cond { .. } else ..` — an `else` is either another `IfExpr` (else-if
    /// chain) or a block.
    If {
        cond: ExprId,
        then_block: Block,
        else_: Option<ExprId>,
    },
    /// `match scrutinee { arms }`.
    Match {
        scrutinee: ExprId,
        arms: Vec<MatchArm>,
    },
    /// `do { stmts trailing }`.
    Do {
        stmts: Vec<DoStmt>,
        trailing: ExprId,
    },
    /// `pure(e)`.
    Pure(ExprId),
    /// `try operand`.
    TryExpr(ExprId),
    /// `try { .. } catch (e: T) { .. }` — the typed-exception handling block
    /// (grammar `TryCatchExpr`). Both blocks produce the same type (like
    /// `if`/`else`); the `catch` binds `binder: catch_ty` inside its block.
    TryCatch {
        try_block: Block,
        binder: Symbol,
        catch_ty: TypeId,
        catch_block: Block,
    },
    /// `await operand`.
    Await(ExprId),
    /// A lambda `|params| body`.
    Lambda {
        params: Vec<LambdaParam>,
        body: ExprId,
    },
    /// A dynamic import `import(A.B)`.
    DynImport(Vec<PathSeg>),
    /// A brace-delimited block used as an expression value.
    Block(Block),

    /// A parse error placeholder.
    Error,
}

/// One arm of a `match` (grammar `MatchArm`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchArm {
    pub pat: PatId,
    /// The optional `if guard`.
    pub guard: Option<ExprId>,
    /// The arm body: an expression (which may itself be a block expression).
    pub body: ExprId,
    pub span: Span,
}

/// A lambda parameter (grammar `LambdaParam`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LambdaParam {
    /// `None` for the wildcard `_` param; `Some` for a named param.
    pub name: Option<Symbol>,
    /// The optional `: Type` annotation.
    pub ty: Option<TypeId>,
    pub span: Span,
}

// ============================================================================
// Statements & blocks
// ============================================================================

/// A block `{ stmts trailing? }` (grammar `Block`). The trailing expression is
/// the block's value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub trailing: Option<ExprId>,
    pub span: Span,
}

/// A statement inside a [`Block`] (grammar `Statement`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stmt {
    /// `let pat: Type? = expr`.
    Let {
        pat: PatId,
        ty: Option<TypeId>,
        value: ExprId,
        span: Span,
    },
    /// `for pat in iter { body }`.
    For {
        pat: PatId,
        iter: ExprId,
        body: Block,
        span: Span,
    },
    /// `return expr?`.
    Return { value: Option<ExprId>, span: Span },
    /// A bare expression statement.
    Expr(ExprId),
}

// ============================================================================
// Declarations, imports, modules (slice B)
// ============================================================================

/// A whole parsed module file (grammar `Module`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    /// The `module A.B.C` header path.
    pub module_path: Vec<PathSeg>,
    /// The header's span (the `module ... path` line).
    pub module_span: Span,
    /// `import ...` lines, in order.
    pub imports: Vec<Import>,
    /// Top-level declarations, in order.
    pub decls: Vec<DeclId>,
}

/// One `import` line (grammar `Import`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Import {
    pub path: Vec<PathSeg>,
    pub tail: Option<ImportTail>,
    /// `with { key: "str", .. }` typed-asset attributes.
    pub attrs: Vec<ImportAttr>,
    pub span: Span,
}

/// The tail of an import (grammar `ImportTail`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportTail {
    /// `as Upper` — namespace import.
    Alias(Symbol),
    /// `(item, item as x, ...)` — selective import.
    Items(Vec<ImportItem>),
}

/// One selected item in an `(a, B as C)` import list (grammar `ImportItem`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportItem {
    pub name: Symbol,
    /// The renamed local name (`as x`), if present.
    pub alias: Option<Symbol>,
    pub span: Span,
}

/// One `key: "string"` attribute (grammar `AttrItem`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportAttr {
    pub key: Symbol,
    /// The raw string literal source text (quotes included), as interned.
    pub value: Symbol,
    pub span: Span,
}

/// A top-level declaration (grammar `Declaration`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decl {
    pub kind: DeclKind,
    /// Whether the declaration was written `export ...` (grammar `Visibility`).
    /// Re-exports (`export { .. }`) are their own [`DeclKind::ReExport`] and
    /// leave this `false`.
    pub exported: bool,
    pub span: Span,
}

/// The shape of a [`Decl`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeclKind {
    /// `type Upper Generics? = Type` (grammar `TypeAlias`).
    TypeAlias {
        name: Symbol,
        generics: Vec<GenericParam>,
        ty: TypeId,
    },
    /// `type Upper Generics? = RecordType` (grammar `RecordDecl`). The body is
    /// a [`TypeKind::Record`].
    Record {
        name: Symbol,
        generics: Vec<GenericParam>,
        body: TypeId,
    },
    /// `enum Upper Generics? { Variant, .. }` (grammar `EnumDecl`).
    Enum {
        name: Symbol,
        generics: Vec<GenericParam>,
        variants: Vec<Variant>,
    },
    /// `trait Upper TraitGenerics? { TraitItem* }` (grammar `TraitDecl`).
    Trait {
        name: Symbol,
        generics: Vec<TraitGenericParam>,
        items: Vec<TraitItem>,
    },
    /// `impl Generics? Upper<ImplTarget> { ImplFn* }` (grammar `ImplDecl`).
    Impl {
        generics: Vec<GenericParam>,
        trait_name: Symbol,
        target: ImplTarget,
        items: Vec<FnDecl>,
    },
    /// A function declaration (grammar `FnDecl`).
    Fn(FnDecl),
    /// `let Ident : Type = Expr` at module scope (grammar `LetDecl`).
    Let {
        name: Symbol,
        ty: TypeId,
        value: ExprId,
    },
    /// A `foreign ...` declaration (grammar `ForeignDecl`).
    Foreign(ForeignDecl),
    /// `derive impl Upper<Upper>` (grammar `DeriveDecl`).
    Derive { trait_name: Symbol, ty_name: Symbol },
    /// `(infixl|infixr|infix) IntLit FixityTarget as OpSym` (grammar
    /// `FixityDecl`).
    Fixity {
        assoc: FixityAssoc,
        /// The precedence digits' source text, interned (0..9).
        prec: Symbol,
        /// The aliased function name (the `FixityTarget` ident).
        function: Symbol,
        /// Whether the target carried a hole marker `(_, ...)` (grammar
        /// `HoleMarker`): the left operand splices into a right-hand call's
        /// first argument slot.
        has_hole: bool,
        /// The operator symbol being defined.
        op: Symbol,
    },
    /// `module Upper { Declaration* }` — a nested module block.
    ModuleBlock { name: Symbol, decls: Vec<DeclId> },
    /// `export { .. } from ..?` / `export * from ..` (grammar `ExportDecl`).
    ReExport(ReExport),
    /// A parse-error placeholder for a declaration, so recovery keeps a
    /// well-formed file.
    Error,
}

/// Associativity keyword of a fixity declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixityAssoc {
    /// `infixl`
    Left,
    /// `infixr`
    Right,
    /// `infix` (non-associative)
    None,
}

/// A generic type parameter with optional bounds (grammar `GenericParam`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenericParam {
    pub name: Symbol,
    /// The `T: Eq + Show` bounds (each an `Upper`), empty if unbounded.
    pub bounds: Vec<Symbol>,
    pub span: Span,
}

/// A trait-head generic param (grammar `TraitGenericParam`): like
/// [`GenericParam`] but may carry constructor holes `M<_>` / `M<_, _>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraitGenericParam {
    pub name: Symbol,
    /// The number of `_` holes in `M<_, _>` (`0` if no `<...>` was written).
    /// Non-zero means this parameter is a type constructor of that arity.
    pub holes: u32,
    pub bounds: Vec<Symbol>,
    pub span: Span,
}

/// One enum variant (grammar `Variant`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Variant {
    /// Per-variant `export` marker (grammar: makes the constructor public).
    pub exported: bool,
    pub name: Symbol,
    pub payload: VariantPayload,
    pub span: Span,
}

/// A variant's payload (grammar `VariantPayload`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VariantPayload {
    /// No payload — a nullary variant.
    None,
    /// `(A, B, ...)` — a positional tuple payload.
    Tuple(Vec<TypeId>),
    /// A `{ .. }` record payload (a [`TypeKind::Record`]).
    Record(TypeId),
}

/// One method in a trait body (grammar `TraitItem`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraitItem {
    pub name: MethodName,
    pub generics: Vec<GenericParam>,
    pub params: Vec<Param>,
    pub ret: TypeId,
    pub throws: Option<TypeId>,
    /// An optional default body: a block or `= expr`.
    pub default: Option<ExprId>,
    pub span: Span,
}

/// A function declaration (grammar `FnDecl` / `ImplFn`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FnDecl {
    pub is_async: bool,
    pub name: MethodName,
    pub generics: Vec<GenericParam>,
    pub params: Vec<Param>,
    pub ret: TypeId,
    pub throws: Option<TypeId>,
    /// The body: a block expression or a `= expr`. `None` only appears in a
    /// trait item (represented as [`TraitItem`], not here).
    pub body: ExprId,
    pub span: Span,
}

/// A `foreign` declaration body (grammar `ForeignDecl`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForeignDecl {
    /// `foreign async? function Ident Generics? (Params?) -> Type Throws?`
    /// (grammar `ForeignFn`) — signature only, no body.
    Fn {
        is_async: bool,
        name: Symbol,
        generics: Vec<GenericParam>,
        params: Vec<Param>,
        ret: TypeId,
        throws: Option<TypeId>,
    },
    /// `foreign let Ident : Type` (grammar `ForeignLet`).
    Let { name: Symbol, ty: TypeId },
    /// `foreign type Upper Generics?` (grammar `ForeignType`) — opaque.
    Type {
        name: Symbol,
        generics: Vec<GenericParam>,
    },
}

/// A method or function name (grammar `MethodName = Ident | "pure"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MethodName {
    /// An ordinary identifier.
    Ident(Symbol),
    /// The reserved word `pure`, legal as a method name in decl position.
    Pure,
}

/// A function parameter (grammar `Param = Ident ":" Type`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Param {
    pub name: Symbol,
    pub ty: TypeId,
    pub span: Span,
}

/// An impl target — a nominal head with optional `<ImplArg, ..>` args
/// (grammar `ImplTarget` / `ImplArgs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImplTarget {
    pub head: Symbol,
    pub args: Vec<ImplArg>,
    pub span: Span,
}

/// One impl-target argument (grammar `ImplArg = "_" | Type`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImplArg {
    /// A constructor hole `_` (legal only at this level).
    Hole,
    /// An ordinary type argument.
    Type(TypeId),
}

/// A re-export declaration (grammar `ExportDecl` / `ExportSpec`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReExport {
    /// The selected items. Empty when `star` is set.
    pub items: Vec<ExportItem>,
    /// Whether this is the `export * from ..` form.
    pub star: bool,
    /// The `from ModulePath` source, if present.
    pub from: Option<Vec<PathSeg>>,
    pub span: Span,
}

/// One item of an `export { .. }` list (grammar `ExportItem`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportItem {
    pub name: Symbol,
    /// The `as` rename target, if present.
    pub alias: Option<Symbol>,
    /// Whether the item was written `type Upper` (opaque type re-export).
    pub is_type: bool,
    pub span: Span,
}

/// A statement inside a `do` block (grammar `DoStmt`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DoStmt {
    /// `let pat <- expr` — a monadic bind.
    Bind {
        pat: PatId,
        value: ExprId,
        span: Span,
    },
    /// `let pat = expr` — a pure let.
    Let {
        pat: PatId,
        value: ExprId,
        span: Span,
    },
    /// A spine `for pat in iter { body }` (Effect do blocks only).
    For {
        pat: PatId,
        iter: ExprId,
        body: Block,
        span: Span,
    },
    /// A bare expression statement.
    Expr(ExprId),
}

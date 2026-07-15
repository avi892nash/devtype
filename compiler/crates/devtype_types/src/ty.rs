//! The DevType type representation (`Ty`), kinds, unification, and a
//! `Display`-quality type printer (M4 slice A).
//!
//! This module is deliberately **usable without the checker**: it depends only
//! on `devtype_base` (for [`DefId`]/[`Symbol`]/[`Interner`]). Signature lowering,
//! the kind/coherence tables, and everything that needs name *resolution* live
//! in `devtype_check`; the raw type algebra and its unifier live here so a later
//! typed-`.dti` reader can reuse them.
//!
//! ## Design
//!
//! - Nominal types are [`Ty::Ctor`] with a [`DefId`] head and argument list —
//!   `Option<Int>` is `Ctor(Option, [Ctor(Int, [])])`. Builtins (`Int`,
//!   `Array`, …) are just ctors whose head is a real std `DefId` or a synthetic
//!   builtin id assigned by the checker; nothing here special-cases them.
//! - Function, tuple, and record shapes get their own variants (they have no
//!   nominal head, so they are not coherence keys).
//! - [`Ty::CtorParam`] is a trait constructor parameter `M` (from
//!   `trait Monad<M<_>>`) applied to arguments — `M<A>` inside a trait item.
//! - Type variables are [`TyVarId`]; records carry an optional row variable
//!   for extensibility (`{ x: Int | r }`).
//!
//! Boxed, not interned — slice A keeps it simple (no arena yet).

use std::collections::BTreeMap;
use std::fmt::Write as _;

use devtype_base::{DefId, Interner, Symbol};

/// A type variable identity (a bound generic, or a fresh unification variable).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TyVarId(pub u32);

/// A trait constructor-parameter identity, scoped to a single trait declaration
/// (`M` in `trait Monad<M<_>>` is param 0). Used only inside trait-item
/// signatures, where a constructor param appears applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CtorParamId(pub u32);

/// A DevType type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ty {
    /// A nominal type application `Head<args…>`. `args` is empty for a nullary
    /// type. The head is a `DefId` (a real declaration or a synthetic builtin).
    Ctor { head: DefId, args: Vec<Ty> },
    /// A type variable (a bound generic parameter or a unification variable).
    Var(TyVarId),
    /// A function type `(params…) -> ret throws?`.
    Fn {
        params: Vec<Ty>,
        ret: Box<Ty>,
        throws: Option<Box<Ty>>,
    },
    /// A tuple type `(A, B, …)` (arity >= 2).
    Tuple(Vec<Ty>),
    /// A record type. `fields` is kept **sorted by field name** so structural
    /// comparison and unification are position-independent. `row` is the
    /// optional row variable of an open record `{ … | r }`.
    Record {
        fields: Vec<(Symbol, Ty)>,
        row: Option<TyVarId>,
    },
    /// A trait constructor parameter applied to arguments: `M<A>` where `M` is
    /// declared `trait Monad<M<_>>`. Only appears in trait-item signatures.
    CtorParam { param: CtorParamId, args: Vec<Ty> },
    /// A placeholder for an un-lowerable / erroneous type (keeps checking going
    /// without cascading; unifies with anything).
    Error,
}

impl Ty {
    /// A nullary nominal type `Head`.
    pub fn ctor0(head: DefId) -> Ty {
        Ty::Ctor {
            head,
            args: Vec::new(),
        }
    }

    /// A nominal type `Head<args…>`.
    pub fn ctor(head: DefId, args: Vec<Ty>) -> Ty {
        Ty::Ctor { head, args }
    }

    /// Build a record from unsorted fields, sorting by name for canonical form.
    pub fn record(mut fields: Vec<(Symbol, Ty)>, row: Option<TyVarId>, interner: &Interner) -> Ty {
        fields.sort_by(|a, b| interner.resolve(a.0).cmp(&interner.resolve(b.0)));
        Ty::Record { fields, row }
    }

    /// Whether this is the error placeholder.
    pub fn is_error(&self) -> bool {
        matches!(self, Ty::Error)
    }

    /// The nominal head constructor of a type, if it has one (after the caller
    /// has expanded any top-level alias). Used for coherence keying and `do`
    /// head recognition.
    pub fn head_ctor(&self) -> Option<DefId> {
        match self {
            Ty::Ctor { head, .. } => Some(*head),
            _ => None,
        }
    }

    /// Collect the free type variables appearing in this type into `out`.
    pub fn free_vars(&self, out: &mut Vec<TyVarId>) {
        match self {
            Ty::Var(v) => out.push(*v),
            Ty::Ctor { args, .. } | Ty::CtorParam { args, .. } | Ty::Tuple(args) => {
                for a in args {
                    a.free_vars(out);
                }
            }
            Ty::Fn {
                params,
                ret,
                throws,
            } => {
                for p in params {
                    p.free_vars(out);
                }
                ret.free_vars(out);
                if let Some(t) = throws {
                    t.free_vars(out);
                }
            }
            Ty::Record { fields, row } => {
                for (_, t) in fields {
                    t.free_vars(out);
                }
                if let Some(r) = row {
                    out.push(*r);
                }
            }
            Ty::Error => {}
        }
    }

    /// The largest [`TyVarId`] mentioned anywhere in this type, plus one — a
    /// safe seed for allocating fresh variables that cannot collide. Public
    /// alias for downstream checkers seeding their own unifier.
    pub fn max_var_plus_one_pub(&self) -> u32 {
        self.max_var_plus_one()
    }

    /// The largest [`TyVarId`] mentioned anywhere in this type, plus one — a
    /// safe seed for allocating fresh variables that cannot collide.
    fn max_var_plus_one(&self) -> u32 {
        let mut vs = Vec::new();
        self.free_vars(&mut vs);
        vs.into_iter().map(|v| v.0 + 1).max().unwrap_or(0)
    }
}

// ============================================================================
// Kinds
// ============================================================================

/// The kind of a type constructor: a proper type, or an n-ary constructor.
///
/// DevType's kinds are *declared syntactically, never inferred*
/// (`docs/guide/13-do-notation.md`, HKT-lite kinds): a `type`/`enum`/`foreign type` with `n`
/// generic parameters has kind `Ctor(n)` (or `Type` when `n == 0`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A proper type `*` (`Int`, `Option<Int>`, a fully-applied ctor).
    Type,
    /// An n-ary type constructor awaiting `n` arguments (`Option` is
    /// `Ctor(1)`, `Result` is `Ctor(2)`).
    Ctor(u32),
}

impl Kind {
    /// The declared arity (0 for a proper type).
    pub fn arity(self) -> u32 {
        match self {
            Kind::Type => 0,
            Kind::Ctor(n) => n,
        }
    }

    /// Whether this kind is a proper type (arity 0).
    pub fn is_type(self) -> bool {
        matches!(self, Kind::Type)
    }
}

impl std::fmt::Display for Kind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Kind::Type => f.write_str("Type"),
            Kind::Ctor(0) => f.write_str("Type"),
            Kind::Ctor(n) => {
                for _ in 0..*n {
                    f.write_str("Type -> ")?;
                }
                f.write_str("Type")
            }
        }
    }
}

// ============================================================================
// Unification
// ============================================================================

/// A substitution: a mapping from unification variables to types. Row variables
/// bound during record unification live in the same map (bound to a partial
/// [`Ty::Record`] carrying the leftover fields).
#[derive(Debug, Clone, Default)]
pub struct Subst {
    map: BTreeMap<TyVarId, Ty>,
}

impl Subst {
    /// An empty substitution.
    pub fn new() -> Subst {
        Subst::default()
    }

    /// The type bound to `v`, if any.
    pub fn get(&self, v: TyVarId) -> Option<&Ty> {
        self.map.get(&v)
    }

    /// Whether `v` is bound.
    pub fn is_bound(&self, v: TyVarId) -> bool {
        self.map.contains_key(&v)
    }

    /// Number of bindings.
    pub fn len(&self) -> usize {
        self.map.len()
    }

    /// Whether the substitution is empty.
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Follow variable bindings at the top of `t` until a non-bound variable or
    /// a non-variable is reached (path-compression-free; linear per the docs).
    pub fn prune(&self, t: &Ty) -> Ty {
        let mut cur = t.clone();
        while let Ty::Var(v) = cur {
            match self.map.get(&v) {
                Some(next) => cur = next.clone(),
                None => return Ty::Var(v),
            }
        }
        cur
    }

    /// Fully apply the substitution throughout `t` (a "zonk"): every bound
    /// variable is replaced by its (recursively substituted) binding.
    pub fn apply(&self, t: &Ty) -> Ty {
        match self.prune(t) {
            Ty::Var(v) => Ty::Var(v),
            Ty::Ctor { head, args } => Ty::Ctor {
                head,
                args: args.iter().map(|a| self.apply(a)).collect(),
            },
            Ty::CtorParam { param, args } => Ty::CtorParam {
                param,
                args: args.iter().map(|a| self.apply(a)).collect(),
            },
            Ty::Fn {
                params,
                ret,
                throws,
            } => Ty::Fn {
                params: params.iter().map(|p| self.apply(p)).collect(),
                ret: Box::new(self.apply(&ret)),
                throws: throws.map(|t| Box::new(self.apply(&t))),
            },
            Ty::Tuple(es) => Ty::Tuple(es.iter().map(|e| self.apply(e)).collect()),
            Ty::Record { fields, row } => {
                // Applying the row variable may reveal more fields; merge them.
                let mut out: Vec<(Symbol, Ty)> =
                    fields.iter().map(|(n, t)| (*n, self.apply(t))).collect();
                let mut new_row = None;
                if let Some(r) = row {
                    match self.prune(&Ty::Var(r)) {
                        Ty::Var(rv) => new_row = Some(rv),
                        Ty::Record {
                            fields: rf,
                            row: rr,
                        } => {
                            for (n, t) in rf {
                                out.push((n, self.apply(&t)));
                            }
                            new_row = rr;
                        }
                        // A row var bound to a non-record is a bug elsewhere;
                        // keep the explicit fields and drop the row.
                        _ => {}
                    }
                }
                out.sort_by(|a, b| a.0 .0.cmp(&b.0 .0));
                out.dedup_by(|a, b| a.0 == b.0);
                Ty::Record {
                    fields: out,
                    row: new_row,
                }
            }
            Ty::Error => Ty::Error,
        }
    }

    fn bind(&mut self, v: TyVarId, t: Ty) {
        self.map.insert(v, t);
    }
}

/// A description of why two types failed to unify. Carries the specific
/// mismatched sub-types plus a field path for record contexts, so a diagnostic
/// can point at the exact clash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeError {
    pub kind: TypeErrorKind,
    /// The record-field path from the top-level types down to the clash
    /// (outermost first), for "in field `x.y`" context in messages.
    pub path: Vec<Symbol>,
}

/// The shape of a [`TypeError`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeErrorKind {
    /// Two incompatible types (heads differ, or a scalar clash).
    Mismatch { expected: Ty, found: Ty },
    /// A constructor/function/tuple arity disagreement.
    Arity {
        expected: Ty,
        found: Ty,
        expected_arity: usize,
        found_arity: usize,
    },
    /// A `throws` clause is present on one side and absent on the other.
    ThrowsPresence { expected: Ty, found: Ty },
    /// The occurs check failed — `v` appears inside the type it would bind to
    /// (an infinite type).
    Occurs { var: TyVarId, ty: Ty },
    /// A closed record is missing a field the other side requires.
    MissingField { field: Symbol, in_ty: Ty },
    /// A closed record has an extra field the other closed side lacks.
    ExtraField { field: Symbol, in_ty: Ty },
}

impl TypeError {
    fn new(kind: TypeErrorKind) -> TypeError {
        TypeError {
            kind,
            path: Vec::new(),
        }
    }
    fn in_field(mut self, field: Symbol) -> TypeError {
        self.path.insert(0, field);
        self
    }
}

/// The stateful unifier: owns the growing substitution and a fresh-variable
/// counter (for row-splitting during open/open record unification).
pub struct Unifier {
    subst: Subst,
    next_var: u32,
}

impl Unifier {
    /// A unifier whose fresh variables start above `seed` (typically one past
    /// the largest variable in the types being unified).
    pub fn new(seed: u32) -> Unifier {
        Unifier {
            subst: Subst::new(),
            next_var: seed,
        }
    }

    /// Borrow the current substitution.
    pub fn subst(&self) -> &Subst {
        &self.subst
    }

    /// Consume the unifier, returning the accumulated substitution.
    pub fn into_subst(self) -> Subst {
        self.subst
    }

    fn fresh(&mut self) -> TyVarId {
        let v = TyVarId(self.next_var);
        self.next_var += 1;
        v
    }

    /// Allocate a fresh unification variable (public, for downstream checkers
    /// that drive this unifier directly).
    pub fn fresh_pub(&mut self) -> TyVarId {
        self.fresh()
    }

    /// Unify `a` with `b`, extending the substitution. Syntactic: no subtyping,
    /// no coercions. `Ty::Error` unifies with anything (error recovery).
    pub fn unify(&mut self, a: &Ty, b: &Ty) -> Result<(), TypeError> {
        let a = self.subst.prune(a);
        let b = self.subst.prune(b);
        match (&a, &b) {
            (Ty::Error, _) | (_, Ty::Error) => Ok(()),

            (Ty::Var(x), Ty::Var(y)) if x == y => Ok(()),
            (Ty::Var(x), _) => self.bind_var(*x, &b),
            (_, Ty::Var(y)) => self.bind_var(*y, &a),

            (Ty::Ctor { head: h1, args: a1 }, Ty::Ctor { head: h2, args: a2 }) => {
                if h1 != h2 {
                    return Err(TypeError::new(TypeErrorKind::Mismatch {
                        expected: a.clone(),
                        found: b.clone(),
                    }));
                }
                self.unify_seq(a1, a2, &a, &b)
            }

            (
                Ty::CtorParam {
                    param: p1,
                    args: a1,
                },
                Ty::CtorParam {
                    param: p2,
                    args: a2,
                },
            ) => {
                if p1 != p2 {
                    return Err(TypeError::new(TypeErrorKind::Mismatch {
                        expected: a.clone(),
                        found: b.clone(),
                    }));
                }
                self.unify_seq(a1, a2, &a, &b)
            }

            (
                Ty::Fn {
                    params: p1,
                    ret: r1,
                    throws: t1,
                },
                Ty::Fn {
                    params: p2,
                    ret: r2,
                    throws: t2,
                },
            ) => {
                if p1.len() != p2.len() {
                    return Err(TypeError::new(TypeErrorKind::Arity {
                        expected: a.clone(),
                        found: b.clone(),
                        expected_arity: p1.len(),
                        found_arity: p2.len(),
                    }));
                }
                for (x, y) in p1.iter().zip(p2.iter()) {
                    self.unify(x, y)?;
                }
                self.unify(r1, r2)?;
                match (t1, t2) {
                    (None, None) => Ok(()),
                    (Some(x), Some(y)) => self.unify(x, y),
                    _ => Err(TypeError::new(TypeErrorKind::ThrowsPresence {
                        expected: a.clone(),
                        found: b.clone(),
                    })),
                }
            }

            (Ty::Tuple(e1), Ty::Tuple(e2)) => {
                if e1.len() != e2.len() {
                    return Err(TypeError::new(TypeErrorKind::Arity {
                        expected: a.clone(),
                        found: b.clone(),
                        expected_arity: e1.len(),
                        found_arity: e2.len(),
                    }));
                }
                self.unify_seq(e1, e2, &a, &b)
            }

            (
                Ty::Record {
                    fields: f1,
                    row: r1,
                },
                Ty::Record {
                    fields: f2,
                    row: r2,
                },
            ) => self.unify_records(f1, *r1, f2, *r2, &a, &b),

            _ => Err(TypeError::new(TypeErrorKind::Mismatch {
                expected: a.clone(),
                found: b.clone(),
            })),
        }
    }

    fn unify_seq(
        &mut self,
        a1: &[Ty],
        a2: &[Ty],
        whole_a: &Ty,
        whole_b: &Ty,
    ) -> Result<(), TypeError> {
        if a1.len() != a2.len() {
            return Err(TypeError::new(TypeErrorKind::Arity {
                expected: whole_a.clone(),
                found: whole_b.clone(),
                expected_arity: a1.len(),
                found_arity: a2.len(),
            }));
        }
        for (x, y) in a1.iter().zip(a2.iter()) {
            self.unify(x, y)?;
        }
        Ok(())
    }

    fn bind_var(&mut self, v: TyVarId, t: &Ty) -> Result<(), TypeError> {
        // Occurs check: `v` must not appear in the pruned `t`.
        if self.occurs(v, t) {
            return Err(TypeError::new(TypeErrorKind::Occurs {
                var: v,
                ty: self.subst.apply(t),
            }));
        }
        self.subst.bind(v, t.clone());
        Ok(())
    }

    fn occurs(&self, v: TyVarId, t: &Ty) -> bool {
        let pruned = self.subst.prune(t);
        match pruned {
            Ty::Var(x) => x == v,
            Ty::Ctor { args, .. } | Ty::CtorParam { args, .. } | Ty::Tuple(args) => {
                args.iter().any(|a| self.occurs(v, a))
            }
            Ty::Fn {
                params,
                ret,
                throws,
            } => {
                params.iter().any(|p| self.occurs(v, p))
                    || self.occurs(v, &ret)
                    || throws
                        .as_deref()
                        .map(|t| self.occurs(v, t))
                        .unwrap_or(false)
            }
            Ty::Record { fields, row } => {
                fields.iter().any(|(_, t)| self.occurs(v, t))
                    || row.map(|r| r == v).unwrap_or(false)
            }
            Ty::Error => false,
        }
    }

    /// Record unification per the spec's three cases (closed/closed, one open,
    /// both open). Field lists are sorted by symbol id (canonical form).
    fn unify_records(
        &mut self,
        f1: &[(Symbol, Ty)],
        r1: Option<TyVarId>,
        f2: &[(Symbol, Ty)],
        r2: Option<TyVarId>,
        whole_a: &Ty,
        whole_b: &Ty,
    ) -> Result<(), TypeError> {
        let m1: BTreeMap<Symbol, Ty> = f1.iter().cloned().collect();
        let m2: BTreeMap<Symbol, Ty> = f2.iter().cloned().collect();

        // Unify the shared fields.
        for (name, t1) in &m1 {
            if let Some(t2) = m2.get(name) {
                self.unify(t1, t2).map_err(|e| e.in_field(*name))?;
            }
        }
        let only1: Vec<(Symbol, Ty)> = m1
            .iter()
            .filter(|(n, _)| !m2.contains_key(*n))
            .map(|(n, t)| (*n, t.clone()))
            .collect();
        let only2: Vec<(Symbol, Ty)> = m2
            .iter()
            .filter(|(n, _)| !m1.contains_key(*n))
            .map(|(n, t)| (*n, t.clone()))
            .collect();

        match (r1, r2) {
            // closed / closed — field sets must match exactly.
            (None, None) => {
                if let Some((n, _)) = only2.first() {
                    return Err(TypeError::new(TypeErrorKind::MissingField {
                        field: *n,
                        in_ty: whole_a.clone(),
                    }));
                }
                if let Some((n, _)) = only1.first() {
                    return Err(TypeError::new(TypeErrorKind::ExtraField {
                        field: *n,
                        in_ty: whole_b.clone(),
                    }));
                }
                Ok(())
            }
            // a closed, b open — b's explicit fields must be a subset of a's;
            // a's leftover fields flow into b's row.
            (None, Some(rb)) => {
                if let Some((n, _)) = only2.first() {
                    return Err(TypeError::new(TypeErrorKind::MissingField {
                        field: *n,
                        in_ty: whole_a.clone(),
                    }));
                }
                self.bind_var(
                    rb,
                    &Ty::Record {
                        fields: sorted(only1),
                        row: None,
                    },
                )
            }
            // a open, b closed — symmetric.
            (Some(ra), None) => {
                if let Some((n, _)) = only1.first() {
                    return Err(TypeError::new(TypeErrorKind::MissingField {
                        field: *n,
                        in_ty: whole_b.clone(),
                    }));
                }
                self.bind_var(
                    ra,
                    &Ty::Record {
                        fields: sorted(only2),
                        row: None,
                    },
                )
            }
            // both open — merge; each side's leftover flows into the other's
            // row, both sharing a fresh common tail.
            (Some(ra), Some(rb)) => {
                let fresh = self.fresh();
                self.bind_var(
                    ra,
                    &Ty::Record {
                        fields: sorted(only2),
                        row: Some(fresh),
                    },
                )?;
                self.bind_var(
                    rb,
                    &Ty::Record {
                        fields: sorted(only1),
                        row: Some(fresh),
                    },
                )
            }
        }
    }
}

fn sorted(mut fields: Vec<(Symbol, Ty)>) -> Vec<(Symbol, Ty)> {
    fields.sort_by(|a, b| a.0 .0.cmp(&b.0 .0));
    fields
}

/// Unify two types, returning the resulting substitution or the first error.
/// A convenience over [`Unifier`] that seeds fresh variables safely above both
/// inputs.
pub fn unify(a: &Ty, b: &Ty) -> Result<Subst, TypeError> {
    let seed = a.max_var_plus_one().max(b.max_var_plus_one());
    let mut u = Unifier::new(seed);
    u.unify(a, b)?;
    Ok(u.into_subst())
}

// ============================================================================
// Printing
// ============================================================================

/// Renders a [`Ty`] to a `Display`-quality string for diagnostics. Nominal
/// heads are resolved to their declared names via a caller-supplied lookup
/// (the checker knows `DefId -> name`); type variables render from an optional
/// name map, else as `t{N}`.
pub struct TyPrinter<'a> {
    interner: &'a Interner,
    /// Resolve a nominal/ctor-param head to a printable name.
    head_name: &'a dyn Fn(DefId) -> String,
    /// Optional variable names (bound generics keep their source name).
    var_names: &'a dyn Fn(TyVarId) -> Option<String>,
    /// Constructor-param names (`M`), for trait-item types.
    ctor_param_name: &'a dyn Fn(CtorParamId) -> String,
}

impl<'a> TyPrinter<'a> {
    /// Construct a printer. `head_name` maps a nominal head `DefId` to its
    /// declared name; `var_names` optionally names a type variable;
    /// `ctor_param_name` names a trait constructor parameter.
    pub fn new(
        interner: &'a Interner,
        head_name: &'a dyn Fn(DefId) -> String,
        var_names: &'a dyn Fn(TyVarId) -> Option<String>,
        ctor_param_name: &'a dyn Fn(CtorParamId) -> String,
    ) -> TyPrinter<'a> {
        TyPrinter {
            interner,
            head_name,
            var_names,
            ctor_param_name,
        }
    }

    /// Render a type to a `String`.
    pub fn print(&self, t: &Ty) -> String {
        let mut s = String::new();
        self.write(&mut s, t);
        s
    }

    fn write(&self, s: &mut String, t: &Ty) {
        match t {
            Ty::Ctor { head, args } => {
                s.push_str(&(self.head_name)(*head));
                self.write_args(s, args);
            }
            Ty::CtorParam { param, args } => {
                s.push_str(&(self.ctor_param_name)(*param));
                self.write_args(s, args);
            }
            Ty::Var(v) => {
                let name = (self.var_names)(*v).unwrap_or_else(|| format!("t{}", v.0));
                s.push_str(&name);
            }
            Ty::Fn {
                params,
                ret,
                throws,
            } => {
                s.push('(');
                for (i, p) in params.iter().enumerate() {
                    if i > 0 {
                        s.push_str(", ");
                    }
                    self.write(s, p);
                }
                s.push_str(") -> ");
                self.write(s, ret);
                if let Some(th) = throws {
                    s.push_str(" throws ");
                    self.write(s, th);
                }
            }
            Ty::Tuple(es) => {
                s.push('(');
                for (i, e) in es.iter().enumerate() {
                    if i > 0 {
                        s.push_str(", ");
                    }
                    self.write(s, e);
                }
                s.push(')');
            }
            Ty::Record { fields, row } => {
                s.push_str("{ ");
                for (i, (n, ft)) in fields.iter().enumerate() {
                    if i > 0 {
                        s.push_str(", ");
                    }
                    s.push_str(&self.interner.resolve(*n));
                    s.push_str(": ");
                    self.write(s, ft);
                }
                if let Some(r) = row {
                    if !fields.is_empty() {
                        s.push(' ');
                    }
                    let name = (self.var_names)(*r).unwrap_or_else(|| format!("t{}", r.0));
                    let _ = write!(s, "| {name}");
                }
                s.push_str(" }");
            }
            Ty::Error => s.push_str("<error>"),
        }
    }

    fn write_args(&self, s: &mut String, args: &[Ty]) {
        if args.is_empty() {
            return;
        }
        s.push('<');
        for (i, a) in args.iter().enumerate() {
            if i > 0 {
                s.push_str(", ");
            }
            self.write(s, a);
        }
        s.push('>');
    }
}

//! The fixity reassociation pass (M2 slice B).
//!
//! User operators parse FLAT at the `OpExpr` level (see
//! [`crate::ast::ExprKind::OpChain`]): `a |> f |> g` is one chain of links, not
//! a nested tree, because the parser does not yet know the operators' fixities.
//! This pass takes a fixity environment and rewrites every `OpChain` in an
//! [`Ast`] into nested two-argument [`ExprKind::Call`] nodes by *precedence
//! climbing* over the flat operand/operator list.
//!
//! ## Environment
//!
//! The environment maps each operator [`Symbol`] to its [`Assoc`], precedence
//! (`0..=9`), and the [`Symbol`] of the binary function it aliases (grammar:
//! `infixl 1 applyTo as |>`). Building this environment from parsed
//! [`crate::ast::DeclKind::Fixity`] declarations plus imports is M3's job; this
//! pass takes the resolved environment as input so it is standalone and
//! unit-testable.
//!
//! ## Errors
//!
//! - An operator with no entry in the environment is [`ErrCode::OpUnknown`]
//!   (`E-OP-UNKNOWN`).
//! - Two adjacent operators of equal precedence whose associativity conflicts,
//!   or either of which is [`Assoc::None`], is [`ErrCode::OpAssoc`]
//!   (`E-OP-ASSOC`): non-associative operators may not chain, and a left- and a
//!   right-associative operator of the same precedence may not mix.
//!
//! On any error the pass still produces a well-formed tree (it falls back to a
//! deterministic left-leaning grouping) so later passes are not derailed.

use std::collections::HashMap;

use flint_base::{Diagnostic, ErrCode, Span, Symbol};

use crate::ast::*;

/// Operator associativity (grammar `infixl` / `infixr` / `infix`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Assoc {
    /// `infixl` — left-associative.
    Left,
    /// `infixr` — right-associative.
    Right,
    /// `infix` — non-associative (may not chain with an equal-precedence op).
    None,
}

/// One operator's resolved fixity: associativity, precedence (`0..=9`), and the
/// binary function it aliases.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpInfo {
    pub assoc: Assoc,
    pub prec: u8,
    pub function: Symbol,
    /// Whether the alias declared a hole marker `(_, ...)` (grammar
    /// `HoleMarker`). When set, a chain link `a OP rhs` lowers by SPLICING the
    /// left operand into the right-hand call's first argument slot:
    /// `a OP f(x, y)` → `f(a, x, y)`. A non-call right operand falls back to the
    /// ordinary binary application `function(a, rhs)`. This is general library
    /// machinery: the rewrite keys off this flag, never off any specific
    /// `DefId`.
    pub has_hole: bool,
}

/// The in-scope fixity environment: operator symbol → its [`OpInfo`].
pub type FixityEnv = HashMap<Symbol, OpInfo>;

/// Reassociate every [`ExprKind::OpChain`] in `ast` using `env`, rewriting each
/// into nested two-argument calls. Returns any `E-OP-*` diagnostics produced.
///
/// The rewrite is applied to every expression node in the arena, so nested
/// chains (inside calls, records, blocks, …) are all handled — the arena is
/// flat, so a single pass over `0..expr_count()` visits everything.
pub fn reassociate(ast: &mut Ast, env: &FixityEnv) -> Vec<Diagnostic> {
    let mut pass = Reassoc {
        ast,
        env,
        diags: Vec::new(),
    };
    // Iterate over a snapshot of the current length: rewriting pushes NEW nodes
    // (the synthesized calls / operator-reference idents), but those are already
    // in final form and need no visiting. Visiting original OpChain nodes in
    // index order is sufficient because each chain's operands are themselves
    // arena nodes we also visit.
    let n = pass.ast.expr_count();
    for i in 0..n {
        let id = ExprId(i as u32);
        if let ExprKind::OpChain { .. } = pass.ast.expr(id).kind {
            let rewritten = pass.rewrite_chain(id);
            // Overwrite the OpChain node in place with the rewritten expression
            // so every existing reference to `id` now sees the tree form.
            let node = pass.ast.expr(rewritten).clone();
            pass.ast.set_expr(id, node);
        }
    }
    pass.diags
}

struct Reassoc<'a> {
    ast: &'a mut Ast,
    env: &'a FixityEnv,
    diags: Vec<Diagnostic>,
}

/// A flattened chain: `operands[0] op[0] operands[1] op[1] ... operands[n]`.
struct Chain {
    operands: Vec<ExprId>,
    ops: Vec<ChainOp>,
}

#[derive(Clone, Copy)]
struct ChainOp {
    sym: Symbol,
    span: Span,
    info: Option<OpInfo>,
}

impl Reassoc<'_> {
    /// Rewrite a single `OpChain` node, returning the id of the tree-form
    /// expression that should replace it.
    fn rewrite_chain(&mut self, id: ExprId) -> ExprId {
        let (first, rest) = match &self.ast.expr(id).kind {
            ExprKind::OpChain { first, rest } => (*first, rest.clone()),
            _ => return id,
        };
        let mut chain = Chain {
            operands: vec![first],
            ops: Vec::new(),
        };
        for link in &rest {
            let info = self.env.get(&link.op).copied();
            if info.is_none() {
                let text_span = link.op_span;
                self.diags.push(Diagnostic::new(
                    ErrCode::OpUnknown,
                    text_span,
                    "operator has no declared fixity in scope",
                ));
            }
            chain.ops.push(ChainOp {
                sym: link.op,
                span: link.op_span,
                info,
            });
            chain.operands.push(link.rhs);
        }
        // Detect associativity conflicts PER PRECEDENCE LEVEL across the whole
        // chain, BEFORE climbing. Two ops of equal precedence must agree on
        // associativity; a non-associative (`infix`) op may not share its level
        // with any other op. This fires even when the conflicting ops become
        // adjacent only after tighter operators reduce (grammar `FixityDecl`
        // note / PureScript semantics): e.g. `a @ b ^^ c # d` with `@` infixl 1,
        // `#` infixr 1, `^^` prec 9 — after `^^` reduces, `@` and `#` collide at
        // level 1.
        self.check_level_conflicts(&chain);
        // Precedence-climb from the lowest binding power.
        let mut pos = 0usize;
        self.climb(&chain, &mut pos, 0)
    }

    /// Scan the flat chain for same-precedence associativity conflicts. For each
    /// precedence level present in the chain, all ops at that level must share
    /// one associativity, and none may be [`Assoc::None`] when the level has
    /// more than one op. On a conflict, emit ONE `E-OP-ASSOC` at the second
    /// offending operator (the point where the mix first becomes visible).
    fn check_level_conflicts(&mut self, chain: &Chain) {
        // Track, per precedence, the first op we saw and its associativity.
        let mut seen: HashMap<u8, (Assoc, Span)> = HashMap::new();
        for op in &chain.ops {
            // Unknown ops (no info) were already reported E-OP-UNKNOWN; treat
            // them as prec 0 / left so they don't spuriously trip this check.
            let (prec, assoc) = match op.info {
                Some(i) => (i.prec, i.assoc),
                None => continue,
            };
            match seen.get(&prec) {
                None => {
                    seen.insert(prec, (assoc, op.span));
                }
                Some(&(first_assoc, _)) => {
                    // A conflict when: either op is non-associative, or their
                    // associativities differ.
                    if first_assoc == Assoc::None || assoc == Assoc::None || first_assoc != assoc {
                        self.diags.push(Diagnostic::new(
                            ErrCode::OpAssoc,
                            op.span,
                            "operators of equal precedence with conflicting or no \
                             associativity may not be mixed without parentheses",
                        ));
                        // Keep scanning other levels, but don't double-report
                        // this one: refresh the entry so a third op of the same
                        // level doesn't emit again.
                        seen.insert(prec, (assoc, op.span));
                    }
                }
            }
        }
    }

    /// Precedence climbing (Pratt). `pos` indexes into `chain.ops`; on entry the
    /// left operand is `chain.operands[pos]`. `min_prec` is the minimum operator
    /// precedence this call will consume. Returns the built expression and
    /// leaves `pos` at the first operator it did not consume.
    fn climb(&mut self, chain: &Chain, pos: &mut usize, min_prec: u8) -> ExprId {
        let mut lhs = chain.operands[*pos];
        while *pos < chain.ops.len() {
            let op = chain.ops[*pos];
            let prec = op.info.map(|i| i.prec).unwrap_or(0);
            if prec < min_prec {
                break;
            }
            let assoc = op.info.map(|i| i.assoc).unwrap_or(Assoc::Left);

            // Associativity conflicts (including ones that only surface after
            // tighter ops reduce) are detected up-front by
            // `check_level_conflicts`; the climb itself just builds a
            // deterministic tree so later passes are not derailed.

            *pos += 1;
            // For left-assoc, the RHS binds operators strictly tighter (prec+1);
            // for right-assoc it also accepts the same precedence (prec).
            let next_min = match assoc {
                Assoc::Left | Assoc::None => prec.saturating_add(1),
                Assoc::Right => prec,
            };
            let rhs = self.climb(chain, pos, next_min);
            lhs = self.make_call(op, lhs, rhs);
        }
        lhs
    }

    /// Build the call for an operator link, spanning from the lhs through the
    /// rhs. Normally the two-argument `function(lhs, rhs)`; for a hole-marker
    /// operator (grammar `HoleMarker`) whose right operand is itself a call
    /// `f(x, y)`, the left operand is spliced as that call's first argument:
    /// `f(lhs, x, y)`.
    fn make_call(&mut self, op: ChainOp, lhs: ExprId, rhs: ExprId) -> ExprId {
        let span = self.ast.expr(lhs).span.to(self.ast.expr(rhs).span);
        // Hole-marker splice: `a OP f(x, y)` → `f(a, x, y)`. Only when the alias
        // declared `(_, ...)` AND the right operand is a call. A non-call right
        // operand falls through to ordinary binary application below.
        if op.info.map(|i| i.has_hole).unwrap_or(false) {
            if let ExprKind::Call {
                callee: inner_callee,
                args: inner_args,
            } = self.ast.expr(rhs).kind.clone()
            {
                let mut args = Vec::with_capacity(inner_args.len() + 1);
                args.push(lhs);
                args.extend(inner_args);
                return self.ast.push_expr(Expr {
                    kind: ExprKind::Call {
                        callee: inner_callee,
                        args,
                    },
                    span,
                });
            }
        }
        let fn_sym = op.info.map(|i| i.function).unwrap_or(op.sym);
        // The callee is a reference to the aliased function, spanned at the
        // operator token (its syntactic origin).
        let callee = self.ast.push_expr(Expr {
            kind: ExprKind::Ident(fn_sym),
            span: op.span,
        });
        self.ast.push_expr(Expr {
            kind: ExprKind::Call {
                callee,
                args: vec![lhs, rhs],
            },
            span,
        })
    }
}

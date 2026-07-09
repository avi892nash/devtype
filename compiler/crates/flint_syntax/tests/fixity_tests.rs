//! Unit tests for the fixity reassociation pass (M2 slice B).
//!
//! Each test builds a synthetic fixity environment, parses an expression whose
//! user operators parse FLAT (`OpChain`), runs [`reassociate`], and asserts the
//! rewritten tree shape (via the debug S-expression printer) plus the emitted
//! `E-OP-*` diagnostics.

use flint_base::{FileId, Interner, Symbol};
use flint_syntax::ast::Ast;
use flint_syntax::debug::expr_sexp;
use flint_syntax::fixity::{reassociate, Assoc, FixityEnv, OpInfo};
use flint_syntax::parser::Parser;

const FILE: FileId = FileId(0);

/// Build a fixity environment from `(op, assoc, prec, fn_name)` tuples, interning
/// the symbols in `interner` (the same interner the parse must use).
fn env(interner: &Interner, entries: &[(&str, Assoc, u8, &str)]) -> FixityEnv {
    let mut m = FixityEnv::new();
    for (op, assoc, prec, function) in entries {
        m.insert(
            interner.intern(op),
            OpInfo {
                assoc: *assoc,
                prec: *prec,
                function: interner.intern(function),
                has_hole: false,
                builtin: None,
            },
        );
    }
    m
}

/// Parse `src`, run the fixity pass with `entries`, and return
/// `(rewritten_sexp, error_codes)`.
fn run(src: &str, entries: &[(&str, Assoc, u8, &str)]) -> (String, Vec<String>) {
    let interner = Interner::new();
    let e = env(&interner, entries);
    let r = Parser::parse_expr_str(src, &interner, FILE);
    assert!(
        r.diags.is_empty(),
        "parse of {src:?} had diagnostics: {:?}",
        r.diags.iter().map(|d| &d.message).collect::<Vec<_>>()
    );
    let root = r.root.expect("expression");
    let mut ast: Ast = r.ast;
    let diags = reassociate(&mut ast, &e, &interner);
    let sexp = expr_sexp(&ast, &interner, root);
    let codes = diags
        .iter()
        .map(|d| d.code.code_str().to_string())
        .collect();
    (sexp, codes)
}

const PIPE: (&str, Assoc, u8, &str) = ("|>", Assoc::Left, 1, "applyTo");

#[test]
fn left_assoc_pipe() {
    // a |> f |> g  ==>  applyTo(applyTo(a, f), g)
    let (sexp, codes) = run("a |> f |> g", &[PIPE]);
    assert!(codes.is_empty(), "{codes:?}");
    assert_eq!(
        sexp,
        "(call (id applyTo) (call (id applyTo) (id a) (id f)) (id g))"
    );
}

#[test]
fn right_assoc() {
    // a <> b <> c with infixr  ==>  mappend(a, mappend(b, c))
    let (sexp, codes) = run("a <> b <> c", &[("<>", Assoc::Right, 5, "mappend")]);
    assert!(codes.is_empty(), "{codes:?}");
    assert_eq!(
        sexp,
        "(call (id mappend) (id a) (call (id mappend) (id b) (id c)))"
    );
}

#[test]
fn mixed_precedence() {
    // a |> b $ c, with `$` (prec 0) looser than `|>` (prec 1), both left-assoc.
    // `|>` binds tighter: ($ (|> a b) c) == apply(applyTo(a, b), c).
    let (sexp, codes) = run("a |> b $$ c", &[PIPE, ("$$", Assoc::Left, 0, "apply")]);
    assert!(codes.is_empty(), "{codes:?}");
    assert_eq!(
        sexp,
        "(call (id apply) (call (id applyTo) (id a) (id b)) (id c))"
    );
}

#[test]
fn tighter_op_first() {
    // a $$ b |> c: `|>` (1) tighter than `$$` (0): apply(a, applyTo(b, c)).
    let (sexp, codes) = run("a $$ b |> c", &[PIPE, ("$$", Assoc::Left, 0, "apply")]);
    assert!(codes.is_empty(), "{codes:?}");
    assert_eq!(
        sexp,
        "(call (id apply) (id a) (call (id applyTo) (id b) (id c)))"
    );
}

#[test]
fn unknown_operator_is_e_op_unknown() {
    // `??` has no fixity entry.
    let (_sexp, codes) = run("a ?? b", &[PIPE]);
    assert!(
        codes.iter().any(|c| c == "E-OP-UNKNOWN"),
        "expected E-OP-UNKNOWN, got {codes:?}"
    );
}

#[test]
fn non_associative_chain_is_e_op_assoc() {
    // `==>` is `infix` (non-assoc); chaining two is E-OP-ASSOC.
    let (_sexp, codes) = run("a ==> b ==> c", &[("==>", Assoc::None, 4, "implies")]);
    assert!(
        codes.iter().any(|c| c == "E-OP-ASSOC"),
        "expected E-OP-ASSOC, got {codes:?}"
    );
}

#[test]
fn conflicting_assoc_same_prec_is_e_op_assoc() {
    // A left- and a right-assoc op of equal precedence may not mix.
    let (_sexp, codes) = run(
        "a <+ b +> c",
        &[
            ("<+", Assoc::Left, 5, "lft"),
            ("+>", Assoc::Right, 5, "rgt"),
        ],
    );
    assert!(
        codes.iter().any(|c| c == "E-OP-ASSOC"),
        "expected E-OP-ASSOC, got {codes:?}"
    );
}

#[test]
fn transitive_assoc_conflict_after_tighter_reduces_is_e_op_assoc() {
    // `a @ b ^^ c # d` with `@` infixl 1, `#` infixr 1, `^^` prec 9.
    // `@` and `#` are NOT adjacent in the flat chain — `^^` sits between them —
    // but after `^^` reduces they collide at precedence level 1 with opposite
    // associativity, which is E-OP-ASSOC (PureScript semantics).
    let (_sexp, codes) = run(
        "a @ b ^^ c # d",
        &[
            ("@", Assoc::Left, 1, "at"),
            ("#", Assoc::Right, 1, "hash"),
            ("^^", Assoc::Left, 9, "pow"),
        ],
    );
    assert!(
        codes.iter().any(|c| c == "E-OP-ASSOC"),
        "expected E-OP-ASSOC for a transitive same-prec conflict, got {codes:?}"
    );
}

#[test]
fn e_op_assoc_message_names_the_glyph_with_parens_help() {
    // The diagnostic names the offending operator glyph and helps with explicit
    // parentheses (review ruling 2026-07-08).
    let interner = Interner::new();
    let e = env(&interner, &[("==", Assoc::None, 4, "eq")]);
    let r = Parser::parse_expr_str("a == b == c", &interner, FILE);
    assert!(r.diags.is_empty(), "parse diags: {:?}", r.diags);
    let mut ast: Ast = r.ast;
    let diags = reassociate(&mut ast, &e, &interner);
    let d = diags
        .iter()
        .find(|d| d.code.code_str() == "E-OP-ASSOC")
        .expect("E-OP-ASSOC");
    assert_eq!(d.message, "`==` is non-associative and may not be chained");
    assert!(
        d.helps
            .iter()
            .any(|h| h.contains("(a == b) == c") && h.contains("parentheses")),
        "help should suggest explicit parens naming the glyph: {:?}",
        d.helps
    );

    // Mixed-associativity conflict names the second (conflicting) operator.
    let e = env(
        &interner,
        &[
            ("<+", Assoc::Left, 5, "lft"),
            ("+>", Assoc::Right, 5, "rgt"),
        ],
    );
    let r = Parser::parse_expr_str("a <+ b +> c", &interner, FILE);
    let mut ast: Ast = r.ast;
    let diags = reassociate(&mut ast, &e, &interner);
    let d = diags
        .iter()
        .find(|d| d.code.code_str() == "E-OP-ASSOC")
        .expect("E-OP-ASSOC");
    assert_eq!(
        d.message,
        "`+>` conflicts with an equal-precedence operator of different associativity"
    );
}

#[test]
fn nested_operands_are_preserved() {
    // Built-in operators inside an operand keep their tighter grouping.
    // a |> b + c  ==>  applyTo(a, (b + c)).
    let (sexp, codes) = run("a |> b + c", &[PIPE]);
    assert!(codes.is_empty(), "{codes:?}");
    assert_eq!(sexp, "(call (id applyTo) (id a) (+ (id b) (id c)))");
}

#[test]
fn rewritten_call_carries_sensible_span() {
    // The synthesized call spans from the first operand through the last.
    let interner = Interner::new();
    let e = env(&interner, &[PIPE]);
    let src = "a |> g";
    let r = Parser::parse_expr_str(src, &interner, FILE);
    let root = r.root.unwrap();
    let mut ast = r.ast;
    let _ = reassociate(&mut ast, &e, &interner);
    let span = ast.expr(root).span;
    // Spans over the whole `a |> g` (bytes 0..6).
    assert_eq!(span.start, 0, "call should start at the first operand");
    assert_eq!(
        span.end,
        src.len() as u32,
        "call should end at the last operand"
    );
    // The callee reference is spanned at the operator token.
    if let flint_syntax::ast::ExprKind::Call { callee, .. } = &ast.expr(root).kind {
        let cspan = ast.expr(*callee).span;
        let op_at = src.find("|>").unwrap() as u32;
        assert_eq!(cspan.start, op_at, "callee spanned at the operator");
    } else {
        panic!("expected a Call after reassociation");
    }
}

#[test]
fn known_and_unknown_mixed_still_rewrites() {
    // Unknown op reported, but the pass still produces a well-formed tree.
    let (sexp, codes) = run("a |> b ?? c", &[PIPE]);
    assert!(codes.iter().any(|c| c == "E-OP-UNKNOWN"), "{codes:?}");
    // Well-formed: still a nested call tree (no panic, no OpChain left).
    assert!(
        !sexp.contains("opchain"),
        "chain should be rewritten: {sexp}"
    );
}

/// The pass must be importable via the fixity env type alias without the
/// concrete symbols (a light API check).
#[test]
fn env_type_is_public() {
    let interner = Interner::new();
    let mut m: FixityEnv = FixityEnv::new();
    let _: Option<&OpInfo> = m.get(&interner.intern("x"));
    m.insert(
        Symbol(0),
        OpInfo {
            assoc: Assoc::Left,
            prec: 9,
            function: Symbol(0),
            has_hole: false,
            builtin: None,
        },
    );
}

/// A hole-marker operator (`export infixl 1 applyFirst(_, ...) as |>`): when the
/// right operand is a call, the left operand splices into its first argument
/// slot (`a |> f(x, y)` → `f(a, x, y)`).
#[test]
fn hole_marker_splices_into_call() {
    let interner = Interner::new();
    let mut m: FixityEnv = FixityEnv::new();
    m.insert(
        interner.intern("|>"),
        OpInfo {
            assoc: Assoc::Left,
            prec: 1,
            function: interner.intern("applyFirst"),
            has_hole: true,
            builtin: None,
        },
    );
    let r = Parser::parse_expr_str("a |> f(x, y)", &interner, FILE);
    assert!(r.diags.is_empty(), "diags: {:?}", r.diags);
    let root = r.root.expect("expression");
    let mut ast: Ast = r.ast;
    let diags = reassociate(&mut ast, &m, &interner);
    assert!(diags.is_empty(), "unexpected diags: {diags:?}");
    let sexp = expr_sexp(&ast, &interner, root);
    // `a |> f(x, y)` splices to `f(a, x, y)`, NOT `applyFirst(a, f(x, y))`.
    assert_eq!(sexp, "(call (id f) (id a) (id x) (id y))");
}

/// A hole-marker operator whose right operand is NOT a call lowers to direct
/// unary application `rhs(lhs)` — the unary splice (ruling 2026-07-08),
/// symmetric with the call-form splice. The alias target (`applyFirst`) is
/// never emitted or referenced at runtime.
#[test]
fn hole_marker_noncall_is_unary_application() {
    let interner = Interner::new();
    let mut m: FixityEnv = FixityEnv::new();
    m.insert(
        interner.intern("|>"),
        OpInfo {
            assoc: Assoc::Left,
            prec: 1,
            function: interner.intern("applyFirst"),
            has_hole: true,
            builtin: None,
        },
    );
    let r = Parser::parse_expr_str("a |> f", &interner, FILE);
    assert!(r.diags.is_empty(), "diags: {:?}", r.diags);
    let root = r.root.expect("expression");
    let mut ast: Ast = r.ast;
    let diags = reassociate(&mut ast, &m, &interner);
    assert!(diags.is_empty(), "unexpected diags: {diags:?}");
    let sexp = expr_sexp(&ast, &interner, root);
    assert_eq!(sexp, "(call (id f) (id a))");

    // A parenthesized callee is a non-call operand too: `a |> (f)` → `(f)(a)`.
    let r = Parser::parse_expr_str("a |> (f)", &interner, FILE);
    assert!(r.diags.is_empty(), "diags: {:?}", r.diags);
    let root = r.root.expect("expression");
    let mut ast: Ast = r.ast;
    let diags = reassociate(&mut ast, &m, &interner);
    assert!(diags.is_empty(), "unexpected diags: {diags:?}");
    let sexp = expr_sexp(&ast, &interner, root);
    assert_eq!(sexp, "(call (paren (id f)) (id a))");
}

// ==========================================================================
// Built-in operators: `== != < <= > >= ++` are std fixity aliases that lower
// to `ExprKind::Binary` (grammar revision 2026-07-08). These mirror the
// prelude fixities the checker injects (std/Control.flint): `==`/`!=` infix 4,
// `< <= > >=` infix 5, `++` infixr 6 — old grammar level order preserved.
// ==========================================================================

/// The prelude operator env: the seven built-in operators plus `|>`.
fn builtin_env(interner: &Interner) -> FixityEnv {
    use flint_syntax::ast::BinOp;
    let mut m = FixityEnv::new();
    let ops: &[(&str, Assoc, u8, &str, Option<BinOp>)] = &[
        ("==", Assoc::None, 4, "eq", Some(BinOp::Eq)),
        ("!=", Assoc::None, 4, "notEq", Some(BinOp::Ne)),
        ("<", Assoc::None, 5, "lt", Some(BinOp::Lt)),
        ("<=", Assoc::None, 5, "le", Some(BinOp::Le)),
        (">", Assoc::None, 5, "gt", Some(BinOp::Gt)),
        (">=", Assoc::None, 5, "ge", Some(BinOp::Ge)),
        ("++", Assoc::Right, 6, "append", Some(BinOp::Concat)),
        ("|>", Assoc::Left, 1, "applyTo", None),
    ];
    for (op, assoc, prec, f, b) in ops {
        m.insert(
            interner.intern(op),
            OpInfo {
                assoc: *assoc,
                prec: *prec,
                function: interner.intern(f),
                has_hole: false,
                builtin: *b,
            },
        );
    }
    m
}

fn run_builtin(src: &str) -> (String, Vec<String>) {
    let interner = Interner::new();
    let e = builtin_env(&interner);
    let r = Parser::parse_expr_str(src, &interner, FILE);
    assert!(r.diags.is_empty(), "parse of {src:?}: {:?}", r.diags);
    let root = r.root.expect("expression");
    let mut ast: Ast = r.ast;
    let diags = reassociate(&mut ast, &e, &interner);
    let sexp = expr_sexp(&ast, &interner, root);
    let codes = diags
        .iter()
        .map(|d| d.code.code_str().to_string())
        .collect();
    (sexp, codes)
}

#[test]
fn arithmetic_binds_tighter_than_eq() {
    // `a + 1 == b * 2`  ==>  `(a + 1) == (b * 2)`.
    let (sexp, codes) = run_builtin("a + 1 == b * 2");
    assert!(codes.is_empty(), "{codes:?}");
    assert_eq!(sexp, "(== (+ (id a) (int 1)) (* (id b) (int 2)))");
}

#[test]
fn and_binds_looser_than_eq() {
    // `a == b and c == d`  ==>  `(a == b) and (c == d)`. `and` is a grammar
    // keyword above the user-operator band, so it wraps the two reassociated
    // `==` chains.
    let (sexp, codes) = run_builtin("a == b and c == d");
    assert!(codes.is_empty(), "{codes:?}");
    assert_eq!(sexp, "(and (== (id a) (id b)) (== (id c) (id d)))");
}

#[test]
fn concat_binds_tighter_than_eq() {
    // `x ++ y == z`  ==>  `(x ++ y) == z` (`++` prec 6 > `==` prec 4).
    let (sexp, codes) = run_builtin("x ++ y == z");
    assert!(codes.is_empty(), "{codes:?}");
    assert_eq!(sexp, "(== (++ (id x) (id y)) (id z))");
}

#[test]
fn cmp_binds_tighter_than_eq() {
    // `a < b == c`  ==>  `(a < b) == c` (`<` prec 5 > `==` prec 4).
    let (sexp, codes) = run_builtin("a < b == c");
    assert!(codes.is_empty(), "{codes:?}");
    assert_eq!(sexp, "(== (< (id a) (id b)) (id c))");
}

#[test]
fn concat_is_right_associative() {
    // `++` is infixr: `a ++ b ++ c`  ==>  `a ++ (b ++ c)`.
    let (sexp, codes) = run_builtin("a ++ b ++ c");
    assert!(codes.is_empty(), "{codes:?}");
    assert_eq!(sexp, "(++ (id a) (++ (id b) (id c)))");
}

#[test]
fn eq_chain_is_op_assoc_error() {
    // `==` is non-associative (infix): `a == b == c` is E-OP-ASSOC.
    let (_sexp, codes) = run_builtin("a == b == c");
    assert!(codes.iter().any(|c| c == "E-OP-ASSOC"), "{codes:?}");
}

#[test]
fn cmp_chain_is_op_assoc_error() {
    // `<` is non-associative: `a < b < c` is E-OP-ASSOC.
    let (_sexp, codes) = run_builtin("a < b < c");
    assert!(codes.iter().any(|c| c == "E-OP-ASSOC"), "{codes:?}");
}

#[test]
fn mixed_band_reassociates_by_precedence() {
    // A single flat chain mixing all three bands reassociates per fixity:
    // `a ++ b < c == d`  ==>  `((a ++ b) < c) == d`.
    let (sexp, codes) = run_builtin("a ++ b < c == d");
    assert!(codes.is_empty(), "{codes:?}");
    assert_eq!(sexp, "(== (< (++ (id a) (id b)) (id c)) (id d))");
}

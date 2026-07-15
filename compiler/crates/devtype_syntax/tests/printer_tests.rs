//! Pretty-printer unit tests (M2 slice B).
//!
//! These assert that individual constructs print to readable canonical source
//! and that the printed form reparses to the same structural AST (the printer
//! is the foundation of M3's `.dti` printer, so single-decl / single-expr
//! printing is checked directly).

use devtype_base::{FileId, Interner, Span};
use devtype_syntax::ast::{Ast, Expr, ExprKind, Lit, UnOp};
use devtype_syntax::debug::expr_sexp;
use devtype_syntax::parser::Parser;
use devtype_syntax::printer::{print_expr, print_type};

const FILE: FileId = FileId(0);

fn print_and_reparse_expr(src: &str) -> (String, String, String) {
    let interner = Interner::new();
    let r = Parser::parse_expr_str(src, &interner, FILE);
    assert!(r.diags.is_empty(), "parse {src:?}: {:?}", r.diags);
    let id = r.root.unwrap();
    let sexp1 = expr_sexp(&r.ast, &interner, id);
    let printed = print_expr(&r.ast, &interner, id);

    let i2 = Interner::new();
    let r2 = Parser::parse_expr_str(&printed, &i2, FILE);
    assert!(
        r2.diags.is_empty(),
        "reparse of printed {printed:?}: {:?}",
        r2.diags.iter().map(|d| &d.message).collect::<Vec<_>>()
    );
    let sexp2 = expr_sexp(&r2.ast, &i2, r2.root.unwrap());
    (printed, sexp1, sexp2)
}

/// Assert `src` prints to `expected` and round-trips structurally.
fn assert_prints(src: &str, expected: &str) {
    let (printed, s1, s2) = print_and_reparse_expr(src);
    assert_eq!(printed, expected, "print of {src:?}");
    assert_eq!(
        s1, s2,
        "round-trip mismatch for {src:?} (printed {printed:?})"
    );
}

#[test]
fn print_precedence_parenthesizes() {
    // `(1 + 2) * 3` must keep its parens to preserve grouping.
    assert_prints("(1 + 2) * 3", "(1 + 2) * 3");
    // `1 + 2 * 3` needs none.
    assert_prints("1 + 2 * 3", "1 + 2 * 3");
}

#[test]
fn print_left_assoc_no_redundant_parens() {
    assert_prints("a - b - c", "a - b - c");
    // Right-nested subtraction must be parenthesized to reparse identically.
    assert_prints("a - (b - c)", "a - (b - c)");
}

#[test]
fn print_unary_and_postfix() {
    assert_prints("-x.f(y)?", "-x.f(y)?");
    assert_prints("not a and b", "not a and b");
}

#[test]
fn print_opchain_flat() {
    assert_prints("a |> f |> g", "a |> f |> g");
    // A user op inside a built-in context is parenthesized.
    assert_prints("(a |> f) + 1", "(a |> f) + 1");
}

#[test]
fn print_template_interpolation_reconstructs() {
    // Interpolation lives in backtick templates now (revision 2026-07-08); the
    // printer reconstructs the template byte-identically.
    let (printed, s1, s2) = print_and_reparse_expr("`a ${x + 1} b`");
    assert_eq!(printed, "`a ${x + 1} b`");
    assert_eq!(s1, s2);
}

#[test]
fn print_plain_string_dollar_brace_is_inert() {
    // A `${…}` in a plain string is inert text and round-trips verbatim as a
    // single string literal (no interpolation).
    let (printed, s1, s2) = print_and_reparse_expr("\"a ${x + 1} b\"");
    assert_eq!(printed, "\"a ${x + 1} b\"");
    assert_eq!(s1, s2);
}

#[test]
fn print_record_and_ctor() {
    assert_prints("User { id, name: n }", "User { id, name: n }");
    // The spread is leading-only, so it prints first and round-trips verbatim.
    assert_prints("{ ..base, x: 1 }", "{ ..base, x: 1 }");
}

#[test]
fn print_for_comprehension() {
    // `for` is a pure comprehension expression (revision 2026-07-09): it prints
    // as `for pat in iter { body }` and round-trips structurally.
    let src = "for n in xs {\n  n * 2\n}";
    let (printed, s1, s2) = print_and_reparse_expr(src);
    assert_eq!(s1, s2, "printed:\n{printed}");
    assert!(printed.contains("for n in xs {"), "{printed}");
    assert!(printed.contains("n * 2"), "{printed}");
    // As an operand of a pipe it stays a primary and round-trips too.
    let (_p, a, b) = print_and_reparse_expr("for n in xs {\n  f(n)\n} |> sequenceAll");
    assert_eq!(a, b);
}

#[test]
fn print_match() {
    let src = "match x {\n  Some(y) => y,\n  None => 0,\n}";
    let (printed, s1, s2) = print_and_reparse_expr(src);
    assert_eq!(s1, s2, "printed:\n{printed}");
    assert!(printed.contains("match x {"), "{printed}");
    assert!(printed.contains("Some(y) => y,"), "{printed}");
}

#[test]
fn print_do_block() {
    let src = "do {\n  let a <- f(xs)\n  pure(a)\n}";
    let (printed, s1, s2) = print_and_reparse_expr(src);
    assert_eq!(s1, s2, "printed:\n{printed}");
    assert!(printed.contains("do {"), "{printed}");
    assert!(printed.contains("let a <- f(xs)"), "{printed}");
}

#[test]
fn print_lambda() {
    // The printer emits the JS arrow form (revision 2026-07-08); the arrow
    // surface round-trips to itself. (The old `|a, b|` surface no longer parses.)
    assert_prints("(x) => x + 1", "(x) => x + 1");
    assert_prints("() => 42", "() => 42");
    assert_prints("(acc, s: Int) => acc + s", "(acc, s: Int) => acc + s");
    assert_prints("(x: Int) => { x }", "(x: Int) => {\n  x\n}");
}

#[test]
fn print_double_neg_defensive_parens() {
    // A hand-built `Unary(Neg, Unary(Neg, x))` — the parser rejects `- -x`, but
    // the printer must never emit `--x` (which would not reparse). It must
    // parenthesize: `-(-x)`.
    let interner = Interner::new();
    let mut ast = Ast::new();
    let sp = Span::new(FILE, 0, 0);
    let x = ast.push_expr(Expr {
        kind: ExprKind::Lit(Lit::Int(interner.intern("1"))),
        span: sp,
    });
    let inner = ast.push_expr(Expr {
        kind: ExprKind::Unary {
            op: UnOp::Neg,
            operand: x,
        },
        span: sp,
    });
    let outer = ast.push_expr(Expr {
        kind: ExprKind::Unary {
            op: UnOp::Neg,
            operand: inner,
        },
        span: sp,
    });
    let printed = print_expr(&ast, &interner, outer);
    assert_eq!(printed, "-(-1)", "double negation must parenthesize");
    assert!(!printed.contains("--"), "must never emit `--`: {printed}");
    // And it reparses cleanly.
    let i2 = Interner::new();
    let r = Parser::parse_expr_str(&printed, &i2, FILE);
    assert!(r.diags.is_empty(), "reparse of {printed:?}: {:?}", r.diags);
}

#[test]
fn print_throws_grouping_round_trips() {
    // Both throws-attachment shapes must round-trip structurally.
    for src in [
        "(A) -> ((B) -> C throws E)", // throws on the INNER arrow
        "(A) -> ((B) -> C) throws E", // throws on the OUTER arrow
    ] {
        let interner = Interner::new();
        let r = Parser::parse_type_str(src, &interner, FILE);
        assert!(r.diags.is_empty(), "parse {src:?}: {:?}", r.diags);
        let id = r.root.unwrap();
        let s1 = devtype_syntax::debug::type_sexp(&r.ast, &interner, id);
        let printed = print_type(&r.ast, &interner, id);

        let i2 = Interner::new();
        let r2 = Parser::parse_type_str(&printed, &i2, FILE);
        assert!(
            r2.diags.is_empty(),
            "reparse of printed {printed:?}: {:?}",
            r2.diags.iter().map(|d| &d.message).collect::<Vec<_>>()
        );
        let s2 = devtype_syntax::debug::type_sexp(&r2.ast, &i2, r2.root.unwrap());
        assert_eq!(
            s1, s2,
            "throws grouping lost for {src:?} (printed {printed:?})"
        );
    }
}

#[test]
fn print_types() {
    let interner = Interner::new();
    let cases = [
        ("Result<Option<Int>, E>", "Result<Option<Int>, E>"),
        ("() -> Effect<Unit>", "() -> Effect<Unit>"),
        ("{ x: Int | r }", "{ x: Int | r }"),
        ("(A, B, C)", "(A, B, C)"),
        ("Types.Waypoint", "Types.Waypoint"),
    ];
    for (src, expected) in cases {
        let r = Parser::parse_type_str(src, &interner, FILE);
        assert!(r.diags.is_empty(), "type parse {src:?}: {:?}", r.diags);
        let printed = print_type(&r.ast, &interner, r.root.unwrap());
        assert_eq!(printed, expected, "type print of {src:?}");
    }
}

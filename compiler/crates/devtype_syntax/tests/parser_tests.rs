//! Table-driven parser tests (M2 slice A).
//!
//! Positive tests assert AST *shape* via the crate's debug S-expression printer
//! (`devtype_syntax::debug`); they cover the precedence tower, OpChain flatness,
//! Gt-splitting, record-vs-block dispatch at headers, await/? shape, do blocks,
//! match with guards + nested patterns, lambda variants, interpolation, dynamic
//! import, row-tail record types, and function types. Negative tests assert an
//! `E-PARSE` diagnostic plus recovery. A property test parses every
//! expression-looking line of the repo examples without panicking.

use devtype_base::{FileId, Interner};
use devtype_syntax::debug::{expr_sexp, pat_sexp, type_sexp};
use devtype_syntax::parser::Parser;

const FILE: FileId = FileId(0);

// ---- helpers --------------------------------------------------------------

fn expr_shape(src: &str) -> String {
    let interner = Interner::new();
    let r = Parser::parse_expr_str(src, &interner, FILE);
    assert!(
        r.diags.is_empty(),
        "unexpected diagnostics for {src:?}: {:?}",
        r.diags.iter().map(|d| &d.message).collect::<Vec<_>>()
    );
    let id = r.root.expect("expected an expression");
    expr_sexp(&r.ast, &interner, id)
}

fn type_shape(src: &str) -> String {
    let interner = Interner::new();
    let r = Parser::parse_type_str(src, &interner, FILE);
    assert!(
        r.diags.is_empty(),
        "unexpected diagnostics for type {src:?}: {:?}",
        r.diags.iter().map(|d| &d.message).collect::<Vec<_>>()
    );
    let id = r.root.expect("expected a type");
    type_sexp(&r.ast, &interner, id)
}

fn pat_shape(src: &str) -> String {
    let interner = Interner::new();
    let r = Parser::parse_pattern_str(src, &interner, FILE);
    assert!(
        r.diags.is_empty(),
        "unexpected diagnostics for pattern {src:?}: {:?}",
        r.diags.iter().map(|d| &d.message).collect::<Vec<_>>()
    );
    let id = r.root.expect("expected a pattern");
    pat_sexp(&r.ast, &interner, id)
}

/// Parse an expression and return its diagnostics (for negative tests).
fn expr_diags(src: &str) -> usize {
    let interner = Interner::new();
    let r = Parser::parse_expr_str(src, &interner, FILE);
    r.diags.len()
}

/// Parse an expression and return its diagnostic messages joined (for negative
/// tests that assert a specific, helpful message).
fn expr_diag_text(src: &str) -> String {
    let interner = Interner::new();
    let r = Parser::parse_expr_str(src, &interner, FILE);
    r.diags
        .iter()
        .map(|d| d.message.clone())
        .collect::<Vec<_>>()
        .join("\n")
}

// ==========================================================================
// Precedence tower
// ==========================================================================

#[test]
fn precedence_add_mul() {
    // `*` binds tighter than `+`.
    assert_eq!(expr_shape("1 + 2 * 3"), "(+ (int 1) (* (int 2) (int 3)))");
}

#[test]
fn precedence_concat_add() {
    // `++` is now an OpExpr-band operator (grammar revision 2026-07-08): it
    // parses FLAT into an `OpChain`, its operands parsed at the arithmetic
    // level, so `b + c` is one operand. Reassociation (fixity_tests) turns this
    // into `a ++ (b + c)` since arithmetic binds tighter than the user band.
    assert_eq!(
        expr_shape("a ++ b + c"),
        "(opchain (id a) [++ (+ (id b) (id c))])"
    );
}

#[test]
fn precedence_not_and() {
    // `not` is a unary above `and`: (not a) and b.
    assert_eq!(expr_shape("not a and b"), "(and (not (id a)) (id b))");
}

#[test]
fn precedence_unary_minus_postfix() {
    // `-x.f(y)?` == -( ((x.f)(y))? ): unary minus is above the postfix chain.
    assert_eq!(
        expr_shape("-x.f(y)?"),
        "(neg (try? (call (field (id x) f) (id y))))"
    );
}

#[test]
fn unary_minus_vs_subtraction() {
    assert_eq!(expr_shape("a - -b"), "(- (id a) (neg (id b)))");
}

#[test]
fn comparison_chain_levels() {
    // `<` and `==` are OpExpr-band operators now: they parse FLAT into a single
    // `OpChain` (their fixities, not the grammar, order them). Reassociation
    // (fixity_tests::builtin_comparison_binds_tighter_than_eq) groups this as
    // `(a < b) == c` because `<` (prec 5) binds tighter than `==` (prec 4).
    assert_eq!(
        expr_shape("a < b == c"),
        "(opchain (id a) [< (id b)] [== (id c)])"
    );
}

// ==========================================================================
// OpChain flatness
// ==========================================================================

#[test]
fn opchain_is_flat() {
    // `a |> f |> g` is ONE flat chain of two links, not nested.
    assert_eq!(
        expr_shape("a |> f |> g"),
        "(opchain (id a) [|> (id f)] [|> (id g)])"
    );
}

#[test]
fn opchain_operand_is_orexpr() {
    // Each operand of a user op is an OrExpr; built-ins bind tighter.
    assert_eq!(
        expr_shape("a >>= b + c"),
        "(opchain (id a) [>>= (+ (id b) (id c))])"
    );
}

#[test]
fn shift_op_stays_opchain_in_expr() {
    // `a >> b` in expression position stays a user OpChain (Gt-split only
    // applies when closing type args).
    assert_eq!(expr_shape("a >> b"), "(opchain (id a) [>> (id b)])");
}

// ==========================================================================
// Gt-splitting (types)
// ==========================================================================

#[test]
fn gt_split_double() {
    assert_eq!(
        type_shape("Option<Option<Int>>"),
        "(app Option (app Option (app Int)))"
    );
}

#[test]
fn gt_split_with_comma() {
    assert_eq!(
        type_shape("Result<Option<Int>, E>"),
        "(app Result (app Option (app Int)) (app E))"
    );
}

#[test]
fn gt_split_triple() {
    assert_eq!(type_shape("A<B<C<D>>>"), "(app A (app B (app C (app D))))");
}

#[test]
fn gt_split_effect_option() {
    assert_eq!(
        type_shape("Effect<Option<Coords>>"),
        "(app Effect (app Option (app Coords)))"
    );
}

// ==========================================================================
// Function types
// ==========================================================================

#[test]
fn fn_type_nullary_effect() {
    assert_eq!(
        type_shape("() -> Effect<Unit>"),
        "(fn () -> (app Effect (app Unit)))"
    );
}

#[test]
fn fn_type_nested_throws() {
    // (A) -> ((B) -> C throws E): throws binds to the inner arrow.
    assert_eq!(
        type_shape("(A) -> ((B) -> C throws E)"),
        "(fn ((app A)) -> (fn ((app B)) -> (app C) throws (app E)))"
    );
}

#[test]
fn fn_type_qualified_head() {
    assert_eq!(type_shape("Types.Waypoint"), "(app Types.Waypoint)");
}

#[test]
fn type_var_lowercase() {
    assert_eq!(type_shape("a"), "(var a)");
}

#[test]
fn tuple_type() {
    assert_eq!(type_shape("(A, B, C)"), "(tup (app A) (app B) (app C))");
}

// ==========================================================================
// Record types + row tail
// ==========================================================================

#[test]
fn record_type_row_tail() {
    assert_eq!(type_shape("{ x: Int | r }"), "(rec (x: (app Int)) | r)");
}

#[test]
fn record_type_export_field() {
    assert_eq!(
        type_shape("{ export id: Int, name: String }"),
        "(rec (export id: (app Int)) (name: (app String)))"
    );
}

// ==========================================================================
// Records vs blocks at headers
// ==========================================================================

#[test]
fn if_header_brace_is_block() {
    // `if x { }` — the `{` opens the then-block, NOT a record construction.
    // `x` is a bare Ident condition; the then-block is empty.
    assert_eq!(expr_shape("if x { }"), "(if (id x) (block))");
}

#[test]
fn if_header_upper_brace_is_block() {
    // `if State { }` — even with an Upper condition, header `{` is the block.
    assert_eq!(expr_shape("if State { }"), "(if (ctor State) (block))");
}

#[test]
fn ctor_record_same_line() {
    // Outside a header, `User { .. }` constructs a record.
    assert_eq!(
        expr_shape("User { id, name: n }"),
        "(record :ctor User (id :shorthand) (name (id n)))"
    );
}

#[test]
fn ctor_record_reallowed_in_parens_header() {
    // Inside header parens, construction is re-allowed.
    assert_eq!(
        expr_shape("if (User { id }) { }"),
        "(if (paren (record :ctor User (id :shorthand))) (block))"
    );
}

#[test]
fn record_spread() {
    assert_eq!(
        expr_shape("{ ..base, x: 1 }"),
        "(record (x (int 1)) (spread (id base)))"
    );
}

#[test]
fn for_comprehension_is_expression() {
    // `for pat in iter { body }` is a PrimaryExpr (revision 2026-07-09).
    assert_eq!(
        expr_shape("for n in xs { n * 2 }"),
        "(for (bind n) in (id xs) (block (result (* (id n) (int 2)))))"
    );
}

#[test]
fn for_header_upper_brace_is_block() {
    // Like `if`/`match`, the `for` header forbids bare record construction: the
    // `{` after the iterable opens the body block, not a `State { }` literal.
    assert_eq!(
        expr_shape("for x in State { }"),
        "(for (bind x) in (ctor State) (block))"
    );
}

#[test]
fn for_header_record_reallowed_in_parens() {
    // Parenthesizing re-allows construction in the header, exactly like `if`.
    assert_eq!(
        expr_shape("for x in (User { id }) { }"),
        "(for (bind x) in (paren (record :ctor User (id :shorthand))) (block))"
    );
}

// ==========================================================================
// try / await shapes
// ==========================================================================

#[test]
fn await_then_question() {
    // `await f(x)?` == `(await f(x))?`: await binds tighter, ? is outside.
    assert_eq!(
        expr_shape("await f(x)?"),
        "(try? (await (call (id f) (id x))))"
    );
}

#[test]
fn try_await_form_is_parse_error() {
    // `try await e` was the old operand form; it is removed (revision
    // 2026-07-08) — `try` must be followed by a `{ ... } catch` block.
    assert!(expr_diags("try await fetch(u)") > 0);
}

#[test]
fn try_operand_in_parens_is_parse_error() {
    // `(try jsonParse(raw))?` used the retired `try expr` operand form: the
    // `try` inside the parens is now a parse error.
    assert!(expr_diags("(try jsonParse(raw))?") > 0);
}

// ==========================================================================
// do blocks
// ==========================================================================

#[test]
fn do_block_binds_for_trailing() {
    // A `for` comprehension is now an ordinary expression; inside a do block it
    // is a plain expression statement (`(expr (for …))`), not a special spine.
    let s = expr_shape(
        "do {\n  let a <- first(xs)\n  let b = g(a)\n  for x in xs {\n    h(x)\n  }\n  pure(a)\n}",
    );
    assert_eq!(
        s,
        "(do (bind (bind a) <- (call (id first) (id xs))) \
(let (bind b) = (call (id g) (id a))) \
(expr (for (bind x) in (id xs) (block (result (call (id h) (id x)))))) \
(result (pure (id a))))"
    );
}

#[test]
fn do_block_trailing_only() {
    assert_eq!(
        expr_shape("do {\n  pure(1)\n}"),
        "(do (result (pure (int 1))))"
    );
}

// ==========================================================================
// match with guards + nested patterns
// ==========================================================================

#[test]
fn match_with_guards_and_nested_patterns() {
    let s = expr_shape(
        "match self {\n  Circle(r) if r > 0 => area,\n  Rect(w, h) => w * h,\n  _ => 0,\n}",
    );
    assert_eq!(
        s,
        "(match (id self) \
(arm (variant Circle (bind r)) :if (opchain (id r) [> (int 0)]) => (id area)) \
(arm (variant Rect (bind w) (bind h)) => (* (id w) (id h))) \
(arm _ => (int 0)))"
    );
}

#[test]
fn match_arm_block_body() {
    let s = expr_shape("match x {\n  Some(y) => {\n    y\n  }\n}");
    assert_eq!(
        s,
        "(match (id x) (arm (variant Some (bind y)) => (block (result (id y)))))"
    );
}

// ==========================================================================
// lambda variants
// ==========================================================================

// ---- pipe-lambdas removed (revision 2026-07-08) ---------------------------
// The old `|params| body` surface no longer parses; a `|` (or `||`) in
// expression position is a parse error pointing at the JS arrow form.

#[test]
fn pipe_lambda_one_param_is_parse_error() {
    let msg = expr_diag_text("|x| x + 1");
    assert!(
        msg.contains("arrow") && msg.contains("(params) => body"),
        "expected an arrow-form suggestion, got: {msg:?}"
    );
}

#[test]
fn pipe_lambda_multi_param_is_parse_error() {
    assert!(expr_diags("|acc, s: Int| acc + s") > 0);
}

#[test]
fn pipe_lambda_empty_params_is_parse_error() {
    // `||` lexes as an OpSym; an empty-param lambda is now a parse error too.
    let msg = expr_diag_text("|| 42");
    assert!(
        msg.contains("() => body"),
        "expected the `() => body` suggestion, got: {msg:?}"
    );
}

#[test]
fn pipe_lambda_block_body_is_parse_error() {
    assert!(expr_diags("|n| { n }") > 0);
}

// ---- JS arrow lambdas (revision 2026-07-08) -------------------------------
// The arrow form is now the ONLY lambda surface.

#[test]
fn arrow_lambda_one_param() {
    assert_eq!(
        expr_shape("(x) => x + 1"),
        "(lambda (x) (+ (id x) (int 1)))"
    );
}

#[test]
fn arrow_lambda_multi_param_typed() {
    assert_eq!(
        expr_shape("(acc, s: Int) => acc + s"),
        "(lambda (acc s: (app Int)) (+ (id acc) (id s)))"
    );
}

#[test]
fn arrow_lambda_nullary() {
    // `() => e` is a nullary lambda, NOT a unit literal followed by `=>`.
    assert_eq!(expr_shape("() => 42"), "(lambda () (int 42))");
}

#[test]
fn arrow_lambda_wildcard_param() {
    assert_eq!(expr_shape("(_, x) => x"), "(lambda (_ x) (id x))");
}

#[test]
fn arrow_lambda_block_body() {
    assert_eq!(
        expr_shape("(n) => { n }"),
        "(lambda (n) (block (result (id n))))"
    );
}

#[test]
fn arrow_lambda_as_call_arg() {
    // The cover grammar must not disturb ordinary parenthesized args around it.
    assert_eq!(
        expr_shape("fold(0, (acc, s) => acc + s)"),
        "(call (id fold) (int 0) (lambda (acc s) (+ (id acc) (id s))))"
    );
}

#[test]
fn unit_literal_still_parses() {
    // `()` NOT followed by `=>` stays a unit literal.
    assert_eq!(expr_shape("f(())"), "(call (id f) (unit))");
}

#[test]
fn paren_expr_still_parses() {
    // `(a)` NOT followed by `=>` stays a parenthesized expression.
    assert_eq!(
        expr_shape("(a + b) * c"),
        "(* (paren (+ (id a) (id b))) (id c))"
    );
}

#[test]
fn match_arm_fat_arrow_unaffected_by_lambda_cover() {
    // A `(a, b)` pattern arm keeps its own `=>`; the cover grammar never sees
    // it (a MatchArm parses a Pattern, not an expression).
    assert_eq!(
        expr_shape("match x { (a, b) => a }"),
        "(match (id x) (arm (tuppat (bind a) (bind b)) => (id a)))"
    );
}

#[test]
fn neg_arrow_lambda_bad_param() {
    // A non-Ident/`_` element in the cover-grammar param list is a targeted
    // parse error.
    let n = expr_diags("(1) => x");
    assert!(n >= 1, "expected a diagnostic for a non-ident arrow param");
}

// ---- backtick template strings (revision 2026-07-08) ----------------------

#[test]
fn template_plain_shape() {
    // A backtick template with no interpolation is one literal run (delimiters
    // included), under the `template` node.
    assert_eq!(expr_shape("`abc`"), "(template (str \"`abc`\"))");
}

#[test]
fn template_interpolation_shape() {
    assert_eq!(
        expr_shape("`a ${x + 1} b`"),
        "(template (str \"`a ${\") (+ (id x) (int 1)) (str \"} b`\"))"
    );
}

// ---- try/catch block-expression (revision 2026-07-08) ---------------------

#[test]
fn trycatch_shape() {
    assert_eq!(
        expr_shape("try {\n  f()\n} catch (e: String) {\n  0\n}"),
        "(try-catch (block (result (call (id f)))) \
(catch e: (app String) (block (result (int 0)))))"
    );
}

#[test]
fn try_expr_form_is_parse_error() {
    // The old `try expr` operand form was removed (revision 2026-07-08): a `try`
    // NOT followed by `{` is a parse error pointing at the `try/catch` block.
    let msg = expr_diag_text("try f()");
    assert!(
        msg.contains("try { ... } catch") && msg.contains("was removed"),
        "expected a try/catch suggestion, got: {msg:?}"
    );
}

#[test]
fn neg_trycatch_missing_catch() {
    let n = expr_diags("try {\n  f()\n}");
    assert!(n >= 1, "expected a diagnostic for try block without catch");
}

// ==========================================================================
// interpolation, dyn import
// ==========================================================================

#[test]
fn plain_string_dollar_brace_is_a_single_str() {
    // Interpolation was removed from plain strings (revision 2026-07-08): a
    // `${…}` is inert text, so the whole thing is one `str` node — NOT `interp`.
    assert_eq!(expr_shape("\"a ${x + 1} b\""), "(strlit \"a ${x + 1} b\")");
    assert_eq!(expr_shape("\"${a} ${b}\""), "(strlit \"${a} ${b}\")");
}

#[test]
fn dyn_import_expr() {
    assert_eq!(expr_shape("import(A.B)"), "(import A.B)");
}

// ==========================================================================
// literals, ctors, tuples, arrays
// ==========================================================================

#[test]
fn literals() {
    assert_eq!(expr_shape("42"), "(int 42)");
    assert_eq!(expr_shape("3.14"), "(num 3.14)");
    assert_eq!(expr_shape("true"), "(bool true)");
    assert_eq!(expr_shape("()"), "(unit)");
}

#[test]
fn tuple_expr() {
    assert_eq!(expr_shape("(1, 2, 3)"), "(tuple (int 1) (int 2) (int 3))");
}

#[test]
fn array_expr() {
    assert_eq!(
        expr_shape("[Circle(2.0), Rect(3.0, 4.0)]"),
        "(array (call (ctor Circle) (num 2.0)) (call (ctor Rect) (num 3.0) (num 4.0)))"
    );
}

#[test]
fn ctor_with_type_args() {
    assert_eq!(expr_shape("None"), "(ctor None)");
}

#[test]
fn if_else_if_chain() {
    let s = expr_shape("if a { x } else if b { y } else { z }");
    assert_eq!(
        s,
        "(if (id a) (block (result (id x))) \
(else (if (id b) (block (result (id y))) (else (block (result (id z)))))))"
    );
}

// ==========================================================================
// patterns
// ==========================================================================

#[test]
fn pattern_record_with_rest() {
    assert_eq!(
        pat_shape("{ id, name: n, .. }"),
        "(recpat (id) (name: (bind n)) ..)"
    );
}

#[test]
fn pattern_array_with_rest() {
    assert_eq!(pat_shape("[a, b, ..]"), "(arrpat (bind a) (bind b) ..)");
}

#[test]
fn pattern_tuple() {
    assert_eq!(pat_shape("(a, _, c)"), "(tuppat (bind a) _ (bind c))");
}

#[test]
fn pattern_nested_variant() {
    assert_eq!(
        pat_shape("Some(Ok(x))"),
        "(variant Some (variant Ok (bind x)))"
    );
}

// ==========================================================================
// Negative tests: E-PARSE + recovery
// ==========================================================================

#[test]
fn neg_bad_type() {
    let interner = Interner::new();
    let r = Parser::parse_type_str("<>", &interner, FILE);
    assert!(!r.diags.is_empty(), "expected a diagnostic");
    assert_eq!(r.diags[0].code.code_str(), "E-PARSE");
}

#[test]
fn neg_unclosed_paren() {
    let n = expr_diags("(1 + 2");
    assert!(n >= 1, "expected a diagnostic for unclosed paren");
}

#[test]
fn neg_match_no_arms() {
    let n = expr_diags("match x { }");
    assert!(n >= 1, "expected a diagnostic for match with no arms");
}

#[test]
fn neg_lambda_missing_body() {
    let n = expr_diags("|x|");
    assert!(n >= 1, "expected a diagnostic for lambda missing body");
}

#[test]
fn neg_empty_expr() {
    let n = expr_diags("");
    assert!(n >= 1, "expected a diagnostic for empty input");
}

#[test]
fn neg_do_no_result() {
    let n = expr_diags("do {\n  let a <- f\n}");
    assert!(n >= 1, "expected a diagnostic for do block with no result");
}

#[test]
fn neg_pure_missing_paren() {
    let n = expr_diags("pure 1");
    assert!(n >= 1, "expected a diagnostic for pure without parens");
}

#[test]
fn neg_import_bad_path() {
    let n = expr_diags("import(x)");
    assert!(
        n >= 1,
        "expected a diagnostic for import with non-Upper path"
    );
}

#[test]
fn neg_dangling_operator() {
    let n = expr_diags("1 +");
    assert!(n >= 1, "expected a diagnostic for a dangling operator");
}

#[test]
fn neg_record_missing_colon_value() {
    let n = expr_diags("User { id: }");
    assert!(
        n >= 1,
        "expected a diagnostic for record field missing value"
    );
}

/// Recovery: after a bad statement in a block, subsequent statements still
/// parse. We parse a block via the entry point and confirm we recover to the
/// trailing expression.
#[test]
fn recovery_in_block_continues() {
    let interner = Interner::new();
    // The middle statement is malformed (`let` with no pattern). Recovery
    // should synchronize to the next line and still produce a block whose
    // trailing expression is `y`.
    let src = "{\n  let = f\n  y\n}";
    let (tokens, _lex_diags) = devtype_syntax::lex(FILE, src, &interner);
    let mut p = Parser::new(tokens, &interner, src, FILE);
    let block = p.parse_block().ok();
    assert!(block.is_some(), "block should parse with recovery");
    assert!(
        !p.diagnostics().is_empty(),
        "expected at least one diagnostic from the bad statement"
    );
    // The trailing `y` still parsed after recovery.
    let block = block.unwrap();
    let (ast, _) = p.into_parts();
    let printed = devtype_syntax::debug::block_sexp(&ast, &interner, &block);
    assert!(
        printed.contains("(id y)"),
        "recovery should have parsed the trailing `y`: {printed}"
    );
}

// ==========================================================================
// Recursion-depth guard (stack-overflow protection) — finding 1
// ==========================================================================

/// Run `f` on a worker thread with a generous 64 MiB stack.
///
/// The parser BOUNDS its recursion at `MAX_PARSE_DEPTH` (~1000) and returns an
/// `Error` node + diagnostic rather than recursing without limit — that is the
/// property these tests check. But a *bounded* 1000-deep descent still consumes
/// stack proportional to the depth (roughly a dozen frames per level for the
/// interpolation path), which can exceed the test harness's default ~2 MiB
/// thread stack before the guard trips. Giving the worker a large stack lets us
/// observe the guaranteed "returns cleanly, never aborts" behaviour; production
/// callers that parse pathological input are expected to run on an ordinary
/// (multi-MiB) stack, which comfortably holds `MAX_PARSE_DEPTH` frames.
fn with_big_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(f)
        .expect("spawn worker")
        .join()
        .expect("worker did not abort/panic")
}

/// Parse an expression from `src` and return the diagnostics WITHOUT letting a
/// stack overflow abort the process: a bounded parser must return normally.
fn expr_diag_codes(src: &str) -> (Option<devtype_syntax::ExprId>, Vec<String>) {
    let interner = Interner::new();
    let r = Parser::parse_expr_str(src, &interner, FILE);
    let codes = r
        .diags
        .iter()
        .map(|d| d.code.code_str().to_string())
        .collect();
    (r.root, codes)
}

#[test]
fn deep_nested_parens_do_not_overflow() {
    let codes = with_big_stack(|| expr_diag_codes(&"(".repeat(10_000)).1);
    assert!(
        codes.iter().any(|c| c == "E-PARSE"),
        "expected an E-PARSE for pathological nesting, got {codes:?}"
    );
}

#[test]
fn deep_unary_minus_does_not_overflow() {
    let codes = with_big_stack(|| expr_diag_codes(&"-".repeat(10_000)).1);
    assert!(codes.iter().any(|c| c == "E-PARSE"), "{codes:?}");
}

#[test]
fn deep_nested_brackets_do_not_overflow() {
    let codes = with_big_stack(|| expr_diag_codes(&"[".repeat(10_000)).1);
    assert!(codes.iter().any(|c| c == "E-PARSE"), "{codes:?}");
}

#[test]
fn deep_arrow_type_does_not_overflow() {
    // `Int -> Int -> Int -> ... ` (10k arrows).
    let codes = with_big_stack(|| {
        let src = "Int -> ".repeat(10_000) + "Int";
        let interner = Interner::new();
        let r = Parser::parse_type_str(&src, &interner, FILE);
        r.diags
            .iter()
            .map(|d| d.code.code_str().to_string())
            .collect::<Vec<String>>()
    });
    assert!(
        codes.iter().any(|c| c == "E-PARSE"),
        "expected E-PARSE for a 10k-deep arrow type, got {codes:?}"
    );
}

#[test]
fn deep_nested_interpolation_does_not_overflow() {
    // 3k-deep `` `${ `${ ... }` }` `` — nested TEMPLATE interpolation
    // (interpolation lives only in backtick templates, revision 2026-07-08).
    let codes = with_big_stack(|| expr_diag_codes(&"`${".repeat(3_000)).1);
    assert!(
        codes.iter().any(|c| c == "E-PARSE"),
        "expected E-PARSE for deep interpolation, got {codes:?}"
    );
}

#[test]
fn depth_breach_emits_exactly_one_too_deep_diagnostic() {
    // The "nesting too deep" diagnostic must fire ONCE, not once per over-deep
    // frame.
    let too_deep = with_big_stack(|| {
        let src = "(".repeat(10_000);
        let interner = Interner::new();
        let r = Parser::parse_expr_str(&src, &interner, FILE);
        r.diags
            .iter()
            .filter(|d| d.message.contains("nesting too deep"))
            .count()
    });
    assert_eq!(too_deep, 1, "expected exactly one too-deep diagnostic");
}

// ==========================================================================
// No bare block expression (finding 2)
// ==========================================================================

#[test]
fn brace_in_expr_position_is_record_not_block() {
    // `{ 42 }` opens a RecordExpr, so `42` (not an ident) is a parse error
    // mentioning a record field — there is NO bare block expression.
    let interner = Interner::new();
    let r = Parser::parse_expr_str("{ 42 }", &interner, FILE);
    assert!(
        r.diags.iter().any(|d| d.message.contains("record field")),
        "expected a record-field diagnostic for `{{ 42 }}`, got {:?}",
        r.diags.iter().map(|d| &d.message).collect::<Vec<_>>()
    );
}

#[test]
fn do_block_is_the_sequencing_alternative() {
    // `do { 42 }` is how you sequence / produce a block value.
    assert_eq!(expr_shape("do {\n  42\n}"), "(do (result (int 42)))");
}

// ==========================================================================
// Line continuation (finding 3)
// ==========================================================================

/// Parse a block body and return its debug S-expression.
fn block_shape(src: &str) -> (String, usize) {
    let interner = Interner::new();
    let (tokens, _lex) = devtype_syntax::lex(FILE, src, &interner);
    let mut p = Parser::new(tokens, &interner, src, FILE);
    let block = p.parse_block().expect("block");
    let ndiags = p.diagnostics().len();
    let (ast, _) = p.into_parts();
    (
        devtype_syntax::debug::block_sexp(&ast, &interner, &block),
        ndiags,
    )
}

#[test]
fn leading_minus_on_new_line_is_new_statement() {
    // `f(x)\n-g(y)\na` is THREE statements — the leading `-` does NOT continue
    // the previous expression as a subtraction.
    let (s, ndiags) = block_shape("{\n  f(x)\n  -g(y)\n  a\n}");
    assert_eq!(ndiags, 0, "no diagnostics: {s}");
    // Three items: two expr statements + trailing `a`. Crucially, no `(- ...)`
    // binary merging `f(x)` and `g(y)`.
    assert!(
        s.contains("(call (id f) (id x))") && s.contains("(neg (call (id g) (id y)))"),
        "leading `-` must start a new unary statement, not merge: {s}"
    );
    assert!(
        !s.contains("(- (call (id f)"),
        "must not merge into a subtraction: {s}"
    );
}

#[test]
fn pipeline_across_newlines_is_one_opchain() {
    // A user OpSym at the start of a new line CONTINUES the chain (pipeline).
    let (s, ndiags) = block_shape("{\n  xs\n    |> f\n    |> g\n}");
    assert_eq!(ndiags, 0, "no diagnostics: {s}");
    assert!(
        s.contains("(opchain (id xs) [|> (id f)] [|> (id g)])"),
        "multi-line pipeline must be ONE OpChain: {s}"
    );
}

#[test]
fn trailing_operator_continues_across_newline() {
    // `a +\n b` — the operator ENDS the line, so the expression continues.
    let (s, ndiags) = block_shape("{\n  a +\n  b\n}");
    assert_eq!(ndiags, 0, "no diagnostics: {s}");
    assert!(
        s.contains("(+ (id a) (id b))"),
        "trailing `+` must continue onto the next line: {s}"
    );
}

// ==========================================================================
// Record spread: leading-only, at most one (finding 4)
// ==========================================================================

#[test]
fn record_leading_spread_ok() {
    assert_eq!(
        expr_shape("{ ..a, x: 1 }"),
        "(record (x (int 1)) (spread (id a)))"
    );
    // `{ ..a }` alone is fine too.
    assert_eq!(expr_shape("{ ..a }"), "(record (spread (id a)))");
}

#[test]
fn record_non_leading_spread_is_error() {
    let codes = {
        let interner = Interner::new();
        let r = Parser::parse_expr_str("{ x: 1, ..a }", &interner, FILE);
        r.diags
            .iter()
            .map(|d| d.message.clone())
            .collect::<Vec<_>>()
    };
    assert!(
        codes.iter().any(|m| m.contains("spread must come first")),
        "expected 'spread must come first', got {codes:?}"
    );
}

#[test]
fn record_duplicate_spread_is_error() {
    let interner = Interner::new();
    let r = Parser::parse_expr_str("{ ..a, ..b }", &interner, FILE);
    assert!(
        r.diags
            .iter()
            .any(|d| d.message.contains("duplicate spread")),
        "expected 'duplicate spread', got {:?}",
        r.diags.iter().map(|d| &d.message).collect::<Vec<_>>()
    );
}

// ==========================================================================
// Upper< always type args + help (finding 5)
// ==========================================================================

#[test]
fn upper_lt_commits_and_helps() {
    // `Max < count` commits to type args, fails to close, and the diagnostic
    // carries the parenthesize-to-compare help.
    let interner = Interner::new();
    let r = Parser::parse_expr_str("Max < count", &interner, FILE);
    assert!(!r.diags.is_empty(), "expected a diagnostic");
    assert!(
        r.diags
            .iter()
            .any(|d| d.helps.iter().any(|h| h.contains("(Max) < count"))),
        "expected the parenthesize-to-compare help, got {:?}",
        r.diags.iter().map(|d| &d.helps).collect::<Vec<_>>()
    );
}

// ==========================================================================
// Single prefix op (finding 7)
// ==========================================================================

#[test]
fn double_prefix_neg_is_error_with_help() {
    let interner = Interner::new();
    let r = Parser::parse_expr_str("- -x", &interner, FILE);
    assert!(
        r.diags
            .iter()
            .any(|d| d.helps.iter().any(|h| h.contains("-(-x)"))),
        "expected the parenthesize help for `- -x`, got {:?}",
        r.diags
            .iter()
            .map(|d| (&d.message, &d.helps))
            .collect::<Vec<_>>()
    );
}

#[test]
fn double_prefix_not_is_error() {
    let n = expr_diags("not not x");
    assert!(n >= 1, "expected a diagnostic for `not not x`");
}

#[test]
fn binary_minus_then_unary_minus_is_legal() {
    // `a - -b` is ONE prefix on `b` (operand of binary minus) — legal.
    assert_eq!(expr_shape("a - -b"), "(- (id a) (neg (id b)))");
}

// ==========================================================================
// Trailing commas rejected in tuples (finding 8)
// ==========================================================================

#[test]
fn tuple_expr_trailing_comma_is_error() {
    let interner = Interner::new();
    let r = Parser::parse_expr_str("(a,)", &interner, FILE);
    assert!(
        r.diags.iter().any(|d| d.message.contains("not a 1-tuple")),
        "expected the 1-tuple diagnostic, got {:?}",
        r.diags.iter().map(|d| &d.message).collect::<Vec<_>>()
    );
}

#[test]
fn tuple_type_trailing_comma_is_error() {
    let interner = Interner::new();
    let r = Parser::parse_type_str("(A,)", &interner, FILE);
    assert!(
        r.diags.iter().any(|d| d.message.contains("not a 1-tuple")),
        "expected the 1-tuple type diagnostic, got {:?}",
        r.diags.iter().map(|d| &d.message).collect::<Vec<_>>()
    );
}

#[test]
fn tuple_pattern_trailing_comma_is_error() {
    let interner = Interner::new();
    let r = Parser::parse_pattern_str("(a,)", &interner, FILE);
    assert!(
        r.diags.iter().any(|d| d.message.contains("not a 1-tuple")),
        "expected the 1-tuple pattern diagnostic, got {:?}",
        r.diags.iter().map(|d| &d.message).collect::<Vec<_>>()
    );
}

// ==========================================================================
// Bare rest patterns `{ .. }` / `[..]` legal (finding 10)
// ==========================================================================

#[test]
fn bare_rest_record_pattern_ok() {
    assert_eq!(pat_shape("{ .. }"), "(recpat ..)");
}

#[test]
fn bare_rest_array_pattern_ok() {
    assert_eq!(pat_shape("[..]"), "(arrpat ..)");
}

// ==========================================================================
// Property test: parse example expression-lines without panicking
// ==========================================================================

#[test]
fn property_examples_no_panic() {
    // Walk the repo examples and feed every "expression-looking" line to the
    // expression parser. Full-file parsing is slice B; here we only require the
    // parser never panics and never loops forever.
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../examples")
        .canonicalize();
    let Ok(root) = root else {
        // Examples not present in this checkout — nothing to do.
        return;
    };
    let mut files = Vec::new();
    collect_tes(&root, &mut files);
    let interner = Interner::new();
    for f in files {
        let src = std::fs::read_to_string(&f).unwrap_or_default();
        for line in src.lines() {
            let t = line.trim();
            if !looks_like_expr(t) {
                continue;
            }
            // Must not panic; diagnostics are fine (a fragment may be partial).
            let _ = Parser::parse_expr_str(t, &interner, FILE);
        }
    }
}

fn collect_tes(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            collect_tes(&p, out);
        } else if p.extension().and_then(|s| s.to_str()) == Some("dt") {
            out.push(p);
        }
    }
}

/// A crude filter for lines that plausibly stand alone as an expression.
fn looks_like_expr(line: &str) -> bool {
    if line.is_empty() || line.starts_with("//") {
        return false;
    }
    // Skip declaration/statement leaders and structural-only lines.
    const LEADERS: &[&str] = &[
        "module ",
        "import ",
        "export ",
        "type ",
        "enum ",
        "trait ",
        "impl ",
        "function ",
        "async ",
        "foreign ",
        "derive ",
        "let ",
        "for ",
        "return",
        "infixl ",
        "infixr ",
        "infix ",
    ];
    if LEADERS.iter().any(|l| line.starts_with(l)) {
        return false;
    }
    // Must start with something an expression can start with.
    let c = line.chars().next().unwrap();
    c.is_alphanumeric() || matches!(c, '(' | '[' | '"' | '-' | '|')
}

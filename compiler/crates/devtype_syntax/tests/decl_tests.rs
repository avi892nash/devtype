//! Declaration / module parser tests (M2 slice B).
//!
//! Three layers:
//!  1. **Exit gate** — every repo `.dt` file parses with `parse_file` and
//!     ZERO diagnostics; its AST is snapshotted via the debug S-expression
//!     printer.
//!  2. **Round-trip** — parse → pretty-print → reparse yields a structurally
//!     equal AST (compared via the span-insensitive debug printer).
//!  3. **Negative** — ~20 malformed declaration fixtures each assert the right
//!     `ErrCode` and that parser recovery lets following declarations parse.

use std::path::{Path, PathBuf};

use devtype_base::{FileId, Interner};
use devtype_syntax::debug::file_sexp;
use devtype_syntax::parser::parse_file;
use devtype_syntax::printer::print_file;

const FILE: FileId = FileId(0);

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .expect("repo root must resolve")
}

/// All nine repo example files, relative to the repo root.
const EXAMPLES: &[&str] = &[
    "examples/showcase.dt",
    "examples/app/Assets.dt",
    "examples/app/Boot.dt",
    "examples/app/Main.dt",
    "examples/app/Ui.dt",
    "examples/app/Editor/Api.dt",
    "examples/app/Editor/Mount.dt",
    "examples/ffi/Config.dt",
    "examples/ffi/Geo.dt",
];

fn read_example(rel: &str) -> String {
    let path = repo_root().join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

// ==========================================================================
// 1. Exit gate: every example parses with ZERO diagnostics + AST snapshot.
// ==========================================================================

#[test]
fn examples_parse_zero_diagnostics_and_snapshot() {
    for rel in EXAMPLES {
        let src = read_example(rel);
        let interner = Interner::new();
        let r = parse_file(&src, &interner, FILE);
        assert!(
            r.diags.is_empty(),
            "example {rel} produced diagnostics: {:?}",
            r.diags
                .iter()
                .map(|d| (d.code.code_str(), &d.message))
                .collect::<Vec<_>>()
        );
        let sexp = file_sexp(&r.ast, &interner, &r.root);
        let name = rel.replace(['/', '.'], "_");
        insta::assert_snapshot!(name, sexp);
    }
}

// ==========================================================================
// 2. Round-trip: parse -> print -> reparse -> structurally equal.
// ==========================================================================

#[test]
fn examples_round_trip() {
    for rel in EXAMPLES {
        let src = read_example(rel);

        let i1 = Interner::new();
        let r1 = parse_file(&src, &i1, FILE);
        assert!(r1.diags.is_empty(), "first parse of {rel} had diagnostics");
        let sexp1 = file_sexp(&r1.ast, &i1, &r1.root);
        let printed = print_file(&r1.ast, &i1, &r1.root);

        let i2 = Interner::new();
        let r2 = parse_file(&printed, &i2, FILE);
        assert!(
            r2.diags.is_empty(),
            "reparse of printed {rel} produced diagnostics: {:?}\n--- printed ---\n{printed}",
            r2.diags
                .iter()
                .map(|d| (d.code.code_str(), &d.message))
                .collect::<Vec<_>>()
        );
        let sexp2 = file_sexp(&r2.ast, &i2, &r2.root);

        assert_eq!(
            sexp1, sexp2,
            "round-trip mismatch for {rel}\n--- printed ---\n{printed}"
        );
    }
}

// ==========================================================================
// 3. Negative declaration fixtures: right ErrCode + recovery.
// ==========================================================================

/// Parse `src` as a file and return `(codes, ast_sexp)`. A well-formed module
/// header is prepended unless the source already starts with `module`.
fn parse_decls(
    src: &str,
) -> (
    Vec<String>,
    String,
    Interner,
    devtype_syntax::File,
    devtype_syntax::Ast,
) {
    // Prepend a module header unless the source already provides a file header
    // (a first line `module Path` with no `{` — a module *block* is not a
    // header and still needs a real file header prepended).
    let first_line = src.trim_start().lines().next().unwrap_or("");
    let has_header = first_line.starts_with("module ") && !first_line.contains('{');
    let full = if has_header {
        src.to_string()
    } else {
        format!("module Test\n{src}")
    };
    let interner = Interner::new();
    let r = parse_file(&full, &interner, FILE);
    let codes = r
        .diags
        .iter()
        .map(|d| d.code.code_str().to_string())
        .collect();
    let sexp = file_sexp(&r.ast, &interner, &r.root);
    (codes, sexp, interner, r.root, r.ast)
}

fn codes_of(src: &str) -> Vec<String> {
    parse_decls(src).0
}

/// Assert the given code appears among the diagnostics.
fn assert_has_code(src: &str, code: &str) {
    let codes = codes_of(src);
    assert!(
        codes.iter().any(|c| c == code),
        "expected {code} for source:\n{src}\ngot: {codes:?}"
    );
}

/// Assert the source parses with ZERO diagnostics.
fn assert_parses_clean(src: &str) {
    let codes = codes_of(src);
    assert!(
        codes.is_empty(),
        "expected a clean parse for source:\n{src}\ngot: {codes:?}"
    );
}

#[test]
fn gt_split_closes_generics_ctorholes_and_impl_args() {
    // Gt-splitting (grammar/DevType.ebnf: TypeArgs / Generics / CtorHoles / ImplArgs)
    // is exercised for TypeArgs in parser_tests.rs; these close a `>>` (and a
    // `>>>`) at the OTHER three boundaries, each of which must parse cleanly:

    // ImplArgs closing a nested TypeArg: `impl Show<Option<Int>>` -> `>>`.
    assert_parses_clean("impl Show<Option<Int>> {\n}");

    // ImplArgs closing a CtorHole: `impl Monad<Option<_>>` -> `>>` (the higher-
    // kinded instance form used throughout std).
    assert_parses_clean("impl Monad<Option<_>> {\n}");

    // Generics closing a CtorHole in a trait header: `trait Functor<F<_>>`.
    assert_parses_clean("trait Functor<F<_>> {\n}");

    // A triple close `>>>` — Generics over a CtorHole over a nested TypeArg.
    assert_parses_clean("impl Show<Result<Option<Int>, String>> {\n}");
}

#[test]
fn neg_impl_tuple_target_coherence_head() {
    // A tuple (non-nominal) impl target is E-COHERENCE-HEAD at parse time.
    assert_has_code("impl Show<(Int, Int)> {\n}", "E-COHERENCE-HEAD");
}

#[test]
fn neg_impl_record_target_coherence_head() {
    assert_has_code("impl Show<{ x: Int }> {\n}", "E-COHERENCE-HEAD");
}

#[test]
fn neg_impl_fn_target_coherence_head() {
    assert_has_code("impl Show<(Int) -> Int> {\n}", "E-COHERENCE-HEAD");
}

#[test]
fn neg_nested_hole_kind_nest() {
    // `_` nested inside a type argument is E-KIND-NEST.
    assert_has_code("impl Monad<Result<Option<_>, E>> {\n}", "E-KIND-NEST");
}

#[test]
fn neg_module_let_without_annotation() {
    // Module-scope `let` requires a `: Type`.
    assert_has_code("let x = 1\n", "E-PARSE");
}

#[test]
fn neg_foreign_fn_with_body() {
    // A foreign fn is signature-only; a `{ .. }` body is a parse error. The
    // trailing `{` is not a valid line continuation of the signature.
    assert_has_code("foreign function f(x: Int) -> Int {\n  x\n}\n", "E-PARSE");
}

#[test]
fn export_impl_is_accepted_at_parse() {
    // `export impl` parses fine (the checker rejects it later, not the parser).
    let codes = codes_of("export impl Show<Foo> {\n}");
    assert!(
        codes.is_empty(),
        "export impl should parse cleanly; got {codes:?}"
    );
}

#[test]
fn neg_derive_without_impl() {
    // `derive` must be followed by `impl`.
    assert_has_code("derive Eq<Point>\n", "E-PARSE");
}

#[test]
fn neg_fixity_non_integer_prec() {
    // Fixity precedence must be an integer literal.
    assert_has_code("infixl x applyTo as |>\n", "E-PARSE");
}

#[test]
fn neg_fixity_missing_op() {
    assert_has_code("infixl 1 applyTo as foo\n", "E-PARSE");
}

#[test]
fn neg_fixity_prec_out_of_range() {
    // Precedence must be a single digit 0..=9; `10` is E-PARSE.
    assert_has_code("infixl 10 f as <*>\n", "E-PARSE");
}

#[test]
fn neg_module_header_not_newline_terminated() {
    // `module A import B` on ONE line — the header must be Newline-terminated.
    let interner = Interner::new();
    let r = parse_file("module A import B\n", &interner, FILE);
    assert!(
        r.diags.iter().any(|d| d.code.code_str() == "E-PARSE"),
        "expected E-PARSE for a header not terminated by a newline, got {:?}",
        r.diags
            .iter()
            .map(|d| (d.code.code_str(), &d.message))
            .collect::<Vec<_>>()
    );
}

#[test]
fn neg_empty_export_list() {
    // `export { }` must list at least one item.
    assert_has_code("export { } from P\n", "E-PARSE");
    assert_has_code("export { }\n", "E-PARSE");
}

#[test]
fn recovery_bad_stmt_does_not_swallow_fn_closer() {
    // A statement-level error inside a fn body must NOT let recovery eat the
    // fn's closing `}` and the following declaration. Here the fn body has a
    // bare `let` (no pattern/`=`); recovery must still parse the SECOND decl.
    let (codes, sexp, ..) = parse_decls("function f() -> Int {\n  let\n}\nlet ok: Int = 1\n");
    assert!(
        codes.iter().any(|c| c == "E-PARSE"),
        "expected an E-PARSE from the bad `let`, got {codes:?}"
    );
    assert!(
        sexp.contains("let ok"),
        "recovery must parse the following `let ok: Int = 1`: {sexp}"
    );
    // Both the (broken) fn and the recovered let are present: >= 2 decls.
    let decl_count = sexp.matches("(fn f").count() + sexp.matches("let ok").count();
    assert!(decl_count >= 2, "expected >= 2 decls (fn + let): {sexp}");
}

#[test]
fn neg_re_export_bad_syntax() {
    // `export ( .. )` paren form is disallowed — the `(` is neither `{` nor a
    // declaration leader, so it fails.
    assert_has_code("export (a, b) from P\n", "E-PARSE");
}

#[test]
fn neg_re_export_star_without_from() {
    assert_has_code("export *\n", "E-PARSE");
}

#[test]
fn neg_import_attr_non_string() {
    // `with { type: json }` — the value must be a string literal.
    assert_has_code(
        "module Test\nimport A.B (c) with { type: json }\n",
        "E-PARSE",
    );
}

#[test]
fn neg_unterminated_module_block() {
    assert_has_code("module Inner {\n  type X = Int\n", "E-PARSE");
}

#[test]
fn neg_enum_missing_brace() {
    assert_has_code("enum Color Red, Green\n", "E-PARSE");
}

#[test]
fn neg_type_decl_missing_eq() {
    assert_has_code("type Foo Int\n", "E-PARSE");
}

#[test]
fn neg_fn_missing_return_type() {
    assert_has_code("function f(x: Int) { x }\n", "E-PARSE");
}

#[test]
fn neg_fn_missing_param_type() {
    assert_has_code("function f(x) -> Int = x\n", "E-PARSE");
}

#[test]
fn neg_trait_generic_ctor_hole_in_fn() {
    // CtorHoles live only in trait heads: a `<_>` in fn generics is a parse
    // error (the generic param must be an Upper, `_` is not).
    assert_has_code("function f<M<_>>(x: Int) -> Int = x\n", "E-PARSE");
}

#[test]
fn neg_missing_module_header() {
    let interner = Interner::new();
    let r = parse_file("type X = Int\n", &interner, FILE);
    assert!(
        r.diags.iter().any(|d| d.code.code_str() == "E-PARSE"),
        "expected E-PARSE for a file with no module header"
    );
}

#[test]
fn neg_derive_non_integer_recover_continues() {
    // After a bad decl, the following decl still parses (recovery).
    let (codes, sexp, ..) = parse_decls("derive Eq<Point>\ntype Good = Int\n");
    assert!(codes.iter().any(|c| c == "E-PARSE"));
    assert!(
        sexp.contains("typealias Good"),
        "recovery should have parsed the following `type Good`: {sexp}"
    );
}

// ==========================================================================
// Positive declaration shape spot-checks (exercise each form directly).
// ==========================================================================

fn decl_shape(src: &str) -> String {
    let (codes, sexp, ..) = parse_decls(src);
    assert!(
        codes.is_empty(),
        "unexpected diagnostics for {src:?}: {codes:?}"
    );
    sexp
}

#[test]
fn pos_trait_with_ctor_holes_and_default() {
    let s = decl_shape("trait Monad<M<_>> {\n  function map(self: M, f: g) -> M = self\n}");
    assert!(s.contains("trait Monad (generics M<_>)"), "{s}");
    assert!(s.contains("(default"), "{s}");
}

#[test]
fn pos_impl_with_hole_target() {
    let s = decl_shape("impl<E> Monad<Result<_, E>> {\n}");
    assert!(s.contains("impl (generics E) Monad<Result<_,"), "{s}");
}

#[test]
fn pos_enum_with_per_variant_export() {
    let s = decl_shape("enum E {\n  export A(Int),\n  B,\n}");
    assert!(s.contains("(variant export A"), "{s}");
    assert!(s.contains("(variant B)"), "{s}");
}

#[test]
fn pos_generic_bounds() {
    let s = decl_shape("function f<T: Eq + Show>(x: T) -> T = x\n");
    assert!(s.contains("T:Eq:Show"), "{s}");
}

#[test]
fn pos_fixity_decl() {
    let s = decl_shape("infixl 1 applyTo as |>\n");
    assert!(s.contains("infixl 1 applyTo as |>"), "{s}");
}

#[test]
fn pos_re_export_type_rename() {
    let s = decl_shape("export { type Doc as Document, mount } from A.B\n");
    assert!(
        s.contains("reexport (type Doc as Document) (mount) from A.B"),
        "{s}"
    );
}

#[test]
fn pos_import_with_attrs() {
    let s = decl_shape("import Assets.Config (config) with { type: \"json\" }\n");
    assert!(s.contains("(attr type \"json\")"), "{s}");
}

#[test]
fn pos_module_block() {
    let s = decl_shape("module Types {\n  export type Waypoint = Int\n}");
    assert!(s.contains("module Types (export typealias Waypoint"), "{s}");
}

#[test]
fn pos_foreign_forms() {
    let s =
        decl_shape("foreign function g(x: Int) -> Int\nforeign let k: Int\nforeign type Opaque\n");
    assert!(s.contains("foreign fn g"), "{s}");
    assert!(s.contains("foreign let k"), "{s}");
    assert!(s.contains("foreign type Opaque"), "{s}");
}

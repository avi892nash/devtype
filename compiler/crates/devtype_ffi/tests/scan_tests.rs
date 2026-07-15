//! Unit tests for the companion scanner + verifier.

use devtype_base::{FileId, Span};
use devtype_ffi::{
    scan, verify_companion, Arity, CompanionInputs, DeclaredMember, ExportKind, ExtraExports,
    ForeignKind, VerifyConfig,
};

fn f0() -> FileId {
    FileId(0)
}

fn codes(src: &str) -> Vec<String> {
    scan(f0(), src)
        .lints
        .iter()
        .map(|d| d.code.code_str().to_string())
        .collect()
}

fn has(src: &str, code: &str) -> bool {
    codes(src).iter().any(|c| c == code)
}

// ---- export extraction --------------------------------------------------

#[test]
fn extracts_function_and_const_exports() {
    let src = "export function f(a, b) { return a; }\n\
               export const g = (x) => x;\n\
               export const h = async (u) => u;\n\
               export const data = { a: 1 };\n\
               const helper = (z) => z;\n";
    let sc = scan(f0(), src);
    let names: Vec<&str> = sc.exports.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, vec!["f", "g", "h", "data"]);
    assert_eq!(sc.export("f").unwrap().kind, ExportKind::Fn);
    assert_eq!(
        sc.export("f").unwrap().arity,
        Arity::Known {
            count: 2,
            has_rest_or_default: false
        }
    );
    assert_eq!(
        sc.export("g").unwrap().arity,
        Arity::Known {
            count: 1,
            has_rest_or_default: false
        }
    );
    assert!(sc.export("h").unwrap().is_async);
    assert_eq!(sc.export("data").unwrap().kind, ExportKind::Const);
    assert_eq!(sc.export("data").unwrap().arity, Arity::Unknown);
    // The private helper is NOT an export.
    assert!(sc.export("helper").is_none());
}

#[test]
fn arity_rest_and_default_flagged() {
    let sc = scan(f0(), "export const f = (a, ...rest) => a;\n");
    assert_eq!(
        sc.export("f").unwrap().arity,
        Arity::Known {
            count: 2,
            has_rest_or_default: true
        }
    );
    let sc2 = scan(f0(), "export function g(a, b = 3) {}\n");
    assert_eq!(
        sc2.export("g").unwrap().arity,
        Arity::Known {
            count: 2,
            has_rest_or_default: true
        }
    );
}

#[test]
fn export_list_and_rename() {
    let sc = scan(f0(), "const a = 1;\nconst b = 2;\nexport { a, b as c };\n");
    let names: Vec<&str> = sc.exports.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, vec!["a", "c"]);
}

// ---- companion-form codes ----------------------------------------------

#[test]
fn export_default_rejected() {
    assert!(has("export default function () {}\n", "E-FFI-DEFAULT"));
}

#[test]
fn export_star_rejected() {
    assert!(has("export * from \"./x.js\";\n", "E-FFI-EXPORT-STAR"));
}

#[test]
fn cjs_rejected() {
    assert!(has("const x = require(\"fs\");\n", "E-FFI-CJS"));
    assert!(has("module.exports = {};\n", "E-FFI-CJS"));
    assert!(has("exports.foo = 1;\n", "E-FFI-CJS"));
}

#[test]
fn reexport_bare_rejected() {
    assert!(has("export { x } from \"react\";\n", "E-FFI-REEXPORT-BARE"));
}

#[test]
fn reexport_relative_allowed() {
    let sc = scan(f0(), "export { x } from \"./helper.js\";\n");
    assert!(sc.lints.is_empty());
    assert_eq!(sc.exports.len(), 1);
    assert_eq!(sc.imports.len(), 1);
    assert!(sc.imports[0].is_reexport);
}

// ---- top-level purity ---------------------------------------------------

#[test]
fn toplevel_call_rejected() {
    assert!(has("sdk.init({ key: 1 });\n", "E-FFI-TOPLEVEL"));
    assert!(has("const x = compute();\n", "E-FFI-TOPLEVEL"));
}

#[test]
fn toplevel_new_rejected() {
    assert!(has("const w = new Widget();\n", "E-FFI-TOPLEVEL"));
}

#[test]
fn toplevel_member_access_rejected() {
    assert!(has("const key = window.KEY;\n", "E-FFI-TOPLEVEL"));
}

#[test]
fn toplevel_let_var_rejected() {
    assert!(has("let counter = 0;\n", "E-FFI-TOPLEVEL"));
    assert!(has("var counter = 0;\n", "E-FFI-TOPLEVEL"));
}

#[test]
fn pure_const_object_allowed() {
    let sc = scan(f0(), "const _state = { last: null };\n");
    assert!(
        sc.lints.is_empty(),
        "lints: {:?}",
        codes("const _state = { last: null };\n")
    );
}

#[test]
fn arrow_body_calls_allowed() {
    // Calls INSIDE a function body are legal (the trust zone).
    let src = "export const f = (x) => compute(x).then(y => y + 1);\n";
    assert!(scan(f0(), src).lints.is_empty());
}

#[test]
fn tla_rejected_and_never_opted_out() {
    assert!(has("const x = await fetch();\n", "E-FFI-TLA"));
    assert!(has("await something;\n", "E-FFI-TLA"));
}

#[test]
fn eval_disables_shaking() {
    let sc = scan(f0(), "export const call = (n) => eval(n + \"()\");\n");
    assert!(sc.has_eval);
    assert!(sc.lints.iter().any(|d| d.code.code_str() == "W-FFI-EVAL"));
}

#[test]
fn function_with_used_as_ctor_flags_eval() {
    assert!(
        scan(
            f0(),
            "export const mk = () => new Function(\"return 1\");\n"
        )
        .has_eval
    );
}

#[test]
fn rel_dynimport_in_body_warns() {
    let src = "export const load = () => { return import(\"./chunk.js\"); };\n";
    assert!(has(src, "W-FFI-REL-DYNIMPORT"));
}

// ---- imports ------------------------------------------------------------

#[test]
fn classifies_imports() {
    let src = "import { JsError } from \"./prim.ffi.js\";\n\
               import fs from \"node:fs\";\n";
    let sc = scan(f0(), src);
    assert_eq!(sc.imports.len(), 2);
    assert_eq!(sc.imports[0].spec, "./prim.ffi.js");
    assert_eq!(sc.imports[1].spec, "node:fs");
}

// ---- determinism --------------------------------------------------------

#[test]
fn digest_is_deterministic() {
    let src = "export function f(a) {}\nexport const g = (x) => x;\n";
    let a = scan(f0(), src).digest;
    let b = scan(f0(), src).digest;
    assert_eq!(a, b);
    // A body-only edit that does not change the top-level shape keeps the
    // digest stable.
    let src2 = "export function f(a) { return a + 1; }\nexport const g = (x) => x * 2;\n";
    assert_eq!(scan(f0(), src2).digest, a);
    // Adding an export changes the digest.
    let src3 = "export function f(a) {}\nexport const g = (x) => x;\nexport const z = 1;\n";
    assert_ne!(scan(f0(), src3).digest, a);
}

// ---- verification set comparison ---------------------------------------

fn member(name: &str, kind: ForeignKind, arity: u32) -> DeclaredMember {
    DeclaredMember {
        name: name.to_string(),
        kind,
        arity,
        is_async: false,
        throws: false,
        span: Span::new(FileId(1), 0, 1),
        in_nested_block: false,
    }
}

fn vcfg() -> VerifyConfig {
    VerifyConfig {
        extra_exports: ExtraExports::Warn,
        allow_unsafe_top_level: false,
    }
}

fn verify(
    module: &str,
    disp: &str,
    csrc: Option<&str>,
    declared: &[DeclaredMember],
) -> Vec<String> {
    let cfg = vcfg();
    let inputs = CompanionInputs {
        module_path: module,
        companion_display: disp,
        companion: csrc.map(|s| (f0(), s)),
        declared,
        helpers: &[],
        sibling_module_basenames: &[],
        infra_allow: &[],
        config: &cfg,
        anchor: Span::new(FileId(1), 0, 1),
    };
    verify_companion(&inputs)
        .iter()
        .map(|d| d.code.code_str().to_string())
        .collect()
}

#[test]
fn missing_export_is_error() {
    let decl = [member("schedule", ForeignKind::Fn, 2)];
    let got = verify(
        "App.Clock",
        "Clock.ffi.js",
        Some("export const now = () => 0;\n"),
        &decl,
    );
    assert!(got.iter().any(|c| c == "E-FFI-MISSING"));
}

#[test]
fn nearest_name_suggestion() {
    let decl = [member("schedule", ForeignKind::Fn, 2)];
    let cfg = vcfg();
    let inputs = CompanionInputs {
        module_path: "App.Clock",
        companion_display: "Clock.ffi.js",
        companion: Some((f0(), "export const schedul = () => 0;\n")),
        declared: &decl,
        helpers: &[],
        sibling_module_basenames: &[],
        infra_allow: &[],
        config: &cfg,
        anchor: Span::new(FileId(1), 0, 1),
    };
    let diags = verify_companion(&inputs);
    let missing = diags
        .iter()
        .find(|d| d.code.code_str() == "E-FFI-MISSING")
        .unwrap();
    assert!(missing.helps.iter().any(|h| h.contains("schedul")));
}

#[test]
fn extra_export_warns() {
    let decl = [member("f", ForeignKind::Fn, 1)];
    let got = verify(
        "M",
        "M.ffi.js",
        Some("export const f = (x) => x;\nexport const helper = (y) => y;\n"),
        &decl,
    );
    assert!(got.iter().any(|c| c == "W-FFI-EXTRA"));
}

#[test]
fn extra_export_allow_suppresses() {
    let decl = [member("f", ForeignKind::Fn, 1)];
    let cfg = VerifyConfig {
        extra_exports: ExtraExports::Allow,
        allow_unsafe_top_level: false,
    };
    let inputs = CompanionInputs {
        module_path: "M",
        companion_display: "M.ffi.js",
        companion: Some((
            f0(),
            "export const f = (x) => x;\nexport const helper = 1;\n",
        )),
        declared: &decl,
        helpers: &[],
        sibling_module_basenames: &[],
        infra_allow: &[],
        config: &cfg,
        anchor: Span::new(FileId(1), 0, 1),
    };
    let got: Vec<String> = verify_companion(&inputs)
        .iter()
        .map(|d| d.code.code_str().to_string())
        .collect();
    assert!(!got.iter().any(|c| c == "W-FFI-EXTRA"));
}

#[test]
fn arity_mismatch_warns() {
    let decl = [member("f", ForeignKind::Fn, 1)];
    let got = verify(
        "M",
        "M.ffi.js",
        Some("export const f = (a, b, c) => a;\n"),
        &decl,
    );
    assert!(got.iter().any(|c| c == "W-FFI-ARITY"));
}

#[test]
fn nofile_when_members_but_no_companion() {
    let decl = [member("f", ForeignKind::Fn, 1)];
    let got = verify("M", "M.ffi.js", None, &decl);
    assert!(got.iter().any(|c| c == "E-FFI-NOFILE"));
}

#[test]
fn orphan_when_companion_but_no_members() {
    let got = verify("M", "M.ffi.js", Some("export const f = () => 0;\n"), &[]);
    assert!(got.iter().any(|c| c == "W-FFI-ORPHAN"));
}

#[test]
fn foreign_type_backing_export_is_not_extra() {
    // A `foreign type` whose companion exports a same-named class is not extra.
    let decl = [
        member("normalizeRaise", ForeignKind::Fn, 1),
        DeclaredMember {
            name: "DevTypeRaise".to_string(),
            kind: ForeignKind::Type,
            ..member("DevTypeRaise", ForeignKind::Type, 0)
        },
    ];
    let src = "export class DevTypeRaise {}\nexport function normalizeRaise(e) { return e; }\n";
    let got = verify("Std.Prim", "prim.ffi.js", Some(src), &decl);
    assert!(!got.iter().any(|c| c == "W-FFI-EXTRA"), "got: {got:?}");
}

#[test]
fn cross_companion_import_rejected() {
    let decl = [member("f", ForeignKind::Fn, 0)];
    let src = "import { x } from \"./Other.ffi.js\";\nexport const f = () => x;\n";
    let got = verify("M", "M.ffi.js", Some(src), &decl);
    assert!(got.iter().any(|c| c == "E-FFI-CROSS-COMPANION"));
}

#[test]
fn prim_kernel_import_allowed() {
    let decl = [member("f", ForeignKind::Fn, 0)];
    let src = "import { JsError } from \"./prim.ffi.js\";\nexport const f = () => JsError;\n";
    let got = verify("M", "M.ffi.js", Some(src), &decl);
    assert!(!got.iter().any(|c| c == "E-FFI-CROSS-COMPANION"));
}

#[test]
fn import_tes_output_rejected() {
    let decl = [member("f", ForeignKind::Fn, 0)];
    let cfg = vcfg();
    let siblings = vec!["Helper".to_string()];
    let src = "import { x } from \"./Helper.js\";\nexport const f = () => x;\n";
    let inputs = CompanionInputs {
        module_path: "M",
        companion_display: "M.ffi.js",
        companion: Some((f0(), src)),
        declared: &decl,
        helpers: &[],
        sibling_module_basenames: &siblings,
        infra_allow: &[],
        config: &cfg,
        anchor: Span::new(FileId(1), 0, 1),
    };
    let got: Vec<String> = verify_companion(&inputs)
        .iter()
        .map(|d| d.code.code_str().to_string())
        .collect();
    assert!(got.iter().any(|c| c == "E-FFI-IMPORT-DEVTYPE"));
}

#[test]
fn optout_pragma_without_config_errors() {
    let decl = [member("f", ForeignKind::Fn, 0)];
    let src =
        "/* devtype-ffi: allow-unsafe-top-level */\nsideEffect();\nexport const f = () => 0;\n";
    let got = verify("M", "M.ffi.js", Some(src), &decl);
    assert!(got.iter().any(|c| c == "E-FFI-OPTOUT"));
}

#[test]
fn optout_both_present_suppresses_toplevel() {
    let decl = [member("f", ForeignKind::Fn, 0)];
    let cfg = VerifyConfig {
        extra_exports: ExtraExports::Warn,
        allow_unsafe_top_level: true,
    };
    let src =
        "/* devtype-ffi: allow-unsafe-top-level */\nsideEffect();\nexport const f = () => 0;\n";
    let inputs = CompanionInputs {
        module_path: "M",
        companion_display: "M.ffi.js",
        companion: Some((f0(), src)),
        declared: &decl,
        helpers: &[],
        sibling_module_basenames: &[],
        infra_allow: &[],
        config: &cfg,
        anchor: Span::new(FileId(1), 0, 1),
    };
    let got: Vec<String> = verify_companion(&inputs)
        .iter()
        .map(|d| d.code.code_str().to_string())
        .collect();
    assert!(!got.iter().any(|c| c == "E-FFI-TOPLEVEL"), "got: {got:?}");
    assert!(!got.iter().any(|c| c == "E-FFI-OPTOUT"));
}

// ---- B1: header-aware body braces + termination guarantee ----------------

#[test]
fn destructured_param_scans_and_counts_one() {
    // The `{a}` in the PARAM LIST must not be taken as the body brace.
    let sc = scan(f0(), "export function f({a}) {}\nexport const after = 1;\n");
    assert!(sc.lints.is_empty(), "lints: {:?}", sc.lints);
    assert_eq!(
        sc.export("f").unwrap().arity,
        Arity::Known {
            count: 1,
            has_rest_or_default: false
        }
    );
    // The statement AFTER the function is still seen (no mid-statement desync).
    assert!(sc.export("after").is_some());
}

#[test]
fn default_object_param_scans() {
    let sc = scan(
        f0(),
        "export function g(a = {}) {}\nexport const after = 1;\n",
    );
    assert!(sc.lints.is_empty(), "lints: {:?}", sc.lints);
    assert_eq!(
        sc.export("g").unwrap().arity,
        Arity::Known {
            count: 1,
            has_rest_or_default: true
        }
    );
    assert!(sc.export("after").is_some());
}

#[test]
fn class_expression_default_param_scans() {
    let sc = scan(
        f0(),
        "export function h(C = class {}) {}\nexport const after = 1;\n",
    );
    assert!(sc.lints.is_empty(), "lints: {:?}", sc.lints);
    assert_eq!(
        sc.export("h").unwrap().arity,
        Arity::Known {
            count: 1,
            has_rest_or_default: true
        }
    );
    assert!(sc.export("after").is_some());
}

#[test]
fn non_exported_helper_with_destructured_param_scans() {
    let sc = scan(
        f0(),
        "function priv({x, y}) { return x + y; }\nexport const f = (a) => a;\n",
    );
    assert!(sc.lints.is_empty(), "lints: {:?}", sc.lints);
    assert!(sc.export("f").is_some());
}

#[test]
fn unbalanced_companion_is_e_ffi_parse() {
    // A companion that does not parse as an ES module (unbalanced brackets) is
    // `E-FFI-PARSE` (M11 coverage: real trigger through `scan()`, not a
    // hand-built diagnostic). A well-formed companion must NOT fire it.
    assert!(
        has("export function f( {\n", "E-FFI-PARSE"),
        "unbalanced companion should fire E-FFI-PARSE: {:?}",
        codes("export function f( {\n")
    );
    assert!(
        has("export const g = [1, 2\n", "E-FFI-PARSE"),
        "unclosed array should fire E-FFI-PARSE"
    );
    assert!(
        !has("export function f(a) { return a; }\n", "E-FFI-PARSE"),
        "balanced companion must not fire E-FFI-PARSE"
    );
}

#[test]
fn scan_terminates_on_adversarial_inputs() {
    // Regression for the B1 hang: scan() must terminate on ANY input,
    // including stray closers, unbalanced headers, and pathological fragments.
    let corpus = [
        ")",
        ")))))",
        "} ) ] } )",
        "export function f({a}) {}",
        "function f(",
        "export function",
        "const = ;",
        "export const f = ({",
        "class",
        "class {",
        "=> => =>",
        "export function f({a: {b: {c}}}, [d, [e]]) {}",
        "function g(a = () => ({})) {} h(); )",
        "`${`${`${x}`}`}`",
        "export { , , }",
        "import",
        "/ / / /",
    ];
    for src in corpus {
        // If any of these hang, the test itself hangs — the harness timeout is
        // the failure signal; reaching the assert means termination.
        let _ = scan(f0(), src);
    }
    // Repeated stray closers must not accumulate unboundedly many lints.
    let big = ") ".repeat(500);
    let sc = scan(f0(), &big);
    assert!(sc.lints.len() <= 501);
}

// ---- m1: trailing comma -------------------------------------------------

#[test]
fn trailing_comma_does_not_inflate_arity() {
    let sc = scan(f0(), "export function add(a, b,) { return a + b; }\n");
    assert_eq!(
        sc.export("add").unwrap().arity,
        Arity::Known {
            count: 2,
            has_rest_or_default: false
        }
    );
    let sc2 = scan(f0(), "export const mul = (a, b,) => a * b;\n");
    assert_eq!(
        sc2.export("mul").unwrap().arity,
        Arity::Known {
            count: 2,
            has_rest_or_default: false
        }
    );
}

// ---- m3: destructured exports are an explicit error ----------------------

#[test]
fn destructured_export_const_is_rejected() {
    let sc = scan(f0(), "export const { a, b } = obj;\n");
    assert!(
        sc.lints
            .iter()
            .any(|d| d.code.code_str() == "E-FFI-TOPLEVEL"
                && d.message.contains("export named bindings")),
        "lints: {:?}",
        sc.lints
    );
    // No phantom export is recorded (the old behavior silently dropped it).
    assert!(sc.exports.is_empty());
}

#[test]
fn destructured_export_array_is_rejected() {
    let sc = scan(f0(), "export const [c, d] = arr;\n");
    assert!(sc
        .lints
        .iter()
        .any(|d| d.code.code_str() == "E-FFI-TOPLEVEL"));
}

#[test]
fn destructured_plain_const_is_rejected() {
    // Non-exported top-level destructuring also evaluates at load.
    let sc = scan(f0(), "const { x } = obj;\n");
    assert!(sc
        .lints
        .iter()
        .any(|d| d.code.code_str() == "E-FFI-TOPLEVEL"));
}

// ---- m4: doc-mandated InitExpr bans --------------------------------------

#[test]
fn proto_key_rejected() {
    let sc = scan(f0(), "export const cfg = { __proto__: evil };\n");
    assert!(
        sc.lints
            .iter()
            .any(|d| d.code.code_str() == "E-FFI-TOPLEVEL" && d.message.contains("__proto__")),
        "lints: {:?}",
        sc.lints
    );
    let sc2 = scan(f0(), "export const cfg = { \"__proto__\": evil };\n");
    assert!(sc2
        .lints
        .iter()
        .any(|d| d.code.code_str() == "E-FFI-TOPLEVEL"));
}

#[test]
fn computed_key_rejected() {
    let sc = scan(f0(), "export const cfg = { [\"k\"]: 1 };\n");
    assert!(
        sc.lints
            .iter()
            .any(|d| d.code.code_str() == "E-FFI-TOPLEVEL" && d.message.contains("computed")),
        "lints: {:?}",
        sc.lints
    );
    // A nested array inside an ARRAY literal is NOT a computed key.
    let ok = scan(f0(), "export const m = [1, [2, 3], 4];\n");
    assert!(ok.lints.is_empty(), "lints: {:?}", ok.lints);
    // An object with an ordinary key is fine.
    let ok2 = scan(f0(), "export const o = { a: [1, 2] };\n");
    assert!(ok2.lints.is_empty(), "lints: {:?}", ok2.lints);
}

#[test]
fn tagged_template_rejected() {
    let sc = scan(f0(), "export const s = tag`hello ${x}`;\n");
    assert!(
        sc.lints
            .iter()
            .any(|d| d.code.code_str() == "E-FFI-TOPLEVEL" && d.message.contains("tagged")),
        "lints: {:?}",
        sc.lints
    );
    // An untagged template of literals is fine.
    let ok = scan(f0(), "export const s = `hello`;\n");
    assert!(ok.lints.is_empty(), "lints: {:?}", ok.lints);
}

// ---- m5: eval member-call false positive ----------------------------------

#[test]
fn member_eval_is_not_w_ffi_eval() {
    let sc = scan(f0(), "export const run = (m, x) => m.eval(x);\n");
    assert!(!sc.has_eval, "lints: {:?}", sc.lints);
    let sc2 = scan(f0(), "export const mk = (interp) => interp.Function(1);\n");
    assert!(!sc2.has_eval);
    let sc3 = scan(f0(), "export const opt = (m, x) => m?.eval(x);\n");
    assert!(!sc3.has_eval);
}

#[test]
fn bare_eval_still_lints() {
    assert!(scan(f0(), "export const run = (x) => eval(x);\n").has_eval);
    assert!(
        scan(
            f0(),
            "export const mk = () => new Function(\"return 1\");\n"
        )
        .has_eval
    );
}

// ---- m2: extraExports "error" severity elevation (wired in M10) -----------

/// `ffi.extraExports: "error"` must FAIL THE BUILD. The contract has two halves:
///
/// 1. **devtype_ffi's half (this test):** `verify_companion` under
///    [`ExtraExports::Error`] still produces the `W-FFI-EXTRA` *code* (the code
///    is preserved — the mode does not mint a new one). The severity *elevation*
///    is deliberately not applied here: severity is authored per code
///    ([`devtype_base::ErrCode::severity`]), and this crate has no policy layer.
/// 2. **The CLI driver's half:** it renders/counts that `W-FFI-EXTRA` as an
///    error under `error` mode and exits non-zero — asserted end-to-end by
///    `extra_exports_error_mode_fails_the_build_via_cli` in
///    `crates/devtype_cli/tests/exit_gates.rs`.
#[test]
fn extra_exports_error_mode_fails_the_build() {
    let decl = [member("f", ForeignKind::Fn, 1)];
    let cfg = VerifyConfig {
        extra_exports: ExtraExports::Error,
        allow_unsafe_top_level: false,
    };
    let inputs = CompanionInputs {
        module_path: "M",
        companion_display: "M.ffi.js",
        companion: Some((
            f0(),
            "export const f = (x) => x;\nexport const helper = 1;\n",
        )),
        declared: &decl,
        helpers: &[],
        sibling_module_basenames: &[],
        infra_allow: &[],
        config: &cfg,
        anchor: Span::new(FileId(1), 0, 1),
    };
    let diags = verify_companion(&inputs);
    // The W-FFI-EXTRA diagnostic is produced with its code preserved; the CLI
    // driver elevates it to error severity (see the crate-level test cited above).
    assert!(diags.iter().any(|d| d.code.code_str() == "W-FFI-EXTRA"));
}

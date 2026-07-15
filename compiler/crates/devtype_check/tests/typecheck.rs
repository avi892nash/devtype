//! M4 slice-A type-infrastructure tests: std/ + examples lower + kind-check +
//! coherence-check clean; kind and coherence negatives; alias-key expansion.

use std::collections::HashMap;
use std::path::PathBuf;

use devtype_base::{DefId, Interner};
use devtype_check::{
    analyze, check_types, Config, DefKind, FnSig, GenericInfo, Signature, TypeInfo,
};
use devtype_types::ty::{CtorParamId, Ty, TyPrinter, TyVarId};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap()
}

fn cfg() -> Config {
    Config::load(&repo_root().join("devtype.json")).unwrap().0
}

fn std_root() -> PathBuf {
    repo_root().join("compiler/std")
}

/// std/ alone lowers + kind-checks + coherence-checks with ZERO diagnostics.
#[test]
fn std_checks_clean() {
    let interner = Interner::new();
    let roots = vec![std_root()];
    let a = analyze(&cfg(), &roots, &interner);
    assert!(
        a.errors().is_empty(),
        "std resolve errors: {:?}",
        a.errors()
    );
    let ti = check_types(&a, &interner);
    let errs: Vec<_> = ti.errors().collect();
    assert!(errs.is_empty(), "std type errors: {errs:?}");
}

fn check_project(sub: &str) {
    let interner = Interner::new();
    let roots = vec![repo_root().join(sub), std_root()];
    let a = analyze(&cfg(), &roots, &interner);
    assert!(
        a.errors().is_empty(),
        "{sub} resolve errors: {:?}",
        a.errors()
    );
    let ti = check_types(&a, &interner);
    let errs: Vec<_> = ti.errors().collect();
    assert!(errs.is_empty(), "{sub} type errors: {errs:?}");
}

#[test]
fn app_checks_clean() {
    check_project("examples/app");
}

#[test]
fn ffi_checks_clean() {
    check_project("examples/ffi");
}

#[test]
fn showcase_checks_clean() {
    // showcase.dt lives alongside app/ffi under examples/, so isolate it.
    let scratch = std::env::temp_dir().join(format!("devtype-tc-showcase-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&scratch);
    std::fs::copy(
        repo_root().join("examples/showcase.dt"),
        scratch.join("showcase.dt"),
    )
    .unwrap();
    let interner = Interner::new();
    let roots = vec![scratch.clone(), std_root()];
    let a = analyze(&cfg(), &roots, &interner);
    let ti = check_types(&a, &interner);
    let a_errs = a.errors();
    let t_errs: Vec<_> = ti.errors().collect();
    let _ = std::fs::remove_dir_all(&scratch);
    assert!(a_errs.is_empty(), "showcase resolve errors: {a_errs:?}");
    assert!(t_errs.is_empty(), "showcase type errors: {t_errs:?}");
}

// ---------------------------------------------------------------------------
// Negative fixtures: write a source file into a scratch dir, run the pipeline,
// and inspect the emitted diagnostic codes.
// ---------------------------------------------------------------------------

/// Run the pipeline over `src` (a single module) plus std/. Returns the codes
/// of the type-checker diagnostics.
fn type_codes(name: &str, src: &str) -> Vec<String> {
    let (codes, _) = type_and_resolve_codes(name, src);
    codes
}

fn type_and_resolve_codes(name: &str, src: &str) -> (Vec<String>, Vec<String>) {
    let scratch = std::env::temp_dir().join(format!(
        "devtype-tc-{}-{}-{}",
        name,
        std::process::id(),
        fastrand_like(src)
    ));
    let _ = std::fs::create_dir_all(&scratch);
    std::fs::write(scratch.join(format!("{name}.dt")), src).unwrap();
    let interner = Interner::new();
    let roots = vec![scratch.clone(), std_root()];
    let a = analyze(&cfg(), &roots, &interner);
    let ti = check_types(&a, &interner);
    let t: Vec<String> = ti
        .diags
        .iter()
        .map(|d| d.code.code_str().to_string())
        .collect();
    let r: Vec<String> = a
        .errors()
        .iter()
        .map(|d| d.code.code_str().to_string())
        .collect();
    let _ = std::fs::remove_dir_all(&scratch);
    (t, r)
}

/// A tiny deterministic hash of the source, to keep scratch dirs distinct.
fn fastrand_like(s: &str) -> u64 {
    let mut h = 1469598103934665603u64;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(1099511628211);
    }
    h
}

fn has(codes: &[String], code: &str) -> bool {
    codes.iter().any(|c| c == code)
}

#[test]
fn kind_arity_wrong_arg_count() {
    // Option is Ctor(1); applying it to two arguments is E-KIND-ARITY.
    let codes = type_codes(
        "KArity",
        "module KArity\n\nexport function f(x: Option<Int, Int>) -> Int = 0\n",
    );
    assert!(has(&codes, "E-KIND-ARITY"), "got {codes:?}");
}

#[test]
fn kind_unapplied_bare_ctor() {
    // A bare `Option` where a proper type is expected is E-KIND-UNAPPLIED.
    let codes = type_codes(
        "KUnapplied",
        "module KUnapplied\n\nexport function f(x: Option) -> Int = 0\n",
    );
    assert!(has(&codes, "E-KIND-UNAPPLIED"), "got {codes:?}");
}

#[test]
fn kind_bound_on_ctor_param() {
    // A trait bound on a constructor parameter is E-KIND-BOUND.
    let src = "module KBound\n\ntrait Bad<M<_>: Eq> {\n  function u(self: M<Int>) -> Int\n}\n";
    let codes = type_codes("KBound", src);
    assert!(has(&codes, "E-KIND-BOUND"), "got {codes:?}");
}

#[test]
fn coherence_duplicate_impl() {
    let src = "module Dup\n\ntrait Show2<T> {\n  function show2(self: T) -> String\n}\n\nenum Foo { A }\n\nimpl Show2<Foo> {\n  function show2(self: Foo) -> String = \"a\"\n}\n\nimpl Show2<Foo> {\n  function show2(self: Foo) -> String = \"b\"\n}\n";
    let codes = type_codes("Dup", src);
    assert!(has(&codes, "E-COHERENCE-DUP"), "got {codes:?}");
}

#[test]
fn coherence_derive_plus_impl_dup() {
    // A hand impl plus a derive for the same (trait, head) is E-COHERENCE-DUP.
    let src = "module DDup\n\nenum Foo { A }\n\nderive impl Eq<Foo>\n\nimpl Eq<Foo> {\n  function eq(self: Foo, other: Foo) -> Bool = true\n}\n";
    let codes = type_codes("DDup", src);
    assert!(has(&codes, "E-COHERENCE-DUP"), "got {codes:?}");
}

#[test]
fn coherence_orphan_impl() {
    // Implementing a std trait for a std type in a user module is an orphan.
    let src =
        "module Orphan\n\nimpl Show<String> {\n  function show(self: String) -> String = self\n}\n";
    let codes = type_codes("Orphan", src);
    assert!(has(&codes, "E-COHERENCE-DUP"), "orphan diag; got {codes:?}");
}

#[test]
fn coherence_wrong_impl_arity() {
    // Monad's constructor parameter has arity 1; two holes is E-KIND-ARITY.
    let src = "module WArity\n\nimpl Monad<Option<_, _>> {\n  function pure<A>(x: A) -> Option<A> = Some(x)\n  function bind<A, B>(self: Option<A>, f: (A) -> Option<B>) -> Option<B> = None\n}\n";
    let codes = type_codes("WArity", src);
    assert!(has(&codes, "E-KIND-ARITY"), "got {codes:?}");
}

#[test]
fn coherence_missing_trait_item() {
    let src = "module Missing\n\ntrait T2<X> {\n  function foo(self: X) -> Int\n}\n\nenum E2 { A }\n\nimpl T2<E2> {\n}\n";
    let codes = type_codes("Missing", src);
    assert!(
        has(&codes, "E-COHERENCE-DUP"),
        "missing-item; got {codes:?}"
    );
}

#[test]
fn coherence_mismatched_trait_item() {
    // foo returns Int in the trait, String in the impl.
    let src = "module Mismatch\n\ntrait T3<X> {\n  function foo(self: X) -> Int\n}\n\nenum E3 { A }\n\nimpl T3<E3> {\n  function foo(self: E3) -> String = \"a\"\n}\n";
    let codes = type_codes("Mismatch", src);
    assert!(has(&codes, "E-COHERENCE-DUP"), "mismatch; got {codes:?}");
}

#[test]
fn coherence_export_impl_rejected() {
    let src = "module ExpImpl\n\ntrait Show4<T> {\n  function show4(self: T) -> String\n}\n\nenum Foo { A }\n\nexport impl Show4<Foo> {\n  function show4(self: Foo) -> String = \"a\"\n}\n";
    let codes = type_codes("ExpImpl", src);
    assert!(has(&codes, "E-COHERENCE-DUP"), "export impl; got {codes:?}");
}

#[test]
fn coherence_unsupported_derive() {
    // A trait outside the curated set is E-DERIVE-UNSUPPORTED.
    let src = "module UDerive\n\ntrait Weird<T> {\n  function w(self: T) -> Int\n}\n\nenum Foo { A }\n\nderive impl Weird<Foo>\n";
    let codes = type_codes("UDerive", src);
    assert!(has(&codes, "E-DERIVE-UNSUPPORTED"), "got {codes:?}");
}

#[test]
fn alias_except_keys_as_result() {
    // `Except<_>` expands to `Result<...>` before coherence keying, so a local
    // trait implemented for both `Result<_, E>` and `Except<_>` collides on the
    // same (trait, Result) key — proving alias-head expansion drives keying.
    let src = "module AliasKey\n\nimport Std.Except (Except)\n\ntrait Mon<M<_>> {\n}\n\nimpl<E> Mon<Result<_, E>> {\n}\n\nimpl Mon<Except<_>> {\n}\n";
    let (t, r) = type_and_resolve_codes("AliasKey", src);
    assert!(r.is_empty(), "unexpected resolve errors: {r:?}");
    assert!(has(&t, "E-COHERENCE-DUP"), "alias key dup; got {t:?}");
    // The ONLY diagnostic is the collision — no orphan noise (trait is local).
    assert_eq!(t.len(), 1, "expected exactly one diag, got {t:?}");
}

// ---------------------------------------------------------------------------
// Signature-lowering snapshots
// ---------------------------------------------------------------------------

/// Render every lowered signature of the named std modules to a deterministic
/// dump, and snapshot it. Exercises fn / enum / alias / trait (with a
/// constructor parameter) lowering end-to-end.
#[test]
fn signature_lowering_snapshot() {
    let interner = Interner::new();
    let roots = vec![std_root()];
    let a = analyze(&cfg(), &roots, &interner);
    let ti = check_types(&a, &interner);

    let mut out = String::new();
    for path in ["Std.Option", "Std.Except", "Std.Control"] {
        out.push_str(&format!("========== {path} ==========\n"));
        let mid = a.graph.by_path[path];
        // All DefIds owned by this module, ordered by (kind, name) for stability.
        let mut defs: Vec<(DefId, String)> = a
            .resolved
            .defs
            .iter()
            .enumerate()
            .filter(|(_, d)| d.module == mid && !matches!(d.kind, DefKind::Module))
            .map(|(i, d)| (DefId(i as u32), interner.resolve(d.name).to_string()))
            .collect();
        defs.sort_by(|x, y| x.1.cmp(&y.1).then(x.0.cmp(&y.0)));
        for (id, name) in defs {
            if let Some(sig) = ti.sigs.get(&id) {
                out.push_str(&format!("{name}: {}\n", render_sig(&ti, &interner, sig)));
            }
        }
        out.push('\n');
    }
    insta::assert_snapshot!("std_signatures", out);
}

fn render_sig(ti: &TypeInfo, interner: &Interner, sig: &Signature) -> String {
    match sig {
        Signature::Fn(f) => render_fn(ti, interner, f, "function"),
        Signature::Ctor(f) => render_fn(ti, interner, f, "ctor"),
        Signature::Let(t) => format!(
            "let {}",
            print_ty(ti, interner, t, &HashMap::new(), &HashMap::new())
        ),
        Signature::Alias { params, body } => {
            let vn = var_names(params);
            format!(
                "type{} = {}",
                render_params(params),
                print_ty(ti, interner, body, &vn, &HashMap::new())
            )
        }
        Signature::Record { params, fields } => {
            let vn = var_names(params);
            let fs: Vec<String> = fields
                .iter()
                .map(|(n, t)| {
                    format!(
                        "{}: {}",
                        interner.resolve(*n),
                        print_ty(ti, interner, t, &vn, &HashMap::new())
                    )
                })
                .collect();
            format!("record{} {{ {} }}", render_params(params), fs.join(", "))
        }
        Signature::Enum { params, variants } => {
            let vn = var_names(params);
            let vs: Vec<String> = variants
                .iter()
                .map(|(n, tys)| {
                    let payload: Vec<String> = tys
                        .iter()
                        .map(|t| print_ty(ti, interner, t, &vn, &HashMap::new()))
                        .collect();
                    if payload.is_empty() {
                        interner.resolve(*n).to_string()
                    } else {
                        format!("{}({})", interner.resolve(*n), payload.join(", "))
                    }
                })
                .collect();
            format!("enum{} {{ {} }}", render_params(params), vs.join(", "))
        }
        Signature::ForeignType { params } => format!("foreign type{}", render_params(params)),
        Signature::Trait(t) => {
            let mut cn: HashMap<CtorParamId, String> = HashMap::new();
            let mut head = Vec::new();
            for p in &t.params {
                if let Some(c) = p.ctor {
                    cn.insert(c, interner.resolve(p.name).to_string());
                    head.push(format!("{}<{}>", interner.resolve(p.name), holes(p.kind)));
                } else {
                    head.push(interner.resolve(p.name).to_string());
                }
            }
            let items: Vec<String> = t
                .items
                .iter()
                .map(|it| {
                    let vn = var_names(&it.sig.generics);
                    format!(
                        "  {}: {}",
                        interner.resolve(it.name),
                        print_fn_ty(ti, interner, &it.sig, &vn, &cn)
                    )
                })
                .collect();
            format!("trait<{}> {{\n{}\n}}", head.join(", "), items.join("\n"))
        }
    }
}

fn holes(k: devtype_types::Kind) -> String {
    match k {
        devtype_types::Kind::Ctor(n) => vec!["_"; n as usize].join(", "),
        devtype_types::Kind::Type => String::new(),
    }
}

fn render_fn(ti: &TypeInfo, interner: &Interner, f: &FnSig, kw: &str) -> String {
    let vn = var_names(&f.generics);
    format!(
        "{kw}{} {}",
        render_params(&f.generics),
        print_fn_ty(ti, interner, f, &vn, &HashMap::new())
    )
}

fn render_params(params: &[GenericInfo]) -> String {
    if params.is_empty() {
        return String::new();
    }
    let names: Vec<String> = params.iter().map(|g| format!("t{}", g.var.0)).collect();
    format!("<{}>", names.join(", "))
}

fn var_names(params: &[GenericInfo]) -> HashMap<TyVarId, String> {
    // We do NOT map to source names — vars render as tN so the snapshot is
    // insensitive to interner ordering; the map only supplies row/var display.
    let mut m = HashMap::new();
    for g in params {
        m.insert(g.var, format!("t{}", g.var.0));
    }
    m
}

fn print_fn_ty(
    ti: &TypeInfo,
    interner: &Interner,
    f: &FnSig,
    vn: &HashMap<TyVarId, String>,
    cn: &HashMap<CtorParamId, String>,
) -> String {
    let ty = Ty::Fn {
        params: f.params.clone(),
        ret: Box::new(f.ret.clone()),
        throws: f.throws.clone().map(Box::new),
    };
    let async_ = if f.is_async { "async " } else { "" };
    format!("{async_}{}", print_ty(ti, interner, &ty, vn, cn))
}

fn print_ty(
    ti: &TypeInfo,
    interner: &Interner,
    t: &Ty,
    vn: &HashMap<TyVarId, String>,
    cn: &HashMap<CtorParamId, String>,
) -> String {
    let head = |id: DefId| {
        ti.names
            .get(&id)
            .cloned()
            .unwrap_or_else(|| format!("?{}", id.0))
    };
    let var = |v: TyVarId| vn.get(&v).cloned();
    let cp = |c: CtorParamId| cn.get(&c).cloned().unwrap_or_else(|| format!("M{}", c.0));
    let p = TyPrinter::new(interner, &head, &var, &cp);
    p.print(t)
}

// ===========================================================================
// M4 slice-B body-checker negative fixtures.
//
// Each writes a compact module (plus std/) and asserts the expected body-check
// diagnostic code fires; a subset additionally pins the primary span to the
// offending subexpression.
// ===========================================================================

/// The type-checker diagnostics as `(code, start, end)` triples.
fn type_diags(name: &str, src: &str) -> Vec<(String, u32, u32)> {
    let scratch = std::env::temp_dir().join(format!(
        "devtype-tcn-{}-{}-{}",
        name,
        std::process::id(),
        fastrand_like(src)
    ));
    let _ = std::fs::create_dir_all(&scratch);
    std::fs::write(scratch.join(format!("{name}.dt")), src).unwrap();
    let interner = Interner::new();
    let roots = vec![scratch.clone(), std_root()];
    let a = analyze(&cfg(), &roots, &interner);
    let ti = check_types(&a, &interner);
    let out = ti
        .diags
        .iter()
        .map(|d| {
            (
                d.code.code_str().to_string(),
                d.primary.start,
                d.primary.end,
            )
        })
        .collect();
    let _ = std::fs::remove_dir_all(&scratch);
    out
}

fn codes_of(ds: &[(String, u32, u32)]) -> Vec<String> {
    ds.iter().map(|d| d.0.clone()).collect()
}

/// Assert some diagnostic with `code` spans exactly the (first) occurrence of
/// `needle` in `src`.
fn assert_span(src: &str, ds: &[(String, u32, u32)], code: &str, needle: &str) {
    let off = src.find(needle).expect("needle not found in source") as u32;
    let want = (off, off + needle.len() as u32);
    let got: Vec<(u32, u32)> = ds
        .iter()
        .filter(|d| d.0 == code)
        .map(|d| (d.1, d.2))
        .collect();
    assert!(
        got.contains(&want),
        "expected a {code} at span {want:?} for `{needle}`, got {got:?}"
    );
}

fn tc(name: &str, src: &str) -> Vec<String> {
    codes_of(&type_diags(name, src))
}

// ---- type mismatches ------------------------------------------------------

#[test]
fn neg_call_arg_mismatch() {
    let src = "module M\nimport Std.String (length)\nexport function f() -> Int = length(42)\n";
    let ds = type_diags("CallArg", src);
    assert!(has(&codes_of(&ds), "E-TYPE-MISMATCH"), "{ds:?}");
    assert_span(src, &ds, "E-TYPE-MISMATCH", "42");
}

#[test]
fn neg_return_mismatch() {
    let src = "module M\nexport function f() -> Int = \"hi\"\n";
    let ds = type_diags("Ret", src);
    assert!(has(&codes_of(&ds), "E-TYPE-MISMATCH"), "{ds:?}");
    assert_span(src, &ds, "E-TYPE-MISMATCH", "\"hi\"");
}

#[test]
fn neg_return_stmt_mismatch() {
    let src = "module M\nexport function f() -> Int {\n  return \"x\"\n}\n";
    assert!(has(&tc("RetStmt", src), "E-TYPE-MISMATCH"));
}

#[test]
fn neg_if_branch_divergence() {
    let src = "module M\nexport function f(b: Bool) -> Int = if b { 1 } else { \"x\" }\n";
    assert!(has(&tc("IfDiv", src), "E-TYPE-MISMATCH"));
}

#[test]
fn neg_array_element_mismatch() {
    let src = "module M\nexport function f() -> Array<Int> = [1, \"x\"]\n";
    let ds = type_diags("ArrEl", src);
    assert!(has(&codes_of(&ds), "E-TYPE-MISMATCH"), "{ds:?}");
    assert_span(src, &ds, "E-TYPE-MISMATCH", "\"x\"");
}

#[test]
fn neg_call_arity() {
    let src =
        "module M\nimport Std.String (concat)\nexport function f() -> String = concat(\"a\")\n";
    assert!(has(&tc("Arity", src), "E-ARITY"));
}

#[test]
fn neg_ctor_arity() {
    let src = "module M\nenum E { C(Int, Int) }\nexport function f() -> E = C(1)\n";
    assert!(has(&tc("CtorArity", src), "E-ARITY"));
}

#[test]
fn neg_ctor_arg_mismatch() {
    let src = "module M\nenum E { C(Int) }\nexport function f() -> E = C(\"x\")\n";
    assert!(has(&tc("CtorArg", src), "E-TYPE-MISMATCH"));
}

#[test]
fn neg_unknown_field_access() {
    let src = "module M\nexport type R = { export x: Int }\nexport function f(r: R) -> Int = r.y\n";
    let ds = type_diags("UnkField", src);
    assert!(has(&codes_of(&ds), "E-UNKNOWN-FIELD"), "{ds:?}");
    assert_span(src, &ds, "E-UNKNOWN-FIELD", "r.y");
}

#[test]
fn neg_missing_record_field() {
    let src =
        "module M\nexport type R = { export x: Int, export y: Int }\nexport function f() -> R = R { x: 1 }\n";
    assert!(has(&tc("Missing", src), "E-TYPE-MISMATCH"));
}

#[test]
fn neg_extra_record_field() {
    let src = "module M\nexport type R = { export x: Int }\nexport function f() -> R = R { x: 1, z: 2 }\n";
    assert!(has(&tc("Extra", src), "E-UNKNOWN-FIELD"));
}

#[test]
fn neg_record_field_type_mismatch() {
    let src =
        "module M\nexport type R = { export x: Int }\nexport function f() -> R = R { x: \"s\" }\n";
    let ds = type_diags("FieldTy", src);
    assert!(has(&codes_of(&ds), "E-TYPE-MISMATCH"), "{ds:?}");
    assert_span(src, &ds, "E-TYPE-MISMATCH", "\"s\"");
}

#[test]
fn neg_spread_wrong_nominal() {
    let src = "module M\nexport type A = { export x: Int }\nexport type B = { export x: Int }\nexport function f(b: B) -> A = A { ..b }\n";
    assert!(has(&tc("Spread", src), "E-TYPE-MISMATCH"));
}

#[test]
fn neg_record_ctor_on_enum() {
    let src = "module M\nenum E { X }\nexport function f() -> E = E { }\n";
    assert!(has(&tc("EnumRec", src), "E-TYPE-MISMATCH"));
}

#[test]
fn functional_record_update_keeps_base_type() {
    // `{ ..u, name: x }` types as the base record's type with `name` replaced —
    // it must NOT collapse to `{ name: String }` (the dropped-base-fields bug).
    // A well-typed use of the result's OTHER fields must check clean.
    let src = "module M\n\
        export type User = { export id: Int, export name: String }\n\
        export function rename(u: User, x: String) -> User = { ..u, name: x }\n\
        export function idAfter(u: User, x: String) -> Int = rename(u, x).id\n";
    let ds = tc("RecUpd", src);
    assert!(!has(&ds, "E-TYPE-MISMATCH"), "unexpected mismatch: {ds:?}");
    assert!(!has(&ds, "E-UNKNOWN-FIELD"), "unexpected: {ds:?}");
}

#[test]
fn functional_record_update_unknown_field_errors() {
    // Field ADDITION stays an error (closed records): a spread field that does
    // not exist on the base is `E-UNKNOWN-FIELD`.
    let src = "module M\n\
        export type User = { export id: Int, export name: String }\n\
        export function bad(u: User) -> User = { ..u, nope: 1 }\n";
    assert!(has(&tc("RecUpdBad", src), "E-UNKNOWN-FIELD"));
}

#[test]
fn record_update_on_non_record_names_base_type() {
    // `{ ..n, x: 1 }` where n: Int — the error must name the BASE type
    // ("found `Int`"), not degrade to just the listed fields.
    let src = "module M\nexport function f(n: Int) -> Int {\n  let r = { ..n, x: 1 }\n  0\n}\n";
    let scratch = std::env::temp_dir().join(format!(
        "devtype-tcm-SpreadNonRec-{}-{}",
        std::process::id(),
        fastrand_like(src)
    ));
    let _ = std::fs::create_dir_all(&scratch);
    std::fs::write(scratch.join("SpreadNonRec.dt"), src).unwrap();
    let interner = Interner::new();
    let roots = vec![scratch.clone(), std_root()];
    let a = analyze(&cfg(), &roots, &interner);
    let ti = check_types(&a, &interner);
    let _ = std::fs::remove_dir_all(&scratch);
    let msgs: Vec<String> = ti.diags.iter().map(|d| d.message.clone()).collect();
    assert!(
        msgs.iter()
            .any(|m| m.contains("record base") && m.contains("`Int`")),
        "message must name the base type: {msgs:?}"
    );
}

#[test]
fn unimported_global_function_call_is_error() {
    // Bug (b): a global function reachable in another module (`okOr` in
    // Std.Option) but NOT imported must ERROR when called bare — it may not be
    // silently typed `Unknown` (M4 ruling: unresolved names are errors).
    let src = "module M\n\
        export function f() -> Result<Int, String> = okOr(Some(1), \"x\")\n";
    assert!(has(&tc("Unimported", src), "E-PARSE"));
}

#[test]
fn unimported_trait_method_calls_are_errors() {
    // Trait methods are ordinary functions resolved through imports/prelude:
    // a bare unimported method name must error, never silently type `Unknown`.
    // (`eq`/`show` live on curated Std.Control traits; `map` on Functor.)
    let eq_src = "module M\nexport function f(a: Int, b: Int) -> Bool = eq(a, b)\n";
    assert!(has(&tc("UnimpEq", eq_src), "E-PARSE"));
    let show_src = "module M\nexport function f(x: Int) -> String = show(x)\n";
    assert!(has(&tc("UnimpShow", show_src), "E-PARSE"));
    let map_src = "module M\nexport function f(xs: Array<Int>) -> Array<Int> = map((n) => n, xs)\n";
    assert!(has(&tc("UnimpMap", map_src), "E-PARSE"));
}

#[test]
fn field_holding_function_call_still_works() {
    // A record field holding a function is called with ordinary `()` — the
    // unimported-name tightening must not affect field-based calls.
    let src = "module M\n\
        export type Ops = { export inc: (Int) -> Int }\n\
        export function f(o: Ops) -> Int = o.inc(1)\n";
    let ds = tc("FieldFn", src);
    assert!(!has(&ds, "E-PARSE"), "field fn call must resolve: {ds:?}");
    assert!(!has(&ds, "E-TYPE-MISMATCH"), "{ds:?}");
}

#[test]
fn local_and_imported_trait_methods_resolve() {
    // A trait method resolves like any value: locally where the trait is
    // declared, or via an explicit import of the method name.
    let local = "module M\n\
        export trait Area<T> { function area(self: T) -> Number }\n\
        export type Sq = { export s: Number }\n\
        impl Area<Sq> {\n\
        \x20 function area(self: Sq) -> Number = self.s * self.s\n\
        }\n\
        export function f(x: Sq) -> Number = area(x)\n";
    let ds = tc("LocalMethod", local);
    assert!(
        !has(&ds, "E-PARSE"),
        "local trait method must resolve: {ds:?}"
    );
    // Importing the method name from the trait's module brings it into scope.
    let imported = "module M\n\
        import Std.Control (Show, show)\n\
        export function f<T: Show>(x: T) -> String = show(x)\n";
    let ds = tc("ImportedMethod", imported);
    assert!(
        !has(&ds, "E-PARSE"),
        "imported trait method must resolve: {ds:?}"
    );
}

// ---- trait / instance requirements ---------------------------------------

#[test]
fn neg_eq_without_instance() {
    let src =
        "module M\nenum Color { R, G }\nexport function f(a: Color, b: Color) -> Bool = a == b\n";
    assert!(has(&tc("Eq", src), "E-NO-INSTANCE"));
}

#[test]
fn neg_ord_without_instance() {
    let src =
        "module M\nenum Color { R, G }\nexport function f(a: Color, b: Color) -> Bool = a < b\n";
    assert!(has(&tc("Ord", src), "E-NO-INSTANCE"));
}

// ---- reserved / duplicate fixity declarations (revision 2026-07-08) -------

#[test]
fn user_redecl_of_reserved_eq_glyph_is_op_reserved() {
    // `== != < <= > >= ++` are reserved operator symbols: a user FixityDecl
    // aliasing one is E-OP-RESERVED (std alone declares them).
    let src = "module M\nfunction myEq(a: Int, b: Int) -> Bool = true\nexport infix 4 myEq as ==\n";
    assert!(
        has(&tc("ResEq", src), "E-OP-RESERVED"),
        "{:?}",
        tc("ResEq", src)
    );
}

#[test]
fn user_redecl_of_concat_glyph_is_op_reserved_not_hijack() {
    // The reviewer's repro: aliasing `++` to an Int function must NOT half-apply
    // (user precedence + builtin lowering). The decl is E-OP-RESERVED and is NOT
    // collected, so the prelude `++` stays in force.
    let src = "module M\nfunction addInts(a: Int, b: Int) -> Int = a + b\nexport infixr 5 addInts as ++\nexport function f() -> Int = 1 ++ 2\n";
    let codes = tc("ResCat", src);
    assert!(has(&codes, "E-OP-RESERVED"), "{codes:?}");
}

#[test]
fn user_pipe_redecl_is_allowed_and_honored() {
    // `|>` is NOT reserved: a local FixityDecl may redeclare it, and the local
    // alias wins over the prelude (here a plain binary alias — the body checks
    // clean because `both(a, f)` is well-typed).
    let src = "module M\nfunction both<A, B>(x: A, f: (A) -> B) -> B = f(x)\nexport infixl 1 both as |>\nexport function go(n: Int) -> Int = n |> ((x: Int) => x + 1)\n";
    let codes = tc("PipeRedecl", src);
    assert!(!has(&codes, "E-OP-RESERVED"), "{codes:?}");
    assert!(codes.is_empty(), "{codes:?}");
}

#[test]
fn duplicate_fixity_decl_same_glyph_is_op_dup() {
    let src = "module M\nfunction f1<A, B>(x: A, f: (A) -> B) -> B = f(x)\nfunction f2<A, B>(x: A, f: (A) -> B) -> B = f(x)\nexport infixl 2 f1 as <&>\nexport infixl 3 f2 as <&>\n";
    assert!(
        has(&tc("DupFix", src), "E-OP-DUP"),
        "{:?}",
        tc("DupFix", src)
    );
}

// ---- pipe: general hole-marker splice (revision 2026-07-08) ---------------

#[test]
fn bare_pipe_arity_mismatch_is_ordinary_call_diag() {
    // `x |> f` rewrites to `f(x)` (unary splice); a non-unary `f` fails with
    // the ordinary call diagnostics, not anything pipe-specific.
    let src = "module M\nfunction add(a: Int, b: Int) -> Int = a + b\nexport function go(n: Int) -> Int = n |> add\n";
    let codes = tc("PipeArity", src);
    assert!(has(&codes, "E-ARITY"), "{codes:?}");
}

#[test]
fn generic_eq_bound_propagates_through_eq_op() {
    // A generic function bounded `A: Eq` may use `==` (grammar revision
    // 2026-07-08: `==` is the std `Eq` operator): the bound satisfies
    // `require_class`, so the body checks clean.
    let src = "module M\nimport Std.Control (Eq)\nexport function eqOn<A: Eq>(a: A, b: A) -> Bool = a == b\n";
    assert!(
        !has(&tc("GEq", src), "E-NO-INSTANCE"),
        "{:?}",
        tc("GEq", src)
    );
    assert!(tc("GEq", src).is_empty(), "{:?}", tc("GEq", src));
}

#[test]
fn generic_ord_bound_propagates_through_cmp_ops() {
    // A generic function bounded `A: Ord` may use `< <= > >=`.
    let src = "module M\nimport Std.Control (Ord)\nexport function between<A: Ord>(lo: A, x: A, hi: A) -> Bool = lo <= x and x < hi\n";
    assert!(tc("GOrd", src).is_empty(), "{:?}", tc("GOrd", src));
}

#[test]
fn generic_eq_op_requires_the_bound() {
    // WITHOUT the `Eq` bound the operand is a rigid generic with a KNOWN missing
    // instance only when concrete — here the control is a function-typed operand,
    // which genuinely has no `Eq` and must diagnose E-NO-INSTANCE. This proves
    // `==` still routes through the `Eq` obligation.
    let src = "module M\nexport function f(g: (Int) -> Int, h: (Int) -> Int) -> Bool = g == h\n";
    assert!(
        has(&tc("EqFn", src), "E-NO-INSTANCE"),
        "{:?}",
        tc("EqFn", src)
    );
}

#[test]
fn generic_eq_bound_satisfied_at_call_with_primitive() {
    // End-to-end propagation: a bounded-generic `==` helper instantiated at a
    // primitive (`Int : Eq`) checks clean at the call site.
    let src = "module M\nimport Std.Control (Eq)\nfunction eqOn<A: Eq>(a: A, b: A) -> Bool = a == b\nexport function useIt(x: Int, y: Int) -> Bool = eqOn(x, y)\n";
    assert!(tc("GEqCall", src).is_empty(), "{:?}", tc("GEqCall", src));
}

#[test]
fn neg_and_on_non_bool() {
    let src = "module M\nexport function f() -> Bool = 1 and 2\n";
    assert!(has(&tc("And", src), "E-TYPE-MISMATCH"));
}

#[test]
fn neg_not_on_non_bool() {
    let src = "module M\nexport function f() -> Bool = not 1\n";
    assert!(has(&tc("Not", src), "E-TYPE-MISMATCH"));
}

#[test]
fn neg_concat_on_int() {
    let src = "module M\nexport function f() -> Int = 1 ++ 2\n";
    assert!(has(&tc("Concat", src), "E-TYPE-MISMATCH"));
}

#[test]
fn neg_numeric_mixing() {
    let src = "module M\nexport function f(i: Int, n: Number) -> Int = i + n\n";
    assert!(has(&tc("Mix", src), "E-TYPE-MISMATCH"));
}

#[test]
fn neg_neg_on_string() {
    let src = "module M\nexport function f() -> String = -\"x\"\n";
    assert!(has(&tc("Neg", src), "E-TYPE-MISMATCH"));
}

#[test]
fn neg_comparison_type_mismatch() {
    let src = "module M\nexport function f(i: Int, s: String) -> Bool = i < s\n";
    assert!(has(&tc("Cmp", src), "E-TYPE-MISMATCH"));
}

#[test]
fn neg_bound_violation() {
    let src = "module M\nimport Std.Control (Show)\nenum E { X }\nfunction describe<T: Show>(x: T) -> Int = 0\nexport function f(e: E) -> Int = describe(e)\n";
    assert!(has(&tc("Bound", src), "E-NO-INSTANCE"));
}

// ---- generics / instantiation --------------------------------------------

#[test]
fn neg_generic_instantiation_mismatch() {
    let src = "module M\nimport Std.Array (first)\nexport function f(xs: Array<Int>) -> Option<String> = first(xs)\n";
    assert!(has(&tc("GInst", src), "E-TYPE-MISMATCH"));
}

// ---- interpolation --------------------------------------------------------

#[test]
fn neg_interpolation_non_string() {
    // Interpolation lives only in backtick templates now (revision 2026-07-08);
    // a non-`String` interpolation part is still a type error. (A plain `"…"`
    // string treats `${…}` as inert text, so it would NOT be checked.)
    let src = "module M\nexport function f() -> String = `x ${42}`\n";
    let ds = type_diags("Interp", src);
    assert!(has(&codes_of(&ds), "E-TYPE-MISMATCH"), "{ds:?}");
    assert_span(src, &ds, "E-TYPE-MISMATCH", "42");
}

// ---- index / for ----------------------------------------------------------

#[test]
fn neg_index_on_non_array() {
    let src = "module M\nexport function f(n: Int) -> Int = n[0]\n";
    let ds = type_diags("Index", src);
    assert!(has(&codes_of(&ds), "E-TYPE-MISMATCH"), "{ds:?}");
    assert_span(src, &ds, "E-TYPE-MISMATCH", "n[0]");
}

#[test]
fn neg_for_over_non_array() {
    let src = "module M\nexport function f(n: Int) -> Effect<Unit> {\n  for x in n {\n  }\n}\n";
    assert!(has(&tc("For", src), "E-TYPE-MISMATCH"));
}

// ---- lambdas --------------------------------------------------------------

#[test]
fn neg_lambda_no_expected_type() {
    let src = "module M\nexport function f() -> Int {\n  let g = (x) => x\n  1\n}\n";
    assert!(has(&tc("Lam", src), "E-LAMBDA-INFER"));
}

#[test]
fn neg_lambda_unannotated_param() {
    let src = "module M\nexport function f() -> Int = ((x) => x)(1)\n";
    assert!(has(&tc("Lam2", src), "E-LAMBDA-INFER"));
}

// ---- method-call (UFCS) removal (revision 2026-07-08) ---------------------

#[test]
fn neg_ufcs_no_candidate() {
    // `.m(args)` on a scalar receiver is an unknown-field error (UFCS removed).
    let src = "module M\nexport function f(n: Int) -> Int = n.bogus()\n";
    assert!(has(&tc("UfcsNone", src), "E-UNKNOWN-FIELD"));
}

#[test]
fn neg_ufcs_on_record_is_unknown_field() {
    // A `.method()` call on a record whose shape is known — where the name is a
    // free function, the old UFCS resolution — is now a plain unknown-field
    // error (there is no ambiguity to report; UFCS resolution was removed).
    let src = "module M\ntype R = { x: Int }\nexport function m(r: R) -> Int = r.x\nexport function f(r: R) -> Int = r.m()\n";
    assert!(has(&tc("UfcsRec", src), "E-UNKNOWN-FIELD"));
}

// ---- match ----------------------------------------------------------------

#[test]
fn neg_match_arm_divergence() {
    let src = "module M\nenum E { A, B }\nexport function f(e: E) -> Int = match e {\n  A => 1,\n  B => \"x\",\n}\n";
    assert!(has(&tc("MatchDiv", src), "E-TYPE-MISMATCH"));
}

#[test]
fn neg_match_pattern_type() {
    let src =
        "module M\nenum E { A }\nexport function f(n: Int) -> Int = match n {\n  A => 0,\n}\n";
    assert!(has(&tc("MatchPat", src), "E-TYPE-MISMATCH"));
}

// ---- pattern destructuring ------------------------------------------------

#[test]
fn neg_let_pattern_arity() {
    let src = "module M\nenum P { Pair(Int, Int) }\nexport function f(p: P) -> Int {\n  let Pair(a) = p\n  a\n}\n";
    assert!(has(&tc("PatArity", src), "E-ARITY"));
}

#[test]
fn neg_let_pattern_type() {
    let src = "module M\nexport function f(n: Int) -> Int {\n  let (a, b) = n\n  a\n}\n";
    assert!(has(&tc("PatType", src), "E-TYPE-MISMATCH"));
}

// ---- HKT impl conformance -------------------------------------------------

#[test]
fn neg_impl_item_hkt_mismatch() {
    let src = "module M\ntrait MyM<W<_>> {\n  function wrap<A>(x: A) -> W<A>\n}\nenum Box<T> { B(T) }\nimpl MyM<Box<_>> {\n  function wrap<A>(x: A) -> Int = 0\n}\n";
    assert!(has(&tc("Hkt", src), "E-COHERENCE-DUP"));
}

/// Run the pipeline over several named modules (plus std/). Returns the
/// type-checker diagnostic codes.
fn tc_multi(name: &str, files: &[(&str, &str)]) -> Vec<String> {
    let scratch = std::env::temp_dir().join(format!(
        "devtype-tcm-{}-{}-{}",
        name,
        std::process::id(),
        fastrand_like(files.iter().map(|f| f.1).collect::<String>().as_str())
    ));
    let _ = std::fs::create_dir_all(&scratch);
    for (fname, src) in files {
        std::fs::write(scratch.join(format!("{fname}.dt")), src).unwrap();
    }
    let interner = Interner::new();
    let roots = vec![scratch.clone(), std_root()];
    let a = analyze(&cfg(), &roots, &interner);
    let ti = check_types(&a, &interner);
    let out = ti
        .diags
        .iter()
        .map(|d| d.code.code_str().to_string())
        .collect();
    let _ = std::fs::remove_dir_all(&scratch);
    out
}

#[test]
fn neg_private_field_cross_module() {
    // `R` is exported but its field `x` is not — accessing it from another
    // module is E-PRIVATE-FIELD.
    let priv_mod = "module Priv\nexport type R = { x: Int }\n";
    let use_mod = "module Use\nimport Priv (R)\nexport function f(r: R) -> Int = r.x\n";
    let codes = tc_multi("Priv", &[("Priv", priv_mod), ("Use", use_mod)]);
    assert!(has(&codes, "E-PRIVATE-FIELD"), "{codes:?}");
}

#[test]
fn neg_span_ctor_arg() {
    let src = "module M\nenum E { C(Int) }\nexport function f() -> E = C(\"x\")\n";
    let ds = type_diags("SpanCtor", src);
    assert_span(src, &ds, "E-TYPE-MISMATCH", "\"x\"");
}

#[test]
fn neg_span_and_operand() {
    let src = "module M\nexport function f() -> Bool = 1 and 2\n";
    let ds = type_diags("SpanAnd", src);
    // The Bool constraint fires on the offending operand.
    assert_span(src, &ds, "E-TYPE-MISMATCH", "1");
}

// ===========================================================================
// M4 review-fix regression tests.
// ===========================================================================

/// The full type-checker diagnostic messages (for exact-wording assertions).
fn type_messages(name: &str, src: &str) -> Vec<(String, String)> {
    let scratch = std::env::temp_dir().join(format!(
        "devtype-tcmsg-{}-{}-{}",
        name,
        std::process::id(),
        fastrand_like(src)
    ));
    let _ = std::fs::create_dir_all(&scratch);
    std::fs::write(scratch.join(format!("{name}.dt")), src).unwrap();
    let interner = Interner::new();
    let roots = vec![scratch.clone(), std_root()];
    let a = analyze(&cfg(), &roots, &interner);
    let ti = check_types(&a, &interner);
    let mut out: Vec<(String, String)> = ti
        .diags
        .iter()
        .map(|d| (d.code.code_str().to_string(), d.message.clone()))
        .collect();
    for d in a.errors() {
        out.push((d.code.code_str().to_string(), d.message.clone()));
    }
    let _ = std::fs::remove_dir_all(&scratch);
    out
}

// ---- item 1: skolemized impl/trait conformance ----------------------------

#[test]
fn skolem_swapped_return_is_coherence_dup() {
    // Trait item returns `A`; impl returns `B` (swapped generics). With rigid
    // skolems the two no longer unify away.
    let src = "module M\ntrait T<X> {\n  function g<A, B>(self: X, a: A, b: B) -> A\n}\nenum E { C }\nimpl T<E> {\n  function g<A, B>(self: E, a: A, b: B) -> B = b\n}\n";
    assert!(has(&tc("SwapRet", src), "E-COHERENCE-DUP"));
}

#[test]
fn skolem_permuted_params_is_coherence_dup() {
    // Trait params `(A, B)`; impl params `(B, A)` (permuted).
    let src = "module M\ntrait T<X> {\n  function g<A, B>(self: X, a: A, b: B) -> Bool\n}\nenum E { C }\nimpl T<E> {\n  function g<A, B>(self: E, a: B, b: A) -> Bool = true\n}\n";
    assert!(has(&tc("Permute", src), "E-COHERENCE-DUP"));
}

#[test]
fn skolem_correct_generic_impl_passes() {
    let src = "module M\ntrait T<X> {\n  function g<A>(self: X, a: A) -> A\n}\nenum E { C }\nimpl T<E> {\n  function g<A>(self: E, a: A) -> A = a\n}\n";
    assert!(
        !has(&tc("GenOk", src), "E-COHERENCE-DUP"),
        "correct generic impl must not report a conformance error"
    );
}

#[test]
fn skolem_generic_count_mismatch_is_coherence_dup() {
    // Impl method declares fewer generic parameters than the trait item.
    let src = "module M\ntrait T<X> {\n  function g<A, B>(self: X, a: A, b: B) -> Bool\n}\nenum E { C }\nimpl T<E> {\n  function g<A>(self: E, a: A, b: A) -> Bool = true\n}\n";
    assert!(has(&tc("GenCount", src), "E-COHERENCE-DUP"));
}

#[test]
fn skolem_hkt_swapped_is_coherence_dup() {
    // HKT (Monad-style) path: trait item returns `W<A>`, impl returns `W<B>`.
    let src = "module M\ntrait MyM<W<_>> {\n  function combine<A, B>(self: W<A>, x: B) -> W<A>\n}\nenum Box<T> { B(T) }\nimpl MyM<Box<_>> {\n  function combine<A, B>(self: Box<A>, x: B) -> Box<B> = self\n}\n";
    assert!(has(&tc("HktSwap", src), "E-COHERENCE-DUP"));
}

#[test]
fn skolem_hkt_correct_passes() {
    let src = "module M\ntrait MyM2<W<_>> {\n  function wrap<A>(x: A) -> W<A>\n}\nenum Box2<T> { B2(T) }\nimpl MyM2<Box2<_>> {\n  function wrap<A>(x: A) -> Box2<A> = B2(x)\n}\n";
    assert!(
        !has(&tc("HktOk", src), "E-COHERENCE-DUP"),
        "correct HKT impl must not report a conformance error"
    );
}

// ---- item 2: Eq/Ord instances + recursive structural resolution -----------

#[test]
fn eq_on_option_int_is_clean() {
    let src = "module M\nexport function f(a: Option<Int>, b: Option<Int>) -> Bool = a == b\n";
    assert!(
        !has(&tc("EqOptInt", src), "E-NO-INSTANCE"),
        "`==` on Option<Int> must resolve the std Eq<Option<A>> instance"
    );
}

#[test]
fn eq_on_option_without_eq_element_is_no_instance() {
    // `Eq<Option<A>>` is conditional on `A: Eq`; `Missing` has no Eq.
    let src = "module M\nenum Missing { M }\nexport function f(a: Option<Missing>, b: Option<Missing>) -> Bool = a == b\n";
    assert!(has(&tc("EqOptNoEq", src), "E-NO-INSTANCE"));
}

#[test]
fn ord_on_option_int_is_clean() {
    let src = "module M\nexport function f(a: Option<Int>, b: Option<Int>) -> Bool = a < b\n";
    assert!(!has(&tc("OrdOptInt", src), "E-NO-INSTANCE"));
}

#[test]
fn eq_on_result_is_clean() {
    let src = "module M\nexport function f(a: Result<Int, String>, b: Result<Int, String>) -> Bool = a == b\n";
    assert!(!has(&tc("EqResult", src), "E-NO-INSTANCE"));
}

#[test]
fn eq_on_tuple_with_non_eq_field_is_no_instance() {
    // Composite structural eq is field-wise and requires each field Eq-eligible.
    let src = "module M\nenum Missing { M }\nexport function f(a: (Int, Missing), b: (Int, Missing)) -> Bool = a == b\n";
    assert!(has(&tc("EqTupNoEq", src), "E-NO-INSTANCE"));
}

// ---- item 3: expected/found wording ---------------------------------------

#[test]
fn mismatch_wording_expected_then_found() {
    // `length` takes a String; `length(3)` must read "expected String, found Int".
    let src = "module M\nimport Std.String (length)\nexport function f() -> Int = length(3)\n";
    let msgs = type_messages("Wording", src);
    assert!(
        msgs.iter()
            .any(|(c, m)| c == "E-TYPE-MISMATCH" && m.contains("expected `String`, found `Int`")),
        "got {msgs:?}"
    );
}

// ---- item 4: deep recursion never aborts (big-stack driver) ----------------

#[test]
fn deep_parens_through_analyze_is_clean_e_parse() {
    // ~5000 nested parens exceed MAX_PARSE_DEPTH (1000). Run from an ORDINARY
    // test thread: analyze() moves the deep work onto a 64 MiB-stack worker, so
    // the depth limit yields a clean E-PARSE instead of a stack-overflow abort.
    let depth = 5000;
    let src = format!(
        "module M\nexport function f() -> Int = {}1{}\n",
        "(".repeat(depth),
        ")".repeat(depth)
    );
    let (_t, r) = type_and_resolve_codes("DeepParens", &src);
    assert!(has(&r, "E-PARSE"), "expected a clean E-PARSE, got {r:?}");
}

// ---- item 5: local annotation naming a declaration generic -----------------

#[test]
fn local_annotation_generic_param_ok() {
    let src = "module M\nexport function f<T>(x: T) -> T {\n  let y: T = x\n  y\n}\n";
    let codes = tc("LocalGenOk", src);
    assert!(
        !has(&codes, "E-TYPE-MISMATCH"),
        "annotating a local with an in-scope generic must type-check: {codes:?}"
    );
}

#[test]
fn local_annotation_generic_param_mismatch() {
    // `T` is rigid in the body; assigning `3` (Int) to `y: T` is a mismatch.
    let src = "module M\nexport function f<T>(x: T) -> T {\n  let y: T = 3\n  x\n}\n";
    assert!(has(&tc("LocalGenBad", src), "E-TYPE-MISMATCH"));
}

// ---- item 6: real fixity wiring (E-OP-UNKNOWN / E-OP-ASSOC at body-check) ---

#[test]
fn showcase_pipe_checks_clean() {
    // The `|>` pipeline in examples/showcase flows through the real fixity path
    // (see `showcase_checks_clean`); this focused fixture confirms a pipe into a
    // multi-arg call is clean.
    let src = "module M\nimport Std.Array (fold)\nexport function f(xs: Array<Int>) -> Int = xs |> fold(0, (acc, x) => acc + x)\n";
    let codes = tc("Pipe", src);
    assert!(
        !has(&codes, "E-OP-UNKNOWN") && !has(&codes, "E-ARITY") && !has(&codes, "E-TYPE-MISMATCH"),
        "pipe should check clean via applyTo: {codes:?}"
    );
}

#[test]
fn undeclared_operator_is_e_op_unknown() {
    let src = "module M\nexport function f(a: Int, b: Int) -> Int = a ?? b\n";
    assert!(has(&tc("OpUnknown", src), "E-OP-UNKNOWN"));
}

#[test]
fn same_prec_assoc_conflict_is_e_op_assoc() {
    let src = "module M\nfunction lft(a: Int, b: Int) -> Int = a\nfunction rgt(a: Int, b: Int) -> Int = a\ninfixl 5 lft as <+\ninfixr 5 rgt as +>\nexport function f(a: Int, b: Int, c: Int) -> Int = a <+ b +> c\n";
    assert!(has(&tc("OpAssoc", src), "E-OP-ASSOC"));
}

// ---- item 9: unresolved value names are errors ----------------------------

#[test]
fn unresolved_value_name_is_error() {
    let src = "module M\nexport function f() -> Int = totallyBogusUndeclaredName\n";
    assert!(has(&tc("UnresolvedVal", src), "E-PARSE"));
}

// ===========================================================================
// M6: derive — field obligations, auto-bounds, six generators, negatives
// ===========================================================================

/// A single user module checked alongside std, with the analysis + typed
/// output retained for structural assertions.
struct Checked {
    interner: Interner,
    a: devtype_check::Analysis,
    ti: TypeInfo,
    scratch: PathBuf,
}

impl Drop for Checked {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.scratch);
    }
}

impl Checked {
    fn new(name: &str, src: &str) -> Checked {
        let scratch = std::env::temp_dir().join(format!(
            "devtype-m6-{}-{}-{}",
            name,
            std::process::id(),
            fastrand_like(src)
        ));
        let _ = std::fs::create_dir_all(&scratch);
        std::fs::write(scratch.join(format!("{name}.dt")), src).unwrap();
        let interner = Interner::new();
        let roots = vec![scratch.clone(), std_root()];
        let a = analyze(&cfg(), &roots, &interner);
        let ti = check_types(&a, &interner);
        Checked {
            interner,
            a,
            ti,
            scratch,
        }
    }
    fn codes(&self) -> Vec<String> {
        self.ti
            .diags
            .iter()
            .map(|d| d.code.code_str().to_string())
            .collect()
    }
    fn errors(&self) -> Vec<&devtype_base::Diagnostic> {
        self.ti.errors().collect()
    }
    /// Message text of every diagnostic (for message-quality assertions).
    fn messages(&self) -> Vec<String> {
        self.ti.diags.iter().map(|d| d.message.clone()).collect()
    }
    fn type_def(&self, module_path: &str, name: &str) -> DefId {
        let mid = self.a.graph.by_path[module_path];
        self.a
            .resolved
            .defs
            .iter()
            .enumerate()
            .find(|(_, d)| {
                d.module == mid
                    && self.interner.resolve(d.name).as_ref() == name
                    && matches!(d.kind, DefKind::Type | DefKind::Trait)
            })
            .map(|(i, _)| DefId(i as u32))
            .unwrap_or_else(|| panic!("no type `{name}` in `{module_path}`"))
    }
    fn curated_trait(&self, name: &str) -> DefId {
        let path = match name {
            "Encode" | "Decode" => "Std.Json",
            _ => "Std.Control",
        };
        self.type_def(path, name)
    }
    fn instance(&self, trait_name: &str, module: &str, ty: &str) -> &devtype_check::InstanceRow {
        let t = self.curated_trait(trait_name);
        let h = self.type_def(module, ty);
        self.ti
            .instances
            .get(&(t, h))
            .unwrap_or_else(|| panic!("no instance {trait_name}<{ty}>"))
    }
    /// Whether a `(trait, head)` instance row exists (for asserting a failed
    /// derive left NO dangling row).
    fn has_instance_row(&self, trait_name: &str, module: &str, ty: &str) -> bool {
        let t = self.curated_trait(trait_name);
        let h = self.type_def(module, ty);
        self.ti.instances.contains_key(&(t, h))
    }
    /// The typed-HIR method generated for a derived instance (asserts it exists
    /// and produced no body diagnostics).
    fn derived_method_ok(&self, trait_name: &str, module: &str, ty: &str, method: &str) {
        let t = self.curated_trait(trait_name);
        let h = self.type_def(module, ty);
        let m = self.interner.intern(method);
        let found = self
            .ti
            .typed
            .methods
            .iter()
            .find(|tm| tm.trait_def == t && tm.head == h && tm.method == m)
            .unwrap_or_else(|| panic!("no generated HIR method {trait_name}::{method} for {ty}"));
        assert_eq!(
            found.body_diags, 0,
            "generated {trait_name}::{method} for {ty} produced body diags"
        );
        assert!(
            !found.tables.expr_ty.is_empty(),
            "generated {trait_name}::{method} for {ty} produced no typed HIR"
        );
    }
}

const SIX: [(&str, &str); 6] = [
    ("Eq", "eq"),
    ("Ord", "cmp"),
    ("Show", "show"),
    ("Hash", "hash"),
    ("Encode", "encode"),
    ("Decode", "decode"),
];

#[test]
fn derive_all_six_on_flat_record() {
    let src = "module FlatRec\n\nexport type Point = { export x: Int, export y: String }\n\nderive impl Eq<Point>\nderive impl Ord<Point>\nderive impl Show<Point>\nderive impl Hash<Point>\nderive impl Encode<Point>\nderive impl Decode<Point>\n";
    let c = Checked::new("FlatRec", src);
    assert!(c.errors().is_empty(), "unexpected: {:?}", c.errors());
    for (tr, m) in SIX {
        let row = c.instance(tr, "FlatRec", "Point");
        assert!(row.is_derive, "{tr}<Point> should be a derive");
        c.derived_method_ok(tr, "FlatRec", "Point", m);
    }
}

#[test]
fn derive_generic_record_auto_bounds() {
    // `derive impl Encode<Pair>` over `Pair<A, B>` records a per-parameter bound.
    let src = "module GenRec\n\nexport type Pair<A, B> = { export first: A, export second: B }\n\nderive impl Eq<Pair>\nderive impl Encode<Pair>\n";
    let c = Checked::new("GenRec", src);
    assert!(c.errors().is_empty(), "unexpected: {:?}", c.errors());
    let encode = c.curated_trait("Encode");
    let row = c.instance("Encode", "GenRec", "Pair");
    assert_eq!(row.auto_bounds.len(), 2, "Pair has two type params");
    for b in &row.auto_bounds {
        assert_eq!(b, &vec![encode], "each param bounded by Encode");
    }
    // Eq row likewise carries per-parameter Eq bounds.
    let eq = c.curated_trait("Eq");
    let eqrow = c.instance("Eq", "GenRec", "Pair");
    assert_eq!(eqrow.auto_bounds, vec![vec![eq], vec![eq]]);
    c.derived_method_ok("Encode", "GenRec", "Pair", "encode");
    c.derived_method_ok("Eq", "GenRec", "Pair", "eq");
}

#[test]
fn derive_all_six_on_enum_tuple_and_record_payloads() {
    let src = "module Shapes\n\nexport enum Shape {\n  Dot,\n  Circle(Number),\n  Rect({ w: Int, h: Int }),\n}\n\nderive impl Eq<Shape>\nderive impl Ord<Shape>\nderive impl Show<Shape>\nderive impl Hash<Shape>\nderive impl Encode<Shape>\nderive impl Decode<Shape>\n";
    let c = Checked::new("Shapes", src);
    assert!(c.errors().is_empty(), "unexpected: {:?}", c.errors());
    for (tr, m) in SIX {
        c.derived_method_ok(tr, "Shapes", "Shape", m);
    }
}

#[test]
fn derive_recursive_type_through_array() {
    // `derive impl Eq<Tree>` where a variant payload is `Array<Tree>`: the
    // fixpoint sees Tree's own (in-progress) row, so Array<Tree> resolves.
    let src = "module Rec\n\nimport Std.Array (Array)\n\nexport enum Tree {\n  Leaf(Int),\n  Node(Array<Tree>),\n}\n\nderive impl Eq<Tree>\n";
    let c = Checked::new("Rec", src);
    assert!(c.errors().is_empty(), "unexpected: {:?}", c.errors());
    assert!(c.instance("Eq", "Rec", "Tree").is_derive);
    c.derived_method_ok("Eq", "Rec", "Tree", "eq");
}

#[test]
fn derive_mutually_dependent_types() {
    // Two records referencing each other; each derive sees the other's row.
    let src = "module Mutual\n\nexport type A = { export b: B, export n: Int }\nexport type B = { export tag: String }\n\nderive impl Eq<B>\nderive impl Eq<A>\nderive impl Show<B>\nderive impl Show<A>\n";
    let c = Checked::new("Mutual", src);
    assert!(c.errors().is_empty(), "unexpected: {:?}", c.errors());
    c.derived_method_ok("Eq", "Mutual", "A", "eq");
    c.derived_method_ok("Show", "Mutual", "A", "show");
}

#[test]
fn derive_field_missing_instance_names_field_and_instance() {
    // A field of function type has no Eq instance.
    let src = "module BadField\n\nexport type Handler = { export run: (Int) -> Int, export id: Int }\n\nderive impl Eq<Handler>\n";
    let c = Checked::new("BadField", src);
    assert!(has(&c.codes(), "E-DERIVE-FIELD"), "got {:?}", c.codes());
    let msg = c.messages().join("\n");
    assert!(msg.contains("field `run`"), "should name the field: {msg}");
    assert!(
        msg.contains("Eq<"),
        "should name the missing instance: {msg}"
    );
}

#[test]
fn derive_field_missing_on_nested_payload() {
    // A nested enum payload type lacks the instance.
    let src = "module BadPayload\n\nexport type NoEq = { export f: (Int) -> Int }\n\nexport enum Wrap {\n  W(NoEq),\n}\n\nderive impl Eq<Wrap>\n";
    let c = Checked::new("BadPayload", src);
    assert!(has(&c.codes(), "E-DERIVE-FIELD"), "got {:?}", c.codes());
    let msg = c.messages().join("\n");
    assert!(
        msg.contains("variant `W`"),
        "should name the variant: {msg}"
    );
}

#[test]
fn derive_orphan_wrong_module() {
    // Deriving for a std type from a user module is E-DERIVE-ORPHAN.
    let src = "module DOrphan\n\nderive impl Eq<Option>\n";
    let c = Checked::new("DOrphan", src);
    assert!(has(&c.codes(), "E-DERIVE-ORPHAN"), "got {:?}", c.codes());
}

#[test]
fn derive_on_type_alias_is_diagnosed() {
    // A plain alias has no derivable structure of its own.
    let src = "module DAlias\n\nexport type Id = Int\n\nderive impl Eq<Id>\n";
    let c = Checked::new("DAlias", src);
    assert!(
        has(&c.codes(), "E-DERIVE-UNSUPPORTED"),
        "got {:?}",
        c.codes()
    );
}

#[test]
fn derive_on_trait_is_diagnosed() {
    // Deriving over a trait name (not a data type) is diagnosed, not a panic.
    let src = "module DTrait\n\ntrait Local<T> {\n  function l(self: T) -> Int\n}\n\nderive impl Eq<Local>\n";
    let c = Checked::new("DTrait", src);
    assert!(
        c.codes().iter().any(|x| x.starts_with("E-DERIVE")),
        "got {:?}",
        c.codes()
    );
}

#[test]
fn derived_eq_resolves_derived_instance_behaviorally() {
    // Using `==` on the derived type checks clean and is satisfied by the
    // derived Eq instance (an equivalent undecorated type would be E-NO-INSTANCE
    // via require_class, so a clean check proves the derive is what resolves).
    let src = "module Behave\n\nexport type Point = { export x: Int, export y: Int }\n\nderive impl Eq<Point>\n\nexport function same(a: Point, b: Point) -> Bool = a == b\n\nexport function lit() -> Bool =\n  (Point { x: 1, y: 2 }) == (Point { x: 1, y: 2 })\n";
    let c = Checked::new("Behave", src);
    assert!(c.errors().is_empty(), "unexpected: {:?}", c.errors());
    assert!(c.instance("Eq", "Behave", "Point").is_derive);
}

#[test]
fn derive_without_eq_element_is_field_error() {
    // Control: the SAME shape but the element genuinely lacks Eq must fail — so
    // the clean cases above are meaningful.
    let src =
        "module NoElem\n\nexport type Bad = { export f: (Bool) -> Bool }\nderive impl Ord<Bad>\n";
    let c = Checked::new("NoElem", src);
    assert!(has(&c.codes(), "E-DERIVE-FIELD"), "got {:?}", c.codes());
}

// ---------------------------------------------------------------------------
// M6 adversarial-review fixes: conditional instance resolution (auto_bounds
// read back), alias-derive rejection, failed-derive row removal, Ord
// declaration order, scalar-codec reconciliation, empty-enum lock.
// ---------------------------------------------------------------------------

// NOTE (revision 2026-07-08): UFCS method-call syntax was removed, so the
// conditional-instance check is no longer triggered by `x.encode()`. These
// tests now drive the SAME `has_instance` / `auto_bounds` read-back through a
// generic `T: Encode` bound discharged at a call site (`needsEncode(p)`) — the
// other surface that resolves an instance for a concrete type.

#[test]
fn derived_encode_over_generic_is_conditional_on_args() {
    // `derive impl Encode<Pair>` provides an `Encode` instance for every
    // `Pair<_, _>`, but the instance is CONDITIONAL: a function-typed argument is
    // not `Encode`, so discharging `T: Encode` for `Pair<(Int) -> Int, Int>` must
    // diagnose E-NO-INSTANCE (the row path — `auto_bounds` — is read back).
    let src = "module EncGap\n\nimport Std.Json (Json, Encode)\n\nexport type Pair<A, B> = { export first: A, export second: B }\n\nderive impl Encode<Pair>\n\nfunction needsEncode<T: Encode>(x: T) -> Int = 0\n\nexport function encPair(p: Pair<(Int) -> Int, Int>) -> Int = needsEncode(p)\n";
    let c = Checked::new("EncGap", src);
    assert!(has(&c.codes(), "E-NO-INSTANCE"), "got {:?}", c.codes());
    let msg = c.messages().join("\n");
    assert!(msg.contains("Encode"), "should name Encode: {msg}");
}

#[test]
fn derived_encode_over_concrete_bad_arg_is_conditional() {
    // Second reproduction: `Wrap<Bad>` where `Bad` has a function field — the
    // argument `Bad` has no `Encode`, so discharging `T: Encode` is E-NO-INSTANCE.
    let src = "module EncConc\n\nimport Std.Json (Json, Encode)\n\nexport type Bad = { export f: (Int) -> Int }\n\nexport type Wrap<A> = { export inner: A }\n\nderive impl Encode<Wrap>\n\nfunction needsEncode<T: Encode>(x: T) -> Int = 0\n\nexport function encBad(w: Wrap<Bad>) -> Int = needsEncode(w)\n";
    let c = Checked::new("EncConc", src);
    assert!(has(&c.codes(), "E-NO-INSTANCE"), "got {:?}", c.codes());
}

#[test]
fn derived_encode_over_good_args_stays_clean() {
    // Control: `Pair<Int, String>` — both arguments are `Encode` — discharges
    // `T: Encode` cleanly, so the conditional check is not over-eager.
    let src = "module EncOk\n\nimport Std.Json (Json, Encode)\n\nexport type Pair<A, B> = { export first: A, export second: B }\n\nderive impl Encode<Pair>\n\nfunction needsEncode<T: Encode>(x: T) -> Int = 0\n\nexport function encPair(p: Pair<Int, String>) -> Int = needsEncode(p)\n";
    let c = Checked::new("EncOk", src);
    assert!(c.errors().is_empty(), "unexpected: {:?}", c.errors());
}

#[test]
fn handwritten_generic_impl_rejects_bad_arg_through_row_path() {
    // The std `impl<A: Eq> Eq<Option<A>>` records `[[Eq]]` on its row, so
    // `Option<NoEq>` (a function-typed argument) is rejected through the ROW
    // path — a `==` on it is E-NO-INSTANCE.
    let src = "module OptEq\n\nimport Std.Option (Option)\n\nexport type Bad = { export f: (Int) -> Int }\n\nexport function e(a: Option<Bad>, b: Option<Bad>) -> Bool = a == b\n";
    let c = Checked::new("OptEq", src);
    assert!(has(&c.codes(), "E-NO-INSTANCE"), "got {:?}", c.codes());
}

#[test]
fn handwritten_generic_impl_records_arg_bounds() {
    // `impl<A: Eq> Eq<Option<A>>` (std) records a per-argument `Eq` bound on the
    // row, so instance resolution stays conditional even for hand impls.
    let src = "module ProbeOpt\n\nexport type P = { export x: Int }\n";
    let c = Checked::new("ProbeOpt", src);
    let eq = c.curated_trait("Eq");
    let opt = c.type_def("Std.Option", "Option");
    let row =
        c.ti.instances
            .get(&(eq, opt))
            .expect("std Eq<Option> instance");
    assert_eq!(row.auto_bounds, vec![vec![eq]], "arg 0 must be Eq");
}

#[test]
fn derive_over_alias_to_record_cross_module_is_rejected_and_no_row() {
    // Orphan bypass via alias: `type Alias = Base` (Base imported from Other) then
    // `derive impl Eq<Alias>` must NOT mint an `Eq<Base>` row owned by the
    // aliasing module. RULING: alias targets are E-DERIVE-UNSUPPORTED.
    let other = "module Other\n\nexport type Base = { export x: Int }\n";
    let a =
        "module A\n\nimport Other (Base)\n\nexport type Alias = Base\n\nderive impl Eq<Alias>\n";
    let codes = tc_multi("AliasOrphan", &[("Other", other), ("A", a)]);
    assert!(has(&codes, "E-DERIVE-UNSUPPORTED"), "got {codes:?}");
}

#[test]
fn derive_over_same_module_alias_to_record_is_rejected_with_guidance() {
    // Same-module alias-to-record: previously silently derivable (inconsistent
    // with alias-to-scalar which errored). Now uniformly E-DERIVE-UNSUPPORTED
    // with a message pointing at the underlying record.
    let src = "module AliasRec\n\nexport type Base = { export x: Int }\n\nexport type Alias = Base\n\nderive impl Eq<Alias>\n";
    let c = Checked::new("AliasRec", src);
    assert!(
        has(&c.codes(), "E-DERIVE-UNSUPPORTED"),
        "got {:?}",
        c.codes()
    );
    let msg = c.messages().join("\n");
    assert!(
        msg.contains("alias") && msg.contains("underlying record"),
        "message should direct to the underlying record: {msg}"
    );
    // The alias-expanded `Eq<Base>` row must NOT exist.
    assert!(
        !c.has_instance_row("Eq", "AliasRec", "Base"),
        "no Eq<Base> row should be minted from the alias derive"
    );
}

#[test]
fn direct_record_derive_still_works_alongside_alias_rejection() {
    // Control: deriving directly on the record is unchanged.
    let src = "module DirectRec\n\nexport type Base = { export x: Int }\n\nderive impl Eq<Base>\n";
    let c = Checked::new("DirectRec", src);
    assert!(c.errors().is_empty(), "unexpected: {:?}", c.errors());
    assert!(c.instance("Eq", "DirectRec", "Base").is_derive);
}

#[test]
fn failed_derive_leaves_no_dangling_row_and_cascades() {
    // Show<Node> fails (un-Showable function field) AND leaves no Show<Node> row;
    // Show<Wrapper>, which depends on Show<Node>, also fails (the fixpoint drops
    // the removed dependency, so the dependent no longer silently passes).
    let src = "module Cascade\n\nexport type Node = { export cb: (Int) -> Int, export n: Int }\nexport type Wrapper = { export node: Node, export tag: String }\n\nderive impl Show<Node>\nderive impl Show<Wrapper>\n";
    let c = Checked::new("Cascade", src);
    let codes = c.codes();
    let field_errs = codes.iter().filter(|x| *x == "E-DERIVE-FIELD").count();
    assert!(field_errs >= 2, "both derives should fail: {codes:?}");
    // Neither failed derive left a coherence row behind.
    assert!(
        !c.has_instance_row("Show", "Cascade", "Node"),
        "failed Show<Node> derive must leave no row"
    );
    assert!(
        !c.has_instance_row("Show", "Cascade", "Wrapper"),
        "failed Show<Wrapper> derive must leave no row"
    );
    // The dependent's error names the un-Showable dependency.
    let msg = c.messages().join("\n");
    assert!(
        msg.contains("Show<Node>"),
        "cascade error should name Show<Node>: {msg}"
    );
}

#[test]
fn derived_ord_on_three_variant_enum_uses_declaration_order() {
    // Ord's cross-variant fallback is generated as declaration-order index
    // comparison (a `match` yielding each variant's 0-based position), replacing
    // the tag-string `defaultCmp` stub. Behavioral proxy: the generated `cmp`
    // method type-checks CLEAN — which requires the new codepath, since
    // `defaultCmp` no longer exists in the prelude (a stale generator emitting it
    // would produce an unresolved-name body diagnostic).
    let src = "module Ord3\n\nexport enum Dir {\n  North,\n  East,\n  South,\n}\n\nderive impl Ord<Dir>\n";
    let c = Checked::new("Ord3", src);
    assert!(c.errors().is_empty(), "unexpected: {:?}", c.errors());
    c.derived_method_ok("Ord", "Ord3", "Dir", "cmp");
    // `defaultCmp` is gone from the language entirely.
    assert!(
        !c.messages().join("\n").contains("defaultCmp"),
        "defaultCmp should no longer be referenced"
    );
}

#[test]
fn scalar_encode_is_reconciled_between_has_instance_and_derive() {
    // Scalars are encodable primitives: discharging `T: Encode` for `Int`
    // resolves cleanly (the std scalar codec instances), matching the
    // derive-time field check which already accepts scalar fields for
    // Encode/Decode. (UFCS `.encode()` was removed 2026-07-08.)
    let src = "module ScalarEnc\n\nimport Std.Json (Json, Encode)\n\nfunction needsEncode<T: Encode>(x: T) -> Int = 0\n\nexport function e() -> Int = needsEncode(3)\n";
    let c = Checked::new("ScalarEnc", src);
    assert!(c.errors().is_empty(), "unexpected: {:?}", c.errors());
}

#[test]
fn empty_enum_derive_is_vacuously_clean() {
    // Locked behavior: an enum with no variants has no field obligations, so
    // deriving over it is vacuously clean and produces the instance rows. (No
    // variant arms are generated; the generators handle the empty shape.)
    let src =
        "module EmptyEnum\n\nexport enum Void {}\n\nderive impl Eq<Void>\nderive impl Show<Void>\n";
    let c = Checked::new("EmptyEnum", src);
    assert!(c.errors().is_empty(), "unexpected: {:?}", c.errors());
    assert!(c.instance("Eq", "EmptyEnum", "Void").is_derive);
    assert!(c.instance("Show", "EmptyEnum", "Void").is_derive);
}

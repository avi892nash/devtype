//! Type-level foreign-signature lints (`docs/guide/16-ffi.md`, foreign signatures):
//! E-FFI-BOUND / E-FFI-ROW / E-FFI-EXCEPT-SHAPE / W-FFI-GENERIC-RETURN /
//! W-FFI-PHANTOM, driven through the M8 verification pass.

use std::path::PathBuf;

use devtype_base::Interner;
use devtype_check::{analyze, verify_foreign, Config};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap()
}

fn hash(s: &str) -> u64 {
    let mut h = 1469598103934665603u64;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(1099511628211);
    }
    h
}

fn codes(name: &str, src: &str) -> Vec<String> {
    let scratch =
        std::env::temp_dir().join(format!("devtype-sig-{}-{}", std::process::id(), hash(src)));
    let _ = std::fs::create_dir_all(&scratch);
    std::fs::write(scratch.join(format!("{name}.dt")), src).unwrap();
    let cfg = Config::load(&repo_root().join("devtype.json")).unwrap().0;
    let interner = Interner::new();
    let roots = vec![scratch.clone(), repo_root().join("compiler/std")];
    let a = analyze(&cfg, &roots, &interner);
    let out = verify_foreign(&a.graph, &cfg, &interner)
        .iter()
        .map(|d| d.code.code_str().to_string())
        .collect();
    let _ = std::fs::remove_dir_all(&scratch);
    out
}

fn has(cs: &[String], c: &str) -> bool {
    cs.iter().any(|x| x == c)
}

#[test]
fn trait_bound_on_foreign_generic() {
    let src = "module SigA\n\
        export foreign function f<T: Eq>(a: T, b: T) -> Bool\n";
    assert!(has(&codes("SigA", src), "E-FFI-BOUND"));
}

#[test]
fn row_tail_record_in_signature() {
    let src = "module SigB\n\
        export foreign function g(r: { x: Int | rest }) -> Int\n";
    assert!(has(&codes("SigB", src), "E-FFI-ROW"));
}

#[test]
fn custom_error_in_throws() {
    let src = "module SigC\n\
        export enum MyErr { Bad }\n\
        export foreign function parse(s: String) -> Int throws MyErr\n";
    assert!(has(&codes("SigC", src), "E-FFI-EXCEPT-SHAPE"));
}

#[test]
fn foreign_member_in_nested_module_block_is_e_ffi_nested() {
    // A `foreign` value member declared inside a nested `module` block: the
    // companion pairs 1:1 with a FILE module, so nested blocks have no companion
    // file and `foreign` there is `E-FFI-NESTED` (M11 coverage: real end-to-end
    // trigger through `analyze` + `verify_foreign`, not a hand-built diagnostic).
    let src = "module SigNested\n\
        export module Inner {\n\
        \x20 export foreign function f() -> Int\n\
        }\n";
    assert!(has(&codes("SigNested", src), "E-FFI-NESTED"));
}

#[test]
fn jserror_throws_is_ok() {
    let src = "module SigCok\n\
        export foreign function parse(s: String) -> Int throws JsError\n";
    assert!(!has(&codes("SigCok", src), "E-FFI-EXCEPT-SHAPE"));
}

#[test]
fn bare_generic_return_and_phantom() {
    let src = "module SigD\n\
        export foreign function get<T>(k: String) -> T\n";
    let cs = codes("SigD", src);
    assert!(has(&cs, "W-FFI-GENERIC-RETURN"), "codes: {cs:?}");
    assert!(has(&cs, "W-FFI-PHANTOM"), "codes: {cs:?}");
}

// ---- M1: the std exemption is keyed on FILE PROVENANCE, not the declared
// module path — `module Std.Evil` in a user directory gets ALL lints.

fn codes_with_companion(name: &str, src: &str, companion: &str) -> Vec<String> {
    let scratch = std::env::temp_dir().join(format!(
        "devtype-sig-c-{}-{}",
        std::process::id(),
        hash(src)
    ));
    let _ = std::fs::create_dir_all(&scratch);
    std::fs::write(scratch.join(format!("{name}.dt")), src).unwrap();
    std::fs::write(scratch.join(format!("{name}.ffi.js")), companion).unwrap();
    let cfg = Config::load(&repo_root().join("devtype.json")).unwrap().0;
    let interner = Interner::new();
    let roots = vec![scratch.clone(), repo_root().join("compiler/std")];
    let a = analyze(&cfg, &roots, &interner);
    let out = verify_foreign(&a.graph, &cfg, &interner)
        .iter()
        .map(|d| d.code.code_str().to_string())
        .collect();
    let _ = std::fs::remove_dir_all(&scratch);
    out
}

#[test]
fn std_named_user_module_gets_all_signature_lints() {
    // A user file self-declaring `module Std.Evil` must NOT inherit the std
    // exemption: the phantom generic AND the bare generic return both fire,
    // and error-severity rules apply.
    let src = "module Std.Evil\n\
        export foreign function spoof<T>(raw: String) -> T\n\
        export foreign function bound<U: Eq>(a: U, b: U) -> Bool\n";
    let cs = codes_with_companion(
        "Evil",
        src,
        "export const spoof = (raw) => raw;\nexport const bound = (a, b) => a === b;\n",
    );
    assert!(cs.iter().any(|c| c == "W-FFI-PHANTOM"), "codes: {cs:?}");
    assert!(
        cs.iter().any(|c| c == "W-FFI-GENERIC-RETURN"),
        "codes: {cs:?}"
    );
    assert!(cs.iter().any(|c| c == "E-FFI-BOUND"), "codes: {cs:?}");
}

#[test]
fn std_prim_named_user_module_gets_no_infra_allowlist() {
    // A user module declaring `module Std.Prim` must not inherit the kernel
    // allowlist: exporting $ffi / safeShow draws W-FFI-EXTRA. (Alongside the
    // REAL std tree the collision is already a hard `E-MOD-DUP` and the clone
    // never enters the graph — so the probe runs without the std root, where
    // the user clone IS the only `Std.Prim` and provenance alone must deny the
    // allowlist.)
    let src = "module Std.Prim\n\
        export foreign function normalizeRaise(e: Int) -> Int\n";
    let companion = "export const normalizeRaise = (e) => e;\nexport const $ffi = 1;\nexport const safeShow = (x) => \"\";\n";
    let scratch = std::env::temp_dir().join(format!("devtype-sig-p-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&scratch);
    std::fs::write(scratch.join("Prim.dt"), src).unwrap();
    std::fs::write(scratch.join("Prim.ffi.js"), companion).unwrap();
    let cfg = Config::load(&repo_root().join("devtype.json")).unwrap().0;
    let interner = Interner::new();
    let roots = vec![scratch.clone()]; // NO std root: the clone is unopposed
    let a = analyze(&cfg, &roots, &interner);
    let cs: Vec<String> = verify_foreign(&a.graph, &cfg, &interner)
        .iter()
        .map(|d| d.code.code_str().to_string())
        .collect();
    let _ = std::fs::remove_dir_all(&scratch);
    assert!(cs.iter().any(|c| c == "W-FFI-EXTRA"), "codes: {cs:?}");
}

#[test]
fn std_prim_spoof_next_to_real_std_is_mod_dup() {
    // Here the clone COEXISTS with the real std tree — the path collision is a
    // hard E-MOD-DUP from discovery, so the spoof never even reaches FFI
    // verification.
    let src = "module Std.Prim\n\
        export foreign function normalizeRaise(e: Int) -> Int\n";
    let scratch = std::env::temp_dir().join(format!("devtype-sig-d-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&scratch);
    std::fs::write(scratch.join("Prim.dt"), src).unwrap();
    let cfg = Config::load(&repo_root().join("devtype.json")).unwrap().0;
    let interner = Interner::new();
    let roots = vec![scratch.clone(), repo_root().join("compiler/std")];
    let a = analyze(&cfg, &roots, &interner);
    let has_dup = a
        .graph
        .diags
        .iter()
        .any(|d| d.code.code_str() == "E-MOD-DUP");
    let _ = std::fs::remove_dir_all(&scratch);
    assert!(has_dup, "expected E-MOD-DUP for the Std.Prim clone");
}

#[test]
fn real_std_modules_still_exempt_and_clean() {
    // The genuine std tree (discovered under the Std alias root) still scans
    // with no signature lints and no extra-export warnings.
    let cfg = Config::load(&repo_root().join("devtype.json")).unwrap().0;
    let interner = Interner::new();
    let roots = vec![repo_root().join("compiler/std")];
    let a = analyze(&cfg, &roots, &interner);
    let diags: Vec<String> = verify_foreign(&a.graph, &cfg, &interner)
        .iter()
        .map(|d| format!("{}: {}", d.code.code_str(), d.message))
        .collect();
    assert!(
        diags.is_empty(),
        "std should verify clean:\n{}",
        diags.join("\n")
    );
}

//! M8 exit gate: the example + std companions verify CLEAN through the full
//! pipeline (analyze → check_types → verify_foreign).

use std::path::PathBuf;

use devtype_base::Interner;
use devtype_check::{analyze, check_types, verify_foreign, Config};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap()
}

fn run() -> Vec<String> {
    let root = repo_root();
    let cfg = Config::load(&root.join("devtype.json")).unwrap().0;
    let interner = Interner::new();
    let roots = vec![root.join("examples"), root.join("compiler/std")];
    let a = analyze(&cfg, &roots, &interner);
    let _ti = check_types(&a, &interner);
    verify_foreign(&a.graph, &cfg, &interner)
        .iter()
        .map(|d| format!("{}: {}", d.code.code_str(), d.message))
        .collect()
}

#[test]
fn examples_and_std_verify_clean() {
    let diags = run();
    // No FFI errors or warnings anywhere: the Geo/Config/showcase companions
    // match their foreign declarations 1:1, scan clean, and Std.Prim's kernel
    // infrastructure exports are on the allowlist.
    assert!(
        diags.is_empty(),
        "expected clean FFI verification, got:\n{}",
        diags.join("\n")
    );
}

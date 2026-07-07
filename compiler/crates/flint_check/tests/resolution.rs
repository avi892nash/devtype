//! Resolution tests (M3): the example packages resolve, plus graph-level
//! determinism under shuffled discovery order.

use std::path::PathBuf;

use flint_base::Interner;
use flint_check::{analyze, Config};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap()
}

fn cfg() -> Config {
    Config::load(&repo_root().join("flint.json")).unwrap().0
}

/// examples/app resolves with ZERO diagnostics. The former App.Editor
/// sealed-import tension is gone: App.Main now imports the sealed subtree only
/// through its facade `App.Editor` (a re-export module whose path equals the
/// sealed prefix, so it is importable), both statically (`import App.Editor
/// (Doc)`) and dynamically (`import(App.Editor)`). The Api/Mount leaves stay
/// importable only from within the subtree.
#[test]
fn app_resolves_clean() {
    let root = repo_root();
    let interner = Interner::new();
    let roots = vec![root.join("examples/app"), root.join("compiler/std-stub")];
    let a = analyze(&cfg(), &roots, &interner);
    assert!(a.errors().is_empty(), "unexpected errors: {:?}", a.errors());
}

#[test]
fn ffi_resolves_clean() {
    let root = repo_root();
    let interner = Interner::new();
    let roots = vec![root.join("examples/ffi"), root.join("compiler/std-stub")];
    let a = analyze(&cfg(), &roots, &interner);
    assert!(a.errors().is_empty(), "ffi errors: {:?}", a.errors());
}

#[test]
fn showcase_resolves_clean() {
    let root = repo_root();
    let interner = Interner::new();
    // Put showcase.flint alone in a scratch dir so it doesn't collide with the
    // app/ffi packages that also live under examples/.
    let scratch = std::env::temp_dir().join(format!("flint-showcase-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&scratch);
    std::fs::copy(
        root.join("examples/showcase.flint"),
        scratch.join("showcase.flint"),
    )
    .unwrap();
    let roots = vec![scratch.clone(), root.join("compiler/std-stub")];
    let a = analyze(&cfg(), &roots, &interner);
    let _ = std::fs::remove_dir_all(&scratch);
    assert!(a.errors().is_empty(), "showcase errors: {:?}", a.errors());
}

/// Graph-level determinism: shuffling the order the root directories are
/// presented in must not change the resolved interfaces or the module set
/// (discovery sorts file paths internally). The resolver output is stable.
#[test]
fn discovery_order_is_deterministic() {
    let root = repo_root();
    let a_roots = vec![root.join("examples/ffi"), root.join("compiler/std-stub")];
    let b_roots = vec![root.join("compiler/std-stub"), root.join("examples/ffi")];
    let ia = {
        let interner = Interner::new();
        analyze(&cfg(), &a_roots, &interner).interfaces
    };
    let ib = {
        let interner = Interner::new();
        analyze(&cfg(), &b_roots, &interner).interfaces
    };
    assert_eq!(ia, ib, "interfaces must be independent of root order");

    // Also check module path set is identical.
    let interner = Interner::new();
    let ga = analyze(&cfg(), &a_roots, &interner);
    let interner2 = Interner::new();
    let gb = analyze(&cfg(), &b_roots, &interner2);
    let mut pa: Vec<_> = ga.graph.modules.iter().map(|m| m.path.clone()).collect();
    let mut pb: Vec<_> = gb.graph.modules.iter().map(|m| m.path.clone()).collect();
    pa.sort();
    pb.sort();
    assert_eq!(pa, pb);
}

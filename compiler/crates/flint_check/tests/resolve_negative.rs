//! Negative resolution fixtures (M3): each builds a tiny project on disk in a
//! unique temp directory and asserts the expected diagnostic code fires.
//!
//! Covered: E-SEALED-IMPORT (static + dynamic), E-MOD-DUP, E-PRIVATE-LEAK,
//! E-INIT-CYCLE (2-module), import cycle (E-PARSE family), unresolved import,
//! unresolved name (type head), `export *` collision, re-export of a
//! non-existent member.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use flint_base::{ErrCode, Interner};
use flint_check::{analyze, Config};

static COUNTER: AtomicU32 = AtomicU32::new(0);

/// A throwaway project: a temp dir with a `flint.json` and some `.flint` files.
struct Fixture {
    dir: PathBuf,
}

impl Fixture {
    fn new(config_json: &str, files: &[(&str, &str)]) -> Fixture {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("flint-m3-{}-{n}", std::process::id()));
        let src = dir.join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(dir.join("flint.json"), config_json).unwrap();
        for (name, body) in files {
            let path = src.join(name);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(path, body).unwrap();
        }
        Fixture { dir }
    }

    fn codes(&self) -> Vec<ErrCode> {
        let (config, _w) = Config::load(&self.dir.join("flint.json")).unwrap();
        let interner = Interner::new();
        let roots = vec![self.dir.join("src")];
        let a = analyze(&config, &roots, &interner);
        a.all_diags().into_iter().map(|d| d.code).collect()
    }

    fn error_codes(&self) -> Vec<ErrCode> {
        let (config, _w) = Config::load(&self.dir.join("flint.json")).unwrap();
        let interner = Interner::new();
        let roots = vec![self.dir.join("src")];
        let a = analyze(&config, &roots, &interner);
        a.errors().into_iter().map(|d| d.code).collect()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

const BASE_CONFIG: &str = r#"{ "version": 1, "aliases": { "Pkg": "./src" }, "entries": {} }"#;

fn sealed_config() -> String {
    r#"{ "version": 1, "aliases": { "Pkg": "./src" }, "sealed": ["Pkg.Feature"], "entries": {} }"#
        .to_string()
}

#[test]
fn e_sealed_import_static() {
    let fx = Fixture::new(
        &sealed_config(),
        &[
            ("Feature/Leaf.flint", "module Pkg.Feature.Leaf\nexport function go() -> Int = 1\n"),
            ("Outside.flint", "module Pkg.Outside\nimport Pkg.Feature.Leaf (go)\nexport function use() -> Int = go()\n"),
        ],
    );
    assert!(fx.error_codes().contains(&ErrCode::SealedImport));
}

#[test]
fn e_sealed_import_dynamic() {
    let fx = Fixture::new(
        &sealed_config(),
        &[
            ("Feature/Leaf.flint", "module Pkg.Feature.Leaf\nexport function go() -> Int = 1\n"),
            (
                "Outside.flint",
                "module Pkg.Outside\nexport async function use() -> Int {\n  let m = await import(Pkg.Feature.Leaf)?\n  1\n}\n",
            ),
        ],
    );
    assert!(fx.error_codes().contains(&ErrCode::SealedImport));
}

#[test]
fn e_sealed_import_inside_ok() {
    // A sibling INSIDE the subtree may import the leaf freely.
    let fx = Fixture::new(
        &sealed_config(),
        &[
            ("Feature/Leaf.flint", "module Pkg.Feature.Leaf\nexport function go() -> Int = 1\n"),
            ("Feature/Other.flint", "module Pkg.Feature.Other\nimport Pkg.Feature.Leaf (go)\nexport function u() -> Int = go()\n"),
        ],
    );
    assert!(!fx.error_codes().contains(&ErrCode::SealedImport));
}

#[test]
fn e_mod_dup_block_vs_file() {
    // A block `Types` inside file `Pkg.A` collides with a child file `Pkg.A.Types`.
    let fx = Fixture::new(
        BASE_CONFIG,
        &[
            (
                "A.flint",
                "module Pkg.A\nexport module Types {\n  export function t() -> Int = 1\n}\n",
            ),
            (
                "A/Types.flint",
                "module Pkg.A.Types\nexport function q() -> Int = 2\n",
            ),
        ],
    );
    assert!(fx.error_codes().contains(&ErrCode::ModDup));
}

#[test]
fn e_private_leak() {
    // An exported block signature mentions a file-private type of the enclosing
    // module -> E-PRIVATE-LEAK.
    let fx = Fixture::new(
        BASE_CONFIG,
        &[(
            "Geo.flint",
            "module Pkg.Geo\ntype Secret = { x: Int }\nexport module Api {\n  export function leak(s: Secret) -> Int = s.x\n}\n",
        )],
    );
    assert!(fx.error_codes().contains(&ErrCode::PrivateLeak));
}

#[test]
fn e_init_cycle_two_module() {
    let fx = Fixture::new(
        BASE_CONFIG,
        &[
            (
                "A.flint",
                "module Pkg.A\nimport Pkg.B (b)\nexport let a: Int = b\n",
            ),
            (
                "B.flint",
                "module Pkg.B\nimport Pkg.A (a)\nexport let b: Int = a\n",
            ),
        ],
    );
    assert!(fx.error_codes().contains(&ErrCode::InitCycle));
}

/// E-INIT-CYCLE must be found regardless of which expression form the back
/// reference is buried in. `let a` references `b` through an if/match/block/do/
/// index construct; `let b` references `a`; the two-let cycle must fire in every
/// case (regression for the previously non-exhaustive `push_children`).
#[test]
fn init_cycle_through_every_expr_form() {
    let cases = [
        ("if", "if true { b } else { 0 }"),
        ("match", "match 0 { _ => b }"),
        ("block", "{ b }"),
        ("do", "do { b }"),
        ("index", "arr[b]"),
    ];
    for (label, init_a) in cases {
        let file = format!(
            "module Pkg.A\nexport let arr: Array<Int> = [0]\nexport let a: Int = {init_a}\nexport let b: Int = a\n"
        );
        let fx = Fixture::new(BASE_CONFIG, &[("A.flint", &file)]);
        assert!(
            fx.error_codes().contains(&ErrCode::InitCycle),
            "{label}: expected E-INIT-CYCLE, got {:?}",
            fx.error_codes()
        );
    }
}

/// The diagnostic sequence must be identical across repeated in-process runs
/// (regression for HashMap-iteration nondeterminism in `export *` collision
/// emission). Three colliding names, 50 runs, byte-identical sequences.
#[test]
fn diagnostic_order_is_deterministic() {
    let fx = Fixture::new(
        BASE_CONFIG,
        &[
            (
                "B.flint",
                "module Pkg.B\nexport function dup1() -> Int = 1\nexport function dup2() -> Int = 2\nexport function dup3() -> Int = 3\n",
            ),
            (
                "C.flint",
                "module Pkg.C\nexport function dup1() -> Int = 1\nexport function dup2() -> Int = 2\nexport function dup3() -> Int = 3\nexport * from Pkg.B\n",
            ),
        ],
    );
    let run = || -> Vec<(ErrCode, String, u32, u32)> {
        let (config, _w) = Config::load(&fx.dir.join("flint.json")).unwrap();
        let interner = Interner::new();
        let roots = vec![fx.dir.join("src")];
        analyze(&config, &roots, &interner)
            .all_diags()
            .into_iter()
            .map(|d| (d.code, d.message, d.primary.start, d.primary.end))
            .collect()
    };
    let first = run();
    assert!(
        first
            .iter()
            .filter(|(_, m, _, _)| m.contains("collision"))
            .count()
            >= 3,
        "expected 3 collisions: {first:?}"
    );
    for _ in 0..50 {
        assert_eq!(run(), first, "diagnostic sequence must be deterministic");
    }
}

/// Importing a private (non-exported) name emits the not-exported error ONCE:
/// the downstream use of the poisoned binding must not add a second
/// unresolved-name diagnostic.
#[test]
fn non_exported_import_is_not_double_reported() {
    let fx = Fixture::new(
        BASE_CONFIG,
        &[
            (
                "B.flint",
                "module Pkg.B\ntype Secret = { x: Int }\nexport function real() -> Int = 1\n",
            ),
            (
                "C.flint",
                "module Pkg.C\nimport Pkg.B (Secret)\nexport function f(s: Secret) -> Int = 1\n",
            ),
        ],
    );
    let errs = fx.error_codes();
    assert_eq!(
        errs.len(),
        1,
        "exactly one diagnostic for the non-exported import, got {errs:?}"
    );
    assert_eq!(errs[0], ErrCode::SealedImport, "the not-exported error");
}

#[test]
fn import_cycle_reported() {
    // A static import cycle A -> B -> A (value imports). Reported in the
    // E-PARSE family (no dedicated code for import-level cycles; E-INIT-CYCLE is
    // for VALUE cycles only, per docs §j).
    let fx = Fixture::new(
        BASE_CONFIG,
        &[
            (
                "A.flint",
                "module Pkg.A\nimport Pkg.B (gb)\nexport function ga() -> Int = 1\n",
            ),
            (
                "B.flint",
                "module Pkg.B\nimport Pkg.A (ga)\nexport function gb() -> Int = 1\n",
            ),
        ],
    );
    let codes = fx.error_codes();
    // The import cycle is E-PARSE; ensure at least one E-PARSE cycle diagnostic.
    assert!(codes.contains(&ErrCode::Parse), "codes: {codes:?}");
}

#[test]
fn unresolved_import() {
    let fx = Fixture::new(
        BASE_CONFIG,
        &[(
            "A.flint",
            "module Pkg.A\nimport Pkg.Nope (x)\nexport function f() -> Int = 1\n",
        )],
    );
    assert!(fx.error_codes().contains(&ErrCode::Parse));
}

#[test]
fn unresolved_name_in_signature() {
    // A signature type head that names nothing -> unresolved type (E-PARSE).
    let fx = Fixture::new(
        BASE_CONFIG,
        &[(
            "A.flint",
            "module Pkg.A\nexport function f() -> Bogus = 1\n",
        )],
    );
    let codes = fx.error_codes();
    assert!(codes.contains(&ErrCode::Parse), "codes: {codes:?}");
}

#[test]
fn export_star_collision() {
    // Pkg.C locally defines `dup` AND `export *`s another module that also
    // exports `dup` -> collision.
    let fx = Fixture::new(
        BASE_CONFIG,
        &[
            (
                "B.flint",
                "module Pkg.B\nexport function dup() -> Int = 1\n",
            ),
            (
                "C.flint",
                "module Pkg.C\nexport function dup() -> Int = 2\nexport * from Pkg.B\n",
            ),
        ],
    );
    assert!(fx.error_codes().contains(&ErrCode::Parse));
}

#[test]
fn reexport_nonexistent_member() {
    let fx = Fixture::new(
        BASE_CONFIG,
        &[
            (
                "B.flint",
                "module Pkg.B\nexport function real() -> Int = 1\n",
            ),
            ("C.flint", "module Pkg.C\nexport { ghost } from Pkg.B\n"),
        ],
    );
    assert!(fx.error_codes().contains(&ErrCode::Parse));
}

#[test]
fn clean_project_has_no_errors() {
    let fx = Fixture::new(
        BASE_CONFIG,
        &[
            ("A.flint", "module Pkg.A\nexport function ga() -> Int = 1\n"),
            (
                "B.flint",
                "module Pkg.B\nimport Pkg.A (ga)\nexport function gb() -> Int = ga()\n",
            ),
        ],
    );
    assert!(fx.error_codes().is_empty(), "{:?}", fx.error_codes());
    let _ = fx.codes();
}

//! `.dti` interface tests (M3): the golden byte-comparison, insta snapshots of
//! every example module's derived interface, determinism (two runs byte-equal),
//! and round-trip (derive → parse → re-render byte-equal).

use std::collections::BTreeMap;
use std::path::PathBuf;

use devtype_base::{FileId, Interner};
use devtype_check::{analyze, Config};
use devtype_syntax::parse_file;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap()
}

/// Derive interfaces for all example modules (app + ffi) plus the std stub.
fn all_interfaces() -> BTreeMap<String, String> {
    let root = repo_root();
    let (config, _w) = Config::load(&root.join("devtype.json")).unwrap();
    let interner = Interner::new();
    let roots = vec![
        root.join("examples/app"),
        root.join("examples/ffi"),
        root.join("compiler/std"),
    ];
    analyze(&config, &roots, &interner).interfaces
}

/// GOLDEN: the derived `.dti` for App.Editor.Mount must match the checked-in
/// golden `examples/app/Editor/Mount.dti` byte-for-byte, modulo the golden's
/// hand-written comment lines (which a generated interface does not reproduce).
///
/// The golden carries an inline `// auto-derived; ...` comment on its header and
/// a trailing explanatory comment block. Comparing the CODE lines (comments and
/// blank-only-separators stripped) is byte-exact.
#[test]
fn golden_mount_matches_modulo_comments() {
    let root = repo_root();
    let src = std::fs::read_to_string(root.join("examples/app/Editor/Mount.dt")).unwrap();
    let interner = Interner::new();
    let pr = parse_file(&src, &interner, FileId(0));
    assert!(pr.diags.is_empty(), "{:?}", pr.diags);
    let derived = devtype_types::derive_interface(&pr.ast, &interner, &pr.root, false);

    let golden = std::fs::read_to_string(root.join("examples/app/Editor/Mount.dti")).unwrap();

    // Strip trailing inline `// ...` comments and drop pure-comment / blank
    // lines, then compare the remaining code lines byte-for-byte.
    fn code_lines(s: &str) -> Vec<String> {
        s.lines()
            .map(|l| {
                let l = match l.find("//") {
                    Some(i) => &l[..i],
                    None => l,
                };
                l.trim_end().to_string()
            })
            .filter(|l| !l.is_empty())
            .collect()
    }

    assert_eq!(
        code_lines(&golden),
        code_lines(&derived),
        "derived .dti must match golden byte-for-byte on all code lines"
    );
}

/// Insta snapshot of every derived interface (app + ffi + std stub).
#[test]
fn snapshot_all_interfaces() {
    let ifaces = all_interfaces();
    let mut combined = String::new();
    for (path, text) in &ifaces {
        combined.push_str(&format!("========== {path} ==========\n{text}\n"));
    }
    insta::assert_snapshot!("all_interfaces", combined);
}

/// Determinism: deriving twice yields byte-identical output for every module.
#[test]
fn interfaces_are_deterministic() {
    let a = all_interfaces();
    let b = all_interfaces();
    assert_eq!(a, b, "interface derivation must be deterministic");
}

/// Round-trip: derive → parse the `.dti` → re-render, byte-equal, for every
/// module. Also checks the interface hash is stable across the round-trip.
#[test]
fn interfaces_round_trip() {
    let interner = Interner::new();
    for (path, text) in all_interfaces() {
        let iface = devtype_types::parse_interface(&text, &interner)
            .unwrap_or_else(|e| panic!("parse .dti for {path}: {e}"));
        let reprinted = iface.render();
        assert_eq!(reprinted, text, "round-trip mismatch for {path}");
        // Hash is a pure function of the bytes.
        assert_eq!(iface.hash(), devtype_types::interface_hash(&text));
    }
}

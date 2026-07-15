//! Diagnostic-code coverage audit (M11).
//!
//! Walks the [`ErrCode`] inventory and asserts the checked-in coverage table at
//! `compiler/tests/conformance/COVERAGE.md` maps EVERY code to a triggering
//! test whose file exists on disk. This keeps the guarantee honest: adding a new
//! `ErrCode` variant fails this test until a real-pipeline trigger test is
//! written and recorded in the table, and deleting/renaming a triggering test
//! file is caught here too.
//!
//! The table deliberately excludes the `render/` fixtures (which build a
//! `Diagnostic` from `diag.json` and exercise only the renderer) — those do NOT
//! count as trigger coverage.

use std::collections::BTreeMap;
use std::path::PathBuf;

use devtype_base::ErrCode;

/// `compiler/` — the workspace root two levels up from this crate.
fn compiler_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

/// Parse the coverage table into `code_str -> "file::fn"` rows.
fn parse_table() -> BTreeMap<String, String> {
    let path = compiler_root().join("tests/conformance/COVERAGE.md");
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
    let mut rows = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim();
        // Data rows only: `| E-... | Variant | crates/...::fn |`.
        if !line.starts_with("| E-") && !line.starts_with("| W-") {
            continue;
        }
        let cells: Vec<&str> = line.trim_matches('|').split('|').map(str::trim).collect();
        if cells.len() != 3 {
            panic!("malformed coverage row (expected 3 cells): {line:?}");
        }
        let (code, test) = (cells[0].to_string(), cells[2].to_string());
        if let Some(prev) = rows.insert(code.clone(), test) {
            panic!("duplicate coverage row for {code}: already had {prev}");
        }
    }
    rows
}

#[test]
fn every_err_code_has_a_triggering_test_in_the_table() {
    let rows = parse_table();

    // 1. Every inventory code is present exactly once.
    for code in ErrCode::ALL {
        let cs = code.code_str();
        assert!(
            rows.contains_key(cs),
            "COVERAGE.md is missing a triggering-test row for `{cs}` — write a \
             real-pipeline trigger test and record it in \
             compiler/tests/conformance/COVERAGE.md"
        );
    }

    // 2. No stale rows for codes that no longer exist.
    let inventory: std::collections::BTreeSet<&str> =
        ErrCode::ALL.iter().map(|c| c.code_str()).collect();
    for code in rows.keys() {
        assert!(
            inventory.contains(code.as_str()),
            "COVERAGE.md lists `{code}`, which is not in ErrCode::ALL (stale row?)"
        );
    }

    // 3. Every referenced test exists: the cited file is on disk, the cited
    //    function is defined in it (`fn <name>(`), and the file mentions the
    //    diagnostic's code — either the "E-..." string literal or the
    //    `ErrCode::Variant` path. So repointing a row at a real file with a
    //    bogus function name, or at a test unrelated to the code, fails here
    //    instead of letting the table rot silently.
    let root = compiler_root();
    for (code, test) in &rows {
        let (file, func) = match test.split_once("::") {
            Some((f, func)) => (f, Some(func)),
            None => (test.as_str(), None),
        };
        let abs = root.join(file);
        assert!(
            abs.is_file(),
            "coverage row for `{code}` references `{file}`, which does not exist \
             (looked at {})",
            abs.display()
        );
        let text = std::fs::read_to_string(&abs)
            .unwrap_or_else(|e| panic!("cannot read {}: {e}", abs.display()));
        if let Some(func) = func {
            assert!(
                text.contains(&format!("fn {func}(")),
                "coverage row for `{code}` cites `{file}::{func}`, but no \
                 `fn {func}` is defined in that file"
            );
        }
        let variant = ErrCode::ALL
            .iter()
            .find(|c| c.code_str() == code)
            .map(|c| format!("ErrCode::{c:?}"))
            .expect("row codes already validated against the inventory above");
        assert!(
            text.contains(code.as_str()) || text.contains(&variant),
            "coverage row for `{code}` cites `{file}`, but that file mentions \
             neither \"{code}\" nor `{variant}` — is it really the triggering \
             test?"
        );
    }

    // Sanity: the counts line up.
    assert_eq!(
        rows.len(),
        ErrCode::ALL.len(),
        "row count ({}) != inventory size ({})",
        rows.len(),
        ErrCode::ALL.len()
    );
}

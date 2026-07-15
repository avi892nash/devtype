//! Conformance runner.
//!
//! Reads the *direct child directories* of one fixture-kind directory and
//! executes each as a fixture. M0 defines a single kind, `render/`, under
//! `compiler/tests/conformance/fixtures/`; later milestones add sibling kind
//! directories (each with its own runner), so the walk is intentionally
//! per-kind and one level deep rather than a recursive `fixtures/**` walk.
//!
//! - **`render/`** — each fixture directory contains:
//!   - a source file (referenced by `diag.json`'s `source` field),
//!   - a `diag.json` describing a [`devtype_base::Diagnostic`] (serde-loaded),
//!   - an `expected.stderr` snapshot.
//!
//!   The runner builds the diagnostic, renders it against the source, and
//!   compares byte-exact against `expected.stderr`. Every fixture directory
//!   MUST contain a readable `diag.json`; a directory lacking one is a hard
//!   failure, not a silent skip. Set `BLESS=1` to rewrite the snapshots from
//!   the current rendering; any other `BLESS` value is a hard error.
//!
//! Spans in `diag.json` are given as byte offsets `{ "start": N, "end": N }`
//! into the referenced source file.

use std::fs;
use std::path::{Path, PathBuf};

use devtype_base::{render, Diagnostic, ErrCode, SourceMap, Span, Style};
use serde::Deserialize;

// ---- diag.json schema ---------------------------------------------------

#[derive(Deserialize)]
struct DiagSpec {
    /// The diagnostic code, in string form, e.g. "E-FFI-MISSING".
    code: String,
    /// The headline message.
    message: String,
    /// Source file (relative to the fixture directory) the spans index into.
    source: String,
    /// Optional display path shown in rendered output (`--> <display>:...`).
    /// Defaults to `source`. Lets a fixture read from `input.dt` on disk
    /// while rendering a realistic path like `examples/ffi/Geo.dt`.
    #[serde(default)]
    display: Option<String>,
    /// The primary span.
    primary: SpanSpec,
    #[serde(default)]
    labels: Vec<LabelSpec>,
    #[serde(default)]
    notes: Vec<String>,
    #[serde(default)]
    helps: Vec<String>,
    /// Optional additional source files, for cross-file labels. Each maps a
    /// logical name to a path relative to the fixture directory.
    #[serde(default)]
    extra_sources: Vec<ExtraSource>,
}

#[derive(Deserialize)]
struct ExtraSource {
    /// Logical name referenced by a label's `file` field.
    name: String,
    /// Path relative to the fixture directory.
    path: String,
}

#[derive(Deserialize)]
struct SpanSpec {
    start: u32,
    end: u32,
    /// Optional logical source name; defaults to the primary `source`.
    #[serde(default)]
    file: Option<String>,
}

#[derive(Deserialize)]
struct LabelSpec {
    #[serde(flatten)]
    span: SpanSpec,
    message: String,
}

// ---- runner -------------------------------------------------------------

/// Resolve `ErrCode` by its string form. Kept local to the test so it never
/// has to be public API; a linear scan over the (small) inventory is fine.
fn code_from_str(s: &str) -> ErrCode {
    *ErrCode::ALL
        .iter()
        .find(|c| c.code_str() == s)
        .unwrap_or_else(|| panic!("unknown diagnostic code in fixture: {s}"))
}

fn fixtures_root() -> PathBuf {
    // CARGO_MANIFEST_DIR is compiler/crates/devtype_cli; fixtures live at
    // compiler/tests/conformance/fixtures.
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/conformance/fixtures")
        .canonicalize()
        .expect("fixtures directory must exist")
}

fn build_render(spec: &DiagSpec, dir: &Path) -> String {
    let mut sm = SourceMap::new();

    // Register the primary source under its logical name == the `source` value.
    let primary_text =
        fs::read_to_string(dir.join(&spec.source)).expect("primary source file must exist");
    let display = spec.display.clone().unwrap_or_else(|| spec.source.clone());
    let mut names = vec![spec.source.clone()];
    let primary_file = sm.add_file(display, primary_text);
    let mut file_ids = vec![primary_file];

    // Register extra sources for cross-file labels.
    for extra in &spec.extra_sources {
        let text = fs::read_to_string(dir.join(&extra.path)).expect("extra source must exist");
        let id = sm.add_file(extra.path.clone(), text);
        names.push(extra.name.clone());
        file_ids.push(id);
    }

    let resolve = |logical: &Option<String>| -> devtype_base::FileId {
        // returns the FileId for a logical name (or the primary source).
        match logical {
            None => primary_file,
            Some(n) => {
                let idx = names
                    .iter()
                    .position(|name| name == n)
                    .unwrap_or_else(|| panic!("unknown source name in fixture: {n}"));
                file_ids[idx]
            }
        }
    };

    let primary_span = Span::new(
        resolve(&spec.primary.file),
        spec.primary.start,
        spec.primary.end,
    );

    let mut diag = Diagnostic::new(code_from_str(&spec.code), primary_span, &spec.message);
    for label in &spec.labels {
        let s = Span::new(resolve(&label.span.file), label.span.start, label.span.end);
        diag = diag.label(s, &label.message);
    }
    for note in &spec.notes {
        diag = diag.note(note);
    }
    for help in &spec.helps {
        diag = diag.help(help);
    }

    render(&diag, &sm, Style::Plain)
}

#[test]
fn render_fixtures() {
    let root = fixtures_root().join("render");
    // BLESS gates snapshot rewriting. Only "1" enables it; any other non-empty
    // value is a hard error so a typo like BLESS=true can't silently no-op.
    let bless = match std::env::var("BLESS") {
        Ok(v) if v == "1" => true,
        Ok(v) if v.is_empty() => false,
        Ok(v) => panic!("unrecognized BLESS value {v:?} (only \"1\" enables blessing)"),
        Err(_) => false,
    };

    let mut ran = 0;
    let mut failures: Vec<String> = Vec::new();

    // Read the render/ directory's direct children. Propagate any read_dir
    // entry error rather than silently dropping it.
    let mut dirs: Vec<PathBuf> = fs::read_dir(&root)
        .expect("render fixtures directory must exist")
        .map(|e| e.expect("failed to read a render fixtures entry").path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();

    for dir in dirs {
        let diag_path = dir.join("diag.json");
        // A fixture directory without a readable diag.json is a hard failure,
        // never a silent skip — that is how fixtures used to rot unnoticed.
        let diag_src = fs::read_to_string(&diag_path).unwrap_or_else(|e| {
            panic!(
                "fixture `{}` is missing a readable diag.json: {e}",
                dir.display()
            )
        });
        ran += 1;

        let spec: DiagSpec = serde_json::from_str(&diag_src)
            .unwrap_or_else(|e| panic!("invalid diag.json in {}: {e}", dir.display()));

        let actual = build_render(&spec, &dir);
        let expected_path = dir.join("expected.stderr");

        if bless {
            fs::write(&expected_path, &actual).expect("write blessed snapshot");
            continue;
        }

        let expected = fs::read_to_string(&expected_path).unwrap_or_default();
        if actual != expected {
            failures.push(format!(
                "fixture `{}` mismatch:\n--- expected ---\n{expected}\n--- actual ---\n{actual}\n\
                 (run with BLESS=1 to update)",
                dir.file_name().unwrap().to_string_lossy()
            ));
        }
    }

    assert!(ran >= 3, "expected at least 3 render fixtures, found {ran}");
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

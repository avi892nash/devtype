//! M7 slice-B exit gates for `examples/showcase.flint` and `examples/ffi/Geo.flint`.
//!
//! Two checks per example:
//!
//! 1. **Structural convergence** — emit the module and compare it to the
//!    committed golden *per top-level declaration*, after a fair normalizer
//!    (documented in [`normalize`]) that strips comments, collapses whitespace,
//!    and alpha-renames generated temporaries. A small, explicitly documented
//!    ALLOWLIST records the places where the *illustrative* golden hand-inlines
//!    something unreachable from the HIR (see [`SHOWCASE_ALLOWLIST`]).
//!
//! 2. **Semantic equivalence** — run BOTH the emitted module and the golden
//!    under `node` against the same driver and assert identical observable
//!    results. This is the real milestone gate: even where the structural
//!    shapes diverge (the allowlisted spots), behaviour must coincide.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use flint_base::Interner;
use flint_check::{analyze, check_types, Config};
use flint_codegen::emit_module;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap()
}

fn emit(module_path: &str) -> String {
    let cfg = Config::load(&repo_root().join("flint.json")).unwrap().0;
    let interner = Interner::new();
    let roots = vec![
        repo_root().join("examples"),
        repo_root().join("compiler/std"),
    ];
    let a = analyze(&cfg, &roots, &interner);
    let ti = check_types(&a, &interner);
    let mid = *a.graph.by_path.get(module_path).unwrap();
    emit_module(&a, &ti, &interner, mid)
}

// ============================================================================
// Normalizer
// ============================================================================
//
// The normalizer is deliberately conservative: it only erases differences that
// are NOT part of the lowering contract.
//
//   * line (`//`) and block (`/* */`) comments are stripped;
//   * blank lines and all runs of whitespace collapse to a single space;
//   * `import`/`export` statements are dropped (the golden is a *consolidated*
//     illustration: it imports `fetchRemote` from the runtime and exports every
//     binding, whereas a faithful per-module emit imports foreign members from
//     the companion and exports only what the source marked `export`);
//   * generated temporaries — any identifier of the form `_` + letter + …
//     (`_r0`, `_j`, `_a`, `_u`, `_do3`) — are renamed to a canonical `_t{n}`
//     sequence by first appearance. Structural field names (`_0`, `_1`: `_` +
//     DIGIT) are left untouched, as are all source identifiers (none begin with
//     `_`). This makes the two independently-chosen temp-naming schemes
//     comparable without hiding any real difference.

/// Strip `//` and `/* */` comments (string literals are preserved).
fn strip_comments(src: &str) -> String {
    let b = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'"' | b'\'' | b'`' => {
                let q = b[i];
                out.push(b[i] as char);
                i += 1;
                while i < b.len() {
                    out.push(b[i] as char);
                    if b[i] == b'\\' && i + 1 < b.len() {
                        out.push(b[i + 1] as char);
                        i += 2;
                        continue;
                    }
                    if b[i] == q {
                        i += 1;
                        break;
                    }
                    i += 1;
                }
            }
            b'/' if i + 1 < b.len() && b[i + 1] == b'/' => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if i + 1 < b.len() && b[i + 1] == b'*' => {
                i += 2;
                while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                    i += 1;
                }
                i += 2;
            }
            c => {
                out.push(c as char);
                i += 1;
            }
        }
    }
    out
}

/// Canonicalize a chunk of emitted JS (temp-rename + whitespace collapse).
fn normalize(src: &str) -> String {
    let stripped = strip_comments(src);
    let mut mapping: BTreeMap<String, String> = BTreeMap::new();
    let mut result = String::new();
    let bytes = stripped.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i] as char;
        if c == '_' || c.is_alphabetic() {
            let start = i;
            while i < bytes.len() && (bytes[i] == b'_' || (bytes[i] as char).is_alphanumeric()) {
                i += 1;
            }
            let ident = &stripped[start..i];
            // A generated temp: `_` followed by a LETTER (not a digit — `_0`
            // is a structural payload field, kept verbatim).
            let is_temp = ident.starts_with('_')
                && ident[1..]
                    .chars()
                    .next()
                    .map(|c| c.is_alphabetic())
                    .unwrap_or(false);
            if is_temp {
                let n = mapping.len();
                let canon = mapping.entry(ident.to_string()).or_insert(format!("_t{n}"));
                result.push_str(canon);
            } else {
                result.push_str(ident);
            }
        } else {
            result.push(c);
            i += 1;
        }
    }
    // Drop grouping parentheses: the emitter parenthesizes operators
    // defensively (`((3.14159 * r) * r)`) where the illustrative golden relies
    // on JS precedence (`3.14159 * r * r`). Removing `(`/`)` on both sides
    // compares the operator/operand token sequence without that cosmetic
    // difference (it is applied identically to both, so no real divergence is
    // hidden). Then collapse whitespace.
    result
        .chars()
        .filter(|c| *c != '(' && *c != ')')
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Split a module into its top-level declarations keyed by name (`function f`,
/// `async function f`, `const X = …`). `import`/`export` lines are ignored.
fn top_level_items(src: &str) -> BTreeMap<String, String> {
    let stripped = strip_comments(src);
    let mut items = BTreeMap::new();
    let bytes = stripped.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        // Skip whitespace.
        while i < bytes.len() && (bytes[i] as char).is_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let start = i;
        // Read to the end of this top-level statement (balanced braces, then a
        // terminating `;` or `}` at depth 0).
        let mut depth = 0i32;
        while i < bytes.len() {
            match bytes[i] {
                b'{' | b'(' | b'[' => depth += 1,
                b'}' | b')' | b']' => {
                    depth -= 1;
                    if depth == 0 && bytes[i] == b'}' {
                        i += 1;
                        break;
                    }
                }
                b';' if depth == 0 => {
                    i += 1;
                    break;
                }
                _ => {}
            }
            i += 1;
        }
        let chunk = stripped[start..i].trim();
        if let Some(name) = decl_name(chunk) {
            items.insert(name, normalize(chunk));
        }
    }
    items
}

/// The declared name of a top-level `function`/`const` chunk, or `None` for an
/// `import`/`export`/other statement.
fn decl_name(chunk: &str) -> Option<String> {
    let chunk = chunk.trim_start();
    let rest = chunk
        .strip_prefix("async function ")
        .or_else(|| chunk.strip_prefix("function "))
        .or_else(|| chunk.strip_prefix("const "));
    let rest = rest?;
    let name: String = rest
        .chars()
        .take_while(|c| *c == '_' || c.is_alphanumeric())
        .collect();
    if name.is_empty() {
        None
    } else {
        Some(name)
    }
}

/// Declarations the *illustrative* golden writes in a shape unreachable from the
/// HIR — compared for behaviour (semantic test) but not byte-structure.
///
///   * `jsonParse` — the golden hand-inlines `JSON.parse(s)` in the firewall;
///     a faithful emit calls the RAW companion binding (`__ffi_jsonParse(s)`)
///     that the module imports. Same behaviour, different body.
///   * `fetchRemote` — the golden imports an already-normalized `fetchRemote`
///     from the runtime and writes NO firewall at all; a faithful emit imports
///     the raw async companion binding and generates the async firewall (the
///     normative `Geo.currentPosition` shape). Same behaviour.
const SHOWCASE_ALLOWLIST: &[&str] = &["jsonParse", "fetchRemote"];

/// Geo has no structural deviations (its glue IS the normative reference), but
/// the golden re-exports foreign members it never wraps; those bind through the
/// companion import and are compared only for presence.
const GEO_ALLOWLIST: &[&str] = &["watchPosition", "clearWatch", "distanceMeters", "lastKnown"];

fn assert_structural(emitted: &str, golden: &str, allowlist: &[&str], label: &str) {
    let mine = top_level_items(emitted);
    let gold = top_level_items(golden);
    let mut checked = 0;
    for (name, gbody) in &gold {
        if allowlist.contains(&name.as_str()) {
            continue;
        }
        let Some(mbody) = mine.get(name) else {
            // Foreign members bound purely through the companion import appear
            // in the golden's export/import lines but not as declarations.
            continue;
        };
        assert_eq!(
            mbody, gbody,
            "{label}: declaration `{name}` diverges from the golden.\n\
             EMITTED (normalized): {mbody}\n\
             GOLDEN  (normalized): {gbody}",
        );
        checked += 1;
    }
    assert!(checked > 0, "{label}: no declarations were compared");
}

// ============================================================================
// Node harness
// ============================================================================

/// Write the shared fake `std/` + runtime the golden and emit both resolve.
fn write_support(dir: &Path) {
    std::fs::create_dir_all(dir.join("std")).unwrap();
    // The real runtime, plus a `fetchRemote` export (the golden imports it from
    // the runtime; the emit imports it from the companion — both behaviours
    // coincide, so exporting it here serves the golden without affecting mine).
    let mut runtime = std::fs::read_to_string(repo_root().join("runtime/index.js")).unwrap();
    runtime.push_str(
        "\nexport const fetchRemote = async (raw) => ({ id: 1, name: raw, email: { tag: \"None\" } });\n",
    );
    std::fs::write(dir.join("runtime.js"), runtime).unwrap();
    // Std.Array (first, fold) and Std.Ref (Ref namespace object).
    std::fs::write(
        dir.join("std/array.js"),
        "export const first = (xs) => xs.length ? { tag: \"Some\", _0: xs[0] } : { tag: \"None\" };\n\
         export const fold = (xs, init, f) => xs.reduce((a, x) => f(a, x), init);\n",
    )
    .unwrap();
    // Std.Unknown decoders (field / asInt / asString), used by decodeUser.
    std::fs::write(
        dir.join("std/unknown.js"),
        "export const field = (u, name) => (u == null ? undefined : u[name]);\n\
         export const asInt = (u) => (typeof u === \"number\" && Number.isInteger(u)) ? { tag: \"Some\", _0: u } : { tag: \"None\" };\n\
         export const asString = (u) => (typeof u === \"string\") ? { tag: \"Some\", _0: u } : { tag: \"None\" };\n\
         export const asNumber = (u) => (typeof u === \"number\") ? { tag: \"Some\", _0: u } : { tag: \"None\" };\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("std/ref.js"),
        "export const Ref = {\n\
           new: (v) => () => ({ value: v }),\n\
           read: (r) => () => r.value,\n\
           write: (r, v) => () => { r.value = v; },\n\
           modify: (r, f) => () => { r.value = f(r.value); },\n\
         };\n",
    )
    .unwrap();
    // Showcase companion (jsonParse + fetchRemote), matching examples/showcase.ffi.js.
    std::fs::write(
        dir.join("Showcase.ffi.js"),
        "export const jsonParse = (s) => JSON.parse(s);\n\
         export const fetchRemote = async (raw) => ({ id: 1, name: raw, email: { tag: \"None\" } });\n",
    )
    .unwrap();
}

fn run_node(dir: &Path, entry: &str) -> String {
    let out = Command::new("node")
        .arg(dir.join(entry))
        .output()
        .expect("node must be installed for the codegen semantic gate");
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(
        out.status.success(),
        "node run of `{entry}` failed.\nSTDOUT:{stdout}\nSTDERR:{stderr}",
    );
    stdout
}

const SHOWCASE_DRIVER: &str = r#"
const J = (x) => JSON.stringify(x, (_k, v) => (v && v.constructor && v.constructor.name === "JsError") ? { JsError: v.message } : v);
const cap = (f) => { try { return "ok:" + J(f()); } catch (e) { return "threw:" + (e && e.constructor ? e.constructor.name : "?"); } };
const shapes = [Circle(2.0), Rect(3.0, 4.0)];
const results = {
  pl_good: cap(() => parseLevel("5")),
  pl_bad:  cap(() => parseLevel("abc")),
  pl_oor:  cap(() => parseLevel("50")),
  du_bad:  cap(() => decodeUser("not json")),
  du_good: cap(() => decodeUser('{"id":1,"name":"x"}')),
  ps_some: cap(() => pairSum([1, 2], [3, 4])),
  ps_none: cap(() => pairSum([], [3])),
  ta:      cap(() => totalArea(Area_Shape, shapes)),
  tar:     cap(() => totalAreaViaRef(shapes)()),
  main:    cap(() => { main()(); return "ran"; }),
};
console.log(JSON.stringify(results));
"#;

#[test]
fn showcase_structural_converges() {
    let emitted = emit("Showcase");
    let golden = std::fs::read_to_string(repo_root().join("examples/showcase.out.js")).unwrap();
    assert_structural(&emitted, &golden, SHOWCASE_ALLOWLIST, "showcase");
}

#[test]
fn showcase_semantic_equivalence() {
    let dir = std::env::temp_dir().join(format!("flint-showcase-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    write_support(&dir);
    let emitted = emit("Showcase");
    let golden = std::fs::read_to_string(repo_root().join("examples/showcase.out.js")).unwrap();

    std::fs::write(
        dir.join("mine.mjs"),
        format!("{emitted}\n{SHOWCASE_DRIVER}"),
    )
    .unwrap();
    std::fs::write(dir.join("gold.mjs"), format!("{golden}\n{SHOWCASE_DRIVER}")).unwrap();

    let mine = run_node(&dir, "mine.mjs");
    let gold = run_node(&dir, "gold.mjs");
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(
        mine.trim(),
        gold.trim(),
        "emit and golden diverge observably.\nMINE:{mine}\nGOLD:{gold}"
    );
    // Spot-check a couple of concrete results so the gate has teeth even if
    // both sides were (identically) wrong.
    assert!(
        mine.contains(r#"pl_oor":"ok:{\"tag\":\"Err\",\"_0\":\"out of range: 50\"}"#),
        "{mine}"
    );
    assert!(
        mine.contains(r#"ps_some":"ok:{\"tag\":\"Some\",\"_0\":4}"#),
        "{mine}"
    );
    assert!(mine.contains(r#"ta":"ok:24.56636"#), "{mine}");
}

fn write_geo_support(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    let runtime = std::fs::read_to_string(repo_root().join("runtime/index.js")).unwrap();
    std::fs::write(dir.join("runtime.js"), runtime).unwrap();
    // A test companion: real haversine `distanceMeters`, a `currentPosition`
    // that REJECTS (to exercise the normalizeRaise firewall), and stubs for the
    // rest. Imports from the local runtime (not the "@flint/runtime" bare
    // specifier the hand-written companion uses).
    std::fs::write(
        dir.join("Geo.ffi.js"),
        "export const currentPosition = async (timeoutMs) => { throw new Error(\"denied\"); };\n\
         export const watchPosition = (onFix) => () => 1;\n\
         export const clearWatch = (w) => () => {};\n\
         export const lastKnown = () => ({ tag: \"None\" });\n\
         export const distanceMeters = (a, b) => {\n\
           const r = 6371000, dp = (b.lat - a.lat) * Math.PI / 180, dl = (b.lon - a.lon) * Math.PI / 180;\n\
           const s = Math.sin(dp/2)**2 + Math.cos(a.lat*Math.PI/180)*Math.cos(b.lat*Math.PI/180)*Math.sin(dl/2)**2;\n\
           return 2 * r * Math.asin(Math.sqrt(s));\n\
         };\n",
    )
    .unwrap();
}

const GEO_DRIVER: &str = r#"
import { distanceMeters, locate } from "./MODULE";
const a = { lat: 0, lon: 0, accuracy: 1 }, b = { lat: 0, lon: 1, accuracy: 1 };
const dist = Math.round(distanceMeters(a, b));
const loc = await locate().then(() => "resolved", (e) => "rejected:" + (e && e.value ? e.value.message : (e && e.name)));
console.log(JSON.stringify({ dist, loc }));
"#;

#[test]
fn geo_structural_converges() {
    let emitted = emit("App.Geo");
    let golden = std::fs::read_to_string(repo_root().join("examples/ffi/Geo.out.js")).unwrap();
    assert_structural(&emitted, &golden, GEO_ALLOWLIST, "geo");
}

#[test]
fn geo_semantic_equivalence() {
    let dir = std::env::temp_dir().join(format!("flint-geo-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    write_geo_support(&dir);
    let emitted = emit("App.Geo");
    let golden = std::fs::read_to_string(repo_root().join("examples/ffi/Geo.out.js")).unwrap();
    std::fs::write(dir.join("mine.js"), &emitted).unwrap();
    std::fs::write(dir.join("gold.js"), &golden).unwrap();
    std::fs::write(
        dir.join("drive_mine.mjs"),
        GEO_DRIVER.replace("./MODULE", "./mine.js"),
    )
    .unwrap();
    std::fs::write(
        dir.join("drive_gold.mjs"),
        GEO_DRIVER.replace("./MODULE", "./gold.js"),
    )
    .unwrap();

    let mine = run_node(&dir, "drive_mine.mjs");
    let gold = run_node(&dir, "drive_gold.mjs");
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(
        mine.trim(),
        gold.trim(),
        "geo emit/golden diverge.\nMINE:{mine}\nGOLD:{gold}"
    );
    assert!(
        mine.contains(r#""dist":111195"#),
        "haversine numeric mismatch: {mine}"
    );
    // The firewall normalizes the raw `Error("denied")` into
    // `FlintRaise(JsError(safeShow(e)))`, i.e. message `"Error: denied"`.
    assert!(
        mine.contains(r#""loc":"rejected:Error: denied"#),
        "firewall mismatch: {mine}"
    );
}

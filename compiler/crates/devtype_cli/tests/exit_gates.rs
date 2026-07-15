//! M10 exit-gate scenarios, scripted against real temp projects through the
//! `DevType` binary and asserted via `explain-rebuild` output.
//!
//! (a) body edit → module rebuilds, 0 dependents recheck;
//! (b) signature edit → module + direct importers recheck;
//! (c) companion body → 0 rechecks; companion export-set → module rechecks;
//! (d) no edits → everything cache-hit;
//! (e) cold build == warm-rebuild-after-no-op (byte-identical dist/).
//!
//! Plus: `ffi.extraExports: "error"` fails the build, and companion diagnostics
//! render with real `.ffi.js` spans.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_devtype")
}

fn std_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../std")
        .canonicalize()
        .unwrap()
}

/// A fresh, unique temp project directory (removed at the end of each test).
struct Proj {
    dir: PathBuf,
}

impl Proj {
    fn new() -> Proj {
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "devtype-m10-{}-{}-{}",
            std::process::id(),
            n,
            nanos
        ));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let cfg = format!(
            r#"{{ "version":1, "target":"esm", "outDir":"dist", "publicPath":"/",
                  "entries": {{ "main": {{ "module": "App.A" }} }},
                  "aliases": {{ "App": "./src", "Std": {std:?} }} }}"#,
            std = std_root()
        );
        std::fs::write(dir.join("devtype.json"), cfg).unwrap();
        Proj { dir }
    }

    fn write(&self, rel: &str, contents: &str) {
        let p = self.dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, contents).unwrap();
    }

    /// Run `DevType explain-rebuild` and return (stdout, stderr, exit code).
    fn explain(&self) -> (String, String, i32) {
        self.run(&["explain-rebuild"])
    }

    fn run(&self, args: &[&str]) -> (String, String, i32) {
        let out = Command::new(bin())
            .args(args)
            .arg(&self.dir)
            .output()
            .expect("failed to run DevType binary");
        (
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
            out.status.code().unwrap_or(-1),
        )
    }
}

impl Drop for Proj {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Assert that the explain table contains exactly `expected` for `module`.
fn line_for<'a>(explain: &'a str, module: &str) -> &'a str {
    explain
        .lines()
        .find(|l| l.starts_with(&format!("{module}: ")))
        .unwrap_or_else(|| panic!("no explain line for {module} in:\n{explain}"))
}

// ---------------------------------------------------------------------------

#[test]
fn scenario_a_body_edit_rebuilds_only_that_module() {
    let p = Proj::new();
    p.write(
        "src/A.dt",
        "module App.A\nexport function inc(n: Int) -> Int = add(n, 1)\nfunction add(a: Int, b: Int) -> Int = a\n",
    );
    p.write(
        "src/B.dt",
        "module App.B\nimport App.A (inc)\nexport function two() -> Int = inc(1)\n",
    );

    let (cold, _, code) = p.explain();
    assert_eq!(code, 0, "cold check should be clean");
    assert!(line_for(&cold, "App.A").contains("rebuilt (first build)"));
    assert!(line_for(&cold, "App.B").contains("rebuilt (first build)"));

    // Edit ONLY the private helper's body — no signature moves.
    p.write(
        "src/A.dt",
        "module App.A\nexport function inc(n: Int) -> Int = add(n, 1)\nfunction add(a: Int, b: Int) -> Int = b\n",
    );
    let (warm, _, _) = p.explain();
    assert!(
        line_for(&warm, "App.A").contains("rebuilt (source changed)"),
        "A: {}",
        line_for(&warm, "App.A")
    );
    assert!(
        line_for(&warm, "App.B").starts_with("App.B: cache-hit"),
        "body edit must not recheck dependents: {}",
        line_for(&warm, "App.B")
    );
    assert!(
        line_for(&warm, "App.B").contains("body check skipped"),
        "check-path hits must state the real skip: {}",
        line_for(&warm, "App.B")
    );

    // REAL reuse on the BUILD path: B's JS comes from the object store.
    let (bwarm, _, bcode) = p.run(&["build", "--explain-rebuild"]);
    assert_eq!(bcode, 0);
    assert!(
        line_for(&bwarm, "App.B").contains("JS reused"),
        "build-path hits must reuse cached JS: {}",
        line_for(&bwarm, "App.B")
    );
}

#[test]
fn scenario_b_signature_edit_rechecks_direct_importers() {
    let p = Proj::new();
    p.write(
        "src/A.dt",
        "module App.A\nexport function inc(n: Int) -> Int = n\n",
    );
    p.write(
        "src/B.dt",
        "module App.B\nimport App.A (inc)\nexport function use(x: Int) -> Int = inc(x)\n",
    );
    // C imports B, not A: it must NOT recheck (B's .dti is unchanged).
    p.write(
        "src/C.dt",
        "module App.C\nimport App.B (use)\nexport function run() -> Int = use(1)\n",
    );
    let _ = p.explain();

    // Change inc's SIGNATURE (add a parameter). B calls inc(x) — now wrong arity,
    // so B rechecks (and errors), but its own .dti is unchanged, so C is a hit.
    p.write(
        "src/A.dt",
        "module App.A\nexport function inc(n: Int, m: Int) -> Int = n\n",
    );
    let (warm, _, _) = p.explain();
    assert!(line_for(&warm, "App.A").contains("rebuilt (source changed)"));
    assert!(
        line_for(&warm, "App.B").contains("rebuilt (interface changed: App.A)"),
        "B: {}",
        line_for(&warm, "App.B")
    );
    assert!(
        line_for(&warm, "App.C").starts_with("App.C: cache-hit"),
        "propagation must stop at B (its .dti is unchanged): {}",
        line_for(&warm, "App.C")
    );
}

#[test]
fn scenario_c_companion_body_vs_export_set() {
    let p = Proj::new();
    p.write(
        "src/A.dt",
        "module App.A\nforeign function readEnv(key: String) -> String\nexport function get(k: String) -> String = readEnv(k)\n",
    );
    p.write("src/A.ffi.js", "export const readEnv = (key) => \"x\";\n");
    p.write(
        "src/B.dt",
        "module App.B\nimport App.A (get)\nexport function home() -> String = get(\"HOME\")\n",
    );
    let (cold, _, code) = p.explain();
    assert_eq!(code, 0, "cold check should be clean:\n{cold}");

    // Edit the companion BODY (shape digest unchanged) — zero rechecks.
    p.write(
        "src/A.ffi.js",
        "export const readEnv = (key) => String(key || \"\");\n",
    );
    let (warm1, _, _) = p.explain();
    assert!(line_for(&warm1, "App.A").starts_with("App.A: cache-hit"));
    assert!(line_for(&warm1, "App.B").starts_with("App.B: cache-hit"));

    // Edit the companion EXPORT SET (add an export) — A rechecks, B does not.
    p.write(
        "src/A.ffi.js",
        "export const readEnv = (key) => String(key || \"\");\nexport const helper = 1;\n",
    );
    let (warm2, _, _) = p.explain();
    assert!(
        line_for(&warm2, "App.A").contains("rebuilt (companion changed)"),
        "A: {}",
        line_for(&warm2, "App.A")
    );
    assert!(line_for(&warm2, "App.B").starts_with("App.B: cache-hit"));
}

#[test]
fn scenario_d_no_edit_all_cache_hits() {
    let p = Proj::new();
    p.write(
        "src/A.dt",
        "module App.A\nexport function main() -> Effect<Unit> = pure(())\n",
    );
    let _ = p.explain();
    let (warm, stderr, code) = p.explain();
    assert_eq!(code, 0);
    assert!(line_for(&warm, "App.A").starts_with("App.A: cache-hit"));
    assert!(
        line_for(&warm, "App.A").contains("run replayed"),
        "a full no-op run must say it was replayed: {}",
        line_for(&warm, "App.A")
    );
    assert!(
        warm.lines()
            .all(|l| l.contains("cache-hit") || l.starts_with("--")),
        "every module must be a cache-hit on a no-op run:\n{warm}"
    );
    assert!(
        stderr.contains("(cache)"),
        "no-op run should be served from cache"
    );
}

#[test]
fn scenario_e_cold_equals_warm_build_byte_identical() {
    let p = Proj::new();
    p.write(
        "src/A.dt",
        "module App.A\nexport function main() -> Effect<Unit> = pure(())\n",
    );
    let (_, _, code) = p.run(&["build"]);
    assert_eq!(code, 0);
    let cold = snapshot_dist(&p.dir.join("dist"));

    let (_, _, code2) = p.run(&["build", "--explain-rebuild"]);
    assert_eq!(code2, 0);
    let warm = snapshot_dist(&p.dir.join("dist"));

    assert_eq!(cold, warm, "cold and warm dist/ must be byte-identical");
    assert!(!cold.is_empty(), "build should emit files");
}

#[test]
fn extra_exports_error_mode_fails_the_build_via_cli() {
    let p = Proj::new();
    // Override devtype.json with extraExports: "error".
    let cfg = format!(
        r#"{{ "version":1, "target":"esm", "outDir":"dist",
              "entries": {{ "main": {{ "module": "App.A" }} }},
              "ffi": {{ "extraExports": "error" }},
              "aliases": {{ "App": "./src", "Std": {std:?} }} }}"#,
        std = std_root()
    );
    std::fs::write(p.dir.join("devtype.json"), cfg).unwrap();
    p.write(
        "src/A.dt",
        "module App.A\nforeign function readEnv(key: String) -> String\nexport function get(k: String) -> String = readEnv(k)\n",
    );
    p.write(
        "src/A.ffi.js",
        "export const readEnv = (key) => \"x\";\nexport const helper = 1;\n",
    );
    let (_, stderr, code) = p.run(&["check"]);
    assert_eq!(code, 1, "W-FFI-EXTRA under error mode must fail the build");
    assert!(
        stderr.contains("error[W-FFI-EXTRA]"),
        "must render as an error (code preserved):\n{stderr}"
    );
}

#[test]
fn misuse_returns_exit_code_2() {
    // docs/reference/cli.md §"Exit codes": exit `2` is MISUSE — an unknown
    // subcommand or flag, or a `devtype.json` that failed to load. Distinct from `1`
    // (the build produced error-severity diagnostics).
    let p = Proj::new();
    p.write("src/A.dt", "module App.A\nexport function f() -> Int = 1\n");

    // Unknown subcommand.
    let (_, _, code) = p.run(&["frobnicate"]);
    assert_eq!(code, 2, "unknown subcommand must exit 2");

    // Unknown flag on a valid subcommand.
    let (_, _, code) = p.run(&["check", "--no-such-flag"]);
    assert_eq!(code, 2, "unknown flag must exit 2");

    // A `devtype.json` that fails to load (malformed JSON).
    std::fs::write(p.dir.join("devtype.json"), "{ this is not json").unwrap();
    let (_, _, code) = p.run(&["check"]);
    assert_eq!(code, 2, "unloadable devtype.json must exit 2");
}

#[test]
fn companion_diagnostics_render_real_ffi_js_spans() {
    let p = Proj::new();
    p.write(
        "src/A.dt",
        "module App.A\nforeign function readEnv(key: String) -> String\nexport function get(k: String) -> String = readEnv(k)\n",
    );
    // An extra export produces W-FFI-EXTRA anchored in the .ffi.js.
    p.write(
        "src/A.ffi.js",
        "export const readEnv = (key) => \"x\";\nexport const helper = 1;\n",
    );
    let (_, stderr, _) = p.run(&["check"]);
    assert!(stderr.contains("W-FFI-EXTRA"), "stderr:\n{stderr}");
    assert!(
        stderr.contains("A.ffi.js:2:"),
        "the companion diagnostic must carry a real .ffi.js span:\n{stderr}"
    );
    // And the snippet line (real source text) must be present.
    assert!(
        stderr.contains("export const helper = 1;"),
        "the rendered snippet must show the real companion source:\n{stderr}"
    );
}

/// MAJOR-3 (spec soundness): a re-export line in a barrel's `.dti` must
/// reflect the re-exported SIGNATURE. B re-exports `inc` from A; C imports it
/// through B. An A signature edit must change B's `.dti` bytes and therefore
/// re-key C; an A BODY edit must leave B's `.dti` (and C's key) untouched.
#[test]
fn reexport_signature_edit_propagates_through_barrel() {
    let p = Proj::new();
    p.write(
        "src/A.dt",
        "module App.A\nexport function inc(n: Int) -> Int = n\n",
    );
    p.write("src/B.dt", "module App.B\nexport { inc } from App.A\n");
    p.write(
        "src/C.dt",
        "module App.C\nimport App.B (inc)\nexport function run() -> Int = inc(1)\n",
    );
    let (cold, _, code) = p.explain();
    assert_eq!(code, 0, "cold check should be clean:\n{cold}");

    // A BODY edit: nothing downstream re-keys (B's .dti annotation hashes A's
    // SIGNATURE line, which is unchanged).
    p.write(
        "src/A.dt",
        "module App.A\nexport function inc(n: Int) -> Int = 0\n",
    );
    let (body, _, _) = p.explain();
    assert!(line_for(&body, "App.A").contains("rebuilt (source changed)"));
    assert!(
        line_for(&body, "App.B").starts_with("App.B: cache-hit"),
        "a body edit must not re-key the barrel: {}",
        line_for(&body, "App.B")
    );
    assert!(line_for(&body, "App.C").starts_with("App.C: cache-hit"));

    // A SIGNATURE edit: B's .dti bytes change (the annotation hash rolls), so
    // C — which imports only B — re-keys too.
    p.write(
        "src/A.dt",
        "module App.A\nexport function inc(n: Int, m: Int) -> Int = n\n",
    );
    let (sig, _, _) = p.explain();
    assert!(line_for(&sig, "App.A").contains("rebuilt (source changed)"));
    assert!(
        line_for(&sig, "App.B").contains("rebuilt (interface changed: App.A)"),
        "the barrel must re-key on a source-signature edit: {}",
        line_for(&sig, "App.B")
    );
    assert!(
        line_for(&sig, "App.C").contains("rebuilt (interface changed: App.B)"),
        "the barrel's importer must re-key (B's .dti bytes changed): {}",
        line_for(&sig, "App.C")
    );
}

/// MINOR-4/6: a truncated/corrupt on-disk object is a miss with the DISTINCT
/// reason "cache object missing or corrupt", the rebuild self-heals it, and
/// the run after returns to cache-hit.
#[test]
fn corrupt_cache_object_self_heals() {
    let p = Proj::new();
    p.write(
        "src/A.dt",
        "module App.A\nexport function main() -> Effect<Unit> = pure(())\n",
    );
    let _ = p.explain();

    // Truncate every object blob.
    let objects = p.dir.join(".devtype-cache/objects");
    let mut truncated = 0;
    for e in std::fs::read_dir(&objects).unwrap().flatten() {
        std::fs::write(e.path(), b"{ corrupt").unwrap();
        truncated += 1;
    }
    assert!(truncated > 0, "expected object blobs to exist");

    let (heal, _, _) = p.explain();
    assert!(
        line_for(&heal, "App.A").contains("rebuilt (cache object missing or corrupt)"),
        "corruption must be attributed distinctly, not as 'inputs changed': {}",
        line_for(&heal, "App.A")
    );

    // The healing run rewrote the blobs: the next run is back to cache-hit.
    let (after, _, code) = p.explain();
    assert_eq!(code, 0);
    assert!(
        line_for(&after, "App.A").starts_with("App.A: cache-hit"),
        "the store must self-heal after one rebuild: {}",
        line_for(&after, "App.A")
    );
}

/// Cached diagnostics replay for skipped bodies: a WARNING in module A (an
/// unreachable match arm) must still be reported on a warm run where A's body
/// check was skipped.
#[test]
fn skipped_body_diagnostics_replay_on_warm_runs() {
    let p = Proj::new();
    p.write(
        "src/A.dt",
        "module App.A\nexport function f(b: Bool) -> Int {\n  match b { true => 1, false => 2, _ => 3 }\n}\n",
    );
    let (_, cold_err, code) = p.run(&["check"]);
    assert_eq!(code, 0, "warnings only:\n{cold_err}");
    assert!(
        cold_err.contains("W-MATCH-UNREACHABLE"),
        "expected the unreachable-arm warning:\n{cold_err}"
    );

    // Touch an unrelated module so the run is NOT the whole-run replay path:
    // A must be a body-skipped hit whose warning is replayed from the cache.
    p.write("src/B.dt", "module App.B\nexport function g() -> Int = 1\n");
    let (warm_out, warm_err, _) = p.run(&["check", "--explain-rebuild"]);
    assert!(
        line_for(&warm_out, "App.A").contains("body check skipped"),
        "A must be skipped: {}",
        line_for(&warm_out, "App.A")
    );
    assert!(
        warm_err.contains("W-MATCH-UNREACHABLE"),
        "the skipped module's warning must replay:\n{warm_err}"
    );
}

fn snapshot_dist(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    collect(dir, dir, &mut out);
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn collect(base: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let path = e.path();
        if path.is_dir() {
            collect(base, &path, out);
        } else {
            let rel = path
                .strip_prefix(base)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            out.push((rel, std::fs::read(&path).unwrap()));
        }
    }
}

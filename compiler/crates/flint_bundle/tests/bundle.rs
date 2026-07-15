//! M9 bundler exit gates over the flagship `examples/app` (and the trivial
//! single-module `Showcase`/`App.Geo` bundles).
//!
//! Gates:
//! - (a) manifest structure: entry chunk + `App.Editor` async chunk (+ std),
//!   module→chunk assignments correct;
//! - (b) node LOADS the entry and the async `import(App.Editor)` chunk resolves
//!   through the loader and `mount`/`toolbar` are called (a tiny DOM stub);
//! - (c) tree-shaking: `toolbar`/`layout` are absent from the ENTRY chunk;
//! - (d) determinism: a double build is byte-identical;
//! - (e) `Showcase`/`App.Geo` single-module builds are trivial bundles
//!   (one chunk + std) that node loads.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;

use flint_base::Interner;
use flint_bundle::{build, BuildOptions, BuildOutput};
use flint_check::config::Entry;
use flint_check::{analyze, check_types, Config};
use serde_json::Value;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap()
}

fn roots() -> Vec<PathBuf> {
    vec![
        repo_root().join("examples"),
        repo_root().join("compiler/std"),
    ]
}

/// Build the flagship `examples/app` with the repo `flint.json`.
fn build_app(opts: &BuildOptions) -> BuildOutput {
    let cfg = Config::load(&repo_root().join("flint.json")).unwrap().0;
    let itn = Interner::new();
    let a = analyze(&cfg, &roots(), &itn);
    let ti = check_types(&a, &itn);
    build(&a, &ti, &cfg, &itn, opts)
}

/// Build a single-module entry (`Showcase`, `App.Geo`, …), optionally with an
/// absolute `publicPath` so the emitted chunk URLs resolve under `node`.
fn build_single(module: &str, public_dir: Option<&std::path::Path>) -> BuildOutput {
    let mut cfg = Config::load(&repo_root().join("flint.json")).unwrap().0;
    cfg.entries.clear();
    cfg.entries.insert(
        "main".to_string(),
        Entry {
            module: module.to_string(),
            env: None,
        },
    );
    cfg.splitting = None;
    if let Some(d) = public_dir {
        cfg.public_path = format!("{}/", d.display());
    }
    let itn = Interner::new();
    let a = analyze(&cfg, &roots(), &itn);
    let ti = check_types(&a, &itn);
    build(&a, &ti, &cfg, &itn, &BuildOptions::default())
}

fn manifest(out: &BuildOutput) -> Value {
    serde_json::from_str(&out.manifest).unwrap()
}

fn entry_file(out: &BuildOutput) -> String {
    out.files
        .keys()
        .find(|k| k.starts_with("main."))
        .cloned()
        .unwrap()
}

fn text(out: &BuildOutput, path: &str) -> String {
    String::from_utf8(out.files.get(path).unwrap().clone()).unwrap()
}

// ---- (a) manifest structure ------------------------------------------------

#[test]
fn app_manifest_structure() {
    let out = build_app(&BuildOptions::default());
    assert!(out.diags.is_empty(), "unexpected diags: {:?}", out.diags);
    let m = manifest(&out);

    // Two chunks: the `main` entry and the `App.Editor` async chunk (named
    // `editor` by the splitting group).
    let chunks = m["chunks"].as_object().unwrap();
    assert_eq!(chunks.len(), 2, "expected entry + async chunk: {m:#}");
    let entry_id = m["entries"]["main"].as_str().unwrap();
    assert_eq!(chunks[entry_id]["kind"], "entry");
    let async_id = chunks
        .iter()
        .find(|(_, c)| c["kind"] == "async")
        .map(|(id, _)| id.clone())
        .expect("an async chunk");

    // Module → chunk assignment: entry holds App.Main + App.Ui; the async chunk
    // holds the facade App.Editor + App.Editor.Mount; App.Editor.Api (type-only)
    // is dropped entirely.
    let modules = m["modules"].as_object().unwrap();
    assert_eq!(modules["App.Main"], Value::String(entry_id.into()));
    assert_eq!(modules["App.Ui"], Value::String(entry_id.into()));
    assert_eq!(modules["App.Editor"], Value::String(async_id.clone()));
    assert_eq!(modules["App.Editor.Mount"], Value::String(async_id.clone()));
    assert!(
        !modules.contains_key("App.Editor.Api"),
        "type-only module must be dropped: {m:#}"
    );

    // The async chunk is a dep of the entry, prefetch per the splitting group.
    let entry = &chunks[entry_id];
    assert!(entry["deps"]
        .as_array()
        .unwrap()
        .contains(&Value::String(async_id.clone())));
    assert_eq!(chunks[&async_id]["hints"]["prefetch"], true);

    // Entry surface + async facade surface.
    assert_eq!(
        entry["exports"],
        serde_json::json!(["openEditor", "showToolbar", "main"])
    );
    assert_eq!(
        chunks[&async_id]["exports"],
        serde_json::json!(["mount", "toolbar"])
    );

    // Per-chunk size report is present with the estimate mode.
    assert_eq!(m["sizeMode"], "estimate");
    for (_, c) in chunks {
        let sz = &c["size"];
        assert!(sz["decls"].as_u64().is_some());
        assert!(sz["rawBytes"].as_u64().unwrap() > 0);
        assert!(sz["gzipBytes"].as_u64().unwrap() > 0);
        assert_eq!(sz["mode"], "estimate");
    }

    // Sources carry the .flint paths; a companion-bearing chunk pairs them.
    let async_sources = chunks[&async_id]["sources"].as_array().unwrap();
    assert!(async_sources
        .iter()
        .any(|s| s.as_str() == Some("examples/app/Editor/Mount.flint")));
}

// ---- (c) tree-shaking ------------------------------------------------------

#[test]
fn tree_shaking_entry_excludes_toolbar_and_layout() {
    let out = build_app(&BuildOptions::default());
    let entry = text(&out, &entry_file(&out));
    // The `toolbar` *declaration* lives in the async chunk — it must NOT be
    // emitted into the entry chunk. (A `m.toolbar(root)` namespace access into
    // the async chunk is expected and is not the declaration.)
    assert!(
        !entry.contains("function toolbar"),
        "entry chunk leaked the `toolbar` declaration:\n{entry}"
    );
    // `layout` is a private, unreferenced helper — dropped everywhere.
    for (name, bytes) in &out.files {
        if name.ends_with(".js") {
            let t = String::from_utf8_lossy(bytes);
            assert!(
                !t.contains("function layout"),
                "dead private `layout` survived in {name}"
            );
        }
    }
    // The async chunk DOES keep mount + toolbar (both are used from Main).
    let async_file = out
        .files
        .keys()
        .find(|k| k.contains("editor"))
        .cloned()
        .unwrap();
    let async_src = text(&out, &async_file);
    assert!(async_src.contains("function mount"));
    assert!(async_src.contains("function toolbar"));
}

// ---- (d) determinism -------------------------------------------------------

#[test]
fn determinism_double_build_byte_identical() {
    let a = build_app(&BuildOptions::default());
    let b = build_app(&BuildOptions::default());
    let ka: BTreeMap<_, _> = a.files.iter().collect();
    let kb: BTreeMap<_, _> = b.files.iter().collect();
    assert_eq!(
        ka.keys().collect::<Vec<_>>(),
        kb.keys().collect::<Vec<_>>(),
        "file set differs between builds"
    );
    for (k, va) in &ka {
        assert_eq!(va, kb.get(k).unwrap(), "chunk {k} differs between builds");
    }
    assert_eq!(a.manifest, b.manifest, "manifest differs between builds");
}

// ---- (b) node loads the entry + async chunk, mount works -------------------

fn node_available() -> bool {
    Command::new("node")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn write_app_dist(dir: &std::path::Path) -> String {
    // Build with an absolute publicPath so the emitted `import(P)` URL resolves
    // on the local filesystem under node.
    let mut cfg = Config::load(&repo_root().join("flint.json")).unwrap().0;
    cfg.public_path = format!("{}/", dir.display());
    let itn = Interner::new();
    let a = analyze(&cfg, &roots(), &itn);
    let ti = check_types(&a, &itn);
    let out = build(&a, &ti, &cfg, &itn, &BuildOptions::default());
    let _ = std::fs::remove_dir_all(dir);
    out.write_dist(dir).unwrap();
    entry_file(&out)
}

#[test]
fn node_loads_entry_and_resolves_async_chunk() {
    if !node_available() {
        eprintln!("skipping node gate: node not available");
        return;
    }
    let dir = std::env::temp_dir().join(format!("flint-bundle-app-{}", std::process::id()));
    let entry = write_app_dist(&dir);
    // The driver stubs the browser `Dom` root (just an opaque object) and drives
    // Main's real flow: both split-loading paths must resolve through the loader.
    let driver = format!(
        r#"
import {{ openEditor, showToolbar }} from "./{entry}";
const root = {{}};                       // DOM stub (opaque to Flint)
const r1 = await openEditor(root, {{ id: 42, body: "hi" }});
const r2 = await showToolbar(root);
// A deliberately missing chunk exercises the typed-error channel.
import {{ __flintImport }} from "./runtime.js";
const bad = await __flintImport(() => import("./chunks/does-not-exist.js"), (ns) => ns, {{}});
console.log(JSON.stringify({{ r1: r1.tag, r2: r2.tag, bad: bad.tag, badErr: bad._0.tag }}));
"#
    );
    std::fs::write(dir.join("drive.mjs"), driver).unwrap();
    let out = Command::new("node")
        .arg(dir.join("drive.mjs"))
        .output()
        .expect("node run");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "node failed:\n{stdout}\n{stderr}");
    let v: Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(v["r1"], "Ok", "openEditor did not resolve the async chunk");
    assert_eq!(v["r2"], "Ok", "showToolbar did not resolve the async chunk");
    assert_eq!(v["bad"], "Err", "a missing chunk must be a typed Err");
    assert_eq!(v["badErr"], "Fetch", "missing chunk → ImportError::Fetch");
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- (e) trivial single-module bundles -------------------------------------

#[test]
fn single_module_showcase_is_trivial_bundle() {
    let out = build_single("Showcase", None);
    assert!(out.diags.is_empty());
    let m = manifest(&out);
    // Exactly one (entry) chunk, no async/shared chunks.
    let chunks = m["chunks"].as_object().unwrap();
    assert_eq!(chunks.len(), 1, "single module → one chunk: {m:#}");
    assert_eq!(chunks.values().next().unwrap()["kind"], "entry");
    // Std runtime is deployed under std/.
    assert!(out.files.keys().any(|k| k.starts_with("std/")));
}

#[test]
fn single_module_geo_bundles_with_companion() {
    if !node_available() {
        eprintln!("skipping node gate: node not available");
        return;
    }
    let dir = std::env::temp_dir().join(format!("flint-bundle-geo-{}", std::process::id()));
    let out = build_single("App.Geo", Some(&dir));
    let m = manifest(&out);
    assert_eq!(m["chunks"].as_object().unwrap().len(), 1);
    // The user FFI companion rides alongside the chunk.
    assert!(
        out.files.contains_key("geo.ffi.js"),
        "Geo companion must be deployed: {:?}",
        out.files.keys().collect::<Vec<_>>()
    );
    // node loads the entry (pure top level ⇒ binding only).
    let _ = std::fs::remove_dir_all(&dir);
    out.write_dist(&dir).unwrap();
    let entry = entry_file(&out);
    let status = Command::new("node")
        .arg("--input-type=module")
        .arg("-e")
        .arg(format!(
            "import('{}/{}').then(m => {{ if (typeof m.distanceMeters !== 'function') process.exit(3); }}, e => {{ console.error(e); process.exit(1); }})",
            dir.display(),
            entry
        ))
        .status()
        .expect("node run");
    assert!(status.success(), "Geo bundle failed to load under node");
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- E-CHUNK-CONFLICT ------------------------------------------------------

#[test]
fn conflicting_splitting_groups_error() {
    let mut cfg = Config::load(&repo_root().join("flint.json")).unwrap().0;
    // Two groups both claim App.Editor.Mount → E-CHUNK-CONFLICT.
    cfg.splitting = Some(serde_json::json!({
        "groups": {
            "a": { "modules": ["App.Editor.Mount"] },
            "b": { "modules": ["App.Editor.Mount"] }
        }
    }));
    let itn = Interner::new();
    let a = analyze(&cfg, &roots(), &itn);
    let ti = check_types(&a, &itn);
    let out = build(&a, &ti, &cfg, &itn, &BuildOptions::default());
    assert!(
        out.diags
            .iter()
            .any(|d| d.code.code_str() == "E-CHUNK-CONFLICT"),
        "expected E-CHUNK-CONFLICT, got {:?}",
        out.diags
            .iter()
            .map(|d| d.code.code_str())
            .collect::<Vec<_>>()
    );
}

// ---- accurate sizes (terser) ----------------------------------------------

#[test]
fn accurate_sizes_when_terser_available() {
    if !flint_bundle::size::terser_available() {
        eprintln!("skipping accurate-size gate: terser not available");
        return;
    }
    let out = build_app(&BuildOptions {
        accurate_sizes: true,
    });
    assert!(
        !out.sizes_downgraded,
        "terser was available but sizes downgraded"
    );
    let m = manifest(&out);
    assert_eq!(m["sizeMode"], "accurate");
    for (_, c) in m["chunks"].as_object().unwrap() {
        assert_eq!(c["size"]["mode"], "accurate");
    }
}

// ---- nested import(P) chains (hash-order blocker regression) ---------------

/// Build a throwaway project from `(relative path, source)` pairs. Returns the
/// build output and the project dir (which doubles as `publicPath` when
/// `absolute_public` is set, so chunk URLs resolve under node).
fn build_temp(
    files: &[(&str, &str)],
    entry_module: &str,
    tag: &str,
    absolute_public: bool,
) -> (BuildOutput, PathBuf) {
    let dir = std::env::temp_dir().join(format!("flint-bundle-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for (rel, src) in files {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, src).unwrap();
    }
    let mut cfg = Config::from_str(
        &format!(r#"{{"version":1,"entries":{{"main":{{"module":"{entry_module}"}}}}}}"#),
        dir.clone(),
    )
    .unwrap()
    .0;
    if absolute_public {
        cfg.public_path = format!("{}/dist/", dir.display());
    }
    let itn = Interner::new();
    let roots = vec![dir.clone(), repo_root().join("compiler/std")];
    let a = analyze(&cfg, &roots, &itn);
    assert!(
        a.errors().is_empty(),
        "temp project must check clean: {:?}",
        a.errors()
    );
    let ti = check_types(&a, &itn);
    assert!(
        ti.errors().next().is_none(),
        "temp project must type-check clean: {:?}",
        ti.errors().collect::<Vec<_>>()
    );
    (build(&a, &ti, &cfg, &itn, &BuildOptions::default()), dir)
}

fn run_node_json(dir: &std::path::Path, driver: &str) -> Value {
    std::fs::write(dir.join("drive.mjs"), driver).unwrap();
    let out = Command::new("node")
        .arg(dir.join("drive.mjs"))
        .output()
        .expect("node run");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "node failed:\n{stdout}\n{stderr}");
    serde_json::from_str(stdout.trim()).unwrap()
}

const NEST_MAIN: &str = r#"module Nest.Main

import Std.Import (ImportError)

export async function go() -> Result<String, ImportError> {
  let m = await import(Nest.Aaa)?
  let s = await m.hop()?
  Ok(s)
}
"#;

const NEST_AAA: &str = r#"module Nest.Aaa

import Std.Import (ImportError)

export async function hop() -> Result<String, ImportError> {
  let m = await import(Nest.Zzz)?
  Ok(m.leaf())
}
"#;

const NEST_ZZZ: &str = r#"module Nest.Zzz

export function leaf() -> String = "deep"
"#;

/// The reviewer's repro: a dyn-import SITE inside an async chunk (`Nest.Aaa`),
/// whose chunk name sorts BEFORE its target (`Nest.Zzz`) — under the old
/// entry-only hash ordering, Aaa hashed first and embedded a stale provisional
/// URL for Zzz (silent 404). Both hops must resolve under node. This also
/// exercises `await m.hop()` — an async member through a `Module<P>` view —
/// awaited exactly once (the double-invoke fix).
#[test]
fn nested_dynamic_import_chain_resolves_under_node() {
    if !node_available() {
        eprintln!("skipping node gate: node not available");
        return;
    }
    let (out, dir) = build_temp(
        &[
            ("Main.flint", NEST_MAIN),
            ("Nest/Aaa.flint", NEST_AAA),
            ("Nest/Zzz.flint", NEST_ZZZ),
        ],
        "Nest.Main",
        "nest2",
        true,
    );
    assert!(out.diags.is_empty(), "unexpected diags: {:?}", out.diags);
    let m = manifest(&out);
    assert_eq!(
        m["chunks"].as_object().unwrap().len(),
        3,
        "entry + two async chunks: {m:#}"
    );
    // The Aaa chunk must embed Zzz's FINAL hashed filename, not a provisional.
    let zzz_file = m["chunks"][m["modules"]["Nest.Zzz"].as_str().unwrap()]["file"]
        .as_str()
        .unwrap()
        .to_string();
    let aaa_file = m["chunks"][m["modules"]["Nest.Aaa"].as_str().unwrap()]["file"]
        .as_str()
        .unwrap()
        .to_string();
    let aaa_src = text(&out, &aaa_file);
    assert!(
        aaa_src.contains(&zzz_file),
        "Aaa chunk must embed Zzz's hashed filename `{zzz_file}`:\n{aaa_src}"
    );
    assert!(
        !aaa_src.contains(".0.js"),
        "stale provisional URL leaked into the Aaa chunk:\n{aaa_src}"
    );
    // Run both hops.
    let dist = dir.join("dist");
    out.write_dist(&dist).unwrap();
    let entry = entry_file(&out);
    let v = run_node_json(
        &dist,
        &format!(
            r#"import {{ go }} from "./{entry}";
const r = await go();
console.log(JSON.stringify(r));"#
        ),
    );
    assert_eq!(v["tag"], "Ok", "nested chain failed: {v}");
    assert_eq!(v["_0"], "deep", "wrong value through the chain: {v}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Three async hops: Main -> Aaa -> Mmm -> Zzz.
#[test]
fn three_level_dynamic_chain_resolves_under_node() {
    if !node_available() {
        eprintln!("skipping node gate: node not available");
        return;
    }
    let aaa = r#"module Nest.Aaa

import Std.Import (ImportError)

export async function hop() -> Result<String, ImportError> {
  let m = await import(Nest.Mmm)?
  let s = await m.mid()?
  Ok(s)
}
"#;
    let mmm = r#"module Nest.Mmm

import Std.Import (ImportError)

export async function mid() -> Result<String, ImportError> {
  let m = await import(Nest.Zzz)?
  Ok(m.leaf())
}
"#;
    let (out, dir) = build_temp(
        &[
            ("Main.flint", NEST_MAIN),
            ("Nest/Aaa.flint", aaa),
            ("Nest/Mmm.flint", mmm),
            ("Nest/Zzz.flint", NEST_ZZZ),
        ],
        "Nest.Main",
        "nest3",
        true,
    );
    assert!(out.diags.is_empty(), "unexpected diags: {:?}", out.diags);
    assert_eq!(manifest(&out)["chunks"].as_object().unwrap().len(), 4);
    let dist = dir.join("dist");
    out.write_dist(&dist).unwrap();
    let entry = entry_file(&out);
    let v = run_node_json(
        &dist,
        &format!(
            r#"import {{ go }} from "./{entry}";
console.log(JSON.stringify(await go()));"#
        ),
    );
    assert_eq!(v["tag"], "Ok");
    assert_eq!(v["_0"], "deep");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Mutual `import(P)` between two chunks has no hash fixed point — REJECTED
/// with `E-CHUNK-CONFLICT` (the decided policy), never a silently-stale URL.
#[test]
fn mutual_dynamic_import_cycle_rejected() {
    let main = r#"module Nest.Main

import Std.Import (ImportError)

export async function go() -> Result<Unit, ImportError> {
  let m = await import(Nest.Ppp)?
  let _ = m.ping()
  Ok(())
}
"#;
    let ppp = r#"module Nest.Ppp

import Std.Import (ImportError)

export function ping() -> String = "p"

export async function toQ() -> Result<Unit, ImportError> {
  let m = await import(Nest.Qqq)?
  let _ = m.pong()
  Ok(())
}
"#;
    let qqq = r#"module Nest.Qqq

import Std.Import (ImportError)

export function pong() -> String = "q"

export async function toP() -> Result<Unit, ImportError> {
  let m = await import(Nest.Ppp)?
  let _ = m.ping()
  Ok(())
}
"#;
    let (out, dir) = build_temp(
        &[
            ("Main.flint", main),
            ("Nest/Ppp.flint", ppp),
            ("Nest/Qqq.flint", qqq),
        ],
        "Nest.Main",
        "nestcycle",
        false,
    );
    assert!(
        out.diags
            .iter()
            .any(|d| d.code.code_str() == "E-CHUNK-CONFLICT" && d.message.contains("cycle")),
        "expected a chunk-cycle E-CHUNK-CONFLICT, got {:?}",
        out.diags
            .iter()
            .map(|d| (d.code.code_str(), d.message.clone()))
            .collect::<Vec<_>>()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- cross-module bounded-generic trait dispatch ----------------------------

/// Trait declared+implemented in module A, bounded-generic fn in module B,
/// called from entry C: the body must dispatch through the threaded dictionary
/// (`$Show.show(v)`), C must import the `Show_Point` dictionary from A (impl
/// visibility is derived from the exported trait/head), and the whole chain
/// must run under node. A's `.fli` must carry the coherence row so the
/// interface path resolves the instance too.
#[test]
fn cross_module_trait_dispatch_runs_under_node() {
    if !node_available() {
        eprintln!("skipping node gate: node not available");
        return;
    }
    let a_src = r#"module Xm.A

export trait Show<T> { function show(self: T) -> String }

export type Point = { export x: Int }

impl Show<Point> {
  function show(self: Point) -> String = `P${intToString(self.x)}`
}
"#;
    let b_src = r#"module Xm.B

import Xm.A (Show)

export function describe<T: Show>(v: T) -> String = show(v)
"#;
    let c_src = r#"module Xm.C

import Xm.A (Point)
import Xm.B (describe)

export function run() -> String = describe(Point { x: 7 })
"#;
    let (out, dir) = build_temp(
        &[("A.flint", a_src), ("B.flint", b_src), ("C.flint", c_src)],
        "Xm.C",
        "xmod",
        true,
    );
    assert!(out.diags.is_empty(), "unexpected diags: {:?}", out.diags);
    let entry = entry_file(&out);
    let entry_src = text(&out, &entry);
    assert!(
        entry_src.contains("$Show.show(v)"),
        "bounded-generic body must dispatch through the threaded dictionary:\n{entry_src}"
    );
    let dist = dir.join("dist");
    out.write_dist(&dist).unwrap();
    let v = run_node_json(
        &dist,
        &format!(
            r#"import {{ run }} from "./{entry}";
console.log(JSON.stringify({{ v: run() }}));"#
        ),
    );
    assert_eq!(v["v"], "P7", "cross-module dispatch produced wrong value");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The `.fli` interface of the impl's home module carries the coherence row —
/// what the incremental (interface-consuming) path resolves the instance from.
#[test]
fn cross_module_impl_coherence_row_in_fli() {
    let a_src = r#"module Xm.A

export trait Show<T> { function show(self: T) -> String }

export type Point = { export x: Int }

impl Show<Point> {
  function show(self: Point) -> String = `P${intToString(self.x)}`
}
"#;
    let dir = std::env::temp_dir().join(format!("flint-bundle-fli-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("A.flint"), a_src).unwrap();
    let cfg = Config::from_str(
        r#"{"version":1,"entries":{"main":{"module":"Xm.A"}}}"#,
        dir.clone(),
    )
    .unwrap()
    .0;
    let itn = Interner::new();
    let roots = vec![dir.clone(), repo_root().join("compiler/std")];
    let a = analyze(&cfg, &roots, &itn);
    let fli = a.interfaces.get("Xm.A").expect("Xm.A must derive a .fli");
    assert!(
        fli.contains("Show") && fli.contains("Point"),
        "Xm.A.fli must carry the (Show, Point) coherence row:\n{fli}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- config diagnostics ------------------------------------------------------

/// A `splitting.groups` entry naming a module that matches nothing warns
/// (`W-CHUNK-GROUP-UNKNOWN`), with a did-you-mean when a near-miss exists.
#[test]
fn unknown_group_module_warns_with_suggestion() {
    let mut cfg = Config::load(&repo_root().join("flint.json")).unwrap().0;
    cfg.splitting = Some(serde_json::json!({
        "groups": { "g": { "modules": ["App.Editro"] } }
    }));
    let itn = Interner::new();
    let a = analyze(&cfg, &roots(), &itn);
    let ti = check_types(&a, &itn);
    let out = build(&a, &ti, &cfg, &itn, &BuildOptions::default());
    let w = out
        .diags
        .iter()
        .find(|d| d.code.code_str() == "W-CHUNK-GROUP-UNKNOWN")
        .unwrap_or_else(|| {
            panic!(
                "expected W-CHUNK-GROUP-UNKNOWN, got {:?}",
                out.diags
                    .iter()
                    .map(|d| d.code.code_str())
                    .collect::<Vec<_>>()
            )
        });
    assert!(w.message.contains("App.Editro"), "{}", w.message);
    let rendered = format!("{w:?}");
    assert!(
        rendered.contains("App.Editor"),
        "expected a did-you-mean suggestion naming App.Editor: {rendered}"
    );
}

/// `E-CHUNK-CONFLICT` anchors into the on-disk `flint.json`: the diagnostic
/// span selects the offending module string.
#[test]
fn chunk_conflict_span_anchors_into_flint_json() {
    let dir = std::env::temp_dir().join(format!("flint-bundle-anchor-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("Main.flint"),
        "module An.Main\n\nexport function main() -> Effect<Unit> {\n  println(\"hi\")\n}\n",
    )
    .unwrap();
    let config_text = r#"{
  "version": 1,
  "entries": { "main": { "module": "An.Main" } },
  "splitting": {
    "groups": {
      "a": { "modules": ["An.Main"] },
      "b": { "modules": ["An.Main"] }
    }
  }
}
"#;
    std::fs::write(dir.join("flint.json"), config_text).unwrap();
    let cfg = Config::load(&dir.join("flint.json")).unwrap().0;
    let itn = Interner::new();
    let roots = vec![dir.clone(), repo_root().join("compiler/std")];
    let a = analyze(&cfg, &roots, &itn);
    let ti = check_types(&a, &itn);
    let out = build(&a, &ti, &cfg, &itn, &BuildOptions::default());
    let d = out
        .diags
        .iter()
        .find(|d| d.code.code_str() == "E-CHUNK-CONFLICT")
        .expect("conflict diagnostic");
    let (_, text) = out.config_source.as_ref().expect("config source captured");
    let span = d.primary;
    let selected = &text[span.start as usize..span.end as usize];
    assert_eq!(
        selected, "\"An.Main\"",
        "span must select the offending module string"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

//! The incremental, two-wave parallel driver behind `devtype check` / `devtype build`.
//!
//! ## Waves (`compiler/ARCHITECTURE.md` §Parallelism)
//!
//! - **Wave 1 (rayon, embarrassingly parallel):** every file's source hash and
//!   every companion's [`fingerprint`](crate::companion::fingerprint) are
//!   computed in parallel — no cross-module dependencies exist at this stage.
//! - **Wave 2 (Kahn, import-DAG order):** modules are processed in topological
//!   layers (in-degree over the discovered import graph, each layer fanned out
//!   with rayon work-stealing). Each module task computes the spec cache key
//!   `blake3(compiler ⧺ source ⧺ sorted direct-import .dti hashes ⧺ ffiFingerprint)`
//!   and decides **cache hit vs rebuild** by probing the content-addressed store.
//! - **Wave 3 (build only):** bundling, single-threaded (`devtype_bundle`).
//!
//! ## What a "cache hit" skips — honestly, per path
//!
//! `analyze` (parse + resolve + interface derivation) **always runs** over the
//! whole project: discovery must see every file and resolution is a
//! whole-program pass by design. On top of that:
//!
//! - **`check` path:** a cache-hit module's **body checks are skipped**
//!   ([`devtype_check::check_types_with_skip`]) and its cached rendered
//!   diagnostics are replayed; signature lowering / kinds / coherence still run
//!   whole-program (they build the shared tables and are cheap relative to
//!   bodies). Its JS is not re-emitted (misses only). When *every* module hits
//!   and the diagnostics cache matches, the whole check+render is replayed —
//!   only parse/resolve re-run.
//! - **`build` path:** bodies are re-checked for **all** modules — the bundler
//!   consumes whole-program typed HIR (the refs sidecar + tree-shake), which a
//!   skipped body does not produce — but a cache-hit module's **JS is reused**
//!   from the object store instead of re-emitted.
//!
//! Skipping body checks for hit modules is sound because checking is
//! per-declaration: a body's verdict depends only on its module's source and
//! its direct imports' *interfaces* — exactly the cache-key inputs. Running
//! signature lowering itself on the miss-subset only (feeding hit modules'
//! interfaces from cached `.dti` instead of their ASTs) needs an
//! interface-driven checker front end and is deferred; see the M10 report.
//!
//! The load-bearing propagation guarantee ("stops at the first byte-identical
//! `.dti`") is enforced by the cache-key recipe: a body edit leaves every
//! dependent's key unchanged, so they hit.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use rayon::prelude::*;

use devtype_base::Interner;
use devtype_check::{
    analyze, check_types, check_types_with_skip, verify_foreign_sourced, Analysis, Config,
    ModuleId, TypeInfo,
};
use devtype_syntax::ast::{DeclKind, PathSeg};
use devtype_types::interface_hash;

use crate::cache::{Cache, CachedDiag, DiagCache, IndexRec, Object, BUILD_ID};
use crate::companion;
use crate::render::{self, DiagEntry};

/// Why a module was rebuilt (attributed from the previous run's inputs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reason {
    /// No previous cache entry existed for this module.
    FirstBuild,
    /// The module's own source bytes changed.
    SourceChanged,
    /// A direct import's `.dti` interface changed (the listed modules).
    ImportInterfaceChanged(Vec<String>),
    /// The FFI companion's shape fingerprint changed.
    CompanionChanged,
    /// The inputs are unchanged (same cache key) but the on-disk object was
    /// missing or corrupt — rebuilt to self-heal the store.
    CacheObjectMissing,
    /// The key changed for another reason (compiler/config inputs).
    InputsChanged,
}

/// What a cache hit actually skipped on this run (explain-rebuild honesty:
/// the label states what happened, not just that the key matched).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitDetail {
    /// `check` path: the module's body checks were skipped and its cached
    /// diagnostics replayed (signatures still re-lowered whole-program).
    BodyCheckSkipped,
    /// `check` path, whole-run replay: nothing was checked at all — only
    /// parse/resolve (`analyze`) re-ran.
    RunReplayed,
    /// `build` path: the module's JS was reused from the store; its body was
    /// re-checked because bundling consumes whole-program typed HIR.
    JsReused,
}

impl HitDetail {
    pub fn describe(self) -> &'static str {
        match self {
            HitDetail::BodyCheckSkipped => "body check skipped; diagnostics replayed",
            HitDetail::RunReplayed => "run replayed; parse/resolve only",
            HitDetail::JsReused => "JS reused; body re-checked for bundling",
        }
    }
}

/// A module's rebuild/hit status for one run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    CacheHit(HitDetail),
    Rebuilt(Reason),
}

/// Per-module outcome, reported by `explain-rebuild`.
#[derive(Debug, Clone)]
pub struct ModuleOutcome {
    pub path: String,
    pub status: Status,
}

/// Driver knobs.
#[derive(Debug, Clone, Default)]
pub struct Options {
    pub accurate_sizes: bool,
}

/// The result of a `check` (and the front half of `build`).
pub struct CheckResult {
    /// Per-module outcomes, sorted by module path.
    pub outcomes: Vec<ModuleOutcome>,
    /// The rendered diagnostics block (deterministic order).
    pub rendered_diags: String,
    pub error_count: usize,
    pub warning_count: usize,
    /// Whether the whole run's check+render was replayed from cache
    /// (parse/resolve — `analyze` — always run regardless).
    pub served_from_cache: bool,
}

/// A fatal driver error (config load / project layout).
#[derive(Debug)]
pub enum DriverError {
    Config(String),
    NoProject(String),
}

impl std::fmt::Display for DriverError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DriverError::Config(m) => write!(f, "{m}"),
            DriverError::NoProject(m) => write!(f, "{m}"),
        }
    }
}

/// Locate and load `devtype.json` for a project path (a directory containing it,
/// or the file itself). Returns the config and its on-disk path.
pub fn load_project(path: &Path) -> Result<(Config, PathBuf), DriverError> {
    let config_path = if path.is_file() {
        path.to_path_buf()
    } else {
        path.join("devtype.json")
    };
    if !config_path.exists() {
        return Err(DriverError::NoProject(format!(
            "no devtype.json found at {}",
            config_path.display()
        )));
    }
    let (cfg, _warnings) =
        Config::load(&config_path).map_err(|e| DriverError::Config(e.to_string()))?;
    Ok((cfg, config_path))
}

/// The discovery roots: every existing alias-target directory (dedup, sorted).
pub fn roots_of(cfg: &Config) -> Vec<PathBuf> {
    let mut set: BTreeSet<PathBuf> = BTreeSet::new();
    for dir in cfg.aliases.values() {
        if dir.exists() {
            set.insert(dir.clone());
        }
    }
    set.into_iter().collect()
}

/// One module's freshly-computed cache inputs (wave-2 output).
struct ModuleKey {
    path: String,
    key: String,
    source_hash: String,
    tei_hash: String,
    tei_text: String,
    import_tei_hashes: BTreeMap<String, String>,
    companion_fp: Option<String>,
}

/// Per-module hit/miss decision plus the cached objects backing the hits.
struct HitState {
    /// Index-aligned with `keys`: `Some(object)` iff the module is a hit.
    hit_objs: Vec<Option<Object>>,
}

impl HitState {
    fn probe(keys: &[ModuleKey], cache: &Cache) -> HitState {
        HitState {
            hit_objs: keys.iter().map(|k| cache.read_object(&k.key)).collect(),
        }
    }

    fn is_hit(&self, i: usize) -> bool {
        self.hit_objs[i].is_some()
    }

    fn all_hit(&self) -> bool {
        self.hit_objs.iter().all(|o| o.is_some())
    }
}

fn outcomes_of(
    keys: &[ModuleKey],
    hits: &HitState,
    cache: &Cache,
    detail: HitDetail,
) -> Vec<ModuleOutcome> {
    let mut outcomes: Vec<ModuleOutcome> = keys
        .iter()
        .enumerate()
        .map(|(i, k)| ModuleOutcome {
            path: k.path.clone(),
            status: if hits.is_hit(i) {
                Status::CacheHit(detail)
            } else {
                Status::Rebuilt(attribute_reason(k, cache))
            },
        })
        .collect();
    outcomes.sort_by(|a, b| a.path.cmp(&b.path));
    outcomes
}

fn elevate_of(cfg: &Config) -> bool {
    matches!(
        cfg.ffi_config.extra_exports,
        devtype_check::config::ExtraExportsMode::Error
    )
}

/// Run the incremental `check`. `project_root` is where `.devtype-cache/` lives.
pub fn run_check(cfg: &Config, project_root: &Path, _opts: &Options) -> CheckResult {
    let interner = Interner::new();
    let roots = roots_of(cfg);
    let analysis = analyze(cfg, &roots, &interner);

    let keys = compute_keys(&analysis, cfg, &interner);
    let cache = Cache::open(project_root);
    let hits = HitState::probe(&keys, &cache);
    let combined = combined_key(&keys, cfg);

    // Fast path: nothing changed and the previous run's render is cached —
    // replay it. `analyze` (parse + resolve + interface derivation) has already
    // re-run above — it always does; what is skipped here is the type/body
    // checker, companion verification, and rendering.
    if hits.all_hit() {
        if let Some(dc) = cache.prev_diags() {
            if dc.combined_key == combined {
                return CheckResult {
                    outcomes: outcomes_of(&keys, &hits, &cache, HitDetail::RunReplayed),
                    rendered_diags: dc.rendered.clone(),
                    error_count: dc.error_count,
                    warning_count: dc.warning_count,
                    served_from_cache: true,
                };
            }
        }
    }

    let outcomes = outcomes_of(&keys, &hits, &cache, HitDetail::BodyCheckSkipped);

    // Check with cache-hit modules' BODY checks skipped (their verdicts are
    // unchanged by construction — the cache key covers every input body
    // checking reads). Signature lowering / coherence still run whole-program.
    let skip: BTreeSet<ModuleId> = (0..keys.len())
        .filter(|&i| hits.is_hit(i))
        .map(|i| ModuleId(i as u32))
        .collect();
    let elevate = elevate_of(cfg);
    let ti = check_types_with_skip(&analysis, &interner, &skip);
    let (ffi_diags, companion_sources) = verify_foreign_sourced(
        &analysis.graph,
        cfg,
        &interner,
        analysis.graph.files.len() as u32,
    );

    // Fresh diagnostics (resolve + slice-A + checked bodies + FFI) render now;
    // skipped modules' body diagnostics replay from their cached objects.
    let mut diags = analysis.all_diags();
    diags.extend(ti.diags.iter().cloned());
    diags.extend(ffi_diags);
    let sources = render::build_source_map(&analysis, project_root, &companion_sources);
    let mut entries = render::render_entries(&diags, &sources, elevate);
    for obj in hits.hit_objs.iter().flatten() {
        entries.extend(obj.body_diags.iter().map(entry_of_cached));
    }
    let (rendered, error_count, warning_count) = render::assemble(entries);

    // Emit JS for the MISS modules only (hits' JS is already in the store);
    // only on a clean run — codegen consumes a well-typed HIR.
    let mut js: BTreeMap<String, String> = BTreeMap::new();
    if error_count == 0 {
        for (i, k) in keys.iter().enumerate() {
            if !hits.is_hit(i) {
                js.insert(
                    k.path.clone(),
                    devtype_codegen::emit_module(&analysis, &ti, &interner, ModuleId(i as u32)),
                );
            }
        }
    }

    write_cache(
        &cache,
        &keys,
        &hits,
        &js,
        &body_diags_by_module(&ti, &sources, elevate),
        Some(DiagCache {
            combined_key: combined,
            rendered: rendered.clone(),
            error_count,
            warning_count,
        }),
    );

    CheckResult {
        outcomes,
        rendered_diags: rendered,
        error_count,
        warning_count,
        served_from_cache: false,
    }
}

/// Run the full front half returning the checked artifacts too, for `build`.
pub struct BuildFront {
    pub analysis: Analysis,
    pub ti: TypeInfo,
    pub interner: Interner,
    pub check: CheckResult,
    /// Per-module emitted JS: cache-hit modules reuse the store's blob, misses
    /// are emitted fresh. Empty when the check failed (nothing to bundle).
    pub js: BTreeMap<String, String>,
}

/// Front half of `build`: analyze + full check + verify + JS assembly.
///
/// Bodies are re-checked for every module here — the bundler consumes
/// whole-program typed HIR (refs sidecar + tree-shake), which skipped bodies
/// do not produce — but cache-hit modules' **JS is reused** from the object
/// store instead of re-emitted (misses emit fresh, and both refresh the store).
pub fn run_build_front(cfg: &Config, project_root: &Path, _opts: &Options) -> BuildFront {
    let interner = Interner::new();
    let roots = roots_of(cfg);
    let analysis = analyze(cfg, &roots, &interner);

    let keys = compute_keys(&analysis, cfg, &interner);
    let cache = Cache::open(project_root);
    let hits = HitState::probe(&keys, &cache);
    let outcomes = outcomes_of(&keys, &hits, &cache, HitDetail::JsReused);

    let elevate = elevate_of(cfg);
    let ti = check_types(&analysis, &interner);
    let (ffi_diags, companion_sources) = verify_foreign_sourced(
        &analysis.graph,
        cfg,
        &interner,
        analysis.graph.files.len() as u32,
    );

    let mut diags = analysis.all_diags();
    diags.extend(ti.diags.iter().cloned());
    diags.extend(ffi_diags);
    let sources = render::build_source_map(&analysis, project_root, &companion_sources);
    let (rendered, error_count, warning_count) =
        render::assemble(render::render_entries(&diags, &sources, elevate));

    // Assemble the project JS: reuse the store's blob for hits, emit misses.
    let mut js: BTreeMap<String, String> = BTreeMap::new();
    if error_count == 0 {
        for (i, k) in keys.iter().enumerate() {
            let cached = hits.hit_objs[i].as_ref().and_then(|o| o.js.clone());
            let code = match cached {
                Some(code) => code,
                // Miss — or a hit whose blob was produced by an error run and
                // carries no JS: emit fresh (the full HIR is available here).
                None => devtype_codegen::emit_module(&analysis, &ti, &interner, ModuleId(i as u32)),
            };
            js.insert(k.path.clone(), code);
        }
    }

    write_cache(
        &cache,
        &keys,
        &hits,
        &js,
        &body_diags_by_module(&ti, &sources, elevate),
        Some(DiagCache {
            combined_key: combined_key(&keys, cfg),
            rendered: rendered.clone(),
            error_count,
            warning_count,
        }),
    );

    BuildFront {
        analysis,
        ti,
        interner,
        check: CheckResult {
            outcomes,
            rendered_diags: rendered,
            error_count,
            warning_count,
            served_from_cache: false,
        },
        js,
    }
}

/// Convert a cached rendered diagnostic back into a merge-sortable entry.
fn entry_of_cached(c: &CachedDiag) -> DiagEntry {
    DiagEntry {
        path: c.path.clone(),
        start: c.start,
        end: c.end,
        code: c.code.clone(),
        severity: c.severity.clone(),
        rendered: c.rendered.clone(),
    }
}

/// Render each checked module's body diagnostics individually, grouped by
/// module, for caching in the object store.
fn body_diags_by_module(
    ti: &TypeInfo,
    sources: &devtype_base::SourceMap,
    elevate: bool,
) -> BTreeMap<ModuleId, Vec<CachedDiag>> {
    let mut out: BTreeMap<ModuleId, Vec<CachedDiag>> = BTreeMap::new();
    for (mid, d) in &ti.body_diags {
        let entry = render::render_entries(std::slice::from_ref(d), sources, elevate)
            .pop()
            .expect("one diagnostic renders to one entry");
        out.entry(*mid).or_default().push(CachedDiag {
            path: entry.path,
            start: entry.start,
            end: entry.end,
            code: entry.code,
            severity: entry.severity,
            rendered: entry.rendered,
        });
    }
    out
}

// ---------------------------------------------------------------------------
// Wave 1 + Wave 2: cache-key computation
// ---------------------------------------------------------------------------

/// Compute every module's cache key. Wave 1 hashes sources + companion
/// fingerprints in parallel; wave 2 walks the import DAG in Kahn layers,
/// computing each module's key from its direct imports' `.dti` hashes.
fn compute_keys(analysis: &Analysis, cfg: &Config, interner: &Interner) -> Vec<ModuleKey> {
    let graph = &analysis.graph;
    let n = graph.modules.len();

    // --- Wave 1a: per-file source hashes (parallel). ------------------------
    let file_hashes: Vec<String> = graph
        .files
        .par_iter()
        .map(|pf| crate::cache::hash_bytes(pf.src.as_bytes()))
        .collect();

    // Per-module `.dti` text + hash (pure projection already derived by analyze).
    let tei_text: Vec<String> = (0..n)
        .map(|i| {
            let path = &graph.modules[i].path;
            analysis.interfaces.get(path).cloned().unwrap_or_default()
        })
        .collect();
    let tei_hash: Vec<String> = tei_text.par_iter().map(|t| interface_hash(t)).collect();

    // --- Wave 1b: companion fingerprints (parallel over file primaries). ----
    let companion_fp: Vec<Option<String>> = (0..n)
        .into_par_iter()
        .map(|i| {
            let m = &graph.modules[i];
            if m.is_block {
                return None;
            }
            let devtype_path = &graph.files[m.file].path;
            companion::fingerprint(devtype_path, cfg, &m.path)
        })
        .collect();

    // Direct import module paths per module (restricted to discovered modules).
    let discovered: BTreeSet<&str> = graph.modules.iter().map(|m| m.path.as_str()).collect();
    let direct_imports: Vec<Vec<String>> = (0..n)
        .map(|i| direct_imports_of(analysis, interner, i, &discovered))
        .collect();

    // path → index, for the Kahn walk and .dti-hash lookups.
    let index_of: BTreeMap<&str, usize> = graph
        .modules
        .iter()
        .enumerate()
        .map(|(i, m)| (m.path.as_str(), i))
        .collect();

    // --- Wave 2: Kahn layers over the import DAG (parallel per layer). ------
    // In-degree = number of direct imports that are discovered modules; a module
    // is ready once all such imports have been processed. Cache keys only read
    // the imports' `.dti` hashes (already available), so any topological order is
    // correct — the DAG schedule is the faithful M10 wave-2 structure.
    let in_degree: Vec<AtomicUsize> = (0..n)
        .map(|i| AtomicUsize::new(direct_imports[i].len()))
        .collect();
    // dependents[i] = modules that import module i.
    let mut dependents: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (i, imps) in direct_imports.iter().enumerate() {
        for imp in imps {
            if let Some(&j) = index_of.get(imp.as_str()) {
                dependents[j].push(i);
            }
        }
    }

    let keys: Mutex<BTreeMap<usize, ModuleKey>> = Mutex::new(BTreeMap::new());
    let mut ready: Vec<usize> = (0..n)
        .filter(|&i| in_degree[i].load(Ordering::Relaxed) == 0)
        .collect();

    while !ready.is_empty() {
        // Process this topological layer with rayon work-stealing.
        let next: Vec<usize> = ready
            .par_iter()
            .flat_map(|&i| {
                let mk = build_key(
                    crate::cache::BUILD_ID,
                    &graph.modules[i].path,
                    &file_hashes[graph.modules[i].file],
                    &tei_hash[i],
                    &tei_text[i],
                    &direct_imports[i],
                    &index_of,
                    &tei_hash,
                    &companion_fp[i],
                );
                keys.lock().unwrap().insert(i, mk);
                // Release dependents whose in-degree hits zero.
                let mut freed = Vec::new();
                for &d in &dependents[i] {
                    if in_degree[d].fetch_sub(1, Ordering::AcqRel) == 1 {
                        freed.push(d);
                    }
                }
                freed
            })
            .collect();
        ready = next;
    }

    // If a cycle prevented some modules from becoming ready, process the rest
    // (their keys still only read already-computed `.dti` hashes).
    let done: BTreeSet<usize> = keys.lock().unwrap().keys().copied().collect();
    for i in 0..n {
        if !done.contains(&i) {
            let mk = build_key(
                crate::cache::BUILD_ID,
                &graph.modules[i].path,
                &file_hashes[graph.modules[i].file],
                &tei_hash[i],
                &tei_text[i],
                &direct_imports[i],
                &index_of,
                &tei_hash,
                &companion_fp[i],
            );
            keys.lock().unwrap().insert(i, mk);
        }
    }

    let mut map = keys.into_inner().unwrap();
    (0..n).map(|i| map.remove(&i).unwrap()).collect()
}

/// Compute one module's cache key per the spec formula. `build_id` is the
/// compiler's build identity ([`crate::cache::BUILD_ID`] in production; a
/// parameter so tests can prove key separation between builds): folding it in
/// guarantees a rebuilt compiler never HITs on a previous build's artifacts.
#[allow(clippy::too_many_arguments)]
fn build_key(
    build_id: &str,
    path: &str,
    source_hash: &str,
    tei_hash: &str,
    tei_text: &str,
    direct_imports: &[String],
    index_of: &BTreeMap<&str, usize>,
    all_tei_hash: &[String],
    companion_fp: &Option<String>,
) -> ModuleKey {
    let mut import_tei_hashes: BTreeMap<String, String> = BTreeMap::new();
    for imp in direct_imports {
        if let Some(&j) = index_of.get(imp.as_str()) {
            import_tei_hashes.insert(imp.clone(), all_tei_hash[j].clone());
        }
    }

    let mut h = blake3::Hasher::new();
    h.update(b"devtype-cache-key-v");
    h.update(&crate::cache::CACHE_FORMAT_VERSION.to_le_bytes());
    h.update(build_id.as_bytes());
    h.update(b"\0src\0");
    h.update(source_hash.as_bytes());
    // Sorted (BTreeMap iterates sorted) direct-import .dti hashes.
    h.update(b"\0imports\0");
    for (imp, hash) in &import_tei_hashes {
        h.update(imp.as_bytes());
        h.update(b"=");
        h.update(hash.as_bytes());
        h.update(b"\0");
    }
    if let Some(fp) = companion_fp {
        h.update(b"\0ffi\0");
        h.update(fp.as_bytes());
    }
    let key = h.finalize().to_hex().to_string();

    ModuleKey {
        path: path.to_string(),
        key,
        source_hash: source_hash.to_string(),
        tei_hash: tei_hash.to_string(),
        tei_text: tei_text.to_string(),
        import_tei_hashes,
        companion_fp: companion_fp.clone(),
    }
}

/// The direct import module paths of module `i` (static `import` headers plus
/// `export … from` re-export sources), restricted to discovered modules. Blocks
/// see their file's imports lexically.
fn direct_imports_of(
    analysis: &Analysis,
    interner: &Interner,
    i: usize,
    discovered: &BTreeSet<&str>,
) -> Vec<String> {
    let graph = &analysis.graph;
    let m = &graph.modules[i];
    let file = graph.file_of(devtype_check::ModuleId(i as u32));
    let ast = graph.ast_of(devtype_check::ModuleId(i as u32));
    let interner_join = |segs: &[PathSeg]| {
        segs.iter()
            .map(|s| interner.resolve(s.name).to_string())
            .collect::<Vec<_>>()
            .join(".")
    };

    let mut out: BTreeSet<String> = BTreeSet::new();
    for imp in &file.imports {
        let p = interner_join(&imp.path);
        if discovered.contains(p.as_str()) && p != m.path {
            out.insert(p);
        }
    }
    // Re-export `from` sources declared in this module's decls.
    for &did in &m.decls {
        if let DeclKind::ReExport(re) = &ast.decl(did).kind {
            if let Some(from) = &re.from {
                let p = interner_join(from);
                if discovered.contains(p.as_str()) && p != m.path {
                    out.insert(p);
                }
            }
        }
    }
    out.into_iter().collect()
}

// ---------------------------------------------------------------------------
// Reason attribution + cache writing
// ---------------------------------------------------------------------------

/// Attribute a rebuild reason by comparing a module's fresh inputs against the
/// previous run's recorded inputs.
fn attribute_reason(k: &ModuleKey, cache: &Cache) -> Reason {
    let Some(prev) = cache.prev_rec(&k.path) else {
        return Reason::FirstBuild;
    };
    // Same key as last run means NO input changed — the object blob itself is
    // missing or corrupt (deleted, truncated, torn). Rebuild to self-heal.
    if prev.key == k.key {
        return Reason::CacheObjectMissing;
    }
    if prev.source_hash != k.source_hash {
        return Reason::SourceChanged;
    }
    let mut changed_imports: Vec<String> = Vec::new();
    for (imp, hash) in &k.import_tei_hashes {
        if prev.import_tei_hashes.get(imp) != Some(hash) {
            changed_imports.push(imp.clone());
        }
    }
    // An import that disappeared also changes the interface set.
    for imp in prev.import_tei_hashes.keys() {
        if !k.import_tei_hashes.contains_key(imp) {
            changed_imports.push(imp.clone());
        }
    }
    if !changed_imports.is_empty() {
        changed_imports.sort();
        changed_imports.dedup();
        return Reason::ImportInterfaceChanged(changed_imports);
    }
    if prev.companion_fp != k.companion_fp {
        return Reason::CompanionChanged;
    }
    Reason::InputsChanged
}

/// Write fresh object blobs for the MISS modules (hits' blobs already exist —
/// content-addressed and validated on read) plus the index for all modules.
fn write_cache(
    cache: &Cache,
    keys: &[ModuleKey],
    hits: &HitState,
    js: &BTreeMap<String, String>,
    body_diags: &BTreeMap<ModuleId, Vec<CachedDiag>>,
    diagnostics: Option<DiagCache>,
) {
    let mut index_modules: BTreeMap<String, IndexRec> = BTreeMap::new();
    for (i, k) in keys.iter().enumerate() {
        if !hits.is_hit(i) {
            let obj = Object {
                format_version: crate::cache::CACHE_FORMAT_VERSION,
                tei_hash: k.tei_hash.clone(),
                tei_text: k.tei_text.clone(),
                js: js.get(&k.path).cloned(),
                body_diags: body_diags
                    .get(&ModuleId(i as u32))
                    .cloned()
                    .unwrap_or_default(),
            };
            let _ = cache.write_object(&k.key, &obj);
        }
        index_modules.insert(
            k.path.clone(),
            IndexRec {
                key: k.key.clone(),
                source_hash: k.source_hash.clone(),
                import_tei_hashes: k.import_tei_hashes.clone(),
                companion_fp: k.companion_fp.clone(),
            },
        );
    }
    let _ = cache.write_index(index_modules, diagnostics);
}

/// The composite key over every module's cache key + config-relevant bits, used
/// to validate the replayed diagnostics on a no-op run.
fn combined_key(keys: &[ModuleKey], cfg: &Config) -> String {
    let mut pairs: Vec<(&str, &str)> = keys
        .iter()
        .map(|k| (k.path.as_str(), k.key.as_str()))
        .collect();
    pairs.sort();
    let mut h = blake3::Hasher::new();
    h.update(b"devtype-combined-v1\0");
    h.update(BUILD_ID.as_bytes());
    for (p, k) in pairs {
        h.update(p.as_bytes());
        h.update(b"=");
        h.update(k.as_bytes());
        h.update(b"\0");
    }
    // Config bits that change diagnostics (extraExports mode, target, sealed).
    h.update(
        match cfg.ffi_config.extra_exports {
            devtype_check::config::ExtraExportsMode::Warn => "ee:warn",
            devtype_check::config::ExtraExportsMode::Error => "ee:error",
            devtype_check::config::ExtraExportsMode::Allow => "ee:allow",
        }
        .as_bytes(),
    );
    h.update(cfg.target.as_bytes());
    for s in &cfg.sealed {
        h.update(b"\0sealed\0");
        h.update(s.as_bytes());
    }
    h.finalize().to_hex().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key_with_build_id(build_id: &str) -> String {
        let index_of: BTreeMap<&str, usize> = BTreeMap::new();
        build_key(
            build_id,
            "M",
            "srchash",
            "teihash",
            "module M",
            &[],
            &index_of,
            &[],
            &None,
        )
        .key
    }

    /// The compiler's build identity is folded into every cache key: two builds
    /// with different ids must never share a key for identical sources — this is
    /// what prevents a rebuilt compiler from serving a previous build's stale JS.
    #[test]
    fn cache_key_changes_with_build_id() {
        let a = key_with_build_id("commit-aaaa");
        let b = key_with_build_id("commit-aaaa-dirty-123456789");
        assert_ne!(
            a, b,
            "identical sources under different build ids must produce different cache keys"
        );
        // Same build id (and same inputs) stays deterministic.
        assert_eq!(a, key_with_build_id("commit-aaaa"));
    }
}

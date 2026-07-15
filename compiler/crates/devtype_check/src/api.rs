//! High-level M3 entry point: discover → resolve → derive interfaces.
//!
//! [`analyze`] runs the whole pipeline over a set of root directories and a
//! config, returning the module graph, the resolved program, and the derived
//! `.dti` text for every module (deterministic). It also resolves
//! `import(P)` dynamic-import expression sites for the sealing check (both
//! static and dynamic import forms are covered per §a/§e).

use std::collections::BTreeMap;
use std::path::PathBuf;

use devtype_base::{Diagnostic, ErrCode, Interner};
use devtype_syntax::ast::{DeclKind, ExprId, ExprKind, PathSeg};

use crate::config::{same_or_under, Config};
use crate::graph::{discover, ModuleGraph, ModuleId, ModuleSource};
use crate::resolve::{resolve, Resolved};

/// The full M3 analysis of a project.
pub struct Analysis {
    pub graph: ModuleGraph,
    pub resolved: Resolved,
    /// Module path → derived `.dti` text (deterministic).
    pub interfaces: BTreeMap<String, String>,
    /// Diagnostics from the dynamic-import sealing pass (merged with the graph
    /// and resolver diagnostics for the full picture via [`Analysis::all_diags`]).
    pub dyn_import_diags: Vec<Diagnostic>,
}

impl Analysis {
    /// Every diagnostic from every phase (discovery, resolution, dyn-import),
    /// in a single canonical order (file, span, code, message). Sorting the
    /// merged set here makes the whole diagnostic sequence deterministic
    /// regardless of which phase produced each diagnostic or in what order.
    pub fn all_diags(&self) -> Vec<Diagnostic> {
        let mut v = self.graph.diags.clone();
        v.extend(self.resolved.diags.iter().cloned());
        v.extend(self.dyn_import_diags.iter().cloned());
        v.sort_by(|a, b| crate::resolve::diag_sort_key(a).cmp(&crate::resolve::diag_sort_key(b)));
        v
    }

    /// The error-severity diagnostics only.
    pub fn errors(&self) -> Vec<Diagnostic> {
        self.all_diags()
            .into_iter()
            .filter(|d| d.severity() == devtype_base::Severity::Error)
            .collect()
    }
}

/// Run discovery + resolution + interface derivation. `roots` are the
/// directories to scan (typically the alias targets plus the std stub).
///
/// The whole pipeline runs on a dedicated thread with a **64 MiB stack** (see
/// [`on_big_stack`]): the recursion here (parser, resolver, and later the body
/// checker) is *bounded but deep* — `MAX_PARSE_DEPTH == 1000` frames at the
/// checker's per-node frame size can exceed the default 8 MiB main-thread stack,
/// which would make the parser's depth limit vacuous (a pathological
/// deeply-nested input would abort the process instead of yielding a clean
/// `E-PARSE`). A big-stack worker keeps the limit meaningful on any caller
/// thread, including ordinary test threads.
pub fn analyze(config: &Config, roots: &[PathBuf], interner: &Interner) -> Analysis {
    on_big_stack(|| analyze_inner(config, roots, interner))
}

fn analyze_inner(config: &Config, roots: &[PathBuf], interner: &Interner) -> Analysis {
    let graph = discover(config, roots, interner);
    let resolved = resolve(&graph, config, interner);
    let dyn_import_diags = check_dynamic_imports(&graph, config, interner);
    let interfaces = derive_all_interfaces(&graph, interner);
    Analysis {
        graph,
        resolved,
        interfaces,
        dyn_import_diags,
    }
}

/// The dedicated-stack size for the compiler's deep-recursion drivers.
pub(crate) const CHECKER_STACK_SIZE: usize = 64 * 1024 * 1024;

/// Run `f` on a freshly spawned thread with a 64 MiB stack, returning its value.
///
/// DevType's parser bounds recursion at [`devtype_syntax::parser::MAX_PARSE_DEPTH`]
/// (1000) and the body checker's `infer`/`check` recursion is bounded by that
/// same parser limit (a body is only as deep as the AST the parser accepted).
/// 1000 frames × the frame size of these recursive walkers overflows the default
/// 8 MiB stack, so every public driver runs its work here instead. A scoped
/// thread is used so the closure may borrow non-`'static` data (the interner).
pub(crate) fn on_big_stack<T, F>(f: F) -> T
where
    F: FnOnce() -> T + Send,
    T: Send,
{
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(CHECKER_STACK_SIZE)
            .spawn_scoped(scope, f)
            .expect("failed to spawn compiler worker thread")
            .join()
            .expect("compiler worker thread panicked")
    })
}

/// Derive the `.dti` text for every module (file primary and block). Blocks
/// use their file's imports lexically. Deterministic map keyed by module path.
///
/// **Re-export projection (§j soundness).** A barrel's `.dti` records re-export
/// *edges*; printed verbatim, a `export { inc } from App.A` line would keep the
/// barrel's bytes unchanged when `inc`'s *signature* changes in `App.A` —
/// breaking the normative incremental formula (a dependent's cache key reads
/// only its direct imports' `.dti` hashes). So after the pure per-module
/// projection, every `export … from P` entry is annotated with the blake3 hash
/// of the **resolved source signature(s)** from `P`'s final interface
/// (`// sig <hex>`, [`devtype_types::REEXPORT_SIG_MARKER`]): a signature edit in
/// `P` rolls the barrel's `.dti` bytes (and only then its importers' keys); a
/// body edit provably cannot. Modules are processed in re-export dependency
/// order so chained barrels propagate; re-export cycles (a compile error
/// elsewhere) degrade to unannotated deterministic order.
pub fn derive_all_interfaces(graph: &ModuleGraph, interner: &Interner) -> BTreeMap<String, String> {
    let n = graph.modules.len();

    // Phase 1: the pure per-module projection, structured. Also collect each
    // module's re-export records and each interface entry's exported names.
    struct ReexRec {
        /// Index into the module's `Interface::decls`.
        entry: usize,
        /// The `from` module path (dotted), when present and discovered.
        from: Option<String>,
        /// The SOURCE name of each item (`export { a as b } from P` → `a`).
        source_names: Vec<String>,
        star: bool,
    }
    struct ModIface {
        iface: devtype_types::Interface,
        /// Exported names declared by each `decls` entry (aliases for
        /// re-exports); `None` marks a `export *` entry, which may declare any
        /// name — the conservative lookup below includes it.
        entry_names: Vec<Option<Vec<String>>>,
        reexports: Vec<ReexRec>,
    }

    let mut mods: Vec<Option<ModIface>> = Vec::with_capacity(n);
    for mi in 0..n {
        let mid = ModuleId(mi as u32);
        let m = graph.module(mid);
        let ast = graph.ast_of(mid);
        let file = graph.file_of(mid);
        let path_segs: Vec<String> = m.path.split('.').map(|s| s.to_string()).collect();
        let (iface, decl_ids): (devtype_types::Interface, Vec<devtype_syntax::ast::DeclId>) =
            match m.source {
                ModuleSource::File => (
                    devtype_types::derive_interface_parts(ast, interner, file, m.is_sealed_facade),
                    file.decls.clone(),
                ),
                ModuleSource::Block(id) => {
                    let DeclKind::ModuleBlock { decls, .. } = &ast.decl(id).kind else {
                        mods.push(None);
                        continue;
                    };
                    (
                        devtype_types::derive_block_interface_parts(
                            ast,
                            interner,
                            &path_segs,
                            &file.imports,
                            decls,
                            m.is_sealed_facade,
                        ),
                        decls.clone(),
                    )
                }
            };

        // Walk the decls in the SAME order the deriver collects, mapping each
        // retained entry to its exported names and recording re-exports.
        let mut entry_names: Vec<Option<Vec<String>>> = Vec::with_capacity(iface.decls.len());
        let mut reexports: Vec<ReexRec> = Vec::new();
        let mut entry = 0usize;
        for &did in &decl_ids {
            let decl = ast.decl(did);
            if matches!(decl.kind, DeclKind::ModuleBlock { .. }) {
                continue;
            }
            if devtype_types::dti::render_interface_decl(ast, interner, did).is_none() {
                continue;
            }
            let names = exported_names_of(decl, interner);
            if let DeclKind::ReExport(re) = &decl.kind {
                let from = re
                    .from
                    .as_ref()
                    .map(|segs| path_string(segs, interner))
                    .filter(|p| graph.by_path.contains_key(p));
                let source_names = re
                    .items
                    .iter()
                    .map(|it| interner.resolve(it.name).to_string())
                    .collect();
                reexports.push(ReexRec {
                    entry,
                    from,
                    source_names,
                    star: re.star,
                });
            }
            entry_names.push(names);
            entry += 1;
        }
        debug_assert_eq!(entry, iface.decls.len());
        mods.push(Some(ModIface {
            iface,
            entry_names,
            reexports,
        }));
    }

    // Phase 2: process modules in re-export dependency order (Kahn over the
    // `from` edges only), annotating each re-export entry from its source
    // module's FINAL (already-annotated) interface.
    let mut indeg: Vec<usize> = vec![0; n];
    let mut dependents: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (mi, mo) in mods.iter().enumerate() {
        let Some(mo) = mo else { continue };
        for re in &mo.reexports {
            if let Some(from) = &re.from {
                if let Some(&src) = graph.by_path.get(from) {
                    indeg[mi] += 1;
                    dependents[src.0 as usize].push(mi);
                }
            }
        }
    }
    let mut order: Vec<usize> = Vec::with_capacity(n);
    let mut ready: Vec<usize> = (0..n).filter(|&i| indeg[i] == 0).collect();
    while let Some(i) = ready.pop() {
        order.push(i);
        for &d in &dependents[i] {
            indeg[d] -= 1;
            if indeg[d] == 0 {
                ready.push(d);
            }
        }
    }
    // Re-export cycles (a compile error elsewhere): append leftovers in index
    // order so every module still renders deterministically.
    if order.len() < n {
        let seen: std::collections::BTreeSet<usize> = order.iter().copied().collect();
        order.extend((0..n).filter(|i| !seen.contains(i)));
    }

    // The declaring entries of `name` in a finalized module: entries that
    // explicitly declare it, else any `export *` entries (conservative).
    fn declaring_entries<'m>(mo: &'m ModIface, name: &str) -> Vec<&'m str> {
        let mut out: Vec<&str> = Vec::new();
        for (i, names) in mo.entry_names.iter().enumerate() {
            if let Some(names) = names {
                if names.iter().any(|x| x == name) {
                    out.push(&mo.iface.decls[i]);
                }
            }
        }
        if out.is_empty() {
            for (i, names) in mo.entry_names.iter().enumerate() {
                if names.is_none() {
                    out.push(&mo.iface.decls[i]);
                }
            }
        }
        out
    }

    for &mi in &order {
        // Collect annotations first (immutable borrows of source modules), then
        // apply to this module.
        let mut updates: Vec<(usize, String)> = Vec::new();
        if let Some(mo) = &mods[mi] {
            for re in &mo.reexports {
                let Some(from) = &re.from else { continue };
                let Some(&src) = graph.by_path.get(from) else {
                    continue;
                };
                let Some(srcm) = &mods[src.0 as usize] else {
                    continue;
                };
                let mut input = String::from("reexport-sig-v1\0");
                if re.star {
                    input.push_str(&srcm.iface.render());
                } else {
                    for source_name in &re.source_names {
                        input.push_str(source_name);
                        input.push('\0');
                        let entries = declaring_entries(srcm, source_name);
                        if entries.is_empty() {
                            input.push_str("missing\0");
                        }
                        for e in entries {
                            input.push_str(e);
                            input.push('\0');
                        }
                    }
                }
                let hex = devtype_types::interface_hash(&input);
                updates.push((re.entry, hex[..16].to_string()));
            }
        }
        if let Some(mo) = &mut mods[mi] {
            for (entry, hex) in updates {
                mo.iface.decls[entry] =
                    devtype_types::annotate_reexport(&mo.iface.decls[entry], &hex);
            }
        }
    }

    let mut out = BTreeMap::new();
    for (mi, mo) in mods.into_iter().enumerate() {
        if let Some(mo) = mo {
            out.insert(graph.modules[mi].path.clone(), mo.iface.render());
        }
    }
    out
}

/// The exported names an interface entry declares, or `None` for a `export *`
/// re-export (whose name set is not syntactically known).
fn exported_names_of(decl: &devtype_syntax::ast::Decl, interner: &Interner) -> Option<Vec<String>> {
    use devtype_syntax::ast::{ForeignDecl, MethodName};
    let name = |s: devtype_base::Symbol| interner.resolve(s).to_string();
    match &decl.kind {
        DeclKind::Fn(f) => Some(match f.name {
            MethodName::Ident(s) => vec![name(s)],
            MethodName::Pure => vec!["pure".to_string()],
        }),
        DeclKind::Let { name: s, .. }
        | DeclKind::TypeAlias { name: s, .. }
        | DeclKind::Record { name: s, .. }
        | DeclKind::Enum { name: s, .. }
        | DeclKind::Trait { name: s, .. } => Some(vec![name(*s)]),
        DeclKind::Foreign(fd) => Some(vec![match fd {
            ForeignDecl::Fn { name: s, .. }
            | ForeignDecl::Let { name: s, .. }
            | ForeignDecl::Type { name: s, .. } => name(*s),
        }]),
        DeclKind::ReExport(re) if re.star => None,
        DeclKind::ReExport(re) => Some(
            re.items
                .iter()
                .map(|it| name(it.alias.unwrap_or(it.name)))
                .collect(),
        ),
        // Impl rows and everything else declare no importable names.
        _ => Some(Vec::new()),
    }
}

/// Scan every `import(P)` expression site and apply the seal check: a dynamic
/// import of a sealed leaf from outside the subtree is `E-SEALED-IMPORT` (§e).
fn check_dynamic_imports(
    graph: &ModuleGraph,
    config: &Config,
    interner: &Interner,
) -> Vec<Diagnostic> {
    let mut diags = Vec::new();
    for mi in 0..graph.modules.len() {
        let mid = ModuleId(mi as u32);
        let importer_path = graph.module(mid).path.clone();
        let ast = graph.ast_of(mid);
        // Walk every expression node in the file arena for DynImport. Since the
        // arena is per-file and shared by blocks, we walk it once per file
        // primary to avoid double-reporting.
        if graph.module(mid).is_block {
            continue;
        }
        for i in 0..ast.expr_count() {
            let e = ExprId(i as u32);
            if let ExprKind::DynImport(path) = &ast.expr(e).kind {
                let tp = path_string(path, interner);
                if let Some(prefix) = config.sealed_prefix_of(&tp) {
                    let inside = same_or_under(prefix, &importer_path);
                    if !inside {
                        diags.push(
                            Diagnostic::new(
                                ErrCode::SealedImport,
                                ast.expr(e).span,
                                format!(
                                    "dynamic import of `{tp}` crosses the sealed subtree `{prefix}`; use `import({prefix})`"
                                ),
                            )
                            .note("import(P) of a sealed leaf from outside the subtree pins the leaf into the wrong chunk"),
                        );
                    }
                }
            }
        }
    }
    diags
}

fn path_string(path: &[PathSeg], interner: &Interner) -> String {
    path.iter()
        .map(|s| interner.resolve(s.name).to_string())
        .collect::<Vec<_>>()
        .join(".")
}

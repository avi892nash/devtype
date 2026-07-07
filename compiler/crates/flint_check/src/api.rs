//! High-level M3 entry point: discover → resolve → derive interfaces.
//!
//! [`analyze`] runs the whole pipeline over a set of root directories and a
//! config, returning the module graph, the resolved program, and the derived
//! `.fli` text for every module (deterministic). It also resolves
//! `import(P)` dynamic-import expression sites for the sealing check (both
//! static and dynamic import forms are covered per §a/§e).

use std::collections::BTreeMap;
use std::path::PathBuf;

use flint_base::{Diagnostic, ErrCode, Interner};
use flint_syntax::ast::{DeclKind, ExprId, ExprKind, PathSeg};

use crate::config::{same_or_under, Config};
use crate::graph::{discover, ModuleGraph, ModuleId, ModuleSource};
use crate::resolve::{resolve, Resolved};

/// The full M3 analysis of a project.
pub struct Analysis {
    pub graph: ModuleGraph,
    pub resolved: Resolved,
    /// Module path → derived `.fli` text (deterministic).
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
            .filter(|d| d.severity() == flint_base::Severity::Error)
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
/// Flint's parser bounds recursion at [`flint_syntax::parser::MAX_PARSE_DEPTH`]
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

/// Derive the `.fli` text for every module (file primary and block). Blocks
/// use their file's imports lexically. Deterministic map keyed by module path.
pub fn derive_all_interfaces(graph: &ModuleGraph, interner: &Interner) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for mi in 0..graph.modules.len() {
        let mid = ModuleId(mi as u32);
        let m = graph.module(mid);
        let ast = graph.ast_of(mid);
        let file = graph.file_of(mid);
        let path_segs: Vec<String> = m.path.split('.').map(|s| s.to_string()).collect();
        let text = match m.source {
            ModuleSource::File => {
                flint_types::derive_interface(ast, interner, file, m.is_sealed_facade)
            }
            ModuleSource::Block(id) => {
                let DeclKind::ModuleBlock { decls, .. } = &ast.decl(id).kind else {
                    continue;
                };
                flint_types::fli::derive_block_interface(
                    ast,
                    interner,
                    &path_segs,
                    &file.imports,
                    decls,
                    m.is_sealed_facade,
                )
            }
        };
        out.insert(m.path.clone(), text);
    }
    out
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

//! Module discovery and the module graph (M3).
//!
//! ## Discovery
//!
//! A module is addressed by a dotted `ModulePath`. The spec's resolution order
//! is aliases → local file → `Std.*` → third-party. In practice a Flint file's
//! `module` header need not match its file *name* (the repo examples declare
//! `module App.Config` inside `Assets.flint`, `module App.Ui` inside
//! `Ui.flint`, …). So discovery cannot be a blind path→file lookup: instead we
//! **scan the alias root directories** for every `.flint` file, parse each
//! header, and index modules by their declared path. This is a documented M3
//! choice — it subsumes the path-based lookup (a conventionally-named file is
//! found the same way) and is required for the examples to resolve. See
//! `docs/modules-and-bundling.md` §h (resolution order) and the `ModuleBlock`
//! grammar block (block probing).
//!
//! **Module blocks** (`module Upper { .. }`) are real modules: a block named
//! `Types` in file `App.Geo` is module `App.Geo.Types`, with its own node. A
//! block whose path collides with a child *file* of the same path is
//! `E-MOD-DUP`.
//!
//! ## Graph
//!
//! Nodes are modules (files and blocks). Edges are `import` statements (both
//! static `import` headers and `import(P)` dynamic-import expression sites).
//! Import cycles at module level are reported (see [`crate::resolve`]).

use std::collections::BTreeMap;
use std::path::PathBuf;

use flint_base::{Diagnostic, ErrCode, FileId, Interner, Span};
use flint_syntax::ast::{Ast, DeclId, DeclKind, File};
use flint_syntax::parse_file;

use crate::config::Config;

/// A discovered module: a file's primary module, or a nested `module` block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ModuleId(pub u32);

/// Where a module's declarations live.
#[derive(Debug, Clone)]
pub enum ModuleSource {
    /// A whole file's primary module.
    File,
    /// A `module Upper { .. }` block inside a file (identified by the block's
    /// `DeclId` in that file's arena).
    Block(DeclId),
}

/// One node in the module graph.
#[derive(Debug, Clone)]
pub struct Module {
    /// Canonical dotted path, e.g. `App.Editor.Mount`.
    pub path: String,
    /// The owning file's index into [`ModuleGraph::files`].
    pub file: usize,
    /// Whether this module is a nested `module` block (vs a file primary).
    pub is_block: bool,
    /// Whether an `export module` block (blocks are file-private unless
    /// exported). Always `true` for file primaries.
    pub exported: bool,
    /// Source location of the declarations.
    pub source: ModuleSource,
    /// The declaration ids belonging to this module (in source order).
    pub decls: Vec<DeclId>,
    /// Config-derived seal bit: `true` iff this module *is* a sealed facade
    /// (its path is exactly a `sealed` prefix). Recorded for the `.fli`.
    pub is_sealed_facade: bool,
    /// The sealed subtree prefix this module lies strictly under, if any (a
    /// sealed *leaf*). Outside importers of a leaf get `E-SEALED-IMPORT`.
    pub sealed_under: Option<String>,
}

/// A parsed source file plus its arena.
#[derive(Debug)]
pub struct ParsedFile {
    pub path: PathBuf,
    pub file_id: FileId,
    pub src: String,
    pub ast: Ast,
    pub file: File,
}

/// The whole discovered module graph.
#[derive(Debug)]
pub struct ModuleGraph {
    pub files: Vec<ParsedFile>,
    pub modules: Vec<Module>,
    /// Path → module id.
    pub by_path: BTreeMap<String, ModuleId>,
    pub diags: Vec<Diagnostic>,
}

impl ModuleGraph {
    /// Borrow a module by id.
    pub fn module(&self, id: ModuleId) -> &Module {
        &self.modules[id.0 as usize]
    }

    /// The arena for a module's owning file.
    pub fn ast_of(&self, id: ModuleId) -> &Ast {
        &self.files[self.modules[id.0 as usize].file].ast
    }

    /// The [`File`] for a module's owning file.
    pub fn file_of(&self, id: ModuleId) -> &File {
        &self.files[self.modules[id.0 as usize].file].file
    }
}

/// Discover and parse every `.flint` module reachable from the given root
/// directories, building the module graph. `roots` is a list of directories to
/// scan recursively (typically the alias target dirs plus the std stub). File
/// discovery order is normalized (sorted) so the result is deterministic
/// regardless of filesystem walk order.
pub fn discover(config: &Config, roots: &[PathBuf], interner: &Interner) -> ModuleGraph {
    let mut flint_paths = Vec::new();
    for root in roots {
        collect_flint_files(root, &mut flint_paths);
    }
    // Sort for determinism (independent of OS readdir order).
    flint_paths.sort();
    flint_paths.dedup();

    let mut graph = ModuleGraph {
        files: Vec::new(),
        modules: Vec::new(),
        by_path: BTreeMap::new(),
        diags: Vec::new(),
    };

    for (idx, path) in flint_paths.iter().enumerate() {
        let src = match std::fs::read_to_string(path) {
            Ok(s) => s,
            Err(_) => continue,
        };
        let file_id = FileId(idx as u32);
        let pr = parse_file(&src, interner, file_id);
        graph.diags.extend(pr.diags);
        graph.files.push(ParsedFile {
            path: path.clone(),
            file_id,
            src,
            ast: pr.ast,
            file: pr.root,
        });
    }

    register_modules(&mut graph, config, interner);
    graph
}

/// Register every file primary and nested block as a module node, detecting
/// `E-MOD-DUP` collisions.
fn register_modules(graph: &mut ModuleGraph, config: &Config, interner: &Interner) {
    // First pass: file primaries.
    for fi in 0..graph.files.len() {
        let path = module_path_string(&graph.files[fi].file, interner);
        if path.is_empty() {
            continue;
        }
        let decls = graph.files[fi].file.decls.clone();
        add_module(
            graph,
            config,
            Module {
                path: path.clone(),
                file: fi,
                is_block: false,
                exported: true,
                source: ModuleSource::File,
                decls,
                is_sealed_facade: false,
                sealed_under: None,
            },
            graph.files[fi].file.module_span,
        );
    }

    // Second pass: nested blocks (paths concatenate onto the file primary).
    for fi in 0..graph.files.len() {
        let base = module_path_string(&graph.files[fi].file, interner);
        if base.is_empty() {
            continue;
        }
        let block_ids: Vec<DeclId> = graph.files[fi].file.decls.clone();
        collect_blocks(graph, config, interner, fi, &base, &block_ids, false);
    }
}

fn collect_blocks(
    graph: &mut ModuleGraph,
    config: &Config,
    interner: &Interner,
    fi: usize,
    base: &str,
    decl_ids: &[DeclId],
    parent_private: bool,
) {
    for &id in decl_ids {
        let ast = &graph.files[fi].ast;
        let decl = ast.decl(id);
        if let DeclKind::ModuleBlock { name, decls } = &decl.kind {
            let seg = interner.resolve(*name).to_string();
            let full = format!("{base}.{seg}");
            let exported = decl.exported && !parent_private;
            let inner = decls.clone();
            let span = decl.span;
            add_module(
                graph,
                config,
                Module {
                    path: full.clone(),
                    file: fi,
                    is_block: true,
                    exported,
                    source: ModuleSource::Block(id),
                    decls: inner.clone(),
                    is_sealed_facade: false,
                    sealed_under: None,
                },
                span,
            );
            // Nested blocks concatenate further.
            collect_blocks(graph, config, interner, fi, &full, &inner, !exported);
        }
    }
}

fn add_module(graph: &mut ModuleGraph, config: &Config, mut m: Module, span: Span) {
    // E-MOD-DUP: a module path already registered (a block colliding with a
    // same-path child file, or two files declaring the same header).
    if let Some(&existing) = graph.by_path.get(&m.path) {
        let prev = &graph.modules[existing.0 as usize];
        let kind_a = if m.is_block { "block" } else { "file" };
        let kind_b = if prev.is_block { "block" } else { "file" };
        graph.diags.push(
            Diagnostic::new(
                ErrCode::ModDup,
                span,
                format!(
                    "duplicate module `{}`: a {kind_a} collides with a same-path {kind_b}",
                    m.path
                ),
            )
            .note(format!(
                "each module path must be defined once; `{}` is declared more than once",
                m.path
            )),
        );
        return;
    }
    // Config seal bits.
    m.is_sealed_facade = config.sealed.iter().any(|p| p == &m.path);
    m.sealed_under = config.sealed_prefix_of(&m.path).map(|s| s.to_string());

    let id = ModuleId(graph.modules.len() as u32);
    graph.by_path.insert(m.path.clone(), id);
    graph.modules.push(m);
}

fn module_path_string(file: &File, interner: &Interner) -> String {
    file.module_path
        .iter()
        .map(|s| interner.resolve(s.name).to_string())
        .collect::<Vec<_>>()
        .join(".")
}

/// Recursively collect `.flint` files (excluding `.ffi.js`, `.fli`, and any
/// path under a `dist`/build output directory).
fn collect_flint_files(dir: &PathBuf, out: &mut Vec<PathBuf>) {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            // Skip build output.
            if path.file_name().map(|n| n == "dist").unwrap_or(false) {
                continue;
            }
            collect_flint_files(&path, out);
        } else if path.extension().map(|e| e == "flint").unwrap_or(false) {
            out.push(path);
        }
    }
}

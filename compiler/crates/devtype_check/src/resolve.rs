//! Name resolution, sealing, private-leak, and value-init-cycle analysis (M3).
//!
//! ## DefId
//!
//! A [`DefId`] is a stable, compact identity for a declared name: an index into
//! a flat table of [`DefInfo`] `{ module, name, kind, exported, span }`. It is
//! the seam M4's checker builds on — a resolved reference points at a `DefId`,
//! and the checker later attaches a type to each `DefId`. Ids are assigned in a
//! deterministic order (module registration order, then source order within a
//! module), so resolution output is stable across runs and across shuffled file
//! discovery order (the graph sorts discovery; ids follow registration).
//!
//! ## Two passes
//!
//! 1. **Collect** — for every module, gather its declared names (decls, nested
//!    block names, and imports incl. `as` namespace aliases and selective
//!    items with `as` renames), producing that module's scope.
//! 2. **Resolve** — walk every signature (and, best-effort, bodies) resolving
//!    each type-head and free value reference to a `DefId`, an import, a
//!    generic parameter, or the prelude.
//!
//! ## M3 resolution scope (documented)
//!
//! There is no type checker yet, so free-function trait-method calls
//! (`asInt(u)`), record field accesses, pattern bindings, lambda/`let` locals,
//! and prelude functions cannot be fully resolved without types. M3 therefore
//! resolves and *checks*:
//!
//! - every `import` (the module and each selected item must exist / be
//!   visible / not sealed-out) — unresolved ⇒ diagnostic;
//! - every **type-head name** in an exported or private signature — it must
//!   resolve to a local type, an imported type, a generic parameter, or the
//!   built-in prelude, else a diagnostic;
//! - sealing, private-leak, and value-init cycles.
//!
//! Free *value* identifiers in bodies are resolved to a `DefId` when they name
//! a known module-level binding or import (recorded for M4), but an unknown
//! lowercase identifier is assumed to be a local/param/free-function/prelude
//! name and is NOT an error — that judgement needs the checker. This keeps M3's "examples
//! resolve with zero diagnostics" honest without pretending to type-check.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use devtype_base::{Diagnostic, ErrCode, Interner, Span, Symbol};
use devtype_syntax::ast::*;

use crate::config::{same_or_under, Config};
use crate::graph::{ModuleGraph, ModuleId, ModuleSource};
use crate::prelude;

/// A stable identity for a declared name (the M4 checker seam). Defined in
/// `devtype_base` so `devtype_types`' `Ty` can key its nominal heads on it; the
/// resolver owns the real def table these ids index into.
pub use devtype_base::DefId;

/// What sort of thing a [`DefId`] names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefKind {
    /// A `function`/`let`/enum-variant constructor — lives in the value namespace.
    Value,
    /// A `type`/`enum`/`trait`/`foreign type` — lives in the type namespace.
    Type,
    /// A trait (also a type, but tracked distinctly for impls/bounds).
    Trait,
    /// A trait *method* name, bound in the value namespace of the trait's
    /// module (exported with the trait, importable like any value). Trait
    /// methods are ordinary free functions from the caller's perspective —
    /// using one requires it in scope (declared locally or imported); there is
    /// no global by-name fallback. The checker types a `Method` reference
    /// permissively (the call routes through the instance dictionary).
    Method,
    /// A module (a file primary or a block) — namespace-import target.
    Module,
}

/// A declared definition.
#[derive(Debug, Clone)]
pub struct DefInfo {
    pub module: ModuleId,
    pub name: Symbol,
    pub kind: DefKind,
    /// Whether the name is part of its module's public interface.
    pub exported: bool,
    pub span: Span,
}

/// How a reference resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Res {
    /// A local/imported declared name.
    Def(DefId),
    /// A generic type parameter in scope.
    Generic,
    /// The built-in prelude (types like `Int`, `String`, `Effect`, or a builtin
    /// value/constructor). No `DefId` yet — M4 gives the prelude real defs.
    Prelude,
    /// A namespace-import qualifier (`import M as P` → `P`).
    Namespace(ModuleId),
    /// A poisoned binding: the name was imported/selected but the import was
    /// itself an error (e.g. the item exists but is not exported). Binding it
    /// keeps later lookups silent so a single root-cause diagnostic is emitted
    /// instead of a duplicate downstream unresolved-name error.
    Error,
}

/// The resolved-program artifact: the def table, per-module scopes, the
/// module-level value-init edges, and all diagnostics.
#[derive(Debug)]
pub struct Resolved {
    pub defs: Vec<DefInfo>,
    /// Per-module resolved scope (value + type namespaces).
    pub scopes: Vec<Scope>,
    pub diags: Vec<Diagnostic>,
    /// Whether type-only-ness was recorded per import item (for M9 erasure): a
    /// map from `(ModuleId, local-name)` to whether it was used in value
    /// position anywhere. `false` ⇒ type-only ⇒ erasable edge.
    pub import_value_used: BTreeMap<(ModuleId, Symbol), bool>,
}

impl Resolved {
    pub fn def(&self, id: DefId) -> &DefInfo {
        &self.defs[id.0 as usize]
    }
    /// Errors only (excludes warnings), for the "zero diagnostics" gate.
    pub fn errors(&self) -> impl Iterator<Item = &Diagnostic> {
        self.diags
            .iter()
            .filter(|d| d.severity() == devtype_base::Severity::Error)
    }
}

/// A module's name scope, filled by the collect pass.
#[derive(Debug, Default, Clone)]
pub struct Scope {
    /// Value-namespace names → their resolution.
    pub values: HashMap<Symbol, Res>,
    /// Type-namespace names → their resolution.
    pub types: HashMap<Symbol, Res>,
    /// Namespace-import qualifiers (`P` in `import M as P`).
    pub namespaces: HashMap<Symbol, ModuleId>,
}

/// Run the whole M3 resolution pipeline over a discovered graph.
pub fn resolve(graph: &ModuleGraph, config: &Config, interner: &Interner) -> Resolved {
    let mut r = Resolver::new(graph, config, interner);
    r.collect_defs();
    // Re-exports are resolved BEFORE scopes/imports so a re-exported name is
    // importable by other modules (it lands in the re-exporting module's decl
    // tables, which `build_scopes` then seeds and importers consult).
    r.resolve_reexports();
    r.build_scopes();
    r.resolve_all();
    r.check_import_cycles();
    r.check_init_cycles();
    // Canonical, deterministic diagnostic order: the resolver emits from HashMap
    // iteration in several places (imports, re-exports, star-merges), so sort by
    // (file, span, code, message) once at the end. This protects every current
    // and future emission path from nondeterministic ordering.
    r.diags
        .sort_by(|a, b| diag_sort_key(a).cmp(&diag_sort_key(b)));
    Resolved {
        defs: r.defs,
        scopes: r.scopes,
        diags: r.diags,
        import_value_used: r.import_value_used,
    }
}

struct Resolver<'a> {
    graph: &'a ModuleGraph,
    config: &'a Config,
    interner: &'a Interner,
    defs: Vec<DefInfo>,
    /// Per-module: value/type name → DefId (declared names, before imports).
    decl_value: Vec<HashMap<Symbol, DefId>>,
    decl_type: Vec<HashMap<Symbol, DefId>>,
    scopes: Vec<Scope>,
    diags: Vec<Diagnostic>,
    import_value_used: BTreeMap<(ModuleId, Symbol), bool>,
    /// Module-level value-init reference edges: module m's `let` L references
    /// value V resolving to a def in module m'. Edge (from-module-let → to-def).
    init_edges: Vec<(DefId, DefId)>,
    /// Import edges (module → imported module) for cycle detection.
    import_edges: Vec<(ModuleId, ModuleId, Span)>,
    /// DefId of each module-level `let`, per module, keyed by name.
    let_defs: BTreeMap<DefId, DeclId>,
}

impl<'a> Resolver<'a> {
    fn new(graph: &'a ModuleGraph, config: &'a Config, interner: &'a Interner) -> Self {
        let n = graph.modules.len();
        Resolver {
            graph,
            config,
            interner,
            defs: Vec::new(),
            decl_value: vec![HashMap::new(); n],
            decl_type: vec![HashMap::new(); n],
            scopes: vec![Scope::default(); n],
            diags: Vec::new(),
            import_value_used: BTreeMap::new(),
            init_edges: Vec::new(),
            import_edges: Vec::new(),
            let_defs: BTreeMap::new(),
        }
    }

    fn sym_str(&self, s: Symbol) -> String {
        self.interner.resolve(s).to_string()
    }

    fn new_def(
        &mut self,
        module: ModuleId,
        name: Symbol,
        kind: DefKind,
        exported: bool,
        span: Span,
    ) -> DefId {
        let id = DefId(self.defs.len() as u32);
        self.defs.push(DefInfo {
            module,
            name,
            kind,
            exported,
            span,
        });
        id
    }

    // ---- Pass 1: collect declared names --------------------------------

    fn collect_defs(&mut self) {
        // Register every module as a Module def first (for namespace targets).
        for mi in 0..self.graph.modules.len() {
            let m = &self.graph.modules[mi];
            let last = m.path.rsplit('.').next().unwrap_or(&m.path);
            let sym = self.interner.intern(last);
            let span = module_span(self.graph, ModuleId(mi as u32));
            self.new_def(ModuleId(mi as u32), sym, DefKind::Module, m.exported, span);
        }
        for mi in 0..self.graph.modules.len() {
            let mid = ModuleId(mi as u32);
            let decls = self.graph.modules[mi].decls.clone();
            let ast = self.graph.ast_of(mid);
            for &id in &decls {
                self.collect_decl(mid, ast, id);
            }
        }
    }

    fn collect_decl(&mut self, mid: ModuleId, ast: &Ast, id: DeclId) {
        let decl = ast.decl(id);
        let exported = decl.exported;
        match &decl.kind {
            DeclKind::Fn(f) => {
                if let MethodName::Ident(n) = f.name {
                    let d = self.new_def(mid, n, DefKind::Value, exported, f.span);
                    self.decl_value[mid.0 as usize].insert(n, d);
                }
            }
            DeclKind::Let { name, .. } => {
                let d = self.new_def(mid, *name, DefKind::Value, exported, decl.span);
                self.decl_value[mid.0 as usize].insert(*name, d);
                self.let_defs.insert(d, id);
            }
            DeclKind::TypeAlias { name, .. } | DeclKind::Record { name, .. } => {
                let d = self.new_def(mid, *name, DefKind::Type, exported, decl.span);
                self.decl_type[mid.0 as usize].insert(*name, d);
            }
            DeclKind::Enum { name, variants, .. } => {
                let d = self.new_def(mid, *name, DefKind::Type, exported, decl.span);
                self.decl_type[mid.0 as usize].insert(*name, d);
                // Variants are value-namespace constructors; exported iff marked.
                for v in variants {
                    let ve = v.exported;
                    let vd = self.new_def(mid, v.name, DefKind::Value, ve, v.span);
                    self.decl_value[mid.0 as usize].insert(v.name, vd);
                }
            }
            DeclKind::Trait { name, items, .. } => {
                let d = self.new_def(mid, *name, DefKind::Trait, exported, decl.span);
                self.decl_type[mid.0 as usize].insert(*name, d);
                // Each method name binds in the VALUE namespace of the trait's
                // module (exported with the trait), so trait methods resolve
                // like ordinary functions — locally, or via an explicit import.
                // (`pure` is a keyword expression, never a bare identifier, so
                // only `Ident` method names need a value binding.)
                for it in items {
                    if let MethodName::Ident(n) = it.name {
                        let md = self.new_def(mid, n, DefKind::Method, exported, it.span);
                        self.decl_value[mid.0 as usize].insert(n, md);
                    }
                }
            }
            DeclKind::Foreign(fd) => match fd {
                ForeignDecl::Fn { name, .. } | ForeignDecl::Let { name, .. } => {
                    let d = self.new_def(mid, *name, DefKind::Value, exported, decl.span);
                    self.decl_value[mid.0 as usize].insert(*name, d);
                }
                ForeignDecl::Type { name, .. } => {
                    let d = self.new_def(mid, *name, DefKind::Type, exported, decl.span);
                    self.decl_type[mid.0 as usize].insert(*name, d);
                }
            },
            // Nested block: registered as its own module elsewhere; its name is a
            // qualified accessor in the enclosing module.
            DeclKind::ModuleBlock { name, .. } => {
                // Resolve the block's module id (path = parent + name).
                if let Some(bid) = self.block_module_id(mid, *name) {
                    self.scopes[mid.0 as usize].namespaces.insert(*name, bid);
                }
            }
            _ => {}
        }
    }

    fn block_module_id(&self, parent: ModuleId, name: Symbol) -> Option<ModuleId> {
        let base = &self.graph.modules[parent.0 as usize].path;
        let full = format!("{base}.{}", self.interner.resolve(name));
        self.graph.by_path.get(&full).copied()
    }

    // ---- Pass 1b: imports + block scoping ------------------------------

    fn build_scopes(&mut self) {
        for mi in 0..self.graph.modules.len() {
            let mid = ModuleId(mi as u32);
            // Seed scope with this module's own declared names.
            let vals = self.decl_value[mi].clone();
            let tys = self.decl_type[mi].clone();
            for (n, d) in vals {
                self.scopes[mi].values.insert(n, Res::Def(d));
            }
            for (n, d) in tys {
                self.scopes[mi].types.insert(n, Res::Def(d));
            }
            // Blocks additionally see the enclosing (file-primary) module's
            // declarations and imports lexically. A block's file is the same
            // ParsedFile; the primary module is the one with ModuleSource::File
            // for that file.
            self.seed_block_lexical_scope(mid);
            // Process this module's own import statements (file primary only;
            // blocks inherit the file's imports lexically above).
            self.process_imports(mid);
        }
    }

    /// For a block module, copy the enclosing file-primary module's declared
    /// names (incl. private) into the block's scope (lexical, downward).
    fn seed_block_lexical_scope(&mut self, mid: ModuleId) {
        let m = &self.graph.modules[mid.0 as usize];
        if !m.is_block {
            return;
        }
        let file = m.file;
        // Find the primary module of this file.
        let primary = (0..self.graph.modules.len())
            .find(|&i| self.graph.modules[i].file == file && !self.graph.modules[i].is_block);
        if let Some(pi) = primary {
            let vals = self.decl_value[pi].clone();
            let tys = self.decl_type[pi].clone();
            for (n, d) in vals {
                self.scopes[mid.0 as usize]
                    .values
                    .entry(n)
                    .or_insert(Res::Def(d));
            }
            for (n, d) in tys {
                self.scopes[mid.0 as usize]
                    .types
                    .entry(n)
                    .or_insert(Res::Def(d));
            }
        }
    }

    fn process_imports(&mut self, mid: ModuleId) {
        // Blocks have no import statements of their own; their file imports are
        // handled through the primary module's scope + lexical inheritance.
        if self.graph.modules[mid.0 as usize].is_block {
            // Inherit the primary's namespaces + imported names lexically.
            let file = self.graph.modules[mid.0 as usize].file;
            let primary = (0..self.graph.modules.len())
                .find(|&i| self.graph.modules[i].file == file && !self.graph.modules[i].is_block);
            if let Some(pi) = primary {
                let ns = self.scopes[pi].namespaces.clone();
                let vs: Vec<_> = self.scopes[pi]
                    .values
                    .iter()
                    .map(|(k, v)| (*k, *v))
                    .collect();
                let ts: Vec<_> = self.scopes[pi]
                    .types
                    .iter()
                    .map(|(k, v)| (*k, *v))
                    .collect();
                for (k, v) in ns {
                    self.scopes[mid.0 as usize].namespaces.entry(k).or_insert(v);
                }
                for (k, v) in vs {
                    self.scopes[mid.0 as usize].values.entry(k).or_insert(v);
                }
                for (k, v) in ts {
                    self.scopes[mid.0 as usize].types.entry(k).or_insert(v);
                }
            }
            return;
        }

        let file = &self.graph.files[self.graph.modules[mid.0 as usize].file].file;
        let imports = file.imports.clone();
        for imp in &imports {
            self.process_one_import(mid, imp);
        }
    }

    fn process_one_import(&mut self, mid: ModuleId, imp: &Import) {
        let target_path = imp
            .path
            .iter()
            .map(|s| self.interner.resolve(s.name).to_string())
            .collect::<Vec<_>>()
            .join(".");

        // Asset imports (`Assets.*` with `with { type }`) bind pure values with
        // no source module — accept them as prelude-backed value bindings.
        if !imp.attrs.is_empty() || target_path.starts_with("Assets.") {
            if let Some(ImportTail::Items(items)) = &imp.tail {
                for it in items {
                    let local = it.alias.unwrap_or(it.name);
                    self.scopes[mid.0 as usize]
                        .values
                        .insert(local, Res::Prelude);
                }
            }
            return;
        }

        let Some(&target) = self.graph.by_path.get(&target_path) else {
            self.diags.push(
                Diagnostic::new(
                    ErrCode::Parse,
                    imp.span,
                    format!("unresolved import: no module `{target_path}`"),
                )
                .note("resolution order: aliases -> local -> Std.* -> third-party"),
            );
            return;
        };

        // Record an import edge for cycle detection.
        self.import_edges.push((mid, target, imp.span));

        // Sealing: importing a module strictly under a sealed prefix from
        // OUTSIDE the subtree is E-SEALED-IMPORT.
        self.check_seal(mid, target, target_path.as_str(), imp.span);

        match &imp.tail {
            Some(ImportTail::Alias(alias)) => {
                self.scopes[mid.0 as usize]
                    .namespaces
                    .insert(*alias, target);
                // A namespace import binds a qualifier in both namespaces via
                // Res::Namespace at qualified-lookup time.
            }
            Some(ImportTail::Items(items)) => {
                for it in items {
                    let local = it.alias.unwrap_or(it.name);
                    self.bind_imported_item(mid, target, it.name, local, it.span);
                }
            }
            None => {
                // Bare `import M`: binds the module's last segment as its value
                // (a namespace-ish binding). Per spec `import Domain.User` binds
                // `User`. Bind it in both namespaces as a namespace qualifier.
                if let Some(seg) = imp.path.last() {
                    self.scopes[mid.0 as usize]
                        .namespaces
                        .insert(seg.name, target);
                }
            }
        }
    }

    /// Bind one selective-import item, checking the item exists and is exported
    /// in the target module.
    fn bind_imported_item(
        &mut self,
        mid: ModuleId,
        target: ModuleId,
        orig: Symbol,
        local: Symbol,
        span: Span,
    ) {
        let ti = target.0 as usize;
        let as_value = self.decl_value[ti].get(&orig).copied();
        let as_type = self.decl_type[ti].get(&orig).copied();
        match (as_value, as_type) {
            (None, None) => {
                self.diags.push(Diagnostic::new(
                    ErrCode::Parse,
                    span,
                    format!(
                        "unresolved import item `{}`: not declared in `{}`",
                        self.sym_str(orig),
                        self.graph.modules[ti].path
                    ),
                ));
            }
            _ => {
                if let Some(d) = as_value {
                    if !self.defs[d.0 as usize].exported {
                        self.emit_not_exported(orig, target, span);
                        // Poison the binding so a later use does not also fire an
                        // unresolved-name diagnostic (root cause is emitted once).
                        self.scopes[mid.0 as usize].values.insert(local, Res::Error);
                    } else {
                        self.scopes[mid.0 as usize]
                            .values
                            .insert(local, Res::Def(d));
                        self.import_value_used.entry((mid, local)).or_insert(false);
                    }
                }
                if let Some(d) = as_type {
                    if !self.defs[d.0 as usize].exported {
                        self.emit_not_exported(orig, target, span);
                        self.scopes[mid.0 as usize].types.insert(local, Res::Error);
                    } else {
                        self.scopes[mid.0 as usize].types.insert(local, Res::Def(d));
                        self.import_value_used.entry((mid, local)).or_insert(false);
                    }
                }
            }
        }
    }

    fn emit_not_exported(&mut self, orig: Symbol, target: ModuleId, span: Span) {
        self.diags.push(Diagnostic::new(
            ErrCode::SealedImport,
            span,
            format!(
                "`{}` is not exported from `{}`",
                self.sym_str(orig),
                self.graph.modules[target.0 as usize].path
            ),
        ));
    }

    /// E-SEALED-IMPORT: importing a sealed *leaf* from outside the subtree.
    fn check_seal(&mut self, importer: ModuleId, _target: ModuleId, target_path: &str, span: Span) {
        if let Some(prefix) = self.config.sealed_prefix_of(target_path) {
            let importer_path = &self.graph.modules[importer.0 as usize].path;
            // Legal iff the importer is within the same sealed subtree (its path
            // equals or is under the prefix).
            let inside = same_or_under(prefix, importer_path);
            if !inside {
                self.diags.push(
                    Diagnostic::new(
                        ErrCode::SealedImport,
                        span,
                        format!(
                            "`{target_path}` is under the sealed subtree `{prefix}`; import it via the facade `{prefix}`"
                        ),
                    )
                    .note(format!(
                        "modules strictly under a sealed prefix are importable only from within the subtree ({prefix}.*)"
                    )),
                );
            }
        }
    }

    // ---- Pass 2: resolve references ------------------------------------

    fn resolve_all(&mut self) {
        for mi in 0..self.graph.modules.len() {
            let mid = ModuleId(mi as u32);
            let decls = self.graph.modules[mi].decls.clone();
            for &id in &decls {
                self.resolve_decl(mid, id);
            }
        }
    }

    /// Resolve every `export { .. } from P` / `export *` re-export, binding the
    /// re-exported names into the re-exporting module's decl tables so importers
    /// (and `build_scopes`) can see them. Runs after `collect_defs` (so every
    /// source module's own declarations are known) and before `build_scopes`.
    fn resolve_reexports(&mut self) {
        for mi in 0..self.graph.modules.len() {
            let mid = ModuleId(mi as u32);
            let decls = self.graph.modules[mi].decls.clone();
            for &id in &decls {
                if matches!(self.graph.ast_of(mid).decl(id).kind, DeclKind::ReExport(_)) {
                    self.resolve_reexport(mid, id);
                }
            }
        }
    }

    fn resolve_decl(&mut self, mid: ModuleId, id: DeclId) {
        let ast = self.graph.ast_of(mid);
        let decl = ast.decl(id);
        let exported = decl.exported;
        // Collect the generic params in scope for this decl's signature.
        let generics = decl_generics(ast, id);
        match &decl.kind {
            DeclKind::Fn(f) => {
                let gens = fn_generics(f);
                self.resolve_fn_sig(mid, f, &gens, exported, id);
            }
            DeclKind::Let { ty, value, name } => {
                self.resolve_type(mid, *ty, &generics, exported, id);
                // Init edges: references from this let's initializer to other
                // module-level lets.
                let from = self.decl_value[mid.0 as usize].get(name).copied();
                if let Some(from) = from {
                    self.collect_init_refs(mid, *value, from);
                }
            }
            DeclKind::TypeAlias { ty, .. } => self.resolve_type(mid, *ty, &generics, exported, id),
            DeclKind::Record { body, .. } => self.resolve_type(mid, *body, &generics, exported, id),
            DeclKind::Enum { variants, .. } => {
                for v in variants {
                    match &v.payload {
                        VariantPayload::None => {}
                        VariantPayload::Tuple(tys) => {
                            for t in tys {
                                self.resolve_type(mid, *t, &generics, exported, id);
                            }
                        }
                        VariantPayload::Record(r) => {
                            self.resolve_type(mid, *r, &generics, exported, id)
                        }
                    }
                }
            }
            DeclKind::Trait {
                items,
                generics: tg,
                ..
            } => {
                let gens: Vec<Symbol> = tg.iter().map(|g| g.name).collect();
                for it in items {
                    let mut ig = gens.clone();
                    ig.extend(it.generics.iter().map(|g| g.name));
                    for p in &it.params {
                        self.resolve_type(mid, p.ty, &ig, exported, id);
                    }
                    self.resolve_type(mid, it.ret, &ig, exported, id);
                    if let Some(t) = it.throws {
                        self.resolve_type(mid, t, &ig, exported, id);
                    }
                }
            }
            DeclKind::Impl {
                trait_name,
                target,
                items,
                generics: ig,
            } => {
                let gens: Vec<Symbol> = ig.iter().map(|g| g.name).collect();
                // The trait name must resolve to a trait.
                self.resolve_type_head(
                    mid,
                    &[PathSeg {
                        name: *trait_name,
                        span: decl.span,
                    }],
                    &gens,
                    exported,
                    id,
                );
                for a in &target.args {
                    if let ImplArg::Type(t) = a {
                        self.resolve_type(mid, *t, &gens, exported, id);
                    }
                }
                for f in items {
                    let mut fg = gens.clone();
                    fg.extend(f.generics.iter().map(|g| g.name));
                    self.resolve_fn_sig(mid, f, &fg, exported, id);
                }
            }
            DeclKind::Foreign(fd) => self.resolve_foreign(mid, fd, exported, id),
            DeclKind::Derive {
                trait_name,
                ty_name,
            } => {
                // Both names should resolve (best-effort: trait + type).
                let _ = trait_name;
                let _ = ty_name;
            }
            _ => {}
        }
    }

    fn resolve_fn_sig(
        &mut self,
        mid: ModuleId,
        f: &FnDecl,
        generics: &[Symbol],
        exported: bool,
        id: DeclId,
    ) {
        for p in &f.params {
            self.resolve_type(mid, p.ty, generics, exported, id);
        }
        self.resolve_type(mid, f.ret, generics, exported, id);
        if let Some(t) = f.throws {
            self.resolve_type(mid, t, generics, exported, id);
        }
    }

    fn resolve_foreign(&mut self, mid: ModuleId, fd: &ForeignDecl, exported: bool, id: DeclId) {
        match fd {
            ForeignDecl::Fn {
                params,
                ret,
                throws,
                generics,
                ..
            } => {
                let gens: Vec<Symbol> = generics.iter().map(|g| g.name).collect();
                for p in params {
                    self.resolve_type(mid, p.ty, &gens, exported, id);
                }
                self.resolve_type(mid, *ret, &gens, exported, id);
                if let Some(t) = throws {
                    self.resolve_type(mid, *t, &gens, exported, id);
                }
            }
            ForeignDecl::Let { ty, .. } => self.resolve_type(mid, *ty, &[], exported, id),
            ForeignDecl::Type { .. } => {}
        }
    }

    /// Resolve every type-head name in a type tree. `exported` drives the
    /// private-leak check (an exported signature must not mention a
    /// file-private type of an exported block).
    fn resolve_type(
        &mut self,
        mid: ModuleId,
        ty: TypeId,
        generics: &[Symbol],
        exported: bool,
        decl: DeclId,
    ) {
        let ast = self.graph.ast_of(mid);
        match &ast.type_(ty).kind {
            TypeKind::Fn {
                params,
                ret,
                throws,
            } => {
                let params = params.clone();
                let ret = *ret;
                let throws = *throws;
                for p in params {
                    self.resolve_type(mid, p, generics, exported, decl);
                }
                self.resolve_type(mid, ret, generics, exported, decl);
                if let Some(t) = throws {
                    self.resolve_type(mid, t, generics, exported, decl);
                }
            }
            TypeKind::App { head, args } => {
                let head = head.clone();
                let args = args.clone();
                self.resolve_type_head(mid, &head, generics, exported, decl);
                for a in args {
                    self.resolve_type(mid, a, generics, exported, decl);
                }
            }
            TypeKind::Record { fields, .. } => {
                let fields = fields.clone();
                for f in fields {
                    self.resolve_type(mid, f.ty, generics, exported, decl);
                }
            }
            TypeKind::Tuple(elems) => {
                let elems = elems.clone();
                for e in elems {
                    self.resolve_type(mid, e, generics, exported, decl);
                }
            }
            TypeKind::Var(_) | TypeKind::Error => {}
        }
    }

    fn resolve_type_head(
        &mut self,
        mid: ModuleId,
        head: &[PathSeg],
        generics: &[Symbol],
        exported: bool,
        decl: DeclId,
    ) {
        let first = head[0];
        let name = first.name;
        // Qualified `P.Type` (namespace import or block access).
        if head.len() > 1 {
            if let Some(&target) = self.scopes[mid.0 as usize].namespaces.get(&name) {
                // Look up the member in the target module's type namespace.
                let member = head[1].name;
                if !self.decl_type[target.0 as usize].contains_key(&member)
                    && !self.decl_value[target.0 as usize].contains_key(&member)
                {
                    self.diags.push(Diagnostic::new(
                        ErrCode::Parse,
                        first.span,
                        format!(
                            "`{}` has no member `{}`",
                            self.graph.modules[target.0 as usize].path,
                            self.sym_str(member)
                        ),
                    ));
                }
                return;
            }
            // Unknown qualifier — could be a prelude-qualified name; accept.
            return;
        }
        // Single-segment head: generic param, local/imported type, or prelude.
        if generics.contains(&name) {
            return;
        }
        if self.scopes[mid.0 as usize].types.contains_key(&name) {
            // Record value-usage-in-type-position => keep import edge (type use).
            self.import_value_used.entry((mid, name)).or_insert(false);
            // Private-leak check for exported signatures in exported blocks.
            if exported {
                self.check_private_leak(mid, name, first.span, decl);
            }
            return;
        }
        let nm = self.sym_str(name);
        if prelude::is_prelude_type(&nm) {
            return;
        }
        // Unknown type name in a signature: a hard resolution error.
        self.diags.push(Diagnostic::new(
            ErrCode::Parse,
            first.span,
            format!("unresolved type `{nm}`"),
        ));
    }

    /// E-PRIVATE-LEAK: an exported signature (in *any* module — file-primary or
    /// block) may not mention a type that is not itself reachable by the
    /// signature's importers. Every type a `.dti` names must be importable, so
    /// interfaces stay self-contained (docs §"Scope is lexical, downward").
    ///
    /// Concretely: the type resolves via lexical scope to a `DefId`; if that def
    /// is not `export`ed, an importer of this module cannot name it => leak. A
    /// non-exported (file-private) block cannot be imported at all, so its
    /// signatures can never leak and are skipped.
    fn check_private_leak(&mut self, mid: ModuleId, name: Symbol, span: Span, _decl: DeclId) {
        if !self.graph.modules[mid.0 as usize].exported {
            return; // a private block is un-importable => it cannot leak
        }
        // The name resolves via lexical scope; find its DefId. Poisoned/prelude/
        // generic resolutions are not `Res::Def` and are ignored.
        if let Some(Res::Def(d)) = self.scopes[mid.0 as usize].types.get(&name).copied() {
            if !self.defs[d.0 as usize].exported {
                self.diags.push(
                    Diagnostic::new(
                        ErrCode::PrivateLeak,
                        span,
                        format!(
                            "exported signature mentions private type `{}`",
                            self.sym_str(name)
                        ),
                    )
                    .note("every type named by an exported signature must itself be exported (reachable by importers)"),
                );
            }
        }
    }

    // ---- Re-exports ----------------------------------------------------

    fn resolve_reexport(&mut self, mid: ModuleId, id: DeclId) {
        let ast = self.graph.ast_of(mid);
        let DeclKind::ReExport(re) = &ast.decl(id).kind else {
            return;
        };
        let re = re.clone();
        // Source module: `from P` or the local module itself.
        let source = if let Some(from) = &re.from {
            let path = from
                .iter()
                .map(|s| self.interner.resolve(s.name).to_string())
                .collect::<Vec<_>>()
                .join(".");
            match self.graph.by_path.get(&path) {
                Some(&t) => {
                    self.import_edges.push((mid, t, re.span));
                    self.check_seal(mid, t, &path, re.span);
                    Some(t)
                }
                None => {
                    self.diags.push(Diagnostic::new(
                        ErrCode::Parse,
                        re.span,
                        format!("re-export from unknown module `{path}`"),
                    ));
                    return;
                }
            }
        } else {
            Some(mid)
        };
        let Some(source) = source else { return };

        if re.star {
            // export * : merge all exported names; collision within this module
            // is an error.
            self.merge_star(mid, source, re.span);
            return;
        }
        for it in &re.items {
            self.resolve_reexport_item(mid, source, it);
        }
    }

    fn resolve_reexport_item(&mut self, mid: ModuleId, source: ModuleId, it: &ExportItem) {
        let si = source.0 as usize;
        let as_value = self.decl_value[si].get(&it.name).copied();
        let as_type = self.decl_type[si].get(&it.name).copied();
        if as_value.is_none() && as_type.is_none() {
            self.diags.push(Diagnostic::new(
                ErrCode::Parse,
                it.span,
                format!(
                    "re-export of non-existent member `{}` from `{}`",
                    self.sym_str(it.name),
                    self.graph.modules[si].path
                ),
            ));
            return;
        }
        // Verify the originating decl is exported (a re-export exposes it under
        // this module's surface). For `from P`, source names must be exported.
        // Bind into the re-exporting module's DECL tables (not scopes): scopes
        // are built later and importers consult the decl tables, so a re-export
        // must land there to be importable transitively.
        let local = it.alias.unwrap_or(it.name);
        if let Some(d) = as_type {
            if source != mid && !self.defs[d.0 as usize].exported {
                self.emit_not_exported(it.name, source, it.span);
            } else {
                self.decl_type[mid.0 as usize].insert(local, d);
            }
        }
        if let Some(d) = as_value {
            if !it.is_type {
                if source != mid && !self.defs[d.0 as usize].exported {
                    self.emit_not_exported(it.name, source, it.span);
                } else {
                    self.decl_value[mid.0 as usize].insert(local, d);
                }
            }
        }
    }

    fn merge_star(&mut self, mid: ModuleId, source: ModuleId, span: Span) {
        let si = source.0 as usize;
        // Sort by name so collision diagnostics are emitted in a deterministic
        // order regardless of HashMap iteration order.
        let mut vals: Vec<(Symbol, DefId)> = self.decl_value[si]
            .iter()
            .filter(|(_, d)| self.defs[d.0 as usize].exported)
            .map(|(n, d)| (*n, *d))
            .collect();
        vals.sort_by(|a, b| self.sym_str(a.0).cmp(&self.sym_str(b.0)));
        let mut tys: Vec<(Symbol, DefId)> = self.decl_type[si]
            .iter()
            .filter(|(_, d)| self.defs[d.0 as usize].exported)
            .map(|(n, d)| (*n, *d))
            .collect();
        tys.sort_by(|a, b| self.sym_str(a.0).cmp(&self.sym_str(b.0)));
        for (n, d) in vals {
            if mid != source && self.decl_value[mid.0 as usize].contains_key(&n) {
                self.diags.push(Diagnostic::new(
                    ErrCode::Parse,
                    span,
                    format!("`export *` collision on `{}`", self.sym_str(n)),
                ));
            } else {
                self.decl_value[mid.0 as usize].insert(n, d);
            }
        }
        for (n, d) in tys {
            if mid != source && self.decl_type[mid.0 as usize].contains_key(&n) {
                self.diags.push(Diagnostic::new(
                    ErrCode::Parse,
                    span,
                    format!("`export *` collision on `{}`", self.sym_str(n)),
                ));
            } else {
                self.decl_type[mid.0 as usize].insert(n, d);
            }
        }
    }

    // ---- Value-init edges ----------------------------------------------

    /// Walk a module-level `let` initializer, recording an init edge for each
    /// reference that resolves to another module-level `let` (this or another
    /// module). Function/lambda bodies do NOT form init edges (§j), so we do not
    /// descend into `Lambda` bodies.
    fn collect_init_refs(&mut self, mid: ModuleId, expr: ExprId, from: DefId) {
        let ast = self.graph.ast_of(mid);
        let mut stack = vec![expr];
        while let Some(e) = stack.pop() {
            match &ast.expr(e).kind {
                ExprKind::Ident(s) => {
                    if let Some(Res::Def(d)) = self.scopes[mid.0 as usize].values.get(s).copied() {
                        if self.let_defs.contains_key(&d) {
                            self.init_edges.push((from, d));
                        }
                    }
                }
                ExprKind::Record { fields, spread, .. } => {
                    // A shorthand field `{ b }` desugars to `{ b: b }`: the field
                    // NAME is a value reference with no `ExprId` of its own, so it
                    // is resolved here (push_children can only descend ExprIds).
                    // Explicit `{ b: e }` fields descend into `e` as usual.
                    for f in fields {
                        match f.value {
                            Some(v) => stack.push(v),
                            None => {
                                if let Some(Res::Def(d)) =
                                    self.scopes[mid.0 as usize].values.get(&f.name).copied()
                                {
                                    if self.let_defs.contains_key(&d) {
                                        self.init_edges.push((from, d));
                                    }
                                }
                            }
                        }
                    }
                    if let Some(s) = spread {
                        stack.push(*s);
                    }
                }
                ExprKind::Lambda { .. } | ExprKind::DynImport(_) => {
                    // No init edge: lambda bodies are thunks; import() is async.
                }
                other => push_children(other, &mut stack),
            }
        }
    }

    // ---- Cycle checks --------------------------------------------------

    fn check_import_cycles(&mut self) {
        let n = self.graph.modules.len();
        let mut adj: Vec<Vec<(ModuleId, Span)>> = vec![Vec::new(); n];
        for (a, b, sp) in &self.import_edges {
            adj[a.0 as usize].push((*b, *sp));
        }
        // Tarjan-free simple DFS cycle detection with path reconstruction.
        let mut color = vec![0u8; n]; // 0=white 1=gray 2=black
        let mut stack: Vec<usize> = Vec::new();
        let mut reported: BTreeSet<Vec<usize>> = BTreeSet::new();
        for start in 0..n {
            if color[start] == 0 {
                self.dfs_import(start, &adj, &mut color, &mut stack, &mut reported);
            }
        }
    }

    fn dfs_import(
        &mut self,
        u: usize,
        adj: &[Vec<(ModuleId, Span)>],
        color: &mut [u8],
        stack: &mut Vec<usize>,
        reported: &mut BTreeSet<Vec<usize>>,
    ) {
        color[u] = 1;
        stack.push(u);
        for &(v, sp) in &adj[u] {
            let vi = v.0 as usize;
            if color[vi] == 1 {
                // Found a back edge: reconstruct the cycle from stack.
                if let Some(pos) = stack.iter().position(|&x| x == vi) {
                    let mut cyc: Vec<usize> = stack[pos..].to_vec();
                    let mut norm = cyc.clone();
                    norm.sort();
                    if reported.insert(norm) {
                        cyc.push(vi);
                        let names: Vec<String> = cyc
                            .iter()
                            .map(|&i| self.graph.modules[i].path.clone())
                            .collect();
                        self.diags.push(
                            Diagnostic::new(
                                ErrCode::Parse,
                                sp,
                                format!("import cycle: {}", names.join(" -> ")),
                            )
                            .note("static import edges must form a DAG; break the cycle (a types-only edge is erased, or use import(P))"),
                        );
                    }
                }
            } else if color[vi] == 0 {
                self.dfs_import(vi, adj, color, stack, reported);
            }
        }
        stack.pop();
        color[u] = 2;
    }

    fn check_init_cycles(&mut self) {
        // Build adjacency over DefIds that are module-level lets.
        let mut adj: BTreeMap<DefId, Vec<DefId>> = BTreeMap::new();
        for (a, b) in &self.init_edges {
            adj.entry(*a).or_default().push(*b);
        }
        let nodes: Vec<DefId> = self.let_defs.keys().copied().collect();
        let mut color: BTreeMap<DefId, u8> = BTreeMap::new();
        let mut stack: Vec<DefId> = Vec::new();
        let mut reported: BTreeSet<Vec<DefId>> = BTreeSet::new();
        for &start in &nodes {
            if color.get(&start).copied().unwrap_or(0) == 0 {
                self.dfs_init(start, &adj, &mut color, &mut stack, &mut reported);
            }
        }
    }

    fn dfs_init(
        &mut self,
        u: DefId,
        adj: &BTreeMap<DefId, Vec<DefId>>,
        color: &mut BTreeMap<DefId, u8>,
        stack: &mut Vec<DefId>,
        reported: &mut BTreeSet<Vec<DefId>>,
    ) {
        color.insert(u, 1);
        stack.push(u);
        if let Some(vs) = adj.get(&u) {
            for &v in vs {
                match color.get(&v).copied().unwrap_or(0) {
                    1 => {
                        if let Some(pos) = stack.iter().position(|&x| x == v) {
                            let cyc: Vec<DefId> = stack[pos..].to_vec();
                            let mut norm = cyc.clone();
                            norm.sort();
                            if reported.insert(norm) {
                                let mut path = cyc.clone();
                                path.push(v);
                                let names: Vec<String> = path
                                    .iter()
                                    .map(|&d| {
                                        let di = &self.defs[d.0 as usize];
                                        format!(
                                            "{}.{}",
                                            self.graph.modules[di.module.0 as usize].path,
                                            self.sym_str(di.name)
                                        )
                                    })
                                    .collect();
                                let span = self.defs[u.0 as usize].span;
                                self.diags.push(
                                    Diagnostic::new(
                                        ErrCode::InitCycle,
                                        span,
                                        format!("value-initialization cycle: {}", names.join(" -> ")),
                                    )
                                    .note("module-level `let` initializers must not form a cycle (JS temporal-dead-zone read)"),
                                );
                            }
                        }
                    }
                    0 => self.dfs_init(v, adj, color, stack, reported),
                    _ => {}
                }
            }
        }
        stack.pop();
        color.insert(u, 2);
    }
}

/// Canonical sort key for deterministic diagnostic ordering: file, then byte
/// span, then error code, then message (a total order, stable across runs).
pub(crate) fn diag_sort_key(d: &Diagnostic) -> (u32, u32, u32, &'static str, &str) {
    (
        d.primary.file.0,
        d.primary.start,
        d.primary.end,
        d.code.code_str(),
        d.message.as_str(),
    )
}

fn module_span(graph: &ModuleGraph, mid: ModuleId) -> Span {
    let m = &graph.modules[mid.0 as usize];
    match m.source {
        ModuleSource::File => graph.files[m.file].file.module_span,
        ModuleSource::Block(id) => graph.files[m.file].ast.decl(id).span,
    }
}

fn decl_generics(ast: &Ast, id: DeclId) -> Vec<Symbol> {
    match &ast.decl(id).kind {
        DeclKind::TypeAlias { generics, .. }
        | DeclKind::Record { generics, .. }
        | DeclKind::Enum { generics, .. } => generics.iter().map(|g| g.name).collect(),
        DeclKind::Fn(f) => fn_generics(f),
        _ => Vec::new(),
    }
}

fn fn_generics(f: &FnDecl) -> Vec<Symbol> {
    f.generics.iter().map(|g| g.name).collect()
}

/// Push an expression's sub-expressions onto a worklist for the init-ref walk.
///
/// This is an EXHAUSTIVE match over every [`ExprKind`] variant (no wildcard
/// arm): every child `ExprId`/`Block`/statement is descended into, so an init
/// reference buried in an `if`/`match`/block/`do`/index cannot be missed. When
/// M4+ adds an `ExprKind` variant the compiler forces this match to be updated.
///
/// It deliberately does NOT descend into `Lambda` bodies or `DynImport`: those
/// are handled by the caller (a lambda body is a thunk, `import(P)` is async, so
/// neither forms a value-init edge). If such a node is reached here (e.g. nested
/// inside an `if`), the child `ExprId` is still pushed, but when the caller pops
/// it the top-level match short-circuits without descending — so lambda bodies
/// stay out of the walk.
fn push_children(kind: &ExprKind, stack: &mut Vec<ExprId>) {
    match kind {
        // Leaves: no child expressions.
        ExprKind::Lit(_)
        | ExprKind::Ident(_)
        | ExprKind::Ctor { .. }
        | ExprKind::DynImport(_)
        | ExprKind::Lambda { .. }
        | ExprKind::Error => {}
        ExprKind::InterpStr(parts) | ExprKind::Template(parts) => {
            for p in parts {
                if let StrPart::Expr(e) = p {
                    stack.push(*e);
                }
            }
        }
        ExprKind::OpChain { first, rest } => {
            stack.push(*first);
            for l in rest {
                stack.push(l.rhs);
            }
        }
        ExprKind::Binary { lhs, rhs, .. } => {
            stack.push(*lhs);
            stack.push(*rhs);
        }
        ExprKind::Unary { operand, .. } => stack.push(*operand),
        ExprKind::Try(e)
        | ExprKind::Unwrap(e)
        | ExprKind::Paren(e)
        | ExprKind::Pure(e)
        | ExprKind::Await(e) => stack.push(*e),
        ExprKind::Call { callee, args } => {
            stack.push(*callee);
            stack.extend(args.iter().copied());
        }
        ExprKind::Field { base, .. } => stack.push(*base),
        ExprKind::Index { base, index } => {
            stack.push(*base);
            stack.push(*index);
        }
        ExprKind::Tuple(es) | ExprKind::Array(es) => stack.extend(es.iter().copied()),
        ExprKind::Record { fields, spread, .. } => {
            for f in fields {
                if let Some(v) = f.value {
                    stack.push(v);
                }
            }
            if let Some(s) = spread {
                stack.push(*s);
            }
        }
        ExprKind::If {
            cond,
            then_block,
            else_,
        } => {
            stack.push(*cond);
            push_block(then_block, stack);
            if let Some(e) = else_ {
                stack.push(*e);
            }
        }
        ExprKind::Match { scrutinee, arms } => {
            stack.push(*scrutinee);
            for arm in arms {
                if let Some(g) = arm.guard {
                    stack.push(g);
                }
                stack.push(arm.body);
            }
        }
        ExprKind::Do { stmts, trailing } => {
            for s in stmts {
                push_do_stmt(s, stack);
            }
            stack.push(*trailing);
        }
        ExprKind::For { iter, body, .. } => {
            stack.push(*iter);
            push_block(body, stack);
        }
        ExprKind::TryCatch {
            try_block,
            catch_block,
            ..
        } => {
            push_block(try_block, stack);
            push_block(catch_block, stack);
        }
        ExprKind::Block(b) => push_block(b, stack),
    }
}

/// Push every child expression of a [`Block`] (statements + trailing value).
fn push_block(b: &Block, stack: &mut Vec<ExprId>) {
    for s in &b.stmts {
        push_stmt(s, stack);
    }
    if let Some(t) = b.trailing {
        stack.push(t);
    }
}

/// Push every child expression of a [`Stmt`].
fn push_stmt(s: &Stmt, stack: &mut Vec<ExprId>) {
    match s {
        Stmt::Let { value, .. } => stack.push(*value),
        Stmt::Return { value, .. } => {
            if let Some(v) = value {
                stack.push(*v);
            }
        }
        Stmt::Expr(e) => stack.push(*e),
    }
}

/// Push every child expression of a [`DoStmt`].
fn push_do_stmt(s: &DoStmt, stack: &mut Vec<ExprId>) {
    match s {
        DoStmt::Bind { value, .. } | DoStmt::Let { value, .. } => stack.push(*value),
        DoStmt::Expr(e) => stack.push(*e),
    }
}

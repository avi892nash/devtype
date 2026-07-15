//! Per-module ES-module emission from the typed HIR (`docs/reference/js-output.md`).
//!
//! Slice A emitted the effect-free core (module shell, functions, records,
//! enums + `match`, literals + interpolation, lambdas, operators, `!` unwrap,
//! monomorphic trait dictionaries and their calls). Slice B (this file, now)
//! completes it with the EFFECT lowerings: the four flat `do` forms plus the
//! user-monad `bind`/`pure` chain ([`Emitter::emit_do_tail`]), `?` propagation
//! per the C1–C9 table ([`Emitter::lower_qmark`]), the `throws`/`try` catch
//! fence (the `try`/`catch` block lowering), the `async`/`await` calling convention,
//! foreign normalization glue ([`Emitter::emit_foreign_wrapper`]), and
//! trait-dictionary threading for bound-polymorphic calls
//! ([`Emitter::dict_args_for_call`]).

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};

use devtype_base::{DefId, Interner, Symbol};
use devtype_syntax::ast::*;

use devtype_check::hir::{DoKind, HirTables, LitVal, QMarkTarget, Resolution};
use devtype_check::{Analysis, ModuleId, Signature, TypeInfo};
use devtype_types::ty::Ty;

use crate::names::{decode_escapes, dict_name, js_ident, js_string, template_run};

/// Prelude value primitives that resolve to a std module member but ride the
/// prelude (no source `import`), so the emitter must synthesize their import
/// from the OWNING std module's JS when a body references one. These are plain
/// std functions now — there is no `@devtype/runtime` package (PRIM model,
/// docs/proposals/js-alignment-revision.md item 12). See [`Emitter::prim_home`].
const RUNTIME_PRIMS: &[&str] = &[
    "println",
    "parseInt",
    "intToString",
    "numberToString",
    "okOr",
];

/// The nominal head names treated as JS primitives for `==`/`++` lowering.
const PRIMS: &[&str] = &["Int", "Number", "String", "Bool", "Char"];

/// A `(ast, tables)` bundle threaded through expression lowering.
#[derive(Clone, Copy)]
struct Src<'a> {
    ast: &'a Ast,
    tables: &'a HirTables,
}

/// The JS emitter over a checked project.
pub struct Emitter<'a> {
    a: &'a Analysis,
    ti: &'a TypeInfo,
    itn: &'a Interner,
    /// Per-function fresh-temp counter (`_r0`, `_r1`, …).
    tmp: Cell<u32>,
    /// Synthesized prelude/kernel imports for the module currently emitting:
    /// JS module specifier -> the set of names to import from it. Kernel members
    /// come from the shared `./std/prim.ffi.js` companion; prelude prims come
    /// from their owning std module (`./std/console.js`, …).
    extra_imports: RefCell<BTreeMap<String, BTreeSet<String>>>,
    /// `(module, value-name) -> DefId`.
    value_def: HashMap<(ModuleId, Symbol), DefId>,
    /// `DefId -> index into ti.typed.decls`.
    decl_tables: HashMap<DefId, usize>,
    /// Every declared enum-variant name, so a `ctor`-formed record literal can
    /// be told from a record-type construction (the checker types both
    /// structurally, so the type head alone does not distinguish them).
    variant_names: BTreeSet<Symbol>,
    /// Trait method name -> every trait `DefId` declaring a method of that name
    /// (sorted; method names are not globally unique — std's derive traits
    /// declare `show`/`eq`/… too). Used to route bound-polymorphic and
    /// permissively-typed method calls through the right dictionary.
    trait_methods: HashMap<Symbol, Vec<DefId>>,
    /// The module currently emitting (set by `emit_module`).
    cur_module: Cell<u32>,
    /// Cross-module value def-names referenced in the current module's body
    /// (drives which named imports the module needs).
    referenced_defs: RefCell<BTreeSet<String>>,
    /// Type/namespace names referenced as `Ns.member` in the current body
    /// (drives namespace imports like `import { Ref }`).
    referenced_ns: RefCell<BTreeSet<String>>,
    /// The current function/method's dictionary parameters: `trait DefId` ->
    /// the JS parameter name (`$Area`) threaded for a bound-polymorphic body.
    dict_params: RefCell<HashMap<DefId, String>>,
    /// Cross-module DICTIONARY imports the current module's body produced
    /// (`Xm.A -> {Show_Point}`): the orphan-home module of each concrete
    /// instance referenced from another module. Printed as import lines and
    /// recorded as sidecar `value_imports` edges.
    dict_modules: RefCell<BTreeMap<String, BTreeSet<String>>>,
}

impl<'a> Emitter<'a> {
    /// Build an emitter over a checked project.
    pub fn new(a: &'a Analysis, ti: &'a TypeInfo, itn: &'a Interner) -> Emitter<'a> {
        let mut value_def = HashMap::new();
        for (i, d) in a.resolved.defs.iter().enumerate() {
            if matches!(d.kind, devtype_check::DefKind::Value) {
                value_def
                    .entry((d.module, d.name))
                    .or_insert(DefId(i as u32));
            }
        }
        let mut decl_tables = HashMap::new();
        for (i, td) in ti.typed.decls.iter().enumerate() {
            decl_tables.insert(td.def, i);
        }
        let mut variant_names = BTreeSet::new();
        let mut trait_methods = HashMap::new();
        for (d, sig) in ti.sigs.iter() {
            match sig {
                Signature::Enum { variants, .. } => {
                    for (name, _) in variants {
                        variant_names.insert(*name);
                    }
                }
                Signature::Trait(ts) => {
                    for item in &ts.items {
                        trait_methods
                            .entry(item.name)
                            .or_insert_with(Vec::new)
                            .push(*d);
                    }
                }
                _ => {}
            }
        }
        for v in trait_methods.values_mut() {
            v.sort();
            v.dedup();
        }
        Emitter {
            a,
            ti,
            itn,
            tmp: Cell::new(0),
            extra_imports: RefCell::new(BTreeMap::new()),
            value_def,
            decl_tables,
            variant_names,
            trait_methods,
            cur_module: Cell::new(0),
            referenced_defs: RefCell::new(BTreeSet::new()),
            referenced_ns: RefCell::new(BTreeSet::new()),
            dict_params: RefCell::new(HashMap::new()),
            dict_modules: RefCell::new(BTreeMap::new()),
        }
    }

    // ---- small helpers -------------------------------------------------

    fn sym(&self, s: Symbol) -> String {
        self.itn.resolve(s).to_string()
    }

    fn def_name(&self, d: DefId) -> String {
        self.ti
            .names
            .get(&d)
            .cloned()
            .unwrap_or_else(|| format!("_def{}", d.0))
    }

    fn fresh(&self) -> String {
        let n = self.tmp.get();
        self.tmp.set(n + 1);
        format!("_r{n}")
    }

    /// The JS import specifier a prelude/kernel member is imported FROM. Kernel
    /// members share the one `Std.Prim` companion (by identity); the prelude
    /// prims come from their owning std module's emitted JS (same `./std/<mod>.js`
    /// mirror scheme as any std import). `None` for a non-prim name.
    ///
    /// These specifiers are ROOT-RELATIVE by M7 convention — an emitted module
    /// is assumed to sit beside a `std/` directory (and a `runtime.js`). The M9
    /// bundler ([`devtype_bundle`]) materializes the real output layout and
    /// rewrites every specifier depth-aware from each chunk file's actual
    /// location, so a NESTED module (`App.Editor.Mount`) becomes runnable once
    /// bundled. Do NOT add depth logic here — the root-relative form is the
    /// stable contract the bundler's rewrite keys off of.
    fn prim_home(name: &str) -> Option<&'static str> {
        Some(match name {
            "DevTypeRaise" | "DevTypePanic" | "normalizeRaise" | "JsError" => "./std/prim.ffi.js",
            "println" => "./std/console.js",
            "parseInt" | "intToString" | "numberToString" => "./std/number.js",
            "okOr" => "./std/option.js",
            // The chunk loader is a bundler-owned asset (`runtime.js`); a module
            // with an `import(P)` site pulls `__devtypeImport` from it. The entry
            // chunk additionally wires `__devtypeInitManifest` (bundler glue).
            "__devtypeImport" | "__devtypeInitManifest" => "./runtime.js",
            _ => return None,
        })
    }

    /// Record that the current module references a prelude/kernel member, so an
    /// `import { name } from "<home>"` line is synthesized. A std module that
    /// OWNS a prim references it locally (no self-import).
    fn use_prim(&self, name: &str) {
        let Some(home) = Self::prim_home(name) else {
            return;
        };
        if home == self.cur_module_specifier() {
            return;
        }
        self.extra_imports
            .borrow_mut()
            .entry(home.to_string())
            .or_default()
            .insert(name.to_string());
    }

    /// The `./std/<mod>.js` mirror specifier for a module (segments lowercased,
    /// joined by `/`) — the same root-relative form as [`Self::mirror_path`].
    fn module_specifier(&self, mid: ModuleId) -> String {
        let segs: Vec<String> = self
            .a
            .graph
            .module(mid)
            .path
            .split('.')
            .map(|s| s.to_lowercase())
            .collect();
        format!("./{}.js", segs.join("/"))
    }

    /// The specifier the current module would be imported by (its own mirror
    /// path), used to suppress a self-import.
    fn cur_module_specifier(&self) -> String {
        self.module_specifier(self.cur_mid())
    }

    /// Whether the current module has a source `import` that binds `name` (by its
    /// original exported name or a namespace alias). Prelude values ride in with
    /// no source import, so a cross-module value reference that is NOT source-
    /// imported must have its import synthesized (see [`Self::value_name`]).
    fn name_source_imported(&self, name: &str) -> bool {
        let file = self.a.graph.file_of(self.cur_mid());
        file.imports.iter().any(|imp| match &imp.tail {
            Some(ImportTail::Items(items)) => items.iter().any(|it| self.sym(it.name) == name),
            Some(ImportTail::Alias(sym)) => self.sym(*sym) == name,
            None => false,
        })
    }

    /// The module a def belongs to.
    fn def_module(&self, d: DefId) -> ModuleId {
        self.a.resolved.defs[d.0 as usize].module
    }

    /// The current module id.
    fn cur_mid(&self) -> ModuleId {
        ModuleId(self.cur_module.get())
    }

    /// The head constructor `DefId` of a type, if it has one.
    fn ty_head_def(&self, t: &Ty) -> Option<DefId> {
        match t {
            Ty::Ctor { head, .. } => Some(*head),
            _ => None,
        }
    }

    /// The nominal head name of a type, if any.
    fn ty_head(&self, t: &Ty) -> Option<String> {
        self.ty_head_def(t).map(|d| self.def_name(d))
    }

    /// The `Eq` dictionary name for a head type, if a coherent instance exists.
    fn eq_dict_for(&self, head: &str) -> Option<String> {
        self.ti.instances.keys().find_map(|(tr, h)| {
            if self.def_name(*tr) == "Eq" && self.def_name(*h) == head {
                Some(self.instance_dict(*tr, *h))
            } else {
                None
            }
        })
    }

    /// The dictionary parameter threaded into the current body for the trait
    /// that owns `method` (e.g. `"eq"`→Eq, `"cmp"`→Ord, `"append"`→Semigroup),
    /// when this body is bound-polymorphic in that trait. This is how the
    /// `== != < <= > >= ++` operators, applied to a bound-generic operand, route
    /// through the passed dictionary (`$Eq.eq(a, b)`, `$Ord.cmp(a, b)`, …) — the
    /// same dictionary path as any trait-method call — while monomorphic uses on
    /// primitives keep emitting native JS operators.
    fn generic_dict(&self, method: &str) -> Option<String> {
        let candidates = self.trait_methods.get(&self.itn.intern(method))?;
        let dp = self.dict_params.borrow();
        candidates.iter().find_map(|td| dp.get(td).cloned())
    }

    /// Resolve the dictionary JS expression for `trait_def` at a concrete or
    /// bound type `ty`: a coherent instance (`Area_Shape`) when the head is
    /// known and has one, else the enclosing body's threaded dict param
    /// (`$Area`).
    fn dict_for(&self, trait_def: DefId, ty: &Ty) -> Option<String> {
        if let Some(head) = self.ty_head_def(ty) {
            if self.ti.instances.contains_key(&(trait_def, head)) {
                return Some(self.instance_dict(trait_def, head));
            }
        }
        self.dict_params.borrow().get(&trait_def).cloned()
    }

    /// The dictionary expression for a CONCRETE coherent instance — and, when
    /// the instance lives in another module (the orphan-rule home), synthesize
    /// the cross-module `import {{ Trait_Head }}` edge. Impl visibility is
    /// derived (doc §a): the owning module exports the dictionary iff its trait
    /// or head type is `export`, so the import resolves.
    fn instance_dict(&self, trait_def: DefId, head: DefId) -> String {
        let dn = dict_name(&self.def_name(trait_def), &self.def_name(head));
        if let Some(row) = self.ti.instances.get(&(trait_def, head)) {
            if row.module != self.cur_mid() {
                let target = self.a.graph.module(row.module).path.clone();
                let spec = self.module_mirror(&target);
                self.extra_imports
                    .borrow_mut()
                    .entry(spec)
                    .or_default()
                    .insert(dn.clone());
                self.dict_modules
                    .borrow_mut()
                    .entry(target)
                    .or_default()
                    .insert(dn.clone());
            }
        }
        dn
    }

    /// The `./a/b/c.js` mirror specifier for a dotted module-path string.
    fn module_mirror(&self, path: &str) -> String {
        let segs: Vec<String> = path.split('.').map(|s| s.to_lowercase()).collect();
        format!("./{}.js", segs.join("/"))
    }

    /// Whether the impl at `(trait_def, head)` is PUBLIC by the derived rule
    /// (doc §a): its trait or its head type is `export`. Synthetic builtin defs
    /// (out of the resolver's def table) count as exported.
    fn impl_is_public(&self, trait_def: DefId, head: DefId) -> bool {
        let exported = |d: DefId| {
            self.a
                .resolved
                .defs
                .get(d.0 as usize)
                .map(|i| i.exported)
                .unwrap_or(true)
        };
        exported(trait_def) || exported(head)
    }

    /// The instance-table key for the impl declared in `mid` as
    /// `impl <tname><<hname>>`, if the checker registered it.
    fn impl_key(&self, mid: ModuleId, tname: &str, hname: &str) -> Option<(DefId, DefId)> {
        self.ti.instances.iter().find_map(|((tr, hd), row)| {
            if row.module == mid && self.def_name(*tr) == tname && self.def_name(*hd) == hname {
                Some((*tr, *hd))
            } else {
                None
            }
        })
    }

    /// The `FnSig` of a value def, if it is a function/ctor.
    fn fn_sig(&self, d: DefId) -> Option<&'a devtype_check::FnSig> {
        match self.ti.sigs.get(&d)? {
            Signature::Fn(fs) | Signature::Ctor(fs) => Some(fs),
            _ => None,
        }
    }

    fn res_at(&self, s: Src, e: ExprId) -> Option<Resolution> {
        s.tables.resolutions.get(&e).cloned()
    }

    /// The nominal head name of an expression's type, if any.
    fn head_name(&self, s: Src, e: ExprId) -> Option<String> {
        match s.tables.expr_ty.get(&e) {
            Some(Ty::Ctor { head, .. }) => Some(self.def_name(*head)),
            _ => None,
        }
    }

    fn ctor_arity(&self, d: DefId, name: &str) -> usize {
        match self.ti.sigs.get(&d) {
            Some(Signature::Ctor(f)) => f.params.len(),
            _ => match name {
                "Some" | "Ok" | "Err" => 1,
                _ => 0,
            },
        }
    }

    // ================================================================
    // Project / module drivers
    // ================================================================

    /// Emit every discovered module, keyed by module path. Modules that produce
    /// no top-level bindings (pure type/interface modules) are omitted.
    pub fn emit_project(&self) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        for mi in 0..self.a.graph.modules.len() {
            let mid = ModuleId(mi as u32);
            let js = self.emit_module(mid);
            out.insert(self.a.graph.module(mid).path.clone(), js);
        }
        out
    }

    /// Emit one module to a JS ES-module string.
    pub fn emit_module(&self, mid: ModuleId) -> String {
        self.extra_imports.borrow_mut().clear();
        self.referenced_defs.borrow_mut().clear();
        self.referenced_ns.borrow_mut().clear();
        self.dict_modules.borrow_mut().clear();
        self.cur_module.set(mid.0);
        let default_ast;
        let ast = match self.ti.reassociated.get(&mid) {
            Some(a) => a,
            None => {
                default_ast = self.a.graph.ast_of(mid).clone();
                &default_ast
            }
        };

        let mut body = String::new();
        let mut exports: Vec<String> = Vec::new();
        let mut module_imports: Vec<String> = Vec::new();

        let decls = self.a.graph.module(mid).decls.clone();
        for did in decls.iter().copied() {
            self.tmp.set(0);
            let decl = ast.decl(did);
            let exported = decl.exported;
            match &decl.kind {
                DeclKind::Enum { name, variants, .. } => {
                    self.emit_enum(*name, variants, ast, &mut body, exported, &mut exports);
                }
                DeclKind::Fn(f) => {
                    if let MethodName::Ident(fname) = f.name {
                        let s = self.emit_fn(fname, f, ast, mid);
                        body.push_str(&s);
                        body.push('\n');
                        if exported {
                            exports.push(js_ident(&self.sym(fname)));
                        }
                    }
                }
                DeclKind::Let { name, value, .. } => {
                    let s = self.emit_let(*name, *value, ast, mid);
                    body.push_str(&s);
                    body.push('\n');
                    if exported {
                        exports.push(js_ident(&self.sym(*name)));
                    }
                }
                DeclKind::Impl {
                    trait_name,
                    target,
                    items,
                    ..
                } => {
                    let s = self.emit_impl(*trait_name, target, items, ast, mid);
                    body.push_str(&s);
                    body.push('\n');
                    // Impl visibility is DERIVED (doc §a): the dictionary is
                    // public iff its trait or its head type is `export`, so
                    // cross-module bounded-generic callers can import it.
                    let tname = self.sym(*trait_name);
                    let hname = self.sym(target.head);
                    if let Some((tr, hd)) = self.impl_key(mid, &tname, &hname) {
                        if self.impl_is_public(tr, hd) {
                            exports.push(dict_name(&tname, &hname));
                        }
                    }
                }
                DeclKind::Foreign(fd) => {
                    self.emit_foreign_wrapper(fd, &mut body);
                }
                // Type-only / handled-elsewhere declarations emit nothing.
                _ => {}
            }
        }

        // Foreign members are grouped into one companion `import` line (per
        // module, `docs/guide/16-ffi.md`); colored/async members import
        // their RAW binding aliased `__ffi_<name>` and get a firewall wrapper.
        // Computed after the body so "used" reflects real references. Static
        // named imports likewise key off what the body referenced (M3's
        // value-vs-type flags are conservative; the emitted references are
        // ground truth).
        self.emit_foreign_import(mid, ast, &decls, &mut module_imports, &mut exports);
        self.emit_imports(mid, &mut module_imports);

        // Header + synthesized prelude/kernel imports + module imports + body +
        // exports. A module that uses NOTHING from std (`export function main()
        // -> Unit { }`) emits with ZERO imports — there is no runtime line.
        let mut out = String::new();
        out.push_str(&format!(
            "// Generated from module {} by DevType.\n",
            self.a.graph.module(mid).path
        ));
        let extra = self.extra_imports.borrow();
        for (home, names) in extra.iter() {
            let names: Vec<String> = names.iter().cloned().collect();
            out.push_str(&format!(
                "import {{ {} }} from \"{}\";\n",
                names.join(", "),
                home
            ));
        }
        drop(extra);
        for imp in &module_imports {
            out.push_str(imp);
            out.push('\n');
        }
        if !out.ends_with("\n\n") {
            out.push('\n');
        }
        out.push_str(&body);
        if !exports.is_empty() {
            out.push_str(&format!("\nexport {{ {} }};\n", exports.join(", ")));
        }
        out
    }

    // ================================================================
    // Reference sidecar (M9) — see `crate::refs`.
    // ================================================================

    /// Produce the per-module reference sidecar for the whole project. This
    /// re-runs the emitter's resolution-aware lowering into a throwaway buffer
    /// and snapshots the reference sets — it emits **no** JS and does not affect
    /// [`Emitter::emit_module`] output.
    pub fn emit_refs(&self) -> crate::refs::ProjectRefs {
        let mut modules = BTreeMap::new();
        let mut dyn_targets = BTreeSet::new();
        // `import(P)` sites live in the file expression arenas; walk each file
        // once (blocks share their file's arena, so gate on the file primary).
        for mi in 0..self.a.graph.modules.len() {
            let mid = ModuleId(mi as u32);
            let refs = self.module_refs(mid);
            modules.insert(refs.path.clone(), refs);
        }
        // Attribute each `import(P)` site to its file-primary module (block sites
        // share the file arena, so the primary is the coarsest sound owner).
        for fi in 0..self.a.graph.files.len() {
            let primary = self
                .a
                .graph
                .modules
                .iter()
                .find(|m| m.file == fi && !m.is_block)
                .map(|m| m.path.clone());
            let ast = &self.a.graph.files[fi].ast;
            for i in 0..ast.expr_count() {
                if let ExprKind::DynImport(path) = &ast.expr(ExprId(i as u32)).kind {
                    let t = self.path_dotted(path);
                    dyn_targets.insert(t.clone());
                    if let Some(p) = &primary {
                        if let Some(mr) = modules.get_mut(p) {
                            mr.dyn_targets.insert(t);
                        }
                    }
                }
            }
        }
        crate::refs::ProjectRefs {
            modules,
            dyn_targets,
        }
    }

    /// A dotted `ModulePath` string from a parsed path.
    fn path_dotted(&self, path: &[PathSeg]) -> String {
        path.iter()
            .map(|s| self.sym(s.name))
            .collect::<Vec<_>>()
            .join(".")
    }

    /// The reference sidecar for one module.
    fn module_refs(&self, mid: ModuleId) -> crate::refs::ModuleRefs {
        use crate::refs::{DeclRef, ImportEdge, ModuleRefs, ReexportEdge};
        self.extra_imports.borrow_mut().clear();
        self.referenced_defs.borrow_mut().clear();
        self.referenced_ns.borrow_mut().clear();
        self.dict_modules.borrow_mut().clear();
        self.cur_module.set(mid.0);
        let default_ast;
        let ast = match self.ti.reassociated.get(&mid) {
            Some(a) => a,
            None => {
                default_ast = self.a.graph.ast_of(mid).clone();
                &default_ast
            }
        };
        let decls = self.a.graph.module(mid).decls.clone();
        let mut decl_refs: Vec<DeclRef> = Vec::new();
        let mut reexports: Vec<ReexportEdge> = Vec::new();
        let mut has_companion = false;

        // Snapshot of the module-level reference set before a declaration, so
        // the delta after it is exactly that declaration's references. The set
        // only grows within a module, so a set-difference is the per-decl slice.
        let snapshot = || self.referenced_defs.borrow().clone();
        let delta = |before: &BTreeSet<String>| -> BTreeSet<String> {
            self.referenced_defs
                .borrow()
                .difference(before)
                .cloned()
                .collect()
        };

        for did in decls.iter().copied() {
            self.tmp.set(0);
            let decl = ast.decl(did);
            let exported = decl.exported;
            match &decl.kind {
                DeclKind::Fn(f) => {
                    if let MethodName::Ident(fname) = f.name {
                        let before = snapshot();
                        let _ = self.emit_fn(fname, f, ast, mid);
                        decl_refs.push(DeclRef {
                            name: js_ident(&self.sym(fname)),
                            exported,
                            always_live: false,
                            refs: delta(&before),
                        });
                    }
                }
                DeclKind::Let { name, value, .. } => {
                    let before = snapshot();
                    let _ = self.emit_let(*name, *value, ast, mid);
                    decl_refs.push(DeclRef {
                        name: js_ident(&self.sym(*name)),
                        exported,
                        always_live: false,
                        refs: delta(&before),
                    });
                }
                DeclKind::Enum { variants, .. } => {
                    // Constructors are pure literals (no references); each
                    // variant is its own live-or-dead binding, always retained
                    // (a dead variant of a live enum is not a name-walk drop).
                    for v in variants {
                        decl_refs.push(DeclRef {
                            name: js_ident(&self.sym(v.name)),
                            exported: exported || v.exported,
                            always_live: true,
                            refs: BTreeSet::new(),
                        });
                    }
                }
                DeclKind::Impl {
                    trait_name,
                    target,
                    items,
                    ..
                } => {
                    let before = snapshot();
                    let _ = self.emit_impl(*trait_name, target, items, ast, mid);
                    let tname = self.sym(*trait_name);
                    let hname = self.sym(target.head);
                    let public = self
                        .impl_key(mid, &tname, &hname)
                        .map(|(tr, hd)| self.impl_is_public(tr, hd))
                        .unwrap_or(false);
                    decl_refs.push(DeclRef {
                        name: dict_name(&tname, &hname),
                        exported: public,
                        always_live: true,
                        refs: delta(&before),
                    });
                }
                DeclKind::Foreign(fd) => {
                    has_companion = true;
                    let name = match fd {
                        ForeignDecl::Fn { name, .. } | ForeignDecl::Let { name, .. } => *name,
                        ForeignDecl::Type { .. } => continue,
                    };
                    let before = snapshot();
                    let mut scratch = String::new();
                    self.emit_foreign_wrapper(fd, &mut scratch);
                    decl_refs.push(DeclRef {
                        name: js_ident(&self.sym(name)),
                        exported,
                        always_live: true,
                        refs: delta(&before),
                    });
                }
                DeclKind::ReExport(re) => {
                    let from = re.from.as_ref().map(|p| self.path_dotted(p));
                    for it in &re.items {
                        reexports.push(ReexportEdge {
                            exported_name: js_ident(&self.sym(it.alias.unwrap_or(it.name))),
                            from_module: from.clone(),
                            source_name: js_ident(&self.sym(it.name)),
                            is_type: it.is_type,
                        });
                    }
                }
                _ => {}
            }
        }

        // Runtime static-import edges: mirror `emit_imports`' liveness filter so
        // the recorded edges equal the ones the emitter actually prints.
        let refs = self.referenced_defs.borrow();
        let ns = self.referenced_ns.borrow();
        let file = self.a.graph.file_of(mid);
        let mut value_imports: Vec<ImportEdge> = Vec::new();
        for imp in &file.imports {
            let target = self.path_dotted(&imp.path);
            match &imp.tail {
                Some(ImportTail::Alias(sym)) => {
                    let local = self.sym(*sym);
                    if ns.contains(&local) || refs.contains(&local) {
                        value_imports.push(ImportEdge {
                            module: target,
                            names: Vec::new(),
                        });
                    }
                }
                Some(ImportTail::Items(items)) => {
                    let mut names = Vec::new();
                    for it in items {
                        let name = self.sym(it.name);
                        let local = self.sym(it.alias.unwrap_or(it.name));
                        if refs.contains(&name) || ns.contains(&local) {
                            names.push(js_ident(&local));
                        }
                    }
                    if !names.is_empty() {
                        value_imports.push(ImportEdge {
                            module: target,
                            names,
                        });
                    }
                }
                None => {}
            }
        }
        drop(refs);
        drop(ns);
        // Cross-module dictionary references are real runtime import edges
        // (synthesized, not source `import` statements) — record them so the
        // chunk graph and tree-shaker see the dependency.
        for (target, names) in self.dict_modules.borrow().iter() {
            value_imports.push(ImportEdge {
                module: target.clone(),
                names: names.iter().cloned().collect(),
            });
        }
        let std_specs = self.extra_imports.borrow().keys().cloned().collect();

        ModuleRefs {
            path: self.a.graph.module(mid).path.clone(),
            is_block: self.a.graph.module(mid).is_block,
            has_companion,
            decls: decl_refs,
            value_imports,
            reexports,
            std_specs,
            dyn_targets: BTreeSet::new(),
        }
    }

    /// The companion file base name for a module: its last dotted path segment
    /// (`App.Geo` -> `Geo`, so `import … from "./Geo.ffi.js"`).
    fn companion_base(&self, mid: ModuleId) -> String {
        self.a
            .graph
            .module(mid)
            .path
            .rsplit('.')
            .next()
            .unwrap_or("")
            .to_string()
    }

    // ---- imports -------------------------------------------------------

    fn emit_imports(&self, mid: ModuleId, out: &mut Vec<String>) {
        let refs = self.referenced_defs.borrow();
        let ns = self.referenced_ns.borrow();
        let file = self.a.graph.file_of(mid);
        for imp in &file.imports {
            let path = self.mirror_path(&imp.path);
            match &imp.tail {
                Some(ImportTail::Alias(sym)) => {
                    let local = self.sym(*sym);
                    if ns.contains(&local) || refs.contains(&local) {
                        out.push(format!(
                            "import * as {} from \"{}\";",
                            js_ident(&local),
                            path
                        ));
                    }
                }
                Some(ImportTail::Items(items)) => {
                    let mut named = Vec::new();
                    for it in items {
                        let name = self.sym(it.name);
                        let local = self.sym(it.alias.unwrap_or(it.name));
                        // Keep an item only if the emitted body actually
                        // referenced it as a value (`first`, `fold`) or used it
                        // as a namespace (`Ref` in `Ref.new`). Type-only edges
                        // (`Except`) never appear and are dropped.
                        if !(refs.contains(&name) || ns.contains(&local)) {
                            continue;
                        }
                        match it.alias {
                            Some(a) => {
                                named.push(format!("{} as {}", name, js_ident(&self.sym(a))))
                            }
                            None => named.push(js_ident(&name)),
                        }
                    }
                    if !named.is_empty() {
                        out.push(format!(
                            "import {{ {} }} from \"{}\";",
                            named.join(", "),
                            path
                        ));
                    }
                }
                None => {}
            }
        }
    }

    /// Mirror a dotted module path to a relative JS specifier: `Std.Array` ->
    /// `./std/array.js` (segments lowercased, joined by `/`).
    ///
    /// This root-relative form is the M7 convention and the **stable contract**
    /// the M9 bundler ([`devtype_bundle`]) keys off of: it reverses this mirror to
    /// recover the target module, then rewrites the specifier depth-aware from
    /// each chunk file's real `dist/` location. Keep it root-relative here — the
    /// depth awareness lives in the bundler, not the emitter.
    fn mirror_path(&self, path: &[PathSeg]) -> String {
        let segs: Vec<String> = path
            .iter()
            .map(|s| self.sym(s.name).to_lowercase())
            .collect();
        format!("./{}.js", segs.join("/"))
    }

    // ---- enums ---------------------------------------------------------

    fn emit_enum(
        &self,
        _name: Symbol,
        variants: &[Variant],
        ast: &Ast,
        body: &mut String,
        enum_exported: bool,
        exports: &mut Vec<String>,
    ) {
        for v in variants {
            let vname = self.sym(v.name);
            let jsn = js_ident(&vname);
            match &v.payload {
                VariantPayload::None => {
                    body.push_str(&format!(
                        "const {jsn} = {{ tag: {} }};\n",
                        js_string(&vname)
                    ));
                    if enum_exported || v.exported {
                        exports.push(jsn.clone());
                    }
                }
                VariantPayload::Tuple(tys) => {
                    let params: Vec<String> = (0..tys.len()).map(|i| format!("_{i}")).collect();
                    let fields = params.join(", ");
                    body.push_str(&format!(
                        "const {jsn} = ({fields}) => ({{ tag: {}, {fields} }});\n",
                        js_string(&vname),
                    ));
                    if enum_exported || v.exported {
                        exports.push(jsn.clone());
                    }
                }
                VariantPayload::Record(_) => {
                    // Record-payload variants are constructed via record syntax
                    // (`Node { .. }` -> `{ tag: "Node", .. }`); no ctor binding.
                    let _ = ast;
                }
            }
        }
    }

    // ---- functions / lets ----------------------------------------------

    fn emit_fn(&self, name: Symbol, f: &FnDecl, ast: &Ast, mid: ModuleId) -> String {
        let jsn = js_ident(&self.sym(name));
        let def = self.value_def.get(&(mid, name)).copied();

        // Thread one dictionary parameter per trait bound on each generic
        // parameter (`totalArea<T: Area>` -> a leading `$Area`), and record the
        // trait -> param mapping so bound-polymorphic calls in the body route
        // through it (`$Area.area(s)`).
        self.dict_params.borrow_mut().clear();
        let mut params: Vec<String> = Vec::new();
        if let Some(fs) = def.and_then(|d| self.fn_sig(d)) {
            for g in &fs.generics {
                for &bt in &g.bounds {
                    let pn = format!("${}", self.def_name(bt));
                    self.dict_params.borrow_mut().insert(bt, pn.clone());
                    params.push(pn);
                }
            }
        }
        params.extend(f.params.iter().map(|p| js_ident(&self.sym(p.name))));

        let tables = self.tables_for_fn(mid, name);
        let kw = if f.is_async {
            "async function"
        } else {
            "function"
        };
        let mut out = format!("{kw} {jsn}({}) {{\n", params.join(", "));
        match tables {
            Some(t) => {
                let s = Src { ast, tables: t };
                let mut lines = Vec::new();
                let effect_ret = def
                    .and_then(|d| self.fn_sig(d))
                    .map(|fs| self.ty_head(&fs.ret).as_deref() == Some("Effect"))
                    .unwrap_or(false);
                if effect_ret && !self.body_is_effect_do(s, f.body) {
                    // A plain `Effect`-typed body (no `do`) is thunk-wrapped so
                    // its setup stays lazy; the trailing effect value is the
                    // program (`docs/guide/13-do-notation.md`, running effects).
                    self.emit_plain_effect_body(s, f.body, &mut lines);
                } else {
                    self.emit_fn_body(s, f.body, &mut lines);
                }
                for l in lines {
                    out.push_str(&l);
                    out.push('\n');
                }
            }
            None => {
                out.push_str("  return undefined;\n");
            }
        }
        out.push_str("}\n");
        self.dict_params.borrow_mut().clear();
        out
    }

    /// Whether the function body's value is a `do` block over `Effect` (which
    /// produces its own outer thunk), vs a plain `Effect`-typed body.
    fn body_is_effect_do(&self, s: Src, body: ExprId) -> bool {
        let e = self.block_value(s, body).unwrap_or(body);
        matches!(&s.ast.expr(e).kind, ExprKind::Do { .. })
            && s.tables.do_kinds.get(&e) == Some(&DoKind::Effect)
    }

    /// The trailing expression of a block body (or the body itself if it is not
    /// a block / has no trailing value).
    fn block_value(&self, s: Src, body: ExprId) -> Option<ExprId> {
        match &s.ast.expr(body).kind {
            ExprKind::Block(b) => b.trailing,
            _ => Some(body),
        }
    }

    /// Emit a plain `Effect`-typed function body as `return () => { … }`: the
    /// leading pure statements run per-invocation of the thunk, and the trailing
    /// effect value is the program — it must be RUN and RETURNED, exactly as the
    /// `do`-form's trailing effect is (`effect_run` calls the thunk; a `pure(x)`
    /// yields its bare value). Emitting the trailing value un-run (`{v};`) would
    /// build but never perform the effect — the `println` in
    /// `function main() -> Effect<Unit> { println("hi") }` would never fire.
    fn emit_plain_effect_body(&self, s: Src, body: ExprId, out: &mut Vec<String>) {
        push(out, 1, "return () => {");
        match &s.ast.expr(body).kind {
            ExprKind::Block(b) => {
                for st in &b.stmts {
                    self.emit_stmt(s, st, out, 2);
                }
                if let Some(t) = b.trailing {
                    let run = self.effect_run(s, t, out, 2);
                    push(out, 2, &format!("return {run};"));
                }
            }
            _ => {
                let run = self.effect_run(s, body, out, 2);
                push(out, 2, &format!("return {run};"));
            }
        }
        push(out, 1, "};");
    }

    fn emit_let(&self, name: Symbol, value: ExprId, ast: &Ast, mid: ModuleId) -> String {
        let jsn = js_ident(&self.sym(name));
        // A module-level `let` uses its own TypedDecl tables.
        let tables = self.tables_for_value(mid, name);
        match tables {
            Some(t) => {
                let s = Src { ast, tables: t };
                format!("const {jsn} = {};\n", self.expr(s, value))
            }
            None => format!("const {jsn} = /* M7B */ undefined;\n"),
        }
    }

    fn tables_for_fn(&self, mid: ModuleId, name: Symbol) -> Option<&'a HirTables> {
        self.tables_for_value(mid, name)
    }

    fn tables_for_value(&self, mid: ModuleId, name: Symbol) -> Option<&'a HirTables> {
        let d = *self.value_def.get(&(mid, name))?;
        let idx = *self.decl_tables.get(&d)?;
        Some(&self.ti.typed.decls[idx].tables)
    }

    // ---- impls (trait dictionaries) ------------------------------------

    fn emit_impl(
        &self,
        trait_name: Symbol,
        target: &ImplTarget,
        items: &[FnDecl],
        ast: &Ast,
        mid: ModuleId,
    ) -> String {
        let tname = self.sym(trait_name);
        let hname = self.sym(target.head);
        let dn = dict_name(&tname, &hname);
        let mut out = format!("const {dn} = {{\n");
        for f in items {
            let mname = method_name_text(f.name, self.itn);
            let params: Vec<String> = f
                .params
                .iter()
                .map(|p| js_ident(&self.sym(p.name)))
                .collect();
            out.push_str(&format!(
                "  {}({}) {{\n",
                js_ident(&mname),
                params.join(", ")
            ));
            match self.method_tables(mid, &tname, &hname, &mname) {
                Some(t) => {
                    self.tmp.set(0);
                    let s = Src { ast, tables: t };
                    let mut lines = Vec::new();
                    self.emit_fn_body(s, f.body, &mut lines);
                    for l in lines {
                        out.push_str("  ");
                        out.push_str(&l);
                        out.push('\n');
                    }
                }
                None => {
                    out.push_str("    /* M7B */ throw new Error(\"M7B pending: method body\");\n")
                }
            }
            out.push_str("  },\n");
        }
        out.push_str("};\n");
        out
    }

    fn method_tables(
        &self,
        mid: ModuleId,
        trait_name: &str,
        head_name: &str,
        method: &str,
    ) -> Option<&'a HirTables> {
        for m in &self.ti.typed.methods {
            if m.module == mid
                && self.def_name(m.trait_def) == trait_name
                && self.def_name(m.head) == head_name
                && self.sym(m.method) == method
            {
                return Some(&m.tables);
            }
        }
        None
    }

    // ---- foreign members -----------------------------------------------

    /// Whether a foreign member is `throws`-colored or `async` — i.e. needs a
    /// generated normalization firewall (`docs/guide/16-ffi.md`,
    /// `docs/guide/13-do-notation.md`, colored foreign calls).
    fn foreign_colored(fd: &ForeignDecl) -> bool {
        matches!(
            fd,
            ForeignDecl::Fn {
                throws: Some(_),
                ..
            } | ForeignDecl::Fn { is_async: true, .. }
        )
    }

    /// One grouped companion `import` line for all live foreign members of the
    /// module: colored members import their raw binding aliased `__ffi_<name>`,
    /// plain members bind directly and are re-exported by name.
    fn emit_foreign_import(
        &self,
        mid: ModuleId,
        ast: &Ast,
        decls: &[DeclId],
        imports: &mut Vec<String>,
        exports: &mut Vec<String>,
    ) {
        let refs = self.referenced_defs.borrow();
        let mut names: Vec<String> = Vec::new();
        for did in decls {
            let decl = ast.decl(*did);
            let DeclKind::Foreign(fd) = &decl.kind else {
                continue;
            };
            let name = match fd {
                ForeignDecl::Fn { name, .. } | ForeignDecl::Let { name, .. } => *name,
                // `foreign type` is type-only: no binding.
                ForeignDecl::Type { .. } => continue,
            };
            let jsn = js_ident(&self.sym(name));
            // A colored member is always live (its firewall wrapper, emitted in
            // the decl loop, binds the raw `__ffi_<name>`); a plain member is
            // live if exported or referenced.
            let live = Self::foreign_colored(fd) || decl.exported || refs.contains(&self.sym(name));
            if !live {
                continue;
            }
            if Self::foreign_colored(fd) {
                names.push(format!("{jsn} as __ffi_{jsn}"));
            } else {
                names.push(jsn.clone());
                if decl.exported {
                    exports.push(jsn.clone());
                }
            }
            if decl.exported {
                // Colored members are re-exported via their wrapper name below.
                if Self::foreign_colored(fd) {
                    exports.push(jsn);
                }
            }
        }
        if !names.is_empty() {
            imports.push(format!(
                "import {{ {} }} from \"./{}.ffi.js\";",
                names.join(", "),
                self.companion_base(mid)
            ));
        }
    }

    /// The normalization firewall for one colored/async foreign member; plain
    /// members produce nothing here (they bind directly through the import).
    fn emit_foreign_wrapper(&self, fd: &ForeignDecl, body: &mut String) {
        let ForeignDecl::Fn {
            name,
            params,
            is_async,
            throws,
            ..
        } = fd
        else {
            return;
        };
        if throws.is_none() && !*is_async {
            return;
        }
        self.use_prim("normalizeRaise");
        let jsn = js_ident(&self.sym(*name));
        let ps: Vec<String> = params.iter().map(|p| js_ident(&self.sym(p.name))).collect();
        let args = ps.join(", ");
        // `async` foreign: async wrapper awaiting the raw binding; sync throws:
        // plain wrapper. Both re-throw `DevTypeRaise`/`DevTypePanic` untouched and
        // normalize everything else into `DevTypeRaise(JsError)`.
        if *is_async {
            body.push_str(&format!(
                "async function {jsn}({args}) {{\n  try {{ return await __ffi_{jsn}({args}); }}\n  catch (e) {{ normalizeRaise(e); }}\n}}\n"
            ));
        } else {
            body.push_str(&format!(
                "function {jsn}({args}) {{\n  try {{ return __ffi_{jsn}({args}); }}\n  catch (e) {{ normalizeRaise(e); }}\n}}\n"
            ));
        }
    }

    // ================================================================
    // Statement / tail emission
    // ================================================================

    fn emit_fn_body(&self, s: Src, body: ExprId, out: &mut Vec<String>) {
        match &s.ast.expr(body).kind {
            ExprKind::Block(b) => self.emit_block_tail(s, b, out, 1),
            _ => self.emit_tail(s, body, out, 1),
        }
    }

    fn emit_block_tail(&self, s: Src, b: &Block, out: &mut Vec<String>, ind: usize) {
        for st in &b.stmts {
            self.emit_stmt(s, st, out, ind);
        }
        if let Some(t) = b.trailing {
            self.emit_tail(s, t, out, ind);
        }
    }

    /// Emit statements ending in a `return` for tail position.
    fn emit_tail(&self, s: Src, e: ExprId, out: &mut Vec<String>, ind: usize) {
        match &s.ast.expr(e).kind {
            ExprKind::If {
                cond,
                then_block,
                else_,
            } => {
                push(out, ind, &format!("if ({}) {{", self.expr(s, *cond)));
                self.emit_block_tail(s, then_block, out, ind + 1);
                match else_ {
                    Some(ee) => {
                        push(out, ind, "} else {");
                        self.emit_tail(s, *ee, out, ind + 1);
                        push(out, ind, "}");
                    }
                    None => push(out, ind, "}"),
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                self.emit_match(s, *scrutinee, arms, out, ind, true);
            }
            ExprKind::Block(b) => self.emit_block_tail(s, b, out, ind),
            ExprKind::Do { stmts, trailing } => {
                self.emit_do_tail(s, e, stmts, *trailing, out, ind);
            }
            ExprKind::TryCatch {
                try_block,
                binder,
                catch_block,
                ..
            } => self.emit_trycatch_tail(s, try_block, *binder, catch_block, out, ind),
            _ => {
                let v = self.lower_val(s, e, out, ind);
                push(out, ind, &format!("return {v};"));
            }
        }
    }

    /// Emit a `try { } catch (e: T) { }` block-expression as a native JS
    /// try/catch, each block ending in a tail `return`
    /// (`docs/proposals/generalized-effects.md` §2). The catch guards on
    /// `DevTypeRaise` so panics (`!`) and foreign junk re-propagate; the typed
    /// value is unwrapped into the declared binder.
    fn emit_trycatch_tail(
        &self,
        s: Src,
        try_block: &Block,
        binder: Symbol,
        catch_block: &Block,
        out: &mut Vec<String>,
        ind: usize,
    ) {
        self.use_prim("DevTypeRaise");
        let caught = self.fresh();
        push(out, ind, "try {");
        self.emit_block_tail(s, try_block, out, ind + 1);
        push(out, ind, &format!("}} catch ({caught}) {{"));
        push(
            out,
            ind + 1,
            &format!("if (!({caught} instanceof DevTypeRaise)) throw {caught};"),
        );
        push(
            out,
            ind + 1,
            &format!("const {} = {caught}.value;", js_ident(&self.sym(binder))),
        );
        self.emit_block_tail(s, catch_block, out, ind + 1);
        push(out, ind, "}");
    }

    fn emit_stmt(&self, s: Src, st: &Stmt, out: &mut Vec<String>, ind: usize) {
        match st {
            Stmt::Let { pat, value, .. } => {
                let v = self.lower_val(s, *value, out, ind);
                match self.pat_binding(s, *pat) {
                    Some(bind) => push(out, ind, &format!("const {bind} = {v};")),
                    None => push(out, ind, &format!("{v};")),
                }
            }
            Stmt::Return { value, .. } => match value {
                Some(v) => {
                    let x = self.lower_val(s, *v, out, ind);
                    push(out, ind, &format!("return {x};"));
                }
                None => push(out, ind, "return;"),
            },
            Stmt::Expr(e) => {
                let x = self.lower_val(s, *e, out, ind);
                push(out, ind, &format!("{x};"));
            }
        }
    }

    // ---- patterns (binding position) -----------------------------------

    /// A `const`-target for a pattern in `let`/`for` binding position, or
    /// `None` for a wildcard (the value is evaluated for effect only).
    fn pat_binding(&self, s: Src, p: PatId) -> Option<String> {
        match &s.ast.pat(p).kind {
            PatKind::Wildcard => None,
            PatKind::Bind(sym) => Some(js_ident(&self.sym(*sym))),
            PatKind::Tuple(ps) => {
                let inner: Vec<String> = ps
                    .iter()
                    .map(|pp| self.pat_binding(s, *pp).unwrap_or_else(|| "_".into()))
                    .collect();
                Some(format!("[{}]", inner.join(", ")))
            }
            PatKind::Record { fields, .. } => {
                let inner: Vec<String> = fields
                    .iter()
                    .map(|fp| {
                        let name = js_ident(&self.sym(fp.name));
                        match fp.pat {
                            Some(pp) => {
                                let b = self.pat_binding(s, pp).unwrap_or_else(|| "_".into());
                                format!("{name}: {b}")
                            }
                            None => name,
                        }
                    })
                    .collect();
                Some(format!("{{ {} }}", inner.join(", ")))
            }
            // Variant / array / literal patterns cannot bind irrefutably; they
            // only occur in `match`. Fall back to a fresh temp.
            _ => Some(self.fresh()),
        }
    }

    // ================================================================
    // match
    // ================================================================

    fn emit_match(
        &self,
        s: Src,
        scrutinee: ExprId,
        arms: &[MatchArm],
        out: &mut Vec<String>,
        ind: usize,
        tail: bool,
    ) {
        // Bind the scrutinee to a stable name if it is not already a simple one.
        let scrut = self.expr(s, scrutinee);
        let sv = if is_simple_ident(&scrut) {
            scrut
        } else {
            let t = self.fresh();
            push(out, ind, &format!("const {t} = {scrut};"));
            t
        };

        // The `switch (v.tag)` fast path is only sound when every arm is
        // guard-free, each variant tag appears at most once, at most one
        // catch-all is present, and every payload sub-pattern is an irrefutable
        // binder/wildcard (so a single `case` that unconditionally returns is a
        // faithful lowering). Anything else — guards, duplicate tags, nested
        // literal/variant/tuple/record/array payloads, top-level literals or
        // tuples — routes through the general sequential decision chain
        // (`emit_match_chain`), which tests and binds recursively and falls
        // through to the next arm on failure.
        if self.match_uses_switch(s, arms) {
            push(out, ind, &format!("switch ({sv}.tag) {{"));
            for a in arms {
                match &s.ast.pat(a.pat).kind {
                    PatKind::Variant { name, payload } => {
                        let vname = self.sym(*name);
                        push(out, ind + 1, &format!("case {}: {{", js_string(&vname)));
                        self.bind_variant_payload(s, &sv, payload, out, ind + 2);
                        self.emit_arm(s, a, out, ind + 2, tail);
                        push(out, ind + 1, "}");
                    }
                    PatKind::Bind(sym) => {
                        push(out, ind + 1, "default: {");
                        push(
                            out,
                            ind + 2,
                            &format!("const {} = {sv};", js_ident(&self.sym(*sym))),
                        );
                        self.emit_arm(s, a, out, ind + 2, tail);
                        push(out, ind + 1, "}");
                    }
                    PatKind::Wildcard => {
                        push(out, ind + 1, "default: {");
                        self.emit_arm(s, a, out, ind + 2, tail);
                        push(out, ind + 1, "}");
                    }
                    _ => {}
                }
            }
            push(out, ind, "}");
        } else {
            // Decision chain for literal / tuple / record / mixed patterns.
            self.emit_match_chain(s, &sv, arms, out, ind, tail);
        }
    }

    /// Whether the `switch (v.tag)` fast path is sound for these arms (see
    /// [`Emitter::emit_match`] for the contract). Requires at least one variant
    /// arm; guard-free; ≤1 catch-all; each tag at most once; every payload
    /// sub-pattern an irrefutable binder/wildcard.
    fn match_uses_switch(&self, s: Src, arms: &[MatchArm]) -> bool {
        let mut seen_tags: BTreeSet<Symbol> = BTreeSet::new();
        let mut catchalls = 0usize;
        let mut any_variant = false;
        for a in arms {
            if a.guard.is_some() {
                return false;
            }
            match &s.ast.pat(a.pat).kind {
                PatKind::Wildcard | PatKind::Bind(_) => {
                    catchalls += 1;
                    if catchalls > 1 {
                        return false;
                    }
                }
                PatKind::Variant { name, payload } => {
                    any_variant = true;
                    if !seen_tags.insert(*name) {
                        return false;
                    }
                    for pp in payload {
                        if !matches!(s.ast.pat(*pp).kind, PatKind::Wildcard | PatKind::Bind(_)) {
                            return false;
                        }
                    }
                }
                _ => return false,
            }
        }
        any_variant
    }

    fn bind_variant_payload(
        &self,
        s: Src,
        sv: &str,
        payload: &[PatId],
        out: &mut Vec<String>,
        ind: usize,
    ) {
        let mut binds = Vec::new();
        for (i, pp) in payload.iter().enumerate() {
            if let PatKind::Bind(sym) = &s.ast.pat(*pp).kind {
                binds.push(format!("{} = {sv}._{i}", js_ident(&self.sym(*sym))));
            } else if let PatKind::Wildcard = &s.ast.pat(*pp).kind {
                // nothing to bind
            } else {
                // Nested pattern: bind the field to a temp (nested matching is a
                // decision-tree refinement; slice A binds and leaves the guard).
                binds.push(format!("{} = {sv}._{i}", self.fresh()));
            }
        }
        if !binds.is_empty() {
            push(out, ind, &format!("const {};", binds.join(", ")));
        }
    }

    fn emit_arm(&self, s: Src, a: &MatchArm, out: &mut Vec<String>, ind: usize, tail: bool) {
        match a.guard {
            Some(g) => {
                push(out, ind, &format!("if ({}) {{", self.expr(s, g)));
                self.emit_arm_body(s, a.body, out, ind + 1, tail);
                push(out, ind, "}");
            }
            None => self.emit_arm_body(s, a.body, out, ind, tail),
        }
    }

    fn emit_arm_body(&self, s: Src, body: ExprId, out: &mut Vec<String>, ind: usize, tail: bool) {
        if tail {
            self.emit_tail(s, body, out, ind);
        } else {
            push(out, ind, &format!("return {};", self.expr(s, body)));
        }
    }

    fn emit_match_chain(
        &self,
        s: Src,
        sv: &str,
        arms: &[MatchArm],
        out: &mut Vec<String>,
        ind: usize,
        tail: bool,
    ) {
        // Each arm is its own block so its binder `const`s are scoped to the
        // arm (successive arms may bind the same name) and, when the test or a
        // guard fails, control falls through to the next arm. Refutable arms
        // guard the block with `if (test)`; an irrefutable arm still gets a bare
        // block so its bindings do not leak into later arms.
        for a in arms {
            match self.pat_test(s, sv, a.pat) {
                Some(test) => {
                    push(out, ind, &format!("if ({test}) {{",));
                    self.pat_binds(s, sv, a.pat, out, ind + 1);
                    self.emit_arm(s, a, out, ind + 1, tail);
                    push(out, ind, "}");
                }
                None => {
                    push(out, ind, "{");
                    self.pat_binds(s, sv, a.pat, out, ind + 1);
                    self.emit_arm(s, a, out, ind + 1, tail);
                    push(out, ind, "}");
                }
            }
        }
    }

    /// A boolean JS test for a refutable pattern against `sv`, or `None` for an
    /// irrefutable one (wildcard / bind).
    fn pat_test(&self, s: Src, sv: &str, p: PatId) -> Option<String> {
        match &s.ast.pat(p).kind {
            PatKind::Wildcard | PatKind::Bind(_) => None,
            PatKind::Lit(l) => Some(format!("{sv} === {}", self.lit_pat(l))),
            PatKind::Variant { name, payload } => {
                let mut tests = vec![format!("{sv}.tag === {}", js_string(&self.sym(*name)))];
                for (i, pp) in payload.iter().enumerate() {
                    if let Some(t) = self.pat_test(s, &format!("{sv}._{i}"), *pp) {
                        tests.push(t);
                    }
                }
                Some(tests.join(" && "))
            }
            PatKind::Tuple(ps) => {
                let mut tests = Vec::new();
                for (i, pp) in ps.iter().enumerate() {
                    if let Some(t) = self.pat_test(s, &format!("{sv}[{i}]"), *pp) {
                        tests.push(t);
                    }
                }
                if tests.is_empty() {
                    None
                } else {
                    Some(tests.join(" && "))
                }
            }
            PatKind::Record { fields, .. } => {
                // A record pattern refines the fields it names; the trailing
                // `..` (and any absent field) imposes no test.
                let mut tests = Vec::new();
                for fp in fields {
                    if let Some(pp) = fp.pat {
                        let field = self.record_field_access(sv, fp.name);
                        if let Some(t) = self.pat_test(s, &field, pp) {
                            tests.push(t);
                        }
                    }
                }
                if tests.is_empty() {
                    None
                } else {
                    Some(tests.join(" && "))
                }
            }
            PatKind::Array { elems, has_rest } => {
                let cmp = if *has_rest { ">=" } else { "===" };
                let mut tests = vec![format!("{sv}.length {cmp} {}", elems.len())];
                for (i, pp) in elems.iter().enumerate() {
                    if let Some(t) = self.pat_test(s, &format!("{sv}[{i}]"), *pp) {
                        tests.push(t);
                    }
                }
                Some(tests.join(" && "))
            }
            PatKind::Error => Some("false".into()),
        }
    }

    /// A JS member access for record field `name` on `sv`. A dotted access is
    /// legal for reserved words as property keys (`sv.default`), so no rename.
    fn record_field_access(&self, sv: &str, name: Symbol) -> String {
        format!("{sv}.{}", self.sym(name))
    }

    /// Emit the `const` binders a pattern introduces against `sv`, recursing
    /// through every pattern form. Shorthand record fields (`{ x }`) bind the
    /// field's own name; a trailing `..` binds nothing.
    fn pat_binds(&self, s: Src, sv: &str, p: PatId, out: &mut Vec<String>, ind: usize) {
        match &s.ast.pat(p).kind {
            PatKind::Bind(sym) => push(
                out,
                ind,
                &format!("const {} = {sv};", js_ident(&self.sym(*sym))),
            ),
            PatKind::Variant { payload, .. } => {
                for (i, pp) in payload.iter().enumerate() {
                    self.pat_binds(s, &format!("{sv}._{i}"), *pp, out, ind);
                }
            }
            PatKind::Tuple(ps) => {
                for (i, pp) in ps.iter().enumerate() {
                    self.pat_binds(s, &format!("{sv}[{i}]"), *pp, out, ind);
                }
            }
            PatKind::Record { fields, .. } => {
                for fp in fields {
                    let field = self.record_field_access(sv, fp.name);
                    match fp.pat {
                        Some(pp) => self.pat_binds(s, &field, pp, out, ind),
                        None => push(
                            out,
                            ind,
                            &format!("const {} = {field};", js_ident(&self.sym(fp.name))),
                        ),
                    }
                }
            }
            PatKind::Array { elems, .. } => {
                for (i, pp) in elems.iter().enumerate() {
                    self.pat_binds(s, &format!("{sv}[{i}]"), *pp, out, ind);
                }
            }
            PatKind::Wildcard | PatKind::Lit(_) | PatKind::Error => {}
        }
    }

    fn lit_pat(&self, l: &Lit) -> String {
        match l {
            Lit::Int(sy) | Lit::Number(sy) => self.sym(*sy),
            Lit::Str(sy) => js_string(&strip_quotes(&self.sym(*sy))),
            Lit::Char(sy) => js_string(&strip_char_quotes(&self.sym(*sy))),
            Lit::Bool(b) => b.to_string(),
            Lit::Unit => "undefined".into(),
        }
    }

    // ================================================================
    // Expressions
    // ================================================================

    fn expr(&self, s: Src, e: ExprId) -> String {
        match &s.ast.expr(e).kind {
            ExprKind::Lit(_) => self.lit(s, e),
            ExprKind::InterpStr(parts) => self.interp(s, parts),
            ExprKind::Template(parts) => self.template(s, parts),
            ExprKind::Ident(sym) => self.ident(s, e, *sym),
            ExprKind::Ctor { path, .. } => self.ctor_value(s, e, path),
            ExprKind::Binary { op, lhs, rhs } => self.binary(s, e, *op, *lhs, *rhs),
            ExprKind::Unary { op, operand } => match op {
                UnOp::Neg => format!("(-{})", self.expr(s, *operand)),
                UnOp::Not => format!("(!{})", self.expr(s, *operand)),
            },
            ExprKind::Call { callee, args } => self.call(s, e, *callee, args),
            ExprKind::Field { base, name } => {
                format!("{}.{}", self.expr(s, *base), self.sym(*name))
            }
            ExprKind::Index { base, index } => {
                format!("{}[{}]", self.expr(s, *base), self.expr(s, *index))
            }
            ExprKind::Paren(inner) => format!("({})", self.expr(s, *inner)),
            ExprKind::Tuple(es) => {
                let xs: Vec<String> = es.iter().map(|x| self.expr(s, *x)).collect();
                format!("[{}]", xs.join(", "))
            }
            ExprKind::Array(es) => {
                let xs: Vec<String> = es.iter().map(|x| self.expr(s, *x)).collect();
                format!("[{}]", xs.join(", "))
            }
            ExprKind::Record {
                ctor,
                fields,
                spread,
            } => self.record(s, e, ctor, fields, *spread),
            ExprKind::If {
                cond,
                then_block,
                else_,
            } => self.if_expr(s, *cond, then_block, else_),
            ExprKind::Match { scrutinee, arms } => {
                let mut lines = Vec::new();
                self.emit_match(s, *scrutinee, arms, &mut lines, 1, false);
                self.iife(&lines)
            }
            ExprKind::Block(b) => {
                let mut lines = Vec::new();
                self.emit_block_tail(s, b, &mut lines, 1);
                self.iife(&lines)
            }
            ExprKind::TryCatch {
                try_block,
                binder,
                catch_block,
                ..
            } => {
                // Value position: statement-ify into an IIFE whose try/catch
                // blocks each `return` their result (as `if`/`match` do).
                let mut lines = Vec::new();
                self.emit_trycatch_tail(s, try_block, *binder, catch_block, &mut lines, 1);
                self.iife(&lines)
            }
            ExprKind::Lambda { params, body } => {
                let ps: Vec<String> = params
                    .iter()
                    .map(|p| match p.name {
                        Some(sym) => js_ident(&self.sym(sym)),
                        None => "_".into(),
                    })
                    .collect();
                format!("({}) => {}", ps.join(", "), self.expr(s, *body))
            }
            ExprKind::For { pat, iter, body } => self.for_expr(s, *pat, *iter, body),
            ExprKind::Unwrap(inner) => self.unwrap(s, e, *inner),
            // ---- effect constructs in expression position ------------------
            // These may need preamble statements; emit them into a local buffer
            // and wrap in an IIFE only when preamble was produced (a bare
            // `await e` stays a plain expression).
            ExprKind::Try(_)
            | ExprKind::Await(_)
            | ExprKind::Pure(_)
            | ExprKind::Do { .. }
            | ExprKind::DynImport(_) => {
                let mut lines = Vec::new();
                let v = self.lower_val(s, e, &mut lines, 1);
                if lines.is_empty() {
                    v
                } else {
                    push(&mut lines, 1, &format!("return {v};"));
                    self.iife(&lines)
                }
            }
            ExprKind::OpChain { .. } => "undefined".into(),
            ExprKind::Error => "undefined".into(),
        }
    }

    fn lit(&self, s: Src, e: ExprId) -> String {
        match s.tables.literals.get(&e) {
            Some(LitVal::Int(n)) => n.to_string(),
            Some(LitVal::Number(x)) => format!("{x:?}"),
            Some(LitVal::Str(t)) => js_string(t),
            Some(LitVal::Char(c)) => js_string(&c.to_string()),
            Some(LitVal::Bool(b)) => b.to_string(),
            Some(LitVal::Unit) => "undefined".into(),
            None => match &s.ast.expr(e).kind {
                ExprKind::Lit(l) => self.lit_pat(l),
                _ => "undefined".into(),
            },
        }
    }

    fn interp(&self, s: Src, parts: &[StrPart]) -> String {
        let mut out = String::from("`");
        for part in parts {
            match part {
                StrPart::Str(sym) => {
                    let raw = self.sym(*sym);
                    let inner = strip_interp_delims(&raw);
                    out.push_str(&template_run(&decode_escapes(&inner)));
                }
                StrPart::Expr(e) => {
                    out.push_str("${");
                    out.push_str(&self.expr(s, *e));
                    out.push('}');
                }
            }
        }
        out.push('`');
        out
    }

    /// A backtick template literal is byte-identical JS: its literal runs are
    /// stored delimiter-inclusive exactly as written (backtick…`${`, `}`…`${`,
    /// `}`…backtick), so concatenating them verbatim with the COMPILED
    /// interpolated expressions reproduces the source template as a valid JS
    /// template literal. DevType's shared escapes (`\n \r \t \0 \\ \" \' \\` \$
    /// \u{H+}`) are all valid JS template escapes with identical meaning, and
    /// `\$` suppresses interpolation in JS templates just as in the source, so
    /// no re-encoding is needed.
    fn template(&self, s: Src, parts: &[StrPart]) -> String {
        let mut out = String::new();
        for part in parts {
            match part {
                StrPart::Str(sym) => out.push_str(&self.sym(*sym)),
                StrPart::Expr(e) => out.push_str(&self.expr(s, *e)),
            }
        }
        out
    }

    fn ident(&self, s: Src, e: ExprId, sym: Symbol) -> String {
        let name = self.sym(sym);
        match self.res_at(s, e) {
            Some(Resolution::Local) => js_ident(&name),
            Some(Resolution::Ctor(d)) => self.ctor_by_def(d),
            Some(Resolution::Direct(d)) => self.value_name(d),
            _ => {
                if RUNTIME_PRIMS.contains(&name.as_str()) {
                    self.use_prim(&name);
                }
                js_ident(&name)
            }
        }
    }

    fn value_name(&self, d: DefId) -> String {
        let name = self.def_name(d);
        if RUNTIME_PRIMS.contains(&name.as_str()) {
            self.use_prim(&name);
        } else {
            // Record every value reference: cross-module names drive named
            // imports, same-module ones mark a foreign member live. (A
            // same-module name can never collide with an imported item's name.)
            self.referenced_defs.borrow_mut().insert(name.clone());
            // A prelude value resolves cross-module with NO source `import`, so
            // `emit_imports` (which walks only source import edges) would omit
            // it → a runtime `ReferenceError`. The emitter knows the owning
            // module, so synthesize the import from its mirror here.
            let dmod = self.def_module(d);
            if dmod != self.cur_mid() && !self.name_source_imported(&name) {
                let spec = self.module_specifier(dmod);
                if spec != self.cur_module_specifier() {
                    self.extra_imports
                        .borrow_mut()
                        .entry(spec)
                        .or_default()
                        .insert(name.clone());
                }
            }
        }
        js_ident(&name)
    }

    fn ctor_value(&self, s: Src, e: ExprId, path: &[PathSeg]) -> String {
        // A bare constructor reference (nullary value, or a function value).
        if let Some(Resolution::Ctor(d)) = self.res_at(s, e) {
            return self.ctor_by_def(d);
        }
        // Fall back to the last path segment.
        let last = path.last().map(|p| self.sym(p.name)).unwrap_or_default();
        self.ctor_by_name(&last, 0)
    }

    fn ctor_by_def(&self, d: DefId) -> String {
        let name = self.def_name(d);
        let arity = self.ctor_arity(d, &name);
        self.ctor_by_name(&name, arity)
    }

    fn ctor_by_name(&self, name: &str, _arity: usize) -> String {
        match name {
            "None" => "{ tag: \"None\" }".into(),
            "JsError" => {
                // The reified JS failure class lives in the shared Std.Prim
                // kernel companion (imported by identity).
                self.use_prim("JsError");
                "JsError".into()
            }
            // A first-class Option/Result constructor (referenced, not applied)
            // emits its variant-construction arrow INLINE — the emitter already
            // knows the shape, so no import is needed (PRIM model).
            "Some" | "Ok" | "Err" => {
                format!("(_0) => ({{ tag: {}, _0 }})", js_string(name))
            }
            _ => js_ident(name),
        }
    }

    fn record(
        &self,
        s: Src,
        _e: ExprId,
        ctor: &Option<Vec<PathSeg>>,
        fields: &[FieldInit],
        spread: Option<ExprId>,
    ) -> String {
        let mut parts = Vec::new();
        // An enum record-VARIANT construction carries a `tag`; a record-TYPE
        // construction (`User { .. }`) is a plain object. They are told apart by
        // the *type* of the expression: a `ctor`-formed record whose result type
        // heads an `enum` is a variant, and its tag is the ctor's variant name.
        if let Some(path) = ctor {
            if let Some(seg) = path.last() {
                if self.variant_names.contains(&seg.name) {
                    parts.push(format!("tag: {}", js_string(&self.sym(seg.name))));
                }
            }
        }
        if let Some(sp) = spread {
            parts.push(format!("...{}", self.expr(s, sp)));
        }
        for f in fields {
            let name = js_ident(&self.sym(f.name));
            match f.value {
                Some(v) => parts.push(format!("{name}: {}", self.expr(s, v))),
                None => parts.push(name),
            }
        }
        format!("{{ {} }}", parts.join(", "))
    }

    fn if_expr(&self, s: Src, cond: ExprId, then_block: &Block, else_: &Option<ExprId>) -> String {
        // Ternary when both branches are simple single-expression blocks.
        let then_simple = simple_block_expr(then_block);
        let else_simple = else_.and_then(|ee| match &s.ast.expr(ee).kind {
            ExprKind::Block(b) => simple_block_expr(b),
            _ => Some(ee),
        });
        if let (Some(te), Some(ee)) = (then_simple, else_simple) {
            return format!(
                "({} ? {} : {})",
                self.expr(s, cond),
                self.expr(s, te),
                self.expr(s, ee)
            );
        }
        // Otherwise an IIFE with statement branches.
        let mut lines = Vec::new();
        push(&mut lines, 1, &format!("if ({}) {{", self.expr(s, cond)));
        self.emit_block_tail(s, then_block, &mut lines, 2);
        match else_ {
            Some(ee) => {
                push(&mut lines, 1, "} else {");
                self.emit_tail(s, *ee, &mut lines, 2);
                push(&mut lines, 1, "}");
            }
            None => push(&mut lines, 1, "}"),
        }
        self.iife(&lines)
    }

    fn unwrap(&self, s: Src, _e: ExprId, inner: ExprId) -> String {
        self.use_prim("DevTypePanic");
        let ok_tag = match self.head_name(s, inner).as_deref() {
            Some("Option") => "Some",
            _ => "Ok",
        };
        let t = self.fresh();
        format!(
            "(() => {{ const {t} = {}; if ({t}.tag !== {}) throw new DevTypePanic({t}); return {t}._0; }})()",
            self.expr(s, inner),
            js_string(ok_tag)
        )
    }

    // ---- operators -----------------------------------------------------

    fn binary(&self, s: Src, _e: ExprId, op: BinOp, lhs: ExprId, rhs: ExprId) -> String {
        let l = self.expr(s, lhs);
        let r = self.expr(s, rhs);
        self.binary_join(s, op, lhs, l, r)
    }

    /// Assemble a binary operator over already-rendered operands (the `lhs`
    /// `ExprId` still selects primitive-vs-structural `==`/`++` by its type).
    fn binary_join(&self, s: Src, op: BinOp, lhs: ExprId, l: String, r: String) -> String {
        match op {
            BinOp::And => format!("({l} && {r})"),
            BinOp::Or => format!("({l} || {r})"),
            BinOp::Eq | BinOp::Ne => {
                let head = self.head_name(s, lhs);
                let jop = if op == BinOp::Eq { "===" } else { "!==" };
                if head.as_deref().map(|n| PRIMS.contains(&n)).unwrap_or(false) {
                    // Monomorphic primitive Eq instance → native `===`/`!==`.
                    format!("({l} {jop} {r})")
                } else if let Some(d) = head.as_deref().and_then(|h| self.eq_dict_for(h)) {
                    // Concrete non-primitive with a coherent `Eq` instance →
                    // its static dictionary (`Eq_Point.eq(a, b)`).
                    let call = format!("{d}.eq({l}, {r})");
                    if op == BinOp::Eq {
                        call
                    } else {
                        format!("(!{call})")
                    }
                } else if head.is_none() {
                    // Bound-generic operand (`A: Eq`) → the threaded dictionary,
                    // exactly like any other trait-method call.
                    match self.generic_dict("eq") {
                        Some(dict) => {
                            let call = format!("{dict}.eq({l}, {r})");
                            if op == BinOp::Eq {
                                call
                            } else {
                                format!("(!{call})")
                            }
                        }
                        None => format!("({l} {jop} {r})"),
                    }
                } else {
                    format!("({l} {jop} {r})")
                }
            }
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                // Bound-generic operand (`A: Ord`) → the threaded `Ord`
                // dictionary via `cmp`, comparing the resulting `Ordering` tag.
                // Monomorphic primitive / concrete uses keep native operators.
                if self.head_name(s, lhs).is_none() {
                    if let Some(dict) = self.generic_dict("cmp") {
                        let cmp = format!("{dict}.cmp({l}, {r}).tag");
                        return match op {
                            BinOp::Lt => format!("({cmp} === \"Less\")"),
                            BinOp::Le => format!("({cmp} !== \"Greater\")"),
                            BinOp::Gt => format!("({cmp} === \"Greater\")"),
                            BinOp::Ge => format!("({cmp} !== \"Less\")"),
                            _ => unreachable!(),
                        };
                    }
                }
                let jop = match op {
                    BinOp::Lt => "<",
                    BinOp::Le => "<=",
                    BinOp::Gt => ">",
                    _ => ">=",
                };
                format!("({l} {jop} {r})")
            }
            BinOp::Concat => {
                let is_string = self
                    .head_name(s, lhs)
                    .map(|n| n == "String")
                    .unwrap_or(false);
                if is_string {
                    format!("({l} + {r})")
                } else {
                    format!("{l}.concat({r})")
                }
            }
            _ => {
                let jop = match op {
                    BinOp::Add => "+",
                    BinOp::Sub => "-",
                    BinOp::Mul => "*",
                    BinOp::Div => "/",
                    BinOp::Rem => "%",
                    _ => "?",
                };
                format!("({l} {jop} {r})")
            }
        }
    }

    // ---- calls ---------------------------------------------------------

    fn call(&self, s: Src, call_e: ExprId, callee: ExprId, args: &[ExprId]) -> String {
        // No `|>`/`applyTo` special case: the M2 fixity pass already performs the
        // pipe-first splice generically (hole-marker fixity, grammar revision
        // 2026-07-08), so `x |> f(a)` reaches codegen as an ordinary `f(x, a)`
        // call. A bare `x |> f` reaches here as `applyTo(x, f)` and lowers like
        // any other std call.
        self.render_call(s, call_e, callee, args, None)
    }

    /// Render a call, optionally with an already-emitted first argument
    /// (pipe / UFCS receiver).
    fn render_call(
        &self,
        s: Src,
        call_e: ExprId,
        callee: ExprId,
        args: &[ExprId],
        prepend: Option<String>,
    ) -> String {
        let mut arg_strs: Vec<String> = Vec::new();
        if let Some(p) = prepend.clone() {
            arg_strs.push(p);
        }
        for a in args {
            arg_strs.push(self.expr(s, *a));
        }

        // Prefer the resolution recorded at the callee, then the call site.
        let res = self.res_at(s, callee).or_else(|| self.res_at(s, call_e));

        match &s.ast.expr(callee).kind {
            ExprKind::Ident(sym) => {
                let name = self.sym(*sym);
                // A trait method reached by a permissive/bound resolution (its
                // receiver is the first argument): route through the coherent
                // instance dictionary or the threaded dict param.
                if let Some(d) = self.method_dict_call(s, *sym, args.first().copied(), &res) {
                    return format!("{d}.{name}({})", arg_strs.join(", "));
                }
                match res {
                    Some(Resolution::Ctor(d)) => self.ctor_apply(d, &arg_strs),
                    Some(Resolution::TraitMethod {
                        trait_def,
                        method,
                        instance,
                        ..
                    }) => self.trait_call(s, call_e, trait_def, method, instance, &arg_strs),
                    Some(Resolution::Direct(d)) => {
                        let dicts = self.dict_args_for_call(s, call_e, d);
                        let all = join_args(&dicts, &arg_strs);
                        format!("{}({all})", self.value_name(d))
                    }
                    _ => {
                        if RUNTIME_PRIMS.contains(&name.as_str()) {
                            self.use_prim(&name);
                        }
                        format!("{}({})", js_ident(&name), arg_strs.join(", "))
                    }
                }
            }
            ExprKind::Ctor { path, .. } => match res {
                Some(Resolution::Ctor(d)) => self.ctor_apply(d, &arg_strs),
                _ => {
                    let last = path.last().map(|p| self.sym(p.name)).unwrap_or_default();
                    self.ctor_apply_named(&last, &arg_strs)
                }
            },
            ExprKind::Field { base, name } => {
                let mname = self.sym(*name);
                // A trait method by UFCS (`self.area()`): the receiver is `base`.
                if let Some(d) = self.method_dict_call(s, *name, Some(*base), &res) {
                    let mut all = vec![self.expr(s, *base)];
                    all.extend(arg_strs);
                    return format!("{d}.{mname}({})", all.join(", "));
                }
                match res {
                    Some(Resolution::FieldCall(_)) | Some(Resolution::Field(_)) => {
                        format!("{}.{mname}({})", self.expr(s, *base), arg_strs.join(", "))
                    }
                    Some(Resolution::TraitMethod {
                        trait_def,
                        method,
                        instance,
                        ..
                    }) => {
                        let mut all = vec![self.expr(s, *base)];
                        all.extend(arg_strs);
                        self.trait_call(s, call_e, trait_def, method, instance, &all)
                    }
                    Some(Resolution::Direct(d)) => {
                        // `Ns.method(args)` when the base is an uppercase
                        // namespace path (`Ref.new(0.0)`); UFCS otherwise.
                        if let ExprKind::Ctor { path, .. } = &s.ast.expr(*base).kind {
                            let ns = path.last().map(|p| self.sym(p.name)).unwrap_or_default();
                            self.referenced_ns.borrow_mut().insert(ns.clone());
                            format!("{ns}.{mname}({})", arg_strs.join(", "))
                        } else {
                            self.ufcs_direct(s, *base, d, &mname, arg_strs)
                        }
                    }
                    _ => {
                        // A permissive UFCS whose method name is a prelude prim
                        // (`x.okOr(e)`) binds the free std function.
                        if RUNTIME_PRIMS.contains(&mname.as_str()) {
                            self.use_prim(&mname);
                            let mut all = vec![self.expr(s, *base)];
                            all.extend(arg_strs);
                            format!("{mname}({})", all.join(", "))
                        } else {
                            format!("{}.{mname}({})", self.expr(s, *base), arg_strs.join(", "))
                        }
                    }
                }
            }
            _ => format!("({})({})", self.expr(s, callee), arg_strs.join(", ")),
        }
    }

    /// If a call names a trait method (via a permissive `Unknown` resolution or
    /// a bound-generic `TraitMethod`), return the dictionary JS expression to
    /// route it through — the coherent instance for a concrete receiver, or the
    /// enclosing body's threaded dict param. `None` when it is not a trait
    /// method or a concrete non-bound instance already handles it.
    fn method_dict_call(
        &self,
        s: Src,
        method: Symbol,
        receiver: Option<ExprId>,
        res: &Option<Resolution>,
    ) -> Option<String> {
        // A concrete-instance `TraitMethod` (no bound) keeps its direct dict
        // call via `trait_call`; only intercept permissive/bound resolutions.
        let intercept = match res {
            Some(Resolution::Unknown) | None => true,
            Some(Resolution::TraitMethod { instance, .. }) => instance.is_none(),
            _ => false,
        };
        if !intercept {
            return None;
        }
        // Method names are NOT globally unique across traits (std's derive
        // traits declare `show`, `eq`, …), so resolve against every candidate
        // trait declaring this method: a concrete receiver picks the candidate
        // with a coherent instance; a bound-generic receiver picks the candidate
        // whose dictionary is threaded into the enclosing body.
        let candidates = self.trait_methods.get(&method)?;
        let recv = receiver?;
        let ty = s.tables.expr_ty.get(&recv)?;
        if let Some(head) = self.ty_head_def(ty) {
            for td in candidates {
                if self.ti.instances.contains_key(&(*td, head)) {
                    return Some(self.instance_dict(*td, head));
                }
            }
        }
        let dp = self.dict_params.borrow();
        candidates.iter().find_map(|td| dp.get(td).cloned())
    }

    /// Dictionary arguments to prepend to a call of a bound-generic function:
    /// one per trait bound on each generic parameter, resolved against the
    /// site's instantiation (`totalArea(shapes)` -> `totalArea(Area_Shape,
    /// shapes)`).
    fn dict_args_for_call(&self, s: Src, site: ExprId, d: DefId) -> Vec<String> {
        let Some(fs) = self.fn_sig(d) else {
            return Vec::new();
        };
        if fs.generics.iter().all(|g| g.bounds.is_empty()) {
            return Vec::new();
        }
        let insts = s.tables.instantiations.get(&site);
        let mut dicts = Vec::new();
        for (i, g) in fs.generics.iter().enumerate() {
            for &bt in &g.bounds {
                let dict = insts
                    .and_then(|tys| tys.get(i))
                    .and_then(|ty| self.dict_for(bt, ty))
                    .unwrap_or_else(|| format!("${}", self.def_name(bt)));
                dicts.push(dict);
            }
        }
        dicts
    }

    /// A UFCS call `base.f(args)` resolving to a direct value `f`: a prelude
    /// prim binds the free function; a std/foreign member is namespaced by the
    /// receiver's nominal type (`acc.modify(g)` -> `Ref.modify(acc, g)`); a
    /// same-module free function stays `f(base, args)`.
    fn ufcs_direct(
        &self,
        s: Src,
        base: ExprId,
        d: DefId,
        mname: &str,
        args: Vec<String>,
    ) -> String {
        let name = self.def_name(d);
        let mut all = vec![self.expr(s, base)];
        all.extend(args);
        if RUNTIME_PRIMS.contains(&name.as_str()) {
            self.use_prim(&name);
            return format!("{name}({})", all.join(", "));
        }
        if self.def_module(d) != self.cur_mid() {
            if let Some(ns) = self.head_name(s, base) {
                if !PRIMS.contains(&ns.as_str()) {
                    self.referenced_ns.borrow_mut().insert(ns.clone());
                    return format!("{ns}.{mname}({})", all.join(", "));
                }
            }
            self.referenced_defs.borrow_mut().insert(name.clone());
        }
        format!("{}({})", js_ident(&name), all.join(", "))
    }

    fn ctor_apply(&self, d: DefId, args: &[String]) -> String {
        let name = self.def_name(d);
        self.ctor_apply_named(&name, args)
    }

    fn ctor_apply_named(&self, name: &str, args: &[String]) -> String {
        match name {
            "Some" | "Ok" | "Err" => {
                let payload = args.first().cloned().unwrap_or_else(|| "undefined".into());
                format!("{{ tag: {}, _0: {payload} }}", js_string(name))
            }
            "None" => "{ tag: \"None\" }".into(),
            "JsError" => {
                self.use_prim("JsError");
                format!("new JsError({})", args.join(", "))
            }
            _ => format!("{}({})", js_ident(name), args.join(", ")),
        }
    }

    fn trait_call(
        &self,
        _s: Src,
        call_e: ExprId,
        trait_def: DefId,
        method: Symbol,
        instance: Option<(DefId, DefId)>,
        args: &[String],
    ) -> String {
        let _ = call_e;
        match instance {
            Some((_tr, head)) => {
                let dn = self.instance_dict(trait_def, head);
                format!("{dn}.{}({})", self.sym(method), args.join(", "))
            }
            // A bound-generic method with no concrete instance routes through
            // the threaded dict param (or falls back to `$Trait`).
            None => {
                let dict = self
                    .dict_params
                    .borrow()
                    .get(&trait_def)
                    .cloned()
                    .unwrap_or_else(|| format!("${}", self.def_name(trait_def)));
                format!("{dict}.{}({})", self.sym(method), args.join(", "))
            }
        }
    }

    // ================================================================
    // Effect lowering: `do`, `?`, `try`, `await`, `pure`
    // ================================================================

    /// Lower an expression that may contain effect constructs, emitting any
    /// preamble statements into `out` and returning the JS value expression.
    /// Effect-free subtrees delegate to [`expr`] unchanged.
    fn lower_val(&self, s: Src, e: ExprId, out: &mut Vec<String>, ind: usize) -> String {
        if !has_effect(s, e) {
            return self.expr(s, e);
        }
        match &s.ast.expr(e).kind {
            // Grouping around an effectful operand carries no precedence here
            // (the operand is a complete expression); drop it so a `(try e)?`
            // short-circuits on the fence's own temp rather than re-binding.
            ExprKind::Paren(inner) => self.lower_val(s, *inner, out, ind),
            ExprKind::Try(inner) => {
                let v = self.lower_val(s, *inner, out, ind);
                self.lower_qmark(s, e, *inner, v, out, ind)
            }
            ExprKind::Await(inner) => {
                let operand = self.lower_val(s, *inner, out, ind);
                // `await import(P)` awaits the `__devtypeImport(...)` call
                // directly — it already yields a `Promise<Result<…>>`, so the
                // thunk-invoking `()` the plain-async path would append must NOT
                // be emitted (it would call the resolved `Result`).
                let is_dyn = matches!(
                    &s.ast.expr(strip_paren(s, *inner)).kind,
                    ExprKind::DynImport(_)
                );
                let direct = is_dyn
                    || s.tables
                        .awaits
                        .get(&e)
                        .map(|i| i.direct_async_callee)
                        .unwrap_or(true);
                if direct {
                    format!("await {operand}")
                } else {
                    format!("await {operand}()")
                }
            }
            ExprKind::Pure(inner) => self.lower_pure(s, e, *inner, out, ind),
            ExprKind::Do { stmts, trailing } => {
                self.lower_do_value(s, e, stmts, *trailing, out, ind)
            }
            ExprKind::DynImport(path) => self.lower_dynimport(path),
            ExprKind::Binary { op, lhs, rhs } => {
                let l = self.lower_val(s, *lhs, out, ind);
                let r = self.lower_val(s, *rhs, out, ind);
                self.binary_join(s, *op, *lhs, l, r)
            }
            // Fallback: no shallow carrier matched — evaluate purely (the
            // `has_effect` walk guarantees this branch is unreached for the
            // constructs above).
            _ => self.expr(s, e),
        }
    }

    /// `e?` — propagate the enclosing boundary's `Err`/`None` per the resolved
    /// [`QMarkTarget`]. Reuses an already-bound simple operand temp (so
    /// `(try e)?` short-circuits on the try fence's own result).
    fn lower_qmark(
        &self,
        s: Src,
        e: ExprId,
        inner: ExprId,
        v: String,
        out: &mut Vec<String>,
        ind: usize,
    ) -> String {
        let is_option = self.head_name(s, inner).as_deref() == Some("Option");
        let tag = if is_option { "None" } else { "Err" };
        let tmp = if is_simple_ident(&v) {
            v
        } else {
            let t = self.fresh();
            push(out, ind, &format!("const {t} = {v};"));
            t
        };
        match s.tables.qmark_targets.get(&e) {
            Some(QMarkTarget::Throw) => {
                self.use_prim("DevTypeRaise");
                push(
                    out,
                    ind,
                    &format!("if ({tmp}.tag === \"Err\") throw new DevTypeRaise({tmp}._0);"),
                );
            }
            _ => {
                // C1/C2/C3/C8: early-return the Err/None (an async body resolves
                // with it; a lambda body returns it — same statement).
                push(
                    out,
                    ind,
                    &format!("if ({tmp}.tag === \"{tag}\") return {tmp};"),
                );
            }
        }
        format!("{tmp}._0")
    }

    /// `pure(x)` outside a `do` block: lift `x` into the expected monad by the
    /// site's checked type head (`Option`->`Some`, `Result`->`Ok`, `Effect`->a
    /// thunk of the value, `Promise`->an async thunk).
    fn lower_pure(
        &self,
        s: Src,
        e: ExprId,
        inner: ExprId,
        out: &mut Vec<String>,
        ind: usize,
    ) -> String {
        let v = self.lower_val(s, inner, out, ind);
        match self.head_name(s, e).as_deref() {
            Some("Option") => format!("{{ tag: \"Some\", _0: {v} }}"),
            Some("Effect") => format!("() => {v}"),
            Some("Promise") => format!("async () => {v}"),
            _ => format!("{{ tag: \"Ok\", _0: {v} }}"),
        }
    }

    /// `import(A.B)` — the `Promise<Result<Module, ImportError>>` adapter over
    /// native `import()` routed through the bundler's shared `__devtypeImport`
    /// loader (`docs/reference/bundling.md`, code splitting and the loader). The loader takes the
    /// site's literal-specifier thunk, an identity projection (`m.member` lowers
    /// to `ns.member`, so members stay shakeable across the async split), and
    /// per-site `opts`. The root-relative `import("./…")` specifier is rewritten
    /// to the hashed chunk path by the bundler; the identity view means no eager
    /// re-projection pins the target's exports.
    fn lower_dynimport(&self, path: &[PathSeg]) -> String {
        let spec = self.mirror_path(path);
        self.use_prim("__devtypeImport");
        format!("__devtypeImport(() => import(\"{spec}\"), (ns) => ns, {{}})")
    }

    /// The `Ok`/`Some` constructor tag a `do` block's `pure`/trailing lifts
    /// into, from the block's checked result type.
    fn do_ok_tag(&self, s: Src, do_e: ExprId) -> &'static str {
        match self.head_name(s, do_e).as_deref() {
            Some("Option") => "Some",
            _ => "Ok",
        }
    }

    // ---- `do` blocks ---------------------------------------------------

    /// A `do` block in tail (return) position, dispatched on its monad.
    fn emit_do_tail(
        &self,
        s: Src,
        e: ExprId,
        stmts: &[DoStmt],
        trailing: ExprId,
        out: &mut Vec<String>,
        ind: usize,
    ) {
        match s.tables.do_kinds.get(&e).copied() {
            Some(DoKind::Effect) => {
                push(out, ind, "return () => {");
                self.emit_effect_do(s, stmts, trailing, out, ind + 1);
                push(out, ind, "};");
            }
            Some(DoKind::Promise) => {
                push(out, ind, "return (async () => {");
                self.emit_promise_do(s, stmts, trailing, out, ind + 1);
                push(out, ind, "});");
            }
            Some(DoKind::Dict { trait_def, head }) => {
                let v = self.lower_dict_do(s, e, stmts, trailing, trait_def, head);
                push(out, ind, &format!("return {v};"));
            }
            // Result / Option: flat early returns (the default).
            _ => self.emit_optres_do_tail(s, e, stmts, trailing, out, ind),
        }
    }

    /// A `do` block in value position: same lowerings, delivered as an
    /// expression (a labeled-break block for Option/Result, a thunk for
    /// Effect/Promise, a `bind` chain for user monads).
    fn lower_do_value(
        &self,
        s: Src,
        e: ExprId,
        stmts: &[DoStmt],
        trailing: ExprId,
        out: &mut Vec<String>,
        ind: usize,
    ) -> String {
        match s.tables.do_kinds.get(&e).copied() {
            Some(DoKind::Effect) => {
                let mut lines = Vec::new();
                self.emit_effect_do(s, stmts, trailing, &mut lines, 1);
                format!("() => {}", block_expr(&lines))
            }
            Some(DoKind::Promise) => {
                let mut lines = Vec::new();
                self.emit_promise_do(s, stmts, trailing, &mut lines, 1);
                format!("(async () => {})", block_expr(&lines))
            }
            Some(DoKind::Dict { trait_def, head }) => {
                self.lower_dict_do(s, e, stmts, trailing, trait_def, head)
            }
            _ => {
                // Option/Result non-tail: a labeled-break block, still flat.
                let res = self.fresh();
                let lbl = format!("_do{}", self.tmp.get());
                self.tmp.set(self.tmp.get() + 1);
                push(out, ind, &format!("let {res};"));
                push(out, ind, &format!("{lbl}: {{"));
                self.emit_optres_do_break(s, e, stmts, trailing, &res, &lbl, out, ind + 1);
                push(out, ind, "}");
                res
            }
        }
    }

    /// Effect `do`: one thunk body — `<-` binds run their effect (`e()`), pure
    /// `let`s defer into the thunk, the trailing effect is run and returned
    /// (Unit erasure keeps `undefined`).
    fn emit_effect_do(
        &self,
        s: Src,
        stmts: &[DoStmt],
        trailing: ExprId,
        out: &mut Vec<String>,
        ind: usize,
    ) {
        for st in stmts {
            match st {
                DoStmt::Bind { pat, value, .. } => {
                    let run = self.effect_run(s, *value, out, ind);
                    match self.pat_binding(s, *pat) {
                        Some(b) => push(out, ind, &format!("const {b} = {run};")),
                        None => push(out, ind, &format!("{run};")),
                    }
                }
                DoStmt::Let { pat, value, .. } => {
                    let v = self.lower_val(s, *value, out, ind);
                    match self.pat_binding(s, *pat) {
                        Some(b) => push(out, ind, &format!("const {b} = {v};")),
                        None => push(out, ind, &format!("{v};")),
                    }
                }
                DoStmt::Expr(e) => {
                    let run = self.effect_run(s, *e, out, ind);
                    push(out, ind, &format!("{run};"));
                }
            }
        }
        // Trailing effect value: run and return (a `pure(x)` trailing returns
        // the bare value; a Unit-typed effect still returns `undefined`).
        let run = self.effect_run(s, trailing, out, ind);
        push(out, ind, &format!("return {run};"));
    }

    /// Lower an operand in an Effect run position: a `pure(x)` is its bare value
    /// `x`; any other `Effect`-typed value is a thunk, so it is called (`e()`).
    fn effect_run(&self, s: Src, e: ExprId, out: &mut Vec<String>, ind: usize) -> String {
        if let ExprKind::Pure(inner) = &s.ast.expr(e).kind {
            return self.lower_val(s, *inner, out, ind);
        }
        let v = self.lower_val(s, e, out, ind);
        if self.head_name(s, e).as_deref() == Some("Effect") {
            format!("{v}()")
        } else {
            v
        }
    }

    /// Promise `do`: native `await` for each `<-` bind; a statically-known
    /// async callee awaits directly, any other Promise thunk awaits `e()`.
    fn emit_promise_do(
        &self,
        s: Src,
        stmts: &[DoStmt],
        trailing: ExprId,
        out: &mut Vec<String>,
        ind: usize,
    ) {
        for st in stmts {
            match st {
                DoStmt::Bind { pat, value, .. } => {
                    let v = self.await_run(s, *value, out, ind);
                    match self.pat_binding(s, *pat) {
                        Some(b) => push(out, ind, &format!("const {b} = {v};")),
                        None => push(out, ind, &format!("{v};")),
                    }
                }
                DoStmt::Let { pat, value, .. } => {
                    let v = self.lower_val(s, *value, out, ind);
                    match self.pat_binding(s, *pat) {
                        Some(b) => push(out, ind, &format!("const {b} = {v};")),
                        None => push(out, ind, &format!("{v};")),
                    }
                }
                DoStmt::Expr(e) => {
                    let v = self.await_run(s, *e, out, ind);
                    push(out, ind, &format!("{v};"));
                }
            }
        }
        if let ExprKind::Pure(inner) = &s.ast.expr(trailing).kind {
            let v = self.lower_val(s, *inner, out, ind);
            push(out, ind, &format!("return {v};"));
        } else {
            let v = self.await_run(s, trailing, out, ind);
            push(out, ind, &format!("return {v};"));
        }
    }

    /// A Promise run-position operand: `await f(x)` for a statically-known async
    /// callee, else `await e()`.
    fn await_run(&self, s: Src, e: ExprId, out: &mut Vec<String>, ind: usize) -> String {
        let direct = matches!(&s.ast.expr(e).kind, ExprKind::Call { callee, .. }
            if self.static_async_callee(s, *callee));
        let v = self.lower_val(s, e, out, ind);
        if direct {
            format!("await {v}")
        } else {
            format!("await {v}()")
        }
    }

    /// Whether a callee resolves to a statically-known `async function` (native
    /// or foreign) — eligible for a direct `await f(x)` with no thunk.
    fn static_async_callee(&self, s: Src, callee: ExprId) -> bool {
        match self.res_at(s, callee) {
            Some(Resolution::Direct(d)) => self.fn_sig(d).map(|fs| fs.is_async).unwrap_or(false),
            _ => false,
        }
    }

    /// Option/Result `do` in tail position: flat early returns.
    fn emit_optres_do_tail(
        &self,
        s: Src,
        e: ExprId,
        stmts: &[DoStmt],
        trailing: ExprId,
        out: &mut Vec<String>,
        ind: usize,
    ) {
        for st in stmts {
            self.emit_optres_stmt(s, st, out, ind, None);
        }
        let v = self.do_trailing_value(s, e, trailing, out, ind);
        push(out, ind, &format!("return {v};"));
    }

    /// Option/Result `do` in value position: a labeled-break block assigning to
    /// `res`, breaking to `lbl` on the first `None`/`Err`.
    #[allow(clippy::too_many_arguments)]
    fn emit_optres_do_break(
        &self,
        s: Src,
        e: ExprId,
        stmts: &[DoStmt],
        trailing: ExprId,
        res: &str,
        lbl: &str,
        out: &mut Vec<String>,
        ind: usize,
    ) {
        for st in stmts {
            self.emit_optres_stmt(s, st, out, ind, Some((res, lbl)));
        }
        let v = self.do_trailing_value(s, e, trailing, out, ind);
        push(out, ind, &format!("{res} = {v};"));
    }

    /// One Option/Result `do` statement. `brk` is `Some((res, lbl))` in value
    /// position (assign + `break`), `None` in tail position (early `return`).
    fn emit_optres_stmt(
        &self,
        s: Src,
        st: &DoStmt,
        out: &mut Vec<String>,
        ind: usize,
        brk: Option<(&str, &str)>,
    ) {
        match st {
            DoStmt::Bind { pat, value, .. } => {
                let v = self.lower_val(s, *value, out, ind);
                let tag = if self.head_name(s, *value).as_deref() == Some("Option") {
                    "None"
                } else {
                    "Err"
                };
                let tmp = if is_simple_ident(&v) {
                    v
                } else {
                    let t = self.fresh();
                    push(out, ind, &format!("const {t} = {v};"));
                    t
                };
                match brk {
                    Some((res, lbl)) => {
                        push(
                            out,
                            ind,
                            &format!(
                                "if ({tmp}.tag === \"{tag}\") {{ {res} = {tmp}; break {lbl}; }}"
                            ),
                        );
                    }
                    None => push(
                        out,
                        ind,
                        &format!("if ({tmp}.tag === \"{tag}\") return {tmp};"),
                    ),
                }
                if let Some(b) = self.pat_binding(s, *pat) {
                    push(out, ind, &format!("const {b} = {tmp}._0;"));
                }
            }
            DoStmt::Let { pat, value, .. } => {
                let v = self.lower_val(s, *value, out, ind);
                match self.pat_binding(s, *pat) {
                    Some(b) => push(out, ind, &format!("const {b} = {v};")),
                    None => push(out, ind, &format!("{v};")),
                }
            }
            DoStmt::Expr(e) => {
                let v = self.lower_val(s, *e, out, ind);
                push(out, ind, &format!("{v};"));
            }
        }
    }

    /// The trailing value of an Option/Result `do`: a `pure(x)` lifts into the
    /// block's `Some`/`Ok`; any other expression is the monadic value itself.
    fn do_trailing_value(
        &self,
        s: Src,
        do_e: ExprId,
        trailing: ExprId,
        out: &mut Vec<String>,
        ind: usize,
    ) -> String {
        if let ExprKind::Pure(inner) = &s.ast.expr(trailing).kind {
            let v = self.lower_val(s, *inner, out, ind);
            let tag = self.do_ok_tag(s, do_e);
            format!("{{ tag: \"{tag}\", _0: {v} }}")
        } else {
            self.lower_val(s, trailing, out, ind)
        }
    }

    /// User-monad `do`: the right-nested `Dict.bind(m, (x) => …)` closure chain
    /// (`docs/guide/13-do-notation.md`, user-monad dictionaries), terminated by `Dict.pure(trailing)`.
    fn lower_dict_do(
        &self,
        s: Src,
        _do_e: ExprId,
        stmts: &[DoStmt],
        trailing: ExprId,
        trait_def: DefId,
        head: DefId,
    ) -> String {
        let dict = dict_name(&self.def_name(trait_def), &self.def_name(head));
        self.dict_do_chain(s, stmts, trailing, &dict)
    }

    fn dict_do_chain(&self, s: Src, stmts: &[DoStmt], trailing: ExprId, dict: &str) -> String {
        match stmts.first() {
            None => {
                // Trailing: `pure(x)` -> `Dict.pure(x)`; else the value itself.
                if let ExprKind::Pure(inner) = &s.ast.expr(trailing).kind {
                    format!("{dict}.pure({})", self.expr(s, *inner))
                } else {
                    self.expr(s, trailing)
                }
            }
            Some(DoStmt::Bind { pat, value, .. }) => {
                let m = self.expr(s, *value);
                let b = self.pat_binding(s, *pat).unwrap_or_else(|| "_".into());
                let rest = self.dict_do_chain(s, &stmts[1..], trailing, dict);
                format!("{dict}.bind({m}, ({b}) => {rest})")
            }
            Some(DoStmt::Let { pat, value, .. }) => {
                let v = self.expr(s, *value);
                let b = self.pat_binding(s, *pat).unwrap_or_else(|| "_".into());
                let rest = self.dict_do_chain(s, &stmts[1..], trailing, dict);
                // A pure `let` becomes an IIFE-free comma via an arrow binding.
                format!("((({b}) => {rest})({v}))")
            }
            Some(DoStmt::Expr(e)) => {
                let m = self.expr(s, *e);
                let rest = self.dict_do_chain(s, &stmts[1..], trailing, dict);
                format!("{dict}.bind({m}, (_) => {rest})")
            }
        }
    }

    /// A `for` comprehension `for pat in iter { body }` lowers to
    /// `iter.map((pat) => body)` — source-mirroring (revision 2026-07-09). A
    /// body that is a single trailing expression emits `(pat) => (expr)`; a body
    /// with statements emits an arrow with a block body ending in `return`.
    /// Nested/complex patterns reuse the lambda-pattern lowering (`pat_binding`).
    fn for_expr(&self, s: Src, pat: PatId, iter: ExprId, body: &Block) -> String {
        let bind = self.pat_binding(s, pat).unwrap_or_else(|| "_".into());
        let recv = self.expr(s, iter);
        if body.stmts.is_empty() {
            let val = match body.trailing {
                Some(t) => self.expr(s, t),
                None => "undefined".into(),
            };
            format!("{recv}.map(({bind}) => ({val}))")
        } else {
            let mut lines = Vec::new();
            self.emit_block_tail(s, body, &mut lines, 1);
            let mut out = format!("{recv}.map(({bind}) => {{\n");
            for l in &lines {
                out.push_str(l);
                out.push('\n');
            }
            out.push_str("})");
            out
        }
    }

    fn iife(&self, lines: &[String]) -> String {
        let mut out = String::from("(() => {\n");
        for l in lines {
            out.push_str(l);
            out.push('\n');
        }
        out.push_str("})()");
        out
    }
}

// ---- free helpers ----------------------------------------------------------

fn push(out: &mut Vec<String>, ind: usize, s: &str) {
    out.push(format!("{}{}", "  ".repeat(ind), s));
}

/// Peel `(…)` grouping to reach the carried expression (used to see through a
/// parenthesized `import(P)` under `await`).
fn strip_paren(s: Src, mut e: ExprId) -> ExprId {
    while let ExprKind::Paren(inner) = &s.ast.expr(e).kind {
        e = *inner;
    }
    e
}

/// Whether a subtree contains an effect construct that requires
/// statement-oriented lowering (`?`, `try`, `try/catch`, `await`, `do`,
/// `pure`, `import(P)`), so a value position must route through `lower_val`.
/// `TryCatch` lowers to a native try/catch statement (an IIFE in value
/// position), so it belongs on this list like the other statement-shaped
/// constructs; `lower_val` has no shallow carrier for it and reaches it via
/// the [`Emitter::expr`] fallback, which produces the IIFE.
fn has_effect(s: Src, e: ExprId) -> bool {
    match &s.ast.expr(e).kind {
        ExprKind::Try(_)
        | ExprKind::TryCatch { .. }
        | ExprKind::Await(_)
        | ExprKind::Pure(_)
        | ExprKind::Do { .. }
        | ExprKind::DynImport(_) => true,
        ExprKind::Paren(x) | ExprKind::Unary { operand: x, .. } | ExprKind::Unwrap(x) => {
            has_effect(s, *x)
        }
        ExprKind::Binary { lhs, rhs, .. } => has_effect(s, *lhs) || has_effect(s, *rhs),
        ExprKind::Field { base, .. } | ExprKind::Index { base, .. } => has_effect(s, *base),
        ExprKind::Call { callee, args } => {
            has_effect(s, *callee) || args.iter().any(|a| has_effect(s, *a))
        }
        ExprKind::Tuple(xs) | ExprKind::Array(xs) => xs.iter().any(|x| has_effect(s, *x)),
        ExprKind::Record { fields, spread, .. } => {
            spread.map(|x| has_effect(s, x)).unwrap_or(false)
                || fields
                    .iter()
                    .any(|f| f.value.map(|v| has_effect(s, v)).unwrap_or(false))
        }
        _ => false,
    }
}

/// Join prepended dictionary arguments with the ordinary arguments.
fn join_args(dicts: &[String], args: &[String]) -> String {
    let mut all: Vec<String> = dicts.to_vec();
    all.extend_from_slice(args);
    all.join(", ")
}

/// Wrap a list of statement lines in a `{ … }` block body (for arrow bodies).
fn block_expr(lines: &[String]) -> String {
    let mut out = String::from("{\n");
    for l in lines {
        out.push_str(l);
        out.push('\n');
    }
    out.push('}');
    out
}

fn method_name_text(m: MethodName, itn: &Interner) -> String {
    match m {
        MethodName::Ident(s) => itn.resolve(s).to_string(),
        MethodName::Pure => "pure".to_string(),
    }
}

/// Whether a rendered expression is already a plain identifier / member access
/// safe to re-reference without a temp.
fn is_simple_ident(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '$' || c == '.')
}

/// A block that is exactly one trailing expression (no statements).
fn simple_block_expr(b: &Block) -> Option<ExprId> {
    if b.stmts.is_empty() {
        b.trailing
    } else {
        None
    }
}

fn strip_quotes(raw: &str) -> String {
    raw.strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .map(decode_escapes)
        .unwrap_or_else(|| raw.to_string())
}

fn strip_char_quotes(raw: &str) -> String {
    raw.strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
        .map(decode_escapes)
        .unwrap_or_else(|| raw.to_string())
}

/// Strip the source delimiters from one interpolation text piece: a leading
/// `"` or `}`, and a trailing `${` or `"`.
fn strip_interp_delims(raw: &str) -> String {
    let mut t = raw;
    if let Some(rest) = t.strip_prefix('"') {
        t = rest;
    } else if let Some(rest) = t.strip_prefix('}') {
        t = rest;
    }
    if let Some(rest) = t.strip_suffix("${") {
        t = rest;
    } else if let Some(rest) = t.strip_suffix('"') {
        t = rest;
    }
    t.to_string()
}

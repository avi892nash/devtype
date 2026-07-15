//! `.dti` interface files (M3): the syntactic projection of a module's public
//! surface.
//!
//! For M3 there is no type checker, so the interface is derived **syntactically**
//! from the parsed AST: keep every `export` declaration, erase all bodies, print
//! the signatures in canonical order. The result is a `.dti` file whose header
//! is `interface <ModulePath>` (vs a source file's `module <ModulePath>`).
//!
//! ## What lands in the interface
//!
//! - `export function` — full signature (incl. `async`, `throws`), no body.
//! - `export let` — name + type (no initializer).
//! - `export type` alias — the full aliased type.
//! - `export type` record / `export enum` — the *exported surface*: fields /
//!   variants marked individually `export` are kept; if none are, the type is
//!   **abstract** (name + generics only).
//! - `export trait` — trait head + method signatures (default bodies erased).
//! - `impl` — a coherence row `impl Trait<Head> { <method sigs> }` (bodies
//!   erased). Impl visibility is derived, so impls are always emitted.
//! - `export foreign …` — printed like its native counterpart (the `foreign`
//!   keyword and JS target are a private lowering detail; `async`/`throws` are
//!   part of the type and kept).
//! - re-exports (`export { .. } from P`, `export *`) — kept as edges.
//! - nested `export module` blocks — kept, recursively projected.
//!
//! ## Ordering (golden-driven, then deterministic)
//!
//! Where the golden `.dti` fixes a form we follow it exactly. The golden keeps
//! declarations in **source order**, so the derived interface preserves source
//! order too (this is also what the incremental-hash story wants: a stable
//! projection of the source). Imports precede declarations, mirroring a source
//! file. Determinism is therefore trivially satisfied — two runs over the same
//! AST are byte-identical.
//!
//! ## Reuse for M4
//!
//! The derivation walks the same [`devtype_syntax::Ast`] the parser built and
//! reuses [`devtype_syntax::printer::Printer`]'s `write_type` for every type,
//! so signature rendering is identical to source. M4's checker can call
//! [`derive_interface`] unchanged once it has a checked AST, or build an
//! [`Interface`] value directly and print it via [`Interface::render`].

use blake3::Hasher;
use devtype_base::Interner;
use devtype_syntax::ast::*;
use devtype_syntax::printer::Printer;

mod parse;
pub use parse::{parse_interface, InterfaceParseError};

/// A parsed `.dti` interface, read back from `.dti` text via the interface
/// parser. For M3 this is a thin structural view: the header path, the retained
/// import lines, and the exported declaration lines (as canonical text), which
/// is enough for round-trip and hashing. M4 grows this into a typed interface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interface {
    /// The `interface A.B.C` header path segments.
    pub module_path: Vec<String>,
    /// Whether the facade is config-sealed (the `sealed` marker line).
    pub sealed: bool,
    /// Retained `import` lines, canonical text (without trailing newline).
    pub imports: Vec<String>,
    /// Exported signature/declaration lines, canonical text.
    pub decls: Vec<String>,
}

impl Interface {
    /// Render this interface back to canonical `.dti` text. The inverse of
    /// [`parse_interface`] modulo comments: `render(parse_interface(x)) == x`
    /// for any text this crate produced.
    pub fn render(&self) -> String {
        let mut out = String::new();
        out.push_str("interface ");
        out.push_str(&self.module_path.join("."));
        out.push('\n');
        if self.sealed {
            out.push_str("\nsealed\n");
        }
        if !self.imports.is_empty() {
            out.push('\n');
            for i in &self.imports {
                out.push_str(i);
                out.push('\n');
            }
        }
        // Declarations form one contiguous block after a single blank line
        // (matching the golden `.dti`: consecutive signatures are adjacent, not
        // blank-separated like source top-level decls).
        if !self.decls.is_empty() {
            out.push('\n');
            for d in &self.decls {
                out.push_str(d);
                out.push('\n');
            }
        }
        out
    }

    /// The blake3 hash of the rendered interface bytes — the content hash the
    /// incremental cache keys on (§j). Stable across runs for identical input.
    pub fn hash(&self) -> String {
        interface_hash(&self.render())
    }
}

/// blake3 hex digest of interface bytes.
pub fn interface_hash(text: &str) -> String {
    let mut h = Hasher::new();
    h.update(text.as_bytes());
    h.finalize().to_hex().to_string()
}

/// Derive the `.dti` text for one module (the file's primary module) from its
/// parsed AST.
///
/// `sealed` records the config-derived seal bit on the facade (§a): when set, a
/// `sealed` marker line is emitted just under the header.
///
/// The output is a pure function of `(ast, interner, file, sealed)` and is
/// deterministic. Nested `export module` blocks are *not* emitted here — each
/// block is its own module with its own `.dti`; call [`derive_block_interface`]
/// for a block. The header path passed as `module_path` is the source module
/// header.
pub fn derive_interface(ast: &Ast, interner: &Interner, file: &File, sealed: bool) -> String {
    derive_interface_parts(ast, interner, file, sealed).render()
}

/// Like [`derive_interface`], but returns the structured [`Interface`] instead
/// of rendered text — so a caller with cross-module knowledge (the checker's
/// `derive_all_interfaces`) can annotate re-export entries with their resolved
/// signature hashes (§j) before rendering.
pub fn derive_interface_parts(
    ast: &Ast,
    interner: &Interner,
    file: &File,
    sealed: bool,
) -> Interface {
    let path: Vec<String> = file
        .module_path
        .iter()
        .map(|s| interner.resolve(s.name).to_string())
        .collect();
    derive_from_decls(ast, interner, &path, &file.imports, &file.decls, sealed)
}

/// Derive the `.dti` for a nested `export module` block. `full_path` is the
/// block's real module path (`App.Geo.Types`). A block sees the file's imports
/// lexically, so the same import-retention pass runs over `file_imports`.
pub fn derive_block_interface(
    ast: &Ast,
    interner: &Interner,
    full_path: &[String],
    file_imports: &[Import],
    block_decls: &[DeclId],
    sealed: bool,
) -> String {
    derive_block_interface_parts(ast, interner, full_path, file_imports, block_decls, sealed)
        .render()
}

/// The [`Interface`]-returning form of [`derive_block_interface`] (see
/// [`derive_interface_parts`]).
pub fn derive_block_interface_parts(
    ast: &Ast,
    interner: &Interner,
    full_path: &[String],
    file_imports: &[Import],
    block_decls: &[DeclId],
    sealed: bool,
) -> Interface {
    derive_from_decls(ast, interner, full_path, file_imports, block_decls, sealed)
}

fn derive_from_decls(
    ast: &Ast,
    interner: &Interner,
    path: &[String],
    imports: &[Import],
    decls: &[DeclId],
    sealed: bool,
) -> Interface {
    let mut d = Deriver {
        ast,
        interner,
        used_names: Vec::new(),
        decl_lines: Vec::new(),
    };
    d.collect(decls);

    // Retain only imports whose bound names are referenced by a retained
    // signature. This is the syntactic analog of type-only tracking: an import
    // no exported signature mentions is dropped from the interface.
    let import_lines = d.retained_imports(imports);

    Interface {
        module_path: path.to_vec(),
        sealed,
        imports: import_lines,
        decls: d.decl_lines,
    }
}

/// The marker that introduces a re-export entry's resolved-signature hash
/// annotation: `export { mount } from App.Editor.Mount  // sig <hex>`.
///
/// Why it exists (§j soundness): a re-export line printed verbatim would keep a
/// barrel's `.dti` bytes unchanged when a re-exported *signature* changes in
/// the source module — breaking the normative incremental formula (a
/// dependent's cache key reads only its direct imports' `.dti` hashes). The
/// checker's `derive_all_interfaces` therefore appends the blake3 hash of the
/// resolved source signature(s) to every `export … from` entry, so a signature
/// edit rolls the barrel's `.dti` bytes (and only then its importers' keys),
/// while a body edit provably cannot. [`parse_interface`] reattaches the
/// annotation, keeping round-trip byte-exact.
pub const REEXPORT_SIG_MARKER: &str = "// sig ";

/// Append a resolved-signature hash annotation to a re-export entry.
pub fn annotate_reexport(entry: &str, hash_hex: &str) -> String {
    format!("{entry}  {REEXPORT_SIG_MARKER}{hash_hex}")
}

struct Deriver<'a> {
    ast: &'a Ast,
    interner: &'a Interner,
    /// Names referenced anywhere in the retained signatures (for import
    /// retention). Collected as resolved strings; duplicates are fine.
    used_names: Vec<String>,
    decl_lines: Vec<String>,
}

impl<'a> Deriver<'a> {
    fn sym(&self, s: devtype_base::Symbol) -> String {
        self.interner.resolve(s).to_string()
    }

    fn collect(&mut self, decls: &[DeclId]) {
        for &id in decls {
            // Nested blocks: their own .dti, not inlined into the parent's.
            if matches!(self.ast.decl(id).kind, DeclKind::ModuleBlock { .. }) {
                continue;
            }
            if let Some(line) = render_interface_decl(self.ast, self.interner, id) {
                self.scan_decl_types(id);
                self.decl_lines.push(line);
            }
        }
    }

    /// Scan a declaration's *types* for `Upper` head names, recording them for
    /// import retention.
    fn scan_decl_types(&mut self, id: DeclId) {
        let mut names = Vec::new();
        collect_decl_type_names(self.ast, id, &mut names);
        for n in names {
            self.used_names.push(self.sym(n));
        }
    }

    fn retained_imports(&self, imports: &[Import]) -> Vec<String> {
        let mut out = Vec::new();
        for imp in imports {
            let keep = import_binds_used(self.interner, imp, &self.used_names);
            if keep {
                out.push(render_import(self.ast, self.interner, imp));
            }
        }
        out
    }
}

/// Render one declaration as its canonical interface line (bodies/initializers
/// erased), or `None` if the declaration contributes nothing to the interface.
///
/// This is the SINGLE rendering used in both directions — deriving a `.dti`
/// from source, and re-printing a parsed `.dti` — so round-trip is byte-exact
/// by construction: both call this over structurally-equal ASTs.
///
/// Interface-eligible: any `export` decl (function/let/type/enum/trait/foreign),
/// every `impl` (visibility derived), and every re-export (edge). Fixity/derive
/// and non-exported decls are dropped.
pub fn render_interface_decl(ast: &Ast, interner: &Interner, id: DeclId) -> Option<String> {
    let decl = ast.decl(id);
    match &decl.kind {
        DeclKind::Impl { .. } => Some(render_impl_row(ast, interner, id)),
        DeclKind::ReExport(_) => Some(devtype_syntax::printer::print_decl(ast, interner, id)),
        DeclKind::ModuleBlock { .. } => None,
        DeclKind::Fixity { .. } | DeclKind::Derive { .. } | DeclKind::Error => None,
        _ if decl.exported => render_export_sig(ast, interner, id),
        _ => None,
    }
}

fn render_export_sig(ast: &Ast, interner: &Interner, id: DeclId) -> Option<String> {
    let decl = ast.decl(id);
    let mut p = Printer::new(ast, interner);
    p.write_str("export ");
    match &decl.kind {
        DeclKind::Fn(f) => write_fn_sig_no_body(&mut p, f),
        DeclKind::Let { name, ty, .. } => {
            p.write_str("let ");
            p.write_sym(*name);
            p.write_str(": ");
            p.write_type(*ty);
        }
        DeclKind::TypeAlias { name, generics, ty } => {
            p.write_str("type ");
            p.write_sym(*name);
            p.write_generics_pub(generics);
            p.write_str(" = ");
            p.write_type(*ty);
        }
        DeclKind::Record {
            name,
            generics,
            body,
        } => {
            p.write_str("type ");
            p.write_sym(*name);
            p.write_generics_pub(generics);
            // Transparent iff at least one field is `export`; the interface then
            // shows ONLY the exported fields (hidden fields are erased, §a).
            // No exported field => abstract (name + kind + arity only).
            if record_has_exported_field(ast, *body) {
                p.write_str(" = ");
                p.write_record_surface(*body);
            }
        }
        DeclKind::Enum {
            name,
            generics,
            variants,
        } => {
            p.write_str("enum ");
            p.write_sym(*name);
            p.write_generics_pub(generics);
            if variants.iter().any(|v| v.exported) {
                p.write_enum_surface(variants);
            }
        }
        DeclKind::Trait { .. } => {
            let body = trait_sig_text(ast, interner, id);
            p.write_str(&body);
        }
        DeclKind::Foreign(fd) => write_foreign_sig(&mut p, fd),
        _ => return None,
    }
    Some(p.finish())
}

fn render_impl_row(ast: &Ast, interner: &Interner, id: DeclId) -> String {
    let DeclKind::Impl {
        generics,
        trait_name,
        target,
        items,
    } = &ast.decl(id).kind
    else {
        unreachable!()
    };
    let mut p = Printer::new(ast, interner);
    p.write_str("impl");
    p.write_generics_pub(generics);
    p.write_str(" ");
    p.write_sym(*trait_name);
    p.write_str("<");
    p.write_impl_target_pub(target);
    p.write_str("> {");
    for f in items {
        p.write_newline_indent(1);
        write_fn_sig_no_body(&mut p, f);
    }
    p.write_str("\n}");
    p.finish()
}

/// Whether an import binds at least one name that a retained signature uses.
/// Namespace imports (`import M as P`) are kept iff `P` appears; selective
/// imports iff any bound (aliased) name appears; bare `import M` — no local
/// binding to test, so conservatively kept only if the last path segment is
/// referenced (matches the golden, which retains `App.Editor.Api (Doc)` because
/// `Doc` is used).
fn import_binds_used(interner: &Interner, imp: &Import, used: &[String]) -> bool {
    match &imp.tail {
        Some(ImportTail::Alias(a)) => used.contains(&interner.resolve(*a).to_string()),
        Some(ImportTail::Items(items)) => items.iter().any(|it| {
            let local = it.alias.unwrap_or(it.name);
            used.contains(&interner.resolve(local).to_string())
        }),
        None => imp
            .path
            .last()
            .map(|seg| used.contains(&interner.resolve(seg.name).to_string()))
            .unwrap_or(false),
    }
}

fn render_import(ast: &Ast, interner: &Interner, imp: &Import) -> String {
    // Reuse the source printer for a whole import line via a tiny file wrapper:
    // the printer's write_import is private, so re-derive the canonical text
    // with the same rules the source printer uses.
    let mut p = Printer::new(ast, interner);
    p.write_import_pub(imp);
    p.finish()
}

// ---- helpers reused from the AST -----------------------------------------

fn record_has_exported_field(ast: &Ast, body: TypeId) -> bool {
    matches!(&ast.type_(body).kind, TypeKind::Record { fields, .. } if fields.iter().any(|f| f.exported))
}

fn write_fn_sig_no_body(p: &mut Printer, f: &FnDecl) {
    if f.is_async {
        p.write_str("async ");
    }
    p.write_str("function ");
    p.write_method_name(f.name);
    p.write_generics_pub(&f.generics);
    p.write_params_pub(&f.params);
    p.write_str(" -> ");
    p.write_type(f.ret);
    if let Some(t) = f.throws {
        p.write_str(" throws ");
        p.write_type(t);
    }
}

fn write_foreign_sig(p: &mut Printer, fd: &ForeignDecl) {
    match fd {
        ForeignDecl::Fn {
            is_async,
            name,
            generics,
            params,
            ret,
            throws,
        } => {
            if *is_async {
                p.write_str("async ");
            }
            p.write_str("function ");
            p.write_sym(*name);
            p.write_generics_pub(generics);
            p.write_params_pub(params);
            p.write_str(" -> ");
            p.write_type(*ret);
            if let Some(t) = throws {
                p.write_str(" throws ");
                p.write_type(*t);
            }
        }
        ForeignDecl::Let { name, ty } => {
            p.write_str("let ");
            p.write_sym(*name);
            p.write_str(": ");
            p.write_type(*ty);
        }
        ForeignDecl::Type { name, generics } => {
            p.write_str("type ");
            p.write_sym(*name);
            p.write_generics_pub(generics);
        }
    }
}

/// Render a trait declaration's interface text (head + method signatures, with
/// default bodies erased). Uses a fresh printer over `ast`.
fn trait_sig_text(ast: &Ast, interner: &Interner, id: DeclId) -> String {
    let DeclKind::Trait {
        name,
        generics,
        items,
    } = &ast.decl(id).kind
    else {
        unreachable!()
    };
    let mut p = Printer::new(ast, interner);
    p.write_str("trait ");
    p.write_sym(*name);
    p.write_trait_generics_pub(generics);
    p.write_str(" {");
    for it in items {
        p.write_newline_indent(1);
        p.write_str("function ");
        p.write_method_name(it.name);
        p.write_generics_pub(&it.generics);
        p.write_params_pub(&it.params);
        p.write_str(" -> ");
        p.write_type(it.ret);
        if let Some(t) = it.throws {
            p.write_str(" throws ");
            p.write_type(t);
        }
        // Default bodies erased in the interface.
    }
    p.write_str("\n}");
    p.finish()
}

/// Collect every `Upper`-head name mentioned in a declaration's *type* nodes
/// (signatures, field types, variant payloads). Used for import retention and
/// (via the resolver) for private-leak checks.
pub fn collect_decl_type_names(ast: &Ast, id: DeclId, out: &mut Vec<devtype_base::Symbol>) {
    let decl = ast.decl(id);
    match &decl.kind {
        DeclKind::Fn(f) => collect_fn_type_names(ast, f, out),
        DeclKind::Let { ty, .. } => collect_type_names(ast, *ty, out),
        DeclKind::TypeAlias { ty, .. } => collect_type_names(ast, *ty, out),
        DeclKind::Record { body, .. } => collect_type_names(ast, *body, out),
        DeclKind::Enum { variants, .. } => {
            for v in variants {
                match &v.payload {
                    VariantPayload::None => {}
                    VariantPayload::Tuple(tys) => {
                        for t in tys {
                            collect_type_names(ast, *t, out);
                        }
                    }
                    VariantPayload::Record(r) => collect_type_names(ast, *r, out),
                }
            }
        }
        DeclKind::Trait { items, .. } => {
            for it in items {
                for pm in &it.params {
                    collect_type_names(ast, pm.ty, out);
                }
                collect_type_names(ast, it.ret, out);
                if let Some(t) = it.throws {
                    collect_type_names(ast, t, out);
                }
            }
        }
        DeclKind::Impl {
            trait_name,
            target,
            items,
            ..
        } => {
            out.push(*trait_name);
            for a in &target.args {
                if let ImplArg::Type(t) = a {
                    collect_type_names(ast, *t, out);
                }
            }
            for f in items {
                collect_fn_type_names(ast, f, out);
            }
        }
        DeclKind::Foreign(fd) => match fd {
            ForeignDecl::Fn {
                params,
                ret,
                throws,
                ..
            } => {
                for pm in params {
                    collect_type_names(ast, pm.ty, out);
                }
                collect_type_names(ast, *ret, out);
                if let Some(t) = throws {
                    collect_type_names(ast, *t, out);
                }
            }
            ForeignDecl::Let { ty, .. } => collect_type_names(ast, *ty, out),
            ForeignDecl::Type { .. } => {}
        },
        _ => {}
    }
}

fn collect_fn_type_names(ast: &Ast, f: &FnDecl, out: &mut Vec<devtype_base::Symbol>) {
    for pm in &f.params {
        collect_type_names(ast, pm.ty, out);
    }
    collect_type_names(ast, f.ret, out);
    if let Some(t) = f.throws {
        collect_type_names(ast, t, out);
    }
}

/// Collect all `Upper`-head names appearing in a type tree. Only the *first*
/// segment of a dotted head is emitted (the binding name a selective import
/// would introduce), plus qualifier heads.
pub fn collect_type_names(ast: &Ast, id: TypeId, out: &mut Vec<devtype_base::Symbol>) {
    match &ast.type_(id).kind {
        TypeKind::Fn {
            params,
            ret,
            throws,
        } => {
            for p in params {
                collect_type_names(ast, *p, out);
            }
            collect_type_names(ast, *ret, out);
            if let Some(t) = throws {
                collect_type_names(ast, *t, out);
            }
        }
        TypeKind::App { head, args } => {
            if let Some(seg) = head.first() {
                out.push(seg.name);
            }
            for a in args {
                collect_type_names(ast, *a, out);
            }
        }
        TypeKind::Record { fields, .. } => {
            for f in fields {
                collect_type_names(ast, f.ty, out);
            }
        }
        TypeKind::Tuple(elems) => {
            for e in elems {
                collect_type_names(ast, *e, out);
            }
        }
        TypeKind::Var(_) | TypeKind::Error => {}
    }
}

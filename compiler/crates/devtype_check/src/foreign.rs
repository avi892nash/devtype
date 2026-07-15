//! M8 companion verification driver.
//!
//! Runs AFTER type checking (`check_types`): for every module with `foreign`
//! declarations it locates the sibling `.ffi.js` companion, builds the declared
//! member set from the AST, and hands off to [`devtype_ffi::verify_companion`] for
//! the set comparison + top-level lints. It also enforces `E-FFI-NESTED`
//! (foreign in a nested `module` block) and drives the transitive relative-
//! helper closure.
//!
//! The scan is a syntactic single-file pass (never JS type inference), so it
//! sits on the check path without breaking the bundling firewall
//! (`docs/guide/16-ffi.md`, companion discovery).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use devtype_base::{Diagnostic as Diag, ErrCode};
use devtype_base::{Diagnostic, FileId, Interner, Span};
use devtype_ffi::{
    verify_companion, CompanionInputs, DeclaredMember, ExtraExports, ForeignKind, HelperFile,
    ImportClass, VerifyConfig,
};
use devtype_syntax::ast::{Ast, DeclKind, ForeignDecl, GenericParam, TypeId, TypeKind};

use crate::config::{Config, ExtraExportsMode};
use crate::graph::{ModuleGraph, ModuleId, ModuleSource};

/// The kernel-infrastructure export names of `Std.Prim` that are imported by
/// generated glue / dev firewalls (never declared `foreign`, never called from
/// DevType). They are the sanctioned extra exports of the kernel companion
/// (`docs/guide/16-ffi.md` §"extra exports").
const PRIM_INFRA_EXPORTS: &[&str] = &[
    "JsError",
    "DevTypeTrustError",
    "reifyJsError",
    "toJsError",
    "$ffi",
    "$num",
    "$str",
    "$recordOf",
    "safeShow",
    "panic",
];

/// The bound on how many helper files the relative-helper closure processes (it
/// counts nodes popped from the frontier, not nesting depth). A companion's own
/// glue is shallow; this only guards against a pathological helper web.
const MAX_HELPER_NODES: usize = 8;

/// A companion or helper source file registered under a synthetic [`FileId`]
/// during FFI verification, so a renderer (the M10 CLI) can resolve the real
/// spans of `.ffi.js`-anchored diagnostics. Closes the M8 "synthetic FileIds"
/// deferral: the ids are opaque during checking, but the CLI registers these
/// sources in its `SourceMap` at the matching ids and renders real snippets.
#[derive(Debug, Clone)]
pub struct CompanionSource {
    /// The synthetic [`FileId`] the diagnostics anchor into.
    pub file: FileId,
    /// A display path for the `--> path:line:col` header.
    pub display: String,
    /// The file's full source text.
    pub src: String,
}

/// Verify every module's companion, returning all FFI diagnostics (sorted by
/// the same key the resolver uses). Companion/helper files get synthetic
/// [`FileId`]s starting at `1_000_000` (kept for backwards compatibility);
/// callers that need to render the `.ffi.js` spans should use
/// [`verify_foreign_sourced`] and register the returned [`CompanionSource`]s.
pub fn verify_foreign(
    graph: &ModuleGraph,
    config: &Config,
    interner: &Interner,
) -> Vec<Diagnostic> {
    verify_foreign_sourced(graph, config, interner, 1_000_000).0
}

/// Like [`verify_foreign`], but companion/helper files are numbered from
/// `file_id_base` upward and their sources are returned alongside the
/// diagnostics (in ascending [`FileId`] order), so the CLI can register them in
/// a `SourceMap` and render real `.ffi.js` spans. Pass `graph.files.len() as u32`
/// as the base so the ids continue past the `.dt` file ids.
pub fn verify_foreign_sourced(
    graph: &ModuleGraph,
    config: &Config,
    interner: &Interner,
    file_id_base: u32,
) -> (Vec<Diagnostic>, Vec<CompanionSource>) {
    let mut out = Vec::new();
    let mut sources: Vec<CompanionSource> = Vec::new();
    // Synthetic FileId allocator for companion + helper files.
    let mut next_synth: u32 = file_id_base;
    let mut synth = || {
        let id = FileId(next_synth);
        next_synth += 1;
        id
    };

    // The std root, for FILE-PROVENANCE checks (see [`is_std_file`]): the
    // directory the `Std` alias resolves to in devtype.json. A module is std iff
    // its FILE lives under this directory — never by its self-declared module
    // path, which any user file could spoof (`module Std.Evil`).
    let std_root = config
        .aliases
        .get("Std")
        .and_then(|p| p.canonicalize().ok());

    for mi in 0..graph.modules.len() {
        let mid = ModuleId(mi as u32);
        let m = graph.module(mid);
        let ast = graph.ast_of(mid);
        let in_nested = matches!(m.source, ModuleSource::Block(_));
        let is_std = is_std_file(graph, mid, std_root.as_deref());

        // Gather this module's own foreign declarations.
        let mut declared: Vec<DeclaredMember> = Vec::new();
        for &did in &m.decls {
            let d = ast.decl(did);
            let DeclKind::Foreign(fd) = &d.kind else {
                continue;
            };
            if !is_std {
                out.extend(lint_foreign_signature(ast, fd, interner));
            }
            declared.push(to_declared(fd, d.span, in_nested, interner));
        }
        if declared.is_empty() && !in_nested {
            // A primary module with no foreign decls might still have an orphan
            // companion sitting next to it.
            if let Some((cfile, csrc, disp)) = companion_of(graph, mid, &mut synth) {
                sources.push(CompanionSource {
                    file: cfile,
                    display: disp.clone(),
                    src: csrc.clone(),
                });
                let cfg = verify_config(config, &m.path);
                let inputs = CompanionInputs {
                    module_path: &m.path,
                    companion_display: &disp,
                    companion: Some((cfile, &csrc)),
                    declared: &[],
                    helpers: &[],
                    sibling_module_basenames: &[],
                    infra_allow: &[],
                    config: &cfg,
                    anchor: module_anchor(graph, mid),
                };
                out.extend(verify_companion(&inputs));
            }
            continue;
        }
        if declared.is_empty() {
            continue;
        }

        // Nested blocks have no companion: only the E-FFI-NESTED ruling applies.
        if in_nested {
            let cfg = verify_config(config, &m.path);
            let inputs = CompanionInputs {
                module_path: &m.path,
                companion_display: "",
                companion: None,
                declared: &declared,
                helpers: &[],
                sibling_module_basenames: &[],
                infra_allow: &[],
                config: &cfg,
                anchor: module_anchor(graph, mid),
            };
            // verify_companion emits E-FFI-NESTED for nested value members and
            // (since companion is None) would emit E-FFI-NOFILE — but a nested
            // block never pairs with a companion, so drop the NOFILE here.
            for diag in verify_companion(&inputs) {
                if diag.code == devtype_base::ErrCode::FfiNested {
                    out.push(diag);
                }
            }
            continue;
        }

        // Primary module: locate the companion and verify.
        let companion = companion_of(graph, mid, &mut synth);
        let disp = companion
            .as_ref()
            .map(|(_, _, d)| d.clone())
            .unwrap_or_else(|| default_companion_name(graph, mid));
        let siblings = sibling_basenames(graph, mid);
        let cfg = verify_config(config, &m.path);
        // The kernel allowlist applies only to the REAL Std.Prim — the module
        // both named `Std.Prim` AND discovered under the std root. A user file
        // declaring `module Std.Prim` gets the ordinary extra-export policy.
        let infra: Vec<String> = if is_std && m.path == "Std.Prim" {
            PRIM_INFRA_EXPORTS.iter().map(|s| s.to_string()).collect()
        } else {
            Vec::new()
        };

        // Follow the transitive relative-helper closure.
        let helpers = match &companion {
            Some((_, csrc, _)) => collect_helpers(graph, mid, csrc, &mut synth),
            None => Vec::new(),
        };

        // Record the companion + helper sources so the CLI can render their spans.
        if let Some((cfile, csrc, cdisp)) = &companion {
            sources.push(CompanionSource {
                file: *cfile,
                display: cdisp.clone(),
                src: csrc.clone(),
            });
        }
        for (hi, h) in helpers.iter().enumerate() {
            sources.push(CompanionSource {
                file: h.file,
                display: format!("{} (helper #{})", disp, hi + 1),
                src: h.src.clone(),
            });
        }

        let inputs = CompanionInputs {
            module_path: &m.path,
            companion_display: &disp,
            companion: companion.as_ref().map(|(f, s, _)| (*f, s.as_str())),
            declared: &declared,
            helpers: &helpers,
            sibling_module_basenames: &siblings,
            infra_allow: &infra,
            config: &cfg,
            anchor: module_anchor(graph, mid),
        };
        out.extend(verify_companion(&inputs));
    }

    out.sort_by(|a, b| crate::resolve::diag_sort_key(a).cmp(&crate::resolve::diag_sort_key(b)));
    sources.sort_by_key(|s| s.file.0);
    (out, sources)
}

/// FILE PROVENANCE: whether a module's source file was discovered under the
/// std root (the directory the `Std` alias points at in devtype.json). This —
/// never the self-declared module path — gates the std exemptions:
///
/// - The §2 signature guardrails (bare generic returns, phantoms, custom error
///   channels, bounds, rows) are for hand-written USER glue. The std kernel is
///   the trusted, dogfooded foundation whose irreducible primitives
///   intentionally bend those rules — `Std.Unsafe.coerce` IS the blessed
///   phantom coercion, `Std.Exception.throw` the divergent `-> A` channel,
///   `Std.Array.fold` / `Std.Effect.run` bare returns by nature. The companion
///   set-comparison + top-level lints still run on std.
/// - The `PRIM_INFRA_EXPORTS` allowlist applies only to the real `Std.Prim`.
///
/// Keying on the declared path string would let any user file spoof its way
/// out of error-severity rules with `module Std.Evil`.
fn is_std_file(graph: &ModuleGraph, mid: ModuleId, std_root: Option<&Path>) -> bool {
    let Some(root) = std_root else {
        return false;
    };
    let file = &graph.files[graph.module(mid).file].path;
    match file.canonicalize() {
        Ok(p) => p.starts_with(root),
        Err(_) => file.starts_with(root),
    }
}

/// The type-level rulings on a foreign SIGNATURE (independent of the
/// companion): `E-FFI-BOUND`, `E-FFI-ROW`, `E-FFI-EXCEPT-SHAPE`,
/// `W-FFI-GENERIC-RETURN`, `W-FFI-PHANTOM` (`docs/guide/16-ffi.md`, foreign signatures).
fn lint_foreign_signature(ast: &Ast, fd: &ForeignDecl, interner: &Interner) -> Vec<Diag> {
    let mut out = Vec::new();
    let name_of = |s: devtype_base::Symbol| interner.resolve(s).to_string();

    let no_generics: &[GenericParam] = &[];
    let (generics, params, ret, throws): (
        &[GenericParam],
        Vec<TypeId>,
        Option<TypeId>,
        Option<TypeId>,
    ) = match fd {
        ForeignDecl::Fn {
            generics,
            params,
            ret,
            throws,
            ..
        } => (
            generics,
            params.iter().map(|p| p.ty).collect(),
            Some(*ret),
            *throws,
        ),
        ForeignDecl::Type { generics, .. } => (generics, Vec::new(), None, None),
        ForeignDecl::Let { ty, .. } => (no_generics, vec![*ty], None, None),
    };
    let params: &[TypeId] = &params;

    // E-FFI-BOUND: a trait bound on a foreign generic.
    for g in generics {
        if !g.bounds.is_empty() {
            let bnames: Vec<String> = g.bounds.iter().map(|b| name_of(*b)).collect();
            out.push(
                Diag::new(
                    ErrCode::FfiBound,
                    g.span,
                    format!(
                        "foreign generic `{}` may not carry the trait bound `{}`",
                        name_of(g.name),
                        bnames.join(" + ")
                    ),
                )
                .note("bounds would leak the dictionary-passing ABI into hand-written JS, blocking monomorphization")
                .help("take the operations as explicit function parameters, or wrap the foreign in a native function that has the bound"),
            );
        }
    }

    // E-FFI-ROW: a row-tail record anywhere in the signature.
    let mut sig_types: Vec<TypeId> = params.to_vec();
    if let Some(r) = ret {
        sig_types.push(r);
    }
    if let Some(t) = throws {
        sig_types.push(t);
    }
    for &t in &sig_types {
        if let Some(sp) = find_row_tail(ast, t) {
            out.push(
                Diag::new(
                    ErrCode::FfiRow,
                    sp,
                    "a row-tail record `{ ... | r }` has no stable JS representation in a foreign signature",
                )
                .help("wrap the foreign in a native function that carries the row-polymorphic signature"),
            );
            break;
        }
    }

    // E-FFI-EXCEPT-SHAPE: a `throws E` whose `E` is not `JsError`.
    if let Some(t) = throws {
        if let Some(sp) = non_jserror_throws(ast, t, interner) {
            out.push(
                Diag::new(
                    ErrCode::FfiExceptShape,
                    sp,
                    "a foreign `throws` fixes its error component to `JsError`",
                )
                .note("the generated firewall only ever produces `JsError`, so a custom error type cannot be honored")
                .help("declare `throws JsError` and convert in the catch arm with `mapErr` (there is no `From` trait)"),
            );
        }
    }

    // W-FFI-GENERIC-RETURN / W-FFI-PHANTOM (functions only).
    if let (ForeignDecl::Fn { .. }, Some(ret)) = (fd, ret) {
        let gen_names: BTreeSet<devtype_base::Symbol> = generics.iter().map(|g| g.name).collect();
        if let Some(sp) = bare_generic_return(ast, ret, &gen_names, interner) {
            out.push(
                Diag::new(
                    ErrCode::FfiGenericReturn,
                    sp,
                    "a bare type-variable return is the structural null-leak dev assertions cannot see",
                )
                .help("return `Option<t>` and use the container's own presence test (`m.has(k) ? Some(m.get(k)) : None`)"),
            );
        }
        // A generic that appears ONLY in the return is a phantom (coercion).
        let mut in_params: BTreeSet<devtype_base::Symbol> = BTreeSet::new();
        for &p in params {
            collect_vars(ast, p, &gen_names, &mut in_params);
        }
        let mut in_ret: BTreeSet<devtype_base::Symbol> = BTreeSet::new();
        collect_vars(ast, ret, &gen_names, &mut in_ret);
        for g in &gen_names {
            if in_ret.contains(g) && !in_params.contains(g) {
                out.push(
                    Diag::new(
                        ErrCode::FfiPhantom,
                        ast.type_(ret).span,
                        format!(
                            "the type variable `{}` appears only in the return — unimplementable except by coercion",
                            name_of(*g)
                        ),
                    )
                    .help("the one blessed coercion home is `Std.Unsafe.coerce<A, B>(a: A) -> B`"),
                );
                break;
            }
        }
    }

    out
}

/// Find a row-tail record type reachable from `t`; return its span.
fn find_row_tail(ast: &Ast, t: TypeId) -> Option<devtype_base::Span> {
    match &ast.type_(t).kind {
        TypeKind::Record { row_tail, .. } if row_tail.is_some() => Some(ast.type_(t).span),
        TypeKind::Record { fields, .. } => fields.iter().find_map(|f| find_row_tail(ast, f.ty)),
        TypeKind::Fn {
            params,
            ret,
            throws,
        } => params
            .iter()
            .copied()
            .chain(std::iter::once(*ret))
            .chain(throws.iter().copied())
            .find_map(|x| find_row_tail(ast, x)),
        TypeKind::App { args, .. } => args.iter().find_map(|&a| find_row_tail(ast, a)),
        TypeKind::Tuple(elems) => elems.iter().find_map(|&e| find_row_tail(ast, e)),
        _ => None,
    }
}

/// The last segment name of a nominal head.
fn head_name(head: &[devtype_syntax::ast::PathSeg], interner: &Interner) -> Option<String> {
    head.last().map(|s| interner.resolve(s.name).to_string())
}

/// If the throws type `t` is a concrete nominal that is not `JsError`, return
/// its span. A still-generic effect variable stays quiet (same rule as call
/// coloring).
fn non_jserror_throws(ast: &Ast, t: TypeId, interner: &Interner) -> Option<devtype_base::Span> {
    match &ast.type_(t).kind {
        TypeKind::App { head, .. } => match head_name(head, interner).as_deref() {
            Some("JsError") => None,
            Some(_) => Some(ast.type_(t).span),
            None => None,
        },
        TypeKind::Var(_) | TypeKind::Error => None,
        _ => Some(ast.type_(t).span),
    }
}

/// If `t` denotes one of the signature's generic parameters, return its symbol.
/// A generic used in type position is a lowercase `Var`, or an uppercase
/// single-segment `App` head with no args (`<T>` conventionally uppercase).
fn as_generic(
    ast: &Ast,
    t: TypeId,
    generics: &BTreeSet<devtype_base::Symbol>,
) -> Option<devtype_base::Symbol> {
    match &ast.type_(t).kind {
        TypeKind::Var(v) if generics.contains(v) => Some(*v),
        TypeKind::App { head, args }
            if args.is_empty() && head.len() == 1 && generics.contains(&head[0].name) =>
        {
            Some(head[0].name)
        }
        _ => None,
    }
}

/// A bare-variable return, or `Array<t>` / a record field of a bare variable.
fn bare_generic_return(
    ast: &Ast,
    ret: TypeId,
    generics: &BTreeSet<devtype_base::Symbol>,
    interner: &Interner,
) -> Option<devtype_base::Span> {
    if as_generic(ast, ret, generics).is_some() {
        return Some(ast.type_(ret).span);
    }
    match &ast.type_(ret).kind {
        TypeKind::App { head, args } => {
            if matches!(head_name(head, interner).as_deref(), Some("Array")) {
                if let Some(&a) = args.first() {
                    if as_generic(ast, a, generics).is_some() {
                        return Some(ast.type_(ret).span);
                    }
                }
            }
            None
        }
        TypeKind::Record { fields, .. } => fields
            .iter()
            .find_map(|f| as_generic(ast, f.ty, generics).map(|_| ast.type_(f.ty).span)),
        _ => None,
    }
}

/// Collect the generic-parameter symbols occurring in `t`.
fn collect_vars(
    ast: &Ast,
    t: TypeId,
    generics: &BTreeSet<devtype_base::Symbol>,
    out: &mut BTreeSet<devtype_base::Symbol>,
) {
    if let Some(g) = as_generic(ast, t, generics) {
        out.insert(g);
        return;
    }
    match &ast.type_(t).kind {
        TypeKind::App { args, .. } => {
            for &a in args {
                collect_vars(ast, a, generics, out);
            }
        }
        TypeKind::Fn {
            params,
            ret,
            throws,
        } => {
            for &p in params {
                collect_vars(ast, p, generics, out);
            }
            collect_vars(ast, *ret, generics, out);
            if let Some(t) = throws {
                collect_vars(ast, *t, generics, out);
            }
        }
        TypeKind::Tuple(elems) => {
            for &e in elems {
                collect_vars(ast, e, generics, out);
            }
        }
        TypeKind::Record { fields, .. } => {
            for f in fields {
                collect_vars(ast, f.ty, generics, out);
            }
        }
        _ => {}
    }
}

fn to_declared(
    fd: &ForeignDecl,
    span: Span,
    in_nested: bool,
    interner: &Interner,
) -> DeclaredMember {
    let text = |s: devtype_base::Symbol| interner.resolve(s).to_string();
    match fd {
        ForeignDecl::Fn {
            is_async,
            name,
            params,
            throws,
            ..
        } => DeclaredMember {
            name: text(*name),
            kind: ForeignKind::Fn,
            arity: params.len() as u32,
            is_async: *is_async,
            throws: throws.is_some(),
            span,
            in_nested_block: in_nested,
        },
        ForeignDecl::Let { name, .. } => DeclaredMember {
            name: text(*name),
            kind: ForeignKind::Let,
            arity: 0,
            is_async: false,
            throws: false,
            span,
            in_nested_block: in_nested,
        },
        ForeignDecl::Type { name, .. } => DeclaredMember {
            name: text(*name),
            kind: ForeignKind::Type,
            arity: 0,
            is_async: false,
            throws: false,
            span,
            in_nested_block: in_nested,
        },
    }
}

/// The companion file path, source, and display basename for a primary module,
/// if a companion exists on disk.
fn companion_of(
    graph: &ModuleGraph,
    mid: ModuleId,
    synth: &mut impl FnMut() -> FileId,
) -> Option<(FileId, String, String)> {
    let path = companion_path(graph, mid);
    let src = std::fs::read_to_string(&path).ok()?;
    let disp = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    Some((synth(), src, disp))
}

fn companion_path(graph: &ModuleGraph, mid: ModuleId) -> PathBuf {
    let file_idx = graph.module(mid).file;
    let devtype_path = &graph.files[file_idx].path;
    with_ffi_extension(devtype_path)
}

fn with_ffi_extension(devtype_path: &Path) -> PathBuf {
    let mut s = devtype_path.to_string_lossy().to_string();
    if let Some(stripped) = s.strip_suffix(".dt") {
        s = format!("{stripped}.ffi.js");
    }
    PathBuf::from(s)
}

fn default_companion_name(graph: &ModuleGraph, mid: ModuleId) -> String {
    companion_path(graph, mid)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "companion.ffi.js".to_string())
}

/// Basenames (stems) of sibling `.dt` modules in the same directory.
fn sibling_basenames(graph: &ModuleGraph, mid: ModuleId) -> Vec<String> {
    let file_idx = graph.module(mid).file;
    let my_path = &graph.files[file_idx].path;
    let Some(dir) = my_path.parent() else {
        return Vec::new();
    };
    let mut out = BTreeSet::new();
    for (i, pf) in graph.files.iter().enumerate() {
        if i == file_idx {
            continue;
        }
        if pf.path.parent() == Some(dir) {
            if let Some(stem) = pf.path.file_stem() {
                out.insert(stem.to_string_lossy().to_string());
            }
        }
    }
    out.into_iter().collect()
}

/// A best-effort anchor span for file-level diagnostics: the first declaration's
/// span, else a zero span in the module's file.
fn module_anchor(graph: &ModuleGraph, mid: ModuleId) -> Span {
    let m = graph.module(mid);
    let ast = graph.ast_of(mid);
    if let Some(&did) = m.decls.first() {
        return ast.decl(did).span;
    }
    Span::new(graph.files[m.file].file_id, 0, 0)
}

/// Follow the companion's relative `.js` helper imports (transitively, bounded),
/// reading and returning each as a [`HelperFile`]. Excludes the sanctioned
/// `prim.ffi.js` kernel and any `.ffi.js` (those are import-legality rulings,
/// not helpers).
fn collect_helpers(
    graph: &ModuleGraph,
    mid: ModuleId,
    companion_src: &str,
    synth: &mut impl FnMut() -> FileId,
) -> Vec<HelperFile> {
    let base_dir = companion_path(graph, mid)
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_default();
    let mut seen: BTreeSet<PathBuf> = BTreeSet::new();
    let mut out: Vec<HelperFile> = Vec::new();
    let mut frontier: Vec<(String, PathBuf)> = vec![(companion_src.to_string(), base_dir)];
    let mut processed = 0;
    while let Some((src, dir)) = frontier.pop() {
        if processed > MAX_HELPER_NODES {
            break;
        }
        processed += 1;
        let scan = devtype_ffi::scan(FileId(0), &src);
        for im in &scan.imports {
            if im.class != ImportClass::Relative {
                continue;
            }
            let file = im.spec.rsplit('/').next().unwrap_or(&im.spec);
            if file.ends_with(".ffi.js") {
                continue; // kernel / cross-companion — not a helper
            }
            if !file.ends_with(".js") {
                continue;
            }
            let resolved = normalize_join(&dir, &im.spec);
            if !seen.insert(resolved.clone()) {
                continue;
            }
            if let Ok(hsrc) = std::fs::read_to_string(&resolved) {
                out.push(HelperFile {
                    file: synth(),
                    src: hsrc.clone(),
                });
                let hdir = resolved
                    .parent()
                    .map(|p| p.to_path_buf())
                    .unwrap_or_default();
                frontier.push((hsrc, hdir));
            }
        }
    }
    out
}

fn normalize_join(dir: &Path, spec: &str) -> PathBuf {
    let mut p = dir.to_path_buf();
    for seg in spec.split('/') {
        match seg {
            "." | "" => {}
            ".." => {
                p.pop();
            }
            other => p.push(other),
        }
    }
    p
}

fn verify_config(config: &Config, module_path: &str) -> VerifyConfig {
    let ffi = &config.ffi_config;
    VerifyConfig {
        extra_exports: match ffi.extra_exports {
            ExtraExportsMode::Warn => ExtraExports::Warn,
            ExtraExportsMode::Error => ExtraExports::Error,
            ExtraExportsMode::Allow => ExtraExports::Allow,
        },
        allow_unsafe_top_level: ffi.allows_unsafe_top_level(module_path),
    }
}

//! `devtype_bundle` — chunking, tree-shaking, path materialization, the runtime
//! loader, and the build manifest (`M9`, `docs/reference/bundling.md`).
//!
//! The bundler is **firewalled** from type-checking (§j): it consumes the
//! already-validated per-module JS ([`devtype_codegen::emit_project`]) plus the
//! per-module reference sidecar ([`devtype_codegen::emit_refs`]) — it never
//! reparses JS for meaning. From those it:
//!
//! 1. builds the deterministic chunk graph ([`graph`]) — entry roots + one
//!    async root per `import(P)`, owner-set placement, `splitting.groups`
//!    overrides (`E-CHUNK-CONFLICT`);
//! 2. runs the declaration-granularity tree-shake ([`shake`]);
//! 3. assembles each chunk, materializing depth-aware real paths and deploying
//!    the std runtime + companions ([`assemble`]) — closing the S2 Batch D
//!    root-relative deferral;
//! 4. emits the loader ([`loader`]) and the manifest ([`manifest`]) with
//!    per-chunk split-size reporting ([`size`]).
//!
//! Output is deterministic: topo+lex ordering everywhere and content-hashed
//! chunk filenames, so a double build is byte-identical.

#![forbid(unsafe_code)]

pub mod assemble;
pub mod config_split;
pub mod graph;
pub mod loader;
pub mod manifest;
pub mod shake;
pub mod size;

mod jsmod;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use devtype_base::{Diagnostic, FileId, Interner};
use devtype_check::{Analysis, Config, TypeInfo};
use devtype_codegen::{emit_project, emit_refs};

use crate::config_split::SplitConfig;
use crate::size::{ChunkSize, SizeMode};

/// Build knobs.
#[derive(Debug, Clone, Default)]
pub struct BuildOptions {
    /// Use real `terser` + gzip sizes per chunk instead of the estimate,
    /// falling back to the estimate (with a note) when terser is unavailable.
    pub accurate_sizes: bool,
}

/// The result of a build.
pub struct BuildOutput {
    /// Path within `outDir` → file bytes (chunks, std runtime, loader, manifest).
    pub files: BTreeMap<String, Vec<u8>>,
    /// The manifest JSON text (also present in `files["manifest.json"]`).
    pub manifest: String,
    /// A human-readable build summary (CLI wiring is M10).
    pub summary: String,
    /// Chunk-level diagnostics (e.g. `E-CHUNK-CONFLICT`,
    /// `W-CHUNK-GROUP-UNKNOWN`). Their spans are byte offsets into
    /// [`BuildOutput::config_source`] under [`CONFIG_FILE_ID`].
    pub diags: Vec<Diagnostic>,
    /// The `devtype.json` source the chunk diagnostics anchor into (path + text),
    /// when it could be read. Register it in a `SourceMap` under
    /// [`CONFIG_FILE_ID`] to render [`BuildOutput::diags`].
    pub config_source: Option<(PathBuf, String)>,
    /// Whether `accurate_sizes` was requested but terser was unavailable.
    pub sizes_downgraded: bool,
}

/// The [`devtype_base::FileId`] chunk diagnostics use for their `devtype.json`
/// anchor (the bundler has no project-wide `SourceMap`; the renderer registers
/// [`BuildOutput::config_source`] under this id).
pub const CONFIG_FILE_ID: FileId = FileId(u32::MAX);

impl BuildOutput {
    /// Write every produced file under `out_dir` (creating directories). Does
    /// not delete pre-existing files — call after clearing a stale `dist/`.
    pub fn write_dist(&self, out_dir: &Path) -> std::io::Result<()> {
        for (rel, bytes) in &self.files {
            let path = out_dir.join(rel);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(path, bytes)?;
        }
        Ok(())
    }
}

/// Build a project from its checked analysis + type info.
pub fn build(
    a: &Analysis,
    ti: &TypeInfo,
    cfg: &Config,
    itn: &Interner,
    opts: &BuildOptions,
) -> BuildOutput {
    let proj = emit_project(a, ti, itn);
    build_with_js(a, ti, cfg, itn, opts, proj)
}

/// Like [`build`], but with the per-module emitted JS supplied by the caller —
/// the M10 incremental driver's seam: cache-hit modules' JS comes from the
/// content-addressed store instead of being re-emitted, and only cache misses
/// are emitted fresh. `proj` must cover every discovered module (module path ->
/// emitted ES-module text), exactly the shape [`emit_project`] returns.
pub fn build_with_js(
    a: &Analysis,
    ti: &TypeInfo,
    cfg: &Config,
    itn: &Interner,
    opts: &BuildOptions,
    proj: BTreeMap<String, String>,
) -> BuildOutput {
    let refs = emit_refs(a, ti, itn);

    let entries: BTreeMap<String, String> = cfg
        .entries
        .iter()
        .map(|(k, e)| (k.clone(), e.module.clone()))
        .collect();
    let split = SplitConfig::from_value(cfg.splitting.as_ref());

    // Anchor chunk diagnostics in the devtype.json source when it is readable.
    let config_path = cfg.project_root.join("devtype.json");
    let config_text = std::fs::read_to_string(&config_path).ok();
    let anchor = graph::ConfigAnchor {
        file: CONFIG_FILE_ID,
        text: config_text.clone(),
    };

    let plan = graph::plan(&refs, &entries, &split, &anchor);
    let reachable: BTreeSet<String> = plan.module_chunk.keys().cloned().collect();
    let live = shake::live_decls(&refs, &reachable);

    let assembled = assemble::assemble(
        a,
        &refs,
        &proj,
        &plan,
        &live,
        &cfg.public_path,
        &cfg.project_root,
        anchor.whole(),
    );

    // Per-chunk sizes.
    let mut sizes: Vec<ChunkSize> = Vec::with_capacity(assembled.chunk_files.len());
    let mut sizes_downgraded = false;
    let mut mode = SizeMode::Estimate;
    for info in &assembled.chunk_files {
        let src = String::from_utf8_lossy(assembled.files.get(&info.file).unwrap()).into_owned();
        let sz = if opts.accurate_sizes {
            match size::accurate_chunk(&src, info.decl_count) {
                Some(s) => {
                    mode = SizeMode::Accurate;
                    s
                }
                None => {
                    sizes_downgraded = true;
                    size::estimate_chunk(&src, info.decl_count)
                }
            }
        } else {
            size::estimate_chunk(&src, info.decl_count)
        };
        sizes.push(sz);
    }
    // If accurate was requested but ANY chunk downgraded, the manifest reports
    // estimate mode (mixed sizes are not claimed accurate).
    if opts.accurate_sizes && sizes_downgraded {
        mode = SizeMode::Estimate;
    }

    let manifest_text = manifest::build_manifest(
        &plan,
        &assembled.chunk_files,
        &sizes,
        &cfg.target,
        &normalize_public_path(&cfg.public_path),
        mode,
    );

    let summary = build_summary(&plan, &assembled.chunk_files, &sizes, &assembled, mode);

    let assembled_diags = assembled.diags.clone();
    let mut files = assembled.files;
    files.insert(
        "manifest.json".to_string(),
        manifest_text.clone().into_bytes(),
    );

    let mut diags = plan.diags;
    diags.extend(assembled_diags);

    BuildOutput {
        files,
        manifest: manifest_text,
        summary,
        diags,
        config_source: config_text.map(|t| (config_path, t)),
        sizes_downgraded,
    }
}

/// Convenience: run analysis + type-check + build in one call.
pub fn build_project(
    cfg: &Config,
    roots: &[PathBuf],
    itn: &Interner,
    opts: &BuildOptions,
) -> BuildOutput {
    let a = devtype_check::analyze(cfg, roots, itn);
    let ti = devtype_check::check_types(&a, itn);
    build(&a, &ti, cfg, itn, opts)
}

fn build_summary(
    plan: &graph::ChunkPlan,
    infos: &[assemble::ChunkFileInfo],
    sizes: &[ChunkSize],
    assembled: &assemble::Assembled,
    mode: SizeMode,
) -> String {
    let mut s = String::new();
    s.push_str(&format!(
        "Build: {} chunk(s), {} std module(s){}. Sizes: {}.\n",
        plan.chunks.len(),
        assembled.std_modules.len(),
        if assembled.emitted_runtime {
            " + loader"
        } else {
            ""
        },
        mode.as_str(),
    ));
    for (i, info) in infos.iter().enumerate() {
        let sz = &sizes[i];
        s.push_str(&format!(
            "  {:<4} {:<7} {:<44} decls={:<3} raw={:>6}B  min~{:>6}B  gz~{:>5}B\n",
            plan.chunks[i].id,
            plan.chunks[i].kind.as_str(),
            info.file,
            sz.decls,
            sz.raw_bytes,
            sz.minified_bytes,
            sz.gzip_bytes,
        ));
    }
    s
}

fn normalize_public_path(p: &str) -> String {
    if p.is_empty() {
        "/".to_string()
    } else if p.ends_with('/') {
        p.to_string()
    } else {
        format!("{p}/")
    }
}

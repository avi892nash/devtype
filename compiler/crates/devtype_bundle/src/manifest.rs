//! The build manifest (`manifest.json`, `docs/reference/bundling.md`, the manifest).
//!
//! Maps every emitted module to its hosting chunk and records each chunk's
//! file (content-hashed name), kind, integrity, dep chunk ids, module list,
//! per-module `sources` (with FFI companions), prefetch/preload hints, live
//! exports, and — the decided design — per-chunk split sizes. Keys serialize in
//! sorted order (serde_json default), so the manifest is byte-deterministic.

use serde_json::{json, Map, Value};

use crate::assemble::ChunkFileInfo;
use crate::graph::ChunkPlan;
use crate::size::{ChunkSize, SizeMode};

/// Build the manifest JSON text.
pub fn build_manifest(
    plan: &ChunkPlan,
    infos: &[ChunkFileInfo],
    sizes: &[ChunkSize],
    target: &str,
    public_path: &str,
    size_mode: SizeMode,
) -> String {
    let id = |idx: usize| plan.chunks[idx].id.clone();

    // entries: name -> chunk id.
    let mut entries = Map::new();
    for (name, &idx) in &plan.entries {
        entries.insert(name.clone(), Value::String(id(idx)));
    }

    // modules: ModulePath -> chunk id (every emitted module in a chunk).
    let mut modules = Map::new();
    for (m, &idx) in &plan.module_chunk {
        modules.insert(m.clone(), Value::String(id(idx)));
    }

    // chunks.
    let mut chunks = Map::new();
    for (idx, info) in infos.iter().enumerate() {
        let kind = plan.chunks[idx].kind.as_str();
        let deps: Vec<Value> = {
            let mut d: Vec<String> = info.deps.iter().map(|&j| id(j)).collect();
            d.sort();
            d.dedup();
            d.into_iter().map(Value::String).collect()
        };
        let sources: Vec<Value> = info
            .sources
            .iter()
            .map(|s| match &s.companion {
                Some(c) => json!([s.devtype, c]),
                None => Value::String(s.devtype.clone()),
            })
            .collect();
        let sz = &sizes[idx];
        let size = json!({
            "decls": sz.decls,
            "rawBytes": sz.raw_bytes,
            "minifyBytes": sz.minified_bytes,
            "gzipBytes": sz.gzip_bytes,
            "mode": sz.mode.as_str(),
        });
        chunks.insert(
            id(idx),
            json!({
                "file": info.file,
                "kind": kind,
                "integrity": info.integrity,
                "deps": deps,
                "modules": info.modules,
                "sources": sources,
                "hints": {
                    "prefetch": plan.chunks[idx].prefetch,
                    "preload": plan.chunks[idx].preload,
                },
                "exports": info.exports,
                "size": size,
            }),
        );
    }

    let manifest = json!({
        "version": 1,
        "target": target,
        "publicPath": public_path,
        "sizeMode": size_mode.as_str(),
        "entries": Value::Object(entries),
        "modules": Value::Object(modules),
        "chunks": Value::Object(chunks),
    });
    let mut s = serde_json::to_string_pretty(&manifest).unwrap();
    s.push('\n');
    s
}

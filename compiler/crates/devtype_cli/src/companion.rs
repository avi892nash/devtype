//! The FFI companion **fingerprint** that feeds a module's cache key
//! (`docs/reference/cli.md`, the cache; `docs/guide/16-ffi.md`, companion discovery).
//!
//! For a module `M` with a sibling `M.ffi.js`, `check(M)` additionally keys on a
//! hash over the companion's scanned export *shape* ([`devtype_ffi::FfiScan::digest`]),
//! the shape digests of its transitive relative-helper closure, and the resolved
//! `ffi` config inputs (`extraExports` mode, `allowUnsafeTopLevel ∋ M`). Every
//! input is a µs-scale syntactic scan — never JS type analysis — so editing a
//! companion function *body* (which does not move the shape digest) leaves the
//! fingerprint, and therefore the cache key, unchanged: **zero rechecks**.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use devtype_base::FileId;
use devtype_check::config::{Config, ExtraExportsMode};

/// The bound on how many helper files the relative-helper closure processes
/// (mirrors `devtype_check::foreign::MAX_HELPER_NODES`; a companion's own glue is
/// shallow — this only guards a pathological helper web).
const MAX_HELPER_NODES: usize = 8;

/// Compute the companion fingerprint for the module whose primary source file is
/// `devtype_path`, or `None` when no `M.ffi.js` sits beside it.
///
/// Deterministic: identical companion + helper bytes and identical `ffi` config
/// inputs always yield the same fingerprint.
pub fn fingerprint(devtype_path: &Path, config: &Config, module_path: &str) -> Option<String> {
    let companion = with_ffi_extension(devtype_path);
    let csrc = std::fs::read_to_string(&companion).ok()?;

    let mut h = blake3::Hasher::new();
    h.update(b"ffi-fingerprint-v1\0");

    // The companion's own shape digest.
    let cscan = devtype_ffi::scan(FileId(0), &csrc);
    h.update(&cscan.digest);

    // The transitive relative-helper closure, in sorted digest order so the
    // fingerprint is independent of discovery order.
    let base_dir = companion
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_default();
    let mut helper_digests: Vec<[u8; 32]> = Vec::new();
    let mut seen: BTreeSet<PathBuf> = BTreeSet::new();
    let mut frontier: Vec<(String, PathBuf)> = vec![(csrc, base_dir)];
    let mut processed = 0;
    while let Some((src, dir)) = frontier.pop() {
        if processed > MAX_HELPER_NODES {
            break;
        }
        processed += 1;
        let scan = devtype_ffi::scan(FileId(0), &src);
        for im in &scan.imports {
            if im.class != devtype_ffi::ImportClass::Relative {
                continue;
            }
            let file = im.spec.rsplit('/').next().unwrap_or(&im.spec);
            // `.ffi.js` specifiers are kernel / cross-companion references, not
            // helpers; only plain `.js` relatives are followed.
            if file.ends_with(".ffi.js") || !file.ends_with(".js") {
                continue;
            }
            let resolved = normalize_join(&dir, &im.spec);
            if !seen.insert(resolved.clone()) {
                continue;
            }
            if let Ok(hsrc) = std::fs::read_to_string(&resolved) {
                helper_digests.push(devtype_ffi::scan(FileId(0), &hsrc).digest);
                let hdir = resolved
                    .parent()
                    .map(|p| p.to_path_buf())
                    .unwrap_or_default();
                frontier.push((hsrc, hdir));
            }
        }
    }
    helper_digests.sort();
    for d in &helper_digests {
        h.update(d);
    }

    // Resolved `ffi` config inputs that change verification outcome.
    let ee = match config.ffi_config.extra_exports {
        ExtraExportsMode::Warn => b"ee:warn\0" as &[u8],
        ExtraExportsMode::Error => b"ee:error\0",
        ExtraExportsMode::Allow => b"ee:allow\0",
    };
    h.update(ee);
    if config.ffi_config.allows_unsafe_top_level(module_path) {
        h.update(b"unsafe:1\0");
    } else {
        h.update(b"unsafe:0\0");
    }

    Some(h.finalize().to_hex().to_string())
}

fn with_ffi_extension(devtype_path: &Path) -> PathBuf {
    let s = devtype_path.to_string_lossy();
    match s.strip_suffix(".dt") {
        Some(stem) => PathBuf::from(format!("{stem}.ffi.js")),
        None => PathBuf::from(format!("{s}.ffi.js")),
    }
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

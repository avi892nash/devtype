//! The content-addressed incremental cache (`docs/reference/cli.md`, the cache).
//!
//! The cache lives in `.devtype-cache/` under the project root and has two parts:
//!
//! - **`objects/<key>.json`** — a per-module artifact blob addressed by the
//!   module's *content hash* (the spec cache key). A module is a **cache hit**
//!   iff a *valid* object for its freshly-computed key exists on disk. The blob
//!   holds the module's `.dti` text + hash, its emitted JS, and its rendered
//!   body diagnostics — everything downstream needs without re-checking the
//!   body: the build driver reuses the JS instead of re-emitting, and the check
//!   driver skips the module's body checks and replays the diagnostics. Because
//!   the address is the content hash, blobs are shareable across machines/CI.
//! - **`index.json`** — the *latest* per-module metadata (its key plus the
//!   inputs that produced it: source hash, each direct import's `.dti` hash, the
//!   companion fingerprint) and the last full run's rendered diagnostics. The
//!   index is what lets the driver *attribute a rebuild reason* (which input
//!   changed) and lets a no-op run replay diagnostics without re-checking.
//!
//! Corrupt / missing / version-mismatched data is always treated as a miss and
//! never crashes: a bad object JSON is a miss (and is **self-healed** — the
//! rebuild rewrites it, validate-then-rewrite in [`Cache::write_object`]), a bad
//! index yields no previous records (everything first-build), and bumping
//! [`CACHE_FORMAT_VERSION`] invalidates every object and index at once (their
//! `format_version` no longer matches, so all reads miss). All writes go
//! through a temp-file + atomic-rename so a crashed run can leave at worst a
//! stale temp file, never a torn object or index.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Bump to invalidate every cached object and index in one move (the on-disk
/// schema or the cache-key recipe changed). v2: objects carry per-module
/// rendered body diagnostics so the check driver can skip cache-hit bodies.
pub const CACHE_FORMAT_VERSION: u32 = 2;

/// The compiler's *build identity*, folded into every cache key so a rebuilt
/// compiler never serves a previous build's artifacts. This is NOT the package
/// version (`CARGO_PKG_VERSION` is a constant `0.0.0` during development and
/// would make every build's keys collide): it is the git commit hash for a
/// clean-tree build (deterministic per commit, shareable across machines/CI),
/// or `<commit>-dirty-<nanos>` for a dirty-tree build (a fresh per-build
/// discriminator, so same-commit dev rebuilds with different code never share
/// keys). Embedded by `build.rs`.
pub const BUILD_ID: &str = env!("DEVTYPE_BUILD_ID");

/// The human-facing compiler version (`devtype --version`).
pub const COMPILER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// The cache directory name under the project root.
pub const CACHE_DIR: &str = ".devtype-cache";

/// One rendered diagnostic cached alongside a module's artifacts. The sort key
/// (`path`, `start`, `end`, `code`) lets a replayed diagnostic interleave
/// deterministically with freshly-rendered ones; the `rendered` text is exact
/// because the module's source is unchanged (its hash is part of the cache key).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedDiag {
    /// The display path of the file the primary span points into.
    pub path: String,
    pub start: u32,
    pub end: u32,
    /// The stable code string (e.g. `E-TYPE-MISMATCH`).
    pub code: String,
    /// `"error"` or `"warning"` (post-elevation severity as rendered).
    pub severity: String,
    /// The full rendered text block (with trailing newline).
    pub rendered: String,
}

/// A per-module artifact blob, addressed on disk by the module's cache key.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Object {
    pub format_version: u32,
    /// The module's `.dti` interface hash.
    pub tei_hash: String,
    /// The module's `.dti` interface text (bodies erased).
    pub tei_text: String,
    /// The module's emitted JS (present only when the run it was produced by
    /// checked cleanly; a `None` falls back to fresh emission on the build path).
    pub js: Option<String>,
    /// The module's rendered body diagnostics (replayed when its body check is
    /// skipped).
    #[serde(default)]
    pub body_diags: Vec<CachedDiag>,
}

/// The latest inputs that produced a module's cache key (used to attribute a
/// rebuild reason when the key changes).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexRec {
    pub key: String,
    pub source_hash: String,
    /// Direct import module path → the `.dti` hash used for the key.
    pub import_tei_hashes: BTreeMap<String, String>,
    pub companion_fp: Option<String>,
}

/// The last full run's rendered diagnostics, keyed by the composite of every
/// module's cache key (plus config bits). Replayed on a no-op run.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagCache {
    pub combined_key: String,
    pub rendered: String,
    pub error_count: usize,
    pub warning_count: usize,
}

/// The on-disk `index.json`.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Index {
    #[serde(default)]
    pub format_version: u32,
    /// The [`BUILD_ID`] of the compiler build that wrote this index (the field
    /// name is kept for on-disk compatibility; a mismatch degrades to empty).
    #[serde(default)]
    pub compiler_version: String,
    #[serde(default)]
    pub modules: BTreeMap<String, IndexRec>,
    #[serde(default)]
    pub diagnostics: Option<DiagCache>,
}

/// A handle to the on-disk cache under a project root.
pub struct Cache {
    root: PathBuf,
    /// The previous run's index (empty if missing / version-mismatched / corrupt).
    prev: Index,
}

impl Cache {
    /// Open (do not create) the cache under `project_root`. A missing, corrupt,
    /// or version-mismatched index degrades to an empty previous state — never
    /// an error.
    pub fn open(project_root: &Path) -> Cache {
        let root = project_root.join(CACHE_DIR);
        let prev = std::fs::read_to_string(root.join("index.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<Index>(&t).ok())
            .filter(|i| i.format_version == CACHE_FORMAT_VERSION && i.compiler_version == BUILD_ID)
            .unwrap_or_default();
        Cache { root, prev }
    }

    fn object_path(&self, key: &str) -> PathBuf {
        self.root.join("objects").join(format!("{key}.json"))
    }

    /// Whether a valid object blob exists for `key` (the cache-hit test).
    pub fn object_exists(&self, key: &str) -> bool {
        self.read_object(key).is_some()
    }

    /// Read the object blob for `key`, treating corruption / version mismatch as
    /// absent (a miss).
    pub fn read_object(&self, key: &str) -> Option<Object> {
        let text = std::fs::read_to_string(self.object_path(key)).ok()?;
        let obj: Object = serde_json::from_str(&text).ok()?;
        if obj.format_version != CACHE_FORMAT_VERSION {
            return None;
        }
        Some(obj)
    }

    /// Write an object blob for `key` (idempotent — content-addressed).
    /// Validate-then-rewrite: a present-but-corrupt blob is overwritten (the
    /// self-heal path), a present-and-valid one is left alone. The write is a
    /// temp-file + atomic rename, so a concurrent reader never sees a torn blob.
    pub fn write_object(&self, key: &str, obj: &Object) -> std::io::Result<()> {
        // Content-addressed: a VALID existing blob is byte-equivalent, skip.
        // (An existing-but-corrupt blob falls through and is rewritten.)
        if self.read_object(key).is_some() {
            return Ok(());
        }
        write_atomic(
            &self.object_path(key),
            &serde_json::to_vec(obj).unwrap_or_default(),
        )
    }

    /// The previous index record for a module, if any (drives rebuild reasons).
    pub fn prev_rec(&self, module: &str) -> Option<&IndexRec> {
        self.prev.modules.get(module)
    }

    /// The previous run's cached diagnostics, if any.
    pub fn prev_diags(&self) -> Option<&DiagCache> {
        self.prev.diagnostics.as_ref()
    }

    /// Overwrite `index.json` (atomically) with the fresh per-module records +
    /// diagnostics.
    pub fn write_index(
        &self,
        modules: BTreeMap<String, IndexRec>,
        diagnostics: Option<DiagCache>,
    ) -> std::io::Result<()> {
        let index = Index {
            format_version: CACHE_FORMAT_VERSION,
            compiler_version: BUILD_ID.to_string(),
            modules,
            diagnostics,
        };
        write_atomic(
            &self.root.join("index.json"),
            &serde_json::to_vec_pretty(&index).unwrap_or_default(),
        )
    }
}

/// Write `bytes` to `path` via a same-directory temp file + atomic rename.
fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent)?;
    let tmp = parent.join(format!(
        ".{}.tmp-{}",
        path.file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "obj".to_string()),
        std::process::id()
    ));
    std::fs::write(&tmp, bytes)?;
    match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

/// blake3 hex of arbitrary bytes.
pub fn hash_bytes(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

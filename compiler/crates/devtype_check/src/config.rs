//! `devtype.json` loading (M3).
//!
//! Config lives here in `devtype_check` — the resolver is its primary consumer
//! (aliases drive discovery, `sealed` drives the seal check), and putting it in
//! a leaf crate keeps `devtype_types` free of any config dependency. The CLI
//! re-exports [`Config::load`] for its own use.
//!
//! Parsing is permissive per the M3 spec: **unknown keys are a warning, not an
//! error** ([`Config::load`] returns the collected warnings alongside the
//! config). Fields that later milestones own (`splitting`, `ffi`, `assets`,
//! `externals`, …) are parsed into typed structs so the shapes are validated
//! now, but nothing consumes them until then.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::Value;

/// A dotted module path such as `App.Editor.Mount`, kept as its canonical
/// string form. Segments are `Upper`-case identifiers joined by `.`.
pub type ModulePathStr = String;

/// The loaded `devtype.json`, plus the project root (the directory containing the
/// config file — all `aliases` paths resolve relative to it).
#[derive(Debug, Clone)]
pub struct Config {
    /// Directory containing `devtype.json`; the base for every relative path.
    pub project_root: PathBuf,
    /// Schema version (`version` field). `1` for the current schema.
    pub version: u32,
    /// `target` — the emission target (`"esm"`). Consumed by the M9 bundler.
    pub target: String,
    /// `outDir` — the build output directory (relative to `project_root`),
    /// resolved to an absolute path. Consumed by the M9 bundler.
    pub out_dir: Option<PathBuf>,
    /// `publicPath` — the URL prefix chunks are served under (default `/`).
    /// Consumed by the M9 bundler for `import(P)` chunk URLs.
    pub public_path: String,
    /// `entries` — named build entry points, each naming a root module path.
    pub entries: BTreeMap<String, Entry>,
    /// `aliases` — `ModulePath`-prefix → directory (relative to `project_root`).
    /// Stored longest-prefix-first is unnecessary; lookups pick the longest
    /// matching prefix explicitly (see [`Config::resolve_alias`]).
    pub aliases: BTreeMap<String, PathBuf>,
    /// `sealed` — module-path prefixes that form airtight subtrees.
    pub sealed: Vec<ModulePathStr>,
    /// `splitting` — parsed but unused until M9.
    pub splitting: Option<Value>,
    /// `ffi` — the raw JSON block (kept for forward-compat tooling).
    pub ffi: Option<Value>,
    /// `ffi` — the typed, validated view consumed by M8 companion
    /// verification.
    pub ffi_config: FfiConfig,
    /// `assets` — parsed but unused (M8+).
    pub assets: Vec<Value>,
    /// `externals` — parsed but unused (M8).
    pub externals: Vec<Value>,
}

/// Parse and validate the `ffi` block into a typed [`FfiConfig`]. Unknown or
/// malformed sub-keys degrade to defaults with a warning (config parsing is
/// permissive per the M3 spec).
fn parse_ffi_config(raw: Option<&Value>, warnings: &mut Vec<ConfigWarning>) -> FfiConfig {
    let mut cfg = FfiConfig::default();
    let Some(obj) = raw.and_then(|v| v.as_object()) else {
        return cfg;
    };
    if let Some(v) = obj.get("devAssertions") {
        match v.as_bool() {
            Some(b) => cfg.dev_assertions = b,
            None => warnings.push(ConfigWarning {
                message: "ffi.devAssertions must be a boolean; using default (true)".to_string(),
            }),
        }
    }
    if let Some(v) = obj.get("extraExports") {
        match v.as_str() {
            Some("warn") => cfg.extra_exports = ExtraExportsMode::Warn,
            Some("error") => cfg.extra_exports = ExtraExportsMode::Error,
            Some("allow") => cfg.extra_exports = ExtraExportsMode::Allow,
            other => warnings.push(ConfigWarning {
                message: format!(
                    "ffi.extraExports must be \"warn\"|\"error\"|\"allow\" (got {other:?}); using \"warn\""
                ),
            }),
        }
    }
    if let Some(v) = obj.get("allowUnsafeTopLevel") {
        match v.as_array() {
            Some(arr) => {
                cfg.allow_unsafe_top_level = arr
                    .iter()
                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                    .collect();
            }
            None => warnings.push(ConfigWarning {
                message: "ffi.allowUnsafeTopLevel must be an array of module paths".to_string(),
            }),
        }
    }
    cfg
}

/// The typed `devtype.json` `ffi` block (`docs/guide/16-ffi.md`, companion discovery).
#[derive(Debug, Clone)]
pub struct FfiConfig {
    /// `devAssertions` — emit the §7 boundary wrappers (emit key only).
    pub dev_assertions: bool,
    /// `extraExports` — severity of `W-FFI-EXTRA`.
    pub extra_exports: ExtraExportsMode,
    /// `allowUnsafeTopLevel` — module paths whose companions may run top-level
    /// effects (must ALSO carry the in-file pragma).
    pub allow_unsafe_top_level: Vec<ModulePathStr>,
}

impl Default for FfiConfig {
    fn default() -> Self {
        FfiConfig {
            dev_assertions: true,
            extra_exports: ExtraExportsMode::Warn,
            allow_unsafe_top_level: Vec::new(),
        }
    }
}

impl FfiConfig {
    /// Whether `module_path` is listed in `allowUnsafeTopLevel`.
    pub fn allows_unsafe_top_level(&self, module_path: &str) -> bool {
        self.allow_unsafe_top_level.iter().any(|m| m == module_path)
    }
}

/// The severity of `W-FFI-EXTRA` (`ffi.extraExports`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtraExportsMode {
    Warn,
    Error,
    Allow,
}

/// One `entries` item: the root module and its optional environment.
#[derive(Debug, Clone)]
pub struct Entry {
    pub module: ModulePathStr,
    pub env: Option<String>,
}

/// A recoverable problem found while loading config: currently only
/// unknown-key warnings (spec: warning, not error).
#[derive(Debug, Clone)]
pub struct ConfigWarning {
    pub message: String,
}

/// A fatal config-load error (I/O, malformed JSON, or a missing required key).
#[derive(Debug)]
pub enum ConfigError {
    Io(String),
    Json(String),
    Schema(String),
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConfigError::Io(m) => write!(f, "config I/O error: {m}"),
            ConfigError::Json(m) => write!(f, "config JSON error: {m}"),
            ConfigError::Schema(m) => write!(f, "config schema error: {m}"),
        }
    }
}

/// The recognized top-level keys. Anything else is warned about.
const KNOWN_KEYS: &[&str] = &[
    "$schema",
    "version",
    "target",
    "outDir",
    "publicPath",
    "entries",
    "splitting",
    "minify",
    "sourceMaps",
    "sealed",
    "externals",
    "ffi",
    "aliases",
    "conditions",
    "exports",
    "package",
    "barrelHints",
    "assets",
];

impl Config {
    /// Load and parse a `devtype.json` at `path`. The project root is the file's
    /// parent directory. Unknown top-level keys become warnings.
    pub fn load(path: &Path) -> Result<(Config, Vec<ConfigWarning>), ConfigError> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| ConfigError::Io(format!("{}: {e}", path.display())))?;
        let project_root = path
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| PathBuf::from("."));
        let (mut cfg, warnings) = Config::from_str(&text, project_root)?;
        // Std-location fallback chain: an explicit `Std` alias in devtype.json wins;
        // otherwise fall back to the `DEVTYPE_STD_DIR` env var (set by the npm bin
        // wrapper to the std/ directory bundled alongside the binary). This lets
        // an npm-installed CLI compile projects whose devtype.json carries no `Std`
        // alias.
        apply_std_fallback(
            &mut cfg,
            std::env::var_os("DEVTYPE_STD_DIR").map(PathBuf::from),
        );
        Ok((cfg, warnings))
    }

    /// Parse config from a JSON string with an explicit project root.
    pub fn from_str(
        text: &str,
        project_root: PathBuf,
    ) -> Result<(Config, Vec<ConfigWarning>), ConfigError> {
        let value: Value =
            serde_json::from_str(text).map_err(|e| ConfigError::Json(e.to_string()))?;
        let obj = value
            .as_object()
            .ok_or_else(|| ConfigError::Schema("top-level value must be an object".into()))?;

        let mut warnings = Vec::new();
        for key in obj.keys() {
            if !KNOWN_KEYS.contains(&key.as_str()) {
                warnings.push(ConfigWarning {
                    message: format!("unknown devtype.json key `{key}` (ignored)"),
                });
            }
        }

        let version = obj.get("version").and_then(|v| v.as_u64()).unwrap_or(1) as u32;
        let target = obj
            .get("target")
            .and_then(|v| v.as_str())
            .unwrap_or("esm")
            .to_string();
        let out_dir = obj
            .get("outDir")
            .and_then(|v| v.as_str())
            .map(|d| project_root.join(d));
        let public_path = obj
            .get("publicPath")
            .and_then(|v| v.as_str())
            .unwrap_or("/")
            .to_string();

        // entries: { name: { module, env? } }
        let mut entries = BTreeMap::new();
        if let Some(map) = obj.get("entries").and_then(|v| v.as_object()) {
            for (name, spec) in map {
                let module = spec
                    .get("module")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| {
                        ConfigError::Schema(format!("entries.{name}.module must be a string"))
                    })?
                    .to_string();
                let env = spec
                    .get("env")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                entries.insert(name.clone(), Entry { module, env });
            }
        }

        // aliases: { Prefix: "dir" } relative to project root.
        let mut aliases = BTreeMap::new();
        if let Some(map) = obj.get("aliases").and_then(|v| v.as_object()) {
            for (prefix, dir) in map {
                let dir = dir.as_str().ok_or_else(|| {
                    ConfigError::Schema(format!("aliases.{prefix} must be a string path"))
                })?;
                aliases.insert(prefix.clone(), project_root.join(dir));
            }
        }

        let sealed = obj
            .get("sealed")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();

        let assets = obj
            .get("assets")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let externals = obj
            .get("externals")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();

        let ffi_raw = obj.get("ffi").cloned();
        let ffi_config = parse_ffi_config(ffi_raw.as_ref(), &mut warnings);

        Ok((
            Config {
                project_root,
                version,
                target,
                out_dir,
                public_path,
                entries,
                aliases,
                sealed,
                splitting: obj.get("splitting").cloned(),
                ffi: ffi_raw,
                ffi_config,
                assets,
                externals,
            },
            warnings,
        ))
    }

    /// Resolve a module path against the alias table: find the longest alias
    /// prefix that matches `path`'s leading segments and return the directory
    /// plus the remaining segments (the path *under* the alias root).
    ///
    /// `App.Editor.Mount` with alias `App → examples/app` yields
    /// `(examples/app, ["Editor", "Mount"])`.
    pub fn resolve_alias<'a>(&self, path: &'a str) -> Option<(PathBuf, Vec<&'a str>)> {
        let segs: Vec<&str> = path.split('.').collect();
        // Longest matching alias prefix wins (aliases have no globs; a prefix is
        // a dotted-segment prefix, not a substring).
        let mut best: Option<(usize, &PathBuf)> = None;
        for (prefix, dir) in &self.aliases {
            let pseg: Vec<&str> = prefix.split('.').collect();
            if pseg.len() <= segs.len()
                && segs[..pseg.len()] == pseg[..]
                && best.map(|(len, _)| pseg.len() > len).unwrap_or(true)
            {
                best = Some((pseg.len(), dir));
            }
        }
        best.map(|(len, dir)| (dir.clone(), segs[len..].to_vec()))
    }

    /// Whether `module_path` lies strictly under some `sealed` prefix — i.e. it
    /// is a sealed *leaf*, importable only from within the subtree. The facade
    /// (a path equal to a sealed prefix) returns `false` (it is importable).
    /// Returns the matching sealed prefix when sealed.
    pub fn sealed_prefix_of(&self, module_path: &str) -> Option<&str> {
        for p in &self.sealed {
            if is_strict_path_prefix(p, module_path) {
                return Some(p.as_str());
            }
        }
        None
    }
}

/// Apply the `Std` alias fallback: if the loaded config has no explicit `Std`
/// alias and a fallback directory is supplied (from the `DEVTYPE_STD_DIR` env var),
/// register it. The path is used verbatim (already absolute, pointing at the
/// std/ directory shipped alongside the installed binary) rather than being
/// joined to `project_root`. An explicit `Std` alias in devtype.json always wins.
pub fn apply_std_fallback(cfg: &mut Config, std_dir: Option<PathBuf>) {
    if cfg.aliases.contains_key("Std") {
        return;
    }
    if let Some(dir) = std_dir {
        cfg.aliases.insert("Std".to_string(), dir);
    }
}

/// Whether `prefix` is a *strict* dotted-segment prefix of `path`
/// (`App.Editor` is a strict prefix of `App.Editor.Mount`, but not of itself,
/// nor of `App.EditorPane`).
pub fn is_strict_path_prefix(prefix: &str, path: &str) -> bool {
    if prefix == path {
        return false;
    }
    let pseg: Vec<&str> = prefix.split('.').collect();
    let sseg: Vec<&str> = path.split('.').collect();
    pseg.len() < sseg.len() && sseg[..pseg.len()] == pseg[..]
}

/// Whether `a` and `b` share the same sealed subtree root: both under (or equal
/// to) the same sealed prefix. Used to decide whether an import from `a` into a
/// sealed leaf `b` is legal (same subtree = ok).
pub fn same_or_under(prefix: &str, path: &str) -> bool {
    prefix == path || is_strict_path_prefix(prefix, path)
}

#[cfg(test)]
mod std_fallback_tests {
    use super::*;

    fn empty_cfg() -> Config {
        Config::from_str("{}", PathBuf::from("/proj")).unwrap().0
    }

    #[test]
    fn fallback_registers_std_when_absent() {
        let mut cfg = empty_cfg();
        assert!(!cfg.aliases.contains_key("Std"));
        apply_std_fallback(&mut cfg, Some(PathBuf::from("/opt/DevType/std")));
        assert_eq!(
            cfg.aliases.get("Std"),
            Some(&PathBuf::from("/opt/DevType/std"))
        );
    }

    #[test]
    fn explicit_std_alias_wins_over_fallback() {
        let (mut cfg, _w) = Config::from_str(
            r#"{"aliases":{"Std":"vendor/std"}}"#,
            PathBuf::from("/proj"),
        )
        .unwrap();
        let explicit = cfg.aliases.get("Std").cloned();
        apply_std_fallback(&mut cfg, Some(PathBuf::from("/opt/DevType/std")));
        // The project's explicit alias (joined to project_root) is untouched.
        assert_eq!(cfg.aliases.get("Std"), explicit.as_ref());
        assert_eq!(
            cfg.aliases.get("Std"),
            Some(&PathBuf::from("/proj/vendor/std"))
        );
    }

    #[test]
    fn no_fallback_dir_leaves_std_absent() {
        let mut cfg = empty_cfg();
        apply_std_fallback(&mut cfg, None);
        assert!(!cfg.aliases.contains_key("Std"));
    }
}

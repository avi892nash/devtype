//! Parse the `devtype.json` `splitting` block (`docs/reference/bundling.md`, splitting config)
//! into the typed view the chunk planner consumes.
//!
//! The block is permissive: a group value may be a bare array of module paths
//! (`{ "editor": ["App.Editor"] }`, the doc's shorthand) **or** an object with
//! `modules` plus optional `prefetch`/`preload` hints
//! (`{ "editor": { "modules": [...], "prefetch": true } }`, the flagship's
//! form). Both are accepted.

use std::collections::BTreeMap;

use serde_json::Value;

/// The parsed `splitting` policy.
#[derive(Debug, Clone, Default)]
pub struct SplitConfig {
    /// `groups` — named forced placements + prefetch/preload hints.
    pub groups: BTreeMap<String, Group>,
    /// `minChunkSize` (bytes), if set.
    pub min_chunk_size: Option<u64>,
    /// `maxAsyncRequests`, if set.
    pub max_async_requests: Option<u64>,
}

/// One `splitting.groups` entry.
#[derive(Debug, Clone, Default)]
pub struct Group {
    pub modules: Vec<String>,
    pub prefetch: bool,
    pub preload: bool,
}

impl SplitConfig {
    /// Parse from the raw `splitting` JSON value (`None` ⇒ empty policy).
    pub fn from_value(v: Option<&Value>) -> SplitConfig {
        let mut cfg = SplitConfig::default();
        let Some(obj) = v.and_then(|v| v.as_object()) else {
            return cfg;
        };
        if let Some(groups) = obj.get("groups").and_then(|v| v.as_object()) {
            for (name, gv) in groups {
                let mut g = Group::default();
                if let Some(arr) = gv.as_array() {
                    g.modules = arr
                        .iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect();
                } else if let Some(go) = gv.as_object() {
                    g.modules = go
                        .get("modules")
                        .and_then(|v| v.as_array())
                        .map(|a| {
                            a.iter()
                                .filter_map(|x| x.as_str().map(String::from))
                                .collect()
                        })
                        .unwrap_or_default();
                    g.prefetch = go
                        .get("prefetch")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    g.preload = go.get("preload").and_then(|v| v.as_bool()).unwrap_or(false);
                }
                cfg.groups.insert(name.clone(), g);
            }
        }
        cfg.min_chunk_size = obj.get("minChunkSize").and_then(|v| v.as_u64());
        cfg.max_async_requests = obj.get("maxAsyncRequests").and_then(|v| v.as_u64());
        cfg
    }
}

//! The deterministic chunk graph (`docs/reference/bundling.md`, the chunk graph).
//!
//! Inputs: the static first-party module graph (edges from the sidecar's
//! runtime `import`/re-export edges) plus the split points (`import(P)` sites).
//! One **entry** chunk per `entries[]` item, one **async** chunk per split
//! point. Ownership is a BFS from each chunk root that never crosses another
//! async root; a module reached by a single root lands in that root's chunk, a
//! module reached by two-or-more lands in a **shared** chunk keyed by its sorted
//! owner set. `devtype.json splitting.groups` force-place their listed modules
//! into one named chunk (conflicting group membership is `E-CHUNK-CONFLICT`).
//!
//! Std modules (`Std.*`) are **not** chunk nodes — they are the copied std
//! runtime (deployed under `dist/std/`, §d PRIM model), so ownership traverses
//! first-party edges only.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use devtype_base::{Diagnostic, ErrCode, FileId, Span};
use devtype_codegen::ProjectRefs;

use crate::config_split::SplitConfig;

/// Where chunk-level (config-derived) diagnostics anchor: the `devtype.json`
/// source. `text` is the raw config JSON when available; diagnostic spans are
/// byte offsets into it under `file` (the id the caller registered / will
/// register it under in its `SourceMap`). Without text, spans degrade to a
/// zero-width anchor at the file's start.
#[derive(Debug, Clone)]
pub struct ConfigAnchor {
    pub file: FileId,
    pub text: Option<String>,
}

impl Default for ConfigAnchor {
    fn default() -> Self {
        ConfigAnchor {
            file: FileId(u32::MAX),
            text: None,
        }
    }
}

impl ConfigAnchor {
    /// A span pointing at the first occurrence of `"needle"` (quoted) in the
    /// config text — the nearest-line anchor for a `splitting.groups` entry —
    /// else the whole file, else a zero-width span.
    pub fn span_of(&self, needle: &str) -> Span {
        match &self.text {
            Some(t) => {
                let quoted = format!("\"{needle}\"");
                match t.find(&quoted) {
                    Some(i) => Span::new(self.file, i as u32, (i + quoted.len()) as u32),
                    None => Span::new(self.file, 0, t.len() as u32),
                }
            }
            None => Span::new(self.file, 0, 0),
        }
    }

    /// The whole-file span (or zero-width without text).
    pub fn whole(&self) -> Span {
        Span::new(
            self.file,
            0,
            self.text.as_ref().map(|t| t.len() as u32).unwrap_or(0),
        )
    }
}

/// A first-party chunk.
#[derive(Debug, Clone)]
pub struct Chunk {
    /// Stable short id (`c0`, `c1`, …).
    pub id: String,
    /// Human name (`main`, `editor`, `shared.App.Editor+App.Main`).
    pub name: String,
    pub kind: ChunkKind,
    /// The chunk's root module (entry module or async facade), if it has one.
    pub root: Option<String>,
    /// First-party module paths in this chunk, topo+lex ordered.
    pub modules: Vec<String>,
    pub prefetch: bool,
    pub preload: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChunkKind {
    Entry,
    Async,
    Shared,
}

impl ChunkKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ChunkKind::Entry => "entry",
            ChunkKind::Async => "async",
            ChunkKind::Shared => "shared",
        }
    }
}

/// The computed plan.
#[derive(Debug, Clone, Default)]
pub struct ChunkPlan {
    pub chunks: Vec<Chunk>,
    /// First-party module path → chunk index.
    pub module_chunk: BTreeMap<String, usize>,
    /// Entry name → chunk index.
    pub entries: BTreeMap<String, usize>,
    /// Async split target module path → chunk index (for `import(P)` rewrite).
    pub async_targets: BTreeMap<String, usize>,
    pub diags: Vec<Diagnostic>,
}

/// Whether a dotted module path is first-party (a chunk node) vs the copied std
/// runtime. `Std.*` is the runtime; everything else is first-party.
pub fn is_first_party(path: &str) -> bool {
    !path.starts_with("Std.") && path != "Std"
}

/// Compute the chunk plan.
pub fn plan(
    refs: &ProjectRefs,
    entries: &BTreeMap<String, String>, // entry name -> module path
    split: &SplitConfig,
    anchor: &ConfigAnchor,
) -> ChunkPlan {
    let mut diags = Vec::new();

    // A group entry naming a module that matches nothing is dead config —
    // warn (with a suggestion when a near-miss exists) rather than silently
    // ignore it.
    for (gname, g) in &split.groups {
        for m in &g.modules {
            if refs.modules.contains_key(m) {
                continue;
            }
            let mut d = Diagnostic::new(
                ErrCode::ChunkGroupUnknown,
                anchor.span_of(m),
                format!("splitting group `{gname}` names `{m}`, which matches no module"),
            );
            if let Some(sugg) = nearest_module(m, refs) {
                d = d.help(format!("did you mean `{sugg}`?"));
            }
            diags.push(d);
        }
    }

    // First-party module set present in the sidecar.
    let first_party: BTreeSet<String> = refs
        .modules
        .keys()
        .filter(|p| is_first_party(p))
        .cloned()
        .collect();

    // Static first-party edges (value imports + value re-exports).
    let edges = |m: &str| -> BTreeSet<String> {
        let mut ts = BTreeSet::new();
        if let Some(mr) = refs.modules.get(m) {
            for e in &mr.value_imports {
                if first_party.contains(&e.module) {
                    ts.insert(e.module.clone());
                }
            }
            for r in &mr.reexports {
                if r.is_type {
                    continue;
                }
                if let Some(fm) = &r.from_module {
                    if first_party.contains(fm) {
                        ts.insert(fm.clone());
                    }
                }
            }
        }
        ts
    };

    // Roots: entry roots + async roots. Async roots are the `import(P)` targets
    // whose *site* is reachable from an entry (over both static and dynamic
    // edges) — a split point in an unreached module spawns no chunk.
    let entry_roots: BTreeSet<String> = entries
        .values()
        .filter(|p| first_party.contains(*p))
        .cloned()
        .collect();
    let dyn_of = |m: &str| -> BTreeSet<String> {
        refs.modules
            .get(m)
            .map(|mr| {
                mr.dyn_targets
                    .iter()
                    .filter(|p| first_party.contains(*p))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    };
    // Reachability closure over static ∪ dynamic edges.
    let mut reach: BTreeSet<String> = BTreeSet::new();
    let mut rq: VecDeque<String> = entry_roots.iter().cloned().collect();
    while let Some(m) = rq.pop_front() {
        if !reach.insert(m.clone()) {
            continue;
        }
        for t in edges(&m).into_iter().chain(dyn_of(&m)) {
            if !reach.contains(&t) {
                rq.push_back(t);
            }
        }
    }
    let async_roots: BTreeSet<String> = reach.iter().flat_map(|m| dyn_of(m)).collect();
    let mut roots: BTreeSet<String> = entry_roots.clone();
    roots.extend(async_roots.iter().cloned());

    // Owner BFS: from each root, never entering another async root.
    let mut owners: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for root in &roots {
        let mut seen: BTreeSet<String> = BTreeSet::new();
        let mut q: VecDeque<String> = VecDeque::new();
        q.push_back(root.clone());
        seen.insert(root.clone());
        while let Some(m) = q.pop_front() {
            owners.entry(m.clone()).or_default().insert(root.clone());
            for t in edges(&m) {
                // Do not cross into a *different* async root — it owns itself.
                if async_roots.contains(&t) && &t != root {
                    continue;
                }
                if seen.insert(t.clone()) {
                    q.push_back(t);
                }
            }
        }
    }

    // Group membership (splitting.groups): module -> group name. Conflicting
    // membership in two groups is E-CHUNK-CONFLICT.
    let mut group_of: BTreeMap<String, String> = BTreeMap::new();
    for (gname, g) in &split.groups {
        for m in &g.modules {
            if let Some(prev) = group_of.get(m) {
                if prev != gname {
                    diags.push(
                        Diagnostic::new(
                            ErrCode::ChunkConflict,
                            anchor.span_of(m),
                            format!(
                                "module `{m}` is assigned to conflicting splitting groups `{prev}` and `{gname}`"
                            ),
                        )
                        .note("a module may belong to at most one splitting.groups entry"),
                    );
                }
                continue;
            }
            group_of.insert(m.clone(), gname.clone());
        }
    }

    // A root that is itself grouped canonicalizes its chunk to that group, so
    // modules it solely owns follow it into the named chunk.
    let root_group = |r: &str| -> Option<String> { group_of.get(r).cloned() };

    // Assign each reachable module a chunk key.
    #[derive(Clone, PartialEq, Eq)]
    enum Key {
        Group(String),
        Root(String),
        Shared(String),
    }
    let key_of = |m: &str| -> Option<Key> {
        if let Some(g) = group_of.get(m) {
            return Some(Key::Group(g.clone()));
        }
        let os = owners.get(m)?;
        if os.is_empty() {
            return None;
        }
        if os.len() == 1 {
            let r = os.iter().next().unwrap();
            if let Some(g) = root_group(r) {
                return Some(Key::Group(g));
            }
            return Some(Key::Root(r.clone()));
        }
        Some(Key::Shared(
            os.iter().cloned().collect::<Vec<_>>().join("+"),
        ))
    };

    // Bucket modules by a stable string form of their key.
    let mut buckets: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut bucket_key: BTreeMap<String, Key> = BTreeMap::new();
    for m in &first_party {
        let Some(k) = key_of(m) else { continue };
        let ks = match &k {
            Key::Group(g) => format!("g:{g}"),
            Key::Root(r) => format!("r:{r}"),
            Key::Shared(s) => format!("s:{s}"),
        };
        buckets.entry(ks.clone()).or_default().push(m.clone());
        bucket_key.entry(ks).or_insert(k);
    }

    // Build chunks. Determine kind/name/root/hints for each bucket.
    struct Raw {
        name: String,
        kind: ChunkKind,
        root: Option<String>,
        modules: Vec<String>,
        prefetch: bool,
        preload: bool,
        entry_name: Option<String>,
    }
    let entry_name_of = |m: &str| -> Option<String> {
        entries
            .iter()
            .find(|(_, mm)| mm.as_str() == m)
            .map(|(n, _)| n.clone())
    };
    let mut raws: Vec<Raw> = Vec::new();
    for (ks, mods) in &buckets {
        let k = bucket_key.get(ks).unwrap();
        // Identify the root module in this bucket (entry or async).
        let root_mod = mods
            .iter()
            .find(|m| entry_roots.contains(*m))
            .or_else(|| mods.iter().find(|m| async_roots.contains(*m)))
            .cloned();
        let is_entry = root_mod.as_ref().is_some_and(|m| entry_roots.contains(m));
        let is_async = root_mod.as_ref().is_some_and(|m| async_roots.contains(m));
        let (kind, mut name) = if is_entry {
            let en = entry_name_of(root_mod.as_ref().unwrap()).unwrap_or_else(|| "entry".into());
            (ChunkKind::Entry, en)
        } else if is_async {
            (
                ChunkKind::Async,
                chunk_default_name(root_mod.as_ref().unwrap()),
            )
        } else {
            (ChunkKind::Shared, shared_name(mods))
        };
        let mut prefetch = false;
        let mut preload = false;
        if let Key::Group(g) = k {
            name = g.clone();
            if let Some(gc) = split.groups.get(g) {
                prefetch = gc.prefetch;
                preload = gc.preload;
            }
        }
        raws.push(Raw {
            name,
            kind,
            root: root_mod.clone(),
            modules: mods.clone(),
            prefetch,
            preload,
            entry_name: root_mod.as_ref().and_then(|m| entry_name_of(m)),
        });
    }

    // Deterministic id order: entry chunks (by entry name) first, then the rest
    // by name.
    raws.sort_by(|a, b| {
        let ea = matches!(a.kind, ChunkKind::Entry);
        let eb = matches!(b.kind, ChunkKind::Entry);
        eb.cmp(&ea).then_with(|| a.name.cmp(&b.name))
    });

    let mut plan = ChunkPlan::default();
    for (i, r) in raws.into_iter().enumerate() {
        let id = format!("c{i}");
        let ordered = topo_order(&r.modules, &edges);
        for m in &ordered {
            plan.module_chunk.insert(m.clone(), i);
        }
        if let Some(en) = &r.entry_name {
            plan.entries.insert(en.clone(), i);
        }
        if let Some(root) = &r.root {
            if r.kind == ChunkKind::Async {
                plan.async_targets.insert(root.clone(), i);
            }
        }
        plan.chunks.push(Chunk {
            id,
            name: r.name,
            kind: r.kind,
            root: r.root,
            modules: ordered,
            prefetch: r.prefetch,
            preload: r.preload,
        });
    }
    plan.diags = diags;
    plan
}

/// Default chunk name for an async root: its dotted module path.
fn chunk_default_name(root: &str) -> String {
    root.to_string()
}

/// Deterministic name for a shared chunk (sorted member owner set).
fn shared_name(mods: &[String]) -> String {
    let mut m = mods.to_vec();
    m.sort();
    format!("shared.{}", m.join("+"))
}

/// Topologically order modules within a chunk (dependencies first), with
/// lexicographic tie-breaks — a stable, deterministic order for concatenation.
fn topo_order(mods: &[String], edges: &impl Fn(&str) -> BTreeSet<String>) -> Vec<String> {
    let set: BTreeSet<&String> = mods.iter().collect();
    let mut indeg: BTreeMap<String, usize> = mods.iter().map(|m| (m.clone(), 0)).collect();
    let mut adj: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for m in mods {
        for t in edges(m) {
            if set.contains(&t) {
                // Edge m -> t means m depends on t; t must come first.
                adj.entry(t.clone()).or_default().push(m.clone());
                *indeg.get_mut(m).unwrap() += 1;
            }
        }
    }
    let mut ready: Vec<String> = indeg
        .iter()
        .filter(|(_, d)| **d == 0)
        .map(|(m, _)| m.clone())
        .collect();
    ready.sort();
    let mut out = Vec::new();
    let mut ready = std::collections::VecDeque::from(ready);
    while let Some(m) = ready.pop_front() {
        out.push(m.clone());
        if let Some(succs) = adj.get(&m) {
            let mut newly = Vec::new();
            for s in succs {
                let d = indeg.get_mut(s).unwrap();
                *d -= 1;
                if *d == 0 {
                    newly.push(s.clone());
                }
            }
            newly.sort();
            for n in newly {
                ready.push_back(n);
            }
        }
    }
    // Any leftover (cycle) appended in lex order for determinism.
    if out.len() != mods.len() {
        let mut rest: Vec<String> = mods.iter().filter(|m| !out.contains(m)).cloned().collect();
        rest.sort();
        out.extend(rest);
    }
    out
}

/// The discovered module path closest to `m` (case-insensitive equality, then
/// bounded edit distance ≤ 2) — the "did you mean" suggestion for a group
/// entry that matches nothing.
fn nearest_module(m: &str, refs: &ProjectRefs) -> Option<String> {
    let ml = m.to_lowercase();
    if let Some(hit) = refs.modules.keys().find(|k| k.to_lowercase() == ml) {
        return Some(hit.clone());
    }
    refs.modules
        .keys()
        .filter_map(|k| {
            let d = edit_distance(&ml, &k.to_lowercase(), 2)?;
            Some((d, k))
        })
        .min_by_key(|(d, k)| (*d, (*k).clone()))
        .map(|(_, k)| k.clone())
}

/// Levenshtein distance capped at `max` (`None` when it exceeds the cap).
fn edit_distance(a: &str, b: &str, max: usize) -> Option<usize> {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    if a.len().abs_diff(b.len()) > max {
        return None;
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            cur.push((prev[j] + cost).min(prev[j + 1] + 1).min(cur[j] + 1));
        }
        prev = cur;
        if prev.iter().min().copied().unwrap_or(0) > max {
            return None;
        }
    }
    let d = prev[b.len()];
    (d <= max).then_some(d)
}

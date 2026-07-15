//! Declaration-granularity tree-shaking (`docs/reference/bundling.md`, tree-shaking).
//!
//! Soundness rests on the language theorem: a module top level only *binds*
//! names (invariant A), so removing a declaration nothing live references cannot
//! change observable behaviour. Liveness is a static reference walk — no
//! inference, no whole-program type pass.
//!
//! The walk is seeded from each reachable module's **exported** and
//! **always-live** declarations (enum constructors, trait-instance
//! dictionaries, foreign members — retained conservatively, since dropping them
//! is not a sound name-walk decision) and expands through the sidecar's
//! per-declaration reference sets. A **private** declaration survives iff a live
//! declaration in its own module references it (a private name is unreachable
//! from any other module by construction); an unreferenced private declaration
//! — the doc's `layout` — is dropped.

use std::collections::{BTreeMap, BTreeSet};

use devtype_codegen::ProjectRefs;

/// Compute the live declaration names per reachable module.
pub fn live_decls(
    refs: &ProjectRefs,
    reachable: &BTreeSet<String>,
) -> BTreeMap<String, BTreeSet<String>> {
    let mut out = BTreeMap::new();
    for m in reachable {
        let Some(mr) = refs.modules.get(m) else {
            out.insert(m.clone(), BTreeSet::new());
            continue;
        };
        let by_name: BTreeMap<&str, &devtype_codegen::DeclRef> =
            mr.decls.iter().map(|d| (d.name.as_str(), d)).collect();
        let mut live: BTreeSet<String> = BTreeSet::new();
        let mut work: Vec<String> = Vec::new();
        for d in &mr.decls {
            if (d.exported || d.always_live) && live.insert(d.name.clone()) {
                work.push(d.name.clone());
            }
        }
        while let Some(n) = work.pop() {
            let Some(d) = by_name.get(n.as_str()) else {
                continue;
            };
            for r in &d.refs {
                // Only a local (same-module) declaration is reachable here; an
                // imported name resolves to another module's export (kept when
                // that module is reachable) and a prelude prim is std runtime.
                if by_name.contains_key(r.as_str()) && live.insert(r.clone()) {
                    work.push(r.clone());
                }
            }
        }
        out.insert(m.clone(), live);
    }
    out
}

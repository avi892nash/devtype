//! `explain-rebuild` output: one line per module saying whether it was rebuilt
//! or a cache hit, and — when rebuilt — *why*.

use crate::driver::{ModuleOutcome, Reason, Status};

/// Format the per-module rebuild/hit table (deterministic, sorted by path).
pub fn format(outcomes: &[ModuleOutcome]) -> String {
    let mut out = String::new();
    let mut rebuilt = 0usize;
    let mut hits = 0usize;
    for o in outcomes {
        match &o.status {
            Status::CacheHit(detail) => {
                hits += 1;
                out.push_str(&format!("{}: cache-hit ({})\n", o.path, detail.describe()));
            }
            Status::Rebuilt(reason) => {
                rebuilt += 1;
                out.push_str(&format!("{}: rebuilt ({})\n", o.path, describe(reason)));
            }
        }
    }
    out.push_str(&format!(
        "-- {} rebuilt, {} cache-hit, {} total\n",
        rebuilt,
        hits,
        outcomes.len()
    ));
    out
}

fn describe(reason: &Reason) -> String {
    match reason {
        Reason::FirstBuild => "first build".to_string(),
        Reason::SourceChanged => "source changed".to_string(),
        Reason::ImportInterfaceChanged(mods) => {
            format!("interface changed: {}", mods.join(", "))
        }
        Reason::CompanionChanged => "companion changed".to_string(),
        Reason::CacheObjectMissing => "cache object missing or corrupt".to_string(),
        Reason::InputsChanged => "inputs changed".to_string(),
    }
}

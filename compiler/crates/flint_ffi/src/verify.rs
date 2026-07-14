//! Companion verification: the set comparison of a module's declared `foreign`
//! members against a companion scan, plus the presence, import-legality, and
//! opt-out rulings. The single-file *shape* lints live in [`crate::scan`]; this
//! module adds everything that needs the Flint side (declared members, module
//! path, sibling modules, config) and the transitively-scanned helper closure.

use std::collections::BTreeSet;

use flint_base::{Diagnostic, ErrCode, FileId, Span};

use crate::scan::scan;
use crate::{Arity, FfiScan, ImportClass};

/// The kind of a declared `foreign` member.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForeignKind {
    /// `foreign function` — a value member with an arity.
    Fn,
    /// `foreign let` — a value member.
    Let,
    /// `foreign type` — opaque type constructor; needs no companion export.
    Type,
}

/// One declared `foreign` member of the module under verification.
#[derive(Debug, Clone)]
pub struct DeclaredMember {
    pub name: String,
    pub kind: ForeignKind,
    /// Declared parameter count (for `Fn`; `0` otherwise).
    pub arity: u32,
    /// `foreign async function`.
    pub is_async: bool,
    /// Colored `throws JsError`.
    pub throws: bool,
    /// Span of the member's name in the `.flint` source.
    pub span: Span,
    /// Whether the member sits in a nested `module { ... }` block
    /// (`E-FFI-NESTED`).
    pub in_nested_block: bool,
}

impl DeclaredMember {
    fn is_value(&self) -> bool {
        matches!(self.kind, ForeignKind::Fn | ForeignKind::Let)
    }
}

/// Severity of `W-FFI-EXTRA` (`flint.json` `ffi.extraExports`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtraExports {
    Warn,
    Error,
    Allow,
}

/// Resolved `ffi` config inputs relevant to this module's verification.
#[derive(Debug, Clone)]
pub struct VerifyConfig {
    pub extra_exports: ExtraExports,
    /// Whether this module is listed in `ffi.allowUnsafeTopLevel`.
    pub allow_unsafe_top_level: bool,
}

/// A transitively-pulled relative helper file, pre-loaded by the caller (the
/// crate does no filesystem I/O).
#[derive(Debug, Clone)]
pub struct HelperFile {
    pub file: FileId,
    pub src: String,
}

/// Everything needed to verify one module's companion.
pub struct CompanionInputs<'a> {
    /// Dotted module path, e.g. `App.Geo`.
    pub module_path: &'a str,
    /// Display basename of the companion, e.g. `Geo.ffi.js` (used in messages).
    pub companion_display: &'a str,
    /// The companion file's id + source, or `None` if no companion exists.
    pub companion: Option<(FileId, &'a str)>,
    /// The module's declared `foreign` members.
    pub declared: &'a [DeclaredMember],
    /// Relative helper files pulled into the chunk (transitively) — scanned for
    /// top-level lints and `eval`.
    pub helpers: &'a [HelperFile],
    /// Basenames of sibling `.flint` modules in the same directory (for
    /// `E-FFI-IMPORT-FLINT`).
    pub sibling_module_basenames: &'a [String],
    /// Export names allowed to be "extra" without warning — the kernel
    /// infrastructure allowlist supplied for `Std.Prim` (see
    /// `docs/foreign-functions.md` §"extra exports").
    pub infra_allow: &'a [String],
    pub config: &'a VerifyConfig,
    /// Fallback span (a module-level location) for file-level diagnostics such
    /// as `E-FFI-NOFILE` when there is no better anchor.
    pub anchor: Span,
}

/// Verify a module's companion, returning every FFI diagnostic for the module:
/// the companion's own shape lints (opt-out-filtered), the helper-closure
/// lints, and the set-comparison / presence / import rulings.
pub fn verify_companion(inputs: &CompanionInputs) -> Vec<Diagnostic> {
    let mut out = Vec::new();

    // E-FFI-NESTED: a foreign VALUE member in a nested module block.
    for m in inputs.declared {
        if m.in_nested_block && m.is_value() {
            out.push(
                Diagnostic::new(
                    ErrCode::FfiNested,
                    m.span,
                    format!(
                        "`foreign` member `{}` is not allowed in a nested `module` block",
                        m.name
                    ),
                )
                .note("a companion pairs 1:1 with a FILE module; nested blocks have no companion file")
                .help("move the foreign declaration to a file-level module"),
            );
        }
    }

    let has_value_members = inputs.declared.iter().any(|m| m.is_value());

    let Some((cfile, csrc)) = inputs.companion else {
        // No companion file.
        if has_value_members {
            out.push(nofile(inputs));
        }
        return out;
    };

    let cscan = scan(cfile, csrc);

    // W-FFI-ORPHAN: a companion with no foreign value members to back.
    if !has_value_members {
        out.push(
            Diagnostic::new(
                ErrCode::FfiOrphan,
                inputs.anchor,
                format!(
                    "companion `{}` exists but `{}` declares no `foreign` value members",
                    inputs.companion_display, inputs.module_path
                ),
            )
            .note("the file is ignored and NOT bundled — stale glue never silently ships")
            .help("delete the companion, or add the `foreign` declarations it backs"),
        );
        return out;
    }

    // The companion's own shape lints, opt-out-filtered.
    out.extend(optout_filter(&cscan, inputs, cfile, csrc));

    // Helper-closure lints (top-level purity + eval), always in force.
    for h in inputs.helpers {
        let hscan = scan(h.file, &h.src);
        out.extend(hscan.lints);
    }

    // Import legality: E-FFI-IMPORT-FLINT / E-FFI-CROSS-COMPANION.
    out.extend(import_legality(&cscan, inputs));

    // The export set comparison.
    out.extend(set_compare(&cscan, inputs));

    out
}

/// Reconcile the opt-out pragma with the config allowlist and, when the opt-out
/// is active, suppress `E-FFI-TOPLEVEL` (but never `E-FFI-TLA`).
fn optout_filter(
    cscan: &FfiScan,
    inputs: &CompanionInputs,
    cfile: FileId,
    csrc: &str,
) -> Vec<Diagnostic> {
    let pragma = cscan.has_optout_pragma;
    let allow = inputs.config.allow_unsafe_top_level;
    let mut out = Vec::new();

    if pragma != allow {
        let first_line_end = csrc.find('\n').unwrap_or(csrc.len()) as u32;
        out.push(
            Diagnostic::new(
                ErrCode::FfiOptout,
                Span::new(cfile, 0, first_line_end),
                "the top-level opt-out requires BOTH the first-line pragma AND a flint.json `ffi.allowUnsafeTopLevel` entry",
            )
            .note(if pragma {
                "the pragma is present but the module is not listed in `ffi.allowUnsafeTopLevel`"
            } else {
                "the module is listed in `ffi.allowUnsafeTopLevel` but the file lacks the first-line pragma `/* flint-ffi: allow-unsafe-top-level */`"
            }),
        );
    }

    let opt_active = pragma && allow;
    for d in &cscan.lints {
        // Under an active opt-out the companion ships verbatim; its top-level
        // effects are accepted — except top-level await, which is never opted
        // out.
        if opt_active && d.code == ErrCode::FfiToplevel {
            continue;
        }
        out.push(d.clone());
    }
    out
}

/// `E-FFI-IMPORT-FLINT` / `E-FFI-CROSS-COMPANION` over the companion's relative
/// imports.
fn import_legality(cscan: &FfiScan, inputs: &CompanionInputs) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for im in &cscan.imports {
        if im.class != ImportClass::Relative {
            continue;
        }
        let file = basename(&im.spec);
        // A relative import of another module's companion (except the sanctioned
        // `prim.ffi.js` kernel) is `E-FFI-CROSS-COMPANION`.
        if file.ends_with(".ffi.js") {
            if file == "prim.ffi.js" {
                continue; // sanctioned std kernel helper (class 1)
            }
            out.push(
                Diagnostic::new(
                    ErrCode::FfiCrossCompanion,
                    im.span,
                    format!(
                        "a companion may not import another module's companion `{}`",
                        im.spec
                    ),
                )
                .help("share code via a plain relative helper `.js` file instead"),
            );
            continue;
        }
        // A relative import whose basename collides with a sibling `.flint`
        // module is `E-FFI-IMPORT-FLINT` (importing emitted Flint output).
        if let Some(stem) = file.strip_suffix(".js") {
            if inputs.sibling_module_basenames.iter().any(|b| b == stem) {
                out.push(
                    Diagnostic::new(
                        ErrCode::FfiImportFlint,
                        im.span,
                        format!(
                            "a companion may not import a Flint module's emitted output `{}`",
                            im.spec
                        ),
                    )
                    .note(
                        "data flows Flint → companion via arguments, never the reverse via imports",
                    )
                    .help(
                        "rename the helper so it does not collide with a sibling `.flint` module",
                    ),
                );
            }
        }
    }
    out
}

/// The declared-vs-exported set comparison: `E-FFI-MISSING`, `W-FFI-EXTRA`,
/// `W-FFI-ARITY`.
fn set_compare(cscan: &FfiScan, inputs: &CompanionInputs) -> Vec<Diagnostic> {
    let mut out = Vec::new();

    let declared_values: Vec<&DeclaredMember> =
        inputs.declared.iter().filter(|m| m.is_value()).collect();
    let type_names: BTreeSet<&str> = inputs
        .declared
        .iter()
        .filter(|m| m.kind == ForeignKind::Type)
        .map(|m| m.name.as_str())
        .collect();
    let value_names: BTreeSet<&str> = declared_values.iter().map(|m| m.name.as_str()).collect();
    let export_names: BTreeSet<&str> = cscan.exports.iter().map(|e| e.name.as_str()).collect();
    let infra: BTreeSet<&str> = inputs.infra_allow.iter().map(|s| s.as_str()).collect();

    // E-FFI-MISSING: declared value member with no matching export.
    for m in &declared_values {
        if export_names.contains(m.name.as_str()) {
            continue;
        }
        let mut d = Diagnostic::new(
            ErrCode::FfiMissing,
            m.span,
            format!(
                "foreign member `{}` has no implementation in companion file",
                m.name
            ),
        )
        .label(m.span, "declared here")
        .note(format!(
            "expected export `{}` in {}",
            m.name, inputs.companion_display
        ));
        if let Some(near) = nearest(&m.name, &export_names) {
            d = d.help(format!(
                "the companion exports `{near}` — a near-miss; rename the JS export to `{}` (foreign names bind 1:1, no aliasing)",
                m.name
            ));
        } else {
            d = d.help(format!(
                "add `export function {}(...) {{ ... }}` to the companion",
                m.name
            ));
        }
        out.push(d);
    }

    // W-FFI-EXTRA: exported, not declared (and not a foreign-type backing or a
    // kernel-infrastructure name). `extraExports: "error"` keeps the same
    // `W-FFI-EXTRA` code but is meant to fail CI — the severity elevation is a
    // rendering/policy concern applied by the driver, not a distinct code.
    //
    // TODO(M10): the CLI driver does not exist yet, so `"error"` currently
    // behaves identically to `"warn"` from this function's point of view. When
    // the driver lands it must fail the build on W-FFI-EXTRA diagnostics under
    // `ExtraExports::Error`. Tracking test (ignored until then):
    // `extra_exports_error_mode_fails_the_build` in tests/scan_tests.rs.
    if inputs.config.extra_exports != ExtraExports::Allow {
        for e in &cscan.exports {
            let n = e.name.as_str();
            if value_names.contains(n) || type_names.contains(n) || infra.contains(n) {
                continue;
            }
            out.push(
                Diagnostic::new(
                    ErrCode::FfiExtra,
                    e.span,
                    format!(
                        "companion export `{}` is not declared `foreign` in {}",
                        n, inputs.module_path
                    ),
                )
                .label(e.span, "exported here but never declared")
                .note("an accidentally-exported helper ships in the chunk and defeats member-level shaking")
                .help("un-export it, or add a matching `foreign` declaration")
                .help("set `ffi.extraExports` to `\"error\"` in flint.json to make this fail CI"),
            );
        }
    }

    // W-FFI-ARITY: syntactic export param count exceeds the declared arity.
    for m in &declared_values {
        if m.kind != ForeignKind::Fn {
            continue;
        }
        let Some(e) = cscan.export(&m.name) else {
            continue;
        };
        if let Arity::Known {
            count,
            has_rest_or_default,
        } = e.arity
        {
            if !has_rest_or_default && count > m.arity {
                out.push(
                    Diagnostic::new(
                        ErrCode::FfiArity,
                        e.span,
                        format!(
                            "companion export `{}` declares {count} parameters, but the foreign signature declares {}",
                            m.name, m.arity
                        ),
                    )
                    .note("best-effort: suppressed under rest/default params; fewer JS params is legal arg-ignoring")
                    .help("align the JS parameter list with the Flint arity"),
                );
            }
        }
        // Note: async mismatch (declared `async` vs a synchronous export, or
        // vice versa) is detectable via `Export::is_async` but has no dedicated
        // diagnostic code in the inventory; dev-mode boundary assertions (§7)
        // enforce the Promise/return contract at runtime instead.
        let _ = e.is_async;
    }

    out
}

fn nofile(inputs: &CompanionInputs) -> Diagnostic {
    let span = inputs
        .declared
        .iter()
        .find(|m| m.is_value())
        .map(|m| m.span)
        .unwrap_or(inputs.anchor);
    Diagnostic::new(
        ErrCode::FfiNofile,
        span,
        format!(
            "`{}` declares `foreign` members but has no companion file `{}`",
            inputs.module_path, inputs.companion_display
        ),
    )
    .note("a module with `foreign` value members needs a sibling `.ffi.js` companion")
    .help(format!(
        "create `{}` next to the module",
        inputs.companion_display
    ))
}

// ---- helpers -----------------------------------------------------------

fn basename(spec: &str) -> &str {
    spec.rsplit('/').next().unwrap_or(spec)
}

/// The nearest export name to `target` by Levenshtein distance, if within a
/// small edit threshold. Deterministic tie-break by name order.
fn nearest<'a>(target: &str, exports: &BTreeSet<&'a str>) -> Option<&'a str> {
    let mut best: Option<(&str, usize)> = None;
    for &x in exports {
        let d = levenshtein(target, x);
        // A near-miss threshold: at most a third of the length, min 2.
        let thresh = (target.len() / 3).max(2);
        if d <= thresh {
            match best {
                Some((_, bd)) if bd <= d => {}
                _ => best = Some((x, d)),
            }
        }
    }
    best.map(|(x, _)| x)
}

fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0usize; b.len() + 1];
    for (i, &ca) in a.iter().enumerate() {
        cur[0] = i + 1;
        for (j, &cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            cur[j + 1] = (prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

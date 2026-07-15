//! Diagnostic rendering to the established rustc-style text
//! ([`devtype_base::render`]), with the two M10 wrinkles:
//!
//! 1. **Real `.ffi.js` spans.** The [`devtype_base::SourceMap`] is populated with
//!    every `.dt` file (at the `FileId`s the graph assigned, `0..n`) *and*
//!    every companion / helper source returned by
//!    [`devtype_check::verify_foreign_sourced`] (numbered from `n` upward), so a
//!    diagnostic anchored in a companion renders a real snippet instead of the
//!    M8 placeholder.
//! 2. **`ffi.extraExports: "error"` elevation.** A `W-FFI-EXTRA` diagnostic
//!    keeps its code but, under `error` mode, renders and counts as an error —
//!    the severity elevation the driver owns (the M8 deferral).

use std::path::Path;

use devtype_base::{render, Diagnostic, ErrCode, FileId, Severity, SourceMap, Style};
use devtype_check::{Analysis, CompanionSource};

/// Build a [`SourceMap`] whose `FileId`s line up with the graph's: `.dt`
/// files first (ids `0..n`, in `graph.files` order), then companion/helper
/// sources (ids `n..`, in ascending `FileId` order). Display paths are
/// relativized to `project_root` when possible.
pub fn build_source_map(
    analysis: &Analysis,
    project_root: &Path,
    companions: &[CompanionSource],
) -> SourceMap {
    let mut sources = SourceMap::new();
    for pf in &analysis.graph.files {
        let display = relativize(&pf.path, project_root);
        sources.add_file(display, pf.src.clone());
    }
    // Companion sources were numbered from `graph.files.len()` upward and are
    // sorted ascending, so registering them here reproduces their FileIds.
    for c in companions {
        debug_assert_eq!(c.file.0 as usize, sources.len());
        sources.add_file(c.display.clone(), c.src.clone());
    }
    sources
}

/// Whether `code` is elevated to error severity by the active config.
pub fn is_elevated(code: ErrCode, elevate_ffi_extra: bool) -> bool {
    elevate_ffi_extra && code == ErrCode::FfiExtra
}

/// The effective severity of a diagnostic under the active elevation policy.
pub fn effective_severity(d: &Diagnostic, elevate_ffi_extra: bool) -> Severity {
    if is_elevated(d.code, elevate_ffi_extra) {
        Severity::Error
    } else {
        d.severity()
    }
}

/// One rendered diagnostic plus the sort key that interleaves it
/// deterministically with others (fresh or replayed from the cache). Sorting is
/// by file *path* — file ids are assigned in sorted-path discovery order, so
/// path order and id order agree, and paths (unlike ids) stay stable when the
/// file set changes between the run that cached a diagnostic and this one.
#[derive(Debug, Clone)]
pub struct DiagEntry {
    pub path: String,
    pub start: u32,
    pub end: u32,
    pub code: String,
    /// `"error"` or `"warning"` (post-elevation).
    pub severity: String,
    pub rendered: String,
}

impl DiagEntry {
    fn sort_key(&self) -> (&str, u32, u32, &str, &str) {
        (&self.path, self.start, self.end, &self.code, &self.rendered)
    }
}

/// Render each diagnostic to a [`DiagEntry`] (unsorted — callers merge with
/// replayed entries and sort via [`assemble`]).
pub fn render_entries(
    diags: &[Diagnostic],
    sources: &SourceMap,
    elevate_ffi_extra: bool,
) -> Vec<DiagEntry> {
    diags
        .iter()
        .map(|d| {
            let sev = effective_severity(d, elevate_ffi_extra);
            let mut text = render(d, sources, Style::Plain);
            if is_elevated(d.code, elevate_ffi_extra) {
                // Keep the `W-FFI-EXTRA` code, but present it as an error.
                text = elevate_header(&text);
            }
            DiagEntry {
                path: sources.path(d.primary.file).to_string(),
                start: d.primary.start,
                end: d.primary.end,
                code: d.code.code_str().to_string(),
                severity: sev.as_str().to_string(),
                rendered: text,
            }
        })
        .collect()
}

/// Sort merged entries (fresh + replayed) and concatenate into the final
/// diagnostics block, returning `(text, errors, warnings)`. Deterministic
/// regardless of which run produced each entry.
pub fn assemble(mut entries: Vec<DiagEntry>) -> (String, usize, usize) {
    entries.sort_by(|a, b| a.sort_key().cmp(&b.sort_key()));
    let mut out = String::new();
    let mut errors = 0usize;
    let mut warnings = 0usize;
    for e in &entries {
        if e.severity == "error" {
            errors += 1;
        } else {
            warnings += 1;
        }
        out.push_str(&e.rendered);
        out.push('\n');
    }
    (out, errors, warnings)
}

/// Render a sorted diagnostic list against `sources`, returning the text plus
/// error/warning counts. Diagnostics are sorted by `(file, span, code)` so the
/// output is deterministic regardless of the order they were produced in.
pub fn render_all(
    diags: &[Diagnostic],
    sources: &SourceMap,
    elevate_ffi_extra: bool,
) -> (String, usize, usize) {
    assemble(render_entries(diags, sources, elevate_ffi_extra))
}

/// Render bundle/chunk diagnostics whose spans anchor into `devtype.json`
/// ([`devtype_bundle::CONFIG_FILE_ID`]). Each diagnostic is rewritten onto a
/// one-file source map so its snippet renders without a project-wide map.
pub fn render_config_diags(
    diags: &[Diagnostic],
    config_path: &Path,
    config_text: &str,
    project_root: &Path,
) -> (String, usize, usize) {
    let mut sources = SourceMap::new();
    sources.add_file(
        relativize(config_path, project_root),
        config_text.to_string(),
    );

    let mut out = String::new();
    let mut errors = 0usize;
    let mut warnings = 0usize;
    let mut sorted: Vec<Diagnostic> = diags.to_vec();
    sorted.sort_by(|a, b| sort_key(a).cmp(&sort_key(b)));
    for d in &sorted {
        match d.severity() {
            Severity::Error => errors += 1,
            Severity::Warning => warnings += 1,
        }
        let mut rewritten = d.clone();
        rewritten.primary.file = FileId(0);
        for l in &mut rewritten.labels {
            l.span.file = FileId(0);
        }
        out.push_str(&render(&rewritten, &sources, Style::Plain));
        out.push('\n');
    }
    (out, errors, warnings)
}

fn elevate_header(text: &str) -> String {
    match text.strip_prefix("warning[") {
        Some(rest) => format!("error[{rest}"),
        None => text.to_string(),
    }
}

fn sort_key(d: &Diagnostic) -> (u32, u32, u32, &'static str, &str) {
    (
        d.primary.file.0,
        d.primary.start,
        d.primary.end,
        d.code.code_str(),
        d.message.as_str(),
    )
}

/// A path relative to `root` when possible (nicer `--> path` headers), else the
/// path as given.
pub fn relativize(path: &Path, root: &Path) -> String {
    path.strip_prefix(root)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| path.to_string_lossy().into_owned())
}

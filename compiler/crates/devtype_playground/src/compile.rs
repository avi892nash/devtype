//! The compile pipeline behind `POST /api/compile` and `POST /api/tokens`.
//!
//! Each request is stateless: we materialise the posted files into a fresh
//! temp project directory, run the SAME pipeline the corpus tests drive
//! ([`devtype_check::analyze`] → [`devtype_check::check_types`]) with the real
//! `compiler/std/` on the roots, and translate the resulting diagnostics and
//! derived interfaces into JSON. The compiler API is a pure function, so
//! thread-per-connection concurrency is safe; the only shared state is the
//! read-only [`Context`] (std path + config text).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use devtype_base::{render, Interner, SourceMap, Style};
use devtype_check::{analyze, check_types, Config};
use serde_json::{json, Value};

/// A single posted source file.
pub struct InputFile {
    pub name: String,
    pub content: String,
}

/// Read-only per-server context: where std lives and the config to check with.
/// Cloneable-cheap (both fields are owned but small); shared by reference across
/// connection threads.
pub struct Context {
    pub std_root: PathBuf,
    /// The `devtype.json` config used for every check. Cloned per request because
    /// `analyze` borrows it; cloning a `Config` is cheap relative to a compile.
    pub config: Config,
}

impl Context {
    /// Build a context, loading `devtype.json` from `config_path` if it exists and
    /// falling back to a minimal in-memory config (only the `Std` alias) so the
    /// playground still works if the repo config is absent.
    pub fn new(std_root: PathBuf, config_path: &Path) -> Context {
        let config = match Config::load(config_path) {
            Ok((c, _warnings)) => c,
            Err(_) => {
                // Minimal fallback: `Std` alias points at the std root's parent
                // so `project_root.join("std")` == std_root.
                let parent = std_root
                    .parent()
                    .map(|p| p.to_path_buf())
                    .unwrap_or_else(|| PathBuf::from("."));
                let (c, _) = Config::from_str(r#"{"aliases":{"Std":"std"}}"#, parent)
                    .expect("minimal fallback config must parse");
                c
            }
        };
        Context { std_root, config }
    }
}

/// A structured diagnostic in the shape the UI consumes.
struct DiagOut {
    severity: String,
    code: String,
    message: String,
    file: String,
    line: u32,
    col: u32,
    end_line: u32,
    end_col: u32,
    rendered: String,
}

impl DiagOut {
    fn to_json(&self) -> Value {
        json!({
            "severity": self.severity,
            "code": self.code,
            "message": self.message,
            "file": self.file,
            "line": self.line,
            "col": self.col,
            "endLine": self.end_line,
            "endCol": self.end_col,
            "rendered": self.rendered,
        })
    }
}

/// Run the full pipeline over `files`, catching any compiler panic so a
/// pathological input cannot take the server down. Returns the response JSON
/// value for `POST /api/compile`.
pub fn compile(ctx: &Context, files: &[InputFile]) -> Value {
    // `analyze` already moves the deep-recursion work onto a 64 MiB-stack
    // worker, but a *panic* on that worker would otherwise propagate; wrap the
    // whole compile in `catch_unwind` so we degrade to a diagnostic instead.
    let file0 = files.first().map(|f| f.name.clone()).unwrap_or_default();
    guard(|| compile_inner(ctx, files), || panic_response(&file0))
}

/// Run `f`, catching any panic and returning `fallback()` instead. This is the
/// single seam that keeps a compiler panic from taking the server down; it is
/// unit-tested directly with an injected panic.
fn guard<F, G>(f: F, fallback: G) -> Value
where
    F: FnOnce() -> Value,
    G: FnOnce() -> Value,
{
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(v) => v,
        Err(_) => fallback(),
    }
}

/// The degraded response used when a compile panics.
fn panic_response(file: &str) -> Value {
    json!({
        "diagnostics": [{
            "severity": "error",
            "code": "E-INTERNAL",
            "message": "internal compiler error (panic caught); please report this input",
            "file": file,
            "line": 1, "col": 1, "endLine": 1, "endCol": 1,
            "rendered": "error[E-INTERNAL]: the compiler panicked while checking this input\n",
        }],
        "interfaces": [],
        "success": false,
    })
}

fn compile_inner(ctx: &Context, files: &[InputFile]) -> Value {
    let scratch = fresh_scratch_dir();
    // RAII: the scratch dir is removed when `_cleanup` drops — including if the
    // pipeline below panics and unwinds through the `catch_unwind` in `guard`.
    let _cleanup = ScratchGuard {
        path: scratch.clone(),
    };
    if let Err(e) = std::fs::create_dir_all(&scratch) {
        return internal_error(&format!("could not create scratch dir: {e}"));
    }

    // Materialise the posted files. Names are basenamed to keep everything in a
    // flat project dir; the module header inside each file drives its identity.
    // Basename collisions are rejected upstream (`duplicate_sanitized_name`), so
    // no write here can silently clobber another; a failing write is surfaced as
    // an internal diagnostic rather than discarded.
    for f in files {
        let name = sanitize_name(&f.name);
        if let Err(e) = std::fs::write(scratch.join(&name), &f.content) {
            return internal_error(&format!("could not write `{name}` to scratch dir: {e}"));
        }
    }

    let interner = Interner::new();
    let roots = vec![scratch.clone(), ctx.std_root.clone()];
    let analysis = analyze(&ctx.config, &roots, &interner);
    let ti = check_types(&analysis, &interner);

    // Build a SourceMap whose FileIds line up with the graph's: `discover`
    // assigns `FileId(idx)` in `graph.files` push order, so adding them here in
    // the same order reproduces the mapping the diagnostics reference.
    let mut sources = SourceMap::new();
    let mut display_names: Vec<String> = Vec::new();
    for pf in &analysis.graph.files {
        let display = basename(&pf.path);
        sources.add_file(display.clone(), pf.src.clone());
        display_names.push(display);
    }

    // Merge every phase's diagnostics: discovery + resolve + dyn-import (via
    // `all_diags`) and the type/effect/derive checker (`ti.diags`).
    let mut diags: Vec<devtype_base::Diagnostic> = analysis.all_diags();
    diags.extend(ti.diags.iter().cloned());

    let mut out_diags: Vec<Value> = Vec::new();
    let mut error_count = 0u32;
    for d in &diags {
        if d.severity() == devtype_base::Severity::Error {
            error_count += 1;
        }
        let file_idx = d.primary.file.0 as usize;
        let file = display_names
            .get(file_idx)
            .cloned()
            .unwrap_or_else(|| "?".to_string());
        let start = sources.line_col(d.primary.file, d.primary.start);
        let end = sources.line_col(d.primary.file, d.primary.end);
        let rendered = render(d, &sources, Style::Plain);
        out_diags.push(
            DiagOut {
                severity: d.severity().as_str().to_string(),
                code: d.code.code_str().to_string(),
                message: d.message.clone(),
                file,
                line: start.line,
                col: start.column,
                end_line: end.line,
                end_col: end.column,
                rendered,
            }
            .to_json(),
        );
    }

    // Interfaces: only the user's modules, not std. A module belongs to the
    // user iff its owning file lives under the scratch dir.
    let mut user_modules: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for m in &analysis.graph.modules {
        let file_path = &analysis.graph.files[m.file].path;
        if file_path.starts_with(&scratch) {
            user_modules.insert(m.path.clone());
        }
    }
    let mut interfaces: Vec<Value> = Vec::new();
    for (module, dti) in &analysis.interfaces {
        if user_modules.contains(module) {
            interfaces.push(json!({ "module": module, "dti": dti }));
        }
    }

    // Emitted JavaScript, one entry per user module (std is not re-emitted).
    // Only on a clean check — codegen consumes a well-typed HIR.
    let success = error_count == 0;
    let mut js: Vec<Value> = Vec::new();
    if success {
        for (module, code) in devtype_codegen::emit_project(&analysis, &ti, &interner) {
            if user_modules.contains(&module) {
                js.push(json!({ "module": module, "code": code }));
            }
        }
    }

    // Scratch dir removal is handled by `_cleanup`'s Drop, so it runs on this
    // normal return and on any panic unwinding through it.
    json!({
        "diagnostics": out_diags,
        "interfaces": interfaces,
        "js": js,
        "success": success,
    })
}

/// The token stream for a single file (`POST /api/tokens`). Cheap: just the
/// lexer, no project setup. Returns `{ "tokens": [{ kind, text, line, col }] }`.
pub fn tokens(content: &str) -> Value {
    guard(|| tokens_inner(content), || json!({ "tokens": [] }))
}

fn tokens_inner(content: &str) -> Value {
    use devtype_base::FileId;
    let interner = Interner::new();
    let file = FileId(0);
    let (toks, _diags) = devtype_syntax::lex(file, content, &interner);
    let mut sources = SourceMap::new();
    sources.add_file("input.dt", content.to_string());
    let out: Vec<Value> = toks
        .iter()
        .map(|t| {
            let pos = sources.line_col(file, t.span.start);
            let text = sources.snippet(t.span);
            json!({
                "kind": t.kind.name(),
                "text": text,
                "line": pos.line,
                "col": pos.column,
            })
        })
        .collect();
    json!({ "tokens": out })
}

/// RAII guard that removes a scratch directory when it drops. Because Drop runs
/// during unwinding, this guarantees cleanup even when the compile pipeline
/// panics and the panic is caught by [`guard`]; the previous explicit
/// `remove_dir_all` on the happy path would have been skipped in that case.
struct ScratchGuard {
    path: PathBuf,
}

impl Drop for ScratchGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// The degraded response used when scratch-dir I/O fails (create/write). Shaped
/// like a normal compile result carrying a single internal-error diagnostic so
/// the UI renders it in-band.
fn internal_error(message: &str) -> Value {
    json!({
        "diagnostics": [{
            "severity": "error",
            "code": "E-INTERNAL",
            "message": message,
            "file": "",
            "line": 1, "col": 1, "endLine": 1, "endCol": 1,
            "rendered": format!("error[E-INTERNAL]: {message}\n"),
        }],
        "interfaces": [],
        "success": false,
    })
}

/// Detect a basename collision among posted files: if two inputs reduce to the
/// same [`sanitize_name`], returns that colliding flat name. The playground
/// writes every file into one flat scratch dir, so a collision would otherwise
/// silently drop a file; callers reject the request instead.
pub fn duplicate_sanitized_name(files: &[InputFile]) -> Option<String> {
    let mut seen = std::collections::HashSet::new();
    for f in files {
        let name = sanitize_name(&f.name);
        if !seen.insert(name.clone()) {
            return Some(name);
        }
    }
    None
}

/// A process-unique scratch directory for one request.
fn fresh_scratch_dir() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "devtype-play-{}-{}-{}",
        std::process::id(),
        n,
        nanos
    ))
}

/// The final path component of a source path, as a display string.
fn basename(p: &Path) -> String {
    p.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.to_string_lossy().into_owned())
}

/// Reduce a posted file name to a safe flat file name (strip any directory
/// components; ensure a `.dt` extension so discovery picks it up).
fn sanitize_name(name: &str) -> String {
    let base = Path::new(name)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Main.dt".to_string());
    let base = base.trim();
    if base.is_empty() {
        "Main.dt".to_string()
    } else if base.ends_with(".dt") {
        base.to_string()
    } else {
        format!("{base}.dt")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guard_catches_injected_panic() {
        // Directly exercise the catch_unwind seam with an injected panic: the
        // fallback must be substituted rather than the panic propagating.
        let out = guard(|| panic!("boom"), || json!({ "recovered": true }));
        assert_eq!(out, json!({ "recovered": true }));
    }

    #[test]
    fn guard_passes_through_ok() {
        let out = guard(|| json!({ "ok": 1 }), || json!({ "recovered": true }));
        assert_eq!(out, json!({ "ok": 1 }));
    }

    #[test]
    fn sanitize_name_flattens_and_extends() {
        assert_eq!(sanitize_name("a/b/Main.dt"), "Main.dt");
        assert_eq!(sanitize_name("Foo"), "Foo.dt");
        assert_eq!(sanitize_name(""), "Main.dt");
    }

    #[test]
    fn duplicate_sanitized_name_detects_basename_collision() {
        let files = vec![
            InputFile {
                name: "a/Main.dt".to_string(),
                content: String::new(),
            },
            InputFile {
                name: "b/Main.dt".to_string(),
                content: String::new(),
            },
        ];
        assert_eq!(
            duplicate_sanitized_name(&files),
            Some("Main.dt".to_string())
        );

        let unique = vec![
            InputFile {
                name: "Main.dt".to_string(),
                content: String::new(),
            },
            InputFile {
                name: "Other.dt".to_string(),
                content: String::new(),
            },
        ];
        assert_eq!(duplicate_sanitized_name(&unique), None);
    }

    #[test]
    fn scratch_guard_cleans_up_even_on_panic() {
        // The guard's Drop must remove the dir while unwinding, so a caught
        // panic inside the pipeline cannot leak the scratch directory.
        let dir = std::env::temp_dir().join(format!(
            "devtype-play-guardtest-{}-{}",
            std::process::id(),
            fresh_scratch_dir().file_name().unwrap().to_string_lossy()
        ));
        let dir_for_closure = dir.clone();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _cleanup = ScratchGuard {
                path: dir_for_closure.clone(),
            };
            std::fs::create_dir_all(&dir_for_closure).unwrap();
            assert!(dir_for_closure.exists());
            panic!("injected pipeline panic");
        }));
        assert!(result.is_err(), "the injected panic must propagate");
        assert!(
            !dir.exists(),
            "scratch dir must be removed by the drop guard even on panic"
        );
    }
}

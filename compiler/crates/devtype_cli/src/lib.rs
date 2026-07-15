//! `devtype_cli` — the `devtype` command-line driver (M10).
//!
//! Wires the syntax → type → check → ffi → codegen → bundle crates behind three
//! subcommands (`check`, `build`, `explain-rebuild`), on top of a
//! content-addressed incremental [`cache`] and a two-wave parallel [`driver`].
//! Diagnostics render in the established rustc-style ([`devtype_base::render`]),
//! now with real `.ffi.js` spans (the M8 deferral, closed in [`render`]).
//!
//! The binary ([`main`](../main.rs)) is a thin shell over [`run`].

#![forbid(unsafe_code)]

pub mod args;
pub mod cache;
pub mod companion;
pub mod driver;
pub mod explain;
pub mod render;

use std::io::Write;
use std::path::Path;

use args::Command;
use driver::Options;

/// Execute a parsed [`Command`], writing to `out` (stdout-like) and `err`
/// (stderr-like), and return the process exit code (`0` ok, `1` diagnostics
/// errors, `2` usage / project error).
pub fn run(cmd: Command, out: &mut impl Write, err: &mut impl Write) -> i32 {
    match cmd {
        Command::Help => {
            let _ = write!(out, "{}", args::HELP);
            0
        }
        Command::Version => {
            let _ = writeln!(out, "devtype {}", cache::COMPILER_VERSION);
            0
        }
        Command::Check { path, explain } => run_check(&path, explain, out, err),
        Command::Build {
            path,
            explain,
            accurate_sizes,
        } => run_build(&path, explain, accurate_sizes, out, err),
        Command::ExplainRebuild { path } => run_check(&path, true, out, err),
    }
}

fn run_check(path: &Path, explain: bool, out: &mut impl Write, err: &mut impl Write) -> i32 {
    let (cfg, config_path) = match driver::load_project(path) {
        Ok(v) => v,
        Err(e) => {
            let _ = writeln!(err, "devtype: {e}");
            return 2;
        }
    };
    let project_root = config_path.parent().unwrap_or(Path::new(".")).to_path_buf();

    let result = driver::run_check(&cfg, &project_root, &Options::default());

    let _ = write!(err, "{}", result.rendered_diags);
    if explain {
        let _ = write!(out, "{}", explain::format(&result.outcomes));
    }
    summary_line(
        err,
        result.error_count,
        result.warning_count,
        result.served_from_cache,
    );

    if result.error_count > 0 {
        1
    } else {
        0
    }
}

fn run_build(
    path: &Path,
    explain: bool,
    accurate_sizes: bool,
    out: &mut impl Write,
    err: &mut impl Write,
) -> i32 {
    let (cfg, config_path) = match driver::load_project(path) {
        Ok(v) => v,
        Err(e) => {
            let _ = writeln!(err, "devtype: {e}");
            return 2;
        }
    };
    let project_root = config_path.parent().unwrap_or(Path::new(".")).to_path_buf();
    let opts = Options { accurate_sizes };

    let front = driver::run_build_front(&cfg, &project_root, &opts);
    let _ = write!(err, "{}", front.check.rendered_diags);

    if explain {
        let _ = write!(out, "{}", explain::format(&front.check.outcomes));
    }

    if front.check.error_count > 0 {
        summary_line(
            err,
            front.check.error_count,
            front.check.warning_count,
            false,
        );
        let _ = writeln!(err, "devtype: check failed; not bundling");
        return 1;
    }

    // Wave 3: bundle (single-threaded). The per-module JS was assembled by the
    // front half: cache-hit modules' code reused from the object store, misses
    // emitted fresh — the bundler never re-emits.
    let build_opts = devtype_bundle::BuildOptions { accurate_sizes };
    let output = devtype_bundle::build_with_js(
        &front.analysis,
        &front.ti,
        &cfg,
        &front.interner,
        &build_opts,
        front.js.clone(),
    );

    // Render any chunk-level diagnostics (E-CHUNK-CONFLICT, …).
    let mut bundle_errors = 0usize;
    if !output.diags.is_empty() {
        if let Some((cpath, ctext)) = &output.config_source {
            let (rendered, errs, _warns) =
                render::render_config_diags(&output.diags, cpath, ctext, &project_root);
            let _ = write!(err, "{rendered}");
            bundle_errors = errs;
        }
    }
    if bundle_errors > 0 {
        let _ = writeln!(
            err,
            "devtype: bundling failed with {bundle_errors} error(s)"
        );
        return 1;
    }

    // Write dist/ (clear stale output first for byte-identical determinism).
    let out_dir = cfg
        .out_dir
        .clone()
        .unwrap_or_else(|| project_root.join("dist"));
    let _ = std::fs::remove_dir_all(&out_dir);
    if let Err(e) = output.write_dist(&out_dir) {
        let _ = writeln!(err, "devtype: could not write {}: {e}", out_dir.display());
        return 2;
    }

    let _ = write!(out, "{}", output.summary);
    if output.sizes_downgraded {
        let _ = writeln!(
            out,
            "note: --accurate-sizes requested but terser was unavailable; sizes are estimates"
        );
    }
    let _ = writeln!(out, "Wrote {} to {}", output.files.len(), out_dir.display());
    summary_line(err, 0, front.check.warning_count, false);
    0
}

fn summary_line(err: &mut impl Write, errors: usize, warnings: usize, cached: bool) {
    let tag = if cached { " (cache)" } else { "" };
    if errors == 0 && warnings == 0 {
        let _ = writeln!(err, "devtype: ok{tag}");
    } else {
        let _ = writeln!(
            err,
            "devtype: {errors} error(s), {warnings} warning(s){tag}"
        );
    }
}

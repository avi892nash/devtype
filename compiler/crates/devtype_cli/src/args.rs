//! Hand-rolled argument parsing.
//!
//! The workspace keeps its dependency set deliberately small (no `clap`); the
//! CLI surface is three subcommands and two flags, so a hand-written parser is
//! both sufficient and in keeping with that philosophy.

use std::path::PathBuf;

/// A parsed invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Check {
        path: PathBuf,
        explain: bool,
    },
    Build {
        path: PathBuf,
        explain: bool,
        accurate_sizes: bool,
    },
    /// `devtype explain-rebuild [path]` — check, then print only the rebuild table.
    ExplainRebuild {
        path: PathBuf,
    },
    Help,
    Version,
}

/// Parse `argv` (excluding the program name). Returns an error string on misuse.
pub fn parse(argv: &[String]) -> Result<Command, String> {
    let mut it = argv.iter();
    let Some(sub) = it.next() else {
        return Ok(Command::Help);
    };

    match sub.as_str() {
        "-h" | "--help" | "help" => return Ok(Command::Help),
        "--version" | "-V" | "version" => return Ok(Command::Version),
        _ => {}
    }

    let mut path: Option<PathBuf> = None;
    let mut explain = false;
    let mut accurate_sizes = false;
    for arg in it {
        match arg.as_str() {
            "--explain-rebuild" => explain = true,
            "--accurate-sizes" => accurate_sizes = true,
            "-h" | "--help" => return Ok(Command::Help),
            s if s.starts_with('-') => return Err(format!("unrecognized flag `{s}`")),
            s => {
                if path.is_some() {
                    return Err(format!("unexpected extra argument `{s}`"));
                }
                path = Some(PathBuf::from(s));
            }
        }
    }
    let path = path.unwrap_or_else(|| PathBuf::from("."));

    match sub.as_str() {
        "check" => Ok(Command::Check { path, explain }),
        "build" => Ok(Command::Build {
            path,
            explain,
            accurate_sizes,
        }),
        "explain-rebuild" => Ok(Command::ExplainRebuild { path }),
        other => Err(format!(
            "unrecognized subcommand `{other}` (expected `check`, `build`, or `explain-rebuild`)"
        )),
    }
}

/// The `--help` text.
pub const HELP: &str = "\
devtype — the DevType compiler driver

USAGE:
    devtype <COMMAND> [PATH] [FLAGS]

COMMANDS:
    check              Parse, resolve, type-check and verify companions.
                       Incremental: cache-hit modules skip body checking and
                       replay cached diagnostics (parse/resolve always run).
    build              check, then emit + bundle to the configured outDir.
                       Bodies are re-checked for bundling, but cache-hit
                       modules' JS is reused from .devtype-cache/.
    explain-rebuild    check, then print the per-module rebuild/cache table

ARGS:
    PATH               Project directory (containing devtype.json) or the
                       devtype.json file itself. Defaults to the current dir.

FLAGS:
    --explain-rebuild  Print the per-module rebuild/cache table after the run
    --accurate-sizes   (build) Use terser+gzip per-chunk sizes when available
    -h, --help         Show this help
    -V, --version      Show the version
";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_to_help_with_no_args() {
        assert_eq!(parse(&[]).unwrap(), Command::Help);
    }

    #[test]
    fn parses_check_with_path_and_flag() {
        let argv = vec![
            "check".to_string(),
            "proj".to_string(),
            "--explain-rebuild".to_string(),
        ];
        assert_eq!(
            parse(&argv).unwrap(),
            Command::Check {
                path: PathBuf::from("proj"),
                explain: true,
            }
        );
    }

    #[test]
    fn parses_build_flags() {
        let argv = vec!["build".to_string(), "--accurate-sizes".to_string()];
        assert_eq!(
            parse(&argv).unwrap(),
            Command::Build {
                path: PathBuf::from("."),
                explain: false,
                accurate_sizes: true,
            }
        );
    }

    #[test]
    fn rejects_unknown_subcommand() {
        assert!(parse(&["frobnicate".to_string()]).is_err());
    }

    #[test]
    fn rejects_unknown_flag() {
        assert!(parse(&["check".to_string(), "--wat".to_string()]).is_err());
    }
}

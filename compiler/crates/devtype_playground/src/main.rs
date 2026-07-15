//! `devtype_playground` — a local web playground for the DevType language.
//!
//! Starts a small HTTP server (default `127.0.0.1:7317`) that runs the real
//! compiler frontend over posted source and serves an embedded offline UI.
//!
//! ## Locating `compiler/std/`
//!
//! The stdlib must be on the check roots. It is located, in order:
//!
//! 1. `--std <dir>` flag, if given;
//! 2. otherwise a build-time default derived from `CARGO_MANIFEST_DIR`
//!    (`.../compiler/crates/devtype_playground` → `.../compiler/std`), which is
//!    correct for `cargo run -p devtype_playground` from anywhere in the repo.
//!
//! The `devtype.json` config is located the same way (`--config`, else the repo
//! root's `devtype.json`), falling back to a minimal in-memory config if absent.

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::process::ExitCode;

use devtype_playground::compile::Context;
use devtype_playground::server::serve;

fn default_std_root() -> PathBuf {
    // .../compiler/crates/devtype_playground → .../compiler/std
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../std")
}

fn default_config_path() -> PathBuf {
    // .../compiler/crates/devtype_playground → .../devtype.json (repo root)
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../devtype.json")
}

struct Args {
    host: String,
    port: u16,
    std_root: PathBuf,
    config: PathBuf,
}

fn parse_args() -> Result<Args, String> {
    let mut host = "127.0.0.1".to_string();
    let mut port = 7317u16;
    let mut std_root = default_std_root();
    let mut config = default_config_path();

    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-p" | "--port" => {
                let v = it.next().ok_or("--port requires a value")?;
                port = v.parse().map_err(|_| format!("invalid port: {v}"))?;
            }
            "--host" => {
                host = it.next().ok_or("--host requires a value")?;
            }
            "--std" => {
                std_root = PathBuf::from(it.next().ok_or("--std requires a value")?);
            }
            "--config" => {
                config = PathBuf::from(it.next().ok_or("--config requires a value")?);
            }
            "-h" | "--help" => return Err("help".to_string()),
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(Args {
        host,
        port,
        std_root,
        config,
    })
}

fn usage() {
    eprintln!(
        "devtype_playground — local DevType language playground\n\n\
         USAGE:\n  devtype_playground [OPTIONS]\n\n\
         OPTIONS:\n  \
         -p, --port <PORT>    Port to listen on (default: 7317)\n  \
         --host <HOST>        Host/interface to bind (default: 127.0.0.1)\n  \
         --std <DIR>          Path to compiler/std (default: derived from build)\n  \
         --config <FILE>      Path to devtype.json (default: repo root)\n  \
         -h, --help           Print this help"
    );
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(a) => a,
        Err(msg) => {
            if msg != "help" {
                eprintln!("error: {msg}\n");
            }
            usage();
            return if msg == "help" {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(2)
            };
        }
    };

    let std_root = args.std_root.canonicalize().unwrap_or(args.std_root);
    if !std_root.join("Option.dt").exists() {
        eprintln!(
            "warning: std root {} does not look like compiler/std (Option.dt missing);\n\
             pass --std <dir> to point at the stdlib.",
            std_root.display()
        );
    }

    let ctx = Context::new(std_root, &args.config);
    match serve(ctx, &args.host, args.port) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: failed to start server: {e}");
            ExitCode::from(1)
        }
    }
}

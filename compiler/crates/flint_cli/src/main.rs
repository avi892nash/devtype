//! `flint` — the Flint command-line driver (M10).
//!
//! A thin shell: parse argv, dispatch through [`flint_cli::run`], flush, exit.

#![forbid(unsafe_code)]

use std::io::Write;

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let cmd = match flint_cli::args::parse(&argv) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("flint: {e}");
            eprintln!("try `flint --help`");
            std::process::exit(2);
        }
    };

    let stdout = std::io::stdout();
    let stderr = std::io::stderr();
    let mut out = stdout.lock();
    let mut err = stderr.lock();
    let code = flint_cli::run(cmd, &mut out, &mut err);
    let _ = out.flush();
    let _ = err.flush();
    std::process::exit(code);
}

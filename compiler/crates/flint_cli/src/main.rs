//! `flint` — the Flint command-line driver.
//!
//! Future role: the `flint check` / `flint build` entry point that wires the
//! syntax, type, check, ffi, codegen, and bundle crates together and renders
//! diagnostics via [`flint_base`]. M0 ships only a placeholder so the workspace
//! builds a runnable binary; real subcommands arrive in later milestones.

#![forbid(unsafe_code)]

fn main() {
    // Placeholder driver. The real CLI is implemented in a later milestone.
    eprintln!("flint: the compiler driver is not yet implemented (milestone M0)");
    std::process::exit(2);
}

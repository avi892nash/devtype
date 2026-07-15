//! Embed a genuine build identity into the binary (`DEVTYPE_BUILD_ID`), folded into
//! every cache key so a rebuilt compiler never serves a previous build's cached
//! artifacts. The workspace `CARGO_PKG_VERSION` is a constant `0.0.0` during
//! development, so it cannot distinguish builds — the git commit can:
//!
//! - **Clean tree**: the id is the commit hash — deterministic, so released
//!   builds of the same commit share cache keys (shareable across machines/CI).
//! - **Dirty tree**: the id is `<commit>-dirty-<nanos>` — a per-build
//!   discriminator, so same-commit dirty rebuilds (the everyday dev loop where
//!   code changed but no commit landed) never share keys with different code.
//! - **No git** (source tarball, shallow CI oddities): treated as dirty — cache
//!   correctness beats determinism.
//!
//! The script reruns on EVERY build (the `rerun-if-changed` below names a file
//! that never exists, which cargo treats as always-changed). That is what makes
//! the clean→dirty transition safe: an unstaged edit anywhere in the workspace
//! is seen on the very next build. When the tree is clean the emitted id is
//! stable, so the rerun is output-idempotent and causes no recompilation.

use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn main() {
    // Always rerun: a rerun-if-changed path that never exists is always
    // considered changed by cargo, so dirtiness is re-evaluated per build.
    println!("cargo:rerun-if-changed=.dt-force-rerun-every-build");

    let commit = git(&["rev-parse", "HEAD"]);
    let dirty = match git(&["status", "--porcelain"]) {
        Some(s) => !s.is_empty(),
        None => true, // no git ⇒ assume dirty (never share keys across builds)
    };
    let id = match (&commit, dirty) {
        (Some(c), false) => c.clone(),
        _ => {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            format!(
                "{}-dirty-{nanos}",
                commit.as_deref().unwrap_or("unknown-commit")
            )
        }
    };
    println!("cargo:rustc-env=DEVTYPE_BUILD_ID={id}");
}

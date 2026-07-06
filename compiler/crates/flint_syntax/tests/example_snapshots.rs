//! Snapshot tests of the full token stream for every `.flint` file in the repo.
//!
//! Each fixture is lexed and rendered one-token-per-line (kind, text, flags) and
//! compared against an `insta` snapshot. Every example must also lex with ZERO
//! diagnostics — the example sources are normative and known-good.

use std::path::{Path, PathBuf};

use flint_base::{FileId, Interner};
use flint_syntax::{lex, Token, TokenKind};

/// Repo root: `compiler/crates/flint_syntax` → up three levels.
fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .expect("repo root must resolve")
}

/// Render a token stream compactly, one token per line: `Kind  <text>  [flags]`.
/// The text is shown for content-bearing tokens (idents, literals, ops); escaped
/// so newlines in strings stay on one line. Eof and structural punctuation show
/// no text.
fn render_tokens(tokens: &[Token], src: &str, interner: &Interner) -> String {
    let mut out = String::new();
    for t in tokens {
        let slice = &src[t.span.start as usize..t.span.end as usize];
        let mut flags = Vec::new();
        if t.newline_before() {
            flags.push("NL");
        }
        if t.starts_line() {
            flags.push("SOL");
        }
        let flag_str = if flags.is_empty() {
            String::new()
        } else {
            format!("  [{}]", flags.join(","))
        };

        // Show text for content-bearing kinds; also confirm sym round-trips.
        let show_text = matches!(
            t.kind,
            TokenKind::Ident
                | TokenKind::Upper
                | TokenKind::OpSym
                | TokenKind::IntLit
                | TokenKind::NumberLit
                | TokenKind::CharLit
                | TokenKind::StrLit
                | TokenKind::StrBegin
                | TokenKind::StrMid
                | TokenKind::StrEnd
                | TokenKind::Error
        );

        if let Some(sym) = t.sym {
            // sym must resolve to exactly the token's source text.
            assert_eq!(
                &*interner.resolve(sym),
                slice,
                "symbol text mismatch for {:?}",
                t.kind
            );
        }

        if show_text {
            let escaped: String = slice.escape_debug().collect();
            out.push_str(&format!("{:<10} {}{}\n", t.kind.name(), escaped, flag_str));
        } else {
            out.push_str(&format!("{:<10}{}\n", t.kind.name(), flag_str));
        }
    }
    out
}

fn snapshot_file(rel: &str) {
    let path = repo_root().join(rel);
    let src =
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let interner = Interner::new();
    let (tokens, diags) = lex(FileId(0), &src, &interner);

    assert!(
        diags.is_empty(),
        "example {rel} produced diagnostics: {:?}",
        diags.iter().map(|d| &d.message).collect::<Vec<_>>()
    );

    let rendered = render_tokens(&tokens, &src, &interner);
    // Name the snapshot after the file path (slashes → underscores).
    let name = rel.replace(['/', '.'], "_");
    insta::assert_snapshot!(name, rendered);
}

#[test]
fn showcase() {
    snapshot_file("examples/showcase.flint");
}

#[test]
fn app_examples() {
    for rel in [
        "examples/app/Assets.flint",
        "examples/app/Boot.flint",
        "examples/app/Editor/Api.flint",
        "examples/app/Editor/Mount.flint",
        "examples/app/Main.flint",
        "examples/app/Ui.flint",
    ] {
        snapshot_file(rel);
    }
}

#[test]
fn ffi_examples() {
    for rel in ["examples/ffi/Config.flint", "examples/ffi/Geo.flint"] {
        snapshot_file(rel);
    }
}

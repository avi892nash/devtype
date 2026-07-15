//! Split-size reporting (the decided design).
//!
//! Every build reports, per chunk: the declaration count, the raw byte size, a
//! **minify estimate** (a token-based heuristic — strip comments/whitespace and
//! shorten the compiler-generated temporaries, the only names safely renamable
//! without scope analysis) and the **gzip size of that estimate** (deterministic
//! pure-Rust deflate).
//!
//! An optional **accurate mode** ([`SizeMode::Accurate`]) shells out to
//! `npx terser` + gzip for true post-minify sizes per chunk, replacing the
//! estimates. Terser may be unavailable; [`accurate_chunk`] returns `None` then
//! and the caller falls back to the estimate with a clear note.

use std::io::Write;
use std::process::Command;

use flate2::write::GzEncoder;
use flate2::Compression;

/// Which measurement produced a chunk's numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SizeMode {
    /// Heuristic estimate (default, always available).
    Estimate,
    /// Real `terser` + gzip sizes.
    Accurate,
}

impl SizeMode {
    pub fn as_str(self) -> &'static str {
        match self {
            SizeMode::Estimate => "estimate",
            SizeMode::Accurate => "accurate",
        }
    }
}

/// The size facts for one chunk.
#[derive(Debug, Clone)]
pub struct ChunkSize {
    pub decls: usize,
    pub raw_bytes: usize,
    pub minified_bytes: usize,
    pub gzip_bytes: usize,
    pub mode: SizeMode,
}

/// The estimate-mode sizes for a chunk's assembled source.
pub fn estimate_chunk(src: &str, decls: usize) -> ChunkSize {
    let min = minify_estimate(src);
    let gz = gzip_len(min.as_bytes());
    ChunkSize {
        decls,
        raw_bytes: src.len(),
        minified_bytes: min.len(),
        gzip_bytes: gz,
        mode: SizeMode::Estimate,
    }
}

/// Accurate sizes via `npx terser`, or `None` if terser is unavailable. The
/// caller keeps the estimate on `None`.
pub fn accurate_chunk(src: &str, decls: usize) -> Option<ChunkSize> {
    let out = Command::new("npx")
        .args([
            "--no-install",
            "terser",
            "--compress",
            "--mangle",
            "--module",
        ])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()
        .and_then(|mut child| {
            child.stdin.take()?.write_all(src.as_bytes()).ok()?;
            child.wait_with_output().ok()
        })?;
    if !out.status.success() || out.stdout.is_empty() {
        return None;
    }
    let minified = out.stdout;
    let gz = gzip_len(&minified);
    Some(ChunkSize {
        decls,
        raw_bytes: src.len(),
        minified_bytes: minified.len(),
        gzip_bytes: gz,
        mode: SizeMode::Accurate,
    })
}

/// Whether `npx terser` is invokable (used to gate the accurate-mode test).
pub fn terser_available() -> bool {
    Command::new("npx")
        .args(["--no-install", "terser", "--version"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Deterministic gzip byte length (pure-Rust miniz_oxide backend).
fn gzip_len(bytes: &[u8]) -> usize {
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    let _ = enc.write_all(bytes);
    enc.finish().map(|v| v.len()).unwrap_or(0)
}

/// Token-based minify **estimate**: strip comments, drop insignificant
/// whitespace, and shorten the compiler-generated temporaries (`_r0`, `_do1`,
/// …) — the only identifiers safe to rename without scope analysis. This is a
/// heuristic lower bound, not a real minifier.
pub fn minify_estimate(src: &str) -> String {
    let stripped = strip_comments(src);
    let renamed = shorten_temps(&stripped);
    squeeze_ws(&renamed)
}

fn strip_comments(src: &str) -> String {
    let b = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            q @ (b'"' | b'\'' | b'`') => {
                out.push(q as char);
                i += 1;
                while i < b.len() {
                    out.push(b[i] as char);
                    if b[i] == b'\\' && i + 1 < b.len() {
                        out.push(b[i + 1] as char);
                        i += 2;
                        continue;
                    }
                    if b[i] == q {
                        i += 1;
                        break;
                    }
                    i += 1;
                }
            }
            b'/' if i + 1 < b.len() && b[i + 1] == b'/' => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if i + 1 < b.len() && b[i + 1] == b'*' => {
                i += 2;
                while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                    i += 1;
                }
                i += 2;
            }
            c => {
                out.push(c as char);
                i += 1;
            }
        }
    }
    out
}

/// Rename generated temporaries (`_` + letter + …) to a compact `_<n>` scheme.
fn shorten_temps(src: &str) -> String {
    use std::collections::BTreeMap;
    let bytes = src.as_bytes();
    let mut map: BTreeMap<String, String> = BTreeMap::new();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i] as char;
        if c == '_' || c.is_alphabetic() || c == '$' {
            let start = i;
            while i < bytes.len()
                && (bytes[i] == b'_' || bytes[i] == b'$' || (bytes[i] as char).is_alphanumeric())
            {
                i += 1;
            }
            let ident = &src[start..i];
            let is_temp = ident.starts_with('_')
                && ident[1..]
                    .chars()
                    .next()
                    .map(|c| c.is_alphabetic())
                    .unwrap_or(false);
            if is_temp {
                let n = map.len();
                let short = map.entry(ident.to_string()).or_insert(format!("_{n}"));
                out.push_str(short);
            } else {
                out.push_str(ident);
            }
        } else {
            out.push(c);
            i += 1;
        }
    }
    out
}

/// Collapse insignificant whitespace: trim each line, join with a single space,
/// and drop spaces adjacent to structural punctuation.
fn squeeze_ws(src: &str) -> String {
    let joined = src
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    // Collapse runs of spaces.
    let mut s = String::with_capacity(joined.len());
    let mut prev_space = false;
    for c in joined.chars() {
        if c == ' ' {
            if !prev_space {
                s.push(' ');
            }
            prev_space = true;
        } else {
            s.push(c);
            prev_space = false;
        }
    }
    // Remove spaces adjacent to common punctuation.
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let punct = |c: u8| {
        matches!(
            c,
            b'{' | b'}'
                | b'('
                | b')'
                | b'['
                | b']'
                | b';'
                | b','
                | b'='
                | b':'
                | b'<'
                | b'>'
                | b'+'
                | b'*'
                | b'/'
                | b'?'
                | b'|'
                | b'&'
                | b'.'
        )
    };
    let sb = bytes;
    for (i, &c) in sb.iter().enumerate() {
        if c == b' ' {
            let prev = if i > 0 { sb[i - 1] } else { b' ' };
            let next = if i + 1 < sb.len() { sb[i + 1] } else { b' ' };
            if punct(prev) || punct(next) {
                continue;
            }
        }
        out.push(c as char);
    }
    out
}

//! A **lexical** segmenter for emitted per-module JS.
//!
//! The bundler must drop tree-shaken declarations, drop/rewrite `import`
//! specifiers, and re-derive chunk-level exports — all **without reparsing the
//! JS as a program**. This module does a token-aware surface scan (string- and
//! comment-safe, brace-balanced) that splits a module's emitted source into
//! three kinds of top-level segment: `import` statements (with their extracted
//! specifier), the trailing `export { … }` line, and named declarations. It
//! never interprets expressions — declaration bodies are carried verbatim.

/// One top-level segment of an emitted module.
#[derive(Debug, Clone)]
pub enum Segment {
    /// An `import … from "<spec>";` line. `spec` is the raw specifier.
    Import { spec: String, text: String },
    /// An `export { … };` (or `export … from …`) line — dropped by the bundler,
    /// which re-derives chunk exports from the sidecar.
    Export,
    /// A named top-level declaration (`function f`, `async function f`,
    /// `const X = …`). `text` is the verbatim source.
    Decl { name: String, text: String },
    /// A header/leading comment or other non-declaration line (dropped by the
    /// bundler, which writes its own chunk headers).
    Other,
}

/// Segment an emitted module into its top-level pieces (lexical, comment- and
/// string-safe).
pub fn segment(src: &str) -> Vec<Segment> {
    let b = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        // Skip inter-item whitespace.
        while i < b.len() && (b[i] as char).is_whitespace() {
            i += 1;
        }
        if i >= b.len() {
            break;
        }
        // A leading line comment is its own `Other` segment (the header line).
        if b[i] == b'/' && i + 1 < b.len() && b[i + 1] == b'/' {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            out.push(Segment::Other);
            continue;
        }
        let start = i;
        // A `function`/`async function` declaration ends at the depth-0 `}` that
        // closes its body (no trailing `;`); every other top-level statement
        // (`import`/`export`/`const`/`let`, including object/arrow initializers
        // whose own `{}`/`()` are balanced by depth) ends at a depth-0 `;`.
        let brace_terminated = starts_function(&b[start..]);
        let mut depth = 0i32;
        while i < b.len() {
            match b[i] {
                b'"' | b'\'' | b'`' => i = skip_string(b, i),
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
                b'{' | b'(' | b'[' => {
                    depth += 1;
                    i += 1;
                }
                b'}' | b')' | b']' => {
                    depth -= 1;
                    i += 1;
                    if depth == 0 && b[i - 1] == b'}' && brace_terminated {
                        break;
                    }
                }
                b';' if depth == 0 => {
                    i += 1;
                    break;
                }
                _ => i += 1,
            }
        }
        let text = src[start..i].trim().to_string();
        out.push(classify(text));
    }
    out
}

fn classify(text: String) -> Segment {
    let t = text.trim_start();
    if t.starts_with("import ") || t.starts_with("import{") {
        if let Some(spec) = extract_from_spec(t) {
            return Segment::Import { spec, text };
        }
        // `import("…")` never starts a top-level statement in emitted output;
        // if we can't find a `from`, treat as Other rather than lose it.
        return Segment::Other;
    }
    if t.starts_with("export ") || t.starts_with("export{") {
        return Segment::Export;
    }
    match decl_name(t) {
        Some(name) => Segment::Decl { name, text },
        None => Segment::Other,
    }
}

/// The declared name of a top-level `function`/`const` segment.
fn decl_name(chunk: &str) -> Option<String> {
    let c = chunk.trim_start();
    let rest = c
        .strip_prefix("async function ")
        .or_else(|| c.strip_prefix("function "))
        .or_else(|| c.strip_prefix("const "))?;
    let name: String = rest
        .chars()
        .take_while(|c| *c == '_' || *c == '$' || c.is_alphanumeric())
        .collect();
    if name.is_empty() {
        None
    } else {
        Some(name)
    }
}

/// Whether a segment begins with a `function` / `async function` declaration
/// (so it terminates at its body's closing `}`, not a `;`).
fn starts_function(s: &[u8]) -> bool {
    let t = std::str::from_utf8(s).unwrap_or("").trim_start();
    t.starts_with("function ")
        || t.starts_with("function(")
        || t.starts_with("async function ")
        || t.starts_with("async function(")
}

/// Extract the specifier from `… from "<spec>";` (single- or double-quoted).
pub fn extract_from_spec(line: &str) -> Option<String> {
    let idx = line.find(" from ")?;
    let rest = line[idx + 6..].trim_start();
    let q = rest.chars().next().filter(|c| *c == '"' || *c == '\'')?;
    let after = &rest[1..];
    let end = after.find(q)?;
    Some(after[..end].to_string())
}

/// Advance past a string/template literal starting at `i` (which is the opening
/// quote). Handles escapes; template `${…}` is treated as literal text (the
/// emitter never nests an unbalanced brace inside a template run relevant here).
fn skip_string(b: &[u8], mut i: usize) -> usize {
    let q = b[i];
    i += 1;
    while i < b.len() {
        if b[i] == b'\\' && i + 1 < b.len() {
            i += 2;
            continue;
        }
        if b[i] == q {
            return i + 1;
        }
        i += 1;
    }
    i
}

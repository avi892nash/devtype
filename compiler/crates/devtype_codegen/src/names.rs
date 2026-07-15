//! Identifier hygiene and mangling for JS emission.
//!
//! Two concerns:
//!
//! - **Reserved-word collisions.** A DevType name equal to a JS reserved word is
//!   emitted with a `$` suffix (`class` → `class$`), per `docs/reference/js-output.md`
//!   ("JS reserved-word collisions"). Purely a backend rename.
//! - **Dictionary mangling.** A coherent `impl Trait<Head>` becomes one shared
//!   dictionary object named `Trait_Head` (`impl Area<Shape>` → `Area_Shape`),
//!   matching `examples/showcase.out.js`. A monomorphic trait-method call lowers
//!   to `Trait_Head.method(args)`.

/// The JS reserved words (and a few context-sensitive / future-reserved ones)
/// that a DevType identifier must be renamed away from.
const JS_RESERVED: &[&str] = &[
    "abstract",
    "arguments",
    "await",
    "boolean",
    "break",
    "byte",
    "case",
    "catch",
    "char",
    "class",
    "const",
    "continue",
    "debugger",
    "default",
    "delete",
    "do",
    "double",
    "else",
    "enum",
    "eval",
    "export",
    "extends",
    "false",
    "final",
    "finally",
    "float",
    "for",
    "function",
    "goto",
    "if",
    "implements",
    "import",
    "in",
    "instanceof",
    "int",
    "interface",
    "let",
    "long",
    "native",
    "new",
    "null",
    "package",
    "private",
    "protected",
    "public",
    "return",
    "short",
    "static",
    "super",
    "switch",
    "synchronized",
    "this",
    "throw",
    "throws",
    "transient",
    "true",
    "try",
    "typeof",
    "var",
    "void",
    "volatile",
    "while",
    "with",
    "yield",
];

/// Rename a source identifier away from any JS reserved word (`class` →
/// `class$`). All other names pass through unchanged.
pub fn js_ident(name: &str) -> String {
    if JS_RESERVED.contains(&name) {
        format!("{name}$")
    } else {
        name.to_string()
    }
}

/// The dictionary name for an `(trait, head)` instance: `Trait_Head`.
pub fn dict_name(trait_name: &str, head_name: &str) -> String {
    format!("{trait_name}_{head_name}")
}

/// Encode a decoded string as a double-quoted JS string literal.
pub fn js_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            // NUL as `\x00`, never `\0`: a bare `\0` immediately before an ASCII
            // digit (`"x\0" ++ "9"`) would read as an illegal strict-mode octal
            // escape and reject the whole module. `\x00` is unambiguous.
            '\0' => out.push_str("\\x00"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Escape a decoded literal run for placement inside a JS **template literal**
/// (backtick string): backslash, backtick, and `${` must be escaped; newlines
/// and other characters may sit literally.
pub fn template_run(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => out.push_str("\\\\"),
            '`' => out.push_str("\\`"),
            '$' if chars.peek() == Some(&'{') => out.push_str("\\$"),
            c => out.push(c),
        }
    }
    out
}

/// Decode DevType string escapes in a raw run (mirrors the checker's
/// `decode_escapes`); used for interpolation text segments.
pub fn decode_escapes(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some('"') => out.push('"'),
            Some('\'') => out.push('\''),
            Some('0') => out.push('\0'),
            Some('$') => out.push('$'),
            Some('u') => {
                if chars.peek() == Some(&'{') {
                    chars.next();
                    let mut hex = String::new();
                    for h in chars.by_ref() {
                        if h == '}' {
                            break;
                        }
                        hex.push(h);
                    }
                    if let Ok(n) = u32::from_str_radix(&hex, 16) {
                        if let Some(ch) = char::from_u32(n) {
                            out.push(ch);
                        }
                    }
                }
            }
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

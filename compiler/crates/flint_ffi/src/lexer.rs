//! A hand-written, shape-only tokenizer for ES modules.
//!
//! This is deliberately NOT a full JavaScript lexer: it tokenizes just enough
//! to let [`crate::scan`] walk the *top-level statement shape* of a companion
//! file and skip function/class bodies with balanced-bracket scanning. It does
//! not build an AST, evaluate anything, or validate deep expression grammar.
//!
//! What it does handle so the statement walker never loses sync:
//! - line (`//`) and block (`/* */`) comments (skipped, not emitted);
//! - single/double-quoted strings and template literals, including nested
//!   `${ ... }` interpolations (which may themselves contain templates/strings
//!   and braces) — emitted as one [`Tok::Template`] token;
//! - regex literals, disambiguated from division by the previous significant
//!   token (the standard heuristic);
//! - numbers, identifiers, and the punctuators the walker branches on.
//!
//! Known limitations are documented on [`crate::scan`].

/// A lexical token. Comments and whitespace are not emitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Token {
    pub kind: Tok,
    /// Byte offset of the first byte of the token.
    pub start: u32,
    /// Byte offset one past the last byte of the token.
    pub end: u32,
}

/// The kind of a [`Token`]. Text for identifiers/strings is recovered from the
/// source via the token's byte span.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tok {
    /// An identifier or a reserved word (distinguished by the scanner via text).
    Ident,
    /// A `'`/`"` string literal.
    Str,
    /// A `` ` `` template literal (whole thing, interpolations included).
    Template,
    /// A numeric literal.
    Num,
    /// A `/.../flags` regex literal.
    Regex,
    /// One of the structural punctuators the walker branches on.
    Punct(Punct),
}

/// Structural punctuators. Everything the walker does not specifically model
/// (arithmetic, comparison, bitwise, `?`, `!`, `&&`, `||`, …) collapses into
/// [`Punct::Op`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Punct {
    LBrace,
    RBrace,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Semi,
    Comma,
    Dot,
    /// `=>`
    Arrow,
    /// `...`
    Spread,
    /// a single `=` (assignment / initializer), never `==`/`===`/`=>`.
    Eq,
    Colon,
    /// Any other operator glyph or glyph run (`+`, `-`, `*`, `/`, `?`, `!`,
    /// `&&`, `||`, `??`, `==`, `<`, `>`, `~`, `^`, `%`, …).
    Op,
}

/// Tokenize `src` into a flat token vector. Never fails: malformed input still
/// yields a best-effort token stream (the scanner reports structural problems).
pub fn tokenize(src: &str) -> Vec<Token> {
    let b = src.as_bytes();
    let n = b.len();
    let mut i = 0usize;
    let mut out: Vec<Token> = Vec::new();
    // The previous *significant* token kind/glyph, used to decide whether a `/`
    // begins a regex or is a division operator.
    let mut prev: Option<Token> = None;

    while i < n {
        let c = b[i];
        // Whitespace.
        if c == b' ' || c == b'\t' || c == b'\r' || c == b'\n' || c == 0x0c || c == 0x0b {
            i += 1;
            continue;
        }
        // Comments.
        if c == b'/' && i + 1 < n && b[i + 1] == b'/' {
            i += 2;
            while i < n && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if c == b'/' && i + 1 < n && b[i + 1] == b'*' {
            i += 2;
            while i + 1 < n && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(n);
            continue;
        }
        let start = i;
        // Strings.
        if c == b'"' || c == b'\'' {
            i = scan_string(b, i, c);
            push(&mut out, &mut prev, Tok::Str, start, i);
            continue;
        }
        // Template literal.
        if c == b'`' {
            i = scan_template(b, i);
            push(&mut out, &mut prev, Tok::Template, start, i);
            continue;
        }
        // Numbers (including `.5` handled below via digit lookahead).
        if c.is_ascii_digit() || (c == b'.' && i + 1 < n && b[i + 1].is_ascii_digit()) {
            i = scan_number(b, i);
            push(&mut out, &mut prev, Tok::Num, start, i);
            continue;
        }
        // Identifiers / keywords. JS identifiers may start with `$` or `_`; we
        // also accept any non-ASCII byte (UTF-8 identifier continuation) so
        // unicode identifiers do not desync the stream.
        if is_ident_start(c) {
            i += 1;
            while i < n && is_ident_part(b[i]) {
                i += 1;
            }
            push(&mut out, &mut prev, Tok::Ident, start, i);
            continue;
        }
        // Regex vs division.
        if c == b'/' && regex_allowed(prev, src) {
            if let Some(end) = scan_regex(b, i) {
                push(&mut out, &mut prev, Tok::Regex, start, end);
                i = end;
                continue;
            }
        }
        // Punctuators.
        let (p, len) = scan_punct(b, i);
        push(&mut out, &mut prev, Tok::Punct(p), start, start + len);
        i += len;
    }
    out
}

fn push(out: &mut Vec<Token>, prev: &mut Option<Token>, kind: Tok, start: usize, end: usize) {
    let t = Token {
        kind,
        start: start as u32,
        end: end as u32,
    };
    out.push(t);
    *prev = Some(t);
}

fn is_ident_start(c: u8) -> bool {
    c.is_ascii_alphabetic() || c == b'_' || c == b'$' || c >= 0x80
}

fn is_ident_part(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c == b'$' || c >= 0x80
}

fn scan_string(b: &[u8], mut i: usize, quote: u8) -> usize {
    let n = b.len();
    i += 1; // opening quote
    while i < n {
        let c = b[i];
        if c == b'\\' {
            i += 2;
            continue;
        }
        if c == quote {
            return i + 1;
        }
        if c == b'\n' {
            // Unterminated string; stop at the newline to avoid eating the file.
            return i;
        }
        i += 1;
    }
    n
}

/// Scan a template literal starting at the backtick, handling `${ ... }`
/// interpolations with brace balancing and nested strings/templates.
fn scan_template(b: &[u8], mut i: usize) -> usize {
    let n = b.len();
    i += 1; // opening backtick
    while i < n {
        let c = b[i];
        if c == b'\\' {
            i += 2;
            continue;
        }
        if c == b'`' {
            return i + 1;
        }
        if c == b'$' && i + 1 < n && b[i + 1] == b'{' {
            // Interpolation: scan a balanced `{ ... }`, recursing into nested
            // templates and strings.
            i += 2;
            let mut depth = 1usize;
            while i < n && depth > 0 {
                let d = b[i];
                match d {
                    b'{' => {
                        depth += 1;
                        i += 1;
                    }
                    b'}' => {
                        depth -= 1;
                        i += 1;
                    }
                    b'`' => i = scan_template(b, i),
                    b'"' | b'\'' => i = scan_string(b, i, d),
                    b'\\' => i += 2,
                    _ => i += 1,
                }
            }
            continue;
        }
        i += 1;
    }
    n
}

fn scan_number(b: &[u8], mut i: usize) -> usize {
    let n = b.len();
    // Hex/oct/bin prefixes and ordinary decimals + exponents + BigInt `n`.
    while i < n {
        let c = b[i];
        if c.is_ascii_alphanumeric() || c == b'.' || c == b'_' {
            i += 1;
        } else if (c == b'+' || c == b'-') && i > 0 && (b[i - 1] | 0x20) == b'e' {
            // exponent sign
            i += 1;
        } else {
            break;
        }
    }
    i
}

/// Scan a regex literal starting at `/`. Returns the end offset, or `None` if
/// it does not look like a well-formed regex (then the caller treats `/` as an
/// operator). Handles character classes `[ ... ]` (where `/` is literal).
fn scan_regex(b: &[u8], mut i: usize) -> Option<usize> {
    let n = b.len();
    i += 1; // opening slash
    let mut in_class = false;
    while i < n {
        let c = b[i];
        match c {
            b'\\' => {
                i += 2;
                continue;
            }
            b'\n' => return None,
            b'[' => in_class = true,
            b']' => in_class = false,
            b'/' if !in_class => {
                i += 1;
                // flags
                while i < n && is_ident_part(b[i]) {
                    i += 1;
                }
                return Some(i);
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Decide whether a `/` at the current position begins a regex, based on the
/// previous significant token. The standard rule: a regex may appear where an
/// expression may begin — i.e. NOT right after a value-producing token
/// (identifier that is not a keyword, number, string, template, `)`, `]`, `}`).
fn regex_allowed(prev: Option<Token>, src: &str) -> bool {
    let Some(t) = prev else {
        return true;
    };
    match t.kind {
        Tok::Num | Tok::Str | Tok::Template | Tok::Regex => false,
        Tok::Ident => {
            let text = &src[t.start as usize..t.end as usize];
            // After a keyword like `return`/`typeof`/`case`/`in`/`do`/`else`
            // etc. a `/` starts a regex; after an ordinary identifier it is
            // division. Treat a conservative keyword set as expression-prefix.
            matches!(
                text,
                "return"
                    | "typeof"
                    | "instanceof"
                    | "in"
                    | "of"
                    | "new"
                    | "delete"
                    | "void"
                    | "do"
                    | "else"
                    | "yield"
                    | "await"
                    | "case"
                    | "throw"
            )
        }
        Tok::Punct(p) => !matches!(p, Punct::RParen | Punct::RBracket | Punct::RBrace),
    }
}

fn scan_punct(b: &[u8], i: usize) -> (Punct, usize) {
    let n = b.len();
    let c = b[i];
    let two = |x: u8| i + 1 < n && b[i + 1] == x;
    match c {
        b'{' => (Punct::LBrace, 1),
        b'}' => (Punct::RBrace, 1),
        b'(' => (Punct::LParen, 1),
        b')' => (Punct::RParen, 1),
        b'[' => (Punct::LBracket, 1),
        b']' => (Punct::RBracket, 1),
        b';' => (Punct::Semi, 1),
        b',' => (Punct::Comma, 1),
        b':' => (Punct::Colon, 1),
        b'.' => {
            if two(b'.') && i + 2 < n && b[i + 2] == b'.' {
                (Punct::Spread, 3)
            } else {
                (Punct::Dot, 1)
            }
        }
        b'=' => {
            if two(b'>') {
                (Punct::Arrow, 2)
            } else if two(b'=') {
                // == or ===
                if i + 2 < n && b[i + 2] == b'=' {
                    (Punct::Op, 3)
                } else {
                    (Punct::Op, 2)
                }
            } else {
                (Punct::Eq, 1)
            }
        }
        // Multi-char operator runs: consume a maximal run of operator glyphs so
        // `===`, `&&`, `??`, `?.`, `**`, `>>>` etc. become one `Op` token and do
        // not confuse the walker.
        _ => {
            let mut len = 1;
            while i + len < n && is_op_glyph(b[i + len]) {
                len += 1;
            }
            (Punct::Op, len)
        }
    }
}

fn is_op_glyph(c: u8) -> bool {
    matches!(
        c,
        b'+' | b'-'
            | b'*'
            | b'/'
            | b'%'
            | b'<'
            | b'>'
            | b'&'
            | b'|'
            | b'^'
            | b'~'
            | b'!'
            | b'?'
            | b'='
    )
}

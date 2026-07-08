//! Table-driven, negative, and property tests for the Flint lexer.

use flint_base::{FileId, Interner};
use flint_syntax::{lex, Token, TokenFlags, TokenKind};

const F: FileId = FileId(0);

/// Lex `src`, asserting no diagnostics, and return the tokens.
fn lex_ok(src: &str) -> Vec<Token> {
    let interner = Interner::new();
    let (tokens, diags) = lex(F, src, &interner);
    assert!(
        diags.is_empty(),
        "expected no diagnostics for {src:?}, got: {:?}",
        diags.iter().map(|d| &d.message).collect::<Vec<_>>()
    );
    tokens
}

/// The kinds of the non-Eof tokens.
fn kinds(src: &str) -> Vec<TokenKind> {
    let mut t = lex_ok(src);
    let eof = t.pop().unwrap();
    assert_eq!(eof.kind, TokenKind::Eof);
    t.into_iter().map(|tok| tok.kind).collect()
}

/// The text slices of the non-Eof tokens.
fn texts(src: &str) -> Vec<&str> {
    let interner = Interner::new();
    let (tokens, _) = lex(F, src, &interner);
    tokens
        .iter()
        .filter(|t| t.kind != TokenKind::Eof)
        .map(|t| &src[t.span.start as usize..t.span.end as usize])
        .collect()
}

// ---- OpSym maximal-munch boundaries -------------------------------------

#[test]
fn op_boundaries() {
    // (source, expected kinds)
    let cases: &[(&str, &[TokenKind])] = &[
        ("|>", &[TokenKind::OpSym]),
        ("|", &[TokenKind::Pipe]),
        ("<-", &[TokenKind::LArrow]),
        ("<", &[TokenKind::Lt]),
        ("<=", &[TokenKind::Le]),
        ("<>", &[TokenKind::OpSym]),
        ("..", &[TokenKind::DotDot]),
        (".", &[TokenKind::Dot]),
        // `...` is the hole-marker structural token (revision 2026-07-08).
        ("...", &[TokenKind::DotDotDot]),
        ("++", &[TokenKind::PlusPlus]),
        ("+", &[TokenKind::Plus]),
        ("+++", &[TokenKind::OpSym]),
        ("??", &[TokenKind::OpSym]),
        ("?", &[TokenKind::Question]),
        ("=>", &[TokenKind::FatArrow]),
        ("=", &[TokenKind::Eq]),
        ("==", &[TokenKind::EqEq]),
        ("!=", &[TokenKind::NotEq]),
        ("!", &[TokenKind::Bang]),
        ("->", &[TokenKind::Arrow]),
        (">=", &[TokenKind::Ge]),
        (">", &[TokenKind::Gt]),
        ("|>>", &[TokenKind::OpSym]),
        ("<|>", &[TokenKind::OpSym]),
        (">>=", &[TokenKind::OpSym]),
        // `:` is not an OpChar: `::` and `:` are their own punctuation.
        ("::", &[TokenKind::ColonColon]),
        (":", &[TokenKind::Colon]),
        (":::", &[TokenKind::ColonColon, TokenKind::Colon]),
        // adjacency: `a|>b` munches `|>` greedily.
        (
            "a|>b",
            &[TokenKind::Ident, TokenKind::OpSym, TokenKind::Ident],
        ),
        // `x<-y` is do-bind between idents.
        (
            "x<-y",
            &[TokenKind::Ident, TokenKind::LArrow, TokenKind::Ident],
        ),
    ];
    for (src, expected) in cases {
        assert_eq!(&kinds(src), expected, "for source {src:?}");
    }
}

// ---- OpSym munch vs comments (COMMENTS WIN) ------------------------------

#[test]
fn op_munch_stops_before_comment() {
    // `//` and `/*` begin a comment even mid-OpChar-run: the munch stops before
    // them. A lone `/` inside a run (`+/-`) stays part of the OpSym.
    let cases: &[(&str, &[TokenKind])] = &[
        // `a+//x`: Ident, Plus, then the line comment is skipped.
        ("a+//x", &[TokenKind::Ident, TokenKind::Plus]),
        // `a+/*x*/b`: Ident, Plus, (block comment skipped), Ident.
        (
            "a+/*x*/b",
            &[TokenKind::Ident, TokenKind::Plus, TokenKind::Ident],
        ),
        // `+/-` is a single OpSym: only `//` / `/*` stop the munch, not `+/`.
        ("+/-", &[TokenKind::OpSym]),
        // `a-//`: Ident, Minus, then an empty line comment is skipped.
        ("a-//", &[TokenKind::Ident, TokenKind::Minus]),
        // `*/` outside a comment: both are OpChars, run != structural → OpSym.
        ("*/", &[TokenKind::OpSym]),
    ];
    for (src, expected) in cases {
        assert_eq!(&kinds(src), expected, "for source {src:?}");
    }
    // Confirm the OpSym texts are exactly the munched runs.
    assert_eq!(texts("+/-"), &["+/-"]);
    assert_eq!(texts("*/"), &["*/"]);
    // `a+//x`: the `+` is a lone Plus, not `+/` or `+//`.
    assert_eq!(texts("a+//x"), &["a", "+"]);
}

// ---- keyword vs ident boundaries ----------------------------------------

#[test]
fn keyword_vs_ident() {
    assert_eq!(kinds("do"), &[TokenKind::Do]);
    assert_eq!(kinds("doX"), &[TokenKind::Ident]);
    assert_eq!(kinds("done"), &[TokenKind::Ident]);
    assert_eq!(kinds("if"), &[TokenKind::If]);
    assert_eq!(kinds("iff"), &[TokenKind::Ident]);
    // contextual keywords lex as Ident.
    assert_eq!(kinds("from"), &[TokenKind::Ident]);
    assert_eq!(kinds("with"), &[TokenKind::Ident]);
    // `catch` is reserved (revision 2026-07-08, TryCatchExpr).
    assert_eq!(kinds("catch"), &[TokenKind::Catch]);
    assert_eq!(kinds("catchAll"), &[TokenKind::Ident]);
    // all 33 reserved keywords.
    let kw = "module import as type enum trait impl function foreign async \
             throws try catch let return for in if else match do await derive and \
             or not true false pure export infixl infixr infix";
    for k in kinds(kw) {
        assert!(
            k != TokenKind::Ident && k != TokenKind::Upper,
            "keyword lexed as identifier: {k:?}"
        );
    }
    assert_eq!(kinds(kw).len(), 33, "expected 33 keyword tokens");
}

#[test]
fn ident_vs_upper() {
    assert_eq!(kinds("foo"), &[TokenKind::Ident]);
    assert_eq!(kinds("Foo"), &[TokenKind::Upper]);
    assert_eq!(kinds("_x"), &[TokenKind::Ident]);
    assert_eq!(kinds("_tmp"), &[TokenKind::Ident]);
    assert_eq!(kinds("x_1"), &[TokenKind::Ident]);
    assert_eq!(kinds("A1_b"), &[TokenKind::Upper]);
    // unicode identifiers.
    assert_eq!(kinds("café"), &[TokenKind::Ident]);
    assert_eq!(kinds("Δx"), &[TokenKind::Upper]);
    assert_eq!(kinds("naïve"), &[TokenKind::Ident]);
}

// ---- wildcard underscore ------------------------------------------------

#[test]
fn lone_underscore_is_wildcard() {
    // A lone `_` is the wildcard token, not an Ident.
    assert_eq!(kinds("_"), &[TokenKind::Underscore]);
    // Underscore-led names remain Idents.
    assert_eq!(kinds("_x"), &[TokenKind::Ident]);
    assert_eq!(kinds("_tmp"), &[TokenKind::Ident]);
    assert_eq!(kinds("__"), &[TokenKind::Ident]);
    // In context: `|_, x|` lambda params — wildcard, comma, ident.
    assert_eq!(
        kinds("|_, x|"),
        &[
            TokenKind::Pipe,
            TokenKind::Underscore,
            TokenKind::Comma,
            TokenKind::Ident,
            TokenKind::Pipe,
        ]
    );
    // The wildcard carries no interned symbol.
    let interner = Interner::new();
    let (tokens, _) = lex(F, "_", &interner);
    assert_eq!(tokens[0].kind, TokenKind::Underscore);
    assert!(tokens[0].sym.is_none());
}

// ---- number & int literal edges -----------------------------------------

#[test]
fn number_literals() {
    assert_eq!(kinds("0"), &[TokenKind::IntLit]);
    assert_eq!(kinds("42"), &[TokenKind::IntLit]);
    assert_eq!(kinds("1.5"), &[TokenKind::NumberLit]);
    assert_eq!(kinds("3.14159"), &[TokenKind::NumberLit]);
    assert_eq!(kinds("1.5e3"), &[TokenKind::NumberLit]);
    assert_eq!(kinds("1.5e+3"), &[TokenKind::NumberLit]);
    assert_eq!(kinds("1.5E-10"), &[TokenKind::NumberLit]);
    assert_eq!(texts("1.5e+3"), &["1.5e+3"]);
    // `1.` is IntLit then Dot (NumberLit needs digits on both sides).
    assert_eq!(kinds("1."), &[TokenKind::IntLit, TokenKind::Dot]);
    assert_eq!(texts("1."), &["1", "."]);
    // `.5` is Dot then IntLit.
    assert_eq!(kinds(".5"), &[TokenKind::Dot, TokenKind::IntLit]);
    // `1.5e` with no exponent digits: number stops before `e`, `e` is an ident.
    assert_eq!(kinds("1.5e"), &[TokenKind::NumberLit, TokenKind::Ident]);
    assert_eq!(texts("1.5e"), &["1.5", "e"]);
    // integer with `e` is NOT a NumberLit (needs fraction); `2e3` = Int then id.
    assert_eq!(kinds("2e3"), &[TokenKind::IntLit, TokenKind::Ident]);
    // `1..2` — the `..` must win over consuming a fraction.
    assert_eq!(
        kinds("1..2"),
        &[TokenKind::IntLit, TokenKind::DotDot, TokenKind::IntLit]
    );
}

// ---- char literals ------------------------------------------------------

#[test]
fn char_literals() {
    assert_eq!(kinds("'a'"), &[TokenKind::CharLit]);
    assert_eq!(kinds("'\\n'"), &[TokenKind::CharLit]);
    assert_eq!(kinds("'\\\\'"), &[TokenKind::CharLit]);
    assert_eq!(kinds("'\\u{1F600}'"), &[TokenKind::CharLit]);
    assert_eq!(kinds("'λ'"), &[TokenKind::CharLit]);
    assert_eq!(kinds("'\\''"), &[TokenKind::CharLit]);
}

// ---- strings & interpolation --------------------------------------------

#[test]
fn plain_string() {
    assert_eq!(kinds(r#""abc""#), &[TokenKind::StrLit]);
    assert_eq!(kinds(r#""""#), &[TokenKind::StrLit]);
    assert_eq!(kinds(r#""a\n\t\"b""#), &[TokenKind::StrLit]);
    assert_eq!(kinds(r#""\u{263A}""#), &[TokenKind::StrLit]);
}

#[test]
fn backtick_template_plain() {
    // A backtick template with no interpolation is one `TemplateStr` token,
    // delimiters included (revision 2026-07-08).
    assert_eq!(kinds("`abc`"), &[TokenKind::TemplateStr]);
    assert_eq!(kinds("``"), &[TokenKind::TemplateStr]);
    // Template escapes include the backtick and `$`; plain `"` needs no escape.
    assert_eq!(kinds(r#"`a\n\`\$\u{263A}"`"#), &[TokenKind::TemplateStr]);
    assert_eq!(texts("`abc`"), &["`abc`"]);
}

#[test]
fn backtick_template_interpolation() {
    // `a ${x} b` -> Begin id End, delimiter-inclusive.
    let src = "`a ${x} b`";
    assert_eq!(
        kinds(src),
        &[
            TokenKind::TemplateBegin,
            TokenKind::Ident,
            TokenKind::TemplateEnd,
        ]
    );
    assert_eq!(texts(src), &["`a ${", "x", "} b`"]);
}

#[test]
fn backtick_template_multi_interpolation() {
    // `a ${x} ${y} z` -> Begin id Mid id End.
    let src = "`a ${x} ${y} z`";
    assert_eq!(
        kinds(src),
        &[
            TokenKind::TemplateBegin,
            TokenKind::Ident,
            TokenKind::TemplateMid,
            TokenKind::Ident,
            TokenKind::TemplateEnd,
        ]
    );
    assert_eq!(texts(src), &["`a ${", "x", "} ${", "y", "} z`"]);
}

#[test]
fn backtick_template_escaped_dollar_suppresses_interp() {
    // `\$` suppresses interpolation: no `${` scan, so the whole thing is one
    // `TemplateStr` token.
    let src = r#"`a \${x} b`"#;
    assert_eq!(kinds(src), &[TokenKind::TemplateStr]);
}

#[test]
fn interpolation_simple() {
    // "a ${x} b"
    let src = r#""a ${x} b""#;
    assert_eq!(
        kinds(src),
        &[TokenKind::StrBegin, TokenKind::Ident, TokenKind::StrEnd,]
    );
    // Spans are delimiter-inclusive: StrBegin covers `"a ${`, StrEnd covers `} b"`.
    assert_eq!(texts(src), &["\"a ${", "x", "} b\""]);
}

#[test]
fn interpolation_multi() {
    // "a ${x} ${y} z"  -> Begin id Mid id End
    let src = r#""a ${x} ${y} z""#;
    assert_eq!(
        kinds(src),
        &[
            TokenKind::StrBegin,
            TokenKind::Ident,
            TokenKind::StrMid,
            TokenKind::Ident,
            TokenKind::StrEnd,
        ]
    );
}

#[test]
fn interpolation_with_call_and_braces() {
    // "${f(a) + g}" plus a record `${ {x} }` shows brace-depth counting.
    let src = r#""v=${f(a)}""#;
    assert_eq!(
        kinds(src),
        &[
            TokenKind::StrBegin,
            TokenKind::Ident,
            TokenKind::LParen,
            TokenKind::Ident,
            TokenKind::RParen,
            TokenKind::StrEnd,
        ]
    );
    // `${` with a nested brace block inside the interpolation.
    let src2 = r#""${ {a} }""#;
    assert_eq!(
        kinds(src2),
        &[
            TokenKind::StrBegin,
            TokenKind::LBrace,
            TokenKind::Ident,
            TokenKind::RBrace,
            TokenKind::StrEnd,
        ]
    );
}

#[test]
fn interpolation_nested_string() {
    // A string inside an interpolation inside a string.
    // "a ${ "b ${c} d" } e"
    let src = r#""a ${ "b ${c} d" } e""#;
    assert_eq!(
        kinds(src),
        &[
            TokenKind::StrBegin, // "a $
            TokenKind::StrBegin, // "b $
            TokenKind::Ident,    // c
            TokenKind::StrEnd,   // } d"
            TokenKind::StrEnd,   // } e"
        ]
    );
}

#[test]
fn interpolation_spans_are_delimiter_inclusive() {
    // StrBegin covers the opening `"` through `${`; StrMid covers `}` through
    // the next `${`; StrEnd covers the last `}` through the closing `"`.
    let src = r#""a ${x} ${y} z""#;
    assert_eq!(texts(src), &["\"a ${", "x", "} ${", "y", "} z\""]);
}

#[test]
fn interpolation_strmid_is_non_zero_width() {
    // `"${a}${b}"`: with delimiter-inclusive spans the StrMid covers `}${`, so
    // it is NOT zero-width (it spans three bytes).
    let src = r#""${a}${b}""#;
    assert_eq!(
        kinds(src),
        &[
            TokenKind::StrBegin,
            TokenKind::Ident,
            TokenKind::StrMid,
            TokenKind::Ident,
            TokenKind::StrEnd,
        ]
    );
    assert_eq!(texts(src), &["\"${", "a", "}${", "b", "}\""]);
    // Assert the StrMid token really has positive width.
    let toks = lex_ok(src);
    let mid = toks
        .iter()
        .find(|t| t.kind == TokenKind::StrMid)
        .expect("StrMid present");
    assert!(
        mid.span.end > mid.span.start,
        "StrMid must be non-zero-width, got {:?}",
        mid.span
    );
}

#[test]
fn interp_close_brace_clears_newline_flags() {
    // A newline INSIDE an interpolation must not leak a statement break onto the
    // resumed string piece: `"${x\n}tail"` — the StrEnd (`}tail"`) has neither
    // NEWLINE_BEFORE nor STARTS_LINE.
    let t = lex_ok("\"${x\n}tail\"");
    let end = t
        .iter()
        .find(|t| t.kind == TokenKind::StrEnd)
        .expect("StrEnd present");
    assert!(
        !end.newline_before(),
        "StrEnd should not carry NEWLINE_BEFORE"
    );
    assert!(!end.starts_line(), "StrEnd should not carry STARTS_LINE");
}

#[test]
fn eof_inside_interpolation_is_diagnosed() {
    // EOF while an interpolation (and its enclosing string) is still open must
    // produce at least one unterminated-string diagnostic and an Error token.
    for src in ["\"abc${", "\"${x", "\"${\"${"] {
        let interner = Interner::new();
        let (tokens, diags) = lex(F, src, &interner);
        assert!(
            !diags.is_empty(),
            "expected a diagnostic for open interpolation {src:?}"
        );
        assert!(
            diags
                .iter()
                .any(|d| d.message.contains("unterminated string")),
            "expected unterminated-string message for {src:?}, got {:?}",
            diags.iter().map(|d| &d.message).collect::<Vec<_>>()
        );
        assert!(
            tokens.iter().any(|t| t.kind == TokenKind::Error),
            "expected an Error token for {src:?}"
        );
        // Never panics and still terminates with exactly one Eof.
        assert_eq!(tokens.last().unwrap().kind, TokenKind::Eof);
    }
    // A bare `"${ (` (open paren too) is also diagnosed, not silently accepted.
    assert!(!lex_err("\"${ (").is_empty());
}

// ---- comments -----------------------------------------------------------

#[test]
fn line_comment() {
    assert_eq!(
        kinds("a // comment\nb"),
        &[TokenKind::Ident, TokenKind::Ident]
    );
    assert_eq!(kinds("// whole line\n"), &[] as &[TokenKind]);
}

#[test]
fn nested_block_comment() {
    assert_eq!(
        kinds("a /* x /* y */ z */ b"),
        &[TokenKind::Ident, TokenKind::Ident]
    );
    assert_eq!(kinds("/* /* /* */ */ */"), &[] as &[TokenKind]);
    // comment between tokens with no newline: no NEWLINE_BEFORE.
    let t = lex_ok("a /* c */ b");
    assert!(!t[1].newline_before());
}

// ---- newline flags ------------------------------------------------------

#[test]
fn newline_flags() {
    let t = lex_ok("a\nb c");
    // a: first token, starts line, no newline-before.
    assert!(t[0].starts_line());
    assert!(!t[0].newline_before());
    // b: after newline, starts line, newline-before.
    assert!(t[1].starts_line());
    assert!(t[1].newline_before());
    // c: same line as b, neither.
    assert!(!t[2].starts_line());
    assert!(!t[2].newline_before());
}

#[test]
fn newline_flags_crlf() {
    let t = lex_ok("a\r\nb");
    assert!(t[1].newline_before());
    assert!(t[1].starts_line());
}

#[test]
fn newline_after_comment() {
    // A newline consumed while skipping a line comment still flags the next.
    let t = lex_ok("a // c\nb");
    assert!(t[1].newline_before());
    assert!(t[1].starts_line());
    // A newline inside a block comment flags the following token too.
    let t2 = lex_ok("a /* line1\nline2 */ b");
    assert!(t2[1].newline_before());
}

// ---- negative tests -----------------------------------------------------

fn lex_err(src: &str) -> Vec<flint_base::Diagnostic> {
    let interner = Interner::new();
    let (_, diags) = lex(F, src, &interner);
    diags
}

#[test]
fn unterminated_string() {
    let d = lex_err(r#""abc"#);
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].code, flint_base::ErrCode::Parse);
    assert!(d[0].message.contains("unterminated string"));
    // span is within bounds.
    assert!(d[0].primary.end as usize <= r#""abc"#.len());
}

#[test]
fn unterminated_block_comment() {
    let d = lex_err("/* never ends");
    assert_eq!(d.len(), 1);
    assert!(d[0].message.contains("unterminated block comment"));
}

#[test]
fn unterminated_char() {
    let d = lex_err("'a");
    assert_eq!(d.len(), 1);
    assert!(d[0].message.contains("unterminated character"));
}

#[test]
fn bad_escape() {
    let d = lex_err(r#""a\qb""#);
    assert_eq!(d.len(), 1);
    assert!(d[0].message.contains("unknown escape"), "{}", d[0].message);
}

#[test]
fn bad_unicode_escape() {
    // no braces
    assert!(!lex_err(r#""\u12""#).is_empty());
    // too many digits
    assert!(!lex_err(r#""\u{1234567}""#).is_empty());
    // not a scalar (surrogate)
    assert!(!lex_err(r#""\u{D800}""#).is_empty());
    // empty
    assert!(!lex_err(r#""\u{}""#).is_empty());
}

#[test]
fn invalid_char_recovers() {
    // A stray control char produces an Error token + diagnostic, then continues.
    let interner = Interner::new();
    let (tokens, diags) = lex(F, "a \u{0007} b", &interner);
    assert_eq!(diags.len(), 1);
    assert!(diags[0].message.contains("invalid character"));
    // We still see both idents around the error.
    let ids = tokens.iter().filter(|t| t.kind == TokenKind::Ident).count();
    assert_eq!(ids, 2);
    assert!(tokens.iter().any(|t| t.kind == TokenKind::Error));
}

// ---- flags/sym invariants -----------------------------------------------

#[test]
fn idents_carry_symbols() {
    let interner = Interner::new();
    let (tokens, _) = lex(F, "foo Bar |> +", &interner);
    let by_kind = |k: TokenKind| tokens.iter().find(|t| t.kind == k).unwrap();
    assert!(by_kind(TokenKind::Ident).sym.is_some());
    assert!(by_kind(TokenKind::Upper).sym.is_some());
    assert!(by_kind(TokenKind::OpSym).sym.is_some());
    // structural op carries no symbol.
    assert!(by_kind(TokenKind::Plus).sym.is_none());
    // same text interns to the same symbol.
    let (t2, _) = lex(F, "foo foo", &interner);
    let syms: Vec<_> = t2
        .iter()
        .filter(|t| t.kind == TokenKind::Ident)
        .map(|t| t.sym.unwrap())
        .collect();
    assert_eq!(syms[0], syms[1]);
}

// ---- property / fuzz-ish test -------------------------------------------

/// A tiny LCG so the property test needs no `rand` dependency.
struct Lcg(u64);
impl Lcg {
    fn next_u32(&mut self) -> u32 {
        // Numerical Recipes constants.
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 32) as u32
    }
    fn byte(&mut self) -> u8 {
        (self.next_u32() & 0xff) as u8
    }
}

#[test]
fn fuzz_never_panics_and_spans_monotonic() {
    let interner = Interner::new();
    let mut rng = Lcg(0x1234_5678_9abc_def0);
    for _ in 0..10_000 {
        let len = (rng.next_u32() % 64) as usize;
        // Build a random byte string, then make it valid UTF-8 by lossy
        // conversion (the lexer's public API takes &str; we still stress it
        // with the full ASCII/punct range plus multi-byte via the conversion).
        let bytes: Vec<u8> = (0..len).map(|_| rng.byte()).collect();
        let s = String::from_utf8_lossy(&bytes);
        let (tokens, _diags) = lex(F, &s, &interner);

        // The lexer must always terminate with exactly one Eof.
        assert_eq!(tokens.last().unwrap().kind, TokenKind::Eof);

        let n = s.len() as u32;
        let mut prev_end = 0u32;
        for t in &tokens {
            // spans within bounds and well-formed
            assert!(t.span.start <= t.span.end, "span reversed on {s:?}");
            assert!(t.span.end <= n, "span past EOF on {s:?}: {:?}", t.span);
            // tokens tile the source in order, without overlap: each token
            // begins at or after the previous token's end (spans monotonic).
            assert!(
                t.span.start >= prev_end,
                "overlap/non-monotonic on {s:?}: {:?} after end {prev_end}",
                t.span
            );
            prev_end = t.span.end;
        }
    }
}

#[test]
fn fuzz_flag_bitset() {
    // sanity: NEWLINE_BEFORE and STARTS_LINE compose.
    let both = TokenFlags::NEWLINE_BEFORE | TokenFlags::STARTS_LINE;
    assert!(both.contains(TokenFlags::NEWLINE_BEFORE));
    assert!(both.contains(TokenFlags::STARTS_LINE));
    assert!(!TokenFlags::EMPTY.contains(TokenFlags::NEWLINE_BEFORE));
}

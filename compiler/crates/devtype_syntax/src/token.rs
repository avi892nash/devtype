//! The token model for the DevType lexer (M1).
//!
//! A [`Token`] is a [`TokenKind`] plus its source [`Span`] and a set of
//! [`TokenFlags`]. The lexer emits NO newline tokens; instead it records
//! newline significance on the *following* token via [`TokenFlags::NEWLINE_BEFORE`]
//! (set when one or more line terminators — or a comment containing/followed by
//! one — precede the token) and [`TokenFlags::STARTS_LINE`] (set when the token
//! is the first non-whitespace token on its physical line).
//!
//! Idents, Uppers, and OpSyms carry an interned [`Symbol`]; the parser (M2)
//! resolves it back to text through the same [`devtype_base::Interner`].

use devtype_base::{Span, Symbol};

/// The lexical category of a token.
///
/// This enum covers the entire DevType grammar's terminal vocabulary: the 33
/// reserved keywords, every structural/punctuation token, the literal forms,
/// identifiers, operator symbols, the wildcard [`TokenKind::Underscore`],
/// string-interpolation pieces, and the two sentinel kinds
/// ([`TokenKind::Error`] for recovery, [`TokenKind::Eof`] for the stream
/// terminator).
///
/// The contextual keywords `from` and `with` are intentionally NOT variants
/// here: per the grammar they are reserved only inside their own forms, so the
/// lexer emits them as plain [`TokenKind::Ident`] and the parser matches the
/// text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    // ---- Reserved keywords (33) ----------------------------------------
    Module,
    Import,
    As,
    Type,
    Enum,
    Trait,
    Impl,
    Function,
    Foreign,
    Async,
    Throws,
    Try,
    Catch,
    Let,
    Return,
    For,
    In,
    If,
    Else,
    Match,
    Do,
    Await,
    Derive,
    And,
    Or,
    Not,
    True,
    False,
    Pure,
    Export,
    Infixl,
    Infixr,
    Infix,

    // ---- Structural / punctuation tokens -------------------------------
    /// `=`
    Eq,
    /// `->`
    Arrow,
    /// `<-` (do-bind)
    LArrow,
    /// `=>` (match arm / lambda-ish)
    FatArrow,
    /// `..` (record spread / rest)
    DotDot,
    /// `...` (hole marker in a `FixityDecl` target)
    DotDotDot,
    /// `|` (lambda delimiter / row tail)
    Pipe,
    /// `?`
    Question,
    /// `!`
    Bang,
    /// `++`
    PlusPlus,
    /// `==`
    EqEq,
    /// `!=`
    NotEq,
    /// `<`
    Lt,
    /// `<=`
    Le,
    /// `>`
    Gt,
    /// `>=`
    Ge,
    /// `+`
    Plus,
    /// `-`
    Minus,
    /// `*`
    Star,
    /// `/`
    Slash,
    /// `%`
    Percent,
    /// `.`
    Dot,
    /// `:`
    Colon,
    /// `::`
    ColonColon,
    /// `(`
    LParen,
    /// `)`
    RParen,
    /// `{`
    LBrace,
    /// `}`
    RBrace,
    /// `[`
    LBracket,
    /// `]`
    RBracket,
    /// `,`
    Comma,

    // ---- Identifiers & operator symbols --------------------------------
    /// The wildcard `_` (a lone underscore). Per the grammar a lone `_` is the
    /// WILDCARD token (Pattern / LambdaParam / ImplArg / CtorHole), never an
    /// `Ident`; underscore-led names such as `_tmp` remain [`TokenKind::Ident`].
    /// Carries no symbol.
    Underscore,
    /// Lowercase-first identifier (grammar `Ident`). Carries an interned symbol.
    Ident,
    /// Uppercase-first identifier (grammar `Upper`). Carries an interned symbol.
    Upper,
    /// A user operator symbol (grammar `OpSym`): a maximal-munch run of OpChars
    /// that does NOT equal a reserved/structural token. Carries an interned
    /// symbol (e.g. `|>`, `??`, `<>`).
    OpSym,

    // ---- Literals ------------------------------------------------------
    /// Integer literal (grammar `IntLit`): `Digit+`.
    IntLit,
    /// Floating literal (grammar `NumberLit`): `Digit+ "." Digit+` with optional
    /// exponent. Note `1.` and `.5` are NOT NumberLit.
    NumberLit,
    /// Character literal (grammar `CharLit`): `'c'`.
    CharLit,
    /// A complete string literal with no interpolation, quote to quote: the
    /// whole `"abc"`.
    StrLit,
    /// The opening piece of an interpolated string. Its span is
    /// **delimiter-inclusive**: it runs from the opening `"` through the first
    /// `${` (both included) — the `"a ${` of `"a ${x} b"`.
    StrBegin,
    /// A middle piece of an interpolated string, between two interpolations.
    /// **Delimiter-inclusive**: from the closing `}` of the previous
    /// interpolation through the next `${` (both included) — the `}${` (or e.g.
    /// `} ${` when text separates them) of `"a ${x} ${y}"`. Because it always
    /// covers at least `}${`, a `StrMid` is never zero-width.
    StrMid,
    /// The final piece of an interpolated string. **Delimiter-inclusive**: from
    /// the last interpolation's closing `}` through the closing `"` (both
    /// included) — the `} b"` of `"a ${x} b"`.
    StrEnd,
    /// A complete backtick template literal with no interpolation, backtick to
    /// backtick: the whole `` `abc` `` (delimiters included).
    TemplateStr,
    /// The opening piece of an interpolated backtick template. **Delimiter-
    /// inclusive**: from the opening `` ` `` through the first `${` — the
    /// `` `a ${`` of `` `a ${x} b` ``.
    TemplateBegin,
    /// A middle piece of an interpolated backtick template. **Delimiter-
    /// inclusive**: the `}${` (or `} ${`) between two interpolations.
    TemplateMid,
    /// The final piece of an interpolated backtick template. **Delimiter-
    /// inclusive**: from the last interpolation's closing `}` through the
    /// closing `` ` `` — the `` } b` `` of `` `a ${x} b` ``.
    TemplateEnd,

    // ---- Sentinels -----------------------------------------------------
    /// A lexing error was recovered from at this span (a diagnostic was also
    /// emitted). Present so the token stream stays a faithful cover of the
    /// source for the parser.
    ///
    /// With delimiter-inclusive string spans (see [`TokenKind::StrBegin`] et
    /// al.), the string pieces plus their embedded expression tokens leave no
    /// gaps around the `${`/`}` delimiters, so the non-trivia tokens tile the
    /// source in order.
    Error,
    /// End of input. Always the last token; carries a zero-width span at the
    /// end of the file. [`TokenKind::Eof`] is normally the only zero-width kind;
    /// the sole exception is the recovery [`TokenKind::Error`] emitted at EOF
    /// when a string interpolation is left open (`"a ${x`) — its preceding
    /// interpolation-body tokens already tile the source, so the truncation
    /// marker collapses to zero width. Every other kind covers ≥ 1 source byte.
    Eof,
}

impl TokenKind {
    /// If `s` is a reserved keyword, the corresponding keyword kind; else `None`.
    ///
    /// The contextual keywords `from`/`with` are deliberately absent — they lex
    /// as [`TokenKind::Ident`].
    pub fn keyword(s: &str) -> Option<TokenKind> {
        Some(match s {
            "module" => TokenKind::Module,
            "import" => TokenKind::Import,
            "as" => TokenKind::As,
            "type" => TokenKind::Type,
            "enum" => TokenKind::Enum,
            "trait" => TokenKind::Trait,
            "impl" => TokenKind::Impl,
            "function" => TokenKind::Function,
            "foreign" => TokenKind::Foreign,
            "async" => TokenKind::Async,
            "throws" => TokenKind::Throws,
            "try" => TokenKind::Try,
            "catch" => TokenKind::Catch,
            "let" => TokenKind::Let,
            "return" => TokenKind::Return,
            "for" => TokenKind::For,
            "in" => TokenKind::In,
            "if" => TokenKind::If,
            "else" => TokenKind::Else,
            "match" => TokenKind::Match,
            "do" => TokenKind::Do,
            "await" => TokenKind::Await,
            "derive" => TokenKind::Derive,
            "and" => TokenKind::And,
            "or" => TokenKind::Or,
            "not" => TokenKind::Not,
            "true" => TokenKind::True,
            "false" => TokenKind::False,
            "pure" => TokenKind::Pure,
            "export" => TokenKind::Export,
            "infixl" => TokenKind::Infixl,
            "infixr" => TokenKind::Infixr,
            "infix" => TokenKind::Infix,
            _ => return None,
        })
    }

    /// A short, stable name for this kind, used by snapshot tests and debugging.
    pub fn name(self) -> &'static str {
        match self {
            TokenKind::Module => "Module",
            TokenKind::Import => "Import",
            TokenKind::As => "As",
            TokenKind::Type => "Type",
            TokenKind::Enum => "Enum",
            TokenKind::Trait => "Trait",
            TokenKind::Impl => "Impl",
            TokenKind::Function => "Function",
            TokenKind::Foreign => "Foreign",
            TokenKind::Async => "Async",
            TokenKind::Throws => "Throws",
            TokenKind::Try => "Try",
            TokenKind::Catch => "Catch",
            TokenKind::Let => "Let",
            TokenKind::Return => "Return",
            TokenKind::For => "For",
            TokenKind::In => "In",
            TokenKind::If => "If",
            TokenKind::Else => "Else",
            TokenKind::Match => "Match",
            TokenKind::Do => "Do",
            TokenKind::Await => "Await",
            TokenKind::Derive => "Derive",
            TokenKind::And => "And",
            TokenKind::Or => "Or",
            TokenKind::Not => "Not",
            TokenKind::True => "True",
            TokenKind::False => "False",
            TokenKind::Pure => "Pure",
            TokenKind::Export => "Export",
            TokenKind::Infixl => "Infixl",
            TokenKind::Infixr => "Infixr",
            TokenKind::Infix => "Infix",
            TokenKind::Eq => "Eq",
            TokenKind::Arrow => "Arrow",
            TokenKind::LArrow => "LArrow",
            TokenKind::FatArrow => "FatArrow",
            TokenKind::DotDot => "DotDot",
            TokenKind::DotDotDot => "DotDotDot",
            TokenKind::Pipe => "Pipe",
            TokenKind::Question => "Question",
            TokenKind::Bang => "Bang",
            TokenKind::PlusPlus => "PlusPlus",
            TokenKind::EqEq => "EqEq",
            TokenKind::NotEq => "NotEq",
            TokenKind::Lt => "Lt",
            TokenKind::Le => "Le",
            TokenKind::Gt => "Gt",
            TokenKind::Ge => "Ge",
            TokenKind::Plus => "Plus",
            TokenKind::Minus => "Minus",
            TokenKind::Star => "Star",
            TokenKind::Slash => "Slash",
            TokenKind::Percent => "Percent",
            TokenKind::Dot => "Dot",
            TokenKind::Colon => "Colon",
            TokenKind::ColonColon => "ColonColon",
            TokenKind::LParen => "LParen",
            TokenKind::RParen => "RParen",
            TokenKind::LBrace => "LBrace",
            TokenKind::RBrace => "RBrace",
            TokenKind::LBracket => "LBracket",
            TokenKind::RBracket => "RBracket",
            TokenKind::Comma => "Comma",
            TokenKind::Underscore => "Underscore",
            TokenKind::Ident => "Ident",
            TokenKind::Upper => "Upper",
            TokenKind::OpSym => "OpSym",
            TokenKind::IntLit => "IntLit",
            TokenKind::NumberLit => "NumberLit",
            TokenKind::CharLit => "CharLit",
            TokenKind::StrLit => "StrLit",
            TokenKind::StrBegin => "StrBegin",
            TokenKind::StrMid => "StrMid",
            TokenKind::StrEnd => "StrEnd",
            TokenKind::TemplateStr => "TemplateStr",
            TokenKind::TemplateBegin => "TemplateBegin",
            TokenKind::TemplateMid => "TemplateMid",
            TokenKind::TemplateEnd => "TemplateEnd",
            TokenKind::Error => "Error",
            TokenKind::Eof => "Eof",
        }
    }
}

/// Newline-significance flags attached to a token.
///
/// Represented as a `u8` bitset rather than an enum since a token can be both
/// preceded by a newline and the start of its line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TokenFlags(u8);

impl TokenFlags {
    /// One or more line terminators (directly, or inside/after skipped trivia)
    /// appeared between the previous token and this one.
    pub const NEWLINE_BEFORE: TokenFlags = TokenFlags(0b01);
    /// This token is the first non-whitespace token on its physical line.
    pub const STARTS_LINE: TokenFlags = TokenFlags(0b10);

    /// The empty flag set.
    pub const EMPTY: TokenFlags = TokenFlags(0);

    /// Whether every bit in `other` is set in `self`.
    pub fn contains(self, other: TokenFlags) -> bool {
        self.0 & other.0 == other.0
    }

    /// Set the bits in `other`.
    pub fn insert(&mut self, other: TokenFlags) {
        self.0 |= other.0;
    }
}

impl std::ops::BitOr for TokenFlags {
    type Output = TokenFlags;
    fn bitor(self, rhs: TokenFlags) -> TokenFlags {
        TokenFlags(self.0 | rhs.0)
    }
}

/// A single lexed token.
///
/// `sym` is `Some` only for [`TokenKind::Ident`], [`TokenKind::Upper`], and
/// [`TokenKind::OpSym`]; all other kinds carry `None` (their text, if any, is
/// recoverable from the span).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
    pub flags: TokenFlags,
    pub sym: Option<Symbol>,
}

impl Token {
    /// Whether a newline preceded this token.
    pub fn newline_before(&self) -> bool {
        self.flags.contains(TokenFlags::NEWLINE_BEFORE)
    }

    /// Whether this token starts its physical line.
    pub fn starts_line(&self) -> bool {
        self.flags.contains(TokenFlags::STARTS_LINE)
    }
}

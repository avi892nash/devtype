//! [`ErrCode`] — the single source of truth for every DevType diagnostic code.
//!
//! Each variant carries a doc-comment citing the spec file and section it comes
//! from, a [`ErrCode::code_str`] returning its stable string form (e.g.
//! `"E-FFI-MISSING"`), a [`ErrCode::severity`], and a [`ErrCode::spec_cited`]
//! flag distinguishing spec-assigned codes from documented compiler
//! extensions. Severity is authored per variant; a test checks it agrees with
//! the `E-`/`W-` prefix of the code string.

/// The severity of a diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

impl Severity {
    /// The lowercase word used in rendered output (`"error"` / `"warning"`).
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Error => "error",
            Severity::Warning => "warning",
        }
    }
}

/// Every diagnostic code the DevType compiler can emit.
///
/// This covers all spec-assigned codes plus documented compiler extensions as
/// of M0: it is harvested from `grammar/DevType.ebnf` and `docs/*.md` (see
/// per-variant citations). The two extensions ([`ErrCode::Parse`] and
/// [`ErrCode::MatchExhaust`]) are the only variants without a spec-assigned
/// code; every other variant returns `true` from [`ErrCode::spec_cited`].
/// Adding a new diagnostic to the compiler means adding a variant here first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum ErrCode {
    // ---- Generic / cross-cutting ----------------------------------------
    /// Generic parse failure (the parse-error family). Compiler-assigned code;
    /// the spec describes the grammar in `grammar/DevType.ebnf` but assigns no
    /// code to generic parse errors. Produced by `devtype_syntax`.
    Parse,
    /// A `match` is not exhaustive. Compiler-assigned code; the spec describes
    /// the rule (exhaustiveness is discussed in `docs/reference/syntax.md`) but
    /// assigns no code.
    MatchExhaust,
    /// A `match` arm is unreachable (already covered by earlier arms).
    /// Compiler-assigned code; the spec describes usefulness/redundancy but
    /// assigns no code. Warning severity (the program is still well-formed).
    MatchUnreachable,

    // ---- Body type checking (M4 slice B; compiler extensions) -----------
    // The type-system spec (`docs/reference/errors.md`) mandates
    // per-declaration body checking ("the types you read are the types that are
    // checked") but assigns NO codes to body-level type errors. These are
    // documented compiler extensions, the type-checking analog of `E-PARSE`.
    /// A unification failure: two incompatible types met (a bad call argument,
    /// return value, `if`-branch, array element, record field, interpolation
    /// part, arithmetic operand, generic instantiation, or pattern).
    TypeMismatch,
    /// A call/constructor/method passed the wrong number of arguments, or a
    /// pattern bound the wrong number of variant fields.
    Arity,
    /// A required trait instance is missing (`==`/`!=` needs `Eq`, `<`/`<=` etc.
    /// need `Ord`, or a generic call's `T: Trait` bound is unsatisfied).
    NoInstance,
    /// A field access names no field of a known type (method-call/UFCS syntax
    /// was removed 2026-07-08, so `x.m(args)` is field access only).
    UnknownField,
    /// A lambda parameter's type cannot be inferred (unannotated, no expected
    /// type).
    LambdaInfer,
    /// A cross-module access of a record field that is not `export`ed.
    PrivateField,

    // ---- Effects & purity (docs/guide/13-do-notation.md) ------------------
    /// `throws` used outside a context that may propagate it.
    /// `docs/guide/10-typed-exceptions.md` §effect-coloring.
    ThrowsCtx,
    /// `try` applied to a non-throwing operand. `docs/guide/10-typed-exceptions.md`.
    TryPure,
    /// A `try { } catch (e: T) { }` whose catch type `T` does not equal the
    /// error type of a throwable call inside the try block (after alias
    /// expansion, no widening). `docs/proposals/generalized-effects.md` §1, §5.
    CatchType,
    /// `?` used outside a context that admits it. `docs/guide/10-typed-exceptions.md`
    /// (`?` propagation rules).
    QMarkCtx,
    /// `?` context matches but the operand's type does not fit.
    /// `docs/guide/13-do-notation.md`.
    QMarkType,
    /// A `do` block's monad type is ambiguous; annotate.
    /// `docs/guide/13-do-notation.md` §do-notation.
    DoAmbig,
    /// `pure` used where its type cannot be inferred.
    /// `docs/guide/13-do-notation.md`.
    PureAmbig,
    /// No `Monad` instance for the head constructor of a `do` block.
    /// `docs/guide/13-do-notation.md` (`(Monad, head)` hash lookup).
    NoMonad,

    // ---- Kinds (docs/guide/13-do-notation.md §kinds) ----------------------
    /// A higher-kinded constructor applied with the wrong hole arity.
    /// `docs/guide/13-do-notation.md` (`M<T>` with exact hole arity).
    KindArity,
    /// A bare higher-kinded constructor used in type position unapplied.
    /// `docs/guide/13-do-notation.md` (`E-KIND-UNAPPLIED`).
    KindUnapplied,
    /// A trait bound placed on a constructor parameter (disallowed in v1).
    /// `docs/guide/13-do-notation.md` (`E-KIND-BOUND`).
    KindBound,
    /// Illegally nested monad application; emitted by the parser.
    /// `docs/guide/13-do-notation.md` (`Monad<Result<Option<_>, E>>`).
    KindNest,

    // ---- Coherence & derivation ----------------------------------------
    /// Two instances resolve to the same `(trait, head)` pair.
    /// `docs/reference/errors.md`; `docs/guide/13-do-notation.md`.
    CoherenceDup,
    /// Instance head is non-nominal (structural/row target).
    /// `docs/reference/errors.md`; parser-checked for non-nominal heads.
    CoherenceHead,
    /// A `derive` whose type is defined outside this module (orphan).
    /// `docs/reference/errors.md` §deriving.
    DeriveOrphan,
    /// A `derive` for a trait that is not derivable.
    /// `docs/reference/errors.md` §deriving.
    DeriveUnsupported,
    /// A derived instance requires a field instance that is missing.
    /// `docs/reference/errors.md` §deriving.
    DeriveField,

    // ---- Operators (grammar/DevType.ebnf) ---------------------------------
    /// Use of an operator with no declared fixity. `grammar/DevType.ebnf`.
    OpUnknown,
    /// Conflicting same-precedence operator mixing. `grammar/DevType.ebnf`.
    OpAssoc,
    /// A user `FixityDecl` redeclares one of the reserved operator symbols
    /// (`== != < <= > >= ++`) that only the standard library may define.
    /// `grammar/DevType.ebnf` (revision 2026-07-08) / `docs/DECISIONS.md`.
    OpReserved,
    /// Two `FixityDecl`s in the same module alias the same operator symbol.
    /// `grammar/DevType.ebnf` (revision 2026-07-08) / `docs/DECISIONS.md`.
    OpDup,

    // ---- Modules & bundling (docs/reference/interfaces.md) --------------
    /// Import of a file-private (unexported) module member.
    /// `docs/reference/interfaces.md` §visibility.
    SealedImport,
    /// A module path collides with a same-path child file.
    /// `docs/reference/interfaces.md` §module-declaration.
    ModDup,
    /// An exported signature mentions a file-private type.
    /// `docs/reference/interfaces.md` §visibility (`E-PRIVATE-LEAK`).
    PrivateLeak,
    /// A module-scope value-initialization cycle (temporal-dead-zone read).
    /// `docs/reference/interfaces.md`, module initialization (`E-INIT-CYCLE`).
    InitCycle,
    /// Split points with the same name disagree on their `groups` key.
    /// `docs/reference/bundling.md` §chunking (`E-CHUNK-CONFLICT`).
    ChunkConflict,
    /// A `splitting.groups` entry names a module path that matches no
    /// discovered module (compiler extension; the group entry is ignored).
    /// `docs/reference/bundling.md`, splitting config (`W-CHUNK-GROUP-UNKNOWN`).
    ChunkGroupUnknown,
    /// A `foreign` member declared in a non-primary module block; the `.ffi.js`
    /// companion is a per-file contract, so foreign members are
    /// primary-module-only. `grammar/DevType.ebnf` (`ModuleBlock`);
    /// `docs/reference/interfaces.md` §module-declaration (`E-FFI-NESTED`).
    FfiNested,

    // ---- Foreign functions (docs/guide/16-ffi.md) ------------------
    // Errors:
    /// Declared foreign member with no matching companion export.
    /// `docs/guide/16-ffi.md` §diagnostics.
    FfiMissing,
    /// Foreign members declared but no companion file exists.
    /// `docs/guide/16-ffi.md` §diagnostics.
    FfiNofile,
    /// Companion is not parseable as an ES module.
    /// `docs/guide/16-ffi.md` §diagnostics.
    FfiParse,
    /// Companion top level is not declarations-only.
    /// `docs/guide/16-ffi.md` §`E-FFI-TOPLEVEL`.
    FfiToplevel,
    /// Top-level `await` in a companion (no opt-out).
    /// `docs/guide/16-ffi.md` §`E-FFI-TLA`.
    FfiTla,
    /// Opt-out pragma and `devtype.json` entry not both present.
    /// `docs/guide/16-ffi.md` §opt-out (`E-FFI-OPTOUT`).
    FfiOptout,
    /// `require` / `module.exports` / `exports.x` in a companion.
    /// `docs/guide/16-ffi.md` §companion-form (`E-FFI-CJS`).
    FfiCjs,
    /// `export default` in a companion.
    /// `docs/guide/16-ffi.md` §companion-form (`E-FFI-DEFAULT`).
    FfiDefault,
    /// `export * from "..."` in a companion.
    /// `docs/guide/16-ffi.md` §companion-form (`E-FFI-EXPORT-STAR`).
    FfiExportStar,
    /// Re-export directly from a bare npm specifier.
    /// `docs/guide/16-ffi.md` §companion-form (`E-FFI-REEXPORT-BARE`).
    FfiReexportBare,
    /// A companion imports a DevType module's emitted output.
    /// `docs/guide/16-ffi.md` §companion-imports (`E-FFI-IMPORT-DEVTYPE`).
    FfiImportDevType,
    /// A companion imports another module's companion.
    /// `docs/guide/16-ffi.md` §companion-imports (`E-FFI-CROSS-COMPANION`).
    FfiCrossCompanion,
    /// A trait bound on a foreign generic (parsed, then rejected).
    /// `docs/guide/16-ffi.md` §signatures (`E-FFI-BOUND`).
    FfiBound,
    /// A row-tail record type in a foreign signature.
    /// `docs/guide/16-ffi.md` §signatures (`E-FFI-ROW`).
    FfiRow,
    /// A custom error type in a fallibility shape's `Except` slot.
    /// `docs/guide/16-ffi.md` §fallibility (`E-FFI-EXCEPT-SHAPE`).
    FfiExceptShape,
    // Warnings:
    /// A companion export not declared `foreign`.
    /// `docs/guide/16-ffi.md` §diagnostics (severity: `ffi.extraExports`).
    FfiExtra,
    /// A companion file exists but the module declares no foreign members.
    /// `docs/guide/16-ffi.md` §diagnostics (`W-FFI-ORPHAN`).
    FfiOrphan,
    /// Syntactic JS param count exceeds the declared DevType arity.
    /// `docs/guide/16-ffi.md` §diagnostics (`W-FFI-ARITY`).
    FfiArity,
    /// A relative dynamic `import()` inside a companion body.
    /// `docs/guide/16-ffi.md` §companion-imports (`W-FFI-REL-DYNIMPORT`).
    FfiRelDynimport,
    /// `eval` / `Function` / `with` found — member-level shake disabled.
    /// `docs/guide/16-ffi.md` §shaking (`W-FFI-EVAL`).
    FfiEval,
    /// A bare type-variable return — the unpluggable null hole.
    /// `docs/guide/16-ffi.md`, the companion contract (`W-FFI-GENERIC-RETURN`).
    FfiGenericReturn,
    /// A type variable appearing only in return position (coercion shape).
    /// `docs/guide/16-ffi.md`, the companion contract (`W-FFI-PHANTOM`).
    FfiPhantom,
}

impl ErrCode {
    /// Every code, in a stable order. The sole enumeration used by the
    /// inventory sanity test and any future `--list-codes` output.
    pub const ALL: &'static [ErrCode] = &[
        ErrCode::Parse,
        ErrCode::MatchExhaust,
        ErrCode::MatchUnreachable,
        ErrCode::TypeMismatch,
        ErrCode::Arity,
        ErrCode::NoInstance,
        ErrCode::UnknownField,
        ErrCode::LambdaInfer,
        ErrCode::PrivateField,
        ErrCode::ThrowsCtx,
        ErrCode::TryPure,
        ErrCode::CatchType,
        ErrCode::QMarkCtx,
        ErrCode::QMarkType,
        ErrCode::DoAmbig,
        ErrCode::PureAmbig,
        ErrCode::NoMonad,
        ErrCode::KindArity,
        ErrCode::KindUnapplied,
        ErrCode::KindBound,
        ErrCode::KindNest,
        ErrCode::CoherenceDup,
        ErrCode::CoherenceHead,
        ErrCode::DeriveOrphan,
        ErrCode::DeriveUnsupported,
        ErrCode::DeriveField,
        ErrCode::OpUnknown,
        ErrCode::OpAssoc,
        ErrCode::OpReserved,
        ErrCode::OpDup,
        ErrCode::SealedImport,
        ErrCode::ModDup,
        ErrCode::PrivateLeak,
        ErrCode::InitCycle,
        ErrCode::ChunkConflict,
        ErrCode::ChunkGroupUnknown,
        ErrCode::FfiNested,
        ErrCode::FfiMissing,
        ErrCode::FfiNofile,
        ErrCode::FfiParse,
        ErrCode::FfiToplevel,
        ErrCode::FfiTla,
        ErrCode::FfiOptout,
        ErrCode::FfiCjs,
        ErrCode::FfiDefault,
        ErrCode::FfiExportStar,
        ErrCode::FfiReexportBare,
        ErrCode::FfiImportDevType,
        ErrCode::FfiCrossCompanion,
        ErrCode::FfiBound,
        ErrCode::FfiRow,
        ErrCode::FfiExceptShape,
        ErrCode::FfiExtra,
        ErrCode::FfiOrphan,
        ErrCode::FfiArity,
        ErrCode::FfiRelDynimport,
        ErrCode::FfiEval,
        ErrCode::FfiGenericReturn,
        ErrCode::FfiPhantom,
    ];

    /// The stable string form of this code, e.g. `"E-FFI-MISSING"`.
    pub fn code_str(self) -> &'static str {
        match self {
            ErrCode::Parse => "E-PARSE",
            ErrCode::MatchExhaust => "E-MATCH-EXHAUST",
            ErrCode::MatchUnreachable => "W-MATCH-UNREACHABLE",
            ErrCode::TypeMismatch => "E-TYPE-MISMATCH",
            ErrCode::Arity => "E-ARITY",
            ErrCode::NoInstance => "E-NO-INSTANCE",
            ErrCode::UnknownField => "E-UNKNOWN-FIELD",
            ErrCode::LambdaInfer => "E-LAMBDA-INFER",
            ErrCode::PrivateField => "E-PRIVATE-FIELD",
            ErrCode::ThrowsCtx => "E-THROWS-CTX",
            ErrCode::TryPure => "E-TRY-PURE",
            ErrCode::CatchType => "E-CATCH-TYPE",
            ErrCode::QMarkCtx => "E-QMARK-CTX",
            ErrCode::QMarkType => "E-QMARK-TYPE",
            ErrCode::DoAmbig => "E-DO-AMBIG",
            ErrCode::PureAmbig => "E-PURE-AMBIG",
            ErrCode::NoMonad => "E-NO-MONAD",
            ErrCode::KindArity => "E-KIND-ARITY",
            ErrCode::KindUnapplied => "E-KIND-UNAPPLIED",
            ErrCode::KindBound => "E-KIND-BOUND",
            ErrCode::KindNest => "E-KIND-NEST",
            ErrCode::CoherenceDup => "E-COHERENCE-DUP",
            ErrCode::CoherenceHead => "E-COHERENCE-HEAD",
            ErrCode::DeriveOrphan => "E-DERIVE-ORPHAN",
            ErrCode::DeriveUnsupported => "E-DERIVE-UNSUPPORTED",
            ErrCode::DeriveField => "E-DERIVE-FIELD",
            ErrCode::OpUnknown => "E-OP-UNKNOWN",
            ErrCode::OpAssoc => "E-OP-ASSOC",
            ErrCode::OpReserved => "E-OP-RESERVED",
            ErrCode::OpDup => "E-OP-DUP",
            ErrCode::SealedImport => "E-SEALED-IMPORT",
            ErrCode::ModDup => "E-MOD-DUP",
            ErrCode::PrivateLeak => "E-PRIVATE-LEAK",
            ErrCode::InitCycle => "E-INIT-CYCLE",
            ErrCode::ChunkConflict => "E-CHUNK-CONFLICT",
            ErrCode::ChunkGroupUnknown => "W-CHUNK-GROUP-UNKNOWN",
            ErrCode::FfiNested => "E-FFI-NESTED",
            ErrCode::FfiMissing => "E-FFI-MISSING",
            ErrCode::FfiNofile => "E-FFI-NOFILE",
            ErrCode::FfiParse => "E-FFI-PARSE",
            ErrCode::FfiToplevel => "E-FFI-TOPLEVEL",
            ErrCode::FfiTla => "E-FFI-TLA",
            ErrCode::FfiOptout => "E-FFI-OPTOUT",
            ErrCode::FfiCjs => "E-FFI-CJS",
            ErrCode::FfiDefault => "E-FFI-DEFAULT",
            ErrCode::FfiExportStar => "E-FFI-EXPORT-STAR",
            ErrCode::FfiReexportBare => "E-FFI-REEXPORT-BARE",
            ErrCode::FfiImportDevType => "E-FFI-IMPORT-DEVTYPE",
            ErrCode::FfiCrossCompanion => "E-FFI-CROSS-COMPANION",
            ErrCode::FfiBound => "E-FFI-BOUND",
            ErrCode::FfiRow => "E-FFI-ROW",
            ErrCode::FfiExceptShape => "E-FFI-EXCEPT-SHAPE",
            ErrCode::FfiExtra => "W-FFI-EXTRA",
            ErrCode::FfiOrphan => "W-FFI-ORPHAN",
            ErrCode::FfiArity => "W-FFI-ARITY",
            ErrCode::FfiRelDynimport => "W-FFI-REL-DYNIMPORT",
            ErrCode::FfiEval => "W-FFI-EVAL",
            ErrCode::FfiGenericReturn => "W-FFI-GENERIC-RETURN",
            ErrCode::FfiPhantom => "W-FFI-PHANTOM",
        }
    }

    /// The severity of this code. Authored explicitly per variant (an
    /// exhaustive `match`, not a string-prefix heuristic); a test asserts the
    /// chosen severity agrees with the `E-`/`W-` prefix of `code_str`.
    pub fn severity(self) -> Severity {
        match self {
            ErrCode::FfiExtra
            | ErrCode::FfiOrphan
            | ErrCode::FfiArity
            | ErrCode::FfiRelDynimport
            | ErrCode::FfiEval
            | ErrCode::FfiGenericReturn
            | ErrCode::FfiPhantom
            | ErrCode::MatchUnreachable
            | ErrCode::ChunkGroupUnknown => Severity::Warning,

            ErrCode::Parse
            | ErrCode::MatchExhaust
            | ErrCode::TypeMismatch
            | ErrCode::Arity
            | ErrCode::NoInstance
            | ErrCode::UnknownField
            | ErrCode::LambdaInfer
            | ErrCode::PrivateField
            | ErrCode::ThrowsCtx
            | ErrCode::TryPure
            | ErrCode::CatchType
            | ErrCode::QMarkCtx
            | ErrCode::QMarkType
            | ErrCode::DoAmbig
            | ErrCode::PureAmbig
            | ErrCode::NoMonad
            | ErrCode::KindArity
            | ErrCode::KindUnapplied
            | ErrCode::KindBound
            | ErrCode::KindNest
            | ErrCode::CoherenceDup
            | ErrCode::CoherenceHead
            | ErrCode::DeriveOrphan
            | ErrCode::DeriveUnsupported
            | ErrCode::DeriveField
            | ErrCode::OpUnknown
            | ErrCode::OpAssoc
            | ErrCode::OpReserved
            | ErrCode::OpDup
            | ErrCode::SealedImport
            | ErrCode::ModDup
            | ErrCode::PrivateLeak
            | ErrCode::InitCycle
            | ErrCode::ChunkConflict
            | ErrCode::FfiNested
            | ErrCode::FfiMissing
            | ErrCode::FfiNofile
            | ErrCode::FfiParse
            | ErrCode::FfiToplevel
            | ErrCode::FfiTla
            | ErrCode::FfiOptout
            | ErrCode::FfiCjs
            | ErrCode::FfiDefault
            | ErrCode::FfiExportStar
            | ErrCode::FfiReexportBare
            | ErrCode::FfiImportDevType
            | ErrCode::FfiCrossCompanion
            | ErrCode::FfiBound
            | ErrCode::FfiRow
            | ErrCode::FfiExceptShape => Severity::Error,
        }
    }

    /// Whether this code is assigned by the DevType spec (`true`) or is a
    /// documented compiler extension the spec describes but assigns no code to
    /// (`false`). The extensions are [`ErrCode::Parse`], [`ErrCode::MatchExhaust`],
    /// and the M4 body-type-checking family (the spec mandates per-declaration
    /// body checking but assigns no code to a plain type mismatch).
    pub fn spec_cited(self) -> bool {
        !matches!(
            self,
            ErrCode::Parse
                | ErrCode::MatchExhaust
                | ErrCode::MatchUnreachable
                | ErrCode::TypeMismatch
                | ErrCode::Arity
                | ErrCode::NoInstance
                | ErrCode::UnknownField
                | ErrCode::LambdaInfer
                | ErrCode::PrivateField
                | ErrCode::ChunkGroupUnknown
        )
    }
}

impl std::fmt::Display for ErrCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code_str())
    }
}

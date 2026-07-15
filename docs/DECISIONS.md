# Flint — Decision Log

The single home for design history. The spec (grammar + docs) describes the
language *as it is*; this file records how it got there and what was
deliberately rejected, so nothing needs re-litigating. Newest last.

## Founding requirements (2026-07-02)

PureScript-grade sound typing · TypeScript-grade compile speed · Rust-grade
error handling · no JavaScript weirdness · easier to write than ReScript.

**Standing invariants** (every later decision preserves these):
per-declaration checking with mandatory boundary signatures (no whole-program
inference) · no structural subtyping · no type-level computation · coherent
traits, O(1) instance lookup · no null/undefined/truthiness/coercion ·
`!`-panic is the only crash channel · effects are values (`Effect<T>`) ·
provable tree-shaking (module top level only binds names) · `.fli` interface
files give always-on incremental checking.

## Decisions, in order

| Date | Decision | Replaced / rejected |
| --- | --- | --- |
| 07-15 | **Language renamed to `DevType`** (user directive; supersedes `tes`). Conventions: display name `DevType`; source extension `.dt`; interface files `.dti`; config `devtype.json`; CLI binary `devtype`; cache dir `.devtype-cache/`; crates `devtype_*`; kernel classes `DevTypeRaise`/`DevTypePanic`/`DevTypeTrustError`; loader globals `__devtypeImport`/`__devtypeInitManifest`; npm main package `devtype` + `@devtype/*` platform scope (registry availability must be verified before first publish); VS Code extension id `devtype-lang`; `Std.*` unchanged. **Simultaneously: all comparisons to other languages removed from the living spec/docs/comments** — the language is described by its own behavior, not by reference to PureScript/TypeScript/Rust/Swift/etc.; JavaScript/ECMAScript mentions remain only where they denote the compile TARGET. Historical records (this log, proposals/) keep their original text | the name `tes`; defining features as "the X-language model" |
| 07-10 | **Language renamed to `tes`** — Typed ECMAScript (user directive; supersedes the same-day `tjs` pick, which collided with txiki.js's binary). Conventions: display name `tes` (lowercase, npm/deno style); source extension `.tes`; interface files `.tei`; config `tes.json`; CLI binary `tes`; cache dir `.tes-cache/`; crates `tes_*`; kernel classes `TesRaise`/`TesPanic`; loader globals `__tesImport`/`__tesInitManifest`; `Std.*` namespace unchanged. Mechanical repo-wide rename scheduled as its own batch | the names Flint and `tjs`; `.flint`/`.fli`/`flint.json`/`flint_*`/`FlintRaise` |
| 07-02 | **Full immutability**: `let` only, no reassignment, no `while`; mutation solely via std `Ref<T>` in `Effect`; `for` is effect-only sugar | `let mut`, `while` |
| 07-02 | **Module system**: `export` visibility (private by default), dotted-path imports, typed asset imports (`with { type: "json" }`), fallible typed `import(P)`, `.fli` incremental interfaces, tree-shaking as a theorem | `export default`, top-level await, side-effect-only imports |
| 07-03 | **Two-layer monads**: `Monad` is a real trait (HKT-lite: ctor params only in trait heads, `_` holes only in impl heads); compiler-known instances get normative flat lowering; user monads take the dictionary path | monad transformers, general HKT, `From`-style implicit error conversion |
| 07-03 | **FFI = `foreign` + companion `C.ffi.js`** (PureScript model): verified exports, top-level purity lint, `@flint/runtime` helpers, `Std.Unknown` for unknown-shape data, dev-mode boundary assertions | — |
| 07-04 | **TS-style visibility**: `export` modifier + TS brace re-exports (`export { a as b } from P`) | `pub`, paren re-export lists |
| 07-04 | **Module blocks** (`module Types { … }` = real child modules, lexical sharing) + **sealed subtrees** for un-defeatable code splits | `seal` keyword (sealing moved to `flint.json "sealed"`) |
| 07-04 | `function` keyword | `fn` |
| 07-04 | One import form; type-only erasure computed from uses | `import type` |
| 07-04 | Operators are library fixity aliases: `infixl 1 applyTo as \|>` (PureScript model); user ops parse flat at OpExpr, reassociated by declared fixity | `\|>` as grammar; new-operator grammar productions |
| 07-04 | React/Hook machinery removed from the core spec | `Hook<Jsx>` monad, rules-of-hooks type errors |
| 07-04 | Dynamic import is TS syntax only: `import(P)`; splitting policy (chunk names, prefetch, retry/timeout) lives in `flint.json splitting` | selective `import(P (a,b))`, `#[…]` hints, `defer`/`Lazy`, `worker(P)` |
| 07-04 | `extern` removed — `foreign` is the ONLY interop; npm consumed inside companions | `extern fn/module/remote`, `#[env]` attribute (whole attribute grammar) |
| 07-04 | One binding form: `let` at every scope (module scope: annotation mandatory, single name) | `const` |
| 07-04 | Spec docs describe the language as-is; history lives HERE | history narration in docs |
| 07-05 | `do { }` do-notation | `flow { }` |
| 07-05 | **`derive impl Trait<Type>`** (PureScript `derive instance` / Rust serde model): compiler traverses keys at derive time; curated set Eq/Ord/Show/Hash/Encode/Decode | `Symbol`/`RowToList` type-level key traversal, user derive plugins (proc macros) |
| 07-05 | **`throws E` exception coloring** — a function-level effect symmetric with `async`: colored callers propagate directly, `try e` / `try await e` discharge to `Result<T, E>`; raising via `Std.Exception.throw`; FFI bindings colored `throws JsError` with normalizing glue; C9: `?` on `Result` inside colored fns | the short-lived pure `Exception<E,T>` monad; the original Except-shaped-return firewall; PureScript's untyped `Effect.Exception` |
| 07-05 | `Promise<T>` (still cold: `() => native Promise`) | the name `Async<T>` |
| 07-05 | **Lexical rulings** (surfaced by compiler-M1 review): Gt-splitting for nested generics (parser splits leading-`>` tokens closing type args; `>>` stays a user op in expressions); comments win over operator munch (no user op contains `//` or `/*`); lone `_` = wildcard token, `_x` is an Ident; escape set defined normatively | `Effect<Option<Coords>>` being unparseable; the Haskell `a--b` footgun |
| 07-05 | **Pipe semantics**: the prelude `\|>` is PIPE-FIRST — `x \|> f(a, b)` means `f(x, a, b)` (Elixir/Gleam style; the natural reading in an uncurried language, and what every example already wrote). Mechanically it stays a library fixity alias (`Std.Function`, `export infixl 1 applyTo as \|>`); the compiler gives the prelude `applyTo` the first-argument-insertion lowering. A user-defined operator gets plain binary application | strict reverse-application `applyTo(x, f) = f(x)`, which reads well only with currying |
| 07-05 | **Parser rulings** (surfaced by compiler-M2 review): no bare block expression — `{` in expr position is always a record (`{ x }` = shorthand); line continuation only via a leading USER OpSym (pipeline style), built-in operators never continue a line; `Upper <` always opens type args (parenthesize to compare); record spread at most one, leading only; fixity precedence 0..9 parse-enforced, E-OP-ASSOC transitive after reduction; at most one prefix op per operand; trailing commas everywhere except tuples | the `{ x }` block/record ambiguity; JS-style silent statement merging across newlines |
| 07-08 | **JS arrow lambdas**: `(acc, s) => acc + area(s)`; parens required in v1; TS-style cover grammar (reinterpret parenthesized form on `=>`) | `\|a, b\| expr` pipes-lambda syntax |
| 07-08 | **JS template strings**: interpolation only in backticks (`` `hi ${name}` ``), emitted byte-identical; plain `"…"` has no interpolation; `\$` escape retired for plain strings | interpolation inside `"…"` |
| 07-08 | **Comparison/equality/concat operators leave the compiler**: `== != < <= > >= ++` become std library fixity operators backed by Eq / Ord / Semigroup traits (derive-backed, PureScript model); tokens stay lexed (`<`/`>` still delimit generics, Gt-splitting unchanged) but resolve through fixities. **Precedence-slot ruling**: user operators sit between `and`/`or` (looser) and arithmetic `+ - * / %` (tighter, stays built-in), so all old groupings are preserved | dedicated EqExpr/CmpExpr/ConcatExpr grammar levels |
| 07-08 | **Hole-marker fixity** — general pipe-first machinery: `export infixl 1 applyFirst(_, ...) as \|>` declares that the left operand splices as the right call's first argument (`a \|> f(x)` → `f(a, x)`); holeless aliases stay plain binary. Compiler's special case for the prelude `applyTo` DefId deleted | per-DefId compiler special-casing of `\|>` |
| 07-08 | **UFCS removed**: `.x` is record field access only; std usage is free functions + `\|>`; source shape = output shape | `value.method(args)` trait-method call syntax |
| 07-08 | **Typed exceptions v5**: `throws E` marks; *calling a throwable function makes the caller throwable* (no call-site syntax, E-THROWS-CTX enforced); handling ONLY via the `try { } catch (e: E) { }` block-expression (shaped like if/else, both blocks same type). **Exceptions are deliberately not a monad** — monad = effect-as-value (`Result`), exception = effect-as-control; equal in power, separate interfaces; the bridge is ordinary code (`try { Ok(f()) } catch (e: E) { Err(e) }`). `catch` becomes reserved (33 keywords) | the `try expr → Result<T,E>` discharge expression and `try await expr`; `with`-clause effect unification; masking exceptions as a monad |
| 07-08 | **Open records REJECTED**: record types are always closed; no `..`/`\| r` row tail in the surface language ("we have all the coding patterns that open records give"). Rows in the unifier stay a non-user-visible implementation detail; design record kept at docs/proposals/open-records.md | `{ name: String, .. }` open parameter types; RowTail grammar production |
| 07-08 | **Runtime dissolution (PureScript Prim model)**: `@flint/runtime` dissolves into ordinary std module companions, tree-shaken like user code; the irreducible kernel (FlintRaise / FlintPanic / normalizeRaise — shared identity required by the catch fence) becomes the tiny `Std.Prim` companion | a monolithic `@flint/runtime` package |
| 07-08 | **Effect flat-lowering set stays closed** (Option/Result/Effect/Promise); a verifiable `Flattenable` opt-in trait is documented as a future option (M12). **Split-size reporting** lands in M9: always-on estimator + `--accurate-sizes` (terser+gzip) per chunk | general inliner-based flattening |
| 07-09 | **`for` is a pure comprehension** (user directive, supersedes the 07-02 effect-only-for): `for x in xs { body } : Array<B>` — sugar for `map`, executes nothing, legal anywhere. Iterating over effects COLLECTS them (`Array<Effect<Unit>>`); sequencing is explicit library code (`\|> sequenceAll`, PureScript's `sequence_`; `forEach` remains the fused form). The do-block spine `for` special case is deleted. Emitted JS: `xs.map((x) => …)` | effect-only `for` (`Effect<Unit>`, legal only in Effect do-blocks); the do-spine ForStmt rule |
| 07-08 | **Operator-revision rulings** (surfaced by Batch B fresh-eyes review): (1) hole-marker non-call RHS is a UNARY splice — `a \|> f` lowers to `f(a)` directly; the alias target (applyTo) is nominal only, never emitted. (2) The seven glyphs `== != < <= > >= ++` are RESERVED for std — user FixityDecl aliasing them is E-OP-RESERVED; `\|>` and all other glyphs stay freely declarable. (3) Two ACKNOWLEDGED source breaks vs the pre-revision grammar: equality/comparison chains (`a == b == c`) are now non-associative errors (was silent left-assoc), and user operators now bind tighter than `and`/`or` (was looser) — both intended consequences of the precedence-slot ruling, caught and made explicit by review. (4) Duplicate fixity declarations for one glyph in a module are an error | `applyTo(a, f)` binary fallback emission; silent glyph hijack (user `==` half-shadowing std); silent left-assoc `==` chains |

## The keyword ledger

Reserved (33): `module import as type enum trait impl function foreign async
throws try catch let return for in if else match do await derive and or not
true false pure export infixl infixr infix` — contextual: `from with`.

Removed along the way: `pub fn const mut while flow seal extern defer worker`,
`import type`, `#[…]` attributes. (`throws`/`try` were removed with the first
error-model redesign and returned in 07-05's coloring design with new
semantics; `catch` joined in 07-08's exceptions v5.)

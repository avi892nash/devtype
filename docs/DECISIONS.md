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

## The keyword ledger

Reserved (32): `module import as type enum trait impl function foreign async
throws try let return for in if else match do await derive and or not true
false pure export infixl infixr infix` — contextual: `from with`.

Removed along the way: `pub fn const mut while flow seal extern defer worker`,
`import type`, `#[…]` attributes. (`throws`/`try` were removed with the first
error-model redesign and returned in 07-05's coloring design with new
semantics.)

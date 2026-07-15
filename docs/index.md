# tes

tes is a statically-typed language that compiles to readable JavaScript.

It is built around one thesis: you should not have to choose between a sound
type system, a fast compiler, honest error handling, and JavaScript output you
can actually read. tes takes one proven idea from each of four languages and
keeps them all at once:

- **PureScript-grade soundness** — no `null`, no `undefined`, no truthiness, no
  implicit coercion. Absence is `Option`, failure is `Result`, and the only way
  to crash is the explicit `!`.
- **TypeScript-grade compile speed** — every declaration is checked against
  mandatory boundary signatures, so checking is per-declaration, parallel, and
  incremental. There is no whole-program inference and no type-level computation
  to slow down.
- **Rust-grade error handling** — `Result` and `?` for failure-as-data, typed
  `throws` exceptions for pipelines that should interrupt, pattern matching with
  exhaustiveness checking, and coherent traits.
- **Readable output** — the JavaScript tes emits is the JavaScript you would
  have written by hand: plain functions, tagged objects, native `async`/`await`,
  no runtime framework, no wrapper zoo, and no bind chains for the monads that
  matter.

## A taste

```tes
module Store

import Std.Array (first, fold)

// A closed record — no null; absence is Option.
export type Item = { export name: String, export price: Int, export qty: Int }

// A recoverable error, as data.
export enum CartError { export Empty, export BadQty(String) }

function lineTotal(it: Item) -> Int = it.price * it.qty

// Errors are values: the return type tells the whole story.
export function checkout(items: Array<Item>) -> Result<Int, CartError> {
  match first(items) {
    None    => Err(Empty),
    Some(_) => {
      let total = items |> fold(0, (acc, it) => acc + lineTotal(it))
      if total < 0 { Err(BadQty("negative")) } else { Ok(total) }
    },
  }
}

export function main() -> Effect<Unit> = do {
  let cart = [Item { name: "pen", price: 150, qty: 3 }]
  match checkout(cart) {
    Ok(total) => println(`total = ${intToString(total)}`),
    Err(_)    => println("cart error"),
  }
}
```

That module compiles to plain ESM — tagged objects for the enum, a direct
`fold` call for the pipe, a `switch` for the `match`, and one thunk for the
`Effect`. Nothing you did not ask for is in the output. See
[JS output](reference/js-output.md) for the construct-by-construct mapping.

## Where to go next

- **[Getting started](getting-started.md)** — build the compiler, write and run
  your first program, and try the playground.
- **The guide** — a chapter-by-chapter tour, each self-contained with runnable
  examples:
  1. [Values and types](guide/01-values-and-types.md)
  2. [Functions](guide/02-functions.md)
  3. [Records and tuples](guide/03-records-and-tuples.md)
  4. [Enums and pattern matching](guide/04-enums-and-matching.md)
  5. [Traits and impls](guide/05-traits-and-impls.md)
  6. [Generics](guide/06-generics.md)
  7. [Operators and the pipe](guide/07-operators-and-pipe.md)
  8. [Strings and templates](guide/08-strings-and-templates.md)
  9. [Errors as values](guide/09-errors-as-values.md)
  10. [Typed exceptions](guide/10-typed-exceptions.md)
  11. [Effects](guide/11-effects.md)
  12. [Async and Promise](guide/12-async.md)
  13. [Do-notation](guide/13-do-notation.md)
  14. [For-comprehensions](guide/14-for-comprehensions.md)
  15. [Modules](guide/15-modules.md)
  16. [Foreign functions (FFI)](guide/16-ffi.md)
  17. [Code splitting](guide/17-code-splitting.md)
- **Reference** — the precise, look-it-up material:
  - [Syntax](reference/syntax.md) — keywords, operators, precedence, literals
  - [Standard library](reference/std.md) — every module and export
  - [`tes.json` config](reference/config.md)
  - [CLI](reference/cli.md) — commands, flags, exit codes
  - [Diagnostics](reference/errors.md) — every error and warning code
  - [JS output](reference/js-output.md) — tes → JavaScript, construct by construct
  - [Interface files (`.tei`)](reference/interfaces.md) — incremental compilation
  - [Bundling](reference/bundling.md) — chunks, hashing, the manifest, the loader
  - [Releasing](reference/releasing.md) — the npm distribution pipeline (tag → CI → publish)
- **Internals** — [compiler architecture](internals/architecture.md).
- **Design history** — [`DECISIONS.md`](DECISIONS.md) records what was decided
  and what was deliberately rejected. The rest of the documentation describes the
  language *as it is*; that file is the only place history lives.

## The standing invariants

Every part of tes preserves these, and every design decision was checked
against them:

- Per-declaration checking with mandatory boundary signatures — no
  whole-program inference.
- No structural subtyping, and no type-level computation.
- Coherent traits: at most one instance per `(trait, type)`, resolved by O(1)
  lookup.
- No `null`/`undefined`/truthiness/coercion. `!`-panic is the only crash
  channel.
- Effects are values (`Effect<T>`), run explicitly.
- Tree-shaking is a theorem: a module's top level only binds names.
- `.tei` interface files give always-on incremental checking.

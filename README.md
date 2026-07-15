# DevType

DevType is a statically-typed language that compiles to readable JavaScript.

It keeps four things that usually trade off against each other: **sound static
typing** (no `null`, no coercion, no escape hatches), **fast per-declaration
compile speed**, **honest, typed error handling**, and **JavaScript output you
can actually read**.

```devtype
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

That module compiles to plain ESM — tagged objects for the enum, a direct call
for the pipe, a `switch` for the `match`, one thunk for the `Effect` — with no
runtime framework and nothing you did not ask for.

## What DevType gives you

- **Soundness by construction.** No `null`, no `undefined`, no truthiness, no
  implicit coercion. Absence is `Option`, recoverable failure is `Result`, and
  the only way to crash is the explicit `!`.
- **Fast, incremental checking.** Every declaration has a mandatory boundary
  signature, so checking is per-declaration — parallel, cached, and free of
  whole-program inference or type-level computation. Auto-derived `.dti`
  interface files mean a body edit rechecks nothing downstream.
- **Honest errors.** `Result` and `?` for failure-as-data; typed `throws`
  exceptions with a single `try`/`catch` boundary for pipelines that should
  interrupt; exhaustive pattern matching; coherent traits.
- **Readable output.** The four monads that dominate real code (`Option`,
  `Result`, `Effect`, `Promise`) lower to flat JavaScript — early returns, one
  thunk, native `async`/`await` — never a bind chain. Traits become plain
  dictionary objects; the pipe and user operators vanish at compile time.
- **Provable tree-shaking.** A module's top level only binds names, so dead-code
  elimination is a theorem, not a heuristic — and it holds across code-split
  chunks.
- **One interop mechanism.** `foreign` declarations backed by a verified,
  hand-written `.ffi.js` companion. npm is consumed the same way.

## Get started

```console
$ cd compiler && cargo build --release      # build the compiler
$ devtype check  path/to/project              # type-check
$ devtype build  path/to/project              # emit ESM + manifest to outDir
```

The full walkthrough — first project, running the output under Node, and the
playground (`cargo run -p devtype_playground`) — is in
**[docs/getting-started.md](docs/getting-started.md)**.

## Documentation

Start at **[docs/index.md](docs/index.md)**.

- **Guide** — the language tour, chapter by chapter:
  [values](docs/guide/01-values-and-types.md) ·
  [functions](docs/guide/02-functions.md) ·
  [records](docs/guide/03-records-and-tuples.md) ·
  [enums & matching](docs/guide/04-enums-and-matching.md) ·
  [traits](docs/guide/05-traits-and-impls.md) ·
  [generics](docs/guide/06-generics.md) ·
  [operators & pipe](docs/guide/07-operators-and-pipe.md) ·
  [strings](docs/guide/08-strings-and-templates.md) ·
  [errors as values](docs/guide/09-errors-as-values.md) ·
  [typed exceptions](docs/guide/10-typed-exceptions.md) ·
  [effects](docs/guide/11-effects.md) ·
  [async](docs/guide/12-async.md) ·
  [do-notation](docs/guide/13-do-notation.md) ·
  [for-comprehensions](docs/guide/14-for-comprehensions.md) ·
  [modules](docs/guide/15-modules.md) ·
  [FFI](docs/guide/16-ffi.md) ·
  [code splitting](docs/guide/17-code-splitting.md)
- **Reference** —
  [syntax](docs/reference/syntax.md) ·
  [standard library](docs/reference/std.md) ·
  [config](docs/reference/config.md) ·
  [CLI](docs/reference/cli.md) ·
  [diagnostics](docs/reference/errors.md) ·
  [JS output](docs/reference/js-output.md) ·
  [interfaces](docs/reference/interfaces.md) ·
  [bundling](docs/reference/bundling.md)
- **Internals** — [compiler architecture](docs/internals/architecture.md)
  (full write-up in [`compiler/ARCHITECTURE.md`](compiler/ARCHITECTURE.md)).
- **Design history** — [`docs/DECISIONS.md`](docs/DECISIONS.md) records what was
  decided and what was deliberately rejected. The documentation describes the
  language as it is; that file is the only place history lives.

## Repository layout

```
grammar/devtype.ebnf     The normative grammar.
compiler/            The compiler (a Rust workspace) and the standard library
                     under compiler/std/.
docs/                This documentation set.
examples/            Runnable DevType: a showcase, FFI examples, and an app.
```

## License

MIT.

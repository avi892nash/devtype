# Flint

A small, **sound**, statically-typed language that compiles to readable JavaScript.

Flint is the answer to one specific wish:

> *PureScript's type checking, ReScript's compile speed, Rust's error handling,
> none of JavaScript's weirdness — and easier to read than any of them.*

```flint
module Example

function divide(a: Int, b: Int) -> Result<Int, String> {
  if b == 0 {
    Err("divide by zero")
  } else {
    Ok(a / b)
  }
}

function run() -> Result<Int, String> {
  let x = divide(10, 2)?      // `?` short-circuits on Err, like Rust
  let y = divide(x, 0)?       // returns Err("divide by zero") from here
  Ok(x + y)
}
```

---

## Why Flint exists (mapped to your requirements)

| You asked for | Flint's answer |
| --- | --- |
| **PureScript-like type checking** | Sound H-M-style types, algebraic data types (`enum`), row-polymorphic records, and coherent type classes (`trait`/`impl`). |
| **Ditch constructs that blow up compile time** | No whole-program inference, no structural subtyping, no type-level computation. See below. |
| **Compile speed like TypeScript (or better)** | Type-checking is **per-declaration**: each function checks against its own signature, so checking is parallel and incremental. |
| **Rust-like Flow monad** | `Result<T,E>` & `Option<T>` are built in, with the `?` operator. A general `do { }` do-block covers any `Monad` (a real trait, HKT-lite), and the four known monads — `Option`, `Result`, `Effect`, `Promise` — get **normative flat JS**: early returns, one thunk, native `async/await`. Never a bind chain. Deep fallible pipelines use the `throws` effect (colored like `async`) with one `try` at the boundary. |
| **try/catch type safety** | Fallibility is a typed, `async`-like effect: `function f(...) -> T throws E` colors its callers; a `try { … } catch (e: E) { … }` block (shaped like `if`/`else`, both arms the same type) discharges to `Result<T, E>` (= `Except<T>` when `E = JsError`). FFI bindings are colored `throws JsError`; the glue normalizes raw JS failures into the typed channel, and panics are never caught. |
| **No JS weirdness** | No `null`/`undefined`, no truthiness, no implicit coercion, no `this` games. `==` is structural. |
| **Easier than ReScript & Flow** | Familiar braces + `enum`/`match`/`trait`/`impl`/`async`/`await`, Rust/TS-shaped, no point-free operator soup. |
| **Module system & bundling** | `export` visibility, dotted-path imports, automatic type-only erasure, typed `import … with { type: "json" }` assets, `foreign` companion-file FFI for npm/JS, type-safe fallible `import()` code splitting, provable tree-shaking, `.fli` incremental interfaces. |

---

## The compile-speed thesis

ReScript is fast because OCaml's backend is fast — but the syntax/semantics are foreign.
TypeScript is familiar but gets slow on big projects. The three biggest cost centers
in a JS-targeting type checker are:

1. **Whole-program type inference.** If a function's type can only be known by
   inferring the entire module graph, the checker can't be incremental.
   → **Flint requires a signature on every top-level binding and function.**
   Bodies use *local, bidirectional* inference. Each declaration is checked in
   isolation against a known interface, so checking is embarrassingly parallel
   and trivially cacheable. Change one function, recheck one function.

2. **Structural subtyping.** TS's assignability check is a recursive,
   memo-heavy structural comparison — this is what makes large unions/intersections
   crawl. → **Flint has no subtyping.** Types are nominal; the only "widening"
   is row-polymorphic record extension, which is plain unification (linear).

3. **Type-level computation** (conditional types, mapped types, recursive
   generics). These run a small interpreter at compile time.
   → **Flint has none.** Generics are parametric only.

Net effect: a checker that is closer to "parse + local unify + direct trait
lookup" than to "solve the whole program," which is what gets you ReScript-ish
speed with TypeScript-ish familiarity.

What we deliberately **cut from PureScript/Haskell** to stay fast and simple:
higher-kinded type-class hierarchies beyond a curated core, functional
dependencies, orphan instances, and lazy evaluation. Instances are **coherent**
(global, canonical, non-overlapping) so resolution is a hash lookup, never a search.

---

## No JavaScript weirdness

| JS footgun | Flint |
| --- | --- |
| `null` / `undefined` | Removed. Absence is `Option<T>` (`Some`/`None`). |
| `if (x)` truthiness | `if` requires a `Bool`. `if ("") {}` won't compile. |
| `==` vs `===`, coercion | One `==`, structural, via the `Eq` trait. No coercion anywhere. |
| `1 + "2"` | `+` is numeric only. String/array join is `++` or `` `${}` `` template interpolation. |
| `var`, hoisting, reassignment | Everything is immutable — `let` only, no `mut`, no reassignment. Mutation exists solely as `Ref<T>` inside `Effect` (PureScript-style), so pure functions stay pure. |
| `this`, prototype surprises | No `this`. Methods are ordinary functions, called free-standing (`f(x, y)`) or with the pipe (`x \|> f(y)` == `f(x, y)`). |
| Uncaught exceptions | Every throw is typed: `throws E` is part of the signature, propagation requires the caller's color, and a `try { … } catch (e: E) { … }` block reifies to `Result`. Raw JS failures are normalized into the typed channel at the FFI glue. Panics (`!`) are never caught — the only crash channel. |
| Float-only numbers | `Int` (safe integer) and `Number` (f64) are distinct; conversions are explicit. |

---

## Modules, interop & bundling (at a glance)

Full spec: [`docs/modules-and-bundling.md`](docs/modules-and-bundling.md).

```flint
module Auth.Session

import Std.String (isEmpty)            // one import form; type-only use auto-erases
import Domain.UserId (UserId)

export type Session = { export user: String, export token: String }
export function login(user: String) -> Option<Session> { /* ... */ }
function mint(user: String) -> String = `tok:${user}`   // private: shaken
```

- **Visibility** — private by default; `export` (TS-style) is the interface;
  per-field/per-variant `export` gives abstract types.
- **Multiple modules per file** — `module Types { … }` blocks are real child
  modules with lexical sharing; `flint.json "sealed"` makes a facade's
  subtree un-importable from outside, so `import(Facade)` is an airtight
  code-split unit.
- **Code splitting** — TS syntax, typed and fallible:
  `let m = await import(App.Editor)?` gives a precise `Module<P>`; a failed
  chunk fetch is an `Err`, never a hidden throw. Splitting policy lives in
  `flint.json splitting`.
- **Interop** — one mechanism: `foreign` members + a sibling `.ffi.js`
  companion (verified exports, purity-linted top level); fallible bindings
  are colored `throws JsError`. Full spec:
  [`docs/foreign-functions.md`](docs/foreign-functions.md).
- **Guarantees** — tree-shaking is a theorem (module top level only binds
  names) and `.fli` interfaces make incremental checking always-on: edit a
  body, recheck nothing downstream.

## A taste

```flint
module Showcase

enum Shape {
  Circle(Number),
  Rect(Number, Number),
}

trait Area<T> {
  function area(self: T) -> Number
}

impl Area<Shape> {
  function area(self: Shape) -> Number {
    match self {
      Circle(r)   => 3.14159 * r * r,
      Rect(w, h)  => w * h,
    }
  }
}

// Fallibility is the throws coloring; the glue normalizes raw JS failures.
// Implemented by the sibling companion file (showcase.ffi.js).
foreign function readFile(path: String) -> String throws JsError

function loadWidth(path: String) -> Number throws JsError {
  let text = readFile(path)               // colored caller: direct, propagates
  okOr(parseNumber(text), JsError("not a number"))?   // Result lifts via C9
}

// general monadic do-notation when `?` isn't enough
function pair(xs: Array<Int>, ys: Array<Int>) -> Option<Int> {
  do {
    let a <- first(xs)      // <- is monadic bind
    let b <- first(ys)
    pure(a + b)
  }
}
```

---

## Repository layout

```
grammar/flint.ebnf            The formal grammar.
docs/language/Syntax.md       The syntax reference, construct by construct (start here).
docs/type-system-and-errors.md  Type system + the Result/Except error model in depth.
docs/compile-to-js.md         How each construct lowers to JavaScript.
examples/showcase.flint       Annotated end-to-end program.
examples/showcase.out.js      The JS that program compiles to.
docs/modules-and-bundling.md  Modules, visibility, imports, interop, code splitting, bundling, .fli.
docs/monads-and-effects.md    The unified monad & effect system: Monad trait, HKT-lite, do-block lowerings, Except, cold Promise.
docs/foreign-functions.md     The `foreign` companion-file FFI (PureScript model): contracts, verification, bundling.
docs/DECISIONS.md             The decision log — all design history lives here, not in the spec docs.
examples/ffi/                 FFI examples: Geo (companion + compiled glue), Config (derive + Unknown decoding).
examples/app/                 Multi-module app with a dynamic-import code-split.
examples/app/dist/            Compiled chunks + runtime loader + build manifest.
flint.json                    Build config (entries, splitting, assets, externals).
```

## Status & next step

This repo currently defines the **language design and grammar** — the spec a
compiler implements. The natural next milestone is a reference compiler:

1. Lexer + Pratt/recursive-descent parser straight from `grammar/flint.ebnf`.
2. Bidirectional type checker with the per-declaration model above.
3. Trait/instance resolver (coherent dictionary passing).
4. Tree-walking lowering to JS (templates in `docs/compile-to-js.md`).

Ask and I'll scaffold the lexer + parser for `grammar/flint.ebnf` as a starting point.

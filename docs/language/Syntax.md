# Flint — Language Syntax

This is the informal syntax reference for Flint, organized by construct. The
normative grammar is [`grammar/flint.ebnf`](../../grammar/flint.ebnf); deep
semantics live in the topic docs:
[type system & errors](../type-system-and-errors.md),
[monads & effects](../monads-and-effects.md),
[modules & bundling](../modules-and-bundling.md),
[foreign functions](../foreign-functions.md),
[JS lowering](../compile-to-js.md).

Flint files use the `.flint` extension. One file defines one module (plus any
nested module blocks).

## Whitespace and statement termination

Flint is **newline-significant** at the statement and declaration level: a line
break ends a statement. There are no semicolons.

```flint
let a = 1
let b = 2
```

Indentation is not significant — blocks are delimited by braces. An expression
may span lines as long as the continuation is unambiguous (e.g. after an open
bracket or a binary operator).

## Comments

```flint
// a line comment

/* a block comment
   /* which nests */
*/
```

## Identifiers and case

Case is meaningful everywhere:

- **`UpperCamelCase`** — types, type constructors, enum variants, modules
  (`User`, `Some`, `App.Editor`).
- **`lowerCamelCase`** — values, functions, parameters, fields (`login`,
  `maxTries`). In *type position*, a lowercase identifier is a **type
  variable** (`function id(x: a) -> a`).

## Modules

### The module header

Every file begins with a module header naming a dotted path, which maps to the
file's location (`App/Geo.flint` ↔ `module App.Geo`):

```flint
module App.Geo
```

Subtree **sealing** is configured in `flint.json` — see
[Sealed subtrees](#sealed-subtrees) below.

### Imports

Imports come immediately after the header. All forms:

```flint
import Std.String                       // whole module, qualified use
import Std.Array as Arr                 // namespace alias: Arr.map(...)
import Std.String (concat, isEmpty)     // selective
import Std.String (concat as join)      // selective with rename
import Assets.Config (config) with { type: "json" }   // typed asset import
```

Type-only erasure is **automatic**: an import whose members are used only in
type positions contributes no runtime edge in the emitted JS — a checked
guarantee, and it breaks type-level cycles.
Asset imports (`with { type: "json" | "text" | "url" | "bytes" }`) bring
build-validated data in with a declared Flint type.

### Exports and visibility

Every declaration is **module-private by default**. The `export` modifier
(TypeScript-style) adds it to the module's public interface:

```flint
export function login(user: String) -> Option<Session> { ... }
export type Session = { export user: String, export token: String }
export enum Role { export Admin, export Member }
export let maxTries: Int = 3

function mint(user: String) -> String = `tok:${user}`    // private helper
```

`export impl` is a compile error — trait instances are globally coherent and
their visibility is derived from the trait/type.

### Re-exports

Re-exports use TypeScript syntax:

```flint
export { login, User }                        // upgrade local names to public
export { login as signIn }                    // rename a local on export
export { User } from Auth.Session             // selective re-export
export { User as Account } from Auth.Session  // renamed re-export
export { type User } from Auth.Session        // opaque: the type, no constructors
export * from Auth.Session                    // barrel: re-export everything exported
```

All exports are named.

### Abstract (opaque) types

Inside an exported record or enum, fields/variants are hidden unless
individually marked `export`. A type with no exported fields/variants is
**abstract**: consumers can hold and pass values but cannot construct or
pattern-match them — the smart-constructor pattern:

```flint
export type Account = {
  export id: AccountId,
  balance: Int,          // hidden outside this module
}

export enum Validated<T> { Valid(T), Invalid(String) }   // variants hidden

export function validate(x: Raw) -> Validated<Clean> { ... }    // smart constructor
```

### Module blocks — multiple modules in one file

A file may declare nested `module` blocks. A block is a **real module** (own
interface, own emitted JS) whose path is the enclosing path plus its name:

```flint
module App.Geo                        // primary module

type Coords = { lat: Number, lon: Number }    // shared private helper

export module Types {                 // => module App.Geo.Types
  export type Waypoint = { at: Coords, name: String }   // Coords: lexical, no import
}

module Internal {                     // => App.Geo.Internal, FILE-PRIVATE
  export function normalize(c: Coords) -> Coords = ...
}

export function route(w: Types.Waypoint) -> Number {  // qualified access to blocks
  distance(Internal.normalize(w.at), w.at)
}
```

Scoping is lexical downward (a block sees everything the enclosing module
declares, even private members) and qualified upward (`Types.Waypoint`,
`Internal.normalize` — exported members only). A plain block is file-private;
`export module` makes it importable from other files.

### Sealed subtrees

Listing a facade path in `flint.json` makes deep imports of its subtree a
compile error, so a designed code split cannot be defeated by an eager leaf
import:

```jsonc
// flint.json
{ "sealed": ["App.Editor"] }
```

```flint
module App.Editor                                 // the facade (plain header)

export { mount, toolbar } from App.Editor.Mount   // the chosen public surface
export { type Doc } from App.Editor.Api
```

```flint
// outside the App.Editor subtree:
import App.Editor.Mount (mount)         // error E-SEALED-IMPORT
import App.Editor (mount)               // ok — re-exported by the facade
let m = await import(App.Editor)?       // ok — the sanctioned split unit
```

Dynamic `import(…)` of sealed leaves is refused from outside too.

## Primitive types and literals

| Type | Literal examples | Notes |
| --- | --- | --- |
| `Int` | `42`, `0` | safe integer; `Int / Int` is integer division |
| `Number` | `3.14`, `6.02e23` | 64-bit float; **never mixes implicitly with `Int`** |
| `String` | `"hello"`, `` `hi ${name}` `` | template interpolation with `${expr}` in backtick templates |
| `Char` | `'a'` | single code point |
| `Bool` | `true`, `false` | |
| `Unit` | `()` | the empty value |

Conversions are explicit: `intToNumber`, `round`, `intToString`, …

Absence is expressed with `Option<T>`, conditions must be `Bool`, and every
conversion is explicit — values are never coerced.

## Arrays and tuples

```flint
let xs: Array<Int> = [1, 2, 3]
let pair: (Int, String) = (1, "one")      // tuple: 2+ elements
```

## Records

Record types are structural when anonymous and nominal when named:

```flint
type Point = { x: Number, y: Number }
```

Values, shorthand, functional update, field access:

```flint
let p = { x: 1.0, y: 2.0 }
let name = "Ada"
let user = { name, age: 30 }          // { name } means { name: name }
let q = { ..p, y: 9.0 }               // copy p, override y (no mutation)
let px = p.x
```

Construction with a **named** type uses the type name (Rust-style; the brace
must open on the same line, and not in an `if`/`match`/`for` header):

```flint
let u = User { id: 1, name, email: None }
let d = Editor.Doc { id: 7 }          // qualified through a block/namespace
```

### Records are closed

A record type lists exactly its fields — there is no row tail. Assignability is
unification, not subtyping, so checking stays fast. To abstract over "any record
that has an `x`", pass the field (or a small projection function) as an explicit
parameter, or name a nominal type and program against it:

```flint
function getX(p: Point) -> Number = p.x
```

## Enums (algebraic data types)

```flint
enum Shape {
  Circle(Number),                        // positional payload
  Rect(Number, Number),
  Named { label: String, sides: Int },   // record payload
}

enum Tree<T> {                           // generic
  Leaf,
  Node { value: T, left: Tree<T>, right: Tree<T> },
}
```

The built-ins are ordinary enums:

```flint
enum Option<T>    { Some(T), None }
enum Result<T, E> { Ok(T), Err(E) }
```

## Module-level bindings

The same `let` used locally also defines module-level bindings — **one
binding form everywhere, always immutable**. At module scope the type
annotation is required (the binding is a declaration boundary, printed into
the `.fli`) and the left side is a single name (destructure locally):

```flint
export let maxTries: Int = 3
let cache: Map<String, Int> = Map.empty()   // private module binding
```

The initializer must be pure (module loading evaluates nothing observable).

## Functions

Signatures are **mandatory**: every parameter type and the return type. This
is what keeps type-checking per-declaration and fast.

```flint
function area(w: Number, h: Number) -> Number {   // block body
  w * h                                     // last expression is the value
}

function double(x: Int) -> Int = x * 2            // expression body with `=`

function ignore() -> Unit = ()                    // nullary
```

Generics with trait bounds:

```flint
function describe<T: Show>(x: T) -> String = `= ${show(x)}`
function dedupe<T: Eq + Hash>(xs: Array<T>) -> Array<T> { ... }
```

`return` exists for early exit, but idiomatic Flint uses the trailing
expression.

### Lambdas

JS-style arrow lambdas with parenthesized parameters; parameter types are
inferred from the expected function type; `_` discards a parameter:

```flint
let inc  = (x: Int) => x + 1
let add  = (a, b) => a + b               // types inferred from context
map(xs, (_) => 0)
```

### Calling functions — free functions and the pipe

Methods are ordinary free functions; there is no receiver-dot call syntax. Call
a function directly, or feed a value in with the pipe (`|>`), which splices the
left operand as the first argument:

```flint
map(xs, double)         // free-function call
xs |> map(double)       // == map(xs, double)
isEmpty(user.name)      // user.name is a field access; isEmpty is a call
```

### Operators as library aliases (fixity declarations)

User-facing operators like the pipe are **not grammar** — an operator is an
alias for a named binary function, declared PureScript-style with a fixity:

```flint
function applyTo<A, B>(x: A, f: (A) -> B) -> B = f(x)
export infixl 1 applyTo as |>          // Std.Function defines the pipe
```

```flint
xs |> filter(isEven) |> map(double) |> sum
```

`infixl` / `infixr` / `infix` declare associativity; the precedence digit
(0–9) orders user operators among themselves, below the built-in operators.
Operators resolve through ordinary imports/exports; the aliased function must
be binary.

## Operators

From lowest to highest precedence:

| Level | Operators | Notes |
| --- | --- | --- |
| user operators | declared by fixity (e.g. `\|>` from `Std.Function`) | lowest; ordered among themselves by declared precedence 0–9 |
| logical or | `or` | words, not `\|\|` |
| logical and | `and` | |
| equality | `==` `!=` | structural, via the `Eq` trait — one equality operator |
| comparison | `<` `<=` `>` `>=` | via `Ord` |
| concat | `++` | String/Array **only** |
| additive | `+` `-` | numeric **only** — `1 + "2"` does not compile |
| multiplicative | `*` `/` `%` | |
| unary | `-` `not` | |
| postfix | `?` `!` `f(…)` `.field` `[i]` | |

## Bindings and immutability

Flint is **immutable**: `let` bindings never change. Accumulation is
expression-based — `fold`/`map`/`filter`/recursion:

```flint
let x = 1
x = 2                 // compile error

let total = xs |> fold(0, (acc, x) => acc + x)   // accumulate with fold, not a counter
```

An inner `let` of the same name *shadows*; it does not mutate.

`let` also destructures with any irrefutable pattern:

```flint
let (lo, hi) = bounds(xs)
let { name, age } = user
```

Genuine mutation lives only in the std `Ref<T>` cell, whose operations all
return `Effect` — so pure functions physically cannot mutate:

```flint
function count(xs: Array<Int>) -> Effect<Int> = do {
  let r <- Ref.new(0)
  for x in xs { Ref.modify(r, (n) => n + x) }
  Ref.read(r)
}
```

## Conditionals

`if` is an expression and its condition must be a `Bool` (no truthiness):

```flint
let label = if score >= 60 { "pass" } else { "fail" }
```

An `if` used for its value requires `else`; without `else` it is only legal in
`Unit`/effect position.

## Pattern matching

`match` is an expression with **exhaustiveness checking** — a missing variant
is a compile error:

```flint
function area(s: Shape) -> Number {
  match s {
    Circle(r)           => 3.14159 * r * r,
    Rect(w, h)          => w * h,
    Named { sides, .. } => intToNumber(sides),   // `..` ignores other fields
  }
}
```

Pattern forms: wildcard `_`, literals, bindings, variants `Some(x)`, records
`{ name, age: a, .. }`, arrays `[first, ..]`, tuples `(a, b)`. Guards:

```flint
match xs {
  []           => "empty",
  [x] if x > 0 => "one positive",
  [x, ..]      => `starts with ${intToString(x)}`,
}
```

## Loops

The only loop is the **effect-only** `for`: its body has type `Effect<Unit>`
and the whole `for` is an `Effect<Unit>` — it sequences effects and cannot
mutate anything:

```flint
function printAll(xs: Array<String>) -> Effect<Unit> = do {
  for x in xs {
    println(x)
  }
  pure(())
}
```

For pure iteration, use `map`/`filter`/`fold`/recursion.

## Blocks as expressions

A brace block is an expression; its trailing expression is its value:

```flint
let y = {
  let a = f()
  let b = g(a)
  a + b
}
```

## Traits and implementations

Traits are Rust-syntax type classes with PureScript-style **coherence**: at
most one instance per (trait, type) program-wide, no orphans, no overlap —
resolution is a direct lookup.

```flint
trait Show<T> {
  function show(self: T) -> String
}

impl Show<Int> {
  function show(self: Int) -> String = intToString(self)
}

trait Eq<T> {
  function eq(self: T, other: T) -> Bool
  function neq(self: T, other: T) -> Bool = not eq(self, other)   // default method
}
```

`==` desugars to `Eq`, `<` to `Ord`. The curated std traits: `Eq`, `Ord`,
`Show`, `Hash`, `Functor`, `Monad`.

### Derived instances

`derive impl Trait<Type>` asks the compiler to generate the impl from the type's
structure (Rust's derive model — the compiler traverses the field/variant
names at derive time; no type-level machinery, no runtime reflection):

```flint
export type AppConfig = { export port: Int, export host: String }

derive impl Eq<AppConfig>
derive impl Encode<AppConfig>     // -> Json,           field by field
derive impl Decode<AppConfig>     // Unknown -> Result, field by field
```

A `derive` must live in the type's defining module; the derivable set is
curated (`Eq`, `Ord`, `Show`, `Hash`, `Encode`, `Decode`); generic types
auto-add per-parameter bounds; and a derive is an ordinary impl for
coherence purposes — deriving *and* hand-writing the same instance is a
compile error.

### Higher-kinded traits (HKT-lite)

A trait head may take a **type-constructor** parameter (`M<_>` reads
`M : Type -> Type`); impl heads fill holes with `_`:

```flint
trait Monad<M<_>> {
  function bind<A, B>(self: M<A>, f: (A) -> M<B>) -> M<B>
  function pure<A>(a: A) -> M<A>
}

impl Monad<Option<_>> { ... }
impl<E> Monad<Result<_, E>> { ... }
```

Constructor parameters are allowed *only* in trait heads and `_` holes *only*
in impl heads — kinds are declared, never inferred.

## Error handling

There are exactly three visible failure channels — nothing throws invisibly.

### `Option` and `Result`

`Option<T>` replaces `null`/`undefined`; `Result<T, E>` is recoverable
failure. Convert between them explicitly (`okOr(o, err)`, `ok(r)`).

### `?` — propagate

`expr?` unwraps `Ok`/`Some` or short-circuits the enclosing function (or
`do`) with the `Err`/`None`:

```flint
function parseLevel(raw: String) -> Result<Int, String> {
  let n = okOr(parseInt(raw), "not an integer")?
  if n < 0 or n > 10 { Err("out of range") } else { Ok(n) }
}
```

Error types must match **exactly** (no implicit conversion) — widen with
`mapErr(r, f)` first. Mixing `Option` into a `Result` context needs `okOr(o, e)`.

### `throws` — the exception effect (colored, like `async`)

`throws E` colors a function the way `async` does. Direct calls require the
caller to share the color; anywhere else, `try` discharges to a `Result`:

```flint
function decode(u: Unknown) -> AppConfig throws DecodeError {
  let port = int(u, "port")      // colored callee, colored caller: direct
  let host = str(u, "host")
  AppConfig { port, host }
}

let cfg = try { Ok(decode(u)) } catch (e: DecodeError) { Err(e) }   // Result<AppConfig, DecodeError>
```

`Std.Exception.throw(e)` raises; `async function … -> T throws E` is a
`Promise<T>` that may reject with the typed channel, discharged with a
`try { await e } catch (e: E) { … }` block. The channel is part of the function
type and the `.fli`; panics are never caught by `try`.

### `!` — unwrap or panic

The **only** crash channel, one greppable character:

```flint
let port = parseInt(env)!     // panics at runtime if Err/None
```

### The JS exception boundary

FFI bindings use the same `throws` coloring; the generated glue normalizes
raw JS failures into the typed channel:

```flint
import Std.Except (Except)     // type Except<T> = Result<T, JsError>

foreign function jsonParse(s: String) -> Json throws JsError   // body: companion .ffi.js

function config(s: String) -> Except<Json> {
  try { Ok(jsonParse(s)) } catch (e: JsError) { Err(e) }   // discharge the color: Result<Json, JsError>
}
```

Sync throws and async rejections are both the `throws JsError` coloring; an
effect that fails when *run* is `Effect<Except<T>>`.

## `do` — do-notation

`do { }` sequences any `Monad`. `let x <- m` is monadic bind, `let x = e`
is a pure binding, and the trailing expression (usually `pure(…)`) is the
result:

```flint
function pairSum(xs: Array<Int>, ys: Array<Int>) -> Option<Int> = do {
  let a <- first(xs)
  let b <- first(ys)
  pure(a + b)
}
```

For the four compiler-known monads — `Option`, `Result`, `Effect`, `Promise`
— `do` compiles to **flat JavaScript** (early returns, one thunk, native
`async/await`; never a closure chain). User-defined
monads work through the trait with a per-bind cost. An effect-only `for` may
appear on the spine of an `Effect` do block.

## Effects

Side effects are values of type `Effect<T>` — a deferred computation (a plain
thunk in JS). Building one runs nothing; the runtime runs `main`:

```flint
export function main() -> Effect<Unit> = do {
  println("hello")
}
```

## Promise

`async function` returns `Promise<T>`; `Promise` is **cold** (a rerunnable
description). `await` runs one; it binds tighter than `?`, so `await e?`
means "await, then propagate":

```flint
async function fetchUser(id: Int) -> Result<User, HttpError> = do {
  let resp <- httpGet(`/u/${intToString(id)}`)
  let user = parseUser(resp.body)?
  pure(user)
}

let u = await fetchUser(7)?          // (await fetchUser(7)) ?
```

Flint async functions resolve with `Err` — Promise rejection exists only at
FFI bindings, where it is firewalled into `Err`. Parallelism:
`Promise.all` / `Promise.both` (native `Promise.all`).

## Dynamic import and code splitting

`import(P)` in expression position is TypeScript's dynamic-import syntax,
made **type-safe and fallible** — each call site is a code-split point:

```flint
import Std.Import (ImportError)

async function open(root: Dom) -> Result<Unit, ImportError> {
  let m = await import(App.Editor)?
  m.mount(root)          // m : Module<App.Editor> — fully typed members
  Ok(())
}
```

- `import(P)` : `Promise<Result<Module<P>, ImportError>>` — a failed chunk
  fetch is an `Err`, never a hidden throw.
- `Module<P>` is the compiler-synthesized record of `P`'s exports, so member
  access is fully checked.
- The module path must be statically known.
- Chunk naming, prefetch/preload, and retry/timeout policy are build
  configuration (`flint.json` `splitting`), not syntax.

## Foreign functions (FFI)

Flint has **one** interop mechanism (the PureScript model): `foreign` members
implemented by a sibling companion file (`Geo.flint ↔ Geo.ffi.js`). npm and
browser APIs are consumed the same way — the companion imports the package
and exports typed shims:

```flint
export foreign type GeoWatch                       // opaque foreign type
export foreign async function currentPosition(timeoutMs: Int) -> Coords throws JsError
export foreign let lastKnown: Effect<Option<Coords>>
foreign function jsonParse(s: String) -> Json throws JsError
```

```js
// Geo.ffi.js — developer-owned ESM; imports npm/browser APIs freely
export const jsonParse = (s) => JSON.parse(s);
export const currentPosition = (ms) => new Promise(/* … may reject … */);
```

Companion exports are **verified at compile time**; the companion's top level
must be declarations-only (preserving tree-shaking). There is no `@flint/runtime`
package (PRIM model): a companion builds `Some/None/Ok/Err` and a `fromNullable`
one-liner inline, and imports only the panic/raise kernel from the shared
`Std.Prim` companion (`./std/prim.ffi.js`). An `Except`-shaped return gets its
catch/reject firewall generated in
the glue — the companion may throw and reject freely.

## Keywords

**Reserved:**
`module import as type enum trait impl function foreign async throws try catch
let return for in if else match do await derive and or not true false pure
export infixl infixr infix`

**Contextual** (reserved only inside their own form):
`from with`

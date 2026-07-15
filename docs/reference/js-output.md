# JavaScript output reference

Construct-by-construct mapping from Flint to emitted JavaScript. These shapes are
**normative**: a conforming compiler emits them at every optimization level
(entries carrying an explicit **Status** note describe spec'd behavior the
current compiler does not yet implement). The
guiding rule — *the output is the JavaScript you would have written by hand: no
framework, no wrappers, no bind chains for the built-in monads.* Readable output
is a headline feature, so source maps are trivial and stack frames resolve to the
originating `.flint`.

- Landing: [`../index.md`](../index.md)
- Surface syntax: [`./syntax.md`](./syntax.md)
- Checked-in goldens: [`examples/showcase.out.js`](../../examples/showcase.out.js),
  [`examples/ffi/Geo.out.js`](../../examples/ffi/Geo.out.js)

**There is no `@flint/runtime` package** (the PRIM model). Every runtime behavior
lives in the std module that owns it and is tree-shaken like user code:
`Some`/`None`/`Ok`/`Err` are emitted inline, `println` is `Std.Console`,
`parseInt`/`intToString` are `Std.Number`, and so on. The one irreducible kernel —
`FlintRaise`/`FlintPanic`/`normalizeRaise` (plus the `JsError` carrier and total
`safeShow` stringifier), which need shared class identity for the try/catch fence
and the FFI firewall — is the ~30-line companion of a tiny `Std.Prim` module
(`std/prim.ffi.js`). No scheduler, no VM, no class hierarchy.

## Bindings

| Flint | JavaScript |
| --- | --- |
| `let limit: Int = 10` (module scope) | `const limit = 10;` |
| `let name = user.name` (local) | `const name = user.name;` |
| `let (lo, hi) = bounds(xs)` | `const lo = …, hi = …;` (destructure) |

Every binding is immutable → every binding is `const`. Types erase entirely.
`Unit` values erase to `undefined`; a `Unit` return is just `return;`. An
identifier colliding with a JS reserved word is `$`-suffixed on emit (`class` →
`class$`); `.fli` interfaces and source names are untouched.

## Functions

```flint
function area(w: Number, h: Number) -> Number = w * h
async function fetchUser(id: Int) -> User { ... }
```
```js
function area(w, h) { return w * h; }
async function fetchUser(id) { ... }
```

Types exist only at compile time — parameters and returns erase completely. An
expression body becomes a single `return`. `async function` → JS `async
function`. The `async` marker is a calling-convention bit serialized in `.fli`,
not erasable sugar (see [async](#async--promise)).

## Records, tuples, arrays

```flint
type User = { id: Int, name: String }
let u = User { id: 1, name: "ada" }
let v = { ..u, name: "grace" }
let pair = (1, "x")
```
```js
const u = { id: 1, name: "ada" };
const v = { ...u, name: "grace" };
const pair = [1, "x"];
```

Record *types* erase; record *values* are plain object literals. Tuples are
arrays. Field access `p.x` is `.field`; tuple access indexes the array.

> **Status:** the current checker mis-types spread updates (`{ ..u, … }`); a fix
> is scheduled.

## Enums and construction

```flint
enum Shape { Circle(Number), Rect(Number, Number) }
let c = Circle(2.0)
```
```js
const Circle = (_0) => ({ tag: "Circle", _0 });
const Rect = (_0, _1) => ({ tag: "Rect", _0, _1 });
const c = Circle(2.0);
```

Tagged representation `{ tag, _0, _1, … }`. A **nullary** variant is emitted as
a module-level constant — `const None = { tag: "None" };` — though expression
positions may also construct fresh `{ tag: "None" }` objects. Record-payload
variants carry named fields next to `tag`:

| Flint | JavaScript |
| --- | --- |
| `Some(x)` / `None` | `{ tag: "Some", _0: x }` / `{ tag: "None" }` |
| `Ok(x)` / `Err(e)` | `{ tag: "Ok", _0: x }` / `{ tag: "Err", _0: e }` |
| `Node { value, left, right }` | `{ tag: "Node", value, left, right }` |

Abstract types make no runtime difference — hiding is purely a checker/interface
concern; the record is still `{ id, balance, pin }` and the enum still `{ tag,
_0 }`, with no boxing or wrappers.

## match

```flint
match self {
  Circle(r)  => 3.14159 * r * r,
  Rect(w, h) => w * h,
}
```
```js
switch (self.tag) {
  case "Circle": { const r = self._0; return ((3.14159 * r) * r); }
  case "Rect":   { const w = self._0, h = self._1; return (w * h); }
}
```

Flat enum matches are one `switch` on `.tag`. Nested patterns, literals, tuples,
and records compile to a **decision tree** of `if`/`const` chains. Guards become
an `if` inside the arm. Exhaustiveness was already proven by the checker, so no
default arm is emitted for closed enums.

## if, lambdas, interpolation

| Flint | JavaScript |
| --- | --- |
| `if c { a } else { b }` (expression) | `(c ? a : b)`, or an IIFE block when multi-statement |
| `if c { a } else { b }` (statement/tail) | `if (c) { … } else { … }` |
| `(acc, s) => acc + area(s)` | `(acc, s) => acc + area(s)` |
| `(x: Int) => { … }` | `(x) => { … }` |
| `` `total = ${numberToString(t)}` `` | `` `total = ${numberToString(t)}` `` |

Conditions are always `Bool` (no truthiness coercion). Templates emit
byte-identical to source.

## Operators

| Flint | JavaScript |
| --- | --- |
| `a + b`, `a * b`, … (numeric) | `a + b`, `a * b`, … (`Int / Int` truncates) |
| `a ++ b` (String) | `a + b` |
| `a ++ b` (Array) | `a.concat(b)` |
| `and` / `or` / `not` | `&&` / `\|\|` / `!` |
| `a == b` (primitives) | `a === b` |
| `a == b` (nominal type) | `Eq_Point.eq(a, b)` (the coherent instance) |
| `a < b` (nominal) | via the coherent `Ord` instance |
| `xs \|> fold(0.0, f)` | `fold(xs, 0.0, f)` — inlined, zero cost |
| `x \|> f` | `f(x)` — unary splice |

User operators are fixity aliases for named functions; after reassociation they
emit as plain calls. The pipe disappears entirely — `x |> f(y)` splices the left
operand as the first argument (`f(x, y)`); `xs |> f |> g` becomes `g(f(xs))`.

## Traits, impls, dictionaries

```flint
trait Area<T> { function area(self: T) -> Number }
impl Area<Shape> { function area(self: Shape) -> Number { ... } }
function totalArea<T: Area>(shapes: Array<T>) -> Number = ...
```
```js
const Area_Shape = { area(self) { ... } };

// monomorphic call site — direct, no lookup:
Area_Shape.area(c)

// bounded generic — the instance dictionary is threaded as a parameter:
function totalArea($Area, shapes) { ... $Area.area(s) ... }
totalArea(Area_Shape, shapes)
```

A `(trait, head type)` instance is a single shared object named `Trait_Head` — no
per-call allocation, no runtime search (coherence guarantees exactly one). A
bounded generic threads the dictionary as an ordinary leading parameter. `derive
impl Eq<Point>` generates the **same** dictionary shape as a hand-written impl. An
optional monomorphizing pass can inline dictionaries away entirely.

## Option / Result / `?` / `!`

`e?` is a tag check + early return — it never allocates or wraps:

```flint
function parseLevel(raw: String) -> Result<Int, String> {
  let n = okOr(parseInt(raw), "not an integer")?
  ...
}
```
```js
function parseLevel(raw) {
  const _r0 = (okOr(parseInt(raw), "not an integer"));
  if (_r0.tag === "Err") return _r0;     // (or "None" for Option)
  const n = _r0._0;
  ...
}
```

In an `async` function the early return resolves the promise with the `Err`;
inside a `throws E` function (context C9) `e?` on a `Result<T, E>` becomes `throw
new FlintRaise(_r0._0)`. `e!` unwraps or throws `FlintPanic`:

```js
const _r = parse(s);
if (_r.tag !== "Ok") throw new FlintPanic(_r);
const x = _r._0;
```

`!` is the only crash channel.

## throws / try — the exception coloring

```flint
foreign function jsonParse(s: String) -> Json throws JsError

function decodeUser(raw: String) -> Except<User> {
  let json = (try { Ok(jsonParse(raw)) } catch (e: JsError) { Err(e) })?
  ...
}
```
```js
import { FlintRaise, JsError, normalizeRaise } from "./std/prim.ffi.js";
import { jsonParse as __ffi_jsonParse } from "./Showcase.ffi.js";

// colored foreign binding: glue normalizes raw JS failures
function jsonParse(s) {
  try { return __ffi_jsonParse(s); }
  catch (e) { normalizeRaise(e); }
}

function decodeUser(raw) {
  const _r1 = (() => {
    try { return { tag: "Ok", _0: jsonParse(raw) }; }
    catch (_r0) {
      if (!(_r0 instanceof FlintRaise)) throw _r0;
      const e = _r0.value;
      return { tag: "Err", _0: e };
    }
  })();
  if (_r1.tag === "Err") return _r1;
  const json = _r1._0;
  ...
}
```

A `throws E` function is a **plain** JS function that throws `FlintRaise(e)`;
same-colored callers call it directly (zero overhead on the happy path — JS
exception propagation *is* the lowering). `try` is the one catch fence: it
catches **only** `FlintRaise`, re-throwing `FlintPanic` and foreign junk.
`Std.Exception.throw(e)` lowers to `throw new FlintRaise(e)`. See
[typed exceptions](../guide/10-typed-exceptions.md).

## async / Promise

```flint
async function loadUser(raw: String) -> Except<User> {
  let user = await fetchRemote(raw)?
  Ok(user)
}
```
```js
async function loadUser(raw) {
  const _r0 = await fetchRemote(raw);   // await, then ?
  if (_r0.tag === "Err") return _r0;
  const user = _r0._0;
  return { tag: "Ok", _0: user };
}
```

`async` functions are native `async function`s; `await` is native `await`. A
call in **run position** (the direct operand of `await`, or the RHS of a
do-block `<-` over Promise) lowers to `await f(x)` directly **only when the
callee is a statically-known `async function`** (native or foreign); every other
Promise-typed expression in run position lowers to `await e()`. `Promise<T>` as a
**value** is cold — a re-runnable `() => Promise` — so a call used first-class is
eta-wrapped with argument hoisting (`const _a = arg; () => f(_a)`) and referencing
an async function as a value adapts once (`(a) => () => f(a)`). `await e?` parses
as `(await e)?`. Flint async functions resolve with `Err`/`None` (via the same
early `return`); they reject only on `FlintPanic`. `async … throws E` rejects
with `FlintRaise(E)`, discharged by `try { await e } catch (e: E) { … }`.
Parallelism: `Promise.all` / `Promise.both` → native `Promise.all`. Bridge:
`Promise.run : Promise<Unit> -> Effect<Unit>` re-throws in-flight panics
out-of-band. See [async](../guide/12-async.md).

## Effect and do-notation

`Effect<T>` is exactly **one thunk** `() => …`; building it runs nothing.

```flint
function totalAreaViaRef(shapes: Array<Shape>) -> Effect<Number> {
  do {
    let acc <- Ref.new(0.0)
    ...
    Ref.read(acc)
  }
}
```
```js
function totalAreaViaRef(shapes) {
  return () => {                     // Effect = exactly ONE thunk
    const acc = Ref.new(0.0)();      // bind = run the effect
    ...
    return Ref.read(acc)();
  };
}
```

The four compiler-known monads have **normative flat lowerings** — never bind
chains. Recognition is an O(1) head-constructor check on the do block's expected
type (nominal identity, after import resolution); a conforming compiler may not
emit bind chains for these at any level:

| Flow monad | Normative lowering |
| --- | --- |
| `Option` / `Result` | flat early-return statements — same shape as `?` |
| `Effect` | ONE thunk `() => { … }` (laziness preserved; pure `let`s evaluate per run; a Unit-typed trailing expr → `e(); return;`) |
| `Promise` | ONE `async () => { … }` using native `await` (cold Promise) |
| user monad | dictionary `bind`/`pure` chain — one closure + one dict call per bind (documented cost) |

```flint
do { let a <- first(xs)
       let b <- first(ys)
       pure(a + b) }
```
```js
const _r0 = first(xs);
if (_r0.tag === "None") return _r0;
const a = _r0._0;
const _r1 = first(ys);
if (_r1.tag === "None") return _r1;
const b = _r1._0;
return { tag: "Some", _0: (a + b) };
```

`Ref` is the one place a JS reassignment is emitted: `Ref.new(v)` → `{ value: v
}`, `Ref.read(r)` → `r.value`, `Ref.write(r, v)` → `r.value = v`, `Ref.modify(r,
f)` → `r.value = f(r.value)` (each op is itself an `Effect`, so it is run with a
trailing `()`). See [effects](../guide/11-effects.md),
[do-notation](../guide/13-do-notation.md).

## for comprehension

`for x in xs { body }` is pure sugar for `map` — it executes nothing:

```flint
for s in shapes { area(s) }
```
```js
shapes.map((s) => area(s))
```

Iterating over effects merely **collects** them (`Array<Effect<Unit>>`);
sequencing is explicit library code. See
[for comprehensions](../guide/14-for-comprehensions.md).

> **Status:** compiler support for the comprehension form is landing separately;
> the current compiler rejects `for` in expression position (`E-PARSE`).

## Modules

```flint
module Auth.Session
import Std.String (isEmpty)
import Domain.UserId (UserId)      // type-only use → no runtime import
export function login(u: String) -> Option<Session> { ... }
```
```js
// auth/session.js
import { isEmpty } from "./std/string.js";
// Domain.UserId erased: only used in type position
function login(u) { ... }
export { login };
```

One Flint module = one ES module. Only `export` names land in the trailing
`export { … }`; private declarations are simply not exported — which is why
tree-shaking is a theorem. Type-only imports are erased **automatically**
(computed from actual uses, no `import type`). Re-exports lower to TS-shaped ESM;
`export { type User } from …` erases to nothing (no runtime constructor crosses).
See [modules](../guide/15-modules.md), [bundling](./bundling.md).

## Dynamic import (code splitting)

```flint
let m = await import(App.Editor)?
m.mount(root, doc)
```
```js
const _m0 = await __flintImport(
  () => import("/chunks/App.Editor.7c1d9e2f0a.js"),   // static string literal
  (ns) => ns,                                         // identity view: m.mount === ns.mount
  {}
);
if (_m0.tag === "Err") return _m0;                    // ? propagates ImportError
const m = _m0._0;
m.mount(root, doc);                                   // ns.mount — version/toolbar stay shakeable
```

Each `import(P)` site is a chunk boundary; a failed fetch is an `Err`, never an
unhandled rejection. `Module<P>` member access lowers to direct namespace field
access (`ns.mount`), never a re-projection — so tree-shaking holds across the
async split. See [code splitting](../guide/17-code-splitting.md) and the loader
protocol in [bundling](./bundling.md).

## Foreign members

A module's `foreign function`/`foreign let` members are backed by the sibling
companion `M.ffi.js`. An **uncolored** foreign binds directly — the companion
export *is* the body — and is re-exported by name; a **`throws`-colored** foreign
is imported raw (`__ffi_` prefix) and gets normalizing glue:

```flint
module App.Geo
export foreign async function currentPosition(timeoutMs: Int) -> Coords throws JsError
export foreign function distanceMeters(a: Coords, b: Coords) -> Number
export async function locate() -> Coords throws JsError { await currentPosition(5000) }
```
```js
import { normalizeRaise } from "./std/prim.ffi.js";
import { currentPosition as __ffi_currentPosition, distanceMeters } from "./Geo.ffi.js";

async function currentPosition(timeoutMs) {
  try { return await __ffi_currentPosition(timeoutMs); }
  catch (e) { normalizeRaise(e); }
}
async function locate() {                  // colored caller — propagation IS the lowering
  return await currentPosition(5000);
}
export { locate, currentPosition, distanceMeters };
// `foreign type` members emit NOTHING (type-only, erased).
```

The `async … throws` wrapper turns sync throws, rejections, and non-promise
returns into one typed `FlintRaise` rejection. A **sync** `Except<T>` foreign
wraps with the plain try/catch template; an `Effect<Except<T>>` foreign
try/catches inside the glue thunk — all funnel through `reifyJsError`
(`FlintPanic`-transparent, total stringification). An unreferenced non-`export`
foreign contributes no import binding (declaration-granularity shaking). This is
the [`Geo.out.js`](../../examples/ffi/Geo.out.js) golden. See
[FFI](../guide/16-ffi.md).

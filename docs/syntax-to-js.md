# Flint syntax ↔ compiled JavaScript

Side-by-side reference: every surface construct and the JavaScript the compiler
emits for it. The shapes here are **normative** (see `docs/compile-to-js.md` for
the full rules; `examples/showcase.out.js` and `examples/ffi/Geo.out.js` are the
checked-in goldens). Guiding rule: *the output is the JavaScript you would have
written by hand — no framework, no wrappers, no bind chains for the built-in
monads.*

## 1. Bindings

| Flint | JavaScript |
|---|---|
| `let limit: Int = 10` (module scope) | `const limit = 10;` |
| `let name = user.name` (local) | `const name = user.name;` |

Every binding is immutable → every binding is `const`. An identifier that
collides with a JS reserved word is `$`-suffixed (`class` → `class$`).
`Unit` values erase to `undefined`; a `Unit` return is just `return;`.

## 2. Functions

```flint
function area(w: Number, h: Number) -> Number = w * h

async function fetchUser(id: Int) -> User { ... }
```
```js
function area(w, h) { return w * h; }

async function fetchUser(id) { ... }
```

Types exist only at compile time — parameters and returns erase completely.
Expression bodies become a single `return`.

## 3. Records, tuples, arrays

```flint
type User = { id: Int, name: String }
let u = User { id: 1, name: "ada" }
let v = { ..u, name: "grace" }        // functional update
let pair = (1, "x")                    // tuple
```
```js
const u = { id: 1, name: "ada" };
const v = { ...u, name: "grace" };
const pair = [1, "x"];
```

Record *types* erase; record *values* are plain object literals. Tuples are
arrays. Field access is `.field`; tuple access indexes the array.

## 4. Enums and construction

```flint
enum Shape {
  Circle(Number),
  Rect(Number, Number),
}
let c = Circle(2.0)
```
```js
const Circle = (_0) => ({ tag: "Circle", _0 });
const Rect = (_0, _1) => ({ tag: "Rect", _0, _1 });
const c = Circle(2.0);
```

Tagged representation `{ tag, _0, _1, … }`. A nullary variant is a frozen
singleton `const None = Object.freeze({ tag: "None" })` — construction
allocates nothing. Record-payload variants carry named fields next to `tag`.

## 5. match

```flint
match self {
  Circle(r)  => 3.14159 * r * r,
  Rect(w, h) => w * h,
}
```
```js
switch (self.tag) {
  case "Circle": { const r = self._0; return 3.14159 * r * r; }
  case "Rect":   { const w = self._0, h = self._1; return w * h; }
}
```

Flat enum matches are one `switch` on `.tag`. Nested patterns, literals,
tuples, and records compile to a decision tree of `if`/`const` chains. Guards
become an `if` inside the arm. Exhaustiveness was already proven by the
checker, so no default arm is needed for closed enums.

## 6. if, lambdas, interpolation

| Flint | JavaScript |
|---|---|
| `if cond { a } else { b }` (expression) | `cond ? a : b` |
| `if cond { a } else { b }` (statement/tail) | `if (cond) { … } else { … }` |
| `(acc, s) => acc + area(s)` | `(acc, s) => acc + area(s)` |
| `` `total = ${numberToString(t)}` `` | `` `total = ${numberToString(t)}` `` |

## 7. Operators

| Flint | JavaScript |
|---|---|
| `a + b`, `a * b`, … (numeric) | `a + b`, `a * b`, … |
| `a ++ b` (String/Array concat) | `a + b` / `a.concat(b)` |
| `and` / `or` / `not` | `&&` / `\|\|` / `!` |
| `a == b` (primitives) | `a === b` |
| `a == b` (nominal type) | `Eq_Point.eq(a, b)` (the coherent instance) |
| `xs \|> fold(0.0, f)` (pipe-first) | `fold(xs, 0.0, f)` — inlined, zero cost |

User operators are fixity aliases for named functions; after reassociation
they emit as plain calls (the pipe disappears entirely).

## 8. Traits, impls, dictionaries

```flint
trait Area<T> { function area(self: T) -> Number }
impl Area<Shape> { function area(self: Shape) -> Number { ... } }

function totalArea<T: Area>(shapes: Array<T>) -> Number = ...
```
```js
const Area_Shape = {
  area(self) { ... }
};

// monomorphic call site — direct, no lookup:
Area_Shape.area(c)

// bounded generic — the instance dictionary is threaded as a parameter:
function totalArea(Area_T, shapes) { ... Area_T.area(s) ... }
totalArea(Area_Shape, shapes)
```

One instance per `(trait, type)` — coherence — is what allows the direct
`Trait_Head` naming with no runtime search. `derive impl Eq<Point>` generates
the same dictionary shape as a hand-written impl.

## 9. Option / Result / `?` / `!`

```flint
function parseLevel(raw: String) -> Result<Int, String> {
  let n = okOr(parseInt(raw), "not an integer")?
  ...
}
```
```js
function parseLevel(raw) {
  const _r0 = okOr(parseInt(raw), "not an integer");
  if (_r0.tag === "Err") return _r0;     // ? = flat early return
  const n = _r0._0;
  ...
}
```

`?` never allocates or wraps: it is a tag check + early return (in async
functions the early return resolves the promise with the `Err`; inside a
`throws E` function — context C9 — it becomes `throw new FlintRaise(_r0._0)`).
`x!` unwraps or throws `FlintPanic` — the only crash channel.

## 10. throws / try — the exception coloring

```flint
foreign function jsonParse(s: String) -> Json throws JsError

function decodeUser(raw: String) -> Except<User> {
  let json = (try { Ok(jsonParse(raw)) } catch (e: JsError) { Err(e) })?
  ...
}
```
```js
// colored foreign binding: glue normalizes raw JS failures
import { jsonParse as _raw_jsonParse } from "./showcase.ffi.js";
const jsonParse = (s) => { try { return _raw_jsonParse(s); } catch (t) { normalizeRaise(t); } };

function decodeUser(raw) {
  let _t0;
  try { _t0 = Ok(jsonParse(raw)); }
  catch (t) { if (t instanceof FlintRaise) _t0 = Err(t.value); else throw t; }
  if (_t0.tag === "Err") return _t0;
  const json = _t0._0;
  ...
}
```

A `throws E` function is a *plain* JS function that throws `FlintRaise(e)`;
same-colored callers call it directly (zero overhead on the happy path).
`try` is the one catch fence: it catches **only** `FlintRaise` — panics and
foreign junk always propagate. `Std.Exception.throw(e)` lowers to
`throw new FlintRaise(e)`.

## 11. async / Promise

```flint
async function loadUser(raw: String) -> Except<User> {
  let user = await fetchRemote(raw)?
  Ok(user)
}
```
```js
async function loadUser(raw) {
  const _r0 = await /* fenced */ fetchRemote(raw);   // C3: await, then ?
  if (_r0.tag === "Err") return _r0;
  const user = _r0._0;
  return Ok(user);
}
```

`async` functions are native `async function`s; `await` is native `await`.
`Promise<T>` as a *value* is cold — `() => nativePromise` — and `async …
throws E` is a promise that rejects with the typed channel, discharged by a
`try { await f() } catch (e: E) { … }` block inside an `async` function.

## 12. Effect and do-notation

```flint
function totalAreaViaRef(shapes: Array<Shape>) -> Effect<Number> {
  do {
    let acc <- Ref.new(0.0)
    for s in shapes { Ref.modify(acc, (n) => n + area(s)) }
    Ref.read(acc)
  }
}
```
```js
function totalAreaViaRef(shapes) {
  return () => {                       // Effect = exactly ONE thunk
    const acc = Ref_new(0.0)();        // bind = run the effect
    shapes.forEach((s) => { Ref_modify(acc, (n) => n + Area_Shape.area(s))(); });
    return Ref_read(acc)();
  };
}
```

The four compiler-known monads have **normative flat lowerings** — never bind
chains: Option/Result do-blocks are sequential early-return code (§9's shape),
Effect is one thunk, Promise is native async/await. Only a *user-defined*
monad pays for dictionaries: `M.bind(m, (x) => …)` right-nested closures.

## 13. Modules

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
export { login };
function login(u) { ... }
```

One Flint module = one ES module. Type-only imports are erased automatically.
Private declarations are simply not exported — which is why tree-shaking is a
theorem, not a heuristic.

## 14. Dynamic import (code splitting)

```flint
let m = await import(App.Editor)?
m.mount(root, doc)
```
```js
const _m0 = await __flintImport("app/editor");   // Ok(namespace) | Err(ImportError)
if (_m0.tag === "Err") return _m0;
const m = _m0._0;
m.mount(root, doc);
```

Each `import(P)` site is a chunk boundary; a failed chunk fetch is an `Err`,
never an unhandled rejection. Chunk naming/prefetch policy lives in
`flint.json`, not in the code.

## 15. The runtime (there is none — the PRIM model)

There is **no `@flint/runtime` package** (docs/proposals/js-alignment-revision.md
item 12). Every runtime behavior lives in the std module that owns it and is
tree-shaken like user code: `Some/None/Ok/Err` are emitted inline, `println` is
`Std.Console`, `parseInt`/`intToString` are `Std.Number`, and so on. The one
irreducible kernel — `FlintRaise`/`FlintPanic`/`normalizeRaise` (+ the `JsError`
carrier and total `safeShow` stringifier), which need shared class identity for
the try/catch fence and the FFI firewall — is the ~30-line companion of a tiny
`Std.Prim` module (`std/prim.ffi.js`). The split-chunk loader is separately
bundler-emitted (M9). There is no scheduler, no virtual machine, no class
hierarchy — compiled Flint is ordinary JavaScript that happens to have been
proven safe before it was emitted, and a hello-world bundle contains only what
it uses.

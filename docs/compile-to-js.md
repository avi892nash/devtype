# Flint → JavaScript lowering

Flint emits **readable, dependency-free ES modules**. The guiding rule: a Flint
construct lowers to the JS a careful human would write by hand, so the output is
debuggable and the source maps are trivial.

There is no runtime "magic": `Option`/`Result` are plain tagged objects, traits
become dictionaries passed as ordinary arguments, and `?` becomes
small, local control flow — no generators, no Promises where you didn't
write `async`. The only `try/catch` in emitted code lives inside generated
`Except` binding wrappers (and dev-mode trust assertions).

**JS reserved-word collisions.** Flint identifiers that collide with JS
reserved words (`class`, `new`, `delete`, `try`, …) are emitted with a `$`
suffix (`class` → `class$`). Purely a backend renaming; `.fli` interfaces
and source names are untouched.

---

## Core values

| Flint | JavaScript |
| --- | --- |
| `Some(x)` / `None` | `{ tag: "Some", _0: x }` / `{ tag: "None" }` |
| `Ok(x)` / `Err(e)` | `{ tag: "Ok", _0: x }` / `{ tag: "Err", _0: e }` |
| `Circle(r)` | `{ tag: "Circle", _0: r }` |
| `Node { value, left, right }` | `{ tag: "Node", value, left, right }` |
| `{ x: 1, y: 2 }` | `{ x: 1, y: 2 }` |
| `(a, b)` | `[a, b]` |

## Bindings & control flow

| Flint | JavaScript |
| --- | --- |
| `let x = e` | `const x = e` (always `const` — Flint is immutable) |
| `if c { a } else { b }` (expr) | `(c ? a : b)` or an IIFE block if multi-statement |
| `for x in xs { … }` (effect-only) | `for (const x of xs) { … }` — runs each effect; no accumulator |
| `Ref.new(v)` / `Ref.read(r)` / `Ref.write(r, v)` / `Ref.modify(r, f)` | `{ value: v }` / `r.value` / `r.value = v` / `r.value = f(r.value)` (the only place a JS `let`/reassignment is emitted) |
| `match` | `switch (v.tag)` with binding destructure |
| `a ++ b` | `a.concat(b)` (Array) / `a + b` (String) |
| `` `hi ${n}` `` | `` `hi ${n}` `` |
| `xs \|> f \|> g` | `g(f(xs))` — `|>` is a std operator alias (`infixl 1 applyTo as |>`), inlined at the call |
| `x \|> f(y)` | `f(x, y)` — the pipe splices the left operand as the first argument |

## The error operators

`expr?` lowers to a check-and-early-return:

```flint
let x = divide(a, b)?
```
```js
const _r = divide(a, b);
if (_r.tag === "Err") return _r;     // (or "None" for Option)
const x = _r._0;
```

`expr!` lowers to an unwrap that throws a Flint panic:

```flint
let x = parse(s)!
```
```js
const _r = parse(s);
if (_r.tag !== "Ok") throw new FlintPanic(_r);
const x = _r._0;
```

## Colored bindings — the glue normalizes the typed channel

A `foreign` binding colored `throws JsError` (sync or `async`) gets a glue
wrapper that **normalizes**: any raw JS failure becomes the typed channel
(`FlintRaise` carrying a `JsError`); colored callers propagate it natively,
and a `try { … } catch (e: E) { … }` block discharges it to `Result`. The shared helper
(a) never re-wraps `FlintPanic`/`FlintRaise`, and (b) stringifies totally
(`safeShow`; an evil `toString` cannot throw inside the catch):

```js
// std/prim.ffi.js — the Std.Prim kernel companion (the shared identity source)
function normalizeRaise(e) {
  if (e instanceof FlintPanic || e instanceof FlintRaise) throw e;
  throw new FlintRaise(new JsError(safeShow(e)));
}
function reifyJsError(e) {              // Effect<Except<T>> shape only
  if (e instanceof FlintPanic) throw e;
  return { tag: "Err", _0: new JsError(safeShow(e)) };
}
```

```flint
foreign function jsonParse(s: String) -> Json throws JsError   // companion: (s) => JSON.parse(s)
```
```js
// generated once in the glue of the binding's home module
function jsonParse(s) {
  try { return JSON.parse(s); }
  catch (e) { normalizeRaise(e); }
}
```

An `async … throws JsError` binding gets an **async-function** wrapper —
`async (…args) => { try { return await __f(…args); } catch (e) { normalizeRaise(e); } }`
— so sync throws, rejections, and non-promise returns all become one typed
rejection. `Effect<Except<T>>` bindings (fails when RUN) try/catch inside
the thunk body into `Result` via `reifyJsError`; `Effect<Unit>`-shaped
bindings discard the foreign return value (Unit erasure — a returned value
can never leak through a `Unit`-typed binding). An UNCOLORED binding is
asserted infallible: in `--dev` builds it is wrapped to raise
`FlintTrustError` if it throws or rejects (after the same panic re-throw);
release builds emit the raw binding (zero cost). All templates and the
trust-boundary rules: `docs/monads-and-effects.md` §4.

## Traits → dictionaries

```flint
function describe<T: Show>(x: T) -> String = `= ${show(x)}`
```
```js
function describe($Show, x) { return `= ${$Show.show(x)}`; }
// call site: describe(Show_Int, 5)
```

Because instances are coherent, the dictionary for each `(trait, type)` is a
single shared object — no per-call allocation, and an optional monomorphizing
pass can inline them away entirely.

## `do { }` — normative lowerings

`do` over a compiler-known monad MUST lower direct-style. This is spec
behavior, not an optimizer pass: recognition is an O(1) head-constructor
check on the do block's expected type (nominal identity, after import
resolution), and a conforming compiler may not emit bind chains for these at
any optimization level.

| Flow monad | Normative lowering |
| --- | --- |
| `Option` / `Result` | flat early-return statements (labeled-break block in non-tail position) — same shape as `?` |
| `Effect` | ONE thunk `() => { …sequential statements… }` (laziness preserved; pure spine `let`s evaluate per run; a Unit-typed trailing expression lowers to `e(); return;`) |
| `Promise` | ONE `async () => { … }` using native `await` (cold Promise) |
| user monad | dictionary `bind`/`pure` chain — one closure + one dictionary call per bind (documented cost) |

```flint
do { let a <- first(xs)
       let b <- first(ys)
       pure(a + b) }
```
```js
const _a = first(xs);
if (_a.tag === "None") return _a;
const a = _a._0;
const _b = first(ys);
if (_b.tag === "None") return _b;
const b = _b._0;
return { tag: "Some", _0: a + b };
```

Full before/after JS for all four plus the dictionary path:
`docs/monads-and-effects.md` §3.

## `async` / `await`

`async function` → JS `async function`; `Promise<T>` is **cold** (a re-runnable
description; canonical first-class form `() => Promise<T>`). The `async`
marker is a calling-convention bit serialized in `.fli` — NOT erasable
sugar. The guaranteed convention keeps the common path free: a call in **run
position** (the direct operand of `await`, or the RHS of a do-block `<-` bind
over Promise) lowers to `await f(x)` directly **only when the callee is a
statically-known `async function` (native or foreign)**; every other Promise-typed
expression in run position lowers to `await e()`. A call used first-class is
eta-wrapped at that point with argument hoisting
(`const _a = arg; () => f(_a)` — argument evaluation stays at the syntactic
call site); referencing an async function as a value adapts once
(`(a) => () => f(a)`). `await e?` parses as `(await e)?` (the grammar's
AwaitOperand excludes trailing `?`/`!`). `?` inside async still lowers to
early `return` of the `Err`/`None` value — Flint async functions resolve with
`Err`; they reject only on `FlintPanic` (a crash in flight). Bridge:
`Promise.run : Promise<Unit> -> Effect<Unit>` re-throws in-flight panics
out-of-band (`m().catch((e) => { setTimeout(() => { throw e; }, 0); })`).
Parallelism: `Promise.all` / `Promise.both` lower to native `Promise.all`.
Details: `docs/monads-and-effects.md` §5.

## `throws` / `try`

A `throws E` function compiles to a **plain JS function** that may throw
`FlintRaise(e)`; colored callers just call it (JS exception propagation IS
the lowering). A `try { … } catch (e: E) { … }` block compiles to an inline
try/catch that catches ONLY `FlintRaise` (re-throwing `FlintPanic` and foreign
junk), binds `e` to the raised value, and runs the catch block — both arms
producing the same type. `async … throws E` rejects with `FlintRaise(E)`; a
`try { await e } catch (e: E) { … }` block catches the rejection the same way.
Zero cost on the happy path.

## Foreign members (companion-file FFI)

A module's `foreign function`/`foreign let` members (see
[`docs/foreign-functions.md`](foreign-functions.md)) are implemented by the
sibling companion `M.ffi.js`. **Release** emit imports only the live members
and re-exports the `export` ones by name. An uncolored foreign binds directly
— the companion export *is* the body; a `throws`-colored foreign is imported
raw (`__ffi_` prefix) and gets its normalizing glue:

```flint
module App.Geo
export foreign async function currentPosition(timeoutMs: Int) -> Coords throws JsError
export foreign function distanceMeters(a: Coords, b: Coords) -> Number
export async function locate() -> Coords throws JsError {   // colored: direct call
  await currentPosition(5000)
}
```
```js
import { currentPosition as __ffi_currentPosition,
         distanceMeters } from "./Geo.ffi.js";
import { normalizeRaise } from "./std/prim.ffi.js";

// generated glue: async-function wrapper — sync throws, rejections, and
// non-promise returns all become one typed FlintRaise rejection.
async function currentPosition(timeoutMs) {
  try { return await __ffi_currentPosition(timeoutMs); }
  catch (e) { normalizeRaise(e); }
}

// colored caller — JS propagation IS the lowering:
async function locate() {
  return await currentPosition(5000);
}

export { currentPosition, distanceMeters, locate };
// `foreign type` members emit NOTHING (type-only, erased).
```

- A **sync** `Except<T>` foreign wraps with the plain try/catch template from
  "Except bindings" above; an **`Effect<Except<T>>`** foreign try/catches
  inside the glue thunk. All three shapes funnel through `reifyJsError`
  (FlintPanic-transparent, total stringification).
- An unreferenced non-`export` foreign contributes **no** import binding
  (declaration-granularity shaking); the bundler may rewrite a pure
  import+export pair to `export { x } from "./Geo.ffi.js"` before inlining the
  companion into the chunk.

**Dev builds** (`flint.json ffi.devAssertions`, forced off by `--release`) wrap
each foreign import once at module init with shallow boundary checks (building
the wrappers is pure — invariant A holds in dev too):

```js
import { distanceMeters as $f$distanceMeters } from "./Geo.ffi.js";
import { $ffi, $num, $recordOf } from "./std/prim.ffi.js";
const distanceMeters = $ffi("App.Geo.distanceMeters", $f$distanceMeters,
                            $num, [$recordOf("lat", "lon", "accuracy"),
                                   $recordOf("lat", "lon", "accuracy")]);
```

The dev wrapper additionally try/catches every **non-`Except`** foreign call
and taps every non-`Except` returned Promise (an undeclared throw/rejection
raises `FlintTrustError` — a `FlintPanic` subclass naming the binding and
prescribing `-> Except<T>` — not undefined behavior), checks records one
field-level deep, and shallow-freezes data-shaped arguments (see
foreign-functions.md §7). An assertion failure is the `!` channel — a
boundary-contract violation is a bug, not an `Err` — and every generated
firewall re-throws it. Release emit is the direct binding: zero overhead,
byte-identical to a build where assertions never existed.

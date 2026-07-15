# FFI: foreign functions

`foreign` is the only way JavaScript enters DevType. A module `M.dt` may have a
sibling companion `M.ffi.js` — an ES module you write and own — and the DevType
module declares typed `foreign` members backed by that file's same-named exports.

```devtype
module App.Settings
// App/Settings.dt  <->  App/Settings.ffi.js

import Std.Option (okOr)
import Std.Unknown (Unknown, asInt, asString, field)

// Unknown-shape data (parsed JSON) crosses as the opaque `Unknown`; a raw
// throw (bad JSON) is reified by the generated firewall into Err(JsError).
foreign function parseJson(raw: String) -> Unknown throws JsError

// A zero-arg effectful read is most natural as a `foreign let` — the export
// IS the Effect thunk.
export foreign let platform: Effect<String>

export type Settings = { export port: Int, export host: String }

export function decode(u: Unknown) -> Option<Settings> {
  do {
    let port <- asInt(field(u, "port"))
    let host <- asString(field(u, "host"))
    pure(Settings { port, host })
  }
}

export function load(raw: String) -> Result<Settings, String> {
  let u = (try { Ok(parseJson(raw)) } catch (e: JsError) { Err("bad json") })?
  decode(u) |> okOr("bad shape")
}
```

The companion is plain, honest JavaScript:

```js
// App/Settings.ffi.js — developer-owned ESM companion.
// Top level is declarations-only; exports match the module's foreign members
// 1:1 by name.

// foreign function parseJson(raw: String) -> Unknown throws JsError
// Throwing here is fine: the DevType side is throws-colored, so the generated
// firewall reifies the throw into Err(JsError).
export const parseJson = (raw) => JSON.parse(raw);

// foreign let platform: Effect<String>  — the export IS the thunk.
export const platform = () => globalThis.navigator?.platform ?? "unknown";
```

The audit surface for all interop in a program is exactly `grep -w foreign` plus
the glob `**/*.ffi.js`. Every JavaScript value crosses through one reviewed,
lintable file.

## The three declaration forms

```devtype
export foreign type Timer                                      // opaque type
export foreign function now() -> Effect<Int>                   // value member
export foreign let tickMs: Int                                 // value binding
```

- **`foreign function`** — an n-ary function whose body *is* the companion's
  same-named export. No `= "..."` binding — DevType functions are n-ary, so there is
  no currying and none of the `FnN`/`EffectFnN` adapter zoo.
- **`foreign let`** — a value backed by a same-named `export`.
- **`foreign type T<…>`** — an opaque nominal type. The generics list is its
  arity; it matches no companion export and emits nothing. It has no
  constructors, literals, matching, or field access until the *defining* module
  writes explicit `impl`s (whose bodies typically delegate to other foreign
  functions).

`export` composes in front of any of them; the companion contract does not
change.

## The companion contract, verified

The pairing is pure convention — `A/B/C.dt ↔ A/B/C.ffi.js`, same directory,
same basename, fixed `.ffi.js` suffix. There is no path syntax and no
configurable suffix, so the audit glob is the same in every project.

At check time the compiler runs a *syntactic* scan of the companion (it never
evaluates or type-infers the JavaScript) and compares the two export sets. Let `D`
be the declared foreign value names and `X` the companion's exports:

- `d` in `D` but not `X` — **E-FFI-MISSING**, with a nearest-name suggestion.
- `x` in `X` but not `D` — **W-FFI-EXTRA** (usually an accidentally-exported
  helper; severity is configurable).

```
error[E-FFI-MISSING]: foreign member `schedule` has no implementation in companion file
 --> src/Clock.dt:3:1
  |
3 | export foreign function schedule(ms: Int) -> Effect<Unit>
  | ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ declared here
  |
  = help: the companion exports `schedul` — a near-miss; rename the JS export to `schedule`
```

Binding is strictly 1:1 by name — there is no aliasing. You own the file; rename
it there. `foreign type` members need no export.

## The top level must be declarations-only

Loading a module must *bind names and evaluate nothing* — that is what makes
tree-shaking a theorem rather than a heuristic. The companion is concatenated into
the same chunk, so it obeys the same rule, enforced by a lint over top-level forms
only (**E-FFI-TOPLEVEL**). Function *bodies* are the trust zone and are never
linted — a `throw` inside a function body is expected and fine.

```
error[E-FFI-TOPLEVEL]: member access is never a pure initializer — it invokes getters / `valueOf` at chunk load
 --> Clock.ffi.js:3:8
  |
3 | console.log("init");
  |        ^
```

Allowed at top level: `import`; `export`; `function`/`async function`
declarations; `const` bound to a pure initializer (literals, arrays/objects of
those, arrow/function expressions); and class declarations without computed names
or static blocks. Banned: any call, `new`, control flow, top-level `await`, and
top-level `let`/`var`. The sanctioned pattern for module-local mutable state is a
pure `const` object whose *properties* are mutated only inside exported `Effect`
thunks:

```js
const _state = { last: null };                              // pure initializer
export const remember = (x) => () => { _state.last = x; };  // mutation inside the thunk
```

Because the top level is declarations-only, an unreferenced foreign
implementation is provably dead and drops from the chunk — declaration-level
tree-shaking reaches into your hand-written JavaScript.

## Fallibility is the `throws JsError` coloring

Interop adds nothing new to the error model. A foreign member that can fail
declares it exactly as a native function does, and the compiler generates a
normalizing firewall *once, at the binding*:

| Declared signature | What it means |
| --- | --- |
| `function f(…) -> T throws JsError` | may throw synchronously |
| `async function f(…) -> T throws JsError` | may reject and/or throw |
| `function f(…) -> Effect<Except<T>>` | may throw when the effect runs |

The companion stays one honest line that may throw or reject freely; the glue
turns any raw JS failure into the typed channel, so colored callers propagate it
and a `try { … } catch (e: JsError) { … }` block discharges it to a `Result`
(`Except<T>` is the alias `Result<T, JsError>`):

```devtype
export foreign async function currentPosition(timeoutMs: Int) -> Coords throws JsError

export async function locate() -> Coords throws JsError {
  await currentPosition(5000)      // colored: direct call, propagation is implicit
}
```

```js
// companion — rejecting is fine; the generated firewall reifies it into Err
export const currentPosition = (timeoutMs) =>
  new Promise((resolve, reject) => {
    navigator.geolocation.getCurrentPosition(
      (p) => resolve(toCoords(p)), reject, { timeout: timeoutMs });
  });
```

The error component of a foreign fallibility shape is fixed to `JsError` — a
custom error type there is **E-FFI-EXCEPT-SHAPE**. Convert in the catch arm with
`mapErr`; there is no implicit conversion. A binding *not* colored `throws` that
throws anyway is a trust-boundary violation — undefined behavior today, and
planned to be caught loudly in `--dev` builds (see the boundary-assertions note
below). See [Typed exceptions](./10-typed-exceptions.md).

## The boundary contract

A `foreign` signature is an *unchecked assertion* about the JavaScript — a typed
boundary the checker trusts on your word. The checker verifies the whole
program against it and verifies nothing inside the companion. You promise:

- **Purity** — a member that is not `Effect`/`Promise`/`throws` is deterministic,
  total, side-effect-free, and never mutates its arguments.
- **Representation** — every value matches the boundary table (an `Int` is a safe
  integer, a record is a plain object with exactly its declared fields, and so
  on). In particular, **`null`/`undefined` never crosses** where a DevType type is
  expected.
- **Immutability** — the companion never mutates a value it received from or
  returned to DevType.

> **Dev-mode boundary assertions: planned, not yet emitted.** The design is a
> `--dev` build that spot-checks representation at each crossing (shallow,
> O(1)-ish) and freezes data arguments, so a lie is loud at the boundary instead
> of undefined far away — while release builds bind the export directly,
> byte-identical to a build where assertions never existed. The runtime scaffold
> exists (the `$ffi` wrapper — which try/catch-converts an undeclared throw into
> `DevTypeTrustError` — and the `$num`/`$str`/`$recordOf` shape witnesses in
> `std/Prim.ffi.js`), but codegen does **not** emit calls to it yet: today every
> build binds foreign exports directly, and the witnesses are inert shape
> descriptors. The `ffi.devAssertions` config key is reserved for when
> this lands. The one boundary guarantee that **is** live today is the `throws`
> reification firewall (below): an undeclared throw from an infallible binding is
> undefined behavior now, not a caught `DevTypeTrustError`.

### Absence crosses as `Option`, not `null`

The sanctioned place JavaScript absence becomes `Option` is a one-line
`fromNullable` in the companion — strict `=== null`/`undefined`, never `== null`:

```js
const fromNullable = (x) =>
  x === null || x === undefined ? { tag: "None" } : { tag: "Some", _0: x };

export const lastKnown = () => fromNullable(_state.last);   // null | T -> None | Some(T)
```

### Unknown-shape data crosses as `Unknown`

Parsed JSON and message payloads have a shape known only at runtime. Declaring
`foreign function parse(s: String) -> MySettings throws JsError` would be
*over-trusting* — the payload shape is asserted, and bad server data becomes
undefined behavior in release. The sanctioned crossing is the opaque `Unknown`,
decoded with `Std.Unknown`:

```devtype
import Std.Unknown (Unknown, asInt, asString, field)
```

The shipped accessors return `Option` — absence is typed, never null:

```
asInt(u)    -> Option<Int>
asString(u) -> Option<String>
asNumber(u) -> Option<Number>
field(u, name) -> Unknown          // drill into a field; still Unknown
```

So `field(u, "port")` narrows a subfield, and `asInt(field(u, "port"))` decodes
it to `Option<Int>`. The `decode` function above chains these with `do` over
`Option`, ending in `Some(Settings { … })` only when every field is present and
the right type. `DecodeError` is the record `{ message: String }`.

## The PRIM model — no runtime package

There is no `@devtype/runtime` package. A companion builds the simple tagged shapes
*inline* — `Some(x)` is `{ tag: "Some", _0: x }`, `None` is `{ tag: "None" }`,
`unit` is `undefined` — exactly as the emitter does. The only thing it imports is
the irreducible kernel from the shared `Std.Prim` companion (the panic/raise
channel and its normalization glue), so `instanceof` fences compare against one
class identity. Every runtime behavior otherwise lives in the std module that owns
it and tree-shakes like your code.

## Consuming an npm package

You consume npm the same way — the companion imports the package and exports typed
shims for exactly the surface you use, so every third-party value passes through a
firewall you wrote:

```js
// Infra/Fs.ffi.js
import { readFileSync as rf, writeFileSync as wf } from "node:fs";
export const readFileSync  = (p, enc) => rf(p, enc);
export const writeFileSync = (p, data) => wf(p, data);
```

```devtype
module Infra.Fs
foreign function readFileSync(path: String, enc: String) -> String throws JsError
foreign function writeFileSync(path: String, data: String) -> Unit throws JsError
```

Packages a companion imports are declared in `devtype.json externals` with a
`sideEffects` marker. The companion is ESM only — `require`/`module.exports`,
`export default`, and `export *` are rejected at check time. An npm default export
is consumed *inside* the companion (`import pkg from "pkg"`) and re-exported as a
named shim.

## In JavaScript terms

`foreign` is DevType's only FFI mechanism, with an n-ary, immutable,
`Result`-typed boundary. Compared to what you already know:

- A `foreign` signature is a *typed assertion* about JavaScript — backed by a
  companion file you own, and the compiler verifies the export set exists (a
  missing export is a compile error, not a production
  `undefined is not a function`).
- Data of unknown shape is typed `Unknown` and narrowed with `Std.Unknown`
  decoders — runtime validation lives in the standard library, not a plugin.
- Rather than trusting a `sideEffects: false` *promise* to shake, DevType
  *lints* the companion's top level so shaking stays provable — even through your
  hand-written JavaScript.
- Fallibility is not a hidden `throws` — it is in the type (`throws JsError` or
  `Effect<Except<T>>`), and the compiler builds the try/catch firewall for you.

---

See also: [Errors as values](./09-errors-as-values.md) ·
[Typed exceptions](./10-typed-exceptions.md) · [Effects](./11-effects.md) ·
[Modules](./15-modules.md) · [interfaces reference](../reference/interfaces.md) ·
[std reference](../reference/std.md). Back to the [guide index](../index.md).

# Flint — Monads & Effects

This document specifies Flint's unified monad and effect system: the `Monad`
trait, the `do` lowerings, `Except` (exceptions as `Result`), cold `Promise`,
and and monad mixing without transformers.

One sentence of philosophy: **every effect in Flint is a value describing a
computation, and every runner is explicit** — `Effect` is run at `main` (or by
an event), `Promise` by `await`/the Promise machinery, and `Except` is just
data. The compiler guarantees that none of the four built-in monads costs
you a closure chain in the emitted JS.

---

## 1. The two-layer design

`Monad` is designed **twice, deliberately**:

1. **Language level.** `Monad` is a real trait in `Std.Control`. Users can
   implement it for their own types, and `do { let x <- m … pure(v) }` is
   one language feature that works generically over any instance via coherent
   dictionary passing — not four ad-hoc notations.
2. **Compiler level.** The compiler additionally KNOWS a closed set of
   instances — `Option`, `Result`, `Effect`, `Promise` — and lowers
   `do` over them **direct-style**: flat statements, no bind chains, no
   closures per bind.

**Recognition is spec behavior, not an optimizer pass.** A `do` block is
checked against an expected type `M<…>` obtained bidirectionally (the function
return type, a `let x: T =` ascription, or a known parameter type; no expected
type ⇒ `E-DO-AMBIG`, annotate). The checker expands top-level aliases
(non-recursive, O(alias depth)) and takes the HEAD CONSTRUCTOR. Recognition
compares the **resolved nominal identity** (`Std.Option`, `Std.Result`,
`Std.Effect`, `Std.Promise`) after import resolution — a user type that
merely shares a name is an unrelated constructor: it takes the dictionary
path and may carry its own `Monad` impl.

| Head ctor | Std instance | `do` lowering (NORMATIVE) |
| --- | --- | --- |
| `Option` | `impl Monad<Option<_>>` (Std.Control) | flat early-return / labeled-break statements |
| `Result` | `impl<E> Monad<Result<_, E>>` (Std.Control) | flat early-return / labeled-break statements |
| `Effect` | `impl Monad<Effect<_>>` (Std.Effect, native) | ONE thunk `() => { …sequential statements… }` (laziness preserved) |
| `Promise` | `impl Monad<Promise<_>>` (Std.Promise, native) | ONE `async () => { … }` using native `await` (cold, §5) |
| anything else | user `impl Monad<C<_>>` | dictionary `bind`/`pure` chain (honest cost, §7) |

If the head is in the known set, a conforming Flint compiler MUST emit the
corresponding direct-style lowering — it is **not permitted** to emit bind
chains for these, at any optimization level. Otherwise it resolves
`(Monad, head)` by hash lookup (`E-NO-MONAD` if absent) and emits the
dictionary lowering. Total added check cost: one head-constructor comparison
per do block. No whole-program pass, no Sufficiently Smart Optimizer,
anywhere in the story. (Contrast: PureScript's flat `do` output is an
optimizer artifact; unoptimized `purs` emits bind-closure chains.)

**The flat forms are the definition, not an equivalence.** For the known
four, the direct-style lowering in §3 IS the semantics of `do`; the
`bind`/`pure` reading is motivation, and the monad laws are the API contract
the std instances satisfy. This matters at one observable point: in an
`Effect`/`Promise` do block, **pure spine `let`s are evaluated per run** (they live
inside the thunk), not once at block-construction time. Panic timing,
and nontermination follow the
per-run reading. The dictionaries for the known four still exist as real std
values — explicit `bind(m, f)` calls work — `do` simply never consults them.

**Why two layers?** The trait alone gives semantics and extensibility but a
closure per bind; the known set alone gives fast JS but a closed, ad-hoc
feature. Together: one semantics (the laws), user extensibility with a
documented cost, and contractual handwritten-grade output for the four monads
that dominate real programs.

---

## 2. The Monad trait & HKT-lite

### The trait (Std.Control)

```flint
module Std.Control

// Functor is a separate curated trait (now spellable in-language):
export trait Functor<F<_>> {
  function map<A, B>(self: F<A>, f: A -> B) -> F<B>
}

export trait Monad<M<_>> {
  function pure<A>(x: A) -> M<A>
  function bind<A, B>(self: M<A>, f: A -> M<B>) -> M<B>
  function then<A, B>(self: M<A>, next: M<B>) -> M<B> = bind(self, (_) => next)   // default
}
```

All methods are **n-ary** (`bind(self, f)` is a real 2-argument function,
never curried — a key perf edge over PureScript). Monad laws (left/right
identity, associativity) are documented API contracts, not checked. The pipe
makes `m |> bind(f)` an ordinary call (`== bind(m, f)`). There is no supertrait machinery: `Monad` does
not "extend" `Functor`; std provides both impls per monad. This avoids
method-name-clash resolution rules and keeps trait lookup a flat
`(trait, head)` key.

**`pure` reachability.** `pure` is a reserved word that is additionally legal
as a method *declaration* name (TraitItem/ImplFn) — but Postfix `"." Ident`
is unchanged, so `m.pure(x)` / `Monad_Writer.pure(x)` does not parse. The
`PureExpr` elaboration is the only call surface: inside a do block it targets the
block's monad; outside, the expected type decides
(`let w: Writer<Int> = pure(x)` is the ascription escape; no expected type ⇒
`E-PURE-AMBIG`). Deliberate: `pure` stays a keyword everywhere else.

### HKT-lite: exactly two syntactic extensions

`Monad` abstracts a unary type constructor. Flint allows this in exactly two
places:

1. **Trait heads may declare constructor parameters:** `trait Monad<M<_>>`.
   `M<_>` declares `M :: Type -> Type`; `M<_,_>` declares
   `(Type, Type) -> Type`. Kinds are **declared syntactically, never
   inferred**.
2. **Impl heads may name a concrete constructor with `_` holes:**
   `impl Monad<Option<_>>`, `impl<E> Monad<Result<_, E>>`.

Nothing else: no type-level lambdas, no kind variables, no general kind
polymorphism, and — the deliberate line — **no constructor-kinded generics on
plain fns** (`function traverse<M<_>: Monad>` does not exist; it is a *syntax*
error, since `CtorHoles` exists only in trait heads). Generic-over-monad
combinators (`map`, `then`, future `sequence`-style helpers) live as DEFAULT
METHODS on the trait, checked once in the trait's scope.

### Kinding rules

- Every type parameter has a syntactically declared kind: `T :: Type`;
  `M<_> :: Type -> Type`; n holes = n-ary.
- Inside trait items, a constructor param `M` must appear **fully applied**:
  `M<T>` with exactly its hole arity (`E-KIND-ARITY`); bare `M` in type
  position is `E-KIND-UNAPPLIED`. Constructor params take no trait bounds in
  v1 (`E-KIND-BOUND`).
- Impl-head holes: hole count must equal the trait param's declared hole
  arity; concrete positions may mention the impl's first-order generics;
  holes are legal only at the top application level
  (`Monad<Result<Option<_>, E>>` is `E-KIND-NEST` — emitted by the PARSER,
  since `_` cannot occur inside a Type; the error surface matches the rule);
  the head must be a real declared constructor of exact total arity.
- Aliases in impl-head position expand BEFORE coherence keying:
  `impl Monad<Except<_>>` keys as `(Monad, Result)` and collides with the std
  instance — no special case needed.

### Coherence and sealing

Unchanged rules: global + canonical (one `impl Trait<Head>` program-wide), no
orphans (an impl lives in the module defining the trait or the head type),
O(1) `(trait, head-ctor)` hash lookup. One extension: uniqueness is per head
constructor **regardless of hole placement** — `Monad<Result<_, E>>` and a
hypothetical `Monad<Result<T, _>>` are duplicates (`E-COHERENCE-DUP`), so
lookup never keys on positions. `.fli` files carry impl coherence rows
unchanged (hole positions serialized in the row).

Coherence heads are **nominal only**, now enforced at parse time: `ImplTarget`
rejects tuple, record, and function-type targets (they were never valid keys —
`E-COHERENCE-HEAD`, moved to the parser for non-nominal targets). Structural
`Eq`/`Ord`/`Show` behavior for tuples and records is compiler-provided, not a
user impl; a nominal escape hatch (a std `Pair<A, B>`) is available if a
custom instance is ever needed.

Sealing of the four known instances is FREE via the orphan rule: `Monad`,
`Option`, `Result`, `Effect`, and `Promise` all live in std, so no user module
can legally re-impl any of them.

### Why this stays fast

Kinding is a per-declaration syntactic arity check — O(size of the
signature). No kind variables, no partial-application search, no
backtracking: a use-site head constructor is stripped in O(1), the instance
is one hash lookup exactly as today, and the (unique) impl's hole positions
tell which arguments feed `M`'s parameter — O(arity) unification. Nothing here
can trigger a whole-program pass. The exact thing that would break this —
constructor-polymorphic plain fns, which force dictionary-abstraction over
unknown constructors in every body — is the exact thing HKT-lite forbids.

---

## 3. `do` desugaring: the generic path vs the flat lowerings

For the known four, the direct-style forms below ARE the semantics (§1);
for user monads, `do` elaborates to `bind`/`pure` of the block's instance.
`pure(e)` is a real expression production (`PureExpr`); outside a do block it
elaborates against the expected type (`E-PURE-AMBIG` if unknown).

### 3.1 Result / Option → flat early returns (guaranteed)

```flint
function pairSum(xs: Array<Int>, ys: Array<Int>) -> Option<Int> {
  do { let a <- first(xs)
         let b <- first(ys)
         pure(a + b) }
}
```

What a naïve dictionary elaboration would be (and what Flint FORBIDS here):

```js
return Monad_Option.bind(first(xs), (a) =>
       Monad_Option.bind(first(ys), (b) =>
       Monad_Option.pure(a + b)));
```

Guaranteed output (tail position ⇒ plain returns):

```js
function pairSum(xs, ys) {
  const _a = first(xs);
  if (_a.tag === "None") return _a;
  const a = _a._0;
  const _b = first(ys);
  if (_b.tag === "None") return _b;
  const b = _b._0;
  return { tag: "Some", _0: a + b };
}
```

Non-tail position (a do block used as a subexpression) ⇒ a labeled-break block —
still flat, zero closures:

```js
let _f0;
_f0: {
  const _a = first(xs);
  if (_a.tag === "None") { _f0 = _a; break _f0; }
  const a = _a._0;
  /* … */
  _f0 = { tag: "Some", _0: a + b };
}
```

`?` in contexts C1–C5 (§6) emits these same statements. The `Err` payload
type must match the target's error type **exactly** (after alias expansion);
convert first with `mapErr(r, f)` — there is no implicit `From` conversion (§6,
§9).

### 3.2 Effect → ONE thunk, sequential statements (guaranteed magic-do)

```flint
function counter(xs: Array<Int>) -> Effect<Int> {
  do { let r <- Ref.new(0)
         for x in xs { Ref.modify(r, (n) => n + x) }
         Ref.read(r) }
}
```

```js
function counter(xs) {
  return () => {
    const r = Ref.new(0)();
    for (const x of xs) Ref.modify(r, (n) => n + x)();
    return Ref.read(r)();
  };
}
```

Each `<-` bind = one call of the bound effect inside the single outer thunk;
pure `let`s and `for` are deferred INTO the thunk — i.e. evaluated **per
run**, the normative semantics (§1). Honest cost note: sub-effects built by
std constructors (`Ref.new(0)`) still allocate their own inner thunks before
being called; the guarantee is "one OUTER thunk + flat statements",
eliminating the per-bind closure chain. `?` inside an `Effect<Except<T>>`
do block (C7) emits
`const _x = e(); if (_x.tag === "Err") return _x; const x = _x._0;` inside
the thunk.

**Unit erasure (normative).** `Unit` lowers to `undefined`, so a Unit-typed
trailing expression lowers to `e(); return;` — an `Effect<Unit>` thunk always
returns `undefined`, never the inner value. Likewise every generated
`Effect<Unit>` binding wrapper discards the foreign return value
(`(t) => () => { document.title = t; }`). So a foreign function that happens
to return a value can never leak it through a `Unit`-typed binding.

### 3.3 Promise → native async/await

```flint
// foreign, companion-backed:  export const fetchJson = (url) => fetch(url).then(r => r.json());
foreign async function fetchJson(url: String) -> Json throws JsError

// the caller is COLORED — direct style, implicit propagation:
async function loadProfile(id: Int) -> Profile throws JsError {
  let user  = await fetchJson(`/u/${intToString(id)}`)
  let posts = await fetchJson(`/u/${intToString(id)}/posts`)
  Profile { name: user.name, postCount: length(posts) }
}
```

```js
async function loadProfile(id) {
  const user  = await fetchJson(`/u/${intToString(id)}`);   // rejection = the typed channel:
  const posts = await fetchJson(`/u/${intToString(id)}/posts`);   // it just propagates
  return { name: user.name, postCount: posts.length };
}
// a NON-colored caller discharges the color (inside an async function):
//   let r = try { Ok(await loadProfile(7)) } catch (e: JsError) { Err(e) }   // Result<Profile, JsError> = Except<Profile>
```

The one `async () => { … }` **is** the cold representation (`() => Promise`),
so cold semantics and the flat body coincide. An `async function` body (sugar, §5)
lowers the same way minus the outer arrow. Note the calling-convention
asymmetry (§5): `fetchJson` is a statically-known **async item**, so a
run-position call is a direct `await fetchJson(…)`; `loadProfileF` itself is
a **plain function returning Promise** — its calls return thunks, so a caller's
run-position use lowers to `await loadProfileF(id)()`.

### 3.4 The `throws` coloring → straight-line code + one catch fence

Deep fallible pipelines (decoders, parsers, validators) do not use a wrapper
type at all. `throws E` is a **function-level exception effect, symmetric
with `async`**: it colors the function, the color propagates to callers, and
the discharge point is the `try` expression.

```flint
import Std.Exception (throw)

function decode(u: Unknown) -> AppConfig throws DecodeError {
  let port = int(u, "port")        // int : ... throws DecodeError — DIRECT call,
  let host = str(u, "host")        // caller is colored, propagation is implicit
  AppConfig { port, host }
}

// anywhere NOT colored with throws DecodeError:
let cfg = try { Ok(decode(u)) } catch (e: DecodeError) { Err(e) }   // Result<AppConfig, DecodeError>
```

```js
// a colored function is a PLAIN function that may throw the typed channel:
function decode(u) {
  return { port: int(u, "port"), host: str(u, "host") };   // zero allocations
}
// try { Ok(decode(u)) } catch (e: DecodeError) { Err(e) }  — the single catch fence:
let cfg;
try { cfg = { tag: "Ok", _0: decode(u) }; }
catch (e) {
  if (!(e instanceof FlintRaise)) throw e;    // panics/junk re-propagate
  cfg = { tag: "Err", _0: e.value };
}
```

The rules — each mirrors `async` exactly:

- **Coloring.** Calling a `throws E` function directly requires the caller
  to be `throws E` (same `E` after alias expansion — no implicit widening).
  Anywhere else the call must be handled in a `try { … } catch (e: E) { … }`
  block, whose two arms produce the same type (`E-THROWS-CTX` otherwise; a
  `try` block whose body cannot throw is `E-TRY-PURE`).
- **Raising.** `Std.Exception.throw : <E, A>(e: E) -> A throws E` — an
  ordinary std function, legal only in a matching colored context.
- **Async composition.** `async function f(...) -> T throws E` is a
  `Promise<T>` that may REJECT with the typed channel; `await f(x)` inside
  an `async … throws E` caller propagates, and a
  `try { await f(x) } catch (e: E) { … }` block discharges to `Result<T, E>`.
- **The channel is typed and visible.** `throws E` is part of the function
  type and the `.fli` row (a calling-convention fact, like the `async`
  bit). Nothing throws invisibly.
- **Panics stay panics.** The `try` fence catches ONLY `FlintRaise`;
  `FlintPanic` re-propagates — `!` remains the only crash channel.
- **`?` interplay (rule C9).** Inside a `throws E` function, `e?` on a
  `Result<T, E>` operand unwraps or throws — so `Result`-returning helpers
  compose into colored code without ceremony.
- **When to choose what:** `Result` + `?` when failure is *data* you pass
  around; `throws` when failure should *interrupt a pipeline* and be
  reified once at the boundary. A `try { … } catch (e: E) { … }` block converts
  one to the other; `Except<T>` (= `Result<T, JsError>`) is simply what such a
  block yields at the JS boundary.

### 3.5 User monads → the dictionary path (honest cost)

```flint
function logged(x: Int) -> Writer<Int> {
  do { let a <- tell("start", x)
         let b <- tell("doubled", a * 2)
         pure(b) }
}
```

```js
function logged(x) {
  return Monad_Writer.bind(tell("start", x), (a) =>
         Monad_Writer.bind(tell("doubled", a * 2), (b) =>
         Monad_Writer.pure(b)));
}
```

Cost, honestly: **one closure allocation + one dictionary-method call per
bind** (the coherent dictionary itself is a shared singleton — no per-call
allocation). This is exactly unoptimized PureScript `do`. It is acceptable
because it is opt-in — only user monads pay it — and the four monads that
dominate real programs are guaranteed flat.

---

## 4. `Except`: exceptions as Result

### The alias

```flint
// Std.Except
export type Except<T> = Result<T, JsError>
```

There is no second error mechanism: a JS exception is just an `Err`.

### Fallibility is the `throws` coloring; the glue normalizes the channel

A fallible binding is declared with the SAME `throws` coloring as native
functions (§3.4). The generated glue does not catch into `Result` — it
**normalizes**: any raw JS failure becomes the typed channel (`FlintRaise`
carrying a `JsError`), so colored callers propagate it and a
`try { … } catch (e: E) { … }` block discharges it (the error component is
always `JsError`; a foreign throw cannot be promised as a custom Flint error
type — convert in the catch arm with `mapErr`):

| Declared foreign signature | Generated glue | Foreign contract |
| --- | --- | --- |
| `function f(...) -> T throws JsError` | try/catch that re-throws `FlintRaise(toJsError(e))` | may throw synchronously |
| `async function f(...) -> T throws JsError` | **async-function** wrapper — sync throws, rejections, and non-promise returns all normalize into a `FlintRaise` rejection | may reject and/or throw |
| `function f(...) -> Effect<Except<T>>` | thunk whose BODY try/catches at run time into `Result` | may throw when the effect runs |

**The firewall reifies foreign failures only; `FlintPanic` always
propagates (normative).** A Flint callback passed INTO a wrapped binding may
panic via `!`; that panic is a JS throw that would otherwise be caught and
laundered into `Err`. Every generated catch handler therefore re-throws
panics first, and error stringification uses `safeShow` (a total stringifier
in the `Std.Prim` kernel companion; an evil `toString` cannot throw inside the
catch):

```js
// std/prim.ffi.js — the shared kernel companion every generated glue wrapper imports
function normalizeRaise(e) {
  if (e instanceof FlintPanic || e instanceof FlintRaise) throw e;  // never re-wrap
  throw new FlintRaise(new JsError(safeShow(e)));       // total stringifier
}
function reifyJsError(e) {                              // Effect<Except<T>> shape only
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
// call sites:  colored caller -> direct;  otherwise  try { Ok(jsonParse(s)) } catch (e: JsError) { Err(e) } : Except<Json>
```

```flint
foreign async function readFile(path: String, enc: String) -> String throws JsError
```
```js
// companion Fs.ffi.js:  export { readFile } from "node:fs/promises";
import { readFile as __readFile } from "./Fs.ffi.js";
async function readFile(path, enc) {
  try { return await __readFile(path, enc); }
  catch (e) { normalizeRaise(e); }        // rejection carries FlintRaise(JsError)
}
```

```flint
foreign function setItem(k: String, v: String) -> Effect<Except<Unit>>
```
```js
import { setItem as __setItem } from "./Storage.ffi.js";
const setItem = (k, v) => () => {
  try { __setItem(k, v); return { tag: "Ok", _0: undefined }; }   // Unit: foreign return discarded
  catch (e) { return reifyJsError(e); }
};
```

Any other return shape gets NO wrapper and asserts the binding cannot
throw/reject.

### The trust boundary and dev-mode assertions

A binding **not** colored `throws` that throws or rejects anyway is
**undefined behavior at the documented FFI trust boundary** — the same trust
class as any wrong type ascription on foreign code. It is caught LOUDLY in dev builds:
`flint build --dev` wraps every uncolored binding with a catch/reject
handler that raises `FlintTrustError` (a `FlintPanic` subclass) naming the
binding and prescribing the fix ("declare `throws JsError`"). Dev wrappers also
re-throw `FlintPanic` first, so a panicking Flint callback is never
misattributed to the binding:

```js
// --dev only; release emits the raw direct binding (zero cost)
function join(a, b) {
  try { return __path_join(a, b); }
  catch (e) {
    if (e instanceof FlintPanic) throw e;
    throw new FlintTrustError(
      "foreign function 'join' (App.Path) is declared infallible but threw; declare 'throws JsError'", e);
  }
}
```

Two further ascription clauses close the enumeration: (a) a record / array /
tuple ascription on a foreign value additionally asserts **plain own-data**
(no throwing getters/Proxies, no exotic iterators) — violation is the same
trust-boundary UB (`--dev` may shallow-validate foreign-returned records once
at the binding); (b) **effectFULness is ascription-trusted exactly like
fallibility** — an uncolored `readFileSync -> String` asserts "treat as
pure-enough"; declare `Effect<Except<String>>` to sequence it under `Effect`
(recommended for anything observably stateful).

This is a declaration bug surfaced by tooling, NOT a new crash channel:
**`!` remains the only crash channel in the language**, and pure Flint still
cannot throw — emitted Flint code contains zero `try/catch` outside binding
wrappers and `!`.

### `.fli` and ecosystem impact

The old "throws bit" row in `.fli` disappears; the return type IS the
fallibility interface. Changing a binding from `T` to `Except<T>` is a
signature edit and correctly ripples to importers; body/binding-string edits
stay free. `import(P) : Promise<Result<Module<P>, ImportError>>` already
followed this exact pattern (rejection reified to `Err`) — the special case
has become the general rule.

---

## 5. `Promise`: cold, native, zero-tax on the common path

**Decision: `Promise<T>` is COLD** — a re-runnable description of an
asynchronous computation, not a live Promise.

Why (in order of force):

1. **The shipped module system forces it.** Tree-shaking invariant C requires
   every non-Effect module-level `let` initializer to be pure and
   unobservable; a HOT `let x: Promise<T> = fetch(…)` would start I/O at
   module load, destroying the tree-shaking theorem and loader-dedup
   soundness. Cold keeps `Promise` values pure descriptions, symmetric with
   `Effect`.
2. The `flint.json` retry/timeout splitting policy and the existing
   `__flintImport(loader, …)` API already assume a re-runnable thunk.
3. PureScript `Aff` and Rust futures precedent; referential transparency:
   `let m = f(x)` then binding `m` twice runs it twice — stated semantics.

Weighed against: JS Promises are hot — mitigated to zero on the common path
by the calling convention below.

**Representation.** Canonical first-class form: `Promise<T>` =
`() => Promise<T>` (a thunk, same shape as `Effect` but async).

**Guaranteed calling convention** (spec-level, local, per-declaration —
syntactic, not an optimizer):

- `async function f(a: A) -> T` compiles to a plain JS `async function f(a)`. The
  `async` marker is a **calling-convention bit serialized in `.fli`** — it is
  surface sugar for the type (`(A) -> Promise<T>`) but NOT erasable: call sites
  need it. A plain `function g(a: A) -> Promise<T>` (e.g. a do block over Promise) compiles
  to a function *returning a thunk*.
- A call in **run position** — the direct operand of `await`, or the RHS of a
  do-block `<-` bind over Promise — lowers to `await f(x)` directly **only when the
  callee is a statically-known `async function` (native or foreign)**: native
  async/await, zero overhead, no thunk allocated. Every OTHER Promise-typed
  expression in run position lowers to `await e()` — one extra call frame,
  the entire cold tax on that path.
- A call of an async function used **first-class** (stored, passed, returned, in a
  collection) is eta-wrapped AT THAT POINT with **argument hoisting**:
  `const _a = expensivePure(x); const m = () => f(_a);` — argument evaluation
  (and its panics) stays at the syntactic call point; only the foreign call
  is deferred. Referencing an async function as a function value adapts once
  (`(a) => () => f(a)`), so all first-class `(A) -> Promise<T>` values are
  uniformly thunk-returning.

```js
const pending = () => fetchJson(u1);   // let pending = fetchJson(u1)   (stored, not run)
const _r = await pending();            // await pending  →  await e()
```

**Flint `async function`s never reject** — with one honest exception: a `!` panic
inside async code rejects the underlying Promise with the `FlintPanic` (JS
async semantics). `?`/`Err` always resolve normally. An `async … throws E` function rejects
with the TYPED channel (`FlintRaise(E)`) — propagated by colored callers,
discharged by a `try { await … } catch (e: E) { … }` block (§3.4, §4).

**Bridging:** `Promise.run : Promise<Unit> -> Effect<Unit>` fires an Promise from
an Effect context (event handlers, `main`) — fire-to-completion. It is typed
over `Unit` **deliberately**: an `Promise<Except<T>>` must handle its `Err`
layer first (match inside the do block, end in `pure(())`), so errors cannot be
silently discarded. In-flight panics are re-thrown out-of-band so the crash
channel stays loud rather than becoming an unhandled-rejection log line:

```js
// std/promise.ffi.js — Std.Promise companion (`Promise.run : Promise<Unit> -> Effect<Unit>`)
const run = (m) => () => {
  m().catch((e) => { setTimeout(() => { throw e; }, 0); });  // FlintPanic in flight => loud crash
};
```

**Parallel composition** (std, no grammar, no HKT):

```flint
Promise.all  : Array<Promise<T>>       -> Promise<Array<T>>
Promise.both : (Promise<A>, Promise<B>)  -> Promise<(A, B)>
```

lowering to `async () => Promise.all(xs.map((m) => m()))` and
`async () => Promise.all([a(), b()])` — this is the answer to the
sequential-fetch trap that a strictly sequential `do` would otherwise bake
in. `Promise.race`, cancellation/fibers (an AbortSignal-carrying variant vs a
Fiber API), and `Promise.share` (memoized one-execution sharing) are explicitly
future work.

Note this convention exactly reproduces the already-shipped `import(P)`
lowering: `await __flintImport(…)` in run position; loader thunks first-class.

---

## 6. Mixing monads without transformers: the `?` rule

**Monad transformers are rejected.** Reasons, in Flint priority order:
(1) *compile time* — transformer-generic code requires constructor-polymorphic
functions, which HKT-lite deliberately forbids, and type-argument towers
(`ExceptT<StateT<Effect, S>, E, T>`) that per-declaration signatures would
force users to WRITE at every boundary; (2) *runtime* — a closure per bind
per layer; (3) *comprehension* — contradicts "easier to read than any of
them". Instead: **concrete nestings** — `Promise<Except<T>>`,
`Effect<Result<T, E>>` — which mirror what the JS runtime actually is (a
Promise of a value, a thunk of a value), plus a precise `?` rule.

**Barrier rule.** `?` targets the innermost enclosing propagation boundary —
`DoExpr`, `LambdaExpr`, or the declaration body — and **never falls
through** one: a do block or lambda is a hard barrier (code inside an
Effect/Promise thunk or a lambda executes after the outer function has
returned, so outward propagation is unimplementable, not merely forbidden).
If the innermost boundary matches a context below, `?` targets it; if it
matches but the operand doesn't fit, that is `E-QMARK-TYPE`; if it matches no
context, `E-QMARK-CTX`. Each rule reads only the enclosing declaration's
signature and the do block's/lambda's checked type — per-declaration, local.

**No implicit error conversion.** The operand's error type must equal the
target's error type **exactly** (after alias expansion). There is no `From`
trait (§9) — convert explicitly with `mapErr(r, f)`, and `Option`-in-`Result`
with `okOr(o, e)` (unchanged, intentional). This keeps `?` a pure local
unification with zero instance lookups. `Except<T>` expands to
`Result<T, JsError>` before these rules apply, so the Result contexts cover
it.

The **exhaustive** list of legal contexts:

| # | Boundary | Operand | Targets |
| --- | --- | --- | --- |
| C1 | body of `function … -> Result<U, E>` | `Result<T, E>` | the function (early-return `Err`) |
| C2 | body of `function … -> Option<U>` | `Option<T>` | the function |
| C3 | body of `async function … -> Result<U, E>` (sugar for `Promise<Result<U, E>>`) | `Result<T, E>`; `await e?` is structurally `(await e)?` (grammar: AwaitOperand excludes `?`), so await runs first, then `?` | the async function (resolves with `Err`; never rejects) |
| C4 | `do` over `Result<_, E>` | `Result<T, E>` | the do block (its value becomes the `Err`) |
| C5 | `do` over `Option<_>` | `Option<T>` | the do block |
| C6 | `do` over `Promise<_>` whose result type is `Promise<Result<U, E>>` (resp. `Promise<Option<U>>`) | `Result<T, E>` (resp. `Option<T>`); `let x <- e?` with `e : Promise<Result<T, E>>` binds (awaits) first, then applies `?` | the do block (value becomes `pure(Err e)`) |
| C7 | `do` over `Effect<_>` whose result type is `Effect<Result<U, E>>` (resp. `Effect<Option<U>>`) | as C6, with Effect; `let x <- e?` runs the effect, then unwraps or short-circuits | the do block |
| C8 | body of a `LambdaExpr` whose checked return type is `Result<U, E>` / `Option<U>` (or, for an async-typed lambda position, the C6/C7 layered shapes) | as C1/C2 (resp. C6/C7) | the lambda (a `?` inside a callback lambda exits the *lambda*) |
| C9 | body of a function colored `throws E`, operand `e : Result<T, E>` | `T` — unwraps `Ok`, `throw`s the `Err` into the typed channel | the enclosing colored function (via the channel) |

Everywhere else `?` is **`E-QMARK-CTX`**: not in a pure function returning any
other type; not in a do block over a USER monad (no generic MonadError machinery
— use `match`); not at module top level.

```flint
// C3: async-function style — (await e)?, structurally
async function loadProfile(id: Int) -> Except<Profile> {
  let user  = await fetchJson(`/api/u/${intToString(id)}`)?
  let name  = (user |> field("name") |> asString |> okOr(JsError("bad name")))?
  Ok(Profile { name })
}
```

---

## 7. User-defined monads

Any nominal unary-headed type can be a Monad — implement the trait; `do`
works immediately (dictionary path, §3.5 cost):

```flint
module App.Writer

import Std.Control (Monad)

export type Writer<T> = { value: T, log: Array<String> }    // nominal ⇒ valid coherence head

export function tell(msg: String, x: Int) -> Writer<Int> = { value: x, log: [msg] }

impl Monad<Writer<_>> {                                   // HKT-lite impl-head hole
  function pure<A>(x: A) -> Writer<A> = { value: x, log: [] }
  function bind<A, B>(self: Writer<A>, f: A -> Writer<B>) -> Writer<B> {
    let next = f(self.value)
    { value: next.value, log: self.log ++ next.log }
  }
}

export function logged(x: Int) -> Writer<Int> {
  do {
    let a <- tell("start", x)
    let b <- tell("doubled", a * 2)
    pure(b)                       // Monad_Writer.pure — dictionary path
  }
}
```

Notes: `?` inside a user-monad do block is `E-QMARK-CTX` (no generic MonadError —
use `match`/`bind`). Outside a do block, `let w: Writer<Int> = pure(x)` reaches
the instance via ascription (§2). Cost: one closure + one dictionary call per
bind; the dictionary is a shared singleton. Coherence: one impl per head
constructor program-wide, orphan rule as always.

---

## 8. Parity: PureScript / Rust / TypeScript

| Axis | PureScript | Rust | TypeScript | Flint |
| --- | --- | --- | --- | --- |
| do-notation output | bind chains; flat only via optimizer (magic-do) | no user do-notation (macros only); `?`/await hard-wired flat | n/a | flat **by spec** for the known four; dictionary chain for user monads (documented) |
| Functions | curried (uncurrying optimizations needed) | n-ary | n-ary | n-ary — `bind(m, f)` is a real 2-arg call |
| JS exceptions | live inside Effect (`throwException`/`catchException`) | `Result` + `?`; panics separate | try/catch, untyped | reified at the **binding** into `Except<T>` = `Result<T, JsError>`; `!` is the only crash channel; panics are never reified |
| Promise rejection | Aff interpreter handles it | n/a | unhandled-rejection footgun | async try/catch firewall at the binding; Flint async fns resolve with `Err` (reject only on panic — a crash in flight) |
| Promise model | Aff: cold, fibers, cancellation, bracketing | cold futures, executor-polled | hot Promises | cold thunk over **native** Promises; run-position convention erases the thunk for statically-known async fns; no fibers yet |
| Parallelism | parSequence / parTraverse | join! / FuturesUnordered | Promise.all | `Promise.all` / `Promise.both` (native Promise.all); `race` future work |
| HKT | full higher kinds, superclasses, MPTCs+fundeps | none stable (GATs partial) | none | HKT-lite: ctor params on trait heads + hole impls; kinds declared, never inferred; decidable, one hash lookup |
| Error conversion at `?` | n/a | implicit via `From` | n/a | exact-match only; explicit `mapErr` (intentional — zero instance lookups) |
| Effect stacking | monad transformers | concrete nesting (`Result` in `async function`) | ad hoc | concrete nesting (`Promise<Except<T>>`, `Effect<Result<T,E>>`) + the C1–C8 `?` rule |

---

## 9. Intentionally not supported

- **Monad transformers.** See §6. Concrete nestings + `?` cover the real
  two-layer cases with zero lifting and zero towers.
- **General HKT.** No kind variables, no type-level lambdas, no
  constructor-kinded generics on plain fns, no higher-kinded bounds, no
  superclasses. The outlet for generic combinators is trait default methods.
  (Re-evaluate constructor-kinded function generics only with measured compile-time
  cost.)
- **`From`-based `?` conversion (Rust's implicit error widening).** Rejected.
  `From` is a two-parameter relation the single-head `(trait, ctor)`
  coherence key cannot express, and implicit conversion would make `?` an
  instance lookup instead of a local unification. `mapErr(r, f)` / `okOr(o, e)`
  are the explicit spellings — the same explicitness precedent as
  Option-in-Result.
- **Catching panics** (PureScript `catchException`, JS try/catch around app
  code). Rejected. A panic is not a value and has no typed channel; anything
  recoverable belongs in `Except`/`Result` at the boundary that can fail.
  Process-level supervisors are the only
  observers of a panic — and the binding firewalls re-throw `FlintPanic`
  precisely so this stays true (§4).
- **ST / runST** (pure-facade local mutation). Rejected — no effect may be
  laundered out of its type; local accumulation is fold/recursion, and
  genuine cells are `Ref` in `Effect`. Revisit only with measured evidence
  that fold-based code is a bottleneck the backend cannot flatten.
- **Hot Promise / top-level I/O.** A hot `Promise` would break the tree-shaking
  theorem; descriptions run at the edge, like Effect.
- **Generic MonadError / `?` in user monads.** `?` is exactly C1–C8; user
  monads use `match`/`bind`.

Open questions tracked for future revisions: Promise cancellation
(AbortSignal-carrying variant vs a Fiber API), `Promise.race`,
`Promise.share`/`Promise.memo`, `.context(msg)` sugar for `Except` ergonomics,
structural-Eq dep comparison (`useEffectEq`) and dep-completeness checking,
`useReducer`/`useCallback`/`memo`/`useSyncExternalStore`/`useTransition`/
`useImperativeHandle`/Suspense/RSC surfaces, a native error-boundary surface,
and a `ToJsx` trait for implicit `text`.
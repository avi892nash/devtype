# Flint — Foreign Functions (`foreign` + companion files)

This document specifies Flint's interop mechanism — its only one: **`foreign`
declarations backed by a hand-written companion JavaScript file** — the
PureScript FFI model, adapted to Flint's n-ary, immutable, `Result`-typed
invariants ([`docs/modules-and-bundling.md`](modules-and-bundling.md) §d).

The one-line contract: a Flint module `App/Geo.flint` may have a sibling
**companion** `App/Geo.ffi.js` — an ES module the developer writes and owns — and
the Flint module declares typed `foreign` members implemented by that file's
same-named exports. The compiler verifies the export set at check time, lints the
companion's top level so the tree-shaking theorem still holds, and (in dev builds)
asserts the representation contract at the boundary.

Everything here preserves the Flint invariants: per-declaration checking (the
companion is scanned syntactically, never type-inferred), full immutability
(mutation in glue lives inside `Effect`), no JS weirdness (`null` never crosses;
`fromNullable` is the firewall), and the error model (fallibility is declared in
the `throws JsError` coloring; the glue normalizes raw JS failures into the
typed channel, a `try { … } catch (e: E) { … }` block discharges; `!`/panic stays the only crash channel — and every generated
firewall is panic-transparent).

---

## 1. One interop mechanism

Every JS value enters Flint the same way: a typed `foreign` member implemented
by the companion `*.ffi.js` — a file **you** own, in your repo, reviewed with
your code. This uniformity is the audit story: one declaration form, one file
glob, one verifier, one firewall.

Decision guide:

- A single existing expression (`JSON.parse`, a global)? A one-line companion
  shim: `export const jsonParse = (s) => JSON.parse(s);`.
- A published package (`react`, `node:fs`)? The companion imports it and
  exports typed shims for exactly the surface you use.
- Adapting a browser API, wrapping a callback into an `Effect` thunk, or
  hand-tuning a hot pure function? That is the companion's home turf.
- **Need `new`?** Flint has no `new`. That is a one-line foreign:
  `export const mkThing = (a) => new Thing(a);` typed
  `foreign function mkThing(a: A) -> Effect<Thing>` if construction is observable
  (allocates shared mutable state, registers listeners, …), or plain
  `-> Thing` if the instance is a pure value.
- **Data of unknown shape** (parsed JSON, `postMessage` payloads)? Neither glue
  nor an over-trusting signature — cross as the opaque `Unknown` and decode with
  `Std.Unknown` (§4).

The trust discipline: the Flint signature is an **unchecked assertion** about
JS (like a `.d.ts`, like `unsafe` Rust), and the `throws JsError` coloring is
what keeps that trust from becoming an invisible crash channel. The audit
surface of an entire program is `grep -w foreign` plus the glob `**/*.ffi.js`.

---

## 2. Declaring foreign members

Three declaration forms (grammar: `ForeignDecl` in
[`grammar/flint.ebnf`](../grammar/flint.ebnf)); `export` composes in front like
any `Declaration`:

```flint
module App.Clock                       // App/Clock.flint  <->  App/Clock.ffi.js

export foreign type Timer                 // opaque type; needs NO export in the companion

export foreign function now() -> Effect<Int>                              // value member
export foreign function schedule(ms: Int, action: Effect<Unit>) -> Effect<Timer>
export foreign function parseClock(raw: String) -> Int throws JsError     // may throw: typed channel
export foreign async function fetchTime(url: String) -> Int throws JsError // Promise-backed, may reject
foreign let tickMs: Int                                        // private foreign
export foreign function readClockFile(p: String) -> Effect<String>
```

- **`foreign function`** — an n-ary function implemented by the companion's same-named
  export. No body, no `= "..."` binding: *the companion export is the body.*
- **`foreign let`** — a value implemented by a same-named `export let`.
- **`foreign type T<...>`** — an **opaque nominal type constructor**
  (PureScript's `foreign import data`). The `Generics` list *is* the arity
  declaration (`foreign type HashMap<K, V>` is arity 2 — Flint needs no kind
  syntax). Every parameter of a foreign type is **kind `Type`**; higher-kinded
  foreign types (PureScript's `(Type -> Type) -> Type`) are intentionally
  unsupported — consistent with the no-type-level-computation invariant (§10).
  It matches **no** companion export and emits nothing (type-only, erased).

**Composition rules.**

- `export` — exports the member; it appears in `Module<P>`, barrels, and the `.fli`
  like any other `export` member.
- **Fallibility — no marker; the return type declares it.** A member that may
  throw is colored `throws JsError`; one that may reject is
  `foreign async function … -> T throws JsError`; one that fails
  when its effect runs returns `Effect<Except<T>>`. The compiler generates the
  catch/reject firewall once at the binding (§6); call sites are ordinary
  monadic code (`?`/`do`/`match`).
- `async` — the Flint type is `(...) -> Promise<T>`; the JS export must return a
  `Promise` (§5). The marker is a **calling-convention bit** serialized in the
  `.fli` (§8): run-position calls of an async foreign are awaited directly.
  it with the existing walk, zero new machinery. If *every* foreign member of a
  module is server-pinned, the companion (and its `node:fs` import) never enters
  a client bundle. Mixed-env foreign members in one module are legal, but the
  companion travels wherever any live member goes — guidance: split the module,
  one companion per env.

**Checker restrictions.**

- **`E-FFI-BOUND` — no trait bounds on foreign generics** (`ForeignFn` generics
  and `ForeignType` params are parametric-only). Bounds would leak the
  dictionary-passing ABI into hand-written JS and pin it, blocking the
  monomorphizing pass reserved in [`docs/compile-to-js.md`](compile-to-js.md).
  The bound is *parsed*, then rejected in the checker, so the diagnostic names
  it and suggests the fix: take the operations as explicit function parameters,
  or wrap the foreign in a pure Flint `export function` that has the bound and passes
  methods in.
- **`E-FFI-ROW` — no row-tail records in foreign signatures.** A row variable
  (`{ x: Number | r }`) is a checker-only fiction with no stable JS
  representation; the representation table (§4) requires records to have exactly
  their declared fields. Wrap the foreign in a native function that carries the
  row-polymorphic signature.
- **`E-FFI-EXCEPT-SHAPE` — fallibility shapes carry `JsError`, nothing else.**
  Fallibility is declared with the `throws JsError` coloring (or
  `Effect<Except<T>>` for fails-when-run) (§6), checked
  AFTER alias expansion, error component fixed to `JsError`. A custom Flint
  custom error type on a foreign `throws` is rejected at the declaration —
  `foreign async function fetch(u: String) -> Result<Json, HttpError>` cannot be
  honored, because the generated firewall only ever produces `JsError`. Reify
  as `throws JsError` and convert in the catch arm with `mapErr` (there is no `From`
  trait; conversions are explicit).
- **`W-FFI-GENERIC-RETURN`** — a foreign function whose return type is a bare type
  variable (or an `Array<t>` / record field of one) is THE structural null-leak
  the dev assertions are powerless against: glue returning `undefined` for a
  missing key type-checks, passes `$opaque` (identity), and cannot even be
  null-checked (`t = Unit` legitimately *is* `undefined`). Fix-it: return
  `Option<t>` and use the container's own presence test
  (`m.has(k) ? Some(m.get(k)) : None` — see §4).
- **`W-FFI-PHANTOM`** — a foreign function with a type variable appearing **only** in
  the return type is unimplementable except by coercion or fabrication (it is
  `unsafeCoerce` in a trenchcoat). The one blessed coercion home is
  `Std.Unsafe.coerce<A, B>(a: A) -> B` (§4), which carries the suppression — so
  the grep surface for coercion is exactly `Std.Unsafe`.

**Opaque `foreign type` semantics.** `foreign type StrMap<V>` is usable anywhere
`AppType` is — signatures, generic instantiation, `.fli`. It has **no
constructors, no literals, no pattern matching, no field access, and no
`==`/`show`** until the *declaring module* (its orphan-rule home) writes explicit
`impl Eq<StrMap<...>>` / `impl Show<...>` whose method bodies typically delegate to
other foreign fns. The runtime representation is whatever the companion chooses —
except `null`/`undefined` (dev-asserted; convert nullable JS APIs at the edge with
`fromNullable`). Values cross by reference, untouched; Flint treats them as
immutable, so a genuinely mutable structure must expose its mutators as
`Effect`-returning foreigns (the `Ref` discipline). Calls are ordinary
free functions: `get(m, k)`, or `m |> get(k)` with the pipe.

`impl` methods may **not** be declared `foreign` directly; a one-line body
delegating to a module-level foreign function keeps `ImplDecl` untouched:

```flint
export foreign type StrMap<V>
export foreign function strMapEq<V>(a: StrMap<V>, b: StrMap<V>, eqV: (V, V) -> Bool) -> Bool

impl Eq<StrMap<Int>> {
  function eq(self: StrMap<Int>, other: StrMap<Int>) -> Bool = strMapEq(self, other, (a, b) => a == b)
}
```

---

## 3. The companion file

### Association: pure convention, no syntax

`A/B/C.flint ↔ A/B/C.ffi.js` — same directory, same basename, fixed `.ffi.js`
suffix. The dir-form `.../C/C.flint` pairs with `.../C/C.ffi.js`. There is
deliberately **no** `foreign module "./path"` header and **no** configurable
suffix:

- §b of the modules doc confines raw string specifiers to companion files —
  first-party Flint code is never addressed by string.
- The strict 1:1 pairing is what makes export verification a well-defined set
  comparison and makes chunk placement trivial: the companion is an appendage of
  its module, not a node in the module graph (§8).
- An explicit path invites N:1 shared glue and out-of-tree glue, which breaks
  per-module verification, per-declaration shaking, and owner-set chunking.
- Resolution is O(1) — no search. The fixed suffix keeps the audit surface one
  canonical glob (`**/*.ffi.js`) across every Flint project and cannot collide
  with compiled output `C.js` (PureScript's historical `Foo.js` problem).

Presence rules:

- Module declares ≥1 `foreign function`/`foreign let` but no companion exists →
  **`E-FFI-NOFILE`**.
- Companion exists but the module declares no foreign value members →
  **`W-FFI-ORPHAN`**; the file is ignored and **not bundled** (stale glue never
  silently ships).
- A companion may not be imported by another module's companion →
  **`E-FFI-CROSS-COMPANION`**. Share code via a plain relative helper `.js` file
  instead.

### ESM only — CJS and defaults rejected at check time

- `export default` → **`E-FFI-DEFAULT`**. Flint has no default exports anywhere;
  foreign members are named and a `.fli` needs stable names. Consuming an npm
  default is consumed *inside* the companion (`import pkg from "pkg"`) and
  re-exported as a named shim — companions are code *you* own.
- `require(...)` / `module.exports` / `exports.x =` → **`E-FFI-CJS`** (a targeted
  diagnostic: "companions are ES modules; import the CJS package with an ESM
  `import` statement and let the host interop rules apply").
- `export * from "..."` → **`E-FFI-EXPORT-STAR`**: the export set must be
  computable from the single file syntactically (mirrors "re-exports are shallow
  and explicit at every hop" — load-bearing for the fingerprint in §8).
- `export { x } from "./helper.js"` (relative) is allowed — the helper is pulled
  into the chunk and scanned. `export { x } from "npm-pkg"` →
  **`E-FFI-REEXPORT-BARE`**: an npm binding must pass through a shim you wrote,
  so the surface you trust is always code you own.
- Fails to parse as an ES module at all → **`E-FFI-PARSE`**.

### Verified exports (the purs check, made a compiler phase)

During `check(M)` the compiler runs a **syntactic ESM scan** of the companion
(es-module-lexer class: parse, walk top-level nodes only, never evaluate, never
type-infer JS — function bodies are opaque). ESM export names are statically
enumerable by the ES spec, so this is a set comparison, not analysis. Let D =
declared foreign *value* names, X = companion export names:

| Condition | Diagnostic |
| --- | --- |
| d ∈ D \ X (declared, not exported) | **`E-FFI-MISSING`** — names the file, the expected export, and a nearest-name suggestion |
| x ∈ X \ D (exported, not declared) | **`W-FFI-EXTRA`** — usually an accidentally-exported helper; un-export it. Severity configurable: `ffi.extraExports: "warn"\|"error"\|"allow"` |
| syntactic export declares **more** params than the Flint arity | **`W-FFI-ARITY`** (best-effort; suppressed under rest/default params; fewer params is legal JS arg-ignoring) |

**Arity scanning is defined for exactly two syntactic shapes:**
`export function f(...)` declarations and `export const f = <arrow or function
expression>` initializers (the dominant companion style). Any other initializer
(`export const f = pipe(g, h)`) records arity as the stable fingerprint token
`"unknown"` and suppresses `W-FFI-ARITY`. A destructured parameter (`f({a, b})`)
counts as **one** positional slot (matching `Function.length` semantics); a
trailing comma does not inflate the count.

**No async-mismatch diagnostic.** The scanner records whether an export is
syntactically `async`, but a declared-`async` foreign backed by a non-`async`
export (or vice versa) draws no static code: any expression can produce a
`Promise`, so the syntax is not evidence either way. The Promise/return
contract is enforced at runtime by the §7 dev-mode boundary assertions.

Binding is strictly **1:1 by name** — there is no `= "jsName"` alias. You own
the file: rename it there. Name identity is what keeps
verification a pure set comparison and drift mechanically detectable.
`foreign type` members require no export. A `default` export is never consumed.
Duplicate names are the ordinary redeclaration error (foreign members live in the
module's single namespace).

**Two refinements to the extra-export set (`X \ D`).** (1) An export whose name
matches a declared `foreign type` is **not** extra — a `foreign type T` may be
backed by a same-named companion class (its runtime representation), e.g.
`Std.Prim`'s `FlintPanic`/`FlintRaise` classes back the `foreign type`s of the
same name. (2) The `Std.Prim` **kernel companion** carries a fixed
**infrastructure allowlist** — the exports imported by generated glue and the
`--dev` firewalls, never declared `foreign` and never called from Flint:
`JsError`, `FlintTrustError`, `reifyJsError`, `toJsError`, `$ffi`, `$num`,
`$str`, `$recordOf`, `safeShow`, `panic`. These are exempt from `W-FFI-EXTRA` so
the kernel scans clean without weakening `ffi.extraExports` for user code (the
allowlist is scoped to `Std.Prim` alone). This is the sanctioned use of the
"explicit allow for kernel-infrastructure names" that `extraExports` anticipates;
ordinary modules still get the configured severity.

**Signature guardrails are for user glue.** The §2 type-level rulings
(`E-FFI-BOUND`, `E-FFI-ROW`, `E-FFI-EXCEPT-SHAPE`, `W-FFI-GENERIC-RETURN`,
`W-FFI-PHANTOM`) enforce the representation discipline on **hand-written user
foreign signatures**. The `Std.*` kernel is the trusted, dogfooded foundation
whose irreducible primitives intentionally bend them — `Std.Unsafe.coerce` IS
the blessed phantom (it carries the `W-FFI-PHANTOM` suppression, §4),
`Std.Exception.throw : <E, A>(e: E) -> A throws E` is the divergent `-> A`
channel, `Std.Array.fold`/`Std.Effect.run` return a bare accumulator/result by
nature, and `Std.Derive`/`Std.Prim` are compiler-generated derive/kernel glue —
so the signature lints are skipped for `Std.*` modules (their companions still
run the full set comparison and top-level lints).

```
$ flint check
error[E-FFI-MISSING]: foreign member `schedule` has no matching export in the companion file
  --> app/Clock.flint:6:1
   |
 6 | export foreign function schedule(ms: Int, action: Effect<Unit>) -> Effect<Timer>
   |     ^^^^^^^^^^^^^^^^^^ declared `foreign` here: App/Clock.ffi.js must `export` it
   |
  ::: app/Clock.ffi.js:1
   = note: companion exports found: now, parseClock, schedul, tickMs
   = help: `schedul` looks like a near-miss — rename the JS export to `schedule`
   = note: foreign names bind 1:1 to companion export names (no aliasing)

error: 1 error, 0 warnings (rechecked: App.Clock only — App.Clock.fli unchanged, 0 dependents)
```

### Companion imports

Static `import` declarations in a companion fall into three classes:

1. **Std companion helpers** — a relative import of a std module's own
   companion, e.g. `./std/prim.ffi.js` for the panic/raise kernel
   (`FlintRaise`/`FlintPanic`/`normalizeRaise`/`JsError`), sanctioned and
   side-effect-free by definition. There is no `@flint/runtime` package (PRIM
   model, §4): `Some`/`None`/`Ok`/`Err`/`unit` are built INLINE as their tagged
   shapes, and every other helper lives in the std module that owns it.
2. **Bare/npm/`node:` specifiers** — governed by `flint.json externals[]`
   `sideEffects` (default **effectful**), never shaken or reordered when
   effectful.
3. **Relative `.js` helpers** — pulled into the module's chunk and
   **transitively top-level-linted** (they execute at chunk load, so the theorem
   needs them clean too). They are not export-verified — only the companion
   carries the contract. Their scan digests participate in `check(M)`'s cache
   key (§8), so a helper edit that changes its top-level shape cannot ship
   behind a stale cache.

**`E-FFI-IMPORT-FLINT`** — a companion may not import a Flint module's emitted
output: that would create a bundler-invisible, type-invisible edge. Data flows
Flint → companion via arguments; never the reverse via imports. Because
per-module emit is textually indistinguishable from a helper, the rule is
enforced **syntactically and decidably**: a relative import whose basename
(minus `.js`) matches a sibling `.flint` module's basename, or whose resolved
path falls under `outDir`, is the error — with a note to rename the helper.
O(1) directory check, no build-graph consultation on the check path.

### `E-FFI-TOPLEVEL` — the top-level purity lint

The tree-shaking theorem (§f of the modules doc) rests on invariant A: loading a
module *binds names and evaluates nothing observable*. The companion is
concatenated into the same chunk, so it must obey the same invariant — enforced by
a static lint over **top-level forms only** (function/method bodies are the trust
zone and are deliberately not linted). In particular, `throw` inside a companion
**function body** is legal and expected — reifying it is exactly what an
colored declaration's generated glue is for (§6); the lint polices
load-time effects, never throw-freedom.

**Allowed at top level:**

- `import` declarations (per the classes above);
- `export` of the allowed declaration forms, and local `export { a, b as c }`;
- `function` / `async function` declarations (incl. generators) — declaring runs
  nothing;
- `const x = InitExpr`, where `InitExpr` is precisely:
  - literals (numbers, strings, booleans, `null`, regex — inside glue, `null` is
    legal *JS*; it just may never cross the boundary, §4);
  - template literals whose interpolations are **literal-derived** `InitExpr`;
  - array/object literals of `InitExpr` — identifier/string keys only; **no**
    computed keys, **no** spread-of-call, **no accessor (`get`/`set`)
    properties** (they smuggle deferred code into "plain data" and violate the
    record representation contract), and **no `__proto__` / `"__proto__"` key**
    (it sets the prototype, letting a lint-clean const carry inherited getters);
  - arrow / function / class **expressions** (defining runs nothing);
  - **bare** references to earlier top-level bindings. A reference to an
    **imported** binding is allowed *only bare* (aliasing) — never as an operand
    of an operator, a template interpolation, a member access, or a call.
    Rationale: operators and interpolation invoke `Symbol.toPrimitive` /
    `valueOf` / `toString` on foreign objects — arbitrary code at chunk load;
  - unary/binary/logical/conditional operators and parentheses over
    **literal-derived** `InitExpr` only (literals, and earlier `const` bindings
    that are themselves literal-derived);
- `class` declarations with none of: computed member names, static blocks,
  static field initializers outside `InitExpr`, or decorators (all four execute
  at definition time). The `extends` clause must be absent or a bare reference
  to an **earlier top-level class declaration** — a heritage *expression*
  (`extends f()`, `extends imported.Base`) evaluates at definition time and is
  rejected.

Global identifiers (`window`, `globalThis`, `process`, `navigator`, …) are
**not** "earlier top-level bindings", and member access is **never** an
`InitExpr` — so `export const key = window.KEY` is rejected.

**Banned (each named in its diagnostic):** any expression statement (calls,
IIFEs, assignments, tagged templates), `new`, control-flow statements, top-level
dynamic `import()`, **top-level destructuring** (`const { a } = expr` /
`export const [c] = arr` — it runs property gets / iteration at load, and an
exported form would make the export set non-enumerable; bind and export each
name explicitly), and **top-level `let`/`var`** — module-mutable *bindings* are
the hidden-state footgun. The sanctioned mutable-state pattern is a
load-time-pure `const` object whose *properties* are mutated only inside exported
`Effect` thunks / `Promise` work (mutation at **call** time is the trust contract's
business (§4), not the load-time lint's):

```js
const _state = { last: null };            // allowed: pure initializer
export const remember = (x) => () => { _state.last = x; };   // mutation inside the thunk
```

One in-body warning: `import("./relative")` inside a function body →
**`W-FFI-REL-DYNIMPORT`** (the file is concatenated into a chunk; a
runtime-relative specifier cannot be rebased).

**Top-level `await` is unconditionally `E-FFI-TLA`** and is NOT covered by the
opt-out: TLA makes the whole chunk async and breaks loader-dedup soundness (§i of
the modules doc), independent of side effects. Flint modules cannot have it;
companions cannot either, full stop.

```
$ flint check
error[E-FFI-TOPLEVEL]: companion top level must only declare and export { it runs at chunk load }
  --> app/Analytics.ffi.js:4:1
   |
 4 | sdk.init({ key: KEY });
   | ^^^^^^^^^^^^^^^^^^^^^^ top-level call — executes on import, defeating the tree-shaking theorem
   |
   = note: allowed at top level: import; export; (async) function declarations;
           `const` with a pure initializer (literal / array / object / arrow / function expression;
           operators only over literal-derived values; imported names only as bare aliases);
           class declarations without computed names, static blocks, decorators,
           or an `extends` expression
   = help: expose it as an Effect and sequence it from `main`:
             JS   :  export function initSdk() { return () => sdk.init({ key: KEY }); }
             Flint:  export foreign function initSdk() -> Effect<Unit>
   = help: or opt out (accepting load-time effects + whole-file retention): add
           "App.Analytics" to flint.json `ffi.allowUnsafeTopLevel` AND the first-line pragma
           /* flint-ffi: allow-unsafe-top-level */
   = note: docs/modules-and-bundling.md §f — invariant A is what makes shaking provable
```

**The opt-out (loud, both-sided, priced).** Requires BOTH a
`flint.json ffi.allowUnsafeTopLevel: ["App.Analytics"]` entry (central, reviewable
policy) AND the first-line pragma `/* flint-ffi: allow-unsafe-top-level */` in the
file (local visibility for whoever reads the JS). One without the other →
**`E-FFI-OPTOUT`**. Documented cost: the module joins §f's **governed exceptions**
(now three) — the companion ships **verbatim** (no member-level shaking: with
arbitrary top level, deleting an unreferenced export could delete an effect), it
is never hoisted or reordered across `Effect` boundaries, and if pulled into an
async chunk its effects run at chunk-load time, outside `main` — the same wording
and trust scope as effectful externals. The paired module's own pure Flint
declarations still shake normally. Last resort (e.g. registering a WASM module).

**Payoff of the strict lint:** because the companion's top level is
declarations-only, removing an unreferenced export provably cannot change
behavior — so **declaration-granularity tree-shaking extends into your
hand-written JavaScript** (absent `eval`, below). A dead `export foreign function`'s
implementation is dropped from the chunk; liveness over the scanner's local
reference graph keeps helpers used by live exports.

**`eval` disables the member-level shake (`W-FFI-EVAL`).** Function bodies are
the unlinted trust zone, so a live export could reach a syntactically
unreferenced sibling dynamically (`export const call = (n) => eval(n + "()")`),
which a local reference graph cannot see. If the scan finds `eval`, `Function`
used as a callee or constructor, or `with` **anywhere** in the companion or a
transitively-pulled helper, intra-file member dropping is disabled for that file
— it ships whole, and `W-FFI-EVAL` names the cost. Import-level shaking of the
module's other declarations is unaffected, and the file still passes
`E-FFI-TOPLEVEL`, so the load-time half of the theorem survives. (Every
production minifier bails on `eval` for exactly this reason.)

---

## 4. The boundary contract

### The purity trust contract (the `unsafe` of Flint)

A `foreign` signature is an **unchecked assertion**, exactly like `unsafe` Rust or
a PureScript FFI file: the checker verifies the entire program *against* it and
verifies nothing *inside* the companion. The checker ASSUMES; you PROMISE:

1. **Purity.** A foreign function whose return type is not `Effect`/`Promise` and which
   is not `throws`-colored (§6) is observably pure: deterministic, total, no side
   effects, no throw, no mutation of arguments. The optimizer and the
   tree-shaking theorem rely on this — calls may be reordered, deduplicated, or
   dropped if dead.
2. **Representation.** Every value produced matches the table below — in
   particular, never `null`/`undefined` where a Flint type is expected (`Unit` is
   the one type *represented as* `undefined`). Absence crosses as `Option` via
   `fromNullable`; unknown shape crosses as `Unknown` (below).
3. **Immutability.** Any value received from or already returned to Flint is
   frozen in spirit: the companion never mutates it (copy to modify) — and in
   dev builds, shallowly frozen in fact (§7). Internal mutable state is fine
   *iff* mutation happens only inside `Effect` thunks / `Promise` work.
4. **Fallibility honesty.** Any function that can throw — or return a rejecting
   Promise — MUST declare it: `throws JsError` (sync or async), or
   `Effect<Except<T>>` for fails-when-run (§6). An undeclared
   throw or rejection is a contract violation, and this is the one place §3.6's
   "nothing throws invisibly" guarantee is *conditional on trust*: **dev builds
   trap it at the boundary** (the wrapper try/catches every uncolored foreign
   call and taps every uncolored returned Promise; both — after first
   re-throwing `FlintPanic` — raise `FlintTrustError`, a `FlintPanic` subclass
   naming the binding and prescribing `throws JsError`); **release behavior is
   undefined** — a raw exception can escape past every `Result`, and a rejection
   can bubble as a silent `unhandledrejection`.
5. **Parametricity.** Values of generic type parameters and of opaque
   `foreign type`s pass through untouched — no inspection, no branching on their
   shape, no fabrication (see `W-FFI-PHANTOM`, §2).

Violating any obligation is unsound *in exactly one file* — the audit surface is
`grep foreign` plus `**/*.ffi.js`.

### Data-representation table (what the companion MUST accept / produce)

| Flint type | JS at the boundary |
| --- | --- |
| `Int` | `number`, `Number.isSafeInteger`; never `NaN`/±`Infinity` |
| `Number` | `number` (f64) |
| `String` | `string` |
| `Char` | `string` of exactly one **code point** (a surrogate pair has `.length === 2` but is one Char) |
| `Bool` | `true` / `false` (never a truthy stand-in) |
| `Unit` | `undefined` — the ONLY place `undefined` is legal; return the `unit` helper |
| `Array<T>` | dense JS `Array` of rep(T); never mutate in place (copy to modify) |
| `(A, B, …)` tuple | fixed-length JS `Array` `[a, b, …]` |
| record `{ a: A, … }` | plain object with exactly the declared own enumerable data fields — no extras, no class instances, no getters |
| enum (incl. `Option`/`Result`) | tagged object `{ tag: "Variant", _0, _1, … }` (positional) / `{ tag, …namedFields }` (record payload). NEVER hand-build — use the helpers |
| `Option<T>` | `{ tag: "Some", _0 }` / `{ tag: "None" }` via `Some`/`None`/`fromNullable` |
| `Result<T, E>` | `{ tag: "Ok", _0 }` / `{ tag: "Err", _0 }` via `Ok`/`Err` |
| `(A, B) -> C` function value | plain JS function of exactly that arity; NO currying. Right-assoc `A -> B -> C` is a function returning a function: `f(a)(b)` |
| `Effect<T>` | zero-arg function; invoking it performs the effect and returns rep(T); must not throw when run — unless the member is declared `Effect<Except<…>>`, where the generated wrapper owns the thunk and reifies the throw (§6) |
| `Promise<T>` | `Promise` resolving to rep(T); never rejects — unless the member is colored `throws JsError`, where the glue normalizes the rejection into the typed channel (§6) |
| `Ref<T>` | `{ value: rep(T) }`; read/write ONLY inside an Effect thunk |
| `Unknown` (`Std.Unknown`) | any JS value whatsoever, including `null`/`undefined` — the ONE type with no representation constraint; decode before use |
| `foreign type T<…>` | any JS value except `null`/`undefined`; opaque; not mutated after crossing (or mutators are `Effect` ops) |
| generic param `t` | opaque — pass through untouched (parametricity) |
| `JsError` | instance of the kernel `JsError` class (`new JsError(msg)` / `toJsError(e)`), imported from `./std/prim.ffi.js` |

### Companion-author helpers — the PRIM model

There is **no `@flint/runtime` package** (PRIM model,
docs/proposals/js-alignment-revision.md item 12). Every runtime behavior lives
in the std module that owns it and is tree-shaken like user code. A companion
builds the simple tagged shapes INLINE (exactly as the emitter does) and imports
only the irreducible kernel — the panic/raise channels and their normalization
glue — from the single shared `Std.Prim` companion, so `instanceof` fences
compare against ONE class identity:

```js
// The tiny tagged shapes: build them inline, no import needed.
//   Some(x) => { tag: "Some", _0: x }      None => { tag: "None" }
//   Ok(x)   => { tag: "Ok",   _0: x }      Err(e) => { tag: "Err", _0: e }
//   unit    => undefined
// The null firewall is a one-liner (strict === only, never `== null`, so the
// `document.all` HTML fossil is not misread as absent):
const fromNullable = (x) =>
  x === null || x === undefined ? { tag: "None" } : { tag: "Some", _0: x };

// The kernel — shared by identity across every emitted module:
import {
  JsError, toJsError,    // error normalization for glue that builds Result values itself
  reifyJsError, safeShow,// the generated firewall's catch path (§6): reify a JS throw/rejection
                         // to Err(JsError), with total (never-throwing) stringification
  FlintTrustError,       // FlintPanic subclass raised by --dev trust-boundary assertions (§7)
} from "./std/prim.ffi.js";
```

Operational definitions (load-bearing, so implementations cannot drift):

- `fromNullable(x) = (x === null || x === undefined) ? None : Some(x)` —
  **strict equality only**. The obvious `x == null` would also treat
  `document.all` (loosely `== null`, the last living HTML fossil) as absent.
- `toJsError(e)` — if `e instanceof JsError` returns it unchanged, otherwise
  `new JsError(safeShow(e))`. For glue that reifies its own failures as *data*
  (`Result` values built with the inline `Ok`/`Err` shapes).
- `reifyJsError(e)` — the shared catch path of every **generated** binding
  firewall (§6): re-throws `FlintPanic` (panics are never data), otherwise
  returns `Err(new JsError(safeShow(e)))`. All three wrapper templates funnel
  through it, so reification behavior cannot drift between them.
- `safeShow(v)` — a TOTAL stringifier: never throws, even on values whose
  `toString`/`Symbol.toPrimitive` would — an evil `toString` cannot throw
  inside a catch handler.
- `FlintPanic` is exported by the kernel for **emitted code and dev wrappers
  only** — glue must never throw it; the panic channel belongs to `!` and the
  boundary assertions. The same scope applies to `reifyJsError` and
  `FlintTrustError` (its subclass): they exist for generated firewalls and
  `--dev` wrappers; glue reifying its own failures uses the inline
  `Ok`/`Err` shapes plus `toJsError`.

Preferred pattern for a module's *own* enums: pass Flint constructor functions IN
as parameters, or keep boundary types simple (`Option`/`Result`/records) and
build their shapes inline.

The `./std/prim.ffi.js` kernel is an ordinary relative companion import, so a
companion stays unit-testable outside a Flint build under plain `node`.

### The null firewall

`fromNullable` is the **sanctioned crossing point** for `null`/`undefined` — the
audited, greppable place where JS absence becomes `Option`:

```js
export const lastKnown = () => fromNullable(_state.last);      // null | T  ->  None | Some(T)
export const findUser  = (id) => fromNullable(cache.get(id));
```

One precision note: for a container storing values of a **generic** type,
`fromNullable(m.get(k))` is wrong — `V = Unit` stores `undefined` as a legal
*present* value. Use the container's own presence test:

```js
export const get = (m, k) => (m.has(k) ? Some(m.get(k)) : None);
```

`toNullable` is the reverse door, for feeding an `Option` into a null-based JS
API. Nothing else may manufacture or leak `null`.

### Data of unknown shape — `Unknown` (the fourth sanctioned crossing)

Parsed JSON, `postMessage` payloads, and third-party callbacks have shapes known
only at runtime. Declaring `foreign function parse(s: String) -> MyRecord throws JsError` is an
**over-trusting signature**: the firewall reifies the throw, but the *payload*
shape is trusted — dev assertions evaporate in release, and bad server data
becomes undefined behavior. The sanctioned idiom (PureScript's `Foreign` +
simple-json; TypeScript's `unknown` + zod) is the std module `Std.Unknown`:

```flint
module Std.Unknown

export foreign type Unknown        // arity 0; rep: ANY JS value, incl. null/undefined

export enum DecodeError {
  TypeMismatch { expected: String, got: String },
  MissingField(String),
}

export foreign function asInt(u: Unknown)    -> Result<Int, DecodeError>
export foreign function asNumber(u: Unknown) -> Result<Number, DecodeError>
export foreign function asString(u: Unknown) -> Result<String, DecodeError>
export foreign function asBool(u: Unknown)   -> Result<Bool, DecodeError>
export foreign function field(u: Unknown, name: String) -> Result<Unknown, DecodeError>
export foreign function items(u: Unknown)    -> Result<Array<Unknown>, DecodeError>
export foreign function optional(u: Unknown) -> Option<Unknown>   // null/undefined -> None
```

Every decoder is itself a `foreign function` implemented in the std's own companion —
this facility is *built out of* the FFI it disciplines. (A decoder's
`Result<_, DecodeError>` is not a fallibility declaration — it is ordinary DATA
the companion constructs with `Ok`/`Err`, and the binding keeps the no-throw
obligation; the firewall shapes of §6 are only about the JS throw/reject
channel, and their error component is always `JsError`.) The canonical JSON
typing becomes:

```flint
import Std.Unknown (Unknown, asInt, field)

foreign function parseJsonRaw(s: String) -> Unknown throws JsError   // companion: (s) => JSON.parse(s)

function decodePort(u: Unknown) -> Result<Int, DecodeError> {
  let p = (field(u, "port")? |> asInt)?     // pipe + ?: failure is IN the type
  Ok(p)
}
```

(The `Json` type in older examples in
[`docs/type-system-and-errors.md`](type-system-and-errors.md) §3.6 reads as
`Unknown` in the shipped std.) `Unknown` is the one type whose representation is
unconstrained — which is exactly why nothing can be done with it except decode.

### Coercion — `Std.Unsafe`

There is deliberately no way to write an innocent-looking coercion: a foreign function
with a return-only type variable draws `W-FFI-PHANTOM` (§2). The one blessed,
warning-suppressed home is:

```flint
import Std.Unsafe (coerce)     // coerce<A, B>(a: A) -> B — the unsafeCoerce of Flint
```

so the grep surface for every coercion in a program is exactly `Std.Unsafe` —
the same greppability argument as `foreign` itself.

---

## 5. Effect & Promise conventions

Flint fns are **n-ary — no currying**. This is a deliberate simplification over
PureScript: the entire `Fn2..Fn10` / `EffectFn1..10` / `mkFn` / `runFn` adapter
zoo does not exist. The only two conventions left:

**Effect = one extra `()` layer.**
`foreign function f(a1: A1, …, an: An) -> Effect<T>` ⇒ the export is an n-ary function
such that `f(a1…an)` is PURE and returns a **zero-arg closure**; invoking the
closure performs the effect and returns rep(T). Only the thunk invocation is
sequenced by `Effect`; the call itself may be hoisted or dropped. (One
exception: for an `Effect<Except<T>>` member the compiler owns the thunk layer
— the export is the DIRECT operation, and the generated glue defers it and
try/catches at run time; see §6.)

```js
// foreign function schedule(ms: Int, action: Effect<Unit>) -> Effect<Timer>
export const schedule = (ms, action) => () => setTimeout(() => action(), ms);
//                       ^ pure n-ary call    ^ the thunk: runs on Effect sequencing
```

A **zero-arg effectful op** is more natural as a `foreign let` — the export *is*
the thunk (mirroring `export let installPolyfills: Effect<Unit>` in the modules
doc):

```flint
export foreign let now: Effect<Int>
```
```js
export const now = () => Date.now();
```

(Style: a zero-param `foreign function f() -> Effect<T>` forces the double-thunk
`() => () => ...`; prefer the `foreign let` form.)

**Promise = a Promise-returning export.**
`foreign async function f(...) -> T` ⇒ Flint type `(…) -> Promise<T>`; the export returns
a `Promise` of rep(T) (for a `throws JsError` coloring, a Promise that may
also reject — the glue normalizes the rejection into the typed channel, §6). `Promise` is **cold** as a first-class value (a re-runnable
`() => Promise` thunk), but the `async` marker makes a foreign a
statically-known *async item*: a run-position call lowers to a direct
`await f(x)` — no thunk allocated; used first-class it is eta-wrapped to the
cold form like any async function
([`docs/monads-and-effects.md`](monads-and-effects.md) §5). The marker is
serialized in the `.fli` (§8). An async foreign not colored `throws`
promises its Promise **never rejects**; anything that can reject must be
declared `foreign async function … -> T throws JsError` (§6).

Callbacks passed *into* glue follow the same rules from the other side: a
parameter of type `(Coords) -> Effect<Unit>` arrives as a function that returns a
thunk — call it as `onFix(c)()` (build the effect, then run it).

---

## 6. Errors: the `throws` coloring at the FFI boundary

The rules are the same as for native functions; `foreign` adds nothing new
to the model — that is the point. **Fallibility is the `throws JsError`
coloring** (or `Effect<Except<T>>` for fails-when-run), and the compiler
generates NORMALIZING glue ONCE, at the binding: raw JS failures become the
typed channel, colored callers propagate, and a `try { … } catch (e: E) { … }`
block discharges to `Result` (= `Except<T>`, the `Std.Except` alias, when
`E = JsError`). (This
section instantiates [`docs/monads-and-effects.md`](monads-and-effects.md)
§4 for companions.)

The glue trigger is exact — the error component is fixed to `JsError`:

| Declared foreign signature | Generated glue | Companion contract |
| --- | --- | --- |
| `function f(...) -> T throws JsError` | try/catch that re-throws `FlintRaise(toJsError(e))` | the export may throw synchronously |
| `async function f(...) -> T throws JsError` | an **async-function** wrapper: sync throws, rejections, and non-promise returns all normalize into one typed rejection | the export may reject and/or throw |
| `function f(...) -> Effect<Except<T>>` | a thunk whose BODY try/catches at run time into `Result` | the export may throw when the effect runs |

**Wrapper ownership — compiler glue, not companion code.** The
developer-authored `.ffi.js` stays plain JS that may throw and reject freely
(`throw` in a function body is legal and expected, §3). The compiler generates
the firewall in the glue between the Flint-facing symbol and the verified
companion export — wrapper generation runs AFTER export verification, keyed on
the Flint signature (§3) — using the identical templates from
[`docs/monads-and-effects.md`](monads-and-effects.md) §4. Throw-colored
paths funnel through the `Std.Prim` kernel's `normalizeRaise(e)` (never re-wraps
`FlintPanic`/`FlintRaise`; stringifies with the total `safeShow`); the
Effect shape funnels through `reifyJsError(e)`:

```js
// std/prim.ffi.js — the shared kernel companion every generated glue wrapper imports
function normalizeRaise(e) {
  if (e instanceof FlintPanic || e instanceof FlintRaise) throw e;
  throw new FlintRaise(new JsError(safeShow(e)));
}
function reifyJsError(e) {                              // Effect<Except<T>> only
  if (e instanceof FlintPanic) throw e;
  return { tag: "Err", _0: new JsError(safeShow(e)) };
}
```

The three templates, for `foreign function parse(s: String) -> Json throws JsError`,
`foreign async function fetchIt(u: String) -> Json throws JsError`, and
`foreign function setItem(k: String, v: String) -> Effect<Except<Unit>>`
(`__ffi_x` is the glue's renamed import of the companion export `x`):

```js
// sync throws-colored: normalize into the typed channel
function parse(s) { try { return __ffi_parse(s); } catch (e) { normalizeRaise(e); } }

// async throws-colored: an async-FUNCTION wrapper — sync throws, rejections,
// and non-promise returns all become ONE typed FlintRaise rejection
async function fetchIt(u) { try { return await __ffi_fetchIt(u); } catch (e) { normalizeRaise(e); } }

// effect shape: the generated thunk's BODY try/catches into Result at run time
const setItem = (k, v) => () => { try { __ffi_setItem(k, v); return Ok(undefined); } catch (e) { return reifyJsError(e); } };
```

- **Unit-typed results discard the companion's return value** (Unit erasure,
  monads doc §3.2): the `setItem` template calls `__ffi_setItem(k, v)` as a
  statement and returns `Ok(undefined)` — a generated `Effect<Unit>` /
  `Effect<Except<Unit>>` thunk always yields `undefined` in the payload slot,
  never the companion's value — a returned value cannot leak through Unit.
- **The Effect template owns the thunk layer.** For an `Effect<Except<T>>`
  member the companion exports the DIRECT n-ary operation (plain JS that may
  throw when called); the generated glue supplies the deferral and the run-time
  try/catch. (Contrast a plain `Effect<T>` member, where there is no glue layer
  and the companion writes the thunk itself — §5.)
- Where no glue is needed — an uncolored member in a release build — the glue
  may re-export the companion symbol directly (§8).

So the old "quarantine the throw inside your glue" ceremony disappears: the
companion is one honest line, and the failure channel is in the type —

```flint
export foreign function writeStore(k: String, v: String) -> Effect<Except<Unit>>
```
```js
// companion: the direct operation; throws when storage is full or denied —
// the generated wrapper reifies that throw when the effect runs
export const writeStore = (k, v) => localStorage.setItem(k, v);
```

**The declaration rule (`E-FFI-EXCEPT-SHAPE`).** The error component is
fixed to `JsError`: a custom Flint error type on a foreign `throws` is
rejected at the declaration — `foreign … throws HttpError` cannot be
honored, because the glue only ever produces `JsError`. Declare
`throws JsError` and convert in the catch arm with `mapErr(r, f)` (there is no
`From` trait; conversions are explicit). Nothing can mis-compose: the
`Effect<Except<T>>` shape says "fails when run", and `async … throws`
spells the rejection channel in the signature.

**Undeclared failure is a contract violation** (obligation 4, §4). A foreign
binding NOT colored `throws` that throws or rejects anyway is the same
documented trust-boundary UB. `flint build --dev` wraps every
uncolored foreign binding with an assertion that re-throws `FlintPanic` first
(a Flint callback's panic is never misattributed to the binding), then raises
`FlintTrustError` — a `FlintPanic` subclass — naming the binding and
prescribing the fix: declare `throws JsError` (§7). Release builds emit no
wrapper — a raw exception can escape past every `Result`, and a rejection can
bubble as a silent `unhandledrejection`.

**Panics are never reified.** `!` remains the only crash channel: every
generated catch handler re-throws `FlintPanic` before touching the channel
(the `normalizeRaise`/`reifyJsError` gates above), so a `!`-panic or a dev
boundary-assertion failure
inside a firewalled call crashes, exactly as it must. The firewall quarantines
the *JS throw/reject channel*, never the panic channel.

Call sites, concretely — a colored caller propagates for free; a
`try { await … } catch (e: E) { … }` block discharges at any uncolored boundary:

```flint
export foreign async function currentPosition(timeoutMs: Int) -> Coords throws JsError

export async function locate() -> Coords throws JsError {
  await currentPosition(5000)            // colored: direct, propagates
  Ok(c)
}
```

`await currentPosition(5000)?` groups as `((await currentPosition(5000)))?` —
await first, then `?` (grammar: `AwaitOperand` excludes the `?` postfix in
[`grammar/flint.ebnf`](../grammar/flint.ebnf) — the same grouping governs
`await import(P)?`). And because an async foreign is a statically-known async
*item*, the run-position call is a direct `await` — no thunk (§5).

---

## 7. Dev-mode boundary assertions (a Flint improvement over PureScript)

Purity and representation are trust, not proof — but representation is *cheaply
spot-checkable*. Dev builds wrap each foreign import binding with **shallow,
first-order, O(1)-per-crossing** checks derived from the signature. Gated at
**compile time** by `flint.json ffi.devAssertions` (default on for `flint dev`,
forced off by `flint build --release`); release emit binds the export directly —
no runtime flag, no dead wrapper, **byte-identical to a build where assertions
never existed**.

```js
// dev emit (release emits the plain named import instead)
import { parseDate as $f$parseDate, now as $f$now } from "./Date.ffi.js";
import { $ffi, $int, $optOf, $effOf, $opaque } from "./std/prim.ffi.js";

const parseDate = $ffi("App.Date.parseDate", $f$parseDate, $optOf($opaque));
const now       = $ffi("App.Date.now",       $f$now,       $effOf($int));
```

What is checked:

- **Primitives** by `typeof`: `Int` → `Number.isSafeInteger`; `Char` → exactly
  one **code point** (counted by code point, not `.length` — a surrogate pair is
  one Char); `Unit` → `=== undefined`; `Bool`/`String`/`Number` likewise.
- **Tag shapes**: `Option`/`Result`/enums → object with `tag` in the known
  variant set, and payload presence checked as **own-property presence**
  (`"_0" in v`), never `v._0 !== undefined` — `Some(unit)` is the legal value
  `{ tag: "Some", _0: undefined }` and must not false-panic.
- **Records — one level deep**: all required **own** fields present (no proto
  walk); additionally, each field whose *declared* type is a primitive or
  tag-shaped (`Option`/`Result`/enum) is typeof/tag-checked. Still O(fields), no
  recursion; generic, opaque, and function-typed fields are skipped.
- **Arrays/tuples**: `Array.isArray` (+ `length === n` for tuples). Element
  values are **not** checked (§10) — depth stops here by design.
- **Functions**: `typeof === "function"` only (`.length` is unreliable under
  rest/defaults — that is what static `W-FFI-ARITY` is for).
- **Honesty line:** coverage is the **outermost constructor plus one record
  level**. A `null` nested deeper (an `Array<Coords>` containing `[null]`)
  crosses undetected even in dev — trust-contract territory, stated rather than
  pretended away.
- **`Effect<T>` returns**: asserts a zero-arg function came back and rewraps it
  so the value produced *when forced* is checked: `$effOf(inner)(v) = () => inner(v())`.
- **`Promise<T>` returns**: asserts thenable; checks the resolution value.
- **Fallibility honesty enforcement**: every **non-Except** foreign call is
  wrapped in `try/catch`, and every **non-Except** returned Promise gets a
  rejection tap; a caught throw or an observed rejection — after first
  re-throwing `FlintPanic`, so a Flint callback's panic is never misattributed
  to the binding — raises `FlintTrustError` (a `FlintPanic` subclass) naming
  the binding and prescribing "declare `throws JsError`". The lie is loud at the
  boundary in dev, instead of undefined behavior far away.
- **The null-firewall diagnostic**: `null`/`undefined` where an `Option` tag was
  expected → *"raw null crossed the FFI boundary — return Some/None (build the
  tags inline, or use a `fromNullable` one-liner: strict `=== null`/`undefined`)"*.
- **Immutability enforcement (dev freeze)**: record/tuple/array **arguments**
  whose static type is a Flint data shape are shallowly `Object.freeze`d on the
  way into glue. Flint itself never mutates, so the freeze is semantically
  invisible to all Flint code — but glue-side mutation becomes an immediate
  strict-mode `TypeError` at the offending line. Statically skipped (the
  signature is known per call): `Ref<T>` and anything containing one (freeze is
  permanent and would break `Ref.write`), opaque `foreign type` values, generic
  parameters, and functions. Residual gap: nested unfrozen levels remain trust.
- **Direction (contravariance)**: returns (JS → Flint) are always checked;
  arguments (Flint → JS) are **not** value-checked (well-typed Flint cannot
  produce a bad value — they are only frozen, above) — EXCEPT function-typed
  params: the callback is wrapped so the arguments **JS passes into it** are
  checked. Check data flowing JS→Flint; trust data flowing Flint→JS.
- **`foreign type` / type variables / `Unknown`**: `$opaque` is identity —
  opacity and parametricity are uncheckable at runtime; documented, not
  pretended. This is why `W-FFI-GENERIC-RETURN` (§2) exists: a bare generic
  return is the one place the null firewall is unenforceable *even in dev*.

**Failure channel:** assertion failure throws `FlintPanic` (the
fallibility-honesty check, its subclass `FlintTrustError`) — a
boundary-contract violation is a *bug*, not a recoverable `Err`; `!`/panic
stays the only crash channel, and every generated firewall re-throws
`FlintPanic` rather than boxing it (§6). The message carries `module.member`,
the parameter index or "return", the pretty-printed expected Flint type, and a
truncated safe repr of the value (via `safeShow`). Sourcemaps for the wrapper
point at the **foreign declaration's span in `M.flint`**, so the top frame
lands on the contract line, not runtime goo.

`ffi.devAssertions` participates in the **emit** cache key only, never the
**check** key — toggling it invalidates zero type-checking.

---

## 8. Bundling, `.fli`, and incremental behavior

### `.fli`: foreign is invisible to importers

Foreign members print into `M.fli` **indistinguishably** from native ones:
`export foreign function parseDate(s: String) -> Option<Date>` prints as
`export function parseDate(s: String) -> Option<Date>`. There is NO fallibility bit —
the return type IS the fallibility interface (a row shape identical to
native ones). The `async` marker IS part of the row: it is a calling-convention
bit (async foreign fns are awaited directly in run position; plain fns
returning `Promise` are thunk-returning —
[`docs/monads-and-effects.md`](monads-and-effects.md) §5), not erasable sugar.
The foreign-ness itself — and the companion's path and content — are excluded,
"a private lowering detail".
`export foreign type T<K,V>` prints as an abstract type (name + kind + arity).

Consequences:

- Importers cannot tell (and must not care) whether a member is native or
  foreign. **Swapping a native body for a foreign one (or back) with the same
  signature leaves the `.fli` hash unchanged → zero dependent rechecks.**
- Changing a member's return type from `T` to `Except<T>` is an ordinary
  signature edit — the `.fli` changes and correctly ripples to importers;
  editing the companion `.ffi.js` body never touches the `.fli` hash.
- `Module<P>`, `import(P)`, and `export … from` barrels all work with
  **zero special cases** —
  they read the `.fli` only. A dependent module never opens the `.ffi.js` at all.

### Cache keys (extends §j of the modules doc verbatim)

```
scan(F)            keyed by hash(compiler_version ⧺ hash(F))       // µs-scale, one file, syntactic

ffiFingerprint(M)  = hash(  scan(companion): sorted export names ⧺ per-export kind
                             ⧺ scanned arity (or the stable token "unknown")
                          ⧺ for each file H in the companion's TRANSITIVE relative-helper
                             closure (sorted): lint-relevant syntactic digest of scan(H)
                             (top-level form shapes + banned-token presence: eval/Function/with)
                          ⧺ resolved ffi config inputs: (allowUnsafeTopLevel ∋ M) ⧺ extraExports mode )

check(M)           keyed by hash(compiler_version ⧺ hash(M.flint)
                          ⧺ sorted(direct imports' .fli hashes) ⧺ ffiFingerprint(M))

emit(chunk)        keys additionally include the FULL content hash of every member
                   .ffi.js (+ helpers) ⧺ ffi.devAssertions
```

The key is a function of **inputs**: the helper closure is discoverable
syntactically (the specifier list is static — `E-FFI-EXPORT-STAR` /
`E-FFI-REEXPORT-BARE` guarantee it), so a helper edit that changes its top-level
shape or introduces `eval` busts `check(M)` and re-lints — while an edit inside a
helper's *function body* leaves its digest unchanged and stays a cache hit. Still
per-module, still file-local scans, no whole-program pass — the closure is
bounded by the module's own glue.

So: **editing a `.ffi.js` function body** → file hash changes → rescan that one
file → fingerprint unchanged → `check(M)` is a cache HIT, `M.fli` untouched,
**no module is rechecked at all** — only the hosting chunk re-emits (its filename
hash rolls; `ChunkId` is stable, so nothing else churns). **Removing an export**
→ fingerprint changes → recheck `M` alone → `E-FFI-MISSING`; dependents still
untouched. **Adding an export** → `W-FFI-EXTRA` until declared. **Editing the
flint.json `ffi` block** → fingerprints of companion-bearing modules change →
those modules re-lint; no type-checking of anything else. The scan sits on the
`check` path (it must: `E-FFI-MISSING` is a compile error) but is a syntactic
single-file pass — the bundling firewall is preserved; no JS analysis ever feeds
type inference. Scan results live in the content-addressed `.flint/` store,
shareable across machines/CI.

### Chunk placement

The companion is **not a node in the chunk graph** — it is fused with its module:
`owners(Foo.ffi.js) := owners(Foo)` by construction. Per-module emit references
it with plain named ESM imports of only the **live** foreign members; at bundle
time it concatenates into the same chunk as an intra-chunk predecessor of `M`
(topo order: companion, then M's lowered JS), prefix-renamed like any merged
module. Therefore:

- `import(P)` where `P` has a companion: the companion rides in `P`'s async
  chunk; `m.parseDate` lowers to `ns.parseDate` — direct field access, so
  companion members shake across the split exactly like §e rule 1.
- `import(P)` where `P` has a companion: identical machinery — the companion
  rides in `P`'s async chunk, same dedup key.
- Shaking is per-declaration: an unreferenced non-`export` foreign contributes no
  import binding, and the JS-level shake inside the chunk drops the companion
  function (safe: the file is verified effect-free and eval-free — or, under
  `W-FFI-EVAL`/the opt-out, ships verbatim).
- **Manifest**: `chunks[c].sources[]` entries become `String | [String, String]`
  — a module with a companion contributes `["App/Geo.flint", "App/Geo.ffi.js"]`
  in its usual position, preserving the 1:1 parallel-array invariant with
  `modules[]` (consumers indexing `sources[i]` by `modules[i]` keep working;
  entries without companions are unchanged strings). `modules{}` is unchanged (a
  companion has no `ModulePath`). No new chunk kinds, no loader changes.
  Companion files enter chunk sourcemaps with identity mappings; a pre-existing
  `//# sourceMappingURL` (e.g. glue authored in TS and pre-transpiled by the
  developer) is composed into the chunk map.

### flint.json

```json
{
  "ffi": {
    "devAssertions": true,
    "extraExports": "warn",
    "allowUnsafeTopLevel": []
  }
}
```

- `devAssertions` — §7 (forced off by `--release`; **emit** key only).
- `extraExports` — severity of `W-FFI-EXTRA` (`"warn"` default, `"error"` for CI,
  `"allow"` to silence). Participates in `ffiFingerprint` (check key).
- `allowUnsafeTopLevel` — modules whose companions may run top-level effects;
  must ALSO carry the in-file pragma (§3). Costs listed under `E-FFI-TOPLEVEL`.
  Participates in `ffiFingerprint` (check key).

The `.ffi.js` suffix is **not configurable** — one canonical audit glob for every
Flint project.

### Diagnostic index

| Code | Meaning |
| --- | --- |
| `E-FFI-NOFILE` | foreign members declared, no companion file |
| `E-FFI-MISSING` | declared foreign member, no matching export |
| `E-FFI-PARSE` | companion is not parseable as an ES module |
| `E-FFI-TOPLEVEL` | companion top level not declarations-only |
| `E-FFI-TLA` | top-level `await` in a companion (no opt-out) |
| `E-FFI-OPTOUT` | opt-out pragma and flint.json entry not both present |
| `E-FFI-CJS` | `require`/`module.exports` in a companion |
| `E-FFI-DEFAULT` | `export default` in a companion |
| `E-FFI-EXPORT-STAR` | `export * from` in a companion |
| `E-FFI-REEXPORT-BARE` | re-export from a bare npm specifier |
| `E-FFI-IMPORT-FLINT` | relative import colliding with a sibling `.flint` module / `outDir` path |
| `E-FFI-CROSS-COMPANION` | companion imports another module's companion |
| `E-FFI-BOUND` | trait bound on foreign generics (parsed, then rejected) |
| `E-FFI-ROW` | row-tail record type in a foreign signature |
| `E-FFI-EXCEPT-SHAPE` | custom error type in a fallibility shape's Except slot — the firewall produces only `JsError`; convert with `mapErr` |
| `W-FFI-EXTRA` | companion export not declared `foreign` (severity: `ffi.extraExports`) |
| `W-FFI-ORPHAN` | companion exists, module declares no foreign members (file not bundled) |
| `W-FFI-ARITY` | syntactic JS param count exceeds declared Flint arity (best-effort) |
| `W-FFI-REL-DYNIMPORT` | relative dynamic `import()` inside a companion body |
| `W-FFI-EVAL` | `eval`/`Function`/`with` found — member-level shake disabled for this file |
| `W-FFI-GENERIC-RETURN` | bare type-variable return — the unpluggable null hole; return `Option<t>` |
| `W-FFI-PHANTOM` | type variable only in return position — coercion shape; use `Std.Unsafe.coerce` |

---

## 9. PureScript & TypeScript comparison

| Aspect | PureScript FFI | TypeScript `.d.ts` | Flint `foreign` |
| --- | --- | --- | --- |
| Model | module + same-named companion ESM file | ambient declarations, no companion | module + `C.ffi.js` companion (kept from PS) |
| Opaque types | `foreign import data T :: Type -> Type` (higher kinds) | `declare` + branding hacks | `foreign type T<K, V>` — the `Generics` list IS the arity; all params kind `Type`; no kind syntax needed |
| Export exists? | checked (purs ≥ 0.15, `MissingFFIImplementations`) | **unchecked** — typo → `undefined is not a function` in prod | `E-FFI-MISSING`, with near-miss suggestion |
| Extra exports | `UnusedFFIImplementations` | n/a | `W-FFI-EXTRA` (configurable) + `W-FFI-ARITY` |
| Calling convention | curried ⇒ `Fn2..Fn10`, `EffectFn1..10`, `mkFn`/`runFn` adapters | n/a | **n-ary natively — the whole adapter family does not exist** |
| Promise | `Aff` + `purescript-aff-promise` adapters | n/a | `foreign async function` = "write an async function" (the export returns a Promise); run-position calls await it directly |
| Exceptions | an FFI throw crashes the program | invisible | fallibility is the `throws JsError` coloring (plus `Effect<Except<T>>` for fails-when-run); glue normalizes throws AND rejections into the typed channel; a `try`/`catch` block discharges; panics pass through |
| Null handling | conventions scattered across `Nullable`/`Maybe` libs | `strictNullChecks` (trusted) | `fromNullable`/`toNullable` — one sanctioned, greppable firewall (strict `===`) |
| Unknown-shape data | `Foreign` + purescript-foreign / simple-json | `unknown` + zod/io-ts (DIY) | `Unknown` + `Std.Unknown` Result-decoders (std, dogfooded through this FFI) |
| Constructing JS classes | FFI file | `declare class` + `new` | one-line companion ctor + `foreign type` (Flint has no `new`) |
| Unsafe coercion | `unsafeCoerce` (named package) | `as any` (unscoped) | `Std.Unsafe.coerce` — one greppable home; DIY coercions draw `W-FFI-PHANTOM` |
| Load-time purity | unconstrained ⇒ bundler-heuristic shaking | `sideEffects: false` *promise* | `E-FFI-TOPLEVEL` lint ⇒ the shaking **theorem** extends over hand-written glue, member-by-member (with an `eval` bailout, `W-FFI-EVAL`) |
| Incremental | purs rebuilds the module on FFI-file change | n/a | scan/check/emit split: a JS **body** edit rechecks **nothing**, rebuilds one chunk |
| Boundary validation | none (distant runtime error) | DIY (zod/io-ts) | dev-mode assertions naming `module.member`/param, off & byte-invisible in release |
| CJS | legacy CJS FFI removed in 0.15 | interop flags | rejected at check time (`E-FFI-CJS`); npm CJS is imported inside the companion under host interop rules |
| Rename binding | n/a (exact names) | n/a | none — exact 1:1 names; you own the file, rename it there |
| File naming | `Foo.js` (historically collided with output) | n/a | `.ffi.js` — cannot collide with compiled `C.js`; glob-able audit surface |

`foreign` is
specifically for glue you *write* against a Flint contract.

---

## 10. Intentionally not supported

Deliberate omissions, each derived from an invariant:

- **Rename bindings (`= "jsName"`) on foreign members.** You own the companion —
  aliasing buys nothing and would turn set-comparison verification into a mapping
  problem, weakening drift detection and complicating the export fingerprint.
- **CJS companions / `export default` / `export *` / bare re-exports.** Reuses
  decisions already shipped (§b, §l of the modules doc); npm CJS interop is
  a named shim inside the companion. Companions are yours: write ESM.
- **Shared or out-of-tree companions** (N:1 glue, `E-FFI-CROSS-COMPANION`).
  Would break per-module verification, the fingerprint, and owner-set fusion.
  Share code via relative helper `.js` files (linted transitively).
- **A configurable companion suffix (`ffi.suffix`).** One canonical audit glob
  (`**/*.ffi.js`) across every Flint project beats per-project variance.
- **Currying / `FnN` / `EffectFnN` adapters.** Flint fns are n-ary; the problem
  the adapters solve does not exist.
- **Trait bounds on foreign generics** (`E-FFI-BOUND`). Would leak and pin the
  dictionary ABI into hand-written JS, blocking monomorphization. Pass the
  operations as explicit function parameters.
- **Row-polymorphic records in foreign signatures** (`E-FFI-ROW`). The row
  variable is a checker-only fiction with no stable JS representation. Wrap the
  foreign in a native function that carries the open-record signature.
- **Higher-kinded `foreign type` parameters.** All parameters are kind `Type`;
  Flint has no kind syntax — consistent with the no-type-level-computation
  invariant. (PureScript's `foreign import data T :: (Type -> Type) -> Type` has
  no Flint spelling, on purpose.)
- **Polymorphic `foreign let`s.** `ForeignLet` mirrors `LetDecl` — no
  generics on consts anywhere in Flint. A polymorphic foreign value is spelled
  as a foreign function.
- **Custom error types in the firewall** (`E-FFI-EXCEPT-SHAPE`). The generated
  wrapper produces `JsError` and nothing else; conversion is explicit Flint
  (`mapErr`), keeping the Except shapes the exact greppable fallible surface
  of the boundary — there is no `From` trait to launder it through.
- **Type-checking companion bodies** (no `checkJs`). The trust boundary is by
  design; a JS type pass would sit on the check path and break the compile-speed
  thesis. The scan is syntactic, top-level-only, single-file.
- **Auto-deriving foreign signatures from `.d.ts`.** The Flint signature is the
  contract; importing untrusted TS types would launder trust invisibly.
- **Deep/recursive runtime validation — including array-element checks (v1).**
  Dev assertions are the outermost constructor plus one record level, O(1)-ish
  per crossing; deep walks on hot paths would make dev builds unusable, so
  `ffi.devAssertions` stays a `Bool`. (A `"deep"` dial is a possible future
  addition, deliberately not v1.) The same honesty applies to the dev freeze:
  shallow only.
- **`.ffi.ts` companions (v1).** TS types would be untrusted anyway; a transpile
  step in the emit pipeline is an open question. Pre-transpile yourself if you
  want TS — sourcemaps compose (§8).
- **`foreign` impl methods** (`impl Eq<T> { foreign function eq … }`). A one-line body
  delegating to a module-level foreign function keeps `ImplDecl` untouched (§2).
- **Top-level `await` in companions — even under the opt-out** (`E-FFI-TLA`).
  Breaks loader-dedup soundness independent of side effects.
- **Verifying worker-safety of glue.** Runtime trust-contract territory,
  a trust-contract concern.

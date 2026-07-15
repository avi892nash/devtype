# Flint — Modules, Interop & Bundling

This document is the complete specification of Flint's module system: visibility,
imports/exports, JS/npm interop, type-safe code splitting (dynamic import), the
chunk graph and tree-shaking guarantees, the build manifest,
`flint.json`, the runtime loader, and incremental compilation via `.fli` interface
files.

Everything here preserves the four Flint invariants: per-declaration checking (no
whole-program inference), no JS weirdness, the Rust-style error model, and coherent
trait instances.

---

## (a) Modules & visibility

One `module X` per file; the module is the unit of name resolution. A declaration
is **module-private by default**; `export` adds it to the module's **public
interface** — the only set other modules may import.

```flint
module Auth.Session

import Std.String (isEmpty)

export type Session = { export user: String, export token: String }  // fields exported: transparent
export enum Role { export Admin, export Member, export Guest }   // variants exported

export let maxTries: Int = 3

export function login(user: String) -> Option<Session> {
  if isEmpty(user) { None } else { Some(Session { user, token: mint(user) }) }
}

function mint(user: String) -> String = `tok:${user}`       // private helper
```

lowers to readable ESM (only `export` names land in the trailing `export {}`):

```js
function login(user) { return isEmpty(user) ? { tag: "None" } : { tag: "Some", _0: { user, token: mint(user) } }; }
function mint(user) { return `tok:${user}`; }
const maxTries = 3;
const Admin = { tag: "Admin" }, Member = { tag: "Member" }, Guest = { tag: "Guest" };
export { login, maxTries, Admin, Member, Guest };   // `mint` is NOT exported
```

**Rules.**
- `export function` / `export let` — exports the symbol + its (mandatory) signature/type.
- `export type` / `export enum` — exports the **type** (name + kind + arity). Variants
  and record fields are exported **iff individually marked `export`** (see "Abstract
  types" below). Records and enums are uniform here.
- `export trait` — exports the trait + method signatures.
- **`export impl` is a compile error.** Instances are coherent (global, canonical),
  so an `impl Trait<Type>` is automatically in scope wherever both `Trait` and
  `Type` are. Gating it behind `export` would break O(1) resolution. An impl's
  visibility is *derived*: it is public iff its trait or its head type is `export`
  (the orphan rule already forces the impl to live in one of those modules; see
  §j for which `.fli` carries the coherence row).

**Abstract (opaque) types — Flint's encapsulation primitive.** Mark individual
fields/variants `export` to expose them; omit it to hide representation. An exported
type whose fields/variants are *not* individually exported exports as **name + kind +
arity only**: consumers can hold and pass a value but cannot construct or
pattern-match it. This is uniform across records **and** enums, giving the standard
"abstract sum, smart constructors" pattern (e.g. `NonEmpty`, `Validated`):

```flint
export type Account = {
  export id: AccountId,
  balance: Int,        // hidden in the interface
  pin: String,         // hidden
}

// Abstract sum: the TYPE is exported for signatures, but `Valid`/`Invalid`
// are NOT constructible or matchable by consumers — only smart ctors below.
export enum Validated<T> { Valid(T), Invalid(String) }   // variants are NOT `export`

export function validate(x: Raw) -> Validated<Clean> { /* ... */ }   // smart constructor
export function unwrap(v: Validated<Clean>) -> Option<Clean> { /* ... */ }
```

Hiding is purely a checker/interface concern — the runtime record is still
`{ id, balance, pin }` and the enum is still `{ tag, _0 }`, with no boxing, no
wrappers (see §j).

**No top-level statements (and therefore no top-level await).** A module body is
`Import* Declaration*` — there is no position for a statement or expression at
module scope, so loading a module *binds names and evaluates nothing observable*.
This is load-bearing: it is what makes the tree-shaking theorem (§f) hold and the
async-chunk dedup (§i) sound. It also means **top-level `await` does not exist** in
Flint. Promise initialization lives in an `async function main() -> Promise<Result<Unit, E>>`
(or a `export async function init()`) that the entry calls after the pure binding phase —
the same place `import(P)`/`do` already live. See "Intentionally not supported".

### Multiple modules in one file — `module` blocks

A file may declare **nested module blocks** (ReScript-style; syntactically TS's
original internal-module form). A block named `Types` inside file module
`App.Geo` *is* the real module `App.Geo.Types` — its own `.fli`, its own emitted
JS module, its own chunk identity:

```flint
module App.Geo                       // file header — the PRIMARY module

// Shared code lives in the primary: visible to every block below,
// even when private. Defined once, shared across.
type Coords = { lat: Number, lon: Number }
function clamp(n: Number, lo: Number, hi: Number) -> Number = ...

export module Types {                   // => module App.Geo.Types (importable anywhere)
  export type Waypoint = { at: Coords, name: String }   // uses Coords lexically — no import
}

module Internal {                    // => App.Geo.Internal — FILE-PRIVATE (no `export`)
  export function normalize(c: Coords) -> Coords = ...        // export = visible where the module is
}

export function route(w: Types.Waypoint) -> Number {           // qualified access to block members
  distance(Internal.normalize(w.at), w.at)
}
```

```flint
// any other file:
import App.Geo.Types (Waypoint)     // ok — Types is `export module`
import App.Geo.Internal (normalize) // E-SEALED-IMPORT: Internal is file-private
```

The rules, and why each invariant survives:

- **Scope is lexical, downward.** A block sees everything its enclosing module
  declares — including private members and the file's imports (imports appear
  only at file top). The enclosing module reaches a block's `export` members by
  qualified access (`Types.Waypoint`, `Internal.normalize`). An exported signature
  — in *any* module, block or file-primary — may not mention a type that is not
  itself reachable by the signature's importers (`E-PRIVATE-LEAK`): every type a
  `.fli` names must be importable, so interfaces stay self-contained.
- **Visibility: file-private by default.** A plain block cannot be imported
  from any other file — it is internal organization, and *cannot* be
  import-leaked. `export module` opts into the world (still subject to a
  sealed-subtree config entry, below).
- **Resolution stays O(1)-ish.** Looking for `App.Geo.Types`: probe
  `App/Geo/Types.flint`; if absent, probe the blocks of the nearest ancestor
  file (`App/Geo.flint`). At most path-depth probes. A block name colliding
  with a child *file* of the same path is `E-MOD-DUP`.
- **Units.** The *parse/check* unit becomes the file — editing anything in
  `Geo.flint` rechecks its co-located modules (one file: cheap). The
  *interface* unit stays the module — each block emits its own `.fli`, so
  cross-file incrementality (the one that matters at scale) is untouched, and
  two blocks of one file may land in different chunks.
- **One restriction:** `foreign` members are primary-module-only — the
  `.ffi.js` companion is a per-file contract (`E-FFI-NESTED`).

### Sealed subtrees — split boundaries you cannot import around

Blocks protect a boundary *within* a file. **Sealing** extends the same
guarantee to a **directory subtree** — and it is a COMPILER-LEVEL feature
configured in `flint.json`, not syntax. The problem it kills: you design
`App.Editor.*` to load together behind `import(App.Editor)`, and then someone
deep-imports `App.Editor.Internal.Buffer` from the main bundle — the leaf is
pinned eagerly and the split silently evaporates. In JS/TS this is a
convention ("please import the barrel"); in Flint it is a compile error:

```jsonc
// flint.json
{ "sealed": ["App.Editor"] }
```

```flint
module App.Editor                    // facade: OWNS everything under App.Editor.*

export { mount, toolbar } from App.Editor.Mount   // the public surface is chosen HERE
export { type Doc } from App.Editor.Api

export function version() -> String = "2.1"
```

```flint
// anywhere outside the App.Editor subtree:
import App.Editor.Mount (mount)       // E-SEALED-IMPORT: reach it via App.Editor
import App.Editor (mount)             // ok — the facade re-exported it
let m = await import(App.Editor)?         // ok — THE split unit
let d = await import(App.Editor.Mount)?   // E-SEALED-IMPORT (dynamic too)
```

- **The rule.** A path `P` listed in `flint.json sealed` makes every module
  strictly under `P` importable only from *within* the subtree (modules whose
  own path is under `P`). Outside consumers reach the subtree exclusively
  through `P`'s own surface — its `export` members and re-exports. The check is a
  path-prefix comparison at import resolution: O(1), per-declaration, no new
  graph pass. Config-level on purpose: the boundary is a build/architecture
  decision, so it lives with the build config, not in every source file.
- **Dynamic forms are covered.** `import(P.X)` from outside is the *same*
  error — otherwise a dynamic deep import could still pin a leaf into a
  different chunk than the facade intended. `import(P)` itself is the
  sanctioned split point; sealing + a `splitting.groups` entry make the facade
  an **airtight split unit**: the compiler can prove no eager edge into the
  subtree exists.
- **`.fli` and incrementality.** The seal bit is derived from config and
  recorded as one flag in the facade's `.fli`. Toggling the config entry
  ripples exactly like a signature change (importers of
  subtree modules recheck); everything else is untouched.
- **Composition.** Inside the subtree, life is normal — leaves import each
  other freely. The facade's re-exports are the ordinary `export … from` form
  (§b); nothing new to learn. Barrels and blocks compose with zero special
  cases.

**When to use which:** blocks for a handful of modules that share private
helpers/types in one file; a `sealed` config entry for a feature folder
designed to be one lazy-loaded unit. They compose — a sealed facade file
often *contains* blocks.

---

## (b) Imports, exports, re-exports (and why there are no default exports)

First-party modules are addressed by **dotted `ModulePath`** (PascalCase
segments), resolved through `flint.json` roots/aliases — not relative strings.
Raw string specifiers appear **only** inside companion `.ffi.js` files (the JS
boundary).

### Imports

```flint
import Std.Array (first, map)          // selective (legacy form, still legal)
import Std.Array (first as head)       // selective + rename
import Std.Array as A                    // namespace: use A.first
import Domain.User (User)               // bare path; `import Domain.User` binds `User`
```

- **Selective** binds the listed names (with optional `as` rename) into the local
  value/type namespace.
- **Namespace** `import M as P` binds one compile-time qualifier `P`; `P.a`
  resolves to `M`'s symbol `a` at check time. It is **not** a runtime object.

JS lowering:

```js
import { first, map } from "./std/array.js";
import { first as head } from "./std/array.js";
import * as A from "./std/array.js";
```

### Typed asset imports (`with { type: ... }`)

Asset modules (JSON, text, url, bytes) are imported through the **static `Import`
rule** with a typed `with { ... }` attribute clause (TC39 import attributes, but
typed). The attribute supplies the *loader kind*; the `flint.json assets[]` rule
(§h) supplies the *Flint type* and project-wide policy. The kind is visible **at
the call site**:

```flint
import Assets.Config (config) with { type: "json" }   // config : AppConfig (from assets[])
import Assets.Readme (text)   with { type: "text" }   // text : String
import Assets.Logo (url)      with { type: "url" }    // url  : String (resolved via meta.url)
```

Lowering: `json`/`inline` → a frozen literal (tree-shakeable per invariant C);
`text` → a string literal; `url` → `new URL("<asset>", import.meta.url).href`;
`bytes` → a frozen `Uint8Array`. Because an asset binds a **pure value**
(invariant C), an unreferenced asset tree-shakes and an unreferenced url-mode asset
is not copied to `outDir`.

### Exports & re-exports

The re-export form complements the `export` modifier: it lists a module's
surface in one place and re-exports from other modules — TS syntax exactly.

```flint
export { login, User }                       // upgrade two LOCAL names to public
export { login as signIn }                   // rename a local item on export
export { User } from Auth.Session            // selective re-export
export { User as Account } from Auth.Session // renamed re-export
export * from Auth.Session                 // barrel: re-export all exported items
export { type User } from Auth.Session       // OPAQUE re-export: type, no constructors
```

JS lowering:

```js
export { login as signIn };
export { User } from "./Auth/Session.js";
export { User as Account } from "./Auth/Session.js";
export * from "./Auth/Session.js";
// export { type User } ...  ->  ERASED. Emits NOTHING (no runtime constructor crosses).
```

Re-exports are **shallow and explicit at every hop** (no transitive re-export semantics),
which keeps a module's export set computable from its own source — load-bearing
for incremental interfaces (§j). Re-export cycles are an error; a re-exported name
must resolve to exactly one originating declaration.

**Barrel files.** `export *` builds a barrel. In Flint barrels are **safe to use**:
because tree-shaking is provable (§f), importing one symbol from a barrel pulls
**zero** runtime cost for the rest — the classic TS barrel-bloat does not exist
here. The one trade-off is incremental: a barrel's `.fli` records re-export *edges*
(not copied signatures), so editing a re-exported module's **body** never touches
the barrel, but editing a re-exported **signature** invalidates the barrel's `.fli`
and thus its importers. Barrels therefore *widen the signature blast radius* by
design; in hot incremental paths, import from leaf modules. (Large monorepos may
set `flint.json barrelHints.eagerCheck: false` to resolve barrel `.fli` edges
lazily.)

### No default exports — rationale

Flint **drops `export default`**. Default exports have no canonical name (every
importer can rename them, defeating refactors/grep/tooling), interact badly with
CJS interop, and tempt "one giant thing per file." Everything in Flint is named.
The only `default` that exists is the **foreign** `default` binding inside
companion glue (§d), the one place npm default exports are consumed.

### No side-effect-only imports — rationale

JS `import "./setup"` runs a module purely for effect. Flint has no top-level
statements (§a), so a module import *runs nothing* and a side-effect-only import is
both unrepresentable and unnecessary. Replacements: (1) setup/registration becomes
an explicit `Effect<Unit>` value sequenced from `main` (e.g.
`export let installPolyfills: Effect<Unit>`), so the effect is visible, ordered and
typed; (2) CSS/asset "side-effects" become typed asset imports (`with { type: ... }`)
whose mere *reference* pulls the asset into the chunk, and whose non-reference drops
it. This is exactly the looseness `sideEffects: false` exists to fight, removed by
construction.

---

## (c) Automatic type-only erasure

There is **one import form** (PureScript-style). Type-only-ness is
**computed, not declared**: after checking, the emitter
knows exactly which imported members are used in value position; an import
whose used members are all type-level contributes **no runtime edge** — no
`import` statement is emitted.

```flint
import Domain.UserId (UserId)     // used only in signatures below
// => zero runtime edge: the emitted JS has NO import of Domain.UserId
```

Because erasure is derived from *actual uses*, it is a machine-checked
guarantee, not an annotation you can get wrong:

1. **Zero runtime import** — a types-only dependency can never accidentally
   pull a side-effecting module or defeat tree-shaking; the bundler sees no
   edge. Adding a first *value* use simply (and correctly) materializes the
   edge — nothing silently breaks.
2. **Cycle-breaking** — a types-only edge is erased, so two modules may
   reference each other's *types* without forming a runtime import cycle.
   The checker resolves the types via the cached `.fli` interfaces; only the
   emitted JS graph is acyclic.

**Soundness note (init cycles vs. type-only).** Erasure must not hide
a real value dependency. The `E-INIT-CYCLE` check (§j) is computed over
module-scope `let` **initializer value-reference** edges, derived after name
resolution from *actual value uses* — never from import statements. A
types-only edge has no value uses by definition, so it *cannot* contribute an
init edge: automatic erasure can safely break a *type* cycle without ever
laundering a *value* cycle past the checker.

---

## (d) `foreign` — the FFI (npm, browser APIs, hand-written glue)

Flint has **one** interop mechanism: `foreign` members implemented by a
sibling companion `.ffi.js` file (the PureScript model). npm packages are
consumed the same way — the companion imports the package and exports typed
shims, so every JS value enters Flint through one verified, lintable surface:

```flint
module Infra.Fs

import Std.Except (Except)

foreign function readFileSync(path: String, enc: String) -> String throws JsError
foreign function writeFileSync(path: String, data: String) -> Unit throws JsError

export function readConfig(dir: String) -> Except<String> {
  // discharge the color: Result<String, JsError>
  try { Ok(readFileSync(dir ++ "/config.json", "utf8")) } catch (e: JsError) { Err(e) }
}
```

```js
// Infra/Fs.ffi.js — developer-owned companion; imports npm/node freely
import { readFileSync as rf, writeFileSync as wf } from "node:fs";
export const readFileSync  = (p, enc) => rf(p, enc);
export const writeFileSync = (p, data) => wf(p, data);
```

Packages a companion imports are declared in `flint.json externals` with a
`sideEffects` marker (default: assume effectful) — the bundler never shakes or
reorders an effectful external.

### The companion contract

A module MAY have a hand-written sibling **companion** file
(`App/Geo.flint ↔ App/Geo.ffi.js` — pure convention, no path syntax, ESM only),
and declares typed `foreign` members implemented by its same-named exports:

```flint
module App.Geo
export foreign type GeoWatch                                          // opaque, erased
export foreign async function currentPosition(timeoutMs: Int) -> Coords throws JsError
export foreign let lastKnown: Effect<Option<Coords>>
```

The compiler statically verifies the companion's export set
(`E-FFI-MISSING` / `W-FFI-EXTRA`) and lints its top level to be
declarations-only (`E-FFI-TOPLEVEL`), so invariant A — and therefore the
tree-shaking theorem (§f) — extends over hand-written JS. Fallibility follows
the standard rule: an `Except`-shaped return gets its firewall generated in
the glue, so the companion stays plain JS that may throw/reject freely. The
companion is not a node in the chunk graph: it is fused with its module
(`owners(companion) := owners(module)`), rides in the same chunk (its path
joins that chunk's `sources[]` entry; `modules{}` and the loader are
unchanged), and its signatures print into the `.fli` indistinguishably from
native ones — so `Module<P>`, `import(P)`, and barrels all work with zero
special cases, and editing a `.ffi.js` **body**
rechecks no module at all (only the hosting chunk re-emits). Purity at the
boundary is a trust contract (the `unsafe` of Flint); a `fromNullable` one-liner
(strict `=== null`/`undefined`, built inline in the companion) is the sanctioned
null firewall, and `Std.Unknown` is the sanctioned crossing for data of unknown
shape. Full spec:
[`docs/foreign-functions.md`](foreign-functions.md).

## (e) Dynamic import & code splitting (type-safe, fallible)

`import(P)` is an **expression** (distinct from the top-level `import` statement)
that loads `P` as a separate async chunk. Its type is:

```
import(P) : Promise<Result<Module<P>, ImportError>>
```

- `Promise<…>` because a chunk fetch is a Promise.
- `Result<…, ImportError>` because a fetch can fail (404, timeout, eval throw).
  Failure is **in the type** and is reified — a rejected `import()` Promise
  becomes `Err`, exactly as an `Except`-typed binding's firewall boxes a JS
  throw. No new crash channel; `!` remains the only one.

`ImportError` is the **std** enum `Std.Import (ImportError)` — import it, do not
redeclare it:

```flint
import Std.Import (ImportError)
// enum ImportError { Fetch(JsError), Timeout }
```

```flint
async function openEditor(root: Dom) -> Result<Unit, ImportError> {
  let m = await import(Feature.Editor)?   // m : Module<Feature.Editor>
  m.mount(root)                           // checked against Editor's exported mount
  Ok(())
}
```

### `Module<P>` — a precise, compiler-synthesized view (no re-projection)

`Module<P>` is a nominal **type-level view** over `P`'s namespace object whose
*value* members are `P`'s **public `function`/`let`** at their declared signatures.
Because signatures are mandatory, the compiler knows `P`'s full interface from its
`.fli` alone — never its bodies. For `module Feature.Editor` exposing
`export function mount(root: Dom) -> Effect<Unit>`, `export let version: String`, and
`export type Config = {…}`:

```
Module<Feature.Editor> :  value view  { mount: Dom -> Effect<Unit>, version: String }
                          type  view  { Config }   (usable as Module<Feature.Editor>::Config)
```

Three rules keep this sound and shakeable:

1. **No runtime re-projection.** `Module<P>` is the namespace object itself, viewed
   through a type. `m.mount` lowers to **`ns.mount`** — a direct field access, not a
   copy into a synthesized record. Liveness therefore equals *which members you
   actually reference*, so the tree-shaking theorem (§f) holds across the async
   split: `import(Feature.Editor)` then only `m.mount` keeps `mount` live and lets
   `version`/`toolbar` shake.
2. **Type members are type-only.** A `export type`/`export enum` member contributes to
   `Module<P>`'s **type** signature (reachable in type position as
   `Module<P>::Config`) and emits **no runtime field** — mirroring automatic
   type-only erasure (§c). There is no `ns.Config`, so no `undefined` field is ever fabricated.
3. **Static specifier.** `import(P)` requires a static `ModulePath` literal and the
   *emitted* `import("…")` must be a string literal (see "Static-specifier rule").

A typo `m.moutn` is a **compile error** — strictly stronger than TS's
`typeof import("...")` (no `any`, no widening). `import(P)` does not break the
compile-speed thesis: `Module<P>` is a direct projection over `P`'s interface
header — O(interface size), cacheable, parallel. Changing a *body* in `P` never
invalidates an `import(P)` site; changing `P`'s *interface* invalidates exactly the
naming sites — identical to static imports.

### `import.meta` — `meta : ModuleMeta`

Raw `import.meta` would reintroduce untyped ambient JS (and Flint bans `this`/
ambient access), so it is exposed as a typed, read-only std value resolvable in any
module:

```flint
export type ModuleMeta = { url: String, env: ModuleEnv }
export enum ModuleEnv { Browser, Node }   // opaque; chosen by active conditions/target
```

`meta.url` lowers to `import.meta.url`; `meta.env` lowers to a build-time-constant
tag from `flint.json conditions`. It is a pure value (invariant C), so it
tree-shakes when unused. `meta.url` supplies the base URL the url-mode assets and
designs need. (`import.meta.hot`/HMR is intentionally out of scope — a
dev-server concern, orthogonal to sound bundling.)

### Static-specifier rule + typed registry escape hatch

`import(P)` **requires a static `ModulePath` literal**, and the
*emitted* `import("…")`/`new URL("…")` must be a string literal — the bundler must
see the target to cut the chunk graph, and `Module<P>` needs a compile-time
interface. A non-literal specifier is a compile error.

For genuinely runtime-chosen modules, use a typed `Loadable` registry: a
`Map<String, () -> Promise<Result<Module<Plugins.Csv>, ImportError>>>`-style map
of static `import(...)` thunks. Only the
*selection* (a Map lookup) is dynamic; every split point stays static and typed.

```flint
import Std.Import (ImportError)

trait Plugin<T> { function run(self: T, ctx: Ctx) -> Effect<Unit> }

let plugins: Map<String, LoadPlugin> = mapOf([
  ("csv",  () => import(Plugins.Csv)),      // each entry: a static split point
  ("xlsx", () => import(Plugins.Xlsx)),
])

async function dispatch(name: String, ctx: Ctx) -> Result<Unit, ImportError> {
  let lazy = (plugins |> get(name) |> okOr(ImportError::Fetch(JsError(`unknown plugin ${name}`))))?
  let handle = await lazy.force()?
  handle.run(ctx)
  Ok(())
}
```

`import(P)` composes with `do {}` because it is just an `Promise<Result<…>>`:

```flint
import Std.Import (ImportError)

async function boot(root: Dom) -> Result<Unit, ImportError> {
  do {
    let core <- import(App.Core)
    let ui   <- import(App.Ui)
    let _ = core.init()
    pure(ui.render(root))
  }
}
```

### JS lowering — ONE unified loader

A single shared runtime helper wraps native `import()` into `Promise<Result<…>>`. It
takes a **loader thunk** holding a *string-literal* specifier (so ESM static
analysis and the chunk cut hold), a **projection** that reads only the referenced
members (no eager re-projection of every exported member), and **opts**:

```js
async function __flintImport(loader, project, opts) {
  let attempts = (opts && opts.retry) || 0;
  for (;;) {
    try {
      const ns = (opts && opts.timeout)
        ? await __withTimeout(loader(), opts.timeout)
        : await loader();
      return { tag: "Ok", _0: project(ns) };
    } catch (e) {
      if (e && e.__timeout) return { tag: "Err", _0: { tag: "Timeout" } };
      if (attempts-- > 0) continue;
      return { tag: "Err", _0: { tag: "Fetch", _0: new JsError(String(e)) } };
    }
  }
}
```

`await import(Feature.Editor)?` where the body only calls `m.mount` lowers to:

```js
const _m = await __flintImport(
  () => import("/chunks/Feature.Editor.7c1d9e2f0a.js"),  // STATIC string literal => split boundary
  (ns) => ns,                                            // identity view: m.mount === ns.mount
  {}
);
if (_m.tag === "Err") return _m;     // ? propagates ImportError
const m = _m._0;
m.mount(root);                       // ns.mount — version/toolbar stay shakeable
```

There is **no** `(ns) => ({ mount: ns.mount, version: ns.version })` record copy and
**no** `ns[moduleId] !== undefined ? … : …` runtime shape-sniffing — chunk layout is
a compile-time fact, the projection is a fixed accessor, and the namespace *is* the
value. The bundler substitutes the hashed chunk filename at emit time (the
post-typecheck firewall, §j). The manifest is consumed for prefetch/preload `<link>`
emission and `deps` preloading, never to compute the `import()` argument.

A first-class `() => import(P)` thunk lowers to the same loader call, memoized by
the chunk cache:

```js
const __ed = (() => { let p;
  return { force: () => (p ||= __flintImport(
    () => import("/chunks/Feature.Editor.7c1d9e2f0a.js"),
    (ns) => ns.f,
    {})) }; })();
```

---

## (f) Chunk graph & tree-shaking guarantees

**Chunk graph (deterministic).** Inputs are the static module graph G (edges from
each module's `import` header) plus the split points S (every `import(P)`).
- One **entry chunk** per `flint.json` `entries[]` item.
- One **async chunk** per `import(P)` split point.
- For every module compute `owners(m)` = the set of chunk-roots that reach it
  without crossing another async root. `|owners| == 1` → that chunk;
  `|owners| ≥ 2` → a **shared chunk** keyed by the owner-set (automatic
  common-chunk extraction, zero config). A module reached **both** statically and
  via a split is placed by its owner-set (a shared chunk if owners ≥ 2), never
  duplicated by hand.

**Split-model precedence.** Manual `splitting.groups` placements
**override** automatic owner-set placement *only for the listed/named modules*;
everything else uses owner-sets. A group whose name collides with a
`groups` key must agree, else `E-CHUNK-CONFLICT`. Same-named split points
**merge** into one chunk (the union of their reachable modules — a legitimate
manual grouping, not an error).

Determinism: module ids are canonical dotted `ModulePath` strings; within a chunk,
modules are topologically ordered with lexicographic tie-breaks; owner-sets are
sorted before hashing; export order is source order. Output files are
`<name>.<blake3-hash>.js`, so identical inputs yield byte-identical output. A
chunk that references another — statically or via `import(P)` — embeds the
target's **hashed filename at emit time** (§e), so chunks are hashed in
dependency order and a child's content change re-hashes its importers up the
reference chain; that cascade is intended. The manifest is consumed only for
prefetch/preload hints and `deps` preloading, never to compute an `import()`
argument (§e, §i).

**Tree-shaking is a theorem, not a heuristic.** Three language invariants make
dead-`export`-member elimination provable by *local* analysis:
- **A — declarations-only top level.** `Module = "module" … Import* Declaration*`:
  there is no top-level statement/expression, so loading a module *evaluates
  nothing observable* — it only binds names. (This is also why TLA is impossible.)
- **B — effects are values, run from `main`.** An `Effect<T>` at top level is a
  thunk; building it runs nothing.
- **C — pure initialization.** A non-`Effect` module-level `let` initializer is
  referentially transparent and cannot throw (pure Flint cannot throw).

Therefore removing any non-live member or any module with no live members cannot
change observable behavior. Liveness is a static reference walk rooted at the
entries' `main` (plus a configured public surface for libraries) — no inference, no
whole-program *type* pass. Flint shakes at **declaration granularity**: a module
exporting `[a, b, c]` where only `b` is live emits only `b`. **This holds across
async chunks** *because* `Module<P>` member access lowers to direct namespace
field access (§e rule 1) rather than an eager re-projection that would pin every
exported member.

**The two governed exceptions.** (1) npm packages imported by companions may
run import-time effects; they are declared in `externals` with a `sideEffects`
marker and never shaken/reordered (§d). (2) A
`foreign` companion file under the explicit unsafe-top-level opt-out
(`ffi.allowUnsafeTopLevel` + in-file pragma; see
[`docs/foreign-functions.md`](foreign-functions.md) §3) ships verbatim and is
treated exactly like an effectful external — never shaken or reordered. All
*other* companions pass the `E-FFI-TOPLEVEL` declarations-only lint, so
invariant A — and the shaking theorem — extends over hand-written glue,
including member-level dropping of dead foreign implementations (suspended per
file if the scan finds `eval`/`Function`/`with` — `W-FFI-EVAL`, which forces
that one file to ship whole).

JS/TS cannot make this guarantee — their module top level is arbitrary executable
code, forcing the `sideEffects: false` *promise* in package.json. Flint guarantees
by construction what that flag promises, and removes every (pure-Flint) defeater.

---

## (g) The build manifest (`manifest.json`)

The bundler emits a manifest mapping every module to its hosting chunk; the runtime
loader and the HTML emitter are its only consumers.

```
manifest.json
├─ version, target, publicPath
├─ entries : { <name>: ChunkId }
├─ modules : { <ModulePath>: ChunkId }   // EVERY emitted module -> chunk
└─ chunks  : { <ChunkId>: {
      file, kind ("entry"|"async"|"shared"), integrity,
      deps  : [ ChunkId ],          // preloaded first
      modules : [ ModulePath ],     // topo+lex ordered
      sources : [ String | [String, String] ],
                                    // per-module .flint path, same order (source maps);
                                    // a module with an FFI companion contributes
                                    // [flintPath, companionPath] in its position
      hints : { prefetch: Bool, preload: Bool },
      exports : [ String ] } }      // live exported names after tree-shaking
```

`ChunkId` is a short stable id (`c0`, `c1`, …) assigned in deterministic order; the
file *name* carries the content hash so an id never churns when a hash changes. The
entry HTML emitter injects `<link rel=prefetch|preload>` for chunks whose `hints`
are reachable from the entry; the runtime loader may additionally prefetch on idle.

---

## (h) Build config (`flint.json`)

```
flint.json
├─ version (1), target ("esm"), outDir, publicPath
├─ entries  : { <name>: { module: ModulePath, env?: "server"|"client" } }   // >=1
├─ splitting: { strategy: "per-import"|"vendor"|"manual",
│               vendorRoots?: [ModulePath], groups?: { <name>: [ModulePath] },
│               groupPriority?: { <name>: Int },        // multi-match tie-break
│               minChunkSize?, maxChunkSize?, maxAsyncRequests?,   // bytes / count
│               inlineWhenShared?: [ModulePath] }        // opt out of extraction
├─ minify, sourceMaps ("none"|"inline"|"external")
├─ externals: [ ModulePath | { spec: String, sideEffects?: Bool } ]   // default sideEffects: true
├─ ffi      : { devAssertions?: Bool, extraExports?: "warn"|"error"|"allow",
│               allowUnsafeTopLevel?: [ModulePath] }   // companion-file FFI (foreign-functions.md)
├─ aliases  : { <Prefix>: path }           // ModulePath-prefix -> dir (no globs)
├─ conditions: [string], exports: { <ModulePath>: { <condition>: ModulePath } }
├─ package  : { name: String, subpaths?: { <"./sub">: ModulePath } }   // authored subpath entries
├─ barrelHints?: { eagerCheck: Bool }
├─ assets    : [ { match: glob, as: ModulePath, type?: ModulePath,
│                  mode: "inline"|"url"|"text"|"bytes" } ]
```

**Resolution order** for a `ModulePath`: aliases (prefix rewrite) → local
(`<srcRoot>/A/B/C.flint` or `…/C/C.flint`) → `Std.*` (bundled stdlib) →
third-party (`flint.json [dependencies]`). No globs; resolution is O(1) per import.
**Condition precedence:** the `conditions` array is ordered, first match wins, with
`default` as the fallback. A library publishes named subpath entry points via
`package.subpaths`; each subpath is its own chunk root in §f.

**Server/client bundles from one source.** `entries[].env` produces two bundles; a
Condition-gated bodies read
the build-time-constant `meta.env`.

**Typed asset imports** reuse the static `Import` rule + `with { ... }` (§b) + this
`assets[]` rule. `import Assets.Config (config) with { type: "json" }` exposes
`config : AppConfig` (the `type` field above), validated at build time and inlined
as a frozen literal; `url`/`text`/`bytes` modes are configured per rule. Because an
asset binds a pure value (invariant C), unused assets tree-shake and unreferenced
url-mode assets are not copied to `outDir`.

**Granularity dials** feed the deterministic owner-set algorithm and operate on
**post-tree-shaking** module sizes (reproducible): `minChunkSize` inlines a
below-min shared chunk into its sole most-common owner; `maxChunkSize` may split an
above-max async chunk on declaration boundaries (sound — declarations are
independent per invariant A); `maxAsyncRequests` caps parallelism; `groupPriority`
resolves multi-match groups (ties broken lexicographically); `inlineWhenShared`
keeps a 2-owner module duplicated instead of extracted.

---

## (i) The runtime loader (`runtime.js`)

This chunk loader is the ONE piece of always-emitted JS the bundler owns; it is
**not** the dissolved `@flint/runtime` helper package (which no longer exists —
runtime behaviors live in std module companions, PRIM model). Its template is a
bundler resource (it will live under `flint_bundle`, materialized in M9), not a
package dependency.

Emitted once per build. It **never throws** — a fetch failure routes into the
typed-error channel exactly like an `Except` firewall. The actual `import()` argument is always a
**string literal** baked at each split site (§e); the loader uses the manifest only
for `deps` preloading and (for remotes) origin fall-through.

```js
let MANIFEST = null;
let REMOTES = [];                        // optional federation manifests
const CHUNK_CACHE = new Map();           // chunkId -> Promise (dedup in-flight)
const Err = (e) => ({ tag: "Err", _0: e });
const Ok  = (v) => ({ tag: "Ok",  _0: v });

export function __flintInitManifest(m, remotes) { MANIFEST = m; REMOTES = remotes || []; }

// Preload a chunk's declared deps, then let the SITE's literal import() pull the
// chunk itself. Dedups concurrent loads to one fetch (safe: module init is pure, §f).
function preloadDeps(chunkId) {
  if (CHUNK_CACHE.has(chunkId)) return CHUNK_CACHE.get(chunkId);
  const meta = MANIFEST.chunks[chunkId];
  const p = Promise.all((meta.deps || []).map(preloadDeps));
  CHUNK_CACHE.set(chunkId, p);
  return p;
}

// `loader` is the site's literal-specifier thunk; `project` reads referenced members.
export async function __flintImport(loader, project, opts) {
  try {
    const ns = (opts && opts.timeout)
      ? await __withTimeout(loader(), opts.timeout)
      : await loader();
    return Ok(project(ns));
  } catch (e) {
    if (e && e.__timeout) return Err({ tag: "Timeout" });
    return Err({ tag: "Fetch", _0: new JsError(String(e)) });
  }
}

function __withTimeout(promise, ms) {
  return new Promise((res, rej) => {
    const t = setTimeout(() => rej({ __timeout: true }), ms);
    promise.then((v) => { clearTimeout(t); res(v); },
                 (e) => { clearTimeout(t); rej(e); });
  });
}
```

There is **no** `MANIFEST.modules[moduleId]` indirection on the hot path, **no**
computed `import(publicPath + meta.file)`, and **no** `ns[id] !== undefined` sniff.
A manifest/desync that would make a chunk unfetchable is an *invariant violation*
(deploy bug), surfaced as a host `Fetch(JsError)` (or a panic via `!`), never a
recoverable `MissingExport` branch — `import(P)` of a well-typed module cannot have
a "missing export" at runtime because the export set is a compile-time fact. The
entry chunk imports `runtime.js`, calls `__flintInitManifest`, then runs `main()`.

---

## (j) Incremental compilation & `.fli` interface files

Flint lifts the per-declaration thesis to module scale via **auto-derived interface
files** (`.fli`), the cross-module analog of ReScript `.cmi` / TS
isolatedDeclarations — but always-on, because signatures are mandatory.

**Derivation.** The compiler keeps every `export` declaration of `M.flint`, **erases
all bodies** (function bodies, const initializers, trait/impl method bodies, default
bodies), and pretty-prints the remaining signatures in canonical order. That is
`M.fli` — a pure syntactic projection, zero inference.

`M.fli` contains: `export function` signatures; `export let` name+type (no initializer);
`export type`/`export enum` kind+arity (variants/fields only if individually `export`, else
**abstract**); `export trait` method + default *signatures*; impls as coherence rows
`(Trait, HeadTypeCtor)` with method signatures; `foreign` Flint-facing type —
fallibility is part of the type itself (`Except`-shaped returns), so there is
no separate throws bit, and the `async` marker IS serialized (it is a
calling-convention bit, not erasable sugar; the JS target string remains a
private lowering detail, excluded); re-export edges (not copied signatures).

**Coherence-row ownership.** An `impl Trait<T>` emits its coherence row into the
`.fli` of the module that **owns** the impl (the orphan-rule home: the module
defining `Trait` or `T`). The canonical owner is deterministic: the **trait's**
module if both are local, else the local one. The row appears in **exactly one**
`.fli`; downstream modules learn the instance by importing either `Trait` or `T`,
whose `.fli` carries or transitively references the row — preserving O(1),
non-overlapping resolution and the incremental hash story.

**The core guarantee — body edits are free cross-module.** Changing any body, an
companion body, or any private declaration cannot alter the printed `.fli`, so
its content-hash is unchanged, so **no dependent is rechecked**. Only `export`
*signature* edits ripple — exactly the edits that can break a caller.

```
EXAMPLE: edit the BODY of withdraw in Account.flint
  -> re-derive Account.fli; hash IDENTICAL -> recheck Account ALONE; importers: HIT.
EXAMPLE: add a PARAM to withdraw
  -> Account.fli hash CHANGES -> recheck direct importers; propagation STOPS at the
     first module whose own .fli is unaffected. Cost = signature blast radius.
```

**Mutual recursion & cycles.**
- **Function cycles are always fine.** Mutual recursion across modules via
  `function`/lambda bodies forms **no** init edge and no rechecking edge beyond the normal
  `.fli` signature dependency. (References inside `function`/lambda bodies don't form init
  edges.)
- **Type cycles are fine** (types are erased; co-check the SCC in one pass). When a
  type-level import cycle exists, the SCC is the granule **only for its cyclic
  members**; its cache key is
  `hash(compiler_version ⧺ sorted(member .flint hashes) ⧺ sorted(external imports' .fli hashes))`.
  Editing any member's **body** still doesn't change any member's `.fli`, so
  importers *outside* the SCC are unaffected — the cycle is the explicit, bounded
  exception, not the whole program. Types-only usage (§c) breaks most such
  cycles into single-module granules automatically.
- **Value-init cycles are a compile error** (`E-INIT-CYCLE`): a module-scope `let`
  reading another module's `let` that reads back would manifest as a JS
  temporal-dead-zone read — the JS weirdness Flint bans. `E-INIT-CYCLE` is computed
  over module-level `let` **initializer value-reference** edges (post name-resolution), derived
  from *actual value uses*, **independent of import-statement kind** — so an
  erased types-only back-edge can never launder a real value cycle past it (§c). The
  sanctioned runtime cycle-breaker is `import(P)` (async, erased from the static
  graph).

**Caching.** `check(M)` is a pure function of
`hash(compiler_version ⧺ hash(M.flint) ⧺ sorted hashes of direct imports' .fli)`.
Artifacts live in a content-addressed store under `.flint/`; independent modules
check in parallel; the cache is shareable across machines/CI (parallelism cannot
change results).

**Foreign companions extend this scheme without touching it.** For a module `M`
with a companion, `check(M)` additionally keys on `ffiFingerprint(M)` — a hash
over the companion's scanned export names/kinds/arities, the lint-relevant
syntactic digests of its **transitive relative-helper closure** (the helper set
is syntactically enumerable; helpers execute at chunk load, so their top-level
shape is a check-time input, not an output), and the resolved `ffi` config
inputs (`allowUnsafeTopLevel ∋ M`, `extraExports` mode). Every input is a
µs-scale syntactic scan of one file — never JS type analysis — while chunk
**emit** keys on the companions' full content hashes plus `ffi.devAssertions`.
So editing a `.ffi.js` function **body** is a `check` cache hit (fingerprint
unchanged, `M.fli` untouched, zero modules rechecked; only the hosting chunk
re-emits), and removing an export rechecks `M` alone (`E-FFI-MISSING`), never
its dependents. Foreign signatures print into `M.fli` indistinguishably from
native ones, so swapping a native implementation for a foreign one (same
signature) also rechecks nothing downstream. See
[`docs/foreign-functions.md`](foreign-functions.md) §8.

**Source maps survive bundling.** Each per-module emit produces `(M.js, M.js.map)`
*before* bundling (the firewalled type-check phase). When modules are concatenated
into a shared/entry chunk in topo+lex order, their individual maps are merged with
correct offsets and source paths (the manifest's `sources[]`), so every frame
resolves to its originating `ModulePath`/`.flint`. Tree-shaken declarations
contribute no mappings (sound). Minify composes a final map; `external` writes
`<chunk>.<hash>.js.map` whose name carries the same content hash, so map and chunk
never desync.

**Bundling is firewalled.** Type-checking emits `(M.fli, M.js, M.js.map)` per module
in parallel. The chunk-graph/tree-shaking/minify phase consumes the
already-validated `*.js` only, runs on `build --release`, and never sits on the
type-error feedback path — so it cannot regress the compile-speed thesis.

---

## (k) Feature parity with TypeScript

| Capability | TypeScript | Flint |
| --- | --- | --- |
| File = ESM module | yes (relative strings) | yes (dotted `ModulePath`) |
| Namespace import | `import * as NS` | `import M as P` |
| Rename on import | `import { a as b }` | `import M (a as b)` |
| Type-only import | `import type` (annotation, mostly intent) | **automatic erasure** — computed from uses; checked zero-edge guarantee, no syntax |
| Re-export / barrel | `export { x } from`, `export *` | `export { x } from`, `export *` (explicit per hop; provably shaken) |
| Default export | `export default` | **dropped** (footgun); an npm default export is consumed inside companion glue |
| Side-effect-only import | `import "./x"` runs code | **rejected**; `Effect<Unit>` from `main` / typed asset import |
| Import attributes | `with { type: "json" }` | `import M (x) with { type: "json" }` (typed asset kinds) |
| Ambient JS typing | `.d.ts` | `foreign` signatures + verified companion glue |
| Package `exports` / subpaths | conditions + subpath map | `flint.json conditions` (ordered) + `package.subpaths` |
| Member visibility | `private`/`#fields` | module privacy + opaque records **and** enums (no `this`) |
| Dynamic import | `import()` → loose `typeof import`, catchable reject | `import(P)` → precise `Module<P>`, `Result<…, ImportError>` |
| `import.meta` / `.url` | raw ambient | typed `meta : ModuleMeta` (no ambient/`this`) |
| Top-level await | yes (serializes graph) | **rejected**; async work in `async function main`/`init` |
| Split hints | magic comments | `flint.json splitting.groups` (named chunks, prefetch/preload, retry/timeout) |
| Tree-shaking | heuristic + `sideEffects: false` promise | **provable** for `export` reachability (incl. async chunks) |
| Source maps over splits | bundler-dependent | composed from per-module maps, hash-locked |
| Incremental | `.tsbuildinfo`, project refs (manual) | auto `.fli` per module, content-hashed |
| Path mapping | globs (`@/*`) | prefix-only aliases (O(1)) |
| Code split specifier | any string (computed) | static `ModulePath` + typed registry escape hatch |

Net: Flint trades TS's "any-string specifier, loose namespace, catch-if-you-remember
rejection, comment hints" for "static specifier, precise `Module<P>`, type-level
fallibility, config-level splitting policy, provable shaking, always-on
incremental interfaces."

---

## (l) Intentionally not supported

These are deliberate omissions, each derived from a Flint invariant (not oversights):

- **`export default`.** No canonical name (every importer renames it, defeating
  grep/refactor/tooling), poor CJS interop, encourages "one giant thing per file."
  Everything in Flint is named; a `.fli` interface needs stable names. The only
  legitimate need — consuming an npm `export default` — is met inside companion
  glue (`import pkg from "pkg"` in the `.ffi.js`, re-exported as a named shim).
- **Computed/dynamic import specifiers** (`import(someString)`). They defeat all
  three load-bearing invariants at once: the bundler cannot cut the chunk graph
  without a static target, `Module<P>` cannot be synthesized without a compile-time
  interface, and a runtime string reintroduces "load anything" looseness. Use a
  map of static `import(P)` thunks (runtime *selection* among *statically-known*
  modules — see the registry pattern in §e).
- **Top-level `await`.** No top-level statements exist (invariant A), which is what
  makes module init pure, loader dedup sound, and the static graph async-free. Use
  `async function main()`/`init()`.
- **Side-effect-only imports** (`import "./polyfill"`). Same root cause as TLA;
  replaced by explicit `Effect<Unit>` sequenced from `main` and typed asset imports.
- **Runtime glob / `import.meta.glob`.** A runtime-computed specifier set defeats
  the static chunk graph. Enumerate static `import(P)` thunks instead.
- **`import.meta.hot` / HMR.** A dev-server concern, orthogonal to the sound-bundling
  spec; not modeled here.
- **Module federation.** Runtime container negotiation has no compile-time
  interface, so no `Module<P>` can be synthesized.
- **Glob path-mapping** (`@/*`). Replaced by prefix-only aliases (O(1) resolution).
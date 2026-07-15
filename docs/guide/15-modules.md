# Modules

One file is one module. The module header names it, and the name maps to the
file's location on disk. Everything is private until you `export` it.

```devtype
module Auth.Session

import Std.String (isEmpty)

export type Session = { export user: String, export token: String }
export enum Role { export Admin, export Member, export Guest }

export let maxTries: Int = 3

export function login(user: String) -> Option<Session> {
  if isEmpty(user) { None } else { Some(Session { user, token: mint(user) }) }
}

function mint(user: String) -> String = `tok:${user}`     // private helper
```

```js
const Admin = { tag: "Admin" };
const Member = { tag: "Member" };
const Guest = { tag: "Guest" };
const maxTries = 3;
function login(user) {
  if (isEmpty(user)) { return { tag: "None" }; }
  else { return { tag: "Some", _0: { user, token: mint(user) } }; }
}
function mint(user) { return `tok:${user}`; }
export { Admin, Member, Guest, maxTries, login };
```

One DevType module compiles to one ES module. Only `export`ed names appear in the
trailing `export { … }`; `mint` is not exported, so it stays a plain local
function. Module-level `let` needs a type annotation and a single name, since it
is a declaration boundary printed into the module's interface.

## The header maps to the file path

`module Auth.Session` lives at `Auth/Session.dt` under the source root that
`Auth` resolves to in [`devtype.json`](../reference/config.md). Modules are
addressed by their dotted path, never by relative strings — `import Auth.Session`,
not `import "../auth/session"`. Raw string specifiers exist in exactly one place:
inside `.ffi.js` companion files (see [FFI](./16-ffi.md)).

## Imports

Imports come right after the header. There is one import form, with an optional
tail:

```devtype
import Std.Array (first, map)          // selective
import Std.Array (first as head)       // selective + rename
import Std.Array as A                    // namespace: use A.first
import Domain.User (User)               // bring a single name in
```

A namespace import (`as A`) binds one **compile-time qualifier**, not a runtime
object — `A.first` resolves to `Std.Array`'s `first` at check time and lowers to a
direct reference. The selective form binds exactly the names you list.

## Type-only erasure is automatic

There is no `import type`. The compiler works out, from actual uses, which
imported names are used only in type positions, and emits **no runtime import**
for those:

```devtype
import Domain.UserId (UserId)     // used only in signatures below
// => the emitted JS has NO import of Domain.UserId
```

Because erasure is derived from use, it cannot go stale: add the first *value*
use of an imported name and the runtime import materializes automatically. A
types-only edge also never forms a runtime import cycle, so two modules may refer
to each other's types freely.

## Re-exports and barrels

The re-export forms list a module's public surface in one place, using
brace-list syntax:

```devtype
export { login, User }                        // upgrade two local names to public
export { login as signIn }                    // rename a local item on export
export { User } from Domain.User              // selective re-export
export { make as makeUser } from Domain.User  // renamed re-export
export * from Domain.User                    // barrel: re-export all exports
export { type User as Account } from Domain.User  // OPAQUE re-export: type, no ctors
```

```js
export { login as signIn };
export { User } from "./Domain/User.js";
export { make as makeUser } from "./Domain/User.js";
export * from "./Domain/User.js";
// export { type User as Account } ...  ->  ERASED — no runtime constructor crosses.
```

Barrels are safe here. Because tree-shaking is provable, importing one name from
a barrel pulls zero runtime cost for the rest — the classic barrel-bloat problem
does not exist. Re-exports are shallow and explicit at every hop: a module's
export set is always computable from its own source. There are no default exports
and no side-effect-only imports — every name is named, and importing a module
runs nothing.

## `export impl` is an error

You never export an instance. Trait instances are coherent — at most one per
(trait, type) program-wide — so an `impl` is automatically in scope wherever both
its trait and its head type are. Writing `export impl` is a compile error; its
visibility is derived from the trait or head type. See
[Traits and impls](./05-traits-and-impls.md).

## Abstract types

Records and enums are transparent only if you individually `export` their fields
or variants. Omit that, and the type exports as *name only* — consumers can hold
and pass a value but cannot construct it or match on it. This is the standard
"opaque type, smart constructor" pattern, uniform across records and enums:

```devtype
export type Raw = { export text: String }
export type Clean = { export text: String }

// Variants are NOT individually exported => Validated is opaque outside here.
export enum Validated<T> { Valid(T), Invalid(String) }

export function validate(x: Raw) -> Validated<Clean> {
  if x.text == "" { Invalid("empty") } else { Valid(Clean { text: x.text }) }
}

export function unwrap(v: Validated<Clean>) -> Option<Clean> = match v {
  Valid(c) => Some(c),
  Invalid(_) => None,
}
```

Outside this module, the only way to make a `Validated<Clean>` is `validate`, and
the only way to read one is `unwrap`. The runtime representation is unchanged — no
boxing, no wrapper — hiding is purely a checker and interface concern.

## Module blocks: several modules in one file

A `module` block inside a file is a *real child module*. A block named `Types`
inside `App.Geo` is the module `App.Geo.Types` — its own interface, its own
emitted JS module, its own chunk identity:

```devtype
module App.Geo

// Shared code in the primary module is visible to every block below,
// even when private.
function clamp(n: Number, lo: Number, hi: Number) -> Number {
  if n < lo { lo } else { if n > hi { hi } else { n } }
}

export module Types {                    // => module App.Geo.Types (importable anywhere)
  export type Waypoint = { export lat: Number, export name: String }
}

module Internal {                        // => App.Geo.Internal — FILE-PRIVATE
  export function clampLat(lat: Number) -> Number = clamp(lat, -90.0, 90.0)
}

export function normalizedLat(w: Types.Waypoint) -> Number {
  Internal.clampLat(w.lat)               // qualified access to block members
}
```

The scoping rule: a block sees everything its enclosing module declares —
including private members like `clamp` — *lexically, downward*. The enclosing
module reaches a block's `export` members *upward, by qualified access*
(`Types.Waypoint`, `Internal.clampLat`).

Visibility splits two ways:

- **`export module`** is importable from any other file, like any module:
  `import App.Geo.Types (Waypoint)` works.
- A **plain `module`** block is file-private — internal organization that cannot
  be imported from another file. `import App.Geo.Internal (…)` from outside is an
  error.

Use blocks when a handful of modules share private helpers or types in one file.
For a whole feature folder meant to load as one unit, reach for sealing instead.

## Sealed subtrees

A sealed subtree extends "you cannot import around this boundary" from one file to
a whole directory. It is configured in `devtype.json`, not written in source:

```jsonc
// devtype.json
{ "sealed": ["App.Editor"] }
```

Every module strictly under `App.Editor` then becomes importable only from
*within* the subtree. Outside consumers reach it exclusively through the facade
`App.Editor` — its own exports and re-exports. A deep import from outside is a
compile error (`E-SEALED-IMPORT`). This makes the facade an airtight boundary for
[code splitting](./17-code-splitting.md) — the compiler can prove no eager edge
sneaks into the subtree. Details are in [reference/bundling](../reference/bundling.md).

## Typed asset imports

Assets — JSON, text, a URL, or raw bytes — come in through the static import rule
with a typed `with { … }` attribute. The kind is visible at the call site; the
[`devtype.json assets`](../reference/config.md) rule supplies the DevType type:

```devtype
import App.Config (AppConfig)
import Assets.Config (config) with { type: "json" }   // config : AppConfig
import Std.Meta (meta)

export function baseUrl() -> String = meta.url
export function configuredTitle() -> String = config.title
```

The kinds are `"json"`, `"text"`, `"url"`, and `"bytes"`. `json` inlines a frozen
literal (validated at build time against the configured type); `text` is a string
literal; `url` lowers to `new URL("<asset>", import.meta.url).href`; `bytes` is a
frozen `Uint8Array`. `import.meta` itself is not ambient — it is the typed value
`meta : ModuleMeta` from `Std.Meta`, and `meta.url` lowers to `import.meta.url`.
Because an asset binds a pure value, an unreferenced asset tree-shakes away.

## In JavaScript terms

A DevType module is an ES module: one file, named exports, no default export. The
mapping to the JavaScript you know:

| DevType | JavaScript |
| --- | --- |
| `import Std.Array (first)` | `import { first } from "./std/array.js"` |
| `import Std.Array (first as head)` | `import { first as head } from …` |
| `import Std.Array as A` | `import * as A from …` (but compile-time, erasable) |
| `export function f …` | `export { f }` |
| `export { X } from P` | `export { X } from "./P.js"` |
| `export * from P` | `export * from "./P.js"` |
| type-only import | *nothing emitted* (vs TS `import type`, which is intent only) |
| `import A (x) with { type: "json" }` | `with { type: "json" }` import attribute |

The differences that matter: privacy is real (unexported names never reach the
`export {}` list), there are no default or side-effect-only imports, type-only
erasure is computed rather than annotated, and tree-shaking is a guarantee rather
than a `sideEffects: false` promise.

---

See also: [Traits and impls](./05-traits-and-impls.md) · [FFI](./16-ffi.md) ·
[Code splitting](./17-code-splitting.md) ·
[config reference](../reference/config.md) ·
[bundling reference](../reference/bundling.md) ·
[JS output reference](../reference/js-output.md). Back to the
[guide index](../index.md).

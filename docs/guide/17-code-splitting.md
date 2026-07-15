# Code splitting

`import(P)` is an expression that loads a module `P` as a separate async chunk.
Its type says everything: loading is asynchronous and can fail.

```
import(P) : Promise<Result<Module<P>, ImportError>>
```

```flint
module App.Main

import App.Dom (Dom)
import App.Editor (Doc)                // Doc comes through the sealed facade
import Std.Import (ImportError)

export async function openEditor(root: Dom, doc: Doc) -> Result<Unit, ImportError> {
  let m = await import(App.Editor)?     // m : Module<App.Editor>
  m.mount(root, doc)                    // checked against the facade's exports
  Ok(())
}
```

`await` runs the load; `?` propagates an `ImportError` (a 404, a timeout, an eval
throw). What comes back, `m`, is a `Module<App.Editor>` — a precise, typed view of
the module's exports. This is stronger than TypeScript's `typeof import("…")`:
there is no `any`, no widening, and a typo like `m.moutn` is a compile error.

`ImportError` is the std enum — import it, do not redeclare it:

```flint
import Std.Import (ImportError)
// enum ImportError { Fetch(JsError), Timeout }
```

## `Module<P>` is a compiler-synthesized view

`Module<P>` is a type-level view over `P`'s namespace whose value members are
`P`'s public `function`s and `let`s, at their declared signatures. Because
signatures are mandatory, the compiler knows `P`'s full interface from its
interface file alone — never its bodies. Member access is checked against that
interface: `m.mount(root, doc)` is verified against `App.Editor`'s exported
`mount`; anything else is rejected at compile time.

Access lowers to a direct field read on the namespace object — `m.mount` becomes
`ns.mount`, not a copy into a synthesized record. So liveness equals *which
members you actually reference*, and tree-shaking holds across the async split:
importing the editor and calling only `m.mount` keeps `mount` live and lets
`toolbar` shake away. Type members (`export type`, `export enum`) contribute to
`Module<P>`'s *type* view and emit no runtime field.

## The path must be a static literal

`import(P)` requires a static `ModulePath` literal — the bundler must see the
target to cut the chunk graph, and `Module<P>` needs a compile-time interface. A
computed specifier is a compile error. For genuinely runtime-chosen modules, use a
typed registry: a map of static `import(P)` thunks where only the *selection* is
dynamic. Every split point stays static and typed:

```flint
// each entry is a static split point; only the lookup key is runtime data
let plugins = mapOf([
  ("csv",  () => import(Plugins.Csv)),
  ("xlsx", () => import(Plugins.Xlsx)),
])
```

## Sealed subtrees make an airtight split unit

The risk with lazy loading is a leak: you design `App.Editor.*` to load together
behind `import(App.Editor)`, and then someone deep-imports a leaf from the main
bundle — the leaf is pinned eagerly and the split silently evaporates. Sealing
turns that leak into a compile error.

List the facade path in `flint.json`:

```jsonc
// flint.json
{
  "sealed": ["App.Editor"],
  "splitting": { "strategy": "manual", "groups": { "editor": ["App.Editor"] } }
}
```

The facade re-exports exactly the subtree's public surface; the leaves stay
importable only from *within* the subtree:

```flint
module App.Editor

// The ONLY surface outside consumers may import — and the single
// import(App.Editor) split point for the async editor chunk.
export { type Doc } from App.Editor.Api
export { mount, toolbar } from App.Editor.Mount
```

Now the boundary is enforced. A deep import from outside — static or dynamic — is
`E-SEALED-IMPORT`:

```
error[E-SEALED-IMPORT]: `App.Editor.Mount` is under the sealed subtree `App.Editor`; import it via the facade `App.Editor`
 --> src/Main.flint:4:1
  |
4 | import App.Editor.Mount (mount)
  | ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^
```

With sealing plus a `splitting.groups` entry, the compiler can prove no eager edge
into the subtree exists — `import(App.Editor)` is the one sanctioned entrance, so
the facade is a provably airtight split unit. Splitting *policy* (chunk names,
prefetch/preload, retry, timeout) lives entirely in `flint.json`; see
[config](../reference/config.md) and [bundling](../reference/bundling.md) for the
manifest and loader.

## The emitted JavaScript

`import(App.Editor)` lowers to a call into one shared loader, `__flintImport`,
which wraps native `import()` into the `Promise<Result<…>>` shape:

```js
async function openEditor(root, doc) {
  const _r0 = await __flintImport(
    () => import("/chunks/editor.951edc12b6.js"),  // STATIC string literal => the chunk cut
    (ns) => ns,                                    // identity view: m.mount === ns.mount
    {}
  );
  if (_r0.tag === "Err") return _r0;               // ? propagates ImportError
  const m = _r0._0;
  m.mount(root, doc);                              // ns.mount — toolbar stays shakeable
  return { tag: "Ok", _0: undefined };
}
```

Three things to note. The `import("…")` argument is always a string literal baked
at the split site — that is what lets the bundler cut the chunk graph and what
keeps the loader from ever computing a specifier at runtime. The projection is a
fixed accessor (`(ns) => ns` here), never a record copy, so referenced members
stay live and the rest shake. And a fetch failure is reified into `Err` inside the
loader — `import(P)` introduces no new crash channel; `!` remains the only one.

## In JavaScript terms

`import(P)` is JavaScript's dynamic `import()`, with three sharp edges filed off:

- **Precise, not loose.** JavaScript's `import("./editor")` gives you a namespace
  typed as `any` (or, in TypeScript, a widened `typeof import`). `Module<P>` is
  the exact interface — member typos are compile errors.
- **Failure is in the type.** A JavaScript dynamic import returns a Promise you
  must remember to `.catch`. Flint's is `Promise<Result<Module<P>, ImportError>>`
  — the failure is a value you handle with `?`, `match`, or `do`.
- **The boundary is enforced.** In JavaScript, "please import the barrel, not the
  leaf" is a convention. Sealing makes it a compile error, so a lazy chunk cannot
  silently leak into the main bundle.

The lowering is the dynamic `import()` you would write by hand — a static string
specifier, awaited, with the fetch-failure branch already wired to `Err`.

---

See also: [Modules](./15-modules.md) · [Async](./12-async.md) ·
[Errors as values](./09-errors-as-values.md) ·
[config reference](../reference/config.md) ·
[bundling reference](../reference/bundling.md) ·
[JS output reference](../reference/js-output.md). Back to the
[guide index](../index.md).

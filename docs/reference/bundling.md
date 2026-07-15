# Bundling reference — chunk graph, manifest, loader, tree-shaking

The bundling internals: how the chunk graph is computed, how outputs are hashed,
the `manifest.json` format, the runtime loader protocol, and why tree-shaking is a
theorem rather than a heuristic. Config *specifics* (the `devtype.json splitting`
keys) live in [`./config.md`](./config.md); this page covers the model.

- Landing: [`../index.md`](../index.md)
- Code-splitting guide: [`../guide/17-code-splitting.md`](../guide/17-code-splitting.md)
- Interfaces & incremental: [`./interfaces.md`](./interfaces.md)
- Emitted JS shapes: [`./js-output.md`](./js-output.md)

Bundling is **firewalled**: type-checking emits `(M.dti, M.js, M.js.map)` per
module in parallel; the chunk-graph/tree-shaking/minify phase consumes the
already-validated `*.js` only, runs on `build --release`, and never sits on the
type-error feedback path.

## The chunk model

Inputs: the static module graph *G* (edges from each module's `import` header)
plus the split points *S* (every `import(P)` site).

- One **entry chunk** per `devtype.json entries[]` item.
- One **async chunk** per `import(P)` split point.
- For every module, compute `owners(m)` = the set of chunk-roots that reach it
  without crossing another async root:

| `|owners(m)|` | placement |
| --- | --- |
| 1 | that chunk |
| ≥ 2 | a **shared chunk** keyed by the owner-set (automatic common-chunk extraction, zero config) |

A module reached both statically and via a split is placed by its owner-set (a
shared chunk if owners ≥ 2), never duplicated by hand.

**Split-model precedence.** Manual `splitting.groups` placements **override**
automatic owner-set placement *only for the listed/named modules*; everything
else uses owner-sets. A group whose name collides with a `groups` key must agree,
else **`E-CHUNK-CONFLICT`**. **Same-named split points merge** into one chunk (the
union of their reachable modules — a legitimate manual grouping, not an error).

A **sealed** facade (a `devtype.json sealed` path) plus a `splitting.groups` entry
makes `import(Facade)` an **airtight split unit**: deep imports into the subtree
are `E-SEALED-IMPORT`, so the compiler can prove no eager edge into the subtree
exists. A `foreign` companion is **not** a node in the chunk graph — it is fused
with its module (`owners(companion) := owners(module)`), riding in the same chunk
and joining that chunk's `sources[]`.

## Hashing & determinism

Identical inputs yield **byte-identical** output:

- Module ids are canonical dotted `ModulePath` strings.
- Within a chunk, modules are topologically ordered with lexicographic
  tie-breaks; export order is source order; owner-sets are sorted before hashing.
- Output files are named `<name>.<blake3-hash>.js` — a content hash.
- A chunk that references another (statically or via `import(P)`) embeds the
  target's **hashed filename at emit time**, so chunks are hashed in dependency
  order and a child's content change re-hashes its importers up the reference
  chain. That cascade is intended.

`ChunkId` (`c0`, `c1`, …) is a short stable id assigned in deterministic order;
the *filename* carries the hash, so an id never churns when a hash changes.
Per-module `(M.js, M.js.map)` are produced before bundling; individual maps merge
with correct offsets and the manifest's `sources[]` paths, so every stack frame
resolves to its `ModulePath`/`.dt`. Tree-shaken declarations contribute no
mappings.

## `manifest.json`

The bundler emits a manifest mapping every module to its hosting chunk; the
runtime loader and the HTML emitter are its only consumers.

```
manifest.json
├─ version, target, publicPath
├─ entries : { <name>: ChunkId }
├─ modules : { <ModulePath>: ChunkId }     // EVERY emitted module → chunk
└─ chunks  : { <ChunkId>: {
      file,                                 // <name>.<hash>.js
      kind,                                 // "entry" | "async" | "shared"
      integrity,                            // subresource-integrity digest
      deps    : [ ChunkId ],               // preloaded first
      modules : [ ModulePath ],            // topo + lex ordered
      sources : [ String | [String, String] ],
                                            // per-module .dt path, SAME order (source maps);
                                            // a module with an FFI companion contributes
                                            // [tesPath, companionPath] in its position
      hints   : { prefetch: Bool, preload: Bool },
      exports : [ String ] } }             // live exported names after tree-shaking
```

`sources[]` stays a 1:1 parallel array with `modules[]` (consumers indexing
`sources[i]` by `modules[i]` keep working); a companion has no `ModulePath`, so
`modules{}` is unchanged. The entry HTML emitter injects `<link
rel=prefetch|preload>` for reachable chunks whose `hints` are set; the runtime
loader may additionally prefetch on idle. The manifest is consumed only for
`deps` preloading and prefetch/preload hints — **never** to compute an `import()`
argument.

## The loader protocol

A single shared runtime helper wraps native `import()` into `Promise<Result<…>>`.
It is emitted **once per build** in `runtime.js` — a bundler resource (it lives
under `devtype_bundle`), **not** the dissolved `@devtype/runtime` package (which no
longer exists — runtime behaviors live in std module companions, PRIM model).
`runtime.js` **never throws**: a fetch failure routes into the typed-error channel
exactly like an `Except` firewall.

```js
export async function __devtypeImport(loader, project, opts) {
  try {
    const ns = (opts && opts.timeout)
      ? await __withTimeout(loader(), opts.timeout)
      : await loader();
    return { tag: "Ok", _0: project(ns) };
  } catch (e) {
    if (e && e.__timeout) return { tag: "Err", _0: { tag: "Timeout" } };
    return { tag: "Err", _0: { tag: "Fetch", _0: new JsError(String(e)) } };
  }
}
```

`__devtypeImport(loader, project, opts)`:

- **`loader`** — the site's thunk holding a **string-literal** specifier (`() =>
  import("/chunks/App.Editor.7c1d9e2f0a.js")`), so ESM static analysis and the
  chunk cut hold. The bundler substitutes the hashed filename at emit time.
- **`project`** — reads only the *referenced* members (no eager re-projection);
  the identity view `(ns) => ns` when `m.x` maps directly to `ns.x`.
- **`opts`** — `{ retry?, timeout? }`. `__withTimeout` rejects with `{ __timeout:
  true }`, which the loader maps to `Err(Timeout)`.

Result: `Ok(project(ns))` on success; `Err(Timeout)` or `Err(Fetch(JsError))` on
failure — `Std.Import.ImportError` is `enum ImportError { Fetch(JsError), Timeout
}`. There is **no** `MANIFEST.modules[id]` indirection on the hot path, no
computed `import(publicPath + meta.file)`, and no `ns[id] !== undefined` sniff. A
manifest/desync that makes a chunk unfetchable is a deploy-bug *invariant
violation*, surfaced as a host `Fetch(JsError)` (or a panic via `!`), never a
recoverable `MissingExport` branch — a well-typed `import(P)` cannot have a
missing export at runtime because the export set is a compile-time fact. The entry
chunk imports `runtime.js`, calls `__devtypeInitManifest`, then runs `main()`.

A first-class `() => import(P)` thunk lowers to the same loader call, memoized by
the chunk cache (`p ||= __devtypeImport(…)`). Concurrent loads dedup to one fetch —
safe because module init is pure.

## Tree-shaking as a theorem

Dead-`export`-member elimination is provable by **local** analysis. Three language
invariants make it hold:

| Invariant | Statement |
| --- | --- |
| **A** — declarations-only top level | `Module = "module" … Import* Declaration*`: no top-level statement/expression, so loading a module evaluates nothing observable — it only binds names (this is also why top-level `await` is impossible) |
| **B** — effects are values | an `Effect<T>` at top level is a thunk; building it runs nothing |
| **C** — pure initialization | a non-`Effect` module-level `let` initializer is referentially transparent and cannot throw (pure DevType cannot throw) |

Therefore removing any non-live member, or any module with no live members, cannot
change observable behavior. Liveness is a static reference walk rooted at the
entries' `main` (plus a configured public surface for libraries) — no inference,
no whole-program type pass. DevType shakes at **declaration granularity**: a module
exporting `[a, b, c]` where only `b` is live emits only `b`.

**This holds across async chunks** *because* `Module<P>` member access lowers to
direct namespace field access (`ns.mount`) rather than an eager re-projection that
would pin every exported member. `import(Feature.Editor)` then only `m.mount`
keeps `mount` live and lets `version`/`toolbar` shake.

JS/TS cannot make this guarantee — their module top level is arbitrary executable
code, forcing the `sideEffects: false` *promise* in package.json. DevType guarantees
by construction what that flag promises.

### The two governed exceptions

1. **Effectful externals.** npm packages imported by companions may run
   import-time effects; they are declared in `devtype.json externals` with a
   `sideEffects` marker (default: assume effectful) and are never shaken or
   reordered.
2. **Unsafe-top-level companions.** A `foreign` companion under the explicit
   opt-out (`ffi.allowUnsafeTopLevel` + an in-file pragma) ships verbatim and is
   treated exactly like an effectful external. All *other* companions pass the
   `E-FFI-TOPLEVEL` declarations-only lint, so invariant A — and the shaking
   theorem — extends over hand-written glue, including member-level dropping of
   dead foreign implementations (suspended per file if the scan finds
   `eval`/`Function`/`with` — `W-FFI-EVAL` forces that one file to ship whole).

## Related diagnostics

| Code | Meaning |
| --- | --- |
| `E-CHUNK-CONFLICT` | a `splitting.groups` name collides with a group placement that disagrees |
| `E-SEALED-IMPORT` | a deep import (static or dynamic) into a sealed subtree from outside |
| `W-FFI-EVAL` | `eval`/`Function`/`with` in a companion — member-level shake disabled for that file |

See [`./config.md`](./config.md) for the `splitting`, `externals`, and `ffi`
keys, and [`./errors.md`](./errors.md) for the full error index.

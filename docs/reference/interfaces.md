# `.fli` interface files & incremental checking

`.fli` files are Flint's auto-derived module interfaces — the cross-module analog
of ReScript `.cmi` / TS `isolatedDeclarations`, but **always on**, because
boundary signatures are mandatory. They are what make cross-module checking
incremental: body edits are free, only export *signature* edits ripple.

- Landing: [`../index.md`](../index.md)
- Bundling & chunk graph: [`./bundling.md`](./bundling.md)
- Modules guide: [`../guide/15-modules.md`](../guide/15-modules.md)
- FFI guide: [`../guide/16-ffi.md`](../guide/16-ffi.md)

## Derivation

`M.fli` is a **pure syntactic projection** of `M.flint`, computed with zero
inference: keep every `export` declaration, **erase all bodies** (function bodies,
`let` initializers, trait/impl method bodies, default bodies), and pretty-print
the remaining signatures in canonical order. Non-`export` declarations never
appear. The interface unit is the *module* — each `module` block emits its own
`.fli`.

## What an `.fli` contains

| Source declaration | `.fli` entry |
| --- | --- |
| `export function f(…) -> T` | the full signature (params + return + `throws`/`async` markers) |
| `export let x: T = …` | name + type (**no** initializer) |
| `export type` / `export enum` | kind + arity; variants/fields **only if individually `export`**, else abstract (name+kind+arity) |
| `export trait` | trait + method signatures + default method *signatures* |
| `impl Trait<T>` | a coherence row `(Trait, HeadTypeCtor)` with method signatures |
| `foreign function`/`foreign let`/`foreign type` | the Flint-facing signature, indistinguishable from native |
| `export { … } from P`, `export *` | re-export **edges** (not copied signatures) |

**Foreign is invisible to importers.** `export foreign function parseDate(s:
String) -> Option<Date>` prints as `export function parseDate(s: String) ->
Option<Date>`. There is **no** fallibility bit — the return type *is* the
fallibility interface (an `Except`-shaped return is an ordinary row shape). The
`async` marker **is** serialized (a calling-convention bit — async foreign fns are
awaited directly in run position — not erasable sugar); the JS target string, the
companion path, and foreign-ness itself are excluded as private lowering detail.
`export foreign type T<K, V>` prints as an abstract type (name + kind + arity).

Consequently, swapping a native body for a foreign one (or back) at the **same
signature** leaves the `.fli` hash unchanged → zero dependent rechecks. A
dependent module never opens the `.ffi.js` at all.

## Coherence-row ownership

An `impl Trait<T>` emits its coherence row into the `.fli` of the module that
**owns** the impl — the orphan-rule home (the module defining `Trait` or `T`).
The canonical owner is deterministic: the **trait's** module if both are local,
else the local one. The row appears in **exactly one** `.fli`; downstream modules
learn the instance by importing either `Trait` or `T`, whose `.fli` carries or
transitively references the row. This preserves O(1), non-overlapping resolution
and a clean incremental hash story. `export impl` / `export derive` do not exist
(instance visibility is derived, not declared).

## The incremental formula

`check(M)` is a pure function of a content hash:

```
check(M) = hash( compiler_version
               ⧺ hash(M.flint)
               ⧺ sorted( direct-import .fli hashes )
               ⧺ ffiFingerprint(M) )       // omitted when M has no companion
```

Artifacts live in a content-addressed store under `.flint-cache/`. Independent modules
check in parallel; the cache is shareable across machines/CI (parallelism cannot
change results).

## The core guarantee — body edits are free cross-module

Changing any body, a companion body, or any private declaration cannot alter the
printed `.fli`, so its content-hash is unchanged, so **no dependent is
rechecked**. Only `export` *signature* edits ripple — exactly the edits that can
break a caller. Propagation stops at the first module whose own `.fli` is
byte-identical after re-derivation.

```
EDIT the BODY of withdraw in Account.flint
  → re-derive Account.fli; hash IDENTICAL → recheck Account ALONE; importers: cache HIT.

ADD a PARAM to withdraw
  → Account.fli hash CHANGES → recheck DIRECT importers; propagation STOPS at the
    first module whose own .fli is unaffected. Cost = the signature blast radius.
```

Barrels (`export *`) widen that blast radius by design: a barrel's `.fli` records
re-export *edges*, so editing a re-exported module's **body** never touches the
barrel, but editing a re-exported **signature** invalidates the barrel's `.fli`
and thus its importers. In hot incremental paths, import from leaf modules
(`flint.json barrelHints.eagerCheck: false` resolves barrel edges lazily).

## Mutual recursion & cycles

| Cycle kind | Status |
| --- | --- |
| **Function cycles** | always fine — mutual recursion via `function`/lambda bodies forms **no** init edge and no rechecking edge beyond the normal `.fli` signature dependency |
| **Type cycles** | fine — types are erased; co-check the SCC in one pass. The SCC is the granule *only* for its cyclic members; editing any member's body still doesn't change any member's `.fli`, so importers outside the SCC are unaffected. Types-only usage breaks most such cycles into single-module granules automatically |
| **Value-init cycles** | compile error `E-INIT-CYCLE` — a module-scope `let` reading another module's `let` that reads back would be a JS temporal-dead-zone read |

`E-INIT-CYCLE` is computed over module-level `let` **initializer value-reference**
edges (post name-resolution), derived from *actual value uses* and **independent
of import-statement kind** — so an erased types-only back-edge can never launder a
real value cycle past it. The sanctioned runtime cycle-breaker is `import(P)`
(async, erased from the static graph). A type-cyclic SCC's cache key is
`hash(compiler_version ⧺ sorted(member .flint hashes) ⧺ sorted(external imports'
.fli hashes))`.

## Foreign companions extend the scheme

For a module `M` with a companion `M.ffi.js`, `check(M)` additionally keys on
`ffiFingerprint(M)` — a hash over syntactic scans, never JS type analysis:

```
scan(F)           = hash( compiler_version ⧺ hash(F) )   // µs-scale, one file, syntactic

ffiFingerprint(M) = hash( scan(companion): sorted export names ⧺ per-export kind
                        ⧺ scanned arity (or the stable token "unknown")
                        ⧺ for each file H in the companion's TRANSITIVE relative-helper
                          closure (sorted): lint-relevant syntactic digest of scan(H)
                          (top-level form shapes + banned-token presence: eval/Function/with)
                        ⧺ resolved ffi config inputs: (allowUnsafeTopLevel ∋ M) ⧺ extraExports mode )
```

Chunk **emit** keys additionally on the *full* content hash of every member
`.ffi.js` (plus helpers) and `ffi.devAssertions`. Consequences:

| Edit | Effect |
| --- | --- |
| `.ffi.js` **function body** | file hash changes, rescan that one file, fingerprint **unchanged** → `check(M)` is a cache **HIT**, `M.fli` untouched, **no module rechecked**; only the hosting chunk re-emits (its filename hash rolls; `ChunkId` is stable) |
| Remove a companion export | fingerprint changes → recheck `M` alone → `E-FFI-MISSING`; dependents untouched |
| Add a companion export | `W-FFI-EXTRA` until declared |
| Edit `flint.json` `ffi` block | fingerprints of companion-bearing modules change → those modules re-lint; nothing else type-checks |
| Edit a helper's top-level *shape* or add `eval`/`Function`/`with` | busts `check(M)`, re-lints; a body-only helper edit stays a cache hit |

Foreign signatures print into `M.fli` indistinguishably from native ones, so the
whole incremental story is uniform. See the [FFI guide](../guide/16-ffi.md) for
the companion contract.

## Related diagnostics

| Code | Meaning |
| --- | --- |
| `E-PRIVATE-LEAK` | an exported signature names a type not reachable by its importers |
| `E-INIT-CYCLE` | module-scope `let` initializer value cycle |
| `E-FFI-MISSING` | declared foreign member has no matching companion export |
| `W-FFI-EXTRA` | companion export not declared `foreign` (severity: `ffi.extraExports`) |
| `E-COHERENCE-DUP` | duplicate instance for a `(trait, head type)` (a derive *is* an impl) |

See the full error index in [`./errors.md`](./errors.md).

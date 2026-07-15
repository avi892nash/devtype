# Compiler architecture

This is a short map of how the compiler is built. The full, authoritative
write-up — stage by stage, with the algorithm chosen at each step and why — lives
next to the code at [`compiler/ARCHITECTURE.md`](../../compiler/ARCHITECTURE.md).
This page summarizes it and points into the rest of the documentation.

[← back to the docs index](../index.md)

## The pipeline

```
.dt sources ── lex ── parse ── resolve ── check ── emit JS ── bundle ── dist/
devtype.json          │       │        │  .dti     │typed HIR │          │
*.ffi.js ── scan ───┴───────┴────────┴───────────┴──────────┴──────────┘
```

The design premise, inherited from the language: **every expensive thing a
compiler normally does was made unnecessary by a language rule.** Mandatory
boundary signatures make checking per-declaration; no structural subtyping means
unification never walks a subtype lattice; no type-level computation means the
instance solver is a hash lookup, not an interpreter.

## Crates

| Crate | Responsibility |
| --- | --- |
| `devtype_base` | Spans, the string interner, diagnostics and rendering. |
| `devtype_syntax` | Lexer, parser (and `.dti` reader), printer. |
| `devtype_types` | Types, unification, `.dti` derivation and hashing. |
| `devtype_check` | Module graph, name resolution, type/effect checking, derive. |
| `devtype_codegen` | JavaScript emission. |
| `devtype_ffi` | The `.ffi.js` companion scanner and verifier. |
| `devtype_bundle` | Liveness, chunking, hashing, the manifest, the loader. |
| `devtype_cli` | The `devtype` driver (the incremental, parallel build waves). |
| `devtype_playground` | A local web UI over the compiler front end. |

## Stages, in brief

- **Lex** — one pass, byte cursor, never fails hard. Newlines are flags on the
  following token (how a newline-significant grammar stays LL(1)/LL(2)). User
  operators are maximal-munch; comments win mid-munch.
- **Parse** — hand-written recursive descent, ≤ 2 tokens of lookahead, into an
  arena AST. Operator chains parse flat and are re-associated later by the
  fixity declarations in scope, so parsing never needs precedences that imports
  define. `>>`-splitting handles nested generics. Recovery synchronizes at
  declaration granularity.
- **Resolve** — files are discovered from `devtype.json` alias roots and indexed by
  their `module` header (blocks are real modules). Two passes: collect names,
  then resolve every reference to a stable `DefId`. Sealed subtrees, interface
  self-containment, and module-init cycles are enforced here. See
  [modules](../guide/15-modules.md).
- **Interfaces** — a module's `.dti` is a canonical textual print of its exported
  signatures with bodies erased, hashed with blake3. This is the load-bearing
  artifact: `check(M)` is a pure function of `M`'s source, its imports' `.dti`
  hashes, and its FFI fingerprint, so a body edit rechecks nothing downstream.
  See [interface files](../reference/interfaces.md).
- **Check** — signatures first (each lowers to a `Ty`; the instance table maps
  `(trait, head) → instance` for O(1) coherent lookup), then bodies via
  bidirectional checking against an immutable context. Effects (`async`/`throws`)
  are colors threaded from the signature; `?` classifies into one of the spec
  contexts; exhaustiveness is Maranget's usefulness algorithm. `derive` generates
  an ordinary impl as AST and runs it through the same body checker.
- **Emit** — a directed walk of AST + typed HIR; one DevType module = one ES
  module. The lowerings of the four known monads are **normative semantics**, not
  optimizations. Traits become dictionary objects; the pipe and user operators
  vanish. Output is deterministic, readable JS. See
  [JS output](../reference/js-output.md).
- **FFI scan** — a small scanner reads only the top-level *shape* of `.ffi.js`
  companions (never full JS): export names/kinds/arity, a top-level purity lint,
  and a fingerprint that feeds the cache key. See [FFI](../guide/16-ffi.md).
- **Bundle** — liveness is a declaration-granularity reference walk from the
  entries (sound because a module's top level only binds names — the
  tree-shaking theorem). Deterministic chunking, blake3 filenames, a manifest.
  See [bundling](../reference/bundling.md).

## Parallelism

The driver runs in waves: files lex/parse and companions scan in parallel; then
modules check in import-DAG order (each needs only its imports' *interfaces*,
never their bodies); then, for `build`, bundling runs single-threaded after
checking. Effective parallelism is the width of the module graph; the cache key
formula makes results shareable across machines.

## Design history

Where the implementation and the spec ever disagreed, the conflict was ruled
explicitly and logged in [`DECISIONS.md`](../DECISIONS.md) — never patched
silently. That file is the single home for design history.

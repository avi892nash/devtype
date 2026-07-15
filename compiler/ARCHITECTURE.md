# The DevType compiler — architecture and algorithms

How the compiler works, stage by stage, and why each algorithm was chosen.
The design premise, inherited from the language: **every expensive thing a
compiler normally does was made unnecessary by a language rule**, so each
stage below is a simple algorithm running on a small, local input.

```
.dt sources ── lex ── parse ── resolve ── check ── emit JS ── bundle ── dist/
devtype.json          │       │        │  .dti     │typed HIR │          │
*.ffi.js ── scan ───┴───────┴────────┴───────────┴──────────┴──────────┘
```

Crates: `devtype_base` (spans, interner, diagnostics), `devtype_syntax`
(lexer/parser/printer), `devtype_types` (types, unification, `.dti`),
`devtype_check` (resolution + checking), `devtype_codegen` (JS emission),
`devtype_ffi` (companion scanner, M8), `devtype_bundle` (M9), `devtype_cli` (M10),
plus `devtype_playground` (local web UI) and `runtime/` (the JS runtime).

## Stage 1 — Lexing (`devtype_syntax::lexer`)

Single pass, byte cursor, never fails hard: every malformed input yields an
`Error` token + diagnostic and continues.

- **Newlines are flags, not tokens.** The lexer sets `NEWLINE_BEFORE` on the
  token following a line break. The parser's "end of statement?" check is one
  flag read — this is how a newline-significant grammar stays LL(1)/LL(2).
- **String interpolation** runs on an explicit mode stack: `"a ${` pushes
  expression mode with a brace counter; nesting is unbounded and iterative.
- **User operators**: maximal munch over the operator alphabet, then one
  exact-match check against the structural-token list (`->`, `..`, `|`, …).
  Comments win mid-munch (`a+//x` is a comment, so no user operator can
  contain `//` or `/*`).

## Stage 2 — Parsing (`devtype_syntax::parser`)

Hand-written recursive descent, at most two tokens of lookahead, following
dispatch notes written directly in `grammar/devtype.ebnf`.

- **Arena AST**: nodes live in flat `Vec`s indexed by `ExprId/TypeId/PatId/
  DeclId` — cheap to allocate, cheap to walk, trivially serializable.
- **Gt-splitting**: `Effect<Option<Coords>>` lexes `>>` as one token; where
  the parser expects `>` to close type arguments it splits the token in place
  (consume one `>`, re-classify the remainder).
- **Operator chains parse flat** (`a |> f |> g` is a list, not a tree) and are
  re-associated later by the fixity declarations in scope — parsing never
  needs to know precedences that imports define.
- **Error recovery** synchronizes at declaration granularity: one broken
  declaration never cascades. A depth counter (limit 1000) plus a 64 MiB
  worker stack make "never aborts" a tested guarantee, not a hope.
- The same parser reads `.dti` interface files ("interface mode") — there is
  no second parser to keep in sync.

## Stage 3 — Module graph + name resolution (`devtype_check::{graph,resolve}`)

- Files are discovered from `devtype.json` alias roots and indexed by their
  declared `module` header. `module X { }` blocks are real modules; resolving
  `App.Geo.Types` probes its own file, then ancestor files' blocks — at most
  path-depth probes.
- **Two-pass resolution**: pass 1 collects every module's declared + imported
  + re-exported names into scope tables; pass 2 resolves every reference to a
  `DefId` (a stable `(module, name, kind)` identity). No laziness, no
  on-demand anything — resolution output is deterministic and totally ordered.
- Enforced here: sealed subtrees (`E-SEALED-IMPORT`, both static and
  `import(P)` sites), interface self-containment (`E-PRIVATE-LEAK`),
  module-init value cycles (`E-INIT-CYCLE`, exhaustive expression walk).

## Stage 4 — Interfaces: `.dti` files (`devtype_types::dti`)

A module's interface is a **canonical textual print of its exported
signatures** — bodies erased, deterministic ordering, hashed with blake3.
This is the load-bearing artifact of the whole design:

> `check(M)` is a pure function of `hash(M's source, M's direct imports'
> .dti hashes, M's FFI fingerprint)`.

Editing a function body provably cannot change the `.dti` bytes, so no
dependent module's cache key changes → **zero rechecks**. A signature edit
ripples exactly one level at a time and stops at the first byte-identical
interface. Incremental compilation is a content-addressed cache, not a
dependency-tracking framework (deliberately no salsa).

## Stage 5 — Type checking (`devtype_check::{check,body}`)

Per-declaration, in two layers:

**Signatures first** (`check.rs`): every declaration's signature lowers to a
`Ty` (nominal ctors keyed by `DefId`; function types carry their `throws`).
Kinds are declared arities — checked, never inferred. The **instance table**
maps `(trait, head-ctor) → instance`: coherence means resolution is one hash
lookup, no backtracking search. Conformance checking **skolemizes** generics
(rigid constants) so an impl can't permute type parameters undetected.
Instances are *conditional*: `impl<A: Eq> Eq<Option<A>>` records per-argument
bounds that are re-checked at every use.

**Bodies second** (`body.rs`): classic bidirectional checking — `check(expr,
expected)` / `infer(expr)` — against an immutable context (imports'
interfaces, the instance table, the declaration's own signature). Unification
is syntactic (no subtyping exists), with row-polymorphic record unification
and an occurs check; substitutions are declaration-local and linear. Lambdas
check against the expected function type, so local inference never escapes a
declaration. Output is **typed HIR**: per-expression types, resolved callees,
dictionary requirements, and one table per effect construct.

**Effects** (M5): `async`/`throws` are *colors* threaded from the signature —
a colored call is legal iff the caller shares the color (exact error type,
alias-expanded, no widening); `try` discharges to `Result`. The `?` operator
classifies against a stack of hard boundaries (function / do-block / lambda)
into exactly one of the nine spec contexts C1–C9. Do-blocks are classified by
the expected type's head constructor — an O(1) nominal check for the four
compiler-known monads, an instance lookup for user monads. Pattern-match
exhaustiveness is **Maranget's usefulness algorithm** (specialized matrices,
witness generation, element-aware array coverage, guard non-contribution).

**Derive** (M6): `derive impl Eq<Point>` generates an ordinary impl *as AST*
and runs it through the same body checker as hand-written code — the checker
validates the generator, so there is no second trusted code path. Recursive
and mutually-recursive derives resolve as a coinductive fixpoint with
row-removal cascade on failure.

## Stage 6 — Code generation (`devtype_codegen`, M7)

Emission is a directed walk of AST + typed HIR per module; one DevType module =
one ES module. The distinctive rule: **the lowerings of the four known monads
are normative language semantics**, not optimizations —

- Option/Result do-blocks and `?` → flat `const/if/return` sequences,
- Effect → exactly one `() => { … }` thunk,
- Promise → native `async`/`await`,
- user monads only → `M.bind(m, x => …)` closures.

`throws` functions are plain JS functions throwing a `DevTypeRaise` wrapper;
`try` is one inline `try/catch` that catches *only* `DevTypeRaise` (panics
always propagate). Traits become dictionary objects (`Area_Shape`);
monomorphic calls are direct, bounded generics thread the dictionary as a
parameter. Enums are `{ tag, _0 }` objects with singleton nullary variants.
The pipe and all user operators vanish at compile time (inlined calls).
Output is deterministic, readable, 2-space-indented JS validated structurally
and *behaviorally* (run under node) against checked-in goldens.

## Stage 7 — FFI verification (`devtype_ffi`, M8 — planned)

A small hand-written scanner parses only the top-level *shape* of `.ffi.js`
companions (never full JS): export names/kinds/arity, a purity lint for the
top level (tree-shaking safety), transitive relative-helper walk, and a
content fingerprint that feeds the cache key. Verification is then a set
comparison against the module's `foreign` declarations (`E-FFI-MISSING`,
`W-FFI-EXTRA`, …).

## Stage 8 — Bundling (`devtype_bundle`, M9 — planned)

Liveness is a declaration-granularity reference walk from the entries —
sound because a module's top level only binds names (the tree-shaking
theorem). Chunks: entry roots + one async root per `import(P)` site;
ownership by BFS; shared chunks keyed by sorted owner-set; `devtype.json`
groups override. Deterministic output (topo+lex ordering, blake3 filenames,
manifest). Bundling runs strictly after checking — a bundler bug can never
appear as a type error.

## Parallelism (M10 — planned; the design the language guarantees)

- **Wave 1**: every changed file lexes/parses in parallel; companions scan in
  parallel (no dependencies exist at this stage).
- **Wave 2**: modules check in import-DAG order (Kahn's algorithm, atomic
  in-degree counters, rayon work-stealing); each module task = resolve →
  check → print `.dti` → emit JS. A module needs only its imports'
  *interfaces*, never their bodies — the language rule that makes this legal.
- **Wave 3**: bundle (build only).

Effective parallelism = the width of the module graph; the serial floor = its
depth. The cache key formula (stage 4) makes the cache shareable across
machines.

## Verification discipline

Every milestone ships with: `cargo fmt --check`, `clippy -D warnings`, the
full test suite, negative fixtures per diagnostic code (56 codes inventoried,
each with spec citation or documented as a compiler extension), golden
structural+behavioral comparison for codegen, determinism tests (double-run
byte-equality), and an adversarial review by a fresh-context agent before any
commit. The spec (`grammar/`, `docs/`) is normative; when implementation and
spec disagreed, the conflict was ruled explicitly and logged in
`docs/DECISIONS.md` — never patched silently.

# Proposal: the JS-alignment revision (user inputs, 2026-07-05)

Analysis of twelve change inputs received after M7 (codegen) reached golden
parity. Theme: **the surface syntax should feel like JavaScript, the semantics
should live in libraries instead of the compiler, and the runtime should be
near-zero.** Status per item: DECIDED (user directive, plan it) or OPTIONS
(user asked for a design choice).

## Inputs, interpreted

### 1. `enum` as data constructors — RESOLVED (user, 2026-07-05): no change
Keyword stays `enum`; the OUTPUT is already the data-constructor model the
user wants — constructors are plain functions producing `{ tag: "Circle",
_0 }` objects, matching is ordinary string comparison on `tag`, nullary
variants are frozen singletons. Nothing to build; the requirement documents
the status quo.

### 2. JS lambda syntax — DECIDED
`(acc, s) => acc + area(s)` replaces `|acc, s| ...`. Parser note: `(x) => e`
needs a cover-grammar (parse parenthesized expr, reinterpret on `=>`) exactly
like TS; match arms keep `=>` (context distinguishes). v1 requires parens
around params (no bare `x => e`) to stay LL(2) — can relax later.

### 3. JS template strings — DECIDED
Interpolation moves to backticks: `` `total = ${numberToString(t)}` ``.
Plain `"…"` strings have no interpolation. Lexer mode change; `\$` escape
retired; source and output become byte-identical for template strings.

### 4. `++` out of the compiler — DECIDED
Concat leaves the grammar. Std defines it: `export infixr 5 append as ++`
backed by a `Semigroup`-style trait (instances: String, Array). Uses the
already-built user-operator machinery.

### 5. `==` out of the compiler, derive-backed — DECIDED
Equality leaves the grammar. Std.Eq defines `export infix 4 eq as ==` (and
`!=` as its negation) resolving through the Eq trait — usable on any type
with `derive impl Eq<T>` (exactly PureScript). Consistency question folded
into Q-OPS below: comparison operators `< <= > >=` should follow (Ord
library ops); arithmetic `+ - * / %` stays built-in (numeric-only, maps 1:1
to JS operators; a library indirection buys nothing).

### 6. `|>` pure library — RESOLVED (user, 2026-07-05): hole-marker fixity
The fixity declaration itself states where the left operand lands:
`export infixl 1 _ |> f(...) as insert-first` style — concretely, the chosen
surface is a hole marker in the alias: `export infixl 1 applyFirst(_, ...) as |>`,
meaning `a |> f(x, y)` rewrites to `f(a, x, y)`; a holeless alias keeps plain
binary application `op(a, b)`. Pipe-first becomes general library machinery
usable by ANY operator; the compiler's special case for the prelude `applyTo`
DefId is deleted. Grammar: FixityDecl gains the optional hole-argument form.

### 7. Method-call syntax vs output — RESOLVED (user, 2026-07-05): drop UFCS
`.x` means record-field access ONLY (and calling a field that holds a
function). Std usage becomes free functions + the hole-marker pipe:
`parseInt(raw) |> okOr("not an integer")` → emits `okOr(parseInt(raw), "…")`
— source shape and output shape converge. Trait methods are called as free
functions resolved by their receiver's type (`area(s)`), as the examples
already do. All `.method(...)` UFCS call sites in std/examples/docs rewrite.

### 8. `try` syntax should follow JS — folded into input 9's design
Options presented there; the discharge operation's *semantics* (catch only
the typed channel) are settled, the surface is on the table.

### 9. Generalize async + throws — DEFERRED: full proposal written
User: "not sure, make a proposal document." See
`docs/proposals/generalized-effects.md` — three candidate designs analyzed
(unified color clause / two keywords over one framework / capabilities),
with syntax sketches, lowering consequences, and a recommendation. No
implementation until the user picks; items 2–7 and 12 do not depend on it
(the current `async`/`throws` surface keeps working meanwhile).

### 10. Generalize the Effect flat lowering — OPTIONS
- **(a) Closed set** (status quo): Option/Result/Effect/Promise flatten;
  user monads take dictionaries. Zero risk.
- **(b) `Flattenable` marker trait**: a user monad opts in; the compiler
  verifies its `bind`/`pure` bodies fit a restricted shape (single-use
  continuation, no re-entry — the shape that makes flattening sound), then
  applies the same direct-style rewrite. Generalizes the optimization with
  a *checkable* contract; medium effort, best fit with the language's
  "declared, then verified" philosophy.
- **(c) General inliner** (flatten whatever inlines away) — unpredictable
  performance cliffs, hard-to-explain failures; not recommended.

### 11. Split-size analysis for `import(P)` — OPTIONS
- **(a) Built-in estimator**: after tree-shaking, report per-chunk
  declaration counts + raw bytes + a minify *estimate* (token-based
  heuristic: strip comments/whitespace, shorten locals) + gzip of that.
  No external dependency, ~90% directional accuracy.
- **(b) Exact via terser**: optional `--accurate-sizes` shells out to
  terser+gzip (node is already required by the toolchain) and reports true
  post-minify sizes per chunk in the manifest and a CLI table.
- **(c) Both** (recommended): estimator always-on in the manifest;
  `--accurate-sizes` upgrades the numbers. Lands naturally inside M9.

### 12. Minimize the runtime (PRIM model) — DECIDED, plan below
PureScript's model: `Prim` is compiler-known *types only* (zero runtime);
every runtime behavior lives in an ordinary library module's companion and
is tree-shaken like any user code. Applied to Flint:
- `@flint/runtime` dissolves. `Some/None/Ok/Err/unit` constructors → emitted
  inline or defined in `Std.Option`/`Std.Result` companions (shaken).
- `safeShow` → `Std.Show` companion; `println/parseInt/...` already live in
  std companions — the emitter stops importing them from a runtime and
  imports from the std modules themselves.
- The irreducible kernel — `FlintRaise`/`FlintPanic` (shared identity across
  chunks is REQUIRED for the catch fence) + `normalizeRaise` — becomes the
  companion of one tiny std module (`Std.Prim`, ~30 lines). The chunk loader
  stays bundler-emitted (M9).
- Result: a hello-world bundle contains only what it uses; there is no
  "runtime" concept left, just std modules.

## Execution plan

- **Phase 0 (in flight)**: finish M7 review→fix→commit. Frozen baseline tag.
- **Phase S1 — spec revision** (Fable): grammar + docs rewritten for items
  2,3,4,5,12 and the answers to Q1–Q4; examples rewritten; DECISIONS.md rows;
  goldens regenerated to the new surface (now possible: the compiler itself
  regenerates them, reviewed against the docs).
- **Phase S2 — compiler revision** (Opus batches, fresh-eyes review each):
  lexer (templates), parser (JS lambdas, operator removals, data decl,
  effect clause), checker (library operators via traits/fixity, unified
  coloring framework), codegen (repr changes, std-companion imports, runtime
  dissolution), std (Std.Prim, Std.Eq/Ord/Semigroup operator modules),
  playground/goldens updated.
- **Phase S3 — resume the milestone chain** on the revised language:
  M8 (FFI), M9 (bundler + split-size reporting per item 11), M10 (CLI),
  M11 (hardening). Item 10's `Flattenable` (if chosen) schedules as M12.

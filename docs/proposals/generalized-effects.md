# Proposal: generalizing `async` and `throws` into one effect system

Requested 2026-07-05 ("async and throwable should be generalised — give me
options"). Status: **proposal — no decision yet.** The current two-keyword
surface keeps working until a design is chosen; the M5 checker already treats
both symmetrically internally, so any of these lands without rework of the
core.

## What `async` and `throws` actually are

Both are **calling-convention colors** with identical structure:

| aspect | `async` | `throws E` |
|---|---|---|
| declares | "my result arrives later" | "I may fail with E" |
| propagation | caller must be async (or handle) | caller must be throws-E (or handle) |
| discharge | `await e` | `try e` → `Result<T, E>` |
| combined discharge | `try await e` | — |
| lowering | native `async function` / `await` | plain fn + `throw FlintRaise(e)` / one catch fence |
| in the type | `(A) -> Promise<T>` as a value | `(A) -> T throws E` |
| in `.fli` | serialized | serialized |

A generalization = one grammar slot + one checker framework + one `.fli` form
that both instantiate, extensible to future colors.

## Design A — unified color clause (recommended)

```flint
function f(x: A) -> T with {async}
function g(x: A) -> T with {throws JsError}
function h(x: A) -> T with {async, throws JsError}
```

- `with { Color+ }` after the return type; the color set is CLOSED and
  compiler-known (v1: `async`, `throws E`). `async function` / `-> T throws E`
  can remain as sugar for the common single-color cases, or be retired —
  separate cosmetic decision.
- One framework: propagation rule ("a colored call is legal iff the caller
  carries a superset of the callee's colors, payload types equal after alias
  expansion"), one discharge table (`await` removes `async`, `try` removes
  `throws`, `try await` removes both), one `.fli` serialization.
- Future colors slot in **without new grammar or checker machinery** —
  candidates: `yields T` (generators → `function*`), `blocking` (node-only
  APIs), `reads Env` (compile-time DI). Each new color only defines its
  propagation payload + discharge form + lowering.
- Function types: `(A) -> T with {async, throws E}` — subsumes the current
  `throws`-binds-to-nearest-arrow rule with explicit braces (clearer).
- Cost: grammar + printer + `.fli` churn; checker internals mostly exist.
  Lowerings are UNCHANGED (still native async / FlintRaise).

## Design B — keep the two keywords, unify only the machinery

Surface stays exactly as today (`async function ... -> T throws E`). The
checker's internal representation becomes the general color set from Design A
(`ColorSet { async: bool, throws: Option<Ty> }` → `SmallVec<Color>`), so a
future color is a checker/grammar addition but not a redesign.

- Zero churn now; the generalization is invisible until needed.
- Risk: the third color, when it comes, forces the grammar decision anyway —
  this defers rather than answers the question.

## Design C — capability parameters (not recommended)

Effects as implicit context parameters (`function f(x: A)(using Async,
Raise<E>) -> T`). Maximum generality (user-defined capabilities, local
handlers), but: (1) it reintroduces implicit type-directed plumbing — the
compile-speed thesis explicitly bans instance/argument *search*; (2) handlers
either CPS-transform the output or thread objects through every call —
breaking the flat-JS-output guarantee; (3) `.fli` signatures grow capability
rows that ripple on every change. This is the Scala-3/Unison direction and it
is a different language.

## Interaction with input 8 ("try should follow JS syntax")

Under Design A the discharge forms are the natural place to align with JS:

- Keep expression form: `let r = try parse(s)` → `Result` (current).
- Optional statement sugar, pure JS skin over the same semantics:
  ```flint
  try { let j = parse(s) ... } catch (e: JsError) { ... }
  ```
  lowers to exactly the one FlintRaise catch fence; the typed `catch`
  parameter is the discharged payload. Purely additive; can ship with or
  without Design A.

## Recommendation

**Design A**, shipped as: grammar `with { … }` clause + keep `async`/`throws`
keyword sugar (so all existing code and examples stay valid), plus the
`try/catch` statement sugar from input 8. One framework, JS-familiar
discharge surface, zero lowering changes, future-proof. Decision needed
before the S2 compiler-revision batch touches the checker; everything else in
the JS-alignment revision is independent of this choice.

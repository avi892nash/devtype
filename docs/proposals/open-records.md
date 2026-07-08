# Open records (v4 — the easy-to-read version)

> **STATUS: REJECTED (user ruling, 2026-07-08).** Open records will NOT be
> implemented — the existing coding patterns already cover what they give.
> Record types stay closed; the row machinery in the unifier remains a
> non-user-visible implementation detail. This document is kept as the
> design record only. Logged in docs/DECISIONS.md.

2026-07-08. One page of design, then the details only if you want them.

## The feature in one example

Sometimes a function only cares that a record *has* certain fields:

```flint
// works on ANY record that has a name — whatever else it has, we don't care
function greet(p: { name: String, .. }) -> String = `hi ${p.name}`

greet({ name: "ada" })                 // ok
greet({ name: "ada", age: 36 })        // ok — extra fields fine
greet({ age: 36 })                     // compile error: no `name`
```

The `..` in the type means "and possibly more fields." That's the whole
feature. The compiled JavaScript is exactly what you'd write by hand:

```js
function greet(p) { return `hi ${p.name}`; }
```

No wrapper, no dictionary, no currying — the `..` exists only at compile
time.

## The five rules

1. **You can only use the fields you named.** Inside `greet`, `p.name` is
   legal; `p.age` is a compile error even if the caller passed it — the
   function's type says it doesn't know about `age`.
2. **You can update named fields, but never add new ones.**
   `{ ..p, name: "x" }` is fine (replace a field the type proves exists);
   adding a field the type doesn't name is a compile error. This "no
   adding" rule is what keeps the feature simple and fast (see "cost").
3. **Record values you construct are always fully known.**
   `{ name: "ada", age: 36 }` has exactly those two fields. Openness only
   appears in *parameter types* — it's about what a function accepts.
4. **Patterns on open records need the dots too:** `{ name, .. } => …`
   acknowledges there may be more fields.
5. **Where openness is banned:** trait impls (`impl Show<{..}>` — no),
   derive targets, foreign FFI signatures, and `==`/`show`/`hash` (they
   need the *whole* value; an open type hides part of it). All of these
   already error today.

## Sharing "the rest" between input and output (rare, advanced)

If a function must return *the same kind of record* it received, name the
remainder:

```flint
function rename<r>(p: { name: String | r }, n: String) -> { name: String | r } =
  { ..p, name: n }
```

`r` stands for "whatever else `p` had," and the return type promises those
fields survive. If you never need this linkage, you never write `r` — the
plain `..` form covers everything else.

## Why this is NOT the PureScript problem (the cost question)

The slow, curry-heavy record code you've seen in PureScript comes from
*typeclass instances computed over rows* (`RowToList` walking every field at
the type level and emitting a dictionary per field). Flint bans that
mechanism outright — rule 5 means no instance ever looks inside a row. So:

- **Compiler**: checking `..` is a set comparison of field names inside the
  same one-pass unifier that already runs. Linear, local to one declaration.
- **Output**: nothing. The `..` erases; objects are plain objects; calls are
  plain calls. Zero dictionaries, zero closures, zero currying.
- **Why so cheap**: rule 2 (no adding fields). Row systems get expensive
  exactly when they allow extension, because then the compiler must track
  "this row lacks field x" constraints everywhere. We traded a rarely-needed
  operation for a permanently simple compiler.

## How it fits the language

- **This is Flint's answer to TypeScript's "at least these fields"** —
  the ergonomics of structural typing *without* structural subtyping (the
  main thing that makes TS slow). There is no subtyping here: the compiler
  just solves "what were the extra fields?" per call site, once.
- `.fli` interfaces print the `..`/`r` like any generic — incremental
  compilation is unaffected.
- Exceptions/async, do-notation, derive: all orthogonal; none interact with
  rows.

## Decision

**Rejected** (option 2, strengthened): closed records only, and the feature
is not merely deferred — the user ruled the existing coding patterns
(nominal types, explicit narrowing functions, `|>` pipelines) already give
the ergonomics open records were for. No grammar surface, no diagnostics,
no `.fli` printing for rows will be built.

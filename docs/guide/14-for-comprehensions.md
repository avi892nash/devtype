# for-comprehensions

A `for` comprehension builds an array. It is pure sugar for `map` — it computes a
new value for each element and collects the results. It executes nothing on its
own.

```flint
let doubled = for n in xs { n * 2 }       // : Array<Int>
```

```js
const doubled = xs.map((n) => (n * 2));
```

The type is `Array<B>`, where `B` is the type of the body. The header follows the
same rule as `if` and `match`: to construct a record in the iterated expression,
parenthesize it (a bare `{` opens the body block).

> **Status.** The comprehension form is specified here as the language rules it,
> but the compiler batch that lowers it is landing separately — today's compiler
> still parses only the older effect-statement form. The samples in this chapter
> are grammar-correct but are intentionally kept minimal and are not
> compile-checked. Everything else in the guide is.

## `for` is pure — it does not run effects

This is the point that trips up newcomers from imperative languages: iterating
over effects does **not** run them. A `for` whose body is an `Effect<Unit>`
produces an *array of effects* — descriptions, not actions:

```flint
let jobs = for n in xs { println(intToString(n)) }   // : Array<Effect<Unit>>
```

Nothing has printed. `jobs` is a list of deferred prints. Building the list runs
none of them, exactly as building any [`Effect`](./11-effects.md) runs nothing.

To actually run them, you sequence the collection explicitly. Sequencing is
ordinary library code, not a language feature:

```flint
for n in xs { println(intToString(n)) }
  |> sequenceAll        // Array<Effect<Unit>> -> Effect<Unit>, then run from main
```

`sequenceAll` here is the analogue of `sequence_` in other functional languages:
it turns an array of effects into one effect that runs them in order. A fused
`forEach` (map-and-sequence in one pass) is the other common form. These
sequencing helpers are **future std additions** — they are not in the shipped
standard library yet, so treat the line above as illustrative of the shape, not
as callable today.

The design keeps a sharp line: `for` collects, and running is always a separate,
visible step. There is no hidden "and now execute the loop body" — the same
discipline that makes effects values in the first place.

## In JavaScript terms

`for x in xs { body }` is `xs.map((x) => body)` — an *expression* that returns an
array, not the statement `for (const x of xs) { … }` that mutates and runs as it
goes. If you write JavaScript's `.map` to build a list, this is the same thing
with lighter syntax.

The surprise for JavaScript developers is that looping over side-effecting work
does not perform it. In JavaScript, `xs.forEach((n) => console.log(n))` prints
immediately. In Flint, `for n in xs { println(...) }` builds an
`Array<Effect<Unit>>` and prints nothing until you sequence it and run it from
[`main`](./11-effects.md). The effect stays a value until the edge of the
program.

---

See also: [Effects](./11-effects.md) · [do-notation](./13-do-notation.md) ·
[std reference](../reference/std.md). Back to the [guide index](../index.md).

# for-comprehensions

A `for` comprehension builds an array. It is pure sugar for `map` — it computes a
new value for each element and collects the results. It executes nothing on its
own.

```devtype
let doubled = for n in xs { n * 2 }       // : Array<Int>
```

```js
const doubled = xs.map((n) => (n * 2));
```

The type is `Array<B>`, where `B` is the type of the body. The header follows the
same rule as `if` and `match`: to construct a record in the iterated expression,
parenthesize it (a bare `{` opens the body block).

## `for` is pure — it does not run effects

This is the point that trips up newcomers from imperative languages: iterating
over effects does **not** run them. A `for` whose body is an `Effect<Unit>`
produces an *array of effects* — descriptions, not actions:

```devtype
let jobs = for n in xs { println(intToString(n)) }   // : Array<Effect<Unit>>
```

Nothing has printed. `jobs` is a list of deferred prints. Building the list runs
none of them, exactly as building any [`Effect`](./11-effects.md) runs nothing.

To actually run them, you sequence the collection explicitly. Sequencing is
ordinary library code, not a language feature:

```devtype
import Std.Effect (sequenceAll)

for n in xs { println(intToString(n)) }
  |> sequenceAll        // Array<Effect<Unit>> -> Effect<Unit>, then run from main
```

[`sequenceAll`](../reference/std.md) is the analogue of `sequence_` in other
functional languages: it turns an array of effects into one effect that runs them
in order. The fused map-and-sequence form is `traverseAll_ : (Array<A>, (A) ->
Effect<Unit>) -> Effect<Unit>`, which applies a function to each element and runs
the results in one pass:

```devtype
import Std.Effect (traverseAll_)

xs |> traverseAll_((n) => println(intToString(n)))   // Effect<Unit>
```

Both live in [`Std.Effect`](../reference/std.md); import them like any std value.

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
immediately. In DevType, `for n in xs { println(...) }` builds an
`Array<Effect<Unit>>` and prints nothing until you sequence it and run it from
[`main`](./11-effects.md). The effect stays a value until the edge of the
program.

---

See also: [Effects](./11-effects.md) · [do-notation](./13-do-notation.md) ·
[std reference](../reference/std.md). Back to the [guide index](../index.md).

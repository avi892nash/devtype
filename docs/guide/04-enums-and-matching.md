# Enums and matching

[← Back to the guide](../index.md)

An enum is a type that is exactly one of several shapes. Matching is how you take
one apart — and DevType's `match` is an expression the compiler proves you have
handled completely. Together they replace the whole family of tagged-union,
discriminated-object, and null-check patterns with one construct that cannot be
left with a hole.

## Declaring an enum

An enum lists its **variants**. A variant may carry a payload or not:

```devtype
enum Shape {
  Circle(Number),
  Rect(Number, Number),
  Square(Number),
}
```

Each variant is a constructor. You build a value by calling it:

```devtype
let c = Circle(2.0)
let r = Rect(3.0, 4.0)
```

The compiled representation is a small tagged object — a `tag` field naming the
variant, plus the payload:

```js
const Circle = (_0) => ({ tag: "Circle", _0 });
const Rect = (_0, _1) => ({ tag: "Rect", _0, _1 });
const Square = (_0) => ({ tag: "Square", _0 });
const c = Circle(2.0);
```

A variant with no payload is a plain constant — constructing it allocates
nothing new:

```devtype
enum Event {
  Click { x: Int, y: Int },
  Key(Char),
  Closed,
}
```

```js
const Closed = { tag: "Closed" };
```

### Record payloads

A variant's payload can be a **record** instead of positional fields, when the
pieces deserve names:

```devtype
enum Event {
  Click { x: Int, y: Int },
  Key(Char),
  Closed,
}
```

You construct a record-payload variant by passing the record to it:

```devtype
let e = Click({ x: 10, y: 20 })
```

### Generic enums

An enum can be generic. The classic example is a binary tree:

```devtype
enum Tree<T> {
  Leaf,
  Node { value: T, left: Tree<T>, right: Tree<T> },
}
```

`Tree<Int>` and `Tree<String>` are then distinct instantiations of the same
shape.

### `Option` and `Result` are just enums

The types you use for absence and failure are not built-in magic — they are
ordinary enums from the standard library:

```devtype
enum Option<T>    { Some(T), None }
enum Result<T, E> { Ok(T), Err(E) }
```

Everything in this chapter applies to them unchanged. Their role in error
handling is [chapter 9](./09-errors-as-values.md).

## `match` is an exhaustiveness-checked expression

You take an enum apart with `match`. It is an **expression** — it produces a
value — and every arm must produce the same type:

```devtype
export function area(s: Shape) -> Number {
  match s {
    Circle(r)    => 3.14159 * r * r,
    Rect(w, h)   => w * h,
    Square(side) => side * side,
  }
}
```

A flat enum match compiles to a single `switch` on the tag — no allocation, no
lookup table, just the dispatch you would have written:

```js
function area(s) {
  switch (s.tag) {
    case "Circle": { const r = s._0; return 3.14159 * r * r; }
    case "Rect":   { const w = s._0, h = s._1; return w * h; }
    case "Square": { const side = s._0; return side * side; }
  }
}
```

Notice there is no `default` arm and no fallthrough guard. The checker already
proved the match covers every variant, so none is needed.

### Exhaustiveness is a compile error

If you leave out a variant, the program does not compile:

```devtype
match s {
  Circle(r)  => 3.14159 * r * r,
  Rect(w, h) => w * h,
  // missing Square  ->  compile error: non-exhaustive match
}
```

This is the property that makes enums safe to extend. Add a variant to `Shape`,
and every `match` that forgot to handle it lights up at compile time — you
cannot ship a stale switch that silently falls through.

## Pattern forms

The patterns to the left of `=>` can do far more than name a variant. The full
set:

**Wildcard** `_` — matches anything, binds nothing:

```devtype
match o {
  Some(_) => "present",
  None    => "absent",
}
```

**Literal** — matches an exact value:

```devtype
match n {
  0 => "zero",
  1 => "one",
  _ => "many",
}
```

**Binding** — a lowercase name binds the whole matched value.

**Variant** — `Some(x)`, `Circle(r)`, with nested patterns inside the payload
parentheses. A record-payload variant wraps a record pattern in those parens:

```devtype
export function describe(e: Event) -> String {
  match e {
    Click({ x, y }) => `click ${intToString(x)},${intToString(y)}`,
    Key(_)          => "key",
    Closed          => "closed",
  }
}
```

**Record** `{ field, other: pat, .. }` — matches fields by name; `..` ignores
the rest:

```devtype
export function size<T>(t: Tree<T>) -> Int {
  match t {
    Leaf                     => 0,
    Node({ left, right, .. }) => 1 + size(left) + size(right),
  }
}
```

**Array** `[]`, `[x]`, `[x, ..]` — matches by length and position; `..` matches
any remaining elements:

```devtype
export function headLabel(xs: Array<Int>) -> String {
  match xs {
    []           => "empty",
    [x] if x > 0 => "one positive",
    [x, ..]      => `starts with ${intToString(x)}`,
  }
}
```

**Tuple** `(a, b)` — matches each position.

Non-`switch` shapes — records, arrays, tuples, literals, and nested patterns —
compile to a straightforward decision tree of `if`/`const`:

```js
function headLabel(xs) {
  if (xs.length === 0) { return "empty"; }
  if (xs.length === 1) { const x = xs[0]; if (x > 0) { return "one positive"; } }
  if (xs.length >= 1) { const x = xs[0]; return `starts with ${intToString(x)}`; }
}
```

## Guards

A guard adds a `Bool` condition to an arm with `if`. The arm matches only when
the pattern fits *and* the guard holds:

```devtype
match xs {
  []           => "empty",
  [x] if x > 0 => "one positive",
  [x, ..]      => `starts with ${intToString(x)}`,
}
```

A guard becomes an `if` inside the arm's branch. Note that a guarded arm does not
count toward exhaustiveness on its own — the checker still requires the match to
cover every case when guards might all fail, which is why the example above keeps
the unguarded `[x, ..]` fallthrough.

## Nested patterns

Patterns compose. You can match structure several levels deep in one arm:

```devtype
match result {
  Ok(Some(x)) => x,
  Ok(None)    => 0,
  Err(_)      => -1,
}
```

Each layer is checked and destructured together, so you rarely need to `match`
twice or pull a value out only to inspect it again.

## In JavaScript terms

- **An enum is a discriminated union, made honest.** The runtime shape —
  `{ tag: "Circle", _0: 2.0 }` — is exactly the tagged object you would design by
  hand in plain JavaScript with a discriminant `tag` field. The
  difference is that the compiler *guarantees* the tag is always present and
  always one of the known values.
- **`match` is `switch`, with the safety net welded on.** A flat match is
  literally a `switch (x.tag)`. But instead of leaning on a `default` case you
  have to remember to add, DevType proves exhaustiveness at compile time
  and rejects a match that misses a case — no ceremony, no escape hatch.
- **`Option` replaces `T | null`, and `match` replaces the `?.`/`??` dance.**
  Instead of optional chaining that quietly short-circuits, you name both the
  `Some` and `None` cases and the compiler makes sure you did.
- **Pattern matching is destructuring that also branches.** JS destructuring
  (`const { x, y } = obj`, `const [a, b] = arr`) pulls values apart but can't
  decide *which* shape it is. `match` does both at once — array length checks,
  tag checks, and nested binding in a single, checked construct.

---

Back to the [guide index](../index.md). See also
[values and types](./01-values-and-types.md),
[records and tuples](./03-records-and-tuples.md),
[errors as values](./09-errors-as-values.md), and the
[syntax reference](../reference/syntax.md).

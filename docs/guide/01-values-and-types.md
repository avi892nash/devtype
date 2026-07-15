# Values and types

[← Back to the guide](../index.md)

A DevType program is built from immutable bindings and a small set of primitive
types. Nothing is coerced, nothing is `null`, and every value has a type the
compiler checked before it emitted a line of JavaScript. This chapter covers the
ground floor: how you name values, the built-in types they can have, and the
rules that keep them honest.

## Binding values with `let`

You introduce a value with `let`:

```devtype
let count = 42
let name = "Ada"
let active = true
```

A `let` binding never changes. There is no `mut`, no reassignment, and no
`while` loop reaching back to flip a counter. Once `count` is `42`, it is `42`
for the rest of its scope. This is not a restriction you work around — it is the
property the rest of the language is designed around.

Every binding compiles to a `const`:

```js
const count = 42;
const name = "Ada";
const active = true;
```

## The primitive types

DevType has six primitive types. Spelled exactly:

| Type     | Literal forms            | Notes                                       |
| -------- | ------------------------ | ------------------------------------------- |
| `Int`    | `42`, `0`, `-7`          | safe integer; `Int / Int` is integer division |
| `Number` | `3.14`, `6.02e23`        | 64-bit float; never mixes implicitly with `Int` |
| `String` | `"hello"`, `` `hi ${x}` `` | UTF-16 text; interpolation only in backticks |
| `Char`   | `'a'`                    | a single code point                         |
| `Bool`   | `true`, `false`          | the only thing an `if` will accept          |
| `Unit`   | `()`                     | the empty value — "no interesting result"   |

An `Int` literal has no decimal point; a `Number` literal must have one
(`3.0`, not `3`). That difference is deliberate, and it is the whole reason the
next section exists.

## No implicit mixing, no coercion

`Int` and `Number` are separate types, and they do not mix. You cannot add an
`Int` to a `Number`, compare a `String` to an `Int`, or feed anything but a
`Bool` to an `if`. There is no `+` that means "concatenate if either side is a
string." Arithmetic `+ - * / %` are numeric only, and both sides must be the
*same* numeric type:

```devtype
let a = 2 + 3        // Int + Int  -> Int
let b = 2.0 + 3.0    // Number + Number -> Number
// let c = 2 + 3.0   // does NOT compile: Int and Number do not mix
// let d = 1 + "2"   // does NOT compile: + is numeric only
```

Because the types never blur together, `Int / Int` is *integer* division —
`42 / 5` is `8`, not `8.4`. If you want floating-point division, both operands
must be `Number` (`42.0 / 5.0`).

When you genuinely need to cross between types, you say so with an explicit
conversion. The prelude ships three:

```devtype
let s = intToString(42)          // Int    -> String   ("42")
let t = numberToString(3.14)     // Number -> String   ("3.14")
let n = parseInt("42")           // String -> Option<Int>
```

`parseInt` returns an `Option<Int>`, not an `Int` — a string like `"banana"`
has no integer to give back, and DevType refuses to paper over that with `NaN`.
More on `Option` in a moment.

Here is a small module that puts the primitives and conversions together. It
compiles clean:

```devtype
module Demo.C1

export function summary() -> String {
  let count: Int = 42
  let ratio: Number = 3.5
  let name = "Ada"
  let initial: Char = 'A'
  let active: Bool = true
  let done: Unit = ()
  let batches = 42 / 5              // Int division -> 8
  let label = if active { "on" } else { "off" }
  name ++ intToString(count) ++ intToString(batches) ++ label
}
```

(`++` is string concatenation, covered in
[chapter 7](./07-operators-and-pipe.md); `if` is an expression, covered below.)

## Type annotations

DevType checks each declaration on its own, so it never needs to guess a type
from far away. Inside a function body, local `let` bindings usually don't need
an annotation — the initializer's type is obvious and local:

```devtype
let count = 42          // inferred Int
let ratio = 3.5         // inferred Number
```

You may still annotate a local for documentation or to pin an ambiguous
literal, using `name: Type`:

```devtype
let ratio: Number = 3.5
let initial: Char = 'A'
```

Two places require an annotation, because they are boundaries the compiler
commits to a `.dti` interface: function signatures (see
[chapter 2](./02-functions.md)) and **module-scope** bindings.

## Module-scope bindings

The same `let` also declares top-level values. At module scope the rules
tighten: the annotation is mandatory, and the left side must be a single name
(no destructuring):

```devtype
export let maxRetries: Int = 3
```

```js
const maxRetries = 3;
```

The annotation is required because a module-scope binding is part of the
module's published surface — its type is written into the incremental interface
file that lets DevType recheck your program fast. The initializer must be pure:
loading a module evaluates nothing observable.

## Immutability is the design, not a mode

Because bindings never change, "updating" a value means computing a new one.
Shadowing lets you reuse a name for the next value without any mutation:

```devtype
export function shadowing(x: Int) -> Int {
  let x = x + 1        // a NEW binding named x; the parameter is untouched
  let x = x * 2        // and another
  x
}
```

Each `let x` introduces a fresh, independent binding that happens to share a
name. Nothing was reassigned; three distinct values existed, in order. This is
why there is no `while` and no mutable counter — you accumulate with
expressions (`fold`, `map`, recursion; see
[chapter 2](./02-functions.md)) rather than by stepping a variable. Genuine
mutation exists, but only inside a `Ref<T>` cell whose operations are effects
(see [chapter 11](./11-effects.md)), so a pure function physically cannot
change anything.

## Conditions are `Bool`, and `if` is an expression

There is no truthiness. `if` takes a `Bool` — not a number, not a string, not a
possibly-`null` object — and it *produces a value*:

```devtype
let label = if active { "on" } else { "off" }
```

```js
const label = active ? "on" : "off";
```

Both branches must have the same type. When you use an `if` for its value, the
`else` is mandatory — a missing branch would leave the value undefined, which
DevType does not allow.

## Absence is a value: `Option`

DevType has no `null` and no `undefined`. A value that might be missing has type
`Option<T>`: it is either `Some(x)` or `None`, and the type system forces you to
handle both. You have already met one: `parseInt` returns `Option<Int>` because
parsing can fail.

`Option` is an ordinary enum, and you take it apart the same way you take apart
any enum — with `match`. Both are covered in
[chapter 4](./04-enums-and-matching.md), and the full story of errors as values
is [chapter 9](./09-errors-as-values.md). For now, the point is only this:
"missing" is a type you can see, never a surprise at runtime.

## In JavaScript terms

If you write JavaScript, most of this maps cleanly — with the
sharp edges filed off:

- **`let` is `const`.** Every DevType binding emits a JavaScript `const`. There is
  no `var`, no `let`-as-reassignment. Where you would reach for a mutable
  variable, you shadow or fold instead.
- **`Int` and `Number` are both JS `number`** at runtime, but the compiler keeps
  them apart so `2 + 3.0` is a *compile* error, and `42 / 5` is `8` (integer
  division) instead of `8.4`. At runtime both are JavaScript's one `number`,
  but only DevType tracks the distinction statically.
- **No coercion, ever.** The infamous `1 + "1" === "11"` and `[] == false`
  simply don't typecheck. `+` is numbers only; there is a separate `++` for
  strings.
- **No truthiness.** `if (x)` where `x` is a string or number is a type error.
  Conditions are `Bool` and nothing else, so `if ("")` and `if (0)` can't
  silently misfire.
- **No `null`/`undefined`.** A value that might be missing has type
  `Option<T>` — and unlike an optional chain, the compiler
  won't let you forget the empty case. `Unit` (`()`) is the "no meaningful
  value" type; it erases to `undefined` in the output, but you never write
  `undefined` yourself.

---

Next: [functions](./02-functions.md) — signatures, bodies, lambdas, and
closures. See also the [syntax reference](../reference/syntax.md) and the
[standard library reference](../reference/std.md).

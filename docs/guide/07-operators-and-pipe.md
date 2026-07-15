# Operators and pipe

DevType has a small fixed set of built-in arithmetic and boolean operators, and a
second set — comparison, concatenation, the pipe — that are ordinary **library
functions** wearing operator syntax. The split matters: it means `==` does
exactly what the `Eq` trait says, `++` does exactly what `Semigroup` says, and
`|>` is not special compiler magic but a fixity declaration you could have
written yourself.

```devtype
module Demo.Ch07a

import Std.Array (filter, fold, map)

function pipeline(xs: Array<Int>) -> Int =
  xs
    |> filter((n) => n > 0)
    |> map((n) => n * 2)
    |> fold(0, (acc, n) => acc + n)
```

## Arithmetic: built-in and numeric-only

`+ - * / %` are the only truly built-in operators. They work on numbers and
nothing else:

```devtype
function area(w: Number, h: Number) -> Number = w * h
function remainder(a: Int, b: Int) -> Int = a % b
```

Two rules that follow from DevType having no implicit coercion:

- **No mixing.** `Int` combines with `Int`, `Number` with `Number`, never the
  two together. `1 + 2.0` does not compile — convert explicitly first. And
  `1 + "2"` is a plain type error — there is no string
  concatenation hiding in `+`.
- **`Int / Int` is integer division.** Dividing two `Int`s truncates toward
  zero and yields an `Int`. Dividing two `Number`s is ordinary float division.
  The operand types decide; there is no single "number" that silently switches
  behavior.

## Boolean words: `and`, `or`, `not`

The logical operators are words, not symbols:

```devtype
function inRange(x: Int, lo: Int, hi: Int) -> Bool = x >= lo and x <= hi
function outside(x: Int, lo: Int, hi: Int) -> Bool = not inRange(x, lo, hi)
```

There is no `&&`, `||`, or `!` for booleans (`!` is the unwrap-or-panic postfix,
[Errors as values](./09-errors-as-values.md)). Because DevType has no
truthiness, both sides of `and`/`or` must be `Bool` — you cannot `and` a
`String` or an `Option`.

## Comparison and concatenation are trait operators

`== != < <= > >= ++` are **not** grammar. They are fixity aliases defined in the
standard library, backed by traits:

| Operator | Function | Trait |
| --- | --- | --- |
| `==` `!=` | `eq` / `notEq` | `Eq` |
| `<` `<=` `>` `>=` | `lt` / `le` / `gt` / `ge` | `Ord` |
| `++` | `append` | `Semigroup` |

So `a == b` means `eq(a, b)`, and `eq` comes from the one coherent `Eq<T>`
instance for `a`'s type. For your own types you get that instance by
[deriving](./05-traits-and-impls.md#derive-instances-the-compiler-writes) it:

```devtype
type Point = { export x: Int, export y: Int }
derive impl Eq<Point>       // now == works on Point
```

`++` is concatenation via `Semigroup`, and in the shipped standard library that
means **`String` and `Array` only** — those are the types with a `Semigroup`
instance:

```devtype
function greet(name: String) -> String = "hi, " ++ name ++ "!"
function join<T>(xs: Array<T>, ys: Array<T>) -> Array<T> = xs ++ ys
```

`++` is *not* addition and never touches numbers; `+` is *not* concatenation and
never touches strings. The two are entirely separate.

## Precedence: the bands

Operators group into precedence **bands**. From loosest-binding to
tightest-binding:

```
or
and
user operators   (==, !=, <, <=, >, >=, ++, |>, and any you declare)
arithmetic       (+ -  looser than  * / %)
unary            (-, not)
postfix          (?  !  (…)  .field  [i])
```

So `or` binds loosest and postfix binds tightest. Two worked readings:

```devtype
a + 1 == b * 2      // (a + 1) == (b * 2)   — arithmetic tighter than ==
a == b and c == d   // (a == b) and (c == d) — and looser than ==
```

Arithmetic binds tighter than the comparison operators, which bind tighter than
`and`/`or`, so the everyday groupings come out right without parentheses.

**Within the user-operator band**, operators are ordered among themselves by
their declared precedence digit (0–9). The standard library assigns:

| Operator | Precedence | Associativity |
| --- | --- | --- |
| `|>` | 1 | left (`infixl`) |
| `==` `!=` | 4 | none (`infix`) |
| `<` `<=` `>` `>=` | 5 | none (`infix`) |
| `++` | 6 | right (`infixr`) |

So among user operators `++` (6) binds tighter than the comparisons (5), which
bind tighter than equality (4), which binds tighter than the pipe (1). That is
why `x ++ y == z` reads as `(x ++ y) == z`, and why a whole `|>` pipeline can
end in a comparison without parentheses.

### Non-associative operators: no chains

`==`, `!=`, and the four comparisons are declared `infix` — **non-associative**.
You cannot chain them:

```devtype
a == b == c    // E-OP-ASSOC — write it explicitly
```

There is no silent left-association. If you mean "all three equal", say so:
`a == b and b == c`. `++`, by contrast, is `infixr`, so `a ++ b ++ c` is
`a ++ (b ++ c)` — well-defined because concatenation is associative anyway.

### One prefix operator at a time

At most one prefix operator (`-` or `not`) may apply to an operand:

```devtype
-x          // fine
not ready   // fine
- -x        // parse error — parenthesize: -(-x)
not not p   // parse error — write: not (not p)
```

## Declaring your own operators

An operator is an alias for a named binary function. Declare a fixity to give
that function operator syntax:

```devtype
module Demo.Ch07b

function minInt(a: Int, b: Int) -> Int = if a < b { a } else { b }

infixl 5 minInt as <?>

function smallest(a: Int, b: Int, c: Int) -> Int = a <?> b <?> c
```

The form is `infixl` / `infixr` / `infix` (left / right / non-associative),
then a precedence `0`–`9`, then the target function, then `as` and the operator
glyph. The aliased function must be binary. `a <?> b` rewrites to `minInt(a, b)`;
`infixl` makes `a <?> b <?> c` associate as `(a <?> b) <?> c`.

Two hard limits:

- **The seven glyphs `== != < <= > >= ++` are reserved for the standard
  library.** A user fixity aliasing any of them is `E-OP-RESERVED` — their
  meaning is keyed to the `Eq`/`Ord`/`Semigroup` traits, and per-module
  redefinition of equality would fork the language. Every *other* glyph,
  including `|>`, is yours to declare.
- **One fixity per glyph per module.** Declaring the same operator twice in a
  module is an error.

## The pipe: `|>`

`|>` is a library operator like any other, but it uses a **hole-marker** fixity
to splice its left operand into the right-hand call. Its declaration, in
`Std.Function`:

```devtype
function applyTo<A, B>(x: A, f: (A) -> B) -> B = f(x)

export infixl 1 applyTo(_, ...) as |>
```

The `(_, ...)` is the hole marker. It states: the left operand lands as the
**first argument** of the right-hand call. So:

- `x |> f(a, b)` rewrites to `f(x, a, b)` — the left operand is spliced in front
  of the existing arguments.
- `x |> f` (right side is not a call) rewrites to `f(x)` — a direct unary
  application.

This is "pipe-first", the natural reading in a language where functions take
their subject as the first parameter. The named target (`applyTo`) is only its
nominal declaration — no call to `applyTo` is ever emitted for a hole-marker
operator; the compiler splices directly.

Worked, with the standard `Std.Array` functions whose first parameter is the
array:

```devtype
module Demo.Ch07a

import Std.Array (filter, fold, map)

function evens(xs: Array<Int>) -> Array<Int> =
  xs |> filter((n) => n % 2 == 0)          // filter(xs, (n) => n % 2 == 0)

function sumOf(xs: Array<Int>) -> Int =
  xs |> fold(0, (acc, n) => acc + n)       // fold(xs, 0, (acc, n) => acc + n)

function pipeline(xs: Array<Int>) -> Int =
  xs
    |> filter((n) => n > 0)                // filter(xs, …)
    |> map((n) => n * 2)                   // map( ↑ , …)
    |> fold(0, (acc, n) => acc + n)        // fold( ↑ , 0, …)
```

Because `|>` is `infixl 1` — the loosest user operator — the whole chain reads
left to right, each stage feeding the next. A pipeline may span lines as long as
each continuation line *begins* with the operator, as above; that leading `|>`
is what tells the parser the expression continues.

Hole markers are general machinery. Any operator you declare may use `(_, ...)`
to get the same first-argument splice — there is nothing special-cased about the
pipe.

## In JavaScript terms

Built-in arithmetic and boolean operators map straight across, with `and`/`or`/
`not` spelled out:

| DevType | JavaScript |
| --- | --- |
| `a + b`, `a * b`, `a % b` | `a + b`, `a * b`, `a % b` |
| `a and b` / `a or b` / `not a` | `a && b` / `a \|\| b` / `!a` |

The trait operators lower through their instance. On a **primitive**, `==`
collapses to strict `===` (no coercion, ever); on a **nominal** type it calls the
coherent `Eq` instance:

| DevType | JavaScript |
| --- | --- |
| `a == b` (Int, String, …) | `a === b` |
| `a == b` (nominal `Point`) | `Eq_Point.eq(a, b)` |
| `a ++ b` (String) | `a + b` |
| `a ++ b` (Array) | `a.concat(b)` |

The pipe **disappears entirely** — after reassociation it is a plain call, zero
runtime cost:

```devtype
xs |> fold(0, f)
```

```js
fold(xs, 0, f)
```

That is the whole point of making these operators library aliases rather than
syntax: there is no pipe object, no operator-overloading protocol, no hidden
allocation. What you read is a function call, and what the compiler emits is the
same function call.

---

Next: [Strings and templates](./08-strings-and-templates.md) — plain strings,
backtick interpolation, and where `++` fits. Back to the
[guide index](../index.md).

# Strings and templates

DevType has two string literals. Plain double-quoted strings are exactly their
contents — no interpolation, no surprises. Backtick templates interpolate with
`${…}`, exactly like JavaScript, and compile to the *same* template byte for
byte. Concatenation is the `++` operator; everything else you do to a string is
an ordinary function from `Std.String`.

```devtype
module Demo.Ch08a

import Std.String (trim)

function greeting(name: String) -> String = `Hello, ${name}!`

function plain() -> String = "no ${interpolation} here"

function clean(s: String) -> String = trim(s)
```

## Plain strings: `"…"`

A double-quoted string is literal. `${` inside it is just those two characters —
there is no interpolation to escape or suppress:

```devtype
function label() -> String = "total: ${count}"   // the text  total: ${count}
```

`String` is UTF-16 text (the [type reference](../reference/syntax.md) lists the
primitive types). The escape set inside a string literal is:

```
\n   \r   \t   \0   \\   \"   \'   \`   \$   \u{H+}
```

`\u{H+}` takes 1–6 hex digits and must be a valid Unicode scalar
(`\u{1F600}`). The others are the usual control and quote escapes. Note that
`\$` is accepted but does nothing special in a plain string — plain strings
never interpolate, so there is nothing to suppress.

## Templates: `` `…` ``

A backtick template interpolates any expression inside `${…}`:

```devtype
function greeting(name: String) -> String = `Hello, ${name}!`

function report(t: Number) -> String = `total = ${numberToString(t)}`

function point(x: Int, y: Int) -> String = `(${intToString(x)}, ${intToString(y)})`
```

The expression in `${…}` must produce a `String` — DevType does not stringify
values for you, so you call the explicit converter (`intToString`,
`numberToString`, or a type's `show`) yourself. This is the same discipline as
everywhere else in the language: no implicit coercion, including no implicit
"to string".

Templates share the escape set with plain strings, plus one template-only rule:
**`\$` suppresses interpolation.** Write `\${…}` to put a literal dollar-brace
sequence into a template's output rather than interpolating:

```devtype
module Demo.Ch08a

function literalDollar(name: String) -> String = `cost is \$${name}`
```

Here `\$` is a literal `$` and `${name}` still interpolates, so with `name` of
`"5"` the result is `cost is $5`. The `\$` suppression exists *only* in
templates; in plain strings `${` was never active to begin with.

## Concatenation with `++`

Join strings with `++`, the `Semigroup` operator (see
[Operators and pipe](./07-operators-and-pipe.md)):

```devtype
function joined(a: String, b: String) -> String = a ++ " " ++ b

function greet(name: String) -> String = "hi, " ++ name ++ "!"
```

`++` is right-associative, so `a ++ " " ++ b` groups as `a ++ (" " ++ b)` — the
result is the same either way, since concatenation is associative. For anything
beyond a couple of pieces, a template usually reads better:
`` `${a} ${b}` `` over `a ++ " " ++ b`.

`++` is not `+`. `+` is numeric addition and rejects strings; `++` is
concatenation and rejects numbers. Keeping them separate means an expression's
operator tells you its type.

## String operations from `Std.String`

Everything else lives in [`Std.String`](../reference/std.md) as free functions —
call them directly or through the pipe:

```devtype
module Demo.Ch08a

import Std.String (isEmpty, length, concat, split, trim)

function size(s: String) -> Int = length(s)

function clean(s: String) -> String = trim(s)

function words(s: String) -> Array<String> = split(s, " ")

function isBlank(s: String) -> Bool = isEmpty(trim(s))
```

The shipped surface is:

- `isEmpty(s) -> Bool` — is the string empty?
- `length(s) -> Int` — UTF-16 length.
- `concat(a, b) -> String` — the function behind `++` on strings.
- `split(s, sep) -> Array<String>` — split on a separator.
- `trim(s) -> String` — strip leading and trailing whitespace.

Because there is no UFCS, these are always `trim(s)`, never `s.trim()` — `.` is
record field access only. Chain them with `|>` when it reads better:
`s |> trim |> split(" ")`.

## In JavaScript terms

Both string forms map straight to their JavaScript counterparts. A template is
emitted **byte-identical** — the interpolations pass through unchanged:

| DevType | JavaScript |
| --- | --- |
| `"hi"` | `"hi"` |
| `` `total = ${numberToString(t)}` `` | `` `total = ${numberToString(t)}` `` |
| `a ++ b` (String) | `a + b` |

`++` on strings lowers to native `+`, because JavaScript's `+` on two strings is
exactly concatenation — and DevType has already proven at compile time that both
sides are strings, so there is no coercion risk in the output:

```devtype
"hi, " ++ name ++ "!"
```

```js
"hi, " + name + "!";
```

The `Std.String` functions are ordinary imports from the string companion
module; `length`, `split`, and friends are backed by the corresponding JS string
operations. If you come from JavaScript, the mental model is: templates are
identical, `++` is your `+`-for-strings but type-checked so it can never
accidentally add a number, and there is no automatic `String(x)` — you convert
on purpose.

---

Next: [Errors as values](./09-errors-as-values.md) — `Option`, `Result`, and the
`?` operator. Back to the [guide index](../index.md).

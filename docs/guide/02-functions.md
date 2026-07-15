# Functions

[← Back to the guide](../index.md)

Functions are where DevType's central bargain becomes concrete: you write the
types at the boundary, and in exchange the compiler checks every declaration on
its own, fast, and hands you readable JavaScript on the other side. This chapter
covers how to declare functions, the two body forms, early exit, and the arrow
lambdas and closures you pass around.

## Declaring a function

A function declaration names its parameters with their types and states its
return type after `->`:

```devtype
export function area(w: Number, h: Number) -> Number {
  w * h
}
```

```js
function area(w, h) {
  return w * h;
}
```

Types exist only at compile time. Parameters and returns erase completely — the
emitted function takes plain arguments and returns a plain value.

## Signatures are mandatory — and why

Every parameter type and the return type are required. This is not
boilerplate the compiler could infer and chose not to; it is the mechanism that
makes the whole language fast to check.

Because each function states its own boundary, the checker never needs to look
at the *rest of the program* to learn what a function takes or returns. It
checks one declaration at a time, using only the signatures of the things that
declaration calls. There is no whole-program inference pass that has to
reach global fixpoint before it can report an error, which is what keeps
checking fast and per-declaration while the type system stays fully sound —
no unsound escape hatches.

There is a second payoff, and it is for you, not the compiler: **the types you
read are the types that were checked.** A signature is never a lie or an
approximation of something the compiler inferred elsewhere. If the signature
says `-> Number`, the body was verified to produce a `Number`.

## Two body forms

A function body is either a **block** in braces or a single **expression** after
`=`.

The block form runs a sequence of bindings and ends in an expression:

```devtype
export function area(w: Number, h: Number) -> Number {
  w * h
}
```

The expression form is for one-liners:

```devtype
export function double(x: Int) -> Int = x * 2
export function ignore() -> Unit = ()
```

```js
function double(x) { return x * 2; }
function ignore() { return; }
```

The two forms are interchangeable; `= expr` is simply shorthand for a block
whose only statement is `expr`.

## The trailing expression is the value

A block's value is its **last expression**. You do not write `return` for the
normal case — the final expression *is* the result:

```devtype
export function midpoint(lo: Int, hi: Int) -> Int {
  let sum = lo + hi
  sum / 2            // this is what the function returns
}
```

```js
function midpoint(lo, hi) {
  const sum = lo + hi;
  return sum / 2;
}
```

This is the same rule that makes `if`, `match`, and brace blocks expressions:
the last thing evaluated is the value produced. It reads top-to-bottom and
leaves no dangling `return` to forget.

## `return` for early exit

`return` exists, and it is for exactly one thing: bailing out early, before the
end of the block.

```devtype
export function firstPositive(a: Int, b: Int) -> Int {
  if a > 0 { return a }
  if b > 0 { return b }
  0
}
```

```js
function firstPositive(a, b) {
  if (a > 0) { return a; }
  if (b > 0) { return b; }
  return 0;
}
```

Idiomatic DevType uses `return` sparingly — a `match` or an `if`/`else`
expression usually says the same thing more directly. Reach for `return` when a
guard clause up front genuinely reads better than nesting the rest of the body
in an `else`.

## Arrow lambdas

An anonymous function uses JavaScript's arrow syntax. The parentheses around the
parameters are **required**, even for a single parameter:

```devtype
let inc = (n: Int) => n + 1
let add = (a: Int, b: Int) => a + b
```

```js
const inc = (n) => n + 1;
const add = (a, b) => a + b;
```

There is no bare `n => n + 1` — always `(n) => n + 1`.

When the expected type is known (for example, the callback argument to a
higher-order function), the parameter types are **inferred** from it, so you can
drop the annotations:

```devtype
export function applyTwice(f: (Int) -> Int, x: Int) -> Int = f(f(x))

export function counter() -> Int {
  let inc = (n: Int) => n + 1
  let add = (a: Int, b: Int) => a + b
  applyTwice(inc, add(10, 5))
}
```

A parameter you don't use is written `(_)`, which discards it:

```devtype
map(xs, (_) => 0)      // ignore each element, produce 0
```

A lambda body may also be a `{ … }` block, following the same
trailing-expression rule as a named function.

## Closures

A lambda captures the bindings in scope where it is written. Returning one is
the ordinary way to build a specialized function:

```devtype
export function adder(n: Int) -> (Int) -> Int = (x) => x + n
```

```js
function adder(n) {
  return (x) => x + n;
}
```

`adder(5)` returns a function that adds `5`. Because every captured binding is
immutable, a closure can never observe a captured value change out from under it
— there is no equivalent of the classic "loop variable captured by reference"
bug.

## Generic functions

A function can be generic over a type it doesn't care about the details of. Type
parameters go in angle brackets after the name:

```devtype
function id<T>(x: T) -> T = x
```

Often you need the type to support some operation — to be printable, comparable,
hashable. You require that with a **bound**, `T: Trait`:

```devtype
export function describe<T: Show>(x: T) -> String = `value = ${show(x)}`
```

Multiple bounds combine with `+`:

```devtype
function dedupe<T: Eq + Hash>(xs: Array<T>) -> Array<T> { /* … */ }
```

A bound is a promise the caller must keep and a capability the body may use:
inside `describe`, the bound `T: Show` is what makes `show(x)` legal. Traits and
bounds are the subject of [chapter 5](./05-traits-and-impls.md); generics in
full, including how bounds compile to dictionary arguments, are
[chapter 6](./06-generics.md).

## In JavaScript terms

- **Signatures are mandatory, and that is the speed story.** DevType requires
  the full signature at every boundary so it can check each function in
  isolation — no whole-program analysis, no inferred return types. You write a
  bit more up front and get fast, per-declaration checking — and a guarantee
  that the annotation you read is the one that was verified.
- **No implicit `return` to forget.** Like an arrow function's expression body,
  a DevType block's last expression is its value. `return` is reserved for early
  exit, the way a guard clause uses it.
- **Arrow lambdas, with the parens locked on.** `(x) => x + 1` is exactly the JS
  arrow you know, except the parentheses are always required and the parameter
  types are inferred from context instead of being `any`.
- **Closures without the mutation traps.** Captured bindings are `const`, so the
  "all my callbacks share the last `i`" footgun cannot occur — there is no
  mutable variable to share.
- **Bounded generics with teeth.** `<T: Show>` constrains `T` to types that
  implement the `Show` trait, backed by coherent trait resolution
  ([chapter 5](./05-traits-and-impls.md)) rather than structural shapes, so a
  bound means exactly one implementation, chosen with no runtime search.

---

Next: [records and tuples](./03-records-and-tuples.md). See also
[values and types](./01-values-and-types.md),
[traits and impls](./05-traits-and-impls.md),
[generics](./06-generics.md), and the
[syntax reference](../reference/syntax.md).

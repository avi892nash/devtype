# Generics

A generic function or type is parameterized over one or more types you leave
open until the call site. Flint's generics are deliberately plain: type
parameters, optional trait bounds, and nothing that requires whole-program
inference to check. Every function still carries a complete signature, so each
declaration is checked on its own.

```flint
module Demo.Ch06b

enum Pair<A, B> { MkPair(A, B) }

function swap<A, B>(p: Pair<A, B>) -> Pair<B, A> = match p {
  MkPair(a, b) => MkPair(b, a),
}

function fst<A, B>(p: Pair<A, B>) -> A = match p {
  MkPair(a, _) => a,
}
```

`swap` and `fst` work for any `A` and `B`. The type parameters are declared in
angle brackets right after the name, then used in the parameter and return
types.

## Type parameters are lowercase in type position

Wherever a type is expected, a **lowercase** identifier is a type variable and
an **Uppercase** one is a concrete type or constructor:

```flint
function identity<T>(x: T) -> T = x

function firstOr<T>(xs: Array<T>, fallback: T) -> T = match first(xs) {
  Some(x) => x,
  None => fallback,
}
```

`T` is the parameter; `Array`, `Option`, `Some`, `None` are concrete. This is
the same rule the [type reference](../reference/syntax.md) uses everywhere: the
case of the leading letter tells the compiler whether you mean "any type" or "a
specific named type". You do not write `let`-style type annotations for the body
— parameter and return types are fixed by the signature, and locals infer.

## Generic types

Enums and records take parameters the same way:

```flint
enum Tree<T> {
  Leaf,
  Node { value: T, left: Tree<T>, right: Tree<T> },
}

type Boxed<T> = { value: T }
```

A generic type is not a type until its parameters are supplied: you write
`Tree<Int>` or `Boxed<String>`, never bare `Tree` in a value position. (Bare
`Pair` *does* appear in one place — `derive impl Eq<Pair>` — where it names the
constructor for the compiler to generalize over; see
[Traits and impls](./05-traits-and-impls.md).)

## Trait bounds

By default a type parameter is completely opaque: the body can pass a `T` around
and store it, but cannot compare, show, or hash it, because nothing guarantees
`T` supports those operations. A **bound** adds that guarantee:

```flint
import Std.Control (Show)

function describe<T: Show>(x: T) -> String = `= ${show(x)}`
```

`<T: Show>` means "for any `T` that implements `Show`". Inside the body you may
now call `show(x)`, because the bound promises a `Show<T>` instance exists. At
the call site, the compiler checks that the concrete type actually has one.

Combine bounds with `+`:

```flint
module Demo.Ch06a

import Std.Control (Eq, Show)

function firstIfEqual<T: Eq + Show>(a: T, b: T) -> String =
  if a == b { show(a) } else { "differ" }
```

`<T: Eq + Hash>`, `<K: Ord, V: Show>`, and so on all follow the same shape: each
parameter lists the traits it must satisfy. The `a == b` here is backed by the
`Eq` bound — `==` is the `Eq` operator (see
[Operators and pipe](./07-operators-and-pipe.md)).

## Bounds become runtime dictionaries

At a call site where the concrete type is known, a bound resolves to the single
coherent instance and disappears — the call is direct. But inside a generic body,
`T` is still unknown, so the instance has to be *passed in*. Flint threads it as
a hidden leading parameter, a **dictionary**:

```flint
function announce<T: Show>(x: T) -> String = `= ${show(x)}`

function demo() -> String = announce(Spades)   // Spades : Suit, Show<Suit> exists
```

```js
function announce($Show, x) {
  return `= ${$Show.show(x)}`;
}

// call site: the resolved instance is supplied as the first argument
announce(Show_Suit, Spades);
```

Each distinct bound adds one dictionary parameter, in declaration order. A
function with `<T: Eq + Show>` receives two — `$Eq` and `$Show` — because it
may need methods from either. There is no reflection and no global registry: the
instance is an ordinary object argument, chosen by the compiler at the call site
where the type is finally concrete. This is why resolution stays O(1) and why
tree-shaking can prove which instances a program actually uses.

## Kinds are declared, not inferred

Ordinary type parameters stand for *types* (kind `Type`). A few traits — like
`Functor` and `Monad` — abstract over a *type constructor* instead. Flint marks
that with a `_` hole in the parameter, and only in trait and impl heads:

```flint
trait Monad<M<_>> { ... }           // M is a constructor: Type -> Type
impl<E> Monad<Result<_, E>> { ... } // fill the hole with a concrete ctor
```

The hard boundary: **plain functions cannot be generic over a constructor.**

```flint
function traverse<M<_>>(...) -> ...   // SYNTAX ERROR
```

The grammar simply does not allow `<M<_>>` outside a trait head. Constructor
kinds are confined there so that every function body works over ordinary types
with known dictionaries — nothing forces the checker to abstract over an unknown
constructor, which is what makes general higher-kinded inference expensive.
Generic-over-monad helpers (`map`, `then`, and future `sequence`-style
combinators) live instead as **default methods on the trait**, checked once in
the trait's scope. See [Traits and impls](./05-traits-and-impls.md#hkt-lite-traits-over-type-constructors)
for the trait side and [Do-notation](./13-do-notation.md) for using `Monad`.

## In JavaScript terms

Type parameters are a compile-time fiction: they erase completely. A generic
function with no bounds is just a function:

```flint
function identity<T>(x: T) -> T = x
```

```js
function identity(x) { return x; }
```

The one thing that *does* survive is a bound, and it survives as a plain extra
argument — the dictionary:

```flint
function describe<T: Show>(x: T) -> String = `= ${show(x)}`
```

```js
function describe($Show, x) { return `= ${$Show.show(x)}`; }
```

If you come from TypeScript, the erasure is familiar — `<T>` vanishes at
runtime there too. The difference is bounds. TypeScript's `<T extends Show>` is
purely a compile-time check and leaves no runtime trace; Flint's `<T: Show>`
also leaves a runtime value — the instance object — because trait methods are
resolved to *actual functions* that have to be handed to the body. You never
write that argument yourself: the compiler inserts it at the call site from the
one coherent instance. There is no `class`, no `this`, no prototype chain
involved — a dictionary is an object literal of functions, and a bounded generic
is a function that takes one.

---

Next: [Operators and pipe](./07-operators-and-pipe.md) — arithmetic, the
trait-backed comparison operators, and the pipeline. Back to the
[guide index](../index.md).

# Traits and impls

A trait is a named set of operations that a type can support; an `impl` supplies
those operations for one specific type. The surface is a conventional
trait/impl split. What differs is the discipline underneath: DevType guarantees there is
**exactly one** implementation of a trait for any given type across your whole
program, which is what lets calls resolve to a direct function — no runtime
search, no ambiguity.

```devtype
module Demo.Ch05a

import Std.Control (Show, show)

enum Shape {
  Circle(Number),
  Rect(Number, Number),
}

impl Show<Shape> {
  function show(self: Shape) -> String = match self {
    Circle(r) => `Circle(${numberToString(r)})`,
    Rect(w, h) => `Rect(${numberToString(w)}, ${numberToString(h)})`,
  }
}

function label(s: Shape) -> String = show(s)
```

`Show` is a standard trait from [`Std.Control`](../reference/std.md); it requires
one method, `show`. The `impl Show<Shape>` block provides it for `Shape`. From
then on, any code that has a `Shape` can call the free function `show` on it, and
any generic function bounded by `Show` accepts a `Shape`.

There is no method-call syntax here. `show(s)` is an ordinary function call —
DevType has no UFCS, so you never write `s.show()`. `.` is record field access and
nothing else. Trait methods are reached as free functions, or through the pipe:
`s |> show`. See [Operators and pipe](./07-operators-and-pipe.md).

And because a trait method *is* an ordinary function, its name resolves like
one: declared in the module that declares the trait, importable like any value.
`import Std.Control (Show, show)` brings both the trait (for bounds and impls)
and the method name (for calls) into scope — an unimported bare `show(x)` is an
unresolved-name error, exactly as an unimported `okOr(…)` would be.

## Declaring a trait

A trait names a type parameter and lists method signatures over it:

```devtype
trait Eq<T> {
  function eq(self: T, other: T) -> Bool
}

trait Show<T> {
  function show(self: T) -> String
}
```

By convention the first parameter is named `self`, but that is just a name — it
is an ordinary parameter, not a receiver. Method signatures are mandatory and
complete, exactly like top-level functions.

## Coherence: one impl per (trait, type)

The core rule is **coherence**: for any pair of a trait and a *head type*, at
most one `impl` may exist in the entire program. `impl Show<Shape>` is unique —
no other module, not even one you import, may also implement `Show` for `Shape`.

Two constraints enforce this:

- **No orphans.** An `impl Trait<Type>` must live in the module that defines the
  trait *or* the module that defines the type. You cannot implement someone
  else's trait for someone else's type in a third module — there would be no
  canonical home for the instance, and two libraries could disagree.
- **No overlaps.** Because instances are keyed on the head type constructor
  alone, there is nothing to arbitrate: a second `impl Show<Shape>` anywhere is
  a `E-COHERENCE-DUP` error.

The payoff is speed and predictability. Resolving "which `show` runs for a
`Shape`?" is a single `(trait, head-constructor)` lookup — O(1), no
backtracking. `a == b` always means the same thing wherever `a` and `b` appear;
equality can never be quietly redefined per module.

A consequence worth internalizing: you cannot implement a trait for a primitive
you did not define. `impl Show<Bool>` in your own module is an orphan (`Bool`
has no defining module of yours), so it is rejected. The standard library owns
the instances for the built-in types.

## Implementing traits for records and enums

A **named** type — an `enum` or a named record `type` — is nominal, so it makes
a valid head. Implement traits on the name:

```devtype
type Point = { x: Number, y: Number }

impl Show<Point> {
  function show(self: Point) -> String =
    `(${numberToString(self.x)}, ${numberToString(self.y)})`
}
```

Generic named types work too. Bound the parameters as the impl body needs:

```devtype
type Pair<A, B> = { fst: A, snd: B }

impl<A: Show, B: Show> Show<Pair<A, B>> {
  function show(self: Pair<A, B>) -> String =
    `(${show(self.fst)}, ${show(self.snd)})`
}
```

The `impl<A: Show, B: Show>` reads: *given* that `A` and `B` are themselves
`Show`, here is `Show` for `Pair<A, B>`. Those bounds are what let the body call
`show(self.fst)` and `show(self.snd)`.

### What you cannot do: anonymous heads

You cannot implement a trait for an **anonymous** record or a tuple:

```devtype
impl Show<{ x: Number }> { ... }   // E-COHERENCE-HEAD — no nominal head
```

An anonymous record has no name to key the instance on, and allowing structural
heads would reintroduce exactly the subtype-walk cost DevType avoids. Instead,
tuples and anonymous records get `Eq`, `Ord`, `Show`, and `Hash`
**structurally, from the compiler** — compared and shown field by field, no
impl required. If you need custom behavior, give the type a name; if you need it
across many shapes, pass the operations in as function parameters.

## Default methods

A trait method may carry a default body, written after its signature. An impl
that omits the method inherits the default; an impl that provides it overrides.

```devtype
module Demo.Ch05b

type Point = { export x: Number, export y: Number }

trait Describe<T> {
  function describe(self: T) -> String
  function shout(self: T) -> String = describe(self) ++ "!"
}

impl Describe<Point> {
  function describe(self: Point) -> String =
    `(${numberToString(self.x)}, ${numberToString(self.y)})`
}

function tell(p: Point) -> String = shout(p)   // uses the default shout
```

The default `shout` is checked once, in the trait's own scope, in terms of the
other methods. `Std.Control`'s `Monad` uses this for `then`, defined once as
`bind(self, (_) => next)` for every instance.

## Bounds turn into dictionaries

A generic function can require that its type parameter implement a trait:

```devtype
module Demo.Ch05c

import Std.Control (Show, show)

enum Suit { Hearts, Spades, Clubs, Diamonds }

impl Show<Suit> {
  function show(self: Suit) -> String = match self {
    Hearts => "hearts",
    Spades => "spades",
    Clubs => "clubs",
    Diamonds => "diamonds",
  }
}

function announce<T: Show>(x: T) -> String = `= ${show(x)}`

function demo() -> String = announce(Spades)
```

At a *monomorphic* call site — `announce(Spades)`, where the type is known — the
compiler resolves the single `Show<Suit>` instance directly. Inside the generic
body, where `T` is not yet known, the instance is threaded in as a hidden
parameter (a *dictionary*). [Generics](./06-generics.md) covers exactly what
that emitted JavaScript looks like.

## HKT-lite: traits over type constructors

Most traits abstract over a plain type (`Eq<T>`). A few abstract over a *type
constructor* — something like `Option` or `Array` that takes a parameter to
become a type. DevType allows this in a deliberately narrow form called
**HKT-lite**.

A trait head may declare a constructor parameter with a `_` hole:

```devtype
trait Functor<F<_>> {
  function map<A, B>(self: F<A>, f: (A) -> B) -> F<B>
}

trait Monad<M<_>> {
  function pure<A>(x: A) -> M<A>
  function bind<A, B>(self: M<A>, f: (A) -> M<B>) -> M<B>
}
```

`F<_>` declares that `F` is a one-argument constructor (`F<_,_>` would be
two-argument). An impl head then fills that hole with a concrete constructor:

```devtype
module Demo.Ch05e

import Std.Control (Functor, map)

enum Box<T> { Wrap(T) }

impl Functor<Box<_>> {
  function map<A, B>(self: Box<A>, f: (A) -> B) -> Box<B> = match self {
    Wrap(x) => Wrap(f(x)),
  }
}

function bump(b: Box<Int>) -> Box<Int> = map(b, (n) => n + 1)
```

Two rules make this cheap to check:

- **Kinds are declared, never inferred.** `F<_>` is a syntactic statement that
  `F` is a constructor. The `_` holes appear only in trait heads (declaring the
  kind) and impl heads (filling it) — never anywhere else.
- **Constructor kinds live only in trait heads.** `function f<M<_>>(…)` is a
  *syntax error*. Plain functions cannot be generic over an unknown constructor.

This is enough to write `Functor` and `Monad` and implement them for your own
types, without the full machinery (and compile cost) of general higher-kinded
types. [Do-notation](./13-do-notation.md) puts `Monad` to work; this chapter
just establishes that the trait heads are spellable.

## Derive: instances the compiler writes

Writing `Eq` or `Show` by hand, field by field, does not scale. For a curated
set of traits, `derive` asks the compiler to generate the impl from the type's
structure:

```devtype
module Demo.Ch05d

type AppConfig = { export port: Int, export host: String }

derive impl Eq<AppConfig>
derive impl Show<AppConfig>

function sameConfig(a: AppConfig, b: AppConfig) -> Bool = a == b
```

The rules:

- **The derivable set is fixed:** `Eq`, `Ord`, `Show`, `Hash`, `Encode`,
  `Decode`. Anything else is `E-DERIVE-UNSUPPORTED` — there are no user-written
  derive plugins.
- **A derive lives in the type's defining module.** Generation needs the full
  structure, including private fields, so it must sit next to the type
  (`E-DERIVE-ORPHAN` otherwise).
- **Generic types auto-add bounds.** `derive impl Eq<Pair>` for
  `type Pair<A, B>` generates `impl<A: Eq, B: Eq> Eq<Pair<A, B>>` for you:

  ```DevType
  module Demo.Ch05f

  type Pair<A, B> = { export fst: A, export snd: B }

  derive impl Eq<Pair>
  derive impl Show<Pair>
  ```

- **A field the trait can't handle is an error.** If a field's type has no `Eq`
  instance, `derive impl Eq` reports `E-DERIVE-FIELD`, naming the field.
- **A derive *is* an impl.** Coherence, the orphan rule, and visibility all
  apply unchanged — a derive plus a hand-written impl for the same pair is
  `E-COHERENCE-DUP`. You get exactly one instance either way.

`Encode` and `Decode` (from `Std.Json`) are how records become JSON without a
reflection library; see [Errors as values](./09-errors-as-values.md) and the
[std reference](../reference/std.md).

## In JavaScript terms

An impl compiles to a **plain object of methods**, named `Trait_Head`:

```devtype
trait Show<Shape> { function show(self: Shape) -> String }
impl Show<Shape> { function show(self: Shape) -> String { ... } }
```

```js
const Show_Shape = {
  show(self) { ... }
};
```

Where the type is known, a call resolves to a direct property access — no lookup
table, no vtable walk:

```js
Show_Shape.show(c)
```

That direct naming is *only* possible because of coherence: there is exactly one
`Show` for `Shape`, so `Show_Shape` unambiguously names it. A bounded generic
threads the dictionary as an ordinary parameter:

```devtype
function announce<T: Show>(x: T) -> String
```

```js
function announce($Show, x) { ... $Show.show(x) ... }
announce(Show_Suit, Spades);        // instance passed in at the call site
```

A `derive impl Eq<Point>` generates the same `Eq_Point = { eq(a, b) { … } }`
shape a hand-written impl would — there is no separate "derived" runtime
representation. There is no interface duck-typing and no `class`-based method
dispatch: dictionaries are just objects, passed explicitly, resolved at compile
time.

---

Next: [Generics](./06-generics.md) — how type parameters and trait bounds work
in full, and exactly how bounds become runtime dictionaries. Back to the
[guide index](../index.md).

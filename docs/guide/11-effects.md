# Effects

Printing to the console, mutating a cell, firing a network request — these are
*side effects*. In DevType a side effect is not something a function secretly
*does*; it is a value the function *returns*. That value has type `Effect<T>`,
and building one runs nothing at all. The effects run in exactly one place: the
program's `main`.

```devtype
module Sample.Hello

import Std.Console (println)

// println returns an Effect<Unit>. Calling it builds a description; it prints
// nothing yet.
export function greeting(name: String) -> Effect<Unit> =
  println(`hello ${name}`)

// main is the one Effect the program runs.
export function main() -> Effect<Unit> {
  do {
    let _ <- println("starting")
    greeting("ada")
  }
}
```

`greeting("ada")` on its own is an inert value — a thunk waiting to be run. It
only prints because it ends up inside `main`, which the runtime forces.

## An `Effect<T>` is a deferred value

`Effect<T>` is a description of a computation that, *when run*, performs some
side effects and produces a `T`. Think of it as a thunk: `() => T` with the
understanding that calling it may touch the outside world.

The consequence is that building an effect and running an effect are different
events. `println("hi")` builds; something has to run it. This is why every
effectful std function — `Std.Console.println`, every `Std.Ref` operation —
returns an `Effect` rather than doing the work on the spot.

## Why effects are values

Making effects first-class values buys three things:

- **Purity.** A function that returns `Effect<T>` and takes no other effects is
  still a pure function: called with the same arguments it returns the same
  *description*. Nothing observable happens until someone runs it. So the whole
  language stays referentially transparent — you can factor, inline, and reason
  about effectful code the way you reason about arithmetic.
- **Tree-shaking.** Because module top-level bindings only ever *describe*
  effects, never perform them, importing a module can never trigger I/O. An
  unused effect is dead code the bundler can prove is dead and drop. (This is
  the same property that forces `Promise` to be cold — see
  [`./12-async.md`](./12-async.md).)
- **One run point.** Every effect in the program flows to `main`. There is no
  hidden work at import time, no static initializer running a database call.
  What runs, and when, is explicit in the shape of the program.

## The program runs `main : Effect<Unit>`

A DevType program is a single value: `main`, of type `Effect<Unit>`. The runtime
forces it, which performs its effects in order and discards the `Unit` result.
Everything the program *does* is reachable from that one effect; anything not
reachable from it is, by construction, never run.

You rarely force an effect yourself, but `Std.Effect.run` exists for the cases
where you must (chiefly FFI):

```devtype
export function run<T>(e: Effect<T>) -> T   // Std.Effect — force an effect now
```

Inside ordinary DevType you sequence effects with `do` instead, which keeps them
deferred until `main`.

## `Ref<T>`: mutation, confined to `Effect`

DevType has no `mut` and no reassignment. When you genuinely need a mutable cell,
`Std.Ref` provides one — and every one of its operations returns an `Effect`,
so a mutable cell is simply unreachable from pure code:

```devtype
export function new<T>(value: T) -> Effect<Ref<T>>       // create a cell
export function read<T>(r: Ref<T>) -> Effect<T>          // read it
export function write<T>(r: Ref<T>, value: T) -> Effect<Unit>    // overwrite it
export function modify<T>(r: Ref<T>, f: (T) -> T) -> Effect<Unit>  // update via f
```

Because each returns `Effect`, a pure `function … -> Int` has no way to call
them — the type system guarantees mutation can never leak out of `Effect`.

```devtype
import Std.Ref (Ref)

export function bump(r: Ref<Int>) -> Effect<Unit> =
  Std.Ref.modify(r, (n) => n + 1)

export function twice(start: Int) -> Effect<Int> {
  do {
    let r <- Std.Ref.new(start)   // r : Ref<Int>
    let _ <- bump(r)
    let _ <- bump(r)
    Std.Ref.read(r)               // trailing expr : Effect<Int>
  }
}
```

## `do`-notation over `Effect`

A `do` block over `Effect` sequences binds top to bottom, each running before
the next:

- `let x <- e` runs the effect `e` and binds its result to `x`.
- `let x = expr` is an ordinary pure binding (no effect run).
- The trailing expression is the block's result — itself an `Effect`.

```devtype
import Std.Ref (Ref)
import Std.Console (println)

export function counter(start: Int) -> Effect<Int> {
  do {
    let r <- Std.Ref.new(start)       // run: allocate the cell
    let _ <- Std.Ref.write(r, start + 1)   // run: overwrite
    let n <- Std.Ref.read(r)          // run: read back
    pure(n)                           // Effect<Int> holding n
  }
}
```

`pure(n)` builds an `Effect<Int>` that runs nothing and yields `n`; inside a
`do` block, `pure` targets the block's monad automatically.

> Do not reach for `for` to iterate effects here. In DevType `for` is a pure
> comprehension that *collects* — `for x in xs { … }` builds an `Array`, it does
> not run anything. To run an effect per element you sequence explicit `do`
> binds (or, once it lands, a library sequencing helper). See
> [`./14-for-comprehensions.md`](./14-for-comprehensions.md) for the full story.

## In JavaScript terms

An `Effect<T>` is exactly one thunk — `() => T` — and running it is calling it.
A `do` block over `Effect` lowers to a *single* outer thunk whose body is the
binds as flat statements; each `<-` bind is a call of the bound effect:

```js
// function counter(start) -> Effect<Int>
function counter(start) {
  return () => {                     // Effect = one thunk; nothing runs yet
    const r = Ref_new(start)();      // let r <- Ref.new(start)   — bind = call it
    Ref_write(r, start + 1)();       // let _ <- Ref.write(...)
    const n = Ref_read(r)();         // let n <- Ref.read(r)
    return n;                        // pure(n)
  };
}
```

There is no framework, no scheduler, no bind chain — just a thunk that, when
called, runs its statements in order. `Ref<T>` compiles to a `{ value }`
object, the one place the backend emits a JavaScript reassignment. And because
the thunk is only ever *called* from `main`, a module that merely defines
effects performs no work when imported — which is what makes tree-shaking a
theorem rather than a hope.

Compared to JavaScript, where calling `console.log(x)` prints immediately and a
function's effects are invisible in its type, DevType's effects are values you
build, pass around, and run in one known place — with their effectfulness
written into every signature.

---

Next: [async](./12-async.md) ·
[do-notation](./13-do-notation.md) ·
[for-comprehensions](./14-for-comprehensions.md) ·
back to the [guide index](../index.md) ·
full API in the [std reference](../reference/std.md).

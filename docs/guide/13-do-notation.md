# do-notation

A `do` block sequences monadic computations. Each `<-` runs one step and binds
its result; a plain `let =` binds a pure value; the trailing expression is the
block's result. It is the same notation whether you are threading `Option`,
`Result`, `Effect`, `Promise`, or a monad you wrote yourself.

```devtype
import Std.Array (first)

function pairSum(xs: Array<Int>, ys: Array<Int>) -> Option<Int> {
  do {
    let a <- first(xs)      // <- : unwrap Some, or short-circuit to None
    let b <- first(ys)
    pure(a + b)             // pure : the result, in this block's monad
  }
}
```

Read it top to bottom: take the first of `xs`, then the first of `ys`, then
return their sum. If either list is empty, the block stops and the whole thing
is `None`. No callbacks, no `.andThen` chains.

## `<-` bind versus `let =` pure binding

Inside a `do` block there are two kinds of binding, and the arrow is the whole
difference:

- `let x <- m` — **monadic bind**. `m` is a value in the block's monad
  (`Option<T>`, `Result<T, E>`, `Effect<T>`, …); `x` is bound to the *unwrapped*
  inner value. This is the step that can short-circuit or perform an effect.
- `let x = e` — **pure binding**. `e` is an ordinary expression; `x` is bound to
  it directly. Nothing is unwrapped and nothing runs.

```devtype
import Std.Ref (Ref)

function counter(start: Int, step: Int) -> Effect<Int> {
  do {
    let r <- Ref.new(start)         // <- : run the effect, bind the Ref
    let doubled = step * 2          // =  : just a value, no effect
    Ref.modify(r, (n) => n + doubled)
    Ref.read(r)                     // trailing expr : the block's result
  }
}
```

The trailing expression is required and is the block's value. It is either a
value already in the monad (like `Ref.read(r) : Effect<Int>`) or a `pure(...)`.

## `pure` targets the block's monad

`pure(e)` lifts a plain value into the current monad. Inside a `do` block it
targets *that block's* monad automatically — you never name the monad:

```devtype
do {
  let a <- first(xs)
  pure(a + 1)          // Option: pure(a + 1) is Some(a + 1)
}
```

Outside a `do` block, `pure` has nothing to anchor to, so the expected type
decides — an ascription is the escape hatch:

```devtype
let w: Writer<Int> = pure(0)     // ok: the type says which pure
```

With no expected type, `pure(0)` is **E-PURE-AMBIG** — annotate the target.
Likewise, a `do` block whose monad cannot be inferred from context (a function
return type, a `let x: T =` ascription, or a known parameter type) is
**E-DO-AMBIG**. `do`-notation is always checked against an expected type; give it
one.

## The four compiler-known monads compile flat

Four monads are known to the compiler by *nominal identity* — `Option`,
`Result`, `Effect`, and `Promise` from the standard library. A `do` block over
any of them lowers to **flat, direct-style JavaScript**: no `bind` chain, no
closure per step. This is normative — the flat form *is* the meaning of `do`
over these four, not an optimization the compiler might or might not apply.

Recognition is a single check: the compiler takes the head constructor of the
block's expected type (expanding any aliases first) and compares it against those
four resolved identities. A type that merely shares the *name* `Option` but comes
from your own module is a different constructor and takes the general path below.

| Head constructor | `do` lowering |
| --- | --- |
| `Option`, `Result` | flat early-returns (or a labeled block off tail position) |
| `Effect` | one thunk `() => { … sequential statements … }` |
| `Promise` | one `async () => { … }` using native `await` |

### Result and Option: flat early returns

```devtype
import Std.Array (first)
import Std.Option (okOr)

function pairSum(xs: Array<Int>, ys: Array<Int>) -> Result<Int, String> {
  do {
    let a <- first(xs) |> okOr("xs empty")
    let b <- first(ys) |> okOr("ys empty")
    pure(a + b)
  }
}
```

```js
function pairSum(xs, ys) {
  const _r0 = okOr(first(xs), "xs empty");
  if (_r0.tag === "Err") return _r0;
  const a = _r0._0;
  const _r1 = okOr(first(ys), "ys empty");
  if (_r1.tag === "Err") return _r1;
  const b = _r1._0;
  return { tag: "Ok", _0: (a + b) };
}
```

Each `<-` becomes a check-and-early-return; `Option` is identical with a
`"None"` tag. That is exactly the code you would write by hand, and it is what
[`?`](./09-errors-as-values.md) emits too — `do` and `?` share one lowering.

### Effect: one thunk

```devtype
import Std.Ref (Ref)

function counter(start: Int) -> Effect<Int> {
  do {
    let r <- Ref.new(start)
    Ref.modify(r, (n) => n + 1)
    Ref.read(r)
  }
}
```

```js
function counter(start) {
  return () => {
    const r = Ref.new(start)();
    Ref.modify(r, (n) => (n + 1))();
    return Ref.read(r)();
  };
}
```

Building the `Effect` runs nothing — it returns one thunk. Each bound effect is
called (`…()`) inside that single outer thunk, in order, when the effect is run.
Pure `let`s and the trailing expression live inside the thunk too, so they
evaluate *per run*. See [Effects](./11-effects.md) for how effects are run.

### Promise: native async/await

A `do` block over `Promise` becomes one `async () => { … }` with real `await`.
In practice you rarely write it — an `async function` body already sequences
awaits directly. See [Async](./12-async.md).

## User monads: the dictionary path

Any nominal single-parameter type can be a monad — implement `Monad<C<_>>` and
`do` works immediately. This is the general path: the compiler emits a `bind`/
`pure` chain through the type's coherent dictionary. The Writer monad, which
threads a log alongside a value:

```devtype
import Std.Control (Monad)

export type Writer<T> = { value: T, log: Array<String> }

export function tell(msg: String, x: Int) -> Writer<Int> = Writer { value: x, log: [msg] }

impl Monad<Writer<_>> {
  function pure<A>(x: A) -> Writer<A> = Writer { value: x, log: [] }
  function bind<A, B>(self: Writer<A>, f: (A) -> Writer<B>) -> Writer<B> {
    let next = f(self.value)
    Writer { value: next.value, log: self.log ++ next.log }
  }
}

export function logged(x: Int) -> Writer<Int> {
  do {
    let a <- tell("start", x)
    let b <- tell("doubled", a * 2)
    pure(b)
  }
}
```

```js
function logged(x) {
  return Monad_Writer.bind(tell("start", x), (a) =>
         Monad_Writer.bind(tell("doubled", (a * 2)), (b) =>
         Monad_Writer.pure(b)));
}
```

The cost is honest and visible: **one closure allocation plus one dictionary
call per bind**. The dictionary (`Monad_Writer`) is a shared singleton, so it is
not reallocated per call — but the closures are real. This is the same shape as
unoptimized `do` in other functional languages. Only user monads pay it; the four
above never do.

Two rules keep this predictable:

- `?` does **not** work inside a user-monad `do` block (**E-QMARK-CTX**) — there
  is no generic error-propagation machinery. Use `match` or `bind` explicitly.
- Constructing a named record type uses the named form: `Writer { value: x, log:
  [] }`, not a bare `{ … }`. See [Records](./03-records-and-tuples.md).

## In JavaScript terms

`do { let x <- m … }` is the sugar you reach for `async`/`await`, `?.`, and early
`return` to fake in JavaScript, unified into one notation and specialized per
type:

- Over `Result`/`Option` it is the `if (err) return err;` ladder you write by
  hand around fallible calls — the flat JS above is byte-for-byte that pattern.
- Over `Effect` it is a sequence of statements inside one thunk — like a function
  body you defer with `() => { … }`.
- Over `Promise` it is `async`/`await` — literally.
- Over a monad you define, it is the `flatMap`/`.then` chain you would hand-write,
  made from your type's `bind`.

Unlike JavaScript, the sequencing is typed end to end: a step that can fail is
`Result`/`Option`, a step with a side effect is `Effect`, and the compiler will
not let you forget which you are in.

---

See also: [Errors as values](./09-errors-as-values.md) ·
[Effects](./11-effects.md) · [Async](./12-async.md) ·
[Traits and impls](./05-traits-and-impls.md) ·
[std reference](../reference/std.md). Back to the
[guide index](../index.md).

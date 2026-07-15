# Async

An `async function` in DevType is a JavaScript async function. It compiles to
one, `await` is native `await`, and there is no runtime interpreter in between.
What DevType adds is types: an async function's type is `(…) -> Promise<T>`, a
`Promise` is a first-class *cold* value, and rejection — when you want it — is a
typed channel, not an untyped footgun.

```devtype
module Sample.Fetch

import Std.Result (Result)

export enum HttpError { export Status(Int), export Offline }

async function fetchScore(id: Int) -> Result<Int, HttpError> {
  if id > 0 { Ok(id * 100) } else { Err(HttpError.Offline) }
}

// await runs a Promise; ? propagates the Err. `await e?` is `(await e)?`.
export async function total(a: Int, b: Int) -> Result<Int, HttpError> {
  let x = await fetchScore(a)?
  let y = await fetchScore(b)?
  Ok(x + y)
}
```

## `async function` = a JavaScript async function

Write `async` before `function` and the body may `await`. The DevType type of

```devtype
async function fetchScore(id: Int) -> Result<Int, HttpError>
```

is `(Int) -> Promise<Result<Int, HttpError>>` — the `async` marker is surface
sugar for wrapping the return type in `Promise`. `await` unwraps one level of
`Promise`, giving you the value inside.

## `Promise<T>` is cold

A `Promise<T>` value is **cold**: a re-runnable *description* of an
asynchronous computation, not a computation already in flight. Binding one and
awaiting it twice runs it twice:

```devtype
let m = fetchScore(7)     // m : Promise<Result<Int, HttpError>> — nothing has run
let a = await m           // runs it
let b = await m           // runs it again
```

This is the same discipline as `Effect`: a value at module scope may *describe*
async work, but describing it starts no I/O, so tree-shaking and loader
deduplication stay sound. (A hot `Promise` would begin fetching the moment a
module loaded, which the module system forbids.) On the common path — awaiting
a call directly — the coldness costs nothing; see *In JavaScript terms*.

## `await` binds tighter than `?`

`await` is a postfix-tight operation: it binds **tighter** than `?` and `!`.
So `await e?` parses as `(await e)?` — await first, *then* propagate:

```devtype
let x = await fetchScore(a)?
//      └─(await fetchScore(a))─┘?     run the promise, then ? on the Result
```

You almost never need parentheses; the precedence already does what you mean.
This is context C3 of the `?` rule: inside an `async function … -> Result<U,
E>`, a `Result`-typed `await e?` propagates the `Err` by resolving the async
function with it (an async DevType function resolves with `Err` — it does not
reject).

## async + throws = a typed rejection channel

Where a plain `async function` *resolves* with its `Result`, an `async …
throws E` function may **reject** — with a typed channel, the same `throws E`
coloring as synchronous code ([`./10-typed-exceptions.md`](./10-typed-exceptions.md)):

```devtype
import Std.Except (Except)
import Std.Exception (throw)

export async function loadName(id: Int) -> String throws JsError {
  if id > 0 {
    `user-${intToString(id)}`
  } else {
    throw(JsError("bad id"))
  }
}
```

Just as with synchronous `throws`, calling `loadName` inside another `async …
throws JsError` function propagates the rejection directly. To discharge it,
combine `try`/`catch` with `await` — `try { await … } catch (e: E) { … }` —
inside an `async` function:

```devtype
export async function tryLoad(id: Int) -> Except<String> =
  try { Ok(await loadName(id)) } catch (e: JsError) { Err(e) }
```

The result is an `Except<String>` (= `Result<String, JsError>`): the typed
rejection has become an ordinary `Err`. `await` in the `try` body runs the
promise; if it rejects with the typed channel, the `catch` arm reifies it.

## Parallelism: `Promise.all` / `Promise.both`

A `do` block and a sequence of `await`s run *sequentially* — each waits for the
one before. To run promises concurrently, describe them first, then combine
with `Std.Promise`:

```devtype
export function all<T>(xs: Array<Promise<T>>) -> Promise<Array<T>>
export function both<A, B>(a: Promise<A>, b: Promise<B>) -> Promise<(A, B)>
```

```devtype
import Std.Promise (both)

async function double(n: Int) -> Int = n + n

export async function pairScores(a: Int, b: Int) -> (Int, Int) {
  let scoreA = double(a)    // Promise<Int> — described, not yet run
  let scoreB = double(b)
  await both(scoreA, scoreB)   // both run concurrently; await the pair
}
```

`Promise.all` and `Promise.both` lower to native `Promise.all`, so this is real
concurrency — the answer to the sequential-fetch trap that a straight line of
`await`s would bake in.

## Firing a Promise from an Effect: `Promise.run`

`await` composes async code with async code, but `main` is an `Effect`, and so
are event handlers. `Std.Promise.run` bridges the two — it turns a
`Promise<Unit>` into an `Effect<Unit>` you can sequence at `main`:

```devtype
export function run(m: Promise<Unit>) -> Effect<Unit>   // Std.Promise
```

It is typed over `Unit` deliberately: a `Promise` carrying a `Result` must
handle its `Err` layer *before* it reaches `run`, so an error can never be
silently dropped on the fire-and-forget path.

## In JavaScript terms

DevType async is native async:

```js
// async function total(a, b) -> Result<Int, HttpError>
async function total(a, b) {
  const _x = await fetchScore(a);      // await e?  =  await, then tag-check
  if (_x.tag === "Err") return _x;     // ? resolves this async fn with Err
  const x = _x._0;
  const _y = await fetchScore(b);
  if (_y.tag === "Err") return _y;
  const y = _y._0;
  return { tag: "Ok", _0: x + y };
}
```

The cold model shows up only in *where* the thunk lives. A call of a
statically-known `async function` in **run position** — directly under `await`
— lowers to a direct `await fetchScore(a)`, native and zero-overhead, no thunk
allocated. A `Promise` value used first-class (stored, passed, returned) is the
cold `() => Promise` thunk, and awaiting it costs one extra call frame:

```js
const pending = () => fetchScore(7);   // let pending = fetchScore(7)  (stored, cold)
const _r = await pending();            // await pending  →  await e()
```

An `async … throws E` function is a Promise that rejects with `DevTypeRaise(e)`,
and `try { await … } catch (e: E) { … }` is the same `instanceof DevTypeRaise`
fence as the synchronous case, now around an `await`. Compared to JavaScript —
where any Promise can reject with anything and an unhandled rejection is a
silent footgun — a DevType async function resolves with `Err`, rejects only
through the typed `throws` channel (or a `!` panic in flight), and the type
system makes you discharge that channel before the value is usable.

---

Next: [do-notation](./13-do-notation.md) ·
back to [effects](./11-effects.md) ·
[typed exceptions](./10-typed-exceptions.md) ·
back to the [guide index](../index.md) ·
full API in the [std reference](../reference/std.md).

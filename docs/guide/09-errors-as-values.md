# Errors as values

DevType has no `null`, no `undefined`, and no invisible `throw`. A value that
might be absent, or an operation that might fail, says so *in its type* — and
you get the answer out with one of two one-character operators: `?` to
propagate, `!` to crash. This chapter covers the two carrier types (`Option`
and `Result`), those operators, and the small set of std combinators that go
with them.

```devtype
module Sample.Levels

import Std.Result (Result)
import Std.Option (okOr)
import Std.Number (parseInt)

export enum ParseError {
  export NotANumber,
  export OutOfRange,
}

export function parseLevel(raw: String) -> Result<Int, ParseError> {
  let n = okOr(parseInt(raw), ParseError.NotANumber)?   // None -> Err, short-circuit
  if n < 0 or n > 99 {
    Err(ParseError.OutOfRange)
  } else {
    Ok(n)
  }
}
```

`parseInt` returns an `Option<Int>`. `okOr` turns that absence into a specific
`Err`, and `?` either hands you the `Int` or returns the `Err` from
`parseLevel` immediately. No exception is thrown, and the failure is right
there in the return type.

## `Option<T>` replaces null

`Option<T>` is the type of a value that might not be there:

```devtype
enum Option<T> { Some(T), None }
```

Anything that in JavaScript would return `null`, `undefined`, or "sometimes a
value" returns `Option` instead. `Std.Array.first` is the canonical example —
an empty array has no first element:

```devtype
import Std.Option (Option, unwrapOr)
import Std.Array (first)

export function firstName(names: Array<String>) -> Option<String> =
  first(names)

export function greeting(names: Array<String>) -> String =
  match first(names) {
    Some(n) => `hello, ${n}`,
    None => "hello, stranger",
  }
```

Because absence is a real variant you must handle, there is no way to
accidentally read a field off "nothing". The compiler will not let you treat
an `Option<String>` as a `String`.

## `Result<T, E>` is recoverable failure

When a failure carries information — *why* it failed — reach for `Result`:

```devtype
enum Result<T, E> { Ok(T), Err(E) }
```

`Ok(value)` is success; `Err(reason)` is failure with a payload. The error
type `E` is yours to design — usually a small enum naming the ways this
operation can go wrong, as `ParseError` did above.

## The `?` operator — propagate

`expr?` unwraps the success value, or short-circuits the enclosing function on
failure. On a `Result<T, E>` it yields `T` or returns the `Err`; on an
`Option<T>` it yields `T` or returns `None`.

```devtype
import Std.Result (Result)

export function pairSum(xs: Array<Int>, ys: Array<Int>) -> Result<Int, String> {
  let a = okOr(first(xs), "xs is empty")?
  let b = okOr(first(ys), "ys is empty")?
  Ok(a + b)
}
```

Read `?` as "and if this failed, we're done here". It is the 90%-case tool for
threading failures through a function without a pyramid of `match`.

### The barrier rule

`?` targets the **innermost** enclosing propagation boundary — the function
body, a `do` block, or a lambda — and it **never falls through** one. A `?`
inside a callback lambda exits the *lambda*, not the function that created it;
a `?` inside a `do` block short-circuits the *do* block. This is not a
restriction so much as a fact about execution order: the code inside a lambda
or an `Effect` thunk runs *after* the outer function has already returned, so
there is nothing left to propagate out of. Each boundary reads only its own
signature to decide what `?` may do there.

### Error types must match exactly

There is no implicit conversion at `?`. If the function returns
`Result<T, AppError>`, then `e?` requires `e : Result<T, AppError>` — the same
error type, exactly. This is deliberate: it keeps `?` a local check with zero
instance lookups, and it makes every widening visible. When the types differ,
convert first:

- **Widen one error type into another** with `mapErr`:

  ```DevType
  import Std.Result (Result, mapErr)

  export enum DbError { export NotFound }
  export enum AppError { export Db(DbError), export Bad(String) }

  function lookup(id: Int) -> Result<Int, DbError> =
    if id > 0 { Ok(id * 10) } else { Err(DbError.NotFound) }

  export function fetch(id: Int) -> Result<Int, AppError> {
    let n = mapErr(lookup(id), (e) => AppError.Db(e))?   // DbError -> AppError, then ?
    Ok(n + 1)
  }
  ```

- **Turn an `Option` into a `Result`** with `okOr`, supplying the error to use
  for `None` — that is what the very first example did.

(There is no implicit error-type widening. An exact type match plus an explicit
`mapErr`/`okOr` is the whole story. See
[`../DECISIONS.md`](../DECISIONS.md) for why.)

Both an enum you export from a signature — like `AppError` above — must itself
be exported, or the compiler reports `E-PRIVATE-LEAK`: a public function cannot
name a private type in its signature.

## The `!` operator — unwrap or panic

`expr!` unwraps the success value, or **panics** — crashes the program — on
failure:

```devtype
import Std.Number (parseInt)

export function mustParse(raw: String) -> Int = parseInt(raw)!   // crash if not an Int
```

`!` is the *only* way a DevType program can crash, and it is a single greppable
character. There is no hidden `.unwrap()` buried in a method name, no library
function that throws behind your back. When something goes wrong at 3am, `grep
'!'` finds every place that chose to crash rather than handle a failure. Use
`!` where a failure is genuinely impossible or genuinely unrecoverable; use `?`
everywhere else.

## Pattern-matching on results

When you want to *do something* with both outcomes rather than propagate, match:

```devtype
import Std.Result (Result)

export function describe(r: Result<Int, String>) -> String =
  match r {
    Ok(n) => `ok: ${intToString(n)}`,
    Err(msg) => `err: ${msg}`,
  }
```

`match` is exhaustive: forget the `Err` arm and the program does not compile.

## The std combinators

`Std.Option` and `Std.Result` ship the transformations you reach for when you
are not propagating. All are free functions — call them directly or pipe with
`|>`.

`Std.Option` (`import Std.Option (…)`):

| Function | Type | Use |
| --- | --- | --- |
| `map` | `(Option<A>, (A) -> B) -> Option<B>` | transform the `Some` payload |
| `andThen` | `(Option<A>, (A) -> Option<B>) -> Option<B>` | chain another fallible step |
| `unwrapOr` | `(Option<A>, A) -> A` | supply a fallback |
| `isSome` | `(Option<A>) -> Bool` | test for presence |
| `okOr` | `(Option<A>, E) -> Result<A, E>` | Option → Result (`import Std.Option (okOr)`) |

`Std.Result` (`import Std.Result (…)`):

| Function | Type | Use |
| --- | --- | --- |
| `map` | `(Result<A, E>, (A) -> B) -> Result<B, E>` | transform the `Ok` payload |
| `mapErr` | `(Result<A, E>, (E) -> F) -> Result<A, F>` | transform / widen the error |
| `andThen` | `(Result<A, E>, (A) -> Result<B, E>) -> Result<B, E>` | chain another fallible step |
| `unwrapOr` | `(Result<A, E>, A) -> A` | supply a fallback |
| `isOk` | `(Result<A, E>) -> Bool` | test for success |
| `ok` | `(Result<A, E>) -> Option<A>` | Result → Option (drops the error) |

```devtype
import Std.Result (Result, map, unwrapOr)
import Std.Number (parseInt)

// pipe a chain: parse, then double, then default to 0
export function doubledOr0(raw: String) -> Int =
  parseInt(raw) |> okOr("bad") |> map((n) => n * 2) |> unwrapOr(0)
```

When a chain of `andThen`/`map` gets long enough to be hard to read, switch to
a `do` block (see [`./13-do-notation.md`](./13-do-notation.md)) — it sequences
`Option` and `Result` with `<-` binds and the same short-circuit behavior as
`?`.

## In JavaScript terms

`Option<T>` is the disciplined replacement for `T | null | undefined`, and
`Result<T, E>` is the replacement for "returns a value or throws". Both are
plain tagged objects at runtime — `{ tag: "Some", _0: … }`, `{ tag: "Ok", _0:
… }`, and a nullary variant like `None` is the plain object `{ tag: "None" }`
(emitted as a module-level `const`, though expression positions may construct
fresh ones).

`?` compiles to exactly the tag check and early return you would write by
hand — no wrapper, no allocation:

```js
// let n = okOr(parseInt(raw), ParseError.NotANumber)?
const _r0 = okOr(parseInt(raw), ParseError.NotANumber);
if (_r0.tag === "Err") return _r0;    // ? = flat early return
const n = _r0._0;
```

`!` compiles to an unwrap that throws `DevTypePanic` on the failure tag — the one
crash channel:

```js
// parseInt(raw)!
const _p = parseInt(raw);
if (_p.tag !== "Some") throw new DevTypePanic("unwrap of None");
_p._0
```

Compared to JavaScript's `try`/`catch`, the failure is a value you can name,
pass around, and are *forced* to handle — the type checker will not let you
forget. When failure should instead interrupt a whole pipeline and be handled
once at the edge, DevType offers a second mechanism, typed exceptions, covered
next.

---

Next: [typed exceptions](./10-typed-exceptions.md) ·
[do-notation](./13-do-notation.md) ·
back to the [guide index](../index.md) ·
full API in the [std reference](../reference/std.md).

# Typed exceptions

`Result` and `?` are the right tool when a failure is *data* you thread through
a function. But some code is fallible at every step — decoders, parsers,
validators — and threading `?` through every line is noise. For that, DevType has
a second mechanism: the `throws E` coloring. It reifies failure once, at the
boundary, and lets the code in between read as if nothing could go wrong.

```devtype
module Sample.Decode

import Std.Exception (throw)
import Std.Result (Result)
import Std.Unknown (Unknown, DecodeError, asInt)

export function readPort(u: Unknown) -> Int throws DecodeError {
  let field = Std.Unknown.field(u, "port")
  match asInt(field) {
    Some(n) => n,                                          // success: the plain value
    None => throw(DecodeError { message: "port not an int" }),
  }
}

export function readConfig(u: Unknown) -> Int throws DecodeError {
  let p = readPort(u)         // direct call — no ?, no try; the color propagates
  p + 1
}

export function tryReadPort(u: Unknown) -> Result<Int, DecodeError> =
  try { Ok(readPort(u)) } catch (e: DecodeError) { Err(e) }   // discharge -> Result
```

`readPort` returns a plain `Int`, not a `Result<Int, DecodeError>` — the
`throws DecodeError` on its signature is what says it can fail. `readConfig`
calls it directly, and because it too is colored `throws DecodeError`, the
failure propagates with no ceremony. `tryReadPort` is where the color is
*discharged* into an ordinary `Result`.

## The `throws E` coloring is symmetric with `async`

`throws E` colors a function exactly the way `async` does. Two rules follow,
and they mirror `async`/`await` one for one:

- **Propagation is by calling.** Call a `throws E` function directly and the
  caller must itself be `throws E` — with the *same* `E`, exactly, after
  aliases are expanded. There is no call-site marker (no `?`, no `try!`); the
  call looks like any other call. This is `E-THROWS-CTX`: a `throws` call in a
  context that is neither colored nor inside a `try` block is an error.
- **One error type per function.** A function is colored by at most one `throws
  E`. If you need to fail two different ways, make `E` an enum with a variant
  per way.

Where `async` lets you `await` a `Promise`, `throws` lets you `try` a raised
error — and just as an `async` function's calls only compose inside another
`async` function, a `throws E` function's calls only compose inside another
`throws E` function or a `try` block.

## Raising

You raise an error with the std function `Std.Exception.throw`:

```devtype
export function throw<E, A>(e: E) -> A throws E
```

Its return type `A` is unconstrained because it never returns — it always
raises. It is legal only inside a matching colored context (a `throws E`
function or a `try` block expecting `E`); anywhere else, `E-THROWS-CTX`.

## Handling: the `try` / `catch` block-expression

The one construct that catches a raised error is `try { … } catch (e: E) {
… }`. It is an **expression**, shaped like `if`/`else`: both arms must produce
the same type, and that type is the type of the whole `try`.

```devtype
let cfg = try { Ok(readPort(u)) } catch (e: DecodeError) { Err(e) }
//            └── try arm: value if no error ──┘  └─ catch arm: value if raised ─┘
//        both arms : Result<Int, DecodeError>, so cfg : Result<Int, DecodeError>
```

Three constraints the compiler enforces:

- **Both arms, same type.** `try { Ok(readPort(u)) } catch (e) { 0 }` is a type
  error — `Result<Int, DecodeError>` is not `Int`.
- **The catch type equals the thrown type, exactly.** `catch (e: DecodeError)`
  discharges `throws DecodeError`. You cannot catch a wider or narrower type.
- **The `try` body must actually be able to throw.** A `try` block whose body
  calls nothing colored is `E-TRY-PURE` — there is nothing to catch, so the
  construct is a mistake. (Symmetric with an `await` on a non-Promise.)

`try`/`catch` is the *only* handler. There is no bare `catch`, no
`try`-with-resources, no exception hierarchy to walk.

## `?` inside a colored function (rule C9)

Inside a `throws E` function, `?` on a `Result<T, E>` unwraps the `Ok` or
**raises** the `Err` into the typed channel. This is context C9, and it is what
lets `Result`-returning helpers drop straight into colored code:

```devtype
import Std.Exception (throw)
import Std.Result (Result)

export enum ValidationError { export Empty, export TooLong }

export function checkName(r: Result<String, ValidationError>)
  -> String throws ValidationError
{
  let name = r?     // Ok -> String; Err(e) -> throw(e) into the channel
  name
}
```

The error type on the `Result` must match the function's `throws` type exactly
— the same exact-match rule as everywhere `?` appears.

## Panics are never caught

`try`/`catch` catches a *raised error* and nothing else. A panic — from `!` —
is not an error value and has no typed channel; it blows straight through every
`try` fence to the top of the program. This is by design: `!` remains the only
crash channel, and wrapping unrelated code in `try` can never accidentally
swallow a bug.

## Choosing: `Result` + `?` vs `throws`

Both carry typed failure; they differ in shape and in where the ceremony lands.

| | `Result<T, E>` + `?` | `throws E` |
| --- | --- | --- |
| Failure is… | **data** you pass around, store, return | a **control interruption** of a pipeline |
| The return type | `Result<T, E>` — visible at every hop | plain `T` — the coloring carries the failure |
| Per-step cost | one `?` per fallible call | nothing; direct calls |
| Reified… | at every boundary you choose | **once**, at the `try` fence |
| Best for | a couple of fallible steps; failures you branch on | deep fallible code — decoders, parsers, validators |
| Handler | `match`, or propagate with `?` | `try { … } catch (e: E) { … }` |

Rule of thumb: if you would immediately `match` on the failure or hand it to
another function, use `Result`. If the failure should abort a long computation
and be dealt with once at the edge, use `throws`.

### The bridge between them

The two are one `try` apart. To turn a colored function into a `Result`, wrap
its call:

```devtype
try { Ok(f()) } catch (e: E) { Err(e) }   // throws E  ->  Result<T, E>
```

That is exactly what `tryReadPort` did, and it is the same shape whether `E` is
your own enum or the built-in `JsError` that FFI failures carry:

```devtype
import Std.Except (Except)      // export type Except<T> = Result<T, JsError>
import Std.Json (Json, parse)   // parse : String -> Json throws JsError

export function safeParse(s: String) -> Except<Json> =
  try { Ok(parse(s)) } catch (e: JsError) { Err(e) }
```

`Except<T>` is just `Result<T, JsError>` — the type a `try` block yields at the
JavaScript boundary. FFI and the `throws JsError` firewall are covered in
[`./16-ffi.md`](./16-ffi.md).

## In JavaScript terms

A `throws E` function is a **plain JavaScript function that may `throw`** — no
wrapper object, no `Result` allocation on the happy path. What it throws is a
single kernel carrier, `DevTypeRaise`, holding your error value:

```js
// function readConfig(u) -> Int throws DecodeError
function readConfig(u) {
  const p = readPort(u);   // may throw DevTypeRaise(DecodeError); just propagates
  return p + 1;
}
// throw(e)  lowers to:  throw new DevTypeRaise(e);
```

The `try { … } catch (e: E) { … }` block is the one place a catch is emitted,
and it tests `instanceof DevTypeRaise` so that panics and foreign junk keep
propagating:

```js
// try { Ok(readPort(u)) } catch (e: DecodeError) { Err(e) }
let cfg;
try {
  cfg = { tag: "Ok", _0: readPort(u) };
} catch (e) {
  if (!(e instanceof DevTypeRaise)) throw e;   // panics / foreign throws re-propagate
  cfg = { tag: "Err", _0: e.value };
}
```

So unlike JavaScript, where any function can throw anything and `catch (e)`
catches everything, DevType's `throws E` is in the type, `catch (e: E)` catches
exactly that channel, and a panic is never mistaken for a recoverable error.

---

Next: [effects](./11-effects.md) ·
back to [errors as values](./09-errors-as-values.md) ·
[FFI](./16-ffi.md) ·
back to the [guide index](../index.md) ·
full API in the [std reference](../reference/std.md).

# Typed exceptions in Flint (v5 — final shape)

2026-07-08. Changes from v4, per user direction: handling is a
**`try { } catch { }` block, like if/else** — the `try expr` expression form
and its automatic `Result` bridge are REMOVED. And the monad question is
settled: **exceptions are not a monad here, on purpose** (§4).

## 1. The three rules

**Rule 1 — marking.** A function that can fail says so:

```flint
function decode(u: Unknown) -> User throws DecodeError
```

`throws E` is part of the function's type. One error type per function —
combine failure cases in one enum. An exception can come into existence in
exactly two ways: calling `Std.Exception.throw(e)`, or calling a function
marked `throws`.

**Rule 2 — propagation.** Calling a throwable function makes the caller
throwable. No syntax at the call site; the compiler enforces the signature:

```flint
function load(s: String) -> User throws DecodeError {
  decode(parse(s))     // plain call — failure flows upward by itself
}
```

Calling `decode` from a function NOT marked `throws DecodeError` is a compile
error (`E-THROWS-CTX`) — unless the call sits inside a `try` block:

**Rule 3 — handling.** `try/catch` is a block construct, shaped like
if/else. The `try` block is the only place a non-throwing function may call
throwable code; the `catch` receives the typed error:

```flint
function safeLoad(s: String) -> Option<User> {
  try {
    let u = load(s)          // allowed here: the try provides the handler
    Some(u)
  } catch (e: DecodeError) {
    log(showDecodeError(e))
    None
  }
}
```

Like `if/else`, the whole `try/catch` is an expression: both blocks must
produce the same type (here `Option<User>`). Used purely for effects, both
can end in `Unit` and it reads as a plain statement. The catch type must
equal the error type of the throwable calls inside the try block (alias
expansion applies, no widening).

Want the error as data? Write it — no compiler magic:

```flint
function asResult(s: String) -> Result<User, DecodeError> {
  try { Ok(load(s)) } catch (e: DecodeError) { Err(e) }
}
```

## 2. What this looks like in JavaScript

```js
// rule 2 — propagation is free: a plain call, nothing else
function load(s) { return decode(parse(s)); }

// raising — one native throw, wrapped so the fence can recognize it
throw new FlintRaise(e);

// rule 3 — the block lowers to a native try/catch with one guard
try {
  const u = load(s);
  return Some(u);
} catch (_e) {
  if (!(_e instanceof FlintRaise)) throw _e;   // panics & foreign junk fly on
  const e = _e.value;
  log(showDecodeError(e));
  return None;
}
```

The happy path costs nothing (an untaken try/catch is free in modern JS
engines). Panics (`!`) and unknown foreign errors are never caught by
`catch` — the typed channel is the only thing it sees.

## 3. Comparison — this is the Swift/Java family, minus their warts

| | Java checked | Swift | **Flint** |
|---|---|---|---|
| mark | `throws IOException, SQLException` (many) | `throws` (untyped!) | `throws E` (one, typed) |
| call site | nothing | `try` before every call | nothing (the signature carries it) |
| handle | `try/catch` statement | `do/catch` | `try/catch` block-expression |
| escape hatch | `RuntimeException` (unchecked) | `try!` | `!` panic (separate channel, never caught) |

Java's pain was N checked exception types per signature metastasizing;
Flint's single-`E`-per-function (enum your cases) keeps signatures flat.
Swift's `throws` lost the error *type*; Flint keeps it, so `catch (e:
DecodeError)` binds a real typed value.

## 4. Clearing the monad question

**A monad turns an effect into a value.** `Result<T, E>` is data: store it,
pass it, look at it tomorrow. That is its whole point — and its whole cost:
every producer wraps, every consumer unwraps.

**An exception is deliberately not a value.** After `throw`, there is
nothing to hold — the failure is control, in flight, changing which code
runs next. That is *its* whole point: propagation costs no code and no
allocations.

One feature cannot be both, because "is a monad" literally means "the effect
is data." Choosing `try/catch` handling commits exceptions to the control
side — there is no `Exception<T>` value, no `bind`, no do-notation over
exceptions, and none is wanted.

What IS true (and was the source of the confusion): the two are
*equivalent in expressive power* — any exception program can be mechanically
rewritten as a `Result` program and vice versa. That equivalence is why a
type system can track exceptions at all (the checker reasons about `throws
E` exactly as if it were threading a `Result` — invisible to you). But
equivalence of semantics is not identity of interface. Flint therefore
ships both, honestly separated:

| you want | use | error is |
|---|---|---|
| errors as data — collect, retry, aggregate | `Result<T, E>`, `?`, `match` | a value |
| invisible propagation, handle in one place | `throws E`, `try/catch` | control |

The bridge between them is ordinary code you can see (§1's `asResult`), not
a hidden coercion. This is the same division Rust (values only), Java
(control only), and Swift (control + `Result` in std) each landed on partway
— Flint just refuses to blur the two.

## 5. Status / deltas to implement

The M5/M7 propagation machinery (rules 1–2) is shipped and unchanged. Deltas:

1. Grammar: `TryCatchExpr = "try" Block "catch" "(" Ident ":" Type ")" Block`
   replacing `TryExpr`; `try`-block capability rule in the checker (a
   throwable call inside the try block is legal; catch type must match).
2. Remove the `try expr -> Result` elaboration (and `try await expr` — its
   replacement is `try { await f(x) } catch (e: E) { ... }`; awaiting a
   typed-rejecting promise inside a same-marked function still re-raises).
3. Codegen: emit the §2 block shape (the fence already exists).
4. Update `?` context C9 (unchanged: `Result` unwrap-or-throw inside a
   `throws` function — the value→control direction stays).
5. Rewrite affected examples/docs (`showcase.flint`'s `(try jsonParse(raw))?`
   becomes a try/catch or stays value-style via a `Result`-returning
   wrapper — settled during the S1 spec rewrite).

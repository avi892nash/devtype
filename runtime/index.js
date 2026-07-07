// @flint/runtime — the dependency-free ES-module runtime backing emitted Flint
// code (docs/compile-to-js.md). No framework, no polyfills: tagged plain
// objects for Option/Result/enums, plain classes for the panic/raise channels,
// and a total stringifier the generated catch fences rely on.
//
// Representation contract (must match the emitter and the goldens EXACTLY):
//   Some(x) / None -> { tag: "Some", _0: x } / { tag: "None" }
//   Ok(x)   / Err(e) -> { tag: "Ok", _0: x } / { tag: "Err", _0: e }
// The emitter constructs these object literals inline; the constructors below
// are the hand-written / test-facing surface and produce byte-identical shapes.

// ---------------------------------------------------------------------------
// Option / Result core values
// ---------------------------------------------------------------------------

/** The `None` singleton — one frozen object shared by every `None`. */
export const None = Object.freeze({ tag: "None" });

/** `Some(x)` -> `{ tag: "Some", _0: x }`. */
export const Some = (x) => ({ tag: "Some", _0: x });

/** `Ok(x)` -> `{ tag: "Ok", _0: x }`. */
export const Ok = (x) => ({ tag: "Ok", _0: x });

/** `Err(e)` -> `{ tag: "Err", _0: e }`. */
export const Err = (e) => ({ tag: "Err", _0: e });

/** The Flint `Unit` value. Unit erases to `undefined` (docs §3.2). */
export const unit = undefined;

/**
 * `fromNullable` — the ONLY sanctioned bridge from a JS nullable to `Option`.
 * Strict identity checks (`=== null` / `=== undefined`) so a *falsy-but-present*
 * value (`0`, `""`, `false`, `NaN`, and the exotic `document.all`) becomes
 * `Some`, never `None` (docs: "strict === null/undefined").
 */
export const fromNullable = (x) =>
  x === null || x === undefined ? None : { tag: "Some", _0: x };

/** `toNullable` — `Some(x) -> x`, `None -> undefined`. */
export const toNullable = (opt) => (opt.tag === "Some" ? opt._0 : undefined);

/**
 * `variant(tag, ...payload)` — build a positional tagged value
 * `{ tag, _0, _1, … }`. The emitter inlines this shape; the helper exists for
 * hand-written glue and for reflective construction.
 */
export const variant = (tag, ...payload) => {
  const o = { tag };
  for (let i = 0; i < payload.length; i++) o["_" + i] = payload[i];
  return o;
};

/**
 * `recordVariant(tag, fields)` — build a record-payload tagged value
 * `{ tag, ...fields }` (docs: `Node { value, left, right }`).
 */
export const recordVariant = (tag, fields) => ({ tag, ...fields });

// ---------------------------------------------------------------------------
// The error / panic channels
// ---------------------------------------------------------------------------

/**
 * `JsError` — the reified JS failure carried by `Except<T> = Result<T, JsError>`.
 * A foreign throw of any shape is stringified totally into `message`.
 */
export class JsError {
  constructor(message) {
    this.message = message;
  }
}

/**
 * `toJsError(e)` — idempotent coercion of an arbitrary caught value to a
 * `JsError` (total stringification of anything that is not already one).
 */
export const toJsError = (e) => (e instanceof JsError ? e : new JsError(safeShow(e)));

/**
 * `FlintPanic` — the `!` channel: an unrecoverable crash. It is NEVER caught
 * by a `try` fence or a firewall; every generated catch re-throws it first.
 */
export class FlintPanic extends Error {
  constructor(value) {
    super(typeof value === "string" ? value : "Flint panic");
    this.name = "FlintPanic";
    this.value = value;
  }
}

/**
 * `FlintRaise` — the typed `throws E` channel in flight. Carries the error
 * value (`JsError` at the FFI boundary); `try` discharges it to `Err(value)`.
 */
export class FlintRaise extends Error {
  constructor(value) {
    super("Flint raise");
    this.name = "FlintRaise";
    this.value = value;
  }
}

/**
 * `FlintTrustError` — a `FlintPanic` subclass raised by `--dev` firewalls when
 * an infallible binding throws/rejects (a boundary-contract violation, not an
 * `Err`).
 */
export class FlintTrustError extends FlintPanic {
  constructor(message, cause) {
    super(message);
    this.name = "FlintTrustError";
    this.cause = cause;
  }
}

/**
 * `normalizeRaise(e)` — the shared glue for a `throws JsError` binding. Re-throw
 * a panic or an already-typed raise UNTOUCHED (never re-wrap); otherwise wrap
 * the raw JS failure into the typed channel `FlintRaise(JsError)`. Total
 * stringification (`safeShow`) means an evil `toString` cannot throw inside the
 * catch (docs §4).
 */
export function normalizeRaise(e) {
  if (e instanceof FlintPanic || e instanceof FlintRaise) throw e;
  throw new FlintRaise(new JsError(safeShow(e)));
}

/**
 * `reifyJsError(e)` — the `Effect<Except<T>>` variant: re-throw a panic, else
 * return `Err(JsError)` (the effect run reifies the failure to data).
 */
export function reifyJsError(e) {
  if (e instanceof FlintPanic) throw e;
  return { tag: "Err", _0: new JsError(safeShow(e)) };
}

/** `panic(msg)` — raise the `!` crash channel with a string message. */
export function panic(msg) {
  throw new FlintPanic(msg);
}

/**
 * `Async_run` — `Promise.run : Promise<Unit> -> Effect<Unit>`. Fire a cold
 * Promise from an Effect context; an in-flight `FlintPanic` is re-thrown
 * out-of-band so the crash channel stays loud (docs §5).
 */
export const Async_run = (m) => () => {
  m().catch((e) => {
    setTimeout(() => {
      throw e;
    }, 0);
  });
};

// ---------------------------------------------------------------------------
// safeShow — a total, evil-toString-proof stringifier
// ---------------------------------------------------------------------------

/**
 * `safeShow(x)` — stringify ANY value without ever throwing. A hostile
 * `toString`/`get`/`Symbol.toPrimitive` that throws is swallowed and reported
 * as a placeholder, so the surrounding catch handler can never itself throw.
 */
export function safeShow(x) {
  try {
    if (x === null) return "null";
    if (x === undefined) return "undefined";
    const t = typeof x;
    if (t === "string") return x;
    if (t === "number" || t === "boolean" || t === "bigint") return String(x);
    if (t === "symbol") return x.toString();
    if (t === "function") return "[function " + (x.name || "anonymous") + "]";
    if (x instanceof JsError) return x.message;
    if (x instanceof Error) {
      // Read `.message` defensively (a subclass getter could throw).
      const msg = safeRead(x, "message");
      const name = safeRead(x, "name") || "Error";
      return name + ": " + msg;
    }
    // Objects and arrays: JSON where possible, then a shallow tag fallback.
    const json = tryJson(x);
    if (json !== undefined) return json;
    if (Array.isArray(x)) return "[array]";
    return "[object]";
  } catch {
    return "[unshowable]";
  }
}

function safeRead(obj, key) {
  try {
    const v = obj[key];
    return v === undefined || v === null ? "" : String(v);
  } catch {
    return "";
  }
}

function tryJson(x) {
  try {
    const s = JSON.stringify(x);
    return typeof s === "string" ? s : undefined;
  } catch {
    return undefined;
  }
}

// ---------------------------------------------------------------------------
// std-backing primitives
//
// Reconciliation (documented): these are the real implementations of the std
// foreign members whose *illustrative* golden (examples/showcase.out.js)
// imports them from `./runtime.js`. The per-module FFI source of truth stays
// the sibling companions in compiler/std/*.ffi.js — a real per-module emit
// imports `println` from Std.Console's companion, `okOr` from Std.Option's,
// etc. The runtime re-states them here (behaviour-identical to the companions)
// so the runtime package is self-contained and node-testable, and so the
// consolidated golden shape is reproducible. See the emitter's `runtime`
// reconciliation note in flint_codegen.
// ---------------------------------------------------------------------------

/** `Std.Console.println : String -> Effect<Unit>`. */
export const println = (s) => () => {
  console.log(s);
};

/** `Std.Number.parseInt : String -> Option<Int>`. */
export const parseInt = (s) => {
  const n = Number(s);
  return Number.isInteger(n) ? { tag: "Some", _0: n } : { tag: "None" };
};

/** `Std.Number.intToString : Int -> String`. */
export const intToString = (n) => String(n);

/** `Std.Number.numberToString : Number -> String`. */
export const numberToString = (n) => String(n);

/** `Std.Option.okOr : (Option<T>, E) -> Result<T, E>`. */
export const okOr = (self, err) =>
  self.tag === "Some" ? { tag: "Ok", _0: self._0 } : { tag: "Err", _0: err };

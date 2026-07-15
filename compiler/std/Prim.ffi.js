// Companion for Std.Prim — the irreducible runtime KERNEL (docs/compile-to-js.md,
// docs/proposals/js-alignment-revision.md item 12). This is the ONLY runtime
// infrastructure that has no DevType-level implementation: the panic/raise error
// channels, their reified JS-failure value, and the normalization glue the
// generated `throws` firewalls call.
//
// The `@devtype/runtime` package is gone: every OTHER runtime helper lives in the
// std module that owns it (Some/Ok/Err emitted inline, `println` in
// Std.Console, `parseInt`/`intToString`/`numberToString` in Std.Number, `okOr`
// in Std.Option, promise/effect combinators in Std.Promise/Std.Effect, …) and
// is tree-shaken like user code. Only this kernel is shared by identity: every
// emitted module imports these from this one companion so the `instanceof`
// fences in generated try/catch and the FFI firewall compare against ONE class.
//
// Representation contract (must match the emitter and the goldens EXACTLY):
//   Some(x) / None   -> { tag: "Some", _0: x } / { tag: "None" }
//   Ok(x)   / Err(e) -> { tag: "Ok", _0: x }   / { tag: "Err", _0: e }
// The emitter constructs these object literals inline; the kernel below only
// owns the panic/raise classes and the reified-error value.

// ---------------------------------------------------------------------------
// The error / panic channels
// ---------------------------------------------------------------------------

/**
 * `JsError` — the reified JS failure carried by `Except<T> = Result<T, JsError>`.
 * A foreign throw of any shape is stringified totally into `message`. (The
 * `JsError` TYPE is a compiler builtin; this is its runtime class.)
 */
export class JsError {
  constructor(message) {
    this.message = message;
  }
}

/**
 * `DevTypePanic` — the `!` channel: an unrecoverable crash. It is NEVER caught
 * by a `try` fence or a firewall; every generated catch re-throws it first.
 */
export class DevTypePanic extends Error {
  constructor(value) {
    super(typeof value === "string" ? value : "DevType panic");
    this.name = "DevTypePanic";
    this.value = value;
  }
}

/**
 * `DevTypeRaise` — the typed `throws E` channel in flight. Carries the error
 * value (`JsError` at the FFI boundary); `try` discharges it to `Err(value)`.
 */
export class DevTypeRaise extends Error {
  constructor(value) {
    super("DevType raise");
    this.name = "DevTypeRaise";
    this.value = value;
  }
}

/**
 * `DevTypeTrustError` — a `DevTypePanic` subclass raised by `--dev` firewalls when
 * an infallible binding throws/rejects (a boundary-contract violation, not an
 * `Err`). The `$ffi` wrapper below already implements the throw-conversion half
 * (try/catch → `DevTypeTrustError`), but codegen does not emit calls to it yet, and
 * the witness-driven shallow shape validation is still unimplemented.
 */
export class DevTypeTrustError extends DevTypePanic {
  constructor(message, cause) {
    super(message);
    this.name = "DevTypeTrustError";
    this.cause = cause;
  }
}

/**
 * `normalizeRaise(e)` — the shared glue for a `throws JsError` binding. Re-throw
 * a panic or an already-typed raise UNTOUCHED (never re-wrap); otherwise wrap
 * the raw JS failure into the typed channel `DevTypeRaise(JsError)`. Total
 * stringification (`safeShow`) means an evil `toString` cannot throw inside the
 * catch (docs/compile-to-js.md §"Foreign members").
 */
export function normalizeRaise(e) {
  if (e instanceof DevTypePanic || e instanceof DevTypeRaise) throw e;
  throw new DevTypeRaise(new JsError(safeShow(e)));
}

/**
 * `reifyJsError(e)` — the `Effect<Except<T>>` variant: re-throw a panic, else
 * return `Err(JsError)` (the effect run reifies the failure to data).
 */
export function reifyJsError(e) {
  if (e instanceof DevTypePanic) throw e;
  return { tag: "Err", _0: new JsError(safeShow(e)) };
}

/**
 * `toJsError(e)` — idempotent coercion of an arbitrary caught value to a
 * `JsError` (total stringification of anything that is not already one).
 */
export const toJsError = (e) => (e instanceof JsError ? e : new JsError(safeShow(e)));

/** `panic(msg)` — raise the `!` crash channel with a string message. */
export function panic(msg) {
  throw new DevTypePanic(msg);
}

// ---------------------------------------------------------------------------
// Dev-mode FFI firewall (docs/foreign-functions.md §7). `$ffi` wraps a binding
// in try/catch, converting an undeclared throw into `DevTypeTrustError`; the
// witnesses are inert shape descriptors — the SHALLOW validation they describe
// is not implemented, and codegen does not emit `$ffi` calls yet (every build
// binds foreign exports directly today). Kept in the kernel companion because
// `DevTypeTrustError` extends `DevTypePanic` and shares its identity. Tree-shaken away
// in release builds.
// ---------------------------------------------------------------------------

/** Type witnesses are inert shape descriptors; a future dev-mode makes them assert. */
export const $num = { kind: "num" };
export const $str = { kind: "str" };
export const $recordOf = (...fields) => ({ kind: "record", fields });

/**
 * `$ffi(name, fn, retWitness, argWitnesses)` — wrap a NON-Except foreign import
 * so an undeclared throw becomes a `DevTypeTrustError` (a `DevTypePanic` subclass).
 * The shallow argument/return validation the witnesses describe is a future
 * dev-mode addition; today the witness parameters are unused.
 */
export const $ffi = (name, fn, _ret, _args) => (...xs) => {
  try {
    return fn(...xs);
  } catch (e) {
    if (e instanceof DevTypePanic) throw e;
    throw new DevTypeTrustError(
      `foreign binding '${name}' is declared infallible but threw; declare 'throws JsError'`,
      e
    );
  }
};

// ---------------------------------------------------------------------------
// safeShow — a total, evil-toString-proof stringifier. Used by the
// normalization functions above; also exported so companion authors that reify
// their own failures get the same never-throwing stringification.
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

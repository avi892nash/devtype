// @flint/runtime/dev — dev-build FFI firewall helpers (docs §"Foreign members",
// docs/foreign-functions.md §7). The SHALLOW boundary validation is M8 work;
// slice A ships identity-passthrough wrappers so `--dev` emit resolves its
// imports and behaves like release. Each helper re-throws a FlintPanic first
// (invariant: a panicking Flint callback is never misattributed to a binding).

import { FlintPanic, FlintTrustError } from "./index.js";

/** Type witnesses are shape descriptors; M8 makes them assert. */
export const $num = { kind: "num" };
export const $str = { kind: "str" };
export const $recordOf = (...fields) => ({ kind: "record", fields });

/**
 * `$ffi(name, fn, retWitness, argWitnesses)` — wrap a NON-Except foreign import
 * so an undeclared throw becomes a `FlintTrustError` (a `FlintPanic` subclass).
 * M8 adds the shallow argument/return validation the witnesses describe.
 */
export const $ffi = (name, fn, _ret, _args) => (...xs) => {
  try {
    return fn(...xs);
  } catch (e) {
    if (e instanceof FlintPanic) throw e;
    throw new FlintTrustError(
      `foreign binding '${name}' is declared infallible but threw; declare 'throws JsError'`,
      e
    );
  }
};

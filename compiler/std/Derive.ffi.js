// Companion for Std.Derive foreign members (verified in M8). These back the
// compiler-generated derive impls. `DevTypeRaise` (used below to signal a decode
// failure) is the exception carrier the codegen lowers `throws` to; it is
// imported from the shared `Std.Prim` kernel companion so its class identity
// matches every generated `instanceof DevTypeRaise` fence (PRIM model — there is
// no `@devtype/runtime` package). The M8 companion verifier checks these exports
// against Derive.dt.
// NOTE: the specifier is LOWERCASE — std JS deploys under lowercase names
// (`./prim.ffi.js`, the same mirror convention as `./console.js`), so a
// companion-to-companion import targets the DEPLOYED name, not the on-disk
// source casing (`Prim.ffi.js`); otherwise it breaks on a case-sensitive FS.
//
// A `DevTypeRaise` carries a `JsError` payload (never a bare object): the error
// component of every FFI fallibility shape is fixed to `JsError`
// (docs/foreign-functions.md §6 `E-FFI-EXCEPT-SHAPE`), so a derived-decode
// failure discharged in a DevType `try { ... } catch (e: JsError) { ... }` block
// sees a proper `JsError` (with a `.message`), exactly like `normalizeRaise`
// produces for a raw JS throw.
import { DevTypeRaise, JsError } from "./prim.ffi.js";

export const cmpField = (a, b) => {
  if (a < b) return { tag: "Less" };
  if (a > b) return { tag: "Greater" };
  return { tag: "Equal" };
};

export const showField = (x) => String(x);

export const hashField = (x) => {
  const s = typeof x === "string" ? x : JSON.stringify(x);
  let h = 17;
  for (let i = 0; i < s.length; i++) h = (Math.imul(h, 31) + s.charCodeAt(i)) | 0;
  return h;
};

export const variantHash = (x) => {
  const t = x && typeof x === "object" && x.tag !== undefined ? String(x.tag) : String(x);
  let h = 17;
  for (let i = 0; i < t.length; i++) h = (Math.imul(h, 31) + t.charCodeAt(i)) | 0;
  return h;
};

export const jsonEmptyObject = () => ({});
export const jsonInsert = (obj, key, value) => ({ ...obj, [key]: value });
export const encodeField = (value) => value;

export const decodeField = (u, name) => {
  if (u == null || typeof u !== "object" || !(name in u)) {
    throw new DevTypeRaise(new JsError("missing field: " + name));
  }
  return u[name];
};

export const decodeTag = (u) => {
  if (u == null || typeof u !== "object" || typeof u.tag !== "string") {
    throw new DevTypeRaise(new JsError("missing variant tag"));
  }
  return u.tag;
};

export const failDecode = (message) => {
  throw new DevTypeRaise(new JsError(message));
};

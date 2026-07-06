// Geo.out.js — what `flint build --release` emits for Geo.flint (per-module, pre-bundle).
// At bundle time Geo.ffi.js is FUSED into the same chunk as this module
// (owners(Geo.ffi.js) := owners(App.Geo)), concatenated immediately before it in
// topo order; the import below then collapses in-chunk. Only LIVE foreign members
// are imported — an unreferenced non-export foreign contributes no binding, and the
// JS-level shake drops its companion implementation (safe: the file passed
// E-FFI-TOPLEVEL and contains no eval, so its top level is declarations-only).
//
// currentPosition is Except-shaped, so it is imported RAW (__ffi_ prefix) and the
// compiler generates its firewall here in the glue — the developer's companion
// stays plain JS. Non-Except foreigns bind directly: zero overhead.
import { currentPosition as __ffi_currentPosition, watchPosition, clearWatch,
         distanceMeters, lastKnown } from "./Geo.ffi.js";
import { normalizeRaise } from "./runtime.js";

// foreign async function currentPosition -> Coords throws JsError: the glue
// NORMALIZES — sync throws, rejections, and non-promise returns all become a
// FlintRaise(JsError) rejection. normalizeRaise re-throws FlintPanic/FlintRaise
// untouched and stringifies totally (safeShow).
async function currentPosition(timeoutMs) {
  try { return await __ffi_currentPosition(timeoutMs); }
  catch (e) { normalizeRaise(e); }
}

// export async function locate() -> Coords throws JsError — COLORED caller:
// direct await; the typed rejection just propagates (JS semantics IS the
// lowering). An uncolored caller writes `try await locate()` -> one try/catch.
async function locate() {
  return await currentPosition(5000);
}

export { currentPosition, watchPosition, clearWatch,
         distanceMeters, lastKnown,                    // exported foreigns re-exported by name
         locate };
// `type Coords` and `foreign type GeoWatch` are type-only: erased, emit NOTHING.
//
// Dev builds (flint dev, ffi.devAssertions: true) additionally wrap each
// NON-Except foreign import with shallow boundary assertions — see
// docs/foreign-functions.md §7:
//   import { distanceMeters as $f$distanceMeters } from "./Geo.ffi.js";
//   import { $ffi, $num, $recordOf } from "@flint/runtime/dev";
//   const distanceMeters = $ffi("App.Geo.distanceMeters", $f$distanceMeters,
//                               $num, [$recordOf("lat","lon","accuracy"), $recordOf("lat","lon","accuracy")]);
// The dev wrapper also: try/catches this non-Except call (an undeclared throw =>
// FlintTrustError — a FlintPanic subclass naming the binding and prescribing
// `throws JsError` — not UB), tag-checks one record level deep, and shallow-freezes
// the two Coords arguments on the way in. Release binds the export directly: zero
// overhead, byte-identical to a build where assertions never existed.

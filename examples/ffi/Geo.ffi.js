// Geo.ffi.js — hand-written companion for module App.Geo (developer-owned ESM).
// Top level: declarations only (E-FFI-TOPLEVEL) — it runs at chunk load.
// Exports must match the `foreign` value members of Geo.dt 1:1 by name.
// NOTE: throwing/rejecting INSIDE these function bodies is legal and expected —
// the DevType side declares Except-shaped returns and the compiler-generated
// firewall (in the glue, not here) reifies failures into Err(JsError).
//
// PRIM model (docs/proposals/js-alignment-revision.md item 12): there is no
// `@devtype/runtime` package. A companion builds the tiny tagged shapes INLINE —
// `Some(x)` is `{ tag: "Some", _0: x }`, `None` is `{ tag: "None" }`, `unit` is
// `undefined` — exactly as the emitter does; the null firewall `fromNullable`
// is a one-liner (strict `=== null`/`undefined`, never `== null`).
const fromNullable = (x) =>
  x === null || x === undefined ? { tag: "None" } : { tag: "Some", _0: x };

// Load-time-pure `const` object; its PROPERTIES are mutated only inside
// Effect thunks / async work (mutation at CALL time is the trust
// contract's business, not the load-time lint's). Top-level `let` is
// banned; so are operators over imported bindings, accessor properties,
// and `__proto__` keys — this literal-of-literals initializer is the
// sanctioned shape.
const _state = { last: null };

const toCoords = (p) =>            // private helper: NOT exported (exporting it => W-FFI-EXTRA)
  ({ lat: p.coords.latitude, lon: p.coords.longitude, accuracy: p.coords.accuracy });

// foreign async function currentPosition(timeoutMs: Int) -> Coords throws JsError
export const currentPosition = (timeoutMs) =>
  new Promise((resolve, reject) => {
    navigator.geolocation.getCurrentPosition(
      (p) => { const c = toCoords(p); _state.last = c; resolve(c); },
      reject,               // rejecting is fine: the DevType side is Except-typed,
                            // so the generated firewall reifies this into Err
      { timeout: timeoutMs });
  });

// foreign function watchPosition(onFix: (Coords) -> Effect<Unit>) -> Effect<GeoWatch>
// Shape: (onFix) => () => ...   — the n-ary call is pure; the () thunk subscribes.
export const watchPosition = (onFix) => () =>
  navigator.geolocation.watchPosition((p) => {
    const c = toCoords(p);
    _state.last = c;
    onFix(c)();                   // onFix(c) builds an Effect<Unit> thunk; () runs it
  });                             // the returned watch id IS the GeoWatch — opaque, non-null

// foreign function clearWatch(w: GeoWatch) -> Effect<Unit>
export const clearWatch = (w) => () => { navigator.geolocation.clearWatch(w); return undefined; };

// foreign let lastKnown: Effect<Option<Coords>>   — the JS export IS the thunk.
// fromNullable is the sanctioned null firewall: strict ===, never == null.
// (For GENERIC containers this would be wrong — use a presence test like
//  `m.has(k) ? Some(m.get(k)) : None` — but Coords is concrete, so this is fine.)
export const lastKnown = () => fromNullable(_state.last);

// foreign function distanceMeters(a: Coords, b: Coords) -> Number   — PURE: records in, number out.
// Never null, never NaN, never mutates a or b (dev builds freeze them; copy to modify).
export const distanceMeters = (a, b) => {
  const r = 6371000, dp = (b.lat - a.lat) * Math.PI / 180, dl = (b.lon - a.lon) * Math.PI / 180;
  const s = Math.sin(dp / 2) ** 2 +
            Math.cos(a.lat * Math.PI / 180) * Math.cos(b.lat * Math.PI / 180) * Math.sin(dl / 2) ** 2;
  return 2 * r * Math.asin(Math.sqrt(s));
};

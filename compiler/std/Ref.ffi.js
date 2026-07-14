// Companion for Std.Ref foreign members (verified in M8).
// `new` is a JS reserved word, so the implementation is a private local
// re-exported under the reserved name (the local is NOT exported — exporting it
// too would be an accidental extra export, W-FFI-EXTRA).
const _new = (value) => () => ({ value });
export { _new as new };
export const read = (r) => () => r.value;
export const write = (r, value) => () => { r.value = value; };
export const modify = (r, f) => () => { r.value = f(r.value); };

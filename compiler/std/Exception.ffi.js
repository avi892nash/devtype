// Companion for Std.Exception foreign members (verified in M8).
// `throw` is a JS reserved word, so the implementation is a private local
// re-exported under the reserved name (the local is NOT exported — exporting it
// too would be an accidental extra export, W-FFI-EXTRA).
const _throw = (e) => { throw e; };
export { _throw as throw };

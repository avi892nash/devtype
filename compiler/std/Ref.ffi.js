// Companion for Std.Ref foreign members (verified in M8).
export const _new = (value) => () => ({ value });
export { _new as new };
export const read = (r) => () => r.value;
export const write = (r, value) => () => { r.value = value; };
export const modify = (r, f) => () => { r.value = f(r.value); };

// Companion for Std.Array foreign members (verified in M8).
export const first = (xs) => (xs.length > 0 ? { tag: "Some", _0: xs[0] } : { tag: "None" });
export const fold = (xs, init, f) => xs.reduce((acc, x) => f(acc, x), init);
export const map = (xs, f) => xs.map((x) => f(x));
export const filter = (xs, pred) => xs.filter((x) => pred(x));
export const push = (xs, value) => [...xs, value];
export const length = (xs) => xs.length;
export const arrayEq = (xs, ys) =>
  xs.length === ys.length && xs.every((x, i) => x === ys[i]);
export const arrayConcat = (xs, ys) => xs.concat(ys);

// Companion for Std.Number foreign members (verified in M8).
export const parseInt = (s) => {
  const n = Number(s);
  return Number.isInteger(n) ? { tag: "Some", _0: n } : { tag: "None" };
};
export const intToString = (n) => String(n);
export const numberToString = (n) => String(n);

// Companion for Std.Unknown foreign members (verified in M8).
export const asInt = (u) => (Number.isInteger(u) ? { tag: "Some", _0: u } : { tag: "None" });
export const asString = (u) => (typeof u === "string" ? { tag: "Some", _0: u } : { tag: "None" });
export const asNumber = (u) => (typeof u === "number" ? { tag: "Some", _0: u } : { tag: "None" });
export const field = (u, name) => u[name];

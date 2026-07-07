// Companion for Std.Result foreign members (verified in M8).
export const ok = (self) => (self.tag === "Ok" ? { tag: "Some", _0: self._0 } : { tag: "None" });

// Companion for Std.Option foreign members (verified in M8).
export const okOr = (self, err) => (self.tag === "Some" ? { tag: "Ok", _0: self._0 } : { tag: "Err", _0: err });

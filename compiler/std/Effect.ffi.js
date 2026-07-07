// Companion for Std.Effect foreign members (verified in M8).
export const run = (e) => e();
export const effectPure = (x) => () => x;
export const effectBind = (self, f) => () => f(self())();

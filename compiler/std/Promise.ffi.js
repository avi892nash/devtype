// Companion for Std.Promise foreign members (verified in M8).
export const run = (m) => () => { m().catch((e) => { setTimeout(() => { throw e; }, 0); }); };
export const all = (xs) => () => Promise.all(xs.map((m) => m()));
export const both = (a, b) => () => Promise.all([a(), b()]);
export const promisePure = (x) => () => Promise.resolve(x);
export const promiseBind = (self, f) => () => self().then((x) => f(x)());

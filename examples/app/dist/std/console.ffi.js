// Companion for Std.Console foreign members (verified in M8).
export const println = (s) => () => {
  console.log(s);
};

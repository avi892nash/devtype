const fs = require("node:fs");
export const read = (p) => () => fs.readFileSync(p);

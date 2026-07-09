// Generated from module App.Geo by flint_codegen (M7).
import { normalizeRaise } from "./std/prim.ffi.js";
import { currentPosition as __ffi_currentPosition, watchPosition, clearWatch, lastKnown, distanceMeters } from "./Geo.ffi.js";

async function currentPosition(timeoutMs) {
  try { return await __ffi_currentPosition(timeoutMs); }
  catch (e) { normalizeRaise(e); }
}
async function locate() {
  return await currentPosition(5000);
}


export { locate, currentPosition, watchPosition, clearWatch, lastKnown, distanceMeters };

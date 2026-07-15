// Config.ffi.js — companion for module App.Config (developer-owned ESM).
// Exports must match the module's `foreign` members 1:1 by name.
// Throwing here is fine: the DevType side is Except-typed, so the
// generated firewall reifies the throw into Err(JsError).
export const parseJsonRaw = (s) => JSON.parse(s);

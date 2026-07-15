// showcase.ffi.js — companion for module Showcase (developer-owned ESM).
// Top level: declarations only (E-FFI-TOPLEVEL). Throwing inside a
// function body is fine — the DevType side is Except-typed, so the
// generated firewall reifies the throw into Err(JsError).
export const jsonParse = (s) => JSON.parse(s);
export const fetchRemote = async (raw) => ({ id: 1, name: raw, email: { tag: "None" } });

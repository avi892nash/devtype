//! The runtime chunk loader (`runtime.js`) — the one always-emitted bundler
//! asset (`docs/reference/bundling.md`, the chunk loader).
//!
//! It is **not** a package dependency and **not** the dissolved `@devtype/runtime`
//! helper (PRIM model): runtime behaviours live in std module companions. The
//! loader owns only the async-chunk machinery — `__devtypeImport` (the
//! `Promise<Result<…>>` firewall every `import(P)` site lowers to),
//! `__devtypeInitManifest`, `preloadDeps`, and the timeout helper. It **never
//! throws**: a fetch failure routes into the typed `ImportError` channel. Its
//! sole non-inline dependency is the shared `JsError` carrier, imported by
//! identity from the `Std.Prim` kernel companion so the error class matches the
//! one the FFI firewalls use.
//!
//! `RUNTIME_JS` is emitted verbatim except for the `{{PRIM_SPEC}}` placeholder,
//! which the bundler fills with the depth-correct relative path to
//! `std/prim.ffi.js` (the loader always lands at the `outDir` root, so it is
//! `./std/prim.ffi.js`, but the substitution keeps the layout single-sourced).

/// The loader source with a single `{{PRIM_SPEC}}` placeholder for the relative
/// path to the `Std.Prim` kernel companion.
pub const RUNTIME_JS: &str = r#"// The async-chunk LOADER — the one always-emitted bundler asset (M9). NOT a
// runtime package: std helpers live in their std module companions and are
// deployed under ./std/ (PRIM model). The loader needs only the shared JsError
// carrier for the ImportError channel, imported by identity from Std.Prim.
import { JsError } from "{{PRIM_SPEC}}";

let MANIFEST = null;
let REMOTES = [];
const CHUNK_CACHE = new Map();           // chunkId -> Promise (dedup dep preload)
const Ok = (v) => ({ tag: "Ok", _0: v });
const Err = (e) => ({ tag: "Err", _0: e });

export function __devtypeInitManifest(m, remotes) {
  MANIFEST = m;
  REMOTES = remotes || [];
}

// Preload a chunk's declared deps; the SITE's literal import() pulls the chunk
// itself. Dedups concurrent loads to one fetch (safe: module init is pure, §f).
// INTERNAL per the doc §i template (not exported): nothing generated calls it
// yet — deps arrive transitively through each chunk's own static imports — so
// it waits here, unused, for <link>/idle prefetch wiring. Deliberately NOT
// public API.
// eslint-disable-next-line no-unused-vars
function preloadDeps(chunkId) {
  if (CHUNK_CACHE.has(chunkId)) return CHUNK_CACHE.get(chunkId);
  const meta = MANIFEST && MANIFEST.chunks[chunkId];
  const p = Promise.all(((meta && meta.deps) || []).map(preloadDeps));
  CHUNK_CACHE.set(chunkId, p);
  return p;
}

function __withTimeout(promise, ms) {
  return new Promise((res, rej) => {
    const t = setTimeout(() => rej({ __timeout: true }), ms);
    promise.then(
      (v) => { clearTimeout(t); res(v); },
      (e) => { clearTimeout(t); rej(e); }
    );
  });
}

// What `await import(P)?` lowers to. `loader` is the site's literal-specifier
// thunk; `project` reads referenced members. NEVER throws: a fetch failure
// becomes Err(ImportError) -> typed channel. No MANIFEST.modules[id]
// indirection, no computed import(), no undefined-sniffing.
export async function __devtypeImport(loader, project, opts) {
  let attempts = (opts && opts.retry) || 0;
  for (;;) {
    try {
      const ns = (opts && opts.timeout)
        ? await __withTimeout(loader(), opts.timeout)
        : await loader();
      return Ok(project(ns));
    } catch (e) {
      if (e && e.__timeout) return Err({ tag: "Timeout" });
      if (attempts-- > 0) continue;
      return Err({ tag: "Fetch", _0: new JsError(String(e)) });
    }
  }
}
"#;

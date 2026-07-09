// The async-chunk LOADER — the one always-emitted bundler asset (M9). It is NOT
// a runtime package: std helpers (println, intToString, …) live in their std
// module companions and are bundled per chunk (PRIM model). The loader needs
// only the shared `JsError` carrier for the ImportError channel, imported by
// identity from the Std.Prim kernel companion.
import { JsError } from "./std/prim.ffi.js";

let MANIFEST = null;
let REMOTES = [];
const CHUNK_CACHE = new Map();           // chunkId -> Promise (dedup dep preload)
const Ok  = (v) => ({ tag: "Ok",  _0: v });
const Err = (e) => ({ tag: "Err", _0: e });

export function __flintInitManifest(m, remotes) { MANIFEST = m; REMOTES = remotes || []; }

// Preload a chunk's declared deps; the SITE's literal import() pulls the chunk itself.
function preloadDeps(chunkId) {
  if (CHUNK_CACHE.has(chunkId)) return CHUNK_CACHE.get(chunkId);
  const meta = MANIFEST.chunks[chunkId];
  const p = Promise.all((meta.deps || []).map(preloadDeps));
  CHUNK_CACHE.set(chunkId, p);
  return p;
}

function __withTimeout(promise, ms) {
  return new Promise((res, rej) => {
    const t = setTimeout(() => rej({ __timeout: true }), ms);
    promise.then((v) => { clearTimeout(t); res(v); },
                 (e) => { clearTimeout(t); rej(e); });
  });
}

// What `await import(P)?` lowers to.
// `loader` is the site's literal-specifier thunk; `project` reads referenced members.
// NEVER throws: a fetch failure becomes Err(ImportError) -> typed channel.
// No MANIFEST.modules[id] indirection, no computed import(), no undefined-sniffing.
export async function __flintImport(loader, project, opts) {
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

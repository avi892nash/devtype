// Compiled from examples/app/Main.flint  (entry chunk)
// Hand-readable ESM. The type-only import of App.Editor.Api is ERASED (no import line).
// ImportError (Std.Import) is type-only at runtime -> no import edge.
import { renderHome } from "./shared.ui.7c1d9e2f0a.js";
// The chunk loader stays bundler-emitted (M9); std helpers (println, JsError, …)
// are bundled from their std companions, not a runtime package (PRIM model).
import { __flintImport, __flintInitManifest } from "./runtime.js";
import manifest from "./manifest.json" with { type: "json" };   // `with`, not the removed `assert`

__flintInitManifest(manifest);

// async function openEditor  ->  await import(...)? lowers to __flintImport + early-return.
// project is the IDENTITY view (ns itself): m.mount === ns.mount, so `toolbar` stays shakeable.
async function openEditor(root, doc) {
  const _m = await __flintImport(
    () => import("/chunks/App.Editor.Mount.7c1d9e2f0a.js"),   // STATIC string literal => split boundary
    (ns) => ns,                                              // no re-projection, no undefined-sniff
    { /* chunk name/prefetch come from flint.json splitting config */ }
  );
  if (_m.tag === "Err") return _m;     // ? propagates ImportError
  const m = _m._0;
  m.mount(root, doc);                  // ns.mount
  return { tag: "Ok", _0: undefined };
}

async function showToolbar(root) {
  const _m = await __flintImport(
    () => import("/chunks/App.Editor.Mount.7c1d9e2f0a.js"),
    (ns) => ns,
    {}
  );
  if (_m.tag === "Err") return _m;
  _m._0.toolbar(root);
  return { tag: "Ok", _0: undefined };
}

function main() {
  return () => { renderHome(); };
}

export { openEditor, showToolbar, main };

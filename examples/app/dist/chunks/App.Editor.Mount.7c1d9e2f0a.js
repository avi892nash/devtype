// Promise chunk: compiled from examples/app/Editor/Mount.flint
// Loaded on demand via the entry's literal import("/chunks/App.Editor.Mount.7c1d9e2f0a.js").
// App.Editor.Api.Doc is type-only at runtime -> erased; `layout` is private and
// tree-shaken (no live cross-module use). The chunk file name matches its
// canonical ModulePath (deterministic), not a renamed facet.
// PRIM model: std helpers come from their owning std module companions (bundled
// into the chunk), not a runtime package.
import { println } from "../std/console.js";
import { intToString } from "../std/number.js";

function mount(root, doc) {
  return () => { println(`mounting editor for doc ${intToString(doc.id)}`); };
}

function toolbar(root) {
  return () => { println("toolbar ready"); };
}

export { mount, toolbar };

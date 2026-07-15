# `devtype.json` reference

Every project has a `devtype.json` at its root. It declares the entry points, how
module paths resolve on disk, and the build/splitting/FFI policy.

[← back to the docs index](../index.md)

## A complete example

This is the config from the repository's example app:

```json
{
  "version": 1,
  "target": "esm",
  "outDir": "examples/app/dist",
  "publicPath": "/",
  "entries": {
    "main": { "module": "App.Main" }
  },
  "splitting": {
    "strategy": "manual",
    "groups": {
      "editor": { "modules": ["App.Editor"], "prefetch": true }
    },
    "groupPriority": { "editor": 10 },
    "minChunkSize": 4096,
    "maxAsyncRequests": 8,
    "inlineWhenShared": []
  },
  "minify": true,
  "sourceMaps": "external",
  "sealed": ["App.Editor"],
  "externals": [
    { "spec": "node:fs", "sideEffects": false }
  ],
  "ffi": {
    "devAssertions": true,
    "extraExports": "warn",
    "allowUnsafeTopLevel": []
  },
  "aliases": {
    "App": "./examples/app",
    "Std": "./compiler/std"
  },
  "conditions": ["browser", "import", "default"],
  "package": {
    "name": "@acme/app",
    "subpaths": { "./editor": "App.Editor.Mount" }
  },
  "assets": [
    { "match": "examples/app/**/*.json", "as": "Assets.Config",
      "type": "App.Config.AppConfig", "mode": "inline" },
    { "match": "examples/app/**/*.md", "as": "Assets.Docs", "mode": "text" }
  ]
}
```

## Core keys

| Key | Type | Meaning |
| --- | --- | --- |
| `version` | number | Config schema version. `1`. |
| `target` | string | Output format. `"esm"`. |
| `outDir` | string | Directory the build writes to (relative to the project root). |
| `publicPath` | string | URL prefix under which chunks are served (used by the manifest/loader). Default `"/"`. |
| `entries` | object | Named entry points: `{ "<name>": { "module": ModulePath, "env"?: "server"\|"client" } }`. At least one is required; each becomes an entry chunk. |
| `aliases` | object | Maps a `ModulePath` prefix to a directory. Resolution is a prefix rewrite (no globs), so it is O(1). Point `Std` at the bundled standard library. |

`ModulePath` is a dotted, PascalCase-segment path (`App.Editor.Mount`).
Resolution order for a path is: aliases → local source → `Std.*` → third-party.

## Splitting

`splitting` controls how modules are grouped into chunks. Every key is optional.

| Key | Type | Meaning |
| --- | --- | --- |
| `strategy` | string | `"per-import"` (one chunk per `import(P)` site), `"vendor"`, or `"manual"`. |
| `groups` | object | Named chunk groups: `{ "<name>": { "modules": [ModulePath], "prefetch"?: bool, "preload"?: bool } }`. Manual placements override the automatic owner-set algorithm for the listed modules. |
| `groupPriority` | object | `{ "<name>": Int }` — tie-break when a module matches multiple groups. |
| `vendorRoots` | array | Module paths treated as a vendor group (with `strategy: "vendor"`). |
| `minChunkSize` | number | Bytes. A shared chunk below this is inlined into its most-common owner. |
| `maxChunkSize` | number | Bytes. An async chunk above this may be split on declaration boundaries. |
| `maxAsyncRequests` | number | Caps parallel async requests. |
| `inlineWhenShared` | array | Module paths kept duplicated instead of extracted into a shared chunk. |

Split points with the same name **merge** into one chunk. A `groups` name that
disagrees with a same-named split point is `E-CHUNK-CONFLICT`; a group naming a
module that does not exist is `W-CHUNK-GROUP-UNKNOWN`. Granularity dials operate
on **post-tree-shaking** sizes, so they are reproducible. See
[bundling](bundling.md) for the chunk model.

## Sealing

| Key | Type | Meaning |
| --- | --- | --- |
| `sealed` | array | `ModulePath` facades. Every module strictly under a sealed path is importable only from within that subtree — outside consumers reach it through the facade. Covers static imports and `import(P)`. Enforced as `E-SEALED-IMPORT`. |

See [code splitting](../guide/17-code-splitting.md) for how sealing makes a
facade an airtight split boundary.

## FFI

| Key | Type | Meaning |
| --- | --- | --- |
| `ffi.devAssertions` | bool | _Reserved; not yet implemented._ Intended to emit dev-mode boundary assertions around foreign bindings (planned — codegen does not emit them yet; see [FFI](../guide/16-ffi.md)). Affects emit only, never the check cache. |
| `ffi.extraExports` | string | Severity for a companion export not declared `foreign`: `"warn"` (default), `"error"`, or `"allow"`. |
| `ffi.allowUnsafeTopLevel` | array | `ModulePath`s permitted to have non-declaration companion top level. Requires a matching in-file pragma too (else `E-FFI-OPTOUT`). |

See [FFI](../guide/16-ffi.md) for the companion contract.

## Externals

| Key | Type | Meaning |
| --- | --- | --- |
| `externals` | array | npm/`node:` specifiers a companion imports: a bare `ModulePath`/spec, or `{ "spec": String, "sideEffects"?: bool }`. Default `sideEffects: true` — an effectful external is never shaken or reordered. |

## Assets

| Key | Type | Meaning |
| --- | --- | --- |
| `assets` | array | Typed asset rules: `{ "match": glob, "as": ModulePath, "type"?: ModulePath, "mode": "inline"\|"url"\|"text"\|"bytes" }`. A `json`/`inline` asset is validated at build time and inlined as a frozen literal typed by `type`; `text`/`url`/`bytes` bind a `String`/`String`/`Uint8Array`. |

Imported at the call site with `import Assets.Config (config) with { type: "json" }`.
Because an asset binds a pure value, an unused asset tree-shakes. See
[modules](../guide/15-modules.md#typed-asset-imports).

## Build output

| Key | Type | Meaning |
| --- | --- | --- |
| `minify` | bool | Minify chunks in the release build. |
| `sourceMaps` | string | `"none"` \| `"inline"` \| `"external"`. |

> **Status:** `minify` and `sourceMaps` are recognized but not yet consumed by
> the current build.

## Additional keys (packaging & conditions)

These describe how a project is published and how condition-gated builds
resolve; they mirror the spec's packaging model:

| Key | Type | Meaning |
| --- | --- | --- |
| `conditions` | array | Ordered condition names (first match wins, `default` fallback) used to pick condition-gated module resolutions and set `meta.env`. |
| `exports` | object | Per-`ModulePath` condition → `ModulePath` resolution map. |
| `package` | object | `{ "name": String, "subpaths"?: { "<./sub>": ModulePath } }` — authored subpath entry points; each subpath is its own chunk root. |
| `barrelHints` | object | `{ "eagerCheck": bool }` — resolve barrel `.dti` re-export edges eagerly (default) or lazily. |

> **Status:** `conditions`, `exports`, `package`, and `barrelHints` are
> recognized but not yet consumed by the current build.

## Notes

- The config is loaded once per invocation. A malformed `devtype.json` exits with
  code `2` (see the [CLI reference](cli.md)).
- Only `Std` needs an alias to point at a directory outside your source tree —
  the bundled standard library that ships with the compiler.

# tes-lang

The **tes** compiler — a statically-typed language that compiles to clean,
readable JavaScript (ESM). This package ships the `tes` command-line compiler as
a prebuilt native binary, distributed the same way as esbuild and swc: installing
`tes-lang` pulls in a single small `@tes-lang/<platform>` package containing the
binary for your OS/CPU, and a thin launcher execs it.

## Install

```console
$ npm install -D tes-lang
```

No Rust toolchain required — the compiler is a native binary selected
automatically for your platform. Supported platforms:

| OS | Arch | Package |
| --- | --- | --- |
| macOS | arm64 / x64 | `@tes-lang/darwin-arm64`, `@tes-lang/darwin-x64` |
| Linux (glibc) | x64 / arm64 | `@tes-lang/linux-x64-gnu`, `@tes-lang/linux-arm64-gnu` |
| Linux (musl) | x64 | `@tes-lang/linux-x64-musl` |
| Windows | x64 | `@tes-lang/win32-x64` |

The standard library ships **inside this package**; the launcher points the
compiler at it automatically, so your project's `tes.json` needs no `Std` alias.

## Quickstart

Create a project:

```
hello/
├─ tes.json
└─ src/
   └─ Main.tes
```

`tes.json` (note: no `Std` alias needed):

```json
{
  "version": 1,
  "target": "esm",
  "outDir": "dist",
  "entries": { "main": { "module": "App.Main" } },
  "aliases": { "App": "./src" }
}
```

`src/Main.tes`:

```tes
module App.Main

import Std.Console (println)

export function main() -> Effect<Unit> {
  println("Hello from tes!")
}
```

Check and build with the packaged CLI:

```console
$ npx tes check hello
tes: ok

$ npx tes build hello
Build: 1 chunk(s), 1 std module(s) + loader. Sizes: estimate.
Wrote 6 to hello/dist
tes: ok
```

Run the emitted program under Node:

```console
$ cd hello/dist
$ node --input-type=module -e '
  import fs from "node:fs";
  const m = JSON.parse(fs.readFileSync("./manifest.json", "utf8"));
  const mod = await import("./" + m.chunks[m.entries.main].file);
  mod.main()();
'
Hello from tes!
```

## CLI

| Command | What it does |
| --- | --- |
| `tes check [PATH]` | Parse, resolve, type-check, verify FFI companions. |
| `tes build [PATH]` | `check`, then emit + bundle to `outDir`. |
| `tes explain-rebuild [PATH]` | `check`, then print the per-module rebuild/cache table. |
| `tes --version` | Print the compiler version. |

`PATH` defaults to the current directory.

### Pointing at a different std library

The launcher sets `TES_STD_DIR` to the std library bundled in this package. To
override it (for example, to use a std checked out from source), set the env var
yourself, or add an explicit `Std` alias to your `tes.json` — an explicit alias
always wins.

## Documentation

Full docs, guide, and language reference:
<https://github.com/tes-lang/tes/tree/main/docs> — start with
[getting-started](https://github.com/tes-lang/tes/blob/main/docs/getting-started.md).

## License

MIT

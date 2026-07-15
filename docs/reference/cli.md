# CLI reference

The `tes` driver. Its surface is deliberately small: three subcommands and two
flags.

[← back to the docs index](../index.md)

## Usage

```
tes <COMMAND> [PATH] [FLAGS]
```

`PATH` is the project directory (containing `tes.json`) or the `tes.json`
file itself. It defaults to the current directory.

## Commands

| Command | Description |
| --- | --- |
| `tes check [PATH]` | Parse, resolve, type-check, and verify FFI companions. Emits nothing. |
| `tes build [PATH]` | Run `check`, then emit ES modules + the runtime loader + `manifest.json` into `outDir`, bundled into chunks. |
| `tes explain-rebuild [PATH]` | Run `check`, then print only the per-module rebuild/cache table. |
| `tes --help` / `-h` | Show help. |
| `tes --version` / `-V` | Show the version. |

## Flags

| Flag | Applies to | Effect |
| --- | --- | --- |
| `--explain-rebuild` | `check`, `build` | After the run, print the per-module rebuild/cache table (same content as the `explain-rebuild` command, appended to a normal run). |
| `--accurate-sizes` | `build` | Report real per-chunk sizes using terser + gzip instead of the fast built-in estimate. Chunk sizes otherwise print as an `estimate`. |

## Exit codes

| Code | Meaning |
| --- | --- |
| `0` | Success — no errors. (Warnings alone do not change the exit code, unless configured to error, e.g. `ffi.extraExports: "error"`.) |
| `1` | The build produced diagnostics at error severity (type errors, FFI verification failures, and so on). |
| `2` | Misuse — an unknown subcommand or flag, or a `tes.json` that failed to load. |

## Output

### `check`

A clean check prints a single line:

```console
$ tes check
tes: ok
```

Otherwise it renders each diagnostic (code, message, source span) and a summary:

```console
$ tes check
error[E-FFI-MISSING]: foreign member `schedule` has no matching export in the companion file
  --> app/Clock.tes:6:1
   ...
tes: 1 error(s), 0 warning(s)
```

### `build`

`build` prints the chunk table and where it wrote:

```console
$ tes build
Build: 1 chunk(s), 3 std module(s) + loader. Sizes: estimate.
  c0   entry   main.446b31d5b1.js   decls=5   raw=1186B   min~865B   gz~449B
Wrote 10 to out
```

Each row is one chunk: its id, kind (`entry` / `async` / `shared`), hashed
filename, live declaration count after tree-shaking, and raw / estimated-minified
/ estimated-gzipped sizes. `--accurate-sizes` replaces the estimate with a real
terser + gzip measurement (the header then reads `Sizes: accurate`).

### `explain-rebuild`

Prints one line per module — `cache-hit` or `rebuilt` (with the reason) — in
dependency order:

```console
$ tes explain-rebuild
Std.Array: cache-hit
Std.Console: cache-hit
...
App.Main: rebuilt (source changed)
```

Rebuild reasons are: first build; the module's own source changed; a direct
import's `.tei` interface changed (the changed modules are named); the FFI
companion's shape fingerprint changed; or other compiler/config inputs changed.

## The cache

`check` is a pure function of the compiler *build*, each module's source hash,
its direct imports' `.tei` interface hashes, and its FFI fingerprint. Results are
stored in a content-addressed cache under `.tes-cache/` in the project. Because a
body-only edit cannot change a module's `.tei`, re-running after such an edit
rechecks only that module and replays cached results for the rest — a no-op run
is genuinely skipped.

**The cache is invalidated per compiler build.** Every cache key folds in the
compiler's build identity — the git commit for a clean-tree build, or a
per-build discriminator for a dirty-tree (development) build — so a rebuilt
compiler never serves a previous build's artifacts, even when no source in your
project changed. Two machines running the *same released build* share keys: the
same inputs always produce the same results, so the cache is safe to share
across machines and CI. See [interface files](interfaces.md) for the incremental
model, and [getting started](../getting-started.md) for a walkthrough.

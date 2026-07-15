# devtype_playground

A local, offline web playground for the DevType language. It runs the **real
compiler frontend** (the same `parse → resolve → full type/effect/derive check`
pipeline the corpus tests drive) over source you type in the browser and shows
structured diagnostics and derived `.dti` interfaces live.

There is **no code generation yet** — that is milestone M7. The "JS Output" tab
is wired up but shows a placeholder until then.

## Run

```sh
cargo run -p devtype_playground
```

It prints the URL (default `http://127.0.0.1:7317/`); open it in a browser.

### Options

| Flag | Default | Meaning |
| --- | --- | --- |
| `-p`, `--port <PORT>` | `7317` | Port to listen on |
| `--host <HOST>` | `127.0.0.1` | Interface to bind |
| `--std <DIR>` | derived from build | Path to `compiler/std` |
| `--config <FILE>` | repo `devtype.json` | Config used for every check |

### How the stdlib is located

Every check needs the real `compiler/std/` on its roots. It is found via:

1. `--std <dir>`, if given; otherwise
2. a build-time default derived from `CARGO_MANIFEST_DIR`
   (`.../compiler/crates/devtype_playground` → `.../compiler/std`), so
   `cargo run -p devtype_playground` works from anywhere in the repo.

The `devtype.json` config is located the same way (`--config`, else the repo
root's `devtype.json`), and falls back to a minimal in-memory config (only the
`Std` alias) if that file is absent.

## HTTP API

The server is framework-free: hand-rolled HTTP/1.1 over `std::net::TcpListener`,
thread-per-connection. The compiler API is a pure function, so concurrent
requests are safe. Requests are stateless — each posted project is materialised
into a fresh temp directory, checked, and torn down.

Robustness: request bodies are capped at **1 MiB** (`413` beyond that), invalid
JSON and missing fields return **400** with a message, unknown paths return
**404**, and every compile is wrapped in `catch_unwind` so a pathological input
degrades to a diagnostic instead of taking the server down (the compiler already
runs its deep recursion on a 64 MiB-stack worker).

### `POST /api/compile`

Request:

```json
{ "files": [ { "name": "Main.dt", "content": "module Play.Main\n..." } ] }
```

Multi-file is supported; each file is its own module per its `module` header.

Response:

```json
{
  "diagnostics": [
    {
      "severity": "error",
      "code": "E-TYPE-MISMATCH",
      "message": "expected `Int`, found `String`",
      "file": "Main.dt",
      "line": 2, "col": 30, "endLine": 2, "endCol": 34,
      "rendered": "error[E-TYPE-MISMATCH]: ...\n --> Main.dt:2:30\n ..."
    }
  ],
  "interfaces": [ { "module": "Play.Main", "dti": "interface Play.Main\n..." } ],
  "success": true
}
```

`rendered` is the rustc-style text from the existing `devtype_base` renderer.
`interfaces` covers only the user's modules (not std).

### `POST /api/tokens`

```json
{ "content": "module Play.Main\n" }
```

→ `{ "tokens": [ { "kind": "Module", "text": "module", "line": 1, "col": 1 }, ... ] }`

A cheap lexer-only pass, intended for a future syntax-highlight upgrade.

### `GET /api/examples`

Returns the curated example set (`showcase.dt` plus two authored demos —
records/traits/derive and throws/try/`?`), each `{ name, title, content }`. The
two authored examples are verified to check clean by `tests/server.rs`.

### `GET /`

Serves the embedded single-file UI (`playground/index.html`, `include_str!`d —
no external CDN or network, works offline).

## UI

Dark, monospace, self-contained. Left: a line-numbered editor with file tabs
(add/rename/delete; tab inserts 2 spaces; Cmd/Ctrl+Enter compiles). Right: tabbed
**Diagnostics** (severity badge, code, `file:line:col`, click to jump the cursor
to the span, collapsible raw `rendered` block), **Interfaces** (per-module `.dti`,
"what the compiler sees as your contracts"), and **JS Output** (M7 placeholder).
Auto-compiles on a 600 ms idle debounce plus a manual Run button; the status bar
shows check time and ok/error counts.

## Tests

`cargo test -p devtype_playground` — router integration tests (clean compile,
type-error span/code, cross-module import, malformed/oversized/404 handling,
tokens, deep-nesting resilience, authored-examples clean-check) plus unit tests
for the `catch_unwind` seam and name sanitisation.

## Dependencies

Only workspace crates (`devtype_base`, `devtype_syntax`, `devtype_check`) plus
`serde_json` (already in the workspace). No async runtime, no web framework, no
new third-party HTTP dependency.
